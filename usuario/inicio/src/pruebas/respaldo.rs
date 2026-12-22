//! Memoria de respaldo e intercambio: el servicio `respaldo` con la memoria
//! comprimida, un aparato en memoria y la zona propia de la partición
//! NUVAROK-PRUEBAS de la USB de arranque (`zona_usb`). Lo que se expulsa es la
//! memoria de `inicio`: un bloque con contenido conocido que tiene que volver
//! igual. Al terminar no queda ningún almacén ni el servicio.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca::{self as nv, Inicio};
use comun::bloques::AparatoBloques;
use nv::interfaz::{TipoRecurso, mapeo, papel, senales};
use nv::lanzar::{Archivo, Entrega, Lanzado, lanzar};
use nv::tiempo::{Duracion, Instante};
use nv::{Canal, Error, Memoria, Proceso};
use respaldo::{
    Cliente, FalloRespaldo, NOMBRE_ARCHIVO, NOMBRE_CANAL, Politica, RECURSO_MEDICIONES, RECURSO_RESPALDO, Rango, accion,
    opciones,
};

use super::administrador::Prueba as Administrador;
use super::manejadores::Manejadores;
use super::usb::Prueba as Usb;
use crate::apoyo::{Mapeo, esperar_senal};
use crate::ctx::Ctx;
use crate::hijos::Hijo;
use crate::informe::{Con, Falla, Informe, R, dice, exigir};
use crate::programas;
use crate::zona_usb::{Uso, ZonaUsb};

const PAGINA: usize = 4096;
/// Páginas del bloque con contenido conocido (4 MiB).
const PAGINAS: usize = 1024;
const TEXTO: &[u8] = b"NUVAROK-RESPALDO-CLARO ";
/// Primera palabra de la página que se daña a propósito.
const MARCA: u64 = 0x4D41_5243_4146_414C;

fn en<T>(r: Result<T, FalloRespaldo>, que: &str) -> Result<T, Falla> {
    r.map_err(|e| Falla::con_error(format!("{}: {}", que, e.texto), e.error))
}

struct Servicio {
    lanzado: Lanzado,
    cliente: Cliente,
}

fn lanzar_servicio(ctx: &Ctx, inicio: &Inicio) -> Result<Servicio, Falla> {
    let programa = inicio
        .programas_con_indice()
        .iter()
        .find(|p| p.nombre == NOMBRE_ARCHIVO)
        .ok_or_else(|| Falla::con_error(format!("el paquete de arranque no trae «{}»", NOMBRE_ARCHIVO), Error::NoEncontrado))?;
    let largo = programa.memoria.tamano().en("MemoriaTamano")?;
    let (nuestro, suyo) = Canal::crear().en("CanalCrear")?;
    let mut entregas = vec![Entrega { manija: suyo.en_manija(), papel: papel::CANAL, indice: 0, nombre: String::from(NOMBRE_CANAL) }];
    for (tipo, nombre) in [
        (TipoRecurso::RespaldoMemoria, RECURSO_RESPALDO),
        (TipoRecurso::Mediciones, RECURSO_MEDICIONES),
        (TipoRecurso::Energia, nv::energia::NOMBRE_ENTREGA),
    ] {
        let r = ctx.raiz()?.derivar(tipo).en("RecursoDerivar")?;
        entregas.push(Entrega { manija: r.en_manija(), papel: papel::RECURSO, indice: tipo as u32, nombre: String::from(nombre) });
    }
    let archivo = Archivo { nombre: NOMBRE_ARCHIVO, memoria: &programa.memoria, desplazamiento: 0, largo };
    let lanzado = lanzar(ctx.grupo()?, "respaldo", &archivo, &[], entregas)
        .map_err(|f| Falla::con_error(format!("lanzar: {}: {}", f.paso, f.detalle), f.error))?;
    Ok(Servicio { lanzado, cliente: Cliente::nuevo(nuestro) })
}

