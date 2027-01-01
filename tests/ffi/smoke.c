/* Build the standalone example or the full consumer from the same source. */
#ifdef MEDIAFACET_EXAMPLE
#define _POSIX_C_SOURCE 200809L
#include "mediafacet.h"
#include <sched.h>
#include <string.h>
#include <time.h>

int main(int argc, char **argv) {
    MediaFacetSession *s = NULL;
    const MediaFacetRenderToken *token = NULL;
    MediaFacetConfig cfg = {0};
    MediaFacetSnapshot snap = {0};
    MediaFacetReport r = {0};
    MediaFacetTime pos = {0};
    float pcm[512] = {0};
    uint64_t id;
    struct timespec start, now;
    int result = 1;
    MEDIAFACET_INIT(cfg);
    MEDIAFACET_INIT(snap);
    MEDIAFACET_INIT(r);
    MEDIAFACET_INIT(pos);
    if (argc != 2 || mediafacet_abi_version() != MEDIAFACET_ABI_VERSION ||
        mediafacet_probe_config((const uint8_t *)argv[1], strlen(argv[1]), &cfg) ||
        mediafacet_create(&cfg, &s)) return 1;
    if (clock_gettime(CLOCK_MONOTONIC, &start) ||
        mediafacet_open(s, (const uint8_t *)argv[1], strlen(argv[1]), &id)) goto done;
    do {
        sched_yield();
        if (clock_gettime(CLOCK_MONOTONIC, &now) || now.tv_sec - start.tv_sec > 15 ||
            mediafacet_snapshot(s, &snap) || snap.state == MEDIAFACET_STATE_FAILED) goto done;
        if (snap.state == MEDIAFACET_STATE_READY && !token) {
            if (mediafacet_acquire(s, &token) || mediafacet_play(s, &id)) goto done;
        }
        if (token && mediafacet_render_into(token, pcm, 512, &r)) goto done;
    } while (!r.media_frames);
    /* Test only: simulate immediate presentation of the first block at anchor 0. */
    pos.ticks = r.media_frames;
    pos.numerator = 1;
    pos.denominator = cfg.sample_rate;
    result = mediafacet_present(s, &r, &pos, MEDIAFACET_CONFIDENCE_EXACT) != MEDIAFACET_OK;
done:
    if (mediafacet_request_stop(s)) result = 1;
    /* Single-thread host. All callbacks have returned here. */
    if (token && mediafacet_release(s, &token)) return 1;
    if (mediafacet_stop(s, &id)) result = 1;
    if (mediafacet_close(s, &id) || mediafacet_destroy(&s)) return 1;
    return result;
}
#else
#define _POSIX_C_SOURCE 200809L
#include "mediafacet.h"
#include <math.h>
#include <sched.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#define LAYOUT(T, S, A) _Static_assert(sizeof(T) == S && _Alignof(T) == A, #T)
#define FIELD(T, F, O) _Static_assert(offsetof(T, F) == O, #T "." #F)
LAYOUT(MediaFacetTime, 24, 8);
FIELD(MediaFacetTime, size, 0);
FIELD(MediaFacetTime, version, 4);
FIELD(MediaFacetTime, ticks, 8);
FIELD(MediaFacetTime, numerator, 16);
FIELD(MediaFacetTime, denominator, 20);

LAYOUT(MediaFacetConfig, 40, 4);
FIELD(MediaFacetConfig, size, 0);
FIELD(MediaFacetConfig, version, 4);
FIELD(MediaFacetConfig, sample_rate, 8);
FIELD(MediaFacetConfig, channels, 12);
FIELD(MediaFacetConfig, max_callback_frames, 16);
FIELD(MediaFacetConfig, target_buffer_ms, 20);
FIELD(MediaFacetConfig, max_buffer_ms, 24);
FIELD(MediaFacetConfig, max_buffer_bytes, 28);
FIELD(MediaFacetConfig, max_events, 32);
FIELD(MediaFacetConfig, reserved, 36);

