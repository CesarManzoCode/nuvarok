//! Lo que algunos controladores y discos hacen mal, y qué controladores maneja
//! este módulo. Todo sale de lo que ya se comprobó en máquinas de otros
//! (`docs/investigacion/externa/I-070.md`); uno que no esté aquí se trata como
//! manda la especificación.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use ata::Identificacion;
use biblioteca::Aparato;
use controlador::Regla;

/// Bits de `Regla::dato`.
mod bit {
    pub const SIN_NCQ: u64 = 1 << 0;
    pub const SIN_MSI: u64 = 1 << 1;
    pub const SOLO_32: u64 = 1 << 2;
    /// Dice 64 bits y solo llega a 43.
    pub const SOLO_43: u64 = 1 << 3;
    pub const SECTORES_255: u64 = 1 << 4;
    pub const SIN_PMP: u64 = 1 << 5;
    /// Avisa errores de interfaz que no lo son.
    pub const IGNORAR_IFS: u64 = 1 << 6;
    /// Sus puertos suelen llevar multiplicadores aunque no sean eSATA.
    pub const BUSCAR_PMP: u64 = 1 << 7;
    /// Sabe FBS aunque no lo diga.
    pub const FORZAR_FBS: u64 = 1 << 8;
    /// El último puerto es PATA, y usa los otros dos o cuatro.
    pub const DOS_PUERTOS: u64 = 1 << 9;
    pub const CUATRO_PUERTOS: u64 = 1 << 10;
    pub const UN_PUERTO: u64 = 1 << 11;
}
use bit::*;

const INTEL: u16 = 0x8086;
const AMD: u16 = 0x1022;
const ATI: u16 = 0x1002;
const NVIDIA: u16 = 0x10de;
const MARVELL: u16 = 0x11ab;
const MARVELL_EXT: u16 = 0x1b4b;
const ASMEDIA: u16 = 0x1b21;
const JMICRON: u16 = 0x197b;
const VIA: u16 = 0x1106;

const MV: u64 = SIN_NCQ | SIN_MSI | SIN_PMP;

/// Los que el firmware deja en modo RAID: son el mismo AHCI con otra clase.
const fn intel_raid(aparato: u16) -> Regla {
    Regla::pci(INTEL, aparato)
}

/// Los de Intel con el registro PCS en 0x92, que habilita cada puerto.
const CON_PCS: &[u16] = &[
    0x02d3, 0x02d7, 0x06d6, 0x06d7, 0x0f22, 0x0f23, 0x1c02, 0x1c03, 0x1c04, 0x1c05, 0x1c06, 0x1c07,
    0x1d02, 0x1d04, 0x1d06, 0x1e02, 0x1e03, 0x1e04, 0x1e05, 0x1e06, 0x1e07, 0x1e0e, 0x1f22, 0x1f23,
    0x1f24, 0x1f25, 0x1f26, 0x1f27, 0x1f2e, 0x1f2f, 0x1f32, 0x1f33, 0x1f34, 0x1f35, 0x1f36, 0x1f37,
    0x1f3e, 0x1f3f, 0x22a3, 0x2323, 0x23a3, 0x2652, 0x2653, 0x2681, 0x2682, 0x2683, 0x27c1, 0x27c3,
    0x27c5, 0x27c6, 0x2821, 0x2822, 0x2823, 0x2824, 0x2826, 0x2827, 0x2829, 0x282a, 0x282f, 0x2922,
    0x2923, 0x2924, 0x2925, 0x2927, 0x2929, 0x292a, 0x292b, 0x292c, 0x292f, 0x294d, 0x294e, 0x34d3,
    0x3a05, 0x3a22, 0x3a25, 0x3b22, 0x3b23, 0x3b24, 0x3b25, 0x3b29, 0x3b2b, 0x3b2c, 0x3b2f, 0x43d4,
    0x43d5, 0x43d6, 0x43d7, 0x4b63, 0x502a, 0x502b, 0x5ae3, 0x8c02, 0x8c03, 0x8c04, 0x8c05, 0x8c06,
    0x8c07, 0x8c0e, 0x8c0f, 0x8c82, 0x8c83, 0x8c84, 0x8c85, 0x8c86, 0x8c87, 0x8c8e, 0x8c8f, 0x8d02,
    0x8d04, 0x8d06, 0x8d0e, 0x8d62, 0x8d64, 0x8d66, 0x8d6e, 0x9c02, 0x9c03, 0x9c04, 0x9c05, 0x9c06,
    0x9c07, 0x9c0e, 0x9c0f, 0x9c83, 0x9c85, 0x9c87, 0x9c8f, 0x9d03, 0x9d05, 0x9d07, 0x9dd3, 0xa102,
    0xa103, 0xa105, 0xa106, 0xa107, 0xa10f, 0xa182, 0xa186, 0xa1d2, 0xa1d6, 0xa202, 0xa206, 0xa252,
    0xa256, 0xa356, 0xa386,
];

