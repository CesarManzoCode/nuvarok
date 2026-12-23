//! LZMA2 y el LZMA que lleva dentro. Cada trozo trae a lo sumo 64 KiB
//! comprimidos y 2 MiB descomprimidos: se leen y se producen enteros.

use alloc::vec;
use alloc::vec::Vec;

use crate::fuente::Fuente;
use crate::{Error, Leer};

const MAL: Error = Error::Datos("xz: datos LZMA inválidos");

/// La probabilidad de un bit, en 2^-11.
type Prob = u16;
const MITAD: Prob = 1024;

struct Rango<'a> {
    d: &'a [u8],
    pos: usize,
    rango: u32,
    codigo: u32,
    /// Se pidieron más bytes de los que trae el trozo.
    pasado: bool,
}

impl<'a> Rango<'a> {
    fn nuevo(d: &'a [u8]) -> Result<Rango<'a>, Error> {
        match d {
            [0, a, b, c, e, ..] => {
                Ok(Rango { d, pos: 5, rango: u32::MAX, codigo: u32::from_be_bytes([*a, *b, *c, *e]), pasado: false })
            }
            _ => Err(MAL),
        }
    }

    fn normalizar(&mut self) {
        if self.rango < 1 << 24 {
            self.rango <<= 8;
            let b = self.d.get(self.pos).copied();
            self.pasado |= b.is_none();
            self.pos += 1;
            self.codigo = (self.codigo << 8) | u32::from(b.unwrap_or(0));
        }
    }

    fn bit(&mut self, p: &mut Prob) -> usize {
        self.normalizar();
        let limite = (self.rango >> 11) * u32::from(*p);
        if self.codigo < limite {
            self.rango = limite;
            *p += (2048 - *p) >> 5;
            0
        } else {
            self.rango -= limite;
            self.codigo -= limite;
            *p -= *p >> 5;
            1
        }
    }

    fn directos(&mut self, n: u32) -> u32 {
        let mut r = 0u32;
        for _ in 0..n {
            self.normalizar();
            self.rango >>= 1;
            let si = self.codigo >= self.rango;
            if si {
                self.codigo -= self.rango;
            }
            r = (r << 1) | u32::from(si);
        }
        r
    }

    fn arbol(&mut self, p: &mut [Prob], bits: u32) -> usize {
        let mut m = 1;
        for _ in 0..bits {
            m = (m << 1) | self.bit(&mut p[m]);
        }
        m - (1 << bits)
    }

    /// Como `arbol` con los bits del menos significativo al más, con las
    /// probabilidades desde `p[base]`.
    fn al_reves(&mut self, p: &mut [Prob], base: usize, bits: u32) -> u32 {
        let mut m = 1;
        let mut r = 0;
        for i in 0..bits {
            let b = self.bit(&mut p[base + m]);
            m = (m << 1) | b;
            r |= (b as u32) << i;
        }
        r
    }
}

struct Largos {
    eleccion: [Prob; 2],
    bajo: [[Prob; 8]; 16],
    medio: [[Prob; 8]; 16],
    alto: [Prob; 256],
}

impl Largos {
    fn nuevos() -> Largos {
        Largos { eleccion: [MITAD; 2], bajo: [[MITAD; 8]; 16], medio: [[MITAD; 8]; 16], alto: [MITAD; 256] }
    }

    /// El largo menos 2.
    fn leer(&mut self, r: &mut Rango<'_>, estado_pos: usize) -> usize {
        if r.bit(&mut self.eleccion[0]) == 0 {
            r.arbol(&mut self.bajo[estado_pos], 3)
        } else if r.bit(&mut self.eleccion[1]) == 0 {
            8 + r.arbol(&mut self.medio[estado_pos], 3)
        } else {
            16 + r.arbol(&mut self.alto, 8)
        }
    }
}

struct Modelo {
    lc: u32,
    lp: u32,
    pb: u32,
    es_coincidencia: [Prob; 192],
    es_repetida: [Prob; 12],
    rep0: [Prob; 12],
    rep1: [Prob; 12],
    rep2: [Prob; 12],
    rep0_larga: [Prob; 192],
    ranura: [[Prob; 64]; 4],
    especiales: [Prob; 115],
    alineacion: [Prob; 16],
    largos: Largos,
    largos_rep: Largos,
    literales: Vec<Prob>,
    estado: usize,
    reps: [u32; 4],
}

impl Modelo {
    fn nuevo(propiedades: u8) -> Result<Modelo, Error> {
        let d = u32::from(propiedades);
        let (lc, lp, pb) = (d % 9, (d / 9) % 5, d / 45);
        if d >= 225 || lc + lp > 4 {
            return Err(MAL);
        }
        Ok(Modelo {
            lc,
            lp,
            pb,
            es_coincidencia: [MITAD; 192],
            es_repetida: [MITAD; 12],
            rep0: [MITAD; 12],
            rep1: [MITAD; 12],
            rep2: [MITAD; 12],
            rep0_larga: [MITAD; 192],
            ranura: [[MITAD; 64]; 4],
            especiales: [MITAD; 115],
            alineacion: [MITAD; 16],
            largos: Largos::nuevos(),
            largos_rep: Largos::nuevos(),
            literales: vec![MITAD; 0x300 << (lc + lp)],
            estado: 0,
            reps: [0; 4],
        })
    }
}

/// El diccionario circular; crece según se llena, hasta `tope`.
struct Diccionario {
    datos: Vec<u8>,
    pos: usize,
    lleno: usize,
    tope: usize,
    /// Bytes desde el último reinicio.
    total: u64,
}

impl Diccionario {
    fn reiniciar(&mut self) {
        self.pos = 0;
        self.lleno = 0;
        self.total = 0;
    }

