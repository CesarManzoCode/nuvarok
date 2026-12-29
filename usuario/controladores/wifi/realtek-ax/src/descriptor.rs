//! El descriptor de envío (el «WD»). En los chips 802.11ax es un cuerpo de seis
//! palabras (ocho en el 8852C) y seis de información; en los 802.11be, ocho y
//! ocho. Va delante de la trama por
//! USB y en una página propia por PCIe.

use alloc::vec::Vec;

use realtek_wifi::Via;

use crate::chip::Chip;

/// Las colas del planificador: las de acceso son 0 a 3.
pub const COLA_ALTA: u8 = 0x11;
pub const COLA_GESTION: u8 = 0x12;
/// La gestión por la segunda banda de los 802.11be.
pub const COLA_GESTION_1: u8 = 0x1a;

/// Los canales de envío.
pub const CANAL_GESTION: u8 = 8;
pub const CANAL_ALTA: u8 = 9;
const CANAL_GESTION_1: u8 = 10;

/// El cifrado como lo numera el motor del chip.
#[derive(Clone, Copy)]
pub struct Sellado {
    pub tipo: u8,
    /// Índice de la clave en la trama (0 a 3).
    pub indice: u8,
    /// Entrada de la memoria de claves.
    pub entrada: u8,
    /// Número de paquete: solo donde la cabecera de cifrado la escribe el chip.
    pub numero: Option<u64>,
}

/// Lo que el chip tiene que saber de una trama.
#[derive(Clone, Copy, Default)]
pub struct Descriptor {
    pub canal: u8,
    pub cola: u8,
    pub macid: u8,
    pub puerto: u8,
    /// Bytes de la trama.
    pub largo: u16,
    /// Bytes de la cabecera 802.11.
    pub cabecera: u8,
    pub secuencia: u16,
    pub indicador_tid: bool,
    /// La secuencia la pone el chip (gestión).
    pub numera_el_chip: bool,
    /// Para una sola estación: pide protección con RTS cuando haga falta.
    pub individual: bool,
    /// (tramas por agregado menos una, densidad mínima).
    pub agregar: Option<(u8, u8)>,
    /// Que no se junte con las que siguen.
    pub cortar: bool,
    /// La tasa fija; sin ella la elige el firmware.
    pub tasa: Option<u16>,
    /// El ancho con esa tasa: 0 = 20 MHz, 1 = 40, 2 = 80, 3 = 160.
    pub ancho: u8,
    /// La más baja a la que puede bajar al reintentar.
    pub tasa_minima: u16,
    /// Sin bajar de tasa al reintentar.
    pub sin_bajar: bool,
    pub stbc: bool,
    pub ldpc: bool,
    pub cifrado: Option<Sellado>,
    /// Intentos como mucho.
    pub intentos: Option<u8>,
    /// Pedir el informe de entrega con este número (0 a 15).
    pub informe: Option<u8>,
    /// Entre MLD: el chip pone en la cabecera las direcciones del enlace.
    pub mld: bool,
    /// Sale por el enlace de su MACID; si no, el MACID es el principal y el
    /// chip elige el enlace (solo se mira entre MLD).
    pub enlace_fijo: bool,
}

fn si(v: bool, bit: u32) -> u32 {
    u32::from(v) << bit
}

