//! Chunks: cómo una dirección lógica de Btrfs se vuelve una o más posiciones
//! físicas en los aparatos (perfiles single, DUP, RAID1, RAID1C3/4, RAID0,
//! RAID10, RAID5 y RAID6).
//!
//! En RAID5/6 cada fila de franjas tiene `n - p` franjas de datos (en orden
//! lógico) y `p` de paridad (P, y Q en RAID6); la fila `f` empieza en el
//! aparato `f % n` y la paridad va después de los datos, dando la vuelta.

use alloc::vec::Vec;

use crate::formato::*;

/// Una franja de un chunk: en qué aparato y desde qué posición física.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Franja {
    pub aparato: u64,
    pub fisico: u64,
    pub uuid_aparato: [u8; 16],
}

/// Un chunk: un rango lógico y dónde vive.
#[derive(Clone, Debug)]
pub struct Chunk {
    pub logico: u64,
    pub largo: u64,
    pub dueno: u64,
    pub largo_franja: u64,
    pub tipo: u64,
    pub alineacion: u32,
    pub ancho: u32,
    pub sector: u32,
    pub sub_franjas: u16,
    pub franjas: Vec<Franja>,
}

/// Un pedazo físico de un rango lógico: `(aparato, posición física, largo)`.
/// Un rango lógico puede dar varios pedazos seguidos (RAID0/10/5/6) y cada
/// pedazo varias copias (DUP, RAID1…).
#[derive(Clone, Debug)]
pub struct Pedazo {
    /// Posición lógica donde empieza el pedazo.
    pub logico: u64,
    pub largo: u64,
    /// Copias del pedazo: `(aparato, posición física)`. En RAID5/6, solo la
    /// franja de datos.
    pub copias: Vec<(u64, u64)>,
    /// En RAID5/6, la fila de franjas a la que pertenece.
    pub paridad: Option<Fila>,
}

/// Una fila de franjas de RAID5/6 a la altura de un pedazo: dónde está, en
/// cada franja, el rango que corresponde al pedazo.
#[derive(Clone, Debug)]
pub struct Fila {
    /// Las franjas de datos en orden lógico: `(aparato, posición física)`.
    pub datos: Vec<(u64, u64)>,
    /// Cuál de ellas es la del pedazo.
    pub indice: usize,
    pub p: (u64, u64),
    pub q: Option<(u64, u64)>,
}

impl Chunk {
    /// Lee un chunk del formato en disco (en el árbol de chunks o en el
    /// arreglo del superbloque). Devuelve el chunk y los bytes que ocupa.
    pub fn leer(logico: u64, b: &[u8]) -> Option<(Chunk, usize)> {
        if b.len() < CHUNK_FIJO {
            return None;
        }
        let num = u16_en(b, 44) as usize;
        let total = CHUNK_FIJO + num * CHUNK_FRANJA;
        if num == 0 || b.len() < total {
            return None;
        }
        let mut franjas = Vec::with_capacity(num);
        for i in 0..num {
            let o = CHUNK_FIJO + i * CHUNK_FRANJA;
            franjas.push(Franja { aparato: u64_en(b, o), fisico: u64_en(b, o + 8), uuid_aparato: uuid_en(b, o + 16) });
        }
        Some((
            Chunk {
                logico,
                largo: u64_en(b, 0),
                dueno: u64_en(b, 8),
                largo_franja: u64_en(b, 16),
                tipo: u64_en(b, 24),
                alineacion: u32_en(b, 32),
                ancho: u32_en(b, 36),
                sector: u32_en(b, 40),
                sub_franjas: u16_en(b, 46),
                franjas,
            },
            total,
        ))
    }

