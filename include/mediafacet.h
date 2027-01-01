/* MediaFacet internal embedding ABI v1. See docs/ffi.md for the full contract. */
#ifndef MEDIAFACET_H
#define MEDIAFACET_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define MEDIAFACET_ABI_VERSION 1u
#define MEDIAFACET_MAX_SAMPLES 32768u
#define MEDIAFACET_MAX_PATH_BYTES 65536u
#define MEDIAFACET_CAP_HEADLESS UINT64_C(1)
#define MEDIAFACET_CAP_RENDER UINT64_C(2)
#define MEDIAFACET_CAP_SEGMENTS UINT64_C(4)
#define MEDIAFACET_CAP_VOLUME UINT64_C(8)
#define MEDIAFACET_CAP_WAV UINT64_C(16)
#define MEDIAFACET_CAP_FLAC UINT64_C(32)
#define MEDIAFACET_CAP_MP3 UINT64_C(64)
#define MEDIAFACET_CAP_AAC UINT64_C(128)

#define MEDIAFACET_OK (0)
#define MEDIAFACET_ERR_INVALID (-1)
#define MEDIAFACET_ERR_NULL (-2)
#define MEDIAFACET_ERR_UTF8 (-3)
#define MEDIAFACET_ERR_OVERFLOW (-4)
#define MEDIAFACET_ERR_BUFFER (-5)
#define MEDIAFACET_ERR_VERSION (-6)
#define MEDIAFACET_ERR_FORMAT (-7)
#define MEDIAFACET_ERR_STATE (-8)
#define MEDIAFACET_ERR_IO (-9)
#define MEDIAFACET_ERR_DECODE (-10)
#define MEDIAFACET_ERR_CANCELLED (-11)
#define MEDIAFACET_ERR_STALE (-12)
#define MEDIAFACET_ERR_SESSION (-13)
#define MEDIAFACET_ERR_QUEUE (-14)
#define MEDIAFACET_ERR_TOKEN (-15)
#define MEDIAFACET_ERR_DISCONNECTED (-16)
#define MEDIAFACET_ERR_BUSY (-17)
#define MEDIAFACET_ERR_CLOSED (-18)
#define MEDIAFACET_ERR_INTERNAL (-19)
#define MEDIAFACET_ERR_EMPTY (-20)
#define MEDIAFACET_ERR_ORDER (-21)
#define MEDIAFACET_ERR_STOPPING (-22)

#define MEDIAFACET_STATE_IDLE 1u
#define MEDIAFACET_STATE_OPENING 2u
#define MEDIAFACET_STATE_READY 3u
#define MEDIAFACET_STATE_BUFFERING 4u
#define MEDIAFACET_STATE_PLAYING 5u
#define MEDIAFACET_STATE_PAUSED 6u
#define MEDIAFACET_STATE_SEEKING 7u
#define MEDIAFACET_STATE_ENDED 8u
#define MEDIAFACET_STATE_INTERRUPTED 9u
#define MEDIAFACET_STATE_FAILED 10u
#define MEDIAFACET_STATE_CLOSED 11u

#define MEDIAFACET_EVENT_COMMAND 1u
#define MEDIAFACET_EVENT_STATE 2u
#define MEDIAFACET_EVENT_PROGRESS 3u
#define MEDIAFACET_EVENT_EOF 4u
#define MEDIAFACET_EVENT_ERROR 5u

#define MEDIAFACET_COMMAND_OPEN 1u
#define MEDIAFACET_COMMAND_SELECT_TRACK 2u
#define MEDIAFACET_COMMAND_PLAY 3u
#define MEDIAFACET_COMMAND_PAUSE 4u
#define MEDIAFACET_COMMAND_SEEK 5u
#define MEDIAFACET_COMMAND_SET_SEGMENT 6u
#define MEDIAFACET_COMMAND_SET_VOLUME 7u
#define MEDIAFACET_COMMAND_STOP 8u
#define MEDIAFACET_COMMAND_CLOSE 9u
#define MEDIAFACET_COMMAND_RECOVER 10u

#define MEDIAFACET_OUTCOME_COMPLETED 1u
#define MEDIAFACET_OUTCOME_CANCELLED 2u
#define MEDIAFACET_OUTCOME_FAILED 3u

#define MEDIAFACET_RENDER_INACTIVE 1u
#define MEDIAFACET_RENDER_INVALID 2u
#define MEDIAFACET_RENDER_PRIMING 3u
#define MEDIAFACET_RENDER_MEDIA 4u
#define MEDIAFACET_RENDER_UNDERRUN 5u
#define MEDIAFACET_RENDER_DRAINED 6u

#define MEDIAFACET_CONFIDENCE_EXACT 1u
#define MEDIAFACET_CONFIDENCE_ESTIMATED 2u

#define MEDIAFACET_CONTAINER_WAV 1u
#define MEDIAFACET_CONTAINER_FLAC 2u
#define MEDIAFACET_CONTAINER_MP3 3u
#define MEDIAFACET_CONTAINER_ISOMP4 4u

