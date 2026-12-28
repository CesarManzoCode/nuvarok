//! La puesta en marcha del procesador de energía de una tarjeta, con su
//! microcódigo ya cargado por el PSP: su tabla de potencia, lo que tiene
//! permitido encender y el encendido de todo ello. Con sus funciones
//! encendidas los relojes dejan de ser los de arranque. Fuentes en
//! `docs/investigacion/externa/I-124.md`.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::energia::{Buzon, VERSION, buzon_de};
use super::familias::FUNCIONES_POR_MITADES;
use super::tarjeta::gobierno_del_ventilador;
use super::v12::hablar;
use super::vega::{self, Vega};
use crate::atom::Atom;
use crate::base::aparato::Identidad;
use crate::base::chips::Version;
use crate::base::registros::Mmio;
use crate::gpu::generacion::Generacion;
use crate::gpu::registros::{poner_bytes, sacar32};
use crate::interfaz::{Bufer, Falla, R, Registros};

/// El búfer por donde se le pasan las tablas: la mayor mide 4804 bytes.
pub const LARGO_BUFER: usize = 0x4000;

/// Números de tabla.
const TABLA_POTENCIA: u32 = 0;
const TABLA_COMBINADA: u32 = 1;

/// Tablas de datos del BIOS.
const DATOS_PLACA: usize = 2;
const DATOS_FIRMWARE: usize = 4;
const DATOS_POTENCIA: usize = 15;

/// La base de datos que el PSP deja en la memoria de video, desde el final.
const BASE_DESDE_EL_FINAL: u64 = 0x10_0000;
const BASE_FIRMA: u32 = 0x0ed5;
const BASE_ENTRADAS: u32 = 0x40;
const ENTRADA_TABLA_PROTEGIDA: u32 = 6;

/// El número de reloj de la memoria en los mensajes; igual en todas.
const RELOJ_MEMORIA: u32 = 2;

/// Lo que cambia de una generación a otra.
#[derive(Clone, Copy)]
struct Mensajes {
    calibrar: u32,
    reloj_maximo: u32,
    minimo_obligado: u32,
    /// El reloj con que se lee la memoria para la pantalla (DCEFCLK o DCFCLK).
    reloj_pantalla: u32,
}

const PERMITIDAS_BAJA: u32 = 0x04;
const PERMITIDAS_ALTA: u32 = 0x05;
const ENCENDER_FUNCIONES: u32 = 0x06;
const TABLAS_ALTA: u32 = 0x0e;
const TABLAS_BAJA: u32 = 0x0f;
const TABLA_A_MEMORIA: u32 = 0x12;
const TABLA_AL_PROCESADOR: u32 = 0x13;
/// Solo Navi 1x: cuántas pantallas hay.
const PANTALLAS: u32 = 0x40;
/// Solo Navi 2x: el segundo puerto USB 2 de la tarjeta, desde esta versión.
const SEGUNDO_USB: u32 = 0x57;
const SEGUNDO_USB_DESDE: u32 = 0x003a_2d00;
const CAPACIDAD_SEGUNDO_USB: u32 = 0x8000;
/// Navi 31: antes de esta versión no se enciende GFXOFF.
const GFXOFF_DESDE: u32 = 0x004e_3a00;

/// La tabla que se sube, según la generación.
#[derive(Clone, Debug)]
enum Tabla {
    /// Navi 1x y 2x: completa, armada con lo del BIOS.
    Armada(Vec<u8>),
    /// Navi 3x: la da el propio procesador; de la placa se le pone esto.
    Propia { combinada: usize, potencia: usize, largo: usize, placa_en: usize, placa: Vec<u8> },
    /// Navi 4x: no se sube ninguna.
    Ninguna,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Familia {
    Navi1,
    Navi2,
    Navi31,
    Navi33,
    Navi4,
}

/// Lo que se sabe de la tarjeta antes de hablar con el procesador.
#[derive(Clone, Debug)]
pub enum Preparado {
    Navi(Navi),
    Vega(Vega),
}

#[derive(Clone, Debug)]
pub struct Navi {
    familia: Familia,
    mp1: Version,
    gc: Version,
    tabla: Tabla,
    /// Las funciones que se le permiten.
    funciones: u64,
    /// Con las tablas protegidas, la de potencia la pone el PSP.
    protegida: bool,
    capacidades_firmware: u32,
}

/// Lo que distingue a esta placa.
pub struct Placa<'a> {
    pub mp1: Version,
    pub gc: Version,
    pub identidad: &'a Identidad,
    /// La revisión interna del chip.
    pub revision_chip: u32,
    /// Vega 10 ejecuta órdenes del BIOS para sus divisores de reloj.
    pub atom: Option<&'a mut Atom>,
    pub regs: &'a dyn Registros,
    /// El archivo entero del microcódigo del procesador de energía.
    pub microcodigo: Option<&'a [u8]>,
    pub protegida: bool,
}

