//! Los parches `rtl_nic/*.fw`: código para el MAC (`PLA`), para la parte `USB`
//! y para el PHY. El chip funciona sin ellos, con los errores de fábrica.
//!
//! Formato: 32 bytes de SHA-256 de todo lo que sigue, 32 de versión y bloques
//! `{tipo u32, largo u32, …}` alineados a 8, en little-endian. El archivo entero
//! se revisa antes de escribir nada.

use red_usb::preludio::*;

use crate::ocp::{Ocp, PLA, USB};

const CABECERA: usize = 64;

const FIN: u32 = 0;
const PLA_MAC: u32 = 1;
const USB_MAC: u32 = 2;
const PHY_ABRIR: u32 = 3;
const PHY_CERRAR: u32 = 4;
const PHY_NC: u32 = 5;
const PHY_ARREGLO: u32 = 6;
const PHY_UNION_PRIMERO: u32 = 7;
const PHY_UNION_ULTIMO: u32 = 12;
const PHY_RAPIDO: u32 = 13;
const PHY_VERSION: u32 = 14;

const PATCH_CMD: u16 = 0xb820;
const PATCH_ESTADO: u16 = 0xb800;
const CANDADO: u16 = 0xb82e;
const VERSION_PHY: u16 = 0x801e;
const BP0: u16 = 0xfc28;
const BP_BASE: u16 = 0xfc26;

#[derive(Clone, Copy)]
struct Bloque<'a> {
    tipo: u32,
    d: &'a [u8],
}

impl Bloque<'_> {
    fn u16(&self, en: usize) -> u16 {
        le16(self.d, en).unwrap_or(0)
    }

    fn byte(&self, en: usize) -> u8 {
        self.d.get(en).copied().unwrap_or(0)
    }

    /// Los datos que siguen al texto, desde el desplazamiento del campo 8.
    fn datos(&self) -> &[u8] {
        self.d.get(usize::from(self.u16(8))..).unwrap_or(&[])
    }

    /// Largo y campos que hacen falta para aplicarlo sin salirse.
    fn sirve(&self) -> bool {
        let n = self.d.len();
        let datos = |minimo: usize, multiplo: usize| {
            let desde = usize::from(self.u16(8));
            n >= minimo && desde >= minimo && desde <= n && (n - desde).is_multiple_of(multiplo)
        };
        match self.tipo {
            PLA_MAC | USB_MAC => datos(63, 4) && self.u16(22) <= 16 && !self.datos().is_empty(),
            PHY_ABRIR => n == 16 && self.u16(8) != 0 && self.u16(10) != 0,
            PHY_CERRAR => n == 8,
            PHY_NC => datos(40, 2) && self.u16(30) <= 4,
            PHY_ARREGLO => n == 16 && self.u16(12) <= 3,
            PHY_UNION_PRIMERO..=PHY_UNION_ULTIMO => datos(58, 2) && self.byte(56) <= 2 && self.byte(57) <= 8,
            PHY_RAPIDO => datos(16, 4),
            PHY_VERSION => n == 16,
            _ => true,
        }
    }
}

pub struct Parche {
    pub nombre: &'static str,
    datos: Vec<u8>,
}

impl Parche {
    /// Comprueba la suma y la forma de todos los bloques.
    pub fn nuevo(nombre: &'static str, datos: Vec<u8>) -> Result<Parche, Fallo> {
        let mal = |que: String| Fallo::protocolo(format!("{}: {}", nombre, que));
        let (Some(suma), Some(resto)) = (datos.get(..32), datos.get(32..)) else {
            return Err(mal(String::from("es más corto que su cabecera")));
        };
        if datos.len() < CABECERA || cripto::sha256(resto)[..] != *suma {
            return Err(mal(String::from("la suma SHA-256 no coincide")));
        }
        let parche = Parche { nombre, datos };
        let mut abierto = false;
        let mut pos = CABECERA;
        while pos < parche.datos.len() {
            let Some(b) = parche.bloque(pos) else {
                return Err(mal(format!("bloque cortado en {:#x}", pos)));
            };
            if !b.sirve() {
                return Err(mal(format!("bloque de tipo {} mal formado en {:#x}", b.tipo, pos)));
            }
            match b.tipo {
                FIN => break,
                PHY_ABRIR if !abierto => abierto = true,
                PHY_CERRAR if abierto => abierto = false,
                PHY_ABRIR | PHY_CERRAR => return Err(mal(String::from("abre y cierra el PHY fuera de orden"))),
                _ => {}
            }
            pos = pos.saturating_add(b.d.len().next_multiple_of(8));
        }
        if abierto {
            return Err(mal(String::from("deja el PHY abierto")));
        }
        Ok(parche)
    }

