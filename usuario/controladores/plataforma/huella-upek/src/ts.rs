//! UPEK TouchStrip (0483:2016): compara en el chip, pero la plantilla la guarda
//! el equipo y se la manda en cada verificación. Los mensajes son
//! `Ciao | sec | sec.largo | largo | datos | CRC`.

use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::plataforma::SucesoHuella;
use controlador::{Causa, Fallo};
use lector_huella::{Donde, Enlace, Ficha, Guardada, Sensor};

const ENTRADA: u8 = 0x81;
const SALIDA: u8 = 0x02;
const PLAZO: u32 = 5000;
const TROZO: usize = 0x40;
const LARGO_MAXIMO: usize = 0x1000;
const PASO_SECUENCIA: u8 = 0x10;
const OCUPADO: u8 = 0x08;
const TOMAS: u8 = 3;
/// Preguntas sin novedad antes de dejar de esperar (una cada 50 ms).
const PREGUNTAS_MAXIMAS: u32 = 1200;

const RESPUESTA_03: [u8; 8] = [0x01, 0x00, 0xe8, 0x03, 0x00, 0x00, 0xff, 0x07];
const INICIO_08: [u8; 25] = [
    0x04, 0x83, 0x00, 0x2c, 0x22, 0x23, 0x97, 0xc9, 0xa7, 0x15, 0xa0, 0x8a, 0xab, 0x3c, 0xd0, 0xbf, 0xdb, 0xf3,
    0x92, 0x6f, 0xae, 0x3b, 0x1e, 0x44, 0xc4,
];
const INICIO_0C: [u8; 5] = [0x04, 0x03, 0x00, 0x00, 0x00];
const INICIO_0B: [u8; 105] = [
    0x04, 0x03, 0x00, 0x00, 0x00, 0x60, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0xf4, 0x01, 0x00, 0x00, 0x64, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02,
    0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00,
    0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x0a, 0x00, 0x0a, 0x00, 0x64, 0x00, 0xf4, 0x01, 0x32,
    0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x08, 0x00,
];
const EMPEZAR_REGISTRO: [u8; 8] = [0x02, 0xc0, 0xd4, 0x01, 0x00, 0x04, 0x00, 0x08];
const CABECERA_VERIFICAR: [u8; 25] = [
    0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xc0, 0xd4, 0x01, 0x00, 0x20,
    0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00,
];
const PREGUNTAR: [u8; 2] = [0x30, 0x01];
/// Con lo que empieza la plantilla que devuelve un registro.
const PLANTILLA_LISTA: [u8; 5] = [0x12, 0xff, 0xff, 0xff, 0xff];

/// CRC-16 de polinomio 0x1021 desde cero.
fn crc(datos: &[u8]) -> u16 {
    datos.iter().fold(0u16, |c, &b| {
        (0..8).fold(c ^ (u16::from(b) << 8), |c, _| if c & 0x8000 != 0 { (c << 1) ^ 0x1021 } else { c << 1 })
    })
}

fn mal(que: &str) -> Fallo {
    Fallo::protocolo(alloc::format!("el lector UPEK mandó un mensaje mal formado: {}", que))
}

enum Mensaje {
    /// Una orden del lector: su secuencia.
    Orden(u8),
    /// La respuesta a una orden nuestra: secuencia, suborden y datos.
    Respuesta(u8, u8, Vec<u8>),
}

#[derive(Default)]
pub struct TouchStrip {
    secuencia: u8,
}

impl TouchStrip {
    fn mandar(e: &Enlace, a: u8, b: u8, datos: &[u8]) -> Result<(), Fallo> {
        if datos.len() > LARGO_MAXIMO - 9 {
            return Err(Fallo::nuevo(Causa::Argumento, "mensaje demasiado largo para el lector UPEK"));
        }
        let largo = datos.len() as u16;
        let mut m = b"Ciao".to_vec();
        m.extend_from_slice(&[a, b | (largo >> 8) as u8 & 0x0f, largo as u8]);
        m.extend_from_slice(datos);
        let c = crc(&m[4..]);
        m.extend_from_slice(&c.to_le_bytes());
        e.escribir(SALIDA, &m)
    }

    /// Una orden `28` con su suborden, con la secuencia siguiente.
    fn orden(&mut self, e: &Enlace, suborden: u8, datos: &[u8]) -> Result<(), Fallo> {
        self.secuencia = self.secuencia.wrapping_add(PASO_SECUENCIA);
        let [a, b] = (datos.len() as u16).wrapping_add(3).to_le_bytes();
        let mut c = alloc::vec![0x28, a, b, 0, 0, suborden];
        c.extend_from_slice(datos);
        Self::mandar(e, 0, self.secuencia, &c)
    }

