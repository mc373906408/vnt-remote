#pragma once
#include <stdint.h>
#include <stddef.h>

// format: 0 I420, 1 NV12, 2 P010, 3 I010, 4 NV24, 5 I444, 6 AYUV,
// 7 P410 (MSB), 8 I44410 (LSB), 9 D3D11 Y410 (U/Y/V 10-bit packed).
struct VntFrameInfo {
    uint32_t width, height, texture_width, texture_height, crop_x, crop_y;
    uint32_t format;
    uint32_t hardware, full_range, matrix; // matrix: 0=709, 1=601, 2=2020
    uint32_t transfer, primaries; // ISO 23001-8 values, e.g. PQ=16, BT.2020=9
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
