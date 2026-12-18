// A local, copy-only OLE drag from prepared content.
#define NOMINMAX
#include <windows.h>
#include <ole2.h>
#include <shellapi.h>
#include <shlobj.h>
#include <shobjidl.h>
#include <wrl/client.h>

#include <atomic>
#include <cstdint>
#include <cstring>
#include <cwchar>
#include <initializer_list>
#include <new>

using Microsoft::WRL::ComPtr;

namespace {
bool expired(ULONGLONG deadline) {
    return deadline != 0 && GetTickCount64() >= deadline;
}
} // namespace

#include "windows_file_drop_stream.h"

namespace {
using CheckDrag = bool (*)(const void*, uint8_t);
using VerifiedSize = bool (*)(void*, uint64_t*);

// Created on a dedicated OLE STA, including the post-drop message pump.
// The borrowed input check ends with accept_copy. The remaining checks use
// only the separately revocable delivery ticket held by owner_.
class DeferredFile final {
public:
    DeferredFile(ULONGLONG gesture_deadline, uint32_t delivery_millis, void* owner,
                 CheckDrag check, VerifiedSize size, ReadDropFile read, ReleaseDropFile release)
        : gesture_deadline_(gesture_deadline), delivery_millis_(delivery_millis),
          owner_(owner), check_(check), size_(size), read_(read), release_(release) {}

    ULONG AddRef() { return static_cast<ULONG>(InterlockedIncrement(&refs_)); }
    ULONG Release() {
        const auto remaining = InterlockedDecrement(&refs_);
        if (remaining == 0) delete this;
        return static_cast<ULONG>(remaining);
    }

    bool offering() const {
        return owner_ && !expired(accepted_ ? delivery_deadline_ : gesture_deadline_);
    }

    bool starting() const { return offering() && check_(owner_, 0); }

    HRESULT query_continue(BOOL escape, DWORD keys) {
        const bool held = (keys & MK_LBUTTON) != 0;
        if (!offering() || escape || accepted_ || released_) {
            finish(false);
            return DRAGDROP_S_CANCEL;
        }
        if (held) {
            if (!check_(owner_, 1)) {
                finish(false);
                return DRAGDROP_S_CANCEL;
            }
            if (!dragging_) {
                if (!check_(owner_, 5)) {
                    finish(false);
                    return DRAGDROP_S_CANCEL;
                }
                dragging_ = true;
            }
            return S_OK;
        }
        if (!dragging_) {
            finish(false);
            return DRAGDROP_S_CANCEL;
        }
        // SendInput can deliver the original Up before the input worker's
        // release receipt reaches the GUI. Only this dedicated STA waits
        // briefly for that receipt; the ticket and gesture must remain live.
        const auto receipt_deadline = GetTickCount64() + 350;
        while (!check_(owner_, 2)) {
            if (!offering() || !check_(owner_, 4) || expired(receipt_deadline)) {
                finish(false);
                return DRAGDROP_S_CANCEL;
            }
            Sleep(1);
        }
        if (!offering() || !check_(owner_, 4)) {
            finish(false);
            return DRAGDROP_S_CANCEL;
        }
        released_ = true;
        return DRAGDROP_S_DROP;
    }

    HRESULT set_async_mode(BOOL enabled) {
        if (!offering() || started_ || released_) return E_UNEXPECTED;
        async_ = enabled != FALSE;
        return S_OK;
    }

    BOOL async_mode() const { return async_ ? TRUE : FALSE; }
    BOOL in_operation() const { return owner_ && started_ ? TRUE : FALSE; }

    HRESULT start_operation() {
        if (!offering() || !async_ || !released_ || started_ || accepted_) {
            return E_UNEXPECTED;
        }
        started_ = true;
        return S_OK;
    }

    bool accept_copy(HRESULT result, DWORD effect) {
        if (!offering() || result != DRAGDROP_S_DROP || effect != DROPEFFECT_COPY ||
            !released_ || !started_ || accepted_) {
            finish(false);
            return false;
        }
        delivery_deadline_ = GetTickCount64() + delivery_millis_;
        accepted_ = true;
        if (!check_(owner_, 3)) {
            finish(false);
            return false;
        }
        return true;
    }

    bool delivery_live() const {
        return accepted_ && offering() && check_(owner_, 4);
    }

    HRESULT content(STGMEDIUM* medium) {
        // A synchronous target cannot make the source wait inside Drop.
        // Only an asynchronous operation retained after DoDragDrop can ask
        // for the verified file. This callback runs on the dedicated STA.
        if (!delivery_live() || stream_requested_) return STG_E_ACCESSDENIED;
        stream_requested_ = true;
        uint64_t bytes = 0;
        if (!size_(owner_, &bytes) || !delivery_live()) {
            finish(false);
            return STG_E_ACCESSDENIED;
        }
        file_.Attach(new (std::nothrow) VirtualFile(
            bytes, delivery_deadline_, this, read_piece, [](void*) {}));
        if (!file_) {
            finish(false);
            return E_OUTOFMEMORY;
        }
        file_->admit_drop();
        ComPtr<IStream> stream;
        stream.Attach(new (std::nothrow) VerifiedFileStream(file_.Get()));
        if (!stream || !file_->open_stream()) {
            finish(false);
            return E_FAIL;
        }
        *medium = {};
        medium->tymed = TYMED_ISTREAM;
        medium->pstm = stream.Detach();
        return S_OK;
    }

