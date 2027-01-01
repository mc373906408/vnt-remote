// Included after the platform's GPU importer. The C ABI keeps FFmpeg layouts out of Rust.
#include <algorithm>
#include <cstring>
#include <stdexcept>
#include <string>
#include <cstdlib>
#include <chrono>
#include <thread>

struct VideoFrame {
    AVFrame *av = av_frame_alloc();
    std::shared_ptr<PlatformFrame> gpu;
    ~VideoFrame() { av_frame_free(&av); }
};

struct VideoDecoder {
    AVCodecContext *codec = nullptr;
    std::unique_ptr<PlatformDecoder> gpu;
    AVPixelFormat hardware_format = AV_PIX_FMT_NONE;
    ~VideoDecoder() { avcodec_free_context(&codec); }
};

static void error_text(char *out, size_t size, const std::string &message) {
    if (size) {
        size_t len = std::min(size - 1, message.size());
        std::memcpy(out, message.data(), len);
        out[len] = 0;
    }
}
static void check_av(int code) {
    if (code < 0) {
        char text[AV_ERROR_MAX_STRING_SIZE];
        av_strerror(code, text, sizeof(text));
        throw std::runtime_error(text);
    }
}
static AVPixelFormat select_format(AVCodecContext *ctx, const AVPixelFormat *formats) {
    auto decoder = static_cast<VideoDecoder *>(ctx->opaque);
    for (auto f = formats; *f != AV_PIX_FMT_NONE; ++f)
        if (*f == decoder->hardware_format) return *f;
    // A requested hardware session must never silently become software.
    if (decoder->hardware_format != AV_PIX_FMT_NONE) return AV_PIX_FMT_NONE;
    for (auto f = formats; *f != AV_PIX_FMT_NONE; ++f)
        if (*f == AV_PIX_FMT_YUV420P || *f == AV_PIX_FMT_YUVJ420P || *f == AV_PIX_FMT_NV12 ||
            *f == AV_PIX_FMT_P010LE || *f == AV_PIX_FMT_YUV420P10LE || *f == AV_PIX_FMT_NV24 || *f == AV_PIX_FMT_YUV444P || *f == AV_PIX_FMT_YUV444P10LE || *f == AV_PIX_FMT_P410LE) return *f;
    return AV_PIX_FMT_NONE;
}

extern "C" void *vnt_decoder_create(const char *name, uint32_t width, uint32_t height,
                                     int hardware, void *device, char *error, size_t capacity) {
    try {
#ifdef __APPLE__
        if (!hardware) throw std::runtime_error("VideoToolbox hardware decoding is required");
#endif
        if (std::getenv("VNT_VIDEO_FFMPEG_DEBUG")) av_log_set_level(AV_LOG_DEBUG);
        auto decoder = std::make_unique<VideoDecoder>();
        const char *implementation = !hardware && !std::strcmp(name, "av1") ? "libdav1d" :
                                     !std::strcmp(name, "hevc") ? "hevc" : name;
        auto codec = avcodec_find_decoder_by_name(implementation);
        if (!codec) throw std::runtime_error("Requested decoder is not included in this build");
        decoder->codec = avcodec_alloc_context3(codec);
        if (!decoder->codec) throw std::bad_alloc();
        auto ctx = decoder->codec;
        ctx->width = static_cast<int>(width);
        ctx->height = static_cast<int>(height);
        ctx->flags |= AV_CODEC_FLAG_LOW_DELAY;
        ctx->thread_count = hardware ? 1 : 0;
        ctx->thread_type = FF_THREAD_SLICE;
        ctx->apply_cropping = 0;
        ctx->pkt_timebase = AVRational{1, 1000};
        ctx->opaque = decoder.get();
        ctx->get_format = select_format;
        if (hardware) {
            decoder->gpu = std::make_unique<PlatformDecoder>(device);
            check_av(decoder->gpu->create_hw(&ctx->hw_device_ctx));
            decoder->hardware_format = decoder->gpu->format;
        }
        check_av(avcodec_open2(ctx, codec, nullptr));
        return decoder.release();
    } catch (const std::exception &e) { error_text(error, capacity, e.what()); return nullptr; }
}

extern "C" void vnt_decoder_destroy(void *decoder) { delete static_cast<VideoDecoder *>(decoder); }
extern "C" void vnt_decoder_reset(void *decoder) {
    avcodec_flush_buffers(static_cast<VideoDecoder *>(decoder)->codec);
}
extern "C" void vnt_frame_destroy(void *frame) { delete static_cast<VideoFrame *>(frame); }

