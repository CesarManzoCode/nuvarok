//! El protocolo de FPC: las órdenes van por control del fabricante y lo que el
//! lector avisa (dedo puesto, imagen, lista) llega por bloques.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::llamada::azar_obtener;
use controlador::familias::plataforma::SucesoHuella;
use controlador::{Causa, Fallo};
use lector_huella::{Donde, Enlace, Ficha, Guardada, Sensor};

const RESPUESTAS: u8 = 0x81;
const PLAZO: u32 = 5000;
const LARGO_AVISO: usize = 2048;

const INICIAR: u8 = 0x01;
const ARMAR: u8 = 0x02;
const ABORTAR: u8 = 0x03;
const TOMAR_IMAGEN: u8 = 0x09;
const CARGAR_BASE: u8 = 0x60;
const GUARDAR_BASE: u8 = 0x61;
const BORRAR_BASE: u8 = 0x62;
const BORRAR_PLANTILLA: u8 = 0x63;
const EMPEZAR_REGISTRO: u8 = 0x67;
const REGISTRAR: u8 = 0x68;
const TERMINAR_REGISTRO: u8 = 0x69;
const ATAR_IDENTIDAD: u8 = 0x6a;
const IDENTIFICAR: u8 = 0x6b;
const ENUMERAR: u8 = 0x70;

const EVENTO_INICIO: u32 = 0x02;
const EVENTO_DEDO: u32 = 0x06;
const EVENTO_IMAGEN: u32 = 0x08;
const EVENTO_LISTA: u32 = 0x31;

const SESION: u32 = 0x0077_ff12;
const CAPTURA: u32 = 0x0701_100f;
/// Tipos y subtipo de identidad.
const TIPO_COMODIN: u32 = 1;
const TIPO_PROPIO: u32 = 3;
const SUB_CUALQUIERA: u32 = 0xff;
const SUB_PROPIO: u32 = 0xf5;
const COMODIN: u32 = 0x2506_6282;
/// Bytes de una identidad.
const LARGO_ID: usize = 68;
const LARGO_BASE: usize = 16;
const HUELLAS_MAXIMAS: usize = 10;
const TOMAS: u8 = 25;
const INTENTOS: u8 = 30;

fn le32(d: &[u8], en: usize) -> Result<u32, Fallo> {
    d.get(en..en + 4)
        .and_then(|b| b.try_into().ok())
        .map(u32::from_le_bytes)
        .ok_or_else(|| Fallo::protocolo("el lector FPC mandó una respuesta corta"))
}

fn estado(d: &[u8], que: &str) -> Result<(), Fallo> {
    match le32(d, 0)? {
        0 => Ok(()),
        n => Err(Fallo::nuevo(Causa::Rechazado, format!("el lector FPC no pudo {}: {}", que, n as i32))),
    }
}

/// `tipo, 16, largo, subtipo, datos[68]`: como se nombra una identidad.
fn identidad(tipo: u32, subtipo: u32, datos: &[u8]) -> Vec<u8> {
    let datos = &datos[..datos.len().min(LARGO_ID)];
    let mut v = Vec::with_capacity(16 + LARGO_ID);
    for n in [tipo, 16, datos.len() as u32, subtipo] {
        v.extend_from_slice(&n.to_le_bytes());
    }
    v.extend_from_slice(datos);
    v.resize(16 + LARGO_ID, 0);
    v
}

fn guardada(id: &[u8]) -> Guardada {
    let texto = String::from_utf8_lossy(id);
    let nombre = String::from(texto.trim_end_matches('\0').split('#').next().unwrap_or_default());
    Guardada { nombre, datos: id.to_vec() }
}

#[derive(Default)]
pub struct Chip {
    /// El identificador de la base de huellas del lector.
    base: Option<[u8; LARGO_BASE]>,
    registrando: bool,
}

impl Chip {
    /// Espera un aviso; devuelve sus bytes. `plazo_ms` 0: sin plazo.
    async fn aviso(&mut self, e: &Enlace, esperado: u32, plazo_ms: u32) -> Result<Vec<u8>, Fallo> {
        let d = e.leer(RESPUESTAS, LARGO_AVISO, plazo_ms).await?;
        let llegado = le32(&d, 0)?;
        if llegado != esperado || d.len() < 12 {
            return Err(Fallo::protocolo(format!("el lector FPC avisó {:#x} en vez de {:#x}", llegado, esperado)));
        }
        Ok(d)
    }

