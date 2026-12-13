#!/usr/bin/env python3
"""Save a REAPER project with a product's parameters edited, then reopen it in a new REAPER.

Uses delay.py's disposable runner twice, each time with a new resource
directory and a new REAPER process:

1. create: insert the product (found by --product in the format's installed
   FX list), move every plug-in parameter to a non-default value (0.25 or 0.75
   normalized, whichever is further from the default; stepped parameters snap;
   toggles flip),
   record the read-back values and the plug-in's state lines from the track
   chunk, save the project and quit.
2. reopen: open the saved project, record the same values and state lines.

The check passes when every edited parameter left its default and the reopened
values (normalized to 1e-6 and formatted text) and state lines equal the saved
ones. REAPER ends a VST3 block with its own program-name record; that line is
compared separately and a changed name is reported as a note. Example:

  python3 tools/reaper-validation/session.py --format vst3 --product "RAVET Delay" \\
      --bundle target/plugins/release/ravet-delay-plugin.vst3 --reaper /usr/bin/reaper
"""
from __future__ import annotations

import argparse
import base64
import datetime
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import delay  # noqa: E402
import delay_checks  # noqa: E402

CHUNK_TAGS = {'clap': 'CLAP', 'vst3': 'VST', 'lv2': 'LV2'}
TOLERANCE = 1e-6


def read_values(path: Path) -> list[tuple[str, float, str]]:
    rows = []
    for line in path.read_text(errors='replace').splitlines():
        index, name, value, text = (line.split('\t') + ['', '', '', ''])[:4]
        rows.append((name, float(value), text))
    return rows


def host_log_lines(output: Path) -> tuple[bool, list[str]]:
    log = output / 'delay-host.log'
    text = log.read_text(errors='replace') if log.exists() else ''
    ok = 'DONE PASS' in text and 'FAIL ' not in text
    return ok, [] if ok else ['FAIL host checks incomplete (see delay-host.log)']


def check_create(output: Path, skip: list[str]) -> tuple[bool, list[str]]:
    ok, lines = host_log_lines(output)
    if not ok:
        return ok, lines
    defaults, edited = read_values(output / 'defaults.tsv'), read_values(output / 'edited.tsv')
    unchanged = [name for (name, before, _), (_, after, _) in zip(defaults, edited)
                 if abs(before - after) <= TOLERANCE and name not in skip]
    if unchanged or len(defaults) != len(edited):
        return False, [f'FAIL parameters kept their defaults after the edit: {", ".join(unchanged)}']
    return True, [f'PASS {len(edited)} parameters edited away from their defaults: '
                  + '; '.join(f'{name} {value:.6f} ({text})' for name, value, text in edited)]


def check_reopen(output: Path, created: Path) -> tuple[bool, list[str]]:
    ok, lines = host_log_lines(output)
    if not ok:
        return ok, lines
    saved, reopened = read_values(created / 'edited.tsv'), read_values(output / 'reopened.tsv')
    if len(saved) != len(reopened):
        return False, [f'FAIL {len(reopened)} parameters after reopening, {len(saved)} saved']
    for (name, before, before_text), (_, after, after_text) in zip(saved, reopened):
        if abs(before - after) > TOLERANCE or before_text != after_text:
            return False, [f'FAIL {name}: saved {before:.9f} ({before_text}), reopened {after:.9f} ({after_text})']
    lines.append(f'PASS {len(saved)} parameters restored in a new REAPER process (normalized and text)')
    saved_state = (created / 'edited-state.txt').read_text().splitlines()
    reopened_state = (output / 'reopened-state.txt').read_text().splitlines()
    names = [program_name(state) for state in (saved_state, reopened_state)]
    if names[0] is not None and names[1] is not None:
        # REAPER ends a VST3 block with its own program-name record; compare
        # the plug-in's state without it and report the names.
        saved_state, reopened_state = saved_state[:-1], reopened_state[:-1]
        if names[0] != names[1]:
            lines.append(f'NOTE REAPER program name saved {names[0]!r}, after reopening {names[1]!r}')
    if saved_state != reopened_state:
        return False, lines + ['FAIL plug-in state lines in the reopened track chunk differ from the saved ones']
    lines.append(f'PASS plug-in state in the reopened track chunk equals the saved state '
                 f'({len(saved_state)} lines)')
    return True, lines


