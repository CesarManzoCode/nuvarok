//! Política de energía en modo usuario: lanza el servicio `politica-energia`
//! del paquete de arranque con `biblioteca::lanzar` y lo ejercita por su canal
//! (perfiles, claves, inactividad, inhibiciones, avisos, otro cliente).
//!
//! Nunca suspende, apaga ni reinicia: las únicas acciones que pide o provoca
//! son `bloquear` (un aviso) y `ninguna`, y toda acción por inactividad que
//! configura es `bloquear`. Al terminar deja la configuración por omisión
//! (`Config::POR_OMISION`, la de una máquina Linux normal) y el servicio
//! corriendo: desde ahí atiende los botones.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::entrada::ProgramaInicial;
use nv::interfaz::{ArgumentosProceso, TipoRecurso, derechos, papel};
use nv::lanzar::{Archivo, Entrega, lanzar};
use nv::tiempo::{Duracion, Instante};
use nv::{Canal, Error, Memoria, Proceso};

use politica_energia::protocolo::{
    self, Config, NOMBRE_ARCHIVO, NOMBRE_PROCESO, accion, aviso, clave, entrega, inhibe, origen, perfil,
};
use politica_energia::{Cliente, Suscripcion};

use crate::ctx::Ctx;
use crate::informe::{Con, Falla, Informe, R, dice, exigir};

/// Plazo de inactividad corto que usan las pruebas (con acción `bloquear`).
const PLAZO_PRUEBA_MS: u64 = 150;
/// Cuánto se espera un aviso que debe llegar.
const ESPERA_AVISO: Duracion = Duracion::desde_s(3);

/// Lo que comparten las pruebas de esta sección.
struct Estado {
    cliente: Option<Cliente>,
    proceso: Option<Proceso>,
    /// Control de frecuencia del núcleo (0 = ninguno: los perfiles no se pueden aplicar).
    control: u32,
}

/// Lanza el servicio sin probarlo.
pub fn encender(ctx: &Ctx, programas: &[ProgramaInicial]) -> Result<Cliente, Falla> {
    let mut estado = Estado { cliente: None, proceso: None, control: 0 };
    cargar(ctx, programas, &mut estado, &mut Vec::new())?;
    estado.cliente.ok_or_else(|| Falla::texto("no quedó lanzado"))
}

/// Devuelve la conexión de control con el servicio, que sigue corriendo (la
/// sección del servicio `hibernar` le da por ella su conexión con él).
pub fn ejecutar(informe: &mut Informe, ctx: &Ctx, programas: &[ProgramaInicial]) -> Option<Cliente> {
    informe.seccion("política de energía (servicio de modo usuario)");
    let mut estado = Estado { cliente: None, proceso: None, control: 0 };
    informe.probar("Lanzar y ProcesoCargar (rechazos)", || rechazos(ctx));
    informe.probar_con("Lanzar politica-energia", |detalle| cargar(ctx, programas, &mut estado, detalle));
    informe.probar_con("Estado inicial (lo no elegido: como una máquina Linux normal)", |detalle| inicial(ctx, &estado, detalle));
    informe.probar_con("Perfiles", |detalle| perfiles(ctx, &estado, detalle));
    informe.probar_con("Claves (leer, fijar, rechazar, restaurar)", |detalle| claves(ctx, &estado, detalle));
    informe.probar("Inactividad: bloquear al vencer el plazo", || inactividad(&estado));
    informe.probar("Inhibición de la inactividad", || inhibicion(&estado));
    informe.probar("Acción pedida, avisos y acciones inválidas", || acciones(&estado));
    informe.probar("Otro cliente (CONECTAR)", || otro_cliente(&estado));
    informe.probar("Queda corriendo con la configuración por omisión", || final_(&estado));
    estado.cliente
}

fn cliente(estado: &Estado) -> Result<&Cliente, Falla> {
    estado.cliente.as_ref().ok_or_else(|| {
        Falla::con_error("el servicio no se lanzó (ver «Lanzar politica-energia»)", Error::EstadoIncorrecto)
    })
}

