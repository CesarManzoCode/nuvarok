//! TSSI: el lazo con el que el chip mide la potencia que emite y la corrige.
//! Se prepara en cada canal con las tablas del fabricante, la deriva térmica de
//! la placa y las correcciones de fábrica de cada unidad. El 8852A, que es
//! anterior, tiene sus propios pasos. El 8852B y el 8852BT además
//! miden el alineamiento emitiendo tramas de prueba (`tssi_alineado`); los demás
//! se quedan con los valores de tabla.

use controlador::fallo::Fallo;
use realtek_wifi::Regs;

use crate::archivo::Archivo;
use crate::banda_base::{self, poner, poner_campo, quitar, rf_escribir};
use crate::chip::Chip;
use crate::efuse::Fabrica;
use crate::sintonia::Sintonia;
use crate::transporte::Bus;
use crate::tssi_alineado::Alineado;
use crate::tssi_tablas::{
    DERIVA_8852A, DERIVA_8852B, Pasos, RTL8851B, RTL8852A, RTL8852B, RTL8852BT, RTL8852C, Tablas,
};

/// El elemento del archivo de firmware con la deriva térmica.
const ELEMENTO_DERIVA: u32 = 18;
/// Los tipos de fila de la deriva: de 0 a 3 los de 6 GHz (cuatro tramos cada
/// uno), de 4 a 7 los de 5 GHz (tres tramos) y de 8 a 15 los de 2,4 GHz (una
/// fila).
const TIPOS: u32 = 16;
const PUNTOS: usize = 30;

/// Lo de cada unidad y cada placa que necesita el lazo.
pub struct Datos {
    /// Por cadena: el ajuste de fábrica de CCK (6 grupos) y de OFDM (5 de
    /// 2,4 GHz y 14 de 5 GHz).
    cck: [[i8; 6]; 2],
    ofdm: [[i8; 19]; 2],
    /// Lo de 6 GHz (solo el 8852C): 32 grupos.
    ofdm_6: [[i8; 32]; 2],
    /// Por cadena: el recorte de la memoria física, por tramo (8, y 16 en 6
    /// GHz).
    recorte: [[i8; 8]; 2],
    recorte_6: [[i8; 16]; 2],
    termica: [u8; 2],
    /// Las filas de la deriva térmica, por tipo y tramo.
    deriva: [[[i8; PUNTOS]; 4]; 16],
    pub alineado: Alineado,
}

/// El byte de la memoria física en `direccion`, que está en la zona de
/// capacidades desde `base`.
fn capacidad(fabrica: &Fabrica, base: usize, direccion: usize) -> u8 {
    direccion.checked_sub(base).and_then(|i| fabrica.capacidades.get(i)).copied().unwrap_or(0xff)
}

pub(crate) fn filas_de_deriva(mapa: u32, bytes: &[u8]) -> [[[i8; PUNTOS]; 4]; 16] {
    let mut deriva = [[[0i8; PUNTOS]; 4]; 16];
    let mut filas = bytes.chunks_exact(PUNTOS);
    for (tipo, destino) in (0..TIPOS).zip(deriva.iter_mut()) {
        if mapa & (1 << tipo) == 0 {
            continue;
        }
        let cuantas = match tipo {
            0..4 => 4,
            4..8 => 3,
            _ => 1,
        };
        for hueco in destino.iter_mut().take(cuantas) {
            let Some(fila) = filas.next() else { return deriva };
            for (v, b) in hueco.iter_mut().zip(fila) {
                *v = *b as i8;
            }
        }
    }
    deriva
}

/// Lee de la memoria física las filas de recorte, cuyas direcciones van hacia
/// atrás. Si ninguna está escrita quedan en cero.
fn recortes<const N: usize>(fabrica: &Fabrica, base: usize, desde: [usize; 2]) -> ([[i8; N]; 2], bool) {
    let mut recorte = [[0i8; N]; 2];
    let mut escrito = false;
    for (cadena, primera) in recorte.iter_mut().zip(desde) {
        for (i, v) in cadena.iter_mut().enumerate() {
            let b = capacidad(fabrica, base, primera - i);
            escrito |= b != 0xff;
            *v = b as i8;
        }
    }
    (recorte, escrito)
}

