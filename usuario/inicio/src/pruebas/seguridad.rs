//! Protecciones del núcleo en la máquina real: pila sombra (núcleo y
//! usuario, con un hijo que pisa su dirección de retorno y debe recibir #CP),
//! canarios de pila, registro de eventos de seguridad (lectura, suscripción,
//! negación de derechos, W^X) y volcado de memoria (uno de prueba y el del
//! arranque anterior, si lo hubo).
//!
//! Las pruebas que detienen el núcleo a propósito (`fallo_a_proposito`) solo
//! corren con la opción de arranque `probar_fallo=canario|pila_sombra`.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca as nv;
use comun::volcado::{self, Volcado, causa, seccion};
use nv::interfaz::{
    EventoSeguridad, InfoSeguridad, Llamada, TipoRecurso, evento_seguridad, info_seguridad, mapeo, paquete,
    prueba_seguridad,
};
use nv::{Error, Hilo, Inicio, Memoria, Puerto, Recurso};

use crate::apoyo::{Mapeo, plazo_ms};
use crate::ctx::Ctx;
use crate::ensamblador::{Codigo, Reg};
use crate::hijos::{BASE_CODIGO, Hijo};
use crate::informe::{Con, Falla, Informe, R, dice, exigir};

pub fn ejecutar(informe: &mut Informe, ctx: &Ctx, inicio: &Inicio) {
    informe.seccion("seguridad");
    informe.probar("SeguridadInfo: estado de las protecciones", || info(ctx));
    informe.probar("Recurso de otro tipo: SinDerechos y evento SIN_DERECHOS", || sin_derechos(ctx));
    informe.probar("SeguridadLeer: anillo de eventos en orden", || leer_anillo(ctx));
    informe.probar("SeguridadSuscribir: paquete por evento", || suscripcion(ctx));
    informe.probar("W^X negado queda en el registro de seguridad", || w_x(ctx));
    informe.probar("Canario del protector de pila del compilador", || canario(ctx));
    informe.probar("Canarios al pie de las pilas del núcleo", || canario_pilas(ctx));
    informe.probar("Pila sombra del núcleo", || pila_sombra_nucleo(ctx));
    informe.probar("Pila sombra de usuario del hilo actual", || pila_sombra_propia(ctx));
    informe.probar("#CP: un hijo pisa su dirección de retorno", || hijo_pisa_retorno(ctx));
    informe.probar("Volcado de prueba: formato y lector", || volcado_prueba(ctx));
    informe.probar_con("Volcado del fallo del arranque anterior", |detalle| volcado_previo(inicio, detalle));
}

fn recurso(ctx: &Ctx) -> Result<Recurso, Falla> {
    ctx.raiz()?.derivar(TipoRecurso::Seguridad).en("RecursoDerivar(Seguridad)")
}

fn leer_info(r: &Recurso) -> Result<InfoSeguridad, Falla> {
    r.seguridad_info().en("SeguridadInfo")
}

/// Eventos con secuencia `>= desde` (hasta 256).
fn eventos_desde(r: &Recurso, desde: u64) -> Result<Vec<EventoSeguridad>, Falla> {
    let mut eventos = vec![EventoSeguridad::default(); 256];
    let (n, _) = r.seguridad_leer(desde, &mut eventos).en("SeguridadLeer")?;
    eventos.truncate(n);
    Ok(eventos)
}

fn si_no(valor: bool) -> &'static str {
    if valor { "sí" } else { "no" }
}

