#pragma once
#include "pcm.h"

// One local installation secret, provisioned separately with restricted ACLs.
// The wire record is fixed-size on both 64-bit targets; no embedded pointers.
typedef unsigned long long MicWord;
enum { MicKeyBytes = 32, MicSlots = 4, MicFreshMs = 25, MicLeaseMs = 500 };
typedef struct {
    unsigned char key[MicKeyBytes];
    MicWord generation, sequence, opened;
    short samples[LinkoPeriod * LinkoChannels];
} MicPacket;

#ifndef LINKO_WRITER
// Access serialized by the platform adapter. The callback never waits for a writer.
typedef struct {
    MicWord writer, generation, sequence, last, retired, opened;
    unsigned first, count, offset;
    struct {
        MicWord stamp;
        short samples[LinkoPeriod * LinkoChannels];
    } slots[MicSlots];
} MicQueue;

static void MicRetire(MicQueue *q) {
    MicWord previous = q->writer ? q->generation : q->retired;
    // Retain the latest accepted start even across multiple closes or idle resets.
    MicWord opened = q->opened;
    memset(q, 0, sizeof(*q));
    q->retired = previous;
    q->opened = opened;
}

static int MicSubmit(MicQueue *q, const unsigned char *key, MicWord writer,
                     const MicPacket *p, MicWord now) {
    unsigned different = 0, enabled = 0;
    for (unsigned i = 0; i < MicKeyBytes; ++i) {
        different |= key[i] ^ p->key[i];
        enabled |= key[i];
    }
    if (!enabled || different || !writer || !p->generation) return 0;
    if (q->writer && now - q->last >= MicLeaseMs) MicRetire(q);
    if (!q->writer) {
        if (p->generation == q->retired || p->sequence != 1) return 0;
        if (p->opened <= q->opened || p->opened > now || now - p->opened >= MicFreshMs) return 0;
        q->writer = writer;
        q->generation = p->generation;
        q->opened = p->opened;
    }
    if (writer != q->writer || p->generation != q->generation || p->opened != q->opened) return 0;
    if (!p->sequence) {
        MicRetire(q);
        return 1;
    }
    if (p->sequence != q->sequence + 1) return 0;
    q->sequence = p->sequence;
    q->last = now;
    if (q->count == MicSlots) {
        q->first = (q->first + 1) % MicSlots;
        q->offset = 0;
        --q->count;
    }
    unsigned pos = (q->first + q->count++) % MicSlots;
    q->slots[pos].stamp = now;
    memcpy(q->slots[pos].samples, p->samples, sizeof(p->samples));
    return 1;
}

static void MicPull(MicQueue *q, short *out, unsigned frames, MicWord now) {
    if (q->writer && now - q->last >= MicLeaseMs) MicRetire(q);
    while (frames && q->count) {
        unsigned pos = q->first;
        if (now - q->slots[pos].stamp < MicFreshMs) {
            unsigned take = LinkoPeriod - q->offset;
            if (take > frames) take = frames;
            short *src = q->slots[pos].samples + 2 * q->offset;
            LinkoRead(out, take, src, take, q->generation, q->generation);
            memset(src, 0, take * 4);
            frames -= take;
            out += take * 2;
            q->offset += take;
            if (q->offset < LinkoPeriod) break;
        }
        memset(q->slots[pos].samples, 0, sizeof(q->slots[pos].samples));
        q->first = (pos + 1) % MicSlots;
        q->offset = 0;
        --q->count;
    }
    if (frames) memset(out, 0, frames * 4);
}
#endif