/// Bytes del ELF dentro de su memoria (que mide páginas enteras): hasta el
/// fin de la tabla de secciones, que el enlazador deja al final.
fn largo_elf(memoria: &Memoria) -> Result<u64, Falla> {
    let tamano = memoria.tamano().en("MemoriaTamano")?;
    let mut cabecera = [0u8; 64];
    memoria.leer(0, &mut cabecera).en("MemoriaLeer(cabecera ELF)")?;
    let shoff = u64::from_le_bytes([
        cabecera[0x28], cabecera[0x29], cabecera[0x2A], cabecera[0x2B], cabecera[0x2C], cabecera[0x2D],
        cabecera[0x2E], cabecera[0x2F],
    ]);
    let shentsize = u64::from(u16::from_le_bytes([cabecera[0x3A], cabecera[0x3B]]));
    let shnum = u64::from(u16::from_le_bytes([cabecera[0x3C], cabecera[0x3D]]));
    let fin = shoff.saturating_add(shentsize.saturating_mul(shnum));
    Ok(if fin > 0 && fin <= tamano { fin } else { tamano })
}

fn rechazos(ctx: &Ctx) -> R {
    let grupo = ctx.grupo()?;
    let memoria = Memoria::crear(4096).en("MemoriaCrear")?;
    memoria.escribir(0, b"esto no es un ELF").en("MemoriaEscribir")?;
    let archivo = Archivo { nombre: "no-es-elf", memoria: &memoria, desplazamiento: 0, largo: 64 };
    let (a, b) = Canal::crear().en("CanalCrear")?;
    // Al programa va una copia: el rechazo no le cuesta el canal al llamador.
    let copia = b.duplicar(derechos::MISMOS).en("ManijaDuplicar")?;
    let entregas = vec![Entrega { manija: copia, papel: papel::CANAL, indice: 0, nombre: String::from("prueba") }];
    let invalido = lanzar(grupo, "no-es-elf", &archivo, &[], entregas);
    exigir(
        matches!(&invalido, Err(f) if f.error == Error::FormatoInvalido && f.paso == "ProcesoCargar"),
        || format!("un ELF inválido debía rechazarse en ProcesoCargar con FormatoInvalido y dio {:?}", invalido),
    )?;
    a.escribir(b"sigue").en("CanalEscribir tras el rechazo")?;
    b.leer().en("CanalLeer tras el rechazo")?;

    // Las reglas de rango de `ProcesoCargar`, en un proceso vacío.
    let nombre = "rechazos";
    let argumentos = ArgumentosProceso {
        nombre: nombre.as_ptr() as u64,
        largo_nombre: nombre.len() as u64,
        ..Default::default()
    };
    let (proceso, _espacio) = Proceso::crear(grupo, &argumentos).en("ProcesoCrear")?;
    let fuera = proceso.cargar(&memoria, 0, 8192).map(|_| ());
    let desplazado = proceso.cargar(&memoria, 4090, 64).map(|_| ());
    let vacio = proceso.cargar(&memoria, 0, 0).map(|_| ());
    let _ = proceso.terminar(0);
    exigir(fuera == Err(Error::FueraDeRango), || {
        format!("un largo mayor que la memoria debía dar FueraDeRango y dio {:?}", fuera)
    })?;
    exigir(desplazado == Err(Error::FueraDeRango), || {
        format!("un desplazamiento que deja el ELF fuera de la memoria debía dar FueraDeRango y dio {:?}", desplazado)
    })?;
    exigir(vacio == Err(Error::ArgumentoInvalido), || {
        format!("un largo 0 debía dar ArgumentoInvalido y dio {:?}", vacio)
    })?;

    let sin_nombre = lanzar(grupo, "", &archivo, &[], Vec::new());
    exigir(matches!(&sin_nombre, Err(f) if f.error == Error::ArgumentoInvalido), || {
        format!("un nombre vacío debía dar ArgumentoInvalido y dio {:?}", sin_nombre)
    })?;
    Ok(dice(
        "lanzó un ELF inválido (con una copia de un canal), cargó un largo y un desplazamiento fuera de la memoria y un largo 0, y lanzó con nombre vacío",
        "FormatoInvalido en ProcesoCargar (el canal sigue del llamador), FueraDeRango, FueraDeRango, ArgumentoInvalido y ArgumentoInvalido; el núcleo registra el motivo del primero",
    ))
}

