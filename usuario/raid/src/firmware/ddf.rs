//! El formato DDF de SNIA. Un ancla en el último bloque del disco dice dónde están
//! las dos copias de la cabecera, y ella, dónde cada sección. Todo en big endian.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use comun::bloques::AparatoBloques;

use super::{Campos, Disco, Formato, Puesto, Volumen, leer, mal};
use crate::superbloque as sbq;
use crate::{ErrorRaid, Nivel};

const FIRMA_CABECERA: u32 = 0xde11_de11;
const FIRMA_FISICOS: u32 = 0x2222_2222;
const FIRMA_DATOS: u32 = 0x3333_3333;
const FIRMA_VIRTUALES: u32 = 0xdddd_dddd;
const FIRMA_CONFIGURACION: u32 = 0xeeee_eeee;
const FIRMA_MALOS: u32 = 0xabad_b10c;
const LARGO_GUID: usize = 24;
/// Entradas de las tablas de discos y de volúmenes: 64 bytes tras otros 64.
const ENTRADA: usize = 64;
/// Donde empiezan los discos de una configuración.
const REFERENCIAS: usize = 512;
/// Lo más que se lee de una sección.
const MAXIMO_SECCION: u32 = 1024;

/// Estado de un disco: falló, se reconstruye, no está.
const DISCO_INUTIL: u16 = 2 | 4 | 64;
const DISCO_EN_LINEA: u16 = 1;
const CAMBIANDO: u8 = 8;
const INCONSISTENTE: u8 = 16;
/// Los dos bits de iniciado, y el valor de «del todo».
const INICIADO: u8 = 3;
const INICIADO_ENTERO: u8 = 2;

/// La suma, con su propio campo en unos.
fn suma_vale(b: &[u8]) -> bool {
    if b.len() < 8 {
        return false;
    }
    let mut c = !0u32;
    for (i, &x) in b.iter().enumerate() {
        c ^= u32::from(if (4..8).contains(&i) { 0xff } else { x });
        for _ in 0..8 {
            c = c >> 1 ^ if c & 1 != 0 { 0xedb8_8320 } else { 0 };
        }
    }
    !c == Campos(b).b32(4)
}

pub fn reconocer<D: AparatoBloques + ?Sized>(ap: &mut D) -> Result<bool, ErrorRaid> {
    let Some(en) = sbq::sectores(ap).checked_sub(1).filter(|_| ap.tamano_bloque() == 512) else { return Ok(false) };
    let b = leer(ap, 0, en, 1)?;
    Ok(Campos(&b).b32(0) == FIRMA_CABECERA && suma_vale(&b))
}

/// Lo que dice un disco.
struct Leido {
    /// Las entradas de cada sección, tras su cabecera.
    fisicos: Vec<u8>,
    virtuales: Vec<u8>,
    configuraciones: Vec<Vec<u8>>,
    /// La referencia de este disco.
    referencia: u32,
    malos: Vec<(u64, u64)>,
    /// Cuántas referencias caben en una configuración.
    caben: usize,
}

fn cabecera<D: AparatoBloques + ?Sized>(ap: &mut D, disco: usize, ancla: &[u8]) -> Result<(Vec<u8>, u64), ErrorRaid> {
    let total = sbq::sectores(ap);
    let a = Campos(ancla);
    let mut mejor: Option<(Vec<u8>, u64)> = None;
    for (tipo, en) in [(1u8, a.b64(96)), (2, a.b64(104))] {
        if en >= total {
            continue;
        }
        let b = leer(ap, disco, en, 1)?;
        let c = Campos(&b);
        let vale = c.b32(0) == FIRMA_CABECERA && suma_vale(&b) && b[8..40] == ancla[8..40] && b[96..112] == ancla[96..112] && c.u8(112) == tipo;
        if !vale {
            continue;
        }
        // La que quedó abierta es la de una escritura a medias.
        let orden = |c: &Campos<'_>| (c.u8(48) == 0, c.b32(40));
        if mejor.as_ref().is_none_or(|(m, _)| orden(&c) > orden(&Campos(m))) {
            mejor = Some((b, en));
        }
    }
    mejor.ok_or_else(|| mal(disco, String::from("ninguna de las dos cabeceras DDF vale")))
}

