//! Los registros y secuencias del MAC 82598 y posteriores (hojas de datos de
//! Intel; desplazamientos y bits cotejados con los encabezados de datos de
//! Intel en DPDK, I-077).

use alloc::format;
use alloc::string::String;

use controlador::familias::red::{Capacidades, Contadores, Despertar, EstadoEnlace, Negociar};
use controlador::modulo::Diario;
use controlador::pci::Registros;
use controlador::{Fallo, espera};
use intel_ethernet::colas::BUFER;
use intel_ethernet::formatos::Avanzado;
use intel_ethernet::tarjeta::{Anillos, Chip, Config, MTU_MAXIMO, Nivel, Sucesos};
use intel_ethernet::{azar, mac_a_registros, mac_de_registros};

use crate::enlace::Enlace;

pub const CTRL: usize = 0x0000;
pub const STATUS: usize = 0x0008;
const CTRL_EXT: usize = 0x0018;
pub const ESDP: usize = 0x0020;
const EEC: usize = 0x10010;
const EICR: usize = 0x0800;
const EIMS: usize = 0x0880;
const EIMC: usize = 0x0888;
const EIAC: usize = 0x0810;
const GPIE: usize = 0x0898;
const IVAR_MISC: usize = 0x0a00;
const FCTRL: usize = 0x5080;
const VLNCTRL: usize = 0x5088;
const MCSTCTRL: usize = 0x5090;
const RXCSUM: usize = 0x5000;
const RDRXCTL: usize = 0x2f00;
const RXCTRL: usize = 0x3000;
const MRQC: usize = 0x5818;
const MTQC: usize = 0x8120;
const RTTDCS: usize = 0x4900;
const DMATXCTL: usize = 0x4a80;
pub const HLREG0: usize = 0x4240;
const MAXFRS: usize = 0x4268;
const SECRXCTRL: usize = 0x8d00;
const SECRXSTAT: usize = 0x8d04;
const WUC: usize = 0x5800;
const WUFC: usize = 0x5808;

const CTRL_GIO_DIS: u32 = 0x4;
const CTRL_LNK_RST: u32 = 0x8;
const CTRL_RST: u32 = 0x0400_0000;
const STATUS_GIO: u32 = 0x0008_0000;
const CTRL_EXT_NS_DIS: u32 = 0x0001_0000;
const CTRL_EXT_DRV_LOAD: u32 = 0x1000_0000;
const EEC_ARD: u32 = 0x200;
const RDRXCTL_CRCSTRIP: u32 = 0x2;
const RDRXCTL_DMAIDONE: u32 = 0x8;
const RXCTRL_RXEN: u32 = 0x1;
const QDCTL_ENABLE: u32 = 0x0200_0000;
const QDCTL_SWFLSH: u32 = 0x0400_0000;
const RXDCTL_VME: u32 = 0x4000_0000;
const HLREG0_BASE: u32 = 0x1 | 0x2 | 0x400;
const HLREG0_JUMBO: u32 = 0x4;
const FCTRL_MPE: u32 = 0x100;
const FCTRL_UPE: u32 = 0x200;
const FCTRL_BAM: u32 = 0x400;
const FCTRL_DPF: u32 = 0x2000;
const VLNCTRL_VFE: u32 = 0x4000_0000;
const VLNCTRL_VME: u32 = 0x8000_0000;
const EICR_LSC: u32 = 0x0010_0000;
const EICR_ECC: u32 = 0x1000_0000;
/// EEC del X553; los demás lo tienen en [`EEC`].
const EEC_X550EM_A: usize = 0x15ff8;
/// MSI-X, soportar la PBA, que leer las causas no borre las demás y EIAM.
const GPIE_MSIX: u32 = 0x10 | 0x20 | 0x4000_0000 | 0x8000_0000;
/// EITR: no tocar el contador al escribir el intervalo.
const EITR_CNT_WDIS: u32 = 0x8000_0000;

/// La generación del MAC.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Generacion {
    E82598 = 0,
    E82599 = 1,
    X540 = 2,
    X550 = 3,
    X550emX = 4,
    X550emA = 5,
}

impl Generacion {
    pub fn de(dato: u64) -> Generacion {
        match dato {
            0 => Generacion::E82598,
            1 => Generacion::E82599,
            2 => Generacion::X540,
            3 => Generacion::X550,
            4 => Generacion::X550emX,
            _ => Generacion::X550emA,
        }
    }

