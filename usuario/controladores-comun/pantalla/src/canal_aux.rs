//! El canal AUX de DisplayPort: los registros del monitor (DPCD) y el I²C que va
//! por dentro. El módulo hace una transacción (`Aux`); los reintentos, los
//! trozos y las esperas que manda la norma están aquí. Fuentes: I-073.

use alloc::format;

use controlador::{Causa, Fallo, espera};

use crate::ddc::{Datos, Ddc, Tramo};

/// Lo más que lleva una transacción.
pub const MAXIMO: usize = 16;
/// Lo que se deja pasar antes de repetir una.
const PAUSA_US: u64 = 500;
const INTENTOS_DPCD: usize = 32;
const INTENTOS_I2C: usize = 32;

/// Órdenes, como van en los 4 bits altos del primer byte.
pub mod orden {
    pub const I2C_ESCRIBIR: u8 = 0;
    pub const I2C_LEER: u8 = 1;
    /// Pregunta cómo va una escritura que quedó a medias.
    pub const I2C_ESTADO: u8 = 2;
    /// Se suma a las de I²C: sigue la misma transacción.
    pub const I2C_SIGUE: u8 = 4;
    pub const DPCD_ESCRIBIR: u8 = 8;
    pub const DPCD_LEER: u8 = 9;
}

/// Lo que contestó el monitor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Contestacion {
    /// Los 4 bits de respuesta: en los dos bajos la del canal (0 bien, 1 no,
    /// 2 esperar) y en los dos altos la del I²C.
    pub codigo: u8,
    /// Al leer, bytes puestos en `leer`. Al escribir, los que el monitor aceptó:
    /// los de la petición salvo que la respuesta traiga la cuenta.
    pub bytes: usize,
}

/// Quien mueve el canal AUX de un conector.
pub trait Aux {
    /// Una transacción sin reintentar: `escribir` o `leer`, de hasta 16 bytes, o
    /// ninguno (solo la dirección, que en I²C abre o suelta el bus). `direccion`
    /// es de 20 bits en DPCD y de 7 en I²C. Un silencio del monitor es
    /// `Causa::PlazoVencido`; el plazo de la norma es de 400 us, y con
    /// repetidores en el cable, 3,2 ms.
    fn transaccion(&mut self, orden: u8, direccion: u32, escribir: &[u8], leer: &mut [u8]) -> Result<Contestacion, Fallo>;
}

fn dpcd(aux: &mut dyn Aux, orden: u8, direccion: u32, escribir: &[u8], leer: &mut [u8]) -> Result<usize, Fallo> {
    let pedidos = escribir.len().max(leer.len());
    let mut primero = None;
    for _ in 0..INTENTOS_DPCD {
        let f = match aux.transaccion(orden, direccion, escribir, leer) {
            Ok(c) if c.codigo & 3 == 0 && c.bytes > 0 => return Ok(c.bytes.min(pedidos)),
            Ok(c) if c.codigo & 3 == 0 => Fallo::protocolo("contestó sin datos"),
            Ok(c) if c.codigo & 3 == 1 => Fallo::nuevo(Causa::Rechazado, "el monitor lo rechaza"),
            Ok(c) => Fallo::nuevo(Causa::PlazoVencido, format!("el monitor sigue pidiendo esperar (respuesta {:#x})", c.codigo)),
            Err(f) if f.causa == Causa::Ausente => return Err(f),
            Err(f) => f,
        };
        // El primero suele decir la causa; los demás, su consecuencia.
        primero.get_or_insert(f);
        espera::pausa_us(PAUSA_US);
    }
    Err(primero.unwrap_or_else(|| Fallo::plazo("AUX")).en(&format!("DPCD {:#07x}, {} bytes", direccion, pedidos)))
}

/// Lee registros del monitor.
pub fn leer(aux: &mut dyn Aux, direccion: u32, destino: &mut [u8]) -> Result<(), Fallo> {
    let mut hechos = 0;
    while hechos < destino.len() {
        let hasta = destino.len().min(hechos + MAXIMO);
        hechos += dpcd(aux, orden::DPCD_LEER, direccion.wrapping_add(hechos as u32), &[], &mut destino[hechos..hasta])?;
    }
    Ok(())
}

pub fn leer_uno(aux: &mut dyn Aux, direccion: u32) -> Result<u8, Fallo> {
    let mut b = [0u8];
    leer(aux, direccion, &mut b)?;
    Ok(b[0])
}

pub fn escribir(aux: &mut dyn Aux, direccion: u32, bytes: &[u8]) -> Result<(), Fallo> {
    let mut hechos = 0;
    while hechos < bytes.len() {
        let hasta = bytes.len().min(hechos + MAXIMO);
        hechos += dpcd(aux, orden::DPCD_ESCRIBIR, direccion.wrapping_add(hechos as u32), &bytes[hechos..hasta], &mut [])?;
    }
    Ok(())
}

/// Cambia solo los bits de `mascara`.
pub fn cambiar(aux: &mut dyn Aux, direccion: u32, mascara: u8, valor: u8) -> Result<(), Fallo> {
    let antes = leer_uno(aux, direccion)?;
    escribir(aux, direccion, &[antes & !mascara | valor & mascara])
}

