#include <pipewire/pipewire.h>
#include <spa/param/video/format-utils.h>
#include <spa/buffer/meta.h>
#include <drm_fourcc.h>
#include <linux/dma-buf.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <poll.h>
#include <unistd.h>
#include <algorithm>
#include <chrono>
#include <condition_variable>
#include <cstring>
#include <mutex>
#include <memory>
#include <utility>
#include <vector>

void init_pipewire();
namespace {
struct DmaBuf {
    int32_t fd;
    uint32_t size, offset, stride, fourcc;
    uint64_t modifier;
};

struct Frame {
    uint32_t width, height, fourcc;
    bool is_dma = false;
    std::mutex mutex;
    DmaBuf dma{-1, 0, 0, 0, 0, 0};
    std::vector<uint8_t> pixels, bgra;

    Frame(uint32_t width, uint32_t height, uint32_t fourcc)
        : width(width), height(height), fourcc(fourcc) {}

    void invalidate() {
        std::lock_guard lock(mutex);
        dma.fd = -1;
    }

    const std::vector<uint8_t> &read(bool need_bgra) {
        if (pixels.empty() && dma.fd >= 0) {
            pollfd wait{dma.fd, POLLIN, 0};
            if (poll(&wait, 1, 25) <= 0 || !(wait.revents & POLLIN)) return pixels;
            auto *mapped = static_cast<const uint8_t *>(
                mmap(nullptr, dma.size, PROT_READ, MAP_SHARED, dma.fd, 0));
            if (mapped == MAP_FAILED) return pixels;
            dma_buf_sync sync{DMA_BUF_SYNC_START | DMA_BUF_SYNC_READ};
            if (ioctl(dma.fd, DMA_BUF_IOCTL_SYNC, &sync) >= 0) {
                copy(mapped + dma.offset, dma.stride);
                sync.flags = DMA_BUF_SYNC_END | DMA_BUF_SYNC_READ;
                ioctl(dma.fd, DMA_BUF_IOCTL_SYNC, &sync);
            }
            munmap(const_cast<uint8_t *>(mapped), dma.size);
        }
        if (!need_bgra || (fourcc != DRM_FORMAT_XBGR8888 && fourcc != DRM_FORMAT_ABGR8888)) {
            return pixels;
        }
        if (bgra.empty() && !pixels.empty()) {
            bgra = pixels;
            for (size_t i = 0; i < bgra.size(); i += 4) std::swap(bgra[i], bgra[i + 2]);
        }
        return bgra;
    }

    void copy(const uint8_t *source, size_t stride) {
        const size_t row = size_t(width) * 4;
        pixels.resize(row * height);
        for (uint32_t y = 0; y < height; ++y) {
            memcpy(pixels.data() + row * y, source + stride * y, row);
        }
    }
};

struct Lease {
    pw_buffer *buffer = nullptr;
    std::shared_ptr<Frame> frame;

