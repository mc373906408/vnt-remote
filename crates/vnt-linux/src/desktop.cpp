#include <xcb/randr.h>
#include <xcb/shm.h>
#include <xcb/xfixes.h>
#include <X11/XKBlib.h>
#include <X11/extensions/XTest.h>
#include <libsecret/secret.h>
#include <sys/shm.h>
#include <algorithm>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <memory>

namespace {
template<typename T> auto reply(T *ptr) {
    return std::unique_ptr<T, decltype(&free)>(ptr, free);
}
struct ScreenInfo {
    int32_t x, y;
    uint32_t width, height, primary;
    char name[256];
};
struct XConnection {
    xcb_connection_t *connection;
    xcb_screen_t *screen = nullptr;
    XConnection() {
        int index = 0;
        connection = xcb_connect(nullptr, &index);
        if (xcb_connection_has_error(connection)) return;
        auto iter = xcb_setup_roots_iterator(xcb_get_setup(connection));
        while (iter.rem && index--) xcb_screen_next(&iter);
        if (iter.rem) screen = iter.data;
    }
    ~XConnection() { xcb_disconnect(connection); }
};
struct Capture : XConnection {
    ScreenInfo area;
    void *shared = nullptr;
    xcb_shm_seg_t segment = 0;
    size_t bytes = 0;
    void enable_shm() {
        if (!xcb_get_extension_data(connection, &xcb_shm_id)->present) return;
        int id = shmget(IPC_PRIVATE, bytes, IPC_CREAT | 0600);
        if (id == -1) return;
        void *data = shmat(id, nullptr, 0);
        if (data != reinterpret_cast<void *>(-1)) {
            segment = xcb_generate_id(connection);
            auto request = xcb_shm_attach_checked(connection, segment, id, false);
            if (auto error = reply(xcb_request_check(connection, request))) shmdt(data);
            else shared = data;
        }
        // Both processes have attached. The kernel now owns final cleanup.
        shmctl(id, IPC_RMID, nullptr);
    }
    void disable_shm() {
        if (!shared) return;
        xcb_shm_detach(connection, segment);
        shmdt(shared);
        shared = nullptr;
    }
    ~Capture() { disable_shm(); }
};
}

extern "C" int vnt_x_monitors(ScreenInfo *out, int capacity) {
    XConnection x;
    if (!x.screen) return -1;
    auto *c = x.connection;
    int count = 0;
    if (xcb_get_extension_data(c, &xcb_randr_id)->present) {
        auto version = reply(xcb_randr_query_version_reply(c, xcb_randr_query_version(c, 1, 5), nullptr));
        if (version && (version->major_version > 1 || version->minor_version >= 5)) {
            auto monitors = reply(xcb_randr_get_monitors_reply(c,
                xcb_randr_get_monitors(c, x.screen->root, true), nullptr));
            if (monitors) {
                auto it = xcb_randr_get_monitors_monitors_iterator(monitors.get());
                for (; it.rem && count < capacity; xcb_randr_monitor_info_next(&it)) {
                    auto &m = *it.data;
                    if (!m.width || !m.height) continue;
                    auto &s = out[count++];
                    s = {m.x, m.y, m.width, m.height, m.primary, {}};
                    auto name = reply(xcb_get_atom_name_reply(c, xcb_get_atom_name(c, m.name), nullptr));
                    if (name && name->name_len) {
                        memcpy(s.name, xcb_get_atom_name_name(name.get()), std::min<size_t>(255, name->name_len));
                    } else snprintf(s.name, sizeof(s.name), "X11-%u", m.name);
                }
            }
        }
    }
    if (!count && capacity) {
        out[count++] = {0, 0, x.screen->width_in_pixels, x.screen->height_in_pixels, 1, "X11"};
    }
    return count;
}

