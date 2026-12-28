//! Qué chip es y qué cambia de uno a otro: la generación del motor gráfico y
//! las versiones de los bloques que lo rodean. Todo lo demás de `motor` decide
//! con esto.

use crate::base::aparato::Identidad;
use crate::base::chips::Chip;
use crate::base::descubrimiento::{Tabla, posicion_de, u16_en, u32_en};
use crate::interfaz::{Bloque, Falla, R};
use alloc::format;
use alloc::string::String;

pub type Version = (u8, u8, u8);

/// Generaciones del bloque de gráficos con los registros en el mismo lugar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Gen {
    /// GCN 5: Vega y Raven.
    G9,
    /// RDNA 1.
    G10,
    /// RDNA 2.
    G103,
    /// RDNA 3 y 3.5.
    G11,
    /// RDNA 4.
    G12,
}

/// Cómo se le carga el microcódigo al motor gráfico.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Carga {
    /// El PSP pone cada pieza en su procesador.
    Pieza,
    /// El PSP las deja en su memoria y el RLC las reparte al arrancar.
    Autocarga,
}

/// Cuántas piezas de sombreado trae el chip de fábrica, contando las apagadas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reparto {
    pub motores: u32,
    /// Arreglos de cada motor.
    pub arreglos: u32,
    /// CU (GCN) o pares de CU (RDNA) de cada arreglo.
    pub unidades: u32,
    /// Salidas de color (RB) de cada motor.
    pub salidas: u32,
    /// Trazadores de cada motor.
    pub trazadores: u32,
    /// Empacadores de cada trazador.
    pub empacadores: u32,
}

/// Los que no traen esos datos en su tabla: los que AMD publica aparte con su
/// microcódigo (`*_gpu_info.bin`). De Vega 20 no hay.
fn reparto_fijo(gc: Version) -> Option<Reparto> {
    let (motores, arreglos, unidades, salidas, trazadores, empacadores) = match gc {
        (9, 0, 1) => (4, 1, 16, 4, 1, 1),
        (9, 2, 1) => (4, 1, 5, 2, 1, 1),
        (9, 1, 0) => (1, 1, 11, 2, 1, 1),
        (9, 2, 2) => (1, 1, 3, 1, 1, 1),
        (10, 1, 10 | 2) => (2, 2, 5, 8, 2, 2),
        (10, 1, 1) => (1, 2, 6, 8, 2, 2),
        _ => return None,
    };
    Some(Reparto { motores, arreglos, unidades, salidas, trazadores, empacadores })
}

/// La parte del motor gráfico de la tabla de descubrimiento (la número 1).
fn reparto_de_tabla(d: &[u8]) -> Option<Reparto> {
    const FIRMA: u32 = 0x4347;
    let p = posicion_de(d, 1)?;
    // Solo la forma 1 (la 2 es de tarjetas de cálculo que aquí no entran).
    if u32_en(d, p).ok()? != FIRMA || u16_en(d, p + 4).ok()? != 1 {
        return None;
    }
    let campo = |n: usize| u32_en(d, p + 12 + n * 4).ok();
    let r = Reparto {
        motores: campo(0)?,
        arreglos: campo(16)?,
        unidades: campo(1)?.checked_add(campo(2)?)?,
        salidas: campo(3)?,
        trazadores: campo(15)?,
        empacadores: campo(17)?,
    };
    // Fuera de lo que cabe en los registros, la tabla no sirve.
    let bien = (1..=8).contains(&r.motores)
        && (1..=2).contains(&r.arreglos)
        && (1..=16).contains(&r.unidades)
        && (1..=32).contains(&r.salidas)
        && r.trazadores <= 16
        && r.empacadores <= 16;
    bien.then_some(r)
}

/// Identificadores de hardware de las instancias del SDMA.
const COPIADORES: [u16; 4] = [42, 43, 68, 69];

#[derive(Clone, Copy, Debug)]
pub struct Perfil {
    pub nombre: &'static str,
    pub integrada: bool,
    pub aparato: u16,
    pub revision: u8,
    pub gen_: Gen,
    pub gc: Version,
    pub mmhub: Version,
    pub osssys: Version,
    pub hdp: Version,
    pub nbif: Version,
    pub sdma: Version,
    /// Cuántas instancias del SDMA trae.
    pub copiadores: u32,
    pub mp0: Version,
    pub mp1: Version,
    /// `None`: ni la tabla del chip ni los datos de AMD lo dicen.
    pub reparto: Option<Reparto>,
}

impl Perfil {
    pub fn de(chip: &Chip, identidad: &Identidad, tabla: &Tabla) -> R<Perfil> {
        let version = |b: Bloque| {
            tabla.version(b).ok_or_else(|| Falla::nueva(format!("la tabla de bloques no nombra {b:?}, que el motor necesita")))
        };
        let gc = version(Bloque::Gc)?;
        let gen_ = match gc {
            (9, 0..=2, _) | (9, 4, 0) => Gen::G9,
            (10, 1, _) => Gen::G10,
            (10, 3, _) => Gen::G103,
            (11, _, _) => Gen::G11,
            (12, 0, _) => Gen::G12,
            _ => return Err(Falla::nueva(format!("no soportado: motor gráfico {gc:?}"))),
        };
        Ok(Perfil {
            nombre: chip.nombre,
            integrada: chip.integrada,
            aparato: identidad.aparato,
            revision: identidad.revision,
            gen_,
            gc,
            mmhub: version(Bloque::Mmhub)?,
            osssys: version(Bloque::Osssys)?,
            hdp: version(Bloque::Hdp)?,
            nbif: version(Bloque::Nbif)?,
            sdma: version(Bloque::Sdma0)?,
            copiadores: tabla.ips.iter().filter(|i| COPIADORES.contains(&i.identificador)).count().max(1) as u32,
            mp0: version(Bloque::Mp0)?,
            mp1: version(Bloque::Mp1)?,
            reparto: reparto_de_tabla(&tabla.crudo).or_else(|| reparto_fijo(gc)),
        })
    }

    pub fn carga(&self) -> Carga {
        if self.gen_ == Gen::G9 { Carga::Pieza } else { Carga::Autocarga }
    }

    /// Picasso comparte la versión de gráficos con Raven; los distingue el
    /// número del aparato.
    pub fn picasso(&self) -> bool {
        self.gc == (9, 1, 0) && self.aparato == 0x15d8
    }

    /// Un acceso sin página se repite hasta que la haya (y `Espacios::desviar`
    /// se la da) en vez de fallar de una vez.
    pub fn reintenta(&self) -> bool {
        matches!(self.gc, (9, 1, 0) | (9, 2, 1) | (9, 2, 2))
    }

    /// Los RDNA 3 y 4 reparten sus colas con un procesador propio (MES).
    pub fn con_mes(&self) -> bool {
        self.gen_ >= Gen::G11
    }

    pub fn texto(&self) -> String {
        format!(
            "{} ({:?}): GC {:?}, MMHUB {:?}, SDMA {:?} ({}), MP0 {:?}, MP1 {:?}, NBIF {:?}, OSSSYS {:?}, HDP {:?}",
            self.nombre, self.gen_, self.gc, self.mmhub, self.sdma, self.copiadores, self.mp0, self.mp1, self.nbif, self.osssys, self.hdp
        )
    }
}
