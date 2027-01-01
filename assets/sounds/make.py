#!/usr/bin/env python3
"""Makes the sounds of the island, next to this file: python3 assets/sounds/make.py

Everything is computed here from sines; no recording and no sound of another program is used.
Each note is a few partials that fade at their own speed, as in a struck bar of wood or metal,
with a little frequency modulation in the first moment, which the ear takes for the mallet.
"""

import math
import struct
import wave
from pathlib import Path

RATE = 48000
LOUDNESS = -14.0  # LUFS, of the loudest 0.4 s
PEAK = -3.5  # dBFS, which wins over the loudness

# (times the frequency, strength, seconds until it is down to 1/e)
WOOD = [(1, 1, 0.16), (2, 0.16, 0.10), (3.93, 0.12, 0.045), (9.2, 0.02, 0.015)]
GLASS = [(1, 1, 0.30), (2, 0.28, 0.20), (3.01, 0.10, 0.12), (5.2, 0.035, 0.06)]
# The two lowest are a little apart, so that it breathes.
BELL = [(1, 1, 0.55), (1.003, 0.5, 0.6), (2, 0.32, 0.38), (2.99, 0.14, 0.24), (4.2, 0.05, 0.12)]

# seconds, then the notes: start, frequency, strength, partials, glide (the frequency it
# comes from, as a factor)
SOUNDS = {
    # Two steps down: something runs out.
    "low-battery": (0.85, [(0.0, 587.33, 0.9, WOOD, 1), (0.17, 440.0, 1.0, WOOD, 1)]),
    # A fourth up, and light.
    "event": (1.2, [(0.0, 659.26, 0.8, GLASS, 1), (0.13, 880.0, 1.0, GLASS, 1)]),
    # One calm stroke with its fifth.
    "chime": (1.5, [(0.0, 523.25, 1.0, BELL, 1), (0.03, 783.99, 0.4, BELL, 1)]),
    # Three steps up, and the last one again: get going.
    "time-to-leave": (
        1.3,
        [
            (0.0, 493.88, 0.8, GLASS, 1),
            (0.14, 587.33, 0.85, GLASS, 1),
            (0.28, 739.99, 1.0, GLASS, 1),
            (0.52, 739.99, 0.75, GLASS, 1),
        ],
    ),
    # A bolt: two short knocks, the second one lower.
    "lock": (0.4, [(0.0, 523.25, 0.6, WOOD, 1.06), (0.07, 349.23, 1.0, WOOD, 1.06)]),
    # The way back, and open at the end.
    "unlock": (0.6, [(0.0, 392.0, 0.6, WOOD, 0.95), (0.08, 587.33, 1.0, GLASS, 0.97)]),
}


def note(out, start, frequency, strength, partials, glide):
    first = round(start * RATE)
    phase = 0.0
    for i in range(first, len(out)):
        t = (i - first) / RATE
        # Comes up in 6 ms without an edge.
        attack = 0.5 - 0.5 * math.cos(math.pi * min(t / 0.006, 1))
        phase += 2 * math.pi * frequency * (1 + (glide - 1) * math.exp(-t / 0.02)) / RATE
        mallet = 0.5 * math.exp(-t / 0.012) * math.sin(3.5 * phase)
        value = 0.0
        for ratio, level, fade in partials:
            value += level * math.exp(-t / fade) * math.sin(ratio * phase + mallet)
        out[i] += strength * attack * value


def filtered(samples, b, a):
    x1 = x2 = y1 = y2 = 0.0
    out = []
    for x in samples:
        y = b[0] * x + b[1] * x1 + b[2] * x2 - a[0] * y1 - a[1] * y2
        x2, x1, y2, y1 = x1, x, y1, y
        out.append(y)
    return out


def loudness(samples):
    """ITU-R BS.1770 at 48 kHz, of the loudest 0.4 s. A shorter sound has silence around it."""
    shelf = (1.53512485958697, -2.69169618940638, 1.19839281085285)
    k = filtered(samples, shelf, (-1.69065929318241, 0.73248077421585))
    k = filtered(k, (1, -2, 1), (-1.99004745483398, 0.99007225036621))
    window = round(0.4 * RATE)
    total = [0.0]
    for x in k + [0.0] * max(0, window - len(k)):
        total.append(total[-1] + x * x)
    most = max(total[i + window] - total[i] for i in range(0, len(total) - window, 480))
    return -0.691 + 10 * math.log10(most / window)


def make(seconds, notes):
    out = [0.0] * round(seconds * RATE)
    for n in notes:
        note(out, *n)
    # Down to nothing in the last third, or the end would be a click.
    tail = len(out) // 3
    for i in range(tail):
        out[-1 - i] *= 0.5 - 0.5 * math.cos(math.pi * i / tail)
    gain = 10 ** ((LOUDNESS - loudness(out)) / 20)
    gain = min(gain, 10 ** (PEAK / 20) / max(map(abs, out)))
    return [x * gain for x in out]


if __name__ == "__main__":
    for name, (seconds, notes) in SOUNDS.items():
        samples = make(seconds, notes)
        with wave.open(str(Path(__file__).with_name(f"{name}.wav")), "wb") as file:
            file.setparams((1, 2, RATE, 0, "NONE", ""))
            file.writeframes(b"".join(struct.pack("<h", round(x * 32767)) for x in samples))
        peak = 20 * math.log10(max(map(abs, samples)))
        print(f"{name}: {seconds} s, {loudness(samples):.1f} LUFS, peak {peak:.1f} dBFS")
