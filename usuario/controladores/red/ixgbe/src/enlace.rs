//! El enlace: semáforos con el firmware, la EEPROM, el I²C de los módulos SFP+,
//! el PHY de cobre por MDIO y la velocidad del MAC (AUTOC).

use alloc::format;
use alloc::string::String;

use controlador::familias::red::{EstadoEnlace, Negociar, velocidades as v};
use controlador::modulo::Diario;
use controlador::pci::Registros;
use controlador::{Causa, Fallo, espera};

use crate::chip::{ESDP, Generacion, STATUS};
use crate::x550::SEM_I2C_COMPARTIDO;

const EERD: usize = 0x10014;
const AUTOC: usize = 0x42a0;
const LINKS: usize = 0x42a4;
const AUTOC2: usize = 0x42a8;
const ANLP1: usize = 0x42b0;
const CORECTL: usize = 0x14f00;
const MSCA: usize = 0x425c;
const MSRWD: usize = 0x4260;

const AUTOC_LMS: u32 = 0x7 << 13;
const LMS_1G_SIN_AN: u32 = 0x0 << 13;
const LMS_1G_AN: u32 = 0x2 << 13;
const LMS_10G_SERIE: u32 = 0x3 << 13;
const LMS_KX4_KX_KR: u32 = 0x4 << 13;
const LMS_KX4_KX_KR_1G_AN: u32 = 0x6 << 13;
const LMS_KX4_KX_KR_SGMII: u32 = 0x7 << 13;
const AUTOC_AN_REINICIAR: u32 = 0x1000;
const AUTOC_KX4: u32 = 0x8000_0000;
const AUTOC_KX: u32 = 0x4000_0000;
const AUTOC_KR: u32 = 0x0001_0000;
const AUTOC_1G_PMA: u32 = 0x200;
const AUTOC2_10G_SERIE: u32 = 0x0003_0000;
const AUTOC2_SFI: u32 = 0x0002_0000;
const AUTOC2_APAGADO: u32 = 0x7000_0000;
/// Recursos compartidos con el firmware (SW_FW_SYNC).
const SEM_PHY0: u32 = 0x2;
const SEM_MAC: u32 = 0x8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Medio {
    Fibra,
    Cobre,
    Placa,
    Cx4,
    Sgmii,
    /// Módulo QSFP+ del 82599, con el I²C compartido por pines.
    Qsfp,
    /// Óptica integrada, o el QSFP del X553 que la fuente no gobierna: el
    /// enlace queda como lo dejó la NVM.
    Optica,
}

fn medio_de(id: u16) -> Medio {
    match id {
        0x10c6 | 0x10c7 | 0x10db | 0x10e1 | 0x10f4 | 0x10f1 | 0x10fb | 0x1529 | 0x1507 | 0x154d | 0x154a | 0x1557
        | 0x15ac | 0x15c4 | 0x15ce => Medio::Fibra,
        0x10c8 | 0x150b | 0x151c | 0x1528 | 0x1560 | 0x1563 | 0x15d1 | 0x15ad | 0x15ae | 0x15c8 | 0x15e4 | 0x15e5 => Medio::Cobre,
        0x15ca | 0x15cc => Medio::Optica,
        0x1558 => Medio::Qsfp,
        0x154f => Medio::Optica,
        0x10dd | 0x10ec | 0x10f9 => Medio::Cx4,
        0x15c6 | 0x15c7 => Medio::Sgmii,
        _ => Medio::Placa,
    }
}

/// Un módulo SFP+ reconocido: su número en la tabla de secuencias de la NVM y
/// las velocidades que da.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Modulo {
    tipo: u16,
    velocidades: u32,
}

pub struct Enlace {
    pub gen_: Generacion,
    pub id: u16,
    pub puerto: u8,
    pub medio: Medio,
    modulo: Option<Modulo>,
    nombre_modulo: &'static str,
    /// Dirección del PHY de cobre en MDIO.
    phy: Option<u8>,
    /// AUTOC como lo dejó la NVM.
    autoc_nvm: Option<u32>,
    pedida: Negociar,
    /// Segundos sin enlace, para volver a probar.
    sin_enlace: u32,
    /// La última velocidad que se intentó en fibra de dos velocidades.
    intento: u32,
    /// Dirección MDIO del PHY del 82598 que lee los módulos.
    nl: Option<u8>,
    /// Las del PHY que gobierna el firmware.
    pub velocidades_fw: u32,
}

impl Enlace {
    pub fn nuevo(gen_: Generacion, id: u16) -> Enlace {
        Enlace {
            gen_,
            id,
            puerto: 0,
            medio: medio_de(id),
            modulo: None,
            nombre_modulo: "",
            phy: None,
            autoc_nvm: None,
            pedida: Negociar::Todo,
            sin_enlace: 0,
            intento: v::G10,
            nl: None,
            velocidades_fw: 0,
        }
    }

    pub fn descripcion(&self) -> String {
        match self.medio {
            Medio::Fibra if self.modulo.is_some() => format!("SFP+ {}", self.nombre_modulo),
            Medio::Qsfp if self.modulo.is_some() => format!("QSFP+ {}", self.nombre_modulo),
            Medio::Fibra => String::from("SFP+ sin módulo reconocido"),
            m => format!("{m:?}"),
        }
    }

