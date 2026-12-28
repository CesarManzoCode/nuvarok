//! El microcódigo de cada chip: qué archivos lleva y en qué piezas, con qué
//! número y en qué orden se le entregan al PSP. Los números y el orden son los
//! de AMD (I-123).

use super::perfil::{Carga, Gen, Perfil};
use crate::gpu::microcodigo::Archivo;
use crate::interfaz::{Falla, Microcodigo, R};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Un archivo que el chip necesita.
pub struct Pedido {
    /// Con qué nombre lo conoce `motor`.
    pub papel: &'static str,
    /// Archivos que sirven, por orden de preferencia, sin carpeta ni extensión.
    pub archivos: Vec<String>,
    /// Sin él no arranca nada; los demás solo se anotan.
    pub preciso: bool,
}

fn prefijo_gc(p: &Perfil) -> R<String> {
    Ok(String::from(match p.gc {
        (9, 0, 1) => "vega10",
        (9, 2, 1) => "vega12",
        (9, 4, 0) => "vega20",
        (9, 1, 0) if p.picasso() => "picasso",
        (9, 1, 0) => "raven",
        (9, 2, 2) => "raven2",
        (10, 1, 10) => "navi10",
        (10, 1, 1) => "navi14",
        (10, 1, 2) => "navi12",
        (10, 3, 0) => "sienna_cichlid",
        (10, 3, 1) => "vangogh",
        (10, 3, 2) => "navy_flounder",
        (10, 3, 3) => "yellow_carp",
        (10, 3, 4) => "dimgrey_cavefish",
        (10, 3, 5) => "beige_goby",
        (10, 3, 6) => "gc_10_3_6",
        (10, 3, 7) => "gc_10_3_7",
        (a @ 11..=12, b, c) => return Ok(format!("gc_{a}_{b}_{c}")),
        v => return Err(Falla::nueva(format!("no soportado: no se sabe qué microcódigo lleva el motor gráfico {v:?}"))),
    }))
}

fn archivo_sdma(p: &Perfil, gc: &str) -> String {
    match p.gc {
        (10, 3, 6) => String::from("sdma_5_2_6"),
        (10, 3, 7) => String::from("sdma_5_2_7"),
        (11.., _, _) => format!("sdma_{}_{}_{}", p.sdma.0, p.sdma.1, p.sdma.2),
        _ => format!("{gc}_sdma"),
    }
}

fn prefijo_psp(p: &Perfil, gc: &str) -> String {
    match p.mp0 {
        (13, 0, 1 | 3) => String::from("yellow_carp"),
        (13.., _, _) => format!("psp_{}_{}_{}", p.mp0.0, p.mp0.1, p.mp0.2),
        _ => String::from(gc),
    }
}

/// El del procesador de energía de una tarjeta; en las integradas lo pone el
/// firmware de la máquina.
fn archivo_smc(p: &Perfil, gc: &str) -> String {
    match p.mp1 {
        (13.., _, _) => format!("smu_{}_{}_{}", p.mp1.0, p.mp1.1, p.mp1.2),
        _ if p.aparato == 0x687f && matches!(p.revision, 0xc0 | 0xc1 | 0xc3) => String::from("vega10_acg_smc"),
        _ => format!("{gc}_smc"),
    }
}

