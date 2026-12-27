//! El VBT (Video BIOS Table) de Intel: qué hay en cada puerto, cómo son el panel
//! de la máquina y su luz, y algunos datos de la placa. Sale del OpRegion o de
//! la sombra de la ROM de video. Un bloque dañado se ignora; con bytes
//! arbitrarios nunca hay pánico. Fuentes: I-089.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::{Memoria, Recurso};
use controlador::{Con, Fallo};
use pantalla::interfaz::Modo;

use crate::opregion::OpRegion;

/// La sombra de la ROM de video en la memoria baja.
const SOMBRA: u64 = 0xc0000;
const SOMBRA_LARGO: usize = 128 * 1024;

mod bloque {
    pub const GENERALES: u8 = 1;
    pub const PUERTOS: u8 = 2;
    pub const PSR: u8 = 9;
    pub const SDVO_OPCIONES: u8 = 22;
    pub const SDVO_TIEMPOS: u8 = 23;
    pub const EDP: u8 = 27;
    pub const LFP_OPCIONES: u8 = 40;
    pub const LFP_PUNTEROS: u8 = 41;
    pub const LFP_DATOS: u8 = 42;
    pub const LFP_LUZ: u8 = 43;
    pub const MIPI_SECUENCIA: u8 = 53;
    pub const TIEMPOS_GENERICOS: u8 = 58;
}

/// Bits de `Hijo::tipo`.
pub mod tipo {
    pub const ANALOGICO: u16 = 1 << 0;
    pub const DIGITAL: u16 = 1 << 1;
    pub const DISPLAYPORT: u16 = 1 << 2;
    pub const TMDS: u16 = 1 << 4;
    pub const LVDS: u16 = 1 << 5;
    pub const DOS_CANALES: u16 = 1 << 8;
    pub const MIPI: u16 = 1 << 10;
    pub const NO_HDMI: u16 = 1 << 11;
    pub const INTERNO: u16 = 1 << 12;
}

/// Valores de `Hijo::puerto_dvo` (desde BDB 155).
pub mod dvo {
    pub const HDMIA: u8 = 0;
    pub const HDMIB: u8 = 1;
    pub const HDMIC: u8 = 2;
    pub const HDMID: u8 = 3;
    pub const LVDS: u8 = 4;
    pub const TV: u8 = 5;
    pub const CRT: u8 = 6;
    pub const DPB: u8 = 7;
    pub const DPC: u8 = 8;
    pub const DPD: u8 = 9;
    pub const DPA: u8 = 10;
    pub const DPE: u8 = 11;
    pub const HDMIE: u8 = 12;
}

/// La letra del puerto (0 = A) de un `puerto_dvo`; `None` si no es de un puerto digital ni CRT.
pub fn letra(puerto_dvo: u8) -> Option<u8> {
    Some(match puerto_dvo {
        dvo::HDMIA | dvo::DPA => 0,
        dvo::HDMIB | dvo::DPB => 1,
        dvo::HDMIC | dvo::DPC => 2,
        dvo::HDMID | dvo::DPD => 3,
        dvo::HDMIE | dvo::DPE | dvo::CRT => 4,
        13 | 14 => 5,
        15 | 16 => 6,
        17 | 18 => 7,
        19 | 20 => 8,
        _ => return None,
    })
}

/// La tabla de pines y canales AUX del VBT según la plataforma.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pines {
    /// Gen 4 a 9 (sin CNP) y DG1: el VBT dice el par de GMBUS tal cual.
    Directo,
    /// PCH Cannon Point.
    Cnp,
    /// PCH Ice Lake en adelante (Tiger Lake).
    Icp,
    /// Skylake o Kaby Lake con PCH Tiger Point.
    SklTgp,
    /// Rocket Lake con PCH Tiger Point.
    RklTgp,
    AdlS,
    /// Alder Lake P y lo posterior.
    AdlP,
}

