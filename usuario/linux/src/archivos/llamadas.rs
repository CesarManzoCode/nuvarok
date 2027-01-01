//! Las llamadas al sistema de archivos, con los errores de Linux.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

use super::montajes::{Montaje, Reparto, atributo};
use super::reales;
use super::rutas::{self, ACTUAL, Lugar, Opciones, debajo_de, hijo, padre, restringir};
use super::{candados, memoria_temporal, virtuales};
use crate::archivo::{Abierto, CambioEstado, Estado, EstadoVolumen, Marca, Nodo, modo, numero_aparato, o};
use crate::despacho::Args;
use crate::errno::{Errno, Res};
use crate::eventos::avisos_archivos::{avisar, avisar_de as avisar_en, en, vigilan};
use crate::hilo::Hilo;
use crate::procesos::espacios::{self, Id, id_global};
use crate::procesos::landlock;
use crate::sistema::{Credenciales, limite};
use crate::usuario::{self, Destino, Origen};

const AT_SIN_SEGUIR: u32 = 0x100;
const AT_QUITAR_DIRECTORIO: u32 = 0x200;
/// En `faccessat2`: con los identificadores efectivos.
const AT_EFECTIVOS: u32 = 0x200;
const AT_SEGUIR: u32 = 0x400;
const AT_SIN_AUTOMONTAR: u32 = 0x800;
const AT_VACIA: u32 = 0x1000;
/// `AT_STATX_*`: cómo sincronizar; aquí nada que hacer.
const AT_SINCRONIZAR: u32 = 0x6000;

/// Capacidades.
const CAP_DAC: u32 = 1;
const CAP_LEER_BUSCAR: u32 = 2;
const CAP_RAIZ: u32 = 18;
const CAP_ADMINISTRAR: u32 = 21;

/// Lo que mueve cada vuelta de `sendfile` y `copy_file_range`.
const TROZO_COPIA: usize = 1 << 20;

static GALLETA: AtomicU32 = AtomicU32::new(1);

/// Atiende la llamada `n` de `h`.
pub fn atender(h: &Hilo, n: u64, a: &Args) -> Res {
    let fd = a[0] as i32;
    let en_actual = ACTUAL as u64;
    match n {
        0 => leer(h, fd, a[1], a[2]),
        1 => escribir(h, fd, a[1], a[2]),
        2 => abrir(h, ACTUAL, a[0], a[1] as u32, a[2] as u32),
        3 => h.descriptores().cerrar(h, fd).map(|()| 0),
        4 => stat_en(h, ACTUAL, a[0], a[1], 0),
        5 => stat_de(h, fd, a[1]),
        6 => stat_en(h, ACTUAL, a[0], a[1], AT_SIN_SEGUIR),
        8 => posicionar(h, fd, a[1] as i64, a[2] as u32),
        16 => ioctl(h, fd, a[1] as u32, a[2]),
        17 => leer_en(h, fd, a[1], a[2], a[3] as i64),
        18 => escribir_en(h, fd, a[1], a[2], a[3] as i64),
        19 => vectores(h, fd, a[1], a[2], -1, 0, false),
        20 => vectores(h, fd, a[1], a[2], -1, 0, true),
        21 => acceso(h, ACTUAL, a[0], a[1] as u32, 0),
        32 => duplicar(h, fd, 0, false),
        33 => duplicar_en(h, fd, a[1] as i32),
        40 => enviar(h, fd, a[1] as i32, a[2], a[3]),
        72 => fcntl(h, fd, a[1] as u32, a[2]),
        73 => candados::flock(h, &obtener(h, fd)?, a[1] as u32),
        74 => asegurar(h, fd, false),
        75 => asegurar(h, fd, true),
        76 => truncar(h, a[0], a[1] as i64),
        77 => truncar_abierto(h, fd, a[1] as i64),
        78 => entradas(h, fd, a[1], a[2] as usize, false),
        79 => directorio_actual(h, a[0], a[1]),
        80 => cambiar_directorio(h, ACTUAL, a[0]),
        81 => cambiar_a_abierto(h, fd),
        82 => renombrar(h, ACTUAL, a[0], ACTUAL, a[1], 0),
        83 => crear_directorio(h, ACTUAL, a[0], a[1] as u32),
        84 => quitar(h, ACTUAL, a[0], true),
        85 => abrir(h, ACTUAL, a[0], o::CREAR | o::SOLO_ESCRIBIR | o::TRUNCAR, a[1] as u32),
        86 => enlazar(h, ACTUAL, a[0], ACTUAL, a[1], 0),
        87 => quitar(h, ACTUAL, a[0], false),
        88 => crear_enlace(h, a[0], ACTUAL, a[1]),
        89 => leer_enlace(h, ACTUAL, a[0], a[1], a[2] as i64),
        90 => cambiar_ruta(h, ACTUAL, a[0], &permisos(a[1]), 0),
        91 => cambiar_abierto(h, fd, &permisos(a[1])),
        92 => cambiar_ruta(h, ACTUAL, a[0], &dueno(h, a[1], a[2])?, 0),
        93 => cambiar_abierto(h, fd, &dueno(h, a[1], a[2])?),
        94 => cambiar_ruta(h, ACTUAL, a[0], &dueno(h, a[1], a[2])?, AT_SIN_SEGUIR),
        95 => Ok(i64::from(h.rutas().mascara.swap(a[0] as u32 & 0o777, Ordering::Relaxed))),
        132 => tiempos_de_utimbuf(h, a[0], a[1]),
        133 => crear_nodo(h, ACTUAL, a[0], a[1] as u32, a[2]),
        137 => estado_volumen(h, a[0], a[1]),
        138 => estado_volumen_abierto(h, fd, a[1]),
        161 => cambiar_raiz(h, a[0]),
        155 => cambiar_raiz_del_sistema(h, a[0], a[1]),
        162 => vaciar_todo(h),
        165 => montar(h, a[0], a[1], a[2], a[3], a[4]),
        166 => desmontar(h, a[0], a[1] as u32),
        187 => {
            if !obtener(h, fd)?.puede_leer() {
                return Err(Errno::EBADF);
            }
            Ok(0)
        }
        188 => poner_extendido(h, &de_ruta(h, en_actual, a[0], 0)?, a[1], a[2], a[3], a[4]),
        189 => poner_extendido(h, &de_ruta(h, en_actual, a[0], AT_SIN_SEGUIR)?, a[1], a[2], a[3], a[4]),
        190 => poner_extendido(h, &de_fd(h, fd)?, a[1], a[2], a[3], a[4]),
        191 => ver_extendido(h, &de_ruta(h, en_actual, a[0], 0)?, a[1], a[2], a[3]),
        192 => ver_extendido(h, &de_ruta(h, en_actual, a[0], AT_SIN_SEGUIR)?, a[1], a[2], a[3]),
        193 => ver_extendido(h, &de_fd(h, fd)?, a[1], a[2], a[3]),
        194 => listar_extendidos(h, &de_ruta(h, en_actual, a[0], 0)?, a[1], a[2]),
        195 => listar_extendidos(h, &de_ruta(h, en_actual, a[0], AT_SIN_SEGUIR)?, a[1], a[2]),
        196 => listar_extendidos(h, &de_fd(h, fd)?, a[1], a[2]),
        197 => quitar_extendido(h, &de_ruta(h, en_actual, a[0], 0)?, a[1]),
        198 => quitar_extendido(h, &de_ruta(h, en_actual, a[0], AT_SIN_SEGUIR)?, a[1]),
        199 => quitar_extendido(h, &de_fd(h, fd)?, a[1]),
        217 => entradas(h, fd, a[1], a[2] as usize, true),
        221 => aconsejar(h, fd, a[3] as u32),
        235 => tiempos_de_timeval(h, ACTUAL, a[0], a[1]),
        257 => abrir(h, fd, a[1], a[2] as u32, a[3] as u32),
        258 => crear_directorio(h, fd, a[1], a[2] as u32),
        259 => crear_nodo(h, fd, a[1], a[2] as u32, a[3]),
        260 => cambiar_en(h, fd, a[1], &dueno(h, a[2], a[3])?, a[4] as u32),
        261 => tiempos_de_timeval(h, fd, a[1], a[2]),
        262 => stat_en(h, fd, a[1], a[2], a[3] as u32),
        263 => match a[2] as u32 {
            0 => quitar(h, fd, a[1], false),
            AT_QUITAR_DIRECTORIO => quitar(h, fd, a[1], true),
            _ => Err(Errno::EINVAL),
        },
        264 => renombrar(h, fd, a[1], a[2] as i32, a[3], 0),
        265 => enlazar(h, fd, a[1], a[2] as i32, a[3], a[4] as u32),
        266 => crear_enlace(h, a[0], a[1] as i32, a[2]),
        267 => leer_enlace(h, fd, a[1], a[2], a[3] as i64),
        268 => cambiar_ruta(h, fd, a[1], &permisos(a[2]), 0),
        269 => acceso(h, fd, a[1], a[2] as u32, 0),
        277 => empezar_a_escribir(h, fd, a[1] as i64, a[2] as i64, a[3] as u32),
        280 => tiempos_en_ns(h, fd, a[1], a[2], a[3] as u32),
        285 => reservar(h, fd, a[1] as u32, a[2] as i64, a[3] as i64),
        292 => duplicar_con(h, fd, a[1] as i32, a[2] as u32),
        295 => vectores(h, fd, a[1], a[2], exigir_posicion(a[3])?, 0, false),
        296 => vectores(h, fd, a[1], a[2], exigir_posicion(a[3])?, 0, true),
        // Sin identificadores de archivo que sobrevivan a una apertura.
        303 => Err(Errno::EOPNOTSUPP),
        304 => Err(if h.credenciales().puede(CAP_LEER_BUSCAR) { Errno::EOPNOTSUPP } else { Errno::EPERM }),
        306 => {
            obtener(h, fd)?;
            vaciar_todo(h)
        }
        316 => renombrar(h, fd, a[1], a[2] as i32, a[3], a[4] as u32),
        326 => copiar_tramo(h, fd, a[1], a[2] as i32, a[3], a[4], a[5] as u32),
        327 => vectores(h, fd, a[1], a[2], a[3] as i64, a[5] as u32, false),
        328 => vectores(h, fd, a[1], a[2], a[3] as i64, a[5] as u32, true),
        332 => statx(h, fd, a[1], a[2] as u32, a[3] as u32, a[4]),
        436 => cerrar_tramo(h, a[0] as u32, a[1] as u32, a[2] as u32),
        437 => abrir_dos(h, fd, a[1], a[2], a[3] as usize),
        439 => acceso(h, fd, a[1], a[2] as u32, a[3] as u32),
        452 => {
            let banderas = a[3] as u32;
            if banderas & !(AT_SIN_SEGUIR | AT_VACIA) != 0 {
                return Err(Errno::EINVAL);
            }
            cambiar_en(h, fd, a[1], &permisos(a[2]), banderas)
        }
        463 => {
            let lugar = de_ruta(h, a[0], a[1], a[2] as u32)?;
            let (valor, largo, banderas) = argumentos_extendidos(a[4], a[5])?;
            poner_extendido(h, &lugar, a[3], valor, largo, banderas)
        }
        464 => {
            let lugar = de_ruta(h, a[0], a[1], a[2] as u32)?;
            let (valor, largo, banderas) = argumentos_extendidos(a[4], a[5])?;
            if banderas != 0 {
                return Err(Errno::EINVAL);
            }
            ver_extendido(h, &lugar, a[3], valor, largo)
        }
        465 => listar_extendidos(h, &de_ruta(h, a[0], a[1], a[2] as u32)?, a[3], a[4]),
        466 => quitar_extendido(h, &de_ruta(h, a[0], a[1], a[2] as u32)?, a[3]),
        442 => cambiar_atributos_de_montaje(h, a[0] as i32, a[1], a[2] as u32, a[3], a[4]),
        // Lo que monta por descriptores (`open_tree`, `move_mount`, `fsopen`…),
        // `quotactl_fd` y `cachestat`: como un núcleo que no los tiene, y los
        // programas usan lo de siempre.
        134 | 136 | 212 | 428..=433 | 443 | 451 | 457 | 458 | 467..=469 => Err(Errno::ENOSYS),
        _ => Err(Errno::ENOSYS),
    }
}

// ---- Descriptores ----------------------------------------------------------

fn obtener(h: &Hilo, fd: i32) -> Res<Arc<Abierto>> {
    h.descriptores().obtener(fd)
}

/// Como `obtener`, sin lo abierto con `O_PATH` (que solo nombra).
fn de_verdad(h: &Hilo, fd: i32) -> Res<Arc<Abierto>> {
    let a = obtener(h, fd)?;
    if a.banderas() & o::RUTA != 0 {
        return Err(Errno::EBADF);
    }
    Ok(a)
}

