//! Aparatos que solo describe ACPI, entregados a modo usuario.
//!
//! `abrir` entrega un `Device` del espacio de nombres a un solo dueño. Con su
//! manija el dueño evalúa los métodos del aparato, mapea la memoria, usa los
//! puertos y toma las interrupciones que declara su `_CRS` (y nada más),
//! cambia su energía (`energia`), oye sus `Notify`, y si maneja un bus o unos
//! pines, atiende lo que el AML hace por ellos (`agregar_espacio`, `gpio`).
//!
//! # Regla de candados
//! Ninguna función de esta pieza evalúa AML con un candado tomado. Lo que
//! hay que evaluar sin nadie que espere (avisos `_REG`, eventos de pines,
//! desarmar al cerrar) lo hace el hilo «aparatos-acpi», que toma los pedidos
//! de una cola: cerrar la última manija nunca evalúa AML.

pub mod energia;
pub mod gpio;

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use comun::aparatos_acpi::{
    InfoAparatoAcpi, MAX_DATOS_ESPACIO, PLAZO_ESPACIO_NS, PedidoEspacio, RespuestaEspacio, tiene,
};
use comun::llamadas::{Error, PLAZO_INFINITO, TipoObjeto, derechos};
use comun::recursos_acpi::{Polaridad, Recurso, recursos};

use super::aparato::PuertosEntregados;
use super::dma::DominioDma;
use super::interrupcion::{self, InterrupcionUsuario};
use super::pci::{Direccion, Funcion};
use super::{funcion_por_id, funciones, iommu, puertos};
use crate::acpi::aml::{self, AccesoServido, ClaseErrorAml, ErrorAml, RespuestaServida, ServidorEspacio, Valor};
use crate::acpi::{Disparo, Polaridad as PolaridadLinea, embebido};
use crate::memoria::{DirFisica, ObjetoMemoria, PAGINA, alinear_arriba};
use crate::objetos::{Canal, Objeto, Puerto, Senales, nuevo_id};
use crate::sinc::{Candado, Cerrojo};
use crate::tareas::Proceso;
use crate::tareas::espera::{ColaEspera, Interrumpible};

/// Largo del encabezado de una respuesta (`RespuestaEspacio`).
const LARGO_RESPUESTA: usize = size_of::<RespuestaEspacio>();

// --- Lista --------------------------------------------------------------------------------

/// La lista que ve `AcpiAparatoInfo`, leída la última vez con índice 0.
static LISTA: Cerrojo<Vec<InfoAparatoAcpi>> = Cerrojo::new(Vec::new());

/// El aparato número `indice` y cuántos hay. El índice 0 vuelve a leer todo.
pub fn info(indice: usize) -> Result<(InfoAparatoAcpi, usize), Error> {
    if indice == 0 {
        // Se evalúa sin la lista tomada.
        let nueva = aml::aparatos()?;
        *LISTA.lock() = nueva;
    }
    let (mut info, cantidad) = {
        let lista = LISTA.lock();
        (*lista.get(indice).ok_or(Error::NoEncontrado)?, lista.len())
    };
    if es_del_nucleo(info.ruta()) {
        info.tiene |= tiene::DEL_NUCLEO;
    }
    if ENTREGADOS.lock().iter().any(|e| e.ruta == info.ruta()) {
        info.tiene |= tiene::ENTREGADO;
    }
    Ok((info, cantidad))
}

/// Aparatos que atiende el núcleo: el controlador embebido y los GED.
fn es_del_nucleo(ruta: &str) -> bool {
    embebido::ruta() == Some(ruta) || crate::energia::es_generador_de_eventos(ruta)
}

// --- Entrega ------------------------------------------------------------------------------

struct Entrega {
    ruta: String,
    id: u64,
    objeto: Weak<AparatoAcpi>,
}

static ENTREGADOS: Candado<Vec<Entrega>> = Candado::new(Vec::new());

/// Memoria de un `_CRS` entregada: mientras alguien la tenga mapeada, no se
/// entrega a otro lo que se solape.
struct MemoriaEntregada {
    entrega: u64,
    /// El recurso, sin redondear a páginas.
    inicio_recurso: u64,
    fin_recurso: u64,
    memoria: Weak<ObjetoMemoria>,
}

static MEMORIAS: Candado<Vec<MemoriaEntregada>> = Candado::new(Vec::new());

/// Identificadores de la IOMMU en uso por aparatos ACPI: dos con el mismo no
/// pueden tener cada uno su dominio.
static SOLICITANTES: Candado<Vec<(Direccion, u64)>> = Candado::new(Vec::new());
/// Se crea un dominio a la vez. Con él tomado no se evalúa AML.
static CREAR_DOMINIO: Cerrojo<()> = Cerrojo::new(());

