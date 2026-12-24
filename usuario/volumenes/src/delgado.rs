//! Los metadatos de la reserva delgada, en el formato de `dm-thin`: bloques de
//! 4 KiB con un superbloque, dos niveles de árboles B (aparato → bloque
//! virtual → bloque de datos) y los mapas de espacio de datos y de metadatos.
//!
//! Se guardan en memoria y cada confirmación escribe los árboles y los mapas
//! enteros en bloques que la versión vigente no usa; solo entonces cambia el
//! superbloque. Un corte en cualquier punto deja la versión anterior.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::ErrorVolumenes;
use crate::excepciones::Tramo;
use crate::formato::{le32, le64, pon32, pon64};

const BLOQUE: usize = 4096;
const MAGIA: u64 = 27_022_010;
const XOR_SUPER: u32 = 160_774;
const XOR_NODO: u32 = 121_107;
const XOR_MAPA: u32 = 240_779;
const XOR_INDICE: u32 = 160_478;
/// Entradas de un bloque de mapa de bits (2 bits cada una).
const POR_MAPA: u64 = (BLOQUE as u64 - 16) * 4;
const MAX_MAPAS_META: u64 = 255;

const fn tabla_crc32c() -> [u32; 256] {
    let mut tabla = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 { (c >> 1) ^ 0x82F6_3B78 } else { c >> 1 };
            k += 1;
        }
        tabla[i] = c;
        i += 1;
    }
    tabla
}

static TABLA_CRC32C: [u32; 256] = tabla_crc32c();

fn crc32c(datos: &[u8]) -> u32 {
    datos.iter().fold(!0u32, |c, &b| (c >> 8) ^ TABLA_CRC32C[((c ^ u32::from(b)) & 255) as usize])
}

fn sellar(b: &mut [u8], xor: u32) {
    let s = crc32c(&b[4..]) ^ xor;
    pon32(b, 0, s);
}

fn leer_bloque(t: &mut dyn Tramo, n: u64, xor: u32, que: &str) -> Result<Vec<u8>, ErrorVolumenes> {
    let mut b = vec![0u8; BLOQUE];
    t.leer(n * BLOQUE as u64, &mut b)?;
    let calculada = crc32c(&b[4..]) ^ xor;
    if le32(&b, 0) != calculada {
        return Err(ErrorVolumenes::Formato(format!(
            "reserva delgada: {} del bloque {}: suma {:#010x} y dice {:#010x}",
            que,
            n,
            calculada,
            le32(&b, 0)
        )));
    }
    Ok(b)
}

/// Recorre un árbol llamando `hoja` con cada par.
fn recorrer(
    t: &mut dyn Tramo,
    n: u64,
    valor: usize,
    hondo: u32,
    hoja: &mut dyn FnMut(u64, &[u8]),
) -> Result<(), ErrorVolumenes> {
    let b = leer_bloque(t, n, XOR_NODO, "nodo")?;
    let (marcas, entradas, maximo, mide) = (le32(&b, 4), le32(&b, 16) as usize, le32(&b, 20) as usize, le32(&b, 24) as usize);
    let interno = marcas & 1 != 0;
    let esperado = if interno { 8 } else { valor };
    if le64(&b, 8) != n || mide != esperado || entradas > maximo || 32 + maximo * (8 + mide) > BLOQUE || hondo > 16 {
        return Err(ErrorVolumenes::Formato(format!(
            "reserva delgada: nodo {} mal formado ({} de {} entradas de {} bytes)",
            n, entradas, maximo, mide
        )));
    }
    for i in 0..entradas {
        let p = 32 + maximo * 8 + i * mide;
        if interno {
            recorrer(t, le64(&b, p), valor, hondo + 1, hoja)?;
        } else {
            hoja(le64(&b, 32 + i * 8), &b[p..p + mide]);
        }
    }
    Ok(())
}

/// Reparte bloques de metadatos que la versión vigente no usa.
struct Reparto<'v> {
    vigentes: &'v BTreeSet<u64>,
    siguiente: u64,
    total: u64,
    nuevos: BTreeMap<u64, Vec<u8>>,
}

