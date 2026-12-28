//! El firmware y la calibración del CS35L56 y el CS35L63: el parche que la
//! máquina trae para su DSP y su ajuste de altavoces, y lo que la fábrica midió
//! de cada amplificador y dejó en una variable de UEFI.
//!
//! El amplificador suena con lo de su ROM sin nada de esto, así que lo que
//! falle antes de tocarlo solo se anota.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use biblioteca::interfaz::GuidEfi;
use controlador::{Con, Fallo, Firmware, espera};
use nv::tiempo::Duracion;

use crate::acceso::Acceso;
use crate::chip::Entorno;
use crate::cs_dsp::{Control, Memorias, Tabla, Tramo, leer_bin, leer_wmfw};

const MEMORIAS: Memorias = Memorias {
    pm_empaquetada: 0x0380_0000,
    xm_empaquetada: 0x0200_0000,
    ym_empaquetada: 0x02c0_0000,
    xm: 0x0280_0000,
    ym: 0x0340_0000,
};

/// Buzón de órdenes al DSP: vuelve a cero cuando la orden se cumplió.
pub(crate) const BUZON: u32 = 0x1_1020;
const APAGAR: u32 = 0x0200_0005;
const REINICIAR: u32 = 0x0200_0007;
const RELEER: u32 = 0x0b00_0003;
/// Estado de energía del DSP tras la orden de apagarse.
const APAGADO: u32 = 1;
/// Desde este estado el DSP está en marcha.
const ARRANCADO: u32 = 2;

const VERSION_FW: u32 = 0x0280_0010;
const RESTRICCIONES: u32 = 0x0001_90f0;
const RESTRINGIDO: u32 = 0x7;
const FALTA_FIRMWARE: u32 = 0x1;
/// Identidad del silicio: tres palabras de la OTP (CS35L56) o dos registros (CS35L63).
const OTP_IDENTIDAD: u32 = 0x0003_00d4;
const DADO_IDENTIDAD: u32 = 0x0001_7040;

/// Trozos en que se escribe la memoria del DSP.
const TROZO: usize = 256;

/// Los registros que cambian de una familia a otra.
#[derive(Clone, Copy)]
pub(crate) struct Registros {
    pub l63: bool,
    pub revision: u32,
    /// El registro 0: la identidad del chip.
    pub identidad: u32,
}

impl Registros {
    /// Dónde dice el DSP que arrancó.
    pub fn estado_dsp(&self) -> u32 {
        match (self.l63, self.revision) {
            (true, _) => 0x0280_3c04,
            (false, 0xb0) => 0x0280_21e0,
            (false, _) => 0x0280_3d20,
        }
    }

    fn estado_energia(&self) -> u32 {
        match (self.l63, self.revision) {
            (true, _) => 0x0280_4518,
            (false, 0xb0) => 0x0280_4308,
            (false, _) => 0x0280_4678,
        }
    }

    fn proteccion(&self) -> u32 {
        if self.l63 { 0x0340_009c } else { 0x0340_00d8 }
    }

    fn algoritmo_calibracion(&self) -> u32 {
        if self.l63 { 0xbf210 } else { 0x9f210 }
    }

    /// El nombre de la pieza en sus archivos.
    fn pieza(&self) -> String {
        let tipo = if self.l63 { self.identidad >> 4 } else { self.identidad };
        format!("cs35l{:02x}", tipo & 0xff)
    }
}

struct Imagen {
    nombre: String,
    datos: Vec<u8>,
}

/// Pide `<dir><pieza>-<estado>-misc[-<sistema>][-<sufijo>].<tipo>`.
fn pedir(fw: &Firmware, dir: &str, base: &str, sistema: Option<&str>, sufijo: Option<&str>, tipo: &str) -> Option<Imagen> {
    let mut archivo = String::from(base);
    for parte in [sistema, sufijo].into_iter().flatten() {
        archivo.push('-');
        archivo.push_str(parte);
    }
    archivo.push('.');
    archivo.push_str(tipo);
    let limpio: String = archivo
        .chars()
        .map(|c| match c {
            c if c.is_ascii_alphanumeric() => c.to_ascii_lowercase(),
            '.' => '.',
            _ => '-',
        })
        .collect();
    let nombre = format!("{}{}", dir, limpio);
    fw.leer(&nombre).ok().map(|datos| Imagen { nombre, datos })
}

