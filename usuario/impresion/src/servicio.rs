//! El bucle del servicio: los módulos de las impresoras USB, las peticiones de los
//! clientes y la energía. Lo que tarda (buscar, preguntar a un equipo, imprimir,
//! escanear) va en hilos aparte, que contestan cuando terminan.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use administrador::Cliente as Administrador;
use biblioteca as nv;
use controlador::avisos::Avisos;
use controlador::buses::gpio::{FuenteGpio, SinGpio};
use controlador::cargador::{Cargado, Modulos};
use controlador::catalogo::Cliente as Catalogo;
use controlador::familias::Comun;
use controlador::familias::impresion::{ControladorImpresion, Impresion};
use controlador::gestor::{Ajustes as AjustesGestor, Cambio, Clave, Gestor, Politica};
use controlador::{Causa, modulo};
use impresion_formatos::{Calidad, Duplex, Lenguaje, Opciones, Pagina, Papel, Pixel};
use nv::energia::{self, Oyente, REANUDADO, SUSPENDIENDO};
use nv::interfaz::{Paquete, TipoObjeto, modo_espera, senales};
use nv::sinc::Mutex;
use nv::{Canal, Error, Puerto, eprintln};
use red::cliente::Cliente as Red;

use crate::buscar;
use crate::documento::Documento;
use crate::equipos::{Camino, Equipos, Lector, puerta_de_red, puerta_de_usb};
use crate::escaner::{self, Ajustes, Fuente, Modo, escl, sane, wsd};
use crate::flujo::{hexadecimal, huella_de};
use crate::ipp;
use crate::local::Enlace;
use crate::lpd;
use crate::protocolo::{MAX_CUERPO, armar, numero, operacion, partir};
use crate::trabajos::{self, Cola, Encargo, Formato, Situacion};

const CLAVE_ENERGIA: u64 = 1;
const CONEXIONES: u64 = 1 << 16;
const BASE_GESTOR: u64 = 1 << 40;
const MAX_CONEXIONES: usize = 64;
/// Escaneos acabados cuyas páginas se guardan.
const ESCANEOS: usize = 4;
const MAX_PAGINAS_GUARDADAS: usize = 768 << 20;
/// Una impresora USB que se retira se vuelve a pedir cada 2 s, 30 veces.
const REINTENTOS: Politica = Politica { primera_ms: 2_000, maxima_ms: 2_000, intentos: 30, desde_el_inicio: false };

static MODULOS: Modulos = Modulos::nuevos();

const AYUDA: &str = "\
impresoras                      las impresoras conocidas
escaneres                       los escáneres conocidos
buscar                          buscar en la red (mDNS y WS-Discovery)
agregar <dirección> [nombre] [escaner]
                                ipp:// ipps:// lpd:// socket:// http:// https:// sane://
quitar <nombre>
predeterminada [nombre]
ajustar <nombre> [papel=] [color=si|no] [duplex=no|largo|corto] [calidad=borrador|normal|alta]
        [copias=] [lenguaje=auto|pwg|urf|pdf|ps2|ps3|pclxl|pcl5c|pcl5e|escp|escpos|zpl|epl] [huella=<sha256>|no]
estado [nombre]                 de un equipo o del servicio
imprimir <impresora|-> [formato=auto|texto|crudo|pixeles|<tipo MIME>] [las opciones de ajustar]
         [ancho= alto= ppp= pixel=gris|rgb] [titulo=…]
trabajos
cancelar <número>
escanear <escáner|-> [fuente=plana|alimentador|doble] [color=color|gris|bn] [ppp=] [vista_previa]
escaneo <número>
escaneos
detener <número de escaneo>
descartar <número de escaneo>
";

struct Pagina1 {
    tipo: String,
    datos: Documento,
}

struct Escaneo {
    id: u32,
    escaner: String,
    /// `None` mientras escanea.
    resultado: Option<Result<(), String>>,
    paginas: Vec<Pagina1>,
    cancelado: Arc<AtomicBool>,
}

impl Escaneo {
    fn linea(&self) -> String {
        let estado = match &self.resultado {
            None => String::from("escaneando"),
            Some(Ok(())) => String::from("terminado"),
            Some(Err(e)) => format!("fallado: {}", e),
        };
        format!("escaneo={} escáner={} páginas={} estado={}", self.id, self.escaner, self.paginas.len(), estado)
    }
}

#[derive(Default)]
struct Estado {
    equipos: Equipos,
    cola: Cola,
    escaneos: Vec<Escaneo>,
    ultimo_escaneo: u32,
    buscando: bool,
}

struct Compartido {
    estado: Mutex<Estado>,
    red: Option<Arc<Red>>,
}

/// A quién contestarle desde otro hilo.
struct Responder {
    canal: Canal,
    id: u32,
}

/// Recorta por un carácter entero lo que no cabe en una respuesta.
fn recortar(texto: &str) -> &str {
    let mut n = texto.len().min(MAX_CUERPO);
    while !texto.is_char_boundary(n) {
        n -= 1;
    }
    &texto[..n]
}

fn respuesta(r: Result<String, String>) -> Vec<u8> {
    match r {
        Ok(t) => armar(0, recortar(&t).as_bytes()),
        Err(t) => armar((-(Error::ArgumentoInvalido as i32)) as u32, recortar(&t).as_bytes()),
    }
}

