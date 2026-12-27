//! USB Audio 4.0: la configuración solo trae listas de números; los
//! descriptores (extendidos, con campos de 16 bits) se piden uno por uno al
//! AudioControl. De aquí salen las mismas entidades y alternativas que en las
//! versiones anteriores.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::Fallo;
use controlador::buses::usb::{Interfaz, Velocidad};
use controlador::modulo::Diario;
use usb_midi::descriptores::Alterna;

use crate::control::Canal;
use crate::formato::{Codificacion, Muestra};
use crate::modelo::{self, Alt, Clase, Control, Dominio, Entidad, Frecuencias, TERMINAL_USB};

/// Los descriptores tradicionales que quedan en la configuración (A.8 y A.9).
const CS_INTERFAZ: u8 = 0x21;
const AC_GENERIC: u8 = 0x01;
const AS_GENERIC: u8 = 0x02;
/// `wDescriptorSubtype` (A.11).
const TERMINAL_ENTRADA: u16 = 0x0002;
const TERMINAL_SALIDA: u16 = 0x0003;
const MEZCLADOR: u16 = 0x0005;
const SELECTOR: u16 = 0x0006;
const FUNCIONES: u16 = 0x0007;
const EFECTO: u16 = 0x0008;
const PROCESO: u16 = 0x0009;
const EXTENSION: u16 = 0x000a;
const RELOJ_FUENTE: u16 = 0x000b;
const RELOJ_SELECTOR: u16 = 0x000c;
const CONVERSOR: u16 = 0x000d;
const CONECTOR: u16 = 0x000f;
const DOMINIO: u16 = 0x0010;
const AS_PROPIO: u16 = 0x0101;
const AS_FRECUENCIAS: u16 = 0x0102;
/// `wDescriptorVariant` de un terminal.
const VARIANTE_INTERFAZ: u16 = 0x0001;
const VARIANTE_ENTIDADES: u16 = 0x0002;
/// Descriptores que se piden como mucho.
const MAXIMO: usize = 256;

fn de16(d: &[u8], en: usize) -> u16 {
    d.get(en..en + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]))
}

