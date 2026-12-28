//! Las secuencias de arranque de cada generación: esperar al chip, ahorro,
//! colas y memorias del MAC. Se repiten enteras al reanudar.

use red_usb::preludio::*;

use controlador::buses::usb::Velocidad;

use crate::ocp::{BYTES_SEIS, Ocp, PLA, USB};

/// La generación, que decide secuencias y formatos.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gen {
    G8152,
    G8153,
    /// 8153B y 8153C.
    G8153B,
    G8156,
    G8156B,
    G8157,
    G8159,
}

impl Gen {
    /// 2.5 Gbit/s o más, con las memorias y ahorros de esa familia.
    pub fn rapida(self) -> bool {
        matches!(self, Gen::G8156 | Gen::G8156B | Gen::G8157 | Gen::G8159)
    }

    /// Descriptores de 16 bytes y PHY por su puerto.
    pub fn nueva(self) -> bool {
        matches!(self, Gen::G8157 | Gen::G8159)
    }
}

/// La versión del chip (`TCR1 & 0x7cf0`) con su generación y su nombre.
pub const VERSIONES: [(u16, Gen, &str); 17] = [
    (0x4800, Gen::G8152, "RTL8152 (0x4800)"),
    (0x4c00, Gen::G8152, "RTL8152 (0x4c00)"),
    (0x4c10, Gen::G8152, "RTL8152 (0x4c10)"),
    (0x5c00, Gen::G8153, "RTL8153 (0x5c00)"),
    (0x5c10, Gen::G8153, "RTL8153 (0x5c10)"),
    (0x5c20, Gen::G8153, "RTL8153 (0x5c20)"),
    (0x5c30, Gen::G8153, "RTL8153 (0x5c30)"),
    (0x6000, Gen::G8153B, "RTL8153B (0x6000)"),
    (0x6010, Gen::G8153B, "RTL8153B (0x6010)"),
    (0x6400, Gen::G8153B, "RTL8153C (0x6400)"),
    (0x7020, Gen::G8156, "RTL8156 (0x7020)"),
    (0x7030, Gen::G8156, "RTL8156 (0x7030)"),
    (0x7400, Gen::G8156B, "RTL8156B (0x7400)"),
    (0x7410, Gen::G8156B, "RTL8156B (0x7410)"),
    (0x7420, Gen::G8156B, "RTL8153D (0x7420)"),
    (0x1030, Gen::G8157, "RTL8157 (0x1030)"),
    (0x2020, Gen::G8159, "RTL8159 (0x2020)"),
];

pub const PLA_IDR: u16 = 0xc000;
pub const PLA_RCR: u16 = 0xc010;
pub const PLA_RCR1: u16 = 0xc012;
pub const PLA_RMS: u16 = 0xc016;
pub const PLA_CFG_WOL: u16 = 0xc0b6;
pub const PLA_BACKUP: u16 = 0xd000;
pub const PLA_CR: u16 = 0xe813;
pub const PLA_CRWECR: u16 = 0xe81c;
pub const PLA_CONFIG34: u16 = 0xe820;
pub const PLA_CONFIG5: u16 = 0xe822;
pub const PLA_CPCR: u16 = 0xe854;
pub const PLA_MISC_1: u16 = 0xe85a;
pub const PLA_TCR1: u16 = 0xe612;
pub const PLA_PHYSTATUS: u16 = 0xe908;

pub const RCR_ACEPTA: u32 = 0x0000_000f;
pub const RXDY_CERRADO: u16 = 0x0008;
pub const CR_EMISOR_RECEPTOR: u8 = 0x0c;

const PHY_ALDPS_8152: u16 = 0x2010;
const PHY_ESTADO: u16 = 0xa420;
const PHY_ENERGIA: u16 = 0xa430;

