//! Aparatos entregados a modo usuario.
//!
//! `AparatoObtener` entrega una función PCI en exclusiva: un solo objeto
//! `Aparato` por función, y las funciones de un mismo grupo de aislamiento
//! solo a un mismo proceso. El dueño lee y escribe su configuración (el núcleo
//! se guarda lo que hace a la seguridad: decodificación, bus maestro, BAR,
//! MSI y MSI-X, reinicio de función y las capacidades que cambian cómo pasa
//! su DMA por la IOMMU), mapea sus BAR como memoria física, pide sus
//! interrupciones y su dominio de DMA.
//!
//! El bus maestro solo se prende cuando el dueño lo pide y, si la IOMMU cubre
//! al aparato, después de ponerlo en su dominio. Al cerrar la última manija
//! se apaga el bus maestro, se revocan sus interrupciones, el aparato vuelve
//! a lo de arranque en la IOMMU y se le quitan los puertos al proceso. Sin
//! dormir: el reinicio se hace al entregarlo la vez siguiente.
//!
//! Hay aparatos que se reinician con sus propios registros y pierden con eso su
//! configuración PCI: el dueño lo avisa antes y después
//! (`AparatoReinicioPropio`), y el núcleo la guarda y la repone. Si el dueño se va
//! a medias, se le repone antes de entregarlo otra vez.

use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;

use comun::llamadas::{Cache, Error, ModoInterrupcion, TipoObjeto, derechos};

use super::dma::DominioDma;
use super::interrupcion::{self, EstadoInterrupciones, InterrupcionUsuario};
use super::pci::{Funcion, TipoBar, comando, control_puente, pcie, pm, reg};
use super::{funcion, funciones, grupo, grupos, iommu, presencia, puertos};
use comun::llamadas::evento_aparato;
use crate::memoria::{DirFisica, ObjetoMemoria, PAGINA, alinear_arriba};
use crate::objetos::{Objeto, Senales, nuevo_id};
use crate::tareas::Proceso;
use crate::tareas::espera::dormir_ns;

/// Espera tras un reinicio antes de tocar la configuración.
const ESPERA_REINICIO_NS: u64 = 100_000_000;
/// Cuánto se espera a que el aparato vuelva a responder tras un reinicio.
const PLAZO_LISTO_NS: u64 = 1_000_000_000;
/// Espera tras cambiar el estado de energía (D3 ↔ D0).
const ESPERA_ENERGIA_NS: u64 = 10_000_000;

/// Puertos de un BAR de E/S habilitados a un proceso.
pub(super) struct PuertosEntregados {
    pub proceso: Weak<Proceso>,
    pub id_proceso: u64,
    pub inicio: u16,
    pub cantidad: u32,
}

/// Estado de entrega de una función.
pub(super) struct EstadoFuncion {
    pub entregado: bool,
    /// Ya estuvo entregada: se reinicia antes de entregarla otra vez.
    pub sucio: bool,
    /// Hay un reinicio en curso (duerme fuera del candado).
    pub reiniciando: bool,
    pub proceso: u64,
    /// Identificador del `Aparato` de la entrega en curso.
    pub aparato: u64,
    pub interrupciones: EstadoInterrupciones,
    pub dominio: Option<Arc<DominioDma>>,
    /// Memoria de cada BAR entregada (para devolver la misma y para no
    /// entregar el aparato a otro mientras el anterior la tenga mapeada).
    pub bars: [Option<Weak<ObjetoMemoria>>; 6],
    /// Puertos de BAR de E/S habilitados (a quien los pidió con el aparato).
    pub puertos: Vec<PuertosEntregados>,
    /// Dejó de responder (ver `caliente`): no se entrega hasta que vuelva.
    pub retirado: bool,
    /// Se va a expulsar o a quitar: no se entrega.
    pub saliendo: bool,
    /// El objeto `Aparato` de la entrega en curso (para su señal `RETIRADO`).
    pub objeto: Option<Weak<Aparato>>,
    /// Lo guardado mientras se reinicia con sus propios registros.
    propio: Option<ReinicioPropio>,
    /// Su dueño pasó PME_En de 0 a 1 (ver `despertar`). No cuenta el que dejó
    /// puesto el firmware.
    pub pide_despertar: bool,
}

impl EstadoFuncion {
    pub(super) fn nuevo() -> EstadoFuncion {
        EstadoFuncion {
            entregado: false,
            sucio: false,
            reiniciando: false,
            proceso: 0,
            aparato: 0,
            interrupciones: EstadoInterrupciones::default(),
            dominio: None,
            bars: [const { None }; 6],
            puertos: Vec::new(),
            retirado: false,
            saliendo: false,
            objeto: None,
            propio: None,
            pide_despertar: false,
        }
    }

    /// La entrega `aparato` sigue en curso, el aparato responde y no se está
    /// reiniciando. `NoEncontrado` si se fue: en su dirección puede haber otro.
    pub(super) fn vigente(&self, aparato: u64) -> Result<(), Error> {
        if self.entregado && self.aparato == aparato && self.retirado {
            return Err(Error::NoEncontrado);
        }
        if !self.entregado || self.aparato != aparato || self.reiniciando {
            return Err(Error::EstadoIncorrecto);
        }
        Ok(())
    }

    /// Alguien tiene todavía la memoria de alguno de sus BAR.
    pub(super) fn bar_viva(&self) -> bool {
        self.bars.iter().any(|b| b.as_ref().is_some_and(|w| w.strong_count() > 0))
    }
}

