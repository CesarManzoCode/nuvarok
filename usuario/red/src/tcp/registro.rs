//! El registro de lo enviado y todavía no confirmado: un **tramo** por cada
//! segmento que salió, con el instante en que salió por última vez y su
//! estado. Es la libreta sobre la que trabajan todas las formas de dar algo
//! por perdido y de volverlo a mandar:
//!
//! - el vencimiento del RTO (RFC 6298, y RFC 8985 6.3 para qué se da por
//!   perdido),
//! - los tres ACK repetidos y los ACK parciales de NewReno (RFC 5681, 6582),
//! - la regla de los SACK por encima del hueco (RFC 6675 `IsLost`),
//! - RACK, que decide por el **tiempo** de envío (RFC 8985),
//! - el MTU que baja (ICMP, RFC 1191; o el sondeo, RFC 4821/8899).
//!
//! Todas marcan tramos con `perdido`; la salida retransmite el primer tramo
//! perdido (`primero_perdido`), y al retransmitirlo (`anotar`) el tramo vuelve
//! a contar como en vuelo con su instante nuevo y la marca `retransmitido`.
//! Así una retransmisión que también se pierde se puede volver a dar por
//! perdida (RACK la ve porque algo mandado después llegó), cosa que un solo
//! puntero «hasta aquí se retransmitió» no puede expresar.
//!
//! Cada tramo está en uno de tres estados excluyentes: confirmado por SACK
//! (`sacado`), perdido y sin volver a mandar (`perdido`), o en vuelo (ni uno ni
//! otro). Lo que está en la red (`pipe` de RFC 6675) es lo enviado sin
//! confirmar menos lo `sacado` y lo `perdido`; el registro lleva las dos
//! cuentas al día con cada cambio, para no recorrerlo en cada segmento.
//!
//! Los tramos están ordenados por número de secuencia, sin huecos ni cruces,
//! y cubren `[snd_una, snd_max)` (el FIN ocupa su número como un byte). Se
//! parten cuando hace falta un borde (un SACK que no cae en el borde de un
//! segmento, una retransmisión de un pedazo, un ACK que confirma la mitad).

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use super::marcador::{maximo, mayor, mayor_igual, menor, menor_igual, minimo};

/// Un pedazo `[ini, fin)` de lo enviado.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tramo {
    pub ini: u32,
    pub fin: u32,
    /// Instante (ns) en que salió por última vez.
    pub t: i64,
    /// Se mandó más de una vez.
    pub retransmitido: bool,
    /// El otro lado lo tiene (bloque SACK).
    pub sacado: bool,
    /// Se da por perdido y todavía no se volvió a mandar.
    pub perdido: bool,
}

impl Tramo {
    pub fn largo(&self) -> u32 {
        self.fin.wrapping_sub(self.ini)
    }
}

/// Lo que un ACK entregó por primera vez (por el acumulado o por SACK): lo que
/// RACK necesita de cada segmento.
#[derive(Clone, Copy, Debug)]
pub struct Entregado {
    /// Cuándo salió por última vez.
    pub t: i64,
    /// Dónde termina.
    pub fin: u32,
    pub retransmitido: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Registro {
    tramos: VecDeque<Tramo>,
    /// Bytes de tramos `sacado`.
    b_sacado: u32,
    /// Bytes de tramos `perdido`.
    b_perdido: u32,
}

impl Registro {
    pub fn nuevo() -> Registro {
        Registro::default()
    }

    pub fn limpiar(&mut self) {
        self.tramos.clear();
        self.tramos.shrink_to(0);
        self.b_sacado = 0;
        self.b_perdido = 0;
    }

    pub fn vacio(&self) -> bool {
        self.tramos.is_empty()
    }

    /// Bytes confirmados por SACK.
    pub fn sacados(&self) -> u32 {
        self.b_sacado
    }

    /// Bytes dados por perdidos que todavía no se retransmitieron.
    pub fn perdidos(&self) -> u32 {
        self.b_perdido
    }

    pub fn tramos(&self) -> &VecDeque<Tramo> {
        &self.tramos
    }

    pub fn ultimo(&self) -> Option<Tramo> {
        self.tramos.back().copied()
    }