/// Los archivos del chip.
pub fn archivos(p: &Perfil) -> R<Vec<Pedido>> {
    let gc = prefijo_gc(p)?;
    // Dos tarjetas con microcódigo firmado aparte.
    let aparte = match (p.aparato, p.revision) {
        (0x744b, 0x00) | (0x7551, 0xc8) => "_kicker",
        _ => "",
    };
    // Las Navi 14 profesionales, al revés que las 0x7340 con revisión.
    let puesto = if p.gc == (10, 1, 1) && !(p.aparato == 0x7340 && p.revision != 0) { "_wks" } else { "" };
    let mut v = Vec::new();
    let mut pedir = |papel, preciso, nombres: Vec<String>| v.push(Pedido { papel, archivos: nombres, preciso });
    let uno = |s: String| Vec::from([s]);

    let psp = prefijo_psp(p, &gc);
    if p.integrada {
        if p.gen_ != Gen::G9 {
            pedir("toc", true, uno(format!("{psp}_toc")));
        }
    } else {
        pedir("sos", true, uno(format!("{psp}_sos{aparte}")));
        pedir("smc", true, uno(archivo_smc(p, &gc) + aparte));
    }
    let en_ta = matches!(p.mp0, (11, 0, 7 | 11 | 12 | 13)) || p.mp0.0 >= 13 && !matches!(p.mp0, (13, 0, 1 | 3));
    if en_ta {
        pedir("ta", false, uno(format!("{psp}_ta{aparte}")));
    } else {
        pedir("asd", false, uno(format!("{psp}_asd")));
    }

    pedir("sdma", true, uno(archivo_sdma(p, &gc)));
    if matches!(p.gen_, Gen::G9 | Gen::G10) && !p.integrada {
        pedir("sdma1", true, uno(format!("{gc}_sdma1")));
    }
    for papel in ["pfp", "me", "mec"] {
        pedir(papel, true, uno(format!("{gc}_{papel}{puesto}")));
    }
    if p.gen_ < Gen::G11 {
        pedir("ce", true, uno(format!("{gc}_ce{puesto}")));
        pedir("mec2", false, uno(format!("{gc}_mec2{puesto}")));
    } else {
        pedir("imu", true, uno(format!("{gc}_imu{aparte}")));
    }
    let rlc = match p.gc {
        (9, 1, 0) if p.picasso() && matches!(p.revision, 0xc8..=0xcf | 0xd8..=0xdf) => String::from("picasso_rlc_am4"),
        (11, 0, 0) if p.revision == 0xce => String::from("gc_11_0_0_rlc_1"),
        _ => format!("{gc}_rlc{aparte}"),
    };
    pedir("rlc", true, uno(rlc));
    match p.gen_ {
        Gen::G11 => {
            pedir("mes", true, Vec::from([format!("{gc}_mes_2"), format!("{gc}_mes")]));
            pedir("mes1", true, uno(format!("{gc}_mes1")));
        }
        Gen::G12 => pedir("mes", true, uno(format!("{gc}_uni_mes"))),
        _ => {}
    }
    Ok(v)
}

/// Una pieza con el número por el que la conoce el PSP.
#[derive(Clone, Copy)]
pub struct Pieza<'a> {
    pub tipo: u32,
    pub nombre: &'static str,
    pub datos: &'a [u8],
}

/// Al recibir esta, el PSP ya tiene todo lo del motor gráfico.
pub const TIPO_RLC: u32 = 8;
const TIPO_SMC: u32 = 18;

/// Una pieza cuyo tramo puede venir vacío: entonces no se carga.
fn poner<'a>(v: &mut Vec<Pieza<'a>>, tipo: u32, nombre: &'static str, a: &Archivo<'a>, desde: usize, largo: usize) -> R<()> {
    if largo != 0 {
        v.push(Pieza { tipo, nombre, datos: a.tramo(desde, largo)? });
    }
    Ok(())
}

fn suma(a: u32, b: u32) -> usize {
    a as usize + b as usize
}

fn hay(todos: &[Microcodigo], papel: &str) -> bool {
    todos.iter().any(|m| m.nombre == papel)
}

/// Cabecera mayor y menor.
fn cabecera(a: &Archivo) -> R<(u32, u32)> {
    let v = a.palabra(8)?;
    Ok((v & 0xffff, v >> 16))
}

/// El código de un procesador RS64 y el de su pila, igual para cada tubería.
fn rs64<'a>(v: &mut Vec<Pieza<'a>>, pilas: &mut Vec<Pieza<'a>>, a: &Archivo<'a>, codigo: (u32, &'static str), pila: (u32, u32, &'static str)) -> R<()> {
    poner(v, codigo.0, codigo.1, a, a.palabra(40)? as usize, a.palabra(36)? as usize)?;
    for i in 0..pila.1 {
        poner(pilas, pila.0 + i, pila.2, a, a.palabra(48)? as usize, a.palabra(44)? as usize)?;
    }
    Ok(())
}