impl Pines {
    /// El par de GMBUS que corresponde al `pin_ddc` del VBT.
    pub fn gmbus(self, pin_ddc: u8) -> Option<u8> {
        // (par de GMBUS, valor en el VBT)
        let tabla: &[(u8, u8)] = match self {
            Pines::Directo => return (pin_ddc != 0).then_some(pin_ddc),
            Pines::Cnp => &[(1, 1), (2, 2), (4, 3), (3, 4)],
            Pines::Icp => &[(1, 1), (2, 2), (3, 3), (9, 4), (10, 5), (11, 6), (12, 7), (13, 8), (14, 9)],
            Pines::SklTgp => &[(2, 1), (9, 2), (10, 3)],
            Pines::RklTgp => &[(1, 1), (2, 2), (9, 3), (10, 4)],
            Pines::AdlS => &[(1, 1), (9, 2), (10, 3), (11, 4), (12, 5)],
            Pines::AdlP => &[(1, 1), (2, 2), (9, 3), (10, 4), (11, 5), (12, 6)],
        };
        tabla.iter().find(|(_, v)| *v == pin_ddc).map(|(p, _)| *p)
    }

    /// El canal AUX de `Hijo::aux`, como número del registro del canal en el
    /// bloque de la pantalla (0 = A, 1 = B…). No siempre es la letra del VBT:
    /// en Tiger Lake y después, 3 a 8 son los canales USB-C 1 a 6, y en Alder
    /// Lake P los D y E del VBT pasan al 7 y al 8.
    pub fn aux(self, valor: u8) -> Option<u8> {
        let n = match valor {
            0x40 => 0,
            0x10 => 1,
            0x20 => 2,
            0x30 => 3,
            0x50 => 4,
            0x60 => 5,
            0x70 => 6,
            0x80 => 7,
            0x90 => 8,
            _ => return None,
        };
        match self {
            // RKL y DG1: C y D del VBT son USB-C 1 y 2.
            Pines::RklTgp => (n < 4).then(|| if n < 2 { n } else { n + 1 }),
            // ADL-S: B a E del VBT son USB-C 1 a 4.
            Pines::AdlS => (n < 5).then(|| if n == 0 { 0 } else { n + 2 }),
            Pines::AdlP => Some(match n {
                0..=2 => n,
                3 | 4 => n + 4,
                _ => n - 2,
            }),
            _ => Some(n),
        }
    }
}

/// Un puerto de la máquina, como lo describe el VBT.
#[derive(Clone, Debug)]
pub struct Hijo {
    pub manija: u16,
    /// Bits de `tipo`.
    pub tipo: u16,
    pub puerto_dvo: u8,
    pub pin_i2c: u8,
    /// Dirección I²C del codificador SDVO (0x70 o 0x72, en 8 bits).
    pub esclavo: u8,
    pub pin_ddc: u8,
    pub cableado_dvo: u8,
    /// El canal AUX como viene (ver `Pines::aux`); 0 si no dice.
    pub aux: u8,
    pub carriles_invertidos: bool,
    pub hpd_invertido: bool,
    pub lspcon: bool,
    pub iboost: bool,
    pub iboost_dp: u8,
    pub iboost_hdmi: u8,
    /// Nivel del adaptador de HDMI (tabla de ajustes eléctricos).
    pub nivel_hdmi: u8,
    /// Código de la tasa máxima de HDMI (BDB 204+).
    pub tasa_hdmi: u8,
    /// Código de la tasa máxima de DisplayPort (BDB 216+).
    pub tasa_dp: u8,
    pub usb_c: bool,
    pub tbt: bool,
}

