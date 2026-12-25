//! Conexión en caliente: lo que aparece y lo que se va después del arranque.
//!
//! Un hilo del núcleo («aparatos») mira las ranuras y las funciones del
//! registro; cuando algo aparece lo enumera, le reparte números de bus,
//! ventanas y BAR, lo pone en su unidad de IOMMU y en su grupo, y lo publica:
//! desde ahí se entrega con `AparatoObtener` como cualquiera. Cada cambio se
//! avisa (`presencia::avisar`); qué manejador lo toma es de modo usuario.
//!
//! # Qué pasa con cada cosa
//! - **Deja de responder**: queda retirada y su dueño ve `RETIRADO`. Si vuelve
//!   la misma (mismos identificadores, revisión, subsistema y número de serie),
//!   se le repone su configuración y sigue siendo de quien era.
//! - **Aparece otra en su lugar**: la retirada (y todo lo que colgaba del mismo
//!   puente y seguía retirado) sale del registro (`aparato::desligar`) y la
//!   nueva se enumera.
//! - **Expulsión pedida** (botón, firmware o `AparatoRanura`): se avisa a los
//!   dueños, se espera a que suelten y recién entonces se corta la energía. Si
//!   no sueltan en el plazo, se cancela, salvo que se haya pedido forzar.
//! - **Enlace cortado por un error fatal (DPC)**: se libera el puerto y lo de
//!   abajo se da por retirado y vuelto: perdió su configuración.
//!
//! Lo que el firmware dejó funcionando no se mueve nunca: los puentes del
//! arranque solo pueden recibir más buses o más ventana.
//!
//! # Cuándo se revisa
//! Cada segundo si hay ranuras PCIe con conexión en caliente (y con su
//! interrupción, si la tienen); al notificar ACPI; al despertar de S3, y cuando
//! alguien lo pide (`pedir_revision`).
//!
//! # Orden de candados
//! `TOPOLOGIA` es un cerrojo: se toma en un hilo sin ningún candado giratorio
//! tomado, y antes que el estado de una función. Con ella tomada no se espera a
//! ningún programa (las esperas a que suelten se hacen sin ella).

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use comun::llamadas::{
    Error, InfoRanura, PLAZO_INFINITO, RANURA_FORZAR, clase_ranura, estado_ranura, evento_aparato, operacion_ranura, senales,
};

use super::aparato::{Aparato, desligar, desciende_de, responde};
use super::pci::{Direccion, Funcion, Identidad, comando, pcie, reg};
use super::ranuras::{self, DeAcpi, Nativa, Tipo};
use super::registro::{self, Vista};
use super::reparto::{self, Reparto, leer_direccion_bar};
use super::{
    aspm, ecam, enumeracion, errores_pcie, es_del_sistema, firmware, funcion, funciones, grupos, interrupcion, iommu,
    presencia, registrar,
};
use crate::acpi::aml;
use crate::sinc::{Candado, Cerrojo, GuardaCerrojo};
use crate::tareas::espera::{ColaEspera, Interrumpible, dormir_ns};

/// Periodo de revisión con ranuras PCIe, y mientras algo está a medias.
const PERIODO_NS: i64 = 1_000_000_000;
const PERIODO_CORTO_NS: i64 = 200_000_000;
/// Revisiones en las que se busca lo que apareció en una ranura.
const INTENTOS: u8 = 10;
/// Tiempo para arrepentirse después de pulsar el botón de la ranura.
const ESPERA_BOTON_NS: i64 = 5_000_000_000;
/// Lo que se espera a los dueños cuando la expulsión la pide el botón o el
/// firmware, y lo más que puede pedir un programa.
const PLAZO_EXPULSION_NS: i64 = 30_000_000_000;
const PLAZO_MAXIMO_NS: i64 = 60_000_000_000;
const PASO_EXPULSION_NS: u64 = 20_000_000;
/// Números de bus que se buscan para una ranura con un puente.
const BUSES_POR_RANURA: u16 = 8;

/// `_OSC` de PCI. Soporte: configuración extendida, segmentos, MSI (lo mismo
/// que declara `errores_pcie`) y recuperación por DPC. Control: conexión en
/// caliente nativa, AER, capacidad PCIe y DPC.
mod osc {
    pub const SOPORTE: u32 = (1 << 0) | (1 << 3) | (1 << 4);
    pub const SOPORTE_DPC: u32 = 1 << 7;
    pub const CALIENTE: u32 = 1 << 0;
    pub const AER: u32 = 1 << 3;
    pub const CAP_PCIE: u32 = 1 << 4;
    pub const DPC: u32 = 1 << 7;
}

/// Eventos y estados de `_OST`.
mod ost {
    pub const PEDIDO_FIRMWARE: u64 = 3;
    pub const PEDIDO_SISTEMA: u64 = 0x103;
    pub const EXITO: u64 = 0;
    pub const FALLO: u64 = 1;
    pub const NO_ADMITIDO: u64 = 0x80;
    pub const EN_USO: u64 = 0x81;
}

/// Notificaciones de ACPI que atiende esta pieza.
mod notificacion_acpi {
    pub const REVISAR_BUS: u8 = 0;
    pub const REVISAR_APARATO: u8 = 1;
    pub const EXPULSION: u8 = 3;
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Origen {
    Boton,
    Firmware,
    Llamada,
}

#[derive(Clone, Copy)]
struct Expulsion {
    vence: i64,
    origen: Origen,
    forzar: bool,
    /// Suelta la tarjeta (interbloqueo, `_EJ0`) además de cortar la energía.
    soltar: bool,
}

struct Ranura {
    tipo: Tipo,
    /// Lo último visto.
    tarjeta: bool,
    enlace: bool,
    /// Se apagó por pedido: no se usa hasta encenderla o cambiar la tarjeta.
    retenida: bool,
    falla: bool,
    /// Revisiones que quedan para buscar lo que apareció.
    explorar: u8,
    /// Hay que volver a preguntarle al firmware (las de ACPI no se sondean).
    mirar: bool,
    /// Se pulsó el botón: cuándo se hace lo que pide.
    boton: Option<i64>,
    expulsion: Option<Expulsion>,
}

/// Lo que cambia con la topología. Quien la tiene es el único que publica,
/// retira, reparte recursos o manda en las ranuras.
pub(super) struct Topologia {
    ranuras: Vec<Ranura>,
    /// Funciones que responden y no se pudieron registrar (ya avisadas).
    desconocidas: BTreeMap<Direccion, u32>,
    /// Buses sin ranura en los que puede haber algo nuevo.
    buses: Vec<(u16, u8, Option<usize>)>,
}

static TOPOLOGIA: Cerrojo<Topologia> =
    Cerrojo::new(Topologia { ranuras: Vec::new(), desconocidas: BTreeMap::new(), buses: Vec::new() });
static NOTIFICADAS: Candado<Vec<(String, u8)>> = Candado::new(Vec::new());
static REVISAR: AtomicBool = AtomicBool::new(false);
static CONTROL_LISTO: AtomicBool = AtomicBool::new(false);
static DESPERTO: AtomicBool = AtomicBool::new(false);
/// Alguna ranura usa la interrupción de su puerto.
static HAY_NATIVAS: AtomicBool = AtomicBool::new(false);
static HAY_EXPULSION: AtomicBool = AtomicBool::new(false);
/// Quedó algún BAR de memoria sin lugar.
static FALTAN: AtomicBool = AtomicBool::new(false);
/// Revisiones de más después de un cambio, aunque no haya ranuras que sondear.
static REPETIR: AtomicU32 = AtomicU32::new(0);
static TRABAJO: ColaEspera = ColaEspera::nueva();

static PARTICIPANTE: crate::energia::Participante = crate::energia::Participante {
    nombre: "conexión en caliente",
    antes_de_suspender: || Ok(()),
    al_despertar: || {
        reponer_tardias();
        DESPERTO.store(true, Ordering::Release);
        pedir_revision();
        Ok(())
    },
};

/// Toma la topología. Duerme.
pub(super) fn tomar() -> GuardaCerrojo<'static, Topologia> {
    TOPOLOGIA.lock()
}

