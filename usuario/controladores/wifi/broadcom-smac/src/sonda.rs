//! Lo que la tarjeta dice de sí misma: el chip, sus núcleos, la capa física, la
//! radio y la dirección grabada. Se llega a todo por una ventana de 4 KiB del
//! BAR 0.

use alloc::format;
use alloc::string::String;
use core::cell::Cell;

use biblioteca::Aparato;

use broadcom_bus::sprom::Sprom;
use broadcom_bus::{Chip, Placa, nucleo};
use controlador::modulo::Diario;
use controlador::pci::Registros;
use controlador::{Fallo, espera};

/// Registro de configuración que mueve la ventana.
const CFG_VENTANA: u32 = 0x80;

// Del núcleo 802.11.
const RELOJES: u32 = 0x1E0;
const PIDE_PLL: u32 = 0x300;
const HAY_PLL: u32 = 0x0300_0000;
const VERSION_FISICA: usize = 0x3E0;
const RADIO_CONTROL: usize = 0x3F6;
const RADIO_ALTO: usize = 0x3F8;
const RADIO_BAJO: usize = 0x3FA;
const RADIO24_CONTROL: usize = 0x3D8;
const RADIO24_DATO: usize = 0x3DA;
/// Reloj de la capa física y ancho de 20 MHz (IOCTL de los núcleos AI).
const FISICA_AI: u32 = 0x04 | 0x40;
/// Reloj de la capa física en los núcleos SB.
const SB_TMSLOW: u32 = 0xF98;
const FISICA_SB: u32 = 1 << 18;

/// La clase de capa física de las que hay en estas tarjetas.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Fase {
    G,
    N,
    Lp,
    Lcn,
}

pub struct Visto {
    chip: String,
    chip_rev: u8,
    /// Revisión del núcleo 802.11.
    pub revision: u8,
    pub fase: Option<Fase>,
    tipo: u8,
    version: u16,
    radio: u16,
    radio_rev: u8,
    mac: Option<[u8; 6]>,
}

impl Visto {
    pub fn contar(&self) -> String {
        let fase = match self.fase {
            Some(Fase::G) => "G",
            Some(Fase::N) => "N",
            Some(Fase::Lp) => "LP",
            Some(Fase::Lcn) => "LCN",
            None => "desconocida",
        };
        let mac = self.mac.map_or_else(
            || String::from("sin leer"),
            |m| format!("{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}", m[0], m[1], m[2], m[3], m[4], m[5]),
        );
        format!(
            "{} rev {}, núcleo 802.11 rev {}, capa física {fase} (tipo {}, rev {}), radio {:#06x} rev {}, dirección {mac}",
            self.chip, self.chip_rev, self.revision, self.tipo, self.version, self.radio, self.radio_rev
        )
    }
}

struct Ventana {
    aparato: Aparato,
    regs: Registros,
    base: Cell<u32>,
}

impl Ventana {
    fn mover(&self, base: u32) -> Result<(), Fallo> {
        if self.base.get() == base {
            return Ok(());
        }
        self.aparato
            .config_escribir(CFG_VENTANA, 4, u64::from(base))
            .map_err(|e| Fallo::sistema("mover la ventana del BAR 0", e))?;
        self.base.set(base);
        Ok(())
    }
}

impl Placa for Ventana {
    fn leer32(&self, direccion: u32) -> Result<u32, Fallo> {
        self.mover(direccion & !0xFFF)?;
        Ok(self.regs.leer32((direccion & 0xFFC) as usize))
    }

    fn escribir32(&self, direccion: u32, valor: u32) -> Result<(), Fallo> {
        self.mover(direccion & !0xFFF)?;
        self.regs.escribir32((direccion & 0xFFC) as usize, valor);
        Ok(())
    }

    fn activar(&self, _vector: u32) -> Result<(), Fallo> {
        Ok(())
    }
}

/// Reconoce la tarjeta. Enciende el núcleo 802.11 lo justo para leer su capa
/// física y lo deja apagado.
pub fn mirar(aparato: Aparato, diario: &mut Diario) -> Result<Visto, Fallo> {
    let regs = Registros::bar(&aparato, 0, 0x1000)?;
    let v = Ventana { aparato, regs, base: Cell::new(u32::MAX) };
    let chip = Chip::reconocer(&v)?;
    let radio = chip
        .nucleo(nucleo::RADIO)
        .ok_or_else(|| Fallo::protocolo(format!("{}: sin núcleo 802.11", chip.nombre())))?;
    // La SPROM de las antiguas se lee de otro modo y queda sin leer.
    let mac = if chip.sb {
        None
    } else {
        match Sprom::leer(&v, &chip) {
            Ok(s) => Some(s.mac),
            Err(f) => {
                diario.avisar(f.texto);
                None
            }
        }
    };
    if chip.sb {
        chip.reiniciar(&v, radio, 0, 0, 0)?;
        let estado = v.leer32(radio.base + SB_TMSLOW)?;
        v.escribir32(radio.base + SB_TMSLOW, estado | FISICA_SB)?;
        espera::pausa_ms(2);
    } else {
        chip.reiniciar(&v, radio, FISICA_AI, FISICA_AI, FISICA_AI)?;
        let relojes = v.leer32(radio.base + RELOJES)?;
        v.escribir32(radio.base + RELOJES, relojes | PIDE_PLL)?;
        if !espera::hasta(10_000, || v.leer32(radio.base + RELOJES).is_ok_and(|r| r & HAY_PLL == HAY_PLL)) {
            diario.avisar("el reloj de la capa física no arrancó");
        }
    }
    v.mover(radio.base)?;
    let fisica = v.regs.leer16(VERSION_FISICA);
    let (mut tipo, mut version) = (((fisica >> 8) & 0x0F) as u8, fisica & 0xFF);
    // El 9 es la continuación del N cuando se le acabaron las revisiones.
    if tipo == 9 {
        (tipo, version) = (4, version + 16);
    }
    let fase = match tipo {
        2 => Some(Fase::G),
        4 => Some(Fase::N),
        5 => Some(Fase::Lp),
        8 => Some(Fase::Lcn),
        _ => None,
    };
    let (radio_id, radio_rev) = if radio.rev >= 24 || radio.rev == 22 {
        let mut r = [0u16; 3];
        for (i, x) in r.iter_mut().enumerate() {
            v.regs.escribir16(RADIO24_CONTROL, i as u16);
            *x = v.regs.leer16(RADIO24_DATO);
        }
        ((r[2] << 8) | (r[1] & 0xFF), (r[0] & 0x0F) as u8)
    } else {
        v.regs.escribir16(RADIO_CONTROL, 1);
        let bajo = v.regs.leer16(RADIO_BAJO);
        v.regs.escribir16(RADIO_CONTROL, 1);
        let todo = u32::from(bajo) | u32::from(v.regs.leer16(RADIO_ALTO)) << 16;
        (((todo >> 12) & 0xFFFF) as u16, (todo >> 28) as u8)
    };
    chip.apagar(&v, radio, 0, 0)?;
    Ok(Visto {
        chip: chip.nombre(),
        chip_rev: chip.rev,
        revision: radio.rev,
        fase,
        tipo,
        version,
        radio: radio_id,
        radio_rev,
        mac,
    })
}
