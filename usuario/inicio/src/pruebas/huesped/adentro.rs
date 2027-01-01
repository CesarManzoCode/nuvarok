//! Lo que se prueba desde adentro de un programa con huésped: varios procesos
//! con la misma zona anfitriona y la misma tabla de manijas.
//!
//! `inicio` no tiene zona huésped, así que se lanza a sí mismo con
//! `lanzar_con` y las ranuras 252..248, que dan la vuelta; esa copia corre `correr` y
//! manda por un canal cada resultado: `empieza|nombre` y después
//! `bien|nombre|texto`, `mal|…` o `nosop|…`, y al final `fin`.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::arch::{asm, global_asm};
use core::ptr;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use biblioteca as nv;
use nv::hilo::{self, HiloUnido};
use nv::interfaz::{
    CLON_COPIA_AL_ESCRIBIR, ClasePlanificacion, EstadoHuesped, Llamada, OperacionPaginador, SalidaHuesped,
    derechos, estado_hilo, limite, mapeo, paquete, senales,
};
use nv::llamada;
use nv::memoria::Region;
use nv::sinc::{Condvar, Mutex};
use nv::tiempo::{Duracion, Instante};
use nv::{Canal, Error, Espacio, Evento, Grupo, Hilo, Inicio, Memoria, Paginador, Proceso, Puerto};

use crate::apoyo::{esperar_senal, plazo_ms, unir};
use crate::ensamblador::{Codigo, Reg};
use crate::informe::{Con, Falla, R, dice, exigir};

/// Nombre de la entrega que dice a `inicio` que corra esto.
pub const ENTREGA: &str = "prueba-huesped";
/// Ranuras huésped de todos los procesos de esta prueba.
pub const RANURAS: (u32, u32) = (252, 248);
/// La zona anfitriona, en medio de la huésped.
const ANFITRIONA: core::ops::Range<u64> = 248 << 39..252 << 39;
/// La última página de la zona huésped.
const MAS_ALTA: u64 = (1 << 47) - PAG;
const PAG: u64 = 4096;
const PILA: usize = 64 * 1024;
/// La dirección más baja que un programa puede pedir.
const MAS_BAJA: u64 = 0x1_0000;

/// Dónde va cada cosa en la zona huésped.
const CODIGO: u64 = 0x10_0000;
const DATOS: u64 = 0x20_0000;
const PAGINADA: u64 = 0x30_0000;

/// Trozos del código del huésped (desplazamientos en su página).
const BUCLE: u64 = 0;
const UD2: u64 = 0x40;
const LEER_PAGINADA: u64 = 0x80;
const GUARDAR_YMM7: u64 = 0x100;

struct Adentro {
    canal: Canal,
    grupo: Grupo,
    proceso: Proceso,
    espacio: Espacio,
    cpus: u32,
}

/// Otro proceso de este programa, con su primer hilo corriendo.
struct Otro {
    proceso: Proceso,
    hilo: HiloUnido,
}

impl Otro {
    fn esperar(self, ms: u64) -> Result<i64, Falla> {
        let codigo = unir(self.hilo, ms)?;
        // Con su último hilo termina el proceso.
        esperar_senal(&self.proceso, senales::TERMINADO, ms).en("esperar el fin del otro proceso")?;
        Ok(codigo)
    }
}

/// Crea un proceso junto a `anfitrion` y corre `f` en su primer hilo.
fn otro_en(
    grupo: &Grupo,
    anfitrion: &Proceso,
    nombre: &str,
    f: impl FnOnce(&Espacio) -> i64 + Send + 'static,
) -> Result<Otro, Falla> {
    let (proceso, espacio) = Proceso::crear_huesped(grupo, nombre, anfitrion, RANURAS).en("Proceso::crear_huesped")?;
    let hilo = hilo::crear_en(&proceso, nombre, PILA, true, Box::new(move || f(&espacio))).en("hilo::crear_en(primero)")?;
    Ok(Otro { proceso, hilo })
}

/// Corre `f` en otro proceso y devuelve su resultado.
fn en_otro<T: Send + 'static>(
    a: &Adentro,
    nombre: &str,
    ms: u64,
    f: impl FnOnce(&Espacio) -> T + Send + 'static,
) -> Result<T, Falla> {
    let caja: Arc<Mutex<Option<T>>> = Arc::new(Mutex::new(None));
    let destino = caja.clone();
    let otro = otro_en(&a.grupo, &a.proceso, nombre, move |espacio| {
        let valor = f(espacio);
        *destino.tomar() = Some(valor);
        0
    })?;
    otro.esperar(ms)?;
    let valor = caja.tomar().take();
    valor.ok_or_else(|| Falla::texto("el otro proceso terminó sin dejar resultado"))
}

fn mapear_huesped(espacio: &Espacio, memoria: &Memoria, direccion: u64, largo: u64, permisos: u32) -> Result<(), Falla> {
    // SEGURIDAD: la zona huésped es de la prueba: nada de este programa vive en ella.
    unsafe { espacio.mapear(permisos | mapeo::FIJA | mapeo::ZONA_HUESPED, direccion, memoria, 0, largo) }
        .map(|_| ())
        .en("EspacioMapear(ZONA_HUESPED)")
}

const RW: u32 = mapeo::LEER | mapeo::ESCRIBIR;

fn esperar_hasta(ms: u64, que: &str, mut cumple: impl FnMut() -> bool) -> Result<(), Falla> {
    let fin = Instante::ahora().mas(Duracion::desde_ms(ms));
    while !cumple() {
        exigir(!fin.vencido(), || format!("{que}: no pasó en {ms} ms"))?;
        hilo::ceder();
    }
    Ok(())
}

fn bloqueado(h: &Hilo) -> bool {
    h.info_hilo().is_ok_and(|i| i.estado == estado_hilo::BLOQUEADO)
}

// ---------------------------------------------------------------------------
// Acceso con reparo
// ---------------------------------------------------------------------------

// Lectura y escritura de un byte dentro de un rango con reparo. `leer`
// devuelve el byte; `escribir`, 0; con un fallo sin resolver el núcleo sigue
// en `reparo` con `rax = -DireccionInvalida`.
global_asm!(
    ".text",
    ".globl nuvarok_prueba_reparo_leer",
    "nuvarok_prueba_reparo_leer:",
    "movzx eax, byte ptr [rdi]",
    "ret",
    ".globl nuvarok_prueba_reparo_escribir",
    "nuvarok_prueba_reparo_escribir:",
    "mov byte ptr [rdi], sil",
    "xor eax, eax",
    "ret",
    ".globl nuvarok_prueba_reparo_fin",
    "nuvarok_prueba_reparo_fin:",
    "ret",
);

unsafe extern "C" {
    fn nuvarok_prueba_reparo_leer(direccion: u64) -> i64;
    fn nuvarok_prueba_reparo_escribir(direccion: u64, valor: u8) -> i64;
    fn nuvarok_prueba_reparo_fin();
}

const FALLO: i64 = -(Error::DireccionInvalida as i64);

/// Registra el reparo en el proceso de este hilo.
fn registrar_reparo() -> Result<(), Falla> {
    let inicio = nuvarok_prueba_reparo_leer as unsafe extern "C" fn(u64) -> i64 as usize as u64;
    let fin = nuvarok_prueba_reparo_fin as unsafe extern "C" fn() as usize as u64;
    // SEGURIDAD: los únicos accesos a memoria del rango son los de las dos
    // funciones, que no tocan la pila; seguir en `fin` (`ret`) con el error en
    // `rax` es volver de ellas.
    unsafe { llamada::rango_reparo(inicio, fin, fin) }.en("RangoReparo")
}

fn leer(direccion: u64) -> i64 {
    // SEGURIDAD: con el reparo registrado cualquier dirección es válida.
    unsafe { nuvarok_prueba_reparo_leer(direccion) }
}

/// Escribe en la zona huésped.
fn escribir(direccion: u64, valor: u8) -> i64 {
    debug_assert!(!ANFITRIONA.contains(&direccion));
    // SEGURIDAD: con el reparo registrado cualquier dirección de la zona
    // huésped es válida, y en ella no vive nada de este programa.
    unsafe { nuvarok_prueba_reparo_escribir(direccion, valor) }
}