/// Pide una revisión al hilo «aparatos» (desde cualquier contexto).
pub fn pedir_revision() {
    REVISAR.store(true, Ordering::Release);
    TRABAJO.despertar_todos();
}

/// Llegó una interrupción de un puerto PCIe: puede ser de una ranura.
pub(super) fn interrupcion() {
    if HAY_NATIVAS.load(Ordering::Acquire) {
        pedir_revision();
    }
}

/// `errores_pcie` ya pidió su parte del control: se puede pedir el resto.
pub(super) fn control_listo() {
    CONTROL_LISTO.store(true, Ordering::Release);
    pedir_revision();
}

/// Se soltó una función: puede haber una expulsión esperándola o un BAR que
/// ahora tiene lugar. No duerme.
pub(super) fn soltada(f: &Funcion) {
    if f.ida() || HAY_EXPULSION.load(Ordering::Acquire) || FALTAN.load(Ordering::Acquire) {
        pedir_revision();
    }
}

/// ACPI notificó `valor` (revisar bus, revisar aparato o expulsión) sobre el
/// objeto `ruta`. La atiende el hilo «aparatos». No duerme.
pub fn notificacion(ruta: &str, valor: u8) {
    let ruta = String::from(ruta);
    {
        let mut cola = NOTIFICADAS.lock();
        if !cola.iter().any(|(r, v)| *v == valor && *r == ruta) {
            cola.push((ruta, valor));
        }
    }
    pedir_revision();
}

/// El enlace de ese puerto está cortado o sin nada: reiniciarlo no sirve.
pub(super) fn enlace_cortado(p: &Funcion) -> bool {
    ranuras::enlace_cortado(p)
}

/// Arranca el hilo «aparatos» (al final de `aparatos::iniciar`).
pub(super) fn iniciar() -> Result<(), Error> {
    if let Err(e) = crate::energia::registrar_participante(&PARTICIPANTE) {
        crate::aviso!("aparatos: la conexión en caliente quedó sin registro para S3 ({:?})", e);
    }
    crate::tareas::hilo_del_nucleo("aparatos", hilo, 0)?;
    Ok(())
}

fn hilo(_dato: usize) {
    let _ = TRABAJO.esperar_mientras(|| !CONTROL_LISTO.load(Ordering::Acquire), PLAZO_INFINITO, Interrumpible::No);
    preparar(&mut tomar());
    let mut plazo = 0;
    loop {
        let _ = TRABAJO.esperar_mientras(|| !REVISAR.load(Ordering::Acquire), plazo, Interrumpible::No);
        REVISAR.store(false, Ordering::Release);
        plazo = match revisar(&mut tomar()) {
            Some(ns) => crate::reloj::monotonico().saturating_add(ns),
            None => PLAZO_INFINITO,
        };
    }
}

// --- Inicio ------------------------------------------------------------------------------

/// Busca las ranuras, pide su control y reparte los BAR que el arranque dejó
/// sin asignar.
fn preparar(t: &mut Topologia) {
    for f in funciones() {
        agregar_ranura(t, f);
    }
    ranuras_acpi(t);
    let nativas = t.ranuras.iter().filter(|r| r.tipo.nativa().is_some()).count();
    crate::info!(
        "aparatos: vigilancia de presencia lista ({} ranuras PCIe con conexión en caliente, {} de ACPI; {})",
        nativas,
        t.ranuras.len() - nativas,
        if nativas > 0 { "revisión cada segundo" } else { "revisión solo a pedido" }
    );
    repartir_pendientes();
}

/// Anota la ranura de un puerto, si la tiene, y toma su control.
fn agregar_ranura(t: &mut Topologia, f: &'static Funcion) {
    if t.ranuras.iter().any(|r| r.tipo.nativa().is_some_and(|n| n.puerto.indice == f.indice)) {
        return;
    }
    let Some(mut n) = Nativa::nueva(f) else { return };
    let (control, dpc) = pedir_control(f);
    if control {
        n.tomar_control(dpc);
    }
    let mut tipo = Tipo::Nativa(n);
    let Some(l) = tipo.leer() else { return };
    let encendida = tipo.nativa().is_none_or(Nativa::encendida);
    crate::info!(
        "aparatos: ranura con conexión en caliente en {} (número {}): {}, enlace {}, {}",
        f.direccion,
        tipo.nativa().map_or(0, Nativa::numero),
        if l.tarjeta { "con tarjeta" } else { "vacía" },
        if l.enlace { "activo" } else { "caído" },
        match (control, dpc) {
            (true, true) => "manejada por el núcleo, con contención de errores",
            (true, false) => "manejada por el núcleo",
            _ => "el firmware no cedió su control: solo se observa",
        }
    );
    t.ranuras.push(Ranura {
        tipo,
        tarjeta: l.tarjeta,
        enlace: l.enlace,
        // Una tarjeta sin energía desde el arranque la dejó así el firmware.
        retenida: l.tarjeta && !encendida,
        falla: false,
        explorar: INTENTOS,
        mirar: false,
        boton: None,
        expulsion: None,
    });
    HAY_NATIVAS.store(true, Ordering::Release);
}

/// Pide al firmware el control de las ranuras del puente del anfitrión de `f`
/// (y de DPC, si el puerto lo tiene), sumado a lo que ya había cedido.
/// Devuelve (ranuras, DPC).
fn pedir_control(f: &Funcion) -> (bool, bool) {
    let mut raiz = f.direccion;
    let mut actual = f.padre;
    while let Some(p) = actual.and_then(funcion) {
        raiz = p.direccion;
        actual = p.padre;
    }
    let previo = errores_pcie::control_concedido(raiz.segmento, raiz.bus);
    let puentes = aml::puentes_raiz();
    let Some(p) = puentes.iter().find(|p| (p.segmento, p.bus) == (raiz.segmento, raiz.bus)) else {
        crate::aviso!("aparatos: el bus raíz de {} no tiene puente del anfitrión en ACPI; su ranura solo se observa", f.direccion);
        return (false, false);
    };
    let base = previo | osc::CALIENTE | osc::CAP_PCIE;
    let con_dpc = f.caps.dpc.is_some() && previo & osc::AER != 0;
    let intentos = [(con_dpc, osc::SOPORTE | osc::SOPORTE_DPC, base | osc::DPC), (true, osc::SOPORTE, base)];
    for (k, &(hacer, soporte, control)) in intentos.iter().enumerate() {
        if !hacer {
            continue;
        }
        match aml::osc_pcie(&p.ruta, soporte, control) {
            Ok(aml::ControlOsc::Concedido(c)) if c & control == control => return (true, k == 0),
            Ok(aml::ControlOsc::Concedido(c)) => crate::info!(
                "aparatos: {} no cedió todo el control de las ranuras (pedido {:#x}, concedido {:#x})",
                p.ruta,
                control,
                c
            ),
            Ok(aml::ControlOsc::Rechazado(e)) => {
                crate::aviso!("aparatos: el _OSC de {} devolvió error {:#x} al pedir las ranuras", p.ruta, e);
            }
            Ok(aml::ControlOsc::SinOsc) => {
                crate::aviso!("aparatos: {} no tiene _OSC: el firmware no cede sus ranuras", p.ruta);
                break;
            }
            Err(e) => crate::error!("aparatos: el _OSC de {} falló: {}", p.ruta, e),
        }
    }
    (false, false)
}

/// Lugar de un objeto de ACPI en el árbol PCI.
struct Lugar {
    segmento: u16,
    bus: u8,
    padre: Option<usize>,
    dispositivo: u8,
    funcion: Option<u8>,
}

