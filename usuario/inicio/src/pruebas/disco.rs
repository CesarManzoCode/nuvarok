//! Discos (servicio de modo usuario `disco`): se lanza desde el paquete
//! de arranque con `biblioteca::lanzar` (como programa propio o, si comparte
//! grupo de aislamiento con otros manejadores, dentro del `anfitrion`; ver
//! `manejadores`), entregándole una conexión con el administrador de aparatos
//! (de donde toma los controladores), una con el catálogo (de donde salen sus
//! módulos) y su canal de servicio; después se
//! lista, identifica, lee la tabla GPT y se lee.
//!
//! **Esta sección solo lee.** Ninguna prueba escribe ni manda un vaciado: todo pedido se hace por una conexión de solo lectura, y
//! las escrituras que se prueban son las que el servicio debe rechazar con
//! `SinDerechos` antes de tocar el disco.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::interfaz::paquete;
use nv::tiempo::Duracion;
use disco::gpt::{guid_a_texto, nombre_de_tipo};
use disco::{Cliente, InfoDisco, InfoGpt, InfoParticion, Objetivo, ata, bandera, estado_gpt, interrupcion, tipo_disco};
use fat::{AparatoBloques, Fat};
use nv::entrada::ProgramaInicial;
use nv::tiempo::Instante;
use nv::{Canal, Error, Memoria, Paginador, Puerto, hilo};

use super::administrador;
use super::manejadores::Manejadores;
use crate::ctx::Ctx;
use crate::informe::{Con, Falla, Informe, R, dice, exigir};

/// GUID de tipo de la partición de sistema EFI, en el orden de bytes del disco.
const TIPO_EFI: [u8; 16] = [0x28, 0x73, 0x2A, 0xC1, 0x1F, 0xF8, 0xD2, 0x11, 0xBA, 0x4B, 0x00, 0xA0, 0xC9, 0x3E, 0xC9, 0x3B];
/// Bytes que se leen por el camino directo a memoria para medir.
const BYTES_MEDIDA: u64 = 8 << 20;

/// Lo que comparten las pruebas de esta sección.
struct Estado {
    /// Conexión de solo lectura: la que usan todas las pruebas.
    lectura: Option<Cliente>,
    /// Conexión con todos los derechos: no se usa aquí; de ella sale la
    /// conexión que se les da a `hibernar` y a `sistema`.
    completa: Option<Cliente>,
    discos: Vec<InfoDisco>,
    gpt: Vec<(u32, InfoGpt, Vec<InfoParticion>)>,
}

/// Las conexiones con el servicio de disco que quedan tras la sección. El
/// proceso donde corre el servicio (el suyo, o el `anfitrion` si comparte grupo
/// de aislamiento con otros manejadores) lo guarda `Manejadores`
/// (`Manejadores::lanzado_de`).
pub struct Servicio {
    /// Conexión con todos los derechos (no la usa ninguna prueba).
    pub completa: Cliente,
    /// Conexión de solo lectura.
    pub lectura: Cliente,
}

/// Lanza el servicio sin probarlo.
pub fn encender(
    ctx: &Ctx,
    programas: &[ProgramaInicial],
    admin: &administrador::Prueba,
    manejadores: &mut Manejadores,
) -> Result<Servicio, Falla> {
    let mut e = Estado { lectura: None, completa: None, discos: Vec::new(), gpt: Vec::new() };
    lanzar_servicio(ctx, programas, admin, manejadores, &mut e)?;
    match (e.completa, e.lectura) {
        (Some(completa), Some(lectura)) => Ok(Servicio { completa, lectura }),
        _ => Err(Falla::texto("no quedó lanzado")),
    }
}

pub fn ejecutar(
    informe: &mut Informe,
    ctx: &Ctx,
    programas: &[ProgramaInicial],
    administrador: Option<&administrador::Prueba>,
    manejadores: &mut Manejadores,
) -> Option<Servicio> {
    informe.seccion("discos (servicio de modo usuario; solo lectura)");
    let Some(admin) = administrador else {
        informe.probar("Lanzar disco", || {
            Err(Falla::con_error("el administrador de aparatos no está corriendo: el servicio de disco no tiene de dónde tomar los controladores", Error::EstadoIncorrecto))
        });
        return None;
    };
    let mut e = Estado { lectura: None, completa: None, discos: Vec::new(), gpt: Vec::new() };
    informe.probar("Lanzar disco (ProcesoCargar, canal propio y conexión con el administrador)", || {
        lanzar_servicio(ctx, programas, admin, manejadores, &mut e)
    });
    if e.lectura.is_none() {
        return None;
    }
    informe.probar_con("Controladores AHCI y NVMe entregados por el administrador", |d| controladores(admin, &e, d));
    informe.probar_con("LISTAR discos", |d| listar(&mut e, d));
    informe.probar_con("IDENTIFICAR (IDENTIFY DEVICE: modelo, serie, capacidad, sector, NCQ, TRIM)", |d| identificar(&e, d));
    informe.probar_con("PARTICIONES (tabla GPT)", |d| particiones(&mut e, d));
    informe.probar_con("LEER (mensajes), lecturas repetidas y por partición", |d| lecturas(&e, d));
    informe.probar_con("LEER_MEMORIA (DMA directo a la memoria del cliente) y velocidad", |d| lectura_directa(&e, d));
    informe.probar_con("LEER_MEMORIA cuya memoria pide al mismo servicio, o no llega, no lo detiene", |d| fijacion_apartada(&e, d));
    informe.probar_con("FAT de la partición EFI por disco::Bloques (solo lectura)", |d| fat_efi(&e, d));
    informe.probar_con("Solo lectura: escribir, vaciar y conectar con escritura se rechazan", |d| rechazos(&e, d));
    informe.probar_con("Sin errores ni recuperaciones en los discos", |d| sin_errores(&e, d));
    informe.probar_con("Suscrito a los eventos de energía (al reanudar vuelve a tomar los controladores)", |d| energia(&e, d));
    match (e.completa, e.lectura) {
        (Some(completa), Some(lectura)) => Some(Servicio { completa, lectura }),
        _ => None,
    }
}

