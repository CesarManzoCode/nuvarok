//! El demodulador LGDT3306A de LG: la televisión de Estados Unidos (ATSC, 8-VSB)
//! y el cable sin cifrar (QAM 64 y 256). No pide firmware. Sus registros se
//! numeran con dos bytes, y el sintonizador cuelga de él.

use alloc::format;

use controlador::familias::camara::{EstadoSenal, Modulacion, Parametros, Sistema};
use controlador::{Fallo, espera};

use crate::comun::{Bus, decibelios};

pub struct Lg3306 {
    pub dir: u8,
    despierto: bool,
    vsb: Option<bool>,
}

impl Lg3306 {
    fn leer(&self, bus: &mut dyn Bus, registro: u16) -> Result<u8, Fallo> {
        let mut b = [0u8; 1];
        bus.preguntar_largo(self.dir, &registro.to_be_bytes(), &mut b)?;
        Ok(b[0])
    }

    fn poner(&self, bus: &mut dyn Bus, registro: u16, valor: u8) -> Result<(), Fallo> {
        let [alto, bajo] = registro.to_be_bytes();
        bus.enviar(self.dir, &[alto, bajo, valor])
    }

    fn cambiar(&self, bus: &mut dyn Bus, registro: u16, mascara: u8, valor: u8) -> Result<(), Fallo> {
        let antes = self.leer(bus, registro)?;
        self.poner(bus, registro, antes & !mascara | valor & mascara)
    }

    pub fn buscar(bus: &mut dyn Bus, dir: u8) -> Result<Lg3306, Fallo> {
        let d = Lg3306 { dir, despierto: false, vsb: None };
        let (a, b) = (d.leer(bus, 0x0000)?, d.leer(bus, 0x0001)?);
        if a & 0x74 != 0x74 || b & 0xf6 != 0xc6 {
            return Err(Fallo::no_soportado(&format!("el demodulador de {dir:#04x} (no parece un LGDT3306A: {a:#04x} {b:#04x})")));
        }
        Ok(d)
    }

    /// Abre o cierra el paso al sintonizador.
    pub fn paso(&mut self, bus: &mut dyn Bus, abierto: bool) -> Result<(), Fallo> {
        self.cambiar(bus, 0x0002, 0x80, if abierto { 0x00 } else { 0x80 })
    }

    fn reiniciar(&self, bus: &mut dyn Bus) -> Result<(), Fallo> {
        self.cambiar(bus, 0x0000, 0x80, 0x00)?;
        espera::pausa_ms(20);
        self.cambiar(bus, 0x0000, 0x80, 0x80)
    }

    fn alimentar(&self, bus: &mut dyn Bus, encendido: bool) -> Result<(), Fallo> {
        let (r, v) = if encendido { (0x80, 0x01) } else { (0x00, 0x00) };
        self.cambiar(bus, 0x0000, 0x80, r)?;
        self.cambiar(bus, 0x0000, 0x01, v)
    }

    /// Saca o suelta las patillas del transporte.
    fn transporte(&self, bus: &mut dyn Bus, sale: bool) -> Result<(), Fallo> {
        if sale {
            self.cambiar(bus, 0x0003, 0x40, 0x00)?;
            self.cambiar(bus, 0x0070, 0xa8, 0xa8)
        } else {
            self.cambiar(bus, 0x0070, 0xa8, 0x00)?;
            self.cambiar(bus, 0x0003, 0x40, 0x40)
        }
    }

    /// Transporte en serie.
    fn formato(&self, bus: &mut dyn Bus) -> Result<(), Fallo> {
        self.cambiar(bus, 0x0071, 0xc0, 0x00)?;
        self.cambiar(bus, 0x0070, 0x10, 0x10)
    }