    fn bloque(&self, pos: usize) -> Option<Bloque<'_>> {
        let tipo = le32(&self.datos, pos)?;
        let largo = le32(&self.datos, pos.checked_add(4)?)? as usize;
        if largo < 8 {
            return None;
        }
        Some(Bloque { tipo, d: self.datos.get(pos..pos.checked_add(largo)?)? })
    }

    pub fn version(&self) -> String {
        let v = self.datos.get(32..CABECERA).unwrap_or(&[]);
        let v = v.split(|&b| b == 0).next().unwrap_or(&[]);
        String::from_utf8_lossy(v).into_owned()
    }

    /// Escribe todos los bloques. `ver` es la versión del chip.
    pub fn aplicar(&self, r: &Ocp, ver: u16) -> Result<(), Fallo> {
        antes(r, ver)?;
        let mut pos = CABECERA;
        let mut llave = 0u16;
        // Un bloque de versión deja sin efecto el parche del PHY que ya está.
        let mut phy = true;
        while let Some(b) = self.bloque(pos) {
            match b.tipo {
                FIN => break,
                PLA_MAC => mac(r, ver, &b, PLA)?,
                USB_MAC => mac(r, ver, &b, USB)?,
                PHY_ABRIR if phy => {
                    pedir_parche(r)?;
                    llave = b.u16(8);
                    r.sram_poner(llave, b.u16(10));
                    r.sram_poner(CANDADO, 0x0001);
                }
                PHY_CERRAR if phy && llave != 0 => {
                    r.sram_poner(0x0000, 0x0000);
                    r.phy_bits(CANDADO, 0x0001, 0);
                    r.sram_poner(llave, 0x0000);
                    soltar_parche(r)?;
                    llave = 0;
                }
                PHY_NC => nc(r, &b),
                PHY_VERSION => {
                    let (dir, nueva) = (b.u16(8), b.u16(10));
                    phy = r.sram_leer(dir) < nueva;
                    if phy {
                        r.sram_poner(dir, nueva);
                    }
                }
                PHY_UNION_PRIMERO..=PHY_UNION_ULTIMO if phy => union(r, &b),
                PHY_ARREGLO if phy => {
                    let (dir, v) = (b.u16(8), b.u16(10));
                    let antes = r.phy_leer(dir);
                    r.phy_poner(
                        dir,
                        match b.u16(12) {
                            0 => antes & v,
                            1 => antes | v,
                            2 => antes & !v,
                            _ => antes ^ v,
                        },
                    );
                }
                PHY_RAPIDO => rapido(r, &b)?,
                _ => {}
            }
            r.estado(&format!("{}: bloque de tipo {} en {:#x}", self.nombre, b.tipo, pos))?;
            pos = pos.saturating_add(b.d.len().next_multiple_of(8));
        }
        despues(r, ver);
        r.estado(&format!("{}: ajustes tras el parche", self.nombre))
    }
}

/// Pide al PHY que pare su microcontrolador para parcharlo.
fn pedir_parche(r: &Ocp) -> Result<(), Fallo> {
    r.phy_bits(PATCH_CMD, 0, 0x0010);
    let listo = r.esperar("el PHY listo para su parche", 5_000_000, |r| r.phy_leer(PATCH_ESTADO) & 0x0040 != 0);
    if listo.is_err() {
        r.phy_bits(PATCH_CMD, 0x0010, 0);
    }
    listo
}

fn soltar_parche(r: &Ocp) -> Result<(), Fallo> {
    r.phy_bits(PATCH_CMD, 0x0010, 0);
    r.esperar("el PHY en marcha tras su parche", 5_000_000, |r| r.phy_leer(PATCH_ESTADO) & 0x0040 == 0)
}

