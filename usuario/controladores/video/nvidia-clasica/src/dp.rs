//! El lado de la gráfica de un enlace DisplayPort: el SOR, los guiones del
//! VBIOS (tabla BIT «d») y sus niveles eléctricos. El entrenamiento es el de la
//! norma, de `pantalla::enlace`.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::Fallo;
use pantalla::enlace::{self, Ajuste, Capacidades, Enlace, Limites, Patron, Transmisor};

use crate::bios::dcb::Salida;
use crate::bios::guiones::Senas;
use crate::bios::salidas::Dp;
use crate::chip::{Chip, Familia};
use crate::conectores::Conector;
use crate::sor::Sor;
use crate::soporte::{self, Soporte};

/// Guiones de la tabla DisplayPort, por su lugar en ella.
const ANTES: usize = 0;
const DESPUES: usize = 1;
const CON_DISPERSION: usize = 2;
const SIN_DISPERSION: usize = 3;
const APAGAR: usize = 4;

struct Lado<'a, 's> {
    s: &'a mut Soporte<'s>,
    sor: Sor,
    salida: Salida,
    cabeza: u8,
    /// Lleva varios flujos (MST).
    mst: bool,
    tabla: Option<Dp>,
}

impl Lado<'_, '_> {
    fn senas(&self) -> Senas {
        Senas { salida: Some(self.salida), or: self.sor.id, enlace: self.sor.enlace, cabeza: self.cabeza }
    }

    fn guion(&mut self, cual: usize, que: &str) {
        let Some(donde) = self.tabla.as_ref().map(|t| t.guion[cual]) else { return };
        let senas = self.senas();
        soporte::correr(self.s, que, donde, senas);
    }
}

impl Transmisor for Lado<'_, '_> {
    fn limites(&self) -> Limites {
        limites(self.s.chip, &self.salida)
    }

    fn encender(&mut self, enlace: &Enlace) -> Result<(), Fallo> {
        let velocidad = enlace.velocidad.codigo();
        let por_velocidad = self.tabla.as_ref().and_then(|t| t.para_velocidad(self.s.bios, velocidad));
        if let Some(donde) = por_velocidad {
            let senas = self.senas();
            soporte::correr(self.s, "DisplayPort por velocidad", donde, senas);
        }
        // El enlace va con entramado mejorado: lo anuncia el que entrena según
        // lo que admita el monitor.
        self.sor.dp_enlace(self.s.regs, enlace.carriles, velocidad, self.mst, true);
        self.sor.dp_energia(self.s.regs, self.s.chip, enlace.carriles)
    }

    fn patron(&mut self, _enlace: &Enlace, patron: Patron) -> Result<(), Fallo> {
        let n = match patron {
            Patron::Entrenar(n) => n,
            Patron::Normal { .. } => 0,
        };
        self.sor.dp_patron(self.s.regs, self.s.chip, n)
    }

    fn ajustar(&mut self, enlace: &Enlace, ajustes: &[Ajuste]) -> Result<(), Fallo> {
        let tabla = self.tabla.as_ref().ok_or_else(|| {
            Fallo::protocolo("VBIOS: la salida no tiene tabla de niveles DisplayPort")
        })?;
        for (n, a) in ajustes.iter().take(usize::from(enlace.carriles.min(4))).enumerate() {
            let niveles = tabla.niveles(self.s.bios, 0, a.voltaje, a.preenfasis).ok_or_else(|| {
                Fallo::protocolo(format!(
                    "VBIOS: sin niveles DisplayPort para voltaje {} y preénfasis {}",
                    a.voltaje, a.preenfasis
                ))
            })?;
            self.sor.dp_ajuste(self.s.regs, self.s.chip, n as u8, &niveles);
        }
        Ok(())
    }

    fn apagar(&mut self) -> Result<(), Fallo> {
        self.sor.dp_patron(self.s.regs, self.s.chip, 0)?;
        self.sor.dp_energia(self.s.regs, self.s.chip, 0)
    }
}

fn lado<'a, 's>(s: &'a mut Soporte<'s>, sor: Sor, salida: Salida, cabeza: u8, mst: bool) -> Lado<'a, 's> {
    let tabla = Dp::buscar(s.bios, salida.hasht(), salida.hashm());
    Lado { s, sor, salida, cabeza, mst, tabla }
}

/// Lo más que la salida puede.
pub fn limites(chip: &Chip, salida: &Salida) -> Limites {
    Limites {
        carriles: salida.dp_carriles.clamp(1, 4),
        // La DCB dice la velocidad máxima como código de 0,27 GHz.
        simbolo_khz: u32::from(salida.dp_velocidad.max(0x06)) * 27_000,
        voltaje: 3,
        preenfasis: 3,
        patron3: true,
        patron4: chip.familia > Familia::Kepler,
    }
}

/// Entrena el enlace de la salida para un modo de `pixel_khz` a `bits` por
/// color. Devuelve el enlace y si va con entramado mejorado.
pub fn encender(
    s: &mut Soporte<'_>,
    conector: &Conector,
    salida: &Salida,
    sor: Sor,
    cabeza: u8,
    pixel_khz: u32,
    bits: u8,
    mst: bool,
) -> Result<(Enlace, bool), Fallo> {
    let (regs, chip) = (s.regs, s.chip);
    let mut aux = conector
        .aux(regs, chip)
        .ok_or_else(|| Fallo::no_soportado(&format!("el conector {} no tiene canal AUX", conector.id)))?;
    let caps = Capacidades::leer(&mut aux, conector.panel())?;
    let mut t = lado(s, sor, *salida, cabeza, mst);
    let dispersion = caps.ensanchado;
    t.guion(if dispersion { CON_DISPERSION } else { SIN_DISPERSION }, "DisplayPort, dispersión");
    t.guion(ANTES, "DisplayPort, antes de entrenar");
    let resultado = enlace::entrenar(&mut aux, &mut t, &caps, pixel_khz, u32::from(bits) * 3 * 16, false);
    let e = resultado.map_err(|f| Fallo::nuevo(f.causa, format!("{} ({})", f.texto, caps.describir())))?;
    t.guion(DESPUES, "DisplayPort, después de entrenar");
    Ok((e, caps.mejorado))
}

/// Si el enlace sigue entrenado.
pub fn sano(s: &Soporte<'_>, conector: &Conector, e: &Enlace) -> bool {
    let Some(mut aux) = conector.aux(s.regs, s.chip) else { return false };
    enlace::sano(&mut aux, e).is_ok()
}

/// Duerme el monitor y apaga el enlace.
pub fn apagar(s: &mut Soporte<'_>, conector: &Conector, salida: &Salida, sor: Sor, cabeza: u8) -> Vec<String> {
    let mut avisos = Vec::new();
    let (regs, chip) = (s.regs, s.chip);
    if let Some(mut aux) = conector.aux(regs, chip) {
        if let Err(f) = enlace::dormir(&mut aux) {
            avisos.push(format!("el monitor no se durmió: {}", f.texto));
        }
    }
    let mut t = lado(s, sor, *salida, cabeza, false);
    t.guion(APAGAR, "DisplayPort, apagar");
    if let Err(f) = t.apagar() {
        avisos.push(f.texto);
    }
    avisos
}