fn limite_de(h: &Hilo, cual: usize) -> u64 {
    h.proceso.limites.tomar().0[cual].0
}

fn poner(h: &Hilo, a: Arc<Abierto>, cerrar_al_ejecutar: bool, desde: i32) -> Res {
    let limite = limite_de(h, limite::DESCRIPTORES);
    h.descriptores().poner(a, cerrar_al_ejecutar, desde, limite).map(i64::from)
}

fn duplicar(h: &Hilo, fd: i32, desde: i32, cerrar_al_ejecutar: bool) -> Res {
    let a = obtener(h, fd)?;
    poner(h, a, cerrar_al_ejecutar, desde)
}

fn duplicar_en(h: &Hilo, viejo: i32, nuevo: i32) -> Res {
    let a = obtener(h, viejo)?;
    if viejo != nuevo {
        let limite = limite_de(h, limite::DESCRIPTORES);
        h.descriptores().poner_en(h, nuevo, a, false, limite)?;
    }
    Ok(i64::from(nuevo))
}

fn duplicar_con(h: &Hilo, viejo: i32, nuevo: i32, banderas: u32) -> Res {
    if banderas & !o::CERRAR_AL_EJECUTAR != 0 || viejo == nuevo {
        return Err(Errno::EINVAL);
    }
    let a = obtener(h, viejo)?;
    let limite = limite_de(h, limite::DESCRIPTORES);
    h.descriptores().poner_en(h, nuevo, a, banderas != 0, limite)?;
    Ok(i64::from(nuevo))
}

fn cerrar_tramo(h: &Hilo, primero: u32, ultimo: u32, banderas: u32) -> Res {
    const DEJAR_DE_COMPARTIR: u32 = 2;
    const AL_EJECUTAR: u32 = 4;
    if primero > ultimo || banderas & !(DEJAR_DE_COMPARTIR | AL_EJECUTAR) != 0 {
        return Err(Errno::EINVAL);
    }
    if banderas & DEJAR_DE_COMPARTIR != 0 {
        let copia = h.descriptores().copiar();
        *h.descriptores.tomar() = copia;
    }
    let tabla = h.descriptores();
    let dentro = |fd: i32| u32::try_from(fd).is_ok_and(|fd| fd >= primero && fd <= ultimo);
    if banderas & AL_EJECUTAR != 0 {
        for (fd, _) in tabla.todos() {
            if dentro(fd) {
                // Otro hilo pudo cerrarlo entre medias.
                let _ = tabla.fijar_cerrar_al_ejecutar(fd, true);
            }
        }
    } else {
        tabla.cerrar_si(h, |fd, _| dentro(fd));
    }
    Ok(0)
}

// ---- Abrir -------------------------------------------------------------------

fn abrir(h: &Hilo, dirfd: i32, ruta: u64, banderas: u32, modo_pedido: u32) -> Res {
    let ruta = usuario::leer_ruta(ruta)?;
    let a = rutas::abrir(h, dirfd, &ruta, banderas, modo_pedido)?;
    poner(h, a, banderas & o::CERRAR_AL_EJECUTAR != 0, 0)
}

/// Una estructura que crece con los núcleos: `largo` es la medida que conoce el
/// programa. Lo de un núcleo más nuevo se admite si va en cero.
fn leer_extensible<const N: usize>(dir: u64, largo: usize) -> Res<[u64; N]> {
    if largo < N * 8 {
        return Err(Errno::EINVAL);
    }
    if largo > 4096 {
        return Err(Errno::E2BIG);
    }
    let v = usuario::leer(dir)?;
    for i in N * 8..largo {
        let b: [u8; 1] = usuario::leer(dir.checked_add(i as u64).ok_or(Errno::EFAULT)?)?;
        if b[0] != 0 {
            return Err(Errno::E2BIG);
        }
    }
    Ok(v)
}

/// `openat2`: comprueba lo que `openat` ignora.
fn abrir_dos(h: &Hilo, dirfd: i32, ruta: u64, como: u64, largo: usize) -> Res {
    let [banderas, modo_pedido, restricciones]: [u64; 3] = leer_extensible(como, largo)?;
    const CONOCIDAS: u32 = o::MODO
        | o::CREAR
        | o::EXCLUSIVO
        | o::SIN_TERMINAL
        | o::TRUNCAR
        | o::AGREGAR
        | o::SIN_ESPERAR
        | o::SYNC
        | o::ASINCRONO
        | o::DIRECTO
        | o::GRANDE
        | o::DIRECTORIO
        | o::SIN_SEGUIR
        | o::SIN_ACCESO
        | o::CERRAR_AL_EJECUTAR
        | o::RUTA
        | o::TEMPORAL;
    let banderas = u32::try_from(banderas).ok().filter(|b| b & !CONOCIDAS == 0).ok_or(Errno::EINVAL)?;
    let crea = banderas & o::CREAR != 0 || banderas & o::TEMPORAL == o::TEMPORAL;
    let en_ruta = o::DIRECTORIO | o::SIN_SEGUIR | o::RUTA | o::CERRAR_AL_EJECUTAR;
    if modo_pedido & !0o7777 != 0
        || (modo_pedido != 0 && !crea)
        || (banderas & o::RUTA != 0 && banderas & !en_ruta != 0)
        || restricciones & !0x3f != 0
        || restricciones & (restringir::DEBAJO | restringir::COMO_RAIZ) == (restringir::DEBAJO | restringir::COMO_RAIZ)
    {
        return Err(Errno::EINVAL);
    }
    let ruta = usuario::leer_ruta(ruta)?;
    let a = rutas::abrir_con(h, dirfd, &ruta, banderas, modo_pedido as u32, restricciones)?;
    poner(h, a, banderas & o::CERRAR_AL_EJECUTAR != 0, 0)
}

// ---- Leer y escribir ---------------------------------------------------------

/// Avisa (`inotify`) de algo que le pasó a lo abierto.
fn avisar_de(a: &Abierto, que: u32) {
    // Se mira antes: esto pasa en cada lectura y escritura.
    if !vigilan() {
        return;
    }
    if let Some(l) = a.lugar().filter(|l| l.montaje.is_some()) {
        avisar_en(&l, que);
    }
}

fn leer(h: &Hilo, fd: i32, buf: u64, largo: u64) -> Res {
    let a = obtener(h, fd)?;
    let mut d = Destino::programa(buf, usize::try_from(largo).unwrap_or(usize::MAX))?;
    let n = a.leer(h, &mut d)?;
    if n > 0 {
        avisar_de(&a, en::ACCESO);
    }
    Ok(n as i64)
}

/// `RLIMIT_FSIZE`: cuánto de `largo` se puede escribir en `posicion`.
fn cortar_al_limite(h: &Hilo, a: &Abierto, posicion: Option<u64>, largo: usize) -> Res<usize> {
    let limite = limite_de(h, limite::ARCHIVO);
    if limite == limite::INFINITO || largo == 0 {
        return Ok(largo);
    }
    let e = a.archivo.estado(h)?;
    if !e.es(modo::REGULAR) {
        return Ok(largo);
    }
    let posicion = match posicion {
        Some(p) => p,
        None if a.banderas() & o::AGREGAR != 0 => e.tamano,
        None => *a.posicion.tomar(),
    };
    if posicion >= limite {
        pasar_del_limite(h);
        return Err(Errno::EFBIG);
    }
    Ok(largo.min(usize::try_from(limite - posicion).unwrap_or(usize::MAX)))
}

fn pasar_del_limite(h: &Hilo) {
    const SIGXFSZ: i32 = 25;
    // Si no se puede avisar, el error de la llamada ya lo dice.
    let _ = crate::senales::a_proceso(&h.proceso, crate::senales::Info::del_sistema(SIGXFSZ));
}

fn escribir(h: &Hilo, fd: i32, buf: u64, largo: u64) -> Res {
    let a = obtener(h, fd)?;
    if !a.puede_escribir() {
        return Err(Errno::EBADF);
    }
    let largo = usize::try_from(largo).unwrap_or(usize::MAX);
    let largo = cortar_al_limite(h, &a, None, largo)?;
    let mut origen = Origen::programa(buf, largo)?;
    let n = a.escribir(h, &mut origen)?;
    if n > 0 {
        avisar_de(&a, en::MODIFICADO);
    }
    Ok(n as i64)
}

/// Lee en una posición dada, sin mover la del abierto.
fn leer_de(h: &Hilo, a: &Abierto, posicion: u64, d: &mut Destino<'_>, espera: bool) -> Res<usize> {
    if !a.puede_leer() {
        return Err(Errno::EBADF);
    }
    if !a.archivo.posicionable() {
        return Err(Errno::ESPIPE);
    }
    a.archivo.leer(h, posicion, d, espera)
}

fn escribir_a(h: &Hilo, a: &Abierto, posicion: u64, origen: &mut Origen<'_>, espera: bool) -> Res<usize> {
    if !a.puede_escribir() {
        return Err(Errno::EBADF);
    }
    if !a.archivo.posicionable() {
        return Err(Errno::ESPIPE);
    }
    // Con `O_APPEND`, Linux agrega también aquí.
    if a.banderas() & o::AGREGAR != 0 {
        return a.archivo.agregar(h, origen, espera).map(|(n, _)| n);
    }
    a.archivo.escribir(h, posicion, origen, espera)
}

fn exigir_posicion(p: u64) -> Res<i64> {
    i64::try_from(p).map_err(|_| Errno::EINVAL)
}

fn leer_en(h: &Hilo, fd: i32, buf: u64, largo: u64, posicion: i64) -> Res {
    let posicion = u64::try_from(posicion).map_err(|_| Errno::EINVAL)?;
    let a = de_verdad(h, fd)?;
    let mut d = Destino::programa(buf, usize::try_from(largo).unwrap_or(usize::MAX))?;
    let n = leer_de(h, &a, posicion, &mut d, a.espera())?;
    if n > 0 {
        avisar_de(&a, en::ACCESO);
    }
    Ok(n as i64)
}

fn escribir_en(h: &Hilo, fd: i32, buf: u64, largo: u64, posicion: i64) -> Res {
    let posicion = u64::try_from(posicion).map_err(|_| Errno::EINVAL)?;
    let a = de_verdad(h, fd)?;
    let largo = cortar_al_limite(h, &a, Some(posicion), usize::try_from(largo).unwrap_or(usize::MAX))?;
    let mut origen = Origen::programa(buf, largo)?;
    let n = escribir_a(h, &a, posicion, &mut origen, a.espera())?;
    if n > 0 {
        avisar_de(&a, en::MODIFICADO);
    }
    Ok(n as i64)
}

/// `readv`, `writev` y sus variantes; `posicion` -1 = la del abierto.
fn vectores(h: &Hilo, fd: i32, iov: u64, cantidad: u64, posicion: i64, banderas: u32, escribe: bool) -> Res {
    const PRIORIDAD: u32 = 0x01;
    const DSYNC: u32 = 0x02;
    const SYNC: u32 = 0x04;
    const SIN_ESPERAR: u32 = 0x08;
    const AGREGAR: u32 = 0x10;
    const SIN_AGREGAR: u32 = 0x20;
    if banderas & !(PRIORIDAD | DSYNC | SYNC | SIN_ESPERAR | AGREGAR | SIN_AGREGAR) != 0 {
        return Err(Errno::EOPNOTSUPP);
    }
    if posicion < -1 {
        return Err(Errno::EINVAL);
    }
    let a = de_verdad(h, fd)?;
    if escribe && !a.puede_escribir() || !escribe && !a.puede_leer() {
        return Err(Errno::EBADF);
    }
    let tramos = usuario::leer_iovec(iov, usize::try_from(cantidad).map_err(|_| Errno::EINVAL)?)?;
    let espera = a.espera() && banderas & SIN_ESPERAR == 0;
    let n = if escribe {
        let total: usize = tramos.iter().map(|t| t.1).sum();
        let lugar = u64::try_from(posicion).ok();
        let largo = cortar_al_limite(h, &a, lugar, total)?;
        let mut origen = Origen::tramos(&acortar(tramos, largo));
        match lugar {
            _ if banderas & AGREGAR != 0 => {
                let (n, fin) = a.archivo.agregar(h, &mut origen, espera)?;
                if lugar.is_none() {
                    *a.posicion.tomar() = fin;
                }
                n
            }
            Some(p) if banderas & SIN_AGREGAR != 0 => a.archivo.escribir(h, p, &mut origen, espera)?,
            Some(p) => escribir_a(h, &a, p, &mut origen, espera)?,
            None => a.escribir(h, &mut origen)?,
        }
    } else {
        let mut d = Destino::tramos(&tramos);
        match u64::try_from(posicion) {
            Ok(p) => leer_de(h, &a, p, &mut d, espera)?,
            Err(_) => a.leer(h, &mut d)?,
        }
    };
    if escribe && banderas & (DSYNC | SYNC) != 0 {
        a.archivo.asegurar(h, banderas & SYNC == 0)?;
    }
    if n > 0 {
        avisar_de(&a, if escribe { en::MODIFICADO } else { en::ACCESO });
    }
    Ok(n as i64)
}

