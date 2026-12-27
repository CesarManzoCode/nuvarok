//! Lectores de huella de Goodix que comparan en el chip. Paquetes por bulk con
//! cabecera de 8 bytes y CRC-32; cada orden recibe primero un acuse y después la
//! respuesta.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use controlador::familias::plataforma::{ControladorPlataforma, Plataforma, SucesoHuella};
use controlador::{Causa, Contexto, Fallo, Regla};
use lector_huella::{Donde, Enlace, Ficha, Guardada, Sensor, iniciar as iniciar_lector};

const SALIDA: u8 = 0x01;
const ENTRADA: u8 = 0x83;
const CABECERA: usize = 8;
/// El mayor paquete que manda el lector.
const LARGO_ENTRADA: usize = 2048;
const PLAZO_ACUSE: u32 = 2000;
const PLAZO_DATOS: u32 = 5000;
/// El acuse, como orden.
const ACUSE: u8 = 0xaa;

// Órdenes.
const INSCRIBIR: u8 = 0xa0;
const INSCRIBIR_INICIO: u8 = 0xa1;
const CAPTURAR: u8 = 0xa2;
const DUPLICADO: u8 = 0xa3;
const CONFIRMAR: u8 = 0xa4;
const IDENTIFICAR: u8 = 0xa5;
const LISTAR: u8 = 0xa6;
const BORRAR: u8 = 0xa7;
const MODO_DEDO: u8 = 0xb0;
const CONFIGURAR: u8 = 0xc0;
const VERSION: u8 = 0xd0;
const BOTON: u8 = 0xe0;

/// Desde aquí el resultado es un error.
const FALLO: u8 = 0x80;
const NO_EXISTE: u8 = 0x9c;
const SIN_LUGAR: u8 = 0x8f;
const PLAZO_LEVANTAR: u8 = 0xc7;
/// Tomas malas seguidas que se toleran.
const INTENTOS: u8 = 24;
/// Bytes del nombre que guarda el lector.
const LARGO_USUARIO: usize = 56;

/// La configuración del sensor; el byte 6 lleva las tomas de una inscripción.
const CONFIGURACION: [u8; 26] = [
    0x00, 0x00, 0x64, 0x50, 0x0f, 0x41, 0x08, 0x0a, 0x18, 0x00, 0x00, 0x23, 0x00, 0x00, 0x01, 0x01, 0x00, 0x01, 0x01, 0x01, 0x01,
    0x00, 0x01, 0x01, 0x05, 0x05,
];

fn crc8(datos: &[u8]) -> u8 {
    let mut c = 0u32;
    for &b in datos {
        c ^= u32::from(b) << 8;
        for _ in 0..8 {
            if c & 0x8000 != 0 {
                c ^= 0x1070 << 3;
            }
            c = c.wrapping_shl(1);
        }
    }
    !((c >> 8) as u8)
}

/// El CRC-32 de Ethernet.
fn crc32(datos: &[u8]) -> u32 {
    let mut c = u32::MAX;
    for &b in datos {
        c ^= u32::from(b);
        for _ in 0..8 {
            c = (c >> 1) ^ (0xedb8_8320 & 0u32.wrapping_sub(c & 1));
        }
    }
    !c
}

/// Lo que el lector guarda de un dedo: número de dedo, identificador de 32
/// bytes y nombre.
fn leer_plantilla(v: &[u8]) -> Option<Guardada> {
    let [0x43, _tipo, dedo, _, resto @ ..] = v else { return None };
    let (_cuenta, resto) = resto.split_at_checked(32)?;
    let (tid, resto) = resto.split_at_checked(32)?;
    let (&largo, resto) = resto.split_first()?;
    let usuario = resto.get(..usize::from(largo)).filter(|u| u.len() <= LARGO_USUARIO)?;
    let mut datos = vec![*dedo];
    datos.extend_from_slice(tid);
    datos.extend_from_slice(usuario);
    Some(Guardada { nombre: String::from_utf8_lossy(usuario).into_owned(), datos })
}

