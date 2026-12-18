// Copy-only AppKit drags from prepared content or an independent file promise.
#import <AppKit/AppKit.h>
#import <CoreGraphics/CoreGraphics.h>

#include <atomic>
#include <chrono>
#include <cstddef>
#include <cstdint>
#include <thread>

using Clock = std::chrono::steady_clock;
using CanWritePromise = bool (*)(void*);
using WritePromise = bool (*)(void*, const char*, void*, CanWritePromise);
using DropContext = void (*)(void*);
using CheckContent = bool (*)(void*);
using CheckDeferredDrop = bool (*)(void*, uint8_t);
enum DeferredPhase : uint8_t {
    DeferredStart, DeferredHeld, DeferredReleased, DeferredAccepted, DeferredLive, DeferredStarted
};

@interface LinkoNativeCopySource
    : NSObject <NSDraggingSource, NSPasteboardItemDataProvider, NSFilePromiseProviderDelegate> {
@public
    std::atomic<int32_t> outcome;
    std::atomic<bool> allowed;
    std::atomic<bool> started;
    std::atomic<bool> promise_requested;
    std::atomic<int32_t> promise_outcome;
    std::atomic<int32_t> deferred_operation;
    std::atomic<bool> deferred_admission_attempted;
    Clock::time_point deadline;
    Clock::time_point delivery_deadline;
    std::chrono::milliseconds delivery_lifetime;
    CheckDeferredDrop check_deferred;
    NSString* text;
    NSData* png;
    NSString* file_url;
    NSString* promise_name;
    NSOperationQueue* promise_queue;
    void* promise_context;
    WritePromise write_promise;
    DropContext drop_promise;
    void* copy_context;
    CheckContent check_copy;
    DropContext drop_copy;
    std::atomic<bool> copy_read;
}
- (BOOL)offerAvailable;
- (void)writePromiseAtURL:(NSURL*)url
        completionHandler:(void (^)(NSError* error))completionHandler;
@end

// AppKit owns the native drag. Keep its source alive on the main thread until
// the terminal callback, even if the Rust UI releases its observation handle.
static LinkoNativeCopySource* active_drag = nil;

static bool can_write_promise(void* owner) {
    auto* source = (__bridge LinkoNativeCopySource*)owner;
    if (![source offerAvailable]) {
        return false;
    }
    const auto outcome = source->outcome.load(std::memory_order_acquire);
    if (!source->check_deferred) {
        return outcome <= 1;
    }
    return outcome == 1 && source->check_deferred(source->promise_context, DeferredLive)
        && [source offerAvailable];
}

// AppKit can request the promise before it reports the final drag operation.
// Join both events on the provider's worker queue, then wait briefly for the
// original primary-release receipt. The receiver's independent delivery guard
// remains valid after the input lease has ended.
static bool admit_deferred_promise(LinkoNativeCopySource* source) {
    if (!source->promise_requested.load(std::memory_order_acquire)
        || source->deferred_admission_attempted.exchange(true, std::memory_order_acq_rel)) {
        return false;
    }
    auto live = [&] {
        return [source offerAvailable]
            && source->check_deferred(source->promise_context, DeferredLive);
    };
    while (live() && source->deferred_operation.load(std::memory_order_acquire) == 0) {
        std::this_thread::sleep_for(std::chrono::milliseconds(5));
    }
    if (!live() || source->deferred_operation.load(std::memory_order_acquire) != 1) {
        return false;
    }
    const auto release_deadline = Clock::now() + std::chrono::milliseconds(350);
    while (live() && Clock::now() < release_deadline) {
        if (source->check_deferred(source->promise_context, DeferredReleased)) {
            if (!live() || !source->check_deferred(source->promise_context, DeferredAccepted)) {
                return false;
            }
            source->outcome.store(1, std::memory_order_release);
            return can_write_promise((__bridge void*)source);
        }
        std::this_thread::sleep_for(std::chrono::milliseconds(5));
    }
    return false;
}