    pub fn velocidades(&self) -> u32 {
        match (self.medio, self.gen_) {
            (Medio::Fibra | Medio::Qsfp, _) => self.modulo.map_or(v::G1 | v::G10, |m| m.velocidades),
            (Medio::Cobre, _) if self.phy_por_firmware() => self.velocidades_fw,
            (Medio::Cobre, Generacion::X550) => v::M100 | v::G1 | v::G2_5 | v::G5 | v::G10,
            (Medio::Cobre, Generacion::X540) => v::M100 | v::G1 | v::G10,
            (Medio::Cx4, _) => v::G10,
            (Medio::Sgmii, _) => v::M100 | v::G1,
            _ => v::G1 | v::G10,
        }
    }

    fn phy_por_firmware(&self) -> bool {
        matches!(self.id, 0x15e4 | 0x15e5)
    }

    /// El MDIO del 10GBASE-T y del SFP+ del X553 lo comparten los puertos.
    fn mdio_con_testigo(&self) -> bool {
        matches!(self.id, 0x15c8 | 0x15ce)
    }

    fn x550em(&self) -> bool {
        self.gen_ >= Generacion::X550emX
    }

    fn con_modulo(&self) -> bool {
        matches!(self.medio, Medio::Fibra | Medio::Qsfp)
    }

    pub fn identificar(&mut self, r: &Registros, diario: &mut Diario) {
        self.autoc_nvm.get_or_insert_with(|| r.leer32(AUTOC));
        match self.medio {
            Medio::Fibra if self.gen_ == Generacion::E82598 => {
                // Los módulos se leen a través del PHY NetLogic de la placa.
                self.nl = (0..32u8).find(|&dir| {
                    let alto = self.mdio_leer(r, dir, 1, 2).unwrap_or(0);
                    let bajo = self.mdio_leer(r, dir, 1, 3).unwrap_or(0);
                    u32::from(alto) << 16 | u32::from(bajo & 0xfff0) == 0x0342_9050
                });
                if self.nl.is_some() {
                    self.identificar_modulo(r, diario);
                } else {
                    diario.anotar("óptica fija: no hay PHY de módulos");
                }
            }
            Medio::Fibra => {
                if self.id == 0x15ac {
                    self.preparar_multiplexor(r);
                    self.revisar_cs4227(r, diario);
                }
                self.identificar_modulo(r, diario);
            }
            Medio::Qsfp => {
                // SDP0 pide el bus de los módulos y SDP1 lo concede.
                r.cambiar32(ESDP, 0x200 | 0x1 | 0x0003_0000, 0x100);
                self.identificar_modulo(r, diario);
            }
            Medio::Cobre if self.phy_por_firmware() => {
                if let Err(f) = self.iniciar_phy_fw(r) {
                    diario.avisar(format!("el PHY que gobierna el firmware: {}", f.texto));
                }
            }
            Medio::Cobre => {
                for dir in 0..32u8 {
                    match self.mdio_leer(r, dir, 1, 2) {
                        Ok(x) if x != 0 && x != 0xffff => {
                            self.phy = Some(dir);
                            diario.anotar(format!("PHY de cobre en la dirección {dir}, identificador {x:#06x}"));
                            break;
                        }
                        _ => {}
                    }
                }
                if self.phy.is_none() {
                    diario.avisar("no se encontró el PHY de cobre por MDIO: el enlace queda como lo dejó el firmware");
                }
            }
            _ => {}
        }
    }

    // --- semáforos ---------------------------------------------------------

    fn swsm(&self) -> usize {
        if self.gen_ == Generacion::X550emA { 0x15f70 } else { 0x10140 }
    }

    fn sync(&self) -> usize {
        if self.gen_ == Generacion::X550emA { 0x15f78 } else { 0x10160 }
    }

    /// El semáforo que protege SW_FW_SYNC.
    fn tomar_guarda(&self, r: &Registros) -> Result<(), Fallo> {
        let swsm = self.swsm();
        if !espera::hasta(100_000, || r.leer32(swsm) & 1 == 0) {
            // Quien lo tenía no lo soltó.
            r.cambiar32(swsm, 3, 0);
        }
        let listo = if self.gen_ >= Generacion::X540 {
            let sync = self.sync();
            espera::hasta(100_000, || r.leer32(sync) & 0x8000_0000 == 0)
        } else {
            espera::hasta(100_000, || {
                r.cambiar32(swsm, 0, 2);
                r.leer32(swsm) & 2 != 0
            })
        };
        if !listo {
            self.soltar_guarda(r);
            return Err(Fallo::plazo("el semáforo con el firmware (SWSM)"));
        }
        Ok(())
    }

    fn soltar_guarda(&self, r: &Registros) {
        if self.gen_ >= Generacion::X540 {
            r.cambiar32(self.sync(), 0x8000_0000, 0);
            r.cambiar32(self.swsm(), 1, 0);
        } else {
            r.cambiar32(self.swsm(), 3, 0);
        }
        r.asentar(STATUS);
    }

    pub(crate) fn tomar(&self, r: &Registros, mascara: u32) -> Result<(), Fallo> {
        // Solo la EEPROM, los PHY y el MAC tienen un bit gemelo del firmware.
        let firmware = (mascara & 0xf) << 5;
        let mut fallo = None;
        let listo = espera::hasta(1_000_000, || match self.tomar_guarda(r) {
            Err(f) => {
                fallo = Some(f);
                true
            }
            Ok(()) => {
                let valor = r.leer32(self.sync());
                let libre = valor & (mascara | firmware) == 0;
                if libre {
                    r.escribir32(self.sync(), valor | mascara);
                }
                self.soltar_guarda(r);
                libre
            }
        });
        match fallo {
            Some(f) => Err(f),
            None if listo => Ok(()),
            None => Err(Fallo::plazo(&format!("el recurso {mascara:#x} que tiene el firmware (SW_FW_SYNC {:#010x})", r.leer32(self.sync())))),
        }
    }