    async fn recibir(&mut self, e: &Enlace) -> Result<Mensaje, Fallo> {
        loop {
            let mut m = e.leer(ENTRADA, TROZO, PLAZO).await?;
            if m.len() < 9 || &m[..4] != b"Ciao" {
                return Err(mal("cabecera"));
            }
            let largo = usize::from(m[5] & 0x0f) << 8 | usize::from(m[6]);
            if largo + 9 > TROZO {
                let resto = e.leer(ENTRADA, largo + 9 - TROZO, PLAZO).await?;
                m.extend_from_slice(&resto);
            }
            let cuerpo = m.get(4..largo + 7).ok_or_else(|| mal("cortado"))?;
            let suma = m.get(largo + 7..largo + 9).ok_or_else(|| mal("sin suma"))?;
            if crc(cuerpo) != u16::from_le_bytes([suma[0], suma[1]]) {
                return Err(mal("suma"));
            }
            let (a, b) = (m[4], m[5] & 0xf0);
            let datos = &m[7..7 + largo];
            return match (a, b) {
                (OCUPADO, 0) => {
                    Self::mandar(e, 0x09, 0, &[])?;
                    continue;
                }
                (a, 0) if a != 0 => Ok(Mensaje::Orden(a)),
                (0, b) => {
                    let Some([0x28, x, y, _, _, suborden, resto @ ..]) = datos.get(..) else { return Err(mal("respuesta")) };
                    let interior = usize::from(u16::from_le_bytes([*x, *y]));
                    let resto = interior.checked_sub(3).and_then(|n| resto.get(..n));
                    Ok(Mensaje::Respuesta(b, *suborden, resto.ok_or_else(|| mal("largo interior"))?.to_vec()))
                }
                _ => Err(mal("clase")),
            };
        }
    }

    async fn esperar_orden(&mut self, e: &Enlace, secuencia: u8) -> Result<(), Fallo> {
        match self.recibir(e).await? {
            Mensaje::Orden(s) if s == secuencia => {
                self.secuencia = s;
                Ok(())
            }
            _ => Err(mal("se esperaba una orden del lector")),
        }
    }

    async fn respuesta(&mut self, e: &Enlace) -> Result<(u8, Vec<u8>), Fallo> {
        match self.recibir(e).await? {
            Mensaje::Respuesta(s, suborden, datos) if s == self.secuencia => Ok((suborden, datos)),
            _ => Err(mal("se esperaba la respuesta a la orden")),
        }
    }

    async fn abrir(&mut self, e: &Enlace) -> Result<(), Fallo> {
        e.control_salida(0x0c, 0x100, 0x0400, &[0])?;
        self.secuencia = 0xf0;
        self.esperar_orden(e, 3).await?;
        self.secuencia = self.secuencia.wrapping_add(1);
        Self::mandar(e, self.secuencia, 0, &RESPUESTA_03)?;
        self.esperar_orden(e, 5).await?;
        self.secuencia = 0xf0;
        for (suborden, datos) in
            [(0x06, &[0x04][..]), (0x07, &[0x04][..]), (0x08, &INICIO_08[..]), (0x0c, &INICIO_0C[..]), (0x0b, &INICIO_0B[..])]
        {
            self.orden(e, suborden, datos)?;
            if self.respuesta(e).await?.0 != suborden {
                return Err(mal("respondió otra orden al abrir"));
            }
        }
        Ok(())
    }

    async fn cerrar(&mut self, e: &Enlace) -> Result<(), Fallo> {
        Self::mandar(e, 0x07, 0, &[0])?;
        self.esperar_orden(e, 1).await
    }

