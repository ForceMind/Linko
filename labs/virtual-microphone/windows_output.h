#include <windows.h>
#include <ks.h>
#include <cfgmgr32.h>
#include "windows_key.h"
static HANDLE endpoint = INVALID_HANDLE_VALUE;
static int openEndpoint(void) {
    GUID id = MIC_SET;
    WCHAR paths[1024] = {0};
    if (CM_Get_Device_Interface_ListW(&id, NULL, paths, ARRAYSIZE(paths),
            CM_GET_DEVICE_INTERFACE_LIST_PRESENT) != CR_SUCCESS || !paths[0] ||
        paths[wcslen(paths) + 1]) return 0;
    DWORD bytes = sizeof(packet.key);
    if (RegGetValueW(HKEY_LOCAL_MACHINE, MIC_KEY_PATH, L"Ingress", RRF_RT_REG_BINARY,
                     NULL, packet.key, &bytes) != ERROR_SUCCESS || bytes != sizeof(packet.key))
        return 0;
    endpoint = CreateFileW(paths, GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE,
                           NULL, OPEN_EXISTING, 0, NULL);
    return endpoint != INVALID_HANDLE_VALUE;
}
static int sendPacket(void) {
    KSPROPERTY request = {0};
    GUID id = MIC_SET;
    request.Set = id;
    request.Id = 1;
    request.Flags = KSPROPERTY_TYPE_SET;
    DWORD done;
    return DeviceIoControl(endpoint, IOCTL_KS_PROPERTY, &request, sizeof(request),
                           &packet, sizeof(packet), &done, NULL) != 0;
}
