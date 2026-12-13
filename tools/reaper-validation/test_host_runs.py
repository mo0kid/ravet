"""Synthetic regression tests for the session, preset and fixture checks."""
import base64
import json
import struct
import tempfile
import unittest
from pathlib import Path

import delay_checks
import fixture
import presets
import session

HERE = Path(__file__).resolve().parent


def write_wav64(path, channels):
    frames = len(channels[0])
    data = b''.join(struct.pack('<' + 'd' * len(channels), *(c[f] for c in channels)) for f in range(frames))
    delay_checks.write_wav(path, fixture.RATE, len(channels), 64, data, float_format=True)


def fixture_render(marker, phase='reopen', latched=fixture.LATCHED, sidechain=True):
    frames = round(fixture.LENGTH * fixture.RATE)
    main_l, main_r, stem_l, stem_r = ([0.0] * frames for _ in range(4))
    for seconds in delay_checks.IMPULSE_SECONDS:
        main_l[round(seconds * fixture.RATE)] = delay_checks.AMPLITUDES[0] * fixture.GAIN
    for frame in range(frames):
        main_r[frame] = marker
        if phase == 'reopen' or frame >= round(fixture.SYSEX_TIME * fixture.RATE):
            stem_r[frame] = latched
    if sidechain:
        stem_l[round(fixture.SIDECHAIN_SECONDS * fixture.RATE)] = fixture.SIDECHAIN_AMPLITUDES[0]
    return [main_l, main_r, stem_l, stem_r]


class FixtureChecks(unittest.TestCase):
    def check(self, channels, phase='reopen'):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'render.wav'
            write_wav64(path, channels)
            return fixture.check_render(path, phase)

    def test_markers_tell_processor_and_buffer_precision(self):
        for value, kind in ((fixture.F32_MARKER, 'f32'), (0.1, 'f64'), (fixture.F64_NARROWED, 'f64-narrowed')):
            ok, lines, found = self.check(fixture_render(value))
            self.assertTrue(ok, lines)
            self.assertEqual(found, kind)

    def test_created_render_waits_for_the_sysex(self):
        ok, lines, _ = self.check(fixture_render(0.1, phase='create'), phase='create')
        self.assertTrue(ok, lines)

    def test_lost_extra_state_or_sidechain_fails(self):
        for channels in (fixture_render(0.1, latched=0.0), fixture_render(0.1, sidechain=False)):
            ok, _, _ = self.check(channels)
            self.assertFalse(ok)

    def test_unknown_marker_fails(self):
        ok, lines, kind = self.check(fixture_render(0.3))
        self.assertFalse(ok)
        self.assertEqual(kind, 'unknown')

    def test_reaper_wav_configuration_is_64_bit_float(self):
        self.assertEqual(base64.b64decode(fixture.WAV64), b'evaw@\x00\x01')


class SessionChecks(unittest.TestCase):
    def test_reaper_program_name_record_is_recognised(self):
        record = base64.b64encode(b'\x00Slapback\x00\x00\x00\x00\x00').decode()
        self.assertEqual(session.program_name(['state', record]), 'Slapback')
        self.assertEqual(session.program_name(['state', 'AAAAAAAA']), '')
        self.assertIsNone(session.program_name(['state', 'not base64!']))
        self.assertIsNone(session.program_name([base64.b64encode(b'RAVETSTA').decode()]))

    def test_reopened_values_must_match(self):
        with tempfile.TemporaryDirectory() as directory:
            created, reopened = Path(directory, 'c'), Path(directory, 'r')
            created.mkdir()
            reopened.mkdir()
            (reopened / 'delay-host.log').write_text('DONE PASS session reopen\n')
            (created / 'edited.tsv').write_text('0\tGain\t0.750000000\t1.5\n')
            (created / 'edited-state.txt').write_text('AAAA\n')
            (reopened / 'reopened-state.txt').write_text('AAAA\n')
            (reopened / 'reopened.tsv').write_text('0\tGain\t0.750000000\t1.5\n')
            self.assertTrue(session.check_reopen(reopened, created)[0])
            (reopened / 'reopened.tsv').write_text('0\tGain\t0.250000000\t0.5\n')
            self.assertFalse(session.check_reopen(reopened, created)[0])


class PresetChecks(unittest.TestCase):
    spec = json.loads((HERE / 'delay-presets.json').read_text())

    def test_physical_values_from_normalized_or_reported_ranges(self):
        time = self.spec['parameters'][0]
        self.assertAlmostEqual(presets.physical(time, 0.5, 0, 1, 0.5), 2000 ** 0.5)
        self.assertEqual(presets.physical(time, 90, 1, 2000, 0.0), 90)

    def test_lv2_inverts_enabled(self):
        # LV2 lists the Bypass parameter as an inverted "Enabled" port; REAPER
        # reports the declared ranges, so values are physical.
        values = {'Time': 90, 'Feedback': 10, 'Mix': 25, 'Enabled': 1, 'Ping-pong': 0, 'Sync': 0, 'Division': 4,
                  'Tone': 6000}
        params = []
        for parameter in self.spec['parameters']:
            name = parameter.get('lv2', {}).get('name', parameter['name'])
            params.append((name, values[name], parameter['min'], parameter['max'], 0.0, ''))
        slapback = self.spec['presets'][0]['values']
        self.assertEqual(presets.compare(self.spec, slapback, params, 'lv2'), [])
        # The same readings are not the defaults (Sync off, Time 90 ms ...).
        self.assertTrue(presets.compare(self.spec, {}, params, 'lv2'))

if __name__ == '__main__':
    unittest.main()
