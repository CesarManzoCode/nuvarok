//! Las reglas con que un módulo dice qué aparatos maneja.
//!
//! Una `Regla` es de un bus y compara campos de la `Identidad` de un aparato;
//! los que no nombra valen cualquiera. Se arman con funciones `const`, una por
//! forma de identificar, y se afinan encadenando:
//!
//! ```ignore
//! Regla::pci(0x10ec, 0x8168)                          // fabricante y aparato
//! Regla::pci(0x8086, 0x1533).subsistema(0x8086, 0x3) // una placa concreta
//! Regla::pci(0x1002, 0x7550).revision(0xc0, 0xcf)     // solo esas revisiones
//! Regla::pci_clase(0x01, 0x08, 0x02)                  // cualquier NVMe
//! Regla::pci_fabricante(0x14e4).clase_pci(0x02, 0x00) // toda Ethernet Broadcom
//! Regla::usb(0x0bda, 0x8153)
//! Regla::usb_interfaz(0x0e, 0x01, 0x00)               // cámaras UVC
//! Regla::acpi("PNP0C50")
//! Regla::hda(0x10ec0887)
//! Regla::otro("serio", "psmouse")
//! ```
//!
//! Si varios módulos tienen una regla para un aparato gana la más específica:
//! cada campo comparado suma según cuánto distingue (`PESOS`). Un controlador
//! para un modelo le gana a uno para el fabricante, y ese a uno de clase. A
//! igual suma decide `preferencia` y después el nombre del módulo, para que el
//! resultado sea siempre el mismo.

use alloc::string::String;
use alloc::vec::Vec;

use crate::{Lector, de_fijo, fijo};

/// El bus por el que se conoce a un aparato.
#[repr(u16)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bus {
    Pci = 1,
    Usb = 2,
    Acpi = 3,
    /// Un códec de HD Audio.
    Hda = 4,
    Sdio = 5,
    Virtio = 6,
    Vmbus = 7,
    /// Cualquier otro, por su nombre (`Regla::otro`).
    Otro = 8,
}

impl Bus {
    pub const fn desde(n: u16) -> Option<Bus> {
        Some(match n {
            1 => Bus::Pci,
            2 => Bus::Usb,
            3 => Bus::Acpi,
            4 => Bus::Hda,
            5 => Bus::Sdio,
            6 => Bus::Virtio,
            7 => Bus::Vmbus,
            8 => Bus::Otro,
            _ => return None,
        })
    }

    pub const fn nombre(self) -> &'static str {
        match self {
            Bus::Pci => "PCI",
            Bus::Usb => "USB",
            Bus::Acpi => "ACPI",
            Bus::Hda => "HD Audio",
            Bus::Sdio => "SDIO",
            Bus::Virtio => "virtio",
            Bus::Vmbus => "VMBus",
            Bus::Otro => "otro",
        }
    }
}

/// Campos numéricos de una identidad.
pub const CAMPOS: usize = 8;
/// Bytes del texto de una regla.
pub const LARGO_TEXTO: usize = 56;

/// El texto que lleva la identidad de un aparato HID cuyas colecciones de primer
/// nivel son todas de la página de sensores (0x20): un concentrador de sensores.
pub const HID_SENSORES: &str = "hid-pagina/0020";

/// Lo mismo para la página de FIDO (0xF1D0): una llave de seguridad.
pub const HID_FIDO: &str = "hid-pagina/f1d0";