// ---------------------------------------------------------------------------
// Orden de las pruebas
// ---------------------------------------------------------------------------

pub fn correr(canal: Canal, cpus: u32, mut inicio: Inicio) -> i64 {
    let (Some(proceso), Some(grupo), Some(espacio)) =
        (inicio.tomar_proceso(), inicio.tomar_grupo_raiz(), inicio.tomar_espacio())
    else {
        let _ = canal.escribir("mal|Manijas iniciales|faltan el proceso, el grupo o el espacio propios".as_bytes());
        return 1;
    };
    let a = Arc::new(Adentro { canal, grupo, proceso, espacio, cpus: cpus.max(1) });
    let base = inicio.base_programa();

    probar(&a, "ProcesoCargar con huésped en 252..248", || carga(&a, base));
    probar(&a, "Manijas compartidas entre procesos", || manijas(&a));
    probar(&a, "Futex, Mutex y Condvar entre procesos", || futex(&a));
    probar(&a, "Donación de prioridad entre procesos", || donacion(&a));
    probar(&a, "Fin de un proceso que comparte la zona anfitriona", || fin_de_uno(&a));
    probar(&a, "hilo::crear_en desprendidos y arranque desde otro proceso", || desprendidos(&a));
    probar(&a, "RangoReparo sobre la zona huésped", || reparo(&a));
    probar(&a, "RangoReparo: paginador que falla y memoria acabada", || reparo_paginador_y_memoria(&a));
    probar(&a, "Copia al escribir: padre, hijo y clon de clon", || clones(&a));
    probar(&a, "Copia al escribir: miles de clones seguidos", || muchos_clones(&a));
    probar(&a, "Copia al escribir: procesos hijos con su copia", || procesos_con_copia(&a));
    probar(&a, "Copia al escribir con escritores a la vez", || clones_con_escritores(&a));
    probar(&a, "HuespedExpulsar en otro proceso", || expulsar(&a));
    probar(&a, "HuespedExpulsar durante un fallo del paginador", || expulsar_en_fallo(&a));
    probar(&a, "HuespedExpulsar contra HuespedEntrar", || expulsar_en_carrera(&a));
    probar(&a, "Estado vectorial del huésped entre hilos y CPU", || vectorial(&a));
    probar(&a, "Límites: un millón de manijas y 40000 regiones", || limites(&a));
    probar(&a, "Arrancar el final con este proceso terminado", || preparar_ultimo(&a));
    // `preparar_ultimo` dejó otro proceso esperando a que este termine: sigue
    // él y manda `fin`.
    0
}

fn mandar(canal: &Canal, nombre: &str, resultado: R) {
    let linea = match resultado {
        Ok(texto) => format!("bien|{nombre}|{texto}"),
        Err(f) if f.error() == Some(Error::NoSoportado) => format!("nosop|{nombre}|{f}"),
        Err(f) => format!("mal|{nombre}|{f}"),
    };
    // Si `inicio` ya no escucha no hay a quién decírselo.
    let _ = canal.escribir(linea.as_bytes());
}

fn probar(a: &Adentro, nombre: &str, prueba: impl FnOnce() -> R) {
    let _ = a.canal.escribir(format!("empieza|{nombre}").as_bytes());
    mandar(&a.canal, nombre, prueba());
}

// ---------------------------------------------------------------------------
// Carga, manijas y futex
// ---------------------------------------------------------------------------

fn carga(a: &Adentro, base: u64) -> R {
    let local = 0u8;
    let pila = &raw const local as u64;
    let tiempo = nv::tiempo::pagina().map_or(0, |p| ptr::from_ref(p) as u64);
    for (que, dir) in [("el programa", base), ("la pila", pila), ("la página de tiempo", tiempo)] {
        exigir(ANFITRIONA.contains(&dir), || format!("{que} está en {dir:#x}, dentro de la zona huésped"))?;
    }
    let memoria = Memoria::crear(PAG).en("MemoriaCrear")?;
    registrar_reparo()?;
    for (i, dir) in [MAS_BAJA, ANFITRIONA.start - PAG, ANFITRIONA.end, MAS_ALTA].into_iter().enumerate() {
        mapear_huesped(&a.espacio, &memoria, dir, PAG, RW)?;
        exigir(escribir(dir, 7 + i as u8) == 0 && leer(dir) == 7 + i as i64, || format!("no se pudo usar {dir:#x}"))?;
        // SEGURIDAD: página de la zona huésped que nadie más usa.
        unsafe { a.espacio.desmapear(dir, PAG) }.en("EspacioDesmapear")?;
    }
    // SEGURIDAD: si el núcleo lo aceptara, sería sobre una página sin nada.
    let encima = unsafe { a.espacio.mapear(RW | mapeo::FIJA | mapeo::ZONA_HUESPED, ANFITRIONA.start, &memoria, 0, PAG) };
    exigir(encima.is_err(), || String::from("el huésped pudo mapear en la zona anfitriona"))?;
    Ok(dice(
        "programa, pila y página de tiempo en la zona anfitriona; el huésped usa los bordes de sus dos tramos y no puede mapear en medio",
        format!("base {base:#x}, pila {pila:#x}, tiempo {tiempo:#x}, anfitriona {ANFITRIONA:#x?}"),
    ))
}

fn manijas(a: &Arc<Adentro>) -> R {
    // Una manija abierta allá vale aquí, también después de que ese proceso
    // termine; y una de aquí se cierra allá.
    let mio = Evento::crear().en("EventoCrear")?;
    let numero = mio.en_bruto();
    let suyo = en_otro(a, "manijas", 3000, move |_| {
        let suyo = Evento::crear().en("EventoCrear en el otro")?;
        mio.activar().en("EventoActivar de una manija del primero")?;
        drop(mio);
        Ok::<Evento, Falla>(suyo)
    })??;
    exigir(llamada::manija_info(numero).err() == Some(Error::ManijaInvalida), || {
        String::from("la manija que cerró el otro proceso sigue abierta en este")
    })?;
    suyo.activar().en("EventoActivar de una manija del que terminó")?;
    // Darle una manija a un proceso con la misma tabla no la pierde.
    let id = suyo.info().en("ManijaInfo")?.id;
    let (proceso, _espacio) =
        Proceso::crear_huesped(&a.grupo, "sin-arrancar", &a.proceso, RANURAS).en("Proceso::crear_huesped")?;
    let dada = proceso.dar_manija(suyo.en_manija(), derechos::MISMOS).map_err(|(e, _)| Falla::con_error("ProcesoDarManija", e))?;
    let info = llamada::manija_info(dada).en("ManijaInfo de la dada")?;
    exigir(info.id == id, || format!("la manija dada es del objeto {} y era del {id}", info.id))?;
    let _ = llamada::manija_cerrar(dada);
    // Uno que nunca arrancó termina sin cerrar la tabla de los demás.
    proceso.terminar(0).en("ProcesoTerminar")?;
    drop(proceso);
    a.proceso.info_proceso().en("ProcesoInfo tras terminar uno sin arrancar")?;
    Ok(dice("se abre en uno, se usa y se cierra en otro, y sobrevive al que la abrió", format!("manija {numero}, objeto {id}")))
}