    pub fn nombre(self) -> &'static str {
        match self {
            Generacion::E82598 => "Intel 82598",
            Generacion::E82599 => "Intel 82599 (X520)",
            Generacion::X540 => "Intel X540",
            Generacion::X550 => "Intel X550",
            Generacion::X550emX => "Intel X552 (Xeon D)",
            Generacion::X550emA => "Intel X553 (Atom/Xeon D)",
        }
    }
}

fn rx(q: usize, d: usize) -> usize {
    0x1000 + q * 0x40 + d
}

fn tx(q: usize, d: usize) -> usize {
    0x6000 + q * 0x40 + d
}

pub struct Ixgbe {
    pub regs: Registros,
    pub gen_: Generacion,
    id: u16,
    pub enlace: Enlace,
    colas: u16,
    vectores: u32,
    rx_perdidas: u64,
    rx_errores: u64,
    errores_ecc: u64,
    ausente: core::cell::Cell<bool>,
}

impl Ixgbe {
    pub fn nuevo(regs: Registros, gen_: Generacion, id: u16) -> Ixgbe {
        Ixgbe {
            regs,
            gen_,
            id,
            enlace: Enlace::nuevo(gen_, id),
            colas: 1,
            vectores: 1,
            rx_perdidas: 0,
            rx_errores: 0,
            errores_ecc: 0,
            ausente: core::cell::Cell::new(false),
        }
    }

    /// Reinicia, lee la MAC de la NVM y reconoce el medio.
    pub fn identificar(&mut self, diario: &mut Diario) -> Result<[u8; 6], Fallo> {
        if self.regs.ausente(STATUS) {
            return Err(Fallo::ausente("STATUS se lee todo unos"));
        }
        self.enlace.puerto = ((self.regs.leer32(STATUS) >> 2) & 3) as u8;
        self.quietar(diario);
        self.reiniciar_mac(false, diario)?;
        let mac = mac_de_registros(self.regs.leer32(0x5400), self.regs.leer32(0x5404));
        self.enlace.identificar(&self.regs, diario);
        diario.anotar(format!(
            "{} ({:#06x}), puerto {}, medio {:?}",
            self.gen_.nombre(),
            self.id,
            self.enlace.puerto,
            self.enlace.medio
        ));
        Ok(mac)
    }

    /// Apaga recepción, interrupciones y colas, y espera a que el chip no tenga
    /// pedidos en el bus.
    fn quietar(&mut self, diario: &mut Diario) {
        let r = &self.regs;
        r.cambiar32(RXCTRL, RXCTRL_RXEN, 0);
        r.escribir32(EIMC, u32::MAX);
        let _ = r.leer32(EICR);
        let maximo = if self.gen_ == Generacion::E82598 { 32 } else { 64 };
        for q in 0..maximo {
            r.escribir32(tx(q, 0x28), QDCTL_SWFLSH);
            r.cambiar32(rx(q, 0x28), QDCTL_ENABLE, QDCTL_SWFLSH);
        }
        r.asentar(STATUS);
        espera::pausa_ms(2);
        r.cambiar32(CTRL, 0, CTRL_GIO_DIS);
        if !espera::hasta(80_000, || r.leer32(STATUS) & STATUS_GIO == 0) {
            diario.avisar(format!("quedan pedidos PCIe en curso (STATUS {:#010x})", r.leer32(STATUS)));
        }
    }

    /// Reinicio del MAC. Con el enlace arriba basta el de programa (no toca el
    /// PHY, que puede estar usando el controlador de gestión).
    fn reiniciar_mac(&mut self, global: bool, diario: &mut Diario) -> Result<(), Fallo> {
        let r = &self.regs;
        let arriba = r.leer32(0x42a4) & 0x4000_0000 != 0;
        let bit = if global || !arriba { CTRL_LNK_RST } else { CTRL_RST };
        // Dos veces: la primera corta los pedidos, la segunda limpia lo que
        // llegó mientras tanto.
        for _ in 0..2 {
            r.cambiar32(CTRL, 0, bit);
            r.asentar(STATUS);
            if !espera::hasta(100_000, || r.leer32(CTRL) & (CTRL_RST | CTRL_LNK_RST) == 0) {
                return Err(Fallo::plazo(&format!("el reinicio del MAC (CTRL {:#010x})", r.leer32(CTRL))));
            }
            espera::pausa_ms(50);
        }
        r.escribir32(EIMC, u32::MAX);
        let eec = if self.gen_ == Generacion::X550emA { EEC_X550EM_A } else { EEC };
        if !espera::hasta(1_000_000, || r.leer32(eec) & EEC_ARD != 0) {
            diario.avisar(format!("la lectura automática de la NVM no termina (EEC {:#010x})", r.leer32(eec)));
        }
        if self.gen_ != Generacion::E82598 && !espera::hasta(1_000_000, || r.leer32(RDRXCTL) & RDRXCTL_DMAIDONE != 0) {
            diario.avisar(format!("el DMA no terminó de iniciarse (RDRXCTL {:#010x})", r.leer32(RDRXCTL)));
        }
        r.cambiar32(CTRL_EXT, 0, CTRL_EXT_NS_DIS | CTRL_EXT_DRV_LOAD);
        Ok(())
    }

