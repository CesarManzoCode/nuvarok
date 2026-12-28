//! Lo que viaja entre el servicio `camara` y sus clientes.
//!
//! Por un canal, con `CanalLlamar`. Una petición es `operacion: u32, id: u32,
//! a: u64, b: u64` y su cuerpo; la respuesta, `estado: i32` (0 o `-(Error)`),
//! `texto: u32` (bytes de texto que siguen: la causa completa de un error o el
//! informe), `valor: u64`, el texto y los datos. Todo en little-endian.
//!
//! | Operación | Petición | Respuesta |
//! |---|---|---|
//! | `INFORME` | `a` = desde | `valor` = bytes del informe; un trozo de texto |
//! | `CAMARAS` | `a` = desde | `valor` = cuántas hay; `u32` las que van y ellas (`escribir_camara`) |
//! | `CONTROLES` | `id` = cámara, `a` = desde | como `CAMARAS`, con `escribir_control` |
//! | `LEER_CONTROL` | `id`, `a` = control | `valor` |
//! | `FIJAR_CONTROL` | `id`, `a` = control, `b` = valor | — |
//! | `EXTENSIONES` | `id`, `a` = desde | como `CAMARAS`, con `escribir_extension` |
//! | `CONSULTAR_EXTENSION` | `id`, `a` = unidad<<8\|selector, `b` = consulta | los bytes |
//! | `FIJAR_EXTENSION` | `id`, `a` = unidad<<8\|selector, los bytes | — |
//! | `ABRIR` | `id` = cámara, `a` = búferes, `b` = 0, `Pedido` y un canal para los sucesos | `valor` = flujo; `Abierto` y la memoria de cada búfer (solo lectura) |
//! | `EMPEZAR` | `id` = flujo | — |
//! | `DEVOLVER` | `id` = flujo, `a` = búfer | — |
//! | `CERRAR` | `id` = flujo | — |
//! | `FOTO` | `id` = cámara, `Pedido` y un canal | — (llega un suceso `FOTO` con su memoria) |
//! | `FRONTALES` | `a` = desde | como `CAMARAS`, con `escribir_frontal` |
//! | `SINTONIZAR` | `id` = frontal, `Parametros` | — |
//! | `SENAL` | `id` = frontal | `EstadoSenal` |
//! | `PROGRAMAS` | `id` = frontal, `a` = desde | como `CAMARAS`, con `escribir_programa` |
//! | `ABRIR_TS` | `id` = frontal, `a` = programa (0 = los de la lista, o todo), los PID y un canal | `valor` = flujo; llegan sucesos `TS` |
//! | `SUSCRIBIR` | un canal | — |
//! | `PERMISOS` | — | `valor` reglas: clase, decisión y programa (solo el dueño) |
//! | `FIJAR_PERMISO` | `a` = clase, `b` = decisión (3 = sin regla), el programa (solo el dueño) | — |
//! | `CONECTAR` | `a` = marca (0: ninguna), el nombre del programa y un canal (el dueño o un delegado) | el canal queda como otra conexión de ese programa (nombre vacío: del dueño; la de un delegado, `delegado:nombre`); las que salen de una marcada llevan su marca |
//! | `REVOCAR` | `a` = marca (dueño sin marca) | cierra las conexiones con ella |
//! | `ALMACEN` | un canal con `archivos` (solo el dueño) | — (lee y desde ahora guarda ahí las reglas) |
//! | `DELEGAR` | el nombre y un canal (solo el dueño) | el canal queda como conexión que puede `CONECTAR` programas suyos |
//! | `CONFIGURAR` | las reglas de la configuración, una por línea (solo el dueño) | — |
//! | `PEDIDOS` | `a` = desde (solo el dueño) | como `PERMISOS`: lo que espera respuesta |
//! | `PUERTA_ISP` | un canal (solo el dueño sin marca) | la puerta al ISP de la gráfica (`controlador::remoto::isp`) |
//!
//! Además, `inicio` une las conexiones que ya repartió con la petición corta de
//! `entorno::llamar::CONECTAR` (solo la operación y un canal), como a todos.
//!
//! Un **suceso** es `tipo: u32, id: u32, a: u64, b: u64, c: u64` y sus datos.

