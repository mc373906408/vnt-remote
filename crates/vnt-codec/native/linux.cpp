// FFmpeg owns the hardware device and target surfaces for each host video worker.
#include "linux_cuda.hpp"
#include "linux_va.hpp"
extern "C" {
#include <libavcodec/avcodec.h>
}
#include <cstdio>
#include <unistd.h>

namespace {
enum Backend { Vaapi = 1, Nvenc = 2, X264 = 3 };
struct Encoder {
    AVCodecContext *ctx = nullptr;
    AVFrame *input = av_frame_alloc();
    AVPacket *packet = av_packet_alloc();
    std::unique_ptr<Converter> converter;
    ~Encoder() {
        converter.reset();
        av_packet_free(&packet);
        av_frame_free(&input);
        avcodec_free_context(&ctx);
    }
    void set_rate(int kbps) {
        ctx->bit_rate = int64_t(kbps) * 1000;
        ctx->rc_max_rate = ctx->bit_rate;
        ctx->rc_buffer_size = int(ctx->bit_rate * 2 / ctx->framerate.num);
    }
    bool init_gpu(Backend backend, const char *device) {
        AVBufferRef *ref = nullptr;
        auto type = backend == Vaapi ? AV_HWDEVICE_TYPE_VAAPI : AV_HWDEVICE_TYPE_CUDA;
        if (av_hwdevice_ctx_create(&ref, type, device, nullptr, 0) < 0) return false;
        ctx->hw_frames_ctx = av_hwframe_ctx_alloc(ref);
        av_buffer_unref(&ref);
        if (!ctx->hw_frames_ctx) return false;
        auto *pool = reinterpret_cast<AVHWFramesContext *>(ctx->hw_frames_ctx->data);
        ctx->pix_fmt = backend == Vaapi ? AV_PIX_FMT_VAAPI : AV_PIX_FMT_CUDA;
        pool->format = ctx->pix_fmt;
        pool->sw_format = AV_PIX_FMT_NV12;
        pool->width = ctx->width;
        pool->height = ctx->height;
        pool->initial_pool_size = backend == Vaapi ? 5 : 0;
        if (av_hwframe_ctx_init(ctx->hw_frames_ctx) < 0) return false;
        auto *hw = pool->device_ctx->hwctx;
        if (backend == Vaapi) {
            auto va = std::make_unique<VaConverter>(static_cast<AVVAAPIDeviceContext *>(hw)->display, device);
            if (!va->init(ctx->width, ctx->height)) return false;
            converter = std::move(va);
        } else {
            auto cuda = std::make_unique<CudaConverter>(static_cast<AVCUDADeviceContext *>(hw));
            if (!cuda->init()) return false;
            converter = std::move(cuda);
        }
        return true;
    }
    bool init(Backend backend, bool hevc, const char *device, int width, int height, int fps, int kbps, int gop) {
        const char *name = "libx264";
        if (backend == Vaapi) name = hevc ? "hevc_vaapi" : "h264_vaapi";
        if (backend == Nvenc) name = hevc ? "hevc_nvenc" : "h264_nvenc";
        auto *codec = avcodec_find_encoder_by_name(name);
        if (!codec || !input || !packet || (hevc && backend == X264)) return false;
        ctx = avcodec_alloc_context3(codec);
        if (!ctx) return false;
        ctx->width = width;
        ctx->height = height;
        ctx->framerate = {fps, 1};
        ctx->time_base = {1, 1000};
        ctx->gop_size = gop;
        ctx->max_b_frames = 0;
        set_rate(kbps);
        ctx->flags |= AV_CODEC_FLAG_LOW_DELAY;
        ctx->colorspace = AVCOL_SPC_BT709;
        ctx->color_primaries = AVCOL_PRI_BT709;
        ctx->color_trc = AVCOL_TRC_BT709;
        ctx->color_range = AVCOL_RANGE_MPEG;
        AVDictionary *opts = nullptr;
        if (backend != X264 && !init_gpu(backend, device)) return false;
        if (backend == Vaapi) {
            av_dict_set(&opts, "async_depth", "1", 0);
        } else if (backend == Nvenc) {
            av_dict_set(&opts, "preset", "p3", 0);
            av_dict_set(&opts, "tune", "ull", 0);
            av_dict_set(&opts, "rc", "cbr", 0);
            av_dict_set(&opts, "zerolatency", "1", 0);
            av_dict_set(&opts, "delay", "0", 0);
            av_dict_set(&opts, "forced-idr", "1", 0);
        } else {
            ctx->pix_fmt = AV_PIX_FMT_NV12;
            av_dict_set(&opts, "preset", "ultrafast", 0);
            av_dict_set(&opts, "tune", "zerolatency", 0);
            av_dict_set(&opts, "forced-idr", "1", 0);
        }
        int rc = avcodec_open2(ctx, codec, &opts);
        av_dict_free(&opts);
        return rc >= 0;
    }
};
}