/// Copia a enteros con signo una tira de bytes de la memoria de fábrica.
fn con_signo<const N: usize>(bytes: &[u8]) -> [i8; N] {
    let mut v = [0i8; N];
    for (v, b) in v.iter_mut().zip(bytes) {
        *v = *b as i8;
    }
    v
}

impl Datos {
    /// `None` en los chips cuyo lazo no está escrito o si el archivo no trae la
    /// deriva de la placa que hace falta.
    pub fn nuevos(chip: Chip, archivo: &Archivo, fabrica: &Fabrica, base: usize) -> Option<Datos> {
        let deriva = match chip {
            // El 8852A usa la de su archivo y, si no la trae, la de las fuentes.
            Chip::R8852a => archivo
                .con_cabecera(ELEMENTO_DERIVA)
                .and_then(|(_, cabecera, contenido)| {
                    let mapa = cabecera.get(24..28).and_then(|b| b.try_into().ok()).map(u32::from_le_bytes)?;
                    (mapa & 0x0ff0 == 0x0ff0).then(|| filas_de_deriva(mapa, contenido))
                })
                .unwrap_or_else(|| filas_de_deriva(0x0ff0, &DERIVA_8852A.map(|v| v as u8))),
            // El 8852B la trae en las fuentes; los demás, en su archivo.
            Chip::R8852b => filas_de_deriva(0x0ff0, &DERIVA_8852B.map(|v| v as u8)),
            Chip::R8852bt | Chip::R8852c | Chip::R8851b => {
                let (_, cabecera, contenido) = archivo.con_cabecera(ELEMENTO_DERIVA)?;
                let mapa = cabecera.get(24..28).and_then(|b| b.try_into().ok()).map(u32::from_le_bytes)?;
                // Las filas sin las que no sirve: las de 2,4 y 5 GHz de cada
                // cadena y, en el 8852C, las de 6 GHz.
                let hacen_falta = match chip {
                    Chip::R8852c => 0x0fff,
                    Chip::R8851b => 0x0cc0,
                    _ => 0x0ff0,
                };
                if mapa & hacen_falta != hacen_falta {
                    return None;
                }
                filas_de_deriva(mapa, contenido)
            }
            _ => return None,
        };
        let (mut recorte, escrito) = recortes(fabrica, base, [0x5d6, 0x5ab]);
        let (mut recorte_6, escrito_6) =
            if chip == Chip::R8852c { recortes(fabrica, base, [0x5ce, 0x5a3]) } else { ([[0; 16]; 2], false) };
        if !escrito && !escrito_6 {
            (recorte, recorte_6) = ([[0; 8]; 2], [[0; 16]; 2]);
        }
        let de = |cadena: usize| fabrica.tssi.get(cadena).map_or(&[][..], |f| &f[..]);
        Some(Datos {
            alineado: Alineado::default(),
            cck: [0, 1].map(|c| con_signo(de(c))),
            ofdm: [0, 1].map(|c| con_signo(de(c).get(6..).unwrap_or(&[]))),
            ofdm_6: [0, 1].map(|c| con_signo(fabrica.tssi_6.get(c).map_or(&[][..], |f| &f[..]))),
            recorte,
            recorte_6,
            termica: fabrica.termica,
            deriva,
        })
    }

    /// La deriva de un tipo (numerado como en el elemento) y un tramo.
    fn fila(&self, tipo: usize, tramo: usize) -> [i8; PUNTOS] {
        self.deriva.get(tipo).and_then(|t| t.get(tramo)).copied().unwrap_or([0; PUNTOS])
    }
}

/// El grupo de canal del ajuste de CCK.
pub(crate) fn grupo_cck(canal: u8) -> usize {
    match canal {
        3..=5 => 1,
        6..=8 => 2,
        9..=11 => 3,
        12..=13 => 4,
        14 => 5,
        _ => 0,
    }
}

