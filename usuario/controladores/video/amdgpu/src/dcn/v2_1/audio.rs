//! El audio de HDMI y DisplayPort por el lado de la gráfica (DCN 2.1). El
//! códec HDMI de la gráfica (el que maneja el servicio `sonido`) no suena ni
//! anuncia monitor hasta que aquí se hace, para la salida que ya tiene su modo
//! puesto:
//!
//! 1. el reloj de muestras, sacado del reloj de píxel (HDMI) o del de
//!    referencia de DisplayPort;
//! 2. el formateador de audio del codificador, con N y CTS (HDMI) y el
//!    infoframe de audio, o los paquetes secundarios (DisplayPort);
//! 3. el extremo de audio que ve el códec: altavoces, descriptores,
//!    identificación del monitor y retraso, y al final su presencia.
//!
//! Las muestras van silenciadas desde el primer paso hasta el último. No se
//! guarda nada entre llamadas: qué extremo usa cada codificador se lee de la
//! gráfica.

use alloc::format;
use alloc::vec::Vec;

use crate::interfaz::{AudioMonitor, Bloque, Falla, R, Registros};
use crate::dcn::v2_1::SalidaActiva;
use crate::dcn::v2_1::registros::{Puerto, inst};
use crate::dcn::v2_1::{frl, hpo};

/// Segmento de los registros de reloj y el del resto.
const SEG_RELOJ: usize = 1;
const SEG: usize = 2;

/// Extremos de audio (cada uno es un pin del códec).
const EXTREMOS: usize = 4;

/// Reloj de muestras (DCCG).
const RELOJ_ORIGEN: u32 = 0xab;
const RELOJ0_FASE: u32 = 0xac;
const RELOJ0_MODULO: u32 = 0xad;
const RELOJ1_FASE: u32 = 0xae;
const RELOJ1_MODULO: u32 = 0xaf;
const RELOJ0_SINCRONIZADOR: u32 = 0x7;
/// 0: el divisor 0 (HDMI); 1: el divisor 1 (DisplayPort).
const RELOJ_ELEGIDO: u32 = 0x30;
/// Desde la 3.1.2 es un bit más ancho, y 4 es el de alta velocidad.
const RELOJ_ELEGIDO_ANCHO: u32 = 0x70;
const RELOJ_DP_DE_512: u32 = 0x0010_0000;
/// 24 MHz en unidades de 100 Hz: la fase de los dos divisores.
const FASE_24_MHZ: u32 = 240_000;

/// Sincronizador de salida: cada uno a `PASO_SINC` del anterior.
const PASO_SINC: u32 = 0x80;
const H_TOTAL: u32 = 0x1b2a;
const H_BORRADO: u32 = 0x1b2b;

/// Codificador (DIG y DP): cada uno a `PASO_COD` del anterior.
const PASO_COD: u32 = 0x100;
const HDMI_PAQUETE_AUDIO: u32 = 0x2073;
const RETRASO_AUDIO: u32 = 0x30;
const HDMI_ACR: u32 = 0x2074;
const ACR_ORIGEN_PROGRAMA: u32 = 0x100;
const ACR_AUTOMATICO: u32 = 0x1000;
const ACR_PRIORIDAD: u32 = 1 << 31;
const HDMI_INFOFRAME0: u32 = 0x2076;
const INFOFRAME_AUDIO_ENVIAR: u32 = 0x10;
const INFOFRAME_AUDIO_CADA_CUADRO: u32 = 0x20;
const HDMI_INFOFRAME1: u32 = 0x2077;
const INFOFRAME_AUDIO_LINEA: u32 = 0x3f00;
const FORMATO_CONTROL2: u32 = 0x207c;
const DISPOSICION_FORZADA: u32 = 0x1;
const CANALES_ACTIVOS: u32 = 0xff00;
const MUESTREO_FORZADO: u32 = 1 << 28;
/// CTS y N de las familias de 32, 44,1 y 48 kHz (dos registros cada una).
const ACR_32_CTS: u32 = 0x2096;
const ACR_CTS: u32 = 0xffff_f000;
const ACR_N: u32 = 0x000f_ffff;
/// Estado de canal IEC 60958: número de canal de cada muestra.
const ESTADO_CANAL0: u32 = 0x20a0;
const ESTADO_CANAL1: u32 = 0x20a1;
const ESTADO_CANAL2: u32 = 0x20a7;
const NUMERO_CANAL: u32 = 0x00f0_0000;
const EXACTITUD_RELOJ: u32 = 0x3000_0000;
const FORMATO_CONTROL: u32 = 0x20aa;
const ENVIAR_MUESTRAS: u32 = 0x1;
const ESTADO_CANAL_NUEVO: u32 = 0x0400_0000;
const FORMATO_INFOFRAME: u32 = 0x20ac;
/// 0: el infoframe de audio sale de lo que se le fija al códec.
const INFOFRAME_DEL_PROGRAMA: u32 = 0x40;
const INFOFRAME_ACTUALIZAR: u32 = 0x80;
const FORMATO_ORIGEN: u32 = 0x20ad;
const ORIGEN_EXTREMO: u32 = 0x7;
const FORMATO_RELOJ: u32 = 0x20e6;
const RELOJ_PEDIDO: u32 = 0x1;
const RELOJ_EN_MARCHA: u32 = 0x100;

