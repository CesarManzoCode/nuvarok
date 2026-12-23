//! Arranque de un programa en un proceso nuevo, con su mensaje inicial: el
//! único mecanismo con que un programa carga a otro.
//!
//! `lanzar` hace desde un programa lo mismo que el núcleo con `inicio`, con
//! las llamadas generales: crea el proceso en el grupo que lo va a pagar
//! (`ProcesoCrear`), carga en su espacio un static-pie (`ProcesoCargar`; la
//! memoria la paga el grupo del hijo), le crea el hilo principal
//! (`HiloCrear`), escribe en un canal nuevo su `MensajeInicial`, le da el
//! otro extremo (`ProcesoDarManija`) y lo arranca (`ProcesoIniciar`, `rdi` =
//! canal, `rsi` = base), según la convención «Arranque de hilos y programas»
//! de `comun::llamadas`. El hijo, escrito con `programa!`, recibe un `Inicio`.
//!
//! - Programa sin `PT_INTERP` (static-pie): el núcleo carga el programa mismo.
//! - Programa con `PT_INTERP`: el núcleo carga el intérprete, el archivo de
//!   `disponibles` con ese nombre (el cargador dinámico de modo usuario); el
//!   programa viaja en el mensaje inicial con `papel::EJECUTABLE` y cada otro
//!   archivo disponible con `papel::BIBLIOTECA`, para que el intérprete
//!   encuentre sus `DT_NEEDED`. Esos archivos se entregan como memorias
//!   enteras, así que el programa tiene que empezar en el byte 0 de la suya.
//!
//! En los dos casos el mensaje inicial trae primero el proceso, el hilo y el
//! espacio propios del hijo, después los archivos (si hay intérprete) y al
//! final las `entregas` en su orden, cada una con el papel que le da quien
//! lanza (`papel::CANAL`, `papel::RECURSO`…).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::mem;

use comun::elf::Elf;
use comun::llamadas::{
    ArgumentosProceso, ManijaInicial, MensajeInicial, PROCESO_CON_HUESPED, ProgramaCargado, VERSION_INTERFAZ,
    derechos, papel,
};

use crate::llamada::{self, Error};
use crate::manija::{Canal, Espacio, Grupo, Hilo, Manija, Memoria, Proceso};

/// Tipo de la cabecera de programa con la ruta del intérprete.
const PT_INTERP: u32 = 3;
/// Derechos con que se entregan los archivos al intérprete: solo leerlos y pasarlos.
const DERECHOS_ARCHIVO: u32 = derechos::LEER | derechos::DUPLICAR | derechos::TRANSFERIR | derechos::LEER_PROPIEDADES;
/// Largo del nombre de una manija inicial.
const LARGO_NOMBRE: usize = 48;

/// Un archivo que el lanzador puede usar: el programa, su intérprete o sus
/// bibliotecas. Ocupa `[desplazamiento, desplazamiento + largo)` de `memoria`.
#[derive(Clone, Copy)]
pub struct Archivo<'a> {
    pub nombre: &'a str,
    pub memoria: &'a Memoria,
    pub desplazamiento: u64,
    pub largo: u64,
}

impl<'a> Archivo<'a> {
    /// Archivo que ocupa toda la memoria (las memorias miden páginas enteras;
    /// lo de más es cero y el núcleo no lo lee como parte del ELF).
    pub fn entero(nombre: &'a str, memoria: &'a Memoria) -> Result<Archivo<'a>, Error> {
        Ok(Archivo { nombre, memoria, desplazamiento: 0, largo: memoria.tamano()? })
    }
}

/// Una manija más para el mensaje inicial del hijo (se le entrega movida).
#[derive(Debug)]
pub struct Entrega {
    pub manija: Manija,
    /// `papel::*`.
    pub papel: u32,
    pub indice: u32,
    /// Nombre (se recorta a 47 bytes sin partir un carácter).
    pub nombre: String,
}

/// Cómo se arma el proceso del programa. `Default`: un proceso común.
#[derive(Clone, Copy, Debug, Default)]
pub struct Opciones {
    /// Con zona huésped en estas ranuras `[inicio, fin)` del nivel superior de
    /// las tablas de páginas (512 GiB cada una, `(0, 0)` = la mitad baja). El
    /// programa, su pila y la página de tiempo quedan en la zona anfitriona,
    /// que es el resto del espacio de usuario.
    pub huesped: Option<(u32, u32)>,
}

