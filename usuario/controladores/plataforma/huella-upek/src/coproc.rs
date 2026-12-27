//! El coprocesador TouchChip de UPEK: mensajes `Ciao` numerados; la imagen
//! llega en trozos.

use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::plataforma::SucesoHuella;
use controlador::{Causa, Fallo};
use huella::Imagen;
use lector_huella::{Enlace, Ficha, SensorImagen};

const ENTRADA: u8 = 0x81;
const SALIDA: u8 = 0x02;
const PLAZO: u32 = 4000;
const CORTA: usize = 64;
const RESPUESTA_MAXIMA: usize = 2052;

const INICIO_1: &[u8] = include_bytes!("datos/upek2020_init_1.bin");
const INICIO_2: &[u8] = include_bytes!("datos/upek2020_init_2.bin");
const INICIO_3: &[u8] = include_bytes!("datos/upek2020_init_3.bin");
const INICIO_4: &[u8] = include_bytes!("datos/upek2020_init_4.bin");
const TOMAR: &[u8] = include_bytes!("datos/upek2020_init_capture.bin");
const TOMAR_APOYADO: &[u8] = include_bytes!("datos/upek2020_init_capture_press.bin");
const SEGUIR: &[u8] = include_bytes!("datos/upek2020_ack_00_28.bin");
const SEGUIR_08: &[u8] = include_bytes!("datos/upek2020_ack_08.bin");
const OTRO_TROZO: &[u8] = include_bytes!("datos/upek2020_ack_frame.bin");
const CERRAR: &[u8] = include_bytes!("datos/upek2020_deinit.bin");

/// CRC-16 de polinomio 0x1021 desde cero.
fn crc(datos: &[u8]) -> u16 {
    datos.iter().fold(0u16, |c, &b| {
        (0..8).fold(c ^ (u16::from(b) << 8), |c, _| if c & 0x8000 != 0 { (c << 1) ^ 0x1021 } else { c << 1 })
    })
}

#[derive(Default)]
pub struct Coproc {
    secuencia: u8,
    ancho: usize,
    alto: usize,
    /// Si se apoya el dedo en lugar de deslizarlo.
    apoyado: bool,
}

impl Coproc {
    /// Manda un mensaje fijo con la secuencia y la suma puestas.
    fn mandar(e: &Enlace, molde: &[u8], secuencia: u8) -> Result<(), Fallo> {
        let mut m = molde.to_vec();
        let n = m.len();
        if n < 9 {
            return Err(Fallo::protocolo("mensaje UPEK demasiado corto"));
        }
        m[5] = (m[5] & 0x0f) | (secuencia << 4);
        let c = crc(&m[4..n - 2]);
        m[n - 2..].copy_from_slice(&c.to_le_bytes());
        e.escribir(SALIDA, &m)
    }

    fn numerado(&mut self, e: &Enlace, molde: &[u8]) -> Result<(), Fallo> {
        Self::mandar(e, molde, self.secuencia)?;
        self.secuencia = self.secuencia.wrapping_add(1);
        Ok(())
    }

    /// Un mensaje entero, juntando lo que venga partido.
    async fn recibir(&mut self, e: &Enlace, plazo: u32) -> Result<Vec<u8>, Fallo> {
        let mut m = e.leer(ENTRADA, CORTA, plazo).await?;
        while m.is_empty() {
            m = e.leer(ENTRADA, CORTA, plazo).await?;
        }
        if m.len() < 7 {
            return Err(Fallo::protocolo("respuesta UPEK demasiado corta"));
        }
        let total = (usize::from(m[5] & 0x0f) << 8) + usize::from(m[6]) + 9;
        if total > RESPUESTA_MAXIMA {
            return Err(Fallo::protocolo("respuesta UPEK demasiado larga"));
        }
        while m.len() < total {
            let resto = e.leer(ENTRADA, RESPUESTA_MAXIMA - CORTA, PLAZO).await?;
            if resto.is_empty() {
                return Err(Fallo::protocolo("respuesta UPEK cortada"));
            }
            m.extend_from_slice(&resto);
        }
        m.truncate(total);
        Ok(m)
    }

    /// Los datos de imagen de un trozo.
    fn trozo(m: &[u8], imagen: &mut Vec<u8>) -> Result<(), Fallo> {
        let mal = || Fallo::protocolo("trozo de imagen UPEK mal formado");
        let mut largo = (usize::from(m[5] & 0x0f) << 8 | usize::from(m[6])).checked_sub(1).ok_or_else(mal)?;
        let mut desde = 8;
        match m.get(7) {
            Some(0x2c) => {
                largo = largo.checked_sub(10).ok_or_else(mal)?;
                desde += 10;
            }
            Some(0x20) => largo = largo.checked_sub(4).ok_or_else(mal)?,
            _ => {}
        }
        imagen.extend_from_slice(m.get(desde..desde + largo).ok_or_else(mal)?);
        Ok(())
    }

