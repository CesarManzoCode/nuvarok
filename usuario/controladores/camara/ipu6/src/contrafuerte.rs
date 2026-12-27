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

/// Dónde están, en cada generación, los registros que se usan para hablar con
/// el coprocesador de seguridad y para poner en hora el reloj.
pub struct Canal {
    pub control_entrada: usize,
    pub control_salida: usize,
    pub timbre_entrada: usize,
    pub timbre_salida: usize,
    pub dato_entrada: usize,
    pub dato_salida: usize,
    pub estado_irq: usize,
    pub borrar_irq: usize,
    pub irq_hecho: u32,
    pub irq_esperando: u32,
    pub seguridad: usize,
    pub cargador: usize,
    pub orden_tejido: usize,
    pub energia: usize,
    pub tsw: usize,
}

pub const SEIS: Canal = Canal {
    control_entrada: CONTROL_ENTRADA,
    control_salida: CONTROL_SALIDA,
    timbre_entrada: TIMBRE_ENTRADA,
    timbre_salida: TIMBRE_SALIDA,
    dato_entrada: DATO_ENTRADA,
    dato_salida: DATO_SALIDA,
    estado_irq: ESTADO_IRQ,
    borrar_irq: BORRAR_IRQ,
    irq_hecho: IRQ_HECHO,
    irq_esperando: IRQ_ESPERANDO,
    seguridad: SEGURIDAD,
    cargador: ARRANQUE_CARGADOR,
    orden_tejido: ORDEN_TEJIDO,
    energia: ENERGIA,
    tsw: TSW,
};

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

pub fn seguro(r: &Registros, k: &Canal) -> bool {
    r.leer32(k.seguridad) & MODO_SEGURO != 0
}

pub fn autenticado(r: &Registros, k: &Canal) -> bool {
    r.leer32(k.seguridad) & 0x1f == AUTENTICADO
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
pub fn reiniciar_canal(r: &Registros, k: &Canal) -> Result<(), Fallo> {
    let entrada = r.leer32(k.control_entrada);
    r.escribir32(k.control_entrada, entrada);
    r.escribir32(k.control_salida, FASE_ENTRAR);
    for _ in 0..2000 {
        espera::pausa_us(400);
        let v = r.leer32(k.control_entrada);
        match v & !FASE_CONSULTA {
            x if x == FASE_ENTRAR | FASE_SALIR => {
                r.escribir32(k.control_entrada, FASE_ENTRAR | FASE_SALIR);
                r.escribir32(k.control_salida, FASE_CONSULTA);
            }
            FASE_ENTRAR => {
                r.escribir32(k.control_entrada, FASE_ENTRAR | FASE_CONSULTA);
                r.escribir32(k.control_salida, FASE_ENTRAR);
            }
            FASE_SALIR => {
                r.escribir32(k.control_entrada, FASE_SALIR);
                r.escribir32(k.timbre_entrada, 0);
                r.escribir32(k.control_entrada, SUELTA_VALIDEZ | VALIDEZ_VISTA | PIDE_VALIDEZ | FASE_CONSULTA);
                r.escribir32(k.control_salida, FASE_SALIR);
                espera::pausa_us(200);
                if r.leer32(k.control_entrada) & FASE_CONSULTA == 0 {
                    return Ok(());
                }
            }
            0 if v == FASE_CONSULTA => {
                r.escribir32(k.control_entrada, FASE_CONSULTA);
                r.escribir32(k.control_salida, FASE_ENTRAR);
            }
            _ => {}
        }
    }
    Err(Fallo::plazo("el canal del IPU6 con el coprocesador de seguridad"))
}

/// Manda una orden al CSE y espera la respuesta que la confirma.
fn pedir(r: &Registros, k: &Canal, orden: u32, respuesta: u32) -> Result<(), Fallo> {
    r.escribir32(k.control_salida, PIDE_VALIDEZ);
    let ida = (|| -> Result<(), Fallo> {
        espera::exigir("que el coprocesador de seguridad atienda", 1_000_000, || r.leer32(k.control_entrada) & VALIDEZ_VISTA != 0)?;
        r.escribir32(k.borrar_irq, k.irq_hecho | k.irq_esperando);
        r.escribir32(k.dato_salida, orden);
        r.escribir32(k.timbre_salida, 1 << 31 | 1);
        espera::exigir("que el coprocesador de seguridad reciba la orden", 1_000_000, || r.leer32(k.estado_irq) & k.irq_hecho != 0)?;
        espera::exigir("la respuesta del coprocesador de seguridad", 1_000_000, || r.leer32(k.estado_irq) & k.irq_esperando != 0)?;
        let v = r.leer32(k.dato_entrada);
        r.escribir32(k.timbre_entrada, 0);
        r.escribir32(k.borrar_irq, k.irq_hecho | k.irq_esperando);
        if v & 0xffff == 0xf20 {
            return Err(Fallo::protocolo(format!("el coprocesador de seguridad rechazó la orden {orden}")));
        }
        if v != respuesta {
            return Err(Fallo::protocolo(format!("el coprocesador de seguridad contestó {v:#x} a la orden {orden}")));
        }
        Ok(())
    })();
    r.escribir32(k.control_salida, SUELTA_VALIDEZ);
    ida
}

fn esperar_seguridad(r: &Registros, k: &Canal, plazo_us: u64, quiero: u32) -> Result<(), Fallo> {
    espera::exigir("la verificación del firmware del IPU6", plazo_us, || {
        let v = r.leer32(k.seguridad) & 0x1f;
        v == quiero || v == RECHAZADO
    })?;
    if r.leer32(k.seguridad) & 0x1f == RECHAZADO {
        return Err(Fallo::protocolo("el coprocesador de seguridad no aceptó la firma del firmware del IPU6"));
    }
    Ok(())
}

/// Pide al CSE que cargue y verifique el firmware cuyo directorio el IPU ve en
/// `directorio`. El subsistema de proceso tiene que estar encendido.
pub fn autenticar(r: &Registros, directorio: u32) -> Result<(), Fallo> {
    r.escribir32(FUENTE_BAJA, directorio);
    r.escribir32(FUENTE_ALTA, 0);
    cargar_y_correr(r, &SEIS)
}

/// Con la fuente del firmware ya puesta, lo hace verificar y arrancar.
pub fn cargar_y_correr(r: &Registros, k: &Canal) -> Result<(), Fallo> {
    // Órdenes: 1 cargar (confirma con el bit 0) y 2 autenticar y correr (bit 1).
    pedir(r, k, 1, 1)?;
    esperar_seguridad(r, k, 5_000_000, PREPARADO)?;
    espera::exigir("el cargador del firmware del IPU6", 5_000_000, || r.leer32(k.cargador) == CARGADOR_LISTO)?;
    pedir(r, k, 2, 2)?;
    esperar_seguridad(r, k, 10_000_000, AUTENTICADO)
}

/// Sincroniza el contador de tiempo del IPU6 con el del sistema.
pub fn sincronizar_reloj(r: &Registros, k: &Canal) -> Result<(), Fallo> {
    for _ in 0..10 {
        r.escribir32(k.orden_tejido, 1);
        let listo = || r.leer32(k.energia) >> 11 & 3;
        if listo() == 3 {
            return Err(Fallo::protocolo("el IPU6 da error al sincronizar su reloj"));
        }
        if espera::hasta(5_000, || listo() == 2) {
            return Ok(());
        }
        r.cambiar32(k.tsw, 0, 1 << 8);
        r.cambiar32(k.tsw, 1 << 8, 0);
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
