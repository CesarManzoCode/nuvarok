//! Un aparato con varias partes que trabajan solas (los canales de un IDE): cada
//! una es un `Servidor` que se presta a su hilo mientras hace una orden, así que
//! una lectora ocupada no detiene a los discos de los otros canales. Dentro de un
//! canal se va de a una, porque los cables son los mismos.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use biblioteca::tiempo::{Duracion, Instante};
use controlador::familias::Comun;
use controlador::familias::almacenamiento::{
    Ahorro, CambioUnidad, ClaseFallo, Contadores, ControladorAlmacenamiento, FalloOrden, IdUnidad, Novedades, Orden, Reanudacion, Terminada, TipoUnidad,
};
use controlador::pci::Dma;
use controlador::{Avisos, Fallo};

use crate::obrero::{Corte, Obrero};
use crate::{Chip, Servidor};

/// Cada cuánto se renueva lo que se muestra de una parte que no descansa.
const ENTRE_VISTAS: Duracion = Duracion::desde_s(1);

enum Tarea {
    Orden(Orden),
    Revisar,
    Buscar,
    Reponer(IdUnidad),
    Ahorrar(IdUnidad, Ahorro),
}

/// Lo que se contesta de una parte mientras está prestada.
struct Vista {
    cuando: Instante,
    ausente: bool,
    descripcion: String,
    diario: Vec<String>,
    unidades: Vec<(IdUnidad, Contadores, Vec<String>)>,
}

struct Parte<C: Chip + 'static> {
    /// `None` mientras lo tiene su hilo.
    casa: Option<Servidor<C>>,
    /// `None` si no se pudo crear el hilo: se trabaja en el que llama.
    obrero: Option<Obrero<Servidor<C>>>,
    corte: Corte,
    cola: VecDeque<Tarea>,
    en_curso: Option<u64>,
    vista: Vista,
    /// Sus unidades y si son discos, para contestar sin tenerla.
    unidades: Vec<(IdUnidad, bool)>,
}

pub struct Reparto<C: Chip + 'static> {
    partes: Vec<Parte<C>>,
    novedades: Novedades,
}

fn vista_de<C: Chip>(s: &Servidor<C>, unidades: &[(IdUnidad, bool)]) -> Vista {
    Vista {
        cuando: Instante::ahora(),
        ausente: s.ausente(),
        descripcion: s.describir(),
        diario: s.diario(),
        unidades: unidades.iter().map(|&(id, _)| (id, s.contadores(id), s.registro(id))).collect(),
    }
}

fn hacer<C: Chip>(s: &mut Servidor<C>, t: Tarea) {
    match t {
        // Las toma todas.
        Tarea::Orden(o) => drop(s.encolar(o)),
        Tarea::Revisar => s.revisar(),
        Tarea::Buscar => drop(s.buscar()),
        Tarea::Reponer(id) => {
            if let Err(f) = s.reiniciar_unidad(id) {
                s.avisar(format!("no se pudo reiniciar la unidad {}: {}", id, f));
            }
        }
        Tarea::Ahorrar(id, cuanto) => {
            if let Err(f) = s.ahorrar(id, cuanto) {
                s.avisar(format!("el ahorro de la unidad {}: {}", id, f));
            }
        }
    }
}

