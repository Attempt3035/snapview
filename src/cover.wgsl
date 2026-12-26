@group(0) @binding(0) var cover: texture_2d<f32>;
@group(0) @binding(1) var linear_sampler: sampler;
struct Vertex {
    @builtin(position) pos: vec4f,
    @location(0) uv: vec2f,
    @location(1) appearance: vec2f,
}

@vertex fn vertex(@builtin(vertex_index) i: u32,
                  @location(0) bounds: vec4f,
                  @location(1) appearance: vec2f) -> Vertex {
    let uv = vec2f(f32(i & 1u), f32(i >> 1u));
    let xy = bounds.xy + bounds.zw * (2.0 * uv - 1.0);
    return Vertex(vec4f(xy.x, -xy.y, 0.0, 1.0), uv, appearance);
}

@fragment fn fragment(v: Vertex) -> @location(0) vec4f {
    let color = textureSample(cover, linear_sampler, v.uv);
    let luma = dot(color.rgb, vec3f(0.2126, 0.7152, 0.0722));
    let d = length(v.uv - vec2f(0.5));
    let alpha = 1.0 - smoothstep(0.5 - fwidth(d), 0.5, d);
    return vec4f(mix(vec3f(luma), color.rgb, v.appearance.x), color.a * alpha * v.appearance.y);
}
