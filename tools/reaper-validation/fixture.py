#!/usr/bin/env python3
"""Route, render, save and reopen RAVET Host Fixture in REAPER.

The fixture (tools/reaper-validation/host-fixture) has a stereo sidechain
input, a stereo output bus ("Stem"), SysEx-set extra state and a precision
marker; see its crate documentation. This driver runs delay.py's disposable
runner twice, each with a new resource directory and REAPER process:

1. create: a four-channel fixture track fed by an impulse item, a sidechain
   send to channels 3/4 and a MIDI send carrying F0 7D 52 56 40 F7 at
   0.25 s; Gain set to 0.5; a four-channel 64-bit float render of the master
   ("created.wav"); the project saved.
2. reopen: the saved project opened, the SysEx item muted, rendered again
   ("reopened.wav").

The checks read each render: main 1 must hold the input impulses at half
amplitude (Gain), main 2 the precision marker, stem 1 the sidechain impulse,
and stem 2 the latched value 64/127 (after the SysEx in "created"; from the
first frame in "reopened", where only the saved extra state can supply it).
The marker says which processor ran and how its result reached REAPER: 0.2
from the f32 processor; exactly 0.1 from the f64 processor through f64 host
buffers; 0.1 rounded to f32 from the f64 processor through f32 buffers.

  python3 tools/reaper-validation/fixture.py --format clap \\
      --bundle target/plugins/release/ravet-reaper-host-fixture.clap --reaper /usr/bin/reaper

Build the f64-only variant ("RAVET Host Fixture F64") with
RAVET_HOST_FIXTURE_F64=1 set and pass --product "RAVET Host Fixture F64".
"""
from __future__ import annotations

import argparse
import base64
import datetime
import struct
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import delay  # noqa: E402
import delay_checks  # noqa: E402

FORMATS = ('clap', 'vst3', 'lv2')
RATE = 48_000
LENGTH = 4.0
SYSEX = bytes([0x7d, 0x52, 0x56, 0x40])
SYSEX_TIME = 0.25
LATCHED = 0x40 / 127
GAIN = 0.5
SIDECHAIN_SECONDS, SIDECHAIN_AMPLITUDES = 1.0, (0.75, 0.625)
# REAPER's WAV sink configuration: "evaw", bit depth 64 (floating point).
WAV64 = base64.b64encode(b'evaw' + bytes([64, 0, 1])).decode()
F32_MARKER = struct.unpack('<f', struct.pack('<f', 0.2))[0]
F64_MARKER = 0.1
F64_NARROWED = struct.unpack('<f', struct.pack('<f', 0.1))[0]


def write_sidechain(path: Path) -> None:
    frames = round(LENGTH * RATE)
    data = bytearray(frames * 4)
    struct.pack_into('<hh', data, round(SIDECHAIN_SECONDS * RATE) * 4,
                     *(round(a * 32768) for a in SIDECHAIN_AMPLITUDES))
    delay_checks.write_wav(path, RATE, 2, 16, bytes(data))


def marker(values: list[float]) -> tuple[str, list[str]]:
    """Classify main output 2; all frames must hold one marker value."""
    first = values[0]
    if any(value != first for value in values):
        return 'mixed', [f'FAIL main 2 is not constant ({min(values)!r} to {max(values)!r})']
    if first == F32_MARKER:
        return 'f32', ['PASS main 2 = 0.2 (f32 value): the f32 processor ran']
    if first == F64_MARKER:
        return 'f64', ['PASS main 2 = 0.1 exactly: the f64 processor ran and REAPER received f64 samples']
    if first == F64_NARROWED:
        return 'f64-narrowed', ['PASS main 2 = 0.1 rounded to f32: the f64 processor ran and its result '
                                'reached REAPER through f32 buffers']
    return 'unknown', [f'FAIL main 2 holds {first!r}, no known marker']