impl Hijo {
    pub fn es_crt(&self) -> bool {
        self.tipo & tipo::ANALOGICO != 0
    }
    pub fn es_dvi(&self) -> bool {
        self.tipo & tipo::TMDS != 0
    }
    pub fn es_hdmi(&self) -> bool {
        self.es_dvi() && self.tipo & tipo::NO_HDMI == 0
    }
    pub fn es_dp(&self) -> bool {
        self.tipo & tipo::DISPLAYPORT != 0
    }
    pub fn es_edp(&self) -> bool {
        self.es_dp() && self.tipo & tipo::INTERNO != 0
    }
    pub fn es_dsi(&self) -> bool {
        self.tipo & tipo::MIPI != 0
    }
    pub fn es_lvds(&self) -> bool {
        self.tipo & tipo::LVDS != 0 && self.tipo & tipo::INTERNO != 0
    }
    /// Detrás de este puerto hay un codificador SDVO externo (gen 3 a 7).
    pub fn es_sdvo(&self) -> bool {
        matches!(self.esclavo, 0x70 | 0x72) && matches!(self.puerto_dvo, 1 | 2)
    }
    pub fn letra(&self) -> Option<u8> {
        letra(self.puerto_dvo)
    }
}

/// Lo que dice el bloque de datos generales.
#[derive(Clone, Copy, Debug)]
pub struct Generales {
    pub tv: bool,
    /// Solo fiable desde BDB 155 en Haswell, Broadwell y Valleyview.
    pub crt: bool,
    /// El panel LVDS usa reloj ensanchado.
    pub ssc: bool,
    /// Referencia del SSC: la alternativa en vez de la normal.
    pub ssc_alterna: bool,
    pub modo_reloj: bool,
    pub fdi_rx_invertido: bool,
    pub girado_180: bool,
}

/// Lo de un panel eDP: lo que dura cada paso de su secuencia (en 100 µs) y su enlace.
#[derive(Clone, Copy, Debug, Default)]
pub struct PanelEdp {
    /// Bits por píxel (18, 24 o 30), o 0.
    pub bpp: u8,
    /// Reloj de símbolo en kHz (162 000, 270 000, 540 000), o 0.
    pub tasa_khz: u32,
    /// 1, 2 o 4, o 0.
    pub carriles: u8,
    pub preenfasis: u8,
    pub voltaje: u8,
    pub bajo_voltaje: bool,
    pub t1_t3: u16,
    pub t8: u16,
    pub t9: u16,
    pub t10: u16,
    pub t11_t12: u16,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct PanelPsr {
    pub enlace_completo: bool,
    pub aux_para_despertar: bool,
    pub cuadros_quieto: u8,
    pub lineas_espera: u8,
    /// Como vienen: antes de BDB 205 en unidades de 100 µs.
    pub tp1: u16,
    pub tp2_tp3: u16,
}

/// La luz del panel.
#[derive(Clone, Copy, Debug)]
pub struct Luz {
    /// El panel la maneja por PWM.
    pub pwm: bool,
    pub activo_bajo: bool,
    pub frecuencia_hz: u16,
    /// De 0 a 255.
    pub minimo: u8,
    /// Qué generador de PWM (0 o 1).
    pub controlador: u8,
}

/// Lo que el VBT dice del panel elegido.
#[derive(Clone, Debug, Default)]
pub struct Panel {
    pub tipo: u8,
    pub modo: Option<Modo>,
    /// El modo de un panel LVDS detrás de SDVO.
    pub modo_sdvo: Option<Modo>,
    /// El valor del registro LVDS que puso el firmware para este panel.
    pub lvds: Option<u32>,
    pub tramado: bool,
    pub edp: Option<PanelEdp>,
    pub psr: Option<PanelPsr>,
    pub luz: Option<Luz>,
}

pub struct Vbt {
    /// Versión del BDB.
    pub version: u16,
    pub firma: String,
    pub hijos: Vec<Hijo>,
    pub generales: Generales,
    /// Par de GMBUS del monitor VGA.
    pub pin_crt: Option<u8>,
    bdb: Vec<u8>,
}

fn u8en(b: &[u8], i: usize) -> Option<u8> {
    b.get(i).copied()
}

fn u16en(b: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(i..i.checked_add(2)?)?.try_into().ok()?))
}

fn u32en(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(i..i.checked_add(4)?)?.try_into().ok()?))
}