pub const REGLAS: &[Regla] = &[
    // Cualquiera que siga la norma.
    Regla::pci_clase(0x01, 0x06, 0x01),
    intel_raid(0x2822),
    intel_raid(0x2826),
    intel_raid(0x2827),
    intel_raid(0x282f),
    intel_raid(0x3b24),
    intel_raid(0x3b25),
    intel_raid(0x3b2b),
    intel_raid(0x3b2c),
    intel_raid(0x1c04),
    intel_raid(0x1c05),
    intel_raid(0x1c06),
    intel_raid(0x1c07),
    intel_raid(0x1d04),
    intel_raid(0x1d06),
    intel_raid(0x1e04),
    intel_raid(0x1e05),
    intel_raid(0x1e06),
    intel_raid(0x1e07),
    intel_raid(0x1e0e),
    intel_raid(0x8c04),
    intel_raid(0x8c05),
    intel_raid(0x8c06),
    intel_raid(0x8c07),
    intel_raid(0x8c0e),
    intel_raid(0x8c0f),
    intel_raid(0x9c04),
    intel_raid(0x9c05),
    intel_raid(0x9c06),
    intel_raid(0x9c07),
    intel_raid(0x9c0e),
    intel_raid(0x9c0f),
    intel_raid(0x1f24),
    intel_raid(0x1f25),
    intel_raid(0x1f26),
    intel_raid(0x1f27),
    intel_raid(0x1f2e),
    intel_raid(0x1f2f),
    intel_raid(0x1f34),
    intel_raid(0x1f35),
    intel_raid(0x1f36),
    intel_raid(0x1f37),
    intel_raid(0x1f3e),
    intel_raid(0x1f3f),
    intel_raid(0x8d04),
    intel_raid(0x8d06),
    intel_raid(0x8d0e),
    intel_raid(0x8d64),
    intel_raid(0x8d66),
    intel_raid(0x8d6e),
    intel_raid(0x9c85),
    intel_raid(0x9c87),
    intel_raid(0x9c8f),
    intel_raid(0x8c84),
    intel_raid(0x8c85),
    intel_raid(0x8c86),
    intel_raid(0x8c87),
    intel_raid(0x8c8e),
    intel_raid(0x8c8f),
    intel_raid(0x9d05),
    intel_raid(0x9d07),
    intel_raid(0xa105),
    intel_raid(0xa106),
    intel_raid(0xa107),
    intel_raid(0xa10f),
    intel_raid(0xa186),
    intel_raid(0xa1d2),
    intel_raid(0xa1d6),
    intel_raid(0xa206),
    intel_raid(0xa252),
    intel_raid(0xa256),
    intel_raid(0xa356),
    intel_raid(0xa386),
    intel_raid(0x02d7),
    intel_raid(0x06d6),
    intel_raid(0x06d7),
    intel_raid(0x43d4),
    intel_raid(0x43d5),
    intel_raid(0x43d6),
    intel_raid(0x43d7),
    // AMD en modo RAID.
    Regla::pci_fabricante(AMD).clase_pci(0x01, 0x04),
    // ATI SB600: su DMA de 64 bits falla, y se cuelga con 256 sectores.
    Regla::pci(ATI, 0x4380).dato(SIN_MSI | SOLO_32 | SECTORES_255),
    // SB700 y SB800, en cualquiera de sus modos.
    Regla::pci(ATI, 0x4390),
    Regla::pci(ATI, 0x4391),
    Regla::pci(ATI, 0x4392),
    Regla::pci(ATI, 0x4393),
    Regla::pci(ATI, 0x4394),
    Regla::pci(ATI, 0x4395),
    // NVIDIA: MCP65 a MCP79, y el último, que sí anda con multiplicadores.
    Regla::pci_fabricante(NVIDIA).clase_pci(0x01, 0x06).dato(SIN_PMP),
    Regla::pci_mascara(NVIDIA, 0x0580, 0xfff0).dato(SIN_PMP),
    Regla::pci_mascara(NVIDIA, 0x0d80, 0xfff0).clase_pci(0x01, 0x06),
    // VIA VT8251.
    Regla::pci(VIA, 0x3349).dato(SIN_NCQ | SIN_PMP),
    Regla::pci(VIA, 0x6287).dato(SIN_NCQ | SIN_PMP),
    // Marvell: los dos viejos llevan un puerto PATA.
    Regla::pci(MARVELL, 0x6145).dato(MV | CUATRO_PUERTOS),
    Regla::pci(MARVELL, 0x6121).dato(MV | DOS_PUERTOS),
    Regla::pci_fabricante(MARVELL_EXT).clase_pci(0x01, 0x06).dato(BUSCAR_PMP),
    Regla::pci(MARVELL_EXT, 0x9123).clase_pci(0x01, 0x06).dato(BUSCAR_PMP | FORZAR_FBS),
    Regla::pci(MARVELL_EXT, 0x9125).dato(BUSCAR_PMP | FORZAR_FBS),
    Regla::pci(MARVELL_EXT, 0x917a).dato(BUSCAR_PMP | FORZAR_FBS),
    Regla::pci(MARVELL_EXT, 0x9172).dato(BUSCAR_PMP | FORZAR_FBS),
    Regla::pci(MARVELL_EXT, 0x9182).dato(BUSCAR_PMP | FORZAR_FBS),
    Regla::pci(MARVELL_EXT, 0x9192).dato(BUSCAR_PMP | FORZAR_FBS),
    Regla::pci(MARVELL_EXT, 0x91a0).dato(BUSCAR_PMP | FORZAR_FBS),
    Regla::pci(MARVELL_EXT, 0x91a2).dato(BUSCAR_PMP | FORZAR_FBS),
    Regla::pci(MARVELL_EXT, 0x91a3).dato(BUSCAR_PMP | FORZAR_FBS),
    Regla::pci(MARVELL_EXT, 0x9215).dato(BUSCAR_PMP | FORZAR_FBS),
    Regla::pci(MARVELL_EXT, 0x9230).dato(BUSCAR_PMP | FORZAR_FBS),
    Regla::pci(MARVELL_EXT, 0x9235).dato(BUSCAR_PMP),
    // HighPoint RocketRAID 642L y 644L, con chip Marvell.
    Regla::pci(0x1103, 0x0642).dato(BUSCAR_PMP | FORZAR_FBS),
    Regla::pci(0x1103, 0x0645).dato(BUSCAR_PMP | FORZAR_FBS),
    // ASMedia: los ASM106x solo llegan a 43 bits.
    Regla::pci(ASMEDIA, 0x0601).dato(SOLO_43 | BUSCAR_PMP),
    Regla::pci(ASMEDIA, 0x0602).dato(SOLO_43 | BUSCAR_PMP),
    Regla::pci(ASMEDIA, 0x0611).dato(SOLO_43 | BUSCAR_PMP),
    Regla::pci(ASMEDIA, 0x0612).dato(SOLO_43 | BUSCAR_PMP),
    Regla::pci(ASMEDIA, 0x0621).dato(SOLO_43 | BUSCAR_PMP),
    Regla::pci(ASMEDIA, 0x0622).dato(SOLO_43 | BUSCAR_PMP),
    Regla::pci(ASMEDIA, 0x0624).dato(SOLO_43 | BUSCAR_PMP),
    Regla::pci_fabricante(ASMEDIA).clase_pci(0x01, 0x06).dato(BUSCAR_PMP),
    // JMicron, solo en su función AHCI: la otra es IDE.
    Regla::pci_fabricante(JMICRON).clase_pci(0x01, 0x06).dato(IGNORAR_IFS | BUSCAR_PMP),
    Regla::pci(JMICRON, 0x2361).clase_pci(0x01, 0x06).dato(IGNORAR_IFS | UN_PUERTO),
    // ULi M5288.
    Regla::pci(0x10b9, 0x5288).dato(IGNORAR_IFS),
    // SiS 966 y 968, y Promise: AHCI con otra clase.
    Regla::pci(0x1039, 0x1184),
    Regla::pci(0x1039, 0x1185),
    Regla::pci(0x1039, 0x0186),
    Regla::pci(0x105a, 0x3f20),
    Regla::pci(0x105a, 0x3781),
    // SSD Samsung de portátiles Apple: con MSI se le vencen las órdenes NCQ.
    Regla::pci(0x144d, 0x1600).dato(SIN_MSI),
    Regla::pci(0x144d, 0xa800).dato(SIN_MSI),
];