    pub(crate) fn soltar(&self, r: &Registros, mascara: u32) {
        if self.tomar_guarda(r).is_ok() {
            r.cambiar32(self.sync(), mascara, 0);
            self.soltar_guarda(r);
        }
    }

    fn sem_phy(&self) -> u32 {
        if self.id == 0x15ac { SEM_I2C_COMPARTIDO } else { SEM_PHY0 << u32::from(self.puerto & 1) }
    }

    // --- EEPROM ------------------------------------------------------------

    pub fn eeprom(&self, r: &Registros, palabra: u16) -> Result<u16, Fallo> {
        if palabra > 0x3fff {
            return Err(Fallo::nuevo(Causa::Argumento, format!("la palabra {palabra:#x} de la EEPROM no se alcanza por EERD")));
        }
        r.escribir32(EERD, u32::from(palabra) << 2 | 1);
        let x = espera::bits("leer la EEPROM (EERD)", 200_000, 2, 2, || r.leer32(EERD))?;
        Ok((x >> 16) as u16)
    }

    // --- I²C por programa --------------------------------------------------

    /// (registro, reloj entrada, reloj salida, dato entrada, dato salida,
    /// apagar salida de dato, apagar salida de reloj, modo por programa)
    fn i2c_bits(&self) -> (usize, u32, u32, u32, u32, u32, u32, u32) {
        if self.gen_ >= Generacion::X550 {
            (0x15f5c, 0x4000, 0x200, 0x1000, 0x400, 0x800, 0x2000, 0x100)
        } else {
            (0x28, 0x1, 0x2, 0x4, 0x8, 0, 0, 0)
        }
    }

    fn i2c_poner(&self, r: &Registros, x: u32) {
        r.escribir32(self.i2c_bits().0, x);
        r.asentar(STATUS);
    }

    fn i2c_dato(&self, r: &Registros, uno: bool) {
        let (reg, _, _, _, salida, oe, ..) = self.i2c_bits();
        let mut x = r.leer32(reg) & !oe;
        x = if uno { x | salida } else { x & !salida };
        self.i2c_poner(r, x);
        espera::pausa_us(3);
    }

    fn i2c_reloj(&self, r: &Registros, alto: bool) {
        let (reg, entrada, salida, .., oe_reloj, _) = self.i2c_bits();
        let x = r.leer32(reg);
        if alto {
            let x = (x | salida) & !oe_reloj;
            // El módulo puede estirar el reloj.
            for _ in 0..500 {
                self.i2c_poner(r, x);
                espera::pausa_us(1);
                if r.leer32(reg) & entrada != 0 {
                    break;
                }
            }
            espera::pausa_us(4);
        } else {
            self.i2c_poner(r, x & !salida);
            espera::pausa_us(5);
        }
    }

    fn i2c_inicio(&self, r: &Registros) {
        let (reg, .., bb) = self.i2c_bits();
        r.cambiar32(reg, 0, bb);
        self.i2c_dato(r, true);
        self.i2c_reloj(r, true);
        espera::pausa_us(5);
        self.i2c_dato(r, false);
        espera::pausa_us(4);
        self.i2c_reloj(r, false);
    }

    fn i2c_fin(&self, r: &Registros) {
        let (reg, .., oe, oe_reloj, bb) = self.i2c_bits();
        self.i2c_dato(r, false);
        self.i2c_reloj(r, true);
        self.i2c_dato(r, true);
        espera::pausa_us(5);
        if bb != 0 {
            r.cambiar32(reg, bb, oe | oe_reloj);
        }
    }

    /// Lee un bit con la línea de datos suelta.
    fn i2c_leer_bit(&self, r: &Registros) -> bool {
        let (reg, _, _, entrada, salida, oe, ..) = self.i2c_bits();
        r.cambiar32(reg, 0, salida | oe);
        r.asentar(STATUS);
        self.i2c_reloj(r, true);
        let uno = r.leer32(reg) & entrada != 0;
        self.i2c_reloj(r, false);
        uno
    }

    /// `true` si el módulo contestó (ACK).
    fn i2c_enviar(&self, r: &Registros, byte: u8) -> bool {
        for i in (0..8).rev() {
            self.i2c_dato(r, byte >> i & 1 != 0);
            self.i2c_reloj(r, true);
            self.i2c_reloj(r, false);
        }
        !self.i2c_leer_bit(r)
    }

    /// Recibe un byte y contesta con el bit `no_mas`.
    fn i2c_recibir(&self, r: &Registros, no_mas: bool) -> u8 {
        let mut x = 0u8;
        for _ in 0..8 {
            x = x << 1 | u8::from(self.i2c_leer_bit(r));
        }
        self.i2c_dato(r, no_mas);
        self.i2c_reloj(r, true);
        self.i2c_reloj(r, false);
        x
    }

    pub(crate) fn i2c_byte_leer(&self, r: &Registros, dispositivo: u8, byte: u8) -> Option<u8> {
        self.i2c_inicio(r);
        if !self.i2c_enviar(r, dispositivo) || !self.i2c_enviar(r, byte) {
            return None;
        }
        self.i2c_inicio(r);
        if !self.i2c_enviar(r, dispositivo | 1) {
            return None;
        }
        // NACK: no se piden más.
        let x = self.i2c_recibir(r, true);
        self.i2c_fin(r);
        Some(x)
    }

