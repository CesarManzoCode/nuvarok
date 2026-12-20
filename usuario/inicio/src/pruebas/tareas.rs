//! Tareas: hilos, prioridades, afinidad, contabilidad, procesos hijos,
//! suspensión, registros y grupos con límites.

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::arch::x86_64::{__cpuid, __rdtscp};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use biblioteca as nv;
use nv::hilo;
use nv::interfaz::{ClasePlanificacion, estado_hilo, limite, senales};
use nv::tiempo::{self, Duracion, Instante};
use nv::{Error, Hilo, Proceso};

use crate::apoyo::{esperar_senal, plazo_ms, unir};
use crate::ctx::Ctx;
use crate::hijos::{BASE_CODIGO, Hijo};
use crate::informe::{Con, Falla, Informe, R, dice, exigir};
use crate::programas;

pub fn ejecutar(informe: &mut Informe, ctx: &Ctx) {
    informe.seccion("tareas");
    informe.probar("HiloCrear/HiloIniciar y unir (8 hilos)", hilos_y_union);
    informe.probar("HiloPrioridad (leer de vuelta)", clase_leida);
    informe.probar("Planificador: nice -10 contra +10 en una CPU", || prioridades(ctx));
    informe.probar_con("HiloAfinidad (un hilo por CPU)", |detalle| afinidad(ctx, detalle));
    informe.probar("HiloCeder", ceder);
    informe.probar("Contabilidad de tiempo del hilo (HiloInfo)", contabilidad);
    informe.probar("Proceso hijo: salida con código", || hijo_con_codigo(ctx));
    informe.probar("ProcesoTerminar con código", || hijo_terminado(ctx));
    informe.probar("HiloSuspender y registros del hilo", || suspension(ctx));
    informe.probar("Grupo: límites de procesos e hilos", || grupo_limites(ctx));
    informe.probar("Grupo: cuota de CPU", || grupo_cuota(ctx));
    informe.probar("GrupoTerminar", || grupo_terminar(ctx));
}

fn hilos_y_union() -> R {
    const HILOS: usize = 8;
    const VUELTAS: u64 = 20_000;
    let cuenta = Arc::new(AtomicU64::new(0));
    let inicio = Instante::ahora();
    let mut unidos = Vec::new();
    for i in 0..HILOS {
        let cuenta = Arc::clone(&cuenta);
        let hilo = hilo::lanzar(&format!("cuenta-{}", i), move || {
            for _ in 0..VUELTAS {
                cuenta.fetch_add(1, Ordering::Relaxed);
            }
            i as i64 + 100
        })
        .en("HiloCrear")?;
        unidos.push(hilo);
    }
    let creacion = inicio.transcurrido();
    for (i, hilo) in unidos.into_iter().enumerate() {
        let codigo = unir(hilo, 3000)?;
        exigir(codigo == i as i64 + 100, || {
            format!("el hilo {} devolvió {} y debía devolver {}", i, codigo, i + 100)
        })?;
    }
    let total = inicio.transcurrido();
    let suma = cuenta.load(Ordering::SeqCst);
    exigir(suma == HILOS as u64 * VUELTAS, || {
        format!("la cuenta compartida es {} y debía ser {}", suma, HILOS as u64 * VUELTAS)
    })?;
    Ok(dice(
        format!("{} hilos suman {} veces cada uno en un contador atómico", HILOS, VUELTAS),
        format!(
            "total {} en {}, crear los {} hilos {} ({} por hilo)",
            suma,
            total,
            HILOS,
            creacion,
            Duracion::desde_ns(creacion.como_ns() / HILOS as u64)
        ),
    ))
}

