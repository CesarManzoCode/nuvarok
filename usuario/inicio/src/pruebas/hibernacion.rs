//! Ahorro de energía de los enlaces PCIe (ASPM) e hibernación, sin hibernar.
//!
//! Lo que se ejercita es lo seguro:
//! - ASPM: se leen las capacidades de cada enlace, se aplica la política
//!   «rendimiento» (todo apagado) y la de «ahorro», y cada vez se devuelve lo
//!   que había dejado el firmware, comprobando que queda igual que al
//!   empezar.
//! - Hibernación: se prueban los rechazos (sin partición, partición chica,
//!   modo inválido, leer y terminar sin imagen), se prepara una instantánea
//!   con un hijo en bucle que debe quedar congelado, se lee y comprueba su
//!   encabezado, su índice y la primera página de datos, y se cancela: el
//!   hijo debe volver a correr. Nunca se pide `ENTRAR` ni `APAGAR`, y nada
//!   se escribe en ningún disco: la imagen solo se lee a la memoria de esta
//!   prueba y se descarta.
//! - Cancelación automática: el núcleo cancela la imagen y descongela todo
//!   si quien la preparó cierra su recurso, o si su proceso termina, sin
//!   `HibernacionTerminar`. Si no lo hace, la prueba la cancela ella misma y
//!   lo da por falla.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca as nv;
use comun::hibernacion::{self as formato, Encabezado, EntradaIndice, FIRMA_VALIDA, PAGINA_USIZE};
use nv::interfaz::{
    EnlaceAspm, PeticionHibernacion, TipoRecurso, estado_aspm, estado_hibernacion, estado_hilo, modo_hibernacion, motivo_aspm,
    politica_aspm, senales,
};
use nv::interfaz::{InfoHibernacion, derechos, mapeo};
use nv::{Error, Memoria, Proceso, Recurso};

use crate::apoyo::{esperar_senal, mib, plazo_ms};
use crate::ctx::Ctx;
use crate::hijos::{BASE_COMPARTIDA, Hijo};
use crate::programas::hibernacion_hijo;
use crate::informe::{Con, Falla, Informe, R, dice, exigir};
use crate::programas;

/// Enlaces que se leen como mucho.
const MAX_ENLACES: usize = 64;
/// Capacidad «enorme» de partición para la prueba (nada se escribe en ella).
const CAPACIDAD_PRUEBA: u64 = 1 << 50;

pub fn ejecutar(informe: &mut Informe, ctx: &Ctx) {
    informe.seccion("energía: enlaces PCIe (ASPM) e hibernación (sin hibernar)");
    informe.probar_con("EnergiaAspm (consultar)", |detalle| consultar(ctx, detalle));
    informe.probar_con("EnergiaAspm (aplicar y devolver lo del firmware)", |detalle| {
        aplicar_y_devolver(ctx, detalle)
    });
    informe.probar("EnergiaAspm (rechazos)", || aspm_rechazos(ctx));
    informe.probar("Hibernacion* (rechazos)", || hibernacion_rechazos(ctx));
    informe.probar_con("HibernacionPreparar, Leer y Terminar(CANCELAR)", |detalle| {
        instantanea(ctx, detalle)
    });
    informe.probar("Cancelación automática: el dueño cierra su recurso sin terminarla", || {
        cancelacion_por_recurso(ctx)
    });
    informe.probar("Cancelación automática: el proceso que la preparó termina sin terminarla", || {
        cancelacion_por_proceso(ctx)
    });
}

fn energia(ctx: &Ctx) -> Result<Recurso, Falla> {
    ctx.raiz()?.derivar(TipoRecurso::Energia).en("RecursoDerivar(Energia)")
}

fn hibernacion(ctx: &Ctx) -> Result<Recurso, Falla> {
    ctx.raiz()?.derivar(TipoRecurso::Hibernacion).en("RecursoDerivar(Hibernacion)")
}

fn pci(d: u32) -> String {
    format!("{:04x}:{:02x}:{:02x}.{}", d >> 16, (d >> 8) & 0xff, (d >> 3) & 0x1f, d & 7)
}