static void record_deferred_operation(LinkoNativeCopySource* source, NSDragOperation operation) {
    // The main-thread AppKit terminal callback is the only publisher.
    if (source->deferred_operation.load(std::memory_order_acquire) != 0) {
        return;
    }
    const bool accepted = operation == NSDragOperationCopy && [source offerAvailable]
        && source->started.load(std::memory_order_acquire);
    const int32_t result = operation == NSDragOperationNone ? 2 : (accepted ? 1 : 3);
    if (accepted) {
        source->delivery_deadline = Clock::now() + source->delivery_lifetime;
    } else {
        source->allowed.store(false, std::memory_order_release);
        source->outcome.store(result, std::memory_order_release);
    }
    source->deferred_operation.store(result, std::memory_order_release);
}

@implementation LinkoNativeCopySource
- (instancetype)init {
    self = [super init];
    if (self) {
        outcome.store(0, std::memory_order_relaxed);
        allowed.store(false, std::memory_order_relaxed);
        started.store(false, std::memory_order_relaxed);
        promise_requested.store(false, std::memory_order_relaxed);
        promise_outcome.store(0, std::memory_order_relaxed);
        deferred_operation.store(0, std::memory_order_relaxed);
        deferred_admission_attempted.store(false, std::memory_order_relaxed);
        copy_read.store(false, std::memory_order_relaxed);
    }
    return self;
}

- (void)dealloc {
    if (promise_context) {
        drop_promise(promise_context);
    }
    if (copy_context) {
        drop_copy(copy_context);
    }
}

- (BOOL)offerAvailable {
    if (!allowed.load(std::memory_order_acquire)) {
        return NO;
    }
    if (check_deferred) {
        const auto operation = deferred_operation.load(std::memory_order_acquire);
        if (operation != 0) {
            return operation == 1 && Clock::now() < delivery_deadline;
        }
    }
    return Clock::now() < deadline;
}

- (void)pasteboard:(NSPasteboard*)pasteboard item:(NSPasteboardItem*)item
    provideDataForType:(NSPasteboardType)type {
    (void)pasteboard;
    if (![self offerAvailable]
        || (copy_context && ((started.load(std::memory_order_acquire)
                             && ([NSEvent pressedMouseButtons] & 1) != 0)
                            || !check_copy(copy_context) || ![self offerAvailable]))) {
        return;
    }
    BOOL provided = NO;
    if (text && [type isEqualToString:NSPasteboardTypeString]) {
        provided = [item setString:text forType:type];
    } else if (png && [type isEqualToString:NSPasteboardTypePNG]) {
        provided = [item setData:png forType:type];
    } else if (file_url && [type isEqualToString:NSPasteboardTypeFileURL]) {
        [item setString:file_url forType:type];
    }
    if (copy_context && provided) {
        copy_read.store(true, std::memory_order_release);
    }
}

- (NSDragOperation)draggingSession:(NSDraggingSession*)session
    sourceOperationMaskForDraggingContext:(NSDraggingContext)context {
    (void)session;
    (void)context;
    if (check_deferred && deferred_operation.load(std::memory_order_acquire) == 0
        && (!check_deferred(promise_context, DeferredLive)
            || (([NSEvent pressedMouseButtons] & 1) != 0
                && !check_deferred(promise_context, DeferredHeld)))) {
        allowed.store(false, std::memory_order_release);
    }
    return [self offerAvailable] ? NSDragOperationCopy : NSDragOperationNone;
}

- (void)draggingSession:(NSDraggingSession*)session willBeginAtPoint:(NSPoint)point {
    (void)session;
    (void)point;
    if (check_deferred && !check_deferred(promise_context, DeferredStarted)) {
        allowed.store(false, std::memory_order_release);
        return;
    }
    started.store(true, std::memory_order_release);
}

