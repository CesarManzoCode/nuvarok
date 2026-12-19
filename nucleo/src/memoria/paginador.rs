//! Paginadores de modo usuario (I-009 sección 6).
//!
//! Un `Paginador` es el objeto de un proceso que provee el contenido de
//! memorias paginadas (`PaginadorCrearMemoria`). El núcleo le pide páginas
//! con paquetes en un puerto y el paginador las entrega moviéndolas desde una
//! memoria anónima suya (`PaginadorProveer`).
//!
//! # Paquetes (`comun::llamadas::paquete`)
//! - `PAGINADOR_LEER`: faltan páginas (`datos` = memoria, desplazamiento,
//!   largo). Los hilos que fallaron esperan, de forma interrumpible, hasta que
//!   llegan, el paginador falla el rango (`Fallar`) o se cierra. Se piden
//!   hasta 16 páginas juntas (lectura adelantada).
//! - `PAGINADOR_ESCRIBIR`: primera escritura sobre una página limpia. No
//!   detiene a nadie: la página queda sucia.
//! - `PAGINADOR_SUCIAS`: respuesta a `ConsultarSucias`, un paquete por tramo
//!   sucio.
//! - `PAGINADOR_CERRADA`: la memoria ya no tiene manijas, mapeos ni clones.
//!
//! # Páginas sucias
//! Limpia (mapeada sin escritura) → al escribir: sucia (+`PAGINADOR_ESCRIBIR`)
//! → `ConsultarSucias`: en escritura de vuelta (otra vez sin escritura, un
//! paquete por tramo) → `Escrito`: limpia. Si se escribe mientras está en
//! escritura de vuelta, vuelve a sucia y `Escrito` no la limpia. Se detecta
//! la escritura atrapándola (mapeo sin escritura) y no con el bit D de las
//! tablas: así la primera escritura se avisa enseguida y una página nunca
//! queda limpia en el núcleo mientras un mapeo la puede cambiar en silencio.
//!
//! # Cierre
//! Al cerrarse la última manija del paginador, las páginas pedidas fallan
//! con `ParCerrado` y los que esperan se despiertan; no se piden más.

use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use comun::llamadas::{Error, MEMORIA_REDIMENSIONABLE, OperacionPaginador, TipoObjeto, derechos};

use super::objeto::{ObjetoMemoria, preferencia};
use super::{DirFisica, PAGINA};
use crate::objetos::{Objeto, Puerto, Senales};
use crate::sinc::Candado;

/// Páginas que se mueven por tramo en `proveer` (sin cerrojos entre tramos).
const TRAMO_PROVEER: usize = 64;

/// Paginador. Ver la documentación del módulo.
pub struct Paginador {
    id: u64,
    senales: Senales,
    cerrado: AtomicBool,
    /// Memorias que provee (para avisarles el cierre).
    memorias: Candado<Vec<Weak<ObjetoMemoria>>>,
}

impl Paginador {
    pub fn nuevo() -> Arc<Paginador> {
        Arc::new(Paginador {
            id: crate::objetos::nuevo_id(),
            senales: Senales::new(0),
            cerrado: AtomicBool::new(false),
            memorias: Candado::new(Vec::new()),
        })
    }

    /// Indica si ya no tiene manijas: lo pedido falla con `ParCerrado`.
    pub fn esta_cerrado(&self) -> bool {
        self.cerrado.load(Ordering::Acquire)
    }

    /// Memoria paginada nueva de `tamano` bytes cuyas peticiones llegan a
    /// `puerto` con `clave`. `opciones`: `MEMORIA_REDIMENSIONABLE`.
    pub fn crear_memoria(self: &Arc<Self>, puerto: Arc<Puerto>, clave: u64, tamano: u64, opciones: u32) -> Result<Arc<ObjetoMemoria>, Error> {
        if opciones & !MEMORIA_REDIMENSIONABLE != 0 {
            return Err(Error::ArgumentoInvalido);
        }
        if self.esta_cerrado() {
            return Err(Error::EstadoIncorrecto);
        }
        let memoria = ObjetoMemoria::nueva_paginada(
            self.clone(),
            puerto,
            clave,
            tamano,
            opciones & MEMORIA_REDIMENSIONABLE != 0,
        )?;
        let mut lista = self.memorias.lock();
        lista.retain(|m| m.strong_count() > 0);
        lista.try_reserve(1).map_err(|_| Error::SinMemoria)?;
        lista.push(Arc::downgrade(&memoria));
        Ok(memoria)
    }

