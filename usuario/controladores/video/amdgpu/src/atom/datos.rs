//! Las tablas de datos de esta generación: relojes y memoria de arranque,
//! conectores con sus pines, y las capacidades de la pantalla.

use alloc::vec::Vec;

use crate::interfaz::{Falla, R};

use super::{Atom, Imagen, TablaDatos};

/// Lugares de las tablas en la tabla maestra de datos.
mod indice {
    pub const FIRMWARE: usize = 4;
    pub const SMU: usize = 8;
    pub const MEMORIA_USADA: usize = 11;
    pub const PINES: usize = 12;
    pub const CONECTORES: usize = 22;
    pub const INDIRECTOS: usize = 23;
    pub const PANTALLA: usize = 27;
    pub const SISTEMA: usize = 30;
}

/// Tipos de registro de la tabla de conectores.
mod registro {
    pub const I2C: u8 = 1;
    pub const HPD: u8 = 2;
    pub const CAPS_CODIFICADOR: u8 = 20;
    pub const CAPS_CONECTOR: u8 = 23;
    pub const FIN: u8 = 0xFF;
}

/// Lo que el firmware se guarda de la memoria de video.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReservaFirmware {
    /// Desde el principio de la memoria de video.
    pub inicio: u64,
    pub largo: u64,
}

#[derive(Clone, Copy, Debug)]
pub struct InfoFirmware {
    pub revision: u32,
    pub reloj_motor_khz: u32,
    pub reloj_memoria_khz: u32,
    pub capacidades: u32,
    /// Entrada del código principal dentro de la imagen.
    pub entrada_principal: u32,
    /// Primer registro (en palabras) de los marcadores que comparte con el manejador.
    pub registro_marcadores: u32,
    /// Dónde empieza la memoria de video en el espacio de la gráfica.
    pub direccion_video: u64,
    pub reserva: Option<ReservaFirmware>,
    /// Lo que la imagen pide que el manejador aparte para ella.
    pub reserva_manejador: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TipoConector {
    DviI,
    DviD,
    Vga,
    Hdmi,
    Lvds,
    DisplayPort,
    Edp,
    UsbC,
    Otro(u8),
}

/// Un pin de la tabla de pines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gpio {
    pub id: u8,
    /// Registro de salida del pin (palabra absoluta).
    pub registro: u32,
    pub bit: u8,
    pub bit_mascara: u8,
}

/// La línea de I2C/AUX por la que se habla con el monitor.
#[derive(Clone, Copy, Debug)]
pub struct Ddc {
    pub id: u8,
    /// Par de pines: 0 = DDC1.
    pub linea: u8,
    /// Motor de I2C por hardware que pide la tabla.
    pub motor: u8,
    pub por_hardware: bool,
    pub esclavo: u8,
    pub pin: Option<Gpio>,
}

/// El pin de detección de conexión.
#[derive(Clone, Copy, Debug)]
pub struct Hpd {
    pub pin: Gpio,
    /// 1 a 6, o 0 si el bit no es de un HPD.
    pub numero: u8,
    /// Nivel del pin con el monitor conectado, según la tabla.
    pub estado_conectado: u8,
}

#[derive(Clone, Copy, Debug)]
pub struct Conector {
    pub tipo: TipoConector,
    /// Identificador de objeto completo, con su número de instancia.
    pub objeto: u16,
    pub id_objeto: u8,
    pub codificador: u16,
    pub id_codificador: u8,
    /// PHY que lo alimenta: 0 = UNIPHY A.
    pub transmisor: u8,
    pub ddc: Option<Ddc>,
    pub hpd: Option<Hpd>,
    /// Vector de dispositivo (LCD, DFP1…).
    pub dispositivo: u16,
    pub capacidades_codificador: u32,
    pub capacidades_conector: u32,
}

/// Capacidades de la pantalla (`dce_info`).
#[derive(Clone, Copy, Debug)]
pub struct InfoPantalla {
    pub formato: u8,
    pub contenido: u8,
    pub reloj_pantalla_khz: u32,
    pub referencia_pantalla_khz: u32,
    pub referencia_i2c_khz: u32,
    pub referencia_phy_dp_khz: u32,
    /// Espectro ensanchado de DP, en milésimas de por ciento.
    pub ss_dp: u16,
    pub tubos: u8,
    pub phys: u8,
    pub pares_aux: u8,
}

