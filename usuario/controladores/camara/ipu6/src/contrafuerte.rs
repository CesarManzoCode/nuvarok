//! La parte del IPU6 que da energía a sus subsistemas, habla con el
//! coprocesador de seguridad (CSE) para autenticar el firmware y junta las
//! interrupciones («buttress»).

use alloc::format;

use controlador::pci::Registros;
use controlador::{Fallo, espera};

const GUARDIAN: usize = 0x08;
const ARBITRAJE: usize = 0x0c;
const FRECUENCIA_ENTRADA: usize = 0x34;
const FRECUENCIA_PROCESO: usize = 0x38;
const ENERGIA: usize = 0x5c;
const TEJIDO: usize = 0x68;
const FUENTE_BAJA: usize = 0x78;
const FUENTE_ALTA: usize = 0x7c;
const ORDEN_TEJIDO: usize = 0x88;
pub const ESTADO_IRQ: usize = 0x90;
const ENCENDER_IRQ: usize = 0x98;
pub const BORRAR_IRQ: usize = 0x9c;
const TIMBRE_SALIDA: usize = 0x100;
const DATO_SALIDA: usize = 0x104;
const CONTROL_SALIDA: usize = 0x108;
const TSW: usize = 0x120;
const ARRANQUE_CARGADOR: usize = 0x15c;
const SEGURIDAD: usize = 0x300;
const TIMBRE_ENTRADA: usize = 0x304;
const DATO_ENTRADA: usize = 0x308;
const CONTROL_ENTRADA: usize = 0x30c;

pub const IRQ_ENTRADA: u32 = 1;
const IRQ_HECHO: u32 = 1 << 2;
const IRQ_ESPERANDO: u32 = 1 << 4;
const IRQ_TODAS: u32 = IRQ_ENTRADA | 1 << 1 | IRQ_HECHO | IRQ_ESPERANDO;

const FASE_ENTRAR: u32 = 1;
const FASE_SALIR: u32 = 1 << 1;
const FASE_CONSULTA: u32 = 1 << 2;
const PIDE_VALIDEZ: u32 = 1 << 3;
const VALIDEZ_VISTA: u32 = 1 << 4;
const SUELTA_VALIDEZ: u32 = 1 << 5;

const MODO_SEGURO: u32 = 1 << 16;
const AUTENTICADO: u32 = 2;
const PREPARADO: u32 = 1;
const RECHAZADO: u32 = 8;
const CARGADOR_LISTO: u32 = 0xb007_10ad;

#[derive(Clone, Copy)]
pub enum Subsistema {
    Entrada,
    Proceso,
}

pub fn seguro(r: &Registros) -> bool {
    r.leer32(SEGURIDAD) & MODO_SEGURO != 0
}

pub fn autenticado(r: &Registros) -> bool {
    r.leer32(SEGURIDAD) & 0x1f == AUTENTICADO
}

/// Referencia del reloj en unidades de 100 kHz.
pub fn referencia(r: &Registros) -> u32 {
    match r.leer32(ARBITRAJE) >> 8 & 3 {
        0 => 240,
        2 => 384,
        _ => 192,
    }
}

/// Los dos canales virtuales reintentan el arbitraje en vez de detenerse.
pub fn arbitraje(r: &Registros) {
    r.cambiar32(ARBITRAJE, 3, 0);
}

pub fn interrupciones(r: &Registros, guardian: u32) {
    r.escribir32(BORRAR_IRQ, IRQ_TODAS);
    r.escribir32(ENCENDER_IRQ, IRQ_TODAS);
    r.escribir32(GUARDIAN, guardian);
}

pub fn guardian(r: &Registros) -> u32 {
    r.leer32(GUARDIAN)
}

/// Deja que interrumpa solo el subsistema de entrada, o nada.
pub fn avisar_entrada(r: &Registros, si: bool) {
    r.escribir32(BORRAR_IRQ, IRQ_TODAS);
    r.escribir32(ENCENDER_IRQ, if si { IRQ_ENTRADA } else { 0 });
}

