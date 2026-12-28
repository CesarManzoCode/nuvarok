//! El maestro SoundWire de Intel: el IP de Cadence, el mismo desde Cannon Lake
//! hasta Panther Lake (desde Meteor Lake los registros de su núcleo MCP van
//! 0x4000 más arriba). Encender el enlace y repartir el audio (SHIM, ALH) lo
//! hace la tarjeta.

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;

use controlador::{Fallo, espera};

use crate::{EstadoEsclavo, MAX_PERIFERICOS, Maestro, Registros32, SucesosMaestro, Transporte, forma_codificada};

/// Desplazamiento de los registros del IP MCP desde ACE (Meteor Lake).
pub const DESPLAZAMIENTO_IP_ACE: u32 = 0x4000;

const MCP_CONFIG: u32 = 0x00;
const CONFIG_BUS_REL: u32 = 1 << 6;
const MCP_CONTROL: u32 = 0x04;
const CONTROL_CMD_RST: u32 = 1 << 7;
const CONTROL_SOFT_RST: u32 = 1 << 6;
const CONTROL_HW_RST: u32 = 1 << 4;
const CONTROL_CLK_STOP_CLR: u32 = 1 << 2;
// Del núcleo IP (se les suma su desplazamiento).
const IP_CONFIG: u32 = 0x00;
const IP_CONFIG_MMASTER: u32 = 1 << 7;
const IP_CONFIG_SNIFFER: u32 = 1 << 5;
const IP_CONFIG_CMD: u32 = 1 << 3;
const IP_CONFIG_OP: u32 = 0x7;
const IP_CONTROL: u32 = 0x04;
const IP_CONTROL_CMD_ACCEPT: u32 = 1 << 1;
const IP_CONTROL_BLOCK_WAKEUP: u32 = 1 << 0;
const IP_CMD_BASE: u32 = 0x80;
const MCP_FRAME_SHAPE_INIT: u32 = 0x14;
const MCP_CONFIG_UPDATE: u32 = 0x18;
const MCP_SSP_CTRL0: u32 = 0x20;
const MCP_SSP_CTRL1: u32 = 0x28;
const MCP_CLK_CTRL0: u32 = 0x30;
const MCP_CLK_CTRL1: u32 = 0x38;
const MCP_STAT: u32 = 0x40;
const STAT_BANCO: u32 = 1 << 20;
const STAT_RELOJ_PARADO: u32 = 1 << 16;
const MCP_INTSTAT: u32 = 0x44;
const MCP_INTMASK: u32 = 0x48;
const INT_IRQ: u32 = 1 << 31;
const INT_ESCLAVOS: u32 = 0xf << 12;
const INT_CHOQUE_CONTROL: u32 = 1 << 10;
const INT_CHOQUE_DATOS: u32 = 1 << 9;
const INT_PARIDAD: u32 = 1 << 8;
const INT_RX_WL: u32 = 1 << 2;
const MCP_SLAVE_STAT: u32 = 0x50;
const MCP_SLAVE_INTSTAT0: u32 = 0x54;
const MCP_SLAVE_INTSTAT1: u32 = 0x58;
const MCP_SLAVE_INTMASK0: u32 = 0x5c;
const MCP_SLAVE_INTMASK1: u32 = 0x60;
const MCP_FIFOLEVEL: u32 = 0x78;
const MCP_FIFOSTAT: u32 = 0x7c;
const FIFOSTAT_RX: u32 = 0x3f;
const PORTCTRL: u32 = 0x130;
const PORTCTRL_ENTRADA: u32 = 1 << 7;
const PORTCTRL_PRUEBA: u32 = 1 << 1;
const PORTCTRL_BULK: u32 = 1 << 16;
const PDI_CONFIG: u32 = 0x1100;
const PDI_SOFT_RESET: u32 = 1 << 24;
const DPN_B0: u32 = 0x100;
const DPN_B1: u32 = 0x118;
const DPN_PASO: u32 = 0x80;

