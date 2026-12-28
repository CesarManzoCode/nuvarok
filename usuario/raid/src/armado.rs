//! Crear un conjunto nuevo y armar uno a partir de sus miembros.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca::llamada;
use comun::bloques::AparatoBloques;

use crate::conjunto::{Comprobacion, Conjunto};
use crate::geometria::{Geometria, RAID0_ALTERNA};
use crate::mapabits::{self, Mapa};
use crate::miembro::Miembro;
use crate::superbloque::{self as sbq, Super};
use crate::{CopiasRaid10, ErrorRaid, Nivel, Opciones, OpcionesArmar, Version};

/// Sectores de la lista de sectores malos.
const SECTORES_MALOS: u64 = 8;
/// Tramo mínimo de un bit del mapa cuando lo elige la pieza (1 MiB).
const TROZO_MAPA_MINIMO: u64 = 2048;

pub(crate) fn azar(destino: &mut [u8]) -> Result<(), ErrorRaid> {
    llamada::azar_obtener(destino).map_err(|e| ErrorRaid::Argumento(format!("no se pudo sacar un identificador al azar: {:?}", e)))
}

/// Un UUID de versión 4.
pub(crate) fn uuid_nuevo() -> Result<[u8; 16], ErrorRaid> {
    let mut u = [0u8; 16];
    azar(&mut u)?;
    u[6] = u[6] & 0x0f | 0x40;
    u[8] = u[8] & 0x3f | 0x80;
    Ok(u)
}

/// Dónde va cada cosa en un miembro nuevo.
struct Disposicion {
    super_sector: u64,
    datos_desde: u64,
    datos_sectores: u64,
    /// Relativos al superbloque.
    mapa_desde: i32,
    malos_desde: i32,
}

fn disponer(version: Version, total: u64, mapa: u64, alinear: u64, bsec: u64) -> Option<Disposicion> {
    let super_sector = sbq::lugar(version, total)?;
    let (datos_desde, fin, mapa_desde, malos_desde) = match version {
        // Superbloque al final: mapa y lista de malos delante de él.
        Version::V1_0 => (0, super_sector.checked_sub(mapa + SECTORES_MALOS)?, -((mapa + SECTORES_MALOS) as i64), -(SECTORES_MALOS as i64)),
        _ => {
            let ocupado = super_sector + 8 + mapa + SECTORES_MALOS;
            (ocupado.next_multiple_of(alinear), total, 8, 8 + mapa as i64)
        }
    };
    let datos_sectores = fin.checked_sub(datos_desde)? / bsec * bsec;
    (datos_sectores > 0).then_some(Disposicion { super_sector, datos_desde, datos_sectores, mapa_desde: mapa_desde as i32, malos_desde: malos_desde as i32 })
}

/// Borra superbloques md que hayan quedado en los otros lugares posibles.
pub(crate) fn borrar_viejos<D: AparatoBloques + ?Sized>(ap: &mut D, queda: u64, miembro: usize) -> Result<(), ErrorRaid> {
    let total = sbq::sectores(ap);
    for version in [Version::V1_0, Version::V1_1, Version::V1_2] {
        let Some(en) = sbq::lugar(version, total).filter(|&en| en != queda && en + 8 <= total) else { continue };
        let mut sb = Super::vacio();
        let fallo = |operacion, causa| ErrorRaid::Miembro { miembro, sector: en, operacion, causa };
        sbq::leer_sectores(ap, en, &mut sb.0).map_err(|e| fallo("leer", e))?;
        if sb.u32(sbq::MAGIA) == sbq::MAGIA_MD {
            sbq::escribir_sectores(ap, en, &Super::vacio().0).map_err(|e| fallo("borrar un superbloque viejo", e))?;
        }
    }
    Ok(())
}

