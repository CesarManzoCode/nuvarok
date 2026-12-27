//! eSCL (AirScan): HTTP con documentos XML, por red o por IPP sobre USB.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use biblioteca as nv;
use nv::tiempo::{Duracion, Instante};

use super::{Ajustes, Entrada, Entregar, Fuente, Modo, entrada, resolucion};
use crate::documento::{MAX_DOCUMENTO, Salida};
use crate::flujo::PLAZO_LARGO;
use crate::http;
use crate::ipp::Puerta;
use crate::xml::{self, Elemento};

const TOPE_XML: usize = 1 << 20;
const MAX_PAGINAS: usize = 1000;
/// Lo que se insiste cuando contesta 503 (todavía calentando o escaneando).
const PACIENCIA: Duracion = Duracion::desde_s(120);

pub struct Capacidades {
    pub modelo: String,
    pub entradas: Vec<Entrada>,
}

fn pedir(puerta: &Puerta, metodo: &str, ruta: &str, cuerpo: Option<&str>, tope: usize) -> Result<http::Respuesta, String> {
    let mut flujo = (puerta.abrir)()?;
    flujo.plazo(PLAZO_LARGO);
    let pedido = http::Pedido {
        metodo,
        equipo: &puerta.equipo,
        ruta,
        tipo: cuerpo.map(|_| "text/xml"),
        cerrar: puerta.cerrar,
        tope,
    };
    match cuerpo {
        Some(c) => {
            let mut escribir = |s: &mut dyn Salida| s.poner(c.as_bytes());
            http::pedir(flujo.as_mut(), &pedido, Some(&mut escribir))
        }
        None => http::pedir(flujo.as_mut(), &pedido, None),
    }
}

fn ruta(puerta: &Puerta, que: &str) -> String {
    format!("{}/{}", puerta.ruta.trim_end_matches('/'), que)
}

fn documento_xml(puerta: &Puerta, que: &str) -> Result<Elemento, String> {
    let r = pedir(puerta, "GET", &ruta(puerta, que), None, TOPE_XML)?;
    if r.codigo != 200 {
        return Err(format!("el escáner contestó HTTP {} a {}", r.codigo, que));
    }
    xml::leer(&r.cuerpo.junto(TOPE_XML)?).ok_or_else(|| format!("{}: XML mal formado", que))
}

fn leer_entrada(e: &Elemento, fuente: Fuente) -> Entrada {
    let mut entrada = Entrada {
        fuente,
        ancho: e.numero("MaxWidth").unwrap_or(0),
        alto: e.numero("MaxHeight").unwrap_or(0),
        ..Entrada::default()
    };
    let mut hallados = Vec::new();
    e.todos("ColorMode", &mut hallados);
    for m in hallados.drain(..) {
        let modo = match m.texto.trim() {
            "RGB24" => Modo::Color,
            "Grayscale8" => Modo::Gris,
            "BlackAndWhite1" => Modo::BlancoNegro,
            _ => continue,
        };
        if !entrada.modos.contains(&modo) {
            entrada.modos.push(modo);
        }
    }
    for nombre in ["DocumentFormat", "DocumentFormatExt"] {
        e.todos(nombre, &mut hallados);
    }
    for f in hallados.drain(..) {
        let f = f.texto.trim().to_ascii_lowercase();
        if !entrada.formatos.contains(&f) {
            entrada.formatos.push(f);
        }
    }
    e.todos("DiscreteResolution", &mut hallados);
    for r in hallados.drain(..) {
        if let Some(n) = r.numero("XResolution")
            && !entrada.resoluciones.contains(&n)
        {
            entrada.resoluciones.push(n);
        }
    }
    if entrada.resoluciones.is_empty()
        && let Some(x) = e.buscar("ResolutionRange").and_then(|r| r.buscar("XResolution"))
    {
        // Un rango: las resoluciones usuales que caigan dentro.
        let (min, max) = (x.numero("Min").unwrap_or(0), x.numero("Max").unwrap_or(0));
        entrada.resoluciones = [75, 100, 150, 200, 300, 400, 600, 1200, 2400].into_iter().filter(|r| (min..=max).contains(r)).collect();
    }
    entrada.resoluciones.sort_unstable();
    entrada
}

