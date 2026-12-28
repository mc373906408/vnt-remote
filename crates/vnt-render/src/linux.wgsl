struct Picture {
    // NV12 flag, full range, matrix number, sRGB framebuffer flag.
    format: vec4<f32>,
    cursor: vec4<f32>,
};
@group(0) @binding(0) var luma: texture_2d<f32>;
@group(0) @binding(1) var chroma: texture_2d<f32>;
@group(0) @binding(2) var cr: texture_2d<f32>;
@group(0) @binding(3) var pointer: texture_2d<f32>;
@group(0) @binding(4) var invert: texture_2d<f32>;
@group(0) @binding(5) var linear: sampler;
@group(0) @binding(6) var<uniform> picture: Picture;
struct Vertex {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};
@vertex fn vertex(@builtin(vertex_index) index: u32) -> Vertex {
    let uv = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    return Vertex(vec4<f32>(uv * vec2<f32>(2.0,-2.0) + vec2<f32>(-1.0,1.0),0.0,1.0),uv);
}
@fragment fn fragment(input: Vertex) -> @location(0) vec4<f32> {
    let y = textureSample(luma,linear,input.uv).r;
    let uv = textureSample(chroma,linear,input.uv).rg;
    let v = textureSample(cr,linear,input.uv).r;
    let full = picture.format.y > 0.5;
    let yy = select((y * 255.0 - 16.0) / 219.0, y, full);
    let cbcr = (vec2<f32>(uv.x,select(v,uv.y,picture.format.x>0.5)) * 255.0 - 128.0) / select(224.0,255.0,full);
    var k = vec2<f32>(0.2126,0.0722);
    if (picture.format.z == 1.0) { k = vec2<f32>(0.299,0.114); }
    if (picture.format.z == 2.0) { k = vec2<f32>(0.2627,0.0593); }
    let rb = yy + 2.0 * (1.0-k) * cbcr.yx;
    let green = (yy - dot(k,rb)) / (1.0-k.x-k.y);
    var color = clamp(vec3<f32>(rb.x,green,rb.y),vec3<f32>(0),vec3<f32>(1));
    let rect = picture.cursor;
    if (all(rect.zw>vec2<f32>(0))) {
        let at = (input.uv-rect.xy)/rect.zw;
        if (all(at>=vec2<f32>(0)) && all(at<vec2<f32>(1))) {
            let pixel = vec2<i32>(at*vec2<f32>(textureDimensions(pointer)));
            let shape = textureLoad(pointer,pixel,0);
            let mask = textureLoad(invert,pixel,0).rgb;
            color = vec3<f32>(vec3<u32>(round(color*255.0)) ^ vec3<u32>(round(mask*255.0))) / 255.0;
            color = mix(color,shape.rgb,shape.a);
        }
    }
    if (picture.format.w>0.5) {
        color = select(pow((color+0.055)/1.055,vec3<f32>(2.4)),color/12.92,color<=vec3<f32>(0.04045));
    }
    return vec4<f32>(color,1.0);
}