- (void)draggingSession:(NSDraggingSession*)session endedAtPoint:(NSPoint)point
        operation:(NSDragOperation)operation {
    (void)session;
    (void)point;
    const bool copy = operation == NSDragOperationCopy;
    if (check_deferred) {
        // Only the real AppKit COPY result starts the independent delivery
        // deadline. The file-promise request is also required before admission.
        // This callback never waits for the Rust worker or for file contents.
        record_deferred_operation(self, operation);
        if (active_drag == self) {
            active_drag = nil;
        }
        return;
    }
    const bool accepted = [self offerAvailable]
        && (!copy_context || copy_read.load(std::memory_order_acquire));
    if (copy_context) {
        allowed.store(false, std::memory_order_release);
    }
    const int32_t result = operation == NSDragOperationNone ? 2 : (copy && accepted ? 1 : 3);
    outcome.store(result, std::memory_order_release);
    if (active_drag == self) {
        active_drag = nil;
    }
}

- (NSString*)filePromiseProvider:(NSFilePromiseProvider*)provider fileNameForType:(NSString*)type {
    (void)provider;
    (void)type;
    return promise_name;
}

- (NSOperationQueue*)operationQueueForFilePromiseProvider:(NSFilePromiseProvider*)provider {
    (void)provider;
    return promise_queue;
}

- (void)filePromiseProvider:(NSFilePromiseProvider*)provider writePromiseToURL:(NSURL*)url
          completionHandler:(void (^)(NSError* error))completionHandler {
    (void)provider;
    if (promise_requested.exchange(true, std::memory_order_acq_rel)) {
        completionHandler([NSError errorWithDomain:NSCocoaErrorDomain code:NSFileWriteUnknownError
                                         userInfo:nil]);
        return;
    }
    if (check_deferred) {
        // A deferred target may request its promise before endedAtPoint.
        // Always return immediately and retain this source and the OS URL
        // until the one asynchronous write attempt calls completionHandler.
        [promise_queue addOperationWithBlock:^{
            if (!url.isFileURL || !admit_deferred_promise(self)) {
                allowed.store(false, std::memory_order_release);
                promise_outcome.store(3, std::memory_order_release);
                int32_t pending = 0;
                outcome.compare_exchange_strong(pending, 3, std::memory_order_acq_rel);
                completionHandler([NSError errorWithDomain:NSCocoaErrorDomain
                    code:NSFileWriteUnknownError userInfo:nil]);
                return;
            }
            [self writePromiseAtURL:url completionHandler:completionHandler];
        }];
        return;
    }
    [self writePromiseAtURL:url completionHandler:completionHandler];
}

- (void)writePromiseAtURL:(NSURL*)url
        completionHandler:(void (^)(NSError* error))completionHandler {
    void* owner = (__bridge void*)self;
    NSError* error = nil;
    __block bool copied = false;
    if (url.isFileURL && can_write_promise(owner)) {
        NSFileCoordinator* coordinator = [[NSFileCoordinator alloc] initWithFilePresenter:nil];
        [coordinator coordinateWritingItemAtURL:url options:0 error:&error
                                      byAccessor:^(NSURL* destination) {
            const char* path = destination.fileSystemRepresentation;
            if (path && can_write_promise(owner)) {
                copied = write_promise(promise_context, path, owner, can_write_promise);
            }
        }];
    }
    promise_outcome.store(copied && !error ? 1 : 3, std::memory_order_release);
    if (check_deferred) {
        allowed.store(false, std::memory_order_release);
    }
    if (!copied && !error) {
        error = [NSError errorWithDomain:NSCocoaErrorDomain code:NSFileWriteUnknownError
                                userInfo:nil];
    }
    completionHandler(error);
}
@end

