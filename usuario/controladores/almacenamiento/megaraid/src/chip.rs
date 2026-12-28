//! Los registros de las MegaRAID, los estados de su firmware, cómo se lo lleva
//! a LISTO y cómo se le entrega una trama.

use alloc::format;

use controlador::pci::Registros;
use controlador::{Fallo, espera};

const TIMBRE: usize = 0x00;
const SECUENCIA: usize = 0x04;
const DIAGNOSTICO: usize = 0x08;
const TIMBRE_MFI: usize = 0x20;
const AVISO_ESTADO: usize = 0x30;
const AVISO_MASCARA: usize = 0x34;
const COLA_MFI: usize = 0x40;
const PUESTAS: usize = 0x6c;
const AVISO_LIMPIAR: usize = 0xa0;
/// El registro donde el firmware dice su estado.
const ESTADO: usize = 0xb0;
pub const DATOS_2: usize = 0xb4;
/// En las Ventura, bits 16 a 24: cuánto mide el mapa de RAID, en 64 KiB.
pub const DATOS_3: usize = 0xb8;
const COLA_BAJA: usize = 0xc0;
const COLA_ALTA: usize = 0xc4;
const PUESTAS_COMBINADAS: usize = 0x30c;

const MASCARA_ESTADO: u32 = 0xf000_0000;
const INDEFINIDO: u32 = 0x0000_0000;
const ARRANCANDO_PLACA: u32 = 0x1000_0000;
const ARRANCANDO: u32 = 0x4000_0000;
const ESPERA_SALUDO: u32 = 0x6000_0000;
const ARRANCANDO_2: u32 = 0x7000_0000;
const BUSCANDO_DISCOS: u32 = 0x8000_0000;
const MENSAJE_DE_ARRANQUE: u32 = 0x9000_0000;
const VACIANDO_CACHE: u32 = 0xa000_0000;
pub const LISTO: u32 = 0xb000_0000;
pub const OPERANDO: u32 = 0xc000_0000;
pub const FALLA: u32 = 0xf000_0000;
/// En falla: el firmware admite que se reinicie el chip.
const REINICIABLE: u32 = 0x0000_0002;

const ORDEN_LISTO: u32 = 0x02;
const ORDEN_SALUDO: u32 = 0x08;
const ORDEN_CONECTADO: u32 = 0x10;
/// Listo, modo MFI y abortar lo pendiente.
const ORDEN_REINICIO: u32 = 0x07;

/// Generaciones: cambian el registro de avisos y la forma de entregar.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Modelo {
    Sas1078 = 1,
    Gen2 = 2,
    Skinny = 3,
    Thunderbolt = 4,
    Invader = 5,
    Ventura = 6,
}

impl Modelo {
    pub fn de(dato: u64) -> Option<Modelo> {
        [Modelo::Sas1078, Modelo::Gen2, Modelo::Skinny, Modelo::Thunderbolt, Modelo::Invader, Modelo::Ventura]
            .into_iter()
            .find(|&m| m as u64 == dato)
    }

    pub fn fusion(self) -> bool {
        matches!(self, Modelo::Thunderbolt | Modelo::Invader | Modelo::Ventura)
    }

    /// El BAR de los registros.
    pub fn bar(self) -> u32 {
        if matches!(self, Modelo::Sas1078 | Modelo::Ventura) { 0 } else { 1 }
    }

    fn timbre(self) -> usize {
        if matches!(self, Modelo::Sas1078 | Modelo::Gen2) { TIMBRE_MFI } else { TIMBRE }
    }
}

pub fn estado(r: &Registros) -> Result<u32, Fallo> {
    let v = r.leer32(ESTADO);
    if v == u32::MAX { Err(Fallo::ausente("el registro de estado del firmware")) } else { Ok(v) }
}

pub fn operando(palabra: u32) -> bool {
    palabra & MASCARA_ESTADO == OPERANDO
}

/// Lleva el firmware a LISTO desde donde esté, salvo desde una falla.
pub fn a_listo(r: &Registros, m: Modelo) -> Result<u32, Fallo> {
    // Cota: cada vuelta exige que la palabra haya cambiado.
    for _ in 0..1000 {
        let palabra = estado(r)?;
        match palabra & MASCARA_ESTADO {
            LISTO => return Ok(palabra),
            FALLA => return Err(Fallo::protocolo(format!("el firmware de la controladora está en falla ({:#010x})", palabra))),
            ESPERA_SALUDO => r.escribir32(m.timbre(), ORDEN_SALUDO | ORDEN_CONECTADO),
            MENSAJE_DE_ARRANQUE => r.escribir32(m.timbre(), ORDEN_CONECTADO),
            OPERANDO => {
                avisos(r, m, false);
                r.escribir32(m.timbre(), if m.fusion() || m == Modelo::Skinny { ORDEN_REINICIO } else { ORDEN_LISTO });
                if m.fusion() {
                    // El chip baja el bit 0 cuando lo tomó.
                    espera::hasta(180_000_000, || r.leer32(TIMBRE) & 1 == 0);
                }
            }
            INDEFINIDO | ARRANCANDO_PLACA | ARRANCANDO | ARRANCANDO_2 | BUSCANDO_DISCOS | VACIANDO_CACHE => {}
            otro => return Err(Fallo::protocolo(format!("estado del firmware desconocido: {:#010x}", otro))),
        }
        if !espera::hasta(180_000_000, || r.leer32(ESTADO) != palabra) {
            return Err(Fallo::plazo(&format!("que el firmware avance del estado {:#010x}", palabra)));
        }
    }
    Err(Fallo::protocolo("el firmware no llega a quedar listo"))
}

