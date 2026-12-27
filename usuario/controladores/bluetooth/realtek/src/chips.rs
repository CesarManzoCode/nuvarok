//! Qué chip es cada combinación de versiones, y qué archivos lleva.

/// Por dónde está colgado.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Via {
    Usb,
    Serie,
}

pub struct Chip {
    pub nombre: &'static str,
    /// `lmp_subver` del chip sin firmware.
    pub lmp: u16,
    /// `hci_rev`.
    pub revision: u16,
    /// `hci_ver`; `None` vale cualquiera.
    pub hci: Option<u8>,
    pub via: Via,
    /// Para los que solo se distinguen por el registro de tipo.
    pub tipo: Option<u8>,
    /// Nombre base del archivo de parches, sin `_fw.bin`.
    pub firmware: &'static str,
    /// Nombre base de la configuración, sin `.bin`.
    pub config: &'static str,
    pub exige_config: bool,
}

macro_rules! chips {
    ($($nombre:literal $lmp:literal $rev:literal $hci:expr, $via:ident $tipo:expr, $fw:literal $cfg:literal $exige:literal;)*) => {
        pub const CHIPS: &[Chip] = &[$(Chip {
            nombre: $nombre,
            lmp: $lmp,
            revision: $rev,
            hci: $hci,
            via: Via::$via,
            tipo: $tipo,
            firmware: $fw,
            config: $cfg,
            exige_config: $exige,
        }),*];
    };
}

chips! {
    "RTL8723A" 0x1200 0x000b Some(6), Usb None, "rtl8723a" "" false;
    "RTL8723BS" 0x8723 0x000b Some(6), Serie None, "rtl8723bs" "rtl8723bs_config" true;
    "RTL8723B" 0x8723 0x000b Some(6), Usb None, "rtl8723b" "rtl8723b_config" false;
    "RTL8723CS-CG" 0x8703 0x000b Some(6), Serie Some(3), "rtl8723cs_cg" "rtl8723cs_cg_config" true;
    "RTL8723CS-VF" 0x8703 0x000b Some(6), Serie Some(4), "rtl8723cs_vf" "rtl8723cs_vf_config" true;
    "RTL8723CS-XX" 0x8703 0x000b Some(6), Serie Some(5), "rtl8723cs_xx" "rtl8723cs_xx_config" true;
    "RTL8723D" 0x8723 0x000d Some(8), Usb None, "rtl8723d" "rtl8723d_config" true;
    "RTL8723DS" 0x8723 0x000d Some(8), Serie None, "rtl8723ds" "rtl8723ds_config" true;
    "RTL8821A" 0x8821 0x000a Some(6), Usb None, "rtl8821a" "rtl8821a_config" false;
    "RTL8821C" 0x8821 0x000c Some(8), Usb None, "rtl8821c" "rtl8821c_config" false;
    "RTL8821CS" 0x8821 0x000c Some(8), Serie None, "rtl8821cs" "rtl8821cs_config" true;
    "RTL8761A" 0x8761 0x000a Some(6), Usb None, "rtl8761a" "rtl8761a_config" false;
    "RTL8761B" 0x8761 0x000b Some(10), Serie None, "rtl8761b" "rtl8761b_config" false;
    "RTL8761BU" 0x8761 0x000b Some(10), Usb None, "rtl8761bu" "rtl8761bu_config" false;
    "RTL8761CU" 0x8761 0x000e None, Usb None, "rtl8761cu" "rtl8761cu_config" false;
    "RTL8822CS" 0x8822 0x000c Some(8), Serie None, "rtl8822cs" "rtl8822cs_config" true;
    "RTL8822CS" 0x8822 0x000c Some(10), Serie None, "rtl8822cs" "rtl8822cs_config" true;
    "RTL8822CU" 0x8822 0x000c Some(10), Usb None, "rtl8822cu" "rtl8822cu_config" false;
    "RTL8822B" 0x8822 0x000b Some(7), Usb None, "rtl8822b" "rtl8822b_config" true;
    "RTL8852AU" 0x8852 0x000a Some(11), Usb None, "rtl8852au" "rtl8852au_config" false;
    "RTL8852BS" 0x8852 0x000b Some(11), Serie None, "rtl8852bs" "rtl8852bs_config" true;
    "RTL8852BU" 0x8852 0x000b Some(11), Usb None, "rtl8852bu" "rtl8852bu_config" false;
    "RTL8852CU" 0x8852 0x000c Some(12), Usb None, "rtl8852cu" "rtl8852cu_config" false;
    "RTL8851BU" 0x8851 0x000b Some(12), Usb None, "rtl8851bu" "rtl8851bu_config" false;
    "RTL8922AU" 0x8922 0x000a Some(12), Usb None, "rtl8922au" "rtl8922au_config" false;
    "RTL8852BTU" 0x8852 0x0087 Some(12), Usb None, "rtl8852btu" "rtl8852btu_config" false;
}