/// Dónde empiezan los datos del bloque `id` dentro del BDB, y cuánto miden.
fn buscar(bdb: &[u8], id: u8) -> Option<(usize, usize)> {
    let mut i = usize::from(u16en(bdb, 18)?);
    let total = usize::from(u16en(bdb, 20)?).min(bdb.len());
    while i + 3 < total {
        let este = bdb[i];
        // Las secuencias MIPI 3 y posteriores llevan su largo aparte.
        let largo = if este == bloque::MIPI_SECUENCIA && u8en(bdb, i + 3)? >= 3 {
            u32en(bdb, i + 4)? as usize
        } else {
            usize::from(u16en(bdb, i + 1)?)
        };
        i += 3;
        let fin = i.checked_add(largo)?;
        if fin > total {
            return None;
        }
        if este == id {
            return Some((i, largo));
        }
        i = fin;
    }
    None
}

/// Un tiempo detallado de 18 bytes (la forma del EDID).
fn detallado(d: &[u8]) -> Option<Modo> {
    let d: &[u8; 18] = d.get(..18)?.try_into().ok()?;
    let b = |i: usize| u32::from(d[i]);
    let reloj = u32::from(u16::from_le_bytes([d[0], d[1]])) * 10;
    let ancho = b(2) | (b(4) & 0xf0) << 4;
    let h_blanco = b(3) | (b(4) & 0x0f) << 8;
    let alto = b(5) | (b(7) & 0xf0) << 4;
    let v_blanco = b(6) | (b(7) & 0x0f) << 8;
    let h_adelante = b(8) | (b(11) & 0xc0) << 2;
    let h_pulso = b(9) | (b(11) & 0x30) << 4;
    let v_adelante = b(10) >> 4 | (b(11) & 0x0c) << 2;
    let v_pulso = b(10) & 0x0f | (b(11) & 0x03) << 4;
    if reloj == 0 || ancho == 0 || alto == 0 {
        return None;
    }
    let h_total = ancho + h_blanco;
    let v_total = alto + v_blanco;
    Some(Modo {
        ancho,
        alto,
        reloj_khz: reloj,
        h_total,
        h_sinc_inicio: ancho + h_adelante,
        h_sinc_fin: (ancho + h_adelante + h_pulso).min(h_total),
        v_total,
        v_sinc_inicio: alto + v_adelante,
        v_sinc_fin: (alto + v_adelante + v_pulso).min(v_total),
        h_positivo: d[17] & 1 << 6 != 0,
        v_positivo: d[17] & 1 << 5 != 0,
        entrelazado: false,
        vic: 0,
        preferido: true,
    })
}

/// Busca un VBT dentro de `datos` (la sombra de la ROM de video o el OpRegion).
pub fn encontrar(datos: &[u8]) -> Option<&[u8]> {
    (0..datos.len().saturating_sub(32))
        .step_by(4)
        .find(|&i| datos[i..].starts_with(b"$VBT"))
        .map(|i| &datos[i..])
}

impl Vbt {
    /// Lee un VBT que empieza en `datos[0]`.
    pub fn leer(datos: &[u8]) -> Result<Vbt, Fallo> {
        let mal = |que: &str| Fallo::protocolo(format!("VBT: {}", que));
        if !datos.starts_with(b"$VBT") {
            return Err(mal("sin la firma $VBT"));
        }
        let tam = usize::from(u16en(datos, 24).ok_or_else(|| mal("cabecera cortada"))?).min(datos.len());
        let desde = u32en(datos, 28).ok_or_else(|| mal("cabecera cortada"))? as usize;
        let bdb = datos.get(desde..tam).ok_or_else(|| mal("el BDB queda fuera"))?;
        if !bdb.starts_with(b"BIOS_DATA_BLOCK") {
            return Err(mal("sin la firma BIOS_DATA_BLOCK"));
        }
        let version = u16en(bdb, 16).ok_or_else(|| mal("BDB cortado"))?;
        let firma = datos[..20].iter().take_while(|&&c| c != 0).map(|&c| c as char).collect();
        let mut vbt = Vbt {
            version,
            firma,
            hijos: Vec::new(),
            generales: Generales {
                tv: true,
                crt: true,
                ssc: true,
                ssc_alterna: false,
                modo_reloj: false,
                fdi_rx_invertido: false,
                girado_180: false,
            },
            pin_crt: None,
            bdb: bdb.to_vec(),
        };
        vbt.leer_generales();
        vbt.leer_puertos();
        Ok(vbt)
    }