#[derive(Clone, Copy, Debug)]
pub struct InfoSmu {
    pub referencia_khz: u32,
    /// Espectro ensanchado del reloj de la gráfica, en milésimas de por ciento.
    pub ss_reloj: u16,
}

/// Lo que la placa y el procesador integrado dicen de sí.
#[derive(Clone, Copy, Debug)]
pub struct InfoIntegrada {
    pub formato: u8,
    pub contenido: u8,
    /// Código SMBIOS del tipo de memoria (0x1A DDR4, 0x22 DDR5…).
    pub tipo_memoria: u8,
    pub canales_memoria: u8,
    pub reloj_memoria_khz: u32,
    pub reloj_pantalla_khz: u32,
    /// Espectro ensanchado, en milésimas de por ciento.
    pub ss_hdmi: u16,
    pub ss_dvi: u16,
    pub ajustes_phy_dp: u16,
}

fn khz(diez: u32) -> u32 {
    diez.saturating_mul(10)
}

fn tabla_minima<'a>(t: TablaDatos<'a>, nombre: &str, formato: u8, largo: usize) -> R<Imagen<'a>> {
    if t.formato != formato || t.bytes.len() < largo {
        return Err(Falla::nueva(alloc::format!(
            "BIOS de video: la tabla {} es de la revisión {}.{} y mide {}; se conoce la {}.x de al menos {}",
            nombre,
            t.formato,
            t.contenido,
            t.bytes.len(),
            formato,
            largo
        )));
    }
    Ok(Imagen(t.bytes))
}

impl Atom {
    /// Dónde empieza cada programa de E/S indirecta.
    pub(super) fn indexar_indirectos(&self) -> R<[u16; 256]> {
        let mut programas = [0u16; 256];
        let Ok(tabla) = self.tabla_datos(indice::INDIRECTOS) else {
            return Ok(programas);
        };
        let base = self.entrada(self.datos, indice::INDIRECTOS);
        let fin = base + tabla.bytes.len();
        let imagen = Imagen(&self.rom);
        let mut en = base + 4;
        // Cada programa: 1, su número, sus instrucciones y el cierre 9 0 0.
        while en < fin && imagen.u8(en)? == 1 {
            let numero = usize::from(imagen.u8(en + 1)?);
            en += 2;
            programas[numero] = u16::try_from(en)
                .map_err(|_| Falla::nueva("BIOS de video: E/S indirecta más allá de 64 KiB"))?;
            loop {
                let codigo = imagen.u8(en)?;
                if codigo == 9 {
                    break;
                }
                en += match codigo {
                    0 => 1,
                    2..=5 => 3,
                    6..=8 => 4,
                    _ => {
                        return Err(Falla::nueva(alloc::format!(
                            "BIOS de video: E/S indirecta {}: código {} en {:#x}",
                            numero, codigo, en
                        )));
                    }
                };
            }
            en += 3;
        }
        Ok(programas)
    }

