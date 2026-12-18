// Input-only HAL plug-in. No device installer.
#include <CoreAudio/AudioServerPlugIn.h>
#include <mach/mach_time.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <string.h>
#include "pcm.h"
#include "ingress.h"
#include "mac_key.h"
#include <pthread.h>
#include <time.h>

static unsigned char credential[MicKeyBytes];
static MicQueue queue;
static pthread_mutex_t guard = PTHREAD_MUTEX_INITIALIZER;
static MicWord millis(void) {
    return clock_gettime_nsec_np(CLOCK_MONOTONIC_RAW) / 1000000;
}

enum { Plugin = kAudioObjectPlugInObject, Device = 2, Stream = 3 };
static AudioServerPlugInDriverInterface methods;
static AudioServerPlugInDriverInterface *instance = &methods;
static atomic_uint refs = 1;
static atomic_uint users;
static atomic_ullong origin;
static mach_timebase_info_data_t timebase;

static ULONG retain(void *self) { return ++refs; }
static ULONG release(void *self) {
    unsigned count = atomic_load(&refs);
    while (count && !atomic_compare_exchange_weak(&refs, &count, count-1)) {}
    return count ? count-1 : 0;
}
static HRESULT query(void *self, REFIID id, LPVOID *out) {
    if (!out) return E_POINTER;
    *out = NULL;
    CFUUIDRef uuid = CFUUIDCreateFromUUIDBytes(NULL, id);
    bool valid = CFEqual(uuid, IUnknownUUID) || CFEqual(uuid, kAudioServerPlugInDriverInterfaceUUID);
    CFRelease(uuid);
    if (!valid) return E_NOINTERFACE;
    retain(self);
    *out = &instance;
    return S_OK;
}
void *LinkoCreate(CFAllocatorRef allocator, CFUUIDRef type) {
    if (!type || !CFEqual(type, kAudioServerPlugInTypeUUID)) return NULL;
    retain(&instance);
    return &instance;
}

typedef AudioServerPlugInDriverRef Driver;
typedef AudioObjectID ID;
typedef AudioObjectPropertyAddress Address;
static OSStatus initialize(Driver d, AudioServerPlugInHostRef host) {
    MicLoadKey(credential);
    mach_timebase_info(&timebase);
    origin = mach_absolute_time();
    return 0;
}
static OSStatus create(Driver d, CFDictionaryRef data, const AudioServerPlugInClientInfo *client, ID *id) {
    return kAudioHardwareUnsupportedOperationError;
}
static OSStatus destroy(Driver d, ID id) { return kAudioHardwareUnsupportedOperationError; }
static OSStatus client(Driver d, ID id, const AudioServerPlugInClientInfo *info) {
    return id == Device ? 0 : kAudioHardwareBadObjectError;
}
static OSStatus config(Driver d, ID id, UInt64 change, void *info) {
    return kAudioHardwareUnsupportedOperationError;
}

static const AudioStreamBasicDescription pcm = {
    LinkoRate, kAudioFormatLinearPCM, kAudioFormatFlagIsSignedInteger | kAudioFormatFlagIsPacked,
    4, 1, 4, LinkoChannels, 16, 0
};
static OSStatus property(ID id, const Address *a, UInt32 qsize, const void *q,
                         UInt32 capacity, UInt32 *size, void *out) {
    if (!a || !size || id < Plugin || id > Stream) return kAudioHardwareBadObjectError;
    *size = 0;
    // Size and presence queries never allocate or retain returned objects.
#define VALUE(T, v) do { T value = (v); *size = sizeof(value); if (out) { \
    if (capacity < *size) return kAudioHardwareBadPropertySizeError; \
    memcpy(out, &value, *size); } return 0; } while (0)
