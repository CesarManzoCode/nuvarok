//! Las órdenes al firmware y sus mensajes. Las cortas van por cuatro casillas de
//! 8 bytes; las largas (solo 3081), en un paquete de 32 bytes por su cola.

use alloc::vec::Vec;

use controlador::fallo::Fallo;
use realtek_wifi::Cola;

use crate::descriptor::{InfoTx, QSEL_ORDENES};
use crate::equipo::Equipo;
use crate::reg;

const ESTADO_MEDIO: u8 = 0x01;
const MODO_ENERGIA: u8 = 0x20;
const PUERTO_POR_DEFECTO: u8 = 0x2c;
const AVISO_DE_BUSQUEDA: u8 = 0x59;
const INFO_TASAS: u8 = 0x40;
const INFO_TASAS_ALTAS: u8 = 0x46;
const INFO_GENERAL: u16 = 0x0d;
const CALIBRAR_IQ: u16 = 0x0e;
const INFO_PHY: u16 = 0x11;
const PAQUETE_PARA_FIRMWARE: u16 = 0x0c;
const BUSQUEDA: u16 = 0x19;

const C2H_INFORME_ENVIO: u8 = 0x03;
const C2H_BT: u8 = 0x09;
const C2H_TASA: u8 = 0x0c;
const C2H_AMPLIADO: u8 = 0xff;
const C2H_INFORME_AMPLIADO: u8 = 0x0f;
const C2H_FIN_DE_BUSQUEDA: u8 = 0x03;
const C2H_CAMBIO_DE_CANAL: u8 = 0x22;

/// Por dónde va la conversación con el firmware.
#[derive(Default)]
pub struct Ordenes {
    casilla: u8,
    secuencia: u16,
    pub enviadas: u64,
}

/// Lo que dice el firmware.
pub enum Mensaje {
    /// Entrega de la trama que se mandó con este número.
    Entrega { numero: u16, bien: bool },
    Tasa { macid: u8, tasa: u8, gi_corto: bool, ancho: u8 },
    Bluetooth(Vec<u8>),
    /// Terminó la búsqueda del firmware.
    FinDeBusqueda { bien: bool },
    /// Buscando, el firmware va a pasar a un canal (`llego` falso) o ya está.
    CambioDeCanal { canal: u8, llego: bool },
    Otro(u8),
}

pub fn interpretar(c2h: &[u8]) -> Option<Mensaje> {
    let en = |i: usize| c2h.get(i).copied();
    let id = en(0)?;
    Some(match id {
        C2H_INFORME_ENVIO => Mensaje::Entrega { numero: u16::from(en(8)? & 0xfc), bien: en(2)? & 0xc0 == 0 },
        C2H_AMPLIADO if en(2)? == C2H_INFORME_AMPLIADO => Mensaje::Entrega { numero: u16::from(en(10)? & 0xfc), bien: en(11)? & 0xc0 == 0 },
        C2H_AMPLIADO if en(2)? == C2H_FIN_DE_BUSQUEDA => Mensaje::FinDeBusqueda { bien: en(4)? == 0 },
        C2H_AMPLIADO if en(2)? == C2H_CAMBIO_DE_CANAL && en(5)? <= 1 => Mensaje::CambioDeCanal { canal: en(4)?, llego: en(5)? == 1 },
        C2H_TASA => Mensaje::Tasa { tasa: en(2)? & 0x7f, gi_corto: en(2)? & 0x80 != 0, macid: en(3)?, ancho: en(8).unwrap_or(0) },
        C2H_BT => Mensaje::Bluetooth(c2h.get(2..)?.to_vec()),
        n => Mensaje::Otro(n),
    })
}

impl Ordenes {
    /// El firmware recién cargado empieza por la primera casilla.
    pub fn reiniciar(&mut self) {
        self.casilla = 0;
        self.secuencia = 0;
    }
}

/// Deja una orden corta en la siguiente casilla, cuando el firmware la soltó.
pub fn casilla(e: &mut Equipo, orden: [u8; 8]) -> Result<(), Fallo> {
    let n = e.ordenes.casilla & 3;
    e.regs.esperar8("una casilla de órdenes libre", 3_000, reg::HMETFR, 1 << n, 0)?;
    let corrimiento = u32::from(n) * 4;
    e.regs.e32(reg::HMEBOX_EX + corrimiento, u32::from_le_bytes([orden[4], orden[5], orden[6], orden[7]]));
    e.regs.e32(reg::HMEBOX + corrimiento, u32::from_le_bytes([orden[0], orden[1], orden[2], orden[3]]));
    e.ordenes.casilla = (n + 1) & 3;
    e.ordenes.enviadas = e.ordenes.enviadas.wrapping_add(1);
    e.regs.comprobar("mandar una orden al firmware")
}

/// Manda una orden larga: cabecera de 8 bytes y `cuerpo` (hasta 24).
fn paquete(e: &mut Equipo, orden: u16, cuerpo: &[u8]) -> Result<(), Fallo> {
    if !e.es_3081() {
        return Ok(());
    }
    let mut p = [0u8; 32];
    // Categoría 1, identificador 0xff (descarga al firmware) y la orden.
    p[0] = 0x01;
    p[1] = 0xff;
    p[2..4].copy_from_slice(&orden.to_le_bytes());
    let total = 8 + cuerpo.len().min(24) as u16;
    p[4..6].copy_from_slice(&total.to_le_bytes());
    p[6..8].copy_from_slice(&e.ordenes.secuencia.to_le_bytes());
    for (d, o) in p[8..].iter_mut().zip(cuerpo) {
        *d = *o;
    }
    let info = InfoTx { qsel: QSEL_ORDENES, orden: true, ..InfoTx::default() };
    e.mandar(Cola::Orden, &info, &p)?;
    e.ordenes.secuencia = e.ordenes.secuencia.wrapping_add(1);
    e.ordenes.enviadas = e.ordenes.enviadas.wrapping_add(1);
    Ok(())
}