    fn entradas_mac(&self) -> usize {
        if self.gen_ == Generacion::E82598 { 16 } else { 128 }
    }

    fn poner_mac(&self, i: usize, m: Option<&[u8; 6]>) {
        let base = if i <= 15 { 0x5400 + i * 8 } else { 0xa200 + i * 8 };
        match m {
            Some(m) => {
                let (bajo, alto) = mac_a_registros(m);
                self.regs.escribir32(base, bajo);
                self.regs.escribir32(base + 4, alto | 0x8000_0000);
            }
            None => {
                self.regs.escribir32(base + 4, 0);
                self.regs.escribir32(base, 0);
            }
        }
    }

    fn programar_filtro(&self, c: &Config) {
        let r = &self.regs;
        let f = &c.filtro;
        self.poner_mac(0, Some(&c.mac));
        let mut sobran = false;
        let mut otras = f.direcciones.iter();
        for i in 1..self.entradas_mac() {
            self.poner_mac(i, otras.next());
        }
        if otras.next().is_some() {
            sobran = true;
        }
        // Tabla de multidifusión: 4096 bits elegidos por los últimos bytes.
        let mut mta = [0u32; 128];
        for g in &f.grupos {
            let v = (usize::from(g[4]) >> 4 | usize::from(g[5]) << 4) & 0xfff;
            mta[v >> 5] |= 1 << (v & 31);
        }
        for (i, v) in mta.iter().enumerate() {
            r.escribir32(0x5200 + i * 4, *v);
        }
        r.escribir32(MCSTCTRL, 0x4);
        let mut fctrl = FCTRL_BAM | FCTRL_DPF;
        if f.todos_los_grupos || f.promiscuo {
            fctrl |= FCTRL_MPE;
        }
        if f.promiscuo || sobran {
            fctrl |= FCTRL_UPE;
        }
        if self.gen_ == Generacion::E82598 {
            // Se conserva la obediencia a las pausas ya acordada.
            fctrl |= r.leer32(FCTRL) & 0x8000;
        }
        r.escribir32(FCTRL, fctrl);
        let mut vfta = [0u32; 128];
        let filtra = match &c.vlans {
            Some(v) => {
                for &id in v {
                    vfta[usize::from(id >> 5) & 127] |= 1 << (id & 31);
                }
                !f.promiscuo
            }
            None => false,
        };
        for (i, v) in vfta.iter().enumerate() {
            r.escribir32(0xa000 + i * 4, *v);
        }
        let mut vln = 0x8100;
        if filtra {
            vln |= VLNCTRL_VFE;
        }
        if self.gen_ == Generacion::E82598 {
            if c.vlans.is_some() {
                vln |= VLNCTRL_VME;
            }
        } else {
            // Desde el 82599 quitar la etiqueta se pide cola por cola.
            for q in 0..usize::from(self.colas) {
                let poner = if c.vlans.is_some() { RXDCTL_VME } else { 0 };
                r.cambiar32(rx(q, 0x28), RXDCTL_VME, poner);
            }
        }
        r.escribir32(VLNCTRL, vln);
    }

