// Private pipes. Production builds require a separately provisioned endpoint.
#include <stdio.h>
#include <stdint.h>
#include <string.h>
#ifndef LINKO_SYNTHETIC_CHECK
#define LINKO_WRITER
#endif
#include "ingress.h"
#ifdef _WIN32
#ifndef _WIN32_WINNT
#define _WIN32_WINNT 0x0A00
#endif
#include <windows.h>
#ifdef _MSC_VER
#pragma comment(lib, "OneCore.lib") // QueryInterruptTime
#endif
#include <io.h>
#include <fcntl.h>
#else
#include <time.h>
#endif

// Use the endpoint's local clock. No start time is supplied by the peer.
static MicWord endpointMillis(void) {
#ifdef _WIN32
    ULONGLONG ticks;
    QueryInterruptTime(&ticks);
    return ticks / 10000;
#else
    return clock_gettime_nsec_np(CLOCK_MONOTONIC_RAW) / 1000000;
#endif
}

static uint64_t owner;
static MicPacket packet;

#ifdef LINKO_SYNTHETIC_CHECK
#if defined(__APPLE__)
#include "macos.c"
static AudioObjectPropertyAddress propertyAddress = {MIC_SELECTOR, kAudioObjectPropertyScopeGlobal, 0};
#else
static unsigned char credential[MicKeyBytes];
static MicQueue queue;
static int sendPacket(void) {
    return MicSubmit(&queue, credential, 1, &packet, endpointMillis());
}
#endif
static int openEndpoint(void) {
    credential[0] = packet.key[0] = 27;
#ifdef __APPLE__
    return !start(&instance, Device, 1);
#else
    return 1;
#endif
}
static int render(short *out) {
#ifdef __APPLE__
    AudioServerPlugInIOCycleInfo cycle = {0};
    return instance->DoIOOperation(&instance, Device, Stream, 1,
        kAudioServerPlugInIOOperationReadInput, LinkoPeriod, &cycle, out, NULL) == 0;
#else
    MicPull(&queue, out, LinkoPeriod, endpointMillis());
    return 1;
#endif
}
#elif defined(__APPLE__)
#include "mac_output.h"
#else
#include "windows_output.h"
#endif

#ifdef __APPLE__
static int sendPacket(void) {
    CFDataRef data = CFDataCreate(NULL, (const UInt8 *)&packet, sizeof(packet));
    if (!data) return 0;
#ifdef LINKO_SYNTHETIC_CHECK
    OSStatus status = set(&instance, Device, getpid(), &propertyAddress, 0, NULL, sizeof(data), &data);
#else
    OSStatus status = AudioObjectSetPropertyData(device, &propertyAddress, 0, NULL, sizeof(data), &data);
#endif
    CFRelease(data);
    return status == 0;
}
#endif

static int readAll(void *dst, size_t bytes) {
    return fread(dst, 1, bytes, stdin) == bytes;
}

static int streamFrames(void) {
    char magic[4];
    uint64_t seq = 0, next = 0, token = 0;
    if (!readAll(magic, 4) || memcmp(magic, "PGM1", 4) ||
        !readAll(&owner, 8) || !owner) return 1;
    if (!openEndpoint()) return 8;
    packet.generation = owner;
    if (putchar('R') == EOF || fflush(stdout)) return 2;
    for (;;) {
        size_t n = fread(&token, 1, 8, stdin);
        if (!n && feof(stdin)) return 0;
        if (n != 8 || token != owner || !readAll(magic, 4) || memcmp(magic, "PGA1", 4) ||
            !readAll(&seq, 8) || !seq || seq != ++next ||
            !readAll(packet.samples, sizeof(packet.samples))) return 3;
        packet.sequence = seq;
        if (seq == 1) packet.opened = endpointMillis();
        if (!sendPacket()) return 4;
        memset(packet.samples, 0, sizeof(packet.samples));
#ifdef LINKO_SYNTHETIC_CHECK
        short output[LinkoPeriod * LinkoChannels];
        if (!render(output)) return 4;
        // Only the Actions fixture knows the first synthetic sample pattern.
        if (seq == 1) {
            for (unsigned i = 0; i < LinkoPeriod * LinkoChannels; ++i)
                if (output[i] != 37) return 5;
        }
        memset(output, 0, sizeof output);
#endif
        if (fwrite(&seq, 1, 8, stdout) != 8 || fflush(stdout)) return 6;
    }
}

int main(int argc, char **argv) {
    if (argc != 1) {
#ifndef LINKO_SYNTHETIC_CHECK
        if (argc == 2 && !strcmp(argv[1], "--probe") && openEndpoint()) {
            unsigned present = 0;
            for (unsigned i = 0; i < MicKeyBytes; ++i) present |= packet.key[i];
            memset(&packet, 0, sizeof(packet));
            return present ? 0 : 8;
        }
#else
        (void)argv;
#endif
        return 8;
    }
#ifdef _WIN32
    if (_setmode(_fileno(stdin), _O_BINARY) == -1 ||
        _setmode(_fileno(stdout), _O_BINARY) == -1) return 7;
#endif
    int status = streamFrames();
    if (packet.sequence) {
        packet.sequence = 0;
        memset(packet.samples, 0, sizeof(packet.samples));
        if (!sendPacket() && !status) status = 12;
    }
    memset(&packet, 0, sizeof(packet));
#ifdef LINKO_SYNTHETIC_CHECK
    if (!owner) return status;
    short output[LinkoPeriod * LinkoChannels];
    if (!render(output)) return 9;
    for (unsigned i = 0; i < LinkoPeriod * LinkoChannels; ++i)
        if (output[i]) return 10;
#ifdef __APPLE__
    if (stop(&instance, Device, 1)) return 11;
#endif
#endif
    return status;
}