/// La página de uso que comparten todas las colecciones de primer nivel de un
/// descriptor de informes HID, si la comparten.
pub fn pagina_hid(descriptor: &[u8]) -> Option<u16> {
    let (mut i, mut nivel, mut pagina, mut uso) = (0usize, 0u32, 0u32, None::<u32>);
    let mut comun = None;
    while let Some(&prefijo) = descriptor.get(i) {
        // Un elemento largo: su largo va en el byte que sigue.
        if prefijo == 0xfe {
            i = i.saturating_add(3 + usize::from(*descriptor.get(i + 1)?));
            continue;
        }
        let largo = match prefijo & 3 {
            3 => 4,
            n => usize::from(n),
        };
        let dato = descriptor.get(i + 1..i + 1 + largo)?.iter().rev().fold(0u32, |v, &b| v << 8 | u32::from(b));
        match prefijo & 0xfc {
            0x04 => pagina = dato,
            // El primer uso antes de una colección; de 4 bytes trae su página.
            0x08 if uso.is_none() => uso = Some(if largo == 4 { dato >> 16 } else { pagina }),
            0xa0 => {
                if nivel == 0 {
                    let esta = u16::try_from(uso.unwrap_or(pagina)).ok()?;
                    if comun.is_some_and(|c| c != esta) {
                        return None;
                    }
                    comun = Some(esta);
                }
                nivel = nivel.saturating_add(1);
                uso = None;
            }
            0xc0 => {
                nivel = nivel.saturating_sub(1);
                uso = None;
            }
            // Cualquier elemento principal consume los usos.
            0x80 | 0x90 | 0xb0 => uso = None,
            _ => {}
        }
        i += 1 + largo;
    }
    comun
}

/// Qué va en cada lugar de `Identidad::valores`, por bus.
pub mod campo {
    pub mod pci {
        pub const FABRICANTE: usize = 0;
        pub const APARATO: usize = 1;
        pub const SUBSISTEMA_FABRICANTE: usize = 2;
        pub const SUBSISTEMA: usize = 3;
        /// clase << 16 | subclase << 8 | interfaz.
        pub const CLASE: usize = 4;
    }
    pub mod usb {
        pub const FABRICANTE: usize = 0;
        pub const PRODUCTO: usize = 1;
        /// clase << 16 | subclase << 8 | protocolo del aparato.
        pub const CLASE_APARATO: usize = 2;
        /// clase << 16 | subclase << 8 | protocolo de la interfaz.
        pub const CLASE_INTERFAZ: usize = 3;
        /// `bInterfaceNumber`.
        pub const INTERFAZ: usize = 4;
    }
    pub mod hda {
        /// fabricante << 16 | códec (parámetro 0 del nodo raíz).
        pub const CODEC: usize = 0;
        /// Identificador de subsistema del grupo de audio.
        pub const SUBSISTEMA: usize = 1;
    }
    pub mod sdio {
        pub const FABRICANTE: usize = 0;
        pub const APARATO: usize = 1;
        pub const CLASE: usize = 2;
    }
    pub mod virtio {
        /// Tipo de aparato de la especificación (1 = red, 2 = bloques…).
        pub const TIPO: usize = 0;
        pub const FABRICANTE: usize = 1;
    }
    pub mod vmbus {
        /// Los 16 bytes del tipo de canal, en cuatro palabras little-endian.
        pub const TIPO: usize = 0;
    }
}

/// Cuánto suma cada campo comparado entero, por bus (el índice es `Bus - 1`).
/// Uno comparado en parte suma en proporción a los bits que mira.
const PESOS: [[u32; CAMPOS]; 8] = [
    [160, 320, 80, 640, 60, 0, 0, 0],
    [160, 320, 30, 60, 80, 0, 0, 0],
    [0; CAMPOS],
    [320, 640, 0, 0, 0, 0, 0, 0],
    [160, 320, 60, 0, 0, 0, 0, 0],
    [320, 160, 0, 0, 0, 0, 0, 0],
    [160, 160, 160, 160, 0, 0, 0, 0],
    [0; CAMPOS],
];
/// Los bits que tiene cada campo, para saber qué parte mira una máscara.
const ANCHOS: [[u32; CAMPOS]; 8] = [
    [16, 16, 16, 16, 24, 0, 0, 0],
    [16, 16, 24, 24, 8, 0, 0, 0],
    [0; CAMPOS],
    [32, 32, 0, 0, 0, 0, 0, 0],
    [16, 16, 8, 0, 0, 0, 0, 0],
    [32, 32, 0, 0, 0, 0, 0, 0],
    [32, 32, 32, 32, 0, 0, 0, 0],
    [0; CAMPOS],
];
/// Lo que suma acotar la revisión.
const PESO_REVISION: u32 = 10;
/// Lo que suma un texto igual; un `CID` suma menos cuanto más atrás esté.
const PESO_TEXTO: u32 = 640;

/// Una regla. Sus bytes van tal cual en la ficha del módulo y en los paquetes.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Regla {
    bus: u16,
    preferencia: i16,
    revision_minima: u16,
    revision_maxima: u16,
    valores: [u32; CAMPOS],
    mascaras: [u32; CAMPOS],
    texto: [u8; LARGO_TEXTO],
    dato: u64,
}