static int32_t start_drag(id<NSPasteboardWriting> data, LinkoNativeCopySource* source,
                          void** owner, NSEvent* origin = nil) {
    if (!owner || !data || !source || ![NSThread isMainThread]) {
        return -1;
    }
    *owner = nullptr;
    if (active_drag) {
        return -2;
    }
    NSWindow* window = NSApp.keyWindow;
    NSView* view = window.contentView;
    NSEvent* event = origin ?: NSApp.currentEvent;
    if (!view || !event || event.window != window || event.type != NSEventTypeLeftMouseDown) {
        return -3;
    }
    if (source->check_deferred
        && (!origin || !event.CGEvent
            || CGEventGetIntegerValueField(event.CGEvent, kCGEventSourceUserData) != 0x50474c44
            || !source->check_deferred(source->promise_context, DeferredStart))) {
        return -3;
    }
    source->allowed.store(true, std::memory_order_release);
    NSDraggingItem* item = [[NSDraggingItem alloc] initWithPasteboardWriter:data];
    NSPoint point = [view convertPoint:event.locationInWindow fromView:nil];
    NSRect preview = NSMakeRect(point.x - 16, point.y - 16, 32, 32);
    [item setDraggingFrame:preview contents:[NSImage imageNamed:NSImageNameMultipleDocuments]];

    active_drag = source;
    NSDraggingSession* session = [view beginDraggingSessionWithItems:@[item] event:event source:source];
    if (!session) {
        source->allowed.store(false, std::memory_order_release);
        active_drag = nil;
        return -4;
    }
    *owner = (__bridge_retained void*)source;
    return 0;
}

extern "C" int32_t linko_macos_copy_drag_start(
    const uint8_t* path, size_t bytes, uint32_t millis, void** owner) {
    if (!path || bytes == 0 || bytes > 4096 || millis == 0 || millis > 60'000
        || ![NSThread isMainThread]) {
        return -1;
    }
    NSString* name = [[NSString alloc] initWithBytes:path length:bytes encoding:NSUTF8StringEncoding];
    if (!name.isAbsolutePath) {
        return -1;
    }
    NSURL* file = [NSURL fileURLWithPath:name isDirectory:NO];
    NSPasteboardItem* data = [NSPasteboardItem new];
    LinkoNativeCopySource* source = [LinkoNativeCopySource new];
    source->file_url = file.absoluteString;
    source->deadline = Clock::now() + std::chrono::milliseconds(millis);
    if (!source->file_url || ![data setDataProvider:source forTypes:@[NSPasteboardTypeFileURL]]) {
        return -1;
    }
    return start_drag(data, source, owner);
}

static NSString* promise_basename(const uint8_t* name, size_t bytes) {
    if (!name || !bytes || bytes > 200) return nil;
    for (size_t i = 0; i < bytes; ++i) {
        if (!name[i] || name[i] == '/' || name[i] == '\\' || name[i] == ':') return nil;
    }
    return [[NSString alloc] initWithBytes:name length:bytes encoding:NSUTF8StringEncoding];
}

extern "C" int32_t linko_macos_file_promise_start(
    const uint8_t* name, size_t bytes, uint32_t millis, void* context, WritePromise write,
    DropContext destroy, void** owner, void* origin) {
    if (!name || bytes == 0 || bytes > 200 || millis == 0 || millis > 60'000 || !context || !write
        || !destroy || ![NSThread isMainThread]) {
        if (context && destroy) {
            destroy(context);
        }
        return -1;
    }
    LinkoNativeCopySource* source = [LinkoNativeCopySource new];
    source->promise_context = context;
    source->write_promise = write;
    source->drop_promise = destroy;
    source->promise_name = promise_basename(name, bytes);
    if (!source->promise_name) {
        return -1;
    }
    source->deadline = Clock::now() + std::chrono::milliseconds(millis);
    source->promise_queue = [NSOperationQueue new];
    source->promise_queue.maxConcurrentOperationCount = 1;
    source->promise_queue.qualityOfService = NSQualityOfServiceUtility;
    NSFilePromiseProvider* data = [[NSFilePromiseProvider alloc] initWithFileType:@"public.data"
                                                                       delegate:source];
    // The provider keeps its delegate alive through the post-drop write request.
    data.userInfo = source;
    return start_drag(data, source, owner, (__bridge NSEvent*)origin);
}