impl Reparto<'_> {
    fn tomar(&mut self) -> Result<u64, ErrorVolumenes> {
        while self.siguiente < self.total {
            let n = self.siguiente;
            self.siguiente += 1;
            if !self.vigentes.contains(&n) {
                self.nuevos.insert(n, Vec::new());
                return Ok(n);
            }
        }
        Err(ErrorVolumenes::SinEspacio(format!(
            "los {} bloques de metadatos de la reserva delgada no alcanzan para otra versión",
            self.total
        )))
    }

    /// Construye un árbol con los pares (ordenados) y devuelve su raíz.
    fn arbol(&mut self, pares: &[(u64, Vec<u8>)], valor: usize) -> Result<u64, ErrorVolumenes> {
        let mut nivel: Vec<(u64, Vec<u8>)> = pares.to_vec();
        let mut hoja = true;
        loop {
            let mide = if hoja { valor } else { 8 };
            let maximo = 3 * ((BLOQUE - 32) / (8 + mide) / 3);
            // Los nodos se llenan parejo: ninguno queda por debajo de lo que
            // exige el formato.
            let nodos = nivel.len().div_ceil(maximo).max(1);
            let mut arriba = Vec::with_capacity(nodos);
            let mut desde = 0;
            for i in 0..nodos {
                let cuantos = nivel.len() / nodos + usize::from(i < nivel.len() % nodos);
                let n = self.tomar()?;
                let mut b = vec![0u8; BLOQUE];
                pon32(&mut b, 4, if hoja { 2 } else { 1 });
                pon64(&mut b, 8, n);
                pon32(&mut b, 16, cuantos as u32);
                pon32(&mut b, 20, maximo as u32);
                pon32(&mut b, 24, mide as u32);
                for (j, (clave, v)) in nivel[desde..desde + cuantos].iter().enumerate() {
                    pon64(&mut b, 32 + j * 8, *clave);
                    let p = 32 + maximo * 8 + j * mide;
                    b[p..p + mide].copy_from_slice(v);
                }
                sellar(&mut b, XOR_NODO);
                self.nuevos.insert(n, b);
                let primera = nivel.get(desde).map_or(0, |p| p.0);
                arriba.push((primera, n.to_le_bytes().to_vec()));
                desde += cuantos;
            }
            if arriba.len() == 1 {
                return Ok(le64(&arriba[0].1, 0));
            }
            nivel = arriba;
            hoja = false;
        }
    }

    /// Escribe el bloque de mapa de bits `n` con las cuentas dadas.
    fn mapa(&mut self, n: u64, cuentas: impl Iterator<Item = u32>) -> u32 {
        let mut b = vec![0u8; BLOQUE];
        pon64(&mut b, 8, n);
        let mut usados = 0;
        for (i, c) in cuentas.enumerate() {
            let v = c.min(3) as u8;
            let bit = i * 2;
            b[16 + bit / 8] |= (v >> 1) << (bit % 8);
            b[16 + (bit + 1) / 8] |= (v & 1) << ((bit + 1) % 8);
            usados += u32::from(v != 0);
        }
        sellar(&mut b, XOR_MAPA);
        self.nuevos.insert(n, b);
        usados
    }
}

/// Un aparato delgado.
#[derive(Clone, Default)]
pub struct Aparato {
    transaccion: u64,
    creado: u32,
    instantaneado: u32,
    /// Bloque virtual → (bloque de datos, momento).
    pub mapa: BTreeMap<u64, (u64, u32)>,
}

pub struct Deposito {
    momento: u32,
    pub transaccion: u64,
    pub bloque_sectores: u64,
    pub aparatos: BTreeMap<u64, Aparato>,
    /// Cuántos mapeos usan cada bloque de datos.
    cuentas: Vec<u32>,
    /// Bloques de datos que usa la versión en disco: no se reutilizan antes de
    /// confirmar.
    fijos: Vec<bool>,
    /// Bloques de metadatos que usa la versión en disco.
    vigentes: BTreeSet<u64>,
    bloques_meta: u64,
    busqueda: usize,
    pub cambiado: bool,
}

