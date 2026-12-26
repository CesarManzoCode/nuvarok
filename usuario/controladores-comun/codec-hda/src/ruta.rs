//! Rutas de audio dentro de un códec: de un pin de salida hasta un conversor
//! de salida (y de un conversor de entrada hasta un pin de entrada), la
//! configuración de sus nodos y sus amplificadores, y la detección de
//! conexión de cada pin.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca::tiempo::Duracion;
use controlador::fallo::Fallo;
use controlador::familias::sonido::{Presencia, TipoPunto};

use crate::bus::{Bus, hardware};
use crate::codec::{Amp, Codec, InfoPin, Widget};
use crate::verbos::*;

/// Profundidad máxima de una ruta (pin, mezcladores y selectores, conversor).
const PROFUNDIDAD_MAXIMA: usize = 8;

/// Una ruta: nodos de punta a punta con el índice de conexión que se toma en cada uno.
#[derive(Clone, Debug)]
pub struct Ruta {
    /// De salida: del pin al conversor; de entrada: del conversor al pin.
    /// Cada nodo lleva el índice de su lista de conexiones que sigue la ruta.
    pub nodos: Vec<(u16, u8)>,
    pub pin: u16,
    pub conversor: u16,
}

impl Ruta {
    pub fn nodos_texto(&self) -> String {
        let mut t = String::new();
        for (i, (nid, idx)) in self.nodos.iter().enumerate() {
            if i > 0 {
                t.push_str(" → ");
            }
            t.push_str(&format!("{:#04x}", nid));
            if i + 1 < self.nodos.len() {
                t.push_str(&format!("[{}]", idx));
            }
        }
        t
    }
}

fn buscar_conversor(
    codec: &Codec,
    nid: u16,
    evitar: &[u16],
    visitados: &mut Vec<u16>,
    profundidad: usize,
    inicial: bool,
) -> Option<Vec<(u16, u8)>> {
    let w = codec.widget(nid)?;
    if w.tipo == tipo_widget::CONVERSOR_SALIDA {
        return if evitar.contains(&nid) { None } else { Some(vec![(nid, 0)]) };
    }
    let atraviesa = match w.tipo {
        tipo_widget::PIN => inicial,
        tipo_widget::MEZCLADOR | tipo_widget::SELECTOR => true,
        _ => false,
    };
    if !atraviesa || profundidad >= PROFUNDIDAD_MAXIMA || visitados.contains(&nid) {
        return None;
    }
    visitados.push(nid);
    for (i, &hijo) in w.conexiones.iter().enumerate() {
        if let Some(mut resto) = buscar_conversor(codec, hijo, evitar, visitados, profundidad + 1, false) {
            resto.insert(0, (nid, i as u8));
            return Some(resto);
        }
    }
    visitados.pop();
    None
}

/// Un pin es de salida si puede sacar audio, está conectado a algo según su
/// configuración y su dispositivo por defecto es de salida (o es HDMI/DP).
pub fn es_pin_de_salida(w: &Widget) -> bool {
    let Some(p) = &w.pin else { return false };
    w.tipo == tipo_widget::PIN && p.puede_salir() && !p.sin_conexion() && (p.es_dispositivo_de_salida() || p.es_hdmi_dp())
}

pub fn es_pin_de_entrada(w: &Widget) -> bool {
    let Some(p) = &w.pin else { return false };
    w.tipo == tipo_widget::PIN && p.puede_entrar() && !p.sin_conexion() && p.es_dispositivo_de_entrada() && !p.es_hdmi_dp()
}

/// Arma las rutas de salida del códec: cada pin de salida recibe el primer
/// conversor que alcance, y primero se reparten los conversores sin usar.
/// `preferidos`: (pin, conversor) que se toma si se alcanza.
pub fn rutas_de_salida(codec: &Codec, preferidos: &[(u16, u16)]) -> Vec<Ruta> {
    let mut rutas: Vec<Ruta> = Vec::new();
    for w in codec.widgets.iter().filter(|w| es_pin_de_salida(w)) {
        let usados: Vec<u16> = rutas.iter().map(|r| r.conversor).collect();
        let preferida = preferidos.iter().find(|p| p.0 == w.nid).and_then(|p| {
            let otros: Vec<u16> = codec.widgets.iter().filter(|c| c.tipo == tipo_widget::CONVERSOR_SALIDA && c.nid != p.1).map(|c| c.nid).collect();
            buscar_conversor(codec, w.nid, &otros, &mut Vec::new(), 0, true)
        });
        let nodos = preferida
            .or_else(|| buscar_conversor(codec, w.nid, &usados, &mut Vec::new(), 0, true))
            .or_else(|| buscar_conversor(codec, w.nid, &[], &mut Vec::new(), 0, true));
        if let Some(nodos) = nodos {
            let conversor = nodos.last().map(|n| n.0).unwrap_or(0);
            rutas.push(Ruta { nodos, pin: w.nid, conversor });
        }
    }
    rutas
}