impl Responder {
    fn dar(self, r: Result<String, String>) {
        // Si el cliente se fue, no queda a quién decírselo.
        let _ = self.canal.responder(self.id, &respuesta(r));
    }
}

fn en_hilo(nombre: &str, f: impl FnOnce() + Send + 'static) -> Result<(), String> {
    nv::hilo::lanzar(nombre, move || {
        f();
        0
    })
    .map(drop)
    .map_err(|e| format!("no se pudo crear un hilo: {} ({:?})", e.nombre(), e))
}

// --- Trabajo en hilos ----------------------------------------------------------------------

fn atender_cola(c: Arc<Compartido>, nombre: String) {
    loop {
        let (id, impresora, encargo) = {
            let mut e = c.estado.tomar();
            let siguiente = e.cola.trabajos.iter().position(|t| t.impresora == nombre && t.situacion == Situacion::EnCola);
            let impresora = e.equipos.impresoras.iter().find(|i| i.nombre == nombre).cloned();
            let (Some(k), Some(impresora)) = (siguiente, impresora) else {
                e.cola.atendidas.retain(|n| *n != nombre);
                return;
            };
            let t = &mut e.cola.trabajos[k];
            t.situacion = Situacion::Imprimiendo;
            let encargo = Encargo {
                titulo: t.titulo.clone(),
                formato: t.formato.clone(),
                opciones: t.opciones,
                documento: core::mem::take(&mut t.documento),
                cancelado: t.cancelado.clone(),
            };
            (t.id, impresora, encargo)
        };
        let mut avisar = |m: &str| {
            if let Ok(t) = c.estado.tomar().cola.trabajo(id) {
                t.mensaje = String::from(m);
            }
        };
        let resultado = trabajos::imprimir(&impresora, c.red.clone(), &encargo, &mut avisar);
        let cancelado = encargo.cancelado.load(Ordering::Acquire);
        if let Err(m) = &resultado
            && !cancelado
        {
            eprintln!("impresion: el trabajo {} en «{}» falló: {}", id, nombre, m);
        }
        let mut e = c.estado.tomar();
        if let Ok(t) = e.cola.trabajo(id) {
            t.mensaje = String::new();
            t.situacion = match resultado {
                Ok(()) => Situacion::Terminado,
                Err(_) if cancelado => Situacion::Cancelado,
                Err(m) => Situacion::Fallado(m),
            };
        }
    }
}

fn buscar_en_la_red(c: &Compartido) -> Result<String, String> {
    let red = c.red.as_deref().ok_or_else(|| String::from("el servicio no tiene conexión con la red"))?;
    {
        let mut e = c.estado.tomar();
        if e.buscando {
            return Err(String::from("ya hay una búsqueda en curso"));
        }
        e.buscando = true;
    }
    let (hallados, notas) = buscar::buscar(red);
    // Los servidores SANE agregados a mano no se anuncian.
    let cuantos = hallados.len();
    let mut e = c.estado.tomar();
    e.buscando = false;
    e.equipos.poner_hallados(hallados);
    let mut texto = format!("{} servicios hallados\n", cuantos);
    for n in notas {
        texto.push_str(&n);
        texto.push('\n');
    }
    texto.push_str(&listar_impresoras(&e));
    texto.push_str(&listar_escaneres(&e));
    Ok(texto)
}

fn listar_impresoras(e: &Estado) -> String {
    if e.equipos.impresoras.is_empty() {
        return String::from("no hay impresoras (enchufe una, «buscar» en la red o «agregar» su dirección)\n");
    }
    let predeterminada = e.equipos.predeterminada();
    let mut s = String::new();
    for i in &e.equipos.impresoras {
        s.push_str(&format!(
            "impresora={} origen={} camino={} modelo={}{}\n",
            i.nombre,
            i.origen.nombre(),
            i.camino.texto(),
            i.modelo,
            if predeterminada == Some(i.nombre.as_str()) { " (predeterminada)" } else { "" }
        ));
    }
    s
}

fn listar_escaneres(e: &Estado) -> String {
    let mut s = String::new();
    for x in &e.equipos.escaneres {
        let camino = match &x.lector {
            Lector::Escl(u) | Lector::Wsd(u) | Lector::Sane(u) => u.texto(),
            Lector::EsclUsb(_) => String::from("eSCL sobre USB"),
        };
        s.push_str(&format!("escáner={} origen={} camino={} modelo={}\n", x.nombre, x.origen.nombre(), camino, x.modelo));
    }
    s
}

fn estado_de_impresora(c: &Compartido, nombre: &str) -> Result<String, String> {
    let i = c.estado.tomar().equipos.impresora(nombre)?.clone();
    let mut s = format!("impresora={} camino={}\n", i.nombre, i.camino.texto());
    match &i.camino {
        Camino::Ipp(uri) => s.push_str(&ipp::consultar(&puerta_de_red(c.red.clone(), uri, i.huella))?.texto),
        Camino::Usb { http, .. } if !http.is_empty() => s.push_str(&ipp::consultar(&puerta_de_usb(http, "/ipp/print"))?.texto),
        Camino::Usb { crudo, .. } => {
            let enlace = crudo.as_ref().ok_or_else(|| String::from("la impresora se desconectó"))?;
            s.push_str(&enlace.describir());
            s.push('\n');
            match enlace.con(|x| x.estado_puerto())? {
                Ok(p) => s.push_str(&format!(
                    "papel: {}\nseleccionada: {}\nerror: {}\n",
                    if p.sin_papel { "falta" } else { "hay" },
                    if p.seleccionada { "sí" } else { "no" },
                    if p.error { "sí" } else { "no" }
                )),
                Err(f) => s.push_str(&format!("estado del puerto: {}\n", f)),
            }
            let l: Vec<&str> = i.lenguajes.iter().map(|l| l.nombre()).collect();
            s.push_str(&format!("lenguajes: {}\n", l.join(" ")));
        }
        Camino::Lpd(uri) => {
            let red = c.red.as_deref().ok_or_else(|| String::from("el servicio no tiene conexión con la red"))?;
            s.push_str(&lpd::estado(red, uri)?);
        }
        Camino::Tubo(_) => s.push_str("el puerto 9100 no informa del estado de la impresora\n"),
    }
    Ok(s)
}