fn cargar<D: AparatoBloques + ?Sized>(ap: &mut D, disco: usize) -> Result<Leido, ErrorRaid> {
    let ultimo = sbq::sectores(ap).saturating_sub(1);
    let ancla = leer(ap, disco, ultimo, 1)?;
    let (cab, base) = cabecera(ap, disco, &ancla)?;
    let h = Campos(&cab);
    let mut seccion = |en: usize, que: &str| -> Result<Vec<u8>, ErrorRaid> {
        let (desde, largo) = (h.b32(en), h.b32(en + 4));
        if desde == u32::MAX || largo == 0 || largo > MAXIMO_SECCION {
            return Err(mal(disco, format!("la sección DDF de {} dice medir {} sectores", que, largo)));
        }
        leer(ap, disco, base.saturating_add(u64::from(desde)), largo as usize)
    };
    let firmada = |b: &[u8], firma: u32, que: &str| {
        if Campos(b).b32(0) == firma && suma_vale(b) { Ok(()) } else { Err(mal(disco, format!("la sección DDF de {} no es válida", que))) }
    };
    let fisicos = seccion(200, "discos")?;
    firmada(&fisicos, FIRMA_FISICOS, "discos")?;
    let virtuales = seccion(208, "volúmenes")?;
    firmada(&virtuales, FIRMA_VIRTUALES, "volúmenes")?;
    let datos = seccion(224, "datos del disco")?;
    firmada(&datos, FIRMA_DATOS, "datos del disco")?;
    let config = seccion(216, "configuración")?;
    let registro = usize::from(h.b16(134)) * 512;
    let caben = usize::from(h.b16(136));
    if registro < REFERENCIAS + caben * 12 {
        return Err(mal(disco, format!("un registro DDF de {} bytes no alcanza para {} discos", registro, caben)));
    }
    let configuraciones = config.chunks_exact(registro).filter(|r| Campos(r).b32(0) == FIRMA_CONFIGURACION && suma_vale(r)).map(Vec::from).collect();
    // La lista de malos es opcional.
    let mut malos = Vec::new();
    if h.b32(232) != u32::MAX && h.b32(236) != 0 && h.b32(236) != u32::MAX {
        let b = seccion(232, "bloques malos")?;
        let c = Campos(&b);
        if c.b32(0) == FIRMA_MALOS {
            firmada(&b, FIRMA_MALOS, "bloques malos")?;
            let cuantas = (c.b32(8) as usize).min((b.len() - 32) / 16);
            malos = (0..cuantas).map(|i| (c.b64(32 + i * 16), u64::from(c.b16(32 + i * 16 + 12)))).collect();
        }
    }
    Ok(Leido { fisicos, virtuales, configuraciones, referencia: Campos(&datos).b32(32), malos, caben })
}

/// La entrada de 64 bytes que cumple `cual`.
fn entrada(tabla: &[u8], cual: impl Fn(&[u8]) -> bool) -> Option<&[u8]> {
    tabla.get(ENTRADA..)?.chunks_exact(ENTRADA).find(|e| cual(e))
}

/// Nivel y disposición md, y cuántos lugares tiene el volumen entero.
fn forma(c: &Campos<'_>, nombre: &str) -> Result<(Nivel, u32, usize), ErrorRaid> {
    let (n, primario, variante) = (usize::from(c.b16(64)), c.u8(67), c.u8(68));
    let (grupos, secundario) = (usize::from(c.u8(69)), c.u8(71));
    let nivel = match (primario, variante, n) {
        // Espejos en franja: cada disco solo trae la configuración de su espejo.
        (1, 0, 2) if grupos > 1 && secundario == 0 => return Ok((Nivel::Raid10, 0x102, 2 * grupos)),
        (1, 1, 3) if grupos > 1 && secundario == 0 => return Ok((Nivel::Raid10, 0x103, 3 * grupos)),
        _ if grupos > 1 => None,
        (0x00, 0, _) => Some((Nivel::Raid0, 0)),
        (0x1f, _, _) => Some((Nivel::Lineal, 0)),
        (0x01, 0, 2) | (0x01, 1, 3) => Some((Nivel::Raid1, 0)),
        (0x11, 0, _) => Some((Nivel::Raid10, 0x102)),
        (0x04, 1, _) => Some((Nivel::Raid4, 0)),
        (0x05, 0, _) => Some((Nivel::Raid5, 1)),
        (0x05, 2, _) => Some((Nivel::Raid5, 0)),
        (0x05, 3, _) => Some((Nivel::Raid5, 2)),
        _ => None,
    };
    nivel.map(|(v, d)| (v, d, n)).ok_or_else(|| {
        ErrorRaid::NoSoportado(format!("«{}» es de nivel DDF {:#04x}/{} con {} discos y {} grupos de nivel {}", nombre, primario, variante, n, grupos, secundario))
    })
}

pub fn volumenes<D: AparatoBloques + ?Sized>(discos: &mut [Disco<D>]) -> Result<Vec<Volumen>, ErrorRaid> {
    let mut leidos = Vec::new();
    for (i, d) in discos.iter_mut().enumerate() {
        leidos.push(cargar(&mut *d.ap, i)?);
    }
    let mut guids: Vec<[u8; LARGO_GUID]> = Vec::new();
    for r in leidos.iter().flat_map(|l| &l.configuraciones) {
        let g = Campos(r).bytes(8);
        if !guids.contains(&g) {
            guids.push(g);
        }
    }
    guids.iter().map(|g| volumen(&leidos, g)).collect()
}

