//! Tarjetas SD, de SDSC a SDUC: identificación, cambio a 1,8 V, UHS-I, caché y
//! aviso de apagado. UHS-II no se negocia (la tarjeta trabaja como UHS-I) y una
//! SD Express se cede a PCIe si la ranura puede.

use alloc::boxed::Box;
use alloc::format;

use controlador::espera;
use controlador::{Causa, Fallo};

use crate::anfitrion::{Ancho, Anfitrion, Carga, Capacidades, Comando, Formato, Modo, Senal, uhs};
use crate::protocolo::{self as p, fallo, r1};
use crate::registros::{CCC_CONMUTAR, CCC_EXTENSION, Cid, CsdSd, EstadoSd, Scr};
use crate::tarjeta::{Extension, Familia, Tarjeta};

const OCR_S18: u32 = 1 << 24;
/// HO2T al pedir: se admiten tarjetas SDUC.
const OCR_2T: u32 = 1 << 27;
const OCR_XPC: u32 = 1 << 28;
/// HCS al pedir y CCS al contestar.
const OCR_CAPACIDAD: u32 = 1 << 30;
const OCR_LISTA: u32 = 1 << 31;

/// Frecuencias de CMD6 en el orden de sus funciones.
const RELOJ_UHS: [u32; 5] = [25_000_000, 50_000_000, 100_000_000, 208_000_000, 50_000_000];

/// CMD8. `Some` con la respuesta si la tarjeta es de la versión 2 o posterior.
pub fn condicion(a: &mut dyn Anfitrion, express: u32) -> Option<u32> {
    let r = p::orden(a, p::CONDICION, 0x1AA | express, Formato::R7).ok()?;
    (r[0] & 0xFF == 0xAA).then_some(r[0])
}

/// Un ACMD41 sin ventana: solo pregunta si hay una SD y qué voltajes admite.
pub fn sondear(a: &mut dyn Anfitrion) -> Option<u32> {
    let c = p::comando(p::ACMD_OCR, 0, Formato::R3);
    p::app(a, 0, &c, Carga::Nada).ok().map(|r| r[0])
}

/// El paso a señales de 1,8 V (CMD11), común a SD y SDIO. Con un fallo hay que
/// quitar la alimentación y empezar de nuevo sin pedirlo.
pub fn cambiar_a_180(a: &mut dyn Anfitrion) -> Result<(), Fallo> {
    p::orden_r1(a, p::VOLTAJE, 0).map_err(fallo)?;
    espera::pausa_ms(1);
    if a.ocupada() == Some(false) {
        return Err(Fallo::protocolo("CMD11: la tarjeta aceptó pero no bajó las líneas de datos"));
    }
    a.reloj(0)?;
    a.senal(Senal::V180)?;
    espera::pausa_ms(10);
    a.reloj(400_000)?;
    espera::pausa_ms(1);
    if a.ocupada() == Some(true) {
        return Err(Fallo::protocolo("CMD11: la tarjeta no soltó las líneas tras el cambio a 1,8 V"));
    }
    Ok(())
}

/// Lo que salió mal al identificar.
pub enum Problema {
    /// Quitar la alimentación y repetir sin pedir 1,8 V.
    SinCambioDeVoltaje(Fallo),
    Fallo(Fallo),
}

impl From<Fallo> for Problema {
    fn from(f: Fallo) -> Problema {
        Problema::Fallo(f)
    }
}