/// Sigue los `_ADR` desde el puente del anfitrión hasta `ruta`. `None` si no
/// es de PCI o cuelga de un puente que no se conoce.
fn resolver(raices: &[aml::PuenteRaiz], ruta: &str) -> Option<Lugar> {
    let raiz = raices
        .iter()
        .filter(|r| ruta.strip_prefix(r.ruta.as_str()).is_some_and(|x| x.starts_with('.')))
        .max_by_key(|r| r.ruta.len())?;
    let resto = ruta.strip_prefix(raiz.ruta.as_str())?.strip_prefix('.')?;
    let mut lugar: Option<Lugar> = None;
    let mut acumulada = raiz.ruta.clone();
    for parte in resto.split('.') {
        acumulada.push('.');
        acumulada.push_str(parte);
        let (bus, padre) = match &lugar {
            None => (raiz.bus, None),
            Some(l) => {
                let p = registro::en(Direccion::nueva(l.segmento, l.bus, l.dispositivo, l.funcion?))?;
                (p.buses_puente()?.0, Some(p.indice))
            }
        };
        let adr = aml::evaluar(&format!("{}._ADR", acumulada), &[]).ok()?.como_entero()?;
        let dispositivo = u8::try_from(adr >> 16).ok().filter(|&d| d < 32)?;
        let funcion = match adr & 0xFFFF {
            0xFFFF => None,
            n if n < 8 => Some(n as u8),
            _ => return None,
        };
        lugar = Some(Lugar { segmento: raiz.segmento, bus, padre, dispositivo, funcion });
    }
    lugar
}

/// Aparatos de PCI con `_EJ0` que no van en una ranura que ya maneja el núcleo.
fn ranuras_acpi(t: &mut Topologia) {
    let mut rutas: Vec<String> = Vec::new();
    aml::recorrer(|ruta, _| rutas.extend(ruta.strip_suffix("._EJ0").map(String::from)));
    if rutas.is_empty() {
        return;
    }
    let raices = aml::puentes_raiz();
    for ruta in rutas {
        if t.ranuras.iter().any(|r| matches!(&r.tipo, Tipo::Acpi(a) if a.ruta == ruta)) {
            continue;
        }
        let Some(l) = resolver(&raices, &ruta) else { continue };
        if t.ranuras.iter().any(|r| r.tipo.nativa().is_some_and(|n| n.control && Some(n.puerto.indice) == l.padre)) {
            continue;
        }
        let tipo = Tipo::Acpi(DeAcpi {
            ruta,
            segmento: l.segmento,
            bus: l.bus,
            padre: l.padre,
            dispositivo: l.dispositivo,
            funcion: l.funcion,
        });
        let tarjeta = funciones().any(|f| tipo.contiene(f));
        t.ranuras.push(Ranura {
            tipo,
            tarjeta,
            enlace: tarjeta,
            retenida: false,
            falla: false,
            explorar: 0,
            mirar: false,
            boton: None,
            expulsion: None,
        });
    }
}

// --- Revisión ---------------------------------------------------------------------------

/// Una vuelta. Devuelve en cuánto hace falta la siguiente si nadie la pide.
fn revisar(t: &mut Topologia) -> Option<i64> {
    if DESPERTO.swap(false, Ordering::AcqRel) {
        al_despertar(t);
    }
    atender_notificadas(t);
    for i in 0..t.ranuras.len() {
        revisar_ranura(t, i);
    }
    revisar_funciones(t);
    for i in 0..t.ranuras.len() {
        explorar_ranura(t, i);
    }
    for (segmento, bus, padre) in core::mem::take(&mut t.buses) {
        explorar(t, segmento, bus, padre);
    }
    revisar_desconocidas(t);
    if FALTAN.load(Ordering::Acquire) {
        repartir_pendientes();
    }
    HAY_EXPULSION.store(t.ranuras.iter().any(|r| r.expulsion.is_some()), Ordering::Release);
    let a_medias = t.ranuras.iter().any(|r| r.boton.is_some() || r.expulsion.is_some_and(|e| e.origen != Origen::Llamada));
    if a_medias {
        return Some(PERIODO_CORTO_NS);
    }
    let quedan = REPETIR.load(Ordering::Relaxed);
    if quedan > 0 {
        REPETIR.store(quedan - 1, Ordering::Relaxed);
    }
    (quedan > 0 || t.ranuras.iter().any(|r| r.tipo.nativa().is_some())).then_some(PERIODO_NS)
}

/// Identificadores de una función como en el aviso.
fn ids_de(f: &Funcion) -> u32 {
    u32::from(f.fabricante) | (u32::from(f.aparato) << 16)
}

/// Objeto `Aparato` y proceso de la entrega en curso.
fn entrega(f: &Funcion) -> Option<(Option<Arc<Aparato>>, u64)> {
    let est = f.estado.lock();
    est.entregado.then(|| (est.objeto.as_ref().and_then(Weak::upgrade), est.proceso))
}

/// Da por retirada una función que dejó de responder o que se expulsó.
fn retirar(f: &'static Funcion, motivo: &str) {
    {
        let mut est = f.estado.lock();
        if est.retirado {
            return;
        }
        est.retirado = true;
    }
    crate::aviso!("aparatos: {} {}: queda retirada", f.direccion, motivo);
    if let Some((Some(a), _)) = entrega(f) {
        a.senales().activar(senales::RETIRADO);
    }
    presencia::avisar(evento_aparato::RETIRADO, f.direccion, ids_de(f), 0, 0);
    // Las funciones virtuales no sobreviven a la física.
    for v in funciones().filter(|v| v.virtual_de == Some(f.indice)) {
        sacar(v);
    }
}

/// Saca una función del registro: no vuelve.
pub(super) fn sacar(f: &'static Funcion) {
    desligar(f);
    crate::info!("aparatos: {} salió del registro", f.direccion);
    presencia::avisar(evento_aparato::RETIRADO, f.direccion, ids_de(f), 1, 0);
}

/// Los BAR o los buses de la función ya no son los que se le dieron.
fn perdio_config(f: &Funcion) -> bool {
    if let Some(buses) = f.buses_puente()
        && (f.leer8(reg::BUS_SECUNDARIO), f.leer8(reg::BUS_SUBORDINADO)) != buses
    {
        return true;
    }
    f.bars()
        .iter()
        .enumerate()
        .take(f.cantidad_bars())
        .any(|(k, b)| b.asignado() && leer_direccion_bar(f.direccion, k, b.tipo) != b.direccion)
}

/// Lo que cuelga de `puente` pudo reiniciarse o cambiarse mientras no se
/// miraba: da por retirado lo que perdió su configuración (todo, si
/// `seguro`). `revisar_funciones` decide después si es lo mismo.
fn revisar_perdidas(puente: usize, seguro: bool) {
    for f in funciones().filter(|f| f.virtual_de.is_none() && desciende_de(f.indice, puente)) {
        {
            let est = f.estado.lock();
            if est.retirado || est.reiniciando {
                continue;
            }
        }
        if seguro || !responde(f) || perdio_config(f) {
            retirar(f, "perdió su configuración o dejó de responder");
        }
    }
}

/// Mira cada función del registro, los puentes antes de lo que cuelga de ellos.
fn revisar_funciones(t: &mut Topologia) {
    for f in funciones() {
        let (retirado, reiniciando, saliendo) = {
            let est = f.estado.lock();
            (est.retirado, est.reiniciando, est.saliendo)
        };
        // Pudo salir en esta misma vuelta, con su puente o su física.
        if reiniciando || f.ida() {
            continue;
        }
        if f.virtual_de.is_some() {
            if !responde(f) {
                sacar(f);
            }
            continue;
        }
        if retirado && saliendo {
            // Expulsada: no vuelve sola.
            continue;
        }
        let padre_ausente = f.padre.and_then(funcion).is_some_and(|p| p.ausente());
        let leido = if padre_ausente { u32::MAX } else { f.leer32(reg::FABRICANTE) };
        match leido & 0xFFFF {
            // Todavía está arrancando.
            0x0001 => continue,
            0x0000 | 0xFFFF => {
                if !retirado {
                    retirar(f, "dejó de responder");
                    REPETIR.store(u32::from(INTENTOS), Ordering::Relaxed);
                }
                continue;
            }
            _ => {}
        }
        if leido == f.identidad.ids && !retirado {
            continue;
        }
        if leido == f.identidad.ids && Identidad::leer(f.direccion) == f.identidad {
            regreso(f);
            continue;
        }
        reemplazada(t, f, leido);
    }
}

