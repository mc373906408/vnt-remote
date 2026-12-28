#pragma once
#define NOMINMAX
#include "video.h"
#include <windows.h>
#include <d3d11_4.h>
#include <dxgi1_6.h>
#include <d3dcompiler.h>
#include <wrl/client.h>
#include <memory>
#include <mutex>
#include <vector>
#include <deque>
#include <string>
#include <stdexcept>
#include <algorithm>
#include <cstring>
using Microsoft::WRL::ComPtr;
inline void dx_check(HRESULT code) {
    if (FAILED(code)) throw std::runtime_error("D3D11 operation failed: " + std::to_string(code));
}
inline void dx_error(char *out, size_t size, const char *message) {
    if (size) { auto count = std::min(size - 1, std::strlen(message)); std::memcpy(out, message, count); out[count] = 0; }
}
struct DxDevice {
    ComPtr<ID3D11Device> device;
    ComPtr<ID3D11DeviceContext> context;
    // Only GPUI lends us an immediate context with unrelated draws in flight.
    ComPtr<ID3D11DeviceContext> offscreen;
    std::recursive_mutex mutex;
    bool invalidated = false;
    bool lost() { return invalidated || FAILED(device->GetDeviceRemovedReason()); }
    static void lock(void *p) { static_cast<DxDevice *>(p)->mutex.lock(); }
    static void unlock(void *p) { static_cast<DxDevice *>(p)->mutex.unlock(); }
};
using DxHandle = std::shared_ptr<DxDevice>;
using DxLock = std::lock_guard<std::recursive_mutex>;
// Called with the immediate context locked and a live decoder frame lease.
bool dx_track_window_draw(void *decoded, DxDevice &device, ID3D11Fence *fence, uint64_t sequence);
inline ComPtr<ID3D11Query> dx_query(DxDevice &gpu, D3D11_QUERY type) {
    ComPtr<ID3D11Query> result;
    D3D11_QUERY_DESC desc = {type, 0};
    dx_check(gpu.device->CreateQuery(&desc, &result));
    return result;
}
inline bool dx_complete(DxDevice &gpu, ID3D11Query *query) {
    BOOL done = FALSE;
    return gpu.context->GetData(query, &done, sizeof(done), D3D11_ASYNC_GETDATA_DONOTFLUSH) == S_OK && done;
}
