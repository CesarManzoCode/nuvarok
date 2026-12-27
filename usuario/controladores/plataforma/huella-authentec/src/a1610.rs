//! AES1610 (deslizar): registros, franjas de 128x8 y ganancia según lo que se
//! ve en cada una.

use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::plataforma::SucesoHuella;
use controlador::Fallo;
use huella::Imagen;
use lector_huella::{Enlace, Ficha, SensorImagen};

use crate::comun::{exactos, franja, registros, suma, vaciar};
use crate::tablas::{
    AES1610_CAPTURE_REQS, AES1610_CAPTURE_STOP, AES1610_FINGER_DET_REQS, AES1610_INIT, AES1610_STRIP_SCAN_REQS,
};

const ANCHO: usize = 128;
const ALTO_FRANJA: usize = 8;
const BYTES_IMAGEN: usize = ANCHO * ALTO_FRANJA / 2;
const LARGO_DEDO: usize = 19;
const LARGO_FRANJA: usize = 665;
/// Dónde van en `CAPTURE_REQS` los tres primeros pares de ganancia y el último.
const PARES_GANANCIA: [usize; 4] = [8, 9, 10, 21];
const ESCALA_BE: [u8; 8] = [0x23, 0x43, 0x63, 0x64, 0x65, 0x67, 0x6a, 0x6b];
const ESCALA_BD: [u8; 7] = [0x28, 0x2b, 0x30, 0x3b, 0x45, 0x49, 0x4b];
const VACIAS_PARA_PARAR: u32 = 10;
const FRANJAS_MAXIMAS: usize = 350;
const FRANJAS_MINIMAS: usize = 4;

#[derive(Default)]
pub struct A1610 {
    /// Los cuatro valores de ganancia y la posición en las dos escalas.
    ganancia: [u8; 4],
    be: usize,
    bd: usize,
}

fn acercar(pos: usize, meta: usize) -> usize {
    match pos.cmp(&meta) {
        core::cmp::Ordering::Less => pos + 1,
        core::cmp::Ordering::Greater => pos - 1,
        core::cmp::Ordering::Equal => pos,
    }
}

impl A1610 {
    async fn hay_dedo(&mut self, e: &Enlace) -> Result<bool, Fallo> {
        registros(e, AES1610_FINGER_DET_REQS)?;
        let d = exactos(e, LARGO_DEDO).await?;
        if suma(&d[3..17]) <= 20 {
            return Ok(false);
        }
        self.ganancia = match () {
            () if d[1] > 0x78 => [0x6b, 0x06, 0x35, 0x4b],
            () if d[1] > 0x55 => [0x63, 0x15, 0x35, 0x3b],
            () if d[1] > 0x40 || d[16] > 0x19 => [0x43, 0x13, 0x35, 0x30],
            () => [0x23, 0x07, 0x35, 0x28],
        };
        Ok(true)
    }

    fn ajustar(&mut self, d: &[u8]) {
        let (nivel, segundo) = if d[514] > 0x78 {
            self.be = (self.be + 1).min(ESCALA_BE.len() - 1);
            self.bd = (self.bd + 1).min(ESCALA_BD.len() - 1);
            (None, 0x04)
        } else if d[514] > 0x55 {
            (Some(2), 0x15)
        } else if d[514] > 0x40 || d[529] > 0x19 {
            (Some(1), 0x13)
        } else {
            self.be = self.be.saturating_sub(1);
            self.bd = self.bd.saturating_sub(1);
            (None, 0x07)
        };
        if let Some(meta) = nivel {
            self.be = acercar(self.be, meta);
            self.bd = acercar(self.bd, meta);
        }
        self.ganancia = [ESCALA_BE[self.be], segundo, 0x35, ESCALA_BD[self.bd]];
    }
}

impl SensorImagen for A1610 {
    async fn preparar(&mut self, e: &Enlace) -> Result<Ficha, Fallo> {
        e.reanudar().ok();
        vaciar(e, LARGO_FRANJA).await?;
        registros(e, AES1610_INIT)?;
        Ok(Ficha { nombre: String::from("lector de huella AuthenTec AES1610"), capacidad: 0, detalle: String::from("deslizar") })
    }

    async fn capturar(&mut self, e: &Enlace) -> Result<Imagen, Fallo> {
        loop {
            while !self.hay_dedo(e).await? {
                e.pausa(10).await?;
            }
            let mut pares = AES1610_CAPTURE_REQS.to_vec();
            for (&i, &v) in PARES_GANANCIA.iter().zip(&self.ganancia) {
                if let Some(p) = pares.get_mut(i) {
                    p.1 = v;
                }
            }
            registros(e, &pares)?;
            exactos(e, LARGO_FRANJA).await?;
            let mut franjas: Vec<Vec<u8>> = Vec::new();
            let mut vacias = 0;
            while vacias <= VACIAS_PARA_PARAR && franjas.len() < FRANJAS_MAXIMAS {
                let pares: Vec<(u8, u8)> = AES1610_STRIP_SCAN_REQS
                    .iter()
                    .enumerate()
                    .map(|(i, &(r, v))| (r, self.ganancia.get(i).copied().unwrap_or(v)))
                    .collect();
                registros(e, &pares)?;
                let d = exactos(e, LARGO_FRANJA).await?;
                if d[516..530].iter().any(|&b| b != 0) {
                    franjas.push(franja(&d[1..1 + BYTES_IMAGEN], ANCHO, ALTO_FRANJA));
                    vacias = 0;
                } else {
                    vacias += 1;
                }
                self.ajustar(&d);
                e.pausa(0).await?;
            }
            registros(e, AES1610_CAPTURE_STOP)?;
            (self.be, self.bd) = (0, 0);
            if franjas.len() >= FRANJAS_MINIMAS {
                return Ok(huella::armado::armar_tiras(&franjas, ANCHO, ALTO_FRANJA));
            }
            e.suceso(SucesoHuella::Repetir(String::from("deslice el dedo entero por el lector")));
            e.suceso(SucesoHuella::PonerDedo);
        }
    }

    async fn reposar(&mut self, e: &Enlace) -> Result<(), Fallo> {
        registros(e, AES1610_CAPTURE_STOP)?;
        vaciar(e, LARGO_FRANJA).await
    }
}
