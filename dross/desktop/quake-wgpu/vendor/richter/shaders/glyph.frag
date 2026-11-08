#version 450


layout(location = 0) in vec2 f_texcoord;
layout(location = 1) flat in uint f_layer;

layout(location = 0) out vec4 output_attachment;

layout(set = 0, binding = 0) uniform sampler u_sampler;
layout(set = 0, binding = 1) uniform texture2D u_texture;

void main() {
  vec4 color = texture(sampler2D(u_texture, u_sampler), (vec2(float(f_layer%16u),float(f_layer/16u))*8.0+clamp(f_texcoord*8.0,vec2(0.5),vec2(7.5)))/128.0);
  if (color.a == 0) {
    discard;
  } else {
    output_attachment = color;
  }
}
