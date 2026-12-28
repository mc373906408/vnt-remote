#include <pipewire/pipewire.h>
#include <spa/param/audio/format-utils.h>
#include <algorithm>
#include <array>
#include <chrono>
#include <cstring>
#include <memory>
#include <mutex>

void init_pipewire() {
    static std::once_flag once;
    std::call_once(once, []{ pw_init(nullptr, nullptr); });
}
namespace {
using Clock = std::chrono::steady_clock;
struct Audio {
    pw_loop *loop = pw_loop_new(nullptr);
    pw_stream *stream = nullptr;
    bool playback = false;
    bool failed = false;
    bool connected = false;
    std::array<float, 4800 * 2> samples{};
    size_t used = 0;
    ~Audio() {
        if (stream) pw_stream_destroy(stream);
        if (loop) pw_loop_destroy(loop);
    }
    void push(const float *source, size_t n) {
        n = std::min(n, samples.size());
        if (n + used > samples.size()) {
            size_t keep = samples.size() - n;
            memmove(samples.data(), samples.data() + used - keep, keep * sizeof(float));
            used = keep;
        }
        memcpy(samples.data() + used, source, n * sizeof(float));
        used += n;
    }
    size_t pop(float *out, size_t n) {
        size_t count = std::min(n, used);
        memcpy(out, samples.data(), count * sizeof(float));
        used -= count;
        memmove(samples.data(), samples.data()+count, used*sizeof(float));
        return count;
    }
    static void process(void *data) {
        auto &a = *static_cast<Audio *>(data);
        auto *b = pw_stream_dequeue_buffer(a.stream);
        if (!b) return;
        auto &plane = b->buffer->datas[0];
        auto *chunk = plane.chunk;
        auto *bytes = static_cast<uint8_t *>(plane.data);
        if (!bytes || !chunk) a.failed = true;
        else if (a.playback) {
            size_t frames = std::min<size_t>(b->requested ? b->requested : 480, plane.maxsize/8);
            size_t read = a.pop(reinterpret_cast<float *>(bytes), frames*2);
            memset(bytes+read*4,0,frames*8-read*4);
            chunk->offset=0;
            chunk->size=frames*8;
            chunk->stride=8;
            b->size=frames;
        } else if (chunk->offset <= plane.maxsize && chunk->size <= plane.maxsize-chunk->offset) {
            a.push(reinterpret_cast<const float *>(bytes+chunk->offset), chunk->size/8*2);
        }
        pw_stream_queue_buffer(a.stream,b);
    }
    static void state(void *data,pw_stream_state, pw_stream_state current,const char *) {
        auto &a = *static_cast<Audio *>(data);
        if (current==PW_STREAM_STATE_STREAMING) a.connected=true;
        if (current==PW_STREAM_STATE_ERROR || (a.connected && current==PW_STREAM_STATE_UNCONNECTED)) a.failed=true;
    }
    bool pump(int ms) {
        pw_loop_enter(loop);
        int result = pw_loop_iterate(loop,ms);
        pw_loop_leave(loop);
        return (result>=0 || result==-EINTR) && !failed;
    }
    bool open(bool output,const char *target) {
        if (!loop) return false;
        playback=output;
        static const pw_stream_events events=[] {
            pw_stream_events e{};
            e.version=PW_VERSION_STREAM_EVENTS;
            e.process=process;
            e.state_changed=state;
            return e;
        }();
        auto *props=pw_properties_new(PW_KEY_MEDIA_TYPE,"Audio",PW_KEY_MEDIA_CATEGORY,output ? "Playback":"Capture",
            PW_KEY_MEDIA_ROLE,"Communication",PW_KEY_NODE_LATENCY,"480/48000",nullptr);
        // Target monitor ports on the playback sink. A missing sink must never select a microphone.
        if (!output) pw_properties_set(props,PW_KEY_STREAM_CAPTURE_SINK,"true");
        if (target && *target) pw_properties_set(props,PW_KEY_TARGET_OBJECT,target);
        stream=pw_stream_new_simple(loop,output?"VNT Remote playback":"VNT Remote monitor",props,&events,this);
        if (!stream) return false;
        uint8_t buffer[512];
        spa_pod_builder builder=SPA_POD_BUILDER_INIT(buffer,sizeof(buffer));
        spa_audio_info_raw format{};
        format.format=SPA_AUDIO_FORMAT_F32;
        format.rate=48000;
        format.channels=2;
        format.position[0]=SPA_AUDIO_CHANNEL_FL;
        format.position[1]=SPA_AUDIO_CHANNEL_FR;
        const spa_pod *params[]={spa_format_audio_raw_build(&builder,SPA_PARAM_EnumFormat,&format)};
        if (pw_stream_connect(stream,output ? PW_DIRECTION_OUTPUT:PW_DIRECTION_INPUT,PW_ID_ANY,
            pw_stream_flags(PW_STREAM_FLAG_AUTOCONNECT|PW_STREAM_FLAG_MAP_BUFFERS),params,1)<0) return false;
        auto until=Clock::now()+std::chrono::seconds(2);
        while (!connected && Clock::now()<until) if (!pump(20)) return false;
        return connected;
    }
};
struct Devices {
    void (*emit)(void *,const char *,const char *);
    void *data;
    int seq=0;
    bool done=false;
    static void global(void *data,uint32_t, uint32_t,const char *type,uint32_t,const spa_dict *props) {
        if (!props || strcmp(type,PW_TYPE_INTERFACE_Node)) return;
        auto *media=spa_dict_lookup(props,PW_KEY_MEDIA_CLASS);
        auto *name=spa_dict_lookup(props,PW_KEY_NODE_NAME);
        auto *desc=spa_dict_lookup(props,PW_KEY_NODE_DESCRIPTION);
        if (media && !strcmp(media,"Audio/Sink") && name) {
            auto &d=*static_cast<Devices *>(data);
            d.emit(d.data,name,desc?desc:name);
        }
    }
};
}
extern "C" bool vnt_pw_devices(void (*emit)(void *, const char *, const char *),void *out) {
    init_pipewire();
    auto *loop=pw_loop_new(nullptr);
    if (!loop) return false;
    auto *ctx=pw_context_new(loop,nullptr,0);
    auto *core=ctx?pw_context_connect(ctx,nullptr,0):nullptr;
    auto *registry=core?pw_core_get_registry(core,PW_VERSION_REGISTRY,0):nullptr;
    Devices devices{emit,out};
    if (registry) {
        spa_hook observer{},listener{};
        pw_registry_events events{};
        events.version=PW_VERSION_REGISTRY_EVENTS;
        events.global=Devices::global;
        pw_core_events core_events{};
        core_events.version=PW_VERSION_CORE_EVENTS;
        core_events.done=[](void *data,uint32_t,int seq){
            auto &d=*static_cast<Devices *>(data);
            if (seq==d.seq) d.done=true;
        };
        pw_core_add_listener(core,&listener,&core_events,&devices);
        pw_registry_add_listener(registry,&observer,&events,&devices);
        devices.seq=pw_core_sync(core,PW_ID_CORE,0);
        pw_loop_enter(loop);
        auto until=Clock::now()+std::chrono::seconds(1);
        while (!devices.done && Clock::now()<until && pw_loop_iterate(loop,20)>=0) {}
        pw_loop_leave(loop);
        spa_hook_remove(&observer);
        spa_hook_remove(&listener);
        pw_proxy_destroy(reinterpret_cast<pw_proxy *>(registry));
    }
    if (core) pw_core_disconnect(core);
    if (ctx) pw_context_destroy(ctx);
    pw_loop_destroy(loop);
    return devices.done;
}
extern "C" Audio *vnt_pw_audio_open(bool output,const char *target) {
    init_pipewire();
    auto audio=std::make_unique<Audio>();
    if (!audio->open(output,target)) return nullptr;
    return audio.release();
}
extern "C" void vnt_pw_audio_close(Audio *audio) { delete audio; }
extern "C" int vnt_pw_audio_read(Audio *a,float *out,size_t frames) {
    if (a->used<frames*2 && !a->pump(15)) return -1;
    return int(a->pop(out,frames*2)/2);
}
extern "C" bool vnt_pw_audio_write(Audio *a,const float *samples,size_t frames) {
    a->push(samples,frames*2);
    auto until=Clock::now()+std::chrono::milliseconds(40);
    do {
        if (!a->pump(10)) return false;
    } while (a->used>960 && Clock::now()<until);
    return true;
}