/// El ahorro del PHY sin cable (ALDPS).
pub fn aldps(r: &Ocp, generacion: Gen, si: bool) {
    if generacion == Gen::G8152 {
        r.phy_poner(PHY_ALDPS_8152, if si { 0x8310 } else { 0x0310 });
        if !si {
            espera::pausa_ms(20);
        }
    } else if si {
        r.phy_bits(PHY_ENERGIA, 0, 0x0004);
    } else {
        r.phy_bits(PHY_ENERGIA, 0x0004, 0);
        espera::hasta(20_000, || r.leer16(PLA, 0xe000) & 0x0100 != 0);
    }
}

fn esperar_carga(r: &Ocp) -> Result<(), Fallo> {
    r.esperar("la carga interna del chip (BOOT_CTRL)", 10_000_000, |r| r.leer16(PLA, 0xe004) & 0x0002 != 0)
}

/// En los que traen memoria propia, a que terminen de leerla.
fn esperar_flash(r: &Ocp) -> Result<(), Fallo> {
    if r.leer16(PLA, 0xd3ae) & 0x0002 != 0 && r.leer16(USB, 0xd284) & 0x0020 == 0 {
        r.esperar("la carga de la memoria del chip (GPHY_CTRL)", 100_000, |r| r.leer16(USB, 0xd284) & 0x0004 != 0)?;
    }
    r.estado("mirar la memoria del chip")
}

/// Espera a que el PHY esté en uno de sus estados estables, o en `quiero`.
fn estado_phy(r: &Ocp, quiero: Option<u16>) -> Result<(), Fallo> {
    r.esperar("el PHY estable (PHY_STATUS)", 10_000_000, |r| {
        let e = r.phy_leer(PHY_ESTADO) & 0x0007;
        match quiero {
            Some(q) => e == q,
            // Arranque externo, en marcha o apagado.
            None => matches!(e, 2 | 3 | 5),
        }
    })
}

fn phy_listo(r: &Ocp) -> Result<(), Fallo> {
    estado_phy(r, None)?;
    estado_phy(r, Some(3))
}

fn agregacion_rx(r: &Ocp, extra: u16) {
    // Sin «sin agregación» ni paquetes vacíos.
    r.bits16(USB, 0xd406, 0x0090 | extra, 0);
}

fn poner_cero_los_contadores(r: &Ocp) {
    r.bits16(PLA, 0xe800, 0, 0x0001);
}

fn iniciar_8152(r: &Ocp, ver: u16) -> Result<(), Fallo> {
    aldps(r, Gen::G8152, false);
    if ver == 0x4c00 {
        r.bits16(PLA, 0xdd92, 0x0700, 0);
    }
    r.bits16(USB, 0xd800, 0x0100, 0);
    r.bits16(USB, 0xd432, 0x0001, 0);
    r.bits16(PLA, 0xe84c, 0, 0x00c0);
    r.bits32(PLA, 0xe0c0, 0x0f0f_0f0f, 0x0701_0f07 | 0x0000_4000);
    r.poner16(PLA, 0xe022, 0x000f);
    poner_cero_los_contadores(r);
    agregacion_rx(r, 0);
    r.estado("arrancar el RTL8152")
}