#define NUMBER(v) VALUE(UInt32, v)
#define STRING(v) do { CFStringRef s = (v); if (out && capacity >= sizeof(s)) CFRetain(s); \
    VALUE(CFStringRef, s); } while (0)
    switch (a->mSelector) {
        case kAudioObjectPropertyBaseClass: NUMBER(kAudioObjectClassID);
        case kAudioObjectPropertyClass:
            NUMBER(id == Plugin ? kAudioPlugInClassID : id == Device ? kAudioDeviceClassID : kAudioStreamClassID);
        case kAudioObjectPropertyOwner: NUMBER(id == Plugin ? kAudioObjectUnknown : id - 1);
        case kAudioObjectPropertyName: STRING(CFSTR("Linko Microphone"));
        case kAudioObjectPropertyManufacturer: STRING(CFSTR("Linko"));
        case kAudioObjectPropertyOwnedObjects:
            if (id == Stream) return 0;
            NUMBER(id + 1);
    }
    if (id == Plugin) {
        switch (a->mSelector) {
            case kAudioPlugInPropertyDeviceList: NUMBER(Device);
            case kAudioPlugInPropertyResourceBundle: STRING(CFSTR(""));
            case kAudioPlugInPropertyTranslateUIDToDevice: {
                if (!out) NUMBER(kAudioObjectUnknown);
                if (!q || qsize != sizeof(CFStringRef)) return kAudioHardwareBadPropertySizeError;
                CFStringRef uid;
                memcpy(&uid, q, sizeof(uid));
                NUMBER(uid && CFEqual(uid, CFSTR("org.linko.mic.input")) ? Device : kAudioObjectUnknown);
            }
        }
    } else if (id == Device) {
        switch (a->mSelector) {
            case kAudioObjectPropertyCustomPropertyInfoList: {
                AudioServerPlugInCustomPropertyInfo info = {
                    MIC_SELECTOR, kAudioServerPlugInCustomPropertyDataTypeCFPropertyList,
                    kAudioServerPlugInCustomPropertyDataTypeNone
                };
                VALUE(AudioServerPlugInCustomPropertyInfo, info);
            }
            case MIC_SELECTOR:
                if (a->mScope != kAudioObjectPropertyScopeGlobal || a->mElement)
                    return kAudioHardwareUnknownPropertyError;
                // Never expose audio, credentials or writer identity through GET.
                STRING(CFSTR("LinkoMic/1"));
            case kAudioDevicePropertyDeviceUID: STRING(CFSTR("org.linko.mic.input"));
            case kAudioDevicePropertyModelUID: STRING(CFSTR("org.linko.mic"));
            case kAudioDevicePropertyTransportType: NUMBER(kAudioDeviceTransportTypeVirtual);
            case kAudioDevicePropertyDeviceIsAlive: NUMBER(1);
            case kAudioDevicePropertyDeviceIsRunning: NUMBER(users != 0);
            case kAudioDevicePropertyDeviceCanBeDefaultDevice:
            case kAudioDevicePropertyDeviceCanBeDefaultSystemDevice:
            case kAudioDevicePropertyIsHidden:
            case kAudioDevicePropertyLatency:
            case kAudioDevicePropertySafetyOffset:
            case kAudioDevicePropertyClockDomain: NUMBER(0);
            case kAudioDevicePropertyStreams:
                if (a->mScope == kAudioObjectPropertyScopeOutput) return 0;
                NUMBER(Stream);
            case kAudioObjectPropertyControlList: return 0;
            case kAudioDevicePropertyNominalSampleRate: VALUE(Float64, LinkoRate);
            case kAudioDevicePropertyAvailableNominalSampleRates: {
                AudioValueRange range = {LinkoRate, LinkoRate};
                VALUE(AudioValueRange, range);
            }
            case kAudioDevicePropertyZeroTimeStampPeriod: NUMBER(LinkoPeriod);
        }
    } else {
        switch (a->mSelector) {
            case kAudioStreamPropertyIsActive:
            case kAudioStreamPropertyDirection:
            case kAudioStreamPropertyStartingChannel: NUMBER(1);
            case kAudioStreamPropertyTerminalType: NUMBER(kAudioStreamTerminalTypeMicrophone);
            case kAudioStreamPropertyLatency: NUMBER(0);
            case kAudioStreamPropertyVirtualFormat:
            case kAudioStreamPropertyPhysicalFormat: VALUE(AudioStreamBasicDescription, pcm);
            case kAudioStreamPropertyAvailableVirtualFormats:
            case kAudioStreamPropertyAvailablePhysicalFormats: {
                AudioStreamRangedDescription range = {pcm, {LinkoRate, LinkoRate}};
                VALUE(AudioStreamRangedDescription, range);
            }
        }
    }
    return kAudioHardwareUnknownPropertyError;
}
static Boolean has(Driver d, ID id, pid_t pid, const Address *a) {
    UInt32 size;
    return !property(id, a, 0, NULL, 0, &size, NULL);
}
static OSStatus writable(Driver d, ID id, pid_t pid, const Address *a, Boolean *out) {
    if (!out || !has(d, id, pid, a)) return kAudioHardwareUnknownPropertyError;
    *out = id == Device && a->mSelector == MIC_SELECTOR;
    return 0;
}
static OSStatus sizeOf(Driver d, ID id, pid_t pid, const Address *a, UInt32 n, const void *q, UInt32 *size) {
    return property(id, a, n, q, 0, size, NULL);
}
static OSStatus get(Driver d, ID id, pid_t pid, const Address *a, UInt32 n, const void *q,
                    UInt32 capacity, UInt32 *size, void *out) {
    return property(id, a, n, q, capacity, size, out);
}
static OSStatus set(Driver d, ID id, pid_t pid, const Address *a, UInt32 n, const void *q,
                    UInt32 size, const void *in) {
    if (id != Device || !a || a->mSelector != MIC_SELECTOR || a->mElement ||
        a->mScope != kAudioObjectPropertyScopeGlobal || pid <= 0 || n || !in ||
        size != sizeof(CFDataRef)) return kAudioHardwareUnsupportedOperationError;
    CFDataRef data;
    memcpy(&data, in, sizeof(data));
    if (!data || CFGetTypeID(data) != CFDataGetTypeID() ||
        CFDataGetLength(data) != sizeof(MicPacket)) return kAudioHardwareBadPropertySizeError;
    MicPacket packet;
    memcpy(&packet, CFDataGetBytePtr(data), sizeof(packet));
    pthread_mutex_lock(&guard);
    int ok = MicSubmit(&queue, credential, (MicWord)pid, &packet, millis());
    pthread_mutex_unlock(&guard);
    memset(&packet, 0, sizeof(packet));
    return ok ? 0 : kAudioHardwareIllegalOperationError;
}
static OSStatus start(Driver d, ID id, UInt32 clientID) {
    if (id != Device) return kAudioHardwareBadObjectError;
    ++users;
    return 0;
}
static OSStatus stop(Driver d, ID id, UInt32 clientID) {
    if (id != Device) return kAudioHardwareBadObjectError;
    unsigned count = users;
    while (count && !atomic_compare_exchange_weak(&users, &count, count-1)) {}
    if (count == 1) {
        pthread_mutex_lock(&guard);
        MicRetire(&queue);
        pthread_mutex_unlock(&guard);
    }
    return count ? 0 : kAudioHardwareIllegalOperationError;
}
static OSStatus timestamp(Driver d, ID id, UInt32 clientID, Float64 *sample, UInt64 *host, UInt64 *seed) {
    if (id != Device || !sample || !host || !seed || !timebase.numer) return kAudioHardwareIllegalOperationError;
    UInt64 base = origin;
    double ticks = 5000000.0 * timebase.denom / timebase.numer;
    UInt64 periods = (UInt64)((mach_absolute_time() - base) / ticks);
    *sample = periods * (double)LinkoPeriod;
    *host = base + (UInt64)(periods * ticks);
    *seed = 1;
    return 0;
}
static OSStatus will(Driver d, ID id, UInt32 clientID, UInt32 op, Boolean *yes, Boolean *inPlace) {
    if (id != Device || !yes || !inPlace) return kAudioHardwareIllegalOperationError;
    *yes = op == kAudioServerPlugInIOOperationReadInput;
    *inPlace = true;
    return 0;
}
static OSStatus boundary(Driver d, ID id, UInt32 clientID, UInt32 op, UInt32 frames,
                         const AudioServerPlugInIOCycleInfo *cycle) {
    return id == Device ? 0 : kAudioHardwareBadObjectError;
}
static OSStatus readInput(Driver d, ID id, ID stream, UInt32 clientID, UInt32 op, UInt32 frames,
                          const AudioServerPlugInIOCycleInfo *cycle, void *out, void *secondary) {
    if (id != Device || stream != Stream || op != kAudioServerPlugInIOOperationReadInput ||
        !out || frames > LinkoLimit) return kAudioHardwareIllegalOperationError;
    if (!users || pthread_mutex_trylock(&guard)) {
        memset(out, 0, frames * 4);
    } else {
        MicPull(&queue, out, frames, millis());
        pthread_mutex_unlock(&guard);
    }
    return users ? 0 : kAudioHardwareNotRunningError;
}
static AudioServerPlugInDriverInterface methods = {
    NULL, query, retain, release, initialize, create, destroy, client, client, config, config,
    has, writable, sizeOf, get, set, start, stop, timestamp, will, boundary, readInput, boundary
};