use alloc::string::String;
use alloc::vec::Vec;

use controlador::Fallo;
use controlador::familias::camara::{
    Abierto, ClaseSensor, Control, Empaquetado, EstadoSenal, Extension, Fec, Formato, InfoCamara, InfoControl, InfoFrontal, Intervalos, Lnb,
    Modo, Modulacion, OrdenBayer, Parametros, Pedido, Posicion, Sistema, TipoControl,
};
use controlador::remoto::{Escritor, Lector};

use crate::ts::{Elemental, Programa};

pub mod operacion {
    pub const INFORME: u32 = 1;
    pub const CAMARAS: u32 = 2;
    pub const CONTROLES: u32 = 3;
    pub const LEER_CONTROL: u32 = 4;
    pub const FIJAR_CONTROL: u32 = 5;
    pub const EXTENSIONES: u32 = 6;
    pub const CONSULTAR_EXTENSION: u32 = 7;
    pub const FIJAR_EXTENSION: u32 = 8;
    pub const ABRIR: u32 = 9;
    pub const EMPEZAR: u32 = 10;
    pub const DEVOLVER: u32 = 11;
    pub const CERRAR: u32 = 12;
    pub const FOTO: u32 = 13;
    pub const FRONTALES: u32 = 14;
    pub const SINTONIZAR: u32 = 15;
    pub const SENAL: u32 = 16;
    pub const PROGRAMAS: u32 = 17;
    pub const ABRIR_TS: u32 = 18;
    pub const SUSCRIBIR: u32 = 19;
    pub const PERMISOS: u32 = 20;
    pub const FIJAR_PERMISO: u32 = 21;
    pub const CONECTAR: u32 = 22;
    pub const ALMACEN: u32 = 23;
    pub const DELEGAR: u32 = 24;
    pub const CONFIGURAR: u32 = 25;
    pub const PEDIDOS: u32 = 26;
    pub const REVOCAR: u32 = 27;
    pub const PUERTA_ISP: u32 = 28;
    /// `entorno::llamar::CONECTAR`: sin el resto de la cabecera.
    pub const UNIR: u32 = 0xffff_0001;
}

pub mod suceso {
    /// Un cuadro: `id` = flujo, `a` = búfer, `b` = bytes, `c` = instante
    /// monotónico en ns; en los datos, la secuencia y 1 si llegó defectuoso.
    pub const CUADRO: u32 = 1;
    /// Una foto: `a` = bytes; en los datos, su `Abierto`, y adjunta su memoria.
    pub const FOTO: u32 = 2;
    /// Un flujo falló y se cerró; en los datos, el texto.
    pub const FALLO: u32 = 3;
    /// Cambiaron las cámaras o los frontales.
    pub const CAMBIO: u32 = 4;
    /// Un programa quiere usar algo y hay que decidir: `a` = clase; en los
    /// datos, su nombre. Solo al dueño.
    pub const PEDIDO_PERMISO: u32 = 5;
    /// Una cámara empezó (`a` = 1) o dejó (0) de usarse: la luz de aviso del
    /// sistema. En los datos, el programa. Solo al dueño.
    pub const EN_USO: u32 = 6;
    pub const OBTURADOR: u32 = 7;
    pub const DISPARADOR: u32 = 8;
    /// Paquetes de transporte en los datos.
    pub const TS: u32 = 9;
    /// `id` = cámara, `a` = control, `b` = valor.
    pub const CONTROL: u32 = 10;
}

pub const PETICION: usize = 24;
pub const RESPUESTA: usize = 16;

