//! Las llamadas a los servicios de VirtualBox, por el canal `vbox-hgcm` que
//! presta su controlador de buses. Una llamada puede contestarse enseguida o
//! quedar pendiente con una ficha; la ficha 0 dice que los clientes se
//! perdieron (la máquina durmió o se restauró). Lo comparten el hilo del
//! módulo y los de las carpetas.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::sinc::Mutex;
use controlador::buses::anfitrion::CanalAnfitrion;
use controlador::remoto::anfitrion::Cliente;
use controlador::{Avisos, Causa, Fallo, espera};

/// Operaciones del canal.
const CONECTAR: u32 = 1;
const DESCONECTAR: u32 = 2;
const LLAMAR: u32 = 3;
const CANCELAR: u32 = 4;
/// Lo que se espera una llamada de las que terminan solas.
const PLAZO_US: u64 = 10_000_000;

/// Un parámetro de una llamada.
#[derive(Clone, Copy)]
pub enum P<'a> {
    E32(u32),
    E64(u64),
    /// Datos que van al anfitrión.
    Entra(&'a [u8]),
    /// Lugar para lo que el anfitrión conteste.
    Sale(usize),
    /// Datos que van y vuelven en el mismo lugar.
    Ambos(&'a [u8]),
}

enum Valor {
    E32(u32),
    E64(u64),
    Datos(Vec<u8>),
    Nada,
}

/// Lo que contestó el servicio.
pub struct Respuesta {
    /// El código de VirtualBox: negativo si falló.
    pub resultado: i32,
    valores: Vec<Valor>,
}

fn cortada() -> Fallo {
    Fallo::protocolo("VirtualBox: una respuesta cortada")
}

impl Respuesta {
    fn leer(d: &[u8]) -> Result<Respuesta, Fallo> {
        let mut en = 0usize;
        let mut toma = |n: usize| -> Result<&[u8], Fallo> {
            let t = d.get(en..en.checked_add(n).ok_or_else(cortada)?).ok_or_else(cortada)?;
            en += n;
            Ok(t)
        };
        let u32_de = |b: &[u8]| b.try_into().map(u32::from_le_bytes).map_err(|_| cortada());
        let resultado = u32_de(toma(4)?)? as i32;
        let mut valores = Vec::new();
        // Cada parámetro empieza con su clase; no hay cuenta: hasta el final.
        while let Ok(clase) = toma(1) {
            valores.push(match clase.first() {
                Some(1) => Valor::E32(u32_de(toma(4)?)?),
                Some(2) => Valor::E64(toma(8)?.try_into().map(u64::from_le_bytes).map_err(|_| cortada())?),
                Some(3) => Valor::Nada,
                Some(4 | 5) => {
                    let _dicho = toma(4)?;
                    let n = u32_de(toma(4)?)? as usize;
                    Valor::Datos(toma(n)?.to_vec())
                }
                _ => return Err(cortada()),
            });
        }
        Ok(Respuesta { resultado, valores })
    }

    /// El parámetro `i` como entero de 32 bits; 0 si no lo es.
    pub fn e32(&self, i: usize) -> u32 {
        match self.valores.get(i) {
            Some(Valor::E32(v)) => *v,
            _ => 0,
        }
    }

    pub fn e64(&self, i: usize) -> u64 {
        match self.valores.get(i) {
            Some(Valor::E64(v)) => *v,
            _ => 0,
        }
    }

    pub fn datos(&self, i: usize) -> &[u8] {
        match self.valores.get(i) {
            Some(Valor::Datos(d)) => d,
            _ => &[],
        }
    }

    /// La respuesta si la llamada salió bien.
    pub fn bien(self, que: &str) -> Result<Respuesta, Fallo> {
        if self.resultado < 0 {
            return Err(Fallo::nuevo(Causa::Rechazado, format!("VirtualBox no dejó {} (código {})", que, self.resultado)));
        }
        Ok(self)
    }
}

pub enum Estado {
    Hecha(Respuesta),
    Pendiente(u32),
}

struct Interno {
    canal: Cliente,
    /// Las fichas que alguien espera; lo demás que llegue se descarta.
    esperadas: Vec<u32>,
    listas: BTreeMap<u32, Vec<u8>>,
    /// Cambia cada vez que se pierden los clientes.
    epoca: u32,
}

impl Interno {
    fn recibir(&mut self) -> Result<(), Fallo> {
        for _ in 0..64 {
            let Some(s) = self.canal.recoger()? else { break };
            let Some((ficha, resto)) = s.split_first_chunk::<4>() else { return Err(cortada()) };
            let ficha = u32::from_le_bytes(*ficha);
            if ficha == 0 {
                self.epoca = self.epoca.wrapping_add(1);
                self.esperadas.clear();
                self.listas.clear();
            } else if self.esperadas.contains(&ficha) {
                // La respuesta empieza con la marca de hecha.
                self.listas.insert(ficha, resto.get(1..).unwrap_or_default().to_vec());
            }
        }
        Ok(())
    }

    fn tomar(&mut self, ficha: u32) -> Option<Result<Respuesta, Fallo>> {
        let d = self.listas.remove(&ficha)?;
        self.esperadas.retain(|&f| f != ficha);
        Some(Respuesta::leer(&d))
    }
}

#[derive(Clone)]
pub struct Hgcm(Arc<Mutex<Interno>>);

impl Hgcm {
    pub fn nuevo(mut canal: Cliente, avisos: &Avisos, aviso: u32) -> Result<Hgcm, Fallo> {
        canal.vigilar(avisos, aviso)?;
        Ok(Hgcm(Arc::new(Mutex::new(Interno { canal, esperadas: Vec::new(), listas: BTreeMap::new(), epoca: 1 }))))
    }

    pub fn epoca(&self) -> u32 {
        self.0.tomar().epoca
    }

    /// Da por perdidos los clientes (al despertar).
    pub fn olvidar_todo(&self) {
        let mut i = self.0.tomar();
        i.epoca = i.epoca.wrapping_add(1);
        i.esperadas.clear();
        i.listas.clear();
    }

    /// Recoge lo que haya llegado.
    pub fn recibir(&self) -> Result<(), Fallo> {
        self.0.tomar().recibir()
    }

    /// La respuesta de la llamada `ficha`, si ya llegó.
    pub fn tomar(&self, ficha: u32) -> Option<Result<Respuesta, Fallo>> {
        self.0.tomar().tomar(ficha)
    }

    pub fn conectar(&self, nombre: &str) -> Result<u32, Fallo> {
        let r = self.0.tomar().canal.pedir(CONECTAR, nombre.as_bytes())?;
        r.first_chunk::<4>().map(|c| u32::from_le_bytes(*c)).ok_or_else(cortada)
    }

    pub fn desconectar(&self, cliente: u32) -> Result<(), Fallo> {
        self.0.tomar().canal.pedir(DESCONECTAR, &cliente.to_le_bytes()).map(drop)
    }

    /// Hace una llamada sin esperarla.
    pub fn empezar(&self, cliente: u32, funcion: u32, parametros: &[P<'_>]) -> Result<Estado, Fallo> {
        let mut c = Vec::new();
        for v in [cliente, funcion, parametros.len() as u32] {
            c.extend_from_slice(&v.to_le_bytes());
        }
        for p in parametros {
            match p {
                P::E32(v) => {
                    c.push(1);
                    c.extend_from_slice(&v.to_le_bytes());
                }
                P::E64(v) => {
                    c.push(2);
                    c.extend_from_slice(&v.to_le_bytes());
                }
                P::Entra(d) | P::Ambos(d) => {
                    c.push(if matches!(p, P::Entra(_)) { 3 } else { 5 });
                    c.extend_from_slice(&(d.len() as u32).to_le_bytes());
                    c.extend_from_slice(d);
                }
                P::Sale(n) => {
                    c.push(4);
                    c.extend_from_slice(&(*n as u32).to_le_bytes());
                }
            }
        }
        let mut i = self.0.tomar();
        let r = i.canal.pedir(LLAMAR, &c)?;
        match r.split_first() {
            Some((1, resto)) => Ok(Estado::Hecha(Respuesta::leer(resto)?)),
            Some((0, resto)) => {
                let ficha = resto.first_chunk::<4>().map(|c| u32::from_le_bytes(*c)).ok_or_else(cortada)?;
                i.esperadas.push(ficha);
                Ok(Estado::Pendiente(ficha))
            }
            _ => Err(cortada()),
        }
    }

    /// Hace una llamada y la espera.
    pub fn llamar(&self, cliente: u32, funcion: u32, parametros: &[P<'_>]) -> Result<Respuesta, Fallo> {
        let ficha = match self.empezar(cliente, funcion, parametros)? {
            Estado::Hecha(r) => return Ok(r),
            Estado::Pendiente(f) => f,
        };
        let epoca = self.epoca();
        let mut respuesta = None;
        espera::hasta(PLAZO_US, || {
            let mut i = self.0.tomar();
            if let Err(f) = i.recibir() {
                respuesta = Some(Err(f));
            } else if let Some(r) = i.tomar(ficha) {
                respuesta = Some(r);
            }
            respuesta.is_some() || i.epoca != epoca
        });
        match respuesta {
            Some(r) => r,
            None => {
                self.cancelar(ficha);
                Err(Fallo::nuevo(Causa::PlazoVencido, "VirtualBox no contestó una llamada"))
            }
        }
    }

    pub fn cancelar(&self, ficha: u32) {
        let mut i = self.0.tomar();
        i.esperadas.retain(|&f| f != ficha);
        i.listas.remove(&ficha);
        // Si no se puede, el controlador de buses la suelta con el cliente.
        let _ = i.canal.pedir(CANCELAR, &ficha.to_le_bytes());
    }
}