fn estados(e: u32) -> String {
    let nombres = [
        (estado_aspm::L0S, "L0s"),
        (estado_aspm::L1, "L1"),
        (estado_aspm::L1_1, "L1.1"),
        (estado_aspm::L1_2, "L1.2"),
    ];
    let partes: Vec<&str> = nombres.iter().filter(|(b, _)| e & b != 0).map(|(_, n)| *n).collect();
    if partes.is_empty() { String::from("ninguno") } else { partes.join("+") }
}

fn motivos(m: u32) -> String {
    let nombres = [
        (motivo_aspm::LATENCIA_L0S, "latencia de L0s"),
        (motivo_aspm::LATENCIA_L1, "latencia de L1"),
        (motivo_aspm::SIN_LTR, "sin LTR"),
        (motivo_aspm::ANTERIOR_A_1_1, "PCIe anterior a 1.1"),
        (motivo_aspm::SIN_CAPACIDAD, "sin capacidad"),
    ];
    let partes: Vec<&str> = nombres.iter().filter(|(b, _)| m & b != 0).map(|(_, n)| *n).collect();
    partes.join(", ")
}

fn ns(v: u32) -> String {
    if v == u32::MAX { String::from("sin límite") } else { format!("{} ns", v) }
}

fn describir(e: &EnlaceAspm) -> String {
    let mut texto = format!(
        "{} → {} ({} func.): admiten {}, permitidos {}, firmware {}, activos {}; salida L0s {} / L1 {}, aceptable L0s {} / L1 {}",
        pci(e.puerto),
        pci(e.aparato),
        e.funciones,
        estados(e.admitidos),
        estados(e.permitidos),
        estados(e.firmware),
        estados(e.activos),
        ns(e.salida_l0s_ns),
        ns(e.salida_l1_ns),
        ns(e.aceptable_l0s_ns),
        ns(e.aceptable_l1_ns)
    );
    if e.motivos != 0 {
        texto.push_str(&format!("; no se permite por: {}", motivos(e.motivos)));
    }
    texto
}

/// Aplica `politica` y devuelve los enlaces leídos después.
fn pedir(r: &Recurso, politica: u32) -> Result<Vec<EnlaceAspm>, Falla> {
    let mut enlaces = vec![EnlaceAspm::default(); MAX_ENLACES];
    let n = r.aspm(politica, &mut enlaces).en("EnergiaAspm")?;
    enlaces.truncate(n.min(MAX_ENLACES));
    Ok(enlaces)
}

fn consultar(ctx: &Ctx, detalle: &mut Vec<String>) -> R {
    let r = energia(ctx)?;
    let enlaces = pedir(&r, politica_aspm::CONSULTAR)?;
    for e in &enlaces {
        detalle.push(describir(e));
        exigir(e.permitidos & !e.admitidos == 0, || {
            format!("{}: se permite algo que los dos extremos no admiten", pci(e.puerto))
        })?;
        exigir(e.firmware & !e.admitidos & (estado_aspm::L0S | estado_aspm::L1) == 0, || {
            format!("{}: el firmware encendió algo que no se admite (¿lectura mal hecha?)", pci(e.puerto))
        })?;
    }
    let con_l1 = enlaces.iter().filter(|e| e.activos & estado_aspm::L1 != 0).count();
    Ok(dice(
        "leyó las capacidades de cada enlace PCIe, los dos extremos",
        format!("{} enlaces, {} con L1 encendido ahora", enlaces.len(), con_l1),
    ))
}

