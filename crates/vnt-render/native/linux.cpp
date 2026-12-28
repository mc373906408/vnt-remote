#include "video.h"
extern "C" {
#include <libavcodec/avcodec.h>
#include <libavutil/hwcontext.h>
#include <libavutil/imgutils.h>
#include <libswscale/swscale.h>
}
#include <atomic>
#include <cstdio>
#include <cstring>
#include <memory>
#include <unistd.h>

namespace {
// Three SDK leases, a pending readback, the current picture and a painter.
// AVBufferRef keeps leased storage alive across decoder teardown or resize.
struct ReadbackPool {
    static constexpr unsigned limit = 6;
    static constexpr int alignment = 64;
    const int width, height;
    std::atomic<unsigned> allocated{0};
    AVBufferPool *buffers = nullptr;

    ReadbackPool(int w, int h) : width(w), height(h) {
        int size = av_image_get_buffer_size(AV_PIX_FMT_NV12, w, h, alignment);
        if (size > 0) buffers = av_buffer_pool_init2(size, this, allocate, nullptr);
    }
    ~ReadbackPool() { av_buffer_pool_uninit(&buffers); }

    static AVBufferRef *allocate(void *opaque, size_t size) {
        auto &pool = *static_cast<ReadbackPool *>(opaque);
        if (pool.allocated.fetch_add(1) < limit) {
            if (auto *buffer = av_buffer_alloc(size)) return buffer;
        }
        --pool.allocated;
        return nullptr;
    }

