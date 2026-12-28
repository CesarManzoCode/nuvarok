//! QCA9377 por SDIO: BMI y HTC por el buzón 0. Cada mensaje que espera para
//! leerse anuncia su cabecera HTC en el registro de anticipo.

use alloc::boxed::Box;
use alloc::format;
use alloc::vec;
use alloc::vec::Vec;

use controlador::buses::sdio::AparatoSdio;
use controlador::{Avisos, Fallo, espera};
use qualcomm_wifi::bmi::{self, CanalBmi};
use qualcomm_wifi::le::o16;

use crate::bus::{Cola, Mensajes};
use crate::pci::HI;

const BLOQUE: usize = 256;
const BUZON: u32 = 0x1000;
/// Zonas altas del buzón 0 por donde se envía: cada mensaje termina en su último
/// byte.
const ALTA0: u32 = 0x5000;
const ANCHO_ALTA0: u32 = 56 * 1024;
const ALTA1: u32 = ALTA0 + ANCHO_ALTA0 + 2 * 1024;
const ANCHO_ALTA1: u32 = 36 * 1024;
const LARGO_MAX: usize = 4096;

const ESTADO_INT: u32 = 0x800;
const ESTADO_INT_CPU: u32 = 0x801;
const ESTADO_INT_ERROR: u32 = 0x802;
const HABILITAR_INT: u32 = 0x828;
const CUENTA_DECREMENTA: u32 = 0x840;
/// Créditos del BMI: el contador 4.
const CREDITOS_BMI: u32 = CUENTA_DECREMENTA + 4 * 4;
const VENTANA_DATO: u32 = 0x874;
const VENTANA_ESCRIBIR: u32 = 0x878;
const VENTANA_LEER: u32 = 0x87c;
const CONTROL_DEL_CHIP: u32 = 0x868;
const SIN_DORMIR: u32 = 0x1_0000;
/// En la función 0: si el reloj del chip está en marcha.
const ESTADO_RTC: u32 = 0x1138;

const INT_ERROR: u8 = 0x80;
const INT_CPU: u8 = 0x40;
const INT_CONTADOR: u8 = 0x10;
const INT_BUZON0: u8 = 0x01;

// Registros comunes de la tarjeta (función 0).
const CCCR_POTENCIA: u32 = 0x15;
const CCCR_INT_SDIO3: u32 = 0x16;
const CCCR_DEMORA_INT: u32 = 0xf0;
const CCCR_POTENCIA_HABILITAR: u32 = 0xf2;

// Campos de la «host interest area».
const HI_BLOQUE_BUZON: u32 = 0x6c;
const HI_CESION: u32 = 0x74;
const HI_BANDERAS_ACS: u32 = 0xc0;
const HI_OPCIONES2: u32 = 0xcc;
const ACS_CAMBIAR_BUZONES: u32 = 1 << 0;
const ACS_MENOS_CONFIRMACIONES: u32 = 1 << 1;
const ACS_OTRO_CREDITO: u32 = 1 << 2;
const ACS_BUZONES_CAMBIADOS: u32 = 1 << 16;
const ACS_CONFIRMACIONES_REDUCIDAS: u32 = 1 << 17;
const OPCION_VOLCADO_AMPLIADO: u32 = 0x400;

pub struct Sdio {
    sdio: Box<dyn AparatoSdio>,
    avisos: Avisos,
    aviso: u32,
    vinculada: bool,
    usado: bool,
    buzones_cambiados: bool,
    confirmaciones_reducidas: bool,
    caido: bool,
}

impl Sdio {
    pub fn nuevo(sdio: Box<dyn AparatoSdio>, avisos: Avisos, aviso: u32) -> Sdio {
        Sdio { sdio, avisos, aviso, vinculada: false, usado: false, buzones_cambiados: false, confirmaciones_reducidas: false, caido: false }
    }

    fn comun(&self, direccion: u32, quitar: u8, poner: u8) -> Result<(), Fallo> {
        let v = self.sdio.leer8_comun(direccion)?;
        self.sdio.escribir8_comun(direccion, v & !quitar | poner)
    }

    fn leer32(&self, direccion: u32) -> Result<u32, Fallo> {
        let mut r = [0u8; 4];
        self.sdio.leer(direccion, &mut r, false)?;
        Ok(u32::from_le_bytes(r))
    }

    fn escribir32(&self, direccion: u32, v: u32) -> Result<(), Fallo> {
        self.sdio.escribir(direccion, &v.to_le_bytes(), false)
    }