/// Un programa arrancado.
#[derive(Debug)]
pub struct Lanzado {
    /// El proceso hijo (derechos por defecto: esperarlo, leer su código…).
    pub proceso: Proceso,
    /// Su hilo principal.
    pub hilo: Hilo,
    /// Lo que cargó el núcleo: el programa o su intérprete.
    pub cargado: ProgramaCargado,
    /// Intérprete que se cargó, si el programa lo pidió.
    pub interprete: Option<String>,
    /// Manijas que recibió el hijo en su mensaje inicial.
    pub manijas: usize,
}

/// Por qué no se pudo lanzar: qué paso falló, con qué error del núcleo y el
/// detalle completo.
#[derive(Debug)]
pub struct Fallo {
    pub paso: &'static str,
    pub error: Error,
    pub detalle: String,
}

impl core::fmt::Display for Fallo {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{}: {} ({:?})", self.paso, self.detalle, self.error)
    }
}

fn fallo(paso: &'static str, error: Error, detalle: String) -> Fallo {
    Fallo { paso, error, detalle }
}

/// Lee una memoria entera (mide páginas enteras; lo de más es cero).
pub fn leer_archivo(memoria: &Memoria) -> Result<Vec<u8>, Error> {
    let tamano = memoria.tamano()?;
    leer_rango(memoria, 0, tamano)
}

fn leer_rango(memoria: &Memoria, desplazamiento: u64, largo: u64) -> Result<Vec<u8>, Error> {
    let largo = usize::try_from(largo).map_err(|_| Error::FueraDeRango)?;
    let mut datos = Vec::new();
    datos.try_reserve_exact(largo).map_err(|_| Error::SinMemoria)?;
    datos.resize(largo, 0);
    memoria.leer(desplazamiento, &mut datos)?;
    Ok(datos)
}

fn nombre_fijo(nombre: &str) -> [u8; LARGO_NOMBRE] {
    let mut fijo = [0u8; LARGO_NOMBRE];
    let mut largo = nombre.len().min(LARGO_NOMBRE - 1);
    while !nombre.is_char_boundary(largo) {
        largo -= 1;
    }
    fijo[..largo].copy_from_slice(&nombre.as_bytes()[..largo]);
    fijo
}

/// Arma los bytes de un `MensajeInicial` con un `ManijaInicial` por entrega
/// `(papel, indice, nombre)`, en el orden de las entregas (que es el de las
/// manijas del mensaje), campo por campo y en little endian, como los arma el
/// núcleo para `inicio`.
pub fn bytes_mensaje(pagina_tiempo: u64, base: u64, entregas: &[(u32, u32, &str)]) -> Vec<u8> {
    let cabecera = MensajeInicial {
        version: VERSION_INTERFAZ,
        cantidad_manijas: entregas.len() as u32,
        pagina_tiempo,
        base_programa: base,
    };
    let mut bytes = Vec::with_capacity(
        mem::size_of::<MensajeInicial>() + entregas.len() * mem::size_of::<ManijaInicial>(),
    );
    bytes.extend_from_slice(&cabecera.version.to_le_bytes());
    bytes.extend_from_slice(&cabecera.cantidad_manijas.to_le_bytes());
    bytes.extend_from_slice(&cabecera.pagina_tiempo.to_le_bytes());
    bytes.extend_from_slice(&cabecera.base_programa.to_le_bytes());
    for &(papel, indice, nombre) in entregas {
        bytes.extend_from_slice(&papel.to_le_bytes());
        bytes.extend_from_slice(&indice.to_le_bytes());
        bytes.extend_from_slice(&nombre_fijo(nombre));
    }
    bytes
}

// La forma de los bytes que arma `bytes_mensaje` es la de las estructuras que
// lee `programa!`.
const _: () = assert!(mem::size_of::<MensajeInicial>() == 24);
const _: () = assert!(mem::size_of::<ManijaInicial>() == 8 + LARGO_NOMBRE);