fn iniciar_8153(r: &Ocp, ver: u16, velocidad: Velocidad) -> Result<(), Fallo> {
    r.escribir_bloque(USB, 0xd490, BYTES_SEIS, &[0; 8]);
    esperar_carga(r)?;
    estado_phy(r, None)?;
    if matches!(ver, 0x5c00 | 0x5c10 | 0x5c20) {
        r.phy_poner(0xbc06, 0x0100 | 0x0080 | 0x0040);
    }
    estado_phy(r, Some(3))?;
    r.bits16(USB, 0xb460, 0x0001, 0);
    if ver == 0x5c10 {
        r.bits16(USB, 0xb428, 0x3ffe, 96 << 1);
        r.bits8(USB, 0xb41e, 0, 0x03);
    } else if ver == 0x5c20 {
        r.bits8(PLA, 0xc0b0, 0x02, 0);
    }
    if matches!(ver, 0x5c20 | 0x5c30) {
        let rafaga = r.leer16(USB, 0xcfc0) != 0;
        r.bits8(USB, 0xb464, 0x01, u8::from(rafaga));
    }
    r.bits8(USB, 0xb466, 0, 0x01);
    r.bits16(USB, 0xe43c, 0x0001, 0);
    r.bits16(PLA, 0xdd92, 0x0700, 0);
    let lpm = if ver == 0x5c10 && velocidad != Velocidad::Super && velocidad != Velocidad::SuperPlus { 0x04 } else { 0x0c };
    r.poner8(USB, 0xd41a, 0x30 | 0x02 | lpm);
    r.bits16(USB, 0xd824, 0xf800, 0xa000 | 0x0100);
    r.poner16(USB, 0xcbf8, 0x0001);
    r.bits16(USB, 0xd80a, 0x0009, 0);
    r.bits16(USB, 0xd81a, 0x0001, 0);
    r.escribir_bloque(USB, 0xd490, BYTES_SEIS, &[0xff; 8]);
    for reg in [0xe0c0, 0xe0ca, 0xe0cc, 0xe0ce] {
        r.poner16(PLA, reg, 0);
    }
    agregacion_rx(r, 0);
    poner_cero_los_contadores(r);
    r.estado("arrancar el RTL8153")
}

/// Lo común de 8153B en adelante tras el PHY.
fn limpiar_avisos(r: &Ocp) {
    r.bits8(PLA, 0xd38c, 0x01, 0);
    r.bits8(PLA, 0xd38a, 0x01, 0);
    r.bits16(PLA, 0xd398, 0x0100, 0);
    r.poner8(PLA, PLA_CRWECR, 0xc0);
    r.bits16(PLA, PLA_CONFIG34, 0x0008, 0);
    r.poner8(PLA, PLA_CRWECR, 0x00);
}

fn anotar_enlace_actual(r: &Ocp) {
    let mut v = r.leer16(PLA, 0xd398) & !0x8000;
    if r.leer16(PLA, PLA_PHYSTATUS) & 0x0002 != 0 {
        v |= 0x8000;
    }
    r.poner16(PLA, 0xd398, v | 0x0001);
}

fn control_de_flujo(r: &Ocp) {
    r.bits16(PLA, PLA_RCR, 0x0800, 0);
    r.bits16(PLA, PLA_CPCR, 0, 0x0001);
    r.poner16(USB, 0xd340, 0x8000 | 75);
    let mut fw = r.leer16(USB, 0xd334) & !0x0008;
    if r.leer16(PLA, 0xdc6a) & 0x8000 == 0 {
        fw |= 0x0100;
    }
    r.poner16(USB, 0xd334, fw);
    r.bits16(USB, 0xd4e8, 0, 0x0002);
}

fn iniciar_8153b(r: &Ocp, generacion: Gen, velocidad: Velocidad) -> Result<(), Fallo> {
    if matches!(generacion, Gen::G8156 | Gen::G8156B) {
        r.bits8(USB, 0xd26b, 0x01, 0);
        r.poner16(USB, 0xd32a, 0);
        r.bits16(USB, 0xcfee, 0, 0x0020);
        if generacion == Gen::G8156B {
            r.bits16(USB, 0xb460, 0, 0x0008);
        }
    }
    r.bits16(USB, 0xcfd8, 0x0001, 0);
    if generacion == Gen::G8156B {
        esperar_flash(r)?;
    }
    esperar_carga(r)?;
    phy_listo(r)?;
    r.bits16(USB, 0xb460, 0x0001, 0);
    r.poner16(USB, 0xcbfc, 4095);
    if generacion != Gen::G8153B {
        r.poner16(USB, 0xd4da, 500);
    }
    r.bits16(USB, 0xd80a, 0x0001, 0);
    r.bits16(USB, 0xd81a, 0x0001, 0);
    r.bits8(USB, 0xd80a, 0x30, 0);
    r.bits8(USB, 0xcfff, 0x81, 0);
    limpiar_avisos(r);
    if generacion == Gen::G8153B {
        anotar_enlace_actual(r);
    }
    if matches!(velocidad, Velocidad::Super | Velocidad::SuperPlus) {
        r.bits16(USB, 0xcfd8, 0, 0x0001);
    }
    if generacion == Gen::G8156B {
        control_de_flujo(r);
    }
    if matches!(generacion, Gen::G8156 | Gen::G8156B) {
        r.bits16(PLA, 0xe0cc, 0x4000, 0);
        anotar_enlace_actual(r);
    } else {
        r.bits16(PLA, 0xe0ca, 0, 0x8000);
    }
    agregacion_rx(r, 0);
    if generacion == Gen::G8156 {
        r.bits8(USB, 0xd4b4, 0, 0x02);
    }
    if generacion != Gen::G8153B {
        // Velocidad fija por MDIO, no por MMD.
        r.phy_bits(0xa5b4, 0x8000, 0);
    }
    poner_cero_los_contadores(r);
    r.estado("arrancar el RTL8153B/8156")
}

