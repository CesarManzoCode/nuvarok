//! Lectura del EDID de un monitor (bloque base 1.3 y 1.4, extensión CTA-861 y
//! DisplayID 1.x y 2.0) y el ELD para el audio. Un EDID dañado o truncado se
//! aprovecha en lo que sirva y `Edid::problemas` dice qué estaba mal; con bytes
//! arbitrarios nunca hay pánico: todo acceso comprueba que el dato esté.
//! Declaración: `docs/declaraciones/video-edid.md`.

mod cta;
mod displayid;
mod prueba;

pub use cta::{Colorimetria, Cta, Hdmi, HdmiForum, Hdr};
pub use prueba::probar;

use crate::interfaz::{AudioMonitor, Falla, Modo, R};
use crate::tiempos::{self, CurvaGtf};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Largo de un bloque de EDID.
pub const BLOQUE: usize = 128;
/// Bloques que se miran como mucho (la extensión cuenta en un byte).
const BLOQUES_MAXIMOS: usize = 256;
/// Fallos que se anotan como mucho.
const PROBLEMAS_MAXIMOS: usize = 64;
const CABECERA: [u8; 8] = [0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0];
/// Reloj TMDS de un enlace DVI, y de HDMI si no declara otro.
const TMDS_SENCILLO_KHZ: u32 = 165_000;

const EXTENSION_CTA: u8 = 0x02;
const EXTENSION_DISPLAYID: u8 = 0x70;
const EXTENSION_MAPA: u8 = 0xf0;

/// Los límites que declara el monitor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rangos {
    pub v_minimo_hz: u32,
    pub v_maximo_hz: u32,
    pub h_minimo_khz: u32,
    pub h_maximo_khz: u32,
    pub reloj_maximo_khz: u32,
    /// Acepta tiempos calculados con CVT.
    pub cvt: bool,
    /// Segunda curva de GTF y la frecuencia horizontal (kHz) desde la que vale.
    pub gtf_secundaria: Option<(u32, CurvaGtf)>,
}

#[derive(Clone, Debug, Default)]
pub struct Edid {
    /// Las tres letras del fabricante.
    pub fabricante: String,
    /// Los bytes 8 y 9 tal cual, leídos en little-endian (así los pide el ELD).
    pub fabricante_codigo: u16,
    pub producto: u16,
    pub serie: u32,
    pub semana: u8,
    pub anio: u16,
    pub version: u8,
    pub revision: u8,
    pub digital: bool,
    /// Bits por color que declara un 1.4 digital, o 0.
    pub bits_por_color: u8,
    pub ancho_cm: u8,
    pub alto_cm: u8,
    /// Gamma en centésimas, o 0.
    pub gamma: u16,
    pub caracteristicas: u8,
    /// Rojo, verde, azul y blanco: x e y en 1/1024.
    pub cromaticidad: [[u16; 2]; 4],
    pub serie_texto: String,
    pub textos: Vec<String>,
    pub rangos: Option<Rangos>,
    /// Lo de las extensiones CTA-861 (y los bloques CTA dentro de DisplayID).
    pub cta: Cta,
    nombre: String,
    modos: Vec<Modo>,
    modos_420: Vec<Modo>,
    problemas: Vec<String>,
}

/// Cuántos bloques hay que leer, dados los ya leídos (con el base alcanza; con
/// el primero de extensión se ve si este corrige la cuenta).
pub fn bloques(leidos: &[u8]) -> usize {
    let declarados = leidos.get(126).map_or(1, |&n| 1 + usize::from(n));
    let corregidos = leidos.get(BLOQUE..2 * BLOQUE).and_then(cta::cuenta_corregida);
    corregidos.map_or(declarados, |n| 1 + n).min(BLOQUES_MAXIMOS)
}

fn suma(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0, |a, &b| a.wrapping_add(b))
}

fn palabra(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}

/// El texto de un descriptor: hasta el salto de línea, solo caracteres visibles.
fn texto(bytes: &[u8]) -> String {
    let fin = bytes.iter().position(|&c| c == b'\n' || c == 0).unwrap_or(bytes.len());
    let t: String = bytes[..fin].iter().map(|&c| if (0x20..0x7f).contains(&c) { c as char } else { '?' }).collect();
    String::from(t.trim_end())
}