fn aplicar_y_devolver(ctx: &Ctx, detalle: &mut Vec<String>) -> R {
    let r = energia(ctx)?;
    let antes = pedir(&r, politica_aspm::CONSULTAR)?;
    let mut fallo = None;
    for (politica, nombre) in [(politica_aspm::RENDIMIENTO, "rendimiento"), (politica_aspm::AHORRO, "ahorro")] {
        let resultado = (|| -> Result<(), Falla> {
            let aplicados = pedir(&r, politica)?;
            for e in &aplicados {
                // El núcleo no toca un enlace sin capacidad o anterior a PCIe 1.1.
                if e.motivos & (motivo_aspm::SIN_CAPACIDAD | motivo_aspm::ANTERIOR_A_1_1) != 0 {
                    continue;
                }
                let esperado = if politica == politica_aspm::RENDIMIENTO {
                    0
                } else {
                    e.permitidos & (estado_aspm::L0S | estado_aspm::L1)
                };
                exigir(e.activos & (estado_aspm::L0S | estado_aspm::L1) == esperado, || {
                    format!(
                        "«{}»: {} quedó con {} y debía quedar con {}",
                        nombre,
                        pci(e.puerto),
                        estados(e.activos),
                        estados(esperado)
                    )
                })?;
            }
            let encendidos = aplicados.iter().filter(|e| e.activos != 0).count();
            detalle.push(format!("«{}»: {} enlaces con algo encendido", nombre, encendidos));
            Ok(())
        })();
        // Siempre se devuelve lo del firmware.
        let devuelto = pedir(&r, politica_aspm::FIRMWARE);
        if let Err(f) = resultado {
            fallo = Some(f);
            break;
        }
        match devuelto {
            Err(f) => {
                fallo = Some(f);
                break;
            }
            Ok(despues) => {
                for (a, d) in antes.iter().zip(despues.iter()) {
                    if a.puerto != d.puerto || a.activos != d.activos {
                        fallo = Some(Falla::texto(format!(
                            "tras «{}» y volver al firmware, {} tiene {} y antes tenía {}",
                            nombre,
                            pci(d.puerto),
                            estados(d.activos),
                            estados(a.activos)
                        )));
                        break;
                    }
                }
            }
        }
        if fallo.is_some() {
            break;
        }
    }
    if let Some(f) = fallo {
        return Err(f);
    }
    Ok(dice(
        "aplicó «rendimiento» y «ahorro» y cada vez devolvió lo del firmware",
        format!("{} enlaces quedaron como al empezar", antes.len()),
    ))
}

fn aspm_rechazos(ctx: &Ctx) -> R {
    let r = energia(ctx)?;
    let mut enlaces = [EnlaceAspm::default(); 1];
    let rechazo = r.aspm(77, &mut enlaces);
    exigir(rechazo == Err(Error::ArgumentoInvalido), || {
        format!("la política 77 debía dar ArgumentoInvalido y dio {:?}", rechazo)
    })?;
    let variables = ctx.raiz()?.derivar(TipoRecurso::VariablesEfi).en("RecursoDerivar(VariablesEfi)")?;
    let ajeno = variables.aspm(politica_aspm::CONSULTAR, &mut enlaces);
    exigir(ajeno == Err(Error::SinDerechos), || {
        format!("con un recurso sin la parte Energia debía negarse y dio {:?}", ajeno)
    })?;
    Ok(dice(
        "pidió una política inexistente y usó un recurso sin la parte Energia",
        format!("{:?} y {:?}", rechazo.err(), ajeno.err()),
    ))
}

