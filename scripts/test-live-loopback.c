// Core Audio callbacks for test-live-loopback.py. Never use the default devices.
#include <CoreAudio/CoreAudio.h>
#include <CoreFoundation/CoreFoundation.h>
#include <stdatomic.h>
#include <string.h>

enum { Period = 65521 };
typedef struct {
    AudioDeviceID device;
    AudioDeviceIOProcID proc;
    unsigned phase;
    atomic_uint frames, silent, jumps, corrupt;
} Stream;
static Stream streams[3];

UInt32 find_uid(const char *text) {
    CFStringRef uid = CFStringCreateWithCString(NULL, text, kCFStringEncodingUTF8);
    AudioObjectPropertyAddress addr = {kAudioHardwarePropertyTranslateUIDToDevice,
                                       kAudioObjectPropertyScopeGlobal, 0};
    AudioDeviceID id = 0;
    UInt32 size = sizeof id;
    OSStatus status = AudioObjectGetPropertyData(kAudioObjectSystemObject, &addr, sizeof uid, &uid,
                                                &size, &id);
    CFRelease(uid);
    return status ? 0 : id;
}

// Query the HAL range directly so clamping cannot masquerade as a pass.
OSStatus buffer_range(AudioDeviceID id, AudioValueRange *range) {
    AudioObjectPropertyAddress addr = {kAudioDevicePropertyBufferFrameSizeRange,
                                       kAudioObjectPropertyScopeGlobal, 0};
    UInt32 size = sizeof *range;
    return AudioObjectGetPropertyData(id, &addr, 0, NULL, &size, range);
}

// Positive integer codes in the left channel and the opposite polarity in
// the right. A prime period makes dropped or repeated audio blocks visible.
static OSStatus audio(AudioDeviceID id, const AudioTimeStamp *now, const AudioBufferList *input,
                      const AudioTimeStamp *inTime, AudioBufferList *output,
                      const AudioTimeStamp *outTime, void *context) {
    Stream *s = context;
    bool write = s == streams;
    const AudioBufferList *buffers = write ? output : input;
    if (!write && output) {
        for (UInt32 i = 0; i < output->mNumberBuffers; i++) {
            AudioBuffer *b = &output->mBuffers[i];
            if (b->mData) memset(b->mData, 0, b->mDataByteSize);
        }
    }
    if (!buffers || buffers->mNumberBuffers != 1 || !buffers->mBuffers[0].mData ||
        buffers->mBuffers[0].mNumberChannels != 2) {
        s->corrupt++;
        return 0;
    }
    UInt32 frames = buffers->mBuffers[0].mDataByteSize / (2 * sizeof(float));
    float *p = buffers->mBuffers[0].mData;
    unsigned silent = 0, jumps = 0, corrupt = 0;
    for (UInt32 i = 0; i < frames; i++, p += 2) {
        unsigned next = s->phase % Period + 1;
        if (write) {
            s->phase = next;
            p[0] = next / 131072.f;
            p[1] = -p[0];
        } else if (p[0] == 0 && p[1] == 0) {
            silent++;
        } else {
            float value = p[0] * 131072.f;
            if (!(value >= 1 && value <= Period) || value != (unsigned)value || p[0] != -p[1]) {
                corrupt++;
                continue;
            }
            if (s->phase && value != next) jumps++;
            s->phase = (unsigned)value;
        }
    }
    s->silent += silent;
    s->jumps += jumps;
    s->corrupt += corrupt;
    s->frames += frames;
    return 0;
}

void counts(int index, unsigned *out) {
    Stream *s = &streams[index];
    out[0] = s->frames;
    out[1] = s->silent;
    out[2] = s->jumps;
    out[3] = s->corrupt;
}

OSStatus start_stream(int index, AudioDeviceID id) {
    Stream *s = &streams[index];
    *s = (Stream){.device = id};
    OSStatus status = AudioDeviceCreateIOProcID(id, audio, s, &s->proc);
    if (status) return status;
    status = AudioDeviceStart(id, s->proc);
    if (status) {
        AudioDeviceDestroyIOProcID(id, s->proc);
        s->proc = NULL;
    }
    return status;
}

OSStatus stop_stream(int index) {
    Stream *s = &streams[index];
    if (!s->proc) return 0;
    OSStatus status = AudioDeviceStop(s->device, s->proc);
    OSStatus destroy = AudioDeviceDestroyIOProcID(s->device, s->proc);
    s->proc = NULL;
    return status ? status : destroy;
}
