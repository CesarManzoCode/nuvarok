//! Controladores que el firmware sigue usando después de salir de los
//! servicios de arranque.
//!
//! El firmware puede dejar corriendo los controladores USB (xHCI, EHCI, OHCI,
//! UHCI): los usó para el teclado del arranque y, con la emulación heredada
//! por SMM, los sigue atendiendo. Siguen haciendo DMA a su memoria, y cuando
//! la IOMMU bloquea al aparato aparecen fallos de DMA. Antes de encender la
//! IOMMU, cada uno se le quita al firmware por su protocolo de traspaso, se
//! detiene y queda sin bus maestro hasta que se entregue a un manejador.
//! Cada paso se registra con su resultado (D-035).

use core::ptr::{read_volatile, write_volatile};

use comun::llamadas::Cache;

use super::pci::{Funcion, TipoBar, comando, reg};
use crate::memoria::{DirFisica, zona_nucleo};

/// Plazo para que el firmware suelte el controlador.
const PLAZO_TRASPASO_NS: u64 = 1_000_000_000;
/// Plazo para que un controlador se detenga.
const PLAZO_DETENCION_NS: u64 = 20_000_000;
/// Plazo para que un xHCI quede listo (CNR en 0).
const PLAZO_LISTO_NS: u64 = 250_000_000;
const PASO_NS: u64 = 100_000;

/// Quita al firmware cada controlador USB, lo detiene y le apaga el bus
/// maestro. Va después de la enumeración y antes de encender la IOMMU.
pub(super) fn quitar_controladores<'a>(funciones: impl IntoIterator<Item = &'a Funcion>) {
    for f in funciones {
        if f.del_sistema || f.clase != 0x0C || f.subclase != 0x03 {
            continue;
        }
        match f.interfaz {
            0x30 => xhci(f),
            0x20 => ehci(f),
            0x10 => ohci(f),
            0x00 => uhci(f),
            _ => continue,
        }
        f.apagar_bus_maestro();
    }
}

/// Registros de memoria del BAR0 mapeados mientras dura el traspaso.
struct Registros {
    base: u64,
    largo: u64,
}

impl Registros {
    fn mapear(f: &Funcion, nombre: &str) -> Option<Registros> {
        let bar = &f.bars()[0];
        if !matches!(bar.tipo, TipoBar::Memoria32 | TipoBar::Memoria64) || bar.direccion == 0 || bar.tamano == 0 {
            crate::aviso!("aparatos: {} {}: sin BAR0 de memoria; no se pudo quitar al firmware", f.direccion, nombre);
            return None;
        }
        f.modificar16(reg::COMANDO, 0, comando::MEMORIA);
        match zona_nucleo::mapear_mmio(DirFisica(bar.direccion), bar.tamano, Cache::SinCache) {
            Ok(v) => Some(Registros { base: v.0, largo: bar.tamano }),
            Err(e) => {
                crate::error!(
                    "aparatos: {} {}: no se pudo mapear el BAR0 {:#x} ({:?}); no se pudo quitar al firmware",
                    f.direccion,
                    nombre,
                    bar.direccion,
                    e
                );
                None
            }
        }
    }

    fn leer(&self, desp: u64) -> u32 {
        if desp + 4 > self.largo {
            return u32::MAX;
        }
        // SAFETY: dentro del BAR recién mapeado sin caché.
        unsafe { read_volatile((self.base + desp) as *const u32) }
    }

    fn escribir(&self, desp: u64, valor: u32) {
        if desp + 4 > self.largo {
            return;
        }
        // SAFETY: dentro del BAR recién mapeado sin caché.
        unsafe { write_volatile((self.base + desp) as *mut u32, valor) }
    }

    fn escribir8(&self, desp: u64, valor: u8) {
        if desp + 1 > self.largo {
            return;
        }
        // SAFETY: dentro del BAR recién mapeado sin caché.
        unsafe { write_volatile((self.base + desp) as *mut u8, valor) }
    }
}

impl Drop for Registros {
    fn drop(&mut self) {
        let _ = zona_nucleo::desmapear(crate::memoria::DirVirtual(self.base), self.largo);
    }
}

/// Espera hasta que `listo()` o hasta `plazo_ns`. Devuelve si se cumplió.
fn esperar(plazo_ns: u64, mut listo: impl FnMut() -> bool) -> bool {
    let mut pasado = 0;
    loop {
        if listo() {
            return true;
        }
        if pasado >= plazo_ns {
            return false;
        }
        crate::reloj::esperar_ns(PASO_NS);
        pasado += PASO_NS;
    }
}

