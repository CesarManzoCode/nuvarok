//! Arranca un programa en un proceso nuevo.
//!
//! Es el modelo de crear el proceso vacío y llenarlo desde afuera: quien
//! lanza crea el proceso y su hilo, el núcleo carga en él un static-pie
//! (`ProcesoCargar`), le da el extremo de un canal (`ProcesoDarManija`) con
//! el mensaje inicial y lo arranca (`ProcesoIniciar`) según «Arranque de
//! hilos y programas» (`comun::llamadas`).
//!
//! - Programa sin `PT_INTERP` (static-pie): el núcleo carga el programa mismo.
//! - Programa con `PT_INTERP`: el núcleo carga el intérprete, el archivo de
//!   `archivos` con ese nombre (este cargador dinámico); el programa viaja en
//!   el mensaje inicial con `papel::EJECUTABLE` y cada otro archivo con
//!   `papel::BIBLIOTECA`, para que el cargador encuentre sus `DT_NEEDED`.
//!
//! En los dos casos el mensaje inicial trae primero el proceso, el hilo y el
//! espacio propios del hijo, y después las `extras` en su orden.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::mem;

use biblioteca as nv;
use nv::interfaz::{
    ArgumentosProceso, ManijaInicial, MensajeInicial, ProgramaCargado, VERSION_INTERFAZ, derechos, papel,
};
use nv::llamada;
use nv::{Canal, Error, Grupo, Hilo, Manija, Memoria, Proceso};

use crate::elf_dinamico::Imagen;

/// Derechos con que se entregan los archivos: solo leerlos y pasarlos.
const DERECHOS_ARCHIVO: u32 = derechos::LEER | derechos::DUPLICAR | derechos::TRANSFERIR | derechos::LEER_PROPIEDADES;
/// Largo del nombre de una manija inicial.
const LARGO_NOMBRE: usize = 48;

/// Un archivo que el lanzador puede usar: el programa, su intérprete o sus
/// bibliotecas.
pub struct Archivo<'a> {
    pub nombre: &'a str,
    pub memoria: &'a Memoria,
}

/// Una manija más para el mensaje inicial del hijo (se le entrega movida).
pub struct Entrega {
    pub papel: u32,
    pub indice: u32,
    pub nombre: String,
    pub manija: Manija,
}