fn cargar(ctx: &Ctx, programas: &[ProgramaInicial], estado: &mut Estado, detalle: &mut Vec<String>) -> R {
    let programa = programas
        .iter()
        .find(|p| p.nombre == NOMBRE_ARCHIVO)
        .ok_or_else(|| Falla::con_error(format!("el paquete de arranque no trae «{}»", NOMBRE_ARCHIVO), Error::NoEncontrado))?;
    let largo = largo_elf(&programa.memoria)?;
    let raiz = ctx.raiz()?;
    let energia = raiz.derivar(TipoRecurso::Energia).en("RecursoDerivar(Energia)")?;
    let acpi = raiz.derivar(TipoRecurso::Acpi).en("RecursoDerivar(Acpi)")?;
    estado.control = raiz.info_energia().en("EnergiaInfo")?.control_frecuencia;
    let (propio, del_servicio) = Canal::crear().en("CanalCrear")?;
    // Solo el servicio queda con su extremo y sus recursos: se le dan movidos.
    let entregas = vec![
        Entrega {
            manija: del_servicio.en_manija(),
            papel: papel::CANAL,
            indice: 0,
            nombre: String::from(entrega::CONTROL),
        },
        Entrega {
            manija: energia.en_manija(),
            papel: papel::RECURSO,
            indice: TipoRecurso::Energia as u32,
            nombre: String::from(entrega::ENERGIA),
        },
        Entrega {
            manija: acpi.en_manija(),
            papel: papel::RECURSO,
            indice: TipoRecurso::Acpi as u32,
            nombre: String::from(entrega::ACPI),
        },
    ];
    let archivo = Archivo { nombre: NOMBRE_ARCHIVO, memoria: &programa.memoria, desplazamiento: 0, largo };
    let antes = Instante::ahora();
    let lanzado = lanzar(ctx.grupo()?, NOMBRE_PROCESO, &archivo, &[], entregas)
        .map_err(|f| Falla::con_error(format!("lanzar: {}: {}", f.paso, f.detalle), f.error))?;
    let cargado = antes.transcurrido();
    let proceso = lanzado.proceso;
    let cliente = Cliente::nuevo(propio);
    let primera = cliente.estado().en("orden ESTADO (primera respuesta)")?;
    let responde = antes.transcurrido();
    let info = proceso.info_proceso().en("ProcesoInfo(politica-energia)")?;
    exigir(info.terminado == 0, || {
        format!("el servicio terminó con código {}", info.codigo_salida)
    })?;
    detalle.push(format!(
        "{} de {} bytes ({} KiB de memoria del paquete) en {:#x}; proceso {} con {} hilos",
        NOMBRE_ARCHIVO,
        largo,
        programa.memoria.tamano().unwrap_or(0) >> 10,
        lanzado.cargado.base,
        info.id,
        info.hilos
    ));
    detalle.push(format!(
        "clientes {}, recibe eventos de energía: {}",
        primera.vivo.clientes,
        if primera.vivo.escucha_eventos == 1 { "sí" } else { "no" }
    ));
    estado.cliente = Some(cliente);
    estado.proceso = Some(proceso);
    Ok(dice(
        "lanzó el servicio desde el paquete con su canal de control y los recursos de energía y ACPI, y le pidió su estado",
        format!("lanzado en {}, primera respuesta a los {}", cargado, responde),
    ))
}

fn describir(config: &Config) -> String {
    let preferencia = if config.preferencia >= protocolo::PREFERENCIA_DEL_PERFIL {
        String::from("la del perfil")
    } else {
        format!("{}", config.preferencia)
    };
    format!(
        "perfil {}, preferencia {}, botón de encendido → {}, botón de reposo → {}, tapa → {}, inactividad → {} a los {} ms, suspensión S{}, enlaces PCIe: {}",
        perfil::nombre(config.perfil),
        preferencia,
        accion::nombre(config.accion_boton_encendido),
        accion::nombre(config.accion_boton_reposo),
        accion::nombre(config.accion_tapa),
        accion::nombre(config.accion_inactividad),
        config.plazo_inactividad_ms,
        config.estado_suspension,
        protocolo::aspm::nombre(config.aspm)
    )
}

