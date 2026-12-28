// Build to PTX with Clang's NVPTX backend. Only the CUDA driver is required at runtime.
using Byte = unsigned char;
using Texture = unsigned long long;
using Float4 = float __attribute__((ext_vector_type(4)));
using Float3 = float __attribute__((ext_vector_type(3)));
#define DEVICE __attribute__((device)) inline

struct Picture {
    unsigned left, top, width, height;
    unsigned output_width, output_height, depth, swap_rb;
    const Byte *cursor;
    int cursor_x, cursor_y;
    unsigned cursor_width, cursor_height;
};

DEVICE Float3 sample(Texture input, float x, float y, const Picture &p) {
    Float4 c;
    asm("tex.2d.v4.f32.f32 {%0,%1,%2,%3}, [%4, {%5,%6}];"
        : "=f"(c.x), "=f"(c.y), "=f"(c.z), "=f"(c.w) : "l"(input), "f"(x), "f"(y));
    Float3 rgb = (p.swap_rb ? c.zyx : c.xyz) * 255.0f;
    if (p.cursor) {
        unsigned cx = int(x) - p.cursor_x, cy = int(y) - p.cursor_y;
        if (cx < p.cursor_width && cy < p.cursor_height) {
            const Byte *pixel = p.cursor + 4 * (cy * p.cursor_width + cx);
            const Float3 color = {float(pixel[0]), float(pixel[1]), float(pixel[2])};
            rgb += (color - rgb) * (float(pixel[3]) / 255.0f);
        }
    }
    if (p.depth < 24) {
        const unsigned r = unsigned(rgb.x + 0.5f) >> 3;
        const unsigned b = unsigned(rgb.z + 0.5f) >> 3;
        const unsigned g = unsigned(rgb.y + 0.5f) >> (p.depth == 16 ? 2 : 3);
        rgb.x = float((r << 3) | (r >> 2));
        rgb.z = float((b << 3) | (b >> 2));
        rgb.y = float(p.depth == 16 ? (g << 2) | (g >> 4) : (g << 3) | (g >> 2));
    }
    return rgb;
}

extern "C" __attribute__((global)) void rgb_to_nv12(Texture input, Picture p, Byte *y_plane,
                                                     Byte *uv_plane, unsigned y_pitch, unsigned uv_pitch) {
    const unsigned x = (__nvvm_read_ptx_sreg_ctaid_x() * 16 + __nvvm_read_ptx_sreg_tid_x()) * 2;
    const unsigned y = (__nvvm_read_ptx_sreg_ctaid_y() * 16 + __nvvm_read_ptx_sreg_tid_y()) * 2;
    if (x >= p.output_width || y >= p.output_height) return;
    const float dx = float(p.width) / p.output_width;
    const float dy = float(p.height) / p.output_height;
    Float3 sum = {};
    #pragma unroll
    for (unsigned row = 0; row < 2; ++row) {
        #pragma unroll
        for (unsigned col = 0; col < 2; ++col) {
            const auto rgb = sample(input, p.left + (x + col + 0.5f) * dx, p.top + (y + row + 0.5f) * dy, p);
            sum += rgb;
            y_plane[(y + row) * y_pitch + x + col] = Byte(16.5f + 0.182586f * rgb.x + 0.614231f * rgb.y + 0.062007f * rgb.z);
        }
    }
    // Average each chroma pair over a 2x2 footprint, BT.709 limited range.
    const Float3 rgb = sum * 0.25f;
    const unsigned uv = (y / 2) * uv_pitch + x;
    uv_plane[uv]     = Byte(128.5f - 0.100644f * rgb.x - 0.338572f * rgb.y + 0.439216f * rgb.z);
    uv_plane[uv + 1] = Byte(128.5f + 0.439216f * rgb.x - 0.398942f * rgb.y - 0.040274f * rgb.z);
}