/// El dominio de DMA de un aparato y cómo lo ve la IOMMU, si lo traduce.
struct DominioEntregado {
    dominio: Arc<DominioDma>,
    visto: Option<Box<Funcion>>,
}

#[derive(Default)]
struct Estado {
    cerrado: bool,
    puertos: Vec<PuertosEntregados>,
    interrupciones: Vec<Weak<InterrupcionUsuario>>,
    /// Espacios que atiende: identificador del servidor y su canal.
    espacios: Vec<(u64, Arc<Canal>)>,
    oyente: Option<(Arc<Puerto>, u64)>,
    despierta: bool,
    dominio: Option<DominioEntregado>,
}

/// Objeto `AparatoAcpi`.
pub struct AparatoAcpi {
    id: u64,
    senales: Senales,
    ruta: String,
    proceso: u64,
    /// `_CRS` tal como lo dio el firmware.
    recursos: Cerrojo<Vec<u8>>,
    estado: Candado<Estado>,
}

/// `AcpiAparatoAbrir`: entrega el aparato `ruta` en exclusiva.
pub fn abrir(ruta: &str, proceso: &Arc<Proceso>) -> Result<Arc<AparatoAcpi>, Error> {
    asegurar_hilo()?;
    let ruta = aml::ruta_aparato(ruta)?;
    if es_del_nucleo(&ruta) {
        return Err(Error::Ocupado);
    }
    let aparato = Arc::new(AparatoAcpi {
        id: nuevo_id(),
        senales: Senales::new(0),
        ruta: ruta.clone(),
        proceso: proceso.id(),
        recursos: Cerrojo::new(Vec::new()),
        estado: Candado::new(Estado::default()),
    });
    {
        let mut entregados = ENTREGADOS.lock();
        if entregados.iter().any(|e| e.ruta == ruta) {
            return Err(Error::Ocupado);
        }
        entregados.try_reserve(1).map_err(|_| Error::SinMemoria)?;
        entregados.push(Entrega { ruta, id: aparato.id, objeto: Arc::downgrade(&aparato) });
    }
    // Si falla, soltar `aparato` deshace la entrega.
    aparato.releer_recursos()?;
    crate::info!("aparatos: {} entregado al proceso {}", aparato.ruta, proceso.id());
    Ok(aparato)
}

impl AparatoAcpi {
    pub fn id_entrega(&self) -> u64 {
        self.id
    }

    pub fn ruta(&self) -> &str {
        &self.ruta
    }

    fn vigente(&self) -> Result<(), Error> {
        if self.estado.lock().cerrado { Err(Error::EstadoIncorrecto) } else { Ok(()) }
    }

    /// `AcpiAparatoEvaluar`: evalúa un nombre del aparato.
    pub fn evaluar(&self, nombre: &str, argumentos: &[u8], plazo_ns: u64) -> Result<Vec<u8>, Error> {
        self.vigente()?;
        // `_RST` reinicia la función PCI que el aparato describe: su
        // configuración se guarda y se repone, como en los reinicios propios.
        let funcion = if nombre == "_RST" || nombre.ends_with("._RST") {
            super::aparato::antes_de_reiniciar(&self.ruta, self.proceso)?
        } else {
            None
        };
        let resultado = aml::evaluar_en(&self.ruta, nombre, argumentos, plazo_ns);
        if let Some((f, guardada)) = &funcion {
            super::aparato::despues_de_reiniciar(f, guardada)?;
        }
        crate::energia::revisar_notificaciones();
        Ok(resultado?)
    }

    /// Vuelve a evaluar `_CRS` (después de `_SRS`, o si el firmware lo cambió).
    pub fn releer_recursos(&self) -> Result<(), Error> {
        let bytes = if aml::existe_en(&self.ruta, "_CRS") {
            match aml::evaluar_valor_en(&self.ruta, "_CRS", &[], comun::aparatos_acpi::PLAZO_EVALUAR_NS)? {
                Valor::Bufer(b) => b,
                _ => return Err(Error::FormatoInvalido),
            }
        } else {
            Vec::new()
        };
        if let Some(Err(e)) = recursos(&bytes).find(Result::is_err) {
            crate::error!("aparatos: el _CRS de {} está mal formado en el byte {}", self.ruta, e.posicion);
            return Err(Error::FormatoInvalido);
        }
        *self.recursos.lock() = bytes;
        Ok(())
    }

    /// Una copia de `_CRS`.
    pub fn plantilla(&self) -> Result<Vec<u8>, Error> {
        let actual = self.recursos.lock();
        let mut copia = Vec::new();
        copia.try_reserve_exact(actual.len()).map_err(|_| Error::SinMemoria)?;
        copia.extend_from_slice(&actual);
        Ok(copia)
    }

