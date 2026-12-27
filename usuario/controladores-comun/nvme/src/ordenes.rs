//! De una orden del servicio a una de NVMe y de vuelta: identificadores, listas
//! de direcciones, terminaciones, plazos, abortos y repeticiones.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use biblioteca::tiempo::{Duracion, Instante};
use controlador::familias::almacenamiento::{
    Ahorro, CambioUnidad, ClaseFallo, Contadores, ControladorAlmacenamiento, Cruda, Datos, FalloOrden, IdUnidad, Novedades, Orden, Que, Respuesta, RespuestaCruda, Salud,
    Terminada, Tramo, estado as en,
};
use controlador::pci::{Coherente, Dma, dma};
use controlador::{Causa, Fallo};

use crate::cola::Cqe;
use crate::controlador::{Nvme, PAGINA, PLAZO_ADMIN_MS, orden_registro, sector_en_errores};
use crate::datos::{SGL_DATOS, SGL_LISTA, Sqe, admin, caracteristica, csts, descriptor_sgl, es, registro};
use crate::rarezas::bit;
use crate::{byte, estados, le16, le32, le128};

/// Órdenes a la vez: las primeras son de administración, y la última de esas
/// queda para el pedido de avisos.
pub(crate) const FICHAS_ADMIN: usize = 32;
pub(crate) const FICHAS_ES: usize = 256;
pub(crate) const FICHAS: usize = FICHAS_ADMIN + FICHAS_ES;
const FICHA_EVENTO: usize = FICHAS_ADMIN - 1;
/// El identificador lleva la ficha en 9 bits y arriba una vuelta, para reconocer
/// una terminación atrasada.
const BITS_FICHA: u32 = 9;

const MAX_INTENTOS: u8 = 5;
const PLAZO_ES_MS: u64 = 30_000;
const PLAZO_LARGO_MS: u64 = 600_000;
/// Lo que se espera a una orden después de abortarla.
const GRACIA_MS: u64 = 5_000;
/// Desde cuántos bytes por tramo conviene SGL en vez de PRP.
const TRAMO_SGL: usize = 32 * 1024;
const MAX_REGISTRO: usize = 64;

/// Una orden del servicio con lo que hace falta para repetirla.
pub(crate) struct Interna {
    pub orden: Orden,
    intentos: u8,
    /// No repetirla antes de esto.
    no_antes: Option<Instante>,
    /// Donde el aparato escribe su salud.
    pagina: Option<Coherente>,
    vencida: bool,
    cancelada: bool,
}

impl Interna {
    fn se_repite(&self) -> bool {
        // Una cruda puede no dar lo mismo dos veces.
        self.intentos < MAX_INTENTOS && !self.cancelada && !matches!(self.orden.que, Que::Cruda(_))
    }
}

pub(crate) enum Destino {
    /// La espera `sincronica`.
    Propia,
    Orden(Box<Interna>),
    Aborto,
    Evento,
}

pub(crate) struct EnCurso {
    id: u16,
    cola: usize,
    destino: Destino,
    vence: Instante,
    abortada: Option<Instante>,
}

#[derive(Default)]
pub(crate) struct Ficha {
    vuelta: u16,
    en: Option<EnCurso>,
}

/// Una orden que terminó mal.
pub(crate) struct Falla {
    interna: Box<Interna>,
    cqe: Cqe,
    cola: u16,
}

fn argumento(texto: impl Into<String>) -> FalloOrden {
    FalloOrden::nuevo(ClaseFallo::Argumento, texto)
}

fn cruda_admin(que: &Que) -> Option<u8> {
    match que {
        Que::Cruda(Cruda::Nvme { administracion: true, codigo, .. }) => Some(*codigo),
        _ => None,
    }
}

fn plazo(o: &Orden) -> u64 {
    if o.plazo_ms != 0 {
        return u64::from(o.plazo_ms);
    }
    match &o.que {
        Que::Leer { .. } | Que::Escribir { .. } => PLAZO_ES_MS,
        que => match cruda_admin(que) {
            Some(admin::FORMATEAR | admin::SANEAR | admin::ACTIVAR_FIRMWARE | admin::GESTION_ESPACIOS) => PLAZO_LARGO_MS,
            _ => PLAZO_ADMIN_MS,
        },
    }
}