    pub(crate) fn i2c_byte_escribir(&self, r: &Registros, dispositivo: u8, byte: u8, valor: u8) -> bool {
        self.i2c_inicio(r);
        let bien = self.i2c_enviar(r, dispositivo) && self.i2c_enviar(r, byte) && self.i2c_enviar(r, valor);
        self.i2c_fin(r);
        bien
    }

    /// Lectura de 16 bits con dirección de 15 bits y suma (CS4227).
    pub(crate) fn i2c_combinado_leer(&self, r: &Registros, dispositivo: u8, registro: u16) -> Option<u16> {
        let alto = (registro >> 7) as u8 & 0xfe | 1;
        let suma = !suma_i2c(alto, registro as u8);
        self.i2c_inicio(r);
        for b in [dispositivo, alto, registro as u8, suma] {
            if !self.i2c_enviar(r, b) {
                self.i2c_fin(r);
                return None;
            }
        }
        self.i2c_inicio(r);
        if !self.i2c_enviar(r, dispositivo | 1) {
            self.i2c_fin(r);
            return None;
        }
        let a = self.i2c_recibir(r, false);
        let b = self.i2c_recibir(r, false);
        // La suma, que se contesta también a 0.
        self.i2c_recibir(r, false);
        self.i2c_fin(r);
        Some(u16::from(a) << 8 | u16::from(b))
    }

    pub(crate) fn i2c_combinado_escribir(&self, r: &Registros, dispositivo: u8, registro: u16, valor: u16) -> bool {
        let alto = (registro >> 7) as u8 & 0xfe;
        let [va, vb] = valor.to_be_bytes();
        let suma = !suma_i2c(suma_i2c(suma_i2c(alto, registro as u8), va), vb);
        self.i2c_inicio(r);
        let bien = [dispositivo, alto, registro as u8, va, vb, suma].iter().all(|&b| self.i2c_enviar(r, b));
        self.i2c_fin(r);
        bien
    }

    /// Un byte de la memoria del módulo (dirección 0xA0) a través del PHY del
    /// 82598.
    fn modulo_leer_nl(&self, r: &Registros, phy: u8, byte: u8) -> Option<u8> {
        self.mdio_escribir(r, phy, 1, 0xc30a, 0xa000 | u16::from(byte) | 0x100).ok()?;
        for _ in 0..100 {
            match self.mdio_leer(r, phy, 1, 0xc30c).ok()? & 0x3 {
                0x3 => espera::pausa_ms(10),
                0x1 => return self.mdio_leer(r, phy, 1, 0xc30b).ok().map(|x| (x >> 8) as u8),
                _ => break,
            }
        }
        None
    }

    /// Un byte de la memoria del módulo (dirección 0xA0).
    fn modulo_leer(&self, r: &Registros, byte: u8) -> Option<u8> {
        if self.gen_ == Generacion::E82598 {
            return self.modulo_leer_nl(r, self.nl?, byte);
        }
        if self.medio == Medio::Qsfp && !self.pedir_bus_qsfp(r) {
            return None;
        }
        self.tomar(r, self.sem_phy()).ok()?;
        let mut hallado = None;
        for _ in 0..3 {
            hallado = self.i2c_byte_leer(r, 0xa0, byte);
            if hallado.is_some() {
                break;
            }
            // Deja libre el bus: nueve relojes y una condición de fin.
            self.i2c_inicio(r);
            self.i2c_dato(r, true);
            for _ in 0..9 {
                self.i2c_reloj(r, true);
                self.i2c_reloj(r, false);
            }
            self.i2c_inicio(r);
            self.i2c_fin(r);
        }
        self.soltar(r, self.sem_phy());
        if self.medio == Medio::Qsfp {
            r.cambiar32(ESDP, 0x1, 0);
        }
        hallado
    }

    fn pedir_bus_qsfp(&self, r: &Registros) -> bool {
        r.cambiar32(ESDP, 0, 0x1);
        r.asentar(STATUS);
        let concedido = espera::hasta(1_000_000, || r.leer32(ESDP) & 0x2 != 0);
        if !concedido {
            r.cambiar32(ESDP, 0x1, 0);
        }
        concedido
    }

    /// Pide al módulo de dos velocidades que filtre para la elegida (bit 3 de
    /// los bytes 0x6E y 0x76 de su página de diagnóstico).
    fn velocidad_del_modulo(&self, r: &Registros, que: u32) {
        if self.tomar(r, self.sem_phy()).is_err() {
            return;
        }
        let rs = if que == v::G10 { 0x8 } else { 0 };
        for byte in [0x6e, 0x76] {
            if let Some(x) = self.i2c_byte_leer(r, 0xa2, byte) {
                self.i2c_byte_escribir(r, 0xa2, byte, x & !0x8 | rs);
            }
        }
        self.soltar(r, self.sem_phy());
    }

    // --- módulos SFP+ (82599) ----------------------------------------------