/// De la tarjeta en reposo, tras CMD8, a lista para leer. `v2` es lo que dijo
/// CMD8 y `cap` lo que se quiere intentar.
pub fn iniciar(a: &mut dyn Anfitrion, cap: &Capacidades, v2: bool, sin_180: bool) -> Result<Tarjeta, Problema> {
    let ventanas = sondear(a).ok_or_else(|| Fallo::protocolo("ACMD41 sin respuesta: no es una tarjeta SD"))?;
    let comunes = ventanas & cap.ocr & 0x00FF_8000;
    if comunes == 0 {
        return Err(Fallo::no_soportado(&format!("un voltaje común: la tarjeta pide {:#010x} y la ranura da {:#010x}", ventanas, cap.ocr)).into());
    }
    let pide_180 = !sin_180 && cap.uhs != 0 && cap.senal_180;
    let mut ocr = comunes;
    if v2 {
        ocr |= OCR_CAPACIDAD | OCR_2T;
    }
    if pide_180 {
        ocr |= OCR_S18;
    }
    if cap.corriente_180 > 150 {
        ocr |= OCR_XPC;
    }

    p::orden(a, p::IR_A_REPOSO, 0, Formato::Nada).map_err(fallo)?;
    espera::pausa_ms(1);
    if v2 {
        condicion(a, 0);
    }
    let mut respuesta = 0;
    let mut ultimo = None;
    let lista = espera::hasta(1_500_000, || {
        let c = p::comando(p::ACMD_OCR, ocr, Formato::R3);
        match p::app(a, 0, &c, Carga::Nada) {
            Ok(r) => {
                respuesta = r[0];
                respuesta & OCR_LISTA != 0
            }
            Err(e) => {
                ultimo = Some(e);
                false
            }
        }
    });
    if !lista {
        let detalle = ultimo.map(|e| e.texto).unwrap_or_else(|| format!("OCR {:#010x}", respuesta));
        return Err(Fallo::nuevo(Causa::PlazoVencido, format!("ACMD41: la tarjeta no salió de ocupada en 1,5 s ({})", detalle)).into());
    }

    let mut t = Tarjeta::nueva(Familia::Sd);
    t.por_sector = respuesta & OCR_CAPACIDAD != 0;
    if pide_180 && respuesta & OCR_S18 != 0 {
        if let Err(f) = cambiar_a_180(a) {
            return Err(Problema::SinCambioDeVoltaje(f));
        }
        t.senal = Senal::V180;
    }

    t.cid_crudo = p::orden(a, p::TODOS_CID, 0, Formato::R2).map_err(fallo)?;
    t.cid = Cid::sd(&t.cid_crudo);
    let r = p::orden(a, p::DIRECCION, 0, Formato::R6).map_err(fallo)?;
    t.rca = (r[0] >> 16) as u16;
    t.csd_crudo = p::orden(a, p::LEER_CSD, u32::from(t.rca) << 16, Formato::R2).map_err(fallo)?;
    let csd = CsdSd::de(&t.csd_crudo)
        .ok_or_else(|| Fallo::protocolo(format!("CSD de una estructura desconocida: {:08x?}", t.csd_crudo)))?;
    t.sectores = csd.sectores;
    t.sduc = csd.sduc && v2;
    t.borrado = csd.borrado.max(1);
    t.solo_lectura = csd.solo_lectura;
    p::orden_r1b(a, p::ELEGIR, u32::from(t.rca) << 16, 1000).map_err(fallo)?;
    t.reloj = a.reloj(25_000_000.min(cap.reloj_max))?;

    let estado = p::estado(a, t.rca).map_err(fallo)?;
    if estado & r1::BLOQUEADA != 0 {
        t.bloqueada = true;
        t.notas.push("la tarjeta tiene clave: no se puede leer ni escribir sin ella".into());
        return Ok(t);
    }

    let mut scr = [0u8; 8];
    let mut c = p::comando(p::ACMD_SCR, 0, Formato::R1);
    c.bloque = 8;
    c.bloques = 1;
    p::app(a, t.rca, &c, Carga::Leer(&mut scr)).map_err(fallo)?;
    let scr = Scr::de(&scr).ok_or_else(|| Fallo::protocolo(format!("SCR de una estructura desconocida: {:02x?}", scr)))?;
    t.scr = Some(scr);
    t.cmd23 = scr.ordenes & Scr::CMD23 != 0;

    let mut ssr = [0u8; 64];
    let mut c = p::comando(p::ACMD_SD_STATUS, 0, Formato::R1);
    c.bloque = 64;
    c.bloques = 1;
    match p::app(a, t.rca, &c, Carga::Leer(&mut ssr)) {
        Ok(_) => {
            let e = EstadoSd::de(&ssr);
            if e.au != 0 {
                t.borrado = e.au;
            }
            t.estado_sd = Some(e);
        }
        Err(e) => t.notas.push(format!("sin estado SD (ACMD13): {}", e.texto)),
    }

    // Funciones que ofrece CMD6 (clase 10, desde la 1.10).
    let mut soporte = [0u8; 64];
    let conmuta = scr.version >= 1 && csd.clases & CCC_CONMUTAR != 0;
    if conmuta && let Err(e) = conmutar(a, false, 0, 0xF, &mut soporte) {
        t.notas.push(format!("CMD6 no contestó, se queda a velocidad normal: {}", e.texto));
        soporte = [0; 64];
    }

    if t.senal == Senal::V180 && conmuta {
        elegir_uhs(a, cap, &mut t, &soporte)?;
    } else {
        if cap.cuatro && scr.anchos & (1 << 2) != 0 {
            ancho_de_datos(a, &mut t, Ancho::Cuatro)?;
        }
        if cap.alta && soporte[13] & 0x02 != 0 {
            let mut estado = [0u8; 64];
            conmutar(a, true, 0, 1, &mut estado).map_err(fallo)?;
            if estado[16] & 0xF == 1 {
                a.modo(Modo::SdAlta)?;
                t.modo = Modo::SdAlta;
                t.reloj = a.reloj(50_000_000.min(cap.reloj_max))?;
            } else {
                t.notas.push(format!("CMD6 no pasó a alta velocidad (función {})", estado[16] & 0xF));
            }
        }
    }

    if scr.ordenes & Scr::CMD48 != 0 && csd.clases & CCC_EXTENSION != 0 {
        leer_extensiones(a, &mut t);
    }
    Ok(t)
}

