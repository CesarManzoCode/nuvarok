//! Las órdenes de los motores: cómo se pide una copia, un relleno, un vaciado
//! de cachés y la marca de fin de un trabajo en cada generación.

use alloc::vec::Vec;

use controlador::{Causa, Fallo};

use crate::chip::Plataforma;

pub const NADA: u32 = 0;
const MI_FLUSH: u32 = 0x04 << 23;
const VACIAR_INSTRUCCIONES: u32 = 1 << 1;
const SOLTAR_PUNTEROS: u32 = 1 << 5;
pub const ARBITRAJE: u32 = 0x08 << 23;
pub const FIN_DE_LOTE: u32 = 0x0a << 23;
pub const PONER_CONTEXTO: u32 = 0x18 << 23;
pub const EN_GGTT_CONTEXTO: u32 = 1 << 8;
pub const GUARDAR_EXTENDIDO: u32 = 1 << 3;
pub const CARGAR_EXTENDIDO: u32 = 1 << 2;
pub const NO_CARGAR: u32 = 1;
const GUARDAR_DWORD_GEN4: u32 = 0x20 << 23 | 2;
const USAR_GGTT: u32 = 1 << 22;
pub const CARGAR_REGISTRO: u32 = 0x22 << 23;
const GUARDAR_REGISTRO: u32 = 0x24 << 23 | 1;
const MI_FLUSH_DW: u32 = 0x26 << 23 | 1;
const DW_GUARDAR: u32 = 1 << 14;
const DW_INVALIDAR_TLB: u32 = 1 << 18;
const DW_INVALIDAR_VIDEO: u32 = 1 << 7;
const DW_EN_GGTT: u32 = 1 << 2;
const LOTE: u32 = 0x31 << 23;
const LOTE_EN_GTT_GEN4: u32 = 2 << 6;
/// Lote en el espacio propio (PPGTT), sin privilegios.
const LOTE_DE_CLIENTE: u32 = 1 << 8;
const LOTE_DE_CLIENTE_HSW: u32 = 1 << 8 | 1 << 13;

const PIPE_CONTROL: u32 = 0x3 << 29 | 0x3 << 27 | 0x2 << 24;
const PC_EN_GGTT_IVB: u32 = 1 << 24;
const PC_PARAR: u32 = 1 << 20;
const PC_INVALIDAR_TLB: u32 = 1 << 18;
const PC_ESCRIBIR: u32 = 1 << 14;
const PC_VACIAR_RENDER: u32 = 1 << 12;
const PC_INVALIDAR_INSTRUCCIONES: u32 = 1 << 11;
const PC_INVALIDAR_TEXTURAS: u32 = 1 << 10;
const PC_VACIADOS: u32 = 1 << 7;
const PC_VACIAR_DATOS: u32 = 1 << 5;
const PC_INVALIDAR_VERTICES: u32 = 1 << 4;
const PC_INVALIDAR_CONSTANTES: u32 = 1 << 3;
const PC_INVALIDAR_ESTADO: u32 = 1 << 2;
const PC_PARAR_EN_PIXELES: u32 = 1 << 1;
const PC_VACIAR_PROFUNDIDAD: u32 = 1;
const PC_EN_GGTT: u32 = 1 << 2;

const XY_COLOR: u32 = 2 << 29 | 0x50 << 22;
const XY_COPIA: u32 = 2 << 29 | 0x53 << 22;
pub const ESCRIBIR_RGB: u32 = 1 << 20;
pub const ESCRIBIR_ALFA: u32 = 2 << 20;
const PROFUNDIDAD_565: u32 = 1 << 24;
const PROFUNDIDAD_32: u32 = 3 << 24;
const ROP_COPIAR: u32 = 0xcc << 16;
const ROP_COLOR: u32 = 0xf0 << 16;
/// El paso va en un campo de 16 bits con signo.
const PASO_MAXIMO: u32 = 32_767;

/// Qué clase de motor recibe las órdenes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clase {
    Dibujo,
    Copias,
    Video,
}