/// Quita los puntos de parada antes de cambiar el código de un bloque.
fn quitar_paradas(r: &Ocp, ver: u16, tipo: u16) {
    let cuantas: usize = match ver {
        // 8152 y 0x4800.
        0x4800 | 0x4c00 | 0x4c10 => 8,
        0x5c00..=0x5c30 => {
            r.poner8(tipo, 0xfc38, 0);
            8
        }
        // 8153B y 8156: la parte USB tiene 16.
        0x6000 | 0x6010 | 0x7020..=0x7420 => {
            if tipo == USB {
                r.poner16(USB, 0xfc48, 0);
                16
            } else {
                r.poner8(tipo, 0xfc38, 0);
                8
            }
        }
        _ => {
            r.poner16(tipo, 0xfc48, 0);
            16
        }
    };
    let ceros = [0u8; 32];
    r.escribir_bloque(tipo, BP0, 0x00ff, ceros.get(..cuantas * 2).unwrap_or(&[]));
    espera::pausa_ms(3);
    r.poner16(tipo, BP_BASE, 0);
}

fn mac(r: &Ocp, ver: u16, b: &Bloque<'_>, tipo: u16) -> Result<(), Fallo> {
    let (version_reg, version) = (b.u16(60), b.byte(62));
    if version_reg != 0 && r.leer8(USB, version_reg) >= version {
        return Ok(());
    }
    quitar_paradas(r, ver, tipo);
    if ver == 0x5c10 && tipo == PLA && r.leer16(PLA, 0xd38e) & 0x0001 == 0 {
        r.poner16(PLA, 0xd38c, 0x0082);
        r.poner16(PLA, 0xd38e, 0x0082);
    }
    let (destino, codigo) = (b.u16(10), b.datos());
    if !destino.is_multiple_of(4) || usize::from(destino) + codigo.len() > 0xffff {
        return Err(Fallo::protocolo(format!("el código del parche no cabe desde {:#06x}", destino)));
    }
    r.escribir_bloque(tipo, destino, 0x00ff, codigo);
    r.poner16(tipo, b.u16(12), b.u16(14));
    let paradas = (usize::from(b.u16(22)) * 2).next_multiple_of(4);
    let inicio = b.u16(20);
    if paradas != 0 {
        r.escribir_bloque(tipo, inicio, 0x00ff, b.d.get(24..24 + paradas).unwrap_or(&[]));
    }
    if b.u16(16) != 0 {
        r.poner16(tipo, b.u16(16), b.u16(18));
    }
    if version_reg != 0 {
        r.poner8(USB, version_reg, version);
    }
    Ok(())
}

fn palabras(r: &Ocp, destino: u16, datos: &[u8]) {
    r.phy_poner(0xa436, destino);
    for p in datos.chunks_exact(2) {
        r.phy_poner(0xa438, u16::from_le_bytes([p[0], p[1]]));
    }
}

fn nc(r: &Ocp, b: &Bloque<'_>) {
    let modo = b.u16(20);
    r.sram_poner(modo, b.u16(22));
    r.sram_poner(b.u16(12), b.u16(14));
    palabras(r, b.u16(10), b.datos());
    r.sram_poner(b.u16(16), b.u16(18));
    let mut donde = b.u16(28);
    for i in 0..usize::from(b.u16(30)).min(4) {
        r.sram_poner(donde, b.u16(32 + 2 * i));
        donde = donde.wrapping_add(2);
    }
    r.sram_poner(modo, b.u16(24));
}

fn union(r: &Ocp, b: &Bloque<'_>) {
    for i in 0..usize::from(b.byte(56)).min(2) {
        r.sram_poner(b.u16(12 + 4 * i), b.u16(14 + 4 * i));
    }
    palabras(r, b.u16(10), b.datos());
    let n = usize::from(b.byte(57)).min(8);
    for i in 0..n {
        r.sram_poner(b.u16(20 + 4 * i), b.u16(22 + 4 * i));
    }
    if n != 0 && b.u16(52) != 0 {
        r.sram_poner(b.u16(52), b.u16(54));
    }
}

