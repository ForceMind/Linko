// AVStream capture-only prototype. No installation, control device or writable IOCTL.
#include <ntddk.h>
#include <windef.h>
#define NOBITMAP
#include <mmreg.h>
#include <initguid.h>
#include <ks.h>
#include <ksmedia.h>
#include "pcm.h"

DRIVER_INITIALIZE DriverEntry;
static const GUID Microphone = { STATIC_KSNODETYPE_MICROPHONE };
static const GUID AudioType = { STATIC_KSDATAFORMAT_TYPE_AUDIO };
static const GUID PcmType = { STATIC_KSDATAFORMAT_SUBTYPE_PCM };
static const GUID WaveFormat = { STATIC_KSDATAFORMAT_SPECIFIER_WAVEFORMATEX };

static NTSTATUS CreatePin(PKSPIN pin, PIRP irp) {
    UNREFERENCED_PARAMETER(irp);
    const KSDATAFORMAT *format = pin->ConnectionFormat;
    if (!format || format->FormatSize < sizeof(KSDATAFORMAT_WAVEFORMATEX) ||
        !IsEqualGUID(&format->MajorFormat, &AudioType) ||
        !IsEqualGUID(&format->SubFormat, &PcmType) ||
        !IsEqualGUID(&format->Specifier, &WaveFormat))
        return STATUS_NO_MATCH;
    const WAVEFORMATEX *wave = &((const KSDATAFORMAT_WAVEFORMATEX *)format)->WaveFormatEx;
    if (wave->wFormatTag != WAVE_FORMAT_PCM || wave->nChannels != LinkoChannels ||
        wave->nSamplesPerSec != LinkoRate || wave->wBitsPerSample != 16 ||
        wave->nBlockAlign != 4 || wave->nAvgBytesPerSec != LinkoRate * 4 || wave->cbSize)
        return STATUS_NO_MATCH;
    return STATUS_SUCCESS;
}

static NTSTATUS ProcessPin(PKSPIN pin) {
    PKSSTREAM_POINTER p = KsPinGetLeadingEdgeStreamPointer(pin, KSSTREAM_POINTER_STATE_LOCKED);
    if (!p) return STATUS_PENDING;
    PKSSTREAM_HEADER h = p->StreamHeader;
    if (!h || !h->Data || !h->FrameExtent || h->FrameExtent % 4 ||
        h->FrameExtent > LinkoLimit * 4) {
        if (h) h->DataUsed = 0;
        KsStreamPointerUnlock(p, TRUE);
        return STATUS_INVALID_BUFFER_SIZE;
    }
    // No live worker is attached to this uninstalled endpoint.
    LinkoRead((short *)h->Data, h->FrameExtent / 4, NULL, 0, 0, 0);
    h->DataUsed = h->FrameExtent;
    KsStreamPointerUnlock(p, TRUE);
    return STATUS_SUCCESS;
}

static const KSPIN_DISPATCH Dispatch = { CreatePin, NULL, ProcessPin };
static KSDATARANGE_AUDIO Audio = {
    { sizeof(KSDATARANGE_AUDIO), 0, 4, 0,
      { STATIC_KSDATAFORMAT_TYPE_AUDIO }, { STATIC_KSDATAFORMAT_SUBTYPE_PCM },
      { STATIC_KSDATAFORMAT_SPECIFIER_WAVEFORMATEX } },
    LinkoChannels, 16, 16, LinkoRate, LinkoRate
};
static PKSDATARANGE Ranges[] = { &Audio.DataRange };
static const KSPIN_DESCRIPTOR_EX Capture = {
    &Dispatch, NULL,
    { 0, NULL, 0, NULL, 1, Ranges, KSPIN_DATAFLOW_OUT, KSPIN_COMMUNICATION_BOTH,
      &Microphone, NULL, 0 },
    KSPIN_FLAG_PROCESS_IN_RUN_STATE_ONLY, 1, 0, NULL, NULL
};
static const GUID Categories[] = {
    { STATIC_KSCATEGORY_AUDIO }, { STATIC_KSCATEGORY_CAPTURE }
};
static const KSFILTER_DESCRIPTOR Filter = {
    NULL, NULL, KSFILTER_DESCRIPTOR_VERSION, 0, NULL,
    1, sizeof(KSPIN_DESCRIPTOR_EX), &Capture, 2, Categories
};
static const KSFILTER_DESCRIPTOR *Filters[] = { &Filter };
static const KSDEVICE_DESCRIPTOR Device = { NULL, 1, Filters };

NTSTATUS DriverEntry(PDRIVER_OBJECT driver, PUNICODE_STRING registry) {
    return KsInitializeDriver(driver, registry, &Device);
}
