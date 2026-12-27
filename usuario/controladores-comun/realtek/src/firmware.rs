//! El firmware `rtl_nic/*.fw`: no es código que corra, sino una lista de
//! operaciones de 32 bits sobre los registros del PHY y del MCU del chip.
//!
//! Dos formas: con cabecera (magia 0, versión de 32 bytes, comienzo, largo y un
//! byte que hace que la suma de todo el archivo dé 0) o solo las operaciones.
//! Todo salto se comprueba antes de ejecutar, y la ejecución lleva un tope de
//! pasos: un archivo dañado no cuelga al controlador.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::espera;

use crate::hw::Hw;

const CABECERA: usize = 4 + 32 + 4 + 4 + 1;
const PASOS_MAXIMOS: u32 = 4_000_000;

const LEER: u32 = 0x0;
const O: u32 = 0x1;
const Y: u32 = 0x2;
const ATRAS: u32 = 0x3;
const CAMBIAR_DESTINO: u32 = 0x4;
const BORRAR_CUENTA: u32 = 0x7;
const ESCRIBIR: u32 = 0x8;
const SALTAR_SI_CUENTA: u32 = 0x9;
const SALTAR_SI_IGUAL: u32 = 0xa;
const SALTAR_SI_DISTINTO: u32 = 0xb;
const ESCRIBIR_ANTERIOR: u32 = 0xc;
const SALTAR: u32 = 0xd;
const ESPERAR_MS: u32 = 0xe;

/// Un firmware comprobado.
pub struct Programa {
    pub nombre: &'static str,
    pub version: String,
    ops: Vec<u32>,
}

fn palabra(b: &[u8], d: usize) -> Option<u32> {
    let t = b.get(d..d.checked_add(4)?)?;
    Some(u32::from_le_bytes([t[0], t[1], t[2], t[3]]))
}

impl Programa {
    pub fn leer(nombre: &'static str, datos: &[u8]) -> Result<Programa, String> {
        let magia = palabra(datos, 0).ok_or_else(|| format!("{}: {} bytes, demasiado corto", nombre, datos.len()))?;
        let (version, inicio, cuantas) = if magia == 0 {
            if datos.len() < CABECERA {
                return Err(format!("{}: cabecera incompleta ({} bytes)", nombre, datos.len()));
            }
            if datos.iter().fold(0u8, |s, &b| s.wrapping_add(b)) != 0 {
                return Err(format!("{}: la suma del archivo no da 0", nombre));
            }
            let texto = &datos[4..36];
            let fin = texto.iter().position(|&b| b == 0).unwrap_or(texto.len());
            let version = String::from_utf8_lossy(&texto[..fin]).into_owned();
            let inicio = palabra(datos, 36).unwrap_or(u32::MAX) as usize;
            let cuantas = palabra(datos, 40).unwrap_or(u32::MAX) as usize;
            if inicio > datos.len() || cuantas > (datos.len() - inicio) / 4 {
                return Err(format!("{}: dice {} operaciones desde {:#x} y mide {} bytes", nombre, cuantas, inicio, datos.len()));
            }
            (version, inicio, cuantas)
        } else {
            if datos.len() % 4 != 0 {
                return Err(format!("{}: {} bytes no son operaciones enteras", nombre, datos.len()));
            }
            (String::from(nombre), 0, datos.len() / 4)
        };
        let mut ops = Vec::new();
        ops.try_reserve_exact(cuantas).map_err(|_| format!("{}: sin memoria para {} operaciones", nombre, cuantas))?;
        for i in 0..cuantas {
            ops.push(palabra(datos, inicio + i * 4).ok_or_else(|| format!("{}: operación {} fuera del archivo", nombre, i))?);
        }
        for (i, &op) in ops.iter().enumerate() {
            let valor = op & 0xffff;
            let reg = ((op >> 16) & 0x0fff) as usize;
            let bien = match op >> 28 {
                LEER | O | Y | BORRAR_CUENTA | ESCRIBIR | ESCRIBIR_ANTERIOR | ESPERAR_MS => true,
                CAMBIAR_DESTINO => valor <= 1,
                ATRAS => reg <= i,
                SALTAR_SI_CUENTA => i + 2 < cuantas,
                SALTAR_SI_IGUAL | SALTAR_SI_DISTINTO | SALTAR => i + 1 + reg < cuantas,
                _ => false,
            };
            if !bien {
                return Err(format!("{}: operación {} no válida ({:#010x})", nombre, i, op));
            }
        }
        Ok(Programa { nombre, version, ops })
    }

    /// Lo ejecuta sobre el chip. `false` si se cortó por el tope de pasos.
    pub fn aplicar(&self, hw: &Hw) -> bool {
        let mut mcu = false;
        let mut previo: u16 = 0;
        let mut cuenta: u16 = 0;
        let mut i = 0usize;
        let mut pasos = 0u32;
        while let Some(&op) = self.ops.get(i) {
            pasos += 1;
            if pasos > PASOS_MAXIMOS {
                hw.pagina_estandar();
                return false;
            }
            let valor = (op & 0xffff) as u16;
            let reg = ((op >> 16) & 0x0fff) as u16;
            let salto = usize::from(reg);
            let escribir = |reg: u16, v: u16| if mcu { hw.mcu_escribir(reg, v) } else { hw.phy_escribir(reg, v) };
            match op >> 28 {
                LEER => {
                    previo = if mcu { hw.mcu_leer(reg) } else { hw.phy_leer(reg) };
                    cuenta = cuenta.wrapping_add(1);
                }
                O => previo |= valor,
                Y => previo &= valor,
                // Vuelve `reg` operaciones antes de esta.
                ATRAS => {
                    i = i.saturating_sub(salto);
                    continue;
                }
                CAMBIAR_DESTINO => mcu = valor != 0,
                BORRAR_CUENTA => cuenta = 0,
                ESCRIBIR => escribir(reg, valor),
                SALTAR_SI_CUENTA if cuenta == valor => i += 1,
                SALTAR_SI_IGUAL if previo == valor => i += salto,
                SALTAR_SI_DISTINTO if previo != valor => i += salto,
                ESCRIBIR_ANTERIOR => escribir(reg, previo),
                SALTAR => i += salto,
                ESPERAR_MS => espera::pausa_ms(u64::from(valor)),
                _ => {}
            }
            i += 1;
        }
        hw.pagina_estandar();
        true
    }
}
