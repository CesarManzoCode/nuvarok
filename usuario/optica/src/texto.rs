//! El texto de un CD de audio (CD-TEXT): títulos e intérpretes en paquetes de 18
//! bytes, que van en la entrada del disco. Se escribe un solo idioma, en
//! ISO 8859-1; se lee el primero que traiga el disco.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::almacenamiento::{ClaseFallo, FalloOrden};

/// Bytes de un paquete.
pub const PAQUETE: usize = 18;
/// Los textos que se guardan, en el orden de su código (0x80 en adelante).
pub const CLASES: [&str; 6] = ["título", "intérprete", "letra", "música", "arreglo", "mensaje"];
/// Códigos de producto del disco (UPC/EAN) y de grabación de cada pista (ISRC).
const CODIGOS: u8 = 0x8e;
const TAMANOS: u8 = 0x8f;
/// Los paquetes de un idioma, contando los tres que dicen cuántos son.
const MAX_PAQUETES: usize = 256;
/// El idioma que se declara: inglés, el que todo lector espera.
const IDIOMA: u8 = 0x09;

/// Uno por cada una de `CLASES`; vacío si no hay.
pub type Textos = [String; 6];

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TextosDisco {
    pub disco: Textos,
    pub pistas: Vec<Textos>,
    /// UPC/EAN del disco, 13 cifras.
    pub catalogo: String,
    /// El ISRC de cada pista; los que falten van vacíos.
    pub isrc: Vec<String>,
}

fn crc(datos: &[u8]) -> u16 {
    let mut r = 0u16;
    for b in datos {
        r ^= u16::from(*b) << 8;
        for _ in 0..8 {
            r = if r & 0x8000 != 0 { r << 1 ^ 0x1021 } else { r << 1 };
        }
    }
    !r
}

fn latin1(t: &str) -> Result<Vec<u8>, FalloOrden> {
    t.chars()
        .map(|c| match u8::try_from(u32::from(c)) {
            Ok(b) if !c.is_control() => Ok(b),
            _ => Err(FalloOrden::nuevo(ClaseFallo::Argumento, format!("«{}» lleva «{}», que el texto de un CD no admite", t, c.escape_default()))),
        })
        .collect()
}

/// Los paquetes que se van armando.
#[derive(Default)]
struct Bloque {
    paquetes: Vec<[u8; PAQUETE]>,
    /// Cuántos hay de cada código.
    cuentas: [u8; 16],
}

impl Bloque {
    /// Los textos seguidos de un código, cada uno con su cero, desde el del disco.
    fn textos(&mut self, codigo: u8, textos: &[Vec<u8>], primera: u8) {
        let mut p = [0u8; PAQUETE];
        let mut usados = 12;
        for (i, t) in textos.iter().enumerate() {
            // Un tabulador: igual que el de la pista anterior.
            let repite = i > 1 && !t.is_empty() && textos[i - 1] == *t;
            let cuerpo: &[u8] = if repite { b"\t" } else { t };
            let pista = if i == 0 { 0 } else { primera.saturating_add((i - 1) as u8) };
            for (k, b) in cuerpo.iter().chain(&[0]).enumerate() {
                if usados == 12 {
                    if p[0] != 0 {
                        self.cerrar(p);
                    }
                    p = [0; PAQUETE];
                    // Cuántas letras de este texto quedaron en los de antes.
                    p[..4].copy_from_slice(&[codigo, pista, self.paquetes.len() as u8, k.min(15) as u8]);
                    usados = 0;
                }
                p[4 + usados] = *b;
                usados += 1;
            }
        }
        if p[0] != 0 {
            self.cerrar(p);
        }
    }

    fn cerrar(&mut self, mut p: [u8; PAQUETE]) {
        let c = crc(&p[..16]);
        p[16..].copy_from_slice(&c.to_be_bytes());
        let cuenta = &mut self.cuentas[usize::from(p[0] & 0xf)];
        *cuenta = cuenta.saturating_add(1);
        self.paquetes.push(p);
    }
}