/// El firmware y el ajuste que tocan: primero los de esta placa (con su
/// altavoz y sin él) y después los que sirven para cualquiera.
fn buscar(fw: &Firmware, base: &str, sistema: Option<&str>, sufijo: Option<&str>) -> (Option<Imagen>, Option<Imagen>) {
    const DIR: &str = "cirrus/";
    if let Some(s) = sistema {
        let mut wmfw = pedir(fw, DIR, base, Some(s), sufijo, "wmfw");
        // Con un firmware propio de este altavoz, el ajuste también tiene que serlo.
        let propio = sufijo.is_some() && wmfw.is_some();
        if sufijo.is_some() && wmfw.is_none() {
            wmfw = pedir(fw, DIR, base, Some(s), None, "wmfw");
        }
        let mut bin = pedir(fw, DIR, base, Some(s), sufijo, "bin");
        if sufijo.is_some() && bin.is_none() && !propio {
            bin = pedir(fw, DIR, base, Some(s), None, "bin");
        }
        if wmfw.is_some() || bin.is_some() {
            return (wmfw, bin);
        }
    }
    if let Some(wmfw) = pedir(fw, "", base, None, None, "wmfw") {
        return (Some(wmfw), pedir(fw, "", base, None, None, "bin"));
    }
    (pedir(fw, DIR, base, None, None, "wmfw"), pedir(fw, DIR, base, None, None, "bin"))
}

fn orden(a: &Acceso, orden: u32) -> Result<(), Fallo> {
    a.escribir(BUZON, orden)?;
    a.hasta("el DSP del amplificador no atiende su buzón", BUZON, u32::MAX, 0, 250)?;
    Ok(())
}

fn subir(a: &Acceso, tramos: &[Tramo]) -> Result<(), Fallo> {
    // En SPI cada transacción lleva delante la dirección y un relleno.
    let largo = a.spi().map_or(TROZO, |s| (s.maximo().saturating_sub(8) & !3).clamp(4, TROZO));
    for t in tramos {
        for (i, trozo) in t.datos.chunks(largo).enumerate() {
            a.escribir_bloque(t.registro.wrapping_add((i * largo) as u32), trozo)?;
        }
    }
    Ok(())
}