/// `[largo u16][plantilla]`, en la forma que piden confirmar y borrar.
fn escribir_plantilla(tid: &[u8], usuario: &[u8]) -> Vec<u8> {
    let largo = 70 + usuario.len() as u16;
    let mut v = largo.to_le_bytes().to_vec();
    v.extend_from_slice(&[0x43, 1, 1, 0]);
    v.extend_from_slice(&[0; 32]);
    v.extend_from_slice(tid);
    v.push(usuario.len() as u8);
    v.extend_from_slice(usuario);
    v.push(0);
    v
}

/// Un trozo con su largo delante, avanzando `v`.
fn tramo<'a>(v: &mut &'a [u8]) -> Option<&'a [u8]> {
    let (n, resto) = v.split_first_chunk::<2>()?;
    let (t, resto) = resto.split_at_checked(usize::from(u16::from_le_bytes(*n)))?;
    *v = resto;
    Some(t)
}

struct Goodix {
    secuencia: u8,
    /// Tomas que pide una inscripción.
    tomas: u8,
}

fn mal(que: &str) -> Fallo {
    Fallo::protocolo(format!("el lector Goodix contestó mal a {}", que))
}

impl Goodix {
    fn paquete(&mut self, orden: u8, sub: u8, datos: &[u8]) -> Vec<u8> {
        let mut p = vec![orden, sub, 0, self.secuencia];
        self.secuencia = self.secuencia.wrapping_add(1);
        p.extend_from_slice(&((datos.len() + 4) as u16).to_le_bytes());
        let c = crc8(&p);
        p.extend_from_slice(&[c, !c]);
        p.extend_from_slice(datos);
        let c = crc32(&p);
        p.extend_from_slice(&c.to_le_bytes());
        p
    }

    /// Un paquete recibido: su orden y su cuerpo, con los CRC comprobados.
    fn abrir(v: &[u8]) -> Result<(u8, &[u8]), Fallo> {
        let cabecera = v.first_chunk::<CABECERA>().ok_or_else(|| mal("una orden: cabecera corta"))?;
        let largo = usize::from(u16::from_le_bytes([cabecera[4], cabecera[5]]));
        let fin = largo.checked_sub(4).map(|n| CABECERA + n).ok_or_else(|| mal("una orden: largo imposible"))?;
        let cuerpo = v.get(CABECERA..fin).ok_or_else(|| mal("una orden: paquete cortado"))?;
        let crc = v.get(fin..fin + 4).ok_or_else(|| mal("una orden: sin CRC"))?;
        if crc != crc32(&v[..fin]).to_le_bytes() {
            return Err(mal("una orden: CRC equivocado"));
        }
        Ok((cabecera[0], cuerpo))
    }

    /// Manda una orden y devuelve el cuerpo de su respuesta. Con `dedo`, la
    /// respuesta espera sin plazo a que el dedo haga lo suyo.
    async fn pedir(&mut self, e: &Enlace, orden: u8, sub: u8, datos: &[u8], dedo: bool) -> Result<Vec<u8>, Fallo> {
        let p = self.paquete(orden, sub, datos);
        e.escribir(SALIDA, &p)?;
        let mut acusada = false;
        // Lo que sobró de una orden cancelada se descarta.
        for _ in 0..16 {
            let plazo = match () {
                () if !acusada => PLAZO_ACUSE,
                () if dedo => 0,
                () => PLAZO_DATOS,
            };
            let v = e.leer(ENTRADA, LARGO_ENTRADA, plazo).await?;
            if v.is_empty() {
                continue;
            }
            let (que, cuerpo) = Goodix::abrir(&v)?;
            if que == ACUSE {
                acusada = cuerpo.get(1) == Some(&orden);
            } else if que == orden && acusada {
                if cuerpo.is_empty() {
                    return Err(mal("una orden: respuesta vacía"));
                }
                return Ok(cuerpo.to_vec());
            }
        }
        Err(mal("una orden: solo llegan respuestas de otras"))
    }