/// El grupo de canal del ajuste de OFDM; entre dos grupos se promedia, y por
/// eso se devuelven los dos (iguales si el canal cae en uno).
pub(crate) fn grupos_ofdm(canal: u8) -> (usize, usize) {
    let de = |primero: u8, base: usize| {
        // Cada ocho canales, cinco del grupo y tres a mitad de camino.
        let i = canal - primero;
        let g = base + usize::from(i / 8);
        (g, g + usize::from(i % 8 > 4))
    };
    match canal {
        1..=2 => (0, 0),
        3..=5 => (1, 1),
        6..=8 => (2, 2),
        9..=11 => (3, 3),
        12..=14 => (4, 4),
        // El último grupo de cada tramo no tiene con quién promediar.
        36..=64 => if canal >= 60 { (8, 8) } else { de(36, 5) },
        100..=144 => if canal >= 140 { (14, 14) } else { de(100, 9) },
        149..=177 => if canal >= 173 { (18, 18) } else { de(149, 15) },
        _ => (0, 0),
    }
}

/// Los grupos del ajuste de OFDM en 6 GHz: cada 32 canales, cuatro grupos de
/// ocho.
pub(crate) fn grupos_ofdm_6(canal: u8) -> (usize, usize) {
    let i = usize::from(canal.saturating_sub(1));
    let (bloque, dentro) = (i / 32, i % 32);
    let g = bloque * 4 + dentro / 8;
    // Entre dos grupos del mismo bloque se promedia.
    (g, g + usize::from(dentro % 8 > 4 && dentro / 8 < 3))
}

/// Los tramos del recorte de fábrica en 6 GHz: cada 32 canales, dos de
/// dieciséis, promediando a mitad de camino.
fn grupos_recorte_6(canal: u8) -> (usize, usize) {
    let i = usize::from(canal.saturating_sub(1));
    let (bloque, dentro) = (i / 32, i % 32);
    let g = bloque * 2 + dentro / 16;
    (g, g + usize::from((13..16).contains(&dentro)))
}

/// Los dos tramos del recorte en 2,4 y 5 GHz; el 8852C promedia además en los
/// huecos de 5 GHz.
fn grupos_recorte(chip: Chip, canal: u8) -> (usize, usize) {
    if chip == Chip::R8852c {
        match canal {
            49..=51 => return (2, 3),
            113..=115 => return (4, 5),
            _ => {}
        }
    }
    let g = grupo_recorte(canal);
    (g, g)
}

/// El tramo del recorte de fábrica.
fn grupo_recorte(canal: u8) -> usize {
    match canal {
        9..=14 => 1,
        36..=48 => 2,
        52..=64 => 3,
        100..=112 => 4,
        116..=128 => 5,
        132..=144 => 6,
        149..=177 => 7,
        _ => 0,
    }
}

/// El tramo de 5 GHz: 36 a 64, 100 a 144 y 149 a 177.
fn tramo_5(canal: u8) -> usize {
    match canal {
        100..=144 => 1,
        149.. => 2,
        _ => 0,
    }
}

fn cargar(r: &mut Regs<Bus>, chip: Chip, pasos: Pasos) -> Result<(), Fallo> {
    for &(dir, mascara, valor) in pasos {
        if dir & 0x8000_0000 != 0 {
            let cadena = (dir >> 24 & 1) as u8;
            rf_escribir(r, chip, cadena, dir & 0x00ff_ffff, mascara, valor)?;
        } else {
            poner_campo(r, dir, mascara, valor);
        }
    }
    Ok(())
}

fn apagar(r: &mut Regs<Bus>, chip: Chip, t: &Tablas) -> Result<(), Fallo> {
    match chip {
        Chip::R8852c => {
            for pasos in t.apagado {
                cargar(r, chip, pasos)?;
            }
        }
        Chip::R8851b => {
            quitar(r, 0x5820, 1 << 31);
            poner_campo(r, 0x5818, 1 << 28, 0);
            poner_campo(r, 0x5818, 1 << 28, 1);
            poner_campo(r, 0x5818, 1 << 28, 0);
            poner(r, 0x58e4, 1 << 14);
        }
        _ => {
            for base in [0x5800, 0x7800] {
                quitar(r, base + 0x20, 1 << 31);
                poner_campo(r, base + 0x18, 0x1800_0000, 1);
                poner(r, base + 0xe4, 1 << 14);
            }
        }
    }
    Ok(())
}