fn volumen(leidos: &[Leido], guid: &[u8; LARGO_GUID]) -> Result<Volumen, ErrorRaid> {
    // Las configuraciones de este volumen: disco dado y registro.
    let suyas: Vec<(usize, &Vec<u8>)> = leidos
        .iter()
        .enumerate()
        .flat_map(|(i, l)| l.configuraciones.iter().map(move |r| (i, r)))
        .filter(|(_, r)| r[8..8 + LARGO_GUID] == guid[..])
        .collect();
    let secuencia = |r: &[u8]| Campos(r).b32(36);
    let Some(&(manda, registro)) = suyas.iter().max_by_key(|(_, r)| secuencia(r)) else {
        return Err(ErrorRaid::NoArma(String::from("un volumen DDF sin configuración")));
    };
    let c = Campos(registro);
    let virtual_ = entrada(&leidos[manda].virtuales, |e| e[..LARGO_GUID] == guid[..]);
    let (nombre, estado, iniciado) = virtual_.map_or((String::new(), 0, 0), |e| (Campos(e).texto(48, 16), e[32], e[33]));
    if estado & CAMBIANDO != 0 {
        return Err(ErrorRaid::NoSoportado(format!("«{}» está a mitad de un cambio de forma", nombre)));
    }
    let (nivel, disposicion, lugares) = forma(&c, &nombre)?;
    let por_grupo = usize::from(c.b16(64));
    if por_grupo == 0 || por_grupo > leidos[manda].caben {
        return Err(ErrorRaid::NoArma(format!("«{}» dice tener {} discos por grupo", nombre, por_grupo)));
    }
    let mut puestos: Vec<Puesto> = (0..lugares)
        .map(|_| Puesto { disco: None, falta: String::from("no se dio su disco"), desde: 0, sectores: c.b64(72), malos: Vec::new() })
        .collect();
    for &(i, r) in &suyas {
        let (x, l) = (Campos(r), &leidos[i]);
        let grupo = if usize::from(c.u8(69)) > 1 { usize::from(x.u8(70)) } else { 0 };
        let Some(k) = (0..por_grupo).find(|k| x.b32(REFERENCIAS + 4 * k) == l.referencia) else { continue };
        let Some(p) = puestos.get_mut(grupo * por_grupo + k) else { continue };
        let estado = entrada(&leidos[manda].fisicos, |e| Campos(e).b32(LARGO_GUID) == l.referencia).map_or(0, |e| Campos(e).b16(30));
        if secuencia(r) != secuencia(registro) || r[64..88] != registro[64..88] && nivel != Nivel::Lineal && c.u8(69) <= 1 {
            p.falta = format!("el disco {} está atrasado: va en {} y el volumen en {}", i, secuencia(r), secuencia(registro));
        } else if estado & DISCO_INUTIL != 0 || estado & DISCO_EN_LINEA == 0 {
            p.falta = format!("el firmware da el disco {} por fallido, ausente o a medio reconstruir (estado {:#06x})", i, estado);
        } else if p.disco.is_some() {
            return Err(ErrorRaid::NoArma(format!("«{}»: dos discos dicen ocupar el mismo lugar", nombre)));
        } else {
            p.desde = x.b64(REFERENCIAS + 4 * l.caben + 8 * k);
            p.sectores = x.b64(72);
            let fin = p.desde.saturating_add(p.sectores);
            p.malos = l.malos.iter().copied().filter(|m| m.0 < fin && p.desde < m.0.saturating_add(m.1)).collect();
            p.disco = Some(i);
        }
    }
    let trozo = 1u64.checked_shl(u32::from(c.u8(66))).unwrap_or(0);
    let chico = puestos.iter().map(|p| p.sectores).min().unwrap_or(0);
    let enteras = chico / trozo.max(1) * trozo;
    let n = lugares as u64;
    let caben = match nivel {
        Nivel::Raid1 => chico,
        Nivel::Raid4 | Nivel::Raid5 => enteras.saturating_mul(n - 1),
        Nivel::Raid10 => (enteras / trozo.max(1)).saturating_mul(n) / u64::from(disposicion & 0xff) * trozo,
        Nivel::Lineal => puestos.iter().fold(0, |s: u64, p| s.saturating_add(p.sectores)),
        _ => enteras.saturating_mul(n),
    };
    // El tamaño del registro es el del grupo, no el del volumen.
    let sectores = if c.u8(69) > 1 { caben } else { c.b64(80).min(caben) };
    let mut uuid = [0u8; 16];
    for (i, b) in guid.iter().enumerate() {
        uuid[i % 16] ^= b;
    }
    Ok(Volumen {
        formato: Formato::Ddf,
        nombre,
        uuid,
        nivel,
        disposicion,
        trozo: if matches!(nivel, Nivel::Raid1 | Nivel::Lineal) { 0 } else { trozo },
        sectores,
        sucio: estado & INCONSISTENTE != 0 || iniciado & INICIADO != INICIADO_ENTERO,
        puestos,
    })
}
