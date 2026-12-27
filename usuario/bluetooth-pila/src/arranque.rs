//! La puesta en marcha del controlador Bluetooth: `HCI_Reset`, lo que dice de
//! sí y lo que se le configura, una orden tras otra.

use alloc::vec;
use alloc::vec::Vec;

use crate::datos::{Lector, juntar, u16_en};
use crate::hci::{Clase, Hci, orden};

/// Lo que el controlador Bluetooth dice de sí.
#[derive(Clone, Default)]
pub struct Info {
    /// Versión HCI (6 es 4.0, 12 es 5.3, 13 es 5.4).
    pub version: u8,
    pub fabricante: u16,
    pub direccion: [u8; 6],
    ordenes: Vec<u8>,
    caracteristicas: [u8; 8],
    le_caracteristicas: [u8; 8],
}

impl Info {
    /// Un bit de «Supported Commands».
    fn orden(&self, octeto: usize, bit: u8) -> bool {
        self.ordenes.get(octeto).is_some_and(|o| o & (1 << bit) != 0)
    }

    fn lmp(&self, bit: usize) -> bool {
        self.caracteristicas.get(bit / 8).is_some_and(|o| o & (1 << (bit % 8)) != 0)
    }

    /// Un bit de «LE Supported Features».
    fn le_bit(&self, bit: usize) -> bool {
        self.le_caracteristicas.get(bit / 8).is_some_and(|o| o & (1 << (bit % 8)) != 0)
    }

    pub fn bredr(&self) -> bool {
        !self.lmp(37)
    }

    pub fn le(&self) -> bool {
        self.lmp(38)
    }

    pub fn ssp(&self) -> bool {
        self.lmp(51)
    }

    /// Secure Connections en BR/EDR.
    pub fn conexiones_seguras(&self) -> bool {
        self.orden(32, 3)
    }

    /// BR/EDR admite paquetes sin vaciado automático.
    pub fn sin_vaciado(&self) -> bool {
        self.lmp(54)
    }

    pub fn phy_2m(&self) -> bool {
        self.le_bit(8)
    }

    pub fn phy_codificada(&self) -> bool {
        self.le_bit(11)
    }

    pub fn anuncios_extendidos(&self) -> bool {
        self.le_bit(12) && self.orden(36, 2)
    }

    pub fn busqueda_extendida(&self) -> bool {
        self.le_bit(12) && self.orden(37, 5) && self.orden(37, 6)
    }

    pub fn conexion_extendida(&self) -> bool {
        self.le_bit(12) && self.orden(37, 7)
    }

    pub fn largo_de_datos(&self) -> bool {
        self.le_bit(5)
    }

    pub fn cis_central(&self) -> bool {
        self.le_bit(28)
    }

    pub fn cis_periferico(&self) -> bool {
        self.le_bit(29)
    }

    pub fn emite_big(&self) -> bool {
        self.le_bit(30)
    }

    /// Recibe difusiones (Synchronized Receiver).
    pub fn recibe_big(&self) -> bool {
        self.le_bit(31)
    }

