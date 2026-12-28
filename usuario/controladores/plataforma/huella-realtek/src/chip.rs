//! El protocolo de Realtek: una orden de 12 bytes (`orden | parámetro |
//! dirección | largo`), los datos de ida o de vuelta si los tiene, y un estado.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::llamada::azar_obtener;
use controlador::familias::plataforma::SucesoHuella;
use controlador::{Causa, Fallo};
use lector_huella::{Donde, Enlace, Ficha, Guardada, Sensor};

const SALIDA: u8 = 0x01;
const ENTRADA: u8 = 0x82;
const PLAZO: u32 = 5000;
const LARGO_MAXIMO: usize = 2048;
const LARGO_PLANTILLA: usize = 35;
const LARGO_USUARIO: usize = 28;
const LARGO_USUARIO_ESCRITO: usize = 32;
const DEDO: u8 = 0xff;
const TOMAS: u8 = 8;
const INTENTOS: u8 = 30;

const INFORMACION: u8 = 0x07;

/// Órdenes: los dos primeros bytes (los dos bits altos dicen si hay datos de
/// vuelta o de ida) y el largo de lo que contestan.
const EMPEZAR_CAPTURA: [u8; 2] = [0x05, 0x05];
const FIN_CAPTURA: [u8; 2] = [0x45, 0x06];
const ACEPTAR: [u8; 2] = [0x45, 0x08];
const IDENTIFICAR: [u8; 2] = [0x45, 0x22];
const CUANTAS: [u8; 2] = [0x45, 0x0d];
const PLANTILLAS: [u8; 2] = [0x45, 0x0e];
const DUPLICADA: [u8; 2] = [0x45, 0x10];
const EMPEZAR_REGISTRO: [u8; 2] = [0x05, 0x20];
const GUARDAR: [u8; 2] = [0x85, 0x21];
const BORRAR: [u8; 2] = [0x05, 0x0f];
const SISTEMA: [u8; 2] = [0x05, 0x13];
const CORTAR_CAPTURA: [u8; 2] = [0x05, 0x07];

/// Para qué se captura.
const PARA_IDENTIFICAR: u8 = 0x02;
const PARA_REGISTRAR: u8 = 0x04;

/// Estados de una toma.
const SIN_COINCIDENCIA: u8 = 11;
const ERROR_DE_ORDEN: u8 = 12;

fn consejo(estado: u8) -> &'static str {
    match estado {
        1 => "ponga el dedo más abajo",
        2 => "ponga el dedo más arriba",
        3 => "ponga el dedo más a la derecha",
        4 => "ponga el dedo más a la izquierda",
        5 => "vaya más despacio",
        6 => "vaya un poco más rápido",
        7 => "limpie el lector y el dedo",
        8 => "apoye el dedo derecho",
        9 => "deje el dedo un poco más",
        _ => "apoye el dedo de nuevo",
    }
}

fn mal() -> Fallo {
    Fallo::protocolo("el lector Realtek mandó una respuesta corta")
}

#[derive(Default)]
pub struct Chip {
    /// Plantillas que caben.
    lugares: u8,
    /// Para qué es la captura en curso, si hay una.
    capturando: Option<u8>,
}

impl Chip {
    /// Una orden entera: `parametro` es su primer byte de parámetro, `ida` lo
    /// que se le manda y `vuelta` lo que se espera. `exigir`: que el estado
    /// final sea 0.
    async fn orden(&mut self, e: &Enlace, orden: [u8; 2], parametro: u8, ida: &[u8], vuelta: usize, exigir: bool) -> Result<Vec<u8>, Fallo> {
        let largo = if ida.is_empty() { vuelta } else { ida.len() };
        let mut c = [0u8; 12];
        c[..2].copy_from_slice(&orden);
        c[2] = parametro;
        c[10..].copy_from_slice(&(largo as u16).to_le_bytes());
        e.escribir(SALIDA, &c)?;
        let mut datos = Vec::new();
        if !ida.is_empty() {
            e.escribir(SALIDA, ida)?;
        } else if vuelta != 0 {
            datos = e.leer(ENTRADA, LARGO_MAXIMO, PLAZO).await?;
            if datos.len() < vuelta {
                return Err(mal());
            }
        }
        let estado = e.leer(ENTRADA, LARGO_MAXIMO, PLAZO).await?;
        match estado.first() {
            Some(0) => Ok(datos),
            Some(_) if !exigir => Ok(datos),
            Some(n) => Err(Fallo::nuevo(Causa::Rechazado, format!("el lector Realtek rechazó la orden {:#04x} {:#04x}: {}", orden[0], orden[1], n))),
            None => Err(mal()),
        }
    }

