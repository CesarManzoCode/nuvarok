//! Llamadas de procesos, hilos, grupos y futex.
//!
//! Derechos que pide cada una sobre sus manijas:
//! - Proceso: `ESCRIBIR` para crearle hilos, arrancarlo, cargarle un programa
//!   (`ProcesoCargar`) y darle manijas (`ProcesoDarManija`, que además pide
//!   `TRANSFERIR` sobre la manija que se da), `ADMINISTRAR` para
//!   terminarlo o compartir su zona anfitriona y su tabla de manijas, `ESCRIBIR_PROPIEDADES` para
//!   registrar sus símbolos, `LEER_PROPIEDADES` para su información.
//! - Hilo: `ESCRIBIR` para arrancarlo, `ESCRIBIR_PROPIEDADES` para prioridad
//!   y afinidad, `DEPURAR` para leer o escribir su estado, `ADMINISTRAR` para
//!   suspenderlo, `LEER_PROPIEDADES` para su información. Como dueño de un
//!   futex basta tener la manija.
//! - Grupo: `ADMINISTRAR` para crear hijos y procesos, fijar límites y
//!   terminarlo; `LEER_PROPIEDADES` para su información.
//! - Memoria de `ProcesoCargar`: `LEER`.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::mem::size_of;
use core::sync::atomic::Ordering;

use comun::llamadas::{
    ArgumentosProceso, ESTADO_DEPURACION, ESTADO_GENERAL, ESTADO_VECTORIAL, Error, PROCESO_ANFITRION_COMPARTIDO,
    PROCESO_CON_HUESPED, PROCESO_MANIJAS_COMPARTIDAS, ProgramaCargado, RegistrosDepuracion, RegistrosGenerales, derechos,
};

use super::objetos::{agregar_manija, con_manijas, proceso_actual as proceso_del_hilo};
use super::usuario;
use super::{Resultado, Salida, a_largo, a_u32, argumentos};
use crate::cpu::{MAX_CPUS, MarcoInterrupcion, fpu};
use crate::memoria::{Espacio, ObjetoMemoria};
use crate::objetos::Objeto;
use crate::tareas::{self, Grupo, Hilo, MAX_NOMBRE, Parametros, Proceso, SimbolosPrograma, futex, planificador};

/// Largo máximo de la máscara de `HiloAfinidad`, en bytes.
const MAX_MASCARA: usize = 4096;
/// Bits de habilitación de DR7 (L0, G0 … L3, G3).
const DR7_HABILITACIONES: u64 = 0xFF;
/// Registros de depuración de un hilo que no tiene puntos: DR6 sin eventos y
/// DR7 solo con su bit reservado.
const DEPURACION_VACIA: RegistrosDepuracion =
    RegistrosDepuracion { dr0: 0, dr1: 0, dr2: 0, dr3: 0, dr6: 0xFFFF_0FF0, dr7: 1 << 10 };

fn manija(valor: u64) -> Result<u32, Error> {
    a_u32(valor).map_err(|_| Error::ManijaInvalida)
}

fn obtener<T: Objeto>(valor: u64, derechos_requeridos: u32) -> Result<Arc<T>, Error> {
    let m = manija(valor)?;
    con_manijas(|tabla| tabla.obtener_como::<T>(m, derechos_requeridos))
}

fn leer_nombre(direccion: u64, largo: u64) -> Result<alloc::string::String, Error> {
    let largo = a_largo(largo)?;
    if largo > MAX_NOMBRE {
        return Err(Error::ArgumentoInvalido);
    }
    usuario::leer_texto(direccion, largo)
}

// --- Procesos -------------------------------------------------------------------------

