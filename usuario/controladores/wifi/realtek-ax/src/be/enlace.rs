//! El enlace PCIe de los chips 802.11be: el motor de acceso a memoria, los
//! vigilantes del bus, el ahorro del enlace y la latencia tolerada. Los anillos
//! los monta el transporte.

use controlador::buses::usb::Velocidad;
use controlador::fallo::Fallo;
use realtek_wifi::Regs;

use crate::transporte::Bus;

/// Arranque y parada del motor: envío, recepción, maestro del bus y modo.
const MOTOR: u32 = 0xb000;
const PARADAS: u32 = 0xb010;
const OCUPADO: u32 = 0xb01c;
/// Índices de los dos anillos de recepción.
pub const RX_INDICE: u32 = 0xb160;
pub const RPQ_INDICE: u32 = 0xb164;
const CANAL_FIRMWARE: u32 = 1 << 12;
/// Los doce canales de datos y gestión.
const CANALES: u32 = 0x0fff;

/// Los vigilantes que recuperan el bus si un acceso se queda a medias: a 172 µs
/// los de la parte siempre encendida y a 1 ms los del MAC.
pub(crate) fn vigilantes(r: &mut Regs<Bus>) {
    for d in [0x306c, 0x3090, 0x309c, 0x3144, 0x3150, 0x315c, 0x3164, 0x316c] {
        r.e32(d, 0x800);
    }
    r.e32(0x3054, 0x27100);
    r.e32(0x3060, 0x27100);
    r.e32(0x3084, 0x1e848);
}

/// Deja el motor parado, con los índices a cero y sin nada a medias.
fn vaciar(r: &mut Regs<Bus>, entradas_rx: u16) -> Result<(), Fallo> {
    r.poner32(PARADAS, 1 << 31);
    let v = r.l32(MOTOR);
    r.e32(MOTOR, (v & !0x30) | 0x80);
    r.e32(0xb014, 0x7fff);
    r.e32(0xb018, 0x3);
    r.e16(RX_INDICE, entradas_rx.saturating_sub(1));
    r.e16(RPQ_INDICE, entradas_rx.saturating_sub(1));
    r.esperar32("esperar a que paren los canales de envío", 1_000, OCUPADO, 0x7fff, 0)?;
    r.esperar32("esperar a que paren los de recepción", 1_000, OCUPADO, 0x3_0000, 0)
}

/// Prepara el motor antes de montar los anillos.
pub fn antes(r: &mut Regs<Bus>, entradas_rx: u16) -> Result<(), Fallo> {
    vigilantes(r);
    // Que el chip siga despierto mientras el equipo lo usa.
    r.poner32(0x0074, 1 << 23);
    vaciar(r, entradas_rx)?;
    // Un paquete por búfer de recepción, ráfagas de 256 bytes al enviar y 128
    // al recibir, y ocho etiquetas.
    let v = r.l32(MOTOR);
    r.e32(MOTOR, (v & !(0x1800 | 0x0f | 0xff00_0000)) | 0x2 | 0x1 << 2 | 0x11 << 24);
    r.poner_campo32(0xb020, 0x0f, 7);
    r.comprobar("preparar el motor de envío")
}

/// Lo que va tras montar los anillos y antes de cargar el firmware: la memoria
/// de descriptores, el ahorro y la recuperación del enlace, y solo el canal de
/// órdenes abierto. `corte` es la revisión del silicio.
pub fn despues(r: &mut Regs<Bus>, corte: u8) -> Result<(), Fallo> {
    // La palabra alta de las direcciones de las páginas de envío.
    for (i, v) in [0x0302_0100u32, 0x0706_0504, 0x0b0a_0908, 0x0f0e_0d0c].into_iter().enumerate() {
        r.e32(0xb420 + 4 * i as u32, v);
    }
    r.poner32(MOTOR, 1 << 16);
    r.esperar32("reiniciar la memoria de descriptores", 500_000, MOTOR, 1 << 16, 0)?;

    // Filtro del reinicio PCIe y modos de bajo consumo.
    r.poner_campo32(0x000c, 0x00c0_0000, 0);
    r.poner32(0x000c, 1 << 21);
    r.poner32(0x0004, 1 << 14);
    r.poner32(0x000c, 1 << 18 | 1 << 20 | 1 << 24);
    r.quitar32(0x0070, 1 << 12 | 1 << 14 | 1 << 15);
    r.quitar32(0x3110, 1);
    r.poner32(0x3004, 1);
    r.quitar32(0x3008, 1 << 7);
    if corte != 0 {
        r.poner32(0x00a4, 1 << 24);
        r.poner32(0x3044, 1 << 15);
    }

    // La recuperación del enlace; los dos primeros cortes la llevan distinta.
    r.e32(0x3120, 0);
    r.quitar32(0x34a8, 1 << 31);
    if corte <= 1 {
        r.poner_campo32(0x34a8, 0x000e_0000, 2);
        r.quitar32(0x34b0, 0x3f);
    } else {
        // Si el estado no se limpia, el aviso quedará para la recuperación.
        controlador::espera::hasta(1_000, || r.l32(0x34b4) == 0);
        r.poner_campo32(0x34a8, 0x000e_0000, 2);
        r.poner32(0x34a8, 1 << 31);
        let v = r.l32(0x34b0);
        r.e32(0x34b0, (v | 0x3d) & !0x2);
    }

    r.poner32(PARADAS, CANALES | 1 << 13 | 1 << 14);
    r.quitar32(PARADAS, CANAL_FIRMWARE);
    activar_motor(r);
    r.comprobar("abrir el canal de órdenes")
}