/// ACMD6.
fn ancho_de_datos(a: &mut dyn Anfitrion, t: &mut Tarjeta, ancho: Ancho) -> Result<(), Fallo> {
    let c = p::comando(p::CONMUTAR, if ancho == Ancho::Cuatro { 2 } else { 0 }, Formato::R1);
    let r = p::app(a, t.rca, &c, Carga::Nada).map_err(fallo)?;
    p::revisar_r1(6, r[0]).map_err(fallo)?;
    a.ancho(ancho)?;
    t.ancho = ancho;
    Ok(())
}

/// CMD6: `grupo` de 0 a 5 con el valor `funcion`; 0xF deja el grupo igual.
fn conmutar(
    a: &mut dyn Anfitrion,
    cambiar: bool,
    grupo: u32,
    funcion: u32,
    estado: &mut [u8; 64],
) -> Result<(), crate::anfitrion::ErrorBus> {
    let mut argumento = if cambiar { 1u32 << 31 } else { 0 } | 0x00FF_FFFF;
    argumento &= !(0xF << (grupo * 4));
    argumento |= (funcion & 0xF) << (grupo * 4);
    p::leer_bloque(a, p::CONMUTAR, argumento, estado).map(|_| ())
}

fn elegir_uhs(a: &mut dyn Anfitrion, cap: &Capacidades, t: &mut Tarjeta, soporte: &[u8; 64]) -> Result<(), Fallo> {
    ancho_de_datos(a, t, Ancho::Cuatro)?;
    let tarjeta = u32::from(soporte[13]);
    // Modo, y los que de la ranura lo permiten.
    let preferencia: [(u32, u32, Modo); 5] = [
        (uhs::SDR104, uhs::SDR104, Modo::Sdr104),
        (uhs::DDR50, uhs::DDR50, Modo::Ddr50),
        (uhs::SDR50, uhs::SDR104 | uhs::SDR50, Modo::Sdr50),
        (uhs::SDR25, uhs::SDR104 | uhs::SDR50 | uhs::SDR25, Modo::Sdr25),
        (uhs::SDR12, uhs::SDR104 | uhs::SDR50 | uhs::SDR25 | uhs::SDR12, Modo::Sdr12),
    ];
    let Some(&(bit, _, modo)) = preferencia.iter().find(|(bit, ranura, _)| tarjeta & bit != 0 && cap.uhs & ranura != 0) else {
        t.notas.push("la tarjeta pasó a 1,8 V pero no hay modo UHS común".into());
        return Ok(());
    };
    let funcion = bit.trailing_zeros();
    let mut estado = [0u8; 64];

    // Límite de corriente (grupo 4), solo tiene efecto de SDR50 en adelante.
    if matches!(modo, Modo::Sdr50 | Modo::Sdr104 | Modo::Ddr50) {
        let admite = u32::from(soporte[7]) | (u32::from(soporte[6]) << 8);
        let limite = [(800, 3u32), (600, 2), (400, 1)].iter().find(|(ma, v)| cap.corriente_180 >= *ma && admite & (1 << v) != 0);
        if let Some(&(_, valor)) = limite {
            conmutar(a, true, 3, valor, &mut estado).map_err(fallo)?;
            if u32::from(estado[15] >> 4) != valor {
                t.notas.push("la tarjeta no aceptó el límite de corriente pedido".into());
            }
        }
    }

    conmutar(a, true, 0, funcion, &mut estado).map_err(fallo)?;
    if u32::from(estado[16] & 0xF) != funcion {
        return Err(Fallo::protocolo(format!("CMD6 no pasó a {} (contestó la función {})", modo.nombre(), estado[16] & 0xF)));
    }
    a.modo(modo)?;
    t.modo = modo;
    let tope = RELOJ_UHS.get(funcion as usize).copied().unwrap_or(25_000_000);
    t.reloj = a.reloj(tope.min(cap.reloj_max))?;
    if matches!(modo, Modo::Sdr50 | Modo::Sdr104 | Modo::Ddr50) {
        if let Err(e) = a.afinar(p::AFINAR_SD, modo, Ancho::Cuatro) {
            // En DDR50 la afinación es opcional.
            if modo != Modo::Ddr50 {
                return Err(Fallo::protocolo(format!("afinación en {}: {}", modo.nombre(), e.texto)));
            }
            a.recuperar()?;
            t.notas.push(format!("sin afinación en DDR50: {}", e.texto));
        }
    }
    Ok(())
}