const _: () = assert!(size_of::<Regla>() == Regla::BYTES);

impl Regla {
    pub const BYTES: usize = 136;
    /// Una que no elige a nadie, para llenar arreglos.
    pub const VACIA: Regla = Regla::de(Bus::Otro);

    const fn de(bus: Bus) -> Regla {
        Regla {
            bus: bus as u16,
            preferencia: 0,
            revision_minima: 0,
            revision_maxima: u16::MAX,
            valores: [0; CAMPOS],
            mascaras: [0; CAMPOS],
            texto: [0; LARGO_TEXTO],
            dato: 0,
        }
    }

    const fn con(mut self, campo: usize, valor: u32, mascara: u32) -> Regla {
        self.valores[campo] = valor & mascara;
        self.mascaras[campo] = mascara;
        self
    }

    const fn exigir(&self, bus: Bus) {
        assert!(self.bus == bus as u16, "esa parte de la regla es de otro bus");
    }

    // --- PCI ---

    /// Un aparato PCI por fabricante y aparato.
    pub const fn pci(fabricante: u16, aparato: u16) -> Regla {
        Regla::pci_fabricante(fabricante).con(campo::pci::APARATO, aparato as u32, 0xffff)
    }

    /// Cualquier aparato PCI de un fabricante (se suele afinar con `clase_pci`).
    pub const fn pci_fabricante(fabricante: u16) -> Regla {
        Regla::de(Bus::Pci).con(campo::pci::FABRICANTE, fabricante as u32, 0xffff)
    }

    /// Los aparatos PCI de un fabricante cuyo identificador cumple `aparato & mascara == valor`.
    pub const fn pci_mascara(fabricante: u16, valor: u16, mascara: u16) -> Regla {
        Regla::pci_fabricante(fabricante).con(campo::pci::APARATO, valor as u32, mascara as u32)
    }

    /// Cualquier aparato PCI de esa clase, subclase e interfaz.
    pub const fn pci_clase(clase: u8, subclase: u8, interfaz: u8) -> Regla {
        let c = (clase as u32) << 16 | (subclase as u32) << 8 | interfaz as u32;
        Regla::de(Bus::Pci).con(campo::pci::CLASE, c, 0xff_ffff)
    }

    /// Cualquier aparato PCI de esa clase y subclase, sin mirar la interfaz.
    pub const fn pci_subclase(clase: u8, subclase: u8) -> Regla {
        Regla::de(Bus::Pci).clase_pci(clase, subclase)
    }

    /// Exige además la clase y la subclase PCI.
    pub const fn clase_pci(self, clase: u8, subclase: u8) -> Regla {
        self.exigir(Bus::Pci);
        self.con(campo::pci::CLASE, (clase as u32) << 16 | (subclase as u32) << 8, 0xff_ff00)
    }

    /// Exige además el fabricante del subsistema PCI, sea cual sea el modelo.
    pub const fn subfabricante(self, fabricante: u16) -> Regla {
        self.exigir(Bus::Pci);
        self.con(campo::pci::SUBSISTEMA_FABRICANTE, fabricante as u32, 0xffff)
    }

    /// Exige además el subsistema PCI o el de un códec HD Audio.
    pub const fn subsistema(self, fabricante: u16, subsistema: u16) -> Regla {
        if self.bus == Bus::Hda as u16 {
            return self.con(campo::hda::SUBSISTEMA, (fabricante as u32) << 16 | subsistema as u32, u32::MAX);
        }
        self.exigir(Bus::Pci);
        self.con(campo::pci::SUBSISTEMA_FABRICANTE, fabricante as u32, 0xffff)
            .con(campo::pci::SUBSISTEMA, subsistema as u32, 0xffff)
    }

    // --- USB ---

    /// Un aparato USB por fabricante y producto.
    pub const fn usb(fabricante: u16, producto: u16) -> Regla {
        Regla::usb_fabricante(fabricante).con(campo::usb::PRODUCTO, producto as u32, 0xffff)
    }

