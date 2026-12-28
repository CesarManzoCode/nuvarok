//! La EEPROM del AR9170 (formato del AR5416, 2368 bytes a partir de 0x1600),
//! leída como registros por el firmware (I-096).

use alloc::vec::Vec;

use controlador::Fallo;

use crate::enlace::Transporte;

const DIRECCION: u32 = 0x1600;
const LARGO: usize = 2368;
/// Lo que mide la cabecera de cada banda.
const MODAL: usize = 91;

pub struct Eeprom(Vec<u8>);

/// Los números de una banda.
pub struct Modal<'a>(&'a [u8]);

impl Modal<'_> {
    pub fn byte(&self, i: usize) -> u8 {
        self.0.get(i).copied().unwrap_or(0)
    }

    pub fn palabra(&self, i: usize) -> u32 {
        u32::from_le_bytes([self.byte(i), self.byte(i + 1), self.byte(i + 2), self.byte(i + 3)])
    }
}

/// Una potencia objetivo: la frecuencia codificada y hasta 8 potencias.
#[derive(Clone, Copy, Default)]
pub struct Objetivo {
    pub canal: u8,
    pub potencia: [u8; 8],
}

impl Eeprom {
    pub fn leer(t: &mut Transporte) -> Result<Eeprom, Fallo> {
        let registros: Vec<u32> = (0..LARGO as u32 / 4).map(|i| DIRECCION + 4 * i).collect();
        let mut bytes = Vec::with_capacity(LARGO);
        // De a 8 palabras, como cabe en la memoria del cargador.
        for grupo in registros.chunks(8) {
            for v in t.leer(grupo)? {
                bytes.extend_from_slice(&v.to_le_bytes());
            }
        }
        let e = Eeprom(bytes);
        if e.u16(0) == 0xffff {
            return Err(Fallo::protocolo("la EEPROM del adaptador está en blanco"));
        }
        if e.cadenas_rx() == 0 || e.cadenas_tx() == 0 || !(e.tiene_2g() || e.tiene_5g()) {
            return Err(Fallo::protocolo("la EEPROM del adaptador no dice qué antenas y bandas tiene"));
        }
        Ok(e)
    }

    fn byte(&self, i: usize) -> u8 {
        self.0.get(i).copied().unwrap_or(0xff)
    }

    fn u16(&self, i: usize) -> u16 {
        u16::from_le_bytes([self.byte(i), self.byte(i + 1)])
    }

    pub fn tiene_5g(&self) -> bool {
        self.byte(6) & 1 != 0
    }

    pub fn tiene_2g(&self) -> bool {
        self.byte(6) & 2 != 0
    }

    pub fn dominio(&self) -> u16 {
        self.u16(8)
    }

    pub fn mac(&self) -> [u8; 6] {
        core::array::from_fn(|i| self.byte(12 + i))
    }

    pub fn cadenas_rx(&self) -> u8 {
        self.byte(18) & 7
    }

    pub fn cadenas_tx(&self) -> u8 {
        self.byte(19) & 7
    }

    pub fn modal(&self, es_2g: bool) -> Modal<'_> {
        let desde = 128 + if es_2g { MODAL } else { 0 };
        Modal(self.0.get(desde..desde + MODAL).unwrap_or(&[]))
    }

    /// Las frecuencias codificadas en que se calibró la banda.
    pub fn pilares(&self, es_2g: bool) -> Vec<u8> {
        let (desde, n) = if es_2g { (318, 4) } else { (310, 8) };
        (desde..desde + n).map(|i| self.byte(i)).take_while(|&f| f != 0xff).collect()
    }

    /// Las cuatro curvas potencia/detector (cinco puntos) de una cadena en un
    /// pilar: primero las potencias, después las lecturas.
    pub fn curvas(&self, es_2g: bool, cadena: usize, pilar: usize) -> ([[u8; 5]; 4], [[u8; 5]; 4]) {
        let base = if es_2g { 962 + (cadena * 4 + pilar) * 40 } else { 322 + (cadena * 8 + pilar) * 40 };
        let curva = |desde: usize| core::array::from_fn(|g| core::array::from_fn(|i| self.byte(desde + g * 5 + i)));
        (curva(base), curva(base + 20))
    }

    fn objetivos(&self, desde: usize, n: usize, potencias: usize) -> Vec<Objetivo> {
        (0..n)
            .map(|k| {
                let i = desde + k * (1 + potencias);
                let mut o = Objetivo { canal: self.byte(i), potencia: [0; 8] };
                for (j, p) in o.potencia.iter_mut().take(potencias).enumerate() {
                    *p = self.byte(i + 1 + j);
                }
                o
            })
            .take_while(|o| o.canal != 0xff)
            .collect()
    }

    pub fn objetivos_legados_5g(&self) -> Vec<Objetivo> {
        self.objetivos(1282, 8, 4)
    }

    pub fn objetivos_ht_5g(&self, ancho_40: bool) -> Vec<Objetivo> {
        self.objetivos(if ancho_40 { 1394 } else { 1322 }, 8, 8)
    }

    pub fn objetivos_cck(&self) -> Vec<Objetivo> {
        self.objetivos(1466, 3, 4)
    }

    pub fn objetivos_ofdm_2g(&self) -> Vec<Objetivo> {
        self.objetivos(1481, 4, 4)
    }

    pub fn objetivos_ht_2g(&self, ancho_40: bool) -> Vec<Objetivo> {
        self.objetivos(if ancho_40 { 1537 } else { 1501 }, 4, 8)
    }

    /// Los índices de las tablas de límites por norma.
    pub fn indices_ctl(&self) -> [u8; 24] {
        core::array::from_fn(|i| self.byte(1573 + i))
    }

    /// Los ocho bordes de una tabla de límites que corresponden a enviar con dos
    /// cadenas (también con una: así quedó calibrada).
    pub fn bordes(&self, tabla: usize) -> [(u8, u8); 8] {
        let base = 1597 + tabla * 32 + 16;
        core::array::from_fn(|i| (self.byte(base + 2 * i), self.byte(base + 2 * i + 1)))
    }
}