/// Tramo por bit, en sectores, para cubrir `espacio` en `area` sectores.
fn trozo_mapa(espacio: u64, area: u64, pedido: u64) -> Result<u64, ErrorRaid> {
    let caben = mapabits::caben(area);
    let trozo = if pedido == 0 {
        espacio.div_ceil(caben).next_power_of_two().max(TROZO_MAPA_MINIMO)
    } else {
        pedido / 512
    };
    if trozo < 8 || !trozo.is_power_of_two() || trozo > u64::from(u32::MAX / 512) || espacio.div_ceil(trozo) > caben {
        return Err(ErrorRaid::Argumento(format!("un bit del mapa por cada {} bytes no sirve para {} sectores en {} de área", trozo * 512, espacio, area)));
    }
    Ok(trozo)
}

fn disposicion_md(o: &Opciones) -> u32 {
    match o.nivel {
        Nivel::Raid5 | Nivel::Raid6 => o.disposicion as u32,
        Nivel::Raid10 => match o.copias {
            CopiasRaid10::Cercanas(n) => 0x100 | u32::from(n),
            CopiasRaid10::Lejanas(n) => u32::from(n) << 8 | 1,
            CopiasRaid10::Desplazadas(n) => 0x1_0000 | u32::from(n) << 8 | 1,
        },
        Nivel::Raid0 => RAID0_ALTERNA,
        _ => 0,
    }
}

