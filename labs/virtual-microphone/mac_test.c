#include <CoreAudio/AudioServerPlugIn.h>
#include <assert.h>
#include <stdio.h>
#include <string.h>
#include <dlfcn.h>

int main(int argc, char **argv) {
    assert(argc == 2);
    void *bundle = dlopen(argv[1], RTLD_NOW | RTLD_LOCAL);
    assert(bundle);
    void *(*factory)(CFAllocatorRef, CFUUIDRef) = dlsym(bundle, "LinkoCreate");
    assert(factory && !factory(NULL, IUnknownUUID));
    AudioServerPlugInDriverRef d = factory(NULL, kAudioServerPlugInTypeUUID);
    AudioServerPlugInHostInterface host = {0};
    AudioServerPlugInIOCycleInfo cycle = {0};
    assert(d && !(*d)->Initialize(d, &host));
    AudioObjectPropertyAddress a = {kAudioPlugInPropertyDeviceList, kAudioObjectPropertyScopeGlobal, 0};
    UInt32 size, id, stream;
    assert(!(*d)->GetPropertyData(d, kAudioObjectPlugInObject, 0, &a, 0, NULL, sizeof(id), &size, &id));
    assert(size == sizeof(id) && id != kAudioObjectUnknown);
    a.mSelector = kAudioDevicePropertyStreams;
    a.mScope = kAudioObjectPropertyScopeOutput;
    assert(!(*d)->GetPropertyDataSize(d, id, 0, &a, 0, NULL, &size) && !size);
    a.mScope = kAudioObjectPropertyScopeInput;
    assert(!(*d)->GetPropertyData(d, id, 0, &a, 0, NULL, sizeof(stream), &size, &stream));
    a.mScope = kAudioObjectPropertyScopeGlobal;
    a.mSelector = kAudioStreamPropertyPhysicalFormat;
    AudioStreamBasicDescription fmt;
    assert(!(*d)->GetPropertyData(d, stream, 0, &a, 0, NULL, sizeof(fmt), &size, &fmt));
    assert(fmt.mSampleRate == 48000 && fmt.mChannelsPerFrame == 2 && fmt.mBitsPerChannel == 16);
    assert(!(*d)->StartIO(d, id, 1));
    UInt32 op = kAudioServerPlugInIOOperationReadInput;
    Boolean yes, inPlace;
    assert(!(*d)->WillDoIOOperation(d, id, 1, op, &yes, &inPlace) && yes && inPlace);
    assert(!(*d)->WillDoIOOperation(d, id, 1, kAudioServerPlugInIOOperationWriteMix, &yes, &inPlace) && !yes);
    short out[480];
    for (int i = 0; i < 2; ++i) {
        memset(out, 1, sizeof(out));
        OSStatus status = (*d)->DoIOOperation(d, id, stream, 1, op, 240, &cycle, out, NULL);
        assert(status == (i ? kAudioHardwareNotRunningError : 0));
        for (int j = 0; j < 480; ++j) assert(!out[j]);
        if (!i) assert(!(*d)->StopIO(d, id, 1));
    }
    (*d)->Release(d);
    CFStringRef uuid = CFUUIDCreateString(NULL, kAudioServerPlugInTypeUUID);
    char type[40];
    assert(CFStringGetCString(uuid, type, sizeof(type), kCFStringEncodingUTF8));
    puts(type);
    CFRelease(uuid);
    dlclose(bundle);
    return 0;
}