/// CMD48: un sector de registros de extensión. `largo` de 1 a 512.
fn leer_extension(a: &mut dyn Anfitrion, donde: Extension, desfase: u16, largo: u32, destino: &mut [u8; 512]) -> Result<(), crate::anfitrion::ErrorBus> {
    let argumento = (u32::from(donde.funcion) << 27)
        | (u32::from(donde.pagina) << 18)
        | ((u32::from(desfase) & 0x1FF) << 9)
        | (largo.clamp(1, 512) - 1);
    p::leer_bloque(a, p::EXTENSION_LEER, argumento, destino).map(|_| ())
}

/// CMD49: escribe un byte de un registro de extensión y espera a que la tarjeta
/// lo tome.
fn escribir_extension(a: &mut dyn Anfitrion, rca: u16, donde: Extension, desfase: u16, valor: u8) -> Result<(), Fallo> {
    let argumento = (u32::from(donde.funcion) << 27) | (u32::from(donde.pagina) << 18) | ((u32::from(desfase) & 0x1FF) << 9);
    let mut sector = Box::new([0u8; 512]);
    sector[0] = valor;
    let comando = Comando { indice: p::EXTENSION_ESCRIBIR, argumento, formato: Formato::R1, bloque: 512, bloques: 1, detener: false, plazo_ms: 1000 };
    let r = a.ejecutar(&comando, Carga::Escribir(&sector[..])).map_err(fallo)?;
    p::revisar_r1(p::EXTENSION_ESCRIBIR, r[0]).map_err(fallo)?;
    p::esperar_listo(a, rca, 1000).map_err(fallo)
}