/// Las páginas de unos tramos como las pide PRP: solo la primera puede empezar a
/// mitad. `None` si no se pueden escribir así.
fn paginas(tramos: &[Tramo]) -> Option<Vec<u64>> {
    let pagina = PAGINA as u64;
    let mut lista = Vec::new();
    for (n, t) in tramos.iter().enumerate() {
        let fin = t.bus.checked_add(t.largo as u64)?;
        if t.bus % 4 != 0 || n != 0 && t.bus % pagina != 0 || n + 1 != tramos.len() && fin % pagina != 0 {
            return None;
        }
        let mut bus = t.bus;
        while bus < fin {
            lista.push(bus);
            bus = (bus & !(pagina - 1)) + pagina;
        }
    }
    Some(lista)
}

impl Nvme {
    // --- Fichas y colas -------------------------------------------------------------------------

    pub(crate) fn ficha_libre(&self, cola: usize) -> Option<usize> {
        if !self.colas.get(cola)?.hay_lugar() {
            return None;
        }
        let mut rango = if cola == 0 { 0..FICHA_EVENTO } else { FICHAS_ADMIN..FICHAS_ADMIN + self.fichas_es };
        rango.find(|&n| self.fichas[n].en.is_none())
    }

    /// Pone una orden en su cola; falta avisarle al aparato.
    pub(crate) fn lanzar(&mut self, cola: usize, ficha: usize, mut orden: Sqe, destino: Destino, plazo_ms: u64) {
        let f = &mut self.fichas[ficha];
        if !self.rarezas.tiene(bit::IDS_COMPARTIDOS) {
            f.vuelta = f.vuelta.wrapping_add(1) & 0x7f;
        }
        let id = f.vuelta << BITS_FICHA | ficha as u16;
        orden.0[0] |= u32::from(id) << 16;
        let vence = if matches!(destino, Destino::Evento) { Instante::INFINITO } else { Instante::ahora() + Duracion::desde_ms(plazo_ms) };
        f.en = Some(EnCurso { id, cola, destino, vence, abortada: None });
        self.colas[cola].poner(&orden);
    }

    /// Recoge las terminaciones de una cola.
    pub(crate) fn procesar(&mut self, cola: usize) -> usize {
        if !self.activo {
            return 0;
        }
        let mut n = 0;
        while let Some(c) = self.colas.get_mut(cola).and_then(|q| q.sacar()) {
            n += 1;
            self.termino(cola, c);
        }
        if n != 0 {
            self.colas[cola].soltar(self.enlace.registros());
        }
        n
    }

    fn termino(&mut self, cola: usize, cqe: Cqe) {
        let n = usize::from(cqe.id & ((1 << BITS_FICHA) - 1));
        let Some(e) = self.fichas.get_mut(n).and_then(|f| f.en.take_if(|e| e.cola == cola && e.id == cqe.id)) else {
            self.sueltas += 1;
            self.diario.anotar(format!("terminó en la cola {} la orden {:#06x}, que no está en curso", cola, cqe.id));
            return;
        };
        let bien = estados::codigo(cqe.estado) == 0;
        match e.destino {
            Destino::Propia => self.esperado = Some((cqe.resultado, cqe.estado)),
            Destino::Orden(i) if bien => self.acerto(*i, cqe),
            Destino::Orden(interna) => self.fallidas.push_back(Falla { interna, cqe, cola: cola as u16 }),
            Destino::Aborto => {
                if !bien || cqe.resultado & 1 != 0 {
                    self.diario.anotar(format!("no se pudo abortar una orden: {}", estados::describir(cqe.estado)));
                }
            }
            Destino::Evento if bien => self.eventos.push_back(cqe.resultado as u32),
            Destino::Evento => {
                self.sin_eventos = true;
                self.diario.anotar(format!("no dará avisos: {}", estados::describir(cqe.estado)));
            }
        }
    }

    /// Deja pedido el próximo aviso.
    pub(crate) fn armar_evento(&mut self) {
        let puede = self.activo && !self.suspendido && self.por_reiniciar.is_none() && self.pausa.is_none();
        if !puede || self.sin_eventos || self.fichas[FICHA_EVENTO].en.is_some() || !self.colas[0].hay_lugar() {
            return;
        }
        self.lanzar(0, FICHA_EVENTO, Sqe::nueva(admin::EVENTO, 0), Destino::Evento, 0);
        self.colas[0].avisar(self.enlace.registros());
    }

    /// Lo que tenía el aparato cuando se lo detuvo: se repite o se da por fallado.
    pub(crate) fn recoger_perdidas(&mut self) {
        for n in 0..self.fichas.len() {
            let Some(e) = self.fichas[n].en.take() else { continue };
            let Destino::Orden(mut i) = e.destino else { continue };
            if i.se_repite() {
                i.intentos += 1;
                self.contar(i.orden.unidad, |c| c.reintentos += 1);
                self.pendientes.push_back(i);
                continue;
            }
            let clase = if i.cancelada { ClaseFallo::Cancelada } else if i.vencida { ClaseFallo::Plazo } else { ClaseFallo::Aparato };
            self.terminar(*i, Err(FalloOrden::nuevo(clase, "la interrumpió un reinicio del controlador")));
        }
    }

