// Reuse the same ScreenCaptureKit output checks as the local window preview.
#define main LinkoLocalPreviewMain
#import "../preview/macos.m"
#undef main
#include <sys/stat.h>
#include <stdio.h>
#include <compression.h>
#import <Accelerate/Accelerate.h>

// The caller holds a read-only lock. Never scale the full backing surface when
// ScreenCaptureKit supplied a smaller content rect, even for a one-pixel inset.
static NSData *visibleBGRA(CVPixelBufferRef buffer, CGRect rect) {
    const size_t width = CVPixelBufferGetWidth(buffer), height = CVPixelBufferGetHeight(buffer);
    const size_t stride = CVPixelBufferGetBytesPerRow(buffer);
    const uint8_t *base = CVPixelBufferGetBaseAddress(buffer);
    if (!base || stride < width * 4 || CGRectIsEmpty(rect) ||
        !CGRectContainsRect(CGRectMake(0, 0, width, height), rect) ||
        !CGRectEqualToRect(rect, CGRectIntegral(rect))) return nil;
    size_t w = (size_t)rect.size.width, h = (size_t)rect.size.height;
    base += (size_t)rect.origin.y * stride + (size_t)rect.origin.x * 4;
    const size_t row = MaxWidth * 4;
    if (w == MaxWidth && h == MaxHeight && stride == row)
        return [NSData dataWithBytes:base length:row * MaxHeight];

    double scale = MIN((double)MaxWidth / w, (double)MaxHeight / h);
    size_t dw = MAX(1, MIN(MaxWidth, (size_t)llround(w * scale)));
    size_t dh = MAX(1, MIN(MaxHeight, (size_t)llround(h * scale)));
    // Fresh, zero-initialized bars prevent pixels from a previous size surviving.
    NSMutableData *packed = [NSMutableData dataWithLength:row * MaxHeight];
    uint8_t *dst = packed.mutableBytes;
    if (!dst) return nil;
    dst += ((MaxHeight - dh) / 2) * row + ((MaxWidth - dw) / 2) * 4;
    if (w == dw && h == dh) {
        for (size_t y = 0; y < h; ++y) memcpy(dst + y * row, base + y * stride, w * 4);
    } else {
        // Channel-independent scaling preserves BGRA order.
        vImage_Buffer src = { (void *)base, h, w, stride };
        vImage_Buffer target = { dst, dh, dw, row };
        if (vImageScale_ARGB8888(&src, &target, NULL, kvImageNoFlags) != kvImageNoError) return nil;
    }
    return packed;
}

// Own just the visible bytes, never the capture surface or its row padding.
@interface FullFrame : NSImage
@property(nonatomic, strong) NSData *bgra;
@end
@implementation FullFrame
@end

// A sample may complete just after the sender's timer. Give it one interval
// before repeating the last valid image. Never hold up the capture queue.
@interface PickerOutput : CaptureOutput
@property(nonatomic, strong) NSCondition *changed;
@property(atomic) unsigned published;
@property(nonatomic) BOOL hd;
@property(atomic) double copyTime;
@end

@implementation PickerOutput
- (NSImage *)imageForBuffer:(CVPixelBufferRef)buffer frame:(CIImage *)frame pixels:(CGRect)pixels {
    double start = uptime();
    if (self.hd && CVPixelBufferGetPixelFormatType(buffer) == kCVPixelFormatType_32BGRA &&
        CVPixelBufferLockBaseAddress(buffer, kCVPixelBufferLock_ReadOnly) == kCVReturnSuccess) {
        NSData *bytes = visibleBGRA(buffer, pixels);
        CVPixelBufferUnlockBaseAddress(buffer, kCVPixelBufferLock_ReadOnly);
        if (bytes) {
            FullFrame *image = [[FullFrame alloc] initWithSize:pixels.size];
            image.bgra = bytes;
            self.copyTime = self.copyTime + uptime() - start;
            return image;
        }
    }
    return [super imageForBuffer:buffer frame:frame pixels:pixels];
}

- (void)publish:(NSImage *)image {
    [super publish:image];
    if (image) self.published = self.published + 1; // single serial producer
    [self.changed lock];
    [self.changed signal];
    [self.changed unlock];
}

- (NSImage *)latestAfter:(NSImage *)previous interval:(double)interval {
    [self.changed lock];
    NSImage *image = [self currentAt:uptime()];
    if (previous && image == previous && !self.ended) {
        [self.changed waitUntilDate:[NSDate dateWithTimeIntervalSinceNow:interval]];
        image = [self currentAt:uptime()];
    }
    [self.changed unlock];
    return image;
}
@end