    /// Espera a que un registro cumpla, devolviendo el fallo del bus si lo hay.
    fn esperar_registro(&self, que: &str, direccion: u32, mascara: u32) -> Result<(), Fallo> {
        let mut fallo = None;
        espera::exigir(que, 1_000_000, || match self.leer32(direccion) {
            Ok(v) => v & mascara != 0,
            Err(e) => {
                fallo = Some(e);
                true
            }
        })?;
        fallo.map_or(Ok(()), Err)
    }

    /// Lee y limpia las causas; devuelve el anticipo si hay un mensaje.
    fn anticipo(&mut self) -> Result<Option<[u8; 4]>, Fallo> {
        let mut r = [0u8; 12];
        self.sdio.leer(ESTADO_INT, &mut r, false)?;
        if r[0] & INT_CONTADOR != 0 && r[3] & 1 != 0 {
            // El contador 0 es la aserción del firmware; leerlo la limpia.
            self.leer32(CUENTA_DECREMENTA)?;
            self.caido = true;
        }
        if r[0] & INT_CPU != 0 && r[1] != 0 {
            self.sdio.escribir(ESTADO_INT_CPU, &[r[1], 0, 0, 0], true)?;
            self.caido |= r[1] & 1 != 0;
        }
        if r[0] & INT_ERROR != 0 && r[2] & 0x0f != 0 {
            self.sdio.escribir(ESTADO_INT_ERROR, &[r[2] & 0x0f, 0, 0, 0], true)?;
            if r[2] & 0x03 != 0 {
                return Err(Fallo::protocolo(format!("desborde del buzón SDIO: {:#04x}", r[2])));
            }
        }
        if r[5] & INT_BUZON0 == 0 {
            return Ok(None);
        }
        Ok(Some([r[8], r[9], r[10], r[11]]))
    }
}

impl CanalBmi for Sdio {
    fn es_flujo(&self) -> bool {
        true
    }

    fn intercambiar(&mut self, pedido: &[u8], respuesta: &mut [u8]) -> Result<usize, Fallo> {
        if !pedido.is_empty() {
            self.esperar_registro("el crédito del BMI por SDIO", CREDITOS_BMI, 0xff)?;
            self.sdio.escribir(BUZON, pedido, false)?;
        }
        if respuesta.is_empty() {
            return Ok(0);
        }
        self.esperar_registro("la respuesta del BMI por SDIO", ESTADO_INT, 1)?;
        self.sdio.leer(BUZON, respuesta, false)?;
        Ok(respuesta.len())
    }
}

