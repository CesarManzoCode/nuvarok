//! Lo que el firmware dice de cada procesador además del `_CST` y el `_CPC`:
//! estados de baja potencia por nivel (`_LPI`), estados de rendimiento
//! (`_PCT`, `_PSS`, `_PPC`, `_PSD`), estrangulamiento (`_PTC`, `_TSS`,
//! `_TPC`), lo que el sistema declara que sabe hacer (`_PDC`), y las zonas
//! térmicas (`_TMP`, `_CRT`, `_HOT`, `_PSV`…).
//!
//! ACPI 6.5, capítulos 8 y 11. Como en `ayudantes`: un objeto que no existe
//! vuelve vacío y sin aviso; uno mal formado, vacío y registrado.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::ayudantes::{registro_de, ruta_de_procesador};
use super::objetos::TipoObjeto;
use super::valor::Valor;
use super::{ClaseErrorAml, ErrorAml, evaluar, recorrer};
use crate::acpi::fadt::DireccionGenerica;

/// Un estado de baja potencia ya combinado con los de los contenedores del
/// procesador (núcleo, módulo, paquete).
#[derive(Clone, Debug)]
pub struct EstadoLpi {
    pub registro: DireccionGenerica,
    /// Residencia mínima y latencia de salida en el peor caso, en µs.
    pub residencia_us: u32,
    pub latencia_us: u32,
    /// `Arch. Context Lost Flags` de la especificación (0 = no pierde nada).
    pub contexto_perdido: u32,
}

/// Un estado de rendimiento de `_PSS`.
#[derive(Clone, Copy, Debug)]
pub struct EstadoRendimiento {
    pub mhz: u32,
    pub potencia_mw: u32,
    pub latencia_us: u32,
    /// Lo que se escribe para pedirlo y lo que se lee cuando ya está.
    pub control: u64,
    pub estado: u64,
}

/// Control de rendimiento por ACPI.
#[derive(Clone, Debug)]
pub struct Rendimiento {
    pub control: DireccionGenerica,
    pub estado: DireccionGenerica,
    /// Del más rápido al más lento.
    pub estados: Vec<EstadoRendimiento>,
    /// Primer estado que el firmware permite ahora (`_PPC`).
    pub limite: u32,
}

/// Cómo se coordinan los procesadores de un dominio (`_PSD`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Coordinacion {
    /// Hay que pedir lo mismo en todos.
    TodosPorPrograma,
    /// Basta con pedirlo en uno.
    UnoPorPrograma,
    /// El hardware se queda con lo mayor de lo pedido.
    Hardware,
}

/// Un estado de estrangulamiento de `_TSS`.
#[derive(Clone, Copy, Debug)]
pub struct EstadoEstrangulamiento {
    pub porcentaje: u32,
    pub control: u64,
    pub estado: u64,
}

/// Estrangulamiento por ACPI.
#[derive(Clone, Debug)]
pub struct Estrangulamiento {
    pub control: DireccionGenerica,
    pub estados: Vec<EstadoEstrangulamiento>,
    pub limite: u32,
}

/// Una zona térmica. Temperaturas en milésimas de °C.
#[derive(Clone, Debug)]
pub struct ZonaTermica {
    pub ruta: String,
    pub critica_mc: Option<i32>,
    pub caliente_mc: Option<i32>,
    pub pasiva_mc: Option<i32>,
    /// Constantes de la fórmula pasiva y su periodo de muestreo en ms.
    pub tc1: u32,
    pub tc2: u32,
    pub periodo_ms: u32,
}

/// Evalúa `ruta.nombre`; `None` si no existe o falló (`evaluar` ya lo registró).
fn hijo(ruta: &str, nombre: &str) -> Option<Valor> {
    evaluar(&format!("{ruta}.{nombre}"), &[]).ok()
}

fn entero(valor: Option<&Valor>) -> Option<u64> {
    valor.and_then(Valor::como_entero)
}

fn entero32(valor: Option<&Valor>) -> Option<u32> {
    entero(valor).map(|v| u32::try_from(v).unwrap_or(u32::MAX))
}

