//! WSD-Scan (el escáner de Windows): SOAP 1.2 por HTTP; la imagen vuelve adjunta
//! (MTOM, `multipart/related`).

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use biblioteca as nv;
use nv::tiempo::Duracion;

use super::{Ajustes, Entrada, Entregar, Fuente, Modo, entrada, resolucion};
use crate::documento::{Documento, MAX_DOCUMENTO, Salida};
use crate::flujo::PLAZO_LARGO;
use crate::http;
use crate::ipp::Puerta;
use crate::xml::{self, Elemento};

const TOPE_XML: usize = 1 << 20;
const MAX_PAGINAS: usize = 1000;
const ACCION: &str = "http://schemas.microsoft.com/windows/2006/08/wdp/scan/";

pub struct Capacidades {
    pub entradas: Vec<Entrada>,
    formatos: Vec<String>,
}

/// Una respuesta: el XML y, si venía adjunta, la imagen.
struct Contestado {
    raiz: Elemento,
    adjunto: Option<Vec<u8>>,
}

fn buscar(datos: &[u8], que: &[u8]) -> Option<usize> {
    if que.is_empty() {
        return None;
    }
    datos.windows(que.len()).position(|v| v == que)
}

/// Las partes de un `multipart`, sin sus cabeceras.
fn partes<'a>(cuerpo: &'a [u8], separador: &str) -> Vec<&'a [u8]> {
    let marca = format!("--{}", separador).into_bytes();
    let mut salida = Vec::new();
    let Some(primera) = buscar(cuerpo, &marca) else { return salida };
    let mut resto = &cuerpo[primera + marca.len()..];
    while salida.len() < 8 && !resto.starts_with(b"--") {
        let Some(cabeceras) = buscar(resto, b"\r\n\r\n") else { break };
        let datos = &resto[cabeceras + 4..];
        let Some(fin) = buscar(datos, &marca) else { break };
        // El CRLF de antes del separador no es de la parte.
        let parte = &datos[..fin];
        salida.push(parte.strip_suffix(b"\r\n").unwrap_or(parte));
        resto = &datos[fin + marca.len()..];
    }
    salida
}

fn separador(tipo: &str) -> Option<&str> {
    let desde = tipo.find("boundary=")? + "boundary=".len();
    let valor = tipo.get(desde..)?;
    let valor = valor.split(';').next()?.trim().trim_matches('"');
    (!valor.is_empty()).then_some(valor)
}

fn mensaje(puerta: &Puerta, accion: &str, cuerpo: &str) -> String {
    format!(
        "<?xml version=\"1.0\"?><soap:Envelope xmlns:soap=\"http://www.w3.org/2003/05/soap-envelope\" \
         xmlns:wsa=\"http://schemas.xmlsoap.org/ws/2004/08/addressing\" \
         xmlns:sca=\"http://schemas.microsoft.com/windows/2006/08/wdp/scan\">\
         <soap:Header><wsa:MessageID>urn:uuid:{:08x}-0000-4000-a000-{:012x}</wsa:MessageID>\
         <wsa:To>{}</wsa:To>\
         <wsa:ReplyTo><wsa:Address>http://schemas.xmlsoap.org/ws/2004/08/addressing/role/anonymous</wsa:Address></wsa:ReplyTo>\
         <wsa:Action>{}{}</wsa:Action></soap:Header><soap:Body>{}</soap:Body></soap:Envelope>",
        nv::tiempo::monotonico() as u32,
        (nv::tiempo::pared() as u64) & 0xffff_ffff_ffff,
        xml::escapar(&puerta.uri),
        ACCION,
        accion,
        cuerpo
    )
}