pub fn escribir_formato(e: &mut Escritor, f: Formato) {
    let (codigo, extra) = match f {
        Formato::Yuy2 => (1, 0),
        Formato::Uyvy => (2, 0),
        Formato::Nv12 => (3, 0),
        Formato::Nv21 => (4, 0),
        Formato::I420 => (5, 0),
        Formato::Yv12 => (6, 0),
        Formato::Rgb24 => (7, 0),
        Formato::Bgr24 => (8, 0),
        Formato::Bgrx32 => (9, 0),
        Formato::Gris8 => (10, 0),
        Formato::Gris16 { bits } => (11, u32::from(bits)),
        Formato::Profundidad16 => (12, 0),
        Formato::Mjpeg => (13, 0),
        Formato::H264 => (14, 0),
        Formato::H265 => (15, 0),
        Formato::Bayer { orden, bits, empaquetado } => {
            let o = match orden {
                OrdenBayer::Rggb => 0,
                OrdenBayer::Grbg => 1,
                OrdenBayer::Gbrg => 2,
                OrdenBayer::Bggr => 3,
                OrdenBayer::Mono => 4,
            };
            let p = match empaquetado {
                Empaquetado::Suelto => 0,
                Empaquetado::Mipi => 1,
                Empaquetado::Ipu3 => 2,
            };
            (16, o | u32::from(bits) << 8 | p << 16)
        }
        Formato::Otro(c) => (17, c),
    };
    e.u32(codigo).u32(extra);
}

pub fn leer_formato(l: &mut Lector<'_>) -> Result<Formato, Fallo> {
    let (codigo, extra) = (l.u32()?, l.u32()?);
    Ok(match codigo {
        1 => Formato::Yuy2,
        2 => Formato::Uyvy,
        3 => Formato::Nv12,
        4 => Formato::Nv21,
        5 => Formato::I420,
        6 => Formato::Yv12,
        7 => Formato::Rgb24,
        8 => Formato::Bgr24,
        9 => Formato::Bgrx32,
        10 => Formato::Gris8,
        11 => Formato::Gris16 { bits: extra as u8 },
        12 => Formato::Profundidad16,
        13 => Formato::Mjpeg,
        14 => Formato::H264,
        15 => Formato::H265,
        16 => Formato::Bayer {
            orden: match extra & 0xff {
                0 => OrdenBayer::Rggb,
                1 => OrdenBayer::Grbg,
                2 => OrdenBayer::Gbrg,
                4 => OrdenBayer::Mono,
                _ => OrdenBayer::Bggr,
            },
            bits: (extra >> 8) as u8,
            empaquetado: match extra >> 16 {
                0 => Empaquetado::Suelto,
                1 => Empaquetado::Mipi,
                _ => Empaquetado::Ipu3,
            },
        },
        17 => Formato::Otro(extra),
        _ => return Err(Fallo::protocolo("un formato de imagen que no existe")),
    })
}

pub fn escribir_pedido(e: &mut Escritor, p: &Pedido) {
    escribir_formato(e, p.formato);
    e.u32(p.ancho).u32(p.alto).u32(p.intervalo);
}

pub fn leer_pedido(l: &mut Lector<'_>) -> Result<Pedido, Fallo> {
    Ok(Pedido { formato: leer_formato(l)?, ancho: l.u32()?, alto: l.u32()?, intervalo: l.u32()? })
}

pub fn escribir_abierto(e: &mut Escritor, a: &Abierto) {
    escribir_formato(e, a.formato);
    e.u32(a.ancho).u32(a.alto).u32(a.intervalo).u32(a.linea).u64(a.largo as u64);
}

pub fn leer_abierto(l: &mut Lector<'_>) -> Result<Abierto, Fallo> {
    Ok(Abierto {
        formato: leer_formato(l)?,
        ancho: l.u32()?,
        alto: l.u32()?,
        intervalo: l.u32()?,
        linea: l.u32()?,
        largo: usize::try_from(l.u64()?).map_err(|_| Fallo::protocolo("un cuadro demasiado grande"))?,
    })
}

/// Los modos de una cámara como mucho en el protocolo.
pub const MAX_MODOS: usize = 512;