fn mal(ruta: &str, nombre: &str, que: &str) {
    crate::aviso!("AML: el {nombre} de {ruta} no sirve: {que}");
}

/// El registro que describe un búfer con un descriptor Generic Register.
fn registro(valor: Option<&Valor>) -> Result<Option<DireccionGenerica>, ErrorAml> {
    match valor.and_then(Valor::como_bufer) {
        Some(b) => registro_de(b),
        None => Ok(None),
    }
}

/// Los dos registros de `_PCT` o `_PTC`.
fn par_de_registros(ruta: &str, nombre: &str) -> Option<(DireccionGenerica, DireccionGenerica)> {
    let valor = hijo(ruta, nombre)?;
    let p = valor.como_paquete().unwrap_or(&[]);
    match (registro(p.first()), registro(p.get(1))) {
        (Ok(Some(control)), Ok(Some(estado))) => Some((control, estado)),
        (Err(e), _) | (_, Err(e)) => {
            crate::aviso!("AML: el {nombre} de {ruta} no sirve: {e}");
            None
        }
        _ => {
            mal(ruta, nombre, "no tiene los dos registros");
            None
        }
    }
}

// --- _PDC ------------------------------------------------------------------------------

/// Le dice al firmware qué sabe hacer el sistema con el procesador `uid`:
/// muchos firmware de Intel solo publican `_CST` por MWAIT y `_PCT` por MSR
/// después de esto. `capacidades` son los bits de la especificación de ACPI
/// para procesadores Intel. `false` si el firmware no tiene `_PDC`.
pub fn declarar_capacidades(uid: u32, capacidades: u32) -> bool {
    let Some(ruta) = ruta_de_procesador(uid) else { return false };
    // Revisión 1, una palabra de capacidades.
    let mut bufer = Vec::with_capacity(12);
    for palabra in [1u32, 1, capacidades] {
        bufer.extend_from_slice(&palabra.to_le_bytes());
    }
    match evaluar(&format!("{ruta}._PDC"), &[Valor::Bufer(bufer)]) {
        Ok(_) => true,
        // Los demás errores ya los registró `evaluar`.
        Err(e) => e.clase != ClaseErrorAml::NoEncontrado,
    }
}

// --- _LPI ------------------------------------------------------------------------------

/// Un estado local de un nivel, como lo da `_LPI`.
struct Local {
    residencia: u32,
    latencia: u32,
    contexto: u32,
    /// Estado más hondo del padre que este permite (1 en adelante; 0: ninguno).
    padre: u32,
    entrada: MetodoEntrada,
}

enum MetodoEntrada {
    /// Se suma a la dirección del registro del nivel de abajo.
    Sumar(u64),
    Registro(DireccionGenerica),
}

fn lpi_de(ruta: &str) -> Option<Vec<Option<Local>>> {
    let valor = hijo(ruta, "_LPI")?;
    let p = valor.como_paquete().unwrap_or(&[]);
    let Some(cantidad) = entero(p.get(2)) else {
        mal(ruta, "_LPI", "no dice cuántos estados tiene");
        return None;
    };
    // El lugar de un estado importa (los hijos lo nombran por número): los que
    // no sirven quedan como huecos.
    let estados = p.iter().skip(3).take(usize::try_from(cantidad).unwrap_or(0)).map(|e| {
        let campos = e.como_paquete()?;
        if entero(campos.get(2))? & 1 == 0 {
            return None;
        }
        let entrada = match campos.get(6)? {
            Valor::Entero(v) => MetodoEntrada::Sumar(*v),
            Valor::Bufer(b) => MetodoEntrada::Registro(registro_de(b).ok()??),
            _ => return None,
        };
        Some(Local {
            residencia: entero32(campos.first())?,
            latencia: entero32(campos.get(1))?,
            contexto: entero32(campos.get(3))?,
            padre: entero32(campos.get(5))?,
            entrada,
        })
    });
    Some(estados.collect())
}

