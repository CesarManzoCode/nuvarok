//! El grupo y sus volúmenes abiertos, tal como los usa quien llama.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::RefCell;

use comun::bloques::{AparatoBloques, ErrorBloques, comprobar_pedido};

use crate::modelo::{Clase, Logico};
use crate::nucleo::Nucleo;
use crate::{
    ERROR_VOLUMEN, ErrorVolumenes, InfoFisicoGrupo, InfoGrupo, InfoVolumen, OpcionesAbrir,
};

/// Un grupo de volúmenes cuyos aparatos viven `'a`.
pub struct GrupoDe<'a> {
    pub(crate) nucleo: Rc<RefCell<Nucleo<'a>>>,
}

/// Un grupo cuyos aparatos son suyos.
pub type Grupo = GrupoDe<'static>;

/// Un volumen lógico abierto.
pub struct VolumenDe<'a> {
    nucleo: Rc<RefCell<Nucleo<'a>>>,
    id: String,
    bloques: u64,
    tamano_bloque: usize,
    solo_lectura: bool,
    escrito: bool,
    error: Option<ErrorVolumenes>,
}

pub type Volumen = VolumenDe<'static>;

impl<'a> GrupoDe<'a> {
    pub(crate) fn de(n: Nucleo<'a>) -> GrupoDe<'a> {
        GrupoDe { nucleo: Rc::new(RefCell::new(n)) }
    }

    /// Abre el grupo que hay en esos físicos. Repara las copias atrasadas de
    /// los metadatos y termina lo que un corte dejó a medias.
    pub fn abrir(fisicos: Vec<Box<dyn AparatoBloques + 'a>>, opciones: &OpcionesAbrir) -> Result<GrupoDe<'a>, ErrorVolumenes> {
        let grupo = GrupoDe::de(Nucleo::abrir(fisicos, opciones)?);
        if !opciones.solo_lectura {
            grupo.terminar_pendientes()?;
        }
        Ok(grupo)
    }

    pub fn informacion(&self) -> InfoGrupo {
        let n = self.nucleo.borrow();
        let m = &n.modelo;
        let fisicos: Vec<InfoFisicoGrupo> = m
            .fisicos
            .iter()
            .map(|p| InfoFisicoGrupo {
                nombre: p.nombre.clone(),
                uuid: p.id.clone(),
                identidad: n.fisicos.get(&p.id).and_then(|f| f.medio.ap.identidad()),
                presente: n.fisicos.contains_key(&p.id),
                extensiones: p.extensiones,
                libres: m.libres(&p.nombre).iter().map(|r| r.1).sum(),
            })
            .collect();
        InfoGrupo {
            nombre: n.nombre.clone(),
            uuid: m.id.clone(),
            secuencia: m.secuencia,
            bytes_extension: m.extension_bytes(),
            extensiones: fisicos.iter().map(|f| f.extensiones).sum(),
            libres: fisicos.iter().filter(|f| f.presente).map(|f| f.libres).sum(),
            fisicos,
            solo_lectura: n.solo_lectura,
        }
    }

    /// Los volúmenes visibles.
    pub fn volumenes(&self) -> Vec<InfoVolumen> {
        let mut n = self.nucleo.borrow_mut();
        let visibles: Vec<Logico> = n
            .modelo
            .logicos
            .iter()
            .filter(|l| l.visible && !matches!(l.segmentos.first().map(|s| &s.clase), Some(Clase::Instantanea { .. })))
            .cloned()
            .collect();
        let mut v = Vec::new();
        for l in visibles {
            let instantanea = n.modelo.instantanea_de_almacen(&l.nombre).map(|(_, o, b, _)| (o.to_string(), b));
            let mut origen = instantanea.as_ref().map(|i| i.0.clone());
            let tipo = match l.segmentos.first().map(|s| &s.clase) {
                _ if instantanea.is_some() => "instantánea".to_string(),
                Some(Clase::Franjas { areas, .. }) if areas.len() > 1 => "franjas".to_string(),
                Some(Clase::Franjas { .. }) => "lineal".to_string(),
                Some(Clase::Espejo { .. }) => "espejo".to_string(),
                Some(Clase::Deposito { .. }) => "depósito".to_string(),
                Some(Clase::Delgado { .. }) => "delgado".to_string(),
                Some(Clase::Cero) => "zero".to_string(),
                Some(Clase::Error) => "error".to_string(),
                Some(Clase::Raro(t)) => t.clone(),
                Some(Clase::Instantanea { .. }) | None => String::new(),
            };
            if tipo == "delgado" {
                origen = n
                    .raiz
                    .seccion(&n.nombre)
                    .and_then(|g| g.seccion("logical_volumes")?.seccion(&l.nombre)?.seccion("segment1")?.cadena("origin"))
                    .map(ToString::to_string);
            }
            let es_deposito = tipo == "depósito";
            let impedimento = if es_deposito { None } else { n.impedimento(&l.nombre, false) };
            let lleno = match (&instantanea, &impedimento) {
                (Some((_, bloque)), None) => n
                    .cargar_excepciones(&l.nombre, *bloque)
                    .ok()
                    .and_then(|id| n.excepciones.get(&id))
                    .filter(|e| e.valida)
                    .map(|e| e.lleno()),
                _ => None,
            };
            v.push(InfoVolumen {
                bytes: n.bytes_volumen(&l.nombre),
                nombre: l.nombre,
                uuid: l.id,
                tipo,
                origen,
                lleno,
                impedimento,
            });
        }
        v
    }

    pub fn abrir_volumen(&self, nombre: &str, solo_lectura: bool) -> Result<VolumenDe<'a>, ErrorVolumenes> {
        let mut n = self.nucleo.borrow_mut();
        let l = n.modelo.logico(nombre).filter(|l| l.visible).ok_or_else(|| ErrorVolumenes::NoExiste(format!("el volumen {}", nombre)))?;
        let (id, escribible) = (l.id.clone(), l.escribible);
        let solo_lectura = solo_lectura || n.solo_lectura || !escribible;
        if let Some(motivo) = n.impedimento(nombre, !solo_lectura) {
            return Err(ErrorVolumenes::NoSoportado(motivo));
        }
        if let Some((_, _, bloque, uniendo)) = n.modelo.instantanea_de_almacen(nombre) {
            if uniendo {
                return Err(ErrorVolumenes::EnUso(format!("{} se está uniendo a su origen", nombre)));
            }
            let e = n.cargar_excepciones(nombre, bloque)?;
            if !n.excepciones.get(&e).is_some_and(|e| e.valida) {
                return Err(ErrorVolumenes::Invalida(nombre.to_string()));
            }
        }
        let tamano_bloque = n.tamano_bloque;
        let bloques = n.bytes_volumen(nombre) / tamano_bloque as u64;
        *n.abiertos.entry(id.clone()).or_insert(0) += 1;
        drop(n);
        Ok(VolumenDe { nucleo: self.nucleo.clone(), id, bloques, tamano_bloque, solo_lectura, escrito: false, error: None })
    }

    /// Deja todo en el medio y suelta el grupo.
    pub fn cerrar(self) -> Result<(), ErrorVolumenes> {
        let mut n = self.nucleo.borrow_mut();
        if !n.abiertos.is_empty() {
            let v: BTreeMap<&str, u32> = n
                .abiertos
                .iter()
                .map(|(id, c)| (n.modelo.por_id(id).map_or(id.as_str(), |l| l.nombre.as_str()), *c))
                .collect();
            return Err(ErrorVolumenes::EnUso(format!("quedan volúmenes abiertos: {:?}", v)));
        }
        n.sincronizar()
    }
}

impl VolumenDe<'_> {
    /// El último fallo, completo (D-035).
    pub fn ultimo_error(&self) -> Option<&ErrorVolumenes> {
        self.error.as_ref()
    }