fn lectura(e: &Estado) -> Result<&Cliente, Falla> {
    e.lectura.as_ref().ok_or_else(|| Falla::con_error("el servicio de disco no se lanzó", Error::EstadoIncorrecto))
}

fn lanzar_servicio(
    ctx: &Ctx,
    programas: &[ProgramaInicial],
    admin: &administrador::Prueba,
    manejadores: &mut Manejadores,
    e: &mut Estado,
) -> R {
    let entregado = manejadores.tomar(ctx, programas, Some(admin), disco::NOMBRE_CANAL)?;
    let completa = Cliente::nuevo(entregado.canal);
    // La primera respuesta llega cuando el servicio terminó de abrir los
    // controladores; todo lo que sigue va por una conexión de solo lectura.
    let lectura = completa.conectar(true).en("disco: CONECTAR (solo lectura)")?;
    e.lectura = Some(lectura);
    e.completa = Some(completa);
    Ok(dice(
        format!("{}; abrió una conexión de solo lectura", entregado.que),
        entregado.medido,
    ))
}

fn direccion(d: u32) -> String {
    format!("{:04x}:{:02x}:{:02x}.{}", d >> 16, (d >> 8) & 0xff, (d >> 3) & 0x1f, d & 7)
}

fn gib(bytes: u64) -> String {
    format!("{}.{:02} GiB", bytes >> 30, ((bytes & ((1 << 30) - 1)) * 100) >> 30)
}

/// Un controlador para el que hay módulo en el paquete de arranque: AHCI o NVMe.
fn con_modulo(a: &::administrador::EntradaAparato) -> bool {
    matches!((a.subclase, a.interfaz), (0x06, 0x01) | (0x08, 0x02))
}

fn controladores(admin: &administrador::Prueba, e: &Estado, detalle: &mut Vec<String>) -> R {
    let (lista, _) = admin.listar_actual()?;
    let todos: Vec<_> = lista.iter().filter(|a| a.clase == 0x01 && !a.desconocido()).collect();
    exigir(!todos.is_empty(), || "el administrador no lista ningún controlador de almacenamiento (clase 0x01)".into())?;
    for a in &todos {
        detalle.push(format!(
            "{} {} {:04x}:{:04x} subclase {:#04x} interfaz {:#04x}{}",
            a.nombre(),
            direccion(a.direccion),
            a.fabricante,
            a.aparato,
            a.subclase,
            a.interfaz,
            if a.entregado() { format!(" entregado al proceso {}", a.proceso) } else { String::from(" libre") }
        ));
    }
    let suyos = todos.iter().filter(|a| con_modulo(a)).count();
    let entregados = todos.iter().filter(|a| con_modulo(a) && a.entregado()).count();
    exigir(entregados == suyos, || format!("de {} controladores AHCI y NVMe, el servicio de disco tomó {}", suyos, entregados))?;
    // Una conexión ya respondió, así que el servicio terminó de abrirlos.
    let _ = lectura(e)?;
    Ok(dice(
        "comparó la lista del administrador con lo que tomó el servicio",
        format!("{} controladores de almacenamiento, {} AHCI o NVMe, todos entregados", todos.len(), suyos),
    ))
}

fn nombre_interrupcion(modo: u32) -> &'static str {
    match modo {
        interrupcion::MSIX => "MSI-X",
        interrupcion::MSI => "MSI",
        interrupcion::LINEA => "línea",
        _ => "sondeo",
    }
}

fn nombre_tipo(tipo: u32) -> &'static str {
    match tipo {
        tipo_disco::ATA => "ATA",
        tipo_disco::ATAPI => "ATAPI",
        _ => "otro",
    }
}

