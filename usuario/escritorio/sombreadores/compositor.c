// Los sombreadores con que el escritorio compone en una gráfica GFX9. No los usa la
// construcción: `generar.sh` los pasa a palabras en `src/compositor/programas.rs`.
//
// Cada función da el color, ya multiplicado por su alfa, del punto (px, py) del
// destino. `t` es la tabla del dibujo (la de `video-dibujo`), con lo propio en:
//
// | Desde | Qué |
// |---|---|
// | 0x100, 0x120, 0x140 | texturas A, B y C |
// | 0x160 | máscara: un byte por punto |
// | 0x170 | datos: tablas de degradados, pesos, mallas, toques y curvas |
// | 0x180 | muestreador suave, que repite la orilla |
// | 0x190 | constantes: `Comun` y detrás las del programa |

typedef unsigned int uint;
typedef float v2 __attribute__((ext_vector_type(2)));
typedef float v3 __attribute__((ext_vector_type(3)));
typedef float v4 __attribute__((ext_vector_type(4)));

#define FIJA __attribute__((address_space(4)))
#define DENTRO static inline __attribute__((always_inline))
#define PROGRAMA __attribute__((always_inline)) v4

typedef const FIJA char *Tabla;

enum { MASCARA = 0x160, DATOS = 0x170, MUESTREADOR = 0x180, CONSTANTES = 0x190 };

// De `apoyo.ll`: lecturas con límite (lo de fuera es cero) y la textura filtrada.
uint leer8(Tabla t, uint descriptor, uint byte);
uint leer32(Tabla t, uint descriptor, uint byte);
v4 muestrear(Tabla t, uint textura, uint muestreador, float u, float v);

struct Comun {
    // Dónde está la máscara y su caja, lo que mide guardada y cuánto de cada orilla va
    // tal cual; lo del medio se repite. Con ancho 0 no hay.
    int mx, my, caja_w, caja_h, w, h, borde;
    float alfa;
};

struct Tinta {
    // 0 color, 1 lineal, 2 radial, 3 cónico, 4 dos colores en diagonal.
    int tipo, tabla;
    float a, b, c;
    uint uno, dos;
    int _nada;
};

struct Pintar { struct Comun k; struct Tinta de, a; float cambio; };

struct Imagen { struct Comun k; int x, y; float fx, fy; int w, h, sin_alfa; };

struct Difuso {
    struct Comun k;
    // Lo que se suma al punto para tenerlo en la pantalla (en las hojas).
    int dx, dy;
    // La esquina de lo reducido, su reducción y uno entre lo que mide.
    int x, y;
    float f, iw, ih;
    int ruido;
    // Donde va la variante.
    int zx, zy, zw, zh;
    int variante;
    float p[5];
    uint tinte, otro;
    int toques, cuantos;
    // La imagen que decide dónde se ve, si la hay.
    int con_capa, cx, cy;
    float cfx, cfy;
    int cw, ch, minimo, maximo;
    // La esquina de la que no está difuminada.
    int nx, ny, nw, nh;
};

struct Aparte {
    struct Comun k;
    float x, y, w, h;
    float seno, coseno;
    int lados, malla, orilla;
};

struct Puesta {
    // La imagen va donde la capa: su lugar y su medida; `minimo` es si no se mira su alfa.
    struct Difuso d;
    float alfa;
};

struct Estela {
    // La ventana, y detrás sus copias: de cada una van cinco números en los datos, su caja
    // y cuánto se ve.
    struct Aparte v;
    int copias, datos, giradas;
};

struct Reducir { struct Comun k; int x, y, f, x1, y1; float iw, ih; };

struct Pasada {
    struct Comun k;
    float ix, iy, iw, ih;
    int pesos, cuantos, ajusta;
    float contraste, brillo, viveza, oscurecer;
};

