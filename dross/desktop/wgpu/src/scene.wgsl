struct Params { angle: f32, aspect: f32, pad: vec2<f32> };
@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var image: texture_2d<f32>;
@group(0) @binding(2) var filtering: sampler;
struct Vertex { @builtin(position) position: vec4<f32>, @location(0) uv: vec2<f32>, @location(1) @interpolate(flat) layer: u32 };
@vertex fn vs(@builtin(vertex_index) vertex: u32, @builtin(instance_index) layer: u32) -> Vertex {
    let corners = array<vec2<f32>,4>(vec2(-1.,1.),vec2(1.,1.),vec2(1.,-1.),vec2(-1.,-1.));
    let corner = corners[vertex];
    let size = select(0.60, 0.85, layer == 1u);
    let x = corner.x * size;
    let depth = select(0.3, 0.8, layer == 1u);
    var out: Vertex;
    out.position = vec4(x * cos(params.angle) / params.aspect, corner.y * size,
                        depth + x * sin(params.angle) * 0.15, 1.);
    out.uv = corner * vec2(0.5,-0.5) + vec2(0.5);
    out.layer = layer;
    return out;
}
@fragment fn fs(in: Vertex) -> @location(0) vec4<f32> {
    if in.layer == 1u { return vec4(0.,1.,1.,1.); }
    return textureSample(image, filtering, in.uv);
}
