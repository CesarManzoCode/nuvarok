//! Mediciones: sistema y CPU, contadores de rendimiento (PMU), trazas del
//! núcleo, registro del núcleo, puntos de parada del depurador del núcleo y
//! bytes aleatorios.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::arch::asm;

use biblioteca as nv;
use nv::interfaz::{ConfigContadores, evento_generico};
use nv::llamada;
use nv::tiempo::{Duracion, Instante};
use nv::Hilo;

use crate::apoyo::mib;
use crate::ctx::Ctx;
use crate::informe::{Con, Falla, Informe, R, dice, exigir};

pub fn ejecutar(informe: &mut Informe, ctx: &Ctx) {
    informe.seccion("mediciones y registro");
    informe.probar("MedicionesSistema", || sistema(ctx));
    informe.probar_con("MedicionesCpu (cada CPU)", |detalle| por_cpu(ctx, detalle));
    informe.probar("Contadores de rendimiento (instrucciones y ciclos)", || contadores(ctx));
    informe.probar("TrazaControlar y TrazaLeer", || trazas(ctx));
    informe.probar("DepuradorProbar (puntos de parada del núcleo y paso a paso)", || depurador(ctx));
    informe.probar_con("RegistroLeer (registro del núcleo)", |detalle| registro(ctx, detalle));
    informe.probar("AzarObtener y AzarAgregar", azar);
}

fn sistema(ctx: &Ctx) -> R {
    let inicio = Instante::ahora();
    let m = ctx.raiz()?.mediciones_sistema().en("MedicionesSistema")?;
    let tardo = inicio.transcurrido();
    exigir(m.cpus >= 1, || "el sistema dice tener 0 CPU".into())?;
    exigir(m.memoria_libre <= m.memoria_total && m.memoria_total > 0, || {
        format!("memoria libre {} sobre total {}", m.memoria_libre, m.memoria_total)
    })?;
    exigir(m.procesos >= 1 && m.hilos >= 1, || {
        format!("{} procesos y {} hilos", m.procesos, m.hilos)
    })?;
    Ok(dice(
        "leyó las mediciones del sistema",
        format!(
            "encendido {}, {} CPU, {} procesos, {} hilos, memoria {} libres de {} (núcleo {}, recuperable {}), arranque: cargador {} ms y núcleo {} ms; leído en {}",
            Duracion::desde_ns(m.tiempo_encendido_ns),
            m.cpus,
            m.procesos,
            m.hilos,
            mib(m.memoria_libre),
            mib(m.memoria_total),
            mib(m.memoria_nucleo),
            mib(m.memoria_recuperable),
            m.arranque_cargador_ns / 1_000_000,
            m.arranque_nucleo_ns / 1_000_000,
            tardo
        ),
    ))
}

fn por_cpu(ctx: &Ctx, detalle: &mut Vec<String>) -> R {
    let raiz = ctx.raiz()?;
    let mut llamadas = 0u64;
    let mut interrupciones = 0u64;
    for cpu in 0..ctx.cpus {
        let m = raiz.mediciones_cpu(cpu).en("MedicionesCpu")?;
        exigir(m.cpu == cpu, || format!("pidió la CPU {} y recibió la {}", cpu, m.cpu))?;
        llamadas += m.llamadas;
        interrupciones += m.interrupciones;
        detalle.push(format!(
            "CPU {} (APIC {}): {} MHz, estado C{}, usuario {} ms, núcleo {} ms, inactiva {} ms, interrupciones {} ms; {} cambios de contexto, {} interrupciones, {} llamadas, {} fallos de página, {} IPI, {} vaciados de TLB, {} hilos listos; latencia de despertar p50 {} µs, p90 {} µs, p99 {} µs, máx {} µs",
            m.cpu,
            m.apic,
            m.frecuencia_mhz,
            m.estado_c,
            m.tiempo_usuario_ns / 1_000_000,
            m.tiempo_nucleo_ns / 1_000_000,
            m.tiempo_inactivo_ns / 1_000_000,
            m.tiempo_interrupciones_ns / 1_000_000,
            m.cambios_contexto,
            m.interrupciones,
            m.llamadas,
            m.fallos_pagina,
            m.ipis,
            m.vaciados_tlb,
            m.hilos_listos,
            m.latencia_ns[0] / 1000,
            m.latencia_ns[1] / 1000,
            m.latencia_ns[2] / 1000,
            m.latencia_ns[3] / 1000
        ));
    }
    exigir(llamadas > 0 && interrupciones > 0, || {
        format!("ninguna CPU cuenta llamadas ({}) o interrupciones ({})", llamadas, interrupciones)
    })?;
    Ok(dice(
        format!("leyó las mediciones de las {} CPU", ctx.cpus),
        format!("{} llamadas y {} interrupciones en total (detalle debajo)", llamadas, interrupciones),
    ))
}