/// Estados de `_LPI` del procesador `uid`, ya combinados con los de sus
/// contenedores (ACPI 8.4.4.3), del más somero al más hondo. Vacío si no hay.
pub fn estados_lpi(uid: u32) -> Vec<EstadoLpi> {
    /// Niveles de contenedor que se suben como mucho.
    const MAX_NIVELES: usize = 8;
    let Some(ruta) = ruta_de_procesador(uid) else { return Vec::new() };
    let Some(propios) = lpi_de(&ruta) else { return Vec::new() };
    // (estado combinado, estado más hondo del nivel siguiente que admite).
    let mut combinados: Vec<(EstadoLpi, u32)> = Vec::new();
    for l in propios.into_iter().flatten() {
        let MetodoEntrada::Registro(registro) = l.entrada else {
            mal(&ruta, "_LPI", "un estado del procesador no tiene registro de entrada");
            continue;
        };
        let estado =
            EstadoLpi { registro, residencia_us: l.residencia, latencia_us: l.latencia, contexto_perdido: l.contexto };
        combinados.push((estado, l.padre));
    }
    let mut desde = 0;
    let mut nivel = ruta.as_str();
    for _ in 0..MAX_NIVELES {
        let Some((padre, _)) = nivel.rsplit_once('.') else { break };
        nivel = padre;
        let Some(suyos) = lpi_de(nivel) else { break };
        let hasta = combinados.len();
        for i in desde..hasta {
            let (hijo, permite) = combinados[i].clone();
            for l in suyos.iter().take(permite as usize).flatten() {
                let registro = match &l.entrada {
                    MetodoEntrada::Sumar(v) => {
                        let r = &hijo.registro;
                        DireccionGenerica::nueva(
                            r.espacio,
                            r.ancho_bits,
                            r.desplazamiento_bits,
                            r.acceso,
                            r.direccion.wrapping_add(*v),
                        )
                    }
                    MetodoEntrada::Registro(r) => r.clone(),
                };
                let estado = EstadoLpi {
                    registro,
                    residencia_us: hijo.residencia_us.max(l.residencia),
                    latencia_us: hijo.latencia_us.saturating_add(l.latencia),
                    contexto_perdido: hijo.contexto_perdido | l.contexto,
                };
                combinados.push((estado, l.padre));
            }
        }
        if combinados.len() == hasta {
            break;
        }
        desde = hasta;
    }
    combinados.sort_by_key(|(e, _)| (e.residencia_us, e.latencia_us));
    combinados.into_iter().map(|(e, _)| e).collect()
}

// --- Rendimiento -----------------------------------------------------------------------

/// `_PCT`, `_PSS` y `_PPC` del procesador `uid`.
pub fn rendimiento(uid: u32) -> Option<Rendimiento> {
    let ruta = ruta_de_procesador(uid)?;
    let (control, estado) = par_de_registros(&ruta, "_PCT")?;
    let valor = hijo(&ruta, "_PSS")?;
    let mut estados: Vec<EstadoRendimiento> = Vec::new();
    for e in valor.como_paquete().unwrap_or(&[]) {
        let c = e.como_paquete().unwrap_or(&[]);
        let leido = (|| {
            Some(EstadoRendimiento {
                mhz: entero32(c.first())?,
                potencia_mw: entero32(c.get(1))?,
                latencia_us: entero32(c.get(2))?,
                control: entero(c.get(4))?,
                estado: entero(c.get(5))?,
            })
        })();
        match leido {
            // Los huecos los rellena el firmware con ceros o con unos.
            Some(e) if e.mhz == 0 || e.mhz >= 0xFFFF => {}
            Some(e) if estados.last().is_some_and(|previo| previo.mhz <= e.mhz) => {
                mal(&ruta, "_PSS", "los estados no van del más rápido al más lento; se omite uno");
            }
            Some(e) => estados.push(e),
            None => mal(&ruta, "_PSS", "un estado no tiene seis enteros"),
        }
    }
    if estados.is_empty() {
        mal(&ruta, "_PSS", "no deja ningún estado");
        return None;
    }
    let limite = limite_de(&ruta, "_PPC", estados.len());
    Some(Rendimiento { control, estado, estados, limite })
}