    fn identificar_modulo(&mut self, r: &Registros, diario: &mut Diario) {
        self.modulo = None;
        let esperado = self.identificador();
        match self.modulo_leer(r, 0) {
            Some(x) if x == esperado => {}
            Some(x) => {
                diario.avisar(format!("el módulo puesto no es el de este puerto (identificador {x:#04x})"));
                return;
            }
            None => {
                diario.anotar("no hay módulo (no contesta por I²C)");
                return;
            }
        }
        if self.medio == Medio::Qsfp {
            self.identificar_qsfp(r, diario);
            return;
        }
        let leer = |b: u8| self.modulo_leer(r, b).unwrap_or(0);
        let (c1, c10, cable) = (leer(6), leer(3), leer(8));
        let nucleo = u16::from(self.puerto & 1);
        let (base, velocidades, nombre) = if cable & 0x4 != 0 {
            (3, v::G10, "de cobre pasivo")
        } else if cable & 0x8 != 0 {
            if leer(0x3c) & 0x4 == 0 {
                diario.avisar("cable activo sin limitación: el 82599 no lo admite");
                return;
            }
            (7, v::G10, "de cobre activo")
        } else if c10 & 0x30 != 0 {
            let doble = (c1 & 1 != 0 && c10 & 0x10 != 0) || (c1 & 2 != 0 && c10 & 0x20 != 0);
            (5, if doble { v::G10 | v::G1 } else { v::G10 }, if c10 & 0x10 != 0 { "SR" } else { "LR" })
        } else if c1 & 0x8 != 0 {
            (9, v::G1, "1000BASE-T")
        } else if c1 & 0x1 != 0 {
            (11, v::G1, "1000BASE-SX")
        } else if c1 & 0x2 != 0 {
            (13, v::G1, "1000BASE-LX")
        } else if c1 & 0x10 != 0 {
            (15, v::G1, "1000BASE-LHA")
        } else {
            diario.avisar(format!("módulo SFP+ de clase desconocida (10G {c10:#04x}, 1G {c1:#04x})"));
            return;
        };
        // La NVM puede exigir módulos de Intel para 10G ópticos.
        if base == 5 && self.gen_ == Generacion::E82599 {
            let oui = [leer(0x25), leer(0x26), leer(0x27)];
            let cualquiera = self.eeprom(r, 0x2c).is_ok_and(|c| c & 1 != 0);
            if !cualquiera && oui != [0x00, 0x1b, 0x21] {
                diario.avisar(format!(
                    "la NVM de la tarjeta solo admite módulos 10G de Intel y este es de {:02x}{:02x}{:02x}: no se usa",
                    oui[0], oui[1], oui[2]
                ));
                return;
            }
        }
        if base == 9 && self.x550em() {
            diario.avisar("el X552 y el X553 no admiten módulos 1000BASE-T");
            return;
        }
        if base == 3 && self.gen_ == Generacion::E82598 && self.id == 0x10e1 {
            diario.avisar("esta tarjeta no admite cable de cobre pasivo");
            return;
        }
        self.poner_modulo(r, Modulo { tipo: base + nucleo, velocidades }, nombre, diario);
    }

    fn identificador(&self) -> u8 {
        if self.medio == Medio::Qsfp { 0x0d } else { 0x3 }
    }

    fn poner_modulo(&mut self, r: &Registros, m: Modulo, nombre: &'static str, diario: &mut Diario) {
        self.modulo = Some(m);
        self.nombre_modulo = nombre;
        diario.anotar(format!("módulo {nombre}"));
        // En X552 y X553 no hay secuencia: se programa al configurar el enlace.
        if !self.x550em()
            && let Err(f) = self.iniciar_modulo(r)
        {
            diario.avisar(format!("no se pudo preparar el módulo: {}", f.texto));
        }
    }

    fn identificar_qsfp(&mut self, r: &Registros, diario: &mut Diario) {
        let leer = |b: u8| self.modulo_leer(r, b).unwrap_or(0);
        let (c10, c1) = (leer(0x83), leer(0x86));
        let nucleo = u16::from(self.puerto & 1);
        // Cable activo sin decirlo: conector no separable, con largo y
        // transmisor VCSEL de 850 nm.
        let activo = c10 & 0x1 != 0 || (leer(0x82) == 0x23 && leer(0x92) > 0 && leer(0x93) >> 4 == 0);
        let (base, velocidades, nombre) = if c10 & 0x8 != 0 {
            (3, v::G10, "de cobre pasivo")
        } else if c10 & 0x30 != 0 {
            (5, if c1 & 0x3 != 0 { v::G10 | v::G1 } else { v::G10 }, "óptico")
        } else if activo {
            (7, v::G10, "de cable activo")
        } else {
            diario.avisar(format!("módulo QSFP+ de clase desconocida (10G {c10:#04x})"));
            return;
        };
        if base == 5 {
            let oui = [leer(0xa5), leer(0xa6), leer(0xa7)];
            let cualquiera = self.eeprom(r, 0x2c).is_ok_and(|c| c & 1 != 0);
            if !cualquiera && oui != [0x00, 0x1b, 0x21] {
                diario.avisar("la NVM de la tarjeta solo admite módulos 10G de Intel y este no lo es");
                return;
            }
        }
        self.poner_modulo(r, Modulo { tipo: base + nucleo, velocidades }, nombre, diario);
    }

