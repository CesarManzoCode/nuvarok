//! SDIO: BMI y HTC van por el buzón 0 del chip. La cabecera HTC de lo que espera
//! para leer se anuncia en el registro de anticipo.

use alloc::boxed::Box;
use alloc::format;
use alloc::vec;
use alloc::vec::Vec;

use controlador::buses::sdio::AparatoSdio;
use controlador::{Avisos, Fallo, espera};
use qualcomm_wifi::bmi::CanalBmi;
use qualcomm_wifi::le::o16;

use crate::chip::{AVISO_SDIO, Transporte};

const BLOQUE: usize = 128;
const BUZON: u32 = 0x800;
const ANCHO_BUZON: u32 = 0x800;

const ESTADO_INT: u32 = 0x400;
const ESTADO_INT_CPU: u32 = 0x401;
const ESTADO_INT_ERROR: u32 = 0x402;
const ANTICIPO_VALIDO: u32 = 0x405;
const VENTANA_DATO: u32 = 0x474;
const VENTANA_ESCRIBIR: u32 = 0x478;
const HABILITAR_INT: u32 = 0x418;
const CUENTA_DECREMENTA: u32 = 0x440;
/// Créditos del BMI: contador 4 + punto 0.
const CREDITOS_BMI: u32 = CUENTA_DECREMENTA + 4 * 4;

const INT_ERROR: u8 = 0x80;
const INT_CPU: u8 = 0x40;
const INT_CONTADOR: u8 = 0x10;
const INT_BUZON0: u8 = 0x01;

/// Modo de interrupción asíncrona en 4 bits, en el registro de la función 0.
const CCCR_MODO_INT: u32 = 0xf0;

pub struct Sdio {
    sdio: Box<dyn AparatoSdio>,
}

impl Sdio {
    pub fn nuevo(sdio: Box<dyn AparatoSdio>, avisos: &Avisos) -> Result<Sdio, Fallo> {
        sdio.escribir8_comun(CCCR_MODO_INT, 0x01)?;
        sdio.habilitar(100)?;
        sdio.fijar_bloque(BLOQUE as u16)?;
        sdio.mantener_encendida(true).ok();
        sdio.vincular_interrupcion(avisos, AVISO_SDIO)?;
        Ok(Sdio { sdio })
    }

    /// Las escrituras al buzón terminan en su último byte.
    fn escribir_buzon(&self, datos: &[u8]) -> Result<(), Fallo> {
        let largo = u32::try_from(datos.len()).unwrap_or(u32::MAX);
        if largo > ANCHO_BUZON {
            return Err(Fallo::protocolo(format!("mensaje de {} bytes para el buzón de {}", largo, ANCHO_BUZON)));
        }
        self.sdio.escribir(BUZON + ANCHO_BUZON - largo, datos, false)
    }

    fn leer_anticipo(&self) -> Result<Option<[u8; 4]>, Fallo> {
        let mut r = [0u8; 16];
        self.sdio.leer(ESTADO_INT, &mut r, false)?;
        if r[0] & INT_CONTADOR != 0 {
            // El firmware pide atención (se cayó): leer limpia la causa.
            let mut c = [0u8; 4];
            self.sdio.leer(CUENTA_DECREMENTA, &mut c, false)?;
            return Err(Fallo::protocolo("el firmware del AR600x avisó que se cayó"));
        }
        if r[0] & INT_CPU != 0 {
            self.sdio.escribir(ESTADO_INT_CPU, &[r[1], 0, 0, 0], true)?;
        }
        if r[0] & INT_ERROR != 0 {
            self.sdio.escribir(ESTADO_INT_ERROR, &[r[2], 0, 0, 0], true)?;
            return Err(Fallo::protocolo(format!("error del buzón SDIO: {:#04x}", r[2])));
        }
        if r[0] & INT_BUZON0 == 0 || r[5] & INT_BUZON0 == 0 {
            return Ok(None);
        }
        Ok(Some([r[8], r[9], r[10], r[11]]))
    }