fn listar(e: &mut Estado, detalle: &mut Vec<String>) -> R {
    let inicio = Instante::ahora();
    let discos = lectura(e)?.listar().en("disco: LISTAR")?;
    let tardo = inicio.transcurrido();
    exigir(!discos.is_empty(), || "el servicio no encontró ningún disco".into())?;
    for (k, d) in discos.iter().enumerate() {
        exigir(d.indice as usize == k, || format!("el disco {} dice ser el {}", k, d.indice))?;
        detalle.push(format!(
            "disco {}: controlador {} puerto {} · {} · {}{}",
            d.indice,
            direccion(d.controlador),
            d.puerto,
            nombre_tipo(d.tipo),
            if d.tipo == tipo_disco::ATA && d.sectores > 0 { format!("{} ({} sectores de {} B)", gib(d.bytes()), d.sectores, d.tamano_sector) } else { String::from("sin capacidad") },
            if d.tiene(bandera::CAIDO) { " · CAÍDO" } else { "" }
        ));
    }
    let usables = discos.iter().filter(|d| d.tipo == tipo_disco::ATA && !d.tiene(bandera::CAIDO) && d.sectores > 0).count();
    exigir(usables > 0, || "ningún disco ATA quedó en condiciones (ver «Sin errores» y el registro en pantalla)".into())?;
    let total = discos.len();
    e.discos = discos;
    Ok(dice("pidió la lista al servicio", format!("{} discos, {} ATA utilizables, en {}", total, usables, tardo)))
}

fn usables(e: &Estado) -> impl Iterator<Item = &InfoDisco> {
    e.discos.iter().filter(|d| d.tipo == tipo_disco::ATA && !d.tiene(bandera::CAIDO) && d.sectores > 0)
}

fn identificar(e: &Estado, detalle: &mut Vec<String>) -> R {
    let c = lectura(e)?;
    let mut cuenta = 0;
    for d in usables(e) {
        let (info, crudo) = c.identificar(d.indice).en("disco: IDENTIFICAR")?;
        exigir(info.tamano_sector.is_power_of_two() && info.tamano_sector >= 512 && info.tamano_fisico >= info.tamano_sector, || {
            format!("disco {}: tamaños de sector incoherentes ({} lógico, {} físico)", d.indice, info.tamano_sector, info.tamano_fisico)
        })?;
        exigir(info.profundidad >= 1 && !info.modelo().is_empty(), || {
            format!("disco {}: modelo «{}» y profundidad de cola {}", d.indice, info.modelo(), info.profundidad)
        })?;
        // Uno que no habla ATA no tiene esos 512 bytes.
        if crudo.iter().all(|b| *b == 0) {
            let u = c.detalle(d.indice).en("disco: DETALLE")?;
            exigir(u.sectores == info.sectores && u.modelo.starts_with(info.modelo()), || {
                format!("disco {}: DETALLE dice «{}» con {} sectores y la lista «{}» con {}", d.indice, u.modelo, u.sectores, info.modelo(), info.sectores)
            })?;
            detalle.push(format!(
                "disco {}: «{}» serie «{}» firmware «{}» · {} · {} · sector lógico {} B, físico {} B · profundidad {} · interrupción {}",
                info.indice,
                u.modelo,
                u.serie,
                u.firmware,
                u.transporte.nombre(),
                gib(info.bytes()),
                info.tamano_sector,
                info.tamano_fisico,
                info.profundidad,
                nombre_interrupcion(info.interrupcion)
            ));
            cuenta += 1;
            continue;
        }
        let id = ata::interpretar(&crudo)
            .map_err(|er| Falla::texto(format!("disco {}: los 512 bytes de IDENTIFY no se interpretan: {:?}", d.indice, er)))?;
        exigir(id.sectores == info.sectores && id.tamano_logico == info.tamano_sector, || {
            format!("disco {}: IDENTIFY dice {} sectores de {} B y el servicio {} de {}", d.indice, id.sectores, id.tamano_logico, info.sectores, info.tamano_sector)
        })?;
        exigir(info.modelo() == id.modelo && info.serie() == id.serie, || {
            format!("disco {}: el modelo o la serie del servicio no coinciden con IDENTIFY", d.indice)
        })?;
        exigir(info.profundidad <= 32, || format!("disco {}: profundidad de cola {}", d.indice, info.profundidad))?;
        detalle.push(format!("disco {}: «{}» serie «{}» firmware «{}»", info.indice, info.modelo(), info.serie(), info.firmware()));
        detalle.push(format!(
            "  {} · sector lógico {} B, físico {} B, alineación {} · ATA-{} · enlace {} Mb/s · {}",
            gib(info.bytes()),
            info.tamano_sector,
            info.tamano_fisico,
            info.alineacion,
            info.version_ata,
            info.velocidad,
            match info.rotacion {
                0 => String::from("rotación no declarada"),
                1 => String::from("no rotatorio (SSD)"),
                r => format!("{} rpm", r),
            }
        ));
        detalle.push(format!(
            "  NCQ {} (profundidad {}, {}) · TRIM {} · caché de escritura {} · lectura anticipada {} · FLUSH CACHE EXT {} · seguridad {}{} · interrupción {} · suma de IDENTIFY {}",
            if info.tiene(bandera::NCQ) { "sí" } else { "no" },
            info.profundidad,
            if info.tiene(bandera::USA_NCQ) { "en uso" } else { "sin usar: DMA EXT de a una" },
            if info.tiene(bandera::TRIM) { "sí" } else { "no" },
            if info.tiene(bandera::CACHE_ESCRITURA) { "activa" } else { "no" },
            if info.tiene(bandera::CACHE_LECTURA) { "activa" } else { "no" },
            if info.tiene(bandera::VACIAR_EXT) { "sí" } else { "no" },
            if id.seguridad & 1 != 0 { "admitida" } else { "no admitida" },
            if info.tiene(bandera::SEGURIDAD_BLOQUEADA) { ", BLOQUEADO" } else { "" },
            nombre_interrupcion(info.interrupcion),
            if id.suma_comprobada { "comprobada" } else { "sin firma" }
        ));
        cuenta += 1;
    }
    exigir(cuenta > 0, || "no hay discos ATA que identificar".into())?;
    match c.identificar(0xFFFF) {
        Err(Error::NoEncontrado) => {}
        otro => return Err(Falla::texto(format!("identificar un disco que no existe debía dar NoEncontrado y dio {:?}", otro.map(|_| ())))),
    }
    Ok(dice("pidió IDENTIFICAR de cada disco ATA y comparó el texto con la interpretación propia de los 512 bytes", format!("{} discos; un disco inexistente da NoEncontrado", cuenta)))
}