const CMD_LEER: u32 = 2;
const CMD_ESCRIBIR: u32 = 3;
const RESP_ACK: u32 = 1 << 0;
const RESP_NACK: u32 = 1 << 1;
/// Órdenes que caben en la FIFO de una vez.
const LOTE: usize = 8;

/// Tramas por segundo.
const TRAMAS: u32 = 48_000;
/// La señal de sincronismo entre enlaces, en Hz.
const GSYNC_HZ: u32 = 4_000;
const PLAZO_ACTUALIZAR_US: u64 = 10_000;
const PLAZO_ORDEN_US: u64 = 500_000;

pub struct Cadence {
    regs: Arc<dyn Registros32>,
    ip: u32,
    /// Reloj de entrada del IP, ya dividido por dos como lo usa el bus.
    mclk: u32,
    dr: u32,
    filas: u32,
    columnas: u32,
    /// Varios enlaces sincronizados por la plataforma.
    multimaestro: bool,
    pub comandos: u64,
}

/// La velocidad de datos y la forma de trama para un reloj de entrada: la mayor
/// velocidad que dé el divisor con una trama de 48 kHz.
fn elegir_forma(mclk: u32) -> Option<(u32, u32, u32)> {
    for divisor in 1..=16u32 {
        let dr = mclk.checked_mul(2)? / divisor;
        if dr > 24_576_000 || mclk.checked_mul(2)? % divisor != 0 || dr % TRAMAS != 0 {
            continue;
        }
        let bits = dr / TRAMAS;
        for filas in [50, 64, 100, 125, 128] {
            let columnas = bits / filas;
            if bits % filas == 0 && (2..=16).contains(&columnas) && columnas % 2 == 0 {
                return Some((dr, filas, columnas));
            }
        }
    }
    None
}

impl Cadence {
    /// `ip` es `DESPLAZAMIENTO_IP_ACE` desde Meteor Lake y 0 antes; `mclk` es la
    /// mitad del reloj que la plataforma le da al IP (lo que las tablas ACPI
    /// llaman `intel-sdw-ip-clock`, dividido por dos).
    pub fn nuevo(regs: Arc<dyn Registros32>, ip: u32, mclk: u32, multimaestro: bool) -> Result<Cadence, Fallo> {
        let (dr, filas, columnas) = elegir_forma(mclk)
            .ok_or_else(|| Fallo::no_soportado(&format!("un reloj de SoundWire de {} Hz", mclk)))?;
        Ok(Cadence { regs, ip, mclk, dr, filas, columnas, multimaestro, comandos: 0 })
    }

    fn leer_r(&self, r: u32) -> u32 {
        self.regs.leer32(r)
    }

    fn escribir_r(&self, r: u32, v: u32) {
        self.regs.escribir32(r, v)
    }

    fn cambiar(&self, r: u32, mascara: u32, valor: u32) {
        let v = self.leer_r(r);
        self.escribir_r(r, (v & !mascara) | (valor & mascara));
    }

    fn esperar(&self, r: u32, mascara: u32, valor: u32, plazo_us: u64, que: &str) -> Result<(), Fallo> {
        espera::bits(que, plazo_us, mascara, valor, || self.leer_r(r)).map(|_| ())
    }

    /// Aplica los cambios de configuración (`MCP_ConfigUpdate`).
    fn actualizar(&self) -> Result<(), Fallo> {
        if self.leer_r(MCP_STAT) & STAT_RELOJ_PARADO != 0 {
            return Err(Fallo::protocolo("no se puede configurar el maestro SoundWire con el reloj detenido"));
        }
        self.escribir_r(MCP_CONFIG_UPDATE, 1);
        self.esperar(MCP_CONFIG_UPDATE, 1, 0, PLAZO_ACTUALIZAR_US, "MCP_ConfigUpdate")
    }

