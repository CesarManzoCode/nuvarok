//! Las teclas de los mandos a distancia de los sintonizadores: se publican como un
//! aparato más, que toma `entrada`, y le llegan sus cambios
//! (`controlador::familias::entrada::publicada`).

use alloc::vec::Vec;

use administrador::{AparatoPublicado, Apertura, BusAparato, Cliente as Administrador, Testigo};
use controlador::Identidad;
use controlador::familias::entrada::publicada;
use nv::canal::Buzon;
use nv::interfaz::{modo_espera, senales};
use nv::{Canal, Error, Puerto, eprintln};

use biblioteca as nv;

/// Claves de sus dos canales en el puerto del servicio.
pub const CLAVE_PROVEEDOR: u64 = 3;
pub const CLAVE_CLIENTE: u64 = 4;

const RUTA: &str = "remoto:camara/teclas";

#[derive(Default)]
pub struct Teclas {
    admin: Option<Administrador>,
    publicado: Option<(u32, Canal)>,
    cliente: Option<(Buzon, Testigo)>,
    /// Las que se dijeron apretadas y aún no sueltas.
    apretadas: Vec<(u16, u16)>,
}

impl Teclas {
    pub fn nuevo(admin: Option<Administrador>) -> Teclas {
        Teclas { admin, ..Teclas::default() }
    }

    /// Publica o retira el aparato según haya quien tenga mando.
    pub fn ajustar(&mut self, puerto: &Puerto, hay: bool) {
        if hay && self.publicado.is_none() {
            let Some(admin) = &self.admin else { return };
            let hecho = (|| -> Result<(u32, Canal), Error> {
                let (nuestro, suyo) = Canal::crear()?;
                let identidad = Identidad::otro(publicada::BUS, &[publicada::APARATO]);
                let que = AparatoPublicado::nuevo(BusAparato::Otro(publicada::BUS), identidad, RUTA, "teclas");
                let id = admin.publicar(&que, suyo)?;
                puerto.observar(&nuestro, CLAVE_PROVEEDOR, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL)?;
                Ok((id, nuestro))
            })();
            match hecho {
                Ok(p) => self.publicado = Some(p),
                Err(e) => eprintln!("camara: no se publicó el mando a distancia: {} ({:?})", e.nombre(), e),
            }
        } else if !hay && let Some((id, _)) = self.publicado.take() {
            self.soltar(puerto);
            let _ = puerto.cancelar_espera(CLAVE_PROVEEDOR);
            if let Some(admin) = &self.admin
                && let Err(e) = admin.retirar(id)
                && e != Error::NoEncontrado
            {
                eprintln!("camara: no se retiró el mando a distancia: {} ({:?})", e.nombre(), e);
            }
        }
    }

    /// Suelta lo apretado: el sintonizador que lo decía ya no está.
    pub fn soltar_apretadas(&mut self) {
        for (pagina, uso) in self.apretadas.clone() {
            self.tecla(pagina, uso, false);
        }
    }

    fn soltar(&mut self, puerto: &Puerto) {
        if self.cliente.take().is_some() {
            let _ = puerto.cancelar_espera(CLAVE_CLIENTE);
        }
        self.apretadas.clear();
    }

    /// Alguien pidió el aparato.
    pub fn atender_proveedor(&mut self, puerto: &Puerto) {
        let Some((_, canal)) = &self.publicado else { return };
        match Apertura::leer(canal) {
            Ok(a) => {
                self.soltar(puerto);
                match puerto.observar(&a.canal, CLAVE_CLIENTE, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL) {
                    Ok(()) => self.cliente = Some((Buzon::nuevo(a.canal), a.testigo)),
                    Err(e) => eprintln!("camara: no se atiende al del mando: {} ({:?})", e.nombre(), e),
                }
            }
            Err(Error::DebeEsperar) => {}
            Err(e) => {
                eprintln!("camara: se perdió el aparato del mando: {} ({:?})", e.nombre(), e);
                self.soltar(puerto);
                let _ = puerto.cancelar_espera(CLAVE_PROVEEDOR);
                self.publicado = None;
            }
        }
    }

    /// Quien lo tiene no manda nada: se vacía y se ve si cerró.
    pub fn atender_cliente(&mut self, puerto: &Puerto) {
        let Some((buzon, _)) = &self.cliente else { return };
        loop {
            match buzon.canal.leer() {
                Ok(_) => {}
                Err(Error::DebeEsperar) => return,
                Err(_) => break,
            }
        }
        self.soltar(puerto);
    }

    pub fn tecla(&mut self, pagina: u16, uso: u16, presionada: bool) {
        let tecla = (pagina, uso);
        if presionada == self.apretadas.contains(&tecla) {
            return;
        }
        if presionada {
            self.apretadas.push(tecla);
        } else {
            self.apretadas.retain(|&t| t != tecla);
        }
        if let Some((buzon, _)) = &mut self.cliente
            && let Err(e) = buzon.enviar(&publicada::mensaje(pagina, uso, presionada))
            && e != Error::ParCerrado
        {
            eprintln!("camara: una tecla del mando se perdió: {} ({:?})", e.nombre(), e);
        }
    }

    pub fn vaciar_buzones(&mut self) -> impl Iterator<Item = &mut Buzon> {
        self.cliente.as_mut().map(|(b, _)| b).into_iter()
    }
}