    fn fallo(&mut self, e: ErrorVolumenes) -> ErrorBloques {
        let r = match &e {
            ErrorVolumenes::SoloLectura => ErrorBloques::SoloLectura,
            ErrorVolumenes::Aparato { error: ErrorBloques::Aparato(c), .. } => ErrorBloques::Aparato(*c),
            _ => ErrorBloques::Aparato(ERROR_VOLUMEN),
        };
        self.error = Some(e);
        r
    }

    fn hacer(&mut self, paso: impl FnOnce(&mut Nucleo, &str) -> Result<(), ErrorVolumenes>) -> Result<(), ErrorBloques> {
        let r = {
            let mut n = self.nucleo.borrow_mut();
            let nombre = n.modelo.por_id(&self.id).map(|l| l.nombre.clone());
            match nombre {
                Some(nombre) => paso(&mut n, &nombre),
                None => Err(ErrorVolumenes::NoExiste(format!("el volumen {}", self.id))),
            }
        };
        r.map_err(|e| self.fallo(e))
    }
}

impl AparatoBloques for VolumenDe<'_> {
    fn tamano_bloque(&self) -> usize {
        self.tamano_bloque
    }

    fn cantidad_bloques(&self) -> u64 {
        self.bloques
    }

    fn leer(&mut self, bloque: u64, destino: &mut [u8]) -> Result<(), ErrorBloques> {
        comprobar_pedido(self.tamano_bloque, self.bloques, bloque, destino.len())?;
        let pos = bloque * self.tamano_bloque as u64;
        self.hacer(|n, nombre| n.leer_volumen(nombre, pos, destino))
    }

    fn escribir(&mut self, bloque: u64, origen: &[u8]) -> Result<(), ErrorBloques> {
        if self.solo_lectura {
            return Err(ErrorBloques::SoloLectura);
        }
        comprobar_pedido(self.tamano_bloque, self.bloques, bloque, origen.len())?;
        let pos = bloque * self.tamano_bloque as u64;
        self.escrito = true;
        self.hacer(|n, nombre| n.escribir_volumen(nombre, pos, origen))
    }

    fn vaciar(&mut self) -> Result<(), ErrorBloques> {
        self.hacer(|n, _| n.sincronizar())?;
        self.escrito = false;
        Ok(())
    }

    fn solo_lectura(&self) -> bool {
        self.solo_lectura
    }
}

impl Drop for VolumenDe<'_> {
    fn drop(&mut self) {
        // Un fallo aquí no se puede devolver; el diario de los espejos y la
        // versión anterior de la reserva quedan válidos en disco.
        if self.escrito {
            let _ = AparatoBloques::vaciar(self);
        }
        let mut n = self.nucleo.borrow_mut();
        if let Some(c) = n.abiertos.get_mut(&self.id) {
            *c -= 1;
            if *c == 0 {
                n.abiertos.remove(&self.id);
            }
        }
    }
}