def check_render(path: Path, phase: str) -> tuple[bool, list[str], str]:
    rate, channels = delay_checks.read_wav(path)
    raw = path.read_bytes()
    lines = []
    if rate != RATE or len(channels) != 4:
        return False, [f'FAIL {path.name}: {rate} Hz, {len(channels)} channels; expected {RATE} Hz, 4'], ''
    bits = struct.unpack_from('<H', raw, raw.index(b'fmt ') + 22)[0]
    lines.append(f'PASS {path.name}: 4 channels, {rate} Hz, {bits}-bit samples, {len(channels[0])} frames')
    main_l, main_r, stem_l, stem_r = channels
    errors = []
    impulses = {round(s * RATE): delay_checks.AMPLITUDES[0] * GAIN for s in delay_checks.IMPULSE_SECONDS}
    stray = max((abs(v) for f, v in enumerate(main_l) if f not in impulses), default=0.0)
    for frame, expected in impulses.items():
        if abs(main_l[frame] - expected) > 1e-6:
            errors.append(f'main 1 frame {frame} = {main_l[frame]!r}, expected {expected!r}')
    if stray > 1e-6:
        errors.append(f'main 1 holds {stray!r} away from the input impulses')
    if not errors:
        lines.append(f'PASS main 1: input impulses at {GAIN:g} x amplitude (Gain restored or set), silent elsewhere')
    side_frame = round(SIDECHAIN_SECONDS * RATE)
    side_stray = max((abs(v) for f, v in enumerate(stem_l) if f != side_frame), default=0.0)
    if abs(stem_l[side_frame] - SIDECHAIN_AMPLITUDES[0]) > 1e-6 or side_stray > 1e-6:
        errors.append(f'stem 1 frame {side_frame} = {stem_l[side_frame]!r} (stray {side_stray!r}), '
                      f'expected the sidechain impulse {SIDECHAIN_AMPLITUDES[0]}')
    else:
        lines.append('PASS stem 1: the sidechain impulse alone, so sidechain input and stem output are routed')
    if abs(main_l[side_frame]) > 1e-6:
        errors.append('the sidechain reached main 1')
    start = 0 if phase == 'reopen' else round((SYSEX_TIME + 0.05) * RATE)
    if phase == 'create':
        before = max(abs(v) for v in stem_r[:round((SYSEX_TIME - 0.05) * RATE)])
        if before > 1e-6:
            errors.append(f'stem 2 holds {before!r} before the SysEx')
    latched = stem_r[start:]
    if any(abs(v - LATCHED) > 1e-6 for v in latched):
        errors.append(f'stem 2 from frame {start} spans {min(latched)!r} to {max(latched)!r}, expected {LATCHED!r}')
    else:
        source = ('the saved extra state, with the SysEx item muted' if phase == 'reopen'
                  else 'the SysEx at 0.25 s; 0 before it')
        lines.append(f'PASS stem 2 = 64/127 ({latched[0]!r}) from frame {start}: {source}')
    kind, marker_lines = marker(main_r)
    lines += marker_lines
    if kind in ('mixed', 'unknown'):
        errors.append('precision marker')
    lines += [f'FAIL {error}' for error in errors]
    return not errors, lines, kind


def check_phase(output: Path, phase: str) -> tuple[bool, list[str]]:
    log = output / 'delay-host.log'
    text = log.read_text(errors='replace') if log.exists() else ''
    if 'DONE PASS' not in text or 'FAIL ' in text:
        return False, ['FAIL host checks incomplete (see delay-host.log)']
    name = 'created.wav' if phase == 'create' else 'reopened.wav'
    try:
        ok, lines, _ = check_render(output / name, phase)
    except (OSError, ValueError) as error:
        return False, [f'FAIL {error}']
    return ok, lines


class Checks:
    """Stands in for delay_checks inside delay.py's runner for one phase."""
    write_input = staticmethod(delay_checks.write_input)
    synced_delay_ms = staticmethod(delay_checks.synced_delay_ms)
    LENGTH_SECONDS = delay_checks.LENGTH_SECONDS

    def __init__(self, check):
        self.check_directory = check


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--format', required=True, choices=FORMATS)
    parser.add_argument('--bundle', type=Path, required=True)
    parser.add_argument('--product', default='RAVET Host Fixture')
    parser.add_argument('--reaper', type=Path)
    parser.add_argument('--work', type=Path, help='new work directory (default: target/reaper-fixture/...)')
    parser.add_argument('--timeout', type=float, default=240.0)
    arguments = parser.parse_args(argv)
    stamp = datetime.datetime.now().strftime('%Y%m%d-%H%M%S')
    work = (arguments.work or delay.ROOT / 'target' / 'reaper-fixture' / f'{arguments.format}-{stamp}').resolve()
    project = work / 'create' / 'output' / 'fixture.rpp'
    original_prepare = delay.prepare
    delay.FORMATS = {key: value for key, value in delay.FORMATS.items() if key in FORMATS}
    delay.ISOLATED_BUNDLE_ID = 'org.ravet.reaper-fixture-harness'
    results = []
    for phase in ('create', 'reopen'):
        def prepare(work_dir, fmt, bundle, fx_name, quit_after, extra_ini, env_path=False, windows_work=None,
                    mac_arch=None, phase=phase):
            if windows_work is not None:
                raise SystemExit('fixture harness supports native macOS/Linux runs, not --windows-root')
            ini, script, env = original_prepare(work_dir, fmt, bundle, fx_name, quit_after, extra_ini, env_path,
                                                None, mac_arch)
            write_sidechain(script.parent / 'sidechain.wav')
            config = {'root': script.parent.as_posix(), 'resource': ini.parent.as_posix(), 'format': fmt,
                      'phase': phase, 'product': arguments.product, 'project': project.as_posix(),
                      'rate': RATE, 'length': LENGTH, 'wav64': WAV64, 'sysex': SYSEX.decode('latin-1'),
                      'sysex_time': SYSEX_TIME, 'quit': quit_after}
            script.write_text('RAVET_FIXTURE = ' + delay.lua_value(config) + '\n' + (HERE / 'fixture.lua').read_text())
            return ini, script, env
        delay.prepare = prepare
        delay.delay_checks = Checks(lambda output, phase=phase: check_phase(output, phase))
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
    print('FIXTURE RESULT', 'PASS' if ok else 'FAIL')
    return 0 if ok else 1


if __name__ == '__main__':
    sys.exit(main())
