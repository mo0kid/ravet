#!/usr/bin/env python3
"""Answer RAVET's GTK file dialogs through AT-SPI and check the results.

Runs the `file-dialog-probe` example of ravet-webview (a hidden standalone
window that shows one dialog and prints how it ended) once per case, finds
the dialog by its title in the AT-SPI tree and presses its buttons with
accessibility actions, so no keystrokes go to other windows. Needs a desktop
session (X11 or Wayland) with the AT-SPI bus and PyGObject's Atspi 2.0.

  cargo build -p ravet-webview --example file-dialog-probe
  python3 tools/file-dialog/drive-gtk.py --probe target/debug/examples/file-dialog-probe

Cases: a save dialog accepted with its suggested name; an open dialog with a
file selected in its list and accepted; an open-multiple dialog cancelled; a
folder dialog accepted on its initial folder.
"""
from __future__ import annotations

import argparse
import os
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

import warnings

import gi

warnings.filterwarnings('ignore', category=DeprecationWarning)
gi.require_version('Atspi', '2.0')
from gi.repository import Atspi  # noqa: E402


def walk(node, depth=0, limit=40):
    if node is None or depth > limit:
        return
    yield node
    for index in range(node.get_child_count()):
        try:
            yield from walk(node.get_child_at_index(index), depth + 1, limit)
        except gi.repository.GLib.Error:
            continue


def find_dialog(title: str, timeout: float = 15.0):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        desktop = Atspi.get_desktop(0)
        for index in range(desktop.get_child_count()):
            application = desktop.get_child_at_index(index)
            if application is None:
                continue
            for window_index in range(application.get_child_count()):
                window = application.get_child_at_index(window_index)
                if window is not None and window.get_name() == title:
                    return window
        time.sleep(0.2)
    raise SystemExit(f'FAIL no accessible window titled {title!r}')


def press(dialog, label: str) -> None:
    for node in walk(dialog):
        # Older AT-SPI names the role "push button", newer "button".
        if node.get_role_name() in ('push button', 'button') and node.get_name() == label:
            action = node.get_action_iface()
            for index in range(action.get_n_actions()):
                if action.get_action_name(index) == 'click':
                    action.do_action(index)
                    return
    raise SystemExit(f'FAIL no {label!r} button in the dialog')


def select_file(dialog, name: str, timeout: float = 10.0) -> None:
    """Select the row naming `name` in the chooser's file list. GTK nests the
    name cell inside a row cell; the table maps that cell's index to its row."""
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        for node in walk(dialog):
            if node.get_role_name() not in ('table', 'tree table'):
                continue
            table = node.get_table_iface()
            if table is None:
                continue
            for index in range(node.get_child_count()):
                cell = node.get_child_at_index(index)
                if cell is None or not any(item.get_name() == name for item in walk(cell, limit=3)):
                    continue
                row = table.get_row_at_index(index)
                if row < 0:
                    continue
                table.add_row_selection(row)
                if not table.is_row_selected(row):
                    selection = node.get_selection_iface()
                    if selection is not None:
                        selection.select_child(index)
                if table.is_row_selected(row):
                    return
        time.sleep(0.2)
    raise SystemExit(f'FAIL {name!r} not found in the file list')


def run_case(probe: Path, case: dict, environment: dict) -> tuple[bool, str]:
    command = [str(probe), case['mode'], case['title'], case['directory']] + case.get('extra', [])
    process = subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, env=environment)
    try:
        shown = process.stdout.readline().strip()
        if shown != 'SHOWN':
            return False, f'probe did not show the dialog: {shown!r} {process.stderr.read()[-500:]!r}'
        dialog = find_dialog(case['title'])
        time.sleep(1.0)  # let the chooser load its folder
        for step in case['steps']:
            kind, value = step
            if kind == 'select':
                select_file(dialog, value)
            elif kind == 'press':
                time.sleep(0.3)
                press(dialog, value)
        output, errors = process.communicate(timeout=30)
    except BaseException:
        process.kill()
        raise
    lines = [line for line in output.splitlines() if line.startswith('RESULT ')]
    result = lines[-1] if lines else f'no result (exit {process.returncode}): {errors[-500:]!r}'
    return result == case['expect'] and process.returncode == 0, result


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--probe', type=Path, required=True, help='built file-dialog-probe example')
    arguments = parser.parse_args()
    environment = dict(os.environ)
    environment.setdefault('DBUS_SESSION_BUS_ADDRESS', f'unix:path=/run/user/{os.getuid()}/bus')
    # GTK 3 exposes its widgets on the AT-SPI bus through the ATK bridge.
    environment['NO_AT_BRIDGE'] = '0'
    environment['GTK_A11Y'] = 'atspi'
    directory = Path(tempfile.mkdtemp(prefix='ravet-file-dialog-'))
    try:
        (directory / 'Take 2.wav').write_bytes(b'RIFF')
        (directory / 'notes.txt').write_text('not audio\n')
        stamp = str(os.getpid())
        cases = [
            {'name': 'save accepted', 'mode': 'save', 'title': f'RAVET probe save {stamp}',
             'directory': str(directory), 'extra': ['Take 1.wav'], 'steps': [('press', 'Save')],
             'expect': f'RESULT selected {directory / "Take 1.wav"}'},
            {'name': 'open accepted', 'mode': 'open', 'title': f'RAVET probe open {stamp}',
             'directory': str(directory), 'steps': [('select', 'Take 2.wav'), ('press', 'Open')],
             'expect': f'RESULT selected {directory / "Take 2.wav"}'},
            {'name': 'open-multiple cancelled', 'mode': 'open-multiple', 'title': f'RAVET probe multiple {stamp}',
             'directory': str(directory), 'steps': [('press', 'Cancel')], 'expect': 'RESULT cancelled'},
            {'name': 'folder accepted', 'mode': 'folder', 'title': f'RAVET probe folder {stamp}',
             'directory': str(directory), 'steps': [('press', 'Select')],
             'expect': f'RESULT selected {directory}'},
        ]
        ok = True
        for case in cases:
            passed, result = run_case(arguments.probe, case, environment)
            ok = ok and passed
            print(f'{"PASS" if passed else "FAIL"} {case["name"]}: {result}'
                  + ('' if passed else f' (expected {case["expect"]!r})'))
        print('RESULT', 'PASS' if ok else 'FAIL')
        return 0 if ok else 1
    finally:
        shutil.rmtree(directory, ignore_errors=True)


if __name__ == '__main__':
    sys.exit(main())