fn estado_de_escaner(c: &Compartido, nombre: &str) -> Result<String, String> {
    let x = c.estado.tomar().equipos.escaner(nombre)?.clone();
    let red = || c.red.as_deref().ok_or_else(|| String::from("el servicio no tiene conexión con la red"));
    let http = |puerta: ipp::Puerta| -> Result<String, String> {
        let k = escl::capacidades(&puerta)?;
        Ok(format!("modelo: {}\n{}{}", k.modelo, escl::estado(&puerta)?, escaner::describir_entradas(&k.entradas, 300)))
    };
    let mut s = format!("escáner={}\n", x.nombre);
    s.push_str(&match &x.lector {
        Lector::Escl(u) => http(puerta_de_red(c.red.clone(), u, x.huella))?,
        Lector::EsclUsb(canales) => http(puerta_de_usb(canales, "/eSCL"))?,
        Lector::Wsd(u) => {
            let puerta = puerta_de_red(c.red.clone(), u, x.huella);
            let k = wsd::capacidades(&puerta)?;
            format!("{}{}", wsd::estado(&puerta)?, escaner::describir_entradas(&k.entradas, 1000))
        }
        Lector::Sane(u) => sane::describir(red()?, u)?,
    });
    Ok(s)
}

fn escanear(c: &Compartido, id: u32, lector: Lector, huella: Option<[u8; 32]>, ajustes: Ajustes, cancelado: &AtomicBool) {
    let mut entregar = |tipo: &str, datos: Documento| -> Result<(), String> {
        let mut e = c.estado.tomar();
        let guardado: usize = e.escaneos.iter().flat_map(|x| &x.paginas).map(|p| p.datos.largo()).sum();
        if guardado.saturating_add(datos.largo()) > MAX_PAGINAS_GUARDADAS {
            return Err(String::from("las páginas guardadas ya ocupan demasiado: descarte algún escaneo"));
        }
        let x = e.escaneos.iter_mut().find(|x| x.id == id).ok_or_else(|| String::from("el escaneo se descartó"))?;
        x.paginas.push(Pagina1 { tipo: String::from(tipo), datos });
        Ok(())
    };
    let resultado = match &lector {
        Lector::Escl(u) => escl::escanear(&puerta_de_red(c.red.clone(), u, huella), &ajustes, cancelado, &mut entregar),
        Lector::EsclUsb(canales) => escl::escanear(&puerta_de_usb(canales, "/eSCL"), &ajustes, cancelado, &mut entregar),
        Lector::Wsd(u) => wsd::escanear(&puerta_de_red(c.red.clone(), u, huella), &ajustes, cancelado, &mut entregar),
        Lector::Sane(u) => match c.red.as_deref() {
            Some(red) => sane::escanear(red, u, &ajustes, cancelado, &mut entregar),
            None => Err(String::from("el servicio no tiene conexión con la red")),
        },
    };
    if let Err(m) = &resultado
        && !cancelado.load(Ordering::Acquire)
    {
        eprintln!("impresion: el escaneo {} falló: {}", id, m);
    }
    if let Some(x) = c.estado.tomar().escaneos.iter_mut().find(|x| x.id == id) {
        x.resultado = Some(resultado);
    }
}

/// Mira si el aparato USB de unos canales HTTP también escanea.
fn probar_escaner_usb(c: &Compartido, aparato: &str, canales: Vec<Arc<Enlace>>) {
    match escl::capacidades(&puerta_de_usb(&canales, "/eSCL")) {
        Ok(k) => c.estado.tomar().equipos.poner_escaner_usb(aparato, &k.modelo, canales),
        // Lo normal en una impresora sin escáner: queda en el diario.
        Err(e) => nv::println!("impresion: {} no ofrece escáner eSCL: {}", aparato, e),
    }
}

// --- Órdenes -------------------------------------------------------------------------------

/// Las parejas `clave=valor` y las palabras sueltas; `titulo=` se lleva el resto.
fn argumentos(resto: &str) -> (Vec<&str>, Vec<(&str, &str)>) {
    let (mut sueltas, mut pares) = (Vec::new(), Vec::new());
    let mut texto = resto.trim_start();
    while !texto.is_empty() {
        if let Some(t) = texto.strip_prefix("titulo=") {
            pares.push(("titulo", t.trim_end()));
            break;
        }
        let fin = texto.find(char::is_whitespace).unwrap_or(texto.len());
        let (palabra, cola) = texto.split_at(fin);
        match palabra.split_once('=') {
            Some((k, v)) => pares.push((k, v)),
            None => sueltas.push(palabra),
        }
        texto = cola.trim_start();
    }
    (sueltas, pares)
}

