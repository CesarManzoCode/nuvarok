//! SDP (volumen 3, parte B): los elementos de datos, el servidor de este equipo
//! y el cliente que pregunta por un servicio. Todo va con el más significativo
//! primero.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;

use crate::datos::{Lector, Uuid, juntar};

pub const ATRIBUTO_HANDLE: u16 = 0x0000;
pub const ATRIBUTO_CLASES: u16 = 0x0001;
pub const ATRIBUTO_PROTOCOLOS: u16 = 0x0004;
pub const ATRIBUTO_NAVEGACION: u16 = 0x0005;
pub const ATRIBUTO_PERFILES: u16 = 0x0009;
pub const ATRIBUTO_NOMBRE: u16 = 0x0100;

/// La raíz pública de navegación.
const RAIZ_PUBLICA: Uuid = Uuid::de16(0x1002);
pub const UUID_RFCOMM: Uuid = Uuid::de16(0x0003);
pub const UUID_L2CAP: Uuid = Uuid::de16(0x0100);

/// Lo más hondo que se anidan las secuencias.
const HONDO: u8 = 8;
/// Lo más grande que se junta de una respuesta.
const MAX_RESPUESTA: usize = 64 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Elemento {
    Nulo,
    /// Valor y ancho en bytes.
    Entero(u128, u8),
    ConSigno(u128, u8),
    Uuid(Uuid),
    Texto(Vec<u8>),
    Booleano(bool),
    Secuencia(Vec<Elemento>),
    Alternativa(Vec<Elemento>),
    Url(Box<[u8]>),
}

impl Elemento {
    pub fn u8(v: u8) -> Elemento {
        Elemento::Entero(v.into(), 1)
    }

    pub fn u16(v: u16) -> Elemento {
        Elemento::Entero(v.into(), 2)
    }

    pub fn u32(v: u32) -> Elemento {
        Elemento::Entero(v.into(), 4)
    }

    pub fn escribir(&self, salida: &mut Vec<u8>) {
        let fijo = |salida: &mut Vec<u8>, tipo: u8, valor: u128, ancho: u8| {
            let (indice, n) = match ancho {
                1 => (0, 1),
                2 => (1, 2),
                4 => (2, 4),
                8 => (3, 8),
                _ => (4, 16),
            };
            salida.push(tipo << 3 | indice);
            salida.extend_from_slice(&valor.to_be_bytes()[16 - n..]);
        };
        let variable = |salida: &mut Vec<u8>, tipo: u8, cuerpo: &[u8]| {
            if let Ok(n) = u8::try_from(cuerpo.len()) {
                salida.extend_from_slice(&[tipo << 3 | 5, n]);
            } else if let Ok(n) = u16::try_from(cuerpo.len()) {
                salida.push(tipo << 3 | 6);
                salida.extend_from_slice(&n.to_be_bytes());
            } else {
                salida.push(tipo << 3 | 7);
                salida.extend_from_slice(&(cuerpo.len() as u32).to_be_bytes());
            }
            salida.extend_from_slice(cuerpo);
        };
        match self {
            Elemento::Nulo => salida.push(0),
            Elemento::Entero(v, a) => fijo(salida, 1, *v, *a),
            Elemento::ConSigno(v, a) => fijo(salida, 2, *v, *a),
            Elemento::Uuid(u) => match u.corto() {
                Some(c) => fijo(salida, 3, c.into(), 2),
                None => fijo(salida, 3, u.0, 16),
            },
            Elemento::Texto(t) => variable(salida, 4, t),
            Elemento::Booleano(b) => salida.extend_from_slice(&[0x28, u8::from(*b)]),
            Elemento::Secuencia(v) | Elemento::Alternativa(v) => {
                let mut cuerpo = Vec::new();
                for e in v {
                    e.escribir(&mut cuerpo);
                }
                let tipo = if matches!(self, Elemento::Secuencia(_)) { 6 } else { 7 };
                variable(salida, tipo, &cuerpo);
            }
            Elemento::Url(u) => variable(salida, 8, u),
        }
    }