/// Bucle de `n` vueltas de tres instrucciones (`sub`, `nop`, `jnz`): el `nop`
/// impide que el procesador funda `sub` con `jnz`, así que cada vuelta retira
/// exactamente tres instrucciones.
fn bucle_medido(vueltas: u64) {
    // SEGURIDAD: solo usa el registro de la cuenta y los indicadores; no toca
    // memoria ni la pila.
    unsafe {
        asm!(
            "2:",
            "sub {n}, 1",
            "nop",
            "jnz 2b",
            n = inout(reg) vueltas => _,
            options(nomem, nostack),
        );
    }
}

fn contadores(ctx: &Ctx) -> R {
    const VUELTAS: u64 = 5_000_000;
    let raiz = ctx.raiz()?;
    let yo = Hilo::actual().en("HiloActual")?;
    let mut configuracion = ConfigContadores::default();
    configuracion.hilo = yo.en_bruto();
    configuracion.cantidad = 3;
    // Ciclos sin detener e instrucciones retiradas, por su nombre: el código
    // cambia de un procesador a otro.
    // Las del programa van aparte (bit 16, `USR`): si una interrupción del
    // núcleo cae en medio del bucle, la cuenta de ambos modos la incluye (E-211).
    let instrucciones_retiradas = evento_generico::MARCA | evento_generico::INSTRUCCIONES as u64;
    configuracion.eventos[0] = evento_generico::MARCA | evento_generico::CICLOS as u64;
    configuracion.eventos[1] = instrucciones_retiradas | 1 << 16;
    configuracion.eventos[2] = instrucciones_retiradas;
    let contadores = raiz.crear_contadores(&configuracion).en("ContadoresCrear")?;
    let mut valores = [0u64; 3];
    contadores.controlar(true).en("ContadoresControlar(habilitar)")?;
    let inicio = Instante::ahora();
    bucle_medido(VUELTAS);
    let tardo = inicio.transcurrido();
    contadores.controlar(false).en("ContadoresControlar(detener)")?;
    contadores.leer(&mut valores).en("ContadoresLeer")?;
    let [ciclos, instrucciones, en_ambos] = valores;
    let esperadas = VUELTAS * 3;
    exigir(instrucciones >= esperadas / 100 * 95, || {
        format!(
            "el bucle retira {} instrucciones y el contador contó {} (menos del 95%)",
            esperadas, instrucciones
        )
    })?;
    exigir(instrucciones <= esperadas / 100 * 105, || {
        format!(
            "el bucle retira {} instrucciones y el contador contó {} (más del 105%)",
            esperadas, instrucciones
        )
    })?;
    exigir(en_ambos >= instrucciones, || {
        format!("{} instrucciones en ambos modos y {} solo del programa", en_ambos, instrucciones)
    })?;
    exigir(ciclos >= VUELTAS / 10 * 9, || {
        format!("{} ciclos para {} vueltas de un bucle de al menos 1 ciclo por vuelta", ciclos, VUELTAS)
    })?;
    let frecuencia_mhz = ciclos * 1000 / tardo.como_ns().max(1);
    Ok(dice(
        format!("midió un bucle de {} vueltas (3 instrucciones cada una) con la PMU", VUELTAS),
        format!(
            "{} instrucciones (esperadas {}) y {} del núcleo, {} ciclos, {}.{:02} instrucciones por ciclo, ≈{} MHz efectivos, {} de reloj",
            instrucciones,
            esperadas,
            en_ambos - instrucciones,
            ciclos,
            en_ambos / ciclos.max(1),
            (en_ambos * 100 / ciclos.max(1)) % 100,
            frecuencia_mhz,
            tardo
        ),
    ))
}