fn clase_leida() -> R {
    let parar = Arc::new(AtomicBool::new(false));
    let aviso = Arc::clone(&parar);
    let trabajador = hilo::lanzar("clase", move || {
        while !aviso.load(Ordering::Acquire) {
            hilo::dormir(Duracion::desde_ms(1));
        }
        0
    })
    .en("HiloCrear")?;
    let resultado = (|| -> Result<String, Falla> {
        let casos = [
            (ClasePlanificacion::Normal, -5, "normal -5"),
            (ClasePlanificacion::Lotes, 7, "lotes +7"),
            (ClasePlanificacion::Inactivo, 0, "inactivo"),
            (ClasePlanificacion::TiempoRealRotativo, 10, "tiempo real rotativo 10"),
            (ClasePlanificacion::TiempoRealFifo, 20, "tiempo real fifo 20"),
            (ClasePlanificacion::Normal, 0, "normal 0"),
        ];
        let mut texto = String::new();
        for (clase, valor, nombre) in casos {
            trabajador.hilo().prioridad(clase, valor).en("HiloPrioridad")?;
            let info = trabajador.hilo().info_hilo().en("HiloInfo")?;
            exigir(info.clase == clase as u32 && info.valor_prioridad == valor, || {
                format!(
                    "se pidió {} y HiloInfo dice clase {} valor {}",
                    nombre, info.clase, info.valor_prioridad
                )
            })?;
            texto.push_str(nombre);
            texto.push_str("; ");
        }
        let fuera = trabajador
            .hilo()
            .prioridad(ClasePlanificacion::Normal, 100);
        exigir(fuera.is_err(), || {
            "una amabilidad de 100 se aceptó (el rango es -20..=19)".into()
        })?;
        Ok(texto)
    })();
    parar.store(true, Ordering::Release);
    unir(trabajador, 1000)?;
    let texto: String = resultado?;
    Ok(dice(
        "cambió la clase de un hilo dormido y la leyó de vuelta",
        format!("{}amabilidad 100 rechazada", texto),
    ))
}

fn girar(plazo: Instante, parar: &AtomicBool) -> u64 {
    let mut vueltas = 0u64;
    loop {
        for _ in 0..2000 {
            vueltas = vueltas.wrapping_add(1);
        }
        if parar.load(Ordering::Relaxed) || plazo.vencido() {
            return vueltas;
        }
    }
}

fn prioridades(ctx: &Ctx) -> R {
    let _ = ctx;
    let plazo = Instante::ahora().mas(Duracion::desde_ms(400));
    let parar = Arc::new(AtomicBool::new(false));
    let listos = Arc::new(AtomicU64::new(0));
    let crear = |nombre: &str, amabilidad: i32| -> Result<_, Falla> {
        let parar = Arc::clone(&parar);
        let listos = Arc::clone(&listos);
        hilo::lanzar(nombre, move || {
            let yo = match Hilo::actual() {
                Ok(h) => h,
                Err(_) => return -1,
            };
            if yo.afinidad(&[1]).is_err() {
                return -2;
            }
            if yo.prioridad(ClasePlanificacion::Normal, amabilidad).is_err() {
                return -3;
            }
            listos.fetch_add(1, Ordering::AcqRel);
            while listos.load(Ordering::Acquire) < 2 {
                hilo::ceder();
            }
            let vueltas = girar(plazo, &parar);
            (vueltas >> 8) as i64
        })
        .en("HiloCrear")
    };
    let favorecido = crear("nice-menos10", -10)?;
    let rezagado = crear("nice-mas10", 10)?;
    let a = unir(favorecido, 3000)?;
    let b = unir(rezagado, 3000)?;
    for (codigo, nombre) in [(a, "favorecido"), (b, "rezagado")] {
        let causa = match codigo {
            -1 => "no pudo obtener su propio hilo",
            -2 => "no pudo fijar su afinidad a la CPU 0",
            -3 => "no pudo fijar su prioridad",
            _ => continue,
        };
        return Err(Falla::texto(format!("el hilo {} {}", nombre, causa)));
    }
    exigir(a > b, || {
        format!(
            "con nice -10 giró {} y con nice +10 giró {} (en miles de vueltas): el favorecido no recibió más",
            a, b
        )
    })?;
    let razon = (a * 100) / b.max(1);
    Ok(dice(
        "dos hilos giran 400 ms en la CPU 0 con amabilidad -10 y +10",
        format!(
            "favorecido {} vs rezagado {} (miles de vueltas): {}% de lo del rezagado",
            a, b, razon
        ),
    ))
}

fn tiene_rdtscp() -> bool {
    // CPUID existe en todo x86_64.
    let maximo = __cpuid(0x8000_0000).eax;
    if maximo < 0x8000_0001 {
        return false;
    }
    // Se comprobó que la hoja existe.
    __cpuid(0x8000_0001).edx & (1 << 27) != 0
}