/// DisplayPort.
const DP_VIDEO: u32 = 0x210c;
const DP_VIDEO_ENCENDIDO: u32 = 0x1;
const DP_SEC: u32 = 0x212b;
const DP_SEC_FLUJO: u32 = 0x1;
/// Muestras, marcas de tiempo, información y gestión de audio.
const DP_SEC_AUDIO: u32 = 0x10 | 0x100 | 0x1000 | 0x10000;
const DP_SEC_N: u32 = 0x2131;
const DP_N_AUTOMATICO: u32 = 0x8000;
const DP_SEC_MARCA: u32 = 0x2135;
const DP_MARCA_AUTOMATICA: u32 = 0x1;

/// Extremos de audio: índice y dato, cada extremo a 6 del anterior.
const EXTREMO_INDICE: u32 = 0x386;
const PASO_EXTREMO: u32 = 6;
/// Tamaños y frecuencias que anuncia la función del códec.
const CODEC_FRECUENCIAS: u32 = 0x40b;
const FRECUENCIAS_ANUNCIADAS: u32 = 0xfff;
const FRECUENCIAS_BASICAS: u32 = 0x70;

/// Registros indirectos de un extremo.
const AZ_ALTAVOCES: u32 = 0x25;
const ALTAVOCES: u32 = 0x7f;
const CONEXION_HDMI: u32 = 0x1_0000;
const CONEXION_DP: u32 = 0x2_0000;
const EXTRA_Y_GRAVES: u32 = 0x03fc_0000;
/// El del formato `n` de CEA-861 está en `AZ_DESCRIPTOR + n - 1`.
const AZ_DESCRIPTOR: u32 = 0x28;
const DESCRIPTORES: u8 = 14;
const AZ_RETRASO: u32 = 0x37;
const AZ_HBR: u32 = 0x38;
const HBR_CAPAZ: u32 = 0x1;
const AZ_FABRICANTE_PRODUCTO: u32 = 0x3a;
const AZ_LARGO_NOMBRE: u32 = 0x3b;
const AZ_PUERTO0: u32 = 0x3c;
const AZ_PUERTO1: u32 = 0x3d;
/// Cuatro letras por registro.
const AZ_NOMBRE: u32 = 0x3e;
const LARGO_NOMBRE: usize = 18;
const AZ_PRESENCIA: u32 = 0x54;
const SIN_CORTE_DE_RELOJ: u32 = 0x1;
const AUDIO_PRESENTE: u32 = 1 << 31;
const AZ_CONFIGURACION: u32 = 0x56;
const CONECTIVIDAD: u32 = 0xc000_0000;
const CONECTIVIDAD_NINGUNA: u32 = 1 << 30;

/// Lo que dura apagada la presencia antes de volver a ponerla, para que el
/// códec avise del cambio.
const PAUSA_PRESENCIA_US: u64 = 1_000;
const PLAZO_RELOJ_US: u64 = 1_000;