impl Deposito {
    /// Metadatos vacíos, escritos de entrada.
    pub fn preparar(t: &mut dyn Tramo, bloque_sectores: u64, datos: u64) -> Result<(), ErrorVolumenes> {
        t.escribir(0, &vec![0u8; BLOQUE])?;
        let mut d = Deposito {
            momento: 0,
            transaccion: 0,
            bloque_sectores,
            aparatos: BTreeMap::new(),
            cuentas: vec![0; datos as usize],
            fijos: vec![false; datos as usize],
            vigentes: BTreeSet::new(),
            bloques_meta: (t.bytes() / BLOQUE as u64).min(MAX_MAPAS_META * POR_MAPA),
            busqueda: 0,
            cambiado: true,
        };
        d.confirmar(t)
    }

    /// `datos` es la cantidad de bloques de datos que dicen los metadatos del
    /// grupo.
    pub fn cargar(t: &mut dyn Tramo, datos: u64) -> Result<Deposito, ErrorVolumenes> {
        let s = leer_bloque(t, 0, XOR_SUPER, "superbloque")?;
        let mal = |que: String| ErrorVolumenes::Formato(format!("reserva delgada: superbloque: {}", que));
        if le64(&s, 32) != MAGIA || !(1..=2).contains(&le32(&s, 40)) {
            return Err(mal(format!("marca {} y versión {}", le64(&s, 32), le32(&s, 40))));
        }
        if le32(&s, 4) & 1 != 0 {
            return Err(mal(String::from("pide revisión con thin_check")));
        }
        if le32(&s, 360) != 0 || le32(&s, 356) != 0 {
            return Err(ErrorVolumenes::NoSoportado(format!(
                "reserva delgada con características {:#x} y {:#x}",
                le32(&s, 360),
                le32(&s, 356)
            )));
        }
        if le64(&s, 56) != 0 {
            return Err(ErrorVolumenes::EnUso(String::from("hay una instantánea de metadatos de la reserva delgada tomada")));
        }
        let mut d = Deposito {
            momento: le32(&s, 44),
            transaccion: le64(&s, 48),
            bloque_sectores: u64::from(le32(&s, 336)),
            aparatos: BTreeMap::new(),
            cuentas: vec![0; datos as usize],
            fijos: vec![false; datos as usize],
            vigentes: BTreeSet::new(),
            bloques_meta: le64(&s, 344).min(t.bytes() / BLOQUE as u64).min(MAX_MAPAS_META * POR_MAPA),
            busqueda: 0,
            cambiado: false,
        };
        // Qué bloques de metadatos usa la versión vigente, según su propio mapa.
        let (total, indice) = (le64(&s, 192), le64(&s, 192 + 16));
        let ind = leer_bloque(t, indice, XOR_INDICE, "índice del mapa de metadatos")?;
        for i in 0..total.div_ceil(POR_MAPA).min(MAX_MAPAS_META) {
            let bm = le64(&ind, 16 + i as usize * 16);
            let b = leer_bloque(t, bm, XOR_MAPA, "mapa de bits")?;
            for k in 0..POR_MAPA.min(total - i * POR_MAPA) {
                let bit = k as usize * 2;
                if b[16 + bit / 8] >> (bit % 8) & 1 != 0 || b[16 + (bit + 1) / 8] >> ((bit + 1) % 8) & 1 != 0 {
                    d.vigentes.insert(i * POR_MAPA + k);
                }
            }
        }
        let mut raices = Vec::new();
        recorrer(t, le64(&s, 320), 8, 0, &mut |id, v| raices.push((id, le64(v, 0))))?;
        let mut detalles = BTreeMap::new();
        recorrer(t, le64(&s, 328), 24, 0, &mut |id, v| {
            detalles.insert(id, (le64(v, 8), le32(v, 16), le32(v, 20)));
        })?;
        for (id, raiz) in raices {
            let (transaccion, creado, instantaneado) = detalles.get(&id).copied().unwrap_or_default();
            let mut a = Aparato { transaccion, creado, instantaneado, mapa: BTreeMap::new() };
            recorrer(t, raiz, 8, 0, &mut |virtual_, v| {
                let x = le64(v, 0);
                a.mapa.insert(virtual_, (x >> 24, (x & 0xFF_FFFF) as u32));
            })?;
            for &(dato, _) in a.mapa.values() {
                let c = d.cuentas.get_mut(dato as usize).ok_or_else(|| mal(format!("un mapeo apunta al bloque de datos {} de {}", dato, datos)))?;
                *c += 1;
                d.fijos[dato as usize] = true;
            }
            d.aparatos.insert(id, a);
        }
        Ok(d)
    }

