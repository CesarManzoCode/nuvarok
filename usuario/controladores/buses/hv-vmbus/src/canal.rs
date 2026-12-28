//! Un canal ofrecido: sus dos anillos, sus paquetes y la memoria que se comparte
//! por él. Es lo que recibe el controlador del aparato, sea en este proceso o en
//! otro.

use alloc::boxed::Box;
use alloc::format;
use alloc::vec::Vec;

use biblioteca::Memoria;
use biblioteca::sinc::Mutex;
use controlador::buses::vmbus::{CanalVmbus, PaqueteVmbus, RangoVmbus, TramoMmio};
use controlador::pci::dma::Fijada;
use controlador::pci::{Dma, Tramo, Tramos};
use controlador::{Avisos, Causa, Fallo, espera};
use nv::interfaz::mapeo;

use biblioteca as nv;

use crate::anillo::{Anillo, PAGINA};
use crate::bus::{self, Compartido};

pub const DATOS: u16 = 6;
pub const RANGOS_DE_TRANSFERENCIA: u16 = 7;
pub const CON_PAGINAS: u16 = 9;
pub const COMPLETADO: u16 = 0xB;
const PIDE_RESPUESTA: u16 = 1;
/// El mayor anillo que se abre, de datos.
const MAX_ANILLO: usize = 4 * 1024 * 1024;
/// Cargas aparte sin completar a la vez, y su mayor tamaño.
const MAX_PENDIENTES: usize = 256;
const MAX_CARGA: usize = 128 * 1024;
/// Páginas que se guardan para la próxima carga.
const MAX_LIBRES: usize = 32;

struct Abierto {
    envio: Anillo,
    recepcion: Anillo,
    /// La memoria de los dos anillos.
    memoria: Tramos,
    gpadl: u32,
    relid: u32,
    generacion: u32,
    paquete: Vec<u8>,
    /// Cargas que el anfitrión está leyendo, por transacción.
    cargas: Vec<(u64, Tramos)>,
    libres: Vec<Tramos>,
}

// SEGURIDAD: los anillos apuntan a `memoria`, que va con ellos, y todo acceso
// pasa por el candado del canal.
unsafe impl Send for Abierto {}

pub struct Canal {
    bus: Compartido,
    tipo: [u8; 16],
    instancia: [u8; 16],
    subindice: u16,
    abierto: Mutex<Option<Abierto>>,
    compartidas: Vec<Compartida>,
}

/// Memoria del aparato que el anfitrión tiene a la vista.
struct Compartida {
    gpadl: u32,
    relid: u32,
    generacion: u32,
    memoria: Fijada,
}

/// Las páginas físicas de unos tramos.
fn marcos(tramos: &[Tramo]) -> Vec<u64> {
    tramos.iter().flat_map(|t| (0..(t.largo / PAGINA) as u64).map(move |i| t.bus / PAGINA as u64 + i)).collect()
}

fn relleno(largo: usize) -> &'static [u8] {
    static CEROS: [u8; 8] = [0; 8];
    &CEROS[..largo.next_multiple_of(8) - largo]
}

fn cabecera(tipo: u16, corta: usize, datos: usize, banderas: u16, transaccion: u64) -> Result<[u8; 16], Fallo> {
    let entera = (corta + datos).next_multiple_of(8);
    let en_ochos = u16::try_from(entera / 8).map_err(|_| Fallo::nuevo(Causa::Argumento, "un paquete de VMBus demasiado grande"))?;
    let mut c = [0u8; 16];
    c[0..2].copy_from_slice(&tipo.to_le_bytes());
    c[2..4].copy_from_slice(&((corta / 8) as u16).to_le_bytes());
    c[4..6].copy_from_slice(&en_ochos.to_le_bytes());
    c[6..8].copy_from_slice(&banderas.to_le_bytes());
    c[8..16].copy_from_slice(&transaccion.to_le_bytes());
    Ok(c)
}

impl Canal {
    pub fn nuevo(bus: &Compartido, instancia: [u8; 16], subindice: u16) -> Result<Canal, Fallo> {
        let tipo = bus.tomar().canal(instancia, subindice).map(|c| c.tipo);
        let tipo = tipo.ok_or_else(|| Fallo::ausente("el canal de VMBus"))?;
        Ok(Canal {
            bus: bus.clone(),
            tipo,
            instancia,
            subindice,
            abierto: Mutex::new(None),
            compartidas: Vec::new(),
        })
    }