struct Rematar {
    struct Comun k;
    int giro, mw, mh, ow, oh, ancho, alto;
    int acercada, suave;
    float paso, ex, ey;
    int filtra;
    float filtro[12];
    // 0 tal cual, 1 curva de 8 bits, 2 HDR.
    int tono;
    float canales[3];
};

DENTRO float menor(float a, float b) { return __builtin_fminf(a, b); }
DENTRO float mayor(float a, float b) { return __builtin_fmaxf(a, b); }
DENTRO float entre(float v, float a, float b) { return menor(mayor(v, a), b); }
DENTRO float uno(float v) { return entre(v, 0.0f, 1.0f); }
DENTRO int dentro(int v, int a, int b) { return v < a ? a : v > b ? b : v; }
DENTRO float piso(float v) { return __builtin_floorf(v); }
DENTRO float valor(float v) { return __builtin_fabsf(v); }
DENTRO float raiz(float v) { return __builtin_sqrtf(v); }
// El seno de `v` vueltas.
DENTRO float seno(float v) { return __builtin_amdgcn_sinf(__builtin_amdgcn_fractf(v)); }
DENTRO v4 mezclar(v4 a, v4 b, float t) { return a + (b - a) * t; }
DENTRO v4 color(uint c) {
    return (v4){(float)(c >> 16 & 255), (float)(c >> 8 & 255), (float)(c & 255), (float)(c >> 24)} * (1.0f / 255.0f);
}
DENTRO v4 premultiplicar(v4 c, float cubre) {
    float a = c.w * cubre;
    return (v4){c.x * a, c.y * a, c.z * a, a};
}

DENTRO __amdgpu_texture_t textura(Tabla t, uint n) { return *(const FIJA __amdgpu_texture_t *)(t + 0x100 + 0x20 * n); }
DENTRO v4 punto(Tabla t, uint n, int x, int y) {
    return __builtin_amdgcn_image_load_2d_v4f32_i32(15, x, y, textura(t, n), 0, 0);
}
DENTRO v4 suave(Tabla t, uint n, float u, float v) { return muestrear(t, 0x100 + 0x20 * n, MUESTREADOR, u, v); }
DENTRO float dato(Tabla t, uint byte) { return __builtin_bit_cast(float, leer32(t, DATOS, byte)); }

DENTRO int situar(int v, int largo, int lado, int borde) {
    if (largo <= lado) return v < lado - 1 ? v : lado - 1;
    if (v < borde) return v;
    if (v >= largo - borde) return v - (largo - lado);
    return borde;
}

// Cuánto se pinta del punto: la máscara por el alfa del dibujo.
DENTRO float cubre(Tabla t, const FIJA struct Comun *k, int px, int py) {
    if (k->caja_w == 0) return k->alfa;
    int x = px - k->mx, y = py - k->my;
    if (x < 0 || y < 0 || x >= k->caja_w || y >= k->caja_h) return 0.0f;
    x = situar(x, k->caja_w, k->w, k->borde);
    y = situar(y, k->caja_h, k->h, k->borde);
    return (float)leer8(t, MASCARA, (uint)(y * k->w + x)) * (1.0f / 255.0f) * k->alfa;
}

// El umbral de tramado del punto: sin él un degradado oscuro se ve a franjas.
DENTRO float umbral(int px, int py) {
    // Una matriz de 4×4 con un cuatro bits por casilla.
    uint fila = (uint)(py & 3), col = (uint)(px & 3);
    uint filas = fila == 0 ? 0xa280u : fila == 1 ? 0x6e4cu : fila == 2 ? 0x91b3u : 0x5d7fu;
    return (float)(filas >> (col * 4) & 15) * (1.0f / 16.0f);
}

DENTRO v4 tramar(v4 c, int px, int py) {
    float u = umbral(px, py);
    v4 v = c * 255.0f + u;
    return (v4){piso(v.x), piso(v.y), piso(v.z), piso(v.w)} * (1.0f / 255.0f);
}