/// Una superficie para el motor de copia: dirección en su espacio, paso en
/// bytes y bytes por píxel (2 o 4).
#[derive(Clone, Copy, Debug)]
pub struct Plana {
    pub direccion: u64,
    pub paso: u32,
    pub bytes: u32,
}

impl Plana {
    fn br13(&self, rop: u32) -> Result<u32, Fallo> {
        if self.paso > PASO_MAXIMO {
            return Err(Fallo::nuevo(Causa::NoSoportado, "el motor de copia no llega a pasos de más de 32767 bytes"));
        }
        let profundidad = match self.bytes {
            2 => PROFUNDIDAD_565,
            4 => PROFUNDIDAD_32,
            n => return Err(Fallo::nuevo(Causa::NoSoportado, alloc::format!("el motor de copia no mueve píxeles de {} bytes", n))),
        };
        Ok(profundidad | rop | self.paso)
    }

    /// Qué canales se escriben en 32 bits.
    fn canales(&self, canales: u32) -> u32 {
        if self.bytes == 4 { canales } else { 0 }
    }
}

fn punto(x: u32, y: u32) -> u32 {
    (y & 0xffff) << 16 | x & 0xffff
}

/// Llena (`x`, `y`)–(`x`+`ancho`, `y`+`alto`) con `color`. `gen8` usa
/// direcciones de 64 bits. `canales`: `ESCRIBIR_RGB | ESCRIBIR_ALFA`.
pub fn llenar(
    c: &mut Vec<u32>,
    gen8: bool,
    destino: &Plana,
    (x, y, ancho, alto): (u32, u32, u32, u32),
    color: u32,
    canales: u32,
) -> Result<(), Fallo> {
    let br13 = destino.br13(ROP_COLOR)?;
    let largo: u32 = if gen8 { 7 } else { 6 };
    c.push(XY_COLOR | destino.canales(canales) | (largo - 2));
    c.push(br13);
    c.push(punto(x, y));
    c.push(punto(x + ancho, y + alto));
    c.push(destino.direccion as u32);
    if gen8 {
        c.push((destino.direccion >> 32) as u32);
    }
    c.push(color);
    Ok(())
}

/// Copia un rectángulo de `ancho`×`alto`. El origen y el destino no se pueden
/// solapar.
pub fn copiar(
    c: &mut Vec<u32>,
    gen8: bool,
    destino: &Plana,
    (dx, dy): (u32, u32),
    origen: &Plana,
    (ox, oy): (u32, u32),
    (ancho, alto): (u32, u32),
    canales: u32,
) -> Result<(), Fallo> {
    let br13 = destino.br13(ROP_COPIAR)?;
    origen.br13(ROP_COPIAR)?;
    let largo: u32 = if gen8 { 10 } else { 8 };
    c.push(XY_COPIA | destino.canales(canales) | (largo - 2));
    c.push(br13);
    c.push(punto(dx, dy));
    c.push(punto(dx + ancho, dy + alto));
    c.push(destino.direccion as u32);
    if gen8 {
        c.push((destino.direccion >> 32) as u32);
    }
    c.push(punto(ox, oy));
    c.push(origen.paso);
    c.push(origen.direccion as u32);
    if gen8 {
        c.push((origen.direccion >> 32) as u32);
    }
    Ok(())
}

/// El motor de copia lee (o deja de leer) su origen como mosaico Y: el bit de
/// la orden dice «en mosaico» y este registro dice cuál (BCS_SWCTRL, con la
/// máscara de escritura en la mitad alta).
pub fn origen_en_mosaico_y(c: &mut Vec<u32>, si: bool) {
    const BCS_SWCTRL: u32 = 0x2_2200;
    const ORIGEN_Y: u32 = 1;
    c.extend_from_slice(&[CARGAR_REGISTRO | 1, BCS_SWCTRL, ORIGEN_Y << 16 | u32::from(si)]);
}

