//! DisplayPort MST: varios monitores por un conector, con concentradores.
//!
//! `Red` descubre qué cuelga, habla con cada monitor por mensajes (EDID y
//! DPCD), y reparte el ancho del enlace en 63 ranuras de tiempo. La gráfica
//! pone el resto: su propia tabla de ranuras y el aviso de cambio (ACT).
//!
//! Para encender un monitor: `ancho` y `ranuras`; `repartir`; la gráfica carga
//! la misma tabla y manda el ACT; `esperar_cambio`; `reservar_camino`; y recién
//! ahí el flujo. Para apagarlo, al revés. Fuentes: I-073.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::tiempo::monotonico;
use controlador::{Causa, Fallo, espera};

use crate::canal_aux::{self, Aux};
use crate::ddc;
use crate::enlace::Enlace;

mod dpcd {
    pub const CONTROL: u32 = 0x111;
    /// Canal, primera ranura y cuántas.
    pub const REPARTO: u32 = 0x1c0;
    pub const REPARTO_ESTADO: u32 = 0x2c0;
    pub const PEDIDO: u32 = 0x1000;
    pub const RESPUESTA_A_AVISO: u32 = 0x1200;
    pub const RESPUESTA: u32 = 0x1400;
    pub const AVISO: u32 = 0x1600;
    pub const MOTIVOS: u32 = 0x2003;
}

const HAY_RESPUESTA: u8 = 1 << 4;
const HAY_AVISO: u8 = 1 << 5;
const TABLA_LISTA: u8 = 1 << 0;
const CAMBIO_HECHO: u8 = 1 << 1;

/// Pedidos (DP 1.2a, tabla 2-80).
mod pedido {
    pub const QUE_CUELGA: u8 = 0x01;
    pub const CAMBIO_DE_CONEXION: u8 = 0x02;
    pub const ANCHO_DEL_CAMINO: u8 = 0x10;
    pub const RESERVAR: u8 = 0x11;
    pub const CAMBIO_DE_ANCHO: u8 = 0x13;
    pub const LIMPIAR_RESERVAS: u8 = 0x14;
    pub const LEER_DPCD: u8 = 0x20;
    pub const ESCRIBIR_DPCD: u8 = 0x21;
    pub const LEER_I2C: u8 = 0x22;
    pub const ESCRIBIR_I2C: u8 = 0x23;
    pub const ENCENDER_PUERTO: u8 = 0x24;
    pub const APAGAR_PUERTO: u8 = 0x25;
}

/// Lo que mide como mucho un trozo de mensaje, con cabecera y suma.
const TROZO: usize = 48;
/// Lo que se espera una respuesta.
const PLAZO_RESPUESTA_NS: i64 = 4_000_000_000;
/// Hay concentradores que tardan más de un segundo.
const PLAZO_CAMBIO_US: u64 = 3_000_000;
/// Concentradores uno detrás de otro: la dirección no llega a más.
const PROFUNDIDAD: usize = 14;
/// Entre todos; más es un árbol que se contesta a sí mismo.
const PUERTOS_MAXIMOS: usize = 128;
pub const RANURAS: u8 = 63;

/// Qué hay al otro lado de un puerto (DP 1.2a, tabla 2-92).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Vecino {
    Nada,
    Fuente,
    Concentrador,
    Monitor,
    /// Un convertidor a HDMI, DVI o VGA.
    Convertidor,
    Otro(u8),
}

/// Un puerto de salida de un concentrador.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Puerto {
    /// Los puertos que hay que pasar para llegar a él, él incluido.
    pub camino: Vec<u8>,
    pub vecino: Vecino,
    pub conectado: bool,
    /// El vecino entiende mensajes: es otro concentrador que se puede recorrer.
    pub mensajes: bool,
    pub revision: u8,
}

impl Puerto {
    /// Hay algo a lo que mandarle una imagen.
    pub fn es_monitor(&self) -> bool {
        self.conectado && !self.mensajes && matches!(self.vecino, Vecino::Monitor | Vecino::Convertidor | Vecino::Concentrador)
    }
}