/// Pone el firmware y la calibración de esta máquina. Devuelve qué quedó; un
/// error es que el amplificador se quedó sin poder sonar.
pub(crate) fn cargar(a: &Acceso, e: &mut Entorno, r: Registros) -> Result<String, Fallo> {
    let proteccion = a.leer(r.proteccion()).con("leer el estado de protección")?;
    let falta = proteccion & FALTA_FIRMWARE != 0;
    let version = a.leer(VERSION_FW).con("leer la versión del firmware")?;
    let cerrado = a.leer(RESTRICCIONES).con("leer las restricciones del chip")? & RESTRINGIDO != 0;
    // Con firmware puesto, los archivos tienen que ser de esa versión.
    let estado = if falta {
        format!("{:02x}-dsp1", r.revision)
    } else {
        format!("{:02x}{}-{:06x}-dsp1", r.revision, if cerrado { "-s" } else { "" }, version)
    };
    let base = format!("{}-{}-misc", r.pieza(), estado);
    let sufijo = match (a.soundwire(), e.maquina.enlace) {
        (Some(s), Some(enlace)) => Some(format!("l{}u{}", enlace, s.unico())),
        _ => None,
    };
    let (wmfw, bin) = buscar(&e.firmware, &base, e.maquina.sistema.as_deref(), sufijo.as_deref());
    let sin_el = if falta { ", que sin él está incompleto" } else { "" };
    if wmfw.is_none() && bin.is_none() {
        return Ok(format!(
            "sin firmware para esta máquina (cirrus/{} del subsistema {}): suena con el ajuste de la ROM{}",
            base,
            e.maquina.sistema.as_deref().unwrap_or("desconocido"),
            sin_el
        ));
    }
    // Las imágenes se leen antes de parar el DSP: si no sirven, no se toca.
    let (tramos, controles) = match &wmfw {
        Some(i) => match leer_wmfw(&i.datos, &MEMORIAS) {
            Ok(v) => v,
            Err(f) => return Ok(format!("{}: {}; suena con el ajuste de la ROM{}", i.nombre, f, sin_el)),
        },
        None => (Vec::new(), Vec::new()),
    };

    orden(a, APAGAR).con("apagar el DSP para cargarle el firmware")?;
    a.hasta("el DSP del amplificador no se apaga", r.estado_energia(), u32::MAX, APAGADO, 250)?;
    subir(a, &tramos).con("subir el firmware del amplificador")?;
    let tabla = Tabla::leer(&MEMORIAS, |reg| a.leer(reg)).con("leer la tabla de algoritmos")?;
    let mut nota = wmfw.as_ref().map_or_else(|| String::from("sin firmware propio"), |i| i.nombre.clone());
    if let Some(i) = &bin {
        match leer_bin(&i.datos, &MEMORIAS, &tabla) {
            Ok((bloques, ajenos)) => {
                subir(a, &bloques).con("subir el ajuste del amplificador")?;
                nota.push_str(&format!(" y {}", i.nombre));
                if ajenos != 0 {
                    nota.push_str(&format!(" ({} bloques de algoritmos que el firmware no tiene)", ajenos));
                }
            }
            Err(f) => nota.push_str(&format!("; {}: {}", i.nombre, f)),
        }
    } else {
        nota.push_str("; sin ajuste de altavoces");
    }

    // Reinicio de sistema: arranca ya con lo cargado. Por SoundWire se suelta
    // del bus y vuelve; el chip puede irse antes de acusar la última escritura.
    a.escribir(r.estado_dsp(), 0).con("preparar el reinicio del amplificador")?;
    let _ = a.escribir(BUZON, REINICIAR);
    nv::hilo::dormir(Duracion::desde_ms(3));
    let volvio = espera::hasta(5_000_000, || matches!(a.leer(r.estado_dsp()), Ok(v) if (ARRANCADO..0xffff).contains(&v)));
    if !volvio {
        return Err(Fallo::plazo("el amplificador no vuelve a arrancar tras cargarle el firmware"));
    }
    if falta {
        a.cambiar(r.proteccion(), FALTA_FIRMWARE, 0).con("quitar la marca de firmware ausente")?;
    }
    match calibrar(a, e, r, cerrado, &tabla, &controles) {
        Ok(que) => {
            nota.push_str(&format!("; {}", que));
            orden(a, RELEER).con("aplicar el ajuste")?;
        }
        Err(f) => nota.push_str(&format!("; calibración: {}", f)),
    }
    Ok(nota)
}

/// Lo que la fábrica midió de un amplificador.
struct Medida {
    ambiente: i8,
    estado: u8,
    resistencia: u16,
}

/// La identidad del silicio, con la que la calibración nombra a cada chip.
fn identidad_silicio(a: &Acceso, r: Registros) -> Result<u64, Fallo> {
    if r.l63 {
        let baja = a.leer(DADO_IDENTIDAD)?;
        let alta = a.leer(DADO_IDENTIDAD + 4)?;
        return Ok(u64::from(alta) << 32 | u64::from(baja));
    }
    let p0 = a.leer_otp(OTP_IDENTIDAD)?;
    let p1 = a.leer_otp(OTP_IDENTIDAD + 4)?;
    let p2 = a.leer_otp(OTP_IDENTIDAD + 8)?;
    let alta = p1 >> 8;
    let baja = (p0 >> 24) | (p1 & 0xff) << 8 | ((p0 >> 16) & 0xff) << 16 | (p2 & 0xff) << 24;
    Ok(u64::from(alta) << 32 | u64::from(baja))
}

