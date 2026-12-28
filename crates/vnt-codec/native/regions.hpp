#pragma once
#include "encoder.hpp"
#include <d3dcompiler.h>

namespace {
// A source and its committed predecessor have identical negotiated YUV layouts.
// A thread compares a 2x2 footprint. Only one 32-bit word per 32x32 tile leaves
// the GPU, including the result of verifying the optional DXGI motion hint.
constexpr char region_shader[] = R"hlsl(
cbuffer Params : register(b0) {
    uint2 size; uint layout; uint tileColumns;
    int2 motion; uint2 atlasSize;
    uint plane; uint packed; uint hdr; uint padding;
};
Texture2D<float4> currentY : register(t0);
Texture2D<float2> currentUV : register(t1);
Texture2D<uint> currentStack : register(t2);
Texture2D<float4> previousY : register(t3);
Texture2D<float2> previousUV : register(t4);
Texture2D<uint> previousStack : register(t5);
struct Copy { uint2 position; uint2 source; uint2 extent; };
StructuredBuffer<Copy> copies : register(t6);
RWBuffer<uint> tiles : register(u0);

float3 yuv(int2 p, bool old) {
    int3 q = int3(p, 0);
    if (layout == 3) {
        int3 dy = int3(0, size.y, 0);
        uint3 v;
        if (old) v = uint3(previousStack.Load(q), previousStack.Load(q+dy), previousStack.Load(q+2*dy));
        else v = uint3(currentStack.Load(q), currentStack.Load(q+dy), currentStack.Load(q+2*dy));
        return float3(v) / 65535.0;
    }
    float4 a = old ? previousY.Load(q) : currentY.Load(q);
    if (layout == 1) return a.bgr;
    if (layout == 2) return round(a.grb * 1023.0) * (64.0 / 65535.0);
    int3 c = int3(p >> 1, 0);
    return float3(a.r, old ? previousUV.Load(c) : currentUV.Load(c));
}

groupshared uint changes;
[numthreads(16,16,1)]
void compare(uint3 group : SV_GroupID, uint3 tid : SV_GroupThreadID, uint index : SV_GroupIndex) {
    if (index == 0) changes = 0;
    GroupMemoryBarrierWithGroupSync();
    int2 pos = int2(group.xy * 32 + tid.xy * 2);
    if (all(pos < int2(size))) {
        bool same = true;
        int2 from = pos + motion;
        bool moved = any(motion != 0) && all(from >= 0) && all(from + 1 < int2(size));
        [unroll] for (int y=0; y<2; ++y) {
            [unroll] for (int x=0; x<2; ++x) {
                int2 p = pos + int2(x,y);
                float3 pixel = yuv(p,false);
                same = same && all(pixel == yuv(p,true));
                if (moved) moved = all(pixel == yuv(p + motion,true));
            }
        }
        uint bit = 1u << ((tid.y / 4) * 4 + tid.x / 4);
        uint mask = (same ? 0u : bit) | (moved ? 0u : bit << 16);
        if (mask != 0) InterlockedOr(changes,mask);
    }
    GroupMemoryBarrierWithGroupSync();
    if (index == 0) tiles[group.y * tileColumns + group.x] = changes;
}

struct Vertex { float4 pos : SV_Position; nointerpolation int2 delta : TEXCOORD; };
Vertex vertex(uint id : SV_VertexID, uint instance : SV_InstanceID) {
    Copy item = copies[instance];
    float2 corner = float2(id & 1, id >> 1);
    float2 dest = item.position + item.extent * corner;
    float2 logical = float2(atlasSize);
    if (packed != 0) logical.y *= 0.5;
    Vertex v;
    v.pos = float4(dest / logical * float2(2,-2) + float2(-1,1),0,1);
    v.delta = int2(item.source) - int2(item.position);
    return v;
}
float4 scatter(Vertex v) : SV_Target {
    int2 p = int2(v.pos.xy);
    if (plane == 0) return yuv(p+v.delta,false).xxxx;
    if (packed != 0) {
        if (plane == 2) return yuv(p-int2(0,atlasSize.y/2)+v.delta,false).zzzz;
        int2 src = int2(p.x*2,p.y) + v.delta;
        return float4(yuv(src,false).y,yuv(src+int2(1,0),false).y,0,1);
    }
    int2 top = p*2 + v.delta;
    float2 uv = yuv(top,false).yz;
    if (layout != 0) {
        uv += yuv(top+int2(1,0),false).yz + yuv(top+int2(0,1),false).yz + yuv(top+int2(1,1),false).yz;
        float scale = hdr != 0 ? (65535.0/64.0) : 255.0;
        uv = floor(uv * (0.25*scale) + 0.5001) / scale;
    }
    return float4(uv,0,1);
}
)hlsl";