fn acortar(mut tramos: Vec<(u64, usize)>, mut largo: usize) -> Vec<(u64, usize)> {
    for t in &mut tramos {
        t.1 = t.1.min(largo);
        largo -= t.1;
    }
    tramos
}

fn posicionar(h: &Hilo, fd: i32, desplazamiento: i64, desde: u32) -> Res {
    let a = de_verdad(h, fd)?;
    if !a.archivo.posicionable() {
        return Err(Errno::ESPIPE);
    }
    let mut p = a.posicion.tomar();
    let nueva = match a.archivo.buscar_posicion(h, *p, desplazamiento, desde) {
        Some(r) => r?,
        None => {
            let base = match desde {
                0 => 0,
                1 => *p,
                2 => {
                    let e = a.archivo.estado(h)?;
                    if e.es(modo::DIRECTORIO) {
                        return Err(Errno::EINVAL);
                    }
                    e.tamano
                }
                _ => return Err(Errno::EINVAL),
            };
            base.checked_add_signed(desplazamiento).filter(|v| *v <= i64::MAX as u64).ok_or(Errno::EINVAL)?
        }
    };
    *p = nueva;
    i64::try_from(nueva).map_err(|_| Errno::EOVERFLOW)
}

// ---- De un archivo a otro ----------------------------------------------------

/// Mueve hasta `largo` bytes de `entrada` (desde `desde`) a `salida` (en
/// `hacia`, o donde vaya su posición). Devuelve cuántos.
fn copiar(
    h: &Hilo,
    entrada: &Abierto,
    desde: u64,
    salida: &Abierto,
    mut hacia: Option<u64>,
    largo: usize,
) -> Res<usize> {
    let mut hecho = 0usize;
    let mut b = Vec::new();
    while hecho < largo {
        b.clear();
        let pedir = (largo - hecho).min(TROZO_COPIA);
        let posicion = desde.checked_add(hecho as u64).ok_or(Errno::EOVERFLOW)?;
        let leidos = leer_de(h, entrada, posicion, &mut Destino::propia(&mut b, pedir), true);
        let leidos = match leidos {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if hecho == 0 => return Err(e),
            Err(_) => break,
        };
        let mut origen = Origen::propia(&b[..leidos]);
        let escritos = match &mut hacia {
            Some(p) => {
                let n = escribir_a(h, salida, *p, &mut origen, salida.espera());
                if let Ok(n) = n {
                    *p += n as u64;
                }
                n
            }
            None => salida.escribir(h, &mut origen),
        };
        match escritos {
            Ok(n) => {
                hecho += n;
                if n < leidos {
                    break;
                }
            }
            Err(e) if hecho == 0 => return Err(e),
            Err(_) => break,
        }
    }
    Ok(hecho)
}

/// La posición de la que se parte: la que apunta `puntero`, o la del abierto.
fn posicion_de(puntero: u64, a: &Abierto) -> Res<u64> {
    if puntero == 0 {
        return Ok(*a.posicion.tomar());
    }
    u64::try_from(usuario::leer::<i64>(puntero)?).map_err(|_| Errno::EINVAL)
}

/// Deja la posición avanzada donde estaba.
fn avanzar(puntero: u64, a: &Abierto, nueva: u64) -> Res<()> {
    if puntero == 0 {
        *a.posicion.tomar() = nueva;
        return Ok(());
    }
    usuario::escribir(puntero, &(nueva as i64))
}

fn enviar(h: &Hilo, fd_salida: i32, fd_entrada: i32, puntero: u64, largo: u64) -> Res {
    let entrada = de_verdad(h, fd_entrada)?;
    let salida = de_verdad(h, fd_salida)?;
    if !entrada.puede_leer() || !salida.puede_escribir() {
        return Err(Errno::EBADF);
    }
    if !entrada.archivo.posicionable() || salida.banderas() & o::AGREGAR != 0 {
        return Err(Errno::EINVAL);
    }
    let desde = posicion_de(puntero, &entrada)?;
    let largo = usize::try_from(largo).unwrap_or(usize::MAX).min(usuario::MAXIMO_TRANSFERENCIA);
    let n = copiar(h, &entrada, desde, &salida, None, largo)?;
    avanzar(puntero, &entrada, desde + n as u64)?;
    if n > 0 {
        avisar_de(&salida, en::MODIFICADO);
    }
    Ok(n as i64)
}

fn copiar_tramo(h: &Hilo, fd_entrada: i32, p_entrada: u64, fd_salida: i32, p_salida: u64, largo: u64, banderas: u32) -> Res {
    if banderas != 0 {
        return Err(Errno::EINVAL);
    }
    let entrada = de_verdad(h, fd_entrada)?;
    let salida = de_verdad(h, fd_salida)?;
    if !entrada.puede_leer() || !salida.puede_escribir() || salida.banderas() & o::AGREGAR != 0 {
        return Err(Errno::EBADF);
    }
    let (ee, es) = (entrada.archivo.estado(h)?, salida.archivo.estado(h)?);
    if ee.es(modo::DIRECTORIO) || es.es(modo::DIRECTORIO) {
        return Err(Errno::EISDIR);
    }
    if !ee.es(modo::REGULAR) || !es.es(modo::REGULAR) {
        return Err(Errno::EINVAL);
    }
    let desde = posicion_de(p_entrada, &entrada)?;
    let hacia = posicion_de(p_salida, &salida)?;
    let largo = usize::try_from(largo).unwrap_or(usize::MAX).min(usuario::MAXIMO_TRANSFERENCIA);
    // Los tramos de un mismo archivo no se pisan.
    if (ee.aparato, ee.nodo) == (es.aparato, es.nodo) {
        let fin = |p: u64| p.saturating_add(largo as u64);
        if desde < fin(hacia) && hacia < fin(desde) {
            return Err(Errno::EINVAL);
        }
    }
    let largo = cortar_al_limite(h, &salida, Some(hacia), largo)?;
    let n = copiar(h, &entrada, desde, &salida, Some(hacia), largo)?;
    avanzar(p_entrada, &entrada, desde + n as u64)?;
    avanzar(p_salida, &salida, hacia + n as u64)?;
    if n > 0 {
        avisar_de(&salida, en::MODIFICADO);
    }
    Ok(n as i64)
}

// ---- Tamaño, sitio y vaciado -------------------------------------------------

/// `EROFS` si está en un montaje de solo lectura.
fn modificable(montaje: Option<&Arc<Montaje>>) -> Res<()> {
    if montaje.is_some_and(|m| m.solo_lectura) {
        return Err(Errno::EROFS);
    }
    Ok(())
}

fn exigir_tamano(h: &Hilo, tamano: i64) -> Res<u64> {
    let tamano = u64::try_from(tamano).map_err(|_| Errno::EINVAL)?;
    let limite = limite_de(h, limite::ARCHIVO);
    if limite != limite::INFINITO && tamano > limite {
        pasar_del_limite(h);
        return Err(Errno::EFBIG);
    }
    Ok(tamano)
}

fn truncar(h: &Hilo, ruta: u64, tamano: i64) -> Res {
    let tamano = exigir_tamano(h, tamano)?;
    let ruta = usuario::leer_ruta(ruta)?;
    let lugar = para_comprobar(h, rutas::resolver(h, ACTUAL, &ruta, Opciones::default())?)?;
    let e = lugar.nodo.estado(h)?;
    if e.es(modo::DIRECTORIO) {
        return Err(Errno::EISDIR);
    }
    if !e.es(modo::REGULAR) {
        return Err(Errno::EINVAL);
    }
    modificable(lugar.montaje.as_ref())?;
    landlock::al_truncar(h, &lugar, &e)?;
    lugar.nodo.cambiar(h, &CambioEstado { tamano: Some(tamano), ..CambioEstado::default() })?;
    avisar_en(&lugar, en::MODIFICADO);
    Ok(0)
}

fn truncar_abierto(h: &Hilo, fd: i32, tamano: i64) -> Res {
    let tamano = exigir_tamano(h, tamano)?;
    let a = de_verdad(h, fd)?;
    if !a.puede_escribir() || !a.archivo.estado(h)?.es(modo::REGULAR) {
        return Err(Errno::EINVAL);
    }
    landlock::al_truncar_abierto(&a)?;
    a.archivo.cambiar(h, &CambioEstado { tamano: Some(tamano), ..CambioEstado::default() })?;
    avisar_de(&a, en::MODIFICADO);
    Ok(0)
}

fn reservar(h: &Hilo, fd: i32, modo_pedido: u32, desde: i64, largo: i64) -> Res {
    if desde < 0 || largo <= 0 {
        return Err(Errno::EINVAL);
    }
    let a = de_verdad(h, fd)?;
    if !a.puede_escribir() {
        return Err(Errno::EBADF);
    }
    if !a.archivo.posicionable() {
        return Err(Errno::ESPIPE);
    }
    let fin = desde.checked_add(largo).ok_or(Errno::EFBIG)?;
    exigir_tamano(h, fin)?;
    a.archivo.reservar(h, modo_pedido, desde as u64, largo as u64)?;
    avisar_de(&a, en::MODIFICADO);
    Ok(0)
}

fn aconsejar(h: &Hilo, fd: i32, consejo: u32) -> Res {
    let a = de_verdad(h, fd)?;
    if !a.archivo.posicionable() {
        return Err(Errno::ESPIPE);
    }
    if consejo > 5 {
        return Err(Errno::EINVAL);
    }
    Ok(0)
}

fn asegurar(h: &Hilo, fd: i32, solo_datos: bool) -> Res {
    let a = de_verdad(h, fd)?;
    a.archivo.asegurar(h, solo_datos)?;
    Ok(0)
}

/// `sync_file_range`: pide que se vaya escribiendo, no que quede asegurado
/// (para eso está `fsync`). El servicio ya lleva solo lo escrito; se asegura
/// nada más si además se pide esperar a que termine.
fn empezar_a_escribir(h: &Hilo, fd: i32, desde: i64, largo: i64, banderas: u32) -> Res {
    const ESPERAR_ANTES: u32 = 1;
    const ESCRIBIR: u32 = 2;
    const ESPERAR_DESPUES: u32 = 4;
    let a = de_verdad(h, fd)?;
    if banderas & !(ESPERAR_ANTES | ESCRIBIR | ESPERAR_DESPUES) != 0
        || desde < 0
        || largo < 0
        || desde.checked_add(largo).is_none()
    {
        return Err(Errno::EINVAL);
    }
    if !a.archivo.posicionable() {
        return Err(Errno::ESPIPE);
    }
    if banderas & (ESCRIBIR | ESPERAR_DESPUES) == ESCRIBIR | ESPERAR_DESPUES {
        a.archivo.asegurar(h, true)?;
    }
    Ok(0)
}

fn vaciar_todo(h: &Hilo) -> Res {
    h.credenciales().archivos.vaciar_todo().map_err(reales::errno)?;
    Ok(0)
}

// ---- Estado ------------------------------------------------------------------

fn mayor_menor(d: u64) -> (u32, u32) {
    let mayor = ((d >> 8) & 0xfff) | ((d >> 32) & !0xfff);
    let menor = (d & 0xff) | ((d >> 12) & !0xff);
    (mayor as u32, menor as u32)
}

/// `struct stat` de x86_64.
fn escribir_stat(h: &Hilo, dir: u64, e: &Estado) -> Res {
    let marca = |m: Marca| [m.segundos as u64, m.nanosegundos as u64];
    let [a, an] = marca(e.acceso);
    let [m, mn] = marca(e.modificacion);
    let [c, cn] = marca(e.cambio);
    let crudo: [u64; 18] = [
        e.aparato,
        e.nodo,
        u64::from(e.enlaces),
        u64::from(e.modo) | u64::from(espacios::uid_visto(h, e.dueno)) << 32,
        u64::from(espacios::gid_visto(h, e.grupo)),
        e.aparato_propio,
        e.tamano,
        u64::from(e.tamano_bloque),
        e.bloques,
        a,
        an,
        m,
        mn,
        c,
        cn,
        0,
        0,
        0,
    ];
    usuario::escribir(dir, &crudo)?;
    Ok(0)
}

