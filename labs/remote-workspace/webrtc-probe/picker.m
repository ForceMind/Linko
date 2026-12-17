// Reuse the same ScreenCaptureKit output checks as the local window preview.
#define main LinkoLocalPreviewMain
#import "../preview/macos.m"
#undef main
#include <sys/stat.h>
#include <stdio.h>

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
    NSUInteger index = (NSUInteger)getchar();
    if (index >= list.count) return 7;
    SCWindow *source = list[index];
    pid_t owner = source.owningApplication.processID;
    if (!CGPreflightScreenCaptureAccess() || !sourceExists(source.windowID, owner)) return 8;
    SCContentFilter *filter = [[SCContentFilter alloc] initWithDesktopIndependentWindow:source];
    SCStreamConfiguration *settings = [SCStreamConfiguration new];
    settings.width = 640;
    settings.height = 480;
    settings.minimumFrameInterval = CMTimeMake(1, 15);
    settings.queueDepth = 3;
    settings.pixelFormat = kCVPixelFormatType_32BGRA;
    settings.showsCursor = NO;
    settings.capturesAudio = NO;
    settings.ignoreShadowsSingleWindow = YES;
    settings.preservesAspectRatio = YES;
    CaptureOutput *sink = [[CaptureOutput alloc] initWithRenderingContext:makeRenderingContext()];
    SCStream *stream = [[SCStream alloc] initWithFilter:filter configuration:settings delegate:sink];
    dispatch_queue_t queue = dispatch_queue_create("app.linko.view", DISPATCH_QUEUE_SERIAL);
    if (![stream addStreamOutput:sink type:SCStreamOutputTypeScreen sampleHandlerQueue:queue error:NULL]) return 9;
    [stream startCaptureWithCompletionHandler:^(NSError *error) {
        if (error) [sink discard];
    }];
    NSMutableData *data = [NSMutableData dataWithLength:640 * 480 * 4];
    CGColorSpaceRef color = CGColorSpaceCreateDeviceRGB();
    CGContextRef canvas = CGBitmapContextCreate(data.mutableBytes, 640, 480, 8, 640*4, color,
        kCGImageAlphaPremultipliedFirst | kCGBitmapByteOrder32Little);
    CGColorSpaceRelease(color);
    if (!canvas) return 10;
    double deadline = uptime() + 8;
    while (!sink.ended && uptime() < deadline && CGPreflightScreenCaptureAccess() &&
           sourceExists(source.windowID, owner)) {
        @autoreleasepool {
            [NSThread sleepForTimeInterval:0.066];
            NSImage *image = [sink currentAt:uptime()];
            if (!image) continue;
            CGImageRef pixels = [image CGImageForProposedRect:NULL context:nil hints:nil];
            if (!pixels) break;
            double w = CGImageGetWidth(pixels), h = CGImageGetHeight(pixels);
            double scale = MIN(640 / w, 480 / h);
            CGContextClearRect(canvas, CGRectMake(0, 0, 640, 480));
            CGContextDrawImage(canvas, CGRectMake((640-w*scale)/2, (480-h*scale)/2, w*scale, h*scale), pixels);
            if (sink.ended || !sourceExists(source.windowID, owner) ||
                fwrite(data.bytes, 1, data.length, stdout) != data.length || fflush(stdout)) break;
            deadline = uptime() + 2;
        }
    }
    [sink discard];
    [stream stopCaptureWithCompletionHandler:nil];
    CGContextRelease(canvas);
    return 0;
}

int main(int argc, const char **argv) {
    if (argc == 2 && !strcmp(argv[1], "--preflight"))
        return CGPreflightScreenCaptureAccess() ? 0 : 12;
    @autoreleasepool { return pick(); }
}