    bool release(pw_stream *stream) {
        if (!buffer) return true;
        if (stream) {
            std::unique_lock lock(frame->mutex, std::try_to_lock);
            if (!lock.owns_lock()) return false;
            frame->dma.fd = -1;
        } else {
            frame->invalidate();
        }
        if (stream) pw_stream_queue_buffer(stream, buffer);
        frame.reset();
        buffer = nullptr;
        return true;
    }
};

struct Video {
    pw_thread_loop *loop = pw_thread_loop_new("vnt-screencast", nullptr);
    pw_context *context = nullptr;
    pw_core *core = nullptr;
    pw_registry *registry = nullptr;
    pw_stream *stream = nullptr;
    spa_hook listener{};
    spa_hook registry_listener{};
    spa_video_info_raw format{};
    std::mutex mutex;
    std::condition_variable ready;
    bool failed = false;
    bool started = false;
    bool connected = false;
    bool dma = false;
    std::shared_ptr<Frame> latest;
    Lease newest, previous;
    std::vector<uint32_t> cursor;
    int32_t meta[7]{};
    uint32_t width=0,height=0;
    uint32_t target_node=PW_ID_ANY;
    spa_rectangle virtual_size{};
    spa_fraction virtual_rate{};
    uint64_t sequence=0;
    ~Video() {
        if (started) pw_thread_loop_stop(loop);
        previous.release(nullptr);
        newest.release(nullptr);
        if (stream) {
            spa_hook_remove(&listener);
            pw_stream_destroy(stream);
        }
        if (registry) {
            spa_hook_remove(&registry_listener);
            pw_proxy_destroy(reinterpret_cast<pw_proxy *>(registry));
        }
        if (core) pw_core_disconnect(core);
        if (context) pw_context_destroy(context);
        if (loop) pw_thread_loop_destroy(loop);
    }
    void fail() {
        std::lock_guard lock(mutex);
        failed=true;
        ready.notify_all();
    }
    static void state(void *data,pw_stream_state,pw_stream_state next,const char *) {
        auto *v=static_cast<Video *>(data);
        if (next==PW_STREAM_STATE_STREAMING) v->connected=true;
        if (next==PW_STREAM_STATE_ERROR || (v->connected && next==PW_STREAM_STATE_UNCONNECTED)) v->fail();
    }
    static void removed(void *data, uint32_t id) {
        auto &v = *static_cast<Video *>(data);
        if (id == v.target_node) v.fail();
    }
    static void remove_buffer(void *data, pw_buffer *buffer) {
        auto &v = *static_cast<Video *>(data);
        if (v.previous.buffer == buffer) v.previous.release(nullptr);
        if (v.newest.buffer == buffer) v.newest.release(nullptr);
    }
    static void changed(void *data,uint32_t id,const spa_pod *param) {
        if (id!=SPA_PARAM_Format || !param) return;
        auto &v=*static_cast<Video *>(data);
        if (spa_format_video_raw_parse(param,&v.format)<0) return v.fail();
        if (!v.format.size.width || !v.format.size.height || v.format.size.width>16384 || v.format.size.height>16384) return v.fail();
        uint8_t buffer[1024];
        spa_pod_builder b=SPA_POD_BUILDER_INIT(buffer,sizeof(buffer));
        int types=(1<<SPA_DATA_MemFd)|(1<<SPA_DATA_MemPtr);
        const bool dma = v.dma && spa_pod_find_prop(param, nullptr, SPA_FORMAT_VIDEO_modifier) &&
                         v.format.modifier == DRM_FORMAT_MOD_LINEAR;
        if (dma) types = 1 << SPA_DATA_DmaBuf;
        constexpr int max_cursor=sizeof(spa_meta_cursor)+sizeof(spa_meta_bitmap)+256*256*4;
        const spa_pod *params[]={
            static_cast<spa_pod *>(spa_pod_builder_add_object(&b,SPA_TYPE_OBJECT_ParamBuffers,SPA_PARAM_Buffers,
                SPA_PARAM_BUFFERS_buffers, SPA_POD_CHOICE_RANGE_Int(6, dma ? 3 : 1, 16),
                SPA_PARAM_BUFFERS_blocks, SPA_POD_Int(1),
                SPA_PARAM_BUFFERS_dataType,SPA_POD_CHOICE_FLAGS_Int(types))),
            static_cast<spa_pod *>(spa_pod_builder_add_object(&b,SPA_TYPE_OBJECT_ParamMeta,SPA_PARAM_Meta,
                SPA_PARAM_META_type,SPA_POD_Id(SPA_META_Cursor),SPA_PARAM_META_size,SPA_POD_Int(max_cursor)))
        };
        if (pw_stream_update_params(v.stream,params,2)<0) v.fail();
    }
    void read_cursor(spa_buffer *buffer) {
        auto *item=spa_buffer_find_meta(buffer,SPA_META_Cursor);
        if (!item || !item->data || item->size<sizeof(spa_meta_cursor)) return;
        auto *m=static_cast<spa_meta_cursor *>(item->data);
        std::lock_guard lock(mutex);
        if (!spa_meta_cursor_is_valid(m)) {meta[0]=meta[1]=-1;return;}
        meta[0]=m->position.x;
        meta[1]=m->position.y;
        auto offset=m->bitmap_offset;
        if (offset<sizeof(*m) || offset>item->size || item->size-offset<sizeof(spa_meta_bitmap)) return;
        auto *bitmap=SPA_MEMBER(m,offset,spa_meta_bitmap);
        if (!bitmap->offset) {cursor.clear();return;}
        uint32_t w=bitmap->size.width,h=bitmap->size.height;
        if (!w || !h || w>256 || h>256 || bitmap->stride<int(4*w) || bitmap->offset<sizeof(*bitmap) ||
            uint64_t(offset)+bitmap->offset+uint64_t(h-1)*bitmap->stride+4*w>item->size) return;
        if (bitmap->format!=SPA_VIDEO_FORMAT_BGRA && bitmap->format!=SPA_VIDEO_FORMAT_RGBA) return;
        cursor.resize(w*h);
        for (uint32_t y=0;y<h;++y) {
            auto *row=SPA_MEMBER(bitmap,bitmap->offset+y*bitmap->stride,uint8_t);
            for (uint32_t x=0;x<w;++x) {
                auto *p=row+4*x;
                uint32_t r=p[bitmap->format==SPA_VIDEO_FORMAT_RGBA?0:2];
                uint32_t b=p[bitmap->format==SPA_VIDEO_FORMAT_RGBA?2:0];
                cursor[y*w+x]=(uint32_t(p[3])<<24)|(r<<16)|(uint32_t(p[1])<<8)|b;
            }
        }
        meta[2]=w;meta[3]=h;
        meta[4]=std::clamp(m->hotspot.x,0,int(w)-1);
        meta[5]=std::clamp(m->hotspot.y,0,int(h)-1);
        meta[6]=meta[6]==INT32_MAX?1:meta[6]+1;
    }
    uint32_t fourcc() const {
        switch (format.format) {
        case SPA_VIDEO_FORMAT_BGRx: return DRM_FORMAT_XRGB8888;
        case SPA_VIDEO_FORMAT_BGRA: return DRM_FORMAT_ARGB8888;
        case SPA_VIDEO_FORMAT_RGBx: return DRM_FORMAT_XBGR8888;
        case SPA_VIDEO_FORMAT_RGBA: return DRM_FORMAT_ABGR8888;
        default: return 0;
        }
    }