    fn leer_pendientes(&self) -> Result<Vec<Vec<u8>>, Fallo> {
        let mut mensajes = Vec::new();
        while mensajes.len() < 32 {
            let Some(anticipo) = self.leer_anticipo()? else { break };
            // Los dos primeros bytes son el extremo y las banderas; luego el largo.
            let largo = usize::from(o16(&anticipo, 2)).saturating_add(6);
            if largo > 4096 {
                return Err(Fallo::protocolo(format!("el AR600x anuncia un mensaje de {} bytes", largo)));
            }
            let mut m = vec![0u8; largo.next_multiple_of(BLOQUE)];
            self.sdio.leer(BUZON, &mut m, false)?;
            m.truncate(largo);
            mensajes.push(m);
        }
        Ok(mensajes)
    }
}

impl CanalBmi for Sdio {
    fn es_flujo(&self) -> bool {
        true
    }

    fn intercambiar(&mut self, pedido: &[u8], respuesta: &mut [u8]) -> Result<usize, Fallo> {
        if !pedido.is_empty() {
            let mut creditos = 0u8;
            let mut error = None;
            espera::exigir("el crédito del BMI por SDIO", 1_000_000, || {
                let mut c = [0u8; 4];
                match self.sdio.leer(CREDITOS_BMI, &mut c, false) {
                    Ok(()) => creditos = c[0],
                    Err(e) => error = Some(e),
                }
                creditos != 0 || error.is_some()
            })?;
            if let Some(e) = error {
                return Err(e);
            }
            self.escribir_buzon(pedido)?;
        }
        if respuesta.is_empty() {
            return Ok(0);
        }
        espera::exigir("la respuesta del BMI por SDIO", 1_000_000, || {
            let mut v = [0u8; 4];
            self.sdio.leer(ANTICIPO_VALIDO, &mut v, false).is_ok() && v[0] & 1 != 0
        })?;
        self.sdio.leer(BUZON, respuesta, false)?;
        Ok(respuesta.len())
    }
}

impl Transporte for Sdio {
    fn bus(&self) -> &'static str {
        "SDIO"
    }

    fn preparar_htc(&mut self) -> Result<(), Fallo> {
        // Errores, CPU, contador de depuración y datos del buzón 0.
        let habilitar = [INT_ERROR | INT_CPU | INT_CONTADOR | INT_BUZON0, 0, 0x03, 0x01];
        self.sdio.escribir(HABILITAR_INT, &habilitar, false)
    }

    fn enviar(&mut self, _servicio: u16, mensaje: &[u8]) -> Result<(), Fallo> {
        let mut m = mensaje.to_vec();
        m.resize(m.len().next_multiple_of(BLOQUE), 0);
        self.escribir_buzon(&m)
    }

    fn recibir(&mut self, _numero: u32, _id: u64) -> Result<Vec<Vec<u8>>, Fallo> {
        let m = self.leer_pendientes();
        self.sdio.confirmar_interrupcion()?;
        m
    }

    fn esperar(&mut self, plazo_ms: u32) -> Result<Vec<Vec<u8>>, Fallo> {
        let mut resultado = Ok(Vec::new());
        espera::hasta(u64::from(plazo_ms) * 1000, || {
            resultado = self.leer_pendientes();
            !matches!(&resultado, Ok(v) if v.is_empty())
        });
        match resultado {
            Ok(v) if v.is_empty() => Err(Fallo::plazo("un mensaje del AR600x por SDIO")),
            r => r,
        }
    }

    fn escribir_diag(&mut self, direccion: u32, valor: u32) -> Result<(), Fallo> {
        self.sdio.escribir(VENTANA_DATO, &valor.to_le_bytes(), false)?;
        // Los bytes altos de la dirección primero; el bajo es el que dispara.
        for (i, &b) in direccion.to_le_bytes().iter().enumerate().skip(1) {
            self.sdio.escribir(VENTANA_ESCRIBIR + i as u32, &[b; 4], true)?;
        }
        self.sdio.escribir(VENTANA_ESCRIBIR, &direccion.to_le_bytes(), false)
    }

    fn detener(&mut self) {
        let _ = self.sdio.escribir(HABILITAR_INT, &[0; 4], false);
        let _ = self.sdio.deshabilitar();
    }

    fn ausente(&self) -> bool {
        self.sdio.ausente()
    }
}