LAYOUT(MediaFacetSnapshot, 336, 8);
FIELD(MediaFacetSnapshot, size, 0);
FIELD(MediaFacetSnapshot, version, 4);
FIELD(MediaFacetSnapshot, session_id, 8);
FIELD(MediaFacetSnapshot, source_id, 16);
FIELD(MediaFacetSnapshot, track_id, 24);
FIELD(MediaFacetSnapshot, segment_id, 32);
FIELD(MediaFacetSnapshot, generation, 40);
FIELD(MediaFacetSnapshot, queued_frames, 48);
FIELD(MediaFacetSnapshot, rejected_stale_reports, 56);
FIELD(MediaFacetSnapshot, discarded_stale_blocks, 64);
FIELD(MediaFacetSnapshot, state, 72);
FIELD(MediaFacetSnapshot, sample_rate, 76);
FIELD(MediaFacetSnapshot, channels, 80);
FIELD(MediaFacetSnapshot, bits_per_sample, 84);
FIELD(MediaFacetSnapshot, container, 88);
FIELD(MediaFacetSnapshot, codec, 92);
FIELD(MediaFacetSnapshot, track_count, 96);
FIELD(MediaFacetSnapshot, connected, 100);
FIELD(MediaFacetSnapshot, worker_alive, 104);
FIELD(MediaFacetSnapshot, confidence, 108);
FIELD(MediaFacetSnapshot, volume, 112);
FIELD(MediaFacetSnapshot, last_error, 116);
FIELD(MediaFacetSnapshot, duration, 120);
FIELD(MediaFacetSnapshot, position, 144);
FIELD(MediaFacetSnapshot, anchor, 168);
FIELD(MediaFacetSnapshot, decoded, 192);
FIELD(MediaFacetSnapshot, queued, 216);
FIELD(MediaFacetSnapshot, submitted, 240);
FIELD(MediaFacetSnapshot, presented, 264);
FIELD(MediaFacetSnapshot, segment_start, 288);
FIELD(MediaFacetSnapshot, segment_end, 312);

LAYOUT(MediaFacetEvent, 88, 8);
FIELD(MediaFacetEvent, size, 0);
FIELD(MediaFacetEvent, version, 4);
FIELD(MediaFacetEvent, session_id, 8);
FIELD(MediaFacetEvent, request_id, 16);
FIELD(MediaFacetEvent, generation, 24);
FIELD(MediaFacetEvent, buffered_frames, 32);
FIELD(MediaFacetEvent, kind, 40);
FIELD(MediaFacetEvent, command, 44);
FIELD(MediaFacetEvent, outcome, 48);
FIELD(MediaFacetEvent, from_state, 52);
FIELD(MediaFacetEvent, state, 56);
FIELD(MediaFacetEvent, error, 60);
FIELD(MediaFacetEvent, position, 64);

LAYOUT(MediaFacetStats, 152, 8);
FIELD(MediaFacetStats, size, 0);
FIELD(MediaFacetStats, version, 4);
FIELD(MediaFacetStats, session_id, 8);
FIELD(MediaFacetStats, generation, 16);
FIELD(MediaFacetStats, submitted, 24);
FIELD(MediaFacetStats, presented, 32);
FIELD(MediaFacetStats, media_frames, 40);
FIELD(MediaFacetStats, silence_frames, 48);
FIELD(MediaFacetStats, underruns, 56);
FIELD(MediaFacetStats, recoveries, 64);
FIELD(MediaFacetStats, reconnections, 72);
FIELD(MediaFacetStats, invalid_requests, 80);
FIELD(MediaFacetStats, discarded_frames, 88);
FIELD(MediaFacetStats, latency_ns, 96);
FIELD(MediaFacetStats, capacity_frames, 104);
FIELD(MediaFacetStats, scratch_frames, 108);
FIELD(MediaFacetStats, prefill_frames, 112);
FIELD(MediaFacetStats, low_water_frames, 116);
FIELD(MediaFacetStats, pcm_bytes, 120);
FIELD(MediaFacetStats, queued_frames, 124);
FIELD(MediaFacetStats, peak_queued_frames, 128);
FIELD(MediaFacetStats, staged_frames, 132);
FIELD(MediaFacetStats, pending_frames, 136);
FIELD(MediaFacetStats, peak_pending_frames, 140);
FIELD(MediaFacetStats, priming, 144);
FIELD(MediaFacetStats, eof, 148);

LAYOUT(MediaFacetReport, 48, 8);
FIELD(MediaFacetReport, size, 0);
FIELD(MediaFacetReport, version, 4);
FIELD(MediaFacetReport, session_id, 8);
FIELD(MediaFacetReport, generation, 16);
FIELD(MediaFacetReport, submitted, 24);
FIELD(MediaFacetReport, state, 32);
FIELD(MediaFacetReport, media_frames, 36);
FIELD(MediaFacetReport, silence_frames, 40);
FIELD(MediaFacetReport, connected, 44);



#define CHECK(expr) do { if (!(expr)) { \
    fprintf(stderr, "smoke.c:%d failed %s\n", __LINE__, #expr); exit(1); \
} } while (0)
#define OK(call) CHECK((call) == MEDIAFACET_OK)