def program_name(lines: list[str]) -> str | None:
    """The program name in REAPER's last VST3 state line (a NUL, the name,
    NUL padding), or None when the last line is not such a record."""
    if not lines:
        return None
    try:
        record = base64.b64decode(lines[-1], validate=True)
    except ValueError:
        return None
    if len(record) < 2 or record[0] != 0 or record[-1] != 0:
        return None
    name = record[1:].split(b'\0', 1)[0]
    if record[1 + len(name):].strip(b'\0'):
        return None
    return name.decode('utf-8', 'replace')


class Checks:
    """Stands in for delay_checks inside delay.py's runner for one phase."""
    write_input = staticmethod(delay_checks.write_input)
    synced_delay_ms = staticmethod(delay_checks.synced_delay_ms)
    LENGTH_SECONDS = delay_checks.LENGTH_SECONDS

    def __init__(self, check):
        self.check_directory = check


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--format', required=True, choices=sorted(CHUNK_TAGS))
    parser.add_argument('--bundle', type=Path, required=True)
    parser.add_argument('--product', required=True, help='product name as REAPER lists it, without the prefix')
    parser.add_argument('--reaper', type=Path)
    parser.add_argument('--work', type=Path, help='new work directory (default: target/reaper-session/...)')
    parser.add_argument('--skip', action='append', default=[], metavar='NAME',
                        help='parameter left at its default (repeatable)')
    parser.add_argument('--parameters', type=int, metavar='N',
                        help='edit and compare only the first N plug-in parameters (default: all before '
                             "REAPER's own controls; VST3 also lists hidden MIDI controller and program parameters)")
    parser.add_argument('--timeout', type=float, default=240.0)
    arguments = parser.parse_args(argv)
    stamp = datetime.datetime.now().strftime('%Y%m%d-%H%M%S')
    work = (arguments.work or delay.ROOT / 'target' / 'reaper-session' / f'{arguments.format}-{stamp}').resolve()
    created = work / 'create' / 'output'
    project = created / 'session.rpp'
    original_prepare = delay.prepare
    delay.FORMATS = {key: value for key, value in delay.FORMATS.items() if key in CHUNK_TAGS}
    delay.ISOLATED_BUNDLE_ID = 'org.ravet.reaper-session-harness'
    results = []
    for phase, check in (('create', lambda output: check_create(output, arguments.skip)),
                         ('reopen', lambda output: check_reopen(output, created))):
        def prepare(work_dir, fmt, bundle, fx_name, quit_after, extra_ini, env_path=False, windows_work=None,
                    mac_arch=None, phase=phase):
            if windows_work is not None:
                raise SystemExit('session harness supports native macOS/Linux runs, not --windows-root')
            ini, script, env = original_prepare(work_dir, fmt, bundle, fx_name, quit_after, extra_ini, env_path,
                                                 None, mac_arch)
            config = {'root': script.parent.as_posix(), 'resource': ini.parent.as_posix(), 'format': fmt,
                      'phase': phase, 'product': arguments.product, 'project': project.as_posix(),
                      'chunk_tag': CHUNK_TAGS[fmt], 'skip': arguments.skip, 'quit': quit_after}
            if arguments.parameters:
                config['parameters'] = arguments.parameters
            script.write_text('RAVET_SESSION = ' + delay.lua_value(config) + '\n' + (HERE / 'session.lua').read_text())
            return ini, script, env
        delay.prepare = prepare
        delay.delay_checks = Checks(check)
        command = ['--format', arguments.format, '--bundle', str(arguments.bundle), '--work', str(work / phase),
                   '--timeout', str(arguments.timeout)]
        if arguments.reaper:
            command += ['--reaper', str(arguments.reaper)]
        print(f'== phase {phase}')
        status = delay.main(command)
        results.append(status)
        if status:
            break
    ok = results == [0, 0]
    print('SESSION RESULT', 'PASS' if ok else 'FAIL')
    return 0 if ok else 1


if __name__ == '__main__':
    sys.exit(main())