/// La tabla que traduce la deriva térmica en correcciones de potencia: 64
/// entradas, las primeras 32 para cuando se enfría y las otras (de atrás hacia
/// adelante) para cuando se calienta.
fn termica(r: &mut Regs<Bus>, datos: &Datos, cadena: usize, s: &Sintonia) {
    let base = 0x5800 + cadena as u32 * 0x2000;
    // Los tipos pares son los de enfriarse y van seguidos del de calentarse;
    // la cadena B va antes que la A.
    let (enfria, tramo) = if s.seis {
        // En 6 GHz hay una fila cada dos subtramos de la sintonía.
        (2, s.tramo().saturating_sub(4))
    } else if s.cinco {
        (6, tramo_5(s.central))
    } else {
        (10, 0)
    };
    let enfria = if cadena == 0 { enfria } else { enfria - 2 };
    let abajo = datos.fila(enfria, tramo);
    let arriba = datos.fila(enfria + 1, tramo);
    let medida = datos.termica.get(cadena).copied().unwrap_or(0xff);
    let mut tabla = [0i8; 64];
    if medida != 0xff {
        let punto = |fila: &[i8; PUNTOS], i: usize| fila.get(i).or_else(|| fila.last()).copied().unwrap_or(0);
        for (i, v) in tabla.iter_mut().take(32).enumerate() {
            *v = punto(&abajo, i).wrapping_neg();
        }
        for (i, v) in tabla.iter_mut().rev().take(32).enumerate() {
            *v = punto(&arriba, i + 1);
        }
    }
    poner_campo(r, base + 0x10, 1 << 16, 0);
    poner_campo(r, base + 0x10, 1 << 24, 1);
    // Sin medida de fábrica se toma la del medio de la escala.
    let de_referencia = if medida == 0xff { 32 } else { u32::from(medida) };
    poner_campo(r, base + 0x10, 0xfc00, de_referencia);
    poner_campo(r, base + 0x64, 0x03f0_0000, de_referencia);
    for (i, cuatro) in tabla.chunks_exact(4).enumerate() {
        let v = cuatro.iter().rev().fold(0u32, |v, &b| v << 8 | u32::from(b as u8));
        r.e32(0x10000 + base + 0x400 + 4 * i as u32, v);
    }
    poner_campo(r, base + 0x64, 1 << 26, 1);
    poner_campo(r, base + 0x64, 1 << 26, 0);
}

fn encender(r: &mut Regs<Bus>, chip: Chip, t: &Tablas, cadenas: u8) -> Result<(), Fallo> {
    for cadena in 0..cadenas {
        let n = usize::from(cadena);
        let base = 0x5800 + u32::from(cadena) * 0x2000;
        let de = |par: &[Pasos; 2]| par.get(n).copied().unwrap_or(&[]);
        match chip {
            Chip::R8852c => {
                cargar(r, chip, de(&t.seguimiento))?;
                cargar(r, chip, de(&t.promedio))?;
                cargar(r, chip, de(&t.encendido))?;
                continue;
            }
            Chip::R8851b => {
                cargar(r, chip, de(&t.seguimiento))?;
                cargar(r, chip, de(&t.promedio))?;
            }
            _ => {
                poner_campo(r, base + 0x14, 1 << 11, 0);
                // El campo del promedio no está en el mismo lugar en las dos
                // cadenas, pero es el mismo.
                poner_campo(r, base + 0xe4, 0x000f_f800, 0x10);
            }
        }
        poner_campo(r, base + 0xe4, 1 << 14, 0);
        quitar(r, base + 0x20, 1 << 31);
        poner(r, base + 0x20, 1 << 31);
        rf_escribir(r, chip, cadena, 0x10055, 1 << 7, 1)?;
        if chip == Chip::R8851b {
            poner_campo(r, base + 0x18, 1 << 28, 0);
        }
        poner_campo(r, base + 0x18, 0x1800_0000, 3);
        poner_campo(r, base + 0x18, 0xff, 0xc0);
        poner_campo(r, base + 0x18, 1 << 28, 0);
        poner_campo(r, base + 0x18, 1 << 28, 1);
    }
    Ok(())
}

