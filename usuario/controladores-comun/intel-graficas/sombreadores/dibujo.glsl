#include "comun.glsl"
// El dibujo de una lista de triángulos en tres pasadas de cómputo, por tandas de 1024:
// `preparar` deja un registro por triángulo, `repartir` marca qué triángulos tocan cada
// casilla de 64×64 y `pintar` recorre en orden, por cada píxel, los de su casilla. El orden
// se respeta sin atómicos porque cada píxel lo pinta un solo hilo.

const uint TANDA = 1024;
const uint CASILLA = 64;
const uint PALABRAS_CASILLA = TANDA / 32;

struct Triangulo {
    // E_i(x, y) = a[i]·x + b[i]·y + c[i], positivas dentro; .w es el plano de z (de 0 a 1).
    vec4 a, b, c;
    uvec4 caja;            // x0, y0, x1, y1 (sin incluir); vacía si no se dibuja
    vec4 color[3];
    vec2 uv[3];
    vec2 sobra;
};

layout(buffer_reference, std430, buffer_reference_align = 16) buffer Triangulos { Triangulo t[]; };
layout(buffer_reference, std430, buffer_reference_align = 4) buffer Mascaras { uint m[]; };

// Un dibujo, o una tanda de él.
layout(buffer_reference, std430, buffer_reference_align = 16) readonly buffer Dibujo {
    uint64_t destino, profundidad;
    uint64_t vertices, indices;
    uint64_t largo_vertices;   // en bytes
    uint64_t triangulos, mascaras;
    uint64_t textura;
    uint paso_destino, formato_destino;
    uint paso_z;
    uint cuenta;               // triángulos de esta tanda
    uint indices_de_16;
    uint descarte;             // 0 ninguno, 1 frontales, 2 traseras
    uint mezcla;               // 0 ninguna, 1 premultiplicada, 2 recta, 3 suma
    uint prueba;               // 0 a 7 como `Comparacion`; 8 sin prueba
    uint escribir_z, escribir_color;
    uint sombreado;            // 0 color, 1 textura, 2 textura con su alfa
    uint filtro, borde;        // 0 vecino, 1 bilineal; 0 repetir, 1 espejo, 2 estirar
    uint ancho_textura, alto_textura, paso_textura, formato_textura;
    uint casillas_por_linea;
    uint cero0, cero1;
    vec4 color;
    mat4 matriz;
    vec4 ventana;              // escala x, y y centro x, y
    vec2 rango_z;              // escala y origen
    vec2 cero2;
    uvec4 recorte;             // x0, y0, x1, y1
};
layout(push_constant) uniform Datos { Dibujo d; };
