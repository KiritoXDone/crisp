// Keep PulseAudio out of the resident loader. This is a local-server-only
// client, with no default-source path and no microphone fallback.
#include <stddef.h>
#include <stdint.h>
#include <stdbool.h>

#include <pulse/pulseaudio.h>
#include <dlfcn.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

#define PULSE_FUNCTIONS(X) \
    X(mainloop_new) X(mainloop_free) X(mainloop_get_api) X(mainloop_iterate) \
    X(context_new) X(context_connect) X(context_get_state) X(context_disconnect) X(context_unref) \
    X(context_get_server_info) X(context_get_sink_info_by_name) \
    X(operation_get_state) X(operation_unref) \
    X(stream_new) X(stream_connect_record) X(stream_get_state) X(stream_get_device_index) \
    X(stream_get_device_name) X(stream_cork) X(stream_is_corked) X(stream_set_overflow_callback) \
    X(stream_peek) X(stream_drop) X(stream_disconnect) X(stream_unref)

typedef struct {
#define FIELD(fn) __typeof__(&pa_##fn) fn;
    PULSE_FUNCTIONS(FIELD)
#undef FIELD
    void *lib;
    pa_mainloop *loop;
    pa_context *context;
    pa_stream *stream;
    char *sink, *monitor;
    uint32_t monitor_index;
    bool overflow;
} Capture;

void crisp_pulse_close(Capture *c) {
    if (!c) return;
    if (c->stream) {
        c->stream_disconnect(c->stream);
        c->stream_unref(c->stream);
    }
    if (c->context) {
        c->context_disconnect(c->context);
        c->context_unref(c->context);
    }
    if (c->loop) c->mainloop_free(c->loop);
    if (c->lib) dlclose(c->lib);
    free(c->monitor);
    free(c->sink);
    free(c);
}

static uint64_t now_ms(void) {
    struct timespec t;
    if (clock_gettime(CLOCK_MONOTONIC, &t)) return UINT64_MAX;
    return (uint64_t)t.tv_sec * 1000 + t.tv_nsec / 1000000;
}

static bool step(Capture *c, uint64_t deadline) {
    if (now_ms() >= deadline || c->mainloop_iterate(c->loop, 0, NULL) < 0) return false;
    usleep(500);
    return PA_CONTEXT_IS_GOOD(c->context_get_state(c->context));
}

static bool wait_for(Capture *c, pa_operation *op, uint64_t deadline) {
    if (!op) return false;
    while (c->operation_get_state(op) == PA_OPERATION_RUNNING && step(c, deadline)) {}
    bool done = c->operation_get_state(op) == PA_OPERATION_DONE;
    c->operation_unref(op);
    return done;
}

static void server_info(pa_context *ctx, const pa_server_info *info, void *data) {
    (void)ctx;
    Capture *c = data;
    if (info && info->default_sink_name && *info->default_sink_name)
        c->sink = strdup(info->default_sink_name);
}

static void sink_info(pa_context *ctx, const pa_sink_info *sink, int end, void *data) {
    (void)ctx;
    Capture *c = data;
    if (end || !sink || !sink->name || strcmp(sink->name, c->sink) ||
        !sink->monitor_source_name || !*sink->monitor_source_name ||
        sink->monitor_source == PA_INVALID_INDEX) return;
    c->monitor = strdup(sink->monitor_source_name);
    c->monitor_index = sink->monitor_source;
}

static void overflow(pa_stream *stream, void *data) {
    (void)stream;
    ((Capture *)data)->overflow = true;
}

static bool attached(Capture *c) {
    if (c->context_get_state(c->context) != PA_CONTEXT_READY ||
        c->stream_get_state(c->stream) != PA_STREAM_READY ||
        c->stream_get_device_index(c->stream) != c->monitor_index) return false;
    const char *name = c->stream_get_device_name(c->stream);
    return name && !strcmp(name, c->monitor);
}

Capture *crisp_pulse_open(const char *library, const char *socket, bool record) {
    Capture *c = calloc(1, sizeof(*c));
    if (!c) return NULL;
    c->lib = dlopen(library, RTLD_NOW | RTLD_LOCAL);
    if (!c->lib) goto fail;
#define LOAD(fn) if (!(c->fn = dlsym(c->lib, "pa_" #fn))) goto fail;
    PULSE_FUNCTIONS(LOAD)
#undef LOAD
    c->loop = c->mainloop_new();
    if (!c->loop) goto fail;
    c->context = c->context_new(c->mainloop_get_api(c->loop), "Crisp");
    if (!c->context || c->context_connect(c->context, socket, PA_CONTEXT_NOAUTOSPAWN, NULL) < 0)
        goto fail;
    uint64_t deadline = now_ms() + 750;
    while (c->context_get_state(c->context) != PA_CONTEXT_READY)
        if (!step(c, deadline)) goto fail;
    if (!wait_for(c, c->context_get_server_info(c->context, server_info, c), deadline) || !c->sink ||
        !wait_for(c, c->context_get_sink_info_by_name(c->context, c->sink, sink_info, c), deadline) ||
        !c->monitor) goto fail;
    if (!record) return c; // The capability probe never opens a recording stream.

    const pa_sample_spec format = { PA_SAMPLE_S16LE, 48000, 2 };
    const pa_buffer_attr buffer = { 192000, UINT32_MAX, UINT32_MAX, UINT32_MAX, 1920 };
    c->stream = c->stream_new(c->context, "Crisp system output", &format, NULL);
    if (!c->stream) goto fail;
    c->stream_set_overflow_callback(c->stream, overflow, c);
    // Verify both server-issued source identity and name before the first
    // sample. A card unplug or an attempted reroute must terminate capture.
    pa_stream_flags_t flags = PA_STREAM_START_CORKED | PA_STREAM_DONT_MOVE | PA_STREAM_ADJUST_LATENCY;
    if (c->stream_connect_record(c->stream, c->monitor, &buffer, flags) < 0) goto fail;
    while (c->stream_get_state(c->stream) == PA_STREAM_CREATING)
        if (!step(c, deadline)) goto fail;
    if (!attached(c) || c->stream_is_corked(c->stream) != 1 ||
        !wait_for(c, c->stream_cork(c->stream, 0, NULL, NULL), deadline) ||
        !attached(c) || c->stream_is_corked(c->stream) != 0) goto fail;
    return c;
fail:
    crisp_pulse_close(c);
    return NULL;
}

int crisp_pulse_read(Capture *c, const void **data, size_t *bytes) {
    // One packet can require several socket events. Drain pending work
    // before sleeping or brief reads accumulate into audible gaps at pause.
    for (int pass = 0; pass < 32; pass++) {
        int events = c->mainloop_iterate(c->loop, 0, NULL);
        if (events < 0 || c->overflow || !attached(c)) return -1;
        if (!events) break;
    }
    return c->stream_peek(c->stream, data, bytes);
}

int crisp_pulse_release(Capture *c) {
    return c->stream_drop(c->stream);
}