fn si_no(valor: &str) -> Result<bool, String> {
    match valor {
        "si" | "sí" => Ok(true),
        "no" => Ok(false),
        _ => Err(format!("«{}» no es si ni no", valor)),
    }
}

/// Aplica una opción de impresión; `false` si la clave no es de ellas.
fn opcion(o: &mut Opciones, clave: &str, valor: &str) -> Result<bool, String> {
    match clave {
        "papel" => o.papel = Papel::de_nombre(valor).ok_or_else(|| format!("no hay un papel «{}»", valor))?,
        "color" => o.color = si_no(valor)?,
        "duplex" => {
            o.duplex = match valor {
                "no" => Duplex::Una,
                "largo" => Duplex::BordeLargo,
                "corto" => Duplex::BordeCorto,
                _ => return Err(format!("duplex=no, largo o corto, no «{}»", valor)),
            }
        }
        "calidad" => {
            o.calidad = match valor {
                "borrador" => Calidad::Borrador,
                "normal" => Calidad::Normal,
                "alta" => Calidad::Alta,
                _ => return Err(format!("calidad=borrador, normal o alta, no «{}»", valor)),
            }
        }
        "copias" => {
            o.copias = valor.parse().ok().filter(|n| (1..=999).contains(n)).ok_or_else(|| format!("copias=1 a 999, no «{}»", valor))?;
        }
        _ => return Ok(false),
    }
    Ok(true)
}

fn ajustar(e: &mut Estado, resto: &str) -> Result<String, String> {
    let (sueltas, pares) = argumentos(resto);
    let nombre = *sueltas.first().ok_or_else(|| String::from("ajustar <nombre> clave=valor…"))?;
    let huella = |v: &str| -> Result<Option<[u8; 32]>, String> {
        if v == "no" {
            Ok(None)
        } else {
            huella_de(v).map(Some).ok_or_else(|| String::from("la huella son 64 cifras hexadecimales (o «no»)"))
        }
    };
    if let Some(x) = e.equipos.escaneres.iter_mut().find(|x| x.nombre == nombre) {
        for (k, v) in pares {
            match k {
                "huella" => x.huella = huella(v)?,
                _ => return Err(format!("un escáner no tiene la opción «{}»", k)),
            }
        }
        return Ok(match x.huella {
            Some(h) => format!("{}: huella={}", nombre, hexadecimal(&h)),
            None => format!("{}: sin huella fijada", nombre),
        });
    }
    let i = e.equipos.impresoras.iter_mut().find(|i| i.nombre == nombre).ok_or_else(|| format!("no hay ningún equipo «{}»", nombre))?;
    // Se aplica todo o nada.
    let mut nueva = i.clone();
    for (k, v) in pares {
        match k {
            "huella" => nueva.huella = huella(v)?,
            "lenguaje" => {
                nueva.lenguaje = match v {
                    "auto" => None,
                    v => Some(Lenguaje::de_nombre(v).ok_or_else(|| format!("no hay un lenguaje «{}»", v))?),
                }
            }
            k => {
                if !opcion(&mut nueva.defecto, k, v)? {
                    return Err(format!("no hay una opción «{}»", k));
                }
            }
        }
    }
    *i = nueva;
    let o = i.defecto;
    Ok(format!(
        "{}: papel={} color={} copias={} lenguaje={}",
        nombre,
        o.papel.nombre(),
        if o.color { "si" } else { "no" },
        o.copias(),
        i.lenguaje.map_or("auto", Lenguaje::nombre)
    ))
}

fn abrir_trabajo(e: &mut Estado, resto: &str, de: u64) -> Result<String, String> {
    let (sueltas, pares) = argumentos(resto);
    let nombre = *sueltas.first().ok_or_else(|| String::from("imprimir <impresora|-> opciones…"))?;
    let impresora = e.equipos.impresora(nombre)?;
    let (destino, mut opciones) = (impresora.nombre.clone(), impresora.defecto);
    let (mut formato, mut titulo) = ("auto", "documento");
    let (mut ancho, mut alto, mut ppp, mut pixel) = (0u32, 0u32, 0u32, Pixel::Rgb8);
    for (k, v) in pares {
        let entero = || v.parse::<u32>().map_err(|_| format!("{}= pide un número, no «{}»", k, v));
        match k {
            "formato" => formato = v,
            "titulo" => titulo = v,
            "ancho" => ancho = entero()?,
            "alto" => alto = entero()?,
            "ppp" => ppp = entero()?,
            "pixel" => {
                pixel = match v {
                    "gris" => Pixel::Gris8,
                    "rgb" => Pixel::Rgb8,
                    _ => return Err(format!("pixel=gris o rgb, no «{}»", v)),
                }
            }
            k => {
                if !opcion(&mut opciones, k, v)? {
                    return Err(format!("no hay una opción «{}»", k));
                }
            }
        }
    }
    let formato = match formato {
        "auto" => Formato::Auto,
        "texto" => Formato::Texto,
        "crudo" => Formato::Crudo,
        "pixeles" => {
            let pagina = Pagina { ancho, alto, ppp, pixel };
            pagina.comprobar().map_err(|x| format!("{} (ancho=, alto= y ppp=)", x))?;
            Formato::Pixeles(pagina)
        }
        t if t.contains('/') => Formato::Tipo(t.to_string()),
        t => return Err(format!("no hay un formato «{}»", t)),
    };
    let id = e.cola.nuevo(&destino, titulo, formato, opciones, de)?;
    Ok(format!("trabajo={} impresora={}", id, destino))
}