fn xhci(f: &Funcion) {
    const NOMBRE: &str = "xHCI";
    let Some(r) = Registros::mapear(f, NOMBRE) else { return };
    let largo_cap = (r.leer(0) & 0xFF) as u64;
    let hccparams1 = r.leer(0x10);
    if largo_cap == 0 || hccparams1 == u32::MAX {
        crate::error!("aparatos: {} {}: los registros no responden (HCCPARAMS1 {:#x})", f.direccion, NOMBRE, hccparams1);
        return;
    }
    // Capacidades extendidas: la de traspaso es la 1 (USB Legacy Support).
    let mut traspaso = "sin capacidad de traspaso";
    let mut desp = ((hccparams1 >> 16) as u64) << 2;
    let mut vueltas = 0;
    while desp != 0 && vueltas < 256 {
        vueltas += 1;
        let cap = r.leer(desp);
        if cap == u32::MAX {
            break;
        }
        if cap & 0xFF == 1 {
            const BIOS: u32 = 1 << 16;
            if cap & BIOS != 0 {
                r.escribir8(desp + 3, 1);
                if esperar(PLAZO_TRASPASO_NS, || r.leer(desp) & BIOS == 0) {
                    traspaso = "el firmware lo soltó";
                } else {
                    r.escribir(desp, (r.leer(desp) & !BIOS) | (1 << 24));
                    traspaso = "el firmware no lo soltó en 1 s; se le quitó a la fuerza";
                }
            } else {
                r.escribir8(desp + 3, 1);
                traspaso = "el firmware no lo tenía";
            }
            // SMI apagadas (se conservan los bits reservados) y sus eventos
            // pendientes borrados.
            let control = r.leer(desp + 4);
            r.escribir(desp + 4, (control & ((0x7 << 1) | (0xFF << 5) | (0x7 << 17))) | (0x7 << 29));
            break;
        }
        let siguiente = ((cap >> 8) & 0xFF) as u64;
        if siguiente == 0 {
            break;
        }
        desp += siguiente << 2;
    }
    let op = largo_cap;
    const CNR: u32 = 1 << 11;
    const HCH: u32 = 1 << 0;
    let listo = esperar(PLAZO_LISTO_NS, || r.leer(op + 4) & CNR == 0);
    let usbcmd = r.leer(op);
    let corria = usbcmd & 1 != 0;
    // Run/Stop, interrupciones, error del sistema y despertar por evento, apagados.
    r.escribir(op, usbcmd & !((1 << 0) | (1 << 2) | (1 << 3) | (1 << 10)));
    let detenido = esperar(PLAZO_DETENCION_NS, || r.leer(op + 4) & HCH != 0);
    r.escribir(op + 4, (1 << 2) | (1 << 3) | (1 << 4) | (1 << 10));
    informar(f, NOMBRE, traspaso, corria, detenido && listo, r.leer(op + 4));
}

fn ehci(f: &Funcion) {
    const NOMBRE: &str = "EHCI";
    let Some(r) = Registros::mapear(f, NOMBRE) else { return };
    let largo_cap = (r.leer(0) & 0xFF) as u64;
    let hccparams = r.leer(0x08);
    if largo_cap == 0 || hccparams == u32::MAX {
        crate::error!("aparatos: {} {}: los registros no responden (HCCPARAMS {:#x})", f.direccion, NOMBRE, hccparams);
        return;
    }
    // Capacidades extendidas en la configuración PCI.
    let mut traspaso = "sin capacidad de traspaso";
    let mut desp = ((hccparams >> 8) & 0xFF) as u16;
    let mut vueltas = 0;
    while desp >= 0x40 && vueltas < 48 {
        vueltas += 1;
        let cap = f.leer32(desp);
        if cap & 0xFF == 1 {
            const BIOS: u32 = 1 << 16;
            f.escribir8(desp + 3, 1);
            if cap & BIOS == 0 {
                traspaso = "el firmware no lo tenía";
            } else if esperar(PLAZO_TRASPASO_NS, || f.leer32(desp) & BIOS == 0) {
                traspaso = "el firmware lo soltó";
            } else {
                f.escribir32(desp, (f.leer32(desp) & !BIOS) | (1 << 24));
                traspaso = "el firmware no lo soltó en 1 s; se le quitó a la fuerza";
            }
            // SMI apagadas y sus estados borrados.
            f.escribir32(desp + 4, 0x3F << 16);
            break;
        }
        desp = ((cap >> 8) & 0xFF) as u16;
    }
    let op = largo_cap;
    const HCH: u32 = 1 << 12;
    let usbcmd = r.leer(op);
    let corria = usbcmd & 1 != 0;
    r.escribir(op + 8, 0);
    r.escribir(op, usbcmd & !1);
    let detenido = esperar(PLAZO_DETENCION_NS, || r.leer(op + 4) & HCH != 0);
    r.escribir(op + 4, 0x3F);
    informar(f, NOMBRE, traspaso, corria, detenido, r.leer(op + 4));
}

