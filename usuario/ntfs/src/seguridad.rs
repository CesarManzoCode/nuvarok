//! `$Secure`: los descriptores de seguridad que el formateador escribe en
//! `$SDS`, y el cálculo de su resumen para el índice `$SDH`.
//!
//! Nuvarok no usa los descriptores (los permisos y dueños son cosa del montaje,
//! que los informa como no soportados); existen para que el volumen sea válido
//! para Windows, que exige que todo archivo apunte a un descriptor que exista.

use alloc::vec;
use alloc::vec::Vec;

use crate::bytes::*;

/// Identificador del descriptor de los archivos del sistema.
pub const SEGURIDAD_SISTEMA: u32 = 0x100;
/// Identificador del descriptor de la raíz y de los archivos nuevos.
pub const SEGURIDAD_USUARIOS: u32 = 0x101;

/// Distancia entre `$SDS` y su copia dentro del mismo flujo.
pub const DESPLAZAMIENTO_COPIA_SDS: u64 = 0x40000;

fn sid(autoridad: u8, subautoridades: &[u32]) -> Vec<u8> {
    let mut v = vec![0u8; 8 + 4 * subautoridades.len()];
    v[0] = 1;
    v[1] = subautoridades.len() as u8;
    v[7] = autoridad;
    for (i, s) in subautoridades.iter().enumerate() {
        e32(&mut v, 8 + 4 * i, *s);
    }
    v
}

fn ace_permitir(banderas: u8, mascara: u32, sid: &[u8]) -> Vec<u8> {
    let mut v = vec![0u8; 8 + sid.len()];
    v[0] = 0;
    v[1] = banderas;
    e16(&mut v, 2, (8 + sid.len()) as u16);
    e32(&mut v, 4, mascara);
    v[8..].copy_from_slice(sid);
    v
}

/// Arma un descriptor autocontenido: dueño, grupo y una lista de control de
/// acceso con las entradas dadas.
fn descriptor(dueno: &[u8], grupo: &[u8], aces: &[Vec<u8>]) -> Vec<u8> {
    let acl_tam: usize = 8 + aces.iter().map(|a| a.len()).sum::<usize>();
    let desp_acl = 20usize;
    let desp_dueno = desp_acl + acl_tam;
    let desp_grupo = desp_dueno + dueno.len();
    let total = desp_grupo + grupo.len();
    let mut v = vec![0u8; total];
    v[0] = 1;
    e16(&mut v, 2, 0x8004); // autocontenido, con lista de control de acceso
    e32(&mut v, 4, desp_dueno as u32);
    e32(&mut v, 8, desp_grupo as u32);
    e32(&mut v, 0xC, 0);
    e32(&mut v, 0x10, desp_acl as u32);
    v[desp_acl] = 2;
    e16(&mut v, desp_acl + 2, acl_tam as u16);
    e16(&mut v, desp_acl + 4, aces.len() as u16);
    let mut o = desp_acl + 8;
    for a in aces {
        v[o..o + a.len()].copy_from_slice(a);
        o += a.len();
    }
    v[desp_dueno..desp_dueno + dueno.len()].copy_from_slice(dueno);
    v[desp_grupo..desp_grupo + grupo.len()].copy_from_slice(grupo);
    v
}

/// Los dos descriptores con que nace un volumen: `(identificador, bytes)`.
pub fn descriptores_predeterminados() -> Vec<(u32, Vec<u8>)> {
    let sistema = sid(5, &[18]); // S-1-5-18
    let administradores = sid(5, &[32, 544]); // S-1-5-32-544
    let usuarios = sid(5, &[32, 545]); // S-1-5-32-545
    let autenticados = sid(5, &[11]); // S-1-5-11
    let solo_sistema = descriptor(
        &administradores,
        &sistema,
        &[ace_permitir(0, 0x001F_01FF, &sistema), ace_permitir(0, 0x001F_01FF, &administradores)],
    );
    let usuario = descriptor(
        &administradores,
        &sistema,
        &[
            ace_permitir(0x03, 0x001F_01FF, &sistema),
            ace_permitir(0x03, 0x001F_01FF, &administradores),
            ace_permitir(0x03, 0x0013_01BF, &autenticados),
            ace_permitir(0x03, 0x0012_00A9, &usuarios),
        ],
    );
    vec![(SEGURIDAD_SISTEMA, solo_sistema), (SEGURIDAD_USUARIOS, usuario)]
}

/// El resumen que usa `$SDH`: por cada palabra de 32 bits, se rota el
/// acumulado tres bits a la izquierda y se suma la palabra.
pub fn resumen(descriptor: &[u8]) -> u32 {
    let mut h: u32 = 0;
    let mut i = 0;
    while i + 4 <= descriptor.len() {
        h = h.rotate_left(3).wrapping_add(l32(descriptor, i));
        i += 4;
    }
    h
}

/// Una entrada de `$SDS`: cabecera de 20 bytes y descriptor, rellenada a 16.
pub fn entrada_sds(id: u32, desplazamiento: u64, descriptor: &[u8]) -> Vec<u8> {
    let largo = 20 + descriptor.len();
    let mut v = vec![0u8; (largo + 15) & !15];
    e32(&mut v, 0, resumen(descriptor));
    e32(&mut v, 4, id);
    e64(&mut v, 8, desplazamiento);
    e32(&mut v, 16, largo as u32);
    v[20..largo].copy_from_slice(descriptor);
    v
}