fn en_codificador(regs: &dyn Registros, dig: usize, registro: u32) -> u32 {
    regs.leer(Bloque::Dmu, SEG, inst(registro, PASO_COD, dig))
}

fn cambiar_codificador(regs: &dyn Registros, dig: usize, registro: u32, mascara: u32, valor: u32) {
    regs.cambiar(Bloque::Dmu, SEG, inst(registro, PASO_COD, dig), mascara, valor);
}

fn az_leer(regs: &dyn Registros, extremo: usize, indice: u32) -> u32 {
    let puerta = EXTREMO_INDICE + extremo as u32 * PASO_EXTREMO;
    regs.escribir(Bloque::Dmu, SEG, puerta, indice);
    regs.leer(Bloque::Dmu, SEG, puerta + 1)
}

fn az_escribir(regs: &dyn Registros, extremo: usize, indice: u32, valor: u32) {
    let puerta = EXTREMO_INDICE + extremo as u32 * PASO_EXTREMO;
    regs.escribir(Bloque::Dmu, SEG, puerta, indice);
    regs.escribir(Bloque::Dmu, SEG, puerta + 1, valor);
}

/// El extremo del que el codificador `dig` toma hoy el audio, si tiene reloj.
fn origen_de(regs: &dyn Registros, dig: usize) -> Option<usize> {
    if en_codificador(regs, dig, FORMATO_RELOJ) & RELOJ_PEDIDO == 0 {
        return None;
    }
    let extremo = (en_codificador(regs, dig, FORMATO_ORIGEN) & ORIGEN_EXTREMO) as usize;
    (extremo < EXTREMOS).then_some(extremo)
}

fn presente(regs: &dyn Registros, extremo: usize) -> bool {
    az_leer(regs, extremo, AZ_PRESENCIA) & AUDIO_PRESENTE != 0
}

/// Lo mismo para una salida, vaya por donde vaya.
fn origen_de_salida(regs: &dyn Registros, salida: &SalidaActiva) -> Option<usize> {
    let p = Puerto::nuevo(regs);
    match (salida.alto, salida.hdmi) {
        (false, _) => origen_de(regs, salida.dig),
        (true, true) => frl::extremo(p),
        (true, false) => hpo::extremo(p, salida.otg),
    }
    .filter(|&e| e < EXTREMOS)
}

/// El extremo para una salida: el que ya tiene, o uno que no use otra,
/// prefiriendo los que el códec muestra como conectables.
fn elegir_extremo(regs: &dyn Registros, salida: &SalidaActiva, suenan: &[SalidaActiva]) -> R<usize> {
    if let Some(e) = origen_de_salida(regs, salida)
        && presente(regs, e)
    {
        return Ok(e);
    }
    let altas = suenan.iter().filter(|s| s.alto && s.otg != salida.otg).filter_map(|s| origen_de_salida(regs, s));
    let ocupados: Vec<usize> = (0..regs.generacion().codificadores)
        .filter(|&d| d != salida.dig)
        .filter_map(|d| origen_de(regs, d))
        .chain(altas)
        .filter(|&e| presente(regs, e))
        .collect();
    let libre = |e: &usize| !ocupados.contains(e);
    let conectable = |e: &usize| az_leer(regs, *e, AZ_CONFIGURACION) & CONECTIVIDAD != CONECTIVIDAD_NINGUNA;
    let extremo = (0..EXTREMOS)
        .filter(libre)
        .find(conectable)
        .or_else(|| (0..EXTREMOS).find(libre))
        .ok_or_else(|| Falla::nueva(format!("audio: los {} extremos de audio de la gráfica están en uso por otros codificadores", EXTREMOS)))?;
    // Un extremo «sin conexión» no aparece como salida: se marca como jack.
    let configuracion = az_leer(regs, extremo, AZ_CONFIGURACION);
    if configuracion & CONECTIVIDAD == CONECTIVIDAD_NINGUNA {
        az_escribir(regs, extremo, AZ_CONFIGURACION, configuracion & !CONECTIVIDAD);
    }
    Ok(extremo)
}

