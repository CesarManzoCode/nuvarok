//! Las órdenes del usuario y lo que se muestra.

use alloc::format;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::RefCell;

use modem::esim::{Cambio, Euicc};
use modem::sms;
use modem::{Apn, Autenticacion, Clase, ErrorModem, OpPin, Preferencia, R, Tecnologia, TipoIp};

use super::aparato::Aparato;
use super::nucleo::Nucleo;

const AYUDA: &str = "modem [modemN] <orden>:
  estado                        todo lo que se sabe
  pin P | puk PUK NUEVO | pin-cambiar VIEJO NUEVO | pin-exigir si|no P
  radio si|no
  operadores                    buscar redes (tarda minutos)
  operador auto|MCCMNC
  senal | bandas
  red gsm|umts|lte|5g…          qué tecnologías permitir
  red-bandas lte 3,7 nr 78      qué bandas permitir
  conectar [apn A] [usuario U] [clave C] [auth pap|chap] [tipo v4|v6|v4v6] [sesion N]
  desconectar [N]
  itinerancia si|no             datos fuera de la red propia (apagado)
  usado                         datos usados de cada conexión
  sms listar | sms enviar NUMERO TEXTO | sms borrar INDICE…
  esim eid | perfiles | habilitar ICCID | deshabilitar ICCID | borrar ICCID |
       apodar ICCID TEXTO | avisos | quitar-aviso N
  despertar si|no               que un SMS despierte al equipo
  fcc                           quitar el bloqueo de radio de fábrica
  reiniciar";

pub(crate) fn describir(aparatos: &mut [Aparato], nucleo: &Rc<RefCell<Nucleo>>) -> String {
    if aparatos.is_empty() {
        return String::from("no hay módems celulares");
    }
    aparatos.iter_mut().map(|a| estado(a, nucleo)).collect()
}

fn estado(a: &mut Aparato, nucleo: &Rc<RefCell<Nucleo>>) -> String {
    let (v, p) = a.identificador();
    let mut t = format!("{} ({:04x}:{:04x}, {}) {}\n", a.nombre, v, p, a.ubicacion, a.modelo());
    let i = a.identidad.clone();
    t += &format!("  {} {} {}\n  IMEI {} ICCID {} IMSI {} número {}\n", i.fabricante, i.modelo, i.revision, i.imei, i.iccid, i.imsi, i.numero);
    if let Some(p) = &mut a.principal {
        t += &format!("  protocolo {}{}\n", p.nombre(), if a.auxiliar.is_some() { " con AT auxiliar" } else { "" });
        match p.sim() {
            Ok(s) => t += &format!("  SIM: {}\n", s.texto()),
            Err(e) => t += &format!("  SIM: {}\n", e),
        }
        match p.radio(None) {
            Ok((f, e)) => t += &format!("  radio: interruptor {}, {}\n", si_no(f), if e { "encendida" } else { "apagada" }),
            Err(e) => t += &format!("  radio: {}\n", e),
        }
        match p.registro() {
            Ok(r) => t += &format!("  red: {} {} {} {}\n", r.estado.texto(), r.nombre, r.operador, r.tecnologia.texto()),
            Err(e) => t += &format!("  red: {}\n", e),
        }
        match p.senal() {
            Ok(s) => t += &format!("  señal: {}\n", s.texto()),
            Err(e) => t += &format!("  señal: {}\n", e),
        }
    }
    for d in &a.deseadas {
        let n = nucleo.borrow();
        let enlace = n.enlaces.iter().find(|e| e.sesion == d.sesion && e.modem == a.ubicacion);
        t += &format!(
            "  conexión {} apn «{}» {}: {}{}\n",
            d.sesion,
            d.apn.nombre,
            d.apn.tipo.texto(),
            if d.conectada { d.config.texto() } else { String::from("caída, se reintenta") },
            enlace.map_or(String::new(), |e| format!(" (interfaz de red {:?}, descartados {})", e.en_red(), e.descartados)),
        );
    }
    t += &format!("  itinerancia: {}; despertar: {}\n", si_no(a.itinerancia), si_no(a.despertar));
    for p in nucleo.borrow().partes.iter().filter(|p| p.ubicacion == a.ubicacion) {
        t += &format!("  -- {}\n{}\n", p.nombre, p.ctl.describir());
    }
    for l in a.diario.iter().rev().take(15).rev() {
        t += &format!("  · {}\n", l);
    }
    t
}

