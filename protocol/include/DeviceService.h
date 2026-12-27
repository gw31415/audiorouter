#pragma once
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif
#define ADS_VERSION_1_0 UINT32_C(0x00010000)
#define ADS_MAX_JSON 1048576u
enum { ADS_HOST = 1, ADS_STANDALONE = 2 };
enum { ADS_ATTACH_ONLY = 1, ADS_CLAIM_IF_IDLE = 2 };
enum { ADS_LOCAL = 1, ADS_PROXY = 2 };
enum { ADS_CAP_SELECTION = 1, ADS_CAP_INSPECT = 2 };
enum { ADS_OK = 0, ADS_INVALID = -1, ADS_UNSUPPORTED = -2, ADS_CONFLICT = -3,
       ADS_DENIED = -4, ADS_BUSY = -5, ADS_UNAVAILABLE = -6, ADS_TOO_SMALL = -7,
       ADS_OUTCOME_UNKNOWN = -8 };
typedef struct ADSHandle ADSHandle;
typedef struct {
    uint32_t size, role, mode;
    uint8_t host_instance[16]; /* random, nonzero per host launch */
} ADSConfig;
typedef struct {
    uint32_t size, locality; /* caller initializes size */
    uint8_t owner_epoch[16];
} ADSState;
/* Immutable, process lifetime. Serialize calls on a non-RT worker. No unloading.
 * One handle per host and provider. open does not assert host demand.
 * A local provider may already have independent device consumers.
 * call borrows buffers for one request. Allocate ADS_MAX_JSON bytes before
 * sending. UTF-8 JSON object containing op, args, request_id (unique string,
 * 1..128 UTF-8 bytes) and owner_epoch (32 lowercase hex digits). Response
 * is the provider result object. No retries after uncertain delivery.
 * close once, after calls drain. Local ends all work, proxy releases only
 * this host's work. Closing temporary standalone UI leaves owner's work. */
typedef struct {
    uint32_t size, version;
    uint64_t capabilities;
    int32_t (*open)(const ADSConfig *, ADSHandle **, ADSState *);
    int32_t (*call)(ADSHandle *, const uint8_t *, uint32_t, uint8_t *, uint32_t, uint32_t *);
    void (*close)(ADSHandle *);
    /* Optional suffix. Check size and ADS_CAP_INSPECT before use.
     * Read the saved inventory only. No open, claim, publication or capture. */
    int32_t (*inspect)(uint8_t *, uint32_t, uint32_t *);
} ADSApi;
const ADSApi *audio_device_service_get_api(uint32_t version);
#ifdef __cplusplus
}
#endif