// El ángulo de (x, y) en vueltas, de 0 a 1.
DENTRO float vueltas(float y, float x) {
    float ax = valor(x), ay = valor(y);
    float m = mayor(ax, ay);
    float q = m == 0.0f ? 0.0f : menor(ax, ay) / m;
    float s = q * q;
    float r = ((-0.0464964749f * s + 0.15931422f) * s - 0.327622764f) * s * q + q;
    if (ay > ax) r = 1.57079637f - r;
    if (x < 0.0f) r = 3.14159274f - r;
    if (y < 0.0f) r = -r;
    return __builtin_amdgcn_fractf(r * 0.159154943f);
}

DENTRO v4 tinta(Tabla t, const FIJA struct Tinta *k, int px, int py) {
    if (k->tipo == 0) return color(k->uno);
    float x = (float)px + 0.5f, y = (float)py + 0.5f, d;
    if (k->tipo == 4) {
        d = uno(((float)px - k->a + (float)py - k->b) * k->c);
        return mezclar(color(k->uno), color(k->dos), d);
    }
    if (k->tipo == 1) {
        d = x * k->a + y * k->b + k->c;
    } else {
        float dx = x - k->a, dy = y - k->b;
        d = k->tipo == 2 ? raiz(dx * dx + dy * dy) * k->c : __builtin_amdgcn_fractf(vueltas(dx, -dy) - k->c);
    }
    uint i = (uint)k->tabla + (uint)(uno(d) * 256.0f) * 8;
    uint bajo = leer32(t, DATOS, i), alto = leer32(t, DATOS, i + 4);
    v4 c = (v4){(float)(alto & 0xffff), (float)(bajo >> 16), (float)(bajo & 0xffff), (float)(alto >> 16)};
    return tramar(c * (1.0f / 65280.0f), px, py);
}

PROGRAMA pintar(Tabla t, int px, int py) {
    const FIJA struct Pintar *k = (const FIJA struct Pintar *)(t + CONSTANTES);
    v4 c;
    if (k->cambio <= 0.0f) c = tinta(t, &k->de, px, py);
    else if (k->cambio >= 1.0f) c = tinta(t, &k->a, px, py);
    else c = mezclar(tinta(t, &k->de, px, py), tinta(t, &k->a, px, py), k->cambio);
    return premultiplicar(c, cubre(t, &k->k, px, py));
}

PROGRAMA imagen(Tabla t, int px, int py) {
    const FIJA struct Imagen *k = (const FIJA struct Imagen *)(t + CONSTANTES);
    int x = (int)piso((float)(px - k->x) * k->fx + 0.001f), y = (int)piso((float)(py - k->y) * k->fy + 0.001f);
    v4 c = punto(t, 0, dentro(x, 0, k->w - 1), dentro(y, 0, k->h - 1));
    if (k->sin_alfa) c.w = 1.0f;
    return premultiplicar(c, cubre(t, &k->k, px, py));
}

// Lo difuminado, corrido (dx, dy) puntos desde el (x, y) de la pantalla.
DENTRO v4 difusa(Tabla t, const FIJA struct Difuso *k, float x, float y) {
    v4 c = suave(t, 0, (x + 0.5f - (float)k->x) * k->f * k->iw, (y + 0.5f - (float)k->y) * k->f * k->ih);
    c.w = 1.0f;
    return c;
}

DENTRO v4 tenir(v4 p, uint tinte, float parte) {
    v4 c = color(tinte);
    v4 r = mezclar(p, c, c.w * uno(parte));
    r.w = 1.0f;
    return r;
}

DENTRO uint azar(int x, int y) {
    uint h = ((uint)x * 0x9e3779b1u ^ (uint)y * 0x85ebca77u) * 0xc2b2ae3du;
    return h ^ h >> 15;
}

DENTRO int cociente(int v, int d) { return (int)piso((float)v / (float)d); }