    async fn lista(&mut self, e: &Enlace) -> Result<Vec<Guardada>, Fallo> {
        let r = self.pedir(e, LISTAR, 0, &[0], false).await?;
        let [0, n, resto @ ..] = r.as_slice() else {
            return Err(Fallo::nuevo(Causa::Rechazado, format!("el lector no lista sus huellas: resultado {:#04x}", r[0])));
        };
        let mut resto = resto;
        let mut v = Vec::new();
        for _ in 0..*n {
            v.push(tramo(&mut resto).and_then(leer_plantilla).ok_or_else(|| mal("la lista de huellas"))?);
        }
        Ok(v)
    }

    /// Que el botón de encendido no corte la lectura. Los que no lo tienen
    /// contestan un error, sin consecuencias.
    async fn proteger_boton(&mut self, e: &Enlace, si: bool) -> Result<(), Fallo> {
        self.pedir(e, BOTON, u8::from(si), &[], false).await.map(drop)
    }

    async fn levantar(&mut self, e: &Enlace) -> Result<(), Fallo> {
        e.suceso(SucesoHuella::QuitarDedo);
        loop {
            let r = self.pedir(e, MODO_DEDO, 2, &[0], true).await?;
            match r[0] {
                0 => return Ok(()),
                PLAZO_LEVANTAR => {}
                n => return Err(Fallo::protocolo(format!("el lector no avisa que se levantó el dedo: {:#04x}", n))),
            }
        }
    }

    /// Espera el dedo y toma la muestra: (calidad, cobertura), o `None` si el
    /// lector la rechaza.
    async fn capturar(&mut self, e: &Enlace, datos: [u8; 3]) -> Result<Option<(u8, u8)>, Fallo> {
        e.suceso(SucesoHuella::PonerDedo);
        let r = self.pedir(e, CAPTURAR, 0, &datos, true).await?;
        match r.as_slice() {
            [n, ..] if *n >= FALLO => Ok(None),
            [_, calidad, cobertura, ..] => Ok(Some((*calidad, *cobertura))),
            _ => Err(mal("una captura")),
        }
    }

    async fn inscripcion(&mut self, e: &Enlace, nombre: &str) -> Result<Guardada, Fallo> {
        let mut usuario = String::from(nombre.trim());
        while usuario.len() > LARGO_USUARIO {
            usuario.pop();
        }
        if usuario.is_empty() {
            usuario = "dedo".to_string();
        }
        let r = self.pedir(e, INSCRIBIR_INICIO, 0, &[0], false).await?;
        let tid: Vec<u8> = match r.as_slice() {
            [0, resto @ ..] if resto.len() >= 32 => resto[..32].to_vec(),
            [n, ..] => return Err(Fallo::nuevo(Causa::Rechazado, format!("el lector no empieza la inscripción: {:#04x}", n))),
            [] => return Err(mal("el inicio de la inscripción")),
        };
        let c = CONFIGURACION;
        let mut hechas = 0;
        let mut malas = 0;
        while hechas < self.tomas {
            if malas >= INTENTOS {
                return Err(Fallo::nuevo(Causa::Rechazado, format!("{} tomas seguidas no sirvieron", malas)));
            }
            malas += 1;
            match self.capturar(e, [0, c[4], c[5]]).await? {
                Some((calidad, cobertura)) if calidad >= c[4] && cobertura >= c[5] => {}
                Some(_) => {
                    e.suceso(SucesoHuella::Repetir(String::from("centre el dedo en el lector")));
                    continue;
                }
                None => {
                    e.suceso(SucesoHuella::Repetir(String::from("no se pudo leer el dedo")));
                    continue;
                }
            }
            let r = self.pedir(e, INSCRIBIR, 0, &[1, c[2], c[3]], false).await?;
            let [resultado, _, previo, ..] = r.as_slice() else { return Err(mal("una toma de la inscripción")) };
            if *previo > c[3] {
                e.suceso(SucesoHuella::Repetir(String::from("mueva un poco el dedo")));
            } else if *resultado >= FALLO || *resultado == 0x73 {
                e.suceso(SucesoHuella::Repetir(String::from("la toma no sirvió")));
            } else {
                hechas += 1;
                malas = 0;
                e.suceso(SucesoHuella::Progreso { hechas, total: self.tomas });
            }
            if hechas < self.tomas {
                self.levantar(e).await?;
            }
        }
        let r = self.pedir(e, DUPLICADO, 0, &[0, c[4], c[5]], false).await?;
        if r[0] != 0 {
            let mut resto = &r[1..];
            let quien = tramo(&mut resto).and_then(leer_plantilla).map(|g| g.nombre).unwrap_or_default();
            return Err(Fallo::nuevo(Causa::Rechazado, format!("ese dedo ya está inscrito como «{}»", quien)));
        }
        let datos = escribir_plantilla(&tid, usuario.as_bytes());
        let r = self.pedir(e, CONFIRMAR, 0, &datos, false).await?;
        match r[0] {
            n if n < FALLO => {}
            SIN_LUGAR => return Err(Fallo::nuevo(Causa::Lleno, "el lector no tiene lugar para otra huella")),
            n => return Err(Fallo::nuevo(Causa::Rechazado, format!("el lector no guardó la huella: {:#04x}", n))),
        }
        let mut g = vec![1];
        g.extend_from_slice(&tid);
        g.extend_from_slice(usuario.as_bytes());
        Ok(Guardada { nombre: usuario, datos: g })
    }