/// La misma función volvió: se le repone su configuración con el bus maestro
/// y el INTx apagados; si estaba entregada, sus interrupciones se revocan (el
/// aparato las perdió) y queda decodificando como al entregarse.
fn regreso(f: &'static Funcion) {
    let vista = Vista { base: registro::publicadas(), nuevas: &[] };
    if let Some(p) = f.padre.and_then(funcion)
        && (f.direccion.dispositivo, f.direccion.funcion) == (0, 0)
    {
        ranuras::preparar_enlace(p, f);
    }
    f.reponer_config();
    habilitar_ltr(vista, f);
    let objeto = {
        let mut est = f.estado.lock();
        est.retirado = false;
        if est.entregado {
            interrupcion::revocar_todas(f, &mut est);
            decodificar(f);
            est.objeto.as_ref().and_then(Weak::upgrade)
        } else {
            None
        }
    };
    errores_pcie::agregar_tardia(f.indice);
    aspm::agregar_tardias(&[f.indice]);
    if let Some(a) = objeto {
        a.senales().limpiar(senales::RETIRADO);
    }
    crate::info!("aparatos: {} volvió a responder; se repuso su configuración", f.direccion);
    presencia::avisar(evento_aparato::REGRESO, f.direccion, ids_de(f), 0, 0);
}

/// Como al entregarla: decodifica sus BAR, sin bus maestro ni INTx.
fn decodificar(f: &Funcion) {
    f.modificar16(
        reg::COMANDO,
        comando::BUS_MAESTRO | comando::ES | comando::MEMORIA,
        f.decodificacion_necesaria() | comando::SIN_INTX,
    );
}

/// En el lugar de `f` responde otro aparato: salen del registro ella, lo que
/// colgaba de ella y lo demás de su puente que siga retirado (era la misma
/// tarjeta), y se busca lo nuevo.
fn reemplazada(t: &mut Topologia, f: &'static Funcion, leido: u32) {
    crate::aviso!(
        "aparatos: en {} responde {:04x}:{:04x} en lugar de {:04x}:{:04x}; se registra como nuevo",
        f.direccion,
        leido & 0xFFFF,
        leido >> 16,
        f.fabricante,
        f.aparato
    );
    let vecina = |g: &Funcion| f.padre.is_some() && g.padre == f.padre && g.ausente();
    let salen: Vec<&'static Funcion> = funciones()
        .filter(|g| {
            let de_ella = |h: usize| g.indice == h || desciende_de(g.indice, h);
            de_ella(f.indice)
                || g.virtual_de == Some(f.indice)
                || funciones().any(|h| vecina(h) && de_ella(h.indice))
        })
        .collect();
    for g in salen {
        sacar(g);
    }
    t.ranuras.retain(|r| !r.tipo.nativa().is_some_and(|n| n.puerto.ida()));
    buscar_en(t, f.direccion.segmento, f.direccion.bus, f.padre);
}

/// Anota que hay que buscar funciones nuevas en un bus.
fn buscar_en(t: &mut Topologia, segmento: u16, bus: u8, padre: Option<usize>) {
    if !t.buses.contains(&(segmento, bus, padre)) {
        t.buses.push((segmento, bus, padre));
    }
}

fn revisar_desconocidas(t: &mut Topologia) {
    t.desconocidas.retain(|&d, &mut ids| {
        let sigue = ecam::leer32(d, reg::FABRICANTE) != u32::MAX && registro::en(d).is_none();
        if !sigue {
            presencia::avisar(evento_aparato::DESCONOCIDO_RETIRADO, d, ids, 0, 0);
        }
        sigue
    });
}

// --- Ranuras -----------------------------------------------------------------------------

/// `f` va en la ranura o cuelga de lo que va en ella.
fn dentro(tipo: &Tipo, mut f: &'static Funcion) -> bool {
    loop {
        if tipo.contiene(f) {
            return true;
        }
        match f.virtual_de.or(f.padre).and_then(funcion) {
            Some(p) => f = p,
            None => return false,
        }
    }
}

fn en_ranura(r: &Ranura) -> Vec<&'static Funcion> {
    funciones().filter(|&f| dentro(&r.tipo, f)).collect()
}

fn avisar_ranura(r: &Ranura) {
    let d = r.tipo.direccion();
    let ids = r.tipo.nativa().map_or(0, |n| ids_de(n.puerto));
    let mut detalle = 0;
    for (puesto, bit) in [(r.tarjeta, estado_ranura::TARJETA), (r.enlace, estado_ranura::ENLACE), (r.falla, estado_ranura::FALLA)] {
        if puesto {
            detalle |= bit;
        }
    }
    presencia::avisar(evento_aparato::RANURA, d, ids, detalle, 0);
}

/// Se puede volver a usar lo que hay en la ranura.
fn liberar_ranura(r: &mut Ranura) {
    r.retenida = false;
    r.falla = false;
    for f in en_ranura(r) {
        f.estado.lock().saliendo = false;
    }
}

fn revisar_ranura(t: &mut Topologia, i: usize) {
    let ahora = crate::reloj::monotonico();
    let Some(r) = t.ranuras.get_mut(i) else { return };
    if matches!(r.tipo, Tipo::Acpi(_)) && !core::mem::take(&mut r.mirar) {
        avanzar_en_hilo(r);
        return;
    }
    if let Some(n) = r.tipo.nativa()
        && let Some(libre) = n.liberar_contencion()
    {
        revisar_perdidas(n.puerto.indice, true);
        if libre {
            crate::info!("aparatos: {} volvió a dejar pasar después del error", n.puerto.direccion);
        }
        r.explorar = INTENTOS;
    }
    let Some(l) = r.tipo.leer() else { return };
    let antes = (r.tarjeta, r.enlace);
    let vacia = !l.tarjeta && !l.enlace;
    (r.tarjeta, r.enlace) = (l.tarjeta, l.enlace);
    if l.falla && !r.falla && !vacia {
        crate::error!("aparatos: falla de energía en la ranura de {}; se apaga hasta que se cambie la tarjeta o se pida encenderla", r.tipo.direccion());
        r.falla = true;
        for f in en_ranura(r) {
            retirar(f, "se quedó sin energía");
        }
        r.tipo.apagar(false);
        r.tipo.atencion(true);
        avisar_ranura(r);
    }
    if l.seguro_abierto && !r.retenida && !vacia {
        crate::aviso!("aparatos: se abrió el seguro de la ranura de {} en uso; se apaga", r.tipo.direccion());
        quitar(r, false);
    }
    if l.cambio || antes != (l.tarjeta, l.enlace) {
        crate::info!(
            "aparatos: la ranura de {} cambió: {}, enlace {}",
            r.tipo.direccion(),
            if l.tarjeta { "con tarjeta" } else { "vacía" },
            if l.enlace { "activo" } else { "caído" }
        );
        avisar_ranura(r);
        REPETIR.store(u32::from(INTENTOS), Ordering::Relaxed);
        if vacia {
            for f in en_ranura(r) {
                retirar(f, "se sacó");
            }
            r.boton = None;
            r.expulsion = None;
            r.explorar = 0;
            liberar_ranura(r);
            r.tipo.atencion(false);
            r.tipo.apagar(false);
            return;
        }
        if l.cambio && let Some(p) = r.tipo.nativa().map(|n| n.puerto.indice) {
            // Pudo sacarse y volver a ponerse entre dos miradas.
            revisar_perdidas(p, false);
        }
        r.explorar = INTENTOS;
        if l.tarjeta && !antes.0 {
            liberar_ranura(r);
            if !l.seguro_abierto && !l.enlace && !r.tipo.encender() {
                crate::aviso!("aparatos: la tarjeta de la ranura de {} no levantó el enlace en 1 s", r.tipo.direccion());
            }
        }
    }
    if l.pulsado {
        pulsado(r, ahora);
    }
    if r.boton.is_some_and(|b| b <= ahora) {
        r.boton = None;
        r.tipo.parpadear(false);
        if r.retenida || !r.tipo.nativa().is_none_or(Nativa::encendida) {
            liberar_ranura(r);
            r.tipo.encender();
            r.explorar = INTENTOS;
        } else {
            pedir_expulsion(r, Expulsion {
                vence: ahora.saturating_add(PLAZO_EXPULSION_NS),
                origen: Origen::Boton,
                forzar: false,
                soltar: true,
            });
        }
    }
    avanzar_en_hilo(r);
}