    pub fn firmware(&self) -> R<InfoFirmware> {
        let t = self.tabla_datos(indice::FIRMWARE)?;
        let i = tabla_minima(t, "de firmware", 3, 48)?;
        let (reserva, reserva_manejador) = match self.tabla_datos(indice::MEMORIA_USADA) {
            Ok(u) if u.formato == 2 && u.contenido == 1 && u.bytes.len() >= 12 => {
                let u = Imagen(u.bytes);
                // Los dos bits altos del inicio dicen qué hacer con la zona.
                let inicio = u64::from(u.u32(4)? & 0x3FFF_FFFF) * 1024;
                let largo = u64::from(u.u16(8)?) * 1024;
                let reserva = (largo != 0).then_some(ReservaFirmware { inicio, largo });
                (reserva, u64::from(u.u16(10)?) * 1024)
            }
            // La 2.2 da aparte dónde va lo del manejador; lo del firmware es igual.
            Ok(u) if u.formato == 2 && u.contenido == 2 && u.bytes.len() >= 20 => {
                let u = Imagen(u.bytes);
                let largo = u64::from(u.u16(8)?) * 1024;
                (
                    (largo != 0).then_some(ReservaFirmware { inicio: u64::from(u.u32(4)? & 0x3FFF_FFFF) * 1024, largo }),
                    0,
                )
            }
            Ok(u) => {
                return Err(Falla::nueva(alloc::format!(
                    "BIOS de video: la tabla de memoria usada es de la revisión {}.{}, desconocida",
                    u.formato, u.contenido
                )));
            }
            Err(_) => (None, 0),
        };
        Ok(InfoFirmware {
            revision: i.u32(4)?,
            reloj_motor_khz: khz(i.u32(8)?),
            reloj_memoria_khz: khz(i.u32(12)?),
            capacidades: i.u32(16)?,
            entrada_principal: i.u32(20)?,
            registro_marcadores: i.u32(24)?,
            direccion_video: (u64::from(i.u32(40)?) << 32) | u64::from(i.u32(44)?),
            reserva,
            reserva_manejador,
        })
    }

    /// El pin con identificador `id` en la tabla de pines.
    pub fn pin_gpio(&self, id: u8) -> R<Gpio> {
        let t = self.tabla_datos(indice::PINES)?;
        let i = tabla_minima(t, "de pines", 2, 4)?;
        let mut en = 4;
        while en + 8 <= t.bytes.len() {
            if i.u8(en + 6)? == id {
                return Ok(Gpio { id, registro: i.u32(en)?, bit: i.u8(en + 4)?, bit_mascara: i.u8(en + 5)? });
            }
            en += 8;
        }
        Err(Falla::nueva(alloc::format!("BIOS de video: la tabla de pines no tiene el {:#x}", id)))
    }

    /// Los conectores que la placa tiene de verdad, en el orden de la tabla.
    pub fn conectores(&self) -> R<Vec<Conector>> {
        let t = self.tabla_datos(indice::CONECTORES)?;
        let i = tabla_minima(t, "de conectores", 1, 8)?;
        // La 1.5 tiene las rutas iguales: solo deja en cero lo del codificador.
        if !matches!(t.contenido, 4 | 5) {
            return Err(Falla::nueva(alloc::format!(
                "BIOS de video: la tabla de conectores es de la revisión 1.{}; se conocen la 1.4 y la 1.5",
                t.contenido
            )));
        }
        let mut salida = Vec::new();
        for n in 0..usize::from(i.u8(6)?) {
            let ruta = 8 + 16 * n;
            let objeto = i.u16(ruta)?;
            let codificador = i.u16(ruta + 4)?;
            // Los 4 bits altos son la clase de objeto (3: conector). Las rutas
            // sin conector son codificadores que la placa no saca a ninguna parte.
            if objeto >> 12 != 3 || codificador == 0 {
                continue;
            }
            let id_objeto = objeto as u8;
            let id_codificador = codificador as u8;
            let instancia = ((codificador >> 8) & 0xF) as u8;
            // Cada objeto UNIPHY maneja dos PHY, uno por instancia.
            let par = match id_codificador {
                0x1E => 0,
                0x20 => 2,
                0x21 => 4,
                0x25 => 6,
                _ => {
                    return Err(Falla::nueva(alloc::format!(
                        "BIOS de video: el conector {:#06x} usa el codificador {:#06x}, que no es un UNIPHY",
                        objeto, codificador
                    )));
                }
            };
            let tipo = match id_objeto {
                0x01 | 0x02 => TipoConector::DviI,
                0x03 | 0x04 => TipoConector::DviD,
                0x05 => TipoConector::Vga,
                0x0C | 0x0D => TipoConector::Hdmi,
                0x0E => TipoConector::Lvds,
                0x13 => TipoConector::DisplayPort,
                0x14 => TipoConector::Edp,
                0x17 => TipoConector::UsbC,
                otro => TipoConector::Otro(otro),
            };
            let mut c = Conector {
                tipo,
                objeto,
                id_objeto,
                codificador,
                id_codificador,
                transmisor: par + u8::from(instancia == 2),
                ddc: None,
                hpd: None,
                dispositivo: i.u16(ruta + 12)?,
                capacidades_codificador: 0,
                capacidades_conector: 0,
            };
            // Registros del conector y del codificador.
            for desde in [ruta + 2, ruta + 8] {
                let mut en = usize::from(i.u16(desde)?);
                while en != 0 && en + 2 <= t.bytes.len() {
                    let clase = i.u8(en)?;
                    let largo = usize::from(i.u8(en + 1)?);
                    if clase == registro::FIN || largo < 2 {
                        break;
                    }
                    match clase {
                        registro::I2C if largo >= 4 => {
                            let id = i.u8(en + 2)?;
                            c.ddc = Some(Ddc {
                                id,
                                linea: id & 0x0F,
                                motor: (id >> 4) & 7,
                                por_hardware: id & 0x80 != 0,
                                esclavo: i.u8(en + 3)?,
                                pin: self.pin_gpio(id).ok(),
                            });
                        }
                        registro::HPD if largo >= 4 => {
                            let pin = self.pin_gpio(i.u8(en + 2)?)?;
                            // Posición de cada HPD dentro de su registro.
                            let numero = match pin.bit {
                                0 => 1,
                                8 => 2,
                                16 => 3,
                                24 => 4,
                                26 => 5,
                                28 => 6,
                                _ => 0,
                            };
                            c.hpd = Some(Hpd { pin, numero, estado_conectado: i.u8(en + 3)? });
                        }
                        registro::CAPS_CODIFICADOR if largo >= 6 => {
                            c.capacidades_codificador = i.u32(en + 2)?;
                        }
                        registro::CAPS_CONECTOR if largo >= 6 => {
                            c.capacidades_conector = i.u32(en + 2)?;
                        }
                        _ => {}
                    }
                    en += largo;
                }
            }
            salida.push(c);
        }
        Ok(salida)
    }