    // --- De ida ----------------------------------------------------------------------------------

    /// Escribe dónde están los datos.
    fn poner_datos(&self, orden: Sqe, ficha: usize, tramos: &[Tramo], de_es: bool) -> Result<Sqe, FalloOrden> {
        let largo = tramos.iter().fold(0usize, |n, t| n.saturating_add(t.largo));
        if largo == 0 {
            return Ok(orden);
        }
        let lista = ficha * PAGINA;
        let bus_lista = self.listas.bus_en(lista).ok_or_else(|| argumento("no hay página para la lista de direcciones"))?;
        // En PCIe las de administración van siempre por PRP.
        let sgl = de_es && self.id.sgl != 0 && tramos.len() <= PAGINA / 16 && tramos.iter().all(|t| t.largo <= u32::MAX as usize && (t.bus | t.largo as u64) % 4 == 0);
        let prp = paginas(tramos).filter(|p| p.len() <= PAGINA / 8 + 1);
        if sgl && (prp.is_none() || largo / tramos.len() >= TRAMO_SGL) {
            if let [t] = tramos {
                return Ok(orden.sgl(descriptor_sgl(SGL_DATOS, t.bus, t.largo as u32)));
            }
            for (n, t) in tramos.iter().enumerate() {
                self.listas.escribir(lista + n * 16, descriptor_sgl(SGL_DATOS, t.bus, t.largo as u32));
            }
            return Ok(orden.sgl(descriptor_sgl(SGL_LISTA, bus_lista, tramos.len() as u32 * 16)));
        }
        let Some(p) = prp else {
            return Err(argumento("los tramos de memoria no se pueden escribir como páginas y el aparato no admite otra forma"));
        };
        Ok(match p.as_slice() {
            [] => orden,
            [uno] => orden.prp(*uno, 0),
            [uno, dos] => orden.prp(*uno, *dos),
            [uno, resto @ ..] => {
                for (n, bus) in resto.iter().enumerate() {
                    self.listas.escribir(lista + n * 8, *bus);
                }
                orden.prp(*uno, bus_lista)
            }
        })
    }

