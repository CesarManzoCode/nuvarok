//! El reparto entre colas (RSS). El paquete DDP trae agrupados los tipos de
//! trama (XLT1) y la tabla de perfiles vacía: se escriben los perfiles (qué
//! campos entran en la suma Toeplitz), las entradas TCAM que los eligen y el
//! grupo de la interfaz virtual, con «actualizar paquete». La clave y la tabla
//! de colas van aparte, por la cola de administración. Cotejado con las
//! fuentes de I-077.

use alloc::vec::Vec;

use controlador::Fallo;
use controlador::pci::Registros;

use crate::admin::Admin;
use crate::ddp;

/// Secciones del bloque de reparto en el paquete.
const SID_XLT1: u32 = 42;
const SID_XLT2: u32 = 43;
const SID_TCAM: u32 = 44;
const SID_VECTORES: u32 = 46;
/// Palabras del vector de campos, que este bloque llena del final al principio.
const PALABRAS: usize = 24;
const RECURSO_PERFIL: u16 = 0x60;
const RECURSO_TCAM: u16 = 0x61;
const SIN_INDICE: u16 = 1 << 13;
const DESDE_EL_FINAL: u16 = 1 << 12;
/// Grupo propio de interfaces (el 0 es el de las que no tienen).
const GRUPO: u16 = 1;

// Protocolos que el chip sabe extraer.
const IPV4: u8 = 32;
const IPV6: u8 = 40;
const TCP: u8 = 49;
const UDP: u8 = 53;

/// Mapa de los tipos de trama 0..512.
type Tipos = [u32; 16];

mod tipos {
    use super::Tipos;
    pub const IPV4: Tipos = [
        0x1d80_0000, 0xbfbf_7800, 0x0000_01df, 0x0000_0000,
        0x0000_0000, 0x0000_0155, 0x0000_0000, 0x0000_0000,
        0x0000_0000, 0x000f_c000, 0x0000_02a0, 0x0010_0000,
        0x0001_5000, 0x0000_0000, 0x0000_0000, 0x0000_0000,
    ];
    pub const IPV4_TODOS: Tipos = [
        0x1d80_0000, 0x27bf_7800, 0x0000_0000, 0x0000_0000,
        0x0000_0000, 0x0000_0155, 0x0000_0000, 0x0000_0000,
        0x0000_0000, 0x000f_c000, 0x83e0_faa0, 0x0000_0101,
        0x3ffd_5000, 0x0000_0000, 0x02fb_efbc, 0x0000_0000,
    ];
    pub const IPV6: Tipos = [
        0x0000_0000, 0x0000_0000, 0x7600_0000, 0x1000_2000,
        0x0000_0000, 0x0000_02aa, 0x0000_0000, 0x0000_0000,
        0x0000_0000, 0x03f0_0000, 0x0000_0540, 0x0000_0000,
        0x0002_a000, 0x0000_0000, 0x0000_0000, 0x0000_0000,
    ];
    pub const IPV6_TODOS: Tipos = [
        0x0000_0000, 0x0000_0000, 0x7600_0000, 0xfefd_e000,
        0x0000_077e, 0x0000_02aa, 0x0000_0000, 0x0000_0000,
        0x0000_0000, 0x03f0_0000, 0x7c1f_0540, 0x0000_0206,
        0xc002_a000, 0x0000_03ff, 0xbc00_0000, 0x0002_fbef,
    ];
    pub const TCP: Tipos = [
        0x0400_0000, 0x8081_0102, 0x1000_0040, 0x0204_0408,
        0x0000_0102, 0x0000_0000, 0x0000_0000, 0x0000_0000,
        0x0000_0000, 0x0082_0000, 0x2108_4000, 0x0000_0000,
        0x0820_0000, 0x0000_0082, 0x2082_0820, 0x0000_8208,
    ];
    pub const UDP: Tipos = [
        0x8100_0000, 0x2020_4040, 0x0400_0010, 0x8081_0102,
        0x0000_0040, 0x0000_0000, 0x0000_0000, 0x0000_0000,
        0x0000_0000, 0x0041_0000, 0x9084_27e0, 0x0010_0007,
        0x0413_f000, 0x0000_0041, 0x1041_0410, 0x0000_4104,
    ];
}

