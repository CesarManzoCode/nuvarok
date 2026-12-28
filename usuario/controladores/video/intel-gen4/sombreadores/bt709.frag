// NV12 (BT.709, rango de video) a RGB: el plano 0 es la luma (8 bits) y el 1
// la crominancia (dos canales de 8 bits a la mitad de tamaño).
precision highp float;
uniform sampler2D luma;
uniform sampler2D croma;
varying vec4 v_color;
varying vec2 v_textura;

void main() {
    float y = 1.164384 * (texture2D(luma, v_textura).r - 0.062745);
    vec2 c = texture2D(croma, v_textura).rg - 0.501961;
    gl_FragColor = vec4(y + 1.792741 * c.y, y - 0.213249 * c.x - 0.532909 * c.y, y + 2.112402 * c.x, 1.0) * v_color;
}