    int transfer(AVFrame *dst, const AVFrame *src) {
        if (!buffers) return AVERROR(ENOMEM);
        dst->buf[0] = av_buffer_pool_get(buffers);
        if (!dst->buf[0]) return AVERROR(ENOMEM);
        dst->format = AV_PIX_FMT_NV12;
        dst->width = src->width;
        dst->height = src->height;
        int rc = av_image_fill_arrays(dst->data, dst->linesize, dst->buf[0]->data,
                                      AV_PIX_FMT_NV12, width, height, alignment);
        if (rc < 0) return rc;
        return av_hwframe_transfer_data(dst, src, 0);
    }
};

struct Picture {
    AVFrame *frame = av_frame_alloc();
    std::shared_ptr<ReadbackPool> pool;
    ~Picture() { av_frame_free(&frame); }
};

void describe_planes(const AVFrame *frame, VntFrameInfo *info) {
    for (int i = 0; i < 3; ++i) {
        info->planes[i] = frame->data[i];
        info->strides[i] = frame->linesize[i];
    }
}

struct Decoder {
    AVCodecContext *context = nullptr;
    std::shared_ptr<ReadbackPool> pool;
    AVPacket *packet = av_packet_alloc();
    AVPixelFormat surface = AV_PIX_FMT_NONE;
    ~Decoder() {
        av_packet_free(&packet);
        avcodec_free_context(&context);
    }
    bool hardware(const AVCodec *codec, AVHWDeviceType type, const char *name) {
        for (int i = 0; auto *config = avcodec_get_hw_config(codec, i); ++i) {
            if (config->device_type != type || !(config->methods & AV_CODEC_HW_CONFIG_METHOD_HW_DEVICE_CTX)) continue;
            if (av_hwdevice_ctx_create(&context->hw_device_ctx, type, name, nullptr, 0) < 0) return false;
            surface = config->pix_fmt;
            context->opaque = this;
            context->get_format = [](AVCodecContext *ctx, const AVPixelFormat *formats) {
                auto wanted = static_cast<Decoder *>(ctx->opaque)->surface;
                for (; *formats != AV_PIX_FMT_NONE; ++formats) if (*formats == wanted) return wanted;
                return AV_PIX_FMT_NONE;
            };
            return true;
        }
        return false;
    }
    bool enable_hardware(const AVCodec *codec) {
        for (int index=128; index<144; ++index) {
            char path[48];
            snprintf(path, sizeof(path), "/dev/dri/renderD%d", index);
            if (!access(path, R_OK|W_OK) && hardware(codec, AV_HWDEVICE_TYPE_VAAPI, path)) return true;
        }
        return hardware(codec, AV_HWDEVICE_TYPE_CUDA, nullptr);
    }
};
int fail(char *error, size_t capacity, int code) {
    av_strerror(code, error, capacity);
    return -1;
}
}
extern "C" void *vnt_decoder_create(const char *name, uint32_t width, uint32_t height, int hardware,
                                      void *, char *error, size_t capacity) {
    if (strcmp(name,"h264") && strcmp(name,"hevc")) {
        snprintf(error,capacity,"Linux requires H.264 or HEVC");
        return nullptr;
    }
    auto decoder = std::make_unique<Decoder>();
    auto codec = avcodec_find_decoder_by_name(name);
    if (!codec || !decoder->packet || !(decoder->context=avcodec_alloc_context3(codec))) {
        snprintf(error,capacity,"FFmpeg decoder unavailable");
        return nullptr;
    }
    auto *ctx=decoder->context;
    ctx->width=width;
    ctx->height=height;
    ctx->thread_count=hardware ? 1 : 4;
    ctx->thread_type=FF_THREAD_SLICE;
    if (hardware) ctx->extra_hw_frames = 4;
    ctx->flags |= AV_CODEC_FLAG_LOW_DELAY;
    if (hardware && !decoder->enable_hardware(codec)) {
        snprintf(error,capacity,"VA-API and NVDEC unavailable");
        return nullptr;
    }
    int result=avcodec_open2(ctx,codec,nullptr);
    if (result<0) { fail(error,capacity,result); return nullptr; }
    return decoder.release();
}
extern "C" int vnt_linux_decoder_backend(void *raw) {
    auto surface=static_cast<Decoder *>(raw)->surface;
    return surface==AV_PIX_FMT_VAAPI ? 1 : surface==AV_PIX_FMT_CUDA ? 2 : 0;
}
extern "C" void vnt_decoder_destroy(void *raw) { delete static_cast<Decoder *>(raw); }
extern "C" void vnt_decoder_reset(void *raw) { avcodec_flush_buffers(static_cast<Decoder *>(raw)->context); }
extern "C" int vnt_decoder_send(void *raw, const uint8_t *data, size_t size, int64_t pts,
                                 char *error, size_t capacity) {
    auto *d=static_cast<Decoder *>(raw);
    AVPacket *packet=nullptr;
    if (data) {
        if (!size || size>INT32_MAX-AV_INPUT_BUFFER_PADDING_SIZE) return fail(error,capacity,AVERROR(EINVAL));
        packet=d->packet;
        av_packet_unref(packet);
        int result=av_new_packet(packet,int(size));
        if (result<0) return fail(error,capacity,result);
        memcpy(packet->data,data,size);
        packet->pts=pts;
    }
    int rc=avcodec_send_packet(d->context,packet);
    if (rc==AVERROR(EAGAIN)) return 1;
    return rc<0 ? fail(error,capacity,rc) : 0;
}
extern "C" int vnt_decoder_receive(void *raw, void **out, VntFrameInfo *info, int,
                                    char *error, size_t capacity) {
    auto *d=static_cast<Decoder *>(raw);
    auto picture = std::make_unique<Picture>();
    auto *frame = picture->frame;
    if (!frame) return fail(error, capacity, AVERROR(ENOMEM));
    int rc=avcodec_receive_frame(d->context,frame);
    if (rc==AVERROR(EAGAIN)||rc==AVERROR_EOF) return 0;
    if (rc<0) return fail(error,capacity,rc);
    if (d->surface != AV_PIX_FMT_NONE) {
        if (frame->format != d->surface || !frame->hw_frames_ctx)
            return fail(error, capacity, AVERROR(EINVAL));
        auto *ctx = reinterpret_cast<const AVHWFramesContext *>(frame->hw_frames_ctx->data);
        if (ctx->width < frame->width || ctx->height < frame->height || ctx->sw_format != AV_PIX_FMT_NV12)
            return fail(error, capacity, AVERROR(ENOTSUP));
        if (!d->pool || d->pool->width != ctx->width || d->pool->height != ctx->height) {
            d->pool = std::make_shared<ReadbackPool>(ctx->width, ctx->height);
        }
        picture->pool = d->pool;
        info->format = 1;
    } else {
        if (frame->format != AV_PIX_FMT_NV12 && frame->format != AV_PIX_FMT_YUV420P &&
            frame->format != AV_PIX_FMT_YUVJ420P) return fail(error, capacity, AVERROR(ENOTSUP));
        info->format = frame->format == AV_PIX_FMT_NV12;
        describe_planes(frame, info);
    }
    info->width=info->texture_width=frame->width;
    info->height=info->texture_height=frame->height;
    info->hardware=d->surface!=AV_PIX_FMT_NONE;
    info->full_range=frame->color_range==AVCOL_RANGE_JPEG || frame->format==AV_PIX_FMT_YUVJ420P;
    info->matrix=frame->colorspace==AVCOL_SPC_BT2020_NCL ? 2 :
        (frame->colorspace==AVCOL_SPC_BT470BG || frame->colorspace==AVCOL_SPC_SMPTE170M) ? 1 : 0;
    info->transfer=frame->color_trc;
    info->primaries=frame->color_primaries;
    info->pts=frame->pts;
    *out = picture.release();
    return 1;
}
extern "C" void *vnt_linux_download(void *raw, VntFrameInfo *info, char *error, size_t capacity) {
    auto &source = *static_cast<Picture *>(raw);
    auto copy = std::make_unique<Picture>();
    int rc = copy->frame && source.pool ? source.pool->transfer(copy->frame, source.frame) : AVERROR(ENOMEM);
    if (rc < 0) {
        fail(error, capacity, rc);
        return nullptr;
    }
    describe_planes(copy->frame, info);
    return copy.release();
}
extern "C" void vnt_frame_destroy(void *raw) {
    delete static_cast<Picture *>(raw);
}
extern "C" bool vnt_linux_rgba(const VntFrameInfo *source, uint8_t *out, int width, int height) {
    auto *ctx=sws_getContext(source->width,source->height,source->format ? AV_PIX_FMT_NV12 : AV_PIX_FMT_YUV420P,
        width,height,AV_PIX_FMT_RGBA,SWS_BILINEAR,nullptr,nullptr,nullptr);
    if (!ctx) return false;
    const auto *matrix=sws_getCoefficients(source->matrix==2 ? SWS_CS_BT2020 : source->matrix==1 ? SWS_CS_ITU601 : SWS_CS_ITU709);
    int rc=sws_setColorspaceDetails(ctx,matrix,source->full_range,matrix,1,0,1<<16,1<<16);
    const uint8_t *planes[]={source->planes[0],source->planes[1],source->planes[2],nullptr};
    int pitch[]={source->strides[0],source->strides[1],source->strides[2],0};
    uint8_t *rgba[]={out,nullptr,nullptr,nullptr};
    int stride[]={width*4,0,0,0};
    if (rc>=0) rc=sws_scale(ctx,planes,pitch,0,source->height,rgba,stride);
    sws_freeContext(ctx);
    return rc==height;
}
