//! Las unidades de paquete (ópticas, cintas) en otro hilo: su puerto se le presta
//! a un `Obrero` con cada trabajo, y los demás puertos siguen en el suyo.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::eprintln;
use controlador::Avisos;
use controlador::familias::almacenamiento::{
    CambioUnidad, ClaseFallo, Contadores, FalloOrden, IdUnidad, InfoUnidad, Novedades, Orden, Terminada, estado,
};
use disco_ata::obrero::{Corte, Obrero};
use scsi::UnidadScsi;

use crate::ahci::{Controlador, PuertoSata};
use crate::unidades::{Unidad, contadores_de, descubrir, hacer_paquete, tramos_de};

/// El aviso con que un hilo dice que terminó.
const AVISO: u32 = 0;

pub enum Tarea {
    Orden(Orden),
    /// Preguntar si cambió el medio.
    Medio,
    Reiniciar,
    /// Reconocer lo que se acaba de enchufar.
    Reconocer,
}

/// Lo que va y vuelve con cada trabajo.
struct Caja {
    p: PuertoSata,
    scsi: Option<UnidadScsi>,
    /// Lo que se sabe de la unidad, si el trabajo lo cambió.
    info: Option<InfoUnidad>,
    terminada: Option<Terminada>,
}

pub struct Paquetes {
    obrero: Obrero<Caja>,
    corte: Corte,
    cola: VecDeque<Tarea>,
    en_curso: Option<u64>,
    /// Lo que se contesta mientras el puerto no está.
    vista: (Contadores, Vec<String>),
}

fn cancelada() -> FalloOrden {
    FalloOrden::nuevo(ClaseFallo::Cancelada, "cancelada antes de salir")
}

impl Paquetes {
    pub fn nuevos(p: &PuertoSata, avisos: &Avisos) -> Option<Paquetes> {
        if p.pmp.is_some() || p.atapi().is_none() {
            return None;
        }
        let obrero = avisos.duplicar().and_then(|suyos| {
            let avisar = move || {
                // Si no llega, se recoge en la próxima revisión.
                let _ = suyos.avisar(AVISO, [0; 4]);
            };
            Obrero::nuevo(&format!("disco puerto {}", p.numero), Box::new(avisar)).map_err(|e| controlador::Fallo::nuevo(controlador::Causa::Sistema(e), "HiloCrear"))
        });
        match obrero {
            Ok(obrero) => Some(Paquetes { obrero, corte: Corte::default(), cola: VecDeque::new(), en_curso: None, vista: Default::default() }),
            Err(f) => {
                eprintln!("{}: sin hilo propio, sus órdenes detienen a los demás puertos: {}", p.nombre(), f);
                None
            }
        }
    }

    pub fn libre(&self) -> bool {
        self.cola.is_empty() && !self.obrero.prestado()
    }

    pub fn vista(&self) -> &(Contadores, Vec<String>) {
        &self.vista
    }

    pub fn poner(&mut self, t: Tarea) {
        self.cola.push_back(t);
    }

    /// Que deje lo que está esperando.
    pub fn cortar(&self) {
        self.corte.pedir();
    }

    /// Para soltar el controlador: que ningún hilo espere al aparato.
    pub fn terminar(&self) {
        self.corte.terminar();
    }

    /// Cancela una orden de esta unidad. `false` si no es suya.
    pub fn cancelar(&mut self, id: u64, novedades: &mut Novedades) -> bool {
        if self.en_curso == Some(id) {
            self.corte.pedir();
            return true;
        }
        let Some(k) = self.cola.iter().position(|t| matches!(t, Tarea::Orden(o) if o.id == id)) else { return false };
        if let Some(Tarea::Orden(o)) = self.cola.remove(k) {
            novedades.terminadas.push(Terminada { id, resultado: Err(cancelada()), datos: o.datos });
        }
        true
    }

    /// La unidad se fue: lo que esperaba ya no se hace.
    pub fn vaciar(&mut self, motivo: &str, novedades: &mut Novedades) {
        for t in self.cola.drain(..) {
            if let Tarea::Orden(o) = t {
                novedades.terminadas.push(Terminada { id: o.id, resultado: Err(FalloOrden::nuevo(ClaseFallo::Ausente, motivo)), datos: o.datos });
            }
        }
    }
}