    pub fn leer(l: &mut Lector, hondo: u8) -> Option<Elemento> {
        let cabeza = l.u8()?;
        let (tipo, indice) = (cabeza >> 3, cabeza & 7);
        if tipo == 0 {
            return (indice == 0).then_some(Elemento::Nulo);
        }
        let largo = match indice {
            0..=4 => 1usize << indice,
            5 => usize::from(l.u8()?),
            6 => usize::from(l.be16()?),
            _ => usize::try_from(l.be32()?).ok()?,
        };
        let cuerpo = l.bytes(largo)?;
        let numero = || (cuerpo.len() <= 16).then(|| cuerpo.iter().fold(0u128, |a, &b| a << 8 | u128::from(b)));
        Some(match tipo {
            1 => Elemento::Entero(numero()?, largo as u8),
            2 => Elemento::ConSigno(numero()?, largo as u8),
            3 => Elemento::Uuid(match largo {
                2 => Uuid::de16(numero()? as u16),
                4 => Uuid::de32(numero()? as u32),
                16 => Uuid(numero()?),
                _ => return None,
            }),
            4 => Elemento::Texto(cuerpo.to_vec()),
            5 => Elemento::Booleano(cuerpo.first() != Some(&0)),
            6 | 7 => {
                if hondo >= HONDO {
                    return None;
                }
                let mut dentro = Lector::nuevo(cuerpo);
                let mut v = Vec::new();
                while !dentro.vacio() {
                    v.push(Elemento::leer(&mut dentro, hondo + 1)?);
                }
                if tipo == 6 { Elemento::Secuencia(v) } else { Elemento::Alternativa(v) }
            }
            8 => Elemento::Url(cuerpo.into()),
            _ => return None,
        })
    }

    fn hijos(&self) -> &[Elemento] {
        match self {
            Elemento::Secuencia(v) | Elemento::Alternativa(v) => v,
            _ => &[],
        }
    }

    fn contiene(&self, u: Uuid) -> bool {
        matches!(self, Elemento::Uuid(x) if *x == u) || self.hijos().iter().any(|e| e.contiene(u))
    }
}

/// Un registro de servicio: identificador de atributo y valor.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Registro(pub BTreeMap<u16, Elemento>);

impl Registro {
    /// Un servicio en un canal de RFCOMM.
    pub fn rfcomm(clases: &[Uuid], canal: u8, nombre: &str, perfil: Option<(Uuid, u16)>) -> Registro {
        let mut r = Registro::de_clases(clases, nombre, perfil);
        r.0.insert(
            ATRIBUTO_PROTOCOLOS,
            Elemento::Secuencia(vec![
                Elemento::Secuencia(vec![Elemento::Uuid(UUID_L2CAP)]),
                Elemento::Secuencia(vec![Elemento::Uuid(UUID_RFCOMM), Elemento::u8(canal)]),
            ]),
        );
        r
    }

    /// Un servicio directo sobre L2CAP, con el protocolo que va encima.
    pub fn l2cap(clases: &[Uuid], psm: u16, encima: &[Elemento], nombre: &str, perfil: Option<(Uuid, u16)>) -> Registro {
        let mut r = Registro::de_clases(clases, nombre, perfil);
        let mut lista = vec![Elemento::Secuencia(vec![Elemento::Uuid(UUID_L2CAP), Elemento::u16(psm)])];
        if !encima.is_empty() {
            lista.push(Elemento::Secuencia(encima.to_vec()));
        }
        r.0.insert(ATRIBUTO_PROTOCOLOS, Elemento::Secuencia(lista));
        r
    }