/// Ruta del intérprete que pide un ELF (`PT_INTERP`), sin el 0 final, o
/// `None` si no pide ninguno.
pub fn interprete_de(datos: &[u8]) -> Result<Option<String>, Error> {
    let elf = Elf::leer(datos).map_err(|_| Error::FormatoInvalido)?;
    let Some(cabecera) = elf.programas().find(|p| p.tipo == PT_INTERP) else {
        return Ok(None);
    };
    let bytes = elf.contenido_programa(&cabecera).ok_or(Error::FormatoInvalido)?;
    let fin = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    let ruta = core::str::from_utf8(&bytes[..fin]).map_err(|_| Error::FormatoInvalido)?;
    Ok(Some(String::from(ruta)))
}

/// Arranca `programa` en un proceso nuevo llamado `nombre` dentro de `grupo`
/// (que paga su memoria). Si el programa pide intérprete, se busca entre
/// `disponibles` por nombre y los demás disponibles van como bibliotecas.
/// `entregas` van al final del mensaje inicial. Si algo falla después de
/// crear el proceso, el proceso se termina sin haber corrido (con el error,
/// negativo, como código) y las entregas se cierran.
pub fn lanzar(
    grupo: &Grupo,
    nombre: &str,
    programa: &Archivo<'_>,
    disponibles: &[Archivo<'_>],
    entregas: Vec<Entrega>,
) -> Result<Lanzado, Fallo> {
    lanzar_con(grupo, nombre, programa, disponibles, entregas, &Opciones::default())
}

/// Como `lanzar`, con las `opciones` del proceso.
pub fn lanzar_con(
    grupo: &Grupo,
    nombre: &str,
    programa: &Archivo<'_>,
    disponibles: &[Archivo<'_>],
    entregas: Vec<Entrega>,
    opciones: &Opciones,
) -> Result<Lanzado, Fallo> {
    if nombre.is_empty() {
        return Err(fallo("nombre del proceso", Error::ArgumentoInvalido, String::from("el nombre está vacío")));
    }
    let datos = leer_rango(programa.memoria, programa.desplazamiento, programa.largo).map_err(|e| {
        fallo(
            "leer el programa",
            e,
            format!("MemoriaLeer de «{}» ({} bytes desde {})", programa.nombre, programa.largo, programa.desplazamiento),
        )
    })?;
    // Un ELF que no se puede leer lo rechaza el núcleo con su motivo en el
    // registro; aquí solo se mira si pide intérprete.
    let interprete = interprete_de(&datos).unwrap_or(None);
    drop(datos);

    // Qué carga el núcleo: el intérprete o el programa.
    let cargar = match &interprete {
        Some(nombre_interprete) => {
            if programa.desplazamiento != 0 {
                return Err(fallo(
                    "entregar el programa al intérprete",
                    Error::ArgumentoInvalido,
                    format!("«{}» pide intérprete y no empieza en el byte 0 de su memoria", programa.nombre),
                ));
            }
            disponibles.iter().find(|a| a.nombre == nombre_interprete.as_str()).ok_or_else(|| {
                fallo(
                    "buscar el intérprete",
                    Error::NoEncontrado,
                    format!("«{}» pide el intérprete «{nombre_interprete}», que no está entre los archivos", programa.nombre),
                )
            })?
        }
        None => programa,
    };

    let ranuras = opciones.huesped.unwrap_or((0, 0));
    let argumentos = ArgumentosProceso {
        nombre: nombre.as_ptr() as u64,
        largo_nombre: nombre.len() as u64,
        opciones: if opciones.huesped.is_some() { PROCESO_CON_HUESPED } else { 0 },
        ranura_huesped_inicio: ranuras.0,
        ranura_huesped_fin: ranuras.1,
        ..Default::default()
    };
    let (proceso, espacio) = Proceso::crear(grupo, &argumentos)
        .map_err(|e| fallo("ProcesoCrear", e, format!("proceso «{nombre}»")))?;
    match armar(&proceso, espacio, cargar, programa, interprete.is_some(), disponibles, entregas) {
        Ok((hilo, cargado, manijas)) => Ok(Lanzado { proceso, hilo, cargado, interprete, manijas }),
        Err(f) => {
            let _ = proceso.terminar(-(f.error as i64));
            Err(f)
        }
    }
}

fn duplicar(manija: &Manija, derechos_pedidos: u32, que: &str) -> Result<Manija, Fallo> {
    manija.duplicar(derechos_pedidos).map_err(|e| fallo("ManijaDuplicar", e, String::from(que)))
}

fn armar(
    proceso: &Proceso,
    espacio: Espacio,
    cargar: &Archivo<'_>,
    programa: &Archivo<'_>,
    dinamico: bool,
    disponibles: &[Archivo<'_>],
    entregas: Vec<Entrega>,
) -> Result<(Hilo, ProgramaCargado, usize), Fallo> {
    let cargado = proceso.cargar(cargar.memoria, cargar.desplazamiento, cargar.largo).map_err(|e| {
        fallo(
            "ProcesoCargar",
            e,
            format!("«{}» ({} bytes); el motivo está en el registro del núcleo", cargar.nombre, cargar.largo),
        )
    })?;
    // SEGURIDAD: la manija que devuelve `hilo_crear` es nueva y solo la tiene este valor.
    let hilo = unsafe {
        Hilo::desde_bruto(
            llamada::hilo_crear(proceso.en_bruto(), "principal")
                .map_err(|e| fallo("HiloCrear", e, String::from("hilo principal")))?,
        )
    };

    // Las manijas del mensaje, en orden, con su papel, índice y nombre.
    let mut descriptores: Vec<(u32, u32, String)> = Vec::new();
    let mut manijas: Vec<Manija> = Vec::new();
    manijas.push(duplicar(proceso, derechos::MISMOS, "proceso del hijo")?);
    descriptores.push((papel::PROCESO_PROPIO, 0, String::new()));
    manijas.push(duplicar(&hilo, derechos::MISMOS, "hilo del hijo")?);
    descriptores.push((papel::HILO_PROPIO, 0, String::from("principal")));
    manijas.push(espacio.en_manija());
    descriptores.push((papel::ESPACIO_PROPIO, 0, String::new()));
    if dinamico {
        manijas.push(duplicar(programa.memoria, DERECHOS_ARCHIVO, programa.nombre)?);
        descriptores.push((papel::EJECUTABLE, 0, String::from(programa.nombre)));
        for (i, archivo) in disponibles.iter().enumerate() {
            if archivo.nombre == cargar.nombre || archivo.nombre == programa.nombre {
                continue;
            }
            manijas.push(duplicar(archivo.memoria, DERECHOS_ARCHIVO, archivo.nombre)?);
            descriptores.push((papel::BIBLIOTECA, i as u32, String::from(archivo.nombre)));
        }
    }
    for entrega in entregas {
        descriptores.push((entrega.papel, entrega.indice, entrega.nombre));
        manijas.push(entrega.manija);
    }
    let cantidad = manijas.len();
    let vistas: Vec<(u32, u32, &str)> = descriptores.iter().map(|(p, i, n)| (*p, *i, n.as_str())).collect();
    let bytes = bytes_mensaje(cargado.pagina_tiempo, cargado.base, &vistas);

    let (nuestro, suyo) = Canal::crear().map_err(|e| fallo("CanalCrear", e, String::from("canal inicial")))?;
    nuestro
        .escribir_moviendo(&bytes, manijas)
        .map_err(|e| fallo("CanalEscribir", e.error, format!("mensaje inicial con {cantidad} manijas")))?;
    // El hijo lee el mensaje y ve `PAR_CERRADO`.
    drop(nuestro);
    let canal_hijo = proceso
        .dar_manija(suyo.en_manija(), derechos::MISMOS)
        .map_err(|(e, _)| fallo("ProcesoDarManija", e, String::from("canal inicial")))?;
    proceso
        .iniciar(&hilo, cargado.entrada, cargado.tope_pila, u64::from(canal_hijo), cargado.base)
        .map_err(|e| fallo("ProcesoIniciar", e, format!("entrada {:#x}, pila {:#x}", cargado.entrada, cargado.tope_pila)))?;
    Ok((hilo, cargado, cantidad))
}
