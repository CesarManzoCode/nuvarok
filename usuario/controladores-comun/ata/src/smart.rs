//! SMART y las estadísticas del aparato (registro 0x04), leídas como `Salud`.

use alloc::format;
use alloc::string::String;

use controlador::familias::almacenamiento::{RegistrosAta, Salud};

use crate::mas::orden;

/// Subórdenes de SMART que contestan un bloque de 512 bytes.
pub mod suborden {
    pub const DATOS: u8 = 0xD0;
    pub const UMBRALES: u8 = 0xD1;
    pub const ACTIVAR: u8 = 0xD8;
    /// Sin datos: contesta en los registros (`veredicto`).
    pub const ESTADO: u8 = 0xDA;
}

/// La firma que va y vuelve en los 16 bits altos de los 24 de la dirección.
const FIRMA: u64 = 0xC2_4F00;
const FIRMA_FALLA: u64 = 0x2C_F400;

pub fn registros_smart(cual: u8) -> RegistrosAta {
    let con_datos = matches!(cual, suborden::DATOS | suborden::UMBRALES);
    RegistrosAta { orden: orden::SMART, caracteristicas: u16::from(cual), cuenta: u16::from(con_datos), lba: FIRMA, ..RegistrosAta::default() }
}

/// READ LOG EXT de una página. Es de 48 bits y por PIO.
pub fn registros_registro(registro: u8, pagina: u16) -> RegistrosAta {
    let [bajo, alto] = pagina.to_le_bytes();
    RegistrosAta {
        orden: orden::LEER_REGISTRO_EXT,
        cuenta: 1,
        lba: u64::from(registro) | u64::from(bajo) << 8 | u64::from(alto) << 32,
        ..RegistrosAta::default()
    }
}

/// El registro de estadísticas y sus páginas útiles.
pub const REGISTRO_ESTADISTICAS: u8 = 0x04;
pub const PAGINAS_ESTADISTICAS: [u8; 5] = [1, 3, 4, 5, 7];

/// Lo que contestó SMART RETURN STATUS; `None` si los registros no son suyos.
pub fn veredicto(r: &RegistrosAta) -> Option<bool> {
    match r.lba & 0xFF_FF00 {
        FIRMA => Some(true),
        FIRMA_FALLA => Some(false),
        _ => None,
    }
}

fn nombre_atributo(id: u8) -> &'static str {
    match id {
        1 => "errores de lectura",
        2 => "rendimiento",
        3 => "tiempo de arranque",
        4 => "arranques y paradas",
        5 => "sectores reasignados",
        7 => "errores de posicionamiento",
        9 => "horas encendido",
        10 => "reintentos de arranque",
        12 => "encendidos",
        184 => "errores de extremo a extremo",
        187 => "errores sin corregir",
        188 => "órdenes vencidas",
        190 => "temperatura del aire",
        192 => "apagones",
        193 => "cargas de las cabezas",
        194 => "temperatura",
        196 => "veces que reasignó",
        197 => "sectores pendientes",
        198 => "sectores sin corregir",
        199 => "errores de CRC en el cable",
        241 => "escrito",
        242 => "leído",
        _ => "propio del fabricante",
    }
}

/// Junta lo que se haya podido leer. `veredicto` es el de SMART RETURN STATUS y
/// `estadisticas(página)` da una del registro 0x04.
pub fn salud<'a>(datos: Option<&[u8]>, umbrales: Option<&[u8]>, veredicto: Option<bool>, estadisticas: impl Fn(u8) -> Option<&'a [u8]>) -> Salud {
    let mut s = Salud { bien: veredicto, ..Salud::default() };
    if let Some(d) = datos {
        atributos(d, umbrales, &mut s);
    }
    // Las estadísticas son de la norma y no del fabricante: valen más.
    let dato = |pagina: u8, d: usize| -> Option<u64> {
        let v = u64::from_le_bytes(estadisticas(pagina)?.get(d..d + 8)?.try_into().ok()?);
        // Bits 63 y 62: existe y vale. Los 48 bajos son el número.
        (v >> 62 == 3).then_some(v & 0xFFFF_FFFF_FFFF)
    };
    let pisar = |campo: &mut Option<u64>, valor: Option<u64>| *campo = valor.or(*campo);
    pisar(&mut s.encendidos, dato(1, 0x08));
    pisar(&mut s.horas, dato(1, 0x10));
    pisar(&mut s.reasignados, dato(3, 0x20));
    pisar(&mut s.errores_medio, dato(4, 0x08));
    s.bytes_escritos = dato(1, 0x18).map(|n| u128::from(n) * 512);
    s.bytes_leidos = dato(1, 0x28).map(|n| u128::from(n) * 512);
    if let Some(t) = dato(5, 0x08) {
        s.temperatura = Some(i32::from(t as u8 as i8) * 10);
    }
    s.desgaste = dato(7, 0x08).map(|n| n as u8);
    if s.bien == Some(false) {
        s.avisos.push(String::from("SMART dice que está por fallar"));
    }
    if let Some(n) = s.reasignados.filter(|&n| n != 0) {
        s.avisos.push(format!("{} sectores reasignados", n));
    }
    if s.desgaste.is_some_and(|d| d >= 100) {
        s.avisos.push(String::from("pasó la vida útil que le da su fabricante"));
    }
    s
}

/// Los 30 atributos: 12 bytes cada uno desde el byte 2.
fn atributos(d: &[u8], umbrales: Option<&[u8]>, s: &mut Salud) {
    for a in d.get(2..362).unwrap_or(&[]).chunks_exact(12).filter(|a| a[0] != 0) {
        let (id, valor, peor) = (a[0], a[3], a[4]);
        let crudo = u64::from_le_bytes([a[5], a[6], a[7], a[8], a[9], a[10], 0, 0]);
        let umbral = umbrales.and_then(|u| u.get(2..362)?.chunks_exact(12).find(|x| x[0] == id).map(|x| x[1]));
        match id {
            5 => s.reasignados = Some(crudo & 0xFFFF_FFFF),
            9 => s.horas = Some(crudo & 0xFFFF_FFFF),
            12 => s.encendidos = Some(crudo & 0xFFFF_FFFF),
            187 => s.errores_medio = Some(crudo & 0xFFFF_FFFF),
            192 => s.apagones = Some(crudo & 0xFFFF_FFFF),
            194 => s.temperatura = Some(i32::from(a[5] as i8) * 10),
            197 if crudo & 0xFFFF_FFFF != 0 => s.avisos.push(format!("{} sectores que no se pudieron leer esperan ser reasignados", crudo & 0xFFFF_FFFF)),
            _ => {}
        }
        let mut texto = format!("valor {}, peor {}, crudo {}", valor, peor, crudo);
        if let Some(u) = umbral.filter(|&u| u != 0) {
            texto += &format!(", umbral {}", u);
            if valor <= u {
                s.avisos.push(format!("el atributo {} ({}) está en {} y su umbral es {}", id, nombre_atributo(id), valor, u));
            }
        }
        s.otros.push((format!("SMART {} {}", id, nombre_atributo(id)), texto));
    }
}