#define MEDIAFACET_CODEC_PCM_S16LE 1u
#define MEDIAFACET_CODEC_FLAC 2u
#define MEDIAFACET_CODEC_MP3 3u
#define MEDIAFACET_CODEC_AAC_LC 4u

typedef struct MediaFacetSession MediaFacetSession;
typedef struct MediaFacetRenderToken MediaFacetRenderToken;

/* Zero initialize records, then set both header words before every first use.
 * Pass a simple lvalue to this macro. All inputs include the full v1 prefix.
 * Larger sizes at version 1 preserve the caller's extension. Short prefixes
 * and other versions fail. A readable aligned header is always required.
 * Time is signed ticks times numerator / denominator seconds. Both factors
 * are positive. A zero denominator on output means unavailable. */
#define MEDIAFACET_INIT(v) do { (v).size = (uint32_t)sizeof(v); (v).version = MEDIAFACET_ABI_VERSION; } while (0)

typedef struct MediaFacetTime {
    uint32_t size;
    uint32_t version;
    int64_t ticks;
    uint32_t numerator;
    uint32_t denominator;
} MediaFacetTime;

typedef struct MediaFacetConfig {
    uint32_t size;
    uint32_t version;
    uint32_t sample_rate;
    uint32_t channels;
    uint32_t max_callback_frames;
    uint32_t target_buffer_ms;
    uint32_t max_buffer_ms;
    uint32_t max_buffer_bytes;
    uint32_t max_events;
    uint32_t reserved;
} MediaFacetConfig;

typedef struct MediaFacetSnapshot {
    uint32_t size;
    uint32_t version;
    uint64_t session_id;
    uint64_t source_id;
    uint64_t track_id;
    uint64_t segment_id;
    uint64_t generation;
    uint64_t queued_frames;
    uint64_t rejected_stale_reports;
    uint64_t discarded_stale_blocks;
    uint32_t state;
    uint32_t sample_rate;
    uint32_t channels;
    uint32_t bits_per_sample;
    uint32_t container;
    uint32_t codec;
    uint32_t track_count;
    uint32_t connected;
    uint32_t worker_alive;
    uint32_t confidence;
    float volume;
    int32_t last_error;
    MediaFacetTime duration;
    MediaFacetTime position;
    MediaFacetTime anchor;
    MediaFacetTime decoded;
    MediaFacetTime queued;
    MediaFacetTime submitted;
    MediaFacetTime presented;
    MediaFacetTime segment_start;
    MediaFacetTime segment_end;
} MediaFacetSnapshot;

typedef struct MediaFacetEvent {
    uint32_t size;
    uint32_t version;
    uint64_t session_id;
    uint64_t request_id;
    uint64_t generation;
    uint64_t buffered_frames;
    uint32_t kind;
    uint32_t command;
    uint32_t outcome;
    uint32_t from_state;
    uint32_t state;
    int32_t error;
    MediaFacetTime position;
} MediaFacetEvent;

typedef struct MediaFacetStats {
    uint32_t size;
    uint32_t version;
    uint64_t session_id;
    uint64_t generation;
    uint64_t submitted;
    uint64_t presented;
    uint64_t media_frames;
    uint64_t silence_frames;
    uint64_t underruns;
    uint64_t recoveries;
    uint64_t reconnections;
    uint64_t invalid_requests;
    uint64_t discarded_frames;
    uint64_t latency_ns;
    uint32_t capacity_frames;
    uint32_t scratch_frames;
    uint32_t prefill_frames;
    uint32_t low_water_frames;
    uint32_t pcm_bytes;
    uint32_t queued_frames;
    uint32_t peak_queued_frames;
    uint32_t staged_frames;
    uint32_t pending_frames;
    uint32_t peak_pending_frames;
    uint32_t priming;
    uint32_t eof;
} MediaFacetStats;

typedef struct MediaFacetReport {
    uint32_t size;
    uint32_t version;
    uint64_t session_id;
    uint64_t generation;
    uint64_t submitted;
    uint32_t state;
    uint32_t media_frames;
    uint32_t silence_frames;
    uint32_t connected;
} MediaFacetReport;

