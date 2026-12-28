// Included after DxPainter so software uploads and HDR normalization share its shader.
using CanvasTexture = ComPtr<ID3D11Texture2D>;
using CanvasLease = std::shared_ptr<CanvasTexture>;

struct DxCanvas {
    DxHandle gpu;
    std::unique_ptr<DxPainter> painter;
    std::vector<CanvasLease> pool;
    explicit DxCanvas(DxHandle device) : gpu(std::move(device)) {}

    CanvasLease acquire(UINT width, UINT height, DXGI_FORMAT format) {
        for (auto &slot : pool) {
            if (slot.use_count()!=1) continue;
            D3D11_TEXTURE2D_DESC old{};
            slot->Get()->GetDesc(&old);
            if (old.Width == width && old.Height == height && old.Format == format) return slot;
        }
        auto slot = std::make_shared<CanvasTexture>();
        D3D11_TEXTURE2D_DESC d{};
        d.Width=width; d.Height=height; d.Format=format;
        d.SampleDesc.Count=d.MipLevels=d.ArraySize=1;
        d.BindFlags=D3D11_BIND_SHADER_RESOURCE;
        if (format!=DXGI_FORMAT_NV12 && format!=DXGI_FORMAT_P010) d.BindFlags|=D3D11_BIND_RENDER_TARGET;
        dx_check(gpu->device->CreateTexture2D(&d,nullptr,slot->GetAddressOf()));
        // The immediate context orders all reads before reuse. A held window or
        // preview owns its own lease, even across a decoder or device reset.
        if (pool.size() == 6) pool.erase(pool.begin());
        pool.push_back(slot);
        return slot;
    }

    CanvasLease surface(const VntFrameInfo &f, DXGI_FORMAT format, unsigned pass) {
        auto slot = acquire(f.width,f.height,format);
        auto texture = slot->Get();
        if (format==DXGI_FORMAT_NV12 || format==DXGI_FORMAT_P010) {
            if (f.hardware) {
                D3D11_BOX box{f.crop_x,f.crop_y,0,f.crop_x+f.width,f.crop_y+f.height,1};
                gpu->context->CopySubresourceRegion(texture,0,0,0,0,static_cast<ID3D11Texture2D *>(f.textures[0]),0,&box);
            } else {
                // Inline blocks are tightly packed NV12/P010 with matching pitches.
                gpu->context->UpdateSubresource(texture,0,nullptr,f.planes[0],f.strides[0],0);
            }
        } else {
            if (!painter) painter=std::make_unique<DxPainter>(gpu);
            ComPtr<ID3D11RenderTargetView> view;
            dx_check(gpu->device->CreateRenderTargetView(texture,nullptr,&view));
            const UINT h=pass==2 ? f.height/2 : f.height;
            // Match source texel centers, including the luma half of a packed picture.
            VntFrameInfo source=f;
            if (pass==2) source.height=h;
            painter->draw_offscreen(view.Get(),source,{0,0,f.width,h,f.width,h},pass);
        }
        return slot;
    }
};

static bool native_planes(const VntFrameInfo &f, unsigned format) {
    if (f.format!=format || (format!=1 && format!=2) || ((f.crop_x|f.crop_y)&1)) return false;
    if (f.hardware) return f.textures[0]!=nullptr;
    const auto stride=int(f.width*(format==2?2:1));
    return f.planes[0] && f.strides[0]==stride && f.strides[1]==stride &&
           f.planes[1]==f.planes[0]+size_t(stride)*f.height;
}

extern "C" void *vnt_canvas_create(void *device, char *error, size_t capacity) {
    try { return new DxCanvas(*static_cast<DxHandle *>(device)); }
    catch (const std::exception &e) {dx_error(error,capacity,e.what()); return nullptr;}
}
extern "C" void vnt_canvas_destroy(void *canvas) { delete static_cast<DxCanvas *>(canvas); }
extern "C" void vnt_canvas_release(void *frame) { delete static_cast<CanvasLease *>(frame); }
extern "C" void *vnt_canvas_apply(void *canvas, const VntFrameInfo *previous, const VntRect *moves,
                                 uint32_t count, const VntPatch *patches, uint32_t parts,
                                 VntFrameInfo *out, char *error, size_t capacity) {
    try {
        auto &c=*static_cast<DxCanvas *>(canvas);
        DxLock lock(c.gpu->mutex);
        if (c.gpu->lost()) throw std::runtime_error("D3D11 canvas device lost");
        const auto &base=*previous;
        bool native=base.hardware && native_planes(base,base.format);
        for (UINT i=0;i<count;++i) native &= ((moves[i].sx|moves[i].sy)&1)==0;
        for (UINT i=0;i<parts;++i) native &= !patches[i].packed && native_planes(*patches[i].source,base.format);
        const bool hdr=base.transfer==16;
        const auto format=native ? (base.format==2 ? DXGI_FORMAT_P010 : DXGI_FORMAT_NV12)
            : (hdr ? DXGI_FORMAT_R16G16B16A16_UNORM : DXGI_FORMAT_R8G8B8A8_UNORM);
        auto next=c.acquire(base.width,base.height,format);
        auto copy=[&](ID3D11Texture2D *src, UINT x, UINT y, const VntRect &r) {
            D3D11_BOX box{x+r.sx,y+r.sy,0,x+r.sx+r.w,y+r.sy+r.h,1};
            c.gpu->context->CopySubresourceRegion(next->Get(),0,r.x,r.y,0,src,0,&box);
        };
        CanvasLease converted;
        if (!native && base.format<10) converted=c.surface(base,format,1);
        auto old=converted ? converted->Get() : static_cast<ID3D11Texture2D *>(base.textures[0]);
        UINT x=converted ? 0 : base.crop_x, y=converted ? 0 : base.crop_y;
        copy(old,x,y,{0,0,0,0,base.width,base.height});
        for (UINT i=0;i<count;++i) copy(old,x,y,moves[i]);
        for (UINT i=0;i<parts;++i) {
            const auto &patch=patches[i];
            const auto &f=*patch.source;
            CanvasLease temp;
            if (!native || !f.hardware) temp=c.surface(f,format,patch.packed ? 2 : f.format<4 ? 3 : 1);
            auto src=temp ? temp->Get() : static_cast<ID3D11Texture2D *>(f.textures[0]);
            for (UINT j=0;j<patch.count;++j) copy(src,temp?0:f.crop_x,temp?0:f.crop_y,patch.rects[j]);
        }
        if (c.gpu->lost()) throw std::runtime_error("D3D11 canvas update failed");
        out->format=native ? base.format : hdr ? 11 : 10;
        out->textures[0]=next->Get();
        return new CanvasLease(std::move(next));
    } catch (const std::exception &e) {dx_error(error,capacity,e.what()); return nullptr;}
}
