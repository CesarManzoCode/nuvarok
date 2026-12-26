//! El maestro SoundWire del procesador de audio de AMD (ACP 6.3 y 7.x). Los
//! registros son los del maestro: la base del ACP más `PASO_MAESTRO` por número
//! de instancia.
//!
//! La tarjeta (el ACP) enciende los terminales (`PAD_*`, en el ACP), deja pasar
//! su interrupción (`INTR_CNTL`) y mueve las muestras con su DMA.

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;

use controlador::fallo::Causa;
use controlador::{Fallo, espera};

use crate::{EstadoEsclavo, MAX_PERIFERICOS, Maestro, Registros32, SucesosMaestro, Transporte, forma_codificada};

/// Separación entre los dos maestros en el espacio del ACP.
pub const PASO_MAESTRO: u32 = 0xc00;
/// Registros del ACP (no del maestro) que la tarjeta pone.
pub const ACP_PAD_PULLDOWN_CTRL: u32 = 0x1448;
pub const ACP_SW_PAD_KEEPER_EN: u32 = 0x1454;
pub const ACP_EXTERNAL_INTR_CNTL0: u32 = 0x1a04;
pub const ACP_EXTERNAL_INTR_STAT0: u32 = 0x1a0c;
/// Bit de la interrupción de cada maestro en `ACP_EXTERNAL_INTR_CNTL(n)`.
pub const MASCARA_INTR: [u32; 2] = [0x20_0000, 4];

const EN: u32 = 0x3000;
const EN_STATUS: u32 = 0x3004;
const FRAMESIZE: u32 = 0x3008;
const SSP_COUNTER: u32 = 0x300c;
const CLK_RESUME_CTRL: u32 = 0x3180;
const BUS_RESET_CTRL: u32 = 0x3188;
const IMM_CMD_UPPER: u32 = 0x3230;
const IMM_CMD_LOWER: u32 = 0x3234;
const IMM_RESP_UPPER: u32 = 0x3238;
const IMM_RESP_LOWER: u32 = 0x323c;
const IMM_CMD_STS: u32 = 0x3240;
const ESTADO_0A7: u32 = 0x325c;
const ESTADO_8A11: u32 = 0x3260;
const MASCARA_0A7: u32 = 0x3264;
const MASCARA_8A11: u32 = 0x3268;
const CLK_FREQUENCY_CTRL: u32 = 0x326c;
const ERROR_INTR_MASK: u32 = 0x3270;

const BUS_RESET_PEDIR: u32 = 1;
const BUS_RESET_HECHO: u32 = 2;
const IMM_RES_VALIDO: u32 = 1;
const IMM_OCUPADO: u32 = 2;
const RESP_ACK: u64 = 1 << 0;
const RESP_NACK: u64 = 1 << 1;
const IRQ_0A7: u32 = 0x7777_7777;
const IRQ_8A11: u32 = 0x000c_7777;
const IRQ_ERRORES: u32 = 0xff;
const SSP_VALOR: u32 = 3;
const RELOJ_PARADO: u32 = 1;
const RELOJ_REANUDAR: u32 = 2;
/// Reloj base del maestro, velocidad de datos y trama (48 kHz).
const MCLK: u32 = 24_000_000;
const DR: u32 = 24_000_000;
const FILAS_TRAMA: u32 = 50;
const COLUMNAS_TRAMA: u32 = 10;
const PLAZO_US: u64 = 10_000;

/// Los registros de un puerto: formato, intervalo, HCtrl, desplazamiento y
/// canales.
type Puerto = [u32; 5];

const AUDIO0_TX: Puerto = [0x3018, 0x301c, 0x3020, 0x3030, 0x3040];
const AUDIO1_TX: Puerto = [0x3058, 0x305c, 0x3060, 0x3064, 0x3068];
const AUDIO2_TX: Puerto = [0x3074, 0x3078, 0x307c, 0x3080, 0x3084];
const AUDIO0_RX: Puerto = [0x3090, 0x3094, 0x3098, 0x3108, 0x3118];
const AUDIO1_RX: Puerto = [0x3130, 0x3134, 0x3138, 0x313c, 0x3140];
const AUDIO2_RX: Puerto = [0x314c, 0x3150, 0x3154, 0x3158, 0x315c];