struct RegionParams {
    UINT width, height, layout, cols;
    INT dx, dy;
    UINT atlas_width, atlas_height;
    UINT plane, packed, hdr, padding;
};
struct RegionCopy {
    UINT to_x, to_y, x, y, width, height;
};
struct RegionImage {
    ComPtr<ID3D11Device> device;
    ComPtr<ID3D11Texture2D> texture;
    ComPtr<ID3D11ShaderResourceView> y, uv, stack;
    RegionParams params{};

    void snapshot(ID3D11Device *owner, ID3D11DeviceContext *context, ID3D11Texture2D *output, const Params &p) {
        D3D11_TEXTURE2D_DESC desc{}, old{};
        output->GetDesc(&desc);
        if (texture) texture->GetDesc(&old);
        if (device.Get() != owner || desc.Format != old.Format || desc.Width != old.Width || desc.Height != old.Height) {
            *this = RegionImage{};
            device = owner;
            desc.BindFlags = D3D11_BIND_SHADER_RESOURCE;
            desc.MiscFlags = 0;
            desc.CPUAccessFlags = 0;
            desc.Usage = D3D11_USAGE_DEFAULT;
            hr(owner->CreateTexture2D(&desc, nullptr, &texture));
            auto view = [&](DXGI_FORMAT format, ComPtr<ID3D11ShaderResourceView> &dest) {
                D3D11_SHADER_RESOURCE_VIEW_DESC srv{};
                srv.ViewDimension = D3D11_SRV_DIMENSION_TEXTURE2D;
                srv.Texture2D.MipLevels = 1;
                srv.Format = format;
                hr(owner->CreateShaderResourceView(texture.Get(), &srv, &dest));
            };
            switch (desc.Format) {
            case DXGI_FORMAT_NV12: case DXGI_FORMAT_P010:
                view(p.hdr ? DXGI_FORMAT_R16_UNORM : DXGI_FORMAT_R8_UNORM, y);
                view(p.hdr ? DXGI_FORMAT_R16G16_UNORM : DXGI_FORMAT_R8G8_UNORM, uv);
                break;
            case DXGI_FORMAT_AYUV:
                params.layout = 1;
                view(DXGI_FORMAT_R8G8B8A8_UNORM, y);
                break;
            case DXGI_FORMAT_Y410:
                params.layout = 2;
                view(DXGI_FORMAT_R10G10B10A2_UNORM, y);
                break;
            case DXGI_FORMAT_R16_UINT:
                params.layout = 3;
                view(DXGI_FORMAT_R16_UINT, stack);
                break;
            default: throw std::runtime_error("Unsupported D3D11 region layout");
            }
        }
        params.width = p.width;
        params.height = p.height;
        params.hdr = p.hdr;
        params.cols = (p.width + 31) / 32;
        context->CopyResource(texture.Get(), output);
    }
};

ComPtr<ID3DBlob> compile_region(const char *entry, const char *profile) {
    ComPtr<ID3DBlob> code, error;
    if (FAILED(D3DCompile(region_shader, sizeof(region_shader)-1, nullptr, nullptr, nullptr,
                           entry, profile, D3DCOMPILE_OPTIMIZATION_LEVEL3, 0, &code, &error))) {
        throw std::runtime_error(error ? static_cast<const char *>(error->GetBufferPointer()) : "D3D11 region shader compilation failed");
    }
    return code;
}

struct RegionPipeline {
    ComPtr<ID3D11ComputeShader> compare;
    ComPtr<ID3D11VertexShader> vertex;
    ComPtr<ID3D11PixelShader> scatter;
    ComPtr<ID3D11Buffer> constants, tiles, readback, copies;
    ComPtr<ID3D11UnorderedAccessView> changes;
    ComPtr<ID3D11ShaderResourceView> instances;
    ComPtr<ID3D11RenderTargetView> y, uv;
    UINT capacity = 0;

    ID3D11Buffer *params(ID3D11Device *device, ID3D11DeviceContext *ctx, const RegionParams &value) {
        if (!constants) {
            D3D11_BUFFER_DESC desc{};
            desc.ByteWidth = sizeof(value);
            desc.BindFlags = D3D11_BIND_CONSTANT_BUFFER;
            hr(device->CreateBuffer(&desc, nullptr, &constants));
        }
        ctx->UpdateSubresource(constants.Get(), 0, nullptr, &value, 0, 0);
        return constants.Get();
    }

