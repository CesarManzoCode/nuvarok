//! El cuadro AV1 de VCN 4 y 5: ajustes propios de la norma, la cabecera como
//! la completa el firmware (bits que copia y campos que pone él) y la tabla de
//! probabilidades de partida. Cuadros clave y entre cuadros con la anterior de
//! referencia, un solo mosaico, sin heredar probabilidades. En VCN 5 los
//! mosaicos y la cuantización de la cabecera se escriben aquí, el mosaico va
//! además en su paquete y la referencia se dice aparte.

use video_flujo::escritura::BITS_DE_ORDEN_AV1;

use super::*;

const VARIOS: u32 = 0x0030_0001;
const CABECERA: u32 = 0x0030_0002;
const PROBABILIDADES: u32 = 0x19;
// Los propios de VCN 5.
const MOSAICOS5: u32 = 0x0030_0002;
const CABECERA5: u32 = 0x0030_0003;
const REFERENCIAS5: u32 = 0x0030_0004;
/// En VCN 5 este número pide escribir el índice de cuantización de base.
const INDICE_DE_CUANTIZACION5: u32 = 0xa;
/// Sin reparto propio del cuadro en el que actualizar probabilidades.
const MOSAICO_POR_OMISION: u32 = 2;

// Instrucciones de la cabecera.
const FIN: u32 = 0;
const COPIAR: u32 = 1;
const ABRIR_OBU: u32 = 2;
const LARGO_DE_OBU: u32 = 3;
const CERRAR_OBU: u32 = 4;
const PRECISION_DE_VECTORES: u32 = 5;
const FILTRO_DELTA: u32 = 6;
const FILTRO_DE_INTERPOLACION: u32 = 7;
const FILTRO_DE_BUCLE: u32 = 8;
const MOSAICOS: u32 = 9;
const CUANTIZACION: u32 = 0xa;
const DELTA_DE_CUANTIZACION: u32 = 0xb;
const CDEF: u32 = 0xc;
const MODO_DE_TRANSFORMADA: u32 = 0xd;
const GRUPO_DE_MOSAICOS: u32 = 0xe;
/// El OBU que se abre lleva la cabecera y los mosaicos.
const DE_CUADRO: u32 = 1;
/// Cabecera de OBU de cuadro, con su largo.
const OBU_DE_CUADRO: u32 = 0x32;
/// Vectores sin la precisión de un octavo de muestra.
const SIN_PRECISION_ALTA: u32 = 0x10;
/// «No hereda de ningún cuadro».
const SIN_HERENCIA: u32 = 7;

struct Instrucciones {
    p: Vec<u32>,
    tramo: Escritor,
}

impl Instrucciones {
    fn copiar(&mut self) {
        let tramo = core::mem::take(&mut self.tramo);
        let bits = tramo.largo() as u32;
        if bits == 0 {
            return;
        }
        self.p.extend([bits.div_ceil(32) * 4 + 12, COPIAR, bits]);
        for t in tramo.bytes().chunks(4) {
            let mut p = [0u8; 4];
            p[..t.len()].copy_from_slice(t);
            self.p.push(u32::from_be_bytes(p));
        }
    }

    fn firmware(&mut self, instruccion: u32) {
        self.copiar();
        self.p.extend([8, instruccion]);
    }

    fn terminar(mut self) -> Vec<u32> {
        self.firmware(FIN);
        self.p
    }
}

/// La cabecera del cuadro, de su OBU al de los mosaicos.
fn cabecera(a: &Ajustes, c: &Cuadro) -> Vec<u32> {
    let v5 = a.desde(Generacion::V5);
    let mut i = Instrucciones { p: Vec::new(), tramo: Escritor::nuevo() };
    i.p.extend([12, ABRIR_OBU, DE_CUADRO]);
    i.tramo.bits(8, OBU_DE_CUADRO);
    i.firmware(LARGO_DE_OBU);
    let entre = !c.clave;
    // No repite un cuadro ya decodificado; clave (0) o entre cuadros (1), que
    // se muestra.
    i.tramo.bit(0);
    i.tramo.bits(2, u32::from(entre));
    i.tramo.bit(1);
    if entre {
        // Sin modo resistente a errores.
        i.tramo.bit(0);
    }
    // Actualiza las probabilidades y no cambia las medidas.
    i.tramo.bits(2, 0);
    i.tramo.bits(BITS_DE_ORDEN_AV1, c.cuenta);
    if entre {
        i.tramo.bits(3, SIN_HERENCIA);
        // Solo se reemplaza la referencia 0.
        i.tramo.bits(8, 1);
        // Referencias una por una, las siete la 0.
        i.tramo.bit(0);
        for _ in 0..7 {
            i.tramo.bits(3, 0);
        }
    }
    let recortado = a.ancho_codificado != a.ancho || a.alto_codificado != a.alto;
    i.tramo.si(recortado);
    if recortado {
        i.tramo.bits(16, a.ancho.saturating_sub(1));
        i.tramo.bits(16, a.alto.saturating_sub(1));
    }
    if entre {
        i.firmware(PRECISION_DE_VECTORES);
        i.firmware(FILTRO_DE_INTERPOLACION);
        // El modo de movimiento no cambia por bloque.
        i.tramo.bit(0);
    }
    // Sin adaptar las probabilidades al final del cuadro.
    i.tramo.bit(1);
    if v5 {
        // Mosaicos repartidos por igual, sin partir en columnas ni en filas
        // (cada cero solo está si el cuadro da para partirlo).
        i.tramo.bit(1);
        for medida in [a.ancho_codificado, a.alto_codificado] {
            if medida > 64 {
                i.tramo.bit(0);
            }
        }
        i.firmware(INDICE_DE_CUANTIZACION5);
        // Sin diferencias de cuantización ni matrices.
        i.tramo.bits(4, 0);
    } else {
        i.firmware(MOSAICOS);
        i.firmware(CUANTIZACION);
    }
    // Sin segmentación.
    i.tramo.bit(0);
    i.firmware(DELTA_DE_CUANTIZACION);
    i.firmware(FILTRO_DELTA);
    i.firmware(FILTRO_DE_BUCLE);
    i.firmware(CDEF);
    i.firmware(MODO_DE_TRANSFORMADA);
    if entre {
        // Una sola referencia por bloque.
        i.tramo.bit(0);
    }
    // Con todas las transformadas.
    i.tramo.bit(0);
    if entre {
        // Ninguna referencia con movimiento global.
        i.tramo.bits(7, 0);
    }
    i.firmware(GRUPO_DE_MOSAICOS);
    i.firmware(CERRAR_OBU);
    i.terminar()
}

