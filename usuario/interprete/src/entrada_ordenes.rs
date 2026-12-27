//! `entrada`: los aparatos que hay y lo que se les puede configurar.

use alloc::format;
use alloc::string::{String, ToString};

use biblioteca as nv;
use entorno::sesion;

use crate::shell::{Es, Hecho, Shell};

impl Shell {
    pub fn orden_entrada(&mut self, args: &[String], es: &mut Es) -> Hecho {
        let canal = self.sistema.canal(sesion::ENTRADA).map_err(|f| format!("el servicio de entrada no se alcanza: {}", f))?;
        let c = entrada::Cliente::nuevo(canal);
        let fallo = |e: nv::Error| format!("entrada: {}", e.nombre());
        let numero = |i: usize, que: &str| -> Result<u32, String> {
            let t = args.get(i).ok_or_else(|| format!("falta {}", que))?;
            t.parse().map_err(|_| format!("«{}» no es un número ({})", t, que))
        };
        match args.first().map(String::as_str) {
            None => {
                for a in c.listar().map_err(fallo)? {
                    let fin = a.nombre.iter().position(|b| *b == 0).unwrap_or(a.nombre.len());
                    let nombre = String::from_utf8_lossy(a.nombre.get(..fin).unwrap_or_default()).to_string();
                    let bateria = if a.bateria == 255 { String::new() } else { format!(", batería {}%", a.bateria) };
                    self.linea(es, &format!("{:3}  {:04x}:{:04x}  {}{}", a.id, a.fabricante, a.producto, nombre, bateria));
                }
                let configuracion = c.configuracion().map_err(fallo)?;
                self.linea(es, configuracion.trim_end());
                Ok(())
            }
            Some("estado") => {
                let informe = c.informe().map_err(fallo)?;
                self.linea(es, informe.trim_end());
                Ok(())
            }
            // Las zonas se cuentan desde 1, como se llaman.
            Some("color") => {
                let id = numero(1, "el número del aparato")?;
                let zona = u8::try_from(numero(2, "la zona")?).ok().and_then(|z| z.checked_sub(1)).ok_or("las zonas se cuentan desde 1")?;
                let texto = args.get(3).ok_or("falta el color (rrggbb)")?;
                let rgb = u32::from_str_radix(texto, 16)
                    .ok()
                    .filter(|_| texto.len() == 6)
                    .ok_or_else(|| format!("«{}» no es un color (rrggbb)", texto))?;
                let [_, r, g, b] = rgb.to_be_bytes();
                c.fijar_color(id, zona, [r, g, b]).map_err(|e| {
                    let zonas = c.zonas_de_color(id).unwrap_or_default();
                    let hay = if zonas.is_empty() { String::from("no declara ninguna") } else { zonas.join(", ") };
                    format!("entrada: {} (zonas del aparato: {})", e.nombre(), hay)
                })
            }
            Some("poner") => c.configurar(args.get(1).ok_or("falta clave=valor")?).map_err(fallo),
            Some(orden) => {
                let (ajuste, omision) = match orden {
                    "emparejar" => (entrada::ajuste::EMPAREJAR, Some(30)),
                    "desemparejar" => (entrada::ajuste::DESEMPAREJAR, Some(0)),
                    "giro" => (entrada::ajuste::GIRO, None),
                    "embrague" => (entrada::ajuste::EMBRAGUE, None),
                    otra => return Err(format!("entrada no sabe «{}»", otra)),
                };
                let id = numero(1, "el número del aparato")?;
                let valor = match omision {
                    Some(v) if args.len() < 3 => v,
                    _ => numero(2, "el valor")?,
                };
                let valor = u16::try_from(valor).map_err(|_| format!("{} es demasiado", valor))?;
                c.ajustar(id, ajuste, valor).map_err(fallo)?;
                if ajuste == entrada::ajuste::EMPAREJAR {
                    self.linea(es, "Ponga el aparato a emparejar; lo que pase sale en «entrada estado».");
                }
                Ok(())
            }
        }
    }
}