fn escribir_modos(e: &mut Escritor, modos: &[Modo]) {
    let modos = &modos[..modos.len().min(MAX_MODOS)];
    e.u32(modos.len() as u32);
    for m in modos {
        escribir_formato(e, m.formato);
        e.u32(m.ancho).u32(m.alto);
        match &m.intervalos {
            Intervalos::Lista(l) => {
                let l = &l[..l.len().min(64)];
                e.u8(0).u32(l.len() as u32);
                for &v in l {
                    e.u32(v);
                }
            }
            &Intervalos::Continuo { minimo, maximo, paso } => {
                e.u8(1).u32(minimo).u32(maximo).u32(paso);
            }
        }
    }
}

fn leer_modos(l: &mut Lector<'_>) -> Result<Vec<Modo>, Fallo> {
    let n = (l.u32()? as usize).min(MAX_MODOS);
    let mut modos = Vec::with_capacity(n);
    for _ in 0..n {
        let formato = leer_formato(l)?;
        let (ancho, alto) = (l.u32()?, l.u32()?);
        let intervalos = if l.u8()? == 0 {
            let k = (l.u32()? as usize).min(64);
            Intervalos::Lista((0..k).map(|_| l.u32()).collect::<Result<_, _>>()?)
        } else {
            Intervalos::Continuo { minimo: l.u32()?, maximo: l.u32()?, paso: l.u32()? }
        };
        modos.push(Modo { formato, ancho, alto, intervalos });
    }
    Ok(modos)
}

pub fn escribir_camara(e: &mut Escritor, numero: u32, c: &InfoCamara) {
    let posicion = match c.posicion {
        Posicion::Desconocida => 0,
        Posicion::Frontal => 1,
        Posicion::Trasera => 2,
        Posicion::Externa => 3,
    };
    let clase = match c.clase {
        ClaseSensor::Color => 0,
        ClaseSensor::Infrarrojo => 1,
        ClaseSensor::Profundidad => 2,
    };
    e.u32(numero).texto(&c.nombre).u8(posicion).u8(clase).logico(c.disparador).logico(c.luz).logico(c.obturador).u16(c.rotacion);
    escribir_modos(e, &c.modos);
    escribir_modos(e, &c.fotos);
}

pub fn leer_camara(l: &mut Lector<'_>) -> Result<(u32, InfoCamara), Fallo> {
    let numero = l.u32()?;
    let nombre = l.texto()?;
    let posicion = match l.u8()? {
        1 => Posicion::Frontal,
        2 => Posicion::Trasera,
        3 => Posicion::Externa,
        _ => Posicion::Desconocida,
    };
    let clase = match l.u8()? {
        1 => ClaseSensor::Infrarrojo,
        2 => ClaseSensor::Profundidad,
        _ => ClaseSensor::Color,
    };
    let (disparador, luz, obturador, rotacion) = (l.logico()?, l.logico()?, l.logico()?, l.u16()?);
    let modos = leer_modos(l)?;
    let fotos = leer_modos(l)?;
    Ok((numero, InfoCamara { nombre, posicion, clase, modos, fotos, disparador, luz, obturador, rotacion }))
}

pub fn escribir_control(e: &mut Escritor, c: &InfoControl) {
    let tipo = match c.tipo {
        TipoControl::Entero => 0,
        TipoControl::Logico => 1,
        TipoControl::Menu => 2,
    };
    e.u32(c.control.numero()).u8(tipo).logico(c.solo_lectura);
    for v in [c.minimo, c.maximo, c.paso, c.defecto] {
        e.u64(v as u64);
    }
    let opciones = &c.opciones[..c.opciones.len().min(64)];
    e.u32(opciones.len() as u32);
    for &o in opciones {
        e.u64(o as u64);
    }
}

pub fn leer_control(l: &mut Lector<'_>) -> Result<InfoControl, Fallo> {
    let control = Control::de_numero(l.u32()?).ok_or_else(|| Fallo::protocolo("un control que no existe"))?;
    let tipo = match l.u8()? {
        1 => TipoControl::Logico,
        2 => TipoControl::Menu,
        _ => TipoControl::Entero,
    };
    let solo_lectura = l.logico()?;
    let (minimo, maximo, paso, defecto) = (l.u64()? as i64, l.u64()? as i64, l.u64()? as i64, l.u64()? as i64);
    let n = (l.u32()? as usize).min(64);
    let opciones = (0..n).map(|_| l.u64().map(|v| v as i64)).collect::<Result<_, _>>()?;
    Ok(InfoControl { control, tipo, minimo, maximo, paso, defecto, solo_lectura, opciones })
}

