//! El vport del NIC (MAC, MTU, listas y modo promiscuo), los registros del
//! puerto (PTYS, PAOS, PMTU), los contadores y el despertar.

use alloc::vec::Vec;

use controlador::Fallo;
use controlador::familias::red::velocidades;

use crate::campos::{self, Entrada, be32, be64};
use crate::fw::Firmware;
use crate::ordenes::op;

/// Registros de `ACCESS_REG`.
const PMTU: u16 = 0x5003;
const PTYS: u16 = 0x5004;
const PAOS: u16 = 0x5006;
/// `proto_mask` de PTYS: Ethernet.
const PTYS_ETH: u32 = 4;
/// Estado administrativo de PAOS.
pub const PUERTO_ARRIBA: u32 = 1;
pub const PUERTO_ABAJO: u32 = 2;
/// Modos de despertar.
pub const WOL_MAGICO: u32 = 1 << 2;
pub const WOL_ENLACE: u32 = 1 << 7;

/// Velocidad de cada bit de `eth_proto_*`, en Mbit/s; 0 donde no hay modo.
const VELOCIDAD: [u32; 32] = [
    1000, 1000, 10000, 10000, 10000, 20000, 40000, 40000, 56000, 0, 0, 0, 10000, 10000, 10000, 40000, 40000, 0, 50000,
    0, 100000, 100000, 100000, 100000, 100, 1000, 10000, 25000, 25000, 25000, 50000, 50000,
];
/// Lo mismo para `ext_eth_proto_*`.
const VELOCIDAD_EXT: [u32; 32] = [
    100, 1000, 0, 5000, 10000, 40000, 25000, 50000, 50000, 100000, 100000, 100000, 200000, 200000, 200000, 400000,
    400000, 400000, 0, 800000, 800000, 0, 0, 1_600_000, 0, 0, 0, 0, 0, 0, 0, 0,
];

fn bit_velocidad(mbps: u32) -> u32 {
    match mbps {
        100 => velocidades::M100,
        1000 => velocidades::G1,
        5000 => velocidades::G5,
        10000 => velocidades::G10,
        20000 => velocidades::G20,
        25000 => velocidades::G25,
        40000 => velocidades::G40,
        50000 => velocidades::G50,
        100000 => velocidades::G100,
        200000 => velocidades::G200,
        400000 => velocidades::G400,
        _ => 0,
    }
}

pub fn vport_arriba(fw: &mut Firmware) -> Result<bool, Fallo> {
    let r = fw.orden(Entrada::nueva(op::QUERY_VPORT_STATE, 16), 16)?;
    Ok(campos::leer(&r, (0x7c, 4)) == 1)
}

pub struct Vport {
    /// La dirección que le puso el fabricante o la función física.
    pub mac: [u8; 6],
    /// Lo mínimo que hay que meter en cada WQE de envío.
    pub en_linea: u32,
}

pub fn leer_vport(fw: &mut Firmware) -> Result<Vport, Fallo> {
    let r = fw.orden(Entrada::nueva(op::QUERY_NIC_VPORT_CONTEXT, 16), 0x110)?;
    let mut mac = [0u8; 6];
    if let Some(t) = r.get(0x106..0x10c) {
        mac.copy_from_slice(t);
    }
    Ok(Vport { mac, en_linea: campos::leer(&r, (0x80 + 0x05, 3)) })
}

/// Entrada de `MODIFY_NIC_VPORT_CONTEXT` con `extra` bytes de lista.
fn modificar(seleccion: usize, extra: usize) -> Entrada {
    Entrada::nueva(op::MODIFY_NIC_VPORT_CONTEXT, 0x200 + extra).campo((0x60 + seleccion, 1), 1)
}

/// Un campo del contexto del vport, dentro de la entrada de modificación.
fn ctx(bit: usize) -> usize {
    0x800 + bit
}

