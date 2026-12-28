//! El transporte MPEG-2 (ISO/IEC 13818-1) de la televisión: separar paquetes por
//! su identificador, juntar las secciones de las tablas y leer qué programas
//! trae un múltiplex (PAT, PMT, SDT de DVB e ISDB-T, y VCT de ATSC).

use alloc::string::String;
use alloc::vec::Vec;

pub const PAQUETE: usize = 188;
pub const PIDS: usize = 8192;

/// Un conjunto de identificadores de paquete.
#[derive(Clone)]
pub struct Pids {
    bits: [u64; PIDS / 64],
}

impl Pids {
    pub fn ninguno() -> Pids {
        Pids { bits: [0; PIDS / 64] }
    }

    pub fn poner(&mut self, pid: u16) {
        let p = usize::from(pid) % PIDS;
        self.bits[p / 64] |= 1 << (p % 64);
    }

    pub fn tiene(&self, pid: u16) -> bool {
        let p = usize::from(pid) % PIDS;
        self.bits[p / 64] & (1 << (p % 64)) != 0
    }

    pub fn lista(&self) -> Vec<u16> {
        (0..PIDS as u16).filter(|&p| self.tiene(p)).collect()
    }
}

/// Vuelve a cortar en paquetes lo que llega del aparato, buscando el byte de
/// sincronía si se perdió.
#[derive(Default)]
pub struct Cortador {
    resto: Vec<u8>,
    /// Veces que hubo que volver a buscar la sincronía.
    pub perdidas: u64,
}

const SINCRONIA: u8 = 0x47;

impl Cortador {
    /// Llama a `con` por cada paquete entero de `datos`.
    pub fn paquetes(&mut self, datos: &[u8], mut con: impl FnMut(&[u8; PAQUETE])) {
        let mut datos = datos;
        if !self.resto.is_empty() {
            let falta = PAQUETE - self.resto.len().min(PAQUETE);
            let n = falta.min(datos.len());
            self.resto.extend_from_slice(&datos[..n]);
            datos = &datos[n..];
            if self.resto.len() < PAQUETE {
                return;
            }
            if let Ok(p) = <&[u8; PAQUETE]>::try_from(self.resto.as_slice())
                && p[0] == SINCRONIA
            {
                con(p);
            }
            self.resto.clear();
        }
        while datos.len() >= PAQUETE {
            // La sincronía vale si también está en el paquete siguiente.
            if datos[0] != SINCRONIA || datos.get(PAQUETE).is_some_and(|&b| b != SINCRONIA) {
                self.perdidas = self.perdidas.wrapping_add(1);
                let salto = datos.iter().skip(1).position(|&b| b == SINCRONIA).map_or(datos.len(), |i| i + 1);
                datos = &datos[salto..];
                continue;
            }
            if let Some((p, sigue)) = datos.split_first_chunk::<PAQUETE>() {
                con(p);
                datos = sigue;
            }
        }
        if datos.first() == Some(&SINCRONIA) {
            self.resto.extend_from_slice(datos);
        }
    }

    pub fn vaciar(&mut self) {
        self.resto.clear();
    }
}

pub fn pid_de(p: &[u8; PAQUETE]) -> u16 {
    u16::from(p[1] & 0x1f) << 8 | u16::from(p[2])
}

/// La carga de un paquete y si en ella empieza una sección o un PES.
pub fn carga(p: &[u8; PAQUETE]) -> Option<(&[u8], bool)> {
    // Con error de transporte o sin carga no sirve.
    if p[1] & 0x80 != 0 || p[3] & 0x10 == 0 {
        return None;
    }
    let mut desde = 4;
    if p[3] & 0x20 != 0 {
        desde += 1 + usize::from(p[4]);
    }
    Some((p.get(desde..)?, p[1] & 0x40 != 0))
}

/// CRC-32 de las secciones: polinomio 0x04C11DB7, sin reflejar, desde todo unos.
pub fn crc32(datos: &[u8]) -> u32 {
    let mut c = u32::MAX;
    for &b in datos {
        c ^= u32::from(b) << 24;
        for _ in 0..8 {
            c = if c & 0x8000_0000 != 0 { (c << 1) ^ 0x04c1_1db7 } else { c << 1 };
        }
    }
    c
}