/// Si el PSP protege las tablas de potencia (SCPM).
pub fn tablas_protegidas(regs: &Mmio, memoria_de_video: u64) -> bool {
    let Some(base) = memoria_de_video.checked_sub(BASE_DESDE_EL_FINAL) else { return false };
    let leer = |en: u64| regs.leer_video_por_indice(base + en);
    if leer(0) & 0xffff != BASE_FIRMA {
        return false;
    }
    let cuantas = leer(4) & 0xffff;
    if cuantas >= BASE_ENTRADAS {
        return false;
    }
    (0..u64::from(cuantas)).map(|i| 8 + i * 8).find(|&en| leer(en) == ENTRADA_TABLA_PROTEGIDA).is_some_and(|en| {
        let lugar = leer(en + 4);
        let (desde, largo) = (lugar & 0xffff, lugar >> 16);
        largo >= 4 && leer(u64::from(desde)) != 0
    })
}

fn u32_en(b: &[u8], en: usize) -> R<u32> {
    let p = b.get(en..en.saturating_add(4)).ok_or_else(|| Falla::nueva(format!("tabla de potencia: faltan datos en {en:#x}")))?;
    Ok(u32::from_le_bytes([p[0], p[1], p[2], p[3]]))
}

fn tramo(b: &[u8], desde: usize, largo: usize) -> R<&[u8]> {
    desde
        .checked_add(largo)
        .and_then(|fin| b.get(desde..fin))
        .ok_or_else(|| Falla::nueva(format!("tabla de potencia: mide {:#x} y hacen falta {largo:#x} desde {desde:#x}", b.len())))
}

/// La tabla que trae el propio microcódigo, la número `numero`.
fn tabla_del_microcodigo(archivo: &[u8], numero: u32) -> R<&[u8]> {
    let version = u32_en(archivo, 8)?;
    match (version & 0xffff, version >> 16) {
        (2, 0) => tramo(archivo, u32_en(archivo, 36)? as usize, u32_en(archivo, 40)? as usize),
        (2, 1) => {
            let (cuantas, en) = (u32_en(archivo, 36)?, u32_en(archivo, 40)? as usize);
            for i in 0..cuantas.min(64) as usize {
                let entrada = en.saturating_add(i * 12);
                if u32_en(archivo, entrada)? == numero {
                    return tramo(archivo, u32_en(archivo, entrada + 4)? as usize, u32_en(archivo, entrada + 8)? as usize);
                }
            }
            Err(Falla::nueva(format!("tabla de potencia: el microcódigo no trae la número {numero}")))
        }
        (mayor, menor) => Err(Falla::nueva(format!("tabla de potencia: microcódigo de formato {mayor}.{menor} sin tablas"))),
    }
}

/// Dónde va cada cosa en la tabla de Navi 1x y 2x.
struct Armado {
    /// Dónde empieza la del procesador dentro de la del BIOS, y cuánto mide.
    en: usize,
    largo: usize,
    /// El tramo que se rellena con lo de la placa.
    placa: (usize, usize),
}

const NAVI1: Armado = Armado { en: 482, largo: 1192, placa: (964, 1160) };
const NAVI2: Armado = Armado { en: 802, largo: 1668, placa: (1344, 1636) };
/// La de Beige Goby (SMU 11.0.13) es otra.
const NAVI24: Armado = Armado { en: 802, largo: 1888, placa: (1564, 1856) };

