#pragma once

struct DesktopSource {
    ID3D11Texture2D *texture;
    const uint8_t *bgra;
    UINT width, height, crop[4], depth;
    INT cursor_x, cursor_y;
    UINT cursor_width, cursor_height;
    const uint8_t *rgba, *invert;
};

struct DesktopFilter {
    ComPtr<ID3D11Device> device;
    ComPtr<ID3D11VertexShader> vertex;
    ComPtr<ID3D11PixelShader> pixel;
    ComPtr<ID3D11Buffer> constants;
    ComPtr<ID3D11SamplerState> sampler;
    ComPtr<ID3D11Texture2D> upload, cursor, invert;
    struct Parameters {
        float crop[4], target[2];
        UINT depth, has_invert;
        INT x, y;
        UINT width, height;
    };

    explicit DesktopFilter(ID3D11Device *owner) : device(owner) {
        const char *source = R"hlsl(
cbuffer Options : register(b0) {
    float4 crop; float2 target; uint depth; uint hasInvert;
    int2 origin; uint2 extent;
};
Texture2D<float4> screen : register(t0);
Texture2D<float4> cursorImage : register(t1);
Texture2D<float4> inverse : register(t2);
SamplerState linearSampler : register(s0);
float4 vs(uint id:SV_VertexID):SV_Position {
    float2 uv = float2((id<<1)&2,id&2);
    return float4(uv.x*2-1,1-uv.y*2,0,1);
}
float4 ps(float4 pos:SV_Position):SV_Target {
    uint w,h;
    screen.GetDimensions(w,h);
    float2 src = crop.xy + clamp(pos.xy / target * crop.zw, 0.5, crop.zw-0.5);
    float3 rgb = screen.SampleLevel(linearSampler,src/float2(w,h),0).rgb;
    int2 p = int2(src) - origin;
    if (all(p>=0) && all(p<int2(extent))) {
        if (hasInvert) {
            uint3 mask = uint3(round(inverse.Load(int3(p,0)).rgb * 255));
            rgb = float3(uint3(round(saturate(rgb)*255)) ^ mask) / 255;
        }
        float4 rgba = cursorImage.Load(int3(p,0));
        rgb = lerp(rgb,rgba.rgb,rgba.a);
    }
    if (depth < 24) {
        uint3 bits = uint3(3,depth==16 ? 2 : 3,3);
        uint3 high = uint3(round(saturate(rgb)*255)) >> bits;
        rgb = float3((high << bits) | (high >> (8-2*bits))) / 255;
    }
    return float4(rgb,1);
}
)hlsl";
        auto compile = [&](const char *entry,const char *profile) {
            ComPtr<ID3DBlob> code, error;
            if (FAILED(D3DCompile(source,strlen(source),nullptr,nullptr,nullptr,entry,profile,
                                  D3DCOMPILE_OPTIMIZATION_LEVEL3,0,&code,&error)))
                throw std::runtime_error(error ? static_cast<const char *>(error->GetBufferPointer()) : "Desktop shader failed");
            return code;
        };
        auto vs = compile("vs","vs_5_0"), ps = compile("ps","ps_5_0");
        hr(device->CreateVertexShader(vs->GetBufferPointer(),vs->GetBufferSize(),nullptr,&vertex));
        hr(device->CreatePixelShader(ps->GetBufferPointer(),ps->GetBufferSize(),nullptr,&pixel));
        D3D11_BUFFER_DESC buffer{};
        buffer.ByteWidth=sizeof(Parameters);
        buffer.BindFlags=D3D11_BIND_CONSTANT_BUFFER;
        hr(device->CreateBuffer(&buffer,nullptr,&constants));
        D3D11_SAMPLER_DESC desc{};
        desc.Filter=D3D11_FILTER_MIN_MAG_LINEAR_MIP_POINT;
        desc.AddressU=desc.AddressV=desc.AddressW=D3D11_TEXTURE_ADDRESS_CLAMP;
        hr(device->CreateSamplerState(&desc,&sampler));
    }

    ID3D11Texture2D *write(ID3D11DeviceContext *ctx, ComPtr<ID3D11Texture2D> &texture,
                           const uint8_t *pixels, UINT w, UINT h, DXGI_FORMAT format) {
        D3D11_TEXTURE2D_DESC desc{};
        if (texture) texture->GetDesc(&desc);
        if (desc.Width!=w || desc.Height!=h) {
            desc.Width=w; desc.Height=h;
            desc.MipLevels=desc.ArraySize=desc.SampleDesc.Count=1;
            desc.Format=format;
            desc.BindFlags=D3D11_BIND_SHADER_RESOURCE;
            hr(device->CreateTexture2D(&desc,nullptr,&texture));
        }
        ctx->UpdateSubresource(texture.Get(),0,nullptr,pixels,w*4,0);
        return texture.Get();
    }

    void draw(ID3D11DeviceContext *ctx, ID3D11Texture2D *output, const DesktopSource &s, UINT w, UINT h) {
        auto *input = s.texture ? s.texture : write(ctx,upload,s.bgra,s.width,s.height,DXGI_FORMAT_B8G8R8A8_UNORM);
        ComPtr<ID3D11ShaderResourceView> screen, pointer, mask;
        hr(device->CreateShaderResourceView(input,nullptr,&screen));
        if (s.rgba) {
            auto bind = [&](ComPtr<ID3D11Texture2D> &texture, const uint8_t *bytes, ComPtr<ID3D11ShaderResourceView> &view) {
                auto *value=write(ctx,texture,bytes,s.cursor_width,s.cursor_height,DXGI_FORMAT_R8G8B8A8_UNORM);
                hr(device->CreateShaderResourceView(value,nullptr,&view));
            };
            bind(cursor,s.rgba,pointer);
            if (s.invert) bind(invert,s.invert,mask);
        }
        ComPtr<ID3D11RenderTargetView> target;
        hr(device->CreateRenderTargetView(output,nullptr,&target));
        Parameters params{{float(s.crop[0]),float(s.crop[1]),float(s.crop[2]),float(s.crop[3])},
                          {float(w),float(h)},s.depth,UINT(s.invert!=nullptr),s.cursor_x,s.cursor_y,s.cursor_width,s.cursor_height};
        ctx->UpdateSubresource(constants.Get(),0,nullptr,&params,0,0);
        ID3D11ShaderResourceView *inputs[]={screen.Get(),pointer.Get(),mask.Get()};
        D3D11_VIEWPORT viewport{0,0,float(w),float(h),0,1};
        ctx->IASetInputLayout(nullptr);
        ctx->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        ctx->VSSetShader(vertex.Get(),nullptr,0);
        ctx->PSSetShader(pixel.Get(),nullptr,0);
        ctx->PSSetShaderResources(0,3,inputs);
        ctx->PSSetSamplers(0,1,sampler.GetAddressOf());
        ctx->PSSetConstantBuffers(0,1,constants.GetAddressOf());
        ctx->RSSetViewports(1,&viewport);
        ctx->OMSetRenderTargets(1,target.GetAddressOf(),nullptr);
        ctx->Draw(3,0);
        ID3D11ShaderResourceView *none[3]{};
        ctx->PSSetShaderResources(0,3,none);
        ctx->OMSetRenderTargets(0,nullptr,nullptr);
    }
};