DENTRO v4 variante(Tabla t, const FIJA struct Difuso *k, int px, int py) {
    float x = (float)px, y = (float)py;
    int ix = px - k->zx, iy = py - k->zy;
    float zx = (float)ix, zy = (float)iy, w = (float)k->zw, h = (float)k->zh;
    float p0 = k->p[0], p1 = k->p[1], p2 = k->p[2], p3 = k->p[3];
    switch (k->variante) {
    case 1: {
        // Acrílico: refracción, borde, claridad y aberración.
        int d = ix < iy ? ix : iy, der = k->zw - 1 - ix, aba = k->zh - 1 - iy;
        d = der < d ? der : d;
        d = aba < d ? aba : d;
        float orilla = p1 - (float)d;
        float e = orilla > 0.0f ? orilla / p1 : 0.0f;
        float fuerza = e * e * p0;
        float nx = d == ix ? 1.0f : d == iy ? 0.0f : d == der ? -1.0f : 0.0f;
        float ny = d == ix ? 0.0f : d == iy ? 1.0f : d == der ? 0.0f : -1.0f;
        v4 c = difusa(t, k, x + nx * fuerza, y + ny * fuerza);
        if (p3 != 0.0f && fuerza != 0.0f) {
            float a = fuerza * (1.0f + p3), b = fuerza * (1.0f - p3);
            c.x = difusa(t, k, x + nx * a, y + ny * a).x;
            c.z = difusa(t, k, x + nx * b, y + ny * b).z;
        }
        if (p2 != 0.0f) c = mezclar(c, punto(t, 2, dentro(px - k->nx, 0, k->nw - 1), dentro(py - k->ny, 0, k->nh - 1)), p2);
        return tenir(c, k->tinte, 1.0f);
    }
    case 2: {
        // Aurora: intensidad y tiempo.
        float u = (zx + 0.5f) / w, v = (zy + 0.5f) / h;
        float onda = u * 3.0f - p1 * 2.0f;
        float una = 0.5f + seno(u + p1) * 0.125f + seno(onda) * 0.0625f;
        float otra = 0.5f + seno(u + p1 + 0.333328f) * 0.125f + seno(onda + 0.333328f) * 0.0625f;
        float rayo = (200.0f + seno(u * 9.0f + p1 * 3.0f) * 56.0f) * (1.0f / 256.0f) * p0;
        v4 c = difusa(t, k, x, y);
        c = tenir(c, k->tinte, mayor(1.0f - 2.0f * valor(v - una), 0.0f) * rayo);
        return tenir(c, k->otro, mayor(1.0f - 2.0f * valor(v - otra), 0.0f) * rayo);
    }
    case 3: {
        // Gotas: cuánto bajaron.
        const int celda = 56;
        int columna = cociente(ix, celda);
        int paso = 1 + (int)(azar(columna, 7) & 3);
        int v = iy - (int)p0 * paso / 4 + (int)(azar(columna, 3) & 63);
        int renglon = cociente(v, celda);
        uint a = azar(columna, renglon);
        int r = 5 + (int)(a & 15), hueco = celda - 2 * r;
        int cx = r + (int)((a >> 8 & 63) % (uint)hueco), cy = r + (int)((a >> 16 & 63) % (uint)hueco);
        int dx = ix - columna * celda - cx, dy = v - renglon * celda - cy, d = dx * dx + dy * dy;
        if (a >> 24 > 150 || d >= r * r) return difusa(t, k, x, y);
        // Una lente que da vuelta a lo de detrás, con su brillo.
        v4 c = difusa(t, k, x - 3.0f * (float)dx, y - 3.0f * (float)dy);
        float luz = (float)d * 96.0f / (float)(r * r) - (float)(dx + dy) * 48.0f / (float)r;
        return tenir(c, 0xffffffffu, entre(luz, 0.0f, 96.0f) * (1.0f / 256.0f));
    }
    case 4: {
        // Frasco: distorsión, lleno, turbulencia y tiempo.
        float u = zx * (1.0f / 256.0f);
        float onda = 16.0f * (seno(u + p3) + 0.5f * seno(2.0f * u - 3.0f * p3)) * p2;
        float nivel = h - h * p1 + onda;
        if (zy < nivel) return difusa(t, k, x, y);
        float dx = seno(zy * (700.0f / 65536.0f) + p3 * 2.0f) * p0, dy = seno(zx * (500.0f / 65536.0f) - p3) * p0;
        v4 c = difusa(t, k, x + dx, y + dy);
        if (zy - nivel < 3.0f) c = tenir(c, 0xffffffffu, 0.25f);
        return tenir(c, k->tinte, 1.0f);
    }
    case 5: {
        // Vidrio: fuerza y uno entre su tamaño.
        float dx = seno(zx * p1 + seno(zy * p1 * 0.5f) * 0.25f) * p0;
        float dy = seno(zy * p1 + seno(zx * p1 * 0.5f) * 0.25f) * p0;
        v4 c = difusa(t, k, x + dx, y + dy);
        return tenir(c, 0xffffffffu, entre((dx + dy) * 4.0f, 0.0f, 28.0f) * (1.0f / 256.0f));
    }
    case 6: {
        // Bruma: intensidad e irisado.
        float a = (zx * 40.0f + zy * 64.0f) * (1.0f / 65536.0f) + seno((zx * 90.0f + zy * 30.0f) * (1.0f / 65536.0f)) * 0.25f;
        v4 nacar = (v4){192.0f + 64.0f * seno(a) * p1, 192.0f + 64.0f * seno(a + 0.333328f) * p1,
                        192.0f + 64.0f * seno(a + 0.666656f) * p1, 255.0f} * (1.0f / 255.0f);
        nacar = (v4){uno(nacar.x), uno(nacar.y), uno(nacar.z), 1.0f};
        return mezclar(difusa(t, k, x, y), nacar, p0);
    }
    case 7: {
        // Calor: el tiempo y su mitad.
        float dx = 2.0f * (seno(zy * (1800.0f / 65536.0f) + p0) + seno(zy * (700.0f / 65536.0f) - p1));
        float dy = seno((zx * 900.0f + zy * 400.0f) * (1.0f / 65536.0f) + p0);
        return difusa(t, k, x + dx, y + dy);
    }
    case 8: {
        // Los aros de los toques: dónde, hasta dónde llegaron, su ancho y su fuerza.
        float sx = 0.0f, sy = 0.0f;
        for (int n = 0; n < k->cuantos; n++) {
            uint i = (uint)(k->toques + n * 20);
            float dx = zx - dato(t, i), dy = zy - dato(t, i + 4), frente = dato(t, i + 8), ancho = dato(t, i + 12);
            float d = raiz(dx * dx + dy * dy), lejos = d - frente;
            if (d < 1.0f || valor(lejos) >= ancho) continue;
            float e = seno(lejos * 0.5f / ancho) * dato(t, i + 16) / d;
            sx += e * dx;
            sy += e * dy;
        }
        return difusa(t, k, x + entre(sx, -256.0f, 256.0f), y + entre(sy, -256.0f, 256.0f));
    }
    default:
        return difusa(t, k, x, y);
    }
}