    async fn comparacion(&mut self, e: &Enlace, candidatas: &[Guardada]) -> Result<Option<usize>, Fallo> {
        let c = CONFIGURACION;
        for _ in 0..INTENTOS {
            match self.capturar(e, [1, c[10], c[11]]).await? {
                Some((calidad, cobertura)) if calidad > 0 && cobertura >= 35 => {}
                _ => {
                    e.suceso(SucesoHuella::Repetir(String::from("no se leyó bien: centre el dedo")));
                    self.levantar(e).await?;
                    continue;
                }
            }
            let r = self.pedir(e, IDENTIFICAR, 0, &[0; 32], false).await?;
            let hallada = match r.as_slice() {
                // Resultado, detalle u16, puntuación u32, estudio y la plantilla.
                [0, _, _, _, _, _, _, _, resto @ ..] => {
                    let mut resto = resto;
                    let g = tramo(&mut resto).and_then(leer_plantilla).ok_or_else(|| mal("una identificación"))?;
                    candidatas.iter().position(|x| x.datos.get(1..33) == g.datos.get(1..33))
                }
                [0, ..] => return Err(mal("una identificación")),
                _ => None,
            };
            self.levantar(e).await?;
            return Ok(hallada);
        }
        Err(Fallo::nuevo(Causa::Rechazado, format!("{} tomas seguidas no sirvieron", INTENTOS)))
    }
}

impl Sensor for Goodix {
    const DONDE: Donde = Donde::Chip;

    async fn preparar(&mut self, e: &Enlace) -> Result<Ficha, Fallo> {
        if let Err(f) = e.reiniciar()
            && f.causa == Causa::Ausente
        {
            return Err(f);
        }
        let r = self.pedir(e, VERSION, 0, &[0], false).await?;
        // Resultado, formato (2), tipo de firmware (8) y versión (8).
        let (Some(tipo), Some(version)) = (r.get(3..11), r.get(11..19)) else { return Err(mal("la versión")) };
        let tipo = String::from_utf8_lossy(tipo).trim_end_matches('\0').to_string();
        let version = String::from_utf8_lossy(version).trim_end_matches('\0').to_string();
        if tipo != "APP" {
            return Err(Fallo::no_soportado(&format!("el lector está en el firmware «{}»: hay que actualizarlo", tipo)));
        }
        let mut c = vec![0u8; 124];
        c[..26].copy_from_slice(&CONFIGURACION);
        c[6] = self.tomas;
        c[26] = 1;
        let crc = crc32(&c);
        c.extend_from_slice(&crc.to_le_bytes());
        let r = self.pedir(e, CONFIGURAR, 1, &c, false).await?;
        // Los firmware viejos no dicen cuántas guardan.
        let capacidad = r.get(2).copied().map_or(20, u16::from);
        Ok(Ficha { nombre: String::from("lector de huella Goodix"), capacidad, detalle: format!("firmware {}", version) })
    }