/// Un pedido; una falla SOAP sale como `Err` con su código.
fn pedir(puerta: &Puerta, accion: &str, cuerpo: &str, tope: usize) -> Result<Contestado, String> {
    let texto = mensaje(puerta, accion, cuerpo);
    let mut flujo = (puerta.abrir)()?;
    flujo.plazo(PLAZO_LARGO);
    let pedido = http::Pedido {
        metodo: "POST",
        equipo: &puerta.equipo,
        ruta: &puerta.ruta,
        tipo: Some("application/soap+xml; charset=utf-8"),
        cerrar: puerta.cerrar,
        tope,
    };
    let mut escribir = |s: &mut dyn Salida| s.poner(texto.as_bytes());
    let r = http::pedir(flujo.as_mut(), &pedido, Some(&mut escribir))?;
    let tipo = r.cabecera("Content-Type").unwrap_or("").to_string();
    let entero = r.cuerpo.junto(tope)?;
    let (xml_crudo, adjunto) = if tipo.to_ascii_lowercase().starts_with("multipart/") {
        let marca = separador(&tipo).ok_or_else(|| String::from("respuesta adjunta sin separador"))?;
        let p = partes(&entero, marca);
        let primera = p.first().ok_or_else(|| String::from("respuesta adjunta vacía"))?;
        (primera.to_vec(), p.get(1).map(|a| a.to_vec()))
    } else {
        (entero, None)
    };
    let raiz = xml::leer(&xml_crudo).ok_or_else(|| format!("{}: respuesta que no es XML (HTTP {})", accion, r.codigo))?;
    if let Some(falla) = raiz.buscar("Fault") {
        let codigo = falla.buscar("Subcode").and_then(|s| s.valor("Value")).unwrap_or("");
        let codigo = codigo.rsplit(':').next().unwrap_or("");
        return Err(format!("{}: el escáner contestó la falla {} {}", accion, codigo, falla.valor("Text").unwrap_or("")));
    }
    if r.codigo != 200 {
        return Err(format!("{}: el escáner contestó HTTP {}", accion, r.codigo));
    }
    Ok(Contestado { raiz, adjunto })
}

fn textos(e: &Elemento, nombre: &str) -> Vec<String> {
    let mut hallados = Vec::new();
    e.todos(nombre, &mut hallados);
    hallados.iter().map(|h| h.texto.trim().to_string()).collect()
}

fn leer_entrada(e: &Elemento, fuente: Fuente, prefijo: &str) -> Entrada {
    let mut entrada = Entrada { fuente, ..Entrada::default() };
    if let Some(r) = e.buscar(&format!("{}Resolutions", prefijo)).and_then(|r| r.buscar("Widths")) {
        entrada.resoluciones = textos(r, "Width").iter().filter_map(|t| t.parse().ok()).collect();
    }
    if let Some(m) = e.buscar(&format!("{}MaximumSize", prefijo)) {
        entrada.ancho = m.numero("Width").unwrap_or(0);
        entrada.alto = m.numero("Height").unwrap_or(0);
    }
    if let Some(c) = e.buscar(&format!("{}Color", prefijo)) {
        for t in textos(c, "ColorEntry") {
            match t.as_str() {
                "RGB24" => entrada.modos.push(Modo::Color),
                "Grayscale8" => entrada.modos.push(Modo::Gris),
                "BlackAndWhite1" => entrada.modos.push(Modo::BlancoNegro),
                _ => {}
            }
        }
    }
    entrada
}

fn elementos(puerta: &Puerta, nombres: &[&str]) -> Result<Elemento, String> {
    let lista: String = nombres.iter().map(|n| format!("<sca:Name>sca:{}</sca:Name>", n)).collect();
    let cuerpo = format!(
        "<sca:GetScannerElementsRequest><sca:RequestedElements>{}</sca:RequestedElements></sca:GetScannerElementsRequest>",
        lista
    );
    Ok(pedir(puerta, "GetScannerElements", &cuerpo, TOPE_XML)?.raiz)
}