    fn programar_envio(&mut self, a: &Anillos) -> Result<(), Fallo> {
        let r = &self.regs;
        if self.gen_ != Generacion::E82598 {
            // Una sola clase y 64 colas, con el árbitro parado mientras cambia.
            r.cambiar32(RTTDCS, 0, 0x40);
            r.escribir32(MTQC, 0);
            r.cambiar32(RTTDCS, 0x40, 0);
            r.cambiar32(DMATXCTL, 0, 1);
        }
        for (q, &bus) in a.tx.iter().enumerate() {
            r.escribir32(tx(q, 0x28), 0);
            r.escribir32(tx(q, 0x00), bus as u32);
            r.escribir32(tx(q, 0x04), (bus >> 32) as u32);
            r.escribir32(tx(q, 0x08), a.entradas() * 16);
            r.escribir32(tx(q, 0x10), 0);
            r.escribir32(tx(q, 0x18), 0);
            // PTHRESH 32 y HTHRESH y WTHRESH en cero: escribe el estado en
            // cuanto se pide.
            r.escribir32(tx(q, 0x28), QDCTL_ENABLE | 32);
            if !espera::hasta(10_000, || r.leer32(tx(q, 0x28)) & QDCTL_ENABLE != 0) {
                return Err(Fallo::plazo(&format!("habilitar la cola de envío {q} (TXDCTL {:#010x})", r.leer32(tx(q, 0x28)))));
            }
        }
        Ok(())
    }

    fn programar_recepcion(&mut self, a: &Anillos, c: &Config) -> Result<(), Fallo> {
        let r = &self.regs;
        r.cambiar32(RXCTRL, RXCTRL_RXEN, 0);
        let mut hlreg = r.leer32(HLREG0) | HLREG0_BASE;
        hlreg &= !HLREG0_JUMBO;
        if c.mtu > 1500 {
            hlreg |= HLREG0_JUMBO;
        }
        r.escribir32(HLREG0, hlreg);
        r.escribir32(MAXFRS, c.trama_maxima() << 16);
        if self.gen_ != Generacion::E82598 {
            r.cambiar32(RDRXCTL, 0, RDRXCTL_CRCSTRIP);
        }
        for (q, &bus) in a.rx.iter().enumerate() {
            r.escribir32(rx(q, 0x00), bus as u32);
            r.escribir32(rx(q, 0x04), (bus >> 32) as u32);
            r.escribir32(rx(q, 0x08), a.entradas() * 16);
            r.escribir32(rx(q, 0x10), 0);
            r.escribir32(rx(q, 0x18), 0);
            // Búfer en KiB, descriptor avanzado de un búfer y, con varias
            // colas, soltar lo que no cabe en una sin frenar a las demás.
            let mut srrctl = (BUFER / 1024) as u32 | 0x0200_0000;
            if a.colas() > 1 {
                srrctl |= 0x1000_0000;
            }
            r.escribir32(0x2100 + q * 4, srrctl);
            r.escribir32(rx(q, 0x28), QDCTL_ENABLE);
            if !espera::hasta(10_000, || r.leer32(rx(q, 0x28)) & QDCTL_ENABLE != 0) {
                return Err(Fallo::plazo(&format!("habilitar la cola de recepción {q} (RXDCTL {:#010x})", r.leer32(rx(q, 0x28)))));
            }
        }
        // Reparto RSS: clave al azar y 128 entradas entre las colas.
        let n = a.colas();
        if n > 1 {
            let mut clave = [0u8; 40];
            azar(&mut clave);
            for (i, p) in clave.chunks_exact(4).enumerate() {
                r.escribir32(0x5c80 + i * 4, u32::from_le_bytes([p[0], p[1], p[2], p[3]]));
            }
            for i in 0..32u32 {
                let mut v = 0u32;
                for j in 0..4 {
                    v |= ((i * 4 + j) % u32::from(n)) << (8 * j);
                }
                r.escribir32(0x5c00 + i as usize * 4, v);
            }
            // TCP, UDP e IP sobre IPv4 e IPv6.
            r.escribir32(MRQC, 0x1 | 0x00f3_0000);
            // Con RSS el descriptor lleva el resumen, no la suma de fragmentos.
            r.cambiar32(RXCSUM, 0, 0x2000);
        } else {
            r.escribir32(MRQC, 0);
        }
        Ok(())
    }

    fn encender_recepcion(&self) {
        let r = &self.regs;
        // Desde el 82599 el bloque de seguridad se para mientras se enciende.
        if self.gen_ != Generacion::E82598 {
            r.cambiar32(SECRXCTRL, 0, 0x2);
            espera::hasta(40_000, || r.leer32(SECRXSTAT) & 0x1 != 0);
        }
        r.cambiar32(RXCTRL, 0, RXCTRL_RXEN);
        if self.gen_ != Generacion::E82598 {
            r.cambiar32(SECRXCTRL, 0x2, 0);
        }
    }