static MediaFacetTime at(int64_t ticks) {
    MediaFacetTime t = {0};
    MEDIAFACET_INIT(t);
    t.ticks = ticks;
    t.numerator = 1;
    t.denominator = 48000;
    return t;
}

static MediaFacetSnapshot wait_for(MediaFacetSession *s, uint32_t state, uint64_t minimum) {
    struct timespec start, now;
    MediaFacetSnapshot snap = {0};
    MEDIAFACET_INIT(snap);
    CHECK(clock_gettime(CLOCK_MONOTONIC, &start) == 0);
    for (;;) {
        OK(mediafacet_snapshot(s, &snap));
        if (snap.state == state && snap.queued_frames >= minimum) return snap;
        CHECK(snap.state != MEDIAFACET_STATE_FAILED);
        CHECK(clock_gettime(CLOCK_MONOTONIC, &now) == 0 && now.tv_sec - start.tv_sec <= 15);
        sched_yield();
    }
}

static void check_header(void) {
    struct Extended { MediaFacetConfig cfg; uint64_t tail; } next = {0};
    uint64_t needed = 0;
    uint8_t text[80] = {42};
    CHECK(mediafacet_abi_version() == MEDIAFACET_ABI_VERSION);
    CHECK(mediafacet_capabilities() & MEDIAFACET_CAP_FLAC);
    CHECK(mediafacet_default_config(NULL) == MEDIAFACET_ERR_NULL);
    MEDIAFACET_INIT(next.cfg);
    next.cfg.version++;
    CHECK(mediafacet_default_config(&next.cfg) == MEDIAFACET_ERR_VERSION);
    MEDIAFACET_INIT(next.cfg);
    next.cfg.size--;
    CHECK(mediafacet_default_config(&next.cfg) == MEDIAFACET_ERR_BUFFER);
    next.cfg.size = sizeof(next);
    next.tail = UINT64_MAX;
    OK(mediafacet_default_config(&next.cfg));
    CHECK(next.tail == UINT64_MAX && next.cfg.size == sizeof(next.cfg));
    CHECK(next.cfg.target_buffer_ms == 200 && next.cfg.max_buffer_ms == 500);
    CHECK(next.cfg.max_buffer_bytes == 4194304 && next.cfg.reserved == 0);
    OK(mediafacet_error_text(INT32_MIN, NULL, 0, &needed));
    CHECK(needed > 1 && needed <= sizeof(text));
    CHECK(mediafacet_error_text(INT32_MIN, text, needed - 1, &needed) == MEDIAFACET_ERR_BUFFER);
    CHECK(text[0] == 42);
    OK(mediafacet_error_text(INT32_MIN, text, sizeof(text), &needed));
    CHECK(text[needed - 1] == 0 && strlen((const char *)text) + 1 == needed);
}

