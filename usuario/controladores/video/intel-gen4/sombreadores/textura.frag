// La textura por el color: con el alfa de la textura (copiar, escalar, mezclar
// con una opacidad global y `TexturaAlfa`). Un origen sin alfa lo da entero
// por el formato de su superficie.
precision highp float;
uniform sampler2D imagen;
varying vec4 v_color;
varying vec2 v_textura;

void main() {
    gl_FragColor = texture2D(imagen, v_textura) * v_color;
}