    /// Carga en el PHY del MAC la secuencia que la NVM tiene para este módulo.
    fn iniciar_modulo(&mut self, r: &Registros) -> Result<(), Fallo> {
        let Some(m) = self.modulo else { return Ok(()) };
        // Los cables activos y los de 1G se preparan como SR/LR.
        let nucleo = m.tipo.wrapping_sub(3) & 1;
        let tipo = if m.tipo <= 4 { m.tipo } else { 5 + nucleo };
        let mut lista = self.eeprom(r, 0x2b)?;
        if lista == 0 || lista == 0xffff {
            return Err(Fallo::protocolo("la NVM no trae secuencias de módulo"));
        }
        lista = lista.wrapping_add(1);
        let mut datos = None;
        for _ in 0..64 {
            let id = self.eeprom(r, lista)?;
            if id == 0xffff {
                break;
            }
            if id == tipo {
                datos = Some(self.eeprom(r, lista.wrapping_add(1))?);
                break;
            }
            lista = lista.wrapping_add(2);
        }
        let mut datos = match datos {
            Some(d) if d != 0 && d != 0xffff => d,
            _ => return Err(Fallo::protocolo(format!("la NVM no tiene la secuencia del módulo de tipo {tipo}"))),
        };
        if self.gen_ == Generacion::E82598 {
            return self.iniciar_nl(r, datos);
        }
        self.tomar(r, SEM_MAC)?;
        let mut resultado = Ok(());
        for _ in 0..1024 {
            datos = datos.wrapping_add(1);
            match self.eeprom(r, datos) {
                Ok(0xffff) => break,
                Ok(x) => {
                    r.escribir32(CORECTL, u32::from(x));
                    r.asentar(STATUS);
                }
                Err(f) => {
                    resultado = Err(f);
                    break;
                }
            }
        }
        self.soltar(r, SEM_MAC);
        resultado?;
        espera::pausa_ms(20);
        let autoc = self.autoc_nvm.unwrap_or_else(|| r.leer32(AUTOC));
        self.autoc(r, autoc & !AUTOC_LMS | LMS_10G_SERIE)
    }

    /// La secuencia del 82598: órdenes de la NVM para el PHY NetLogic.
    fn iniciar_nl(&mut self, r: &Registros, mut datos: u16) -> Result<(), Fallo> {
        let Some(phy) = self.nl else { return Err(Fallo::protocolo("no hay PHY de módulos")) };
        let x = self.mdio_leer(r, phy, 4, 0)?;
        self.mdio_escribir(r, phy, 4, 0, x | 0x8000)?;
        for _ in 0..100 {
            if self.mdio_leer(r, phy, 4, 0)? & 0x8000 == 0 {
                break;
            }
            espera::pausa_ms(10);
        }
        // La primera palabra es la suma del bloque.
        datos = datos.wrapping_add(1);
        for _ in 0..1024 {
            let orden = self.eeprom(r, datos)?;
            let (control, n) = (orden >> 12, orden & 0x0fff);
            datos = datos.wrapping_add(1);
            match control {
                // Espera en ms.
                0 => espera::pausa_ms(u64::from(n)),
                // Datos: registro inicial y `n` palabras.
                1 => {
                    let mut registro = self.eeprom(r, datos)?;
                    datos = datos.wrapping_add(1);
                    for _ in 0..n {
                        let x = self.eeprom(r, datos)?;
                        self.mdio_escribir(r, phy, 1, registro, x)?;
                        datos = datos.wrapping_add(1);
                        registro = registro.wrapping_add(1);
                    }
                }
                0xf if n == 0x0fff => return Ok(()),
                0xf if n == 0 => {}
                _ => return Err(Fallo::protocolo(format!("orden {orden:#06x} desconocida en la secuencia del PHY"))),
            }
        }
        Err(Fallo::protocolo("la secuencia del PHY no termina"))
    }

    /// Escribe AUTOC y reinicia su tubería cambiando un momento el modo.
    fn autoc(&self, r: &Registros, valor: u32) -> Result<(), Fallo> {
        self.tomar(r, SEM_MAC)?;
        r.cambiar32(AUTOC2, AUTOC2_APAGADO, 0);
        let valor = valor | AUTOC_AN_REINICIAR;
        r.escribir32(AUTOC, valor ^ (0x4 << 13));
        let listo = espera::hasta(40_000, || r.leer32(ANLP1) & 0x000f_0000 != 0);
        r.escribir32(AUTOC, valor);
        r.asentar(STATUS);
        self.soltar(r, SEM_MAC);
        if listo { Ok(()) } else { Err(Fallo::plazo("que arranque la autonegociación tras cambiar AUTOC (ANLP1)")) }
    }

    /// El MAC del 82599 a la velocidad `que` en fibra.
    fn fibra(&mut self, r: &Registros, que: u32) -> Result<(), Fallo> {
        self.intento = que;
        // SDP5 elige la velocidad del transceptor.
        let esdp = r.leer32(ESDP) | 0x2000;
        r.escribir32(ESDP, if que == v::G10 { esdp | 0x20 } else { esdp & !0x20 });
        r.asentar(STATUS);
        espera::pausa_ms(40);
        let actual = r.leer32(AUTOC);
        let serie = r.leer32(AUTOC2) & AUTOC2_10G_SERIE;
        let modo = actual & AUTOC_LMS;
        let sfi_1g = actual & AUTOC_1G_PMA == 0;
        let mut nuevo = actual;
        if sfi_1g && (modo == LMS_1G_SIN_AN || modo == LMS_1G_AN) {
            if que == v::G10 && serie == AUTOC2_SFI {
                nuevo = actual & !AUTOC_LMS | LMS_10G_SERIE;
            }
        } else if serie == AUTOC2_SFI && modo == LMS_10G_SERIE && que == v::G1 && sfi_1g {
            nuevo = actual & !AUTOC_LMS | LMS_1G_AN;
        }
        if nuevo != actual {
            self.autoc(r, nuevo)?;
        }
        // Un parpadeo del láser para que el otro extremo vuelva a negociar.
        if que == v::G10 || que == v::G1 {
            r.cambiar32(ESDP, 0, 0x8 | 0x800);
            r.asentar(STATUS);
            espera::pausa_us(100);
            r.cambiar32(ESDP, 0x8, 0x800);
            r.asentar(STATUS);
        }
        Ok(())
    }