fn ajustes_de_escaneo(pares: &[(&str, &str)], sueltas: &[&str]) -> Result<Ajustes, String> {
    let mut a = Ajustes::default();
    for &(k, v) in pares {
        match k {
            "fuente" => {
                a.fuente = match v {
                    "plana" => Fuente::Plana,
                    "alimentador" => Fuente::Alimentador,
                    "doble" | "alimentador-doble" => Fuente::AlimentadorDoble,
                    _ => return Err(format!("fuente=plana, alimentador o doble, no «{}»", v)),
                }
            }
            "color" => {
                a.modo = match v {
                    "color" => Modo::Color,
                    "gris" => Modo::Gris,
                    "bn" => Modo::BlancoNegro,
                    _ => return Err(format!("color=color, gris o bn, no «{}»", v)),
                }
            }
            "ppp" => a.ppp = v.parse().ok().filter(|n| (25..=19200).contains(n)).ok_or_else(|| format!("ppp=25 a 19200, no «{}»", v))?,
            _ => return Err(format!("no hay una opción «{}»", k)),
        }
    }
    a.vista_previa = sueltas.contains(&"vista_previa");
    Ok(a)
}

fn empezar_escaneo(c: &Arc<Compartido>, resto: &str) -> Result<String, String> {
    let (sueltas, pares) = argumentos(resto);
    let nombre = *sueltas.first().ok_or_else(|| String::from("escanear <escáner|-> opciones…"))?;
    let ajustes = ajustes_de_escaneo(&pares, &sueltas[1..])?;
    let (id, lector, huella, cancelado) = {
        let mut e = c.estado.tomar();
        let x = e.equipos.escaner(nombre)?;
        let (escaner, lector, huella) = (x.nombre.clone(), x.lector.clone(), x.huella);
        if e.escaneos.iter().any(|s| s.escaner == escaner && s.resultado.is_none()) {
            return Err(format!("«{}» ya está escaneando", escaner));
        }
        // Los acabados más viejos dejan sitio.
        while e.escaneos.len() >= ESCANEOS {
            let Some(k) = e.escaneos.iter().position(|s| s.resultado.is_some()) else {
                return Err(String::from("hay demasiados escaneos a la vez"));
            };
            e.escaneos.remove(k);
        }
        e.ultimo_escaneo = e.ultimo_escaneo.wrapping_add(1).max(1);
        let id = e.ultimo_escaneo;
        let cancelado = Arc::new(AtomicBool::new(false));
        e.escaneos.push(Escaneo { id, escaner, resultado: None, paginas: Vec::new(), cancelado: cancelado.clone() });
        (id, lector, huella, cancelado)
    };
    let compartido = c.clone();
    if let Err(m) = en_hilo("escaneo", move || escanear(&compartido, id, lector, huella, ajustes, &cancelado)) {
        c.estado.tomar().escaneos.retain(|s| s.id != id);
        return Err(m);
    }
    Ok(format!("escaneo={}", id))
}

fn detalle_de_escaneo(e: &Estado, id: u32) -> Result<String, String> {
    let x = e.escaneos.iter().find(|x| x.id == id).ok_or_else(|| format!("no hay ningún escaneo {}", id))?;
    let mut s = x.linea();
    s.push('\n');
    for (k, p) in x.paginas.iter().enumerate() {
        s.push_str(&format!("pagina={} tipo={} bytes={}\n", k, p.tipo, p.datos.largo()));
    }
    Ok(s)
}

// --- El bucle ------------------------------------------------------------------------------

struct Servicio {
    puerto: Puerto,
    energia: Option<Oyente>,
    gestor: Gestor<Impresion>,
    enlaces: Vec<Arc<Enlace>>,
    conexiones: Vec<(u64, Canal)>,
    siguiente: u64,
    compartido: Arc<Compartido>,
}

/// Corre el servicio en el hilo que lo llama. Sin `administrador` o sin `catalogo`
/// no hay impresoras USB; sin `red`, ni impresoras ni escáneres de red. Solo vuelve
/// si no puede seguir.
pub fn servir(canal: Canal, administrador: Option<Canal>, catalogo: Option<Arc<Catalogo>>, red: Option<Canal>) -> i64 {
    let puerto = match Puerto::crear() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("impresion: PuertoCrear: {} ({:?})", e.nombre(), e);
            return -(e as i64);
        }
    };
    let administrador = administrador.map(Administrador::nuevo);
    let ajustes = AjustesGestor {
        servicio: "impresion",
        que: "impresoras",
        base: BASE_GESTOR,
        politica: REINTENTOS,
        gpio: Arc::new(SinGpio) as Arc<dyn FuenteGpio>,
        vecino_propio: None,
        entregar: None,
    };
    let gestor = match Gestor::nuevo(ajustes, &puerto, administrador, catalogo, &MODULOS) {
        Ok(g) => g,
        Err(e) => {
            eprintln!("impresion: no se pudo preparar el manejo de módulos: {} ({:?})", e.nombre(), e);
            return -(e as i64);
        }
    };
    let energia = energia::oyente("impresion")
        .and_then(|o| {
            puerto.observar(o.evento(), CLAVE_ENERGIA, senales::SENALADO, modo_espera::NIVEL)?;
            Ok(o)
        })
        .inspect_err(|e| eprintln!("impresion: sin los eventos de energía: {} ({:?})", e.nombre(), e))
        .ok();
    let compartido = Arc::new(Compartido { estado: Mutex::new(Estado::default()), red: red.map(|c| Arc::new(Red::nuevo(c))) });
    let mut s = Servicio { puerto, energia, gestor, enlaces: Vec::new(), conexiones: Vec::new(), siguiente: CONEXIONES, compartido };
    if let Err(e) = s.conectar(canal) {
        eprintln!("impresion: no se pudo observar su canal: {} ({:?})", e.nombre(), e);
        return -(e as i64);
    }
    let cambios = s.gestor.descubrir();
    s.aplicar(cambios);
    if s.compartido.red.is_some() {
        let c = s.compartido.clone();
        // La primera búsqueda, sin que nadie la espere.
        if let Err(m) = en_hilo("buscar", move || {
            if let Err(e) = buscar_en_la_red(&c) {
                nv::println!("impresion: {}", e);
            }
        }) {
            eprintln!("impresion: {}", m);
        }
    }
    s.bucle()
}