/// Junta las secciones de un identificador de paquete.
#[derive(Default)]
struct Seccion {
    datos: Vec<u8>,
    continuidad: u8,
    activa: bool,
}

/// Lo que mide como mucho una sección (la larga de 4096).
const MAX_SECCION: usize = 4096;

impl Seccion {
    fn agregar(&mut self, p: &[u8; PAQUETE], listas: &mut Vec<Vec<u8>>) {
        let Some((carga, inicio)) = carga(p) else { return };
        let continuidad = p[3] & 0x0f;
        if self.activa && continuidad != (self.continuidad + 1) & 0x0f {
            // Un paquete repetido es legal; un salto pierde la sección.
            if continuidad == self.continuidad {
                return;
            }
            self.activa = false;
        }
        self.continuidad = continuidad;
        let mut resto = carga;
        if inicio {
            let Some((&puntero, sigue)) = resto.split_first() else { return };
            let n = usize::from(puntero).min(sigue.len());
            if self.activa {
                self.datos.extend_from_slice(&sigue[..n]);
                self.sacar(listas);
            }
            self.datos.clear();
            self.activa = true;
            resto = &sigue[n..];
        } else if !self.activa {
            return;
        }
        self.datos.extend_from_slice(resto);
        self.sacar(listas);
    }

    fn sacar(&mut self, listas: &mut Vec<Vec<u8>>) {
        loop {
            if self.datos.len() < 3 {
                return;
            }
            // Tras la última sección del paquete viene relleno de unos.
            if self.datos[0] == 0xff {
                self.datos.clear();
                self.activa = false;
                return;
            }
            let largo = 3 + (usize::from(self.datos[1] & 0x0f) << 8 | usize::from(self.datos[2]));
            if largo > MAX_SECCION {
                self.datos.clear();
                self.activa = false;
                return;
            }
            if self.datos.len() < largo {
                return;
            }
            let s: Vec<u8> = self.datos.drain(..largo).collect();
            // Las de sintaxis larga llevan CRC.
            if largo >= 12 && s[1] & 0x80 != 0 && crc32(&s) == 0 {
                listas.push(s);
            }
        }
    }
}

/// Un flujo elemental de un programa.
#[derive(Clone, Debug)]
pub struct Elemental {
    /// `stream_type` de la PMT: 2 video MPEG-2, 0x1b H.264, 0x24 H.265, 3 y 4
    /// audio MPEG, 0x0f AAC, 0x81 AC-3.
    pub tipo: u8,
    pub pid: u16,
    pub idioma: [u8; 3],
    /// Las marcas de sus descriptores: subtítulos, teletexto, AC-3.
    pub descriptores: Vec<u8>,
}

#[derive(Clone, Debug, Default)]
pub struct Programa {
    pub numero: u16,
    pub pmt: u16,
    pub pcr: u16,
    pub nombre: String,
    pub proveedor: String,
    /// `service_type` (1 televisión, 2 radio, 0x19 televisión en alta).
    pub tipo: u8,
    /// Canal virtual de ATSC (mayor, menor).
    pub virtual_: Option<(u16, u16)>,
    pub flujos: Vec<Elemental>,
}

const PID_PAT: u16 = 0x0000;
const PID_SDT: u16 = 0x0011;
const PID_PSIP: u16 = 0x1ffb;
/// Programas que se guardan de un múltiplex como mucho.
const MAX_PROGRAMAS: usize = 256;

/// Lo que se va sabiendo de un múltiplex.
pub struct Tabla {
    secciones: Vec<(u16, Seccion)>,
    pub flujo: Option<u16>,
    pub programas: Vec<Programa>,
}

impl Default for Tabla {
    fn default() -> Tabla {
        Tabla::nueva()
    }
}

impl Tabla {
    pub fn nueva() -> Tabla {
        Tabla { secciones: Vec::new(), flujo: None, programas: Vec::new() }
    }

    /// Los identificadores que hay que recibir para armar la lista.
    pub fn pids(&self) -> Pids {
        let mut p = Pids::ninguno();
        for pid in [PID_PAT, PID_SDT, PID_PSIP] {
            p.poner(pid);
        }
        for q in &self.programas {
            p.poner(q.pmt);
        }
        p
    }

