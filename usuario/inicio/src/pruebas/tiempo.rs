//! Tiempo: relojes, página de tiempo, esperas con plazo y temporizadores.

use alloc::format;
use alloc::string::String;

use biblioteca as nv;
use nv::interfaz::{modo_espera, paquete, senales};
use nv::llamada;
use nv::tiempo::{self, Duracion, FechaHora, Instante};
use nv::{Error, Puerto, Temporizador};

use crate::apoyo::{duracion_ns, esperar_senal, plazo_ms};
use crate::informe::{Con, Falla, Informe, R, dice, exigir};

pub fn ejecutar(informe: &mut Informe) {
    informe.seccion("tiempo");
    informe.probar("RelojMonotonico", reloj_monotonico);
    informe.probar("RelojPared", reloj_pared);
    informe.probar("PaginaTiempo (lectura sin llamada)", pagina_tiempo);
    informe.probar("Dormir con plazo", dormir);
    informe.probar("Dormir con plazo ya vencido", dormir_vencido);
    informe.probar("TemporizadorCrear/Armar/Cancelar", temporizador_senal);
    informe.probar("Temporizador con holgura", temporizador_holgura);
    informe.probar("Temporizador con puerto", temporizador_puerto);
}

fn reloj_monotonico() -> R {
    const LLAMADAS: i64 = 2000;
    let mut anterior = llamada::reloj_monotonico().en("RelojMonotonico")?;
    let inicio = tiempo::monotonico();
    for _ in 0..LLAMADAS {
        let ahora = llamada::reloj_monotonico().en("RelojMonotonico")?;
        exigir(ahora >= anterior, || {
            format!("el reloj retrocedió de {} a {} ns", anterior, ahora)
        })?;
        anterior = ahora;
    }
    let total = tiempo::monotonico().saturating_sub(inicio);
    Ok(dice(
        format!("{} lecturas con llamada al núcleo, siempre crecientes", LLAMADAS),
        format!(
            "{} ns por llamada, encendido hace {}",
            total / LLAMADAS,
            duracion_ns(anterior)
        ),
    ))
}

fn reloj_pared() -> R {
    let ns = llamada::reloj_pared().en("RelojPared")?;
    exigir(ns > 0, || format!("la hora de pared es {} ns", ns))?;
    let por_pagina = tiempo::pared();
    let desfase = (por_pagina - ns).abs();
    exigir(desfase < 50_000_000, || {
        format!("la página de tiempo y el núcleo difieren {} ns", desfase)
    })?;
    let fecha = FechaHora::desde_ns(ns);
    Ok(dice(
        "hora de pared por llamada y por página de tiempo",
        format!(
            "{} ({}), diferencia entre ambas {} ns",
            fecha,
            fecha.nombre_del_dia(),
            desfase
        ),
    ))
}

fn pagina_tiempo() -> R {
    let pagina = tiempo::pagina()
        .ok_or_else(|| Falla::texto("la página de tiempo no está disponible (PaginaTiempo)"))?;
    let confiable = pagina.tsc_confiable != 0;
    const VUELTAS: i64 = 20_000;
    let inicio = tiempo::monotonico();
    let mut anterior = inicio;
    let mut retrocesos = 0u32;
    for _ in 0..VUELTAS {
        let v = tiempo::monotonico();
        if v < anterior {
            retrocesos += 1;
        }
        anterior = v;
    }
    let por_lectura = anterior.saturating_sub(inicio) / VUELTAS;
    exigir(retrocesos == 0, || {
        format!("{} lecturas de la página retrocedieron", retrocesos)
    })?;
    let a = tiempo::monotonico();
    let k = llamada::reloj_monotonico().en("RelojMonotonico")?;
    let b = tiempo::monotonico();
    let holgura = 5_000;
    exigir(
        a.saturating_sub(holgura) <= k && k <= b.saturating_add(holgura),
        || {
            format!(
                "la página ({} y {}) y el núcleo ({}) no concuerdan",
                a, b, k
            )
        },
    )?;
    Ok(dice(
        format!(
            "lecturas del reloj sin entrar al núcleo (TSC {}, {} MHz)",
            if confiable { "confiable" } else { "no confiable: usa la llamada" },
            tiempo::frecuencia_tsc_hz() / 1_000_000
        ),
        format!(
            "{} ns por lectura, nunca retrocede, concuerda con el núcleo ({} ns de margen)",
            por_lectura,
            b - a
        ),
    ))
}

fn dormir_hasta(plazo: Instante) -> Result<(), Falla> {
    match llamada::dormir(plazo.plazo()) {
        Ok(()) | Err(Error::PlazoVencido) => Ok(()),
        Err(e) => Err(Falla::con_error("Dormir", e)),
    }
}

