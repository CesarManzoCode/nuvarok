//! Llamadas de manijas, objetos, consola, registro, azar y recursos.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::mem::size_of;
use core::sync::atomic::Ordering;

use comun::llamadas::{
    ElementoEspera, Error, InfoManija, PROPIEDAD_EXCEPCION_OPORTUNIDAD, PROPIEDAD_EXCEPCION_RESUELTA, TipoObjeto,
    TipoRecurso, derechos, propiedad,
};
use comun::texto::SinSecuencias;

use super::usuario::{self, Plano};
use super::{Resultado, Salida, a_largo, a_u32, argumentos};
use crate::cpu::MarcoInterrupcion;
use crate::objetos::recurso::{self, Recurso};
use crate::objetos::senales::{MAX_ESPERA_VARIOS, esperar_varios};
use crate::objetos::{self, Objeto, Puerto, Senales, TablaManijas};
use crate::registro::{self, Nivel};
use crate::tareas::espera::Interrumpible;
use crate::tareas::{self, Hilo, Proceso};

/// Largo máximo de `AzarAgregar`.
pub const MAX_ENTROPIA: usize = 4096;
/// Bytes de azar entre puntos de preferencia.
const AZAR_ENTRE_PREFERENCIAS: usize = 64 * 1024;

/// Proceso del hilo que llama.
pub(crate) fn proceso_actual() -> Result<Arc<Proceso>, Error> {
    tareas::proceso_actual().ok_or(Error::EstadoIncorrecto)
}

/// Ejecuta `f` con la tabla de manijas del proceso actual.
pub(crate) fn con_manijas<R>(f: impl FnOnce(&TablaManijas) -> Result<R, Error>) -> Result<R, Error> {
    let proceso = proceso_actual()?;
    f(proceso.manijas())
}

/// Agrega a la tabla del proceso actual una manija de `objeto` con sus derechos por defecto.
pub(crate) fn agregar_manija(objeto: Arc<dyn Objeto>) -> Result<u32, Error> {
    let derechos_objeto = objeto.derechos_por_defecto();
    con_manijas(|tabla| tabla.agregar(objeto, derechos_objeto))
}

/// `InfoManija` con el tipo como número, para copiarla a usuario.
#[repr(C)]
#[derive(Clone, Copy)]
struct InfoPlano {
    tipo: u32,
    derechos: u32,
    id: u64,
    id_relacionado: u64,
}

// SEGURIDAD: `repr(C)` de enteros sin relleno implícito (4 + 4 + 8 + 8).
unsafe impl Plano for InfoPlano {}

const _: () = {
    assert!(size_of::<InfoPlano>() == size_of::<InfoManija>());
    assert!(core::mem::offset_of!(InfoPlano, derechos) == core::mem::offset_of!(InfoManija, derechos));
    assert!(core::mem::offset_of!(InfoPlano, id) == core::mem::offset_of!(InfoManija, id));
    assert!(core::mem::offset_of!(InfoPlano, id_relacionado) == core::mem::offset_of!(InfoManija, id_relacionado));
};

/// `ManijaCerrar(manija) -> 0`.
pub fn manija_cerrar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [manija, ..] = argumentos(marco);
    let manija = a_u32(manija).map_err(|_| Error::ManijaInvalida)?;
    let quitada = con_manijas(|tabla| tabla.quitar(manija))?;
    drop(quitada);
    Ok(Salida::NADA)
}

/// `ManijaDuplicar(manija, derechos) -> nueva`.
pub fn manija_duplicar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [manija, pedidos, ..] = argumentos(marco);
    let manija = a_u32(manija).map_err(|_| Error::ManijaInvalida)?;
    let pedidos = a_u32(pedidos)?;
    let nueva = con_manijas(|tabla| tabla.duplicar(manija, pedidos))?;
    Ok(Salida::uno(u64::from(nueva)))
}

/// `ManijaReemplazar(manija, derechos) -> nueva`.
pub fn manija_reemplazar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [manija, pedidos, ..] = argumentos(marco);
    let manija = a_u32(manija).map_err(|_| Error::ManijaInvalida)?;
    let pedidos = a_u32(pedidos)?;
    let nueva = con_manijas(|tabla| tabla.reemplazar(manija, pedidos))?;
    Ok(Salida::uno(u64::from(nueva)))
}

