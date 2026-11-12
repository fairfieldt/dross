// Each dispatch writes a disjoint rectangle; passes preserve Painter order.
struct Params { clip: vec4<u32>, source: vec4<u32>, output: vec4<u32> }
@group(0) @binding(0) var<storage, read> words: array<u32>;
@group(0) @binding(1) var<storage, read_write> pixels: array<u32>;
@group(0) @binding(2) var<uniform> p: Params;
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= p.clip.z || id.y >= p.clip.w) { return; }
    let x = p.clip.x + id.x;
    let y = p.clip.y + id.y;
    let at = y * p.output.x + x;
    let mode = p.source.w;
    var value = p.output.y;
    if (mode == 1u || mode == 2u) {
        value = words[p.source.x + id.y * p.source.y + id.x];
    }
    if (mode == 3u && y % 4u == 0u && x % 4u == (y % 8u / 4u * 2u)) {
        value = 0x555d61u;
    }
    if (mode == 2u) {
        let a = value >> 24u;
        if (a == 0u) { return; }
        let bg = pixels[at];
        var out = 0u;
        for (var shift = 0u; shift < 24u; shift += 8u) {
            out |= ((((bg >> shift) & 255u) * (255u-a) + ((value >> shift) & 255u) * a) / 255u) << shift;
        }
        value = out;
    }
    pixels[at] = value;
}
