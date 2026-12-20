//! Puertos raíz: conexión, desconexión, reinicio y entrega a la enumeración.
//!
//! Regla de oro de `PORTSC`: nunca se escribe el valor leído. Se escribe
//! `portsc::NEUTRO` (lo que se conserva) más lo que se quiere pedir y los
//! bits de cambio que se quieren borrar; así no se toca por accidente
//! «puerto habilitado» (escribir 1 lo deshabilita) ni el reinicio.

use alloc::format;

use biblioteca::tiempo::{Duracion, Instante};

use super::enumeracion::Origen;
use super::regs::{nombre_enlace, portsc};
use super::{Controlador, pausa_ms};
use crate::error::{Causa, ErrorUsb, R};

/// Intentos de reinicio y enumeración de un puerto raíz.
const INTENTOS: usize = 3;

fn enlace_de(v: u32) -> u32 {
    (v & portsc::ENLACE_MASCARA) >> portsc::ENLACE_SHIFT
}

impl Controlador {
    /// Borra los bits de cambio que estén levantados en el puerto.
    pub fn borrar_cambios_puerto(&self, numero: u8) -> u32 {
        let v = self.leer_puerto(numero);
        if v != u32::MAX && v & portsc::CAMBIOS != 0 {
            self.escribir_puerto(numero, (v & portsc::NEUTRO) | (v & portsc::CAMBIOS));
        }
        v
    }

    /// El tipo de ranura del protocolo de un puerto raíz.
    pub fn tipo_ranura_de(&self, puerto_raiz: u8) -> u8 {
        self.puertos
            .iter()
            .find(|p| p.numero == puerto_raiz)
            .and_then(|p| self.protocolos.get(p.protocolo))
            .map_or(0, |p| p.tipo_ranura)
    }

    /// Algo cambió en un puerto raíz.
    pub fn atender_puerto_raiz(&mut self, numero: u8) {
        let Some(posicion) = self.puertos.iter().position(|p| p.numero == numero) else {
            return;
        };
        let v = self.borrar_cambios_puerto(numero);
        if v == u32::MAX {
            self.muerto = true;
            return;
        }
        let conectado = v & portsc::CONECTADO != 0;
        let existente = self.puertos[posicion].dispositivo;
        if let Some(ranura) = existente {
            if conectado && v & portsc::CAMBIO_CONEXION == 0 {
                return;
            }
            crate::nota!("{}: puerto {}: se retiró el aparato de la ranura {}", self.nombre, numero, ranura);
            self.quitar_dispositivo(ranura, true);
            self.puertos[posicion].dispositivo = None;
        }
        if !conectado {
            return;
        }
        self.conectar_puerto_raiz(numero);
    }

    /// Reinicia un puerto raíz con un aparato nuevo y lo enumera.
    fn conectar_puerto_raiz(&mut self, numero: u8) {
        let Some(posicion) = self.puertos.iter().position(|p| p.numero == numero) else {
            return;
        };
        for intento in 1..=INTENTOS {
            if self.muerto {
                return;
            }
            let (raw, velocidad) = match self.preparar_puerto(numero) {
                Ok(r) => r,
                Err(e) => {
                    if e.es_desconexion() {
                        crate::nota!("{}: puerto {}: el aparato se fue durante el reinicio", self.nombre, numero);
                        return;
                    }
                    crate::error!("{}: puerto {}: intento {} de {}: {}", self.nombre, numero, intento, INTENTOS, e);
                    pausa_ms(100);
                    continue;
                }
            };
            let origen = Origen {
                puerto_raiz: numero,
                ruta: 0,
                velocidad_raw: raw,
                velocidad,
                padre: None,
                puerto_padre: numero,
                tt: None,
                nivel: 1,
                tipo_ranura: self.tipo_ranura_de(numero),
            };
            match self.enumerar(origen) {
                Ok(ranura) => {
                    self.puertos[posicion].dispositivo = Some(ranura);
                    return;
                }
                Err(e) => {
                    crate::error!("{}: puerto {}: intento {} de {}: no se pudo enumerar: {}", self.nombre, numero, intento, INTENTOS, e);
                    if e.es_muerte() {
                        return;
                    }
                    pausa_ms(100);
                    if self.leer_puerto(numero) & portsc::CONECTADO == 0 {
                        return;
                    }
                }
            }
        }
        crate::error!("{}: puerto {}: se abandona tras {} intentos", self.nombre, numero, INTENTOS);
    }