    std::shared_ptr<Frame> capture(const spa_data &data) {
        const auto w = format.size.width, h = format.size.height, rgb = fourcc();
        const auto &chunk = *data.chunk;
        if (!w || !h || !rgb || chunk.stride < int(4 * w)) return {};
        const size_t length = size_t(chunk.offset) + size_t(h - 1) * chunk.stride + 4 * w;
        if (data.maxsize && length > data.maxsize) return {};
        auto frame = std::make_shared<Frame>(w, h, rgb);
        if (data.type == SPA_DATA_DmaBuf) {
            const auto size = lseek(data.fd, 0, SEEK_END);
            const auto offset = uint64_t(data.mapoffset) + chunk.offset;
            if (data.fd < 0 || data.fd > INT32_MAX || size <= 0 || uint64_t(size) > UINT32_MAX ||
                data.mapoffset + uint64_t(length) > uint64_t(size)) return {};
            frame->is_dma = true;
            frame->dma = {int32_t(data.fd), uint32_t(size), uint32_t(offset),
                          uint32_t(chunk.stride), rgb, format.modifier};
        } else if (data.data) {
            if (!data.maxsize || length > data.maxsize) return {};
            frame->copy(static_cast<const uint8_t *>(data.data) + chunk.offset, chunk.stride);
        } else if (data.type == SPA_DATA_MemFd && data.fd >= 0 && data.maxsize >= length) {
            auto *mapped = mmap(nullptr, length, PROT_READ, MAP_SHARED, data.fd, data.mapoffset);
            if (mapped == MAP_FAILED) return {};
            frame->copy(static_cast<const uint8_t *>(mapped) + chunk.offset, chunk.stride);
            munmap(mapped, length);
        } else {
            return {};
        }
        return frame;
    }

