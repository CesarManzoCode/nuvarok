//! Un canal del VMBus que ofrece otro servicio.
//!
//! Lo recibido se trae de a varios paquetes por llamada; la memoria que se
//! comparte con el anfitrión es la del propio módulo.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::canal::Adjunto;
use biblioteca::interfaz::TipoObjeto;
use biblioteca::sinc::Mutex;
use biblioteca::{Canal, DominioDma, Memoria};

use biblioteca as nv;

use super::{
    Compuerta, Enlace, Escritor, Lector, Llegada, PLAZO_CORTO_MS, PRESENTAR, PRIMERA_ORDEN, Prestado, Salida, Servidor,
    ceros, orden_desconocida, servir,
};
use crate::avisos::Avisos;
use crate::buses::vmbus::{CanalVmbus, PaqueteVmbus, RangoVmbus, TramoMmio};
use crate::fallo::{Causa, Con, Fallo};
use crate::pci::Dma;

const ABRIR: u32 = PRIMERA_ORDEN;
const CERRAR: u32 = PRIMERA_ORDEN + 1;
const ENVIAR: u32 = PRIMERA_ORDEN + 2;
const ENVIAR_PAGINAS: u32 = PRIMERA_ORDEN + 3;
const COMPLETAR: u32 = PRIMERA_ORDEN + 4;
const RECIBIR: u32 = PRIMERA_ORDEN + 5;
const RECIBIR_GRANDE: u32 = PRIMERA_ORDEN + 6;
const COMPARTIR: u32 = PRIMERA_ORDEN + 7;
const DEJAR: u32 = PRIMERA_ORDEN + 8;
const RETIRADO: u32 = PRIMERA_ORDEN + 9;
const TRAMO_MMIO: u32 = PRIMERA_ORDEN + 10;
const SUBCANAL: u32 = PRIMERA_ORDEN + 11;
const ENVIAR_CARGA: u32 = PRIMERA_ORDEN + 12;
const DOMINIO: u32 = PRIMERA_ORDEN + 13;
/// La pila del hilo que atiende un subcanal.
const PILA: usize = 128 * 1024;

const PLAZO_LARGO_MS: u32 = 10_000;
/// Bytes de paquetes por respuesta; los que pasan de esto van por la zona.
const POR_RESPUESTA: usize = 12 * 1024;
/// Paquetes por respuesta como mucho.
const MAX_PAQUETES: u32 = 64;
/// En el lugar de la cantidad: el próximo no cabe, y sigue lo que mide.
const NO_CABE: u32 = u32::MAX;
/// Rangos y páginas de un envío como mucho.
const MAX_RANGOS: usize = 256;
const MAX_PAGINAS: usize = 4096;

fn poner_paquete(e: &mut Escritor, p: &PaqueteVmbus) {
    e.u16(p.tipo).u64(p.transaccion).logico(p.pide_respuesta).u16(p.conjunto).bytes(&p.datos).u32(p.rangos.len() as u32);
    for (d, largo) in &p.rangos {
        e.u32(*d).u32(*largo);
    }
}

fn leer_paquete(l: &mut Lector<'_>) -> Result<PaqueteVmbus, Fallo> {
    let (tipo, transaccion, pide_respuesta, conjunto) = (l.u16()?, l.u64()?, l.logico()?, l.u16()?);
    let datos = l.bytes()?.to_vec();
    let mut rangos = Vec::new();
    for _ in 0..l.u32()? {
        rangos.push((l.u32()?, l.u32()?));
    }
    Ok(PaqueteVmbus { tipo, transaccion, pide_respuesta, datos, conjunto, rangos })
}

/// El canal, del lado de su controlador.
pub struct Cliente {
    enlace: Enlace,
    tipo: [u8; 16],
    instancia: [u8; 16],
    /// Lo que ya se trajo.
    llegados: Mutex<VecDeque<PaqueteVmbus>>,
}