    fn lote(&mut self, palabras: &[u32], respuestas: &mut [u32]) -> Result<(), Fallo> {
        let n = palabras.len();
        self.escribir_r(MCP_FIFOLEVEL, n as u32);
        for (i, &p) in palabras.iter().enumerate() {
            self.escribir_r(self.ip + IP_CMD_BASE + 4 * i as u32, p);
        }
        self.comandos = self.comandos.wrapping_add(n as u64);
        let listo = espera::hasta(PLAZO_ORDEN_US, || self.leer_r(MCP_FIFOSTAT) & FIFOSTAT_RX >= n as u32);
        if !listo {
            return Err(Fallo::plazo(&format!(
                "órdenes de SoundWire sin respuesta (FIFOStat {:#x}, IntStat {:#010x}, Stat {:#010x})",
                self.leer_r(MCP_FIFOSTAT),
                self.leer_r(MCP_INTSTAT),
                self.leer_r(MCP_STAT)
            )));
        }
        for (i, r) in respuestas.iter_mut().enumerate().take(n) {
            *r = self.leer_r(self.ip + IP_CMD_BASE + 4 * i as u32);
        }
        self.escribir_r(MCP_INTSTAT, INT_RX_WL);
        Ok(())
    }

    fn mensaje(&mut self, orden: u32, dispositivo: u8, registro: u16, datos: &mut [u8]) -> Result<(), Fallo> {
        let mut hecho = 0;
        while hecho < datos.len() {
            let n = (datos.len() - hecho).min(LOTE);
            let mut palabras = [0u32; LOTE];
            for (i, p) in palabras.iter_mut().enumerate().take(n) {
                let dir = registro.wrapping_add((hecho + i) as u16);
                *p = (orden << 28) | (u32::from(dispositivo) << 24) | (u32::from(dir) << 8);
                if orden == CMD_ESCRIBIR {
                    *p |= u32::from(datos.get(hecho + i).copied().unwrap_or(0));
                }
            }
            let mut respuestas = [0u32; LOTE];
            self.lote(&palabras[..n], &mut respuestas)?;
            for (i, &r) in respuestas.iter().enumerate().take(n) {
                if r & RESP_NACK != 0 {
                    return Err(Fallo::nuevo(controlador::fallo::Causa::Rechazado, format!("NACK del periférico {}", dispositivo)));
                }
                // La difusión la contesta quien esté; sin nadie no hay ACK.
                if r & RESP_ACK == 0 && dispositivo != crate::registros::DIFUSION {
                    return Err(Fallo::protocolo(format!("el periférico {} no contestó (respuesta {:#010x})", dispositivo, r)));
                }
                if orden == CMD_LEER
                    && let Some(d) = datos.get_mut(hecho + i)
                {
                    *d = (r >> 8) as u8;
                }
            }
            hecho += n;
        }
        Ok(())
    }
}

impl Maestro for Cadence {
    fn describir(&self) -> String {
        format!(
            "maestro SoundWire Cadence: {} bit/s, trama {}x{}, Stat {:#010x}, {} órdenes",
            self.dr,
            self.filas,
            self.columnas,
            self.leer_r(MCP_STAT),
            self.comandos
        )
    }

    fn frecuencia_dr(&self) -> u32 {
        self.dr
    }

    fn forma(&self) -> (u32, u32) {
        (self.filas, self.columnas)
    }