extern "C" int32_t linko_macos_deferred_file_start(
    const uint8_t* name, size_t bytes,
    uint32_t gesture_millis, uint32_t delivery_millis, void* context, WritePromise write,
    CheckDeferredDrop check, DropContext destroy, void** owner, void* origin) {
    if (gesture_millis == 0 || gesture_millis > 60'000
        || delivery_millis == 0 || delivery_millis > 60'000 || !context || !write
        || !check || !origin || !destroy || ![NSThread isMainThread]) {
        if (context && destroy) {
            destroy(context);
        }
        return -1;
    }
    LinkoNativeCopySource* source = [LinkoNativeCopySource new];
    source->promise_context = context;
    source->write_promise = write;
    source->drop_promise = destroy;
    source->check_deferred = check;
    source->promise_name = promise_basename(name, bytes);
    if (!source->promise_name) return -1;
    source->deadline = Clock::now() + std::chrono::milliseconds(gesture_millis);
    source->delivery_lifetime = std::chrono::milliseconds(delivery_millis);
    source->promise_queue = [NSOperationQueue new];
    source->promise_queue.maxConcurrentOperationCount = 1;
    source->promise_queue.qualityOfService = NSQualityOfServiceUtility;
    NSFilePromiseProvider* data = [[NSFilePromiseProvider alloc] initWithFileType:@"public.data"
                                                                       delegate:source];
    data.userInfo = source;
    return start_drag(data, source, owner, (__bridge NSEvent*)origin);
}

extern "C" void* linko_macos_file_drag_press() {
    if (![NSThread isMainThread]) {
        return nullptr;
    }
    NSEvent* event = NSApp.currentEvent;
    if (!event || !event.window || event.window != NSApp.keyWindow
        || event.type != NSEventTypeLeftMouseDown || !event.CGEvent
        || CGEventGetIntegerValueField(event.CGEvent, kCGEventSourceUserData) != 0x50474c44) {
        return nullptr;
    }
    return (__bridge_retained void*)event;
}

extern "C" void linko_macos_file_drag_press_release(void* press) {
    (void)CFBridgingRelease(press);
}

extern "C" int32_t linko_macos_copy_drag_content(
    const uint8_t* content, size_t bytes, bool is_png, uint32_t millis, void** owner,
    void* origin, void* context, CheckContent check, DropContext destroy) {
    if (!content || bytes == 0 || bytes > (is_png ? 4 : 1) * 1024 * 1024
        || millis == 0 || millis > 60'000 || ![NSThread isMainThread]
        || (context && (!origin || !check || !destroy))) {
        if (context && destroy) {
            destroy(context);
        }
        return -1;
    }
    LinkoNativeCopySource* source = [LinkoNativeCopySource new];
    source->copy_context = context;
    source->check_copy = check;
    source->drop_copy = destroy;
    const auto type = is_png ? NSPasteboardTypePNG : NSPasteboardTypeString;
    if (is_png) {
        source->png = [NSData dataWithBytes:content length:bytes];
    } else {
        source->text = [[NSString alloc] initWithBytes:content length:bytes
                                              encoding:NSUTF8StringEncoding];
        if (!source->text) {
            return -1;
        }
    }

    source->deadline = Clock::now() + std::chrono::milliseconds(millis);
    NSPasteboardItem* item = [NSPasteboardItem new];
    if (![item setDataProvider:source forTypes:@[type]]) {
        return -1;
    }
    return start_drag(item, source, owner, (__bridge NSEvent*)origin);
}