/// N y CTS de las familias de 32, 44,1 y 48 kHz para un reloj de cable (tabla
/// de la especificación HDMI; los relojes fuera de ella usan el N normal).
fn n_y_cts(reloj_khz: u32) -> [(u32, u32); 3] {
    match reloj_khz {
        25_174..=25_176 => [(4576, 28125), (7007, 31250), (6864, 28125)],
        74_175 | 74_176 => [(11648, 210_937), (17836, 234_375), (11648, 140_625)],
        148_351 | 148_352 => [(11648, 421_875), (8918, 234_375), (5824, 140_625)],
        296_703 | 296_704 => [(5824, 421_875), (4459, 234_375), (5824, 281_250)],
        297_000 => [(3072, 222_750), (4704, 247_500), (5120, 247_500)],
        593_406 | 593_407 => [(5824, 843_750), (8918, 937_500), (5824, 562_500)],
        594_000 => [(3072, 445_500), (9408, 990_000), (6144, 594_000)],
        _ => [(4096u32, 32_000u32), (6272, 44_100), (6144, 48_000)].map(|(n, hz)| {
            let cts = (u64::from(reloj_khz) * 1000 * u64::from(n) + 64 * u64::from(hz)) / (128 * u64::from(hz));
            (n, cts as u32)
        }),
    }
}

/// Canales de salida activos según los altavoces del monitor: bit 0 y 1 los
/// frontales, 2 el grave, 3 el centro, 4 y 5 los traseros, 6 y 7 los demás.
fn mascara_de_canales(altavoces: u8) -> u32 {
    let tiene = |bit: u8| altavoces & (1 << bit) != 0;
    let mut m = 0x03;
    if tiene(1) {
        m |= 0x04;
    }
    if tiene(2) {
        m |= 0x08;
    }
    if tiene(3) {
        m |= 0x30;
        if tiene(4) {
            m |= 0x40;
        }
    } else if tiene(4) {
        m |= 0x10;
    }
    if tiene(5) || tiene(6) {
        m |= 0xc0;
    }
    m
}

/// Paquetes de audio que caben en el borrado horizontal de una línea, y las
/// líneas por segundo. `None` si el sincronizador no dice su línea.
fn capacidad_de_linea(regs: &dyn Registros, salida: &SalidaActiva) -> Option<(u32, u32)> {
    let total = (regs.leer(Bloque::Dmu, SEG, inst(H_TOTAL, PASO_SINC, salida.otg)) & 0x7fff) + 1;
    let borrado = regs.leer(Bloque::Dmu, SEG, inst(H_BORRADO, PASO_SINC, salida.otg));
    let activos = (borrado & 0x7fff).checked_sub((borrado >> 16) & 0x7fff)?;
    // En 4:2:0 el borrado del cable tiene la mitad de relojes.
    let borrado_cable = total.checked_sub(activos)? / if salida.medio_reloj { 2 } else { 1 };
    let libres = borrado_cable.checked_sub(74)?;
    Some((libres / 32, salida.reloj_khz * 1000 / total))
}

/// Las frecuencias de un descriptor multicanal que de verdad caben en la línea
/// (con más de dos canales va un paquete por muestra).
fn frecuencias_que_caben(frecuencias: u8, linea: Option<(u32, u32)>) -> u8 {
    const HZ: [u32; 7] = [32_000, 44_100, 48_000, 88_200, 96_000, 176_400, 192_000];
    let Some((paquetes, lineas)) = linea else { return frecuencias };
    let mut caben = 0;
    for (bit, hz) in HZ.iter().enumerate() {
        if lineas > 0 && hz.div_ceil(lineas) <= paquetes {
            caben |= 1 << bit;
        }
    }
    frecuencias & caben
}

/// El registro del descriptor de formato `formato` (0 si el monitor no lo da).
fn descriptor(monitor: &AudioMonitor, formato: u8, linea: Option<(u32, u32)>) -> u32 {
    let de_este = || monitor.descriptores.iter().filter(move |d| (d[0] >> 3) & 0xf == formato);
    // El de más canales; en PCM se suman aparte las frecuencias en estéreo.
    let Some(mayor) = de_este().max_by_key(|d| d[0] & 7) else { return 0 };
    let canales = mayor[0] & 7;
    let frecuencias = if canales > 1 { frecuencias_que_caben(mayor[1], linea) } else { mayor[1] };
    let estereo = if formato == 1 { de_este().fold(0, |m, d| m | d[1]) } else { 0 };
    u32::from(canales) | (u32::from(frecuencias) << 8) | (u32::from(mayor[2]) << 16) | (u32::from(estereo) << 24)
}

