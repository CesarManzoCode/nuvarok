//! Las tres clases de lista: control, bulk y las 32 periódicas, con el reparto
//! del tiempo de cada trama.

use alloc::format;
use alloc::vec::Vec;

use controlador::familias::usb::{TipoPunto, tiempo_bus};
use controlador::pci::dma::{barrera, publicar};
use controlador::{Causa, Fallo, espera};
use usb_anfitrion::DatosPunto;
use usb_anfitrion::memoria::Desc;
use usb_anfitrion::periodico::{arbol, distancia, intervalo_uf};

use crate::control::Ohci;
use crate::regs::{self, control, ed, orden};

/// Entradas de la tabla periódica de la HCCA.
pub const TRAMAS: usize = 32;

/// El tiempo que ocupa un punto periódico.
#[derive(Clone, Copy)]
pub struct Reservado {
    /// En tramas.
    pub periodo: u32,
    pub fase: u32,
    pub costo: u32,
}

/// Un ED de las listas periódicas.
pub struct Nodo {
    pub ed: Desc,
    pub periodo: u32,
    pub fase: u32,
    pub isocrono: bool,
}

impl Ohci {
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

    /// Avisa que hay trabajo nuevo en una lista.
    pub fn hay_trabajo(&self, tipo: TipoPunto) {
        let bit = match tipo {
            TipoPunto::Control => orden::HAY_CONTROL,
            TipoPunto::Bulk => orden::HAY_BULK,
            _ => return,
        };
        self.pausa_de_chip();
        self.regs.escribir32(regs::ORDEN, bit);
    }

    pub fn enlazar(&mut self, tipo: TipoPunto, e: Desc, reserva: Option<Reservado>) {
        match (tipo, reserva) {
            (TipoPunto::Control | TipoPunto::Bulk, _) => {
                let (lista, registro) = match tipo {
                    TipoPunto::Control => (&mut self.controles, regs::CABEZA_CONTROL),
                    _ => (&mut self.bulks, regs::CABEZA_BULK),
                };
                let siguiente = lista.first().map_or(0, |&s| self.eds.bus(s));
                self.eds.poner(e, ed::SIGUIENTE, siguiente);
                lista.insert(0, e);
                publicar();
                self.regs.escribir32(registro, self.eds.bus(e));
            }
            (_, r) => {
                let isocrono = tipo == TipoPunto::Isocrono;
                // Los isócronos van en todas las tramas: cada TD trae la suya.
                let (periodo, fase) = match r {
                    Some(r) if !isocrono => (r.periodo, r.fase),
                    _ => (1, 0),
                };
                self.nodos.push(Nodo { ed: e, periodo, fase, isocrono });
                self.tejer();
            }
        }
    }

    pub fn desenlazar(&mut self, tipo: TipoPunto, e: Desc) {
        match tipo {
            TipoPunto::Control | TipoPunto::Bulk => {
                let bit = if tipo == TipoPunto::Control { control::CONTROL } else { control::BULK };
                // La lista se apaga mientras se cambia (5.2.7.1.2).
                self.cambiar_control(bit, 0);
                self.esperar_tramas(1);
                let (lista, cabeza, actual) = match tipo {
                    TipoPunto::Control => (&mut self.controles, regs::CABEZA_CONTROL, regs::ACTUAL_CONTROL),
                    _ => (&mut self.bulks, regs::CABEZA_BULK, regs::ACTUAL_BULK),
                };
                if let Some(i) = lista.iter().position(|&x| x == e) {
                    lista.remove(i);
                    let siguiente = self.eds.leer(e, ed::SIGUIENTE);
                    if i == 0 {
                        self.regs.escribir32(cabeza, siguiente);
                    } else {
                        self.eds.poner(lista[i - 1], ed::SIGUIENTE, siguiente);
                    }
                }
                barrera();
                self.regs.escribir32(actual, 0);
                self.pausa_de_chip();
                self.cambiar_control(0, bit);
                self.hay_trabajo(tipo);
            }
            _ => {
                let Some(i) = self.nodos.iter().position(|n| n.ed == e) else { return };
                self.nodos.remove(i);
                self.tejer();
                self.esperar_tramas(2);
            }
        }
    }

    /// Escribe las listas periódicas de atrás hacia adelante; los isócronos
    /// quedan al final, como pide la especificación.
    pub fn tejer(&mut self) {
        let formas: Vec<(u32, u32, bool)> = self.nodos.iter().map(|n| (n.periodo, n.fase, n.isocrono)).collect();
        let a = arbol(&formas, TRAMAS);
        for &i in a.orden.iter().rev() {
            let s = a.siguiente[i].map_or(0, |j| self.eds.bus(self.nodos[j].ed));
            self.eds.poner(self.nodos[i].ed, ed::SIGUIENTE, s);
        }
        publicar();
        for (f, cabeza) in a.cabezas.iter().enumerate() {
            let c = cabeza.map_or(0, |i| self.eds.bus(self.nodos[i].ed));
            self.hcca.escribir(f * 4, c);
        }
    }

    /// Espera a que empiecen `n` tramas nuevas.
    pub fn esperar_tramas(&self, n: u32) {
        if !self.operativo() {
            return;
        }
        let inicio = self.numero_trama();
        espera::hasta(u64::from(n + 3) * 1000, || {
            distancia(inicio, self.numero_trama(), 1 << 16).unsigned_abs() > n
        });
    }
}