/// El nodo de una ruta relativa a `dirfd`, con las banderas `AT_*` de vacía y
/// de no seguir. Un puntero nulo con `AT_EMPTY_PATH` es la ruta vacía.
fn lugar_en(h: &Hilo, dirfd: i32, ruta: u64, banderas: u32) -> Res<Lugar> {
    let ruta = if ruta == 0 && banderas & AT_VACIA != 0 { Vec::new() } else { usuario::leer_ruta(ruta)? };
    let opciones = Opciones {
        sin_seguir_ultimo: banderas & AT_SIN_SEGUIR != 0,
        vacia: banderas & AT_VACIA != 0,
        resolver: 0,
    };
    rutas::resolver(h, dirfd, &ruta, opciones)
}

/// Si la ruta es la vacía de `AT_EMPTY_PATH` sobre un descriptor.
fn es_el_descriptor(dirfd: i32, ruta: u64, banderas: u32) -> Res<bool> {
    if banderas & AT_VACIA == 0 || dirfd == ACTUAL {
        return Ok(false);
    }
    if ruta == 0 {
        return Ok(true);
    }
    let primero: [u8; 1] = usuario::leer(ruta)?;
    Ok(primero[0] == 0)
}

fn estado_en(h: &Hilo, dirfd: i32, ruta: u64, banderas: u32) -> Res<(Estado, Option<Arc<Montaje>>, Vec<u8>)> {
    if es_el_descriptor(dirfd, ruta, banderas)? {
        let a = obtener(h, dirfd)?;
        let e = a.estado(h)?;
        let (m, r) = a.lugar().map(|l| (l.montaje, l.ruta)).unwrap_or_default();
        return Ok((e, m, r));
    }
    let lugar = lugar_en(h, dirfd, ruta, banderas)?;
    Ok((lugar.nodo.estado(h)?, lugar.montaje, lugar.ruta))
}

fn stat_en(h: &Hilo, dirfd: i32, ruta: u64, destino: u64, banderas: u32) -> Res {
    if banderas & !(AT_SIN_SEGUIR | AT_SIN_AUTOMONTAR | AT_VACIA | AT_SINCRONIZAR) != 0 {
        return Err(Errno::EINVAL);
    }
    let (e, _, _) = estado_en(h, dirfd, ruta, banderas)?;
    escribir_stat(h, destino, &e)
}

fn stat_de(h: &Hilo, fd: i32, destino: u64) -> Res {
    let e = obtener(h, fd)?.estado(h)?;
    escribir_stat(h, destino, &e)
}

fn statx(h: &Hilo, dirfd: i32, ruta: u64, banderas: u32, pedido: u32, destino: u64) -> Res {
    const BASICOS: u32 = 0x7ff;
    const CREACION: u32 = 0x800;
    const MONTAJE: u32 = 0x1000;
    const RAIZ_DE_MONTAJE: u64 = 0x2000;
    if banderas & !(AT_SIN_SEGUIR | AT_SIN_AUTOMONTAR | AT_VACIA | AT_SINCRONIZAR) != 0
        || banderas & AT_SINCRONIZAR == AT_SINCRONIZAR
        || pedido & 0x8000_0000 != 0
    {
        return Err(Errno::EINVAL);
    }
    let (e, montaje, ruta_nodo) = estado_en(h, dirfd, ruta, banderas)?;
    let mut mascara = BASICOS | CREACION;
    let (mut atributos, mut numero) = (0u64, 0u64);
    if let Some(m) = &montaje {
        mascara |= MONTAJE;
        numero = u64::from(m.id);
        if m.punto == ruta_nodo {
            atributos |= RAIZ_DE_MONTAJE;
        }
    }
    let mut c = [0u64; 32];
    c[0] = u64::from(mascara) | u64::from(e.tamano_bloque) << 32;
    c[1] = atributos;
    c[2] = u64::from(e.enlaces) | u64::from(espacios::uid_visto(h, e.dueno)) << 32;
    c[3] = u64::from(espacios::gid_visto(h, e.grupo)) | u64::from(e.modo & 0xffff) << 32;
    c[4] = e.nodo;
    c[5] = e.tamano;
    c[6] = e.bloques;
    c[7] = RAIZ_DE_MONTAJE;
    for (i, m) in [e.acceso, e.creacion, e.cambio, e.modificacion].into_iter().enumerate() {
        c[8 + 2 * i] = m.segundos as u64;
        c[9 + 2 * i] = m.nanosegundos as u64 & 0xffff_ffff;
    }
    let (rm, rn) = mayor_menor(e.aparato_propio);
    let (dm, dn) = mayor_menor(e.aparato);
    c[16] = u64::from(rm) | u64::from(rn) << 32;
    c[17] = u64::from(dm) | u64::from(dn) << 32;
    c[18] = numero;
    usuario::escribir(destino, &c)?;
    Ok(0)
}

/// Si esa identidad tiene los permisos `pide` (4 leer, 2 escribir, 1 ejecutar).
fn tiene(h: &Hilo, e: &Estado, pide: u32, uid: u32, gid: u32, saltar: (bool, bool)) -> bool {
    let c = h.credenciales();
    let bits = if uid == e.dueno {
        e.modo >> 6
    } else if gid == e.grupo || c.grupos.contains(&e.grupo) {
        e.modo >> 3
    } else {
        e.modo
    };
    if bits & pide == pide {
        return true;
    }
    let directorio = e.es(modo::DIRECTORIO);
    let (todo, leer_y_buscar) = saltar;
    todo && (directorio || pide & 1 == 0 || e.modo & 0o111 != 0)
        || leer_y_buscar && pide & 2 == 0 && (directorio || pide == 4)
}

/// Si sus capacidades saltan los permisos de `e`, y si solo para leer y buscar.
/// Los del disco los decide `archivos`, que no sabe de espacios de usuario.
fn saltar_permisos(c: &Credenciales, e: &Estado, m: Option<&Arc<Montaje>>) -> (bool, bool) {
    let del_disco = m.is_none_or(|m| m.sistema == super::montajes::DISCO);
    let puede = |n| if del_disco { c.puede(n) } else { c.puede_con(n, e.dueno, e.grupo) };
    (puede(CAP_DAC), puede(CAP_LEER_BUSCAR))
}

fn acceso(h: &Hilo, dirfd: i32, ruta: u64, pide: u32, banderas: u32) -> Res {
    if pide & !7 != 0 || banderas & !(AT_EFECTIVOS | AT_SIN_SEGUIR | AT_VACIA) != 0 {
        return Err(Errno::EINVAL);
    }
    let (e, montaje, _) = estado_en(h, dirfd, ruta, banderas & (AT_SIN_SEGUIR | AT_VACIA))?;
    if pide == 0 {
        return Ok(0);
    }
    if pide & 2 != 0 && (e.es(modo::REGULAR) || e.es(modo::DIRECTORIO) || e.es(modo::ENLACE)) {
        modificable(montaje.as_ref())?;
    }
    let c = h.credenciales();
    let (uid, gid, saltar) = if banderas & AT_EFECTIVOS != 0 {
        (c.fsuid, c.fsgid, saltar_permisos(&c, &e, montaje.as_ref()))
    } else {
        // Con los reales, las capacidades cuentan solo para root (las permitidas).
        let permitidas = if c.uid == 0 && c.espacio.is_none() { c.capacidades[0] } else { 0 };
        (c.uid, c.gid, (permitidas & 1 << CAP_DAC != 0, permitidas & 1 << CAP_LEER_BUSCAR != 0))
    };
    if !tiene(h, &e, pide, uid, gid, saltar) {
        return Err(Errno::EACCES);
    }
    Ok(0)
}

// ---- Atributos ---------------------------------------------------------------

fn permisos(modo_pedido: u64) -> CambioEstado {
    CambioEstado { permisos: Some(modo_pedido as u32 & 0o7777), ..CambioEstado::default() }
}

fn dueno(h: &Hilo, uid: u64, gid: u64) -> Res<CambioEstado> {
    let c = h.credenciales();
    // -1 = no cambiar.
    let de = |v: u64, cual: Id| match v as u32 {
        u32::MAX => Ok(None),
        n => id_global(c.espacio.as_ref(), cual, n).map(Some).ok_or(Errno::EINVAL),
    };
    Ok(CambioEstado { dueno: de(uid, Id::Uid)?, grupo: de(gid, Id::Gid)?, ..CambioEstado::default() })
}

fn cambiar_lugar(h: &Hilo, lugar: &Lugar, c: &CambioEstado) -> Res {
    // Los permisos de un enlace no se cambian, tampoco por su descriptor.
    if c.permisos.is_some() && lugar.nodo.estado(h)?.es(modo::ENLACE) {
        return Err(Errno::EOPNOTSUPP);
    }
    modificable(lugar.montaje.as_ref())?;
    lugar.nodo.cambiar(h, c)?;
    avisar_en(&lugar, en::ATRIBUTOS);
    Ok(0)
}

fn cambiar_ruta(h: &Hilo, dirfd: i32, ruta: u64, c: &CambioEstado, banderas: u32) -> Res {
    let lugar = lugar_en(h, dirfd, ruta, banderas)?;
    cambiar_lugar(h, &lugar, c)
}

fn cambiar_abierto(h: &Hilo, fd: i32, c: &CambioEstado) -> Res {
    let a = de_verdad(h, fd)?;
    modificable(a.montaje().as_ref())?;
    a.archivo.cambiar(h, c)?;
    avisar_de(&a, en::ATRIBUTOS);
    Ok(0)
}

/// `fchownat` y `fchmodat2`: la ruta, o con `AT_EMPTY_PATH` el descriptor.
fn cambiar_en(h: &Hilo, dirfd: i32, ruta: u64, c: &CambioEstado, banderas: u32) -> Res {
    if banderas & !(AT_SIN_SEGUIR | AT_VACIA) != 0 {
        return Err(Errno::EINVAL);
    }
    if es_el_descriptor(dirfd, ruta, banderas)? {
        // También lo abierto con `O_PATH`.
        let a = obtener(h, dirfd)?;
        return match a.lugar() {
            Some(l) => cambiar_lugar(h, &l, c),
            None => a.archivo.cambiar(h, c).map(|()| 0),
        };
    }
    cambiar_ruta(h, dirfd, ruta, c, banderas)
}

// ---- Tiempos -----------------------------------------------------------------

type Tiempos = [Option<Option<Marca>>; 2];

fn con_tiempos(t: Tiempos) -> CambioEstado {
    CambioEstado { acceso: t[0], modificacion: t[1], ..CambioEstado::default() }
}

fn tiempos_de_utimbuf(h: &Hilo, ruta: u64, dir: u64) -> Res {
    let t: Tiempos = if dir == 0 {
        [Some(None), Some(None)]
    } else {
        let [a, m]: [u64; 2] = usuario::leer(dir)?;
        let marca = |s: u64| Some(Some(Marca { segundos: s as i64, nanosegundos: 0 }));
        [marca(a), marca(m)]
    };
    cambiar_ruta(h, ACTUAL, ruta, &con_tiempos(t), 0)
}

/// `utimes` y `futimesat`: dos `timeval`; con la ruta nula, el descriptor.
fn tiempos_de_timeval(h: &Hilo, dirfd: i32, ruta: u64, dir: u64) -> Res {
    let t: Tiempos = if dir == 0 {
        [Some(None), Some(None)]
    } else {
        let [a, au, m, mu]: [u64; 4] = usuario::leer(dir)?;
        let marca = |s: u64, us: u64| {
            if us >= 1_000_000 {
                return Err(Errno::EINVAL);
            }
            Ok(Some(Some(Marca { segundos: s as i64, nanosegundos: us as i64 * 1000 })))
        };
        [marca(a, au)?, marca(m, mu)?]
    };
    if ruta == 0 && dirfd != ACTUAL {
        return cambiar_abierto(h, dirfd, &con_tiempos(t));
    }
    cambiar_ruta(h, dirfd, ruta, &con_tiempos(t), 0)
}

/// `utimensat`.
fn tiempos_en_ns(h: &Hilo, dirfd: i32, ruta: u64, dir: u64, banderas: u32) -> Res {
    const AHORA: u64 = 0x3fff_ffff;
    const DEJAR: u64 = 0x3fff_fffe;
    if banderas & !(AT_SIN_SEGUIR | AT_VACIA) != 0 {
        return Err(Errno::EINVAL);
    }
    let t: Tiempos = if dir == 0 {
        [Some(None), Some(None)]
    } else {
        let [a, an, m, mn]: [u64; 4] = usuario::leer(dir)?;
        let marca = |s: u64, ns: u64| match ns {
            AHORA => Ok(Some(None)),
            DEJAR => Ok(None),
            0..1_000_000_000 => Ok(Some(Some(Marca { segundos: s as i64, nanosegundos: ns as i64 }))),
            _ => Err(Errno::EINVAL),
        };
        [marca(a, an)?, marca(m, mn)?]
    };
    if t == [None, None] {
        return Ok(0);
    }
    if ruta == 0 && banderas & AT_VACIA == 0 {
        if dirfd == ACTUAL {
            return Err(Errno::EFAULT);
        }
        if banderas != 0 {
            return Err(Errno::EINVAL);
        }
        return cambiar_abierto(h, dirfd, &con_tiempos(t));
    }
    cambiar_en(h, dirfd, ruta, &con_tiempos(t), banderas)
}

