"""Pitch checks for RAVET MPE Synth's REAPER render (decision 0302).

The product's lower MPE zone makes channels 2 and 3 member channels. A4 on
channel 2 and A3 on channel 3 sound from 0.2 to 1.8 s; a member-channel bend of
+2048 on channel 2 at 1.0 s raises only A4, by 2048 / 8191 x 48 semitones.
Single-bin DFT amplitudes over two windows must show each note at its
expected frequency and nothing at the frequencies it left or never had.
"""
import math
from pathlib import Path
from delay_checks import read_wav, write_input, synced_delay_ms, LENGTH_SECONDS  # noqa: F401 (used by delay.py)

CASES = ('mpe',)
RATE = 48000
BENT = 440.0 * 2 ** (2048 / 8191 * 48 / 12)
# (window start s, window end s, frequencies present, frequencies absent)
WINDOWS = ((.4, .9, (220.0, 440.0), (BENT,)), (1.2, 1.7, (220.0, BENT), (440.0,)))
# Each voice: 0.2 x level 0.5 x velocity 1 = 0.1 peak.
PRESENT, ABSENT = .07, .005


def amplitude(samples, start, end, frequency):
    first, last = int(start * RATE), int(end * RATE)
    real = imaginary = 0.0
    step = 2 * math.pi * frequency / RATE
    for index in range(first, last):
        real += samples[index] * math.cos(step * index)
        imaginary += samples[index] * math.sin(step * index)
    return 2 * math.hypot(real, imaginary) / (last - first)


def check_case(name, rate, channels):
    assert rate == RATE, f'{name}: rate {rate}'
    assert len(channels) == 2 and all(len(c) == 2 * RATE for c in channels), f'{name}: shape'
    readings = []
    for start, end, present, absent in WINDOWS:
        for frequency in present:
            value = amplitude(channels[0], start, end, frequency)
            assert value > PRESENT, f'{name}: {frequency:.1f} Hz missing in {start}-{end} s ({value:.4f})'
            readings.append(f'{frequency:.1f} Hz {value:.3f}')
        for frequency in absent:
            value = amplitude(channels[0], start, end, frequency)
            assert value < ABSENT, f'{name}: {frequency:.1f} Hz present in {start}-{end} s ({value:.4f})'
            readings.append(f'{frequency:.1f} Hz absent {value:.4f}')
    assert channels[0] == channels[1], f'{name}: channels differ'
    return f'PASS {name}: bent member note moved, other member note kept its pitch ({"; ".join(readings)})'


def check_directory(output: Path):
    lines = []
    log = output / 'delay-host.log'
    text = log.read_text() if log.exists() else ''
    ok = 'DONE PASS' in text and 'FAIL ' not in text
    if not ok:
        lines.append('FAIL host checks incomplete')
    for name in CASES:
        try:
            lines.append(check_case(name, *read_wav(output / (name + '.wav'))))
        except (OSError, ValueError, AssertionError) as error:
            ok = False
            lines.append('FAIL ' + str(error))
    return ok, lines