    fn ivar(&self, cola: u16, envio: bool, vector: u32) {
        let r = &self.regs;
        let v = vector | 0x80;
        let q = usize::from(cola);
        let (registro, corrimiento) = if self.gen_ == Generacion::E82598 {
            let n = q + if envio { 64 } else { 0 };
            (0x0900 + (n >> 2) * 4, (q & 3) * 8)
        } else {
            (0x0900 + (q >> 1) * 4, 16 * (q & 1) + if envio { 8 } else { 0 })
        };
        r.cambiar32(registro, 0xff << corrimiento, v << corrimiento);
    }

    /// El vector 0 para lo demás: enlace y errores.
    fn ivar_otros(&self) {
        if self.gen_ == Generacion::E82598 {
            // Entrada 97 de la tabla.
            self.regs.cambiar32(0x0900 + 24 * 4, 0xff << 8, 0x80 << 8);
        } else {
            self.regs.cambiar32(IVAR_MISC, 0xff << 8, 0x80 << 8);
        }
    }

    fn mascara_otros(&self) -> u32 {
        EICR_LSC | EICR_ECC
    }

    fn programar_interrupciones(&mut self, a: &Anillos) {
        let msix = a.vectores > 1;
        let r = &self.regs;
        // MSI-X: modo MSI-X y PBA; sin él, todo al registro de causas.
        r.escribir32(GPIE, if msix { GPIE_MSIX } else { 0 });
        for q in 0..a.colas() {
            let v = a.vector(q);
            self.ivar(q, false, v);
            self.ivar(q, true, v);
        }
        self.ivar_otros();
        for v in 0..a.vectores.min(8) {
            // EITR cuenta en pasos de 2,048 µs en los bits 3 a 11: unos
            // 64 µs entre interrupciones de un mismo vector.
            let wdis = if self.gen_ == Generacion::E82598 { 0 } else { EITR_CNT_WDIS };
            r.escribir32(0x0820 + v as usize * 4, 31 << 3 | wdis);
        }
        let colas = if msix { ((1u32 << a.vectores.min(16)) - 1) & !1 } else { 1 };
        r.escribir32(EIAC, if msix { colas } else { 0 });
        r.escribir32(EICR, u32::MAX);
        r.escribir32(EIMS, colas | self.mascara_otros());
    }
}

impl Chip for Ixgbe {
    type Tx = Avanzado;
    type Rx = Avanzado;

    fn nombre(&self) -> String {
        format!("{} {:#06x}, {}", self.gen_.nombre(), self.id, self.enlace.descripcion())
    }

    fn capacidades(&self) -> Capacidades {
        Capacidades {
            mtu_maximo: MTU_MAXIMO,
            suma_envio: true,
            suma_recepcion: true,
            segmentacion: 65535,
            vlan: true,
            filtro: true,
            promiscuo: true,
            velocidades: self.enlace.velocidades(),
            despierta_magico: self.gen_ != Generacion::E82598,
            despierta_enlace: self.gen_ != Generacion::E82598,
            ..Capacidades::default()
        }
    }

    fn colas_maximas(&self) -> u16 {
        4
    }

    fn arrancar(&mut self, a: &Anillos, c: &Config, nivel: Nivel, diario: &mut Diario) -> Result<(), Fallo> {
        self.colas = a.colas();
        self.vectores = a.vectores;
        if nivel >= Nivel::Funcion {
            self.quietar(diario);
            self.reiniciar_mac(nivel == Nivel::Global, diario)?;
        } else {
            self.regs.cambiar32(CTRL, CTRL_GIO_DIS, 0);
        }
        self.regs.escribir32(WUC, 0);
        self.regs.escribir32(WUFC, 0);
        self.programar_envio(a)?;
        self.programar_recepcion(a, c)?;
        self.programar_filtro(c);
        self.programar_interrupciones(a);
        self.encender_recepcion();
        self.anunciar_pausas();
        self.enlace.configurar(&self.regs, c.negociar, diario)?;
        Ok(())
    }

    fn parar(&mut self, diario: &mut Diario) {
        if self.ausente() {
            return;
        }
        self.quietar(diario);
    }