impl Cliente {
    pub fn nuevo(canal: Canal) -> Result<Cliente, Fallo> {
        let enlace = Enlace::nuevo(canal);
        let r = enlace.pedir(PRESENTAR, &Escritor::nuevo(), PLAZO_CORTO_MS)?;
        let mut l = r.lector();
        let (tipo, instancia) = (l.guid()?, l.guid()?);
        Ok(Cliente { enlace, tipo, instancia, llegados: Mutex::new(VecDeque::new()) })
    }
}

impl CanalVmbus for Cliente {
    fn tipo(&self) -> [u8; 16] {
        self.tipo
    }

    fn instancia(&self) -> [u8; 16] {
        self.instancia
    }

    fn abrir(&mut self, envio: usize, recepcion: usize, datos: &[u8], avisos: &Avisos, aviso: u32) -> Result<(), Fallo> {
        self.llegados.get_mut().clear();
        let mut p = Escritor::nuevo();
        p.u64(envio as u64).u64(recepcion as u64).bytes(datos);
        self.enlace.con_aviso(ABRIR, &mut p, avisos, aviso)
    }

    fn cerrar(&mut self) -> Result<(), Fallo> {
        self.llegados.get_mut().clear();
        self.enlace.pedir(CERRAR, &Escritor::nuevo(), PLAZO_LARGO_MS).map(drop)
    }

    fn enviar(&self, transaccion: u64, datos: &[u8], pide_respuesta: bool) -> Result<(), Fallo> {
        let mut p = Escritor::nuevo();
        p.u64(transaccion).logico(pide_respuesta);
        self.enlace.escribir(ENVIAR, &mut p, datos, PLAZO_CORTO_MS).map(drop)
    }

    fn enviar_con_paginas(&self, transaccion: u64, datos: &[u8], rangos: &[RangoVmbus]) -> Result<(), Fallo> {
        let mut p = Escritor::nuevo();
        p.u64(transaccion).u32(rangos.len() as u32);
        for r in rangos {
            p.u32(r.desplazamiento).u32(r.largo).u32(r.paginas.len() as u32);
            for pagina in &r.paginas {
                p.u64(*pagina);
            }
        }
        self.enlace.escribir(ENVIAR_PAGINAS, &mut p, datos, PLAZO_CORTO_MS).map(drop)
    }

    fn enviar_con_datos(&self, transaccion: u64, datos: &[u8], carga: &[u8]) -> Result<(), Fallo> {
        let mut p = Escritor::nuevo();
        p.u64(transaccion).bytes(datos);
        self.enlace.escribir(ENVIAR_CARGA, &mut p, carga, PLAZO_CORTO_MS).map(drop)
    }

    fn dma(&self) -> Result<Dma, Fallo> {
        let mut r = self.enlace.pedir(DOMINIO, &Escritor::nuevo(), PLAZO_CORTO_MS)?;
        let dominio = core::mem::take(&mut r.manijas).into_iter().find(|m| m.tipo == Some(TipoObjeto::DominioDma));
        let dominio = dominio.ok_or_else(|| Fallo::protocolo("el VMBus no dio su dominio de DMA"))?;
        Ok(Dma::de(DominioDma::desde_manija(dominio.manija), 64))
    }

    fn completar(&self, transaccion: u64, datos: &[u8]) -> Result<(), Fallo> {
        let mut p = Escritor::nuevo();
        p.u64(transaccion);
        self.enlace.escribir(COMPLETAR, &mut p, datos, PLAZO_CORTO_MS).map(drop)
    }

