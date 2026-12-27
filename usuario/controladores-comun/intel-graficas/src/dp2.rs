//! DisplayPort 2.x: enlaces 128b/132b (UHBR 10, 13,5 y 20 Gb/s por carril), su
//! entrenamiento y la cuenta de las 64 ranuras de tiempo en que viajan. La
//! velocidad de un enlace así es la de la línea en unidades de 10 kbit/s
//! (1 000 000 es UHBR10).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::espera;
use controlador::fallo::{Causa, Fallo};
use pantalla::canal_aux::{self, Aux};
use pantalla::enlace::{self, Ajuste, Enlace, Patron, Transmisor, Velocidad};

/// La menor velocidad de este modo de enlace.
pub const UHBR10: u32 = 1_000_000;

mod dpcd {
    pub const CODIGOS: u32 = 0x006;
    /// La misma, en la zona extendida.
    pub const CODIGOS_EXTENDIDOS: u32 = 0x2206;
    pub const VELOCIDAD: u32 = 0x100;
    /// Ensanchado del reloj y código de línea (2: 128b/132b).
    pub const ENSANCHADO: u32 = 0x107;
    pub const PATRON: u32 = 0x102;
    pub const AJUSTE: u32 = 0x103;
    pub const COMPROBAR_PAQUETES: u32 = 0x121;
    pub const REPARTO: u32 = 0x1c0;
    pub const ESTADO: u32 = 0x202;
    pub const SALUD: u32 = 0x205;
    pub const REPARTO_ESTADO: u32 = 0x2c0;
    pub const VELOCIDADES: u32 = 0x2215;
    pub const PAUSA: u32 = 0x2216;
}

pub fn es_uhbr(e: &Enlace) -> bool {
    e.velocidad.simbolo_khz >= UHBR10
}

/// Las velocidades que tienen en común el monitor y el puerto (`propias`), de
/// la más rápida a la más lenta. Vacía si el monitor es de 8b/10b.
pub fn velocidades(aux: &mut dyn Aux, propias: &[u32]) -> Result<Vec<u32>, Fallo> {
    if propias.is_empty() {
        return Ok(Vec::new());
    }
    let mut codigos = canal_aux::leer_uno(aux, dpcd::CODIGOS)?;
    if codigos & 1 << 1 == 0 {
        codigos = canal_aux::leer_uno(aux, dpcd::CODIGOS_EXTENDIDOS).unwrap_or(0);
    }
    if codigos & 1 << 1 == 0 {
        return Ok(Vec::new());
    }
    let declara = canal_aux::leer_uno(aux, dpcd::VELOCIDADES)?;
    let mut lista: Vec<u32> = [(1u8, 2_000_000), (2, 1_350_000), (0, UHBR10)]
        .into_iter()
        .filter(|(bit, v)| declara & 1 << bit != 0 && propias.contains(v))
        .map(|(_, v)| v)
        .collect();
    lista.sort_unstable_by_key(|&v| core::cmp::Reverse(v));
    Ok(lista)
}

/// Datos que lleva, en kbit/s: el código 128b/132b y sus cabeceras dejan el
/// 96,71 %.
pub fn capacidad_kbps(velocidad: u32, carriles: u8) -> u64 {
    u64::from(velocidad) * 10 * u64::from(carriles) * 967_100 / 1_000_000
}

/// Las ranuras de las 64 que ocupa un modo, de a las que la gráfica sabe
/// repartir entre los carriles.
pub fn ranuras(e: &Enlace, pixel_khz: u32, bpp_16: u32) -> u64 {
    let datos = u64::from(pixel_khz) * u64::from(bpp_16) / 16;
    (datos * 64).div_ceil(capacidad_kbps(e.velocidad.simbolo_khz, e.carriles).max(1)).next_multiple_of(u64::from(4 / e.carriles.clamp(1, 4)))
}

/// Si cabe un modo, con cualquiera de los dos códigos de línea.
pub fn alcanza(e: &Enlace, pixel_khz: u32, bpp_16: u32) -> bool {
    if es_uhbr(e) { ranuras(e, pixel_khz, bpp_16) <= 64 } else { e.alcanza(pixel_khz, bpp_16) }
}

/// El reloj de símbolo, en kHz: un símbolo son 32 bits por carril.
pub fn simbolo_khz(e: &Enlace) -> u32 {
    if es_uhbr(e) { (u64::from(e.velocidad.simbolo_khz) * 10 / 32) as u32 } else { e.velocidad.simbolo_khz }
}

