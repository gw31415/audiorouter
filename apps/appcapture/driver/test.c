// Isolated HAL host. Only the test bundle sees these requests.
#include <AppCapture.h>
#include <CoreAudio/AudioServerPlugIn.h>
#include <CoreFoundation/CoreFoundation.h>
#include <assert.h>
#include <dispatch/dispatch.h>
#include <dlfcn.h>
#include <mach/mach_time.h>
#include <stdatomic.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>

typedef ACInputRecord Record;
static AudioServerPlugInDriverRef driver;
#define D (*driver)
static dispatch_semaphore_t notified;
static atomic_int changes, writes, readerChanges;
static CFDataRef saved;
static OSStatus writeStorage(AudioServerPlugInHostRef h, CFStringRef key, CFPropertyListRef data) {
    assert(CFEqual(key, CFSTR("dev.amas.appcapture.inputs.v1")));
    assert(CFGetTypeID(data) == CFDataGetTypeID());
    if (saved)
        CFRelease(saved);
    saved = CFRetain(data);
    writes++;
    return 0;
}
static OSStatus readStorage(AudioServerPlugInHostRef h, CFStringRef key, CFPropertyListRef *out) {
    assert(CFEqual(key, CFSTR("dev.amas.appcapture.inputs.v1")));
    *out = saved ? CFRetain(saved) : NULL;
    return 0;
}
static OSStatus changed(AudioServerPlugInHostRef h, AudioObjectID id, UInt32 n,
                        const AudioObjectPropertyAddress *a) {
    if (id == kAudioObjectPlugInObject) {
        assert(n == 3 && a[2].mSelector == ACInputTable);
        changes++;
        dispatch_semaphore_signal(notified);
    } else if (n == 1 && a->mSelector == kAudioDevicePropertyDeviceIsRunning)
        readerChanges++;
    else
        assert(n == 1 && a->mSelector == kAudioObjectPropertyName);
    return 0;
}
static void waitChange(void) {
    assert(!dispatch_semaphore_wait(notified, dispatch_time(DISPATCH_TIME_NOW, 3 * NSEC_PER_SEC)));
}
static const AudioServerPlugInHostInterface host = {
    .CopyFromStorage = readStorage, .WriteToStorage = writeStorage, .PropertiesChanged = changed};
static UInt32 devices(AudioObjectID *ids) {
    AudioObjectPropertyAddress list = {kAudioPlugInPropertyDeviceList, kAudioObjectPropertyScopeGlobal, 0};
    UInt32 size;
    assert(!D->GetPropertyData(driver, 1, 0, &list, 0, NULL, 64 * sizeof(*ids), &size, ids));
    return size / sizeof(*ids);
}
static void transfer(AudioObjectID id, double time, float *data) {
    AudioServerPlugInIOCycleInfo cycle = {0};
    cycle.mInputTime.mSampleTime = time;
    assert(!D->DoIOOperation(driver, id, id + 1, 1, kAudioServerPlugInIOOperationReadInput,
                             4, &cycle, data, NULL));
}
static OSStatus sendData(UInt32 selector, const void *p, size_t n) {
    AudioObjectPropertyAddress a = {selector, kAudioObjectPropertyScopeGlobal, 0};
    CFDataRef data = CFDataCreate(NULL, p, n);
    OSStatus status = D->SetPropertyData(driver, 1, 0, &a, 0, NULL, sizeof data, &data);
    CFRelease(data);
    return status;
}