fn buscar_pin(codec: &Codec, nid: u16, pin: u16, visitados: &mut Vec<u16>, profundidad: usize) -> Option<Vec<(u16, u8)>> {
    let w = codec.widget(nid)?;
    if nid == pin {
        return Some(vec![(nid, 0)]);
    }
    let atraviesa = matches!(w.tipo, tipo_widget::MEZCLADOR | tipo_widget::SELECTOR | tipo_widget::CONVERSOR_ENTRADA);
    if !atraviesa || profundidad >= PROFUNDIDAD_MAXIMA || visitados.contains(&nid) {
        return None;
    }
    visitados.push(nid);
    for (i, &hijo) in w.conexiones.iter().enumerate() {
        if let Some(mut resto) = buscar_pin(codec, hijo, pin, visitados, profundidad + 1) {
            resto.insert(0, (nid, i as u8));
            return Some(resto);
        }
    }
    visitados.pop();
    None
}

/// Arma las rutas de entrada: cada pin de entrada con un conversor de
/// entrada desde el que se llegue a él (primero los conversores sin usar).
pub fn rutas_de_entrada(codec: &Codec) -> Vec<Ruta> {
    let mut rutas: Vec<Ruta> = Vec::new();
    for w in codec.widgets.iter().filter(|w| es_pin_de_entrada(w)) {
        let usados: Vec<u16> = rutas.iter().map(|r| r.conversor).collect();
        let mut candidatos: Vec<u16> =
            codec.widgets.iter().filter(|c| c.tipo == tipo_widget::CONVERSOR_ENTRADA).map(|c| c.nid).collect();
        candidatos.sort_by_key(|n| usados.contains(n));
        for conv in candidatos {
            if let Some(nodos) = buscar_pin(codec, conv, w.nid, &mut Vec::new(), 0) {
                rutas.push(Ruta { nodos, pin: w.nid, conversor: conv });
                break;
            }
        }
    }
    rutas
}

// --- Nombres ---------------------------------------------------------------------------------

fn nombre_color(c: u8) -> &'static str {
    match c {
        1 => "negro",
        2 => "gris",
        3 => "azul",
        4 => "verde",
        5 => "rojo",
        6 => "naranja",
        7 => "amarillo",
        8 => "morado",
        9 => "rosa",
        0xe => "blanco",
        _ => "",
    }
}

fn nombre_ubicacion(u: u8) -> &'static str {
    let externo = u >> 4 == 0;
    match (u & 0xf, externo) {
        (1, true) => "atrás",
        (2, true) => "frente",
        (3, true) => "izquierda",
        (4, true) => "derecha",
        (5, true) => "arriba",
        (6, true) => "abajo",
        (7, _) => "panel posterior",
        (8, _) => "bahía",
        (0xa, _) => "pantalla",
        (_, false) => "interno",
        _ => "",
    }
}

fn nombre_dispositivo(d: u8) -> &'static str {
    match d {
        0 => "salida de línea",
        1 => "altavoz",
        2 => "audífonos",
        3 => "CD",
        4 => "S/PDIF salida",
        5 => "salida digital",
        6 => "línea de módem",
        7 => "auricular de módem",
        8 => "entrada de línea",
        9 => "auxiliar",
        0xa => "micrófono",
        0xb => "telefonía",
        0xc => "S/PDIF entrada",
        0xd => "entrada digital",
        _ => "otro",
    }
}

/// Nombre legible de un pin a partir de su configuración por defecto.
pub fn nombre_pin(nid: u16, pin: &InfoPin) -> String {
    let base = if pin.es_hdmi_dp() {
        String::from(if pin.caps & caps_pin::HDMI != 0 { "HDMI" } else { "DisplayPort" })
    } else {
        String::from(nombre_dispositivo(pin.dispositivo()))
    };
    let mut detalle: Vec<&str> = Vec::new();
    let color = nombre_color(pin.color());
    if !color.is_empty() && !pin.es_hdmi_dp() {
        detalle.push(color);
    }
    let ubicacion = nombre_ubicacion(pin.ubicacion());
    if !ubicacion.is_empty() && !pin.es_hdmi_dp() {
        detalle.push(ubicacion);
    }
    let nid_texto = format!("pin {:#04x}", nid);
    detalle.push(&nid_texto);
    format!("{} ({})", base, detalle.join(", "))
}