fn armar(p: &Placa<'_>, familia: Familia) -> R<(Vec<u8>, u64, u32)> {
    let atom = p.atom.as_deref().ok_or_else(|| Falla::nueva("tabla de potencia: no hay BIOS de video"))?;
    let firmware = atom.tabla_datos(DATOS_FIRMWARE)?;
    let capacidades = u32_en(firmware.bytes, 16)?;
    let numero = if firmware.contenido >= 3 { u32_en(firmware.bytes, 60)? } else { 0 };
    let entera = if numero > 0 {
        let archivo = p.microcodigo.ok_or_else(|| Falla::nueva("tabla de potencia: falta el microcódigo que la trae"))?;
        tabla_del_microcodigo(archivo, numero)?
    } else {
        atom.tabla_datos(DATOS_POTENCIA)?.bytes
    };
    let a = match familia {
        Familia::Navi1 => NAVI1,
        _ if p.mp1 == (11, 0, 13) => NAVI24,
        _ => NAVI2,
    };
    let mut tabla = tramo(entera, a.en, a.largo)?.to_vec();

    let placa = atom.tabla_datos(DATOS_PLACA)?;
    let conocida = match familia {
        Familia::Navi1 => matches!(placa.contenido, 5 | 7),
        _ => placa.contenido == 9,
    };
    if placa.formato != 4 || !conocida {
        return Err(Falla::nueva(format!(
            "tabla de potencia: datos de la placa de formato {}.{} que no se conoce",
            placa.formato, placa.contenido
        )));
    }
    let (desde, hasta) = a.placa;
    let suyos = tramo(placa.bytes, 4, hasta - desde)?;
    tabla.get_mut(desde..hasta).ok_or_else(|| Falla::nueva("tabla de potencia corta"))?.copy_from_slice(suyos);

    if familia == Familia::Navi1 {
        // Con GFXOFF, el PLL de los relojes no se apaga solo.
        let dbg = tabla.get_mut(804..808).ok_or_else(|| Falla::nueva("tabla de potencia corta"))?;
        let v = u32::from_le_bytes([dbg[0], dbg[1], dbg[2], dbg[3]]) | 0x200;
        dbg.copy_from_slice(&v.to_le_bytes());
    } else {
        arreglo_de_placa(&mut tabla, p.identidad);
    }
    // platform_caps: la placa avisa el cambio de corriente por un pin.
    let capacidades_placa = u32_en(entera, 17)?;
    let funciones = permitidas(familia, p, capacidades_placa & 0x4 != 0);
    Ok((tabla, funciones, capacidades))
}

/// Dos placas de ASUS con un Navi 22 no aguantan los relojes de su tabla.
fn arreglo_de_placa(tabla: &mut [u8], i: &Identidad) {
    if i.aparato != 0x73df || i.revision != 0xc3 || !matches!(i.subsistema, 0x16c2_1043 | 0x133c_1043) {
        return;
    }
    if i.subsistema == 0x16c2_1043 {
        if let Some(reservado) = tabla.get_mut(1592..1596) {
            reservado.copy_from_slice(&1387u32.to_le_bytes());
        }
    }
    // FreqTableGfx: dieciséis relojes en MHz.
    if let Some(relojes) = tabla.get_mut(524..524 + 32) {
        for r in relojes.chunks_exact_mut(2) {
            let v = u16::from_le_bytes([r[0], r[1]]).min(2500);
            r.copy_from_slice(&v.to_le_bytes());
        }
    }
}

fn bits(lista: &[u8]) -> u64 {
    lista.iter().fold(0, |m, &b| m | 1u64 << b)
}

/// Las funciones que se permiten. Los números son los de cada procesador.
fn permitidas(familia: Familia, p: &Placa<'_>, corriente_por_pin: bool) -> u64 {
    match familia {
        Familia::Navi1 => {
            let mut m = bits(&[
                0, 1, 4, 5, 6, 7, 10, 11, 12, 13, 15, 16, 17, 18, 19, 20, 22, 23, 24, 25, 26, 29, 31, 32, 33, 36, 37, 38,
                39, 42,
            ]);
            // ATHUB: Navi 10 y 12.
            if matches!(p.gc, (10, 1, 10 | 2)) {
                m |= 1 << 41;
            }
            if corriente_por_pin {
                m |= 1 << 28;
            }
            // La primera revisión de Navi 10 no cambia el reloj de la memoria.
            if p.mp1 == (11, 0, 0) && p.revision_chip == 0 {
                m &= !(1 << 11);
            } else {
                m |= bits(&[3, 8, 9]);
            }
            m
        }
        Familia::Navi2 => {
            let mut m = bits(&[
                0, 1, 2, 3, 4, 5, 6, 7, 8, 10, 11, 12, 13, 14, 16, 17, 18, 19, 20, 21, 22, 24, 25, 29, 31, 32, 33, 37, 38,
                40, 41, 42, 44, 45,
            ]);
            if corriente_por_pin {
                m |= 1 << 28;
            }
            m
        }
        Familia::Navi31 => {
            let mut m = u64::MAX;
            if p.gc == (11, 0, 3) {
                m &= !(1 << 48);
            }
            m
        }
        Familia::Navi33 => {
            let mut m = bits(&[
                0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 17, 18, 19, 20, 21, 22, 23, 24, 28, 29, 30, 34, 37, 39, 40,
                41, 45, 47,
            ]);
            if p.gc != (11, 0, 3) {
                m |= 1 << 48;
            }
            m
        }
        Familia::Navi4 => u64::MAX,
    }
}