extern "C" Capture *vnt_x_open(const ScreenInfo *area) {
    auto x = std::make_unique<Capture>();
    if (!x->screen || area->width > 16384 || area->height > 16384) return nullptr;
    const auto *setup = xcb_get_setup(x->connection);
    if (setup->image_byte_order != XCB_IMAGE_ORDER_LSB_FIRST) return nullptr;
    auto formats = xcb_setup_pixmap_formats_iterator(setup);
    while (formats.rem && formats.data->depth != x->screen->root_depth) xcb_format_next(&formats);
    if (!formats.rem || formats.data->bits_per_pixel != 32 ||
        (x->screen->root_depth != 24 && x->screen->root_depth != 32)) return nullptr;
    x->area = *area;
    x->bytes = area->width * area->height * 4;
    x->enable_shm();
    return x.release();
}
extern "C" void vnt_x_close(Capture *capture) { delete capture; }
extern "C" bool vnt_x_read(Capture *capture, uint8_t *dest, size_t size) {
    auto &s = capture->area;
    if (size < capture->bytes) return false;
    auto *c = capture->connection;
    if (capture->shared) {
        auto image = reply(xcb_shm_get_image_reply(c, xcb_shm_get_image(c, capture->screen->root,
            s.x, s.y, s.width, s.height, ~0u, XCB_IMAGE_FORMAT_Z_PIXMAP, capture->segment, 0), nullptr));
        if (image && image->size == capture->bytes) {
            memcpy(dest, capture->shared, capture->bytes);
            return true;
        }
        capture->disable_shm();
    }
    auto image = reply(xcb_get_image_reply(c, xcb_get_image(c, XCB_IMAGE_FORMAT_Z_PIXMAP,
        capture->screen->root, s.x, s.y, s.width, s.height, ~0u), nullptr));
    if (!image || size_t(xcb_get_image_data_length(image.get())) != capture->bytes) return false;
    memcpy(dest, xcb_get_image_data(image.get()), capture->bytes);
    return true;
}

// One connection per observer thread. Never consume events from the host application's display.
extern "C" bool vnt_x_cursor(int32_t *meta, uint32_t *pixels, size_t capacity) {
    thread_local XConnection x;
    if (!x.screen) return false;
    auto *c = x.connection;
    if (!xcb_get_extension_data(c, &xcb_xfixes_id)->present) return false;
    thread_local auto version = reply(xcb_xfixes_query_version_reply(c, xcb_xfixes_query_version(c, 5, 0), nullptr));
    if (!version) return false;
    auto image = reply(xcb_xfixes_get_cursor_image_reply(c, xcb_xfixes_get_cursor_image(c), nullptr));
    if (!image) return false;
    size_t count = size_t(image->width) * image->height;
    if (!count || count > capacity || count != size_t(xcb_xfixes_get_cursor_image_cursor_image_length(image.get()))) return false;
    int32_t values[] = {image->x, image->y, image->width, image->height, image->xhot, image->yhot, int32_t(image->cursor_serial)};
    memcpy(meta, values, sizeof(values));
    memcpy(pixels, xcb_xfixes_get_cursor_image_cursor_image(image.get()), count * 4);
    return true;
}

extern "C" Display *vnt_x_input_open() {
    auto *d = XOpenDisplay(nullptr);
    if (!d) return nullptr;
    int event, error, major = XkbMajorVersion, minor = XkbMinorVersion, opcode;
    if (!XkbQueryExtension(d, &opcode, &event, &error, &major, &minor) ||
        !XTestQueryExtension(d, &event, &error, &major, &minor)) {
        XCloseDisplay(d);
        return nullptr;
    }
    return d;
}
extern "C" void vnt_x_input_close(Display *d) { XCloseDisplay(d); }
extern "C" bool vnt_x_input(Display *d, int type, int a, int b) {
    int ok = 0;
    switch (type) {
    case 0: ok = XTestFakeMotionEvent(d, DefaultScreen(d), a, b, 0); break;
    case 1: ok = XTestFakeRelativeMotionEvent(d, a, b, 0); break;
    case 2: ok = XTestFakeButtonEvent(d, a, b, 0); break;
    // XKB's evdev keycodes are Linux KEY_* values offset by the X11 minimum keycode.
    case 3: if (a > 0 && a <= 247) ok = XTestFakeKeyEvent(d, a + 8, b, 0); break;
    }
    XFlush(d);
    return ok != 0;
}

extern "C" char *vnt_linux_secret(const char *account, const char *password, bool remove) {
    static const SecretSchema schema = [] {
        SecretSchema value{};
        value.name = "org.vnt.Remote";
        value.attributes[0] = {"account", SECRET_SCHEMA_ATTRIBUTE_STRING};
        return value;
    }();
    if (remove) {
        secret_password_clear_sync(&schema, nullptr, nullptr, "account", account, nullptr);
        return nullptr;
    }
    if (password && !secret_password_store_sync(&schema, SECRET_COLLECTION_DEFAULT,
        "VNT Remote", password, nullptr, nullptr, "account", account, nullptr)) return nullptr;
    return secret_password_lookup_sync(&schema, nullptr, nullptr, "account", account, nullptr);
}