    /// Cualquier aparato USB de un fabricante.
    pub const fn usb_fabricante(fabricante: u16) -> Regla {
        Regla::de(Bus::Usb).con(campo::usb::FABRICANTE, fabricante as u32, 0xffff)
    }

    /// Cualquier aparato USB con esa clase de aparato.
    pub const fn usb_aparato(clase: u8, subclase: u8, protocolo: u8) -> Regla {
        let c = (clase as u32) << 16 | (subclase as u32) << 8 | protocolo as u32;
        Regla::de(Bus::Usb).con(campo::usb::CLASE_APARATO, c, 0xff_ffff)
    }

    /// Cualquier aparato USB con una interfaz de esa clase.
    pub const fn usb_interfaz(clase: u8, subclase: u8, protocolo: u8) -> Regla {
        Regla::de(Bus::Usb).interfaz_usb(clase, subclase, protocolo)
    }

    /// Como `usb_interfaz`, sin mirar la subclase ni el protocolo.
    pub const fn usb_clase(clase: u8) -> Regla {
        Regla::de(Bus::Usb).con(campo::usb::CLASE_INTERFAZ, (clase as u32) << 16, 0xff_0000)
    }

    /// Como `usb_interfaz`, sin mirar el protocolo.
    pub const fn usb_subclase(clase: u8, subclase: u8) -> Regla {
        Regla::de(Bus::Usb).con(campo::usb::CLASE_INTERFAZ, (clase as u32) << 16 | (subclase as u32) << 8, 0xff_ff00)
    }

    /// Exige además la clase, la subclase y el protocolo de la interfaz USB.
    pub const fn interfaz_usb(self, clase: u8, subclase: u8, protocolo: u8) -> Regla {
        self.exigir(Bus::Usb);
        let c = (clase as u32) << 16 | (subclase as u32) << 8 | protocolo as u32;
        self.con(campo::usb::CLASE_INTERFAZ, c, 0xff_ffff)
    }

    /// Exige además el número de interfaz USB (aparatos compuestos).
    pub const fn numero_interfaz(self, numero: u8) -> Regla {
        self.exigir(Bus::Usb);
        self.con(campo::usb::INTERFAZ, numero as u32, 0xff)
    }

    /// Un concentrador de sensores HID por USB. Se elige por el uso de sus
    /// colecciones (`HID_SENSORES`), sea de quien sea.
    pub const fn usb_hid_sensores() -> Regla {
        let mut r = Regla::usb_clase(3);
        r.texto = fijo(HID_SENSORES);
        r
    }

    /// Una llave FIDO por USB, sea de quien sea: se elige por el uso de su
    /// colección (`HID_FIDO`).
    pub const fn usb_hid_fido() -> Regla {
        let mut r = Regla::usb_clase(3);
        r.texto = fijo(HID_FIDO);
        r
    }

    // --- Los demás ---

    /// Un aparato ACPI cuyo `_HID` o alguno de sus `_CID` es ese. También los
    /// que cuelgan de I²C, SPI, GPIO o un puerto serie y los nombra el ACPI.
    pub const fn acpi(id: &str) -> Regla {
        let mut r = Regla::de(Bus::Acpi);
        r.texto = fijo(id);
        r
    }

    /// Un códec de HD Audio: fabricante << 16 | códec.
    pub const fn hda(codec: u32) -> Regla {
        Regla::de(Bus::Hda).con(campo::hda::CODEC, codec, u32::MAX)
    }

    /// Cualquier códec de HD Audio de un fabricante.
    pub const fn hda_fabricante(fabricante: u16) -> Regla {
        Regla::de(Bus::Hda).con(campo::hda::CODEC, (fabricante as u32) << 16, 0xffff_0000)
    }

    /// Una función SDIO por fabricante y aparato.
    pub const fn sdio(fabricante: u16, aparato: u16) -> Regla {
        Regla::de(Bus::Sdio)
            .con(campo::sdio::FABRICANTE, fabricante as u32, 0xffff)
            .con(campo::sdio::APARATO, aparato as u32, 0xffff)
    }

    /// Cualquier función SDIO de esa clase.
    pub const fn sdio_clase(clase: u8) -> Regla {
        Regla::de(Bus::Sdio).con(campo::sdio::CLASE, clase as u32, 0xff)
    }

