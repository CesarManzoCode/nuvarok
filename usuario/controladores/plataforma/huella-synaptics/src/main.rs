//! Lectores de huella de Synaptics («Prometheus») que comparan en el chip.
//! Mensajes BMKT dentro de una orden del firmware: se manda por bulk, la
//! respuesta se lee por bulk y lo que sigue se anuncia por interrupción.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca::llamada::azar_obtener;
use controlador::familias::plataforma::{ControladorPlataforma, Plataforma, SucesoHuella};
use controlador::{Causa, Contexto, Fallo, Regla};
use lector_huella::{Donde, Enlace, Ficha, Guardada, Sensor, iniciar as iniciar_lector};

const PEDIDOS: u8 = 0x01;
const RESPUESTAS: u8 = 0x81;
const AVISOS: u8 = 0x83;
const LARGO_RESPUESTA: usize = 266;
/// Bytes del aviso por interrupción; su bit 2 dice que hay un mensaje.
const LARGO_AVISO: usize = 7;
const HAY_MENSAJE: u8 = 0x04;
const PLAZO: u32 = 5000;

// Órdenes del firmware.
const VERSION: u8 = 1;
const ORDEN_BMKT: u8 = 167;
const LEER_PENDIENTE: u8 = 168;
/// Primer byte de un mensaje BMKT.
const MARCA: u8 = 0xfe;

// Órdenes BMKT.
const INICIAR: u8 = 0x11;
const CANCELAR: u8 = 0x41;
const INSCRIBIR: u8 = 0x51;
const IDENTIFICAR: u8 = 0x61;
const BORRAR: u8 = 0x81;
const BORRAR_TODO: u8 = 0x84;

// Respuestas BMKT.
const INICIADO_MAL: u8 = 0x12;
const INICIADO: u8 = 0x13;
const CANCELADO: u8 = 0x42;
const NO_CANCELADO: u8 = 0x43;
const LISTO_INSCRIBIR: u8 = 0x54;
const AVANCE: u8 = 0x55;
const INSCRIPCION_MAL: u8 = 0x58;
const INSCRITA: u8 = 0x59;
const LISTO_IDENTIFICAR: u8 = 0x62;
const NO_IDENTIFICADO: u8 = 0x63;
const IDENTIFICADO: u8 = 0x64;
const BORRADO_MAL: u8 = 0x82;
const BORRADO: u8 = 0x83;
const TODO_BORRADO_MAL: u8 = 0x85;
const TODO_BORRADO: u8 = 0x86;
const DEDO: u8 = 0x91;
const ERROR_GENERAL: u8 = 0xc1;

// Resultados.
const DENEGADO: u16 = 103;
const OCUPADO: u16 = 102;
const MAL_APOYADO: u16 = 213;
const SIN_COINCIDENCIA: u16 = 404;
const BASE_LLENA: u16 = 501;
const BASE_VACIA: u16 = 502;
const SIN_REGISTRO: u16 = 504;

/// Toques que pide una inscripción, según el fabricante.
const TOQUES: u8 = 8;
/// El número de dedo que se usa; lo que distingue es el usuario.
const NUMERO_DEDO: u8 = 1;
/// Bytes del identificador de usuario.
const LARGO_USUARIO: usize = 100;

/// Un mensaje: su número de secuencia, qué es y sus datos.
struct Mensaje {
    secuencia: u8,
    que: u8,
    datos: Vec<u8>,
}

impl Mensaje {
    /// El resultado de un mensaje de fallo (dos bytes, el alto primero).
    fn resultado(&self) -> u16 {
        match self.datos.as_slice() {
            [a, b, ..] => u16::from_be_bytes([*a, *b]),
            _ => u16::MAX,
        }
    }
}

struct Synaptics {
    secuencia: u8,
    /// El último aviso del lector sobre el dedo.
    apoyado: bool,
}

fn mal(que: &str) -> Fallo {
    Fallo::protocolo(format!("el lector Synaptics contestó mal a {}", que))
}