fn inicial(ctx: &Ctx, estado: &Estado, detalle: &mut Vec<String>) -> R {
    let cliente = cliente(estado)?;
    let leido = cliente.estado().en("orden ESTADO")?;
    detalle.push(describir(&leido.config));
    exigir(leido.config == Config::POR_OMISION, || {
        format!("la configuración inicial no es la por omisión: {}", describir(&leido.config))
    })?;
    exigir(leido.vivo.escucha_eventos == 1, || String::from("el servicio no recibe los eventos de energía"))?;
    if let Some(error) = protocolo::error_de_numero(leido.vivo.politica_error) {
        return Err(Falla::con_error("el núcleo rechazó el perfil inicial del servicio", error));
    }
    let politica = ctx.raiz()?.info_energia().en("EnergiaInfo")?.politica;
    exigir(
        u64::from(politica.modo) == leido.vivo.politica_modo
            && u64::from(politica.preferencia) == leido.vivo.politica_preferencia,
        || {
            format!(
                "el servicio pidió modo {} preferencia {} y el núcleo tiene modo {} preferencia {}",
                leido.vivo.politica_modo, leido.vivo.politica_preferencia, politica.modo, politica.preferencia
            )
        },
    )?;
    Ok(dice(
        "leyó la configuración y comparó la política del núcleo con la que pidió el servicio",
        format!(
            "la por omisión (equilibrado; encendido → apagar, reposo y tapa → suspender, sin acción por inactividad); núcleo en modo {} preferencia {}",
            politica.modo, politica.preferencia
        ),
    ))
}

fn perfiles(ctx: &Ctx, estado: &Estado, detalle: &mut Vec<String>) -> R {
    let cliente = cliente(estado)?;
    let raiz = ctx.raiz()?;
    if estado.control == 0 {
        let resultado = cliente.perfil(perfil::AHORRO);
        exigir(matches!(resultado, Err(Error::NoSoportado)), || {
            format!("sin control de frecuencia el perfil debía dar NoSoportado y dio {:?}", resultado)
        })?;
        return Err(Falla::con_error("el núcleo no tiene control de frecuencia en esta máquina", Error::NoSoportado));
    }
    // Con estados P el valor fijo es un índice: el 0 siempre existe.
    let fijo = if estado.control == 2 { 0 } else { 128 };
    cliente.fijar(clave::FRECUENCIA_FIJA, fijo).en("FIJAR frecuencia fija")?;
    let mut probados = Vec::new();
    let mut fallo = None;
    for p in [perfil::AHORRO, perfil::RENDIMIENTO, perfil::FIJO, perfil::EQUILIBRADO] {
        let resultado = cliente.perfil(p).en("FIJAR perfil").and_then(|()| {
            let politica = raiz.info_energia().en("EnergiaInfo")?.politica;
            let (modo, preferencia) = perfil::politica(p);
            exigir(politica.modo == modo && politica.preferencia == preferencia, || {
                format!(
                    "con el perfil {} el núcleo debía quedar en modo {} preferencia {} y quedó en modo {} preferencia {}",
                    perfil::nombre(p),
                    modo,
                    preferencia,
                    politica.modo,
                    politica.preferencia
                )
            })?;
            if p == perfil::FIJO {
                exigir(u64::from(politica.valor) == fijo, || {
                    format!("el perfil fijo debía pedir {} y el núcleo tiene {}", fijo, politica.valor)
                })?;
            }
            detalle.push(format!(
                "{} → núcleo en modo {} valor {} preferencia {}",
                perfil::nombre(p),
                politica.modo,
                politica.valor,
                politica.preferencia
            ));
            probados.push(perfil::nombre(p));
            Ok(())
        });
        if let Err(f) = resultado {
            fallo = Some(f);
            break;
        }
    }
    // Pase lo que pase, queda en equilibrado y con el valor fijo por omisión.
    let _ = cliente.perfil(perfil::EQUILIBRADO);
    let _ = cliente.fijar(clave::FRECUENCIA_FIJA, Config::POR_OMISION.frecuencia_fija);
    if let Some(f) = fallo {
        return Err(f);
    }
    let rechazo = cliente.perfil(9);
    exigir(matches!(rechazo, Err(Error::FueraDeRango)), || {
        format!("el perfil 9 debía dar FueraDeRango y dio {:?}", rechazo)
    })?;
    let leido = cliente.leer(clave::PERFIL).en("LEER perfil")?;
    exigir(leido == perfil::EQUILIBRADO, || {
        format!("tras el rechazo el perfil debía seguir en equilibrado y es {}", perfil::nombre(leido))
    })?;
    Ok(dice(
        "cambió el perfil por el servicio y leyó la política del núcleo después de cada uno",
        format!("{}; el perfil 9 se rechaza con FueraDeRango sin cambiar nada", probados.join(", ")),
    ))
}