/// Programa lo que el códec verá del monitor y enciende su presencia.
fn configurar_extremo(regs: &dyn Registros, extremo: usize, salida: &SalidaActiva, dp: bool, monitor: &AudioMonitor) -> R<()> {
    // Presencia apagada mientras se escribe: al volver, el códec avisa.
    let presencia = az_leer(regs, extremo, AZ_PRESENCIA) & !AUDIO_PRESENTE;
    az_escribir(regs, extremo, AZ_PRESENCIA, presencia | SIN_CORTE_DE_RELOJ);
    regs.pausa_us(PAUSA_PRESENCIA_US);

    let altavoces = if monitor.altavoces & 0x7f == 0 { 0x01 } else { u32::from(monitor.altavoces) & ALTAVOCES };
    let conexion = if dp { CONEXION_DP } else { CONEXION_HDMI };
    let previo = az_leer(regs, extremo, AZ_ALTAVOCES) & !(ALTAVOCES | CONEXION_HDMI | CONEXION_DP | EXTRA_Y_GRAVES);
    az_escribir(regs, extremo, AZ_ALTAVOCES, previo | altavoces | conexion);

    let linea = if dp { None } else { capacidad_de_linea(regs, salida) };
    for formato in 1..=DESCRIPTORES {
        az_escribir(regs, extremo, AZ_DESCRIPTOR + u32::from(formato) - 1, descriptor(monitor, formato, linea));
    }
    let hbr = az_leer(regs, extremo, AZ_HBR) & !HBR_CAPAZ;
    az_escribir(regs, extremo, AZ_HBR, hbr);
    let retraso = monitor.retraso.map_or(0, |(video, audio)| u32::from(video) | (u32::from(audio) << 8));
    az_escribir(regs, extremo, AZ_RETRASO, retraso);

    az_escribir(regs, extremo, AZ_FABRICANTE_PRODUCTO, u32::from(monitor.fabricante) | (u32::from(monitor.producto) << 16));
    let nombre = &monitor.nombre.as_bytes()[..monitor.nombre.len().min(LARGO_NOMBRE)];
    az_escribir(regs, extremo, AZ_LARGO_NOMBRE, nombre.len() as u32);
    // El puerto se identifica con el codificador.
    az_escribir(regs, extremo, AZ_PUERTO0, salida.dig as u32);
    az_escribir(regs, extremo, AZ_PUERTO1, 0);
    for i in 0..LARGO_NOMBRE.div_ceil(4) {
        let mut letras = [0u8; 4];
        for (j, l) in letras.iter_mut().enumerate() {
            *l = nombre.get(i * 4 + j).copied().unwrap_or(0);
        }
        az_escribir(regs, extremo, AZ_NOMBRE + i as u32, u32::from_le_bytes(letras));
    }

    let leido = az_leer(regs, extremo, AZ_ALTAVOCES);
    if leido & (ALTAVOCES | CONEXION_HDMI | CONEXION_DP) != altavoces | conexion {
        return Err(Falla::nueva(format!(
            "audio: el extremo {} no guardó los altavoces: se escribió {:#x} y quedó {:#x}",
            extremo,
            previo | altavoces | conexion,
            leido
        )));
    }

    az_escribir(regs, extremo, AZ_PRESENCIA, presencia | SIN_CORTE_DE_RELOJ | AUDIO_PRESENTE);
    az_escribir(regs, extremo, AZ_PRESENCIA, (presencia & !SIN_CORTE_DE_RELOJ) | AUDIO_PRESENTE);
    let leido = az_leer(regs, extremo, AZ_PRESENCIA);
    if leido & AUDIO_PRESENTE == 0 {
        return Err(Falla::nueva(format!("audio: el extremo {} no encendió la presencia: su registro quedó en {:#x}", extremo, leido)));
    }
    Ok(())
}