impl Servicio {
    fn conectar(&mut self, canal: Canal) -> Result<(), Error> {
        if self.conexiones.len() >= MAX_CONEXIONES {
            return Err(Error::SinMemoria);
        }
        let clave = self.siguiente;
        self.puerto.observar(&canal, clave, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL)?;
        self.siguiente += 1;
        self.conexiones.push((clave, canal));
        Ok(())
    }

    fn bucle(&mut self) -> i64 {
        loop {
            let plazo = self.gestor.proximo_plazo();
            match self.puerto.esperar_varios(64, plazo) {
                Ok(paquetes) => {
                    for p in &paquetes {
                        self.atender(p);
                    }
                }
                Err(Error::Interrumpido | Error::PlazoVencido) => {}
                Err(e) => {
                    eprintln!("impresion: PuertoEsperar falló: {} ({:?}); el servicio termina", e.nombre(), e);
                    return -(e as i64);
                }
            }
            if self.gestor.proximo_plazo() <= nv::tiempo::monotonico() {
                let cambios = self.gestor.vencer();
                self.aplicar(cambios);
            }
        }
    }

    fn atender(&mut self, p: &Paquete) {
        match self.gestor.clave(p.clave) {
            Clave::Aviso { id, numero } => self.atender_modulo(id, numero, p),
            Clave::Propia => {
                let cambios = self.gestor.atender(p.clave);
                self.aplicar(cambios);
            }
            Clave::Ajena if p.clave == CLAVE_ENERGIA => self.atender_energia(),
            Clave::Ajena => self.atender_conexion(p.clave),
        }
    }

    fn aplicar(&mut self, cambios: Vec<Cambio<Impresion>>) {
        for c in cambios {
            match c {
                Cambio::Nuevo(n) => {
                    let nombre = format!("impresora{}", n.id);
                    let mas = self.gestor.adoptar(&n, &nombre);
                    self.aplicar(mas);
                }
                Cambio::Arrancado { id, controlador, notas } => self.poner(id, controlador, notas),
                Cambio::Soltar { id } => {
                    self.quitar(id);
                    let nota = self.gestor.soltado(id);
                    self.aplicar(nota.into_iter().collect());
                }
                Cambio::Quitado { id } => self.quitar(id),
                Cambio::Nota { id: _, texto } => eprintln!("impresion: {}", texto),
            }
        }
    }

    fn poner(&mut self, id: u32, controlador: Cargado<Impresion>, notas: Vec<String>) {
        for n in notas {
            nv::println!("impresion: {}", n);
        }
        let enlace = Arc::new(Enlace::nuevo(id, controlador));
        let info = enlace.informacion.clone();
        let puesta = self.compartido.estado.tomar().equipos.agregar_usb(enlace.clone());
        self.enlaces.push(enlace);
        match puesta {
            Ok((nombre, canales)) => {
                nv::println!("impresion: {} {} conectada como «{}»", info.fabricante, info.modelo, nombre);
                if let Some(canales) = canales {
                    let c = self.compartido.clone();
                    if let Err(m) = en_hilo("escaner-usb", move || probar_escaner_usb(&c, &info.aparato, canales)) {
                        eprintln!("impresion: {}", m);
                    }
                }
            }
            Err(m) => eprintln!("impresion: {}", m),
        }
    }

    /// El aparato de `id` se va: se suelta su controlador y sus equipos.
    fn quitar(&mut self, id: u32) {
        let Some(k) = self.enlaces.iter().position(|e| e.gestion == id) else { return };
        let enlace = self.enlaces.remove(k);
        // Soltarlo devuelve el aparato.
        drop(enlace.soltar());
        let mut e = self.compartido.estado.tomar();
        let e = &mut *e;
        e.equipos.quitar_usb(id);
        let equipos = &e.equipos;
        e.cola.huerfanos(|n| equipos.impresoras.iter().any(|i| i.nombre == n));
    }

    fn retirar(&mut self, id: u32) {
        self.quitar(id);
        let nota = self.gestor.soltado(id);
        self.aplicar(nota.into_iter().collect());
    }

    fn atender_modulo(&mut self, id: u32, numero: u32, p: &Paquete) {
        let Some(enlace) = self.enlaces.iter().find(|e| e.gestion == id).cloned() else { return };
        let resultado = enlace.con(|c| c.atender(numero, p));
        enlace.despertar();
        if let Ok(Err(f)) = resultado {
            if f.causa == Causa::Ausente {
                self.retirar(id);
            } else {
                eprintln!("impresion: {} {}: {}", enlace.informacion.fabricante, enlace.informacion.modelo, f);
            }
        }
    }