/// `ProcesoCrear(grupo, *ArgumentosProceso) -> proceso; rdx = espacio`.
pub fn proceso_crear(marco: &mut MarcoInterrupcion) -> Resultado {
    let [grupo, direccion, ..] = argumentos(marco);
    let grupo = obtener::<Grupo>(grupo, derechos::ADMINISTRAR)?;
    let args: ArgumentosProceso = usuario::leer(direccion)?;
    if args.opciones & !(PROCESO_CON_HUESPED | PROCESO_ANFITRION_COMPARTIDO | PROCESO_MANIJAS_COMPARTIDAS) != 0 {
        return Err(Error::ArgumentoInvalido);
    }
    let nombre = leer_nombre(args.nombre, args.largo_nombre)?;
    let con_huesped = args.opciones & PROCESO_CON_HUESPED != 0;
    let compartido = args.opciones & PROCESO_ANFITRION_COMPARTIDO != 0;
    let manijas_compartidas = args.opciones & PROCESO_MANIJAS_COMPARTIDAS != 0;
    if (compartido && !con_huesped) || (manijas_compartidas && !compartido) {
        return Err(Error::ArgumentoInvalido);
    }
    let ranuras = (args.ranura_huesped_inicio, args.ranura_huesped_fin);
    if !compartido && (args.anfitrion != 0 || (!con_huesped && ranuras != (0, 0))) {
        return Err(Error::ArgumentoInvalido);
    }
    let (proceso, espacio) = if compartido {
        let anfitrion = obtener::<Proceso>(u64::from(args.anfitrion), derechos::ADMINISTRAR)?;
        let espacio = Espacio::nuevo_con_anfitriona(ranuras, anfitrion.espacio())?;
        (Proceso::nuevo_junto_a(&grupo, &nombre, espacio.clone(), &anfitrion, manijas_compartidas)?, espacio)
    } else {
        let espacio = Espacio::nuevo(con_huesped.then_some(ranuras))?;
        (Proceso::nuevo(&grupo, &nombre, espacio.clone())?, espacio)
    };
    let manija_proceso = agregar_manija(proceso)?;
    match agregar_manija(espacio) {
        Ok(manija_espacio) => Ok(Salida::dos(u64::from(manija_proceso), u64::from(manija_espacio))),
        Err(error) => {
            // Al cerrar su única manija, el proceso sin arrancar termina.
            let quitada = con_manijas(|tabla| tabla.quitar(manija_proceso));
            drop(quitada);
            Err(error)
        }
    }
}

/// `ProcesoIniciar(proceso, hilo, entrada, pila, arg0, arg1) -> 0`.
pub fn proceso_iniciar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [proceso, hilo, entrada, pila, arg0, arg1] = argumentos(marco);
    let proceso = obtener::<Proceso>(proceso, derechos::ESCRIBIR)?;
    let hilo = obtener::<Hilo>(hilo, derechos::ESCRIBIR)?;
    if !Arc::ptr_eq(hilo.proceso(), &proceso) {
        return Err(Error::ArgumentoInvalido);
    }
    hilo.iniciar_primero(entrada, pila, arg0, arg1)?;
    Ok(Salida::NADA)
}

/// `ProcesoCargar(proceso, memoria, desplazamiento, largo, *ProgramaCargado) -> 0`.
/// Carga con `programas::cargar_en`; la memoria la paga el grupo del proceso.
pub fn proceso_cargar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [proceso, memoria, desplazamiento, largo, destino, ..] = argumentos(marco);
    let proceso = obtener::<Proceso>(proceso, derechos::ESCRIBIR)?;
    let memoria = obtener::<ObjetoMemoria>(memoria, derechos::LEER)?;
    if proceso.esta_terminado() {
        return Err(Error::EstadoIncorrecto);
    }
    // El destino se comprueba antes de cargar nada: un puntero malo no deja
    // una imagen mapeada sin que quien llama sepa dónde.
    usuario::escribir(destino, &ProgramaCargado::default())?;
    let imagen = crate::programas::cargar_en(&proceso, &memoria, desplazamiento, largo)?;
    let cargado = ProgramaCargado {
        base: imagen.base,
        entrada: imagen.entrada,
        tamano_imagen: imagen.tamano_imagen,
        pila: imagen.pila,
        tope_pila: imagen.tope_pila,
        pagina_tiempo: imagen.pagina_tiempo,
    };
    usuario::escribir(destino, &cargado)?;
    Ok(Salida::NADA)
}

