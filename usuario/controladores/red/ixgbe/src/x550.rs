//! Lo propio de X552 y X553: el canal lateral IOSF hacia su PHY interno (KR,
//! SGMII y SFI), el interfaz con el firmware (testigo del MDIO compartido y el
//! PHY que él gobierna) y el retemporizador CS4227 de las tarjetas SFP+.

use alloc::format;

use controlador::familias::red::velocidades as v;
use controlador::modulo::Diario;
use controlador::pci::Registros;
use controlador::{Fallo, espera};

use crate::chip::ESDP;
use crate::enlace::Enlace;

const IOSF_ORDEN: usize = 0x11144;
const IOSF_DATO: usize = 0x11148;
const IOSF_OCUPADO: u32 = 1 << 31;
const IOSF_RESPUESTA: u32 = 0x3 << 18;
/// Ocupa los dos semáforos de PHY mientras usa el canal lateral.
const SEM_IOSF: u32 = 0x6;
const NW_MNG_IF_SEL: usize = 0x11178;

// Registros del PHY interno (KR), uno por puerto.
const LINK_CTRL_1: [u32; 2] = [0x420c, 0x820c];
const ST20: [u32; 2] = [0x5054, 0x9054];
const SGMII_CTRL: [u32; 2] = [0x42a0, 0x82a0];

const LC_VELOCIDAD: u32 = 0x7 << 8;
const LC_1G: u32 = 2 << 8;
const LC_AN_SGMII: u32 = 1 << 12;
const LC_AN_37: u32 = 1 << 13;
const LC_KX: u32 = 1 << 16;
const LC_KR: u32 = 1 << 18;
const LC_AN: u32 = 1 << 29;
const LC_AN_REINICIAR: u32 = 1 << 31;

const ST20_SFI: u32 = 0x3 << 20;
const ST20_SFI_SR: u32 = 1 << 20;
const ST20_SGMII: u32 = 1 << 25;
const ST20_AN37: u32 = 1 << 26;
const ST20_AN: u32 = 1 << 27;
const ST20_VELOCIDAD: u32 = 0x7 << 28;
const ST20_1G: u32 = 0x2 << 28;
const ST20_10G: u32 = 0x3 << 28;
const ST20_POR_AN: u32 = 0x4 << 28;
const ST20_AN_AL_FIRMWARE: u32 = 1 << 31;
const SGMII_FIJAR_100: u32 = 1 << 12;
const SGMII_FIJAR_10: u32 = 1 << 19;

// Interfaz con el firmware.
const HICR: usize = 0x15f00;
const FWSTS: usize = 0x15f0c;
const FLEX_MNG: usize = 0x15800;
const HICR_EN: u32 = 0x01;
const HICR_C: u32 = 0x02;
const HICR_SV: u32 = 0x04;
const SEM_SW_MNG: u32 = 0x400;
const FW_BIEN: u8 = 0x1;
const FW_REINTENTAR: u8 = 0x80;

/// Actividades del PHY que gobierna el firmware.
const ACT_INICIAR: u16 = 1;
const ACT_ENLAZAR: u16 = 2;
const ACT_INFORMACION: u16 = 7;
/// (bit del firmware, velocidad).
const VELOCIDADES_FW: [(u32, u32); 6] =
    [(0x01, v::M10), (0x02, v::M100), (0x04, v::G1), (0x08, v::G2_5), (0x10, v::G5), (0x20, v::G10)];

// El retemporizador CS4227 y el expansor de puertos que lo reinicia.
const CS4227: u8 = 0xbe;
const EXPANSOR: u8 = 0xe0;
const CS_BORRADOR: u16 = 0x2;
const CS_SKU: u16 = 0x19f;
const CS_CUADRUPLE: u16 = 0x10;
const CS_FUSIBLES: u16 = 0x181;
const CS_LINEA_EDC: u16 = 0x12b0;
const CS_EEPROM: u16 = 0x5001;
const CS_PENDIENTE: u16 = 0x1357;
const CS_HECHO: u16 = 0x5aa5;
const EDC_CX1: u16 = 0x2;
const EDC_SR: u16 = 0x4;
/// Los dos PHY y los dos I²C: el bus del CS4227 lo comparten los puertos.
pub const SEM_I2C_COMPARTIDO: u32 = 0x1806;

impl Enlace {
    fn puerto_i(&self) -> usize {
        usize::from(self.puerto & 1)
    }

    // --- IOSF ----------------------------------------------------------------

    fn iosf_libre(&self, r: &Registros) -> Result<u32, Fallo> {
        if !espera::hasta(100_000, || r.leer32(IOSF_ORDEN) & IOSF_OCUPADO == 0) {
            return Err(Fallo::plazo("el canal lateral IOSF"));
        }
        Ok(r.leer32(IOSF_ORDEN))
    }

