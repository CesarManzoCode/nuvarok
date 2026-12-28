//! El bus PCIe de ath10k: despertar y reiniciar el chip, la ventana de
//! diagnóstico, la configuración de los tubos, BMI y los motores de copia.

use alloc::format;
use alloc::vec::Vec;

use biblioteca::Aparato;
use controlador::fallo::Causa;
use controlador::pci::{Capacidades, Dma, Registros, Vectores};
use controlador::{Avisos, Con, Fallo, espera};
use qualcomm_wifi::bmi::CanalBmi;
use qualcomm_wifi::le::Armado;

use crate::ce::Motor;
use crate::hw::{Familia, Regs};

// En el bloque `pcie_local`.
const RTC_STATE: usize = 0x0;
const DESPERTAR: usize = 0x4;
const REINICIO_GLOBAL: usize = 0x8;
// En `soc_core`.
const CONTROL_CPU: usize = 0x0;
const INT_HABILITAR: usize = 0x8;
const INT_CAUSA: usize = 0xc;
const CPU_INTERRUMPIR: u32 = 0x2000;
const REG31: u32 = 0x800;
// En `rtc_soc`.
const REINICIO_SOC: usize = 0x0;
const REINICIO_CPU: u32 = 0x40;
const TEMPORIZADOR: usize = 0x50;
const TEMPORIZADOR_ACTIVO: u32 = 0x4;
// Absoluto, solo en la familia 99x0.
const REGISTRO_BAR: usize = 0x4_0030;

const FW_CAIDO: u32 = 1;
const FW_LISTO: u32 = 2;

/// La «host interest area» del firmware.
pub const HI: u32 = 0x0040_0800;
pub const HI_INTERCONEXION: u32 = 0xf8;
pub const HI_ASIGNACION_TEMPRANA: u32 = 0x100;
pub const HI_OPCIONES2: u32 = 0xcc;

/// Los tubos del equipo: (entradas de envío, bytes, entradas de recepción, bytes).
const ANFITRION: [(usize, usize, usize, usize); 8] = [
    (16, 256, 0, 0),
    (0, 0, 256, 2048),
    (0, 0, 128, 2048),
    (32, 2048, 0, 0),
    (1024, 512, 0, 0),
    (0, 0, 512, 512),
    (0, 0, 0, 0),
    (2, 2048, 2, 2048),
];

pub const TUBO_HTC_SALE: usize = 0;
pub const TUBO_HTC_ENTRA: usize = 1;
pub const TUBO_WMI_ENTRA: usize = 2;
pub const TUBO_WMI_SALE: usize = 3;
pub const TUBO_HTT_SALE: usize = 4;
pub const TUBO_HTT_ENTRA: usize = 5;
const TUBO_DIAGNOSTICO: usize = 7;

/// Los tubos del firmware: (número, sentido, entradas, bytes, banderas).
const OBJETIVO: [(u32, u32, u32, u32, u32); 10] = [
    (0, 2, 32, 256, 0),
    (1, 1, 32, 2048, 0),
    (2, 1, 64, 2048, 0),
    (3, 2, 32, 2048, 0),
    (4, 2, 256, 256, 0),
    (5, 1, 32, 512, 0),
    (6, 3, 32, 4096, 0),
    (7, 3, 0, 0, 0),
    (8, 1, 64, 2048, 8),
    (9, 3, 32, 2048, 8),
];

/// Qué tubo usa cada servicio HTC: (servicio, sentido, tubo).
const SERVICIOS: [(u32, u32, u32); 14] = [
    (0x104, 2, 3),
    (0x104, 1, 2),
    (0x102, 2, 3),
    (0x102, 1, 2),
    (0x101, 2, 3),
    (0x101, 1, 2),
    (0x103, 2, 3),
    (0x103, 1, 2),
    (0x100, 2, 3),
    (0x100, 1, 2),
    (0x001, 2, 0),
    (0x001, 1, 1),
    (0x300, 2, 4),
    (0x300, 1, 5),
];

pub struct Pci {
    pub aparato: Aparato,
    pub regs: Registros,
    pub dma: Dma,
    pub familia: Familia,
    mapa: Regs,
    rtc_encendido: u32,
    motores: Vec<Motor>,
    vectores: Option<Vectores>,
    /// Ya se le quitó el bus maestro.
    quieto: bool,
}