    /// La memoria número `indice` del `_CRS`: el objeto (páginas enteras), el
    /// desplazamiento del recurso en él y su largo.
    pub fn memoria(&self, indice: usize) -> Result<(Arc<ObjetoMemoria>, u64, u64), Error> {
        self.vigente()?;
        let plantilla = self.plantilla()?;
        let (inicio, largo) = recursos(&plantilla)
            .filter_map(Result::ok)
            .filter_map(|r| r.memoria())
            .nth(indice)
            .ok_or(Error::NoEncontrado)?;
        let fin_recurso = inicio.checked_add(largo).ok_or(Error::FueraDeRango)?;
        let base = inicio & !(PAGINA - 1);
        let fin = alinear_arriba(fin_recurso, PAGINA).ok_or(Error::FueraDeRango)?;
        if let Some(que) = del_sistema(base, fin) {
            crate::aviso!("aparatos: la memoria {:#x}+{:#x} de {} toca {}; no se entrega", inicio, largo, self.ruta, que);
            return Err(Error::Ocupado);
        }
        let propia = |m: &MemoriaEntregada| m.entrega == self.id && m.inicio_recurso == inicio && m.fin_recurso == fin_recurso;
        if let Some(m) = MEMORIAS.lock().iter().find(|m| propia(m)).and_then(|m| m.memoria.upgrade()) {
            return Ok((m, inicio - base, largo));
        }
        let memoria = ObjetoMemoria::nueva_fisica(DirFisica(base), fin - base, false)?;
        let mut memorias = MEMORIAS.lock();
        memorias.retain(|m| m.memoria.strong_count() > 0);
        // Dos aparatos pueden tener registros en la misma página, pero no los mismos.
        if memorias
            .iter()
            .any(|m| m.entrega != self.id && m.inicio_recurso < fin_recurso && inicio < m.fin_recurso)
        {
            return Err(Error::Ocupado);
        }
        memorias.try_reserve(1).map_err(|_| Error::SinMemoria)?;
        memorias.push(MemoriaEntregada {
            entrega: self.id,
            inicio_recurso: inicio,
            fin_recurso,
            memoria: Arc::downgrade(&memoria),
        });
        Ok((memoria, inicio - base, largo))
    }

    /// Habilita a `proceso` los puertos número `indice` del `_CRS`.
    pub fn puertos(&self, indice: usize, proceso: &Arc<Proceso>) -> Result<(u16, u32), Error> {
        self.vigente()?;
        let plantilla = self.plantilla()?;
        let (inicio, cantidad) = recursos(&plantilla)
            .filter_map(Result::ok)
            .filter_map(|r| r.puertos())
            .nth(indice)
            .ok_or(Error::NoEncontrado)?;
        {
            let mut e = self.estado.lock();
            if e.puertos.iter().any(|p| p.id_proceso == proceso.id() && p.inicio == inicio && p.cantidad == cantidad) {
                return Ok((inicio, cantidad));
            }
            e.puertos.try_reserve(1).map_err(|_| Error::SinMemoria)?;
        }
        puertos::tomar_de_acpi(proceso, inicio, cantidad)?;
        if let Err(e) = proceso.fijar_puertos(inicio, cantidad, true) {
            puertos::soltar(proceso.id(), inicio, cantidad);
            return Err(e);
        }
        let nuevo = PuertosEntregados { proceso: Arc::downgrade(proceso), id_proceso: proceso.id(), inicio, cantidad };
        let sobra = {
            let mut e = self.estado.lock();
            if e.cerrado || e.puertos.try_reserve(1).is_err() {
                Some(nuevo)
            } else {
                e.puertos.push(nuevo);
                None
            }
        };
        match sobra {
            None => Ok((inicio, cantidad)),
            Some(p) => {
                quitar_puertos(&p);
                Err(Error::EstadoIncorrecto)
            }
        }
    }

