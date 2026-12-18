// AVStream capture only. One private SET on the existing filter, no control device.
#include <ntddk.h>
#include <windef.h>
#define NOBITMAP
#include <mmreg.h>
#include <initguid.h>
#include <ks.h>
#include <ksmedia.h>
#include "ingress.h"
#include "windows_key.h"

typedef struct {
    KSPIN_LOCK lock;
    MicQueue queue;
} MicDevice;
static unsigned char credential[MicKeyBytes];
static const GUID Ingress = MIC_SET;

static NTSTATUS Add(PKSDEVICE device) {
    MicDevice *ctx = ExAllocatePool2(POOL_FLAG_NON_PAGED, sizeof(MicDevice), 'oLnM');
    if (!ctx) return STATUS_INSUFFICIENT_RESOURCES;
    KeInitializeSpinLock(&ctx->lock);
    NTSTATUS status = KsAddItemToObjectBag(device->Bag, ctx, NULL);
    if (!NT_SUCCESS(status)) {
        ExFreePool(ctx);
        return status;
    }
    device->Context = ctx;
    return STATUS_SUCCESS;
}

static NTSTATUS Submit(PIRP irp, PKSIDENTIFIER request, PVOID data) {
    PIO_STACK_LOCATION stack = IoGetCurrentIrpStackLocation(irp);
    PKSFILTER filter = KsGetFilterFromIrp(irp);
    if (!filter || !request || !data || irp->RequestorMode != UserMode ||
        request->Flags != KSPROPERTY_TYPE_SET || request->Id != 1 ||
        !IsEqualGUID(&request->Set, &Ingress) ||
        stack->Parameters.DeviceIoControl.InputBufferLength != sizeof(KSPROPERTY) ||
        stack->Parameters.DeviceIoControl.OutputBufferLength != sizeof(MicPacket))
        return STATUS_INVALID_PARAMETER;
    MicDevice *ctx = KsFilterGetDevice(filter)->Context;
    MicPacket packet;
    RtlCopyMemory(&packet, data, sizeof(packet));
    KIRQL level;
    KeAcquireSpinLock(&ctx->lock, &level);
    int accepted = MicSubmit(&ctx->queue, credential, (MicWord)(ULONG_PTR)filter,
                             &packet, KeQueryInterruptTime() / 10000);
    KeReleaseSpinLock(&ctx->lock, level);
    RtlSecureZeroMemory(&packet, sizeof(packet));
    irp->IoStatus.Information = 0;
    return accepted ? STATUS_SUCCESS : STATUS_ACCESS_DENIED;
}

static NTSTATUS Close(PKSFILTER filter, PIRP irp) {
    UNREFERENCED_PARAMETER(irp);
    MicDevice *ctx = KsFilterGetDevice(filter)->Context;
    KIRQL level;
    KeAcquireSpinLock(&ctx->lock, &level);
    if (ctx->queue.writer == (MicWord)(ULONG_PTR)filter) MicRetire(&ctx->queue);
    KeReleaseSpinLock(&ctx->lock, level);
    return STATUS_SUCCESS;
}

static const KSPROPERTY_ITEM Items[] = {
    DEFINE_KSPROPERTY_ITEM(1, NULL, sizeof(KSPROPERTY), sizeof(MicPacket),
                           Submit, NULL, 0, NULL, NULL, 0)
};
static const KSPROPERTY_SET Sets[] = {
    DEFINE_KSPROPERTY_SET(&Ingress, SIZEOF_ARRAY(Items), Items, 0, NULL)
};
DEFINE_KSAUTOMATION_TABLE(Automation) {
    DEFINE_KSAUTOMATION_PROPERTIES(Sets),
    DEFINE_KSAUTOMATION_METHODS_NULL,
    DEFINE_KSAUTOMATION_EVENTS_NULL
};
static const KSFILTER_DISPATCH FilterDispatch = { NULL, Close };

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
    MicDevice *ctx = KsPinGetDevice(pin)->Context;
    KIRQL level;
    KeAcquireSpinLock(&ctx->lock, &level);
    MicPull(&ctx->queue, (short *)h->Data, h->FrameExtent / 4, KeQueryInterruptTime() / 10000);
    KeReleaseSpinLock(&ctx->lock, level);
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
    { STATIC_KSCATEGORY_AUDIO }, { STATIC_KSCATEGORY_CAPTURE }, MIC_SET
};
static const KSFILTER_DESCRIPTOR Filter = {
    &FilterDispatch, &Automation, KSFILTER_DESCRIPTOR_VERSION, 0, NULL,
    1, sizeof(KSPIN_DESCRIPTOR_EX), &Capture, 3, Categories
};
static const KSFILTER_DESCRIPTOR *Filters[] = { &Filter };
static const KSDEVICE_DISPATCH Callbacks = { Add };
static const KSDEVICE_DESCRIPTOR Device = { &Callbacks, 1, Filters };

static void LoadKey(void) {
    UNICODE_STRING path = RTL_CONSTANT_STRING(L"\\Registry\\Machine\\" MIC_KEY_PATH);
    UNICODE_STRING name = RTL_CONSTANT_STRING(L"Ingress");
    OBJECT_ATTRIBUTES attrs;
    InitializeObjectAttributes(&attrs, &path, OBJ_KERNEL_HANDLE | OBJ_CASE_INSENSITIVE, NULL, NULL);
    HANDLE handle;
    if (!NT_SUCCESS(ZwOpenKey(&handle, KEY_QUERY_VALUE, &attrs))) return;
    ULONG buffer[16] = {0}, length;
    PKEY_VALUE_PARTIAL_INFORMATION value = (PKEY_VALUE_PARTIAL_INFORMATION)buffer;
    if (NT_SUCCESS(ZwQueryValueKey(handle, &name, KeyValuePartialInformation,
                                   value, sizeof(buffer), &length)) &&
        value->Type == REG_BINARY && value->DataLength == sizeof(credential))
        RtlCopyMemory(credential, value->Data, sizeof(credential));
    RtlSecureZeroMemory(buffer, sizeof(buffer));
    ZwClose(handle);
}

NTSTATUS DriverEntry(PDRIVER_OBJECT driver, PUNICODE_STRING registry) {
    LoadKey();
    return KsInitializeDriver(driver, registry, &Device);
}