/// Lo que hay que hacer distinto con un controlador.
#[derive(Clone, Copy, Debug, Default)]
pub struct Rarezas {
    dato: u64,
    fabricante: u16,
    con_pcs: bool,
    pub sin_msi: bool,
    pub ignorar_ifs: bool,
    pub buscar_pmp: bool,
    pub forzar_fbs: bool,
    /// Sectores por orden; 0 = los de siempre.
    pub maximo_sectores: u32,
}

impl Rarezas {
    pub fn de(dato: u64, fabricante: u16, aparato: u16) -> Rarezas {
        Rarezas {
            dato,
            fabricante,
            con_pcs: fabricante == INTEL && CON_PCS.contains(&aparato),
            sin_msi: dato & SIN_MSI != 0,
            ignorar_ifs: dato & IGNORAR_IFS != 0,
            buscar_pmp: dato & BUSCAR_PMP != 0,
            forzar_fbs: dato & FORZAR_FBS != 0,
            maximo_sectores: if dato & SECTORES_255 != 0 { 255 } else { 0 },
        }
    }

    /// Bits de dirección que alcanza, según `CAP.S64A`.
    pub fn bits(&self, s64a: bool) -> u32 {
        match (s64a, self.dato & SOLO_43 != 0) {
            (false, _) => 32,
            (true, true) => 43,
            (true, false) => 64,
        }
    }