    fn ausente(&self) -> bool {
        if !self.ausente.get() && self.regs.ausente(STATUS) {
            self.ausente.set(true);
        }
        self.ausente.get()
    }

    fn cola_tx(&self, cola: u16, cabeza: u32) {
        self.regs.escribir32(tx(usize::from(cola), 0x18), cabeza);
    }

    fn cola_rx(&self, cola: u16, ultimo: u32) {
        self.regs.escribir32(rx(usize::from(cola), 0x18), ultimo);
    }

    fn sucesos(&mut self, diario: &mut Diario) -> Sucesos {
        let mut s = Sucesos::default();
        let causas = self.regs.leer32(EICR);
        if causas == u32::MAX {
            return s;
        }
        self.regs.escribir32(EICR, causas);
        s.enlace = causas & EICR_LSC != 0;
        if causas & EICR_ECC != 0 {
            self.errores_ecc = self.errores_ecc.saturating_add(1);
            diario.avisar(format!("error de memoria interna del chip (EICR {causas:#010x})"));
            s.reiniciar = Some((Nivel::Global, String::from("error ECC del chip")));
        }
        s
    }

    fn habilitar(&mut self, vector: u32) {
        let mut mascara = 0;
        if vector == 0 {
            mascara = self.mascara_otros();
            if self.vectores <= 1 {
                mascara |= 1;
            }
        } else if vector < 16 {
            mascara = 1 << vector;
        }
        self.regs.escribir32(EIMS, mascara);
    }

    fn enlace(&mut self, _diario: &mut Diario) -> EstadoEnlace {
        let e = self.enlace.estado(&self.regs);
        if e.arriba {
            self.control_de_flujo(e.velocidad);
        }
        e
    }

    fn periodico(&mut self, diario: &mut Diario) -> Sucesos {
        self.enlace.periodico(&self.regs, diario);
        Sucesos::default()
    }

    fn filtrar(&mut self, c: &Config, _diario: &mut Diario) -> Result<(), Fallo> {
        self.programar_filtro(c);
        Ok(())
    }

    fn negociar(&mut self, como: Negociar, diario: &mut Diario) -> Result<(), Fallo> {
        self.enlace.configurar(&self.regs, como, diario)
    }

    fn contar(&mut self, c: &mut Contadores) {
        let r = &self.regs;
        // Todos se ponen en cero al leerlos.
        for i in 0..8 {
            self.rx_perdidas = self.rx_perdidas.saturating_add(u64::from(r.leer32(0x3fa0 + i * 4)));
        }
        // CRC, byte ilegal, largo, cortas, fragmentos, largas y basura.
        for registro in [0x4000, 0x4004, 0x4040, 0x40a4, 0x40a8, 0x40ac, 0x40b0] {
            self.rx_errores = self.rx_errores.saturating_add(u64::from(r.leer32(registro)));
        }
        c.rx_perdidas = self.rx_perdidas;
        c.otros.clear();
        c.otros.push((String::from("errores de línea"), self.rx_errores));
        c.otros.push((String::from("errores ECC"), self.errores_ecc));
    }

    fn preparar_despertar(&mut self, que: Despertar) -> Result<(), Fallo> {
        if self.gen_ == Generacion::E82598 {
            return Err(Fallo::no_soportado("despertar con un 82598"));
        }
        let r = &self.regs;
        let mut filtro = 0;
        if que.enlace {
            filtro |= 0x1;
        }
        if que.magico {
            filtro |= 0x2;
            // El paquete mágico llega por la recepción: se deja encendida sin colas.
            r.cambiar32(FCTRL, 0, FCTRL_BAM);
            r.cambiar32(RXCTRL, 0, RXCTRL_RXEN);
        }
        r.escribir32(0x5810, u32::MAX);
        r.escribir32(WUFC, filtro);
        r.escribir32(WUC, 0x2);
        Ok(())
    }

    fn soltar(&mut self) {
        if !self.ausente() {
            self.regs.cambiar32(CTRL_EXT, CTRL_EXT_DRV_LOAD, 0);
        }
    }

    fn describir(&self) -> String {
        let r = &self.regs;
        format!(
            "STATUS {:#010x}, LINKS {:#010x}, AUTOC {:#010x}, ESDP {:#010x}\n",
            r.leer32(STATUS),
            r.leer32(0x42a4),
            r.leer32(0x42a0),
            r.leer32(ESDP)
        )
    }
}