/// Botón de la ranura: la primera vez espera 5 s con el indicador parpadeando;
/// otra pulsación lo cancela.
fn pulsado(r: &mut Ranura, ahora: i64) {
    if r.boton.take().is_some() {
        crate::info!("aparatos: segunda pulsación en la ranura de {}: se cancela", r.tipo.direccion());
        r.tipo.parpadear(false);
    } else if r.expulsion.is_some() {
        cancelar(r);
    } else {
        crate::info!("aparatos: se pulsó el botón de la ranura de {}; se atiende en 5 s", r.tipo.direccion());
        r.tipo.parpadear(true);
        r.boton = Some(ahora.saturating_add(ESPERA_BOTON_NS));
    }
}

/// Avisa a los dueños de lo que hay en la ranura que se va a quitar. Desde
/// aquí no se entrega nada de ella.
fn pedir_expulsion(r: &mut Ranura, e: Expulsion) {
    r.expulsion = Some(e);
    HAY_EXPULSION.store(true, Ordering::Release);
    r.tipo.parpadear(true);
    for f in en_ranura(r) {
        f.estado.lock().saliendo = true;
        let entregada = entrega(f);
        if let Some((Some(a), _)) = &entregada {
            a.senales().activar(senales::EXPULSION);
        }
        presencia::avisar(evento_aparato::PEDIDO_EXPULSION, f.direccion, ids_de(f), 0, entregada.map_or(0, |e| e.1));
    }
}

/// La expulsión no se hace: todo vuelve a entregarse.
fn cancelar(r: &mut Ranura) {
    let Some(e) = r.expulsion.take() else { return };
    crate::aviso!("aparatos: se canceló la expulsión de la ranura de {}", r.tipo.direccion());
    r.tipo.parpadear(false);
    for f in en_ranura(r) {
        f.estado.lock().saliendo = false;
        if let Some((Some(a), _)) = entrega(f) {
            a.senales().limpiar(senales::EXPULSION);
        }
        presencia::avisar(evento_aparato::EXPULSION_CANCELADA, f.direccion, ids_de(f), 0, 0);
    }
    informar(r, e, ost::EN_USO);
}

fn informar(r: &Ranura, e: Expulsion, estado: u64) {
    if let Tipo::Acpi(a) = &r.tipo {
        a.informar(if e.origen == Origen::Firmware { ost::PEDIDO_FIRMWARE } else { ost::PEDIDO_SISTEMA }, estado);
    }
}

/// Corta el uso de todo lo que hay en la ranura y la apaga.
fn quitar(r: &mut Ranura, soltar: bool) -> bool {
    for f in en_ranura(r) {
        {
            let mut est = f.estado.lock();
            est.saliendo = true;
            if est.entregado {
                interrupcion::revocar_todas(f, &mut est);
            }
        }
        f.apagar_bus_maestro();
        retirar(f, "se quitó de la ranura");
    }
    r.retenida = true;
    r.explorar = 0;
    let bien = r.tipo.apagar(soltar);
    if !bien {
        crate::error!("aparatos: la ranura de {} no se pudo soltar", r.tipo.direccion());
    }
    bien
}

/// Sigue la expulsión en curso. `None` mientras falte que alguien suelte.
fn avanzar(r: &mut Ranura) -> Option<Result<(), Error>> {
    let e = r.expulsion?;
    let usada = en_ranura(r).into_iter().find(|f| f.en_uso());
    let vencio = e.vence <= crate::reloj::monotonico();
    if let Some(f) = usada {
        if !vencio {
            return None;
        }
        crate::aviso!("aparatos: {} sigue en uso al vencer el plazo de la expulsión", f.direccion);
        if !e.forzar {
            cancelar(r);
            return Some(Err(Error::Ocupado));
        }
    }
    r.expulsion = None;
    let bien = quitar(r, e.soltar);
    informar(r, e, if bien { ost::EXITO } else { ost::FALLO });
    avisar_ranura(r);
    Some(if bien { Ok(()) } else { Err(Error::Hardware) })
}

/// Las expulsiones que no pidió un programa las sigue el hilo.
fn avanzar_en_hilo(r: &mut Ranura) {
    if r.expulsion.is_some_and(|e| e.origen != Origen::Llamada) {
        let _ = avanzar(r);
    }
}

/// Busca lo que apareció en una ranura.
fn explorar_ranura(t: &mut Topologia, i: usize) {
    let Some(r) = t.ranuras.get_mut(i) else { return };
    if r.explorar == 0 || r.retenida || r.falla || r.expulsion.is_some() || !r.enlace {
        return;
    }
    r.explorar -= 1;
    let (segmento, bus, padre) = match &r.tipo {
        Tipo::Nativa(n) => {
            let p = n.puerto;
            if p.ausente() {
                return;
            }
            let Some(bus) = preparar_buses(p) else { return };
            (p.direccion.segmento, bus, Some(p.indice))
        }
        Tipo::Acpi(a) => {
            let bus = a.padre.and_then(funcion).and_then(|p| p.buses_puente()).map_or(a.bus, |b| b.0);
            (a.segmento, bus, a.padre)
        }
    };
    if explorar(t, segmento, bus, padre) > 0
        && let Some(r) = t.ranuras.get_mut(i)
    {
        r.explorar = 0;
        r.tipo.parpadear(false);
    }
}

fn atender_notificadas(t: &mut Topologia) {
    let cola = core::mem::take(&mut *NOTIFICADAS.lock());
    if cola.is_empty() {
        return;
    }
    let raices = aml::puentes_raiz();
    for (ruta, valor) in cola {
        let es = |r: &Ranura| matches!(&r.tipo, Tipo::Acpi(a) if a.ruta == ruta);
        let debajo = |r: &Ranura| matches!(&r.tipo, Tipo::Acpi(a) if a.ruta.strip_prefix(ruta.as_str()).is_some_and(|x| x.starts_with('.')));
        match valor {
            notificacion_acpi::REVISAR_BUS | notificacion_acpi::REVISAR_APARATO => {
                REPETIR.store(u32::from(INTENTOS), Ordering::Relaxed);
                for r in t.ranuras.iter_mut().filter(|r| es(r) || (valor == notificacion_acpi::REVISAR_BUS && debajo(r))) {
                    r.mirar = true;
                    r.explorar = INTENTOS;
                }
                if let Some(r) = raices.iter().find(|r| r.ruta == ruta) {
                    buscar_en(t, r.segmento, r.bus, None);
                } else if let Some(l) = resolver(&raices, &ruta) {
                    let puente = l.funcion.and_then(|n| registro::en(Direccion::nueva(l.segmento, l.bus, l.dispositivo, n)));
                    match puente.and_then(|p| Some((p, p.buses_puente()?.0))) {
                        Some((p, bus)) if valor == notificacion_acpi::REVISAR_BUS => buscar_en(t, l.segmento, bus, Some(p.indice)),
                        _ => buscar_en(t, l.segmento, l.bus, l.padre),
                    }
                }
            }
            notificacion_acpi::EXPULSION => {
                if let Some(r) = t.ranuras.iter_mut().find(|r| es(r)) {
                    if r.expulsion.is_none() {
                        crate::info!("aparatos: el firmware pide expulsar {}", ruta);
                        pedir_expulsion(r, Expulsion {
                            vence: crate::reloj::monotonico().saturating_add(PLAZO_EXPULSION_NS),
                            origen: Origen::Firmware,
                            forzar: false,
                            soltar: true,
                        });
                    }
                } else if resolver(&raices, &ruta).is_some() {
                    crate::aviso!("aparatos: el firmware pide expulsar {}, que no tiene _EJ0", ruta);
                    ranuras::informar_ost(&ruta, ost::PEDIDO_FIRMWARE, ost::NO_ADMITIDO);
                }
            }
            _ => {}
        }
    }
}