pub(super) fn codificar(a: &Ajustes, m: &Memoria, c: &Cuadro, numero: u32) -> Vec<u32> {
    let ahora = c.cuenta % RECONSTRUIDAS;
    let antes = if c.clave { NINGUNO } else { (c.cuenta + RECONSTRUIDAS - 1) % RECONSTRUIDAS };
    let tipo = if c.clave { TIPO_I } else { TIPO_P };
    let mut o = Ordenes::nuevas(a, m, numero, true);
    o.paquete(CAPA, &[0]);
    o.paquete(CALIDAD, &[0, 0, 0, 0, 0]);
    let v5 = a.desde(Generacion::V5);
    let ([la, lb], [ca, cb]) = (direccion(c.luz), direccion(c.color));
    let [alta, baja] = direccion(m.probabilidades);
    if v5 {
        // Sin paleta; CDEF con sus fuerzas de siempre (ocho por plano y por
        // clase, en cero), probabilidades fijas al final, sin saltar bloques
        // ni diferencias de cuantización.
        let mut v = [0u32; 5 + 32 + 11];
        v[1] = SIN_PRECISION_ALTA;
        v[2] = 1;
        v[5 + 32 + 2] = 1;
        o.paquete(VARIOS, &v);
        // Un mosaico del cuadro entero.
        let mut v = [0u32; 2 + 2 + 16 + 1 + 64 + 3];
        v[0] = 1;
        v[1] = 1;
        v[2] = a.ancho_codificado.div_ceil(64);
        v[4] = a.alto_codificado.div_ceil(64);
        v[20] = 1;
        v[85] = MOSAICO_POR_OMISION;
        v[87] = 3;
        o.paquete(MOSAICOS5, &v);
        o.paquete(CABECERA5, &cabecera(a, c));
        o.paquete(0xf, &[tipo, m.largo_salida, la, lb, ca, cb, c.paso, c.paso, 0, ahora]);
        // Los siete nombres apuntan a la anterior; en un entre cuadros se usa
        // el primero. Con el orden de este cuadro.
        let anterior = if c.clave { 0 } else { antes };
        let mut v = [anterior; 7 + 3];
        v[7] = if c.clave { NINGUNO } else { 0 };
        v[8] = NINGUNO;
        v[9] = c.cuenta % (1 << BITS_DE_ORDEN_AV1);
        o.paquete(REFERENCIAS5, &v);
        o.paquete(PROBABILIDADES, &[1, alta, baja]);
        contexto5(&mut o, a, m);
    } else {
        // Sin paleta, CDEF, probabilidades fijas al final y un mosaico.
        o.paquete(VARIOS, &[0, SIN_PRECISION_ALTA, 1, 0, 1, 1, 0, 0, NINGUNO, NINGUNO]);
        o.paquete(CABECERA, &cabecera(a, c));
        o.paquete(0xf, &[tipo, m.largo_salida, la, lb, ca, cb, c.paso, c.paso, 0, antes, ahora]);
        // Con las probabilidades de partida; la dirección va al revés.
        o.paquete(PROBABILIDADES, &[1, baja, alta]);
        contexto(&mut o, a, m);
    }
    let [sa, sb] = direccion(m.salida);
    o.paquete(0x12, &[0, sa, sb, m.largo_salida, 0]);
    let [ra, rb] = direccion(m.respuesta);
    o.paquete(0x15, &[0, ra, rb, 16, 40]);
    if v5 {
        let [na, nb] = direccion(m.referencias + a.imagenes());
        o.paquete(DATOS_POR_IMAGEN, &[na, nb, 0]);
    }
    o.paquete(0x10, &[0, 0, 0]);
    o.paquete(0x14, &[0, 0, 0, 0]);
    let profundidad = u32::from(a.diez);
    o.paquete(0xc, &[0, 0, 1, 0, 0, profundidad, profundidad]);
    if v5 {
        o.paquete(0xd, &[0, 1, 0, 0, profundidad]);
    } else {
        o.paquete(0xd, &[0, 1, 0, profundidad]);
    }
    o.orden(MODO_RAPIDO);
    o.orden(CODIFICAR);
    o.cerrar()
}
