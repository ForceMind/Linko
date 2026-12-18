#pragma once
#include <sys/stat.h>
#include <fcntl.h>
#include <unistd.h>
#define MIC_SELECTOR 0x6c6d6963u
static int MicLoadKey(unsigned char *key) {
    int fd = open("/Library/Audio/Plug-Ins/HAL/LinkoMic.driver/Contents/Resources/ingress.key",
                  O_RDONLY | O_NOFOLLOW | O_CLOEXEC | O_NONBLOCK);
    if (fd < 0) return 0;
    struct stat info;
    unsigned char buf[MicKeyBytes] = {0};
    int ok = !fstat(fd, &info) && S_ISREG(info.st_mode) && info.st_uid == 0 &&
        !(info.st_mode & 0077) && info.st_size == MicKeyBytes &&
        read(fd, buf, sizeof(buf)) == MicKeyBytes;
    close(fd);
    if (ok) memcpy(key, buf, sizeof(buf));
    memset(buf, 0, sizeof(buf));
    return ok;
}