impl Descriptor {
    /// Añade el descriptor a `salida`. `direcciones` es cuántos trozos de datos
    /// se declaran aparte (solo lo mira el 8852C por PCIe).
    pub fn armar(&self, chip: Chip, via: Via, direcciones: u8, salida: &mut Vec<u8>) {
        if chip.es_be() {
            self.armar_be(chip == Chip::R8922d, via, direcciones, salida);
            return;
        }
        let v1 = chip == Chip::R8852c;
        let numero = self.cifrado.and_then(|c| c.numero);
        let mut cuerpo = [0u32; 8];

        // Si el chip mete la cabecera de cifrado, se le deja sitio (en bloques
        // de ocho bytes).
        let hueco = u32::from(numero.is_some());
        cuerpo[0] = hueco << 24
            | 1 << 22
            | u32::from(self.canal & 0x0f) << 16
            | u32::from(self.cabecera / 2 & 0x1f) << 11
            | si(via != Via::Pcie, 10)
            | si(via != Via::Sdio, 7);
        if !v1 && self.numera_el_chip {
            // Contador de secuencia 1, en modo 1.
            cuerpo[0] |= 1 << 2 | 1;
        }
        if v1 {
            cuerpo[1] = u32::from(direcciones & 0x3f) << 26;
            if let Some(c) = self.cifrado {
                cuerpo[1] |= u32::from(c.indice & 3) << 4 | u32::from(c.tipo & 0x0f);
            }
            if let Some(n) = numero {
                let n = n.to_le_bytes();
                cuerpo[4] = u32::from(n[0]) << 16 | u32::from(n[1]) << 24;
                cuerpo[5] = u32::from_le_bytes([n[2], n[3], n[4], n[5]]);
            }
            if let Some(t) = self.tasa {
                cuerpo[7] = 1 << 31 | u32::from(self.ancho & 3) << 28 | u32::from(t & 0x1ff) << 16;
            }
        }
        cuerpo[2] = u32::from(self.macid & 0x7f) << 24
            | si(self.indicador_tid, 23)
            | u32::from(self.cola & 0x3f) << 17
            | u32::from(self.largo & 0x3fff);
        cuerpo[3] = u32::from(self.secuencia & 0x0fff) | si(self.agregar.is_some(), 12) | si(self.cortar, 13);

        let mut info = [0u32; 6];
        info[0] = si(self.stbc, 12)
            | si(self.ldpc, 11)
            | si(self.sin_bajar, 10)
            | u32::from(self.puerto & 0x7) << 4;
        if !v1 {
            if let Some(t) = self.tasa {
                info[0] |= 1 << 30 | u32::from(self.ancho & 3) << 28 | u32::from(t & 0x1ff) << 16;
            }
        }
        let (tramas, densidad) = self.agregar.unwrap_or((0, 0));
        info[1] = u32::from(tramas) | u32::from(self.tasa_minima & 0x1ff) << 16;
        if let Some(n) = self.intentos {
            info[1] |= 1 << 31 | u32::from(n & 0x3f) << 25;
        }
        info[2] = u32::from(densidad & 0x7) << 18;
        if let Some(c) = self.cifrado {
            info[2] |= 1 << 8 | u32::from(c.entrada);
            if !v1 {
                info[2] |= u32::from(c.tipo & 0x0f) << 9;
            }
        }
        info[3] = si(self.informe.is_some(), 10);
        info[4] = 1 << 31 | si(self.individual, 27) | u32::from(self.informe.unwrap_or(0) & 0x0f);

        let palabras = if v1 { 8 } else { 6 };
        for v in cuerpo.iter().take(palabras).chain(info.iter()) {
            salida.extend_from_slice(&v.to_le_bytes());
        }
    }

