#include <pipewire/pipewire.h>
#include <spa/param/video/format-utils.h>
#include <spa/buffer/meta.h>
#include <linux/dma-buf.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <unistd.h>
#include <algorithm>
#include <chrono>
#include <condition_variable>
#include <cstring>
#include <mutex>
#include <memory>
#include <vector>

void init_pipewire();
namespace {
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
    std::vector<uint8_t> latest;
    std::vector<uint8_t> scratch;
    std::vector<uint32_t> cursor;
    int32_t meta[7]{};
    uint32_t width=0,height=0;
    uint32_t target_node=PW_ID_ANY;
    uint64_t sequence=0;
    ~Video() {
        if (started) pw_thread_loop_stop(loop);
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
    static void changed(void *data,uint32_t id,const spa_pod *param) {
        if (id!=SPA_PARAM_Format || !param) return;
        auto &v=*static_cast<Video *>(data);
        if (spa_format_video_raw_parse(param,&v.format)<0) return v.fail();
        if (!v.format.size.width || !v.format.size.height || v.format.size.width>16384 || v.format.size.height>16384) return v.fail();
        uint8_t buffer[1024];
        spa_pod_builder b=SPA_POD_BUILDER_INIT(buffer,sizeof(buffer));
        // Only the linear DRM modifier can be mapped as packed rows. Other devices use MemFd.
        int types=(1<<SPA_DATA_MemFd)|(1<<SPA_DATA_MemPtr);
        if (v.dma && spa_pod_find_prop(param,nullptr,SPA_FORMAT_VIDEO_modifier) && v.format.modifier==0) types=(1<<SPA_DATA_DmaBuf);
        constexpr int max_cursor=sizeof(spa_meta_cursor)+sizeof(spa_meta_bitmap)+256*256*4;
        const spa_pod *params[]={
            static_cast<spa_pod *>(spa_pod_builder_add_object(&b,SPA_TYPE_OBJECT_ParamBuffers,SPA_PARAM_Buffers,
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
    bool read_frame(spa_data &d) {
        const auto w=format.size.width,h=format.size.height;
        if (!d.chunk || !d.chunk->size || !w || !h || (d.chunk->flags & SPA_CHUNK_FLAG_CORRUPTED)) return true;
        auto stride=d.chunk->stride;
        if (stride<int(4*w)) return false;
        size_t length=size_t(d.chunk->offset)+size_t(h-1)*stride+4*w;
        if (d.maxsize && length>d.maxsize) return false;
        bool dmabuf=d.type==SPA_DATA_DmaBuf;
        auto *mapped=static_cast<uint8_t *>(d.data);
        if (!mapped) {
            if (d.fd<0 || (!dmabuf && d.type!=SPA_DATA_MemFd)) return false;
            mapped=static_cast<uint8_t *>(mmap(nullptr,length,PROT_READ,MAP_SHARED,d.fd,d.mapoffset));
            if (mapped==MAP_FAILED) return false;
        }
        dma_buf_sync sync{DMA_BUF_SYNC_START|DMA_BUF_SYNC_READ};
        bool readable=!dmabuf || ioctl(d.fd,DMA_BUF_IOCTL_SYNC,&sync)>=0;
        if (readable) {
            scratch.resize(size_t(w)*h*4);
            for (uint32_t y=0;y<h;++y) {
                auto *row=mapped+d.chunk->offset+size_t(y)*stride;
                auto *dest=scratch.data()+size_t(y)*w*4;
                memcpy(dest,row,w*4);
                if (format.format==SPA_VIDEO_FORMAT_RGBx || format.format==SPA_VIDEO_FORMAT_RGBA) {
                    for (uint32_t x=0;x<w;++x) std::swap(dest[x*4],dest[x*4+2]);
                }
            }
            if (dmabuf) {sync.flags=DMA_BUF_SYNC_END|DMA_BUF_SYNC_READ;ioctl(d.fd,DMA_BUF_IOCTL_SYNC,&sync);}
            std::lock_guard lock(mutex);
            latest.swap(scratch);
            width=w;height=h;
            ++sequence;
            ready.notify_all();
        }
        if (!d.data) munmap(mapped,length);
        return readable;
    }
    static void process(void *data) {
        auto &v=*static_cast<Video *>(data);
        pw_buffer *latest=nullptr;
        while (auto *b=pw_stream_dequeue_buffer(v.stream)) {
            v.read_cursor(b->buffer);
            if (b->buffer->n_datas && b->buffer->datas[0].chunk && b->buffer->datas[0].chunk->size) {
                if (latest) pw_stream_queue_buffer(v.stream,latest);
                latest=b;
            } else pw_stream_queue_buffer(v.stream,b);
        }
        if (!latest) return;
        if (!v.read_frame(latest->buffer->datas[0])) v.fail();
        pw_stream_queue_buffer(v.stream,latest);
    }
    bool open(int fd, uint32_t node,bool use_dma) {
        dma=use_dma;
        if (loop) context=pw_context_new(pw_thread_loop_get_loop(loop),nullptr,0);
        if (!context) {close(fd);return false;}
        core=pw_context_connect_fd(context,fd,nullptr,0);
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
        stream=pw_stream_new(core,"VNT Remote ScreenCast",pw_properties_new(PW_KEY_MEDIA_TYPE,"Video",PW_KEY_MEDIA_CATEGORY,"Capture",PW_KEY_MEDIA_ROLE,"Screen",nullptr));
        if (!stream) return false;
        static const pw_stream_events events=[] {
            pw_stream_events e{};e.version=PW_VERSION_STREAM_EVENTS;
            e.param_changed=changed;e.process=process;e.state_changed=state;return e;
        }();
        pw_stream_add_listener(stream,&listener,&events,this);
        uint8_t buffer[2048];
        spa_pod_builder b=SPA_POD_BUILDER_INIT(buffer,sizeof(buffer));
        const spa_pod *params[2];
        unsigned count=0;
        if (dma) {
            spa_pod_frame frame;
            spa_pod_builder_push_object(&b, &frame, SPA_TYPE_OBJECT_Format, SPA_PARAM_EnumFormat);
            spa_pod_builder_add(&b,
                SPA_FORMAT_mediaType, SPA_POD_Id(SPA_MEDIA_TYPE_video),
                SPA_FORMAT_mediaSubtype, SPA_POD_Id(SPA_MEDIA_SUBTYPE_raw),
                SPA_FORMAT_VIDEO_format, SPA_POD_CHOICE_ENUM_Id(3, SPA_VIDEO_FORMAT_BGRx,
                    SPA_VIDEO_FORMAT_BGRx, SPA_VIDEO_FORMAT_BGRA), 0);
            // A producer offering only SHM must match the second format. An optional
            // modifier would otherwise turn its ordinary buffers into DMA-BUF requests.
            spa_pod_builder_prop(&b, SPA_FORMAT_VIDEO_modifier, SPA_POD_PROP_FLAG_MANDATORY);
            spa_pod_builder_long(&b, 0); // DRM_FORMAT_MOD_LINEAR
            params[count++] = static_cast<spa_pod *>(spa_pod_builder_pop(&b, &frame));
        }
        params[count++]=static_cast<spa_pod *>(spa_pod_builder_add_object(&b,
            SPA_TYPE_OBJECT_Format,SPA_PARAM_EnumFormat,SPA_FORMAT_mediaType,SPA_POD_Id(SPA_MEDIA_TYPE_video),
            SPA_FORMAT_mediaSubtype,SPA_POD_Id(SPA_MEDIA_SUBTYPE_raw),
            SPA_FORMAT_VIDEO_format,SPA_POD_CHOICE_ENUM_Id(5,SPA_VIDEO_FORMAT_BGRx,SPA_VIDEO_FORMAT_BGRx,SPA_VIDEO_FORMAT_BGRA,SPA_VIDEO_FORMAT_RGBx,SPA_VIDEO_FORMAT_RGBA)));
        auto flags = pw_stream_flags(PW_STREAM_FLAG_AUTOCONNECT | PW_STREAM_FLAG_MAP_BUFFERS |
                                     PW_STREAM_FLAG_DONT_RECONNECT);
        if (pw_stream_connect(stream, PW_DIRECTION_INPUT, node, flags, params, count) < 0) return false;
        if (pw_thread_loop_start(loop)<0) return false;
        started=true;
        std::unique_lock lock(mutex);
        ready.wait_for(lock,std::chrono::seconds(5),[&]{return failed || sequence;});
        return !failed && sequence;
    }
};
}
extern "C" Video *vnt_pw_open(int fd,uint32_t node,bool dma) {
    init_pipewire();
    auto video=std::make_unique<Video>();
    if (!video->open(fd,node,dma)) return nullptr;
    return video.release();
}
extern "C" void vnt_pw_close(Video *v) { delete v; }
extern "C" bool vnt_pw_size(Video *v,uint32_t *width,uint32_t *height) {
    std::lock_guard lock(v->mutex);
    *width=v->width;*height=v->height;
    return !v->failed;
}
extern "C" int vnt_pw_read(Video *v,uint8_t *bytes,size_t capacity,uint64_t *last) {
    std::unique_lock lock(v->mutex);
    v->ready.wait_for(lock,std::chrono::milliseconds(16),[&]{return v->failed || v->sequence!=*last;});
    if (v->failed || capacity!=v->latest.size()) return -1;
    if (v->sequence==*last) return 0;
    memcpy(bytes,v->latest.data(),capacity);
    *last=v->sequence;
    return 1;
}
extern "C" bool vnt_pw_cursor(Video *v,int32_t *meta,uint32_t *pixels,size_t capacity) {
    std::lock_guard lock(v->mutex);
    if (v->failed || v->cursor.empty() || v->cursor.size()>capacity) return false;
    memcpy(meta,v->meta,sizeof(v->meta));
    memcpy(pixels,v->cursor.data(),v->cursor.size()*4);
    return true;
}