    fn traducir(&self, i: &mut Interna, k: usize, ficha: usize) -> Result<Sqe, FalloOrden> {
        let e = &self.espacios[k];
        let datos: &[Tramo] = match &i.orden.datos {
            Datos::Ninguno => &[],
            Datos::Dma(t) => t,
            Datos::Bytes(_) => return Err(argumento("los datos tienen que venir en memoria DMA")),
        };
        if !matches!(i.orden.que, Que::Cruda(_) | Que::Salud)
            && let Some(m) = &e.inservible
        {
            return Err(FalloOrden::nuevo(ClaseFallo::NoSoportado, m.clone()));
        }
        let en_rango = |lba: u64, sectores: u64| -> Result<(), FalloOrden> {
            if sectores != 0 && lba.checked_add(sectores).is_some_and(|fin| fin <= e.info.sectores) {
                return Ok(());
            }
            Err(FalloOrden::nuevo(ClaseFallo::FueraDeRango, format!("{} sectores desde el {} en una unidad de {}", sectores, lba, e.info.sectores)))
        };
        // Leer, escribir y poner ceros comparten forma.
        let de_sectores = |codigo: u8, lba: u64, sectores: u32, bits: u32| -> Result<Sqe, FalloOrden> {
            en_rango(lba, u64::from(sectores))?;
            if sectores > 1 << 16 {
                return Err(argumento(format!("{} sectores en una orden", sectores)));
            }
            let mut palabra = (sectores - 1) | bits;
            let mut referencia = 0;
            if e.proteccion != 0 {
                palabra |= es::PRACT;
                if codigo != es::CEROS {
                    palabra |= es::COMPROBAR_GUARDA;
                }
                if e.proteccion != 3 {
                    referencia = lba as u32;
                    if codigo != es::CEROS {
                        palabra |= es::COMPROBAR_REFERENCIA;
                    }
                }
            }
            Ok(Sqe::nueva(codigo, e.nsid).con(10, lba as u32).con(11, (lba >> 32) as u32).con(12, palabra).con(14, referencia))
        };
        match &i.orden.que {
            Que::Leer { lba, sectores } | Que::Escribir { lba, sectores, .. } => {
                let (codigo, bits) = match &i.orden.que {
                    Que::Escribir { fua, .. } => (es::ESCRIBIR, if *fua { es::FUA } else { 0 }),
                    _ => (es::LEER, 0),
                };
                let orden = de_sectores(codigo, *lba, *sectores, bits)?;
                let pide = u64::from(*sectores) * u64::from(e.info.tamano_sector);
                if i.orden.datos.largo() as u64 != pide {
                    return Err(argumento(format!("{} bytes de memoria para {} de datos", i.orden.datos.largo(), pide)));
                }
                self.poner_datos(orden, ficha, datos, true)
            }
            Que::Vaciar => Ok(Sqe::nueva(es::VACIAR, e.nsid)),
            Que::Descartar(rangos) => {
                if e.info.descarte.rangos == 0 {
                    return Err(FalloOrden::no_soportado("descartar"));
                }
                if rangos.is_empty() || rangos.len() > e.info.descarte.rangos as usize {
                    return Err(argumento(format!("{} rangos en un descarte", rangos.len())));
                }
                let lista = ficha * PAGINA;
                for (n, r) in rangos.iter().enumerate() {
                    en_rango(r.lba, r.sectores)?;
                    let largo = u32::try_from(r.sectores).map_err(|_| argumento("un rango de descarte demasiado largo"))?;
                    self.listas.escribir(lista + n * 16, [0u32, largo, r.lba as u32, (r.lba >> 32) as u32]);
                }
                let bus = self.listas.bus_en(lista).ok_or_else(|| argumento("no hay página para los rangos"))?;
                Ok(Sqe::nueva(es::GESTION_DATOS, e.nsid).prp(bus, 0).con(10, rangos.len() as u32 - 1).con(11, es::DESCARTAR))
            }
            Que::Ceros { lba, sectores, liberar } => {
                if e.info.descarte.ceros == 0 {
                    return Err(FalloOrden::no_soportado("escribir ceros sin mandarlos"));
                }
                de_sectores(es::CEROS, *lba, *sectores, if *liberar && e.ceros_liberan { es::LIBERAR } else { 0 })
            }
            Que::Cruda(Cruda::Nvme { administracion, codigo, espacio, cdw2, cdw3, cdw10_15, .. }) => {
                if *administracion {
                    comprobar_admin(*codigo, cdw10_15[0])?;
                }
                let mut orden = Sqe::nueva(*codigo, if *administracion { *espacio } else { e.nsid }).con(2, *cdw2).con(3, *cdw3);
                orden.0[10..16].copy_from_slice(cdw10_15);
                self.poner_datos(orden, ficha, datos, !*administracion)
            }
            Que::Cruda(_) => Err(FalloOrden::no_soportado("una orden ATA o SCSI en un NVMe")),
            Que::Medio(_) => Err(FalloOrden::no_soportado("expulsar o bloquear un NVMe")),
            Que::Salud => {
                if i.pagina.is_none() {
                    i.pagina = Some(self.dma.coherente(PAGINA)?);
                }
                let bus = i.pagina.as_ref().map_or(0, |p| p.bus());
                Ok(orden_registro(registro::SALUD, 512).prp(bus, 0))
            }
        }
    }

    /// Manda una orden, o la devuelve si ahora no hay lugar.
    fn mandar(&mut self, mut i: Box<Interna>) -> Result<(), Box<Interna>> {
        let Some(k) = self.espacios.iter().position(|e| e.info_id() == i.orden.unidad && e.yendose.is_none()) else {
            self.terminar(*i, Err(FalloOrden::nuevo(ClaseFallo::Ausente, "el espacio de nombres ya no está")));
            return Ok(());
        };
        if self.caido {
            self.terminar(*i, Err(FalloOrden::nuevo(ClaseFallo::Aparato, "el controlador no se pudo recuperar")));
            return Ok(());
        }
        if !self.activo || self.pausa.is_some() || self.por_reiniciar.is_some() {
            return Err(i);
        }
        if matches!(i.orden.que, Que::Vaciar) && !self.id.cache {
            self.terminar(*i, Ok(Respuesta::Nada));
            return Ok(());
        }
        let lugar = if matches!(i.orden.que, Que::Salud) || cruda_admin(&i.orden.que).is_some() {
            self.ficha_libre(0).map(|f| (0, f))
        } else {
            // Por turno entre las colas que tengan lugar.
            let n = self.colas.len().saturating_sub(1);
            (0..n).map(|d| 1 + (self.turno + d) % n).find_map(|c| self.ficha_libre(c).map(|f| (c, f)))
        };
        let Some((cola, ficha)) = lugar else { return Err(i) };
        match self.traducir(&mut i, k, ficha) {
            Ok(orden) => {
                if cola != 0 {
                    self.turno = cola;
                }
                let ms = plazo(&i.orden);
                self.lanzar(cola, ficha, orden, Destino::Orden(i), ms);
            }
            Err(f) => self.terminar(*i, Err(f)),
        }
        Ok(())
    }