fn futex(a: &Arc<Adentro>) -> R {
    const VUELTAS: u32 = 2000;
    const SUMAS: u64 = 20_000;
    let turno = Arc::new((Mutex::new(0u32), Condvar::new()));
    let suma = Arc::new(Mutex::new(0u64));
    let ids = Arc::new(Mutex::new(Vec::new()));
    let jugar = |mio: u32| {
        let (turno, suma, ids) = (turno.clone(), suma.clone(), ids.clone());
        move || {
            // La manija propia de cada hilo es única en la tabla común.
            if let Ok(h) = Hilo::actual() {
                ids.tomar().push(h.en_bruto());
                core::mem::forget(h);
            }
            for _ in 0..SUMAS {
                *suma.tomar() += 1;
            }
            for i in 0..VUELTAS {
                let mut t = turno.0.tomar();
                while *t != 2 * i + mio {
                    t = turno.1.esperar(t);
                }
                *t += 1;
                turno.1.avisar_todos();
            }
            0
        }
    };
    let (uno, dos) = (jugar(0), jugar(1));
    let inicio = Instante::ahora();
    let alla = otro_en(&a.grupo, &a.proceso, "futex", move |_| uno())?;
    let aqui = hilo::lanzar("futex-aqui", dos).en("HiloCrear")?;
    unir(aqui, 10_000)?;
    alla.esperar(10_000)?;
    let tardo = inicio.transcurrido();
    let (total, turnos) = (*suma.tomar(), *turno.0.tomar());
    let ids = core::mem::take(&mut *ids.tomar());
    for &id in &ids {
        let _ = llamada::manija_cerrar(id);
    }
    exigir(total == 2 * SUMAS && turnos == 2 * VUELTAS, || format!("suma {total}, turnos {turnos}"))?;
    exigir(ids.len() == 2 && ids[0] != ids[1], || format!("manijas propias {ids:?}"))?;
    Ok(dice(
        "dos procesos con el mismo Mutex y Condvar",
        format!("{total} sumas y {turnos} turnos sin perder ninguno en {tardo}"),
    ))
}

fn donacion(a: &Arc<Adentro>) -> R {
    if a.cpus < 2 {
        return Err(Falla::con_error("hace falta más de una CPU", Error::NoSoportado));
    }
    /// Deja el hilo actual con esa prioridad fija en la CPU 1.
    fn fijar(prioridad: i32) -> Result<(), Error> {
        let yo = Hilo::actual()?;
        yo.prioridad(ClasePlanificacion::TiempoRealFifo, prioridad)?;
        yo.afinidad(&[1 << 1])
    }
    // Quien coordina no compite por la CPU 1.
    let yo = Hilo::actual().en("HiloActual")?;
    yo.afinidad(&[1 << 0]).en("HiloAfinidad")?;

    let candado = Arc::new(Mutex::new(()));
    let banderas: Arc<[AtomicBool; 3]> = Arc::new([const { AtomicBool::new(false) }; 3]);
    const TOMADO: usize = 0;
    const SOLTAR: usize = 1;
    const LOGRADO: usize = 2;
    // El de baja prioridad, en otro proceso, tiene el Mutex y gira.
    let (c, b) = (candado.clone(), banderas.clone());
    let bajo = otro_en(&a.grupo, &a.proceso, "bajo", move |_| {
        let fijado = fijar(10);
        let guarda = c.tomar();
        b[TOMADO].store(true, Ordering::Release);
        while !b[SOLTAR].load(Ordering::Acquire) {
            core::hint::spin_loop();
        }
        drop(guarda);
        i64::from(fijado.is_err())
    })?;
    let resultado = (|| {
        esperar_hasta(3000, "el de baja prioridad toma el Mutex", || banderas[TOMADO].load(Ordering::Acquire))?;
        let (c, b) = (candado.clone(), banderas.clone());
        let alto = hilo::lanzar("alto", move || {
            let fijado = fijar(30);
            drop(c.tomar());
            b[LOGRADO].store(true, Ordering::Release);
            i64::from(fijado.is_err())
        })
        .en("HiloCrear")?;
        esperar_hasta(3000, "el de alta prioridad espera el Mutex", || bloqueado(alto.hilo()))?;
        // El de prioridad media ocuparía la CPU medio segundo si el que tiene
        // el Mutex no hubiera recibido la prioridad del que lo espera.
        let b = banderas.clone();
        let medio = hilo::lanzar("medio", move || {
            let fijado = fijar(20);
            let fin = Instante::ahora().mas(Duracion::desde_ms(500));
            while !b[LOGRADO].load(Ordering::Acquire) && !fin.vencido() {
                core::hint::spin_loop();
            }
            i64::from(fijado.is_err())
        })
        .en("HiloCrear")?;
        hilo::dormir(Duracion::desde_ms(50));
        let inicio = Instante::ahora();
        banderas[SOLTAR].store(true, Ordering::Release);
        let logro = esperar_hasta(3000, "el de alta prioridad toma el Mutex", || banderas[LOGRADO].load(Ordering::Acquire));
        let tardo = inicio.transcurrido();
        let codigos = [unir(alto, 3000)?, unir(medio, 3000)?];
        logro?;
        exigir(codigos == [0, 0], || String::from("no se pudo fijar la prioridad o la CPU de un hilo"))?;
        Ok(tardo)
    })();
    banderas[SOLTAR].store(true, Ordering::Release);
    // De vuelta a todas las CPU.
    let todas: [u64; 4] = core::array::from_fn(|i| match a.cpus.saturating_sub(64 * i as u32) {
        0 => 0,
        n if n >= 64 => u64::MAX,
        n => (1 << n) - 1,
    });
    let utiles = a.cpus.div_ceil(64).min(4) as usize;
    yo.afinidad(&todas[..utiles]).en("HiloAfinidad")?;
    let codigo = bajo.esperar(3000)?;
    let tardo = resultado?;
    exigir(codigo == 0, || String::from("no se pudo fijar la prioridad del que tiene el Mutex"))?;
    exigir(tardo < Duracion::desde_ms(200), || {
        format!("tardó {tardo}: el dueño del Mutex, en otro proceso, no recibió la prioridad")
    })?;
    Ok(dice("prioridad 30 espera un Mutex que tiene prioridad 10 en otro proceso, con uno de 20 en medio", format!("lo obtiene en {tardo}")))
}

// ---------------------------------------------------------------------------
// Fin de procesos e hilos
// ---------------------------------------------------------------------------

fn fin_de_uno(a: &Arc<Adentro>) -> R {
    // Termina desde fuera con hilos dormidos y corriendo. Se espera a que los
    // dos estén en su bucle: ahí ya no tienen tomado el asignador ni nada.
    let palabra = Arc::new(AtomicU32::new(0));
    let listos = Arc::new(AtomicU32::new(0));
    let (dormido, l) = (palabra.clone(), listos.clone());
    let otro = otro_en(&a.grupo, &a.proceso, "por-terminar", move |_| {
        l.fetch_add(1, Ordering::AcqRel);
        loop {
            let _ = llamada::futex_esperar(&dormido, 0, plazo_ms(60_000), 0);
        }
    })?;
    let l = listos.clone();
    let girar = move || {
        l.fetch_add(1, Ordering::AcqRel);
        loop {
            core::hint::spin_loop();
        }
    };
    let girador = hilo::crear_en(&otro.proceso, "girador", PILA, false, Box::new(girar)).en("hilo::crear_en")?;
    esperar_hasta(3000, "los dos hilos del otro proceso corren y uno duerme", || {
        listos.load(Ordering::Acquire) == 2 && bloqueado(otro.hilo.hilo())
    })?;
    otro.proceso.terminar(77).en("ProcesoTerminar")?;
    esperar_senal(&otro.proceso, senales::TERMINADO, 3000).en("esperar el fin")?;
    let codigo = otro.proceso.codigo_salida().en("CODIGO_SALIDA")?;
    exigir(codigo == 77, || format!("código {codigo}"))?;
    let terminado = esperar_senal(girador.hilo(), senales::TERMINADO, 3000).en("esperar el hilo que giraba");
    // La pila de los dos sigue siendo de quien los creó: soltar los `HiloUnido` la deja.
    terminado?;
    // Lo de este sigue entero: código, montón, pila, manijas y zona.
    let region = Region::nueva(1 << 20, RW).en("mapear después")?;
    // SEGURIDAD: la región es de esta función y mide 1 MiB.
    unsafe { ptr::write_bytes(region.como_ptr(), 0x5A, 1 << 20) };
    let suma = en_otro(a, "despues", 3000, |_| vec![3u64; 1000].iter().sum::<u64>())?;
    exigir(suma == 3000, || format!("suma {suma}"))?;
    Ok(dice("ProcesoTerminar a uno con un hilo dormido y otro girando", "código 77; los demás siguen con la zona y las manijas"))
}

