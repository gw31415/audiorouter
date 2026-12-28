// Fixed CLAP profile. Only the control path dispatches to AppKit's main queue.
#include "clap_host.h"
#include <clap/factory/plugin-factory.h>
#include <clap/ext/audio-ports.h>
#include <clap/ext/params.h>
#include <clap/ext/latency.h>
#include <dispatch/dispatch.h>
#include <math.h>
#include <pthread.h>
#include <stdlib.h>
#include <stdatomic.h>
#include <string.h>

#define PLUGIN_ID "dev.amas.koe.clap"

struct ar_effect {
    clap_host_t host;
    atomic_bool unsupported;
    const clap_plugin_entry_t *entry;
    const clap_plugin_t *plugin;
    uint32_t max_frames, latency;
    bool initialized, active, started, failed;
};

// The fixed processor runs continuously, has no UI or asynchronous work and
// never requests callbacks or dynamic port/latency changes.
static const void *extension(const clap_host_t *h, const char *id) {
    (void)h;
    (void)id;
    return NULL;
}
static void unsupported_request(const clap_host_t *h) {
    ar_effect *e = h->host_data;
    atomic_store_explicit(&e->unsupported, true, memory_order_release);
}
static const clap_host_t host = {
    .clap_version = CLAP_VERSION_INIT, .name = "AudioRouter", .vendor = "amas",
    .version = "1", .url = "https://github.com/gw31415/audiorouter",
    .get_extension = extension, .request_restart = unsupported_request, .request_process = unsupported_request,
    .request_callback = unsupported_request,
};

static void on_main(dispatch_function_t fn, void *arg) {
    if (pthread_main_np()) fn(arg);
    else dispatch_sync_f(dispatch_get_main_queue(), arg, fn);
}

static bool matches(const clap_plugin_descriptor_t *desc) {
    return desc && desc->clap_version.major == 1 && desc->id &&
           !strcmp(desc->id, PLUGIN_ID);
}

static bool profile(const clap_plugin_t *p) {
    const clap_plugin_audio_ports_t *ports = p->get_extension(p, CLAP_EXT_AUDIO_PORTS);
    const clap_plugin_params_t *params = p->get_extension(p, CLAP_EXT_PARAMS);
    if (!ports || !ports->count || !ports->get || !params || !params->count ||
        !params->get_info || params->count(p) != 2) return false;
    for (uint32_t i = 0; i < 2; i++) {
        clap_audio_port_info_t port = {0};
        clap_param_info_t param = {0};
        if (ports->count(p, i == 0) != 1 || !ports->get(p, 0, i == 0, &port) ||
            port.id || port.in_place_pair || port.channel_count != 1 ||
            !(port.flags & CLAP_AUDIO_PORT_IS_MAIN) || !port.port_type ||
            strcmp(port.port_type, CLAP_PORT_MONO) ||
            !params->get_info(p, i, &param) || param.id != i + 1 ||
            param.min_value != -12 || param.max_value != 12 || param.default_value != 0 ||
            (param.flags & (CLAP_PARAM_IS_READONLY | CLAP_PARAM_IS_STEPPED))) return false;
    }
    return true;
}

typedef struct {
    ar_effect *effect;
    const char *path;
    bool ready;
} activation;

static void activate(void *arg) {
    activation *a = arg;
    ar_effect *e = a->effect;
    const clap_plugin_entry_t *entry = e->entry;
    if (entry->clap_version.major != 1 || !entry->init || !entry->deinit ||
        !entry->get_factory || !entry->init(a->path)) return;
    e->initialized = true;
    const clap_plugin_factory_t *f = entry->get_factory(CLAP_PLUGIN_FACTORY_ID);
    if (!f || !f->get_plugin_count || !f->get_plugin_descriptor || !f->create_plugin ||
        f->get_plugin_count(f) != 1 || !matches(f->get_plugin_descriptor(f, 0))) return;
    const clap_plugin_t *p = e->plugin = f->create_plugin(f, &e->host, PLUGIN_ID);
    if (!p || !matches(p->desc) || !p->destroy || !p->init || !p->get_extension ||
        !p->activate || !p->deactivate || !p->start_processing || !p->stop_processing ||
        !p->process || !p->reset || !p->init(p) || !profile(p)) return;
    const clap_plugin_latency_t *latency = p->get_extension(p, CLAP_EXT_LATENCY);
    if (!latency || !latency->get || !p->activate(p, 48000, 1, e->max_frames)) return;
    e->active = true;
    e->latency = latency->get(p);
    a->ready = e->latency <= 48000;
}

