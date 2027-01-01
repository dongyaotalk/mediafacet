# MediaFacet Headless Engine & CLI API (M05–M06)

`mediafacet-engine` implements a window-free, audio-device-free playback session (`Session`), monotonic request/generation cancellation, bounded PCM and event queues, half-open `[start, end)` segment clamping, application-only linear volume gain, and a controllable `NullSink`. `mediafacet-cli` (`mediafacet`) drives the exact same engine state machine from the command line.

> [!IMPORTANT]
> The default session and CLI use `OutputMode::HeadlessNullSink`. [M06](#simulated-real-time-output-m06) adds `OutputMode::HeadlessCallback`. Both outputs are simulated and report `audible_output = false`.

## State Machine

```mermaid
stateDiagram-v2
    [*] --> Idle
    Idle --> Opening: open / open_path
    Opening --> Ready: decode open succeeded
    Opening --> Failed: I/O or decode error
    Ready --> Buffering: play (queue empty)
    Ready --> Playing: play (queue ready)
    Ready --> Paused: pause
    Ready --> Seeking: seek / set_segment
    Buffering --> Playing: first PCM block committed
    Buffering --> Ended: 0-frame immediate EOF
    Buffering --> Paused: pause
    Buffering --> Seeking: seek / set_segment
    Buffering --> Failed: decode error
    Playing --> Paused: pause
    Playing --> Seeking: seek / set_segment
    Playing --> Interrupted: sink disconnected on submit
    Playing --> Ended: decoder EOF + queue empty + presented == decoded
    Playing --> Failed: decode error
    Paused --> Buffering: play (queue empty)
    Paused --> Playing: play (queue non-empty)
    Paused --> Seeking: seek / set_segment (stays paused)
    Seeking --> Buffering: seek landed (resume_after_seek = true)
    Seeking --> Paused: seek landed (resume_after_seek = false)
    Seeking --> Failed: seek error
    Interrupted --> Playing: recover_sink (connected, queue ready)
    Interrupted --> Buffering: recover_sink (connected, queue empty)
    Ended --> Seeking: seek / set_segment
    Failed --> Opening: open / open_path (replacement)
    Idle --> Closed: close
    Ready --> Closed: close
    Playing --> Closed: close
    Paused --> Closed: close
    Seeking --> Closed: close
    Ended --> Closed: close
    Interrupted --> Closed: close
    Failed --> Closed: close
```

- `stop()` cancels any active worker job, increments `Generation`, explicitly joins and terminates the worker thread (`worker_alive == false`), clears the active track, clock and PCM queue, and transitions any non-`Closed` state back to `Idle`.
- `close()` joins and terminates the worker thread and transitions permanently to `Closed`; every subsequent command returns `Err(EngineError::Closed)`.
- `open()` / `open_path()` from any non-`Closed` state cancels prior work, bumps `SourceId` and `Generation`, clears stale PCM, and moves to `Opening` (allowing clean recovery from `Failed` or source replacement during playback).

## Requests, Generations, Events & Snapshots

- Every accepted control call (`open`, `open_path`, `select_track`, `play`, `pause`, `seek`, `set_segment`, `set_volume`, `stop`, `close`, `recover_sink`) returns a strictly increasing `RequestId`.
- Each accepted `RequestId` resolves **exactly once** via `SessionEvent::CommandFinished { request_id, kind, outcome }` where `outcome` is `Completed`, `Cancelled` (superseded by a newer `open`/`seek`/`set_segment`/`stop`/`close`), or `Failed(EngineError)`.
- **Generation fencing (`worker.rs`)**: The background decode worker exclusively owns `BoundedDecoder` (no temporary decoder borrows are shared across threads). Before and after every open, seek, and decode step, the worker checks `active_generation == ticket`. Superseded operations discard their output under the session mutex without modifying `FakeClock`, `SessionSnapshot`, or `NullSink`.
- **Bounded event queue (`BoundedEventQueue`, default and hard cap `256`)**:
  - `SessionEvent::Progress` updates are coalesced in place so high-frequency progress notifications cannot starve control events.
  - The session reserves slots for state changes, command completion and possible worker errors before accepting a command. A queued `Progress` may be evicted to deliver a terminal event. If there is insufficient room, even `close()` returns `EngineError::EventQueueFull { capacity }` before changing state. Drain pending events with `poll_events()` and retry. An empty queue needs at least four slots for open, five for play from Ready and six for seek. Smaller queues are useful for testing individual commands.
- **Immutable snapshots (`Session::snapshot`)**: Returns a cloned `SessionSnapshot` including `state`, `generation`, `format`, `selected_track`, `segment`, `volume`, `output_mode`, `audible_output: false`, `clock: Option<ClockSnapshot>`, buffer depth/peak metrics, discarded prefix/stale counters, `worker_alive`, `sink_connected`, and `last_error`.

## Accurate Seek, Prefix Trimming, Half-Open Segments & EOF Drain

- **Pending-seek anchor**: `seek(target)` re-anchors `FakeClock` immediately to `target` and bumps `Generation`, preventing stale pre-seek progress reports from flashing back to the old position.
- **Decoded-prefix trimming**: After `BoundedDecoder::seek(target)` lands on a container/packet boundary `<= target` (such as FLAC blocks or MP3 CBR/VBR MPEG frames), the worker computes `target_frame = target.to_frames(sample_rate, Rounding::Ceil)` and discards every decoded frame `< target_frame`, recording the count in `SessionSnapshot::discarded_prefix_frames`. If natural EOF occurs before `target_frame`, prefix discard clears cleanly without fabricating PCM.
- **`pause-then-seek`**: Seeking from `Ready`, `Paused`, or `Ended` sets `resume_after_seek = false`, keeps `FakeClock` in `ClockState::Paused`, settles in `PlaybackState::Paused`, and submits zero frames to `NullSink`. Rapid repeated seeks while paused preserve `resume_after_seek = false`.
- **Half-open segments `[start, end)`**: Per [ADR 0002](adr/0002-clock.md), a `Segment` maps to the exact sample frame interval `[start.to_frames(R, Rounding::Ceil), end.to_frames(R, Rounding::Ceil))`. Every emitted frame satisfies `segment.contains(frame_time)`, and no frame at or past `segment.end()` is ever committed. Seeking outside `[segment.start(), segment.end()]` returns `Err(EngineError::OutOfBounds)`; assigning a segment from another track returns `Err(EngineError::WrongTrack)`.
- **Natural EOF drain**: The worker and presentation callback both check for completion. Decoder EOF and the last presentation report can arrive in either order. The session emits one `EndOfStream` after the queue is empty and all decoded frames have been submitted and presented. Seeking directly to the end produces no frames and needs no presentation callback.
- **Output interruption**: `submit_to_sink` detects a disconnected sink on a write. With no PCM queued it returns `Ok(0)`. A failed write preserves the unsubmitted frames and freezes the clock until reconnection and `recover_sink()`.
- **Stale / wrong-track / frozen reports**: `report_presented(key, ticks, base, confidence)` delegates directly to `mediafacet-core`'s `FakeClock::report`. Reports with an old `Generation` (`StaleGeneration`), mismatched `Track` (`WrongTrack`), or non-running clock (`Frozen`) fail with `EngineError::Timeline(...)` without mutating playback state; stale and wrong-track rejections increment `rejected_stale_reports`.

## Application Volume & Resource Bounds

- `set_volume(volume: f32)` accepts only finite values in `0.0..=1.0`, normalizing `-0.0` to `+0.0`. `NaN`, `±Inf`, `< 0.0`, and `> 1.0` return `Err(EngineError::InvalidVolume)` without mutating state.
- Gain is applied solely in memory to `f32` PCM samples when submitting blocks to `NullSink` (`0.0` emits exact `+0.0_f32` silence, `0.5` scales samples by `0.5`, `1.0` passes through unchanged). System or hardware master volume is never touched.
- **Hard resource ceilings (`SessionLimits`)**:
  - `target_buffer_ms`: default `200` (`1..=max_buffer_ms`)
  - `max_buffer_ms`: default `500`, hard ceiling `500`
  - `max_buffer_bytes`: default `4 MiB`, hard ceiling `4 MiB` (`4_194_304` bytes; minimum `1024`)
  - `max_event_queue`: default `256`, hard ceiling `256`
  - `decode`: inherits `mediafacet_decode::DecodeLimits` (256 KiB probe, 64 KiB metadata, 512 KiB per-step read, 1024 max frames/block)
  - The worker fills to the target duration, capped by both hard limits. It retains at most one partial block and waits on a `Condvar` until submissions free space. `wait_settled()` can return after the first block. Use `wait_for_buffered_frames(n)` to wait for more data and check the returned depth, which may be lower at the target, at EOF or when playback stops.

## Capability & Degradation Contract

`query_engine_capability` and `ENGINE_CAPABILITIES` explicitly distinguish baseline available features from degraded or unimplemented ones:

| Capability | Status in M05 | Notes |
| --- | --- | --- |
| `HeadlessAudioSession` | `Available` | Full async command/event session, monotonic generations, bounded queues |
| `AccurateSeekAndSegments` | `Available` | Post-seek prefix trimming and exact half-open `[start, end)` clamping |
| `ApplicationVolumeGain` | `Available` | Linear `[0.0, 1.0]` PCM gain without modifying OS volume |
| `AudibleAudioOutput` | `Degraded(HeadlessNullSinkOnly)` | Fallback: deterministic `NullSink` (`audible_output = false`); real audio hardware deferred to M08 |
| `HardwareVideoDecode` | `Unavailable(NotImplementedInMilestone)` | Deferred; no video runtime dependencies linked |
| `SystemAudioCapture` | `Unavailable(NotImplementedInMilestone)` | Deferred; isolated from baseline engine |
| `HdrVideoOutput` | `Unavailable(NotImplementedInMilestone)` | Deferred; never raises macOS 11.0 baseline |

## CLI (`mediafacet-cli` / binary `mediafacet`)

`tools/mediafacet-cli` builds the `mediafacet` binary with zero additional third-party dependencies and reuses `mediafacet_engine::Session` + `NullSink` for both `probe` and `simulate`:

```sh
# Probe synthetic non-musical WAV or a user-specified local file
cargo run --locked -p mediafacet-cli --bin mediafacet -- probe --self-test
cargo run --locked -p mediafacet-cli --bin mediafacet -- probe crates/mediafacet-decode/tests/fixtures/pulse.flac

# Run deterministic headless self-test (seek, pause-then-seek, EOF drain, volume 1.0/0.5/0.0, stop join)
cargo run --locked -p mediafacet-cli --bin mediafacet -- simulate --self-test

# Simulate headless playback of a local file with optional seek/volume/segment parameters
cargo run --locked -p mediafacet-cli --bin mediafacet -- simulate crates/mediafacet-decode/tests/fixtures/pulse.mp3 --seek-ms 500 --volume 0.5
```

`simulate` applies requested positions in order before starting playback. A final seek to the exact track or segment end succeeds with zero rendered frames. A position beyond the end is rejected.

Successful `probe` and `simulate` runs print `output_mode=HeadlessNullSink` and `audible_output=false`. Missing or malformed files exit with a non-zero status code and write an error message to `stderr`.

## Simulated real-time output (M06)

Use `Session::with_realtime` to select `OutputMode::HeadlessCallback` for the session's lifetime. It returns a unique `transport::Renderer`. `submit_to_sink` and `advance_frames` belong to the M05 mode. Use the renderer exclusively for this session. The simulation always reports `audible_output = false`. [ADR 0003](adr/0003-realtime.md) defines ownership, storage, memory ordering, recovery and verification limits.

```rust
use mediafacet_engine::{EngineError, PlaybackState, Session, SessionLimits};
use mediafacet_engine::transport::OutputFormat;

fn simulate_one_period(path: &std::path::Path) -> Result<(), EngineError> {
    let format = OutputFormat {
        sample_rate: 48_000,
        channels: 2,
        max_callback_frames: 512,
    };
    let (session, mut renderer) = Session::with_realtime(SessionLimits::default(), format)?;
    session.open_path(path)?;
    let ready = session.wait_settled();
    if let Some(error) = ready.last_error {
        return Err(error);
    }
    assert_eq!(ready.state, PlaybackState::Ready);
    session.play()?;
    let primed = session.wait_for_buffered_frames(session.transport_stats()?.geometry.prefill);
    if let Some(error) = primed.last_error {
        return Err(error);
    }
    let mut samples = [0.0_f32; 512 * 2];
    let buffer = renderer.buffer(&mut samples)?;

    // Only this line runs in the simulated callback.
    let report = renderer.render(buffer);

    // Simulate presentation immediately on the control side.
    session.present_callback(report)?;
    session.close()?;
    Ok(())
}
```

### Negotiation and requests

- Set a fixed rate of 8–96 kHz, one or two interleaved f32 channels and a maximum period of 1–16,384 frames. Open fails asynchronously with `OutputFormatMismatch` on a source mismatch. Recreate the session to change format. No resampling, channel mapping or hardware volume operations occur.
- Prepare each caller-owned slice with `Renderer::buffer` outside the callback. An extent over 32,768 samples is zeroed and rejected there. `render` derives the actual frame count from the slice. Misaligned or over-period requests return `InvalidRequest` with the entire output zeroed. Counters use complete frames. Empty requests consume nothing. Inactive pulls return silence. Gain is sampled once per active pull. A muted source frame still counts as media.
- `Playing` means playback has started. Readiness depends on `geometry.prefill`, the priming flag and EOF. `wait_for_buffered_frames` is an off-thread simulation aid and can return early at EOF or when credit runs out. Always inspect the returned depth and errors. In priming, withhold media until the target is reachable or EOF is known. Media pulls keep valid samples and zero a short suffix. `Drained` means the last media was submitted. The session reaches `Ended` only after presentation.
- For already prepared PCM, `transport::channel(format, limits, generation)` returns a paused `Producer` and `Renderer`. Start via `set_running(true)`. Retain any suffix excluded by the frame count returned by `push`. Call `end_input` after the final accepted frame. Confirm monotone generation-relative media totals with `confirm_presented`. `reset` requires a strictly newer generation and leaves the producer paused.

### Clock, diagnostics and shutdown

- `snapshot` and `transport_stats` collect the submission cursor off RT. The worker reports the usable packet end as Decoded and the published prefix end as Queued. Submitted is the end of the copied media. Presented requires feedback. A callback's `generation()` and `submitted()` are immutable. Pass the original report to `present_callback` when those frames have actually played. Zero-media reports never move the clock. For delayed feedback use `report_presented` with the original clock key, absolute source time and confidence. Deliver feedback independently of new media requests, including the last period. Preserve pending reports while paused or interrupted and resume feedback on recovery.
- `TransportStats` gives per-generation submitted and presented totals, queued, staged and pending frames, connection, priming and EOF. `latency` is pending source duration, excluding device scheduling. Lifetime peaks and counters cover queue and pending depth, copied media, padded silence, underruns, refill recoveries, reconnections, invalid requests and discarded staged/unread frames. Independent counters may change during sampling. Stale worker completions and rejected reports have separate session counters.
- During active playback, `set_output_connected(false)` interrupts submission. Reconnect with `set_output_connected(true)`, then `recover_sink()`. Reopening while disconnected still requires reconnection before play. For discontinuities use seek or replacement. Accepted generation changes retire all unsubmitted old audio before returning. Already committed periods remain the host's responsibility.
- Keep event draining, stop, close, join and both endpoint drops on the control side. Return the renderer only after the last callback exits. Stop allows reopening. Close is permanent. While waiting for shutdown, an uncooperative input reader can delay worker exit.