    static void process(void *data) {
        auto &v=*static_cast<Video *>(data);
        pw_buffer *buffer = nullptr;
        while (auto *b=pw_stream_dequeue_buffer(v.stream)) {
            v.read_cursor(b->buffer);
            const auto *plane = b->buffer->datas;
            if (b->buffer->n_datas == 1 && plane->chunk && plane->chunk->size &&
                !(plane->chunk->flags & SPA_CHUNK_FLAG_CORRUPTED) &&
                (v.dma || plane->type != SPA_DATA_DmaBuf)) {
                if (buffer) pw_stream_queue_buffer(v.stream, buffer);
                buffer = b;
            } else {
                pw_stream_queue_buffer(v.stream, b);
            }
        }
        if (!buffer) return;
        if (!v.previous.release(v.stream)) {
            pw_stream_queue_buffer(v.stream, buffer);
            return;
        }
        auto frame = v.capture(buffer->buffer->datas[0]);
        if (!frame) {
            pw_stream_queue_buffer(v.stream, buffer);
            v.fail();
            return;
        }
        v.previous = std::exchange(v.newest, {});
        if (frame->is_dma) {
            v.newest = {buffer, frame};
        } else {
            pw_stream_queue_buffer(v.stream, buffer);
        }
        std::lock_guard lock(v.mutex);
        v.width = frame->width;
        v.height = frame->height;
        v.latest = std::move(frame);
        ++v.sequence;
        v.ready.notify_all();
    }

    bool negotiate(bool connect) {
        uint8_t buffer[2048];
        spa_pod_builder b=SPA_POD_BUILDER_INIT(buffer,sizeof(buffer));
        const spa_pod *params[2];
        unsigned count=0;
        auto format_offer = [&](bool linear) {
            spa_pod_frame frame;
            spa_pod_builder_push_object(&b, &frame, SPA_TYPE_OBJECT_Format, SPA_PARAM_EnumFormat);
            spa_pod_builder_add(&b,
                SPA_FORMAT_mediaType, SPA_POD_Id(SPA_MEDIA_TYPE_video),
                SPA_FORMAT_mediaSubtype, SPA_POD_Id(SPA_MEDIA_SUBTYPE_raw), 0);
            // Mutter creates the virtual output from the initial PipeWire format.
            // A physical screen, in contrast, supplies its own size and cadence.
            if (virtual_size.width) {
                spa_pod_builder_add(&b,
                    SPA_FORMAT_VIDEO_size, SPA_POD_Rectangle(&virtual_size),
                    SPA_FORMAT_VIDEO_maxFramerate, SPA_POD_Fraction(&virtual_rate), 0);
            }
            if (linear) {
                spa_pod_builder_add(&b, SPA_FORMAT_VIDEO_format,
                    SPA_POD_CHOICE_ENUM_Id(3, SPA_VIDEO_FORMAT_BGRx,
                        SPA_VIDEO_FORMAT_BGRx, SPA_VIDEO_FORMAT_BGRA), 0);
                // A producer offering only SHM must match the second format.
                spa_pod_builder_prop(&b, SPA_FORMAT_VIDEO_modifier, SPA_POD_PROP_FLAG_MANDATORY);
                spa_pod_builder_long(&b, DRM_FORMAT_MOD_LINEAR);
            } else {
                spa_pod_builder_add(&b, SPA_FORMAT_VIDEO_format,
                    SPA_POD_CHOICE_ENUM_Id(5, SPA_VIDEO_FORMAT_BGRx, SPA_VIDEO_FORMAT_BGRx,
                        SPA_VIDEO_FORMAT_BGRA, SPA_VIDEO_FORMAT_RGBx, SPA_VIDEO_FORMAT_RGBA), 0);
            }
            params[count++] = static_cast<spa_pod *>(spa_pod_builder_pop(&b, &frame));
        };
        if (dma) format_offer(true);
        format_offer(false);
        if (!connect) return pw_stream_update_params(stream, params, count) >= 0;
        auto flags = pw_stream_flags(PW_STREAM_FLAG_AUTOCONNECT | PW_STREAM_FLAG_MAP_BUFFERS |
                                     PW_STREAM_FLAG_DONT_RECONNECT);
        return pw_stream_connect(stream, PW_DIRECTION_INPUT, target_node, flags, params, count) >= 0;
    }