fn info(ctx: &Ctx) -> R {
    let r = recurso(ctx)?;
    let i = leer_info(&r)?;
    let b = i.banderas;
    let tiene = |bit: u64| b & bit != 0;
    exigir(tiene(info_seguridad::PROTECTOR_PILA), || {
        "el núcleo no se compiló con el protector de pila (construir.sh lo pide)".into()
    })?;
    exigir(tiene(info_seguridad::CANARIO_ELEGIDO), || "el canario del protector no se eligió al azar".into())?;
    exigir(tiene(info_seguridad::CANARIO_PIE_PILAS), || "falta el canario al pie de las pilas".into())?;
    if tiene(info_seguridad::CPU_PILA_SOMBRA) && !tiene(info_seguridad::PILA_SOMBRA_APAGADA) {
        exigir(tiene(info_seguridad::PILA_SOMBRA_NUCLEO), || {
            "el procesador declara pila sombra y la del núcleo no está encendida".into()
        })?;
        exigir(tiene(info_seguridad::PILA_SOMBRA_USUARIO), || {
            "el procesador declara pila sombra y la de usuario no está encendida".into()
        })?;
    }
    exigir(i.capacidad_anillo > 0, || "el anillo de eventos no tiene capacidad".into())?;
    Ok(dice(
        "pidió el estado de las protecciones con un recurso de seguridad derivado del raíz",
        format!(
            "CET_SS en la CPU {}, pila sombra del núcleo {} ({} pilas), de usuario {} ({} creadas), protector de pila {}, canario al azar {}, {} comprobaciones de canario al pie, anillo {} eventos ({} registrados, {} descartados), volcado {} KiB{}",
            si_no(tiene(info_seguridad::CPU_PILA_SOMBRA)),
            si_no(tiene(info_seguridad::PILA_SOMBRA_NUCLEO)),
            i.pilas_sombra_nucleo,
            si_no(tiene(info_seguridad::PILA_SOMBRA_USUARIO)),
            i.pilas_sombra_usuario,
            si_no(tiene(info_seguridad::PROTECTOR_PILA)),
            si_no(tiene(info_seguridad::CANARIO_ELEGIDO)),
            i.comprobaciones_canario,
            i.capacidad_anillo,
            i.proximo_evento,
            i.eventos_descartados,
            i.volcado_capacidad / 1024,
            if tiene(info_seguridad::PILA_SOMBRA_APAGADA) { "; pila sombra apagada por opción" } else { "" }
        ),
    ))
}

fn sin_derechos(ctx: &Ctx) -> R {
    let r = recurso(ctx)?;
    let desde = leer_info(&r)?.proximo_evento;
    let otro = ctx.raiz()?.derivar(TipoRecurso::Registro).en("RecursoDerivar(Registro)")?;
    match otro.seguridad_info() {
        Err(Error::SinDerechos) => {}
        Err(e) => return Err(Falla::con_error("SeguridadInfo con un recurso de registro devolvió otro error", e)),
        Ok(_) => return Err(Falla::texto("SeguridadInfo aceptó un recurso de registro")),
    }
    let eventos = eventos_desde(&r, desde)?;
    let numero = Llamada::SeguridadInfo as u64;
    let evento = eventos
        .iter()
        .find(|e| e.tipo == evento_seguridad::SIN_DERECHOS && e.datos[0] == numero)
        .ok_or_else(|| Falla::texto(format!("no apareció el evento SIN_DERECHOS de la llamada {}", numero)))?;
    Ok(dice(
        "pidió SeguridadInfo con un recurso de registro",
        format!("SinDerechos y el evento {} (SIN_DERECHOS, llamada {}, proceso {})", evento.secuencia, numero, evento.proceso),
    ))
}

fn leer_anillo(ctx: &Ctx) -> R {
    let r = recurso(ctx)?;
    let i = leer_info(&r)?;
    let mut eventos = vec![EventoSeguridad::default(); 64];
    let (n, siguiente) = r.seguridad_leer(0, &mut eventos).en("SeguridadLeer")?;
    exigir(n <= 64, || format!("SeguridadLeer copió {} eventos en un búfer de 64", n))?;
    for par in eventos[..n].windows(2) {
        exigir(par[1].secuencia > par[0].secuencia, || {
            format!("secuencias fuera de orden: {} y luego {}", par[0].secuencia, par[1].secuencia)
        })?;
    }
    if n > 0 {
        exigir(siguiente == eventos[n - 1].secuencia + 1, || {
            format!("la secuencia siguiente es {} y el último evento {}", siguiente, eventos[n - 1].secuencia)
        })?;
    }
    let por_tipo: Vec<String> = (1..=evento_seguridad::MAXIMO as usize)
        .filter(|&t| i.por_tipo[t] > 0)
        .map(|t| format!("{} {}", nombre_evento(t as u32), i.por_tipo[t]))
        .collect();
    Ok(dice(
        "leyó el anillo desde la secuencia 0",
        format!(
            "{} eventos en orden (primero {}), siguiente {}; por tipo: {}",
            n,
            eventos.first().map_or(0, |e| e.secuencia),
            siguiente,
            if por_tipo.is_empty() { String::from("ninguno") } else { por_tipo.join(", ") }
        ),
    ))
}