    /// Un aparato virtio por su tipo.
    pub const fn virtio(tipo: u32) -> Regla {
        Regla::de(Bus::Virtio).con(campo::virtio::TIPO, tipo, u32::MAX)
    }

    /// Un canal de VMBus por el identificador de su tipo, en el orden de bytes
    /// en que lo entrega el anfitrión.
    pub const fn vmbus(tipo: [u8; 16]) -> Regla {
        let mut r = Regla::de(Bus::Vmbus);
        let mut i = 0;
        while i < 4 {
            let j = i * 4;
            r = r.con(i, u32::from_le_bytes([tipo[j], tipo[j + 1], tipo[j + 2], tipo[j + 3]]), u32::MAX);
            i += 1;
        }
        r
    }

    /// Un aparato de cualquier otro bus: el nombre del bus y el del aparato en
    /// él. Un `*` al final del segundo vale por cualquier resto.
    pub const fn otro(bus: &str, id: &str) -> Regla {
        let mut r = Regla::de(Bus::Otro);
        let (b, i) = (bus.as_bytes(), id.as_bytes());
        assert!(b.len() + 1 + i.len() <= LARGO_TEXTO, "el nombre del bus y el del aparato no caben en la regla");
        let mut n = 0;
        while n < b.len() {
            assert!(b[n] != b'/', "el nombre del bus no puede llevar «/»");
            r.texto[n] = b[n];
            n += 1;
        }
        r.texto[n] = b'/';
        let mut k = 0;
        while k < i.len() {
            r.texto[n + 1 + k] = i[k];
            k += 1;
        }
        r
    }

    // --- Para todas ---

    /// Solo las revisiones de `minima` a `maxima`, las dos incluidas (en USB,
    /// `bcdDevice`).
    pub const fn revision(mut self, minima: u16, maxima: u16) -> Regla {
        self.revision_minima = minima;
        self.revision_maxima = maxima;
        self
    }

    /// Desempata entre dos reglas igual de específicas: gana la mayor.
    pub const fn preferencia(mut self, preferencia: i16) -> Regla {
        self.preferencia = preferencia;
        self
    }

    /// Un número del módulo, que recibe en `Contexto::dato` cuando esta es la
    /// regla que eligió al aparato (la variante del chip, sus particularidades…).
    pub const fn dato(mut self, dato: u64) -> Regla {
        self.dato = dato;
        self
    }

    pub fn bus(&self) -> Option<Bus> {
        Bus::desde(self.bus)
    }

    pub fn valor_dato(&self) -> u64 {
        self.dato
    }

    pub fn valor_preferencia(&self) -> i16 {
        self.preferencia
    }

    /// Cuánto distingue esta regla al aparato, o `None` si no es para él.
    pub fn puntos(&self, id: &Identidad) -> Option<u32> {
        if self.bus != id.bus as u16 || !(self.revision_minima..=self.revision_maxima).contains(&id.revision) {
            return None;
        }
        let bus = usize::from(self.bus).checked_sub(1)?;
        let mut puntos = if self.revision_minima != 0 || self.revision_maxima != u16::MAX { PESO_REVISION } else { 0 };
        for c in 0..CAMPOS {
            let mascara = self.mascaras[c];
            if mascara == 0 {
                continue;
            }
            if id.valores[c] & mascara != self.valores[c] {
                return None;
            }
            let ancho = ANCHOS[bus][c].max(1);
            puntos += (PESOS[bus][c] * mascara.count_ones().min(ancho) / ancho).max(1);
        }
        let texto = de_fijo(&self.texto);
        if !texto.is_empty() {
            puntos += self.puntos_texto(texto, id)?;
        }
        // Una regla que no compara nada no elige a nadie.
        (puntos != 0).then_some(puntos)
    }

    fn puntos_texto(&self, texto: &str, id: &Identidad) -> Option<u32> {
        if let Some(inicio) = texto.strip_suffix('*').filter(|_| self.bus == Bus::Otro as u16) {
            return id.textos.iter().any(|t| t.starts_with(inicio)).then_some(inicio.len() as u32);
        }
        let lugar = id.textos.iter().position(|t| t.eq_ignore_ascii_case(texto))?;
        Some(PESO_TEXTO.saturating_sub((lugar as u32).saturating_mul(10)).max(100))
    }