fn claves(ctx: &Ctx, estado: &Estado, detalle: &mut Vec<String>) -> R {
    let cliente = cliente(estado)?;
    let por_omision = Config::POR_OMISION;
    // Valor distinto, válido e inofensivo para cada clave (la acción por
    // inactividad es `bloquear`, que solo avisa, con el plazo por omisión).
    let otros: [(u32, u64); 12] = [
        (clave::PREFERENCIA, 200),
        (clave::FRECUENCIA_FIJA, 100),
        (clave::ACCION_BOTON_ENCENDIDO, accion::BLOQUEAR),
        (clave::ACCION_BOTON_REPOSO, accion::NINGUNA),
        (clave::ACCION_TAPA, accion::BLOQUEAR),
        (clave::ACCION_INACTIVIDAD, accion::BLOQUEAR),
        (clave::PLAZO_INACTIVIDAD_MS, 1234),
        (clave::ESTADO_SUSPENSION, 4),
        (clave::DESPERTAR_SEGUNDOS, 60),
        (clave::TAPA_IGNORA_INHIBICIONES, 0),
        (clave::BOTONES_IGNORAN_INHIBICIONES, 1),
        // Apaga ASPM en todos los enlaces y al restaurar vuelve lo del firmware.
        (clave::ASPM, protocolo::aspm::RENDIMIENTO),
    ];
    let mut fallo = None;
    for (c, otro) in otros {
        let original = por_omision.valor(c).unwrap_or(0);
        let resultado = (|| -> Result<(), Falla> {
            let antes = cliente.leer(c).en("LEER")?;
            exigir(antes == original, || {
                format!("«{}» valía {} y debía valer {} (por omisión)", clave::nombre(c), antes, original)
            })?;
            match cliente.fijar(c, otro) {
                Err(Error::NoSoportado) if c == clave::PREFERENCIA && estado.control == 0 => {}
                otro_resultado => otro_resultado.en("FIJAR")?,
            }
            let leido = cliente.leer(c).en("LEER")?;
            if c == clave::PREFERENCIA && estado.control != 0 {
                let politica = ctx.raiz()?.info_energia().en("EnergiaInfo")?.politica;
                exigir(u64::from(politica.preferencia) == otro, || {
                    format!("la preferencia {} no llegó al núcleo (tiene {})", otro, politica.preferencia)
                })?;
            }
            if c != clave::PREFERENCIA || estado.control != 0 {
                exigir(leido == otro, || {
                    format!("«{}» se fijó en {} y se leyó {}", clave::nombre(c), otro, leido)
                })?;
            }
            Ok(())
        })();
        // Siempre se restaura el valor por omisión.
        let restaurado = cliente.fijar(c, original);
        if let Err(f) = resultado {
            fallo = Some(f);
            break;
        }
        if let Err(e) = restaurado {
            if !(c == clave::PREFERENCIA && estado.control == 0) {
                fallo = Some(Falla::con_error(format!("restaurar «{}»", clave::nombre(c)), e));
                break;
            }
        }
        detalle.push(format!("«{}»: {} → {} → {}", clave::nombre(c), original, otro, original));
    }
    if let Some(f) = fallo {
        return Err(f);
    }
    let rechazos: [(u32, u64, Error); 6] = [
        (99, 1, Error::NoEncontrado),
        (clave::ACCION_TAPA, 7, Error::FueraDeRango),
        (clave::PLAZO_INACTIVIDAD_MS, 0, Error::FueraDeRango),
        (clave::PREFERENCIA, 300, Error::FueraDeRango),
        (clave::ESTADO_SUSPENSION, 0, Error::FueraDeRango),
        (clave::ASPM, 4, Error::FueraDeRango),
    ];
    for (c, valor, esperado) in rechazos {
        let resultado = cliente.fijar(c, valor);
        exigir(resultado == Err(esperado), || {
            format!("fijar «{}» en {} debía dar {:?} y dio {:?}", clave::nombre(c), valor, esperado, resultado)
        })?;
    }
    let leer_inexistente = cliente.leer(99);
    exigir(leer_inexistente == Err(Error::NoEncontrado), || {
        format!("leer la clave 99 debía dar NoEncontrado y dio {:?}", leer_inexistente)
    })?;
    let config = cliente.estado().en("orden ESTADO")?.config;
    exigir(config == por_omision, || format!("al terminar no quedó la por omisión: {}", describir(&config)))?;
    Ok(dice(
        "fijó cada clave en otro valor, la leyó y la restauró; pidió valores y claves inválidos",
        "todas cambian y vuelven; 6 rechazos con su error y nada cambiado",
    ))
}

