//! `AF_INET` y `AF_INET6` sobre el servicio `red`: TCP, UDP y los sockets de
//! ping. Lo que llega por los canales del servicio lo mueve el reactor a una
//! cola propia, así que `poll`, `MSG_PEEK` y los plazos son exactos.

mod datagramas;
pub(super) mod direcciones;
mod flujo;

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::sync::{Arc, Weak};

use biblioteca::sinc::Mutex;

use crate::errno::{Errno, Res};
use crate::reactor::{Observacion, Observador};

pub(super) use datagramas::controles;
pub(super) use flujo::informacion;

use super::{Comun, Protocolo, cliente, errno_de, tipo};

pub(crate) fn crear(dominio: i32, clase: i32, protocolo: i32, uid: u32, gid: u32) -> Res<Box<dyn Protocolo>> {
    let v6 = dominio == super::af::INET6;
    let icmp = if v6 { 58 } else { 1 };
    let (protocolo, ping) = match clase {
        tipo::FLUJO if matches!(protocolo, 0 | 6) => (6, false),
        tipo::DATAGRAMA if matches!(protocolo, 0 | 17) => (17, false),
        tipo::DATAGRAMA if protocolo == icmp => (icmp, true),
        // Los sockets crudos piden `CAP_NET_RAW`.
        tipo::CRUDO => return Err(Errno::EPERM),
        tipo::FLUJO | tipo::DATAGRAMA => return Err(Errno::EPROTONOSUPPORT),
        _ => return Err(Errno::ESOCKTNOSUPPORT),
    };
    if cliente().is_none() {
        return Err(Errno::ENETDOWN);
    }
    let comun = Comun::nuevo(dominio, clase, protocolo, uid, gid);
    Ok(if clase == tipo::FLUJO {
        Box::new(flujo::Tcp::nuevo(comun, v6))
    } else {
        Box::new(datagramas::Udp::nuevo(comun, v6, ping))
    })
}

/// A quién pertenece una respuesta que se espera del servicio.
enum Pendiente {
    Conexion(Weak<flujo::Nucleo>),
    Eco(Weak<datagramas::Nucleo>, alloc::vec::Vec<u8>, ::red::DirSocket),
}

/// Las peticiones que no se esperan (conectar, ping), por un canal propio.
struct Central {
    d: ::red::Diferidas,
    esperando: Mutex<(u32, BTreeMap<u32, Pendiente>)>,
}

impl Observador for Central {
    fn paso(&self, _senales: u32) {
        while let Some(c) = self.d.recoger() {
            let pendiente = self.esperando.tomar().1.remove(&c.etiqueta);
            match pendiente {
                // Si ya no está quien la pidió, soltar la respuesta cierra lo que traiga.
                Some(Pendiente::Conexion(n)) => {
                    if let Some(n) = n.upgrade() {
                        n.conectado(c.etiqueta, c.conexion());
                    }
                }
                Some(Pendiente::Eco(n, pedido, destino)) => {
                    if let Some(n) = n.upgrade() {
                        n.eco(pedido, destino, c.eco());
                    }
                }
                None => {}
            }
        }
    }
}

static CENTRAL: Mutex<Option<(Arc<Central>, Arc<Observacion>)>> = Mutex::new(None);

fn central() -> Res<Arc<Central>> {
    let mut g = CENTRAL.tomar();
    if let Some((c, _)) = g.as_ref() {
        return Ok(c.clone());
    }
    let canal = cliente().ok_or(Errno::ENETDOWN)?.conectar_canal().map_err(errno_de)?;
    let c = Arc::new(Central { d: ::red::Diferidas::nuevo(canal), esperando: Mutex::new((1, BTreeMap::new())) });
    let quien: Arc<dyn Observador> = c.clone();
    let o = crate::reactor::observar(c.d.canal(), biblioteca::interfaz::senales::LEGIBLE, &quien)?;
    *g = Some((c.clone(), Arc::new(o)));
    Ok(c)
}

/// Anota lo que se espera y envía la petición con su etiqueta.
fn pedir(p: Pendiente, enviar: impl FnOnce(&::red::Diferidas, u32) -> Result<(), ::red::ErrorRed>) -> Res<u32> {
    let c = central()?;
    let etiqueta = {
        let mut e = c.esperando.tomar();
        e.0 = e.0 % 0x7fff_fffe + 1;
        let etiqueta = e.0;
        e.1.insert(etiqueta, p);
        etiqueta
    };
    if let Err(x) = enviar(&c.d, etiqueta) {
        c.esperando.tomar().1.remove(&etiqueta);
        return Err(errno_de(x));
    }
    Ok(etiqueta)
}