    fn recibir(&self) -> Result<Option<PaqueteVmbus>, Fallo> {
        let mut llegados = self.llegados.tomar();
        if let Some(p) = llegados.pop_front() {
            return Ok(Some(p));
        }
        let r = self.enlace.pedir(RECIBIR, &Escritor::nuevo(), PLAZO_CORTO_MS)?;
        let mut l = r.lector();
        let cantidad = l.u32()?;
        if cantidad != NO_CABE {
            for _ in 0..cantidad.min(MAX_PAQUETES) {
                llegados.push_back(leer_paquete(&mut l)?);
            }
            return Ok(llegados.pop_front());
        }
        let mide = usize::try_from(l.u64()?).unwrap_or(usize::MAX);
        let turno = self.enlace.zona(mide)?;
        let r = self.enlace.pedir(RECIBIR_GRANDE, &Escritor::nuevo(), PLAZO_CORTO_MS)?;
        let largo = r.lector().u32()? as usize;
        if largo > mide {
            return Err(Fallo::protocolo("un paquete de VMBus mide más de lo que se dijo"));
        }
        let mut bytes = ceros(largo)?;
        if let Some(z) = (*turno).as_ref() {
            z.copiar_de(0, &mut bytes)?;
        }
        leer_paquete(&mut Lector::nuevo(&bytes)).map(Some)
    }

    fn compartir(&mut self, memoria: &Memoria, largo: usize) -> Result<u32, Fallo> {
        let mut p = Escritor::nuevo();
        p.u64(largo as u64);
        self.enlace.pedir_con(COMPARTIR, &p, &[Adjunto::igual(memoria)], PLAZO_LARGO_MS)?.lector().u32()
    }

    fn dejar_de_compartir(&mut self, gpadl: u32) -> Result<(), Fallo> {
        let mut p = Escritor::nuevo();
        p.u32(gpadl);
        self.enlace.pedir(DEJAR, &p, PLAZO_LARGO_MS).map(drop)
    }

    fn retirado(&self) -> bool {
        let r = self.enlace.pedir(RETIRADO, &Escritor::nuevo(), PLAZO_CORTO_MS);
        r.and_then(|r| r.lector().logico()).unwrap_or(true)
    }

    fn pedir_tramo_mmio(&mut self, bytes: usize) -> Result<TramoMmio, Fallo> {
        let mut p = Escritor::nuevo();
        p.u64(bytes as u64);
        let mut r = self.enlace.pedir(TRAMO_MMIO, &p, PLAZO_LARGO_MS)?;
        let memoria = core::mem::take(&mut r.manijas).into_iter().find(|m| m.tipo == Some(TipoObjeto::Memoria));
        let mut l = r.lector();
        let (fisica, largo) = (l.u64()?, a_usize(l.u64()?)?);
        let memoria = memoria.ok_or_else(|| Fallo::protocolo("el tramo de VMBus llegó sin su memoria"))?;
        Ok(TramoMmio { memoria: Memoria::desde_manija(memoria.manija), fisica, largo })
    }

    fn subcanal(&mut self, indice: u16) -> Result<Box<dyn CanalVmbus>, Fallo> {
        let mut p = Escritor::nuevo();
        p.u16(indice);
        let mut r = self.enlace.pedir(SUBCANAL, &p, PLAZO_LARGO_MS)?;
        let canal = core::mem::take(&mut r.manijas).into_iter().find(|m| m.tipo == Some(TipoObjeto::Canal));
        let canal = canal.ok_or_else(|| Fallo::protocolo("un subcanal de VMBus llegó sin su canal"))?;
        Ok(Box::new(Cliente::nuevo(Canal::desde_manija(canal.manija))?))
    }
}

/// Atiende al controlador de un canal local.
pub struct Atendido {
    canal: Prestado<Box<dyn CanalVmbus>>,
    /// Un paquete ya sacado del anillo que no cupo en la respuesta anterior.
    pendiente: Option<Escritor>,
    /// Lo que el cliente compartió y no dejó de compartir. La memoria se
    /// conserva mientras el anfitrión la vea.
    compartidas: Vec<(u32, Memoria)>,
    abierto: bool,
}

impl Atendido {
    pub fn nuevo(canal: Prestado<Box<dyn CanalVmbus>>) -> Atendido {
        Atendido { canal, pendiente: None, compartidas: Vec::new(), abierto: false }
    }