pub fn capacidades(puerta: &Puerta) -> Result<Capacidades, String> {
    let raiz = elementos(puerta, &["ScannerConfiguration"])?;
    let c = raiz.buscar("ScannerConfiguration").ok_or_else(|| String::from("el escáner no dijo su configuración"))?;
    let formatos = c.buscar("FormatsSupported").map(|f| textos(f, "FormatValue")).unwrap_or_default();
    let mut entradas = Vec::new();
    if let Some(p) = c.buscar("Platen") {
        entradas.push(leer_entrada(p, Fuente::Plana, "Platen"));
    }
    if let Some(a) = c.buscar("ADF") {
        if let Some(f) = a.buscar("ADFFront") {
            entradas.push(leer_entrada(f, Fuente::Alimentador, "ADF"));
            let doble = a.valor("ADFSupportsDuplex").is_some_and(|v| v == "true" || v == "1");
            if doble {
                entradas.push(leer_entrada(f, Fuente::AlimentadorDoble, "ADF"));
            }
        }
    }
    Ok(Capacidades { entradas, formatos })
}

pub fn estado(puerta: &Puerta) -> Result<String, String> {
    let raiz = elementos(puerta, &["ScannerStatus"])?;
    let estado = raiz.valor("ScannerState").unwrap_or("desconocido");
    let motivos = textos(&raiz, "ScannerStateReason").join(", ");
    Ok(format!("estado: {}\nmotivos: {}\n", estado, motivos))
}

/// El formato que se pide, de los que ofrece, y su tipo.
fn formato(ofrecidos: &[String], modo: Modo) -> Option<(&'static str, &'static str)> {
    const JPEG: [(&str, &str); 2] = [("jfif", "image/jpeg"), ("exif", "image/jpeg")];
    const SIN_PERDIDA: [(&str, &str); 5] = [
        ("png", "image/png"),
        ("pdf-a", "application/pdf"),
        ("tiff-single-g4", "image/tiff"),
        ("tiff-single-uncompressed", "image/tiff"),
        ("dib", "image/bmp"),
    ];
    let preferidos: [&[(&str, &str)]; 2] =
        if modo == Modo::BlancoNegro { [&SIN_PERDIDA, &JPEG] } else { [&JPEG, &SIN_PERDIDA] };
    preferidos.iter().flat_map(|l| l.iter()).copied().find(|(n, _)| ofrecidos.iter().any(|o| o == n))
}

fn ticket(e: &Entrada, ajustes: &Ajustes, formato: &str) -> String {
    let modo = match ajustes.modo {
        Modo::Color => "RGB24",
        Modo::Gris => "Grayscale8",
        Modo::BlancoNegro => "BlackAndWhite1",
    };
    let ppp = resolucion(ajustes, &e.resoluciones);
    // Milésimas de pulgada; sin área declarada, A4.
    let ancho = if e.ancho == 0 { 8267 } else { e.ancho };
    let alto = if e.alto == 0 { 11692 } else { e.alto };
    let (origen, imagenes) = match ajustes.fuente {
        Fuente::Plana => ("Platen", 1),
        // 0: las que haya.
        Fuente::Alimentador => ("ADF", 0),
        Fuente::AlimentadorDoble => ("ADFDuplex", 0),
    };
    let cara = format!(
        "<sca:ColorProcessing>{}</sca:ColorProcessing><sca:Resolution><sca:Width>{}</sca:Width><sca:Height>{}</sca:Height></sca:Resolution>\
         <sca:ScanRegion><sca:ScanRegionXOffset>0</sca:ScanRegionXOffset><sca:ScanRegionYOffset>0</sca:ScanRegionYOffset>\
         <sca:ScanRegionWidth>{}</sca:ScanRegionWidth><sca:ScanRegionHeight>{}</sca:ScanRegionHeight></sca:ScanRegion>",
        modo, ppp, ppp, ancho, alto
    );
    let mut caras = format!("<sca:MediaFront>{}</sca:MediaFront>", cara);
    if ajustes.fuente == Fuente::AlimentadorDoble {
        caras.push_str(&format!("<sca:MediaBack>{}</sca:MediaBack>", cara));
    }
    format!(
        "<sca:CreateScanJobRequest><sca:ScanTicket><sca:JobDescription><sca:JobName>escaneo</sca:JobName>\
         <sca:JobOriginatingUserName>usuario</sca:JobOriginatingUserName><sca:JobInformation>escaneo</sca:JobInformation>\
         </sca:JobDescription><sca:DocumentParameters><sca:Format>{}</sca:Format>\
         <sca:ImagesToTransfer>{}</sca:ImagesToTransfer><sca:InputSize><sca:InputMediaSize><sca:Width>{}</sca:Width>\
         <sca:Height>{}</sca:Height></sca:InputMediaSize></sca:InputSize><sca:InputSource>{}</sca:InputSource>\
         <sca:MediaSides>{}</sca:MediaSides></sca:DocumentParameters></sca:ScanTicket></sca:CreateScanJobRequest>",
        formato, imagenes, ancho, alto, origen, caras
    )
}