    fn atender_energia(&mut self) {
        let Some(o) = &self.energia else { return };
        let mascara = o.leer();
        if mascara & SUSPENDIENDO != 0 {
            self.gestor.dormir();
            for e in &self.enlaces {
                if let Ok(notas) = e.con(|c| c.suspender()) {
                    for n in notas {
                        nv::println!("impresion: antes de dormir: {}", n);
                    }
                }
            }
            self.gestor.dormidos();
            o.confirmar();
        }
        let Some(o) = &self.energia else { return };
        if mascara & REANUDADO != 0 {
            self.gestor.despertar();
            let mut perdidas = Vec::new();
            for e in &self.enlaces {
                match e.con(|c| c.reanudar()) {
                    Ok(Ok(r)) => o.anotar_reanudado(r.retomado, false),
                    Ok(Err(f)) => {
                        eprintln!("impresion: no se pudo reanudar {}: {}", e.informacion.modelo, f);
                        o.anotar_reanudado(false, true);
                        perdidas.push(e.gestion);
                    }
                    Err(_) => {}
                }
                e.despertar();
            }
            for id in perdidas {
                self.retirar(id);
            }
        }
    }

    fn cerrar_conexion(&mut self, clave: u64) {
        let _ = self.puerto.cancelar_espera(clave);
        self.conexiones.retain(|(c, _)| *c != clave);
        self.compartido.estado.tomar().cola.abandonar(clave);
    }

    fn atender_conexion(&mut self, clave: u64) {
        // Por tandas: un documento largo no deja esperando a los módulos.
        for _ in 0..32 {
            let Some(i) = self.conexiones.iter().position(|(c, _)| *c == clave) else { return };
            let mut p = match self.conexiones[i].1.leer_peticion() {
                Ok(p) => p,
                Err(Error::DebeEsperar) => return,
                Err(Error::FormatoInvalido | Error::Interrumpido) => continue,
                Err(e) => {
                    if e != Error::ParCerrado {
                        eprintln!("impresion: no se pudo leer una petición: {} ({:?}); se cierra esa conexión", e.nombre(), e);
                    }
                    return self.cerrar_conexion(clave);
                }
            };
            let id = p.id;
            let resultado: Option<Vec<u8>> = match partir(&p.datos) {
                Some((operacion::CONECTAR, _)) => Some(respuesta(match p.manijas.pop() {
                    Some(m) if m.tipo == Some(TipoObjeto::Canal) => self
                        .conectar(Canal::desde_manija(m.manija))
                        .map(|()| String::new())
                        .map_err(|e| format!("no se pudo abrir otra conexión: {}", e.nombre())),
                    _ => Err(String::from("CONECTAR pide un canal")),
                })),
                Some((operacion::ORDEN, linea)) => {
                    let linea = String::from_utf8_lossy(linea).into_owned();
                    self.orden(i, clave, id, &linea).map(respuesta)
                }
                Some((operacion::DATOS, cuerpo)) => Some(respuesta(match numero(cuerpo) {
                    Some((trabajo, datos)) => self.compartido.estado.tomar().cola.datos(trabajo, clave, datos).map(|()| String::new()),
                    None => Err(String::from("DATOS sin número de trabajo")),
                })),
                Some((operacion::FIN, cuerpo)) => Some(respuesta(match numero(cuerpo) {
                    Some((trabajo, _)) => self.completar(trabajo, clave),
                    None => Err(String::from("FIN sin número de trabajo")),
                })),
                Some((operacion::LEER, cuerpo)) => Some(self.leer_pagina(cuerpo)),
                _ => Some(respuesta(Err(String::from("operación desconocida")))),
            };
            if let Some(r) = resultado
                && let Some((_, canal)) = self.conexiones.iter().find(|(c, _)| *c == clave)
            {
                // Si ya cerró, la próxima lectura lo dice.
                let _ = canal.responder(id, &r);
            }
        }
    }

    fn completar(&mut self, trabajo: u32, de: u64) -> Result<String, String> {
        let mut e = self.compartido.estado.tomar();
        let impresora = e.cola.completar(trabajo, de)?;
        if !e.cola.atendidas.contains(&impresora) {
            e.cola.atendidas.push(impresora.clone());
            let c = self.compartido.clone();
            let nombre = impresora.clone();
            if let Err(m) = en_hilo("imprimir", move || atender_cola(c, nombre)) {
                e.cola.atendidas.retain(|n| *n != impresora);
                if let Ok(t) = e.cola.trabajo(trabajo) {
                    t.situacion = Situacion::Fallado(m.clone());
                    t.documento = Documento::default();
                }
                return Err(m);
            }
        }
        Ok(format!("trabajo={} en cola", trabajo))
    }

    fn leer_pagina(&self, cuerpo: &[u8]) -> Vec<u8> {
        let pedido = numero(cuerpo).and_then(|(id, r)| {
            let (pagina, r) = numero(r)?;
            Some((id, pagina, u64::from_le_bytes(*r.first_chunk::<8>()?)))
        });
        let Some((id, pagina, desde)) = pedido else {
            return respuesta(Err(String::from("LEER mal formado")));
        };
        let e = self.compartido.estado.tomar();
        let hallada = e.escaneos.iter().find(|x| x.id == id).and_then(|x| x.paginas.get(pagina as usize));
        let Some(p) = hallada else {
            return respuesta(Err(format!("el escaneo {} no tiene la página {}", id, pagina)));
        };
        let mut trozo = alloc::vec![0; MAX_CUERPO];
        let n = p.datos.copiar(usize::try_from(desde).unwrap_or(usize::MAX), &mut trozo);
        armar(0, &trozo[..n])
    }