fn desprendidos(a: &Arc<Adentro>) -> R {
    const HILOS: usize = 64;
    let pilas: Arc<Mutex<Vec<u64>>> = Arc::new(Mutex::new(Vec::with_capacity(HILOS + 2)));
    let (b, p) = (a.clone(), pilas.clone());
    // El otro proceso crea un tercero: a su primer hilo lo arranca un hilo que
    // no es del que creó la zona.
    en_otro(a, "segundo", 10_000, move |_| -> Result<(), Falla> {
        let (tercero, _espacio) =
            Proceso::crear_huesped(&b.grupo, "tercero", &b.proceso, RANURAS).en("Proceso::crear_huesped")?;
        let mut manijas = Vec::new();
        for i in 0..HILOS {
            let p = p.clone();
            let espera = Arc::new(AtomicU32::new(0));
            let e = espera.clone();
            let unido = hilo::crear_en(
                &tercero,
                "suelto",
                PILA,
                i == 0,
                Box::new(move || {
                    let local = 0u8;
                    p.tomar().push(&raw const local as u64);
                    // El primero mantiene vivo su proceso hasta el final.
                    while e.load(Ordering::Acquire) == 0 {
                        let _ = llamada::futex_esperar(&e, 0, plazo_ms(20_000), 0);
                    }
                    0
                }),
            )
            .en("hilo::crear_en")?;
            manijas.push((unido.hilo().duplicar_igual().en("ManijaDuplicar")?, espera));
            unido.desprender();
        }
        // Del último al primero: el que arrancó el proceso termina al final y
        // libera su pila siendo el último hilo de su proceso.
        for (manija, espera) in manijas.iter().rev() {
            espera.store(1, Ordering::Release);
            llamada::futex_despertar(espera, 1, 0).en("FutexDespertar")?;
            esperar_senal(manija, senales::TERMINADO, 3000).en("esperar un hilo desprendido")?;
        }
        esperar_senal(&tercero, senales::TERMINADO, 3000).en("esperar el tercer proceso")?;
        Ok(())
    })??;
    let pilas = core::mem::take(&mut *pilas.tomar());
    exigir(pilas.len() == HILOS, || format!("corrieron {} hilos de {HILOS}", pilas.len()))?;
    let quedan = pilas.iter().filter(|&&d| a.espacio.consultar(d).is_ok()).count();
    exigir(quedan == 0, || format!("{quedan} pilas de {HILOS} siguen mapeadas"))?;
    Ok(dice(format!("{HILOS} hilos desprendidos en un tercer proceso arrancado por el segundo"), "todas las pilas liberadas"))
}

// ---------------------------------------------------------------------------
// Reparo
// ---------------------------------------------------------------------------

fn reparo(a: &Arc<Adentro>) -> R {
    let memoria = Memoria::crear(4 * PAG).en("MemoriaCrear")?;
    memoria.escribir(PAG, &[9]).en("MemoriaEscribir")?;
    en_otro(a, "reparo", 3000, move |espacio| -> Result<(), Falla> {
        registrar_reparo()?;
        mapear_huesped(espacio, &memoria, DATOS, 4 * PAG, RW)?;
        // SEGURIDAD: región de la zona huésped que acaba de mapear.
        unsafe { espacio.proteger(DATOS + PAG, PAG, mapeo::LEER) }.en("EspacioProteger")?;
        // SEGURIDAD: igual.
        unsafe { espacio.proteger(DATOS + 2 * PAG, PAG, 0) }.en("EspacioProteger(nada)")?;
        let casos = [
            ("leer sin región", leer(DATOS + 16 * PAG), FALLO),
            ("escribir sin región", escribir(DATOS + 16 * PAG, 1), FALLO),
            ("leer la dirección 0", leer(0), FALLO),
            ("escribir por demanda", escribir(DATOS, 5), 0),
            ("leer lo escrito", leer(DATOS), 5),
            ("leer lo de solo lectura", leer(DATOS + PAG), 9),
            ("escribir lo de solo lectura", escribir(DATOS + PAG, 1), FALLO),
            ("leer sin permiso", leer(DATOS + 2 * PAG), FALLO),
        ];
        for (que, dio, debia) in casos {
            exigir(dio == debia, || format!("{que}: {dio} y debía ser {debia}"))?;
        }
        Ok(())
    })??;
    Ok(dice("el anfitrión toca la zona huésped de su proceso, que registra su propio rango", "sin región y sin permiso siguen en el reparo"))
}

fn reparo_paginador_y_memoria(a: &Arc<Adentro>) -> R {
    let paginador = Paginador::crear(0).en("PaginadorCrear")?;
    let puerto = Puerto::crear().en("PuertoCrear")?;
    let paginada = paginador.crear_memoria(&puerto, 1, PAG, 0).en("PaginadorCrearMemoria")?;
    let suya = paginada.duplicar_igual().map(Memoria::desde_manija).en("ManijaDuplicar")?;
    let lector = otro_en(&a.grupo, &a.proceso, "paginador", move |espacio| {
        if registrar_reparo().is_err() || mapear_huesped(espacio, &suya, PAGINADA, PAG, RW).is_err() {
            return 1;
        }
        leer(PAGINADA)
    })?;
    let p = puerto.esperar_uno(plazo_ms(3000)).en("PuertoEsperar")?;
    exigir(p.tipo == paquete::PAGINADOR_LEER, || format!("paquete de tipo {}", p.tipo))?;
    paginador
        .operar(&paginada, OperacionPaginador::Fallar, p.datos[1], p.datos[2], Error::Hardware as u64)
        .en("PaginadorOperar(Fallar)")?;
    let dio = lector.esperar(3000)?;
    exigir(dio == FALLO, || format!("con el paginador fallando dio {dio} y debía ser {FALLO}"))?;

    // Memoria acabada: el otro proceso vive en un grupo con límite duro.
    const PAGINAS: u64 = 1024;
    let grupo = a.grupo.crear_hijo(0).en("GrupoCrear")?;
    let limitado = grupo.duplicar_igual().map(Grupo::desde_manija).en("ManijaDuplicar")?;
    let escritas = Arc::new(AtomicU64::new(0));
    let cuenta = escritas.clone();
    let otro = otro_en(&grupo, &a.proceso, "sin-memoria", move |espacio| {
        let correr = || -> Result<i64, Falla> {
            registrar_reparo()?;
            let memoria = Memoria::crear(PAGINAS * PAG).en("MemoriaCrear")?;
            mapear_huesped(espacio, &memoria, DATOS, PAGINAS * PAG, RW)?;
            let usada = limitado.info_grupo().en("GrupoInfo")?.memoria;
            limitado.limite(limite::MEMORIA_DURO, usada + 64 * PAG).en("GrupoLimite")?;
            let mut i = 0;
            while i < PAGINAS && escribir(DATOS + i * PAG, 1) == 0 {
                i += 1;
            }
            cuenta.store(i, Ordering::Release);
            // Con lugar otra vez, la misma página se puede usar.
            limitado.limite(limite::MEMORIA_DURO, u64::MAX).en("GrupoLimite")?;
            Ok(if i < PAGINAS { escribir(DATOS + i * PAG, 1) } else { 0 })
        };
        correr().unwrap_or(-1000)
    })?;
    let dio = otro.esperar(10_000)?;
    let n = escritas.load(Ordering::Acquire);
    exigir(dio == 0, || format!("tras subir el límite la escritura dio {dio}"))?;
    exigir(n > 0 && n < PAGINAS, || format!("escribió {n} páginas de {PAGINAS} con lugar para unas 64"))?;
    Ok(dice(
        "el paginador contesta Fallar; luego un grupo con límite duro se queda sin memoria",
        format!("los dos siguen en el reparo; escribió {n} páginas, y al subir el límite la que falló"),
    ))
}

// ---------------------------------------------------------------------------
// Copia al escribir
// ---------------------------------------------------------------------------

fn byte_de(memoria: &Memoria, desplazamiento: u64) -> Result<u8, Falla> {
    let mut b = [0u8];
    memoria.leer(desplazamiento, &mut b).en("MemoriaLeer")?;
    Ok(b[0])
}