fn si_no(b: bool) -> &'static str {
    if b { "sí" } else { "no" }
}

fn leer_si_no(t: Option<&&str>) -> R<bool> {
    match t {
        Some(&"si" | &"sí") => Ok(true),
        Some(&"no") => Ok(false),
        _ => Err(falta("«si» o «no»")),
    }
}

fn falta(que: &str) -> ErrorModem {
    ErrorModem::nuevo(Clase::Argumento, format!("se esperaba {}", que))
}

fn dar<'a>(v: &[&'a str], n: usize, que: &str) -> R<&'a str> {
    v.get(n).copied().ok_or_else(|| falta(que))
}

fn tecnologia(t: &str) -> R<Tecnologia> {
    Ok(match t {
        "gsm" | "2g" => Tecnologia::Gsm,
        "umts" | "3g" => Tecnologia::Umts,
        "lte" | "4g" => Tecnologia::Lte,
        "5g" | "nr" => Tecnologia::Nr,
        "cdma" => Tecnologia::Cdma,
        _ => return Err(falta("gsm, umts, lte, 5g o cdma")),
    })
}

fn apn(v: &[&str]) -> R<(u8, Apn)> {
    let mut sesion = 0;
    let mut a = Apn::default();
    for par in v.chunks(2) {
        let valor = dar(par, 1, "un valor para cada opción")?;
        match par[0] {
            "apn" => a.nombre = valor.to_string(),
            "usuario" => a.usuario = valor.to_string(),
            "clave" => a.clave = valor.to_string(),
            "auth" => {
                a.autenticacion = match valor {
                    "pap" => Autenticacion::Pap,
                    "chap" => Autenticacion::Chap,
                    _ => Autenticacion::Ninguna,
                }
            }
            "tipo" => {
                a.tipo = match valor {
                    "v4" => TipoIp::V4,
                    "v6" => TipoIp::V6,
                    "v4v6" => TipoIp::V4V6,
                    _ => return Err(falta("v4, v6 o v4v6")),
                }
            }
            "sesion" => sesion = valor.parse().map_err(|_| falta("un número de sesión"))?,
            _ => return Err(falta("apn, usuario, clave, auth, tipo o sesion")),
        }
    }
    if a.autenticacion == Autenticacion::Ninguna && !a.usuario.is_empty() {
        a.autenticacion = Autenticacion::Chap;
    }
    Ok((sesion, a))
}

pub(crate) fn ejecutar(aparatos: &mut [Aparato], nucleo: &Rc<RefCell<Nucleo>>, linea: &str) -> String {
    let mut v: Vec<&str> = linea.split_whitespace().collect();
    let elegido = v.first().and_then(|n| aparatos.iter().position(|a| a.nombre == *n));
    if elegido.is_some() {
        v.remove(0);
    }
    let Some(&orden) = v.first() else { return String::from(AYUDA) };
    if orden == "ayuda" {
        return String::from(AYUDA);
    }
    if orden == "estado" && elegido.is_none() {
        return describir(aparatos, nucleo);
    }
    if elegido.is_none() && aparatos.len() > 1 {
        return String::from("hay varios módems: diga cuál («modem modem1 …»)");
    }
    let Some(a) = aparatos.get_mut(elegido.unwrap_or(0)) else { return String::from("no hay módems celulares") };
    match una(a, nucleo, orden, &v[1..]) {
        Ok(t) => t,
        Err(e) => format!("error: {}", e),
    }
}

