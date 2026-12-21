//! Reensamblado de datagramas IPv4 fragmentados (RFC 791 y 815), con los
//! límites que exige no regalarle memoria a quien manda fragmentos:
//!
//! - **Pocos datagramas a la vez** (`MAX_DATAGRAMAS`) y pocos por origen
//!   (`MAX_POR_ORIGEN`): un origen que llena la tabla solo desaloja lo suyo.
//! - **Pocos bytes en total** (`MAX_BYTES`): al pasarse se descarta el datagrama
//!   incompleto más viejo.
//! - **Plazo** (`PLAZO_NS`, 30 s): lo que no se completa se tira.
//! - **Tamaño máximo**: un datagrama no puede pasar de 65535 bytes con su
//!   cabecera, así que el último byte de la carga no pasa de 65515 (el «ping de
//!   la muerte»).
//! - **Fragmentos mal hechos**: uno que no es el último y no mide un múltiplo
//!   de 8 (o mide menos de 8) invalida todo el datagrama; dos «último» que no
//!   coinciden en el largo total, también.
//! - **Solapamientos** (RFC 5722, 1858 y 3128): dos fragmentos que se pisan con
//!   contenido distinto invalidan todo el datagrama y se anota para no volver a
//!   armarlo con lo que siga llegando; un fragmento idéntico a uno que ya está
//!   (un duplicado) se ignora.
//!
//! Son funciones sobre datos: no tocan aparatos ni llamadas.

use alloc::vec::Vec;

use crate::trama::Ip4;

/// Datagramas en reensamblado a la vez.
pub const MAX_DATAGRAMAS: usize = 32;
/// De un mismo origen, a la vez.
pub const MAX_POR_ORIGEN: usize = 8;
/// Bytes retenidos en total.
pub const MAX_BYTES: usize = 512 * 1024;
/// Fragmentos por datagrama como mucho (65515 / 8 daría 8189; nadie manda tantos).
pub const MAX_FRAGMENTOS: usize = 256;
/// Cuánto vive un datagrama incompleto (RFC 791: al menos 15 s; Linux usa 30 s).
pub const PLAZO_NS: i64 = 30 * 1_000_000_000;
/// La carga de un datagrama IPv4 no pasa de esto.
pub const MAX_CARGA: usize = 65535 - 20;
/// Cuántos datagramas invalidados se recuerdan (para no rearmarlos con lo que siga llegando).
const MAX_INVALIDOS: usize = 16;

/// Lo que identifica a un datagrama: origen, destino, protocolo e identificación.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Clave {
    pub origen: Ip4,
    pub destino: Ip4,
    pub protocolo: u8,
    pub identificacion: u16,
}

/// El resultado de agregar un fragmento.
#[derive(Debug, PartialEq, Eq)]
pub enum Resultado {
    /// Falta algo.
    Incompleto,
    /// Ya está todo: la carga del datagrama entero.
    Completo(Vec<u8>),
    /// El fragmento o el datagrama se descartó, por este motivo.
    Descartado(&'static str),
}

struct Datagrama {
    clave: Clave,
    /// Fragmentos por orden de desplazamiento: `(desplazamiento, datos)`.
    partes: Vec<(usize, Vec<u8>)>,
    /// Largo total si ya llegó el último fragmento.
    total: Option<usize>,
    bytes: usize,
    llegada: i64,
}

/// La tabla de datagramas en reensamblado.
#[derive(Default)]
pub struct Reensamblador {
    datagramas: Vec<Datagrama>,
    invalidos: Vec<(Clave, i64)>,
    bytes: usize,
    /// Cuántos datagramas se descartaron por plazo, por límites o por mal formados.
    pub descartados: u32,
    /// Cuántos se armaron completos.
    pub armados: u32,
}

impl Reensamblador {
    pub fn nuevo() -> Reensamblador {
        Reensamblador::default()
    }

    /// Datagramas incompletos ahora.
    pub fn en_curso(&self) -> usize {
        self.datagramas.len()
    }

    fn quitar(&mut self, pos: usize) {
        let d = self.datagramas.remove(pos);
        self.bytes = self.bytes.saturating_sub(d.bytes);
    }

    fn invalidar(&mut self, pos: usize, ahora: i64) {
        let clave = self.datagramas[pos].clave;
        self.quitar(pos);
        self.descartados += 1;
        if self.invalidos.len() >= MAX_INVALIDOS {
            self.invalidos.remove(0);
        }
        self.invalidos.push((clave, ahora + PLAZO_NS));
    }