/// Reinicio del chip de las Fusion (cuando el firmware está en falla).
pub fn reiniciar_chip(r: &Registros, m: Modelo) -> Result<(), Fallo> {
    let palabra = estado(r)?;
    if !m.fusion() {
        return Err(Fallo::no_soportado("reiniciar el chip de una controladora MFI en falla"));
    }
    if palabra & REINICIABLE == 0 {
        return Err(Fallo::protocolo(format!("el firmware en falla no admite reinicio ({:#010x})", palabra)));
    }
    let mut abierto = false;
    for _ in 0..3 {
        for clave in [0x0, 0xf, 0x4, 0xb, 0x2, 0x7, 0xd] {
            r.escribir32(SECUENCIA, clave);
        }
        if espera::hasta(10_000_000, || r.leer32(DIAGNOSTICO) & 0x80 != 0) {
            abierto = true;
            break;
        }
    }
    if !abierto {
        return Err(Fallo::protocolo("el registro de diagnóstico no se abre"));
    }
    let diag = r.leer32(DIAGNOSTICO);
    r.escribir32(DIAGNOSTICO, diag | 0x04);
    espera::pausa_ms(3000);
    espera::exigir("que el reinicio del chip termine", 100_000_000, || r.leer32(DIAGNOSTICO) & 0x04 == 0)?;
    espera::exigir("que el firmware arranque", 100_000_000, || r.leer32(ESTADO) & MASCARA_ESTADO > ARRANCANDO)
}

/// Deja pasar (o no) la interrupción de respuestas.
pub fn avisos(r: &Registros, m: Modelo, encendidos: bool) {
    if !encendidos {
        r.escribir32(AVISO_MASCARA, u32::MAX);
        r.asentar(AVISO_MASCARA);
        return;
    }
    let mascara = match m {
        Modelo::Sas1078 => 0x8000_0004,
        Modelo::Gen2 => 0x0000_0005,
        Modelo::Skinny => 0x0000_0001,
        _ => 0x0000_0009,
    };
    if matches!(m, Modelo::Sas1078 | Modelo::Gen2) {
        r.escribir32(AVISO_LIMPIAR, u32::MAX);
    } else if m.fusion() {
        r.escribir32(AVISO_ESTADO, u32::MAX);
        r.asentar(AVISO_ESTADO);
    }
    r.escribir32(AVISO_MASCARA, !mascara);
    r.asentar(AVISO_MASCARA);
}

/// Da por atendida la interrupción de una MFI (las Fusion la dan al escribir
/// el índice de respuestas).
pub fn atendido(r: &Registros, m: Modelo) {
    let v = r.leer32(AVISO_ESTADO);
    match m {
        Modelo::Sas1078 if v & 0x8000_0000 != 0 => r.escribir32(AVISO_LIMPIAR, v),
        Modelo::Gen2 if v & 1 != 0 => r.escribir32(AVISO_LIMPIAR, v),
        Modelo::Skinny if v & 1 != 0 => r.escribir32(AVISO_ESTADO, v),
        _ => {}
    }
}

/// Entrega una trama MFI (por debajo de 4 GiB, alineada a 64) de `de_mas`
/// tramas además de la primera.
pub fn entregar_mfi(r: &Registros, m: Modelo, bus: u32, de_mas: u32) {
    let v = bus | de_mas.min(7) << 1 | 1;
    if m == Modelo::Skinny {
        r.escribir32(COLA_BAJA, v);
        r.escribir32(COLA_ALTA, 0);
    } else {
        r.escribir32(COLA_MFI, v);
    }
}

/// Entrega un descriptor de petición de las Fusion.
pub fn entregar_fusion(r: &Registros, bajo: u32, alto: u32) {
    r.escribir32(COLA_BAJA, bajo);
    r.escribir32(COLA_ALTA, alto);
}

pub fn puestas(r: &Registros, combinadas: bool, indice: u32) {
    r.escribir32(if combinadas { PUESTAS_COMBINADAS } else { PUESTAS }, indice);
}