impl Edid {
    pub fn leer(bytes: &[u8]) -> R<Edid> {
        if bytes.len() < BLOQUE {
            return Err(Falla::nueva(format!("EDID de {} bytes: el bloque base tiene {}", bytes.len(), BLOQUE)));
        }
        let buenos = bytes[..8].iter().zip(CABECERA.iter()).filter(|(a, b)| a == b).count();
        if buenos < 6 {
            return Err(Falla::nueva(format!("no es un EDID: empieza con {:02x?}", &bytes[..8])));
        }
        let mut e = Edid::default();
        if buenos != 8 {
            e.anotar(format!("cabecera dañada: {:02x?}", &bytes[..8]));
        }
        let base = &bytes[..BLOQUE];
        e.comprobar_suma(0, base);
        e.leer_base(base);

        let total = bloques(bytes);
        if bytes.len() < total * BLOQUE {
            e.anotar(format!("truncado: {} bytes de {} que declara", bytes.len(), total * BLOQUE));
        }
        for (n, bloque) in bytes.chunks(BLOQUE).enumerate().take(total).skip(1) {
            if bloque.len() < BLOQUE {
                e.anotar(format!("bloque {} incompleto ({} bytes)", n, bloque.len()));
            } else {
                e.comprobar_suma(n, bloque);
            }
            match bloque[0] {
                EXTENSION_CTA => cta::leer(&mut e, bloque),
                EXTENSION_DISPLAYID => displayid::leer(&mut e, bloque),
                EXTENSION_MAPA => {}
                otra => e.anotar(format!("bloque {}: extensión {:#04x} que no se interpreta", n, otra)),
            }
        }
        e.completar_420();
        e.modos.sort_by_key(|m| !m.preferido);
        if e.modos.is_empty() {
            e.anotar(String::from("no declara ningún modo utilizable"));
        }
        if e.nombre.is_empty() {
            e.nombre = format!("{} {:04x}", e.fabricante, e.producto);
        }
        Ok(e)
    }

    fn comprobar_suma(&mut self, n: usize, bloque: &[u8]) {
        let s = suma(bloque);
        if s != 0 {
            self.anotar(format!("bloque {}: la suma da {:#04x} en vez de 0", n, s));
        }
    }

    fn anotar(&mut self, problema: String) {
        if self.problemas.len() < PROBLEMAS_MAXIMOS {
            self.problemas.push(problema);
        }
    }

    /// Agrega un modo si es coherente; si ya estaba, junta su VIC y preferencia.
    fn agregar(&mut self, modo: Modo, origen: &str) {
        let coherente = modo.ancho > 0
            && modo.alto > 0
            && modo.reloj_khz > 0
            && modo.ancho <= modo.h_sinc_inicio
            && modo.h_sinc_inicio <= modo.h_sinc_fin
            && modo.h_sinc_fin <= modo.h_total
            && modo.alto <= modo.v_sinc_inicio
            && modo.v_sinc_inicio <= modo.v_sinc_fin
            && modo.v_sinc_fin <= modo.v_total;
        if !coherente {
            self.anotar(format!("{}: tiempos incoherentes, se descartan: {:?}", origen, modo));
            return;
        }
        let igual = |a: &Modo| Modo { vic: 0, preferido: false, ..*a } == Modo { vic: 0, preferido: false, ..modo };
        match self.modos.iter_mut().find(|a| igual(a)) {
            Some(a) => {
                if a.vic == 0 {
                    a.vic = modo.vic;
                }
                a.preferido |= modo.preferido;
            }
            None => self.modos.push(modo),
        }
    }