/// Espera el próximo aviso del tipo pedido; descarta los de otros tipos.
fn esperar_aviso(suscripcion: &Suscripcion, tipo: u32, hasta: Instante) -> Result<protocolo::Aviso, Falla> {
    loop {
        let recibido = suscripcion.esperar(hasta.plazo()).map_err(|e| {
            Falla::con_error(format!("esperar el aviso {} del servicio", tipo), e)
        })?;
        if recibido.tipo == tipo {
            return Ok(recibido);
        }
    }
}

/// Deja la inactividad por omisión (ninguna acción, 30 min).
fn restaurar_inactividad(cliente: &Cliente) -> Result<(), Falla> {
    cliente
        .fijar(clave::ACCION_INACTIVIDAD, Config::POR_OMISION.accion_inactividad)
        .en("FIJAR acción por inactividad (restaurar)")?;
    cliente
        .fijar(clave::PLAZO_INACTIVIDAD_MS, Config::POR_OMISION.plazo_inactividad_ms)
        .en("FIJAR plazo de inactividad (restaurar)")
}

fn inactividad(estado: &Estado) -> R {
    let cliente = cliente(estado)?;
    let suscripcion = cliente.suscribir().en("SUSCRIBIR")?;
    let resultado = (|| -> R {
        let veces_antes = cliente.estado().en("orden ESTADO")?.vivo.veces_inactivo;
        cliente.fijar(clave::PLAZO_INACTIVIDAD_MS, PLAZO_PRUEBA_MS).en("FIJAR plazo de inactividad")?;
        cliente.actividad().en("ACTIVIDAD")?;
        let desde = Instante::ahora();
        cliente.fijar(clave::ACCION_INACTIVIDAD, accion::BLOQUEAR).en("FIJAR acción por inactividad")?;
        let recibido = esperar_aviso(&suscripcion, aviso::BLOQUEAR, desde.mas(ESPERA_AVISO))?;
        let tardo = desde.transcurrido();
        exigir(recibido.origen == origen::INACTIVIDAD, || {
            format!("el aviso de bloquear vino por {} y no por inactividad", origen::nombre(recibido.origen))
        })?;
        exigir(tardo.como_ms() + 5 >= PLAZO_PRUEBA_MS, || {
            format!("actuó a los {} con un plazo de {} ms", tardo, PLAZO_PRUEBA_MS)
        })?;
        // Una sola vez por período sin actividad.
        let repetido = suscripcion.esperar(nv::tiempo::plazo_en(Duracion::desde_ms(PLAZO_PRUEBA_MS * 3)));
        exigir(matches!(repetido, Err(Error::PlazoVencido)), || {
            format!("sin actividad nueva no debía volver a actuar y llegó {:?}", repetido)
        })?;
        let veces = cliente.estado().en("orden ESTADO")?.vivo.veces_inactivo;
        exigir(veces == veces_antes + 1, || {
            format!("veces inactivo pasó de {} a {} (se esperaba una más)", veces_antes, veces)
        })?;
        Ok(dice(
            format!("acción por inactividad «bloquear» con {} ms de plazo, suscrito a los avisos", PLAZO_PRUEBA_MS),
            format!("el aviso llegó a los {} y no se repitió sin actividad nueva", tardo),
        ))
    })();
    let restaurado = restaurar_inactividad(cliente);
    let medido = resultado?;
    restaurado?;
    Ok(medido)
}

