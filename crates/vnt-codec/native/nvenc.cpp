#include "encoder.hpp"
#include <ffnvcodec/nvEncodeAPI.h>
namespace {
void check(NVENCSTATUS result,const char *op){if(result!=NV_ENC_SUCCESS)throw std::runtime_error(std::string(op)+": "+std::to_string(result));}
struct Nv:Backend {
    HMODULE dll=nullptr;NV_ENCODE_API_FUNCTION_LIST api={};void *session=nullptr;
    NV_ENC_INITIALIZE_PARAMS init={};NV_ENC_CONFIG config={};
    NV_ENC_OUTPUT_PTR bitstream=nullptr;NV_ENC_REGISTERED_PTR registered=nullptr;
    ComPtr<ID3D11Texture2D> input;
    explicit Nv(ID3D11Device *device,const Params &p,int codec) {
        try {
            dll=LoadLibraryExW(L"nvEncodeAPI64.dll",nullptr,LOAD_LIBRARY_SEARCH_SYSTEM32);
            if(!dll)throw std::runtime_error("NVENC driver runtime unavailable");
            auto create=reinterpret_cast<decltype(&NvEncodeAPICreateInstance)>(GetProcAddress(dll,"NvEncodeAPICreateInstance"));
            if(!create)throw std::runtime_error("NVENC API unavailable");
            api.version=NV_ENCODE_API_FUNCTION_LIST_VER;check(create(&api),"NVENC function table");
            NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS open={};open.version=NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS_VER;open.apiVersion=NVENCAPI_VERSION;
            open.deviceType=NV_ENC_DEVICE_TYPE_DIRECTX;open.device=device;
            check(api.nvEncOpenEncodeSessionEx(&open,&session),"NVENC open");
            init.version=NV_ENC_INITIALIZE_PARAMS_VER;init.encodeGUID=codec==1?NV_ENC_CODEC_H264_GUID:codec==2?NV_ENC_CODEC_HEVC_GUID:NV_ENC_CODEC_AV1_GUID;
            init.presetGUID=p.quality==0?NV_ENC_PRESET_P1_GUID:NV_ENC_PRESET_P3_GUID;init.tuningInfo=NV_ENC_TUNING_INFO_ULTRA_LOW_LATENCY;
            NV_ENC_PRESET_CONFIG preset={};preset.version=NV_ENC_PRESET_CONFIG_VER;preset.presetCfg.version=NV_ENC_CONFIG_VER;
            check(api.nvEncGetEncodePresetConfigEx(session,init.encodeGUID,init.presetGUID,init.tuningInfo,&preset),"NVENC preset");
            config=preset.presetCfg;config.version=NV_ENC_CONFIG_VER;
            config.gopLength=p.gop;config.frameIntervalP=1;
            config.rcParams.rateControlMode=NV_ENC_PARAMS_RC_CBR;config.rcParams.averageBitRate=p.kbps*1000;config.rcParams.maxBitRate=p.kbps*1000;
            config.rcParams.vbvBufferSize=std::max(1u,p.kbps*1000/p.fps);config.rcParams.vbvInitialDelay=config.rcParams.vbvBufferSize;
            config.rcParams.enableLookahead=0;config.rcParams.zeroReorderDelay=1;config.rcParams.multiPass=NV_ENC_MULTI_PASS_DISABLED;
            if(codec==1){auto &c=config.encodeCodecConfig.h264Config;c.idrPeriod=p.gop;c.repeatSPSPPS=1;c.maxNumRefFrames=1;c.h264VUIParameters.colourDescriptionPresentFlag=1;c.h264VUIParameters.colourPrimaries=NV_ENC_VUI_COLOR_PRIMARIES_BT709;c.h264VUIParameters.transferCharacteristics=NV_ENC_VUI_TRANSFER_CHARACTERISTIC_BT709;c.h264VUIParameters.colourMatrix=NV_ENC_VUI_MATRIX_COEFFS_BT709;c.h264VUIParameters.videoFullRangeFlag=0;}
            if(codec==2){auto &c=config.encodeCodecConfig.hevcConfig;c.idrPeriod=p.gop;c.repeatSPSPPS=1;c.maxNumRefFramesInDPB=1;c.hevcVUIParameters.colourDescriptionPresentFlag=1;c.hevcVUIParameters.colourPrimaries=NV_ENC_VUI_COLOR_PRIMARIES_BT709;c.hevcVUIParameters.transferCharacteristics=NV_ENC_VUI_TRANSFER_CHARACTERISTIC_BT709;c.hevcVUIParameters.colourMatrix=NV_ENC_VUI_MATRIX_COEFFS_BT709;c.hevcVUIParameters.videoFullRangeFlag=0;}
            if(codec==3){auto &c=config.encodeCodecConfig.av1Config;c.idrPeriod=p.gop;c.repeatSeqHdr=1;c.colorPrimaries=NV_ENC_VUI_COLOR_PRIMARIES_BT709;c.transferCharacteristics=NV_ENC_VUI_TRANSFER_CHARACTERISTIC_BT709;c.matrixCoefficients=NV_ENC_VUI_MATRIX_COEFFS_BT709;c.colorRange=0;}
            init.encodeWidth=init.darWidth=p.width;init.encodeHeight=init.darHeight=p.height;init.maxEncodeWidth=p.width;init.maxEncodeHeight=p.height;
            init.frameRateNum=p.fps;init.frameRateDen=1;init.enablePTD=1;init.enableEncodeAsync=0;init.encodeConfig=&config;
            check(api.nvEncInitializeEncoder(session,&init),"NVENC initialize");
            NV_ENC_CREATE_BITSTREAM_BUFFER output={};output.version=NV_ENC_CREATE_BITSTREAM_BUFFER_VER;
            check(api.nvEncCreateBitstreamBuffer(session,&output),"NVENC bitstream buffer");bitstream=output.bitstreamBuffer;
        }catch(...){close();throw;}
    }
    void close(){if(session){if(registered)api.nvEncUnregisterResource(session,registered);if(bitstream)api.nvEncDestroyBitstreamBuffer(session,bitstream);api.nvEncDestroyEncoder(session);session=nullptr;}if(dll){FreeLibrary(dll);dll=nullptr;}}
    ~Nv(){close();}
    bool bitrate(uint32_t kbps) override {
        auto next=config;next.rcParams.averageBitRate=next.rcParams.maxBitRate=kbps*1000;next.rcParams.vbvBufferSize=kbps*1000/init.frameRateNum;next.rcParams.vbvInitialDelay=next.rcParams.vbvBufferSize;
        NV_ENC_RECONFIGURE_PARAMS change={};change.version=NV_ENC_RECONFIGURE_PARAMS_VER;change.reInitEncodeParams=init;change.reInitEncodeParams.encodeConfig=&next;
        if(api.nvEncReconfigureEncoder(session,&change)!=NV_ENC_SUCCESS)return false;
        config=next;return true;
    }
    Packet encode(ID3D11Texture2D *texture,uint64_t pts,bool key) override {
        if(input.Get()!=texture){
            if(registered){check(api.nvEncUnregisterResource(session,registered),"NVENC unregister");registered=nullptr;}
            NV_ENC_REGISTER_RESOURCE reg={};reg.version=NV_ENC_REGISTER_RESOURCE_VER;reg.resourceType=NV_ENC_INPUT_RESOURCE_TYPE_DIRECTX;
            reg.resourceToRegister=texture;reg.width=init.encodeWidth;reg.height=init.encodeHeight;reg.bufferFormat=NV_ENC_BUFFER_FORMAT_NV12;reg.bufferUsage=NV_ENC_INPUT_IMAGE;
            check(api.nvEncRegisterResource(session,&reg),"NVENC register NV12");registered=reg.registeredResource;input=texture;
        }
        NV_ENC_MAP_INPUT_RESOURCE map={};map.version=NV_ENC_MAP_INPUT_RESOURCE_VER;map.registeredResource=registered;
        check(api.nvEncMapInputResource(session,&map),"NVENC map");
        bool locked=false;
        try {
            NV_ENC_PIC_PARAMS pic={};pic.version=NV_ENC_PIC_PARAMS_VER;pic.inputBuffer=map.mappedResource;pic.bufferFmt=map.mappedBufferFmt;
            pic.inputWidth=init.encodeWidth;pic.inputHeight=init.encodeHeight;pic.outputBitstream=bitstream;pic.pictureStruct=NV_ENC_PIC_STRUCT_FRAME;pic.inputTimeStamp=pts;
            if(key)pic.encodePicFlags=NV_ENC_PIC_FLAG_FORCEIDR|NV_ENC_PIC_FLAG_OUTPUT_SPSPPS;
            check(api.nvEncEncodePicture(session,&pic),"NVENC submit");
            NV_ENC_LOCK_BITSTREAM lock={};lock.version=NV_ENC_LOCK_BITSTREAM_VER;lock.outputBitstream=bitstream;
            check(api.nvEncLockBitstream(session,&lock),"NVENC output");
            locked=true;
            Packet out;out.pts=lock.outputTimeStamp;out.key=lock.pictureType==NV_ENC_PIC_TYPE_IDR||lock.pictureType==NV_ENC_PIC_TYPE_I;
            if(lock.bitstreamSizeInBytes>8*1024*1024)throw std::runtime_error("NVENC packet exceeds bound");
            out.bytes.assign(static_cast<uint8_t *>(lock.bitstreamBufferPtr),static_cast<uint8_t *>(lock.bitstreamBufferPtr)+lock.bitstreamSizeInBytes);
            api.nvEncUnlockBitstream(session,bitstream);api.nvEncUnmapInputResource(session,map.mappedResource);return out;
        }catch(...){if(locked)api.nvEncUnlockBitstream(session,bitstream);api.nvEncUnmapInputResource(session,map.mappedResource);throw;}
    }
};
}
std::unique_ptr<Backend> nvenc(ID3D11Device *device,const Params &p,int codec){return std::make_unique<Nv>(device,p,codec);}