    /// `CAP` sin las capacidades que no andan.
    pub fn corregir_cap(&self, cap: u32) -> u32 {
        const SPM: u32 = 1 << 17;
        const SNCQ: u32 = 1 << 30;
        const S64A: u32 = 1 << 31;
        let quita = |rareza: u64, bits: u32| if self.dato & rareza != 0 { bits } else { 0 };
        cap & !(quita(SIN_NCQ, SNCQ) | quita(SOLO_32, S64A) | quita(SIN_PMP, SPM))
    }

    /// Los puertos que se pueden usar, de los que declara `PI`.
    pub fn puertos(&self) -> u32 {
        match self.dato {
            d if d & UN_PUERTO != 0 => 0x1,
            d if d & DOS_PUERTOS != 0 => 0x3,
            d if d & CUATRO_PUERTOS != 0 => 0xf,
            _ => u32::MAX,
        }
    }

    /// Enciende en el PCS de Intel los puertos que el firmware dejó apagados.
    pub fn habilitar_puertos(&self, aparato: &Aparato, puertos: u32, notas: &mut Vec<String>) {
        const LUGAR: u32 = 0x92;
        if !self.con_pcs {
            return;
        }
        let puertos = u64::from(puertos) & 0xffff;
        match aparato.config_leer(LUGAR, 2) {
            Ok(v) if v & puertos != puertos => match aparato.config_escribir(LUGAR, 2, v | puertos) {
                Ok(()) => notas.push(format!("el firmware había dejado puertos apagados (PCS={:#06x}): se encendieron", v)),
                Err(e) => notas.push(format!("no se pudieron encender los puertos en PCS ({:#06x}): {} ({:?})", v, e.nombre(), e)),
            },
            Ok(_) => {}
            Err(e) => notas.push(format!("no se pudo leer PCS: {} ({:?})", e.nombre(), e)),
        }
    }
}

