//! El chip visto por el controlador: sus registros, lo que lo distingue y las
//! páginas reservadas del búfer de envío, por donde entran el firmware y las
//! balizas.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::fallo::{Causa, Fallo};
use realtek_wifi::{Cola, Regs, Via};

use crate::chip::{Chip, Cpu, Parametros, Reparto};
use crate::descriptor::{self, InfoTx, QSEL_BALIZA};
use crate::ordenes::Ordenes;
use crate::reg;
use crate::transporte::Transporte;

/// Cómo quedó repartido el búfer de envío, en páginas.
#[derive(Clone, Copy, Default)]
pub struct Memoria {
    pub total: u16,
    pub reservadas: u16,
    /// Primera página reservada: las del controlador (firmware, balizas).
    pub limite: u16,
    /// Donde va la cola de órdenes (3081).
    pub ordenes: u16,
}

pub struct Equipo {
    pub regs: Regs<dyn Transporte>,
    pub par: &'static Parametros,
    pub corte: u8,
    /// Dos cadenas de radio según el chip que está puesto.
    pub dos_cadenas: bool,
    pub memoria: Memoria,
    pub ordenes: Ordenes,
    pub diario: Vec<String>,
}

impl Equipo {
    pub fn chip(&self) -> Chip {
        self.par.chip
    }

    pub fn es_3081(&self) -> bool {
        self.par.cpu == Cpu::R3081
    }

    pub fn anotar(&mut self, texto: String) {
        if self.diario.len() >= 200 {
            self.diario.remove(0);
        }
        self.diario.push(texto);
    }

    /// El reparto de colas que corresponde a la vía.
    pub fn reparto(&self) -> Result<(&'static Reparto, &'static [u16; 5]), Fallo> {
        let i = match self.regs.via() {
            Via::Sdio => 0,
            Via::Pcie => 1,
            Via::Usb => match self.regs.bus.salidas() {
                2 => 2,
                3 => 3,
                4 => 4,
                n => return Err(Fallo::nuevo(Causa::NoSoportado, format!("un aparato USB con {} puntos bulk de salida", n))),
            },
        };
        Ok((&self.par.reparto[i], &self.par.paginas[i]))
    }

    /// Cuántas palabras de 16 bits del descriptor entran en su suma de
    /// comprobación; PCIe no la usa.
    pub fn palabras_suma(&self) -> usize {
        match self.regs.via() {
            Via::Pcie => 0,
            _ if self.chip() == Chip::R8822c => self.par.desc_tx / 2,
            _ => 16,
        }
    }

    /// Manda un paquete por una cola, con su descriptor.
    pub fn mandar(&mut self, cola: Cola, info: &InfoTx, trama: &[u8]) -> Result<(), Fallo> {
        let paquete = descriptor::armar(info, trama, self.par.desc_tx, self.palabras_suma());
        self.regs.bus.enviar(cola, paquete, self.par.desc_tx)
    }

    /// Escribe `datos` en las páginas reservadas a partir de `pagina`, por la
    /// cola de balizas, y espera a que el chip los dé por recibidos.
    pub fn escribir_reservada(&mut self, pagina: u16, datos: &[u8], tim: u32) -> Result<(), Fallo> {
        self.escribir_reservada_con(pagina, datos, InfoTx { tim, ..InfoTx::default() })
    }

    /// Lo mismo, con lo que diga `info` del primer paquete (la baliza de un
    /// punto de acceso, que además sale al aire).
    pub fn escribir_reservada_con(&mut self, pagina: u16, datos: &[u8], info: InfoTx) -> Result<(), Fallo> {
        if datos.is_empty() {
            return Err(Fallo::nuevo(Causa::Argumento, "página reservada sin datos"));
        }
        let es_3081 = self.es_3081();
        let limite = self.memoria.limite;
        let pcie = self.regs.via() == Via::Pcie;
        let r = &mut self.regs;
        let control_baliza = r.l8(reg::BCN_CTRL);
        if es_3081 {
            r.e16(reg::FIFOPAGE_CTRL_2, (pagina & 0x0fff) | reg::BCN_VALID_V1);
        } else {
            r.poner32(reg::AUTO_LLT_V1, 1 << 16);
        }
        let cr1 = r.l8(reg::CR + 1);
        r.e8(reg::CR + 1, cr1 | (reg::ENSWBCN >> 8) as u8);
        r.e8(reg::BCN_CTRL, (control_baliza & !reg::EN_BCN_FUNCTION) | reg::DIS_TSF_UDT);
        let cola_fw = if pcie {
            let v = r.l8(reg::FWHW_TXQ_CTRL + 2);
            r.e8(reg::FWHW_TXQ_CTRL + 2, v & !reg::EN_BCNQ_DL_BYTE);
            Some(v)
        } else {
            None
        };
        let info = InfoTx { qsel: QSEL_BALIZA, sin_secuencia_por_cola: true, numera_chip: true, ..info };
        let envio = self.regs.comprobar("antes de la página reservada").and_then(|()| self.mandar(Cola::Baliza, &info, datos));
        let r = &mut self.regs;
        let valida = envio.and_then(|()| {
            if es_3081 {
                r.esperar32("la página reservada", 10_000, reg::FIFOPAGE_CTRL_2, u32::from(reg::BCN_VALID_V1), u32::from(reg::BCN_VALID_V1))
            } else {
                r.esperar32("la página reservada", 10_000, reg::AUTO_LLT_V1, 1 << 16, 1 << 16)
            }
        });
        r.e16(reg::FIFOPAGE_CTRL_2, limite | reg::BCN_VALID_V1);
        r.e8(reg::BCN_CTRL, control_baliza);
        if let Some(v) = cola_fw {
            r.e8(reg::FWHW_TXQ_CTRL + 2, v);
        }
        r.e8(reg::CR + 1, cr1);
        valida?;
        r.comprobar("restaurar tras la página reservada")
    }
}