/// Lo mismo para el destino.
pub fn destino_en_mosaico_y(c: &mut Vec<u32>, si: bool) {
    const BCS_SWCTRL: u32 = 0x2_2200;
    const DESTINO_Y: u32 = 2;
    c.extend_from_slice(&[CARGAR_REGISTRO | 1, BCS_SWCTRL, DESTINO_Y << 16 | if si { DESTINO_Y } else { 0 }]);
}

/// Como `copiar`, hacia una superficie en mosaico (su paso va en bytes y la
/// orden lo lleva en palabras), desde su línea `linea`.
pub fn copiar_a_mosaico(
    c: &mut Vec<u32>,
    gen8: bool,
    destino: &Plana,
    linea: u32,
    origen: &Plana,
    tam: (u32, u32),
) -> Result<(), Fallo> {
    const DESTINO_EN_MOSAICO: u32 = 1 << 11;
    let desde = c.len();
    let en_palabras = Plana { paso: destino.paso / 4, ..*destino };
    copiar(c, gen8, &en_palabras, (0, linea), origen, (0, 0), tam, ESCRIBIR_RGB | ESCRIBIR_ALFA)?;
    if let Some(orden) = c.get_mut(desde) {
        *orden |= DESTINO_EN_MOSAICO;
    }
    Ok(())
}

/// Como `copiar`, desde una superficie en mosaico (su paso va en palabras),
/// empezando en su línea `linea`.
pub fn copiar_de_mosaico(
    c: &mut Vec<u32>,
    gen8: bool,
    destino: &Plana,
    origen: &Plana,
    linea: u32,
    tam: (u32, u32),
) -> Result<(), Fallo> {
    const ORIGEN_EN_MOSAICO: u32 = 1 << 15;
    let desde = c.len();
    let en_palabras = Plana { paso: origen.paso / 4, ..*origen };
    copiar(c, gen8, destino, (0, 0), &en_palabras, (0, linea), tam, ESCRIBIR_RGB | ESCRIBIR_ALFA)?;
    if let Some(orden) = c.get_mut(desde) {
        *orden |= ORIGEN_EN_MOSAICO;
    }
    Ok(())
}

fn pipe_control(c: &mut Vec<u32>, generacion: u8, banderas: u32, direccion: u64, valor: u32) {
    if generacion >= 8 {
        c.extend_from_slice(&[PIPE_CONTROL | 4, banderas, direccion as u32, (direccion >> 32) as u32, valor, 0]);
    } else {
        c.extend_from_slice(&[PIPE_CONTROL | 2, banderas, direccion as u32, valor]);
    }
}

/// Sandy Bridge exige dos PIPE_CONTROL previos antes de vaciar nada.
fn previo_gen6(c: &mut Vec<u32>, borrador: u64) {
    pipe_control(c, 6, PC_PARAR | PC_PARAR_EN_PIXELES, 0, 0);
    pipe_control(c, 6, PC_ESCRIBIR, borrador | u64::from(PC_EN_GGTT), 0);
}