fn afinidad(ctx: &Ctx, detalle: &mut Vec<String>) -> R {
    let cpus = ctx.cpus as usize;
    let rdtscp = tiene_rdtscp();
    let mut unidos = Vec::new();
    for cpu in 0..cpus {
        let hilo = hilo::lanzar(&format!("cpu-{}", cpu), move || {
            let yo = match Hilo::actual() {
                Ok(h) => h,
                Err(_) => return -1,
            };
            let mut mascara = alloc::vec![0u64; cpu / 64 + 1];
            mascara[cpu / 64] = 1u64 << (cpu % 64);
            if yo.afinidad(&mascara).is_err() {
                return -2;
            }
            hilo::dormir(Duracion::desde_ms(2));
            let limite = Instante::ahora().mas(Duracion::desde_ms(3));
            let mut aux = 0u32;
            let mut ultima = 0u32;
            while !limite.vencido() {
                ultima = match yo.info_hilo() {
                    Ok(i) => i.cpu,
                    Err(_) => return -3,
                };
                if rdtscp {
                    // SEGURIDAD: se comprobó con CPUID que RDTSCP existe.
                    unsafe { __rdtscp(&mut aux) };
                }
            }
            i64::from(ultima) | (i64::from(aux & 0xfff) << 16)
        })
        .en("HiloCrear")?;
        unidos.push(hilo);
    }
    let mut texto = String::new();
    for (cpu, hilo) in unidos.into_iter().enumerate() {
        let codigo = unir(hilo, 3000)?;
        exigir(codigo >= 0, || {
            format!("el hilo de la CPU {} falló con {}", cpu, codigo)
        })?;
        let corrio = (codigo & 0xffff) as usize;
        let aux = (codigo >> 16) as usize;
        exigir(corrio == cpu, || {
            format!("el hilo fijado a la CPU {} corrió en la {}", cpu, corrio)
        })?;
        texto.push_str(&format!("{} ", cpu));
        if rdtscp {
            detalle.push(format!(
                "CPU {}: HiloInfo dice {} y RDTSCP (IA32_TSC_AUX & 0xfff) dice {}",
                cpu, corrio, aux
            ));
        }
    }
    Ok(dice(
        format!("un hilo fijado a cada una de las {} CPU", cpus),
        format!(
            "cada uno corrió en la suya (CPU {}); {}",
            texto.trim_end(),
            if rdtscp { "RDTSCP disponible" } else { "sin RDTSCP" }
        ),
    ))
}

fn ceder() -> R {
    const VECES: i64 = 10_000;
    let inicio = tiempo::monotonico();
    for _ in 0..VECES {
        Hilo::ceder().en("HiloCeder")?;
    }
    let total = tiempo::monotonico().saturating_sub(inicio);
    Ok(dice(
        format!("{} cesiones del procesador seguidas", VECES),
        format!("{} ns por cesión", total / VECES),
    ))
}

fn contabilidad() -> R {
    let parar = Arc::new(AtomicBool::new(false));
    let aviso = Arc::clone(&parar);
    let trabajador = hilo::lanzar("contabilidad", move || {
        let plazo = Instante::ahora().mas(Duracion::desde_ms(60));
        girar(plazo, &aviso);
        0
    })
    .en("HiloCrear")?;
    esperar_senal(trabajador.hilo(), senales::TERMINADO, 2000).en("ObjetoEsperar")?;
    let info = trabajador.hilo().info_hilo().en("HiloInfo")?;
    unir(trabajador, 1000)?;
    exigir(info.estado == estado_hilo::TERMINADO, || {
        format!("tras terminar el hilo está en el estado {}", info.estado)
    })?;
    // El hilo gira mirando el reloj: si el reloj no se lee de la página de
    // tiempo, cada mirada es una llamada y parte del giro es tiempo de núcleo.
    // Lo que se comprueba es el tiempo en CPU (usuario + núcleo).
    let reloj = if tiempo::por_pagina() { "página de tiempo" } else { "llamada al núcleo" };
    let en_cpu = info.tiempo_usuario_ns.saturating_add(info.tiempo_nucleo_ns);
    let detalle = format!(
        "usuario {} µs, núcleo {} µs, {} cambios de contexto, reloj por {}",
        info.tiempo_usuario_ns / 1000,
        info.tiempo_nucleo_ns / 1000,
        info.cambios_contexto,
        reloj
    );
    exigir(en_cpu >= 40_000_000, || {
        format!("el hilo giró 60 ms y HiloInfo cuenta {} ms en CPU ({})", en_cpu / 1_000_000, detalle)
    })?;
    exigir(en_cpu < 200_000_000, || {
        format!("HiloInfo cuenta {} ms en CPU para 60 ms ({})", en_cpu / 1_000_000, detalle)
    })?;
    Ok(dice("un hilo gira 60 ms y se lee lo que el núcleo le contó", detalle))
}

