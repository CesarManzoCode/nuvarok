//! Estadísticas del núcleo: el árbol de nodos con nombre, recorrido completo,
//! una parte mostrada en pantalla y sus valores comparados con las llamadas
//! de mediciones y de información de hilos. No escribe en ningún disco.

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use biblioteca as nv;
use nv::estadisticas::{Valor, unir};
use nv::hilo;
use nv::interfaz::{ClasePlanificacion, TipoRecurso, estado_hilo};
use nv::llamada;
use nv::tiempo::{Duracion, Instante};
use nv::{Error, Hilo, Proceso, Recurso};

use crate::ctx::Ctx;
use crate::informe::{Con, Falla, Informe, R, dice, exigir};

pub fn ejecutar(informe: &mut Informe, ctx: &Ctx) {
    informe.seccion("estadísticas del núcleo");
    informe.probar_con("Árbol completo (EstadisticasListar y EstadisticasLeer)", |detalle| recorrido(ctx, detalle));
    informe.probar("Valores contra MedicionesSistema", || contra_sistema(ctx));
    informe.probar("Valores contra MedicionesCpu (cada CPU)", || contra_cpu(ctx));
    informe.probar("Valores contra HiloInfo y ProcesoInfo del hilo actual", || contra_hilo(ctx));
    informe.probar("Los valores se calculan al leer", || al_leer(ctx));
    informe.probar("Errores: ruta, recurso y búfer", || errores(ctx));
}

/// El recurso de estadísticas que usan las pruebas: derivado del raíz.
fn estadisticas(ctx: &Ctx) -> Result<Recurso, Falla> {
    ctx.raiz()?.derivar(TipoRecurso::Estadisticas).en("RecursoDerivar(Estadisticas)")
}

fn natural(recurso: &Recurso, ruta: &str) -> Result<u64, Falla> {
    recurso
        .estadisticas_leer_natural(ruta)
        .map_err(|e| Falla::con_error(format!("EstadisticasLeer({})", ruta), e))
}

fn entero(recurso: &Recurso, ruta: &str) -> Result<i64, Falla> {
    recurso
        .estadisticas_leer_entero(ruta)
        .map_err(|e| Falla::con_error(format!("EstadisticasLeer({})", ruta), e))
}

/// Exige que `antes <= medido <= despues` (contadores que solo crecen).
fn entre(que: &str, antes: u64, medido: u64, despues: u64) -> Result<(), Falla> {
    exigir(antes <= medido && medido <= despues, || {
        format!("{}: el árbol dio {} antes y {} después, y la llamada {}", que, antes, despues, medido)
    })
}

/// Exige que `a` y `b` no difieran en más de `tolerancia`.
fn cerca(que: &str, a: u64, b: u64, tolerancia: u64) -> Result<(), Falla> {
    exigir(a.abs_diff(b) <= tolerancia, || {
        format!("{}: el árbol dio {} y la llamada {} (tolerancia {})", que, a, b, tolerancia)
    })
}

