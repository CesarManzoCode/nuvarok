//! Servicio `hibernar` (escribe la imagen de hibernación en la partición de
//! hibernación de Nuvarok): se lanza desde el paquete de arranque con
//! `biblioteca::lanzar` y queda corriendo.
//!
//! **Esta sección no hiberna la máquina ni escribe en ningún disco.** Solo:
//! - comprueba que el servicio encuentra (o no) la partición de hibernación,
//!   leyendo las tablas GPT por el servicio de disco, y lo dice;
//! - si no hay partición, comprueba que la orden de hibernar responde
//!   `NoEncontrado` sin tocar nada: ningún sector escrito en ningún disco,
//!   ninguna instantánea en el núcleo y el servicio sin haberlo intentado;
//!   si hay partición, no pide hibernar (la máquina se apagaría);
//! - le da al servicio `politica-energia` su conexión con `hibernar`
//!   (`orden::HIBERNADOR`) sin cambiar `ESTADO_SUSPENSION` (sigue en la automática).

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca as nv;
use hibernar::{Cliente, NOMBRE_ARCHIVO, NOMBRE_PROCESO, Particion, entrega, fase};
use nv::entrada::ProgramaInicial;
use nv::interfaz::{TipoRecurso, papel};
use nv::lanzar::{Archivo, Entrega, Lanzado, lanzar};
use nv::{Canal, Error};

use super::disco::Servicio as ServicioDisco;
use super::manejadores::Manejadores;
use crate::ctx::Ctx;
use crate::informe::{Con, Falla, Informe, R, dice, exigir};

/// Lo que queda vivo de esta sección: el servicio corriendo y su conexión de control.
pub struct Prueba {
    pub _lanzado: Lanzado,
    pub cliente: Cliente,
}

/// Lanza el servicio y se lo da a la política de energía, sin probarlo.
pub fn encender(
    ctx: &Ctx,
    programas: &[ProgramaInicial],
    disco: &ServicioDisco,
    manejadores: &Manejadores,
    politica: Option<&politica_energia::Cliente>,
) -> Result<Prueba, Falla> {
    let mut lanzamiento = None;
    lanzar_servicio(ctx, programas, disco, manejadores, &mut lanzamiento)?;
    let p = lanzamiento.ok_or_else(|| Falla::texto("no quedó lanzado"))?;
    hibernador(&p, politica)?;
    Ok(p)
}

pub fn ejecutar(
    informe: &mut Informe,
    ctx: &Ctx,
    programas: &[ProgramaInicial],
    disco: Option<&ServicioDisco>,
    manejadores: &Manejadores,
    politica: Option<&politica_energia::Cliente>,
) -> Option<Prueba> {
    informe.seccion("hibernación: servicio hibernar (sin hibernar ni escribir)");
    let Some(disco) = disco else {
        informe.probar("Lanzar hibernar", || {
            Err(Falla::con_error(
                "el servicio de disco no está corriendo: hibernar no tiene por dónde buscar ni escribir la partición",
                Error::EstadoIncorrecto,
            ))
        });
        return None;
    };
    let mut lanzamiento: Option<Prueba> = None;
    informe.probar("Lanzar hibernar (recurso Hibernacion, conexión con el disco, NO_CONGELAR del disco)", || {
        lanzar_servicio(ctx, programas, disco, manejadores, &mut lanzamiento)
    });
    let p = lanzamiento?;
    let mut hallada: Option<Particion> = None;
    informe.probar_con("BUSCAR la partición de hibernación de Nuvarok (solo lee la GPT)", |d| buscar(&p, &mut hallada, d));
    informe.probar("HIBERNAR sin partición: NoEncontrado sin tocar nada", || sin_particion(ctx, &p, disco, hallada.as_ref()));
    informe.probar("ESTADO del servicio", || estado(&p));
    informe.probar("politica-energia recibe su conexión con hibernar (HIBERNADOR)", || hibernador(&p, politica));
    Some(p)
}

