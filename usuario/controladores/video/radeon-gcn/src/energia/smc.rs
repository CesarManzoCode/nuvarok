//! El buzón y la memoria del SMC (SMU 7): con ellos se reparte el reloj en las
//! tablas que el firmware del SMC ya tiene en marcha.

use alloc::format;
use alloc::vec::Vec;

use controlador::{Causa, Fallo, espera};

use crate::mmio::Mmio;

const SMC_MESSAGE_0: u32 = 0x94;
const SMC_RESP_0: u32 = 0x95;
const SMC_MSG_ARG_0: u32 = 0xa4;
const PLAZO_US: u64 = 500_000;
const BIEN: u32 = 1;

/// La cabecera del firmware en la memoria del SMC, y dónde termina esta.
pub const CABECERA: u32 = 0x2_0000;
pub const FIN_DE_MEMORIA: u32 = 0x4_0000;

/// Manda un mensaje y da el argumento que deja la respuesta.
pub fn mensaje(mmio: &Mmio, numero: u32, argumento: u32) -> Result<u32, Fallo> {
    let contestado = || mmio.leer(SMC_RESP_0) & 0xffff != 0;
    if !espera::hasta(PLAZO_US, contestado) {
        return Err(Fallo::nuevo(Causa::PlazoVencido, format!("el SMC está ocupado y no toma el mensaje {numero:#x}")));
    }
    mmio.escribir(SMC_MSG_ARG_0, argumento);
    mmio.escribir(SMC_RESP_0, 0);
    mmio.escribir(SMC_MESSAGE_0, numero);
    if !espera::hasta(PLAZO_US, contestado) {
        return Err(Fallo::nuevo(Causa::PlazoVencido, format!("el SMC no contesta el mensaje {numero:#x}")));
    }
    match mmio.leer(SMC_RESP_0) & 0xffff {
        BIEN => Ok(mmio.leer(SMC_MSG_ARG_0)),
        otra => Err(Fallo::nuevo(Causa::Protocolo, format!("el SMC contestó {otra:#x} al mensaje {numero:#x}"))),
    }
}

fn comprobar(direccion: u32) -> Result<(), Fallo> {
    if direccion % 4 != 0 || direccion >= FIN_DE_MEMORIA {
        return Err(Fallo::protocolo(format!("dirección {direccion:#x} fuera de la memoria del SMC")));
    }
    Ok(())
}

/// Una palabra de la memoria del SMC. El índice no puede estar en avance
/// automático.
pub fn leer(mmio: &Mmio, direccion: u32) -> Result<u32, Fallo> {
    comprobar(direccion)?;
    Ok(mmio.leer_smc(direccion))
}

/// Una dirección que la cabecera del firmware declara, a `en` bytes de ella.
pub fn puntero(mmio: &Mmio, en: u32) -> Result<u32, Fallo> {
    let direccion = leer(mmio, CABECERA.saturating_add(en))?;
    if direccion == 0 || direccion % 4 != 0 || direccion >= FIN_DE_MEMORIA {
        return Err(Fallo::protocolo(format!("el firmware del SMC declara una tabla en {direccion:#x}")));
    }
    Ok(direccion)
}

/// Copia bytes a la memoria del SMC, que guarda el primer byte en lo alto de
/// cada palabra. Las palabras a medias se leen y se completan.
pub fn escribir(mmio: &Mmio, direccion: u32, datos: &[u8]) -> Result<(), Fallo> {
    let largo = u32::try_from(datos.len()).map_err(|_| Fallo::protocolo("demasiados datos para el SMC"))?;
    let fin = direccion.checked_add(largo).filter(|&f| f <= FIN_DE_MEMORIA);
    let Some(fin) = fin else {
        return Err(Fallo::protocolo(format!("{largo} bytes desde {direccion:#x} se salen de la memoria del SMC")));
    };
    let mut en = direccion & !3;
    while en < fin {
        let completa = en >= direccion && en.saturating_add(4) <= fin;
        let mut palabra = if completa { [0; 4] } else { leer(mmio, en)?.to_be_bytes() };
        for (n, byte) in palabra.iter_mut().enumerate() {
            let a = en + n as u32;
            if a >= direccion && a < fin {
                *byte = datos.get((a - direccion) as usize).copied().unwrap_or(0);
            }
        }
        comprobar(en)?;
        mmio.escribir_smc(en, u32::from_be_bytes(palabra));
        en = en.saturating_add(4);
    }
    Ok(())
}

/// Una tabla que se arma en el orden de bytes del SMC.
pub struct Tabla(pub Vec<u8>);

impl Tabla {
    pub fn de(largo: usize) -> Tabla {
        Tabla(alloc::vec![0; largo])
    }

    fn poner(&mut self, en: usize, bytes: &[u8]) {
        // Los desplazamientos son constantes de las tablas: uno fuera no escribe.
        if let Some(d) = self.0.get_mut(en..en.saturating_add(bytes.len())) {
            d.copy_from_slice(bytes);
        }
    }

    pub fn p8(&mut self, en: usize, v: u8) {
        self.poner(en, &[v]);
    }

    pub fn p16(&mut self, en: usize, v: u16) {
        self.poner(en, &v.to_be_bytes());
    }

    pub fn p32(&mut self, en: usize, v: u32) {
        self.poner(en, &v.to_be_bytes());
    }
}