fn particiones(e: &mut Estado, detalle: &mut Vec<String>) -> R {
    let c = lectura(e)?;
    let mut leidas = Vec::new();
    let mut resumen = Vec::new();
    for d in usables(e) {
        let (info, lista) = c.particiones(d.indice).en("disco: PARTICIONES")?;
        let estado = match info.estado {
            estado_gpt::VALIDA => "válida",
            estado_gpt::SOLO_RESPALDO => "solo la copia de respaldo (la primaria no sirve)",
            estado_gpt::INVALIDA => "INVÁLIDA",
            _ => "sin GPT",
        };
        detalle.push(format!(
            "disco {}: GPT {} · MBR {} · GUID {} · usable {}..{} · tabla de {} entradas de {} B · respaldo en {} {}",
            d.indice,
            estado,
            match info.mbr {
                1 => "protector",
                2 => "con particiones propias",
                _ => "ninguno",
            },
            guid_a_texto(&info.disco_guid),
            info.primer_usable,
            info.ultimo_usable,
            info.entradas,
            info.tamano_entrada,
            info.lba_respaldo,
            if info.banderas & 1 != 0 { "(válido)" } else { "" }
        ));
        exigir(info.estado != estado_gpt::INVALIDA, || format!("disco {}: tiene firma de GPT pero ninguna copia pasa la comprobación", d.indice))?;
        exigir(info.cantidad as usize == lista.len(), || format!("disco {}: la GPT dice {} particiones y llegaron {}", d.indice, info.cantidad, lista.len()))?;
        for (k, p) in lista.iter().enumerate() {
            detalle.push(format!(
                "  partición {} «{}» · {} · {}..{} ({}) · tipo {}",
                p.indice,
                p.nombre(),
                guid_a_texto(&p.unica),
                p.primer_lba,
                p.ultimo_lba,
                gib(p.sectores() * u64::from(d.tamano_sector)),
                nombre_de_tipo(&p.tipo).map(String::from).unwrap_or_else(|| guid_a_texto(&p.tipo))
            ));
            exigir(p.primer_lba <= p.ultimo_lba && p.primer_lba >= info.primer_usable && p.ultimo_lba <= info.ultimo_usable, || {
                format!("disco {}: la partición {} ({}..{}) se sale del área usable", d.indice, p.indice, p.primer_lba, p.ultimo_lba)
            })?;
            for o in &lista[..k] {
                exigir(p.ultimo_lba < o.primer_lba || o.ultimo_lba < p.primer_lba, || {
                    format!("disco {}: las particiones {} y {} se pisan", d.indice, o.indice, p.indice)
                })?;
            }
        }
        resumen.push(format!("disco {}: {} {} particiones", d.indice, estado, lista.len()));
        leidas.push((d.indice, info, lista));
    }
    exigir(!leidas.is_empty(), || "no hay discos ATA con tabla que leer".into())?;
    e.gpt = leidas;
    Ok(dice("pidió la tabla GPT de cada disco (el servicio la vuelve a leer y verifica sus CRC-32)", resumen.join("; ")))
}

