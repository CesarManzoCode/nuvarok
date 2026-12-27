//! Las patas de uso general: el interruptor de radio y las que mandan algo de
//! la placa (LED, amplificador de entrada). El AR7010 (USB) las tiene aparte.

use super::Ath9;
use super::regs::r;
use super::version;

/// Función de una salida: la gobierna el driver o el propio MAC.
pub const COMO_SALIDA: u32 = 0;
pub const COMO_LED_DE_ATENCION: u32 = 1;

impl Ath9 {
    fn es_7010(&self) -> bool {
        self.usb && !self.v.es_9271()
    }

    fn patas(&self) -> u32 {
        if self.es_7010() { 16 } else if self.v.es_9003() { 17 } else if self.v.es_9271() { 16 } else { 14 }
    }

    /// El nivel de la pata `n` puesta como entrada.
    pub fn gpio_leer(&mut self, n: u32) -> bool {
        if n >= self.patas() {
            return false;
        }
        if self.es_7010() {
            return self.r.leer(r::AR7010_GPIO_IN) & (1 << n) != 0;
        }
        if self.v.es_9003() {
            return self.r.leer(r::AR_GPIO_IN) & (1 << n) != 0;
        }
        // Cada familia pone el primer bit de entrada en un sitio.
        let primero = if self.v.es_9271() {
            16
        } else if self.v.es_9287() {
            11
        } else if self.v.es_9285() {
            12
        } else if self.v.es_9280() {
            10
        } else {
            14
        };
        self.r.leer(r::AR_GPIO_IN_OUT) & (1 << (primero + n).min(31)) != 0
    }

    pub fn gpio_como_entrada(&mut self, n: u32) {
        if n >= self.patas() {
            return;
        }
        if self.es_7010() {
            self.r.cambiar(r::AR7010_GPIO_OE, 1 << n, 1 << n);
        } else {
            let oe = if self.v.es_9003() { r::AR_GPIO_OE_OUT_9300 } else { r::AR_GPIO_OE_OUT };
            self.r.cambiar(oe, 3 << (2 * n).min(30), 0);
        }
    }

    pub fn gpio_como_salida(&mut self, n: u32, funcion: u32) {
        if n >= self.patas() {
            return;
        }
        if self.es_7010() {
            self.r.cambiar(r::AR7010_GPIO_OE, 1 << n, 0);
            return;
        }
        let oe = if self.v.es_9003() { r::AR_GPIO_OE_OUT_9300 } else { r::AR_GPIO_OE_OUT };
        self.r.cambiar(oe, 3 << (2 * n).min(30), 3 << (2 * n).min(30));
        let grupo = (n / 6).min(2);
        let base = if self.v.es_9003() { r::AR_GPIO_OUTPUT_MUX1_9300 } else { r::AR_GPIO_OUTPUT_MUX1 };
        let reg = base + 4 * grupo;
        let corrimiento = (n % 6) * 5;
        if self.v.mac >= version::V9280 || grupo != 0 {
            self.r.cambiar(reg, 0x1f << corrimiento, funcion << corrimiento);
        } else {
            // Antes del AR9280 los bits 4 a 8 del primer registro se leen
            // corridos uno.
            let v = self.r.leer(reg);
            let v = (v & 0x1f0) << 1 | v & !0x1f0;
            self.r.escribir(reg, v & !(0x1f << corrimiento) | funcion << corrimiento);
        }
    }

    pub fn gpio_poner(&mut self, n: u32, alto: bool) {
        if n >= self.patas() {
            return;
        }
        // En AR7010 y AR9271 el nivel va invertido.
        let alto = if self.usb { !alto } else { alto };
        let reg = if self.es_7010() { r::AR7010_GPIO_OUT } else { r::AR_GPIO_IN_OUT };
        self.r.cambiar(reg, 1 << n, u32::from(alto) << n);
    }

    /// La pata y la polaridad del interruptor de radio, si la placa lo tiene.
    fn interruptor_de_radio(&self) -> Option<(u32, bool)> {
        let v = self.eep.datos().rf_silencio;
        if v & 1 == 0 {
            return None;
        }
        let mascara: u16 = if self.v.es_9462() || self.v.es_9565() { 0x00fc } else { 0x001c };
        Some((u32::from((v & mascara) >> 2), v & 2 != 0))
    }

    /// Prepara la pata del interruptor de radio como entrada.
    pub(crate) fn preparar_interruptor(&mut self) {
        if let Some((pata, _)) = self.interruptor_de_radio() {
            self.gpio_como_entrada(pata);
        }
    }

    /// `Some(true)` si el interruptor físico tiene la radio apagada.
    pub fn radio_apagada(&mut self) -> Option<bool> {
        let (pata, polaridad) = self.interruptor_de_radio()?;
        Some(self.gpio_leer(pata) == polaridad)
    }
}