impl Pci {
    pub fn nuevo(aparato: Aparato, familia: Familia, rtc_encendido: u32) -> Result<Pci, Fallo> {
        let regs = Registros::bar(&aparato, 0, 0x10_0000)?;
        let dma = Dma::nuevo(&aparato, 32)?;
        // Sin ahorro del enlace (ASPM): el chip se duerme y no contesta.
        let caps = Capacidades::de(&aparato);
        if let Some(c) = caps.buscar(0x10)? {
            let enlace = caps.leer16(c + 0x10)?;
            caps.escribir16(c + 0x10, enlace & !0x3)?;
        }
        Ok(Pci { aparato, regs, dma, familia, mapa: familia.regs(), rtc_encendido, motores: Vec::new(), vectores: None, quieto: false })
    }

    pub fn avisos(&mut self, avisos: &Avisos, primero: u32) -> Result<(), Fallo> {
        self.vectores = Some(Vectores::pedir(&self.aparato, avisos, primero, 1, 1)?);
        Ok(())
    }

    fn soc_leer(&self, d: usize) -> u32 {
        self.regs.leer32(self.mapa.soc_core + d)
    }

    fn soc_escribir(&self, d: usize, v: u32) {
        self.regs.escribir32(self.mapa.soc_core + d, v);
    }

    pub fn id_chip(&self) -> u32 {
        self.regs.leer32(self.mapa.rtc_soc + self.mapa.id_chip)
    }

    pub fn ausente(&self) -> bool {
        self.regs.ausente(self.mapa.pcie_local + RTC_STATE)
    }

    pub fn indicador_fw(&self) -> u32 {
        self.regs.leer32(self.mapa.indicador_fw)
    }

    pub fn firmware_caido(&self) -> bool {
        let v = self.indicador_fw();
        v != u32::MAX && v & FW_CAIDO != 0
    }

    pub fn despertar(&self) -> Result<(), Fallo> {
        let local = self.mapa.pcie_local;
        self.regs.escribir32(local + DESPERTAR, 1);
        espera::bits("el despertar del chip", 100_000, 7, self.rtc_encendido, || self.regs.leer32(local + RTC_STATE))?;
        Ok(())
    }

    fn reinicio_frio(&self) {
        let d = self.mapa.pcie_local + REINICIO_GLOBAL;
        let v = self.regs.leer32(d);
        self.regs.escribir32(d, v | 1);
        espera::pausa_ms(20);
        self.regs.escribir32(d, v & !1);
        espera::pausa_ms(20);
    }

    /// Espera a que el firmware (o la ROM) diga que arrancó.
    fn esperar_objetivo(&self) -> Result<(), Fallo> {
        let mut v = 0;
        let listo = espera::hasta(3_000_000, || {
            v = self.indicador_fw();
            v != u32::MAX && v & (FW_LISTO | FW_CAIDO) != 0
        });
        if v == u32::MAX {
            return Err(Fallo::ausente("el chip durante su arranque"));
        }
        if v & FW_CAIDO != 0 {
            return Err(Fallo::protocolo(format!("el firmware se cayó al arrancar (indicador {:#010x})", v)));
        }
        if !listo {
            return Err(Fallo::plazo(&format!("el arranque del chip (indicador {:#010x})", v)));
        }
        Ok(())
    }

    fn bit_reinicio(&self, bit: u32, ms: u32) {
        let d = self.mapa.rtc_soc + REINICIO_SOC;
        let v = self.regs.leer32(d);
        self.regs.escribir32(d, v | bit);
        espera::pausa_ms(u64::from(ms));
        self.regs.escribir32(d, v & !bit);
    }

    fn reinicio_cpu(&self) {
        self.regs.escribir32(self.mapa.indicador_fw, 0);
        let d = self.mapa.rtc_soc + REINICIO_SOC;
        self.regs.cambiar32(d, 0, REINICIO_CPU);
    }

    fn reinicio_tibio(&mut self) -> Result<(), Fallo> {
        self.cortar_interrupciones();
        self.bit_reinicio(self.mapa.reinicio_si0, 10);
        espera::pausa_ms(10);
        self.reinicio_cpu();
        // La primera espera puede fallar: se repite tras reiniciar el motor de copia.
        let _ = self.esperar_objetivo();
        self.regs.cambiar32(self.mapa.rtc_soc + TEMPORIZADOR, TEMPORIZADOR_ACTIVO, 0);
        self.bit_reinicio(self.mapa.reinicio_ce, 10);
        self.reinicio_cpu();
        self.esperar_objetivo().map_err(|e| e.en("tras el reinicio tibio"))
    }

