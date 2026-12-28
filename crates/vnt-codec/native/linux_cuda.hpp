#pragma once
#include "linux_input.hpp"
#include <ffnvcodec/dynlink_loader.h>
#include <EGL/egl.h>
#include <EGL/eglext.h>
#include <memory>
extern "C" {
#include <libavutil/hwcontext_cuda.h>
}
#include "linux_nv12.ptx.h"

namespace {
struct CudaScope {
    CudaFunctions *api;
    bool active;
    CudaScope(CudaFunctions *api, CUcontext context) : api(api),
        active(api && api->cuCtxPushCurrent(context) == CUDA_SUCCESS) {}
    ~CudaScope() {
        CUcontext previous;
        if (active) api->cuCtxPopCurrent(&previous);
    }
};

// Each EGL device display is shared by the capture workers for that device.
// Destroying it on one session exit would invalidate other sessions' images.
struct CudaDisplay {
    EGLDisplay display = EGL_NO_DISPLAY;
    explicit CudaDisplay(CUdevice ordinal) {
        auto devices = reinterpret_cast<PFNEGLQUERYDEVICESEXTPROC>(eglGetProcAddress("eglQueryDevicesEXT"));
        auto query = reinterpret_cast<PFNEGLQUERYDEVICEATTRIBEXTPROC>(eglGetProcAddress("eglQueryDeviceAttribEXT"));
        EGLDeviceEXT list[32];
        EGLint count = 0;
        if (!devices || !query || !devices(32, list, &count)) return;
        for (int i = 0; i < count; ++i) {
            EGLAttrib cuda_device;
            if (!query(list[i], EGL_CUDA_DEVICE_NV, &cuda_device) || cuda_device != ordinal) continue;
            auto candidate = eglGetPlatformDisplay(EGL_PLATFORM_DEVICE_EXT, list[i], nullptr);
            if (candidate && eglInitialize(candidate, nullptr, nullptr)) {
                display = candidate;
                break;
            }
        }
    }
    ~CudaDisplay() {
        if (display) eglTerminate(display);
    }
};

struct CudaImage {
    CudaFunctions *api;
    EGLDisplay display;
    EGLImage image = EGL_NO_IMAGE;
    CUgraphicsResource resource = nullptr;
    CUtexObject texture = 0;
    ~CudaImage() {
        if (texture) api->cuTexObjectDestroy(texture);
        if (resource) api->cuGraphicsUnregisterResource(resource);
        if (image) eglDestroyImage(display, image);
    }
};

class CudaConverter final : public Converter {
    using Register = CUresult (*)(CUgraphicsResource *, EGLImage, unsigned);
    using GetFrame = CUresult (*)(CUeglFrame *, CUgraphicsResource, unsigned, unsigned);
    CudaFunctions *api = nullptr;
    AVCUDADeviceContext *device;
    Register register_image = nullptr;
    GetFrame get_frame = nullptr;
    CUmodule module = nullptr;
    CUfunction convert = nullptr;
    CUdeviceptr upload = 0, cursor = 0;
    unsigned width = 0, height = 0;
    size_t pitch = 0, cursor_capacity = 0;
    CUtexObject uploaded = 0;
    EGLDisplay display = EGL_NO_DISPLAY;
    bool tried_display = false;

