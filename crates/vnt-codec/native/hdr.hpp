#pragma once
#include <d3dcompiler.h>

// WGC's FP16 pixels are linear scRGB (BT.709, 1.0 = 80 nits). Convert
// explicitly before the video processor, which only scales and packs YUV.
struct ColorTransform {
    ComPtr<ID3D11VertexShader> vertex;
    ComPtr<ID3D11PixelShader> pixel;
    ComPtr<ID3D11Buffer> constants;
    ComPtr<ID3D11Texture2D> texture;
    ComPtr<ID3D11RenderTargetView> target;
    ID3D11Texture2D *convert(ID3D11Device *device,ID3D11DeviceContext *context,ID3D11Texture2D *input,bool hdr) {
        D3D11_TEXTURE2D_DESC desc={};input->GetDesc(&desc);
        bool linear=desc.Format==DXGI_FORMAT_R16G16B16A16_FLOAT;
        if(!linear && !hdr)return input;
        if(!linear && desc.Format!=DXGI_FORMAT_B8G8R8A8_UNORM)throw std::runtime_error("Unsupported HDR source format");
        if(!pixel) {
            const char *source=R"(
cbuffer Params:register(b0){float sourceLinear,targetHdr;float2 padding;}
Texture2D<float4> image:register(t0);
float4 vs(uint id:SV_VertexID):SV_Position {float2 uv=float2((id<<1)&2,id&2);return float4(uv.x*2-1,1-uv.y*2,0,1);}
float3 linearize(float3 v){return float3(v.r<=.04045?v.r/12.92:pow((v.r+.055)/1.055,2.4),v.g<=.04045?v.g/12.92:pow((v.g+.055)/1.055,2.4),v.b<=.04045?v.b/12.92:pow((v.b+.055)/1.055,2.4));}
float3 srgb(float3 v){return float3(v.r<=.0031308?v.r*12.92:1.055*pow(v.r,1/2.4)-.055,v.g<=.0031308?v.g*12.92:1.055*pow(v.g,1/2.4)-.055,v.b<=.0031308?v.b*12.92:1.055*pow(v.b,1/2.4)-.055);}
float3 pq(float3 nits){float3 p=pow(saturate(nits/10000),2610.0/16384);return pow((3424.0/4096+2413.0/128*p)/(1+2392.0/128*p),2523.0/32);}
float4 ps(float4 position:SV_Position):SV_Target {
    float3 rgb=image.Load(int3(int2(position.xy),0)).rgb;
    float3 nits=sourceLinear>0?rgb*80:linearize(saturate(rgb))*203;
    if(targetHdr>0){
        float3 wide=float3(dot(nits,float3(.6274,.3293,.0433)),dot(nits,float3(.0691,.9195,.0114)),dot(nits,float3(.0164,.0880,.8956)));
        return float4(pq(max(wide,0)),1);
    }
    float3 x=max(nits,0)/203;
    return float4(srgb(saturate(x*(1+x/24.267)/(1+x))),1);
})";
            auto compile=[&](const char *entry,const char *profile){ComPtr<ID3DBlob> code,error;
                HRESULT result=D3DCompile(source,std::strlen(source),nullptr,nullptr,nullptr,entry,profile,D3DCOMPILE_OPTIMIZATION_LEVEL3,0,&code,&error);
                if(FAILED(result))throw std::runtime_error(error?static_cast<const char *>(error->GetBufferPointer()):"HDR shader compilation failed");return code;};
            auto vs=compile("vs","vs_5_0"),ps=compile("ps","ps_5_0");
            hr(device->CreateVertexShader(vs->GetBufferPointer(),vs->GetBufferSize(),nullptr,&vertex));
            hr(device->CreatePixelShader(ps->GetBufferPointer(),ps->GetBufferSize(),nullptr,&pixel));
            D3D11_BUFFER_DESC buffer={};buffer.ByteWidth=16;buffer.Usage=D3D11_USAGE_DEFAULT;buffer.BindFlags=D3D11_BIND_CONSTANT_BUFFER;
            hr(device->CreateBuffer(&buffer,nullptr,&constants));
        }
        auto format=hdr?DXGI_FORMAT_R10G10B10A2_UNORM:DXGI_FORMAT_B8G8R8A8_UNORM;
        D3D11_TEXTURE2D_DESC old={};if(texture)texture->GetDesc(&old);
        if(!texture || old.Width!=desc.Width || old.Height!=desc.Height || old.Format!=format){
            desc.Format=format;desc.MipLevels=1;desc.ArraySize=1;desc.Usage=D3D11_USAGE_DEFAULT;desc.CPUAccessFlags=0;
            desc.SampleDesc={1,0};desc.MiscFlags=0;desc.BindFlags=D3D11_BIND_RENDER_TARGET|D3D11_BIND_SHADER_RESOURCE;
            ComPtr<ID3D11Texture2D> next;ComPtr<ID3D11RenderTargetView> view;
            hr(device->CreateTexture2D(&desc,nullptr,&next));hr(device->CreateRenderTargetView(next.Get(),nullptr,&view));texture=next;target=view;
        }
        ComPtr<ID3D11ShaderResourceView> source;hr(device->CreateShaderResourceView(input,nullptr,&source));
        float params[4]={float(linear),float(hdr),0,0};context->UpdateSubresource(constants.Get(),0,nullptr,params,0,0);
        D3D11_VIEWPORT viewport={0,0,float(desc.Width),float(desc.Height),0,1};context->RSSetViewports(1,&viewport);
        context->OMSetRenderTargets(1,target.GetAddressOf(),nullptr);context->IASetInputLayout(nullptr);
        context->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        context->VSSetShader(vertex.Get(),nullptr,0);context->PSSetShader(pixel.Get(),nullptr,0);
        context->PSSetConstantBuffers(0,1,constants.GetAddressOf());context->PSSetShaderResources(0,1,source.GetAddressOf());context->Draw(3,0);
        ID3D11ShaderResourceView *none=nullptr;context->PSSetShaderResources(0,1,&none);context->OMSetRenderTargets(0,nullptr,nullptr);
        return texture.Get();
    }
};

