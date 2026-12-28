//! Las generaciones de DSP de audio de Intel: con qué identificadores se
//! reconoce cada una, cómo se arranca y de dónde salen su firmware y su
//! topología.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// La familia de hardware: decide los registros y la secuencia de arranque.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gen {
    /// Bay Trail y Cherry Trail: aparato ACPI con la memoria del DSP a la vista.
    Atom,
    /// Broadwell: ACPI, con su propia secuencia de energía.
    Broadwell,
    /// cAVS 1.5+ (Apollo Lake, Gemini Lake): IPC por HIPCI.
    Cavs15,
    /// cAVS 1.8, 2.0 y 2.5 (Cannon Lake a Raptor Lake): IPC por HIPCIDR.
    Cavs,
    /// ACE 1.x (Meteor y Arrow Lake).
    Ace1,
    /// ACE 2 y 3 (Lunar y Panther Lake).
    Ace2,
}

impl Gen {
    /// Las que arrancan cargando el firmware por un flujo HDA.
    pub fn es_hda(self) -> bool {
        !matches!(self, Gen::Atom | Gen::Broadwell)
    }

    pub fn es_ace(self) -> bool {
        matches!(self, Gen::Ace1 | Gen::Ace2)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Plataforma {
    pub gen_: Gen,
    /// El nombre con que van su firmware y sus topologías («adl», «tgl-h»).
    pub nombre: &'static str,
    /// El nombre del firmware IPC 3, si la generación lo usa por defecto.
    pub ipc3: Option<&'static str>,
    /// La carpeta y el archivo del firmware IPC 4, si lo hay.
    pub ipc4: Option<(&'static str, &'static str)>,
}

const fn hda(gen_: Gen, nombre: &'static str, ipc3: Option<&'static str>, ipc4: Option<(&'static str, &'static str)>) -> Plataforma {
    Plataforma { gen_, nombre, ipc3, ipc4 }
}

/// Cada identificador PCI de Intel con DSP de audio.
pub const PCI: &[(u16, Plataforma)] = &[
    (0x5a98, hda(Gen::Cavs15, "apl", Some("sof-apl.ri"), Some(("avs/apl", "dsp_basefw.bin")))),
    (0x3198, hda(Gen::Cavs15, "glk", Some("sof-glk.ri"), Some(("avs/glk", "dsp_basefw.bin")))),
    (0x9dc8, hda(Gen::Cavs, "cnl", Some("sof-cnl.ri"), Some(("avs/cnl", "dsp_basefw.bin")))),
    (0xa348, hda(Gen::Cavs, "cfl", Some("sof-cfl.ri"), Some(("avs/cnl", "dsp_basefw.bin")))),
    (0x02c8, hda(Gen::Cavs, "cml", Some("sof-cml.ri"), Some(("avs/cnl", "dsp_basefw.bin")))),
    (0x06c8, hda(Gen::Cavs, "cml", Some("sof-cml.ri"), Some(("avs/cnl", "dsp_basefw.bin")))),
    (0xa3f0, hda(Gen::Cavs, "cml", Some("sof-cml.ri"), Some(("avs/cnl", "dsp_basefw.bin")))),
    (0x34c8, hda(Gen::Cavs, "icl", Some("sof-icl.ri"), Some(("avs/icl", "dsp_basefw.bin")))),
    (0x3dc8, hda(Gen::Cavs, "icl", Some("sof-icl.ri"), Some(("avs/icl", "dsp_basefw.bin")))),
    (0x38c8, hda(Gen::Cavs, "jsl", Some("sof-jsl.ri"), Some(("avs/jsl", "dsp_basefw.bin")))),
    (0x4dc8, hda(Gen::Cavs, "jsl", Some("sof-jsl.ri"), Some(("avs/jsl", "dsp_basefw.bin")))),
    (0xa0c8, hda(Gen::Cavs, "tgl", Some("sof-tgl.ri"), Some(("sof-ipc4/tgl", "sof-tgl.ri")))),
    (0x43c8, hda(Gen::Cavs, "tgl-h", Some("sof-tgl-h.ri"), Some(("sof-ipc4/tgl-h", "sof-tgl-h.ri")))),
    (0x4b55, hda(Gen::Cavs, "ehl", Some("sof-ehl.ri"), Some(("sof-ipc4/ehl", "sof-ehl.ri")))),
    (0x4b58, hda(Gen::Cavs, "ehl", Some("sof-ehl.ri"), Some(("sof-ipc4/ehl", "sof-ehl.ri")))),
    (0x7ad0, hda(Gen::Cavs, "adl-s", Some("sof-adl-s.ri"), Some(("sof-ipc4/adl-s", "sof-adl-s.ri")))),
    (0x7a50, hda(Gen::Cavs, "rpl-s", Some("sof-rpl-s.ri"), Some(("sof-ipc4/rpl-s", "sof-rpl-s.ri")))),
    (0x51c8, hda(Gen::Cavs, "adl", Some("sof-adl.ri"), Some(("sof-ipc4/adl", "sof-adl.ri")))),
    (0x51c9, hda(Gen::Cavs, "adl", Some("sof-adl.ri"), Some(("sof-ipc4/adl", "sof-adl.ri")))),
    (0x51cc, hda(Gen::Cavs, "adl", Some("sof-adl.ri"), Some(("sof-ipc4/adl", "sof-adl.ri")))),
    (0x51cd, hda(Gen::Cavs, "adl", Some("sof-adl.ri"), Some(("sof-ipc4/adl", "sof-adl.ri")))),
    (0x51ca, hda(Gen::Cavs, "rpl", Some("sof-rpl.ri"), Some(("sof-ipc4/rpl", "sof-rpl.ri")))),
    (0x51cb, hda(Gen::Cavs, "rpl", Some("sof-rpl.ri"), Some(("sof-ipc4/rpl", "sof-rpl.ri")))),
    (0x51ce, hda(Gen::Cavs, "rpl", Some("sof-rpl.ri"), Some(("sof-ipc4/rpl", "sof-rpl.ri")))),
    (0x51cf, hda(Gen::Cavs, "rpl", Some("sof-rpl.ri"), Some(("sof-ipc4/rpl", "sof-rpl.ri")))),
    (0x54c8, hda(Gen::Cavs, "adl-n", Some("sof-adl-n.ri"), Some(("sof-ipc4/adl-n", "sof-adl-n.ri")))),
    (0x7e28, hda(Gen::Ace1, "mtl", None, Some(("sof-ipc4/mtl", "sof-mtl.ri")))),
    (0x7728, hda(Gen::Ace1, "arl", None, Some(("sof-ipc4/arl", "sof-arl.ri")))),
    (0x7f50, hda(Gen::Ace1, "arl-s", None, Some(("sof-ipc4/arl-s", "sof-arl-s.ri")))),
    (0xa828, hda(Gen::Ace2, "lnl", None, Some(("sof-ipc4/lnl", "sof-lnl.ri")))),
    (0xe428, hda(Gen::Ace2, "ptl", None, Some(("sof-ipc4/ptl", "sof-ptl.ri")))),
    (0xe328, hda(Gen::Ace2, "ptl", None, Some(("sof-ipc4/ptl", "sof-ptl.ri")))),
    (0x4d28, hda(Gen::Ace2, "wcl", None, Some(("sof-ipc4/wcl", "sof-wcl.ri")))),
];

/// Los DSP que no son PCI, por su `_HID`.
pub const ACPI: &[(&str, Plataforma)] = &[
    ("80860F28", Plataforma { gen_: Gen::Atom, nombre: "byt", ipc3: Some("sof-byt.ri"), ipc4: None }),
    ("808622A8", Plataforma { gen_: Gen::Atom, nombre: "cht", ipc3: Some("sof-cht.ri"), ipc4: None }),
    ("INT3438", Plataforma { gen_: Gen::Broadwell, nombre: "bdw", ipc3: Some("sof-bdw.ri"), ipc4: None }),
];

/// Los firmware que puede pedir el módulo (la lista de `modulo!`).
pub const FIRMWARE: &[&str] = &[
    "intel/sof/*.ri",
    "intel/sof-ipc4/*/*.ri",
    "intel/avs/*/dsp_basefw.bin",
    "intel/sof-tplg/*.tplg",
    "intel/sof-ace-tplg/*.tplg",
    "intel/sof-ipc4-tplg/*.tplg",
    "intel/avs-tplg/*.tplg",
    // Los que piden los códecs SoundWire incluidos.
    "cs42l43.bin",
    "dsm_param.bin",
    "cirrus/cs35l5*",
    "cirrus/cs35l6*",
    "cs35l5*",
    "cs35l6*",
];

impl Plataforma {
    pub fn de_pci(dispositivo: u16) -> Option<Plataforma> {
        PCI.iter().find(|(id, _)| *id == dispositivo).map(|(_, p)| *p)
    }

    pub fn de_acpi(ids: &[String]) -> Option<Plataforma> {
        ACPI.iter().find(|(hid, _)| ids.iter().any(|i| i.eq_ignore_ascii_case(hid))).map(|(_, p)| *p)
    }

    /// Los firmware que sirven, en orden de preferencia, con su IPC (3 o 4).
    pub fn firmwares(&self) -> Vec<(u8, String)> {
        let mut v = Vec::new();
        if let Some(f) = self.ipc3 {
            v.push((3, format!("intel/sof/{f}")));
        }
        if let Some((carpeta, f)) = self.ipc4 {
            v.push((4, format!("intel/{carpeta}/{f}")));
        }
        v
    }

    /// La carpeta de las topologías de ese IPC.
    pub fn carpeta_topologias(&self, ipc: u8) -> &'static str {
        match ipc {
            3 => "intel/sof-tplg",
            _ if self.ipc4.is_some_and(|(c, _)| c.starts_with("avs/")) => "intel/avs-tplg",
            _ => "intel/sof-ipc4-tplg",
        }
    }
}