/// Un programa arrancado.
pub struct Lanzado {
    /// El proceso hijo (derechos por defecto: esperarlo, leer su código…).
    pub proceso: Proceso,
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

fn duplicar(manija: &Manija, derechos_pedidos: u32, que: &str) -> Result<Manija, Fallo> {
    manija.duplicar(derechos_pedidos).map_err(|e| fallo("ManijaDuplicar", e, String::from(que)))
}

fn fallo(paso: &'static str, error: Error, detalle: String) -> Fallo {
    Fallo { paso, error, detalle }
}

/// Lee un archivo entero (la memoria mide páginas enteras; lo de más es cero).
pub fn leer_archivo(memoria: &Memoria) -> Result<Vec<u8>, Error> {
    let tamano = memoria.tamano()?;
    let largo = usize::try_from(tamano).map_err(|_| Error::FueraDeRango)?;
    let mut datos = Vec::new();
    datos.try_reserve_exact(largo).map_err(|_| Error::SinMemoria)?;
    datos.resize(largo, 0);
    memoria.leer(0, &mut datos)?;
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

/// Arma los bytes de un `MensajeInicial` con un `ManijaInicial` por entrega,
/// en el orden de las entregas (que es el de las manijas del mensaje).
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

// La forma de los bytes que arma `bytes_mensaje` es la de las estructuras.
const _: () = assert!(mem::size_of::<MensajeInicial>() == 24);
const _: () = assert!(mem::size_of::<ManijaInicial>() == 8 + LARGO_NOMBRE);

/// Arranca `ejecutable` (uno de `archivos`) en un proceso nuevo llamado
/// `nombre` dentro de `grupo`. `extras` van al final del mensaje inicial.
/// Si algo falla después de crear el proceso, el proceso se termina.
pub fn lanzar(
    grupo: &Grupo,
    nombre: &str,
    ejecutable: &str,
    archivos: &[Archivo<'_>],
    extras: Vec<Entrega>,
) -> Result<Lanzado, Fallo> {
    let programa = archivos
        .iter()
        .find(|a| a.nombre == ejecutable)
        .ok_or_else(|| fallo("buscar el programa", Error::NoEncontrado, format!("no está «{ejecutable}» entre los archivos")))?;
    let datos = leer_archivo(programa.memoria)
        .map_err(|e| fallo("leer el programa", e, format!("MemoriaLeer de «{ejecutable}»")))?;
    let imagen = Imagen::leer(&datos, ejecutable)
        .map_err(|r| fallo("leer el programa", Error::FormatoInvalido, r.0))?;
    let interprete = imagen.interprete.map(String::from);
    drop(imagen);
    drop(datos);

    // Qué carga el núcleo: el intérprete o el programa.
    let cargar = match &interprete {
        Some(nombre_interprete) => archivos.iter().find(|a| a.nombre == nombre_interprete.as_str()).ok_or_else(|| {
            fallo(
                "buscar el intérprete",
                Error::NoEncontrado,
                format!("«{ejecutable}» pide el intérprete «{nombre_interprete}», que no está entre los archivos"),
            )
        })?,
        None => programa,
    };
    let tamano_cargar = cargar
        .memoria
        .tamano()
        .map_err(|e| fallo("medir lo que se carga", e, format!("MemoriaTamano de «{}»", cargar.nombre)))?;

    let argumentos = ArgumentosProceso {
        nombre: nombre.as_ptr() as u64,
        largo_nombre: nombre.len() as u64,
        ..Default::default()
    };
    let (proceso, espacio) = Proceso::crear(grupo, &argumentos)
        .map_err(|e| fallo("ProcesoCrear", e, format!("proceso «{nombre}»")))?;
    match armar(&proceso, espacio, cargar, tamano_cargar, ejecutable, interprete.is_some(), archivos, extras) {
        Ok((cargado, manijas)) => Ok(Lanzado { proceso, cargado, interprete, manijas }),
        Err(f) => {
            let _ = proceso.terminar(-(f.error as i64));
            Err(f)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn armar(
    proceso: &Proceso,
    espacio: nv::Espacio,
    cargar: &Archivo<'_>,
    tamano_cargar: u64,
    ejecutable: &str,
    dinamico: bool,
    archivos: &[Archivo<'_>],
    extras: Vec<Entrega>,
) -> Result<(ProgramaCargado, usize), Fallo> {
    let cargado = proceso
        .cargar(cargar.memoria, tamano_cargar)
        .map_err(|e| fallo("ProcesoCargar", e, format!("«{}» ({} bytes); el motivo está en el registro del núcleo", cargar.nombre, tamano_cargar)))?;
    // SEGURIDAD: la manija que devuelve `hilo_crear` es nueva y solo la tiene este valor.
    let hilo = unsafe { Hilo::desde_bruto(llamada::hilo_crear(proceso.en_bruto(), "principal").map_err(|e| fallo("HiloCrear", e, String::from("hilo principal")))?) };

    // Las manijas del mensaje, en orden, con su papel, índice y nombre.
    let mut descriptores: Vec<(u32, u32, String)> = Vec::new();
    let mut manijas: Vec<Manija> = Vec::new();
    manijas.push(duplicar(proceso, derechos::MISMOS, "proceso del hijo")?);
    descriptores.push((papel::PROCESO_PROPIO, 0, String::from("")));
    manijas.push(duplicar(&hilo, derechos::MISMOS, "hilo del hijo")?);
    descriptores.push((papel::HILO_PROPIO, 0, String::from("principal")));
    manijas.push(espacio.en_manija());
    descriptores.push((papel::ESPACIO_PROPIO, 0, String::new()));
    if dinamico {
        for (i, archivo) in archivos.iter().enumerate() {
            if archivo.nombre == cargar.nombre {
                continue;
            }
            let papel_archivo = if archivo.nombre == ejecutable { papel::EJECUTABLE } else { papel::BIBLIOTECA };
            manijas.push(duplicar(archivo.memoria, DERECHOS_ARCHIVO, archivo.nombre)?);
            descriptores.push((papel_archivo, i as u32, String::from(archivo.nombre)));
        }
    }
    for extra in extras {
        descriptores.push((extra.papel, extra.indice, extra.nombre));
        manijas.push(extra.manija);
    }
    let cantidad = manijas.len();
    let vistas: Vec<(u32, u32, &str)> = descriptores.iter().map(|(p, i, n)| (*p, *i, n.as_str())).collect();
    let bytes = bytes_mensaje(cargado.pagina_tiempo, cargado.base, &vistas);

    let (nuestro, suyo) = Canal::crear().map_err(|e| fallo("CanalCrear", e, String::from("canal inicial")))?;
    nuestro
        .escribir_moviendo(&bytes, manijas)
        .map_err(|e| fallo("CanalEscribir", e.error, format!("mensaje inicial con {cantidad} manijas")))?;
    drop(nuestro);
    let canal_hijo = proceso
        .dar_manija(suyo.en_manija())
        .map_err(|(e, _)| fallo("ProcesoDarManija", e, String::from("canal inicial")))?;
    proceso
        .iniciar(&hilo, cargado.entrada, cargado.tope_pila, u64::from(canal_hijo), cargado.base)
        .map_err(|e| fallo("ProcesoIniciar", e, format!("entrada {:#x}, pila {:#x}", cargado.entrada, cargado.tope_pila)))?;
    Ok((cargado, cantidad))
}