    pub fn a_bytes(&self) -> [u8; Regla::BYTES] {
        let mut b = [0u8; Regla::BYTES];
        b[0..2].copy_from_slice(&self.bus.to_le_bytes());
        b[2..4].copy_from_slice(&self.preferencia.to_le_bytes());
        b[4..6].copy_from_slice(&self.revision_minima.to_le_bytes());
        b[6..8].copy_from_slice(&self.revision_maxima.to_le_bytes());
        for c in 0..CAMPOS {
            b[8 + 4 * c..12 + 4 * c].copy_from_slice(&self.valores[c].to_le_bytes());
            b[40 + 4 * c..44 + 4 * c].copy_from_slice(&self.mascaras[c].to_le_bytes());
        }
        const DATO: usize = 72 + LARGO_TEXTO;
        b[72..DATO].copy_from_slice(&self.texto);
        b[DATO..].copy_from_slice(&self.dato.to_le_bytes());
        b
    }

    /// Lee los bytes de una regla; `None` si faltan o si el bus no se conoce.
    pub fn leer(bytes: &[u8]) -> Option<Regla> {
        let mut l = Lector::nuevo(bytes);
        let bus = l.u16()?;
        Bus::desde(bus)?;
        let preferencia = l.u16()? as i16;
        let (revision_minima, revision_maxima) = (l.u16()?, l.u16()?);
        let mut valores = [0u32; CAMPOS];
        let mut mascaras = [0u32; CAMPOS];
        for v in valores.iter_mut().chain(mascaras.iter_mut()) {
            *v = l.u32()?;
        }
        let texto = l.fijo()?;
        let dato = l.u64()?;
        Some(Regla { bus, preferencia, revision_minima, revision_maxima, valores, mascaras, texto, dato })
    }
}

/// Lo que se sabe de un aparato para buscarle controlador.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identidad {
    pub bus: Bus,
    /// Según `campo`.
    pub valores: [u32; CAMPOS],
    pub revision: u16,
    /// En ACPI, el `_HID` y detrás los `_CID` en su orden; en los demás buses
    /// sin campos propios, `bus/aparato`.
    pub textos: Vec<String>,
}

/// Textos de una identidad como mucho.
const MAX_TEXTOS: usize = 64;

impl Identidad {
    fn de(bus: Bus, primeros: &[u32], revision: u16) -> Identidad {
        let mut valores = [0u32; CAMPOS];
        for (v, p) in valores.iter_mut().zip(primeros) {
            *v = *p;
        }
        Identidad { bus, valores, revision, textos: Vec::new() }
    }

    /// `clase` = clase << 16 | subclase << 8 | interfaz.
    pub fn pci(fabricante: u16, aparato: u16, subsistema: (u16, u16), clase: u32, revision: u8) -> Identidad {
        let v = [u32::from(fabricante), u32::from(aparato), u32::from(subsistema.0), u32::from(subsistema.1), clase];
        Identidad::de(Bus::Pci, &v, u16::from(revision))
    }

    /// Una interfaz de un aparato USB. Las dos clases van como en `campo::usb`.
    pub fn usb(fabricante: u16, producto: u16, version: u16, clase_aparato: u32, clase_interfaz: u32, interfaz: u8) -> Identidad {
        let v = [u32::from(fabricante), u32::from(producto), clase_aparato, clase_interfaz, u32::from(interfaz)];
        Identidad::de(Bus::Usb, &v, version)
    }

    /// `ids`: el `_HID` primero y después los `_CID`.
    pub fn acpi(ids: &[&str]) -> Identidad {
        Identidad { textos: ids.iter().map(|t| String::from(*t)).collect(), ..Identidad::de(Bus::Acpi, &[], 0) }
    }

    pub fn hda(codec: u32, subsistema: u32, revision: u16) -> Identidad {
        Identidad::de(Bus::Hda, &[codec, subsistema], revision)
    }

    pub fn sdio(fabricante: u16, aparato: u16, clase: u8) -> Identidad {
        Identidad::de(Bus::Sdio, &[u32::from(fabricante), u32::from(aparato), u32::from(clase)], 0)
    }

    /// El número de una función SDIO va donde la revisión: un módulo cuyo chip
    /// usa varias elige la que toma con `Regla::revision`.
    pub fn en_funcion(mut self, funcion: u8) -> Identidad {
        self.revision = u16::from(funcion);
        self
    }

