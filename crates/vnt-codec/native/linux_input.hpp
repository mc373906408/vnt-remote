#pragma once
#include <cstdint>
#include <libdrm/drm_fourcc.h>
extern "C" {
#include <libavutil/hwcontext.h>
#include <libavutil/frame.h>
}

// Borrowed from the caller until prepare() has finished consuming the source.
struct DmaBuf {
    int32_t fd;
    uint32_t size, offset, stride, fourcc;
    uint64_t modifier;
};

struct Input {
    const uint8_t *pixels;
    const DmaBuf *dma;
    uint32_t width, height, fourcc;
    uint32_t left, top, crop_width, crop_height, depth;
    const uint8_t *cursor;
    int32_t cursor_x, cursor_y;
    uint32_t cursor_width, cursor_height;

    bool valid() const {
        if (!width || !height || width > 16384 || height > 16384 || !crop_width || !crop_height ||
            left >= width || top >= height || crop_width > width - left || crop_height > height - top ||
            (depth != 15 && depth != 16 && depth != 24 && depth != 32)) return false;
        if (fourcc != DRM_FORMAT_XRGB8888 && fourcc != DRM_FORMAT_ARGB8888 &&
            fourcc != DRM_FORMAT_XBGR8888 && fourcc != DRM_FORMAT_ABGR8888) return false;
        if (!dma) return pixels != nullptr;
        return !pixels && dma->fd >= 0 && dma->fourcc == fourcc && dma->modifier == DRM_FORMAT_MOD_LINEAR &&
               dma->stride >= width * 4 &&
               uint64_t(dma->offset) + uint64_t(height - 1) * dma->stride + width * 4 <= dma->size;
    }
};

struct Converter {
    virtual ~Converter() = default;
    virtual bool prepare(const Input &source, AVFrame *dest) = 0;
};