/// La entrada de un amplificador en la tabla de calibraciones: la que lleva su
/// identidad o, si no hay, la de su posición cuando esa no lleva ninguna.
fn elegir(datos: &[u8], identidad: u64, posicion: Option<usize>) -> Option<Medida> {
    const LARGO: usize = 20;
    let cuantas = datos.get(4..8).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))?;
    if cuantas > 128 {
        return None;
    }
    let entradas = datos.get(8..)?.get(..cuantas as usize * LARGO)?;
    let destino = |x: &[u8]| x.get(..8).and_then(|b| b.try_into().ok()).map_or(0, u64::from_le_bytes);
    // Sin fecha, la entrada está vacía.
    let llena = |x: &[u8]| x.get(8..16).is_some_and(|b| b.iter().any(|&v| v != 0));
    let por_identidad = entradas
        .chunks_exact(LARGO)
        .find(|x| llena(x) && identidad != 0 && destino(x) == identidad);
    let elegida = por_identidad.or_else(|| {
        entradas
            .chunks_exact(LARGO)
            .nth(posicion?)
            .filter(|x| llena(x) && (identidad == 0 || destino(x) == 0))
    })?;
    Some(Medida {
        ambiente: i8::from_le_bytes([*elegida.get(16)?]),
        estado: *elegida.get(17)?,
        resistencia: u16::from_le_bytes([*elegida.get(18)?, *elegida.get(19)?]),
    })
}

fn calibrar(a: &Acceso, e: &Entorno, r: Registros, cerrado: bool, tabla: &Tabla, controles: &[Control]) -> Result<String, Fallo> {
    if cerrado {
        return Ok(String::from("chip cerrado: la calibración la pone el arranque de la máquina"));
    }
    if !e.maquina.hay_uefi() {
        return Ok(String::from("sin calibración: el servicio no entrega las variables de UEFI"));
    }
    // HP la guarda con su propio nombre; los demás, con el de Cirrus.
    let variables = [
        ("SmartAmpCalibrationData", GuidEfi::nuevo(0x5355_9579, 0x8753, 0x4f5c, [0x91, 0x30, 0xe8, 0x2a, 0xcf, 0xb8, 0xd8, 0x93])),
        ("CirrusSmartAmpCalibrationData", GuidEfi::nuevo(0x02f9_af02, 0x7734, 0x4233, [0xb4, 0x3d, 0x93, 0xfe, 0x5a, 0xa3, 0x5d, 0xb3])),
    ];
    let Some(datos) = variables.iter().find_map(|(nombre, guid)| e.maquina.variable(nombre, guid)) else {
        return Ok(String::from("sin calibración de fábrica en las variables de UEFI"));
    };
    let identidad = identidad_silicio(a, r).con("leer la identidad del silicio")?;
    // En SoundWire, el número único dice su posición.
    let posicion = a.soundwire().map(|s| usize::from(s.unico()));
    let Some(m) = elegir(&datos, identidad, posicion) else {
        return Ok(format!("la tabla de calibración no tiene a este amplificador ({:#x})", identidad));
    };
    let algoritmo = r.algoritmo_calibracion();
    let valores = [
        ("CAL_AMBIENT", i32::from(m.ambiente) as u32),
        ("CAL_R", u32::from(m.resistencia)),
        ("CAL_STATUS", u32::from(m.estado)),
        ("CAL_CHECKSUM", u32::from(m.resistencia) + 1),
    ];
    for (nombre, valor) in valores {
        let Some(registro) = tabla.control(&MEMORIAS, controles, algoritmo, nombre) else {
            return Ok(format!("sin calibración: el firmware no declara {}", nombre));
        };
        a.escribir(registro, valor).con(nombre)?;
    }
    Ok(format!("calibrado (resistencia {})", m.resistencia))
}