/// `ManijaInfo(manija, *InfoManija) -> 0`.
pub fn manija_info(marco: &mut MarcoInterrupcion) -> Resultado {
    let [manija, destino, ..] = argumentos(marco);
    let manija = a_u32(manija).map_err(|_| Error::ManijaInvalida)?;
    let info = con_manijas(|tabla| tabla.info(manija))?;
    let plano = InfoPlano {
        tipo: info.tipo as u32,
        derechos: info.derechos,
        id: info.id,
        id_relacionado: info.id_relacionado,
    };
    usuario::escribir(destino, &plano)?;
    Ok(Salida::NADA)
}

/// Objeto de una manija del proceso actual con `derechos_requeridos`.
fn objeto(manija: u64, derechos_requeridos: u32) -> Result<Arc<dyn Objeto>, Error> {
    let manija = a_u32(manija).map_err(|_| Error::ManijaInvalida)?;
    con_manijas(|tabla| tabla.obtener_con(manija, derechos_requeridos))
}

/// `ObjetoEsperar(manija, senales, plazo) -> señales observadas`.
pub fn objeto_esperar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [manija, senales, plazo, ..] = argumentos(marco);
    let objeto = objeto(manija, derechos::ESPERAR)?;
    let senales = a_u32(senales)?;
    let senales_objeto = objeto.senales();
    esperar_varios(&[senales_objeto], &[senales], plazo as i64, Interrumpible::Si)?;
    Ok(Salida::uno(u64::from(senales_objeto.estado())))
}

/// `ObjetoEsperarVarios(*ElementoEspera, cantidad, plazo) -> índice`.
pub fn objeto_esperar_varios(marco: &mut MarcoInterrupcion) -> Resultado {
    let [elementos_dir, cantidad, plazo, ..] = argumentos(marco);
    let cantidad = a_largo(cantidad)?;
    if cantidad == 0 {
        return Err(Error::ArgumentoInvalido);
    }
    if cantidad > MAX_ESPERA_VARIOS {
        return Err(Error::FueraDeRango);
    }
    let mut elementos = usuario::leer_arreglo::<ElementoEspera>(elementos_dir, cantidad)?;
    let proceso = proceso_actual()?;
    let mut objetos_espera: Vec<Arc<dyn Objeto>> = Vec::new();
    objetos_espera.try_reserve_exact(cantidad).map_err(|_| Error::SinMemoria)?;
    let mut mascaras: Vec<u32> = Vec::new();
    mascaras.try_reserve_exact(cantidad).map_err(|_| Error::SinMemoria)?;
    for elemento in &elementos {
        objetos_espera.push(proceso.manijas().obtener_con(elemento.manija, derechos::ESPERAR)?);
        mascaras.push(elemento.senales);
    }
    drop(proceso);
    let mut senales: Vec<&Senales> = Vec::new();
    senales.try_reserve_exact(cantidad).map_err(|_| Error::SinMemoria)?;
    senales.extend(objetos_espera.iter().map(|objeto| objeto.senales()));

    let resultado = esperar_varios(&senales, &mascaras, plazo as i64, Interrumpible::Si);
    for (elemento, objeto) in elementos.iter_mut().zip(&objetos_espera) {
        elemento.observadas = objeto.senales().estado();
    }
    match resultado {
        Ok(indice) => {
            usuario::escribir_arreglo(elementos_dir, &elementos)?;
            Ok(Salida::uno(indice as u64))
        }
        Err(error) => {
            // Las observadas también sirven tras un plazo vencido o una interrupción.
            usuario::escribir_arreglo(elementos_dir, &elementos)?;
            Err(error)
        }
    }
}

/// `ObjetoEsperarAsincrono(objeto, puerto, clave, senales, modo) -> 0`.
pub fn objeto_esperar_asincrono(marco: &mut MarcoInterrupcion) -> Resultado {
    let [manija, puerto, clave, senales, modo, _] = argumentos(marco);
    let observado = objeto(manija, derechos::ESPERAR)?;
    let puerto = objetos::como::<Puerto>(objeto(puerto, derechos::ESCRIBIR)?)?;
    puerto.esperar_asincrono(observado, clave, a_u32(senales)?, a_u32(modo)?)?;
    Ok(Salida::NADA)
}

/// `ObjetoCancelarEspera(puerto, clave) -> 0`.
pub fn objeto_cancelar_espera(marco: &mut MarcoInterrupcion) -> Resultado {
    let [puerto, clave, ..] = argumentos(marco);
    let puerto = objetos::como::<Puerto>(objeto(puerto, derechos::ESCRIBIR)?)?;
    puerto.cancelar_esperas(clave)?;
    Ok(Salida::NADA)
}

