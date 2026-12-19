//! Sincronización: futex (esperar, despertar, mover, compartido entre
//! procesos), y Mutex, Condvar y Semaforo de la biblioteca.

use alloc::format;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicI64, AtomicU32, Ordering};

use biblioteca as nv;
use nv::hilo;
use nv::interfaz::mapeo;
use nv::llamada;
use nv::sinc::{Condvar, Mutex, Semaforo};
use nv::tiempo::{self, Duracion, Instante};
use nv::{Error, Memoria};

use crate::apoyo::{plazo_ms, unir};
use crate::ctx::Ctx;
use crate::hijos::{BASE_COMPARTIDA, BASE_COW, Compartida, Hijo};
use crate::informe::{Con, Falla, Informe, R, dice, exigir};
use crate::programas;

pub fn ejecutar(informe: &mut Informe, ctx: &Ctx) {
    informe.seccion("sincronización");
    informe.probar("FutexEsperar/FutexDespertar (latencia)", latencia);
    informe.probar("FutexEsperar: ValorDistinto y PlazoVencido", errores);
    informe.probar("FutexMover (recolocar esperas)", mover);
    informe.probar("FutexCompartido entre dos procesos", || compartido(ctx));
    informe.probar("Mutex de la biblioteca con 4 hilos", mutex);
    informe.probar("Condvar de la biblioteca (ida y vuelta)", condvar);
    informe.probar("Semaforo de la biblioteca (concurrencia máxima)", semaforo);
}

fn latencia() -> R {
    const RONDAS: usize = 50;
    let palabra = Arc::new(AtomicU32::new(0));
    let despertado = Arc::new(AtomicI64::new(0));
    let hecha = Arc::new(AtomicU32::new(0));
    let (p, d, h) = (Arc::clone(&palabra), Arc::clone(&despertado), Arc::clone(&hecha));
    let esperador = hilo::lanzar("futex-espera", move || {
        for ronda in 1..=RONDAS as u32 {
            loop {
                if p.load(Ordering::Acquire) == ronda {
                    break;
                }
                match llamada::futex_esperar(&p, ronda - 1, nv::interfaz::PLAZO_INFINITO, 0) {
                    Ok(()) | Err(Error::ValorDistinto) | Err(Error::Interrumpido) => {}
                    Err(_) => return -1,
                }
            }
            d.store(tiempo::monotonico(), Ordering::Release);
            h.store(ronda, Ordering::Release);
        }
        0
    })
    .en("HiloCrear")?;
    let mut suma = 0i64;
    let mut peor = 0i64;
    for ronda in 1..=RONDAS as u32 {
        hilo::dormir(Duracion::desde_us(300));
        let antes = tiempo::monotonico();
        palabra.store(ronda, Ordering::Release);
        llamada::futex_despertar(&palabra, 1, 0).en("FutexDespertar")?;
        let limite = Instante::ahora().mas(Duracion::desde_ms(500));
        while hecha.load(Ordering::Acquire) != ronda {
            exigir(!limite.vencido(), || {
                format!("el hilo no despertó en la ronda {}", ronda)
            })?;
            hilo::ceder();
        }
        let tardo = despertado.load(Ordering::Acquire) - antes;
        suma += tardo;
        peor = peor.max(tardo);
    }
    let codigo = unir(esperador, 1000)?;
    exigir(codigo == 0, || format!("el hilo que esperaba salió con {}", codigo))?;
    Ok(dice(
        format!("{} despertares de un hilo dormido en un futex", RONDAS),
        format!(
            "latencia media {} µs, peor {} µs",
            suma / RONDAS as i64 / 1000,
            peor / 1000
        ),
    ))
}

fn errores() -> R {
    let palabra = AtomicU32::new(5);
    let distinto = llamada::futex_esperar(&palabra, 6, plazo_ms(100), 0);
    exigir(distinto == Err(Error::ValorDistinto), || {
        format!("esperar con un valor que no es el actual devolvió {:?}", distinto)
    })?;
    let inicio = Instante::ahora();
    let vencido = llamada::futex_esperar(&palabra, 5, plazo_ms(15), 0);
    let tardo = inicio.transcurrido();
    exigir(vencido == Err(Error::PlazoVencido), || {
        format!("esperar 15 ms sin despertar devolvió {:?}", vencido)
    })?;
    exigir(tardo.como_ns() >= 14_000_000, || {
        format!("PlazoVencido a los {}, antes de los 15 ms", tardo)
    })?;
    let ninguno = llamada::futex_despertar(&palabra, 10, 0).en("FutexDespertar")?;
    exigir(ninguno == 0, || format!("despertó {} hilos cuando no había ninguno", ninguno))?;
    Ok(dice(
        "esperar con un valor distinto, esperar 15 ms sin despertar y despertar a nadie",
        format!("ValorDistinto al instante, PlazoVencido a los {}, 0 despertados", tardo),
    ))
}

