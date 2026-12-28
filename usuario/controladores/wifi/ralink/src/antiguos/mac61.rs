//! Lo que RT2561/2661 (PCI) y RT2573 (USB) tienen igual: el mismo MAC en las
//! mismas direcciones, el mismo BBP y el mismo sintetizador. Cambian cómo se
//! llega a los registros (`Bus`), los descriptores y el firmware.

use controlador::Fallo;
use controlador::familias::wifi::{Acceso, Banda, Edca, Mac};
use mediatek_wifi::registros::Bus;

use super::tablas;
use super::{Erp, Filtrado, Sincronia, campo, palabra, plcp, Salida};

pub const MAC_CSR0: u32 = 0x3000;
pub const MAC_CSR1: u32 = 0x3004;
pub const MAC_CSR2: u32 = 0x3008;
pub const MAC_CSR4: u32 = 0x3010;
pub const MAC_CSR6: u32 = 0x3018;
pub const MAC_CSR8: u32 = 0x3020;
pub const MAC_CSR9: u32 = 0x3024;
pub const MAC_CSR10: u32 = 0x3028;
pub const MAC_CSR12: u32 = 0x3030;
pub const MAC_CSR13: u32 = 0x3034;
pub const TXRX_CSR0: u32 = 0x3040;
const TXRX_CSR1: u32 = 0x3044;
const TXRX_CSR4: u32 = 0x3050;
const TXRX_CSR5: u32 = 0x3054;
const TXRX_CSR7: u32 = 0x305c;
pub const TXRX_CSR9: u32 = 0x3064;
pub const TXRX_CSR10: u32 = 0x3068;
const TXRX_CSR15: u32 = 0x307c;
const PHY_CSR0: u32 = 0x3080;
pub const PHY_CSR1: u32 = 0x3084;
const PHY_CSR3: u32 = 0x308c;
const PHY_CSR4: u32 = 0x3090;
pub const PHY_CSR5: u32 = 0x3094;
pub const PHY_CSR6: u32 = 0x3098;
pub const PHY_CSR7: u32 = 0x309c;
const SEC_CSR0: u32 = 0x30a0;
const SEC_CSR1: u32 = 0x30a4;
const SEC_CSR5: u32 = 0x30b4;
pub const STA_CSR0: u32 = 0x30c0;

/// TSF, TBTT y generación de balizas en `TXRX_CSR9`.
const BALIZAS: u32 = 1 << 16 | 1 << 19 | 1 << 20;

fn esperar_libre(bus: &mut dyn Bus, registro: u32, ocupado: u32) -> bool {
    controlador::espera::hasta(10_000, || bus.leer(registro) & ocupado == 0)
}

pub fn bbp_escribir(bus: &mut dyn Bus, palabra: u8, valor: u8) {
    if esperar_libre(bus, PHY_CSR3, 1 << 16) {
        bus.escribir(PHY_CSR3, u32::from(valor) | u32::from(palabra) << 8 | 1 << 16);
    }
}

pub fn bbp_leer(bus: &mut dyn Bus, palabra: u8) -> u8 {
    if !esperar_libre(bus, PHY_CSR3, 1 << 16) {
        return 0xff;
    }
    bus.escribir(PHY_CSR3, u32::from(palabra) << 8 | 1 << 15 | 1 << 16);
    if !esperar_libre(bus, PHY_CSR3, 1 << 16) {
        return 0xff;
    }
    bus.leer(PHY_CSR3) as u8
}

/// Programa los cuatro registros del sintetizador, de `bits` cada uno, tres veces:
/// con el bit 2 de `RF3` apagado, puesto y apagado.
pub fn sintetizar(bus: &mut dyn Bus, bits: u32, [rf1, rf2, rf3, rf4]: [u32; 4], pausa_us: u32) {
    for bit in [0, 4, 0] {
        for v in [rf1, rf2, rf3 & !4 | bit, rf4] {
            if esperar_libre(bus, PHY_CSR4, 1 << 31) {
                bus.escribir(PHY_CSR4, v & 0x00ff_ffff | bits << 24 | 1 << 31);
            }
        }
        controlador::espera::pausa_us(pausa_us);
    }
}