impl Mensajes for Sdio {
    fn nombre(&self) -> &'static str {
        "SDIO"
    }

    fn preparar(&mut self) -> Result<(), Fallo> {
        // Para volver a la ROM hay que cortarle la corriente.
        if self.usado {
            self.sdio.reiniciar().map_err(|e| e.en("al reiniciar la tarjeta SDIO"))?;
        }
        self.usado = true;
        self.caido = false;
        // Potencia de salida tipo D y las tres habilitadas; interrupción
        // asíncrona en 4 bits con su demora.
        self.comun(CCCR_POTENCIA, 3 << 4, 3 << 4)?;
        self.comun(CCCR_POTENCIA_HABILITAR, 0, 0x02 | 0x04 | 0x08)?;
        self.comun(CCCR_INT_SDIO3, 0, 0x02)?;
        self.comun(CCCR_DEMORA_INT, 0xc0, 2 << 6)?;
        self.sdio.habilitar(100)?;
        self.sdio.fijar_bloque(BLOQUE as u16)?;
        self.sdio.mantener_encendida(true).ok();
        espera::pausa_ms(20);
        self.sdio.escribir(HABILITAR_INT, &[0; 4], false)
    }

    fn configurar(&mut self) -> Result<(), Fallo> {
        bmi::escribir32(self, HI + HI_BLOQUE_BUZON, BLOQUE as u32)?;
        bmi::escribir32(self, HI + HI_CESION, 99)?;
        let v = bmi::leer32(self, HI + HI_BANDERAS_ACS)?;
        // El tamaño de crédito alternativo no sirve en el QCA9377.
        let v = (v | ACS_MENOS_CONFIRMACIONES | ACS_CAMBIAR_BUZONES) & !ACS_OTRO_CREDITO;
        bmi::escribir32(self, HI + HI_BANDERAS_ACS, v)?;
        let v = bmi::leer32(self, HI + HI_OPCIONES2)?;
        bmi::escribir32(self, HI + HI_OPCIONES2, v | OPCION_VOLCADO_AMPLIADO)
    }

    fn arrancado(&mut self) -> Result<(), Fallo> {
        // Que el chip atienda `BMI_DONE` antes de tocar las interrupciones.
        espera::pausa_ms(20);
        if !self.vinculada {
            self.sdio.vincular_interrupcion(&self.avisos, self.aviso)?;
            self.vinculada = true;
        }
        let habilitar = [INT_ERROR | INT_CPU | INT_CONTADOR | INT_BUZON0, 0x01, 0x03, 0x01];
        self.sdio.escribir(HABILITAR_INT, &habilitar, false)?;
        // Despierto mientras corra: sin ahorro del buzón.
        let v = self.leer32(CONTROL_DEL_CHIP)?;
        self.escribir32(CONTROL_DEL_CHIP, v | SIN_DORMIR)?;
        let mut fallo = None;
        espera::exigir("que el reloj del chip esté en marcha", 100_000, || match self.sdio.leer8_comun(ESTADO_RTC) {
            Ok(v) => v & 3 == 1,
            Err(e) => {
                fallo = Some(e);
                true
            }
        })?;
        fallo.map_or(Ok(()), Err)
    }

    fn tras_listo(&mut self) -> Result<(), Fallo> {
        let v = self.leer_diag(HI + HI_BANDERAS_ACS)?;
        self.buzones_cambiados = v & ACS_BUZONES_CAMBIADOS != 0;
        self.confirmaciones_reducidas = v & ACS_CONFIRMACIONES_REDUCIDAS != 0;
        Ok(())
    }

    fn confirma_al_escribir(&self) -> bool {
        self.confirmaciones_reducidas
    }

    fn enviar(&mut self, cola: Cola, mensaje: &[u8]) -> Result<(), Fallo> {
        // El HTT va en una zona y el WMI en la otra; el firmware dice cuál.
        let (base, ancho) = match cola {
            Cola::Control => (ALTA0, ANCHO_ALTA0),
            Cola::Htt if self.buzones_cambiados => (ALTA0, ANCHO_ALTA0),
            Cola::Wmi if !self.buzones_cambiados => (ALTA0, ANCHO_ALTA0),
            Cola::Htt | Cola::Wmi => (ALTA1, ANCHO_ALTA1),
        };
        if mensaje.len() > LARGO_MAX {
            return Err(Fallo::protocolo(format!("mensaje de {} bytes para el buzón SDIO", mensaje.len())));
        }
        let mut m = mensaje.to_vec();
        m.resize(m.len().next_multiple_of(BLOQUE), 0);
        self.sdio.escribir(base + ancho - m.len() as u32, &m, false)
    }

    fn lugar(&mut self) -> usize {
        // Las escrituras terminan antes de volver.
        usize::MAX
    }

    fn recibir(&mut self) -> Result<Vec<Vec<u8>>, Fallo> {
        let mut mensajes = Vec::new();
        while mensajes.len() < 64 {
            let Some(anticipo) = self.anticipo()? else { break };
            let largo = usize::from(o16(&anticipo, 2)) + 8;
            if largo > LARGO_MAX {
                self.caido = true;
                return Err(Fallo::protocolo(format!("el chip anuncia un mensaje SDIO de {} bytes", largo)));
            }
            let mut total = largo.next_multiple_of(BLOQUE);
            // Trae un bloque más de cola.
            if anticipo[1] & 0x01 != 0 {
                total += BLOQUE;
            }
            let mut m = vec![0u8; total];
            self.sdio.leer(BUZON, &mut m, true)?;
            m.truncate(largo);
            mensajes.push(m);
        }
        Ok(mensajes)
    }

    fn confirmar_interrupcion(&mut self) -> Result<(), Fallo> {
        self.sdio.confirmar_interrupcion()
    }

    fn caido(&self) -> bool {
        self.caido
    }

    fn leer_diag(&mut self, direccion: u32) -> Result<u32, Fallo> {
        self.escribir32(VENTANA_LEER, direccion)?;
        self.leer32(VENTANA_DATO)
    }

    fn detener(&mut self) {
        let _ = self.sdio.escribir(HABILITAR_INT, &[0; 4], false);
        let _ = self.sdio.deshabilitar();
    }

    fn ausente(&self) -> bool {
        self.sdio.ausente()
    }
}