    fn leer_base(&mut self, b: &[u8]) {
        let marca = u16::from_be_bytes([b[8], b[9]]);
        self.fabricante = [10, 5, 0].iter().map(|d| match (marca >> d) & 31 {
            n @ 1..=26 => (b'A' + n as u8 - 1) as char,
            _ => '?',
        }).collect();
        self.fabricante_codigo = palabra(b, 8);
        self.producto = palabra(b, 10);
        self.serie = u32::from_le_bytes([b[12], b[13], b[14], b[15]]);
        self.semana = b[16];
        self.anio = 1990 + u16::from(b[17]);
        self.version = b[18];
        self.revision = b[19];
        if self.version != 1 {
            self.anotar(format!("versión {}.{} desconocida; se lee como 1.{}", b[18], b[19], b[19]));
        }
        let cuatro = self.es_1_4();
        self.digital = b[20] & 0x80 != 0;
        if self.digital && cuatro {
            let p = (b[20] >> 4) & 7;
            self.bits_por_color = if (1..=6).contains(&p) { 4 + 2 * p } else { 0 };
        }
        self.ancho_cm = b[21];
        self.alto_cm = b[22];
        self.gamma = if b[23] == 0xff { 0 } else { u16::from(b[23]) + 100 };
        self.caracteristicas = b[24];
        for (i, color) in self.cromaticidad.iter_mut().enumerate() {
            for (j, v) in color.iter_mut().enumerate() {
                let n = 2 * i + j;
                let bajos = (b[25 + n / 4] >> (6 - 2 * (n % 4))) & 3;
                *v = u16::from(b[27 + n]) << 2 | u16::from(bajos);
            }
        }
        // Los descriptores primero: los rangos dicen con qué fórmula se calculan los tiempos estándar.
        for i in 0..4 {
            let d = &b[54 + 18 * i..72 + 18 * i];
            if d[0] != 0 || d[1] != 0 {
                if let Some(mut modo) = self.detallado(d) {
                    modo.preferido = i == 0;
                    self.agregar(modo, "tiempo detallado del bloque base");
                }
            } else if d[3] == 0xfd {
                self.leer_rangos(d);
            }
        }
        for i in 0..4 {
            let d = &b[54 + 18 * i..72 + 18 * i];
            if d[0] == 0 && d[1] == 0 {
                self.descriptor(d);
            }
        }
        for i in 0..8 {
            self.estandar(b[38 + 2 * i], b[39 + 2 * i]);
        }
        self.establecidos(&b[35..38]);
    }

    fn es_1_4(&self) -> bool {
        self.version == 1 && self.revision >= 4
    }

    fn descriptor(&mut self, d: &[u8]) {
        match d[3] {
            0xfc => self.nombre = texto(&d[5..18]),
            0xff => self.serie_texto = texto(&d[5..18]),
            0xfe => {
                let t = texto(&d[5..18]);
                self.textos.push(t);
            }
            // Seis tiempos estándar más.
            0xfa => {
                for i in 0..6 {
                    self.estandar(d[5 + 2 * i], d[6 + 2 * i]);
                }
            }
            0xf7 => self.establecidos_3(&d[6..12]),
            0xf8 => self.codigos_cvt(&d[6..18]),
            // Rangos (ya leídos), punto blanco, gestión de color y relleno.
            0xfd | 0xfb | 0xf9 | 0x10 => {}
            0x00..=0x0f => {}
            otra => self.anotar(format!("descriptor {:#04x} que no se interpreta", otra)),
        }
    }

    fn leer_rangos(&mut self, d: &[u8]) {
        let mas = |bit: u8| if self.es_1_4() && d[4] & bit != 0 { 255 } else { 0 };
        let mut r = Rangos {
            v_minimo_hz: u32::from(d[5]) + mas(1),
            v_maximo_hz: u32::from(d[6]) + mas(2),
            h_minimo_khz: u32::from(d[7]) + mas(4),
            h_maximo_khz: u32::from(d[8]) + mas(8),
            reloj_maximo_khz: u32::from(d[9]) * 10_000,
            cvt: d[10] == 4,
            gtf_secundaria: None,
        };
        if d[10] == 2 {
            let curva = CurvaGtf { c2: u32::from(d[13]), m: u32::from(palabra(d, 14)), k: u32::from(d[16]), j2: u32::from(d[17]) };
            r.gtf_secundaria = Some((u32::from(d[12]) * 2, curva));
        }
        if r.cvt {
            // El reloj máximo de CVT afina en cuartos de MHz.
            r.reloj_maximo_khz = r.reloj_maximo_khz.saturating_sub(u32::from(d[12] >> 2) * 250);
        }
        self.rangos = Some(r);
    }