fn lecturas(e: &Estado, detalle: &mut Vec<String>) -> R {
    let c = lectura(e)?;
    let mut hechas = 0u64;
    for d in usables(e) {
        let tam = d.tamano_sector as usize;
        let obj = Objetivo::disco(d.indice);
        // El primer y el último sector, dos veces cada uno.
        for lba in [0u64, d.sectores - 1] {
            let mut a = vec![0u8; tam];
            let mut b = vec![0u8; tam];
            c.leer(obj, lba, &mut a).en("disco: LEER")?;
            c.leer(obj, lba, &mut b).en("disco: LEER (repetida)")?;
            exigir(a == b, || format!("disco {}: dos lecturas seguidas del sector {} difieren", d.indice, lba))?;
            hechas += 2;
        }
        // Un bloque largo (varios mensajes) igual a sus pedazos.
        let sectores = (64 * 1024 / tam) as u64;
        let mut largo = vec![0u8; 64 * 1024];
        c.leer(obj, 0, &mut largo).en("disco: LEER (64 KiB)")?;
        let mut pedazo = vec![0u8; 4096.max(tam)];
        let por = (pedazo.len() / tam) as u64;
        for k in (0..sectores).step_by(por as usize).take(4) {
            c.leer(obj, k, &mut pedazo).en("disco: LEER (pedazo)")?;
            let desde = (k as usize) * tam;
            exigir(largo[desde..desde + pedazo.len()] == pedazo[..], || {
                format!("disco {}: el pedazo desde el sector {} no coincide con la lectura larga", d.indice, k)
            })?;
        }
        // La cabecera de la GPT, si hay.
        if let Some((_, info, lista)) = e.gpt.iter().find(|(i, _, _)| *i == d.indice) {
            if info.estado != estado_gpt::SIN_GPT {
                let mut cabecera = vec![0u8; tam];
                c.leer(obj, info.lba_cabecera, &mut cabecera).en("disco: LEER (cabecera GPT)")?;
                exigir(&cabecera[0..8] == b"EFI PART", || format!("disco {}: en el sector {} no está la firma de GPT", d.indice, info.lba_cabecera))?;
                detalle.push(format!("disco {}: firma «EFI PART» en el sector {}", d.indice, info.lba_cabecera));
            }
            // Lo mismo por la partición y por el disco entero.
            if let Some(p) = lista.first() {
                let mut por_particion = vec![0u8; 8 * tam];
                let mut por_disco = vec![0u8; 8 * tam];
                c.leer(Objetivo::particion(d.indice, p.indice), 0, &mut por_particion).en("disco: LEER (partición)")?;
                c.leer(obj, p.primer_lba, &mut por_disco).en("disco: LEER (disco, en la partición)")?;
                exigir(por_particion == por_disco, || format!("disco {}: la partición {} leída por ella y por el disco difiere", d.indice, p.indice))?;
                // Rechazos que no tocan el disco.
                match c.leer(Objetivo::particion(d.indice, p.indice), p.sectores(), &mut por_particion[..tam]) {
                    Err(Error::FueraDeRango) => {}
                    otro => return Err(Falla::texto(format!("leer pasado el final de la partición debía dar FueraDeRango y dio {:?}", otro))),
                }
                match c.leer(Objetivo::particion(d.indice, 0xFFFF), 0, &mut por_particion[..tam]) {
                    Err(Error::NoEncontrado) => {}
                    otro => return Err(Falla::texto(format!("leer una partición que no existe debía dar NoEncontrado y dio {:?}", otro))),
                }
                hechas += 2;
            }
        }
        match c.leer(obj, d.sectores, &mut vec![0u8; tam]) {
            Err(Error::FueraDeRango) => {}
            otro => return Err(Falla::texto(format!("leer pasado el final del disco debía dar FueraDeRango y dio {:?}", otro))),
        }
    }
    exigir(hechas > 0, || "no hay discos que leer".into())?;
    Ok(dice(
        "leyó los extremos del disco (dos veces), un bloque de 64 KiB contra sus pedazos, la cabecera GPT y una partición por ella y por el disco",
        format!("{} lecturas iguales; los pedidos fuera del disco o de la partición se rechazan", hechas),
    ))
}

fn lectura_directa(e: &Estado, detalle: &mut Vec<String>) -> R {
    let c = lectura(e)?;
    let mut cuenta = 0;
    for d in usables(e) {
        if d.bytes() < 2 * BYTES_MEDIDA {
            detalle.push(format!("disco {}: demasiado chico para medir ({} bytes)", d.indice, d.bytes()));
            continue;
        }
        let tam = u64::from(d.tamano_sector);
        let obj = Objetivo::disco(d.indice);
        let memoria = Memoria::crear(BYTES_MEDIDA).en("MemoriaCrear")?;
        let inicio = Instante::ahora();
        c.leer_memoria(obj, 0, &memoria, 0, BYTES_MEDIDA as u32).en("disco: LEER_MEMORIA")?;
        let tardo = inicio.transcurrido();
        // Lo mismo por mensajes, en dos trozos para comprobarlo.
        let mut directo = vec![0u8; 64 * 1024];
        memoria.leer(0, &mut directo).en("MemoriaLeer")?;
        let mut por_mensajes = vec![0u8; 64 * 1024];
        c.leer(obj, 0, &mut por_mensajes).en("disco: LEER")?;
        exigir(directo == por_mensajes, || format!("disco {}: los primeros 64 KiB leídos por DMA directo y por mensajes difieren", d.indice))?;
        let mut final_directo = vec![0u8; 64 * 1024];
        memoria.leer(BYTES_MEDIDA - 64 * 1024, &mut final_directo).en("MemoriaLeer")?;
        let mut final_mensajes = vec![0u8; 64 * 1024];
        c.leer(obj, (BYTES_MEDIDA - 64 * 1024) / tam, &mut final_mensajes).en("disco: LEER")?;
        exigir(final_directo == final_mensajes, || format!("disco {}: los últimos 64 KiB del bloque difieren", d.indice))?;
        // Una segunda lectura directa, con un desplazamiento en la memoria.
        let otra = Memoria::crear(2 * BYTES_MEDIDA).en("MemoriaCrear")?;
        c.leer_memoria(obj, 0, &otra, 4096, 64 * 1024).en("disco: LEER_MEMORIA (con desplazamiento)")?;
        let mut con_desplazamiento = vec![0u8; 64 * 1024];
        otra.leer(4096, &mut con_desplazamiento).en("MemoriaLeer")?;
        exigir(con_desplazamiento == por_mensajes, || format!("disco {}: la lectura directa con desplazamiento difiere", d.indice))?;
        match c.leer_memoria(obj, 0, &memoria, 100, 4096) {
            Err(Error::ArgumentoInvalido) => {}
            otro => return Err(Falla::texto(format!("un desplazamiento que no es de página debía dar ArgumentoInvalido y dio {:?}", otro))),
        }
        let micros = tardo.como_us().max(1);
        let mb_s = BYTES_MEDIDA * 1_000_000 / micros / (1 << 20);
        detalle.push(format!("disco {}: {} MiB leídos directo a memoria en {} ({} MiB/s)", d.indice, BYTES_MEDIDA >> 20, tardo, mb_s));
        cuenta += 1;
    }
    exigir(cuenta > 0, || "ningún disco bastante grande para medir".into())?;
    Ok(dice(
        "leyó directo a la memoria del cliente (el disco hace DMA sobre sus páginas) y comparó con la lectura por mensajes",
        format!("{} discos; extremos iguales, con y sin desplazamiento", cuenta),
    ))
}