    fn iosf(&self, r: &Registros, registro: u32, escribir: Option<u32>) -> Result<u32, Fallo> {
        self.tomar(r, SEM_IOSF)?;
        let hecho = (|| {
            self.iosf_libre(r)?;
            // Dirección del registro y destino 0, el PHY KR.
            r.escribir32(IOSF_ORDEN, registro);
            if let Some(x) = escribir {
                r.escribir32(IOSF_DATO, x);
            }
            let estado = self.iosf_libre(r)?;
            if estado & IOSF_RESPUESTA != 0 {
                return Err(Fallo::protocolo(format!("IOSF rechazó el registro {registro:#x} ({estado:#010x})")));
            }
            Ok(r.leer32(IOSF_DATO))
        })();
        self.soltar(r, SEM_IOSF);
        hecho
    }

    fn iosf_cambiar(&self, r: &Registros, registro: u32, quitar: u32, poner: u32) -> Result<(), Fallo> {
        let x = self.iosf(r, registro, None)?;
        self.iosf(r, registro, Some(x & !quitar | poner))?;
        Ok(())
    }

    fn reiniciar_an_interno(&self, r: &Registros) -> Result<(), Fallo> {
        self.iosf_cambiar(r, LINK_CTRL_1[self.puerto_i()], 0, LC_AN_REINICIAR)?;
        if self.gen_ == crate::chip::Generacion::X550emA {
            // Se avisa al firmware de que se reinició.
            self.iosf_cambiar(r, ST20[self.puerto_i()], 0, ST20_AN_AL_FIRMWARE)?;
        }
        Ok(())
    }

    /// El PHY interno autonegociando KR y KX.
    pub fn kr(&self, r: &Registros, pedidas: u32) -> Result<(), Fallo> {
        let mut anuncia = LC_AN;
        if pedidas & v::G10 != 0 {
            anuncia |= LC_KR;
        }
        if pedidas & v::G1 != 0 {
            anuncia |= LC_KX;
        }
        self.iosf_cambiar(r, LINK_CTRL_1[self.puerto_i()], LC_KR | LC_KX, anuncia)?;
        if self.gen_ == crate::chip::Generacion::X550emA {
            self.iosf_cambiar(r, ST20[self.puerto_i()], ST20_VELOCIDAD | ST20_AN37 | ST20_SGMII, ST20_POR_AN | ST20_AN)?;
        }
        self.reiniciar_an_interno(r)
    }

    /// SGMII hacia un PHY externo. Con `por_firmware` la velocidad la decide la
    /// autonegociación SGMII; si no, el lado interno va a 1G.
    pub fn sgmii(&self, r: &Registros, por_firmware: bool) -> Result<(), Fallo> {
        let p = self.puerto_i();
        let fija = if por_firmware { 0 } else { LC_1G };
        self.iosf_cambiar(r, LINK_CTRL_1[p], LC_AN | LC_VELOCIDAD, LC_AN_SGMII | LC_AN_37 | fija)?;
        let fijar = SGMII_FIJAR_10 | SGMII_FIJAR_100;
        if por_firmware {
            self.iosf_cambiar(r, SGMII_CTRL[p], fijar, 0)?;
        } else {
            self.iosf_cambiar(r, SGMII_CTRL[p], 0, fijar)?;
        }
        let velocidad = if por_firmware { ST20_POR_AN } else { ST20_1G };
        self.iosf_cambiar(r, ST20[p], ST20_VELOCIDAD | ST20_AN, velocidad | ST20_SGMII | ST20_AN37)?;
        self.reiniciar_an_interno(r)
    }

    /// SFI directo del PHY interno a la jaula SFP+, sin autonegociar (X553 sin
    /// retemporizador).
    pub fn sfi(&self, r: &Registros, velocidad: u32, lineal: bool) -> Result<(), Fallo> {
        let p = self.puerto_i();
        let modo = if lineal { 0 } else { ST20_SFI_SR };
        let fija = if velocidad == v::G10 { ST20_10G } else { ST20_1G };
        self.iosf_cambiar(r, ST20[p], ST20_SFI | ST20_AN | ST20_AN37 | ST20_SGMII | ST20_VELOCIDAD, modo | fija)?;
        self.reiniciar_an_interno(r)
    }

    // --- firmware -----------------------------------------------------------