    /// Deja el chip recién reiniciado y esperando en su ROM.
    pub fn reiniciar(&mut self) -> Result<(), Fallo> {
        self.despertar()?;
        self.soltar_motores();
        match self.familia {
            Familia::Ar99x0 => {
                self.reinicio_frio();
                self.esperar_objetivo()
            }
            Familia::Ar6174 => {
                self.reinicio_frio();
                self.esperar_objetivo()?;
                self.reinicio_tibio()
            }
            Familia::Ar988x => {
                // En estos el reinicio frío puede colgar el bus: primero el tibio.
                for _ in 0..3 {
                    if self.reinicio_tibio().is_ok() && self.iniciar_motores().is_ok() && self.leer_diag(HI).is_ok() {
                        self.soltar_motores();
                        return Ok(());
                    }
                    self.soltar_motores();
                }
                self.reinicio_frio();
                self.esperar_objetivo()
            }
        }
    }

    pub fn soltar_motores(&mut self) {
        for m in &mut self.motores {
            m.soltar(&self.regs);
        }
        self.motores.clear();
    }

    pub fn iniciar_motores(&mut self) -> Result<(), Fallo> {
        self.soltar_motores();
        self.aparato.bus_maestro(true).con("bus maestro")?;
        self.quieto = false;
        for (n, &(origen, lo, destino, ld)) in ANFITRION.iter().enumerate() {
            let interrumpe = matches!(n, TUBO_HTC_ENTRA | TUBO_WMI_ENTRA | TUBO_HTT_ENTRA);
            let base = self.familia.motor(n);
            let m = Motor::nuevo(
                &self.regs,
                &self.dma,
                base,
                n,
                self.familia.formato_motor(),
                (origen, lo),
                (destino, ld),
                interrumpe,
            )
            .map_err(|e| e.en(&format!("al preparar el motor de copia {}", n)))?;
            self.motores.push(m);
        }
        Ok(())
    }

    fn motor(&mut self, n: usize) -> Result<&mut Motor, Fallo> {
        self.motores.get_mut(n).ok_or_else(|| Fallo::nuevo(Causa::Suspendido, "los motores de copia están detenidos"))
    }

    /// Pone los búferes de recepción de todos los tubos.
    pub fn alimentar(&mut self) {
        for (n, m) in self.motores.iter_mut().enumerate() {
            if n != TUBO_DIAGNOSTICO {
                m.alimentar(&self.regs);
            }
        }
    }

    pub fn enviar(&mut self, tubo: usize, partes: &[&[u8]], meta: u16) -> Result<(), Fallo> {
        let regs = &self.regs;
        let m = self.motores.get_mut(tubo).ok_or_else(|| Fallo::nuevo(Causa::Suspendido, "los motores de copia están detenidos"))?;
        m.enviar(regs, partes, meta)
    }

    pub fn lugar(&mut self, tubo: usize) -> usize {
        let regs = &self.regs;
        self.motores.get_mut(tubo).map_or(0, |m| m.lugar(regs))
    }

    pub fn recibir(&mut self, tubo: usize, maximo: usize) -> Vec<Vec<u8>> {
        let regs = &self.regs;
        self.motores.get_mut(tubo).map_or(Vec::new(), |m| m.recibir(regs, maximo))
    }

    /// La dirección que hay que darle al motor para que alcance `direccion` de
    /// la memoria del firmware.
    fn direccion_ce(&self, direccion: u32) -> u32 {
        let region = direccion & 0xf_ffff;
        match self.familia {
            Familia::Ar99x0 => self.regs.leer32(REGISTRO_BAR) | 0x10_0000 | region,
            Familia::Ar988x => (self.soc_leer(CONTROL_CPU) & 0x7ff) << 21 | 0x10_0000 | region,
            Familia::Ar6174 => {
                let alto = if direccion >= 0x10_0000 { 0x10_0000 } else { 0 };
                (self.soc_leer(CONTROL_CPU) & 0x7ff) << 21 | alto | region
            }
        }
    }