    fn recibir(&mut self) -> Result<Escritor, Fallo> {
        let canal = self.canal.tomar();
        let mut lista = Escritor::nuevo();
        let mut cantidad = 0u32;
        while cantidad < MAX_PAQUETES {
            let siguiente = match self.pendiente.take() {
                Some(p) => p,
                None => match canal.recibir() {
                    Ok(Some(p)) => {
                        let mut e = Escritor::nuevo();
                        poner_paquete(&mut e, &p);
                        e
                    }
                    Ok(None) => break,
                    // Lo ya sacado se entrega; el fallo saldrá en la próxima.
                    Err(_) if cantidad != 0 => break,
                    Err(f) => return Err(f),
                },
            };
            if lista.0.len() + siguiente.0.len() > POR_RESPUESTA {
                let mide = siguiente.0.len();
                self.pendiente = Some(siguiente);
                if cantidad == 0 {
                    let mut e = Escritor::nuevo();
                    e.u32(NO_CABE).u64(mide as u64);
                    return Ok(e);
                }
                break;
            }
            lista.crudo(&siguiente.0);
            cantidad += 1;
        }
        let mut e = Escritor::nuevo();
        e.u32(cantidad).crudo(&lista.0);
        Ok(e)
    }
}

impl Drop for Atendido {
    /// El siguiente dueño encuentra el canal cerrado y nada compartido.
    fn drop(&mut self) {
        let mut canal = self.canal.tomar();
        if self.abierto && let Err(f) = canal.cerrar() {
            biblioteca::eprintln!("vmbus: no se pudo cerrar el canal de un controlador que se fue: {}", f);
        }
        for (gpadl, memoria) in self.compartidas.drain(..) {
            if let Err(f) = canal.dejar_de_compartir(gpadl) {
                // El anfitrión puede seguir escribiéndola: no se devuelve.
                biblioteca::eprintln!("vmbus: el anfitrión no soltó una memoria compartida: {}", f);
                core::mem::forget(memoria);
            }
        }
    }
}

/// Atiende un subcanal en su hilo y devuelve el extremo de quien lo usa. El
/// hilo termina cuando ese extremo se cierra.
fn atender_aparte(sub: Box<dyn CanalVmbus>) -> Result<Canal, Fallo> {
    let (nuestro, suyo) = Canal::crear().con("CanalCrear para un subcanal de VMBus")?;
    let compuerta = Arc::new(Compuerta::default());
    let cuerpo = move || -> i64 {
        let mut atendido = Atendido::nuevo(Arc::new(Mutex::new(sub)));
        servir(&nuestro, &mut atendido, &compuerta);
        0
    };
    nv::hilo::crear("subcanal", PILA, Box::new(cuerpo)).map(nv::hilo::HiloUnido::desprender).con("HiloCrear de un subcanal")?;
    Ok(suyo)
}

fn a_usize(v: u64) -> Result<usize, Fallo> {
    usize::try_from(v).map_err(|_| Fallo::protocolo("un largo imposible en un canal de VMBus"))
}

fn leer_rangos(p: &mut Lector<'_>) -> Result<Vec<RangoVmbus>, Fallo> {
    let cuantos = p.u32()? as usize;
    if cuantos > MAX_RANGOS {
        return Err(Fallo::nuevo(Causa::Argumento, format!("{} rangos en un paquete de VMBus", cuantos)));
    }
    let mut rangos = Vec::with_capacity(cuantos);
    for _ in 0..cuantos {
        let (desplazamiento, largo, paginas) = (p.u32()?, p.u32()?, p.u32()? as usize);
        if paginas > MAX_PAGINAS {
            return Err(Fallo::nuevo(Causa::Argumento, format!("{} páginas en un rango de VMBus", paginas)));
        }
        let mut lista = Vec::with_capacity(paginas);
        for _ in 0..paginas {
            lista.push(p.u64()?);
        }
        rangos.push(RangoVmbus { desplazamiento, largo, paginas: lista });
    }
    Ok(rangos)
}