fn recorrido(ctx: &Ctx, detalle: &mut Vec<String>) -> R {
    let recurso = estadisticas(ctx)?;
    let inicio = Instante::ahora();
    let mut valores: Vec<(String, Valor)> = Vec::new();
    let resumen = recurso
        .estadisticas_recorrer("", &mut |ruta, valor| valores.push((String::from(ruta), valor.clone())))
        .en("recorrer el árbol")?;
    let tardo = inicio.transcurrido();
    exigir(resumen.nodos > 100, || format!("el árbol tiene solo {} nodos", resumen.nodos))?;
    exigir(resumen.con_valor > 80, || format!("solo {} nodos tienen valor", resumen.con_valor))?;
    exigir(resumen.con_valor == valores.len(), || {
        format!("se contaron {} valores y se entregaron {}", resumen.con_valor, valores.len())
    })?;

    // Los hijos de la raíz que el núcleo declara.
    let raiz = recurso.estadisticas_listar("").en("EstadisticasListar(raíz)")?;
    for esperado in [
        "sistema", "cpu", "planificador", "memoria", "procesos", "grupos", "aparatos", "interrupciones", "energia",
        "traza", "registro",
    ] {
        exigir(raiz.iter().any(|h| h.nombre == esperado), || {
            format!("la raíz no tiene el hijo `{}`", esperado)
        })?;
    }

    // Cada valor tiene el tipo que su nombre promete.
    let (mut enteros, mut textos, mut listas, mut nadas) = (0usize, 0usize, 0usize, 0usize);
    for (ruta, valor) in &valores {
        match valor {
            Valor::Entero(v) => {
                enteros += 1;
                if ruta.ends_with("_ns") || ruta.ends_with("_pm") || ruta.ends_with("_mhz") {
                    exigir(*v >= 0, || format!("`{}` es negativo: {}", ruta, v))?;
                }
            }
            Valor::Texto(_) => textos += 1,
            Valor::Lista(_) => listas += 1,
            Valor::Nada => nadas += 1,
        }
    }
    exigir(enteros > 0 && textos > 0 && listas > 0, || {
        format!("faltan tipos: {} enteros, {} textos, {} listas", enteros, textos, listas)
    })?;

    // Una parte, en pantalla.
    detalle.push(format!(
        "{} nodos, {} con valor ({} enteros, {} textos, {} listas, {} sin dato); recorrido en {}, {} desaparecidos durante la lectura",
        resumen.nodos, resumen.con_valor, enteros, textos, listas, nadas, tardo, resumen.desaparecidos
    ));
    detalle.push(format!(
        "raíz: {}",
        raiz.iter().map(|h| h.nombre.as_str()).collect::<Vec<_>>().join(", ")
    ));
    for (ruta, valor) in &valores {
        let mostrar = ruta.starts_with("sistema/")
            || ruta.starts_with("memoria/")
            || ruta.starts_with("planificador/")
            || ruta.starts_with("registro/")
            || ruta.starts_with("interrupciones/")
            || ruta == "cpu"
            || ruta.starts_with("cpu/0/") && !ruta.starts_with("cpu/0/reposo/") && !ruta.contains("por_segundo");
        if mostrar {
            detalle.push(format!("{} = {}", ruta, valor));
        }
    }
    for (ruta, valor) in &valores {
        if ruta.starts_with("aparatos/") && ruta.ends_with("/interrupciones") {
            detalle.push(format!("{} = {}", ruta, valor));
        }
    }
    Ok(dice(
        "recorrió todo el árbol de estadísticas, nodo por nodo",
        format!("{} nodos, {} valores, en {}", resumen.nodos, resumen.con_valor, tardo),
    ))
}

fn contra_sistema(ctx: &Ctx) -> R {
    let recurso = estadisticas(ctx)?;
    let antes = natural(&recurso, "sistema/tiempo_encendido_ns")?;
    let m = ctx.raiz()?.mediciones_sistema().en("MedicionesSistema")?;
    let despues = natural(&recurso, "sistema/tiempo_encendido_ns")?;
    entre("sistema/tiempo_encendido_ns", antes, m.tiempo_encendido_ns, despues)?;
    exigir(natural(&recurso, "sistema/cpus")? == u64::from(m.cpus), || {
        format!("sistema/cpus no es {}", m.cpus)
    })?;
    exigir(natural(&recurso, "cpu")? == u64::from(m.cpus), || format!("el valor de `cpu` no es {}", m.cpus))?;
    exigir(natural(&recurso, "memoria/total")? == m.memoria_total, || {
        format!("memoria/total no es {}", m.memoria_total)
    })?;
    // Los demás cambian mientras tanto (la prueba misma pide memoria).
    let holgura = 8 << 20;
    cerca("memoria/libre", natural(&recurso, "memoria/libre")?, m.memoria_libre, holgura)?;
    cerca("memoria/nucleo", natural(&recurso, "memoria/nucleo")?, m.memoria_nucleo, holgura)?;
    cerca("memoria/tablas_paginas", natural(&recurso, "memoria/tablas_paginas")?, m.memoria_paginas_tablas, holgura)?;
    cerca("memoria/recuperable", natural(&recurso, "memoria/recuperable")?, m.memoria_recuperable, holgura)?;
    cerca("sistema/procesos", natural(&recurso, "sistema/procesos")?, u64::from(m.procesos), 4)?;
    cerca("sistema/hilos", natural(&recurso, "sistema/hilos")?, u64::from(m.hilos), 8)?;
    exigir(natural(&recurso, "sistema/arranque_cargador_ns")? == m.arranque_cargador_ns, || {
        format!("sistema/arranque_cargador_ns no es {}", m.arranque_cargador_ns)
    })?;
    exigir(natural(&recurso, "sistema/arranque_nucleo_ns")? == m.arranque_nucleo_ns, || {
        format!("sistema/arranque_nucleo_ns no es {}", m.arranque_nucleo_ns)
    })?;
    // Los procesos que cuelgan de `procesos` son los que cuenta `sistema/procesos`.
    let hijos = recurso.estadisticas_listar("procesos").en("EstadisticasListar(procesos)")?;
    cerca("procesos listados", hijos.len() as u64, natural(&recurso, "procesos")?, 4)?;
    Ok(dice(
        "compara el árbol con MedicionesSistema",
        format!(
            "{} CPU, {} procesos listados, memoria {} libres de {} bytes, encendido {}",
            m.cpus,
            hijos.len(),
            m.memoria_libre,
            m.memoria_total,
            Duracion::desde_ns(m.tiempo_encendido_ns)
        ),
    ))
}