    HRESULT end_operation(HRESULT result, DWORD effect) {
        if (!owner_ || !started_) return E_UNEXPECTED;
        const bool success = delivery_live() && result == S_OK && effect == DROPEFFECT_COPY;
        finish(success);
        return outcome_ == 1 ? S_OK : E_FAIL;
    }

    void finish(bool success) {
        if (!owner_) return;
        const bool fully_read = file_ && file_->close();
        outcome_ = success && fully_read ? 1 : 2;
        release_(std::exchange(owner_, nullptr));
    }

    int32_t outcome() const { return outcome_; }

private:
    ~DeferredFile() { finish(false); }

    static bool read_piece(void* context, uint64_t offset, uint8_t* output, size_t count) {
        auto* self = static_cast<DeferredFile*>(context);
        return self->delivery_live() && self->read_(self->owner_, offset, output, count) &&
               self->delivery_live();
    }

    volatile LONG refs_ = 1;
    const ULONGLONG gesture_deadline_;
    const uint32_t delivery_millis_;
    ULONGLONG delivery_deadline_ = 0;
    void* owner_;
    const CheckDrag check_;
    const VerifiedSize size_;
    const ReadDropFile read_;
    const ReleaseDropFile release_;
    ComPtr<VirtualFile> file_;
    bool async_ = true;
    bool dragging_ = false;
    bool released_ = false;
    bool started_ = false;
    bool accepted_ = false;
    bool stream_requested_ = false;
    int32_t outcome_ = 0;
};

class DataObject final : public IDataObject, public IDataObjectAsyncCapability {
public:
    DataObject(HGLOBAL data, CLIPFORMAT format, ULONGLONG deadline,
               VirtualFile* file = nullptr, CLIPFORMAT stream_format = 0,
               const void* control = nullptr, CheckDrag check = nullptr,
               DeferredFile* deferred = nullptr)
        : data_(data), format_(format), deadline_(deadline), file_(file),
          stream_format_(stream_format), access_(check ? Access::Held : Access::Local),
          control_(control), check_(check), deferred_(deferred) {}

    void admit_content() {
        auto expected = Access::Held;
        access_.compare_exchange_strong(expected, Access::Admitted);
    }

    bool close_content() {
        const auto previous = access_.exchange(Access::Closed);
        return previous == Access::Local || previous == Access::Read;
    }

    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID id, void** result) override {
        if (!result) {
            return E_POINTER;
        }
        *result = nullptr;
        if (id == __uuidof(IDataObjectAsyncCapability) && deferred_) {
            *result = static_cast<IDataObjectAsyncCapability*>(this);
        } else if (id == __uuidof(IUnknown) || id == __uuidof(IDataObject)) {
            *result = static_cast<IDataObject*>(this);
        } else {
            return E_NOINTERFACE;
        }
        AddRef();
        return S_OK;
    }

    ULONG STDMETHODCALLTYPE AddRef() override {
        return static_cast<ULONG>(InterlockedIncrement(&refs_));
    }

    ULONG STDMETHODCALLTYPE Release() override {
        const auto remaining = InterlockedDecrement(&refs_);
        if (remaining == 0) {
            delete this;
        }
        return static_cast<ULONG>(remaining);
    }

    HRESULT STDMETHODCALLTYPE GetData(FORMATETC* request, STGMEDIUM* medium) override {
        if (!medium) {
            return E_POINTER;
        }
        const auto result = QueryGetData(request);
        if (FAILED(result)) {
            return result;
        }
        if (stream_request(request)) {
            if (deferred_) {
                return deferred_->content(medium);
            }
            ComPtr<IStream> stream;
            stream.Attach(new (std::nothrow) VerifiedFileStream(file_.Get()));
            if (!stream) {
                return E_OUTOFMEMORY;
            }
            if (!file_->open_stream()) {
                return STG_E_ACCESSDENIED;
            }
            *medium = {};
            medium->tymed = TYMED_ISTREAM;
            medium->pstm = stream.Detach();
            return S_OK;
        }
        auto access = access_.load();
        // The target can defer GetData until after QueryContinueDrag. Never
        // call the borrowed Rust guard off the OLE owner thread or after close.
        if ((access == Access::Admitted || access == Access::Read) &&
            (GetCurrentThreadId() != owner_thread_ || !check_(control_, 2))) {
            return STG_E_ACCESSDENIED;
        }
        if (access == Access::Admitted && access_.compare_exchange_strong(access, Access::Read)) {
            access = Access::Read;
        }
        if (access != Access::Local && access != Access::Read) {
            return STG_E_ACCESSDENIED;
        }
        // The medium keeps this owner alive rather than transferring or copying
        // the same global handle. ReleaseStgMedium releases that owner.
        medium->tymed = TYMED_HGLOBAL;
        medium->hGlobal = data_;
        medium->pUnkForRelease = static_cast<IDataObject*>(this);
        AddRef();
        return S_OK;
    }

