#pragma once
#include <stdint.h>
#include <stddef.h>

struct VntFrameInfo {
    uint32_t width, height, texture_width, texture_height, crop_x, crop_y;
    uint32_t format; // 0=I420, 1=NV12, 2=P010, 3=I420 10-bit
    uint32_t hardware, full_range, matrix; // matrix: 0=709, 1=601, 2=2020
    int64_t pts;
    const uint8_t *planes[3];
    int32_t strides[3];
    void *textures[2];
};

struct VntViewport { uint32_t x, y, width, height, window_width, window_height; };
struct VntCursor { uint64_t id; uint32_t width, height; float rect[4]; const uint8_t *rgba, *invert; };

extern "C" {
void *vnt_decoder_create(const char *codec, uint32_t width, uint32_t height,
                         int hardware, void *device, char *error, size_t capacity);
void vnt_decoder_destroy(void *decoder);
int vnt_decoder_send(void *decoder, const uint8_t *data, size_t size, int64_t pts,
                     char *error, size_t capacity);
int vnt_decoder_receive(void *decoder, void **frame, VntFrameInfo *info,
                        char *error, size_t capacity);
void vnt_frame_destroy(void *frame);
}
