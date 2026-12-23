//! Tabla de descriptores de un proceso (compartida con `CLONE_FILES`).

use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::sinc::Mutex;

use crate::archivo::Abierto;
use crate::errno::{Errno, Res};
use crate::hilo::Hilo;

#[derive(Clone)]
pub struct Descriptor {
    pub abierto: Arc<Abierto>,
    pub cerrar_al_ejecutar: bool,
}

pub struct Tabla {
    lista: Mutex<Vec<Option<Descriptor>>>,
}

impl Tabla {
    pub fn nueva() -> Arc<Tabla> {
        Arc::new(Tabla { lista: Mutex::new(Vec::new()) })
    }

    /// Copia para `fork`: los mismos abiertos con otra tabla.
    pub fn copiar(&self) -> Arc<Tabla> {
        Arc::new(Tabla { lista: Mutex::new(self.lista.tomar().clone()) })
    }

    pub fn obtener(&self, fd: i32) -> Res<Arc<Abierto>> {
        self.descriptor(fd).map(|d| d.abierto)
    }

    pub fn descriptor(&self, fd: i32) -> Res<Descriptor> {
        let i = usize::try_from(fd).map_err(|_| Errno::EBADF)?;
        self.lista.tomar().get(i).and_then(Clone::clone).ok_or(Errno::EBADF)
    }

    /// El primer número libre desde `desde`, sin llegar a `limite`
    /// (`RLIMIT_NOFILE`, `h.proceso.limites`).
    pub fn poner(&self, abierto: Arc<Abierto>, cerrar_al_ejecutar: bool, desde: i32, limite: u64) -> Res<i32> {
        let desde = usize::try_from(desde).map_err(|_| Errno::EINVAL)?;
        let mut lista = self.lista.tomar();
        let i = (desde..lista.len()).find(|i| lista[*i].is_none()).unwrap_or(lista.len().max(desde));
        if i as u64 >= limite {
            return Err(Errno::EMFILE);
        }
        if i >= lista.len() {
            let faltan = i + 1 - lista.len();
            lista.try_reserve(faltan).map_err(|_| Errno::ENOMEM)?;
            lista.resize(i + 1, None);
        }
        lista[i] = Some(Descriptor { abierto, cerrar_al_ejecutar });
        Ok(i as i32)
    }

    /// `dup2`/`dup3`: en ese número exacto; lo que hubiera se cierra.
    pub fn poner_en(&self, h: &Hilo, fd: i32, abierto: Arc<Abierto>, cerrar_al_ejecutar: bool, limite: u64) -> Res<()> {
        let i = usize::try_from(fd).map_err(|_| Errno::EBADF)?;
        if i as u64 >= limite {
            return Err(Errno::EBADF);
        }
        let viejo = {
            let mut lista = self.lista.tomar();
            if i >= lista.len() {
                let faltan = i + 1 - lista.len();
                lista.try_reserve(faltan).map_err(|_| Errno::ENOMEM)?;
                lista.resize(i + 1, None);
            }
            lista[i].replace(Descriptor { abierto, cerrar_al_ejecutar })
        };
        soltar(h, viejo);
        Ok(())
    }

    pub fn cerrar(&self, h: &Hilo, fd: i32) -> Res<()> {
        let i = usize::try_from(fd).map_err(|_| Errno::EBADF)?;
        let viejo = self.lista.tomar().get_mut(i).and_then(Option::take).ok_or(Errno::EBADF)?;
        soltar(h, Some(viejo));
        Ok(())
    }

    pub fn fijar_cerrar_al_ejecutar(&self, fd: i32, valor: bool) -> Res<()> {
        let i = usize::try_from(fd).map_err(|_| Errno::EBADF)?;
        match self.lista.tomar().get_mut(i) {
            Some(Some(d)) => {
                d.cerrar_al_ejecutar = valor;
                Ok(())
            }
            _ => Err(Errno::EBADF),
        }
    }

    /// Cierra lo marcado, al hacer `exec`.
    pub fn al_ejecutar(&self, h: &Hilo) {
        self.cerrar_si(h, |_, d| d.cerrar_al_ejecutar);
    }

    pub fn cerrar_todo(&self, h: &Hilo) {
        self.cerrar_si(h, |_, _| true);
    }

    /// Cierra los que diga `cual` (también `close_range`).
    pub fn cerrar_si(&self, h: &Hilo, cual: impl Fn(i32, &Descriptor) -> bool) {
        let mut viejos = Vec::new();
        for (i, d) in self.lista.tomar().iter_mut().enumerate() {
            if d.as_ref().is_some_and(|d| cual(i as i32, d)) {
                viejos.push(d.take());
            }
        }
        for v in viejos {
            soltar(h, v);
        }
    }

    /// Números ocupados y lo que nombran, para `/proc/self/fd`.
    pub fn todos(&self) -> Vec<(i32, Descriptor)> {
        self.lista.tomar().iter().enumerate().filter_map(|(i, d)| d.clone().map(|d| (i as i32, d))).collect()
    }
}

/// Suelta un descriptor fuera del candado de la tabla.
fn soltar(h: &Hilo, d: Option<Descriptor>) {
    if let Some(d) = d {
        crate::archivos::candados::al_cerrar(h, &d.abierto);
        d.abierto.archivo.descriptor_cerrado(h);
    }
}
