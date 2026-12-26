//! Ahorro de energía del enlace PCIe (ASPM, LTR), preparación del chip tras el
//! firmware de la placa, despertar por red, gestión remota (DASH) y suspensión.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca::interfaz::ModoInterrupcion;
use controlador::espera;
use controlador::fallo::{Con, Fallo};
use controlador::familias::Reanudacion;
use controlador::pci::Capacidades;
use controlador::pci::capacidades::id;

use crate::driver::{Realtek, modos};
use crate::hw::{self, Hw};
use crate::version::{Gen, Gestion};

/// Latencias toleradas que se declaran al puente, por generación: pares
/// (registro del OCP del MAC, valor).
const LTR_80: &[(u16, u16)] = &[
    (0xcdd0, 0x9003), (0xcdd2, 0x8c09), (0xcdd8, 0x9003), (0xcdd4, 0x9003), (0xcdda, 0x9003), (0xcdd6, 0x9003),
    (0xcddc, 0x9003), (0xcde8, 0x887a), (0xcdea, 0x9003), (0xcdec, 0x8c09), (0xcdee, 0x9003), (0xcdf0, 0x8a62),
    (0xcdf2, 0x9003), (0xcdf4, 0x883e), (0xcdf6, 0x9003), (0xcdf8, 0x8849), (0xcdfa, 0x9003),
];
const LTR_61: &[(u16, u16)] = &[
    (0xcdd0, 0x9003), (0xcdd2, 0x889c), (0xcdd8, 0x9003), (0xcdd4, 0x8c30), (0xcdda, 0x9003), (0xcdd6, 0x9003),
    (0xcddc, 0x9003), (0xcde8, 0x883e), (0xcdea, 0x9003), (0xcdec, 0x889c), (0xcdee, 0x9003), (0xcdf0, 0x8c09),
    (0xcdf2, 0x9003),
];
const LTR_52: &[(u16, u16)] = &[
    (0xcdd0, 0x9003), (0xe02c, 0x1880), (0xe02e, 0x4880), (0xcdd8, 0x9003), (0xcdda, 0x9003), (0xcddc, 0x9003),
    (0xcdd2, 0x883c), (0xcdd4, 0x8c12), (0xcdd6, 0x9003), (0xe0a6, 0x9003), (0xe0a8, 0x9003),
];
const LTR_46: &[(u16, u16)] = &[
    (0xe02c, 0x1880), (0xe02e, 0x4880), (0xcdd8, 0x9003), (0xcdda, 0x9003), (0xcddc, 0x9003), (0xcdd2, 0x883c),
    (0xcdd4, 0x8c12), (0xcdd6, 0x9003),
];

fn gestion_encendida(h: &Hw) -> bool {
    match h.version.gestion {
        Gestion::No => false,
        Gestion::Dp => {
            let reg = if h.version.orden == 31 { 0xb8 } else { 0x10 };
            h.dp_ocp_leer(reg) & 0x8000 != 0
        }
        Gestion::Ep | Gestion::Bp => h.gestion_leer(0x128) & 1 != 0,
    }
}

/// Avisa al firmware de gestión que el manejador toma o suelta la red.
fn avisar_gestion(h: &Hw, toma: bool) {
    let orden = if toma { 0x05 } else { 0x06 };
    match h.version.gestion {
        Gestion::No => {}
        // Se avisa siempre; la respuesta solo llega si está encendida.
        Gestion::Dp => {
            h.eri_escribir(0xe8, 0x1, orden);
            h.dp_ocp_escribir(0x1, 0x30, 1);
            if gestion_encendida(h) {
                let reg = if h.version.orden == 31 { 0xb8 } else { 0x10 };
                h.esperar("la gestión remota", 100_000, || (h.dp_ocp_leer(reg) & 0x0800 != 0) == toma);
            }
        }
        Gestion::Ep => {
            if !toma {
                parar_cmac(h);
            }
            h.gestion_escribir(0x1, 0x180, orden);
            h.gestion_escribir(0x1, 0x30, h.gestion_leer(0x30) | 1);
            if gestion_encendida(h) {
                h.esperar("la gestión remota", 100_000, || (h.gestion_leer(0x124) & 1 != 0) == toma);
            }
        }
        Gestion::Bp => {
            h.gestion_escribir(0xf, 0x14, orden);
            h.gestion_escribir(0xf, 0x18, 0);
            h.gestion_escribir(0x1, 0x10, 1);
        }
    }
}