/// Todas las piezas del motor gráfico y de copias, en el orden de AMD. El RLC
/// va al final: en los que se cargan solos, detrás de él se da la salida.
pub fn piezas<'a>(p: &Perfil, todos: &'a [Microcodigo]) -> R<Vec<Pieza<'a>>> {
    let mut v = Vec::new();
    copias(todos, &mut v)?;
    let abrir = |papel| Archivo::abrir(todos, papel);
    let entera = |v: &mut Vec<Pieza<'a>>, tipo, nombre, papel| -> R<()> {
        v.push(Pieza { tipo, nombre, datos: Archivo::abrir(todos, papel)?.entero()? });
        Ok(())
    };
    let (pfp, me, mec) = (abrir("pfp")?, abrir("me")?, abrir("mec")?);
    if con_rs64(p, todos)? {
        // En RDNA 4 basta una tubería de gráficos y dos de cómputo.
        let (graficas, computo) = if p.gen_ == Gen::G12 { (1, 2) } else { (2, 4) };
        let mut pilas = Vec::new();
        rs64(&mut v, &mut pilas, &pfp, (87, "PFP"), (90, graficas, "pila del PFP"))?;
        rs64(&mut v, &mut pilas, &me, (88, "ME"), (92, graficas, "pila del ME"))?;
        rs64(&mut v, &mut pilas, &mec, (89, "MEC"), (94, computo, "pila del MEC"))?;
        v.append(&mut pilas);
    } else {
        if p.gen_ < Gen::G11 {
            entera(&mut v, 3, "CE", "ce")?;
        }
        entera(&mut v, 2, "PFP", "pfp")?;
        entera(&mut v, 1, "ME", "me")?;
        procesador_computo(p, &mec, 5, &mut v)?;
        if hay(todos, "mec2") {
            procesador_computo(p, &abrir("mec2")?, 6, &mut v)?;
        }
    }
    if p.con_mes() {
        mes(p, todos, &mut v)?;
        let a = abrir("imu")?;
        let (desde, codigo, datos) = (a.codigo()?.0, a.palabra(32)? as usize, a.palabra(40)? as usize);
        poner(&mut v, 68, "IMU", &a, desde, codigo)?;
        poner(&mut v, 69, "datos del IMU", &a, desde.saturating_add(codigo), datos)?;
    }
    rlc(&abrir("rlc")?, &mut v)?;
    Ok(v)
}

/// Solo se usa la primera instancia. El PSP 11.0.7, 11.0.11 y 11.0.12 no quiere
/// más que esa; los que llevan otra pieza para la segunda la reciben también.
fn copias<'a>(todos: &'a [Microcodigo], v: &mut Vec<Pieza<'a>>) -> R<()> {
    let a = Archivo::abrir(todos, "sdma")?;
    match cabecera(&a)?.0 {
        1 => v.push(Pieza { tipo: 9, nombre: "SDMA0", datos: a.entero()? }),
        2 => {
            poner(v, 71, "SDMA, hilo 0", &a, a.codigo()?.0, a.palabra(36)? as usize)?;
            poner(v, 72, "SDMA, hilo 1", &a, a.palabra(48)? as usize, a.palabra(52)? as usize)?;
        }
        3 => poner(v, 71, "SDMA", &a, a.codigo()?.0, a.palabra(40)? as usize)?,
        n => return Err(Falla::nueva(format!("microcódigo «sdma»: cabecera {n}, que no se conoce"))),
    }
    if hay(todos, "sdma1") {
        v.push(Pieza { tipo: 10, nombre: "SDMA1", datos: Archivo::abrir(todos, "sdma1")?.entero()? });
    }
    Ok(())
}

fn procesador_computo<'a>(p: &Perfil, a: &Archivo<'a>, tipo_saltos: u32, v: &mut Vec<Pieza<'a>>) -> R<()> {
    let (desde, largo) = a.codigo()?;
    let (saltos, saltos_largo) = (a.palabra(36)? as usize * 4, a.palabra(40)? as usize * 4);
    let codigo = largo
        .checked_sub(saltos_largo)
        .ok_or_else(|| Falla::nueva(format!("microcódigo del MEC: tabla de saltos de {saltos_largo:#x} bytes en {largo:#x}")))?;
    poner(v, 4, "MEC", a, desde, codigo)?;
    if p.carga() == Carga::Pieza {
        poner(v, tipo_saltos, "saltos del MEC", a, desde.saturating_add(saltos), saltos_largo)?;
    }
    Ok(())
}

fn mes<'a>(p: &Perfil, todos: &'a [Microcodigo], v: &mut Vec<Pieza<'a>>) -> R<()> {
    // El mismo archivo sirve a las dos tuberías en RDNA 4.
    let segundo = if p.gen_ == Gen::G12 { "mes" } else { "mes1" };
    for (papel, codigo, pila) in [("mes", 33, 34), (segundo, 81, 82)] {
        let a = Archivo::abrir(todos, papel)?;
        poner(v, codigo, "MES", &a, a.palabra(40)? as usize, a.palabra(36)? as usize)?;
        poner(v, pila, "pila del MES", &a, a.palabra(52)? as usize, a.palabra(48)? as usize)?;
    }
    Ok(())
}