/// `AparatoRanura`. Duerme.
pub fn ranura(operacion: u32, clave: u64, plazo: i64, opciones: u64) -> Result<InfoRanura, Error> {
    if opciones & !RANURA_FORZAR != 0 {
        return Err(Error::ArgumentoInvalido);
    }
    if operacion == operacion_ranura::ENUMERAR {
        let t = tomar();
        let i = usize::try_from(clave).map_err(|_| Error::NoEncontrado)?;
        return t.ranuras.get(i).map(describir).ok_or(Error::NoEncontrado);
    }
    let direccion = u32::try_from(clave).map_err(|_| Error::ArgumentoInvalido)?;
    let buscar = |t: &mut Topologia| t.ranuras.iter().position(|r| r.tipo.direccion().empacada() == direccion).ok_or(Error::NoEncontrado);
    match operacion {
        operacion_ranura::ENCENDER => {
            let mut t = tomar();
            let i = buscar(&mut t)?;
            encender(&mut t, i)?;
            // Al registrar lo nuevo la lista de ranuras pudo cambiar.
            let i = buscar(&mut t)?;
            Ok(describir(&t.ranuras[i]))
        }
        operacion_ranura::APAGAR | operacion_ranura::EXPULSAR => {
            let vence = plazo.min(crate::reloj::monotonico().saturating_add(PLAZO_MAXIMO_NS));
            {
                let mut t = tomar();
                let i = buscar(&mut t)?;
                let r = &mut t.ranuras[i];
                if r.expulsion.is_some() {
                    return Err(Error::Ocupado);
                }
                if r.tipo.nativa().is_some_and(|n| !n.control) {
                    return Err(Error::NoSoportado);
                }
                pedir_expulsion(r, Expulsion {
                    vence,
                    origen: Origen::Llamada,
                    forzar: opciones & RANURA_FORZAR != 0,
                    // Cortar la energía de una de ACPI es ejecutar `_EJ0`.
                    soltar: operacion == operacion_ranura::EXPULSAR || matches!(r.tipo, Tipo::Acpi(_)),
                });
            }
            loop {
                {
                    let mut t = tomar();
                    let i = buscar(&mut t)?;
                    let r = &mut t.ranuras[i];
                    if r.expulsion.is_none() {
                        // La terminó otro: se sacó la tarjeta, o el botón la canceló.
                        return if r.retenida || !r.tarjeta { Ok(describir(r)) } else { Err(Error::Cancelado) };
                    }
                    if let Some(resultado) = avanzar(r) {
                        return resultado.map(|()| describir(&t.ranuras[i]));
                    }
                }
                dormir_ns(PASO_EXPULSION_NS);
            }
        }
        operacion_ranura::SENALAR | operacion_ranura::NO_SENALAR => {
            let mut t = tomar();
            let i = buscar(&mut t)?;
            let r = &mut t.ranuras[i];
            if !r.tipo.atencion(operacion == operacion_ranura::SENALAR) {
                return Err(Error::NoSoportado);
            }
            Ok(describir(r))
        }
        _ => Err(Error::ArgumentoInvalido),
    }
}

fn describir(r: &Ranura) -> InfoRanura {
    let mut info = r.tipo.describir();
    for (puesto, bit) in [
        (r.tarjeta, estado_ranura::TARJETA),
        (r.enlace, estado_ranura::ENLACE),
        (r.falla, estado_ranura::FALLA),
        (r.expulsion.is_some(), estado_ranura::EXPULSANDO),
        (r.retenida, estado_ranura::RETENIDA),
        (info.clase == clase_ranura::ACPI && r.tarjeta && !r.retenida, estado_ranura::ENCENDIDA),
    ] {
        if puesto {
            info.estado |= bit;
        }
    }
    info.funciones = en_ranura(r).len() as u32;
    info
}

fn encender(t: &mut Topologia, i: usize) -> Result<(), Error> {
    let r = &mut t.ranuras[i];
    if r.expulsion.is_some() {
        return Err(Error::Ocupado);
    }
    let l = r.tipo.leer().ok_or(Error::Hardware)?;
    if l.seguro_abierto {
        return Err(Error::EstadoIncorrecto);
    }
    if r.tipo.nativa().is_some_and(|n| !n.control && !n.encendida()) {
        return Err(Error::NoSoportado);
    }
    r.boton = None;
    liberar_ranura(r);
    r.tipo.atencion(false);
    if !r.tipo.encender() {
        (r.tarjeta, r.enlace) = r.tipo.leer().map_or((false, false), |l| (l.tarjeta, l.enlace));
        if !r.tarjeta {
            return Err(Error::NoEncontrado);
        }
        crate::error!("aparatos: la ranura de {} tiene tarjeta y no levantó el enlace", r.tipo.direccion());
        return Err(Error::Hardware);
    }
    (r.tarjeta, r.enlace) = r.tipo.leer().map_or((true, true), |l| (l.tarjeta, l.enlace));
    r.explorar = INTENTOS;
    avisar_ranura(r);
    revisar_funciones(t);
    explorar_ranura(t, i);
    // Lo que tarde más en responder lo encuentra el hilo.
    REPETIR.store(u32::from(INTENTOS), Ordering::Relaxed);
    pedir_revision();
    Ok(())
}

// --- S3 e hibernación --------------------------------------------------------------------

/// Vuelve a escribir lo que el núcleo repartió después del arranque y el
/// firmware no conoce. Sin dormir (también con las interrupciones apagadas).
pub(super) fn reponer_tardias() {
    for f in funciones() {
        if !f.tardia.load(Ordering::Relaxed) || f.virtual_de.is_some() || f.ausente() || !responde(f) {
            continue;
        }
        if perdio_config(f) || (f.es_puente() && !f.misma_ventana()) {
            f.reponer_config();
            if entrega(f).is_some() {
                decodificar(f);
            }
        }
    }
}

/// Después de S3: el control se vuelve a pedir, los puertos perdieron lo que
/// se les había programado y las tarjetas pudieron cambiarse.
fn al_despertar(t: &mut Topologia) {
    for r in &mut t.ranuras {
        r.mirar = true;
        r.explorar = INTENTOS;
        if let Tipo::Nativa(n) = &mut r.tipo {
            if n.control && !n.puerto.ausente() {
                let (control, dpc) = pedir_control(n.puerto);
                n.control = control;
                if control {
                    n.tomar_control(dpc);
                }
            }
            revisar_perdidas(n.puerto.indice, false);
        }
    }
}

// --- Números de bus -----------------------------------------------------------------------

/// Números de bus ocupados en el bus `bus`: los de los puentes
/// que están en él y los de funciones virtuales que se salen de él.
fn buses_ocupados(segmento: u16, bus: u8, padre: Option<usize>) -> Vec<(u16, u16)> {
    funciones()
        .filter(|f| f.direccion.segmento == segmento && f.padre == padre)
        .filter_map(|f| {
            if f.virtual_de.is_some() {
                let b = u16::from(f.direccion.bus);
                return (f.direccion.bus != bus).then_some((b, b));
            }
            f.buses_puente().filter(|_| f.direccion.bus == bus).map(|(s, u)| (u16::from(s), u16::from(u)))
        })
        .collect()
}

/// Último bus al que se llega por el bus de debajo de `padre`.
fn techo(segmento: u16, bus: u8, padre: Option<usize>) -> u8 {
    padre.and_then(funcion).and_then(|p| p.buses_puente()).map_or_else(|| reparto::ultimo_bus(segmento, bus), |b| b.1)
}