extern "C" int32_t linko_macos_guarded_copy_regression() {
    @autoreleasepool {
        bool released = false;
        LinkoNativeCopySource* source = [LinkoNativeCopySource new];
        source->copy_context = &released;
        source->check_copy = [](void* context) { return *static_cast<bool*>(context); };
        source->drop_copy = [](void*) {};
        source->text = @"copy";
        source->deadline = Clock::now() + std::chrono::seconds(10);
        source->allowed.store(true);
        NSPasteboardItem* early = [NSPasteboardItem new];
        [source pasteboard:nil item:early provideDataForType:NSPasteboardTypeString];
        if ([early stringForType:NSPasteboardTypeString] || source->copy_read.load()) {
            return 1;
        }
        released = true;
        NSPasteboardItem* confirmed = [NSPasteboardItem new];
        [source pasteboard:nil item:confirmed provideDataForType:NSPasteboardTypeString];
        if (![[confirmed stringForType:NSPasteboardTypeString] isEqualToString:@"copy"]
            || !source->copy_read.load()) {
            return 2;
        }
        [source draggingSession:nil endedAtPoint:NSZeroPoint operation:NSDragOperationCopy];
        if (source->outcome.load() != 1) {
            return 3;
        }
        NSPasteboardItem* retired = [NSPasteboardItem new];
        [source pasteboard:nil item:retired provideDataForType:NSPasteboardTypeString];
        if ([retired stringForType:NSPasteboardTypeString]) {
            return 4;
        }
        source->allowed.store(true);
        source->deadline = Clock::now();
        [source pasteboard:nil item:retired provideDataForType:NSPasteboardTypeString];
        return [retired stringForType:NSPasteboardTypeString] ? 5 : 0;
    }
}

// Exercise the same admission functions as the AppKit callback without
// synthesizing input or writing any files in the test.
extern "C" int32_t linko_macos_deferred_copy_regression() {
    @autoreleasepool {
        struct Fixture {
            bool live = true;
            bool released = true;
            unsigned accepted = 0;
        };
        auto make_source = [](Fixture* fixture) {
            LinkoNativeCopySource* source = [LinkoNativeCopySource new];
            source->promise_context = fixture;
            source->drop_promise = [](void*) {};
            source->deadline = Clock::now() + std::chrono::seconds(10);
            source->delivery_lifetime = std::chrono::seconds(10);
            source->allowed.store(true, std::memory_order_release);
            source->started.store(true, std::memory_order_release);
            source->check_deferred = [](void* context, uint8_t phase) {
                auto* fixture = static_cast<Fixture*>(context);
                if (phase == DeferredReleased) {
                    return fixture->released;
                }
                if (phase == DeferredAccepted) {
                    ++fixture->accepted;
                }
                return fixture->live;
            };
            return source;
        };

        Fixture valid;
        LinkoNativeCopySource* source = make_source(&valid);
        const uint8_t name[] = {0xe6, 0x8a, 0xa5, 0xe5, 0x91, 0x8a, 0xf0, 0x9f, 0x98, 0x80,
                                '.', 't', 'a', 'r', '.', 'g', 'z'};
        source->promise_name = promise_basename(name, sizeof(name));
        NSFilePromiseProvider* namedProvider = [[NSFilePromiseProvider alloc]
            initWithFileType:@"public.data" delegate:source];
        if (![[source filePromiseProvider:namedProvider fileNameForType:@"public.data"]
                isEqualToString:@"\u62a5\u544a\U0001f600.tar.gz"]) return 10;
        const uint8_t path[] = {'.', '.', '/', 'x'};
        if (promise_basename(path, sizeof(path)) || promise_basename(name, 2)) return 11;
        if (can_write_promise((__bridge void*)source) || valid.accepted != 0) {
            return 1;
        }
        record_deferred_operation(source, NSDragOperationCopy);
        if (admit_deferred_promise(source) || can_write_promise((__bridge void*)source)
            || valid.accepted != 0) {
            return 2; // No destination requested a promise yet.
        }
        source->promise_requested.store(true, std::memory_order_release);
        if (!admit_deferred_promise(source) || valid.accepted != 1
            || !can_write_promise((__bridge void*)source)) {
            return 3;
        }
        if (admit_deferred_promise(source) || valid.accepted != 1) {
            return 4; // Even a duplicate admission attempt cannot repeat COPY.
        }
        valid.live = false;
        if (can_write_promise((__bridge void*)source)) {
            return 5;
        }

        Fixture cancelled;
        source = make_source(&cancelled);
        source->promise_requested.store(true, std::memory_order_release);
        record_deferred_operation(source, NSDragOperationNone);
        if (admit_deferred_promise(source) || cancelled.accepted != 0
            || can_write_promise((__bridge void*)source)) {
            return 6;
        }
        Fixture expired;
        source = make_source(&expired);
        source->delivery_lifetime = std::chrono::milliseconds(0);
        source->promise_requested.store(true, std::memory_order_release);
        record_deferred_operation(source, NSDragOperationCopy);
        if (admit_deferred_promise(source) || expired.accepted != 0) {
            return 7;
        }
        Fixture unreleased;
        source = make_source(&unreleased);
        unreleased.released = false;
        source->promise_requested.store(true, std::memory_order_release);
        record_deferred_operation(source, NSDragOperationCopy);
        if (admit_deferred_promise(source) || unreleased.accepted != 0) {
            return 8;
        }

        // The real provider callback must return promptly, even if it arrives
        // before the final AppKit operation. A second request fails immediately.
        Fixture asynchronous;
        source = make_source(&asynchronous);
        source->promise_queue = [NSOperationQueue new];
        source->promise_queue.maxConcurrentOperationCount = 1;
        NSFilePromiseProvider* provider = [[NSFilePromiseProvider alloc]
            initWithFileType:@"public.data" delegate:source];
        NSURL* destination = [NSURL fileURLWithPath:@"/tmp/linko-unused-promise-fixture"];
        std::atomic<unsigned> failures{0};
        auto* count = &failures;
        void (^on_completion)(NSError*) = ^(NSError* error) {
            if (error) {
                count->fetch_add(1, std::memory_order_acq_rel);
            }
        };
        [source filePromiseProvider:provider writePromiseToURL:destination
                  completionHandler:on_completion];
        [source filePromiseProvider:provider writePromiseToURL:destination
                  completionHandler:on_completion];
        record_deferred_operation(source, NSDragOperationNone);
        [source->promise_queue waitUntilAllOperationsAreFinished];
        if (failures.load(std::memory_order_acquire) != 2 || asynchronous.accepted != 0
            || source->promise_outcome.load(std::memory_order_acquire) != 3) {
            return 9;
        }
        return 0;
    }
}

