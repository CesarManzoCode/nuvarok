//! virtio-balloon: el anfitrión pide páginas (el invitado las infla y las
//! deja de usar), las devuelve, recibe las estadísticas de memoria del
//! invitado, los avisos de páginas libres (`REPORTING`) y la lista de libres
//! cuando la pide (`FREE_PAGE_HINT`).
//!
//! Las colas que no se negocian no existen: los números de las siguientes se
//! corren.

use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

use super::cola::Cadena;
use super::transporte::{Colas, Modelo, Transporte};
use super::Falla;

pub mod caracteristica {
    pub const AVISAR_ANTES: u64 = 1 << 0;
    pub const ESTADISTICAS: u64 = 1 << 1;
    pub const DESINFLAR_SIN_MEMORIA: u64 = 1 << 2;
    pub const PISTA_DE_LIBRES: u64 = 1 << 3;
    pub const ENVENENADO: u64 = 1 << 4;
    pub const INFORME_DE_LIBRES: u64 = 1 << 5;
}

/// Identificadores de orden de la pista de páginas libres.
pub const ORDEN_PARAR: u32 = 0;
pub const ORDEN_TERMINADO: u32 = 1;

/// Lo que el monitor puede hacer con la memoria que el invitado suelta.
pub trait AvisoMemoria: Send + Sync {
    /// El invitado dejó de usar el rango.
    fn inflada(&self, _direccion: u64, _largo: u64) {}
    /// El invitado vuelve a usar el rango.
    fn desinflada(&self, _direccion: u64, _largo: u64) {}
    /// El rango está libre ahora (informe o pista).
    fn libre(&self, _direccion: u64, _largo: u64) {}
}

#[derive(Clone, Copy)]
enum Papel {
    Inflar,
    Desinflar,
    Estadisticas,
    Pista,
    Informe,
}

#[derive(Default)]
pub struct Globo {
    aviso: Option<Arc<dyn AvisoMemoria>>,
    pedidas: u32,
    ocupadas: u32,
    envenenado: u32,
    orden: u32,
    ultima_orden: u32,
    recibiendo_pista: bool,
    /// Pares (etiqueta, valor) de la última entrega.
    estadisticas: Vec<(u16, u64)>,
    entregas: u64,
    /// El búfer de estadísticas que se devuelve para pedir otras.
    retenido: Option<Cadena>,
    /// Bytes informados libres desde el último reinicio.
    libres: u64,
    cola_estadisticas: Option<u16>,
}

impl Globo {
    pub fn nuevo(aviso: Option<Arc<dyn AvisoMemoria>>) -> Globo {
        Globo { aviso, orden: ORDEN_PARAR, ultima_orden: ORDEN_TERMINADO, ..Globo::default() }
    }

    /// Páginas de 4 KiB que el anfitrión pide.
    pub fn pedidas(&self) -> u32 {
        self.pedidas
    }

    /// Páginas que el invitado dice tener en el globo.
    pub fn ocupadas(&self) -> u32 {
        self.ocupadas
    }

    pub fn estadisticas(&self) -> (u64, &[(u16, u64)]) {
        (self.entregas, &self.estadisticas)
    }

    /// Bytes que el invitado informó libres.
    pub fn libres(&self) -> u64 {
        self.libres
    }

    /// Si todavía se está recibiendo la lista de libres pedida.
    pub fn pista_en_curso(&self) -> bool {
        self.orden > ORDEN_TERMINADO
    }

    fn papel(cola: u16, caracteristicas: u64) -> Option<Papel> {
        use caracteristica::*;
        let opcionales = [(ESTADISTICAS, Papel::Estadisticas), (PISTA_DE_LIBRES, Papel::Pista), (INFORME_DE_LIBRES, Papel::Informe)];
        [Papel::Inflar, Papel::Desinflar]
            .into_iter()
            .chain(opcionales.into_iter().filter(|(c, _)| caracteristicas & c != 0).map(|(_, p)| p))
            .nth(usize::from(cola))
    }