fn trazas(ctx: &Ctx) -> R {
    let raiz = ctx.raiz()?;
    let categorias = match raiz.traza_controlar(u64::MAX) {
        Ok(()) => u64::MAX,
        Err(_) => {
            raiz.traza_controlar(1).en("TrazaControlar(categoría 1)")?;
            1
        }
    };
    // Actividad que el núcleo pueda trazar.
    for _ in 0..50 {
        nv::hilo::dormir(Duracion::desde_us(100));
        Hilo::ceder().en("HiloCeder")?;
    }
    let mut buffer = vec![0u8; 16 * 1024];
    let mut total = 0usize;
    let mut con_datos = 0u32;
    for cpu in 0..ctx.cpus {
        let leidos = raiz.traza_leer(cpu, &mut buffer).en("TrazaLeer")?;
        exigir(leidos <= buffer.len(), || format!("TrazaLeer devolvió {} bytes en un búfer de {}", leidos, buffer.len()))?;
        total += leidos;
        if leidos > 0 {
            con_datos += 1;
        }
    }
    raiz.traza_controlar(0).en("TrazaControlar(desactivar)")?;
    exigir(total > 0, || "con trazas activas y actividad no se leyó ningún evento de ninguna CPU".into())?;
    Ok(dice(
        format!("activó las categorías {:#x}, generó actividad, leyó cada CPU y desactivó", categorias),
        format!("{} bytes de eventos en {} CPU de {}", total, con_datos, ctx.cpus),
    ))
}

fn depurador(ctx: &Ctx) -> R {
    let p = ctx.raiz()?.depurador_probar().en("DepuradorProbar")?;
    let modo = match p.modo {
        0 => "apagado",
        1 => "monitor",
        2 => "gdb",
        _ => "desconocido",
    };
    exigir(p.disparos_software == p.llamadas && p.restaurado == 1, || {
        format!(
            "punto de software: {} disparos en {} llamadas; byte original restaurado: {}",
            p.disparos_software,
            p.llamadas,
            if p.restaurado == 1 { "sí" } else { "no" }
        )
    })?;
    exigir(p.ranura != u32::MAX, || "no quedó ninguna ranura DR0..DR3 libre para los puntos de hardware".into())?;
    exigir(p.disparos_ejecucion == p.llamadas, || {
        format!("punto de hardware de ejecución: {} disparos en {} llamadas", p.disparos_ejecucion, p.llamadas)
    })?;
    exigir(p.disparos_escritura == p.escrituras, || {
        format!("punto de hardware de escritura: {} disparos en {} escrituras", p.disparos_escritura, p.escrituras)
    })?;
    exigir(p.pasos >= p.pasos_esperados, || {
        format!("paso a paso: {} pasos atrapados, se esperaban al menos {}", p.pasos, p.pasos_esperados)
    })?;
    exigir(p.resultado_con_puntos == p.resultado_esperado, || {
        format!(
            "la función con los puntos puestos dio {:#x} y sin ellos {:#x}",
            p.resultado_con_puntos, p.resultado_esperado
        )
    })?;
    Ok(dice(
        "puso, disparó y quitó en el núcleo un int3, un punto de ejecución y uno de escritura, y siguió paso a paso; la máquina siguió",
        format!(
            "int3 {}/{}, ejecución {}/{} y escritura {}/{} en DR{}, {} pasos (mínimo {}), resultado igual con y sin puntos; depurador {}, puerto serie {}",
            p.disparos_software,
            p.llamadas,
            p.disparos_ejecucion,
            p.llamadas,
            p.disparos_escritura,
            p.escrituras,
            p.ranura,
            p.pasos,
            p.pasos_esperados,
            modo,
            if p.serie == 1 { "presente" } else { "ausente" }
        ),
    ))
}

/// Una entrada del registro del núcleo ya separada (formato de `RegistroLeer`:
/// secuencia u64, instante i64, CPU u16, nivel u8, reservado u8, largo u32 y
/// el texto UTF-8).
struct Entrada {
    secuencia: u64,
    instante_ns: i64,
    cpu: u16,
    nivel: u8,
    texto: String,
}

const CABECERA_ENTRADA: usize = 24;
const LARGO_MAXIMO_TEXTO: usize = 512;