/// Lo que cabe en el camino a un puerto, en PBN (54/64 MB/s).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AnchoCamino {
    pub total: u16,
    pub libre: u16,
    pub fec: bool,
}

/// Las sumas de los mensajes: 4 bits (x⁴+x+1) la cabecera y 8 (0xd5) los datos.
fn suma4(bytes: &[u8], cuartetos: usize) -> u8 {
    let mut r = 0u8;
    let bits = (0..cuartetos * 4).map(|i| bytes[i / 8] >> (7 - i % 8) & 1).chain([0; 4]);
    for b in bits {
        r = r << 1 | b;
        if r & 0x10 != 0 {
            r ^= 0x13;
        }
    }
    r & 0xf
}

fn suma8(bytes: &[u8]) -> u8 {
    let mut r = 0u16;
    let bits = bytes.iter().flat_map(|b| (0..8).map(move |i| b >> (7 - i) & 1)).chain([0; 8]);
    for b in bits {
        r = r << 1 | u16::from(b);
        if r & 0x100 != 0 {
            r ^= 0x1d5;
        }
    }
    r as u8
}

struct Cabecera {
    largo: usize,
    empieza: bool,
    termina: bool,
    /// Bytes de la cabecera misma.
    propia: usize,
}

/// Un trozo con su cabecera. `camino` son los puertos hasta el concentrador al
/// que va; `todos` lo manda a toda la red.
fn armar(camino: &[u8], todos: bool, por_el_camino: bool, cuerpo: &[u8]) -> Vec<u8> {
    let (enlaces, restan) = if todos { (1u8, 6u8) } else { (camino.len() as u8 + 1, camino.len() as u8) };
    let mut m = Vec::with_capacity(TROZO);
    m.push(enlaces << 4 | restan);
    if !todos {
        for par in camino.chunks(2) {
            m.push(par[0] << 4 | par.get(1).copied().unwrap_or(0));
        }
    }
    m.push(u8::from(todos) << 7 | u8::from(por_el_camino) << 6 | (cuerpo.len() as u8 + 1) & 0x3f);
    // Empieza y termina en este trozo.
    m.push(1 << 7 | 1 << 6);
    let ultimo = m.len() - 1;
    m[ultimo] |= suma4(&m, m.len() * 2 - 1);
    m.extend_from_slice(cuerpo);
    m.push(suma8(cuerpo));
    m
}

fn leer_cabecera(b: &[u8]) -> Option<Cabecera> {
    let propia = 3 + usize::from(*b.first()? >> 4) / 2;
    if b[0] == 0 || propia > b.len() || suma4(b, propia * 2 - 1) != b[propia - 1] & 0xf {
        return None;
    }
    let largo = usize::from(b[propia - 2] & 0x3f);
    let marcas = b[propia - 1];
    (largo >= 1).then_some(Cabecera { largo, empieza: marcas & 0x80 != 0, termina: marcas & 0x40 != 0, propia })
}

fn motivo(n: u8) -> &'static str {
    match n {
        1 => "falló la escritura",
        2 => "lectura inválida",
        3 => "la suma no cuadra",
        4 => "parámetro inválido",
        5 => "está ocupado",
        6 => "falló el enlace",
        7 => "no hay lugar",
        8 => "falló el DPCD",
        9 => "nadie contesta por I²C",
        10 => "falló la reserva",
        _ => "motivo desconocido",
    }
}

/// Lee un campo de una respuesta sin salirse de ella.
struct Campos<'a>(&'a [u8]);

impl<'a> Campos<'a> {
    fn tomar(&mut self, n: usize) -> Result<&'a [u8], Fallo> {
        let corta = || Fallo::protocolo("MST: la respuesta es más corta de lo que dice");
        let (a, b) = self.0.split_at_checked(n).ok_or_else(corta)?;
        self.0 = b;
        Ok(a)
    }

    fn byte(&mut self) -> Result<u8, Fallo> {
        Ok(self.tomar(1)?[0])
    }

    fn corto(&mut self) -> Result<u16, Fallo> {
        let b = self.tomar(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }
}