    /// Los datos de un bloque.
    pub fn bloque(&self, id: u8) -> Option<&[u8]> {
        buscar(&self.bdb, id).and_then(|(i, l)| self.bdb.get(i..i + l))
    }

    fn leer_generales(&mut self) {
        let Some(b) = self.bloque(bloque::GENERALES) else { return };
        let (Some(b1), Some(b2)) = (u8en(b, 1), u8en(b, 2)) else { return };
        let b4 = u8en(b, 4);
        let version = self.version;
        let g = &mut self.generales;
        g.ssc = b1 & 1 << 1 != 0;
        g.ssc_alterna = b1 & 1 << 2 != 0;
        g.modo_reloj = b1 & 1 << 6 != 0;
        g.girado_180 = version >= 181 && b2 & 1 << 2 != 0;
        g.fdi_rx_invertido = b2 & 1 << 3 != 0;
        if let Some(b4) = b4 {
            g.crt = version < 155 || b4 & 1 != 0;
            g.tv = b4 & 2 != 0;
        }
    }

    fn leer_puertos(&mut self) {
        let Some(b) = self.bloque(bloque::PUERTOS) else { return };
        let pin = u8en(b, 0).filter(|&p| p != 0);
        let paso = usize::from(u8en(b, 4).unwrap_or(0));
        let version = self.version;
        let mut hijos = Vec::new();
        // Menos de 33 bytes por puerto es de antes de gen 4.
        if paso >= 33 {
            for d in b.get(5..).unwrap_or(&[]).chunks_exact(paso) {
                let byte = |i: usize| d.get(i).copied().unwrap_or(0);
                let tipo = u16::from_le_bytes([byte(2), byte(3)]);
                if tipo == 0 {
                    continue;
                }
                let nuevo = version >= 155;
                let marcas = if version >= 158 { byte(23) } else { 0 };
                hijos.push(Hijo {
                    manija: u16::from_le_bytes([byte(0), byte(1)]),
                    tipo,
                    puerto_dvo: byte(16),
                    pin_i2c: byte(17),
                    esclavo: byte(18),
                    pin_ddc: byte(19),
                    cableado_dvo: byte(28),
                    aux: if nuevo { byte(25) } else { 0 },
                    carriles_invertidos: version >= 184 && marcas & 1 << 1 != 0,
                    lspcon: version >= 192 && marcas & 1 << 2 != 0,
                    iboost: version >= 196 && marcas & 1 << 3 != 0,
                    hpd_invertido: version >= 196 && marcas & 1 << 4 != 0,
                    iboost_dp: if version >= 196 { byte(37) & 0xf } else { 0 },
                    iboost_hdmi: if version >= 196 { byte(37) >> 4 } else { 0 },
                    nivel_hdmi: if version >= 158 { byte(7) & 0x1f } else { 0 },
                    tasa_hdmi: if version >= 204 { byte(7) >> 5 } else { 0 },
                    tasa_dp: if version >= 216 { byte(38) & 7 } else { 0 },
                    usb_c: version >= 195 && byte(33) & 1 != 0,
                    tbt: version >= 209 && byte(33) & 2 != 0,
                });
            }
        }
        self.pin_crt = pin;
        self.hijos = hijos;
    }