    /// Los ajustes de una vez, para un cristal de 25 MHz; deja el chip dormido.
    pub fn iniciar(&mut self, bus: &mut dyn Bus) -> Result<(), Fallo> {
        if self.despierto {
            return Ok(());
        }
        self.alimentar(bus, true)?;
        for (r, mascara, valor) in [
            (0x0001u16, 0x01, 0x01),
            // Sin detectar la inversión del espectro; este sintonizador invierte.
            (0x0002, 0x08, 0x00),
            (0x0002, 0x04, 0x04),
            (0x0004, 0x8c, 0x80),
            (0x0005, 0x40, 0x00),
            (0x0005, 0x3f, 0x25),
            (0x0006, 0xff, 0x64),
            (0x000d, 0x3f, 0x19),
            (0x0010, 0xff, 0x34),
            (0x0011, 0xff, 0x00),
            (0x0014, 0xff, 0x00),
            (0x103c, 0xf0, 0x20),
            (0x103d, 0x03, 0x03),
            (0x1036, 0x0f, 0x0c),
            (0x211f, 0x10, 0x00),
            (0x2849, 0x10, 0x00),
        ] {
            self.cambiar(bus, r, mascara, valor)?;
        }
        self.modo_vsb(bus)?;
        self.formato(bus)?;
        self.transporte(bus, false)?;
        self.alimentar(bus, false)?;
        self.despierto = true;
        Ok(())
    }

    fn modo_vsb(&self, bus: &mut dyn Bus) -> Result<(), Fallo> {
        for (r, mascara, valor) in [
            (0x0002u16, 0x0c, 0x04),
            (0x0008, 0xff, 0x80),
            (0x0009, 0x1c, 0x0c),
            (0x0009, 0x03, 0x00),
            (0x000d, 0x40, 0x00),
            // Los filtros contra el canal de al lado y el mismo canal.
            (0x0024, 0xff, 0x5a),
            (0x002e, 0xff, 0x5a),
            (0x002f, 0xff, 0x00),
            (0x0030, 0xff, 0x00),
            (0x002b, 0xff, 0x36),
            (0x002c, 0xff, 0x00),
            (0x002d, 0xff, 0x00),
            (0x0028, 0xff, 0x2a),
            (0x0029, 0xff, 0x00),
            (0x002a, 0xff, 0x00),
            (0x0025, 0xff, 0x06),
            (0x0026, 0xff, 0x00),
            (0x0027, 0xff, 0x00),
            (0x001e, 0xf0, 0xa0),
            (0x0022, 0xff, 0x08),
            (0x0023, 0xff, 0xff),
            (0x211f, 0x10, 0x00),
            (0x2173, 0xff, 0x01),
            (0x1061, 0x07, 0x04),
            (0x103d, 0x30, 0x00),
            (0x2122, 0xff, 0x40),
            (0x2141, 0xc0, 0x00),
            (0x2135, 0xf0, 0x70),
            (0x0003, 0x08, 0x00),
            (0x001c, 0x80, 0x00),
            (0x2179, 0x07, 0x00),
            (0x217a, 0x07, 0x00),
        ] {
            self.cambiar(bus, r, mascara, valor)?;
        }
        self.reiniciar(bus)
    }

    fn modo_qam(&self, bus: &mut dyn Bus, modulacion: Modulacion) -> Result<(), Fallo> {
        let cuadro = if modulacion == Modulacion::Qam64 { 0x02 } else { 0x04 };
        for (r, mascara, valor) in [
            (0x0008u16, 0xff, 0x08),
            (0x0002, 0x0c, 0x08),
            (0x0009, 0x1c, 0x00),
            // El chip distingue solo entre 64 y 256.
            (0x0009, 0x03, 0x02),
            (0x101a, 0x07, cuadro),
            (0x000d, 0x40, 0x40),
            (0x0024, 0xff, 0x00),
            (0x000a, 0x02, 0x02),
            (0x2849, 0x20, 0x00),
            (0x302b, 0x80, 0x00),
        ] {
            self.cambiar(bus, r, mascara, valor)?;
        }
        self.reiniciar(bus)
    }

    /// Enciende antes de sintonizar; el sintonizador va después y luego
    /// `sintonizar`.
    pub fn despertar(&mut self, bus: &mut dyn Bus) -> Result<(), Fallo> {
        self.vsb = None;
        self.iniciar(bus)?;
        self.alimentar(bus, true)
    }