    /// Contesta una orden; `None` si la contestará un hilo.
    fn orden(&mut self, conexion: usize, clave: u64, id: u32, linea: &str) -> Option<Result<String, String>> {
        let linea = linea.trim();
        let (verbo, resto) = linea.split_once(char::is_whitespace).unwrap_or((linea, ""));
        let resto = resto.trim();
        let lenta = match verbo {
            "buscar" => true,
            "estado" => !resto.is_empty(),
            _ => false,
        };
        if lenta {
            let responder = match self.conexiones[conexion].1.duplicar_igual() {
                Ok(m) => Responder { canal: Canal::desde_manija(m), id },
                Err(e) => return Some(Err(format!("no se pudo atender: {}", e.nombre()))),
            };
            let c = self.compartido.clone();
            let (verbo, nombre) = (verbo.to_string(), resto.to_string());
            let hilo = en_hilo("orden", move || {
                let r = if verbo == "buscar" {
                    buscar_en_la_red(&c)
                } else {
                    let es_escaner = c.estado.tomar().equipos.escaneres.iter().any(|x| x.nombre == nombre);
                    if es_escaner { estado_de_escaner(&c, &nombre) } else { estado_de_impresora(&c, &nombre) }
                };
                responder.dar(r);
            });
            return hilo.err().map(Err);
        }
        Some(self.orden_corta(verbo, resto, clave))
    }

    fn orden_corta(&mut self, verbo: &str, resto: &str, clave: u64) -> Result<String, String> {
        if verbo == "escanear" {
            return empezar_escaneo(&self.compartido, resto);
        }
        let mut e = self.compartido.estado.tomar();
        let numero = || resto.parse::<u32>().map_err(|_| format!("«{}» no es un número", resto));
        match verbo {
            "ayuda" | "" => Ok(String::from(AYUDA)),
            "impresoras" => Ok(listar_impresoras(&e)),
            "escaneres" | "escáneres" => {
                let s = listar_escaneres(&e);
                Ok(if s.is_empty() { String::from("no hay escáneres\n") } else { s })
            }
            "estado" => {
                let mut s = format!("impresoras: {}, escáneres: {}\n", e.equipos.impresoras.len(), e.equipos.escaneres.len());
                s.push_str(&format!("red: {}\n", if self.compartido.red.is_some() { "sí" } else { "no" }));
                drop(e);
                for x in &self.enlaces {
                    s.push_str(&x.describir());
                    s.push('\n');
                }
                Ok(s)
            }
            "agregar" => {
                let mut palabras = resto.split_whitespace();
                let direccion = palabras.next().ok_or_else(|| String::from("agregar <dirección> [nombre] [escaner]"))?;
                let mut nombre = None;
                let mut es_escaner = false;
                for p in palabras {
                    if p == "escaner" || p == "escáner" {
                        es_escaner = true;
                    } else {
                        nombre = Some(p);
                    }
                }
                e.equipos.agregar(direccion, nombre, es_escaner).map(|n| format!("agregado «{}»", n))
            }
            "quitar" => {
                e.equipos.quitar(resto)?;
                let e = &mut *e;
                let equipos = &e.equipos;
                e.cola.huerfanos(|n| equipos.impresoras.iter().any(|i| i.nombre == n));
                Ok(format!("quitado «{}»", resto))
            }
            "predeterminada" => {
                if resto.is_empty() {
                    return Ok(e.equipos.predeterminada().map_or_else(|| String::from("ninguna"), String::from));
                }
                let n = e.equipos.impresora(resto)?.nombre.clone();
                e.equipos.predeterminada = Some(n.clone());
                Ok(format!("predeterminada: {}", n))
            }
            "ajustar" => ajustar(&mut e, resto),
            "imprimir" => abrir_trabajo(&mut e, resto, clave),
            "trabajos" => {
                let s: Vec<String> = e.cola.trabajos.iter().rev().map(|t| t.linea()).collect();
                Ok(if s.is_empty() { String::from("no hay trabajos\n") } else { s.join("\n") })
            }
            "cancelar" => e.cola.cancelar(numero()?),
            "escaneo" => detalle_de_escaneo(&e, numero()?),
            "escaneos" => Ok(e.escaneos.iter().map(|x| x.linea() + "\n").collect()),
            "detener" => {
                let id = numero()?;
                let x = e.escaneos.iter().find(|x| x.id == id).ok_or_else(|| format!("no hay ningún escaneo {}", id))?;
                x.cancelado.store(true, Ordering::Release);
                Ok(format!("deteniendo el escaneo {}", id))
            }
            "descartar" => {
                let id = numero()?;
                let k = e.escaneos.iter().position(|x| x.id == id).ok_or_else(|| format!("no hay ningún escaneo {}", id))?;
                e.escaneos.remove(k).cancelado.store(true, Ordering::Release);
                Ok(format!("descartado el escaneo {}", id))
            }
            v => Err(format!("no hay una orden «{}»; pruebe «ayuda»", v)),
        }
    }
}
