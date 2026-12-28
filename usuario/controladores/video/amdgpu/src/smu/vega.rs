//! La puesta en marcha del procesador de energía de Vega 10, 12 y 20, con su
//! microcódigo ya cargado por el PSP: se le sube la tabla de potencia y se
//! encienden sus funciones. En Vega 10 la tabla se arma (`vega10`); en Vega 12 y
//! 20 viene en el BIOS y solo se le pone lo propio de la placa. Fuentes en
//! `docs/investigacion/externa/I-124.md`.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::energia::{Buzon, VERSION, buzon_de};
use super::familias::{FUNCIONES_ENTERAS, FUNCIONES_POR_MITADES, Funciones};
use super::tarjeta::conmutar_funciones;
use super::v12::hablar;
use super::vega10;
use crate::atom::{Atom, Orden};
use crate::base::aparato::Identidad;
use crate::base::chips::Version;
use crate::gpu::generacion::Generacion;
use crate::gpu::registros::poner_bytes;
use crate::interfaz::{Bufer, Falla, R, Registros};

/// Tablas de datos del BIOS.
const DATOS_PLACA: usize = 2;
const DATOS_FIRMWARE: usize = 4;
const DATOS_POTENCIA: usize = 15;

/// Dónde va, en la tabla de Vega 12 o 20, lo que se copia de la placa.
struct Copiada {
    /// La revisión mínima de la tabla del BIOS, dónde empieza la del procesador
    /// dentro de ella y cuánto mide.
    revision: u8,
    en: usize,
    largo: usize,
    /// La de la placa: formato, contenido y desde qué byte se copia.
    placa: (u8, u8, usize),
    /// El tramo de la tabla que se llena con ella.
    tramo: (usize, usize),
    /// Bytes que quedan en cero: ensanchar el espectro de la memoria y del SoC.
    sin_ensanchar: &'static [usize],
}

const VEGA12: Copiada =
    Copiada { revision: 9, en: 236, largo: 980, placa: (4, 1, 4), tramo: (844, 916), sin_ensanchar: &[900, 904] };
const VEGA20: Copiada =
    Copiada { revision: 11, en: 474, largo: 1256, placa: (4, 4, 16), tramo: (932, 1184), sin_ensanchar: &[976] };
/// La versión de la tabla de Vega 20, en su primera palabra.
const VERSION_TABLA_VEGA20: u32 = 3;

#[derive(Clone, Debug)]
enum Chip {
    Vega10(vega10::Armada),
    Vega12 { tabla: Vec<u8> },
    Vega20 { tabla: Vec<u8> },
}

/// Lo que se sabe de la tarjeta antes de hablar con el procesador.
#[derive(Clone, Debug)]
pub struct Vega {
    mp1: Version,
    chip: Chip,
    /// El reloj DCEF con que arrancó, en 10 kHz; 0 si no se pudo saber.
    dcef: u32,
    /// Vega 10: esta placa trae un programa que no dice su interfaz igual.
    interfaz_libre: bool,
}

/// El reloj DCEF de arranque, en 10 kHz. Su número cambia con la revisión de la
/// tabla de datos del firmware.
fn dcef_de_arranque(atom: &mut Atom, regs: &dyn Registros) -> R<u32> {
    let numero = if atom.tabla_datos(DATOS_FIRMWARE)?.contenido >= 2 { 5 } else { 8 };
    let mut p = [0u32; 8];
    p[0] = numero;
    atom.ejecutar(regs, Orden::RelojSmu, &mut p)?;
    Ok(p[0] / 10_000)
}

/// La tabla que trae el BIOS con lo de la placa encima.
fn copiar(atom: &Atom, c: &Copiada) -> R<Vec<u8>> {
    let corta = || Falla::nueva("tabla de potencia: la del BIOS es corta");
    let potencia = atom.tabla_datos(DATOS_POTENCIA)?;
    if potencia.formato < c.revision {
        return Err(Falla::nueva(format!("tabla de potencia de revisión {} que no se conoce", potencia.formato)));
    }
    let mut tabla = potencia.bytes.get(c.en..c.en + c.largo).ok_or_else(corta)?.to_vec();
    let placa = atom.tabla_datos(DATOS_PLACA)?;
    let (formato, contenido, desde) = c.placa;
    if (placa.formato, placa.contenido) != (formato, contenido) {
        return Err(Falla::nueva(format!(
            "tabla de potencia: datos de la placa de formato {}.{} que no se conoce",
            placa.formato, placa.contenido
        )));
    }
    let (en, hasta) = c.tramo;
    let suyos = placa.bytes.get(desde..desde + (hasta - en)).ok_or_else(corta)?;
    tabla.get_mut(en..hasta).ok_or_else(corta)?.copy_from_slice(suyos);
    for &b in c.sin_ensanchar {
        *tabla.get_mut(b).ok_or_else(corta)? = 0;
    }
    Ok(tabla)
}