/// Lee del BIOS lo que hace falta. Se llama antes de arrancar los motores.
pub fn preparar(mut p: Placa<'_>) -> R<Preparado> {
    if matches!(p.mp1, (9, 0, _) | (11, 0, 2)) {
        let atom = p.atom.take().ok_or_else(|| Falla::nueva("tabla de potencia: no hay BIOS de video"))?;
        return vega::preparar(p.mp1, p.gc, p.identidad, atom, p.regs).map(Preparado::Vega);
    }
    let p = &p;
    let familia = match p.mp1 {
        (11, 0, 0 | 5 | 9) => Familia::Navi1,
        (11, 0, 7 | 11 | 12 | 13) => Familia::Navi2,
        (13, 0, 0 | 10) => Familia::Navi31,
        (13, 0, 7) => Familia::Navi33,
        (14, 0, 2 | 3) => Familia::Navi4,
        v => return Err(Falla::nueva(format!("no se sabe poner en marcha las funciones del procesador de energía {v:?}"))),
    };
    let (mut tabla, mut funciones, mut capacidades_firmware) = (Tabla::Ninguna, 0, 0);
    match familia {
        Familia::Navi1 | Familia::Navi2 => {
            let (armada, permitidas, capacidades) = armar(p, familia)?;
            tabla = Tabla::Armada(armada);
            funciones = permitidas;
            capacidades_firmware = capacidades;
        }
        Familia::Navi31 | Familia::Navi33 => {
            let placa = if p.protegida {
                Vec::new()
            } else {
                let atom = p.atom.as_deref().ok_or_else(|| Falla::nueva("tabla de potencia: no hay BIOS de video"))?;
                tramo(atom.tabla_datos(DATOS_PLACA)?.bytes, 4, 488)?.to_vec()
            };
            tabla = Tabla::Propia { combinada: 4804, potencia: 832, largo: 3972, placa_en: 3484, placa };
            funciones = permitidas(familia, p, false);
        }
        Familia::Navi4 => funciones = permitidas(familia, p, false),
    }
    let navi = Navi { familia, mp1: p.mp1, gc: p.gc, tabla, funciones, protegida: p.protegida, capacidades_firmware };
    Ok(Preparado::Navi(navi))
}

impl Preparado {
    /// Sube la tabla y enciende las funciones. `bufer` mide `LARGO_BUFER`.
    pub fn encender(&self, regs: &dyn Registros, hdp: &dyn Generacion, bufer: &dyn Bufer) -> R<String> {
        match self {
            Preparado::Navi(n) => n.encender(regs, hdp, bufer),
            Preparado::Vega(v) => v.encender(regs, hdp, bufer),
        }
    }
}

impl Navi {
    fn mensajes(&self) -> Mensajes {
        match self.familia {
            Familia::Navi1 => Mensajes { calibrar: 0x3a, reloj_maximo: 0x1f, minimo_obligado: 0x1c, reloj_pantalla: 5 },
            Familia::Navi2 => Mensajes { calibrar: 0x36, reloj_maximo: 0x1e, minimo_obligado: 0x1b, reloj_pantalla: 8 },
            Familia::Navi31 | Familia::Navi33 => {
                Mensajes { calibrar: 0x36, reloj_maximo: 0x1e, minimo_obligado: 0x1b, reloj_pantalla: 11 }
            }
            Familia::Navi4 => Mensajes { calibrar: 0x36, reloj_maximo: 0x1e, minimo_obligado: 0x1b, reloj_pantalla: 9 },
        }
    }

    /// La función del ventilador automático en la máscara.
    fn ventilador(&self) -> u8 {
        match self.familia {
            Familia::Navi1 | Familia::Navi2 => 32,
            Familia::Navi31 | Familia::Navi33 => 30,
            Familia::Navi4 => 29,
        }
    }