/// `ProcesoDarManija(proceso, manija, derechos) -> manija en ese proceso`.
///
/// Primero agrega la manija (con los derechos pedidos, o los mismos con
/// `derechos::MISMOS`) en la tabla del otro proceso y después la quita de la
/// propia: el objeto nunca queda sin manija en el medio (no ve un cierre). Si
/// quitarla falla (otro hilo la cerró en el medio) o la manija pasó a nombrar
/// otro objeto, se deshace la agregada. Si falla, la manija sigue en la tabla
/// propia con el mismo valor.
pub fn proceso_dar_manija(marco: &mut MarcoInterrupcion) -> Resultado {
    let [proceso, valor, derechos_pedidos, ..] = argumentos(marco);
    let proceso = obtener::<Proceso>(proceso, derechos::ESCRIBIR)?;
    let valor = manija(valor)?;
    let derechos_pedidos = a_u32(derechos_pedidos).map_err(|_| Error::ArgumentoInvalido)?;
    let (objeto, derechos_manija) = con_manijas(|tabla| tabla.obtener(valor))?;
    if derechos_manija & derechos::TRANSFERIR == 0 {
        return Err(Error::SinDerechos);
    }
    let derechos_dados = crate::objetos::manijas::reducir(derechos_manija, derechos_pedidos)?;
    if proceso.esta_terminado() {
        return Err(Error::EstadoIncorrecto);
    }
    let nueva = proceso.manijas().agregar(objeto.clone(), derechos_dados)?;
    match con_manijas(|tabla| tabla.quitar(valor)) {
        Ok((quitado, _)) if Arc::ptr_eq(&quitado, &objeto) => Ok(Salida::uno(u64::from(nueva))),
        Ok((quitado, derechos_quitado)) => {
            // La manija pasó a nombrar otro objeto entre las dos operaciones:
            // se devuelve lo quitado a la tabla propia y se deshace lo dado.
            let _ = con_manijas(|tabla| tabla.agregar(quitado, derechos_quitado));
            let deshecha = proceso.manijas().quitar(nueva);
            drop(deshecha);
            Err(Error::ManijaInvalida)
        }
        Err(error) => {
            let deshecha = proceso.manijas().quitar(nueva);
            drop(deshecha);
            Err(error)
        }
    }
}

/// `ProcesoSalir(codigo)`: no vuelve.
pub fn proceso_salir(marco: &mut MarcoInterrupcion) -> Resultado {
    let [codigo, ..] = argumentos(marco);
    tareas::salir_del_proceso(codigo as i64)
}

/// `ProcesoTerminar(proceso, codigo) -> 0`.
pub fn proceso_terminar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [proceso, codigo, ..] = argumentos(marco);
    let proceso = obtener::<Proceso>(proceso, derechos::ADMINISTRAR)?;
    proceso.terminar(codigo as i64);
    Ok(Salida::NADA)
}

/// `ProcesoSimbolos(proceso, memoria, desplazamiento, largo) -> 0`.
pub fn proceso_simbolos(marco: &mut MarcoInterrupcion) -> Resultado {
    let [proceso, memoria, desplazamiento, largo, ..] = argumentos(marco);
    let proceso = obtener::<Proceso>(proceso, derechos::ESCRIBIR_PROPIEDADES)?;
    let memoria = obtener::<ObjetoMemoria>(memoria, derechos::LEER)?;
    let fin = desplazamiento.checked_add(largo).ok_or(Error::ArgumentoInvalido)?;
    if largo == 0 || fin > memoria.tamano() {
        return Err(Error::ArgumentoInvalido);
    }
    if proceso.esta_terminado() {
        return Err(Error::EstadoIncorrecto);
    }
    let nuevos = SimbolosPrograma { memoria, desplazamiento, largo, base: 0 };
    // Los anteriores se sueltan fuera del candado.
    let anteriores = proceso.simbolos().lock().replace(nuevos);
    drop(anteriores);
    Ok(Salida::NADA)
}

/// `ProcesoInfo(proceso, *InfoProceso) -> 0`.
pub fn proceso_info(marco: &mut MarcoInterrupcion) -> Resultado {
    let [proceso, direccion, ..] = argumentos(marco);
    let proceso = obtener::<Proceso>(proceso, derechos::LEER_PROPIEDADES)?;
    usuario::escribir(direccion, &proceso.info())?;
    Ok(Salida::NADA)
}