// Lo que la segunda textura tiene en ese punto.
DENTRO v4 de_encima(Tabla t, const FIJA struct Difuso *k, int px, int py) {
    int x = (int)piso((float)(px - k->cx) * k->cfx + 0.001f), y = (int)piso((float)(py - k->cy) * k->cfy + 0.001f);
    return punto(t, 1, dentro(x, 0, k->cw - 1), dentro(y, 0, k->ch - 1));
}

// Lo difuminado con su variante y su grano, sin mirar qué lo cubre.
DENTRO v4 vestido(Tabla t, const FIJA struct Difuso *k, int px, int py) {
    px += k->dx;
    py += k->dy;
    v4 c = variante(t, k, px, py);
    if (k->ruido) {
        // El mismo grano en el mismo sitio: no titila al repintar.
        uint h = ((uint)(px & 127) * 0x9e3779b1u ^ (uint)(py & 127) * 0x85ebca77u) * 0xc2b2ae3du;
        float g = (float)((int)((h >> 16) % (uint)(2 * k->ruido + 1)) - k->ruido) * (1.0f / 255.0f);
        c = (v4){uno(c.x + g), uno(c.y + g), uno(c.z + g), 1.0f};
    }
    return c;
}

PROGRAMA difuso(Tabla t, int px, int py) {
    const FIJA struct Difuso *k = (const FIJA struct Difuso *)(t + CONSTANTES);
    float a = cubre(t, &k->k, px, py);
    if (k->con_capa) {
        // Bajo lo opaco no se va a ver, y bajo lo que no se pinta no va.
        int suyo = (int)(de_encima(t, k, px, py).w * 255.0f + 0.5f);
        if (suyo < k->minimo || suyo > k->maximo) return (v4){0.0f, 0.0f, 0.0f, 0.0f};
    }
    v4 c = vestido(t, k, px, py);
    return (v4){c.x * a, c.y * a, c.z * a, a};
}