    /// La línea de interrupción número `indice` del `_CRS`.
    pub fn interrupcion(&self, indice: usize) -> Result<Arc<InterrupcionUsuario>, Error> {
        self.vigente()?;
        let plantilla = self.plantilla()?;
        let mut falta = indice;
        for r in recursos(&plantilla).filter_map(Result::ok) {
            let (cantidad, modo) = match &r {
                Recurso::Irq { lineas, modo } => (lineas.count_ones() as usize, *modo),
                Recurso::Interrupcion { lineas, modo, .. } => (lineas.cantidad(), *modo),
                _ => continue,
            };
            if falta >= cantidad {
                falta -= cantidad;
                continue;
            }
            let mut baja = modo.polaridad == Polaridad::Baja;
            let mut nivel = !modo.flanco;
            let gsi = match &r {
                Recurso::Irq { lineas, .. } => {
                    let irq = (0..16u8).filter(|&i| lineas & (1 << i) != 0).nth(falta).ok_or(Error::Interno)?;
                    // Lo que la MADT diga de esa línea manda sobre el descriptor.
                    match crate::acpi::madt::sobrescrituras().find(|s| s.bus == 0 && s.irq_origen == irq) {
                        Some(s) => {
                            match s.disparo {
                                Disparo::Nivel => nivel = true,
                                Disparo::Flanco => nivel = false,
                                Disparo::Defecto => {}
                            }
                            match s.polaridad {
                                PolaridadLinea::Baja => baja = true,
                                PolaridadLinea::Alta => baja = false,
                                PolaridadLinea::Defecto => {}
                            }
                            s.gsi
                        }
                        None => u32::from(irq),
                    }
                }
                Recurso::Interrupcion { lineas, .. } => lineas.obtener(falta).ok_or(Error::Interno)?,
                _ => return Err(Error::Interno),
            };
            let i = interrupcion::linea_declarada(gsi, nivel, baja, !modo.compartida)?;
            return self.anotar_interrupcion(i);
        }
        Err(Error::NoEncontrado)
    }

    /// El pin de interrupción número `indice` del `_CRS`.
    pub fn interrupcion_pin(&self, indice: usize) -> Result<Arc<InterrupcionUsuario>, Error> {
        self.vigente()?;
        let plantilla = self.plantilla()?;
        let mut falta = indice;
        for r in recursos(&plantilla).filter_map(Result::ok) {
            let Recurso::GpioInterrupcion { modo, resistencia, rebote_cms, pines, origen, .. } = r else {
                continue;
            };
            if falta >= pines.cantidad() {
                falta -= pines.cantidad();
                continue;
            }
            let pin = pines.obtener(falta).ok_or(Error::Interno)?;
            let controlador = origen
                .and_then(|o| aml::resolver_desde(&self.ruta, o.ruta))
                .ok_or(Error::FormatoInvalido)?;
            let i = gpio::tomar(&controlador, pin, gpio::Configuracion::de(modo, resistencia, rebote_cms))?;
            return self.anotar_interrupcion(i);
        }
        Err(Error::NoEncontrado)
    }

    fn anotar_interrupcion(&self, i: Arc<InterrupcionUsuario>) -> Result<Arc<InterrupcionUsuario>, Error> {
        let error = {
            let mut e = self.estado.lock();
            e.interrupciones.retain(|w| w.strong_count() > 0);
            if e.cerrado {
                Some(Error::EstadoIncorrecto)
            } else if e.interrupciones.try_reserve(1).is_err() {
                Some(Error::SinMemoria)
            } else {
                i.fijar_despertar(e.despierta);
                e.interrupciones.push(Arc::downgrade(&i));
                None
            }
        };
        match error {
            None => Ok(i),
            Some(e) => {
                i.revocar();
                Err(e)
            }
        }
    }

    /// `AparatoDominioDma`: el dominio del aparato (lo crea y lo pone la
    /// primera vez). Traducido si una tabla de la IOMMU lo nombra; si no,
    /// directo.
    pub fn dominio_dma(&self) -> Result<Arc<DominioDma>, Error> {
        if let Some(d) = self.dominio_puesto()? {
            return Ok(d);
        }
        let visto = iommu::funcion_acpi(&self.descripcion()?).filter(|f| iommu::cubre(f));
        let _uno = CREAR_DOMINIO.lock();
        if let Some(d) = self.dominio_puesto()? {
            return Ok(d);
        }
        let Some(f) = visto else {
            if iommu::activa() {
                crate::aviso!(
                    "aparatos: ninguna tabla de la IOMMU nombra a {}; su DMA va sin traducir, y si pasa por la IOMMU queda bloqueado",
                    self.ruta
                );
            }
            return self.poner_dominio(DominioDma::directo()?, None);
        };
        let d = f.direccion;
        if funcion_por_id(d.segmento, d.id_aparato()).is_some() {
            crate::error!("aparatos: la IOMMU ve a {} con el identificador de la función PCI {}; no se le da DMA", self.ruta, d);
            return Err(Error::Ocupado);
        }
        {
            let mut s = SOLICITANTES.lock();
            if s.iter().any(|(otra, _)| *otra == d) {
                crate::error!("aparatos: la IOMMU ve a {} con el identificador {}, que ya usa otro aparato de ACPI", self.ruta, d);
                return Err(Error::Ocupado);
            }
            s.try_reserve(1).map_err(|_| Error::SinMemoria)?;
            s.push((d, self.id));
        }
        let puesto = DominioDma::para(&f).and_then(|dominio| self.poner_dominio(dominio, Some(f)));
        if puesto.is_err() {
            SOLICITANTES.lock().retain(|(_, id)| *id != self.id);
        }
        puesto
    }