    /// El puerto con esta letra (0 = A) que cumpla `que`.
    pub fn hijo(&self, letra: u8, que: impl Fn(&Hijo) -> bool) -> Option<&Hijo> {
        self.hijos.iter().find(|h| h.letra() == Some(letra) && !h.es_crt() && que(h))
    }

    /// La referencia del reloj ensanchado, en kHz. `con_pch`: hay PCH aparte.
    pub fn ssc_khz(&self, con_pch: bool) -> u32 {
        // Sin el bloque de datos generales, sin PCH se usa la alternativa.
        let alterna = match self.bloque(bloque::GENERALES) {
            Some(_) => self.generales.ssc_alterna,
            None => !con_pch,
        };
        match (con_pch, alterna) {
            (true, false) => 120_000,
            (false, false) => 96_000,
            (_, true) => 100_000,
        }
    }

    /// Qué panel de los 16 es el de esta máquina. `edid` es el del panel, si se
    /// pudo leer: hay máquinas que se identifican con él.
    pub fn tipo_panel(&self, edid: Option<&[u8]>) -> u8 {
        let elegido = self.bloque(bloque::LFP_OPCIONES).and_then(|b| u8en(b, 0));
        match elegido {
            Some(t) if t < 16 => t,
            Some(0xff) => edid.and_then(|e| self.tipo_por_edid(e)).unwrap_or(0),
            _ => 0,
        }
    }

    /// Compara la identificación del monitor (bytes 8 a 17 del EDID) con la de cada panel.
    fn tipo_por_edid(&self, edid: &[u8]) -> Option<u8> {
        let id = edid.get(8..18)?;
        let mut sin_fecha: [u8; 10] = id.try_into().ok()?;
        sin_fecha[8] = 0;
        sin_fecha[9] = 0;
        let mut parcial = None;
        for n in 0..16u8 {
            let Some((datos, _, ident)) = self.entrada_lfp(n) else { break };
            let Some(v) = datos.get(ident..ident + 10) else { break };
            if v == id {
                return Some(n);
            }
            if parcial.is_none() && v == sin_fecha {
                parcial = Some(n);
            }
        }
        parcial
    }

    /// El bloque de datos LFP y, dentro de él, dónde están los tiempos
    /// detallados y la identificación del panel `n`. La tabla de tiempos del
    /// firmware va justo antes de los detallados.
    fn entrada_lfp(&self, n: u8) -> Option<(&[u8], usize, usize)> {
        let (inicio, largo) = buscar(&self.bdb, bloque::LFP_DATOS)?;
        let datos = self.bdb.get(inicio..inicio + largo)?;
        let n = usize::from(n & 15);
        if let Some(p) = self.bloque(bloque::LFP_PUNTEROS)
            && u8en(p, 0) == Some(3)
        {
            // Desplazamientos desde el principio del BDB: (u16, u8) cada uno, tres por panel.
            let base = 1 + 9 * n;
            let detalle = usize::from(u16en(p, base + 3)?).checked_sub(inicio)?;
            let ident = usize::from(u16en(p, base + 6)?).checked_sub(inicio)?;
            return (detalle < datos.len() && ident < datos.len()).then_some((datos, detalle, ident));
        }
        // Sin punteros (VBT modernos): 38 de tiempos del firmware, 18 y 10 por panel.
        if self.version < 155 || datos.len() < 16 * 66 {
            return None;
        }
        Some((datos, n * 66 + 38, n * 66 + 56))
    }