impl Servidor for Atendido {
    fn atender(&mut self, orden: u32, p: &mut Lector<'_>, llega: &mut Llegada<'_>) -> Result<Salida, Fallo> {
        let mut e = Escritor::nuevo();
        match orden {
            PRESENTAR => {
                let c = self.canal.tomar();
                e.crudo(&c.tipo()).crudo(&c.instancia());
            }
            ABRIR => {
                let (envio, recepcion) = (a_usize(p.u64()?)?, a_usize(p.u64()?)?);
                let datos = p.bytes()?;
                let avisos = llega.aviso(p)?;
                self.canal.tomar().abrir(envio, recepcion, datos, &avisos, 0)?;
                self.abierto = true;
                self.pendiente = None;
            }
            CERRAR => {
                self.canal.tomar().cerrar()?;
                self.abierto = false;
                self.pendiente = None;
            }
            ENVIAR => {
                let (transaccion, pide) = (p.u64()?, p.logico()?);
                self.canal.tomar().enviar(transaccion, &llega.datos(p)?, pide)?;
            }
            ENVIAR_PAGINAS => {
                let transaccion = p.u64()?;
                let rangos = leer_rangos(p)?;
                self.canal.tomar().enviar_con_paginas(transaccion, &llega.datos(p)?, &rangos)?;
            }
            ENVIAR_CARGA => {
                let transaccion = p.u64()?;
                let datos = p.bytes()?.to_vec();
                self.canal.tomar().enviar_con_datos(transaccion, &datos, &llega.datos(p)?)?;
            }
            COMPLETAR => {
                let transaccion = p.u64()?;
                self.canal.tomar().completar(transaccion, &llega.datos(p)?)?;
            }
            RECIBIR => return Ok(self.recibir()?.into()),
            RECIBIR_GRANDE => {
                let paquete = self.pendiente.take().ok_or_else(|| Fallo::nuevo(Causa::Argumento, "no hay un paquete grande pendiente"))?;
                if let Err(f) = llega.zona().and_then(|z| z.copiar_a(0, &paquete.0)) {
                    self.pendiente = Some(paquete);
                    return Err(f);
                }
                e.u32(paquete.0.len() as u32);
            }
            COMPARTIR => {
                let largo = a_usize(p.u64()?)?;
                let memoria = Memoria::desde_manija(llega.tomar(TipoObjeto::Memoria)?);
                let gpadl = self.canal.tomar().compartir(&memoria, largo)?;
                self.compartidas.push((gpadl, memoria));
                e.u32(gpadl);
            }
            DEJAR => {
                let gpadl = p.u32()?;
                let i = self.compartidas.iter().position(|(g, _)| *g == gpadl);
                let i = i.ok_or_else(|| Fallo::nuevo(Causa::Argumento, "esa memoria no está compartida"))?;
                self.canal.tomar().dejar_de_compartir(gpadl)?;
                self.compartidas.swap_remove(i);
            }
            RETIRADO => {
                e.logico(self.canal.tomar().retirado());
            }
            TRAMO_MMIO => {
                let bytes = a_usize(p.u64()?)?;
                let tramo = self.canal.tomar().pedir_tramo_mmio(bytes)?;
                e.u64(tramo.fisica).u64(tramo.largo as u64);
                return Ok(Salida { datos: e, manijas: alloc::vec![tramo.memoria.en_manija()] });
            }
            DOMINIO => {
                let dma = self.canal.tomar().dma()?;
                let dominio = dma.dominio().duplicar_igual().con("ManijaDuplicar del dominio de DMA")?;
                return Ok(Salida { datos: e, manijas: alloc::vec![dominio] });
            }
            SUBCANAL => {
                let sub = self.canal.tomar().subcanal(p.u16()?)?;
                return Ok(Salida { datos: e, manijas: alloc::vec![atender_aparte(sub)?.en_manija()] });
            }
            _ => return Err(orden_desconocida(orden)),
        }
        Ok(e.into())
    }
}