    pub fn virtio(tipo: u32, fabricante: u32) -> Identidad {
        Identidad::de(Bus::Virtio, &[tipo, fabricante], 0)
    }

    pub fn vmbus(tipo: [u8; 16]) -> Identidad {
        let mut v = [0u32; 4];
        for (p, t) in v.iter_mut().zip(tipo.chunks_exact(4)) {
            *p = u32::from_le_bytes([t[0], t[1], t[2], t[3]]);
        }
        Identidad::de(Bus::Vmbus, &v, 0)
    }

    /// Un aparato de otro bus, por los nombres con que se lo conoce ahí.
    pub fn otro(bus: &str, ids: &[&str]) -> Identidad {
        Identidad { textos: ids.iter().map(|i| alloc::format!("{}/{}", bus, i)).collect(), ..Identidad::de(Bus::Otro, &[], 0) }
    }

    /// Con el descriptor de informes de un aparato HID, anota delante lo que se
    /// elige por sus usos: pesa más que sus nombres genéricos.
    pub fn anotar_hid(&mut self, descriptor: &[u8]) {
        let texto = match pagina_hid(descriptor) {
            Some(0x20) => HID_SENSORES,
            Some(0xf1d0) => HID_FIDO,
            _ => return,
        };
        self.textos.insert(0, String::from(texto));
    }

    /// Cómo se lo nombra en los mensajes.
    pub fn describir(&self) -> String {
        let v = &self.valores;
        match self.bus {
            Bus::Pci => alloc::format!("PCI {:04x}:{:04x} (subsistema {:04x}:{:04x}, clase {:06x}, revisión {:02x})", v[0], v[1], v[2], v[3], v[4], self.revision),
            Bus::Usb => alloc::format!("USB {:04x}:{:04x} (versión {:04x}, clase {:06x}, interfaz {} de clase {:06x})", v[0], v[1], self.revision, v[2], v[4], v[3]),
            Bus::Hda => alloc::format!("códec HD Audio {:08x} (subsistema {:08x}, revisión {:04x})", v[0], v[1], self.revision),
            Bus::Sdio => alloc::format!("SDIO {:04x}:{:04x} (clase {:02x})", v[0], v[1], v[2]),
            Bus::Virtio => alloc::format!("virtio de tipo {} (fabricante {:04x})", v[0], v[1]),
            Bus::Vmbus => alloc::format!("VMBus {:08x}{:08x}{:08x}{:08x}", v[0], v[1], v[2], v[3]),
            Bus::Acpi | Bus::Otro => alloc::format!("{} {}", self.bus.nombre(), self.textos.join(", ")),
        }
    }

    pub fn a_bytes(&self) -> Vec<u8> {
        let mut b = Vec::with_capacity(40);
        b.extend_from_slice(&(self.bus as u16).to_le_bytes());
        b.extend_from_slice(&self.revision.to_le_bytes());
        for v in &self.valores {
            b.extend_from_slice(&v.to_le_bytes());
        }
        let textos = &self.textos[..self.textos.len().min(MAX_TEXTOS)];
        b.extend_from_slice(&(textos.len() as u32).to_le_bytes());
        for t in textos {
            let t = &t.as_bytes()[..t.len().min(usize::from(u16::MAX))];
            b.extend_from_slice(&(t.len() as u16).to_le_bytes());
            b.extend_from_slice(t);
        }
        b
    }

    pub fn leer(bytes: &[u8]) -> Option<Identidad> {
        let mut l = Lector::nuevo(bytes);
        let bus = Bus::desde(l.u16()?)?;
        let revision = l.u16()?;
        let mut valores = [0u32; CAMPOS];
        for v in valores.iter_mut() {
            *v = l.u32()?;
        }
        let cantidad = l.u32()? as usize;
        if cantidad > MAX_TEXTOS {
            return None;
        }
        let mut textos = Vec::with_capacity(cantidad);
        for _ in 0..cantidad {
            let largo = usize::from(l.u16()?);
            textos.push(String::from(core::str::from_utf8(l.tomar(largo)?).ok()?));
        }
        Some(Identidad { bus, valores, revision, textos })
    }
}
