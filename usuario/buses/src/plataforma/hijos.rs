//! Los aparatos que un controlador de plataforma publica para otros servicios
//! (hoy, los HID de las Surface para `entrada`). Cada uno se publica en el
//! administrador; a quien lo toma se le atiende desde este mismo hilo con el
//! protocolo de `remoto::hid`.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use administrador::{Apertura, AparatoPublicado, BusAparato, Cliente as Administrador, Testigo};
use controlador::familias::plataforma::Hijo;
use controlador::remoto::hid::{FALLO, INFORME, PedidoHid, RESPUESTA};
use controlador::{Fallo, Identidad};
use biblioteca as nv;
use nv::interfaz::{modo_espera, senales};
use nv::{Canal, Error, Puerto};

/// Mensajes de un cliente que se atienden seguidos.
const POR_VEZ: usize = 16;

struct Cliente {
    canal: Canal,
    /// Mientras viva, el aparato está entregado.
    _testigo: Testigo,
    empezado: bool,
}

struct Publicado {
    equipo: u32,
    hijo: Hijo,
    id: u32,
    proveedor: Canal,
    cliente: Option<Cliente>,
    /// La clave del proveedor; la del cliente es la siguiente.
    clave: u64,
}

pub(super) struct Hijos {
    administrador: Option<Administrador>,
    publicados: Vec<Publicado>,
    primera: u64,
    siguiente: u64,
}

/// Lo que pidió el cliente del hijo `.1` del equipo `.0`.
pub(super) struct Pedido {
    pub equipo: u32,
    pub hijo: u16,
    pub pedido: PedidoHid,
}

impl Hijos {
    /// Las claves del puerto desde `primera` son suyas.
    pub fn nuevos(administrador: Option<Administrador>, primera: u64) -> Hijos {
        Hijos { administrador, publicados: Vec::new(), primera, siguiente: primera }
    }

    /// Deja publicados justo los de `hay` para ese equipo. Devuelve lo que falló.
    pub fn poner_al_dia(&mut self, puerto: &Puerto, equipo: u32, hay: &[Hijo]) -> Vec<String> {
        let mut fallos = Vec::new();
        let mut i = 0;
        while i < self.publicados.len() {
            let p = &self.publicados[i];
            if p.equipo == equipo && !hay.contains(&p.hijo) {
                self.quitar(puerto, i);
            } else {
                i += 1;
            }
        }
        for h in hay {
            if self.publicados.iter().any(|p| p.equipo == equipo && p.hijo == *h) {
                continue;
            }
            if let Err(t) = self.publicar(puerto, equipo, h) {
                fallos.push(t);
            }
        }
        fallos
    }

    fn publicar(&mut self, puerto: &Puerto, equipo: u32, h: &Hijo) -> Result<(), String> {
        let administrador = self.administrador.as_ref().ok_or_else(|| format!("sin conexión con el administrador para publicar {}", h.nombre))?;
        let (nuestro, suyo) = Canal::crear().map_err(|e| format!("CanalCrear: {:?}", e))?;
        let clave = self.siguiente;
        self.siguiente += 2;
        puerto
            .observar(&nuestro, clave, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL)
            .map_err(|e| format!("ObjetoEsperarAsincrono: {:?}", e))?;
        let ruta = format!("{}:{}:{}", h.bus, equipo, h.id);
        let que = AparatoPublicado::nuevo(BusAparato::Otro(h.bus), Identidad::otro(h.bus, &[h.nombre]), &ruta, h.nombre);
        match administrador.publicar(&que, suyo) {
            Ok(id) => {
                self.publicados.push(Publicado { equipo, hijo: h.clone(), id, proveedor: nuestro, cliente: None, clave });
                Ok(())
            }
            Err(e) => {
                let _ = puerto.cancelar_espera(clave);
                Err(format!("administrador: PUBLICAR {}: {:?}", ruta, e))
            }
        }
    }

    fn quitar(&mut self, puerto: &Puerto, i: usize) {
        let p = self.publicados.remove(i);
        let _ = puerto.cancelar_espera(p.clave);
        if p.cliente.is_some() {
            let _ = puerto.cancelar_espera(p.clave + 1);
        }
        if let Some(a) = self.administrador.as_ref() {
            let _ = a.retirar(p.id);
        }
    }

    pub fn retirar_equipo(&mut self, puerto: &Puerto, equipo: u32) {
        let _ = self.poner_al_dia(puerto, equipo, &[]);
    }

    pub fn es_suya(&self, clave: u64) -> bool {
        clave >= self.primera && clave < self.siguiente
    }

    /// Lo que llegó por una de sus claves. Devuelve lo que pide el cliente.
    pub fn atender(&mut self, puerto: &Puerto, clave: u64) -> Vec<Pedido> {
        let mut pedidos = Vec::new();
        let Some(i) = self.publicados.iter().position(|p| p.clave == clave || p.clave + 1 == clave) else { return pedidos };
        if self.publicados[i].clave == clave {
            match Apertura::leer(&self.publicados[i].proveedor) {
                Ok(a) => {
                    let p = &mut self.publicados[i];
                    let _ = puerto.cancelar_espera(p.clave + 1);
                    let observado = puerto.observar(&a.canal, p.clave + 1, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL);
                    // Sin poder oírlo no se entrega: al soltar el canal lo sabe.
                    p.cliente = observado.ok().map(|()| Cliente { canal: a.canal, _testigo: a.testigo, empezado: false });
                }
                Err(Error::ParCerrado) => self.quitar(puerto, i),
                Err(_) => {}
            }
            return pedidos;
        }
        let p = &mut self.publicados[i];
        let Some(c) = &p.cliente else { return pedidos };
        for _ in 0..POR_VEZ {
            match c.canal.leer() {
                Ok(m) => match PedidoHid::leer(&m.datos) {
                    Some(pedido) => pedidos.push(Pedido { equipo: p.equipo, hijo: p.hijo.id, pedido }),
                    None => {
                        let _ = c.canal.escribir(&[FALLO]);
                    }
                },
                Err(Error::DebeEsperar) => break,
                Err(_) => {
                    let _ = puerto.cancelar_espera(p.clave + 1);
                    p.cliente = None;
                    break;
                }
            }
        }
        pedidos
    }

    pub fn responder(&mut self, equipo: u32, hijo: u16, pedido: &PedidoHid, resultado: Result<Vec<u8>, Fallo>) {
        let Some(p) = self.publicados.iter_mut().find(|p| p.equipo == equipo && p.hijo.id == hijo) else { return };
        let Some(c) = &mut p.cliente else { return };
        if *pedido == PedidoHid::Empezar && resultado.is_ok() {
            c.empezado = true;
        }
        let (clase, datos) = match resultado {
            Ok(d) => (RESPUESTA, d),
            Err(f) => (FALLO, f.texto.into_bytes()),
        };
        let mut m = alloc::vec![clase];
        m.extend_from_slice(&datos);
        // Si se fue, el aviso de su cierre lo suelta.
        let _ = c.canal.escribir(&m);
    }

    /// Entrega informes de entrada a quien haya pedido recibirlos.
    pub fn informar(&mut self, equipo: u32, informes: Vec<(u16, Vec<u8>)>) {
        for (hijo, datos) in informes {
            let Some(p) = self.publicados.iter().find(|p| p.equipo == equipo && p.hijo.id == hijo) else { continue };
            let Some(c) = p.cliente.as_ref().filter(|c| c.empezado) else { continue };
            let mut m = alloc::vec![INFORME];
            m.extend_from_slice(&datos);
            let _ = c.canal.escribir(&m);
        }
    }
}
