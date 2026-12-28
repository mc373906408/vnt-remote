#pragma once
#include "linux_input.hpp"
#include <cstring>
#include <memory>
#include <utility>
#include <string>
#include <unistd.h>
#include <EGL/egl.h>
#include <EGL/eglext.h>
#define GL_GLEXT_PROTOTYPES
#include <GL/gl.h>
#include <GL/glext.h>
extern "C" {
#include <libavutil/hwcontext_vaapi.h>
#include <va/va_drmcommon.h>
#include <va/va_vpp.h>
}

namespace {
uint32_t va_format(uint32_t format) {
    switch (format) {
    case DRM_FORMAT_XRGB8888: return VA_FOURCC_BGRX;
    case DRM_FORMAT_ARGB8888: return VA_FOURCC_BGRA;
    case DRM_FORMAT_XBGR8888: return VA_FOURCC_RGBX;
    case DRM_FORMAT_ABGR8888: return VA_FOURCC_RGBA;
    default: return 0;
    }
}

struct VaImage {
    VADisplay display;
    VASurfaceID surface = VA_INVALID_SURFACE;
    uint32_t width = 0, height = 0, format = 0;
    explicit VaImage(VADisplay display) : display(display) {}
    ~VaImage() { reset(); }
    VaImage(const VaImage &) = delete;
    VaImage &operator=(const VaImage &) = delete;

    void reset() {
        if (surface != VA_INVALID_SURFACE) vaDestroySurfaces(display, &surface, 1);
        surface = VA_INVALID_SURFACE;
    }

    bool import(const Input &source) {
        const auto &dma = *source.dma;
        VADRMPRIMESurfaceDescriptor prime{};
        prime.fourcc = va_format(source.fourcc);
        prime.width = source.width;
        prime.height = source.height;
        prime.num_objects = 1;
        prime.objects[0].fd = dma.fd;
        prime.objects[0].size = dma.size;
        prime.objects[0].drm_format_modifier = dma.modifier;
        prime.num_layers = 1;
        prime.layers[0].drm_format = dma.fourcc;
        prime.layers[0].num_planes = 1;
        prime.layers[0].offset[0] = dma.offset;
        prime.layers[0].pitch[0] = dma.stride;
        VASurfaceAttrib attrs[2]{};
        attrs[0].type = VASurfaceAttribMemoryType;
        attrs[0].flags = VA_SURFACE_ATTRIB_SETTABLE;
        attrs[0].value.type = VAGenericValueTypeInteger;
        attrs[0].value.value.i = VA_SURFACE_ATTRIB_MEM_TYPE_DRM_PRIME_2;
        attrs[1].type = VASurfaceAttribExternalBufferDescriptor;
        attrs[1].flags = VA_SURFACE_ATTRIB_SETTABLE;
        attrs[1].value.type = VAGenericValueTypePointer;
        attrs[1].value.value.p = &prime;
        return vaCreateSurfaces(display, VA_RT_FORMAT_RGB32, source.width, source.height,
                                &surface, 1, attrs, 2) == VA_STATUS_SUCCESS;
    }

    bool allocate(uint32_t w, uint32_t h, uint32_t rgb) {
        if (surface != VA_INVALID_SURFACE && width == w && height == h && format == rgb) return true;
        reset();
        width = w;
        height = h;
        format = rgb;
        VASurfaceAttrib attr{};
        attr.type = VASurfaceAttribPixelFormat;
        attr.flags = VA_SURFACE_ATTRIB_SETTABLE;
        attr.value.type = VAGenericValueTypeInteger;
        attr.value.value.i = va_format(rgb);
        return vaCreateSurfaces(display, VA_RT_FORMAT_RGB32, w, h, &surface, 1, &attr, 1) == VA_STATUS_SUCCESS;
    }

