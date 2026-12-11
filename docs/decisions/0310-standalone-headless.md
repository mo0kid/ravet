# 0310: Processing without an audio device, and fixed-size windows on every platform

**Date:** 11 December 2026  
**Status:** Prototype in `ravet-plugin` (`standalone` feature, `standalone::clock`)
and `ravet-webview` (`StandaloneWindow::set_content_constraints`). Evidence:
see [work status](../WORK_STATUS.md#standalone-headless).

## Context

[Decision 0303](0303-standalone-runner.md) left two standalone-runner items of
the [0.2.0 plan](../releases/0.2.0.md#3-standalone-runner-carried-over-from-010)
open:

- **No device.** Without an audio output the runner opened with a working
  editor and state, but nothing ran the processor, so MIDI in and out, meters
  and editor feedback stopped too. A MIDI-only product, a machine without an
  audio interface, or a test rig had no way to run the engine.
- **Fixed size.** The runner fixed the window of a product whose editor is not
  resizable on macOS only. The Windows and Linux windows already accepted
  content constraints, but the runner did not install them there, a GTK window
  not yet shown had no measured content (so installation failed), and neither
  platform removed its resize border or maximize button.

[AGENTS.md](../../AGENTS.md) requires standalone UI projects to keep the
standard Audio/MIDI settings popup by default (`StandaloneOptions::io_settings`).

## Decision

- **An internal clock, offered in the popup, opt-in.** With
  `RunnerOptions::internal_clock`, the popup lists one more output, "Internal
  clock (no audio output)" (`clock::CLOCK_OUTPUT_ID`). It is an ordinary entry
  in the popup's `io.outputs` schema (44.1 to 96 kHz, buffers of 32 to 4,096
  frames, channels for the product's main outputs), so the popup needs no
  change and saved selections restore it like a device. Starting it runs the
  same `Engine` a device would run on a `ClockStream` thread and discards the
  audio; MIDI inputs and outputs, parameter delivery, meters and editor
  feedback work as with a device. It is off by default, because a product that
  appears to run while producing no sound would surprise users who expect
  audio; applications opt in (the MPE synth example with `--internal-clock`).
- **The clock's contract.** Block `n` is due `n * frames / rate` seconds after
  the start, computed from the block count (`BlockSchedule`, no drift). The
  thread sleeps until each deadline and has no real-time priority, so blocks
  start within the operating system's sleep granularity. A late block is
  followed at once by the next until the schedule is met; after a stall of more
  than eight blocks the schedule restarts instead of catching up in a burst.
  Processing allocates nothing (as on a device). The processor is prepared on
  the caller's thread, so a prepare error reaches the popup's status.
- **Start validation.** `clock_request` validates the clock's start action
  without touching devices: refused when the application did not enable it,
  with an audio input selected (the clock has none), at an unlisted rate or
  buffer, or with no output pair. A buffer of 0 means 512 frames.
- **Headless without a window: public parts, not a new entry point.** The
  window stays the runner's only front end, with the standard popup. An
  application without a window (a test rig, a MIDI utility) composes the public
  parts itself: `RunnerShared::new`, `Engine::new` and `ClockStream::start`.
  A windowless `run` variant would need its own answers for device selection,
  persistence and quitting; none is needed yet.
- **Fixed size on every platform.** The runner installs equal minimum and
  maximum content constraints on macOS, Windows and Linux. Equal bounds make a
  fixed window natively: Windows removes the sizing border and maximize button
  (and caps the maximized size), and GTK makes the window non-resizable, which
  hides its maximize button, with the content requesting the fixed size.
  Clearing or widening the policy restores both. A live window not yet laid
  out (a GTK window before it is shown) fits its creation size, so the policy
  can be installed before the first pump.

## Alternatives rejected

- **Starting the clock automatically when no output exists.** Silent fallback
  hides a missing device; an explicit popup entry shows what runs.
- **A null `cpal` host.** It would add a fake device to every `ravet-device`
  listing and still need its own timing thread; the clock belongs to the runner.
- **A windowless `run_headless` now.** See above; the parts are public.
- **A new `StandaloneOptions` field for fixed size.** Every literal of the
  options struct in the repository and in consumers would need changing; equal
  content constraints already express a fixed size.

## Consequences

- The clock is not a real-time thread: block timing jitters by the sleep
  granularity, and heavy load delays blocks. Its MIDI timing follows the same
  `MidiBlockClock` mapping as a device (one block late).
- No audio input while on the clock; generated MIDI keeps its one-millisecond
  sender delay and loses offsets within a block, as with a device.
- Fixed windows depend on the window manager honouring the native hints on
  Linux; tiling window managers may still tile a window.