/// Lo que el firmware necesita saber del búfer y de la radio al arrancar.
pub fn presentar(e: &mut Equipo, rfe: u8, flujos: usize) -> Result<(), Fallo> {
    if !e.es_3081() {
        return Ok(());
    }
    let limite_fw = crate::mac::limite_envio_firmware(&e.memoria, e.par.paginas_csi);
    paquete(e, INFO_GENERAL, &[0, 0, limite_fw as u8, 0])?;
    // Con tres flujos el tipo de radio va en cero, con las tres antenas.
    let (tipo, antenas): (u8, u8) = match (flujos, e.dos_cadenas) {
        (3, _) => (0, 7),
        (_, true) => (2, 3),
        _ => (4, 1),
    };
    paquete(e, INFO_PHY, &[rfe, tipo, e.corte, antenas | (antenas << 4), 0, 0, 0, 0])
}

/// Avisa de que empieza o termina una búsqueda.
pub fn aviso_de_busqueda(e: &mut Equipo, empieza: bool) -> Result<(), Fallo> {
    casilla(e, [AVISO_DE_BUSQUEDA, u8::from(empieza), 0, 0, 0, 0, 0, 0])
}

/// Dónde quedó, contado desde la primera página reservada, una sonda de `largo`
/// bytes con su descriptor.
pub fn sonda_de_busqueda(e: &mut Equipo, pagina: u8, largo: u16) -> Result<(), Fallo> {
    let l = largo.to_le_bytes();
    // El identificador 0 es el de las sondas.
    paquete(e, PAQUETE_PARA_FIRMWARE, &[l[0], l[1], 0, pagina])
}

/// Empieza o detiene la búsqueda del firmware.
pub fn buscar_por_chip(e: &mut Equipo, palabras: [u32; 4]) -> Result<(), Fallo> {
    let mut cuerpo = [0u8; 24];
    for (d, p) in cuerpo.chunks_exact_mut(4).zip(palabras) {
        d.copy_from_slice(&p.to_le_bytes());
    }
    paquete(e, BUSQUEDA, &cuerpo)
}

/// Calibración del equilibrio I/Q, que hace el firmware.
pub fn calibrar_iq(e: &mut Equipo, borrar: bool, por_segmentos: bool) -> Result<(), Fallo> {
    paquete(e, CALIBRAR_IQ, &[u8::from(borrar) | (u8::from(por_segmentos) << 1)])
}

pub fn estado_medio(e: &mut Equipo, macid: u8, conectado: bool) -> Result<(), Fallo> {
    casilla(e, [ESTADO_MEDIO, u8::from(conectado), macid, 0, 0, 0, 0, 0])
}

pub fn puerto_por_defecto(e: &mut Equipo, macid: u8) -> Result<(), Fallo> {
    casilla(e, [PUERTO_POR_DEFECTO, 0, macid, 0, 0, 0, 0, 0])
}

/// Lo que el control de tasas del firmware sabe de una estación.
#[derive(Clone, Copy, Default)]
pub struct Tasas {
    pub macid: u8,
    pub rate_id: u8,
    pub mascara: u64,
    pub ancho: u8,
    pub gi_corto: bool,
    pub ldpc: bool,
    pub vht: bool,
}

pub fn informar_tasas(e: &mut Equipo, t: &Tasas, reiniciar: bool) -> Result<(), Fallo> {
    let mut m = [0u8; 8];
    m[0] = INFO_TASAS;
    m[1] = t.macid;
    m[2] = (t.rate_id & 0x1f) | (u8::from(t.gi_corto) << 7);
    m[3] = (t.ancho & 3) | (u8::from(t.ldpc) << 2) | (u8::from(!reiniciar) << 3) | (u8::from(t.vht) << 4) | (1 << 6);
    m[4..8].copy_from_slice(&(t.mascara as u32).to_le_bytes());
    casilla(e, m)?;
    if e.chip() != crate::chip::Chip::R8814a {
        return Ok(());
    }
    m[0] = INFO_TASAS_ALTAS;
    m[4..8].copy_from_slice(&((t.mascara >> 32) as u32).to_le_bytes());
    casilla(e, m)
}

/// Con cuánta señal se oye a una estación (0 a 100), para su control de tasas.
pub fn informar_senal(e: &mut Equipo, macid: u8, senal: u8) -> Result<(), Fallo> {
    casilla(e, [0x42, macid, 0, senal, 0, 0, 0, 0])
}

pub fn paginas_reservadas(e: &mut Equipo, sondeo: u8, nula: u8, nula_qos: u8) -> Result<(), Fallo> {
    // Orden 0: dónde quedó cada plantilla (respuesta de sondeo, PS-Poll, nula y
    // nula con QoS), en páginas desde la primera reservada.
    casilla(e, [0x00, 0, sondeo, nula, nula_qos, 0, 0, 0])
}

/// Dormir entre balizas (LPS) o quedarse despierto.
pub fn ahorro(e: &mut Equipo, dormir: bool, intervalo: u8) -> Result<(), Fallo> {
    // Modo, ritmo de balizas y sondeo, intervalo de despertar y estado de la radio.
    let (modo, ritmo, intervalo, estado) = if dormir { (1u8, 1 | (2 << 4), intervalo.max(1), 0x00) } else { (0, 0, 1, 0x0c) };
    casilla(e, [MODO_ENERGIA, modo, ritmo, intervalo, 0, estado, 0, 0])
}