    pub fn sintonizar(&mut self, bus: &mut dyn Bus, p: &Parametros) -> Result<(), Fallo> {
        let vsb = match p.sistema {
            Sistema::Atsc => true,
            Sistema::ClearQam => false,
            s => return Err(Fallo::no_soportado(&format!("{s:?} en el demodulador de ATSC"))),
        };
        if vsb {
            self.modo_vsb(bus)?;
        } else {
            self.modo_qam(bus, p.modulacion)?;
        }
        // La frecuencia intermedia: 3,25 MHz en VSB y 4 MHz en QAM.
        self.poner(bus, 0x0010, if vsb { 0x34 } else { 0x40 })?;
        self.poner(bus, 0x0011, 0x00)?;
        self.formato(bus)?;
        // Reloj en el flanco de subida y «válido» a nivel alto.
        self.cambiar(bus, 0x0070, 0x06, 0x06)?;
        self.transporte(bus, true)?;
        self.reiniciar(bus)?;
        self.vsb = Some(vsb);
        Ok(())
    }

    /// Ajustes que dependen de los ecos, antes de dar por bueno el VSB.
    fn seguir_ecos(&self, bus: &mut dyn Bus) -> Result<(), Fallo> {
        let fuerte = self.leer(bus, 0x2199)? & 0x40 != 0;
        let (a, b, c) = if fuerte { (0x70, 0x40, 0x40) } else { (0xa0, 0x80, 0x70) };
        self.cambiar(bus, 0x2135, 0xf0, a)?;
        self.cambiar(bus, 0x2141, 0xc0, b)?;
        self.poner(bus, 0x2122, c)
    }

    /// Con el canal ya enganchado, afina según lo limpio que llegue.
    fn afinar_vsb(&self, bus: &mut dyn Bus) -> Result<(), Fallo> {
        let ruido = self.leer(bus, 0x21a1)? & 0x3f;
        let potencia = self.leer(bus, 0x2185)?;
        let peine = self.leer(bus, 0x2191)? & 0x80 != 0;
        let retardo = u16::from(self.leer(bus, 0x2180)? & 0x03) << 8 | u16::from(self.leer(bus, 0x2181)?);
        let limpio = ruido > 18 && potencia > 0x68 && peine && (retardo == 0x03ff || retardo < 0x6c);
        self.cambiar(bus, 0x1061, 0x07, if limpio { 0x00 } else { 0x04 })?;
        self.cambiar(bus, 0x0024, 0xf0, if peine { 0x00 } else { 0x50 })?;
        self.cambiar(bus, 0x103d, 0x30, 0x20)
    }

    /// 10·log10(potencia / error) + 10, en milésimas de dB.
    fn ruido(&self, bus: &mut dyn Bus) -> Result<Option<i64>, Fallo> {
        let error = u32::from(self.leer(bus, 0x00ec)?) << 8 | u32::from(self.leer(bus, 0x00ed)?);
        let potencia = u32::from(self.leer(bus, 0x00e8)?) << 8 | u32::from(self.leer(bus, 0x00e9)?);
        if error == 0 {
            return Ok(None);
        }
        let razon = potencia.saturating_mul(10_000) / error;
        Ok((razon != 0).then(|| decibelios(razon) - 30_000))
    }

    pub fn estado(&mut self, bus: &mut dyn Bus) -> Result<EstadoSenal, Fallo> {
        let mut e = EstadoSenal::default();
        let Some(vsb) = self.vsb else { return Ok(e) };
        if self.leer(bus, 0x0080)? & 0x03 != 0x02 {
            return Ok(e);
        }
        e.senal = true;
        e.portadora = true;
        let enganche = if vsb {
            let si = self.leer(bus, 0x00a6)? & 0x80 != 0;
            if si {
                self.seguir_ecos(bus)?;
            }
            si
        } else {
            self.leer(bus, 0x0080)? & 0x10 != 0
        };
        if !enganche {
            return Ok(e);
        }
        e.sincronia = true;
        let ruido = self.ruido(bus)?;
        e.ruido_mdb = ruido.and_then(|r| i32::try_from(r).ok());
        e.bloqueo = ruido.is_some_and(|r| r >= 15_000) && self.leer(bus, 0x00fa)? != 0xff;
        if e.bloqueo && vsb {
            self.afinar_vsb(bus)?;
        }
        Ok(e)
    }

    pub fn dormir(&mut self, bus: &mut dyn Bus) -> Result<(), Fallo> {
        self.vsb = None;
        if !self.despierto {
            return Ok(());
        }
        self.transporte(bus, false)?;
        self.alimentar(bus, false)
    }

    pub fn olvidar(&mut self) {
        self.despierto = false;
        self.vsb = None;
    }
}
