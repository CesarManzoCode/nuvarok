//! El candado del SFC al reiniciar un motor de video sin el GuC (gen 11, 12 y
//! DG1). El SFC lo comparten dos VDBOX y su VEBOX: reiniciar el motor que lo
//! tiene sin avisar lo deja tomado para siempre. Antes se le pide que lo
//! retenga; si de verdad es suyo, el SFC se reinicia con él. Registros y
//! secuencia: i915. Investigación: I-131.

use controlador::fallo::Fallo;

use crate::chip::Chip;
use crate::gt::{Clase, Gt, Unidad};

/// Desde la base de un VDBOX.
const VIDEO_RETENER: u32 = 0x88c;
/// El bit 0, si MFX lo usa; el 1, que quedó retenido.
const VIDEO_ESTADO: u32 = 0x890;
/// Lo mismo para HCP, en gen 12.
const HCP_ESTADO: u32 = 0x2914;

/// Desde la base de una VEBOX.
const MEJORA_RETENER: u32 = 0x201c;
const MEJORA_RETENIDO: u32 = 0x2018;
const MEJORA_USO: u32 = 0x2014;

const EN_USO: u32 = 1 << 0;
const PLAZO_US: u64 = 1_000;

/// Los registros del candado vistos desde un motor.
struct Lado {
    retener: u32,
    /// Dónde y con qué bit avisa de que quedó retenido.
    retenido: (u32, u32),
    uso: u32,
    /// El bit de `GDRST` que reinicia este SFC.
    dominio: u32,
}

impl Lado {
    fn de(u: &Unidad) -> Option<Lado> {
        // El primer SFC tiene el bit 17; hay uno por VEBOX y por par de VDBOX.
        match u.clase {
            Clase::Video => Some(Lado {
                retener: u.base + VIDEO_RETENER,
                retenido: (u.base + VIDEO_ESTADO, 1 << 1),
                uso: u.base + VIDEO_ESTADO,
                dominio: 1 << (17 + u.instancia / 2),
            }),
            Clase::MejoraVideo => Some(Lado {
                retener: u.base + MEJORA_RETENER,
                retenido: (u.base + MEJORA_RETENIDO, 1 << 0),
                uso: u.base + MEJORA_USO,
                dominio: 1 << (17 + u.instancia),
            }),
            _ => None,
        }
    }

    fn en_uso(&self, gt: &Gt) -> bool {
        gt.leer(self.uso) & EN_USO != 0
    }
}

/// Si ese motor llega a un SFC. En gen 11, los VDBOX pares de los que hay; en
/// gen 12, los pares y el impar cuyo par apagó el fusible.
fn llega(chip: &Chip, u: &Unidad, motores: &[Unidad]) -> bool {
    match u.clase {
        Clase::MejoraVideo => true,
        Clase::Video if chip.graficos < 1200 => u.logica % 2 == 0,
        Clase::Video => {
            u.instancia % 2 == 0 || !motores.iter().any(|o| o.clase == Clase::Video && o.instancia + 1 == u.instancia)
        }
        _ => false,
    }
}

/// Hace `reiniciar` con el candado puesto si hace falta. Recibe los bits de
/// `GDRST` que hay que sumar a los del motor. Con los motores despiertos.
pub(crate) fn con_candado(
    gt: &Gt,
    chip: &Chip,
    u: &Unidad,
    reiniciar: impl FnOnce(u32) -> Result<(), Fallo>,
) -> Result<(), Fallo> {
    let lado = if (1100..1255).contains(&chip.graficos) { Lado::de(u) } else { None };
    let Some(lado) = lado else {
        return reiniciar(0);
    };
    let motores = gt.motores(chip);
    if !llega(chip, u, &motores) {
        return reiniciar(0);
    }
    if lado.en_uso(gt) {
        return retener(gt, &lado, false, reiniciar);
    }
    // El remedio 14010733141: si quien lo usa es HCP, el candado se le pide a la
    // VEBOX del mismo SFC.
    let de_hcp = u.clase == Clase::Video && chip.graficos >= 1200 && gt.leer(u.base + HCP_ESTADO) & EN_USO != 0;
    let pareja = motores.iter().find(|o| o.clase == Clase::MejoraVideo && o.instancia == u.instancia / 2);
    match pareja.and_then(|p| Some((p, Lado::de(p)?))) {
        Some((p, lado)) if de_hcp => gt.con_motor(p, || retener(gt, &lado, true, reiniciar)),
        _ => reiniciar(0),
    }
}

/// Pide el candado por `lado`, reinicia y lo suelta. `ajeno`: ese lado no es el
/// del motor que se reinicia.
fn retener(gt: &Gt, lado: &Lado, ajeno: bool, reiniciar: impl FnOnce(u32) -> Result<(), Fallo>) -> Result<(), Fallo> {
    gt.cambiar(lado.retener, 0, 1);
    let (r, bit) = lado.retenido;
    let retenido = gt.esperar("el candado del SFC", r, bit, bit, PLAZO_US);
    // Mientras tanto pudo soltarse. El SFC se reinicia si quedó en este motor, o
    // si se pidió por la VEBOX y ella no lo tiene: seguía siendo de HCP.
    let salida = if lado.en_uso(gt) == ajeno {
        reiniciar(0)
    } else {
        retenido.and_then(|_| reiniciar(lado.dominio))
    };
    gt.cambiar(lado.retener, 1, 0);
    salida
}