// Pack NV12, AYUV, P010, QSV Y410, or NVENC planar R16 (Y/U/V stacked for CUDA).
// The shader keeps full chroma on 444 paths and avoids optional driver HDR
// video-processor conversions (missing on older Intel drivers).
struct HdrPack {
    ComPtr<ID3D11VertexShader> vertex;
    ComPtr<ID3D11PixelShader> pixel,pixel444,pixel410,pixel_ayuv;
    ComPtr<ID3D11Buffer> constants;
    ComPtr<ID3D11SamplerState> sampler;
    ComPtr<ID3D11Texture2D> texture;
    ComPtr<ID3D11RenderTargetView> luma,chroma;
    ID3D11Texture2D *pack(ID3D11Device *device,ID3D11DeviceContext *context,ID3D11Texture2D *input,const RECT &crop,UINT width,UINT height,DXGI_FORMAT format) {
        const bool nv12 = format == DXGI_FORMAT_NV12;
        const bool ayuv = format == DXGI_FORMAT_AYUV;
        const bool packed = ayuv || format == DXGI_FORMAT_Y410;
        const bool full = packed || format == DXGI_FORMAT_R16_UINT;
        if(!pixel){
            const char *source=R"(
cbuffer Params:register(b0){float4 crop;float2 dimensions;float chromaPlane,nv12;}
Texture2D<float4> image:register(t0);SamplerState linearSampler:register(s0);
float4 vs(uint id:SV_VertexID):SV_Position {float2 uv=float2((id<<1)&2,id&2);return float4(uv.x*2-1,1-uv.y*2,0,1);}
float3 sample(float2 p){return image.SampleLevel(linearSampler,crop.xy+p/dimensions*crop.zw,0).rgb;}
float4 ps(float4 pos:SV_Position):SV_Target {
    if (nv12 > 0) {
        float3 sdr = sample(pos.xy * (1 + chromaPlane));
        float luma = dot(sdr, float3(.2126, .7152, .0722));
        if (chromaPlane > 0) {
            float2 chroma = float2((sdr.b - luma) / 1.8556, (sdr.r - luma) / 1.5748);
            return float4((128 + 224 * chroma) / 255, 0, 1);
        }
        return float4((16 + 219 * luma) / 255, 0, 0, 1);
    }
    float3 rgb;
    if(chromaPlane>0){float2 p=pos.xy*2;rgb=(sample(p+float2(-.5,-.5))+sample(p+float2(.5,-.5))+sample(p+float2(-.5,.5))+sample(p+float2(.5,.5)))/4;}
    else rgb=sample(pos.xy);
    float y=dot(rgb,float3(.2627,.6780,.0593));
    float2 uv=float2((rgb.b-y)/1.8814,(rgb.r-y)/1.4746);
    if(chromaPlane>0)return float4((512+896*uv)*64/65535,0,1);
    return float4((64+876*y)*64/65535,0,0,1);
}
float4 ps_ayuv(float4 pos:SV_Position):SV_Target {
    float3 rgb = sample(pos.xy);
    float y = dot(rgb, float3(.2126, .7152, .0722));
    float u = (rgb.b - y) / 1.8556;
    float v = (rgb.r - y) / 1.5748;
    // DXGI AYUV viewed through R8G8B8A8 maps R/G/B/A to V/U/Y/A.
    return float4(128 + 224*v, 128 + 224*u, 16 + 219*y, 255) / 255;
}
float4 ps410(float4 pos:SV_Position):SV_Target {
    float3 rgb=sample(pos.xy);float y=dot(rgb,float3(.2627,.6780,.0593));
    return float4((512+896*(rgb.b-y)/1.8814)/1023,(64+876*y)/1023,(512+896*(rgb.r-y)/1.4746)/1023,1);
}
uint ps444(float4 pos:SV_Position):SV_Target {
    float2 p=pos.xy-float2(0,chromaPlane*dimensions.y);
    float3 rgb=sample(p);float y=dot(rgb,float3(.2627,.6780,.0593));
    float value=chromaPlane==0?64+876*y:512+896*(chromaPlane==1?(rgb.b-y)/1.8814:(rgb.r-y)/1.4746);
    return uint(round(clamp(value,0,1023)))<<6;
})";
            auto compile=[&](const char *entry,const char *profile){ComPtr<ID3DBlob> code,error;
                HRESULT result=D3DCompile(source,std::strlen(source),nullptr,nullptr,nullptr,entry,profile,D3DCOMPILE_OPTIMIZATION_LEVEL3,0,&code,&error);
                if(FAILED(result))throw std::runtime_error(error?static_cast<const char *>(error->GetBufferPointer()):"P010 shader compilation failed");return code;};
            auto vs=compile("vs","vs_5_0"),ps=compile("ps","ps_5_0");
            hr(device->CreateVertexShader(vs->GetBufferPointer(),vs->GetBufferSize(),nullptr,&vertex));
            hr(device->CreatePixelShader(ps->GetBufferPointer(),ps->GetBufferSize(),nullptr,&pixel));
            D3D11_BUFFER_DESC buffer={};buffer.ByteWidth=32;buffer.Usage=D3D11_USAGE_DEFAULT;buffer.BindFlags=D3D11_BIND_CONSTANT_BUFFER;
            hr(device->CreateBuffer(&buffer,nullptr,&constants));
            D3D11_SAMPLER_DESC sample={};sample.Filter=D3D11_FILTER_MIN_MAG_LINEAR_MIP_POINT;sample.AddressU=sample.AddressV=sample.AddressW=D3D11_TEXTURE_ADDRESS_CLAMP;sample.MaxLOD=D3D11_FLOAT32_MAX;
            hr(device->CreateSamplerState(&sample,&sampler));
            auto ps444=compile("ps444","ps_5_0");hr(device->CreatePixelShader(ps444->GetBufferPointer(),ps444->GetBufferSize(),nullptr,&pixel444));
            auto ps410=compile("ps410","ps_5_0");hr(device->CreatePixelShader(ps410->GetBufferPointer(),ps410->GetBufferSize(),nullptr,&pixel410));
            if (ayuv) {
                auto shader = compile("ps_ayuv", "ps_5_0");
                hr(device->CreatePixelShader(shader->GetBufferPointer(), shader->GetBufferSize(), nullptr, &pixel_ayuv));
            }
        }
        D3D11_TEXTURE2D_DESC desc={};if(texture)texture->GetDesc(&desc);
        UINT tw=full && !packed?width:(width+15)&~15u,th=full && !packed?height*3:(height+15)&~15u;
        if(!texture || desc.Width!=tw || desc.Height!=th || desc.Format!=format){
            desc={};desc.Width=tw;desc.Height=th;desc.MipLevels=1;desc.ArraySize=1;desc.Format=format;
            desc.SampleDesc.Count=1;desc.Usage=D3D11_USAGE_DEFAULT;desc.BindFlags=D3D11_BIND_RENDER_TARGET;
            ComPtr<ID3D11Texture2D> next;ComPtr<ID3D11RenderTargetView> y,uv;hr(device->CreateTexture2D(&desc,nullptr,&next));
            D3D11_RENDER_TARGET_VIEW_DESC view={};view.ViewDimension=D3D11_RTV_DIMENSION_TEXTURE2D;view.Format=packed?DXGI_FORMAT_R10G10B10A2_UNORM:full?DXGI_FORMAT_R16_UINT:DXGI_FORMAT_R16_UNORM;
            if(nv12) view.Format=DXGI_FORMAT_R8_UNORM;
            if(ayuv) view.Format=DXGI_FORMAT_R8G8B8A8_UNORM;
            hr(device->CreateRenderTargetView(next.Get(),&view,&y));
            if(!full){view.Format=nv12?DXGI_FORMAT_R8G8_UNORM:DXGI_FORMAT_R16G16_UNORM;hr(device->CreateRenderTargetView(next.Get(),&view,&uv));}
            texture=next;luma=y;chroma=uv;
        }
        D3D11_TEXTURE2D_DESC src={};input->GetDesc(&src);
        ComPtr<ID3D11ShaderResourceView> source;hr(device->CreateShaderResourceView(input,nullptr,&source));
        context->IASetInputLayout(nullptr);context->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        ID3D11PixelShader *shader = pixel.Get();
        if (ayuv) shader = pixel_ayuv.Get();
        else if (packed) shader = pixel410.Get();
        else if (full) shader = pixel444.Get();
        context->VSSetShader(vertex.Get(),nullptr,0);context->PSSetShader(shader,nullptr,0);
        context->PSSetShaderResources(0,1,source.GetAddressOf());context->PSSetSamplers(0,1,sampler.GetAddressOf());context->PSSetConstantBuffers(0,1,constants.GetAddressOf());
        for(int plane=0;plane<(packed?1:full?3:2);plane++){
            float p[8]={float(crop.left)/src.Width,float(crop.top)/src.Height,float(crop.right-crop.left)/src.Width,float(crop.bottom-crop.top)/src.Height,float(width),float(height),float(plane),float(nv12)};
            context->UpdateSubresource(constants.Get(),0,nullptr,p,0,0);
            D3D11_VIEWPORT viewport={0,float(full?height*plane:0),float(full?width:width>>plane),float(full?height:height>>plane),0,1};context->RSSetViewports(1,&viewport);
            auto target=full?luma.Get():plane?chroma.Get():luma.Get();context->OMSetRenderTargets(1,&target,nullptr);context->Draw(3,0);
        }
        ID3D11ShaderResourceView *none=nullptr;context->PSSetShaderResources(0,1,&none);context->OMSetRenderTargets(0,nullptr,nullptr);
        return texture.Get();
    }
};