/// Crea un conjunto sobre `miembros` (en el orden de sus lugares), con
/// `repuestos` aparte. Lo que hubiera en ellos se pierde.
pub fn crear<D: AparatoBloques + ?Sized>(miembros: Vec<Box<D>>, repuestos: Vec<Box<D>>, opciones: &Opciones) -> Result<Conjunto<D>, ErrorRaid> {
    let nivel = opciones.nivel;
    let lugares = miembros.len() as u32;
    let todos = miembros.len() + repuestos.len();
    if miembros.is_empty() || todos > sbq::MAX_NUMEROS as usize {
        return Err(ErrorRaid::Argumento(format!("un conjunto lleva de 1 a {} miembros, no {}", sbq::MAX_NUMEROS, todos)));
    }
    if !nivel.redundante() && !repuestos.is_empty() {
        return Err(ErrorRaid::Argumento(format!("{:?} no tiene redundancia: no admite repuestos", nivel)));
    }
    if opciones.nombre.len() > 32 {
        return Err(ErrorRaid::Argumento(String::from("el nombre del conjunto pasa de 32 bytes")));
    }
    let aparatos: Vec<Box<D>> = miembros.into_iter().chain(repuestos).collect();
    let mut bs = 512;
    for (i, ap) in aparatos.iter().enumerate() {
        sbq::comprobar_aparato(&**ap, i)?;
        if ap.solo_lectura() {
            return Err(ErrorRaid::Argumento(format!("el aparato {} es de solo lectura", i)));
        }
        bs = bs.max(ap.tamano_bloque());
    }
    let bsec = bs as u64 / 512;
    let trozo = match nivel {
        Nivel::Raid1 | Nivel::Lineal => 0,
        _ => u64::from(opciones.trozo) / 512,
    };
    if trozo > 0 && (!opciones.trozo.is_power_of_two() || opciones.trozo < 4096) {
        return Err(ErrorRaid::Argumento(format!("la franja de {} bytes no es una potencia de dos de al menos 4096", opciones.trozo)));
    }

    let con_mapa = nivel.redundante() && opciones.mapa_de_bits;
    let mut disposiciones = Vec::with_capacity(aparatos.len());
    // Todos comparten el lugar del mapa: su tamaño lo manda el más chico.
    let chico = aparatos.iter().map(|a| sbq::sectores(&**a)).min().unwrap_or(0);
    let area = match (con_mapa, chico >= 1 << 17) {
        (false, _) => 0,
        (true, true) => 128,
        (true, false) => 8,
    };
    for (i, ap) in aparatos.iter().enumerate() {
        let total = sbq::sectores(&**ap);
        let mut alinear = trozo.max(8);
        if total >= 1 << 20 {
            alinear = alinear.max(2048);
        }
        let d = disponer(opciones.version, total, area, alinear, bsec)
            .ok_or_else(|| ErrorRaid::Argumento(format!("el aparato {} ({} sectores) es chico para el conjunto", i, total)))?;
        disposiciones.push(d);
    }
    let areas: Vec<u64> = disposiciones[..lugares as usize].iter().map(|d| d.datos_sectores).collect();
    let mut tamano = 0;
    if nivel.redundante() {
        let paso = trozo.max(8).max(bsec);
        tamano = areas.iter().copied().min().unwrap_or(0) / paso * paso;
    }
    let disposicion = disposicion_md(opciones);
    let geo = Geometria::nueva(nivel, disposicion, trozo, lugares, tamano, &areas).map_err(ErrorRaid::Argumento)?;
    for (i, d) in disposiciones.iter().enumerate().skip(lugares as usize) {
        if d.datos_sectores < geo.dev {
            return Err(ErrorRaid::Argumento(format!("el repuesto {} tiene {} sectores de datos y hacen falta {}", i, d.datos_sectores, geo.dev)));
        }
    }

    let uuid = uuid_nuevo()?;
    let limpio = !nivel.redundante() || opciones.dar_por_limpio;
    let espacio = geo.espacio_sinc();
    let mapa = if con_mapa {
        let trozo = trozo_mapa(espacio, area, opciones.trozo_mapa)?;
        let mut m = Mapa::nuevo(uuid, espacio, trozo, disposiciones[0].mapa_desde, area);
        if !limpio {
            m.marcar(0, espacio);
        }
        Some(m)
    } else {
        None
    };
    let ahora = llamada::reloj_pared().unwrap_or(0).max(0) as u64;
    let creado = (ahora / 1_000_000_000) & 0xff_ffff_ffff | (ahora % 1_000_000_000 / 1000) << 40;
    let zonas_distintas = nivel == Nivel::Raid0 && areas.iter().any(|a| a / trozo != areas[0] / trozo);

    let mut lista = Vec::with_capacity(aparatos.len());
    for (i, (mut ap, d)) in aparatos.into_iter().zip(disposiciones).enumerate() {
        borrar_viejos(&mut *ap, d.super_sector, i)?;
        let mut sb = Super::vacio();
        sb.poner32(sbq::MAGIA, sbq::MAGIA_MD);
        sb.poner32(sbq::MAYOR, 1);
        sb.0[sbq::UUID..sbq::UUID + 16].copy_from_slice(&uuid);
        sb.0[sbq::NOMBRE..sbq::NOMBRE + opciones.nombre.len()].copy_from_slice(opciones.nombre.as_bytes());
        sb.poner64(sbq::CREADO, creado);
        sb.poner32(sbq::NIVEL, nivel.codigo());
        sb.poner32(sbq::DISPOSICION, disposicion);
        sb.poner32(sbq::TROZO, trozo as u32);
        if zonas_distintas {
            sb.poner32(sbq::RASGOS, sbq::RASGO_DISPOSICION_RAID0);
        } else if nivel == Nivel::Raid0 {
            sb.poner32(sbq::DISPOSICION, 0);
        }
        sb.poner64(sbq::SUPER_SECTOR, d.super_sector);
        sb.poner32(sbq::NUMERO, i as u32);
        sb.0[sbq::UUID_MIEMBRO..sbq::UUID_MIEMBRO + 16].copy_from_slice(&uuid_nuevo()?);
        sb.poner16(sbq::MALOS_SECTORES, SECTORES_MALOS as u16);
        sb.poner32(sbq::MALOS_DESDE, d.malos_desde as u32);
        lista.push(Some(Miembro {
            ap,
            sb,
            version: opciones.version,
            numero: i as u32,
            lugar: (i < lugares as usize).then_some(i as u32),
            hasta: None,
            fallido: None,
            super_sector: d.super_sector,
            datos_desde: d.datos_desde,
            datos_sectores: d.datos_sectores,
            malos: Vec::new(),
            // La lista vacía también hay que escribirla.
            malos_tope: 0,
            malos_sucios: true,
            corregidas: 0,
        }));
    }
    let pendiente = (!limpio).then_some(0);
    let mut c = Conjunto {
        miembros: lista,
        geo,
        uuid,
        tamano,
        eventos: 0,
        bsec,
        solo_lectura: false,
        externo: None,
        sucio: false,
        pendiente,
        por_sincronizar: pendiente.and(mapa.clone()),
        mapa,
        comprobacion: None,
        meta_pendiente: false,
        sin_guardar: 0,
        avisos: Vec::new(),
        ultimo_error: None,
    };
    c.guardar()?;
    Ok(c)
}