/// Los puertos de cada maestro, en el orden de sus números: primero las salidas.
fn puertos(revision: u8, instancia: u8) -> &'static [Puerto] {
    const COMPLETO: [Puerto; 6] = [AUDIO0_TX, AUDIO1_TX, AUDIO2_TX, AUDIO0_RX, AUDIO1_RX, AUDIO2_RX];
    const SEGUNDO_63: [Puerto; 2] = [AUDIO1_TX, AUDIO1_RX];
    if revision == 0x63 && instancia == 1 { &SEGUNDO_63 } else { &COMPLETO }
}

/// `true` si ese número de puerto del maestro es de entrada.
pub fn puerto_de_entrada(revision: u8, instancia: u8, puerto: u8) -> bool {
    usize::from(puerto) >= puertos(revision, instancia).len() / 2
}

pub struct Amd {
    regs: Arc<dyn Registros32>,
    revision: u8,
    instancia: u8,
    banco: u8,
    pub comandos: u64,
}

impl Amd {
    /// `revision` es la del PCI del ACP (0x63, 0x70, 0x71 o 0x72).
    pub fn nuevo(regs: Arc<dyn Registros32>, revision: u8, instancia: u8) -> Result<Amd, Fallo> {
        if !matches!(revision, 0x63 | 0x70 | 0x71 | 0x72) || instancia > 1 {
            return Err(Fallo::no_soportado(&format!("SoundWire del ACP de revisión {:#04x}, instancia {}", revision, instancia)));
        }
        Ok(Amd { regs, revision, instancia, banco: 0, comandos: 0 })
    }

    fn l(&self, r: u32) -> u32 {
        self.regs.leer32(r)
    }

    fn e(&self, r: u32, v: u32) {
        self.regs.escribir32(r, v)
    }

    fn esperar(&self, r: u32, mascara: u32, valor: u32, que: &str) -> Result<(), Fallo> {
        espera::bits(que, PLAZO_US, mascara, valor, || self.l(r)).map(|_| ())
    }

    /// Manda una palabra inmediata y devuelve la respuesta de 64 bits.
    fn mandar(&mut self, arriba: u32, abajo: u32) -> Result<u64, Fallo> {
        self.esperar(IMM_CMD_STS, IMM_OCUPADO, 0, "orden anterior del maestro SoundWire")?;
        if self.l(IMM_CMD_STS) & IMM_RES_VALIDO != 0 {
            self.e(IMM_CMD_STS, IMM_RES_VALIDO);
        }
        self.e(IMM_CMD_UPPER, arriba);
        self.e(IMM_CMD_LOWER, abajo);
        self.comandos = self.comandos.wrapping_add(1);
        self.esperar(IMM_CMD_STS, IMM_RES_VALIDO, IMM_RES_VALIDO, "respuesta del maestro SoundWire")?;
        let alta = self.l(IMM_RESP_UPPER);
        let baja = self.l(IMM_RESP_LOWER);
        self.e(IMM_CMD_STS, IMM_RES_VALIDO);
        self.esperar(IMM_CMD_STS, IMM_RES_VALIDO, 0, "borrado de la respuesta SoundWire")?;
        Ok((u64::from(alta) << 32) | u64::from(baja))
    }