    fn detallado(&mut self, d: &[u8]) -> Option<Modo> {
        let reloj = u32::from(palabra(d, 0)) * 10;
        if reloj == 0 {
            return None;
        }
        let u = |i: usize| u32::from(d[i]);
        let ancho = u(2) | (u(4) & 0xf0) << 4;
        let h_blanqueo = u(3) | (u(4) & 0x0f) << 8;
        let campo = u(5) | (u(7) & 0xf0) << 4;
        let v_blanqueo = u(6) | (u(7) & 0x0f) << 8;
        let h_frente = u(8) | (u(11) & 0xc0) << 2;
        let h_sinc = u(9) | (u(11) & 0x30) << 4;
        let v_frente = (u(10) >> 4) | (u(11) & 0x0c) << 2;
        let v_sinc = (u(10) & 0x0f) | (u(11) & 0x03) << 4;
        let banderas = d[17];
        let entrelazado = banderas & 0x80 != 0;
        // En entrelazado el descriptor cuenta por campo; el modo, por cuadro.
        let veces = if entrelazado { 2 } else { 1 };
        let alto = campo * veces;
        let digital = banderas & 0x10 != 0;
        let separado = digital && banderas & 0x08 != 0;
        Some(Modo {
            ancho,
            alto,
            reloj_khz: reloj,
            h_total: ancho + h_blanqueo,
            h_sinc_inicio: ancho + h_frente,
            h_sinc_fin: ancho + h_frente + h_sinc,
            v_total: (campo + v_blanqueo) * veces + u32::from(entrelazado),
            v_sinc_inicio: alto + v_frente * veces,
            v_sinc_fin: alto + (v_frente + v_sinc) * veces,
            h_positivo: digital && banderas & 0x02 != 0,
            v_positivo: separado && banderas & 0x04 != 0,
            entrelazado,
            vic: 0,
            preferido: false,
        })
    }

    /// Un modo pedido solo por tamaño y refresco: el de DMT si existe y si no,
    /// calculado con la fórmula que el monitor admite.
    fn resolver(&mut self, ancho: u32, alto: u32, hercios: u32, origen: &str) {
        let modo = tiempos::dmt_buscar(ancho, alto, hercios).unwrap_or_else(|| {
            let mhz = hercios * 1000;
            if self.es_1_4() {
                return tiempos::cvt(ancho, alto, mhz, false);
            }
            let normal = tiempos::gtf(ancho, alto, mhz);
            match self.rangos.and_then(|r| r.gtf_secundaria) {
                Some((desde_khz, curva)) if u64::from(normal.v_total) * u64::from(hercios) >= u64::from(desde_khz) * 1000 => tiempos::gtf_con_curva(ancho, alto, mhz, curva),
                _ => normal,
            }
        });
        self.agregar(modo, origen);
    }

    fn estandar(&mut self, a: u8, b: u8) {
        if a == 0 || (a == 1 && b == 1) || (a == 0x20 && b == 0x20) {
            return;
        }
        let ancho = (u32::from(a) + 31) * 8;
        let antiguo = self.version == 1 && self.revision < 3;
        let alto = match b >> 6 {
            0 if antiguo => ancho,
            0 => ancho * 10 / 16,
            1 => ancho * 3 / 4,
            2 => ancho * 4 / 5,
            _ => ancho * 9 / 16,
        };
        self.resolver(ancho, alto, u32::from(b & 0x3f) + 60, "tiempo estándar");
    }