    /// Deja el puerto habilitado y devuelve el identificador de velocidad y
    /// la velocidad (`usb::velocidad`).
    fn preparar_puerto(&mut self, numero: u8) -> R<(u8, u8)> {
        let usb3 = self.puertos.iter().find(|p| p.numero == numero).is_some_and(|p| p.usb3);
        if usb3 { self.preparar_usb3(numero)? } else { self.preparar_usb2(numero)? };
        let v = self.leer_puerto(numero);
        if v & portsc::CONECTADO == 0 {
            return Err(ErrorUsb::nuevo(format!("puerto {}", numero), Causa::Desconectado));
        }
        if v & portsc::HABILITADO == 0 {
            return Err(ErrorUsb::nuevo(
                format!("puerto {} no quedó habilitado (PORTSC {:#010x}, enlace {})", numero, v, nombre_enlace(enlace_de(v))),
                Causa::Plazo,
            ));
        }
        let raw = ((v & portsc::VELOCIDAD_MASCARA) >> portsc::VELOCIDAD_SHIFT) as u8;
        let velocidad = self.velocidad_de(numero, raw);
        crate::nota!(
            "{}: puerto {} habilitado a {} (identificador {}, PORTSC {:#010x})",
            self.nombre,
            numero,
            usb::nombre_velocidad(velocidad),
            raw,
            v
        );
        Ok((raw, velocidad))
    }

    fn preparar_usb2(&mut self, numero: u8) -> R<()> {
        // Que la conexión se asiente (debounce de 100 ms).
        pausa_ms(100);
        let v = self.borrar_cambios_puerto(numero);
        if v & portsc::CONECTADO == 0 {
            return Err(ErrorUsb::nuevo(format!("puerto {}", numero), Causa::Desconectado));
        }
        self.escribir_puerto(numero, (v & portsc::NEUTRO) | portsc::REINICIO);
        self.esperar_puerto(numero, 600, "reinicio del puerto USB 2", |v| v & portsc::CAMBIO_REINICIO != 0)?;
        self.borrar_cambios_puerto(numero);
        // Tiempo de recuperación tras el reinicio.
        pausa_ms(20);
        Ok(())
    }

    fn preparar_usb3(&mut self, numero: u8) -> R<()> {
        let listo = |v: u32| v & portsc::HABILITADO != 0 && enlace_de(v) == portsc::ENLACE_U0;
        let limite = Instante::ahora().mas(Duracion::desde_ms(500));
        loop {
            let v = self.leer_puerto(numero);
            if v & portsc::CONECTADO == 0 {
                return Err(ErrorUsb::nuevo(format!("puerto {}", numero), Causa::Desconectado));
            }
            if listo(v) {
                self.borrar_cambios_puerto(numero);
                return Ok(());
            }
            let pls = enlace_de(v);
            if pls == portsc::ENLACE_INACTIVO || pls == portsc::ENLACE_CUMPLIMIENTO {
                break;
            }
            if limite.vencido() {
                break;
            }
            pausa_ms(10);
        }
        let v = self.borrar_cambios_puerto(numero);
        let pls = enlace_de(v);
        crate::nota!(
            "{}: puerto {} (USB 3) sin enlace tras esperar: PORTSC {:#010x}, enlace {}; reinicio en caliente",
            self.nombre,
            numero,
            v,
            nombre_enlace(pls)
        );
        self.escribir_puerto(numero, (v & portsc::NEUTRO) | portsc::REINICIO_CALIENTE);
        self.esperar_puerto(numero, 1500, "reinicio en caliente del puerto USB 3", |v| {
            v & (portsc::CAMBIO_REINICIO | portsc::CAMBIO_REINICIO_CALIENTE) != 0
        })?;
        self.borrar_cambios_puerto(numero);
        let v = self.leer_puerto(numero);
        if v & portsc::CONECTADO == 0 {
            return Err(ErrorUsb::nuevo(format!("puerto {}", numero), Causa::Desconectado));
        }
        if !listo(v) {
            // Algunos controladores piden un reinicio normal tras el en caliente.
            self.escribir_puerto(numero, (v & portsc::NEUTRO) | portsc::REINICIO);
            self.esperar_puerto(numero, 600, "reinicio del puerto USB 3", |v| v & portsc::CAMBIO_REINICIO != 0)?;
            self.borrar_cambios_puerto(numero);
        }
        pausa_ms(20);
        Ok(())
    }

    /// Espera a que el puerto cumpla `condicion`, hasta `ms` milisegundos.
    fn esperar_puerto(&self, numero: u8, ms: u64, que: &str, condicion: impl Fn(u32) -> bool) -> R<()> {
        let limite = Instante::ahora().mas(Duracion::desde_ms(ms));
        loop {
            let v = self.leer_puerto(numero);
            if v == u32::MAX {
                return Err(ErrorUsb::nuevo(que, Causa::Muerto));
            }
            if condicion(v) {
                return Ok(());
            }
            if v & portsc::CONECTADO == 0 {
                return Err(ErrorUsb::nuevo(format!("puerto {}: {}", numero, que), Causa::Desconectado));
            }
            if limite.vencido() {
                return Err(ErrorUsb::plazo(format!(
                    "puerto {}: {} (PORTSC {:#010x}, enlace {})",
                    numero,
                    que,
                    v,
                    nombre_enlace(enlace_de(v))
                )));
            }
            pausa_ms(5);
        }
    }
}