fn dormir() -> R {
    let mut texto = String::new();
    let casos: [(u64, u32); 4] = [(1, 20), (5, 10), (20, 5), (100, 3)];
    for (ms, repeticiones) in casos {
        let pedido = Duracion::desde_ms(ms);
        let mut peor = 0u64;
        let mut suma = 0u64;
        for _ in 0..repeticiones {
            let plazo = Instante::ahora().mas(pedido);
            dormir_hasta(plazo)?;
            let ahora = Instante::ahora();
            let adelanto = plazo.como_ns().saturating_sub(ahora.como_ns());
            exigir(adelanto <= 2_000, || {
                format!("despertó {} ns antes del plazo (dormir {} ms)", adelanto, ms)
            })?;
            let tarde = ahora.como_ns().saturating_sub(plazo.como_ns()).max(0) as u64;
            suma += tarde;
            peor = peor.max(tarde);
        }
        let media = suma / u64::from(repeticiones);
        exigir(peor < 20_000_000, || {
            format!("{} ms: se pasó {} µs del plazo", ms, peor / 1000)
        })?;
        texto.push_str(&format!(
            "{} ms: +{} µs media, +{} µs peor; ",
            ms,
            media / 1000,
            peor / 1000
        ));
    }
    Ok(dice(
        "durmió hasta plazos absolutos y midió cuánto se pasó",
        texto.trim_end_matches("; "),
    ))
}

fn dormir_vencido() -> R {
    let pasado = tiempo::monotonico().saturating_sub(1_000_000);
    let inicio = Instante::ahora();
    let resultado = llamada::dormir(pasado);
    let tardo = inicio.transcurrido();
    match resultado {
        Ok(()) | Err(Error::PlazoVencido) => {}
        Err(e) => return Err(Falla::con_error("Dormir", e)),
    }
    exigir(tardo.como_ns() < 1_000_000, || {
        format!("con el plazo vencido tardó {}", tardo)
    })?;
    Ok(dice(
        "Dormir con un plazo de hace 1 ms",
        format!("volvió en {} con {:?}", tardo, resultado),
    ))
}

fn temporizador_senal() -> R {
    let temporizador = Temporizador::crear().en("TemporizadorCrear")?;
    let plazo = Instante::ahora().mas(Duracion::desde_ms(5));
    temporizador.armar(plazo.plazo(), 0).en("TemporizadorArmar")?;
    let observadas =
        esperar_senal(&temporizador, senales::VENCIDO, 500).en("ObjetoEsperar(VENCIDO)")?;
    let tarde = Instante::ahora().como_ns().saturating_sub(plazo.como_ns());
    exigir(observadas & senales::VENCIDO != 0, || {
        format!("observó las señales {:#x} y no VENCIDO", observadas)
    })?;
    exigir(tarde >= -2_000, || {
        format!("VENCIDO apareció {} ns antes del plazo", -tarde)
    })?;
    let cancelado = Temporizador::crear().en("TemporizadorCrear")?;
    cancelado.armar(plazo_ms(150), 0).en("TemporizadorArmar")?;
    cancelado.cancelar().en("TemporizadorCancelar")?;
    match cancelado.esperar(senales::VENCIDO, plazo_ms(250)) {
        Err(Error::PlazoVencido) => {}
        Ok(_) => return Err(Falla::texto("un temporizador cancelado venció igual")),
        Err(e) => return Err(Falla::con_error("ObjetoEsperar", e)),
    }
    Ok(dice(
        "armó un temporizador a 5 ms, esperó VENCIDO y probó que cancelar lo detiene",
        format!("venció con +{} µs de retraso; el cancelado no venció", tarde / 1000),
    ))
}

fn temporizador_holgura() -> R {
    let temporizador = Temporizador::crear().en("TemporizadorCrear")?;
    let inicio = Instante::ahora();
    let plazo = inicio.mas(Duracion::desde_ms(10));
    temporizador
        .armar(plazo.plazo(), 5_000_000)
        .en("TemporizadorArmar")?;
    esperar_senal(&temporizador, senales::VENCIDO, 500).en("ObjetoEsperar(VENCIDO)")?;
    let tardo = inicio.transcurrido();
    exigir(tardo.como_ns() + 2_000 >= 10_000_000, || {
        format!("venció a los {}, antes de los 10 ms", tardo)
    })?;
    exigir(tardo.como_ns() < 40_000_000, || {
        format!("con 5 ms de holgura venció a los {}", tardo)
    })?;
    Ok(dice(
        "temporizador a 10 ms con 5 ms de holgura",
        format!("venció a los {}", tardo),
    ))
}

fn temporizador_puerto() -> R {
    let puerto = Puerto::crear().en("PuertoCrear")?;
    let temporizador = Temporizador::crear().en("TemporizadorCrear")?;
    puerto
        .observar(&temporizador, 0x71, senales::VENCIDO, modo_espera::UNA_VEZ)
        .en("ObjetoEsperarAsincrono")?;
    let inicio = Instante::ahora();
    temporizador
        .armar(plazo_ms(3), 0)
        .en("TemporizadorArmar")?;
    let llegado = puerto.esperar_uno(plazo_ms(500)).en("PuertoEsperar")?;
    let tardo = inicio.transcurrido();
    exigir(
        llegado.tipo == paquete::SENAL && llegado.clave == 0x71,
        || format!("llegó un paquete de tipo {} y clave {:#x}", llegado.tipo, llegado.clave),
    )?;
    exigir(llegado.datos[0] & u64::from(senales::VENCIDO) != 0, || {
        format!("el paquete trae las señales {:#x}", llegado.datos[0])
    })?;
    Ok(dice(
        "temporizador observado por un puerto (UNA_VEZ), armado a 3 ms",
        format!("paquete SENAL con clave 0x71 a los {}", tardo),
    ))
}
