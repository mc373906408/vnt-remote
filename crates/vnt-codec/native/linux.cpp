// FFmpeg owns the hardware contexts. One encoder lives on one host video worker.
extern "C" {
#include <libavcodec/avcodec.h>
#include <libavutil/hwcontext.h>
#include <libavutil/opt.h>
}
#include <memory>
#include <cstdio>
#include <cstring>

namespace {
struct Encoder {
    AVCodecContext *ctx = nullptr;
    AVFrame *input = av_frame_alloc();
    AVPacket *packet = av_packet_alloc();
    ~Encoder() {
        av_packet_free(&packet);
        av_frame_free(&input);
        avcodec_free_context(&ctx);
    }
    void set_rate(int kbps) {
        ctx->bit_rate = int64_t(kbps) * 1000;
        ctx->rc_max_rate = ctx->bit_rate;
        ctx->rc_buffer_size = int(ctx->bit_rate * 2 / ctx->framerate.num);
    }
    bool init(const char *name, const char *device, int width, int height, int fps, int kbps, int gop) {
        auto *codec = avcodec_find_encoder_by_name(name);
        if (!codec || !input || !packet) return false;
        ctx = avcodec_alloc_context3(codec);
        if (!ctx) return false;
        ctx->width = width;
        ctx->height = height;
        ctx->framerate = {fps,1};
        ctx->time_base = {1,1000};
        ctx->gop_size = gop;
        ctx->max_b_frames = 0;
        set_rate(kbps);
        ctx->flags |= AV_CODEC_FLAG_LOW_DELAY;
        ctx->colorspace = AVCOL_SPC_BT709;
        ctx->color_primaries = AVCOL_PRI_BT709;
        ctx->color_trc = AVCOL_TRC_BT709;
        ctx->color_range = AVCOL_RANGE_MPEG;
        AVDictionary *opts = nullptr;
        if (device) {
            AVBufferRef *va = nullptr;
            if (av_hwdevice_ctx_create(&va, AV_HWDEVICE_TYPE_VAAPI, device, nullptr, 0) < 0) return false;
            ctx->hw_frames_ctx = av_hwframe_ctx_alloc(va);
            av_buffer_unref(&va);
            if (!ctx->hw_frames_ctx) return false;
            auto *pool = reinterpret_cast<AVHWFramesContext *>(ctx->hw_frames_ctx->data);
            pool->format = AV_PIX_FMT_VAAPI;
            pool->sw_format = AV_PIX_FMT_NV12;
            pool->width = width;
            pool->height = height;
            pool->initial_pool_size = 5;
            if (av_hwframe_ctx_init(ctx->hw_frames_ctx) < 0) return false;
            ctx->pix_fmt = AV_PIX_FMT_VAAPI;
            av_dict_set(&opts, "async_depth", "1", 0);
        } else {
            ctx->pix_fmt = AV_PIX_FMT_NV12;
            av_dict_set(&opts, "preset", "p3", 0);
            av_dict_set(&opts, "tune", "ull", 0);
            av_dict_set(&opts, "rc", "cbr", 0);
            av_dict_set(&opts, "zerolatency", "1", 0);
            av_dict_set(&opts, "delay", "0", 0);
            av_dict_set(&opts, "forced-idr", "1", 0);
        }
        int rc = avcodec_open2(ctx, codec, &opts);
        av_dict_free(&opts);
        return rc >= 0;
    }
};
}
extern "C" Encoder *vnt_linux_encoder_create(bool hevc, int width, int height, int fps, int kbps,
                                               int gop, int *backend) {
    for (int index=128; index<144; ++index) {
        char path[48];
        snprintf(path, sizeof(path), "/dev/dri/renderD%d", index);
        if (auto *file = fopen(path, "rb")) fclose(file);
        else continue;
        auto va = std::make_unique<Encoder>();
        if (va->init(hevc ? "hevc_vaapi" : "h264_vaapi", path, width, height, fps, kbps, gop)) {
            *backend = 1;
            return va.release();
        }
    }
    auto nv = std::make_unique<Encoder>();
    if (!nv->init(hevc ? "hevc_nvenc" : "h264_nvenc", nullptr, width, height, fps, kbps, gop)) return nullptr;
    *backend = 2;
    return nv.release();
}
extern "C" void vnt_linux_encoder_destroy(Encoder *e) { delete e; }
extern "C" bool vnt_linux_encoder_update_rate(Encoder *e, int kbps) {
    // FFmpeg's NVENC wrapper picks up these CBR fields before submitting the
    // next picture and requests an IDR. VA-API needs a new rate-control context.
    if (e->ctx->pix_fmt != AV_PIX_FMT_NV12) return false;
    e->set_rate(kbps);
    return true;
}
extern "C" int vnt_linux_encode(Encoder *e, const uint8_t *nv12, int64_t pts, bool idr) {
    auto *c = e->ctx;
    AVFrame src{};
    src.format = AV_PIX_FMT_NV12;
    src.width = c->width;
    src.height = c->height;
    src.data[0] = const_cast<uint8_t *>(nv12);
    src.data[1] = src.data[0] + c->width * c->height;
    src.linesize[0] = src.linesize[1] = c->width;
    AVFrame *frame = &src;
    if (c->hw_frames_ctx) {
        frame = e->input;
        av_frame_unref(frame);
        int code = av_hwframe_get_buffer(c->hw_frames_ctx, frame, 0);
        if (code < 0) return code;
        code = av_hwframe_transfer_data(frame, &src, 0);
        if (code < 0) return code;
    }
    frame->pts = pts;
    frame->pict_type = idr ? AV_PICTURE_TYPE_I : AV_PICTURE_TYPE_NONE;
    frame->color_range = c->color_range;
    frame->colorspace = c->colorspace;
    return avcodec_send_frame(c, frame);
}
extern "C" int vnt_linux_packet(Encoder *e, const uint8_t **data, int64_t *pts, bool *keyframe) {
    av_packet_unref(e->packet);
    int rc = avcodec_receive_packet(e->ctx, e->packet);
    if (rc == AVERROR(EAGAIN) || rc == AVERROR_EOF) return 0;
    if (rc < 0) return rc;
    *data = e->packet->data;
    *pts = e->packet->pts;
    *keyframe = (e->packet->flags & AV_PKT_FLAG_KEY) != 0;
    return e->packet->size;
}