/// Las correcciones de fábrica del canal, para cada ancho.
fn correcciones(r: &mut Regs<Bus>, chip: Chip, datos: &Datos, s: &Sintonia, cadenas: u8) {
    for cadena in 0..usize::from(cadenas) {
        let base = 0x5800 + cadena as u32 * 0x2000;
        let de = |fila: Option<&[i8]>, (a, b): (usize, usize)| {
            let v = |i: usize| i32::from(fila.and_then(|f| f.get(i)).copied().unwrap_or(0));
            (v(a) + v(b)) / 2
        };
        let (ofdm, recorte) = if s.seis {
            (
                de(datos.ofdm_6.get(cadena).map(|f| &f[..]), grupos_ofdm_6(s.central)),
                de(datos.recorte_6.get(cadena).map(|f| &f[..]), grupos_recorte_6(s.central)),
            )
        } else {
            (
                de(datos.ofdm.get(cadena).map(|f| &f[..]), grupos_ofdm(s.central)),
                de(datos.recorte.get(cadena).map(|f| &f[..]), grupos_recorte(chip, s.central)),
            )
        };
        let cck = grupo_cck(s.central);
        let de_cck = de(datos.cck.get(cadena).map(|f| &f[..]), (cck, cck)) + recorte;
        for d in [0x58, 0x60] {
            poner_campo(r, base + d, 0x003f_f000, de_cck as u32);
        }
        for d in [0x28, 0x30, 0x38, 0x40, 0x48, 0x50] {
            poner_campo(r, base + d, 0x003f_f000, (ofdm + recorte) as u32);
        }
    }
}

/// El lazo del 8852A. Con `completa` en falso (mientras se recorren canales)
/// solo se carga lo que depende del canal. No sigue a la temperatura por
/// programa: eso es para potencias de más de 36 dBm, que ninguna regla admite.
fn poner_canal_8852a(r: &mut Regs<Bus>, datos: &Datos, s: &Sintonia, completa: bool) -> Result<(), Fallo> {
    let chip = Chip::R8852a;
    let t = &RTL8852A;
    let banda = if !s.cinco { 0 } else { 1 + tramo_5(s.central) };
    cargar(r, chip, t.apagado)?;
    for cadena in 0..2u8 {
        let n = usize::from(cadena);
        let de = |par: &[Pasos; 2]| par.get(n).copied().unwrap_or(&[]);
        // La ganancia de envío de la radio queda bajo el control del lazo.
        rf_escribir(r, chip, cadena, 0x7f, if s.cinco { 1 << 8 } else { 1 << 1 }, 1)?;
        cargar(r, chip, t.sistema)?;
        cargar(r, chip, if s.cinco { t.sistema_5g } else { t.sistema_2g })?;
        if completa {
            cargar(r, chip, de(&t.potencia))?;
            cargar(r, chip, if s.cinco { t.potencia_5g } else { t.potencia_2g })?;
            cargar(r, chip, de(&t.potencia_tb))?;
            cargar(r, chip, de(&t.continua))?;
        }
        termica(r, datos, n, s);
        if completa {
            for pasos in [&t.convertidor, &t.curva, &t.escalones, &t.pendiente] {
                cargar(r, chip, de(pasos))?;
            }
        }
        cargar(r, chip, t.ajuste.get(n).and_then(|a| a.get(banda)).copied().unwrap_or(&[]))?;
    }
    for n in 0..2 {
        for pasos in [&t.seguimiento, &t.promedio, &t.encendido] {
            cargar(r, chip, pasos.get(n).copied().unwrap_or(&[]))?;
        }
    }
    correcciones(r, chip, datos, s, 2);
    if completa {
        cargar(r, chip, t.marcha)?;
    }
    r.comprobar("preparar el lazo de potencia")
}

