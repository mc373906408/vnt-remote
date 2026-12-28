#import <Metal/Metal.h>
#import <VideoToolbox/VideoToolbox.h>
#include <algorithm>
#include <chrono>
#include <cstring>
#include <memory>
#include <stdexcept>
#include <vector>
#include <deque>
#include <mutex>
#include <condition_variable>
#include <limits>

namespace {
thread_local std::string last_error;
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
    OSType format=0;
    bool failed=false;
    Capture(){
        check(device!=nil,"Cannot create capture Metal device");queue=[device newCommandQueueWithMaxCommandBufferCount:4];
        check(queue!=nil,"Cannot create capture queue");
        check(CVMetalTextureCacheCreate(nullptr,nullptr,device,nullptr,&cache)==kCVReturnSuccess,"Cannot create capture texture cache");
    }
    ~Capture(){if(cache)CFRelease(cache);if(pool)CFRelease(pool);}
    std::shared_ptr<Pixel> acquire(size_t w, size_t h, OSType f) {
        check(w && h && w<=16384 && h<=16384 && w*h<=64*1024*1024,"Invalid capture buffer");
        if(!pool || width!=w || height!=h || format!=f) {
            CVPixelBufferPoolRef replacement=nullptr;
            NSDictionary *attrs=@{(__bridge NSString *)kCVPixelBufferPixelFormatTypeKey:@(f),(__bridge NSString *)kCVPixelBufferWidthKey:@(w),(__bridge NSString *)kCVPixelBufferHeightKey:@(h),(__bridge NSString *)kCVPixelBufferMetalCompatibilityKey:@YES,(__bridge NSString *)kCVPixelBufferIOSurfacePropertiesKey:@{}};
            check(CVPixelBufferPoolCreate(nullptr,nullptr,(__bridge CFDictionaryRef)attrs,&replacement)==kCVReturnSuccess,"Cannot create capture pool");
            if(pool)CFRelease(pool);pool=replacement;width=w;height=h;format=f;
        }
        auto output=std::make_shared<Pixel>();
        CVReturn result=CVPixelBufferPoolCreatePixelBufferWithAuxAttributes(nullptr,pool,(__bridge CFDictionaryRef)@{(__bridge NSString *)kCVPixelBufferPoolAllocationThresholdKey:@4},&output->value);
        if(result==kCVReturnWouldExceedAllocationThreshold){
            CVMetalTextureCacheFlush(cache,0);
            result=CVPixelBufferPoolCreatePixelBufferWithAuxAttributes(nullptr,pool,(__bridge CFDictionaryRef)@{(__bridge NSString *)kCVPixelBufferPoolAllocationThresholdKey:@4},&output->value);
        }
        if(result==kCVReturnWouldExceedAllocationThreshold)return nullptr;
        check(result==kCVReturnSuccess,"Cannot lease capture buffer");
        return output;
    }
    CVPixelBufferRef copy(CVPixelBufferRef source) {
        check(!failed,"Capture GPU failed");
        size_t w=CVPixelBufferGetWidth(source),h=CVPixelBufferGetHeight(source);
        OSType f=CVPixelBufferGetPixelFormatType(source);
        bool ten=f==kCVPixelFormatType_444YpCbCr10BiPlanarFullRange;
        bool planar=ten || f==kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange;
        check(planar || f==kCVPixelFormatType_32BGRA,"Invalid capture format");
        auto output=acquire(w,h,f);
        if(!output)return nullptr;
        CVBufferPropagateAttachments(source,output->value);
        auto input=std::make_shared<SourcePixel>(source);
        auto textures=std::make_shared<std::vector<std::shared_ptr<Texture>>>();
        auto command=[queue commandBuffer];check(command!=nil,"Cannot create capture command");auto blit=[command blitCommandEncoder];check(blit!=nil,"Cannot create capture blit");
        for(size_t plane=0;plane<(planar?2u:1u);++plane){
            size_t pw=planar?CVPixelBufferGetWidthOfPlane(source,plane):w,ph=planar?CVPixelBufferGetHeightOfPlane(source,plane):h;
            auto pf=planar?(plane?(ten?MTLPixelFormatRG16Unorm:MTLPixelFormatRG8Unorm):(ten?MTLPixelFormatR16Unorm:MTLPixelFormatR8Unorm)):MTLPixelFormatBGRA8Unorm;
            auto from=std::make_shared<Texture>(),to=std::make_shared<Texture>();
            check(CVMetalTextureCacheCreateTextureFromImage(nullptr,cache,source,nullptr,pf,pw,ph,plane,&from->value)==kCVReturnSuccess && CVMetalTextureCacheCreateTextureFromImage(nullptr,cache,output->value,nullptr,pf,pw,ph,plane,&to->value)==kCVReturnSuccess,"Cannot import capture plane");
            [blit copyFromTexture:CVMetalTextureGetTexture(from->value) sourceSlice:0 sourceLevel:0 sourceOrigin:MTLOriginMake(0,0,0) sourceSize:MTLSizeMake(pw,ph,1) toTexture:CVMetalTextureGetTexture(to->value) destinationSlice:0 destinationLevel:0 destinationOrigin:MTLOriginMake(0,0,0)];
            textures->push_back(from);textures->push_back(to);
        }
        [blit endEncoding];
        auto done=dispatch_semaphore_create(0);
        [command addCompletedHandler:^(id<MTLCommandBuffer>){(void)input;(void)output;(void)textures;dispatch_semaphore_signal(done);}];[command commit];
        if(dispatch_semaphore_wait(done,dispatch_time(DISPATCH_TIME_NOW,5*NSEC_PER_SEC)) || command.status!=MTLCommandBufferStatusCompleted){failed=true;throw std::runtime_error("Capture GPU completion failed");}
        return CVPixelBufferRetain(output->value);
    }
};
struct Stages {uint64_t transfer_us=0,transform_us=0,codec_us=0,output_delay_us=0;};
using Clock=std::chrono::steady_clock;
uint64_t micros(Clock::time_point start){return std::chrono::duration_cast<std::chrono::microseconds>(Clock::now()-start).count();}
const char *shader=R"(
#include <metal_stdlib>
using namespace metal;
float4 area(texture2d<float,access::sample> source,float2 lo,float2 hi) {
    constexpr sampler linear(coord::normalized,address::clamp_to_edge,filter::linear);
    float2 size=float2(source.get_width(),source.get_height());
    float2 a=lo*size,b=hi*size;
    if(all(b-a<=1.0))return source.sample(linear,(lo+hi)*0.5);
    float4 sum=0;float weight=0;
    int2 first=int2(floor(a)),last=int2(ceil(b));
    for(int y=first.y;y<last.y;++y)for(int x=first.x;x<last.x;++x){
        float amount=max(0.0,min(b.x,float(x+1))-max(a.x,float(x)))*max(0.0,min(b.y,float(y+1))-max(a.y,float(y)));
        uint2 p=uint2(clamp(int2(x,y),int2(0),int2(size)-1));sum+=source.read(p)*amount;weight+=amount;
    }
    return sum/max(weight,0.00001);
}
struct Convert { float4 crop; float4 mode; };
float3 pq_decode(float3 v) { const float m1=2610.0/16384,m2=2523.0/32,c1=3424.0/4096,c2=2413.0/128,c3=2392.0/128;float3 p=pow(max(v,0.0),1/m2);return 10000*pow(max(p-c1,0.0)/max(c2-c3*p,0.00001),1/m1); }
float3 pq_encode(float3 n) { const float m1=2610.0/16384,m2=2523.0/32,c1=3424.0/4096,c2=2413.0/128,c3=2392.0/128;float3 p=pow(clamp(n/10000,0.0,1.0),m1);return pow((c1+c2*p)/(1+c3*p),m2); }
float3 to709(float3 c){return float3(dot(c,float3(1.6605,-.5876,-.0728)),dot(c,float3(-.1246,1.1329,-.0083)),dot(c,float3(-.0182,-.1006,1.1187)));}
float3 to2020(float3 c){return float3(dot(c,float3(.6274,.3293,.0433)),dot(c,float3(.0691,.9195,.0114)),dot(c,float3(.0164,.0880,.8956)));}
float3 linear_srgb(float3 c) { return select(c/12.92,pow(max((c+.055)/1.055,float3(0)),2.4),c>float3(.04045)); }
float3 srgb(float3 c) { return select(c*12.92,1.055*pow(max(c,float3(0)),1/2.4)-.055,c>float3(.0031308)); }
float3 sample_rgb(texture2d<float,access::sample> sy,texture2d<float,access::sample> suv,constant Convert &c,float2 lo,float2 hi){
    float4 a=area(sy,lo,hi);float3 rgb=a.rgb;
    if(c.mode.x>0){float scale=c.mode.x==2?65535.0/(1023*64):1.0;float yy=a.r*scale;float2 uv=area(suv,lo,hi).rg*scale;
        if(c.mode.x==2)uv-=512.0/1023;else{yy=(yy-16.0/255)*255/219;uv=(uv-128.0/255)*255/224;}
        float kr=c.mode.x==2?.2627:.2126,kb=c.mode.x==2?.0593:.0722;
        rgb=float3(yy+2*(1-kr)*uv.y,yy-2*kb*(1-kb)/(1-kr-kb)*uv.x-2*kr*(1-kr)/(1-kr-kb)*uv.y,yy+2*(1-kb)*uv.x);
    }
    if(c.mode.x==2 && c.mode.y==0){float3 lin=max(to709(pq_decode(rgb))/203,0.0);lin=lin*(1+lin/24.267)/(1+lin);rgb=srgb(clamp(lin,0.0,1.0));}
    if(c.mode.x!=2 && c.mode.y!=0)rgb=pq_encode(to2020(linear_srgb(clamp(rgb,0.0,1.0)))*203);
    if (c.mode.w < 24 && c.mode.y == 0) {
        uint3 bits = uint3(3, c.mode.w == 16 ? 2 : 3, 3);
        uint3 value = uint3(round(clamp(rgb,0.0,1.0)*255.0)) >> bits;
        rgb = float3((value << bits) | (value >> (uint3(8) - 2*bits))) / 255.0;
    }
    return clamp(rgb,0.0,1.0);
}
kernel void convert(texture2d<float,access::sample> sy [[texture(0)]],texture2d<float,access::write> y [[texture(1)]],texture2d<float,access::write> uv [[texture(2)]],texture2d<float,access::sample> suv [[texture(3)]],constant Convert &c [[buffer(0)]],uint2 p [[thread_position_in_grid]]) {
    if(p.x>=uv.get_width() || p.y>=uv.get_height())return;
    uint step=c.mode.z!=0?1:2;float3 sum=0;float2 size=float2(y.get_width(),y.get_height());
    float3 weights=c.mode.y!=0?float3(.2627,.6780,.0593):float3(.2126,.7152,.0722);
    float unit=c.mode.y!=0?256.0/65535:1.0/255;
    for(uint dy=0;dy<step;dy++)for(uint dx=0;dx<step;dx++){uint2 at=p*step+uint2(dx,dy);float3 rgb=sample_rgb(sy,suv,c,c.crop.xy+float2(at)/size*c.crop.zw,c.crop.xy+float2(at+1)/size*c.crop.zw);y.write(float4((16+219*dot(rgb,weights))*unit),at);sum+=rgb;}
    float3 rgb=sum/float(step*step);float luma=dot(rgb,weights);
    uv.write(float4((128+224*(rgb.b-luma)/(2*(1-weights.b)))*unit,(128+224*(rgb.r-luma)/(2*(1-weights.r)))*unit,0,1),p);
}
)";
struct Wake {
    void *context=nullptr;
    void (*call)(void *)=nullptr;
    void (*destroy)(void *)=nullptr;
    ~Wake(){if(destroy)destroy(context);}
};
struct Job {
    uint64_t pts=0;
    bool key=false,done=false;
    OSStatus error=0;
    std::vector<uint8_t> packet;
    Stages stages;
    Clock::time_point submitted,completed;
    void append(const uint8_t *data,size_t length) {
        check(length<=8*1024*1024 && packet.size()+length+4<=8*1024*1024,"Video packet exceeds bound");
        packet.insert(packet.end(),{0,0,0,1});packet.insert(packet.end(),data,data+length);
    }
};
struct Completion {
    std::mutex mutex;
    std::condition_variable changed;
    std::deque<std::shared_ptr<Job>> jobs;
    std::shared_ptr<Wake> wake;
    Clock::time_point last_submit{},last_done{};
    uint64_t service_us=0;
    bool closed=false;
};
#include "regions.hpp"

