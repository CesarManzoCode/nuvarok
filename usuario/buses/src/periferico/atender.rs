//! El lado del servicio: atiende el canal de un programa que tiene abierta una
//! función, en su hilo. Al cerrarse el canal, la función se suelta.

use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::periferico::{Funcion, estado_fido};
use controlador::remoto::{EN_LINEA, Escritor, Lector, Llegada, Salida, Servidor};
use controlador::{Causa, Fallo};

use super::codigo::*;

/// Lo más que puede esperar una operación de un programa.
const MAX_PLAZO_MS: u32 = 10 * 60 * 1000;

pub(super) struct Atendido {
    funcion: Funcion,
    /// Lo que no cupo en la última respuesta.
    pendiente: Vec<u8>,
}

impl Atendido {
    /// Deja la función lista para su dueño nuevo.
    pub fn nuevo(funcion: Funcion) -> Result<Atendido, Fallo> {
        match &funcion {
            Funcion::Serie(p) => p.abrir()?,
            Funcion::Paralelo(p) => p.abrir()?,
            _ => {}
        }
        Ok(Atendido { funcion, pendiente: Vec::new() })
    }

    /// Contesta unos bytes: en el mensaje si caben; si no, se guardan para `RECOGER`.
    fn datos(&mut self, datos: Vec<u8>) -> Salida {
        let mut e = Escritor::nuevo();
        e.u32(datos.len() as u32);
        if datos.len() <= EN_LINEA {
            e.crudo(&datos);
            self.pendiente = Vec::new();
        } else {
            self.pendiente = datos;
        }
        e.into()
    }
}

impl Drop for Atendido {
    fn drop(&mut self) {
        match &self.funcion {
            Funcion::Serie(p) => p.cerrar(),
            Funcion::Paralelo(p) => p.cerrar(),
            Funcion::Tarjetas(l) => {
                for ranura in 0..l.info().ranuras {
                    // Con la tarjeta apagada, el siguiente no hereda un PIN verificado.
                    let _ = l.apagar(ranura);
                }
            }
            Funcion::Nfc(n) => {
                let _ = n.soltar();
            }
            Funcion::Fido(_) | Funcion::Otro(_) => {}
        }
    }
}

fn plazo(p: &mut Lector<'_>) -> Result<u32, Fallo> {
    Ok(p.u32()?.min(MAX_PLAZO_MS))
}

fn otra_clase(orden: u32) -> Fallo {
    Fallo::nuevo(Causa::NoSoportado, alloc::format!("la operación {} no es de la clase de lo que se abrió", orden))
}

fn salida(e: Escritor) -> Result<Salida, Fallo> {
    Ok(e.into())
}

impl Servidor for Atendido {
    /// Los programas no avisan que están quietos: la suspensión no los espera.
    fn cuenta(&self) -> bool {
        false
    }