// ---- Nombres -----------------------------------------------------------------

/// Un lugar que Landlock va a comprobar: que sea el mismo cuando se use.
fn para_comprobar(h: &Hilo, lugar: Lugar) -> Res<Lugar> {
    if landlock::de_archivos(h).is_some() { rutas::sostener(h, &lugar) } else { Ok(lugar) }
}

/// El directorio y el nombre nuevo o viejo de una ruta.
struct Nombre {
    dir: Lugar,
    nombre: Vec<u8>,
    /// La ruta terminaba en `/`.
    barra: bool,
}

impl Nombre {
    fn leer(h: &Hilo, dirfd: i32, ruta: u64) -> Res<Nombre> {
        let ruta = usuario::leer_ruta(ruta)?;
        let (dir, nombre) = rutas::resolver_padre(h, dirfd, &ruta)?;
        let dir = para_comprobar(h, dir)?;
        Ok(Nombre { dir, nombre, barra: ruta.last() == Some(&b'/') })
    }

    /// Los dos de `rename`. Casi siempre su directorio está escrito igual:
    /// entonces se resuelve una sola vez.
    fn leer_dos(h: &Hilo, dirfd_a: i32, a: u64, dirfd_b: i32, b: u64) -> Res<(Nombre, Nombre)> {
        let ruta_a = usuario::leer_ruta(a)?;
        let (dir_a, nombre_a) = rutas::partir(&ruta_a)?;
        let primero = Nombre {
            dir: para_comprobar(h, rutas::resolver(h, dirfd_a, dir_a, Opciones::default())?)?,
            nombre: nombre_a.to_vec(),
            barra: ruta_a.last() == Some(&b'/'),
        };
        let ruta_b = usuario::leer_ruta(b)?;
        let (dir_b, nombre_b) = rutas::partir(&ruta_b)?;
        let dir = if dirfd_a == dirfd_b && dir_a == dir_b {
            primero.dir.clone()
        } else {
            para_comprobar(h, rutas::resolver(h, dirfd_b, dir_b, Opciones::default())?)?
        };
        let segundo = Nombre { dir, nombre: nombre_b.to_vec(), barra: ruta_b.last() == Some(&b'/') };
        Ok((primero, segundo))
    }

    /// Si no es un nombre de verdad (`.`, `..` o la raíz).
    fn especial(&self) -> bool {
        matches!(self.nombre.as_slice(), b"" | b"." | b"..")
    }

    fn ruta(&self) -> Vec<u8> {
        hijo(&self.dir.ruta, &self.nombre)
    }

    /// Lo que no es un directorio no se crea en `a/`. Como en Linux, si `a` ya
    /// está gana `EEXIST`: con él `ln` sabe que `a/` es la carpeta donde enlazar.
    fn sin_barra(&self, h: &Hilo) -> Res<()> {
        if !self.barra {
            return Ok(());
        }
        self.dir.nodo.buscar(h, &self.nombre)?;
        Err(Errno::EEXIST)
    }

    /// Lo que impide crearlo, salvo que ya esté: eso se dice antes (E-481).
    fn si_falta<T>(&self, h: &Hilo, r: Res<T>) -> Res<T> {
        r.map_err(|e| if self.dir.nodo.buscar(h, &self.nombre).is_ok() { Errno::EEXIST } else { e })
    }
}

fn crear_directorio(h: &Hilo, dirfd: i32, ruta: u64, modo_pedido: u32) -> Res {
    let n = Nombre::leer(h, dirfd, ruta)?;
    if n.especial() || rutas::es_montaje(&n.dir, &n.ruta()) {
        return Err(Errno::EEXIST);
    }
    n.si_falta(h, modificable(n.dir.montaje.as_ref()))?;
    let mascara = h.rutas().mascara.load(Ordering::Relaxed);
    n.si_falta(h, landlock::al_crear(h, &n.dir, &n.nombre, modo::DIRECTORIO))?;
    n.dir.nodo.crear(h, &n.nombre, modo::DIRECTORIO | (modo_pedido & 0o1777 & !mascara), 0)?;
    avisar(n.dir.montaje.as_ref(), &n.dir.ruta, &n.nombre, en::CREADO | en::ES_DIRECTORIO, 0);
    Ok(0)
}

fn crear_nodo(h: &Hilo, dirfd: i32, ruta: u64, modo_pedido: u32, aparato: u64) -> Res {
    let tipo = match modo_pedido & modo::TIPO {
        0 => modo::REGULAR,
        modo::DIRECTORIO => return Err(Errno::EPERM),
        t @ (modo::REGULAR | modo::CARACTERES | modo::BLOQUES | modo::TUBERIA | modo::SOCKET) => t,
        _ => return Err(Errno::EINVAL),
    };
    let n = Nombre::leer(h, dirfd, ruta)?;
    if n.especial() || rutas::es_montaje(&n.dir, &n.ruta()) {
        return Err(Errno::EEXIST);
    }
    n.sin_barra(h)?;
    n.si_falta(h, modificable(n.dir.montaje.as_ref()))?;
    let mascara = h.rutas().mascara.load(Ordering::Relaxed);
    n.si_falta(h, landlock::al_crear(h, &n.dir, &n.nombre, tipo))?;
    let (mayor, menor) = mayor_menor(aparato & 0xffff_ffff);
    n.dir.nodo.crear(h, &n.nombre, tipo | (modo_pedido & 0o7777 & !mascara), numero_aparato(mayor, menor))?;
    avisar(n.dir.montaje.as_ref(), &n.dir.ruta, &n.nombre, en::CREADO, 0);
    Ok(0)
}

fn quitar(h: &Hilo, dirfd: i32, ruta: u64, directorio: bool) -> Res {
    let n = Nombre::leer(h, dirfd, ruta)?;
    if n.especial() {
        return Err(match (directorio, n.nombre.as_slice()) {
            (false, _) => Errno::EISDIR,
            (true, b".") => Errno::EINVAL,
            (true, b"..") => Errno::ENOTEMPTY,
            _ => Errno::EBUSY,
        });
    }
    let entera = n.ruta();
    if rutas::es_montaje(&n.dir, &entera) {
        return Err(Errno::EBUSY);
    }
    modificable(n.dir.montaje.as_ref())?;
    if !directorio && n.barra {
        let es_dir = n.dir.nodo.buscar(h, &n.nombre)?.estado(h)?.es(modo::DIRECTORIO);
        return Err(if es_dir { Errno::EISDIR } else { Errno::ENOTDIR });
    }
    landlock::al_quitar(h, &n.dir, &n.nombre, directorio)?;
    n.dir.nodo.quitar(h, &n.nombre, directorio)?;
    let que = if directorio { en::BORRADO | en::ES_DIRECTORIO } else { en::BORRADO };
    avisar(n.dir.montaje.as_ref(), &n.dir.ruta, &n.nombre, que, 0);
    avisar(n.dir.montaje.as_ref(), &entera, b"", en::PROPIO_BORRADO, 0);
    Ok(0)
}

fn crear_enlace(h: &Hilo, destino: u64, dirfd: i32, ruta: u64) -> Res {
    let destino = usuario::leer_ruta(destino)?;
    if destino.is_empty() {
        return Err(Errno::ENOENT);
    }
    let n = Nombre::leer(h, dirfd, ruta)?;
    if n.especial() || rutas::es_montaje(&n.dir, &n.ruta()) {
        return Err(Errno::EEXIST);
    }
    n.sin_barra(h)?;
    n.si_falta(h, modificable(n.dir.montaje.as_ref()))?;
    n.si_falta(h, landlock::al_crear(h, &n.dir, &n.nombre, modo::ENLACE))?;
    n.dir.nodo.crear_enlace(h, &n.nombre, &destino)?;
    avisar(n.dir.montaje.as_ref(), &n.dir.ruta, &n.nombre, en::CREADO, 0);
    Ok(0)
}

fn mismo_montaje(a: &Lugar, b: &Lugar) -> bool {
    a.montaje.as_ref().map(|m| m.id) == b.montaje.as_ref().map(|m| m.id)
}

fn enlazar(h: &Hilo, dirfd_viejo: i32, viejo: u64, dirfd_nuevo: i32, nuevo: u64, banderas: u32) -> Res {
    if banderas & !(AT_SEGUIR | AT_VACIA) != 0 {
        return Err(Errno::EINVAL);
    }
    let sin_seguir = if banderas & AT_SEGUIR != 0 { 0 } else { AT_SIN_SEGUIR };
    let origen = lugar_en(h, dirfd_viejo, viejo, sin_seguir | (banderas & AT_VACIA))?;
    let origen = para_comprobar(h, origen)?;
    let estado = origen.nodo.estado(h)?;
    let n = Nombre::leer(h, dirfd_nuevo, nuevo)?;
    if n.especial() || rutas::es_montaje(&n.dir, &n.ruta()) {
        return Err(Errno::EEXIST);
    }
    n.sin_barra(h)?;
    n.si_falta(h, modificable(n.dir.montaje.as_ref()))?;
    n.si_falta(h, if mismo_montaje(&origen, &n.dir) { Ok(()) } else { Err(Errno::EXDEV) })?;
    n.si_falta(h, if estado.es(modo::DIRECTORIO) { Err(Errno::EPERM) } else { Ok(()) })?;
    n.si_falta(h, landlock::al_enlazar(h, &origen, &estado, &n.dir, &n.nombre))?;
    n.dir.nodo.enlazar(h, &n.nombre, &origen.nodo)?;
    avisar(n.dir.montaje.as_ref(), &n.dir.ruta, &n.nombre, en::CREADO, 0);
    avisar_en(&origen, en::ATRIBUTOS);
    Ok(0)
}

fn renombrar(h: &Hilo, dirfd_viejo: i32, viejo: u64, dirfd_nuevo: i32, nuevo: u64, banderas: u32) -> Res {
    const SIN_REEMPLAZAR: u32 = 1;
    const INTERCAMBIAR: u32 = 2;
    if !matches!(banderas, 0 | SIN_REEMPLAZAR | INTERCAMBIAR) {
        return Err(Errno::EINVAL);
    }
    let (v, n) = Nombre::leer_dos(h, dirfd_viejo, viejo, dirfd_nuevo, nuevo)?;
    if !mismo_montaje(&v.dir, &n.dir) {
        return Err(Errno::EXDEV);
    }
    if v.especial() || n.especial() {
        return Err(Errno::EBUSY);
    }
    let (antes, despues) = (v.ruta(), n.ruta());
    if rutas::es_montaje(&v.dir, &antes) || rutas::es_montaje(&n.dir, &despues) {
        return Err(Errno::EBUSY);
    }
    modificable(v.dir.montaje.as_ref())?;
    // Para saber si es un directorio (`inotify` y `a/` lo piden).
    let es_dir = v.dir.nodo.buscar(h, &v.nombre)?.estado(h)?.es(modo::DIRECTORIO);
    if (v.barra || n.barra) && !es_dir {
        return Err(Errno::ENOTDIR);
    }
    if es_dir && debajo_de(&despues, &antes).is_some_and(|r| !r.is_empty()) {
        return Err(Errno::EINVAL);
    }
    let otro_es_dir =
        banderas == INTERCAMBIAR && n.dir.nodo.buscar(h, &n.nombre)?.estado(h)?.es(modo::DIRECTORIO);
    if banderas == SIN_REEMPLAZAR && landlock::de_archivos(h).is_some() && n.dir.nodo.buscar(h, &n.nombre).is_ok() {
        return Err(Errno::EEXIST);
    }
    landlock::al_renombrar(h, (&v.dir, &v.nombre), (&n.dir, &n.nombre), banderas == INTERCAMBIAR)?;
    if es_dir || otro_es_dir {
        rutas::renombrar_directorio((&v.dir, &v.nombre, es_dir), (&n.dir, &n.nombre, otro_es_dir), || {
            v.dir.nodo.renombrar(h, &v.nombre, &n.dir.nodo, &n.nombre, banderas)
        })?;
    } else {
        v.dir.nodo.renombrar(h, &v.nombre, &n.dir.nodo, &n.nombre, banderas)?;
    }
    let galleta = GALLETA.fetch_add(1, Ordering::Relaxed);
    let directorio = if es_dir { en::ES_DIRECTORIO } else { 0 };
    avisar(v.dir.montaje.as_ref(), &v.dir.ruta, &v.nombre, en::MOVIDO_DESDE | directorio, galleta);
    avisar(n.dir.montaje.as_ref(), &n.dir.ruta, &n.nombre, en::MOVIDO_HACIA | directorio, galleta);
    avisar(n.dir.montaje.as_ref(), &despues, b"", en::PROPIO_MOVIDO | directorio, 0);
    Ok(0)
}