    /// El panel de tipo `n` (`tipo_panel`).
    pub fn panel(&self, n: u8) -> Panel {
        let n = n & 15;
        let i = usize::from(n);
        let mut panel = Panel { tipo: n, tramado: true, ..Panel::default() };
        if let Some(o) = self.bloque(bloque::LFP_OPCIONES)
            && let Some(b) = u8en(o, 2)
        {
            panel.tramado = b & 1 << 5 != 0;
        }
        // Desde 229, la tabla de tiempos genérica.
        if self.version >= 229
            && let Some(g) = self.bloque(bloque::TIEMPOS_GENERICOS)
            && let Some(paso) = u16en(g, 0).map(usize::from)
            && paso >= 24
            && let Some(d) = g.get(2 + i * paso..2 + i * paso + paso)
        {
            panel.modo = generico(d);
        }
        if let Some((datos, detalle, _)) = self.entrada_lfp(n) {
            if panel.modo.is_none() {
                panel.modo = datos.get(detalle..).and_then(detallado);
            }
            // La tabla del firmware termina en 0xffff justo antes del tiempo detallado.
            panel.lvds = self.lvds_de(datos, detalle, n);
        }
        panel.modo_sdvo = self.bloque(bloque::SDVO_OPCIONES).and_then(|o| u8en(o, 2)).filter(|&t| t < 4).and_then(|t| {
            self.bloque(bloque::SDVO_TIEMPOS)?.get(usize::from(t) * 18..).and_then(detallado)
        });
        panel.edp = self.panel_edp(i);
        panel.psr = self.panel_psr(i);
        panel.luz = self.panel_luz(i);
        panel
    }

    /// El valor de LVDS de la tabla del firmware del panel `n`: x, y, registro y valor.
    fn lvds_de(&self, datos: &[u8], detalle: usize, n: u8) -> Option<u32> {
        let inicio = match self.bloque(bloque::LFP_PUNTEROS) {
            Some(p) if u8en(p, 0) == Some(3) => {
                let (base, _) = buscar(&self.bdb, bloque::LFP_DATOS)?;
                usize::from(u16en(p, 1 + 9 * usize::from(n))?).checked_sub(base)?
            }
            _ => detalle.checked_sub(38)?,
        };
        u32en(datos, inicio.checked_add(8)?)
    }

    fn panel_edp(&self, i: usize) -> Option<PanelEdp> {
        let e = self.bloque(bloque::EDP)?;
        let t = 10 * i;
        let color = u32en(e, 160)?;
        let enlace = u8en(e, 164 + 2 * i)?;
        let senal = u8en(e, 165 + 2 * i)?;
        let tasa = if self.version >= 224 {
            u16en(e, 748 + 2 * i).map_or(0, |v| u32::from(v) * 20)
        } else {
            match enlace & 0xf {
                0 => 162_000,
                1 => 270_000,
                2 => 540_000,
                _ => 0,
            }
        };
        Some(PanelEdp {
            bpp: match color >> (2 * i) & 3 {
                0 => 18,
                1 => 24,
                2 => 30,
                _ => 0,
            },
            tasa_khz: tasa,
            carriles: match enlace >> 4 {
                0 => 1,
                1 => 2,
                3 => 4,
                _ => 0,
            },
            preenfasis: senal & 0xf,
            voltaje: senal >> 4,
            bajo_voltaje: self.version >= 173
                && u32en(e, 204 + 4 * (i / 8)).is_some_and(|v| v >> (4 * (i % 8)) & 0xf == 0),
            t1_t3: u16en(e, t)?,
            t8: u16en(e, t + 2)?,
            t9: u16en(e, t + 4)?,
            t10: u16en(e, t + 6)?,
            t11_t12: u16en(e, t + 8)?,
        })
    }

    fn panel_psr(&self, i: usize) -> Option<PanelPsr> {
        let p = self.bloque(bloque::PSR)?.get(6 * i..6 * i + 6)?;
        Some(PanelPsr {
            enlace_completo: p[0] & 1 != 0,
            aux_para_despertar: p[0] & 2 != 0,
            cuadros_quieto: p[1] & 0xf,
            lineas_espera: p[1] >> 4 & 7,
            tp1: u16::from_le_bytes([p[2], p[3]]),
            tp2_tp3: u16::from_le_bytes([p[4], p[5]]),
        })
    }