    async fn plantillas(&mut self, e: &Enlace) -> Result<Vec<u8>, Fallo> {
        let largo = LARGO_PLANTILLA * usize::from(self.lugares);
        if largo == 0 || largo > LARGO_MAXIMO {
            return Err(Fallo::protocolo(format!("el lector Realtek dice tener {} lugares", self.lugares)));
        }
        let mut d = self.orden(e, PLANTILLAS, 0, &[], largo, true).await?;
        d.truncate(largo);
        Ok(d)
    }

    /// Espera el dedo, toma la muestra y devuelve el estado con que se aceptó.
    async fn capturar(&mut self, e: &Enlace, para: u8) -> Result<u8, Fallo> {
        e.suceso(SucesoHuella::PonerDedo);
        self.capturando = Some(para);
        loop {
            self.orden(e, EMPEZAR_CAPTURA, 0, &[], 0, true).await?;
            if self.orden(e, FIN_CAPTURA, 0, &[], 5, true).await?.first() == Some(&0) {
                break;
            }
            e.pausa(20).await?;
        }
        e.suceso(SucesoHuella::QuitarDedo);
        self.orden(e, ACEPTAR, para, &[], 9, false).await?.first().copied().ok_or_else(mal)
    }

    async fn cortar(&mut self, e: &Enlace) -> Result<(), Fallo> {
        match self.capturando.take() {
            Some(para) => self.orden(e, CORTAR_CAPTURA, para, &[], 0, true).await.map(drop),
            None => Ok(()),
        }
    }
}

/// Identificador guardado: el subdedo y los 28 bytes del usuario.
fn guardada(dedo: u8, usuario: &[u8]) -> Guardada {
    let fin = usuario.iter().position(|&b| b == 0).unwrap_or(usuario.len());
    let texto = String::from_utf8_lossy(&usuario[..fin]);
    let nombre = String::from(texto.split('#').next().unwrap_or_default());
    let mut datos = alloc::vec![dedo];
    datos.extend_from_slice(&usuario[..LARGO_USUARIO]);
    Guardada { nombre, datos }
}

impl Sensor for Chip {
    const DONDE: Donde = Donde::Chip;

    async fn preparar(&mut self, e: &Enlace) -> Result<Ficha, Fallo> {
        if let Err(f) = e.reiniciar()
            && f.causa == Causa::Ausente
        {
            return Err(f);
        }
        self.capturando = None;
        let info = e.control_entrada(INFORMACION, 0x000d, 0, 8)?;
        self.orden(e, SISTEMA, 1, &[], 0, true).await?;
        self.lugares = *self.orden(e, CUANTAS, 0, &[], 2, true).await?.get(1).ok_or_else(mal)?;
        Ok(Ficha {
            nombre: String::from("lector de huella Realtek"),
            capacidad: u16::from(self.lugares),
            detalle: format!("información {:02x?}", info),
        })
    }

    async fn listar(&mut self, e: &Enlace) -> Result<Vec<Guardada>, Fallo> {
        let d = self.plantillas(e).await?;
        Ok(d.chunks_exact(LARGO_PLANTILLA).filter(|p| p[0] != 0).map(|p| guardada(p[2], &p[3..])).collect())
    }