static int pick(void) {
    struct stat in, out;
    if (fstat(0, &in) || fstat(1, &out) || !S_ISFIFO(in.st_mode) || !S_ISFIFO(out.st_mode)) return 1;
    [NSApplication sharedApplication];
    if (!CGPreflightScreenCaptureAccess() && !CGRequestScreenCaptureAccess()) return 2;
    __block SCShareableContent *available = nil;
    dispatch_semaphore_t ready = dispatch_semaphore_create(0);
    [SCShareableContent getShareableContentExcludingDesktopWindows:YES onScreenWindowsOnly:YES
        completionHandler:^(SCShareableContent *content, NSError *error) {
            if (!error) available = content;
            dispatch_semaphore_signal(ready);
        }];
    if (dispatch_semaphore_wait(ready, dispatch_time(DISPATCH_TIME_NOW, 8 * NSEC_PER_SEC))) return 3;
    NSMutableArray<SCWindow *> *list = [NSMutableArray array];
    for (SCWindow *window in available.windows) {
        if (!window.owningApplication || window.windowLayer || !window.isOnScreen ||
            !window.title.length || [window.title lengthOfBytesUsingEncoding:NSUTF8StringEncoding] > 1024) continue;
        [list addObject:window];
        if (list.count == 128) break;
    }
    if (putchar((int)list.count) == EOF) return 4;
    for (SCWindow *item in list) {
        NSData *title = [item.title dataUsingEncoding:NSUTF8StringEncoding];
        uint16_t count = (uint16_t)title.length;
        if (!count || fwrite(&count, 2, 1, stdout) != 1 ||
            fwrite(title.bytes, 1, count, stdout) != count) return 5;
    }
    if (fflush(stdout)) return 6;
    int selection = getchar();
    if (selection == EOF) return 7;
    BOOL hd = (selection & 128) != 0;
    NSUInteger index = (NSUInteger)(selection & 127);
    size_t width = hd ? 1920 : 640, height = hd ? 1080 : 480;
    int fps = hd ? 30 : 15;
    if (index >= list.count) return 7;
    SCWindow *source = list[index];
    pid_t owner = source.owningApplication.processID;
    if (!CGPreflightScreenCaptureAccess() || !sourceExists(source.windowID, owner)) return 8;
    SCContentFilter *filter = [[SCContentFilter alloc] initWithDesktopIndependentWindow:source];
    SCStreamConfiguration *settings = [SCStreamConfiguration new];
    settings.width = width;
    settings.height = height;
    settings.minimumFrameInterval = CMTimeMake(1, fps);
    settings.queueDepth = 3;
    settings.pixelFormat = kCVPixelFormatType_32BGRA;
    settings.showsCursor = NO;
    settings.capturesAudio = NO;
    settings.ignoreShadowsSingleWindow = YES;
    settings.preservesAspectRatio = YES;
    if (hd) {
        settings.scalesToFit = YES;
        settings.colorSpaceName = kCGColorSpaceSRGB;
    }
    PickerOutput *sink = [[PickerOutput alloc] initWithRenderingContext:makeRenderingContext()];
    sink.changed = [NSCondition new];
    sink.hd = hd;
    SCStream *stream = [[SCStream alloc] initWithFilter:filter configuration:settings delegate:sink];
    dispatch_queue_t queue = dispatch_queue_create("app.linko.view", DISPATCH_QUEUE_SERIAL);
    if (![stream addStreamOutput:sink type:SCStreamOutputTypeScreen sampleHandlerQueue:queue error:NULL]) return 9;
    [stream startCaptureWithCompletionHandler:^(NSError *error) {
        if (error) [sink discard];
    }];
    NSMutableData *data = [NSMutableData dataWithLength:width * height * 4];
    CGColorSpaceRef color = CGColorSpaceCreateDeviceRGB();
    CGContextRef canvas = CGBitmapContextCreate(data.mutableBytes, width, height, 8, width*4, color,
        kCGImageAlphaPremultipliedFirst | kCGBitmapByteOrder32Little);
    CGColorSpaceRelease(color);
    if (!canvas) return 10;
    // Each image replaces the previous one. Clear first only when bars can remain.
    CGContextSetBlendMode(canvas, kCGBlendModeCopy);
    NSMutableData *packed = hd ? [NSMutableData dataWithLength:data.length] : nil;
    NSMutableData *scratch = hd ? [NSMutableData dataWithLength:
        compression_encode_scratch_buffer_size(COMPRESSION_LZ4)] : nil;
    NSImage *previous = nil;
    uint32_t length = (uint32_t)data.length;
    double deadline = uptime() + 8;
    double next = uptime();
    const BOOL measure = hd && getenv("LINKO_MOTION_COUNTS") != NULL;
    double report = 0, conversion = 0;
    unsigned fresh = 0, submitted = 0, direct = 0;
    NSData *raw = data;
    while (!sink.ended && uptime() < deadline && CGPreflightScreenCaptureAccess() &&
           sourceExists(source.windowID, owner)) {
        @autoreleasepool {
            // ScreenCaptureKit already paces HD at 30 Hz. Once an image exists,
            // latestAfter waits for its successor or the repeat deadline. A second
            // sleep here used to let newer samples replace the pending one.
            BOOL pacedBySample = hd && previous != nil;
            if (!pacedBySample) {
                double delay = next - uptime();
                if (delay > 0) [NSThread sleepForTimeInterval:delay];
                next = MAX(next + 1.0 / fps, uptime());
            }
            NSImage *image = hd ? [sink latestAfter:previous interval:1.0 / fps]
                                : [sink currentAt:uptime()];
            if (!image) {
                previous = nil;
                continue;
            }
            // Idle samples retain the same immutable image only while the source is valid.
            if (!hd || image != previous) {
                double started = measure ? uptime() : 0;
                if (hd && [image isKindOfClass:FullFrame.class]) {
                    raw = ((FullFrame *)image).bgra;
                    if (raw.length != data.length) break;
                    ++direct;
                } else {
                    CGImageRef pixels = [image CGImageForProposedRect:NULL context:nil hints:nil];
                    if (!pixels) break;
                    double w = CGImageGetWidth(pixels), h = CGImageGetHeight(pixels);
                    CGRect dest = CGRectMake(0, 0, width, height);
                    if (w * height != h * width) {
                        double scale = MIN(width / w, height / h);
                        dest = CGRectMake((width-w*scale)/2, (height-h*scale)/2, w*scale, h*scale);
                        CGContextClearRect(canvas, CGRectMake(0, 0, width, height));
                    }
                    CGContextDrawImage(canvas, dest, pixels);
                    raw = data;
                }
                if (measure) conversion += uptime() - started;
                if (hd) {
                    size_t n = compression_encode_buffer(packed.mutableBytes, data.length - 1,
                        raw.bytes, raw.length, scratch.mutableBytes, COMPRESSION_LZ4);
                    length = (uint32_t)(n ? n : data.length);
                    previous = image;
                    ++fresh;
                }
            }
            // Bound bursts when a callback follows a repeat immediately. Do the
            // image work first so that its cost fits inside the frame period.
            if (pacedBySample) {
                double remaining = next - uptime();
                if (remaining > 0) [NSThread sleepForTimeInterval:remaining];
                next = MAX(next + 1.0 / fps, uptime());
            }
            if (hd && ![sink currentAt:uptime()]) {
                previous = nil;
                continue;
            }
            if (sink.ended || !CGPreflightScreenCaptureAccess() ||
                !sourceExists(source.windowID, owner)) break;
            if (hd && fwrite(&length, sizeof(length), 1, stdout) != 1) break;
            const void *block = length == data.length ? raw.bytes : packed.bytes;
            if (fwrite(block, 1, length, stdout) != length || fflush(stdout)) break;
            ++submitted;
            if (measure && uptime() >= report) {
                fprintf(stderr, "Motion capture ms=%.0f published=%u fresh=%u submitted=%u direct=%u convertms=%.0f\n",
                        NSDate.date.timeIntervalSince1970 * 1000, sink.published, fresh, submitted,
                        direct, (conversion + sink.copyTime) * 1000);
                report = uptime() + 1;
            }
            deadline = uptime() + 2;
        }
    }
    [sink discard];
    [stream stopCaptureWithCompletionHandler:nil];
    CGContextRelease(canvas);
    return 0;
}