    /// Inflar y desinflar: el búfer es una lista de números de página de 4 KiB.
    fn paginas(&mut self, cola: u16, colas: &mut Colas<'_>, inflar: bool) -> Result<(), Falla> {
        colas.vaciar_cola(cola, |m, c| {
            let largo = c.largo_lectura();
            if largo % 4 != 0 || largo > 1 << 20 {
                return Err(Falla::nueva(alloc::format!("una lista de páginas de {} bytes", largo)));
            }
            let mut lista = vec![0u8; largo as usize];
            c.leer_exacto(m, 0, &mut lista)?;
            // Las páginas seguidas se avisan juntas.
            let mut tramo: Option<(u64, u64)> = None;
            let avisar = |(base, n): (u64, u64)| {
                if let Some(a) = &self.aviso {
                    if inflar {
                        a.inflada(base << 12, n << 12);
                    } else {
                        a.desinflada(base << 12, n << 12);
                    }
                }
            };
            for p in lista.chunks_exact(4) {
                let pfn = u64::from(u32::from_le_bytes([p[0], p[1], p[2], p[3]]));
                // Se comprueba que la página exista antes de entregarla.
                let mut byte = [0u8; 1];
                m.leer(pfn << 12, &mut byte)?;
                tramo = match tramo {
                    Some((base, n)) if base + n == pfn => Some((base, n + 1)),
                    otro => {
                        if let Some(t) = otro {
                            avisar(t);
                        }
                        Some((pfn, 1))
                    }
                };
            }
            if let Some(t) = tramo {
                avisar(t);
            }
            Ok(0)
        })
    }

    fn recibir_estadisticas(&mut self, cola: u16, colas: &mut Colas<'_>) -> Result<(), Falla> {
        self.cola_estadisticas = Some(cola);
        let memoria = colas.memoria;
        let Some(c) = colas.cola(cola) else { return Ok(()) };
        loop {
            let Some(cadena) = c.sacar(memoria)? else {
                // Que avise cuando ponga el siguiente.
                c.silenciar(memoria, false)?;
                if c.hay_pendientes(memoria)? {
                    continue;
                }
                return Ok(());
            };
            let mut datos = vec![0u8; (cadena.largo_lectura() as usize).min(64 * 10)];
            cadena.leer_exacto(memoria, 0, &mut datos)?;
            self.estadisticas = datos
                .chunks_exact(10)
                .map(|e| {
                    let mut v = [0u8; 8];
                    v.copy_from_slice(&e[2..10]);
                    (u16::from_le_bytes([e[0], e[1]]), u64::from_le_bytes(v))
                })
                .collect();
            self.entregas += 1;
            // El conductor tiene un solo búfer; uno de más se le devuelve.
            if let Some(anterior) = self.retenido.replace(cadena) {
                c.completar(memoria, anterior, 0)?;
            }
        }
    }

    /// El invitado marca el comienzo de su lista con el identificador pedido,
    /// manda búferes que son las páginas libres y marca el final.
    fn pista(&mut self, cola: u16, colas: &mut Colas<'_>) -> Result<(), Falla> {
        let mut termino = false;
        colas.vaciar_cola(cola, |m, c| {
            if c.largo_lectura() >= 4 {
                let mut b = [0u8; 4];
                c.leer_exacto(m, 0, &mut b)?;
                let id = u32::from_le_bytes(b);
                if id == self.orden && id > ORDEN_TERMINADO {
                    self.recibiendo_pista = true;
                } else if self.recibiendo_pista && id == ORDEN_PARAR {
                    self.recibiendo_pista = false;
                    termino = true;
                }
            }
            if self.recibiendo_pista {
                for t in &c.escritura {
                    self.libres += u64::from(t.largo);
                    if let Some(a) = &self.aviso {
                        a.libre(t.direccion, u64::from(t.largo));
                    }
                }
            }
            Ok(0)
        })?;
        if termino {
            // Con «terminado» el invitado recupera las páginas que señaló.
            self.orden = ORDEN_TERMINADO;
            colas.avisar_configuracion();
        }
        Ok(())
    }

