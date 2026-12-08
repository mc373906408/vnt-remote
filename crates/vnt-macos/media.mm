#import <Metal/Metal.h>
#import <VideoToolbox/VideoToolbox.h>
#include <algorithm>
#include <chrono>
#include <cstring>
#include <memory>
#include <stdexcept>
#include <vector>

namespace {
void check(bool ok,const char *message){if(!ok)throw std::runtime_error(message);}
struct Pixel {
    CVPixelBufferRef value=nullptr;
    ~Pixel(){if(value)CVPixelBufferRelease(value);}
};
struct Texture {
    CVMetalTextureRef value=nullptr;
    ~Texture(){if(value)CFRelease(value);}
};
struct SourcePixel {
    CVPixelBufferRef value;
    explicit SourcePixel(CVPixelBufferRef source):value(CVPixelBufferRetain(source)){}
    ~SourcePixel(){CVPixelBufferRelease(value);}
};
struct Capture {
    id<MTLDevice> device=MTLCreateSystemDefaultDevice();
    id<MTLCommandQueue> queue;
    CVMetalTextureCacheRef cache=nullptr;
    CVPixelBufferPoolRef pool=nullptr;
    size_t width=0,height=0;
    bool failed=false;
    Capture(){
        check(device!=nil,"Cannot create capture Metal device");queue=[device newCommandQueueWithMaxCommandBufferCount:4];
        check(queue!=nil,"Cannot create capture queue");
        check(CVMetalTextureCacheCreate(nullptr,nullptr,device,nullptr,&cache)==kCVReturnSuccess,"Cannot create capture texture cache");
    }
    ~Capture(){if(cache)CFRelease(cache);if(pool)CFRelease(pool);}
    CVPixelBufferRef copy(CVPixelBufferRef source) {
        check(!failed,"Capture GPU failed");
        size_t w=CVPixelBufferGetWidth(source),h=CVPixelBufferGetHeight(source);
        check(w && h && w<=16384 && h<=16384 && w*h<=64*1024*1024 && CVPixelBufferGetPixelFormatType(source)==kCVPixelFormatType_32BGRA,"Invalid capture buffer");
        if(!pool || width!=w || height!=h) {
            CVPixelBufferPoolRef replacement=nullptr;
            NSDictionary *attrs=@{(__bridge NSString *)kCVPixelBufferPixelFormatTypeKey:@(kCVPixelFormatType_32BGRA),(__bridge NSString *)kCVPixelBufferWidthKey:@(w),(__bridge NSString *)kCVPixelBufferHeightKey:@(h),(__bridge NSString *)kCVPixelBufferMetalCompatibilityKey:@YES,(__bridge NSString *)kCVPixelBufferIOSurfacePropertiesKey:@{}};
            check(CVPixelBufferPoolCreate(nullptr,nullptr,(__bridge CFDictionaryRef)attrs,&replacement)==kCVReturnSuccess,"Cannot create capture pool");
            if(pool)CFRelease(pool);pool=replacement;width=w;height=h;
        }
        auto output=std::make_shared<Pixel>();
        CVReturn result=CVPixelBufferPoolCreatePixelBufferWithAuxAttributes(nullptr,pool,(__bridge CFDictionaryRef)@{(__bridge NSString *)kCVPixelBufferPoolAllocationThresholdKey:@4},&output->value);
        if(result==kCVReturnWouldExceedAllocationThreshold){
            CVMetalTextureCacheFlush(cache,0);
            result=CVPixelBufferPoolCreatePixelBufferWithAuxAttributes(nullptr,pool,(__bridge CFDictionaryRef)@{(__bridge NSString *)kCVPixelBufferPoolAllocationThresholdKey:@4},&output->value);
        }
        if(result==kCVReturnWouldExceedAllocationThreshold)return nullptr;
        check(result==kCVReturnSuccess,"Cannot lease capture buffer");
        auto input=std::make_shared<SourcePixel>(source);auto from=std::make_shared<Texture>(),to=std::make_shared<Texture>();
        check(CVMetalTextureCacheCreateTextureFromImage(nullptr,cache,source,nullptr,MTLPixelFormatBGRA8Unorm,w,h,0,&from->value)==kCVReturnSuccess && CVMetalTextureCacheCreateTextureFromImage(nullptr,cache,output->value,nullptr,MTLPixelFormatBGRA8Unorm,w,h,0,&to->value)==kCVReturnSuccess,"Cannot import capture copy textures");
        auto command=[queue commandBuffer];check(command!=nil,"Cannot create capture command");auto blit=[command blitCommandEncoder];check(blit!=nil,"Cannot create capture blit");
        [blit copyFromTexture:CVMetalTextureGetTexture(from->value) sourceSlice:0 sourceLevel:0 sourceOrigin:MTLOriginMake(0,0,0) sourceSize:MTLSizeMake(w,h,1) toTexture:CVMetalTextureGetTexture(to->value) destinationSlice:0 destinationLevel:0 destinationOrigin:MTLOriginMake(0,0,0)];[blit endEncoding];
        auto done=dispatch_semaphore_create(0);
        [command addCompletedHandler:^(id<MTLCommandBuffer>){(void)input;(void)output;(void)from;(void)to;dispatch_semaphore_signal(done);}];[command commit];
        if(dispatch_semaphore_wait(done,dispatch_time(DISPATCH_TIME_NOW,5*NSEC_PER_SEC)) || command.status!=MTLCommandBufferStatusCompleted){failed=true;throw std::runtime_error("Capture GPU completion failed");}
        return CVPixelBufferRetain(output->value);
    }
};
struct Stages {uint64_t transfer_us=0,transform_us=0,codec_us=0;};
using Clock=std::chrono::steady_clock;
uint64_t micros(Clock::time_point start){return std::chrono::duration_cast<std::chrono::microseconds>(Clock::now()-start).count();}
const char *shader=R"(
#include <metal_stdlib>
using namespace metal;
kernel void nv12(texture2d<float,access::sample> source [[texture(0)]],
    texture2d<float,access::write> y [[texture(1)]], texture2d<float,access::write> uv [[texture(2)]],
    constant float4 &crop [[buffer(0)]],uint2 p [[thread_position_in_grid]]) {
    if(p.x>=uv.get_width() || p.y>=uv.get_height())return;
    constexpr sampler s(coord::normalized,address::clamp_to_edge,filter::linear);
    float3 sum=0;
    for(uint dy=0;dy<2;dy++)for(uint dx=0;dx<2;dx++) {
        uint2 at=p*2+uint2(dx,dy);
        float2 pos=crop.xy+(float2(at)+0.5)/float2(y.get_width(),y.get_height())*crop.zw;
        float3 rgb=source.sample(s,pos).rgb;
        float luma=dot(rgb,float3(0.2126,0.7152,0.0722));
        y.write(float4((16+219*luma)/255),at);sum+=rgb;
    }
    float3 rgb=sum*0.25;float luma=dot(rgb,float3(0.2126,0.7152,0.0722));
    uv.write(float4((128+224*(rgb.b-luma)/1.8556)/255,(128+224*(rgb.r-luma)/1.5748)/255,0,1),p);
}
)";
struct Encoder {
    VTCompressionSessionRef session=nullptr;
    CVMetalTextureCacheRef cache=nullptr;
    CVPixelBufferPoolRef pool=nullptr;
    id<MTLDevice> device;
    id<MTLCommandQueue> queue;
    id<MTLComputePipelineState> transform;
    id<MTLTexture> cpu;
    uint32_t width,height,bitrate;
    bool quality_applied=false,bitrate_mutable=false,key=false;
    bool failed=false;
    OSStatus error=0;
    std::vector<uint8_t> packet;
    Stages stages;
    Encoder(uint32_t w,uint32_t h,uint32_t rate):width(w),height(h),bitrate(rate){}
    ~Encoder(){if(session){VTCompressionSessionInvalidate(session);CFRelease(session);}if(pool)CFRelease(pool);if(cache)CFRelease(cache);}
    void append(const uint8_t *data,size_t length) {
        check(length<=8*1024*1024 && packet.size()+length+4<=8*1024*1024,"Video packet exceeds bound");
        packet.insert(packet.end(),{0,0,0,1});packet.insert(packet.end(),data,data+length);
    }
    static void encoded(void *ref,void *,OSStatus status,VTEncodeInfoFlags,CMSampleBufferRef sample) {
        auto e=static_cast<Encoder *>(ref);e->error=status;
        if(status || !sample || !CMSampleBufferDataIsReady(sample))return;
        try {
            auto attachments=(__bridge NSArray *)CMSampleBufferGetSampleAttachmentsArray(sample,false);
            e->key=!attachments.count || ![attachments[0][(__bridge NSString *)kCMSampleAttachmentKey_NotSync] boolValue];
            auto format=CMSampleBufferGetFormatDescription(sample);bool hevc=CMFormatDescriptionGetMediaSubType(format)==kCMVideoCodecType_HEVC;
            int header=4;size_t count=0;
            OSStatus s=hevc?CMVideoFormatDescriptionGetHEVCParameterSetAtIndex(format,0,nullptr,nullptr,&count,&header):CMVideoFormatDescriptionGetH264ParameterSetAtIndex(format,0,nullptr,nullptr,&count,&header);
            check(!s && header>=1 && header<=4,"Invalid encoded format");
            if(e->key)for(size_t i=0;i<count;++i) {
                const uint8_t *bytes=nullptr;size_t n=0;
                s=hevc?CMVideoFormatDescriptionGetHEVCParameterSetAtIndex(format,i,&bytes,&n,nullptr,nullptr):CMVideoFormatDescriptionGetH264ParameterSetAtIndex(format,i,&bytes,&n,nullptr,nullptr);
                check(!s,"Missing parameter set");e->append(bytes,n);
            }
            auto block=CMSampleBufferGetDataBuffer(sample);check(block,"Missing encoded data");size_t length=CMBlockBufferGetDataLength(block);
            check(length<=8*1024*1024,"Video packet exceeds bound");
            std::vector<uint8_t> storage;char *raw=nullptr;size_t contiguous=0;
            if(CMBlockBufferGetDataPointer(block,0,&contiguous,nullptr,&raw) || contiguous<length) {
                storage.resize(length);check(!CMBlockBufferCopyDataBytes(block,0,length,storage.data()),"Cannot read encoded data");raw=reinterpret_cast<char *>(storage.data());
            }
            auto bytes=reinterpret_cast<const uint8_t *>(raw);size_t at=0;
            while(at<length){check(length-at>=size_t(header),"Truncated NAL length");uint32_t n=0;for(int j=0;j<header;++j)n=(n<<8)|bytes[at++];check(n && n<=length-at,"Invalid NAL length");e->append(bytes+at,n);at+=n;}
        }catch(...){e->error=-1;}
    }
    void open(bool hevc,uint32_t fps,uint32_t gop,uint32_t quality) {
        check(width>=2 && height>=2 && !(width%2) && !(height%2) && uint64_t(width)*height<=64*1024*1024,"Invalid encoder dimensions");
        NSDictionary *spec=@{(__bridge NSString *)kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder:@YES};
        check(!VTCompressionSessionCreate(nullptr,width,height,hevc?kCMVideoCodecType_HEVC:kCMVideoCodecType_H264,(__bridge CFDictionaryRef)spec,nullptr,nullptr,encoded,this,&session),"Cannot create hardware VideoToolbox session");
        NSDictionary *properties=@{
            (__bridge NSString *)kVTCompressionPropertyKey_RealTime:@YES,
            (__bridge NSString *)kVTCompressionPropertyKey_AllowFrameReordering:@NO,
            (__bridge NSString *)kVTCompressionPropertyKey_AverageBitRate:@(uint64_t(bitrate)*1000),
            (__bridge NSString *)kVTCompressionPropertyKey_ExpectedFrameRate:@(fps),
            (__bridge NSString *)kVTCompressionPropertyKey_MaxKeyFrameInterval:@(gop),
            (__bridge NSString *)kVTCompressionPropertyKey_ProfileLevel:(__bridge NSString *)(hevc?kVTProfileLevel_HEVC_Main_AutoLevel:kVTProfileLevel_H264_High_AutoLevel)};
        check(!VTSessionSetProperties(session,(__bridge CFDictionaryRef)properties),"Cannot configure low latency VideoToolbox session");
        // This hint is optional on some encoders. CompleteFrames below bounds
        // actual outstanding work to one frame even when the hint is unsupported.
        VTSessionSetProperty(session,kVTCompressionPropertyKey_MaxFrameDelayCount,(__bridge CFNumberRef)@0);
        quality_applied=VTSessionSetProperty(session,kVTCompressionPropertyKey_PrioritizeEncodingSpeedOverQuality,quality==0?kCFBooleanTrue:kCFBooleanFalse)==noErr;
        check(!VTCompressionSessionPrepareToEncodeFrames(session),"Cannot prepare VideoToolbox session");
        CFTypeRef hardware=nullptr;
        OSStatus status=VTSessionCopyProperty(session,kVTCompressionPropertyKey_UsingHardwareAcceleratedVideoEncoder,nullptr,&hardware);
        bool accelerated=!status && hardware && CFEqual(hardware,kCFBooleanTrue);if(hardware)CFRelease(hardware);
        check(accelerated,"VideoToolbox did not select hardware encoding");
        CFDictionaryRef supported=nullptr;
        if(!VTSessionCopySupportedPropertyDictionary(session,&supported)) {
            auto properties=(__bridge NSDictionary *)supported;
            NSDictionary *entry=properties[(__bridge NSString *)kVTCompressionPropertyKey_AverageBitRate];
            bitrate_mutable=[entry[(__bridge NSString *)kVTPropertyReadWriteStatusKey] isEqual:(__bridge NSString *)kVTPropertyReadWriteStatus_ReadWrite];
            CFRelease(supported);
        }
        device=MTLCreateSystemDefaultDevice();check(device!=nil,"Cannot create Metal encoder device");queue=[device newCommandQueueWithMaxCommandBufferCount:4];check(queue!=nil,"Cannot create Metal encoder queue");
        NSError *err=nil;auto library=[device newLibraryWithSource:[NSString stringWithUTF8String:shader] options:nil error:&err];
        check(library!=nil,"Cannot compile Metal NV12 shader");transform=[device newComputePipelineStateWithFunction:[library newFunctionWithName:@"nv12"] error:&err];check(transform!=nil,"Cannot create Metal NV12 pipeline");
        check(CVMetalTextureCacheCreate(nullptr,nullptr,device,nullptr,&cache)==kCVReturnSuccess,"Cannot create encoder texture cache");
        NSDictionary *attrs=@{(__bridge NSString *)kCVPixelBufferPixelFormatTypeKey:@(kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange),(__bridge NSString *)kCVPixelBufferWidthKey:@(width),(__bridge NSString *)kCVPixelBufferHeightKey:@(height),(__bridge NSString *)kCVPixelBufferMetalCompatibilityKey:@YES,(__bridge NSString *)kCVPixelBufferIOSurfacePropertiesKey:@{}};
        check(CVPixelBufferPoolCreate(nullptr,(__bridge CFDictionaryRef)@{(__bridge NSString *)kCVPixelBufferPoolMinimumBufferCountKey:@4},(__bridge CFDictionaryRef)attrs,&pool)==kCVReturnSuccess,"Cannot create bounded encoder pixel pool");
    }
    intptr_t encode(CVPixelBufferRef source,const uint8_t *pixels,const uint32_t *crop,uint64_t pts,bool force,uint8_t *output,size_t capacity,bool *is_key) {
        check(!failed,"Encoder GPU failed");
        stages={};auto start=Clock::now();Texture input;
        id<MTLTexture> texture;
        if(source) {
            check(CVPixelBufferGetPixelFormatType(source)==kCVPixelFormatType_32BGRA,"Unsupported capture format");
            size_t w=CVPixelBufferGetWidth(source),h=CVPixelBufferGetHeight(source);
            check(crop[2] && crop[3] && uint64_t(crop[0])+crop[2]<=w && uint64_t(crop[1])+crop[3]<=h,"Invalid native crop");
            check(CVMetalTextureCacheCreateTextureFromImage(nullptr,cache,source,nullptr,MTLPixelFormatBGRA8Unorm,w,h,0,&input.value)==kCVReturnSuccess,"Cannot import capture texture");
            texture=CVMetalTextureGetTexture(input.value);
        } else {
            if(!cpu){auto desc=[MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatBGRA8Unorm width:width height:height mipmapped:NO];desc.storageMode=MTLStorageModeShared;desc.usage=MTLTextureUsageShaderRead;cpu=[device newTextureWithDescriptor:desc];}
            check(cpu && pixels,"Missing CPU frame");[cpu replaceRegion:MTLRegionMake2D(0,0,width,height) mipmapLevel:0 withBytes:pixels bytesPerRow:width*4];texture=cpu;
        }
        stages.transfer_us=micros(start);start=Clock::now();
        auto pixel=std::make_shared<Pixel>();auto luma=std::make_shared<Texture>(),chroma=std::make_shared<Texture>();
        auto allocate=[&](){return CVPixelBufferPoolCreatePixelBufferWithAuxAttributes(nullptr,pool,(__bridge CFDictionaryRef)@{(__bridge NSString *)kCVPixelBufferPoolAllocationThresholdKey:@4},&pixel->value);};
        CVReturn result=allocate();
        if(result==kCVReturnWouldExceedAllocationThreshold){CVMetalTextureCacheFlush(cache,0);result=allocate();}
        check(result==kCVReturnSuccess,"Encoder pixel pool exhausted");
        CVBufferSetAttachment(pixel->value,kCVImageBufferYCbCrMatrixKey,kCVImageBufferYCbCrMatrix_ITU_R_709_2,kCVAttachmentMode_ShouldPropagate);
        CVBufferSetAttachment(pixel->value,kCVImageBufferColorPrimariesKey,kCVImageBufferColorPrimaries_ITU_R_709_2,kCVAttachmentMode_ShouldPropagate);
        CVBufferSetAttachment(pixel->value,kCVImageBufferTransferFunctionKey,kCVImageBufferTransferFunction_ITU_R_709_2,kCVAttachmentMode_ShouldPropagate);
        NSDictionary *usage=@{(__bridge NSString *)kCVMetalTextureUsage:@(MTLTextureUsageShaderWrite)};
        check(CVMetalTextureCacheCreateTextureFromImage(nullptr,cache,pixel->value,(__bridge CFDictionaryRef)usage,MTLPixelFormatR8Unorm,width,height,0,&luma->value)==kCVReturnSuccess && CVMetalTextureCacheCreateTextureFromImage(nullptr,cache,pixel->value,(__bridge CFDictionaryRef)usage,MTLPixelFormatRG8Unorm,width/2,height/2,1,&chroma->value)==kCVReturnSuccess,"Cannot map NV12 destination");
        float rect[4]={float(crop[0])/texture.width,float(crop[1])/texture.height,float(crop[2])/texture.width,float(crop[3])/texture.height};
        auto command=[queue commandBuffer];check(command!=nil,"Cannot create transform command");auto encoder=[command computeCommandEncoder];check(encoder!=nil,"Cannot create transform encoder");
        [encoder setComputePipelineState:transform];[encoder setTexture:texture atIndex:0];[encoder setTexture:CVMetalTextureGetTexture(luma->value) atIndex:1];[encoder setTexture:CVMetalTextureGetTexture(chroma->value) atIndex:2];[encoder setBytes:rect length:sizeof(rect) atIndex:0];
        [encoder dispatchThreads:MTLSizeMake(width/2,height/2,1) threadsPerThreadgroup:MTLSizeMake(8,8,1)];[encoder endEncoding];
        // VideoToolbox has no API to consume a Metal fence. Wait for this one
        // bounded conversion command; no CPU pixel readback is performed.
        auto done=dispatch_semaphore_create(0);
        auto retained=source?std::make_shared<SourcePixel>(source):nullptr;
        [command addCompletedHandler:^(id<MTLCommandBuffer>){(void)retained;(void)pixel;(void)luma;(void)chroma;dispatch_semaphore_signal(done);}];[command commit];
        if(dispatch_semaphore_wait(done,dispatch_time(DISPATCH_TIME_NOW,5*NSEC_PER_SEC)) || command.status!=MTLCommandBufferStatusCompleted){failed=true;throw std::runtime_error("Metal transform failed");}
        stages.transform_us=micros(start);start=Clock::now();packet.clear();error=0;key=false;
        NSDictionary *options=force?@{(__bridge NSString *)kVTEncodeFrameOptionKey_ForceKeyFrame:@YES}:nil;
        OSStatus status=VTCompressionSessionEncodeFrame(session,pixel->value,CMTimeMake(pts,1000),kCMTimeInvalid,(__bridge CFDictionaryRef)options,nullptr,nullptr);
        if(!status)status=VTCompressionSessionCompleteFrames(session,kCMTimeInvalid);
        stages.codec_us=micros(start);check(!status && !error && packet.size()<=capacity,"VideoToolbox encode failed");
        if(!packet.empty())std::memcpy(output,packet.data(),packet.size());*is_key=key;return intptr_t(packet.size());
    }
};
}
extern "C" void *vnt_capture_open(){@autoreleasepool {try{return new Capture();}catch(...){return nullptr;}}}
extern "C" void vnt_capture_close(void *raw){@autoreleasepool {delete static_cast<Capture *>(raw);}}
extern "C" int vnt_capture_copy(void *raw,void *source,void **output){
    @autoreleasepool {try{*output=static_cast<Capture *>(raw)->copy(static_cast<CVPixelBufferRef>(source));return *output?1:0;}catch(...){return -1;}}
}
extern "C" void *vnt_encoder_open(bool hevc,uint32_t w,uint32_t h,uint32_t fps,uint32_t bitrate,uint32_t gop,uint32_t quality) {
    @autoreleasepool {try {auto encoder=std::make_unique<Encoder>(w,h,bitrate);encoder->open(hevc,fps,gop,quality);return encoder.release();}catch(...){return nullptr;}}
}
extern "C" void vnt_encoder_close(void *raw){@autoreleasepool {delete static_cast<Encoder *>(raw);}}
extern "C" uint32_t vnt_encoder_caps(void *raw){auto e=static_cast<Encoder *>(raw);return 1u|(e->bitrate_mutable?2u:0u)|(e->quality_applied?4u:0u);}
extern "C" int vnt_encoder_bitrate(void *raw,uint32_t bitrate) {
    @autoreleasepool {
        auto e=static_cast<Encoder *>(raw);if(!e->bitrate_mutable)return 0;
        OSStatus result=VTSessionSetProperty(e->session,kVTCompressionPropertyKey_AverageBitRate,(__bridge CFNumberRef)@(uint64_t(bitrate)*1000));
        if(result)return 0;e->bitrate=bitrate;return 1;
    }
}
extern "C" intptr_t vnt_encoder_frame(void *raw,void *native,const uint8_t *pixels,const uint32_t *crop,uint64_t pts,bool key,uint8_t *output,size_t capacity,bool *is_key,Stages *stages) {
    @autoreleasepool {try {auto e=static_cast<Encoder *>(raw);auto n=e->encode(static_cast<CVPixelBufferRef>(native),pixels,crop,pts,key,output,capacity,is_key);*stages=e->stages;return n;}catch(...){return -1;}}
}
