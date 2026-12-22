//! A qué se conecta el cable de un virtio-net: otra máquina (un conmutador en
//! memoria) o el servicio `red`, que ve una interfaz externa.
//!
//! Las tramas salen de un aparato con su candado ya suelto, así que dos
//! máquinas pueden mandarse tramas a la vez sin bloquearse.

use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use biblioteca as nv;
use nv::interfaz::Instante;
use nv::sinc::Mutex;

use red::cliente::{Cliente, ErrorRed, InterfazExterna};
use red::trama::Mac;

/// El otro extremo del cable de un aparato de red.
pub trait Enlace: Send + Sync {
    /// Saca una trama Ethernet (sin CRC) por el medio.
    fn enviar(&self, trama: &[u8]);
    fn arriba(&self) -> bool {
        true
    }
}

/// Quien recibe las tramas que llegan por el cable.
pub trait Receptor: Send + Sync {
    fn recibir(&self, trama: &[u8]);
}

/// Direcciones que aprende el conmutador.
const MAXIMO_APRENDIDAS: usize = 1024;

#[derive(Default)]
struct Tabla {
    puertos: Vec<Weak<Puerto>>,
    /// MAC aprendida y el número de su puerto.
    direcciones: Vec<(Mac, usize)>,
}

/// Un conmutador Ethernet en memoria entre máquinas virtuales.
#[derive(Default)]
pub struct Conmutador {
    tabla: Mutex<Tabla>,
}

/// Un puerto del conmutador: el enlace de un aparato.
pub struct Puerto {
    conmutador: Arc<Conmutador>,
    numero: usize,
    receptor: Mutex<Option<Weak<dyn Receptor>>>,
}

impl Conmutador {
    pub fn nuevo() -> Arc<Conmutador> {
        Arc::new(Conmutador::default())
    }

    pub fn puerto(self: &Arc<Self>) -> Arc<Puerto> {
        let mut tabla = self.tabla.tomar();
        let numero = tabla.puertos.len();
        let puerto = Arc::new(Puerto { conmutador: self.clone(), numero, receptor: Mutex::new(None) });
        tabla.puertos.push(Arc::downgrade(&puerto));
        puerto
    }

    /// Aprende el origen y da los puertos a los que va la trama.
    fn destinos(&self, origen: usize, trama: &[u8]) -> Vec<Arc<Puerto>> {
        let (Some(destino), Some(desde)) = (trama.get(0..6), trama.get(6..12)) else { return Vec::new() };
        let mut mac = [0u8; 6];
        mac.copy_from_slice(desde);
        let mut tabla = self.tabla.tomar();
        if mac[0] & 1 == 0 {
            match tabla.direcciones.iter_mut().find(|(m, _)| *m == mac) {
                Some(entrada) => entrada.1 = origen,
                None => {
                    if tabla.direcciones.len() == MAXIMO_APRENDIDAS {
                        tabla.direcciones.remove(0);
                    }
                    tabla.direcciones.push((mac, origen));
                }
            }
        }
        let conocido = tabla.direcciones.iter().find(|(m, _)| m[..] == *destino).map(|(_, p)| *p);
        match conocido {
            Some(p) if destino[0] & 1 == 0 => {
                tabla.puertos.get(p).filter(|_| p != origen).and_then(Weak::upgrade).into_iter().collect()
            }
            _ => tabla.puertos.iter().enumerate().filter(|(n, _)| *n != origen).filter_map(|(_, p)| p.upgrade()).collect(),
        }
    }
}

impl Puerto {
    /// Quién recibe lo que llega a este puerto.
    pub fn conectar(&self, receptor: Weak<dyn Receptor>) {
        *self.receptor.tomar() = Some(receptor);
    }
}

impl Enlace for Puerto {
    fn enviar(&self, trama: &[u8]) {
        for destino in self.conmutador.destinos(self.numero, trama) {
            let receptor = destino.receptor.tomar().as_ref().and_then(Weak::upgrade);
            if let Some(r) = receptor {
                r.recibir(trama);
            }
        }
    }
}

/// La salida hacia el servicio `red`: una interfaz externa cuyo «medio» es el
/// cable de la máquina virtual. Lo que el invitado manda le llega a `red`;
/// lo que `red` saca por la interfaz le llega al invitado.
pub struct SalidaRed {
    interfaz: InterfazExterna,
    receptor: Mutex<Option<Weak<dyn Receptor>>>,
    /// Tramas que el servicio no aceptó (su cola llena o cerrado).
    perdidas: AtomicU64,
}

impl SalidaRed {
    /// Registra la interfaz (`mac` es la del extremo del anfitrión, distinta
    /// de la del invitado) e informa el enlace.
    pub fn registrar(cliente: &Cliente, nombre: &str, mac: Mac, mtu: u16) -> Result<Arc<SalidaRed>, ErrorRed> {
        let interfaz = cliente.registrar_externa(nombre, mac, mtu)?;
        interfaz.informar_enlace(true, 10000, 2)?;
        Ok(Arc::new(SalidaRed { interfaz, receptor: Mutex::new(None), perdidas: AtomicU64::new(0) }))
    }

    pub fn conectar(&self, receptor: Weak<dyn Receptor>) {
        *self.receptor.tomar() = Some(receptor);
    }

    /// El id de la interfaz en el servicio `red`.
    pub fn id(&self) -> u32 {
        self.interfaz.id()
    }

    pub fn perdidas(&self) -> u64 {
        self.perdidas.load(Ordering::Relaxed)
    }

    /// Espera una trama del servicio hasta `plazo` y se la da al invitado. Lo
    /// llama en bucle el hilo que el monitor dedica a la red.
    pub fn atender(&self, plazo: Instante) -> Result<(), ErrorRed> {
        let trama = self.interfaz.esperar_trama(plazo)?;
        let receptor = self.receptor.tomar().as_ref().and_then(Weak::upgrade);
        if let Some(r) = receptor {
            r.recibir(&trama);
        }
        Ok(())
    }
}

impl Enlace for SalidaRed {
    fn enviar(&self, trama: &[u8]) {
        if self.interfaz.entregar_trama(trama).is_err() {
            self.perdidas.fetch_add(1, Ordering::Relaxed);
        }
    }
}
