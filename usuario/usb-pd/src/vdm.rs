//! Mensajes propios del fabricante estructurados, DisplayPort sobre USB-C,
//! Thunderbolt 3 y el objeto de `Enter_USB`.

use alloc::vec::Vec;

/// SVID de la especificación de PD (descubrimiento).
pub const SVID_PD: u16 = 0xff00;
/// DisplayPort Alt Mode.
pub const SVID_DP: u16 = 0xff01;
/// Thunderbolt 3.
pub const SVID_TBT: u16 = 0x8087;

pub mod orden {
    pub const IDENTIDAD: u8 = 1;
    pub const SVIDS: u8 = 2;
    pub const MODOS: u8 = 3;
    pub const ENTRAR: u8 = 4;
    pub const SALIR: u8 = 5;
    pub const ATENCION: u8 = 6;
    pub const DP_ESTADO: u8 = 16;
    pub const DP_CONFIGURAR: u8 = 17;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tipo {
    Pide,
    Acepta,
    Rechaza,
    Ocupado,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cabecera {
    pub svid: u16,
    pub estructurado: bool,
    /// Versión mayor del VDM: 0 = 1.0, 1 = 2.x.
    pub version: u8,
    pub posicion: u8,
    pub tipo: Tipo,
    pub orden: u8,
}

impl Cabecera {
    pub fn pedir(svid: u16, orden: u8, posicion: u8, version: u8) -> Cabecera {
        Cabecera { svid, estructurado: true, version, posicion, tipo: Tipo::Pide, orden }
    }

    pub fn leer(v: u32) -> Cabecera {
        let tipo = match (v >> 6) & 3 {
            0 => Tipo::Pide,
            1 => Tipo::Acepta,
            2 => Tipo::Rechaza,
            _ => Tipo::Ocupado,
        };
        Cabecera {
            svid: (v >> 16) as u16,
            estructurado: v & (1 << 15) != 0,
            version: ((v >> 13) & 3) as u8,
            posicion: ((v >> 8) & 7) as u8,
            tipo,
            orden: (v & 0x1f) as u8,
        }
    }

    pub fn escribir(&self) -> u32 {
        let tipo = match self.tipo {
            Tipo::Pide => 0,
            Tipo::Acepta => 1,
            Tipo::Rechaza => 2,
            Tipo::Ocupado => 3,
        };
        u32::from(self.svid) << 16
            | u32::from(self.estructurado) << 15
            | u32::from(self.version & 3) << 13
            | u32::from(self.posicion & 7) << 8
            | tipo << 6
            | u32::from(self.orden & 0x1f)
    }
}

/// Lo que contesta `Discover Identity`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Identidad {
    /// Los VDO tal cual: ID, certificación, producto y los del tipo de producto.
    pub objetos: Vec<u32>,
}

impl Identidad {
    fn id(&self) -> u32 {
        self.objetos.first().copied().unwrap_or(0)
    }
    pub fn fabricante(&self) -> u16 {
        self.id() as u16
    }
    pub fn producto(&self) -> u16 {
        self.objetos.get(2).map_or(0, |v| (v >> 16) as u16)
    }
    pub fn version(&self) -> u16 {
        self.objetos.get(2).map_or(0, |v| *v as u16)
    }
    /// Tipo de producto como UFP o como cable.
    pub fn tipo(&self) -> u8 {
        ((self.id() >> 27) & 7) as u8
    }
    pub fn admite_modos(&self) -> bool {
        self.id() & (1 << 26) != 0
    }
    /// Lo que dice un cable de sí (`None` si no es un cable).
    pub fn cable(&self) -> Option<Cable> {
        let activo = match self.tipo() {
            3 => false,
            4 => true,
            _ => return None,
        };
        let v = *self.objetos.get(3)?;
        let ma = if (v >> 5) & 3 == 2 { 5_000 } else { 3_000 };
        let mv = match (v >> 9) & 3 {
            0 => 20_000,
            1 => 30_000,
            2 => 40_000,
            _ => 50_000,
        };
        Some(Cable { activo, ma, mv, epr: v & (1 << 17) != 0, velocidad: (v & 7) as u8 })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cable {
    pub activo: bool,
    pub ma: u32,
    pub mv: u32,
    pub epr: bool,
    /// 0 USB 2.0, 1 USB 3.2 Gen 1, 2 Gen 2, 3 USB4 Gen 3, 4 USB4 Gen 4.
    pub velocidad: u8,
}

/// Los SVID de una respuesta: dos por objeto, el primero en la mitad alta. Un
/// cero marca el final; si no lo hay en siete objetos se vuelve a preguntar.
pub fn leer_svids(objetos: &[u32]) -> (Vec<u16>, bool) {
    let mut lista = Vec::new();
    for o in objetos {
        for s in [(o >> 16) as u16, *o as u16] {
            if s == 0 {
                return (lista, false);
            }
            lista.push(s);
        }
    }
    (lista, objetos.len() >= 6)
}

/// Asignaciones de pines de DisplayPort: bit 0 = A … bit 5 = F.
pub mod pines {
    pub const C: u8 = 1 << 2;
    pub const D: u8 = 1 << 3;
    pub const E: u8 = 1 << 4;
}

/// Las asignaciones que un receptor de DisplayPort admite, según su VDO de modo.
pub fn dp_pines_del_receptor(modo: u32) -> u8 {
    if modo & 1 == 0 {
        return 0; // no puede ser UFP_D
    }
    let desde = if modo & (1 << 6) != 0 { 16 } else { 8 };
    (modo >> desde) as u8
}

/// La asignación que se configura: D (dos carriles y USB 3) si el receptor la
/// prefiere o no hay de cuatro; C o E (cuatro carriles) si no.
pub fn dp_elegir(receptor: u8, nuestros: u8, prefiere_multifuncion: bool) -> Option<u8> {
    let comunes = receptor & nuestros;
    let orden = if prefiere_multifuncion { [pines::D, pines::C, pines::E] } else { [pines::C, pines::E, pines::D] };
    orden.into_iter().find(|p| comunes & p != 0)
}

/// Letra de una asignación.
pub fn dp_letra(pin: u8) -> char {
    char::from(b'A' + pin.trailing_zeros().min(5) as u8)
}

/// VDO de `DP Configure`: el otro lado queda como UFP_D con señal DP 1.3.
pub fn dp_configuracion(pin: u8) -> u32 {
    0b10 | 1 << 2 | u32::from(pin) << 8
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DpEstado {
    pub conectado: bool,
    pub prefiere_multifuncion: bool,
    pub quiere_usb: bool,
    pub quiere_salir: bool,
    pub hpd: bool,
    pub hpd_irq: bool,
}

pub fn dp_estado(v: u32) -> DpEstado {
    DpEstado {
        conectado: v & 3 != 0,
        prefiere_multifuncion: v & (1 << 4) != 0,
        quiere_usb: v & (1 << 5) != 0,
        quiere_salir: v & (1 << 6) != 0,
        hpd: v & (1 << 7) != 0,
        hpd_irq: v & (1 << 8) != 0,
    }
}

/// VDO de `Enter Mode` de Thunderbolt 3: la velocidad y la redondez del cable
/// (de su modo en SOP′), si es activo, y los bits de propio de Intel/proveedor
/// del modo del aparato.
pub fn tbt_entrada(modo_aparato: u32, modo_cable: u32, cable_activo: bool) -> u32 {
    let modo = 1; // modo de Thunderbolt
    let velocidad = (modo_cable >> 16) & 7;
    let redondez = (modo_cable >> 19) & 3;
    let mut v = modo | velocidad << 16 | redondez << 19;
    // Óptico, con retemporizador, entrenamiento unidireccional.
    v |= modo_cable & (1 << 21 | 1 << 22 | 1 << 23);
    if cable_activo {
        v |= 1 << 24;
    }
    v | modo_aparato & (1 << 26 | 1 << 30 | 1 << 31)
}

/// Objeto de `Enter_USB` para entrar en USB4.
pub fn entrar_usb4(cable: Option<&Cable>, dp: bool, tbt: bool) -> u32 {
    let (velocidad, tipo, corriente) = match cable {
        Some(c) => (
            match c.velocidad {
                0 => 0,
                1 => 1,
                2 => 2,
                _ => 3,
            },
            u32::from(c.activo), // 0 pasivo, 1 retemporizador
            if c.ma >= 5_000 { 3 } else { 2 },
        ),
        None => (0, 0, 2),
    };
    let mut v = 2u32 << 28 | velocidad << 21 | tipo << 19 | corriente << 17 | 1 << 16 | 1 << 13;
    if dp {
        v |= 1 << 15;
    }
    if tbt {
        v |= 1 << 14;
    }
    v
}
