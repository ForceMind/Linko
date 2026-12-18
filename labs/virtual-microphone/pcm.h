#pragma once
// One stereo pair per sample time. Source belongs to the current callback;
// no pointer is retained. Invalid, short and retired sources yield silence.
enum { LinkoRate = 48000, LinkoChannels = 2, LinkoPeriod = 240, LinkoLimit = 1024 };
#ifndef LINKO_WRITER
static void LinkoRead(short *out, unsigned frames, const short *source,
                      unsigned ready, unsigned long long consent, unsigned long long owner) {
    unsigned count = source && owner && owner == consent && ready <= LinkoLimit ? ready : 0;
    for (unsigned i = 0; i < frames; ++i) {
        out[2*i] = i < count ? source[2*i] : 0;
        out[2*i+1] = i < count ? source[2*i+1] : 0;
    }
}
#endif
