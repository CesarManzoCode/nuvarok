// El color del vértice, ya multiplicado por el del dibujo.
precision highp float;
varying vec4 v_color;
varying vec2 v_textura;

void main() {
    gl_FragColor = v_color;
}
