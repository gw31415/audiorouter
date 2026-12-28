// Test the production host on a running main queue with a separate controller
// and a render thread. The unity effect expects both controls at frame zero.
#include "clap_host.h"
#include <CoreFoundation/CoreFoundation.h>
#include <assert.h>
#include <clap/ext/audio-ports.h>
#include <clap/ext/latency.h>
#include <clap/ext/params.h>
#include <clap/factory/plugin-factory.h>
#include <dlfcn.h>
#include <math.h>
#include <pthread.h>
#include <stdio.h>
#include <string.h>

static enum { EMPTY, READY, CREATED, INIT, ACTIVE, PROCESSING } phase;
static bool fail, invalid;
static const clap_host_t *current_host;
static clap_process_status response = CLAP_PROCESS_CONTINUE;
static unsigned opens, starts, resets, calls;
static clap_plugin_descriptor_t desc = {
    .clap_version = CLAP_VERSION_INIT, .id = "dev.amas.koe.clap", .name = "Unity",
};
static bool entry_init(const char *path) {
    assert(pthread_main_np() && path && phase == EMPTY);
    opens++;
    phase = READY;
    return true;
}
static void entry_deinit(void) {
    assert(pthread_main_np() && phase == READY);
    phase = EMPTY;
}
static bool init(const clap_plugin_t *p) {
    assert(pthread_main_np() && p && phase == CREATED);
    phase = INIT;
    return true;
}
static void destroy(const clap_plugin_t *p) {
    assert(pthread_main_np() && p && phase == INIT);
    phase = READY;
}
static bool activate(const clap_plugin_t *p, double rate, uint32_t min, uint32_t max) {
    assert(pthread_main_np() && p && phase == INIT && rate == 48000 && min == 1 && max == 480);
    phase = ACTIVE;
    return true;
}
static void deactivate(const clap_plugin_t *p) {
    assert(pthread_main_np() && p && phase == ACTIVE);
    phase = INIT;
}
static bool start(const clap_plugin_t *p) {
    assert(!pthread_main_np() && p && phase == ACTIVE);
    starts++;
    phase = PROCESSING;
    return true;
}
static void stop(const clap_plugin_t *p) {
    assert(!pthread_main_np() && p && phase == PROCESSING);
    phase = ACTIVE;
}
static void reset(const clap_plugin_t *p) {
    assert(!pthread_main_np() && p && phase == PROCESSING);
    resets++;
}
static clap_process_status process(const clap_plugin_t *p, const clap_process_t *b) {
    assert(!pthread_main_np() && p && phase == PROCESSING);
    assert(b->audio_inputs_count == 1 && b->audio_outputs_count == 1);
    assert(b->audio_inputs->data32[0] == b->audio_outputs->data32[0]);
    assert(b->frames_count > 0 && b->frames_count <= 480);
    const clap_input_events_t *in = b->in_events;
    assert(in->size(in) == 2 && !in->get(in, 2));
    for (int i = 0; i < 2; i++) {
        const clap_event_param_value_t *v = (const void *)in->get(in, i);
        assert(v->header.time == 0 && v->header.type == CLAP_EVENT_PARAM_VALUE);
        assert(v->header.size == sizeof(*v) && v->header.space_id == CLAP_CORE_EVENT_SPACE_ID);
        assert(v->param_id == (unsigned)i + 1 && v->value == (i ? 2.5 : -3.25));
        assert(v->note_id == -1 && v->channel == -1 && v->port_index == -1 && v->key == -1);
    }
    calls++;
    return fail ? CLAP_PROCESS_ERROR : response;
}
static uint32_t latency(const clap_plugin_t *p) {
    assert(pthread_main_np() && p && phase == ACTIVE);
    return 0;
}
static uint32_t ports(const clap_plugin_t *p, bool in) {
    (void)p; (void)in;
    return 1;
}
static bool port(const clap_plugin_t *p, uint32_t i, bool in, clap_audio_port_info_t *v) {
    assert(p && !i);
    (void)in;
    *v = (clap_audio_port_info_t){.channel_count = invalid ? 2 : 1,
        .port_type = CLAP_PORT_MONO, .flags = CLAP_AUDIO_PORT_IS_MAIN};
    return true;
}
static uint32_t params(const clap_plugin_t *p) { assert(p); return 2; }
static bool param(const clap_plugin_t *p, uint32_t i, clap_param_info_t *v) {
    assert(p && i < 2);
    *v = (clap_param_info_t){.id = i + 1, .min_value = -12, .max_value = 12};
    return true;
}
static const void *extension(const clap_plugin_t *p, const char *name) {
    assert(pthread_main_np() && p && phase == INIT);
    static const clap_plugin_audio_ports_t audio = {ports, port};
    static const clap_plugin_params_t controls = {.count = params, .get_info = param};
    static const clap_plugin_latency_t delay = {latency};
    if (!strcmp(name, CLAP_EXT_LATENCY)) return &delay;
    if (!strcmp(name, CLAP_EXT_PARAMS)) return &controls;
    if (!strcmp(name, CLAP_EXT_AUDIO_PORTS)) return &audio;
    return NULL;
}
static const clap_plugin_t *create(const clap_plugin_factory_t *f, const clap_host_t *h, const char *id) {
    assert(pthread_main_np() && phase == READY && f && h && !strcmp(id, desc.id));
    static const clap_plugin_t plugin = {
        .desc = &desc, .init = init, .activate = activate, .deactivate = deactivate,
        .start_processing = start, .stop_processing = stop, .reset = reset,
        .process = process, .get_extension = extension, .destroy = destroy,
    };
    current_host = h;
    phase = CREATED;
    return &plugin;
}
static uint32_t count(const clap_plugin_factory_t *f) { assert(f); return 1; }
static const clap_plugin_descriptor_t *descriptor(const clap_plugin_factory_t *f, uint32_t i) {
    assert(f && !i);
    return &desc;
}
static const void *factory(const char *id) {
    assert(pthread_main_np() && phase == READY && !strcmp(id, CLAP_PLUGIN_FACTORY_ID));
    static const clap_plugin_factory_t f = {count, descriptor, create};
    return &f;
}
static const clap_plugin_entry_t entry = {CLAP_VERSION_INIT, entry_init, entry_deinit, factory};