/// Para el MAC del procesador de gestión de los 8168ep y 8117.
fn parar_cmac(h: &Hw) {
    h.bits8(0xf9, 1, 0);
    h.esperar("parar el MAC de gestión", 100_000, || h.r.leer8(0xfb) & 0x20 != 0);
    h.bits8(0xfb, 0, 0x20);
    h.bits8(0xf8, 1, 0);
}

impl Realtek {
    pub(crate) fn cerrar_compuerta_rx(&self) {
        let h = &self.hw;
        h.r.cambiar32(hw::MISC, 0, hw::MISC_COMPUERTA_RX);
        espera::pausa_us(2_000);
        let v = h.version.orden;
        if (40..=52).contains(&v) {
            h.esperar("vaciar la cola de envío", 10_000, || h.r.leer32(hw::TX_CONFIG) & (1 << 11) != 0);
        }
        if v >= 63 {
            h.r.escribir8(hw::CHIP_CMD, h.r.leer8(hw::CHIP_CMD) | hw::CMD_PARAR);
        }
        h.esperar("vaciar las colas del MAC", 10_000, || h.r.leer8(hw::MCU) & hw::MCU_COLAS_VACIAS == hw::MCU_COLAS_VACIAS);
        if v >= 63 {
            h.esperar("vaciar las colas del MAC", 10_000, || h.r.leer16(hw::INTR_MITIGATE) & 0x0103 == 0x0103);
        }
    }

    /// Saca al chip del modo en que lo deja el firmware de la placa y toma la
    /// red de la gestión remota.
    pub(crate) fn preparar_hardware(&mut self) {
        let v = self.hw.version.orden;
        avisar_gestion(&self.hw, true);
        if v == 51 || v == 52 {
            parar_cmac(&self.hw);
        }
        if !((40..=52).contains(&v) || v >= 61) {
            return;
        }
        let h = &self.hw;
        h.r.cambiar32(hw::MISC, 0, hw::MISC_COMPUERTA_RX);
        espera::pausa_us(2_000);
        h.esperar("vaciar las colas del MAC", 10_000, || h.r.leer8(hw::MCU) & hw::MCU_COLAS_VACIAS == hw::MCU_COLAS_VACIAS);
        h.bits8(hw::CHIP_CMD, hw::CMD_TX | hw::CMD_RX, 0);
        espera::pausa_us(1_000);
        h.bits8(hw::MCU, hw::MCU_OOB, 0);
        let lista = || h.r.leer8(hw::MCU) & hw::MCU_LISTA_ENLACES != 0;
        h.mac_cambiar(0xe8de, 1 << 14, 0);
        h.esperar("la lista de enlaces del MAC", 100_000, lista);
        if v >= 61 {
            h.mac_escribir(0xc0aa, 0x07d0);
            h.mac_escribir(0xc0a6, 0x0150);
            h.mac_escribir(0xc01e, 0x5555);
        } else {
            h.mac_cambiar(0xe8de, 0, 1 << 15);
        }
        h.esperar("la lista de enlaces del MAC", 100_000, lista);
    }

    /// `true` si el enlace PCIe tiene ASPM encendido (Link Control).
    pub(crate) fn enlace_pcie_con_aspm(&self) -> bool {
        let caps = Capacidades::de(&self.aparato);
        matches!(caps.buscar(id::PCIE), Ok(Some(c)) if caps.leer16(c + 0x10).is_ok_and(|v| v & 3 != 0))
    }