    /// El chunk en el formato del disco.
    pub fn a_bytes(&self) -> Vec<u8> {
        let mut v = alloc::vec![0u8; CHUNK_FIJO + self.franjas.len() * CHUNK_FRANJA];
        poner_u64(&mut v, 0, self.largo);
        poner_u64(&mut v, 8, self.dueno);
        poner_u64(&mut v, 16, self.largo_franja);
        poner_u64(&mut v, 24, self.tipo);
        poner_u32(&mut v, 32, self.alineacion);
        poner_u32(&mut v, 36, self.ancho);
        poner_u32(&mut v, 40, self.sector);
        poner_u16(&mut v, 44, self.franjas.len() as u16);
        poner_u16(&mut v, 46, self.sub_franjas);
        for (i, f) in self.franjas.iter().enumerate() {
            let o = CHUNK_FIJO + i * CHUNK_FRANJA;
            poner_u64(&mut v, o, f.aparato);
            poner_u64(&mut v, o + 8, f.fisico);
            v[o + 16..o + 32].copy_from_slice(&f.uuid_aparato);
        }
        v
    }

    pub fn fin(&self) -> u64 {
        self.logico + self.largo
    }

    /// Si el perfil es RAID5 o RAID6.
    pub fn es_paridad(&self) -> bool {
        self.tipo & (grupo::RAID5 | grupo::RAID6) != 0
    }

    /// Franjas de paridad por fila (0, 1 en RAID5, 2 en RAID6).
    pub fn franjas_paridad(&self) -> usize {
        if self.tipo & grupo::RAID6 != 0 {
            2
        } else if self.tipo & grupo::RAID5 != 0 {
            1
        } else {
            0
        }
    }

    /// Bytes de cada franja en el aparato.
    pub fn largo_por_franja(&self) -> u64 {
        let n = self.franjas.len() as u64;
        let t = self.tipo;
        if self.es_paridad() {
            self.largo / (n - self.franjas_paridad() as u64).max(1)
        } else if t & grupo::RAID0 != 0 {
            self.largo / n.max(1)
        } else if t & grupo::RAID10 != 0 {
            let sub = self.sub_franjas.max(1) as u64;
            self.largo / (n / sub).max(1)
        } else {
            self.largo
        }
    }

    /// Los pedazos físicos del rango lógico `[logico, logico + largo)`, que
    /// debe caber en el chunk.
    pub fn pedazos(&self, logico: u64, largo: u64) -> Vec<Pedazo> {
        let mut v = Vec::new();
        let t = self.tipo;
        let desp = logico - self.logico;
        if self.es_paridad() {
            let n = self.franjas.len();
            let np = self.franjas_paridad();
            let nd = n.saturating_sub(np).max(1);
            let lf = self.largo_franja.max(1);
            let mut d = desp;
            let fin = desp + largo;
            while d < fin {
                let nr = d / lf;
                let dentro = d % lf;
                let l = (lf - dentro).min(fin - d);
                let fila = nr / nd as u64;
                let indice = (nr % nd as u64) as usize;
                let en = |k: usize| {
                    let f = &self.franjas[(fila as usize + k) % n];
                    (f.aparato, f.fisico + fila * lf + dentro)
                };
                let datos: Vec<(u64, u64)> = (0..nd).map(en).collect();
                let p = en(nd);
                let q = if np == 2 { Some(en(nd + 1)) } else { None };
                v.push(Pedazo {
                    logico: self.logico + d,
                    largo: l,
                    copias: alloc::vec![datos[indice]],
                    paridad: Some(Fila { datos, indice, p, q }),
                });
                d += l;
            }
            return v;
        }
        if t & (grupo::RAID0 | grupo::RAID10) == 0 {
            let copias = self.franjas.iter().map(|f| (f.aparato, f.fisico + desp)).collect();
            v.push(Pedazo { logico, largo, copias, paridad: None });
            return v;
        }
        let lf = self.largo_franja.max(1);
        let sub = if t & grupo::RAID10 != 0 { self.sub_franjas.max(1) as u64 } else { 1 };
        let grupos = (self.franjas.len() as u64 / sub).max(1);
        let mut d = desp;
        let fin = desp + largo;
        while d < fin {
            let nr = d / lf;
            let dentro = d % lf;
            let n = (lf - dentro).min(fin - d);
            let grupo_franja = nr % grupos;
            let fila = nr / grupos;
            let fisico_rel = fila * lf + dentro;
            let mut copias = Vec::new();
            for k in 0..sub {
                let f = &self.franjas[(grupo_franja * sub + k) as usize];
                copias.push((f.aparato, f.fisico + fisico_rel));
            }
            v.push(Pedazo { logico: self.logico + d, largo: n, copias, paridad: None });
            d += n;
        }
        v
    }