    /// Agrega un fragmento: `desplazamiento` en bytes (múltiplo de 8), `mas`
    /// es el bit «más fragmentos» y `carga` lo que trae.
    pub fn agregar(&mut self, ahora: i64, clave: Clave, desplazamiento: usize, mas: bool, carga: &[u8]) -> Resultado {
        self.vencer(ahora);
        if desplazamiento % 8 != 0 {
            return Resultado::Descartado("fragmento con desplazamiento que no es múltiplo de 8");
        }
        if carga.is_empty() {
            return Resultado::Descartado("fragmento sin datos");
        }
        if mas && (carga.len() % 8 != 0) {
            return Resultado::Descartado("fragmento intermedio cuyo largo no es múltiplo de 8");
        }
        let fin = desplazamiento + carga.len();
        if fin > MAX_CARGA {
            return Resultado::Descartado("fragmento que pasa de 65535 bytes con la cabecera");
        }
        if self.invalidos.iter().any(|(c, _)| *c == clave) {
            return Resultado::Descartado("fragmento de un datagrama ya invalidado");
        }
        let pos = match self.datagramas.iter().position(|d| d.clave == clave) {
            Some(p) => p,
            None => {
                // Hace falta lugar: por origen, por cantidad y por bytes.
                while self.datagramas.iter().filter(|d| d.clave.origen == clave.origen).count() >= MAX_POR_ORIGEN {
                    let Some(p) = self.datagramas.iter().position(|d| d.clave.origen == clave.origen) else { break };
                    self.quitar(p);
                    self.descartados += 1;
                }
                while self.datagramas.len() >= MAX_DATAGRAMAS || self.bytes + carga.len() > MAX_BYTES {
                    if self.datagramas.is_empty() {
                        break;
                    }
                    self.quitar(0);
                    self.descartados += 1;
                }
                if self.bytes + carga.len() > MAX_BYTES {
                    return Resultado::Descartado("fragmento más grande que todo el espacio de reensamblado");
                }
                self.datagramas.push(Datagrama { clave, partes: Vec::new(), total: None, bytes: 0, llegada: ahora });
                self.datagramas.len() - 1
            }
        };
        // El último fragmento fija el largo total.
        if !mas {
            let d = &self.datagramas[pos];
            if d.total.is_some_and(|t| t != fin) || d.partes.iter().any(|(o, p)| o + p.len() > fin) {
                self.invalidar(pos, ahora);
                return Resultado::Descartado("dos fragmentos finales con largo total distinto, o datos más allá del final");
            }
        } else if self.datagramas[pos].total.is_some_and(|t| fin > t) {
            self.invalidar(pos, ahora);
            return Resultado::Descartado("fragmento más allá del final del datagrama");
        }
        // Solapamientos.
        enum Lugar {
            Antes(usize),
            Duplicado,
            Pisa,
        }
        let mut lugar = Lugar::Antes(self.datagramas[pos].partes.len());
        for (k, (o, p)) in self.datagramas[pos].partes.iter().enumerate() {
            let o_fin = o + p.len();
            if desplazamiento >= o_fin {
                continue;
            }
            lugar = if fin <= *o {
                Lugar::Antes(k)
            } else if *o == desplazamiento && p.as_slice() == carga {
                Lugar::Duplicado
            } else {
                Lugar::Pisa
            };
            break;
        }
        let lugar = match lugar {
            Lugar::Antes(k) => k,
            Lugar::Duplicado => return Resultado::Incompleto,
            Lugar::Pisa => {
                self.invalidar(pos, ahora);
                return Resultado::Descartado("fragmentos que se pisan con contenido distinto");
            }
        };
        if self.datagramas[pos].partes.len() >= MAX_FRAGMENTOS {
            self.invalidar(pos, ahora);
            return Resultado::Descartado("demasiados fragmentos en un datagrama");
        }
        let d = &mut self.datagramas[pos];
        d.partes.insert(lugar, (desplazamiento, carga.to_vec()));
        d.bytes += carga.len();
        if !mas {
            d.total = Some(fin);
        }
        self.bytes += carga.len();
        // ¿Está completo?
        let d = &self.datagramas[pos];
        let Some(total) = d.total else { return Resultado::Incompleto };
        let mut siguiente = 0usize;
        for (o, p) in &d.partes {
            if *o != siguiente {
                return Resultado::Incompleto;
            }
            siguiente = o + p.len();
        }
        if siguiente != total {
            return Resultado::Incompleto;
        }
        let mut entero = Vec::with_capacity(total);
        for (_, p) in &self.datagramas[pos].partes {
            entero.extend_from_slice(p);
        }
        self.quitar(pos);
        self.armados += 1;
        Resultado::Completo(entero)
    }

    /// Tira lo que ya pasó su plazo. Devuelve cuántos datagramas tiró.
    pub fn vencer(&mut self, ahora: i64) -> usize {
        let antes = self.datagramas.len();
        let mut k = 0;
        while k < self.datagramas.len() {
            if ahora - self.datagramas[k].llegada >= PLAZO_NS {
                self.quitar(k);
            } else {
                k += 1;
            }
        }
        self.invalidos.retain(|(_, hasta)| *hasta > ahora);
        let tirados = antes - self.datagramas.len();
        self.descartados += tirados as u32;
        tirados
    }

    /// El instante en que vence el datagrama más viejo (`None` si no hay).
    pub fn proximo_plazo(&self) -> Option<i64> {
        self.datagramas.iter().map(|d| d.llegada + PLAZO_NS).min()
    }
}