    /// El byte que está `atras + 1` posiciones antes.
    fn mirar(&self, atras: u32) -> Option<u8> {
        let atras = atras as usize;
        if atras >= self.lleno {
            return None;
        }
        let i = if atras < self.pos { self.pos - atras - 1 } else { self.tope - (atras + 1 - self.pos) };
        self.datos.get(i).copied()
    }

    fn poner(&mut self, b: u8, salida: &mut Vec<u8>) -> Result<(), Error> {
        match self.datos.get_mut(self.pos) {
            Some(x) => *x = b,
            None => {
                if self.datos.len() == self.datos.capacity() {
                    let mas = self.datos.len().max(1 << 16).min(self.tope - self.datos.len());
                    self.datos.try_reserve_exact(mas).map_err(|_| Error::Memoria)?;
                }
                self.datos.push(b);
            }
        }
        self.pos += 1;
        if self.pos == self.tope {
            self.pos = 0;
        }
        self.lleno = (self.lleno + 1).min(self.tope);
        self.total += 1;
        salida.push(b);
        Ok(())
    }
}

pub(super) struct Lzma2 {
    dic: Diccionario,
    modelo: Option<Modelo>,
    propiedades: Option<u8>,
    hubo_reinicio: bool,
    comprimido: Vec<u8>,
}

impl Lzma2 {
    pub fn nuevo(prop: u8, tope: u64) -> Result<Lzma2, Error> {
        let tamano = match prop {
            0..40 => u64::from(2 | (prop & 1)) << (prop / 2 + 11),
            40 => u64::from(u32::MAX),
            _ => return Err(Error::Datos("xz: tamaño de diccionario inválido")),
        };
        if tamano > tope {
            return Err(Error::Limite("xz: el diccionario es mayor que el admitido"));
        }
        let tope = usize::try_from(tamano).map_err(|_| Error::Memoria)?;
        Ok(Lzma2 {
            dic: Diccionario { datos: Vec::new(), pos: 0, lleno: 0, tope, total: 0 },
            modelo: None,
            propiedades: None,
            hubo_reinicio: false,
            comprimido: Vec::new(),
        })
    }