/// `_PPC` o `_TPC`, sin pasar del último estado.
fn limite_de(ruta: &str, nombre: &str, cantidad: usize) -> u32 {
    let ultimo = u32::try_from(cantidad.saturating_sub(1)).unwrap_or(u32::MAX);
    entero32(hijo(ruta, nombre).as_ref()).unwrap_or(0).min(ultimo)
}

/// El `_PPC` de ahora del procesador `uid` (cambia con una notificación 0x80).
pub fn limite_de_rendimiento(uid: u32) -> Option<u32> {
    entero32(hijo(&ruta_de_procesador(uid)?, "_PPC").as_ref())
}

/// Dominio de `_PSD` del procesador `uid` y cómo se coordina.
pub fn dominio_de_rendimiento(uid: u32) -> Option<(u32, Coordinacion)> {
    let ruta = ruta_de_procesador(uid)?;
    let valor = hijo(&ruta, "_PSD")?;
    let campos = valor.como_paquete()?.first()?.como_paquete()?;
    let coordinacion = match entero(campos.get(3)) {
        Some(0xFC) => Coordinacion::TodosPorPrograma,
        Some(0xFD) => Coordinacion::UnoPorPrograma,
        Some(0xFE) => Coordinacion::Hardware,
        _ => {
            mal(&ruta, "_PSD", "coordinación desconocida");
            return None;
        }
    };
    Some((entero32(campos.get(2))?, coordinacion))
}

/// `_PTC`, `_TSS` y `_TPC` del procesador `uid`.
pub fn estrangulamiento(uid: u32) -> Option<Estrangulamiento> {
    let ruta = ruta_de_procesador(uid)?;
    let (control, _) = par_de_registros(&ruta, "_PTC")?;
    let valor = hijo(&ruta, "_TSS")?;
    let mut estados = Vec::new();
    for e in valor.como_paquete().unwrap_or(&[]) {
        let c = e.como_paquete().unwrap_or(&[]);
        match (entero32(c.first()), entero(c.get(3)), entero(c.get(4))) {
            (Some(porcentaje), Some(control), Some(estado)) if (1..=100).contains(&porcentaje) => {
                estados.push(EstadoEstrangulamiento { porcentaje, control, estado });
            }
            _ => mal(&ruta, "_TSS", "un estado no tiene cinco enteros"),
        }
    }
    if estados.is_empty() {
        return None;
    }
    let limite = limite_de(&ruta, "_TPC", estados.len());
    Some(Estrangulamiento { control, estados, limite })
}

// --- Zonas térmicas --------------------------------------------------------------------

/// Décimas de kelvin a milésimas de °C. `None` si no puede ser una temperatura.
fn mc_de_decimas(decimas: u64) -> Option<i32> {
    // De −73 °C a 527 °C: lo de fuera es un firmware que no la sabe.
    if !(2000..=8000).contains(&decimas) {
        return None;
    }
    i32::try_from(decimas).ok().map(|d| d * 100 - 273_150)
}

fn temperatura_en(ruta: &str, nombre: &str) -> Option<i32> {
    entero(hijo(ruta, nombre).as_ref()).and_then(mc_de_decimas)
}

/// Todas las zonas térmicas del espacio de nombres.
pub fn zonas_termicas() -> Vec<ZonaTermica> {
    let mut zonas = Vec::new();
    recorrer(|ruta, tipo| {
        if tipo != TipoObjeto::ZonaTermica {
            return;
        }
        let numero = |nombre: &str| entero32(hijo(ruta, nombre).as_ref()).unwrap_or(0);
        zonas.push(ZonaTermica {
            ruta: String::from(ruta),
            critica_mc: temperatura_en(ruta, "_CRT"),
            caliente_mc: temperatura_en(ruta, "_HOT"),
            pasiva_mc: temperatura_en(ruta, "_PSV"),
            tc1: numero("_TC1"),
            tc2: numero("_TC2"),
            // En décimas de segundo.
            periodo_ms: numero("_TSP").saturating_mul(100),
        });
    });
    zonas
}

/// Temperatura de ahora de la zona `ruta`, en milésimas de °C.
pub fn temperatura_de_zona(ruta: &str) -> Option<i32> {
    temperatura_en(ruta, "_TMP")
}