fn mover() -> R {
    let origen = Arc::new(AtomicU32::new(0));
    let destino = Arc::new(AtomicU32::new(0));
    let despiertos = Arc::new(AtomicU32::new(0));
    let mut hilos = Vec::new();
    for i in 0..3 {
        let (o, d) = (Arc::clone(&origen), Arc::clone(&despiertos));
        let hilo = hilo::lanzar(&format!("mover-{}", i), move || {
            loop {
                match llamada::futex_esperar(&o, 0, nv::interfaz::PLAZO_INFINITO, 0) {
                    Ok(()) => break,
                    Err(Error::Interrumpido) => {}
                    Err(_) => return -1,
                }
            }
            d.fetch_add(1, Ordering::AcqRel);
            0
        })
        .en("HiloCrear")?;
        hilos.push(hilo);
    }
    hilo::dormir(Duracion::desde_ms(50));
    let tratados = llamada::futex_mover(&origen, 1, &destino, 2, 0).en("FutexMover")?;
    exigir(tratados == 3, || {
        format!("FutexMover trató {} esperas y debía tratar 3 (1 despertada + 2 movidas)", tratados)
    })?;
    hilo::dormir(Duracion::desde_ms(50));
    let tras_mover = despiertos.load(Ordering::Acquire);
    exigir(tras_mover == 1, || {
        format!("tras mover había {} hilos despiertos y debía haber 1", tras_mover)
    })?;
    let despertados = llamada::futex_despertar(&destino, 2, 0).en("FutexDespertar(destino)")?;
    exigir(despertados == 2, || {
        format!("despertar en el destino despertó {} y debía despertar 2", despertados)
    })?;
    for hilo in hilos {
        let codigo = unir(hilo, 2000)?;
        exigir(codigo == 0, || format!("un hilo movido salió con {}", codigo))?;
    }
    let desacuerdo = llamada::futex_mover(&origen, 1, &destino, 1, 99);
    exigir(desacuerdo == Err(Error::ValorDistinto), || {
        format!("mover con un valor esperado que no es el actual devolvió {:?}", desacuerdo)
    })?;
    Ok(dice(
        "3 hilos esperan en A; FutexMover despierta 1 y mueve 2 a B; luego se despierta B",
        "1 despierto tras mover, 2 más al despertar B, ValorDistinto con valor equivocado",
    ))
}

fn compartido(ctx: &Ctx) -> R {
    let compartida = Compartida::nueva()?;
    compartida.registrar_futex()?;
    let cow = Memoria::crear(4096).en("MemoriaCrear")?;
    let programa = programas::futex_hijo(BASE_COMPARTIDA, BASE_COW);
    let hijo = Hijo::crear(ctx.grupo()?, "futex", 0, &programa)?;
    hijo.mapear(compartida.memoria(), BASE_COMPARTIDA, 4096, mapeo::LEER | mapeo::ESCRIBIR)?;
    hijo.mapear(&cow, BASE_COW, 4096, mapeo::LEER | mapeo::ESCRIBIR)?;
    let pagina = compartida.pagina();
    hijo.iniciar()?;
    hilo::dormir(Duracion::desde_ms(20));
    let inicio = Instante::ahora();
    pagina.orden.store(1, Ordering::Release);
    let despertados = llamada::futex_despertar(&pagina.orden, 1, 0).en("FutexDespertar")?;
    let limite = Instante::ahora().mas(Duracion::desde_ms(2000));
    while pagina.listo.load(Ordering::Acquire) == 0 {
        exigir(!limite.vencido(), || "el hijo no contestó en 2 s".into())?;
        match llamada::futex_esperar(&pagina.listo, 0, plazo_ms(100), 0) {
            Ok(()) | Err(Error::ValorDistinto) | Err(Error::PlazoVencido) | Err(Error::Interrumpido) => {}
            Err(e) => return Err(Falla::con_error("FutexEsperar(listo)", e)),
        }
    }
    let ida_y_vuelta = inicio.transcurrido();
    let respuesta = pagina.respuesta.load(Ordering::Acquire);
    exigir(respuesta == 0x00C0_FFEE, || {
        format!("el hijo contestó {:#x} y debía contestar 0xc0ffee", respuesta)
    })?;
    let codigo = hijo.esperar_fin(2000)?;
    exigir(codigo == 0, || format!("el hijo salió con {}", codigo))?;
    let mut byte = [0u8; 1];
    cow.leer(0, &mut byte).en("MemoriaLeer")?;
    exigir(byte[0] == 0x55, || "el hijo no escribió en la memoria que se le dio".into())?;
    Ok(dice(
        "un hijo duerme en un futex compartido, el padre lo despierta y el hijo contesta por otro",
        format!(
            "{} despertado(s), respuesta 0xc0ffee, ida y vuelta {}",
            despertados, ida_y_vuelta
        ),
    ))
}

