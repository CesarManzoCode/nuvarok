//! El puente con el bus (NBIO o NBIF): quién recibe cada campana, cómo se
//! avisa de las interrupciones y los ajustes que pide cada versión.

use super::perfil::Perfil;
use crate::gpu::registros::*;
use crate::ih::v4::Ajustes;
use crate::interfaz::{Bloque, Falla, R, Registros};
use alloc::format;

/// Cómo se dice qué campanas son de cada bloque.
#[derive(Clone, Copy, Debug)]
enum Reparto {
    /// Un registro por bloque con el principio y el largo: el del SDMA (con los
    /// bits de su largo) y el del IH.
    Rangos { copias: Reg, largo: u32, ih: Reg },
    /// Una tabla con una entrada por destino: CP, IH, SDMA y RLC.
    Tabla(Reg),
}

#[derive(Clone, Copy, Debug)]
pub struct Puente {
    control: Reg,
    pagina: Reg,
    reparto: Reparto,
    /// Bits de fábrica que hay que quitar para que un reinicio del aparato no
    /// arrastre a otra de sus funciones.
    ajuste: Option<(Reg, u32)>,
}

const fn nbif(segmento: usize, r: u32) -> Reg {
    Reg(Bloque::Nbif, segmento, r)
}

const RANGO_DESDE: u32 = 0xffc;
const LARGO_CORTO: u32 = 0x1f_0000;
const LARGO_DE_COPIAS: u32 = 0xff_0000;

const ANTIGUO: Reparto = Reparto::Rangos { copias: nbif(2, 0x1d0), largo: LARGO_CORTO, ih: nbif(2, 0x1d2) };
const EN_GDC: Reparto = Reparto::Rangos { copias: nbif(3, 0x4f_0af0), largo: LARGO_CORTO, ih: nbif(3, 0x4f_0af2) };
const EN_GDC_JUNTAS: Reparto = Reparto::Rangos { copias: nbif(3, 0x4f_0afb), largo: LARGO_DE_COPIAS, ih: nbif(3, 0x4f_0af2) };

// Entradas de la tabla de campanas.
const ENTRADA_CP: u32 = 0;
const ENTRADA_IH: u32 = 1;
const ENTRADA_COPIAS: u32 = 2;
const ENTRADA_RLC: u32 = 3;
const ENTRADAS: u32 = 6;

/// Una entrada: encendida, a qué puerto va y con qué parte alta; sin largo,
/// recibe lo que no sea de las demás.
fn entrada(puerto: u32, desde: u32, largo: u32) -> u32 {
    1 | puerto << 1 | desde << 7 & 0x1_ff80 | largo << 17 & 0x1fe_0000 | 3 << 28
}

impl Puente {
    pub fn de(p: &Perfil) -> R<Puente> {
        let (control, pagina) = match p.nbif {
            (7, 7, _) => (nbif(5, 0x8e11), nbif(5, 0x8e12)),
            _ => (INTERRUPCION_CONTROL, INTERRUPCION_PAGINA),
        };
        let reparto = match p.nbif {
            (6, 1 | 2, _) | (7, 0 | 4, _) | (2, 1 | 3 | 5, _) | (3, 3, _) => ANTIGUO,
            (7, 2 | 3 | 5, _) => EN_GDC,
            (7, 7 | 11, _) => EN_GDC_JUNTAS,
            (4, 3, _) => Reparto::Tabla(nbif(3, 0x4f_7640)),
            (6, 3, 1) => Reparto::Tabla(nbif(2, 0x1cb)),
            v => return Err(Falla::nueva(format!("no soportado: puente del bus {v:?}"))),
        };
        let ajuste = match p.nbif {
            (2, 5, 0) => Some((NBIF_AJUSTE_FUNCION6, 1 << 23)),
            (7, 7, 0) | (7, 11, 0..=4) => Some((nbif(5, 0xd284), 1 << 23)),
            (4, 3, 0) | (6, 3, 1) => Some((nbif(5, 0xd102), 1 << 7)),
            (7, 3, 0) | (7, 5, 1) => Some((nbif(5, 0xd802), 1 << 7)),
            _ => None,
        };
        Ok(Puente { control, pagina, reparto, ajuste })
    }

    /// Lo que el manejador de interrupciones necesita del puente. Su puntero de
    /// lectura va por registro, así que no se le da ninguna campana.
    pub fn interrupciones(&self, osssys: (u8, u8, u8)) -> R<Ajustes> {
        let rango = match self.reparto {
            Reparto::Rangos { ih, .. } => (ih, RANGO_DESDE | LARGO_CORTO),
            Reparto::Tabla(t) => (t.mas(ENTRADA_IH), u32::MAX),
        };
        Ajustes::de((osssys.0, osssys.1), self.control, self.pagina, rango)
            .ok_or_else(|| Falla::nueva(format!("no soportado: manejador de interrupciones {osssys:?}")))
    }

    pub fn preparar(&self, regs: &dyn Registros) {
        if let Reparto::Tabla(t) = self.reparto {
            for i in 0..ENTRADAS {
                t.mas(i).escribir(regs, 0);
            }
        }
        if let Some((r, bits)) = self.ajuste {
            r.cambiar(regs, bits, 0);
        }
        CAMPANAS_ABIERTAS.cambiar(regs, 1, 1);
    }

    /// Las campanas del motor gráfico, donde hay que darlas de alta.
    pub fn abrir_graficos(&self, regs: &dyn Registros) {
        if let Reparto::Tabla(t) = self.reparto {
            t.mas(ENTRADA_CP).escribir(regs, entrada(3, 0, 0));
            t.mas(ENTRADA_RLC).escribir(regs, entrada(6, 0, 0));
        }
    }

    /// Las de una instancia del motor de copias: desde la palabra `desde`, `largo`
    /// palabras. Donde hay un solo rango para todas, lo pone la primera.
    pub fn abrir_copias(&self, regs: &dyn Registros, instancia: u32, desde: u32, largo: u32) {
        match self.reparto {
            Reparto::Rangos { largo: LARGO_DE_COPIAS, .. } | Reparto::Tabla(_) if instancia > 0 => {}
            Reparto::Rangos { copias, largo: bits, .. } => {
                copias.mas(instancia).cambiar(regs, RANGO_DESDE | bits, desde << 2 & RANGO_DESDE | largo << 16 & bits);
            }
            Reparto::Tabla(t) => t.mas(ENTRADA_COPIAS).escribir(regs, entrada(0xe, desde, largo)),
        }
    }
}
