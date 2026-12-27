//! De los descriptores a los puntos que se ofrecen: qué interfaces se toman, qué
//! rutas hay y con qué modos.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::buses::usb::AparatoUsb;
use controlador::familias::sonido::{FRECUENCIAS, Modo, PROFUNDIDADES, Presencia, Punto, Sentido};
use controlador::modulo::Diario;
use usb_midi::descriptores::Alterna;

use crate::control::Canal;
use crate::formato::{Codificacion, Muestra};
use crate::grafo::{self, Ruta};
use crate::mezclador::{self, Mandos};
use crate::modelo::{self, Alt, Control, Frecuencias, Version};

/// Un punto ofrecido y lo que hay detrás.
pub struct PuntoPropio {
    pub punto: Punto,
    pub ruta: Option<Ruta>,
    pub mandos: Option<Mandos>,
    /// Índices en la lista de alternativas.
    pub alts: Vec<usize>,
    /// Lleva audio comprimido (IEC 61937): sus muestras no se tocan.
    pub comprimido: bool,
    pub volumen: u32,
    pub silencio: bool,
}

/// Toma las interfaces de streaming de esta función que no vinieron con ella.
pub fn tomar_interfaces(
    aparato: &mut dyn AparatoUsb,
    version: Version,
    control: &Control,
    control_if: u8,
    todas: &[Alterna],
    diario: &mut Diario,
) {
    let es_streaming = |n: u8| todas.iter().any(|a| a.interfaz == n && a.clase == modelo::CLASE_AUDIO && a.subclase == modelo::STREAMING);
    let mut quiere: Vec<u8> = Vec::new();
    if version == Version::V1 {
        quiere.extend(control.interfaces.iter().copied().filter(|&n| es_streaming(n)));
    } else if aparato.interfaces().iter().all(|i| i.subclase != modelo::STREAMING) {
        // Sin asociación de interfaces: las que siguen hasta otra AudioControl.
        for a in todas.iter().skip_while(|a| a.interfaz != control_if) {
            if a.clase == modelo::CLASE_AUDIO && a.subclase == modelo::CONTROL && a.interfaz != control_if {
                break;
            }
            if a.clase == modelo::CLASE_AUDIO && a.subclase == modelo::STREAMING && !quiere.contains(&a.interfaz) {
                quiere.push(a.interfaz);
            }
        }
    }
    for n in quiere {
        if aparato.interfaces().iter().any(|i| i.numero == n) {
            continue;
        }
        if let Err(f) = aparato.tomar_interfaz(n) {
            diario.avisar(format!("no se pudo tomar la interfaz {} de audio: {}", n, f));
        }
    }
}

fn bit_profundidad(m: Muestra) -> u32 {
    let bits = match m.codificacion {
        Codificacion::Flotante => 32,
        _ => m.bits,
    };
    let k = PROFUNDIDADES.iter().position(|&p| p >= bits).unwrap_or(PROFUNDIDADES.len() - 1);
    1 << k
}

/// Si la frecuencia cabe en los paquetes del punto.
fn cabe(a: &Alt, hz: u32) -> bool {
    let cuadros = hz.div_ceil(a.datos.por_segundo.max(1)) as usize;
    cuadros.saturating_mul(a.cuadro()) <= a.datos.max
}

/// Las frecuencias (bits de `FRECUENCIAS`) con las que sirve una alternativa.
pub fn frecuencias(canal: &Canal<'_>, control: &Control, a: &Alt) -> u32 {
    let admite: Vec<(u32, u32, u32)> = match &a.frecuencias {
        Frecuencias::Lista(l) => l.iter().map(|&f| (f, f, 0)).collect(),
        Frecuencias::Rango(min, max) => Vec::from([(*min, *max, 1)]),
        Frecuencias::DelReloj => {
            let reloj = reloj_de(control, a.terminal);
            canal.elegir_reloj_valido(control, reloj);
            match canal.fuente_de_reloj(control, reloj) {
                Ok((fuente, num, den)) => {
                    let lista = canal.frecuencias_de_reloj(fuente).unwrap_or_else(|_| {
                        // Sin rango, la que tiene puesta.
                        canal.frecuencia_de_reloj(fuente).map(|f| Vec::from([(f, f, 0)])).unwrap_or_default()
                    });
                    let escalar = |f: u32| (u64::from(f) * u64::from(num) / u64::from(den.max(1))) as u32;
                    lista.iter().map(|&(min, max, paso)| (escalar(min), escalar(max), escalar(paso))).collect()
                }
                Err(_) => Vec::new(),
            }
        }
    };
    FRECUENCIAS
        .iter()
        .enumerate()
        .filter(|&(_, &f)| {
            admite.iter().any(|&(min, max, paso)| f >= min && f <= max && (paso <= 1 || (f - min) % paso == 0))
                && (a.validas.is_empty() || a.validas.iter().any(|&(min, max)| f >= min && f <= max))
                && cabe(a, f)
        })
        .fold(0, |m, (k, _)| m | 1 << k)
}