extern "C" bool linko_macos_deferred_drop_accepted(void* owner) {
    auto* source = (__bridge LinkoNativeCopySource*)owner;
    return source && source->check_deferred && source->outcome.load(std::memory_order_acquire) == 1;
}

extern "C" int32_t linko_macos_copy_drag_outcome(void* owner) {
    if (!owner) {
        return -1;
    }
    auto* source = (__bridge LinkoNativeCopySource*)owner;
    const int32_t operation = source->outcome.load(std::memory_order_acquire);
    if (operation == 1 && source->promise_context) {
        const auto result = source->promise_outcome.load(std::memory_order_acquire);
        if (result || !source->check_deferred) {
            return result;
        }
    } else if (operation != 0 || !source->check_deferred) {
        return operation;
    }
    if (![source offerAvailable]
        || !source->check_deferred(source->promise_context, DeferredLive)) {
        return source->deferred_operation.load(std::memory_order_acquire) == 1 ? 3 : 2;
    }
    return 0;
}

extern "C" bool linko_macos_copy_drag_started(void* owner) {
    auto* source = (__bridge LinkoNativeCopySource*)owner;
    return source && source->started.load(std::memory_order_acquire);
}

extern "C" void linko_macos_copy_drag_cancel(void* owner) {
    if (owner) {
        auto* source = (__bridge LinkoNativeCopySource*)owner;
        source->allowed.store(false, std::memory_order_release);
    }
}

extern "C" void linko_macos_copy_drag_release(void* owner) {
    if (owner) {
        LinkoNativeCopySource* source = (__bridge_transfer LinkoNativeCopySource*)owner;
        source->allowed.store(false, std::memory_order_release);
    }
}