fn hijo_con_codigo(ctx: &Ctx) -> R {
    let hijo = Hijo::crear(ctx.grupo()?, "sale-99", 0, &programas::salir(99))?;
    let inicio = Instante::ahora();
    hijo.iniciar()?;
    let codigo = hijo.esperar_fin(2000)?;
    let tardo = inicio.transcurrido();
    exigir(codigo == 99, || format!("el hijo salió con {} y debía salir con 99", codigo))?;
    let info = hijo.proceso.info_proceso().en("ProcesoInfo")?;
    exigir(info.terminado != 0 && info.codigo_salida == 99, || {
        format!("ProcesoInfo dice terminado {} código {}", info.terminado, info.codigo_salida)
    })?;
    Ok(dice(
        "creó un proceso de código de máquina que sale con 99",
        format!(
            "código 99 por la propiedad y por ProcesoInfo, de crear a terminar {}",
            tardo
        ),
    ))
}

fn hijo_terminado(ctx: &Ctx) -> R {
    let hijo = Hijo::crear(ctx.grupo()?, "gira", 0, &programas::bucle())?;
    hijo.iniciar()?;
    hilo::dormir(Duracion::desde_ms(20));
    match hijo.proceso.esperar(senales::TERMINADO, plazo_ms(1)) {
        Err(Error::PlazoVencido) => {}
        otro => {
            return Err(Falla::texto(format!(
                "el hijo en bucle ya figuraba terminado: {:?}",
                otro
            )));
        }
    }
    let info = hijo.hilo.info_hilo().en("HiloInfo")?;
    exigir(
        info.estado == estado_hilo::CORRIENDO || info.estado == estado_hilo::LISTO,
        || format!("el hilo del hijo en bucle está en el estado {}", info.estado),
    )?;
    let inicio = Instante::ahora();
    hijo.proceso.terminar(7).en("ProcesoTerminar")?;
    let codigo = hijo.esperar_fin(2000)?;
    let tardo = inicio.transcurrido();
    exigir(codigo == 7, || format!("tras terminar con 7 el código es {}", codigo))?;
    Ok(dice(
        "un hijo gira, se comprueba que corre y se le termina con 7",
        format!("código 7, terminó {} después de pedirlo", tardo),
    ))
}

fn suspension(ctx: &Ctx) -> R {
    let hijo = Hijo::crear(ctx.grupo()?, "suspendido", 0, &programas::bucle())?;
    hijo.iniciar()?;
    hilo::dormir(Duracion::desde_ms(10));
    let suspension = hijo.hilo.suspender().en("HiloSuspender")?;
    esperar_senal(&hijo.hilo, senales::SUSPENDIDO, 1000).en("ObjetoEsperar(SUSPENDIDO)")?;
    let mut registros = hijo.hilo.leer_registros().en("HiloLeerEstado")?;
    exigir(registros.rip == BASE_CODIGO, || {
        format!(
            "el hijo gira en {:#x} y el rip leído es {:#x}",
            BASE_CODIGO, registros.rip
        )
    })?;
    registros.rax = 0x1122_3344_5566_7788;
    registros.r15 = 0xAAAA_BBBB_CCCC_DDDD;
    hijo.hilo.escribir_registros(&registros).en("HiloEscribirEstado")?;
    let releidos = hijo.hilo.leer_registros().en("HiloLeerEstado")?;
    exigir(
        releidos.rax == registros.rax && releidos.r15 == registros.r15 && releidos.rip == BASE_CODIGO,
        || {
            format!(
                "tras escribir, rax = {:#x} y r15 = {:#x}",
                releidos.rax, releidos.r15
            )
        },
    )?;
    let depuracion = hijo.hilo.leer_registros_depuracion().en("HiloLeerEstado(depuración)")?;
    drop(suspension);
    esperar_senal(&hijo.hilo, senales::CORRIENDO, 1000).en("ObjetoEsperar(CORRIENDO)")?;
    Ok(dice(
        "suspendió el hilo de un hijo, leyó y escribió sus registros y lo soltó",
        format!(
            "rip {:#x}, rsp {:#x}, rax y r15 reescritos y releídos, dr7 = {:#x}; volvió a correr",
            releidos.rip, releidos.rsp, depuracion.dr7
        ),
    ))
}