    fn mensaje(&mut self, escribir: bool, dispositivo: u8, registro: u16, dato: u8) -> Result<u8, Fallo> {
        let orden: u32 = if escribir { 3 } else { 2 };
        let arriba = (u32::from(dispositivo) << 8) | (orden << 12) | u32::from(registro >> 8);
        let abajo = (u32::from(registro & 0xff) << 24) | (u32::from(dato) << 7);
        let r = self.mandar(arriba, abajo)?;
        if r & RESP_NACK != 0 {
            return Err(Fallo::nuevo(Causa::Rechazado, format!("NACK del periférico {}", dispositivo)));
        }
        if r & RESP_ACK == 0 && dispositivo != crate::registros::DIFUSION {
            return Err(Fallo::protocolo(format!("el periférico {} no contestó (respuesta {:#018x})", dispositivo, r)));
        }
        Ok((r >> 7) as u8)
    }

    fn puerto(&self, numero: u8) -> Result<Puerto, Fallo> {
        puertos(self.revision, self.instancia)
            .get(usize::from(numero))
            .copied()
            .ok_or_else(|| Fallo::protocolo(format!("el maestro SoundWire de AMD no tiene el puerto {}", numero)))
    }
}

impl Maestro for Amd {
    fn describir(&self) -> String {
        format!(
            "maestro SoundWire de AMD (ACP {:#04x}, instancia {}): trama {}x{}, {} órdenes",
            self.revision, self.instancia, FILAS_TRAMA, COLUMNAS_TRAMA, self.comandos
        )
    }

    fn frecuencia_dr(&self) -> u32 {
        DR
    }

    fn forma(&self) -> (u32, u32) {
        (FILAS_TRAMA, COLUMNAS_TRAMA)
    }

    fn iniciar(&mut self) -> Result<(), Fallo> {
        self.e(CLK_FREQUENCY_CTRL, MCLK / DR);
        self.e(EN, 1);
        self.esperar(EN_STATUS, 1, 1, "encendido del maestro SoundWire")?;
        self.e(BUS_RESET_CTRL, BUS_RESET_PEDIR);
        self.esperar(BUS_RESET_CTRL, BUS_RESET_HECHO, BUS_RESET_HECHO, "reinicio del bus SoundWire")?;
        self.e(BUS_RESET_CTRL, 0);
        self.esperar(BUS_RESET_CTRL, u32::MAX, 0, "fin del reinicio del bus SoundWire")?;
        self.e(EN, 0);
        self.esperar(EN_STATUS, 1, 0, "apagado del maestro SoundWire")?;
        self.habilitar_interrupciones(true);
        self.e(EN, 1);
        self.esperar(EN_STATUS, 1, 1, "encendido del maestro SoundWire")?;
        let forma = forma_codificada(FILAS_TRAMA, COLUMNAS_TRAMA)
            .ok_or_else(|| Fallo::protocolo("forma de trama SoundWire imposible"))?;
        self.e(FRAMESIZE, u32::from(forma));
        self.banco = 0;
        Ok(())
    }

    fn pings(&mut self) -> [EstadoEsclavo; MAX_PERIFERICOS + 1] {
        // Una palabra en cero es un ping: su respuesta trae el estado.
        let r = self.mandar(0, 0).unwrap_or(0);
        let estados = ((r >> 7) & 0xff) | (((r >> 24) & 0xffff) << 8);
        core::array::from_fn(|i| EstadoEsclavo::de_bits((estados >> (2 * i)) as u32))
    }

    fn leer(&mut self, dispositivo: u8, registro: u16, destino: &mut [u8]) -> Result<(), Fallo> {
        for (i, d) in destino.iter_mut().enumerate() {
            *d = self.mensaje(false, dispositivo, registro.wrapping_add(i as u16), 0)?;
        }
        Ok(())
    }

    fn escribir(&mut self, dispositivo: u8, registro: u16, datos: &[u8]) -> Result<(), Fallo> {
        for (i, &d) in datos.iter().enumerate() {
            let r = registro.wrapping_add(i as u16);
            self.mensaje(true, dispositivo, r, d)?;
            // Un `SCP_FrameCtrl` por difusión cambia de banco.
            if dispositivo == crate::registros::DIFUSION && (r == 0x60 || r == 0x70) {
                self.banco = u8::from(r == 0x70);
            }
        }
        Ok(())
    }

