//! La tabla NHLT (Intel «Non HD Audio Link Table»): qué hay en los enlaces que
//! no son de HD Audio (micrófonos digitales y SSP) y con qué bloque de
//! configuración se pone en marcha cada formato. La trae el firmware del equipo
//! en sus tablas ACPI, o una topología del IPC 4 en su manifiesto.

use alloc::vec::Vec;

/// `linktype` de un extremo.
pub const ENLACE_DMIC: u8 = 2;
pub const ENLACE_SSP: u8 = 3;

/// `device_type` de un extremo de SSP.
pub const APARATO_BLUETOOTH: u8 = 0;
pub const APARATO_I2S: u8 = 4;

/// La cabecera común de las tablas ACPI.
const CABECERA_ACPI: usize = 36;
/// De un extremo: lo que va antes del bloque de capacidades.
const CABECERA_EXTREMO: usize = 19;
/// Un `WAVEFORMATEXTENSIBLE`.
const LARGO_FORMATO: usize = 40;

#[derive(Clone, Copy, Debug)]
pub struct Formato<'a> {
    pub canales: u16,
    pub frecuencia: u32,
    pub bits: u16,
    pub validos: u16,
    /// El bloque que se le da al DSP.
    pub bloque: &'a [u8],
}

#[derive(Clone, Debug)]
pub struct Extremo<'a> {
    pub enlace: u8,
    pub aparato: u8,
    /// 0 salida, 1 entrada.
    pub sentido: u8,
    /// El número del enlace (SSPn; en DMIC, 0 el de 48 kHz y 1 el de 16 kHz).
    pub bus: u8,
    capacidades: &'a [u8],
    pub formatos: Vec<Formato<'a>>,
}

#[derive(Default)]
pub struct Nhlt<'a> {
    pub extremos: Vec<Extremo<'a>>,
}

fn u16_en(b: &[u8], en: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(en..en.checked_add(2)?)?.try_into().ok()?))
}

fn u32_en(b: &[u8], en: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(en..en.checked_add(4)?)?.try_into().ok()?))
}

fn extremo(e: &[u8]) -> Option<Extremo<'_>> {
    let largo_cap = u32_en(e, CABECERA_EXTREMO)? as usize;
    let inicio_cap = CABECERA_EXTREMO + 4;
    let capacidades = e.get(inicio_cap..inicio_cap.checked_add(largo_cap)?)?;
    let mut en = inicio_cap + largo_cap;
    let cuantos = *e.get(en)?;
    en += 1;
    let mut formatos = Vec::new();
    for _ in 0..cuantos {
        let f = e.get(en..en.checked_add(LARGO_FORMATO)?)?;
        let largo = u32_en(e, en + LARGO_FORMATO)? as usize;
        let inicio = en + LARGO_FORMATO + 4;
        let bloque = e.get(inicio..inicio.checked_add(largo)?)?;
        formatos.push(Formato {
            canales: u16_en(f, 2)?,
            frecuencia: u32_en(f, 4)?,
            bits: u16_en(f, 14)?,
            validos: u16_en(f, 18)?,
            bloque,
        });
        en = inicio + largo;
    }
    Some(Extremo { enlace: *e.get(4)?, aparato: *e.get(16)?, sentido: *e.get(17)?, bus: *e.get(18)?, capacidades, formatos })
}

impl<'a> Nhlt<'a> {
    /// La tabla entera, con su cabecera ACPI. Lo que no quepa en ella se deja.
    pub fn leer(tabla: &'a [u8]) -> Nhlt<'a> {
        let mut extremos = Vec::new();
        if tabla.get(..4) != Some(b"NHLT") {
            return Nhlt { extremos };
        }
        let cuantos = tabla.get(CABECERA_ACPI).copied().unwrap_or(0);
        let mut en = CABECERA_ACPI + 1;
        for _ in 0..cuantos {
            let Some(largo) = u32_en(tabla, en).map(|l| l as usize) else { break };
            let Some(e) = en.checked_add(largo).and_then(|fin| tabla.get(en..fin)) else { break };
            if largo <= CABECERA_EXTREMO {
                break;
            }
            if let Some(x) = extremo(e) {
                extremos.push(x);
            }
            en += largo;
        }
        Nhlt { extremos }
    }

    /// Cuántos micrófonos digitales hay: la geometría declarada o, si no la
    /// dice, los canales del formato más ancho.
    pub fn microfonos(&self) -> u32 {
        let mut n = 0;
        for e in self.extremos.iter().filter(|e| e.enlace == ENLACE_DMIC) {
            let mas = u32::from(e.formatos.iter().map(|f| f.canales).max().unwrap_or(0));
            // Capacidades: ranura virtual, tipo de configuración (1 = matriz
            // de micrófonos) y tipo de matriz; la del fabricante trae la cuenta.
            n = match (e.capacidades.get(1), e.capacidades.get(2)) {
                (Some(1), Some(0x0a | 0x0b)) => 2,
                (Some(1), Some(0x0c..=0x0e)) => 4,
                (Some(1), Some(0x0f)) => e.capacidades.get(3).map_or(mas, |&m| u32::from(m)),
                _ => mas,
            };
        }
        n
    }

    /// Los SSP que tienen un extremo de ese tipo de aparato, como máscara.
    pub fn ssps(&self, aparato: u8) -> u32 {
        self.extremos
            .iter()
            .filter(|e| e.enlace == ENLACE_SSP && e.aparato == aparato)
            .fold(0, |m, e| m | 1u32.checked_shl(u32::from(e.bus)).unwrap_or(0))
    }

    /// El bloque de configuración para un formato. En DMIC de 32 bits no se
    /// miran los bits válidos.
    pub fn bloque(&self, enlace: u8, bus: u8, sentido: u8, frecuencia: u32, canales: u32, bits: u32, validos: u32) -> Option<&'a [u8]> {
        let sin_validos = enlace == ENLACE_DMIC && bits == 32 && (validos == 24 || validos == 32);
        self.extremos
            .iter()
            .filter(|e| e.enlace == enlace && e.bus == bus && e.sentido == sentido && (enlace == ENLACE_DMIC || e.aparato != APARATO_BLUETOOTH))
            .flat_map(|e| e.formatos.iter())
            .find(|f| {
                u32::from(f.canales) == canales
                    && f.frecuencia == frecuencia
                    && u32::from(f.bits) == bits
                    && (sin_validos || u32::from(f.validos) == validos)
            })
            .map(|f| f.bloque)
    }
}