/// Cambia señales de usuario de `objeto` con los límites de su tipo.
fn senalar(objeto: &Arc<dyn Objeto>, limpiar: u64, poner: u64) -> Resultado {
    let limpiar = a_u32(limpiar)?;
    let poner = a_u32(poner)?;
    let permitidas = objetos::senales_de_usuario(objeto.tipo());
    if (limpiar | poner) & !permitidas != 0 {
        return Err(Error::ArgumentoInvalido);
    }
    objeto.senales().cambiar(limpiar, poner);
    Ok(Salida::NADA)
}

/// `ObjetoSenalar(manija, limpiar, poner) -> 0`.
pub fn objeto_senalar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [manija, limpiar, poner, ..] = argumentos(marco);
    let objeto = objeto(manija, derechos::SENALAR)?;
    senalar(&objeto, limpiar, poner)
}

/// `ObjetoSenalarPar(manija, limpiar, poner) -> 0`.
pub fn objeto_senalar_par(marco: &mut MarcoInterrupcion) -> Resultado {
    let [manija, limpiar, poner, ..] = argumentos(marco);
    let objeto = objeto(manija, derechos::SENALAR_PAR)?;
    let par = objetos::par_de(&objeto)?;
    senalar(&par, limpiar, poner)
}

/// Copia `valor` a un búfer de usuario de `largo` bytes; `BuferChico` con
/// el tamaño en `rdx` si no cabe.
fn devolver_bytes(marco: &mut MarcoInterrupcion, destino: u64, largo: usize, valor: &[u8]) -> Resultado {
    if largo < valor.len() {
        marco.rdx = valor.len() as u64;
        return Err(Error::BuferChico);
    }
    usuario::escribir_bytes(destino, valor)?;
    Ok(Salida::uno(valor.len() as u64))
}

/// Lee un valor de exactamente `N` bytes de usuario.
fn leer_exacto<const N: usize>(origen: u64, largo: usize) -> Result<[u8; N], Error> {
    if largo != N {
        return Err(Error::ArgumentoInvalido);
    }
    let mut valor = [0u8; N];
    usuario::leer_en(origen, &mut valor)?;
    Ok(valor)
}

/// `ObjetoLeerPropiedad(manija, propiedad, *buf, largo) -> bytes`.
pub fn objeto_leer_propiedad(marco: &mut MarcoInterrupcion) -> Resultado {
    let [manija, cual, destino, largo, ..] = argumentos(marco);
    let objeto = objeto(manija, derechos::LEER_PROPIEDADES)?;
    let cual = a_u32(cual)?;
    let largo = a_largo(largo)?;
    match cual {
        propiedad::NOMBRE => match objeto.tipo() {
            TipoObjeto::Proceso => {
                let proceso = objetos::como::<Proceso>(objeto)?;
                devolver_bytes(marco, destino, largo, proceso.nombre().as_bytes())
            }
            TipoObjeto::Hilo => {
                let hilo = objetos::como::<Hilo>(objeto)?;
                devolver_bytes(marco, destino, largo, hilo.nombre().as_bytes())
            }
            _ => Err(Error::NoSoportado),
        },
        propiedad::CODIGO_SALIDA => {
            let proceso = objetos::como::<Proceso>(objeto)?;
            if !proceso.esta_terminado() {
                return Err(Error::EstadoIncorrecto);
            }
            devolver_bytes(marco, destino, largo, &proceso.codigo_salida().to_le_bytes())
        }
        propiedad::BASE_FS | propiedad::BASE_GS => {
            let hilo = objetos::como::<Hilo>(objeto)?;
            let (fs_base, gs_base) = bases_de(&hilo)?;
            let base = if cual == propiedad::BASE_FS { fs_base } else { gs_base };
            devolver_bytes(marco, destino, largo, &base.to_le_bytes())
        }
        propiedad::ID => devolver_bytes(marco, destino, largo, &objeto.id().to_le_bytes()),
        PROPIEDAD_EXCEPCION_RESUELTA => {
            let excepcion = objetos::como::<objetos::Excepcion>(objeto)?;
            devolver_bytes(marco, destino, largo, &u64::from(excepcion.resuelta()).to_le_bytes())
        }
        PROPIEDAD_EXCEPCION_OPORTUNIDAD => {
            let excepcion = objetos::como::<objetos::Excepcion>(objeto)?;
            devolver_bytes(marco, destino, largo, &u64::from(excepcion.oportunidad()).to_le_bytes())
        }
        _ => Err(Error::ArgumentoInvalido),
    }
}