    /// Espera el dedo y hace que el lector tome la imagen.
    async fn capturar(&mut self, e: &Enlace) -> Result<(), Fallo> {
        e.suceso(SucesoHuella::PonerDedo);
        loop {
            e.control_salida(ARMAR, 1, 0, &CAPTURA.to_le_bytes())?;
            if le32(&self.aviso(e, EVENTO_DEDO, 0).await?, 8)? == 0 {
                break;
            }
        }
        e.control_salida(TOMAR_IMAGEN, 0, 0, &[])?;
        self.aviso(e, EVENTO_IMAGEN, PLAZO).await?;
        e.suceso(SucesoHuella::QuitarDedo);
        Ok(())
    }

    async fn enumerar(&mut self, e: &Enlace) -> Result<Vec<Vec<u8>>, Fallo> {
        e.control_salida(ENUMERAR, 0, 0, &identidad(TIPO_COMODIN, SUB_CUALQUIERA, &COMODIN.to_le_bytes()))?;
        let d = self.aviso(e, EVENTO_LISTA, PLAZO).await?;
        let (fallo, n) = (le32(&d, 12)?, le32(&d, 16)? as usize);
        if fallo != 0 || n > HUELLAS_MAXIMAS {
            return Err(Fallo::protocolo(format!("el lector FPC no dio su lista (estado {}, {} huellas)", fallo as i32, n)));
        }
        let mut ids = Vec::new();
        // Cada entrada: subtipo (1), tipo (4), largo (4) e identidad (68).
        for c in d.get(20..).unwrap_or_default().chunks_exact(9 + LARGO_ID).take(n) {
            let (subtipo, tipo, largo) = (u32::from(c[0]), le32(c, 1)?, le32(c, 5)? as usize);
            if subtipo == SUB_PROPIO || tipo == TIPO_PROPIO {
                ids.push(c[9..9 + largo.min(LARGO_ID)].to_vec());
            }
        }
        Ok(ids)
    }

    /// La identidad con la que coincide la última imagen.
    fn coincidencia(&mut self, e: &Enlace) -> Result<Option<Vec<u8>>, Fallo> {
        let d = e.control_entrada(IDENTIFICAR, 0, 0, 20 + LARGO_ID)?;
        let (fallo, tipo, largo, subtipo) = (le32(&d, 0)?, le32(&d, 4)?, le32(&d, 12)? as usize, le32(&d, 16)?);
        if fallo != 0 || tipo != TIPO_PROPIO || subtipo != SUB_PROPIO || largo > LARGO_ID {
            return Ok(None);
        }
        Ok(d.get(20..20 + largo).map(<[u8]>::to_vec))
    }

    fn base(&self) -> Result<[u8; LARGO_BASE], Fallo> {
        self.base.ok_or_else(|| Fallo::protocolo("el lector FPC no dijo cuál es su base de huellas"))
    }
}

impl Sensor for Chip {
    const DONDE: Donde = Donde::Chip;

    async fn preparar(&mut self, e: &Enlace) -> Result<Ficha, Fallo> {
        if let Err(f) = e.reiniciar()
            && f.causa == Causa::Ausente
        {
            return Err(f);
        }
        e.control_salida(INICIAR, 1, 0, &SESION.to_le_bytes())?;
        let d = self.aviso(e, EVENTO_INICIO, PLAZO).await?;
        let version = String::from_utf8_lossy(d.get(20..36).unwrap_or_default());
        let detalle = format!("firmware {}", version.trim_end_matches('\0'));
        let base = e.control_entrada(CARGAR_BASE, 0, 0, 12 + LARGO_BASE)?;
        self.base = match le32(&base, 0)? {
            0 => base.get(12..12 + LARGO_BASE).and_then(|b| b.try_into().ok()),
            _ => None,
        };
        Ok(Ficha { nombre: String::from("lector de huella FPC"), capacidad: HUELLAS_MAXIMAS as u16, detalle })
    }

