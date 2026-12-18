#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "ingress.h"
static void checkIngress(void) {
    MicQueue q = {0};
    unsigned char key[MicKeyBytes] = {0};
    MicPacket p = {0};
    short out[LinkoLimit * 2];
    assert(sizeof(p) == 1016);
    p.opened = 1;
    p.sequence = p.generation = 1;
    p.samples[0] = 36;
    assert(!MicSubmit(&q, key, 1, &p, 1));
    key[0] = 9;
    assert(!MicSubmit(&q, key, 1, &p, 1));
    p.key[0] = 9;
    assert(MicSubmit(&q, key, 1, &p, 1));
    assert(!MicSubmit(&q, key, 1, &p, 1));
    ++p.sequence;
    assert(!MicSubmit(&q, key, 2, &p, 2));
    ++p.generation;
    assert(!MicSubmit(&q, key, 1, &p, 2));
    --p.generation;
    p.samples[0] = -24;
    assert(MicSubmit(&q, key, 1, &p, 2));
    MicPull(&q, out, 1, 2);
    assert(out[0] == 36);
    MicPull(&q, out, LinkoLimit, 3);
    assert(out[478] == -24 && !out[LinkoLimit*2-1]);
    for (unsigned i = 3; i <= 8; ++i) {
        p.sequence = i;
        p.samples[0] = (short)i;
        assert(MicSubmit(&q, key, 1, &p, i));
    }
    MicPull(&q, out, 1, 9);
    assert(out[0] == 5);
    MicPull(&q, out, LinkoLimit, 33);
    for (unsigned i = 0; i < LinkoLimit * 2; ++i) assert(!out[i]);
    p.sequence = 9;
    assert(MicSubmit(&q, key, 1, &p, 34));
    MicPull(&q, out, 1, 534);
    assert(!out[0] && !q.writer);
    p.sequence = 1;
    p.opened = 535;
    assert(!MicSubmit(&q, key, 1, &p, 535));
    ++p.generation;
    assert(MicSubmit(&q, key, 2, &p, 536));
    p.sequence = 0;
    assert(!MicSubmit(&q, key, 1, &p, 537));
    assert(MicSubmit(&q, key, 2, &p, 537));
    MicPull(&q, out, 1, 538);
    assert(!out[0] && !q.writer);
    MicQueue replay = {0};
    p.opened = 540;
    p.sequence = p.generation = 1;
    assert(MicSubmit(&replay, key, 1, &p, 540));
    MicPacket first = p;
    p.sequence = 0;
    assert(MicSubmit(&replay, key, 1, &p, 541));
    ++p.generation;
    p.sequence = 1;
    p.opened = 542;
    assert(MicSubmit(&replay, key, 1, &p, 542));
    p.sequence = 0;
    assert(MicSubmit(&replay, key, 1, &p, 543));
    if (MicSubmit(&replay, key, 1, &first, 544)) {
        fputs("Regression: retired first writer reactivated after second close\n", stderr);
        exit(1);
    }
    assert(!replay.writer && !replay.count);
    ++p.generation;
    p.sequence = 1;
    p.opened = 546;
    assert(!MicSubmit(&replay, key, 1, &p, 545));
    p.opened = 545;
    assert(MicSubmit(&replay, key, 1, &p, 545));
    p.sequence = 0;
    p.opened = 540;
    assert(!MicSubmit(&replay, key, 1, &p, 546));
    p.opened = 545;
    assert(MicSubmit(&replay, key, 1, &p, 546));
    ++p.generation;
    p.sequence = 1;
    p.opened = 547;
    assert(!MicSubmit(&replay, key, 1, &p, 547 + MicFreshMs));
    puts("Endpoint ownership, queue, expiry, replay and retirement passed");
}
int main(void) {
    checkIngress();
    short samples[] = { 10, -10, 20, -20 };
    short sink[6];
    LinkoRead(sink, 3, samples, 2, 4, 4);
    assert(sink[0] == 10 && sink[1] == -10 && sink[2] == 20 && sink[3] == -20);
    assert(!sink[4] && !sink[5]);
    for (unsigned i = 0; i < 4; ++i) {
        for (unsigned j = 0; j < 6; ++j) sink[j] = 1;
        LinkoRead(sink, 3, i == 0 ? NULL : samples, i == 1 ? LinkoLimit + 1 : 2,
                  i == 2 ? 0 : 4, i == 2 ? 0 : i == 3 ? 5 : 4);
        for (unsigned j = 0; j < 6; ++j) assert(!sink[j]);
    }
    puts("PCM stereo, underflow, missing source, overflow, revoked and stale owner passed");
    return 0;
}
