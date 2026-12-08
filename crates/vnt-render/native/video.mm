#include "metal.hpp"
#import <Metal/Metal.h>
#import <CoreVideo/CoreVideo.h>
#import <AppKit/AppKit.h>
#import <QuartzCore/CAMetalLayer.h>
#import <objc/runtime.h>
#include <memory>
#include <stdexcept>
extern "C" {
#include <libavcodec/avcodec.h>
#include <libavutil/hwcontext.h>
#include <libavcodec/videotoolbox.h>
}

struct MetalSlot {
    id<MTLTexture> y,uv;
};
struct PlatformFrame { std::shared_ptr<MetalSlot> slot; };
struct MetalSource {
    CVPixelBufferRef pixel;
    CVMetalTextureRef y=nullptr,uv=nullptr;
    explicit MetalSource(CVPixelBufferRef p):pixel(CVPixelBufferRetain(p)) {}
    ~MetalSource(){if(y)CFRelease(y);if(uv)CFRelease(uv);CVPixelBufferRelease(pixel);}
};
struct PlatformDecoder {
    static constexpr AVPixelFormat format = AV_PIX_FMT_VIDEOTOOLBOX;
    MetalHandle gpu;
    std::array<std::shared_ptr<MetalSlot>,4> slots;
    CVMetalTextureCacheRef cache = nullptr;
    explicit PlatformDecoder(void *raw):gpu(*static_cast<MetalHandle *>(raw)) {
        if (CVMetalTextureCacheCreate(kCFAllocatorDefault, nullptr,
            gpu->device, nullptr, &cache) != kCVReturnSuccess)
            throw std::runtime_error("Cannot create Metal video texture cache");
    }
    ~PlatformDecoder() { if (cache) CFRelease(cache); }
    int create_hw(AVBufferRef **out) { return av_hwdevice_ctx_create(out, AV_HWDEVICE_TYPE_VIDEOTOOLBOX, nullptr, nullptr, 0); }
    // The pinned FFmpeg recipe requires hardware in VTDecompressionSessionCreate.
    // Do not access FFmpeg's private VTContext or assume hwaccel_context is populated.
    void verify(AVCodecContext *) {}
    std::shared_ptr<PlatformFrame> import(AVFrame *frame, VntFrameInfo &info) {
        @autoreleasepool {
        auto pixel = reinterpret_cast<CVPixelBufferRef>(frame->data[3]);
        const auto format = CVPixelBufferGetPixelFormatType(pixel);
        const bool full_ten = format == kCVPixelFormatType_444YpCbCr10BiPlanarVideoRange || format == kCVPixelFormatType_444YpCbCr10BiPlanarFullRange;
        const bool full = full_ten || format == kCVPixelFormatType_444YpCbCr8BiPlanarVideoRange || format == kCVPixelFormatType_444YpCbCr8BiPlanarFullRange;
        const bool ten = full_ten || format == kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange ||
                         format == kCVPixelFormatType_420YpCbCr10BiPlanarFullRange;
        if (!ten && !full && format != kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange &&
            format != kCVPixelFormatType_420YpCbCr8BiPlanarFullRange)
            throw std::runtime_error("Unsupported VideoToolbox pixel format");
        // Slots remain leased by the copy command and by the displayed frame.
        // Exhaustion drops presentation only; FFmpeg's reference chain continues.
        std::shared_ptr<MetalSlot> slot;
        for(auto &candidate:slots) {
            if(!candidate) candidate=std::make_shared<MetalSlot>();
            if(candidate.use_count()==1){slot=candidate;break;}
        }
        if(!slot)return nullptr;
        auto source=std::make_shared<MetalSource>(pixel);
        size_t w = CVPixelBufferGetWidthOfPlane(pixel, 0), h = CVPixelBufferGetHeightOfPlane(pixel, 0);
        if (CVMetalTextureCacheCreateTextureFromImage(kCFAllocatorDefault, cache, pixel, nullptr,
            ten ? MTLPixelFormatR16Unorm : MTLPixelFormatR8Unorm, w, h, 0, &source->y) != kCVReturnSuccess ||
            CVMetalTextureCacheCreateTextureFromImage(kCFAllocatorDefault, cache, pixel, nullptr,
            ten ? MTLPixelFormatRG16Unorm : MTLPixelFormatRG8Unorm,
            CVPixelBufferGetWidthOfPlane(pixel, 1), CVPixelBufferGetHeightOfPlane(pixel, 1), 1, &source->uv) != kCVReturnSuccess)
            throw std::runtime_error("Cannot map VideoToolbox output into Metal textures");
        auto y=CVMetalTextureGetTexture(source->y),uv=CVMetalTextureGetTexture(source->uv);
        if(!slot->y || slot->y.width!=w || slot->y.height!=h || slot->y.pixelFormat!=y.pixelFormat || slot->uv.width!=uv.width || slot->uv.height!=uv.height) {
            slot->y=metal_texture(gpu->device,y.pixelFormat,w,h,MTLStorageModePrivate);
            slot->uv=metal_texture(gpu->device,uv.pixelFormat,uv.width,uv.height,MTLStorageModePrivate);
        }
        auto device=gpu;
        {std::lock_guard<std::mutex> lock(gpu->mutex);
         metal_check(!gpu->lost,"Metal device lost");auto command=[gpu->queue commandBuffer];
         metal_check(command!=nil,"Cannot create Metal copy command");auto blit=[command blitCommandEncoder];
         metal_check(blit!=nil,"Cannot create Metal copy encoder");
         [blit copyFromTexture:y sourceSlice:0 sourceLevel:0 sourceOrigin:MTLOriginMake(0,0,0) sourceSize:MTLSizeMake(w,h,1) toTexture:slot->y destinationSlice:0 destinationLevel:0 destinationOrigin:MTLOriginMake(0,0,0)];
         [blit copyFromTexture:uv sourceSlice:0 sourceLevel:0 sourceOrigin:MTLOriginMake(0,0,0) sourceSize:MTLSizeMake(uv.width,uv.height,1) toTexture:slot->uv destinationSlice:0 destinationLevel:0 destinationOrigin:MTLOriginMake(0,0,0)];
         [blit endEncoding];
         [command addCompletedHandler:^(id<MTLCommandBuffer> b){(void)source;(void)slot;if(b.status==MTLCommandBufferStatusError)device->lost=true;}];
         [command commit];}
        auto result=std::make_shared<PlatformFrame>();result->slot=slot;
        info.texture_width = static_cast<uint32_t>(w); info.texture_height = static_cast<uint32_t>(h);
        info.format = full_ten ? 7 : full ? 4 : ten ? 2 : 1;
        info.textures[0] = (__bridge void *)slot->y;
        info.textures[1] = (__bridge void *)slot->uv;
        // The completion closure owns the mapped planes until the copy ends;
        // the cache must not keep reference-frame CVPixelBuffers after that.
        CVMetalTextureCacheFlush(cache,0);
        return result;
        }
    }
};
#include "common.hpp"