/// Sectores reservados para el mapa que está a `desde` del superbloque.
fn area_del_mapa<D: AparatoBloques + ?Sized>(m: &Miembro<D>, desde: i32) -> u64 {
    let malos = m.sb.u32(sbq::MALOS_DESDE) as i32;
    let Some(mapa) = m.super_sector.checked_add_signed(i64::from(desde)) else { return 0 };
    if desde > 0 {
        let fin = if m.datos_desde > mapa { m.datos_desde } else { sbq::sectores(&*m.ap) };
        let hasta_datos = fin.saturating_sub(mapa);
        if malos > desde { hasta_datos.min((malos - desde) as u64) } else { hasta_datos }
    } else {
        let tope = if malos < 0 && malos > desde { malos } else { 0 };
        (i64::from(tope) - i64::from(desde)).max(0) as u64
    }
}

/// Lee el mapa de un miembro; `None` si no tiene uno válido y al día.
fn leer_mapa<D: AparatoBloques + ?Sized>(m: &mut Miembro<D>, desde: i32, uuid: &[u8; 16], espacio: u64, eventos: u64) -> Option<(Mapa, Vec<u8>)> {
    let area = area_del_mapa(m, desde);
    let en = m.super_sector.checked_add_signed(i64::from(desde))?;
    let mut primera = vec![0u8; mapabits::PAGINA];
    sbq::leer_sectores(&mut *m.ap, en, &mut primera).ok()?;
    let mapa = Mapa::interpretar(&primera, uuid, espacio, desde, area)?;
    if mapa.eventos() < eventos {
        return None;
    }
    let mut imagen = vec![0u8; mapa.largo().next_multiple_of(m.ap.tamano_bloque())];
    sbq::leer_sectores(&mut *m.ap, en, &mut imagen).ok()?;
    Some((mapa, imagen))
}