/// Antes de un trabajo: que el motor no use nada viejo de sus cachés.
/// `borrador` es una dirección de 8 bytes de la GGTT donde se puede escribir.
/// `nuevo`: la gráfica es G45 o posterior.
pub fn invalidar(c: &mut Vec<u32>, clase: Clase, generacion: u8, nuevo: bool, borrador: u64) {
    match (clase, generacion) {
        (Clase::Dibujo, 4 | 5) => {
            // Dos PIPE_CONTROL separados por doce vaciados: sin ellos la caché
            // de órdenes puede quedarse con entradas viejas. En gen 4 y 5 las
            // banderas van en la primera palabra.
            let ilk = generacion == 5 || nuevo;
            let vaciar = MI_FLUSH | VACIAR_INSTRUCCIONES | if ilk { SOLTAR_PUNTEROS } else { 0 };
            let escribir = [PIPE_CONTROL | PC_ESCRIBIR | 2, borrador as u32 | PC_EN_GGTT, 0, 0];
            c.push(vaciar);
            c.extend_from_slice(&escribir);
            c.extend_from_slice(&[MI_FLUSH; 12]);
            c.extend_from_slice(&escribir);
            c.push(vaciar);
        }
        (Clase::Dibujo, _) => {
            if generacion == 6 {
                previo_gen6(c, borrador);
            } else if generacion == 7 {
                pipe_control(c, 7, PC_PARAR | PC_PARAR_EN_PIXELES, 0, 0);
            }
            let mut banderas = PC_PARAR
                | PC_INVALIDAR_TLB
                | PC_INVALIDAR_INSTRUCCIONES
                | PC_INVALIDAR_TEXTURAS
                | PC_INVALIDAR_VERTICES
                | PC_INVALIDAR_CONSTANTES
                | PC_INVALIDAR_ESTADO
                | PC_ESCRIBIR;
            let mut direccion = borrador;
            if generacion == 6 {
                direccion |= u64::from(PC_EN_GGTT);
            } else {
                banderas |= PC_EN_GGTT_IVB;
            }
            pipe_control(c, generacion, banderas, direccion, 0);
        }
        (_, 4 | 5) => {
            c.push(MI_FLUSH);
            c.push(NADA);
        }
        (clase, _) => {
            let video = if clase == Clase::Video { DW_INVALIDAR_VIDEO } else { 0 };
            let orden = MI_FLUSH_DW + u32::from(generacion >= 8);
            c.push(orden | DW_INVALIDAR_TLB | video | DW_GUARDAR);
            c.push(borrador as u32 | DW_EN_GGTT);
            c.push(if generacion >= 8 { (borrador >> 32) as u32 } else { 0 });
            c.push(if generacion >= 8 { 0 } else { NADA });
        }
    }
}

/// Al final de un trabajo: vacía lo que quede y escribe `valor` en `marca`
/// (GGTT, múltiplo de 8). Cuando se lee ahí, el trabajo está hecho.
pub fn marcar(c: &mut Vec<u32>, clase: Clase, generacion: u8, borrador: u64, marca: u64, valor: u32) {
    match (clase, generacion) {
        (Clase::Dibujo, 6) => {
            previo_gen6(c, borrador);
            let banderas = PC_VACIAR_RENDER | PC_VACIAR_PROFUNDIDAD | PC_VACIAR_DATOS | PC_ESCRIBIR | PC_PARAR;
            pipe_control(c, 6, banderas, marca | u64::from(PC_EN_GGTT), valor);
        }
        (Clase::Dibujo, 7 | 8) => {
            let banderas = PC_VACIAR_RENDER
                | PC_VACIAR_PROFUNDIDAD
                | PC_VACIAR_DATOS
                | PC_VACIADOS
                | PC_ESCRIBIR
                | PC_EN_GGTT_IVB
                | PC_PARAR;
            pipe_control(c, generacion, banderas, marca, valor);
        }
        (_, 4 | 5) => {
            c.extend_from_slice(&[MI_FLUSH, GUARDAR_DWORD_GEN4 | USAR_GGTT, 0, marca as u32, valor]);
        }
        _ => {
            if generacion >= 8 {
                c.extend_from_slice(&[(MI_FLUSH_DW + 1) | DW_GUARDAR, marca as u32 | DW_EN_GGTT, (marca >> 32) as u32, valor]);
            } else {
                c.extend_from_slice(&[MI_FLUSH_DW | DW_GUARDAR, marca as u32 | DW_EN_GGTT, valor, NADA]);
            }
        }
    }
}