fn clonar(memoria: &Memoria, largo: u64) -> Result<Memoria, Falla> {
    memoria.clonar(CLON_COPIA_AL_ESCRIBIR, 0, largo).en("MemoriaClonar")
}

fn clones(a: &Arc<Adentro>) -> R {
    let largo = 4 * PAG;
    let padre = Memoria::crear(largo).en("MemoriaCrear")?;
    padre.escribir(0, &vec![1u8; largo as usize]).en("MemoriaEscribir")?;
    registrar_reparo()?;
    mapear_huesped(&a.espacio, &padre, DATOS, largo, RW)?;
    let hijo = clonar(&padre, largo)?;
    // El padre escribe por su mapeo (ya estaba escribible) y no lo ve el hijo.
    exigir(escribir(DATOS, 2) == 0, || String::from("el padre no pudo escribir"))?;
    let nieto = clonar(&hijo, largo)?;
    let visto = en_otro(a, "nieto", 3000, move |espacio| -> Result<[i64; 4], Falla> {
        registrar_reparo()?;
        mapear_huesped(espacio, &nieto, DATOS, largo, RW)?;
        let antes = [leer(DATOS), leer(DATOS + PAG)];
        exigir(escribir(DATOS + PAG, 3) == 0, || String::from("el nieto no pudo escribir"))?;
        Ok([antes[0], antes[1], leer(DATOS + PAG), leer(DATOS + 2 * PAG)])
    })??;
    exigir(visto == [1, 1, 3, 1], || format!("el nieto vio {visto:?} y debía ver [1, 1, 3, 1]"))?;
    let del_padre = [leer(DATOS), leer(DATOS + PAG)];
    let del_hijo = [byte_de(&hijo, 0)?, byte_de(&hijo, PAG)?];
    // SEGURIDAD: región de la zona huésped que mapeó esta función.
    unsafe { a.espacio.desmapear(DATOS, largo) }.en("EspacioDesmapear")?;
    exigir(del_padre == [2, 1] && del_hijo == [1, 1], || format!("padre {del_padre:?}, hijo {del_hijo:?}"))?;
    // Sin el padre, el hijo conserva lo suyo.
    drop(padre);
    exigir(byte_de(&hijo, 3 * PAG)? == 1, || String::from("el hijo perdió una página al irse el padre"))?;
    Ok(dice("padre, hijo y nieto (en otro proceso) escriben cada uno lo suyo", "ninguno ve lo de otro"))
}

/// Espera a que el grupo vuelva a tener a lo más `tope` bytes.
fn esperar_memoria(a: &Adentro, tope: u64) -> Result<u64, Falla> {
    let fin = Instante::ahora().mas(Duracion::desde_ms(2000));
    loop {
        let memoria = a.grupo.info_grupo().en("GrupoInfo")?.memoria;
        if memoria <= tope || fin.vencido() {
            return Ok(memoria);
        }
        hilo::dormir(Duracion::desde_ms(10));
    }
}

fn muchos_clones(a: &Arc<Adentro>) -> R {
    const CLONES: u32 = 5000;
    const PAGINAS: u64 = 16;
    let largo = PAGINAS * PAG;
    registrar_reparo()?;
    let mut actual = Memoria::crear(largo).en("MemoriaCrear")?;
    actual.escribir(0, &vec![0xEEu8; largo as usize]).en("MemoriaEscribir")?;
    let antes = a.grupo.info_grupo().en("GrupoInfo")?.memoria;
    let mut tramos = [0u64; 2];
    for i in 0..CLONES {
        let inicio = Instante::ahora();
        // Cada uno sale del anterior, como un programa que se bifurca en cadena.
        let clon = clonar(&actual, largo)?;
        mapear_huesped(&a.espacio, &clon, DATOS, largo, RW)?;
        let pagina = u64::from(i) % (PAGINAS - 1);
        let dio = [escribir(DATOS + pagina * PAG, i as u8), leer(DATOS + (PAGINAS - 1) * PAG)];
        // SEGURIDAD: región de la zona huésped que mapeó esta vuelta.
        unsafe { a.espacio.desmapear(DATOS, largo) }.en("EspacioDesmapear")?;
        exigir(dio == [0, 0xEE], || format!("en el clon {i}: {dio:?}"))?;
        actual = clon;
        let ns = inicio.transcurrido().como_ns();
        if i < CLONES / 10 {
            tramos[0] += ns;
        } else if i >= CLONES - CLONES / 10 {
            tramos[1] += ns;
        }
    }
    let ultimo = u64::from(CLONES - 1);
    exigir(byte_de(&actual, ultimo % (PAGINAS - 1) * PAG)? == ultimo as u8, || String::from("se perdió la última escritura"))?;
    let despues = esperar_memoria(a, antes + (1 << 20))?;
    let [primeros, ultimos] = tramos.map(|t| t / u64::from(CLONES / 10));
    exigir(despues <= antes + (1 << 20), || format!("el grupo pasó de {antes} a {despues} bytes"))?;
    exigir(ultimos <= primeros.max(1000) * 5, || format!("los primeros tardaban {primeros} ns y los últimos {ultimos} ns"))?;
    Ok(dice(
        format!("{CLONES} clones, cada uno del anterior, con una escritura"),
        format!("{primeros} ns por clon al principio y {ultimos} ns al final; memoria {antes} → {despues} bytes"),
    ))
}

fn procesos_con_copia(a: &Arc<Adentro>) -> R {
    const HIJOS: u32 = 300;
    let largo = 16 * PAG;
    let memoria = Memoria::crear(largo).en("MemoriaCrear")?;
    memoria.escribir(0, &vec![7u8; largo as usize]).en("MemoriaEscribir")?;
    registrar_reparo()?;
    mapear_huesped(&a.espacio, &memoria, DATOS, largo, RW)?;
    let antes = a.grupo.info_grupo().en("GrupoInfo")?.memoria;
    let inicio = Instante::ahora();
    let correr = || -> Result<(), Falla> {
        for i in 0..HIJOS {
            let copia = clonar(&memoria, largo)?;
            let otro = otro_en(&a.grupo, &a.proceso, "bifurcado", move |espacio| {
                if registrar_reparo().is_err() || mapear_huesped(espacio, &copia, DATOS, largo, RW).is_err() {
                    return -1;
                }
                if escribir(DATOS, 1) != 0 {
                    return -2;
                }
                leer(DATOS) * 256 + leer(DATOS + PAG)
            })?;
            // El padre escribe mientras el hijo corre.
            exigir(escribir(DATOS + 2 * PAG, i as u8) == 0, || String::from("el padre no pudo escribir"))?;
            let codigo = otro.esperar(5000)?;
            exigir(codigo == 256 + 7, || format!("el hijo {i} dio {codigo} y debía ser 263"))?;
            exigir(leer(DATOS) == 7, || format!("el padre vio lo que escribió el hijo {i}"))?;
        }
        Ok(())
    };
    let resultado = correr();
    let tardo = inicio.transcurrido();
    // SEGURIDAD: región de la zona huésped que mapeó esta función.
    unsafe { a.espacio.desmapear(DATOS, largo) }.en("EspacioDesmapear")?;
    resultado?;
    let despues = esperar_memoria(a, antes + (2 << 20))?;
    exigir(despues <= antes + (2 << 20), || format!("el grupo pasó de {antes} a {despues} bytes"))?;
    Ok(dice(
        format!("{HIJOS} procesos, cada uno con su copia de la memoria del padre"),
        format!("{} µs cada uno; memoria {antes} → {despues} bytes", tardo.como_ns() / 1000 / u64::from(HIJOS)),
    ))
}