    /// Los de un programa: sus tablas, su reloj y sus flujos.
    pub fn pids_de(&self, numero: u16) -> Pids {
        let mut p = self.pids();
        if let Some(q) = self.programas.iter().find(|q| q.numero == numero) {
            p.poner(q.pcr);
            for f in &q.flujos {
                p.poner(f.pid);
            }
        }
        p
    }

    /// `true` cuando ya llegó la PMT de cada programa.
    pub fn completa(&self) -> bool {
        !self.programas.is_empty() && self.programas.iter().all(|p| !p.flujos.is_empty())
    }

    pub fn paquete(&mut self, p: &[u8; PAQUETE]) {
        let pid = pid_de(p);
        if pid != PID_PAT && pid != PID_SDT && pid != PID_PSIP && !self.programas.iter().any(|q| q.pmt == pid) {
            return;
        }
        let i = match self.secciones.iter().position(|(n, _)| *n == pid) {
            Some(i) => i,
            None => {
                self.secciones.push((pid, Seccion::default()));
                self.secciones.len() - 1
            }
        };
        let mut listas = Vec::new();
        self.secciones[i].1.agregar(p, &mut listas);
        for s in listas {
            match (pid, s[0]) {
                (PID_PAT, 0x00) => self.pat(&s),
                // SDT del múltiplex propio.
                (PID_SDT, 0x42) => self.sdt(&s),
                // VCT terrestre y de cable.
                (PID_PSIP, 0xc8 | 0xc9) => self.vct(&s),
                (_, 0x02) => self.pmt(pid, &s),
                _ => {}
            }
        }
    }

    fn programa(&mut self, numero: u16) -> Option<&mut Programa> {
        if let Some(i) = self.programas.iter().position(|p| p.numero == numero) {
            return Some(&mut self.programas[i]);
        }
        if self.programas.len() >= MAX_PROGRAMAS {
            return None;
        }
        self.programas.push(Programa { numero, pmt: 0x1fff, pcr: 0x1fff, ..Programa::default() });
        self.programas.last_mut()
    }

    fn pat(&mut self, s: &[u8]) {
        let Some(cuerpo) = cuerpo(s, 8) else { return };
        self.flujo = Some(u16::from_be_bytes([s[3], s[4]]));
        for e in cuerpo.chunks_exact(4) {
            let numero = u16::from_be_bytes([e[0], e[1]]);
            let pid = u16::from_be_bytes([e[2], e[3]]) & 0x1fff;
            // El 0 es la NIT, no un programa.
            if numero != 0
                && let Some(p) = self.programa(numero)
            {
                p.pmt = pid;
            }
        }
    }

    fn pmt(&mut self, pid: u16, s: &[u8]) {
        let Some(cuerpo) = cuerpo(s, 8) else { return };
        let numero = u16::from_be_bytes([s[3], s[4]]);
        if cuerpo.len() < 4 || !self.programas.iter().any(|p| p.numero == numero && p.pmt == pid) {
            return;
        }
        let pcr = u16::from_be_bytes([cuerpo[0], cuerpo[1]]) & 0x1fff;
        let info = usize::from(cuerpo[2] & 0x0f) << 8 | usize::from(cuerpo[3]);
        let mut resto = cuerpo.get(4 + info..).unwrap_or(&[]);
        let mut flujos = Vec::new();
        while resto.len() >= 5 {
            let tipo = resto[0];
            let elemental = u16::from_be_bytes([resto[1], resto[2]]) & 0x1fff;
            let largo = usize::from(resto[3] & 0x0f) << 8 | usize::from(resto[4]);
            let d = resto.get(5..5 + largo).unwrap_or(&[]);
            let mut f = Elemental { tipo, pid: elemental, idioma: [0; 3], descriptores: Vec::new() };
            for (marca, datos) in descriptores(d) {
                f.descriptores.push(marca);
                if marca == 0x0a && datos.len() >= 3 {
                    f.idioma = [datos[0], datos[1], datos[2]];
                }
            }
            flujos.push(f);
            resto = resto.get(5 + largo..).unwrap_or(&[]);
        }
        if let Some(p) = self.programa(numero) {
            p.pcr = pcr;
            p.flujos = flujos;
        }
    }