static void lifecycle(const char *path) {
    MediaFacetConfig cfg = {0};
    MediaFacetSession *s = NULL, *other = NULL;
    const MediaFacetRenderToken *token = NULL, *second = NULL;
    MediaFacetEvent e = {0};
    MediaFacetReport r = {0};
    MediaFacetStats stats = {0};
    MediaFacetTime start = at(24000), end = at(24023), presented = at(127);
    float samples[512] = {0};
    uint64_t id = 0, open_id = 0;
    const uint8_t bad[] = {0xff, 0, 1};
    MEDIAFACET_INIT(cfg);
    MEDIAFACET_INIT(e);
    MEDIAFACET_INIT(r);
    MEDIAFACET_INIT(stats);
    OK(mediafacet_default_config(&cfg));
    CHECK(mediafacet_probe_config(bad, 1, &cfg) == MEDIAFACET_ERR_UTF8);
    OK(mediafacet_probe_config((const uint8_t *)path, strlen(path), &cfg));
    CHECK(cfg.sample_rate == 48000 && cfg.channels == 2);
    OK(mediafacet_create(&cfg, &s));
    OK(mediafacet_create(&cfg, &other));
    CHECK(mediafacet_open(s, bad, 1, &id) == MEDIAFACET_ERR_UTF8);
    CHECK(mediafacet_open(s, bad, 3, &id) == MEDIAFACET_ERR_INVALID);
    CHECK(id == 0);
    OK(mediafacet_open(s, (const uint8_t *)path, strlen(path), &open_id));
    MediaFacetSnapshot a = wait_for(s, MEDIAFACET_STATE_READY, 0);
    CHECK(a.session_id != wait_for(other, MEDIAFACET_STATE_IDLE, 0).session_id);
    CHECK(a.source_id && a.track_id && a.track_count == 1);
    CHECK(a.sample_rate == 48000 && a.channels == 2 && a.codec == MEDIAFACET_CODEC_FLAC);
    CHECK(a.duration.ticks == 60000 && a.duration.denominator == 48000);
    int completions = 0;
    int32_t status;
    while ((status = mediafacet_poll_event(s, &e)) == MEDIAFACET_OK) {
        CHECK(e.session_id == a.session_id);
        if (e.kind == MEDIAFACET_EVENT_COMMAND) {
            CHECK(e.request_id == open_id && e.command == MEDIAFACET_COMMAND_OPEN);
            CHECK(e.outcome == MEDIAFACET_OUTCOME_COMPLETED && e.error == MEDIAFACET_OK);
            ++completions;
        }
    }
    CHECK(completions == 1 && status == MEDIAFACET_ERR_EMPTY);
    OK(mediafacet_select_track(s, a.track_id, &id));
    CHECK(id > open_id);
    OK(mediafacet_acquire(s, &token));
    CHECK(mediafacet_acquire(s, &second) == MEDIAFACET_ERR_TOKEN && second == NULL);
    CHECK(mediafacet_release(other, &token) == MEDIAFACET_ERR_SESSION);
    CHECK(mediafacet_destroy(&s) == MEDIAFACET_ERR_BUSY);
    OK(mediafacet_play(s, &id));
    wait_for(s, MEDIAFACET_STATE_PLAYING, 9600);
    OK(mediafacet_stats(s, &stats));
    CHECK(stats.prefill_frames == 9600 && stats.queued_frames == 9600 && !stats.submitted);
    OK(mediafacet_render_into(token, NULL, 0, &r));
    CHECK(mediafacet_render_into(token, samples, 1, &r) == MEDIAFACET_ERR_INVALID);
    OK(mediafacet_render_into(token, samples, 254, &r));
    CHECK(r.media_frames == 127 && !r.silence_frames && r.submitted == 127);
    CHECK(mediafacet_present(other, &r, &presented, MEDIAFACET_CONFIDENCE_EXACT) == MEDIAFACET_ERR_SESSION);
    OK(mediafacet_present(s, &r, &presented, MEDIAFACET_CONFIDENCE_EXACT));
    CHECK(wait_for(s, MEDIAFACET_STATE_PLAYING, 0).position.ticks == 127);
    CHECK(mediafacet_set_volume(s, NAN, &id) == MEDIAFACET_ERR_INVALID);
    OK(mediafacet_set_volume(s, 0.5f, &id));
    OK(mediafacet_set_connected(s, 0));
    CHECK(mediafacet_recover(s, &id) == MEDIAFACET_ERR_DISCONNECTED);
    OK(mediafacet_set_connected(s, 1));
    OK(mediafacet_recover(s, &id));
    OK(mediafacet_pause(s, &id));
    OK(mediafacet_seek(s, &start, &id));
    CHECK(wait_for(s, MEDIAFACET_STATE_PAUSED, 0).position.ticks == 24000);
    CHECK(mediafacet_present(s, &r, &presented, MEDIAFACET_CONFIDENCE_EXACT) == MEDIAFACET_ERR_STALE);
    OK(mediafacet_set_segment(s, 1, &start, &end, &id));
    CHECK(wait_for(s, MEDIAFACET_STATE_PAUSED, 0).segment_id == 1);
    OK(mediafacet_clear_segment(s, &id));
    CHECK(wait_for(s, MEDIAFACET_STATE_PAUSED, 0).segment_id == 0);
    OK(mediafacet_request_stop(s));
    CHECK(mediafacet_render_into(token, samples, 512, &r) == MEDIAFACET_ERR_STOPPING);
    CHECK(r.media_frames == 0 && r.silence_frames == 256);
    OK(mediafacet_release(s, &token));
    CHECK(token == NULL);
    OK(mediafacet_stop(s, &id));
    CHECK(!wait_for(s, MEDIAFACET_STATE_IDLE, 0).worker_alive);
    OK(mediafacet_close(s, &id));
    CHECK(mediafacet_close(s, &id) == MEDIAFACET_ERR_CLOSED);
    OK(mediafacet_destroy(&s));
    CHECK(s == NULL);
    OK(mediafacet_destroy(&s));
    OK(mediafacet_close(other, &id));
    OK(mediafacet_destroy(&other));
}

int main(int argc, char **argv) {
    CHECK(argc == 2);
    check_header();
    for (unsigned i = 0; i < 100; ++i) lifecycle(argv[1]);
    puts("C ABI v1 passed 100 lifecycles");
    return 0;
}
#endif