pub fn tipo_de_pin(pin: &InfoPin) -> TipoPunto {
    if pin.es_hdmi_dp() {
        return if pin.caps & caps_pin::HDMI != 0 { TipoPunto::Hdmi } else { TipoPunto::DisplayPort };
    }
    match pin.dispositivo() {
        0 => TipoPunto::Linea,
        1 => TipoPunto::Altavoz,
        2 => TipoPunto::Auriculares,
        4 | 5 => TipoPunto::Spdif,
        0xa => TipoPunto::Microfono,
        3 | 8 | 9 => TipoPunto::EntradaLinea,
        0xc | 0xd => TipoPunto::Digital,
        _ => TipoPunto::Otro,
    }
}

// --- Detección de conexión ------------------------------------------------------------------

/// Lo que dijo un pin al preguntarle si hay algo conectado.
#[derive(Clone, Copy, Debug, Default)]
pub struct Sensor {
    pub crudo: u32,
    pub presente: bool,
    pub eld_valido: bool,
}

pub fn leer_sensor(bus: &Bus, w: &Widget) -> Result<Sensor, Fallo> {
    let p = w.pin.as_ref().ok_or_else(|| hardware(format!("el widget {:#04x} no es un pin", w.nid)))?;
    if p.caps & caps_pin::DISPARO_NECESARIO != 0 {
        bus.v12(w.nid, V_DISPARAR_SENSOR_PIN, 0)?;
        biblioteca::hilo::dormir(Duracion::desde_ms(2));
    }
    let crudo = bus.v12(w.nid, V_LEER_SENSOR_PIN, 0)?;
    Ok(Sensor { crudo, presente: crudo & sensor_pin::PRESENCIA != 0, eld_valido: crudo & sensor_pin::ELD_VALIDO != 0 })
}

/// La conexión de un pin según su configuración y lo que dijo el sensor.
/// `eld_propio`: el códec da el ELD por sus propios verbos (AMD); en él el bit
/// de ELD válido no significa nada (sin audio en la gráfica el sensor entero es
/// 0x7fffffff, «sin medida», con la presencia apagada).
pub fn presencia_de(pin: &InfoPin, sensor: Option<&Sensor>, eld_propio: bool) -> Presencia {
    if pin.conectividad() == 2 {
        return Presencia::Fijo;
    }
    match sensor {
        Some(s) if pin.detecta_presencia() => {
            // En HDMI y DisplayPort hay monitor útil cuando hay presencia y ELD.
            if s.presente && (!pin.es_hdmi_dp() || eld_propio || s.eld_valido) {
                Presencia::Conectado
            } else {
                Presencia::Desconectado
            }
        }
        _ => Presencia::NoDetectable,
    }
}

/// Pide al pin que avise por respuesta no solicitada cuando cambie su presencia.
pub fn armar_aviso(bus: &Bus, w: &Widget, etiqueta: u8) -> Result<bool, Fallo> {
    let Some(p) = &w.pin else { return Ok(false) };
    if !p.detecta_presencia() || !w.admite_no_solicitada() {
        return Ok(false);
    }
    bus.v12(w.nid, V_FIJAR_NO_SOLICITADA, 0x80 | u32::from(etiqueta & 0x3f))?;
    Ok(true)
}

// --- Configuración de la ruta de salida --------------------------------------------------------

/// Un amplificador de la ruta: de salida del nodo, o de entrada en el índice de conexión.
#[derive(Clone, Copy, Debug)]
pub struct AmpRuta {
    pub nid: u16,
    pub entrada: bool,
    pub indice: u8,
    pub amp: Amp,
    /// Es el amplificador de pin de salida (el que mejor silencia).
    pub es_pin: bool,
}

/// Todos los amplificadores por los que pasa la ruta de salida.
pub fn amplificadores(codec: &Codec, ruta: &Ruta) -> Vec<AmpRuta> {
    let mut lista = Vec::new();
    for (nid, idx) in &ruta.nodos {
        let Some(w) = codec.widget(*nid) else { continue };
        let es_pin = w.tipo == tipo_widget::PIN;
        if w.amp_entrada.presente && w.tipo != tipo_widget::CONVERSOR_SALIDA {
            lista.push(AmpRuta { nid: *nid, entrada: true, indice: *idx, amp: w.amp_entrada, es_pin: false });
        }
        if w.amp_salida.presente {
            lista.push(AmpRuta { nid: *nid, entrada: false, indice: 0, amp: w.amp_salida, es_pin });
        }
    }
    lista
}