pub fn ausente(r: &Registros) -> bool {
    r.ausente(ENERGIA)
}

pub fn energia(r: &Registros, cual: Subsistema, encender: bool) -> Result<(), Fallo> {
    // Proporción del reloj y piso de calidad de cada subsistema.
    let (registro, desde, proporcion, piso) = match cual {
        Subsistema::Entrada => (FRECUENCIA_ENTRADA, 3, 0x08, 0x10),
        Subsistema::Proceso => (FRECUENCIA_PROCESO, 6, 0x0d, 0x08),
    };
    let (orden, quiero) = if encender { (1u32 << 31 | 0xf << 16 | piso << 8 | proporcion, 3) } else { (0, 0) };
    r.escribir32(registro, orden);
    if !espera::hasta(200_000, || r.leer32(ENERGIA) >> desde & 3 == quiero) {
        return Err(Fallo::plazo(&format!(
            "{} el subsistema de {} del IPU6 (estado {:#x})",
            if encender { "encender" } else { "apagar" },
            match cual {
                Subsistema::Entrada => "entrada",
                Subsistema::Proceso => "proceso",
            },
            r.leer32(ENERGIA)
        )));
    }
    Ok(())
}

/// Pone de acuerdo los dos extremos del canal con el CSE tras un arranque.
pub fn reiniciar_canal(r: &Registros) -> Result<(), Fallo> {
    let entrada = r.leer32(CONTROL_ENTRADA);
    r.escribir32(CONTROL_ENTRADA, entrada);
    r.escribir32(CONTROL_SALIDA, FASE_ENTRAR);
    for _ in 0..2000 {
        espera::pausa_us(400);
        let v = r.leer32(CONTROL_ENTRADA);
        match v & !FASE_CONSULTA {
            x if x == FASE_ENTRAR | FASE_SALIR => {
                r.escribir32(CONTROL_ENTRADA, FASE_ENTRAR | FASE_SALIR);
                r.escribir32(CONTROL_SALIDA, FASE_CONSULTA);
            }
            FASE_ENTRAR => {
                r.escribir32(CONTROL_ENTRADA, FASE_ENTRAR | FASE_CONSULTA);
                r.escribir32(CONTROL_SALIDA, FASE_ENTRAR);
            }
            FASE_SALIR => {
                r.escribir32(CONTROL_ENTRADA, FASE_SALIR);
                r.escribir32(TIMBRE_ENTRADA, 0);
                r.escribir32(CONTROL_ENTRADA, SUELTA_VALIDEZ | VALIDEZ_VISTA | PIDE_VALIDEZ | FASE_CONSULTA);
                r.escribir32(CONTROL_SALIDA, FASE_SALIR);
                espera::pausa_us(200);
                if r.leer32(CONTROL_ENTRADA) & FASE_CONSULTA == 0 {
                    return Ok(());
                }
            }
            0 if v == FASE_CONSULTA => {
                r.escribir32(CONTROL_ENTRADA, FASE_CONSULTA);
                r.escribir32(CONTROL_SALIDA, FASE_ENTRAR);
            }
            _ => {}
        }
    }
    Err(Fallo::plazo("el canal del IPU6 con el coprocesador de seguridad"))
}