// Lo difuminado y la imagen que va encima, en una pasada: el destino se escribe una vez y,
// si lo difuminado es opaco, no se lee.
PROGRAMA puesta(Tabla t, int px, int py) {
    const FIJA struct Puesta *k = (const FIJA struct Puesta *)(t + CONSTANTES);
    v4 c = de_encima(t, &k->d, px, py);
    if (k->d.minimo) c.w = 1.0f;
    c = premultiplicar(c, k->alfa);
    if (c.w >= 1.0f) return c;
    v4 b = vestido(t, &k->d, px, py);
    return c + b * (k->d.k.alfa * (1.0f - c.w));
}

// Cuánto de un punto cae dentro de un largo.
DENTRO float cae(float v, float largo) { return uno(menor(v + 0.5f, largo - v + 0.5f)); }

// Una ventana ya pintada en su hoja, girada, estirada o deformada.
DENTRO v4 hoja(Tabla t, const FIJA struct Aparte *k, int px, int py) {
    float x = (float)px + 0.5f - k->x, y = (float)py + 0.5f - k->y, a = k->k.alfa;
    if (k->lados) {
        float n = (float)k->lados;
        float u = entre((x - 0.5f) * n / k->w, 0.0f, n - 0.004f), v = entre((y - 0.5f) * n / k->h, 0.0f, n - 0.004f);
        float cu = piso(u), cv = piso(v), tu = u - cu, tv = v - cv;
        uint fila = (uint)(k->lados + 1) * 8, i = (uint)k->malla + (uint)cv * fila + (uint)cu * 8;
        v2 p = (v2){dato(t, i), dato(t, i + 4)}, q = (v2){dato(t, i + 8), dato(t, i + 12)};
        v2 r = (v2){dato(t, i + fila), dato(t, i + fila + 4)}, s = (v2){dato(t, i + fila + 8), dato(t, i + fila + 12)};
        p += (q - p) * tu;
        r += (s - r) * tu;
        p += (r - p) * tv;
        x -= p.x;
        y -= p.y;
    } else if (k->orilla) {
        float mx = x - k->w * 0.5f, my = y - k->h * 0.5f;
        x = mx * k->coseno + my * k->seno + k->w * 0.5f;
        y = my * k->coseno - mx * k->seno + k->h * 0.5f;
    }
    if (k->orilla) a *= cae(x, k->w) * cae(y, k->h);
    else if (x < 0.0f || y < 0.0f || x >= k->w || y >= k->h) a = 0.0f;
    if (a <= 0.0f) return (v4){0.0f, 0.0f, 0.0f, 0.0f};
    return suave(t, 0, x / k->w, y / k->h) * a;
}

PROGRAMA aparte(Tabla t, int px, int py) {
    return hoja(t, (const FIJA struct Aparte *)(t + CONSTANTES), px, py);
}

