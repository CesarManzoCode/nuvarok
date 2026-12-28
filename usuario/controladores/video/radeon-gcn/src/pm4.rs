//! Las órdenes PM4 (`sid.h`, `cikd.h`): cómo se arman, cómo termina una tanda
//! y qué le está permitido mandar a un programa.

use alloc::format;
use alloc::vec::Vec;

use controlador::{Causa, Fallo};

use crate::chip::Familia;

pub const NADA: u32 = 0x10;
pub const BASE_DE_TABLA: u32 = 0x11;
pub const ESTADO_LIMPIO: u32 = 0x12;
pub const CONTROL_DE_CONTEXTO: u32 = 0x28;
pub const INDICE_DE_TIPO: u32 = 0x2a;
pub const DIBUJAR_AUTOMATICO: u32 = 0x2d;
pub const DIBUJAR_INDICES: u32 = 0x27;
pub const INSTANCIAS: u32 = 0x2f;
pub const ESCRIBIR_DATOS: u32 = 0x37;
pub const CORRER_IB: u32 = 0x3f;
pub const SINCRONIZAR: u32 = 0x43;
pub const ARRANCAR_ME: u32 = 0x44;
pub const SUCESO: u32 = 0x46;
pub const FIN_DE_TUBERIA: u32 = 0x47;
pub const LIBERAR_MEMORIA: u32 = 0x49;
pub const PREAMBULO: u32 = 0x4a;
pub const ADQUIRIR_MEMORIA: u32 = 0x58;
pub const PONER_CONFIGURACION: u32 = 0x68;
pub const PONER_CONTEXTO: u32 = 0x69;
pub const PONER_SOMBREADOR: u32 = 0x76;
pub const PONER_DE_USUARIO: u32 = 0x79;

/// Donde empieza cada tramo de registros de `SET_*_REG`.
pub const BASE_DE_CONFIGURACION: u32 = 0x2000;
pub const BASE_DE_CONTEXTO: u32 = 0xa000;
pub const BASE_DE_SOMBREADOR: u32 = 0x2c00;
pub const BASE_DE_USUARIO: u32 = 0xc000;

/// `PREAMBLE_CNTL`: empieza y termina el estado limpio.
pub const PREAMBULO_EMPIEZA: u32 = 2 << 28;
pub const PREAMBULO_TERMINA: u32 = 3 << 28;

/// `CP_COHER_CNTL`: cachés de texturas, de constantes y de instrucciones.
pub const INVALIDAR: u32 = 1 << 22 | 1 << 23 | 1 << 27 | 1 << 29;
/// `CACHE_FLUSH_AND_INV_TS_EVENT` como suceso de fin de tubería.
const SUCESO_FIN: u32 = 20 | 5 << 8;
const EOP_CACHES_CI: u32 = 1 << 16 | 1 << 17;
const EOP_ESCRIBIR_L2_VI: u32 = 1 << 15;
const DATO_DE_32: u32 = 1 << 29;
/// `INDIRECT_BUFFER_VALID`, que pide el MEC.
pub const IB_VALIDO: u32 = 1 << 23;

/// Las colas de órdenes PM4.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tipo {
    Grafica,
    Computo,
}

/// La cabecera de un paquete de tipo 3 con `cuerpo` palabras detrás.
pub fn paquete(orden: u32, cuerpo: usize) -> u32 {
    3 << 30 | (cuerpo as u32).wrapping_sub(1) << 16 | orden << 8
}

/// La palabra que no hace nada.
pub fn nada(familia: Familia) -> u32 {
    if familia == Familia::Si { 0x8000_0000 } else { 0xffff_1000 }
}

pub fn poner(v: &mut Vec<u32>, orden: u32, cuerpo: &[u32]) {
    v.push(paquete(orden, cuerpo.len()));
    v.extend_from_slice(cuerpo);
}

/// El fin de una tanda en la cola gráfica (y en las de cómputo de Southern
/// Islands): vacía las cachés y escribe `numero` en `valla`.
pub fn fin_grafico(familia: Familia, v: &mut Vec<u32>, valla: u64, numero: u32) {
    let (baja, alta) = (valla as u32 & !3, (valla >> 32) as u32 & 0xffff);
    match familia {
        Familia::Si => {
            // Aquí el suceso no saca de L2 lo que escribieron los sombreadores.
            poner(v, SINCRONIZAR, &[INVALIDAR, u32::MAX, 0, 10]);
            poner(v, FIN_DE_TUBERIA, &[SUCESO_FIN, baja, alta | DATO_DE_32, numero, 0]);
        }
        Familia::Ci | Familia::Vi => {
            let mut suceso = SUCESO_FIN | EOP_CACHES_CI;
            if familia == Familia::Vi {
                suceso |= EOP_ESCRIBIR_L2_VI;
            }
            // El vaciado de cachés necesita un primer suceso de adorno.
            let antes = numero.wrapping_sub(1);
            poner(v, FIN_DE_TUBERIA, &[suceso, baja, alta | DATO_DE_32, antes, 0]);
            poner(v, FIN_DE_TUBERIA, &[suceso, baja, alta | DATO_DE_32, numero, 0]);
        }
    }
}

