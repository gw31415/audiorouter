#pragma once
#include <stdint.h>

// AppCapture.driver plug-in, global scope, element 0. All payloads are CFData.
// Native macOS byte order. Generate a random, nonzero 32-byte secret once
// per owner, retain privately. Never publish this key in inventory or logs.
enum { ACInputTable = 'aci1', ACInputPCM = 'acp1', ACMaxFrames = 2048, ACMaxDevices = 32 };
typedef struct {
    uint8_t owner[8];
    uint32_t rate, channels; // 48000, 2
    char name[128]; // NUL-terminated UTF-8, zero padded
    uint8_t uuid[16]; // dev.amas.appcapture.<lowercase hex>
} ACInputRecord;
// GET aci1 returns just ACInputRecord[]. SET atomically replaces one owner's list.
typedef struct {
    uint8_t owner[8], secret[32];
    ACInputRecord records[];
} ACInputUpdate;
// SET acp1 on a non-RT serial queue. Send successive blocks with the
// mach_absolute_time of the first frame at the sender's playback clock.
// To flush immediately send just the header with hostTime = 0.
typedef struct {
    uint8_t uuid[16], secret[32];
    uint64_t hostTime;
    float samples[]; // interleaved L,R pairs
} ACInputPacket;
_Static_assert(sizeof(ACInputRecord) == 160 && sizeof(ACInputUpdate) == 40 &&
               sizeof(ACInputPacket) == 56, "AppCapture HAL wire format");