    HRESULT STDMETHODCALLTYPE QueryGetData(FORMATETC* request) override {
        if (!request) {
            return E_POINTER;
        }
        const bool stream = stream_request(request);
        if ((!deferred_ && expired(deadline_)) || (deferred_ && !deferred_->offering()) ||
            access_.load() == Access::Closed || (file_ && !file_->offering()) ||
            (!stream && request->cfFormat != format_)) {
            return DV_E_FORMATETC;
        }
        if (request->dwAspect != DVASPECT_CONTENT) {
            return DV_E_DVASPECT;
        }
        if (request->lindex != (stream ? 0 : -1)) {
            return DV_E_LINDEX;
        }
        return (request->tymed & (stream ? TYMED_ISTREAM : TYMED_HGLOBAL)) ? S_OK : DV_E_TYMED;
    }

    HRESULT STDMETHODCALLTYPE EnumFormatEtc(DWORD direction, IEnumFORMATETC** result) override {
        if (!result) {
            return E_POINTER;
        }
        *result = nullptr;
        if (direction != DATADIR_GET) {
            return E_NOTIMPL;
        }
        FORMATETC formats[] = {
            {format_, nullptr, DVASPECT_CONTENT, -1, TYMED_HGLOBAL},
            {stream_format_, nullptr, DVASPECT_CONTENT, 0, TYMED_ISTREAM},
        };
        return SHCreateStdEnumFmtEtc(file_ || deferred_ ? 2 : 1, formats, result);
    }

    HRESULT STDMETHODCALLTYPE GetDataHere(FORMATETC*, STGMEDIUM*) override { return E_NOTIMPL; }
    HRESULT STDMETHODCALLTYPE GetCanonicalFormatEtc(FORMATETC*, FORMATETC* result) override {
        if (!result) {
            return E_POINTER;
        }
        result->ptd = nullptr;
        return E_NOTIMPL;
    }
    HRESULT STDMETHODCALLTYPE SetData(FORMATETC*, STGMEDIUM*, BOOL) override { return E_NOTIMPL; }
    HRESULT STDMETHODCALLTYPE DAdvise(FORMATETC*, DWORD, IAdviseSink*, DWORD*) override {
        return OLE_E_ADVISENOTSUPPORTED;
    }
    HRESULT STDMETHODCALLTYPE DUnadvise(DWORD) override { return OLE_E_ADVISENOTSUPPORTED; }
    HRESULT STDMETHODCALLTYPE EnumDAdvise(IEnumSTATDATA**) override { return OLE_E_ADVISENOTSUPPORTED; }

    HRESULT STDMETHODCALLTYPE SetAsyncMode(BOOL enabled) override {
        return deferred_ ? deferred_->set_async_mode(enabled) : E_NOINTERFACE;
    }
    HRESULT STDMETHODCALLTYPE GetAsyncMode(BOOL* enabled) override {
        if (!enabled) return E_POINTER;
        *enabled = deferred_ ? deferred_->async_mode() : FALSE;
        return deferred_ ? S_OK : E_NOINTERFACE;
    }
    HRESULT STDMETHODCALLTYPE StartOperation(IBindCtx*) override {
        return deferred_ ? deferred_->start_operation() : E_NOINTERFACE;
    }
    HRESULT STDMETHODCALLTYPE InOperation(BOOL* active) override {
        if (!active) return E_POINTER;
        *active = deferred_ ? deferred_->in_operation() : FALSE;
        return deferred_ ? S_OK : E_NOINTERFACE;
    }
    HRESULT STDMETHODCALLTYPE EndOperation(HRESULT result, IBindCtx*, DWORD effect) override {
        return deferred_ ? deferred_->end_operation(result, effect) : E_NOINTERFACE;
    }

private:
    enum class Access { Local, Held, Admitted, Read, Closed };

    ~DataObject() { GlobalFree(data_); }
    bool stream_request(const FORMATETC* request) const {
        return (file_ || deferred_) && request->cfFormat == stream_format_;
    }
    volatile LONG refs_ = 1;
    HGLOBAL data_;
    CLIPFORMAT format_;
    ULONGLONG deadline_;
    ComPtr<VirtualFile> file_;
    CLIPFORMAT stream_format_;
    std::atomic<Access> access_;
    const DWORD owner_thread_ = GetCurrentThreadId();
    const void* const control_;
    const CheckDrag check_;
    ComPtr<DeferredFile> deferred_;
};

class DropSource final : public IDropSource {
public:
    explicit DropSource(ULONGLONG deadline, VirtualFile* file = nullptr,
                        const void* control = nullptr, CheckDrag check = nullptr,
                        DataObject* content = nullptr, DeferredFile* deferred = nullptr)
        : deadline_(deadline), file_(file), control_(control), check_(check), content_(content),
          deferred_(deferred) {}

    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID id, void** result) override {
        if (!result) {
            return E_POINTER;
        }
        *result = nullptr;
        if (id != __uuidof(IUnknown) && id != __uuidof(IDropSource)) {
            return E_NOINTERFACE;
        }
        *result = static_cast<IDropSource*>(this);
        AddRef();
        return S_OK;
    }

    ULONG STDMETHODCALLTYPE AddRef() override {
        return static_cast<ULONG>(InterlockedIncrement(&refs_));
    }

    ULONG STDMETHODCALLTYPE Release() override {
        const auto remaining = InterlockedDecrement(&refs_);
        if (remaining == 0) {
            delete this;
        }
        return static_cast<ULONG>(remaining);
    }

    HRESULT STDMETHODCALLTYPE QueryContinueDrag(BOOL escape, DWORD keys) override {
        if (deferred_) return deferred_->query_continue(escape, keys);
        const bool held = (keys & MK_LBUTTON) != 0;
        if (escape || expired(deadline_) || (check_ && !check_(control_, held ? 1 : 2))) {
            if (file_) {
                file_->close();
            }
            if (content_) {
                content_->close_content();
            }
            return DRAGDROP_S_CANCEL;
        }
        if (held) {
            return S_OK;
        }
        if (file_) {
            file_->admit_drop();
        }
        if (content_) {
            content_->admit_content();
        }
        return DRAGDROP_S_DROP;
    }

    HRESULT STDMETHODCALLTYPE GiveFeedback(DWORD) override {
        return DRAGDROP_S_USEDEFAULTCURSORS;
    }