static void destroy(void *arg) {
    ar_effect *e = arg;
    if (e->active) e->plugin->deactivate(e->plugin);
    if (e->plugin && e->plugin->destroy) e->plugin->destroy(e->plugin);
    if (e->initialized) e->entry->deinit();
    free(e);
}

ar_effect *ar_open(const clap_plugin_entry_t *entry, const char *path,
                   uint32_t max_frames, uint32_t *latency) {
    if (!entry || !path || !max_frames || max_frames > INT32_MAX || !latency) return NULL;
    ar_effect *e = calloc(1, sizeof(*e));
    if (!e) return NULL;
    e->host = host;
    e->host.host_data = e;
    atomic_init(&e->unsupported, false);
    e->entry = entry;
    e->max_frames = max_frames;
    activation a = {e, path, false};
    on_main(activate, &a);
    if (!a.ready || atomic_load(&e->unsupported)) {
        ar_close(e);
        return NULL;
    }
    *latency = e->latency;
    return e;
}

void ar_reset(ar_effect *e) {
    if (e->started) {
        e->plugin->reset(e->plugin);
        e->plugin->stop_processing(e->plugin);
        e->started = false;
    }
}

void ar_close(ar_effect *e) {
    // After CPAL drains the callback, its unique owner can take over CLAP's
    // symbolic audio thread for the final stop. No concurrent access.
    if (e->started) e->plugin->stop_processing(e->plugin);
    on_main(destroy, e);
}

static uint32_t count(const clap_input_events_t *list) {
    (void)list;
    return 2;
}
static const clap_event_header_t *get(const clap_input_events_t *list, uint32_t i) {
    const clap_event_param_value_t *events = list->ctx;
    return i < 2 ? &events[i].header : NULL;
}
static bool reject(const clap_output_events_t *list, const clap_event_header_t *event) {
    (void)list;
    (void)event;
    return false;
}

bool ar_process(ar_effect *e, float *data, uint32_t n, const void *bytes, size_t size) {
    const clap_plugin_t *p = e->plugin;
    float values[2];
    if (atomic_load(&e->unsupported) || e->failed || !n || n > e->max_frames || size != sizeof(values) || !bytes) goto fail;
    memcpy(values, bytes, sizeof(values)); // macOS is little endian; ac01 may be unaligned.
    clap_event_param_value_t events[2];
    for (uint32_t i = 0; i < 2; i++) {
        if (!isfinite(values[i]) || fabsf(values[i]) > 12) goto fail;
        events[i] = (clap_event_param_value_t){
            .header = {.size = sizeof(events[i]), .space_id = CLAP_CORE_EVENT_SPACE_ID,
                       .type = CLAP_EVENT_PARAM_VALUE},
            .param_id = i + 1, .note_id = -1, .port_index = -1, .channel = -1, .key = -1,
            .value = values[i],
        };
    }
    for (uint32_t i = 0; i < n; i++) if (!isfinite(data[i])) goto fail;
    if (!e->started && !p->start_processing(p)) goto fail;
    e->started = true;
    const clap_input_events_t input = {events, count, get};
    const clap_output_events_t output = {NULL, reject};
    clap_audio_buffer_t in = {.data32 = &data, .channel_count = 1};
    clap_audio_buffer_t out = in;
    const clap_process_t block = {
        .steady_time = -1, .frames_count = n, .audio_inputs = &in, .audio_outputs = &out,
        .audio_inputs_count = 1, .audio_outputs_count = 1,
        .in_events = &input, .out_events = &output,
    };
    const clap_process_status status = p->process(p, &block);
    if (status != CLAP_PROCESS_CONTINUE || atomic_load(&e->unsupported)) goto fail;
    for (uint32_t i = 0; i < n; i++) if (!isfinite(data[i])) goto fail;
    return true;
fail:
    ar_reset(e);
    e->failed = true;
    memset(data, 0, n * sizeof(float));
    return false;
}
