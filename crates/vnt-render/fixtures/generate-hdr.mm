// Regenerate on Apple Silicon: see README.md. All pixels are synthetic.
#include "../../vnt-macos/media.mm"
#include <cmath>
#include <cstdio>
int main(int argc,char **argv) {
    if(argc<2 || argc>3)return 2;
    bool full=argc==3 && !std::strcmp(argv[2],"444");
    @autoreleasepool {
        constexpr unsigned w=192,h=160;
        CVPixelBufferRef pixel=nullptr;
        NSDictionary *attrs=@{(__bridge NSString *)kCVPixelBufferMetalCompatibilityKey:@YES,(__bridge NSString *)kCVPixelBufferIOSurfacePropertiesKey:@{}};
        if(CVPixelBufferCreate(nullptr,w,h,kCVPixelFormatType_444YpCbCr10BiPlanarFullRange,(__bridge CFDictionaryRef)attrs,&pixel))return 3;
        CVPixelBufferLockBaseAddress(pixel,0);
        auto pq=[](double nits){double p=pow(nits/10000,2610.0/16384);return pow((3424.0/4096+2413.0/128*p)/(1+2392.0/128*p),2523.0/32);};
        for(unsigned y=0;y<h;y++) {
            auto luma=reinterpret_cast<uint16_t *>(static_cast<uint8_t *>(CVPixelBufferGetBaseAddressOfPlane(pixel,0))+y*CVPixelBufferGetBytesPerRowOfPlane(pixel,0));
            auto uv=reinterpret_cast<uint16_t *>(static_cast<uint8_t *>(CVPixelBufferGetBaseAddressOfPlane(pixel,1))+y*CVPixelBufferGetBytesPerRowOfPlane(pixel,1));
            for(unsigned x=0;x<w;x++) {
                // Six grayscale bands, preserving highlights above SDR white.
                double levels[]={0,20,100,203,400,1000};
                luma[x]=uint16_t(lround(pq(levels[x/32])*1023))<<6;
                uv[x*2]=uv[x*2+1]=512<<6;
                if(full && y>=h-32){
                    // Single-pixel red/blue alternation detects any chroma subsampling.
                    double r=pq(x%2?0:50),g=pq(0),b=pq(x%2?50:0);
                    double yy=.2627*r+.6780*g+.0593*b;
                    luma[x]=uint16_t(lround(yy*1023))<<6;
                    uv[x*2]=uint16_t(lround(512+(b-yy)/1.8814*1023))<<6;
                    uv[x*2+1]=uint16_t(lround(512+(r-yy)/1.4746*1023))<<6;
                }
            }
        }
        CVPixelBufferUnlockBaseAddress(pixel,0);
        Encoder encoder(w,h,2000,full,true);encoder.open(true,30,60,0);
        uint32_t crop[]={0,0,w,h};encoder.submit(pixel,nullptr,crop,0,true);
        std::vector<uint8_t> output(1024*1024);uint64_t pts=0;bool key=false;Stages stages={};
        auto count=encoder.receive(output.data(),output.size(),&pts,&key,&stages,5000);
        CVPixelBufferRelease(pixel);
        if(count<=0 || !key)return 4;
        FILE *file=fopen(argv[1],"wb");if(!file)return 5;fwrite(output.data(),1,size_t(count),file);fclose(file);
    }
    return 0;
}
