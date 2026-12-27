// Lo común de los sombreadores de cómputo. Todo se alcanza por dirección de 64 bits: no hay
// tablas de enlace ni muestreadores, así el mismo programa sirve en todas las generaciones.
#extension GL_EXT_buffer_reference : require
#extension GL_EXT_shader_explicit_arithmetic_types_int64 : require
#extension GL_EXT_shader_explicit_arithmetic_types_int16 : require
#extension GL_EXT_shader_16bit_storage : require

layout(buffer_reference, std430, buffer_reference_align = 4) buffer U32 { uint v; };
layout(buffer_reference, std430, buffer_reference_align = 2) buffer U16 { uint16_t v; };

// Formatos de un píxel, con los números de `sombreadores.rs`.
const uint XRGB8888 = 0, ARGB8888 = 1, XRGB2101010 = 2, ARGB2101010 = 3, XBGR8888 = 4, ABGR8888 = 5;
const uint XBGR2101010 = 6, ABGR2101010 = 7, RGB565 = 8, XBGR16F = 9, ABGR16F = 10;

uint bytes_de(uint f) { return f == RGB565 ? 2 : f >= XBGR16F ? 8 : 4; }

vec4 abrir(uint f, uint a, uint b) {
    if (f <= ARGB8888) {
        vec4 c = unpackUnorm4x8(a).zyxw;
        return f == XRGB8888 ? vec4(c.rgb, 1.0) : c;
    }
    if (f == XBGR8888 || f == ABGR8888) {
        vec4 c = unpackUnorm4x8(a);
        return f == XBGR8888 ? vec4(c.rgb, 1.0) : c;
    }
    if (f == RGB565) return vec4(float(a >> 11 & 31) / 31.0, float(a >> 5 & 63) / 63.0, float(a & 31) / 31.0, 1.0);
    if (f >= XBGR16F) {
        vec4 c = vec4(unpackHalf2x16(a), unpackHalf2x16(b));
        return f == XBGR16F ? vec4(c.rgb, 1.0) : c;
    }
    vec3 c = vec3(uvec3(a, a >> 10, a >> 20) & 1023u) / 1023.0;
    if (f <= ARGB2101010) c = c.bgr;
    return vec4(c, (f & 1) == 0 ? 1.0 : float(a >> 30) / 3.0);
}

uvec2 cerrar(uint f, vec4 c) {
    if (f >= XBGR16F) return uvec2(packHalf2x16(c.rg), packHalf2x16(vec2(c.b, f == XBGR16F ? 1.0 : c.a)));
    if ((f & 1) == 0) c.a = 1.0;
    c = clamp(c, 0.0, 1.0);
    if (f <= ARGB8888) return uvec2(packUnorm4x8(c.bgra), 0);
    if (f == XBGR8888 || f == ABGR8888) return uvec2(packUnorm4x8(c), 0);
    if (f == RGB565) {
        uvec3 v = uvec3(c.rgb * vec3(31.0, 63.0, 31.0) + 0.5);
        return uvec2(v.r << 11 | v.g << 5 | v.b, 0);
    }
    uvec3 v = uvec3((f <= ARGB2101010 ? c.bgr : c.rgb) * 1023.0 + 0.5);
    return uvec2(v.x | v.y << 10 | v.z << 20 | uint(c.a * 3.0 + 0.5) << 30, 0);
}

uint64_t pixel_en(uint64_t base, uint paso, uint f, uvec2 p) {
    return base + uint64_t(p.y) * uint64_t(paso) + uint64_t(p.x * bytes_de(f));
}

vec4 leer(uint64_t base, uint paso, uint f, uvec2 p) {
    uint64_t d = pixel_en(base, paso, f, p);
    if (f == RGB565) return abrir(f, uint(U16(d).v), 0);
    return abrir(f, U32(d).v, f >= XBGR16F ? U32(d + 4).v : 0);
}

void guardar(uint64_t base, uint paso, uint f, uvec2 p, uvec2 v) {
    uint64_t d = pixel_en(base, paso, f, p);
    if (f == RGB565) {
        U16(d).v = uint16_t(v.x);
        return;
    }
    U32(d).v = v.x;
    if (f >= XBGR16F) U32(d + 4).v = v.y;
}