fn nombre_evento(tipo: u32) -> &'static str {
    match tipo {
        evento_seguridad::PILA_SOMBRA => "pila sombra",
        evento_seguridad::SMEP => "SMEP",
        evento_seguridad::SMAP => "SMAP",
        evento_seguridad::NX => "NX",
        evento_seguridad::W_X => "W^X",
        evento_seguridad::SIN_DERECHOS => "sin derechos",
        evento_seguridad::FALLO_PROGRAMA => "fallo de programa",
        evento_seguridad::CAMBIO_PRIVILEGIADO => "cambio privilegiado",
        evento_seguridad::CANARIO => "canario",
        evento_seguridad::PRUEBA => "prueba",
        evento_seguridad::ANCLA => "ancla",
        _ => "?",
    }
}

fn suscripcion(ctx: &Ctx) -> R {
    let r = recurso(ctx)?;
    let puerto = Puerto::crear().en("PuertoCrear")?;
    let clave = 0x5E6_0001;
    r.seguridad_suscribir(&puerto, clave).en("SeguridadSuscribir")?;
    let argumento = 0xC0FF_EE5E;
    let secuencia = r.seguridad_probar(prueba_seguridad::EVENTO, argumento).en("SeguridadProbar(EVENTO)")?;
    // Antes del de prueba puede llegar el de la suscripción misma (cambio privilegiado).
    let limite = plazo_ms(2000);
    loop {
        let p = puerto.esperar_uno(limite).en("PuertoEsperar(paquete de seguridad)")?;
        exigir(p.clave == clave && p.tipo == paquete::SEGURIDAD, || {
            format!("llegó un paquete con clave {:#x} y tipo {}", p.clave, p.tipo)
        })?;
        if p.datos[1] < secuencia {
            continue;
        }
        exigir(p.datos[1] == secuencia, || format!("el paquete es del evento {} y se esperaba {}", p.datos[1], secuencia))?;
        exigir(p.datos[0] as u32 == evento_seguridad::PRUEBA, || format!("el paquete es del tipo {}", p.datos[0] as u32))?;
        exigir(p.datos[3] == argumento, || format!("el dato del evento es {:#x} y se esperaba {:#x}", p.datos[3], argumento))?;
        return Ok(dice(
            "se suscribió con un puerto y pidió un evento de prueba",
            format!("paquete SEGURIDAD del evento {} (CPU {}) con el dato {:#x}", secuencia, p.datos[0] >> 32, argumento),
        ));
    }
}

fn w_x(ctx: &Ctx) -> R {
    let r = recurso(ctx)?;
    let desde = leer_info(&r)?.proximo_evento;
    let memoria = Memoria::crear(4096).en("MemoriaCrear")?;
    let todo = mapeo::LEER | mapeo::ESCRIBIR | mapeo::EJECUTAR;
    match nv::memoria::mapear(&memoria, 0, 4096, todo) {
        Ok(direccion) => {
            // SEGURIDAD: el mapeo es el recién hecho y nadie más lo usa.
            let _ = unsafe { nv::memoria::desmapear(direccion, 4096) };
            return Err(Falla::texto("mapear RWX se aceptó"));
        }
        Err(_) => {}
    }
    let eventos = eventos_desde(&r, desde)?;
    let evento = eventos
        .iter()
        .find(|e| e.tipo == evento_seguridad::W_X)
        .ok_or_else(|| Falla::texto("el mapeo RWX se negó pero no quedó el evento W_X"))?;
    Ok(dice(
        "pidió mapear una página escribible y ejecutable a la vez",
        format!("negado; evento {} W^X (permisos {:#x}, {} bytes)", evento.secuencia, evento.datos[0], evento.datos[2]),
    ))
}

fn canario(ctx: &Ctx) -> R {
    let r = recurso(ctx)?;
    let cuantas = r.seguridad_probar(prueba_seguridad::CANARIO, 0).en("SeguridadProbar(CANARIO)")?;
    exigir(cuantas >= 1, || "el marco de una función con arreglo no tiene el canario".into())?;
    Ok(dice(
        "el núcleo buscó el canario en el marco de una función protegida",
        format!("{} palabra(s) del marco con el canario del arranque", cuantas),
    ))
}

fn canario_pilas(ctx: &Ctx) -> R {
    let r = recurso(ctx)?;
    let antes = leer_info(&r)?.comprobaciones_canario;
    let cuantas = r.seguridad_probar(prueba_seguridad::CANARIO_PILAS, 0).en("SeguridadProbar(CANARIO_PILAS)")?;
    let despues = leer_info(&r)?.comprobaciones_canario;
    exigir(cuantas > 0, || "no se comprobó ninguna pila".into())?;
    exigir(despues >= antes + cuantas, || {
        format!("las comprobaciones pasaron de {} a {} con {} pilas comprobadas", antes, despues, cuantas)
    })?;
    Ok(dice(
        "pidió comprobar el canario al pie de todas las pilas del núcleo",
        format!("{} pilas intactas; {} comprobaciones desde el arranque (cada cambio de hilo suma)", cuantas, despues),
    ))
}