fn de32(d: &[u8], en: usize) -> u32 {
    d.get(en..en + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// `n` números de 16 bits desde `en`.
fn lista(d: &[u8], en: usize, n: u16) -> Vec<u16> {
    let fin = en + 2 * usize::from(n);
    d.get(en..fin).map(|b| b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect()).unwrap_or_default()
}

/// Los números que nombran los descriptores `AC_GENERIC` o `AS_GENERIC`.
fn nombrados(a: &Alterna, subtipo: u8) -> Vec<u16> {
    a.extra
        .iter()
        .filter(|d| d.len() >= 4 && d[1] == CS_INTERFAZ && d[2] == subtipo)
        .flat_map(|d| lista(d, 4, u16::from(d[3])))
        .take(MAXIMO)
        .collect()
}

struct Terminal {
    id: u16,
    /// Los grupos de canales que puede dar (solo los de entrada).
    grupos: Vec<u16>,
    interfaz: Option<u8>,
}

/// `wConType` (A.24) a un `wTerminalType` de las versiones anteriores.
fn tipo_de_conector(conector: u16, entrada: bool) -> u16 {
    match conector {
        // Clavijas: en salida, audífonos.
        0x0001..=0x0003 if !entrada => 0x0302,
        0x0001..=0x0003 => 0x0601,
        0x0004 | 0x0005 if entrada => 0x0201,
        0x0006 | 0x0013 => 0x0605,
        0x0007 => 0x0603,
        _ => 0x0601,
    }
}

/// Lee las entidades que nombra el AudioControl y las alternativas de streaming.
pub fn leer(
    canal: &Canal<'_>,
    velocidad: Velocidad,
    interfaces: &[Interfaz],
    control_de_ac: &Alterna,
    alternativas: &[&Alterna],
    diario: &mut Diario,
) -> Result<(Control, Vec<Alt>), Fallo> {
    let numeros = nombrados(control_de_ac, AC_GENERIC);
    if numeros.is_empty() {
        return Err(Fallo::protocolo("el AudioControl de 4.0 no nombra ningún descriptor"));
    }
    let mut control = Control::default();
    let mut terminales: Vec<Terminal> = Vec::new();
    for numero in numeros {
        let d = match canal.descriptor(numero) {
            Ok(d) => d,
            Err(f) => {
                diario.avisar(format!("el descriptor {}: {}", numero, f));
                continue;
            }
        };
        let id = de16(&d, 10);
        let clase = match de16(&d, 4) {
            subtipo @ (TERMINAL_ENTRADA | TERMINAL_SALIDA) => {
                let entrada = subtipo == TERMINAL_ENTRADA;
                // El de entrada trae antes sus grupos de canales.
                let (grupos, variante) = if entrada {
                    let n = de16(&d, 20);
                    (lista(&d, 22, n), 24 + 2 * usize::from(n))
                } else {
                    (Vec::new(), 22)
                };
                let mut interfaz = None;
                let mut tipo = if entrada { 0x0201 } else { 0x0301 };
                match de16(&d, variante) {
                    VARIANTE_INTERFAZ => {
                        interfaz = d.get(variante + 2).copied();
                        tipo = TERMINAL_USB;
                    }
                    VARIANTE_ENTIDADES => {
                        for conector in lista(&d, variante + 4, de16(&d, variante + 2)).into_iter().take(16) {
                            let Ok(c) = canal.descriptor(conector) else { continue };
                            if de16(&c, 4) != CONECTOR {
                                continue;
                            }
                            tipo = tipo_de_conector(de16(&c, 16), entrada);
                            if de32(&c, 12) & 1 != 0 {
                                control.conectores.push((id, de16(&c, 10)));
                            }
                        }
                    }
                    // Sin nada asociado: un altavoz o un micrófono de dentro.
                    _ => {}
                }
                terminales.push(Terminal { id, grupos, interfaz });
                if entrada {
                    Clase::TerminalEntrada { tipo, reloj: de16(&d, 12), canales: 0, cluster: 0, controles: 0 }
                } else {
                    Clase::TerminalSalida { tipo, fuente: de16(&d, 12), reloj: de16(&d, 14), controles: 0 }
                }
            }
            FUNCIONES => {
                let mandos = d.get(14..).map_or(Vec::new(), |t| t.chunks_exact(4).take(64).map(|c| de32(c, 0)).collect());
                Clase::Funciones { fuente: de16(&d, 12), mandos }
            }
            SELECTOR => Clase::Selector { fuentes: lista(&d, 18, de16(&d, 16)) },
            // De los mezcladores solo se usa por dónde pasa el audio.
            MEZCLADOR => Clase::Paso { fuentes: lista(&d, 20, de16(&d, 18)) },
            EFECTO => Clase::Paso { fuentes: Vec::from([de16(&d, 14)]) },
            PROCESO => Clase::Paso { fuentes: lista(&d, 22, de16(&d, 20)) },
            EXTENSION => Clase::Paso { fuentes: lista(&d, 36, de16(&d, 34)) },
            CONVERSOR => Clase::Paso { fuentes: Vec::from([de16(&d, 12)]) },
            RELOJ_FUENTE => {
                // Los mismos dos bits por mando que desde 2.0: la frecuencia
                // (si se escribe) y la validez.
                let escribe = canal.escribible(0x01, 0, id);
                Clase::RelojFuente { atributos: d.get(12).copied().unwrap_or(0), controles: if escribe { 0x7 } else { 0x5 } }
            }
            RELOJ_SELECTOR => Clase::RelojSelector { fuentes: lista(&d, 18, de16(&d, 16)) },
            DOMINIO => {
                // `wExitTime1`, en pasos de 50 µs.
                control.dominios.push(Dominio { id, recuperacion_us: u32::from(de16(&d, 18)) * 50 });
                continue;
            }
            otro => {
                diario.anotar(format!("el descriptor {} es de un tipo que no se usa ({:#06x})", numero, otro));
                continue;
            }
        };
        control.entidades.push(Entidad { id, clase });
    }

    let mut alts = Vec::new();
    for a in alternativas {
        match alternativa(canal, velocidad, interfaces, a, &control, &terminales) {
            Ok(alt) => alts.push(alt),
            Err(motivo) => diario.anotar(format!("interfaz {} alternativa {}: {}", a.interfaz, a.alternativa, motivo)),
        }
    }
    Ok((control, alts))
}

/// Cuántos canales tiene un grupo de canales.
fn canales_del_grupo(canal: &Canal<'_>, grupo: u16) -> Result<u8, String> {
    let d = canal.descriptor(grupo).map_err(|f| format!("el grupo de canales {}: {}", grupo, f))?;
    Ok(u8::try_from(de16(&d, 10)).unwrap_or(0))
}

/// El grupo que llega a una captura: aguas arriba hasta un terminal de entrada.
fn grupo_de_captura(control: &Control, terminales: &[Terminal], desde: u16) -> Option<u16> {
    let mut id = desde;
    for _ in 0..32 {
        let e = control.entidad(id)?;
        if matches!(e.clase, Clase::TerminalEntrada { .. }) {
            return terminales.iter().find(|t| t.id == id)?.grupos.first().copied();
        }
        id = *e.fuentes().first()?;
    }
    None
}

fn alternativa(
    canal: &Canal<'_>,
    velocidad: Velocidad,
    interfaces: &[Interfaz],
    a: &Alterna,
    control: &Control,
    terminales: &[Terminal],
) -> Result<Alt, String> {
    let i = interfaces.iter().find(|i| i.numero == a.interfaz && i.alternativa == a.alternativa);
    let (datos, retro) = modelo::puntos(velocidad, i, a).ok_or_else(|| String::from("sin punto de audio"))?;
    let mut propio = None;
    let mut validas = Vec::new();
    for numero in nombrados(a, AS_GENERIC) {
        let d = canal.descriptor(numero).map_err(|f| format!("el descriptor {}: {}", numero, f))?;
        match de16(&d, 4) {
            AS_PROPIO if d.len() >= 28 => propio = Some(d),
            AS_FRECUENCIAS if d.len() >= 18 => validas.push((de32(&d, 10), de32(&d, 14))),
            _ => {}
        }
    }
    let d = propio.ok_or_else(|| String::from("sin su descriptor propio"))?;
    let (formato, hueco, bits) = (de16(&d, 18), de16(&d, 20), de16(&d, 22));
    if de16(&d, 24) != 0 || de16(&d, 26) != 0 {
        return Err(String::from("formato con protocolos auxiliares o canal de control"));
    }
    let codificacion = match formato {
        0x0000 => Codificacion::Pcm,
        0x0001 => Codificacion::Pcm8,
        0x0002 => Codificacion::Flotante,
        0x0100..=0x01ff => Codificacion::Comprimido,
        _ => return Err(format!("formato {:#06x} que no se sabe usar", formato)),
    };
    if !(1..=4).contains(&hueco) || (codificacion == Codificacion::Flotante && hueco != 4) {
        return Err(format!("muestras de {} bytes", hueco));
    }
    let terminal = terminales
        .iter()
        .find(|t| t.interfaz == Some(a.interfaz))
        .ok_or_else(|| String::from("ningún terminal la nombra"))?;
    let grupo = match control.entidad(terminal.id).map(|e| &e.clase) {
        // El grupo de cada alternativa va en su orden.
        Some(Clase::TerminalEntrada { .. }) => terminal.grupos.get(usize::from(a.alternativa.saturating_sub(1))).copied(),
        Some(Clase::TerminalSalida { fuente, .. }) => grupo_de_captura(control, terminales, *fuente),
        _ => None,
    };
    let canales = canales_del_grupo(canal, grupo.ok_or_else(|| String::from("sin grupo de canales"))?)?;
    if canales == 0 {
        return Err(String::from("sin canales"));
    }
    Ok(Alt {
        interfaz: a.interfaz,
        alternativa: a.alternativa,
        terminal: terminal.id,
        muestra: Muestra { codificacion, hueco: usize::from(hueco), bits: u32::from(if bits == 0 { hueco * 8 } else { bits }) },
        canales,
        cluster: 0,
        frecuencias: Frecuencias::DelReloj,
        validas,
        datos,
        retro,
        fija_frecuencia: false,
    })
}