/// Lo que cuelga de un conector con MST.
#[derive(Default)]
pub struct Red {
    puertos: Vec<Puerto>,
    /// Llegó un aviso de que algo cambió y todavía no se volvió a mirar.
    cambio: bool,
}

impl Red {
    /// Pone el primer concentrador en MST, borra lo que hubiera repartido y
    /// mira qué cuelga. Solo con `enlace::Capacidades::mst`.
    pub fn abrir(aux: &mut dyn Aux) -> Result<Red, Fallo> {
        // MST, avisos hacia arriba y que quien está arriba es la fuente.
        canal_aux::escribir(aux, dpcd::CONTROL, &[0b111])?;
        let mut red = Red::default();
        cargar(aux, 0, 0, RANURAS)?;
        red.pedir(aux, &[], true, true, &[pedido::LIMPIAR_RESERVAS])?;
        red.explorar(aux)?;
        Ok(red)
    }

    /// Vuelve a un solo flujo.
    pub fn cerrar(self, aux: &mut dyn Aux) -> Result<(), Fallo> {
        canal_aux::escribir(aux, dpcd::CONTROL, &[0])
    }

    pub fn puertos(&self) -> &[Puerto] {
        &self.puertos
    }

    pub fn monitores(&self) -> impl Iterator<Item = &Puerto> {
        self.puertos.iter().filter(|p| p.es_monitor())
    }

    /// Recorre la red entera otra vez.
    pub fn explorar(&mut self, aux: &mut dyn Aux) -> Result<(), Fallo> {
        self.cambio = false;
        let mut vistos = Vec::new();
        let mut faltan: Vec<Vec<u8>> = alloc::vec![Vec::new()];
        while let Some(camino) = faltan.pop() {
            let puertos = match self.que_cuelga(aux, &camino) {
                Ok(p) => p,
                // Sin el primero no hay red; uno de más abajo pudo irse recién.
                Err(f) if camino.is_empty() => return Err(f),
                Err(_) => {
                    self.cambio = true;
                    continue;
                }
            };
            for p in puertos {
                if vistos.len() >= PUERTOS_MAXIMOS {
                    return Err(Fallo::protocolo(format!("MST: más de {} puertos en la red", PUERTOS_MAXIMOS)));
                }
                if p.conectado && p.mensajes && p.vecino == Vecino::Concentrador && p.camino.len() < PROFUNDIDAD {
                    faltan.push(p.camino.clone());
                }
                vistos.push(p);
            }
        }
        vistos.sort_by(|a: &Puerto, b| a.camino.cmp(&b.camino));
        self.puertos = vistos;
        Ok(())
    }

    /// Se llama con cada pulso corto del pin de presencia. `true`: la red
    /// cambió y ya se volvió a mirar. También hay que mirar `enlace::sano`.
    pub fn atender(&mut self, aux: &mut dyn Aux) -> Result<bool, Fallo> {
        let motivos = canal_aux::leer_uno(aux, dpcd::MOTIVOS)?;
        if motivos & HAY_AVISO != 0 {
            self.tomar_aviso(aux)?;
        }
        let otros = motivos & !(HAY_AVISO | HAY_RESPUESTA);
        if otros != 0 {
            canal_aux::escribir(aux, dpcd::MOTIVOS, &[otros])?;
        }
        if !self.cambio {
            return Ok(false);
        }
        self.explorar(aux)?;
        Ok(true)
    }

    // --- Mensajes -------------------------------------------------------------------------