private:
    volatile LONG refs_ = 1;
    ULONGLONG deadline_;
    ComPtr<VirtualFile> file_;
    const void* control_;
    CheckDrag check_;
    ComPtr<DataObject> content_;
    ComPtr<DeferredFile> deferred_;
};

struct OleScope {
    HRESULT result = OleInitialize(nullptr);
    ~OleScope() {
        if (SUCCEEDED(result)) {
            OleUninitialize();
        }
    }
};
// Takes ownership of allocation, including on cancellation or initialization failure.
int32_t start_drag(HGLOBAL allocation, CLIPFORMAT format, ULONGLONG deadline,
                   VirtualFile* file = nullptr, CLIPFORMAT stream_format = 0,
                   const void* control = nullptr, CheckDrag check = nullptr) {
    if (expired(deadline) || !(GetAsyncKeyState(VK_LBUTTON) & 0x8000)) {
        GlobalFree(allocation);
        return 0;
    }
    OleScope ole;
    if (FAILED(ole.result)) {
        GlobalFree(allocation);
        return ole.result;
    }
    const bool guarded_content = check && !file;
    ComPtr<DataObject> data;
    data.Attach(new (std::nothrow) DataObject(
        allocation, format, deadline, file, stream_format, control, guarded_content ? check : nullptr));
    if (!data) {
        GlobalFree(allocation);
        return E_OUTOFMEMORY;
    }
    ComPtr<IDropSource> source;
    source.Attach(new (std::nothrow) DropSource(
        deadline, file, control, check, guarded_content ? data.Get() : nullptr));
    if (!source) {
        return E_OUTOFMEMORY;
    }

    if (check && !check(control, 0)) {
        return 0;
    }
    DWORD effect = DROPEFFECT_NONE;
    const auto result = DoDragDrop(data.Get(), source.Get(), DROPEFFECT_COPY, &effect);
    const bool file_verified = !file || file->close();
    const bool content_verified = !guarded_content || data->close_content();
    if (result == DRAGDROP_S_CANCEL) {
        return 0;
    }
    if (result == DRAGDROP_S_DROP && effect == DROPEFFECT_COPY && file_verified && content_verified
        && !expired(deadline)) {
        return 1;
    }
    return FAILED(result) ? result : 2;
}

int32_t start_content_drag(
    const void* content, size_t bytes, size_t padding, CLIPFORMAT format, uint32_t millis,
    const void* control, CheckDrag check) {
    if (!content || !format || bytes == 0 || millis == 0 || millis > 60'000) {
        return E_INVALIDARG;
    }
    const auto deadline = GetTickCount64() + millis;
    HGLOBAL allocation = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, bytes + padding);
    if (!allocation) {
        return E_OUTOFMEMORY;
    }
    void* data = GlobalLock(allocation);
    if (!data) {
        GlobalFree(allocation);
        return E_OUTOFMEMORY;
    }
    std::memcpy(data, content, bytes);
    GlobalUnlock(allocation);
    return start_drag(allocation, format, deadline, nullptr, 0, control, check);
}

HGLOBAL file_descriptor(const uint16_t* name, size_t units, uint64_t bytes, bool size_known = true) {
    if (!name || !units || units >= MAX_PATH) return nullptr;
    for (size_t i = 0; i < units; ++i) {
        if (!name[i] || name[i] == '/' || name[i] == '\\' || name[i] == ':') return nullptr;
    }
    HGLOBAL allocation = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, sizeof(FILEGROUPDESCRIPTORW));
    if (!allocation) {
        return nullptr;
    }
    auto* group = static_cast<FILEGROUPDESCRIPTORW*>(GlobalLock(allocation));
    if (!group) {
        GlobalFree(allocation);
        return nullptr;
    }
    group->cItems = 1;
    auto& descriptor = group->fgd[0];
    descriptor.dwFlags = FD_ATTRIBUTES | FD_UNICODE | (size_known ? FD_FILESIZE : 0);
    descriptor.dwFileAttributes = FILE_ATTRIBUTE_NORMAL;
    descriptor.nFileSizeHigh = static_cast<DWORD>(bytes >> 32);
    descriptor.nFileSizeLow = static_cast<DWORD>(bytes);
    std::memcpy(descriptor.cFileName, name, units * sizeof(uint16_t));
    GlobalUnlock(allocation);
    return allocation;
}
} // namespace