pub fn escribir_extension(e: &mut Escritor, x: &Extension) {
    e.u8(x.unidad).crudo(&x.guid).bytes(&x.selectores[..x.selectores.len().min(256)]);
}

pub fn leer_extension(l: &mut Lector<'_>) -> Result<Extension, Fallo> {
    let unidad = l.u8()?;
    let mut guid = [0u8; 16];
    guid.copy_from_slice(l.crudo(16)?);
    Ok(Extension { unidad, guid, selectores: l.bytes()?.to_vec() })
}

const SISTEMAS: [Sistema; 8] = [
    Sistema::DvbT,
    Sistema::DvbT2,
    Sistema::DvbC,
    Sistema::ClearQam,
    Sistema::DvbS,
    Sistema::DvbS2,
    Sistema::Atsc,
    Sistema::IsdbT,
];
const MODULACIONES: [Modulacion; 11] = [
    Modulacion::Auto,
    Modulacion::Qpsk,
    Modulacion::Psk8,
    Modulacion::Apsk16,
    Modulacion::Apsk32,
    Modulacion::Qam16,
    Modulacion::Qam32,
    Modulacion::Qam64,
    Modulacion::Qam128,
    Modulacion::Qam256,
    Modulacion::Vsb8,
];
const FECS: [Fec; 10] =
    [Fec::Auto, Fec::F1_2, Fec::F2_3, Fec::F3_4, Fec::F3_5, Fec::F4_5, Fec::F5_6, Fec::F7_8, Fec::F8_9, Fec::F9_10];

fn numero_de<T: PartialEq>(lista: &[T], v: &T) -> u8 {
    lista.iter().position(|x| x == v).unwrap_or(0) as u8
}

fn de_numero<T: Copy>(lista: &[T], n: u8) -> Result<T, Fallo> {
    lista.get(usize::from(n)).copied().ok_or_else(|| Fallo::protocolo("un valor de televisión que no existe"))
}

pub fn escribir_parametros(e: &mut Escritor, p: &Parametros) {
    e.u8(numero_de(&SISTEMAS, &p.sistema)).u64(p.frecuencia_hz).u32(p.ancho_hz).u32(p.simbolos);
    e.u8(numero_de(&MODULACIONES, &p.modulacion)).u8(numero_de(&FECS, &p.fec));
    e.logico(p.flujo.is_some()).u8(p.flujo.unwrap_or(0));
    e.logico(p.lnb.is_some());
    if let Some(l) = &p.lnb {
        let ordenes = &l.diseqc[..l.diseqc.len().min(8)];
        e.u8(l.voltios).logico(l.tono).u8(ordenes.len() as u8);
        for o in ordenes {
            e.bytes(&o[..o.len().min(6)]);
        }
    }
}

pub fn leer_parametros(l: &mut Lector<'_>) -> Result<Parametros, Fallo> {
    let sistema = de_numero(&SISTEMAS, l.u8()?)?;
    let (frecuencia_hz, ancho_hz, simbolos) = (l.u64()?, l.u32()?, l.u32()?);
    let modulacion = de_numero(&MODULACIONES, l.u8()?)?;
    let fec = de_numero(&FECS, l.u8()?)?;
    let con_flujo = l.logico()?;
    let flujo = l.u8()?;
    let lnb = if l.logico()? {
        let (voltios, tono, n) = (l.u8()?, l.logico()?, l.u8()?.min(8));
        let diseqc = (0..n).map(|_| l.bytes().map(|b| b[..b.len().min(6)].to_vec())).collect::<Result<_, _>>()?;
        Some(Lnb { voltios, tono, diseqc })
    } else {
        None
    };
    Ok(Parametros { sistema, frecuencia_hz, ancho_hz, simbolos, modulacion, fec, flujo: con_flujo.then_some(flujo), lnb })
}