static void *render(void *arg) {
    float values[] = {-3.25, 2.5};
    char bytes[9];
    memcpy(bytes + 1, values, 8);
    float block[480];
    for (unsigned i = 0; i < 480; i++) block[i] = (float)i / 480;
    for (uint32_t n = 1; n <= 480; n++) {
        assert(ar_process(arg, block, n, bytes + 1, 8));
        assert(block[n - 1] == (float)(n - 1) / 480);
        if (n == 256) ar_reset(arg);
    }
    fail = true;
    assert(!ar_process(arg, block, 480, values, 8));
    for (int i = 0; i < 480; i++) assert(!block[i]);
    assert(!ar_process(arg, block, 480, values, 8));
    return NULL;
}

static void *controller(void *unused) {
    (void)unused;
    uint32_t n = 999;
    invalid = true;
    assert(!ar_open(&entry, "Unity.clap", 480, &n));
    invalid = false;
    const char *id = desc.id;
    desc.id = "invalid";
    assert(!ar_open(&entry, "Unity.clap", 480, &n));
    desc.id = id;
    ar_effect *p = ar_open(&entry, "Unity.clap", 480, &n);
    assert(p && n == 0);
    pthread_t worker;
    assert(!pthread_create(&worker, NULL, render, p));
    assert(!pthread_join(worker, NULL));
    ar_close(p);
    assert(phase == EMPTY && opens == 3 && starts == 2 && resets == 2 && calls == 481);
    for (int i = 0; i < 3; i++) {
        p = ar_open(&entry, "Unity.clap", 480, &n);
        float values[] = {i == 0 ? NAN : 13, 0}, block = 1;
        assert(!ar_process(p, &block, 1, values, i == 2 ? 7 : 8));
        assert(!block && calls == 481);
        ar_close(p);
    }
    fail = false;
    for (int i = 0; i < 6; i++) {
        p = ar_open(&entry, "Unity.clap", 480, &n);
        assert(p);
        response = CLAP_PROCESS_CONTINUE;
        switch (i) {
            case 0: current_host->request_restart(current_host); break;
            case 1: current_host->request_callback(current_host); break;
            case 2: current_host->request_process(current_host); break;
            case 3: response = CLAP_PROCESS_SLEEP; break;
            case 4: response = CLAP_PROCESS_TAIL; break;
            case 5: response = CLAP_PROCESS_CONTINUE_IF_NOT_QUIET; break;
        }
        float values[] = {-3.25, 2.5}, block = 1;
        assert(!ar_process(p, &block, 1, values, sizeof(values)) && !block);
        response = CLAP_PROCESS_CONTINUE;
        block = 1;
        assert(!ar_process(p, &block, 1, values, sizeof(values)) && !block);
        ar_close(p);
    }
    CFRunLoopStop(CFRunLoopGetMain());
    return NULL;
}
int main(void) {
    pthread_t thread;
    assert(!pthread_create(&thread, NULL, controller, NULL));
    CFRunLoopRun();
    assert(!pthread_join(thread, NULL));
    puts("CLAP host lifecycle, profile, unity and fail-closed tests passed");
}