/* Host obligations
 * - Serialize all control calls per handle. Only render_into may overlap
 *   control. Independent sessions do not share handles or feedback.
 * - Supply live aligned storage in single allocations through return.
 *   Outputs are writable and disjoint from every other argument and handle.
 *   Inputs are initialized and immutable. Only documented NULL cases succeed.
 *   Initialize owner/token slots to NULL. Never copy ownership or free them.
 * - Success with an id means accepted. Drain poll_event for command completion
 *   by request_id (generation is zero for command events). QUEUE requires
 *   draining and retrying. No message, path or sample pointer is retained.
 * - Configure at create. For format changes, retire the old session first.
 *   request_stop, stop host dispatch, wait for all callbacks, release token,
 *   stop/join, close, then destroy. No calls may race destroy. Retire all
 *   token aliases on release and all handle aliases on destroy. If joining
 *   a panicked worker returns ERR_INTERNAL, retire the handle via destroy.
 * - Only one render call per live lease. Use initialized, exclusive f32
 *   samples. NULL samples allowed at count 0. Above MAX_SAMPLES returns
 *   ERR_BUFFER without touching output. In-range partial frames and excess
 *   periods return ERR_INVALID and silence. ERR_STOPPING also writes silence.
 *   Discard all failed buffers. Never submit them to a device.
 * - Feedback belongs on control after presentation. Preserve session,
 *   generation and media totals from the original report. Never count
 *   silence as source time. No C++ exception may cross this boundary. */

/* Get the ABI revision. */
uint32_t mediafacet_abi_version(void);

/* Query the capability mask of this build. */
uint64_t mediafacet_capabilities(void);

/* Copy UTF-8 including NUL. Query needed bytes with NULL and zero. */
int32_t mediafacet_error_text(int32_t status, uint8_t *dst, uint64_t capacity, uint64_t *needed);

/* Fill v1 defaults after checking the caller header. */
int32_t mediafacet_default_config(MediaFacetConfig *config);

/* Blocking file probe. Return defaults matching this source before create. */
int32_t mediafacet_probe_config(const uint8_t *path, uint64_t len, MediaFacetConfig *config);

/* Create a session with an immutable output configuration. */
int32_t mediafacet_create(const MediaFacetConfig *config, MediaFacetSession **slot);

/* Free after close or a failed worker join. No lease may remain. NULL is a no-op. */
int32_t mediafacet_destroy(MediaFacetSession **slot);

/* Copy a UTF-8 path without NUL. Success accepts an asynchronous open. */
int32_t mediafacet_open(const MediaFacetSession *s, const uint8_t *path, uint64_t len, uint64_t *id);

/* Select a supported track from the current source. */
int32_t mediafacet_select_track(const MediaFacetSession *s, uint64_t track_id, uint64_t *id);

/* Start or resume playback. */
int32_t mediafacet_play(const MediaFacetSession *s, uint64_t *id);

/* Pause without dropping queued media. */
int32_t mediafacet_pause(const MediaFacetSession *s, uint64_t *id);

/* Request an absolute seek in source time. */
int32_t mediafacet_seek(const MediaFacetSession *s, const MediaFacetTime *target, uint64_t *id);

/* Set a nonempty half-open interval on the active track. */
int32_t mediafacet_set_segment(const MediaFacetSession *s, uint64_t segment_id, const MediaFacetTime *start, const MediaFacetTime *end, uint64_t *id);

/* Clear the interval and seek to the current position. */
int32_t mediafacet_clear_segment(const MediaFacetSession *s, uint64_t *id);

/* Set finite application gain in [0,1]. */
int32_t mediafacet_set_volume(const MediaFacetSession *s, float gain, uint64_t *id);

/* Resume explicitly after reconnection. */
int32_t mediafacet_recover(const MediaFacetSession *s, uint64_t *id);

/* Stop and join after release. Allows reopening. */
int32_t mediafacet_stop(const MediaFacetSession *s, uint64_t *id);

/* Close permanently after release. Repeats return ERR_CLOSED. */
int32_t mediafacet_close(const MediaFacetSession *s, uint64_t *id);

/* Collect session state and the four clock cursors. */
int32_t mediafacet_snapshot(const MediaFacetSession *s, MediaFacetSnapshot *out);

/* Collect transport statistics and request refill if possible. */
int32_t mediafacet_stats(const MediaFacetSession *s, MediaFacetStats *out);

/* Pop at most one event. ERR_EMPTY leaves the record untouched. */
int32_t mediafacet_poll_event(const MediaFacetSession *s, MediaFacetEvent *out);

/* Notify endpoint loss (0) or reconnection (1). */
int32_t mediafacet_set_connected(const MediaFacetSession *s, uint32_t connected);

/* Report the absolute presented source position against the original media pull. */
int32_t mediafacet_present(const MediaFacetSession *s, const MediaFacetReport *report, const MediaFacetTime *position, uint32_t confidence);

/* Stop admitting media. Halt the host and drain callbacks before release. */
int32_t mediafacet_request_stop(const MediaFacetSession *s);

/* Lease the sole render token. No ownership of the session transfers. */
int32_t mediafacet_acquire(const MediaFacetSession *s, const MediaFacetRenderToken **slot);

/* Return a token after callback exit and clear the slot. */
int32_t mediafacet_release(const MediaFacetSession *s, const MediaFacetRenderToken **slot);

/* Only RT entry. Pull into initialized interleaved floats. Count is samples, not frames. */
int32_t mediafacet_render_into(const MediaFacetRenderToken *token, float *samples, uint64_t sample_count, MediaFacetReport *out);

#ifdef __cplusplus
}
#endif
#endif
