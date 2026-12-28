//! Mapa de bits interno de intención de escritura, en el formato de md: una
//! cabecera de 256 bytes y un bit por tramo, el menos significativo primero.
//! Un bit puesto dice que en ese tramo puede haber escrituras a medias.

use alloc::vec;
use alloc::vec::Vec;

const MAGIA_MAPA: u32 = 0x6d74_6962;
/// Versión normal (enteros little endian).
const VERSION: u32 = 4;
/// Enteros del procesador que lo escribió: en x86, los mismos.
const VERSION_VIEJA: u32 = 3;
pub const CABECERA: usize = 256;
/// Bytes que se reescriben juntos.
pub const PAGINA: usize = 4096;

const UUID: usize = 8;
pub const EVENTOS: usize = 24;
const EVENTOS_LIMPIO: usize = 32;
const TOTAL: usize = 40;
const TROZO: usize = 52;
const ESPERA: usize = 56;
/// Punto de una comprobación a medias. md no guarda ese punto; va en el
/// relleno de la cabecera, que conserva sin mirarlo.
const PUNTO: usize = 136;
const MAGIA_PUNTO: u32 = 0x5043_564e; // "NVCP"

#[derive(Clone)]
pub struct Mapa {
    cabecera: [u8; CABECERA],
    /// Byte donde empiezan los bits: tras la cabecera en md, en la página
    /// siguiente en un volumen de Intel.
    inicio: usize,
    bits: Vec<u8>,
    /// Sectores que cubre cada bit.
    pub trozo: u64,
    /// Sectores que cubre el mapa.
    pub total: u64,
    /// Sectores entre el superbloque y el mapa.
    pub desde_sb: i32,
    /// Sectores reservados para él.
    pub area: u64,
    /// Páginas cambiadas desde la última escritura.
    sucias: Vec<bool>,
}

/// Bits que caben en un área de `sectores`.
pub fn caben(sectores: u64) -> u64 {
    caben_en(CABECERA, sectores)
}

pub fn caben_en(inicio: usize, sectores: u64) -> u64 {
    (sectores * 512).saturating_sub(inicio as u64) * 8
}

impl Mapa {
    pub fn nuevo(uuid: [u8; 16], total: u64, trozo: u64, desde_sb: i32, area: u64) -> Mapa {
        Mapa::nuevo_en(CABECERA, uuid, total, trozo, desde_sb, area)
    }

    /// Como `nuevo`, con los bits desde el byte `inicio`.
    pub fn nuevo_en(inicio: usize, uuid: [u8; 16], total: u64, trozo: u64, desde_sb: i32, area: u64) -> Mapa {
        let mut cabecera = [0u8; CABECERA];
        cabecera[0..4].copy_from_slice(&MAGIA_MAPA.to_le_bytes());
        cabecera[4..8].copy_from_slice(&VERSION.to_le_bytes());
        cabecera[UUID..UUID + 16].copy_from_slice(&uuid);
        cabecera[ESPERA..ESPERA + 4].copy_from_slice(&5u32.to_le_bytes());
        let mut m = Mapa { cabecera, inicio, bits: Vec::new(), trozo, total: 0, desde_sb, area, sucias: Vec::new() };
        m.medir(total);
        m
    }

    /// Lee la cabecera de una imagen; `None` si no es un mapa de `uuid`.
    pub fn interpretar(primera: &[u8], uuid: &[u8; 16], total: u64, desde_sb: i32, area: u64) -> Option<Mapa> {
        Mapa::interpretar_en(CABECERA, primera, uuid, total, desde_sb, area)
    }

    /// Como `interpretar`, con los bits desde el byte `inicio`.
    pub fn interpretar_en(inicio: usize, primera: &[u8], uuid: &[u8; 16], total: u64, desde_sb: i32, area: u64) -> Option<Mapa> {
        if primera.len() < CABECERA {
            return None;
        }
        let u32_en = |en: usize| u32::from_le_bytes([primera[en], primera[en + 1], primera[en + 2], primera[en + 3]]);
        let version = u32_en(4);
        let trozo_bytes = u64::from(u32_en(TROZO));
        if u32_en(0) != MAGIA_MAPA || !(version == VERSION || version == VERSION_VIEJA) || &primera[UUID..UUID + 16] != uuid {
            return None;
        }
        if trozo_bytes < 512 || !trozo_bytes.is_power_of_two() || total.div_ceil(trozo_bytes / 512) > caben_en(inicio, area) {
            return None;
        }
        let mut cabecera = [0u8; CABECERA];
        cabecera.copy_from_slice(&primera[..CABECERA]);
        let mut m = Mapa { cabecera, inicio, bits: Vec::new(), trozo: trozo_bytes / 512, total: 0, desde_sb, area, sucias: Vec::new() };
        m.medir(total);
        Some(m)
    }

    fn medir(&mut self, total: u64) {
        self.total = total;
        self.bits.resize(self.cantidad().div_ceil(8) as usize, 0);
        self.sucias = vec![true; (self.inicio + self.bits.len()).div_ceil(PAGINA)];
        self.cabecera[TOTAL..TOTAL + 8].copy_from_slice(&total.to_le_bytes());
        self.cabecera[TROZO..TROZO + 4].copy_from_slice(&((self.trozo * 512) as u32).to_le_bytes());
    }

    /// Cubre `total` sectores, agrandando el tramo de cada bit si no caben.
    pub fn redimensionar(&mut self, total: u64) {
        while total.div_ceil(self.trozo) > caben_en(self.inicio, self.area) {
            let viejos: Vec<u64> = (0..self.cantidad()).filter(|&i| self.puesto(i)).collect();
            self.trozo *= 2;
            self.bits.iter_mut().for_each(|b| *b = 0);
            for i in viejos {
                self.bits[(i / 16) as usize] |= 1 << (i / 2 % 8);
            }
        }
        self.medir(total);
    }