/// El código del PHY por el USB, en tramos de 2 KiB.
fn rapido(r: &Ocp, b: &Bloque<'_>) -> Result<(), Fallo> {
    if r.sram_leer(VERSION_PHY) >= b.u16(10) {
        return Ok(());
    }
    pedir_parche(r)?;
    let destino = b.u16(12);
    let mut bien = Ok(());
    for tramo in b.datos().chunks(2048) {
        r.bits16(USB, 0xd284, 0, 0x0004 | 0x0040);
        r.escribir_bloque(USB, destino, 0x00ff, tramo);
        r.bits16(PLA, 0xdc6a, 0, 0x0010);
        bien = r.esperar("un tramo del código del PHY", 1_000_000, |r| r.leer16(PLA, 0xdc6a) & 0x0010 == 0);
        if bien.is_err() {
            break;
        }
    }
    soltar_parche(r)?;
    bien
}

/// Lo que cada versión necesita quieto antes de su parche.
fn antes(r: &Ocp, ver: u16) -> Result<(), Fallo> {
    match ver {
        0x5c10 | 0x5c20 => {
            // El temporizador de vigilancia tarda hasta 104 ms en soltar.
            r.esperar("el temporizador de vigilancia", 300_000, |r| r.leer8(USB, 0xe404) & 0x01 == 0)?;
            if ver == 0x5c20 {
                r.bits16(USB, 0xcfca, 0x4000, 0);
            }
        }
        0x6010 | 0x6400 => r.poner16(USB, 0xd340, 0x8000 | 125),
        _ => {}
    }
    r.estado("preparar el parche")
}

fn despues(r: &Ocp, ver: u16) {
    match ver {
        0x5c10 => {
            if r.leer8(USB, 0xcfef) & 0x01 != 0 {
                r.poner16(USB, 0xfc30, 0x1578);
            }
            r.poner16(PLA, 0xd388, 36000 / 16);
        }
        0x5c20 => {
            if r.leer8(USB, 0xcfef) & 0x01 != 0 {
                r.bits16(PLA, 0xfc38, 0, 0x0001);
            }
            r.poner16(PLA, 0xd388, 36000 / 16);
            r.poner16(PLA, 0xd398, 0x0080 | 4);
            r.bits16(USB, 0xcfca, 0, 0x4000);
            r.bits8(USB, 0xb41e, 0, 0x03);
        }
        0x5c30 => {
            r.bits8(USB, 0xb41e, 0, 0x03);
            r.bits16(USB, 0xcfcc, 0, 0x0200);
        }
        0x6010 => {
            if r.leer8(USB, 0xd81f) & 0x04 != 0 {
                r.bits16(PLA, 0xfc38, 0, 0x0001);
            }
            r.bits16(USB, 0xd334, 0, 0x0002);
            r.bits16(USB, 0xd4e8, 0, 0x0002);
            r.bits16(USB, 0xcfcc, 0, 0x0200);
        }
        0x6400 => {
            r.bits16(USB, 0xd334, 0, 0x0100);
            r.bits16(USB, 0xd4e8, 0, 0x0002);
        }
        0x7030 => {
            r.bits16(USB, 0xcfcc, 0, 0x0200);
            r.poner32(USB, 0xd480, 0x4026_840e);
            r.poner32(USB, 0xd480, 0x4001_acc9);
        }
        _ => {}
    }
}

/// El parche que le toca a cada versión.
pub fn nombre(ver: u16) -> Option<&'static str> {
    Some(match ver {
        0x5c10 => "rtl_nic/rtl8153a-2.fw",
        0x5c20 => "rtl_nic/rtl8153a-3.fw",
        0x5c30 => "rtl_nic/rtl8153a-4.fw",
        0x6010 => "rtl_nic/rtl8153b-2.fw",
        0x6400 => "rtl_nic/rtl8153c-1.fw",
        0x7030 => "rtl_nic/rtl8156a-2.fw",
        0x7410 | 0x7420 => "rtl_nic/rtl8156b-2.fw",
        0x1030 => "rtl_nic/rtl8157-1.fw",
        0x2020 => "rtl_nic/rtl8159-1.fw",
        _ => return None,
    })
}