static char hdr_key, observer_key;
extern "C" bool vnt_video_layer_hdr_supported(void *raw) {
    return [objc_getAssociatedObject((__bridge id)raw,&hdr_key) boolValue];
}
static void update_hdr(NSView *view) {
    NSScreen *screen=view.window.screen ?: NSScreen.mainScreen;
    objc_setAssociatedObject(view.layer,&hdr_key,@(screen.maximumPotentialExtendedDynamicRangeColorComponentValue>1),OBJC_ASSOCIATION_RETAIN);
}
// Only called on the AppKit main thread. The returned retained view is owned by Rust.
extern "C" void *vnt_video_view_create(void *parent) {
    NSView *root = (__bridge NSView *)parent;
    NSView *view = [[NSView alloc] initWithFrame:root.bounds];
    view.wantsLayer = YES;
    view.layer = [CAMetalLayer layer];
    view.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
    [root addSubview:view positioned:NSWindowBelow relativeTo:nil];
    update_hdr(view);
    __weak NSView *weakView=view;
    id observer=[[NSNotificationCenter defaultCenter] addObserverForName:NSWindowDidChangeScreenNotification object:view.window queue:NSOperationQueue.mainQueue usingBlock:^(NSNotification *note){(void)note;NSView *strong=weakView;if(strong)update_hdr(strong);}];
    objc_setAssociatedObject(view,&observer_key,observer,OBJC_ASSOCIATION_RETAIN);
    return (__bridge_retained void *)view;
}
extern "C" void *vnt_video_view_layer(void *raw) {
    NSView *view=(__bridge NSView *)raw;update_hdr(view);
    return (__bridge void *)view.layer;
}
extern "C" void vnt_video_view_destroy(void *raw) {
    NSView *view = (__bridge_transfer NSView *)raw;
    id observer=objc_getAssociatedObject(view,&observer_key);
    if(observer)[[NSNotificationCenter defaultCenter] removeObserver:observer];
    [view removeFromSuperview];
}