    /// Manda una orden al firmware y deja en `orden` su respuesta.
    fn al_firmware(&self, r: &Registros, orden: &mut [u32]) -> Result<(), Fallo> {
        self.tomar(r, SEM_SW_MNG)?;
        let hecho = (|| {
            r.cambiar32(FWSTS, 0, 0x200);
            let hicr = r.leer32(HICR);
            if hicr & HICR_EN == 0 {
                return Err(Fallo::no_soportado("el firmware no tiene encendida su interfaz (HICR)"));
            }
            for (i, x) in orden.iter().enumerate() {
                r.escribir32(FLEX_MNG + i * 4, *x);
            }
            r.escribir32(HICR, hicr | HICR_C);
            if !espera::hasta(500_000, || r.leer32(HICR) & HICR_C == 0) {
                return Err(Fallo::plazo("la orden al firmware (HICR)"));
            }
            if r.leer32(HICR) & HICR_SV == 0 {
                return Err(Fallo::protocolo("el firmware no dio estado a la orden"));
            }
            for (i, x) in orden.iter_mut().enumerate() {
                *x = r.leer32(FLEX_MNG + i * 4);
            }
            Ok(())
        })();
        self.soltar(r, SEM_SW_MNG);
        hecho
    }

    /// El testigo del MDIO que comparten los dos puertos del X553.
    pub fn testigo(&self, r: &Registros, tomar: bool) -> Result<(), Fallo> {
        for _ in 0..1000 {
            // Cabecera: orden 0x0A, largo 2, suma 0xFF; puerto y tipo.
            let tipo = u32::from(!tomar);
            let mut o = [0xff00_020a_u32, u32::from(self.puerto) | tipo << 8];
            self.al_firmware(r, &mut o)?;
            match (o[0] >> 16) as u8 {
                FW_BIEN => return Ok(()),
                FW_REINTENTAR => espera::pausa_ms(5),
                x => return Err(Fallo::protocolo(format!("el firmware negó el testigo del PHY ({x:#04x})"))),
            }
        }
        Err(Fallo::plazo("el testigo del PHY"))
    }

    fn actividad_phy(&self, r: &Registros, actividad: u16, datos: &mut [u32; 4]) -> Result<(), Fallo> {
        for _ in 0..50 {
            let mut o = [0u32; 6];
            // Orden 5, largo 20; puerto y actividad; datos en orden de red.
            o[0] = 0xff00_1405;
            o[1] = u32::from(self.puerto) | u32::from(actividad) << 16;
            for (i, d) in datos.iter().enumerate() {
                o[2 + i] = d.to_be();
            }
            self.al_firmware(r, &mut o)?;
            if (o[0] >> 16) as u8 == FW_BIEN {
                for (i, d) in datos.iter_mut().enumerate() {
                    *d = u32::from_be(o[1 + i]);
                }
                return Ok(());
            }
            espera::pausa_us(20);
        }
        Err(Fallo::protocolo(format!("el firmware no hizo la actividad {actividad} del PHY")))
    }

    /// Las velocidades del PHY que gobierna el firmware (1GBASE-T del X553).
    pub fn iniciar_phy_fw(&mut self, r: &Registros) -> Result<(), Fallo> {
        let mut d = [0u32; 4];
        self.actividad_phy(r, ACT_INFORMACION, &mut d)?;
        self.velocidades_fw = VELOCIDADES_FW.iter().filter(|(b, _)| d[0] & b != 0).fold(0u32, |a, (_, f)| a | *f);
        self.actividad_phy(r, ACT_INICIAR, &mut [0u32; 4])
    }

    pub fn enlazar_phy_fw(&self, r: &Registros, pedidas: u32) -> Result<(), Fallo> {
        self.sgmii(r, true)?;
        let mut d = [0u32; 4];
        d[0] = VELOCIDADES_FW.iter().filter(|(_, f)| pedidas & f != 0).fold(0u32, |a, (b, _)| a | *b);
        // Pausas en los dos sentidos, preferir rápido y autonegociar.
        d[0] |= 3 << 16 | 1 << 19 | 1 << 22;
        self.actividad_phy(r, ACT_ENLAZAR, &mut d)?;
        if d[0] == 1 {
            return Err(Fallo::protocolo("el firmware apagó el enlace por temperatura"));
        }
        Ok(())
    }

    // --- CS4227 -------------------------------------------------------------

    /// Los pines que eligen el puerto en el multiplexor del I²C (X552).
    pub fn preparar_multiplexor(&self, r: &Registros) {
        let mut x = r.leer32(ESDP);
        if self.puerto & 1 != 0 {
            x &= !(0x0002_0000 | 0x2);
            x |= 0x200;
        }
        x &= !(0x0001_0000 | 0x100);
        r.escribir32(ESDP, x);
    }

    fn cs_leer(&self, r: &Registros, registro: u16) -> Result<u16, Fallo> {
        self.i2c_combinado_leer(r, CS4227, registro).ok_or_else(|| Fallo::protocolo("el CS4227 no contesta"))
    }