    fn dominio_puesto(&self) -> Result<Option<Arc<DominioDma>>, Error> {
        let e = self.estado.lock();
        if e.cerrado {
            return Err(Error::EstadoIncorrecto);
        }
        Ok(e.dominio.as_ref().map(|d| d.dominio.clone()))
    }

    fn poner_dominio(&self, dominio: Arc<DominioDma>, visto: Option<Box<Funcion>>) -> Result<Arc<DominioDma>, Error> {
        let mut e = self.estado.lock();
        if e.cerrado {
            return Err(Error::EstadoIncorrecto);
        }
        if let (Some(f), Some(t)) = (&visto, dominio.traduccion()) {
            if let Err(error) = iommu::poner_dominio(f, Some(t)) {
                // Que no quede apuntando a tablas que se van a soltar.
                let _ = iommu::poner_dominio(f, None);
                return Err(error);
            }
        }
        e.dominio = Some(DominioEntregado { dominio: dominio.clone(), visto });
        Ok(dominio)
    }

    /// Lo que la lista dice de este aparato.
    fn descripcion(&self) -> Result<InfoAparatoAcpi, Error> {
        let mia = |l: &[InfoAparatoAcpi]| l.iter().find(|i| i.ruta() == self.ruta).copied();
        if let Some(i) = mia(&LISTA.lock()) {
            return Ok(i);
        }
        mia(&aml::aparatos()?).ok_or(Error::NoEncontrado)
    }

    /// `_SRS` con `plantilla`, y vuelve a leer `_CRS`.
    pub fn asignar(&self, plantilla: Vec<u8>) -> Result<(), Error> {
        self.vigente()?;
        if recursos(&plantilla).any(|r| r.is_err()) {
            return Err(Error::FormatoInvalido);
        }
        aml::evaluar_valor_en(&self.ruta, "_SRS", &[Valor::Bufer(plantilla)], comun::aparatos_acpi::PLAZO_EVALUAR_NS)?;
        self.releer_recursos()
    }

    /// `_DIS`.
    pub fn desactivar(&self) -> Result<(), Error> {
        self.vigente()?;
        aml::evaluar_valor_en(&self.ruta, "_DIS", &[], comun::aparatos_acpi::PLAZO_EVALUAR_NS)?;
        Ok(())
    }

    /// Quién recibe los `Notify` del aparato (`None`: nadie).
    pub fn fijar_oyente(&self, oyente: Option<(Arc<Puerto>, u64)>) -> Result<(), Error> {
        let viejo = {
            let mut e = self.estado.lock();
            if e.cerrado {
                return Err(Error::EstadoIncorrecto);
            }
            core::mem::replace(&mut e.oyente, oyente)
        };
        // El puerto viejo se suelta fuera del candado.
        drop(viejo);
        Ok(())
    }

    /// Arma o desarma que el aparato despierte al sistema: por su `_PRW`, si
    /// tiene, y en el reposo activo también por sus interrupciones.
    pub fn despertar(&self, activo: bool) -> Result<(), Error> {
        self.vigente()?;
        if self.estado.lock().despierta == activo {
            return Ok(());
        }
        let con_prw = aml::existe_en(&self.ruta, "_PRW");
        if con_prw {
            energia::despertar(&self.ruta, activo)?;
        } else if activo && self.estado.lock().interrupciones.is_empty() {
            return Err(Error::NoSoportado);
        }
        let cerrado = {
            let mut e = self.estado.lock();
            e.despierta = activo && !e.cerrado;
            for i in e.interrupciones.iter().filter_map(Weak::upgrade) {
                i.fijar_despertar(activo);
            }
            e.cerrado
        };
        if cerrado && activo {
            if !con_prw {
                return Err(Error::EstadoIncorrecto);
            }
            let _ = energia::despertar(&self.ruta, false);
            return Err(Error::EstadoIncorrecto);
        }
        Ok(())
    }

