//! VFS0050 (deslizar): paquetes de control de 125 bytes y líneas de 148.

use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::plataforma::SucesoHuella;
use controlador::{Causa, Fallo};
use huella::Imagen;
use lector_huella::{Enlace, Ficha, SensorImagen};

use crate::guion::vaciar;

const ENCENDER: &[u8] = include_bytes!("datos/vfs0050_turn_on.bin");
const APAGAR: &[u8] = include_bytes!("datos/vfs0050_turn_off.bin");
const SEGUIR_1: &[u8] = include_bytes!("datos/vfs0050_next_receive_1.bin");
const SEGUIR_2: &[u8] = include_bytes!("datos/vfs0050_next_receive_2.bin");
const CONFIRMAR: &[u8] = include_bytes!("datos/vfs0050_commit_out.bin");

const SALIDA: u8 = 0x01;
const CONTROL: u8 = 0x81;
const DATOS: u8 = 0x82;
const AVISO: u8 = 0x83;
const PLAZO: u32 = 1000;
const BLOQUE: usize = 65536;
const RESPUESTA_CONFIRMAR: usize = 1106;
const LINEA: usize = 148;
const ANCHO: usize = 100;
const ALTO_MAXIMO: usize = 3000;
/// Los dos resúmenes de una línea de ruido caen en este tramo.
const RUIDO: core::ops::Range<u8> = 41..216;
/// Los avisos de que hay un dedo.
const HAY_DEDO: [[u8; 5]; 3] = [[0x02, 0x00, 0x0e, 0x00, 0xf0], [0x02, 0x04, 0x0a, 0x00, 0xf0], [0x02, 0x00, 0x0a, 0x00, 0xf0]];

pub struct V0050;

impl V0050 {
    async fn destrabar(&mut self, e: &Enlace) -> Result<(), Fallo> {
        e.escribir(SALIDA, &[0x04])?;
        e.leer(CONTROL, 2, PLAZO).await?;
        vaciar(e, DATOS, BLOQUE, 20).await
    }

    /// Manda uno o dos paquetes de control y los confirma.
    async fn controlar(&mut self, e: &Enlace, paquetes: &[&[u8]], destrabar: bool) -> Result<(), Fallo> {
        for p in paquetes {
            e.escribir(SALIDA, p)?;
            e.leer(CONTROL, 2, PLAZO).await?;
        }
        e.escribir(SALIDA, CONFIRMAR)?;
        e.leer(CONTROL, RESPUESTA_CONFIRMAR, PLAZO).await?;
        let aviso = e.leer(AVISO, 5, PLAZO).await?;
        if aviso != [0; 5] {
            return Err(Fallo::protocolo(alloc::format!("el VFS0050 no confirmó la orden: aviso {:02x?}", aviso)));
        }
        vaciar(e, AVISO, 64, 20).await?;
        if destrabar {
            self.destrabar(e).await?;
        }
        Ok(())
    }

    /// Los puntos de las líneas buenas de una pasada.
    async fn pasada(&mut self, e: &Enlace) -> Result<Vec<u8>, Fallo> {
        let mut d = Vec::new();
        while d.len() < ALTO_MAXIMO * LINEA {
            match e.leer(DATOS, BLOQUE, 100).await {
                Ok(v) if !v.is_empty() => d.extend_from_slice(&v),
                Ok(_) => break,
                Err(f) if f.causa == Causa::PlazoVencido => break,
                Err(f) => return Err(f),
            }
        }
        let mut alto = d.len() / LINEA;
        let ruido = |l: &[u8]| RUIDO.contains(&l[4]) && RUIDO.contains(&l[5]);
        while alto > 0 && ruido(&d[(alto - 1) * LINEA..alto * LINEA]) {
            alto -= 1;
        }
        d.truncate(alto.min(ALTO_MAXIMO) * LINEA);
        Ok(d)
    }
}

impl SensorImagen for V0050 {
    async fn preparar(&mut self, e: &Enlace) -> Result<Ficha, Fallo> {
        e.reanudar().ok();
        vaciar(e, CONTROL, BLOQUE, 20).await?;
        vaciar(e, DATOS, BLOQUE, 20).await?;
        vaciar(e, AVISO, 64, 20).await?;
        self.destrabar(e).await?;
        self.controlar(e, &[APAGAR], true).await?;
        Ok(Ficha { nombre: String::from("lector de huella Validity VFS0050"), capacidad: 0, detalle: String::from("deslizar") })
    }

    async fn capturar(&mut self, e: &Enlace) -> Result<Imagen, Fallo> {
        loop {
            self.controlar(e, &[ENCENDER], false).await?;
            let aviso = e.leer(AVISO, 5, 0).await?;
            if !HAY_DEDO.iter().any(|h| aviso == h) && aviso.first() != Some(&0x01) {
                return Err(Fallo::protocolo(alloc::format!("el VFS0050 dio un aviso desconocido: {:02x?}", aviso)));
            }
            let d = self.pasada(e).await?;
            self.controlar(e, &[SEGUIR_1, SEGUIR_2], true).await?;
            if d.len() / LINEA >= ANCHO {
                let v: Vec<&[u8]> = d.chunks_exact(LINEA).map(|l| &l[8..8 + ANCHO]).collect();
                return Ok(huella::armado::armar_lineas(&v, ANCHO));
            }
            e.suceso(SucesoHuella::Repetir(String::from("deslice el dedo entero por el lector")));
            e.suceso(SucesoHuella::PonerDedo);
            // El tiempo que el sensor tarda en quedar listo.
            e.pausa(400).await?;
        }
    }

    async fn reposar(&mut self, e: &Enlace) -> Result<(), Fallo> {
        vaciar(e, DATOS, BLOQUE, 20).await?;
        self.destrabar(e).await?;
        self.controlar(e, &[APAGAR], true).await
    }
}