    pub fn cantidad(&self) -> u64 {
        self.total.div_ceil(self.trozo)
    }

    pub fn puesto(&self, i: u64) -> bool {
        self.bits.get((i / 8) as usize).is_some_and(|b| b & (1 << (i % 8)) != 0)
    }

    fn cambiar(&mut self, i: u64, valor: bool) -> bool {
        if i >= self.cantidad() || self.puesto(i) == valor {
            return false;
        }
        self.bits[(i / 8) as usize] ^= 1 << (i % 8);
        self.sucias[(self.inicio + (i / 8) as usize) / PAGINA] = true;
        true
    }

    /// Pone los bits de los sectores `[desde, hasta)`; dice si alguno cambió.
    pub fn marcar(&mut self, desde: u64, hasta: u64) -> bool {
        let hasta = hasta.min(self.total);
        if desde >= hasta {
            return false;
        }
        let mut cambio = false;
        for i in desde / self.trozo..=(hasta - 1) / self.trozo {
            cambio |= self.cambiar(i, true);
        }
        cambio
    }

    pub fn quitar(&mut self, i: u64) {
        self.cambiar(i, false);
    }

    /// Deja puestos solo los bits que están también en `otro`.
    pub fn dejar(&mut self, otro: Option<&Mapa>) {
        for i in 0..self.cantidad() {
            if !otro.is_some_and(|o| o.puesto(i)) {
                self.cambiar(i, false);
            }
        }
    }

    pub fn puestos(&self) -> u64 {
        self.bits.iter().map(|b| u64::from(b.count_ones())).sum()
    }

    /// Suma los bits de la imagen leída del disco (cabecera incluida).
    pub fn sumar(&mut self, imagen: &[u8]) {
        for (b, v) in self.bits.iter_mut().zip(imagen.iter().skip(self.inicio)) {
            *b |= *v;
        }
    }

    /// Bytes de cabecera y bits.
    pub fn largo(&self) -> usize {
        self.inicio + self.bits.len()
    }

    fn u64_en(&self, en: usize) -> u64 {
        let mut b = [0u8; 8];
        b.copy_from_slice(&self.cabecera[en..en + 8]);
        u64::from_le_bytes(b)
    }

    pub fn eventos(&self) -> u64 {
        self.u64_en(EVENTOS)
    }

    /// La cabecera tal como va al medio.
    pub fn cabecera(&self) -> [u8; CABECERA] {
        self.cabecera
    }

    /// Anota la cuenta de eventos; `limpia` si no falta ningún miembro, que
    /// es cuando se pueden quitar bits.
    pub fn poner_eventos(&mut self, eventos: u64, limpia: bool) {
        self.cabecera[EVENTOS..EVENTOS + 8].copy_from_slice(&eventos.to_le_bytes());
        if limpia {
            self.cabecera[EVENTOS_LIMPIO..EVENTOS_LIMPIO + 8].copy_from_slice(&eventos.to_le_bytes());
        }
        self.sucias[0] = true;
    }

    /// El punto guardado de una comprobación: (posición, diferencias, repara).
    pub fn punto(&self) -> Option<(u64, u64, bool)> {
        let magia = u32::from_le_bytes([self.cabecera[PUNTO], self.cabecera[PUNTO + 1], self.cabecera[PUNTO + 2], self.cabecera[PUNTO + 3]]);
        (magia == MAGIA_PUNTO).then(|| (self.u64_en(PUNTO + 8), self.u64_en(PUNTO + 16), self.cabecera[PUNTO + 4] != 0))
    }

    pub fn poner_punto(&mut self, punto: Option<(u64, u64, bool)>) {
        self.cabecera[PUNTO..PUNTO + 24].fill(0);
        if let Some((en, diferencias, repara)) = punto {
            self.cabecera[PUNTO..PUNTO + 4].copy_from_slice(&MAGIA_PUNTO.to_le_bytes());
            self.cabecera[PUNTO + 4] = u8::from(repara);
            self.cabecera[PUNTO + 8..PUNTO + 16].copy_from_slice(&en.to_le_bytes());
            self.cabecera[PUNTO + 16..PUNTO + 24].copy_from_slice(&diferencias.to_le_bytes());
        }
        self.sucias[0] = true;
    }

    /// Las páginas cambiadas: (desplazamiento en bytes, contenido), con el
    /// largo redondeado al bloque `bs`.
    pub fn paginas_sucias(&self, bs: usize) -> Vec<(usize, Vec<u8>)> {
        let fin = self.largo().next_multiple_of(bs);
        let mut v = Vec::new();
        for (p, _) in self.sucias.iter().enumerate().filter(|(_, s)| **s) {
            let desde = p * PAGINA;
            let mut pagina = vec![0u8; PAGINA.min(fin - desde)];
            for (i, b) in pagina.iter_mut().enumerate() {
                let en = desde + i;
                *b = if en < self.inicio { self.cabecera.get(en).copied().unwrap_or(0) } else { self.bits.get(en - self.inicio).copied().unwrap_or(0) };
            }
            v.push((desde, pagina));
        }
        v
    }

    pub fn escritas(&mut self) {
        self.sucias.iter_mut().for_each(|s| *s = false);
    }

    pub fn ensuciar(&mut self) {
        self.sucias.iter_mut().for_each(|s| *s = true);
    }
}