/// Bases de FS y GS de `hilo`: las de la CPU si es el actual; las fijadas
/// si todavía no arrancó; si no, las guardadas, con el hilo detenido
/// (`EstadoIncorrecto` si no lo está).
fn bases_de(hilo: &Arc<Hilo>) -> Result<(u64, u64), Error> {
    if Arc::ptr_eq(hilo, &tareas::hilo_actual()) {
        return Ok(crate::avisos::bases_actuales());
    }
    if let Some(bases) = hilo.con_bases_sin_arrancar(|fs, gs| (fs.load(Ordering::Acquire), gs.load(Ordering::Acquire))) {
        return Ok(bases);
    }
    hilo.con_detenido(|estado| {
        (estado.fs_base.load(Ordering::Acquire), estado.gs_base.load(Ordering::Acquire))
    })
}

/// Cambia la base de FS (`fs == true`) o de GS de `hilo`, con las mismas
/// reglas que `bases_de`.
fn fijar_base_de(hilo: &Arc<Hilo>, fs: bool, base: u64) -> Result<(), Error> {
    crate::avisos::validar_bases(base, 0)?;
    if Arc::ptr_eq(hilo, &tareas::hilo_actual()) {
        let (fs_base, gs_base) = crate::avisos::bases_actuales();
        return if fs {
            crate::avisos::fijar_bases_actuales(base, gs_base)
        } else {
            crate::avisos::fijar_bases_actuales(fs_base, base)
        };
    }
    let sin_arrancar = hilo.con_bases_sin_arrancar(|fs_base, gs_base| {
        let destino = if fs { fs_base } else { gs_base };
        destino.store(base, Ordering::Release);
    });
    if sin_arrancar.is_some() {
        return Ok(());
    }
    hilo.con_detenido(|estado| {
        let destino = if fs { estado.fs_base } else { estado.gs_base };
        destino.store(base, Ordering::Release);
    })
}

/// `ObjetoEscribirPropiedad(manija, propiedad, *buf, largo) -> 0`.
pub fn objeto_escribir_propiedad(marco: &mut MarcoInterrupcion) -> Resultado {
    let [manija, cual, origen, largo, ..] = argumentos(marco);
    let objeto = objeto(manija, derechos::ESCRIBIR_PROPIEDADES)?;
    let cual = a_u32(cual)?;
    let largo = a_largo(largo)?;
    match cual {
        propiedad::BASE_FS | propiedad::BASE_GS => {
            let hilo = objetos::como::<Hilo>(objeto)?;
            let base = u64::from_le_bytes(leer_exacto::<8>(origen, largo)?);
            fijar_base_de(&hilo, cual == propiedad::BASE_FS, base)?;
        }
        PROPIEDAD_EXCEPCION_RESUELTA => {
            let excepcion = objetos::como::<objetos::Excepcion>(objeto)?;
            match u64::from_le_bytes(leer_exacto::<8>(origen, largo)?) {
                0 => excepcion.fijar_resuelta(false),
                1 => excepcion.fijar_resuelta(true),
                _ => return Err(Error::ArgumentoInvalido),
            }
        }
        // El nombre lo fija quien crea el proceso o el hilo y no cambia.
        propiedad::NOMBRE | propiedad::CODIGO_SALIDA | propiedad::ID | PROPIEDAD_EXCEPCION_OPORTUNIDAD => {
            return Err(Error::NoSoportado);
        }
        _ => return Err(Error::ArgumentoInvalido),
    }
    Ok(Salida::NADA)
}

/// `ConsolaEscribir(*texto, largo) -> 0`. El texto va a la consola tal cual
/// y al registro del núcleo, una entrada por línea, con el proceso que lo
/// escribió y sin las secuencias de la terminal. Si otro hilo dejó algo a
/// medio escribir y lo de este son líneas completas, van por encima.
pub fn consola_escribir(marco: &mut MarcoInterrupcion) -> Resultado {
    let [texto, largo, ..] = argumentos(marco);
    let texto = usuario::leer_texto(texto, a_largo(largo)?)?;
    let proceso = proceso_actual().map(|proceso| Objeto::id(&*proceso)).unwrap_or(0);
    // Completa: después del último salto solo quedan secuencias (el color).
    let completa = texto.rsplit_once('\n').is_some_and(|(_, cola)| SinSecuencias(cola).esta_vacio());
    let hilo = tareas::hilo_actual_opcional().map_or(0, |h| Objeto::id(&*h));
    crate::consola::escribir_de(hilo, &texto, completa);
    for linea in texto.lines().map(SinSecuencias).filter(|linea| !linea.esta_vacio()) {
        registro::registrar(Nivel::Depurar, format_args!("programa {}: {}", proceso, linea));
    }
    Ok(Salida::NADA)
}