    fn de_clases(clases: &[Uuid], nombre: &str, perfil: Option<(Uuid, u16)>) -> Registro {
        let mut r = Registro::default();
        r.0.insert(ATRIBUTO_CLASES, Elemento::Secuencia(clases.iter().map(|&u| Elemento::Uuid(u)).collect()));
        r.0.insert(ATRIBUTO_NAVEGACION, Elemento::Secuencia(vec![Elemento::Uuid(RAIZ_PUBLICA)]));
        if let Some((uuid, version)) = perfil {
            let p = Elemento::Secuencia(vec![Elemento::Uuid(uuid), Elemento::u16(version)]);
            r.0.insert(ATRIBUTO_PERFILES, Elemento::Secuencia(vec![p]));
        }
        r.0.insert(ATRIBUTO_NOMBRE, Elemento::Texto(nombre.as_bytes().to_vec()));
        r
    }

    /// El parámetro que acompaña a un protocolo en la lista de protocolos: el
    /// canal de RFCOMM o el PSM de L2CAP.
    pub fn protocolo(&self, uuid: Uuid) -> Option<u16> {
        let lista = self.0.get(&ATRIBUTO_PROTOCOLOS)?;
        lista.hijos().iter().find_map(|capa| match capa.hijos() {
            [Elemento::Uuid(u), Elemento::Entero(v, _), ..] if *u == uuid => u16::try_from(*v).ok(),
            _ => None,
        })
    }

    fn coincide(&self, patron: &[Uuid]) -> bool {
        patron.iter().all(|&u| self.0.values().any(|e| e.contiene(u)))
    }

    /// La secuencia `id, valor, …` de los atributos pedidos.
    fn atributos(&self, pedidos: &[(u16, u16)]) -> Elemento {
        let v = self
            .0
            .iter()
            .filter(|(id, _)| pedidos.iter().any(|&(a, b)| (a..=b).contains(id)))
            .flat_map(|(&id, e)| [Elemento::u16(id), e.clone()])
            .collect();
        Elemento::Secuencia(v)
    }
}

mod pdu {
    pub const ERROR: u8 = 0x01;
    pub const BUSCAR: u8 = 0x02;
    pub const BUSCAR_RESPUESTA: u8 = 0x03;
    pub const ATRIBUTOS: u8 = 0x04;
    pub const ATRIBUTOS_RESPUESTA: u8 = 0x05;
    pub const BUSCAR_ATRIBUTOS: u8 = 0x06;
    pub const BUSCAR_ATRIBUTOS_RESPUESTA: u8 = 0x07;
}

const E_HANDLE: u16 = 0x0002;
const E_SINTAXIS: u16 = 0x0003;
const E_CONTINUACION: u16 = 0x0005;

fn trama(tipo: u8, transaccion: u16, cuerpo: &[u8]) -> Vec<u8> {
    juntar(&[&[tipo], &transaccion.to_be_bytes(), &(cuerpo.len() as u16).to_be_bytes(), cuerpo])
}

/// Lee el estado de continuación: el desplazamiento por donde se iba.
fn continuacion(l: &mut Lector) -> Option<usize> {
    match l.u8()? {
        0 => Some(0),
        2 => Some(usize::from(l.be16()?)),
        _ => None,
    }
}

fn patron(l: &mut Lector) -> Option<Vec<Uuid>> {
    let e = Elemento::leer(l, 0)?;
    let v: Vec<Uuid> = e
        .hijos()
        .iter()
        .filter_map(|x| match x {
            Elemento::Uuid(u) => Some(*u),
            _ => None,
        })
        .collect();
    (!v.is_empty() && v.len() == e.hijos().len()).then_some(v)
}

fn pedidos(l: &mut Lector) -> Option<Vec<(u16, u16)>> {
    let e = Elemento::leer(l, 0)?;
    e.hijos()
        .iter()
        .map(|x| match *x {
            Elemento::Entero(v, 2) => Some((v as u16, v as u16)),
            Elemento::Entero(v, 4) => Some(((v >> 16) as u16, v as u16)),
            _ => None,
        })
        .collect()
}

#[derive(Default)]
pub struct Servidor {
    registros: BTreeMap<u32, Registro>,
    siguiente: u32,
}