    fn avisar_colas(&mut self) {
        if self.activo {
            for c in &mut self.colas {
                c.avisar(self.enlace.registros());
            }
        }
    }

    /// Manda lo que esperaba para repetirse.
    pub(crate) fn bombear(&mut self) {
        for _ in 0..self.pendientes.len() {
            let Some(i) = self.pendientes.pop_front() else { break };
            if i.no_antes.is_some_and(|t| !t.vencido()) {
                self.pendientes.push_back(i);
            } else if let Err(i) = self.mandar(i) {
                self.pendientes.push_front(i);
                break;
            }
        }
        self.avisar_colas();
    }

    // --- De vuelta -------------------------------------------------------------------------------

    fn contar(&mut self, unidad: IdUnidad, que: impl FnOnce(&mut Contadores)) {
        if let Some(e) = self.espacios.iter_mut().find(|e| e.info_id() == unidad) {
            que(&mut e.contadores);
        }
    }

    fn terminar(&mut self, i: Interna, resultado: Result<Respuesta, FalloOrden>) {
        let Orden { id, unidad, que, datos, .. } = i.orden;
        if let Some(e) = self.espacios.iter_mut().find(|e| e.info_id() == unidad) {
            e.contadores.ordenes += 1;
            match (&resultado, &que) {
                (Ok(_), Que::Leer { sectores, .. }) => e.contadores.sectores_leidos += u64::from(*sectores),
                (Ok(_), Que::Escribir { sectores, .. }) => e.contadores.sectores_escritos += u64::from(*sectores),
                (Err(f), _) => {
                    e.contadores.errores += 1;
                    if e.registro.len() >= MAX_REGISTRO {
                        e.registro.remove(0);
                    }
                    e.registro.push(format!("{}: {}", que.nombre(), f));
                }
                _ => {}
            }
        }
        self.novedades.terminadas.push(Terminada { id, resultado, datos });
    }

    fn acerto(&mut self, i: Interna, cqe: Cqe) {
        let movidos = i.orden.datos.largo() as u64;
        let respuesta = match &i.orden.que {
            Que::Leer { .. } | Que::Escribir { .. } => Respuesta::Movidos(movidos),
            Que::Salud => {
                let mut b = [0u8; 512];
                if let Some(p) = &i.pagina {
                    p.copiar_de(0, &mut b);
                }
                self.aviso_salud(byte(&b, 0));
                Respuesta::Salud(Box::new(self.leer_salud(&b)))
            }
            Que::Cruda(_) => Respuesta::Cruda { respuesta: RespuestaCruda::Nvme { resultado: cqe.resultado, estado: cqe.estado }, movidos },
            _ => Respuesta::Nada,
        };
        // Lo que puede haber cambiado los espacios o su formato.
        if matches!(
            cruda_admin(&i.orden.que),
            Some(admin::PONER | admin::GESTION_ESPACIOS | admin::ATAR_ESPACIOS | admin::ACTIVAR_FIRMWARE | admin::FORMATEAR | admin::SANEAR)
        ) {
            self.por_escanear = true;
        }
        self.terminar(i, Ok(respuesta));
    }

    /// Decide si una orden fallada se repite o se devuelve.
    pub(crate) fn resolver(&mut self, f: Falla) {
        let Falla { interna: mut i, cqe, cola } = f;
        if estados::sirve_repetir(cqe.estado) && i.se_repite() {
            let decimas = match estados::demora(cqe.estado) {
                0 => 0,
                n => self.id.demoras[n - 1],
            };
            i.no_antes = (decimas != 0).then(|| Instante::ahora() + Duracion::desde_ms(u64::from(decimas) * 100));
            i.intentos += 1;
            self.contar(i.orden.unidad, |c| c.reintentos += 1);
            self.pendientes.push_back(i);
            return;
        }
        let mut clase = estados::clase(cqe.estado);
        if clase == ClaseFallo::Cancelada && i.vencida && !i.cancelada {
            clase = ClaseFallo::Plazo;
        }
        let mut lba = None;
        if matches!(clase, ClaseFallo::Medio | ClaseFallo::Proteccion) && cqe.estado & estados::HAY_MAS != 0 {
            let largo = self.id.registro_errores.min(PAGINA / 64) * 64;
            match self.leer_registro(registro::ERRORES, largo) {
                Ok(b) => lba = sector_en_errores(&b, cola, cqe.id),
                Err(f) => self.diario.anotar(format!("no se pudo leer el registro de errores: {}", f)),
            }
        }
        let fallo = FalloOrden::nuevo(clase, format!("{}, tras {} intentos", estados::describir(cqe.estado), u32::from(i.intentos) + 1))
            .con_respuesta(RespuestaCruda::Nvme { resultado: cqe.resultado, estado: cqe.estado })
            .en_lba(lba);
        self.terminar(*i, Err(fallo));
    }