fn estado(aux: &mut dyn Aux) -> Result<[u8; 6], Fallo> {
    let mut e = [0u8; 6];
    canal_aux::leer(aux, dpcd::ESTADO, &mut e)?;
    Ok(e)
}

/// Los cuatro bits de estado de un carril.
fn carril(e: &[u8; 6], n: usize) -> u8 {
    e[n / 2] >> (4 * (n % 2)) & 0xf
}

const ECUALIZADO: u8 = 1 << 1;
const ENGANCHADO: u8 = 1 << 2;
const ALINEADO: u8 = 1 << 0;
const ALINEADO_EQ: u8 = 1 << 2;
const ALINEADO_CDS: u8 = 1 << 3;
const FALLO: u8 = 1 << 4;

fn todos(e: &[u8; 6], carriles: usize, bit: u8) -> bool {
    (0..carriles).all(|n| carril(e, n) & bit != 0)
}

/// Lo que el monitor pide de cada carril: su preajuste del emisor, que viaja
/// en el lugar del voltaje.
fn pedidos(e: &[u8; 6], carriles: usize) -> [Ajuste; 4] {
    let mut a = [Ajuste::default(); 4];
    for (n, x) in a.iter_mut().enumerate().take(carriles) {
        x.voltaje = e[4 + n / 2] >> (4 * (n % 2)) & 0xf;
    }
    a
}

fn pausa_us(aux: &mut dyn Aux) -> u64 {
    let v = canal_aux::leer_uno(aux, dpcd::PAUSA).unwrap_or(0x7f);
    let unidad = if v & 0x80 != 0 { 1 } else { 2 };
    (u64::from(v & 0x7f) + 1) * unidad * 1000
}

fn fallo_de(que: &str, e: &[u8; 6]) -> Fallo {
    Fallo::protocolo(format!("{que}: estado {e:02x?}"))
}

fn entrenar_uno(aux: &mut dyn Aux, t: &mut dyn Transmisor, e: &Enlace) -> Result<(), Fallo> {
    let n = usize::from(e.carriles.clamp(1, 4));
    let codigo = match e.velocidad.simbolo_khz {
        2_000_000 => 2,
        1_350_000 => 4,
        _ => 1,
    };
    t.encender(e)?;
    canal_aux::escribir(aux, dpcd::ENSANCHADO, &[0, 2])?;
    canal_aux::escribir(aux, dpcd::VELOCIDAD, &[codigo, e.carriles])?;
    canal_aux::escribir(aux, dpcd::PATRON, &[1])?;
    // El monitor deja de contestar por su AUX intermedio antes de seguir.
    if !espera::hasta(500_000, || canal_aux::leer_uno(aux, dpcd::SALUD).is_ok_and(|v| v & 1 << 3 == 0)) {
        return Err(Fallo::plazo("128b/132b: el monitor no quedó listo para entrenar"));
    }

    // Ecualización: el monitor va pidiendo preajustes.
    let mut pausa = pausa_us(aux);
    let inicial = pedidos(&estado(aux)?, n);
    t.ajustar(e, &inicial[..n])?;
    canal_aux::escribir(aux, dpcd::AJUSTE, &inicial.map(|a| a.voltaje)[..n])?;
    t.patron(e, Patron::Entrenar(2))?;
    canal_aux::escribir(aux, dpcd::PATRON, &[2])?;
    let mut vueltas = 0;
    loop {
        espera::pausa_us(pausa);
        let s = estado(aux)?;
        if s[2] & FALLO != 0 {
            return Err(fallo_de("128b/132b: el monitor dio por fallida la ecualización", &s));
        }
        if s[2] & ALINEADO != 0 && todos(&s, n, ECUALIZADO) {
            break;
        }
        vueltas += 1;
        if vueltas >= 20 {
            return Err(fallo_de("128b/132b: sin ecualizar", &s));
        }
        pausa = pausa_us(aux);
        let nuevo = pedidos(&s, n);
        t.ajustar(e, &nuevo[..n])?;
        canal_aux::escribir(aux, dpcd::AJUSTE, &nuevo.map(|a| a.voltaje)[..n])?;
    }
    let mut ultimo = [0u8; 6];
    let alineado = espera::hasta(450_000, || {
        ultimo = estado(aux).unwrap_or([0; 6]);
        ultimo[2] & (ALINEADO_EQ | FALLO) != 0
    });
    if !alineado || ultimo[2] & FALLO != 0 {
        return Err(fallo_de("128b/132b: los carriles no se alinearon", &ultimo));
    }

    // Alineación final entre carriles (CDS).
    canal_aux::escribir(aux, dpcd::PATRON, &[3])?;
    let hecho = espera::hasta(100_000, || {
        ultimo = estado(aux).unwrap_or([0; 6]);
        ultimo[2] & FALLO != 0 || ultimo[2] & (ALINEADO_EQ | ALINEADO_CDS) == ALINEADO_EQ | ALINEADO_CDS && todos(&ultimo, n, ENGANCHADO)
    });
    if !hecho || ultimo[2] & FALLO != 0 {
        return Err(fallo_de("128b/132b: sin la alineación final", &ultimo));
    }
    t.patron(e, Patron::Normal { mejorado: false })?;
    canal_aux::escribir(aux, dpcd::PATRON, &[0])
}