/// Lo escrito en el chip, para deshacerlo.
#[derive(Default)]
pub struct Reparto {
    perfiles: Vec<u16>,
    entradas: Vec<u16>,
    vsi: u16,
}

fn en(t: &Tipos, i: usize) -> bool {
    t.get(i / 32).is_some_and(|x| x >> (i % 32) & 1 != 0)
}

/// Palabras (protocolo, byte dentro de su cabecera) de las direcciones y, si
/// hay puertos, de los dos puertos.
fn campos(ip: u8, puertos: Option<u8>) -> Vec<(u8, u16)> {
    // Las dos direcciones van seguidas: del byte 12 en IPv4, del 8 en IPv6.
    let (desde, hasta) = if ip == IPV4 { (12u16, 20u16) } else { (8, 40) };
    let mut c: Vec<(u8, u16)> = (desde..hasta).step_by(2).map(|o| (ip, o)).collect();
    if let Some(p) = puertos {
        c.extend([(p, 0), (p, 2)]);
    }
    c
}

/// Los grupos de tipos de trama (PTG) de los que cumplen `quiere` y aún no
/// tienen perfil. El grupo 0 es el de los no clasificados: no se toca.
fn grupos(xlt1: &[u8], usados: &mut [bool; 256], quiere: impl Fn(usize) -> bool) -> Vec<u8> {
    let mut g = Vec::new();
    for (i, &ptg) in xlt1.iter().enumerate().take(512) {
        if ptg != 0 && quiere(i) && !usados[usize::from(ptg)] {
            usados[usize::from(ptg)] = true;
            g.push(ptg);
        }
    }
    g
}

/// La clave TCAM que casa exactamente con (grupo de tipos, grupo de VSI) sin
/// mirar las banderas: cinco bytes y sus cinco inversos.
fn clave(ptg: u8, grupo: u16) -> [u8; 10] {
    let [g0, g1] = grupo.to_le_bytes();
    [0xff, 0xff, !ptg, !g0, !g1, 0xff, 0xff, ptg, g0, g1]
}

/// La clave de una entrada libre: no casa nunca.
const CLAVE_LIBRE: [u8; 10] = [0xfe, 0xff, 0xff, 0xff, 0xff, 0xfe, 0xff, 0xff, 0xff, 0xff];

/// Un búfer de paquete: cuenta, fin, tabla de secciones y las secciones.
struct Bufer {
    secciones: Vec<(u32, Vec<u8>)>,
}

impl Bufer {
    fn armar(&self) -> Result<Vec<u8>, Fallo> {
        let mut b = alloc::vec![0u8; ddp::BUFER_DDP];
        let mut fin = 4 + 8 * self.secciones.len();
        for (i, (tipo, datos)) in self.secciones.iter().enumerate() {
            fin = fin.next_multiple_of(4);
            let hasta = fin + datos.len();
            b.get_mut(fin..hasta).ok_or_else(|| Fallo::protocolo("los perfiles de reparto no caben en un búfer"))?.copy_from_slice(datos);
            let mut e = [0u8; 8];
            e[0..4].copy_from_slice(&tipo.to_le_bytes());
            e[4..6].copy_from_slice(&(fin as u16).to_le_bytes());
            e[6..8].copy_from_slice(&(datos.len() as u16).to_le_bytes());
            b[4 + 8 * i..12 + 8 * i].copy_from_slice(&e);
            fin = hasta;
        }
        b[0..2].copy_from_slice(&(self.secciones.len() as u16).to_le_bytes());
        b[2..4].copy_from_slice(&(fin as u16).to_le_bytes());
        Ok(b)
    }

    fn vectores(&mut self, perfil: u16, campos: &[(u8, u16)]) {
        // Sin usar: protocolo 0xFF y desplazamiento 0x1FF.
        let mut palabras = [(0xffu8, 0x1ffu16); PALABRAS];
        for (hueco, &c) in palabras.iter_mut().rev().zip(campos) {
            *hueco = c;
        }
        let mut s = Vec::new();
        s.extend_from_slice(&1u16.to_le_bytes());
        s.extend_from_slice(&perfil.to_le_bytes());
        for (protocolo, desde) in palabras {
            let [a, b] = desde.to_le_bytes();
            s.extend_from_slice(&[protocolo, a, b, 0]);
        }
        self.secciones.push((SID_VECTORES, s));
    }