/// El I²C de un monitor DisplayPort, por dentro del canal AUX.
pub struct DdcPorAux<'a>(pub &'a mut dyn Aux);

impl DdcPorAux<'_> {
    /// Una parte de hasta 16 bytes; dice cuántos pasaron.
    fn parte(&mut self, direccion: u8, escribir: &[u8], leer: &mut [u8]) -> Result<usize, Fallo> {
        let pedidos = escribir.len().max(leer.len());
        let lee = !leer.is_empty();
        let mut estado = false;
        for _ in 0..INTENTOS_I2C {
            let contestacion = if estado {
                self.0.transaccion(orden::I2C_ESTADO | orden::I2C_SIGUE, u32::from(direccion), &[], &mut [])
            } else {
                let cual = if lee { orden::I2C_LEER } else { orden::I2C_ESCRIBIR };
                self.0.transaccion(cual | orden::I2C_SIGUE, u32::from(direccion), escribir, leer)
            };
            let c = match contestacion {
                Ok(c) => c,
                Err(f) if f.causa == Causa::Ausente => return Err(f),
                Err(_) => {
                    espera::pausa_us(PAUSA_US);
                    continue;
                }
            };
            match (c.codigo & 3, c.codigo >> 2 & 3) {
                // La pregunta por el estado contesta sin cuenta cuando terminó todo.
                (0, 0) if estado => return Ok(if c.bytes == 0 { pedidos } else { c.bytes.min(pedidos) }),
                (0, 0) if c.bytes > 0 || pedidos == 0 => return Ok(c.bytes.min(pedidos)),
                (0, 0 | 2) => estado = !lee && pedidos > 0,
                (2, _) => {}
                _ => {
                    return Err(Fallo::nuevo(
                        Causa::Rechazado,
                        format!("I²C por AUX: nadie contesta en {:#04x} (respuesta {:#x})", direccion, c.codigo),
                    ));
                }
            }
            espera::pausa_us(PAUSA_US);
        }
        Err(Fallo::plazo(&format!("I²C por AUX en {:#04x}", direccion)))
    }

    fn tramo(&mut self, t: &mut Tramo<'_>) -> Result<(), Fallo> {
        // Solo la dirección: el inicio (o el inicio repetido) del tramo.
        let lee = matches!(t.datos, Datos::Leer(_));
        self.iniciar(t.direccion, lee)?;
        match &mut t.datos {
            Datos::Escribir(bytes) => {
                let mut hechos = 0;
                while hechos < bytes.len() {
                    let hasta = bytes.len().min(hechos + MAXIMO);
                    hechos += self.parte(t.direccion, &bytes[hechos..hasta], &mut [])?;
                }
            }
            Datos::Leer(destino) => {
                let mut hechos = 0;
                while hechos < destino.len() {
                    let hasta = destino.len().min(hechos + MAXIMO);
                    hechos += self.parte(t.direccion, &[], &mut destino[hechos..hasta])?;
                }
            }
        }
        Ok(())
    }

    fn iniciar(&mut self, direccion: u8, lee: bool) -> Result<(), Fallo> {
        let cual = if lee { orden::I2C_LEER } else { orden::I2C_ESCRIBIR } | orden::I2C_SIGUE;
        let mut ultimo = Fallo::plazo("el inicio de I²C por AUX");
        for _ in 0..INTENTOS_I2C {
            match self.0.transaccion(cual, u32::from(direccion), &[], &mut []) {
                Ok(Contestacion { codigo: 0, .. }) => return Ok(()),
                Ok(c) if c.codigo & 3 == 1 || c.codigo >> 2 & 3 == 1 => {
                    return Err(Fallo::nuevo(Causa::Rechazado, format!("I²C por AUX: nadie contesta en {:#04x}", direccion)));
                }
                Ok(_) => {}
                Err(f) if f.causa == Causa::Ausente => return Err(f),
                Err(f) => ultimo = f,
            }
            espera::pausa_us(PAUSA_US);
        }
        Err(ultimo)
    }

    /// Sin `I2C_SIGUE` y sin datos: suelta el bus.
    fn soltar(&mut self, direccion: u8) {
        for _ in 0..INTENTOS_I2C {
            match self.0.transaccion(orden::I2C_ESCRIBIR, u32::from(direccion), &[], &mut []) {
                Ok(c) if c.codigo & 3 != 2 => return,
                Err(f) if f.causa == Causa::Ausente => return,
                _ => espera::pausa_us(PAUSA_US),
            }
        }
    }
}

impl Ddc for DdcPorAux<'_> {
    fn transferir(&mut self, tramos: &mut [Tramo<'_>]) -> Result<(), Fallo> {
        let mut resultado = Ok(());
        let mut ultima = None;
        for t in tramos.iter_mut() {
            ultima = Some(t.direccion);
            resultado = self.tramo(t);
            if resultado.is_err() {
                break;
            }
        }
        if let Some(d) = ultima {
            self.soltar(d);
        }
        resultado
    }
}