fn ohci(f: &Funcion) {
    const NOMBRE: &str = "OHCI";
    let Some(r) = Registros::mapear(f, NOMBRE) else { return };
    const CONTROL: u64 = 0x04;
    const ESTADO_COMANDO: u64 = 0x08;
    const INTERRUPCIONES_APAGAR: u64 = 0x14;
    const IR: u32 = 1 << 8;
    const RWC: u32 = 1 << 9;
    const OCR: u32 = 1 << 3;
    let control = r.leer(CONTROL);
    if control == u32::MAX {
        crate::error!("aparatos: {} {}: los registros no responden", f.direccion, NOMBRE);
        return;
    }
    let traspaso = if control & IR == 0 {
        "el firmware no lo tenía"
    } else {
        r.escribir(ESTADO_COMANDO, OCR);
        if esperar(PLAZO_TRASPASO_NS, || r.leer(CONTROL) & IR == 0) {
            "el firmware lo soltó"
        } else {
            "el firmware no lo soltó en 1 s; se detuvo igual"
        }
    };
    // Estado de funcionamiento (bits 7:6): 10 es «corriendo».
    let corria = (r.leer(CONTROL) >> 6) & 0b11 == 0b10;
    r.escribir(INTERRUPCIONES_APAGAR, u32::MAX);
    // Estado «reinicio»: listas y DMA apagados.
    r.escribir(CONTROL, r.leer(CONTROL) & RWC);
    let detenido = esperar(PLAZO_DETENCION_NS, || (r.leer(CONTROL) >> 6) & 0b11 == 0);
    informar(f, NOMBRE, traspaso, corria, detenido, r.leer(CONTROL));
}

fn uhci(f: &Funcion) {
    const NOMBRE: &str = "UHCI";
    const LEGSUP: u16 = 0xC0;
    let legsup = f.leer16(LEGSUP);
    // SMI y emulación apagadas, estados borrados.
    f.escribir16(LEGSUP, 0x8F00);
    let traspaso = if legsup & 0x00BF != 0 { "el firmware lo tenía; se le quitó" } else { "el firmware no lo tenía" };
    let bar = &f.bars()[4];
    if bar.tipo != TipoBar::Es || bar.direccion == 0 || bar.direccion > 0xFFE0 {
        crate::aviso!("aparatos: {} {}: {}; sin BAR4 de E/S, no se pudo detener", f.direccion, NOMBRE, traspaso);
        return;
    }
    f.modificar16(reg::COMANDO, 0, comando::ES);
    let base = bar.direccion as u16;
    const HCH: u16 = 1 << 5;
    // SAFETY: puertos del BAR4 del controlador, con su decodificación encendida.
    let corria = unsafe { crate::cpu::registros::entrada_puerto_16(base) } & 1 != 0;
    unsafe {
        crate::cpu::registros::salida_puerto_16(base + 4, 0);
        crate::cpu::registros::salida_puerto_16(base, 0);
    }
    // SAFETY: igual que arriba.
    let detenido = esperar(PLAZO_DETENCION_NS, || unsafe { crate::cpu::registros::entrada_puerto_16(base + 2) } & HCH != 0);
    let estado = unsafe {
        crate::cpu::registros::salida_puerto_16(base + 2, 0x3F);
        crate::cpu::registros::entrada_puerto_16(base + 2)
    };
    informar(f, NOMBRE, traspaso, corria, detenido, estado as u32);
}

fn informar(f: &Funcion, nombre: &str, traspaso: &str, corria: bool, detenido: bool, estado: u32) {
    if detenido {
        crate::info!(
            "aparatos: {} {} {:04x}:{:04x}: {}; {}; detenido y sin bus maestro",
            f.direccion,
            nombre,
            f.fabricante,
            f.aparato,
            traspaso,
            if corria { "estaba corriendo" } else { "estaba parado" }
        );
    } else {
        crate::error!(
            "aparatos: {} {} {:04x}:{:04x}: {}; {}; no se detuvo en el plazo (estado {:#x}); queda sin bus maestro",
            f.direccion,
            nombre,
            f.fabricante,
            f.aparato,
            traspaso,
            if corria { "estaba corriendo" } else { "estaba parado" },
            estado
        );
    }
}