/// El amplificador que lleva el volumen: el de más pasos (a igualdad, el más cercano al conversor).
pub fn indice_de_volumen(amps: &[AmpRuta]) -> Option<usize> {
    let mut mejor: Option<usize> = None;
    for (i, a) in amps.iter().enumerate() {
        if !a.amp.ajustable() {
            continue;
        }
        if mejor.is_none_or(|m| a.amp.pasos() >= amps[m].amp.pasos()) {
            mejor = Some(i);
        }
    }
    mejor
}

fn fijar_amp(bus: &Bus, a: &AmpRuta, crudo: u32, silencio: bool) -> Result<(), Fallo> {
    let direccion = if a.entrada { 0x7000 | (u32::from(a.indice) << 8) } else { 0xb000 };
    let dato = direccion | (u32::from(silencio) << 7) | (crudo & 0x7f);
    bus.v4(a.nid, V4_FIJAR_AMP, dato)?;
    Ok(())
}

/// Aplica volumen (0..=100) y silencio a toda la ruta. Devuelve el volumen
/// efectivo en décimas de decibelio (si hay un amplificador ajustable).
pub fn aplicar_volumen(
    bus: &Bus,
    codec: &Codec,
    ruta: &Ruta,
    volumen: u32,
    silencio: bool,
) -> Result<Option<i32>, Fallo> {
    let amps = amplificadores(codec, ruta);
    let lleva = indice_de_volumen(&amps);
    let mut decimas = None;
    let hay_pin_silenciable = amps.iter().any(|a| a.es_pin && a.amp.puede_silenciar());
    for (i, a) in amps.iter().enumerate() {
        let es_el_del_volumen = Some(i) == lleva;
        let crudo = if es_el_del_volumen {
            let c = a.amp.crudo_para(volumen);
            decimas = Some(a.amp.decimas_db(c));
            c
        } else if a.amp.pasos() > 0 {
            // Sin volumen propio: a 0 dB.
            a.amp.desplazamiento().min(a.amp.pasos())
        } else {
            0
        };
        // El silencio va en el pin si su amplificador puede; si no, en el del volumen.
        let silenciar = silencio && (if hay_pin_silenciable { a.es_pin && a.amp.puede_silenciar() } else { es_el_del_volumen });
        fijar_amp(bus, a, crudo, silenciar)?;
    }
    Ok(decimas)
}

/// Deja encendida la ruta de salida: energía, selección de conexiones, pin y
/// amplificadores. El conversor, su flujo y su formato se arman al abrir un flujo.
pub fn preparar_salida(bus: &Bus, codec: &Codec, ruta: &Ruta, volumen: u32, silencio: bool) -> Result<Option<i32>, Fallo> {
    for (nid, idx) in &ruta.nodos {
        let Some(w) = codec.widget(*nid) else { continue };
        if w.tiene_control_potencia() {
            bus.v12(*nid, V_FIJAR_POTENCIA, 0)?;
        }
        if w.conexiones.len() > 1 && w.tipo != tipo_widget::MEZCLADOR && w.tipo != tipo_widget::CONVERSOR_SALIDA {
            bus.v12(*nid, V_FIJAR_SELECCION, u32::from(*idx))?;
        }
    }
    let pin = codec.widget(ruta.pin).ok_or_else(|| hardware(format!("el pin {:#04x} no está en el códec", ruta.pin)))?;
    let info = pin.pin.as_ref().ok_or_else(|| hardware(format!("el widget {:#04x} no es un pin", ruta.pin)))?;
    let mut control = control_pin::SALIDA;
    if info.dispositivo() == 2 && info.caps & caps_pin::AUDIFONOS != 0 {
        control |= control_pin::AUDIFONOS;
    }
    bus.v12(ruta.pin, V_FIJAR_CONTROL_PIN, u32::from(control))?;
    if info.caps & caps_pin::EAPD != 0 {
        bus.v12(ruta.pin, V_FIJAR_EAPD, 0x02)?;
    }
    aplicar_volumen(bus, codec, ruta, volumen, silencio)
}

