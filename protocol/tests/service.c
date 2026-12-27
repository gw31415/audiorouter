/* Independent, device-free DeviceService v1 conformance fixture.
 * No frameworks, app sources, HAL, files, permissions or worker threads. */
#include "DeviceService.h"
#include <stdlib.h>
#include <stddef.h>
#include <string.h>
struct ADSHandle { unsigned calls; uint8_t profile; };
static unsigned closes;
static int32_t connect_service(const ADSConfig *c, ADSHandle **h, ADSState *s) {
    if (!c || !s || !h || c->size != sizeof *c || s->size != sizeof *s ||
        c->role != ADS_HOST || c->host_instance[0] != 1)
        return ADS_INVALID;
    *h = calloc(1, sizeof **h);
    if (!*h) return ADS_BUSY;
    (*h)->profile = c->host_instance[1];
    s->locality = c->mode == ADS_ATTACH_ONLY ? ADS_PROXY : ADS_LOCAL;
    memset(s->owner_epoch, 0xab, sizeof s->owner_epoch);
    return ADS_OK;
}
static int32_t invoke(ADSHandle *h, const uint8_t *q, uint32_t n,
                      uint8_t *out, uint32_t cap, uint32_t *written) {
    if (!q || !h || n > ADS_MAX_JSON || !written || !out || cap < ADS_MAX_JSON)
        return ADS_INVALID;
    *written = 0;
    if (q[0] != '{') return ADS_INVALID;
    memcpy(out,q,n);
    *written = n;
    /* Two fixture roles intentionally share an epoch and kind. A host must
     * route each method to the correct handle independently of both. */
    if (h->profile == 2 || h->profile == 3) {
        if (n >= cap) return ADS_TOO_SMALL;
        out[n] = 0;
        const char *op = h->profile == 2 ? "\"op\":\"example.input." : "\"op\":\"example.output.";
        const char *start = strstr((char *)out, op);
        if (!start) return ADS_DENIED;
        start += strlen(op);
        if (!strncmp(start, "list\"", 5)) {
            const char *rows = h->profile == 2 ?
                "{\"revision\":7,\"ports\":[{\"uid\":\"example.input.port.one\",\"name\":\"Signal\"}]}" :
                "{\"revision\":7,\"lines\":[{\"uid\":\"example.output.port.one\",\"name\":\"Signal\"}]}";
            *written = (uint32_t)strlen(rows);
            memcpy(out, rows, *written);
        } else if (strncmp(start, "edit\"", 5)) return ADS_UNSUPPORTED;
    }
    h->calls++;
    return ADS_OK;
}
static void release(ADSHandle *h) { ++closes; free(h); }
unsigned fixture_close_count(void) {return closes;}
const ADSApi *audio_device_service_get_api(uint32_t v) {
    static const ADSApi api = {offsetof(ADSApi, inspect), ADS_VERSION_1_0, 0,
                               connect_service, invoke, release, NULL};
    return v == api.version ? &api : NULL;
}