    fn informe(&mut self, cola: u16, colas: &mut Colas<'_>) -> Result<(), Falla> {
        colas.vaciar_cola(cola, |_, c| {
            for t in &c.escritura {
                self.libres += u64::from(t.largo);
                if let Some(a) = &self.aviso {
                    a.libre(t.direccion, u64::from(t.largo));
                }
            }
            Ok(0)
        })
    }
}

impl Transporte<Globo> {
    /// Pide que el invitado tenga `paginas` de 4 KiB en el globo.
    pub fn pedir(&self, paginas: u32) {
        self.intervenir(|g, colas| {
            g.pedidas = paginas;
            colas.avisar_configuracion();
            Ok(())
        });
    }

    /// Pide estadísticas nuevas; `false` si el invitado no tiene búfer puesto.
    pub fn pedir_estadisticas(&self) -> bool {
        self.intervenir(|g, colas| {
            let memoria = colas.memoria;
            let Some(n) = g.cola_estadisticas else { return Ok(false) };
            let Some(cola) = colas.cola(n) else { return Ok(false) };
            let Some(cadena) = g.retenido.take() else { return Ok(false) };
            cola.completar(memoria, cadena, 0)?;
            Ok(true)
        })
        .unwrap_or(false)
    }

    /// Pide la lista de páginas libres.
    pub fn pedir_libres(&self) {
        self.intervenir(|g, colas| {
            g.ultima_orden = g.ultima_orden.wrapping_add(1).max(ORDEN_TERMINADO + 1);
            g.orden = g.ultima_orden;
            g.recibiendo_pista = false;
            colas.avisar_configuracion();
            Ok(())
        });
    }
}

impl Modelo for Globo {
    fn tipo(&self) -> u16 {
        5
    }

    fn nombre(&self) -> &'static str {
        "virtio-balloon"
    }

    fn clase(&self) -> u32 {
        0x00_FF_00
    }

    fn caracteristicas(&self) -> u64 {
        use caracteristica::*;
        AVISAR_ANTES | ESTADISTICAS | DESINFLAR_SIN_MEMORIA | PISTA_DE_LIBRES | ENVENENADO | INFORME_DE_LIBRES
    }

    fn numero_colas(&self) -> u16 {
        5
    }

    fn configuracion(&self) -> Vec<u8> {
        let mut c = Vec::with_capacity(16);
        for v in [self.pedidas, self.ocupadas, self.orden, self.envenenado] {
            c.extend_from_slice(&v.to_le_bytes());
        }
        c
    }

    fn escribir_configuracion(&mut self, desde: usize, datos: &[u8]) {
        let Ok(b) = <[u8; 4]>::try_from(datos) else { return };
        match desde {
            4 => self.ocupadas = u32::from_le_bytes(b),
            12 => self.envenenado = u32::from_le_bytes(b),
            _ => {}
        }
    }

    fn reiniciar(&mut self) {
        self.ocupadas = 0;
        self.envenenado = 0;
        self.orden = ORDEN_PARAR;
        self.recibiendo_pista = false;
        self.estadisticas.clear();
        self.entregas = 0;
        self.retenido = None;
        self.libres = 0;
        self.cola_estadisticas = None;
    }

    fn cola_reiniciada(&mut self, cola: u16) {
        if self.cola_estadisticas == Some(cola) {
            self.retenido = None;
            self.cola_estadisticas = None;
        }
    }

    fn atender(&mut self, cola: u16, colas: &mut Colas<'_>) -> Result<(), Falla> {
        match Self::papel(cola, colas.caracteristicas) {
            Some(Papel::Inflar) => self.paginas(cola, colas, true),
            Some(Papel::Desinflar) => self.paginas(cola, colas, false),
            Some(Papel::Estadisticas) => self.recibir_estadisticas(cola, colas),
            Some(Papel::Pista) => self.pista(cola, colas),
            Some(Papel::Informe) => self.informe(cola, colas),
            None => Ok(()),
        }
    }
}
