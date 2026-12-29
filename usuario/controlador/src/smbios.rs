//! Lo que las estructuras SMBIOS (DMTF DSP0134) dicen del equipo: fabricante,
//! modelo y placa. Las estructuras llegan de `Concesion::smbios`.

use alloc::string::String;

/// Lo que no diga queda vacío.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Equipo {
    pub fabricante_bios: String,
    pub version_bios: String,
    pub fecha_bios: String,
    pub fabricante: String,
    pub producto: String,
    pub version: String,
    pub familia: String,
    pub referencia: String,
    pub placa_fabricante: String,
    pub placa: String,
    pub placa_version: String,
    pub gabinete_fabricante: String,
    pub gabinete_version: String,
    /// Su clase, como la numera la norma (3, de escritorio; 10, portátil); 0 si no dice.
    pub gabinete_clase: u8,
}

/// La cadena número `n` (desde 1) de las que siguen a una estructura.
fn cadena(cadenas: &[u8], n: Option<&u8>) -> String {
    let Some(i) = n.and_then(|n| usize::from(*n).checked_sub(1)) else { return String::new() };
    cadenas.split(|b| *b == 0).nth(i).map_or_else(String::new, |c| String::from(String::from_utf8_lossy(c).trim()))
}

pub fn leer(tabla: &[u8]) -> Equipo {
    let mut e = Equipo::default();
    let mut resto = tabla;
    while let [tipo, largo, ..] = *resto {
        let largo = usize::from(largo);
        if largo < 4 || tipo == 127 {
            break;
        }
        let Some((formada, cola)) = resto.split_at_checked(largo) else { break };
        // Las cadenas terminan con dos ceros (también si no hay ninguna).
        let Some(fin) = cola.windows(2).position(|w| w == [0, 0]) else { break };
        let cadenas = &cola[..fin];
        let dato = |en: usize| cadena(cadenas, formada.get(en));
        match tipo {
            0 => {
                e.fabricante_bios = dato(4);
                e.version_bios = dato(5);
                e.fecha_bios = dato(8);
            }
            1 => {
                e.fabricante = dato(4);
                e.producto = dato(5);
                e.version = dato(6);
                e.referencia = dato(25);
                e.familia = dato(26);
            }
            2 => {
                e.placa_fabricante = dato(4);
                e.placa = dato(5);
                e.placa_version = dato(6);
            }
            3 => {
                e.gabinete_fabricante = dato(4);
                // El bit alto dice si tiene cerradura.
                e.gabinete_clase = formada.get(5).map_or(0, |c| c & 0x7f);
                e.gabinete_version = dato(6);
            }
            _ => {}
        }
        resto = &cola[fin + 2..];
    }
    e
}
