//! Los ajustes del servicio: cómo se mueve el puntero y qué hacen los paneles.
//! Se cambian con `CONFIGURAR` (`clave=valor`). Sin decidir nada, un ratón se
//! comporta como sin el servicio y un panel como en un Linux corriente.

use alloc::format;
use alloc::string::String;

/// Cómo se decide qué botón es el clic de un panel que se hunde entero.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clic {
    /// Por dónde está el dedo: abajo a la derecha es el derecho.
    Zonas,
    /// Por cuántos dedos hay: dos es el derecho, tres el del medio.
    Dedos,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub raton_aceleracion: bool,
    /// En milésimas; 1000 es sin cambiar.
    pub raton_velocidad: u32,
    pub panel_aceleracion: bool,
    pub panel_velocidad: u32,
    pub toque: bool,
    pub arrastre_con_toque: bool,
    pub desplazar_con_dos: bool,
    /// El contenido sigue a los dedos.
    pub desplazamiento_natural: bool,
    pub inercia: bool,
    pub rechazar_palma: bool,
    /// No atender el panel mientras se escribe.
    pub callar_al_escribir: bool,
    pub clic: Clic,
    /// Grados de giro de todo volante; 0 es dejar el de cada uno.
    pub volante_giro: u16,
}

impl Default for Config {
    fn default() -> Config {
        Config {
            raton_aceleracion: false,
            raton_velocidad: 1000,
            panel_aceleracion: true,
            panel_velocidad: 1000,
            toque: true,
            arrastre_con_toque: true,
            desplazar_con_dos: true,
            desplazamiento_natural: false,
            inercia: true,
            rechazar_palma: true,
            callar_al_escribir: true,
            clic: Clic::Zonas,
            volante_giro: 0,
        }
    }
}

fn si_no(v: bool) -> &'static str {
    if v { "si" } else { "no" }
}

impl Config {
    fn casilla(&mut self, clave: &str) -> Option<&mut bool> {
        Some(match clave {
            "raton.aceleracion" => &mut self.raton_aceleracion,
            "panel.aceleracion" => &mut self.panel_aceleracion,
            "panel.toque" => &mut self.toque,
            "panel.arrastre" => &mut self.arrastre_con_toque,
            "panel.dos_dedos" => &mut self.desplazar_con_dos,
            "panel.natural" => &mut self.desplazamiento_natural,
            "panel.inercia" => &mut self.inercia,
            "panel.palma" => &mut self.rechazar_palma,
            "panel.escribiendo" => &mut self.callar_al_escribir,
            _ => return None,
        })
    }

    /// Cambia un ajuste; `Err` dice qué no se entendió.
    pub fn fijar(&mut self, linea: &str) -> Result<(), String> {
        let (clave, valor) = linea.split_once('=').ok_or_else(|| format!("«{}» no es clave=valor", linea))?;
        let (clave, valor) = (clave.trim(), valor.trim());
        if let Some(casilla) = self.casilla(clave) {
            *casilla = match valor {
                "si" => true,
                "no" => false,
                _ => return Err(format!("{}: «{}» no es «si» ni «no»", clave, valor)),
            };
            return Ok(());
        }
        match clave {
            "raton.velocidad" | "panel.velocidad" => {
                let v: u32 = valor.parse().ok().filter(|v| (100..=5000).contains(v)).ok_or_else(|| format!("{}: «{}» no está entre 100 y 5000", clave, valor))?;
                if clave == "raton.velocidad" { self.raton_velocidad = v } else { self.panel_velocidad = v }
            }
            "volante.giro" => {
                self.volante_giro = match valor {
                    "no" => 0,
                    _ => valor.parse().ok().filter(|v| (40..=2530).contains(v)).ok_or_else(|| {
                        format!("{}: «{}» no es «no» ni está entre 40 y 2530", clave, valor)
                    })?,
                };
            }
            "panel.clic" => {
                self.clic = match valor {
                    "zonas" => Clic::Zonas,
                    "dedos" => Clic::Dedos,
                    _ => return Err(format!("{}: «{}» no es «zonas» ni «dedos»", clave, valor)),
                };
            }
            _ => return Err(format!("no hay ningún ajuste «{}»", clave)),
        }
        Ok(())
    }

    pub fn texto(&self) -> String {
        format!(
            "raton.aceleracion={}\nraton.velocidad={}\npanel.aceleracion={}\npanel.velocidad={}\npanel.toque={}\npanel.arrastre={}\npanel.dos_dedos={}\npanel.natural={}\npanel.inercia={}\npanel.palma={}\npanel.escribiendo={}\npanel.clic={}\nvolante.giro={}\n",
            si_no(self.raton_aceleracion),
            self.raton_velocidad,
            si_no(self.panel_aceleracion),
            self.panel_velocidad,
            si_no(self.toque),
            si_no(self.arrastre_con_toque),
            si_no(self.desplazar_con_dos),
            si_no(self.desplazamiento_natural),
            si_no(self.inercia),
            si_no(self.rechazar_palma),
            si_no(self.callar_al_escribir),
            if self.clic == Clic::Zonas { "zonas" } else { "dedos" },
            if self.volante_giro == 0 { String::from("no") } else { format!("{}", self.volante_giro) },
        )
    }
}