    void difference(ID3D11DeviceContext *ctx, const RegionImage &image, const RegionImage &base,
                    int dx, int dy, uint32_t *mask, size_t count) {
        auto *device = image.device.Get();
        RegionParams p = image.params;
        const UINT rows = (p.height + 31) / 32;
        if (base.device.Get() != device || base.params.layout != p.layout || base.params.width != p.width ||
            base.params.height != p.height || !mask || count != size_t(p.cols)*rows) {
            throw std::runtime_error("Stale D3D11 comparison reference");
        }
        if (!compare) {
            auto code = compile_region("compare", "cs_5_0");
            hr(device->CreateComputeShader(code->GetBufferPointer(), code->GetBufferSize(), nullptr, &compare));
        }
        if (!changes) {
            D3D11_BUFFER_DESC desc{};
            desc.ByteWidth = UINT(count * sizeof(uint32_t));
            desc.BindFlags = D3D11_BIND_UNORDERED_ACCESS;
            hr(device->CreateBuffer(&desc, nullptr, &tiles));
            desc.Usage = D3D11_USAGE_STAGING;
            desc.BindFlags = 0;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
            hr(device->CreateBuffer(&desc, nullptr, &readback));
            D3D11_UNORDERED_ACCESS_VIEW_DESC view{};
            view.Format = DXGI_FORMAT_R32_UINT;
            view.ViewDimension = D3D11_UAV_DIMENSION_BUFFER;
            view.Buffer.NumElements = UINT(count);
            hr(device->CreateUnorderedAccessView(tiles.Get(), &view, &changes));
        }
        p.dx = dx;
        p.dy = dy;
        ID3D11ShaderResourceView *sources[] = {image.y.Get(), image.uv.Get(), image.stack.Get(),
                                              base.y.Get(), base.uv.Get(), base.stack.Get()};
        auto *cb = params(device, ctx, p);
        ctx->CSSetShader(compare.Get(), nullptr, 0);
        ctx->CSSetConstantBuffers(0, 1, &cb);
        ctx->CSSetShaderResources(0, 6, sources);
        ctx->CSSetUnorderedAccessViews(0, 1, changes.GetAddressOf(), nullptr);
        ctx->Dispatch(p.cols, rows, 1);
        ID3D11ShaderResourceView *empty[6]{};
        ID3D11UnorderedAccessView *none = nullptr;
        ctx->CSSetShaderResources(0, 6, empty);
        ctx->CSSetUnorderedAccessViews(0, 1, &none, nullptr);
        ctx->CopyResource(readback.Get(), tiles.Get());
        D3D11_MAPPED_SUBRESOURCE mapped{};
        hr(ctx->Map(readback.Get(), 0, D3D11_MAP_READ, 0, &mapped));
        std::memcpy(mask, mapped.pData, count * sizeof(uint32_t));
        ctx->Unmap(readback.Get(), 0);
    }