/// Entrena con la velocidad y los carriles de más ancho que funcionen y donde
/// quepa el modo.
pub fn entrenar(aux: &mut dyn Aux, t: &mut dyn Transmisor, velocidades: &[u32], carriles_maximo: u8, pixel_khz: u32, bpp_16: u32) -> Result<Enlace, Fallo> {
    let mut lista = candidatos(velocidades, carriles_maximo, pixel_khz, bpp_16);
    if lista.is_empty() {
        return Err(Fallo::nuevo(Causa::NoSoportado, format!("128b/132b: {pixel_khz} kHz no caben en ningún enlace")));
    }
    enlace::despertar(aux)?;
    // La suma de los paquetes secundarios, como pide la norma para este enlace.
    canal_aux::escribir(aux, dpcd::COMPROBAR_PAQUETES, &[1])?;
    let mut fallos = String::new();
    for e in lista.drain(..) {
        match entrenar_uno(aux, t, &e) {
            Ok(()) => return Ok(e),
            Err(f) => {
                fallos.push_str(&format!("\n{} carriles a {} Mb/s: {}", e.carriles, e.velocidad.simbolo_khz / 100, f));
                let _ = canal_aux::escribir(aux, dpcd::PATRON, &[0]);
                t.apagar()?;
                if f.causa == Causa::Ausente {
                    break;
                }
            }
        }
    }
    Err(Fallo::protocolo(format!("el enlace 128b/132b no entrenó:{fallos}")))
}

/// Los enlaces donde cabe un modo, con los carriles y velocidades de mayor a
/// menor.
pub fn candidatos(velocidades: &[u32], carriles_maximo: u8, pixel_khz: u32, bpp_16: u32) -> Vec<Enlace> {
    [4u8, 2, 1]
        .into_iter()
        .filter(|&c| c <= carriles_maximo)
        .flat_map(|carriles| velocidades.iter().map(move |&v| Enlace { carriles, velocidad: Velocidad { simbolo_khz: v, indice: None }, fec: false }))
        .filter(|e| ranuras(e, pixel_khz, bpp_16) <= 64)
        .collect()
}

/// Carga en el monitor la tabla de un flujo solo: las `ranuras` del canal 1
/// desde la primera (0 la vacía).
pub fn cargar_tabla(aux: &mut dyn Aux, ranuras: u8) -> Result<(), Fallo> {
    canal_aux::escribir(aux, dpcd::REPARTO_ESTADO, &[1])?;
    canal_aux::escribir(aux, dpcd::REPARTO, &[u8::from(ranuras != 0), 0, ranuras])?;
    if espera::hasta(400_000, || canal_aux::leer_uno(aux, dpcd::REPARTO_ESTADO).is_ok_and(|v| v & 1 != 0)) {
        Ok(())
    } else {
        Err(Fallo::plazo("128b/132b: el monitor no tomó la tabla de ranuras"))
    }
}

/// Si un enlace ya entrenado sigue en pie, con cualquiera de los dos códigos.
pub fn sano(aux: &mut dyn Aux, e: &Enlace) -> Result<(), Fallo> {
    if !es_uhbr(e) {
        return enlace::sano(aux, e);
    }
    let s = estado(aux)?;
    if todos(&s, usize::from(e.carriles.clamp(1, 4)), ECUALIZADO) && s[2] & ALINEADO != 0 {
        return Ok(());
    }
    Err(fallo_de("el monitor perdió el enlace 128b/132b", &s))
}