fn hibernacion_rechazos(ctx: &Ctx) -> R {
    let r = hibernacion(ctx)?;
    let mut bytes = [0u8; 16];
    let leer = r.hibernacion_leer(0, &mut bytes);
    exigir(leer == Err(Error::EstadoIncorrecto), || {
        format!("leer sin instantánea debía dar EstadoIncorrecto y dio {:?}", leer)
    })?;
    let cancelar = r.hibernacion_terminar(modo_hibernacion::CANCELAR);
    exigir(cancelar == Err(Error::EstadoIncorrecto), || {
        format!("cancelar sin instantánea debía dar EstadoIncorrecto y dio {:?}", cancelar)
    })?;
    let modo = r.hibernacion_terminar(9);
    exigir(modo == Err(Error::ArgumentoInvalido), || format!("el modo 9 debía dar ArgumentoInvalido y dio {:?}", modo))?;
    let sin_particion = r.hibernacion_preparar(&PeticionHibernacion::default());
    exigir(matches!(sin_particion, Err(Error::NoEncontrado)), || {
        format!("sin partición (capacidad 0) debía dar NoEncontrado y dio {:?}", sin_particion)
    })?;
    let chica = r.hibernacion_preparar(&PeticionHibernacion { capacidad: 1 << 20, ..Default::default() });
    exigir(matches!(chica, Err(Error::FueraDeRango) | Err(Error::NoSoportado)), || {
        format!("con una partición de 1 MiB debía dar FueraDeRango y dio {:?}", chica)
    })?;
    let energia = energia(ctx)?;
    let ajeno = energia.hibernacion_terminar(modo_hibernacion::CANCELAR);
    exigir(ajeno == Err(Error::SinDerechos), || {
        format!("con un recurso sin la parte Hibernacion debía negarse y dio {:?}", ajeno)
    })?;
    Ok(dice(
        "leer y cancelar sin imagen, modo inválido, sin partición, partición de 1 MiB y recurso ajeno",
        format!(
            "EstadoIncorrecto, EstadoIncorrecto, ArgumentoInvalido, NoEncontrado, {:?}, {:?}",
            chica.err(),
            ajeno.err()
        ),
    ))
}

fn instantanea(ctx: &Ctx, detalle: &mut Vec<String>) -> R {
    let r = hibernacion(ctx)?;
    // Un hijo en bucle: debe quedar congelado mientras exista la imagen.
    let hijo = Hijo::crear(ctx.grupo()?, "congelable", 0, &programas::bucle())?;
    hijo.iniciar()?;
    esperar_senal(&hijo.hilo, senales::CORRIENDO, 1000).en("ObjetoEsperar(CORRIENDO)")?;

    let info = r
        .hibernacion_preparar(&PeticionHibernacion { capacidad: CAPACIDAD_PRUEBA, ..Default::default() })
        .en("HibernacionPreparar")?;
    // Desde aquí, pase lo que pase, se cancela.
    let resultado = comprobar(&r, &hijo, &info, detalle);
    let cancelado = r.hibernacion_terminar(modo_hibernacion::CANCELAR);
    let texto = resultado?;
    cancelado.en("HibernacionTerminar(CANCELAR)")?;

    // Descongelado: el hijo vuelve a correr y no queda imagen.
    esperar_senal(&hijo.hilo, senales::CORRIENDO, 2000).en("el hijo tras cancelar: ObjetoEsperar(CORRIENDO)")?;
    let mut bytes = [0u8; 16];
    let despues = r.hibernacion_leer(0, &mut bytes);
    exigir(despues == Err(Error::EstadoIncorrecto), || {
        format!("tras cancelar, leer debía dar EstadoIncorrecto y dio {:?}", despues)
    })?;
    hijo.proceso.terminar(0).en("ProcesoTerminar")?;
    Ok(texto)
}