/// Lo que pide cada prueba de `fijacion_apartada`.
const LARGO_APARTADA: u64 = 64 * 1024;

/// Dos clientes sobre una misma conexión nueva de solo lectura.
fn conexion_doble(c: &Cliente) -> Result<(Cliente, Cliente), Falla> {
    let canal = c.conectar_canal(true).en("disco: CONECTAR (solo lectura)")?;
    let copia = canal.manija().duplicar_igual().en("ManijaDuplicar")?;
    let mut mismo = Cliente::nuevo_solo_lectura(Canal::desde_manija(copia));
    mismo.espera = Duracion::desde_s(5);
    Ok((Cliente::nuevo_solo_lectura(canal), mismo))
}

/// Un hilo que hace `LEER_MEMORIA` sobre `memoria`; devuelve 0 o el error.
fn pedir_aparte(cliente: Cliente, memoria: &Memoria, obj: Objetivo) -> Result<hilo::HiloUnido, Falla> {
    let suya = Memoria::desde_manija(memoria.manija().duplicar_igual().en("ManijaDuplicar")?);
    hilo::lanzar("disco-pide", move || match cliente.leer_memoria(obj, 0, &suya, 0, LARGO_APARTADA as u32) {
        Ok(()) => 0,
        Err(e) => e as i64,
    })
    .en("HiloCrear")
}

/// El rango que el núcleo pide al paginador, o `None` si en `espera_ms` no pide nada.
fn pedido_de_paginas(puerto: &Puerto, espera_ms: u64) -> Result<Option<(u64, u64)>, Falla> {
    match puerto.esperar_uno(crate::apoyo::plazo_ms(espera_ms)) {
        Ok(p) if p.tipo == paquete::PAGINADOR_LEER => Ok(Some((p.datos[1], p.datos[2]))),
        Ok(_) | Err(Error::PlazoVencido) => Ok(None),
        Err(er) => Err(Falla::con_error("PuertoEsperar", er)),
    }
}

/// Entrega `largo` bytes de páginas llenas con `contenido`, repetido.
fn proveer(paginador: &Paginador, memoria: &Memoria, (desplazamiento, largo): (u64, u64), contenido: &[u8]) -> Result<(), Falla> {
    let largo = largo.next_multiple_of(4096).max(4096);
    let fuente = Memoria::crear(largo).en("MemoriaCrear")?;
    for donde in (0..largo).step_by(contenido.len()) {
        let n = (largo - donde).min(contenido.len() as u64) as usize;
        fuente.escribir(donde, &contenido[..n]).en("MemoriaEscribir")?;
    }
    paginador.proveer(memoria, desplazamiento, largo, &fuente, 0).en("PaginadorProveer")
}