    bool open(int fd, uint32_t node, bool use_dma) {
        dma = use_dma;
        if (loop) context = pw_context_new(pw_thread_loop_get_loop(loop), nullptr, 0);
        if (!context) {close(fd);return false;}
        core = pw_context_connect_fd(context, fd, nullptr, 0);
        if (!core) return false;
        target_node = node;
        registry = pw_core_get_registry(core, PW_VERSION_REGISTRY, 0);
        if (!registry) return false;
        static const pw_registry_events registry_events = [] {
            pw_registry_events e{};
            e.version = PW_VERSION_REGISTRY_EVENTS;
            e.global_remove = removed;
            return e;
        }();
        if (pw_registry_add_listener(registry, &registry_listener, &registry_events, this) < 0) return false;
        stream = pw_stream_new(core, "VNT Remote ScreenCast", pw_properties_new(PW_KEY_MEDIA_TYPE, "Video",
            PW_KEY_MEDIA_CATEGORY, "Capture", PW_KEY_MEDIA_ROLE, "Screen", nullptr));
        if (!stream) return false;
        static const pw_stream_events events = [] {
            pw_stream_events e{};
            e.version = PW_VERSION_STREAM_EVENTS;
            e.param_changed = changed;
            e.process = process;
            e.state_changed = state;
            e.remove_buffer = remove_buffer;
            return e;
        }();
        pw_stream_add_listener(stream, &listener, &events, this);
        if (!negotiate(true)) return false;
        if (pw_thread_loop_start(loop)<0) return false;
        started=true;
        std::unique_lock lock(mutex);
        ready.wait_for(lock,std::chrono::seconds(5),[&]{return failed || sequence;});
        return !failed && sequence;
    }

    void request_shared_memory() {
        pw_thread_loop_lock(loop);
        if (dma) {
            dma = false;
            if (!negotiate(false)) fail();
        }
        pw_thread_loop_unlock(loop);
    }
};

using FrameHandle = std::shared_ptr<Frame>;
}
extern "C" Video *vnt_pw_open(int fd, uint32_t node, bool dma,
                              uint32_t width, uint32_t height, uint32_t hz) {
    init_pipewire();
    auto video=std::make_unique<Video>();
    video->virtual_size = {width, height};
    video->virtual_rate = {hz, 1};
    if (!video->open(fd,node,dma)) return nullptr;
    return video.release();
}
extern "C" void vnt_pw_close(Video *v) { delete v; }
extern "C" bool vnt_pw_size(Video *v,uint32_t *width,uint32_t *height) {
    std::lock_guard lock(v->mutex);
    *width=v->width;*height=v->height;
    return !v->failed;
}
extern "C" int vnt_pw_read(Video *v, FrameHandle **out, uint64_t *last, uint32_t *width,
                          uint32_t *height, uint32_t *fourcc, bool *dma) {
    std::unique_lock lock(v->mutex);
    v->ready.wait_for(lock,std::chrono::milliseconds(16),[&]{return v->failed || v->sequence!=*last;});
    if (v->failed) return -1;
    if (v->sequence==*last) return 0;
    *last=v->sequence;
    *width = v->width;
    *height = v->height;
    *fourcc = v->latest->fourcc;
    *dma = v->latest->is_dma;
    *out = new FrameHandle(v->latest);
    return 1;
}
extern "C" void vnt_pw_request_shared_memory(Video *v) { v->request_shared_memory(); }
extern "C" void vnt_pw_frame_release(FrameHandle *frame) { delete frame; }
extern "C" const uint8_t *vnt_pw_frame_pixels(FrameHandle *frame, size_t *size, bool bgra) {
    std::lock_guard lock((*frame)->mutex);
    const auto &pixels = (*frame)->read(bgra);
    *size = pixels.size();
    return pixels.empty() ? nullptr : pixels.data();
}
extern "C" const DmaBuf *vnt_pw_frame_dma_lock(FrameHandle *frame) {
    auto &f = **frame;
    f.mutex.lock();
    if (f.dma.fd >= 0) {
        pollfd wait{f.dma.fd, POLLIN, 0};
        if (poll(&wait, 1, 25) > 0 && (wait.revents & POLLIN)) return &f.dma;
    }
    f.mutex.unlock();
    return nullptr;
}
extern "C" void vnt_pw_frame_dma_unlock(FrameHandle *frame) { (*frame)->mutex.unlock(); }
extern "C" bool vnt_pw_cursor(Video *v,int32_t *meta,uint32_t *pixels,size_t capacity) {
    std::lock_guard lock(v->mutex);
    if (v->failed || v->cursor.empty() || v->cursor.size()>capacity) return false;
    memcpy(meta,v->meta,sizeof(v->meta));
    memcpy(pixels,v->cursor.data(),v->cursor.size()*4);
    return true;
}