fn comprobar(r: &Recurso, hijo: &Hijo, info: &nv::interfaz::InfoHibernacion, detalle: &mut Vec<String>) -> R {
    exigir(info.estado == estado_hibernacion::TOMADA, || {
        format!("HibernacionPreparar volvió con el estado {} y debía ser TOMADA", info.estado)
    })?;
    detalle.push(format!(
        "{} procesos y {} hilos congelados; CPU detenidas {} µs; imagen de {} ({} páginas de datos, {} de índice)",
        info.procesos_congelados,
        info.hilos_congelados,
        info.detenido_ns / 1000,
        mib(info.bytes_totales),
        info.paginas_datos,
        info.paginas_indice
    ));
    // La suspensión del hilo vale al volver a modo usuario: se espera la señal.
    esperar_senal(&hijo.hilo, senales::SUSPENDIDO, 1000).en("el hijo congelado: ObjetoEsperar(SUSPENDIDO)")?;
    let estado_hijo = hijo.hilo.info_hilo().en("HiloInfo(hijo congelado)")?.estado;
    exigir(estado_hijo == estado_hilo::SUSPENDIDO, || {
        format!("con la instantánea tomada, el hilo del hijo está en el estado {} y no suspendido", estado_hijo)
    })?;

    // Encabezado.
    let mut pagina = vec![0u8; PAGINA_USIZE];
    let leidos = r.hibernacion_leer(0, &mut pagina).en("HibernacionLeer(encabezado)")?;
    exigir(leidos == PAGINA_USIZE, || format!("se leyeron {} bytes del encabezado", leidos))?;
    let e = Encabezado::leer(&pagina).ok_or(Falla::texto("encabezado ilegible"))?;
    exigir(e.firma == FIRMA_VALIDA, || format!("la firma es {:#x}", e.firma))?;
    e.validar(CAPACIDAD_PRUEBA).map_err(|f| Falla::texto(format!("el encabezado no vale: {}", f.descripcion())))?;
    exigir(
        e.identificador == info.identificador
            && e.bytes_totales == info.bytes_totales
            && e.paginas_datos == info.paginas_datos
            && e.paginas_indice == info.paginas_indice,
        || String::from("el encabezado no coincide con lo que devolvió HibernacionPreparar"),
    )?;
    detalle.push(format!(
        "encabezado: versión {}, identificador {:#x}, entrada {:#x}, CR3 {:#x}, APIC {}, banderas {:#x}, CRC32 {:#010x} correcto",
        e.version, e.identificador, e.entrada, e.cr3, e.apic_arranque, e.banderas, e.crc_encabezado
    ));

    // Índice: CRC32 y orden.
    let bytes_indice = e.paginas_indice as usize * PAGINA_USIZE;
    let mut indice = vec![0u8; bytes_indice];
    let mut hecho = 0usize;
    while hecho < bytes_indice {
        let n = r
            .hibernacion_leer(formato::PAGINA + hecho as u64, &mut indice[hecho..])
            .en("HibernacionLeer(índice)")?;
        exigir(n != 0, || String::from("la imagen terminó antes del índice"))?;
        hecho += n;
    }
    exigir(formato::crc32(&indice) == e.crc_indice, || String::from("el CRC32 del índice no cuadra"))?;
    let entradas: Vec<EntradaIndice> = indice
        .chunks_exact(core::mem::size_of::<EntradaIndice>())
        .take(e.paginas_datos as usize)
        .map(|c| EntradaIndice {
            pfn: u64::from_le_bytes(c[0..8].try_into().unwrap_or([0; 8])),
            suma: u64::from_le_bytes(c[8..16].try_into().unwrap_or([0; 8])),
        })
        .collect();
    exigir(entradas.windows(2).all(|w| w[0].pfn < w[1].pfn), || {
        String::from("el índice no está en orden estricto")
    })?;

    // Primera y última página de datos: su suma.
    for k in [0usize, entradas.len().saturating_sub(1)] {
        let Some(entrada) = entradas.get(k) else { break };
        let desde = (1 + e.paginas_indice + k as u64) * formato::PAGINA;
        let n = r.hibernacion_leer(desde, &mut pagina).en("HibernacionLeer(datos)")?;
        exigir(n == PAGINA_USIZE, || format!("la página de datos {} trajo {} bytes", k, n))?;
        exigir(formato::suma_pagina(&pagina) == entrada.suma, || {
            format!("la suma de la página de datos {} (física {:#x}) no cuadra", k, entrada.pfn * formato::PAGINA)
        })?;
    }
    let final_ = r.hibernacion_leer(e.bytes_totales, &mut pagina).en("HibernacionLeer(fin)")?;
    exigir(final_ == 0, || format!("leer en el final trajo {} bytes", final_))?;
    Ok(dice(
        "preparó una instantánea, leyó el encabezado, el índice y dos páginas de datos, y la canceló",
        format!(
            "{} de imagen, todo comprobado; el hijo congelado volvió a correr",
            mib(info.bytes_totales)
        ),
    ))
}

/// Cuánto se espera a que el núcleo cancele solo.
const ESPERA_CANCELACION_MS: u64 = 3000;