/// El contenido de la página `i`: un solo valor, texto repetido o ruido.
fn llenar(i: usize, p: &mut [u8]) {
    match i % 4 {
        0 => {
            for c in p.chunks_exact_mut(8) {
                c.copy_from_slice(&(i as u64 + 5).to_le_bytes());
            }
        }
        1 | 2 => {
            for (k, b) in p.iter_mut().enumerate() {
                *b = TEXTO[(k + i) % TEXTO.len()];
            }
            p[100..108].copy_from_slice(&(i as u64).to_le_bytes());
        }
        _ => {
            let mut x = (i as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
            for c in p.chunks_exact_mut(8) {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                c.copy_from_slice(&x.to_le_bytes());
            }
        }
    }
}

struct Bloque {
    // El mapeo se suelta antes que la memoria.
    mapeo: Mapeo,
    memoria: Memoria,
}

impl Bloque {
    fn nuevo(paginas: usize) -> Result<Bloque, Falla> {
        let memoria = Memoria::crear((paginas * PAGINA) as u64).en("MemoriaCrear")?;
        let mapeo = Mapeo::de(&memoria, paginas * PAGINA, mapeo::LEER | mapeo::ESCRIBIR)?;
        Ok(Bloque { mapeo, memoria })
    }

    fn bytes(&mut self) -> &mut [u8] {
        // SEGURIDAD: el mapeo es de este bloque, mide `largo` bytes, es de
        // lectura y escritura y `&mut self` impide otra referencia a la vez.
        unsafe { core::slice::from_raw_parts_mut(self.mapeo.direccion() as *mut u8, self.mapeo.largo()) }
    }

    fn conocido() -> Result<Bloque, Falla> {
        let mut b = Bloque::nuevo(PAGINAS)?;
        for (i, p) in b.bytes().chunks_exact_mut(PAGINA).enumerate() {
            llenar(i, p);
        }
        Ok(b)
    }

    /// Comprueba las páginas de `desde` a `hasta` contra lo que se escribió.
    fn comprobar(&mut self, desde: usize, hasta: usize, por_memoria: bool) -> R0 {
        let mut esperada = [0u8; PAGINA];
        let mut leida = vec![0u8; PAGINA];
        for i in desde..hasta {
            llenar(i, &mut esperada);
            if por_memoria {
                self.memoria.leer((i * PAGINA) as u64, &mut leida).en("MemoriaLeer de una página expulsada")?;
            } else {
                leida.copy_from_slice(&self.bytes()[i * PAGINA..(i + 1) * PAGINA]);
            }
            exigir(leida[..] == esperada[..], || {
                let k = leida.iter().zip(&esperada).position(|(a, b)| a != b).unwrap_or(0);
                format!("la página {} volvió distinta en el byte {}: {:#04x} y era {:#04x}", i, k, leida[k], esperada[k])
            })?;
        }
        Ok(())
    }
}

type R0 = Result<(), Falla>;

fn residente() -> Result<u64, Falla> {
    Ok(Proceso::actual().en("ProcesoActual")?.info_proceso().en("ProcesoInfo")?.memoria_residente)
}

/// Expulsa memoria de `inicio` hasta que lo residente baja `minimo` bytes.
fn expulsar(s: &Servicio, minimo: u64) -> Result<(u64, u64), Falla> {
    let yo = Proceso::actual().en("ProcesoActual")?;
    let antes = residente()?;
    let inicio = Instante::ahora();
    loop {
        let pedidas = en(s.cliente.expulsar_proceso(&yo, 1 << 20), "EXPULSAR")?;
        nv::llamada::dormir(Instante::ahora().mas(Duracion::desde_ms(100)).plazo()).en("Dormir")?;
        let ahora = residente()?;
        if antes.saturating_sub(ahora) >= minimo {
            return Ok((antes, ahora));
        }
        exigir(inicio.transcurrido().como_ns() < 8_000_000_000, || {
            let almacenes = s.cliente.almacenes().map(|a| format!("{:?}", a)).unwrap_or_default();
            format!(
                "lo residente pasó de {} a {} bytes y debía bajar {} (última expulsión: {} páginas pedidas); almacenes: {}; decisiones: {}",
                antes,
                ahora,
                minimo,
                pedidas,
                almacenes,
                s.cliente.decisiones().unwrap_or_default()
            )
        })?;
    }
}

/// Las cuentas de los almacenes en un renglón.
fn cuentas(s: &Servicio) -> Result<(String, u64, u64), Falla> {
    let v = en(s.cliente.almacenes(), "ALMACENES")?;
    let mut texto = String::new();
    let (mut guardadas, mut cargadas) = (0, 0);
    for a in &v {
        guardadas += a.guardadas;
        cargadas += a.cargadas;
        texto.push_str(&format!(
            "almacén {}: {} guardadas, {} cargadas, {} KiB ocupados, {} iguales, {} comprimidas, {} descargadas; ",
            a.id,
            a.guardadas,
            a.cargadas,
            a.bytes / 1024,
            a.iguales,
            a.comprimidas,
            a.descargadas
        ));
        exigir(a.fallos_cargar == 0, || format!("el almacén {} tuvo {} cargas fallidas", a.id, a.fallos_cargar))?;
    }
    Ok((texto, guardadas, cargadas))
}

/// Corre la prueba y después quita todos los almacenes, salga como salga.
fn y_quitar(s: &Servicio, prueba: impl FnOnce() -> R) -> R {
    let r = prueba();
    let mut limpieza: R0 = Ok(());
    match s.cliente.almacenes() {
        Ok(mut v) => {
            // Primero los aparatos: lo que la comprimida tiene en ellos vuelve a ella.
            v.sort_by_key(|a| a.tipo != respaldo_tipo_aparato());
            for a in v {
                match en(s.cliente.quitar(a.id), "QUITAR") {
                    Ok(0) => {}
                    Ok(n) => limpieza = Err(Falla::texto(format!("al quitar el almacén {} se perdieron {} páginas", a.id, n))),
                    Err(e) => limpieza = Err(e),
                }
            }
        }
        Err(e) => limpieza = Err(Falla::con_error(format!("ALMACENES: {}", e.texto), e.error)),
    }
    let texto = r?;
    limpieza?;
    Ok(texto)
}

const fn respaldo_tipo_aparato() -> u32 {
    respaldo::tipo_almacen::APARATO
}

/// Expulsa, comprueba que todo vuelve (por `MemoriaLeer` una mitad y tocándolo
/// la otra) y dice lo medido.
fn ida_y_vuelta(s: &Servicio, minimo_paginas: usize) -> R {
    let mut bloque = Bloque::conocido()?;
    let (antes, despues) = expulsar(s, (minimo_paginas * PAGINA) as u64)?;
    let reloj = Instante::ahora();
    bloque.comprobar(0, PAGINAS / 2, true)?;
    bloque.comprobar(PAGINAS / 2, PAGINAS, false)?;
    let vuelta = reloj.transcurrido();
    let (texto, guardadas, cargadas) = cuentas(s)?;
    exigir(guardadas > 0 && cargadas > 0, || format!("el servicio no guardó o no devolvió nada: {}", texto))?;
    Ok(dice(
        format!("expulsó memoria propia y las {} páginas conocidas volvieron iguales", PAGINAS),
        format!("residente {} → {} KiB, vuelta en {}; {}", antes / 1024, despues / 1024, vuelta, texto),
    ))
}

fn excluir(
    s: &Servicio,
    administrador: Option<&Administrador>,
    manejadores: &Manejadores,
) -> R {
    let mut quienes = Vec::new();
    for nombre in [usb::NOMBRE_CANAL, disco::NOMBRE_CANAL] {
        if let Some(l) = manejadores.lanzado_de(nombre) {
            en(s.cliente.excluir(&l.proceso, true), "EXCLUIR")?;
            quienes.push(nombre);
        }
    }
    if let Some(a) = administrador {
        en(s.cliente.excluir(a.proceso(), true), "EXCLUIR del administrador")?;
        quienes.push("administrador");
    }
    Ok(dice("excluyó del respaldo los procesos del camino al disco", quienes.join(", ")))
}

fn politica(s: &Servicio) -> R {
    let inicial = en(s.cliente.politica(), "POLITICA")?;
    exigir(inicial == Politica::default(), || format!("la política inicial no es la de por omisión: {:?}", inicial))?;
    let mala = Politica { preferencia_anonimas: 500, ..inicial };
    let r = s.cliente.fijar_politica(&mala);
    exigir(r.as_ref().is_err_and(|e| e.error == Error::ArgumentoInvalido), || {
        format!("una preferencia de 500 debía rechazarse y dio {:?}", r)
    })?;
    let otra = Politica { lectura_adelantada: 3, limite_comprimida_milesimas: 100, ..inicial };
    en(s.cliente.fijar_politica(&otra), "FIJAR_POLITICA")?;
    let leida = en(s.cliente.politica(), "POLITICA")?;
    en(s.cliente.fijar_politica(&inicial), "FIJAR_POLITICA de vuelta")?;
    exigir(leida == otra, || format!("se fijó {:?} y se leyó {:?}", otra, leida))?;
    let energia = en(s.cliente.energia(), "ENERGIA")?;
    exigir(energia.suscrito == 1, || "el servicio no oye la energía".into())?;
    Ok(dice("leyó, rechazó una inválida, fijó y volvió a la de por omisión", format!("{:?}", inicial)))
}

fn fallo_provocado(s: &Servicio) -> R {
    let id = en(s.cliente.agregar_memoria(32, 10), "AGREGAR_MEMORIA")?;
    en(s.cliente.provocar_fallo(id, MARCA), "PROVOCAR_FALLO")?;
    let mut bloque = Bloque::nuevo(8)?;
    for (i, p) in bloque.bytes().chunks_exact_mut(PAGINA).enumerate() {
        llenar(4 * i + 3, p);
    }
    // Solo se lee por `MemoriaLeer`: tocarla daría la excepción a `inicio`.
    bloque.bytes()[..8].copy_from_slice(&MARCA.to_le_bytes());
    let yo = Proceso::actual().en("ProcesoActual")?;
    let reloj = Instante::ahora();
    let mut leida = vec![0u8; PAGINA];
    let error = loop {
        en(s.cliente.expulsar_proceso(&yo, 1 << 20), "EXPULSAR")?;
        nv::llamada::dormir(Instante::ahora().mas(Duracion::desde_ms(100)).plazo()).en("Dormir")?;
        if let Err(e) = bloque.memoria.leer(0, &mut leida) {
            break e;
        }
        exigir(reloj.transcurrido().como_ns() < 8_000_000_000, || {
            "la página marcada nunca dio error: o no se expulsó o volvió como si nada".into()
        })?;
    };
    let decisiones = en(s.cliente.decisiones(), "DECISIONES")?;
    let renglon = decisiones.lines().rev().find(|l| l.contains("volvió distinta")).unwrap_or("");
    exigir(!renglon.is_empty(), || format!("el servicio no registró la página dañada: {}", decisiones))?;
    Ok(dice(
        "una página dañada en el almacén llega como error y no como datos",
        format!("{} ({:?}); el servicio dijo: {}", error.nombre(), error, renglon),
    ))
}

fn critica(ctx: &Ctx, s: &Servicio) -> R {
    let grupo = ctx.grupo()?;
    let mut a = Hijo::crear(grupo, "respaldo-excluido", 0, &programas::bucle())?;
    let mut b = Hijo::crear(grupo, "respaldo-victima", 0, &programas::bucle())?;
    a.iniciar()?;
    b.iniciar()?;
    let na = en(s.cliente.vigilar(&a.proceso, "excluido", true), "VIGILAR")?;
    let nb = en(s.cliente.vigilar(&b.proceso, "victima", false), "VIGILAR")?;
    let normal = en(s.cliente.politica(), "POLITICA")?;
    // Con el umbral en 1000 milésimas toda la memoria cuenta como crítica.
    let urgente = Politica { critico_milesimas: 1000, accion_critica: accion::TERMINAR_MAYOR, gracia_ms: 200, ..normal };
    en(s.cliente.fijar_politica(&urgente), "FIJAR_POLITICA")?;
    let terminado = esperar_senal(&b.proceso, senales::TERMINADO, 5000);
    let restaurada = s.cliente.fijar_politica(&normal);
    let _ = s.cliente.dejar_de_vigilar(na);
    let _ = s.cliente.dejar_de_vigilar(nb);
    en(restaurada, "FIJAR_POLITICA de vuelta")?;
    terminado.en("esperar que el servicio termine a la víctima")?;
    let vivo = a.proceso.info_proceso().en("ProcesoInfo")?.terminado == 0;
    exigir(vivo, || "terminó al excluido".into())?;
    let decisiones = en(s.cliente.decisiones(), "DECISIONES")?;
    let renglon = decisiones.lines().rev().find(|l| l.contains("se termina")).unwrap_or("");
    Ok(dice("avisó, terminó al que no estaba excluido y dejó vivo al excluido", renglon))
}

/// Las pruebas con la zona de la USB.
fn con_usb(informe: &mut Informe, s: &Servicio, usb: &Usb, zona: &ZonaUsb) {
    let (desde, cantidad) = zona.rango(Uso::Respaldo);
    let rango = Rango { desde, cantidad };
    let agregar = |opciones: u32| -> Result<Result<u32, FalloRespaldo>, Falla> {
        let conexion = usb.cliente().conectar_canal().en("usb: CONECTAR")?;
        Ok(s.cliente.agregar_usb(&conexion, zona.id, zona.tamano_bloque, rango, 5, opciones))
    };
    informe.probar("No pisa un volumen ajeno sin orden (firma de ext4 puesta en la zona)", || {
        y_quitar(s, || {
            let mut ap = zona.abrir(usb, Uso::Respaldo);
            let tam = ap.tamano_bloque();
            let mut inicio = vec![0u8; 8192];
            inicio[1080..1082].copy_from_slice(&[0x53, 0xEF]);
            ap.escribir(0, &inicio[..(8192 / tam) * tam]).map_err(|e| Falla::texto(format!("escribir la firma: {:?}", e)))?;
            let r = agregar(opciones::PREPARAR)?;
            let negado = match r {
                Err(e) if e.error == Error::YaExiste => e.texto,
                otro => return Err(Falla::texto(format!("debía negarse y dio {:?}", otro))),
            };
            en(agregar(opciones::PREPARAR | opciones::FORZAR)?, "AGREGAR_USB con FORZAR")?;
            Ok(dice("se negó sin la orden y con ella preparó la zona", negado))
        })
    });
    informe.probar("Solo USB: expulsar y volver, cifrado en el aparato, quitar", || {
        y_quitar(s, || {
            en(agregar(opciones::PREPARAR)?, "AGREGAR_USB")?;
            let texto = ida_y_vuelta(s, PAGINAS / 2)?;
            let mut ap = zona.abrir(usb, Uso::Respaldo);
            let tam = ap.tamano_bloque();
            let mut mib = vec![0u8; 1 << 20];
            for m in 0..4u64 {
                ap.leer(m * (mib.len() / tam) as u64, &mut mib).map_err(|e| Falla::texto(format!("leer la zona: {:?}", e)))?;
                exigir(!mib.windows(TEXTO.len()).any(|w| w == TEXTO), || format!("el texto en claro está en el MiB {} de la zona", m))?;
            }
            Ok(dice(texto, "en los primeros 4 MiB de la zona no aparece el texto en claro"))
        })
    });
    informe.probar("Comprimida y USB: lo frío pasa al aparato, vuelve igual y al quitarlo regresa a memoria", || {
        y_quitar(s, || {
            let comprimida = en(s.cliente.agregar_comprimida(64 << 20, 10), "AGREGAR_COMPRIMIDA")?;
            let aparato = en(agregar(opciones::PREPARAR)?, "AGREGAR_USB")?;
            let mut bloque = Bloque::conocido()?;
            expulsar(s, (PAGINAS / 2 * PAGINA) as u64)?;
            let descargadas = en(s.cliente.descargar(comprimida, 2048), "DESCARGAR")?;
            exigir(descargadas > 0, || "no pasó ninguna página al aparato".into())?;
            bloque.comprobar(0, PAGINAS / 2, true)?;
            let perdidas = en(s.cliente.quitar(aparato), "QUITAR del aparato")?;
            exigir(perdidas == 0, || format!("se perdieron {} páginas al quitar el aparato", perdidas))?;
            bloque.comprobar(PAGINAS / 2, PAGINAS, false)?;
            let (texto, _, _) = cuentas(s)?;
            Ok(dice(format!("{} páginas pasaron a la USB y todo volvió igual", descargadas), texto))
        })
    });
}

pub fn ejecutar(
    informe: &mut Informe,
    ctx: &Ctx,
    inicio: &Inicio,
    administrador: Option<&Administrador>,
    manejadores: &Manejadores,
    usb: Option<&Usb>,
    zona: Option<&ZonaUsb>,
) {
    informe.seccion("memoria de respaldo e intercambio (servicio respaldo)");
    let mut servicio = None;
    informe.probar("Lanzar respaldo (recursos de respaldo, mediciones y energía)", || {
        servicio = Some(lanzar_servicio(ctx, inicio)?);
        Ok(String::from("cargó respaldo.elf con su canal y sus recursos"))
    });
    let Some(s) = servicio else { return };
    informe.probar("Excluir el camino al disco", || excluir(&s, administrador, manejadores));
    informe.probar("Política y energía", || politica(&s));
    informe.probar("Memoria comprimida sola: expulsar, volver y quitar", || {
        y_quitar(&s, || {
            en(s.cliente.agregar_comprimida(64 << 20, 10), "AGREGAR_COMPRIMIDA")?;
            // El cuarto de ruido no comprime y se queda en memoria.
            ida_y_vuelta(&s, PAGINAS / 2)
        })
    });
    informe.probar("Aparato en memoria: también lo que no comprime, cifrado, ida y vuelta", || {
        y_quitar(&s, || {
            en(s.cliente.agregar_memoria(64, 10), "AGREGAR_MEMORIA")?;
            ida_y_vuelta(&s, PAGINAS * 3 / 4)
        })
    });
    informe.probar("Quitar un almacén con páginas fuera las trae de vuelta", || {
        y_quitar(&s, || {
            let id = en(s.cliente.agregar_memoria(64, 10), "AGREGAR_MEMORIA")?;
            let mut bloque = Bloque::conocido()?;
            expulsar(&s, (PAGINAS / 2 * PAGINA) as u64)?;
            let perdidas = en(s.cliente.quitar(id), "QUITAR")?;
            exigir(perdidas == 0, || format!("se perdieron {} páginas", perdidas))?;
            let quedan = en(s.cliente.almacenes(), "ALMACENES")?;
            exigir(quedan.is_empty(), || format!("quedan almacenes: {:?}", quedan))?;
            bloque.comprobar(0, PAGINAS, false)?;
            Ok(String::from("quitado con las páginas fuera; el contenido sigue igual"))
        })
    });
    informe.probar("Fallo de lectura provocado en un almacén de la memoria", || y_quitar(&s, || fallo_provocado(&s)));
    informe.probar("Memoria crítica: avisar y terminar al que más ocupa sin tocar al excluido", || critica(ctx, &s));
    match (usb, zona) {
        (Some(usb), Some(zona)) => con_usb(informe, &s, usb, zona),
        _ => informe.probar("Almacén en la USB", || {
            Err(Falla::con_error("no hay zona de pruebas en la USB de arranque", Error::NoSoportado))
        }),
    }
    informe.probar("Sin ningún almacén al terminar, y fin del servicio", || {
        let quedan = en(s.cliente.almacenes(), "ALMACENES")?;
        exigir(quedan.is_empty(), || format!("quedan almacenes: {:?}", quedan))?;
        s.lanzado.proceso.terminar(0).en("ProcesoTerminar")?;
        esperar_senal(&s.lanzado.proceso, senales::TERMINADO, 5000).en("esperar el fin del servicio")?;
        Ok(String::from("no queda ningún respaldo activo"))
    });
}