    fn panel_luz(&self, i: usize) -> Option<Luz> {
        let b = self.bloque(bloque::LFP_LUZ)?;
        if u8en(b, 0)? != 6 {
            return None;
        }
        let e = b.get(1 + 6 * i..1 + 6 * i + 6)?;
        let controlador = if self.version >= 191 { u8en(b, 113 + i).map_or(0, |v| v >> 4) } else { 0 };
        let minimo = if self.version >= 234 {
            let escala = if self.version >= 236 {
                u8en(b, 257 + i) == Some(16)
            } else {
                u16en(b, 129 + 4 * i).is_some_and(|v| v > 255)
            };
            let m = u16en(b, 193 + 4 * i).unwrap_or(0);
            (if escala { m / 255 } else { m }).min(255) as u8
        } else {
            e[3]
        };
        Some(Luz {
            pwm: e[0] & 3 == 2,
            activo_bajo: e[0] & 4 != 0,
            frecuencia_hz: u16::from_le_bytes([e[1], e[2]]),
            minimo,
            controlador,
        })
    }

    pub fn describir(&self) -> String {
        let mut t = format!("VBT «{}» BDB {}", self.firma.trim_end(), self.version);
        for h in &self.hijos {
            t.push_str(&format!(
                "\n  puerto dvo {} tipo {:#06x} ddc {} aux {:#04x}{}",
                h.puerto_dvo,
                h.tipo,
                h.pin_ddc,
                h.aux,
                if h.es_sdvo() { " (SDVO)" } else { "" }
            ));
        }
        t
    }
}

/// El VBT de la máquina: el del OpRegion y, si no hay o no vale, el que esté en
/// la sombra de la ROM de video. Con de dónde salió.
pub fn obtener(memoria_fisica: Option<&Recurso>, opregion: Option<&OpRegion>) -> Result<(Vbt, &'static str), Fallo> {
    let mut motivo = String::new();
    if let Some(o) = opregion {
        match o.vbt(memoria_fisica).and_then(|(d, de)| Ok((Vbt::leer(&d)?, de))) {
            Ok(v) => return Ok(v),
            Err(f) => motivo = format!("OpRegion: {}; ", f.texto),
        }
    }
    let Some(recurso) = memoria_fisica else {
        return Err(Fallo::protocolo(format!("{}sin memoria física para leer la ROM de video", motivo)));
    };
    let memoria = Memoria::fisica(recurso, SOMBRA, SOMBRA_LARGO as u64).con("MemoriaFisica(0xC0000)")?;
    let mut rom = alloc::vec![0u8; SOMBRA_LARGO];
    memoria.leer(0, &mut rom).con("leer la sombra de la ROM de video")?;
    let datos = encontrar(&rom).ok_or_else(|| Fallo::protocolo(format!("{}no hay VBT en la sombra de la ROM", motivo)))?;
    Ok((Vbt::leer(datos)?, "sombra de la ROM (0xC0000)"))
}

/// Una entrada de la tabla de tiempos genérica (BDB 229+).
fn generico(d: &[u8]) -> Option<Modo> {
    let reloj = u32en(d, 0)?;
    let c = |i: usize| u16en(d, 4 + 2 * i).map(u32::from);
    let (ancho, h_blanco, h_frente, h_pulso) = (c(0)?, c(1)?, c(2)?, c(3)?);
    let (alto, v_blanco, v_frente, v_pulso) = (c(4)?, c(5)?, c(6)?, c(7)?);
    let banderas = u8en(d, 24)?;
    if reloj == 0 || ancho == 0 || alto == 0 {
        return None;
    }
    Some(Modo {
        ancho,
        alto,
        reloj_khz: reloj,
        h_total: ancho + h_blanco,
        h_sinc_inicio: ancho + h_frente,
        h_sinc_fin: ancho + h_frente + h_pulso,
        v_total: alto + v_blanco,
        v_sinc_inicio: alto + v_frente,
        v_sinc_fin: alto + v_frente + v_pulso,
        h_positivo: banderas & 1 << 7 != 0,
        v_positivo: banderas & 1 << 6 != 0,
        entrelazado: false,
        vic: 0,
        preferido: true,
    })
}