    /// Lee hasta 2048 bytes de la memoria del firmware.
    pub fn leer_diag_en(&mut self, direccion: u32, destino: &mut [u8]) -> Result<(), Fallo> {
        let ce = self.direccion_ce(direccion);
        let largo = destino.len().min(2048);
        let regs = &self.regs;
        let m = self.motores.get_mut(TUBO_DIAGNOSTICO).ok_or_else(|| Fallo::nuevo(Causa::Suspendido, "sin motor de diagnóstico"))?;
        m.alimentar(regs);
        m.enviar_bus(regs, ce, largo, 100_000)?;
        let mut recibido = Vec::new();
        espera::hasta(100_000, || {
            recibido = m.recibir(regs, 1);
            !recibido.is_empty()
        });
        let datos = recibido.pop().ok_or_else(|| Fallo::plazo(&format!("leer {:#010x} por diagnóstico", direccion)))?;
        if datos.len() != largo {
            return Err(Fallo::protocolo(format!("diagnóstico: llegaron {} de {} bytes", datos.len(), largo)));
        }
        destino[..largo].copy_from_slice(&datos);
        Ok(())
    }

    pub fn leer_diag(&mut self, direccion: u32) -> Result<u32, Fallo> {
        let mut r = [0u8; 4];
        self.leer_diag_en(direccion, &mut r)?;
        Ok(u32::from_le_bytes(r))
    }

    pub fn escribir_diag(&mut self, direccion: u32, datos: &[u8]) -> Result<(), Fallo> {
        for (i, parte) in datos.chunks(2048).enumerate() {
            let ce = self.direccion_ce(direccion.wrapping_add((i * 2048) as u32));
            let regs = &self.regs;
            let m = self
                .motores
                .get_mut(TUBO_DIAGNOSTICO)
                .ok_or_else(|| Fallo::nuevo(Causa::Suspendido, "sin motor de diagnóstico"))?;
            m.ofrecer_bus(regs, ce);
            m.enviar_y_esperar(regs, parte, 100_000)?;
            let n = m.esperar_bus(regs, 100_000)?;
            if n != parte.len() {
                return Err(Fallo::protocolo(format!("diagnóstico: se escribieron {} de {} bytes", n, parte.len())));
            }
        }
        Ok(())
    }

    fn escribir_diag32(&mut self, direccion: u32, v: u32) -> Result<(), Fallo> {
        self.escribir_diag(direccion, &v.to_le_bytes())
    }

    /// Le dice a la ROM cómo son los tubos y deja correr la configuración
    /// temprana.
    pub fn configurar_objetivo(&mut self, bancos: u32) -> Result<(), Fallo> {
        let estado = self.leer_diag(HI + HI_INTERCONEXION).map_err(|e| e.en("al leer el estado de la interconexión"))?;
        if estado == 0 {
            return Err(Fallo::protocolo("el chip no dio la dirección de su estado PCIe"));
        }
        let tubos = self.leer_diag(estado)?;
        let mapa = self.leer_diag(estado.wrapping_add(4))?;
        if tubos == 0 || mapa == 0 {
            return Err(Fallo::protocolo(format!("el chip no tiene dónde guardar los tubos ({:#x}, {:#x})", tubos, mapa)));
        }
        let mut m = Armado::nuevo();
        for &(n, sentido, entradas, bytes, banderas) in OBJETIVO.iter().take(self.familia.tubos()) {
            m.u32(n).u32(sentido).u32(entradas).u32(bytes).u32(banderas).u32(0);
        }
        self.escribir_diag(tubos, &m.0)?;
        let mut m = Armado::nuevo();
        for &(servicio, sentido, tubo) in &SERVICIOS {
            m.u32(servicio).u32(sentido).u32(tubo);
        }
        m.u32(0).u32(0).u32(0);
        self.escribir_diag(mapa, &m.0)?;
        // Sin L1 (`config_flags`, noveno campo del estado PCIe).
        let banderas = self.leer_diag(estado.wrapping_add(32))?;
        self.escribir_diag32(estado.wrapping_add(32), banderas & !1)?;
        let asignacion = self.leer_diag(HI + HI_ASIGNACION_TEMPRANA)?;
        self.escribir_diag32(HI + HI_ASIGNACION_TEMPRANA, asignacion | 0x6d8a_0000 | bancos & 0xf)?;
        let opciones = self.leer_diag(HI + HI_OPCIONES2)?;
        self.escribir_diag32(HI + HI_OPCIONES2, opciones | 0x10)
    }

