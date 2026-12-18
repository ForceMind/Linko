#include <CoreAudio/CoreAudio.h>
#include "mac_key.h"
static AudioDeviceID device;
static AudioObjectPropertyAddress propertyAddress = {
    MIC_SELECTOR, kAudioObjectPropertyScopeGlobal, 0
};
static int openEndpoint(void) {
    AudioObjectPropertyAddress lookup = {
        kAudioHardwarePropertyTranslateUIDToDevice, kAudioObjectPropertyScopeGlobal, 0
    };
    CFStringRef uid = CFSTR("org.linko.mic.input");
    UInt32 size = sizeof(device);
    if (AudioObjectGetPropertyData(kAudioObjectSystemObject, &lookup, sizeof(uid), &uid,
                                   &size, &device) || !device) return 0;
    Boolean writable = false;
    return !AudioObjectIsPropertySettable(device, &propertyAddress, &writable)
        && writable && MicLoadKey(packet.key);
}
