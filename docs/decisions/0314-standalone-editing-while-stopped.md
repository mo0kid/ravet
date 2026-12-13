# 0314: Editing in the standalone runner while audio is stopped

**Date:** 13 December 2026  
**Status:** Prototype in `ravet-plugin` (`standalone` feature). Evidence: see
[work status](../WORK_STATUS.md#standalone-editing-while-stopped).

## Context

[Decision 0303](0303-standalone-runner.md) gave the standalone runner one
processor per stream: Start creates and prepares a processor from the
runner-owned instance, and Stop drops it. Before the first Start and while
audio was stopped, no processor existed. That left gaps in the editor before
Start or after Stop:

- **Product messages did nothing.** Products whose processor acts on editor
  messages, such as a hardware-style front panel whose session queues button
  presses for the processor to apply at block start, got no block. Presses
  piled up in the product's queue, pattern memory and the rest of the extra
  state did not change, and the panel's lamps and selection (published by the
  processor) did not update. A product had to be started before it could be
  edited.
- **Values reached a new processor late.** A fresh processor received the
  current parameter values as events in its first audio block. Smoothing then
  started from the processor's defaults, and latency read after `prepare`
  ignored the values. The CLAP and native exports instead send every value in
  a zero-frame block when they activate a processor, then reset it.
- **Large edit bursts were lost.** The editor bridge writes a value to the
  parameter cache only if its edit fits the bridge's 256-edit queue. The runner
  emptied that queue once per window pump, so a page that applied a preset as
  hundreds of commits in one pump lost the values after the queue filled.

Parameter values themselves were never lost: the editor writes them to the
shared cache, which the next stream and the saved state read.

## Decision

- **An idle processor while stopped.** When no stream runs (at launch, after
  Stop, and after a failed Start) the session keeps a processor from the
  instance, wrapped and prepared like a stream's (at the last started rate, or
  48 kHz, for 512 frames). After every window pump the runner gives it a
  zero-frame block on the main thread (`Engine::process_idle`). The block
  carries parameter values changed since the last block and no audio or MIDI.
  No time passes in it, so a sequencer does not run. The product does its
  block-start work: it applies queued editor messages, updates its extra state
  and publishes editor feedback.
- **One processor per instance at a time.** The idle processor is deactivated
  and dropped before Start creates the stream's processor, and recreated only
  after the stream (and its processor) has been dropped. Products may assume
  that one processor uses the instance's shared data at a time.
- **Values at preparation, as in the exports.** `Engine::prepare` sends every
  cached value in a zero-frame block and then resets the processor. Values
  edited before Start, while stopped, or between streams after a device change
  are in place before the first audio block. Later blocks deliver changes only.
- **MIDI waits for frames.** Zero-frame blocks leave MIDI input queued, so the
  first block with frames delivers it at its arrival offset. Before this, MIDI
  in a zero-frame device callback arrived at offset 0.
- **Quit applies pending edits.** On quit the runner stops audio, runs a last
  idle block (so messages that arrived since the last pump reach the
  processor), drops the idle processor, and then saves the state. Edits made
  while stopped are saved.
- **The edit queue is drained at once.** A standalone runner has no host to
  send edits to, so the editor target discards them as they are queued. The
  queue never fills, and every edit's value reaches the cache.
- **Fixtures can check saved state.** `check_hidden_with` keeps saved state
  disabled by default, but an explicit `RunnerOptions::state_path` is now
  loaded at launch and saved when the checks end. This lets a fixture check
  what a session saves without touching the user's state file.

## Alternatives rejected

- **Moving one processor between the main thread and streams.** It would keep
  processor-held state across Stop and Start, but every kind of stream would
  have to hand its processor back when it stops, and the processor would be
  prepared again for each device. The export contract already
  places data that outlives a processor in the instance, because formats
  recreate processors.
- **Running the internal clock silently while stopped.** Time would pass, so a
  sequencer would play and burn CPU with no audio. Zero-frame blocks apply
  edits without that.
- **A product hook for applying edits while stopped.** Every product would
  need a second code path for work its processor already does at block start.

## Consequences

- Products must accept zero-frame blocks, as the exports already require (they
  synchronize with one at activation, and the frozen bypass policy sends them).
  An idle processor costs one zero-frame block per pump, about 100 per second.
- State held only by a processor, rather than by the instance, is still lost
  at every Start and Stop, as on every reactivation in a host. Examples are the
  current selection of a panel whose editor state lives in the processor.
  Products should keep it in the instance.
- A product the engine refuses (auxiliary buses) or that fails to prepare runs
  no idle processor. Its parameter edits still go to the cache and apply at the
  next Start.
- Evidence is from macOS arm64 only. The idle processor runs on the main thread
  on every platform, but Windows and Linux have not been run with this change.