/// Prepara el lazo de las cadenas para el canal puesto. No puede haber envíos
/// en curso. Con `completa` en falso (mientras se recorren canales) no se
/// vuelven a cargar las tablas que no dependen del canal.
pub fn poner_canal(r: &mut Regs<Bus>, chip: Chip, datos: &mut Datos, s: &Sintonia, completa: bool) -> Result<(), Fallo> {
    let t: &Tablas = match chip {
        Chip::R8852a => return poner_canal_8852a(r, datos, s, completa),
        Chip::R8852bt => &RTL8852BT,
        Chip::R8852c => &RTL8852C,
        Chip::R8851b => &RTL8851B,
        _ => &RTL8852B,
    };
    let cadenas = banda_base::cadenas(chip);
    let de_bx = matches!(chip, Chip::R8852b | Chip::R8852bt);
    let predistorsion = [0x81bc, 0x82bc].map(|d| banda_base::leer(r, d));
    if chip == Chip::R8852bt {
        for d in [0x81bc, 0x82bc] {
            quitar(r, d, 1 << 24);
        }
    }
    apagar(r, chip, t)?;
    let banda = if !s.cinco { 0 } else { 1 + tramo_5(s.central) };
    for cadena in 0..cadenas {
        let n = usize::from(cadena);
        if de_bx {
            // La ganancia de envío de la radio queda bajo el control del lazo.
            let bit = if s.cinco { 1 << 8 } else { 1 << 1 };
            rf_escribir(r, chip, cadena, 0x7f, bit, 1)?;
        }

        cargar(r, chip, t.sistema)?;
        if chip == Chip::R8852bt {
            poner_campo(r, 0x0704, 0x300, u32::from(s.ancho == 2));
        }
        if chip == Chip::R8852c {
            // El reloj del convertidor del lazo sigue a la anchura.
            let reloj = match s.ancho {
                3 => 2,
                2 => 1,
                _ => 0,
            };
            poner_campo(r, 0x566c + u32::from(cadena) * 0x2000, 0x0003_0000, reloj);
        }
        let de = |par: &[Pasos; 2]| par.get(n).copied().unwrap_or(&[]);
        cargar(r, chip, de(if s.cinco { &t.sistema_5g } else { &t.sistema_2g }))?;
        if completa {
            cargar(r, chip, de(&t.potencia))?;
            cargar(r, chip, de(&t.potencia_tb))?;
        }
        // En el 8852C la continua del lazo depende de la banda y se repone en
        // cada canal.
        if completa || chip == Chip::R8852c {
            cargar(r, chip, de(&t.continua))?;
            cargar(r, chip, de(if s.cinco { &t.continua_5g } else { &t.continua_2g }))?;
        }
        if completa {
            cargar(r, chip, de(&t.reparto))?;
        }
        termica(r, datos, n, s);
        if completa {
            cargar(r, chip, de(&t.convertidor))?;
        }
        if completa || !de_bx {
            cargar(r, chip, de(if s.cinco { &t.curva_5g } else { &t.curva_2g }))?;
        }
        if s.seis {
            cargar(r, chip, de(&t.ajuste_6g))?;
        } else {
            cargar(r, chip, t.ajuste.get(n).and_then(|a| a.get(banda)).copied().unwrap_or(&[]))?;
        }
        if completa {
            cargar(r, chip, de(&t.pendiente))?;
            cargar(r, chip, de(&t.marcha))?;
        }
    }
    datos.alineado.en_el_canal(r, chip, s, completa);
    encender(r, chip, t, cadenas)?;
    correcciones(r, chip, datos, s, cadenas);
    if chip == Chip::R8852bt {
        for (d, v) in [0x81bc, 0x82bc].into_iter().zip(predistorsion) {
            banda_base::escribir(r, d, v);
        }
    }
    r.comprobar("preparar el lazo de potencia")
}
