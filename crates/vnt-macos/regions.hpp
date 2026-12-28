#pragma once

// Keep the plane views alive until Metal has finished reading the IOSurfaces.
struct RegionPlanes {
    Texture views[2];
    bool full;

    RegionPlanes(CVMetalTextureCacheRef cache, CVPixelBufferRef picture, bool hdr, bool output) {
        const auto format = CVPixelBufferGetPixelFormatType(picture);
        full = format == (hdr ? kCVPixelFormatType_444YpCbCr10BiPlanarVideoRange
                              : kCVPixelFormatType_444YpCbCr8BiPlanarVideoRange);
        check(full || format == (hdr ? kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange
                                     : kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange),
              "Unexpected region pixel format");
        const MTLPixelFormat formats[] = {hdr ? MTLPixelFormatR16Unorm : MTLPixelFormatR8Unorm,
                                          hdr ? MTLPixelFormatRG16Unorm : MTLPixelFormatRG8Unorm};
        auto usage = output ? MTLTextureUsageShaderWrite : MTLTextureUsageShaderRead;
        NSDictionary *attrs = @{(__bridge NSString *)kCVMetalTextureUsage: @(usage)};
        for (unsigned i = 0; i < 2; ++i) {
            const auto result = CVMetalTextureCacheCreateTextureFromImage(
                nullptr, cache, picture, (__bridge CFDictionaryRef)attrs, formats[i],
                CVPixelBufferGetWidthOfPlane(picture, i), CVPixelBufferGetHeightOfPlane(picture, i),
                i, &views[i].value);
            check(result == kCVReturnSuccess, "Cannot import region plane");
        }
    }
    void bind(id<MTLComputeCommandEncoder> encoder, unsigned start) const {
        for (unsigned i = 0; i < 2; ++i)
            [encoder setTexture:CVMetalTextureGetTexture(views[i].value) atIndex:start+i];
    }
};

struct RegionCopy { uint32_t to_x, to_y, x, y, width, height; };
static_assert(sizeof(RegionCopy) == 6 * sizeof(uint32_t));

constexpr char region_source[] = R"metal(
#include <metal_stdlib>
using namespace metal;
using Plane = texture2d<float, access::read>;
using Target = texture2d<float, access::write>;

kernel void compare_tiles(Plane y [[texture(0)]], Plane uv [[texture(1)]],
                          Plane base_y [[texture(2)]], Plane base_uv [[texture(3)]],
                          device uint *tiles [[buffer(0)]], uint2 group [[threadgroup_position_in_grid]],
                          uint2 local [[thread_position_in_threadgroup]], uint index [[thread_index_in_threadgroup]]) {
    threadgroup atomic_uint changed;
    if (index == 0) atomic_store_explicit(&changed, 0u, memory_order_relaxed);
    threadgroup_barrier(mem_flags::mem_threadgroup);
    uint2 at = group * 32 + local * 2;
    if (at.x < y.get_width() && at.y < y.get_height()) {
        bool full = uv.get_width() == y.get_width();
        bool dirty = false;
        for (uint row = 0; row < 2; ++row) {
            for (uint col = 0; col < 2; ++col) {
                uint2 p = at + uint2(col, row);
                dirty |= y.read(p).r != base_y.read(p).r;
                if (full) dirty |= any(uv.read(p).rg != base_uv.read(p).rg);
            }
        }
        if (!full) dirty |= any(uv.read(at/2).rg != base_uv.read(at/2).rg);
        if (dirty) {
            uint bit = (local.y / 4) * 4 + local.x / 4;
            atomic_fetch_or_explicit(&changed, 1u << bit, memory_order_relaxed);
        }
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);
    if (index == 0) tiles[group.y * ((y.get_width() + 31) / 32) + group.x] =
        atomic_load_explicit(&changed, memory_order_relaxed);
}

struct Format { uint packed_uv; uint hdr; };
struct Copy { uint2 to; uint2 from; uint2 extent; };
kernel void clear_atlas(Target y [[texture(0)]], Target uv [[texture(1)]],
                        constant Format &fmt [[buffer(0)]], uint2 p [[thread_position_in_grid]]) {
    float unit = fmt.hdr ? 256.0 / 65535.0 : 1.0 / 255.0;
    bool chroma = fmt.packed_uv && p.y >= y.get_height()/2;
    y.write(float4((chroma ? 128.0 : 16.0) * unit), p);
    if (p.x < uv.get_width() && p.y < uv.get_height()) uv.write(float4(128.0 * unit), p);
}

// Packed 4:4:4 uses the lower luma half for V and both chroma lanes for U.
kernel void gather_atlas(Plane y [[texture(0)]], Plane uv [[texture(1)]],
                         Target out_y [[texture(2)]], Target out_uv [[texture(3)]],
                         constant Format &fmt [[buffer(0)]], device const Copy *jobs [[buffer(1)]],
                         uint2 group [[threadgroup_position_in_grid]], uint2 tid [[thread_position_in_threadgroup]]) {
    Copy job = jobs[group.x];
    bool full = uv.get_width() == y.get_width();
    for (uint row = tid.y * 2; row < job.extent.y; row += 16) {
        for (uint col = tid.x * 2; col < job.extent.x; col += 16) {
            uint2 src = job.from + uint2(col, row), dst = job.to + uint2(col, row);
            float2 sum = 0;
            for (uint dy = 0; dy < 2; ++dy) {
                float2 u = 0;
                for (uint dx = 0; dx < 2; ++dx) {
                    uint2 d = uint2(dx,dy);
                    out_y.write(y.read(src + d), dst + d);
                    if (full) {
                        float2 color = uv.read(src + d).rg;
                        sum += color;
                        u[dx] = color.x;
                        if (fmt.packed_uv) out_y.write(float4(color.y), dst + d + uint2(0,out_y.get_height()/2));
                    }
                }
                if (fmt.packed_uv) out_uv.write(float4(u,0,1), uint2(dst.x/2,dst.y+dy));
            }
            if (!fmt.packed_uv) {
                float levels = fmt.hdr ? 65535.0/64.0 : 255.0;
                float2 value = full ? floor(sum * (0.25 * levels) + 0.5001) / levels : uv.read(src/2).rg;
                out_uv.write(float4(value,0,1), dst/2);
            }
        }
    }
}
)metal";