    /// `AcpiEspacioAtender`: desde ahora los accesos del AML a `espacio` que
    /// son de este aparato llegan por el canal que devuelve.
    pub fn atender_espacio(&self, espacio: u8) -> Result<Arc<Canal>, Error> {
        self.vigente()?;
        if !matches!(espacio, aml::espacios::SMBUS | aml::espacios::IPMI | aml::espacios::GPIO | aml::espacios::BUS_SERIE_GENERICO | 0x80..=0xFF)
        {
            return Err(Error::ArgumentoInvalido);
        }
        let (del_nucleo, del_controlador) = Canal::crear_par()?;
        let id = nuevo_id();
        let servidor = Arc::new(ServidorCanal { id, canal: del_nucleo.clone() });
        aml::agregar_servidor(id, espacio, &self.ruta, servidor)?;
        let anotado = {
            let mut e = self.estado.lock();
            if e.cerrado || e.espacios.try_reserve(1).is_err() {
                false
            } else {
                e.espacios.push((id, del_nucleo.clone()));
                true
            }
        };
        if !anotado {
            del_nucleo.al_cerrar_ultima_manija();
            encargar(Trabajo::QuitarServidor(id));
            return Err(Error::EstadoIncorrecto);
        }
        encargar(Trabajo::ConectarServidor(id));
        Ok(del_controlador)
    }

    /// Termina la entrega. No evalúa AML ni duerme.
    fn soltar(&self) {
        let viejo = {
            let mut e = self.estado.lock();
            if e.cerrado {
                return;
            }
            core::mem::replace(&mut *e, Estado { cerrado: true, ..Estado::default() })
        };
        for i in viejo.interrupciones.iter().filter_map(Weak::upgrade) {
            i.revocar();
        }
        for p in &viejo.puertos {
            quitar_puertos(p);
        }
        gpio::quitar(self.id);
        for (id, canal) in viejo.espacios {
            canal.al_cerrar_ultima_manija();
            encargar(Trabajo::QuitarServidor(id));
        }
        drop(viejo.oyente);
        if let Some(d) = viejo.dominio {
            if let Some(f) = &d.visto {
                // Bloqueado antes de soltar las tablas del dominio.
                if let Err(e) = iommu::poner_dominio(f, None) {
                    crate::error!("aparatos: no se confirmó en la IOMMU que {} quedó bloqueado al soltarlo ({:?})", self.ruta, e);
                }
                SOLICITANTES.lock().retain(|(_, id)| *id != self.id);
            }
            drop(d);
        }
        // La entrega se borra cuando el hilo deshizo lo que evalúa AML: así
        // el dueño siguiente no se cruza con lo que queda del anterior.
        encargar(Trabajo::TerminarEntrega { id: self.id, despierta: viejo.despierta });
    }
}

fn quitar_puertos(p: &PuertosEntregados) {
    if let Some(vivo) = p.proceso.upgrade() {
        let _ = vivo.fijar_puertos(p.inicio, p.cantidad, false);
    }
    puertos::soltar(p.id_proceso, p.inicio, p.cantidad);
}

impl Drop for AparatoAcpi {
    /// Si nunca llegó a tener manija, la entrega se suelta igual.
    fn drop(&mut self) {
        self.soltar();
    }
}

impl Objeto for AparatoAcpi {
    fn tipo(&self) -> TipoObjeto {
        TipoObjeto::AparatoAcpi
    }

    fn id(&self) -> u64 {
        self.id
    }

    fn senales(&self) -> &Senales {
        &self.senales
    }

    fn al_cerrar_ultima_manija(&self) {
        self.soltar();
    }

    fn derechos_por_defecto(&self) -> u32 {
        derechos::DUPLICAR
            | derechos::TRANSFERIR
            | derechos::LEER
            | derechos::ESCRIBIR
            | derechos::MAPEAR
            | derechos::LEER_PROPIEDADES
            | derechos::ADMINISTRAR
    }
}

/// Qué cosa del sistema toca `[base, fin)`, si toca alguna: registros que
/// maneja el núcleo, o un BAR (esos se entregan con su función PCI).
fn del_sistema(base: u64, fin: u64) -> Option<&'static str> {
    let toca = |inicio: u64, largo: u64| inicio < fin && base < inicio.saturating_add(largo);
    if toca(crate::acpi::madt::direccion_apic_local(), PAGINA) {
        return Some("el APIC local");
    }
    if crate::acpi::madt::ioapics().any(|i| toca(i.direccion, PAGINA)) {
        return Some("un IOAPIC");
    }
    if crate::acpi::otras::hpet().is_some_and(|h| h.espacio == 0 && toca(h.direccion, PAGINA)) {
        return Some("el HPET");
    }
    if crate::acpi::otras::regiones_ecam().any(|r| {
        let buses = u64::from(r.bus_fin.saturating_sub(r.bus_inicio)) + 1;
        toca(r.base.saturating_add(u64::from(r.bus_inicio) << 20), buses << 20)
    }) {
        return Some("la configuración PCI");
    }
    if iommu::toca_registros(base, fin) {
        return Some("una IOMMU");
    }
    let en_bar = funciones().any(|f| {
        f.bars()[..f.cantidad_bars()]
            .iter()
            .any(|b| b.es_memoria() && b.asignado() && toca(b.direccion, b.tamano))
    });
    en_bar.then_some("un BAR de una función PCI")
}