/// Lee del BIOS lo que hace falta. Se llama antes de arrancar los motores.
pub fn preparar(mp1: Version, gc: Version, identidad: &Identidad, atom: &mut Atom, regs: &dyn Registros) -> R<Vega> {
    let dcef = dcef_de_arranque(atom, regs).unwrap_or(0);
    let chip = match (mp1, gc) {
        ((9, 0, _), (9, 0, _)) => Chip::Vega10(vega10::armar(atom, regs)?),
        ((9, 0, _), (9, 2, _)) => Chip::Vega12 { tabla: copiar(atom, &VEGA12)? },
        ((11, 0, 2), _) => {
            let tabla = copiar(atom, &VEGA20)?;
            let version = tabla.get(..4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
            if version != VERSION_TABLA_VEGA20 {
                return Err(Falla::nueva(format!("tabla de potencia de Vega 20 de versión {version}")));
            }
            Chip::Vega20 { tabla }
        }
        _ => return Err(Falla::nueva(format!("no se sabe poner en marcha el procesador de energía {mp1:?} con {gc:?}"))),
    };
    let interfaz_libre = identidad.aparato == 0x687f && matches!(identidad.revision, 0xc0 | 0xc1 | 0xc3);
    Ok(Vega { mp1, chip, dcef, interfaz_libre })
}

/// Mensajes de Vega 10.
mod v10 {
    pub const INTERFAZ: u32 = 0x03;
    pub const TOPE_POTENCIA: u32 = 0x08;
    pub const TABLAS_ALTA: u32 = 0x09;
    pub const TABLAS_BAJA: u32 = 0x0a;
    pub const TABLA_AL_PROCESADOR: u32 = 0x0e;
    pub const TELEMETRIA: u32 = 0x14;
    pub const PISO_DE_TENSION: u32 = 0x1a;
    pub const MINIMO_DE_MEMORIA: u32 = 0x24;
    pub const DCEF_EN_SUENO: u32 = 0x40;
    pub const TEMPERATURA_OBJETIVO: u32 = 0x4a;
    pub const PANTALLAS: u32 = 0x56;
    pub const AFINAR_ACG: u32 = 0x5c;
    pub const PREPARAR_ACG: u32 = 0x5f;
    /// La versión de la interfaz cuyas tablas son las de aquí.
    pub const VERSION_DE_INTERFAZ: u32 = 0x0e;
}

/// Mensajes de Vega 12 y 20.
mod v12 {
    pub const PERMITIDAS_BAJA: u32 = 0x04;
    pub const PERMITIDAS_ALTA: u32 = 0x05;
    pub const ENCENDER_TODO: u32 = 0x06;
    pub const TABLAS_ALTA: u32 = 0x10;
    pub const TABLAS_BAJA: u32 = 0x11;
    pub const TABLA_AL_PROCESADOR: u32 = 0x15;
    pub const AFINAR: u32 = 0x18;
    pub const MINIMO_OBLIGADO: u32 = 0x28;
    pub const RELOJ_MAXIMO: u32 = 0x2b;
    pub const DCEF_EN_SUENO: u32 = 0x36;
    pub const PANTALLAS: u32 = 0x47;
    pub const AFINAR_ACG: u32 = 0x4d;
    pub const RAZON_DE_FCLK: u32 = 0x4e;
    pub const NEGAR_GFXOFF: u32 = 0x52;
    pub const AFINAR_AFLL: u32 = 0x57;
    /// UCLK y DCEFCLK en `PPCLK`.
    pub const MEMORIA: u32 = 5;
    pub const PANTALLA: u32 = 6;
    /// Vega 12 permite las 29 funciones; Vega 20, sin los sueños profundos, y
    /// la de ECC solo desde cierta versión.
    pub const DE_VEGA12: u64 = 0x1fff_ffff;
    pub const DE_VEGA20: u64 = 0x1_1ffb_e3ff;
    pub const ECC: u64 = 1 << 33;
    pub const ECC_DESDE: u32 = 0x28_2100;
}

/// Funciones de Vega 10, por su bit.
mod f10 {
    pub const PRELECTOR: u64 = 1 << 0;
    /// Las que se arrancan juntas: prelector, gráficos, memoria, SoC, enlace y DCEF.
    pub const RELOJES: u64 = 0x30f;
    pub const ULV: u64 = 1 << 6;
    pub const AVFS: u64 = 1 << 10;
    /// Sueño profundo de gráficos, SoC, LCLK y DCEF.
    pub const SUENOS: u64 = 1 << 11 | 1 << 12 | 1 << 13 | 1 << 19;
    pub const CONSUMO: u64 = 1 << 14 | 1 << 15;
    pub const TERMICA: u64 = 1 << 16;
    pub const REGULADOR_CALIENTE: u64 = 1 << 21;
    pub const CORTE_CRITICO: u64 = 1 << 23;
    pub const LUCES: u64 = 1 << 24;
    pub const VENTILADOR: u64 = 1 << 25;
    pub const ACG: u64 = 1 << 28;
}

/// El bit de la función del ventilador automático.
const VENTILADOR_VEGA10: u64 = f10::VENTILADOR;
const VENTILADOR_VEGA12: u64 = 1 << 24;

impl Vega {
    fn funciones(&self) -> Funciones {
        match self.chip {
            Chip::Vega10(_) => FUNCIONES_ENTERAS,
            _ => FUNCIONES_POR_MITADES,
        }
    }

    /// Sube la tabla y enciende las funciones.
    pub fn encender(&self, regs: &dyn Registros, hdp: &dyn Generacion, bufer: &dyn Bufer) -> R<String> {
        let buzon = buzon_de(self.mp1);
        let r = match &self.chip {
            Chip::Vega10(a) => self.vega10(a, buzon, regs, hdp, bufer),
            Chip::Vega12 { tabla } => self.copiada(tabla, false, buzon, regs, hdp, bufer),
            Chip::Vega20 { tabla } => self.copiada(tabla, true, buzon, regs, hdp, bufer),
        };
        r.map_err(|f| {
            // A medias, que al menos el ventilador lo lleve el procesador.
            let ventilador = match self.chip {
                Chip::Vega10(_) => VENTILADOR_VEGA10,
                _ => VENTILADOR_VEGA12,
            };
            match conmutar_funciones(regs, buzon, self.funciones(), "ventilador automático", ventilador, true) {
                Ok(()) => Falla::nueva(format!("{f}; el ventilador queda automático")),
                Err(g) => Falla::nueva(format!("{f}; el ventilador sigue como lo dejó el BIOS ({g})")),
            }
        })
    }

    fn vega10(
        &self,
        a: &vega10::Armada,
        buzon: Buzon,
        regs: &dyn Registros,
        hdp: &dyn Generacion,
        bufer: &dyn Bufer,
    ) -> R<String> {
        let mandar = |que: &str, mensaje: u32, argumento: u32| hablar(regs, buzon, que, mensaje, argumento);
        let encender = |que: &str, mascara: u64| conmutar_funciones(regs, buzon, FUNCIONES_ENTERAS, que, mascara, true);
        let programa = mandar("versión", VERSION, 0)?;
        let interfaz = mandar("versión de la interfaz", v10::INTERFAZ, 0)?;
        if interfaz != v10::VERSION_DE_INTERFAZ && !self.interfaz_libre {
            return Err(Falla::nueva(format!(
                "el procesador de energía habla la interfaz {interfaz:#x} y la tabla es de la {:#x}: falta un microcódigo más nuevo",
                v10::VERSION_DE_INTERFAZ
            )));
        }
        let d = bufer.direccion();
        mandar("lugar de las tablas, parte alta", v10::TABLAS_ALTA, (d >> 32) as u32)?;
        mandar("lugar de las tablas, parte baja", v10::TABLAS_BAJA, d as u32)?;
        if a.tension_arranque != 0 {
            // Hasta que los relojes anden, el SoC no baja de su tensión de arranque.
            mandar("piso de tensión", v10::PISO_DE_TENSION, a.tension_arranque.saturating_mul(4))?;
        }
        if self.dcef != 0 {
            mandar("reloj DCEF en sueño", v10::DCEF_EN_SUENO, self.dcef / 100)?;
        }
        mandar("telemetría del regulador", v10::TELEMETRIA, a.telemetria)?;
        poner_bytes(bufer, 0, &a.tabla);
        hdp.vaciar_hdp(regs);
        mandar("subir la tabla de potencia", v10::TABLA_AL_PROCESADOR, 0)?;
        encender("ajuste de tensión (AVFS)", f10::AVFS)?;
        let mut notas = String::new();
        // El generador de reloj adaptativo solo lo trae el programa de versión 5.
        if programa >> 24 == 5 {
            encender("prelector", f10::PRELECTOR)?;
            mandar("preparar ACG", v10::PREPARAR_ACG, 0)?;
            match mandar("afinar ACG", v10::AFINAR_ACG, 0) {
                Ok(1) => encender("ACG", f10::ACG)?,
                _ => notas += ", ACG sin afinar",
            }
        }
        encender("corte por temperatura crítica", f10::CORTE_CRITICO)?;
        encender("protección térmica", f10::TERMICA)?;
        if let Some(objetivo) = a.ventilador {
            mandar("temperatura objetivo del ventilador", v10::TEMPERATURA_OBJETIVO, objetivo)?;
            encender("ventilador automático", f10::VENTILADOR)?;
        }
        encender("aviso del regulador caliente", f10::REGULADOR_CALIENTE)?;
        encender("sueños profundos", f10::SUENOS)?;
        encender("relojes", f10::RELOJES)?;
        if let Err(f) = encender("luces de actividad", f10::LUCES) {
            notas += &format!(", sin luces ({f})");
        }
        mandar("quitar el piso de tensión", v10::PISO_DE_TENSION, 0)?;
        encender("límites de consumo y corriente", f10::CONSUMO)?;
        mandar("límite de consumo", v10::TOPE_POTENCIA, a.potencia)?;
        encender("reposo de baja tensión", f10::ULV)?;
        mandar("pantallas", v10::PANTALLAS, 0)?;
        // La pantalla no le avisa cuándo se puede cambiar el reloj de la
        // memoria: queda en su escalón más alto para que no parpadee.
        if let Err(f) = mandar("escalón mínimo de la memoria", v10::MINIMO_DE_MEMORIA, 3) {
            notas += &format!(", memoria sin fijar ({f})");
        }
        Ok(format!("Vega 10: programa {programa:#x}, tabla de potencia subida, límite {} W{notas}", a.potencia))
    }

    fn copiada(
        &self,
        tabla: &[u8],
        vega20: bool,
        buzon: Buzon,
        regs: &dyn Registros,
        hdp: &dyn Generacion,
        bufer: &dyn Bufer,
    ) -> R<String> {
        let mandar = |que: &str, mensaje: u32, argumento: u32| hablar(regs, buzon, que, mensaje, argumento);
        let programa = mandar("versión", VERSION, 0)?;
        mandar("pantallas", v12::PANTALLAS, 0)?;
        let permitidas = match (vega20, programa >= v12::ECC_DESDE) {
            (false, _) => v12::DE_VEGA12,
            (true, true) => v12::DE_VEGA20 | v12::ECC,
            (true, false) => v12::DE_VEGA20,
        };
        mandar("funciones permitidas, parte alta", v12::PERMITIDAS_ALTA, (permitidas >> 32) as u32)?;
        mandar("funciones permitidas, parte baja", v12::PERMITIDAS_BAJA, permitidas as u32)?;
        let d = bufer.direccion();
        mandar("lugar de las tablas, parte alta", v12::TABLAS_ALTA, (d >> 32) as u32)?;
        mandar("lugar de las tablas, parte baja", v12::TABLAS_BAJA, d as u32)?;
        if self.dcef != 0 {
            mandar("reloj DCEF en sueño", v12::DCEF_EN_SUENO, self.dcef / 100)?;
        }
        poner_bytes(bufer, 0, tabla);
        hdp.vaciar_hdp(regs);
        mandar("subir la tabla de potencia", v12::TABLA_AL_PROCESADOR, 0)?;
        let mut notas = String::new();
        if vega20 {
            mandar("afinar", v12::AFINAR, 0)?;
            mandar("afinar los lazos de reloj", v12::AFINAR_AFLL, 0)?;
        } else {
            if mandar("afinar ACG", v12::AFINAR_ACG, 0)? != 1 {
                return Err(Falla::nueva("el procesador de energía no pudo afinar su generador de reloj (ACG)"));
            }
        }
        mandar("encender las funciones", v12::ENCENDER_TODO, 0)?;
        if vega20 {
            mandar("razón entre relojes", v12::RAZON_DE_FCLK, 0)?;
        }
        // El motor gráfico no se apaga solo mientras nadie lo pida.
        if let Err(f) = mandar("negar GFXOFF", v12::NEGAR_GFXOFF, 0) {
            notas += &format!(", GFXOFF sin negar ({f})");
        }
        for (que, reloj) in [("memoria", v12::MEMORIA), ("lectura de la pantalla", v12::PANTALLA)] {
            let tope = mandar("reloj máximo", v12::RELOJ_MAXIMO, reloj << 16).and_then(|v| {
                let mhz = v & 0xffff;
                if mhz == 0 {
                    return Err(Falla::nueva("no lo dice"));
                }
                mandar("mínimo obligado", v12::MINIMO_OBLIGADO, reloj << 16 | mhz).map(|_| mhz)
            });
            notas += &match tope {
                Ok(mhz) => format!(", {que} en {mhz} MHz"),
                Err(f) => format!(", {que} sin fijar ({f})"),
            };
        }
        let chip = if vega20 { "Vega 20" } else { "Vega 12" };
        Ok(format!("{chip}: programa {programa:#x}, tabla de potencia subida, funciones {permitidas:#x}{notas}"))
    }
}