fn apagar_extremo(regs: &dyn Registros, extremo: usize) {
    let presencia = az_leer(regs, extremo, AZ_PRESENCIA) & !(AUDIO_PRESENTE | SIN_CORTE_DE_RELOJ);
    az_escribir(regs, extremo, AZ_PRESENCIA, presencia | SIN_CORTE_DE_RELOJ);
    az_escribir(regs, extremo, AZ_PRESENCIA, presencia);
}

/// El divisor que da el reloj de muestras. Es uno para todas las salidas: si
/// otra ya suena por HDMI se queda el suyo, que vale igual.
fn reloj_de_muestras(regs: &dyn Registros, salida: &SalidaActiva, dp: bool, suenan: &[SalidaActiva]) -> R<()> {
    let elegido = if regs.generacion().desde((3, 1, 2)) && regs.generacion().version.0 == 3 { RELOJ_ELEGIDO_ANCHO } else { RELOJ_ELEGIDO };
    let otro_hdmi = suenan.iter().any(|s| s.hdmi && s.dig != salida.dig);
    if !dp {
        if otro_hdmi {
            return Ok(());
        }
        if salida.alto && frl::reloj_de_muestras(Puerto::nuevo(regs))? {
            regs.cambiar(Bloque::Dmu, SEG_RELOJ, RELOJ_ORIGEN, elegido, 4 << 4);
            return Ok(());
        }
        regs.cambiar(Bloque::Dmu, SEG_RELOJ, RELOJ_ORIGEN, RELOJ0_SINCRONIZADOR | elegido, salida.otg as u32);
        // Del reloj de píxel salen 24 MHz: fase sobre módulo.
        let pixel_khz = if salida.medio_reloj { salida.reloj_khz / 2 } else { salida.reloj_khz };
        regs.escribir(Bloque::Dmu, SEG_RELOJ, RELOJ0_MODULO, pixel_khz * 10);
        regs.escribir(Bloque::Dmu, SEG_RELOJ, RELOJ0_FASE, FASE_24_MHZ);
        return Ok(());
    }
    regs.escribir(Bloque::Dmu, SEG_RELOJ, RELOJ1_MODULO, regs.generacion().ref_dp_khz * 10);
    regs.escribir(Bloque::Dmu, SEG_RELOJ, RELOJ1_FASE, FASE_24_MHZ);
    regs.cambiar(Bloque::Dmu, SEG_RELOJ, RELOJ_ORIGEN, RELOJ_DP_DE_512, RELOJ_DP_DE_512);
    // La elección es una para todos: si otro codificador ya suena por HDMI,
    // se le deja la suya.
    let otro_suena = (0..regs.generacion().codificadores).any(|d| d != salida.dig && origen_de(regs, d).is_some_and(|e| presente(regs, e)) && en_codificador(regs, d, DP_VIDEO) & DP_VIDEO_ENCENDIDO == 0);
    // Un HDMI 2.1 no se ve en los codificadores normales.
    if !otro_suena && !suenan.iter().any(|s| s.alto && s.hdmi && s.otg != salida.otg) {
        regs.cambiar(Bloque::Dmu, SEG_RELOJ, RELOJ_ORIGEN, elegido, 1 << 4);
    }
    Ok(())
}

/// Tras apagar una: si era la que daba el reloj a las que siguen sonando, lo
/// da otra.
pub fn repartir_reloj(regs: &dyn Registros, suenan: &[SalidaActiva]) {
    if let Some(s) = suenan.iter().find(|s| s.hdmi).or_else(|| suenan.first()) {
        // Ya sonaba: si algo no contesta sigue con el reloj que tenía.
        let _ = reloj_de_muestras(regs, s, !s.hdmi, &[]);
    }
}

/// `true` si la salida es DisplayPort; falla si no lleva audio (DVI).
fn es_displayport(regs: &dyn Registros, salida: &SalidaActiva) -> R<bool> {
    if salida.hdmi || salida.alto {
        return Ok(!salida.hdmi);
    }
    let video = en_codificador(regs, salida.dig, DP_VIDEO);
    if video & DP_VIDEO_ENCENDIDO != 0 {
        return Ok(true);
    }
    Err(Falla::nueva(format!(
        "audio: la salida del codificador {} no es HDMI y no tiene flujo de video DisplayPort (DP_VID_STREAM_CNTL = {:#x}): una salida DVI no lleva audio",
        salida.dig, video
    )))
}