fn pila_sombra_nucleo(ctx: &Ctx) -> R {
    let r = recurso(ctx)?;
    let i = leer_info(&r)?;
    if i.banderas & info_seguridad::CPU_PILA_SOMBRA == 0 {
        return Err(Falla::con_error("el procesador no declara pila sombra (CPUID 7.0 ECX bit 7)", Error::NoSoportado));
    }
    // El núcleo la entrega con el bit 63 apagado; se pone de vuelta.
    let ssp = r.seguridad_probar(prueba_seguridad::PILA_SOMBRA_NUCLEO, 0).en("SeguridadProbar(PILA_SOMBRA_NUCLEO)")? | (1 << 63);
    exigir(ssp != 0 && ssp % 8 == 0, || format!("puntero de la pila sombra del núcleo {:#x}", ssp))?;
    Ok(dice(
        "el núcleo leyó su pila sombra dentro de una función",
        format!("arriba estaba su propia dirección de retorno; SSP {:#x}; {} pilas sombra del núcleo", ssp, i.pilas_sombra_nucleo),
    ))
}

fn pila_sombra_propia(ctx: &Ctx) -> R {
    let r = recurso(ctx)?;
    let i = leer_info(&r)?;
    let hilo = Hilo::actual().en("HiloActual")?;
    let p = hilo.pila_sombra().en("HiloPilaSombra")?;
    if i.banderas & info_seguridad::PILA_SOMBRA_USUARIO == 0 {
        exigir(p.activa == 0, || "la pila sombra de usuario no está encendida pero el hilo dice que sí".into())?;
        return Err(Falla::con_error("la pila sombra de usuario no está encendida", Error::NoSoportado));
    }
    exigir(p.activa == 1, || "el hilo de inicio corre sin pila sombra".into())?;
    exigir(p.ssp >= p.base && p.ssp < p.base + p.tamano, || {
        format!("SSP {:#x} fuera de la región {:#x}..{:#x}", p.ssp, p.base, p.base + p.tamano)
    })?;
    // La región es de solo lectura para el programa: se lee la palabra de arriba.
    // SEGURIDAD: la dirección está en la pila sombra propia, que se puede leer.
    let arriba = unsafe { core::ptr::read_volatile(p.ssp as *const u64) };
    Ok(dice(
        "preguntó por la pila sombra de usuario del hilo actual",
        format!(
            "región {:#x}..{:#x} ({} KiB), SSP {:#x} ({} entradas en uso), arriba {:#x}",
            p.base,
            p.base + p.tamano,
            p.tamano / 1024,
            p.ssp,
            (p.base + p.tamano - p.ssp) / 8,
            arriba
        ),
    ))
}

/// Programa del hijo: `call` a una función que reemplaza su dirección de
/// retorno en la pila de datos y hace `ret`. Con pila sombra: #CP (código 1,
/// NEAR-RET) en el `ret`; el padre lo continúa en `salir(0)`. Sin pila
/// sombra: el `ret` salta a `salir(7)`.
struct ProgramaRetorno {
    codigo: Codigo,
    tras_llamada: u64,
    en_ret: u64,
}

fn programa_retorno() -> ProgramaRetorno {
    let mut salida_bien = Codigo::nuevo();
    salida_bien.salir(0);
    let largo_bien = salida_bien.bytes().len();
    let mut c = Codigo::nuevo();
    // call rel32 → función (justo después del bloque de salida con 0).
    c.emitir(&[0xE8]);
    c.emitir(&(largo_bien as i32).to_le_bytes());
    let tras_llamada = c.posicion();
    c.emitir(salida_bien.bytes());
    let funcion = c.posicion();
    // mov rax, BASE + pisado; mov [rsp], rax; ret
    let pisado = funcion + 10 + 4 + 1;
    c.mov_imm(Reg::Rax, BASE_CODIGO + pisado);
    c.emitir(&[0x48, 0x89, 0x04, 0x24]);
    let en_ret = c.posicion();
    c.emitir(&[0xC3]);
    debug_assert_eq!(c.posicion(), pisado);
    c.salir(7);
    ProgramaRetorno { codigo: c, tras_llamada, en_ret }
}

