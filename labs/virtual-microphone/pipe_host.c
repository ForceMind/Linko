// Private stdin/stdout only. One synchronous input period, no endpoint discovery.
// This unregistered user-mode host has exclusive ownership of the read callback.
#include <stdio.h>
#include <stdint.h>
#include <string.h>
#include "pcm.h"
#ifdef _WIN32
#include <io.h>
#include <fcntl.h>
#endif

static uint64_t owner, active;
static short input[LinkoPeriod * LinkoChannels];

static void consume(short *out, unsigned frames) {
    LinkoRead(out, frames, input, LinkoPeriod, active, owner);
    active = 0;
    memset(input, 0, sizeof input);
}

#ifdef __APPLE__
#define LINKO_PIPE_HOST
#include "macos.c"
static int render(short *out) {
    AudioServerPlugInIOCycleInfo cycle = {0};
    return instance->DoIOOperation(&instance, Device, Stream, 1,
        kAudioServerPlugInIOOperationReadInput, LinkoPeriod, &cycle, out, NULL) == 0;
}
#else
static int render(short *out) {
    consume(out, LinkoPeriod);
    return 1;
}
#endif

static int readAll(void *dst, size_t bytes) {
    return fread(dst, 1, bytes, stdin) == bytes;
}

static int streamFrames(void) {
    char magic[4];
    uint64_t seq = 0, next = 0, token = 0;
    short output[LinkoPeriod * LinkoChannels];
    if (!readAll(magic, 4) || memcmp(magic, "PGM1", 4) ||
        !readAll(&owner, 8) || !owner) return 1;
    if (putchar('R') == EOF || fflush(stdout)) return 2;
    for (;;) {
        size_t n = fread(&token, 1, 8, stdin);
        if (!n && feof(stdin)) return 0;
        if (n != 8 || token != owner || !readAll(magic, 4) || memcmp(magic, "PGA1", 4) ||
            !readAll(&seq, 8) || !seq || seq != ++next || !readAll(input, sizeof input)) return 3;
        active = token;
        if (!render(output)) return 4;
#ifdef LINKO_SYNTHETIC_CHECK
        // Only the Actions fixture knows the first synthetic sample pattern.
        if (seq == 1) {
            for (unsigned i = 0; i < LinkoPeriod * LinkoChannels; ++i)
                if (output[i] != 37) return 5;
        }
#endif
        memset(output, 0, sizeof output);
        if (fwrite(&seq, 1, 8, stdout) != 8 || fflush(stdout)) return 6;
    }
}

int main(void) {
#ifdef _WIN32
    if (_setmode(_fileno(stdin), _O_BINARY) == -1 ||
        _setmode(_fileno(stdout), _O_BINARY) == -1) return 7;
#endif
#ifdef __APPLE__
    if (start(&instance, Device, 1)) return 8;
#endif
    int status = streamFrames();
    active = owner = 0;
    short output[LinkoPeriod * LinkoChannels];
    if (!render(output)) return 9;
    for (unsigned i = 0; i < LinkoPeriod * LinkoChannels; ++i)
        if (output[i]) return 10;
#ifdef __APPLE__
    if (stop(&instance, Device, 1)) return 11;
#endif
    return status;
}