    pub fn pantalla(&self) -> R<InfoPantalla> {
        let t = self.tabla_datos(indice::PANTALLA)?;
        let (formato, contenido) = (t.formato, t.contenido);
        let i = tabla_minima(t, "de pantalla", 4, 52)?;
        // De la 4.1 a la 4.5 lo que se lee aquí está en el mismo lugar.
        if !(1..=5).contains(&contenido) {
            return Err(Falla::nueva(alloc::format!(
                "BIOS de video: la tabla de pantalla es de la revisión 4.{}; se conocen de la 4.1 a la 4.5",
                contenido
            )));
        }
        Ok(InfoPantalla {
            formato,
            contenido,
            reloj_pantalla_khz: khz(i.u32(8)?),
            referencia_pantalla_khz: khz(u32::from(i.u16(12)?)),
            referencia_i2c_khz: khz(u32::from(i.u16(14)?)),
            ss_dp: i.u16(24)?,
            referencia_phy_dp_khz: khz(u32::from(i.u16(36)?)),
            tubos: i.u8(42)?,
            phys: i.u8(45)?,
            pares_aux: i.u8(46)?,
        })
    }

    pub fn smu(&self) -> R<InfoSmu> {
        let t = self.tabla_datos(indice::SMU)?;
        let i = tabla_minima(t, "de la SMU", 3, 20)?;
        Ok(InfoSmu { referencia_khz: khz(i.u32(16)?), ss_reloj: i.u16(12)? })
    }

    pub fn integrado(&self) -> R<InfoIntegrada> {
        let t = self.tabla_datos(indice::SISTEMA)?;
        let (formato, contenido) = (t.formato, t.contenido);
        let i = tabla_minima(t, "del sistema integrado", 1, 44)?;
        Ok(InfoIntegrada {
            formato,
            contenido,
            tipo_memoria: i.u8(42)?,
            canales_memoria: i.u8(43)?,
            reloj_memoria_khz: self.firmware()?.reloj_memoria_khz,
            reloj_pantalla_khz: self.pantalla()?.reloj_pantalla_khz,
            ss_hdmi: i.u16(28)?,
            ss_dvi: i.u16(32)?,
            ajustes_phy_dp: i.u16(36)?,
        })
    }
}