fn una(a: &mut Aparato, nucleo: &Rc<RefCell<Nucleo>>, orden: &str, v: &[&str]) -> R<String> {
    let hecho = || Ok(String::from("hecho"));
    match orden {
        "estado" => Ok(estado(a, nucleo)),
        "pin" | "puk" | "pin-cambiar" | "pin-exigir" => {
            let op = match orden {
                "pin" => OpPin::Ingresar(dar(v, 0, "el PIN")?.to_string()),
                "puk" => OpPin::Desbloquear { puk: dar(v, 0, "el PUK")?.to_string(), nuevo: dar(v, 1, "el PIN nuevo")?.to_string() },
                "pin-cambiar" => OpPin::Cambiar { viejo: dar(v, 0, "el PIN")?.to_string(), nuevo: dar(v, 1, "el PIN nuevo")?.to_string() },
                _ => OpPin::Exigir { exigir: leer_si_no(v.first())?, pin: dar(v, 1, "el PIN")?.to_string() },
            };
            a.protocolo()?.pin(&op)?;
            hecho()
        }
        "radio" => {
            let encender = leer_si_no(v.first())?;
            let (f, e) = a.protocolo()?.radio(Some(encender))?;
            Ok(format!("interruptor {}, radio {}", si_no(f), if e { "encendida" } else { "apagada" }))
        }
        "operadores" => {
            let r = a.protocolo()?.buscar_redes();
            let redes = a.vigilar(r)?;
            Ok(redes
                .iter()
                .map(|r| {
                    let marca = if r.actual { " (actual)" } else if r.prohibida { " (prohibida)" } else { "" };
                    format!("{} {} {}{}\n", r.operador, r.nombre, r.tecnologia.texto(), marca)
                })
                .collect())
        }
        "operador" => {
            let o = dar(v, 0, "«auto» o el MCCMNC")?;
            a.protocolo()?.registrar((o != "auto").then_some(o))?;
            hecho()
        }
        "senal" => Ok(a.protocolo()?.senal()?.texto()),
        "bandas" => a.protocolo()?.bandas(),
        "red" => {
            let tecnologias = v.iter().map(|t| tecnologia(t)).collect::<R<Vec<_>>>()?;
            a.protocolo()?.preferir(&Preferencia { tecnologias, ..Preferencia::default() })?;
            hecho()
        }
        "red-bandas" => {
            let mut p = Preferencia::default();
            for par in v.chunks(2) {
                let lista = dar(par, 1, "las bandas separadas por comas")?
                    .split(',')
                    .map(|b| b.parse::<u16>().map_err(|_| falta("números de banda")))
                    .collect::<R<Vec<_>>>()?;
                match par[0] {
                    "lte" => p.bandas_lte = lista,
                    "nr" => p.bandas_nr = lista,
                    _ => return Err(falta("lte o nr")),
                }
            }
            a.protocolo()?.preferir(&p)?;
            hecho()
        }
        "conectar" => {
            let (sesion, apn) = apn(v)?;
            a.conectar(sesion, apn)
        }
        "desconectar" => {
            let sesion = v.first().map_or(Ok(0), |n| n.parse().map_err(|_| falta("un número de sesión")))?;
            a.desconectar(sesion);
            hecho()
        }
        "itinerancia" => {
            a.itinerancia = leer_si_no(v.first())?;
            hecho()
        }
        "despertar" => {
            a.despertar = leer_si_no(v.first())?;
            hecho()
        }
        "usado" => {
            let sesiones: Vec<u8> = a.deseadas.iter().filter(|d| d.conectada).map(|d| d.sesion).collect();
            let mut t = String::new();
            for s in sesiones {
                let u = a.protocolo()?.trafico(s)?;
                t += &format!("conexión {}: recibidos {} bytes, enviados {} bytes\n", s, u.rx_bytes, u.tx_bytes);
            }
            Ok(if t.is_empty() { String::from("no hay conexiones") } else { t })
        }
        "sms" => sms(a, v),
        "esim" => esim(a, v),
        "fcc" => a.desbloquear(),
        "reiniciar" => {
            a.reiniciar();
            Ok(a.diario.back().cloned().unwrap_or_default())
        }
        _ => Ok(String::from(AYUDA)),
    }
}