// Una hoja con toda su estela en una pasada, de lo de más arriba (la ventana, y luego la
// primera copia) a lo de más abajo: el destino se lee y se escribe una vez, y no una por
// copia.
PROGRAMA estela(Tabla t, int px, int py) {
    const FIJA struct Estela *k = (const FIJA struct Estela *)(t + CONSTANTES);
    v4 c = hoja(t, &k->v, px, py);
    // Lo que falta ya no llega a medio nivel de color.
    for (int n = 0; n < k->copias && c.w <= 0.998f; n++) {
        uint i = (uint)k->datos + (uint)n * 20;
        float w = dato(t, i + 8), h = dato(t, i + 12), a = dato(t, i + 16);
        float x = (float)px + 0.5f - dato(t, i), y = (float)py + 0.5f - dato(t, i + 4);
        if (k->giradas) {
            float mx = x - w * 0.5f, my = y - h * 0.5f;
            x = mx * k->v.coseno + my * k->v.seno + w * 0.5f;
            y = my * k->v.coseno - mx * k->v.seno + h * 0.5f;
            a *= cae(x, w) * cae(y, h);
        } else if (x < 0.0f || y < 0.0f || x >= w || y >= h) {
            a = 0.0f;
        }
        if (a <= 0.0f) continue;
        c += suave(t, 0, x / w, y / h) * (a * (1.0f - c.w));
    }
    return c;
}

// Un punto de lo reducido: el promedio de los suyos.
PROGRAMA reducir(Tabla t, int px, int py) {
    const FIJA struct Reducir *k = (const FIJA struct Reducir *)(t + CONSTANTES);
    float f = (float)k->f;
    float x = (float)k->x + ((float)px + 0.5f) * f, y = (float)k->y + ((float)py + 0.5f) * f;
    float x0 = (float)k->x + 0.5f, y0 = (float)k->y + 0.5f, x1 = (float)k->x1 - 0.5f, y1 = (float)k->y1 - 0.5f;
    v4 c;
    if (k->f == 4) {
        float ax = entre(x - 1.0f, x0, x1) * k->iw, bx = entre(x + 1.0f, x0, x1) * k->iw;
        float ay = entre(y - 1.0f, y0, y1) * k->ih, by = entre(y + 1.0f, y0, y1) * k->ih;
        c = (suave(t, 0, ax, ay) + suave(t, 0, bx, ay) + suave(t, 0, ax, by) + suave(t, 0, bx, by)) * 0.25f;
    } else {
        c = suave(t, 0, entre(x, x0, x1) * k->iw, entre(y, y0, y1) * k->ih);
    }
    c.w = 1.0f;
    return c;
}

// Una pasada del desenfoque, a lo ancho o a lo alto, y en la última lo demás del cristal.
PROGRAMA pasada(Tabla t, int px, int py) {
    const FIJA struct Pasada *k = (const FIJA struct Pasada *)(t + CONSTANTES);
    float u = ((float)px + 0.5f) * k->iw, v = ((float)py + 0.5f) * k->ih;
    v4 c = (v4){0.0f, 0.0f, 0.0f, 0.0f};
    for (int n = 0; n < k->cuantos; n++) {
        float lejos = dato(t, (uint)(k->pesos + n * 8)), peso = dato(t, (uint)(k->pesos + n * 8 + 4));
        c += suave(t, 0, u + lejos * k->ix, v + lejos * k->iy) * peso;
    }
    if (k->ajusta) {
        float medio = 128.0f / 255.0f;
        float r = uno(((c.x - medio) * k->contraste + medio) * k->brillo);
        float g = uno(((c.y - medio) * k->contraste + medio) * k->brillo);
        float b = uno(((c.z - medio) * k->contraste + medio) * k->brillo);
        if (k->viveza != 0.0f) {
            float luz = (r * 54.0f + g * 183.0f + b * 19.0f) * (1.0f / 256.0f);
            float saturado = mayor(mayor(r, g), b) - menor(menor(r, g), b);
            float suma = k->viveza * (1.0f - saturado), resta = luz * k->oscurecer * menor(suma, 1.0f);
            r = luz + (r - luz) * (1.0f + suma) - resta;
            g = luz + (g - luz) * (1.0f + suma) - resta;
            b = luz + (b - luz) * (1.0f + suma) - resta;
        }
        c = (v4){uno(r), uno(g), uno(b), 1.0f};
    }
    c.w = 1.0f;
    return c;
}

