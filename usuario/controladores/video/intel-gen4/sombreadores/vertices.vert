// Vértices de `dibujar`: la posición por la matriz del dibujo; el color se
// multiplica aquí por el del dibujo, así los de píxeles no necesitan datos.
// La matriz va en los primeros 16 números de sus constantes y `tinte` detrás.
attribute vec4 posicion;
attribute vec4 color;
attribute vec2 textura;
uniform mat4 matriz;
uniform vec4 tinte;
varying vec4 v_color;
varying vec2 v_textura;

void main() {
    gl_Position = matriz * posicion;
    v_color = color * tinte;
    v_textura = textura;
}