/// Salta a un lote. Los de cliente van en su espacio y sin privilegios; los
/// del módulo, en la GGTT.
/// Lo que el dibujo de gen 7 y 8 necesita puesto con privilegios, desde el
/// anillo: el reparto de la L3 entre la URB, los datos y lo que se lee (los
/// valores con los que Mesa dibuja en cada chip) y que las direcciones de las
/// constantes empujadas sean absolutas (`INSTPM`, registro con máscara).
pub fn preparar_3d(c: &mut Vec<u32>, plataforma: Plataforma, borrador: u64) {
    const INSTPM: u32 = 0x20c0;
    let (generacion, reparto): (u8, &[(u32, u32)]) = match plataforma {
        Plataforma::IvyBridge => (7, &[(0xb010, 0x0073_0000), (0xb020, 0x0088_0038), (0xb024, 0)]),
        Plataforma::Valleyview => (7, &[(0xb010, 0x00d3_0000), (0xb020, 0x0088_0038), (0xb024, 0)]),
        Plataforma::Haswell => {
            (7, &[(0xb010, 0x0061_0000), (0xb020, 0x0088_0038), (0xb024, 0), (0xb038, 0), (0xe49c, 0x0040_0000)])
        }
        Plataforma::Broadwell | Plataforma::Cherryview => (8, &[(0x7034, 0x6000_0060)]),
        _ => return,
    };
    // Los arreglos de errores que van en el contexto (registros con máscara:
    // los bits altos dicen cuáles cambian).
    let si = |b: u32| b << 16 | b;
    let comunes = [
        // Escrituras de registros en orden y sin el modo de giro asíncrono.
        (INSTPM, si(1 << 7)),
        (0x209c, si(1 << 14)),
        // Sin apagado parcial de instrucciones ni del reloj de los hilos.
        (0xe4f0, si(1 << 8 | 1 << 5)),
        // La optimización de Z jerárquica, encendida; la de plantilla 4×4, no.
        (0x7000, 1 << 18),
        (0x7004, si(1 << 6)),
        // Reparto de los píxeles en bloques de 16×4.
        (0x7008, (1 << 9 | 1 << 7) << 16 | 1 << 9),
    ];
    let propios: &[(u32, u32)] = match plataforma {
        Plataforma::Broadwell => &[
            // La puerta de datos sin coherencia, y que su contexto lo recuerde.
            (0x7300, 0x0830_0830),
            (0xe4f4, 0x0001_0001),
            (0xe184, 0x0002_0002),
        ],
        Plataforma::Cherryview => &[(0x7300, 0x0810_0810), (0x7018, 0x8000_8000)],
        _ => &[],
    };
    let arreglos = if generacion == 8 { &comunes[..] } else { &[] };
    // La L3 solo se reparte con el motor vacío y sus datos escritos.
    let vaciar = PC_PARAR | PC_VACIAR_RENDER | PC_VACIAR_DATOS | PC_VACIAR_PROFUNDIDAD;
    pipe_control(c, generacion, vaciar | PC_EN_GGTT_IVB | PC_ESCRIBIR, borrador, 0);
    for &(registro, valor) in reparto.iter().chain(&[(INSTPM, 0x0040_0040)]).chain(arreglos).chain(propios) {
        c.extend_from_slice(&[CARGAR_REGISTRO | 1, registro, valor]);
    }
}

pub fn saltar(c: &mut Vec<u32>, generacion: u8, haswell: bool, direccion: u64, cliente: bool) {
    if generacion >= 8 {
        let espacio = if cliente { LOTE_DE_CLIENTE } else { 0 };
        c.extend_from_slice(&[LOTE | espacio | 1, direccion as u32, (direccion >> 32) as u32, NADA]);
        return;
    }
    let espacio = match (cliente, haswell, generacion) {
        (false, _, 4 | 5) => LOTE_EN_GTT_GEN4,
        (false, ..) => 0,
        (true, true, _) => LOTE_DE_CLIENTE_HSW,
        (true, false, _) => LOTE_DE_CLIENTE,
    };
    c.extend_from_slice(&[LOTE | espacio, direccion as u32]);
}

/// Guarda un registro en la GGTT.
pub fn guardar_registro(c: &mut Vec<u32>, registro: usize, destino: u64) {
    c.extend_from_slice(&[GUARDAR_REGISTRO | USAR_GGTT, registro as u32, destino as u32]);
}