    fn banco_activo(&mut self) -> u8 {
        self.banco
    }

    fn preparar_puerto(&mut self, puerto: u8, entrada: bool, _canales: u32) -> Result<(), Fallo> {
        self.puerto(puerto)?;
        if puerto_de_entrada(self.revision, self.instancia, puerto) != entrada {
            return Err(Fallo::protocolo(format!("el puerto {} del maestro SoundWire es del otro sentido", puerto)));
        }
        Ok(())
    }

    fn programar_puerto(&mut self, puerto: u8, bits: u8, t: &Transporte, _banco: u8) -> Result<(), Fallo> {
        // El maestro de AMD tiene un solo juego de registros por puerto.
        let [formato, intervalo, hctrl, desplazamiento, canales] = self.puerto(puerto)?;
        self.e(SSP_COUNTER, SSP_VALOR);
        let mut f = self.l(formato);
        // Flujo isócrono, datos normales, PCM, largo de palabra y bloques.
        f &= !(0x3fff);
        f |= (u32::from(t.modo_bloque) & 1) << 4;
        f |= (u32::from(t.grupo_bloque) & 3) << 5;
        f |= (u32::from(bits.saturating_sub(1)) & 0x3f) << 7;
        self.e(formato, f);
        self.e(intervalo, t.intervalo.saturating_sub(1));
        self.e(hctrl, u32::from(t.hfin & 0xf) | (u32::from(t.hinicio & 0xf) << 4));
        self.e(desplazamiento, u32::from(t.desplazamiento1) | (u32::from(t.desplazamiento2) << 8));
        let c = self.l(canales);
        self.e(canales, c & !0x7);
        Ok(())
    }

    fn habilitar_puerto(&mut self, puerto: u8, mascara: u8, _banco: u8) {
        if let Ok([_, _, _, _, canales]) = self.puerto(puerto) {
            if mascara == 0 {
                self.e(canales, 0);
            } else {
                let c = self.l(canales);
                self.e(canales, (c & !(0xff << 3)) | (u32::from(mascara) << 3));
            }
        }
    }

    fn atender(&mut self) -> SucesosMaestro {
        let mut s = SucesosMaestro::default();
        let a = self.l(ESTADO_8A11);
        let b = self.l(ESTADO_0A7);
        if a == u32::MAX || (a == 0 && b == 0) {
            return s;
        }
        s.estados = true;
        self.e(ESTADO_8A11, 0);
        self.e(ESTADO_0A7, 0);
        s
    }

    fn habilitar_interrupciones(&mut self, si: bool) {
        self.e(MASCARA_0A7, if si { IRQ_0A7 } else { 0 });
        self.e(MASCARA_8A11, if si { IRQ_8A11 } else { 0 });
        self.e(ERROR_INTR_MASK, if si { IRQ_ERRORES } else { 0 });
    }

    fn parar_reloj(&mut self) -> Result<(), Fallo> {
        self.esperar(CLK_RESUME_CTRL, RELOJ_PARADO, RELOJ_PARADO, "parada del reloj SoundWire")
    }

    fn reanudar_reloj(&mut self) -> Result<bool, Fallo> {
        let v = self.l(CLK_RESUME_CTRL);
        if v != 0 {
            self.e(CLK_RESUME_CTRL, v | RELOJ_REANUDAR);
            self.esperar(CLK_RESUME_CTRL, RELOJ_REANUDAR, RELOJ_REANUDAR, "vuelta del reloj SoundWire")?;
            self.e(CLK_RESUME_CTRL, 0);
        }
        if self.l(EN_STATUS) & 1 == 0 {
            self.iniciar()?;
            return Ok(true);
        }
        Ok(false)
    }
}

/// Lo que de los maestros está en este módulo y hay que saber para la
/// reanudación de la tarjeta: cuántos puertos tiene cada uno.
pub fn cuantos_puertos(revision: u8, instancia: u8) -> usize {
    puertos(revision, instancia).len()
}
