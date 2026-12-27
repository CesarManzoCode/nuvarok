//! Qué chip es y qué cambia de uno a otro: la generación del motor gráfico y
//! las versiones de los bloques que lo rodean. Todo lo demás de `motor` decide
//! con esto.

use crate::base::aparato::Identidad;
use crate::base::chips::Chip;
use crate::base::descubrimiento::Tabla;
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
    pub mp0: Version,
    pub mp1: Version,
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
            mp0: version(Bloque::Mp0)?,
            mp1: version(Bloque::Mp1)?,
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
            "{} ({:?}): GC {:?}, MMHUB {:?}, SDMA {:?}, MP0 {:?}, MP1 {:?}, NBIF {:?}, OSSSYS {:?}, HDP {:?}",
            self.nombre, self.gen_, self.gc, self.mmhub, self.sdma, self.mp0, self.mp1, self.nbif, self.osssys, self.hdp
        )
    }
}
