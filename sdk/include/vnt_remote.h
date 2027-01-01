#ifndef VNT_REMOTE_H
#define VNT_REMOTE_H
#include <stddef.h>
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif
/* ABI 1, cdecl, UTF-8 JSON. Serialize calls per handle. Each session and
   its drawable belong to one caller thread. Release children before parent. */
typedef struct VntEngineImpl *VntEngine;
typedef struct VntSessionImpl *VntSession;
enum { VNT_ERROR=-1, VNT_OK=0, VNT_AGAIN=1, VNT_BUSY=2, VNT_BUFFER_SMALL=3 };
enum { VNT_AUTO_YUV=0, VNT_PIXEL_NV12=1, VNT_PIXEL_I420=2, VNT_PIXEL_P010=3,
       VNT_PIXEL_I444=4, VNT_PIXEL_I44410=5, VNT_PIXEL_BGRA=6 };
enum { VNT_HWND=1, VNT_METAL_LAYER=2, VNT_XLIB=3, VNT_WAYLAND=4 };
enum { VNT_HOST_SESSIONS=1, VNT_PEERS=2, VNT_AUDIO_DEVICES=3, VNT_MONITORS=4, VNT_SESSION_STATS=5 };
typedef struct VntSurface {
    uint32_t kind;
    void *display; /* Display*, wl_display*, or NULL for HWND and CAMetalLayer */
    uintptr_t window;
    uint32_t width, height;
} VntSurface;
typedef struct VntVideoFrame {
    uint32_t struct_size, width, height, pixel_format, bit_depth, plane_count;
    const uint8_t *planes[3];
    int32_t strides[3]; /* signed, bytes */
    /* Matrix: 0=BT.709, 1=BT.601, 2=BT.2020. Range: 0=limited, 1=full.
       Primaries and transfer use ISO 23001-8 values. P010 is MSB aligned,
       I44410 is LSB aligned. Both store little-endian 16-bit samples. */
    uint32_t color_matrix, color_range, color_primaries, color_transfer;
    uint64_t pts_us, frame_id;
    uint32_t stream_id, generation, cursor_embedded;
} VntVideoFrame;
uint32_t vnt_abi_version(void);
const char *vnt_get_version(void);
const char *vnt_last_error(void); /* thread-local, valid until next error */
int32_t vnt_engine_create(VntEngine *out);
int32_t vnt_engine_destroy(VntEngine engine);
int32_t vnt_host_start(VntEngine engine, const char *options);
int32_t vnt_host_stop(VntEngine engine);
int32_t vnt_link_configure(VntEngine engine, const char *profiles);
int32_t vnt_client_connect(VntEngine engine, const char *options, VntSession *out);
/* A ready session can still be waiting for its capture source. In that case
   vnt_frame_acquire and vnt_view_present return VNT_AGAIN. */
int32_t vnt_client_ready(VntSession session);
int32_t vnt_client_disconnect(VntSession session);
int32_t vnt_screen_select(VntSession session, uint32_t stream_id);
int32_t vnt_input(VntSession session, const char *events);
/* JSON {mode: auto|extend|exclusive|off, width, height, hz, hiDpi}.
 * Success means queued. Read the updated screens and displayError from the session. */
int32_t vnt_virtual_display_set(VntSession session, const char *options_json);
/* JSON {preset: raw|auto|macToPc|pcToMac, rules:[{from,to,enabled}]}. */
int32_t vnt_keymap_set(VntSession session, const char *options_json);
int32_t vnt_clipboard_enable(VntSession session, int32_t enabled);
int32_t vnt_paste_text(VntSession session, const char *text);
int32_t vnt_event_poll(VntEngine engine, VntSession session, char *out, size_t capacity, size_t *needed);
int32_t vnt_query(VntEngine engine, VntSession session, uint32_t query, char *out, size_t capacity, size_t *needed);
int32_t vnt_view_attach(VntSession session, const VntSurface *surface);
int32_t vnt_view_resize(VntSession session, uint32_t width, uint32_t height);
int32_t vnt_view_present(VntSession session);
int32_t vnt_view_detach(VntSession session);
/* Output = AUTO_YUV or BGRA. Up to three read-only leases per session.
   AGAIN: no new picture yet. BUSY: release a lease before acquiring more,
   or finish a pending readback before changing the requested output.
   Set struct_size before acquire. A successful release invalidates all pointers.
   read copies visible rows tightly packed and reports total bytes via needed. */
int32_t vnt_frame_output(VntSession session, uint32_t output);
int32_t vnt_frame_acquire(VntSession session, VntVideoFrame *out);
int32_t vnt_frame_release(VntSession session, VntVideoFrame *frame);
int32_t vnt_frame_read(VntSession session, uint64_t frame_id, uint8_t *out, size_t capacity, size_t *needed);
#ifdef __cplusplus
}
#endif
#endif