pub fn capacidades(puerta: &Puerta) -> Result<Capacidades, String> {
    let raiz = documento_xml(puerta, "ScannerCapabilities")?;
    if raiz.nombre != "ScannerCapabilities" {
        return Err(String::from("eso no es un escáner eSCL"));
    }
    let mut entradas = Vec::new();
    for (nombre, fuente) in [
        ("PlatenInputCaps", Fuente::Plana),
        ("AdfSimplexInputCaps", Fuente::Alimentador),
        ("AdfDuplexInputCaps", Fuente::AlimentadorDoble),
    ] {
        if let Some(e) = raiz.buscar(nombre) {
            entradas.push(leer_entrada(e, fuente));
        }
    }
    Ok(Capacidades { modelo: raiz.valor("MakeAndModel").unwrap_or("").to_string(), entradas })
}

fn estado_alimentador(clave: &str) -> &str {
    match clave {
        "ScannerAdfLoaded" => "con papel",
        "ScannerAdfEmpty" => "sin papel",
        "ScannerAdfJam" => "atascado",
        "ScannerAdfDoorOpen" => "con la tapa abierta",
        "ScannerAdfProcessing" => "trabajando",
        otro => otro,
    }
}

/// El estado del escáner y de su alimentador, en palabras.
pub fn estado(puerta: &Puerta) -> Result<String, String> {
    let raiz = documento_xml(puerta, "ScannerStatus")?;
    let estado = match raiz.valor("State").unwrap_or("") {
        "Idle" => "libre",
        "Processing" => "escaneando",
        "Testing" => "probándose",
        "Stopped" => "detenido",
        "Down" => "fuera de servicio",
        _ => "desconocido",
    };
    Ok(match raiz.valor("AdfState") {
        Some(a) => format!("estado: {}\nalimentador: {}\n", estado, estado_alimentador(a)),
        None => format!("estado: {}\n", estado),
    })
}

fn ajustes_xml(e: &Entrada, ajustes: &Ajustes) -> String {
    let modo = match ajustes.modo {
        Modo::Color => "RGB24",
        Modo::Gris => "Grayscale8",
        Modo::BlancoNegro => "BlackAndWhite1",
    };
    // En blanco y negro el JPEG no sirve.
    let preferidos: &[&str] = if ajustes.modo == Modo::BlancoNegro {
        &["image/png", "application/pdf", "image/tiff", "image/jpeg"]
    } else {
        &["image/jpeg", "image/png", "application/pdf", "image/tiff"]
    };
    let formato = preferidos.iter().copied().find(|p| e.formatos.iter().any(|f| f == p)).unwrap_or("image/jpeg");
    let ppp = resolucion(ajustes, &e.resoluciones);
    // Sin área declarada: A4 en trescientavos de pulgada.
    let ancho = if e.ancho == 0 { 2480 } else { e.ancho };
    let alto = if e.alto == 0 { 3508 } else { e.alto };
    let origen = if ajustes.fuente == Fuente::Plana { "Platen" } else { "Feeder" };
    let mut s = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
         <scan:ScanSettings xmlns:pwg=\"http://www.pwg.org/schemas/2010/12/sm\" xmlns:scan=\"http://schemas.hp.com/imaging/escl/2011/05/03\">\
         <pwg:Version>2.0</pwg:Version><scan:Intent>{}</scan:Intent>\
         <pwg:ScanRegions><pwg:ScanRegion><pwg:ContentRegionUnits>escl:ThreeHundredthsOfInches</pwg:ContentRegionUnits>\
         <pwg:XOffset>0</pwg:XOffset><pwg:YOffset>0</pwg:YOffset><pwg:Width>{}</pwg:Width><pwg:Height>{}</pwg:Height>\
         </pwg:ScanRegion></pwg:ScanRegions>\
         <pwg:InputSource>{}</pwg:InputSource><scan:ColorMode>{}</scan:ColorMode>\
         <pwg:DocumentFormat>{}</pwg:DocumentFormat>",
        if ajustes.vista_previa { "Preview" } else { "Document" },
        ancho,
        alto,
        origen,
        modo,
        formato,
    );
    s.push_str(&format!("<scan:XResolution>{}</scan:XResolution><scan:YResolution>{}</scan:YResolution>", ppp, ppp));
    if ajustes.fuente != Fuente::Plana {
        s.push_str(&format!("<scan:Duplex>{}</scan:Duplex>", ajustes.fuente == Fuente::AlimentadorDoble));
    }
    s.push_str("</scan:ScanSettings>");
    s
}