// --- Notificaciones -----------------------------------------------------------------------

/// Entrega un `Notify` a quien tenga abierto el aparato y lo oiga.
pub fn notificar(ruta: &str, valor: u8) {
    let objeto = ENTREGADOS.lock().iter().find(|e| e.ruta == ruta).and_then(|e| e.objeto.upgrade());
    let Some(aparato) = objeto else { return };
    let oyente = aparato.estado.lock().oyente.clone();
    if let Some((puerto, clave)) = oyente
        && let Err(e) = puerto.encolar(crate::energia::paquete_de_notificacion(ruta, valor, clave))
    {
        crate::aviso!("aparatos: notificación {:#x} de {} perdida: {:?}", valor, ruta, e);
    }
}

// --- Espacios atendidos por canal ---------------------------------------------------------

/// Lleva los accesos del AML por un canal al controlador.
struct ServidorCanal {
    id: u64,
    canal: Arc<Canal>,
}

fn fallo_aml(e: Error, acceso: &AccesoServido<'_>) -> ErrorAml {
    let clase = match e {
        Error::PlazoVencido => ClaseErrorAml::TiempoAgotado,
        Error::ParCerrado | Error::NoSoportado => ClaseErrorAml::SinManejador,
        Error::SinMemoria => ClaseErrorAml::SinMemoria,
        _ => ClaseErrorAml::Hardware,
    };
    ErrorAml::nuevo(
        clase,
        alloc::format!(
            "el controlador del espacio {} no completó el acceso en {:#x} pedido por {}: {:?}",
            aml::espacios::nombre(acceso.espacio),
            acceso.direccion,
            acceso.dueno,
            e
        ),
    )
}

/// El encabezado de un pedido, en bytes.
fn bytes_de_pedido(p: &PedidoEspacio) -> [u8; size_of::<PedidoEspacio>()] {
    let mut b = [0u8; size_of::<PedidoEspacio>()];
    let mut i = 0;
    let mut poner = |x: &[u8]| {
        b[i..i + x.len()].copy_from_slice(x);
        i += x.len();
    };
    for v in [p.txid, p.espacio, p.operacion, p.atributo, p.largo_acceso, p.bits] {
        poner(&v.to_le_bytes());
    }
    poner(&p.direccion.to_le_bytes());
    poner(&p.valor.to_le_bytes());
    for v in [p.largo_conexion, p.largo_ruta, p.largo_datos, p.reservado] {
        poner(&v.to_le_bytes());
    }
    b
}

impl ServidorCanal {
    fn intentar(&self, acceso: &AccesoServido<'_>) -> Result<RespuestaServida, Error> {
        if acceso.datos.len() > MAX_DATOS_ESPACIO || acceso.conexion.len() > MAX_DATOS_ESPACIO {
            return Err(Error::FueraDeRango);
        }
        let encabezado = bytes_de_pedido(&PedidoEspacio {
            txid: 0,
            espacio: u32::from(acceso.espacio),
            operacion: acceso.operacion,
            atributo: u32::from(acceso.atributo),
            largo_acceso: u32::from(acceso.largo_acceso),
            bits: acceso.bits,
            direccion: acceso.direccion,
            valor: acceso.valor,
            largo_conexion: acceso.conexion.len() as u32,
            largo_ruta: acceso.dueno.len() as u32,
            largo_datos: acceso.datos.len() as u32,
            reservado: 0,
        });
        let partes: [&[u8]; 4] = [&encabezado, acceso.conexion, acceso.dueno.as_bytes(), acceso.datos];
        let largo: usize = partes.iter().map(|p| p.len()).sum();
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(largo).map_err(|_| Error::SinMemoria)?;
        for p in partes {
            bytes.extend_from_slice(p);
        }
        let plazo = crate::reloj::monotonico().saturating_add(PLAZO_ESPACIO_NS as i64);
        let mensaje = self.canal.reservar_envio(largo, 0, None)?.llamar(bytes, Vec::new(), plazo)?;
        let b = mensaje.bytes();
        let palabra = |i: usize| -> Result<[u8; 4], Error> {
            b.get(i..i + 4).and_then(|x| x.try_into().ok()).ok_or(Error::FormatoInvalido)
        };
        let estado = i32::from_le_bytes(palabra(4)?);
        if estado != 0 {
            return Err(Error::desde_codigo(i64::from(estado)).unwrap_or(Error::Hardware));
        }
        let valor = u64::from(u32::from_le_bytes(palabra(8)?)) | (u64::from(u32::from_le_bytes(palabra(12)?)) << 32);
        let largo_datos = u32::from_le_bytes(palabra(16)?) as usize;
        if largo_datos > MAX_DATOS_ESPACIO {
            return Err(Error::FormatoInvalido);
        }
        let datos = b.get(LARGO_RESPUESTA..LARGO_RESPUESTA + largo_datos).ok_or(Error::FormatoInvalido)?;
        let mut copia = Vec::new();
        copia.try_reserve_exact(largo_datos).map_err(|_| Error::SinMemoria)?;
        copia.extend_from_slice(datos);
        Ok(RespuestaServida { valor, datos: copia })
    }
}