/// E-150: fijar la memoria del cliente no puede detener al servicio. La memoria
/// la provee un paginador que, como `archivos`, lee del mismo disco para darla,
/// por la misma conexión; mientras tarda, otros clientes siguen atendidos; y un
/// cliente que se va con su fijación pendiente no deja nada roto. Solo lee.
fn fijacion_apartada(e: &Estado, detalle: &mut Vec<String>) -> R {
    let c = lectura(e)?;
    let d = usables(e).find(|d| d.sectores * u64::from(d.tamano_sector) >= LARGO_APARTADA);
    let d = d.ok_or_else(|| Falla::texto("no hay discos ATA para probar"))?;
    let obj = Objetivo::disco(d.indice);
    let tam = d.tamano_sector as usize;
    let mut otra = c.conectar(true).en("disco: CONECTAR (solo lectura)")?;
    otra.espera = Duracion::desde_s(5);
    let mut esperado = vec![0u8; LARGO_APARTADA as usize];
    otra.leer(obj, 0, &mut esperado).en("disco: LEER")?;

    let paginador = Paginador::crear(0).en("PaginadorCrear")?;
    let puerto = Puerto::crear().en("PuertoCrear")?;
    let memoria = paginador.crear_memoria(&puerto, 1, LARGO_APARTADA, 0).en("PaginadorCrearMemoria")?;
    let (pide, mismo) = conexion_doble(c)?;
    let hilo = pedir_aparte(pide, &memoria, obj)?;
    let primero = pedido_de_paginas(&puerto, 5000)?.ok_or_else(|| Falla::texto("el núcleo no pidió las páginas al paginador en 5 s"))?;

    // La fijación está detenida hasta que se entreguen las páginas. Lo que
    // falle aquí se informa después de entregarlas, para no dejarla colgada.
    let mientras = (|| -> Result<Vec<u8>, Falla> {
        let ordinaria = Memoria::crear(LARGO_APARTADA).en("MemoriaCrear")?;
        otra.leer_memoria(obj, 0, &ordinaria, 0, LARGO_APARTADA as u32).en("disco: LEER_MEMORIA por otra conexión")?;
        let mut leido = vec![0u8; LARGO_APARTADA as usize];
        ordinaria.leer(0, &mut leido).en("MemoriaLeer")?;
        exigir(leido == esperado, || "lo leído por otra conexión mientras tanto difiere".into())?;
        let mut sector = vec![0u8; tam];
        mismo.leer(obj, 0, &mut sector).en("disco: LEER por la conexión del pedido detenido")?;
        Ok(sector)
    })();
    // Lo que el paginador da no es lo del disco: el DMA debe taparlo.
    let relleno = [0xA5u8; 4096];
    proveer(&paginador, &memoria, primero, &relleno)?;
    let limite = Instante::ahora().mas(Duracion::desde_s(40));
    while !hilo.ha_terminado() {
        exigir(!limite.vencido(), || "LEER_MEMORIA no terminó 40 s después de entregar las páginas".into())?;
        if let Some(rango) = pedido_de_paginas(&puerto, 50)? {
            proveer(&paginador, &memoria, rango, &relleno)?;
        }
    }
    let codigo = hilo.unir().en("HiloUnir")?;
    exigir(codigo == 0, || format!("LEER_MEMORIA sobre memoria paginada falló con el error {}", codigo))?;
    mientras?;
    let mut leido = vec![0u8; LARGO_APARTADA as usize];
    memoria.leer(0, &mut leido).en("MemoriaLeer")?;
    exigir(leido == esperado, || "la memoria paginada no quedó con lo del disco".into())?;
    detalle.push("con la fijación detenida respondieron la misma conexión y otra".into());

    // El cliente se va antes de que su fijación termine.
    let segunda = paginador.crear_memoria(&puerto, 2, LARGO_APARTADA, 0).en("PaginadorCrearMemoria")?;
    let (mut pide, mismo) = conexion_doble(c)?;
    drop(mismo);
    pide.espera = Duracion::desde_s(1);
    let hilo = pedir_aparte(pide, &segunda, obj)?;
    let primero = pedido_de_paginas(&puerto, 5000)?.ok_or_else(|| Falla::texto("el núcleo no pidió las páginas al paginador en 5 s"))?;
    let codigo = hilo.unir().en("HiloUnir")?;
    let mut sector = vec![0u8; tam];
    let tras = otra.leer(obj, 0, &mut sector);
    proveer(&paginador, &segunda, primero, &relleno)?;
    while let Some(rango) = pedido_de_paginas(&puerto, 500)? {
        proveer(&paginador, &segunda, rango, &relleno)?;
    }
    exigir(codigo == Error::PlazoVencido as i64, || format!("el pedido abandonado debía vencer y dio {}", codigo))?;
    tras.en("disco: LEER tras irse un cliente con su fijación pendiente")?;
    let ordinaria = Memoria::crear(LARGO_APARTADA).en("MemoriaCrear")?;
    otra.leer_memoria(obj, 0, &ordinaria, 0, LARGO_APARTADA as u32).en("disco: LEER_MEMORIA después")?;
    detalle.push("un cliente que se fue con su fijación pendiente no detuvo nada".into());
    Ok(dice(
        "pidió leer a memoria paginada por un hilo que lee del mismo disco antes de dar las páginas",
        "el servicio siguió atendiendo; todo solo lectura",
    ))
}

fn fat_efi(e: &Estado, detalle: &mut Vec<String>) -> R {
    let c = lectura(e)?;
    let mut montados = 0;
    for (disco, _, lista) in &e.gpt {
        let Some(p) = lista.iter().find(|p| p.tipo == TIPO_EFI) else {
            detalle.push(format!("disco {}: sin partición de sistema EFI", disco));
            continue;
        };
        let bloques = c.bloques(Objetivo::particion(*disco, p.indice)).en("disco: bloques")?;
        let mut fat = Fat::montar(bloques).map_err(|er| Falla::texto(format!("disco {}: montar la partición EFI «{}»: {}", disco, p.nombre(), er)))?;
        let raiz = fat.listar("/").map_err(|er| Falla::texto(format!("disco {}: listar la raíz de la partición EFI: {}", disco, er)))?;
        let nombres: Vec<&str> = raiz.iter().map(|x| x.nombre.as_str()).collect();
        detalle.push(format!("disco {}: partición EFI «{}» montada como {:?}, etiqueta «{}», raíz: {}", disco, p.nombre(), fat.tipo(), fat.etiqueta(), nombres.join(", ")));
        exigir(fat.aparato().solo_lectura(), || "el aparato de bloques de una conexión de solo lectura debía serlo".into())?;
        montados += 1;
    }
    Ok(dice(
        "montó la partición EFI con el sistema de archivos FAT sobre disco::Bloques y listó su raíz, sin escribir",
        format!("{} volúmenes", montados),
    ))
}