// De lo compuesto a lo que lee el monitor: escala, giro, lo acercado, filtro y tono.
PROGRAMA rematar(Tabla t, int px, int py) {
    const FIJA struct Rematar *k = (const FIJA struct Rematar *)(t + CONSTANTES);
    int ox = px, oy = py;
    if (k->giro == 90) { ox = py; oy = k->mw - 1 - px; }
    else if (k->giro == 180) { ox = k->mw - 1 - px; oy = k->mh - 1 - py; }
    else if (k->giro == 270) { ox = k->mh - 1 - py; oy = px; }
    int x = ox, y = oy;
    if (k->ow != k->ancho || k->oh != k->alto) {
        x = (int)((uint)ox * (uint)k->ancho / (uint)k->ow);
        y = (int)((uint)oy * (uint)k->alto / (uint)k->oh);
    }
    v4 c;
    if (k->acercada) {
        float u = k->ex + ((float)x + 0.5f) * k->paso, v = k->ey + ((float)y + 0.5f) * k->paso;
        c = k->suave ? suave(t, 0, u / (float)k->ancho, v / (float)k->alto)
                     : punto(t, 0, dentro((int)u, 0, k->ancho - 1), dentro((int)v, 0, k->alto - 1));
    } else {
        c = punto(t, 0, dentro(x, 0, k->ancho - 1), dentro(y, 0, k->alto - 1));
    }
    if (k->filtra) {
        float r = c.x * k->filtro[0] + c.y * k->filtro[1] + c.z * k->filtro[2] + k->filtro[3];
        float g = c.x * k->filtro[4] + c.y * k->filtro[5] + c.z * k->filtro[6] + k->filtro[7];
        float b = c.x * k->filtro[8] + c.y * k->filtro[9] + c.z * k->filtro[10] + k->filtro[11];
        c = (v4){uno(r), uno(g), uno(b), 1.0f};
    }
    if (k->tono) {
        uint r = (uint)(c.x * 255.0f + 0.5f), g = (uint)(c.y * 255.0f + 0.5f), b = (uint)(c.z * 255.0f + 0.5f);
        if (k->tono == 1) {
            c = (v4){dato(t, r * 4), dato(t, 1024 + g * 4), dato(t, 2048 + b * 4), 1.0f};
        } else {
            // De sRGB a luz, a los primarios de BT.2020 y a la curva PQ.
            float lr = menor(dato(t, r * 4) * k->canales[0], 1.0f), lg = menor(dato(t, g * 4) * k->canales[1], 1.0f);
            float lb = menor(dato(t, b * 4) * k->canales[2], 1.0f);
            uint pr = (uint)(uno((lr * 10279.0f + lg * 5395.0f + lb * 710.0f) * (1.0f / 16384.0f)) * 65535.0f);
            uint pg = (uint)(uno((lr * 1132.0f + lg * 15065.0f + lb * 187.0f) * (1.0f / 16384.0f)) * 65535.0f);
            uint pb = (uint)(uno((lr * 269.0f + lg * 1442.0f + lb * 14673.0f) * (1.0f / 16384.0f)) * 65535.0f);
            c = (v4){dato(t, 1024 + pr * 4), dato(t, 1024 + pg * 4), dato(t, 1024 + pb * 4), 1.0f};
        }
    }
    c.w = 1.0f;
    return c;
}