fn grupo_limites(ctx: &Ctx) -> R {
    let grupo = ctx.grupo()?.crear_hijo(0).en("GrupoCrear")?;
    grupo.limite(limite::PROCESOS, 1).en("GrupoLimite(PROCESOS)")?;
    let primero = Hijo::crear(&grupo, "unico", 0, &programas::bucle())?;
    let segundo = Hijo::crear(&grupo, "sobra", 0, &programas::bucle());
    let rechazo_procesos = match segundo {
        Ok(_) => {
            return Err(Falla::texto(
                "con límite de 1 proceso el grupo aceptó un segundo",
            ));
        }
        Err(f) => f.error(),
    };
    exigir(rechazo_procesos == Some(Error::SinRecursos), || {
        format!("el segundo proceso se rechazó con {:?} y debía ser SinRecursos", rechazo_procesos)
    })?;
    let info = grupo.info_grupo().en("GrupoInfo")?;
    exigir(info.procesos == 1, || format!("GrupoInfo cuenta {} procesos", info.procesos))?;
    drop(primero);

    let grupo = ctx.grupo()?.crear_hijo(0).en("GrupoCrear")?;
    grupo.limite(limite::HILOS, 1).en("GrupoLimite(HILOS)")?;
    let hijo = Hijo::crear(&grupo, "hilos", 0, &programas::bucle());
    let rechazo_hilos = match hijo {
        Ok(h) => {
            // Con un solo hilo permitido, el segundo hilo del mismo proceso falla.
            let segundo = h.proceso.crear_hilo("segundo");
            drop(h);
            match segundo {
                Ok(_) => None,
                Err(e) => Some(e),
            }
        }
        Err(f) => f.error(),
    };
    exigir(rechazo_hilos == Some(Error::SinRecursos), || {
        format!("con límite de 1 hilo el segundo se rechazó con {:?}", rechazo_hilos)
    })?;
    Ok(dice(
        "grupos con un solo proceso y con un solo hilo permitidos",
        "el segundo proceso y el segundo hilo se rechazan con SinRecursos; GrupoInfo cuenta 1 proceso",
    ))
}

fn grupo_cuota(ctx: &Ctx) -> R {
    let grupo = ctx.grupo()?.crear_hijo(0).en("GrupoCrear")?;
    grupo.limite(limite::CPU_CUOTA, 100).en("GrupoLimite(CPU_CUOTA)")?;
    let hijo = Hijo::crear(&grupo, "cuota", 0, &programas::bucle())?;
    hijo.iniciar()?;
    let inicio = Instante::ahora();
    hilo::dormir(Duracion::desde_ms(500));
    let pared = inicio.transcurrido().como_ns();
    let info = grupo.info_grupo().en("GrupoInfo")?;
    let partes = info.tiempo_cpu_ns.saturating_mul(1000) / pared.max(1);
    exigir(partes <= 400, || {
        format!(
            "con cuota de 100 por mil el grupo usó {} por mil de una CPU en {} ms",
            partes,
            pared / 1_000_000
        )
    })?;
    exigir(info.limitaciones_cpu > 0, || {
        "el grupo en bucle no registró ninguna limitación de CPU".into()
    })?;
    Ok(dice(
        "un hijo en bucle en un grupo con cuota de 100 por mil durante 500 ms",
        format!(
            "usó {} por mil de una CPU ({} ms de CPU), limitado {} veces",
            partes,
            info.tiempo_cpu_ns / 1_000_000,
            info.limitaciones_cpu
        ),
    ))
}

fn grupo_terminar(ctx: &Ctx) -> R {
    let grupo = ctx.grupo()?.crear_hijo(0).en("GrupoCrear")?;
    let a = Hijo::crear(&grupo, "grupo-a", 0, &programas::bucle())?;
    let b = Hijo::crear(&grupo, "grupo-b", 0, &programas::bucle())?;
    a.iniciar()?;
    b.iniciar()?;
    hilo::dormir(Duracion::desde_ms(10));
    let antes = grupo.info_grupo().en("GrupoInfo")?;
    grupo.terminar(-55).en("GrupoTerminar")?;
    let ca = a.esperar_fin(2000)?;
    let cb = b.esperar_fin(2000)?;
    exigir(ca == -55 && cb == -55, || {
        format!("tras GrupoTerminar(-55) los códigos son {} y {}", ca, cb)
    })?;
    esperar_senal(&grupo, senales::TERMINADO, 1000).en("ObjetoEsperar(TERMINADO)")?;
    let _ = Proceso::actual().en("ProcesoActual")?;
    Ok(dice(
        "terminó un grupo con dos procesos en bucle",
        format!(
            "había {} procesos, ambos salieron con -55 y el grupo quedó TERMINADO",
            antes.procesos
        ),
    ))
}