fn rechazo(que: &str, r: u16) -> Fallo {
    Fallo::nuevo(Causa::Rechazado, format!("el lector no pudo {}: resultado {}", que, r))
}

impl Synaptics {
    fn orden(&mut self, que: u8, datos: &[u8]) -> Vec<u8> {
        // 0 es la secuencia de lo que el lector manda por su cuenta.
        self.secuencia = self.secuencia.wrapping_add(1).max(1);
        let mut v = vec![ORDEN_BMKT, MARCA, self.secuencia, que, datos.len() as u8];
        v.extend_from_slice(datos);
        v
    }

    async fn leer(&mut self, e: &Enlace, plazo: u32) -> Result<Mensaje, Fallo> {
        let v = e.leer(RESPUESTAS, LARGO_RESPUESTA, plazo).await?;
        // Dos bytes de cabecera del firmware y después el mensaje.
        let [_, _, MARCA, secuencia, que, largo, resto @ ..] = v.as_slice() else { return Err(mal("una orden: mensaje corto")) };
        let datos = resto.get(..usize::from(*largo)).ok_or_else(|| mal("una orden: mensaje cortado"))?.to_vec();
        if *que == DEDO {
            self.apoyado = datos.first() == Some(&1);
        }
        if *que == ERROR_GENERAL && *secuencia == 0 {
            let m = Mensaje { secuencia: 0, que: *que, datos };
            return Err(rechazo("seguir: error general", m.resultado()));
        }
        Ok(Mensaje { secuencia: *secuencia, que: *que, datos })
    }

    /// Espera el aviso de que hay otro mensaje y lo pide.
    async fn siguiente(&mut self, e: &Enlace) -> Result<Mensaje, Fallo> {
        loop {
            let a = e.leer(AVISOS, LARGO_AVISO, 0).await?;
            if a.first().is_some_and(|b| b & HAY_MENSAJE != 0) {
                break;
            }
        }
        e.escribir(PEDIDOS, &[LEER_PENDIENTE])?;
        self.leer(e, PLAZO).await
    }

    /// Manda una orden y devuelve su primer mensaje propio.
    async fn pedir(&mut self, e: &Enlace, que: u8, datos: &[u8]) -> Result<Mensaje, Fallo> {
        let o = self.orden(que, datos);
        e.escribir(PEDIDOS, &o)?;
        let m = self.leer(e, PLAZO).await?;
        self.propio(e, m).await
    }

    /// El primer mensaje de la orden en curso desde `m`.
    async fn propio(&mut self, e: &Enlace, mut m: Mensaje) -> Result<Mensaje, Fallo> {
        for _ in 0..32 {
            if m.secuencia == self.secuencia && m.que != DEDO {
                return Ok(m);
            }
            m = self.siguiente(e).await?;
        }
        Err(mal("una orden: solo llegan mensajes de otra"))
    }

    async fn otro(&mut self, e: &Enlace) -> Result<Mensaje, Fallo> {
        let m = self.siguiente(e).await?;
        self.propio(e, m).await
    }

    /// Antes de dar el resultado, que el dedo se levante.
    async fn levantar(&mut self, e: &Enlace) -> Result<(), Fallo> {
        if self.apoyado {
            e.suceso(SucesoHuella::QuitarDedo);
        }
        for _ in 0..32 {
            if !self.apoyado {
                break;
            }
            self.siguiente(e).await?;
        }
        Ok(())
    }
}

/// Lo que distingue una huella: el número de dedo y el usuario.
fn guardada(dedo: u8, usuario: &[u8]) -> Guardada {
    let texto = String::from_utf8_lossy(usuario);
    let nombre = String::from(texto.split('#').next().unwrap_or_default().trim_end_matches('\0'));
    let mut datos = vec![dedo];
    datos.extend_from_slice(usuario);
    Guardada { nombre, datos }
}

impl Sensor for Synaptics {
    const DONDE: Donde = Donde::ChipSinLista;

