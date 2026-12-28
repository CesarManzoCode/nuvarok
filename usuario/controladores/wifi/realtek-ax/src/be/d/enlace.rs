//! El enlace PCIe del 8922D: el motor de acceso a memoria, sus siete canales
//! de envío (0, 2, 4, 6, 8, 10 y 12) y sus dos de recepción. Los anillos los
//! monta el transporte, entre `antes` y `despues`.

use controlador::espera;
use controlador::fallo::Fallo;
use realtek_wifi::{Regs, Via};

use super::CID_7090;
use crate::be::enlace::{latencia, mitigacion, vigilantes};
use crate::transporte::Bus;

/// El motor: modo, paradas y ocupado.
const MOTOR: u32 = 0xb000;
const PARADAS: u32 = 0xb010;
const OCUPADO: u32 = 0xb01c;
const PARAR_TODO: u32 = 1 << 31;
/// Envío, recepción y parada del maestro del bus, en `MOTOR`.
const ENVIO_Y_RECEPCION: u32 = 1 << 4 | 1 << 5;
const SIN_MAESTRO: u32 = 1 << 7;
/// Los canales de datos y gestión (0, 2, 4, 6, 8 y 10) y el de órdenes.
const DATOS: u32 = 0x0555;
const CANAL_FIRMWARE: u32 = 1 << 12;
pub const CANALES: u32 = DATOS | CANAL_FIRMWARE;

/// El motor parado, con los índices a cero y nada a medias.
fn vaciar(r: &mut Regs<Bus>) -> Result<(), Fallo> {
    r.poner32(PARADAS, PARAR_TODO);
    let v = r.l32(MOTOR);
    r.e32(MOTOR, (v & !ENVIO_Y_RECEPCION) | SIN_MAESTRO);
    r.e32(0xb014, CANALES);
    r.e32(0xb018, 0x3);
    r.esperar32("esperar a que paren los canales de envío", 1_000, OCUPADO, CANALES, 0)?;
    r.esperar32("esperar a que paren los de recepción", 1_000, OCUPADO, 0x3_0000, 0)
}

/// Lo que va antes de montar los anillos: vigilantes, los dos ajustes del
/// enlace propios de este chip, el motor parado y su modo.
pub fn antes(r: &mut Regs<Bus>) -> Result<(), Fallo> {
    vigilantes(r);
    // Que el chip siga despierto mientras el equipo lo usa.
    r.poner32(0x0074, 1 << 23);
    // El receptor de la 7090 no espera a que el reloj esté listo al salir del
    // reposo del enlace.
    if r.l32(0x00fc) as u8 == CID_7090 {
        r.quitar16(0x3900 + 0x14 * 2, 1 << 2);
    }
    r.comprobar("ajustar el receptor del enlace")?;
    r.bus.sincronia_extendida()?;
    vaciar(r)?;
    // Ráfagas de 256 bytes al enviar y 128 al recibir, y ocho etiquetas.
    let v = r.l32(MOTOR);
    r.e32(MOTOR, (v & !(0x0f | 0xff00_0000)) | 0x2 | 0x1 << 2 | 0x11 << 24);
    r.poner_campo32(0xb020, 0x0f, 7);
    r.comprobar("preparar el motor de envío")
}

/// Tras montar los anillos y antes de cargar el firmware: la memoria de
/// descriptores, el ahorro y los avisos de error del enlace, y se abren el
/// envío y la recepción con solo el canal de órdenes suelto.
pub fn despues(r: &mut Regs<Bus>) -> Result<(), Fallo> {
    let de_7090 = r.l32(0x00fc) as u8 == CID_7090;
    r.poner32(MOTOR, 1 << 16);
    r.esperar32("reiniciar la memoria de descriptores", 500_000, MOTOR, 1 << 16, 0)?;

    // Filtro del reinicio PCIe, modos de bajo consumo y reloj auxiliar.
    r.poner_campo32(0x000c, 0x00c0_0000, 0);
    r.poner32(0x000c, 1 << 21);
    r.poner32(0x0004, 1 << 14);
    r.poner32(0x000c, 1 << 18 | 1 << 20 | 1 << 24);
    r.quitar32(0x0070, 1 << 12 | 1 << 14 | 1 << 15);
    r.quitar32(0x3110, if de_7090 { 0x1 | 0x40 | 0x400 | 0x80 } else { 0x1 });
    r.poner32(0x3004, 1);
    r.quitar32(0x3008, 1 << 7);
    r.poner32(0x00a4, 1 << 24);
    r.poner32(0x3044, 1 << 15);
    r.poner32(0x001c, 1 << 25);
    r.poner32(0x0004, 1 << 13);
    r.e32(0x30cc, u32::MAX);

    // Los avisos de error del enlace y de su capa física.
    r.quitar32(0x02fc, 0x10);
    r.poner32(0x02fc, 0x10);
    for base in [0x3800, 0x3a00] {
        r.quitar16(base + 0x80, 0x207);
        r.quitar16(base + 0x82, 0x40);
        r.poner16(base + 0x82, 0x40);
    }
    r.quitar32(0x34a8, 1 << 31);
    r.e32(0x34b4, 0x7f);
    // Si el estado no se limpia, el aviso quedará para la recuperación.
    espera::hasta(1_000, || r.l32(0x34b4) == 0);
    let v = r.l32(0x34b0);
    r.e32(0x34b0, (v | 0x7d) & !0x2);
    r.poner_campo32(0x34a8, 0x000e_0000, 2);
    r.poner32(0x34a8, 1 << 31);
    if de_7090 {
        r.poner32(0x0070, 1 << 26);
    }

    r.poner32(PARADAS, DATOS);
    r.quitar32(PARADAS, CANAL_FIRMWARE);
    let v = r.l32(MOTOR);
    r.e32(MOTOR, (v | ENVIO_Y_RECEPCION) & !SIN_MAESTRO);
    r.comprobar("abrir el envío y la recepción")
}

/// Con el MAC ya preparado: la latencia tolerada, todos los canales abiertos y
/// las interrupciones de recepción agrupadas.
pub fn abrir(r: &mut Regs<Bus>) -> Result<(), Fallo> {
    latencia(r, 0x9001_9001, 0x8801_8801)?;
    let v = r.l32(MOTOR);
    r.e32(MOTOR, v & !SIN_MAESTRO);
    r.quitar32(PARADAS, PARAR_TODO);
    r.quitar32(PARADAS, CANALES);
    mitigacion(r);
    r.comprobar("abrir los canales de envío")
}

/// Vuelve a poner el motor en marcha tras reiniciar el MAC.
pub fn reanudar(r: &mut Regs<Bus>) {
    let v = r.l32(MOTOR);
    r.e32(MOTOR, (v | ENVIO_Y_RECEPCION) & !SIN_MAESTRO);
}

/// Deja de despertar al chip y para el motor. Lo que no pare lo corta el
/// apagado del MAC.
pub fn cerrar(r: &mut Regs<Bus>) {
    if r.via() != Via::Pcie {
        return;
    }
    r.quitar32(0x0074, 1 << 23);
    // Con el MAC apagado no hay motor que parar.
    if (r.l32(0x03f0) >> 8) & 0x3 != 0 {
        let _ = vaciar(r);
    }
}