/// Enciende el audio de una salida que ya muestra su modo. `monitor`: lo que
/// el EDID dice de su audio; `suenan`: las demás salidas que ya llevan sonido.
pub fn encender(regs: &dyn Registros, salida: &SalidaActiva, monitor: &AudioMonitor, suenan: &[SalidaActiva]) -> R<()> {
    let dig = salida.dig;
    if dig >= regs.generacion().codificadores || salida.otg >= regs.generacion().tuberias || salida.reloj_khz == 0 {
        return Err(Falla::nueva(format!(
            "audio: salida imposible: codificador {}, sincronizador {}, reloj de píxel {} kHz",
            dig, salida.otg, salida.reloj_khz
        )));
    }
    let dp = es_displayport(regs, salida)?;
    let extremo = elegir_extremo(regs, salida, suenan)?;

    let anunciadas = regs.leer(Bloque::Dmu, SEG, CODEC_FRECUENCIAS);
    if anunciadas & FRECUENCIAS_ANUNCIADAS == 0 {
        regs.escribir(Bloque::Dmu, SEG, CODEC_FRECUENCIAS, anunciadas | FRECUENCIAS_BASICAS);
    }

    reloj_de_muestras(regs, salida, dp, suenan)?;
    if salida.alto {
        return encender_alto(regs, salida, extremo, monitor);
    }
    cambiar_codificador(regs, dig, FORMATO_RELOJ, RELOJ_PEDIDO, RELOJ_PEDIDO);
    // En esta gráfica el bit de «en marcha» no siempre aparece aunque el reloj
    // ande: se le da tiempo y se sigue.
    let _ = regs.esperar("reloj del formateador de audio", Bloque::Dmu, SEG, inst(FORMATO_RELOJ, PASO_COD, dig), RELOJ_EN_MARCHA, RELOJ_EN_MARCHA, PLAZO_RELOJ_US);
    cambiar_codificador(regs, dig, FORMATO_CONTROL, ENVIAR_MUESTRAS, 0);

    cambiar_codificador(regs, dig, FORMATO_CONTROL, ESTADO_CANAL_NUEVO, ESTADO_CANAL_NUEVO);
    cambiar_codificador(regs, dig, FORMATO_CONTROL2, DISPOSICION_FORZADA | MUESTREO_FORZADO, 0);
    if dp {
        cambiar_codificador(regs, dig, DP_SEC_N, u32::MAX, DP_N_AUTOMATICO);
        cambiar_codificador(regs, dig, DP_SEC_MARCA, DP_MARCA_AUTOMATICA, DP_MARCA_AUTOMATICA);
    } else {
        cambiar_codificador(regs, dig, HDMI_PAQUETE_AUDIO, RETRASO_AUDIO, 1 << 4);
        cambiar_codificador(regs, dig, HDMI_ACR, ACR_ORIGEN_PROGRAMA | ACR_AUTOMATICO | ACR_PRIORIDAD, ACR_AUTOMATICO);
        for (i, (n, cts)) in n_y_cts(salida.tmds_khz).into_iter().enumerate() {
            let registro = ACR_32_CTS + i as u32 * 2;
            cambiar_codificador(regs, dig, registro, ACR_CTS, cts << 12);
            cambiar_codificador(regs, dig, registro + 1, ACR_N, n);
        }
    }
    // Número de canal en el estado de canal: 1 y 2, y del 3 al 8.
    cambiar_codificador(regs, dig, ESTADO_CANAL0, NUMERO_CANAL | EXACTITUD_RELOJ, 1 << 20);
    cambiar_codificador(regs, dig, ESTADO_CANAL1, NUMERO_CANAL, 2 << 20);
    cambiar_codificador(regs, dig, ESTADO_CANAL2, 0x00ff_ffff, 0x0087_6543);
    cambiar_codificador(regs, dig, FORMATO_ORIGEN, ORIGEN_EXTREMO, extremo as u32);
    cambiar_codificador(regs, dig, FORMATO_CONTROL2, CANALES_ACTIVOS, mascara_de_canales(monitor.altavoces) << 8);

    cambiar_codificador(regs, dig, FORMATO_INFOFRAME, INFOFRAME_DEL_PROGRAMA, 0);
    cambiar_codificador(regs, dig, FORMATO_INFOFRAME, INFOFRAME_ACTUALIZAR, INFOFRAME_ACTUALIZAR);
    if !dp {
        let enviar = INFOFRAME_AUDIO_ENVIAR | INFOFRAME_AUDIO_CADA_CUADRO;
        cambiar_codificador(regs, dig, HDMI_INFOFRAME0, enviar, enviar);
        cambiar_codificador(regs, dig, HDMI_INFOFRAME1, INFOFRAME_AUDIO_LINEA, 2 << 8);
    }

    if let Err(f) = configurar_extremo(regs, extremo, salida, dp, monitor) {
        apagar(regs, salida);
        return Err(f);
    }

    if dp {
        cambiar_codificador(regs, dig, DP_SEC, DP_SEC_FLUJO, DP_SEC_FLUJO);
        cambiar_codificador(regs, dig, DP_SEC, DP_SEC_AUDIO, DP_SEC_AUDIO);
    }
    cambiar_codificador(regs, dig, FORMATO_CONTROL, ENVIAR_MUESTRAS, ENVIAR_MUESTRAS);
    Ok(())
}