/// Lo que corre en el otro hilo.
fn hacer(c: &mut Caja, t: Tarea, base: InfoUnidad) {
    match t {
        Tarea::Orden(o) => {
            let resultado = match (&c.scsi, tramos_de(&o.datos)) {
                (Some(s), Ok(tramos)) => hacer_paquete(&mut c.p, s, &o, &tramos),
                (None, _) => Err(FalloOrden::nuevo(ClaseFallo::NoLista, "la unidad no se terminó de reconocer")),
                (_, Err(f)) => Err(f),
            };
            c.terminada = Some(Terminada { id: o.id, resultado, datos: o.datos });
        }
        Tarea::Medio => {
            let Some(s) = &mut c.scsi else { return };
            if c.p.caido {
                return;
            }
            match s.medio_cambio(&mut c.p) {
                Ok(true) => {}
                Ok(false) => return,
                Err(f) => return c.p.anotar_externo(format!("preguntando por el medio: {}", f)),
            }
            match s.revisar_medio(&mut c.p) {
                Ok(true) => c.info = Some(s.info.clone()),
                Ok(false) => {}
                Err(f) => c.p.anotar_externo(format!("no se pudo reconocer el medio: {}", f)),
            }
        }
        // Lo que salga mal ya lo muestra y lo anota.
        Tarea::Reiniciar => drop(c.p.reiniciar()),
        Tarea::Reconocer => {
            let (info, scsi) = descubrir(&mut c.p, base);
            (c.info, c.scsi) = (Some(info), scsi);
        }
    }
}

/// Recoge lo que terminó y manda lo que espera. Devuelve las unidades que
/// volvieron.
pub fn seguir(controlador: &mut Controlador, unidades: &mut [Unidad], novedades: &mut Novedades) -> Vec<IdUnidad> {
    let mut volvieron = Vec::new();
    for u in unidades {
        loop {
            let Some(q) = &mut u.paquetes else { break };
            if q.obrero.prestado() {
                let Some(caja) = q.obrero.recoger() else { break };
                volver(controlador, u, caja, novedades);
                volvieron.push(u.id);
                continue;
            }
            if !prestar(controlador, u, novedades) {
                break;
            }
        }
    }
    volvieron
}

/// Espera a que vuelvan todos los puertos, sin mandar nada más.
pub fn traer(controlador: &mut Controlador, unidades: &mut [Unidad], novedades: &mut Novedades) {
    for u in unidades {
        if let Some(caja) = u.paquetes.as_mut().and_then(|q| q.obrero.traer()) {
            volver(controlador, u, caja, novedades);
        }
    }
}

/// Manda la próxima tarea de una unidad. `false` si no hay o no se pudo.
fn prestar(controlador: &mut Controlador, u: &mut Unidad, novedades: &mut Novedades) -> bool {
    let Some(q) = &mut u.paquetes else { return false };
    if q.cola.is_empty() {
        return false;
    }
    let Some(p) = controlador.ceder(u.id, &q.corte) else {
        q.vaciar("la unidad ya no está", novedades);
        return false;
    };
    let Some(t) = q.cola.pop_front() else {
        controlador.recobrar(p);
        return false;
    };
    q.corte.limpiar();
    q.vista = (contadores_de(&p), p.registro.clone());
    q.en_curso = match &t {
        Tarea::Orden(o) => Some(o.id),
        _ => None,
    };
    let base = u.info.clone();
    let caja = Caja { p, scsi: u.scsi.take(), info: None, terminada: None };
    if let Err(caja) = q.obrero.prestar(caja, Box::new(move |c| hacer(c, t, base))) {
        controlador.recobrar(caja.p);
        u.scsi = caja.scsi;
        return false;
    }
    true
}

fn volver(controlador: &mut Controlador, u: &mut Unidad, caja: Caja, novedades: &mut Novedades) {
    let caida = if caja.p.caido { estado::CAIDA } else { 0 };
    controlador.recobrar(caja.p);
    u.scsi = caja.scsi;
    if let Some(q) = &mut u.paquetes {
        q.en_curso = None;
    }
    novedades.terminadas.extend(caja.terminada);
    let Some(mut info) = caja.info else { return };
    info.estado |= caida;
    u.info = info;
    let info = Box::new(u.info.clone());
    novedades.cambios.push(if u.anunciada { CambioUnidad::Cambio { id: u.id, info } } else { CambioUnidad::Nueva { id: u.id, info } });
    u.anunciada = true;
}