    /// Comprueba que `memoria` sea una memoria paginada de este paginador.
    fn propia(&self, memoria: &ObjetoMemoria) -> Result<(), Error> {
        match memoria.paginador() {
            Some(p) if core::ptr::eq(Arc::as_ptr(p), self) => Ok(()),
            _ => Err(Error::ArgumentoInvalido),
        }
    }

    /// Rango de páginas de `[desplazamiento, desplazamiento + largo)`,
    /// alineado a página y dentro de `tamano`.
    fn paginas(desplazamiento: u64, largo: u64, tamano: u64) -> Result<(u64, u64), Error> {
        if desplazamiento % PAGINA != 0 || largo % PAGINA != 0 || largo == 0 {
            return Err(Error::ArgumentoInvalido);
        }
        let fin = desplazamiento.checked_add(largo).ok_or(Error::FueraDeRango)?;
        if fin > tamano {
            return Err(Error::FueraDeRango);
        }
        Ok((desplazamiento / PAGINA, fin / PAGINA))
    }

    /// `PaginadorProveer`: mueve `largo` bytes de `fuente` (memoria anónima)
    /// desde `desplazamiento_fuente` a `memoria` en `desplazamiento`. Las
    /// páginas de la fuente quedan en cero; las que ya estaban en `memoria`
    /// no se reemplazan. Despierta a los que esperaban esas páginas.
    pub fn proveer(
        &self,
        memoria: &ObjetoMemoria,
        desplazamiento: u64,
        largo: u64,
        fuente: &ObjetoMemoria,
        desplazamiento_fuente: u64,
    ) -> Result<(), Error> {
        self.propia(memoria)?;
        let (desde, hasta) = Self::paginas(desplazamiento, largo, memoria.tamano())?;
        let (desde_fuente, _) = Self::paginas(desplazamiento_fuente, largo, fuente.tamano())?;
        let (raiz_fuente, base_fuente) = fuente.raiz_y_base();
        if !raiz_fuente.es_anonima() {
            return Err(Error::ArgumentoInvalido);
        }
        let mut marcos = [DirFisica(0); TRAMO_PROVEER];
        let mut pagina = desde;
        while pagina < hasta {
            let n = ((hasta - pagina) as usize).min(TRAMO_PROVEER);
            let origen = base_fuente + desde_fuente + (pagina - desde);
            let sacadas = raiz_fuente.extraer_paginas(origen, &mut marcos[..n])?;
            memoria.recibir_paginas(pagina, &marcos[..sacadas])?;
            if sacadas < n {
                return Err(Error::SinMemoria);
            }
            pagina += n as u64;
            preferencia();
        }
        Ok(())
    }

    /// `PaginadorOperar` sobre `[desplazamiento, desplazamiento + largo)` de `memoria`.
    pub fn operar(
        &self,
        memoria: &ObjetoMemoria,
        operacion: OperacionPaginador,
        desplazamiento: u64,
        largo: u64,
        dato: u64,
    ) -> Result<(), Error> {
        self.propia(memoria)?;
        let (desde, hasta) = Self::paginas(desplazamiento, largo, memoria.tamano())?;
        match operacion {
            OperacionPaginador::Fallar => {
                let codigo = dato as i64;
                let codigo = if codigo > 0 { -codigo } else { codigo };
                let error = Error::desde_codigo(codigo).ok_or(Error::ArgumentoInvalido)?;
                memoria.fallar_paginas(desde, hasta, error);
                Ok(())
            }
            OperacionPaginador::Escrito => {
                memoria.paginas_escritas(desde, hasta);
                Ok(())
            }
            OperacionPaginador::ConsultarSucias => memoria.consultar_sucias(desde, hasta),
            OperacionPaginador::Invalidar => memoria.invalidar_paginas(desde, hasta),
        }
    }
}

impl Objeto for Paginador {
    fn tipo(&self) -> TipoObjeto {
        TipoObjeto::Paginador
    }

    fn id(&self) -> u64 {
        self.id
    }

    fn senales(&self) -> &Senales {
        &self.senales
    }

    fn al_cerrar_ultima_manija(&self) {
        if self.cerrado.swap(true, Ordering::AcqRel) {
            return;
        }
        // Se saca la lista con el candado y se avisa sin él: soltar una
        // memoria puede tomar su cerrojo.
        let memorias = core::mem::take(&mut *self.memorias.lock());
        for m in memorias {
            if let Some(memoria) = m.upgrade() {
                memoria.avanzar_paginador();
            }
        }
    }

    fn derechos_por_defecto(&self) -> u32 {
        derechos::DUPLICAR | derechos::TRANSFERIR | derechos::LEER | derechos::ESCRIBIR | derechos::ESPERAR
    }
}