/// Lo mismo por el camino de alta velocidad, que tiene su propio formateador.
fn encender_alto(regs: &dyn Registros, salida: &SalidaActiva, extremo: usize, monitor: &AudioMonitor) -> R<()> {
    let p = Puerto::nuevo(regs);
    if salida.hdmi {
        frl::preparar_sonido(p, salida.tmds_khz, extremo, mascara_de_canales(monitor.altavoces));
    } else {
        hpo::preparar_sonido(p, salida.otg, extremo);
    }
    if let Err(f) = configurar_extremo(regs, extremo, salida, !salida.hdmi, monitor) {
        callar_alto(p, salida);
        apagar_extremo(regs, extremo);
        return Err(f);
    }
    if salida.hdmi {
        frl::sonar(p, true);
    } else {
        hpo::sonar(p, salida.otg);
    }
    Ok(())
}

fn callar_alto(p: Puerto, salida: &SalidaActiva) {
    if salida.hdmi {
        frl::sonar(p, false);
    } else {
        hpo::callar_sonido(p, salida.otg);
    }
}

/// Apaga el audio de una salida: silencia, quita la presencia del extremo (el
/// códec avisa) y para el reloj del formateador.
pub fn apagar(regs: &dyn Registros, salida: &SalidaActiva) {
    let dig = salida.dig;
    if dig >= regs.generacion().codificadores {
        return;
    }
    if salida.alto {
        let extremo = origen_de_salida(regs, salida);
        callar_alto(Puerto::nuevo(regs), salida);
        return extremo.into_iter().for_each(|e| apagar_extremo(regs, e));
    }
    let extremo = origen_de(regs, dig);
    cambiar_codificador(regs, dig, FORMATO_CONTROL, ENVIAR_MUESTRAS, 0);
    if salida.hdmi {
        cambiar_codificador(regs, dig, HDMI_INFOFRAME0, INFOFRAME_AUDIO_ENVIAR | INFOFRAME_AUDIO_CADA_CUADRO, 0);
    } else if en_codificador(regs, dig, DP_SEC) & DP_SEC_AUDIO != 0 {
        // Se apaga también el envío de paquetes secundarios y, si queda otro
        // además del audio, se vuelve a encender.
        cambiar_codificador(regs, dig, DP_SEC, DP_SEC_AUDIO | DP_SEC_FLUJO, 0);
        if en_codificador(regs, dig, DP_SEC) != 0 {
            cambiar_codificador(regs, dig, DP_SEC, DP_SEC_FLUJO, DP_SEC_FLUJO);
        }
    }
    if let Some(e) = extremo {
        apagar_extremo(regs, e);
        cambiar_codificador(regs, dig, FORMATO_RELOJ, RELOJ_PEDIDO, 0);
    }
}
