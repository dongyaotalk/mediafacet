# ADR 0003 · Bounded PCM and generation changes

**Accepted for M06** · [Task #11](https://github.com/dongyaotalk/mediafacet/issues/11) · [API](../api.md) · [Tests](../../crates/mediafacet-engine/tests/transport.rs)

M05's `NullSink` is useful for inspecting headless playback. Its submission path allocates a scaled copy and locks session and sink state. A device callback needs a bounded operation independent of the decode worker. Keep the M05 path for the CLI and offer an exclusive second mode through `Session::with_realtime`. Both modes share commands, event reservations, half-open segment trimming and [ADR 0002](0002-clock.md). Neither opens a device.

## One producer, one consumer

```text
source → decoder worker → fixed interleaved f32 scratch → SPSC frame ring
                                                             ↓
control ← presentation feedback ← simulated device ← Renderer::render
   └── credit, commands, gain, admission and generation ──→ worker / ring
```

- The worker owns the decoder and one packet buffer. It performs I/O, conversion, prefix trimming and validation. `decode_packet_into` writes directly into that buffer. `seek_packet` leaves even WAV prefix removal to the worker. This avoids accumulating the M04 block reader's pending packet, returned block and seek remainder. A discontinuous source frame or incompatible rate/channel count fails before that burst is published.
- Control and worker serialize all access to the single `Producer` under the session mutex. Only the worker publishes PCM. A standalone `channel` has one caller feeding borrowed PCM. Endpoints have no clone operation. Publication and rendering each require an exclusive mutable borrow. Only the immutable storage location is shared through `Arc`.
- A block is a run of frames at a generation-relative offset. A partially published packet stays in scratch. A partially consumed run stays in the ring. The renderer retains no tail buffer. Slots hold only atomic sample bits, with no destructors. Moving an endpoint transfers its role. Destruction and all reference counting happen outside the callback.
- We evaluated `rtrb` 0.4.1 (MIT OR Apache-2.0). Its safe interface wraps unsafe slot management and releases entries on consumption. Here credit must survive partial reads until presentation, and control must retire a generation without transferring queue ownership through the callback. A small safe Rust ring implements those requirements directly. The workspace keeps `unsafe_code = "forbid"` and gains no production dependency.

## Storage, watermarks and feedback

For rate `R` in 8,000–96,000 Hz and channels `C` in {1, 2}, define sizes in complete frames. Durations use integer milliseconds. Defaults are a 200 ms target, 500 ms ceiling and 4 MiB byte ceiling. Both maxima can be reduced.

```text
B = min(floor(R × max_ms / 1000), floor(max_bytes / (4 × C)))
S = min(floor(B / 2), 16384) for a worker, 0 for borrowed input
Q = B − S
T = min(floor(R × target_ms / 1000), Q)
L = max(1, floor(T / 4))
reserved PCM bytes = (S + Q) × C × 4
pending = staged + (written − submitted) + (submitted − presented)
        = staged + written − presented ≤ S + Q
```

| Default geometry | Scratch S | Ring Q | Prefill T | Low L | Reserved bytes |
| --- | ---: | ---: | ---: | ---: | ---: |
| 44.1 kHz stereo | 11,025 | 11,025 | 8,820 | 2,205 | 176,400 |
| 48 kHz mono | 12,000 | 12,000 | 9,600 | 2,400 | 96,000 |
| 48 kHz stereo | 12,000 | 12,000 | 9,600 | 2,400 | 192,000 |
| 96 kHz stereo | 16,384 | 31,616 | 19,200 | 4,800 | 384,000 |

The time ceiling binds first with default limits. The largest reservation is 48,000 stereo frames at 96 kHz. A 1,024-byte limit at 48 kHz stereo allows only 64 scratch and 64 ring frames. An oversized codec packet returns `BudgetExceeded` before copying into scratch. The worker publishes at most `max_frames_per_block` frames at a time. No additional application PCM is retained by the sink, diagnostics or events in this mode.

The reservation includes scratch even during decode. Counters track the accepted portion after trim and registration under the session lock. Codec-private workspace, encoded sources, allocator overhead and caller-owned input/output storage are outside this PCM storage measurement. Frames in flight still cost ring credit. A device adapter must account for any new staging it introduces. These limits make no process RSS guarantee.

A standalone push returns the accepted prefix, possibly zero. The worker fills toward T and waits on a condition variable if at target or out of credit. Presentation returns credit and wakes it. Control can also request refill while collecting stats or waiting for buffered frames. The callback never wakes a waiter. Delayed feedback can stall production by design. Even a consumer receiving only silence must arrange delivery of earlier device feedback.

Start in priming. A pull below T during priming returns silence, unless EOF makes the remaining tail immediately playable. Once started, copy the available prefix up to the request and zero the rest. Fall below L after a pull and the next pull needs T again. Count a short non-EOF pull or the first empty rebuffer request as one underrun episode. Count a later restart from low water separately from endpoint reconnection. Initial priming, mute and a known EOF tail do not cause underruns.

## Publication and retirement

Within a generation, `presented ≤ submitted ≤ written`. Cursors start at zero. The producer exclusively writes free slots using relaxed `AtomicU32` stores, then releases `written` once for the entire burst. The reader acquires EOF before acquiring `written`, so a visible EOF includes the final burst. It reads only published slots, in at most two contiguous spans. A release store of `submitted` follows all sample reads. Control acquires that cursor before granting presentation credit. The producer can reuse a slot only after its frame is confirmed. Cursor addition and generation advance are checked. Identifiers cannot wrap into a previous generation. Lifetime diagnostics saturate.

Admission uses two sequentially consistent flags. The renderer checks `enabled`, sets `active` and rechecks `enabled` before touching media. It clears `active` after finishing the destination and publishing the cursor. Control closes admission and waits for an active renderer to leave, parking only the control thread between checks. In the SC order a renderer which passed the second check has already announced itself. Control either sees its exit or waits. A renderer arriving after closure can only return silence or observe the reopened generation. No callback waits for control or retries admission.

Open, replacement, seek, segment change, stop and close invalidate the old worker ticket under the session mutex. Control closes admission, retires staged and unread frames, clears the cursors, EOF and priming state, then release-publishes the new generation before releasing the mutex. Old decode completions must match the current ticket under that mutex before publication. The renderer acquires the generation. It cannot emit old media on a pull admitted after the change. **Successful command return acknowledges retirement**, even when the asynchronous seek has yet to land. The new clock anchor is visible immediately. A paused seek stays paused. Feedback carries the originating session and generation.

A pull already admitted may finish its whole period before retirement. Once its samples and submission have been committed, even a report still returning to the host cannot be recalled. Already queued host periods can remain audible on future hardware. M08 must stop and flush or measure and bound that tail. Temporary suspension of the same endpoint preserves generation and unread data. Disconnect closes admission, freezes feedback and enters Interrupted. Reconnect and explicit recovery are separate. Replacing a device or losing track of unpresented audio requires a fresh generation and re-anchoring.

Stop and close invalidate work and close admission before joining the worker outside the session lock. A blocking reader must return for join to finish. Only stop permits reopening with a new worker. Session drop disables output and joins. Ring storage lives until both endpoints have been returned and dropped off RT. M07 must preserve one exclusive render token per session, prevent concurrent entry and destruction, and distinguish stopping from final disposal.

## Callback and evidence

`Renderer::buffer` validates a caller-owned slice off RT. `render` handles at most 32,768 interleaved samples, including requests beyond the negotiated period and partial frames. It uses a single acquired gain, bounded reads and a zero fill. It updates single-writer atomic counters. There is no allocation, free, reference transfer, blocking primitive, decoder, I/O, logging, formatting, UI or unbounded loop on this path. Configuration rejects zero geometry, and only nonzero generations are published. M08 must validate host extents before handing off a buffer. Future adapters must keep destruction, presentation, latency arithmetic and event dispatch off RT.

- `callback_measures_allocations_and_frees_while_producer_is_parked` checks a positive allocation and an external free, then measures 2,000 calls on a separate thread while the producer waits. `measured_wrap_eof_zero_and_inactive_paths` adds four pulls. Both observe zero allocations and zero net changes in live allocations or bytes, including buffer wrapping. The timeout only checks progress without the producer.
- `allocation-counter` 0.8.1 is pinned for tests only (MIT OR Apache-2.0, [source](https://github.com/fornwall/allocation-counter/tree/97fedeb4fcc7d307461f2b643d6dcf29bc3a5a9e)). Upstream activity was last observed in September 2023. No features, build script, transitive dependencies or platform links. Its internal unsafe `GlobalAlloc` wrapper delegates to System and records thread-local counters. It measures Rust global allocator traffic on the measured thread. Native allocators, scheduling latency, page faults, other threads and physical I/O are outside the probe.
- Optimized engine assembly on Rust 1.100.1 for both Darwin targets showed native atomics, generation validation, zero fill and compiler invariant checks. No allocator, blocking or atomic helper calls appeared in `render`. Both targets expose 8/32/64-bit atomics without extra CPU flags. The control-side timed park adds `_dispatch_time` to the CLI (macOS 10.6 onward). Local CLI and test slices target macOS 11.0 and load only libSystem. Intel ran the transport tests. Arm64 was cross-linked locally. Big Sur machines, device deadlines and actual playback remain untested.
- Deterministic rendezvous exercise 256 generation transitions and 256 concurrent wraps. A 4,096-step seeded model checks FIFO content and credit. Other cases cover 600 ms offers, delayed feedback, cancellation during blocked input, compressed prefix equivalence, unknown duration and repeated seek. Tests exercise races without prescribing a thread schedule. They do not exhaustively model all interleavings.

[TTPlayer review](../harvest.md#realtime-transport) records the B-class behavior behind reachable thresholds, packet suffixes, prefill, presentation and teardown. No new A adaptation. C excludes recovered algorithms, constants, Win32 synchronization, DirectSound, ASIO, WASAPI, binaries and assets.