    /// El número que tiene ahora en el anfitrión y la generación de la conexión.
    fn actual(&self) -> Result<(u32, u32), Fallo> {
        let b = self.bus.tomar();
        let c = b.canal(self.instancia, self.subindice).filter(|c| !c.retirado);
        let c = c.ok_or_else(|| Fallo::ausente("el canal de VMBus (retirado por el anfitrión)"))?;
        if b.version == 0 {
            return Err(Fallo::nuevo(Causa::Ausente, "VMBus no está conectado"));
        }
        Ok((c.relid, b.generacion))
    }

    fn poner(&self, partes: &[&[u8]]) -> Result<(), Fallo> {
        let abierto = self.abierto.tomar();
        let a = abierto.as_ref().ok_or_else(|| Fallo::nuevo(Causa::Argumento, "el canal de VMBus no está abierto"))?;
        if a.envio.escribir(partes)? {
            self.bus.tomar().senalar(self.instancia, self.subindice)?;
        }
        Ok(())
    }

    /// Lo abierto en esa conexión el anfitrión todavía lo conoce.
    fn vigente(&self, generacion: u32) -> bool {
        let b = self.bus.tomar();
        b.generacion == generacion && b.version != 0
    }

    /// Cierra ante el anfitrión y suelta los anillos. Con la conexión perdida no
    /// hay a quién decirlo.
    fn soltar(&mut self) -> Result<(), Fallo> {
        let Some(a) = self.abierto.get_mut().take() else { return Ok(()) };
        if let Some(c) = self.bus.tomar().canal_mut(self.instancia, self.subindice) {
            c.aviso = None;
        }
        if !self.vigente(a.generacion) {
            return Ok(());
        }
        let cerrado = self.bus.tomar().publicar(&bus::mensaje_cerrar(a.relid));
        match cerrado.and_then(|()| bus::soltar_gpadl(&self.bus, a.relid, a.gpadl)) {
            Ok(()) => Ok(()),
            Err(f) => {
                // El anfitrión puede seguir escribiendo: la memoria no se devuelve.
                core::mem::forget(a);
                Err(f.en("cerrar un canal de VMBus"))
            }
        }
    }
}

impl Drop for Canal {
    fn drop(&mut self) {
        if let Err(f) = self.soltar() {
            biblioteca::eprintln!("vmbus: {}", f);
        }
        for c in core::mem::take(&mut self.compartidas) {
            if !self.vigente(c.generacion) {
                continue;
            }
            if let Err(f) = bus::soltar_gpadl(&self.bus, c.relid, c.gpadl) {
                biblioteca::eprintln!("vmbus: {}", f);
                core::mem::forget(c.memoria);
            }
        }
        // Un canal retirado se libera para que el anfitrión reuse su número.
        let b = self.bus.tomar();
        if let Some(c) = b.canal(self.instancia, self.subindice)
            && c.retirado
            && let Err(f) = b.publicar(&bus::mensaje_liberar(c.relid))
        {
            biblioteca::eprintln!("vmbus: {}", f);
        }
    }
}

impl CanalVmbus for Canal {
    fn tipo(&self) -> [u8; 16] {
        self.tipo
    }

    fn instancia(&self) -> [u8; 16] {
        self.instancia
    }