    /// Un mensaje entero de `zona`, si está completo en los trozos que haya.
    /// Cada trozo se da por recibido para que llegue el siguiente.
    fn recibir(aux: &mut dyn Aux, zona: u32, marca: u8, plazo_ns: i64) -> Result<Vec<u8>, Fallo> {
        let mut mensaje = Vec::new();
        let mut empezo = false;
        let inicio = monotonico();
        loop {
            while canal_aux::leer_uno(aux, dpcd::MOTIVOS)? & marca == 0 {
                if monotonico().saturating_sub(inicio) > plazo_ns {
                    return Err(Fallo::plazo("MST: la respuesta de un concentrador"));
                }
                espera::pausa_ms(1);
            }
            let mut b = [0u8; 64];
            canal_aux::leer(aux, zona, &mut b[..16])?;
            let cabecera = leer_cabecera(&b[..16]);
            let mut sano = false;
            if let Some(c) = &cabecera {
                let fin = c.propia + c.largo;
                // La cabecera mide hasta 10 bytes; más largo de lo que se leyó no es un trozo.
                if fin <= b.len() {
                    if fin > 16 {
                        canal_aux::leer(aux, zona + 16, &mut b[16..fin])?;
                    }
                    sano = suma8(&b[c.propia..fin - 1]) == b[fin - 1];
                    if c.empieza {
                        mensaje.clear();
                        empezo = true;
                    }
                    if sano && empezo {
                        mensaje.extend_from_slice(&b[c.propia..fin - 1]);
                    }
                }
            }
            canal_aux::escribir(aux, dpcd::MOTIVOS, &[marca])?;
            match cabecera {
                Some(c) if sano && empezo && c.termina => return Ok(mensaje),
                Some(_) if sano => {}
                _ => return Err(Fallo::protocolo(format!("MST: un trozo llegó dañado: {:02x?}", b))),
            }
            if mensaje.len() > 1024 {
                return Err(Fallo::protocolo("MST: un mensaje no termina"));
            }
        }
    }

    /// Manda un pedido al concentrador que está en `camino` y espera su
    /// respuesta; da el cuerpo sin el primer byte.
    fn pedir(&mut self, aux: &mut dyn Aux, camino: &[u8], todos: bool, por_el_camino: bool, cuerpo: &[u8]) -> Result<Vec<u8>, Fallo> {
        let mensaje = armar(camino, todos, por_el_camino, cuerpo);
        if mensaje.len() > TROZO || camino.len() > PROFUNDIDAD {
            return Err(Fallo::nuevo(Causa::Argumento, format!("MST: un pedido de {} bytes no cabe en un trozo", mensaje.len())));
        }
        let que = || format!("MST: pedido {:#04x} a {:?}", cuerpo.first().copied().unwrap_or(0), camino);
        for intento in 0..4u64 {
            // Lo que hubiera quedado de un pedido anterior no es de este.
            if canal_aux::leer_uno(aux, dpcd::MOTIVOS)? & HAY_RESPUESTA != 0 {
                canal_aux::escribir(aux, dpcd::MOTIVOS, &[HAY_RESPUESTA])?;
            }
            canal_aux::escribir(aux, dpcd::PEDIDO, &mensaje)?;
            let r = Self::recibir(aux, dpcd::RESPUESTA, HAY_RESPUESTA, PLAZO_RESPUESTA_NS).map_err(|f| f.en(&que()))?;
            let primero = r.first().copied().unwrap_or(0);
            if Some(primero & 0x7f) != cuerpo.first().copied() {
                return Err(Fallo::protocolo(format!("{}: contestó a otro: {:02x?}", que(), r)));
            }
            if primero & 0x80 == 0 {
                return Ok(r[1..].to_vec());
            }
            // Tras el identificador de 16 bytes van el motivo y un dato.
            let n = r.get(17).copied().unwrap_or(0);
            if n != 5 {
                return Err(Fallo::nuevo(
                    Causa::Rechazado,
                    format!("{}: {} ({}, dato {:#x})", que(), motivo(n), n, r.get(18).copied().unwrap_or(0)),
                ));
            }
            espera::pausa_ms(20 << intento);
        }
        Err(Fallo::nuevo(Causa::Lleno, format!("{}: sigue ocupado", que())))
    }

    /// Un aviso que sube de un concentrador: se confirma y queda anotado.
    fn tomar_aviso(&mut self, aux: &mut dyn Aux) -> Result<(), Fallo> {
        let m = Self::recibir(aux, dpcd::AVISO, HAY_AVISO, 100_000_000)?;
        let tipo = m.first().copied().unwrap_or(0) & 0x7f;
        if matches!(tipo, pedido::CAMBIO_DE_CONEXION | pedido::CAMBIO_DE_ANCHO) {
            canal_aux::escribir(aux, dpcd::RESPUESTA_A_AVISO, &armar(&[], true, false, &[tipo]))?;
            self.cambio = true;
        }
        Ok(())
    }

