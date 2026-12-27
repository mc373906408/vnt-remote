// All passes run on the same ordered Metal queue as presentation. No readback.
struct MetalSurface { id<MTLTexture> texture; };
using MetalLease=std::shared_ptr<MetalSurface>;
struct MetalCanvas {
    MetalHandle gpu;
    std::unique_ptr<MetalPainter> painter;
    std::vector<MetalLease> pool;
    explicit MetalCanvas(MetalHandle device) : gpu(std::move(device)) {}

    MetalLease acquire(uint32_t w, uint32_t h, MTLPixelFormat format) {
        for(auto &slot:pool) {
            auto t=slot->texture;
            if(slot.use_count()==1 && t.width==w && t.height==h && t.pixelFormat==format) return slot;
        }
        auto slot=std::make_shared<MetalSurface>();
        slot->texture=metal_texture(gpu->device,format,w,h,MTLStorageModePrivate,
                                    MTLTextureUsageRenderTarget|MTLTextureUsageShaderRead);
        if(pool.size()==6) pool.erase(pool.begin());
        pool.push_back(slot);
        return slot;
    }

    MetalLease convert(id<MTLCommandBuffer> command, VntFrameInfo f, MTLPixelFormat format, unsigned pass) {
        if(!painter) painter=std::make_unique<MetalPainter>(gpu,format);
        // Each upload is immutable through command completion, including two
        // equal-sized uploads in the same command buffer.
        painter->image=MetalImage{};
        upload(*gpu,f,painter->image);
        if(pass==2) f.height/=2;
        auto slot=acquire(f.width,f.height,format);
        painter->draw(command,slot->texture,&f,{0,0,f.width,f.height,f.width,f.height},false,pass);
        painter->image=MetalImage{};
        return slot;
    }
};
extern "C" void *vnt_canvas_create(void *device,char *error,size_t capacity) {
    try {return new MetalCanvas(*static_cast<MetalHandle *>(device));}
    catch(const std::exception &e) {metal_error(error,capacity,e.what());return nullptr;}
}
extern "C" void vnt_canvas_destroy(void *canvas) { @autoreleasepool {delete static_cast<MetalCanvas *>(canvas);} }
extern "C" void vnt_canvas_release(void *frame) { @autoreleasepool {delete static_cast<MetalLease *>(frame);} }
extern "C" void *vnt_canvas_apply(void *canvas,const VntFrameInfo *previous,const VntRect *moves,
                                 uint32_t count,const VntPatch *patches,uint32_t parts,
                                 VntFrameInfo *out,char *error,size_t capacity) {
    @autoreleasepool {
        try {
            auto &c=*static_cast<MetalCanvas *>(canvas);
            std::lock_guard<std::mutex> lock(c.gpu->mutex);
            metal_check(!c.gpu->lost,"Metal canvas device lost");
            auto command=[c.gpu->queue commandBuffer];
            metal_check(command!=nil,"Cannot create Metal canvas command");
            bool hdr=previous->transfer==16;
            auto format=hdr?MTLPixelFormatRGBA16Unorm:MTLPixelFormatRGBA8Unorm;
            auto next=c.acquire(previous->width,previous->height,format);
            MetalLease initial;
            if(previous->format<10) initial=c.convert(command,*previous,format,1);
            auto old=initial?initial->texture:(__bridge id<MTLTexture>)previous->textures[0];
            std::array<MetalLease,2> sources;
            for(uint32_t i=0;i<parts;++i) {
                const auto &p=patches[i];
                sources[i]=c.convert(command,*p.source,format,p.packed?2:p.source->format<4?3:1);
            }
            auto blit=[command blitCommandEncoder];
            metal_check(blit!=nil,"Cannot create Metal canvas blit");
            auto copy=[&](id<MTLTexture> src,const VntRect &r) {
                [blit copyFromTexture:src sourceSlice:0 sourceLevel:0
                         sourceOrigin:MTLOriginMake(r.sx,r.sy,0) sourceSize:MTLSizeMake(r.w,r.h,1)
                            toTexture:next->texture destinationSlice:0 destinationLevel:0
                    destinationOrigin:MTLOriginMake(r.x,r.y,0)];
            };
            copy(old,{0,0,0,0,previous->width,previous->height});
            for(uint32_t i=0;i<count;++i) copy(old,moves[i]);
            for(uint32_t i=0;i<parts;++i)
                for(uint32_t j=0;j<patches[i].count;++j) copy(sources[i]->texture,patches[i].rects[j]);
            [blit endEncoding];
            auto gpu=c.gpu;
            [command addCompletedHandler:^(id<MTLCommandBuffer> result) {
                if(result.status==MTLCommandBufferStatusError) gpu->lost=true;
            }];
            [command commit];
            out->format=hdr?11:10;
            out->textures[0]=(__bridge void *)next->texture;
            return new MetalLease(std::move(next));
        } catch(const std::exception &e) {metal_error(error,capacity,e.what());return nullptr;}
    }
}
