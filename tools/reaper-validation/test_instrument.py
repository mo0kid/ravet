"""Synthetic regression tests for instrument render checks and disposable setup."""
import tempfile
import unittest
from pathlib import Path
import instrument
import instrument_checks as checks


def samples(name):
    channels = [[0.0] * 96000 for _ in range(2)]
    for channel in channels:
        for start, level in ((24000, .25), (48000, .25 if name == 'cc_off' else .25 * 64 / 127)):
            channel[start:start + 64] = [level * (1 if i % 2 == 0 else -1) for i in range(64)]
    return channels


class InstrumentChecks(unittest.TestCase):
    def test_exact_samples_and_failures(self):
        for name in checks.CASES:
            with self.subTest(name=name):
                audio = samples(name)
                self.assertIn('PASS', checks.check_case(name, 48000, audio))
                for frame, value in ((23999, .25), (48000, 0), (48064, .01)):
                    old = audio[0][frame]
                    audio[0][frame] = value
                    with self.assertRaises(AssertionError):
                        checks.check_case(name, 48000, audio)
                    audio[0][frame] = old

    def test_incomplete_host_log_never_passes(self):
        with tempfile.TemporaryDirectory() as directory:
            ok, lines = checks.check_directory(Path(directory))
            self.assertFalse(ok)
            self.assertIn('FAIL host checks incomplete', lines)

    def test_prepare_uses_only_new_work_directory(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            bundle = root / 'synth.clap'
            bundle.write_text('fixture')
            work = root / 'work'
            ini, script, _ = instrument.prepare(work, 'clap', bundle, 'CLAPi: RAVET Evidence Synth', True, [])
            self.assertIn(str(work / 'plugins' / 'clap'), ini.read_text())
            text = script.read_text()
            self.assertIn('RAVET_SYNTH = ', text)
            self.assertIn('GetResourcePath()', text)
            self.assertIn('TrackFX_SetPinMappings', text)
            # The saved project is reopened so the deferred quit meets no save prompt.
            self.assertIn("Main_openProject('noprompt:' .. C.root .. '/instrument.rpp')", text)
            self.assertIn('reaper.defer(function() reaper.Main_OnCommand(40004,0) end)', text)
            self.assertIn(str(work / 'resource'), text)
            with self.assertRaises(FileExistsError):
                instrument.prepare(work, 'clap', bundle, '', True, [])

    def test_windows_preparation_rewrites_script_paths(self):
        from pathlib import PureWindowsPath
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            bundle = root / 'synth.clap'
            bundle.write_text('fixture')
            work = root / 'clap-1'
            windows = PureWindowsPath(r'C:\Users\tester\runs\clap-1')
            ini, script, _ = instrument.prepare(work, 'clap', bundle, 'CLAPi: RAVET Evidence Synth', True, [],
                                                windows_work=windows)
            text = ini.read_text()
            self.assertIn('clap_path_win64=C:\\Users\\tester\\runs\\clap-1\\plugins\\clap\n', text)
            self.assertIn('[audioconfig]\nmode=2\n', text)
            lua = script.read_text()
            self.assertTrue(lua.startswith(
                'RAVET_SYNTH = {root = [==[C:\\Users\\tester\\runs\\clap-1\\output]==], '
                'resource = [==[C:\\Users\\tester\\runs\\clap-1\\resource]==]'), lua[:200])
            self.assertNotIn(root.as_posix(), lua.split('\n', 1)[0])
            self.assertEqual(script.name, 'ravet-delay-check.lua')  # the name run-windows.ps1 starts


if __name__ == '__main__':
    unittest.main()


class PrepareSignatureTests(unittest.TestCase):
    def test_wrapper_accepts_every_delay_prepare_parameter(self):
        """The instrument wrapper must track delay.prepare's parameters (e.g. mac_arch)."""
        import inspect
        import delay
        wrapped = list(inspect.signature(delay.prepare).parameters)
        wrapper = list(inspect.signature(instrument.prepare).parameters)
        self.assertEqual(wrapper, wrapped)