/// La entidad de reloj de un terminal (2.0 y 3.0).
pub fn reloj_de(control: &Control, terminal: u16) -> u16 {
    match control.entidad(terminal).map(|e| &e.clase) {
        Some(modelo::Clase::TerminalEntrada { reloj, .. } | modelo::Clase::TerminalSalida { reloj, .. }) => *reloj,
        _ => 0,
    }
}

fn modos(alts: &[Alt], indices: &[usize], mascaras: &[u32], comprimido: bool) -> Vec<Modo> {
    let mut modos: Vec<Modo> = Vec::new();
    for &k in indices {
        let (Some(a), Some(&f)) = (alts.get(k), mascaras.get(k)) else { continue };
        if f == 0 {
            continue;
        }
        let canales = u32::from(a.canales);
        // El comprimido viaja siempre como 16 bits.
        let p = if comprimido { bit_profundidad(Muestra { bits: 16, ..a.muestra }) } else { bit_profundidad(a.muestra) };
        match modos.iter_mut().find(|m| m.canales == canales && m.frecuencias == f) {
            Some(m) => m.profundidades |= p,
            None => modos.push(Modo { canales, frecuencias: f, profundidades: p }),
        }
    }
    modos
}

/// Arma los puntos. `mascaras` son las frecuencias de cada alternativa.
pub fn puntos(
    canal: &Canal<'_>,
    control: &Control,
    alts: &[Alt],
    mascaras: &[u32],
    diario: &mut Diario,
) -> Vec<PuntoPropio> {
    let sentido = |a: &Alt| if a.datos.direccion & 0x80 != 0 { Sentido::Entrada } else { Sentido::Salida };
    let mut usados: Vec<(u16, Sentido)> = Vec::new();
    for (a, _) in alts.iter().zip(mascaras).filter(|(_, m)| **m != 0) {
        if !usados.contains(&(a.terminal, sentido(a))) {
            usados.push((a.terminal, sentido(a)));
        }
    }
    let mut rutas: Vec<Option<Ruta>> = Vec::new();
    let mut claves: Vec<(u16, Sentido)> = Vec::new();
    let halladas = grafo::rutas(control, &usados);
    for &(usb, s) in &usados {
        if !halladas.iter().any(|r| r.usb == usb && r.sentido == s) {
            diario.anotar(format!("el terminal {} no llega a ningún conector: se ofrece sin mandos", usb));
            rutas.push(None);
            claves.push((usb, s));
        }
    }
    for r in halladas {
        claves.push((r.usb, r.sentido));
        rutas.push(Some(r));
    }
    let mut salida: Vec<PuntoPropio> = Vec::new();
    // Primero todos los PCM y detrás los comprimidos.
    for comprimido in [false, true] {
        for (ruta, &(usb, s)) in rutas.iter().map(Option::as_ref).zip(&claves) {
            let indices: Vec<usize> = alts
                .iter()
                .enumerate()
                .filter(|(_, a)| a.terminal == usb && sentido(a) == s && (a.muestra.codificacion == Codificacion::Comprimido) == comprimido)
                .map(|(k, _)| k)
                .collect();
            let modos = modos(alts, &indices, mascaras, comprimido);
            if modos.is_empty() {
                continue;
            }
            let (tipo, nombre) = grafo::tipo_de(ruta.map_or(0, |r| r.tipo_terminal), s);
            let mut nombre = String::from(nombre);
            if comprimido {
                nombre.push_str(" (IEC 61937)");
            }
            let repetidos = salida.iter().filter(|p| p.punto.nombre.starts_with(&nombre) && p.comprimido == comprimido).count();
            if repetidos > 0 {
                nombre = format!("{} {}", nombre, repetidos + 1);
            }
            let mut avisos = Vec::new();
            let mandos = ruta.map(|r| mezclador::buscar(canal, control, r, &mut avisos));
            for a in avisos {
                diario.avisar(a);
            }
            let interfaz = indices.first().and_then(|&k| alts.get(k)).map(|a| u32::from(a.interfaz));
            let presencia = match ruta.and_then(|r| mezclador::enchufado(canal, control, r.extremo)) {
                Some(false) => Presencia::Desconectado,
                _ => Presencia::Conectado,
            };
            let punto = Punto {
                id: salida.len() as u32 + 1,
                sentido: s,
                tipo,
                nombre,
                presencia,
                utilizable: true,
                detalle: mandos.as_ref().map(Mandos::describir).unwrap_or_default(),
                modos,
                recurso: interfaz,
                latencia_us: 1000,
                volumen_inicial: mandos.as_ref().and_then(Mandos::inicial),
                volumen_software: !comprimido && mandos.as_ref().is_none_or(Mandos::por_software),
                nodo: ruta.map_or(0, |r| r.extremo),
                ..Punto::default()
            };
            let ruta = ruta.cloned();
            salida.push(PuntoPropio { punto, ruta, mandos, alts: indices, comprimido, volumen: 0, silencio: false });
        }
    }
    salida
}
