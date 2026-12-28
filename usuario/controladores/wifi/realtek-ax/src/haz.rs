//! Conformado de haz, del lado que recibe: cuando la otra punta sabe conformar,
//! el MAC contesta sus sondeos con el informe del canal (CSI) que mide el chip.
//! Este equipo no conforma haces propios.

use controlador::fallo::Fallo;
use controlador::familias::wifi::EnlaceEstacion;
use realtek_wifi::Regs;

use crate::transporte::Bus;

/// Los bytes de capacidades físicas de HE empiezan tras los seis del MAC.
fn fisica_he(e: &EnlaceEstacion, i: usize) -> u8 {
    e.he.as_deref().and_then(|h| h.get(6 + i)).copied().unwrap_or(0)
}

fn capacidades_vht(e: &EnlaceEstacion) -> u32 {
    e.vht.map_or(0, |v| u32::from_le_bytes([v[0], v[1], v[2], v[3]]))
}

fn emisor_he(e: &EnlaceEstacion) -> bool {
    // Conforma para una sola estación o para varias.
    fisica_he(e, 3) & 0x80 != 0 || fisica_he(e, 4) & 0x02 != 0
}

fn emisor_vht(e: &EnlaceEstacion) -> bool {
    capacidades_vht(e) & (0x0800 | 0x0008_0000) != 0
}

/// Si la otra punta conforma haces.
pub fn conforma(e: &EnlaceEstacion) -> bool {
    emisor_he(e) || emisor_vht(e)
}

/// Lo que se pide en cada informe: columnas, filas, agrupación, libro de
/// códigos y cómo se envía.
fn forma(e: &EnlaceEstacion, be: bool) -> u16 {
    let (mut dimensiones, mut ldpc, mut stbc) = (3u16, true, true);
    if emisor_he(e) {
        ldpc &= fisica_he(e, 1) & 0x20 != 0;
        stbc &= fisica_he(e, 2) & 0x08 != 0;
        dimensiones = dimensiones.min(u16::from(fisica_he(e, 5) & 0x07));
    }
    let vht = capacidades_vht(e);
    if emisor_vht(e) {
        ldpc &= vht & 0x10 != 0;
        stbc &= vht & 0x700 != 0;
        dimensiones = dimensiones.min((vht >> 16) as u16 & 0x07);
    }
    // En 160 MHz hay puntos 802.11be que no toleran STBC en el informe.
    if be && vht & 0x04 != 0 {
        stbc = false;
    }
    let columnas = dimensiones.min(1);
    let filas = dimensiones.min(3);
    columnas | filas << 3 | 1 << 8 | 1 << 10 | u16::from(ldpc) << 12 | u16::from(stbc) << 13
}

/// Las tasas con las que se admite mandar el informe.
fn tasas_del_informe(e: &EnlaceEstacion) -> u32 {
    // 6 y 24 Mbps y, de cada generación que tenga, los MCS 0, 3 y 5.
    let mut v = 1 | 1 << 4;
    if e.ht.is_some() {
        v |= 1 << 8 | 1 << 11 | 1 << 13;
    }
    if e.vht.is_some() {
        v |= 1 << 16 | 1 << 19 | 1 << 21;
    }
    if e.he.is_some() {
        v |= 1 << 24 | 1 << 27 | 1 << 29;
    }
    v
}

/// Deja el MAC `mac` contestando los sondeos de la estación de ese enlace, por
/// su puerto 0. Con otra punta que no conforma no hace nada.
pub fn asociar(r: &mut Regs<Bus>, be: bool, mac: u8, e: &EnlaceEstacion) -> Result<(), Fallo> {
    if !conforma(e) {
        return Ok(());
    }
    if be {
        let base = u32::from(mac) * 0x4000;
        // Contesta a los anuncios de sondeo de HT, VHT, HE y EHT.
        r.poner32(base + 0x1_1180, 0xf);
        r.poner32(base + 0x1_1188, 1 << 28 | 1 << 22 | 1 << 20 | 1 << 17);
        r.poner_campo32(base + 0x1_1188, 0x000c_0000, 1);
        r.poner32(base + 0x1_1464, 1 << 24 | 1 << 25 | 1 << 26);
        r.poner32(base + 0x1_1814, 1 << 2 | 1 << 1);
        r.poner_campo32(base + 0x1_1194, 0xff00_0000, 0x2a);
        r.e32(base + 0x1_1190, 0x0303_0303);
        r.e16(base + 0x1_1188, forma(e, true));
        r.quitar32(base + 0x1_1188, 1 << 17);
        r.e32(base + 0x1_118c, tasas_del_informe(e));
    } else {
        r.poner32(0xcd78, 1 << 2);
        // Las esperas tras un anuncio de sondeo y tras un disparo de informes.
        r.e32(0xcd80, 0xff << 24);
        r.poner32(0xcd80, 0x7);
        r.poner32(0xcd88, 1 << 28 | 1 << 22 | 1 << 20 | 1 << 17);
        r.e32(0xcd90, 0x0003_0303);
        r.poner32(0xce64, 1 << 24 | 1 << 25);
        r.e16(0xcd88, forma(e, false));
        r.quitar32(0xcd88, 1 << 17);
        r.e32(0xcd8c, tasas_del_informe(e));
    }
    r.comprobar("preparar la respuesta a los sondeos de haz")
}

/// Deja de contestar sondeos.
pub fn soltar(r: &mut Regs<Bus>, be: bool, mac: u8) {
    if be {
        r.quitar32(u32::from(mac) * 0x4000 + 0x1_1180, 0xf);
    } else {
        r.quitar32(0xcd80, 0x7);
    }
}