    async fn listar(&mut self, e: &Enlace) -> Result<Vec<Guardada>, Fallo> {
        Ok(self.enumerar(e).await?.iter().map(|i| guardada(i)).collect())
    }

    async fn inscribir(&mut self, e: &Enlace, nombre: &str) -> Result<Guardada, Fallo> {
        if self.enumerar(e).await?.len() >= HUELLAS_MAXIMAS {
            return Err(Fallo::nuevo(Causa::Lleno, "el lector no tiene lugar para otra huella"));
        }
        let mut azar = [0u8; 4];
        azar_obtener(&mut azar).map_err(|x| Fallo::sistema("AzarObtener", x))?;
        let mut limpio = nombre.replace('#', "");
        while limpio.len() > LARGO_ID - 9 {
            limpio.pop();
        }
        let id = format!("{}#{:08x}", limpio, u32::from_le_bytes(azar)).into_bytes();
        estado(&e.control_entrada(EMPEZAR_REGISTRO, 0, 0, 12)?, "empezar el registro")?;
        self.registrando = true;
        let mut hechas = 0;
        let mut malas = 0;
        while hechas < TOMAS {
            self.capturar(e).await?;
            let r = e.control_entrada(REGISTRAR, 0, 0, 8)?;
            let consejo = match le32(&r, 0)? {
                // Completo.
                0 => break,
                1 => {
                    hechas += 1;
                    e.suceso(SucesoHuella::Progreso { hechas, total: TOMAS });
                    continue;
                }
                3 => return Err(Fallo::nuevo(Causa::Rechazado, "ese dedo ya está inscrito")),
                4 => "centre el dedo en el lector",
                5 => "mueva un poco el dedo",
                6 => "no se pudo leer bien: limpie el lector y el dedo",
                n => return Err(Fallo::nuevo(Causa::Rechazado, format!("el lector FPC no pudo registrar: {}", n))),
            };
            malas += 1;
            if malas >= INTENTOS {
                return Err(Fallo::nuevo(Causa::Rechazado, "el lector rechaza demasiadas tomas"));
            }
            e.suceso(SucesoHuella::Repetir(String::from(consejo)));
        }
        self.registrando = false;
        estado(&e.control_entrada(TERMINAR_REGISTRO, 0, 0, 8)?, "terminar el registro")?;
        if self.coincidencia(e)?.is_some() {
            return Err(Fallo::nuevo(Causa::Rechazado, "ese dedo ya está inscrito"));
        }
        e.control_salida(ATAR_IDENTIDAD, 0, 0, &identidad(TIPO_PROPIO, SUB_PROPIO, &id))?;
        estado(&e.control_entrada(GUARDAR_BASE, 0, 0, 4)?, "guardar la huella")?;
        e.suceso(SucesoHuella::Progreso { hechas: TOMAS, total: TOMAS });
        Ok(guardada(&id))
    }

    async fn identificar(&mut self, e: &Enlace, candidatas: &[Guardada]) -> Result<Option<usize>, Fallo> {
        self.capturar(e).await?;
        Ok(self.coincidencia(e)?.and_then(|id| candidatas.iter().position(|c| c.datos == id)))
    }

    async fn borrar(&mut self, e: &Enlace, g: &Guardada) -> Result<(), Fallo> {
        e.control_salida(BORRAR_PLANTILLA, 0, 0, &identidad(TIPO_PROPIO, SUB_PROPIO, &g.datos))
    }

    async fn borrar_todas(&mut self, e: &Enlace, _hay: &[Guardada]) -> Result<(), Fallo> {
        let base = self.base()?;
        e.control_salida(BORRAR_BASE, 0, 0, &base)?;
        e.control_salida(CARGAR_BASE, 1, 0, &base)
    }

    async fn reposar(&mut self, e: &Enlace) -> Result<(), Fallo> {
        e.control_salida(ABORTAR, 1, 0, &[])?;
        // Lo que ya venía en camino.
        let _ = e.leer(RESPUESTAS, LARGO_AVISO, 20).await;
        if core::mem::take(&mut self.registrando) {
            e.control_entrada(TERMINAR_REGISTRO, 0, 0, 8)?;
        }
        Ok(())
    }
}