/// `ProcesoActual() -> manija` (derechos por defecto de un proceso).
pub fn proceso_actual(_marco: &mut MarcoInterrupcion) -> Resultado {
    let proceso = proceso_del_hilo()?;
    Ok(Salida::uno(u64::from(agregar_manija(proceso)?)))
}

// --- Hilos ----------------------------------------------------------------------------

/// `HiloCrear(proceso, *nombre, largo) -> hilo` (creado, sin arrancar).
pub fn hilo_crear(marco: &mut MarcoInterrupcion) -> Resultado {
    let [proceso, nombre, largo, ..] = argumentos(marco);
    let proceso = obtener::<Proceso>(proceso, derechos::ESCRIBIR)?;
    let nombre = leer_nombre(nombre, largo)?;
    let hilo = Hilo::nuevo(&proceso, &nombre)?;
    Ok(Salida::uno(u64::from(agregar_manija(hilo)?)))
}

/// `HiloIniciar(hilo, entrada, pila, arg0, arg1) -> 0`.
pub fn hilo_iniciar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [hilo, entrada, pila, arg0, arg1, ..] = argumentos(marco);
    let hilo = obtener::<Hilo>(hilo, derechos::ESCRIBIR)?;
    hilo.iniciar_usuario(entrada, pila, arg0, arg1)?;
    Ok(Salida::NADA)
}

/// `HiloSalir()`: no vuelve.
pub fn hilo_salir(_marco: &mut MarcoInterrupcion) -> Resultado {
    tareas::salir()
}

/// `HiloCeder() -> 0`.
pub fn hilo_ceder(_marco: &mut MarcoInterrupcion) -> Resultado {
    planificador::ceder();
    Ok(Salida::NADA)
}

/// `HiloPrioridad(hilo, clase, valor) -> 0`.
pub fn hilo_prioridad(marco: &mut MarcoInterrupcion) -> Resultado {
    let [hilo, clase, valor, ..] = argumentos(marco);
    let hilo = obtener::<Hilo>(hilo, derechos::ESCRIBIR_PROPIEDADES)?;
    let parametros = Parametros::desde_interfaz(a_u32(clase)?, valor as i64)?;
    if hilo.es_del_nucleo() {
        return Err(Error::EstadoIncorrecto);
    }
    hilo.fijar_parametros(parametros);
    Ok(Salida::NADA)
}

/// `HiloAfinidad(hilo, *mascara_cpus, largo) -> 0`. La máscara es un arreglo
/// de bytes (bit `n` = CPU `n`); los bits de CPU que no existen se ignoran.
pub fn hilo_afinidad(marco: &mut MarcoInterrupcion) -> Resultado {
    let [hilo, direccion, largo, ..] = argumentos(marco);
    let hilo = obtener::<Hilo>(hilo, derechos::ESCRIBIR_PROPIEDADES)?;
    let largo = a_largo(largo)?;
    if largo == 0 || largo > MAX_MASCARA {
        return Err(Error::ArgumentoInvalido);
    }
    let bytes = usuario::leer_bytes(direccion, largo)?;
    let mut palabras = [0u64; MAX_CPUS / 64];
    for (i, byte) in bytes.iter().take(MAX_CPUS / 8).enumerate() {
        palabras[i / 8] |= u64::from(*byte) << ((i % 8) * 8);
    }
    hilo.fijar_afinidad(&palabras)?;
    Ok(Salida::NADA)
}