    fn atender(&mut self, orden: u32, p: &mut Lector<'_>, llega: &mut Llegada<'_>) -> Result<Salida, Fallo> {
        if orden == RECOGER {
            let pendiente = core::mem::take(&mut self.pendiente);
            return llega.leer(p, |b| {
                let n = pendiente.len().min(b.len());
                b[..n].copy_from_slice(&pendiente[..n]);
                Ok(n)
            });
        }
        let mut e = Escritor::nuevo();
        match self.funcion.clone() {
            Funcion::Serie(s) => match orden {
                serie::INFO => poner_info_serie(&mut e, &s.info()),
                serie::MODO => poner_modo(&mut e, &s.modo()),
                serie::FIJAR_MODO => poner_modo(&mut e, &s.fijar_modo(leer_modo(p)?)?),
                serie::ESCRIBIR => {
                    let ms = plazo(p)?;
                    s.escribir(&llega.datos(p)?, ms)?;
                }
                serie::LEER => {
                    let ms = plazo(p)?;
                    return llega.leer(p, |b| s.leer(b, ms));
                }
                serie::DRENAR => s.drenar(plazo(p)?)?,
                serie::VACIAR => s.vaciar(p.logico()?, p.logico()?)?,
                serie::DTR_RTS => s.fijar_dtr_rts(p.logico()?, p.logico()?)?,
                serie::LINEAS => poner_lineas(&mut e, &s.lineas()?),
                serie::CORTE => s.corte(p.u32()?)?,
                serie::ERRORES => poner_errores(&mut e, &s.errores()),
                serie::RS485 => s.rs485(leer_rs485(p)?)?,
                serie::LATENCIA => s.latencia(p.u8()?)?,
                serie::MODO_BITS => s.modo_bits(leer_modo_bits(p)?, p.u8()?)?,
                serie::LEER_PINES => {
                    e.u32(s.leer_pines()?);
                }
                serie::ESCRIBIR_PINES => s.escribir_pines(p.u32()?, p.u32()?)?,
                serie::EEPROM_LEER => return Ok(self.datos(s.eeprom_leer()?)),
                serie::EEPROM_ESCRIBIR => s.eeprom_escribir(&llega.datos(p)?)?,
                _ => return Err(otra_clase(orden)),
            },
            Funcion::Paralelo(l) => match orden {
                paralelo::INFO => poner_info_paralelo(&mut e, &l.info()),
                paralelo::ESTADO => poner_estado_paralelo(&mut e, &l.estado()?),
                paralelo::MODO => poner_modo_paralelo(&mut e, l.modo()),
                paralelo::FIJAR_MODO => l.fijar_modo(leer_modo_paralelo(p)?)?,
                paralelo::IDENTIFICACION => {
                    let id: String = l.identificacion(plazo(p)?)?;
                    e.texto(&id);
                }
                paralelo::ESCRIBIR => {
                    let ms = plazo(p)?;
                    e.u64(l.escribir(&llega.datos(p)?, ms)? as u64);
                }
                paralelo::LEER => {
                    let ms = plazo(p)?;
                    return llega.leer(p, |b| l.leer(b, ms));
                }
                paralelo::DIRECCION => l.direccion(p.u8()?, plazo(p)?)?,
                paralelo::REINICIAR => l.reiniciar()?,
                _ => return Err(otra_clase(orden)),
            },
            Funcion::Tarjetas(t) => match orden {
                tarjetas::INFO => poner_info_lector(&mut e, &t.info()),
                tarjetas::ESTADO => poner_ranura(&mut e, t.estado(p.u8()?)?),
                tarjetas::ENCENDER => return Ok(self.datos(t.encender(p.u8()?)?)),
                tarjetas::APAGAR => t.apagar(p.u8()?)?,
                tarjetas::PROTOCOLO => poner_protocolo(&mut e, t.protocolo(p.u8()?)?),
                tarjetas::TRANSMITIR => {
                    let (ranura, ms) = (p.u8()?, plazo(p)?);
                    let apdu = llega.datos(p)?;
                    return Ok(self.datos(t.transmitir(ranura, &apdu, ms)?));
                }
                tarjetas::ESPERAR => {
                    e.logico(t.esperar_cambio(plazo(p)?)?);
                }
                tarjetas::VERIFICAR_PIN => {
                    let ranura = p.u8()?;
                    return Ok(self.datos(t.verificar_pin(ranura, &leer_pin(p)?)?));
                }
                tarjetas::MODIFICAR_PIN => {
                    let ranura = p.u8()?;
                    return Ok(self.datos(t.modificar_pin(ranura, &leer_pin(p)?)?));
                }
                tarjetas::PROPIA => {
                    let ms = plazo(p)?;
                    let orden = llega.datos(p)?;
                    return Ok(self.datos(t.orden_propia(&orden, ms)?));
                }
                _ => return Err(otra_clase(orden)),
            },
            Funcion::Nfc(n) => match orden {
                nfc::INFO => poner_info_nfc(&mut e, &n.info()),
                nfc::BUSCAR => poner_etiqueta(&mut e, n.buscar(plazo(p)?)?.as_ref()),
                nfc::INTERCAMBIAR => {
                    let ms = plazo(p)?;
                    let datos = llega.datos(p)?;
                    return Ok(self.datos(n.intercambiar(&datos, ms)?));
                }
                nfc::SOLTAR => n.soltar()?,
                nfc::EMULAR => {
                    let ms = plazo(p)?;
                    let ndef = llega.datos(p)?;
                    e.logico(n.emular(&ndef, ms)?);
                }
                _ => return Err(otra_clase(orden)),
            },
            Funcion::Fido(f) => match orden {
                fido::INFO => poner_info_fido(&mut e, &f.info()),
                fido::INTERCAMBIAR => {
                    let (cmd, ms) = (p.u8()?, plazo(p)?);
                    let datos = llega.datos(p)?;
                    return Ok(self.datos(f.intercambiar(cmd, &datos, ms)?));
                }
                fido::CANCELAR => f.cancelar()?,
                fido::AVISAR => {
                    let avisos = llega.aviso(p)?;
                    f.avisar_estado(&avisos, 0)?;
                    // Se avisa enseguida si ya estaba esperando que la toquen.
                    e.u8(estado_fido::PROCESANDO);
                }
                _ => return Err(otra_clase(orden)),
            },
            Funcion::Otro(o) => match orden {
                otro::NOMBRE => {
                    e.texto(&o.nombre());
                }
                otro::PROPIEDADES => poner_propiedades(&mut e, &o.propiedades()),
                otro::LEER => poner_valor(&mut e, &o.leer(&p.texto()?)?),
                otro::ESCRIBIR => {
                    let nombre = p.texto()?;
                    o.escribir(&nombre, &leer_valor(p)?)?;
                }
                _ => return Err(otra_clase(orden)),
            },
        }
        salida(e)
    }
}
