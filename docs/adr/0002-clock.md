# ADR 0002 · Source time and presentation feedback

**Accepted for M03** · [Task #5](https://github.com/dongyaotalk/mediafacet/issues/5) · [Contract tests](../../crates/mediafacet-core/tests/time_contract.rs)

A decoder may reach the end of a track while the output still has frames queued. A seek can also land before feedback from the previous request arrives. A player needs a stable source position in both cases. This decision defines the values and the deterministic clock used to test that contract.

## Keep time in source units

[MediaTime](../../crates/mediafacet-core/src/time.rs) holds nonnegative `i64` ticks. A `TimeBase` specifies seconds per tick as a positive `u32/u32` fraction. `FrameCount` counts complete sample frames across all channels. At 44.1 kHz, 44,100 stereo frames and 48,000 mono frames at 48 kHz each describe one second.

For a time `t` in base `a/b`, the tick count in base `c/d` is `(t × a × d) / (b × c)`. Compare cross-products without rounding. The largest numerator fits in a signed 128-bit integer (63 + 32 + 32 magnitude bits). The denominator and twice the remainder also fit. Validate the base before division and check the final conversion to `i64`. Negative commands, zero factors and overflow produce distinct errors. Accumulate frame counts with `checked_add` and convert absolute cursors once.

| Operation | Rule |
| --- | --- |
| Compare positions or test membership | Exact rational comparison, including across different bases |
| Locate the containing frame | Floor |
| Find the first sample at or after an endpoint | Ceil both endpoints to get a half-open range of sample indices |
| Report a nearest frame or display millisecond | Nearest, with ties toward the later tick |

At 75 ticks per second, endpoints 1 and 2 display as 13 and 27 ms. Their exact PCM interval is `[588, 1176)` at 44.1 kHz and `[640, 1280)` at 48 kHz. Using the rounded display values for playback would move both boundaries.

## Bind intervals to a track

A [track](../../crates/mediafacet-core/src/segment.rs) pairs a source ID with a track ID and an optional duration. Unknown duration is `None`. A known zero duration permits only the zero cursor. A segment has its own ID, a track, a nonempty interval `[start, end)` and an optional opaque host anchor. Adjacent segments share a boundary without sharing a sample. A cursor can reach a known duration, but a segment cannot extend past it. IDs and generations are nonzero 64-bit values.

## Accept explicit feedback

[FakeClock](../../crates/mediafacet-core/src/clock.rs) starts paused at a validated anchor. A producer captures the track and generation in a `ClockKey` **when work starts**. Each report carries that key and an absolute source cursor. The current snapshot obeys this invariant within a generation.

```text
anchor ≤ position() ≤ submitted ≤ queued ≤ decoded ≤ duration (when known)
```

- Each cursor can stay put or advance. After submission, only a presentation report can set `presented`. It records an exact or estimated position. Until then, `presented` is `None` and `position()` returns the requested anchor for display.
- A raw signed observation can include a latency correction. Bound it at zero and at a known endpoint, then check for regression and unsubmitted frames. Commands never receive this correction. See the [source review](../harvest.md#timebase-contract).
- Pause and underrun freeze progress. Reports return `Frozen` until the caller explicitly resumes. Silence, polling, wall time and time spent in a queue provide no source progress.
- A successful seek increments the generation, resets all cursors to the target, clears presentation evidence and preserves the run state. A backward seek can therefore move the display immediately while paused. A rejected command or report leaves the snapshot unchanged. Generation exhaustion returns `Overflow` and requires the owner to retire the clock before reusing any identity.

Run `cargo test --locked -p mediafacet-core --test time_contract`. Tests drive reports directly, including stale producers, mixed time bases, two-hour positions and every phase of the 147:160 conversion. They need no sleeps, device, media, CUE parser or upstream checkout. Hardware latency estimates, device flushing and decoding remain outside this contract.