/// Espera hasta `ESPERA_CANCELACION_MS` a que no haya imagen (`HibernacionLeer`
/// da `EstadoIncorrecto`). Si sigue habiendo, la cancela con `r` y falla.
fn esperar_cancelacion(r: &Recurso, que: &str) -> Result<u64, Falla> {
    let inicio = nv::tiempo::Instante::ahora();
    let mut b = [0u8; 16];
    loop {
        match r.hibernacion_leer(0, &mut b) {
            Err(Error::EstadoIncorrecto) => return Ok(inicio.transcurrido().como_ms()),
            Ok(_) => {}
            Err(e) => {
                let _ = r.hibernacion_terminar(modo_hibernacion::CANCELAR);
                return Err(Falla::con_error(format!("{}: HibernacionLeer mientras se esperaba la cancelación", que), e));
            }
        }
        if inicio.transcurrido().como_ms() >= ESPERA_CANCELACION_MS {
            let cancelado = r.hibernacion_terminar(modo_hibernacion::CANCELAR);
            return Err(Falla::texto(format!(
                "{}: a los {} ms la imagen seguía tomada y los procesos congelados (la prueba la canceló: {:?})",
                que, ESPERA_CANCELACION_MS, cancelado
            )));
        }
        let _ = nv::llamada::dormir(plazo_ms(10));
    }
}

fn cancelacion_por_recurso(ctx: &Ctx) -> R {
    let dueno = hibernacion(ctx)?;
    let otro = hibernacion(ctx)?;
    let hijo = Hijo::crear(ctx.grupo()?, "congelable", 0, &programas::bucle())?;
    hijo.iniciar()?;
    esperar_senal(&hijo.hilo, senales::CORRIENDO, 1000).en("ObjetoEsperar(CORRIENDO)")?;
    let info = dueno
        .hibernacion_preparar(&PeticionHibernacion { capacidad: CAPACIDAD_PRUEBA, ..Default::default() })
        .en("HibernacionPreparar")?;
    if info.estado != estado_hibernacion::TOMADA {
        let _ = otro.hibernacion_terminar(modo_hibernacion::CANCELAR);
        return Err(Falla::texto(format!("HibernacionPreparar volvió con el estado {} y debía ser TOMADA", info.estado)));
    }
    if let Err(f) = esperar_senal(&hijo.hilo, senales::SUSPENDIDO, 1000).en("el hijo congelado: ObjetoEsperar(SUSPENDIDO)") {
        let _ = otro.hibernacion_terminar(modo_hibernacion::CANCELAR);
        return Err(f);
    }
    // Se cierra la única manija del recurso con que se preparó.
    drop(dueno);
    let ms = esperar_cancelacion(&otro, "tras cerrar el recurso")?;
    esperar_senal(&hijo.hilo, senales::CORRIENDO, 2000).en("el hijo tras la cancelación: ObjetoEsperar(CORRIENDO)")?;
    hijo.proceso.terminar(0).en("ProcesoTerminar")?;
    Ok(dice(
        "preparó una instantánea, cerró el recurso con que la pidió y esperó a que el núcleo la cancelara",
        format!("cancelada en {} ms; el hijo congelado volvió a correr", ms),
    ))
}

