//! Deja el 8922D listo para recibir su firmware y se lo manda: la banda base
//! en reposo, la memoria de paquetes solo para la carga, el enlace PCIe y el
//! procesador del MAC.

use controlador::espera;
use controlador::fallo::{Causa, Fallo};
use realtek_wifi::Regs;

use crate::archivo::{Archivo, Imagen};
use crate::be::descarga::{esperar_estado, mandar_imagen};
use crate::chip::Chip;
use crate::transporte::Bus;

const PLATAFORMA: u32 = 0x0088;
const CONTROL: u32 = 0x01e0;
const REINICIOS: u32 = 0x0084;
/// El motor de acceso a memoria: modo y paradas.
const MOTOR: u32 = 0xb000;
const PARADAS: u32 = 0xb010;
/// Los canales de envío que este chip tiene: 0, 2, 4, 6, 8, 10 y 12.
const CANALES: u32 = 0x1555;

/// La banda base en reposo: el firmware la toca nada más arrancar. De cada
/// una de las dos: reinicio global, reinicio propio, su mitad del reloj y el
/// reinicio asíncrono, que está en la banda base (sin desplazamiento en este
/// chip; el de la segunda, un bloque detrás).
fn banda_base_en_reposo(r: &mut Regs<Bus>) {
    for (global, propio, reloj, asincrono) in
        [(0x2u32, 0x1u32, 0x0000_ffffu32, 0x2_0704u32), (0x200, 0x100, 0xffff_0000, 0x2_1704)]
    {
        r.quitar32(REINICIOS, global);
        r.quitar32(REINICIOS, propio);
        r.poner_campo32(0x842c, reloj, 0x74f9);
        r.poner32(REINICIOS, global);
        r.quitar32(asincrono, 0x2);
        r.poner32(REINICIOS, propio);
    }
}

/// Las funciones del motor y la memoria de paquetes solo para la carga: la de
/// envío sin enlazar, 2736 páginas de recepción de 128 bytes a partir de los
/// 40 KB y las cuotas de las órdenes.
fn memoria(r: &mut Regs<Bus>) -> Result<(), Fallo> {
    r.poner32(0x7880, 0x3);
    r.poner_campo32(MOTOR, 0x700, 0);
    r.quitar32(PARADAS, CANALES);
    r.poner32(0x8420, 1 << 12);

    const DLE: u32 = 1 << 26 | 1 << 23;
    r.quitar32(0x8400, DLE);
    let v = r.l32(0x8c08);
    r.e32(0x8c08, v & !(0x3 | 0x7f00 | 0x1fff_0000));
    let v = r.l32(0x9008);
    r.e32(0x9008, (v & !(0x3 | 0x7f00 | 0x1fff_0000)) | 0x1 | 5 << 8 | 2736 << 16);
    // Envío: solo el procesador (3 páginas). Recepción: los avisos del firmware
    // (32), las órdenes y la entrada y salida del procesador, (mínimo, máximo).
    for i in 0..5u32 {
        r.e32(0x8c40 + 4 * i, if i == 1 { 3 | 3 << 16 } else { 0 });
    }
    for i in 0..14u32 {
        let (minimo, maximo): (u32, u32) = match i {
            2 => (32, 32),
            3 => (256, 2703),
            10 => (1, 1),
            _ => (0, 0),
        };
        r.e32(0x9040 + 4 * i, minimo | maximo << 16);
    }
    r.poner32(0x8400, DLE);
    r.esperar32("preparar la memoria de paquetes (WDE)", 2_000, 0x8d00, 0x3, 0x3)?;
    r.esperar32("preparar la memoria de paquetes (PLE)", 2_000, 0x9100, 0x3, 0x3)?;

    // Control de flujo solo para las órdenes; su reparto no cabe en el campo y
    // queda a cero.
    r.quitar32(0xb700, 0x9);
    r.e32(0xb704, 0);
    r.poner32(0xb700, 0x8);
    r.comprobar("preparar el control de flujo de las órdenes")
}

/// Para el procesador y lo deja a la espera de la imagen; luego la manda.
fn intento(r: &mut Regs<Bus>, corte: u8, imagen: &Imagen) -> Result<(), Fallo> {
    r.quitar32(PLATAFORMA, 1 << 1);
    r.poner32(PLATAFORMA, 1 << 11);
    r.poner32(PLATAFORMA, 1 << 1);
    let v = r.l32(CONTROL);
    r.e32(CONTROL, v & 0xc000_0000);
    for d in [0x01f0, 0x016c, 0x01f8] {
        r.e32(d, 0);
    }
    r.comprobar("parar el procesador del chip")?;

    r.poner32(CONTROL, 1 << 9);
    for d in [0x01f4, 0x01f8, 0x78f0, 0x0168, 0x016c, 0x0160, 0x0164] {
        r.e32(d, 0);
    }
    r.l32(0x01a4);
    r.e32(0x01a4, 1 << 21);
    r.poner32(0x0008, 1 << 14);
    r.quitar32(0x0170, 1 << 10 | 1 << 9);
    r.quitar32(CONTROL, 1 << 17 | 1 << 8);
    r.e32(0x0184, 0);
    r.quitar32(0x0040, 1 << 19);
    r.poner32(CONTROL, 1 << 16);
    r.poner_campo32(CONTROL, 0xf0, u32::from(corte) + 1);
    let razon = r.l16(0x01e6);
    r.e16(0x01e6, razon & !0x7);
    r.quitar32(PLATAFORMA, 1 << 1);
    r.quitar32(PLATAFORMA, 1 << 11);
    r.poner32(PLATAFORMA, 1 << 1);
    r.comprobar("pedir al chip que espere el firmware")?;

    mandar_imagen(r, Chip::R8922d.parametros(), imagen)?;
    esperar_estado(r, "cargar la imagen del MAC", |v| v & (1 << 9) == 0)?;
    espera::pausa_ms(5);
    esperar_estado(r, "arrancar el firmware", |v| (v >> 26) & 0xf == 3)
}

/// Enciende el MAC, lo prepara y carga el firmware, hasta cinco veces.
pub fn cargar(r: &mut Regs<Bus>, corte: u8, imagen: &Imagen, archivo: &Archivo) -> Result<(), Fallo> {
    super::encendido::encender(r, corte)?;
    banda_base_en_reposo(r);
    // La parte analógica se ajusta antes de que arranque el firmware.
    super::phy::afe(r, archivo)?;
    memoria(r)?;
    // El motor, los anillos y el envío y la recepción abiertos.
    Bus::preparar(r, Chip::R8922d, corte)?;
    r.quitar32(0x0188, 0xffff);
    let mut ultimo = Fallo::protocolo("sin intentos");
    for _ in 0..5 {
        match intento(r, corte, imagen) {
            Ok(()) => return Ok(()),
            Err(f) if f.causa == Causa::Ausente => return Err(f),
            Err(f) => ultimo = f,
        }
    }
    Err(ultimo)
}

/// Para el procesador y el motor del enlace antes de apagar.
pub fn parar(r: &mut Regs<Bus>) {
    r.quitar32(PLATAFORMA, 1 << 1);
    super::enlace::cerrar(r);
}