    fn iniciar(&mut self) -> Result<(), Fallo> {
        self.cambiar(MCP_CONTROL, CONTROL_SOFT_RST, CONTROL_SOFT_RST);
        self.actualizar()?;
        self.esperar(MCP_CONTROL, CONTROL_SOFT_RST, 0, PLAZO_ACTUALIZAR_US, "reinicio del IP SoundWire")?;

        let divisor = (self.mclk.saturating_mul(2) / self.dr).saturating_sub(1);
        self.cambiar(MCP_CLK_CTRL0, 0xff, divisor);
        self.cambiar(MCP_CLK_CTRL1, 0xff, divisor);
        let forma = forma_codificada(self.filas, self.columnas)
            .ok_or_else(|| Fallo::protocolo("forma de trama SoundWire imposible"))?;
        self.escribir_r(MCP_FRAME_SHAPE_INIT, u32::from(forma));
        self.escribir_r(MCP_SSP_CTRL0, TRAMAS / GSYNC_HZ);
        self.escribir_r(MCP_SSP_CTRL1, TRAMAS / GSYNC_HZ);

        self.cambiar(MCP_CONTROL, CONTROL_CMD_RST, CONTROL_CMD_RST);
        self.cambiar(self.ip + IP_CONTROL, IP_CONTROL_CMD_ACCEPT, IP_CONTROL_CMD_ACCEPT);
        self.cambiar(self.ip + IP_CONTROL, IP_CONTROL_BLOCK_WAKEUP, 0);
        self.cambiar(MCP_CONFIG, CONFIG_BUS_REL, 0);
        let mut c = self.leer_r(self.ip + IP_CONFIG);
        c &= !(IP_CONFIG_OP | IP_CONFIG_CMD | IP_CONFIG_SNIFFER | IP_CONFIG_MMASTER);
        if self.multimaestro {
            c |= IP_CONFIG_MMASTER;
        }
        self.escribir_r(self.ip + IP_CONFIG, c);
        self.actualizar()?;

        self.habilitar_interrupciones(true);
        self.cambiar(MCP_CONTROL, CONTROL_HW_RST, CONTROL_HW_RST);
        self.actualizar()?;
        self.esperar(MCP_CONTROL, CONTROL_HW_RST, 0, 100_000, "secuencia de reinicio del bus SoundWire")
    }

    fn pings(&mut self) -> [EstadoEsclavo; MAX_PERIFERICOS + 1] {
        let v = self.leer_r(MCP_SLAVE_STAT);
        core::array::from_fn(|i| EstadoEsclavo::de_bits(v >> (2 * i)))
    }

    fn leer(&mut self, dispositivo: u8, registro: u16, destino: &mut [u8]) -> Result<(), Fallo> {
        self.mensaje(CMD_LEER, dispositivo, registro, destino)
    }

    fn escribir(&mut self, dispositivo: u8, registro: u16, datos: &[u8]) -> Result<(), Fallo> {
        let mut copia = alloc::vec::Vec::from(datos);
        self.mensaje(CMD_ESCRIBIR, dispositivo, registro, &mut copia)
    }

    fn banco_activo(&mut self) -> u8 {
        u8::from(self.leer_r(MCP_STAT) & STAT_BANCO != 0)
    }

    fn preparar_puerto(&mut self, puerto: u8, entrada: bool, canales: u32) -> Result<(), Fallo> {
        if puerto < 2 || puerto > 31 {
            return Err(Fallo::protocolo(format!("el PDI {} no es de audio", puerto)));
        }
        let n = u32::from(puerto);
        let val = if entrada { PORTCTRL_ENTRADA } else { 0 };
        self.cambiar(PORTCTRL + n * DPN_PASO, PORTCTRL_ENTRADA | PORTCTRL_PRUEBA | PORTCTRL_BULK, val);
        // El puerto de datos del mismo número, con sus canales.
        self.escribir_r(PDI_CONFIG + n * 16, n | PDI_SOFT_RESET | ((canales & 0xff) << 8));
        Ok(())
    }

    fn programar_puerto(&mut self, puerto: u8, bits: u8, t: &Transporte, banco: u8) -> Result<(), Fallo> {
        let base = if banco == 0 { DPN_B0 } else { DPN_B1 } + u32::from(puerto) * DPN_PASO;
        // Configuración: largo de palabra, flujo isócrono, datos normales.
        let mut c = self.leer_r(base);
        c &= !((0x1f << 8) | (0x3 << 2) | 0x3 | (0x3 << 16) | (1 << 18));
        c |= (u32::from(bits.saturating_sub(1)) & 0x1f) << 8;
        c |= (u32::from(t.grupo_bloque) & 0x3) << 16;
        c |= (u32::from(t.modo_bloque) & 0x1) << 18;
        self.escribir_r(base, c);
        self.escribir_r(base + 0x08, t.intervalo.saturating_sub(1) & 0xffff);
        self.escribir_r(base + 0x0c, u32::from(t.desplazamiento1) | (u32::from(t.desplazamiento2) << 8));
        self.escribir_r(base + 0x10, u32::from(t.hfin & 0xf) | (u32::from(t.hinicio & 0xf) << 4));
        Ok(())
    }

