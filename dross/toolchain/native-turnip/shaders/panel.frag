#version 450
layout(location=0) out vec4 color;
void main() {
    ivec2 cell = ivec2(gl_FragCoord.xy) / 64;
    color = vec4(float(cell.x & 1),float(cell.y & 1),1,1);
}