fn contra_cpu(ctx: &Ctx) -> R {
    let recurso = estadisticas(ctx)?;
    const CONTADORES: [&str; 10] = [
        "tiempo_usuario_ns",
        "tiempo_nucleo_ns",
        "tiempo_inactivo_ns",
        "tiempo_interrupciones_ns",
        "cambios_contexto",
        "interrupciones",
        "llamadas",
        "fallos_pagina",
        "ipis",
        "vaciados_tlb",
    ];
    let mut comparados = 0usize;
    for cpu in 0..ctx.cpus {
        let base = format!("cpu/{}", cpu);
        let antes: Vec<u64> = CONTADORES
            .iter()
            .map(|c| natural(&recurso, &unir(&base, c)))
            .collect::<Result<_, _>>()?;
        let m = ctx.raiz()?.mediciones_cpu(cpu).en("MedicionesCpu")?;
        let despues: Vec<u64> = CONTADORES
            .iter()
            .map(|c| natural(&recurso, &unir(&base, c)))
            .collect::<Result<_, _>>()?;
        let medidos = [
            m.tiempo_usuario_ns,
            m.tiempo_nucleo_ns,
            m.tiempo_inactivo_ns,
            m.tiempo_interrupciones_ns,
            m.cambios_contexto,
            m.interrupciones,
            m.llamadas,
            m.fallos_pagina,
            m.ipis,
            m.vaciados_tlb,
        ];
        for (i, nombre) in CONTADORES.iter().enumerate() {
            // Un tiempo en curso se suma al final de su tramo: se tolera lo que
            // pasa entre dos lecturas seguidas de otra CPU.
            let holgura = if nombre.ends_with("_ns") { 2_000_000 } else { 0 };
            entre(
                &format!("{}/{}", base, nombre),
                antes[i].saturating_sub(holgura),
                medidos[i],
                despues[i].saturating_add(holgura),
            )?;
            comparados += 1;
        }
        exigir(natural(&recurso, &unir(&base, "apic"))? == u64::from(m.apic), || {
            format!("{}/apic no es {}", base, m.apic)
        })?;
        let latencias = recurso
            .estadisticas_leer(&unir(&base, "latencia_ns"))
            .en("EstadisticasLeer(latencia_ns)")?;
        let lista = latencias
            .como_lista()
            .ok_or_else(|| Falla::texto(format!("{}/latencia_ns no es una lista", base)))?;
        exigir(lista.len() == m.latencia_ns.len(), || {
            format!("{}/latencia_ns tiene {} elementos y MedicionesCpu {}", base, lista.len(), m.latencia_ns.len())
        })?;
        let mhz = natural(&recurso, &unir(&base, "frecuencia_mhz"))?;
        exigir(mhz == 0 || m.frecuencia_mhz == 0 || mhz.abs_diff(u64::from(m.frecuencia_mhz)) <= 1000, || {
            format!("{}/frecuencia_mhz dio {} y MedicionesCpu {}", base, mhz, m.frecuencia_mhz)
        })?;
        let por_cpu = natural(&recurso, &unir(&base, "hilos_listos"))?;
        exigir(por_cpu <= 4096, || format!("{}/hilos_listos dio {}", base, por_cpu))?;
    }
    // La suma de cambios por CPU no baja de lo que ya se vio en cada una.
    let total = natural(&recurso, "planificador/cambios")?;
    let mut suma = 0u64;
    for cpu in 0..ctx.cpus {
        suma += ctx.raiz()?.mediciones_cpu(cpu).en("MedicionesCpu")?.cambios_contexto;
    }
    exigir(total <= suma, || {
        format!("planificador/cambios dio {} y la suma de MedicionesCpu {} (se leyó primero)", total, suma)
    })?;
    Ok(dice(
        "compara cada CPU del árbol con MedicionesCpu",
        format!("{} CPU, {} contadores comparados, {} cambios de contexto en total", ctx.cpus, comparados, total),
    ))
}

