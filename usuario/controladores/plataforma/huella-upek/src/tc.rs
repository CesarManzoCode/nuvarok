//! UPEK TouchChip (apoyar): órdenes fijas de 64 bytes y la imagen de 208x288
//! a pedido.

use alloc::string::String;

use controlador::{Causa, Fallo};
use huella::Imagen;
use lector_huella::{Enlace, Ficha, SensorImagen};

const PLAZO: u32 = 4000;
const ORDEN: usize = 64;
const ANCHO: usize = 208;
const ALTO: usize = 288;
/// Un punto más oscuro que esto es dedo.
const OSCURO: u8 = 160;
const ESCANEAR: &[u8] = include_bytes!("datos/upektc_escanear.bin");

pub struct Modelo {
    salida: u8,
    entrada: u8,
    /// Por orden: `largo de respuesta (u16), 64 bytes`.
    inicio: &'static [u8],
    /// Puntos oscuros desde los que hay dedo.
    umbral: usize,
}

pub const DE_2015: Modelo =
    Modelo { salida: 0x03, entrada: 0x82, inicio: include_bytes!("datos/upektc_inicio.bin"), umbral: 10_000 };
pub const DE_3001: Modelo =
    Modelo { salida: 0x02, entrada: 0x81, inicio: include_bytes!("datos/upeket_inicio.bin"), umbral: 5000 };

pub struct TouchChip {
    modelo: &'static Modelo,
}

impl TouchChip {
    pub fn nuevo(modelo: &'static Modelo) -> TouchChip {
        TouchChip { modelo }
    }

    async fn toma(&mut self, e: &Enlace) -> Result<Imagen, Fallo> {
        e.escribir(self.modelo.salida, ESCANEAR)?;
        let d = e.leer(self.modelo.entrada, ANCHO * ALTO, PLAZO).await?;
        if d.len() != ANCHO * ALTO {
            return Err(Fallo::protocolo(alloc::format!("el TouchChip mandó una imagen de {} bytes", d.len())));
        }
        Ok(Imagen::nueva(ANCHO, ALTO, d))
    }

    fn hay_dedo(&self, im: &Imagen) -> bool {
        im.pixeles.iter().filter(|&&p| p < OSCURO).count() >= self.modelo.umbral
    }
}

impl SensorImagen for TouchChip {
    async fn preparar(&mut self, e: &Enlace) -> Result<Ficha, Fallo> {
        if let Err(f) = e.reiniciar()
            && f.causa == Causa::Ausente
        {
            return Err(f);
        }
        for (i, paso) in self.modelo.inicio.chunks_exact(2 + ORDEN).enumerate() {
            e.escribir(self.modelo.salida, &paso[2..])?;
            let largo = usize::from(u16::from_le_bytes([paso[0], paso[1]]));
            if largo != 0 {
                e.leer(self.modelo.entrada, largo, PLAZO)
                    .await
                    .map_err(|f| f.en(&alloc::format!("orden {} de la preparación", i)))?;
            }
        }
        Ok(Ficha { nombre: String::from("lector de huella UPEK TouchChip"), capacidad: 0, detalle: String::from("208x288") })
    }

    async fn capturar(&mut self, e: &Enlace) -> Result<Imagen, Fallo> {
        loop {
            let im = self.toma(e).await?;
            if self.hay_dedo(&im) {
                // La que decidió puede tener el dedo a medio apoyar.
                return self.toma(e).await;
            }
            e.pausa(20).await?;
        }
    }

    async fn levantar(&mut self, e: &Enlace) -> Result<(), Fallo> {
        loop {
            let im = self.toma(e).await?;
            if !self.hay_dedo(&im) {
                return Ok(());
            }
            e.pausa(50).await?;
        }
    }

    async fn reposar(&mut self, e: &Enlace) -> Result<(), Fallo> {
        let _ = e.leer(self.modelo.entrada, ANCHO * ALTO, 100).await;
        Ok(())
    }
}