/// Objeto `Aparato`.
pub struct Aparato {
    id: u64,
    senales: Senales,
    indice: usize,
}

impl Aparato {
    /// Índice de la función en el registro.
    pub fn indice(&self) -> usize {
        self.indice
    }

    pub fn funcion(&self) -> &'static Funcion {
        // El objeto solo existe para funciones publicadas, que no se liberan.
        funcion(self.indice).expect("aparatos: un Aparato apunta a una función que no existe")
    }

    /// `AparatoDireccionFisica`: dónde empieza en la memoria física el rango de
    /// una memoria contigua.
    pub fn direccion_fisica(&self, memoria: &ObjetoMemoria, desplazamiento: u64, largo: u64) -> Result<u64, Error> {
        self.funcion().estado.lock().vigente(self.id)?;
        if largo == 0 || desplazamiento % PAGINA != 0 {
            return Err(Error::ArgumentoInvalido);
        }
        // Solo las memorias cuyas páginas nunca se mueven: físicas y contiguas.
        let paginas = memoria.paginas_fisicas(desplazamiento, largo)?;
        paginas.first().map(|p| p.0).ok_or(Error::ArgumentoInvalido)
    }

    /// `AparatoConfigLeer`.
    pub fn config_leer(&self, desplazamiento: u64, ancho: u64) -> Result<u32, Error> {
        let (registro, ancho) = validar_acceso(desplazamiento, ancho)?;
        let f = self.funcion();
        f.estado.lock().vigente(self.id)?;
        Ok(super::ecam::leer(f.direccion, registro, ancho))
    }

    /// `AparatoConfigEscribir`: escribe lo que no es del núcleo y conserva lo
    /// que sí. Pasar de D3 a D0 con reinicio suave revoca sus interrupciones
    /// (el aparato las pierde) y restaura su configuración. Con `todo`
    /// (protección `CONFIGURACION` levantada por el ancla) escribe también los
    /// bits del núcleo; lo demás sigue igual.
    pub fn config_escribir(&self, desplazamiento: u64, ancho: u64, valor: u64, todo: bool) -> Result<(), Error> {
        let (registro, ancho) = validar_acceso(desplazamiento, ancho)?;
        if valor >> (8 * u32::from(ancho)) != 0 {
            return Err(Error::ArgumentoInvalido);
        }
        let valor = valor as u32;
        let f = self.funcion();
        let mut mascara = 0u32;
        if !todo {
            for i in 0..u16::from(ancho) {
                mascara |= u32::from(bits_del_nucleo(f, registro + i)) << (8 * i);
            }
        }
        // ¿Esta escritura lleva la función de D3 a D0 con reinicio suave?
        let a_d0 = f.caps.pm.map(|o| o + pm::CONTROL).is_some_and(|r| {
            r >= registro
                && r < registro + u16::from(ancho)
                && !f.caps.pm_sin_reinicio_suave
                && (valor >> (8 * (r - registro))) as u16 & pm::ESTADO_ENERGIA == pm::D0
                && f.leer16(r) & pm::ESTADO_ENERGIA == pm::D3_CALIENTE
        });
        let guardada = {
            let mut est = f.estado.lock();
            est.vigente(self.id)?;
            let guardada = if a_d0 {
                interrupcion::revocar_todas(f, &mut est);
                Some(ConfigGuardada::de(f))
            } else {
                None
            };
            let _acceso = f.acceso.lock();
            let final_ = if mascara == 0 {
                valor
            } else {
                (valor & !mascara) | (super::ecam::leer(f.direccion, registro, ancho) & mascara)
            };
            // La mitad alta de PMCSR: ¿cambia PME_En?
            let pme = f.caps.pm.map(|o| o + pm::CONTROL + 1).filter(|r| *r >= registro && *r < registro + u16::from(ancho));
            if let Some(r) = pme {
                let pide = (final_ >> (8 * (r - registro))) as u16 & (pm::PME_HABILITADA >> 8) != 0;
                est.pide_despertar = pide && (est.pide_despertar || f.leer16(r - 1) & pm::PME_HABILITADA == 0);
            }
            super::ecam::escribir(f.direccion, registro, ancho, final_);
            guardada
        };
        if let Some(g) = guardada {
            dormir_ns(ESPERA_ENERGIA_NS);
            g.restaurar(f);
        }
        Ok(())
    }

    /// `AparatoBar`: memoria del BAR `n` (y su tamaño); para un BAR de E/S,
    /// habilita sus puertos a `proceso` y devuelve `None`.
    pub fn bar(&self, n: u64, proceso: &Arc<Proceso>) -> Result<(Option<Arc<ObjetoMemoria>>, u64), Error> {
        let f = self.funcion();
        let n = usize::try_from(n).map_err(|_| Error::ArgumentoInvalido)?;
        if n >= f.cantidad_bars() {
            return Err(Error::FueraDeRango);
        }
        let bar = f.bars()[n];
        if matches!(bar.tipo, TipoBar::Ninguno | TipoBar::Superior) {
            return Err(Error::NoEncontrado);
        }
        if !bar.asignado() {
            return Err(Error::EstadoIncorrecto);
        }
        if bar.tipo == TipoBar::Es {
            self.bar_es(f, bar.direccion, bar.tamano, proceso)?;
            return Ok((None, bar.tamano));
        }
        {
            let est = f.estado.lock();
            est.vigente(self.id)?;
            if let Some(m) = est.bars[n].as_ref().and_then(Weak::upgrade) {
                return Ok((Some(m), bar.tamano));
            }
        }
        let base = bar.direccion & !(PAGINA - 1);
        let fin = bar
            .direccion
            .checked_add(bar.tamano)
            .and_then(|x| alinear_arriba(x, PAGINA))
            .ok_or(Error::FueraDeRango)?;
        if bar.tamano < PAGINA && comparte_pagina(f, base, fin) {
            // La página tiene registros de otro aparato: no se entrega.
            return Err(Error::NoSoportado);
        }
        let memoria = ObjetoMemoria::nueva_fisica(DirFisica(base), fin - base, false)?;
        let cache = if bar.precargable { Cache::CombinarEscrituras } else { Cache::SinCache };
        memoria.fijar_cache(cache)?;
        let mut est = f.estado.lock();
        est.vigente(self.id)?;
        if f.bars()[n].direccion != bar.direccion {
            // Se movió mientras tanto (fue de una entrega que ya terminó).
            return Err(Error::EstadoIncorrecto);
        }
        if let Some(m) = est.bars[n].as_ref().and_then(Weak::upgrade) {
            return Ok((Some(m), bar.tamano));
        }
        est.bars[n] = Some(Arc::downgrade(&memoria));
        Ok((Some(memoria), bar.tamano))
    }

    fn bar_es(&self, f: &Funcion, direccion: u64, tamano: u64, proceso: &Arc<Proceso>) -> Result<(), Error> {
        let inicio = u16::try_from(direccion).map_err(|_| Error::FueraDeRango)?;
        let cantidad = u32::try_from(tamano).map_err(|_| Error::FueraDeRango)?;
        {
            let mut est = f.estado.lock();
            est.vigente(self.id)?;
            if est.puertos.iter().any(|p| p.id_proceso == proceso.id() && p.inicio == inicio) {
                return Ok(());
            }
            est.puertos.try_reserve(1).map_err(|_| Error::SinMemoria)?;
        }
        puertos::tomar_de_aparato(proceso, inicio, cantidad)?;
        if let Err(e) = proceso.fijar_puertos(inicio, cantidad, true) {
            puertos::soltar(proceso.id(), inicio, cantidad);
            return Err(e);
        }
        let anotado = {
            let mut est = f.estado.lock();
            est.vigente(self.id).and_then(|()| {
                est.puertos.try_reserve(1).map_err(|_| Error::SinMemoria)?;
                est.puertos.push(PuertosEntregados {
                    proceso: Arc::downgrade(proceso),
                    id_proceso: proceso.id(),
                    inicio,
                    cantidad,
                });
                Ok(())
            })
        };
        if let Err(e) = anotado {
            // La entrega terminó (o no hubo memoria) mientras tanto: se quitan.
            let _ = proceso.fijar_puertos(inicio, cantidad, false);
            puertos::soltar(proceso.id(), inicio, cantidad);
            return Err(e);
        }
        Ok(())
    }

    /// `AparatoInterrupcion`.
    pub fn interrupcion(&self, modo: ModoInterrupcion, indice: u64) -> Result<Arc<InterrupcionUsuario>, Error> {
        let indice = u16::try_from(indice).map_err(|_| Error::FueraDeRango)?;
        interrupcion::crear(self.indice, self.id, modo, indice)
    }

    /// `AparatoCapacidadInterrupciones`.
    pub fn capacidad_interrupciones(&self, modo: ModoInterrupcion) -> u16 {
        interrupcion::capacidad(self.funcion(), modo)
    }

    /// `AparatoDominioDma`: el dominio del aparato (lo crea y lo pone la
    /// primera vez).
    pub fn dominio_dma(&self) -> Result<Arc<DominioDma>, Error> {
        let f = self.funcion();
        {
            let est = f.estado.lock();
            est.vigente(self.id)?;
            if let Some(d) = &est.dominio {
                return Ok(d.clone());
            }
        }
        // Una función que la IOMMU ve con el DeviceID de otra comparte su
        // dominio (si esa ya tiene uno).
        let compartido = if f.comparte_solicitante() { dominio_de_alias(f) } else { None };
        let dominio = match compartido {
            Some(d) => d,
            None => DominioDma::para(f)?,
        };
        let mut est = f.estado.lock();
        est.vigente(self.id)?;
        if let Some(d) = &est.dominio {
            return Ok(d.clone());
        }
        if let Some(t) = dominio.traduccion() {
            iommu::poner_dominio(f, Some(t))?;
        }
        est.dominio = Some(dominio.clone());
        Ok(dominio)
    }

    /// `AparatoBusMaestro`.
    pub fn bus_maestro(&self, habilitar: bool) -> Result<(), Error> {
        let f = self.funcion();
        let est = f.estado.lock();
        est.vigente(self.id)?;
        if habilitar {
            if iommu::cubre(f) && est.dominio.is_none() {
                // Sin dominio el aparato está bloqueado: que pida uno antes.
                return Err(Error::EstadoIncorrecto);
            }
            f.modificar16(reg::COMANDO, 0, comando::BUS_MAESTRO);
        } else {
            f.apagar_bus_maestro();
        }
        Ok(())
    }

    /// `AparatoReiniciar`: revoca sus interrupciones, apaga el bus maestro y
    /// reinicia la función (FLR, D3 → D0 o reinicio del bus secundario);
    /// después restaura su configuración.
    pub fn reiniciar(&self) -> Result<(), Error> {
        let f = self.funcion();
        {
            let mut est = f.estado.lock();
            est.vigente(self.id)?;
            est.reiniciando = true;
            interrupcion::revocar_todas(f, &mut est);
            f.apagar_bus_maestro();
        }
        let resultado = reiniciar_funcion(f);
        f.estado.lock().reiniciando = false;
        if f.caps.sriov.is_some() {
            // El reinicio de una función física deshace sus virtuales.
            super::caliente::pedir_revision();
        }
        resultado
    }

    /// `AparatoReinicioPropio`, antes: revoca sus interrupciones, apaga el bus
    /// maestro y guarda la configuración del dispositivo entero.
    pub fn antes_de_reinicio_propio(&self) -> Result<(), Error> {
        let f = self.funcion();
        {
            let mut est = f.estado.lock();
            est.vigente(self.id)?;
            if est.propio.is_some() {
                return Err(Error::EstadoIncorrecto);
            }
            interrupcion::revocar_todas(f, &mut est);
            f.apagar_bus_maestro();
        }
        let guardado = ReinicioPropio::de(f)?;
        let mut est = f.estado.lock();
        est.vigente(self.id)?;
        est.propio = Some(guardado);
        Ok(())
    }

    /// `AparatoReinicioPropio`, después: espera a que conteste y le repone lo
    /// guardado. Si no contesta, se puede volver a pedir.
    pub fn despues_de_reinicio_propio(&self) -> Result<(), Error> {
        let f = self.funcion();
        let guardado = {
            let mut est = f.estado.lock();
            est.vigente(self.id)?;
            est.propio.take().ok_or(Error::EstadoIncorrecto)?
        };
        let r = esperar_lista(f);
        if r.is_ok() {
            guardado.reponer(f);
        } else {
            f.estado.lock().propio = Some(guardado);
        }
        r
    }
}