    fn habilitar_puerto(&mut self, puerto: u8, mascara: u8, banco: u8) {
        let base = if banco == 0 { DPN_B0 } else { DPN_B1 } + u32::from(puerto) * DPN_PASO;
        self.escribir_r(base + 0x04, u32::from(mascara));
    }

    fn atender(&mut self) -> SucesosMaestro {
        let mut s = SucesosMaestro::default();
        let estado = self.leer_r(MCP_INTSTAT);
        if estado == u32::MAX {
            return s;
        }
        let e0 = self.leer_r(MCP_SLAVE_INTSTAT0);
        let e1 = self.leer_r(MCP_SLAVE_INTSTAT1);
        if estado & INT_ESCLAVOS != 0 || e0 != 0 || e1 != 0 {
            s.estados = true;
            self.escribir_r(MCP_SLAVE_INTSTAT0, e0);
            self.escribir_r(MCP_SLAVE_INTSTAT1, e1);
        }
        for (bit, que) in [
            (INT_PARIDAD, "error de paridad"),
            (INT_CHOQUE_CONTROL, "choque en la palabra de control"),
            (INT_CHOQUE_DATOS, "choque en los datos"),
        ] {
            if estado & bit != 0 {
                s.errores.push(format!("SoundWire: {} (IntStat {:#010x})", que, estado));
            }
        }
        if estado != 0 {
            self.escribir_r(MCP_INTSTAT, estado & !INT_RX_WL);
        }
        s
    }

    fn habilitar_interrupciones(&mut self, si: bool) {
        if si {
            let e0 = self.leer_r(MCP_SLAVE_INTSTAT0);
            self.escribir_r(MCP_SLAVE_INTSTAT0, e0);
            let e1 = self.leer_r(MCP_SLAVE_INTSTAT1);
            self.escribir_r(MCP_SLAVE_INTSTAT1, e1);
        }
        self.escribir_r(MCP_SLAVE_INTMASK0, if si { u32::MAX } else { 0 });
        self.escribir_r(MCP_SLAVE_INTMASK1, if si { 0xffff } else { 0 });
        let mascara = INT_ESCLAVOS | INT_CHOQUE_CONTROL | INT_CHOQUE_DATOS | INT_PARIDAD | INT_IRQ;
        self.escribir_r(MCP_INTMASK, if si { mascara } else { 0 });
    }

    fn parar_reloj(&mut self) -> Result<(), Fallo> {
        self.esperar(MCP_STAT, STAT_RELOJ_PARADO, STAT_RELOJ_PARADO, 100_000, "parada del reloj SoundWire")
    }

    fn reanudar_reloj(&mut self) -> Result<bool, Fallo> {
        // Sin la aceptación de órdenes puesta, el IP perdió la alimentación.
        if self.leer_r(self.ip + IP_CONTROL) & IP_CONTROL_CMD_ACCEPT == 0 {
            self.iniciar()?;
            return Ok(true);
        }
        if self.leer_r(MCP_STAT) & STAT_RELOJ_PARADO != 0 {
            self.cambiar(MCP_CONTROL, CONTROL_CLK_STOP_CLR, CONTROL_CLK_STOP_CLR);
            self.esperar(MCP_CONTROL, CONTROL_CLK_STOP_CLR, 0, PLAZO_ACTUALIZAR_US, "salida del reloj detenido")?;
            self.esperar(MCP_STAT, STAT_RELOJ_PARADO, 0, 100_000, "reloj SoundWire en marcha")?;
        }
        self.cambiar(self.ip + IP_CONTROL, IP_CONTROL_BLOCK_WAKEUP, 0);
        self.cambiar(self.ip + IP_CONFIG, IP_CONFIG_OP, 0);
        self.actualizar()?;
        Ok(false)
    }
}