    fn sdt(&mut self, s: &[u8]) {
        let Some(cuerpo) = cuerpo(s, 8) else { return };
        // Tras la cabecera: la red de origen y un byte reservado.
        let mut resto = cuerpo.get(3..).unwrap_or(&[]);
        while resto.len() >= 5 {
            let numero = u16::from_be_bytes([resto[0], resto[1]]);
            let largo = usize::from(resto[3] & 0x0f) << 8 | usize::from(resto[4]);
            let d = resto.get(5..5 + largo).unwrap_or(&[]);
            for (marca, datos) in descriptores(d) {
                // service_descriptor: tipo, proveedor y nombre.
                if marca != 0x48 || datos.len() < 2 {
                    continue;
                }
                let n = usize::from(datos[1]);
                let proveedor = datos.get(2..2 + n).unwrap_or(&[]);
                let m = datos.get(2 + n).copied().map_or(0, usize::from);
                let nombre = datos.get(3 + n..3 + n + m).unwrap_or(&[]);
                if let Some(p) = self.programa(numero) {
                    p.tipo = datos[0];
                    p.proveedor = texto_dvb(proveedor);
                    p.nombre = texto_dvb(nombre);
                }
            }
            resto = resto.get(5 + largo..).unwrap_or(&[]);
        }
    }

    fn vct(&mut self, s: &[u8]) {
        // Cabecera larga, la versión del protocolo y cuántos canales.
        let Some(cuerpo) = cuerpo(s, 8) else { return };
        let Some((&cuantos, mut resto)) = cuerpo.get(1..).and_then(|c| c.split_first()) else { return };
        for _ in 0..cuantos {
            if resto.len() < 32 {
                return;
            }
            let nombre: Vec<u16> = resto[..14].chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).take_while(|&c| c != 0).collect();
            let canales = u32::from(resto[14] & 0x0f) << 16 | u32::from(resto[15]) << 8 | u32::from(resto[16]);
            let numero = u16::from_be_bytes([resto[24], resto[25]]);
            let tipo = resto[27] & 0x3f;
            let largo = usize::from(resto[30] & 0x03) << 8 | usize::from(resto[31]);
            if numero != 0
                && numero != 0xffff
                && let Some(p) = self.programa(numero)
            {
                p.nombre = String::from_utf16_lossy(&nombre);
                p.virtual_ = Some(((canales >> 10) as u16, (canales & 0x3ff) as u16));
                p.tipo = tipo;
            }
            resto = resto.get(32 + largo..).unwrap_or(&[]);
        }
    }
}

/// Lo que va entre la cabecera de `cabecera` bytes y el CRC.
fn cuerpo(s: &[u8], cabecera: usize) -> Option<&[u8]> {
    s.get(cabecera..s.len().checked_sub(4)?)
}

fn descriptores(mut d: &[u8]) -> impl Iterator<Item = (u8, &[u8])> {
    core::iter::from_fn(move || {
        let (&marca, resto) = d.split_first()?;
        let (&largo, resto) = resto.split_first()?;
        let (datos, sigue) = resto.split_at_checked(usize::from(largo))?;
        d = sigue;
        Some((marca, datos))
    })
}

/// Texto de las tablas DVB (EN 300 468, anexo A): UTF-8 si lo dice, y si no,
/// como Latin-1 (la tabla por defecto coincide con él en las letras ASCII).
fn texto_dvb(b: &[u8]) -> String {
    let (utf8, b) = match b.first() {
        Some(0x15) => (true, &b[1..]),
        Some(0x10) => (false, b.get(3..).unwrap_or(&[])),
        Some(&c) if c < 0x20 => (false, &b[1..]),
        _ => (false, b),
    };
    if utf8 {
        return String::from_utf8_lossy(b).into_owned();
    }
    // Los códigos de control (0x80..0x9f) marcan énfasis y saltos.
    b.iter().filter(|&&c| c >= 0x20 && !(0x7f..0xa0).contains(&c)).map(|&c| c as char).collect()
}
