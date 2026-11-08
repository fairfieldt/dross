#version 450

layout(location = 0) in vec2 f_texcoord;

layout(set=0,binding=2,std140) uniform PushConstants {
  mat4 transform;
  uint color;
} push_constants;

layout(set = 0, binding = 0) uniform sampler u_sampler;
layout(set = 0, binding = 1) uniform texture2D u_texture;

layout(location = 0) out vec4 diffuse_attachment;
// layout(location = 1) out vec4 normal_attachment;
layout(location = 2) out vec4 light_attachment;

void main() {
  vec4 tex_color = texture(
    sampler2D(u_texture, u_sampler),
    vec2((float(push_constants.color)*8.0+clamp(f_texcoord.x*8.0,0.5,7.5))/2048.0,f_texcoord.y)
  );

  if (tex_color.a == 0.0) {
    discard;
  }

  diffuse_attachment = tex_color;
  light_attachment = vec4(0.25);
}