/// Lo que un disco no hace bien.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modelo {
    pub sin_ncq: bool,
    pub sin_descarte: bool,
    /// Se cuelga si un descarte pasa de 128 MiB.
    pub descarte_corto: bool,
    pub sin_ahorro: bool,
    pub sin_fua: bool,
    /// Sectores por orden; 0 = los de siempre.
    pub maximo_sectores: u32,
    /// No se lleva con los controladores de ATI, ni ahorra en los de AMD.
    sin_ncq_en_ati: bool,
}

const NADA: Modelo = Modelo {
    sin_ncq: false,
    sin_descarte: false,
    descarte_corto: false,
    sin_ahorro: false,
    sin_fua: false,
    maximo_sectores: 0,
    sin_ncq_en_ati: false,
};
const NCQ: Modelo = Modelo { sin_ncq: true, ..NADA };
const TRIM: Modelo = Modelo { sin_descarte: true, ..NADA };
const TRIM_CORTO: Modelo = Modelo { descarte_corto: true, ..NADA };
const AHORRO: Modelo = Modelo { sin_ahorro: true, ..NADA };
const FUA: Modelo = Modelo { sin_fua: true, ..NADA };
const FUA_Y_AHORRO: Modelo = Modelo { sin_fua: true, sin_ahorro: true, ..NADA };
const SECTORES_1024: Modelo = Modelo { maximo_sectores: 1024, ..NADA };
const SAMSUNG: Modelo = Modelo { sin_ncq_en_ati: true, ..NADA };

/// Modelo, firmware (vacío = cualquiera) y qué le pasa. `*` es cualquier cosa y
/// `[…]` uno de esos caracteres; vale la primera que coincide.
const MODELOS: &[(&str, &str, Modelo)] = &[
    ("ST380013AS", "3.20", SECTORES_1024),
    ("LITEON CX1-JB*-HP", "", SECTORES_1024),
    ("LITEON EP1-*", "", SECTORES_1024),
    ("DELLBOSS VD", "MV.R00-0", SECTORES_1024),
    ("INTEL SSDSC2K[BG]480G8", "XCV10120", SECTORES_1024),
    ("INTEL SSDSCKKB240G8", "XC311102", SECTORES_1024),
    ("WDC WD740ADFD-00", "", NCQ),
    ("WDC WD740ADFD-00NLR1", "", NCQ),
    ("FUJITSU MHT2060BH", "", NCQ),
    ("Maxtor *", "BANC*", NCQ),
    ("Maxtor 7V300F0", "VA111630", NCQ),
    ("ST380817AS", "3.42", NCQ),
    ("ST3160023AS", "3.42", NCQ),
    ("OCZ CORE_SSD", "02.10104", NCQ),
    ("ST31500341AS", "SD1[56789]", NCQ),
    ("ST31000333AS", "SD1[56789]", NCQ),
    ("ST3640[36]23AS", "SD1[56789]", NCQ),
    ("ST3320[68]13AS", "SD1[56789]", NCQ),
    ("HTS541060G9SA00", "MB3OC60D", NCQ),
    ("HTS541080G9SA00", "MB4OC60D", NCQ),
    ("HTS541010G9SA00", "MBZOC60D", NCQ),
    ("C300-CTFDDAC128MAG", "0001", NCQ),
    ("SuperSSpeed S238*", "", TRIM),
    ("M88V29*", "", TRIM),
    ("SanDisk SD[789]*", "", TRIM_CORTO),
    ("INTEL*SSDSC2CT*", "", FUA),
    ("WDC WD2500JD-*", "", FUA_Y_AHORRO),
    ("WDC*WD2500J*", "", FUA),
    ("Maxtor", "BANC1G10", FUA),
    ("OCZ-VERTEX*", "", FUA),
    ("Samsung SSD 860*", "", SAMSUNG),
    ("Samsung SSD 870*", "", SAMSUNG),
    ("SAMSUNG*MZ7LH*", "", SAMSUNG),
    ("ADATA SU650", "XD0R3C0F", AHORRO),
    ("ADATA SU680", "", AHORRO),
    ("ST1000DM010-2EP102", "", AHORRO),
    ("ST2000DM008-2FR102", "", AHORRO),
    ("ST1000LM024 HN-M101MBB", "", AHORRO),
    ("PIONEER BD-RW   BDR-207M", "", AHORRO),
    ("PIONEER BD-RW   BDR-205", "", AHORRO),
    ("CT*0BX*00SSD1", "", AHORRO),
    ("Crucial_CT512MX100*", "", AHORRO),
    ("Crucial_CT480M500*", "", AHORRO),
    ("Crucial_CT960M500*", "", AHORRO),
    ("R3SL240G", "", AHORRO),
    ("Apacer AS340*", "", AHORRO),
    ("PNY CS900 1TB SSD", "", AHORRO),
    ("MD619HXCLDE3TC", "TCVAID", AHORRO),
    ("MD619GXCLDE3TC", "TCV35D", AHORRO),
    ("SAMSUNG MZMPC128HBFU-000MV", "CXM14M1Q", AHORRO),
    ("SAMSUNG SSD PM830 mSATA *", "CXM13D1Q", AHORRO),
    ("SAMSUNG MZ7TD256HAFV-000L9", "", AHORRO),
    ("SAMSUNG MZ7TE512HMHP-000L1", "EXT06L0Q", AHORRO),
    ("WDC WD800JD-*", "", AHORRO),
    ("WDC WD1200JD-*", "", AHORRO),
    ("WDC WD1600JD-*", "", AHORRO),
    ("WDC WD2000JD-*", "", AHORRO),
    ("WDC WD3000JD-*", "", AHORRO),
    ("WDC WD3200JD-*", "", AHORRO),
    ("WDC WD100EFGX-68CPLN0", "", AHORRO),
    ("WDC WD102KFBX-68M95N0", "", AHORRO),
    ("WDC WD141KFGX-68FH9N0", "", AHORRO),
    ("WD Green 2.5 480GB", "", AHORRO),
];