extern "C" Encoder *vnt_linux_encoder_create(bool hevc, int width, int height, int fps, int kbps,
                                               int gop, bool software, int *backend) {
    if (software) {
        auto cpu = std::make_unique<Encoder>();
        if (!cpu->init(X264, hevc, nullptr, width, height, fps, kbps, gop)) return nullptr;
        *backend = X264;
        return cpu.release();
    }
    for (int index = 128; index < 144; ++index) {
        char path[48];
        snprintf(path, sizeof(path), "/dev/dri/renderD%d", index);
        if (access(path, R_OK | W_OK)) continue;
        auto va = std::make_unique<Encoder>();
        if (va->init(Vaapi, hevc, path, width, height, fps, kbps, gop)) {
            *backend = Vaapi;
            return va.release();
        }
    }
    auto nv = std::make_unique<Encoder>();
    if (!nv->init(Nvenc, hevc, "0", width, height, fps, kbps, gop)) return nullptr;
    *backend = Nvenc;
    return nv.release();
}
extern "C" void vnt_linux_encoder_destroy(Encoder *e) { delete e; }
extern "C" bool vnt_linux_encoder_update_rate(Encoder *e, int kbps) {
    if (e->ctx->pix_fmt == AV_PIX_FMT_VAAPI) return false;
    e->set_rate(kbps);
    return true;
}

// No codec state is advanced here. Release the capture lease before submitting
// the independently owned GPU frame, including on a failed import.
extern "C" bool vnt_linux_prepare(Encoder *e, const Input *source) {
    if (!e->converter || !source || !source->valid()) return false;
    av_frame_unref(e->input);
    if (av_hwframe_get_buffer(e->ctx->hw_frames_ctx, e->input, 0) < 0) return false;
    if (e->converter->prepare(*source, e->input)) return true;
    av_frame_unref(e->input);
    return false;
}
extern "C" int vnt_linux_encode(Encoder *e, const uint8_t *nv12, int64_t pts, bool idr) {
    auto *c = e->ctx;
    AVFrame software{};
    AVFrame *frame = e->input;
    if (!e->converter) {
        if (!nv12) return AVERROR(EINVAL);
        frame = &software;
        frame->format = AV_PIX_FMT_NV12;
        frame->width = c->width;
        frame->height = c->height;
        frame->data[0] = const_cast<uint8_t *>(nv12);
        frame->data[1] = frame->data[0] + c->width * c->height;
        frame->linesize[0] = frame->linesize[1] = c->width;
    } else if (nv12 || !frame->hw_frames_ctx) {
        return AVERROR(EINVAL);
    }
    frame->pts = pts;
    frame->pict_type = idr ? AV_PICTURE_TYPE_I : AV_PICTURE_TYPE_NONE;
    frame->color_range = c->color_range;
    frame->colorspace = c->colorspace;
    frame->color_primaries = c->color_primaries;
    frame->color_trc = c->color_trc;
    int result = avcodec_send_frame(c, frame);
    av_frame_unref(e->input);
    return result;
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