impl Drop for Aparato {
    /// Si nunca llegó a tener manija (o se perdió sin cerrarse), la entrega
    /// se suelta igual. Si ya se soltó, no hace nada.
    fn drop(&mut self) {
        soltar(self.funcion(), self.id);
    }
}

impl Objeto for Aparato {
    fn tipo(&self) -> TipoObjeto {
        TipoObjeto::Aparato
    }

    fn id(&self) -> u64 {
        self.id
    }

    fn senales(&self) -> &Senales {
        &self.senales
    }

    fn al_cerrar_ultima_manija(&self) {
        soltar(self.funcion(), self.id);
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

fn validar_acceso(desplazamiento: u64, ancho: u64) -> Result<(u16, u8), Error> {
    let ancho = match ancho {
        1 | 2 | 4 => ancho as u8,
        _ => return Err(Error::ArgumentoInvalido),
    };
    let registro = u16::try_from(desplazamiento).map_err(|_| Error::FueraDeRango)?;
    if registro % u16::from(ancho) != 0 {
        return Err(Error::ArgumentoInvalido);
    }
    if u32::from(registro) + u32::from(ancho) > u32::from(super::ecam::BYTES_POR_FUNCION) {
        return Err(Error::FueraDeRango);
    }
    Ok((registro, ancho))
}

/// Bits del byte `registro` de la configuración que maneja solo el núcleo.
fn bits_del_nucleo(f: &Funcion, registro: u16) -> u8 {
    let byte_de = |valor: u16, base: u16| (valor >> (8 * (registro - base))) as u8;
    match registro {
        0x04..=0x05 => byte_de(comando::DEL_NUCLEO, 0x04),
        // BAR, CardBus CIS, subsistema y ROM: direcciones fijas.
        0x10..=0x33 => 0xFF,
        _ => {
            let en = |inicio: Option<u16>, largo: u16| inicio.is_some_and(|o| registro >= o && registro < o + largo);
            if let Some(o) = f.caps.msi {
                // Control, dirección, dato, máscara y pendientes.
                let largo = match (f.caps.msi_64, f.caps.msi_mascara) {
                    (true, true) => 0x18,
                    (false, true) => 0x14,
                    (true, false) => 0x0E,
                    (false, false) => 0x0A,
                };
                if registro >= o + 2 && registro < o + largo {
                    return 0xFF;
                }
            }
            if let Some(o) = f.caps.msix
                && (registro == o + 2 || registro == o + 3)
            {
                return 0xFF;
            }
            if let Some(o) = f.caps.pcie {
                let control = o + pcie::CONTROL_APARATO;
                // Inicio de FLR (bit 15) y tamaño máximo de carga (bits 7:5),
                // que debe coincidir con el del camino.
                if registro == control {
                    return 0b1110_0000;
                }
                // El tamaño de lectura (bits 14:12) es del dueño, salvo que el
                // camino cargue más de lo que la función admite: entonces lo
                // limita el núcleo para que no le llegue una terminación mayor.
                if registro == control + 1 {
                    return if f.lectura_limitada.load(core::sync::atomic::Ordering::Relaxed) { 0b1111_0000 } else { 0b1000_0000 };
                }
            }
            // AER: estados, máscaras y severidad (0x04..0x18) y, en un puerto
            // raíz, comando y estado de errores (0x2C..0x34): los atiende el
            // núcleo (`errores_pcie`); el dueño los lee y los avisos le llegan
            // por `AparatoErrores`.
            if en(f.caps.aer.map(|o| o + 4), 0x14) || en(f.caps.aer.map(|o| o + 0x2C), 8) {
                return 0xFF;
            }
            // ACS, ATS, PRI y PASID: sus controles; SR-IOV y BAR
            // redimensionables: todo (la de BAR redimensionables tiene 4
            // bytes de cabecera y 8 por BAR).
            let largo_rbar = f.caps.bar_redimensionable.map_or(0, |o| 4 + 8 * ((f.leer32(o + 8) >> 5) & 0b111) as u16);
            if en(f.caps.acs.map(|o| o + 6), 2)
                || en(f.caps.ats.map(|o| o + 6), 2)
                || en(f.caps.pri.map(|o| o + 4), 2)
                || en(f.caps.pasid.map(|o| o + 6), 2)
                || en(f.caps.sriov, 0x40)
                || en(f.caps.bar_redimensionable, largo_rbar)
            {
                return 0xFF;
            }
            0
        }
    }
}

/// `true` si otra función que no es de este aparato tiene un BAR en
/// `[base, fin)`.
fn comparte_pagina(f: &Funcion, base: u64, fin: u64) -> bool {
    funciones().any(|g| {
        !core::ptr::eq(g, f)
            && g.bars()[..g.cantidad_bars()].iter().any(|b| {
                b.es_memoria() && b.asignado() && b.direccion < fin && base < b.direccion + b.tamano
            })
    })
}

/// Dominio de otra función entregada con la que `f` comparte DeviceID.
fn dominio_de_alias(f: &Funcion) -> Option<Arc<DominioDma>> {
    funciones().filter(|g| g.grupo == f.grupo).find_map(|otra| {
        if core::ptr::eq(otra, f) {
            return None;
        }
        let comparten = otra.id_solicitante == f.id_solicitante
            || otra.direccion.id_aparato() == f.id_solicitante
            || otra.id_solicitante == f.direccion.id_aparato();
        if !comparten {
            return None;
        }
        otra.estado.lock().dominio.clone()
    })
}

/// `AparatoObtener`: entrega la función `indice` a `proceso`.
pub(crate) fn entregar(indice: usize, proceso: &Arc<Proceso>) -> Result<Arc<Aparato>, Error> {
    let f = funcion(indice).ok_or(Error::NoEncontrado)?;
    if f.del_sistema {
        return Err(Error::SinDerechos);
    }
    let g = grupo(f.grupo).ok_or(Error::Interno)?;
    let id = nuevo_id();
    let reiniciar = {
        let mut dueno = g.dueno.lock();
        if dueno.entregadas > 0 && dueno.proceso != proceso.id() {
            return Err(Error::Ocupado);
        }
        let mut est = f.estado.lock();
        if est.retirado || f.ida() {
            return Err(Error::NoEncontrado);
        }
        if est.entregado || est.reiniciando || est.saliendo {
            return Err(Error::Ocupado);
        }
        if est.bar_viva() {
            // Alguien sigue teniendo mapeados sus registros.
            return Err(Error::Ocupado);
        }
        est.entregado = true;
        est.reiniciando = est.sucio;
        est.proceso = proceso.id();
        est.aparato = id;
        dueno.proceso = proceso.id();
        dueno.entregadas += 1;
        est.sucio
    };
    if reiniciar {
        // El dueño anterior se fue con el aparato reiniciándose solo.
        let propio = f.estado.lock().propio.take();
        if let Some(guardado) = propio {
            dormir_ns(ESPERA_REINICIO_NS);
            if esperar_lista(f).is_ok() {
                guardado.reponer(f);
            }
        }
        let resultado = reiniciar_funcion(f);
        if f.caps.sriov.is_some() {
            // El reinicio de una función física deshace sus virtuales.
            super::caliente::pedir_revision();
        }
        let mut est = f.estado.lock();
        est.reiniciando = false;
        match resultado {
            Ok(()) => est.sucio = false,
            Err(Error::NoSoportado) => {
                crate::aviso!(
                    "aparatos: {} no tiene cómo reiniciarse; se entrega como lo dejó su dueño anterior",
                    f.direccion
                );
                est.sucio = false;
            }
            Err(e) => {
                est.entregado = false;
                drop(est);
                g.dueno.lock().entregadas -= 1;
                return Err(e);
            }
        }
    }
    // Decodificación de sus BAR, sin bus maestro ni INTx hasta que se pidan.
    f.modificar16(
        reg::COMANDO,
        comando::BUS_MAESTRO | comando::ES | comando::MEMORIA,
        f.decodificacion_necesaria() | comando::SIN_INTX,
    );
    crate::info!("aparatos: {} entregado al proceso {}", f.direccion, proceso.id());
    let aparato = Arc::new(Aparato { id, senales: Senales::new(0), indice });
    {
        let mut est = f.estado.lock();
        if est.aparato == id {
            est.objeto = Some(Arc::downgrade(&aparato));
        }
    }
    presencia::avisar(evento_aparato::ENTREGADO, f.direccion, ids(f), 0, proceso.id());
    Ok(aparato)
}

/// Identificadores de la función como en los avisos.
fn ids(f: &Funcion) -> u32 {
    u32::from(f.fabricante) | (u32::from(f.aparato) << 16)
}

/// Suelta la entrega `aparato` de la función (al cerrarse la última manija
/// de su `Aparato`). No duerme.
fn soltar(f: &'static Funcion, aparato: u64) {
    let (puertos, dominio, proceso) = {
        let mut est = f.estado.lock();
        if !est.entregado || est.aparato != aparato {
            return;
        }
        f.apagar_bus_maestro();
        interrupcion::revocar_todas(f, &mut est);
        est.entregado = false;
        est.sucio = true;
        est.objeto = None;
        est.pide_despertar = false;
        (core::mem::take(&mut est.puertos), est.dominio.take(), est.proceso)
    };
    // La entrada de la IOMMU vuelve a lo de arranque, o al dominio de otra
    // función entregada que la IOMMU ve con el mismo DeviceID. Mientras tanto
    // el dominio viejo sigue vivo (se tiene su referencia) y el bus maestro
    // está apagado.
    // De una función ida ya se encargó `caliente`: su DeviceID es de otra.
    if !f.ida() && dominio.as_ref().is_some_and(|d| d.traduccion().is_some()) {
        let otro = if f.comparte_solicitante() { dominio_de_alias(f) } else { None };
        if let Err(e) = iommu::poner_dominio(f, otro.as_ref().and_then(|d| d.traduccion())) {
            crate::error!(
                "aparatos: no se confirmó el cambio de {} en la IOMMU al soltarlo ({:?}); su bus maestro queda apagado",
                f.direccion,
                e
            );
        }
    }
    // Si era la última referencia, el dominio invalida en la IOMMU antes de
    // liberar sus tablas.
    drop(dominio);
    for p in &puertos {
        if let Some(vivo) = p.proceso.upgrade() {
            let _ = vivo.fijar_puertos(p.inicio, p.cantidad, false);
        }
        puertos::soltar(p.id_proceso, p.inicio, p.cantidad);
    }
    if let Some(g) = grupo(f.grupo) {
        let mut dueno = g.dueno.lock();
        dueno.entregadas = dueno.entregadas.saturating_sub(1);
    }
    crate::info!("aparatos: {} soltado por el proceso {}", f.direccion, proceso);
    if !f.ida() {
        presencia::avisar(evento_aparato::SOLTADO, f.direccion, ids(f), 0, proceso);
    }
    super::caliente::soltada(f);
}

/// Otro aparato va a ocupar el lugar de `f` (o su función virtual se deshizo):
/// corta todo lo que la unía al hardware. Quien la tenga conserva su manija,
/// que ya solo da errores, y su BAR mapeado, que nadie más recibe mientras lo
/// tenga. No duerme.
pub(super) fn desligar(f: &'static Funcion) {
    let (dominio, objeto) = {
        let mut est = f.estado.lock();
        est.retirado = true;
        est.propio = None;
        // Desde aquí ningún acceso suyo llega al bus: en su dirección puede
        // responder ya el aparato nuevo.
        f.marcar_ida(true);
        interrupcion::revocar_todas(f, &mut est);
        (est.dominio.take(), est.objeto.as_ref().and_then(Weak::upgrade))
    };
    if dominio.as_ref().is_some_and(|d| d.traduccion().is_some())
        && let Err(e) = iommu::poner_dominio(f, None)
    {
        crate::error!("aparatos: no se confirmó en la IOMMU el retiro de {} ({:?})", f.direccion, e);
    }
    if let Err(e) = iommu::quitar_funcion(f) {
        crate::error!("aparatos: no se confirmó en la IOMMU el bloqueo de {} ({:?})", f.direccion, e);
    }
    drop(dominio);
    if let Some(a) = objeto {
        a.senales().activar(comun::llamadas::senales::RETIRADO);
    }
}

// --- Reinicio ----------------------------------------------------------------------------

/// Configuración que un reinicio borra (también la que se guarda al arrancar
/// o al repartirle recursos, para una función que vuelve).
pub(super) struct ConfigGuardada {
    cabecera: [u32; 16],
    control_aparato: u16,
    control_enlace: u16,
    control_aparato_2: u16,
    /// Control de cada BAR redimensionable (en el orden de la capacidad).
    tamanos: [u32; 6],
}

impl ConfigGuardada {
    pub(super) fn de(f: &Funcion) -> ConfigGuardada {
        let mut cabecera = [0u32; 16];
        for (i, c) in cabecera.iter_mut().enumerate() {
            *c = f.leer32(4 * i as u16);
        }
        let (control_aparato, control_enlace, control_aparato_2) = match f.caps.pcie {
            Some(o) => (
                f.leer16(o + pcie::CONTROL_APARATO),
                f.leer16(o + pcie::CONTROL_ENLACE),
                f.leer16(o + pcie::CONTROL_APARATO_2),
            ),
            None => (0, 0, 0),
        };
        ConfigGuardada {
            cabecera,
            control_aparato,
            control_enlace,
            control_aparato_2,
            tamanos: super::redimension::leer_tamanos(f),
        }
    }

    pub(super) fn control_aparato_2(&self) -> u16 {
        self.control_aparato_2
    }

    /// Las ventanas de un puente (registros 0x1C, 0x20 a 0x30) son las guardadas.
    pub(super) fn misma_ventana(&self, f: &Funcion) -> bool {
        // La mitad alta de 0x1C es el estado secundario.
        (f.leer32(0x1C) ^ self.cabecera[7]) & 0xFFFF == 0 && (8..=12).all(|i| f.leer32(4 * i as u16) == self.cabecera[i])
    }

    /// Vuelve a escribir BAR, ROM, línea de caché, latencia, línea de
    /// interrupción y controles PCIe; el comando al final.
    pub(super) fn restaurar(&self, f: &Funcion) {
        // El tamaño de los BAR redimensionables va antes que su dirección.
        super::redimension::reponer_tamanos(f, &self.tamanos);
        for i in 4..16usize {
            f.escribir32(4 * i as u16, self.cabecera[i]);
        }
        f.escribir8(reg::LINEA_CACHE, self.cabecera[3] as u8);
        f.escribir8(reg::LINEA_CACHE + 1, (self.cabecera[3] >> 8) as u8);
        if let Some(o) = f.caps.pcie {
            f.escribir16(o + pcie::CONTROL_APARATO, self.control_aparato & !pcie::INICIAR_FLR);
            f.escribir16(o + pcie::CONTROL_APARATO_2, self.control_aparato_2);
            f.escribir16(o + pcie::CONTROL_ENLACE, self.control_enlace);
        }
        grupos::habilitar_acs(core::slice::from_ref(f));
        // El comando como estaba, con el INTx apagado: sus interrupciones se
        // revocaron antes del reinicio. (Quien reinicia ya apagó el bus
        // maestro antes de guardar.)
        f.modificar16(reg::COMANDO, !0, self.cabecera[1] as u16 | comando::SIN_INTX);
    }
}

/// Lo que se le repone a un dispositivo que se reinició con sus propios
/// registros: su función y las demás que lo componen (el sonido de una gráfica),
/// que pierden lo mismo.
struct ReinicioPropio {
    propia: ConfigGuardada,
    otras: Vec<(&'static Funcion, ConfigGuardada, [u32; PALABRAS_MSI])>,
}

/// La capacidad MSI más larga: 64 bits con máscara.
const PALABRAS_MSI: usize = 6;

impl ReinicioPropio {
    fn de(f: &'static Funcion) -> Result<ReinicioPropio, Error> {
        let d = &f.direccion;
        let mut otras = Vec::new();
        for g in funciones() {
            let e = &g.direccion;
            let mismo = (e.segmento, e.bus, e.dispositivo) == (d.segmento, d.bus, d.dispositivo) && e.funcion != d.funcion;
            if mismo && !g.ida() && responde(g) {
                otras.try_reserve(1).map_err(|_| Error::SinMemoria)?;
                otras.push((g, ConfigGuardada::de(g), leer_msi(g)));
            }
        }
        Ok(ReinicioPropio { propia: ConfigGuardada::de(f), otras })
    }

    fn reponer(&self, f: &Funcion) {
        self.propia.restaurar(f);
        for (g, guardada, msi) in &self.otras {
            if g.ida() || !responde(g) {
                continue;
            }
            guardada.restaurar(g);
            // Sus interrupciones no se revocaron: sigue con las que tenía.
            for i in (0..palabras_msi(g)).rev() {
                if let Some(o) = g.caps.msi {
                    g.escribir32(o + 4 * i as u16, msi[i]);
                }
            }
            g.modificar16(reg::COMANDO, !0, guardada.cabecera[1] as u16);
        }
    }
}

/// Las palabras de la capacidad MSI que se guardan.
fn palabras_msi(f: &Funcion) -> usize {
    match (f.caps.msi, f.caps.msi_64, f.caps.msi_mascara) {
        (None, _, _) => 0,
        (_, true, true) => 6,
        (_, false, true) => 5,
        (_, true, false) => 4,
        (_, false, false) => 3,
    }
}

fn leer_msi(f: &Funcion) -> [u32; PALABRAS_MSI] {
    let mut palabras = [0; PALABRAS_MSI];
    if let Some(o) = f.caps.msi {
        for (i, p) in palabras.iter_mut().enumerate().take(palabras_msi(f)) {
            *p = f.leer32(o + 4 * i as u16);
        }
    }
    palabras
}

/// La función contesta a la configuración. Una función virtual lee todo unos
/// en su fabricante por especificación: se mira su clase, que copia de la física.
pub(super) fn responde(f: &Funcion) -> bool {
    if f.virtual_de.is_some() { f.leer32(reg::REVISION) != u32::MAX } else { !matches!(f.leer16(reg::FABRICANTE), 0xFFFF | 0x0001) }
}

/// Antes de un `_RST` de ACPI (ACPI 6.5, 7.3.25): la función PCI que describe
/// el aparato `ruta`, con su configuración guardada. `None` si no describe
/// ninguna; `Ocupado` si es de otro proceso.
pub(super) fn antes_de_reiniciar(ruta: &str, proceso: u64) -> Result<Option<(&'static Funcion, ConfigGuardada)>, Error> {
    let lista = crate::acpi::aml::aparatos()?;
    let Some(info) = lista.iter().find(|i| i.ruta() == ruta && i.tiene & comun::aparatos_acpi::tiene::PCI != 0) else {
        return Ok(None);
    };
    let funcion = funciones().find(|f| {
        let d = &f.direccion;
        info.funcion_pci
            == u64::from(d.segmento) << 16 | u64::from(d.bus) << 8 | u64::from(d.dispositivo) << 3 | u64::from(d.funcion)
    });
    let Some(f) = funcion else { return Ok(None) };
    {
        let mut est = f.estado.lock();
        if (est.entregado && est.proceso != proceso) || est.reiniciando {
            return Err(Error::Ocupado);
        }
        // Que nadie la tome a medias.
        est.reiniciando = true;
    }
    Ok(Some((f, ConfigGuardada::de(f))))
}

/// Después del `_RST`: se espera a que responda y se le repone lo guardado.
pub(super) fn despues_de_reiniciar(f: &'static Funcion, guardada: &ConfigGuardada) -> Result<(), Error> {
    dormir_ns(ESPERA_REINICIO_NS);
    let r = esperar_lista(f);
    if r.is_ok() {
        guardada.restaurar(f);
    }
    f.estado.lock().reiniciando = false;
    r
}

/// Espera a que la función vuelva a responder a la configuración.
fn esperar_lista(f: &Funcion) -> Result<(), Error> {
    let mut esperado = 0;
    while !responde(f) {
        if esperado >= PLAZO_LISTO_NS {
            crate::error!("aparatos: {} no volvió a responder después del reinicio", f.direccion);
            return Err(Error::Hardware);
        }
        dormir_ns(10_000_000);
        esperado += 10_000_000;
    }
    Ok(())
}

/// Reinicia la función con lo que admita y restaura su configuración.
/// Duerme. `NoSoportado` si no hay forma de reiniciarla sola.
fn reiniciar_funcion(f: &'static Funcion) -> Result<(), Error> {
    if let Some(o) = f.caps.pcie
        && f.caps.flr
    {
        let guardada = ConfigGuardada::de(f);
        f.apagar_bus_maestro();
        // Se espera (hasta 100 ms) a que terminen sus transacciones.
        let mut esperado = 0;
        while f.leer16(o + pcie::ESTADO_APARATO) & pcie::PENDIENTES != 0 && esperado < ESPERA_REINICIO_NS {
            dormir_ns(10_000_000);
            esperado += 10_000_000;
        }
        f.modificar16(o + pcie::CONTROL_APARATO, 0, pcie::INICIAR_FLR);
        dormir_ns(ESPERA_REINICIO_NS);
        esperar_lista(f)?;
        guardada.restaurar(f);
        return Ok(());
    }
    if let Some(o) = f.caps.pm
        && !f.caps.pm_sin_reinicio_suave
    {
        let guardada = ConfigGuardada::de(f);
        let control = o + pm::CONTROL;
        f.apagar_bus_maestro();
        f.modificar16(control, pm::ESTADO_ENERGIA, pm::D3_CALIENTE);
        dormir_ns(ESPERA_ENERGIA_NS);
        f.modificar16(control, pm::ESTADO_ENERGIA, pm::D0);
        dormir_ns(ESPERA_ENERGIA_NS);
        esperar_lista(f)?;
        guardada.restaurar(f);
        return Ok(());
    }
    reiniciar_bus(f)
}

/// Reinicio del bus secundario del puente del que cuelga la función. Solo si
/// lo demás que cuelga de ese puente no es un puente y está sin entregar o
/// entregado al mismo proceso; a esas funciones también se les revocan las
/// interrupciones y se les restaura la configuración.
fn reiniciar_bus(f: &'static Funcion) -> Result<(), Error> {
    let padre = f.padre.ok_or(Error::NoSoportado)?;
    let p = funcion(padre).ok_or(Error::NoSoportado)?;
    let dueno = f.estado.lock().proceso;
    let mut debajo: Vec<&'static Funcion> = Vec::new();
    for g in funciones() {
        if desciende_de(g.indice, padre) {
            debajo.try_reserve(1).map_err(|_| Error::SinMemoria)?;
            debajo.push(g);
        }
    }
    // Las demás quedan marcadas en reinicio: nadie las toma mientras tanto.
    let mut marcadas: Vec<&'static Funcion> = Vec::new();
    marcadas.try_reserve(debajo.len()).map_err(|_| Error::SinMemoria)?;
    let mut admitido = true;
    for &g in &debajo {
        if core::ptr::eq(g, f) {
            continue;
        }
        let mut est = g.estado.lock();
        if g.es_puente() || est.reiniciando || (est.entregado && est.proceso != dueno) {
            admitido = false;
            break;
        }
        est.reiniciando = true;
        if est.entregado {
            interrupcion::revocar_todas(g, &mut est);
        }
        g.apagar_bus_maestro();
        marcadas.push(g);
    }
    let resultado = if admitido {
        let guardadas: Vec<ConfigGuardada> = debajo.iter().map(|g| ConfigGuardada::de(g)).collect();
        p.modificar16(reg::CONTROL_PUENTE, 0, control_puente::REINICIO_SECUNDARIO);
        dormir_ns(2_000_000);
        p.modificar16(reg::CONTROL_PUENTE, control_puente::REINICIO_SECUNDARIO, 0);
        dormir_ns(ESPERA_REINICIO_NS);
        let mut resultado = Ok(());
        for (g, guardada) in debajo.iter().zip(&guardadas) {
            match esperar_lista(g) {
                Ok(()) => guardada.restaurar(g),
                Err(e) => resultado = Err(e),
            }
        }
        resultado
    } else {
        Err(Error::NoSoportado)
    };
    for g in marcadas {
        g.estado.lock().reiniciando = false;
    }
    resultado
}

pub(super) fn desciende_de(mut i: usize, ancestro: usize) -> bool {
    while let Some(f) = funcion(i) {
        match f.padre {
            Some(p) if p == ancestro => return true,
            Some(p) => i = p,
            None => return false,
        }
    }
    false
}