pub fn escanear(puerta: &Puerta, ajustes: &Ajustes, cancelado: &AtomicBool, entregar: &mut Entregar<'_>) -> Result<(), String> {
    let c = capacidades(puerta)?;
    let e = entrada(&c.entradas, ajustes)?;
    let (nombre, tipo) = formato(&c.formatos, ajustes.modo)
        .ok_or_else(|| format!("el escáner no ofrece ningún formato conocido ({})", c.formatos.join(", ")))?;
    let r = pedir(puerta, "CreateScanJob", &ticket(e, ajustes, nombre), TOPE_XML)?;
    let numero = r.raiz.valor("JobId").filter(|v| !v.is_empty()).map(xml::escapar);
    let ficha = r.raiz.valor("JobToken").map(xml::escapar);
    let (Some(numero), Some(ficha)) = (numero, ficha) else {
        return Err(String::from("el escáner no dio el número del trabajo"));
    };
    let cancelar = |puerta: &Puerta| {
        let cuerpo = format!("<sca:CancelJobRequest><sca:JobId>{}</sca:JobId></sca:CancelJobRequest>", numero);
        // Un trabajo ya terminado no se puede cancelar, y no importa.
        let _ = pedir(puerta, "CancelJob", &cuerpo, TOPE_XML);
    };
    let pedido = format!(
        "<sca:RetrieveImageRequest><sca:DocumentDescription><sca:DocumentName>IMAGE000.JPG</sca:DocumentName>\
         </sca:DocumentDescription><sca:JobId>{}</sca:JobId><sca:JobToken>{}</sca:JobToken></sca:RetrieveImageRequest>",
        numero, ficha
    );
    let mut paginas = 0;
    let mut ocupado = 0;
    while paginas < MAX_PAGINAS {
        if cancelado.load(Ordering::Acquire) {
            cancelar(puerta);
            return Err(String::from("cancelado"));
        }
        match pedir(puerta, "RetrieveImage", &pedido, MAX_DOCUMENTO) {
            Ok(r) => {
                let Some(imagen) = r.adjunto else {
                    cancelar(puerta);
                    return Err(String::from("el escáner contestó sin la imagen"));
                };
                let mut d = Documento::default();
                d.agregar(&imagen)?;
                entregar(tipo, d)?;
                paginas += 1;
                ocupado = 0;
                if ajustes.fuente == Fuente::Plana {
                    break;
                }
            }
            // El alimentador se vació.
            Err(e) if paginas > 0 && (e.contains("ClientErrorNoImagesAvailable") || e.contains("ClientErrorJobIdNotFound")) => break,
            Err(e) if e.contains("ServerErrorNotAcceptingJobs") && ocupado < 60 => {
                ocupado += 1;
                nv::hilo::dormir(Duracion::desde_s(1));
            }
            Err(e) => {
                cancelar(puerta);
                return Err(e);
            }
        }
    }
    if paginas == 0 {
        return Err(String::from("el escáner no entregó ninguna página"));
    }
    Ok(())
}