    fn tcam(&mut self, indice: u16, clave: [u8; 10], perfil: u8) {
        let mut s = Vec::new();
        s.extend_from_slice(&1u16.to_le_bytes());
        s.extend_from_slice(&indice.to_le_bytes());
        s.extend_from_slice(&clave);
        s.push(perfil);
        self.secciones.push((SID_TCAM, s));
    }

    fn xlt2(&mut self, vsi: u16, grupo: u16) {
        let mut s = Vec::new();
        for x in [1, vsi, grupo] {
            s.extend_from_slice(&x.to_le_bytes());
        }
        self.secciones.push((SID_XLT2, s));
    }
}

/// Escribe los perfiles de IPv4 e IPv6, con puertos en TCP y UDP, para `vsi`.
/// Lo que se llegó a pedir queda en `hecho` aunque falle.
pub fn programar(
    admin: &mut Admin,
    r: &Registros,
    paquete: &[u8],
    segmento: u32,
    pf: u32,
    vsi: u16,
    hecho: &mut Reparto,
) -> Result<(), Fallo> {
    let mut xlt1 = alloc::vec![0u8; 1024];
    for s in ddp::secciones(paquete, segmento, SID_XLT1)? {
        let cuantos = s.get(0..2).map_or(0, |x| usize::from(u16::from_le_bytes([x[0], x[1]])));
        let desde = s.get(2..4).map_or(0, |x| usize::from(u16::from_le_bytes([x[0], x[1]])));
        for (i, &v) in s.iter().skip(4).take(cuantos).enumerate() {
            if let Some(h) = xlt1.get_mut(desde + i) {
                *h = v;
            }
        }
    }
    let mut usados = [false; 256];
    let mut perfiles = Vec::new();
    for (ip, de, todos) in [(IPV4, &tipos::IPV4, &tipos::IPV4_TODOS), (IPV6, &tipos::IPV6, &tipos::IPV6_TODOS)] {
        for (puerto, mapa) in [(TCP, &tipos::TCP), (UDP, &tipos::UDP)] {
            let g = grupos(&xlt1, &mut usados, |i| en(de, i) && en(mapa, i));
            perfiles.push((campos(ip, Some(puerto)), g));
        }
        let g = grupos(&xlt1, &mut usados, |i| en(de, i) || en(todos, i));
        perfiles.push((campos(ip, None), g));
    }
    perfiles.retain(|p| !p.1.is_empty());
    if perfiles.is_empty() {
        return Err(Fallo::protocolo("el paquete DDP no agrupa los tipos de trama IP"));
    }
    hecho.vsi = vsi;
    // El grupo lleva el número de la función en los bits 13 a 15.
    let grupo = GRUPO | (pf as u16) << 13;
    let mut b = Bufer { secciones: Vec::new() };
    let mut entradas = Bufer { secciones: Vec::new() };
    for (campos, ptgs) in &perfiles {
        let perfil = admin.pedir_recurso(r, RECURSO_PERFIL | SIN_INDICE)?;
        hecho.perfiles.push(perfil);
        b.vectores(perfil, campos);
        for &ptg in ptgs {
            let indice = admin.pedir_recurso(r, RECURSO_TCAM | SIN_INDICE | DESDE_EL_FINAL)?;
            hecho.entradas.push(indice);
            entradas.tcam(indice, clave(ptg, grupo), perfil as u8);
        }
    }
    b.secciones.append(&mut entradas.secciones);
    b.xlt2(vsi, grupo);
    admin.actualizar_paquete(r, &mut b.armar()?)
}

/// Deja libres las entradas y devuelve los recursos.
pub fn deshacer(admin: &mut Admin, r: &Registros, hecho: &mut Reparto) -> Result<(), Fallo> {
    if hecho.perfiles.is_empty() {
        return Ok(());
    }
    let mut b = Bufer { secciones: Vec::new() };
    for &i in &hecho.entradas {
        b.tcam(i, CLAVE_LIBRE, 0);
    }
    b.xlt2(hecho.vsi, 0);
    let escrito = b.armar().and_then(|mut x| admin.actualizar_paquete(r, &mut x));
    for i in hecho.entradas.drain(..) {
        admin.soltar_recurso(r, RECURSO_TCAM, i)?;
    }
    for i in hecho.perfiles.drain(..) {
        admin.soltar_recurso(r, RECURSO_PERFIL, i)?;
    }
    escrito
}