pub fn energia(bus: &mut dyn Bus, despierto: bool) -> Result<(), Fallo> {
    let v = bus.leer(MAC_CSR12) & !0x06 | u32::from(!despierto) << 1 | u32::from(despierto) << 2;
    bus.escribir(MAC_CSR12, v);
    for _ in 0..100 {
        if (bus.leer(MAC_CSR12) >> 3 & 1 != 0) == despierto {
            return Ok(());
        }
        bus.escribir(MAC_CSR12, v);
        controlador::espera::pausa_ms(10);
    }
    Err(Fallo::plazo("que la radio cambie de estado de energía"))
}

/// Reinicia el MAC y el BBP y le dice que el equipo está listo.
pub fn reiniciar(bus: &mut dyn Bus) {
    bus.escribir(MAC_CSR1, 0x03);
    bus.cambiar(MAC_CSR1, 0x03, 0);
    bus.poner(MAC_CSR1, 0x04);
}

/// El arranque común del MAC. `ranuras` es el valor de `MAC_CSR10` de cada chip.
pub fn registros(bus: &mut dyn Bus, ranuras: u32) -> Result<(), Fallo> {
    // Números de secuencia del equipo, recibir y no enviar sin esperar.
    bus.cambiar(TXRX_CSR0, 1 << 16 | 1 << 26, 1 << 15);
    // Los registros del BBP que el chip escribe solo al enviar.
    for (n, v) in [0x9eaa_9eafu32, 0x8a8b_8c8d, 0x0085_8687].into_iter().enumerate() {
        bus.escribir(TXRX_CSR1 + 4 * n as u32, v);
    }
    // Cuánto dura un acuse a cada tasa OFDM.
    bus.escribir(TXRX_CSR7, 59 | 53 << 8 | 49 << 16 | 46 << 24);
    bus.escribir(TXRX_CSR7 + 4, 44 | 42 << 8 | 42 << 16 | 42 << 24);
    bus.cambiar(TXRX_CSR9, 0x001f_ffff, 0);
    bus.escribir(TXRX_CSR15, 0x0f);
    bus.cambiar(MAC_CSR6, 0x0fff, 0x0fff);
    bus.quitar(MAC_CSR9, 1 << 16);
    bus.escribir(MAC_CSR10, ranuras);
    energia(bus, true)
}

/// Sin cifrado en el chip y sin balizas grabadas.
pub fn limpiar(bus: &mut dyn Bus, balizas: u32) {
    for r in [SEC_CSR0, SEC_CSR1, SEC_CSR5] {
        bus.escribir(r, 0);
    }
    for n in 0..4 {
        bus.escribir(balizas + 0x100 * n, 0);
    }
    // Poner a cero las cuentas.
    for n in 0..3 {
        bus.leer(STA_CSR0 + 4 * n);
    }
}

/// Los valores de arranque del BBP y los que la fábrica dejó en la EEPROM.
pub fn arrancar_bbp(bus: &mut dyn Bus, tabla: &[(u8, u8)], eeprom: &[u8]) -> Result<(), Fallo> {
    let listo = controlador::espera::hasta(100_000, || !matches!(bbp_leer(bus, 0), 0 | 0xff));
    if !listo {
        return Err(Fallo::plazo("que conteste el BBP"));
    }
    for &(r, v) in tabla {
        bbp_escribir(bus, r, v);
    }
    for i in 0x13..0x23 {
        let p = palabra(eeprom, i);
        if p != 0 && p != 0xffff {
            bbp_escribir(bus, (p >> 8) as u8, p as u8);
        }
    }
    Ok(())
}

/// Los valores del selector de antenas de la banda, según haya amplificador
/// externo, y qué amplificador de potencia se enciende.
pub fn selector(bus: &mut dyn Bus, banda: Banda, externo: bool) {
    let cinco = banda == Banda::G5;
    let tabla = if cinco { &tablas::ANTENA_A } else { &tablas::ANTENA_BG };
    for &(r, v) in tabla {
        bbp_escribir(bus, r, v[usize::from(externo)]);
    }
    bus.cambiar(PHY_CSR0, 3 << 16, if cinco { 1 << 17 } else { 1 << 16 });
}

/// Los tres registros del BBP que eligen la antena: 3, 4 y 77.
pub struct Antena {
    pub r3: u8,
    pub r4: u8,
    pub r77: u8,
}

impl Antena {
    pub fn leer(bus: &mut dyn Bus) -> Antena {
        Antena { r3: bbp_leer(bus, 3), r4: bbp_leer(bus, 4), r77: bbp_leer(bus, 77) }
    }

