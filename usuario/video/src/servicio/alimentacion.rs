//! Quitarle la alimentación a una gráfica PCI que no se usa y devolvérsela: los
//! recursos de energía ACPI del puerto PCIe del que cuelga (`_PR3` y D3cold,
//! ACPI 6.5, 7.2 y 7.3).
//!
//! El núcleo hace las dos cosas delicadas: enciende y apaga los recursos al
//! cambiar el estado de cada aparato ACPI, y guarda la configuración PCI de la
//! gráfica (y de las funciones de su mismo aparato, como su sonido) antes y la
//! repone después. Aquí solo se decide cuándo se puede.
//!
//! No se corta si el puerto no tiene `_PR3` o si debajo de él cuelga algo más;
//! el sonido de la gráfica lo tiene que soltar antes `sonido`, y ninguna otra
//! función suya puede tener dueño. Si no, queda en D3 con alimentación.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use administrador::EntradaAparato;
use biblioteca as nv;
use nv::acpi::{AparatoAcpi, InfoAparatoAcpi, energia, tiene};
use nv::tiempo::Duracion;
use nv::{Aparato, Error, Recurso, llamada};

/// Lo que se espera tras dar la alimentación antes de tocar la configuración
/// (PCI Express, salida de D3cold).
const ESPERA_D3FRIO: Duracion = Duracion::desde_ms(100);
/// La clase PCI de los puentes.
const CLASE_PUENTE: u8 = 0x06;
/// Clase y subclase PCI de un controlador HD Audio.
const CLASE_SONIDO: (u8, u8) = (0x04, 0x03);
/// Lo que hace que el núcleo pueda cambiar la energía de un aparato ACPI.
const GOBERNABLES: [&str; 4] = ["_PS0", "_PS3", "_PR0", "_PR3"];

/// Una gráfica sin alimentación: lo que hace falta para devolvérsela.
pub struct Corte {
    puerto: AparatoAcpi,
    /// Las funciones de debajo que el ACPI describe y gobierna.
    funciones: Vec<AparatoAcpi>,
}

/// El puerto con `_PR3` del que cuelga una gráfica y lo que hay debajo.
pub struct Puerto {
    acpi: AparatoAcpi,
    nodos: Vec<InfoAparatoAcpi>,
    hijas: Vec<EntradaAparato>,
    propia: EntradaAparato,
}

fn mal(que: &str, e: Error) -> String {
    format!("{}: {} ({:?})", que, e.nombre(), e)
}

fn nodo(nodos: &[InfoAparatoAcpi], direccion: u32) -> Option<&InfoAparatoAcpi> {
    nodos.iter().find(|i| i.tiene & tiene::PCI != 0 && i.funcion_pci == u64::from(direccion))
}

/// `None` si la gráfica no cuelga de un puerto al que se le pueda cortar.
fn puerto(recurso: &Recurso, lista: &[EntradaAparato], grafica: &str) -> Result<Option<Puerto>, String> {
    let Some(propia) = lista.iter().find(|e| e.es_pci() && e.nombre() == grafica).copied() else { return Ok(None) };
    if propia.padre == nv::interfaz::SIN_PADRE {
        return Ok(None);
    }
    let nodos = AparatoAcpi::enumerar(recurso).map_err(|e| mal("enumerar el ACPI", e))?;
    let Some(info) = nodo(&nodos, propia.padre) else { return Ok(None) };
    let acpi = AparatoAcpi::abrir(recurso, info).map_err(|e| mal("abrir el puerto en el ACPI", e))?;
    if !acpi.existe("_PR3").map_err(|e| mal("buscar el _PR3 del puerto", e))? {
        return Ok(None);
    }
    let hijas = lista.iter().filter(|e| e.es_pci() && !e.retirado() && e.padre == propia.padre).copied().collect();
    Ok(Some(Puerto { acpi, nodos, hijas, propia }))
}

/// Los aparatos ACPI de esas funciones que se pueden cambiar de estado.
fn gobernables(recurso: &Recurso, p: &Puerto) -> Result<Vec<AparatoAcpi>, String> {
    let mut salida = Vec::new();
    for h in &p.hijas {
        let Some(info) = nodo(&p.nodos, h.direccion) else { continue };
        let a = AparatoAcpi::abrir(recurso, info).map_err(|e| mal("abrir una función de la gráfica en el ACPI", e))?;
        for metodo in GOBERNABLES {
            if a.existe(metodo).map_err(|e| mal("buscar sus métodos de energía", e))? {
                salida.push(a);
                break;
            }
        }
    }
    Ok(salida)
}