impl<C: Chip + 'static> Reparto<C> {
    /// `crear` arma el servidor de cada chip con la primera de sus unidades y
    /// cuánto avanzan. `aviso`: el número con que un hilo dice que terminó.
    pub fn nuevo(nombre: &str, chips: Vec<C>, avisos: &Avisos, aviso: u32, mut crear: impl FnMut(usize, C, IdUnidad, IdUnidad) -> Servidor<C>) -> Result<Reparto<C>, Fallo> {
        let paso = chips.len().max(1) as IdUnidad;
        let mut r = Reparto { partes: Vec::new(), novedades: Novedades::default() };
        for (i, chip) in chips.into_iter().enumerate() {
            let corte = chip.corte().unwrap_or_default();
            let mut s = crear(i, chip, i as IdUnidad + 1, paso);
            let suyos = avisos.duplicar()?;
            let avisar = move || {
                // Si no llega, se recoge en la próxima revisión.
                let _ = suyos.avisar(aviso, [0; 4]);
            };
            let obrero = Obrero::nuevo(&format!("{} parte {}", nombre, i), Box::new(avisar))
                .inspect_err(|e| s.avisar(format!("sin hilo propio, una orden larga detiene a los demás canales: {} ({:?})", e.nombre(), e)))
                .ok();
            let vista = vista_de(&s, &[]);
            r.partes.push(Parte { casa: Some(s), obrero, corte, cola: VecDeque::new(), en_curso: None, vista, unidades: Vec::new() });
            r.volvio(i);
        }
        Ok(r)
    }

    fn cual(&self, id: IdUnidad) -> Option<usize> {
        let i = (id.checked_sub(1)? as usize) % self.partes.len().max(1);
        self.partes.get(i).filter(|p| p.unidades.iter().any(|u| u.0 == id)).map(|_| i)
    }

    /// Toma lo que trae una parte que está en casa.
    fn volvio(&mut self, i: usize) {
        let Some(p) = self.partes.get_mut(i) else { return };
        p.en_curso = None;
        let Some(s) = &mut p.casa else { return };
        let n = s.novedades();
        for c in &n.cambios {
            match c {
                CambioUnidad::Nueva { id, info } => p.unidades.push((*id, info.tipo == TipoUnidad::Disco)),
                CambioUnidad::Retirada { id, .. } => p.unidades.retain(|u| u.0 != *id),
                CambioUnidad::Cambio { .. } => {}
            }
        }
        if !n.cambios.is_empty() || p.vista.cuando.transcurrido() >= ENTRE_VISTAS {
            p.vista = vista_de(s, &p.unidades);
        }
        self.novedades.terminadas.extend(n.terminadas);
        self.novedades.cambios.extend(n.cambios);
    }

    /// Recoge lo que terminó y manda lo que espera.
    fn seguir(&mut self) {
        for i in 0..self.partes.len() {
            loop {
                let p = &mut self.partes[i];
                if p.casa.is_none() {
                    let Some(s) = p.obrero.as_mut().and_then(|o| o.recoger()) else { break };
                    p.casa = Some(s);
                    self.volvio(i);
                    continue;
                }
                let Some(t) = p.cola.pop_front() else { break };
                let Some(mut s) = p.casa.take() else { break };
                p.corte.limpiar();
                p.en_curso = match &t {
                    Tarea::Orden(o) => Some(o.id),
                    _ => None,
                };
                match &mut p.obrero {
                    Some(o) => {
                        // Está en casa: el hilo no tiene nada.
                        if let Err(s) = o.prestar(s, Box::new(move |s| hacer(s, t))) {
                            p.casa = Some(s);
                        }
                        break;
                    }
                    None => {
                        hacer(&mut s, t);
                        p.casa = Some(s);
                        self.volvio(i);
                    }
                }
            }
        }
    }

    fn poner(&mut self, i: usize, t: Tarea) {
        if let Some(p) = self.partes.get_mut(i) {
            p.cola.push_back(t);
        }
        self.seguir();
    }

    /// Espera a tener todas las partes, sin nada en la cola.
    fn traer_todo(&mut self) {
        loop {
            self.seguir();
            let Some(i) = self.partes.iter().position(|p| p.casa.is_none()) else { return };
            let p = &mut self.partes[i];
            p.casa = p.obrero.as_mut().and_then(|o| o.traer());
            if p.casa.is_none() {
                return;
            }
            self.volvio(i);
        }
    }

    fn vista(&self, id: IdUnidad) -> Option<&(IdUnidad, Contadores, Vec<String>)> {
        self.partes.iter().flat_map(|p| &p.vista.unidades).find(|u| u.0 == id)
    }
}

impl<C: Chip + 'static> Drop for Reparto<C> {
    fn drop(&mut self) {
        // Que ningún hilo siga esperando al aparato: cada uno se une al soltarse.
        for p in &self.partes {
            p.corte.terminar();
        }
    }
}

impl<C: Chip + 'static> Comun for Reparto<C> {
    fn describir(&self) -> String {
        let mut lineas = Vec::new();
        for (i, p) in self.partes.iter().enumerate() {
            let texto = p.casa.as_ref().map_or_else(|| p.vista.descripcion.clone(), |s| s.describir());
            lineas.push(if self.partes.len() > 1 { format!("parte {}: {}", i, texto) } else { texto });
        }
        lineas.join("\n")
    }

    fn diario(&self) -> Vec<String> {
        self.partes.iter().flat_map(|p| p.casa.as_ref().map_or_else(|| p.vista.diario.clone(), |s| s.diario())).collect()
    }

    fn ausente(&self) -> bool {
        self.partes.iter().any(|p| p.casa.as_ref().map_or(p.vista.ausente, |s| s.ausente()))
    }

    fn suspender(&mut self) -> Vec<String> {
        self.traer_todo();
        self.partes.iter_mut().filter_map(|p| p.casa.as_mut()).flat_map(|s| s.suspender()).collect()
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.traer_todo();
        let mut total = Reanudacion { retomado: false, perdidas: 0, notas: Vec::new() };
        for i in 0..self.partes.len() {
            let Some(s) = &mut self.partes[i].casa else { continue };
            let r = s.reanudar()?;
            total.retomado |= r.retomado;
            total.perdidas += r.perdidas;
            total.notas.extend(r.notas);
            self.volvio(i);
        }
        Ok(total)
    }
}