    async fn preparar(&mut self, e: &Enlace) -> Result<Ficha, Fallo> {
        if let Err(f) = e.reiniciar()
            && f.causa == Causa::Ausente
        {
            return Err(f);
        }
        let mut version = Vec::new();
        for _ in 0..2 {
            e.escribir(PEDIDOS, &[VERSION])?;
            version = e.leer(RESPUESTAS, 40, 1000).await?;
            if version.starts_with(&[0, 0]) {
                break;
            }
        }
        // Estado, hora y número de compilación y versión.
        let [0, 0, _, _, _, _, n0, n1, n2, n3, mayor, menor, _, producto, ..] = version.as_slice() else {
            return Err(mal("la versión"));
        };
        let detalle = format!("firmware {}.{} ({}), producto {}", mayor, menor, u32::from_le_bytes([*n0, *n1, *n2, *n3]), producto);
        for intento in 0..3 {
            let m = self.pedir(e, INICIAR, &[]).await?;
            match (m.que, m.resultado()) {
                (INICIADO, _) | (INICIADO_MAL, DENEGADO) => break,
                (INICIADO_MAL, OCUPADO) if intento < 2 => {
                    self.pedir(e, CANCELAR, &[]).await?;
                }
                (INICIADO_MAL, r) => return Err(rechazo("iniciar", r)),
                _ => return Err(mal("el inicio")),
            }
        }
        Ok(Ficha { nombre: String::from("lector de huella Synaptics"), capacidad: 0, detalle })
    }

    async fn inscribir(&mut self, e: &Enlace, nombre: &str) -> Result<Guardada, Fallo> {
        // El lector solo distingue por el usuario: se le agrega algo único.
        let mut azar = [0u8; 4];
        azar_obtener(&mut azar).map_err(|x| Fallo::sistema("AzarObtener", x))?;
        let mut limpio = nombre.replace('#', "");
        while limpio.len() > LARGO_USUARIO - 9 {
            limpio.pop();
        }
        let usuario = format!("{}#{:08x}", limpio, u32::from_le_bytes(azar));
        let mut datos = vec![0, NUMERO_DEDO];
        datos.extend_from_slice(usuario.as_bytes());
        let mut m = self.pedir(e, INSCRIBIR, &datos).await?;
        let mut hechas = 0u8;
        loop {
            match m.que {
                LISTO_INSCRIBIR => e.suceso(SucesoHuella::PonerDedo),
                AVANCE => {
                    let ciento = u32::from(m.datos.first().copied().unwrap_or(0).min(100));
                    let mut ahora = (ciento * u32::from(TOQUES)).div_ceil(100) as u8;
                    if ciento < 100 {
                        ahora = ahora.min(TOQUES - 1);
                    }
                    if ahora <= hechas {
                        e.suceso(SucesoHuella::Repetir(String::from("levante el dedo y apóyelo corrido un poco")));
                    } else {
                        hechas = ahora;
                        e.suceso(SucesoHuella::Progreso { hechas, total: TOQUES });
                    }
                    e.suceso(SucesoHuella::PonerDedo);
                }
                INSCRITA => return Ok(guardada(NUMERO_DEDO, usuario.as_bytes())),
                INSCRIPCION_MAL if m.resultado() == BASE_LLENA => {
                    return Err(Fallo::nuevo(Causa::Lleno, "el lector no tiene lugar para otra huella"));
                }
                INSCRIPCION_MAL => return Err(rechazo("inscribir", m.resultado())),
                // Captura terminada, pausa y reanudación.
                _ => {}
            }
            m = self.otro(e).await?;
        }
    }