/// Si la gráfica trae una función de sonido.
pub fn tiene_sonido(lista: &[EntradaAparato], grafica: &str) -> bool {
    let Some(propia) = lista.iter().find(|e| e.es_pci() && e.nombre() == grafica) else { return false };
    lista.iter().any(|e| {
        e.es_pci() && e.direccion >> 3 == propia.direccion >> 3 && (e.clase, e.subclase) == CLASE_SONIDO
    })
}

/// Si a esta gráfica se le puede cortar y las direcciones de las funciones de
/// sonido suyas que hay que soltar antes. `None` si la máquina no ofrece cómo
/// (no es un fallo); el error dice por qué no se puede.
pub fn preparar(recurso: &Recurso, lista: &[EntradaAparato], grafica: &str) -> Result<Option<(Puerto, Vec<u32>)>, String> {
    let Some(p) = puerto(recurso, lista, grafica)? else { return Ok(None) };
    let mut sonidos = Vec::new();
    for h in &p.hijas {
        // Los tres bits bajos de la dirección son la función.
        if h.direccion >> 3 != p.propia.direccion >> 3 || h.clase == CLASE_PUENTE {
            return Err(format!("del mismo puerto cuelga «{}», que también se apagaría", h.nombre()));
        }
        if h.direccion != p.propia.direccion && h.entregado() {
            if (h.clase, h.subclase) != CLASE_SONIDO {
                return Err(format!("«{}», otra función de la gráfica, tiene quien la maneje", h.nombre()));
            }
            sonidos.push(h.direccion);
        }
    }
    Ok(Some((p, sonidos)))
}

/// Le quita la alimentación a la gráfica, ya sin controlador, en D3 y con sus
/// demás funciones sueltas.
pub fn cortar(recurso: &Recurso, p: Puerto, aparato: &Aparato) -> Result<Corte, String> {
    let funciones = gobernables(recurso, &p)?;
    llamada::aparato_reinicio_propio(aparato.manija().en_bruto(), false).map_err(|e| mal("guardar su configuración PCI", e))?;
    let corte = Corte { puerto: p.acpi, funciones };
    // Primero lo de debajo: el núcleo no apaga un recurso que un aparato sin
    // cambiar todavía nombra.
    let hecho = corte
        .funciones
        .iter()
        .chain(core::iter::once(&corte.puerto))
        .try_for_each(|a| a.energia(energia::D3_FRIO).map_err(|e| mal(&format!("D3cold de {}", a.ruta()), e)));
    match hecho {
        Ok(()) => Ok(corte),
        Err(t) => match devolver(aparato, &corte) {
            Ok(()) => Err(t),
            Err(otro) => Err(format!("{}; y al deshacerlo, {}", t, otro)),
        },
    }
}

/// Devuelve la alimentación y repone la configuración PCI. Si falla se puede
/// volver a pedir: el núcleo conserva lo guardado.
pub fn devolver(aparato: &Aparato, corte: &Corte) -> Result<(), String> {
    corte.puerto.energia(energia::D0).map_err(|e| mal("dar alimentación al puerto", e))?;
    nv::hilo::dormir(ESPERA_D3FRIO);
    let mut fallo = None;
    for a in &corte.funciones {
        if let Err(e) = a.energia(energia::D0) {
            fallo = Some(mal(&format!("D0 de {}", a.ruta()), e));
        }
    }
    llamada::aparato_reinicio_propio(aparato.manija().en_bruto(), true).map_err(|e| mal("reponer su configuración PCI", e))?;
    fallo.map_or(Ok(()), Err)
}

/// Antes de tomar una gráfica: si su puerto quedó sin alimentación (el servicio
/// murió con ella apagada), se le devuelve; el núcleo le repone lo guardado al
/// entregarla. `true` si hizo falta.
pub fn recuperar(recurso: &Recurso, lista: &[EntradaAparato], grafica: &str) -> Result<bool, String> {
    let Some(p) = puerto(recurso, lista, grafica)? else { return Ok(false) };
    if p.acpi.energia_actual().map_err(|e| mal("leer el estado del puerto", e))? == energia::D0 {
        return Ok(false);
    }
    p.acpi.energia(energia::D0).map_err(|e| mal("dar alimentación al puerto", e))?;
    nv::hilo::dormir(ESPERA_D3FRIO);
    for a in gobernables(recurso, &p)? {
        a.energia(energia::D0).map_err(|e| mal(&format!("D0 de {}", a.ruta()), e))?;
    }
    Ok(true)
}