fn leer_extensiones(a: &mut dyn Anfitrion, t: &mut Tarjeta) {
    let comun = Extension { funcion: 0, pagina: 0, desfase: 0 };
    let mut info = Box::new([0u8; 512]);
    if let Err(e) = leer_extension(a, comun, 0, 512, &mut info) {
        t.notas.push(format!("registros de extensión: {}", e.texto));
        return;
    }
    let palabra = |b: &[u8; 512], d: usize| u16::from_le_bytes([b.get(d).copied().unwrap_or(0), b.get(d + 1).copied().unwrap_or(0)]);
    let (revision, largo) = (palabra(&info, 0), palabra(&info, 2));
    if revision != 0 || largo > 512 {
        t.notas.push(format!("registros de extensión de una revisión desconocida ({}, {} bytes)", revision, largo));
        return;
    }
    let mut pos = 16usize;
    for _ in 0..info[4] {
        if pos + 48 > 512 {
            break;
        }
        let codigo = palabra(&info, pos);
        let siguiente = usize::from(palabra(&info, pos + 40));
        if info[pos + 42] == 1 {
            let direccion = u32::from_le_bytes([info[pos + 44], info[pos + 45], info[pos + 46], info[pos + 47]]);
            let donde = Extension {
                funcion: ((direccion >> 18) & 0xF) as u8,
                pagina: ((direccion >> 9) & 0xFF) as u8,
                desfase: (direccion & 0x1FF) as u16,
            };
            let mut registro = Box::new([0u8; 512]);
            if matches!(codigo, 1 | 2) {
                match leer_extension(a, donde, donde.desfase, 512, &mut registro) {
                    Ok(()) if codigo == 1 => {
                        // Aviso de apagado.
                        if registro[1] & (1 << 4) != 0 {
                            t.aviso_sd = Some(donde);
                        }
                    }
                    Ok(()) => {
                        if registro[4] & 1 != 0 {
                            activar_cache(a, t, donde);
                        }
                    }
                    Err(e) => t.notas.push(format!("registro de extensión {}: {}", codigo, e.texto)),
                }
            }
        }
        if siguiente <= pos {
            break;
        }
        pos = siguiente;
    }
}

fn activar_cache(a: &mut dyn Anfitrion, t: &mut Tarjeta, donde: Extension) {
    match escribir_extension(a, t.rca, donde, donde.desfase.saturating_add(260), 1) {
        Ok(()) => {
            t.cache_sd = Some(donde);
            t.cache = true;
        }
        Err(f) => t.notas.push(format!("no se pudo activar la caché de la tarjeta: {}", f.texto)),
    }
}

/// Vacía la caché de la tarjeta.
pub fn vaciar(a: &mut dyn Anfitrion, t: &Tarjeta) -> Result<(), Fallo> {
    let Some(donde) = t.cache_sd else {
        return Ok(());
    };
    let registro = donde.desfase.saturating_add(261);
    escribir_extension(a, t.rca, donde, registro, 1)?;
    let mut b = Box::new([0u8; 512]);
    let limpio = espera::hasta(1_000_000, || leer_extension(a, donde, registro, 1, &mut b).is_ok() && b[0] & 1 == 0);
    if !limpio {
        return Err(Fallo::plazo("la tarjeta no terminó de vaciar su caché en 1 s"));
    }
    Ok(())
}

/// Avisa que se va a cortar la alimentación y espera a que la tarjeta guarde.
pub fn avisar_apagado(a: &mut dyn Anfitrion, t: &Tarjeta) -> Result<(), Fallo> {
    let Some(donde) = t.aviso_sd else {
        return Ok(());
    };
    escribir_extension(a, t.rca, donde, donde.desfase.saturating_add(2), 1)?;
    let mut b = Box::new([0u8; 512]);
    let estado = donde.desfase.saturating_add(1);
    if !espera::hasta(1_000_000, || leer_extension(a, donde, estado, 1, &mut b).is_ok() && b[0] & 1 != 0) {
        return Err(Fallo::plazo("la tarjeta no confirmó el aviso de apagado en 1 s"));
    }
    Ok(())
}

/// CMD38: la tarjeta descarta en vez de borrar (desde la 5.1).
pub fn descarta(t: &Tarjeta) -> bool {
    t.scr.is_some_and(|s| s.specx != 0) && t.estado_sd.is_some_and(|e| e.descarta)
}

/// Sectores que se borraron quedan en cero.
pub fn borra_en_ceros(t: &Tarjeta) -> bool {
    t.por_sector && t.scr.is_some_and(|s| !s.borrado_en_unos)
}