    fn cs_escribir(&self, r: &Registros, registro: u16, valor: u16) -> Result<(), Fallo> {
        if self.i2c_combinado_escribir(r, CS4227, registro, valor) { Ok(()) } else { Err(Fallo::protocolo("el CS4227 no admite la escritura")) }
    }

    fn expansor(&self, r: &Registros, registro: u8, quitar: u8, poner: u8) -> Result<(), Fallo> {
        let x = self.i2c_byte_leer(r, EXPANSOR, registro).ok_or_else(|| Fallo::protocolo("el expansor de puertos no contesta"))?;
        if !self.i2c_byte_escribir(r, EXPANSOR, registro, x & !quitar | poner) {
            return Err(Fallo::protocolo("el expansor de puertos no admite la escritura"));
        }
        Ok(())
    }

    fn reiniciar_cs4227(&self, r: &Registros) -> Result<(), Fallo> {
        // Salida (registro 1) y dirección (registro 3) del bit 1.
        self.expansor(r, 1, 0, 2)?;
        self.expansor(r, 3, 2, 0)?;
        self.expansor(r, 1, 2, 0)?;
        espera::pausa_us(500);
        self.expansor(r, 1, 0, 2)?;
        espera::pausa_ms(450);
        for _ in 0..15 {
            if self.cs_leer(r, CS_FUSIBLES).is_ok_and(|x| x == 1) {
                break;
            }
            espera::pausa_ms(30);
        }
        if self.cs_leer(r, CS_EEPROM)? & 1 == 0 {
            return Err(Fallo::protocolo("el CS4227 no cargó su memoria"));
        }
        Ok(())
    }

    /// Reinicia el CS4227 si ningún puerto lo ha hecho desde que arrancó.
    pub fn revisar_cs4227(&self, r: &Registros, diario: &mut Diario) {
        for _ in 0..15 {
            if self.tomar(r, SEM_I2C_COMPARTIDO).is_err() {
                espera::pausa_ms(30);
                continue;
            }
            match self.cs_leer(r, CS_BORRADOR) {
                Ok(CS_HECHO) => {
                    self.soltar(r, SEM_I2C_COMPARTIDO);
                    return;
                }
                Ok(CS_PENDIENTE) => {
                    self.soltar(r, SEM_I2C_COMPARTIDO);
                    espera::pausa_ms(30);
                }
                _ => {
                    self.soltar(r, SEM_I2C_COMPARTIDO);
                    break;
                }
            }
        }
        if self.tomar(r, SEM_I2C_COMPARTIDO).is_err() {
            diario.avisar("no se pudo tomar el bus del CS4227");
            return;
        }
        let hecho = self.reiniciar_cs4227(r).and_then(|()| self.cs_escribir(r, CS_BORRADOR, CS_HECHO));
        self.soltar(r, SEM_I2C_COMPARTIDO);
        if let Err(f) = hecho {
            diario.avisar(format!("reiniciar el CS4227: {}", f.texto));
        }
    }

    /// Pone el retemporizador en modo lineal (cable de cobre) o limitado
    /// (óptica). En X552 se llega por I²C; en X553, por MDIO.
    pub fn cs4227_modo(&self, r: &Registros, lineal: bool) -> Result<(), Fallo> {
        let edc = if lineal { EDC_CX1 } else { EDC_SR };
        let porcion = u16::from(self.puerto & 1) << 12;
        if self.gen_ == crate::chip::Generacion::X550emX {
            self.tomar(r, SEM_I2C_COMPARTIDO)?;
            let x = self.cs_escribir(r, CS_LINEA_EDC + porcion, edc << 1 | 1);
            self.soltar(r, SEM_I2C_COMPARTIDO);
            return x;
        }
        let sel = r.leer32(NW_MNG_IF_SEL);
        let dir = (sel >> 3 & 0x1f) as u8;
        if sel & 2 == 0 || dir == 0 {
            return Err(Fallo::protocolo(format!("no se sabe la dirección del CS4227 (NW_MNG_IF_SEL {sel:#010x})")));
        }
        // El CS4223 de cuatro puertos usa la misma cuenta: la segunda pareja
        // de un equipo con dos controladores no se distingue desde aquí.
        if self.mdio_leer(r, dir, 0, CS_SKU)? == CS_CUADRUPLE {
            return Err(Fallo::no_soportado("un retemporizador CS4223 de cuatro puertos"));
        }
        let registro = CS_LINEA_EDC + porcion;
        let x = self.mdio_leer(r, dir, 0, registro)?;
        self.mdio_escribir(r, dir, 0, registro, x & !(EDC_CX1 << 1 | EDC_SR << 1) | edc << 1 | 1)
    }
}