    pub fn primero(&self) -> Option<Tramo> {
        self.tramos.front().copied()
    }

    /// El índice del primer tramo que termina después de `x` (el que contiene
    /// a `x`, o el siguiente).
    fn posicion(&self, x: u32) -> usize {
        self.tramos.partition_point(|t| menor_igual(t.fin, x))
    }

    /// Deja un borde de tramo en `x` (si cae dentro de uno, lo parte en dos
    /// con el mismo estado: las cuentas no cambian).
    fn partir(&mut self, x: u32) {
        let i = self.posicion(x);
        let Some(t) = self.tramos.get(i).copied() else { return };
        if mayor(x, t.ini) && menor(x, t.fin) {
            let mut a = t;
            a.fin = x;
            let mut b = t;
            b.ini = x;
            self.tramos[i] = a;
            self.tramos.insert(i + 1, b);
        }
    }

    /// Recorta `[ini, fin)` a lo que el registro cubre; `None` si no queda nada.
    fn acotar(&self, ini: u32, fin: u32) -> Option<(u32, u32)> {
        let primero = self.tramos.front()?.ini;
        let ultimo = self.tramos.back()?.fin;
        let ini = maximo(ini, primero);
        let fin = minimo(fin, ultimo);
        if menor(ini, fin) { Some((ini, fin)) } else { None }
    }

    /// Salió `[ini, fin)` en el instante `t`. Lo que ya estaba anotado se volvió
    /// a mandar: queda en vuelo con el instante nuevo y marcado como
    /// retransmitido. Lo nuevo se agrega al final (`retransmision` dice si es
    /// un segmento que se reenvía y que el registro ya había soltado, cosa que
    /// solo pasa si se vació a propósito).
    pub fn anotar(&mut self, ini: u32, fin: u32, t: i64, retransmision: bool) {
        if !menor(ini, fin) {
            return;
        }
        let fin_conocido = self.tramos.back().map_or(ini, |u| u.fin);
        if !self.tramos.is_empty() && menor(ini, fin_conocido) {
            let hasta = minimo(fin, fin_conocido);
            self.partir(ini);
            self.partir(hasta);
            let mut i = self.posicion(ini);
            while i < self.tramos.len() {
                let mut tr = self.tramos[i];
                if mayor_igual(tr.ini, hasta) {
                    break;
                }
                if tr.perdido {
                    tr.perdido = false;
                    self.b_perdido = self.b_perdido.saturating_sub(tr.largo());
                }
                tr.t = t;
                tr.retransmitido = true;
                self.tramos[i] = tr;
                i += 1;
            }
        }
        if self.tramos.is_empty() || mayor(fin, fin_conocido) {
            let desde = if self.tramos.is_empty() { ini } else { maximo(ini, fin_conocido) };
            self.tramos.push_back(Tramo { ini: desde, fin, t, retransmitido: retransmision, sacado: false, perdido: false });
        }
    }

    fn quitar_cuentas(&mut self, tr: &Tramo, bytes: u32) {
        if tr.sacado {
            self.b_sacado = self.b_sacado.saturating_sub(bytes);
        }
        if tr.perdido {
            self.b_perdido = self.b_perdido.saturating_sub(bytes);
        }
    }

    /// El ACK acumulado llegó a `una`: lo de antes sale del registro. Lo que no
    /// estaba ya confirmado por SACK se agrega a `entregados`.
    pub fn avanzar(&mut self, una: u32, entregados: &mut Vec<Entregado>) {
        while let Some(tr) = self.tramos.front().copied() {
            if menor_igual(tr.fin, una) {
                self.tramos.pop_front();
                self.quitar_cuentas(&tr, tr.largo());
                if !tr.sacado {
                    entregados.push(Entregado { t: tr.t, fin: tr.fin, retransmitido: tr.retransmitido });
                }
            } else if menor(tr.ini, una) {
                // Confirmado a medias: queda lo que falta.
                let parte = una.wrapping_sub(tr.ini);
                self.quitar_cuentas(&tr, parte);
                let mut resto = tr;
                resto.ini = una;
                self.tramos[0] = resto;
                if !tr.sacado {
                    entregados.push(Entregado { t: tr.t, fin: una, retransmitido: tr.retransmitido });
                }
                break;
            } else {
                break;
            }
        }
        if self.tramos.is_empty() {
            self.b_sacado = 0;
            self.b_perdido = 0;
        }
    }