fn mutex() -> R {
    const HILOS: usize = 4;
    const VUELTAS: u64 = 5000;
    let dato = Arc::new(Mutex::new(0u64));
    let inicio = Instante::ahora();
    let mut hilos = Vec::new();
    for i in 0..HILOS {
        let dato = Arc::clone(&dato);
        hilos.push(
            hilo::lanzar(&format!("mutex-{}", i), move || {
                for _ in 0..VUELTAS {
                    *dato.tomar() += 1;
                }
                0
            })
            .en("HiloCrear")?,
        );
    }
    for hilo in hilos {
        unir(hilo, 5000)?;
    }
    let total = inicio.transcurrido();
    let valor = *dato.tomar();
    exigir(valor == HILOS as u64 * VUELTAS, || {
        format!("el contador protegido vale {} y debía valer {}", valor, HILOS as u64 * VUELTAS)
    })?;
    let ocupado = dato.tomar();
    let sin_tomar = dato.intentar_tomar().is_none();
    drop(ocupado);
    exigir(sin_tomar, || "intentar_tomar tomó un mutex que estaba tomado".into())?;
    Ok(dice(
        format!("{} hilos suman {} veces bajo un Mutex", HILOS, VUELTAS),
        format!(
            "{} sin pérdidas, {} ns por toma",
            valor,
            total.como_ns() / valor.max(1)
        ),
    ))
}

fn condvar() -> R {
    const RONDAS: u32 = 500;
    let estado = Arc::new((Mutex::new(0u32), Condvar::new()));
    let hijo_estado = Arc::clone(&estado);
    let par = hilo::lanzar("condvar-par", move || {
        let (mutex, condvar) = &*hijo_estado;
        for ronda in 0..RONDAS {
            let guarda = condvar.esperar_mientras(mutex.tomar(), |turno| *turno != 2 * ronda + 1);
            let mut guarda = guarda;
            *guarda += 1;
            drop(guarda);
            condvar.avisar_todos();
        }
        0
    })
    .en("HiloCrear")?;
    let inicio = Instante::ahora();
    {
        let (mutex, condvar) = &*estado;
        for ronda in 0..RONDAS {
            let mut guarda = mutex.tomar();
            *guarda += 1;
            drop(guarda);
            condvar.avisar_todos();
            let guarda = condvar.esperar_mientras(mutex.tomar(), |turno| *turno != 2 * ronda + 2);
            drop(guarda);
        }
    }
    let total = inicio.transcurrido();
    unir(par, 2000)?;
    let final_ = *estado.0.tomar();
    exigir(final_ == 2 * RONDAS, || format!("el turno final es {} y debía ser {}", final_, 2 * RONDAS))?;
    let vacia = Condvar::new();
    let mutex = Mutex::new(());
    let (guarda, vencio) = vacia.esperar_durante(mutex.tomar(), Duracion::desde_ms(10));
    drop(guarda);
    exigir(vencio, || "esperar 10 ms sin aviso no informó que venció".into())?;
    Ok(dice(
        format!("dos hilos se pasan el turno {} veces con Condvar", RONDAS),
        format!(
            "{} por ida y vuelta; esperar con plazo sin aviso vence",
            Duracion::desde_ns(total.como_ns() / u64::from(RONDAS))
        ),
    ))
}

fn semaforo() -> R {
    const PERMISOS: u32 = 2;
    const HILOS: usize = 6;
    let semaforo = Arc::new(Semaforo::new(PERMISOS));
    let dentro = Arc::new(AtomicU32::new(0));
    let maximo = Arc::new(AtomicU32::new(0));
    let mut hilos = Vec::new();
    for i in 0..HILOS {
        let (s, d, m) = (Arc::clone(&semaforo), Arc::clone(&dentro), Arc::clone(&maximo));
        hilos.push(
            hilo::lanzar(&format!("semaforo-{}", i), move || {
                for _ in 0..20 {
                    s.adquirir();
                    let ahora = d.fetch_add(1, Ordering::AcqRel) + 1;
                    m.fetch_max(ahora, Ordering::AcqRel);
                    hilo::dormir(Duracion::desde_us(200));
                    d.fetch_sub(1, Ordering::AcqRel);
                    s.liberar();
                }
                0
            })
            .en("HiloCrear")?,
        );
    }
    for hilo in hilos {
        unir(hilo, 5000)?;
    }
    let tope = maximo.load(Ordering::Acquire);
    exigir(tope <= PERMISOS, || {
        format!("hubo {} hilos dentro a la vez con {} permisos", tope, PERMISOS)
    })?;
    exigir(tope >= 2, || "nunca hubo dos hilos dentro a la vez".into())?;
    exigir(semaforo.disponibles() == PERMISOS, || {
        format!("al final hay {} permisos y debía haber {}", semaforo.disponibles(), PERMISOS)
    })?;
    let vacio = Semaforo::new(0);
    exigir(!vacio.adquirir_hasta(plazo_ms(10)), || {
        "adquirir con cero permisos tuvo éxito".into()
    })?;
    Ok(dice(
        format!("{} hilos compiten por {} permisos, 20 veces cada uno", HILOS, PERMISOS),
        format!("máximo de {} dentro a la vez, sin permisos perdidos", tope),
    ))
}