    /// El descriptor de los 802.11be: ocho palabras de cuerpo y ocho de
    /// información, con la tasa en doce bits. El 8922D (`d`) mueve la cola, la
    /// estación, el corte del agregado y la entrada de claves.
    fn armar_be(&self, d: bool, via: Via, direcciones: u8, salida: &mut Vec<u8>) {
        let numero = self.cifrado.and_then(|c| c.numero);
        let mut cuerpo = [0u32; 8];
        // Con información de envío y, por PCIe, en su propia página. Donde el
        // chip mete la cabecera de cifrado se le deja sitio.
        cuerpo[0] = u32::from(numero.is_some()) << 24
            | 1 << 22
            | u32::from(self.canal & 0x0f) << 16
            | u32::from(self.cabecera / 2 & 0x1f) << 11
            | si(via == Via::Usb, 10)
            | si(via == Via::Pcie, 7);
        cuerpo[1] = u32::from(direcciones & 0x3f) << 26;
        if let Some(c) = self.cifrado {
            cuerpo[1] |= u32::from(c.indice & 3) << 16 | u32::from(c.tipo & 0x0f) << 12;
        }
        let (estacion, indicador, cola) = if d { (22, 21, 15) } else { (24, 23, 17) };
        cuerpo[2] = u32::from(self.macid) << estacion
            | si(self.indicador_tid, indicador)
            | u32::from(self.cola & 0x3f) << cola
            | si(self.agregar.is_some(), 14)
            | si(self.cortar && !d, 15)
            | u32::from(self.largo & 0x3fff);
        // La secuencia del equipo y, entre MLD, quién elige el enlace.
        cuerpo[3] = u32::from(self.secuencia & 0x0fff)
            | si(self.cortar && d, 14)
            | si(self.mld, 12)
            | si(!self.mld || self.enlace_fijo, 13);
        cuerpo[6] = si(self.mld, 13);
        if let Some(n) = numero {
            let n = n.to_le_bytes();
            cuerpo[4] = u32::from(n[0]) << 16 | u32::from(n[1]) << 24;
            cuerpo[5] = u32::from_le_bytes([n[2], n[3], n[4], n[5]]);
        }
        if let Some(t) = self.tasa {
            cuerpo[7] = 1 << 31 | u32::from(self.ancho & 7) << 28 | u32::from(t & 0x0fff) << 16;
        }

        let mut info = [0u32; 8];
        info[0] = si(self.stbc, 12)
            | si(self.ldpc, 11)
            | si(self.sin_bajar, 10)
            | u32::from(self.puerto & 0x7) << 4;
        if let Some(n) = self.intentos {
            info[0] |= 1 << 22 | u32::from(n & 0x3f) << 16;
        }
        let (tramas, densidad) = self.agregar.unwrap_or((0, 0));
        info[1] = u32::from(tramas) | u32::from(self.tasa_minima & 0x0fff) << 16;
        info[2] = u32::from(densidad & 0x7) << 18;
        if let Some(c) = self.cifrado {
            info[2] |= 1 << if d { 10 } else { 8 } | u32::from(c.entrada);
        }
        info[4] = 1 << 31 | si(self.individual, 27);
        // Por USB el firmware avisa de la entrega de las que lo piden.
        if let Some(n) = self.informe {
            info[1] |= u32::from(n & 0x0f) << 28;
            info[2] |= 1 << 30;
        }

        for v in cuerpo.iter().chain(info.iter()) {
            salida.extend_from_slice(&v.to_le_bytes());
        }
    }
}


/// Por qué canal de envío sale una cola. El 8852A y el 8852C por USB reparten
/// las cuatro de acceso en dos canales.
pub fn canal_de(chip: Chip, via: Via, cola: u8) -> u8 {
    // Por USB, el 8922A junta las colas de acceso de dos en dos: fondo y vídeo
    // por un canal, normal y voz por el otro.
    if via == Via::Usb && chip == Chip::R8922a {
        return match cola {
            COLA_GESTION | COLA_ALTA => CANAL_GESTION,
            COLA_GESTION_1 => CANAL_GESTION_1,
            0 | 3 => 0,
            _ => 2,
        };
    }
    let dos = via == Via::Usb && matches!(chip, Chip::R8852a | Chip::R8852c);
    // El 8922D junta las colas de acceso de dos en dos y manda la alta con la
    // gestión.
    if chip == Chip::R8922d {
        return match cola {
            COLA_GESTION | COLA_ALTA => CANAL_GESTION,
            0 | 1 => 0,
            _ => 2,
        };
    }
    match cola {
        COLA_GESTION => CANAL_GESTION,
        COLA_GESTION_1 => CANAL_GESTION_1,
        COLA_ALTA if dos => CANAL_GESTION,
        COLA_ALTA => CANAL_ALTA,
        0 => 0,
        1 => {
            if dos {
                2
            } else {
                1
            }
        }
        2 => 2,
        _ => {
            if dos {
                0
            } else {
                3
            }
        }
    }
}

/// La cola de una prioridad de 802.1D.
pub fn cola_de_tid(tid: u8) -> u8 {
    match tid & 7 {
        1 | 2 => 1,
        4 | 5 => 2,
        6 | 7 => 3,
        _ => 0,
    }
}

/// La marca de las prioridades altas de cada categoría.
pub fn indicador_de_tid(tid: u8) -> bool {
    matches!(tid & 7, 2 | 3 | 5 | 7)
}