fn contra_hilo(ctx: &Ctx) -> R {
    let recurso = estadisticas(ctx)?;
    let proceso = Proceso::actual().en("ProcesoActual")?;
    let hilo_actual = Hilo::actual().en("HiloActual")?;
    let id_hilo = hilo::id().en("id del hilo")?;
    let proc_info = proceso.info_proceso().en("ProcesoInfo")?;
    let base_proceso = format!("procesos/{}", proc_info.id);
    let base = format!("{}/hilos/{}", base_proceso, id_hilo);

    let hilos = recurso.estadisticas_listar(&format!("{}/hilos", base_proceso)).en("EstadisticasListar(hilos)")?;
    exigir(hilos.iter().any(|h| h.nombre == format!("{}", id_hilo)), || {
        format!("{}/hilos no lista al hilo {}", base_proceso, id_hilo)
    })?;
    let cantidad = natural(&recurso, &format!("{}/hilos", base_proceso))?;
    cerca("hilos listados", cantidad, hilos.len() as u64, 2)?;
    cerca("hilos del proceso", cantidad, u64::from(proc_info.hilos), 2)?;
    exigir(!matches!(entero_o_texto(&recurso, &format!("{}/nombre", base_proceso))?, Valor::Nada), || {
        format!("{}/nombre no tiene valor", base_proceso)
    })?;

    let antes = natural(&recurso, &format!("{}/cambios_contexto", base))?;
    let info = hilo_actual.info_hilo().en("HiloInfo")?;
    let despues = natural(&recurso, &format!("{}/cambios_contexto", base))?;
    entre("cambios_contexto del hilo", antes, info.cambios_contexto, despues)?;
    exigir(info.id == id_hilo, || format!("HiloInfo dice el hilo {} y el hilo es el {}", info.id, id_hilo))?;
    exigir(natural(&recurso, &format!("{}/clase", base))? == u64::from(info.clase), || {
        format!("{}/clase no es {}", base, info.clase)
    })?;
    exigir(entero(&recurso, &format!("{}/prioridad", base))? == i64::from(info.valor_prioridad), || {
        format!("{}/prioridad no es {}", base, info.valor_prioridad)
    })?;
    exigir(natural(&recurso, &format!("{}/estado", base))? == u64::from(info.estado), || {
        format!("{}/estado no es {} (el hilo actual)", base, info.estado)
    })?;
    exigir(info.estado == estado_hilo::CORRIENDO, || format!("HiloInfo del hilo actual dice el estado {}", info.estado))?;
    let usuario_antes = natural(&recurso, &format!("{}/tiempo_usuario_ns", base))?;
    exigir(usuario_antes >= info.tiempo_usuario_ns.saturating_sub(2_000_000), || {
        format!("{}/tiempo_usuario_ns dio {} y HiloInfo {}", base, usuario_antes, info.tiempo_usuario_ns)
    })?;

    // Un hilo nuevo con clase y prioridad conocidas aparece con ellas.
    let parar = Arc::new(AtomicBool::new(false));
    let aviso = Arc::clone(&parar);
    let trabajador = hilo::lanzar("estadisticas-hilo", move || {
        while !aviso.load(Ordering::Acquire) {
            hilo::dormir(Duracion::desde_ms(1));
        }
        0
    })
    .en("HiloCrear")?;
    let id_nuevo = trabajador.hilo().info_hilo().en("HiloInfo(nuevo)")?.id;
    trabajador
        .hilo()
        .prioridad(ClasePlanificacion::Normal, 5)
        .en("HiloPrioridad")?;
    let ruta_nuevo = format!("{}/hilos/{}", base_proceso, id_nuevo);
    let valor = natural(&recurso, &format!("{}/clase", ruta_nuevo))?;
    let leida = trabajador.hilo().info_hilo().en("HiloInfo(nuevo)")?;
    exigir(valor == u64::from(leida.clase), || format!("{}/clase dio {} y HiloInfo {}", ruta_nuevo, valor, leida.clase))?;
    let prioridad = entero(&recurso, &format!("{}/prioridad", ruta_nuevo))?;
    exigir(prioridad == i64::from(leida.valor_prioridad), || {
        format!("{}/prioridad dio {} y HiloInfo {}", ruta_nuevo, prioridad, leida.valor_prioridad)
    })?;
    parar.store(true, Ordering::Release);
    crate::apoyo::unir(trabajador, 3000)?;
    Ok(dice(
        "compara el hilo actual y uno nuevo con HiloInfo y ProcesoInfo",
        format!(
            "proceso {} con {} hilos, hilo {} en clase {} prioridad {}, {} cambios de contexto",
            proc_info.id, cantidad, id_hilo, info.clase, info.valor_prioridad, info.cambios_contexto
        ),
    ))
}