pub fn modelo(id: &Identificacion, controlador: &Rarezas) -> Modelo {
    let hallada = MODELOS.iter().find(|m| casa(m.0.as_bytes(), id.modelo.as_bytes()) && (m.1.is_empty() || casa(m.1.as_bytes(), id.firmware.as_bytes())));
    let mut m = hallada.map_or(NADA, |m| m.2);
    if m.sin_ncq_en_ati {
        m.sin_ncq |= controlador.fabricante == ATI;
        m.sin_ahorro |= matches!(controlador.fabricante, ATI | AMD);
    }
    m
}

/// Lo que se hace pasar por disco y es la configuración de un multiplicador.
pub fn es_configuracion(modelo: &str) -> bool {
    modelo.starts_with("Config  Disk") || modelo.starts_with("ASMT109x- Config")
}

fn casa(patron: &[u8], texto: &[u8]) -> bool {
    let (mut p, mut t) = (0, 0);
    // Dónde quedó el último `*` y hasta dónde se le dio.
    let mut vuelta: Option<(usize, usize)> = None;
    while t < texto.len() {
        match patron.get(p) {
            Some(b'*') => {
                vuelta = Some((p, t));
                p += 1;
            }
            _ => {
                if let Some(largo) = casa_uno(&patron[p..], texto[t]) {
                    p += largo;
                    t += 1;
                    continue;
                }
                let Some((pv, tv)) = vuelta else { return false };
                vuelta = Some((pv, tv + 1));
                p = pv + 1;
                t = tv + 1;
            }
        }
    }
    patron[p..].iter().all(|&c| c == b'*')
}

/// Si el comienzo de `patron` admite `c`, cuántos bytes del patrón ocupa.
fn casa_uno(patron: &[u8], c: u8) -> Option<usize> {
    if patron.first() != Some(&b'[') {
        return (patron.first() == Some(&c)).then_some(1);
    }
    let cierre = patron.iter().position(|&x| x == b']')?;
    patron[1..cierre].contains(&c).then_some(cierre + 1)
}