    fn cancelar_captura(&mut self, e: &Enlace) -> Result<(), Fallo> {
        Self::mandar(e, CERRAR, self.secuencia)
    }
}

impl SensorImagen for Coproc {
    async fn preparar(&mut self, e: &Enlace) -> Result<Ficha, Fallo> {
        if let Err(f) = e.reiniciar()
            && f.causa == Causa::Ausente
        {
            return Err(f);
        }
        (self.secuencia, self.ancho, self.alto) = (0, 0, 0);
        // `None` es el pedido de control que va entre los envíos.
        let pasos = [None, Some(INICIO_1), Some(INICIO_2), None, Some(INICIO_3), Some(INICIO_4)];
        for (i, paso) in pasos.into_iter().enumerate() {
            match paso {
                None => e.control_salida(0x0c, 0x100, 0x0400, &[0])?,
                // Solo el último va con la secuencia propia.
                Some(m) if i == pasos.len() - 1 => self.numerado(e, m)?,
                Some(m) => Self::mandar(e, m, 0)?,
            }
            let r = e.leer(ENTRADA, CORTA, PLAZO).await?;
            if r.get(12) == Some(&0x06) && r.get(13) == Some(&0x14) && r.len() >= 54 {
                let sensor = (u16::from_le_bytes([r[50], r[51]]), u16::from_le_bytes([r[52], r[53]]));
                (self.ancho, self.alto) = match sensor {
                    (256, 360) => (192, 270),
                    (208, 288) => (156, 216),
                    (248, 360) => (186, 270),
                    (192, 512) => (144, 384),
                    (144, 512) => (108, 384),
                    (a, b) => return Err(Fallo::protocolo(alloc::format!("sensor UPEK de tamaño desconocido: {}x{}", a, b))),
                };
                self.apoyado = r[49] & 0x80 == 0;
            }
        }
        if self.ancho == 0 {
            return Err(Fallo::protocolo("el coprocesador UPEK no dijo el tamaño de su sensor"));
        }
        Ok(Ficha {
            nombre: String::from("lector de huella UPEK TouchChip"),
            capacidad: 0,
            detalle: alloc::format!("{}x{}, {}", self.ancho, self.alto, if self.apoyado { "apoyar" } else { "deslizar" }),
        })
    }

    async fn capturar(&mut self, e: &Enlace) -> Result<Imagen, Fallo> {
        let esperada = self.ancho * self.alto;
        'captura: loop {
            self.numerado(e, if self.apoyado { TOMAR_APOYADO } else { TOMAR })?;
            let mut imagen = Vec::new();
            loop {
                let m = self.recibir(e, PLAZO).await?;
                match (m.get(4), m.get(7)) {
                    (Some(0x08), _) => Self::mandar(e, SEGUIR_08, 0)?,
                    (Some(0x00), Some(0x28)) => {
                        let aviso = match m.get(18) {
                            Some(0x0c | 0x00 | 0x01 | 0x13) => None,
                            Some(0x1e) => Some("deslice el dedo entero"),
                            Some(0x1d) => Some("centre el dedo"),
                            _ => Some("apoye el dedo de nuevo"),
                        };
                        if let Some(a) = aviso {
                            e.suceso(SucesoHuella::Repetir(String::from(a)));
                        }
                        self.numerado(e, SEGUIR)?;
                        // Al deslizar, un intento perdido cierra la captura.
                        if !self.apoyado && (aviso.is_some() || m.get(18) == Some(&0x13)) {
                            self.recibir(e, PLAZO).await?;
                            continue 'captura;
                        }
                    }
                    (Some(0x00), Some(&clase @ (0x2c | 0x24 | 0x20))) => {
                        Self::trozo(&m, &mut imagen)?;
                        if imagen.len() > esperada * 2 {
                            return Err(Fallo::protocolo("el coprocesador UPEK mandó de más"));
                        }
                        if clase == 0x20 {
                            break;
                        }
                        self.numerado(e, OTRO_TROZO)?;
                    }
                    _ => return Err(Fallo::protocolo(alloc::format!("mensaje UPEK inesperado: {:02x?}", &m[..m.len().min(8)]))),
                }
            }
            if imagen.len() != esperada {
                return Err(Fallo::protocolo(alloc::format!("imagen UPEK de {} bytes en lugar de {}", imagen.len(), esperada)));
            }
            return Ok(Imagen::nueva(self.ancho, self.alto, imagen));
        }
    }

    async fn reposar(&mut self, e: &Enlace) -> Result<(), Fallo> {
        let _ = e.leer(ENTRADA, RESPUESTA_MAXIMA, 100).await;
        self.cancelar_captura(e)?;
        self.secuencia = self.secuencia.wrapping_add(1);
        let _ = e.leer(ENTRADA, CORTA, 500).await;
        Ok(())
    }
}