fn rechazos(e: &Estado, detalle: &mut Vec<String>) -> R {
    let c = lectura(e)?;
    let mut hechos = Vec::new();
    let d = usables(e).next().ok_or_else(|| Falla::texto("no hay discos ATA para probar"))?;
    let tam = d.tamano_sector as usize;
    let obj = Objetivo::disco(d.indice);
    // El servicio las rechaza antes de tocar el disco: ninguna llega al medio.
    match c.escribir(obj, 0, &vec![0u8; tam], false) {
        Err(Error::SinDerechos) => hechos.push("ESCRIBIR"),
        otro => return Err(Falla::texto(format!("ESCRIBIR por una conexión de solo lectura debía dar SinDerechos y dio {:?}", otro))),
    }
    match c.vaciar(d.indice) {
        Err(Error::SinDerechos) => hechos.push("VACIAR"),
        otro => return Err(Falla::texto(format!("VACIAR por una conexión de solo lectura debía dar SinDerechos y dio {:?}", otro))),
    }
    let memoria = Memoria::crear(4096).en("MemoriaCrear")?;
    match c.escribir_memoria(obj, 0, &memoria, 0, tam as u32, false) {
        Err(Error::SinDerechos) => hechos.push("ESCRIBIR_MEMORIA"),
        otro => return Err(Falla::texto(format!("ESCRIBIR_MEMORIA por una conexión de solo lectura debía dar SinDerechos y dio {:?}", otro))),
    }
    match c.conectar(false) {
        Err(Error::SinDerechos) => hechos.push("CONECTAR(escritura)"),
        otro => return Err(Falla::texto(format!("conectar con escritura desde solo lectura debía dar SinDerechos y dio {:?}", otro.map(|_| ())))),
    }
    let hija = c.conectar(true).en("disco: CONECTAR (solo lectura)")?;
    exigir(hija.es_solo_lectura(), || "la conexión hija de una de solo lectura debía ser de solo lectura".into())?;
    let mut sector = vec![0u8; tam];
    hija.leer(obj, 0, &mut sector).en("disco: LEER por la conexión hija")?;
    hechos.push("la conexión hija lee");
    detalle.push(format!("{}", hechos.join(", ")));
    Ok(dice("pidió por la conexión de solo lectura lo que escribe o vacía", "todo rechazado con SinDerechos sin llegar al disco; ningún sector se escribió"))
}

/// El servicio de disco debe estar suscrito a los eventos de energía: sin eso no
/// sabe cuándo el firmware dejó reiniciado el controlador AHCI (dormir, restaurar
/// una hibernación) y sus pedidos fallarían. Solo lee su informe.
fn energia(e: &Estado, detalle: &mut Vec<String>) -> R {
    let i = lectura(e)?.energia().en("disco: ENERGIA")?;
    detalle.push(format!(
        "suscrito {}; {} suspensiones y {} reanudaciones recibidas; {} veces volvió a tomar sus controladores; {} fallos al reanudar",
        i.suscrito, i.suspensiones, i.reanudaciones, i.retomados, i.fallidos
    ));
    exigir(i.suscrito == 1, || {
        String::from("el servicio de disco no oye los eventos de energía (el proceso no recibió el recurso de energía o la central no arrancó): no volvería a tomar los controladores tras dormir o hibernar")
    })?;
    exigir(i.fallidos == 0, || format!("el servicio de disco falló {} veces al reanudar", i.fallidos))?;
    Ok(dice(
        "pidió al servicio su informe de energía",
        format!("suscrito; {} reanudaciones, {} veces volvió a tomar sus controladores", i.reanudaciones, i.retomados),
    ))
}

fn sin_errores(e: &Estado, detalle: &mut Vec<String>) -> R {
    let c = lectura(e)?;
    let discos = c.listar().en("disco: LISTAR")?;
    let mut problemas = Vec::new();
    for d in discos.iter().filter(|d| d.tipo == tipo_disco::ATA) {
        detalle.push(format!(
            "disco {}: {} órdenes bien, {} errores, {} recuperaciones, {} sectores leídos, {} escritos",
            d.indice, d.comandos, d.errores, d.recuperaciones, d.sectores_leidos, d.sectores_escritos
        ));
        if d.errores != 0 || d.recuperaciones != 0 || d.tiene(bandera::CAIDO) {
            problemas.push(format!("disco {}: {} errores, {} recuperaciones{}", d.indice, d.errores, d.recuperaciones, if d.tiene(bandera::CAIDO) { ", caído" } else { "" }));
        }
        exigir(d.sectores_escritos == 0, || format!("disco {}: se escribieron {} sectores en una sección que solo lee", d.indice, d.sectores_escritos))?;
    }
    for d in &discos {
        let texto = c.errores(d.indice).en("disco: ERRORES")?;
        for linea in texto.lines() {
            detalle.push(format!("  {}", linea));
        }
    }
    exigir(problemas.is_empty(), || format!("{} (el detalle completo salió en pantalla y está arriba)", problemas.join("; ")))?;
    Ok(dice("miró las cuentas de cada disco y pidió sus registros", "ningún error, ninguna recuperación y ningún sector escrito"))
}