    bool texture(const CUDA_RESOURCE_DESC &resource, CUtexObject &out) {
        CUDA_TEXTURE_DESC tex{};
        tex.addressMode[0] = tex.addressMode[1] = CU_TR_ADDRESS_MODE_CLAMP;
        tex.filterMode = CU_TR_FILTER_MODE_LINEAR;
        return api->cuTexObjectCreate(&out, &resource, &tex, nullptr) == CUDA_SUCCESS;
    }
    bool pitched(CUdeviceptr ptr, size_t stride, const Input &source, CUtexObject &out) {
        CUDA_RESOURCE_DESC resource{};
        resource.resType = CU_RESOURCE_TYPE_PITCH2D;
        resource.res.pitch2D = {ptr, CU_AD_FORMAT_UNSIGNED_INT8, 4, source.width, source.height, stride};
        return texture(resource, out);
    }
    bool copy(const Input &source) {
        const size_t row = size_t(source.width) * 4;
        if (!uploaded || width != source.width || height != source.height) {
            if (uploaded) api->cuTexObjectDestroy(uploaded);
            if (upload) api->cuMemFree(upload);
            uploaded = 0;
            upload = 0;
            width = source.width;
            height = source.height;
            if (api->cuMemAllocPitch(&upload, &pitch, row, height, 4) != CUDA_SUCCESS ||
                !pitched(upload, pitch, source, uploaded)) return false;
        }
        CUDA_MEMCPY2D copy{};
        copy.srcMemoryType = CU_MEMORYTYPE_HOST;
        copy.srcHost = source.pixels;
        copy.srcPitch = row;
        copy.dstMemoryType = CU_MEMORYTYPE_DEVICE;
        copy.dstDevice = upload;
        copy.dstPitch = pitch;
        copy.WidthInBytes = row;
        copy.Height = height;
        return api->cuMemcpy2DAsync(&copy, device->stream) == CUDA_SUCCESS;
    }
    bool import(const Input &source, CudaImage &image) {
        if (!register_image || !get_frame) return false;
        if (!tried_display) {
            CUdevice ordinal;
            if (api->cuCtxGetDevice(&ordinal) != CUDA_SUCCESS) return false;
            // FFmpeg opens CUDA device 0 for the NVENC pool below.
            static CudaDisplay shared(ordinal);
            display = shared.display;
            tried_display = true;
        }
        if (!display) return false;
        image.display = display;
        const DmaBuf &dma = *source.dma;
        // CUDA rejects the three-channel X formats on some drivers. The A
        // variants have the same layout and the conversion kernel ignores A.
        const auto format = dma.fourcc == DRM_FORMAT_XRGB8888 ? DRM_FORMAT_ARGB8888 :
                            dma.fourcc == DRM_FORMAT_XBGR8888 ? DRM_FORMAT_ABGR8888 : dma.fourcc;
        const EGLAttrib attrs[] = {
            EGL_WIDTH, source.width, EGL_HEIGHT, source.height, EGL_LINUX_DRM_FOURCC_EXT, format,
            EGL_DMA_BUF_PLANE0_FD_EXT, dma.fd, EGL_DMA_BUF_PLANE0_OFFSET_EXT, dma.offset,
            EGL_DMA_BUF_PLANE0_PITCH_EXT, dma.stride, EGL_DMA_BUF_PLANE0_MODIFIER_LO_EXT, 0,
            EGL_DMA_BUF_PLANE0_MODIFIER_HI_EXT, 0, EGL_NONE
        };
        image.image = eglCreateImage(display, EGL_NO_CONTEXT, EGL_LINUX_DMA_BUF_EXT, nullptr, attrs);
        if (!image.image || register_image(&image.resource, image.image, CU_GRAPHICS_REGISTER_FLAGS_READ_ONLY) != CUDA_SUCCESS)
            return false;
        CUeglFrame frame{};
        if (get_frame(&frame, image.resource, 0, 0) != CUDA_SUCCESS || frame.planeCount != 1 ||
            frame.width < source.width || frame.height < source.height || frame.numChannels != 4 ||
            frame.cuFormat != CU_AD_FORMAT_UNSIGNED_INT8) return false;
        if (frame.frameType == CU_EGL_FRAME_TYPE_PITCH) {
            return pitched(reinterpret_cast<CUdeviceptr>(frame.frame.pPitch[0]), frame.pitch, source, image.texture);
        }
        if (frame.frameType != CU_EGL_FRAME_TYPE_ARRAY) return false;
        CUDA_RESOURCE_DESC resource{};
        resource.resType = CU_RESOURCE_TYPE_ARRAY;
        resource.res.array.hArray = frame.frame.pArray[0];
        return texture(resource, image.texture);
    }

public:
    explicit CudaConverter(AVCUDADeviceContext *device) : device(device) {}
    ~CudaConverter() override {
        if (!api) return;
        {
            CudaScope scope(api, device->cuda_ctx);
            if (scope.active) {
                if (uploaded) api->cuTexObjectDestroy(uploaded);
                if (upload) api->cuMemFree(upload);
                if (cursor) api->cuMemFree(cursor);
                if (module) api->cuModuleUnload(module);
            }
        }
        cuda_free_functions(&api);
    }
    bool init() {
        if (cuda_load_functions(&api, nullptr) < 0) return false;
        CudaScope scope(api, device->cuda_ctx);
        if (!scope.active) return false;
        register_image = reinterpret_cast<Register>(dlsym(api->lib, "cuGraphicsEGLRegisterImage"));
        get_frame = reinterpret_cast<GetFrame>(dlsym(api->lib, "cuGraphicsResourceGetMappedEglFrame"));
        return api->cuModuleLoadData(&module, nv12_ptx) == CUDA_SUCCESS &&
               api->cuModuleGetFunction(&convert, module, "rgb_to_nv12") == CUDA_SUCCESS;
    }
    bool prepare(const Input &source, AVFrame *dest) override {
        CudaScope scope(api, device->cuda_ctx);
        if (!scope.active) return false;
        CudaImage image{api, EGL_NO_DISPLAY};
        if (source.dma && !import(source, image)) return false;
        if (source.cursor) {
            auto size = size_t(source.cursor_width) * source.cursor_height * 4;
            if (size > cursor_capacity) {
                if (cursor) api->cuMemFree(cursor);
                cursor = 0;
                cursor_capacity = 0;
                if (api->cuMemAlloc(&cursor, size) != CUDA_SUCCESS) return false;
                cursor_capacity = size;
            }
            if (api->cuMemcpyHtoDAsync(cursor, source.cursor, size, device->stream) != CUDA_SUCCESS) return false;
        }
        if (!source.dma && !copy(source)) {
            api->cuStreamSynchronize(device->stream);
            return false;
        }
        struct Picture {
            unsigned left, top, width, height, output_width, output_height, depth, swap_rb;
            CUdeviceptr cursor;
            int cursor_x, cursor_y;
            unsigned cursor_width, cursor_height;
        } picture{source.left, source.top, source.crop_width, source.crop_height,
                  unsigned(dest->width), unsigned(dest->height), source.depth,
                  source.fourcc == DRM_FORMAT_ARGB8888 || source.fourcc == DRM_FORMAT_XRGB8888,
                  source.cursor ? cursor : 0, source.cursor_x, source.cursor_y, source.cursor_width, source.cursor_height};
        static_assert(sizeof(Picture) == 56);
        CUtexObject input = source.dma ? image.texture : uploaded;
        void *args[]{&input, &picture, &dest->data[0], &dest->data[1], &dest->linesize[0], &dest->linesize[1]};
        auto rc = api->cuLaunchKernel(convert, (dest->width + 31) / 32, (dest->height + 31) / 32, 1,
                                       16, 16, 1, 0, device->stream, args, nullptr);
        return api->cuStreamSynchronize(device->stream) == CUDA_SUCCESS && rc == CUDA_SUCCESS;
    }
};
}