struct RegionPipeline {
    id<MTLLibrary> library;
    id<MTLComputePipelineState> compare, clear, gather;
    id<MTLBuffer> tiles, copies;

    id<MTLComputePipelineState> pipeline(id<MTLDevice> device, NSString *name) {
        NSError *error = nil;
        if (!library) {
            library = [device newLibraryWithSource:[NSString stringWithUTF8String:region_source] options:nil error:&error];
            if (!library) throw std::runtime_error(error.localizedDescription.UTF8String ?: "Metal region library failed");
        }
        auto code = [device newComputePipelineStateWithFunction:[library newFunctionWithName:name] error:&error];
        if (!code) throw std::runtime_error(error.localizedDescription.UTF8String ?: "Metal region pipeline failed");
        return code;
    }

    // Complete before publishing the mask or handing the atlas to VideoToolbox.
    static void finish(id<MTLCommandBuffer> command) {
        [command commit];
        [command waitUntilCompleted];
        check(command.status == MTLCommandBufferStatusCompleted, "Metal region processing failed");
    }

    void difference(id<MTLCommandQueue> queue, CVMetalTextureCacheRef cache, bool hdr,
                    CVPixelBufferRef current, CVPixelBufferRef base, uint32_t *mask, size_t count) {
        const auto w = CVPixelBufferGetWidth(current), h = CVPixelBufferGetHeight(current);
        const auto cols = (w+31)/32, rows = (h+31)/32;
        check(mask && count == cols*rows && w == CVPixelBufferGetWidth(base) && h == CVPixelBufferGetHeight(base) &&
              CVPixelBufferGetPixelFormatType(current) == CVPixelBufferGetPixelFormatType(base), "Stale Metal reference");
        if (!compare) compare = pipeline(queue.device, @"compare_tiles");
        size_t bytes = count * sizeof(uint32_t);
        if (tiles.length < bytes) tiles = [queue.device newBufferWithLength:bytes options:MTLResourceStorageModeShared];
        check(tiles != nil, "Cannot allocate change mask");
        RegionPlanes src(cache, current, hdr, false), old(cache, base, hdr, false);
        auto command = [queue commandBuffer];
        auto compute = [command computeCommandEncoder];
        check(compute != nil, "Cannot create comparison command");
        [compute setComputePipelineState:compare];
        src.bind(compute, 0);
        old.bind(compute, 2);
        [compute setBuffer:tiles offset:0 atIndex:0];
        [compute dispatchThreadgroups:MTLSizeMake(cols,rows,1) threadsPerThreadgroup:MTLSizeMake(16,16,1)];
        [compute endEncoding];
        finish(command);
        std::memcpy(mask, tiles.contents, bytes);
    }

    void atlas(id<MTLCommandQueue> queue, CVMetalTextureCacheRef cache, bool hdr,
               CVPixelBufferRef source, CVPixelBufferRef output, const RegionCopy *jobs, size_t count, bool packed) {
        const auto w = CVPixelBufferGetWidth(output), h = CVPixelBufferGetHeight(output);
        const auto sw = CVPixelBufferGetWidth(source), sh = CVPixelBufferGetHeight(source);
        RegionPlanes src(cache, source, hdr, false), dst(cache, output, hdr, true);
        check(jobs && count && count <= 8192 && !dst.full && (!packed || src.full), "Invalid Metal atlas");
        for (size_t i = 0; i < count; ++i) {
            const auto &r = jobs[i];
            check(r.width && r.height && !((r.x|r.y|r.to_x|r.to_y|r.width|r.height)&1) &&
                  uint64_t(r.x)+r.width <= sw && uint64_t(r.y)+r.height <= sh &&
                  uint64_t(r.to_x)+r.width <= w && uint64_t(r.to_y)+r.height <= (packed ? h/2 : h),
                  "Metal atlas copy outside surface");
        }
        if (!clear) clear = pipeline(queue.device, @"clear_atlas");
        if (!gather) gather = pipeline(queue.device, @"gather_atlas");
        size_t bytes = count * sizeof(RegionCopy);
        if (copies.length < bytes) copies = [queue.device newBufferWithLength:std::max<size_t>(4096,bytes) options:MTLResourceStorageModeShared];
        check(copies != nil, "Cannot allocate Metal atlas layout");
        std::memcpy(copies.contents, jobs, bytes);
        uint32_t format[] = {packed, hdr};
        auto command = [queue commandBuffer];
        auto compute = [command computeCommandEncoder];
        check(compute != nil, "Cannot create atlas command");
        [compute setBytes:format length:sizeof(format) atIndex:0];
        [compute setComputePipelineState:clear];
        dst.bind(compute, 0);
        [compute dispatchThreads:MTLSizeMake(w,h,1) threadsPerThreadgroup:MTLSizeMake(8,8,1)];
        [compute setComputePipelineState:gather];
        src.bind(compute, 0);
        dst.bind(compute, 2);
        [compute setBuffer:copies offset:0 atIndex:1];
        [compute dispatchThreadgroups:MTLSizeMake(count,1,1) threadsPerThreadgroup:MTLSizeMake(8,8,1)];
        [compute endEncoding];
        finish(command);
    }
};