fn hijo_pisa_retorno(ctx: &Ctx) -> R {
    let r = recurso(ctx)?;
    let i = leer_info(&r)?;
    let programa = programa_retorno();
    let hijo = Hijo::crear(ctx.grupo()?, "pila-sombra", 0, &programa.codigo)?;
    let canal = hijo.proceso.canal_excepciones(false).en("ProcesoCanalExcepciones")?;
    hijo.iniciar()?;
    if i.banderas & info_seguridad::PILA_SOMBRA_USUARIO == 0 {
        let codigo = hijo.esperar_fin(2000)?;
        exigir(codigo == 7, || format!("sin pila sombra el hijo debía salir con 7 y salió con {}", codigo))?;
        return Err(Falla::con_error(
            "la pila sombra de usuario no está encendida: el retorno pisado se ejecutó (el hijo salió con 7)",
            Error::NoSoportado,
        ));
    }
    let evento = canal.esperar_excepcion(plazo_ms(3000)).en("CanalLeer(excepción)")?;
    let m = evento.mensaje;
    exigir(m.vector == 21, || format!("la excepción es el vector {} y debía ser 21 (#CP)", m.vector))?;
    exigir(m.codigo_error & 0x7FFF == 1, || format!("código de #CP {:#x}, se esperaba 1 (NEAR-RET)", m.codigo_error))?;
    exigir(m.registros.rip == BASE_CODIGO + programa.en_ret, || {
        format!("#CP en {:#x}, se esperaba en el ret ({:#x})", m.registros.rip, BASE_CODIGO + programa.en_ret)
    })?;
    // El evento de seguridad del hijo.
    let id_proceso = hijo.proceso.id().en("propiedad ID")?;
    let eventos = eventos_desde(&r, i.proximo_evento)?;
    let ev = eventos
        .iter()
        .find(|e| e.tipo == evento_seguridad::PILA_SOMBRA && e.proceso == id_proceso)
        .ok_or_else(|| Falla::texto("no quedó el evento PILA_SOMBRA del hijo en el registro de seguridad"))?;
    // Se continúa en la salida con 0.
    let mut registros = evento.hilo.leer_registros().en("HiloLeerEstado")?;
    registros.rip = BASE_CODIGO + programa.tras_llamada;
    evento.hilo.escribir_registros(&registros).en("HiloEscribirEstado")?;
    evento.excepcion.resolver().en("ObjetoEscribirPropiedad(RESUELTA)")?;
    drop(evento);
    let codigo = hijo.esperar_fin(2000)?;
    exigir(codigo == 0, || format!("el hijo salió con {} y debía salir con 0", codigo))?;
    Ok(dice(
        "un hijo cambia la dirección de retorno en su pila y hace ret",
        format!(
            "#CP (vector 21, código {:#x} NEAR-RET) en el ret, como excepción de usuario; evento {} con SSP {:#x}; el padre lo continuó y salió con 0",
            m.codigo_error, ev.secuencia, ev.datos[2]
        ),
    ))
}