    /// Placa (backplane) del 82599: qué anunciar en la autonegociación.
    fn placa(&self, r: &Registros, pedidas: u32) -> Result<(), Fallo> {
        let original = self.autoc_nvm.unwrap_or_else(|| r.leer32(AUTOC));
        let actual = r.leer32(AUTOC);
        let modo = actual & AUTOC_LMS;
        if modo != LMS_KX4_KX_KR && modo != LMS_KX4_KX_KR_1G_AN && modo != LMS_KX4_KX_KR_SGMII {
            return Ok(());
        }
        let mut nuevo = actual & !(AUTOC_KX4 | AUTOC_KX | AUTOC_KR);
        if pedidas & v::G10 != 0 {
            nuevo |= original & (AUTOC_KX4 | AUTOC_KR);
        }
        if pedidas & v::G1 != 0 {
            nuevo |= AUTOC_KX;
        }
        if nuevo == actual { Ok(()) } else { self.autoc(r, nuevo) }
    }

    /// Fibra de X552 y X553: PHY interno y retemporizador según el módulo.
    fn fibra_x550(&mut self, r: &Registros, que: u32) -> Result<(), Fallo> {
        let Some(m) = self.modulo else { return Ok(()) };
        self.intento = que;
        let lineal = m.tipo == 3 || m.tipo == 4;
        if m.velocidades == v::G10 | v::G1 {
            self.velocidad_del_modulo(r, que);
        }
        if self.id == 0x15c4 {
            self.sfi(r, que, lineal)
        } else {
            self.kr(r, que)?;
            self.cs4227_modo(r, lineal)
        }
    }

    // --- PHY de cobre por MDIO (cláusula 45) -------------------------------

    fn mdio(&self, r: &Registros, orden: u32) -> Result<(), Fallo> {
        r.escribir32(MSCA, orden | 0x4000_0000);
        if !espera::hasta(10_000, || r.leer32(MSCA) & 0x4000_0000 == 0) {
            return Err(Fallo::plazo(&format!("una orden MDIO (MSCA {:#010x})", r.leer32(MSCA))));
        }
        Ok(())
    }

    fn tomar_mdio(&self, r: &Registros) -> Result<(), Fallo> {
        self.tomar(r, self.sem_phy())?;
        if self.mdio_con_testigo()
            && let Err(f) = self.testigo(r, true)
        {
            self.soltar(r, self.sem_phy());
            return Err(f);
        }
        Ok(())
    }

    fn soltar_mdio(&self, r: &Registros) {
        if self.mdio_con_testigo() {
            let _ = self.testigo(r, false);
        }
        self.soltar(r, self.sem_phy());
    }

    pub(crate) fn mdio_leer(&self, r: &Registros, phy: u8, aparato: u32, registro: u16) -> Result<u16, Fallo> {
        let base = u32::from(registro) | aparato << 16 | u32::from(phy) << 21;
        self.tomar_mdio(r)?;
        let x = self
            .mdio(r, base)
            .and_then(|()| self.mdio(r, base | 0x0c00_0000))
            .map(|()| (r.leer32(MSRWD) >> 16) as u16);
        self.soltar_mdio(r);
        x
    }

    pub(crate) fn mdio_escribir(&self, r: &Registros, phy: u8, aparato: u32, registro: u16, valor: u16) -> Result<(), Fallo> {
        let base = u32::from(registro) | aparato << 16 | u32::from(phy) << 21;
        self.tomar_mdio(r)?;
        r.escribir32(MSRWD, u32::from(valor));
        let x = self.mdio(r, base).and_then(|()| self.mdio(r, base | 0x0400_0000));
        self.soltar_mdio(r);
        x
    }

    /// Anuncia en el PHY de 10GBASE-T las velocidades pedidas y vuelve a negociar.
    fn cobre(&self, r: &Registros, pedidas: u32) -> Result<(), Fallo> {
        let Some(phy) = self.phy else { return Err(Fallo::no_soportado("negociar sin PHY reconocido")) };
        let an = 7;
        let ajustar = |registro: u16, quitar: u16, poner: u16| -> Result<(), Fallo> {
            let x = self.mdio_leer(r, phy, an, registro)?;
            self.mdio_escribir(r, phy, an, registro, x & !quitar | poner)
        };
        let si = |bit: u32, valor: u16| if pedidas & bit != 0 { valor } else { 0 };
        ajustar(0x20, 0x1000, si(v::G10, 0x1000))?;
        let (mut quitar, mut poner) = (0x8000, si(v::G1, 0x8000));
        if self.gen_ == Generacion::X550 {
            quitar |= 0x0c00;
            poner |= si(v::G5, 0x0800) | si(v::G2_5, 0x0400);
        }
        ajustar(0xc400, quitar, poner)?;
        ajustar(0x10, 0x0180, si(v::M100, 0x0100))?;
        ajustar(0x0, 0, 0x200)
    }

    /// Los dos bits de pausa del registro de anuncio del PHY de cobre.
    pub(crate) fn anunciar_pausas_cobre(&self, r: &Registros) {
        if let Some(phy) = self.phy
            && let Ok(x) = self.mdio_leer(r, phy, 7, 0x10)
        {
            let _ = self.mdio_escribir(r, phy, 7, 0x10, x | 0x0c00);
        }
    }