    fn encender(&self, regs: &dyn Registros, hdp: &dyn Generacion, bufer: &dyn Bufer) -> R<String> {
        self.seguir(regs, hdp, bufer).map_err(|f| {
            // A medias, que al menos el ventilador lo lleve el procesador.
            match gobierno_del_ventilador(regs, buzon_de(self.mp1), FUNCIONES_POR_MITADES, self.ventilador(), true) {
                Ok(()) => Falla::nueva(format!("{f}; el ventilador queda automático")),
                Err(g) => Falla::nueva(format!("{f}; el ventilador sigue como lo dejó el BIOS ({g})")),
            }
        })
    }

    fn seguir(&self, regs: &dyn Registros, hdp: &dyn Generacion, bufer: &dyn Bufer) -> R<String> {
        let buzon: Buzon = buzon_de(self.mp1);
        let m = self.mensajes();
        let mandar = |que: &str, mensaje: u32, argumento: u32| hablar(regs, buzon, que, mensaje, argumento);
        let programa = mandar("versión", VERSION, 0)?;
        if self.familia == Familia::Navi1 {
            mandar("pantallas encendidas", PANTALLAS, 0)?;
        }
        let d = bufer.direccion();
        mandar("lugar de las tablas, parte alta", TABLAS_ALTA, (d >> 32) as u32)?;
        mandar("lugar de las tablas, parte baja", TABLAS_BAJA, d as u32)?;
        let subir = |tabla: &[u8]| -> R<()> {
            if tabla.len() > bufer.largo() {
                return Err(Falla::nueva(format!("tabla de potencia de {:#x} bytes: no cabe", tabla.len())));
            }
            poner_bytes(bufer, 0, tabla);
            hdp.vaciar_hdp(regs);
            mandar("subir la tabla de potencia", TABLA_AL_PROCESADOR, TABLA_POTENCIA).map(drop)
        };
        match &self.tabla {
            Tabla::Armada(t) if !self.protegida => subir(t)?,
            Tabla::Propia { combinada, potencia, largo, placa_en, placa } if !self.protegida => {
                mandar("traer la tabla de potencia", TABLA_A_MEMORIA, TABLA_COMBINADA)?;
                hdp.invalidar_hdp(regs);
                if *combinada > bufer.largo() {
                    return Err(Falla::nueva("tabla de potencia combinada: no cabe"));
                }
                let entera: Vec<u8> = (0..*combinada / 4).flat_map(|i| sacar32(bufer, i * 4).to_le_bytes()).collect();
                let mut suya = tramo(&entera, *potencia, *largo)?.to_vec();
                let destino = suya.get_mut(*placa_en..placa_en.saturating_add(placa.len()));
                destino.ok_or_else(|| Falla::nueva("tabla de potencia corta"))?.copy_from_slice(placa);
                subir(&suya)?;
            }
            _ => {}
        }
        mandar("calibrar", m.calibrar, 0)?;
        let mut funciones = self.funciones;
        if self.familia == Familia::Navi31 && programa < GFXOFF_DESDE {
            funciones &= !(1 << 19);
        }
        mandar("funciones permitidas, parte alta", PERMITIDAS_ALTA, (funciones >> 32) as u32)?;
        mandar("funciones permitidas, parte baja", PERMITIDAS_BAJA, funciones as u32)?;
        if self.familia == Familia::Navi2 && programa >= SEGUNDO_USB_DESDE {
            let hay = u32::from(self.capacidades_firmware & CAPACIDAD_SEGUNDO_USB != 0);
            mandar("segundo puerto USB", SEGUNDO_USB, hay)?;
        }
        mandar("encender las funciones", ENCENDER_FUNCIONES, 0)?;

        // La pantalla no le avisa todavía cuándo se puede cambiar de reloj: los
        // que la alimentan quedan en su máximo para que no parpadee.
        let mut topes = Vec::new();
        for (que, reloj) in [("memoria", RELOJ_MEMORIA), ("lectura de la pantalla", m.reloj_pantalla)] {
            let tope = mandar("reloj máximo", m.reloj_maximo, reloj << 16).and_then(|v| {
                let mhz = v & 0xffff;
                if mhz == 0 {
                    return Err(Falla::nueva("no lo dice"));
                }
                mandar("mínimo obligado", m.minimo_obligado, reloj << 16 | mhz).map(|_| mhz)
            });
            topes.push(match tope {
                Ok(mhz) => format!("{que} en {mhz} MHz"),
                Err(f) => format!("{que} sin fijar ({f})"),
            });
        }
        Ok(format!(
            "programa {programa:#x}, gráficos {:?}, funciones {funciones:#018x}{}, {}",
            self.gc,
            if self.protegida { ", tabla protegida por el PSP" } else { "" },
            topes.join(", ")
        ))
    }
}