/// Manda una orden al CSE y espera la respuesta que la confirma.
fn pedir(r: &Registros, orden: u32, respuesta: u32) -> Result<(), Fallo> {
    r.escribir32(CONTROL_SALIDA, PIDE_VALIDEZ);
    let ida = (|| -> Result<(), Fallo> {
        espera::exigir("que el coprocesador de seguridad atienda", 1_000_000, || r.leer32(CONTROL_ENTRADA) & VALIDEZ_VISTA != 0)?;
        r.escribir32(BORRAR_IRQ, IRQ_HECHO | IRQ_ESPERANDO);
        r.escribir32(DATO_SALIDA, orden);
        r.escribir32(TIMBRE_SALIDA, 1 << 31 | 1);
        espera::exigir("que el coprocesador de seguridad reciba la orden", 1_000_000, || r.leer32(ESTADO_IRQ) & IRQ_HECHO != 0)?;
        espera::exigir("la respuesta del coprocesador de seguridad", 1_000_000, || r.leer32(ESTADO_IRQ) & IRQ_ESPERANDO != 0)?;
        let v = r.leer32(DATO_ENTRADA);
        r.escribir32(TIMBRE_ENTRADA, 0);
        r.escribir32(BORRAR_IRQ, IRQ_HECHO | IRQ_ESPERANDO);
        if v & 0xffff == 0xf20 {
            return Err(Fallo::protocolo(format!("el coprocesador de seguridad rechazó la orden {orden}")));
        }
        if v != respuesta {
            return Err(Fallo::protocolo(format!("el coprocesador de seguridad contestó {v:#x} a la orden {orden}")));
        }
        Ok(())
    })();
    r.escribir32(CONTROL_SALIDA, SUELTA_VALIDEZ);
    ida
}

fn esperar_seguridad(r: &Registros, plazo_us: u64, quiero: u32) -> Result<(), Fallo> {
    espera::exigir("la verificación del firmware del IPU6", plazo_us, || {
        let v = r.leer32(SEGURIDAD) & 0x1f;
        v == quiero || v == RECHAZADO
    })?;
    if r.leer32(SEGURIDAD) & 0x1f == RECHAZADO {
        return Err(Fallo::protocolo("el coprocesador de seguridad no aceptó la firma del firmware del IPU6"));
    }
    Ok(())
}

/// Pide al CSE que cargue y verifique el firmware cuyo directorio el IPU ve en
/// `directorio`. El subsistema de proceso tiene que estar encendido.
pub fn autenticar(r: &Registros, directorio: u32) -> Result<(), Fallo> {
    r.escribir32(FUENTE_BAJA, directorio);
    r.escribir32(FUENTE_ALTA, 0);
    // Órdenes: 1 cargar (confirma con el bit 0) y 2 autenticar y correr (bit 1).
    pedir(r, 1, 1)?;
    esperar_seguridad(r, 5_000_000, PREPARADO)?;
    espera::exigir("el cargador del firmware del IPU6", 5_000_000, || r.leer32(ARRANQUE_CARGADOR) == CARGADOR_LISTO)?;
    pedir(r, 2, 2)?;
    esperar_seguridad(r, 10_000_000, AUTENTICADO)
}

/// Sincroniza el contador de tiempo del IPU6 con el del sistema.
pub fn sincronizar_reloj(r: &Registros) -> Result<(), Fallo> {
    for _ in 0..10 {
        r.escribir32(ORDEN_TEJIDO, 1);
        let listo = || r.leer32(ENERGIA) >> 11 & 3;
        if listo() == 3 {
            return Err(Fallo::protocolo("el IPU6 da error al sincronizar su reloj"));
        }
        if espera::hasta(5_000, || listo() == 2) {
            return Ok(());
        }
        r.cambiar32(TSW, 0, 1 << 8);
        r.cambiar32(TSW, 1 << 8, 0);
    }
    Err(Fallo::plazo("la sincronización del reloj del IPU6"))
}

/// Tolerancia de latencia del enlace: corta mientras se captura, para que el
/// procesador no se duerma tan hondo que se pierdan cuadros.
pub fn latencia(r: &Registros, capturando: bool) {
    let (valor, escala) = if capturando { (20u32, 2u32) } else { (1023, 5) };
    let campos = valor | escala << 10 | valor << 16 | 2 << 26;
    let quedan = r.leer32(TEJIDO) & (7 << 13 | 7 << 29);
    r.escribir32(TEJIDO, quedan | campos);
}