/// MTU de la trama entera (con cabecera, etiqueta y CRC).
pub fn mtu_vport(fw: &mut Firmware, mtu: u32) -> Result<(), Fallo> {
    fw.orden(modificar(0x19, 0).campo((ctx(0x130), 16), mtu), 16)?;
    Ok(())
}

/// Lo que se le deja pasar a una función virtual: promiscuo o todos los grupos.
pub fn promiscuo_vport(fw: &mut Firmware, todo: bool, grupos: bool) -> Result<(), Fallo> {
    let e = modificar(0x1b, 0)
        .campo((ctx(0x780), 1), u32::from(todo))
        .campo((ctx(0x781), 1), u32::from(grupos))
        .campo((ctx(0x782), 1), u32::from(todo));
    fw.orden(e, 16)?;
    Ok(())
}

/// La lista de direcciones propias (`grupos` falso) o de grupos del vport.
pub fn lista_vport(fw: &mut Firmware, grupos: bool, lista: &[[u8; 6]]) -> Result<(), Fallo> {
    let mut e = modificar(0x1d, lista.len() * 8)
        .campo((ctx(0x785), 3), u32::from(grupos))
        .campo((ctx(0x794), 12), lista.len() as u32);
    for (i, mac) in lista.iter().enumerate() {
        campos::bytes(&mut e.0, 0x200 + i * 8 + 2, mac);
    }
    fw.orden(e, 16)?;
    Ok(())
}

/// Lee o escribe un registro del puerto.
fn registro(fw: &mut Firmware, id: u16, escribir: bool, datos: &[u8]) -> Result<Vec<u8>, Fallo> {
    let mut e = Entrada::nueva(op::ACCESS_REG, 16 + datos.len())
        .modo(u16::from(!escribir))
        .campo((0x50, 16), u32::from(id));
    campos::bytes(&mut e.0, 16, datos);
    let r = fw.orden(e, 16 + datos.len())?;
    Ok(r.get(16..).map(<[u8]>::to_vec).unwrap_or_default())
}

/// Un registro con su `local_port` 1.
fn base<const N: usize>() -> [u8; N] {
    let mut d = [0u8; N];
    campos::poner(&mut d, (0x08, 8), 1);
    d
}

/// Lo que dice PTYS: lo que puede y lo que está usando.
#[derive(Clone, Copy, Default)]
pub struct Protocolos {
    pub capacidad: u32,
    pub actual: u32,
    /// Usa los campos extendidos (50 Gbit/s por carril o más).
    pub extendido: bool,
}

impl Protocolos {
    fn tabla(&self) -> &'static [u32; 32] {
        if self.extendido { &VELOCIDAD_EXT } else { &VELOCIDAD }
    }

    /// La velocidad en uso, en Mbit/s.
    pub fn velocidad(&self) -> u32 {
        if self.actual == 0 {
            return 0;
        }
        self.tabla().get(self.actual.trailing_zeros() as usize).copied().unwrap_or(0)
    }

    /// Las velocidades que se pueden anunciar, como bits de `velocidades`.
    pub fn velocidades(&self) -> u32 {
        (0..32usize).filter(|i| self.capacidad & (1u32 << i) != 0).fold(0, |b, i| b | bit_velocidad(self.tabla()[i]))
    }

    /// Los bits de protocolo que corresponden a estas velocidades.
    pub fn para(&self, pedidas: u32) -> u32 {
        (0..32usize)
            .filter(|&i| self.capacidad & (1u32 << i) != 0 && bit_velocidad(self.tabla()[i]) & pedidas != 0)
            .fold(0, |b, i| b | (1u32 << i))
    }
}

pub fn protocolos(fw: &mut Firmware) -> Result<Protocolos, Fallo> {
    let mut d = base::<0x40>();
    campos::poner(&mut d, (0x1d, 3), PTYS_ETH);
    let r = registro(fw, PTYS, false, &d)?;
    let extendido = be32(&r, 0x08) != 0;
    let (capacidad, actual) =
        if extendido { (be32(&r, 0x08), be32(&r, 0x20)) } else { (be32(&r, 0x0c), be32(&r, 0x24)) };
    Ok(Protocolos { capacidad, actual, extendido })
}

