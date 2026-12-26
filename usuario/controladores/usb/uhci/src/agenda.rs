//! El horario de cada trama: lo isócrono, las colas de interrupción y las de
//! control y bulk, con la recuperación del ancho de banda que sobre.

use alloc::format;
use alloc::vec::Vec;

use controlador::familias::usb::{TipoPunto, tiempo_bus};
use controlador::pci::dma::publicar;
use controlador::{Causa, Fallo, espera};
use usb_anfitrion::DatosPunto;
use usb_anfitrion::memoria::Desc;
use usb_anfitrion::periodico::{arbol, distancia, intervalo_uf};

use crate::control::Uhci;
use crate::regs::{enlace, td};

pub const TRAMAS: usize = 1024;
/// Tramas que abarca el reparto; un periodo más largo se atiende cada tanto
/// como esto.
pub const TRAMAS_REPARTO: usize = 128;
/// Vuelta del contador de tramas (11 bits).
pub const VUELTA_TRAMAS: u32 = 2048;

/// En qué orden van las colas de control y bulk.
pub const CLASE_CONTROL_LENTO: u8 = 0;
pub const CLASE_CONTROL: u8 = 1;
pub const CLASE_BULK: u8 = 2;

#[derive(Clone, Copy)]
pub struct Reservado {
    /// En tramas.
    pub periodo: u32,
    pub fase: u32,
    pub costo: u32,
}

/// Un QH de interrupción.
pub struct Nodo {
    pub qh: Desc,
    pub periodo: u32,
    pub fase: u32,
}

impl Uhci {
    pub fn reservar(&mut self, d: &DatosPunto) -> Result<Reservado, Fallo> {
        let iso = d.punto.tipo == TipoPunto::Isocrono;
        let periodo = self.reparto.periodo((intervalo_uf(d) / 8).max(1));
        let costo = tiempo_bus::transaccion_ns(d.velocidad, d.entra(), iso, d.paquete() as u32);
        let fase = self.reparto.elegir(periodo, costo, tiempo_bus::MAX_TRAMA_NS).ok_or_else(|| {
            Fallo::nuevo(Causa::Lleno, format!("no queda ancho de banda periódico (hacen falta {} ns por trama)", costo))
        })?;
        self.reparto.sumar(periodo, fase, costo);
        Ok(Reservado { periodo, fase, costo })
    }

    pub fn liberar(&mut self, r: Reservado) {
        self.reparto.restar(r.periodo, r.fase, r.costo);
    }

    /// Las colas y el TD que siempre están.
    pub fn armar_esqueleto(&mut self) {
        // Un TD inactivo: los PIIX de Intel lo necesitan al final del horario.
        self.tds.limpiar(self.td_fin);
        self.tds.poner(self.td_fin, td::ENLACE, enlace::FIN);
        self.tds.poner(self.td_fin, td::PEDIDO, td::pedir(0) | 0x7f << 8 | td::PID_ENTRA);
        let fin = self.tds.bus(self.td_fin);
        for q in [self.cabeza, self.recuperar_qh] {
            self.qhs.poner(q, 0, enlace::FIN);
            self.qhs.poner(q, 1, fin);
        }
        self.tejer_colas();
        self.tejer();
    }

    /// Los enlaces de control y bulk. Con algo pendiente de plena velocidad, la
    /// última cola vuelve a la primera de plena mientras quede trama.
    pub fn tejer_colas(&mut self) {
        let primera = self.colas.iter().find(|c| c.1 != CLASE_CONTROL_LENTO).map(|c| self.qhs.bus(c.0) | enlace::QH);
        self.qhs.poner(self.recuperar_qh, 0, primera.unwrap_or(enlace::FIN));
        let mut sigue = match primera {
            Some(_) if self.pendientes_plena != 0 => self.qhs.bus(self.recuperar_qh) | enlace::QH,
            _ => enlace::FIN,
        };
        publicar();
        for &(q, _) in self.colas.iter().rev() {
            self.qhs.poner(q, 0, sigue);
            sigue = self.qhs.bus(q) | enlace::QH;
        }
        publicar();
        self.qhs.poner(self.cabeza, 0, sigue);
    }

    pub fn enlazar_cola(&mut self, q: Desc, clase: u8) {
        let i = self.colas.iter().position(|c| c.1 > clase).unwrap_or(self.colas.len());
        self.colas.insert(i, (q, clase));
        self.tejer_colas();
    }

    /// Lo saca y espera a que pase la trama en que el controlador pudo leerlo.
    pub fn desenlazar_qh(&mut self, q: Desc) {
        if let Some(i) = self.colas.iter().position(|c| c.0 == q) {
            self.colas.remove(i);
            self.tejer_colas();
        } else if let Some(i) = self.nodos.iter().position(|n| n.qh == q) {
            self.nodos.remove(i);
            self.tejer();
        } else {
            return;
        }
        self.esperar_tramas(1);
    }

    /// Los enlaces de interrupción, que terminan en las colas de control y bulk.
    pub fn tejer(&mut self) {
        let formas: Vec<(u32, u32, bool)> = self.nodos.iter().map(|n| (n.periodo, n.fase, false)).collect();
        let a = arbol(&formas, TRAMAS);
        let final_ = self.qhs.bus(self.cabeza) | enlace::QH;
        for &i in a.orden.iter().rev() {
            let s = a.siguiente[i].map_or(final_, |j| self.qhs.bus(self.nodos[j].qh) | enlace::QH);
            self.qhs.poner(self.nodos[i].qh, 0, s);
        }
        publicar();
        for (f, cabeza) in a.cabezas.iter().enumerate() {
            self.cabezas[f] = cabeza.map_or(final_, |i| self.qhs.bus(self.nodos[i].qh) | enlace::QH);
            self.tejer_trama(f);
        }
    }

    /// Una entrada de la lista: sus TD isócronos delante y después las colas.
    pub fn tejer_trama(&mut self, f: usize) {
        let mut sigue = self.cabezas[f];
        for i in (0..self.iso_en[f].len()).rev() {
            let d = self.iso_en[f][i];
            self.tds.poner(d, td::ENLACE, sigue);
            sigue = self.tds.bus(d);
        }
        publicar();
        self.lista.escribir(f * 4, sigue);
    }

    /// La trama que está mandando.
    pub fn numero_trama(&self) -> u32 {
        u32::from(self.io.leer16(crate::regs::FRNUM)) & (VUELTA_TRAMAS - 1)
    }

    /// Espera a que empiecen `n` tramas nuevas.
    pub fn esperar_tramas(&self, n: u32) {
        if !self.corriendo {
            return;
        }
        let inicio = self.numero_trama();
        espera::hasta(u64::from(n + 3) * 1000, || {
            distancia(inicio, self.numero_trama(), VUELTA_TRAMAS).unsigned_abs() > n
        });
    }
}