fn clones_con_escritores(a: &Arc<Adentro>) -> R {
    const VUELTAS: u32 = 300;
    let memoria = Memoria::crear(PAG).en("MemoriaCrear")?;
    let parar = Arc::new(AtomicBool::new(false));
    let hechas: Arc<[AtomicU64; 4]> = Arc::new([const { AtomicU64::new(0) }; 4]);
    // Dos hilos en este proceso y dos en otros, todos en la misma página, cada
    // uno con su palabra: cada clon los hace fallar a la vez.
    let mut hilos: Vec<HiloUnido> = Vec::new();
    let mut otros: Vec<Otro> = Vec::new();
    let mapa = crate::apoyo::Mapeo::de(&memoria, PAG as usize, RW)?;
    let escribiente = |i: usize| {
        let (parar, hechas) = (parar.clone(), hechas.clone());
        move |base: u64| {
            // SEGURIDAD: palabra alineada de la página mapeada en `base`, que
            // sigue mapeada mientras corre este hilo; solo la escribe él.
            let palabra = unsafe { &*((base + 8 * i as u64) as *const AtomicU64) };
            let mut n = 0;
            while !parar.load(Ordering::Acquire) {
                n += 1;
                palabra.store(n, Ordering::Release);
            }
            hechas[i].store(n, Ordering::Release);
            0
        }
    };
    let base = mapa.direccion() as u64;
    for i in 0..2 {
        let f = escribiente(i);
        hilos.push(hilo::lanzar("escribe", move || f(base)).en("HiloCrear")?);
    }
    for i in 2..4 {
        let f = escribiente(i);
        let suya = memoria.duplicar_igual().map(Memoria::desde_manija).en("ManijaDuplicar")?;
        otros.push(otro_en(&a.grupo, &a.proceso, "escribe", move |espacio| {
            if mapear_huesped(espacio, &suya, DATOS, PAG, RW).is_err() {
                return 1;
            }
            f(DATOS)
        })?);
    }
    let foto = |m: &Memoria| -> Result<[u8; 32], Falla> {
        let mut b = [0u8; 32];
        m.leer(0, &mut b).en("MemoriaLeer")?;
        Ok(b)
    };
    let mirar = || -> Result<(), Falla> {
        for i in 0..VUELTAS {
            let clon = clonar(&memoria, PAG)?;
            let uno = foto(&clon)?;
            // Una CPU con la traducción vieja seguiría escribiendo en el marco
            // que ahora es del clon.
            for _ in 0..20_000 {
                core::hint::spin_loop();
            }
            exigir(foto(&clon)? == uno, || format!("el clon {i} cambió después de hecho"))?;
        }
        Ok(())
    };
    let resultado = mirar();
    parar.store(true, Ordering::Release);
    let mut codigos = 0;
    for h in hilos {
        codigos += unir(h, 5000)?;
    }
    for o in otros {
        codigos += o.esperar(5000)?;
    }
    resultado?;
    exigir(codigos == 0, || String::from("un escritor no pudo mapear la página"))?;
    let fin = foto(&memoria)?;
    for (i, trozo) in fin.chunks_exact(8).enumerate() {
        let mut b = [0u8; 8];
        b.copy_from_slice(trozo);
        let (quedo, escribio) = (u64::from_le_bytes(b), hechas[i].load(Ordering::Acquire));
        exigir(quedo == escribio, || format!("el escritor {i} dejó {escribio} y en la memoria hay {quedo}"))?;
    }
    let total: u64 = hechas.iter().map(|h| h.load(Ordering::Acquire)).sum();
    Ok(dice(
        format!("{VUELTAS} clones mientras 4 hilos de 3 procesos escriben la misma página"),
        format!("{total} escrituras, ninguna perdida ni vista por un clon"),
    ))
}

// ---------------------------------------------------------------------------
// Huésped
// ---------------------------------------------------------------------------

/// Página con el código del huésped (ver `BUCLE` y los demás).
fn codigo_huesped() -> Result<Memoria, Falla> {
    let mut c = Codigo::nuevo();
    c.bucle();
    c.rellenar_hasta(UD2 as usize);
    c.ud2();
    c.rellenar_hasta(LEER_PAGINADA as usize);
    c.mov_imm(Reg::R11, PAGINADA);
    c.mov_reg_mem(Reg::Rax, Reg::R11, 0);
    c.ud2();
    c.rellenar_hasta(GUARDAR_YMM7 as usize);
    // Espera a que `[rsi]` deje de ser 0 y guarda ymm7 en `[rdi]`:
    // pause; cmp dword ptr [rsi], 0; je -7; vmovdqu [rdi], ymm7; syscall.
    c.emitir(&[0xF3, 0x90, 0x83, 0x3E, 0x00, 0x74, 0xF9, 0xC5, 0xFE, 0x7F, 0x3F]);
    c.syscall();
    let memoria = Memoria::crear(PAG).en("MemoriaCrear(código)")?;
    memoria.escribir(0, c.bytes()).en("MemoriaEscribir(código)")?;
    Ok(memoria)
}

fn estado_en(rip: u64) -> EstadoHuesped {
    let mut estado = EstadoHuesped::default();
    estado.registros.rip = CODIGO + rip;
    estado.registros.rflags = 0x202;
    estado
}

fn expulsar(a: &Arc<Adentro>) -> R {
    let codigo = codigo_huesped()?;
    let palabra = Arc::new(AtomicU32::new(0));
    let paso = Arc::new(AtomicU32::new(0));
    let (w, p) = (palabra.clone(), paso.clone());
    let salidas: Arc<Mutex<Vec<Result<SalidaHuesped, Error>>>> = Arc::new(Mutex::new(Vec::new()));
    let anotar = salidas.clone();
    let otro = otro_en(&a.grupo, &a.proceso, "huesped", move |espacio| {
        if mapear_huesped(espacio, &codigo, CODIGO, PAG, mapeo::LEER | mapeo::EJECUTAR).is_err() {
            return 1;
        }
        let entrar = |rip| {
            let salida = llamada::huesped_entrar(&mut estado_en(rip), 0);
            anotar.tomar().push(salida);
        };
        p.store(1, Ordering::Release);
        // 1. Corriendo: lo expulsan.
        entrar(BUCLE);
        p.store(2, Ordering::Release);
        // 2. Dormido: no lo despierta; queda para la próxima entrada, una sola vez.
        while w.load(Ordering::Acquire) == 0 {
            if llamada::futex_esperar(&w, 0, plazo_ms(10_000), 0) == Err(Error::Interrumpido) {
                p.store(100, Ordering::Release);
            }
        }
        entrar(UD2);
        entrar(UD2);
        0
    })?;
    let manija = otro.hilo.hilo().duplicar_igual().map(Hilo::desde_manija).en("ManijaDuplicar")?;
    let correr = || -> Result<(), Falla> {
        esperar_hasta(3000, "el otro proceso entra al huésped", || paso.load(Ordering::Acquire) == 1)?;
        hilo::dormir(Duracion::desde_ms(20));
        manija.expulsar_huesped().en("HuespedExpulsar corriendo")?;
        esperar_hasta(3000, "el huésped sale", || paso.load(Ordering::Acquire) != 1)?;
        esperar_hasta(3000, "el hilo duerme en el futex", || bloqueado(&manija))?;
        for _ in 0..3 {
            manija.expulsar_huesped().en("HuespedExpulsar dormido")?;
        }
        hilo::dormir(Duracion::desde_ms(30));
        exigir(bloqueado(&manija) && paso.load(Ordering::Acquire) == 2, || {
            String::from("la expulsión despertó a un hilo que dormía en un futex")
        })
    };
    let resultado = correr();
    palabra.store(1, Ordering::Release);
    llamada::futex_despertar(&palabra, 1, 0).en("FutexDespertar")?;
    if resultado.is_err() {
        let _ = manija.expulsar_huesped();
    }
    let codigo = otro.esperar(3000)?;
    resultado?;
    exigir(codigo == 0, || String::from("no se pudo mapear el código del huésped"))?;
    let vistas = core::mem::take(&mut *salidas.tomar());
    let debia = [Ok(SalidaHuesped::Expulsado), Ok(SalidaHuesped::Expulsado), Ok(SalidaHuesped::Excepcion)];
    exigir(vistas == debia, || format!("salidas {vistas:?} y debían ser {debia:?}"))?;
    let terminado = manija.expulsar_huesped();
    exigir(terminado == Err(Error::EstadoIncorrecto), || format!("a un hilo terminado dio {terminado:?}"))?;
    Ok(dice("corriendo, dormido en un futex (tres veces) y terminado", "sale; no lo despierta y cuenta una vez; EstadoIncorrecto"))
}

