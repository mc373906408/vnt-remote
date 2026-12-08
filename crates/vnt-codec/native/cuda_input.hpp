#pragma once
#include <ffnvcodec/dynlink_cuda.h>

// NVENC's DirectX registration cannot represent planar 10-bit 4:4:4.
// Keep the D3D11 -> pitched CUDA transfer on the capture adapter and on GPU.
struct CudaInput {
    HMODULE dll=nullptr;
    CUcontext context=nullptr;
    CUgraphicsResource resource=nullptr;
    CUdeviceptr memory=0;
    size_t pitch=0;
    ComPtr<ID3D11Texture2D> texture;
    tcuInit *init=nullptr;
    tcuD3D11GetDevice *adapter_device=nullptr;
    tcuCtxCreate_v2 *create=nullptr;
    tcuCtxDestroy_v2 *destroy=nullptr;
    tcuCtxPushCurrent_v2 *push=nullptr;
    tcuCtxPopCurrent_v2 *pop=nullptr;
    tcuMemAllocPitch_v2 *allocate=nullptr;
    tcuMemFree_v2 *release=nullptr;
    tcuGraphicsD3D11RegisterResource *register_texture=nullptr;
    tcuGraphicsUnregisterResource *unregister_texture=nullptr;
    tcuGraphicsMapResources *map=nullptr;
    tcuGraphicsUnmapResources *unmap=nullptr;
    tcuGraphicsSubResourceGetMappedArray *array=nullptr;
    tcuMemcpy2D_v2 *copy=nullptr;

    static void check(CUresult result,const char *operation) {
        if(result!=CUDA_SUCCESS)throw std::runtime_error(std::string(operation)+": "+std::to_string(result));
    }
    template<typename F> void load(F *&out,const char *name) {
        out=reinterpret_cast<F *>(GetProcAddress(dll,name));
        if(!out)throw std::runtime_error(std::string("CUDA driver API unavailable: ")+name);
    }
    struct Scope {
        CudaInput *owner;
        explicit Scope(CudaInput *value):owner(value){if(owner)check(owner->push(owner->context),"CUDA context push");}
        ~Scope(){if(owner){CUcontext previous=nullptr;owner->pop(&previous);}}
        Scope(const Scope &)=delete;
        Scope &operator=(const Scope &)=delete;
    };
    explicit CudaInput(ID3D11Device *device) {
        try {
            dll=LoadLibraryExW(L"nvcuda.dll",nullptr,LOAD_LIBRARY_SEARCH_SYSTEM32);
            if(!dll)throw std::runtime_error("CUDA driver unavailable for HDR 4:4:4");
            load(init,"cuInit");load(adapter_device,"cuD3D11GetDevice");
            load(create,"cuCtxCreate_v2");load(destroy,"cuCtxDestroy_v2");
            load(push,"cuCtxPushCurrent_v2");load(pop,"cuCtxPopCurrent_v2");
            load(allocate,"cuMemAllocPitch_v2");load(release,"cuMemFree_v2");
            load(register_texture,"cuGraphicsD3D11RegisterResource");load(unregister_texture,"cuGraphicsUnregisterResource");
            load(map,"cuGraphicsMapResources");load(unmap,"cuGraphicsUnmapResources");
            load(array,"cuGraphicsSubResourceGetMappedArray");load(copy,"cuMemcpy2D_v2");
            check(init(0),"CUDA initialize");
            ComPtr<IDXGIDevice> dxgi;ComPtr<IDXGIAdapter> adapter;
            hr(device->QueryInterface(IID_PPV_ARGS(&dxgi)));hr(dxgi->GetAdapter(&adapter));
            CUdevice selected=0;check(adapter_device(&selected,adapter.Get()),"CUDA capture adapter");
            check(create(&context,CU_CTX_SCHED_BLOCKING_SYNC,selected),"CUDA context create");
            CUcontext previous=nullptr;check(pop(&previous),"CUDA initial context pop");
        } catch(...) {close();throw;}
    }
    void close() noexcept {
        if(context){
            if(push && push(context)==CUDA_SUCCESS){
                if(resource)unregister_texture(resource);
                if(memory)release(memory);
                CUcontext previous=nullptr;pop(&previous);
            }
            destroy(context);context=nullptr;
        }
        resource=nullptr;memory=0;texture.Reset();
        if(dll){FreeLibrary(dll);dll=nullptr;}
    }
    ~CudaInput(){close();}
    void upload(ID3D11Texture2D *input,UINT width,UINT height) {
        D3D11_TEXTURE2D_DESC desc={};input->GetDesc(&desc);
        if(desc.Width!=width || desc.Height!=height*3 || desc.Format!=DXGI_FORMAT_R16_UINT)
            throw std::runtime_error("Invalid HDR 4:4:4 plane texture");
        if(texture.Get()!=input){
            if(resource){check(unregister_texture(resource),"CUDA unregister texture");resource=nullptr;}
            texture.Reset();
            check(register_texture(&resource,input,0),"CUDA register HDR planes");texture=input;
        }
        if(!memory)check(allocate(&memory,&pitch,size_t(width)*2,size_t(height)*3,16),"CUDA allocate HDR planes");
        check(map(1,&resource,nullptr),"CUDA map HDR planes");
        try {
            CUarray source=nullptr;check(array(&source,resource,0,0),"CUDA mapped HDR planes");
            CUDA_MEMCPY2D transfer={};transfer.srcMemoryType=CU_MEMORYTYPE_ARRAY;transfer.srcArray=source;
            transfer.dstMemoryType=CU_MEMORYTYPE_DEVICE;transfer.dstDevice=memory;transfer.dstPitch=pitch;
            transfer.WidthInBytes=size_t(width)*2;transfer.Height=size_t(height)*3;
            check(copy(&transfer),"CUDA copy HDR planes");
        } catch(...) {unmap(1,&resource,nullptr);throw;}
        check(unmap(1,&resource,nullptr),"CUDA unmap HDR planes");
    }
};
