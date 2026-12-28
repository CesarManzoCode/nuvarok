//! Lo que este controlador presta a otros módulos: el puntero absoluto
//! (`raton-vmware`) y la mensajería con VMware (`vmware`): pedidos al anfitrión
//! y los suyos que no atiende este controlador.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::sinc::Mutex;
use controlador::buses::anfitrion::CanalAnfitrion;
use controlador::{Avisos, Fallo};

use crate::{mensajes, puerta, puntero};

/// El aviso al módulo para que mire cuándo tiene que volver a despertar.
pub const AVISO_CAMBIO: u32 = 1;
const MAX_SUCESOS: usize = 256;

/// Operaciones de `raton-vmware`.
const ACTIVAR: u32 = 1;
const DESACTIVAR: u32 = 2;
/// Operaciones de `vmware`.
const PEDIR: u32 = 1;
/// Contesta `[1, texto…]` si el anfitrión copió algo nuevo y nada si no.
const LEER_PORTAPAPELES: u32 = 2;
const ESCRIBIR_PORTAPAPELES: u32 = 3;
/// La respuesta a un pedido `f` del anfitrión, que hasta entonces espera.
const RESPONDER: u32 = 4;

pub struct Compartido {
    modulo: Avisos,
    raton: Option<Avisos>,
    pub raton_activo: bool,
    posiciones: VecDeque<Vec<u8>>,
    mensajes: Option<Avisos>,
    pedidos: VecDeque<Vec<u8>>,
    /// La respuesta que dio quien usa la mensajería y todavía no salió.
    pub respuesta: Option<Vec<u8>>,
}

impl Compartido {
    pub fn nuevo(modulo: Avisos) -> Compartido {
        Compartido { modulo, raton: None, raton_activo: false, posiciones: VecDeque::new(), mensajes: None, pedidos: VecDeque::new(), respuesta: None }
    }

    fn cambiar_raton(&mut self, activo: bool) -> Result<(), Fallo> {
        if activo {
            puntero::activar()?;
        } else {
            puntero::desactivar()?;
        }
        self.raton_activo = activo;
        self.posiciones.clear();
        self.modulo.avisar(AVISO_CAMBIO, [0; 4])
    }

    /// Lee el puntero y avisa; devuelve `true` si hubo algo.
    pub fn leer_raton(&mut self) -> Result<bool, Fallo> {
        if !self.raton_activo {
            return Ok(false);
        }
        let mut nuevos = Vec::new();
        puntero::leer(&mut nuevos)?;
        if nuevos.is_empty() {
            return Ok(false);
        }
        for s in nuevos {
            if self.posiciones.len() >= MAX_SUCESOS {
                self.posiciones.pop_front();
            }
            self.posiciones.push_back(s);
        }
        if let Some(a) = &self.raton {
            a.avisar(0, [0; 4])?;
        }
        Ok(true)
    }

    /// Si alguien usa la mensajería.
    pub fn hay_quien(&self) -> bool {
        self.mensajes.is_some()
    }

    /// Un pedido del anfitrión para quien usa la mensajería.
    pub fn entregar(&mut self, pedido: Vec<u8>) -> Result<(), Fallo> {
        let Some(a) = &self.mensajes else { return Ok(()) };
        if self.pedidos.len() >= MAX_SUCESOS {
            self.pedidos.pop_front();
        }
        self.pedidos.push_back(pedido);
        a.avisar(0, [0; 4])
    }

    /// Tras despertar, el puntero vuelve a como estaba.
    pub fn despertar(&mut self) -> Result<(), Fallo> {
        if self.raton_activo {
            puntero::activar()?;
        }
        Ok(())
    }
}

pub struct Raton(pub Arc<Mutex<Compartido>>);

impl CanalAnfitrion for Raton {
    fn tipo(&self) -> String {
        String::from("raton-vmware")
    }

    fn pedir(&mut self, operacion: u32, _carga: &[u8]) -> Result<Vec<u8>, Fallo> {
        match operacion {
            ACTIVAR => self.0.tomar().cambiar_raton(true)?,
            DESACTIVAR => self.0.tomar().cambiar_raton(false)?,
            _ => return Err(Fallo::no_soportado("esa operación en el puntero de VMware")),
        }
        Ok(Vec::new())
    }

    fn vigilar(&mut self, avisos: &Avisos, _aviso: u32) -> Result<(), Fallo> {
        let mut c = self.0.tomar();
        c.raton = Some(avisos.duplicar()?);
        c.cambiar_raton(true)
    }

    fn recoger(&mut self) -> Result<Option<Vec<u8>>, Fallo> {
        Ok(self.0.tomar().posiciones.pop_front())
    }

    fn soltar(&mut self) {
        let mut c = self.0.tomar();
        c.raton = None;
        if c.raton_activo
            && let Err(f) = c.cambiar_raton(false)
        {
            biblioteca::eprintln!("vmware: {}", f);
        }
    }
}

pub struct Mensajeria(pub Arc<Mutex<Compartido>>);

impl CanalAnfitrion for Mensajeria {
    fn tipo(&self) -> String {
        String::from("vmware")
    }

    fn pedir(&mut self, operacion: u32, carga: &[u8]) -> Result<Vec<u8>, Fallo> {
        match operacion {
            // Sin tomar lo compartido: un pedido largo no detiene al puntero.
            PEDIR => mensajes::consultar(carga),
            // La selección va en varias órdenes seguidas: nadie más en medio.
            LEER_PORTAPAPELES => {
                let _c = self.0.tomar();
                Ok(puerta::leer_seleccion()?.map_or_else(Vec::new, |t| {
                    let mut r = alloc::vec![1u8];
                    r.extend_from_slice(&t);
                    r
                }))
            }
            ESCRIBIR_PORTAPAPELES => {
                let _c = self.0.tomar();
                puerta::poner_seleccion(carga).map(|()| Vec::new())
            }
            RESPONDER => {
                let mut c = self.0.tomar();
                c.respuesta = Some(carga.to_vec());
                c.modulo.avisar(AVISO_CAMBIO, [0; 4]).map(|()| Vec::new())
            }
            _ => Err(Fallo::no_soportado("esa operación en la mensajería de VMware")),
        }
    }

    fn vigilar(&mut self, avisos: &Avisos, _aviso: u32) -> Result<(), Fallo> {
        let mut c = self.0.tomar();
        c.mensajes = Some(avisos.duplicar()?);
        c.modulo.avisar(AVISO_CAMBIO, [0; 4])
    }

    fn recoger(&mut self) -> Result<Option<Vec<u8>>, Fallo> {
        Ok(self.0.tomar().pedidos.pop_front())
    }

    fn soltar(&mut self) {
        let mut c = self.0.tomar();
        c.mensajes = None;
        c.pedidos.clear();
        c.respuesta = None;
    }
}

pub fn ofrecidos(c: &Arc<Mutex<Compartido>>) -> [(&'static str, Box<dyn CanalAnfitrion>); 2] {
    [("raton", Box::new(Raton(Arc::clone(c)))), ("mensajes", Box::new(Mensajeria(Arc::clone(c))))]
}