impl Servidor {
    /// Publica un registro y devuelve su handle.
    pub fn agregar(&mut self, mut registro: Registro) -> u32 {
        // Los handles hasta 0xFFFF están reservados.
        self.siguiente = self.siguiente.max(0x0001_0000).saturating_add(1);
        let handle = self.siguiente;
        registro.0.insert(ATRIBUTO_HANDLE, Elemento::u32(handle));
        self.registros.insert(handle, registro);
        handle
    }

    pub fn quitar(&mut self, handle: u32) {
        self.registros.remove(&handle);
    }

    /// Las clases de los servicios publicados, para la respuesta ampliada.
    pub fn clases(&self) -> Vec<Uuid> {
        self.registros
            .values()
            .filter_map(|r| r.0.get(&ATRIBUTO_CLASES))
            .flat_map(|e| e.hijos())
            .filter_map(|e| match e {
                Elemento::Uuid(u) => Some(*u),
                _ => None,
            })
            .collect()
    }

    /// Contesta un pedido; `mtu` es el del canal.
    pub fn atender(&self, datos: &[u8], mtu: u16) -> Option<Vec<u8>> {
        let mut l = Lector::nuevo(datos);
        let (tipo, transaccion, largo) = (l.u8()?, l.be16()?, l.be16()?);
        let error = |c: u16| Some(trama(pdu::ERROR, transaccion, &c.to_be_bytes()));
        if usize::from(largo) != l.quedan() {
            return error(E_SINTAXIS);
        }
        // Cabecera, cuenta y continuación se restan de cada trozo.
        let cabe = usize::from(mtu).saturating_sub(12).max(16);
        let (respuesta, lista, desde, maximo) = match tipo {
            pdu::BUSCAR => {
                let (Some(p), Some(maximo), Some(desde)) = (patron(&mut l), l.be16(), continuacion(&mut l)) else {
                    return error(E_SINTAXIS);
                };
                let todos: Vec<u32> = self
                    .registros
                    .iter()
                    .filter(|(_, r)| r.coincide(&p))
                    .map(|(&h, _)| h)
                    .take(usize::from(maximo))
                    .collect();
                if desde > todos.len() {
                    return error(E_CONTINUACION);
                }
                let parte = &todos[desde..(desde + cabe / 4).min(todos.len())];
                let hasta = desde + parte.len();
                let mut c = juntar(&[&(todos.len() as u16).to_be_bytes(), &(parte.len() as u16).to_be_bytes()]);
                for h in parte {
                    c.extend_from_slice(&h.to_be_bytes());
                }
                if hasta < todos.len() {
                    c.push(2);
                    c.extend_from_slice(&(hasta as u16).to_be_bytes());
                } else {
                    c.push(0);
                }
                return Some(trama(pdu::BUSCAR_RESPUESTA, transaccion, &c));
            }
            pdu::ATRIBUTOS => {
                let (Some(h), Some(maximo), Some(p), Some(desde)) =
                    (l.be32(), l.be16(), pedidos(&mut l), continuacion(&mut l))
                else {
                    return error(E_SINTAXIS);
                };
                let Some(r) = self.registros.get(&h) else { return error(E_HANDLE) };
                (pdu::ATRIBUTOS_RESPUESTA, r.atributos(&p), desde, maximo)
            }
            pdu::BUSCAR_ATRIBUTOS => {
                let (Some(busca), Some(maximo), Some(p), Some(desde)) =
                    (patron(&mut l), l.be16(), pedidos(&mut l), continuacion(&mut l))
                else {
                    return error(E_SINTAXIS);
                };
                let listas = self.registros.values().filter(|r| r.coincide(&busca)).map(|r| r.atributos(&p));
                (pdu::BUSCAR_ATRIBUTOS_RESPUESTA, Elemento::Secuencia(listas.collect()), desde, maximo)
            }
            _ => return error(E_SINTAXIS),
        };
        let mut completa = Vec::new();
        lista.escribir(&mut completa);
        if desde > completa.len() {
            return error(E_CONTINUACION);
        }
        let n = (completa.len() - desde).min(cabe).min(usize::from(maximo.max(7)));
        let hasta = desde + n;
        let mut c = juntar(&[&(n as u16).to_be_bytes(), &completa[desde..hasta]]);
        match u16::try_from(hasta) {
            Ok(h) if hasta < completa.len() => {
                c.push(2);
                c.extend_from_slice(&h.to_be_bytes());
            }
            _ => c.push(0),
        }
        Some(trama(respuesta, transaccion, &c))
    }
}