    fn que_cuelga(&mut self, aux: &mut dyn Aux, camino: &[u8]) -> Result<Vec<Puerto>, Fallo> {
        let r = self.pedir(aux, camino, false, false, &[pedido::QUE_CUELGA])?;
        let mut c = Campos(&r);
        c.tomar(16)?;
        let cuantos = c.byte()? & 0xf;
        let mut puertos = Vec::new();
        for _ in 0..cuantos {
            let (a, b) = (c.byte()?, c.byte()?);
            // El de entrada es por donde se llegó.
            if a & 0x80 != 0 {
                continue;
            }
            let revision = c.byte()?;
            // Su identificador y cuántos flujos de sonido lleva.
            c.tomar(17)?;
            let vecino = match a >> 4 & 7 {
                0 => Vecino::Nada,
                1 => Vecino::Fuente,
                2 => Vecino::Concentrador,
                3 => Vecino::Monitor,
                4 => Vecino::Convertidor,
                n => Vecino::Otro(n),
            };
            let bit = if vecino == Vecino::Convertidor { 1 << 5 } else { 1 << 6 };
            let mut hasta = camino.to_vec();
            hasta.push(a & 0xf);
            puertos.push(Puerto { camino: hasta, vecino, conectado: b & bit != 0, mensajes: b & 0x80 != 0, revision });
        }
        Ok(puertos)
    }

    /// El concentrador que tiene el puerto y el número del puerto en él.
    fn partir(camino: &[u8]) -> Result<(&[u8], u8), Fallo> {
        match camino.split_last() {
            Some((puerto, arriba)) => Ok((arriba, *puerto & 0xf)),
            None => Err(Fallo::nuevo(Causa::Argumento, "MST: falta el puerto")),
        }
    }

    // --- Cada monitor ---------------------------------------------------------------------

    pub fn edid(&mut self, aux: &mut dyn Aux, camino: &[u8]) -> Result<Vec<u8>, Fallo> {
        let (arriba, puerto) = Self::partir(camino)?;
        ddc::armar_edid(|n| {
            let mut m = alloc::vec![pedido::LEER_I2C, puerto << 4 | if n >= 2 { 2 } else { 1 }];
            // Cada escritura: dirección, largo, datos y si suelta el bus (bit 4: no).
            if n >= 2 {
                m.extend_from_slice(&[0x30, 1, (n / 2) as u8, 1 << 4]);
            }
            m.extend_from_slice(&[0x50, 1, (n % 2 * 128) as u8, 1 << 4]);
            m.extend_from_slice(&[0x50, 128]);
            let r = self.pedir(aux, arriba, false, false, &m)?;
            let mut c = Campos(&r);
            c.byte()?;
            let largo = usize::from(c.byte()?);
            let leido = c.tomar(largo)?;
            <[u8; 128]>::try_from(leido).map_err(|_| Fallo::protocolo(format!("MST: un bloque de EDID de {} bytes", leido.len())))
        })
    }

    /// Una transacción I²C con el monitor de ese camino: escribe y después lee,
    /// lo que haya de cada cosa. Falla si no cabe en un pedido: hasta 32 bytes
    /// escritos y 128 leídos.
    pub fn i2c(&mut self, aux: &mut dyn Aux, camino: &[u8], direccion: u8, escribir: &[u8], leer: &mut [u8]) -> Result<(), Fallo> {
        let (arriba, puerto) = Self::partir(camino)?;
        if escribir.len() > 32 || leer.len() > 128 || direccion > 0x7f {
            return Err(Fallo::no_soportado("una transacción I²C tan larga a través de un concentrador MST"));
        }
        let largo = escribir.len() as u8;
        if leer.is_empty() {
            let mut m = alloc::vec![pedido::ESCRIBIR_I2C, puerto << 4, direccion, largo];
            m.extend_from_slice(escribir);
            self.pedir(aux, arriba, false, false, &m)?;
            return Ok(());
        }
        let mut m = alloc::vec![pedido::LEER_I2C, puerto << 4 | u8::from(!escribir.is_empty())];
        if !escribir.is_empty() {
            m.extend_from_slice(&[direccion, largo]);
            m.extend_from_slice(escribir);
            // No suelta el bus antes de leer.
            m.push(1 << 4);
        }
        m.extend_from_slice(&[direccion, leer.len() as u8]);
        let r = self.pedir(aux, arriba, false, false, &m)?;
        let mut c = Campos(&r);
        c.byte()?;
        let cuantos = usize::from(c.byte()?);
        let leido = c.tomar(cuantos)?;
        if leido.len() != leer.len() {
            return Err(Fallo::protocolo(format!("MST: I²C devolvió {} bytes de {}", leido.len(), leer.len())));
        }
        leer.copy_from_slice(leido);
        Ok(())
    }