extern "C" int32_t linko_windows_deferred_file_drag(
    uint32_t gesture_millis, uint32_t delivery_millis, void* owner, CheckDrag check,
    VerifiedSize size, ReadDropFile read, ReleaseDropFile release) {
    if (!gesture_millis || gesture_millis > 60'000 || !delivery_millis ||
        delivery_millis > 60'000 || !owner || !check || !size || !read || !release) {
        if (owner && release) release(owner);
        return E_INVALIDARG;
    }
    const auto deadline = GetTickCount64() + gesture_millis;
    OleScope ole;
    if (FAILED(ole.result)) {
        release(owner);
        return ole.result;
    }
    ComPtr<DeferredFile> deferred;
    deferred.Attach(new (std::nothrow) DeferredFile(
        deadline, delivery_millis, owner, check, size, read, release));
    if (!deferred) {
        release(owner);
        return E_OUTOFMEMORY;
    }
    const auto descriptor_format = static_cast<CLIPFORMAT>(RegisterClipboardFormatW(L"FileGroupDescriptorW"));
    const auto stream_format = static_cast<CLIPFORMAT>(RegisterClipboardFormatW(L"FileContents"));
    // The original file name and size are unknown until the source releases
    // its own drag. The descriptor advertises only a single virtual file.
    const uint16_t name[] = {'L', 'i', 'n', 'k', 'o', '.', 'f', 'i', 'l', 'e'};
    HGLOBAL descriptor = file_descriptor(name, sizeof(name) / sizeof(name[0]), 0, false);
    if (!descriptor || !descriptor_format || !stream_format) {
        if (descriptor) GlobalFree(descriptor);
        return E_FAIL;
    }
    ComPtr<IDataObject> data;
    data.Attach(new (std::nothrow) DataObject(descriptor, descriptor_format, deadline,
        nullptr, stream_format, nullptr, nullptr, deferred.Get()));
    if (!data) {
        GlobalFree(descriptor);
        return E_OUTOFMEMORY;
    }
    ComPtr<IDropSource> source;
    source.Attach(new (std::nothrow) DropSource(
        deadline, nullptr, nullptr, nullptr, nullptr, deferred.Get()));
    if (!source) return E_OUTOFMEMORY;
    if (!(GetAsyncKeyState(VK_LBUTTON) & 0x8000) || !deferred->starting()) return 0;

    DWORD effect = DROPEFFECT_NONE;
    const HRESULT result = DoDragDrop(data.Get(), source.Get(), DROPEFFECT_COPY, &effect);
    if (!deferred->accept_copy(result, effect)) {
        return result == DRAGDROP_S_CANCEL ? 0 : FAILED(result) ? result : 2;
    }
    // Keep this STA alive while the asynchronous target calls GetData,
    // reads its stream and calls EndOperation. The input lease and the GUI
    // thread have already recovered by the time the file is authorized.
    while (deferred->delivery_live() && !deferred->outcome()) {
        const DWORD wait = MsgWaitForMultipleObjectsEx(
            0, nullptr, 20, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
        if (wait == WAIT_FAILED) break;
        MSG message;
        bool quit = false;
        while (deferred->delivery_live() && PeekMessageW(&message, nullptr, 0, 0, PM_REMOVE)) {
            if (message.message == WM_QUIT) {
                quit = true;
                break;
            }
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        if (quit) break;
    }
    deferred->finish(false);
    return deferred->outcome();
}

extern "C" int32_t linko_windows_verified_file_drag(
    const uint16_t* name, size_t units, uint64_t bytes, uint32_t millis, void* owner,
    ReadDropFile read, ReleaseDropFile release, const void* control, CheckDrag check) {
    if (!name || units == 0 || units >= MAX_PATH || millis == 0 || millis > 60'000 || !owner
        || !read || !release) {
        if (owner && release) {
            release(owner);
        }
        return E_INVALIDARG;
    }
    const auto deadline = GetTickCount64() + millis;
    ComPtr<VirtualFile> file;
    file.Attach(new (std::nothrow) VirtualFile(bytes, deadline, owner, read, release));
    if (!file) {
        release(owner);
        return E_OUTOFMEMORY;
    }
    const auto descriptor_format = static_cast<CLIPFORMAT>(RegisterClipboardFormatW(L"FileGroupDescriptorW"));
    const auto stream_format = static_cast<CLIPFORMAT>(RegisterClipboardFormatW(L"FileContents"));
    if (!descriptor_format || !stream_format) {
        return E_FAIL;
    }
    HGLOBAL allocation = file_descriptor(name, units, bytes);
    return allocation ? start_drag(allocation, descriptor_format, deadline, file.Get(), stream_format, control, check)
                      : E_OUTOFMEMORY;
}

// Exercise the actual COM objects in CI without a native drag or input capture.
extern "C" int32_t linko_windows_file_stream_regression() {
    OleScope ole;
    if (FAILED(ole.result)) {
        return 1;
    }
    struct Fixture {
        unsigned reads = 0;
        unsigned closes = 0;
    } fixture;
    const auto read = [](void* context, uint64_t offset, uint8_t* output, size_t count) {
        ++static_cast<Fixture*>(context)->reads;
        constexpr uint8_t bytes[] = {14, 38, 92};
        if (offset > sizeof(bytes) || count > sizeof(bytes) - offset) {
            return false;
        }
        std::memcpy(output, bytes + offset, count);
        return true;
    };
    const auto release = [](void* context) { ++static_cast<Fixture*>(context)->closes; };
    const auto deadline = GetTickCount64() + 10'000;
    ComPtr<VirtualFile> file;
    file.Attach(new (std::nothrow) VirtualFile(3, deadline, &fixture, read, release));
    if (!file) {
        return 2;
    }
    const uint16_t name[] = {'o', 'n', 'e'};
    const auto descriptor_format = static_cast<CLIPFORMAT>(RegisterClipboardFormatW(L"FileGroupDescriptorW"));
    const auto stream_format = static_cast<CLIPFORMAT>(RegisterClipboardFormatW(L"FileContents"));
    HGLOBAL descriptor = file_descriptor(name, 3, file->size);
    if (!descriptor) {
        return 3;
    }
    ComPtr<IDataObject> data;
    data.Attach(new (std::nothrow) DataObject(descriptor, descriptor_format, deadline, file.Get(),
                                             stream_format));
    if (!data) {
        GlobalFree(descriptor);
        return 4;
    }
    bool released = false;
    const auto check = [](const void* control, uint8_t phase) {
        return phase != 2 || *static_cast<const bool*>(control);
    };
    ComPtr<IDropSource> source;
    source.Attach(new (std::nothrow) DropSource(deadline, file.Get(), &released, check));
    if (!source) {
        return 5;
    }
    // A recovery Up cancels and closes the file without granting its stream.
    ComPtr<IDropSource> unconfirmed;
    unconfirmed.Attach(new (std::nothrow) DropSource(deadline, nullptr, &released, check));
    if (!unconfirmed || unconfirmed->QueryContinueDrag(FALSE, 0) != DRAGDROP_S_CANCEL) {
        return 13;
    }
    FORMATETC metadata{descriptor_format, nullptr, DVASPECT_CONTENT, -1, TYMED_HGLOBAL};
    STGMEDIUM medium{};
    if (FAILED(data->GetData(&metadata, &medium))) {
        return 6;
    }
    auto* group = static_cast<FILEGROUPDESCRIPTORW*>(GlobalLock(medium.hGlobal));
    const bool described = group && group->cItems == 1 && group->fgd[0].nFileSizeLow == 3
                           && group->fgd[0].cFileName[3] == 0;
    if (group) {
        GlobalUnlock(medium.hGlobal);
    }
    ReleaseStgMedium(&medium);
    FORMATETC content{stream_format, nullptr, DVASPECT_CONTENT, -1, TYMED_ISTREAM};
    if (!described || data->QueryGetData(&content) != DV_E_LINDEX) {
        return 7;
    }
    content.lindex = 0;
    if (source->QueryContinueDrag(FALSE, MK_LBUTTON) != S_OK ||
        data->QueryGetData(&content) != S_OK ||
        data->GetData(&content, &medium) != STG_E_ACCESSDENIED || fixture.reads != 0) {
        return 8;
    }
    released = true;
    if (source->QueryContinueDrag(FALSE, 0) != DRAGDROP_S_DROP ||
        FAILED(data->GetData(&content, &medium))) {
        return 9;
    }
    ComPtr<IStream> stream;
    stream.Attach(medium.pstm);
    uint8_t output[4]{};
    ULONG copied = 0;
    if (stream->Read(output, sizeof(output), &copied) != S_FALSE || copied != 3 ||
        output[0] != 14 || output[1] != 38 || output[2] != 92 || fixture.reads != 1) {
        return 10;
    }
    LARGE_INTEGER offset{};
    ComPtr<IStream> duplicate;
    ComPtr<IStream> target;
    ULARGE_INTEGER remainder{};
    remainder.QuadPart = std::numeric_limits<uint64_t>::max();
    ULARGE_INTEGER read_count{}, write_count{};
    if (FAILED(stream->Seek(offset, STREAM_SEEK_SET, nullptr)) ||
        FAILED(stream->Clone(duplicate.GetAddressOf())) ||
        FAILED(CreateStreamOnHGlobal(nullptr, TRUE, target.GetAddressOf())) ||
        duplicate->CopyTo(target.Get(), remainder, &read_count, &write_count) != S_OK ||
        read_count.QuadPart != 3 || write_count.QuadPart != 3 || fixture.reads != 2) {
        return 11;
    }
    if (!file->close() || fixture.closes != 1 || FAILED(stream->Seek(offset, STREAM_SEEK_SET, nullptr)) ||
        stream->Read(output, 1, &copied) != STG_E_ACCESSDENIED || copied != 0 || fixture.reads != 2 ||
        SUCCEEDED(data->GetData(&content, &medium)) || SUCCEEDED(data->GetData(&metadata, &medium))) {
        return 12;
    }
    return 0;
}

// Test the same COM interfaces used by an asynchronous shell target,
// including the admission boundary between Drop and EndOperation.
extern "C" int32_t linko_windows_deferred_copy_regression() {
    OleScope ole;
    if (FAILED(ole.result)) return 1;
    const uint16_t path[] = {'.', '.', '/', 'x'};
    const uint16_t truncated[] = {'x', 0, '.', 'z'};
    if (file_descriptor(path, 4, 0, false) || file_descriptor(truncated, 4, 0, false))
        return 20;
    const auto descriptor_format =
        static_cast<CLIPFORMAT>(RegisterClipboardFormatW(L"FileGroupDescriptorW"));
    const auto stream_format =
        static_cast<CLIPFORMAT>(RegisterClipboardFormatW(L"FileContents"));
    if (!descriptor_format || !stream_format) return 2;
    struct Fixture {
        bool released = false;
        bool started = false;
        bool accepted = false;
        bool current = true;
        bool verified = false;
        unsigned size_calls = 0;
        unsigned read_calls = 0;
        unsigned closes = 0;
        unsigned release_checks = 0;
    };
    const auto check = [](const void* context, uint8_t phase) {
        auto* f = const_cast<Fixture*>(static_cast<const Fixture*>(context));
        if (!f->current) return false;
        switch (phase) {
        case 0: case 1: return !f->released && !f->accepted;
        case 2:
            // The physical Up can precede the worker's receipt.
            return f->released && f->started && ++f->release_checks >= 2;
        case 3:
            if (!f->released || f->accepted) return false;
            f->accepted = true;
            return true;
        case 4: return true;
        case 5:
            f->started = true;
            return true;
        default: return false;
        }
    };
    const auto size = [](void* context, uint64_t* bytes) {
        auto* f = static_cast<Fixture*>(context);
        ++f->size_calls;
        if (!f->accepted || !f->verified || !f->current) return false;
        *bytes = 3;
        return true;
    };
    const auto read = [](void* context, uint64_t offset, uint8_t* output, size_t count) {
        auto* f = static_cast<Fixture*>(context);
        ++f->read_calls;
        constexpr uint8_t bytes[] = {12, 73, 95};
        if (!f->accepted || !f->verified || !f->current ||
            offset > sizeof(bytes) || count > sizeof(bytes) - offset) return false;
        std::memcpy(output, bytes + offset, count);
        return true;
    };
    const auto release = [](void* context) { ++static_cast<Fixture*>(context)->closes; };
    enum class Case { Copy, Synchronous, Denied, Revoked, Move, Incomplete, Recovery };
    for (auto scenario : {Case::Copy, Case::Synchronous, Case::Denied, Case::Revoked,
                          Case::Move, Case::Incomplete, Case::Recovery}) {
        Fixture fixture;
        const auto deadline = GetTickCount64() + 10'000;
        ComPtr<DeferredFile> deferred;
        deferred.Attach(new DeferredFile(deadline, 10'000, &fixture, check, size, read, release));
        const uint16_t name[] = {0x62a5, 0x544a, 0xd83d, 0xde00, '.', 't', 'a', 'r', '.', 'g', 'z'};
        HGLOBAL descriptor = file_descriptor(name, sizeof(name) / sizeof(name[0]), 0, false);
        if (!descriptor) return 3;
        ComPtr<IDataObject> data;
        data.Attach(new DataObject(descriptor, descriptor_format, deadline, nullptr,
                                  stream_format, nullptr, nullptr, deferred.Get()));
        ComPtr<IDataObjectAsyncCapability> async;
        if (FAILED(data.As(&async))) return 4;
        BOOL active = FALSE;
        if (FAILED(async->GetAsyncMode(&active)) || !active ||
            SUCCEEDED(async->StartOperation(nullptr))) return 5;
        ComPtr<IDropSource> source;
        source.Attach(new DropSource(deadline, nullptr, nullptr, nullptr, nullptr, deferred.Get()));
        FORMATETC metadata{descriptor_format, nullptr, DVASPECT_CONTENT, -1, TYMED_HGLOBAL};
        FORMATETC content{stream_format, nullptr, DVASPECT_CONTENT, 0, TYMED_ISTREAM};
        STGMEDIUM medium{};
        if (!deferred->starting() || FAILED(data->GetData(&metadata, &medium))) return 6;
        auto* group = static_cast<FILEGROUPDESCRIPTORW*>(GlobalLock(medium.hGlobal));
        const bool described = group && group->cItems == 1 &&
            !(group->fgd[0].dwFlags & FD_FILESIZE) &&
            std::wcscmp(group->fgd[0].cFileName, L"\u62a5\u544a\U0001f600.tar.gz") == 0;
        if (group) GlobalUnlock(medium.hGlobal);
        ReleaseStgMedium(&medium);
        if (!described || source->QueryContinueDrag(FALSE, MK_LBUTTON) != S_OK ||
            !fixture.started || data->GetData(&content, &medium) != STG_E_ACCESSDENIED)
            return 7;
        if (scenario == Case::Recovery) {
            fixture.current = false;
            if (source->QueryContinueDrag(FALSE, 0) != DRAGDROP_S_CANCEL ||
                deferred->outcome() != 2 || fixture.closes != 1) return 8;
            continue;
        }
        fixture.released = true;
        if (source->QueryContinueDrag(FALSE, 0) != DRAGDROP_S_DROP ||
            fixture.release_checks != 2) return 9;
        if (scenario != Case::Synchronous) {
            if (FAILED(async->StartOperation(nullptr)) ||
                SUCCEEDED(async->StartOperation(nullptr)) ||
                FAILED(async->InOperation(&active)) || !active) return 10;
        }
        // Even a target claiming asynchronous support may not render
        // contents while the synchronous Drop call is still in progress.
        if (data->GetData(&content, &medium) != STG_E_ACCESSDENIED ||
            fixture.size_calls || fixture.read_calls) return 11;
        const bool accepted = deferred->accept_copy(
            DRAGDROP_S_DROP, scenario == Case::Move ? DROPEFFECT_MOVE : DROPEFFECT_COPY);
        if (scenario == Case::Synchronous || scenario == Case::Move) {
            if (accepted || fixture.accepted || deferred->outcome() != 2 ||
                fixture.closes != 1) return 12;
            continue;
        }
        if (!accepted || !fixture.accepted || fixture.size_calls || fixture.read_calls) return 13;
        if (scenario == Case::Revoked) fixture.current = false;
        fixture.verified = scenario != Case::Denied;
        if (scenario == Case::Denied || scenario == Case::Revoked) {
            if (SUCCEEDED(data->GetData(&content, &medium)) || fixture.read_calls ||
                (scenario == Case::Revoked && fixture.size_calls)) return 14;
            deferred->finish(false);
            if (deferred->outcome() != 2 || fixture.closes != 1) return 15;
            continue;
        }
        if (FAILED(data->GetData(&content, &medium)) || fixture.size_calls != 1) return 16;
        ComPtr<IStream> stream;
        stream.Attach(medium.pstm);
        if (data->GetData(&content, &medium) != STG_E_ACCESSDENIED || fixture.size_calls != 1)
            return 17;
        uint8_t output[3]{};
        ULONG copied = 0;
        const ULONG requested = scenario == Case::Copy ? 3 : 1;
        if (stream->Read(output, requested, &copied) != S_OK || copied != requested ||
            output[0] != 12 || fixture.read_calls != 1) return 18;
        const auto result = async->EndOperation(S_OK, nullptr, DROPEFFECT_COPY);
        if (scenario == Case::Copy) {
            if (FAILED(result) || deferred->outcome() != 1 ||
                output[1] != 73 || output[2] != 95) return 19;
        } else if (SUCCEEDED(result) || deferred->outcome() != 2) return 20;
        LARGE_INTEGER zero{};
        if (fixture.closes != 1 || SUCCEEDED(async->EndOperation(S_OK, nullptr, DROPEFFECT_COPY)) ||
            FAILED(stream->Seek(zero, STREAM_SEEK_SET, nullptr)) ||
            stream->Read(output, 1, &copied) != STG_E_ACCESSDENIED ||
            copied != 0 || fixture.read_calls != 1) return 21;
    }
    return 0;
}

extern "C" int32_t linko_windows_copy_drag(const uint16_t* path, size_t units, uint32_t millis) {
    if (!path || units == 0 || units > 32'767 || millis == 0 || millis > 60'000) {
        return E_INVALIDARG;
    }
    const auto deadline = GetTickCount64() + millis;
    // UTF-16 path followed by two NUL units.
    const auto size = sizeof(DROPFILES) + (units + 2) * sizeof(uint16_t);
    HGLOBAL allocation = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, size);
    if (!allocation) {
        return E_OUTOFMEMORY;
    }
    auto* header = static_cast<DROPFILES*>(GlobalLock(allocation));
    if (!header) {
        GlobalFree(allocation);
        return E_OUTOFMEMORY;
    }
    header->pFiles = sizeof(DROPFILES);
    header->fWide = TRUE;
    std::memcpy(header + 1, path, units * sizeof(uint16_t));
    GlobalUnlock(allocation);
    return start_drag(allocation, CF_HDROP, deadline);
}

extern "C" int32_t linko_windows_copy_drag_text(
    const uint16_t* text, size_t units, uint32_t millis, const void* control, CheckDrag check) {
    if (units > 1024 * 1024) {
        return E_INVALIDARG;
    }
    return start_content_drag(
        text, units * sizeof(uint16_t), sizeof(uint16_t), CF_UNICODETEXT, millis, control, check);
}

extern "C" int32_t linko_windows_copy_drag_png(
    const uint8_t* png, size_t bytes, uint32_t millis, const void* control, CheckDrag check) {
    if (bytes > 4 * 1024 * 1024) {
        return E_INVALIDARG;
    }
    const auto format = static_cast<CLIPFORMAT>(RegisterClipboardFormatW(L"PNG"));
    return start_content_drag(png, bytes, 0, format, millis, control, check);
}

extern "C" int32_t linko_windows_guarded_copy_regression() {
    FORMATETC format{CF_UNICODETEXT, nullptr, DVASPECT_CONTENT, -1, TYMED_HGLOBAL};
    const auto check = [](const void* owner, uint8_t phase) {
        return phase == 1 || *static_cast<const bool*>(owner);
    };
    for (const bool approved : {false, true}) {
        const auto deadline = GetTickCount64() + 10'000;
        auto memory = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, 2);
        if (!memory) {
            return 1;
        }
        ComPtr<DataObject> data;
        bool live = approved;
        data.Attach(new DataObject(memory, CF_UNICODETEXT, deadline, nullptr, 0, &live, check));
        ComPtr<DropSource> source;
        source.Attach(new DropSource(deadline, nullptr, &live, check, data.Get()));
        STGMEDIUM medium{};
        if (data->QueryGetData(&format) != S_OK ||
            source->QueryContinueDrag(false, MK_LBUTTON) != S_OK ||
            data->GetData(&format, &medium) != STG_E_ACCESSDENIED) {
            return 2;
        }
        const auto result = source->QueryContinueDrag(false, 0);
        if (approved) {
            if (result != DRAGDROP_S_DROP || data->GetData(&format, &medium) != S_OK) {
                return 3;
            }
            ReleaseStgMedium(&medium);
            live = false;
            if (data->GetData(&format, &medium) != STG_E_ACCESSDENIED) {
                return 6;
            }
        } else if (result != DRAGDROP_S_CANCEL) {
            return 4;
        }
        if (data->close_content() != approved || !FAILED(data->GetData(&format, &medium))) {
            return 5;
        }
    }
    return 0;
}