/// Para el motor sin tocar los anillos, para que el chip reinicie su MAC.
pub fn detener(r: &mut Regs<Bus>) -> Result<(), Fallo> {
    let v = r.l32(MOTOR);
    r.e32(MOTOR, (v & !0x30) | 0x80);
    if r.esperar32("parar el motor de envío", 1_000, OCUPADO, 1 << 31, 0).is_ok() {
        return Ok(());
    }
    r.quitar32(0x7880, 0x3);
    r.poner32(0x7880, 0x3);
    r.esperar32("parar el motor de envío", 1_000, OCUPADO, 1 << 31, 0)
}

/// Con el MAC reiniciado y antes de rehacer los anillos: índices y memoria de
/// descriptores a cero. `canales`: un bit por canal de envío del chip.
pub fn limpiar(r: &mut Regs<Bus>, canales: u32) -> Result<(), Fallo> {
    r.quitar32(0x7880, 0x3);
    r.poner32(0x7880, 0x3);
    // Qué dirección alta usa cada página de envío.
    for (i, v) in [0x0302_0100u32, 0x0706_0504, 0x0b0a_0908, 0x0f0e_0d0c].into_iter().enumerate() {
        r.e32(0xb420 + 4 * i as u32, v);
    }
    r.e32(0xb014, canales);
    r.e32(0xb018, 0x3);
    r.poner32(MOTOR, 1 << 16);
    r.esperar32("reiniciar la memoria de descriptores", 500_000, MOTOR, 1 << 16, 0)
}

/// Vuelve a poner el motor en marcha.
pub fn reanudar(r: &mut Regs<Bus>) {
    activar_motor(r);
}

fn activar_motor(r: &mut Regs<Bus>) {
    let v = r.l32(MOTOR);
    r.e32(MOTOR, (v | 0x30) & !0x80);
    r.poner_campo32(0xb02c, 0x1f, 4);
}

/// La latencia que el enlace tolera al equipo, dormido y despierto: `reposo` y
/// `activo` son los valores propios del chip.
pub(crate) fn latencia(r: &mut Regs<Bus>, reposo: u32, activo: u32) -> Result<(), Fallo> {
    let valores = [0x8410, 0x8414, 0x8418, 0x3610].map(|d| r.l32(d));
    r.comprobar("leer la latencia del enlace")?;
    if valores.contains(&u32::MAX) || valores.contains(&0xeaea_eaea) {
        return Err(Fallo::protocolo("el chip no deja ajustar la latencia del enlace"));
    }
    let [control, ajuste, umbral, decision] = valores;
    r.e32(0x3620, reposo);
    r.e32(0x3618, activo);
    r.e32(0x3614, 0);
    r.e32(0x3610, ((decision | 1 << 31 | 1 << 4) & !(0x3 | 0x300)) | 0x2);
    // Reposo a los 3,2 ms; los índices de latencia activa y en reposo.
    r.e32(0x8414, (ajuste & !(0x700 | 0x3000 | 0xc000)) | 7 << 8 | 1 << 12 | 3 << 14);
    r.e32(0x8418, (umbral & !0x0fff_ffff) | 0xc0 | 0xc0 << 16);
    r.e32(0x8410, control | 1);
    r.comprobar("ajustar la latencia del enlace")
}

/// Una interrupción cada 128 paquetes o cada 2 ms.
pub(crate) fn mitigacion(r: &mut Regs<Bus>) {
    r.poner_campo32(0x3330, 0x30, 0);
    let v = r.l32(0x3334);
    r.e32(0x3334, (v & !0xff00_ff00) | 128 << 24 | 2 << 8);
}

/// Por USB, con el MAC ya preparado: cómo junta el chip lo recibido en cada
/// transferencia (hasta 20 KB, o el plazo que toca según la velocidad).
pub fn usb_despues(r: &mut Regs<Bus>) -> Result<(), Fallo> {
    let rapido = r.bus.velocidad().is_some_and(|v| v >= Velocidad::Super);
    let plazo: u32 = if rapido { 1 } else { 32 };
    r.e32(0x6000, 1 << 31 | 255 << 16 | plazo << 8 | 20);
    r.e32(0x6004, 0x1f);
    r.comprobar("juntar la recepción por USB")
}

/// Con el MAC ya preparado: se abren todos los canales y se agrupan las
/// interrupciones de recepción.
pub fn abrir(r: &mut Regs<Bus>) -> Result<(), Fallo> {
    latencia(r, 0x9003_9003, 0x880b_880b)?;
    activar_motor(r);
    r.quitar32(PARADAS, 1 << 31);
    r.quitar32(PARADAS, CANALES | CANAL_FIRMWARE);
    mitigacion(r);
    r.comprobar("abrir las colas de envío")
}

/// Antes de apagar el MAC: el motor parado y el chip libre para dormirse.
pub fn cerrar(r: &mut Regs<Bus>, entradas_rx: u16) {
    r.quitar32(0x0074, 1 << 23);
    if (r.l32(0x03f0) >> 8) & 0x3 == 0 {
        return;
    }
    // Si algo no para, el apagado del MAC lo corta igual.
    let _ = vaciar(r, entradas_rx);
}
