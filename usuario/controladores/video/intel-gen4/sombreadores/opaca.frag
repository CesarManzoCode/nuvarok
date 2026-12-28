// La textura sin su alfa: el que sale es solo el del color (`Textura`).
precision highp float;
uniform sampler2D imagen;
varying vec4 v_color;
varying vec2 v_textura;

void main() {
    gl_FragColor = vec4(texture2D(imagen, v_textura).rgb, 1.0) * v_color;
}