    pub fn leer_dpcd(&mut self, aux: &mut dyn Aux, camino: &[u8], direccion: u32, destino: &mut [u8]) -> Result<(), Fallo> {
        let (arriba, puerto) = Self::partir(camino)?;
        let mut desde = direccion;
        for parte in destino.chunks_mut(16) {
            let d = desde.to_be_bytes();
            let r = self.pedir(aux, arriba, false, false, &[pedido::LEER_DPCD, puerto << 4 | d[1] & 0xf, d[2], d[3], parte.len() as u8])?;
            let mut c = Campos(&r);
            c.byte()?;
            let largo = usize::from(c.byte()?);
            let leido = c.tomar(largo)?;
            if leido.len() != parte.len() {
                return Err(Fallo::protocolo(format!("MST: DPCD {:#x}: {} bytes de {}", desde, leido.len(), parte.len())));
            }
            parte.copy_from_slice(leido);
            desde = desde.wrapping_add(16);
        }
        Ok(())
    }

    pub fn escribir_dpcd(&mut self, aux: &mut dyn Aux, camino: &[u8], direccion: u32, bytes: &[u8]) -> Result<(), Fallo> {
        let (arriba, puerto) = Self::partir(camino)?;
        let mut desde = direccion;
        for parte in bytes.chunks(16) {
            let d = desde.to_be_bytes();
            let mut m = alloc::vec![pedido::ESCRIBIR_DPCD, puerto << 4 | d[1] & 0xf, d[2], d[3], parte.len() as u8];
            m.extend_from_slice(parte);
            self.pedir(aux, arriba, false, false, &m)?;
            desde = desde.wrapping_add(16);
        }
        Ok(())
    }

    /// Enciende o apaga la salida de un puerto y todo su camino.
    pub fn energia(&mut self, aux: &mut dyn Aux, camino: &[u8], encender: bool) -> Result<(), Fallo> {
        let (arriba, puerto) = Self::partir(camino)?;
        let que = if encender { pedido::ENCENDER_PUERTO } else { pedido::APAGAR_PUERTO };
        self.pedir(aux, arriba, false, true, &[que, puerto << 4]).map(drop)
    }

    /// Cuánto cabe hasta un puerto.
    pub fn ancho_camino(&mut self, aux: &mut dyn Aux, camino: &[u8]) -> Result<AnchoCamino, Fallo> {
        let (arriba, puerto) = Self::partir(camino)?;
        let r = self.pedir(aux, arriba, false, true, &[pedido::ANCHO_DEL_CAMINO, puerto << 4])?;
        let mut c = Campos(&r);
        let fec = c.byte()? & 1 != 0;
        Ok(AnchoCamino { fec, total: c.corto()?, libre: c.corto()? })
    }