    async fn inscribir(&mut self, e: &Enlace, nombre: &str) -> Result<Guardada, Fallo> {
        let d = self.plantillas(e).await?;
        let libre = d.chunks_exact(LARGO_PLANTILLA).position(|p| p[0] == 0);
        let libre = libre.ok_or_else(|| Fallo::nuevo(Causa::Lleno, "el lector no tiene lugar para otra huella"))?;
        let mut azar = [0u8; 4];
        azar_obtener(&mut azar).map_err(|x| Fallo::sistema("AzarObtener", x))?;
        let mut limpio = nombre.replace('#', "");
        while limpio.len() > LARGO_USUARIO - 9 {
            limpio.pop();
        }
        let mut usuario = format!("{}#{:08x}", limpio, u32::from_le_bytes(azar)).into_bytes();
        usuario.resize(LARGO_USUARIO_ESCRITO, 0);
        self.orden(e, EMPEZAR_REGISTRO, libre as u8, &[], 0, true).await?;
        let (mut hechas, mut malas) = (0, 0);
        // Tras las tomas pedidas, una más con la que el lector cierra la plantilla.
        loop {
            let estado = self.capturar(e, PARA_REGISTRAR).await?;
            if hechas >= TOMAS {
                if estado != 0 {
                    return Err(Fallo::nuevo(Causa::Rechazado, format!("el lector no pudo cerrar el registro ({})", estado)));
                }
                break;
            }
            match estado {
                0 => {
                    hechas += 1;
                    e.suceso(SucesoHuella::Progreso { hechas, total: TOMAS });
                }
                ERROR_DE_ORDEN | SIN_COINCIDENCIA => {
                    return Err(Fallo::nuevo(Causa::Rechazado, format!("el lector Realtek no aceptó la toma ({})", estado)));
                }
                n => {
                    malas += 1;
                    if malas >= INTENTOS {
                        return Err(Fallo::nuevo(Causa::Rechazado, "el lector rechaza demasiadas tomas"));
                    }
                    e.suceso(SucesoHuella::Repetir(String::from(consejo(n))));
                }
            }
        }
        match self.orden(e, DUPLICADA, 0, &[], 34, false).await?.first() {
            Some(&SIN_COINCIDENCIA) => {}
            Some(0) => return Err(Fallo::nuevo(Causa::Rechazado, "ese dedo ya está inscrito")),
            _ => return Err(mal()),
        }
        self.orden(e, GUARDAR, DEDO, &usuario, 0, true).await?;
        self.cortar(e).await?;
        Ok(guardada(DEDO, &usuario))
    }

    async fn identificar(&mut self, e: &Enlace, candidatas: &[Guardada]) -> Result<Option<usize>, Fallo> {
        loop {
            self.capturar(e, PARA_IDENTIFICAR).await?;
            let r = self.orden(e, IDENTIFICAR, 0, &[], 42, false).await?;
            let estado = *r.first().ok_or_else(mal)?;
            let hallada = match estado {
                0 => {
                    let g = guardada(r[1], r.get(2..2 + LARGO_USUARIO).ok_or_else(mal)?);
                    candidatas.iter().position(|c| c.datos == g.datos)
                }
                SIN_COINCIDENCIA => None,
                ERROR_DE_ORDEN => return Err(Fallo::nuevo(Causa::Rechazado, "el lector Realtek no pudo comparar")),
                n => {
                    e.suceso(SucesoHuella::Repetir(String::from(consejo(n))));
                    continue;
                }
            };
            self.cortar(e).await?;
            return Ok(hallada);
        }
    }

    async fn borrar(&mut self, e: &Enlace, g: &Guardada) -> Result<(), Fallo> {
        let d = self.plantillas(e).await?;
        let lugar = d.chunks_exact(LARGO_PLANTILLA).position(|p| p[0] != 0 && guardada(p[2], &p[3..]).datos == g.datos);
        let lugar = lugar.ok_or_else(|| Fallo::nuevo(Causa::Argumento, "el lector no tiene esa huella"))?;
        self.orden(e, BORRAR, lugar as u8, &[], 0, true).await.map(drop)
    }

    async fn borrar_todas(&mut self, e: &Enlace, _hay: &[Guardada]) -> Result<(), Fallo> {
        self.orden(e, BORRAR, 0xff, &[], 0, true).await.map(drop)
    }

    async fn reposar(&mut self, e: &Enlace) -> Result<(), Fallo> {
        // La respuesta de lo cortado puede estar en camino.
        let _ = e.leer(ENTRADA, LARGO_MAXIMO, 20).await;
        self.cortar(e).await
    }
}