    /// Los bits del chip que acompañan al ASPM del enlace. Nunca se enciende el
    /// enlace: eso es del núcleo, según lo que decida el usuario.
    pub(crate) fn aspm(&self, encender: bool) {
        let h = &self.hw;
        let v = h.version.orden;
        // En los 8168gu el ASPM falla: no se enciende.
        if v < 32 || (encender && matches!(v, 42 | 43)) {
            return;
        }
        // Desde el 8168h el propio MAC dice si es seguro.
        if encender && v >= 46 && h.mac_leer(0xc0b2) & 0xf == 0 {
            return;
        }
        let con_ocp = matches!(v, 46 | 48 | 52) || v >= 61;
        if encender {
            h.config_si(hw::CONFIG5, 0x01, true);
            if matches!(v, 70 | 80) {
                h.bits8(hw::INT_CFG0_125, 0, 1 << 3);
            } else {
                h.config_si(hw::CONFIG2, 0x80, true);
            }
            self.ltr();
            if con_ocp {
                h.mac_cambiar(0xe094, 0xff00, 0);
                h.mac_cambiar(0xe092, 0x00ff, 1 << 2);
            }
        } else {
            if con_ocp {
                h.mac_cambiar(0xe092, 0x00ff, 0);
            }
            if matches!(v, 70 | 80) {
                h.bits8(hw::INT_CFG0_125, 1 << 3, 0);
            } else {
                h.config_si(hw::CONFIG2, 0x80, false);
            }
            h.config_si(hw::CONFIG5, 0x01, false);
        }
    }

    fn ltr(&self) {
        let h = &self.hw;
        let v = h.version.orden;
        let tabla = match v {
            80 => LTR_80,
            70 => &LTR_80[..LTR_80.len() - 2],
            61..=66 => LTR_61,
            52 => LTR_52,
            46..=51 => LTR_46,
            _ => return,
        };
        h.mac_cambiar(0xe034, 0, 0xc000);
        if v != 51 {
            h.mac_cambiar(0xe0a2, 0, 1);
        }
        if v == 46 || v == 48 {
            h.bits8(0xb6, 0, 1);
        }
        for &(reg, valor) in tabla {
            h.mac_escribir(reg, valor);
        }
        if v >= 52 {
            h.mac_cambiar(0xe032, 0, 1 << 14);
        }
        h.mac_cambiar(0xe032, 0x3, 0x1);
        h.mac_cambiar(0xe038, 0, 1);
    }

    /// Permite al chip salir de L1 cuando tiene algo que hacer.
    pub(crate) fn salida_l1(&self, encender: bool) {
        let h = &self.hw;
        match h.version.orden {
            34..=36 if encender => h.eri_cambiar(0xd4, 0, 0x1f00),
            37 | 38 if encender => h.eri_cambiar(0xd4, 0, 0x0c00),
            34..=38 => h.eri_cambiar(0xd4, 0x1f00, 0),
            40.. if encender => h.mac_cambiar(0xc0ac, 0, 0x1f80),
            40.. => h.mac_cambiar(0xc0ac, 0x1f80, 0),
            _ => {}
        }
    }

    /// Arma (o desarma) los motivos de despertar del chip y el PME de PCI.
    fn armar_despertar(&mut self, magico: bool, enlace: bool) -> Result<(), Fallo> {
        let h = &self.hw;
        let v = h.version.orden;
        h.abrir_config();
        if v >= 61 {
            h.mac_cambiar(0xc0b6, 1, u16::from(magico));
            h.mac_cambiar(0xe0c6, 0x3f, if enlace { 0x13 } else { 0 });
        } else if v >= 34 && v != 39 {
            h.eri_cambiar(0xdc, 1 << 16, if magico { 1 << 16 } else { 0 });
        } else {
            h.config_si(hw::CONFIG3, 0x20, magico);
        }
        h.config_si(hw::CONFIG3, 0x10, enlace);
        for bit in [0x10, 0x20, 0x40] {
            h.config_si(hw::CONFIG5, bit, false);
        }
        h.config_si(hw::CONFIG5, 0x02, magico || enlace);
        if (2..=6).contains(&v) {
            h.config_si(hw::CONFIG1, 0x01, magico || enlace);
        } else if v == 34 || v == 37 || v >= 39 {
            h.config_si(hw::CONFIG2, 0x20, magico || enlace);
        }
        h.cerrar_config();
        let caps = Capacidades::de(&self.aparato);
        if let Some(c) = caps.buscar(id::ENERGIA)? {
            // PME_En (bit 8); PME_Status (bit 15) se borra escribiendo un uno.
            let e = caps.leer16(c + 4)?;
            caps.escribir16(c + 4, (e & !0x0100) | 0x8000 | if magico || enlace { 0x0100 } else { 0 })?;
        }
        Ok(())
    }