    void atlas(ID3D11Device *device, ID3D11DeviceContext *ctx, const RegionImage &image,
               const RegionCopy *moves, UINT count, bool packed, const Params &target,
               ComPtr<ID3D11Texture2D> &output) {
        if (image.device.Get() != device || !moves || !count || count > 8192 ||
            (packed && !image.params.layout) || !target.atlas_qp || image.params.hdr != target.hdr) {
            throw std::runtime_error("Invalid D3D11 atlas input");
        }
        auto p = image.params;
        p.atlas_width = target.width;
        p.atlas_height = target.height;
        p.packed = packed;
        for (UINT i=0; i<count; ++i) {
            auto &m = moves[i];
            if (uint64_t(m.x)+m.width > p.width || uint64_t(m.y)+m.height > p.height ||
                uint64_t(m.to_x)+m.width > target.width || uint64_t(m.to_y)+m.height > (packed ? target.height / 2 : target.height) ||
                (m.to_x | m.to_y | m.x | m.y | m.width | m.height) & 1u)
                throw std::runtime_error("D3D11 atlas copy outside texture");
        }
        if (!vertex) {
            auto vs = compile_region("vertex", "vs_5_0"), ps = compile_region("scatter", "ps_5_0");
            hr(device->CreateVertexShader(vs->GetBufferPointer(), vs->GetBufferSize(), nullptr, &vertex));
            hr(device->CreatePixelShader(ps->GetBufferPointer(), ps->GetBufferSize(), nullptr, &scatter));
        }
        if (!output) {
            D3D11_TEXTURE2D_DESC d{};
            d.Width = target.width;
            d.Height = target.height;
            d.MipLevels = d.ArraySize = d.SampleDesc.Count = 1;
            d.Format = target.hdr ? DXGI_FORMAT_P010 : DXGI_FORMAT_NV12;
            d.BindFlags = D3D11_BIND_RENDER_TARGET;
            hr(device->CreateTexture2D(&d, nullptr, &output));
        }
        if (!uv) {
            D3D11_RENDER_TARGET_VIEW_DESC rtv{};
            rtv.ViewDimension = D3D11_RTV_DIMENSION_TEXTURE2D;
            rtv.Format = target.hdr ? DXGI_FORMAT_R16_UNORM : DXGI_FORMAT_R8_UNORM;
            hr(device->CreateRenderTargetView(output.Get(), &rtv, &y));
            rtv.Format = target.hdr ? DXGI_FORMAT_R16G16_UNORM : DXGI_FORMAT_R8G8_UNORM;
            hr(device->CreateRenderTargetView(output.Get(), &rtv, &uv));
        }
        if (count > capacity) {
            const UINT slots = std::max(count, 128u);
            D3D11_BUFFER_DESC desc{};
            desc.ByteWidth = slots * sizeof(RegionCopy);
            desc.BindFlags = D3D11_BIND_SHADER_RESOURCE;
            desc.MiscFlags = D3D11_RESOURCE_MISC_BUFFER_STRUCTURED;
            desc.StructureByteStride = sizeof(RegionCopy);
            ComPtr<ID3D11Buffer> buffer;
            hr(device->CreateBuffer(&desc, nullptr, &buffer));
            D3D11_SHADER_RESOURCE_VIEW_DESC view{};
            view.ViewDimension = D3D11_SRV_DIMENSION_BUFFER;
            view.Buffer.NumElements = slots;
            hr(device->CreateShaderResourceView(buffer.Get(), &view, &instances));
            copies = buffer;
            capacity = slots;
        }
        D3D11_BOX box{0, 0, 0, UINT(count * sizeof(RegionCopy)), 1, 1};
        ctx->UpdateSubresource(copies.Get(), 0, &box, moves, 0, 0);
        const float scale = target.hdr ? 256.0f / 65535.0f : 1.0f / 255.0f;
        const float black[] = {16*scale, 0, 0, 0};
        const float neutral[] = {128*scale, 128*scale, 0, 0};
        ctx->ClearRenderTargetView(y.Get(), black);
        ctx->ClearRenderTargetView(uv.Get(), neutral);
        if (packed) {
            ComPtr<ID3D11DeviceContext1> ctx1;
            hr(ctx->QueryInterface(IID_PPV_ARGS(&ctx1)));
            D3D11_RECT bottom{0, LONG(target.height/2), LONG(target.width), LONG(target.height)};
            ctx1->ClearView(y.Get(), neutral, &bottom, 1);
        }
        ctx->IASetInputLayout(nullptr);
        ctx->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
        ctx->VSSetShader(vertex.Get(), nullptr, 0);
        ctx->VSSetShaderResources(6, 1, instances.GetAddressOf());
        ctx->PSSetShader(scatter.Get(), nullptr, 0);
        ID3D11ShaderResourceView *src[] = {image.y.Get(), image.uv.Get(), image.stack.Get()};
        ctx->PSSetShaderResources(0, 3, src);
        for (unsigned plane = 0; plane < (packed ? 3u : 2u); ++plane) {
            p.plane = plane;
            auto *cb = params(device, ctx, p);
            ctx->VSSetConstantBuffers(0, 1, &cb);
            ctx->PSSetConstantBuffers(0, 1, &cb);
            const float width = float(target.width), height = float(target.height);
            const float rows = packed ? height/2 : height;
            D3D11_VIEWPORT viewport{0, plane == 2 ? rows : 0, plane == 1 ? width/2 : width,
                                    plane == 1 ? height/2 : rows, 0, 1};
            ctx->RSSetViewports(1, &viewport);
            auto *view = plane == 1 ? uv.Get() : y.Get();
            ctx->OMSetRenderTargets(1, &view, nullptr);
            ctx->DrawInstanced(4, count, 0, 0);
        }
        ID3D11ShaderResourceView *empty[3]{};
        ctx->VSSetShaderResources(6, 1, empty);
        ctx->PSSetShaderResources(0, 3, empty);
        ctx->OMSetRenderTargets(0, nullptr, nullptr);
    }
};
}