/// Separa las entradas de un bloque leído. Falla si alguna no respeta el formato.
fn separar(bloque: &[u8], entradas: &mut Vec<Entrada>) -> Result<usize, Falla> {
    let mut posicion = 0usize;
    let mut cuantas = 0usize;
    while posicion < bloque.len() {
        exigir(bloque.len() - posicion >= CABECERA_ENTRADA, || {
            format!("quedan {} bytes sueltos al final del bloque, menos que una cabecera", bloque.len() - posicion)
        })?;
        let cabecera = &bloque[posicion..posicion + CABECERA_ENTRADA];
        let palabra = |desde: usize| {
            let mut b = [0u8; 8];
            b.copy_from_slice(&cabecera[desde..desde + 8]);
            b
        };
        let secuencia = u64::from_le_bytes(palabra(0));
        let instante_ns = i64::from_le_bytes(palabra(8));
        let cpu = u16::from_le_bytes([cabecera[16], cabecera[17]]);
        let nivel = cabecera[18];
        let largo = u32::from_le_bytes([cabecera[20], cabecera[21], cabecera[22], cabecera[23]]) as usize;
        exigir(nivel <= 3, || format!("la entrada {} tiene nivel {}", secuencia, nivel))?;
        exigir(largo <= LARGO_MAXIMO_TEXTO, || format!("la entrada {} dice medir {} bytes", secuencia, largo))?;
        let inicio_texto = posicion + CABECERA_ENTRADA;
        exigir(inicio_texto + largo <= bloque.len(), || {
            format!("la entrada {} se corta en el borde del bloque", secuencia)
        })?;
        let texto = core::str::from_utf8(&bloque[inicio_texto..inicio_texto + largo])
            .map_err(|_| Falla::texto(format!("el texto de la entrada {} no es UTF-8", secuencia)))?;
        if let Some(anterior) = entradas.last() {
            exigir(secuencia > anterior.secuencia, || {
                format!("la entrada {} viene después de la {}", secuencia, anterior.secuencia)
            })?;
        }
        entradas.push(Entrada { secuencia, instante_ns, cpu, nivel, texto: String::from(texto) });
        if entradas.len() > 8 {
            entradas.remove(0);
        }
        posicion = inicio_texto + largo;
        cuantas += 1;
    }
    Ok(cuantas)
}

fn registro(ctx: &Ctx, detalle: &mut Vec<String>) -> R {
    let raiz = ctx.raiz()?;
    let mut secuencia = 0u64;
    let mut total = 0usize;
    let mut cuantas = 0usize;
    let mut ultimas: Vec<Entrada> = Vec::new();
    let mut buffer = vec![0u8; 4096];
    for _ in 0..4096 {
        let (leidos, siguiente) = raiz.registro_leer(secuencia, &mut buffer).en("RegistroLeer")?;
        if leidos == 0 {
            break;
        }
        total += leidos;
        cuantas += separar(&buffer[..leidos], &mut ultimas)?;
        exigir(siguiente > secuencia, || {
            format!("la secuencia no avanza ({} → {})", secuencia, siguiente)
        })?;
        secuencia = siguiente;
    }
    exigir(total > 0, || "el registro del núcleo está vacío".into())?;
    for entrada in &ultimas {
        let nivel = match entrada.nivel {
            0 => "error",
            1 => "aviso",
            2 => "info",
            _ => "depurar",
        };
        let primera_linea = entrada.texto.lines().next().unwrap_or("");
        detalle.push(format!(
            "registro #{} [{} cpu{} {}] {}",
            entrada.secuencia,
            Duracion::desde_ns(entrada.instante_ns.max(0) as u64),
            entrada.cpu,
            nivel,
            primera_linea
        ));
    }
    Ok(dice(
        "leyó el registro del núcleo completo de a 4 KiB y separó cada entrada",
        format!(
            "{} entradas bien formadas, {} bytes en total hasta la secuencia {}; las últimas debajo",
            cuantas, total, secuencia
        ),
    ))
}

fn azar() -> R {
    let mut a = [0u8; 64];
    let mut b = [0u8; 64];
    llamada::azar_obtener(&mut a).en("AzarObtener")?;
    llamada::azar_obtener(&mut b).en("AzarObtener")?;
    exigir(a != b, || "dos lecturas de 64 bytes aleatorios salieron iguales".into())?;
    exigir(a.iter().any(|x| *x != 0) && b.iter().any(|x| *x != 0), || {
        "una lectura de bytes aleatorios salió toda en ceros".into()
    })?;
    llamada::azar_agregar(&a).en("AzarAgregar")?;
    let mut c = [0u8; 64];
    llamada::azar_obtener(&mut c).en("AzarObtener")?;
    exigir(c != a && c != b, || "tras agregar entropía se repitió una lectura anterior".into())?;
    let bits: u32 = a.iter().map(|x| x.count_ones()).sum();
    exigir((200..=312).contains(&bits), || {
        format!("{} bits en uno de 512: demasiado lejos de la mitad", bits)
    })?;
    Ok(dice(
        "pidió 64 bytes dos veces, agregó entropía y pidió otra vez",
        format!("las tres lecturas son distintas y no nulas; {} bits en uno de 512", bits),
    ))
}