    fn establecidos(&mut self, b: &[u8]) {
        // Del bit 7 del byte 35 al bit 7 del byte 37. Un número es un identificador DMT.
        enum E {
            Dmt(u8),
            /// reloj, ancho, inicio y fin de sinc., total; lo mismo en vertical; +H, +V.
            Propio([u32; 9], bool, bool),
        }
        use E::{Dmt, Propio};
        let tabla: [E; 17] = [
            Propio([28_320, 720, 738, 846, 900, 400, 412, 414, 449], false, true),
            Propio([35_500, 720, 738, 846, 900, 400, 421, 423, 449], false, false),
            Dmt(0x04),
            Propio([30_240, 640, 704, 768, 864, 480, 483, 486, 525], false, false),
            Dmt(0x05),
            Dmt(0x06),
            Dmt(0x08),
            Dmt(0x09),
            Dmt(0x0a),
            Dmt(0x0b),
            Propio([57_284, 832, 864, 928, 1152, 624, 625, 628, 667], false, false),
            Dmt(0x0f),
            Dmt(0x10),
            Dmt(0x11),
            Dmt(0x12),
            Dmt(0x24),
            Propio([100_000, 1152, 1200, 1328, 1456, 870, 873, 876, 915], false, false),
        ];
        for (i, e) in tabla.iter().enumerate() {
            if b[i / 8] & (0x80 >> (i % 8)) == 0 {
                continue;
            }
            let modo = match *e {
                Dmt(id) => tiempos::dmt_por_id(id),
                Propio(t, h_positivo, v_positivo) => Some(Modo {
                    reloj_khz: t[0],
                    ancho: t[1],
                    h_sinc_inicio: t[2],
                    h_sinc_fin: t[3],
                    h_total: t[4],
                    alto: t[5],
                    v_sinc_inicio: t[6],
                    v_sinc_fin: t[7],
                    v_total: t[8],
                    h_positivo,
                    v_positivo,
                    ..Modo::default()
                }),
            };
            if let Some(m) = modo {
                self.agregar(m, "tiempo establecido");
            }
        }
    }

    fn establecidos_3(&mut self, b: &[u8]) {
        const IDS: [u8; 44] = [
            0x01, 0x02, 0x03, 0x07, 0x0e, 0x0c, 0x13, 0x15, 0x16, 0x17, 0x18, 0x19, 0x20, 0x21, 0x23, 0x25, 0x27, 0x2e, 0x2f, 0x30, 0x31, 0x29, 0x2a, 0x2b, 0x2c, 0x39, 0x3a, 0x3b, 0x3c, 0x33, 0x34, 0x35, 0x36, 0x37, 0x3e, 0x3f, 0x41, 0x42, 0x44, 0x45, 0x46, 0x47, 0x49, 0x4a,
        ];
        for (i, &id) in IDS.iter().enumerate() {
            if b[i / 8] & (0x80 >> (i % 8)) != 0 {
                if let Some(m) = tiempos::dmt_por_id(id) {
                    self.agregar(m, "tiempo establecido III");
                }
            }
        }
    }

    fn codigos_cvt(&mut self, b: &[u8]) {
        for c in b.chunks_exact(3) {
            if c == [0, 0, 0] {
                continue;
            }
            let alto = ((u32::from(c[1] >> 4) << 8 | u32::from(c[0])) + 1) * 2;
            let (num, den) = match (c[1] >> 2) & 3 {
                0 => (4, 3),
                1 => (16, 9),
                2 => (16, 10),
                _ => (15, 9),
            };
            let ancho = alto * num / den / 8 * 8;
            for (bit, hercios, reducido) in [(4, 50, false), (3, 60, false), (2, 75, false), (1, 85, false), (0, 60, true)] {
                if c[2] & (1 << bit) != 0 {
                    self.agregar(tiempos::cvt(ancho, alto, hercios * 1000, reducido), "código CVT");
                }
            }
        }
    }

    /// Lo que en 4:2:0 también se puede en los modos que el mapa señala.
    fn completar_420(&mut self) {
        let mapa = core::mem::take(&mut self.cta.mapa_420);
        let Some(mapa) = mapa else { return };
        for (i, &vic) in self.cta.vics.iter().enumerate() {
            // Un mapa vacío quiere decir todos.
            let si = mapa.is_empty() || mapa.get(i / 8).is_some_and(|b| b & (1 << (i % 8)) != 0);
            if let Some(m) = tiempos::cea(vic).filter(|_| si) {
                if !self.modos_420.contains(&m) {
                    self.modos_420.push(m);
                }
            }
        }
        self.cta.mapa_420 = Some(mapa);
    }