/// Anuncia estos protocolos en la autonegociación. Hay que bajar y subir el
/// puerto para que valga.
pub fn anunciar(fw: &mut Firmware, p: &Protocolos, bits: u32) -> Result<(), Fallo> {
    let mut d = base::<0x40>();
    campos::poner(&mut d, (0x1d, 3), PTYS_ETH);
    let en = if p.extendido { 0xa0 } else { 0xc0 };
    campos::poner(&mut d, (en, 32), bits);
    registro(fw, PTYS, true, &d)?;
    Ok(())
}

/// Sube o baja el puerto (solo la función física puede).
pub fn estado_puerto(fw: &mut Firmware, estado: u32) -> Result<(), Fallo> {
    let mut d = base::<0x10>();
    // admin_status y ase (que se aplique).
    campos::poner(&mut d, (0x14, 4), estado);
    campos::poner(&mut d, (0x20, 1), 1);
    registro(fw, PAOS, true, &d)?;
    Ok(())
}

/// La trama más grande que admite el puerto.
pub fn mtu_maximo_puerto(fw: &mut Firmware) -> Result<u32, Fallo> {
    let r = registro(fw, PMTU, false, &base::<0x10>())?;
    Ok(campos::leer(&r, (0x20, 16)))
}

pub fn mtu_puerto(fw: &mut Firmware, mtu: u32) -> Result<(), Fallo> {
    let mut d = base::<0x10>();
    campos::poner(&mut d, (0x40, 16), mtu);
    registro(fw, PMTU, true, &d)?;
    Ok(())
}

/// Tramas y bytes del vport, y errores, según el firmware.
#[derive(Clone, Copy, Default)]
pub struct DelVport {
    pub rx_errores: u64,
    pub tx_errores: u64,
    pub rx_tramas: u64,
    pub rx_bytes: u64,
    pub tx_tramas: u64,
    pub tx_bytes: u64,
    pub rx_difusion: u64,
    pub rx_grupo: u64,
}

pub fn contadores_vport(fw: &mut Firmware) -> Result<DelVport, Fallo> {
    let r = fw.orden(Entrada::nueva(op::QUERY_VPORT_COUNTER, 0x20), 0x210)?;
    // Cada contador: tramas y bytes, de 64 bits.
    let tramas = |en: usize| be64(&r, en);
    let octetos = |en: usize| be64(&r, en + 8);
    let suma = |a: u64, b: u64, c: u64| a.saturating_add(b).saturating_add(c);
    Ok(DelVport {
        rx_errores: tramas(0x10),
        tx_errores: tramas(0x20),
        rx_tramas: suma(tramas(0x70), tramas(0x90), tramas(0xb0)),
        rx_bytes: suma(octetos(0x70), octetos(0x90), octetos(0xb0)),
        tx_tramas: suma(tramas(0x80), tramas(0xa0), tramas(0xc0)),
        tx_bytes: suma(octetos(0x80), octetos(0xa0), octetos(0xc0)),
        rx_difusion: tramas(0x70),
        rx_grupo: tramas(0xb0),
    })
}

/// Tramas perdidas porque no había WQE de recepción (contador de cola).
pub fn sin_buffer(fw: &mut Firmware, conjunto: u32) -> Result<u64, Fallo> {
    let r = fw.orden(Entrada::nueva(op::QUERY_Q_COUNTER, 0x20).campo((0xf8, 8), conjunto), 0x100)?;
    Ok(u64::from(be32(&r, 0x30)))
}

/// Con qué despierta al equipo; 0 para nada.
pub fn despertar(fw: &mut Firmware, modos: u32) -> Result<(), Fallo> {
    let e = Entrada::nueva(op::SET_WOL_ROL, 16).campo((0x41, 1), 1).campo((0x58, 8), modos);
    fw.orden(e, 16)?;
    Ok(())
}