fn leer_enlace(h: &Hilo, dirfd: i32, ruta: u64, destino: u64, largo: i64) -> Res {
    let largo = usize::try_from(largo).ok().filter(|l| *l > 0).ok_or(Errno::EINVAL)?;
    let ruta = usuario::leer_ruta(ruta)?;
    // La ruta vacía es el enlace abierto en `dirfd` con `O_PATH`.
    let opciones = Opciones { sin_seguir_ultimo: true, vacia: ruta.is_empty(), resolver: 0 };
    let lugar = rutas::resolver(h, dirfd, &ruta, opciones)?;
    let texto = lugar.nodo.leer_enlace(h)?;
    let n = texto.len().min(largo);
    usuario::escribir_bytes(destino, &texto[..n])?;
    Ok(n as i64)
}

// ---- Directorios -------------------------------------------------------------

/// Desde esta posición, `getdents` da los puntos de montaje que no existen en
/// el directorio de debajo.
const DE_MONTAJES: u64 = 1 << 62;

/// Los nombres de los montajes hechos directamente en `lugar` que su sistema
/// no tiene.
fn montajes_sin_entrada(h: &Hilo, lugar: &Lugar) -> Vec<Vec<u8>> {
    let Some((id, montajes)) = lugar.montaje.as_ref().and_then(|m| Some((m.id, m.conjunto.upgrade()?))) else {
        return Vec::new();
    };
    let lista = montajes.foto().0;
    let mut nombres: Vec<Vec<u8>> = Vec::new();
    for m in &lista {
        if m.padre != id || m.punto == b"/" || m.punto == lugar.ruta || padre(&m.punto) != lugar.ruta {
            continue;
        }
        let Some(nombre) = debajo_de(&m.punto, &lugar.ruta) else { continue };
        if nombres.iter().any(|n| n == nombre) || !matches!(lugar.nodo.buscar(h, nombre), Err(Errno::ENOENT)) {
            continue;
        }
        nombres.push(nombre.to_vec());
    }
    nombres
}

fn tipo_dirent(t: comun::archivos::TipoNodo) -> u8 {
    use comun::archivos::TipoNodo;
    match t {
        TipoNodo::Tuberia => 1,
        TipoNodo::AparatoCaracteres => 2,
        TipoNodo::Directorio => 4,
        TipoNodo::AparatoBloques => 6,
        TipoNodo::Archivo => 8,
        TipoNodo::EnlaceSimbolico => 10,
        TipoNodo::Enchufe => 12,
    }
}

/// Agrega un `linux_dirent64` (o el viejo) si cabe en `maximo`.
fn agregar_entrada(
    v: &mut Vec<u8>,
    maximo: usize,
    nueva: bool,
    nodo: u64,
    siguiente: u64,
    tipo: u8,
    nombre: &[u8],
) -> bool {
    // nodo, siguiente, largo; el nuevo lleva el tipo antes del nombre y el
    // viejo al final.
    let cabecera = if nueva { 19 } else { 18 };
    let largo = (cabecera + nombre.len() + if nueva { 1 } else { 2 }).next_multiple_of(8);
    if v.len() + largo > maximo {
        return false;
    }
    let inicio = v.len();
    v.extend_from_slice(&nodo.to_le_bytes());
    v.extend_from_slice(&siguiente.to_le_bytes());
    v.extend_from_slice(&(largo as u16).to_le_bytes());
    if nueva {
        v.push(tipo);
    }
    v.extend_from_slice(nombre);
    v.resize(inicio + largo, 0);
    if !nueva {
        v[inicio + largo - 1] = tipo;
    }
    true
}

fn entradas(h: &Hilo, fd: i32, destino: u64, maximo: usize, nueva: bool) -> Res {
    let a = de_verdad(h, fd)?;
    let maximo = maximo.min(1 << 20);
    let mut posicion = a.posicion.tomar();
    let mut siguiente = *posicion;
    let mut v = Vec::new();
    let mut lleno = false;
    if siguiente < DE_MONTAJES {
        a.archivo.entradas(h, siguiente, &mut |e, sig| {
            if !agregar_entrada(&mut v, maximo, nueva, e.nodo, sig, tipo_dirent(e.tipo), &e.nombre) {
                lleno = true;
                return false;
            }
            siguiente = sig;
            true
        })?;
    }
    if !lleno {
        if let Some(lugar) = a.lugar().filter(|l| l.montaje.is_some()) {
            let extras = montajes_sin_entrada(h, &lugar);
            let hechas = siguiente.saturating_sub(DE_MONTAJES) as usize;
            for (i, nombre) in extras.iter().enumerate().skip(hechas) {
                let sig = DE_MONTAJES + i as u64 + 1;
                if !agregar_entrada(&mut v, maximo, nueva, 1, sig, 4, nombre) {
                    lleno = true;
                    break;
                }
                siguiente = sig;
            }
        }
    }
    if v.is_empty() {
        return if lleno { Err(Errno::EINVAL) } else { Ok(0) };
    }
    usuario::escribir_bytes(destino, &v)?;
    *posicion = siguiente;
    Ok(v.len() as i64)
}

// ---- Directorio actual y raíz ------------------------------------------------

fn directorio_actual(h: &Hilo, destino: u64, largo: u64) -> Res {
    let contexto = h.rutas();
    let actual = contexto.actual_preguntado();
    if actual.borrado(h) {
        return Err(Errno::ENOENT);
    }
    let actual = actual.ruta;
    let raiz = contexto.raiz_preguntada().ruta;
    let mut v: Vec<u8> = match debajo_de(&actual, &raiz) {
        Some(r) => reales::unir(b"/", r),
        None => {
            let mut v = b"(unreachable)".to_vec();
            v.extend_from_slice(&actual);
            v
        }
    };
    v.push(0);
    if (largo as u128) < v.len() as u128 {
        return Err(Errno::ERANGE);
    }
    usuario::escribir_bytes(destino, &v)?;
    Ok(v.len() as i64)
}

/// Un directorio en el que se puede entrar, para `chdir` y `chroot`.
fn para_entrar(h: &Hilo, lugar: Lugar) -> Res<Lugar> {
    let e = lugar.nodo.estado(h)?;
    if !e.es(modo::DIRECTORIO) {
        return Err(Errno::ENOTDIR);
    }
    let c = h.credenciales();
    if !tiene(h, &e, 1, c.fsuid, c.fsgid, saltar_permisos(&c, &e, lugar.montaje.as_ref())) {
        return Err(Errno::EACCES);
    }
    Ok(lugar)
}

/// El directorio de una ruta, sostenido por un abierto para que siga siendo el
/// mismo aunque lo renombren.
fn directorio_sostenido(h: &Hilo, dirfd: i32, ruta: &[u8]) -> Res<Lugar> {
    let a = rutas::abrir(h, dirfd, ruta, o::RUTA | o::DIRECTORIO, 0)?;
    let lugar = a.lugar().ok_or(Errno::ENOTDIR)?;
    para_entrar(h, lugar)
}

fn cambiar_directorio(h: &Hilo, dirfd: i32, ruta: u64) -> Res {
    let ruta = usuario::leer_ruta(ruta)?;
    let lugar = directorio_sostenido(h, dirfd, &ruta)?;
    h.rutas().fijar_actual(lugar);
    Ok(0)
}

fn cambiar_a_abierto(h: &Hilo, fd: i32) -> Res {
    let a = obtener(h, fd)?;
    let lugar = a.lugar().ok_or(Errno::ENOTDIR)?;
    let lugar = para_entrar(h, lugar)?;
    h.rutas().fijar_actual(lugar);
    Ok(0)
}

fn cambiar_raiz(h: &Hilo, ruta: u64) -> Res {
    let ruta = usuario::leer_ruta(ruta)?;
    let lugar = directorio_sostenido(h, ACTUAL, &ruta)?;
    if !h.credenciales().puede_en_su_espacio(CAP_RAIZ) {
        return Err(Errno::EPERM);
    }
    h.rutas().fijar_raiz(lugar);
    Ok(0)
}

/// `CAP_SYS_ADMIN` sobre el espacio de montajes de `h`.
fn puede_montar(h: &Hilo) -> Res<()> {
    let suyo = espacios::puede_sobre(&h.credenciales(), h.rutas().montajes.dueno.as_ref(), CAP_ADMINISTRAR);
    if !suyo {
        return Err(Errno::EPERM);
    }
    landlock::al_montar(h)
}

/// `pivot_root(nueva, vieja)`: el montaje `nueva` pasa a ser la raíz del espacio
/// y el de antes queda en `vieja`. La raíz de una distribución no se mueve, como
/// la de un Linux que sigue en su `rootfs` inicial; la de una copia, sí.
fn cambiar_raiz_del_sistema(h: &Hilo, nueva: u64, vieja: u64) -> Res {
    puede_montar(h)?;
    let (nueva, vieja) = (usuario::leer_ruta(nueva)?, usuario::leer_ruta(vieja)?);
    let de_directorio = |ruta: &[u8]| -> Res<Lugar> {
        let l = rutas::resolver(h, ACTUAL, ruta, Opciones::default())?;
        if l.nodo.estado(h)?.es(modo::DIRECTORIO) { Ok(l) } else { Err(Errno::ENOTDIR) }
    };
    let (mut nueva, mut vieja) = (de_directorio(&nueva)?, de_directorio(&vieja)?);
    let contexto = h.rutas();
    let montajes = &contexto.montajes;
    if montajes.espacio == 0 {
        return Err(Errno::EINVAL);
    }
    let turno = rutas::RENOMBRANDO.tomar();
    nueva.corregir();
    vieja.corregir();
    let vieja = montajes.encima_de(&vieja)?;
    let raiz = contexto.raiz();
    let (Some(r), Some(n)) = (&raiz.montaje, &nueva.montaje) else { return Err(Errno::EINVAL) };
    // Las dos tienen que ser la raíz de su montaje.
    if raiz.ruta != r.punto || nueva.ruta != n.punto {
        return Err(Errno::EINVAL);
    }
    let (n, sitio) = montajes.pivotar(r.id, n.id, &vieja)?;
    let ahora = Lugar { nodo: n.raiz.clone(), ruta: n.punto.clone(), montaje: Some(n), al_dia: montajes.numero() };
    rutas::mudar_raices((r.id, &sitio), &ahora);
    drop(turno);
    rutas::recortar_cambios();
    Ok(0)
}

// ---- Montajes ----------------------------------------------------------------

/// El valor de una opción `nombre=valor` de `mount`.
fn opcion<'a>(opciones: &'a str, nombre: &str) -> Option<&'a str> {
    opciones.split(',').find_map(|o| o.strip_prefix(nombre)?.strip_prefix('='))
}

/// Las banderas de `mount` que cambian cómo se reparte un montaje.
const PROPAGACION: u64 = 0xf << 17;

/// El reparto que piden; solo puede ser uno.
fn reparto_de(banderas: u64) -> Res<Reparto> {
    const SIN_ENLAZAR: u64 = 1 << 17;
    const PRIVADO: u64 = 1 << 18;
    const ESCLAVO: u64 = 1 << 19;
    const COMPARTIDO: u64 = 1 << 20;
    match banderas {
        SIN_ENLAZAR => Ok(Reparto::SinEnlazar),
        PRIVADO => Ok(Reparto::Privado),
        ESCLAVO => Ok(Reparto::Esclavo),
        COMPARTIDO => Ok(Reparto::Compartido),
        _ => Err(Errno::EINVAL),
    }
}