fn inhibicion(estado: &Estado) -> R {
    let cliente = cliente(estado)?;
    let suscripcion = cliente.suscribir().en("SUSCRIBIR")?;
    let resultado = (|| -> R {
        let inhibida = cliente.inhibir(inhibe::INACTIVIDAD).en("INHIBIR inactividad")?;
        cliente.fijar(clave::PLAZO_INACTIVIDAD_MS, PLAZO_PRUEBA_MS).en("FIJAR plazo de inactividad")?;
        cliente.actividad().en("ACTIVIDAD")?;
        cliente.fijar(clave::ACCION_INACTIVIDAD, accion::BLOQUEAR).en("FIJAR acción por inactividad")?;
        let silencio = suscripcion.esperar(nv::tiempo::plazo_en(Duracion::desde_ms(PLAZO_PRUEBA_MS * 3)));
        exigir(matches!(silencio, Err(Error::PlazoVencido)), || {
            format!("con la inactividad inhibida no debía actuar y llegó {:?}", silencio)
        })?;
        let vivo = cliente.estado().en("orden ESTADO")?.vivo;
        exigir(vivo.cantidad_inhibiciones == 1 && vivo.inhibiciones == u64::from(inhibe::INACTIVIDAD), || {
            format!(
                "el servicio dice {} inhibiciones que impiden {:#x}",
                vivo.cantidad_inhibiciones, vivo.inhibiciones
            )
        })?;
        let id = inhibida.id;
        let soltada = Instante::ahora();
        drop(inhibida);
        let recibido = esperar_aviso(&suscripcion, aviso::BLOQUEAR, soltada.mas(ESPERA_AVISO))?;
        let tardo = soltada.transcurrido();
        exigir(recibido.origen == origen::INACTIVIDAD, || {
            format!("el aviso vino por {} y no por inactividad", origen::nombre(recibido.origen))
        })?;
        let vivo = cliente.estado().en("orden ESTADO")?.vivo;
        exigir(vivo.cantidad_inhibiciones == 0, || {
            format!("al soltarla quedaron {} inhibiciones", vivo.cantidad_inhibiciones)
        })?;
        Ok(dice(
            "inhibió la inactividad, dejó vencer el plazo y soltó la inhibición",
            format!(
                "sin aviso mientras estuvo (inhibición {}); al soltarla el servicio la quitó y actuó a los {}",
                id, tardo
            ),
        ))
    })();
    let restaurado = restaurar_inactividad(cliente);
    let medido = resultado?;
    restaurado?;
    Ok(medido)
}