fn expulsar_en_fallo(a: &Arc<Adentro>) -> R {
    let codigo = codigo_huesped()?;
    let paginador = Paginador::crear(0).en("PaginadorCrear")?;
    let puerto = Puerto::crear().en("PuertoCrear")?;
    let paginada = paginador.crear_memoria(&puerto, 2, PAG, 0).en("PaginadorCrearMemoria")?;
    let suya = paginada.duplicar_igual().map(Memoria::desde_manija).en("ManijaDuplicar")?;
    let otro = otro_en(&a.grupo, &a.proceso, "huesped", move |espacio| {
        if mapear_huesped(espacio, &codigo, CODIGO, PAG, mapeo::LEER | mapeo::EJECUTAR).is_err()
            || mapear_huesped(espacio, &suya, PAGINADA, PAG, RW).is_err()
        {
            return -1;
        }
        match llamada::huesped_entrar(&mut estado_en(LEER_PAGINADA), 0) {
            Ok(salida) => salida as i64,
            Err(e) => -(e as i64) - 100,
        }
    })?;
    let p = puerto.esperar_uno(plazo_ms(3000)).en("PuertoEsperar")?;
    hilo::dormir(Duracion::desde_ms(10));
    let inicio = Instante::ahora();
    otro.hilo.hilo().expulsar_huesped().en("HuespedExpulsar")?;
    let salio = esperar_senal(&otro.proceso, senales::TERMINADO, 1000);
    let tardo = inicio.transcurrido();
    // Por si no salió: que el fallo termine y el proceso también.
    let _ = paginador.operar(&paginada, OperacionPaginador::Fallar, p.datos[1], p.datos[2], Error::Hardware as u64);
    let codigo = otro.esperar(3000)?;
    salio.en("el huésped dormido en el paginador no salió en 1 s")?;
    exigir(codigo == SalidaHuesped::Expulsado as i64, || format!("salió con {codigo} y debía ser Expulsado"))?;
    Ok(dice("el huésped espera una página que el paginador no entrega y otro proceso lo expulsa", format!("sale en {tardo}")))
}

fn expulsar_en_carrera(a: &Arc<Adentro>) -> R {
    const VUELTAS: u32 = 20_000;
    let codigo = codigo_huesped()?;
    let vuelta = Arc::new(AtomicU32::new(0));
    let v = vuelta.clone();
    let otro = otro_en(&a.grupo, &a.proceso, "huesped", move |espacio| {
        if mapear_huesped(espacio, &codigo, CODIGO, PAG, mapeo::LEER | mapeo::EJECUTAR).is_err() {
            return 1;
        }
        for i in 1..=VUELTAS {
            let mut estado = estado_en(BUCLE);
            v.store(i, Ordering::Release);
            if llamada::huesped_entrar(&mut estado, 0) != Ok(SalidaHuesped::Expulsado) {
                return 2;
            }
        }
        0
    })?;
    let inicio = Instante::ahora();
    let correr = || -> Result<(), Falla> {
        for i in 1..=VUELTAS {
            // Justo cuando va a entrar: antes, durante o después de la entrada.
            esperar_hasta(2000, &format!("vuelta {i}: se perdió una expulsión"), || vuelta.load(Ordering::Acquire) >= i || otro.hilo.ha_terminado())?;
            if vuelta.load(Ordering::Acquire) < i {
                return Err(Falla::texto(format!("el huésped salió por otra cosa antes de la vuelta {i}")));
            }
            otro.hilo.hilo().expulsar_huesped().en("HuespedExpulsar")?;
        }
        Ok(())
    };
    let resultado = correr();
    if resultado.is_err() {
        let _ = otro.proceso.terminar(-1);
    }
    let codigo = otro.esperar(3000);
    resultado?;
    let codigo = codigo?;
    exigir(codigo == 0, || format!("el otro proceso terminó con {codigo}"))?;
    Ok(dice(format!("{VUELTAS} expulsiones, cada una justo al entrar"), format!("ninguna perdida, {}", inicio.transcurrido())))
}

/// Área XSAVE en formato estándar, con lugar para x87, SSE y AVX.
#[repr(C, align(64))]
struct AreaVectorial([u8; 4096]);

/// Parte baja de ymm7 y parte alta en `AreaVectorial`.
const YMM7_BAJA: usize = 160 + 7 * 16;
const YMM7_ALTA: usize = 576 + 7 * 16;

fn hay_avx() -> bool {
    let hoja = core::arch::x86_64::__cpuid(1);
    // OSXSAVE y AVX.
    hoja.ecx & (1 << 27) != 0 && hoja.ecx & (1 << 28) != 0
}

fn vectorial(a: &Arc<Adentro>) -> R {
    if !hay_avx() {
        return Err(Falla::con_error("la CPU no tiene AVX", Error::NoSoportado));
    }
    let codigo = codigo_huesped()?;
    let datos = Memoria::crear(PAG).en("MemoriaCrear")?;
    let suyos = datos.duplicar_igual().map(Memoria::desde_manija).en("ManijaDuplicar")?;
    // Hilos de este proceso que ocupan todas las CPU con otro valor en ymm7.
    let parar = Arc::new(AtomicBool::new(false));
    let mut ruido = Vec::new();
    for _ in 0..a.cpus {
        let parar = parar.clone();
        ruido.push(
            hilo::lanzar("ruido", move || {
                while !parar.load(Ordering::Acquire) {
                    // SEGURIDAD: hay AVX (se comprobó); el programa se compila
                    // sin registros vectoriales y nadie más usa ymm7 en este hilo.
                    unsafe { asm!("vpcmpeqd ymm7, ymm7, ymm7", "pause", options(nomem, nostack, preserves_flags)) };
                }
                0
            })
            .en("HiloCrear")?,
        );
    }
    let otro = otro_en(&a.grupo, &a.proceso, "vectorial", move |espacio| {
        if mapear_huesped(espacio, &codigo, CODIGO, PAG, mapeo::LEER | mapeo::EJECUTAR).is_err()
            || mapear_huesped(espacio, &suyos, DATOS, PAG, RW).is_err()
        {
            return -1;
        }
        // El estado con que nace el hilo: FCW y MXCSR normales y ymm7.
        let mut area = Box::new(AreaVectorial([0; 4096]));
        area.0[..2].copy_from_slice(&0x037Fu16.to_le_bytes());
        area.0[24..28].copy_from_slice(&0x1F80u32.to_le_bytes());
        area.0[512] = 0b111;
        area.0[YMM7_BAJA..YMM7_BAJA + 16].fill(0xA5);
        area.0[YMM7_ALTA..YMM7_ALTA + 16].fill(0x3C);
        let mut vuelta = Box::new(AreaVectorial([0; 4096]));
        let mut estado = estado_en(GUARDAR_YMM7);
        estado.registros.rdi = DATOS + 64;
        estado.registros.rsi = DATOS;
        let salida: u64;
        // SEGURIDAD: `area` es un área XSAVE válida y alineada para x87, SSE y
        // AVX y `vuelta` mide lo que esos tres ocupan; `estado` vive durante la
        // llamada. El programa se compila sin registros vectoriales, así que
        // cambiarlos no le toca nada. La entrada va en el mismo bloque para que
        // el huésped reciba justo lo que cargó `xrstor`.
        unsafe {
            asm!(
                "xrstor [r12]",
                "mov rax, r14",
                "xor esi, esi",
                "syscall",
                "mov r14, rax",
                "mov eax, 7",
                "xor edx, edx",
                "xsave [r13]",
                in("r12") area.0.as_ptr(),
                in("r13") vuelta.0.as_mut_ptr(),
                inout("r14") Llamada::HuespedEntrar.numero() => salida,
                in("rdi") &raw mut estado,
                inout("eax") 7u32 => _,
                inout("edx") 0u32 => _,
                out("rsi") _,
                out("rcx") _,
                out("r11") _,
                options(nostack),
            );
        }
        if salida != SalidaHuesped::Llamada as u64 {
            return -2;
        }
        let igual = vuelta.0[YMM7_BAJA..YMM7_BAJA + 16].iter().all(|&b| b == 0xA5)
            && vuelta.0[YMM7_ALTA..YMM7_ALTA + 16].iter().all(|&b| b == 0x3C);
        if igual { 0 } else { -3 }
    })?;
    // Pasearlo por las CPU mientras el huésped gira.
    let mut vistas = 0u64;
    let mut pasear = || -> Result<(), Falla> {
        for i in 0..100u32 {
            let cpu = i % a.cpus.min(64);
            otro.hilo.hilo().afinidad(&[1u64 << cpu]).en("HiloAfinidad")?;
            hilo::dormir(Duracion::desde_ms(1));
            let info = otro.hilo.hilo().info_hilo().en("HiloInfo")?;
            vistas |= 1 << (info.cpu % 64);
        }
        Ok(())
    };
    let resultado = pasear();
    datos.escribir(0, &1u32.to_le_bytes()).en("MemoriaEscribir")?;
    let codigo = otro.esperar(5000);
    parar.store(true, Ordering::Release);
    for h in ruido {
        unir(h, 3000)?;
    }
    resultado?;
    let codigo = codigo?;
    exigir(codigo == 0, || {
        format!("código {codigo} (-1 no pudo mapear, -2 salió por otra cosa, -3 el anfitrión no recibió el ymm7 del huésped)")
    })?;
    let mut ymm7 = [0u8; 32];
    datos.leer(64, &mut ymm7).en("MemoriaLeer")?;
    exigir(ymm7[..16] == [0xA5; 16] && ymm7[16..] == [0x3C; 16], || format!("el huésped guardó ymm7 = {ymm7:02x?}"))?;
    exigir(a.cpus < 2 || vistas.count_ones() > 1, || String::from("el hilo no cambió de CPU"))?;
    Ok(dice(
        "ymm7 cargado con xrstor en modo usuario, con todas las CPU ocupadas con otro valor",
        format!("intacto en el huésped y de vuelta tras pasar por {} CPU", vistas.count_ones()),
    ))
}

