//! Lo recibido en 7000 y 8000: el firmware dice en un aviso cómo llegó por la radio
//! y en el siguiente entrega la trama. Los 9000 ya la entregan con todo.

use alloc::format;

use controlador::familias::wifi::Banda;
use intel_wifi::tasas::del_chip;
use intel_wifi::{Paq, en8, en16, en32, en64};

use crate::chip::Chip;
use crate::recepcion::Llegada;

/// Lo que ocupa el aviso de la radio.
const LARGO_FISICA: usize = 68;
const FCS: usize = 4;

mod marca {
    pub const DE_2_4: u16 = 1 << 0;
    pub const AGREGADA: u16 = 1 << 7;
}

impl Chip {
    pub fn trama_vieja(&mut self, p: &Paq) {
        let d = &p.datos;
        let largo = usize::from(en16(d, 0));
        let (Some(datos), Some(_)) = (d.get(4..4 + largo), d.get(4 + largo..8 + largo)) else {
            self.cuenta.rx_errores = self.cuenta.rx_errores.wrapping_add(1);
            return self.diario.anotar(format!("trama de {} bytes en un paquete de {}", largo, d.len()));
        };
        if self.fisica.len() < LARGO_FISICA {
            self.cuenta.rx_errores = self.cuenta.rx_errores.wrapping_add(1);
            return self.diario.anotar("trama sin el aviso de cómo llegó");
        }
        let f = &self.fisica;
        let marcas = en16(f, 20);
        let l = Llegada {
            datos,
            estado: en32(d, 4 + largo),
            relleno: 0,
            // El FCS solo viene si se pidió, y se pide para el monitor.
            sobra: if self.hay_monitor() { FCS } else { 0 },
            banda: if marcas & marca::DE_2_4 != 0 { Banda::G2 } else { Banda::G5 },
            canal: en16(f, 22) as u8,
            energia: [en8(f, 28), en8(f, 29)],
            tasa: del_chip(en32(f, 56), self.escrita),
            tsf: en64(f, 8),
            reloj: en32(f, 4),
            ampdu: marcas & marca::AGREGADA != 0,
            parte: None,
        };
        self.entregar(l);
    }
}