fn rlc<'a>(a: &Archivo<'a>, v: &mut Vec<Pieza<'a>>) -> R<()> {
    let (mayor, menor) = cabecera(a)?;
    if mayor != 2 {
        return Err(Falla::nueva(format!("microcódigo «rlc»: cabecera {mayor}.{menor}, que no se conoce")));
    }
    // Número en el PSP, nombre y dónde dice la cabecera su largo y su lugar.
    let mut partes: Vec<(u32, &'static str, usize)> = Vec::new();
    if menor == 4 {
        partes.extend([(27, "retrasos", 204), (28, "retrasos SE0", 212), (29, "retrasos SE1", 220), (65, "retrasos SE2", 228), (66, "retrasos SE3", 236)]);
    }
    if menor >= 1 {
        partes.extend([(22, "lista de control del RLC", 116), (20, "lista GPM del RLC", 132), (21, "lista SRM del RLC", 148)]);
    }
    if menor >= 2 {
        partes.extend([(26, "IRAM del RLC", 156), (48, "DRAM del RLC", 164)]);
    }
    if menor == 5 {
        partes.extend([(98, "IRAM del segundo núcleo del RLC", 172), (99, "DRAM del segundo núcleo del RLC", 180)]);
    }
    if menor == 3 {
        partes.extend([(25, "RLC_P", 180), (7, "RLC_V", 196)]);
    }
    for (tipo, nombre, campo) in partes {
        poner(v, tipo, nombre, a, a.palabra(campo + 4)? as usize, a.palabra(campo)? as usize)?;
    }
    v.push(Pieza { tipo: TIPO_RLC, nombre: "RLC", datos: a.entero()? });
    Ok(())
}

pub fn smc(todos: &[Microcodigo]) -> R<Option<Pieza<'_>>> {
    if !hay(todos, "smc") {
        return Ok(None);
    }
    Ok(Some(Pieza { tipo: TIPO_SMC, nombre: "procesador de energía", datos: Archivo::abrir(todos, "smc")?.entero()? }))
}

/// Si los procesadores de órdenes son RS64 (lo dice la cabecera del PFP): se
/// arrancan de otra forma que los F32.
pub fn con_rs64(p: &Perfil, todos: &[Microcodigo]) -> R<bool> {
    Ok(p.con_mes() && cabecera(&Archivo::abrir(todos, "pfp")?)? == (2, 0))
}

/// La versión que un archivo dice de sí mismo.
pub fn version(todos: &[Microcodigo], papel: &str) -> R<u32> {
    Archivo::abrir(todos, papel)?.palabra(16)
}

/// Si el RLC trae sus listas para guardar y reponer registros (GCN 5).
pub fn rlc_guarda(todos: &[Microcodigo]) -> R<bool> {
    Ok(cabecera(&Archivo::abrir(todos, "rlc")?)? >= (2, 1))
}

/// Los registros que el RLC de Vega 12 y Raven 2 guarda y repone, que el
/// manejador le escribe a mano, y dónde los quiere en su memoria.
pub struct ListaRlc {
    /// Primero las entradas directas y después grupos de ternas (la tercera
    /// palabra es un registro de índice) terminados en `FIN_DE_GRUPO`.
    pub formato: Vec<u32>,
    pub directas: usize,
    pub registros: Vec<u32>,
    pub lugar_formato: u32,
    pub lugar_largo: u32,
    pub lugar_inicios: u32,
}

pub const FIN_DE_GRUPO: u32 = u32::MAX;

pub fn lista_rlc(todos: &[Microcodigo]) -> R<ListaRlc> {
    let a = Archivo::abrir(todos, "rlc")?;
    let lista = |largo: usize, lugar: usize| -> R<Vec<u32>> {
        let (n, desde) = (a.palabra(largo)? as usize / 4, a.palabra(lugar)? as usize);
        (0..n).map(|i| a.palabra(desde.saturating_add(i * 4))).collect()
    };
    let l = ListaRlc {
        formato: lista(72, 76)?,
        registros: lista(80, 84)?,
        directas: a.palabra(104)? as usize,
        lugar_largo: a.palabra(56)?,
        lugar_formato: a.palabra(60)?,
        lugar_inicios: a.palabra(68)?,
    };
    if l.directas > l.formato.len() || l.registros.is_empty() {
        return Err(Falla::nueva(format!(
            "microcódigo «rlc»: lista de registros de {} entradas, {} directas y {} valores",
            l.formato.len(),
            l.directas,
            l.registros.len()
        )));
    }
    Ok(l)
}