impl<C: Chip + 'static> ControladorAlmacenamiento for Reparto<C> {
    fn dma(&self) -> Option<Dma> {
        None
    }

    fn encolar(&mut self, orden: Orden) -> Result<(), Orden> {
        match self.cual(orden.unidad) {
            Some(i) => self.poner(i, Tarea::Orden(orden)),
            None => {
                let resultado = Err(FalloOrden::nuevo(ClaseFallo::Ausente, "la unidad ya no está"));
                self.novedades.terminadas.push(Terminada { id: orden.id, resultado, datos: orden.datos });
            }
        }
        Ok(())
    }

    fn atender(&mut self, _numero: u32, _paquete: &Paquete) {
        self.seguir();
    }

    fn revisar(&mut self) {
        for p in &mut self.partes {
            if !p.cola.iter().any(|t| matches!(t, Tarea::Revisar)) {
                p.cola.push_back(Tarea::Revisar);
            }
        }
        self.seguir();
    }

    fn espera_ms(&self) -> u32 {
        2000
    }

    fn novedades(&mut self) -> Novedades {
        self.seguir();
        core::mem::take(&mut self.novedades)
    }

    fn atiende_suspendido(&self) -> bool {
        true
    }

    fn cancelar(&mut self, id: u64) -> Result<(), Fallo> {
        for p in &mut self.partes {
            if p.en_curso == Some(id) {
                // Las de los discos ATA terminan pronto solas; esto corta las de paquete.
                p.corte.pedir();
                return Ok(());
            }
            let Some(k) = p.cola.iter().position(|t| matches!(t, Tarea::Orden(o) if o.id == id)) else { continue };
            if let Some(Tarea::Orden(o)) = p.cola.remove(k) {
                let resultado = Err(FalloOrden::nuevo(ClaseFallo::Cancelada, "cancelada antes de salir"));
                self.novedades.terminadas.push(Terminada { id, resultado, datos: o.datos });
            }
            return Ok(());
        }
        Err(Fallo::no_soportado("cancelar una orden que ya no está"))
    }

    /// Corta lo que espera la unidad y la reinicia en su hilo; lo que salga mal
    /// queda en el diario.
    fn reiniciar_unidad(&mut self, id: IdUnidad) -> Result<(), Fallo> {
        let i = self.cual(id).ok_or_else(|| Fallo::ausente("la unidad"))?;
        self.partes[i].corte.pedir();
        self.poner(i, Tarea::Reponer(id));
        Ok(())
    }

    fn ahorrar(&mut self, id: IdUnidad, cuanto: Ahorro) -> Result<(), Fallo> {
        let i = self.cual(id).ok_or_else(|| Fallo::ausente("la unidad"))?;
        if !self.partes[i].unidades.iter().any(|u| *u == (id, true)) && !matches!(cuanto, Ahorro::ComoEstaba | Ahorro::Ninguno) {
            return Err(Fallo::no_soportado("el ahorro de energía en una unidad de paquetes"));
        }
        self.poner(i, Tarea::Ahorrar(id, cuanto));
        Ok(())
    }

    fn buscar(&mut self) -> Result<(), Fallo> {
        for i in 0..self.partes.len() {
            self.poner(i, Tarea::Buscar);
        }
        Ok(())
    }

    fn contadores(&self, id: IdUnidad) -> Contadores {
        match self.partes.iter().filter_map(|p| p.casa.as_ref()).find(|s| s.tiene(id)) {
            Some(s) => s.contadores(id),
            None => self.vista(id).map(|u| u.1.clone()).unwrap_or_default(),
        }
    }

    fn registro(&self, id: IdUnidad) -> Vec<String> {
        match self.partes.iter().filter_map(|p| p.casa.as_ref()).find(|s| s.tiene(id)) {
            Some(s) => s.registro(id),
            None => self.vista(id).map(|u| u.2.clone()).unwrap_or_default(),
        }
    }
}