// ---------------------------------------------------------------------------
// Límites
// ---------------------------------------------------------------------------

fn limites(a: &Arc<Adentro>) -> R {
    const MANIJAS: usize = 1_000_000;
    const REGIONES: u64 = 40_000;
    const POR_OBJETO: u64 = 1000;
    let evento = Evento::crear().en("EventoCrear")?;
    let mut lista: Vec<u32> = Vec::with_capacity(MANIJAS);
    let inicio = Instante::ahora();
    let mut error = None;
    while lista.len() < MANIJAS {
        match llamada::manija_duplicar(evento.en_bruto(), derechos::MISMOS) {
            Ok(m) => lista.push(m),
            Err(e) => {
                error = Some(e);
                break;
            }
        }
    }
    let abiertas = lista.len();
    let ultima_vale = lista.last().is_none_or(|&m| llamada::manija_info(m).is_ok());
    let mal_cerradas = lista.iter().filter(|&&m| llamada::manija_cerrar(m).is_err()).count();
    let tardo_manijas = inicio.transcurrido();
    drop(lista);
    if let Some(e) = error {
        return Err(Falla::con_error(format!("la tabla admitió {abiertas} manijas de {MANIJAS}"), e));
    }
    exigir(ultima_vale && mal_cerradas == 0, || format!("{mal_cerradas} manijas no se pudieron cerrar"))?;

    // Regiones de una página separadas por otra libre, para que no se junten.
    let inicio = Instante::ahora();
    let mut objetos = Vec::new();
    let mut puestas = 0;
    let mut resultado = Ok(());
    'todo: for i in 0..REGIONES / POR_OBJETO {
        let memoria = match Memoria::crear(PAG).en("MemoriaCrear") {
            Ok(m) => m,
            Err(e) => {
                resultado = Err(e);
                break;
            }
        };
        for j in 0..POR_OBJETO {
            let dir = DATOS + (i * POR_OBJETO + j) * 2 * PAG;
            resultado = mapear_huesped(&a.espacio, &memoria, dir, PAG, RW);
            if resultado.is_err() {
                break 'todo;
            }
            puestas += 1;
        }
        objetos.push(memoria);
    }
    registrar_reparo()?;
    let ultima = DATOS + (REGIONES - 1) * 2 * PAG;
    let usable = resultado.is_err() || (escribir(ultima, 4) == 0 && leer(ultima) == 4);
    // SEGURIDAD: rango de la zona huésped que solo usa esta función.
    unsafe { a.espacio.desmapear(DATOS, REGIONES * 2 * PAG) }.en("EspacioDesmapear")?;
    let tardo_regiones = inicio.transcurrido();
    if let Err(falla) = resultado {
        return Err(Falla::texto(format!("tras {puestas} regiones: {falla}")));
    }
    exigir(usable, || String::from("la última región no se pudo usar"))?;
    Ok(dice(
        format!("{abiertas} manijas en una tabla y {puestas} regiones en un espacio, puestas y quitadas"),
        format!("{tardo_manijas} y {tardo_regiones}"),
    ))
}

// ---------------------------------------------------------------------------
// El primero termina
// ---------------------------------------------------------------------------

/// Deja otro proceso que espera a que este termine y sigue solo con lo que
/// comparten.
fn preparar_ultimo(a: &Arc<Adentro>) -> R {
    let b = a.clone();
    let (proceso, espacio) = Proceso::crear_huesped(&a.grupo, "ultimo", &a.proceso, RANURAS).en("Proceso::crear_huesped")?;
    let suyo = proceso.duplicar_igual().map(Proceso::desde_manija).en("ManijaDuplicar")?;
    let unido = hilo::crear_en(
        &proceso,
        "ultimo",
        PILA,
        true,
        Box::new(move || {
            let _espacio = espacio;
            // Solo habla cuando el primero ya no: sus líneas van en orden.
            let _ = esperar_senal(&b.proceso, senales::TERMINADO, 10_000);
            probar(&b, "Sigue el programa sin su primer proceso", || sin_el_primero(&b, &suyo));
            let _ = b.canal.escribir(b"fin");
            0
        }),
    )
    .en("hilo::crear_en")?;
    unido.desprender();
    Ok(dice("un segundo proceso queda corriendo", "este termina ahora"))
}

fn sin_el_primero(a: &Arc<Adentro>, suyo: &Proceso) -> R {
    esperar_senal(&a.proceso, senales::TERMINADO, 5000).en("esperar el fin del primero")?;
    // El asignador y `memoria` mapean por el espacio del que terminó.
    let region = Region::nueva(8 << 20, RW).en("mapear por el espacio del que terminó")?;
    // SEGURIDAD: la región es de esta función y mide 8 MiB.
    unsafe { ptr::write_bytes(region.como_ptr(), 0x11, 8 << 20) };
    drop(region);
    let suma: u64 = vec![1u64; 1 << 20].iter().sum();
    exigir(suma == 1 << 20, || format!("suma {suma}"))?;
    // Hilos y procesos nuevos junto al que queda.
    let cuenta = Arc::new(Mutex::new(0));
    let c = cuenta.clone();
    let h = hilo::crear_en(suyo, "otro-hilo", PILA, false, Box::new(move || { *c.tomar() += 1; 0 })).en("hilo::crear_en")?;
    unir(h, 3000)?;
    let c = cuenta.clone();
    otro_en(&a.grupo, suyo, "nieto", move |_| { *c.tomar() += 1; 0 })?.esperar(3000)?;
    exigir(*cuenta.tomar() == 2, || String::from("no corrieron el hilo y el proceso nuevos"))?;
    let en_el_primero = hilo::lanzar("perdido", || 0).map(|_| ());
    exigir(en_el_primero.is_err(), || String::from("se pudo crear un hilo en el proceso terminado"))?;
    Ok(dice(
        "con el primero terminado: mapea, reserva, crea un hilo y otro proceso",
        format!("todo sirve; hilo::crear, que va al primero, da {en_el_primero:?}"),
    ))
}