    /// Varias antenas a la vez.
    pub fn multiple(&mut self, si: bool) {
        self.r3 = self.r3 & !0x01 | u8::from(si);
    }

    /// 1 una fija, 2 que elija el chip.
    pub fn control(&mut self, c: u8) {
        self.r4 = self.r4 & !0x03 | c;
    }

    pub fn fin_de_trama(&mut self, si: bool) {
        self.r4 = self.r4 & !0x20 | u8::from(si) << 5;
    }

    pub fn fija(&mut self, cual: u8) {
        self.r77 = self.r77 & !0x03 | cual;
    }

    pub fn escribir(&self, bus: &mut dyn Bus) {
        bbp_escribir(bus, 77, self.r77);
        bbp_escribir(bus, 3, self.r3);
        bbp_escribir(bus, 4, self.r4);
    }
}

/// Los registros de dirección piden además qué bits comparar.
pub fn direccion(bus: &mut dyn Bus, m: &Mac) {
    bus.escribir(MAC_CSR2, u32::from_le_bytes([m[0], m[1], m[2], m[3]]));
    bus.escribir(MAC_CSR2 + 4, u32::from(u16::from_le_bytes([m[4], m[5]])) | 0xff << 16);
}

pub fn bssid(bus: &mut dyn Bus, m: &Mac) {
    bus.escribir(MAC_CSR4, u32::from_le_bytes([m[0], m[1], m[2], m[3]]));
    bus.escribir(MAC_CSR4 + 4, u32::from(u16::from_le_bytes([m[4], m[5]])) | 3 << 16);
}

pub fn sincronizar(bus: &mut dyn Bus, como: Sincronia) {
    let seguir = u32::from(como != Sincronia::Ninguna);
    bus.cambiar(TXRX_CSR9, 0x000f_0000, seguir << 16 | como.codigo() << 17 | seguir << 19);
}

pub fn erp(bus: &mut dyn Bus, e: &Erp) {
    // Plazo del acuse y desplazamiento del TSF.
    bus.cambiar(TXRX_CSR0, 0x7fff, 0x32 | 24 << 9);
    bus.cambiar(TXRX_CSR4, 1 << 18, 1 << 17 | u32::from(e.preambulo_corto) << 18);
    bus.escribir(TXRX_CSR5, e.basicas);
    bus.cambiar(TXRX_CSR9, 0xffff, u32::from(e.intervalo.clamp(1, 4095)) * 16);
    let ranura = if e.ranura_corta { 9 } else { 20 };
    let (sifs, difs) = (10, 10 + 2 * ranura);
    bus.cambiar(MAC_CSR9, 0xff, ranura);
    bus.escribir(MAC_CSR8, sifs | 3 << 8 | (sifs + difs + 38 * 80 / 10) << 16);
    // Reintentos OFDM bajando de a una tasa; 4 de trama larga y 7 de corta.
    bus.cambiar(TXRX_CSR4, 0xfff8_0000, 1 << 19 | 4 << 24 | 7 << 28);
}

pub fn filtrar(bus: &mut dyn Bus, f: &Filtrado) {
    let v = u32::from(!f.fcs_mal) << 17
        | u32::from(!f.fcs_mal) << 18
        | u32::from(!f.control) << 19
        | u32::from(!f.monitor) << 20
        | u32::from(!f.monitor && !f.punto) << 21
        | 1 << 22
        | u32::from(!f.grupos) << 23
        | u32::from(!f.monitor && !f.control) << 25;
    bus.cambiar(TXRX_CSR0, 0x03ff_0000, v);
}

/// La cola del chip de cada categoría: 0 voz, 1 video, 2 normal y 3 de fondo.
pub fn cola_de(a: Acceso) -> usize {
    3 - (a as usize).min(3)
}

/// El exponente de una ventana de contienda `2^n - 1`.
fn exponente(v: u16) -> u32 {
    u32::from(v.saturating_add(1)).max(2).ilog2().min(15)
}