impl TextosDisco {
    /// Los paquetes para grabar; vacío si no hay ningún texto. `primera` es el
    /// número de la primera pista.
    pub fn codificar(&self, primera: u8) -> Result<Vec<u8>, FalloOrden> {
        let mut b = Bloque::default();
        for i in 0..CLASES.len() {
            if self.disco[i].is_empty() && self.pistas.iter().all(|p| p[i].is_empty()) {
                continue;
            }
            let todos = core::iter::once(&self.disco).chain(&self.pistas).map(|t| latin1(&t[i])).collect::<Result<Vec<_>, _>>()?;
            b.textos(0x80 + i as u8, &todos, primera);
        }
        // Los códigos solos no son texto: ya van en el índice del disco.
        if b.paquetes.is_empty() {
            return Ok(Vec::new());
        }
        if !self.catalogo.is_empty() || self.isrc.iter().any(|x| !x.is_empty()) {
            let suyos = (0..self.pistas.len()).map(|i| self.isrc.get(i).map_or("", String::as_str));
            let todos = core::iter::once(self.catalogo.as_str()).chain(suyos).map(latin1).collect::<Result<Vec<_>, _>>()?;
            b.textos(CODIGOS, &todos, primera);
        }
        let total = b.paquetes.len() + 3;
        if total > MAX_PAQUETES {
            return Err(FalloOrden::nuevo(ClaseFallo::Argumento, format!("los textos ocupan {} paquetes y en un CD caben {}", total, MAX_PAQUETES)));
        }
        let mut t = [0u8; 36];
        t[1] = primera;
        t[2] = primera.saturating_add((self.pistas.len() as u8).saturating_sub(1));
        t[4..20].copy_from_slice(&b.cuentas);
        t[19] = 3;
        t[20] = (total - 1) as u8;
        t[28] = IDIOMA;
        for (i, parte) in t.chunks_exact(12).enumerate() {
            let mut p = [0u8; PAQUETE];
            p[..4].copy_from_slice(&[TAMANOS, i as u8, b.paquetes.len() as u8, 0]);
            p[4..16].copy_from_slice(parte);
            b.cerrar(p);
        }
        Ok(b.paquetes.concat())
    }

    /// Los de un disco (`Optica::texto_cd`). Un paquete dañado se salta.
    pub fn leer(b: &[u8]) -> TextosDisco {
        let mut t = TextosDisco::default();
        let buenos: Vec<&[u8]> = b
            .chunks_exact(PAQUETE)
            // Del primer idioma y con letras de un byte.
            .filter(|p| p[3] & 0xf0 == 0 && crc(&p[..16]).to_be_bytes() == p[16..18])
            .collect();
        for codigo in (0x80..0x80 + CLASES.len() as u8).chain([CODIGOS]) {
            let suyos = buenos.iter().filter(|p| p[0] == codigo);
            let Some(primero) = suyos.clone().next() else { continue };
            let mut pista = usize::from(primero[1] & 0x7f);
            let corrido: Vec<u8> = suyos.flat_map(|p| p[4..16].iter().copied()).collect();
            let mut anterior = String::new();
            for trozo in corrido.split(|c| *c == 0) {
                let texto: String = trozo.iter().map(|c| char::from(*c)).collect();
                let texto = if texto == "\t" { anterior } else { texto };
                anterior = texto.clone();
                // Los ceros del final parecen textos vacíos de pistas que no hay.
                if !texto.is_empty() && pista <= 99 {
                    t.poner(codigo, pista, texto);
                }
                pista += 1;
            }
        }
        t
    }

    fn poner(&mut self, codigo: u8, pista: usize, texto: String) {
        if pista > self.pistas.len() {
            self.pistas.resize_with(pista, Textos::default);
            self.isrc.resize(pista, String::new());
        }
        let lugar = match (codigo, pista) {
            (CODIGOS, 0) => &mut self.catalogo,
            (CODIGOS, n) => &mut self.isrc[n - 1],
            (c, 0) => &mut self.disco[usize::from(c & 7)],
            (c, n) => &mut self.pistas[n - 1][usize::from(c & 7)],
        };
        *lugar = texto;
    }
}