/// `mount_setattr`: cambia las opciones y el reparto del montaje que empieza en
/// un lugar, o de él y todos los de debajo (`AT_RECURSIVE`): todos o ninguno.
fn cambiar_atributos_de_montaje(h: &Hilo, dirfd: i32, ruta: u64, banderas: u32, como: u64, largo: u64) -> Res {
    const RECURSIVO: u32 = 0x8000;
    const CONOCIDOS: u64 = 0xf
        | atributo::HORAS
        | atributo::SIN_HORAS_EN_DIRECTORIOS
        | atributo::CON_MAPA
        | atributo::SIN_SEGUIR_ENLACES;
    if banderas & !(AT_SIN_SEGUIR | AT_VACIA | AT_SIN_AUTOMONTAR | RECURSIVO) != 0 {
        return Err(Errno::EINVAL);
    }
    let largo = usize::try_from(largo).map_err(|_| Errno::E2BIG)?;
    let [poner, quitar, reparto, espacio]: [u64; 4] = leer_extensible(como, largo)?;
    puede_montar(h)?;
    if poner == 0 && quitar == 0 && reparto == 0 {
        return Ok(0);
    }
    let reparto = if reparto == 0 { None } else { Some(reparto_de(reparto)?) };
    if (poner | quitar) & !CONOCIDOS != 0 {
        return Err(Errno::EINVAL);
    }
    // Las horas se cambian enteras: se quitan todas y se pone una.
    let horas = (quitar & atributo::HORAS, poner & atributo::HORAS);
    if !matches!(horas, (0, 0) | (atributo::HORAS, 0 | atributo::SIN_HORAS | atributo::HORAS_ESTRICTAS)) {
        return Err(Errno::EINVAL);
    }
    if (poner | quitar) & atributo::CON_MAPA != 0 {
        if poner & atributo::CON_MAPA != 0 {
            obtener(h, i32::try_from(espacio).map_err(|_| Errno::EINVAL)?)?;
        }
        // Lo que contesta un sistema de archivos que no admite ver otros dueños.
        return Err(Errno::EINVAL);
    }
    let mut lugar = lugar_en(h, dirfd, ruta, banderas)?;
    let contexto = h.rutas();
    let montajes = &contexto.montajes;
    let recursivo = banderas & RECURSIVO != 0;
    let turno = rutas::RENOMBRANDO.tomar();
    lugar.corregir();
    let id = lugar.montaje.as_ref().filter(|m| m.punto == lugar.ruta).map(|m| m.id).ok_or(Errno::EINVAL)?;
    montajes.cambiar_atributos(id, recursivo, quitar, poner)?;
    if let Some(r) = reparto {
        montajes.fijar_reparto(id, r, recursivo)?;
    }
    drop(turno);
    rutas::recortar_cambios();
    Ok(0)
}

fn montar(h: &Hilo, fuente: u64, punto: u64, tipo: u64, banderas: u64, datos: u64) -> Res {
    const SOLO_LECTURA: u64 = 1;
    const SIN_SUID: u64 = 2;
    const SIN_APARATOS: u64 = 4;
    const SIN_EJECUTAR: u64 = 8;
    const REMONTAR: u64 = 32;
    const ENLAZADO: u64 = 4096;
    const MOVER: u64 = 8192;
    const RECURSIVO: u64 = 16384;
    const SIN_SEGUIR_ENLACES: u64 = 256;
    const SIN_HORAS: u64 = 1024;
    const SIN_HORAS_EN_DIRECTORIOS: u64 = 2048;
    const FIRMA: u64 = 0xc0ed_0000;
    const HORAS_ESTRICTAS: u64 = 1 << 24;
    // La firma de los programas viejos no son banderas.
    let banderas = if banderas & 0xffff_0000 == FIRMA { banderas & 0xffff } else { banderas };
    puede_montar(h)?;
    let texto = |dir: u64| -> Res<String> {
        if dir == 0 {
            return Ok(String::new());
        }
        Ok(String::from_utf8_lossy(&usuario::leer_cadena(dir, 4095, Errno::ENAMETOOLONG)?).into_owned())
    };
    let punto = usuario::leer_ruta(punto)?;
    let mut destino = rutas::resolver(h, ACTUAL, &punto, Opciones::default())?;
    let contexto = h.rutas();
    let montajes = &contexto.montajes;
    // El montaje del que `l` es la raíz.
    let de_raiz = |l: &Lugar| l.montaje.as_ref().filter(|m| m.punto == l.ruta).map(|m| m.id).ok_or(Errno::EINVAL);
    if banderas & PROPAGACION != 0 && banderas & (REMONTAR | ENLAZADO | MOVER) == 0 {
        let reparto = reparto_de(banderas & PROPAGACION)?;
        let _turno = rutas::RENOMBRANDO.tomar();
        destino.corregir();
        montajes.fijar_reparto(de_raiz(&destino)?, reparto, banderas & RECURSIVO != 0)?;
        return Ok(0);
    }
    let solo_lectura = banderas & SOLO_LECTURA != 0;
    let mut opciones = String::from(if solo_lectura { "ro" } else { "rw" });
    for (bit, nombre) in [
        (SIN_SUID, ",nosuid"),
        (SIN_APARATOS, ",nodev"),
        (SIN_EJECUTAR, ",noexec"),
        (SIN_HORAS, ",noatime"),
        (SIN_HORAS_EN_DIRECTORIOS, ",nodiratime"),
        (SIN_SEGUIR_ENLACES, ",nosymfollow"),
    ] {
        if banderas & bit != 0 {
            opciones.push_str(nombre);
        }
    }
    if banderas & (SIN_HORAS | HORAS_ESTRICTAS) == 0 {
        opciones.push_str(",relatime");
    }
    if banderas & REMONTAR != 0 {
        let turno = rutas::RENOMBRANDO.tomar();
        destino.corregir();
        let id = de_raiz(&destino)?;
        // Sin `MS_BIND` se cambia el sistema de archivos, que es de quien lo estrenó.
        let m = montajes.buscar(id).ok_or(Errno::EINVAL)?;
        if banderas & ENLAZADO == 0 && !espacios::puede_sobre(&h.credenciales(), m.estreno.as_ref(), CAP_ADMINISTRAR) {
            return Err(Errno::EPERM);
        }
        montajes.remontar(id, opciones, solo_lectura)?;
        drop(turno);
        rutas::recortar_cambios();
        return Ok(0);
    }
    let es_dir = |l: &Lugar| -> Res<bool> { Ok(l.nodo.estado(h)?.es(modo::DIRECTORIO)) };
    if banderas & MOVER != 0 {
        let fuente = usuario::leer_ruta(fuente)?;
        let mut origen = rutas::resolver(h, ACTUAL, &fuente, Opciones::default())?;
        let turno = rutas::RENOMBRANDO.tomar();
        origen.corregir();
        destino.corregir();
        let destino = montajes.encima_de(&destino)?;
        if es_dir(&origen)? != es_dir(&destino)? {
            return Err(Errno::ENOTDIR);
        }
        montajes.mover(de_raiz(&origen)?, &destino)?;
        drop(turno);
        rutas::recortar_cambios();
        return Ok(0);
    }
    if banderas & ENLAZADO != 0 {
        let fuente_ruta = usuario::leer_ruta(fuente)?;
        // Abierto: se enlaza ese directorio, se llame como se llame después.
        let abierto = rutas::abrir(h, ACTUAL, &fuente_ruta, o::RUTA, 0)?;
        // Que nada cambie de nombre hasta que esté en la lista.
        let _turno = rutas::RENOMBRANDO.tomar();
        let origen = abierto.lugar().ok_or(Errno::EINVAL)?;
        destino.corregir();
        let destino = montajes.encima_de(&destino)?;
        if es_dir(&origen)? != es_dir(&destino)? {
            return Err(Errno::ENOTDIR);
        }
        if origen.montaje.is_none() {
            // Un espacio de nombres (`/proc/<pid>/ns`) se sostiene montándolo.
            crate::procesos::entrar::enlazable(&origen.nodo, montajes)?;
            montajes.montar_en(&destino, Montaje::nuevo(origen.nodo.clone(), "nsfs", "nsfs", "rw", false))?;
        } else {
            montajes.enlazar(&destino, &origen, banderas & RECURSIVO != 0)?;
        }
        return Ok(0);
    }
    let tipo = texto(tipo)?;
    let datos = texto(datos)?;
    let fuente = texto(fuente)?;
    if !es_dir(&destino)? {
        return Err(Errno::ENOTDIR);
    }
    let c = h.credenciales();
    let suyos = h.datos.espacios.tomar().clone();
    // Lo que muestra un espacio de nombres lo monta quien manda en él.
    let dueno = match tipo.as_str() {
        "tmpfs" | "ramfs" | "devpts" => c.espacio.clone(),
        "proc" => h.proceso.espacio.as_ref().and_then(|e| e.dueno.clone()),
        "sysfs" => suyos.red.as_ref().and_then(|e| e.dueno.clone()),
        "cgroup2" => suyos.grupos.as_ref().and_then(|e| e.dueno.clone()),
        "devtmpfs" => None,
        _ => return Err(Errno::ENODEV),
    };
    if !espacios::puede_sobre(&c, dueno.as_ref(), CAP_ADMINISTRAR) {
        return Err(Errno::EPERM);
    }
    if matches!(tipo.as_str(), "proc" | "sysfs") && !entero_a_la_vista(montajes, &tipo, solo_lectura) {
        return Err(Errno::EPERM);
    }
    let raiz: Arc<dyn Nodo> = match tipo.as_str() {
        "tmpfs" | "ramfs" => {
            let octal = opcion(&datos, "mode").and_then(|v| u32::from_str_radix(v, 8).ok()).unwrap_or(0o1777);
            let numero = |nombre: &str, cual: Id, otro: u32| match opcion(&datos, nombre) {
                None => Ok(otro),
                Some(v) => v.parse().ok().and_then(|n| id_global(c.espacio.as_ref(), cual, n)).ok_or(Errno::EINVAL),
            };
            memoria_temporal::nueva(octal & 0o7777, numero("uid", Id::Uid, c.fsuid)?, numero("gid", Id::Gid, c.fsgid)?)
        }
        "proc" => virtuales::raiz_proc(h.proceso.espacio.as_ref().map_or(0, |e| e.numero)),
        "sysfs" => virtuales::raiz_sys(),
        "cgroup2" => virtuales::raiz_cgroup(),
        "devtmpfs" => virtuales::raiz_dev(),
        "devpts" => crate::terminal::pty::raiz(),
        _ => return Err(Errno::ENODEV),
    };
    let fuente = if fuente.is_empty() { &tipo } else { &fuente };
    let nuevo = Montaje { datos, estreno: dueno, ..Montaje::nuevo(raiz, fuente, &tipo, &opciones, solo_lectura) };
    let _turno = rutas::RENOMBRANDO.tomar();
    destino.corregir();
    montajes.montar_en(&montajes.encima_de(&destino)?, nuevo)?;
    Ok(0)
}

/// En un espacio de otro usuario, `/proc` y `/sys` solo se montan de nuevo si ya
/// se ven enteros: si no, enseñarían lo que alguien tapó.
fn entero_a_la_vista(montajes: &super::montajes::Montajes, tipo: &str, solo_lectura: bool) -> bool {
    let lista = montajes.foto().0;
    montajes.dueno.is_none()
        || lista.iter().any(|m| {
            m.tipo == tipo
                && m.dentro == b"/"
                && (solo_lectura || m.fijas & super::montajes::fija::LECTURA == 0)
                && !lista.iter().any(|x| x.padre == m.id && x.id != m.id && x.atado)
        })
}

fn desmontar(h: &Hilo, punto: u64, banderas: u32) -> Res {
    const SOLTAR: u32 = 2;
    const EXPIRAR: u32 = 4;
    const SIN_SEGUIR: u32 = 8;
    if banderas & !0xf != 0 {
        return Err(Errno::EINVAL);
    }
    puede_montar(h)?;
    let punto = usuario::leer_ruta(punto)?;
    let opciones = Opciones { sin_seguir_ultimo: banderas & SIN_SEGUIR != 0, vacia: false, resolver: 0 };
    let mut lugar = rutas::resolver(h, ACTUAL, &punto, opciones)?;
    if banderas & EXPIRAR != 0 {
        return Err(Errno::EAGAIN);
    }
    let contexto = h.rutas();
    let montajes = &contexto.montajes;
    let _turno = rutas::RENOMBRANDO.tomar();
    lugar.corregir();
    let id = lugar.montaje.as_ref().filter(|m| m.punto == lugar.ruta).ok_or(Errno::EINVAL)?.id;
    let suyos = montajes.por_quitar(id)?;
    // Ocupado si tiene algo montado, o si algún proceso tiene ahí su directorio o
    // algo abierto.
    if banderas & SOLTAR == 0 && (suyos.len() > 1 || en_uso(id)) {
        return Err(Errno::EBUSY);
    }
    montajes.quitar(&suyos);
    Ok(0)
}

fn en_uso(id: u32) -> bool {
    let ahi = |l: &Lugar| l.montaje.as_ref().is_some_and(|m| m.id == id);
    crate::proceso::TABLA.todos().iter().flat_map(|p| p.hilos()).any(|hilo| {
        let rutas = hilo.rutas();
        ahi(&rutas.actual())
            || ahi(&rutas.raiz())
            || hilo.descriptores().todos().iter().any(|(_, d)| d.abierto.lugar().is_some_and(|l| ahi(&l)))
    })
}

// ---- Volúmenes ---------------------------------------------------------------