    /// Los modos que se pueden mandar en RGB, el preferido primero.
    pub fn modos(&self) -> Vec<Modo> {
        self.modos.clone()
    }

    /// Los que el monitor admite en YCbCr 4:2:0 (algunos, solo así).
    pub fn modos_420(&self) -> Vec<Modo> {
        self.modos_420.clone()
    }

    /// El que el monitor pide; si no pide ninguno, el primero que declara.
    pub fn preferido(&self) -> Option<Modo> {
        self.modos.first().copied()
    }

    /// Qué estaba mal en los bytes; vacío si todo se entendió.
    pub fn problemas(&self) -> &[String] {
        &self.problemas
    }

    pub fn nombre(&self) -> &str {
        &self.nombre
    }

    /// Tiene el bloque de HDMI: admite infoframes y audio por HDMI.
    pub fn es_hdmi(&self) -> bool {
        self.cta.hdmi.is_some()
    }

    /// El reloj TMDS más alto que declara; sin declararlo, 165 MHz.
    pub fn reloj_tmds_maximo_khz(&self) -> u32 {
        let foro = self.cta.hdmi_forum.map_or(0, |f| f.tmds_maximo_khz);
        if foro > 0 {
            return foro;
        }
        match self.cta.hdmi {
            Some(h) if h.tmds_maximo_khz > 0 => h.tmds_maximo_khz,
            _ => TMDS_SENCILLO_KHZ,
        }
    }

    /// El monitor deja elegir el rango de RGB (bit QS): se le puede mandar el completo.
    pub fn rango_completo_elegible(&self) -> bool {
        self.cta.capacidad_video.is_some_and(|c| c & 0x40 != 0)
    }

    /// Lo que se sabe de su audio, o `None` si no tiene.
    pub fn audio(&self) -> Option<AudioMonitor> {
        if self.cta.audio.is_empty() && !self.cta.audio_basico {
            return None;
        }
        let mut descriptores = self.cta.audio.clone();
        if descriptores.is_empty() {
            // Audio básico: PCM estéreo, 32, 44,1 y 48 kHz, 16 bits.
            descriptores.push([0x09, 0x07, 0x01]);
        }
        Some(AudioMonitor {
            descriptores,
            altavoces: if self.cta.altavoces == 0 { 1 } else { self.cta.altavoces },
            nombre: self.nombre.clone(),
            fabricante: self.fabricante_codigo,
            producto: self.producto,
            retraso: self.cta.hdmi.and_then(|h| h.retraso),
        })
    }
}

/// Los datos del monitor (ELD, versión 2) que el códec de audio le da al
/// manejador de sonido; `hdmi` falso es DisplayPort.
pub fn eld(audio: &AudioMonitor, hdmi: bool) -> Vec<u8> {
    // El nombre cabe en 16 bytes y hay como mucho 15 descriptores.
    let nombre = &audio.nombre.as_bytes()[..audio.nombre.len().min(16)];
    let descriptores = &audio.descriptores[..audio.descriptores.len().min(15)];
    let mut e = Vec::new();
    e.extend_from_slice(&[2 << 3, 0, 0, 0]);
    e.push(3 << 5 | nombre.len() as u8);
    e.push((descriptores.len() as u8) << 4 | u8::from(!hdmi) << 2);
    e.push(audio.retraso.map_or(0, |(_, a)| a));
    e.push(audio.altavoces & 0x7f);
    // Identificador de puerto: lo pone quien sepa cuál es; en cero vale.
    e.extend_from_slice(&[0; 8]);
    e.extend_from_slice(&audio.fabricante.to_le_bytes());
    e.extend_from_slice(&audio.producto.to_le_bytes());
    e.extend_from_slice(nombre);
    for d in descriptores {
        e.extend_from_slice(d);
    }
    while e.len() % 4 != 0 {
        e.push(0);
    }
    e[2] = ((e.len() - 4) / 4) as u8;
    e
}