/// Mapea una memoria de volcado de solo lectura y la analiza.
fn con_volcado<T>(memoria: &Memoria, f: impl FnOnce(&Volcado<'_>) -> Result<T, Falla>) -> Result<T, Falla> {
    let tamano = memoria.tamano().en("MemoriaTamano")? as usize;
    exigir(tamano >= volcado::INICIO_DATOS, || format!("el volcado mide {} bytes", tamano))?;
    let mapa = Mapeo::de(memoria, tamano, mapeo::LEER)?;
    // SEGURIDAD: mapeo propio de solo lectura de `tamano` bytes, vivo mientras dura `mapa`.
    let bytes = unsafe { core::slice::from_raw_parts(mapa.direccion() as *const u8, tamano) };
    let v = Volcado::analizar(bytes).map_err(|e| Falla::texto(format!("el volcado no valida: {:?}", e)))?;
    f(&v)
}

fn volcado_prueba(ctx: &Ctx) -> R {
    let r = recurso(ctx)?;
    let memoria = r.seguridad_volcado_prueba().en("SeguridadProbar(VOLCADO)")?;
    con_volcado(&memoria, |v| {
        let c = v.cabecera();
        exigir(c.causa == causa::PRUEBA, || format!("causa {} en un volcado de prueba", c.causa))?;
        let cpus = v.cpus().count();
        let hilos = v.hilos().count();
        let registro = v.buscar(seccion::REGISTRO, 0).map_or(0, |s| s.largo);
        exigir(cpus >= 1, || "el volcado no tiene el estado de la CPU".into())?;
        exigir(hilos >= 1, || "el volcado no tiene la lista de hilos".into())?;
        exigir(registro > 0, || "el volcado no tiene las líneas del registro".into())?;
        Ok(dice(
            "pidió un volcado de prueba y lo leyó con comun::volcado",
            format!(
                "{} bytes, {} secciones, «{}»: {} CPU, {} hilos, {} bytes del registro, sumas de verificación correctas",
                c.tamano,
                c.cantidad_secciones,
                v.causa(),
                cpus,
                hilos,
                registro
            ),
        ))
    })
}

pub fn volcado_previo(inicio: &Inicio, detalle: &mut Vec<String>) -> R {
    let Some(memoria) = inicio.volcado_previo() else {
        return Ok(dice(
            "buscó el volcado del arranque anterior en el mensaje inicial",
            "el arranque anterior no terminó en un fallo del núcleo (no hay volcado)",
        ));
    };
    con_volcado(memoria, |v| {
        let c = v.cabecera();
        detalle.push(format!("causa: {} — {}", causa::nombre(c.causa), v.causa()));
        detalle.push(format!(
            "CPU dueña {} de {}, vector {}, código {:#x}, rip {:#x}, cr2 {:#x}, rsp {:#x}, a los {} ms",
            c.cpu_duena,
            c.cpus,
            c.vector,
            c.codigo_error,
            c.rip,
            c.cr2,
            c.rsp,
            c.instante_ns / 1_000_000
        ));
        for cpu in v.cpus() {
            detalle.push(format!(
                "  CPU {}: rip {:#x} rsp {:#x} rbp {:#x}{}",
                cpu.indice,
                cpu.registros[volcado::reg::RIP],
                cpu.registros[volcado::reg::RSP],
                cpu.registros[volcado::reg::RBP],
                if cpu.valida == 0 { " (sin instantánea)" } else { "" }
            ));
        }
        let hilos: Vec<String> = v.hilos().map(|h| format!("{}:{}", h.id, h.nombre())).collect();
        detalle.push(format!("{} hilos: {}", hilos.len(), hilos.join(", ")));
        if let Some(s) = v.buscar(seccion::REGISTRO, 0) {
            let texto = core::str::from_utf8(v.datos(&s)).unwrap_or("");
            let lineas: Vec<&str> = texto.lines().collect();
            detalle.push(String::from("últimas líneas del registro:"));
            for linea in lineas.iter().skip(lineas.len().saturating_sub(8)) {
                detalle.push(format!("  {}", linea));
            }
        }
        let eventos = v.buscar(seccion::EVENTOS, 0).map_or(0, |s| s.largo / 64);
        Ok(dice(
            "leyó el volcado que el núcleo guardó al fallar en el arranque anterior",
            format!(
                "{} bytes, {} secciones, causa {}, {} eventos de seguridad",
                c.tamano,
                c.cantidad_secciones,
                causa::nombre(c.causa),
                eventos
            ),
        ))
    })
}

/// Si la opción de arranque `probar_fallo` lo permite, detiene el núcleo a
/// propósito (canario roto o dirección de retorno pisada) para ver la
/// pantalla de fallos y el volcado en el arranque siguiente. No vuelve si
/// el núcleo se detiene.
pub fn fallo_a_proposito(ctx: &Ctx) {
    let Ok(r) = recurso(ctx) else { return };
    let Ok(i) = leer_info(&r) else { return };
    let prueba = if i.banderas & info_seguridad::PROBAR_FALLO_CANARIO != 0 {
        (prueba_seguridad::FALLO_CANARIO, "canario roto")
    } else if i.banderas & info_seguridad::PROBAR_FALLO_PILA_SOMBRA != 0 {
        (prueba_seguridad::FALLO_PILA_SOMBRA, "dirección de retorno del núcleo pisada")
    } else {
        return;
    };
    nv::println!();
    nv::println!(
        "opción probar_fallo: en 10 s el núcleo se detiene a propósito por {}; el arranque siguiente muestra el volcado",
        prueba.1
    );
    let _ = nv::llamada::dormir(plazo_ms(10_000));
    match r.seguridad_probar(prueba.0, 0) {
        Ok(v) => nv::println!("la prueba de fallo volvió con {} (el núcleo no se detuvo)", v),
        Err(e) => nv::println!("la prueba de fallo devolvió {:?}", e),
    }
}
