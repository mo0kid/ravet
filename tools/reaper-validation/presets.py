#!/usr/bin/env python3
"""List and load a product's factory presets through REAPER's preset API.

Uses delay.py's disposable runner. The ReaScript inserts the product, records
the preset list REAPER offers (TrackFX_GetPresetIndex), selects each preset
with TrackFX_SetPresetByIndex and records the plug-in parameters named in
--expect after each load. The check compares REAPER's list with the
product's presets in --expect (a JSON file: parameter ranges and each preset's
values; parameters a preset does not name take their defaults): the count
must match, and selecting index i must load the i-th declared preset's values
(LV2 lists come in the host's order, so there REAPER's name for index i says
which preset is expected). Names REAPER shows that differ are notes. Selecting the first preset on a fresh
instance is recorded as a note.

  python3 tools/reaper-validation/presets.py --format vst3 --product "RAVET Delay" \\
      --expect tools/reaper-validation/delay-presets.json \\
      --bundle target/plugins/release/ravet-delay-plugin.vst3 --reaper /usr/bin/reaper
"""
from __future__ import annotations

import argparse
import datetime
import json
import math
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import delay  # noqa: E402
import delay_checks  # noqa: E402

FORMATS = ('clap', 'vst3', 'lv2')
# LV2 presets are unordered Turtle resources; hosts choose their own order.
UNORDERED = ('lv2',)


def read_records(path: Path) -> dict[str, dict]:
    """Label → {'name', 'index', 'count', 'params': [(name, value, min, max, normalized, text)]}."""
    records: dict[str, dict] = {}
    for line in path.read_text(errors='replace').splitlines():
        fields = line.split('\t')
        if fields[0] == 'PRESET':
            records[fields[1]] = {'name': fields[2], 'index': int(fields[3]), 'count': int(fields[4]), 'params': []}
        elif fields[0] == 'PARAM':
            records[fields[1]]['params'].append((fields[3], float(fields[4]), float(fields[5]), float(fields[6]),
                                                 float(fields[7]), fields[8] if len(fields) > 8 else ''))
    return records


def physical(spec: dict, value: float, minimum: float, maximum: float, normalized: float) -> float:
    """The parameter's physical value: REAPER's own value when it reports the
    declared range (CLAP, LV2), otherwise mapped from the normalized value."""
    if abs(minimum - spec['min']) <= 1e-3 and abs(maximum - spec['max']) <= 1e-3:
        return value
    if spec.get('scale') == 'log':
        return spec['min'] * math.exp(normalized * math.log(spec['max'] / spec['min']))
    result = spec['min'] + normalized * (spec['max'] - spec['min'])
    return round(result) if spec.get('steps') else result


def compare(spec: dict, values: dict, params: list, fmt: str) -> list[str]:
    """Mismatches between the declared values and REAPER's readings."""
    errors = []
    for parameter, (name, value, minimum, maximum, normalized, text) in zip(spec['parameters'], params):
        expected = values.get(parameter['name'], parameter['default'])
        alias = parameter.get(fmt, {})
        if alias.get('invert'):
            expected = parameter['max'] - expected
        if name != alias.get('name', parameter['name']):
            errors.append(f'parameter {name!r} where {parameter["name"]!r} was expected')
            continue
        actual = physical(parameter, value, minimum, maximum, normalized)
        tolerance = 0.5 if parameter.get('steps') else max(1e-3, abs(expected) * 2e-3)
        if abs(actual - expected) > tolerance:
            errors.append(f'{name} = {actual:g} ({text}), expected {expected:g}')
    return errors