fn iniciar_8157(r: &Ocp, generacion: Gen) -> Result<(), Fallo> {
    r.bits8(USB, 0xcffe, 0, 0x08);
    r.bits8(USB, 0xd3ca, 0x01, 0);
    r.bits8(USB, 0xd26b, 0x01, 0);
    r.bits16(USB, 0xcfee, 0, 0x0020);
    r.bits16(USB, 0xb460, 0, 0x0008);
    r.bits16(USB, 0xcfd8, 0x0001, 0);
    esperar_carga(r)?;
    esperar_flash(r)?;
    phy_listo(r)?;
    r.cmd_bits(0xc2c0, 0x0004, 0x2000_0000, 0);
    r.bits8(USB, 0xcf04, 0x87, 0);
    r.bits16(USB, 0xd32a, 0x0300, 0);
    r.bits16(USB, 0xd334, 0, 0x0008);
    r.poner16(USB, 0xcbfc, 4095);
    r.poner16(USB, 0xd4da, 500);
    r.bits16(USB, 0xd80a, 0x0001, 0);
    r.bits16(USB, 0xd81a, 0x0001, 0);
    r.bits8(USB, 0xcfff, 0x02, 0);
    limpiar_avisos(r);
    control_de_flujo(r);
    r.bits8(PLA, 0xd3c8, 0x01, 0);
    r.bits16(PLA, 0xe0cc, 0x4000, 0);
    anotar_enlace_actual(r);
    // Descriptores de 16 bytes; el 8159 además cierra cada transferencia.
    agregacion_rx(r, 0x0400 | if generacion == Gen::G8159 { 0x0800 } else { 0 });
    r.cmd_bits(0x2300, 0x0000, 0x0000_0008, 0);
    r.bits8(USB, 0xd4ae, 0x02, 0);
    r.estado("arrancar el RTL8157/8159")?;
    let v = r.phy_leer(0xa5b4);
    if v == 0xffff {
        return Err(Fallo::protocolo("el PHY del RTL8157/8159 no contesta (registro 0xa5b4)"));
    }
    r.phy_poner(0xa5b4, v & !0x8000);
    poner_cero_los_contadores(r);
    r.estado("arrancar el RTL8157/8159")
}

pub fn iniciar(r: &Ocp, generacion: Gen, ver: u16, velocidad: Velocidad) -> Result<(), Fallo> {
    match generacion {
        Gen::G8152 => iniciar_8152(r, ver),
        Gen::G8153 => iniciar_8153(r, ver, velocidad),
        Gen::G8153B | Gen::G8156 | Gen::G8156B => iniciar_8153b(r, generacion, velocidad),
        Gen::G8157 | Gen::G8159 => iniciar_8157(r, generacion),
    }
}