    /// Descomprime el trozo que sigue agregándolo a `salida` y suma a `usados`
    /// lo que gastó de la entrada; `false` en la marca de fin.
    pub fn trozo<L: Leer>(&mut self, f: &mut Fuente<L>, salida: &mut Vec<u8>, usados: &mut u64) -> Result<bool, Error> {
        let control = f.byte_obligado()?;
        *usados += 1;
        if control == 0 {
            return Ok(false);
        }
        let reinicia_dic = control == 1 || control >= 0xe0;
        if reinicia_dic {
            self.dic.reiniciar();
            self.hubo_reinicio = true;
            self.propiedades = None;
        } else if !self.hubo_reinicio {
            return Err(MAL);
        }
        if control < 0x80 {
            if control > 2 {
                return Err(MAL);
            }
            let n = usize::from(u16::from_be_bytes(f.tomar()?)) + 1;
            f.tomar_en(&mut self.comprimido, n)?;
            *usados += 2 + n as u64;
            salida.try_reserve(n).map_err(|_| Error::Memoria)?;
            for &b in &self.comprimido {
                self.dic.poner(b, salida)?;
            }
            return Ok(true);
        }
        let alto = usize::from(control & 0x1f) << 16;
        let producir = alto + usize::from(u16::from_be_bytes(f.tomar()?)) + 1;
        let comprimido = usize::from(u16::from_be_bytes(f.tomar()?)) + 1;
        *usados += 4;
        let modo = (control >> 5) & 3;
        if modo >= 2 {
            self.propiedades = Some(f.byte_obligado()?);
            *usados += 1;
        }
        let propiedades = self.propiedades.ok_or(MAL)?;
        if modo >= 1 {
            self.modelo = Some(Modelo::nuevo(propiedades)?);
        }
        f.tomar_en(&mut self.comprimido, comprimido)?;
        *usados += comprimido as u64;
        salida.try_reserve(producir).map_err(|_| Error::Memoria)?;
        let modelo = self.modelo.as_mut().ok_or(MAL)?;
        descomprimir(modelo, &mut self.dic, &self.comprimido, salida, producir)?;
        Ok(true)
    }
}

fn descomprimir(m: &mut Modelo, dic: &mut Diccionario, entrada: &[u8], salida: &mut Vec<u8>, producir: usize) -> Result<(), Error> {
    let mut r = Rango::nuevo(entrada)?;
    let fin = salida.len() + producir;
    while salida.len() < fin {
        if r.pasado {
            return Err(MAL);
        }
        let estado_pos = (dic.total as usize) & ((1 << m.pb) - 1);
        let i = (m.estado << 4) + estado_pos;
        if r.bit(&mut m.es_coincidencia[i]) == 0 {
            let previo = u32::from(dic.mirar(0).unwrap_or(0));
            let contexto = (((dic.total as u32) & ((1 << m.lp) - 1)) << m.lc) + (previo >> (8 - m.lc));
            let base = 0x300 * contexto as usize;
            let p = m.literales.get_mut(base..base + 0x300).ok_or(MAL)?;
            let mut s = 1usize;
            if m.estado >= 7 {
                let mut modelo = usize::from(dic.mirar(m.reps[0]).ok_or(MAL)?);
                while s < 0x100 {
                    let esperado = (modelo >> 7) & 1;
                    modelo <<= 1;
                    let b = r.bit(&mut p[((1 + esperado) << 8) + s]);
                    s = (s << 1) | b;
                    if esperado != b {
                        break;
                    }
                }
            }
            while s < 0x100 {
                s = (s << 1) | r.bit(&mut p[s]);
            }
            dic.poner(s as u8, salida)?;
            m.estado = match m.estado {
                0..4 => 0,
                4..10 => m.estado - 3,
                _ => m.estado - 6,
            };
            continue;
        }
        let largo;
        if r.bit(&mut m.es_repetida[m.estado]) == 0 {
            let l = m.largos.leer(&mut r, estado_pos);
            m.estado = if m.estado < 7 { 7 } else { 10 };
            let ranura = r.arbol(&mut m.ranura[l.min(3)], 6) as u32;
            let distancia = if ranura < 4 {
                ranura
            } else {
                let directos = (ranura >> 1) - 1;
                let base = (2 | (ranura & 1)) << directos;
                if ranura < 14 {
                    base + r.al_reves(&mut m.especiales, (base - ranura) as usize, directos)
                } else {
                    let medio = r.directos(directos - 4) << 4;
                    base.wrapping_add(medio).wrapping_add(r.al_reves(&mut m.alineacion, 0, 4))
                }
            };
            m.reps = [distancia, m.reps[0], m.reps[1], m.reps[2]];
            largo = l + 2;
        } else {
            if r.bit(&mut m.rep0[m.estado]) == 0 {
                if r.bit(&mut m.rep0_larga[i]) == 0 {
                    m.estado = if m.estado < 7 { 9 } else { 11 };
                    let b = dic.mirar(m.reps[0]).ok_or(MAL)?;
                    dic.poner(b, salida)?;
                    continue;
                }
            } else {
                let [a, b, c, d] = m.reps;
                m.reps = if r.bit(&mut m.rep1[m.estado]) == 0 {
                    [b, a, c, d]
                } else if r.bit(&mut m.rep2[m.estado]) == 0 {
                    [c, a, b, d]
                } else {
                    [d, a, b, c]
                };
            }
            largo = m.largos_rep.leer(&mut r, estado_pos) + 2;
            m.estado = if m.estado < 7 { 8 } else { 11 };
        }
        if largo > fin - salida.len() {
            return Err(MAL);
        }
        for _ in 0..largo {
            let b = dic.mirar(m.reps[0]).ok_or(MAL)?;
            dic.poner(b, salida)?;
        }
    }
    r.normalizar();
    if r.pasado || r.codigo != 0 || r.pos != entrada.len() {
        return Err(MAL);
    }
    Ok(())
}
