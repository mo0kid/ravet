"""Synthetic regression tests for the MPE render checks."""
import math
import unittest
import mpe_checks as checks


def render(bend=True, other=True):
    samples = [0.0] * (2 * checks.RATE)
    for index in range(int(.2 * checks.RATE), int(1.8 * checks.RATE)):
        t = index / checks.RATE
        high = checks.BENT if bend and t >= 1.0 else 440.0
        value = .1 * math.sin(2 * math.pi * high * t)
        if other:
            value += .1 * math.sin(2 * math.pi * 220.0 * t)
        samples[index] = value
    return [samples, list(samples)]


class MpeChecks(unittest.TestCase):
    def test_independent_member_notes_pass(self):
        self.assertIn('PASS', checks.check_case('mpe', checks.RATE, render()))

    def test_missing_bend_or_note_fails(self):
        for audio in (render(bend=False), render(other=False)):
            with self.assertRaises(AssertionError):
                checks.check_case('mpe', checks.RATE, audio)

    def test_channel_bend_applied_to_both_notes_fails(self):
        audio = render()
        for index in range(checks.RATE, int(1.8 * checks.RATE)):
            t = index / checks.RATE
            audio[0][index] = .1 * math.sin(2 * math.pi * checks.BENT * t) + \
                .1 * math.sin(2 * math.pi * 220.0 * 2 ** (2048 / 8191 * 4) * t)
        audio[1] = list(audio[0])
        with self.assertRaises(AssertionError):
            checks.check_case('mpe', checks.RATE, audio)


if __name__ == '__main__':
    unittest.main()