    /// Reserva `pbn` para el flujo `canal` en todo el camino, después de
    /// `esperar_cambio`; con 0, lo suelta (antes de quitar sus ranuras).
    /// `sonido`: el flujo lleva sonido para ese monitor.
    pub fn reservar_camino(&mut self, aux: &mut dyn Aux, camino: &[u8], canal: u8, pbn: u16, sonido: bool) -> Result<(), Fallo> {
        let (arriba, puerto) = Self::partir(camino)?;
        let p = pbn.to_be_bytes();
        let mut m = alloc::vec![pedido::RESERVAR, puerto << 4 | u8::from(sonido), canal & 0x7f, p[0], p[1]];
        if sonido {
            // El primer destino de sonido del monitor.
            m.push(0);
        }
        let r = self.pedir(aux, arriba, false, true, &m)?;
        let mut c = Campos(&r);
        c.tomar(2)?;
        let dado = c.corto()?;
        if dado < pbn {
            return Err(Fallo::nuevo(Causa::Lleno, format!("MST: se pidieron {} PBN hasta {:?} y dio {}", pbn, camino, dado)));
        }
        Ok(())
    }

    pub fn describir(&self) -> String {
        let mut s = format!("MST, {} puertos", self.puertos.len());
        for p in &self.puertos {
            s.push_str(&format!("\n  {:?}: {:?}{}", p.camino, p.vecino, if p.conectado { ", conectado" } else { "" }));
        }
        s
    }
}

fn cargar(aux: &mut dyn Aux, canal: u8, desde: u8, cuantas: u8) -> Result<(), Fallo> {
    // La marca se borra escribiéndola.
    canal_aux::escribir(aux, dpcd::REPARTO_ESTADO, &[TABLA_LISTA])?;
    canal_aux::escribir(aux, dpcd::REPARTO, &[canal, desde, cuantas])?;
    esperar_estado(aux, TABLA_LISTA, 400_000, "que tome la tabla de ranuras")
}

fn esperar_estado(aux: &mut dyn Aux, marca: u8, plazo_us: u64, que: &str) -> Result<(), Fallo> {
    let mut fallo = None;
    let bien = espera::hasta(plazo_us, || match canal_aux::leer_uno(aux, dpcd::REPARTO_ESTADO) {
        Ok(e) => e & marca != 0,
        Err(f) => {
            fallo = Some(f);
            true
        }
    });
    match fallo {
        Some(f) => Err(f),
        None if bien => Ok(()),
        None => Err(Fallo::plazo(&format!("MST: {}", que))),
    }
}

/// Le da al flujo `canal` (1 a 63) las ranuras `desde..desde + cuantas` en el
/// primer concentrador; la 0 es de la cabecera. Con `cuantas` 0 las suelta, y
/// las que seguían se corren: hay que volver a dar las de los demás.
pub fn repartir(aux: &mut dyn Aux, canal: u8, desde: u8, cuantas: u8) -> Result<(), Fallo> {
    let entra = desde >= 1 && desde.checked_add(cuantas).is_some_and(|fin| fin <= RANURAS + 1);
    if !(1..=63).contains(&canal) || cuantas != 0 && !entra {
        return Err(Fallo::nuevo(Causa::Argumento, format!("MST: el canal {} con {} ranuras desde la {}", canal, cuantas, desde)));
    }
    cargar(aux, canal, desde, cuantas)
}

/// Espera a que el concentrador haya visto el cambio de tabla (ACT) que mandó la gráfica.
pub fn esperar_cambio(aux: &mut dyn Aux) -> Result<(), Fallo> {
    esperar_estado(aux, CAMBIO_HECHO, PLAZO_CAMBIO_US, "que vea el cambio de ranuras")
}

/// Los PBN que pide un modo con `bpp_16` dieciseisavos de bit por píxel, con el
/// 0,6 % de margen del reloj.
pub fn ancho(pixel_khz: u32, bpp_16: u32) -> u16 {
    let bits = u128::from(pixel_khz) * u128::from(bpp_16) * 64 * 1006;
    u16::try_from(bits.div_ceil(16 * 8 * 54 * 1000 * 1000)).unwrap_or(u16::MAX)
}

/// Las ranuras que ocupan `pbn` en ese enlace, o `None` si no caben.
pub fn ranuras(pbn: u16, e: &Enlace) -> Option<u8> {
    let por_ranura = u64::from(e.velocidad.simbolo_khz) * u64::from(e.carriles);
    let n = (u64::from(pbn) * 54_000).div_ceil(por_ranura.max(1));
    u8::try_from(n).ok().filter(|n| *n <= RANURAS)
}