    pub fn confirmar(&mut self, t: &mut dyn Tramo) -> Result<(), ErrorVolumenes> {
        if !self.cambiado {
            return Ok(());
        }
        let mut r = Reparto { vigentes: &self.vigentes, siguiente: 1, total: self.bloques_meta, nuevos: BTreeMap::new() };
        let mut raices = Vec::new();
        let mut detalles = Vec::new();
        for (&id, a) in &self.aparatos {
            let pares: Vec<(u64, Vec<u8>)> = a
                .mapa
                .iter()
                .map(|(&v, &(d, m))| (v, ((d << 24) | u64::from(m & 0xFF_FFFF)).to_le_bytes().to_vec()))
                .collect();
            raices.push((id, r.arbol(&pares, 8)?.to_le_bytes().to_vec()));
            let mut v = vec![0u8; 24];
            pon64(&mut v, 0, a.mapa.len() as u64);
            pon64(&mut v, 8, a.transaccion);
            pon32(&mut v, 16, a.creado);
            pon32(&mut v, 20, a.instantaneado);
            detalles.push((id, v));
        }
        let raiz_mapeos = r.arbol(&raices, 8)?;
        let raiz_detalles = r.arbol(&detalles, 24)?;

        // Mapa de espacio de los datos.
        let mut indice = Vec::new();
        for (i, trozo) in self.cuentas.chunks(POR_MAPA as usize).enumerate() {
            let n = r.tomar()?;
            let usados = r.mapa(n, trozo.iter().copied());
            let mut v = vec![0u8; 16];
            pon64(&mut v, 0, n);
            pon32(&mut v, 8, POR_MAPA as u32 - usados);
            indice.push((i as u64, v));
        }
        let datos_mapas = r.arbol(&indice, 16)?;
        let muchas: Vec<(u64, Vec<u8>)> = self
            .cuentas
            .iter()
            .enumerate()
            .filter(|(_, c)| **c > 2)
            .map(|(i, c)| (i as u64, c.to_le_bytes().to_vec()))
            .collect();
        let datos_cuentas = r.arbol(&muchas, 4)?;
        let datos_usados = self.cuentas.iter().filter(|c| **c != 0).count() as u64;

        // Mapa de espacio de los metadatos: se reservan sus bloques antes de
        // contar, porque también se cuentan a sí mismos.
        let cuentas_meta = r.arbol(&[], 4)?;
        let cual_indice = r.tomar()?;
        let mut mapas = Vec::new();
        for _ in 0..self.bloques_meta.div_ceil(POR_MAPA) {
            mapas.push(r.tomar()?);
        }
        let mut usados: BTreeSet<u64> = r.nuevos.keys().copied().collect();
        usados.insert(0);
        let mut ind = vec![0u8; BLOQUE];
        pon64(&mut ind, 8, cual_indice);
        for (i, &n) in mapas.iter().enumerate() {
            let desde = i as u64 * POR_MAPA;
            let cuantos = POR_MAPA.min(self.bloques_meta - desde);
            let ocupados = r.mapa(n, (desde..desde + cuantos).map(|b| u32::from(usados.contains(&b))));
            pon64(&mut ind, 16 + i * 16, n);
            pon32(&mut ind, 16 + i * 16 + 8, POR_MAPA as u32 - ocupados);
        }
        sellar(&mut ind, XOR_INDICE);
        r.nuevos.insert(cual_indice, ind);

        let mut s = vec![0u8; BLOQUE];
        pon64(&mut s, 32, MAGIA);
        pon32(&mut s, 40, 2);
        pon32(&mut s, 44, self.momento);
        pon64(&mut s, 48, self.transaccion);
        for (p, v) in [
            (64, self.cuentas.len() as u64),
            (72, datos_usados),
            (80, datos_mapas),
            (88, datos_cuentas),
            (192, self.bloques_meta),
            (200, usados.len() as u64),
            (208, cual_indice),
            (216, cuentas_meta),
            (320, raiz_mapeos),
            (328, raiz_detalles),
        ] {
            pon64(&mut s, p, v);
        }
        pon32(&mut s, 336, self.bloque_sectores as u32);
        pon32(&mut s, 340, (BLOQUE / 512) as u32);
        pon64(&mut s, 344, self.bloques_meta);
        sellar(&mut s, XOR_SUPER);

        for (n, b) in &r.nuevos {
            t.escribir(n * BLOQUE as u64, b)?;
        }
        t.vaciar()?;
        t.escribir(0, &s)?;
        t.vaciar()?;
        usados.remove(&0);
        self.vigentes = usados;
        for (f, c) in self.fijos.iter_mut().zip(&self.cuentas) {
            *f = *c != 0;
        }
        self.cambiado = false;
        Ok(())
    }