/// Arma un conjunto con los miembros dados (todos los que haya, repuestos
/// incluidos, en cualquier orden).
pub fn armar<D: AparatoBloques + ?Sized>(miembros: Vec<Box<D>>, opciones: &OpcionesArmar) -> Result<Conjunto<D>, ErrorRaid> {
    let mut leidos = Vec::with_capacity(miembros.len());
    for (i, mut ap) in miembros.into_iter().enumerate() {
        let sb = sbq::buscar(&mut *ap, i);
        leidos.push((ap, sb));
    }
    let buenos = || leidos.iter().filter_map(|(_, r)| r.as_ref().ok().and_then(|s| s.as_ref()));
    let Some(primero) = buenos().next().map(|(_, s)| s.clone()) else {
        let causas: Vec<String> = leidos
            .iter()
            .enumerate()
            .map(|(i, (_, r))| match r {
                Err(e) => format!("{}", e),
                _ => format!("el miembro {} no tiene superbloque md", i),
            })
            .collect();
        return Err(ErrorRaid::NoArma(if causas.is_empty() { String::from("no se dio ningún aparato") } else { causas.join("; ") }));
    };
    let uuid = primero.uuid(sbq::UUID);
    if buenos().any(|(_, s)| s.uuid(sbq::UUID) != uuid) {
        let quienes: Vec<String> = buenos().map(|(_, s)| format!("«{}» {:02x?}", s.nombre(), &s.uuid(sbq::UUID)[..4])).collect();
        return Err(ErrorRaid::NoArma(format!("hay miembros de conjuntos distintos: {}", quienes.join(", "))));
    }
    // El más al día de los que ocupan un lugar manda.
    let activo = |s: &Super| u32::from(s.papel(s.u32(sbq::NUMERO))) < s.u32(sbq::LUGARES);
    let manda = buenos().map(|(_, s)| s).max_by_key(|s| (activo(s), s.u64(sbq::EVENTOS))).cloned().unwrap_or(primero);
    let eventos = manda.u64(sbq::EVENTOS);
    let rasgos = manda.u32(sbq::RASGOS);
    for (rasgo, que) in [
        (sbq::RASGO_REMODELANDO, "una remodelación a medias"),
        (sbq::RASGO_DIARIO, "un aparato de diario"),
        (sbq::RASGO_PPL, "un registro parcial de paridad (PPL)"),
        (sbq::RASGO_AGRUPADO, "un mapa de bits en grupo (cluster)"),
    ] {
        if rasgos & rasgo != 0 {
            return Err(ErrorRaid::NoSoportado(format!("el conjunto tiene {}", que)));
        }
    }
    let nivel = Nivel::de_codigo(manda.u32(sbq::NIVEL)).ok_or_else(|| ErrorRaid::NoArma(String::from("nivel desconocido")))?;
    let lugares = manda.u32(sbq::LUGARES);
    let (trozo, tamano) = (u64::from(manda.u32(sbq::TROZO)), manda.u64(sbq::TAMANO));
    let disposicion = if nivel == Nivel::Raid0 && rasgos & sbq::RASGO_DISPOSICION_RAID0 == 0 { 0 } else { manda.u32(sbq::DISPOSICION) };
    if lugares == 0 || lugares > sbq::MAX_NUMEROS {
        return Err(ErrorRaid::NoArma(format!("el superbloque dice {} lugares", lugares)));
    }

    let mut lista: Vec<Miembro<D>> = Vec::with_capacity(leidos.len());
    let mut bs = 512;
    for (ap, r) in leidos {
        bs = bs.max(ap.tamano_bloque());
        let (version, sb, motivo) = match r {
            Ok(Some((v, s))) => (v, s, None),
            Ok(None) => (Version::V1_2, Super::vacio(), Some(String::from("no tiene superbloque md"))),
            Err(e) => (Version::V1_2, Super::vacio(), Some(format!("{}", e))),
        };
        let numero = sb.u32(sbq::NUMERO);
        let mut m = Miembro {
            ap,
            numero,
            lugar: None,
            hasta: None,
            fallido: motivo,
            super_sector: sb.u64(sbq::SUPER_SECTOR),
            datos_desde: sb.u64(sbq::DATOS_DESDE),
            datos_sectores: sb.u64(sbq::DATOS_SECTORES),
            malos: Vec::new(),
            malos_tope: 0,
            malos_sucios: false,
            corregidas: sb.u32(sbq::CORREGIDAS),
            version,
            sb,
        };
        if m.fallido.is_none() {
            let propios = m.sb.u64(sbq::EVENTOS);
            let papel = manda.papel(numero);
            if (m.sb.u32(sbq::NIVEL), m.sb.u32(sbq::DISPOSICION), m.sb.u32(sbq::TROZO)) != (manda.u32(sbq::NIVEL), manda.u32(sbq::DISPOSICION), manda.u32(sbq::TROZO)) {
                m.fallido = Some(String::from("su superbloque describe otra disposición"));
            } else if m.sb.u32(sbq::RASGOS) & sbq::RASGO_REEMPLAZO != 0 {
                m.fallido = Some(String::from("es la copia a medias de un reemplazo"));
            } else if papel == sbq::PAPEL_FALLIDO {
                m.fallido = Some(format!("los demás lo dieron por fallido (sus eventos: {}; los del conjunto: {})", propios, eventos));
            } else if u32::from(papel) < lugares {
                if propios + 1 < eventos {
                    m.fallido = Some(format!("está atrasado: sus eventos son {} y el conjunto va en {}", propios, eventos));
                } else {
                    m.lugar = Some(u32::from(papel));
                    if m.sb.papel(numero) != papel {
                        // Se enteraron los demás de que entraba y él no: sus
                        // datos no valen todavía.
                        m.hasta = Some(0);
                    } else if m.sb.u32(sbq::RASGOS) & sbq::RASGO_RECUPERANDO != 0 {
                        m.hasta = Some(m.sb.u64(sbq::RECUPERADO));
                    }
                }
            }
        }
        if m.fallido.is_none() && m.sb.u32(sbq::RASGOS) & sbq::RASGO_MALOS != 0 {
            if let Err(e) = m.cargar_malos() {
                m.fallido = Some(format!("no se pudo leer su lista de sectores malos: {:?}", e));
            }
        }
        lista.push(m);
    }
    let bsec = bs as u64 / 512;

    // Dos en el mismo lugar (o el mismo número): queda el más al día.
    for i in 0..lista.len() {
        for j in 0..lista.len() {
            let (a, b) = (&lista[i], &lista[j]);
            let chocan = i != j && a.fallido.is_none() && b.fallido.is_none() && (a.lugar.is_some() && a.lugar == b.lugar || a.numero == b.numero);
            if chocan && (a.sb.u64(sbq::EVENTOS), j) >= (b.sb.u64(sbq::EVENTOS), i) {
                let numero = a.numero;
                lista[j].fallido = Some(format!("repite el lugar o el número {} de otro miembro", numero));
            }
        }
    }

    let mut areas = vec![0u64; lugares as usize];
    for m in lista.iter().filter(|m| m.presente()) {
        if let Some(l) = m.lugar {
            areas[l as usize] = m.datos_sectores;
        }
    }
    let vacios: Vec<u32> = (0..lugares).filter(|&l| !lista.iter().any(|m| m.presente() && m.lugar == Some(l))).collect();
    if !nivel.redundante() && !vacios.is_empty() {
        return Err(ErrorRaid::NoArma(format!("{:?} necesita todos sus miembros y faltan los de los lugares {:?}", nivel, vacios)));
    }
    let geo = Geometria::nueva(nivel, disposicion, trozo, lugares, tamano, &areas).map_err(ErrorRaid::NoArma)?;
    for m in lista.iter_mut().filter(|m| m.presente()) {
        if m.datos_sectores < geo.dev {
            m.fallido = Some(format!("su área de datos ({} sectores) es menor que lo que usa el conjunto ({})", m.datos_sectores, geo.dev));
        } else if m.datos_desde % bsec != 0 {
            return Err(ErrorRaid::NoArma(format!("los datos empiezan en el sector {}, que no está alineado a bloques de {} bytes", m.datos_desde, bs)));
        }
    }

    let motivos = |lista: &[Miembro<D>]| -> String {
        lista.iter().enumerate().filter_map(|(i, m)| m.fallido.as_ref().map(|t| format!("; miembro {}: {}", i, t))).collect()
    };
    let mut c = Conjunto {
        miembros: lista.into_iter().map(Some).collect(),
        geo,
        uuid,
        tamano,
        eventos,
        bsec,
        solo_lectura: opciones.solo_lectura,
        externo: None,
        sucio: false,
        pendiente: None,
        por_sincronizar: None,
        mapa: None,
        comprobacion: None,
        meta_pendiente: false,
        sin_guardar: 0,
        avisos: Vec::new(),
        ultimo_error: None,
    };
    c.solo_lectura |= c.miembros.iter().flatten().any(|m| m.presente() && m.ap.solo_lectura());

    let faltan: Vec<u32> = (0..lugares).filter(|&l| c.en_lugar(l).is_none()).collect();
    let sin_al_dia = c.sin_al_dia(None);
    if !c.geo.recuperable(&sin_al_dia) {
        let lista: Vec<Miembro<D>> = c.miembros.into_iter().flatten().collect();
        return Err(ErrorRaid::NoArma(format!("los miembros que hay no alcanzan para leer los datos: faltan los lugares {:?}{}", faltan, motivos(&lista))));
    }
    if !faltan.is_empty() && !opciones.degradado {
        return Err(ErrorRaid::Degradado { faltan });
    }

    let espacio = c.geo.espacio_sinc();
    let sincronizado = c
        .miembros
        .iter()
        .flatten()
        .filter(|m| m.al_dia() && m.sb.u64(sbq::EVENTOS) == eventos)
        .map(|m| m.sb.u64(sbq::SINCRONIZADO))
        .min()
        .unwrap_or_else(|| manda.u64(sbq::SINCRONIZADO));
    if nivel.redundante() && sincronizado != u64::MAX {
        if c.geo.hay_hueco(&sin_al_dia) && !opciones.forzar_sucio {
            let faltan = (0..lugares).filter(|&l| sin_al_dia[l as usize]).collect();
            return Err(ErrorRaid::SucioDegradado { faltan });
        }
        c.pendiente = Some(sincronizado.min(espacio));
    }

    if nivel.redundante() && rasgos & sbq::RASGO_MAPA != 0 {
        let desde = manda.u32(sbq::MAPA) as i32;
        let mut mapa: Option<Mapa> = None;
        let mut punto = None;
        for i in c.indices(|m| m.al_dia()) {
            let Some((leido, imagen)) = leer_mapa(c.miembro(i), desde, &uuid, espacio, eventos) else { continue };
            punto = punto.or(leido.punto());
            match &mut mapa {
                None => {
                    let mut primero = leido;
                    primero.sumar(&imagen);
                    mapa = Some(primero);
                }
                Some(m) if m.trozo == leido.trozo => m.sumar(&imagen),
                Some(_) => {}
            }
        }
        if mapa.is_none() {
            // Sin un mapa que valga no se sabe qué quedó a medias: todo.
            let area = c.miembros.iter().flatten().filter(|m| m.al_dia()).map(|m| area_del_mapa(m, desde)).min().unwrap_or(0).min(256);
            if area > 0 {
                let mut m = Mapa::nuevo(uuid, espacio, trozo_mapa(espacio, area, 0)?, desde, area);
                if c.pendiente.is_some() {
                    m.marcar(0, espacio);
                }
                mapa = Some(m);
            } else {
                return Err(ErrorRaid::NoArma(String::from("el superbloque dice tener mapa de bits y no hay sitio para él")));
            }
        }
        c.por_sincronizar = c.pendiente.and(mapa.clone());
        if c.pendiente.is_none() && !c.degradado() {
            c.comprobacion = punto.map(|(en, diferencias, reparar)| Comprobacion { en, diferencias, reparar });
        }
        c.mapa = mapa;
    }

    let fuera: Vec<(usize, String)> = c.miembros.iter().enumerate().filter_map(|(i, m)| Some((i, m.as_ref()?.fallido.clone()?))).collect();
    let desparejos = c.miembros.iter().flatten().any(|m| m.fallido.is_none() && m.sb.u64(sbq::EVENTOS) != eventos);
    let hay_fuera = !fuera.is_empty();
    for (i, motivo) in fuera {
        c.avisar(format!("el miembro {} no entró: {}", i, motivo));
    }
    // Quien quedó fuera tiene que constar en los demás antes de escribir nada.
    if hay_fuera || desparejos || !faltan.is_empty() {
        c.guardar()?;
    }
    Ok(c)
}