/// `HiloLeerEstado(hilo, tipo, *buf, largo) -> 0`. El hilo debe estar
/// suspendido o detenido en una excepción.
pub fn hilo_leer_estado(marco: &mut MarcoInterrupcion) -> Resultado {
    let [hilo, tipo, direccion, largo, ..] = argumentos(marco);
    let hilo = obtener::<Hilo>(hilo, derechos::DEPURAR)?;
    let largo = a_largo(largo)?;
    match a_u32(tipo)? {
        ESTADO_GENERAL => {
            if largo != size_of::<RegistrosGenerales>() {
                return Err(Error::ArgumentoInvalido);
            }
            let registros = hilo.con_detenido(|d| {
                d.marco.a_registros(d.fs_base.load(Ordering::Acquire), d.gs_base.load(Ordering::Acquire))
            })?;
            usuario::escribir(direccion, &registros)?;
        }
        ESTADO_VECTORIAL => {
            if largo != fpu::tamano_area() {
                return Err(Error::ArgumentoInvalido);
            }
            // El búfer se reserva antes: la copia ocurre con un candado tomado.
            let mut bufer = Vec::new();
            bufer.try_reserve_exact(largo).map_err(|_| Error::SinMemoria)?;
            bufer.resize(largo, 0);
            hilo.con_detenido(|d| bufer.copy_from_slice(&d.area.bytes()[..largo]))?;
            usuario::escribir_bytes(direccion, &bufer)?;
        }
        ESTADO_DEPURACION => {
            if largo != size_of::<RegistrosDepuracion>() {
                return Err(Error::ArgumentoInvalido);
            }
            let registros = hilo.con_detenido(|d| (*d.depuracion.lock()).unwrap_or(DEPURACION_VACIA))?;
            usuario::escribir(direccion, &registros)?;
        }
        _ => return Err(Error::ArgumentoInvalido),
    }
    Ok(Salida::NADA)
}

/// `HiloEscribirEstado(hilo, tipo, *buf, largo) -> 0`. El hilo debe estar
/// suspendido o detenido en una excepción; el estado nuevo vale cuando sigue.
pub fn hilo_escribir_estado(marco: &mut MarcoInterrupcion) -> Resultado {
    let [hilo, tipo, direccion, largo, ..] = argumentos(marco);
    let hilo = obtener::<Hilo>(hilo, derechos::DEPURAR)?;
    let largo = a_largo(largo)?;
    match a_u32(tipo)? {
        ESTADO_GENERAL => {
            if largo != size_of::<RegistrosGenerales>() {
                return Err(Error::ArgumentoInvalido);
            }
            let registros: RegistrosGenerales = usuario::leer(direccion)?;
            crate::avisos::validar_bases(registros.fs_base, registros.gs_base)?;
            hilo.con_detenido(|d| {
                d.marco.desde_registros(&registros);
                d.fs_base.store(registros.fs_base, Ordering::Release);
                d.gs_base.store(registros.gs_base, Ordering::Release);
            })?;
        }
        ESTADO_VECTORIAL => {
            if largo != fpu::tamano_area() {
                return Err(Error::ArgumentoInvalido);
            }
            // Se valida antes de tomar el estado; `cargar` lo vuelve a hacer.
            let bytes = usuario::leer_bytes(direccion, largo)?;
            fpu::validar(&bytes)?;
            hilo.con_detenido(|d| d.area.cargar(&bytes))??;
        }
        ESTADO_DEPURACION => {
            if largo != size_of::<RegistrosDepuracion>() {
                return Err(Error::ArgumentoInvalido);
            }
            let pedidos: RegistrosDepuracion = usuario::leer(direccion)?;
            let validos = tareas::validar_depuracion(&pedidos)?;
            let usa = validos.dr7 & DR7_HABILITACIONES != 0;
            hilo.con_detenido(|d| *d.depuracion.lock() = usa.then_some(validos))?;
        }
        _ => return Err(Error::ArgumentoInvalido),
    }
    Ok(Salida::NADA)
}

/// `HiloSuspender(hilo) -> suspension`.
pub fn hilo_suspender(marco: &mut MarcoInterrupcion) -> Resultado {
    let [hilo, ..] = argumentos(marco);
    let hilo = obtener::<Hilo>(hilo, derechos::ADMINISTRAR)?;
    let suspension = hilo.suspender()?;
    Ok(Salida::uno(u64::from(agregar_manija(suspension)?)))
}