    pub fn crecer(&mut self, datos: u64) {
        self.cuentas.resize(datos as usize, 0);
        self.fijos.resize(datos as usize, false);
        self.cambiado = true;
    }

    fn aparato(&mut self, id: u64) -> Result<&mut Aparato, ErrorVolumenes> {
        self.aparatos.get_mut(&id).ok_or_else(|| ErrorVolumenes::Formato(format!("la reserva delgada no tiene el aparato {}", id)))
    }

    /// El bloque de datos de un bloque virtual y si es solo de este aparato.
    pub fn buscar(&mut self, id: u64, virtual_: u64) -> Result<Option<(u64, bool)>, ErrorVolumenes> {
        let d = self.aparato(id)?.mapa.get(&virtual_).map(|p| p.0);
        Ok(d.map(|d| (d, self.cuentas[d as usize] == 1)))
    }

    /// Un bloque de datos libre. No queda ocupado hasta `mapear`.
    pub fn libre(&mut self) -> Result<u64, ErrorVolumenes> {
        let total = self.cuentas.len();
        for k in 0..total {
            let b = (self.busqueda + k) % total;
            if self.cuentas[b] == 0 && !self.fijos[b] {
                self.busqueda = b + 1;
                return Ok(b as u64);
            }
        }
        Err(ErrorVolumenes::SinEspacio(format!("el depósito delgado no tiene bloques de datos libres de {}", total)))
    }

    pub fn mapear(&mut self, id: u64, virtual_: u64, dato: u64) -> Result<(), ErrorVolumenes> {
        let momento = self.momento;
        let antes = self.aparato(id)?.mapa.insert(virtual_, (dato, momento));
        self.cuentas[dato as usize] += 1;
        if let Some((a, _)) = antes {
            self.cuentas[a as usize] -= 1;
        }
        self.cambiado = true;
        Ok(())
    }

    /// Olvida los mapeos desde el bloque virtual `desde`.
    pub fn descartar(&mut self, id: u64, desde: u64) -> Result<(), ErrorVolumenes> {
        let fuera = self.aparato(id)?.mapa.split_off(&desde);
        for (d, _) in fuera.values() {
            self.cuentas[*d as usize] -= 1;
        }
        self.cambiado = true;
        Ok(())
    }

    pub fn crear(&mut self, id: u64, transaccion: u64) {
        let a = Aparato { transaccion, creado: self.momento, instantaneado: self.momento, mapa: BTreeMap::new() };
        self.aparatos.insert(id, a);
        self.cambiado = true;
    }

    pub fn instantanea(&mut self, id: u64, origen: u64, transaccion: u64) -> Result<(), ErrorVolumenes> {
        self.momento += 1;
        let momento = self.momento;
        let o = self.aparato(origen)?;
        o.instantaneado = momento;
        let mapa = o.mapa.clone();
        for (d, _) in mapa.values() {
            self.cuentas[*d as usize] += 1;
        }
        self.aparatos.insert(id, Aparato { transaccion, creado: momento, instantaneado: momento, mapa });
        self.cambiado = true;
        Ok(())
    }

    pub fn borrar(&mut self, id: u64) -> Result<(), ErrorVolumenes> {
        if self.aparatos.contains_key(&id) {
            self.descartar(id, 0)?;
            self.aparatos.remove(&id);
        }
        Ok(())
    }
}