    async fn listar(&mut self, e: &Enlace) -> Result<Vec<Guardada>, Fallo> {
        self.lista(e).await
    }

    async fn inscribir(&mut self, e: &Enlace, nombre: &str) -> Result<Guardada, Fallo> {
        self.proteger_boton(e, true).await?;
        let r = self.inscripcion(e, nombre).await;
        if !e.cancelado() {
            self.proteger_boton(e, false).await?;
        }
        r
    }

    async fn identificar(&mut self, e: &Enlace, candidatas: &[Guardada]) -> Result<Option<usize>, Fallo> {
        self.proteger_boton(e, true).await?;
        let r = self.comparacion(e, candidatas).await;
        if !e.cancelado() {
            self.proteger_boton(e, false).await?;
        }
        r
    }

    async fn borrar(&mut self, e: &Enlace, g: &Guardada) -> Result<(), Fallo> {
        let (Some(tid), Some(usuario)) = (g.datos.get(1..33), g.datos.get(33..)) else {
            return Err(Fallo::nuevo(Causa::Argumento, "esa huella no es de este lector"));
        };
        let datos = escribir_plantilla(tid, &usuario[..usuario.len().min(LARGO_USUARIO)]);
        let r = self.pedir(e, BORRAR, 0, &datos, false).await?;
        match r[0] {
            n if n < FALLO || n == NO_EXISTE => Ok(()),
            n => Err(Fallo::nuevo(Causa::Rechazado, format!("el lector no borró la huella: {:#04x}", n))),
        }
    }

    async fn borrar_todas(&mut self, e: &Enlace, _hay: &[Guardada]) -> Result<(), Fallo> {
        let r = self.pedir(e, BORRAR, 1, &[], false).await?;
        match r[0] {
            n if n < FALLO || n == NO_EXISTE => Ok(()),
            n => Err(Fallo::nuevo(Causa::Rechazado, format!("el lector no borró sus huellas: {:#04x}", n))),
        }
    }

    async fn reposar(&mut self, e: &Enlace) -> Result<(), Fallo> {
        // La respuesta de la orden cortada puede estar en camino.
        for _ in 0..4 {
            if e.leer(ENTRADA, LARGO_ENTRADA, 20).await.is_err() {
                break;
            }
        }
        self.proteger_boton(e, false).await
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    iniciar_lector(contexto, |_, tomas| Ok(Goodix { secuencia: 0, tomas: u8::try_from(tomas).unwrap_or(12) }))
}

/// `dato`: las tomas de una inscripción.
const fn r(producto: u16, tomas: u64) -> Regla {
    Regla::usb(0x27c6, producto).dato(tomas)
}

controlador::modulo! {
    nombre: "ctl-plataforma-huella-goodix",
    familia: Plataforma,
    reglas: &[
        r(0x5840, 8), r(0x6014, 12), r(0x6082, 8), r(0x6090, 12), r(0x6092, 12), r(0x6094, 12), r(0x609a, 12), r(0x609c, 12),
        r(0x60a2, 12), r(0x60a4, 12), r(0x60bc, 12), r(0x60c2, 12), r(0x6304, 12), r(0x631c, 12), r(0x633c, 12), r(0x634c, 12),
        r(0x6382, 12), r(0x6384, 12), r(0x639c, 12), r(0x63ac, 12), r(0x63bc, 12), r(0x63cc, 12), r(0x6496, 12), r(0x650a, 12),
        r(0x650c, 12), r(0x6512, 8), r(0x6515, 17), r(0x6582, 12), r(0x6584, 8), r(0x658c, 8), r(0x6592, 8), r(0x6594, 8),
        r(0x659a, 12), r(0x659c, 8), r(0x65ba, 12), r(0x660a, 8), r(0x66a9, 8), r(0x66ac, 8), r(0x689a, 8), r(0x6890, 12),
        r(0x6984, 12), r(0x6a94, 12),
    ],
    firmware: &[],
    iniciar: iniciar,
}