pub enum Avance {
    Pedir(Vec<u8>),
    Listo(Vec<Registro>),
    Fallo(&'static str),
}

/// Una búsqueda en el servidor del otro, con `ServiceSearchAttribute`.
pub struct Consulta {
    uuid: Uuid,
    transaccion: u16,
    junto: Vec<u8>,
}

impl Consulta {
    pub fn nueva(uuid: Uuid) -> Consulta {
        Consulta { uuid, transaccion: 0, junto: Vec::new() }
    }

    fn pedir(&mut self, continuacion: &[u8]) -> Vec<u8> {
        self.transaccion = self.transaccion.wrapping_add(1);
        let mut cuerpo = Vec::new();
        Elemento::Secuencia(vec![Elemento::Uuid(self.uuid)]).escribir(&mut cuerpo);
        cuerpo.extend_from_slice(&[0xff, 0xff]);
        Elemento::Secuencia(vec![Elemento::u32(0x0000_ffff)]).escribir(&mut cuerpo);
        cuerpo.push(continuacion.len() as u8);
        cuerpo.extend_from_slice(continuacion);
        trama(pdu::BUSCAR_ATRIBUTOS, self.transaccion, &cuerpo)
    }

    /// El primer pedido.
    pub fn empezar(&mut self) -> Vec<u8> {
        self.pedir(&[])
    }

    pub fn respuesta(&mut self, datos: &[u8]) -> Avance {
        let mut l = Lector::nuevo(datos);
        let (Some(tipo), Some(transaccion), Some(_)) = (l.u8(), l.be16(), l.be16()) else {
            return Avance::Fallo("respuesta de SDP truncada");
        };
        if tipo != pdu::BUSCAR_ATRIBUTOS_RESPUESTA || transaccion != self.transaccion {
            return Avance::Fallo("el otro respondió con error a la búsqueda SDP");
        }
        let Some(trozo) = l.be16().and_then(|n| l.bytes(n.into())) else {
            return Avance::Fallo("respuesta de SDP truncada");
        };
        if self.junto.len() + trozo.len() > MAX_RESPUESTA {
            return Avance::Fallo("respuesta de SDP demasiado grande");
        }
        self.junto.extend_from_slice(trozo);
        let Some(sigue) = l.u8().and_then(|n| l.bytes(usize::from(n.min(16)))) else {
            return Avance::Fallo("respuesta de SDP sin continuación");
        };
        if !sigue.is_empty() {
            // Sin avance no terminaría nunca.
            if trozo.is_empty() {
                return Avance::Fallo("el otro no avanza en su respuesta SDP");
            }
            let sigue = sigue.to_vec();
            return Avance::Pedir(self.pedir(&sigue));
        }
        let Some(lista) = Elemento::leer(&mut Lector::nuevo(&self.junto), 0) else {
            return Avance::Fallo("registros de SDP ilegibles");
        };
        let registros = lista
            .hijos()
            .iter()
            .map(|r| {
                let pares = r.hijos().chunks_exact(2).filter_map(|p| match p {
                    [Elemento::Entero(id, 2), valor] => Some((*id as u16, valor.clone())),
                    _ => None,
                });
                Registro(pares.collect())
            })
            .collect();
        Avance::Listo(registros)
    }
}