/// Los parámetros por categoría: `AIFSN`, `CWMIN` y `CWMAX` van seguidos desde
/// `contienda` y los dos de `TXOP` desde `txop`.
pub fn edca(bus: &mut dyn Bus, e: &[Edca; 4], contienda: u32, txop: u32) {
    let (mut aifs, mut minimo, mut maximo, mut duracion) = (0, 0, 0, [0u32; 2]);
    for acceso in Acceso::TODOS {
        let c = cola_de(acceso);
        let p = &e[acceso as usize];
        aifs |= u32::from(p.aifsn.min(15)) << (4 * c);
        minimo |= exponente(p.cw_min) << (4 * c);
        maximo |= exponente(p.cw_max) << (4 * c);
        duracion[c / 2] |= u32::from(p.txop) << (16 * (c % 2));
    }
    bus.escribir(contienda, aifs);
    bus.escribir(contienda + 4, minimo);
    bus.escribir(contienda + 8, maximo);
    bus.escribir(txop, duracion[0]);
    bus.escribir(txop + 4, duracion[1]);
}

/// Las palabras 0 a 2 de un descriptor de envío, sin los bits propios de cada
/// chip (bit 0 de la 0 y bits 29 a 31 de la 1).
pub fn palabras(s: &Salida<'_>, cola: u32) -> [u32; 3] {
    let p = plcp(s.trama.len(), s.tasa, s.preambulo_corto);
    // Válido, acuse, hora, OFDM y largo.
    let w0 = 2
        | u32::from(s.acuse) << 3
        | u32::from(s.hora) << 4
        | u32::from(p.ofdm) << 5
        | (s.trama.len() as u32) << 16;
    let w1 = cola
        | u32::from(s.edca.aifsn.min(15)) << 4
        | exponente(s.edca.cw_min) << 8
        | exponente(s.edca.cw_max) << 12
        // El número de secuencia del chip.
        | u32::from(s.hora) << 28;
    let w2 = u32::from(p.senal) | u32::from(p.servicio) << 8 | u32::from(p.bajo) << 16 | u32::from(p.alto) << 24;
    [w0, w1, w2]
}

/// Lo que hay que restar a la señal cruda por el amplificador externo y la
/// corrección grabada de la banda.
pub fn resta_de_senal(eeprom: &[u8], banda: Banda, externo: bool) -> i32 {
    let v = palabra(eeprom, if banda == Banda::G5 { 0x4e } else { 0x4d });
    let v = if v == 0xffff { 0 } else { v as u8 as i8 };
    let corrige = if (-10..=10).contains(&v) { i32::from(v) } else { 0 };
    if externo { 14 - corrige } else { -corrige }
}

/// La señal de una recibida a partir de su palabra 1: el escalón del amplificador
/// (`lna`) y la ganancia automática, más lo que pida 5 GHz (`extra` por escalón).
pub fn senal(w1: u32, resta: i32, extra: [i32; 4]) -> i8 {
    let lna = campo(w1, 13, 2);
    let base = match lna {
        3 => 90,
        2 => 74,
        1 => 64,
        _ => return -95,
    };
    let resta = resta + base + extra[lna as usize & 3];
    (campo(w1, 8, 5) as i32 * 2 - resta).clamp(-127, 0) as i8
}

/// La potencia grabada del canal `numero`: un byte por canal, los de 2.4 GHz desde
/// la palabra `0x23` y los de 5 GHz, en el orden de la tabla, desde la `0x31`.
pub fn potencia(eeprom: &[u8], numero: u8) -> u8 {
    let donde = if numero <= 14 {
        0x23 * 2 + usize::from(numero.saturating_sub(1))
    } else {
        0x31 * 2 + tablas::RF61.iter().filter(|c| c.0 > 14 && c.0 < numero).count()
    };
    match eeprom.get(donde).copied() {
        Some(v) if v <= 31 => v,
        _ => 24,
    }
}

/// `RF3` y `RF4` de un canal con la potencia y el desvío de frecuencia grabado.
pub fn ajustar(eeprom: &[u8], [rf1, rf2, rf3, rf4]: [u32; 4], potencia: u8) -> [u32; 4] {
    let desvio = u32::from(palabra(eeprom, 0x2f) & 0x00ff);
    let desvio = if desvio == 0xff { 0 } else { desvio & 0x3f };
    [rf1, rf2, rf3 & !(0x1f << 9) | u32::from(potencia) << 9, rf4 & !(0x3f << 12) | desvio << 12]
}

pub fn parar_balizas(bus: &mut dyn Bus) {
    bus.quitar(TXRX_CSR9, BALIZAS);
}

/// Empieza a repetir la baliza ya escrita en la memoria del chip.
pub fn repetir_balizas(bus: &mut dyn Bus) {
    bus.escribir(TXRX_CSR10, 0x0000_1008);
    bus.poner(TXRX_CSR9, BALIZAS);
}