fn lanzar_servicio(
    ctx: &Ctx,
    programas: &[ProgramaInicial],
    disco: &ServicioDisco,
    manejadores: &Manejadores,
    salida: &mut Option<Prueba>,
) -> R {
    // El proceso que de verdad corre el servicio de disco: el suyo, o el
    // anfitrión si el disco comparte grupo de aislamiento con otros manejadores.
    let proceso_disco = &manejadores
        .lanzado_de(disco::NOMBRE_CANAL)
        .ok_or_else(|| Falla::con_error("el servicio de disco no está lanzado", Error::EstadoIncorrecto))?
        .proceso;
    let juntos = manejadores.con_quien_corre(disco::NOMBRE_CANAL);
    let programa = programas
        .iter()
        .find(|p| p.nombre == NOMBRE_ARCHIVO)
        .ok_or_else(|| Falla::con_error(format!("el paquete de arranque no trae «{}»", NOMBRE_ARCHIVO), Error::NoEncontrado))?;
    let largo = programa.memoria.tamano().en("MemoriaTamano")?;
    let (nuestro, suyo) = Canal::crear().en("CanalCrear")?;
    let recurso = ctx.raiz()?.derivar(TipoRecurso::Hibernacion).en("RecursoDerivar(Hibernacion)")?;
    let con_disco = disco.completa.conectar_canal(false).en("disco: CONECTAR (con escritura, para hibernar)")?;
    let entregas = vec![
        Entrega { manija: suyo.en_manija(), papel: papel::CANAL, indice: 0, nombre: String::from(entrega::CONTROL) },
        Entrega {
            manija: recurso.en_manija(),
            papel: papel::RECURSO,
            indice: TipoRecurso::Hibernacion as u32,
            nombre: String::from(entrega::HIBERNACION),
        },
        Entrega { manija: con_disco.en_manija(), papel: papel::CANAL, indice: 0, nombre: String::from(entrega::DISCO) },
    ];
    let archivo = Archivo { nombre: NOMBRE_ARCHIVO, memoria: &programa.memoria, desplazamiento: 0, largo };
    let lanzado = lanzar(ctx.grupo()?, NOMBRE_PROCESO, &archivo, &[], entregas)
        .map_err(|f| Falla::con_error(format!("lanzar: {}: {}", f.paso, f.detalle), f.error))?;
    let cliente = Cliente::nuevo(nuestro);
    // El proceso del servicio de disco no se congela: hibernar escribe por él
    // (y con él quedan sin congelar los manejadores que corren en el mismo proceso).
    let quedan = cliente.no_congelar(proceso_disco).en("hibernar: NO_CONGELAR(disco)")?;
    exigir(quedan == 1, || format!("NO_CONGELAR del disco debía dejar 1 proceso y dejó {}", quedan))?;
    // Repetirlo no lo agrega dos veces.
    let otra = cliente.no_congelar(proceso_disco).en("hibernar: NO_CONGELAR(disco) otra vez")?;
    exigir(otra == 1, || format!("repetir NO_CONGELAR del disco dejó {} procesos", otra))?;
    let id = lanzado.proceso.id().en("ObjetoLeerPropiedad(ID)")?;
    let id_disco = proceso_disco.id().en("ObjetoLeerPropiedad(ID del disco)")?;
    *salida = Some(Prueba { _lanzado: lanzado, cliente });
    Ok(dice(
        "cargó hibernar.elf con su canal, el recurso de hibernación y una conexión con escritura con el disco, y le dijo que no congele al disco",
        format!(
            "proceso {}; el proceso {} (que corre {}) queda sin congelar",
            id,
            id_disco,
            juntos.join(", ")
        ),
    ))
}

fn buscar(p: &Prueba, hallada: &mut Option<Particion>, detalle: &mut Vec<String>) -> R {
    match p.cliente.buscar() {
        Ok(h) => {
            detalle.push(format!(
                "partición {} del disco {} ({}), «{}»: LBA {}..={}, sector de {} bytes, {} MiB; {} discos revisados; otras de hibernación sin usar: {}",
                h.indice,
                h.disco,
                h.modelo(),
                h.nombre(),
                h.primer_lba,
                h.ultimo_lba,
                h.sector,
                h.capacidad >> 20,
                h.discos_revisados,
                h.otras
            ));
            *hallada = Some(h);
            Ok(dice(
                "buscó en la GPT de cada disco la partición de tipo de hibernación de Nuvarok",
                format!("la encontró: {} MiB en el disco {}", h.capacidad >> 20, h.disco),
            ))
        }
        Err(Error::NoEncontrado) => Ok(dice(
            "buscó en la GPT de cada disco la partición de tipo de hibernación de Nuvarok",
            format!(
                "no hay ninguna (tipo {}); sin ella no hay hibernación",
                comun::hibernacion::GUID_PARTICION_TEXTO
            ),
        )),
        Err(e) => Err(Falla::con_error("hibernar: BUSCAR", e)),
    }
}