static void testInputs(void) {
    struct {
        UInt8 owner[8], key[32];
        Record records[2];
    } request = {{9}, {42}, {{{9}, 48000, 2, "アプリ音声", {7}}, {{9}, 48000, 2, "Two", {8}}}};
    AudioObjectID ids[64];
    UInt32 n;
    AudioObjectPropertyAddress a = {ACInputTable, kAudioObjectPropertyScopeGlobal, 0};
    Boolean writable;
    assert(!D->IsPropertySettable(driver, 1, 0, &a, &writable) && writable);
    request.records[1].rate = 44100;
    assert(sendData(ACInputTable, &request, sizeof request));
    request.records[1].rate = 48000;
    request.records[1].channels = 1;
    assert(sendData(ACInputTable, &request, sizeof request));
    request.records[1].channels = 2;
    request.records[1].uuid[0] = 7;
    assert(sendData(ACInputTable, &request, sizeof request));
    request.records[1].uuid[0] = 8;
    assert(!sendData(ACInputTable, &request, sizeof request));
    waitChange();
    request.owner[0] = request.records[0].owner[0] = 10;
    assert(sendData(ACInputTable, &request, sizeof(ACInputUpdate) + sizeof(Record)));
    request.owner[0] = request.records[0].owner[0] = 9;
    request.key[0]++;
    assert(sendData(ACInputTable, &request, sizeof request));
    assert(sendData(ACInputTable, &request, 40));
    request.key[0]--;
    CFDataRef records;
    assert(!D->GetPropertyData(driver, 1, 0, &a, 0, NULL, sizeof records, &n, &records));
    assert(CFDataGetLength(records) == sizeof request.records);
    assert(!memcmp(CFDataGetBytePtr(records), request.records, sizeof request.records));
    CFRelease(records);
    assert(devices(ids) == 2);
    AudioObjectID beforeRename = ids[0];
    assert(!D->StartIO(driver, beforeRename, 1));
    strcpy(request.records[0].name, "Renamed input");
    memset(request.records[0].name + 14, 0, 114);
    assert(!sendData(ACInputTable, &request, sizeof request));
    assert(devices(ids) == 2);
    waitChange();
    AudioObjectID id = ids[0], stream;
    assert(id == beforeRename);
    assert(!D->StopIO(driver, id, 1));
    a.mSelector = kAudioDevicePropertyDeviceUID;
    CFStringRef uid;
    assert(!D->GetPropertyData(driver, id, 0, &a, 0, NULL, sizeof uid, &n, &uid));
    assert(CFEqual(uid, CFSTR("dev.amas.appcapture.07000000000000000000000000000000")));
    CFRelease(uid);
    a.mSelector = kAudioDevicePropertyStreams;
    assert(!D->GetPropertyData(driver, id, 0, &a, 0, NULL, sizeof stream, &n, &stream));
    assert(n == sizeof stream && stream == id + 1);
    a.mSelector = kAudioStreamPropertyVirtualFormat;
    AudioStreamBasicDescription format;
    assert(!D->GetPropertyData(driver, stream, 0, &a, 0, NULL, sizeof format, &n, &format));
    assert(format.mSampleRate == 48000 && format.mChannelsPerFrame == 2);
    a.mSelector = kAudioDevicePropertyStreams;
    a.mScope = kAudioObjectPropertyScopeOutput;
    assert(!D->GetPropertyDataSize(driver, id, 0, &a, 0, NULL, &n) && !n);
    UInt32 allowed = 1;
    a.mSelector = kAudioDevicePropertyDeviceCanBeDefaultDevice;
    assert(!D->GetPropertyData(driver, id, 0, &a, 0, NULL, sizeof allowed, &n, &allowed) && !allowed);
    a.mSelector = kAudioObjectPropertyClass;
    assert(!D->HasProperty(driver, id + 2, 0, &a));
    Boolean yes, inplace;
    assert(!D->WillDoIOOperation(driver, id, 1, kAudioServerPlugInIOOperationWriteMix, &yes, &inplace));
    assert(!yes);
    assert(D->DoIOOperation(driver, id, id + 2, 1, kAudioServerPlugInIOOperationWriteMix,
                            4, &(AudioServerPlugInIOCycleInfo){0}, NULL, NULL));
    assert(!D->StartIO(driver, id, 1));
    assert(!D->StartIO(driver, ids[1], 2));
    struct {
        UInt8 uuid[16], key[32];
        UInt64 hostTime;
        float pcm[8];
    } packet = {{7}, {41}, 0, {1, 2, 3, 4, 5, 6, 7, 8}};
    Float64 sample;
    UInt64 seed;
    assert(!D->GetZeroTimeStamp(driver, id, 1, &sample, &packet.hostTime, &seed));
    assert(sendData(ACInputPCM, &packet, sizeof packet));
    packet.key[0] = 42;
    assert(!sendData(ACInputPCM, &packet, sizeof packet));
    assert(sendData(ACInputPCM, &packet, sizeof packet));
    // Reopening the configurator authenticates without flushing live PCM.
    assert(!sendData(ACInputTable, &request, sizeof request));
    request.key[0]++;
    assert(sendData(ACInputTable, &request, sizeof request));
    request.key[0]--;
    float buf[8], silence[8] = {0};
    transfer(id, sample + 512, buf);
    assert(!memcmp(buf, packet.pcm, sizeof buf));
    transfer(ids[1], sample + 512, buf);
    assert(!memcmp(buf, silence, sizeof buf));
    mach_timebase_info_data_t tb;
    mach_timebase_info(&tb);
    mach_wait_until(mach_absolute_time() + (UInt64)(0.16e9 * tb.denom / tb.numer));
    transfer(id, sample + 512, buf);
    assert(!memcmp(buf, silence, sizeof buf));
    packet.hostTime = mach_absolute_time();
    UInt64 previous = packet.hostTime;
    assert(!sendData(ACInputPCM, &packet, sizeof packet));
    packet.hostTime = 0;
    assert(!sendData(ACInputPCM, &packet, 56));
    packet.hostTime = previous;
    assert(sendData(ACInputPCM, &packet, sizeof packet));
    assert(!D->StopIO(driver, id, 1));
    assert(!D->StopIO(driver, ids[1], 2));
    // Load another image with fresh globals, using the same host ledger.
    void *image = dlopen("build/restart.bundle", RTLD_NOW);
    assert(image);
    void *(*factory)(CFAllocatorRef, CFUUIDRef) = dlsym(image, "AppCaptureDriverFactory");
    assert(factory);
    AudioServerPlugInDriverRef fresh = factory(NULL, kAudioServerPlugInTypeUUID);
    assert(fresh && fresh != driver);
    driver = fresh;
    assert(!D->Initialize(driver, &host));
    assert(devices(ids) == 2);
    a.mScope = kAudioObjectPropertyScopeGlobal;
    a.mSelector = kAudioDevicePropertyDeviceUID;
    assert(!D->GetPropertyData(driver, ids[0], 0, &a, 0, NULL, sizeof uid, &n, &uid));
    assert(CFEqual(uid, CFSTR("dev.amas.appcapture.07000000000000000000000000000000")));
    CFRelease(uid);
    request.key[0]++;
    assert(sendData(ACInputTable, &request, 40));
    request.key[0]--;
    assert(!sendData(ACInputTable, &request, 40));
    waitChange();
    for (int i = 0; i < 1000 && readerChanges < 6; i++)
        usleep(1000);
    assert(changes == 3 && writes == 3 && readerChanges == 6);

    // Two independently managed owners may alternate registration. Reopening
    // the first owner must not reorder or rewrite the public table.
    size_t one = sizeof(ACInputUpdate) + sizeof(Record);
    assert(!sendData(ACInputTable, &request, one));
    waitChange();
    request.owner[0] = request.records[0].owner[0] = 10;
    request.key[0]++;
    request.records[0].uuid[0] = 8;
    assert(sendData(ACInputTable, &request, one)); // name collision
    Record original = request.records[0];
    request.records[0] = request.records[1];
    request.records[0].owner[0] = 10;
    assert(!sendData(ACInputTable, &request, one));
    waitChange();
    assert(devices(ids) == 2);
    request.records[0] = original;
    request.owner[0] = request.records[0].owner[0] = 9;
    request.records[0].uuid[0] = 7;
    request.key[0]--;
    assert(!sendData(ACInputTable, &request, one));
    assert(!sendData(ACInputTable, &request, sizeof(ACInputUpdate)));
    waitChange();
    assert(devices(ids) == 1);
    assert(changes == 6 && writes == 6);
    request.owner[0] = 10;
    request.key[0]++;
    assert(!sendData(ACInputTable, &request, sizeof(ACInputUpdate)));
    waitChange();
    assert(devices(ids) == 0);
    puts("Input-only devices, authentication, timing and isolation passed");
}

int main(void) {
    void *bundle = dlopen("build/AppCapture.driver/Contents/MacOS/AppCapture", RTLD_NOW);
    assert(bundle);
    void *(*factory)(CFAllocatorRef, CFUUIDRef) = dlsym(bundle, "AppCaptureDriverFactory");
    assert(factory && !factory(NULL, NULL));
    notified = dispatch_semaphore_create(0);
    driver = factory(NULL, kAudioServerPlugInTypeUUID);
    assert(driver && !D->Initialize(driver, &host));
    AudioObjectID ids[64];
    assert(!devices(ids));
    testInputs();
    return 0;
}