/// Deja encendida la ruta de entrada (pin, selección, amplificadores sin silencio).
pub fn preparar_entrada(bus: &Bus, codec: &Codec, ruta: &Ruta) -> Result<(), Fallo> {
    for (nid, idx) in &ruta.nodos {
        let Some(w) = codec.widget(*nid) else { continue };
        if w.tiene_control_potencia() {
            bus.v12(*nid, V_FIJAR_POTENCIA, 0)?;
        }
        if w.conexiones.len() > 1 && w.tipo != tipo_widget::MEZCLADOR && w.tipo != tipo_widget::PIN {
            bus.v12(*nid, V_FIJAR_SELECCION, u32::from(*idx))?;
        }
        // Un mezclador suma todas sus entradas: las que no son de esta ruta se
        // silencian.
        if w.tipo == tipo_widget::MEZCLADOR && w.amp_entrada.presente && w.amp_entrada.puede_silenciar() {
            for otra in (0..w.conexiones.len().min(16) as u8).filter(|i| i != idx) {
                let a = AmpRuta { nid: *nid, entrada: true, indice: otra, amp: w.amp_entrada, es_pin: false };
                fijar_amp(bus, &a, 0, true)?;
            }
        }
        // Amplificador de entrada de ese widget en la conexión elegida, a 0 dB y sin silencio.
        if w.amp_entrada.presente && w.tipo != tipo_widget::PIN {
            let a = AmpRuta { nid: *nid, entrada: true, indice: *idx, amp: w.amp_entrada, es_pin: false };
            let crudo = if a.amp.pasos() > 0 { a.amp.desplazamiento().min(a.amp.pasos()) } else { 0 };
            fijar_amp(bus, &a, crudo, false)?;
        }
    }
    let pin = codec.widget(ruta.pin).ok_or_else(|| hardware(format!("el pin {:#04x} no está en el códec", ruta.pin)))?;
    let info = pin.pin.as_ref().ok_or_else(|| hardware(format!("el widget {:#04x} no es un pin", ruta.pin)))?;
    let mut control = control_pin::ENTRADA;
    if info.dispositivo() == 0xa {
        // Micrófono: polarización al 80 % si el pin la ofrece (bit 12), si no al 50 % (bit 9).
        let vref = (info.caps >> 8) & 0xff;
        if vref & (1 << 4) != 0 {
            control |= 4;
        } else if vref & (1 << 1) != 0 {
            control |= 1;
        }
    }
    bus.v12(ruta.pin, V_FIJAR_CONTROL_PIN, u32::from(control))?;
    // El amplificador de salida del pin de entrada lleva la señal al resto de la ruta.
    if pin.amp_salida.presente {
        let a = AmpRuta { nid: ruta.pin, entrada: false, indice: 0, amp: pin.amp_salida, es_pin: true };
        let crudo = if a.amp.pasos() > 0 { a.amp.desplazamiento().min(a.amp.pasos()) } else { 0 };
        fijar_amp(bus, &a, crudo, false)?;
    }
    Ok(())
}

/// El amplificador que lleva el volumen de captura: el de entrada con más pasos.
fn amp_de_captura(codec: &Codec, ruta: &Ruta) -> Option<AmpRuta> {
    let mut amps = amplificadores(codec, ruta);
    amps.retain(|a| a.entrada);
    indice_de_volumen(&amps).map(|i| amps[i])
}

/// Volumen (0..=100) con el que arranca una entrada: el que da 0 dB.
pub fn volumen_de_captura_inicial(codec: &Codec, ruta: &Ruta) -> u32 {
    match amp_de_captura(codec, ruta) {
        Some(a) if a.amp.pasos() > 0 => (a.amp.desplazamiento().min(a.amp.pasos()) * 100 + a.amp.pasos() / 2) / a.amp.pasos(),
        _ => 100,
    }
}

/// Fija el volumen de captura sobre todo el recorrido del amplificador (la
/// ganancia positiva en una entrada no suena en ningún altavoz). Devuelve las
/// décimas de decibelio, si la ruta tiene amplificador ajustable.
pub fn aplicar_volumen_captura(bus: &Bus, codec: &Codec, ruta: &Ruta, volumen: u32) -> Result<Option<i32>, Fallo> {
    let Some(a) = amp_de_captura(codec, ruta) else { return Ok(None) };
    let crudo = (volumen.min(100) * a.amp.pasos() + 50) / 100;
    fijar_amp(bus, &a, crudo, false)?;
    Ok(Some(a.amp.decimas_db(crudo)))
}