/// Sectores escritos en todos los discos, según el servicio de disco.
fn sectores_escritos(disco: &ServicioDisco) -> Result<u64, Falla> {
    let discos = disco.lectura.listar().en("disco: LISTAR")?;
    Ok(discos.iter().map(|d| d.sectores_escritos).sum())
}

fn sin_particion(ctx: &Ctx, p: &Prueba, disco: &ServicioDisco, hallada: Option<&Particion>) -> R {
    if let Some(h) = hallada {
        return Ok(dice(
            "hay partición de hibernación: no se pide HIBERNAR, porque apagaría la máquina",
            format!("partición {} del disco {}; la orden no se probó", h.indice, h.disco),
        ));
    }
    let antes = p.cliente.estado().en("hibernar: ESTADO (antes)")?;
    let escritos_antes = sectores_escritos(disco)?;
    let pedido = p.cliente.hibernar();
    exigir(pedido == Err(Error::NoEncontrado), || {
        format!("sin partición, HIBERNAR debía responder NoEncontrado y respondió {:?}", pedido)
    })?;
    let despues = p.cliente.estado().en("hibernar: ESTADO (después)")?;
    let escritos_despues = sectores_escritos(disco)?;
    exigir(escritos_despues == escritos_antes, || {
        format!("se escribieron {} sectores en algún disco durante la orden", escritos_despues - escritos_antes)
    })?;
    exigir(despues.intentadas == antes.intentadas && despues.bytes_escritos == 0, || {
        format!("el servicio intentó hibernar ({} intentos, {} bytes escritos)", despues.intentadas, despues.bytes_escritos)
    })?;
    exigir(despues.pedidas == antes.pedidas + 1 && despues.fase == fase::REPOSO, || {
        format!("ESTADO tras la orden: {} pedidas (antes {}), fase «{}»", despues.pedidas, antes.pedidas, fase::nombre(despues.fase))
    })?;
    // Ninguna instantánea quedó en el núcleo.
    let r = ctx.raiz()?.derivar(TipoRecurso::Hibernacion).en("RecursoDerivar(Hibernacion)")?;
    let mut b = [0u8; 16];
    let leer = r.hibernacion_leer(0, &mut b);
    exigir(leer == Err(Error::EstadoIncorrecto), || {
        format!("tras la orden, HibernacionLeer debía dar EstadoIncorrecto (sin imagen) y dio {:?}", leer)
    })?;
    Ok(dice(
        "pidió HIBERNAR sin partición y comprobó que nada se tocó",
        format!(
            "NoEncontrado; {} sectores escritos en los discos antes y después; ninguna instantánea; 0 intentos",
            escritos_antes
        ),
    ))
}

fn estado(p: &Prueba) -> R {
    let e = p.cliente.estado().en("hibernar: ESTADO")?;
    exigir(e.con_disco == 1 && e.no_congelar == 1, || {
        format!("con disco {}, procesos sin congelar {}", e.con_disco, e.no_congelar)
    })?;
    exigir(e.fase == fase::REPOSO, || format!("el servicio está en la fase «{}»", fase::nombre(e.fase)))?;
    Ok(dice(
        "leyó el estado del servicio",
        format!(
            "en reposo; {} pedidas, {} intentadas, {} restauradas; último resultado {}",
            e.pedidas, e.intentadas, e.restauradas, e.ultimo_resultado
        ),
    ))
}

fn hibernador(p: &Prueba, politica: Option<&politica_energia::Cliente>) -> R {
    let politica = politica
        .ok_or_else(|| Falla::con_error("el servicio politica-energia no está corriendo", Error::EstadoIncorrecto))?;
    let canal = p.cliente.conectar_canal().en("hibernar: CONECTAR")?;
    politica.hibernador(canal).en("politica-energia: HIBERNADOR")?;
    let estado_suspension = politica
        .leer(politica_energia::protocolo::clave::ESTADO_SUSPENSION)
        .en("politica-energia: LEER(ESTADO_SUSPENSION)")?;
    exigir(estado_suspension == politica_energia::protocolo::SUSPENSION_AUTOMATICA, || {
        format!("ESTADO_SUSPENSION quedó en {} y debía seguir en la automática", estado_suspension)
    })?;
    Ok(dice(
        "abrió otra conexión con hibernar y se la dio a politica-energia",
        "con ESTADO_SUSPENSION = 4 suspender hibernaría; queda en la automática (S3 o reposo activo, según la máquina)",
    ))
}
