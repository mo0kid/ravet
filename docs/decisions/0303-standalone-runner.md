# 0303: A generic standalone runner for plug-in products

**Date:** 11 December 2026  
**Status:** Prototype in `ravet-plugin` (`standalone` feature), `ravet-midi-device`
(arrival times, `MidiBlockClock`) and `ravet-webview` (assets in standalone
windows, MIDI outputs in the settings popup). Evidence: macOS arm64 only (see
[work status](../WORK_STATUS.md#standalone-runner)). Windows and Linux compile
paths exist but have not been built or run.

## Context

The 0.1.0 release deferred the generic standalone runner
([0.1.0 section 3](../releases/0.1.0.md#3-standalone-runner--deferred-to-after-010)).
Standalone applications existed, but each did the plumbing itself: the DW-303
application and the interactive examples enumerate devices, open and rebuild
streams, route MIDI (at block start) and keep their own state file. The
[0.2.0 plan](../releases/0.2.0.md#3-standalone-runner-carried-over-from-010)
carries the items over. The pieces were already in place: `StandaloneWindow`
with the standard Audio/MIDI popup, `ravet-device` streams, `ravet-midi-device`
inputs, and the plug-in exports' processor wrapper, parameter cache and editor
bridge.

## Decision

- **One call runs a product.** `ravet_plugin::standalone::run::<P>(RunnerOptions)`
  runs any `PluginExport` product on the main thread until its window closes.
  The window is named after the product (so the macOS application menu reads
  "Quit <product>"), shows the product's editor or a generated parameter page,
  and has the standard settings popup. `check_hidden` runs the same window
  hidden with scripted checks, for fixtures.
- **The runner answers the popup.** `IoInventory::scan` lists outputs, inputs,
  MIDI inputs and MIDI outputs in the popup's schema; applications with their
  own windows can use it too. `StartRequest::parse` validates the popup's
  `start` action. Start opens the output (or a clocked duplex stream when an
  input is chosen), Stop pauses and drops it, and a rate mismatch is reported
  with the popup's `sample_rate_mismatch` signal.
- **The engine is the plug-in exports' processor.** The device callback runs
  the product's processor wrapped exactly as in the exports (automation and
  bypass policies, note model with MIDI 1 output, denormal guard), so a product
  behaves the same in a host and standalone.
- **Engine ownership across stream rebuilds.** The product instance (parameter
  cache and extra state) belongs to the runner. Each Start creates a fresh
  processor from the instance and prepares it for the new device; Stop or a
  device change drops it with the stream. No processor is shared between
  streams, and the callback takes no locks: parameters are compared against the
  lock-free cache once per block (a restore resends them all), and MIDI comes
  through lock-free queues.
- **MIDI timing.** `ravet-midi-device` records each packet's arrival on the
  process's monotonic clock. `MidiBlockClock` maps arrival times to sample
  offsets one block late: a block covers arrivals during the previous block
  period, spread over its frames. Messages keep their relative timing at the
  cost of one block of latency; before, the examples delivered every message at
  offset 0.
- **MIDI outputs.** The popup gains an `io.midi_outputs` list and a
  `midi_outputs` start field. The product's generated MIDI is copied in the
  callback to a lock-free queue and sent by a sender thread, because MIDI output
  calls may block. Messages leave within about a millisecond of their block;
  offsets within a block are not kept.
- **State on quit.** The instance's state envelope is loaded at launch and
  written (atomically, through a temporary file) when the window closes, in
  `<data directory>/RAVET/<plugin ID>/state.ravet`.
- **Window size.** Products whose editor is not resizable get a fixed-size
  window through the existing content constraints (macOS only; the constraint
  installation is macOS only).
- **No device.** With no audio output, the runner still opens: the editor and
  state work, and the popup says no output is available.

## Alternatives rejected

- **A separate runner crate.** The runner needs the exports' private wrapper
  and editor bridge; keeping it in `ravet-plugin` behind a feature avoids making
  those public.
- **MIDI host timestamps instead of arrival times.** Backend timestamps are
  connection-local and use different clocks per platform; the arrival clock is
  the one the audio callback can read.
- **Reusing one processor across streams.** It would need the processor to move
  back from the device callback or a lock around it; recreating it from the
  instance keeps state where it already lives.

## Consequences

- f32 processing only: the runner requires `Processor<f32>`, so products
  declaring `Precision::F64` alone are refused at compile time. (Changed by
  [decision 0309](0309-standalone-midi2-sysex-precision.md): `run_standalone!`
  processes at the declared precision; `run` stays f32.)
- Auxiliary buses are refused at Start; generated MIDI loses its offsets.
- File dialogs, headless processing without a window, and Windows/Linux runs
  remain open.
- Update, 11 December 2026: [decision 0310](0310-standalone-headless.md) adds
  an opt-in internal clock for processing without an audio device, and fixed
  windows on Windows and Linux.
- Update, 13 December 2026: [decision 0314](0314-standalone-editing-while-stopped.md)
  keeps an idle processor on the main thread while no stream runs, so the
  editor works before Start and after Stop. Each new processor now receives
  every value at preparation, as in the exports.