    bool upload(const Input &source) {
        if (!allocate(source.width, source.height, source.fourcc)) return false;
        VAImage image{};
        if (vaDeriveImage(display, surface, &image) != VA_STATUS_SUCCESS) return false;
        const size_t row = size_t(width) * 4;
        void *memory = nullptr;
        // iHD returns XRGB for a BGRX surface on little-endian systems. The
        // memory masks, not the order of the fourcc letters, define the bytes.
        const bool bgr = format == DRM_FORMAT_XRGB8888 || format == DRM_FORMAT_ARGB8888;
        const bool layout = image.format.fourcc == va_format(format) ||
            (image.format.bits_per_pixel == 32 && image.format.green_mask == 0x0000ff00 &&
             image.format.red_mask == (bgr ? 0x00ff0000u : 0xffu) &&
             image.format.blue_mask == (bgr ? 0xffu : 0x00ff0000u));
        bool ok = layout && image.pitches[0] >= row &&
                  uint64_t(image.offsets[0]) + uint64_t(height - 1) * image.pitches[0] + row <= image.data_size &&
                  vaMapBuffer(display, image.buf, &memory) == VA_STATUS_SUCCESS;
        if (ok) {
            auto *dest = static_cast<uint8_t *>(memory) + image.offsets[0];
            if (row == image.pitches[0]) {
                memcpy(dest, source.pixels, row * height);
            } else {
                for (uint32_t y = 0; y < height; ++y) {
                    memcpy(dest + size_t(y) * image.pitches[0], source.pixels + size_t(y) * row, row);
                }
            }
            ok = vaUnmapBuffer(display, image.buf) == VA_STATUS_SUCCESS;
        }
        vaDestroyImage(display, image.image_id);
        return ok;
    }
};

#include "linux_va_effects.hpp"

class VaConverter final : public Converter {
    VADisplay display;
    VAConfigID config = VA_INVALID_ID;
    VAContextID context = VA_INVALID_ID;
    VaImage upload;
    std::string node;
    std::unique_ptr<VaEffects> effects;

public:
    VaConverter(VADisplay display, const char *path) : display(display), upload(display), node(path) {}
    ~VaConverter() override {
        if (context != VA_INVALID_ID) vaDestroyContext(display, context);
        if (config != VA_INVALID_ID) vaDestroyConfig(display, config);
    }
    bool init(int width, int height) {
        return vaCreateConfig(display, VAProfileNone, VAEntrypointVideoProc, nullptr, 0, &config) == VA_STATUS_SUCCESS &&
               vaCreateContext(display, config, width, height, VA_PROGRESSIVE, nullptr, 0, &context) == VA_STATUS_SUCCESS;
    }
    bool prepare(const Input &source, AVFrame *dest) override {
        VaImage imported(display);
        const auto target = VASurfaceID(reinterpret_cast<uintptr_t>(dest->data[3]));
        VARectangle crop{int16_t(source.left), int16_t(source.top), uint16_t(source.crop_width),
                         uint16_t(source.crop_height)};
        VARectangle output{0, 0, uint16_t(dest->width), uint16_t(dest->height)};
        VAProcPipelineParameterBuffer params{};
        if (source.depth < 24 || source.cursor) {
            // VPP cannot quantize to RGB555/RGB565. Only these sessions and
            // peers needing a composited pointer use the extra render pass.
            if (!effects) {
                auto stage = std::make_unique<VaEffects>(display);
                if (!stage->init(node.c_str(), dest->width, dest->height)) return false;
                effects = std::move(stage);
            }
            if (!effects->render(source)) return false;
            params.surface = effects->picture.surface;
            crop = output;
        } else {
            if (source.dma ? !imported.import(source) : !upload.upload(source)) return false;
            params.surface = source.dma ? imported.surface : upload.surface;
        }
        params.surface_region = &crop;
        params.output_region = &output;
        params.surface_color_standard = VAProcColorStandardSRGB;
        params.output_color_standard = VAProcColorStandardBT709;
        params.input_color_properties.color_range = VA_SOURCE_RANGE_FULL;
        params.output_color_properties.color_range = VA_SOURCE_RANGE_REDUCED;
        params.output_background_color = 0xff000000;
        VABufferID buffer;
        if (vaCreateBuffer(display, context, VAProcPipelineParameterBufferType, sizeof(params),
                           1, &params, &buffer) != VA_STATUS_SUCCESS) return false;
        bool ok = vaBeginPicture(display, context, target) == VA_STATUS_SUCCESS;
        if (ok) {
            ok = vaRenderPicture(display, context, &buffer, 1) == VA_STATUS_SUCCESS;
            ok = vaEndPicture(display, context) == VA_STATUS_SUCCESS && ok;
            // The source may return to PipeWire immediately after this call.
            ok = vaSyncSurface(display, target) == VA_STATUS_SUCCESS && ok;
        }
        vaDestroyBuffer(display, buffer);
        return ok;
    }
};
}