pub fn escribir_senal(e: &mut Escritor, s: &EstadoSenal) {
    e.logico(s.senal).logico(s.portadora).logico(s.sincronia).logico(s.bloqueo);
    for v in [s.potencia_mdbm, s.ruido_mdb] {
        e.logico(v.is_some()).u32(v.unwrap_or(0) as u32);
    }
    e.logico(s.errores_bit.is_some()).u64(s.errores_bit.unwrap_or(0));
}

pub fn leer_senal(l: &mut Lector<'_>) -> Result<EstadoSenal, Fallo> {
    let (senal, portadora, sincronia, bloqueo) = (l.logico()?, l.logico()?, l.logico()?, l.logico()?);
    let mut opcional = || -> Result<Option<i32>, Fallo> {
        let hay = l.logico()?;
        let v = l.u32()? as i32;
        Ok(hay.then_some(v))
    };
    let potencia_mdbm = opcional()?;
    let ruido_mdb = opcional()?;
    let hay = l.logico()?;
    let v = l.u64()?;
    Ok(EstadoSenal { senal, portadora, sincronia, bloqueo, potencia_mdbm, ruido_mdb, errores_bit: hay.then_some(v) })
}

pub fn escribir_frontal(e: &mut Escritor, numero: u32, f: &InfoFrontal) {
    e.u32(numero).texto(&f.nombre).u8(f.sistemas.len().min(8) as u8);
    for s in f.sistemas.iter().take(8) {
        e.u8(numero_de(&SISTEMAS, s));
    }
    e.u64(f.frecuencia_min_hz).u64(f.frecuencia_max_hz);
}

pub fn leer_frontal(l: &mut Lector<'_>) -> Result<(u32, InfoFrontal), Fallo> {
    let numero = l.u32()?;
    let nombre = l.texto()?;
    let n = l.u8()?.min(8);
    let sistemas = (0..n).map(|_| l.u8().and_then(|s| de_numero(&SISTEMAS, s))).collect::<Result<_, _>>()?;
    let (frecuencia_min_hz, frecuencia_max_hz) = (l.u64()?, l.u64()?);
    Ok((numero, InfoFrontal { nombre, sistemas, frecuencia_min_hz, frecuencia_max_hz }))
}

pub fn escribir_programa(e: &mut Escritor, p: &Programa) {
    e.u16(p.numero).u16(p.pmt).u16(p.pcr).texto(&p.nombre).texto(&p.proveedor).u8(p.tipo);
    e.logico(p.virtual_.is_some());
    let (mayor, menor) = p.virtual_.unwrap_or((0, 0));
    e.u16(mayor).u16(menor);
    let flujos = &p.flujos[..p.flujos.len().min(32)];
    e.u8(flujos.len() as u8);
    for f in flujos {
        e.u8(f.tipo).u16(f.pid).crudo(&f.idioma).bytes(&f.descriptores[..f.descriptores.len().min(32)]);
    }
}

pub fn leer_programa(l: &mut Lector<'_>) -> Result<Programa, Fallo> {
    let (numero, pmt, pcr) = (l.u16()?, l.u16()?, l.u16()?);
    let (nombre, proveedor, tipo) = (l.texto()?, l.texto()?, l.u8()?);
    let hay = l.logico()?;
    let par = (l.u16()?, l.u16()?);
    let n = l.u8()?;
    let mut flujos = Vec::new();
    for _ in 0..n {
        let (tipo, pid) = (l.u8()?, l.u16()?);
        let i = l.crudo(3)?;
        let idioma = [i[0], i[1], i[2]];
        let descriptores = l.bytes()?.to_vec();
        flujos.push(Elemental { tipo, pid, idioma, descriptores });
    }
    Ok(Programa { numero, pmt, pcr, nombre, proveedor, tipo, virtual_: hay.then_some(par), flujos })
}

pub fn texto_de(datos: &[u8]) -> String {
    String::from_utf8_lossy(datos).into_owned()
}