/// Detiene el emisor y el receptor.
pub fn apagar_mac(r: &Ocp, generacion: Gen) -> Result<(), Fallo> {
    match generacion {
        Gen::G8157 | Gen::G8159 => r.bits8(PLA, PLA_CR, CR_EMISOR_RECEPTOR, 0),
        Gen::G8156 => {
            r.bits8(PLA, PLA_CR, 0x04, 0);
            r.bits16(USB, 0xd4b0, 0x0001, 0);
            r.bits16(USB, 0xd406, 0, 0x0008);
            r.bits8(PLA, PLA_CR, 0x08, 0);
            r.bits16(USB, 0xd4b0, 0, 0x0001);
            r.bits16(USB, 0xd406, 0x0008, 0);
        }
        _ => {
            r.poner8(PLA, PLA_CR, 0x10);
            r.esperar("el reinicio del MAC (CR)", 100_000, |r| r.leer8(PLA, PLA_CR) & 0x10 == 0)?;
        }
    }
    r.estado("parar el MAC")
}

fn reiniciar_colas_usb(r: &Ocp, generacion: Gen) {
    if generacion.nueva() {
        for (dir, bits) in [(0x2350, 2), (0x2360, 1), (0x2350, 1), (0x2450, 2), (0x2460, 1), (0x2450, 1)] {
            r.cmd_bits(dir, 0x0000, 0, bits);
        }
    } else {
        r.bits8(USB, 0xd4b0, 0x03, 0);
        r.bits8(USB, 0xd4b0, 0, 0x03);
    }
}

fn sin_teredo(r: &Ocp, generacion: Gen) {
    if generacion == Gen::G8153 || generacion == Gen::G8152 {
        r.bits16(PLA, 0xc0bc, 0x8000 | 0x00fe | 0x0001, 0);
    } else {
        r.poner8(PLA, 0xc0bc, 0xff);
    }
    r.poner16(PLA, 0xe428, 0x0010);
    r.poner16(PLA, 0xd2e8, 0);
    r.poner32(PLA, 0xd2cc, 0);
}

/// Deja de ser el chip «fuera de banda» y rearma su lista de memorias.
fn tomar_del_reposo(r: &Ocp, lista: bool) -> Result<(), Fallo> {
    r.bits8(PLA, 0xe84f, 0x80, 0);
    r.bits16(PLA, 0xe8de, 0x4000, 0);
    if lista {
        esperar_lista(r)?;
        r.bits16(PLA, 0xe8de, 0, 0x8000);
        esperar_lista(r)?;
    }
    Ok(())
}

pub fn esperar_lista(r: &Ocp) -> Result<(), Fallo> {
    r.esperar("la lista de memorias del MAC (OOB_CTRL)", 1_000_000, |r| r.leer8(PLA, 0xe84f) & 0x02 != 0)
}

fn memorias_8152(r: &Ocp, velocidad: Velocidad) -> Result<(), Fallo> {
    aldps(r, Gen::G8152, false);
    r.bits32(PLA, PLA_RCR, RCR_ACEPTA, 0);
    r.bits16(PLA, PLA_MISC_1, 0, RXDY_CERRADO);
    sin_teredo(r, Gen::G8152);
    r.poner8(PLA, PLA_CRWECR, 0);
    r.poner8(PLA, PLA_CR, 0);
    tomar_del_reposo(r, true)?;
    apagar_mac(r, Gen::G8152)?;
    r.poner32(PLA, 0xc0a0, 0x0008_0002);
    let (alto, bajo) = if velocidad == Velocidad::Completa { (0x60, 0x78) } else { (0x38, 0x48) };
    r.poner32(PLA, 0xc0a4, alto);
    r.poner32(PLA, 0xc0a8, bajo);
    r.poner32(PLA, 0xe618, 0x0040_0008);
    r.poner8(USB, 0xd40a, 0x03);
    r.poner32(USB, 0xd40c, 0x7a12_0180);
    r.poner32(USB, 0xd434, 0x0000_0101);
    r.poner16(PLA, PLA_RMS, 1522);
    r.bits16(PLA, 0xe610, 0, 0x0080);
    aldps(r, Gen::G8152, true);
    r.estado("preparar las memorias del RTL8152")
}