    async fn identificar(&mut self, e: &Enlace, candidatas: &[Guardada]) -> Result<Option<usize>, Fallo> {
        let mut m = self.pedir(e, IDENTIFICAR, &[]).await?;
        let mut repetidas = 0;
        loop {
            match m.que {
                LISTO_IDENTIFICAR => e.suceso(SucesoHuella::PonerDedo),
                IDENTIFICADO => {
                    // Puntuación (entera y centésimos), dedo y usuario.
                    let [_, _, dedo, usuario @ ..] = m.datos.as_slice() else { return Err(mal("una identificación")) };
                    let hallada = guardada(*dedo, usuario);
                    self.levantar(e).await?;
                    return Ok(candidatas.iter().position(|c| c.datos == hallada.datos));
                }
                NO_IDENTIFICADO => match m.resultado() {
                    MAL_APOYADO if repetidas < 3 => {
                        repetidas += 1;
                        e.suceso(SucesoHuella::Repetir(String::from("no se leyó bien el dedo")));
                        self.levantar(e).await?;
                        m = self.pedir(e, IDENTIFICAR, &[]).await?;
                        continue;
                    }
                    SIN_COINCIDENCIA | SIN_REGISTRO | BASE_VACIA => {
                        self.levantar(e).await?;
                        return Ok(None);
                    }
                    r => return Err(rechazo("identificar", r)),
                },
                _ => {}
            }
            m = self.otro(e).await?;
        }
    }

    async fn borrar(&mut self, e: &Enlace, g: &Guardada) -> Result<(), Fallo> {
        let m = self.pedir(e, BORRAR, &g.datos).await?;
        match m.que {
            BORRADO => Ok(()),
            BORRADO_MAL if m.resultado() == SIN_REGISTRO => Ok(()),
            BORRADO_MAL => Err(rechazo("borrar la huella", m.resultado())),
            _ => Err(mal("un borrado")),
        }
    }

    async fn borrar_todas(&mut self, e: &Enlace, _hay: &[Guardada]) -> Result<(), Fallo> {
        let mut m = self.pedir(e, BORRAR_TODO, &[]).await?;
        loop {
            match m.que {
                TODO_BORRADO => return Ok(()),
                TODO_BORRADO_MAL if m.resultado() == BASE_VACIA => return Ok(()),
                TODO_BORRADO_MAL => return Err(rechazo("borrar sus huellas", m.resultado())),
                // El avance del borrado.
                _ => m = self.otro(e).await?,
            }
        }
    }

    async fn reposar(&mut self, e: &Enlace) -> Result<(), Fallo> {
        let o = self.orden(CANCELAR, &[]);
        e.escribir_igual(PEDIDOS, &o)?;
        for _ in 0..6 {
            let m = match self.leer(e, 300).await {
                Ok(m) => m,
                Err(_) => {
                    let pendiente = e.leer(AVISOS, LARGO_AVISO, 300).await.is_ok_and(|a| a.first().is_some_and(|b| b & HAY_MENSAJE != 0));
                    if pendiente {
                        e.escribir_igual(PEDIDOS, &[LEER_PENDIENTE])?;
                    }
                    continue;
                }
            };
            if m.que == CANCELADO || m.que == NO_CANCELADO {
                break;
            }
        }
        self.apoyado = false;
        Ok(())
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    iniciar_lector(contexto, |_, _| Ok(Synaptics { secuencia: 0, apoyado: false }))
}

const fn r(producto: u16) -> Regla {
    Regla::usb(0x06cb, producto)
}

controlador::modulo! {
    nombre: "ctl-plataforma-huella-synaptics",
    familia: Plataforma,
    reglas: &[
        r(0x00bd), r(0x00c2), r(0x00c4), r(0x00c6), r(0x00df), r(0x00e9), r(0x00f0), r(0x00f9), r(0x00fc), r(0x0100), r(0x0103),
        r(0x0104), r(0x0106), r(0x0107), r(0x0108), r(0x0109), r(0x010a), r(0x010b), r(0x010d), r(0x010e), r(0x0123), r(0x0124),
        r(0x0126), r(0x0129), r(0x015f), r(0x0168), r(0x0169), r(0x016c), r(0x0173), r(0x0174), r(0x019d), r(0x019f), r(0x01a0),
        r(0x01a4),
    ],
    firmware: &[],
    iniciar: iniciar,
}
