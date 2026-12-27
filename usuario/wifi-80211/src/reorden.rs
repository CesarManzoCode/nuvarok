//! Lo recibido en agregaciones: devolverle el orden, quitar lo repetido y juntar los
//! fragmentos.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

/// Cuánto se espera a la que falta (ns).
pub const ESPERA_NS: i64 = 100_000_000;

const MODULO: u16 = 4096;

/// Cuánto va de `a` a `b`, dando la vuelta.
fn distancia(a: u16, b: u16) -> u16 {
    b.wrapping_sub(a) % MODULO
}

/// `a` va antes que `b`: la mitad del círculo.
fn antes(a: u16, b: u16) -> bool {
    distancia(b, a) >= MODULO / 2
}

/// Una sesión de BlockAck de una estación y un TID.
pub struct Reorden<T> {
    inicio: u16,
    ventana: u16,
    guardadas: BTreeMap<u16, (T, i64)>,
}

impl<T> Reorden<T> {
    pub fn nuevo(inicio: u16, ventana: u16) -> Reorden<T> {
        Reorden { inicio: inicio % MODULO, ventana: ventana.clamp(1, 1024), guardadas: BTreeMap::new() }
    }

    /// Entra una; salen las que ya van en orden. Las viejas o repetidas se tiran.
    pub fn entrar(&mut self, secuencia: u16, t: T, ahora: i64) -> Vec<T> {
        let s = secuencia % MODULO;
        let mut salen = Vec::new();
        if antes(s, self.inicio) {
            return salen;
        }
        if distancia(self.inicio, s) >= self.ventana {
            // Se pasó de la ventana: avanza hasta que quepa.
            let nuevo = s.wrapping_sub(self.ventana - 1) % MODULO;
            self.soltar_hasta(nuevo, &mut salen);
        }
        self.guardadas.entry(s).or_insert((t, ahora));
        self.seguidas(&mut salen);
        salen
    }

    /// El otro lado ya no mandará las de antes de esta (BlockAckReq).
    pub fn mover(&mut self, inicio: u16) -> Vec<T> {
        let mut salen = Vec::new();
        let i = inicio % MODULO;
        if !antes(i, self.inicio) {
            self.soltar_hasta(i, &mut salen);
            self.seguidas(&mut salen);
        }
        salen
    }

    /// Suelta las que esperan desde hace mucho a una que no llegó.
    pub fn vencer(&mut self, ahora: i64) -> Vec<T> {
        let mut salen = Vec::new();
        while let Some(limite) = self.vencida(ahora) {
            self.soltar_hasta(limite, &mut salen);
            self.seguidas(&mut salen);
        }
        salen
    }

    fn vencida(&self, ahora: i64) -> Option<u16> {
        let (s, (_, t)) = self.guardadas.iter().min_by_key(|(s, _)| distancia(self.inicio, **s))?;
        (ahora.saturating_sub(*t) >= ESPERA_NS).then_some(*s)
    }

    /// Cuándo hay que llamar a `vencer`.
    pub fn plazo(&self) -> Option<i64> {
        let (_, (_, t)) = self.guardadas.iter().min_by_key(|(s, _)| distancia(self.inicio, **s))?;
        Some(t.saturating_add(ESPERA_NS))
    }

    /// Todo lo que quede, en orden: la sesión se acabó.
    pub fn terminar(mut self) -> Vec<T> {
        let mut salen = Vec::new();
        self.soltar_hasta(self.inicio.wrapping_add(MODULO / 2 - 1) % MODULO, &mut salen);
        salen
    }

    fn soltar_hasta(&mut self, hasta: u16, salen: &mut Vec<T>) {
        let mut antes: Vec<u16> =
            self.guardadas.keys().copied().filter(|s| distancia(self.inicio, *s) < distancia(self.inicio, hasta)).collect();
        antes.sort_unstable_by_key(|s| distancia(self.inicio, *s));
        salen.extend(antes.iter().filter_map(|s| self.guardadas.remove(s)).map(|g| g.0));
        self.inicio = hasta;
    }

    fn seguidas(&mut self, salen: &mut Vec<T>) {
        while let Some((t, _)) = self.guardadas.remove(&self.inicio) {
            salen.push(t);
            self.inicio = (self.inicio + 1) % MODULO;
        }
    }
}

/// Las repetidas por un reintento, fuera de una agregación: la última secuencia y
/// fragmento por TID (y una casilla para las que no son de QoS y otra para gestión).
#[derive(Clone, Debug)]
pub struct Repetidas([Option<(u16, u8)>; 18]);

impl Default for Repetidas {
    fn default() -> Self {
        Repetidas([None; 18])
    }
}

impl Repetidas {
    pub fn ya_vista(&mut self, casilla: Option<u8>, gestion: bool, reintento: bool, secuencia: u16, fragmento: u8) -> bool {
        let n = if gestion { 17 } else { casilla.map_or(16, |t| usize::from(t & 0xf)) };
        let esta = Some((secuencia, fragmento));
        let repetida = reintento && self.0[n] == esta;
        self.0[n] = esta;
        repetida
    }
}

/// Una trama a medio juntar.
struct Parcial {
    secuencia: u16,
    siguiente: u8,
    datos: Vec<u8>,
    pn: Option<u64>,
    clave: Option<u32>,
    desde: i64,
}

/// Junta los fragmentos de una estación, por casilla (TID, sin QoS, gestión).
#[derive(Default)]
pub struct Fragmentos(BTreeMap<u8, Parcial>);

/// Lo que se junta de un fragmento.
pub struct Fragmento<'a> {
    pub casilla: u8,
    pub secuencia: u16,
    pub numero: u8,
    pub mas: bool,
    pub cuerpo: &'a [u8],
    /// El número de paquete si venía cifrado, y cuál clave (para no juntar trozos
    /// de dos: CVE-2020-24587).
    pub pn: Option<u64>,
    pub clave: Option<u32>,
}

impl Fragmentos {
    /// La trama completa cuando llega el último. Todos tienen que venir de la misma
    /// clave, con números de paquete seguidos si es de CCMP o GCMP (`seguidos`).
    pub fn entrar(&mut self, f: &Fragmento<'_>, seguidos: bool, ahora: i64) -> Option<Vec<u8>> {
        if f.numero == 0 {
            if !f.mas {
                return Some(f.cuerpo.to_vec());
            }
            let p = Parcial { secuencia: f.secuencia, siguiente: 1, datos: f.cuerpo.to_vec(), pn: f.pn, clave: f.clave, desde: ahora };
            self.0.insert(f.casilla, p);
            return None;
        }
        let p = self.0.get_mut(&f.casilla)?;
        let en_orden = p.secuencia == f.secuencia && p.siguiente == f.numero;
        let misma = p.clave == f.clave && p.pn.is_some() == f.pn.is_some();
        let pn_bien = !seguidos || p.pn.is_none() || p.pn.and_then(|n| n.checked_add(1)) == f.pn;
        let a_tiempo = ahora.saturating_sub(p.desde) < 2_000_000_000;
        if !(en_orden && misma && pn_bien && a_tiempo) || p.datos.len() > 12_000 {
            self.0.remove(&f.casilla);
            return None;
        }
        p.datos.extend_from_slice(f.cuerpo);
        p.siguiente += 1;
        p.pn = f.pn;
        if f.mas {
            return None;
        }
        self.0.remove(&f.casilla).map(|p| p.datos)
    }

    /// Al cambiar de clave no se junta nada de la anterior.
    pub fn vaciar(&mut self) {
        self.0.clear();
    }
}