/// Vacía el MAC y reparte sus memorias para tramas de hasta `trama` bytes (con
/// cabecera, etiqueta y CRC).
pub fn memorias(r: &Ocp, generacion: Gen, ver: u16, velocidad: Velocidad, trama: u16) -> Result<(), Fallo> {
    if generacion == Gen::G8152 {
        return memorias_8152(r, velocidad);
    }
    if generacion == Gen::G8153 {
        r.escribir_bloque(USB, 0xd490, BYTES_SEIS, &[0; 8]);
    } else {
        r.bits16(USB, 0xcfd8, 0x0001, 0);
    }
    r.bits16(USB, 0xb460, 0x0001, 0);
    aldps(r, generacion, false);
    r.bits16(PLA, PLA_MISC_1, 0, RXDY_CERRADO);
    sin_teredo(r, generacion);
    r.bits32(PLA, PLA_RCR, RCR_ACEPTA, 0);
    apagar_mac(r, generacion)?;
    reiniciar_colas_usb(r, generacion);
    tomar_del_reposo(r, !generacion.rapida())?;
    r.poner16(PLA, PLA_RMS, trama);
    r.poner8(PLA, 0xe615, if generacion.nueva() { 255 } else { 192 });
    if generacion.rapida() {
        let primero = generacion == Gen::G8156;
        r.poner16(PLA, 0xc0a6, if primero { 1024 } else { 512 });
        r.poner16(PLA, 0xc0aa, if primero { 2048 } else { 1024 });
        r.poner16(PLA, 0xe618, 8);
        r.poner16(PLA, 0xe61a, 128);
        if primero {
            r.bits8(USB, 0xd4b4, 0, 0x02);
        }
        r.bits16(PLA, 0xc0a2, 0x0fff, 0x0008);
        r.bits16(PLA, 0xe0cc, 0x4000, 0);
        if !generacion.nueva() {
            r.bits16(USB, 0xd32a, 0x0300, 0);
        }
        r.poner32(USB, 0xd40c, 0x0060_0400);
    } else {
        r.bits16(PLA, 0xe610, 0, 0x0080);
        apagar_mac(r, generacion)?;
        r.poner32(PLA, 0xc0a0, 0x0008_0002);
        r.poner16(PLA, 0xc0a4, 0x00a0);
        r.poner16(PLA, 0xc0a8, 0x0110);
        r.poner32(PLA, 0xe618, 0x0100_0008);
        if generacion == Gen::G8153B {
            r.poner32(USB, 0xd40c, 0x0001_0001);
            r.bits16(PLA, 0xe0cc, 0x4000, 0);
        } else {
            r.bits8(PLA, 0xe90a, 0, 0x01);
            r.bits8(PLA, 0xe007, 0x80, 0);
            r.bits16(USB, 0xb426, 0x0002, 0);
        }
    }
    aldps(r, generacion, true);
    if generacion.nueva() {
        r.bits8(USB, 0xd378, 0, 0x80);
        r.bits16(USB, 0xcd06, 0x8000, 0);
    }
    if matches!(ver, 0x5c20 | 0x5c30) || matches!(generacion, Gen::G8156 | Gen::G8156B) {
        r.bits16(USB, 0xb460, 0, 0x0001);
    }
    if matches!(generacion, Gen::G8153B | Gen::G8156 | Gen::G8156B) {
        if matches!(velocidad, Velocidad::Super | Velocidad::SuperPlus) {
            r.bits16(USB, 0xcfd8, 0, 0x0001);
        }
    } else if generacion == Gen::G8153 {
        r.escribir_bloque(USB, 0xd490, BYTES_SEIS, &[0xff; 8]);
    }
    r.estado("preparar las memorias del MAC")
}