    /// (lo anunciado, lo que anuncia el otro extremo).
    pub(crate) fn pausas_cobre(&self, r: &Registros) -> Option<(u32, u32)> {
        let phy = self.phy?;
        let mio = self.mdio_leer(r, phy, 7, 0x10).ok()?;
        let suyo = self.mdio_leer(r, phy, 7, 0x13).ok()?;
        (mio != 0 && suyo != 0).then_some((u32::from(mio), u32::from(suyo)))
    }

    // --- lo común ----------------------------------------------------------

    pub fn configurar(&mut self, r: &Registros, como: Negociar, diario: &mut Diario) -> Result<(), Fallo> {
        let posibles = self.velocidades();
        let pedidas = match como {
            Negociar::Todo => posibles,
            Negociar::Solo(x) => x & posibles,
            // En fibra «fijo» es elegir la velocidad del módulo.
            Negociar::Fijo(10_000, true) if self.con_modulo() => v::G10 & posibles,
            Negociar::Fijo(1_000, true) if self.con_modulo() => v::G1 & posibles,
            Negociar::Fijo(..) => return Err(Fallo::no_soportado("fijar la velocidad sin autonegociar")),
        };
        if pedidas == 0 {
            return Err(Fallo::nuevo(Causa::Argumento, "ninguna de las velocidades pedidas la admite este puerto"));
        }
        let todas = como == Negociar::Todo;
        let primera = if pedidas & v::G10 != 0 { v::G10 } else { v::G1 };
        let resultado = match (self.medio, self.gen_) {
            (Medio::Fibra | Medio::Qsfp, Generacion::E82599) if self.modulo.is_some() => self.fibra(r, primera),
            (Medio::Fibra, _) if self.x550em() && self.modulo.is_some() => self.fibra_x550(r, primera),
            (Medio::Placa, Generacion::E82599) => self.placa(r, pedidas),
            (Medio::Placa, _) if matches!(self.id, 0x15ab | 0x15c2 | 0x15c3) => self.kr(r, pedidas),
            (Medio::Sgmii, _) if todas => self.sgmii(r, false),
            (Medio::Cobre, _) if self.phy_por_firmware() => self.enlazar_phy_fw(r, pedidas),
            (Medio::Cobre, _) if self.phy.is_some() => self.cobre(r, pedidas),
            _ if todas => Ok(()),
            _ => Err(Fallo::no_soportado("elegir la velocidad en este modelo")),
        };
        match resultado {
            Ok(()) => {
                self.pedida = como;
                Ok(())
            }
            // Al arrancar, un fallo del enlace no impide usar la tarjeta cuando vuelva.
            Err(f) if como == Negociar::Todo => {
                diario.avisar(format!("configurar el enlace: {}", f.texto));
                Ok(())
            }
            Err(f) => Err(f),
        }
    }

    pub fn estado(&self, r: &Registros) -> EstadoEnlace {
        let l = r.leer32(LINKS);
        if l == u32::MAX || l & 0x4000_0000 == 0 || (self.con_modulo() && self.modulo.is_none() && self.gen_ != Generacion::E82598) {
            return EstadoEnlace::default();
        }
        let velocidad = if self.gen_ == Generacion::E82598 {
            if l & 0x2000_0000 != 0 { 10_000 } else { 1_000 }
        } else {
            let rara = l & 0x0800_0000 != 0;
            match l >> 28 & 3 {
                3 if rara && self.gen_ >= Generacion::X550 => 2_500,
                3 => 10_000,
                2 => 1_000,
                1 if rara && self.gen_ == Generacion::X550 => 5_000,
                1 => 100,
                _ if matches!(self.id, 0x15e4 | 0x15e5) => 10,
                _ => 0,
            }
        };
        EstadoEnlace { arriba: true, velocidad, duplex: 2 }
    }

    /// Cada segundo: en fibra, reconocer un módulo que se haya puesto o cambiado
    /// y probar la otra velocidad mientras no haya enlace.
    pub fn periodico(&mut self, r: &Registros, diario: &mut Diario) {
        if !self.con_modulo() || (self.gen_ == Generacion::E82598 && self.nl.is_none()) {
            return;
        }
        if r.leer32(LINKS) & 0x4000_0000 != 0 && self.modulo.is_some() {
            self.sin_enlace = 0;
            return;
        }
        self.sin_enlace = self.sin_enlace.wrapping_add(1);
        if self.sin_enlace % 5 != 3 {
            return;
        }
        let antes = self.modulo;
        // Se mira en silencio si el módulo sigue siendo el mismo.
        let presente = self.modulo_leer(r, 0) == Some(self.identificador());
        if !presente {
            self.modulo = None;
            return;
        }
        if antes.is_none() {
            self.identificar_modulo(r, diario);
            let _ = self.configurar(r, self.pedida, diario);
            return;
        }
        let dos = v::G10 | v::G1;
        if self.velocidades() & dos == dos && matches!(self.pedida, Negociar::Todo | Negociar::Solo(_)) {
            let otra = if self.intento == v::G10 { v::G1 } else { v::G10 };
            if matches!(self.pedida, Negociar::Solo(x) if x & otra == 0) {
                return;
            }
            let probado = if self.x550em() { self.fibra_x550(r, otra) } else { self.fibra(r, otra) };
            if let Err(f) = probado {
                diario.anotar(format!("al probar la otra velocidad: {}", f.texto));
            }
        }
    }
}

/// Suma en complemento a uno de dos bytes (órdenes combinadas del I²C).
fn suma_i2c(a: u8, b: u8) -> u8 {
    let s = u16::from(a) + u16::from(b);
    ((s & 0xff) + (s >> 8)) as u8
}