/// El fin de una tanda en el MEC (Sea Islands en adelante).
pub fn fin_de_computo(familia: Familia, v: &mut Vec<u32>, valla: u64, numero: u32) {
    let mut suceso = SUCESO_FIN | EOP_CACHES_CI;
    if familia == Familia::Vi {
        suceso |= EOP_ESCRIBIR_L2_VI;
    }
    poner(v, LIBERAR_MEMORIA, &[suceso, DATO_DE_32, valla as u32 & !3, (valla >> 32) as u32, numero, 0]);
}

/// Registros de vértices que un programa puede escribir fuera de su contexto:
/// tipo de primitiva, tipo de índice y cuántas instancias.
const DE_CONFIGURACION_SI: [u32; 3] = [0x2256, 0x2257, 0x225d];
const DE_USUARIO_CI: [u32; 3] = [0xc242, 0xc243, 0xc24d];

/// Revisa las órdenes de un programa. Solo se admiten paquetes de tipo 3 que
/// dibujan, despachan, esperan o escriben en memoria, y escrituras de registros
/// de contexto, de sombreadores y los tres de vértices: nada que lance otras
/// órdenes, cargue registros desde memoria ni toque lo que es de todos. A las
/// colas de cómputo no les llega nada de dibujo (es lo que admite `radeon` en
/// `si_vm_packet3_compute_check`).
pub fn revisar(familia: Familia, tipo: Tipo, palabras: &[u32]) -> Result<(), Fallo> {
    let grafica = tipo == Tipo::Grafica;
    let si = familia == Familia::Si;
    let mut i = 0usize;
    while let Some(&cabecera) = palabras.get(i) {
        let mal = move |porque: &str| {
            Fallo::nuevo(Causa::Argumento, format!("la orden {cabecera:#010x} de la palabra {i} {porque}"))
        };
        if cabecera == nada(familia) || cabecera == 0x8000_0000 {
            i += 1;
            continue;
        }
        if cabecera >> 30 != 3 || cabecera & 0xfc != 0 {
            return Err(mal("no es un paquete de tipo 3"));
        }
        let largo = (cabecera >> 16 & 0x3fff) as usize + 1;
        let Some(cuerpo) = palabras.get(i + 1..i + 1 + largo) else {
            return Err(mal("está cortada"));
        };
        let orden = cabecera >> 8 & 0xff;
        let primera = cuerpo.first().copied().unwrap_or(0);
        let en_tramo = primera & 0x0fff_0000 == 0 && (primera & 0xffff) as usize + largo - 1 <= 0x400;
        let permitida = match orden {
            // Nada, despachos y sucesos.
            0x10 | 0x15 | 0x16 | 0x46 => true,
            // Dibujos, índices y sincronía de la cola gráfica.
            0x13 | 0x24..=0x27 | 0x2a | 0x2d | 0x2f | 0x42 => grafica,
            // Control de contexto, sin pedir cargas desde memoria.
            0x28 => grafica && cuerpo.iter().all(|&p| p & 0x7fff_ffff == 0),
            0x12 => grafica && largo == 1,
            // Solo la base de los dibujos y despachos indirectos.
            0x11 => primera == 1,
            0x43 => grafica || si,
            0x47 => grafica || si,
            0x49 => !grafica && !si,
            0x58 => !si,
            // Escribir datos: solo a memoria.
            0x37 => matches!(primera >> 8 & 0xf, 1 | 2 | 5),
            // Esperar un valor: de memoria y sin escribir.
            0x3c => primera & 1 << 4 != 0 && primera & 3 << 6 == 0,
            0x76 => en_tramo,
            // Registros de contexto, que solo usa el dibujo.
            0x69 => grafica && en_tramo,
            0x68 => {
                grafica
                    && si
                    && largo == 2
                    && DE_CONFIGURACION_SI.contains(&BASE_DE_CONFIGURACION.wrapping_add(primera))
            }
            0x79 => grafica && !si && largo == 2 && DE_USUARIO_CI.contains(&BASE_DE_USUARIO.wrapping_add(primera & 0xffff)),
            _ => false,
        };
        if !permitida {
            return Err(mal("no se le admite a un programa en esta cola"));
        }
        i += 1 + largo;
    }
    Ok(())
}