/// `ConsolaInfo() -> columnas`; `rdx` = filas de la región del texto (sin la
/// barra de mediciones). `NoEncontrado` si el núcleo no tiene pantalla.
pub fn consola_info(_marco: &mut MarcoInterrupcion) -> Resultado {
    let (columnas, filas) = crate::consola::tamano_texto().ok_or(Error::NoEncontrado)?;
    Ok(Salida::dos(columnas as u64, filas as u64))
}

/// `RegistroLeer(recurso, desde_secuencia, *buf, largo) -> bytes; rdx = siguiente`.
pub fn registro_leer(marco: &mut MarcoInterrupcion) -> Resultado {
    let [recurso_manija, desde, destino, largo, ..] = argumentos(marco);
    recurso::exigir(a_u32(recurso_manija).map_err(|_| Error::ManijaInvalida)?, TipoRecurso::Registro)?;
    let largo = a_largo(largo)?.min(usuario::MAX_BLOQUE);
    let mut bufer: Vec<u8> = Vec::new();
    bufer.try_reserve_exact(largo).map_err(|_| Error::SinMemoria)?;
    bufer.resize(largo, 0);
    let (copiados, siguiente) = registro::leer_desde(desde, &mut bufer);
    if copiados == 0 && largo < registro::TAMANO_MAXIMO_ENTRADA {
        let mut prueba = [0u8; registro::TAMANO_MAXIMO_ENTRADA];
        let (hay, _) = registro::leer_desde(desde, &mut prueba);
        if hay > 0 {
            marco.rdx = registro::TAMANO_MAXIMO_ENTRADA as u64;
            return Err(Error::BuferChico);
        }
    }
    usuario::escribir_bytes(destino, &bufer[..copiados])?;
    Ok(Salida::dos(copiados as u64, siguiente))
}

/// Borra un búfer de forma que el compilador no lo omita.
fn borrar(bufer: &mut [u8]) {
    for byte in bufer.iter_mut() {
        // SEGURIDAD: `byte` es una referencia válida y exclusiva.
        unsafe { core::ptr::write_volatile(byte, 0) };
    }
}

/// `AzarObtener(*buf, largo) -> 0`.
pub fn azar_obtener(marco: &mut MarcoInterrupcion) -> Resultado {
    let [destino, largo, ..] = argumentos(marco);
    let largo = a_largo(largo)?;
    let mut trozo = [0u8; 256];
    let mut hechos = 0usize;
    let mut desde_preferencia = 0usize;
    while hechos < largo {
        let ahora = (largo - hechos).min(trozo.len());
        crate::azar::llenar(&mut trozo[..ahora]);
        let direccion = destino.checked_add(hechos as u64).ok_or(Error::DireccionInvalida)?;
        let escrito = usuario::escribir_bytes(direccion, &trozo[..ahora]);
        borrar(&mut trozo[..ahora]);
        escrito?;
        hechos += ahora;
        desde_preferencia += ahora;
        if desde_preferencia >= AZAR_ENTRE_PREFERENCIAS {
            desde_preferencia = 0;
            tareas::planificador::punto_de_preferencia();
        }
    }
    Ok(Salida::NADA)
}

/// `AzarAgregar(*datos, largo) -> 0`.
pub fn azar_agregar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [origen, largo, ..] = argumentos(marco);
    let largo = a_largo(largo)?;
    if largo > MAX_ENTROPIA {
        return Err(Error::FueraDeRango);
    }
    let mut datos = usuario::leer_bytes(origen, largo)?;
    crate::azar::agregar_entropia(&datos);
    borrar(&mut datos);
    Ok(Salida::NADA)
}

/// `RecursoDerivar(recurso, tipo) -> manija recurso derivado`.
pub fn recurso_derivar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [manija, tipo, ..] = argumentos(marco);
    let manija = a_u32(manija).map_err(|_| Error::ManijaInvalida)?;
    let tipo = recurso::tipo_desde(a_u32(tipo)?)?;
    let origen = con_manijas(|tabla| tabla.obtener_como::<Recurso>(manija, 0))?;
    let derivado = origen.derivar(tipo)?;
    let nueva = agregar_manija(derivado)?;
    Ok(Salida::uno(u64::from(nueva)))
}