    /// El PLL del PHY sigue encendido en D3 si algo tiene que despertar.
    fn pll_en_d3(&self, apagar: bool) {
        let v = self.hw.version.orden;
        if matches!(v, 2..=24 | 28 | 31 | 38) {
            return;
        }
        if v == 80 {
            self.hw.bits8(hw::PMCH, 0, 0xc0);
        } else {
            // El bit 7 deja el PLL encendido en D3 frío.
            self.hw.bits8(hw::PMCH, 0x80, 0x40 | if apagar { 0 } else { 0x80 });
        }
    }

    pub(crate) fn dormir(&mut self) -> Vec<String> {
        if self.suspendido {
            return vec![String::from("ya estaba suspendido")];
        }
        let mut hecho = Vec::new();
        self.suspendido = true;
        if self.ausente || self.hw.ausente() {
            self.ausente = true;
            return hecho;
        }
        let d = self.despertar;
        let perdidos = self.terminar_envios();
        if perdidos != 0 {
            hecho.push(format!("{} descriptor(es) de envío sin salir", perdidos));
        }
        self.detener();
        self.vectores = None;
        hecho.push(String::from("chip detenido e interrupción soltada"));
        if d.magico || d.enlace {
            let v = self.hw.version.orden;
            if v == 32 || v == 33 {
                self.hw.ephy_escribir(0x19, 0xff64);
            }
            if v >= 40 {
                self.hw.r.cambiar32(hw::MISC, hw::MISC_COMPUERTA_RX, 0);
            }
            if v >= 25 {
                self.hw.r.cambiar32(hw::RX_CONFIG, 0, 0x0e);
            }
        }
        match self.armar_despertar(d.magico, d.enlace) {
            Ok(()) => hecho.push(format!("despertar por paquete mágico: {}, por enlace: {}", d.magico, d.enlace)),
            Err(e) => hecho.push(format!("no se pudo preparar el despertar: {}", e)),
        }
        let gestion = gestion_encendida(&self.hw);
        avisar_gestion(&self.hw, false);
        self.pll_en_d3(!(d.magico || d.enlace || gestion));
        if let Err(e) = self.aparato.bus_maestro(false) {
            // Para despertar el chip no necesita DMA.
            hecho.push(format!("no se pudo apagar el bus maestro: {}", e.nombre()));
        }
        self.enlace = Default::default();
        hecho
    }

    pub(crate) fn despertar_chip(&mut self) -> Result<Reanudacion, Fallo> {
        if !self.suspendido {
            return Ok(Reanudacion::default());
        }
        if self.hw.ausente() {
            self.ausente = true;
            return Err(Fallo::ausente("el chip Realtek al reanudar"));
        }
        self.pll_en_d3(true);
        self.armar_despertar(false, false)?;
        // Los vectores se piden de nuevo: el aparato pudo perder su tabla.
        let (n, modos): (u32, &[ModoInterrupcion]) = match self.hw.version.rss {
            Some(r) if self.multicola() => (r.bit_enlace + 1, &[ModoInterrupcion::MsiX]),
            _ => (1, modos(self.hw.version)),
        };
        self.pedir_irq(n, modos)?;
        self.aparato.bus_maestro(false).con("apagar el bus maestro")?;
        self.preparar_hardware();
        self.detener();
        self.escribir_mac();
        self.aparato.bus_maestro(true).con("encender el bus maestro")?;
        self.suspendido = false;
        self.marcha();
        self.ajustar_phy();
        let mut notas = vec![String::from("chip reiniciado y programado de nuevo")];
        if self.hw.version.generacion != Gen::Pci && !self.enlace_pcie_con_aspm() {
            notas.push(String::from("enlace PCIe sin ASPM"));
        }
        Ok(Reanudacion { retomado: false, perdidas: 0, notas })
    }
}