/// La dirección donde empieza a correr un procesador RS64.
pub fn inicio_rs64(todos: &[Microcodigo], papel: &str) -> R<u64> {
    let a = Archivo::abrir(todos, papel)?;
    Ok(u64::from(a.palabra(56)?) << 32 | u64::from(a.palabra(52)?))
}

/// Dónde empieza el MES de la tubería 0 (planificador) o 1 (administración).
pub fn inicio_mes(p: &Perfil, todos: &[Microcodigo], tuberia: u32) -> R<u64> {
    let a = Archivo::abrir(todos, if tuberia == 1 && p.gen_ == Gen::G11 { "mes1" } else { "mes" })?;
    Ok(u64::from(a.palabra(60)?) << 32 | u64::from(a.palabra(56)?))
}

/// Lo que el cargador del PSP recibe antes de tener su sistema en marcha.
#[derive(Default)]
pub struct Sistema<'a> {
    pub claves: Option<&'a [u8]>,
    pub spl: Option<&'a [u8]>,
    pub sys: Option<&'a [u8]>,
    pub soc: Option<&'a [u8]>,
    pub intf: Option<&'a [u8]>,
    pub dbg: Option<&'a [u8]>,
    pub ras: Option<&'a [u8]>,
    pub ipkeymgr: Option<&'a [u8]>,
    pub spdm: Option<&'a [u8]>,
    pub sos: Option<&'a [u8]>,
    pub toc: Option<&'a [u8]>,
}

pub fn sistema(todos: &[Microcodigo]) -> R<Sistema<'_>> {
    let mut s = Sistema::default();
    if hay(todos, "toc") {
        s.toc = Some(Archivo::abrir(todos, "toc")?.entero()?);
    }
    if !hay(todos, "sos") {
        return Ok(s);
    }
    let a = Archivo::abrir(todos, "sos")?;
    let (base, largo) = a.codigo()?;
    let base32 = a.palabra(24)?;
    // Un tramo relativo al principio del código; vacío, no lo trae.
    let tramo = |desde: u32, largo: u32| -> R<Option<&[u8]>> {
        if largo == 0 { Ok(None) } else { a.tramo(suma(base32, desde), largo as usize).map(Some) }
    };
    match cabecera(&a)? {
        (1, menor) => {
            // El primer tramo es el controlador del sistema: llega hasta el SOS.
            let sos = a.palabra(36)?;
            s.sys = Some(a.tramo(base, (sos as usize).min(largo))?);
            s.sos = tramo(sos, a.palabra(40)?)?;
            if matches!(menor, 1 | 3) {
                s.toc = tramo(a.palabra(48)?, a.palabra(52)?)?;
            }
            if matches!(menor, 1..=3) {
                s.claves = tramo(a.palabra(60)?, a.palabra(64)?)?;
            }
            if menor == 3 {
                s.spl = tramo(a.palabra(72)?, a.palabra(76)?)?;
            }
        }
        (2, 0) => {
            for i in 0..a.palabra(32)?.min(64) as usize {
                let d = 36 + i * 16;
                let t = tramo(a.palabra(d + 8)?, a.palabra(d + 12)?)?;
                match a.palabra(d)? {
                    1 => s.sos = t,
                    2 => s.sys = t,
                    3 => s.claves = t,
                    4 => s.toc = t,
                    5 => s.spl = t,
                    7 => s.soc = t,
                    8 => s.intf = t,
                    9 => s.dbg = t,
                    10 => s.ras = t,
                    11 => s.ipkeymgr = t,
                    12 => s.spdm = t,
                    _ => {}
                }
            }
        }
        (a, b) => return Err(Falla::nueva(format!("microcódigo «sos»: cabecera {a}.{b}, que no se conoce"))),
    }
    Ok(s)
}

/// El sistema de confianza (ASD): su archivo o, en las tarjetas RDNA 2 y desde
/// el PSP 13, el de las aplicaciones de confianza.
pub fn asd(todos: &[Microcodigo]) -> R<Option<&[u8]>> {
    if hay(todos, "asd") {
        return Archivo::abrir(todos, "asd")?.entero().map(Some);
    }
    if !hay(todos, "ta") {
        return Ok(None);
    }
    let a = Archivo::abrir(todos, "ta")?;
    if cabecera(&a)?.0 != 2 {
        return Ok(None);
    }
    for i in 0..a.palabra(32)?.min(64) as usize {
        let d = 36 + i * 16;
        if a.palabra(d)? == 1 {
            return a.tramo(suma(a.palabra(24)?, a.palabra(d + 8)?), a.palabra(d + 12)? as usize).map(Some);
        }
    }
    Ok(None)
}