fn entero_o_texto(recurso: &Recurso, ruta: &str) -> Result<Valor, Falla> {
    recurso
        .estadisticas_leer(ruta)
        .map_err(|e| Falla::con_error(format!("EstadisticasLeer({})", ruta), e))
}

fn al_leer(ctx: &Ctx) -> R {
    let recurso = estadisticas(ctx)?;
    let primero = natural(&recurso, "sistema/tiempo_encendido_ns")?;
    let giros = natural(&recurso, "interrupciones/atendidas")?;
    hilo::dormir(Duracion::desde_ms(20));
    let segundo = natural(&recurso, "sistema/tiempo_encendido_ns")?;
    let giros2 = natural(&recurso, "interrupciones/atendidas")?;
    exigir(segundo >= primero + 15_000_000, || {
        format!("tras dormir 20 ms el tiempo de encendido pasó de {} a {}", primero, segundo)
    })?;
    exigir(giros2 >= giros, || format!("las interrupciones atendidas bajaron de {} a {}", giros, giros2))?;
    Ok(dice(
        "dos lecturas separadas 20 ms dan valores nuevos",
        format!("encendido {} → {} ns, interrupciones {} → {}", primero, segundo, giros, giros2),
    ))
}

fn errores(ctx: &Ctx) -> R {
    let recurso = estadisticas(ctx)?;
    let mut bufer = [0u8; 64];
    // Un nodo que no existe.
    let e = recurso.estadisticas_leer("memoria/no_existe").err();
    exigir(e == Some(Error::NoEncontrado), || format!("un nodo que no existe dio {:?}", e))?;
    let e = recurso.estadisticas_listar("nada").err();
    exigir(e == Some(Error::NoEncontrado), || format!("listar un nodo que no existe dio {:?}", e))?;
    let e = recurso.estadisticas_leer("cpu/999999/apic").err();
    exigir(e == Some(Error::NoEncontrado), || format!("una CPU que no existe dio {:?}", e))?;
    // Una ruta mal formada.
    for mala in ["memoria//libre", "/memoria", "memoria/"] {
        let e = recurso.estadisticas_leer(mala).err();
        exigir(e == Some(Error::ArgumentoInvalido), || format!("la ruta `{}` dio {:?}", mala, e))?;
    }
    let larga = "a/".repeat(200);
    let e = recurso.estadisticas_listar(&larga).err();
    exigir(e == Some(Error::ArgumentoInvalido), || format!("una ruta de 400 bytes dio {:?}", e))?;
    // Un recurso de otra parte no sirve.
    let otro = ctx.raiz()?.derivar(TipoRecurso::Mediciones).en("RecursoDerivar(Mediciones)")?;
    let e = otro.estadisticas_leer("memoria/libre").err();
    exigir(e == Some(Error::SinDerechos), || format!("un recurso de mediciones dio {:?}", e))?;
    // El raíz sí sirve.
    let por_raiz = ctx.raiz()?.estadisticas_leer("memoria/total").en("EstadisticasLeer con el raíz")?;
    exigir(por_raiz.como_natural().is_some(), || format!("el raíz leyó {}", por_raiz))?;
    // Un búfer chico dice cuánto hace falta.
    let e = llamada::estadisticas_leer(recurso.en_bruto(), "memoria/libre", &mut bufer[..1]).err();
    let necesario = match e {
        Some(e) if e.es_bufer_chico() => e.extra,
        otro => return Err(Falla::texto(format!("un búfer de 1 byte dio {:?}", otro))),
    };
    exigir(necesario == 9, || format!("`memoria/libre` dice necesitar {} bytes y un entero ocupa 9", necesario))?;
    let n = llamada::estadisticas_leer(recurso.en_bruto(), "memoria/libre", &mut bufer[..necesario as usize])
        .en("EstadisticasLeer con el tamaño justo")?;
    exigir(n == 9, || format!("con el tamaño justo se escribieron {} bytes", n))?;
    let e = llamada::estadisticas_listar(recurso.en_bruto(), "", &mut bufer[..1]).err();
    exigir(e.is_some_and(|e| e.es_bufer_chico() && e.extra > 1), || format!("listar la raíz en 1 byte dio {:?}", e))?;
    // Una manija que no es un recurso.
    let hilo_actual = Hilo::actual().en("HiloActual")?;
    let e = llamada::estadisticas_leer(hilo_actual.en_bruto(), "memoria/libre", &mut bufer).err();
    exigir(e.is_some(), || String::from("una manija de hilo sirvió como recurso de estadísticas"))?;
    Ok(dice(
        "pide lo que no se puede",
        "ruta que no existe, ruta mal formada, recurso de otra parte, manija que no es recurso y búfer chico dan su error",
    ))
}
