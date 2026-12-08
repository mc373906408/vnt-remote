#include "d3d11.hpp"
#include <thread>
extern "C" {
#include <libavcodec/avcodec.h>
#include <libavutil/hwcontext.h>
#include <libavutil/hwcontext_d3d11va.h>
}

struct PlatformFrame {
    DxHandle gpu;
    ComPtr<ID3D11Texture2D> texture;
    ComPtr<ID3D11Query> copied;
    AVFrame *source=nullptr;
    bool completed() { return !source || gpu->lost() || dx_complete(*gpu,copied.Get()); }
    void retire() { if(completed()) av_frame_free(&source); }
    ~PlatformFrame() {
        DxLock lock(gpu->mutex);
        if(completed()) {av_frame_free(&source);return;}
        // A stream can close before its GPU copy finishes. Keep the decoder's
        // source texture alive without blocking the decoder or UI thread.
        gpu->context->Flush();
        std::thread([device=gpu,query=copied,keep=texture,frame=source]() mutable {
            for(;;) { {DxLock lock(device->mutex);if(device->lost() || dx_complete(*device,query.Get())){av_frame_free(&frame);return;}}
                std::this_thread::sleep_for(std::chrono::milliseconds(1)); }
        }).detach();
    }
};
struct PlatformDecoder {
    static constexpr AVPixelFormat format=AV_PIX_FMT_D3D11;
    DxHandle gpu;
    std::vector<std::shared_ptr<PlatformFrame>> pool;
    explicit PlatformDecoder(void *raw) {
        if(!raw)throw std::runtime_error("D3D11 device is required");
        gpu=*static_cast<DxHandle *>(raw);
    }
    int create_hw(AVBufferRef **out) {
        *out=av_hwdevice_ctx_alloc(AV_HWDEVICE_TYPE_D3D11VA); if(!*out)return AVERROR(ENOMEM);
        auto context=reinterpret_cast<AVHWDeviceContext *>((*out)->data);
        auto native=static_cast<AVD3D11VADeviceContext *>(context->hwctx);
        native->device=gpu->device.Get(); native->device->AddRef();
        // FFmpeg calls these around all immediate video-context submissions.
        native->lock=DxDevice::lock;native->unlock=DxDevice::unlock;native->lock_ctx=gpu.get();
        // AVFrames can outlive the decoder and still use its hw-device callbacks.
        context->user_opaque=new DxHandle(gpu);
        context->free=[](AVHWDeviceContext *ctx){delete static_cast<DxHandle *>(ctx->user_opaque);};
        return av_hwdevice_ctx_init(*out);
    }
    void verify(AVCodecContext *) {}
    std::shared_ptr<PlatformFrame> import(AVFrame *frame,VntFrameInfo &info) {
        DxLock lock(gpu->mutex);
        auto source=reinterpret_cast<ID3D11Texture2D *>(frame->data[0]);
        auto slice=static_cast<UINT>(reinterpret_cast<uintptr_t>(frame->data[1]));
        if(!source)throw std::runtime_error("Missing D3D11 decode surface");
        D3D11_TEXTURE2D_DESC desc={};source->GetDesc(&desc);
        if(slice>=desc.ArraySize || (desc.Format!=DXGI_FORMAT_NV12 && desc.Format!=DXGI_FORMAT_P010 && desc.Format!=DXGI_FORMAT_AYUV && desc.Format!=DXGI_FORMAT_Y410))throw std::runtime_error("Unsupported D3D11 decode surface");
        std::shared_ptr<PlatformFrame> slot;
        for(auto &candidate:pool) {
            candidate->retire();
            if(candidate.use_count()==1 && candidate->completed()) {
                D3D11_TEXTURE2D_DESC old={};candidate->texture->GetDesc(&old);
                if(old.Width==desc.Width && old.Height==desc.Height && old.Format==desc.Format){slot=candidate;break;}
            }
        }
        if(!slot) {
            pool.erase(std::remove_if(pool.begin(),pool.end(),[](const auto &p){return p.use_count()==1 && p->completed();}),pool.end());
            if(pool.size()>=4)return {};
            slot=std::make_shared<PlatformFrame>();slot->gpu=gpu;slot->copied=dx_query(*gpu,D3D11_QUERY_EVENT);
            auto output=desc;output.ArraySize=1;output.MipLevels=1;output.BindFlags=D3D11_BIND_SHADER_RESOURCE;
            output.MiscFlags=0;output.CPUAccessFlags=0;output.Usage=D3D11_USAGE_DEFAULT;
            dx_check(gpu->device->CreateTexture2D(&output,nullptr,&slot->texture));pool.push_back(slot);
        }
        slot->source=av_frame_clone(frame);if(!slot->source)throw std::bad_alloc();
        // Decode, copy, and display use the same ordered D3D11 immediate context.
        // No CPU readback or per-frame CPU wait is required.
        gpu->context->CopySubresourceRegion(slot->texture.Get(),0,0,0,0,source,D3D11CalcSubresource(0,slice,desc.MipLevels),nullptr);
        gpu->context->End(slot->copied.Get());gpu->context->Flush();
        info.texture_width=desc.Width;info.texture_height=desc.Height;info.format=desc.Format==DXGI_FORMAT_Y410?9:desc.Format==DXGI_FORMAT_AYUV?6:desc.Format==DXGI_FORMAT_NV12?1:2;
        info.textures[0]=slot->texture.Get();return slot;
    }
};
#include "common.hpp"