    // --- Plazos ----------------------------------------------------------------------------------

    /// Pide sacar la orden de una ficha.
    fn abortar(&mut self, ficha: usize) -> bool {
        let en_marcha = self.fichas.iter().filter(|f| f.en.as_ref().is_some_and(|e| matches!(e.destino, Destino::Aborto))).count();
        if en_marcha >= self.id.abortos as usize {
            return false;
        }
        let Some(libre) = self.ficha_libre(0) else { return false };
        let Some(e) = self.fichas[ficha].en.as_mut() else { return false };
        e.abortada = Some(Instante::ahora());
        let cual = u32::from(e.id) << 16 | e.cola as u32;
        self.lanzar(0, libre, Sqe::nueva(admin::ABORTAR, 0).con(10, cual), Destino::Aborto, GRACIA_MS);
        self.colas[0].avisar(self.enlace.registros());
        true
    }

    /// Tras una pausa del aparato, los plazos empiezan de nuevo.
    pub(crate) fn posponer_plazos(&mut self) {
        let desde = Instante::ahora();
        for e in self.fichas.iter_mut().filter_map(|f| f.en.as_mut()) {
            if let Destino::Orden(i) = &e.destino {
                e.vence = desde + Duracion::desde_ms(plazo(&i.orden));
            }
        }
    }

    fn revisar_plazos(&mut self) {
        for n in 0..self.fichas.len() {
            let Some(e) = self.fichas[n].en.as_mut() else { continue };
            if !e.vence.vencido() {
                continue;
            }
            let motivo = match (&mut e.destino, e.abortada) {
                (Destino::Evento, _) => continue,
                (Destino::Orden(_), Some(t)) if t.transcurrido() < Duracion::desde_ms(GRACIA_MS) => continue,
                (Destino::Orden(i), None) => {
                    i.vencida = true;
                    let que = i.orden.que.nombre();
                    if self.abortar(n) {
                        self.diario.avisar(format!("«{}» no terminó a tiempo: se aborta", que));
                    }
                    // Si no hubo lugar se prueba en la próxima vuelta.
                    continue;
                }
                (Destino::Orden(i), Some(_)) => format!("«{}» no terminó ni al abortarla", i.orden.que.nombre()),
                _ => String::from("no contesta la cola de administración"),
            };
            self.por_reiniciar.get_or_insert(motivo);
            return;
        }
    }

    // --- Unidades que se van ------------------------------------------------------------------------

    fn en_curso(&self, unidad: IdUnidad) -> bool {
        let suya = |i: &Interna| i.orden.unidad == unidad;
        self.fichas.iter().any(|f| matches!(&f.en, Some(EnCurso { destino: Destino::Orden(i), .. }) if suya(i)))
            || self.pendientes.iter().any(|i| suya(i))
            || self.fallidas.iter().any(|f| suya(&f.interna))
    }

    /// Retira los espacios que se fueron cuando no les queda nada en curso.
    pub(crate) fn despedir(&mut self) {
        let mut n = 0;
        while n < self.espacios.len() {
            let id = self.espacios[n].info_id();
            if self.espacios[n].yendose.is_none() || self.en_curso(id) {
                n += 1;
                continue;
            }
            let e = self.espacios.remove(n);
            self.novedades.cambios.push(CambioUnidad::Retirada { id, motivo: e.yendose.unwrap_or_default() });
        }
    }

    /// Termina con el mismo fallo todo lo que espera. El aparato ya no lo tiene.
    fn abandonar(&mut self, clase: ClaseFallo, motivo: &str) {
        let mut todas: Vec<Box<Interna>> = self.pendientes.drain(..).collect();
        todas.extend(self.fallidas.drain(..).map(|f| f.interna));
        for f in &mut self.fichas {
            if let Some(EnCurso { destino: Destino::Orden(i), .. }) = f.en.take() {
                todas.push(i);
            }
        }
        for i in todas {
            self.terminar(*i, Err(FalloOrden::nuevo(clase, motivo)));
        }
    }