/// De la cabecera `Location` solo se usa la ruta: el equipo se llama a sí mismo
/// como quiere.
fn ruta_de(direccion: &str) -> Option<String> {
    let sin_esquema = direccion.split_once("://").map(|(_, r)| r);
    let ruta = match sin_esquema {
        Some(r) => &r[r.find('/')?..],
        None => direccion,
    };
    let limpia = ruta.starts_with('/') && !ruta.chars().any(|c| c.is_whitespace() || c.is_control());
    limpia.then(|| ruta.trim_end_matches('/').to_string())
}

fn por_que_fallo(puerta: &Puerta, codigo: u16) -> String {
    match estado(puerta) {
        Ok(e) => format!("el escáner contestó HTTP {}; {}", codigo, e.trim().replace('\n', ", ")),
        Err(_) => format!("el escáner contestó HTTP {}", codigo),
    }
}

fn borrar(puerta: &Puerta, trabajo: &str) {
    // Si el escáner ya lo dio por terminado contesta un error que no importa.
    let _ = pedir(puerta, "DELETE", trabajo, None, TOPE_XML);
}

pub fn escanear(puerta: &Puerta, ajustes: &Ajustes, cancelado: &AtomicBool, entregar: &mut Entregar<'_>) -> Result<(), String> {
    let c = capacidades(puerta)?;
    let e = entrada(&c.entradas, ajustes)?;
    let cuerpo = ajustes_xml(e, ajustes);
    let r = pedir(puerta, "POST", &ruta(puerta, "ScanJobs"), Some(&cuerpo), TOPE_XML)?;
    if r.codigo != 201 {
        return Err(por_que_fallo(puerta, r.codigo));
    }
    let trabajo = r.cabecera("Location").and_then(ruta_de).ok_or_else(|| String::from("el escáner no dijo dónde quedó el trabajo"))?;
    let mut paginas = 0;
    let mut limite = Instante::ahora().mas(PACIENCIA);
    while paginas < MAX_PAGINAS {
        if cancelado.load(Ordering::Acquire) {
            borrar(puerta, &trabajo);
            return Err(String::from("cancelado"));
        }
        let r = match pedir(puerta, "GET", &format!("{}/NextDocument", trabajo), None, MAX_DOCUMENTO) {
            Ok(r) => r,
            Err(e) => {
                borrar(puerta, &trabajo);
                return Err(e);
            }
        };
        match r.codigo {
            200 => {
                let tipo = r.cabecera("Content-Type").and_then(|t| t.split(';').next()).unwrap_or("image/jpeg").trim().to_string();
                entregar(&tipo, r.cuerpo)?;
                paginas += 1;
                limite = Instante::ahora().mas(PACIENCIA);
                // La superficie plana da una sola.
                if ajustes.fuente == Fuente::Plana {
                    break;
                }
            }
            503 if !limite.vencido() => nv::hilo::dormir(Duracion::desde_s(1)),
            404 | 410 if paginas > 0 => break,
            codigo => {
                let motivo = por_que_fallo(puerta, codigo);
                borrar(puerta, &trabajo);
                return Err(motivo);
            }
        }
    }
    borrar(puerta, &trabajo);
    if paginas == 0 {
        return Err(String::from("el escáner no entregó ninguna página (¿hay papel en el alimentador?)"));
    }
    Ok(())
}