/// `struct statfs` de x86_64.
fn escribir_volumen(dir: u64, v: &EstadoVolumen, del_montaje: u64) -> Res {
    // `ST_VALID`.
    let banderas = 0x20 | v.banderas | del_montaje;
    let crudo: [u64; 15] = [
        v.tipo,
        v.tamano_bloque,
        v.bloques,
        v.libres,
        v.disponibles,
        v.nodos,
        v.nodos_libres,
        v.tipo ^ v.bloques.rotate_left(32),
        v.nombre_maximo,
        v.tamano_bloque,
        banderas,
        0,
        0,
        0,
        0,
    ];
    usuario::escribir(dir, &crudo)?;
    Ok(0)
}

/// El de un lugar; los sistemas sin cuentas dan las de su tipo.
fn volumen_de(h: &Hilo, lugar: &Lugar, destino: u64) -> Res {
    let tipo = lugar.montaje.as_ref().map(|m| m.tipo.as_str()).unwrap_or("");
    let del_montaje = lugar.montaje.as_ref().map_or(0, |m| m.banderas_de_volumen());
    let v = match lugar.nodo.volumen(h) {
        Err(Errno::ENOSYS) => EstadoVolumen {
            tipo: match tipo {
                "proc" => 0x9fa0,
                "sysfs" => 0x6265_6572,
                "devpts" => 0x1cd1,
                _ => 0x0102_1994,
            },
            tamano_bloque: 4096,
            nombre_maximo: 255,
            ..EstadoVolumen::default()
        },
        v => v?,
    };
    escribir_volumen(destino, &v, del_montaje)
}

fn estado_volumen(h: &Hilo, ruta: u64, destino: u64) -> Res {
    let ruta = usuario::leer_ruta(ruta)?;
    let lugar = rutas::resolver(h, ACTUAL, &ruta, Opciones::default())?;
    volumen_de(h, &lugar, destino)
}

fn estado_volumen_abierto(h: &Hilo, fd: i32, destino: u64) -> Res {
    let a = obtener(h, fd)?;
    match a.lugar() {
        Some(l) if l.montaje.is_some() => volumen_de(h, &l, destino),
        _ => {
            // Tuberías, sockets y los sueltos.
            let e = a.archivo.estado(h)?;
            let tipo = match e.modo & modo::TIPO {
                modo::TUBERIA => 0x5049_5045,
                modo::SOCKET => 0x534F_434B,
                modo::REGULAR => 0x0102_1994,
                _ => 0x0904_1934,
            };
            let v = EstadoVolumen { tipo, tamano_bloque: 4096, nombre_maximo: 255, ..EstadoVolumen::default() };
            escribir_volumen(destino, &v, 0)
        }
    }
}

// ---- fcntl e ioctl -----------------------------------------------------------

fn fcntl(h: &Hilo, fd: i32, orden: u32, argumento: u64) -> Res {
    const DUPLICAR: u32 = 0;
    const VER_DESCRIPTOR: u32 = 1;
    const PONER_DESCRIPTOR: u32 = 2;
    const VER_BANDERAS: u32 = 3;
    const PONER_BANDERAS: u32 = 4;
    const PONER_DUENO: u32 = 8;
    const VER_DUENO: u32 = 9;
    const PONER_SENAL: u32 = 10;
    const VER_SENAL: u32 = 11;
    const PONER_DUENO_EXT: u32 = 15;
    const VER_DUENO_EXT: u32 = 16;
    const PONER_ARRIENDO: u32 = 1024;
    const VER_ARRIENDO: u32 = 1025;
    const DUPLICAR_CERRANDO: u32 = 1030;
    const PONER_TUBERIA: u32 = 1031;
    const VER_TUBERIA: u32 = 1032;
    const PONER_SELLOS: u32 = 1033;
    const VER_SELLOS: u32 = 1034;

    let a = obtener(h, fd)?;
    if a.banderas() & o::RUTA != 0
        && !matches!(orden, DUPLICAR | DUPLICAR_CERRANDO | VER_DESCRIPTOR | PONER_DESCRIPTOR | VER_BANDERAS)
    {
        return Err(Errno::EBADF);
    }
    match orden {
        DUPLICAR | DUPLICAR_CERRANDO => {
            let desde = i32::try_from(argumento).ok().filter(|d| *d >= 0).ok_or(Errno::EINVAL)?;
            if desde as u64 >= limite_de(h, limite::DESCRIPTORES) {
                return Err(Errno::EINVAL);
            }
            poner(h, a, orden == DUPLICAR_CERRANDO, desde)
        }
        VER_DESCRIPTOR => Ok(i64::from(h.descriptores().descriptor(fd)?.cerrar_al_ejecutar)),
        PONER_DESCRIPTOR => h.descriptores().fijar_cerrar_al_ejecutar(fd, argumento & 1 != 0).map(|()| 0),
        VER_BANDERAS => {
            // En x86_64 todo archivo abierto es «grande».
            let grande = if a.tiene_lugar() && a.banderas() & o::RUTA == 0 { o::GRANDE } else { 0 };
            Ok(i64::from(a.banderas() | grande))
        }
        PONER_BANDERAS => {
            a.fijar_banderas(argumento as u32);
            Ok(0)
        }
        PONER_DUENO => {
            a.dueno.store(argumento as i32, Ordering::Relaxed);
            Ok(0)
        }
        VER_DUENO => Ok(i64::from(a.dueno.load(Ordering::Relaxed))),
        PONER_SENAL => {
            let senal = i32::try_from(argumento).ok().filter(|s| (0..=64).contains(s)).ok_or(Errno::EINVAL)?;
            a.senal.store(senal, Ordering::Relaxed);
            Ok(0)
        }
        VER_SENAL => Ok(i64::from(a.senal.load(Ordering::Relaxed))),
        PONER_DUENO_EXT => {
            let [tipo, pid]: [i32; 2] = [usuario::leer::<i32>(argumento)?, usuario::leer::<i32>(argumento + 4)?];
            let dueno = match tipo {
                // Un hilo o un proceso, o un grupo (en negativo).
                0 | 1 => pid,
                2 => pid.checked_neg().ok_or(Errno::EINVAL)?,
                _ => return Err(Errno::EINVAL),
            };
            a.dueno.store(dueno, Ordering::Relaxed);
            Ok(0)
        }
        VER_DUENO_EXT => {
            let d = a.dueno.load(Ordering::Relaxed);
            let (tipo, pid) = if d < 0 { (2, d.checked_neg().unwrap_or(0)) } else { (1, d) };
            usuario::escribir(argumento, &tipo)?;
            usuario::escribir(argumento.checked_add(4).ok_or(Errno::EFAULT)?, &pid)?;
            Ok(0)
        }
        // Sin arriendos: como un sistema de archivos que no los da.
        PONER_ARRIENDO => Err(Errno::EINVAL),
        VER_ARRIENDO => Ok(2),
        PONER_TUBERIA | VER_TUBERIA => match a.archivo.control(h, orden, argumento) {
            Err(Errno::ENOTTY) => Err(Errno::EBADF),
            r => r,
        },
        PONER_SELLOS | VER_SELLOS => match a.archivo.control(h, orden, argumento) {
            Err(Errno::ENOTTY) => Err(Errno::EINVAL),
            r => r,
        },
        5 | 6 | 7 | 36 | 37 | 38 => candados::fcntl(h, &a, orden, argumento),
        _ => Err(Errno::EINVAL),
    }
}

fn ioctl(h: &Hilo, fd: i32, orden: u32, argumento: u64) -> Res {
    const FIGETBSZ: u32 = 2;
    const FIBMAP: u32 = 1;
    const FIONREAD: u32 = 0x541B;
    const FIONBIO: u32 = 0x5421;
    const FIONCLEX: u32 = 0x5450;
    const FIOCLEX: u32 = 0x5451;
    const FIOASYNC: u32 = 0x5452;
    const FICLONE: u32 = 0x4004_9409;
    const FICLONERANGE: u32 = 0x4020_940D;
    const FIDEDUPERANGE: u32 = 0xC018_9436;
    let a = de_verdad(h, fd)?;
    landlock::al_controlar(h, &a, orden)?;
    match orden {
        FIOCLEX | FIONCLEX => h.descriptores().fijar_cerrar_al_ejecutar(fd, orden == FIOCLEX).map(|()| 0),
        FIONBIO | FIOASYNC => {
            let bit = if orden == FIONBIO { o::SIN_ESPERAR } else { o::ASINCRONO };
            let poner = usuario::leer::<i32>(argumento)? != 0;
            a.fijar_banderas(if poner { a.banderas() | bit } else { a.banderas() & !bit });
            Ok(0)
        }
        FIONREAD => match a.archivo.control(h, orden, argumento) {
            Err(Errno::ENOTTY) => {
                let e = a.archivo.estado(h)?;
                if !e.es(modo::REGULAR) {
                    return Err(Errno::ENOTTY);
                }
                let quedan = e.tamano.saturating_sub(*a.posicion.tomar());
                usuario::escribir(argumento, &(quedan.min(i32::MAX as u64) as i32))?;
                Ok(0)
            }
            r => r,
        },
        // Los formatos no comparten tramos entre archivos.
        FICLONE | FICLONERANGE | FIDEDUPERANGE => Err(Errno::EOPNOTSUPP),
        FIGETBSZ if a.archivo.posicionable() => {
            usuario::escribir(argumento, &4096i32)?;
            Ok(0)
        }
        FIBMAP if a.archivo.posicionable() => Err(Errno::EINVAL),
        _ => a.archivo.control(h, orden, argumento),
    }
}

// ---- Atributos extendidos ------------------------------------------------------

/// El lugar de las variantes por ruta, y de las `*xattrat`.
fn de_ruta(h: &Hilo, dirfd: u64, ruta: u64, banderas: u32) -> Res<Lugar> {
    if banderas & !(AT_SIN_SEGUIR | AT_VACIA) != 0 {
        return Err(Errno::EINVAL);
    }
    lugar_en(h, dirfd as i32, ruta, banderas)
}

/// El de las variantes por descriptor.
fn de_fd(h: &Hilo, fd: i32) -> Res<Lugar> {
    de_verdad(h, fd)?;
    rutas::lugar_de_descriptor(h, fd)
}

fn nombre_extendido(dir: u64) -> Res<Vec<u8>> {
    let v = usuario::leer_cadena(dir, 255, Errno::ERANGE)?;
    if v.is_empty() {
        return Err(Errno::ERANGE);
    }
    Ok(v)
}

/// `struct xattr_args`: puntero al valor, su largo y banderas.
fn argumentos_extendidos(dir: u64, largo: u64) -> Res<(u64, u64, u64)> {
    if largo < 16 {
        return Err(Errno::EINVAL);
    }
    let [valor, resto]: [u64; 2] = usuario::leer(dir)?;
    Ok((valor, resto & 0xffff_ffff, resto >> 32))
}

fn poner_extendido(h: &Hilo, lugar: &Lugar, nombre: u64, valor: u64, largo: u64, banderas: u64) -> Res {
    if banderas & !3 != 0 {
        return Err(Errno::EINVAL);
    }
    let nombre = nombre_extendido(nombre)?;
    let largo = usize::try_from(largo).ok().filter(|l| *l <= 65536).ok_or(Errno::E2BIG)?;
    let mut v = vec![0u8; largo];
    if largo > 0 {
        usuario::leer_bytes(valor, &mut v)?;
    }
    modificable(lugar.montaje.as_ref())?;
    lugar.nodo.fijar_atributo_extendido(h, &nombre, Some(&v), banderas as u32)?;
    avisar_en(&lugar, en::ATRIBUTOS);
    Ok(0)
}

fn quitar_extendido(h: &Hilo, lugar: &Lugar, nombre: u64) -> Res {
    let nombre = nombre_extendido(nombre)?;
    modificable(lugar.montaje.as_ref())?;
    lugar.nodo.fijar_atributo_extendido(h, &nombre, None, 0)?;
    avisar_en(&lugar, en::ATRIBUTOS);
    Ok(0)
}

/// Entrega `v` al programa: con `largo` 0 solo dice cuánto es.
fn entregar(v: &[u8], destino: u64, largo: u64) -> Res {
    if largo != 0 {
        if (largo as u128) < v.len() as u128 {
            return Err(Errno::ERANGE);
        }
        usuario::escribir_bytes(destino, v)?;
    }
    Ok(v.len() as i64)
}

fn ver_extendido(h: &Hilo, lugar: &Lugar, nombre: u64, destino: u64, largo: u64) -> Res {
    let nombre = nombre_extendido(nombre)?;
    let v = lugar.nodo.atributo_extendido(h, &nombre)?;
    entregar(&v, destino, largo)
}

fn listar_extendidos(h: &Hilo, lugar: &Lugar, destino: u64, largo: u64) -> Res {
    let mut v = Vec::new();
    for nombre in lugar.nodo.atributos_extendidos(h)? {
        v.extend_from_slice(&nombre);
        v.push(0);
    }
    entregar(&v, destino, largo)
}
