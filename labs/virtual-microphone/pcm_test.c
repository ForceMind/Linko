#include <assert.h>
#include <stdio.h>
#include "pcm.h"
int main(void) {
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