    /// El otro lado dice por SACK que tiene `[ini, fin)`. Lo que se marca por
    /// primera vez va a `entregados`.
    pub fn marcar_sacado(&mut self, ini: u32, fin: u32, entregados: &mut Vec<Entregado>) {
        let Some((ini, fin)) = self.acotar(ini, fin) else { return };
        self.partir(ini);
        self.partir(fin);
        let mut i = self.posicion(ini);
        while i < self.tramos.len() {
            let mut tr = self.tramos[i];
            if mayor_igual(tr.ini, fin) {
                break;
            }
            if !tr.sacado {
                tr.sacado = true;
                self.b_sacado = self.b_sacado.saturating_add(tr.largo());
                if tr.perdido {
                    tr.perdido = false;
                    self.b_perdido = self.b_perdido.saturating_sub(tr.largo());
                }
                entregados.push(Entregado { t: tr.t, fin: tr.fin, retransmitido: tr.retransmitido });
                self.tramos[i] = tr;
            }
            i += 1;
        }
    }

    /// El otro lado pudo haber tirado lo que confirmó por SACK (RFC 2018 8):
    /// todo vuelve a contar como no confirmado.
    pub fn desmarcar_sacados(&mut self) {
        for tr in self.tramos.iter_mut() {
            tr.sacado = false;
        }
        self.b_sacado = 0;
    }

    /// Da por perdido lo que no está confirmado ni ya perdido dentro de
    /// `[ini, fin)`; con `incluir_retransmitidos = false` respeta lo que ya se
    /// volvió a mandar (la regla de RFC 6675 no vuelve a dar por perdida una
    /// retransmisión: eso lo decide RACK por el tiempo, o el RTO). Lo que se
    /// marca de nuevo se agrega a `nuevos` como rangos (juntando los contiguos).
    pub fn marcar_perdido(&mut self, ini: u32, fin: u32, incluir_retransmitidos: bool, nuevos: &mut Vec<(u32, u32)>) {
        let Some((ini, fin)) = self.acotar(ini, fin) else { return };
        self.partir(ini);
        self.partir(fin);
        let mut i = self.posicion(ini);
        while i < self.tramos.len() {
            let mut tr = self.tramos[i];
            if mayor_igual(tr.ini, fin) {
                break;
            }
            if !tr.sacado && !tr.perdido && (incluir_retransmitidos || !tr.retransmitido) {
                tr.perdido = true;
                self.b_perdido = self.b_perdido.saturating_add(tr.largo());
                self.tramos[i] = tr;
                match nuevos.last_mut() {
                    Some(u) if u.1 == tr.ini => u.1 = tr.fin,
                    _ => nuevos.push((tr.ini, tr.fin)),
                }
            }
            i += 1;
        }
    }

    /// El primer pedazo perdido que hay que volver a mandar: `(inicio, largo)`,
    /// juntando tramos perdidos contiguos hasta `mss`.
    pub fn primero_perdido(&self, mss: usize) -> Option<(u32, usize)> {
        if self.b_perdido == 0 {
            return None;
        }
        let i = self.tramos.iter().position(|t| t.perdido)?;
        let ini = self.tramos[i].ini;
        let mut fin = self.tramos[i].fin;
        let mut j = i + 1;
        while (fin.wrapping_sub(ini) as usize) < mss {
            match self.tramos.get(j) {
                Some(t) if t.perdido && t.ini == fin => fin = t.fin,
                _ => break,
            }
            j += 1;
        }
        Some((ini, (fin.wrapping_sub(ini) as usize).min(mss)))
    }

    /// ¿Todo `[ini, fin)` está confirmado por SACK (o ya salió del registro)?
    pub fn todo_sacado(&self, ini: u32, fin: u32) -> bool {
        let Some((ini, fin)) = self.acotar(ini, fin) else { return true };
        let mut i = self.posicion(ini);
        while let Some(t) = self.tramos.get(i) {
            if mayor_igual(t.ini, fin) {
                break;
            }
            if !t.sacado {
                return false;
            }
            i += 1;
        }
        true
    }
}