def check_directory(output: Path, spec: dict, fmt: str) -> tuple[bool, list[str]]:
    log = output / 'delay-host.log'
    text = log.read_text(errors='replace') if log.exists() else ''
    if 'DONE PASS' not in text or 'FAIL ' in text:
        return False, ['FAIL host checks incomplete (see delay-host.log)']
    records = read_records(output / 'presets.tsv')
    initial = records['initial']
    lines = [f'NOTE initial preset name {initial["name"]!r}, index {initial["index"]} of {initial["count"]}']
    ok = True
    errors = compare(spec, {}, initial['params'], fmt)
    if errors:
        ok = False
        lines.append('FAIL initial values are not the defaults: ' + '; '.join(errors))
    names = [preset['name'] for preset in spec['presets']]
    if initial['count'] != len(names):
        return False, lines + [f'FAIL REAPER lists {initial["count"]} presets, expected {len(names)}']
    by_name = {preset['name']: preset for preset in spec['presets']}
    shown = [records[f'index{i}']['name'] for i in range(initial['count'])]
    if fmt in UNORDERED:
        # The host orders the list; its names say which preset each index is.
        if sorted(shown) != sorted(names):
            return False, lines + [f'FAIL REAPER lists {shown}, expected {names}']
        expected = shown
        lines.append(f'PASS REAPER lists the {len(names)} factory presets in its own order: {", ".join(shown)}')
    else:
        expected = names
        lines.append(f'PASS REAPER lists {len(names)} factory presets')
    for i, name in enumerate(expected):
        record = records[f'index{i}']
        errors = compare(spec, by_name[name]['values'], record['params'], fmt)
        if errors:
            ok = False
            lines.append(f'FAIL index {i} {name!r} not loaded: ' + '; '.join(errors))
            continue
        reported = 'no index' if record['index'] < 0 else f'index {record["index"]}'
        lines.append(f'PASS index {i} {name!r} loaded (REAPER then shows {record["name"]!r}, {reported}): '
                     + '; '.join(f'{p[0]} {p[5]}' for p in record['params']))
        if record['name'] != name or record['index'] not in (i, -1):
            lines.append(f'NOTE REAPER shows {record["name"]!r} ({reported}) after loading index {i} {name!r}')
    fresh = records.get('fresh0')
    if fresh is not None:
        loaded = not compare(spec, by_name[expected[0]]['values'], fresh['params'], fmt)
        lines.append(f'NOTE index 0 {expected[0]!r} selected first on a fresh instance: '
                     + ('loaded' if loaded else 'not loaded (values stayed at their defaults)')
                     + f'; REAPER then reports {fresh["name"]!r}')
    return ok, lines


class Checks:
    """Stands in for delay_checks inside delay.py's runner."""
    write_input = staticmethod(delay_checks.write_input)
    synced_delay_ms = staticmethod(delay_checks.synced_delay_ms)
    LENGTH_SECONDS = delay_checks.LENGTH_SECONDS

    def __init__(self, check):
        self.check_directory = check


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--format', required=True, choices=FORMATS)
    parser.add_argument('--bundle', type=Path, required=True)
    parser.add_argument('--product', required=True, help='product name as REAPER lists it, without the prefix')
    parser.add_argument('--expect', type=Path, required=True, help='JSON parameter ranges and preset values')
    parser.add_argument('--reaper', type=Path)
    parser.add_argument('--work', type=Path, help='new work directory (default: target/reaper-presets/...)')
    parser.add_argument('--timeout', type=float, default=240.0)
    parser.add_argument('--ini', action='append', default=[],
                        help="extra disposable reaper.ini entry, passed to delay.py (for example a macOS audio device)")
    arguments = parser.parse_args(argv)
    spec = json.loads(arguments.expect.read_text())
    stamp = datetime.datetime.now().strftime('%Y%m%d-%H%M%S')
    work = (arguments.work or delay.ROOT / 'target' / 'reaper-presets' / f'{arguments.format}-{stamp}').resolve()
    original_prepare = delay.prepare

    def prepare(work_dir, fmt, bundle, fx_name, quit_after, extra_ini, env_path=False, windows_work=None,
                mac_arch=None):
        if windows_work is not None:
            raise SystemExit('preset harness supports native macOS/Linux runs, not --windows-root')
        ini, script, env = original_prepare(work_dir, fmt, bundle, fx_name, quit_after, extra_ini, env_path,
                                            None, mac_arch)
        config = {'root': script.parent.as_posix(), 'resource': ini.parent.as_posix(), 'format': fmt,
                  'product': arguments.product, 'parameters': len(spec['parameters']), 'quit': quit_after}
        script.write_text('RAVET_PRESETS = ' + delay.lua_value(config) + '\n' + (HERE / 'presets.lua').read_text())
        return ini, script, env

    delay.FORMATS = {key: value for key, value in delay.FORMATS.items() if key in FORMATS}
    delay.ISOLATED_BUNDLE_ID = 'org.ravet.reaper-presets-harness'
    delay.prepare = prepare
    delay.delay_checks = Checks(lambda output: check_directory(output, spec, arguments.format))
    command = ['--format', arguments.format, '--bundle', str(arguments.bundle), '--work', str(work),
               '--timeout', str(arguments.timeout)]
    if arguments.reaper:
        command += ['--reaper', str(arguments.reaper)]
    for item in arguments.ini:
        command += ['--ini', item]
    return delay.main(command)


if __name__ == '__main__':
    sys.exit(main())
