//! Nombres legibles de las clases PCI (código de clase, subclase e interfaz),
//! para el registro del arranque.

/// Nombre de la clase `clase:subclase:interfaz`. Lo más específico que se
/// conoce; si la subclase no se conoce, el nombre de la clase.
pub fn nombre(clase: u8, subclase: u8, interfaz: u8) -> &'static str {
    match (clase, subclase, interfaz) {
        (0x00, 0x01, _) => "aparato VGA anterior a las clases",
        (0x00, _, _) => "aparato anterior a las clases",

        (0x01, 0x00, _) => "controlador SCSI",
        (0x01, 0x01, _) => "controlador IDE",
        (0x01, 0x02, _) => "controlador de disquete",
        (0x01, 0x04, _) => "controlador RAID",
        (0x01, 0x05, _) => "controlador ATA",
        (0x01, 0x06, 0x01) => "controlador SATA (AHCI)",
        (0x01, 0x06, _) => "controlador SATA",
        (0x01, 0x07, _) => "controlador SAS",
        (0x01, 0x08, 0x02) => "controlador NVMe",
        (0x01, 0x08, _) => "controlador de memoria no volátil",
        (0x01, 0x09, _) => "controlador UFS",
        (0x01, _, _) => "controlador de almacenamiento",

        (0x02, 0x00, _) => "controlador Ethernet",
        (0x02, 0x80, _) => "controlador de red",
        (0x02, _, _) => "controlador de red",

        (0x03, 0x00, 0x00) => "controlador VGA",
        (0x03, 0x00, _) => "controlador de pantalla compatible con VGA",
        (0x03, 0x01, _) => "controlador XGA",
        (0x03, 0x02, _) => "controlador 3D",
        (0x03, _, _) => "controlador de pantalla",

        (0x04, 0x00, _) => "controlador de video",
        (0x04, 0x01, _) => "controlador de audio",
        (0x04, 0x02, _) => "aparato de telefonía",
        (0x04, 0x03, _) => "controlador de audio HD",
        (0x04, _, _) => "controlador multimedia",

        (0x05, 0x00, _) => "controlador de RAM",
        (0x05, 0x01, _) => "controlador de flash",
        (0x05, _, _) => "controlador de memoria",

        (0x06, 0x00, _) => "puente del anfitrión",
        (0x06, 0x01, _) => "puente ISA",
        (0x06, 0x02, _) => "puente EISA",
        (0x06, 0x04, _) => "puente PCI a PCI",
        (0x06, 0x05, _) => "puente PCMCIA",
        (0x06, 0x07, _) => "puente CardBus",
        (0x06, 0x09, _) => "puente PCI a PCI semitransparente",
        (0x06, _, _) => "puente",

        (0x07, 0x00, _) => "controlador serie",
        (0x07, 0x01, _) => "controlador paralelo",
        (0x07, 0x03, _) => "módem",
        (0x07, _, _) => "controlador de comunicaciones",

        (0x08, 0x00, _) => "controlador de interrupciones",
        (0x08, 0x01, _) => "controlador DMA",
        (0x08, 0x02, _) => "temporizador",
        (0x08, 0x03, _) => "reloj de tiempo real",
        (0x08, 0x05, _) => "controlador SD",
        (0x08, 0x06, _) => "IOMMU",
        (0x08, _, _) => "periférico del sistema",

        (0x09, 0x00, _) => "controlador de teclado",
        (0x09, 0x02, _) => "controlador de ratón",
        (0x09, _, _) => "controlador de entrada",

        (0x0A, _, _) => "estación de acoplamiento",
        (0x0B, _, _) => "procesador",

        (0x0C, 0x00, _) => "controlador FireWire",
        (0x0C, 0x03, 0x00) => "controlador USB 1.1 (UHCI)",
        (0x0C, 0x03, 0x10) => "controlador USB 1.1 (OHCI)",
        (0x0C, 0x03, 0x20) => "controlador USB 2 (EHCI)",
        (0x0C, 0x03, 0x30) => "controlador USB 3 (xHCI)",
        (0x0C, 0x03, 0x40) => "controlador USB4",
        (0x0C, 0x03, 0xFE) => "aparato USB",
        (0x0C, 0x03, _) => "controlador USB",
        (0x0C, 0x04, _) => "controlador Fibre Channel",
        (0x0C, 0x05, _) => "controlador SMBus",
        (0x0C, 0x07, _) => "controlador IPMI",
        (0x0C, 0x80, _) => "controlador de bus serie",
        (0x0C, _, _) => "controlador de bus serie",

        (0x0D, 0x11, _) => "controlador Bluetooth",
        (0x0D, 0x80, _) => "controlador inalámbrico",
        (0x0D, _, _) => "controlador inalámbrico",

        (0x0E, _, _) => "controlador de E/S inteligente",
        (0x0F, _, _) => "controlador satelital",

        (0x10, 0x00, _) => "cifrador de red",
        (0x10, _, _) => "controlador de cifrado",

        (0x11, 0x01, _) => "controlador de mediciones",
        (0x11, _, _) => "controlador de adquisición de señales",

        (0x12, _, _) => "acelerador de procesamiento",
        (0x13, _, _) => "instrumentación no esencial",
        (0x40, _, _) => "coprocesador",

        _ => "clase desconocida",
    }
}