impl ServidorEspacio for ServidorCanal {
    fn pedir(&self, acceso: &AccesoServido<'_>) -> Result<RespuestaServida, ErrorAml> {
        self.intentar(acceso).map_err(|e| {
            if e == Error::ParCerrado {
                // El controlador cerró su canal sin soltar el aparato.
                encargar(Trabajo::QuitarServidor(self.id));
            }
            fallo_aml(e, acceso)
        })
    }
}

// --- Hilo «aparatos-acpi» --------------------------------------------------------------------

/// Lo que evalúa AML sin que nadie espere el resultado.
pub(super) enum Trabajo {
    ConectarServidor(u64),
    QuitarServidor(u64),
    TerminarEntrega { id: u64, despierta: bool },
    /// Arma los eventos `_AEI` del controlador de pines.
    EventosDePines { controlador: u64, ruta: String },
    /// Se activó un pin de `_AEI`.
    Pin { controlador: u64, pin: u32 },
}

static TRABAJOS: Candado<VecDeque<Trabajo>> = Candado::new(VecDeque::new());
static HAY_TRABAJO: ColaEspera = ColaEspera::nueva();
static HILO: AtomicBool = AtomicBool::new(false);

fn asegurar_hilo() -> Result<(), Error> {
    if HILO.swap(true, Ordering::AcqRel) {
        return Ok(());
    }
    crate::tareas::hilo_del_nucleo("aparatos-acpi", hilo, 0).map(|_| ()).inspect_err(|_| {
        HILO.store(false, Ordering::Release);
    })
}

/// Deja un trabajo al hilo. Desde cualquier contexto de hilo.
pub(super) fn encargar(trabajo: Trabajo) {
    TRABAJOS.lock().push_back(trabajo);
    HAY_TRABAJO.despertar_todos();
}

fn hilo(_dato: usize) {
    loop {
        let _ = HAY_TRABAJO.esperar_mientras(|| TRABAJOS.lock().is_empty(), PLAZO_INFINITO, Interrumpible::No);
        loop {
            // El candado se suelta antes de hacer el trabajo.
            let siguiente = TRABAJOS.lock().pop_front();
            let Some(trabajo) = siguiente else { break };
            hacer(trabajo);
        }
        crate::energia::revisar_notificaciones();
    }
}

fn hacer(trabajo: Trabajo) {
    match trabajo {
        Trabajo::ConectarServidor(id) => {
            if let Err(e) = aml::conectar_servidor(id) {
                crate::error!("aparatos: no se avisó con _REG que hay quien atienda un espacio: {}", e);
            }
        }
        Trabajo::QuitarServidor(id) => {
            if let Err(e) = aml::quitar_servidor(id) {
                crate::error!("aparatos: no se pudo quitar quien atendía un espacio: {}", e);
            }
        }
        Trabajo::TerminarEntrega { id, despierta } => {
            let ruta = ENTREGADOS.lock().iter().find(|e| e.id == id).map(|e| e.ruta.clone());
            let Some(ruta) = ruta else { return };
            if despierta
                && aml::existe_en(&ruta, "_PRW")
                && let Err(e) = energia::despertar(&ruta, false)
            {
                crate::aviso!("aparatos: no se pudo desarmar el despertar de {}: {:?}", ruta, e);
            }
            // Las referencias se sueltan fuera del candado.
            let quitada = {
                let mut entregados = ENTREGADOS.lock();
                entregados.iter().position(|e| e.id == id).map(|i| entregados.swap_remove(i))
            };
            drop(quitada);
            crate::info!("aparatos: {} soltado", ruta);
        }
        Trabajo::EventosDePines { controlador, ruta } => gpio::armar_eventos(controlador, &ruta),
        Trabajo::Pin { controlador, pin } => gpio::atender_evento(controlador, pin),
    }
}