    pub fn despertar_cpu(&self) {
        let v = self.soc_leer(CONTROL_CPU);
        self.soc_escribir(CONTROL_CPU, v | CPU_INTERRUMPIR);
    }

    pub fn habilitar_interrupciones(&mut self) {
        for m in &self.motores {
            m.habilitar_interrupciones(&self.regs);
        }
        self.soc_escribir(INT_HABILITAR, self.mapa.int_fw | self.mapa.int_ce);
        let _ = self.soc_leer(INT_HABILITAR);
        if self.familia != Familia::Ar99x0 {
            let v = self.soc_leer(CONTROL_CPU);
            self.soc_escribir(CONTROL_CPU, v | REG31);
        }
    }

    pub fn cortar_interrupciones(&mut self) {
        self.soc_escribir(INT_HABILITAR, 0);
        self.soc_escribir(self.mapa.int_limpiar, self.mapa.int_fw | self.mapa.int_ce);
        let _ = self.soc_leer(INT_HABILITAR);
        if self.familia != Familia::Ar99x0 {
            let v = self.soc_leer(CONTROL_CPU);
            self.soc_escribir(CONTROL_CPU, v & !REG31);
        }
    }

    /// Limpia las causas de una interrupción. Devuelve los errores de los
    /// motores (un bit por motor).
    pub fn atender_interrupcion(&mut self) -> u32 {
        let causa = self.soc_leer(INT_CAUSA);
        if causa != u32::MAX && causa & (self.mapa.int_fw | self.mapa.int_ce) != 0 {
            self.soc_escribir(self.mapa.int_limpiar, causa & (self.mapa.int_fw | self.mapa.int_ce));
        }
        let mut errores = 0;
        for (n, m) in self.motores.iter().enumerate() {
            if m.limpiar(&self.regs) != 0 {
                errores |= 1 << n;
            }
        }
        errores
    }

    /// Tras recoger lo recibido: deja que la línea INTx vuelva a interrumpir.
    pub fn confirmar(&self) -> Result<(), Fallo> {
        match &self.vectores {
            Some(v) if v.es_linea() => v.confirmar(0),
            _ => Ok(()),
        }
    }

    /// Corta interrupciones y DMA y deja el chip reiniciado.
    pub fn detener(&mut self) -> Result<(), Fallo> {
        if self.quieto {
            return Ok(());
        }
        self.quieto = true;
        if !self.ausente() {
            self.cortar_interrupciones();
            self.soltar_motores();
            // El firmware tiene direcciones de memoria nuestra: reiniciar el
            // chip es lo único que garantiza que las olvide.
            self.reinicio_frio();
        }
        self.aparato.bus_maestro(false).con("apagar el bus maestro")
    }

    pub fn arrancado(&mut self) {
        self.quieto = false;
    }
}

impl Drop for Pci {
    fn drop(&mut self) {
        // Antes de soltar la memoria, el chip deja de escribir en ella.
        let _ = self.detener();
    }
}

impl CanalBmi for Pci {
    fn intercambiar(&mut self, pedido: &[u8], respuesta: &mut [u8]) -> Result<usize, Fallo> {
        if !respuesta.is_empty() {
            let regs = &self.regs;
            if let Some(m) = self.motores.get_mut(TUBO_HTC_ENTRA) {
                m.alimentar(regs);
            }
        }
        {
            let regs = &self.regs;
            let m = self.motores.get_mut(TUBO_HTC_SALE).ok_or_else(|| Fallo::nuevo(Causa::Suspendido, "sin motor de BMI"))?;
            m.enviar_y_esperar(regs, pedido, 2_000_000)?;
        }
        if respuesta.is_empty() {
            return Ok(0);
        }
        let mut llegado = Vec::new();
        espera::hasta(2_000_000, || {
            llegado = self.recibir(TUBO_HTC_ENTRA, 1);
            !llegado.is_empty()
        });
        let r = llegado.pop().ok_or_else(|| Fallo::plazo("la respuesta de BMI"))?;
        let n = r.len().min(respuesta.len());
        respuesta[..n].copy_from_slice(&r[..n]);
        Ok(n)
    }
}