    fn iso(&self) -> bool {
        self.cis_central() || self.cis_periferico() || self.emite_big() || self.le_bit(31)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Paso {
    Reinicio,
    Ajustes,
    Version,
    Ordenes,
    Caracteristicas,
    Direccion,
    Buferes,
    LeBuferes,
    LeCaracteristicas,
    Mascara,
    LeMascara,
    LeAnfitrion,
    LeIso,
    Phy,
    LargoDeDatos,
    Ssp,
    Seguras,
    ModoBusqueda,
    Politica,
    Clase,
    Listo,
}

const PASOS: [Paso; 21] = [
    Paso::Reinicio,
    Paso::Ajustes,
    Paso::Version,
    Paso::Ordenes,
    Paso::Caracteristicas,
    Paso::Direccion,
    Paso::Buferes,
    Paso::LeCaracteristicas,
    Paso::LeBuferes,
    Paso::Mascara,
    Paso::LeMascara,
    Paso::LeAnfitrion,
    Paso::LeIso,
    Paso::Phy,
    Paso::LargoDeDatos,
    Paso::Ssp,
    Paso::Seguras,
    Paso::ModoBusqueda,
    Paso::Politica,
    Paso::Clase,
    Paso::Listo,
];

/// El avance de la puesta en marcha.
#[derive(Default)]
pub struct Arranque {
    paso: usize,
    /// Órdenes del paso en curso que faltan por contestar.
    esperadas: Vec<u16>,
    pub info: Info,
    /// Órdenes de fabricante que van tras el reinicio.
    ajustes: Vec<Vec<u8>>,
    clase: u32,
}

/// Cómo terminó un paso.
pub enum Avance {
    Sigue,
    Listo,
    /// Una orden imprescindible falló.
    Fallo(u16, u8),
}

impl Arranque {
    /// Empieza de cero.
    pub fn empezar(&mut self, hci: &mut Hci, ajustes: Vec<Vec<u8>>, clase: u32) {
        *self = Arranque { ajustes, clase, ..Arranque::default() };
        hci.olvidar_todo();
        self.mandar_paso(hci);
    }

    pub fn listo(&self) -> bool {
        PASOS.get(self.paso) == Some(&Paso::Listo)
    }

    fn mandar_paso(&mut self, hci: &mut Hci) {
        while let Some(&paso) = PASOS.get(self.paso) {
            if paso == Paso::Listo {
                return;
            }
            if paso == Paso::Ajustes {
                for a in &self.ajustes {
                    if let Some(c) = a.get(..2) {
                        self.esperadas.push(u16::from_le_bytes([c[0], c[1]]));
                        hci.mandar_armada(a.clone());
                    }
                }
            } else if let Some((codigo, parametros)) = self.orden_de(paso) {
                self.esperadas.push(codigo);
                hci.mandar(codigo, &parametros);
            }
            if !self.esperadas.is_empty() {
                return;
            }
            self.paso += 1;
        }
    }

    /// La orden de un paso, o `None` si a este chip no le toca.
    fn orden_de(&self, paso: Paso) -> Option<(u16, Vec<u8>)> {
        let i = &self.info;
        let nada = Vec::new;
        Some(match paso {
            Paso::Ajustes | Paso::Listo => return None,
            Paso::Reinicio => (orden::RESET, nada()),
            Paso::Version => (orden::READ_LOCAL_VERSION, nada()),
            Paso::Ordenes => (orden::READ_LOCAL_COMMANDS, nada()),
            Paso::Caracteristicas => (orden::READ_LOCAL_FEATURES, nada()),
            Paso::Direccion => (orden::READ_BD_ADDR, nada()),
            Paso::Buferes => {
                i.bredr().then_some(())?;
                (orden::READ_BUFFER_SIZE, nada())
            }
            Paso::LeCaracteristicas => {
                i.le().then_some(())?;
                (orden::LE_READ_LOCAL_FEATURES, nada())
            }
            Paso::LeBuferes => {
                i.le().then_some(())?;
                // La versión 2 dice además los búferes de ISO.
                let v2 = i.iso() && i.orden(41, 5);
                (if v2 { orden::LE_READ_BUFFER_SIZE_V2 } else { orden::LE_READ_BUFFER_SIZE }, nada())
            }
            // Los eventos que entiende el equipo (volumen 4, parte E, 7.3.1).
            Paso::Mascara => (orden::SET_EVENT_MASK, 0x3dbf_f807_fffb_ffffu64.to_le_bytes().to_vec()),
            Paso::LeMascara => {
                i.le().then_some(())?;
                let bits = [0u32, 1, 2, 3, 4, 5, 6, 9, 11, 12, 13, 14, 15, 17, 19, 24, 25, 26, 27, 28, 29, 33];
                let mascara = bits.iter().fold(0u64, |m, &b| m | 1 << b);
                (orden::LE_SET_EVENT_MASK, mascara.to_le_bytes().to_vec())
            }
            Paso::LeAnfitrion => {
                (i.le() && i.bredr()).then_some(())?;
                (orden::WRITE_LE_HOST_SUPPORT, vec![1, 0])
            }
            // El anfitrión anuncia que entiende canales isócronos (bit 32).
            Paso::LeIso => {
                ((i.cis_central() || i.cis_periferico()) && i.orden(44, 1)).then_some(())?;
                (orden::LE_SET_HOST_FEATURE, vec![32, 1])
            }
            Paso::Phy => {
                ((i.phy_2m() || i.phy_codificada()) && i.orden(35, 5)).then_some(())?;
                let phys = 1 | u8::from(i.phy_2m()) << 1 | u8::from(i.phy_codificada()) << 2;
                (orden::LE_SET_DEFAULT_PHY, vec![0, phys, phys])
            }
            Paso::LargoDeDatos => {
                i.largo_de_datos().then_some(())?;
                (orden::LE_WRITE_DEFAULT_DATA_LENGTH, juntar(&[&251u16.to_le_bytes(), &2120u16.to_le_bytes()]))
            }
            Paso::Ssp => {
                (i.bredr() && i.ssp()).then_some(())?;
                (orden::WRITE_SIMPLE_PAIRING, vec![1])
            }
            Paso::Seguras => {
                (i.bredr() && i.ssp() && i.orden(32, 3)).then_some(())?;
                (orden::WRITE_SECURE_CONNECTIONS, vec![1])
            }
            Paso::ModoBusqueda => {
                i.bredr().then_some(())?;
                // 2: con respuesta ampliada; 1: con intensidad.
                let modo = if i.lmp(48) { 2 } else { u8::from(i.lmp(30)) };
                (modo != 0).then_some(())?;
                (orden::WRITE_INQUIRY_MODE, vec![modo])
            }
            Paso::Politica => {
                i.bredr().then_some(())?;
                // Cambio de papel y modo de bajo consumo (sniff).
                (orden::WRITE_DEFAULT_LINK_POLICY, 0x0005u16.to_le_bytes().to_vec())
            }
            Paso::Clase => {
                i.bredr().then_some(())?;
                (orden::WRITE_CLASS_OF_DEVICE, self.clase.to_le_bytes()[..3].to_vec())
            }
        })
    }

    /// Una respuesta: `datos` son los parámetros devueltos, con el estado.
    pub fn respuesta(&mut self, hci: &mut Hci, codigo: u16, datos: &[u8]) -> Avance {
        let Some(lugar) = self.esperadas.iter().position(|&c| c == codigo) else { return Avance::Sigue };
        self.esperadas.remove(lugar);
        let Some(&paso) = PASOS.get(self.paso) else { return Avance::Sigue };
        let estado = datos.first().copied().unwrap_or(0);
        if estado != 0 {
            // Sin lo que dice de sí no se puede usar; lo demás es opcional.
            if matches!(
                paso,
                Paso::Reinicio | Paso::Version | Paso::Caracteristicas | Paso::Direccion | Paso::Buferes | Paso::LeBuferes
            ) {
                return Avance::Fallo(codigo, estado);
            }
        } else {
            self.anotar(hci, paso, codigo, datos.get(1..).unwrap_or(&[]));
        }
        if self.esperadas.is_empty() {
            self.paso += 1;
            self.mandar_paso(hci);
        }
        if self.listo() { Avance::Listo } else { Avance::Sigue }
    }

    fn anotar(&mut self, hci: &mut Hci, paso: Paso, codigo: u16, d: &[u8]) {
        let i = &mut self.info;
        let mut l = Lector::nuevo(d);
        match paso {
            Paso::Version => {
                i.version = l.u8().unwrap_or(0);
                i.fabricante = u16_en(d, 4);
            }
            Paso::Ordenes => i.ordenes = d.to_vec(),
            Paso::Caracteristicas => i.caracteristicas = l.arreglo().unwrap_or_default(),
            Paso::LeCaracteristicas => i.le_caracteristicas = l.arreglo().unwrap_or_default(),
            Paso::Direccion => i.direccion = l.arreglo().unwrap_or_default(),
            // ACL: largo, SCO: largo, cuántos ACL, cuántos SCO.
            Paso::Buferes => hci.fijar_bufer(Clase::Bredr, u16_en(d, 0), u16_en(d, 3)),
            Paso::LeBuferes => {
                let cuantos = d.get(2).copied().unwrap_or(0);
                hci.fijar_bufer(Clase::Le, u16_en(d, 0), u16::from(cuantos));
                if codigo == orden::LE_READ_BUFFER_SIZE_V2 {
                    let iso = d.get(5).copied().unwrap_or(0);
                    hci.fijar_bufer(Clase::Iso, u16_en(d, 3), u16::from(iso));
                }
            }
            _ => {}
        }
    }
}