/// `HiloInfo(hilo, *InfoHilo) -> 0`.
pub fn hilo_info(marco: &mut MarcoInterrupcion) -> Resultado {
    let [hilo, direccion, ..] = argumentos(marco);
    let hilo = obtener::<Hilo>(hilo, derechos::LEER_PROPIEDADES)?;
    usuario::escribir(direccion, &hilo.info())?;
    Ok(Salida::NADA)
}

/// `HiloActual() -> manija` nueva del hilo actual con todos sus derechos.
pub fn hilo_actual(_marco: &mut MarcoInterrupcion) -> Resultado {
    let hilo = tareas::hilo_actual();
    Ok(Salida::uno(u64::from(agregar_manija(hilo)?)))
}

// --- Grupos ---------------------------------------------------------------------------

/// `GrupoCrear(padre, opciones) -> grupo`. No hay opciones definidas.
pub fn grupo_crear(marco: &mut MarcoInterrupcion) -> Resultado {
    let [padre, opciones, ..] = argumentos(marco);
    if opciones != 0 {
        return Err(Error::ArgumentoInvalido);
    }
    let padre = obtener::<Grupo>(padre, derechos::ADMINISTRAR)?;
    let grupo = Grupo::nuevo(&padre)?;
    Ok(Salida::uno(u64::from(agregar_manija(grupo)?)))
}

/// `GrupoLimite(grupo, limite, valor) -> 0`.
pub fn grupo_limite(marco: &mut MarcoInterrupcion) -> Resultado {
    let [grupo, cual, valor, ..] = argumentos(marco);
    let grupo = obtener::<Grupo>(grupo, derechos::ADMINISTRAR)?;
    grupo.fijar_limite(a_u32(cual)?, valor)?;
    Ok(Salida::NADA)
}

/// `GrupoTerminar(grupo, codigo) -> 0`.
pub fn grupo_terminar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [grupo, codigo, ..] = argumentos(marco);
    let grupo = obtener::<Grupo>(grupo, derechos::ADMINISTRAR)?;
    grupo.terminar(codigo as i64);
    Ok(Salida::NADA)
}

/// `GrupoInfo(grupo, *InfoGrupo) -> 0`.
pub fn grupo_info(marco: &mut MarcoInterrupcion) -> Resultado {
    let [grupo, direccion, ..] = argumentos(marco);
    let grupo = obtener::<Grupo>(grupo, derechos::LEER_PROPIEDADES)?;
    usuario::escribir(direccion, &grupo.info())?;
    Ok(Salida::NADA)
}

// --- Futex ----------------------------------------------------------------------------

fn dueno_opcional(valor: u64) -> Result<Option<Arc<Hilo>>, Error> {
    if valor == 0 { Ok(None) } else { obtener::<Hilo>(valor, 0).map(Some) }
}

/// `FutexEsperar(direccion, valor_esperado, plazo, dueno) -> 0`.
pub fn futex_esperar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [direccion, esperado, plazo, dueno, ..] = argumentos(marco);
    let esperado = a_u32(esperado)?;
    let dueno = dueno_opcional(dueno)?;
    futex::esperar(direccion, esperado, plazo as i64, dueno)?;
    Ok(Salida::NADA)
}

/// `FutexDespertar(direccion, cantidad, nuevo_dueno) -> despertados`.
pub fn futex_despertar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [direccion, cantidad, nuevo_dueno, ..] = argumentos(marco);
    let nuevo_dueno = dueno_opcional(nuevo_dueno)?;
    Ok(Salida::uno(futex::despertar(direccion, cantidad, nuevo_dueno)?))
}

/// `FutexMover(direccion, despertar, destino, mover, valor_esperado) ->
/// despertados + movidos`.
pub fn futex_mover(marco: &mut MarcoInterrupcion) -> Resultado {
    let [direccion, despertar, destino, mover, esperado, ..] = argumentos(marco);
    let esperado = a_u32(esperado)?;
    Ok(Salida::uno(futex::mover(direccion, despertar, destino, mover, esperado)?))
}

/// `FutexCompartido(direccion) -> 0`.
pub fn futex_compartido(marco: &mut MarcoInterrupcion) -> Resultado {
    let [direccion, ..] = argumentos(marco);
    futex::compartir(direccion)?;
    Ok(Salida::NADA)
}