// Local fixture: saturated red outside the crop must never reach the output.
static int checkVisibleRows(void) {
    CVPixelBufferRef buffer = NULL;
    if (CVPixelBufferCreate(NULL, 80, 50, kCVPixelFormatType_32BGRA, NULL, &buffer)) return 13;
    if (CVPixelBufferLockBaseAddress(buffer, 0)) {
        CVPixelBufferRelease(buffer);
        return 14;
    }
    uint8_t *base = CVPixelBufferGetBaseAddress(buffer);
    size_t stride = CVPixelBufferGetBytesPerRow(buffer);
    for (size_t y = 0; y < 50; ++y) {
        uint8_t *line = base + y * stride;
        memset(line, 255, stride);
        for (size_t x = 0; x < 80; ++x) {
            BOOL inside = x >= 3 && x < 67 && y >= 5 && y < 37;
            line[x * 4] = inside ? 255 : 0;
            line[x * 4 + 1] = 0;
            line[x * 4 + 2] = inside ? 0 : 255;
        }
    }
    NSData *out = visibleBGRA(buffer, CGRectMake(3, 5, 64, 32));
    BOOL rejected = !visibleBGRA(buffer, CGRectMake(17, 5, 64, 32));
    CVPixelBufferUnlockBaseAddress(buffer, 0);
    CVPixelBufferRelease(buffer);
    if (!rejected || out.length != MaxWidth * MaxHeight * 4) return 15;
    const uint8_t *bytes = out.bytes;
    for (size_t y = 0; y < MaxHeight; ++y) {
        for (size_t x = 0; x < MaxWidth; ++x) {
            const uint8_t *p = bytes + (y * MaxWidth + x) * 4;
            BOOL bar = y < 60 || y >= 1020;
            if (p[2] || p[1] || (bar ? p[0] != 0 : p[0] < 254)) return 16;
        }
    }
    puts("Visible BGRA crop, padding and invalid bounds passed.");
    return 0;
}

int main(int argc, const char **argv) {
    if (argc == 2 && !strcmp(argv[1], "--check-visible-rows")) {
        @autoreleasepool { return checkVisibleRows(); }
    }
    if (argc == 2 && !strcmp(argv[1], "--preflight"))
        return CGPreflightScreenCaptureAccess() ? 0 : 12;
    @autoreleasepool { return pick(); }
}