/// El mayor bloque de números libres para los puentes que están en `bus`.
fn bloque_libre(segmento: u16, bus: u8, padre: Option<usize>) -> Option<(u16, u16)> {
    let ocupados = buses_ocupados(segmento, bus, padre);
    let fin = u16::from(techo(segmento, bus, padre));
    let mut mejor: Option<(u16, u16)> = None;
    let mut b = u16::from(bus) + 1;
    while b <= fin {
        if let Some(o) = ocupados.iter().find(|o| o.0 <= b && b <= o.1) {
            b = o.1 + 1;
            continue;
        }
        let hasta = ocupados.iter().filter(|o| o.0 > b).map(|o| o.0 - 1).min().unwrap_or(fin).min(fin);
        if mejor.is_none_or(|m| hasta - b > m.1 - m.0) {
            mejor = Some((b, hasta));
        }
        b = hasta + 1;
    }
    mejor
}

/// Agrega hasta `n` números al final del rango del puente `p` (y de los de
/// arriba, si hace falta). Lo que ya cuelga de él no cambia de número.
pub(super) fn ensanchar(p: &'static Funcion, n: u16) {
    let Some((secundario, subordinado)) = p.buses_puente() else { return };
    let d = p.direccion;
    let u = u16::from(subordinado);
    let siguiente = buses_ocupados(d.segmento, d.bus, p.padre).iter().filter(|o| o.0 > u).map(|o| o.0 - 1).min().unwrap_or(255);
    let quiero = (u + n).min(siguiente);
    if u16::from(techo(d.segmento, d.bus, p.padre)) < quiero
        && let Some(a) = p.padre.and_then(funcion)
    {
        ensanchar(a, quiero - u);
    }
    let nuevo = quiero.min(u16::from(techo(d.segmento, d.bus, p.padre)));
    if nuevo > u
        && let Ok(nuevo) = u8::try_from(nuevo)
        && enumeracion::escribir_buses(p, secundario, nuevo)
    {
        crate::info!("pci: el puente {} llega ahora hasta el bus {:02x}", d, nuevo);
        anotar_puentes(&[p.indice]);
    }
}

/// Deja a un puerto con ranura números de bus para lo que se le conectó;
/// devuelve el bus de abajo.
fn preparar_buses(p: &'static Funcion) -> Option<u8> {
    let d = p.direccion;
    if let Some((s, u)) = p.buses_puente() {
        if !enumeracion::hay_puente_nuevo(d.segmento, s) {
            return Some(s);
        }
        let hay = |b: Option<(u16, u16)>| b.map_or(0, |(a, z)| z - a + 1);
        if hay(bloque_libre(d.segmento, s, Some(p.indice))) < BUSES_POR_RANURA {
            ensanchar(p, BUSES_POR_RANURA);
        }
        let vacio = !funciones().any(|f| f.padre == Some(p.indice));
        if !vacio || hay(bloque_libre(d.segmento, s, Some(p.indice))) >= BUSES_POR_RANURA {
            return Some(s);
        }
        // Nada vivo debajo: se le puede dar otro bloque.
        match bloque_libre(d.segmento, d.bus, p.padre) {
            Some((a, z)) if z - a > u16::from(u - s) => {}
            _ => return Some(s),
        }
    }
    let Some((a, z)) = bloque_libre(d.segmento, d.bus, p.padre) else {
        crate::aviso!("pci: no quedan números de bus para la ranura {}", d);
        return p.buses_puente().map(|b| b.0);
    };
    let (Ok(a), Ok(z)) = (u8::try_from(a), u8::try_from(z.min(a + BUSES_POR_RANURA))) else { return None };
    if !enumeracion::escribir_buses(p, a, z) {
        return None;
    }
    p.modificar16(reg::COMANDO, 0, comando::ES | comando::MEMORIA | comando::BUS_MAESTRO);
    crate::info!("pci: el puente {} recibe los buses {:02x}..={:02x}", d, a, z);
    anotar_puentes(&[p.indice]);
    // El enlace ya estaba: los accesos con el número nuevo tardan lo de siempre.
    enumeracion::esperar_respuesta(Direccion::nueva(d.segmento, a, 0, 0), 100_000_000);
    Some(a)
}

// --- Lo nuevo ----------------------------------------------------------------------------

/// Toma nota de la configuración de los puentes y funciones a los que se les
/// cambió algo: es con la que vuelven y la que se repone al despertar.
pub(super) fn anotar_puentes(indices: &[usize]) {
    for f in indices.iter().filter_map(|&i| funcion(i)) {
        f.tardia.store(true, Ordering::Relaxed);
        f.guardar_config();
    }
}

/// Busca en un bus lo que no está en el registro y lo suma. Devuelve cuántas
/// funciones publicó.
fn explorar(t: &mut Topologia, segmento: u16, bus: u8, padre: Option<usize>) -> usize {
    if padre.and_then(funcion).is_some_and(|p| p.ausente()) {
        return 0;
    }
    if ecam::mapear_bus(segmento, bus).is_err() {
        return 0;
    }
    // Lo que todavía pide reintento se espera un momento.
    let primera = Direccion::nueva(segmento, bus, 0, 0);
    if padre.is_some() && ecam::leer16(primera, reg::FABRICANTE) == 0x0001 {
        enumeracion::esperar_respuesta(primera, enumeracion::PLAZO_RESPUESTA_NS);
    }
    let libres = bloque_libre(segmento, bus, padre).unwrap_or((1, 0));
    let mut nuevas = enumeracion::enumerar_bajo(segmento, bus, padre, libres);
    if nuevas.is_empty() {
        return 0;
    }
    // Las que no se pudieron registrar antes no se vuelven a intentar solas.
    if nuevas.iter().all(|f| t.desconocidas.get(&f.direccion) == Some(&f.identidad.ids)) {
        return 0;
    }
    crate::info!("aparatos: {} funciones nuevas en el bus {:04x}:{:02x}", nuevas.len(), segmento, bus);
    let base = registro::publicadas();
    {
        let vista = Vista { base, nuevas: &nuevas };
        for f in nuevas.iter().filter(|f| !f.es_puente()) {
            f.modificar16(reg::COMANDO, comando::ES | comando::MEMORIA | comando::BUS_MAESTRO, 0);
        }
        for f in &nuevas {
            if (f.direccion.dispositivo, f.direccion.funcion) == (0, 0)
                && let Some(p) = f.padre.and_then(|p| vista.obtener(p))
            {
                ranuras::preparar_enlace(p, f);
            }
        }
        let mut reparto = Reparto::nuevo(vista, padre, false).en_raiz(segmento, bus);
        for f in &nuevas {
            reparto.revisar_nueva(f);
        }
        // Solo el bus y lo nuevo: a los puentes que ya estaban no se les entra.
        let mut faltan = reparto.repartir_bus(padre);
        for f in nuevas.iter().filter(|f| f.es_puente() && f.padre == padre) {
            faltan += reparto.repartir(Some(f.indice));
        }
        if faltan > 0 {
            FALTAN.store(true, Ordering::Release);
        }
        reparto.tocados.retain(|&i| i < base);
        anotar_puentes(&reparto.tocados);
        for f in &nuevas {
            configurar_camino(vista, f);
        }
    }
    grupos::habilitar_acs(&nuevas);
    for f in nuevas.iter_mut() {
        f.del_sistema = es_del_sistema(f);
    }
    firmware::quitar_controladores(&nuevas);
    publicar(t, nuevas).len()
}

