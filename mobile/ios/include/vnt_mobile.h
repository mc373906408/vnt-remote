#ifndef VNT_MOBILE_H
#define VNT_MOBILE_H
#include <stddef.h>
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif
/* All callbacks may run on Rust workers. Copy data before returning. The caller
 * retains context until release_context, which runs once after close and the
 * final native worker releases it. On create failure, the caller keeps context.
 * Callbacks must never synchronously wait for the main/UI thread. */
typedef struct VntMobileCallbacks {
    uint32_t abi_version;
    void *context;
    void (*event)(void *, const uint8_t *, size_t, const uint8_t *, size_t);
    void (*media)(void *, uint64_t, const uint8_t *, size_t);
    void (*video)(void *, uint64_t, uint32_t, uint32_t, uint32_t, uint8_t, const uint8_t *, size_t);
    /* action: 0 begin, 1 end, 2 foreground, 3 reset. */
    void (*lifecycle)(void *, uint64_t, uint32_t, uint8_t);
    void (*release_context)(void *);
} VntMobileCallbacks;
uint64_t vnt_mobile_create(const char *files_directory, const VntMobileCallbacks *);
void vnt_mobile_close(uint64_t handle);
/* Command/input/report return 1 on success, 0 on failure. Errors are thread local. */
uint8_t vnt_mobile_command(uint64_t, const uint8_t *, size_t);
/* Input records: 4 little-endian int32 + 2 little-endian float32, 24 bytes each. */
uint8_t vnt_mobile_input(uint64_t, uint64_t epoch, uint32_t stream, uint32_t generation,
                         uint64_t revision, const uint8_t *, size_t);
/* Snapshot/error return required size including NUL. No partial copy is made. */
size_t vnt_mobile_snapshot(uint64_t, uint8_t *, size_t);
size_t vnt_mobile_last_error(uint8_t *, size_t);
/* Native audio: interleaved float32 stereo, 48000 Hz, at most 480 frames/call. */
size_t vnt_mobile_read_audio(uint64_t, uint8_t *, size_t);
uint8_t vnt_mobile_render_state(uint64_t, uint64_t epoch, uint8_t needs_keyframe, const uint8_t *, size_t);
uint8_t vnt_mobile_decoder_failed(uint64_t, uint64_t epoch, const uint8_t *, size_t, const uint8_t *, size_t);
#ifdef __cplusplus
}
#endif
#endif