    /// El aparato ya no está.
    pub(crate) fn irse(&mut self, motivo: &str) {
        self.ausente = true;
        self.diario.avisar(format!("el NVMe ya no responde: {}", motivo));
        self.aislar();
        self.abandonar(ClaseFallo::Ausente, "el NVMe ya no responde");
        for e in &mut self.espacios {
            e.yendose.get_or_insert_with(|| String::from("el controlador ya no responde"));
        }
        self.despedir();
    }

    /// Está, pero no hubo forma de que trabaje.
    pub(crate) fn caer(&mut self, motivo: &str) {
        self.caido = true;
        self.abandonar(ClaseFallo::Aparato, motivo);
        for e in &mut self.espacios {
            e.info.estado |= en::CAIDA;
            e.info.notas.push(String::from(motivo));
            self.novedades.cambios.push(CambioUnidad::Cambio { id: e.info_id(), info: Box::new(e.info.clone()) });
        }
    }

    // --- Salud ------------------------------------------------------------------------------------

    /// Un cambio en los avisos críticos: el que importa al usar el disco es que
    /// haya quedado de solo lectura.
    pub(crate) fn aviso_salud(&mut self, critico: u8) {
        for a in avisos_salud(critico) {
            self.diario.anotar(format!("salud: {}", a));
        }
        let solo = critico & 1 << 3 != 0;
        for e in &mut self.espacios {
            let debe = solo || e.solo_lectura;
            if e.info.esta(en::SOLO_LECTURA) != debe {
                e.info.estado ^= en::SOLO_LECTURA;
                self.novedades.cambios.push(CambioUnidad::Cambio { id: e.info_id(), info: Box::new(e.info.clone()) });
            }
        }
    }

    fn leer_salud(&self, b: &[u8]) -> Salud {
        // De kelvin a décimas de grado Celsius; 0 es que no lo dice.
        let grados = |k: u16| (k != 0).then(|| (i32::from(k) - 273) * 10);
        let corto = |d: usize| Some(u64::try_from(le128(b, d)).unwrap_or(u64::MAX));
        // En miles de bloques de 512 bytes.
        let bytes = |d: usize| Some(le128(b, d).saturating_mul(512_000));
        let critico = byte(b, 0);
        let mut otros: Vec<(String, String)> = [
            ("órdenes de lectura", 64),
            ("órdenes de escritura", 80),
            ("minutos ocupado", 96),
            ("entradas en el registro de errores", 176),
        ]
        .iter()
        .map(|&(n, d)| (String::from(n), format!("{}", le128(b, d))))
        .collect();
        otros.push((String::from("minutos sobre la temperatura de aviso"), format!("{}", le32(b, 192))));
        otros.push((String::from("minutos sobre la temperatura crítica"), format!("{}", le32(b, 196))));
        for n in 0..8 {
            if let Some(t) = grados(le16(b, 200 + 2 * n)) {
                otros.push((format!("sensor {}", n + 1), format!("{} °C", t / 10)));
            }
        }
        Salud {
            bien: Some(critico == 0),
            temperatura: grados(le16(b, 1)),
            temperatura_critica: grados(self.id.temperatura_critica),
            desgaste: Some(byte(b, 5)),
            repuesto: Some(byte(b, 3)),
            repuesto_minimo: Some(byte(b, 4)),
            horas: corto(128),
            encendidos: corto(112),
            apagones: corto(144),
            bytes_leidos: bytes(32),
            bytes_escritos: bytes(48),
            errores_medio: corto(160),
            reasignados: None,
            avisos: avisos_salud(critico),
            otros,
        }
    }
}

fn avisos_salud(critico: u8) -> Vec<String> {
    [
        "quedan menos bloques de repuesto que el mínimo",
        "la temperatura está fuera de lo aceptable",
        "perdió fiabilidad por errores del medio o internos",
        "el medio quedó de solo lectura",
        "falló el respaldo de su memoria volátil",
        "su memoria persistente quedó de solo lectura o no es fiable",
    ]
    .iter()
    .enumerate()
    .filter(|(n, _)| critico & 1 << n != 0)
    .map(|(_, t)| String::from(*t))
    .collect()
}