/// Tamaño máximo de carga y de lectura, y LTR, según el camino hasta la raíz.
fn configurar_camino(v: Vista<'_>, f: &Funcion) {
    const CARGA: u16 = 0b111 << 5;
    const LECTURA: u16 = 0b111 << 12;
    const LECTURA_512: u16 = 2;
    let Some(o) = f.caps.pcie else { return };
    let Some((p, po)) = f.padre.and_then(|p| v.obtener(p)).and_then(|p| Some((p, p.caps.pcie?))) else { return };
    let admite = (f.leer32(o + pcie::CAP_APARATO) & 0b111) as u16;
    let camino = (p.leer16(po + pcie::CONTROL_APARATO) & CARGA) >> 5;
    // Si el camino carga más de lo que la función admite, no se le baja a lo
    // que ya funciona: se limita lo que ella pide de una vez.
    let limitada = camino > admite;
    let lectura = if limitada { admite } else { LECTURA_512 };
    f.modificar16(o + pcie::CONTROL_APARATO, CARGA | LECTURA, (camino.min(admite) << 5) | (lectura << 12));
    f.lectura_limitada.store(limitada, Ordering::Relaxed);
    habilitar_ltr(v, f);
}

/// LTR en la función si su puente lo tiene (o lo tenía antes de que cayera el
/// enlace, que lo apaga), con las latencias que declaró el firmware arriba.
fn habilitar_ltr(v: Vista<'_>, f: &Funcion) {
    const ADMITE: u32 = 1 << 11;
    const HABILITAR: u16 = 1 << 10;
    const CAP_LTR: u16 = 0x0018;
    let Some(o) = f.caps.pcie else { return };
    let Some((p, po)) = f.padre.and_then(|p| v.obtener(p)).and_then(|p| Some((p, p.caps.pcie?))) else { return };
    if f.direccion.funcion != 0 || f.leer32(o + pcie::CAP_APARATO_2) & ADMITE == 0 {
        return;
    }
    let tenia = p.guardada.lock().as_ref().is_some_and(|c| c.control_aparato_2() & HABILITAR != 0);
    if !tenia && p.leer16(po + pcie::CONTROL_APARATO_2) & HABILITAR == 0 {
        return;
    }
    let latencias = |g: &Funcion| {
        let mut donde = None;
        super::pci::recorrer_extendidas(g.direccion, |id, o| {
            if id == CAP_LTR && donde.is_none() {
                donde = Some(o + 4);
            }
        });
        donde
    };
    if let Some(propias) = latencias(f)
        && f.leer32(propias) == 0
    {
        let mut actual = Some(p);
        while let Some(g) = actual {
            let valor = latencias(g).map_or(0, |o| g.leer32(o));
            if valor != 0 && valor != u32::MAX {
                f.escribir32(propias, valor);
                break;
            }
            actual = g.padre.and_then(|i| v.obtener(i));
        }
    }
    p.modificar16(po + pcie::CONTROL_APARATO_2, 0, HABILITAR);
    f.modificar16(o + pcie::CONTROL_APARATO_2, 0, HABILITAR);
}

/// DeviceID que impone la topología (misma regla que en el arranque): el
/// puente a PCI convencional más cercano a la raíz.
fn alias_por_topologia(f: &Funcion) -> Option<u16> {
    const PCIE_A_PCI: u8 = 0x7;
    let mut alias = None;
    let mut actual = f.padre.and_then(funcion);
    while let Some(p) = actual {
        if p.caps.pcie.is_none() {
            alias = Some(p.direccion.id_aparato());
        } else if p.caps.tipo_puerto == PCIE_A_PCI
            && let Some((secundario, _)) = p.buses_puente()
        {
            alias = Some(u16::from(secundario) << 8);
        }
        actual = p.padre.and_then(funcion);
    }
    alias
}

/// Publica funciones ya configuradas (con índices desde `publicadas()`): les
/// da unidad de IOMMU y grupo, las prepara y avisa cada una. Devuelve sus
/// índices.
pub(super) fn publicar(t: &mut Topologia, nuevas: Vec<Funcion>) -> Vec<usize> {
    let base = registro::publicadas();
    let mut lugares: Vec<Option<usize>> = Vec::new();
    let mut hechas: Vec<usize> = Vec::new();
    for mut f in nuevas {
        let (d, ids) = (f.direccion, ids_de(&f));
        let traducir = |i: usize| if i < base { Some(i) } else { lugares.get(i - base).copied().flatten() };
        let resultado = match f.padre.map(traducir) {
            // El puente del que cuelga no se pudo registrar.
            Some(None) => Err(Error::SinRecursos),
            padre => {
                f.padre = padre.flatten();
                f.indice = registro::publicadas();
                publicar_una(f)
            }
        };
        match resultado {
            Ok(i) => {
                lugares.push(Some(i));
                hechas.push(i);
                t.desconocidas.remove(&d);
            }
            Err(e) => {
                lugares.push(None);
                crate::error!("aparatos: {} ({:04x}:{:04x}) no se pudo registrar ({:?}); no se entrega", d, ids & 0xFFFF, ids >> 16, e);
                if t.desconocidas.insert(d, ids) != Some(ids) {
                    presencia::avisar(evento_aparato::DESCONOCIDO, d, ids, 0, 0);
                }
            }
        }
    }
    for f in hechas.iter().filter_map(|&i| funcion(i)) {
        for h in funciones().filter(|h| h.indice != f.indice && h.direccion.segmento == f.direccion.segmento) {
            if h.id_solicitante == f.id_solicitante
                || h.direccion.id_aparato() == f.id_solicitante
                || h.id_solicitante == f.direccion.id_aparato()
            {
                f.fijar_comparte(true);
                h.fijar_comparte(true);
            }
        }
        errores_pcie::agregar_tardia(f.indice);
    }
    anotar_puentes(&hechas);
    aspm::agregar_tardias(&hechas);
    for f in hechas.iter().filter_map(|&i| funcion(i)) {
        registrar(f);
        f.estado.lock().saliendo = false;
        presencia::avisar(evento_aparato::NUEVO, f.direccion, ids_de(f), 0, 0);
        agregar_ranura(t, f);
    }
    hechas
}

/// Deja la función en el registro, todavía sin entregar (`saliendo`).
fn publicar_una(mut f: Funcion) -> Result<usize, Error> {
    (f.unidad_iommu, f.id_solicitante) = iommu::anotar_tardia(f.direccion, alias_por_topologia(&f));
    f.estado.lock().saliendo = true;
    let grupo = grupos::grupo_tardio(Vista { base: f.indice, nuevas: core::slice::from_ref(&f) }, f.indice);
    if let Some(v) = registro::aprovechable(&f)
        && (grupo == Some(v.grupo) || (grupo.is_none() && !funciones().any(|h| h.grupo == v.grupo)))
    {
        v.olvidar_tabla_msix();
        v.fijar_bars(f.bars());
        v.fijar_buses(f.buses_puente());
        v.fijar_comparte(false);
        v.lectura_limitada.store(f.lectura_limitada.load(Ordering::Relaxed), Ordering::Relaxed);
        {
            let mut est = v.estado.lock();
            est.saliendo = true;
            est.retirado = false;
            est.sucio = false;
        }
        v.marcar_ida(false);
        return Ok(v.indice);
    }
    f.grupo = match grupo {
        Some(g) => g,
        None => registro::grupo_nuevo()?,
    };
    registro::publicar(f)
}

/// Reparte lugar a los BAR de memoria que quedaron sin asignar, sin mover nada.
fn repartir_pendientes() {
    let mut buses: Vec<(Option<usize>, u16, u8)> = Vec::new();
    for f in funciones() {
        let falta = f.virtual_de.is_none()
            && !f.del_sistema
            && !f.ausente()
            && f.bars().iter().any(|b| b.es_memoria() && !b.asignado());
        let lugar = (f.padre, f.direccion.segmento, f.direccion.bus);
        if falta && !buses.contains(&lugar) {
            buses.push(lugar);
        }
    }
    let mut faltan = 0;
    for (padre, segmento, bus) in buses {
        let vista = Vista { base: registro::publicadas(), nuevas: &[] };
        let mut reparto = Reparto::nuevo(vista, padre, false).en_raiz(segmento, bus);
        faltan += reparto.repartir_bus(padre);
        anotar_puentes(&reparto.tocados);
    }
    FALTAN.store(faltan > 0, Ordering::Release);
}