    fn abrir(&mut self, envio: usize, recepcion: usize, datos: &[u8], avisos: &Avisos, aviso: u32) -> Result<(), Fallo> {
        if self.abierto.get_mut().is_some() {
            return Err(Fallo::nuevo(Causa::Argumento, "el canal de VMBus ya está abierto"));
        }
        let medida = |n: usize| n.clamp(PAGINA, MAX_ANILLO).next_multiple_of(PAGINA);
        let (envio, recepcion) = (medida(envio), medida(recepcion));
        let (relid, generacion) = self.actual()?;
        let memoria = self.bus.tomar().dma.tramos(envio + recepcion + 2 * PAGINA)?;
        let paginas = marcos(memoria.tramos());
        // SEGURIDAD: los dos tramos caen dentro de `memoria`, alineados, y viven
        // lo que ella.
        let (de_envio, de_recepcion) = unsafe {
            (Anillo::en(memoria.direccion(), envio), Anillo::en(memoria.direccion() + PAGINA + envio, recepcion))
        };
        de_envio.anunciar();
        let gpadl = bus::crear_gpadl(&self.bus, relid, &paginas)?;
        let copia = avisos.duplicar()?;
        let pedido = {
            let mut b = self.bus.tomar();
            if let Some(c) = b.canal_mut(self.instancia, self.subindice) {
                c.aviso = Some((copia, aviso));
            }
            let vp = b.vp();
            bus::mensaje_abrir(relid, gpadl, vp, (1 + envio / PAGINA) as u32, datos).and_then(|m| b.publicar(&m))
        };
        let abierto = pedido.and_then(|()| bus::esperar(&self.bus, bus::ABIERTO, relid, "la apertura de un canal de VMBus"));
        let fallo = match abierto {
            Ok(r) => match r.get(16..20).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]])) {
                Some(0) => None,
                e => Some(Fallo::nuevo(Causa::Rechazado, format!("Hyper-V no abrió el canal: {:#x?}", e))),
            },
            Err(f) => Some(f),
        };
        if let Some(f) = fallo {
            if bus::soltar_gpadl(&self.bus, relid, gpadl).is_err() {
                core::mem::forget(memoria);
            }
            return Err(f);
        }
        *self.abierto.get_mut() = Some(Abierto {
            envio: de_envio,
            recepcion: de_recepcion,
            memoria,
            gpadl,
            relid,
            generacion,
            paquete: Vec::new(),
            cargas: Vec::new(),
            libres: Vec::new(),
        });
        // Lo que haya llegado antes de anotar el canal.
        avisos.avisar(aviso, [0; 4])
    }

    fn cerrar(&mut self) -> Result<(), Fallo> {
        self.soltar()
    }

    fn enviar(&self, transaccion: u64, datos: &[u8], pide_respuesta: bool) -> Result<(), Fallo> {
        let banderas = if pide_respuesta { PIDE_RESPUESTA } else { 0 };
        let c = cabecera(DATOS, 16, datos.len(), banderas, transaccion)?;
        self.poner(&[&c, datos, relleno(datos.len())])
    }

    fn enviar_con_paginas(&self, transaccion: u64, datos: &[u8], rangos: &[RangoVmbus]) -> Result<(), Fallo> {
        let mut lista = Vec::new();
        lista.extend_from_slice(&0u32.to_le_bytes());
        lista.extend_from_slice(&(rangos.len() as u32).to_le_bytes());
        for r in rangos {
            let cabe = (r.paginas.len() as u64 * PAGINA as u64).saturating_sub(u64::from(r.desplazamiento));
            if r.desplazamiento as usize >= PAGINA || r.largo == 0 || u64::from(r.largo) > cabe {
                return Err(Fallo::nuevo(Causa::Argumento, "un rango de VMBus que no cabe en sus páginas"));
            }
            lista.extend_from_slice(&r.largo.to_le_bytes());
            lista.extend_from_slice(&r.desplazamiento.to_le_bytes());
            for p in &r.paginas {
                lista.extend_from_slice(&p.to_le_bytes());
            }
        }
        let c = cabecera(CON_PAGINAS, 16 + lista.len(), datos.len(), PIDE_RESPUESTA, transaccion)?;
        self.poner(&[&c, &lista, datos, relleno(datos.len())])
    }

    fn enviar_con_datos(&self, transaccion: u64, datos: &[u8], carga: &[u8]) -> Result<(), Fallo> {
        if carga.is_empty() || carga.len() > MAX_CARGA {
            return Err(Fallo::nuevo(Causa::Argumento, format!("una carga de {} bytes en un paquete de VMBus", carga.len())));
        }
        let mut abierto = self.abierto.tomar();
        let a = abierto.as_mut().ok_or_else(|| Fallo::nuevo(Causa::Argumento, "el canal de VMBus no está abierto"))?;
        if a.cargas.len() >= MAX_PENDIENTES || a.cargas.iter().any(|c| c.0 == transaccion) {
            return Err(Fallo::nuevo(Causa::Lleno, "demasiadas cargas de VMBus sin completar"));
        }
        let paginas = match a.libres.iter().position(|t| t.largo() >= carga.len()) {
            Some(i) => a.libres.swap_remove(i),
            None => self.bus.tomar().dma.tramos(carga.len())?,
        };
        paginas.copiar_a(0, carga);
        let mut lista = Vec::new();
        for v in [0u32, 1, carga.len() as u32, 0] {
            lista.extend_from_slice(&v.to_le_bytes());
        }
        for p in marcos(paginas.tramos()).iter().take(carga.len().div_ceil(PAGINA)) {
            lista.extend_from_slice(&p.to_le_bytes());
        }
        let c = cabecera(CON_PAGINAS, 16 + lista.len(), datos.len(), PIDE_RESPUESTA, transaccion)?;
        let senalar = a.envio.escribir(&[&c, &lista, datos, relleno(datos.len())])?;
        a.cargas.push((transaccion, paginas));
        if senalar {
            self.bus.tomar().senalar(self.instancia, self.subindice)?;
        }
        Ok(())
    }

    fn dma(&self) -> Result<Dma, Fallo> {
        Ok(self.bus.tomar().dma.clone())
    }

    fn completar(&self, transaccion: u64, datos: &[u8]) -> Result<(), Fallo> {
        let c = cabecera(COMPLETADO, 16, datos.len(), 0, transaccion)?;
        self.poner(&[&c, datos, relleno(datos.len())])
    }

    fn recibir(&self) -> Result<Option<PaqueteVmbus>, Fallo> {
        let mut abierto = self.abierto.tomar();
        let Some(a) = abierto.as_mut() else { return Ok(None) };
        let Some(senalar) = a.recepcion.leer(&mut a.paquete)? else { return Ok(None) };
        if senalar {
            self.bus.tomar().senalar(self.instancia, self.subindice)?;
        }
        let p = &a.paquete;
        let en = |i: usize| p.get(i..i + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]));
        let (tipo, corta, banderas) = (en(0), usize::from(en(2)) * 8, en(6));
        let transaccion = p.get(8..16).and_then(|b| b.try_into().ok()).map_or(0, u64::from_le_bytes);
        let datos = p.get(corta..).map(Vec::from).unwrap_or_default();
        if tipo == COMPLETADO
            && let Some(i) = a.cargas.iter().position(|c| c.0 == transaccion)
        {
            let (_, paginas) = a.cargas.swap_remove(i);
            if a.libres.len() < MAX_LIBRES {
                a.libres.push(paginas);
            }
        }
        let mut conjunto = 0;
        let mut rangos = Vec::new();
        if tipo == RANGOS_DE_TRANSFERENCIA {
            conjunto = en(16);
            let de32 = |i: usize| p.get(i..i + 4).and_then(|b| b.try_into().ok()).map(u32::from_le_bytes);
            let cuantos = de32(20).unwrap_or(0) as usize;
            for i in 0..cuantos.min(corta.saturating_sub(24) / 8) {
                if let (Some(largo), Some(desde)) = (de32(24 + 8 * i), de32(28 + 8 * i)) {
                    rangos.push((desde, largo));
                }
            }
        }
        Ok(Some(PaqueteVmbus { tipo, transaccion, pide_respuesta: banderas & PIDE_RESPUESTA != 0, datos, conjunto, rangos }))
    }

    fn compartir(&mut self, memoria: &Memoria, largo: usize) -> Result<u32, Fallo> {
        let (relid, generacion) = self.actual()?;
        let fijada = self.bus.tomar().dma.fijar(memoria, 0, largo, mapeo::LEER | mapeo::ESCRIBIR)?;
        let gpadl = bus::crear_gpadl(&self.bus, relid, &marcos(fijada.tramos()))?;
        self.compartidas.push(Compartida { gpadl, relid, generacion, memoria: fijada });
        Ok(gpadl)
    }

    fn dejar_de_compartir(&mut self, gpadl: u32) -> Result<(), Fallo> {
        let i = self.compartidas.iter().position(|c| c.gpadl == gpadl);
        let i = i.ok_or_else(|| Fallo::nuevo(Causa::Argumento, "ese GPADL no es de este canal"))?;
        if let Some(c) = self.compartidas.get(i)
            && self.vigente(c.generacion)
        {
            bus::soltar_gpadl(&self.bus, c.relid, gpadl)?;
        }
        self.compartidas.swap_remove(i);
        Ok(())
    }

    fn retirado(&self) -> bool {
        self.bus.tomar().canal(self.instancia, self.subindice).is_none_or(|c| c.retirado)
    }

    fn pedir_tramo_mmio(&mut self, bytes: usize) -> Result<TramoMmio, Fallo> {
        self.bus.tomar().tramo(self.instancia, bytes)
    }

    fn subcanal(&mut self, indice: u16) -> Result<Box<dyn CanalVmbus>, Fallo> {
        if indice == 0 {
            return Err(Fallo::nuevo(Causa::Argumento, "el subcanal 0 es el canal mismo"));
        }
        // El anfitrión los ofrece cuando el aparato los pide por su protocolo.
        let llego = espera::hasta(5_000_000, || {
            let mut b = self.bus.tomar();
            b.drenar();
            b.canal(self.instancia, indice).is_some_and(|c| !c.retirado)
        });
        if !llego {
            return Err(Fallo::plazo(&format!("el subcanal {} de VMBus", indice)));
        }
        Ok(Box::new(Canal::nuevo(&self.bus, self.instancia, indice)?))
    }
}