fn sms(a: &mut Aparato, v: &[&str]) -> R<String> {
    match dar(v, 0, "listar, enviar o borrar")? {
        "listar" => {
            let guardados = a.protocolo()?.sms_listar()?;
            let mut sueltos = Vec::new();
            let mut t = String::new();
            for g in guardados {
                match sms::leer(&g.pdu) {
                    Ok(m) => sueltos.push((g.indice, m)),
                    Err(e) => t += &format!("[{}] no se entiende: {}\n", g.indice, e),
                }
            }
            for (indices, m) in sms::unir(sueltos) {
                t += &format!("{:?} {} {}: {}\n", indices, m.numero, m.fecha, m.texto);
            }
            Ok(if t.is_empty() { String::from("no hay mensajes") } else { t })
        }
        "enviar" => {
            let numero = dar(v, 1, "el número")?;
            dar(v, 2, "el texto")?;
            let texto = v[2..].join(" ");
            let partes = sms::armar(numero, &texto, (nv_reloj() & 0xff) as u8)?;
            let n = partes.len();
            for p in partes {
                a.protocolo()?.sms_enviar(&p)?;
            }
            Ok(format!("enviado en {} mensaje(s)", n))
        }
        "borrar" => {
            dar(v, 1, "el índice")?;
            for i in &v[1..] {
                let i = i.trim_matches(|c| c == '[' || c == ']' || c == ',').parse().map_err(|_| falta("un índice"))?;
                a.protocolo()?.sms_borrar(i)?;
            }
            Ok(String::from("borrado"))
        }
        _ => Err(falta("listar, enviar o borrar")),
    }
}

/// Para que dos mensajes largos seguidos no compartan referencia.
fn nv_reloj() -> u64 {
    (biblioteca::tiempo::monotonico() / 1_000_000) as u64
}

fn esim(a: &mut Aparato, v: &[&str]) -> R<String> {
    let que = dar(v, 0, "eid, perfiles, habilitar, deshabilitar, borrar, apodar, avisos o quitar-aviso")?;
    let mut e = Euicc::abrir(a.protocolo()?)?;
    match que {
        "eid" => e.eid(),
        "perfiles" => Ok(e
            .perfiles()?
            .iter()
            .map(|p| {
                let clase = match p.clase {
                    0 => "de pruebas",
                    1 => "de aprovisionamiento",
                    _ => "operativo",
                };
                let estado = if p.habilitado { "habilitado" } else { "deshabilitado" };
                format!("{} {} «{}» {} {} ({})\n", p.iccid, estado, p.apodo, p.proveedor, p.nombre, clase)
            })
            .collect()),
        "habilitar" | "deshabilitar" | "borrar" => {
            let cambio = match que {
                "habilitar" => Cambio::Habilitar,
                "deshabilitar" => Cambio::Deshabilitar,
                _ => Cambio::Borrar,
            };
            e.cambiar(dar(v, 1, "el ICCID")?, cambio)?;
            Ok(String::from("hecho; el módem puede tardar en releer la tarjeta (o «modem reiniciar»)"))
        }
        "apodar" => {
            e.apodar(dar(v, 1, "el ICCID")?, &v.get(2..).unwrap_or_default().join(" "))?;
            Ok(String::from("hecho"))
        }
        "avisos" => Ok(e.avisos()?.iter().map(|a| format!("{} {} {}\n", a.numero, a.iccid, a.direccion)).collect()),
        "quitar-aviso" => {
            e.quitar_aviso(dar(v, 1, "el número del aviso")?.parse().map_err(|_| falta("un número"))?)?;
            Ok(String::from("hecho"))
        }
        _ => Err(falta("eid, perfiles, habilitar, deshabilitar, borrar, apodar, avisos o quitar-aviso")),
    }
}