extern "C" int vnt_decoder_send(void *opaque, const uint8_t *data, size_t size, int64_t pts,
                                char *error, size_t capacity) {
    try {
        if (size > 8 * 1024 * 1024) throw std::runtime_error("Compressed frame exceeds limit");
        auto decoder = static_cast<VideoDecoder *>(opaque);
        if (!data) { check_av(avcodec_send_packet(decoder->codec, nullptr)); return 0; }
        AVPacket *packet = av_packet_alloc();
        if (!packet) throw std::bad_alloc();
        int result = av_new_packet(packet, static_cast<int>(size));
        if (result >= 0) {
            std::memcpy(packet->data, data, size);
            packet->pts = pts;
            packet->dts = pts;
            result = avcodec_send_packet(decoder->codec, packet);
        }
        av_packet_free(&packet);
        if (result == AVERROR(EAGAIN)) return 1;
        check_av(result);
        return 0;
    } catch (const std::exception &e) { error_text(error, capacity, e.what()); return -1; }
}

extern "C" int vnt_decoder_receive(void *opaque, void **out, VntFrameInfo *info, int required,
                                   char *error, size_t capacity) {
    *out = nullptr;
    try {
        auto decoder = static_cast<VideoDecoder *>(opaque);
        auto frame = std::make_unique<VideoFrame>();
        if (!frame->av) throw std::bad_alloc();
        int result = avcodec_receive_frame(decoder->codec, frame->av);
        if (result == AVERROR(EAGAIN) || result == AVERROR_EOF) return 0;
        check_av(result);
        auto av = frame->av;
        if (av->width <= 0 || av->height <= 0 || av->width > 16384 || av->height > 16384 ||
            av->crop_left + av->crop_right >= static_cast<size_t>(av->width) ||
            av->crop_top + av->crop_bottom >= static_cast<size_t>(av->height))
            throw std::runtime_error("Invalid decoded frame crop or dimensions");
        *info = {};
        info->crop_x = static_cast<uint32_t>(av->crop_left);
        info->crop_y = static_cast<uint32_t>(av->crop_top);
        info->width = av->width - static_cast<uint32_t>(av->crop_left + av->crop_right);
        info->height = av->height - static_cast<uint32_t>(av->crop_top + av->crop_bottom);
        info->texture_width = av->width;
        info->texture_height = av->height;
        info->pts = av->pts;
        info->transfer = av->color_trc; info->primaries = av->color_primaries;
        info->full_range = av->color_range == AVCOL_RANGE_JPEG;
        info->matrix = av->colorspace == AVCOL_SPC_BT470BG || av->colorspace == AVCOL_SPC_SMPTE170M ? 1 :
                       av->colorspace == AVCOL_SPC_BT2020_NCL ? 2 : 0;
        if (decoder->hardware_format != AV_PIX_FMT_NONE && av->format != decoder->hardware_format)
            throw std::runtime_error("Hardware decoder returned a software frame");
        if (av->format == decoder->hardware_format) {
            decoder->gpu->verify(decoder->codec);
            frame->gpu = decoder->gpu->import(av, *info, required != 0);
            // An atlas or canvas base cannot be skipped after advancing the DPB.
            // Retain this AVFrame and retry the import outside the device lock.
            if (!frame->gpu && required) {
                const auto deadline = std::chrono::steady_clock::now() + std::chrono::milliseconds(32);
                do {
                    std::this_thread::sleep_for(std::chrono::milliseconds(1));
                    frame->gpu = decoder->gpu->import(av, *info, true);
                } while (!frame->gpu && std::chrono::steady_clock::now() < deadline);
                if (!frame->gpu) throw std::runtime_error("Canvas GPU copy pool exhausted");
            }
            // A standalone video picture can still be superseded.
            if (!frame->gpu) return 2;
            info->hardware = 1;
            // Both native copy pools retain the source until GPU completion;
            // presentation owns an independent texture lease.
            av_frame_unref(av);
        } else {
            switch (av->format) {
            case AV_PIX_FMT_YUV420P: case AV_PIX_FMT_YUVJ420P: info->format = 0; break;
            case AV_PIX_FMT_NV12: info->format = 1; break;
            case AV_PIX_FMT_NV24: info->format = 4; break;
            case AV_PIX_FMT_YUV444P: info->format = 5; break;
            case AV_PIX_FMT_P410LE: info->format = 7; break;
            case AV_PIX_FMT_YUV444P10LE: info->format = 8; break;
            case AV_PIX_FMT_P010LE: info->format = 2; break;
            case AV_PIX_FMT_YUV420P10LE: info->format = 3; break;
            default: throw std::runtime_error("Unsupported decoded pixel format");
            }
            for (int i = 0; i < 3; ++i) { info->planes[i] = av->data[i]; info->strides[i] = av->linesize[i]; }
        }
        *out = frame.release();
        return 1;
    } catch (const std::exception &e) { error_text(error, capacity, e.what()); return -1; }
}