fn acciones(estado: &Estado) -> R {
    let cliente = cliente(estado)?;
    let suscripcion = cliente.suscribir().en("SUSCRIBIR")?;
    let inhibida = cliente.inhibir(inhibe::APAGAR | inhibe::SUSPENDER).en("INHIBIR apagar y suspender")?;
    let desde = Instante::ahora();
    cliente.bloquear().en("ACCION bloquear")?;
    let recibido = esperar_aviso(&suscripcion, aviso::BLOQUEAR, desde.mas(ESPERA_AVISO))?;
    exigir(recibido.origen == origen::PEDIDO, || {
        format!("el aviso de bloquear pedido vino por {}", origen::nombre(recibido.origen))
    })?;
    cliente.accion(accion::NINGUNA, false).en("ACCION ninguna")?;
    let invalida = cliente.accion(99, false);
    exigir(invalida == Err(Error::ArgumentoInvalido), || {
        format!("la acción 99 debía dar ArgumentoInvalido y dio {:?}", invalida)
    })?;
    let vivo = cliente.estado().en("orden ESTADO")?.vivo;
    exigir(
        vivo.ultima_accion == accion::NINGUNA || vivo.ultima_accion == accion::BLOQUEAR,
        || format!("la última acción anotada es «{}»", accion::nombre(vivo.ultima_accion)),
    )?;
    let mut perfil_avisado = String::from("sin control de frecuencia, sin aviso de perfil");
    if estado.control != 0 {
        cliente.perfil(perfil::AHORRO).en("FIJAR perfil ahorro")?;
        let cambio = esperar_aviso(&suscripcion, aviso::PERFIL, Instante::ahora().mas(ESPERA_AVISO));
        let restaurado = cliente.perfil(perfil::EQUILIBRADO).en("FIJAR perfil equilibrado");
        let cambio = cambio?;
        restaurado?;
        exigir(cambio.dato == perfil::AHORRO, || {
            format!("el aviso de perfil dice {} y se pidió ahorro", perfil::nombre(cambio.dato))
        })?;
        perfil_avisado = String::from("el cambio de perfil llegó como aviso");
    }
    drop(inhibida);
    Ok(dice(
        "con apagar y suspender inhibidos pidió «bloquear», «ninguna» y una acción inválida",
        format!(
            "bloquear llegó a los suscritos por pedido, ninguna aceptada, la 99 rechazada con ArgumentoInvalido; {}",
            perfil_avisado
        ),
    ))
}

fn otro_cliente(estado: &Estado) -> R {
    let cliente = cliente(estado)?;
    let antes = cliente.estado().en("orden ESTADO")?.vivo.clientes;
    let otro = cliente.conectar().en("CONECTAR")?;
    let con_otro = otro.estado().en("orden ESTADO por el canal nuevo")?;
    exigir(con_otro.vivo.clientes == antes + 1, || {
        format!("con el canal nuevo el servicio cuenta {} clientes y antes {}", con_otro.vivo.clientes, antes)
    })?;
    let leido = otro.leer(clave::PERFIL).en("LEER perfil por el canal nuevo")?;
    drop(otro);
    // El servicio quita el canal cerrado en su siguiente vuelta.
    let mut despues = 0;
    for _ in 0..10 {
        despues = cliente.estado().en("orden ESTADO")?.vivo.clientes;
        if despues == antes {
            break;
        }
        let _ = nv::llamada::dormir(nv::tiempo::plazo_en(Duracion::desde_ms(10)));
    }
    exigir(despues == antes, || {
        format!("al cerrar el canal nuevo el servicio sigue contando {} clientes (antes {})", despues, antes)
    })?;
    Ok(dice(
        "abrió un segundo canal con el servicio, lo usó y lo cerró",
        format!(
            "{} → {} → {} clientes; por el canal nuevo leyó el perfil «{}»",
            antes,
            antes + 1,
            despues,
            perfil::nombre(leido)
        ),
    ))
}

fn final_(estado: &Estado) -> R {
    let cliente = cliente(estado)?;
    let leido = cliente.estado().en("orden ESTADO")?;
    exigir(leido.config == Config::POR_OMISION, || {
        format!("la configuración final no es la por omisión: {}", describir(&leido.config))
    })?;
    let proceso = estado.proceso.as_ref().ok_or_else(|| Falla::texto("no quedó la manija del proceso"))?;
    let info = proceso.info_proceso().en("ProcesoInfo(politica-energia)")?;
    exigir(info.terminado == 0, || format!("el servicio terminó con código {}", info.codigo_salida))?;
    Ok(dice(
        "comprobó que el servicio sigue vivo y con la configuración por omisión",
        format!(
            "{} acciones, {} veces inactivo, {} lecturas de eventos; atiende los botones desde ahora",
            leido.vivo.acciones, leido.vivo.veces_inactivo, leido.vivo.lecturas_eventos
        ),
    ))
}