    async fn registrar(&mut self, e: &Enlace) -> Result<Vec<u8>, Fallo> {
        self.abrir(e).await?;
        self.orden(e, 0x02, &EMPEZAR_REGISTRO)?;
        if self.respuesta(e).await?.0 != 0 {
            return Err(mal("no empezó el registro"));
        }
        e.suceso(SucesoHuella::PonerDedo);
        let (mut hechas, mut pasada, mut quietas) = (0, false, 0);
        loop {
            self.orden(e, 0x00, &PREGUNTAR)?;
            match self.respuesta(e).await? {
                (0, d) => {
                    let estado = *d.get(5).filter(|_| d.len() == 14).ok_or_else(|| mal("estado de la toma"))?;
                    quietas += 1;
                    match estado {
                        0x20 => pasada = true,
                        0x0c | 0x0d | 0x0e | 0x26 | 0x27 | 0x2e => {
                            if pasada {
                                (pasada, quietas) = (false, 0);
                                hechas += 1;
                                e.suceso(SucesoHuella::Progreso { hechas, total: TOMAS });
                            }
                        }
                        0x0b | 0x1c | 0x23 => e.suceso(SucesoHuella::Repetir(String::from("deslice el dedo de nuevo"))),
                        0x0f => e.suceso(SucesoHuella::QuitarDedo),
                        0x1e => e.suceso(SucesoHuella::Repetir(String::from("deslice el dedo entero"))),
                        0x24 => e.suceso(SucesoHuella::Repetir(String::from("centre el dedo"))),
                        0x00 => {}
                        n => return Err(Fallo::protocolo(alloc::format!("el lector UPEK dio un estado desconocido: {:#04x}", n))),
                    }
                }
                (2, d) => {
                    let p = d.strip_prefix(&PLANTILLA_LISTA[..]).ok_or_else(|| mal("plantilla"))?;
                    return Ok(p.to_vec());
                }
                _ => return Err(mal("suborden inesperada en el registro")),
            }
            if quietas > PREGUNTAS_MAXIMAS {
                return Err(Fallo::plazo("el lector UPEK no avanzó en el registro"));
            }
            e.pausa(50).await?;
        }
    }

    /// Una pasada del dedo contra una plantilla.
    async fn verificar(&mut self, e: &Enlace, plantilla: &[u8]) -> Result<bool, Fallo> {
        'otra: loop {
            self.abrir(e).await?;
            let mut m = CABECERA_VERIFICAR.to_vec();
            m.extend_from_slice(plantilla);
            self.orden(e, 0x03, &m)?;
            e.suceso(SucesoHuella::PonerDedo);
            let mut quietas = 0;
            let mut primera = true;
            loop {
                if !primera {
                    self.orden(e, 0x00, &PREGUNTAR)?;
                }
                primera = false;
                match self.respuesta(e).await? {
                    (0, d) => match *d.get(5).filter(|_| d.len() == 14).ok_or_else(|| mal("estado de la toma"))? {
                        0x00 | 0x0c | 0x20 => {}
                        estado => {
                            let que = match estado {
                                0x0f => "quite el dedo",
                                0x1c => "deslice más despacio",
                                0x1d | 0x24 => "centre el dedo",
                                0x1e => "deslice el dedo entero",
                                _ => "deslice el dedo de nuevo",
                            };
                            e.suceso(SucesoHuella::Repetir(String::from(que)));
                            self.cerrar(e).await?;
                            continue 'otra;
                        }
                    },
                    (3, d) => {
                        let coincide = match d.get(..2) {
                            Some([0x12, 0x00]) => false,
                            Some([0x12, 0x01]) => true,
                            _ => return Err(mal("resultado de la comparación")),
                        };
                        self.cerrar(e).await?;
                        return Ok(coincide);
                    }
                    _ => return Err(mal("suborden inesperada al verificar")),
                }
                quietas += 1;
                if quietas > PREGUNTAS_MAXIMAS {
                    return Err(Fallo::plazo("el lector UPEK no vio ningún dedo"));
                }
                e.pausa(50).await?;
            }
        }
    }
}

impl Sensor for TouchStrip {
    const DONDE: Donde = Donde::ChipSinLista;

    async fn preparar(&mut self, e: &Enlace) -> Result<Ficha, Fallo> {
        e.reanudar().ok();
        self.abrir(e).await?;
        self.cerrar(e).await?;
        Ok(Ficha { nombre: String::from("lector de huella UPEK TouchStrip"), capacidad: 0, detalle: String::from("deslizar") })
    }

    async fn inscribir(&mut self, e: &Enlace, nombre: &str) -> Result<Guardada, Fallo> {
        let datos = self.registrar(e).await?;
        self.cerrar(e).await?;
        Ok(Guardada { nombre: String::from(nombre), datos })
    }

    async fn identificar(&mut self, e: &Enlace, candidatas: &[Guardada]) -> Result<Option<usize>, Fallo> {
        // El lector compara de a una: cada candidata pide su pasada.
        for (i, c) in candidatas.iter().enumerate() {
            if self.verificar(e, &c.datos).await? {
                return Ok(Some(i));
            }
        }
        Ok(None)
    }

    async fn reposar(&mut self, e: &Enlace) -> Result<(), Fallo> {
        let _ = e.leer(ENTRADA, TROZO, 100).await;
        Self::mandar(e, 0x07, 0, &[0])
    }
}