    /// Las posiciones lógicas de este chunk que caen sobre `fisico` en el
    /// aparato `aparato` (para excluir las copias del superbloque).
    pub fn logicos_de_fisico(&self, aparato: u64, fisico: u64) -> Vec<u64> {
        let mut v = Vec::new();
        let por_franja = self.largo_por_franja();
        let t = self.tipo;
        let lf = self.largo_franja.max(1);
        for (i, f) in self.franjas.iter().enumerate() {
            if f.aparato != aparato || fisico < f.fisico || fisico >= f.fisico + por_franja {
                continue;
            }
            let rel = fisico - f.fisico;
            let logico = if self.es_paridad() {
                let n = self.franjas.len() as u64;
                let nd = n - self.franjas_paridad() as u64;
                let fila = rel / lf;
                // Toda la fila: si una copia del superbloque cae en una
                // franja (de datos o de paridad), la fila entera queda fuera,
                // porque escribir en cualquier franja de datos reescribe la
                // paridad.
                self.logico + fila * nd * lf
            } else if t & (grupo::RAID0 | grupo::RAID10) != 0 {
                let sub = if t & grupo::RAID10 != 0 { self.sub_franjas.max(1) as u64 } else { 1 };
                let grupos = (self.franjas.len() as u64 / sub).max(1);
                let fila = rel / lf;
                let dentro = rel % lf;
                let nr = fila * grupos + (i as u64 / sub);
                self.logico + nr * lf + dentro
            } else {
                self.logico + rel
            };
            if !v.contains(&logico) {
                v.push(logico);
            }
        }
        v
    }
}

/// Lee los chunks del arreglo del sistema del superbloque.
pub fn chunks_del_arreglo(arreglo: &[u8]) -> Option<Vec<Chunk>> {
    let mut v = Vec::new();
    let mut o = 0usize;
    while o < arreglo.len() {
        if o + CLAVE > arreglo.len() {
            return None;
        }
        let clave = Clave::leer(arreglo, o);
        o += CLAVE;
        if clave.tipo != tipo::CHUNK {
            return None;
        }
        let (c, n) = Chunk::leer(clave.desp, &arreglo[o..])?;
        o += n;
        v.push(c);
    }
    Some(v)
}

/// Nombre legible del perfil de un grupo o chunk.
pub fn nombre_perfil(tipo: u64) -> &'static str {
    if tipo & grupo::DUP != 0 {
        "DUP"
    } else if tipo & grupo::RAID1 != 0 {
        "RAID1"
    } else if tipo & grupo::RAID1C3 != 0 {
        "RAID1C3"
    } else if tipo & grupo::RAID1C4 != 0 {
        "RAID1C4"
    } else if tipo & grupo::RAID10 != 0 {
        "RAID10"
    } else if tipo & grupo::RAID0 != 0 {
        "RAID0"
    } else if tipo & grupo::RAID5 != 0 {
        "RAID5"
    } else if tipo & grupo::RAID6 != 0 {
        "RAID6"
    } else {
        "single"
    }
}

/// Nombre legible de los tipos de un grupo o chunk.
pub fn nombre_tipo(tipo: u64) -> &'static str {
    let t = tipo & grupo::TIPOS;
    if t == grupo::DATOS | grupo::METADATOS {
        "datos+metadatos"
    } else if t == grupo::DATOS {
        "datos"
    } else if t == grupo::METADATOS {
        "metadatos"
    } else if t == grupo::SISTEMA {
        "sistema"
    } else {
        "mezcla rara"
    }
}