fn cancelacion_por_proceso(ctx: &Ctx) -> R {
    let otro = hibernacion(ctx)?;
    let congelable = Hijo::crear(ctx.grupo()?, "congelable", 0, &programas::bucle())?;
    congelable.iniciar()?;
    esperar_senal(&congelable.hilo, senales::CORRIENDO, 1000).en("ObjetoEsperar(CORRIENDO)")?;

    // El hijo que prepara: su recurso y la manija de este proceso (que no
    // debe congelarse) se le dan antes de arrancarlo.
    let preparador = Hijo::crear(ctx.grupo()?, "prepara-y-sale", 0, &programas::preparar_hibernacion(BASE_COMPARTIDA))?;
    let datos = Memoria::crear(4096).en("MemoriaCrear(datos del hijo)")?;
    preparador.mapear(&datos, BASE_COMPARTIDA, 4096, mapeo::LEER | mapeo::ESCRIBIR)?;
    let recurso_hijo = hibernacion(ctx)?;
    let manija_recurso = preparador
        .proceso
        .dar_manija(recurso_hijo.en_manija(), derechos::MISMOS)
        .map_err(|(e, _)| Falla::con_error("ProcesoDarManija(recurso)", e))?;
    let propio = Proceso::actual().en("ProcesoActual")?;
    let manija_propia = preparador
        .proceso
        .dar_manija(propio.en_manija(), derechos::LEER)
        .map_err(|(e, _)| Falla::con_error("ProcesoDarManija(proceso de inicio)", e))?;
    let peticion = PeticionHibernacion {
        capacidad: CAPACIDAD_PRUEBA,
        procesos: BASE_COMPARTIDA + hibernacion_hijo::PROCESOS,
        cantidad_procesos: 1,
        _relleno: 0,
    };
    datos.escribir(hibernacion_hijo::RECURSO, &u64::from(manija_recurso).to_le_bytes()).en("MemoriaEscribir(recurso)")?;
    // SEGURIDAD: `PeticionHibernacion` es `repr(C)` de enteros sin relleno implícito.
    let bytes_peticion = unsafe {
        core::slice::from_raw_parts(
            (&peticion as *const PeticionHibernacion).cast::<u8>(),
            core::mem::size_of::<PeticionHibernacion>(),
        )
    };
    datos.escribir(hibernacion_hijo::PETICION, bytes_peticion).en("MemoriaEscribir(petición)")?;
    datos.escribir(hibernacion_hijo::PROCESOS, &manija_propia.to_le_bytes()).en("MemoriaEscribir(procesos)")?;

    preparador.iniciar()?;
    let codigo = match preparador.esperar_fin(30_000) {
        Ok(c) => c,
        Err(f) => {
            let _ = otro.hibernacion_terminar(modo_hibernacion::CANCELAR);
            return Err(f);
        }
    };
    if codigo != 0 {
        let error = nv::interfaz::resultado(codigo).err();
        let _ = otro.hibernacion_terminar(modo_hibernacion::CANCELAR);
        return Err(Falla::texto(format!(
            "el hijo salió con {} ({:?}): HibernacionPreparar falló en él",
            codigo, error
        )));
    }
    let mut crudo = [0u8; core::mem::size_of::<InfoHibernacion>()];
    datos.leer(hibernacion_hijo::INFO, &mut crudo).en("MemoriaLeer(info)")?;
    // SEGURIDAD: `InfoHibernacion` es `repr(C)` de enteros; cualquier patrón
    // de bytes vale y la lectura no exige alineación.
    let info = unsafe { core::ptr::read_unaligned(crudo.as_ptr().cast::<InfoHibernacion>()) };
    exigir(info.estado == estado_hibernacion::TOMADA, || {
        format!("el hijo recibió el estado {} y debía ser TOMADA", info.estado)
    })?;
    let ms = esperar_cancelacion(&otro, "tras morir el proceso que la preparó")?;
    esperar_senal(&congelable.hilo, senales::CORRIENDO, 2000).en("el hijo congelado tras la cancelación: ObjetoEsperar(CORRIENDO)")?;
    let estado_congelable = congelable.hilo.info_hilo().en("HiloInfo(congelable)")?.estado;
    exigir(estado_congelable != estado_hilo::SUSPENDIDO, || {
        String::from("tras la cancelación, el hijo en bucle sigue suspendido")
    })?;
    congelable.proceso.terminar(0).en("ProcesoTerminar")?;
    Ok(dice(
        "un hijo preparó una instantánea (dejando sin congelar a inicio) y salió sin terminarla",
        format!(
            "{} procesos y {} hilos congelados; el núcleo la canceló {} ms después; el hijo en bucle volvió a correr",
            info.procesos_congelados, info.hilos_congelados, ms
        ),
    ))
}