/// Rechaza las órdenes de administración que son de este controlador: con ellas
/// se le sacarían las colas o la memoria de debajo.
fn comprobar_admin(codigo: u8, cdw10: u32) -> Result<(), FalloOrden> {
    let propia = match codigo {
        admin::BORRAR_SQ | admin::CREAR_SQ | admin::BORRAR_CQ | admin::CREAR_CQ | admin::ABORTAR | admin::EVENTO | admin::SEGUIR_VIVO => true,
        admin::PONER => matches!(cdw10 & 0xff, caracteristica::COLAS | caracteristica::MEMORIA | caracteristica::EVENTOS),
        _ => false,
    };
    if propia { Err(argumento(format!("la orden de administración {:#04x} es del controlador", codigo))) } else { Ok(()) }
}

impl ControladorAlmacenamiento for Nvme {
    fn dma(&self) -> Option<Dma> {
        Some(self.dma.clone())
    }

    fn encolar(&mut self, orden: Orden) -> Result<(), Orden> {
        let i = Box::new(Interna { orden, intentos: 0, no_antes: None, pagina: None, vencida: false, cancelada: false });
        if self.suspendido {
            self.terminar(*i, Err(FalloOrden::nuevo(ClaseFallo::Suspendido, "el NVMe está apagado para dormir")));
            return Ok(());
        }
        self.mandar(i).map_err(|i| i.orden)
    }

    fn empujar(&mut self) {
        dma::publicar();
        self.avisar_colas();
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) {
        if self.ausente || self.suspendido {
            return;
        }
        self.atender_vector(numero);
        self.atender_tareas();
    }

    fn revisar(&mut self) {
        if self.ausente || self.suspendido || self.caido {
            return;
        }
        let e = self.csts();
        if e == u32::MAX {
            self.irse("sus registros contestan todo en unos");
            return;
        }
        if e & csts::FATAL != 0 {
            self.por_reiniciar.get_or_insert_with(|| String::from("error fatal del controlador (CSTS.CFS)"));
        }
        for n in 0..self.colas.len() {
            self.procesar(n);
        }
        self.revisar_pausa();
        if self.pausa.is_none() && self.por_reiniciar.is_none() {
            self.revisar_plazos();
        }
        self.atender_tareas();
    }

    fn espera_ms(&self) -> u32 {
        if self.pausa.is_some() || !self.pendientes.is_empty() { 50 } else { 1000 }
    }

    fn novedades(&mut self) -> Novedades {
        core::mem::take(&mut self.novedades)
    }

    fn cancelar(&mut self, id: u64) -> Result<(), Fallo> {
        if let Some(n) = self.pendientes.iter().position(|i| i.orden.id == id) {
            if let Some(i) = self.pendientes.remove(n) {
                self.terminar(*i, Err(FalloOrden::nuevo(ClaseFallo::Cancelada, "cancelada antes de repetirla")));
            }
            return Ok(());
        }
        let es_esa = |f: &Ficha| matches!(&f.en, Some(EnCurso { destino: Destino::Orden(i), .. }) if i.orden.id == id);
        let Some(n) = self.fichas.iter().position(es_esa) else {
            return Err(Fallo::nuevo(Causa::Argumento, format!("la orden {} no está en curso", id)));
        };
        if !self.abortar(n) {
            return Err(Fallo::nuevo(Causa::Lleno, "ya hay tantos abortos en marcha como admite el aparato"));
        }
        if let Some(EnCurso { destino: Destino::Orden(i), vence, .. }) = &mut self.fichas[n].en {
            i.cancelada = true;
            *vence = Instante::ahora();
        }
        Ok(())
    }

    /// En NVMe se reinicia el controlador: no hay reinicio de un espacio solo.
    fn reiniciar_unidad(&mut self, _id: IdUnidad) -> Result<(), Fallo> {
        if self.ausente || self.suspendido {
            return Err(Fallo::nuevo(Causa::Suspendido, "el NVMe está apagado o ya no está"));
        }
        let r = self.recuperar("se pidió reiniciarlo");
        self.atender_tareas();
        r
    }

    fn ahorrar(&mut self, _id: IdUnidad, cuanto: Ahorro) -> Result<(), Fallo> {
        let r = self.poner_ahorro(cuanto);
        self.atender_tareas();
        r
    }

    fn buscar(&mut self) -> Result<(), Fallo> {
        self.por_escanear = true;
        self.atender_tareas();
        Ok(())
    }

    fn contadores(&self, id: IdUnidad) -> Contadores {
        let Some(e) = self.espacios.iter().find(|e| e.info_id() == id) else { return Contadores::default() };
        Contadores { recuperaciones: self.recuperaciones, interrupciones: self.interrupciones, ..e.contadores.clone() }
    }

    fn registro(&self, id: IdUnidad) -> Vec<String> {
        self.espacios.iter().find(|e| e.info_id() == id).map_or(Vec::new(), |e| e.registro.clone())
    }
}