struct Encoder {
    VTCompressionSessionRef session=nullptr;
    CVMetalTextureCacheRef cache=nullptr;
    CVPixelBufferPoolRef pool=nullptr;
    id<MTLDevice> device;
    id<MTLCommandQueue> queue;
    id<MTLComputePipelineState> transform;
    id<MTLTexture> cpu;
    uint32_t width,height,bitrate;
    uint32_t atlas_qp=0;
    bool fixed_qp=false;
    RegionPipeline regions;
    std::shared_ptr<SourcePixel> prepared, prepared_source;
    uint32_t prepared_crop[4]{};
    uint32_t depth = 24;
    bool quality_applied=false,bitrate_mutable=false,flush_each=false,full_chroma=false,hdr=false;
    bool failed=false;
    Stages stages;
    std::shared_ptr<Completion> completion=std::make_shared<Completion>();
    Encoder(uint32_t w,uint32_t h,uint32_t rate,bool full,bool dynamic):width(w),height(h),bitrate(rate),full_chroma(full),hdr(dynamic){}
    ~Encoder(){
        {std::lock_guard<std::mutex> lock(completion->mutex);completion->closed=true;}
        // Output handlers own their completion state, never a pointer to Encoder.
        if(session){VTCompressionSessionInvalidate(session);CFRelease(session);}
        completion->changed.notify_all();
        if(pool)CFRelease(pool);if(cache)CFRelease(cache);
    }
    static void encoded(const std::shared_ptr<Completion> &state,const std::shared_ptr<Job> &job,OSStatus status,VTEncodeInfoFlags flags,CMSampleBufferRef sample) {
        std::unique_lock<std::mutex> guard(state->mutex);
        if(job->done)return;
        job->error=status;
        if(!status && (!sample || !CMSampleBufferDataIsReady(sample) || (flags&kVTEncodeInfo_FrameDropped)))job->error=-1;
        if(!job->error) {
            try {
            auto attachments=(__bridge NSArray *)CMSampleBufferGetSampleAttachmentsArray(sample,false);
            job->key=!attachments.count || ![attachments[0][(__bridge NSString *)kCMSampleAttachmentKey_NotSync] boolValue];
            auto format=CMSampleBufferGetFormatDescription(sample);bool hevc=CMFormatDescriptionGetMediaSubType(format)==kCMVideoCodecType_HEVC;
            int header=4;size_t count=0;
            OSStatus s=hevc?CMVideoFormatDescriptionGetHEVCParameterSetAtIndex(format,0,nullptr,nullptr,&count,&header):CMVideoFormatDescriptionGetH264ParameterSetAtIndex(format,0,nullptr,nullptr,&count,&header);
            check(!s && header>=1 && header<=4,"Invalid encoded format");
            if(job->key)for(size_t i=0;i<count;++i) {
                const uint8_t *bytes=nullptr;size_t n=0;
                s=hevc?CMVideoFormatDescriptionGetHEVCParameterSetAtIndex(format,i,&bytes,&n,nullptr,nullptr):CMVideoFormatDescriptionGetH264ParameterSetAtIndex(format,i,&bytes,&n,nullptr,nullptr);
                check(!s,"Missing parameter set");job->append(bytes,n);
            }
            auto block=CMSampleBufferGetDataBuffer(sample);check(block,"Missing encoded data");size_t length=CMBlockBufferGetDataLength(block);
            check(length<=8*1024*1024,"Video packet exceeds bound");
            std::vector<uint8_t> storage;char *raw=nullptr;size_t contiguous=0;
            if(CMBlockBufferGetDataPointer(block,0,&contiguous,nullptr,&raw) || contiguous<length) {
                storage.resize(length);check(!CMBlockBufferCopyDataBytes(block,0,length,storage.data()),"Cannot read encoded data");raw=reinterpret_cast<char *>(storage.data());
            }
            auto bytes=reinterpret_cast<const uint8_t *>(raw);size_t at=0;
            while(at<length){check(length-at>=size_t(header),"Truncated NAL length");uint32_t n=0;for(int j=0;j<header;++j)n=(n<<8)|bytes[at++];check(n && n<=length-at,"Invalid NAL length");job->append(bytes+at,n);at+=n;}
        }catch(...){job->error=-1;}

        }
        std::shared_ptr<Wake> wake;
        {
            job->stages.codec_us=micros(job->submitted);job->done=true;
            auto now=Clock::now();job->completed=now;
            auto engine=std::chrono::duration_cast<std::chrono::microseconds>(now-std::max(job->submitted,state->last_done)).count();
            if(engine>0)state->service_us=state->service_us?(state->service_us*7+uint64_t(engine))/8:uint64_t(engine);
            state->last_done=now;
            if(!state->closed)wake=state->wake;
        }
        guard.unlock();state->changed.notify_all();
        if(wake && wake->call)wake->call(wake->context);
    }
    void configure_session(bool hevc,uint32_t fps,uint32_t gop,uint32_t quality,bool low_latency) {
        check(width>=2 && height>=2 && !(width%2) && !(height%2) && uint64_t(width)*height<=64*1024*1024,"Invalid encoder dimensions");
        NSMutableDictionary *spec=[@{(__bridge NSString *)kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder:@YES} mutableCopy];
        OSStatus created=-1;
        if(low_latency){
            spec[(__bridge NSString *)kVTVideoEncoderSpecification_EnableLowLatencyRateControl]=@YES;
            created=VTCompressionSessionCreate(nullptr,width,height,hevc?kCMVideoCodecType_HEVC:kCMVideoCodecType_H264,(__bridge CFDictionaryRef)spec,nullptr,nullptr,nullptr,nullptr,&session);
        }
        if(!low_latency){
            [spec removeObjectForKey:(__bridge NSString *)kVTVideoEncoderSpecification_EnableLowLatencyRateControl];
            created=VTCompressionSessionCreate(nullptr,width,height,hevc?kCMVideoCodecType_HEVC:kCMVideoCodecType_H264,(__bridge CFDictionaryRef)spec,nullptr,nullptr,nullptr,nullptr,&session);
        }
        check(!created && session,"Cannot create hardware VideoToolbox session");
        flush_each=!hevc && !low_latency;
        NSDictionary *properties=@{
            (__bridge NSString *)kVTCompressionPropertyKey_RealTime:@YES,
            (__bridge NSString *)kVTCompressionPropertyKey_AllowFrameReordering:@NO,
            (__bridge NSString *)kVTCompressionPropertyKey_AverageBitRate:@(uint64_t(bitrate)*1000),
            (__bridge NSString *)kVTCompressionPropertyKey_ExpectedFrameRate:@(fps),
            (__bridge NSString *)kVTCompressionPropertyKey_MaxKeyFrameInterval:@(gop),
            (__bridge NSString *)kVTCompressionPropertyKey_ProfileLevel:(__bridge NSString *)(hevc?(hdr?(full_chroma?CFSTR("HEVC_Main44410_AutoLevel"):kVTProfileLevel_HEVC_Main10_AutoLevel):full_chroma?CFSTR("HEVC_Main444_AutoLevel"):kVTProfileLevel_HEVC_Main_AutoLevel):(low_latency?kVTProfileLevel_H264_ConstrainedHigh_AutoLevel:kVTProfileLevel_H264_High_AutoLevel))};
        check(!VTSessionSetProperties(session,(__bridge CFDictionaryRef)properties),"Cannot configure low latency VideoToolbox session");
        if(hdr) {
            check(!VTSessionSetProperty(session,kVTCompressionPropertyKey_ColorPrimaries,kCVImageBufferColorPrimaries_ITU_R_2020),"Cannot set HDR primaries");
            check(!VTSessionSetProperty(session,kVTCompressionPropertyKey_TransferFunction,kCVImageBufferTransferFunction_SMPTE_ST_2084_PQ),"Cannot set HDR transfer");
            check(!VTSessionSetProperty(session,kVTCompressionPropertyKey_YCbCrMatrix,kCVImageBufferYCbCrMatrix_ITU_R_2020),"Cannot set HDR matrix");
        }
        // Admission bounds outstanding work even when this optional hint is unsupported.
        VTSessionSetProperty(session,kVTCompressionPropertyKey_MaxFrameDelayCount,(__bridge CFNumberRef)@0);
        quality_applied=VTSessionSetProperty(session,kVTCompressionPropertyKey_PrioritizeEncodingSpeedOverQuality,quality==0?kCFBooleanTrue:kCFBooleanFalse)==noErr;
        check(!VTCompressionSessionPrepareToEncodeFrames(session),"Cannot prepare VideoToolbox session");
        CFTypeRef hardware=nullptr;
        OSStatus status=VTSessionCopyProperty(session,kVTCompressionPropertyKey_UsingHardwareAcceleratedVideoEncoder,nullptr,&hardware);
        bool accelerated=!status && hardware && [(__bridge id)hardware boolValue];
        NSString *hardware_error=[NSString stringWithFormat:@"VideoToolbox hardware verification failed: status=%d value=%@ low_latency=%d",(int)status,(__bridge id)hardware,low_latency];
        if(hardware)CFRelease(hardware);
        check(accelerated,hardware_error.UTF8String);
        if (atlas_qp && low_latency) {
            CFTypeRef supports=nullptr;
            fixed_qp=VTSessionCopyProperty(session,CFSTR("SupportsBaseFrameQP"),nullptr,&supports)==noErr
                && supports && [(__bridge id)supports boolValue];
            if (supports) CFRelease(supports);
            if (!hevc) atlas_qp-=atlas_qp/6;
        }
    }
    void open(bool hevc,uint32_t fps,uint32_t gop,uint32_t quality) {
        check(!(full_chroma || hdr) || hevc,"Extended formats require HEVC");
        bool configured=false;
        if(atlas_qp || (!hevc && gop!=65535 && uint64_t(width)*height<=2560*1600)){
            try {configure_session(hevc,fps,gop,quality,true);configured=true;}
            catch(...){if(session){VTCompressionSessionInvalidate(session);CFRelease(session);session=nullptr;}}
        }
        if(!configured)configure_session(hevc,fps,gop,quality,false);
        CFDictionaryRef supported=nullptr;
        if(!VTSessionCopySupportedPropertyDictionary(session,&supported)) {
            auto properties=(__bridge NSDictionary *)supported;
            NSDictionary *entry=properties[(__bridge NSString *)kVTCompressionPropertyKey_AverageBitRate];
            bitrate_mutable=[entry[(__bridge NSString *)kVTPropertyReadWriteStatusKey] isEqual:(__bridge NSString *)kVTPropertyReadWriteStatus_ReadWrite];
            CFRelease(supported);
        }
        device=MTLCreateSystemDefaultDevice();check(device!=nil,"Cannot create Metal encoder device");queue=[device newCommandQueueWithMaxCommandBufferCount:4];check(queue!=nil,"Cannot create Metal encoder queue");
        NSError *err=nil;auto library=[device newLibraryWithSource:[NSString stringWithUTF8String:shader] options:nil error:&err];
        if(!library)throw std::runtime_error(err.localizedDescription.UTF8String ?: "Cannot compile Metal NV12 shader");transform=[device newComputePipelineStateWithFunction:[library newFunctionWithName:@"convert"] error:&err];check(transform!=nil,"Cannot create Metal NV12 pipeline");
        check(CVMetalTextureCacheCreate(nullptr,nullptr,device,nullptr,&cache)==kCVReturnSuccess,"Cannot create encoder texture cache");
        NSDictionary *attrs=@{(__bridge NSString *)kCVPixelBufferPixelFormatTypeKey:@(hdr?(full_chroma?kCVPixelFormatType_444YpCbCr10BiPlanarVideoRange:kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange):full_chroma?kCVPixelFormatType_444YpCbCr8BiPlanarVideoRange:kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange),(__bridge NSString *)kCVPixelBufferWidthKey:@(width),(__bridge NSString *)kCVPixelBufferHeightKey:@(height),(__bridge NSString *)kCVPixelBufferMetalCompatibilityKey:@YES,(__bridge NSString *)kCVPixelBufferIOSurfacePropertiesKey:@{}};
        check(CVPixelBufferPoolCreate(nullptr,(__bridge CFDictionaryRef)@{(__bridge NSString *)kCVPixelBufferPoolMinimumBufferCountKey:@4},(__bridge CFDictionaryRef)attrs,&pool)==kCVReturnSuccess,"Cannot create bounded encoder pixel pool");
    }
    std::shared_ptr<Pixel> allocate_picture() {
        auto pixel = std::make_shared<Pixel>();
        auto allocate=[&](){return CVPixelBufferPoolCreatePixelBufferWithAuxAttributes(nullptr,pool,(__bridge CFDictionaryRef)@{(__bridge NSString *)kCVPixelBufferPoolAllocationThresholdKey:@4},&pixel->value);};
        CVReturn result=allocate();
        if(result==kCVReturnWouldExceedAllocationThreshold){CVMetalTextureCacheFlush(cache,0);result=allocate();}
        check(result==kCVReturnSuccess,"Encoder pixel pool exhausted");
        CVBufferSetAttachment(pixel->value,kCVImageBufferYCbCrMatrixKey,hdr?kCVImageBufferYCbCrMatrix_ITU_R_2020:kCVImageBufferYCbCrMatrix_ITU_R_709_2,kCVAttachmentMode_ShouldPropagate);
        CVBufferSetAttachment(pixel->value,kCVImageBufferColorPrimariesKey,hdr?kCVImageBufferColorPrimaries_ITU_R_2020:kCVImageBufferColorPrimaries_ITU_R_709_2,kCVAttachmentMode_ShouldPropagate);
        CVBufferSetAttachment(pixel->value,kCVImageBufferTransferFunctionKey,hdr?kCVImageBufferTransferFunction_SMPTE_ST_2084_PQ:kCVImageBufferTransferFunction_ITU_R_709_2,kCVAttachmentMode_ShouldPropagate);
        return pixel;
    }
    // Only explicit byte-buffer callers supply an already packed software atlas.
    void upload_atlas(CVPixelBufferRef pixel, const uint8_t *bytes) {
        check(bytes && CVPixelBufferLockBaseAddress(pixel,0)==kCVReturnSuccess,"Cannot lock atlas");
        const size_t stride=width*(hdr?2:1);
        bool valid=CVPixelBufferGetPlaneCount(pixel)==2;
        for(size_t i=0;valid && i<2;++i) {
            auto base=static_cast<uint8_t *>(CVPixelBufferGetBaseAddressOfPlane(pixel,i));
            size_t pitch=CVPixelBufferGetBytesPerRowOfPlane(pixel,i);
            size_t rows=i?height/2:height;
            valid=base && pitch>=stride && CVPixelBufferGetHeightOfPlane(pixel,i)>=rows;
            for(size_t y=0;valid && y<rows;++y) {
                std::memcpy(base+y*pitch,bytes,stride);
                bytes+=stride;
            }
        }
        CVPixelBufferUnlockBaseAddress(pixel,0);
        check(valid,"Invalid atlas plane stride");
    }
    void submit(CVPixelBufferRef source,const uint8_t *pixels,const uint32_t *crop,uint64_t pts,bool force,bool analysis=false) {
        check(!failed,"Encoder GPU failed");
        {std::lock_guard<std::mutex> lock(completion->mutex);check(completion->jobs.size()<2,"Encoder admission full");}
        if (!analysis && prepared && prepared_source && source == prepared_source->value &&
            std::equal(crop,crop+4,prepared_crop)) {
            auto ready=std::move(prepared);
            prepared_source.reset();
            submit_pixel(ready->value,pts,force);
            return;
        }
        prepared.reset();
        prepared_source.reset();
        stages={};auto start=Clock::now();Texture input,input_uv;
        if (atlas_qp) {
            check(!analysis, "Atlas cannot become a primary reference");
            if (source) {
                check(CVPixelBufferGetWidth(source)==width && CVPixelBufferGetHeight(source)==height &&
                      CVPixelBufferGetPixelFormatType(source)==(hdr ? kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange
                                                                   : kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange),
                      "Invalid native atlas");
                submit_pixel(source,pts,force);
            } else {
                auto pixel=allocate_picture();
                upload_atlas(pixel->value,pixels);
                submit_pixel(pixel->value,pts,force);
            }
            return;
        }
        auto deliver=[&](CVPixelBufferRef value){
            if(!analysis) {submit_pixel(value,pts,force);return;}
            prepared=std::make_shared<SourcePixel>(value);
            prepared_source=std::make_shared<SourcePixel>(source);
            std::copy_n(crop,4,prepared_crop);
        };
        bool source_hdr=source && CVPixelBufferGetPixelFormatType(source)==kCVPixelFormatType_444YpCbCr10BiPlanarFullRange;
        bool planar=source && CVPixelBufferGetPixelFormatType(source)==kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange;
        check(!full_chroma || !planar,"4:4:4 requires a full-chroma capture");
        id<MTLTexture> texture;
        if(source) {
            check(source_hdr || planar || CVPixelBufferGetPixelFormatType(source)==kCVPixelFormatType_32BGRA,"Unsupported capture format");
            size_t w=CVPixelBufferGetWidth(source),h=CVPixelBufferGetHeight(source);
            check(crop[2] && crop[3] && uint64_t(crop[0])+crop[2]<=w && uint64_t(crop[1])+crop[3]<=h,"Invalid native crop");
            if(planar && !hdr && depth>=24 && w==width && h==height && !crop[0] && !crop[1] && crop[2]==w && crop[3]==h){deliver(source);return;}
            check(CVMetalTextureCacheCreateTextureFromImage(nullptr,cache,source,nullptr,source_hdr?MTLPixelFormatR16Unorm:planar?MTLPixelFormatR8Unorm:MTLPixelFormatBGRA8Unorm,w,h,0,&input.value)==kCVReturnSuccess,"Cannot import capture texture");
            if(planar || source_hdr)check(CVMetalTextureCacheCreateTextureFromImage(nullptr,cache,source,nullptr,source_hdr?MTLPixelFormatRG16Unorm:MTLPixelFormatRG8Unorm,source_hdr?w:w/2,source_hdr?h:h/2,1,&input_uv.value)==kCVReturnSuccess,"Cannot import chroma texture");
            texture=CVMetalTextureGetTexture(input.value);
        } else {
            if(!cpu){auto desc=[MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatBGRA8Unorm width:width height:height mipmapped:NO];desc.storageMode=MTLStorageModeShared;desc.usage=MTLTextureUsageShaderRead;cpu=[device newTextureWithDescriptor:desc];}
            check(cpu && pixels,"Missing CPU frame");[cpu replaceRegion:MTLRegionMake2D(0,0,width,height) mipmapLevel:0 withBytes:pixels bytesPerRow:width*4];texture=cpu;
        }
        stages.transfer_us=micros(start);start=Clock::now();
        auto pixel=allocate_picture();
        auto luma=std::make_shared<Texture>(),chroma=std::make_shared<Texture>();
        NSDictionary *usage=@{(__bridge NSString *)kCVMetalTextureUsage:@(MTLTextureUsageShaderWrite)};
        check(CVMetalTextureCacheCreateTextureFromImage(nullptr,cache,pixel->value,(__bridge CFDictionaryRef)usage,hdr?MTLPixelFormatR16Unorm:MTLPixelFormatR8Unorm,width,height,0,&luma->value)==kCVReturnSuccess && CVMetalTextureCacheCreateTextureFromImage(nullptr,cache,pixel->value,(__bridge CFDictionaryRef)usage,hdr?MTLPixelFormatRG16Unorm:MTLPixelFormatRG8Unorm,full_chroma?width:width/2,full_chroma?height:height/2,1,&chroma->value)==kCVReturnSuccess,"Cannot map NV12 destination");
        float rect[8]={float(crop[0])/texture.width,float(crop[1])/texture.height,float(crop[2])/texture.width,float(crop[3])/texture.height,float(source_hdr?2:planar?1:0),float(hdr),float(full_chroma),float(depth)};
        auto command=[queue commandBuffer];check(command!=nil,"Cannot create transform command");auto encoder=[command computeCommandEncoder];check(encoder!=nil,"Cannot create transform encoder");
        [encoder setComputePipelineState:transform];[encoder setTexture:(planar || source_hdr)?CVMetalTextureGetTexture(input_uv.value):texture atIndex:3];[encoder setTexture:texture atIndex:0];[encoder setTexture:CVMetalTextureGetTexture(luma->value) atIndex:1];[encoder setTexture:CVMetalTextureGetTexture(chroma->value) atIndex:2];[encoder setBytes:rect length:sizeof(rect) atIndex:0];
        [encoder dispatchThreads:MTLSizeMake(full_chroma?width:width/2,full_chroma?height:height/2,1) threadsPerThreadgroup:MTLSizeMake(8,8,1)];[encoder endEncoding];
        // VideoToolbox has no API to consume a Metal fence. Wait for this one
        // bounded conversion command; no CPU pixel readback is performed.
        auto done=dispatch_semaphore_create(0);
        auto retained=source?std::make_shared<SourcePixel>(source):nullptr;
        [command addCompletedHandler:^(id<MTLCommandBuffer>){(void)retained;(void)pixel;(void)luma;(void)chroma;dispatch_semaphore_signal(done);}];[command commit];
        if(dispatch_semaphore_wait(done,dispatch_time(DISPATCH_TIME_NOW,5*NSEC_PER_SEC)) || command.status!=MTLCommandBufferStatusCompleted){failed=true;throw std::runtime_error("Metal transform failed");}
        stages.transform_us=micros(start);
        deliver(pixel->value);
    }
    void submit_pixel(CVPixelBufferRef pixel,uint64_t pts,bool force) {
        auto state=completion;auto job=std::make_shared<Job>();job->pts=pts;job->stages=stages;job->submitted=Clock::now();
        {std::lock_guard<std::mutex> lock(state->mutex);state->jobs.push_back(job);state->last_submit=job->submitted;}
        auto options=[NSMutableDictionary dictionary];
        if(force) options[(__bridge NSString *)kVTEncodeFrameOptionKey_ForceKeyFrame]=@YES;
        if(fixed_qp) options[@"BaseFrameQP"]=@(atlas_qp);
        VTEncodeInfoFlags info=0;
        OSStatus status=VTCompressionSessionEncodeFrameWithOutputHandler(session,pixel,CMTimeMake(pts,1000),kCMTimeInvalid,(__bridge CFDictionaryRef)options,&info,
            ^(OSStatus result,VTEncodeInfoFlags flags,CMSampleBufferRef sample){encoded(state,job,result,flags,sample);});
        if(!status && flush_each)status=VTCompressionSessionCompleteFrames(session,kCMTimeInvalid);
        if(status || (info&kVTEncodeInfo_FrameDropped)){
            std::lock_guard<std::mutex> lock(state->mutex);
            if(!job->done){job->error=status?status:-1;job->done=true;state->changed.notify_all();}
        }
    }
    intptr_t receive(uint8_t *output,size_t capacity,uint64_t *pts,bool *key,Stages *out_stages,uint32_t wait_ms) {
        std::unique_lock<std::mutex> lock(completion->mutex);
        auto ready=[&](){return completion->closed || (!completion->jobs.empty() && completion->jobs.front()->done);};
        if(wait_ms && !ready())completion->changed.wait_for(lock,std::chrono::milliseconds(wait_ms),ready);
        if(completion->jobs.empty() || !completion->jobs.front()->done)return 0;
        auto job=completion->jobs.front();completion->jobs.pop_front();
        check(!job->error && !job->packet.empty() && job->packet.size()<=capacity,"VideoToolbox output failed");
        std::memcpy(output,job->packet.data(),job->packet.size());*pts=job->pts;*key=job->key;*out_stages=job->stages;out_stages->output_delay_us=micros(job->completed);
        return intptr_t(job->packet.size());
    }
    uint64_t delay() {
        std::lock_guard<std::mutex> lock(completion->mutex);
        if(completion->jobs.size()>=2)return UINT64_MAX;
        if(completion->jobs.empty() || completion->service_us<=2000)return 0;
        auto due=std::max(completion->last_submit,completion->last_done)+std::chrono::microseconds(completion->service_us-2000);
        auto delay=std::chrono::duration_cast<std::chrono::microseconds>(due-Clock::now()).count();
        return delay>0?uint64_t(delay):0;
    }

};
}
extern "C" void *vnt_capture_open(){@autoreleasepool {try{return new Capture();}catch(...){return nullptr;}}}
extern "C" void vnt_capture_close(void *raw){@autoreleasepool {delete static_cast<Capture *>(raw);}}
extern "C" void *vnt_upload_bgra(void *raw,const uint8_t *pixels,uint32_t w,uint32_t h) {
    @autoreleasepool {
        try {
            auto buffer=static_cast<Capture *>(raw)->acquire(w,h,kCVPixelFormatType_32BGRA);
            if (!buffer || CVPixelBufferLockBaseAddress(buffer->value,0)) return nullptr;
            auto pitch=CVPixelBufferGetBytesPerRow(buffer->value);
            auto data=static_cast<uint8_t *>(CVPixelBufferGetBaseAddress(buffer->value));
            bool valid=data && pitch>=w*4;
            if (valid) {
                for (unsigned row=0; row<h; ++row) std::memcpy(data+pitch*row,pixels+w*4*row,w*4);
            }
            CVPixelBufferUnlockBaseAddress(buffer->value,0);
            return valid ? CVPixelBufferRetain(buffer->value) : nullptr;
        } catch (...) { return nullptr; }
    }
}
extern "C" int vnt_capture_copy(void *raw,void *source,void **output){
    @autoreleasepool {try{*output=static_cast<Capture *>(raw)->copy(static_cast<CVPixelBufferRef>(source));return *output?1:0;}catch(...){return -1;}}
}
extern "C" void *vnt_encoder_open(bool hevc,bool full_chroma,bool hdr,uint32_t w,uint32_t h,uint32_t fps,uint32_t bitrate,uint32_t gop,uint32_t quality,uint32_t atlas_qp) {
    @autoreleasepool {try {auto encoder=std::make_unique<Encoder>(w,h,bitrate,full_chroma,hdr);encoder->atlas_qp=atlas_qp;encoder->open(hevc,fps,gop,quality);return encoder.release();}catch(const std::exception &e){last_error=e.what();return nullptr;}catch(...){last_error="Unknown encoder creation failure";return nullptr;}}
}
extern "C" void *vnt_encoder_prepare(void *raw, void *source, const uint32_t *crop,
                                     void *base, uint32_t *tiles, size_t count) {
    @autoreleasepool {
        auto e = static_cast<Encoder *>(raw);
        try {
            e->submit(static_cast<CVPixelBufferRef>(source),nullptr,crop,0,false,true);
            auto current = e->prepared->value;
            if (base) e->regions.difference(e->queue,e->cache,e->hdr,current,
                                             static_cast<CVPixelBufferRef>(base),tiles,count);
            return CVPixelBufferRetain(current);
        } catch (const std::exception &error) {
            e->prepared.reset();
            e->prepared_source.reset();
            last_error=error.what();
            return nullptr;
        }
    }
}
extern "C" void *vnt_encoder_atlas(void *raw, void *source, const RegionCopy *copies, size_t count, bool packed) {
    @autoreleasepool {
        try {
            auto e = static_cast<Encoder *>(raw);
            check(e->atlas_qp && !e->full_chroma, "Expected an atlas encoder");
            auto output=e->allocate_picture();
            e->regions.atlas(e->queue,e->cache,e->hdr,static_cast<CVPixelBufferRef>(source),
                             output->value,copies,count,packed);
            return CVPixelBufferRetain(output->value);
        } catch (const std::exception &error) {
            last_error=error.what();
            return nullptr;
        }
    }
}
extern "C" const char *vnt_encoder_error(){return last_error.c_str();}
extern "C" void vnt_encoder_close(void *raw){@autoreleasepool {delete static_cast<Encoder *>(raw);}}
extern "C" void vnt_encoder_depth(void *raw, uint32_t depth) {
    static_cast<Encoder *>(raw)->depth=depth;
}
extern "C" uint32_t vnt_encoder_caps(void *raw){auto e=static_cast<Encoder *>(raw);return 1u|(e->bitrate_mutable?2u:0u)|(e->quality_applied?4u:0u);}
extern "C" int vnt_encoder_bitrate(void *raw,uint32_t bitrate) {
    @autoreleasepool {
        auto e=static_cast<Encoder *>(raw);if(!e->bitrate_mutable)return 0;
        OSStatus result=VTSessionSetProperty(e->session,kVTCompressionPropertyKey_AverageBitRate,(__bridge CFNumberRef)@(uint64_t(bitrate)*1000));
        if(result)return 0;e->bitrate=bitrate;return 1;
    }
}
extern "C" intptr_t vnt_encoder_frame(void *raw,void *native,const uint8_t *pixels,const uint32_t *crop,uint64_t pts,bool key,uint8_t *output,size_t capacity,bool *is_key,Stages *stages) {
    @autoreleasepool {try {auto e=static_cast<Encoder *>(raw);e->submit(static_cast<CVPixelBufferRef>(native),pixels,crop,pts,key);uint64_t output_pts=0;auto n=e->receive(output,capacity,&output_pts,is_key,stages,5000);check(n>0 && output_pts==pts,"VideoToolbox synchronous output timed out or reordered");return n;}catch(...){return -1;}}
}
extern "C" int vnt_encoder_submit(void *raw,void *native,const uint8_t *pixels,const uint32_t *crop,uint64_t pts,bool key) {
    @autoreleasepool {try {static_cast<Encoder *>(raw)->submit(static_cast<CVPixelBufferRef>(native),pixels,crop,pts,key);return 1;}catch(...){return -1;}}
}
extern "C" intptr_t vnt_encoder_receive(void *raw,uint8_t *output,size_t capacity,uint64_t *pts,bool *key,Stages *stages) {
    @autoreleasepool {try {return static_cast<Encoder *>(raw)->receive(output,capacity,pts,key,stages,0);}catch(...){return -1;}}
}
extern "C" uint64_t vnt_encoder_delay(void *raw){return static_cast<Encoder *>(raw)->delay();}
extern "C" void vnt_encoder_wake(void *raw,void *context,void (*call)(void *),void (*destroy)(void *)) {
    auto state=static_cast<Encoder *>(raw)->completion;auto wake=std::make_shared<Wake>();wake->context=context;wake->call=call;wake->destroy=destroy;
    std::lock_guard<std::mutex> lock(state->mutex);state->wake=std::move(wake);
}
