//! Lectores de tarjetas inteligentes USB de la clase CCID (Rev. 1.1): con APDU
//! corta o extendida, o con TPDU (entonces el T=0 y el T=1 se hacen aquí), PPS,
//! parámetros, aviso de tarjeta y PIN en el teclado del lector.
//!
//! Declaración: `docs/declaraciones/ctl-periferico-ccid.md`.

#![no_std]
#![no_main]

extern crate alloc;

mod atr;
mod t0;
mod t1;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use atr::Atr;
use biblioteca as nv;
use biblioteca::interfaz::Paquete;
use comun_periferico::usb::{self, Entrada, Salida, Usb};
use controlador::avisos::Avisos;
use controlador::buses::usb::{Interfaz, TipoPunto, tipo};
use controlador::familias::periferico::{
    CambioPeriferico, ControladorPeriferico, EstadoRanura, Funcion, InfoLector, LectorTarjetas, PedidoPin, Periferico,
    ProtocoloTarjeta,
};
use controlador::familias::{Comun, Reanudacion};
use controlador::modulo::Diario;
use controlador::{Causa, Contexto, Fallo, Regla};
use nv::sinc::{Condvar, Mutex};
use nv::tiempo::{Duracion, Instante, plazo_en};

controlador::modulo! {
    nombre: "ctl-periferico-ccid",
    familia: Periferico,
    reglas: &[Regla::usb_interfaz(0x0b, 0x00, 0x00)],
    firmware: &[],
    iniciar: iniciar,
}

// Números de aviso.
const LLEGO: u32 = 0;
const SALIO: u32 = 1;
const RANURAS: u32 = 2;
const RETIRO: u32 = 3;

// Mensajes hacia el lector y desde él.
const PARAMETROS_PONER: u8 = 0x61;
const ENCENDER: u8 = 0x62;
const APAGAR: u8 = 0x63;
const ESTADO_RANURA: u8 = 0x65;
const PROPIA: u8 = 0x6b;
const PARAMETROS_LEER: u8 = 0x6c;
const SEGURO: u8 = 0x69;
const BLOQUE: u8 = 0x6f;
const ABORTAR: u8 = 0x72;
const R_DATOS: u8 = 0x80;
const R_RANURA: u8 = 0x81;
const R_PARAMETROS: u8 = 0x82;
const R_PROPIA: u8 = 0x83;
const CAMBIO_DE_RANURAS: u8 = 0x50;
const ERROR_DE_HARDWARE: u8 = 0x51;
/// El pedido de clase que acompaña a `ABORTAR`.
const PEDIDO_ABORTAR: u8 = 0x01;
const CABECERA: usize = 10;

// `dwFeatures`.
const AUTO_VOLTAJE: u32 = 0x08;
const AUTO_NEGOCIACION: u32 = 0x40;
const AUTO_PPS: u32 = 0x80;
const AUTO_IFSD: u32 = 0x400;
const NIVEL: u32 = 0x7_0000;
const NIVEL_TPDU: u32 = 0x1_0000;
const NIVEL_APDU_CORTA: u32 = 0x2_0000;
const NIVEL_APDU_EXTENDIDA: u32 = 0x4_0000;

const PLAZO_ORDEN_MS: u32 = 5_000;
const MAX_MENSAJE: usize = 65_544 + CABECERA;
const MAX_RESPUESTA: usize = 65_536 + 2;

/// El descriptor de clase del lector.
#[derive(Clone, Copy)]
struct Clase {
    ultima_ranura: u8,
    voltajes: u8,
    protocolos: u32,
    reloj_khz: u32,
    velocidad_maxima: u32,
    rasgos: u32,
    mensaje_maximo: usize,
    pin: u8,
}

fn clase(i: &Interfaz, config: &[u8]) -> Result<Clase, Fallo> {
    let es = |d: &&[u8]| d.len() >= 54 && d[1] == 0x21;
    let mut d = i.descriptores().find(es);
    // Algún lector lo pone fuera de su sitio: se busca en la configuración.
    if d.is_none() {
        let mut resto = config;
        while let Some(&n) = resto.first() {
            let n = usize::from(n);
            if n < 2 || n > resto.len() {
                break;
            }
            let (este, sigue) = resto.split_at(n);
            if es(&este) {
                d = Some(este);
                break;
            }
            resto = sigue;
        }
    }
    let d = d.ok_or_else(|| Fallo::protocolo("el lector no trae su descriptor de clase CCID"))?;
    let u32en = |p: usize| d.get(p..p + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    Ok(Clase {
        ultima_ranura: d[4].min(31),
        voltajes: d[5],
        protocolos: u32en(6),
        reloj_khz: u32en(10),
        velocidad_maxima: u32en(23),
        rasgos: u32en(40),
        mensaje_maximo: (u32en(44) as usize).clamp(CABECERA, MAX_MENSAJE),
        pin: d[52],
    })
}

struct Respuesta {
    tipo: u8,
    /// 0 activa, 1 presente, 2 sin tarjeta.
    tarjeta: u8,
    fallida: bool,
    error: u8,
    /// Encadenamiento en APDU extendida, o el protocolo en los parámetros.
    cadena: u8,
    datos: Vec<u8>,
}

fn texto_de_error(e: u8) -> &'static str {
    match e {
        0xff => "la orden se abortó",
        0xfe => "la tarjeta no contesta",
        0xfd => "error de paridad con la tarjeta",
        0xfc => "se perdieron datos de la tarjeta",
        0xfb => "error del lector",
        0xf8 | 0xf7 => "el ATR llegó mal",
        0xf6 => "el lector no habla el protocolo de la tarjeta",
        0xf5 => "el lector no da el voltaje de la tarjeta",
        0xf4 => "la tarjeta rompió el protocolo",
        0xf3 => "protocolo desactivado",
        0xf2 => "el lector está ocupado con la tarjeta",
        0xf0 => "venció el tiempo para teclear el PIN",
        0xef => "se canceló el PIN en el lector",
        0xe0 => "la ranura está ocupada",
        0x00 => "el lector no admite esa orden",
        _ => "el lector rechazó un parámetro",
    }
}

#[derive(Clone)]
struct Sesion {
    protocolo: u8,
    t1: t1::T1,
}

#[derive(Default)]
struct Cambios {
    cuenta: u64,
}

struct Ccid {
    usb: Arc<Usb>,
    avisos: Avisos,
    clase: Clase,
    interfaz: u16,
    entrada: Entrada,
    salida: Salida,
    interrupcion: Option<Entrada>,
    /// Una orden a la vez; guarda la secuencia.
    turno: Mutex<u8>,
    sesiones: Mutex<Vec<Option<Sesion>>>,
    cambios: Mutex<Cambios>,
    cambio: Condvar,
    retirado: AtomicBool,
}

impl Ccid {
    fn vivo(&self) -> Result<(), Fallo> {
        if self.retirado.load(Ordering::Acquire) {
            return Err(Fallo::ausente("el lector de tarjetas"));
        }
        Ok(())
    }

    fn ranura(&self, r: u8) -> Result<(), Fallo> {
        self.vivo()?;
        if r > self.clase.ultima_ranura {
            return Err(Fallo::nuevo(Causa::Argumento, format!("el lector no tiene la ranura {}", r)));
        }
        Ok(())
    }

    fn sesion(&self, r: u8) -> Result<Sesion, Fallo> {
        self.sesiones
            .tomar()
            .get(usize::from(r))
            .cloned()
            .flatten()
            .ok_or_else(|| Fallo::nuevo(Causa::Argumento, "la tarjeta no está encendida"))
    }

    fn guardar(&self, r: u8, s: Option<Sesion>) {
        if let Some(sitio) = self.sesiones.tomar().get_mut(usize::from(r)) {
            *sitio = s;
        }
    }

    /// Un mensaje entero del lector; `None` si no llegó nada en el plazo.
    fn mensaje(&self, plazo_ms: u32) -> Result<Option<Vec<u8>>, Fallo> {
        let Some(mut m) = self.entrada.paquete(plazo_ms)? else { return Ok(None) };
        if m.len() < CABECERA {
            return Err(Fallo::protocolo(format!("el lector mandó un mensaje de {} bytes", m.len())));
        }
        let largo = u32::from_le_bytes([m[1], m[2], m[3], m[4]]) as usize;
        if largo > MAX_MENSAJE - CABECERA {
            return Err(Fallo::protocolo(format!("el lector anuncia {} bytes", largo)));
        }
        while m.len() < CABECERA + largo {
            let Some(mas) = self.entrada.paquete(PLAZO_ORDEN_MS)? else {
                return Err(Fallo::plazo("el resto del mensaje del lector"));
            };
            m.extend_from_slice(&mas);
        }
        m.truncate(CABECERA + largo);
        Ok(Some(m))
    }

    fn mandar(&self, tipo: u8, ranura: u8, secuencia: u8, propios: [u8; 3], datos: &[u8]) -> Result<(), Fallo> {
        let mut m = Vec::with_capacity(CABECERA + datos.len());
        m.push(tipo);
        m.extend_from_slice(&(datos.len() as u32).to_le_bytes());
        m.extend_from_slice(&[ranura, secuencia, propios[0], propios[1], propios[2]]);
        m.extend_from_slice(datos);
        self.salida.escribir(&self.usb, &self.avisos, &m, true, PLAZO_ORDEN_MS)
    }

    /// Manda una orden y espera su respuesta. La secuencia la da el turno, que
    /// quien llama tiene tomado.
    fn orden(&self, secuencia: &mut u8, tipo_orden: u8, ranura: u8, propios: [u8; 3], datos: &[u8], plazo_ms: u32) -> Result<Respuesta, Fallo> {
        if datos.len() + CABECERA > self.clase.mensaje_maximo {
            return Err(Fallo::no_soportado("un mensaje mayor que lo que admite el lector"));
        }
        *secuencia = secuencia.wrapping_add(1);
        let s = *secuencia;
        // Lo atrasado de una orden anterior no es de esta.
        self.entrada.vaciar();
        self.mandar(tipo_orden, ranura, s, propios, datos)?;
        let mut limite = Instante::ahora() + Duracion::desde_ms(u64::from(plazo_ms));
        loop {
            let falta = limite.duracion_desde(Instante::ahora()).como_ms().min(u64::from(u32::MAX)) as u32;
            let Some(m) = self.mensaje(falta)? else {
                self.abortar(secuencia, ranura);
                return Err(Fallo::plazo("que el lector conteste"));
            };
            if m[5] != ranura || m[6] != s {
                continue;
            }
            // 2: pide más tiempo.
            if m[7] >> 6 == 2 {
                limite = Instante::ahora() + Duracion::desde_ms(u64::from(plazo_ms));
                continue;
            }
            return Ok(Respuesta {
                tipo: m[0],
                tarjeta: m[7] & 3,
                fallida: m[7] >> 6 == 1,
                error: m[8],
                cadena: m[9],
                datos: m.get(CABECERA..).unwrap_or_default().to_vec(),
            });
        }
    }

    /// El par de abortos: por el control y por el punto de salida.
    fn abortar(&self, secuencia: &mut u8, ranura: u8) {
        *secuencia = secuencia.wrapping_add(1);
        let s = *secuencia;
        let valor = u16::from(ranura) | u16::from(s) << 8;
        let _ = self.usb.control_salida(tipo::CLASE | tipo::INTERFAZ, PEDIDO_ABORTAR, valor, self.interfaz, &[]);
        if self.mandar(ABORTAR, ranura, s, [0; 3], &[]).is_err() {
            return;
        }
        // Puede contestar antes lo que quedó a medias.
        for _ in 0..8 {
            match self.mensaje(500) {
                Ok(Some(m)) if m[0] == R_RANURA && m[6] == s => return,
                Ok(Some(_)) => {}
                _ => return,
            }
        }
    }

    /// Como `orden`, exigiendo que salga bien y conteste lo que toca.
    fn exigir(&self, secuencia: &mut u8, tipo_orden: u8, ranura: u8, propios: [u8; 3], datos: &[u8], plazo_ms: u32, espera: u8) -> Result<Respuesta, Fallo> {
        let r = self.orden(secuencia, tipo_orden, ranura, propios, datos, plazo_ms)?;
        if r.tarjeta == 2 && (r.fallida || tipo_orden == ENCENDER) {
            self.guardar(ranura, None);
            return Err(Fallo::nuevo(Causa::Ausente, "no hay tarjeta en la ranura"));
        }
        if r.fallida {
            return Err(Fallo::nuevo(Causa::Rechazado, format!("{} (error {:#04x})", texto_de_error(r.error), r.error)));
        }
        if r.tipo != espera {
            return Err(Fallo::protocolo(format!("el lector contestó {:#04x} a la orden {:#04x}", r.tipo, tipo_orden)));
        }
        Ok(r)
    }

    fn bloque(&self, secuencia: &mut u8, ranura: u8, datos: &[u8], espera: u8, plazo_ms: u32) -> Result<Vec<u8>, Fallo> {
        Ok(self.exigir(secuencia, BLOQUE, ranura, [espera, 0, 0], datos, plazo_ms, R_DATOS)?.datos)
    }

    /// Una APDU a un lector que las lleva enteras, encadenando las extendidas.
    fn apdu(&self, secuencia: &mut u8, ranura: u8, tipo_orden: u8, datos: &[u8], plazo_ms: u32) -> Result<Vec<u8>, Fallo> {
        let tope = self.clase.mensaje_maximo - CABECERA;
        let extendido = self.clase.rasgos & NIVEL == NIVEL_APDU_EXTENDIDA;
        if datos.len() > tope && !extendido {
            return Err(Fallo::no_soportado("una APDU mayor que lo que admite el lector"));
        }
        let trozos: Vec<&[u8]> = datos.chunks(tope.max(1)).collect();
        let mut r = None;
        for (i, t) in trozos.iter().enumerate() {
            let nivel: u8 = match (i == 0, i + 1 == trozos.len()) {
                (true, true) => 0,
                (true, false) => 1,
                (false, true) => 2,
                (false, false) => 3,
            };
            let orden = if i == 0 { tipo_orden } else { BLOQUE };
            r = Some(self.exigir(secuencia, orden, ranura, [0, nivel, 0], t, plazo_ms, R_DATOS)?);
        }
        let mut r = r.ok_or_else(|| Fallo::nuevo(Causa::Argumento, "una APDU vacía"))?;
        let mut todo = core::mem::take(&mut r.datos);
        // 1 y 3: la respuesta sigue en otro mensaje.
        while extendido && matches!(r.cadena, 1 | 3) {
            r = self.exigir(secuencia, BLOQUE, ranura, [0, 0x10, 0], &[], plazo_ms, R_DATOS)?;
            if todo.len() + r.datos.len() > MAX_RESPUESTA || r.datos.is_empty() {
                return Err(Fallo::protocolo("el lector no termina de contestar"));
            }
            todo.append(&mut r.datos);
        }
        Ok(todo)
    }

    /// Pregunta los parámetros que el lector eligió solo.
    fn protocolo_del_lector(&self, secuencia: &mut u8, ranura: u8) -> Result<u8, Fallo> {
        let r = self.exigir(secuencia, PARAMETROS_LEER, ranura, [0; 3], &[], PLAZO_ORDEN_MS, R_PARAMETROS)?;
        Ok(r.cadena)
    }

    /// Después del ATR: protocolo, velocidad (PPS), parámetros y tamaño de bloque.
    fn negociar(&self, secuencia: &mut u8, ranura: u8, a: &Atr) -> Result<Sesion, Fallo> {
        let c = &self.clase;
        let admite = |p: u8| p < 2 && c.protocolos >> p & 1 != 0;
        let de_partida = a.protocolos.first().copied().unwrap_or(0);
        let especifico = a.ta2.map(|v| v & 0x0f);
        let protocolo = match especifico {
            Some(p) => Some(p).filter(|p| admite(*p)),
            None => a.protocolos.iter().copied().find(|p| admite(*p)),
        }
        .ok_or_else(|| Fallo::no_soportado("el protocolo de la tarjeta en este lector (solo T=0 y T=1)"))?;
        let t1 = t1::T1::nuevo(a.ifsc, a.crc);
        if c.rasgos & AUTO_NEGOCIACION != 0 {
            let protocolo = self.protocolo_del_lector(secuencia, ranura)?;
            return Ok(Sesion { protocolo, t1 });
        }
        // La velocidad que pide la tarjeta, si el lector llega.
        let implicitos = a.ta2.is_some_and(|v| v & 0x10 != 0);
        let ta1 = a
            .ta1
            .filter(|_| !implicitos)
            .filter(|&v| Atr::velocidad(v, c.reloj_khz).is_some_and(|b| u64::from(b) <= u64::from(c.velocidad_maxima) * 102 / 100))
            .unwrap_or(atr::TA1_DE_FABRICA);
        let hace_pps = c.rasgos & (AUTO_PPS | NIVEL_APDU_CORTA | NIVEL_APDU_EXTENDIDA) == 0;
        if hace_pps && especifico.is_none() && (protocolo != de_partida || ta1 != atr::TA1_DE_FABRICA) {
            let pps = [0xff, 0x10 | protocolo, ta1, 0xff ^ (0x10 | protocolo) ^ ta1];
            let eco = self.bloque(secuencia, ranura, &pps, 0, PLAZO_ORDEN_MS)?;
            if eco != pps {
                return Err(Fallo::protocolo(format!("la tarjeta no aceptó la velocidad {:#04x}", ta1)));
            }
        }
        let conv = u8::from(a.inversa) << 1;
        let guarda = a.tc1.unwrap_or(0);
        let parametros: Vec<u8> = if protocolo == 1 {
            let ifsc = a.ifsc.filter(|v| (1..=254).contains(v)).unwrap_or(32);
            alloc::vec![ta1, 0x10 | u8::from(a.crc) | conv, guarda, a.bwi_cwi.unwrap_or(0x4d), 0, ifsc, 0]
        } else {
            alloc::vec![ta1, conv, guarda, a.tc2.unwrap_or(10), 0]
        };
        self.exigir(secuencia, PARAMETROS_PONER, ranura, [protocolo, 0, 0], &parametros, PLAZO_ORDEN_MS, R_PARAMETROS)?;
        let mut s = Sesion { protocolo, t1 };
        if protocolo == 1 && c.rasgos & NIVEL == NIVEL_TPDU && c.rasgos & AUTO_IFSD == 0 {
            let mut canal = |b: &[u8], w: u8| self.bloque(secuencia, ranura, b, w, PLAZO_ORDEN_MS);
            s.t1.pedir_ifsd(&mut canal)?;
        }
        Ok(s)
    }

    /// Los voltajes que probar, de menor a mayor.
    fn voltajes(&self) -> Vec<u8> {
        if self.clase.rasgos & AUTO_VOLTAJE != 0 {
            return alloc::vec![0];
        }
        // 3: 1,8 V; 2: 3 V; 1: 5 V.
        let v: Vec<u8> = [(4u8, 3u8), (2, 2), (1, 1)].iter().filter(|(bit, _)| self.clase.voltajes & bit != 0).map(|(_, v)| *v).collect();
        if v.is_empty() { alloc::vec![1] } else { v }
    }

    fn cambio_de_ranuras(&self, m: &[u8]) {
        match m {
            [CAMBIO_DE_RANURAS, mapa @ ..] => {
                for r in 0..=self.clase.ultima_ranura {
                    let bits = mapa.get(usize::from(r / 4)).map_or(0, |b| b >> (2 * (r % 4)) & 3);
                    // Cambió o no está: lo encendido ya no vale.
                    if bits & 2 != 0 || bits & 1 == 0 {
                        self.guardar(r, None);
                    }
                }
            }
            [ERROR_DE_HARDWARE, ranura, ..] => self.guardar(*ranura, None),
            _ => return,
        }
        let mut c = self.cambios.tomar();
        c.cuenta = c.cuenta.wrapping_add(1);
        self.cambio.avisar_todos();
    }

    /// Qué ranuras tienen tarjeta, preguntando.
    fn presentes(&self) -> Result<u32, Fallo> {
        let mut turno = self.turno.tomar();
        let mut mapa = 0;
        for r in 0..=self.clase.ultima_ranura {
            let resp = self.orden(&mut turno, ESTADO_RANURA, r, [0; 3], &[], PLAZO_ORDEN_MS)?;
            if resp.tarjeta != 2 {
                mapa |= 1u32 << r;
            }
        }
        Ok(mapa)
    }

    fn pin(&self, ranura: u8, pedido: &PedidoPin, cambiar: bool) -> Result<Vec<u8>, Fallo> {
        self.ranura(ranura)?;
        let bit = if cambiar { 2 } else { 1 };
        if self.clase.pin & bit == 0 {
            return Err(Fallo::no_soportado("el PIN en el teclado: el lector no lo tiene"));
        }
        if pedido.plantilla.len() < 4 || pedido.minimo == 0 || pedido.minimo > pedido.maximo || pedido.posicion > 15 {
            return Err(Fallo::nuevo(Causa::Argumento, "un pedido de PIN imposible"));
        }
        let mut sesion = self.sesion(ranura)?;
        // Unidades en bytes, justificado a la izquierda, en ASCII o BCD.
        let formato = 0x80 | pedido.posicion << 3 | if pedido.bcd { 1 } else { 2 };
        // El hueco es lo que la plantilla trae en sus datos; sin datos, el
        // lector añade el PIN con su largo.
        let hueco = pedido.plantilla.len().saturating_sub(5 + usize::from(pedido.posicion));
        let bloque = hueco.min(if pedido.bcd { usize::from(pedido.maximo).div_ceil(2) } else { usize::from(pedido.maximo) }).min(15) as u8;
        // Terminan la tecla de validar y, con un solo largo posible, el máximo.
        let validar = 0x02 | u8::from(pedido.minimo == pedido.maximo);
        let mut d = alloc::vec![u8::from(cambiar), pedido.segundos, formato, bloque, 0];
        if cambiar {
            d.extend_from_slice(&[pedido.posicion, pedido.posicion_nuevo]);
        }
        d.extend_from_slice(&[pedido.maximo, pedido.minimo]);
        if cambiar {
            // Pide el actual, el nuevo y repetirlo, con los mensajes del lector.
            d.extend_from_slice(&[0x03, validar, 0x03, 0x09, 0x04, 0, 1, 2]);
        } else {
            d.extend_from_slice(&[validar, 0xff, 0x09, 0x04, 0]);
        }
        let por_bloques = self.clase.rasgos & NIVEL == NIVEL_TPDU;
        let prologo = if por_bloques && sesion.protocolo == 1 { sesion.t1.prologo(&pedido.plantilla)? } else { [0; 3] };
        d.extend_from_slice(&prologo);
        d.extend_from_slice(&pedido.plantilla);
        let plazo = (u32::from(pedido.segundos).max(30) + 60) * 1000;
        let mut turno = self.turno.tomar();
        let llegado = self.exigir(&mut turno, SEGURO, ranura, [0; 3], &d, plazo, R_DATOS)?.datos;
        if !(por_bloques && sesion.protocolo == 1) {
            return Ok(llegado);
        }
        // El lector mandó el bloque I: la respuesta de la tarjeta es un bloque.
        let mut canal = |b: &[u8], w: u8| self.bloque(&mut turno, ranura, b, w, PLAZO_ORDEN_MS);
        let r = sesion.t1.seguir(&pedido.plantilla, llegado, &mut canal);
        self.guardar(ranura, Some(sesion));
        r
    }
}

impl LectorTarjetas for Ccid {
    fn info(&self) -> InfoLector {
        let nombre = {
            let a = self.usb.aparato();
            let (fabricante, producto, _) = a.textos();
            format!("{} {}", fabricante, producto)
        };
        InfoLector {
            nombre,
            ranuras: self.clase.ultima_ranura + 1,
            pin_verificar: self.clase.pin & 1 != 0,
            pin_modificar: self.clase.pin & 2 != 0,
            apdu_extendida: self.clase.rasgos & NIVEL != NIVEL_APDU_CORTA,
        }
    }

    fn estado(&self, ranura: u8) -> Result<EstadoRanura, Fallo> {
        self.ranura(ranura)?;
        let mut turno = self.turno.tomar();
        let r = self.orden(&mut turno, ESTADO_RANURA, ranura, [0; 3], &[], PLAZO_ORDEN_MS)?;
        Ok(match r.tarjeta {
            0 => EstadoRanura::Activa,
            1 => EstadoRanura::Presente,
            _ => EstadoRanura::Vacia,
        })
    }

    fn encender(&self, ranura: u8) -> Result<Vec<u8>, Fallo> {
        self.ranura(ranura)?;
        let mut turno = self.turno.tomar();
        self.guardar(ranura, None);
        let mut ultimo = Fallo::nuevo(Causa::Rechazado, "la tarjeta no se enciende");
        for voltaje in self.voltajes() {
            match self.exigir(&mut turno, ENCENDER, ranura, [voltaje, 0, 0], &[], PLAZO_ORDEN_MS, R_DATOS) {
                Ok(r) => {
                    let hecho = Atr::leer(&r.datos).and_then(|a| self.negociar(&mut turno, ranura, &a));
                    match hecho {
                        Ok(s) => {
                            self.guardar(ranura, Some(s));
                            return Ok(r.datos);
                        }
                        Err(f) => {
                            let _ = self.orden(&mut turno, APAGAR, ranura, [0; 3], &[], PLAZO_ORDEN_MS);
                            return Err(f);
                        }
                    }
                }
                Err(f) if f.causa == Causa::Ausente => return Err(f),
                Err(f) => {
                    // Antes de probar otro voltaje, se le quita el que tenga.
                    let _ = self.orden(&mut turno, APAGAR, ranura, [0; 3], &[], PLAZO_ORDEN_MS);
                    ultimo = f;
                }
            }
        }
        Err(ultimo)
    }

    fn apagar(&self, ranura: u8) -> Result<(), Fallo> {
        self.ranura(ranura)?;
        let mut turno = self.turno.tomar();
        self.guardar(ranura, None);
        let r = self.orden(&mut turno, APAGAR, ranura, [0; 3], &[], PLAZO_ORDEN_MS)?;
        if r.fallida && r.tarjeta != 2 {
            return Err(Fallo::nuevo(Causa::Rechazado, texto_de_error(r.error)));
        }
        Ok(())
    }

    fn protocolo(&self, ranura: u8) -> Result<ProtocoloTarjeta, Fallo> {
        self.ranura(ranura)?;
        Ok(if self.sesion(ranura)?.protocolo == 1 { ProtocoloTarjeta::T1 } else { ProtocoloTarjeta::T0 })
    }

    fn transmitir(&self, ranura: u8, apdu: &[u8], plazo_ms: u32) -> Result<Vec<u8>, Fallo> {
        self.ranura(ranura)?;
        if apdu.len() < 4 || apdu.len() > 65_544 {
            return Err(Fallo::nuevo(Causa::Argumento, format!("una APDU de {} bytes", apdu.len())));
        }
        let plazo_ms = plazo_ms.max(PLAZO_ORDEN_MS);
        let mut turno = self.turno.tomar();
        let mut sesion = self.sesion(ranura)?;
        if self.clase.rasgos & NIVEL != NIVEL_TPDU {
            return self.apdu(&mut turno, ranura, BLOQUE, apdu, plazo_ms);
        }
        if sesion.protocolo == 1 {
            let mut canal = |b: &[u8], w: u8| self.bloque(&mut turno, ranura, b, w, plazo_ms);
            let r = sesion.t1.intercambiar(apdu, &mut canal);
            // Las secuencias cambian aunque haya fallado.
            if self.sesion(ranura).is_ok() {
                self.guardar(ranura, Some(sesion));
            }
            return r;
        }
        let mut canal = |t: &[u8]| self.bloque(&mut turno, ranura, t, 0, plazo_ms);
        t0::transmitir(apdu, &mut canal)
    }

    fn esperar_cambio(&self, plazo_ms: u32) -> Result<bool, Fallo> {
        self.vivo()?;
        let limite = Instante::ahora() + Duracion::desde_ms(u64::from(plazo_ms));
        if self.interrupcion.is_some() {
            let plazo = plazo_en(Duracion::desde_ms(u64::from(plazo_ms)));
            let mut c = self.cambios.tomar();
            let antes = c.cuenta;
            loop {
                self.vivo()?;
                if c.cuenta != antes {
                    return Ok(true);
                }
                let (nuevo, vencido) = self.cambio.esperar_hasta(c, plazo);
                c = nuevo;
                if vencido {
                    return Ok(c.cuenta != antes);
                }
            }
        }
        // Sin punto de interrupción, se pregunta.
        let antes = self.presentes()?;
        loop {
            if self.presentes()? != antes {
                return Ok(true);
            }
            if limite.vencido() {
                return Ok(false);
            }
            controlador::espera::pausa_ms(250);
            self.vivo()?;
        }
    }

    fn verificar_pin(&self, ranura: u8, pedido: &PedidoPin) -> Result<Vec<u8>, Fallo> {
        self.pin(ranura, pedido, false)
    }

    fn modificar_pin(&self, ranura: u8, pedido: &PedidoPin) -> Result<Vec<u8>, Fallo> {
        self.pin(ranura, pedido, true)
    }

    fn orden_propia(&self, datos: &[u8], plazo_ms: u32) -> Result<Vec<u8>, Fallo> {
        self.vivo()?;
        let mut turno = self.turno.tomar();
        Ok(self.exigir(&mut turno, PROPIA, 0, [0; 3], datos, plazo_ms.max(1_000), R_PROPIA)?.datos)
    }
}

struct Controlador {
    nombre: String,
    lector: Arc<Ccid>,
    diario: Diario,
}

impl Controlador {
    fn parar(&self) {
        let l = &self.lector;
        l.entrada.parar(&l.usb);
        if let Some(i) = &l.interrupcion {
            i.parar(&l.usb);
        }
    }

    fn arrancar(&self) -> Result<(), Fallo> {
        let l = &self.lector;
        l.entrada.arrancar(&l.usb, &l.avisos)?;
        if let Some(i) = &l.interrupcion {
            i.arrancar(&l.usb, &l.avisos)?;
        }
        Ok(())
    }
}

impl Comun for Controlador {
    fn describir(&self) -> String {
        let c = &self.lector.clase;
        let nivel = match c.rasgos & NIVEL {
            NIVEL_APDU_EXTENDIDA => "APDU extendida",
            NIVEL_APDU_CORTA => "APDU corta",
            NIVEL_TPDU => "TPDU",
            _ => "carácter",
        };
        format!("{}: {} ranura(s), {}", self.nombre, c.ultima_ranura + 1, nivel)
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.lector.retirado.load(Ordering::Acquire) || self.lector.usb.aparato().ausente()
    }

    fn suspender(&mut self) -> Vec<String> {
        self.parar();
        // Al volver, las tarjetas hay que encenderlas de nuevo.
        for r in 0..=self.lector.clase.ultima_ranura {
            self.lector.guardar(r, None);
        }
        let mut notas = alloc::vec![String::from("sesiones con las tarjetas olvidadas")];
        if let Err(f) = self.lector.usb.aparato().suspender(false) {
            notas.push(format!("no se pudo suspender el puerto USB: {}", f));
        }
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.lector.usb.aparato().reanudar()?;
        self.arrancar()?;
        Ok(Reanudacion::default())
    }
}

impl ControladorPeriferico for Controlador {
    fn funciones(&mut self) -> Vec<(String, Funcion)> {
        alloc::vec![(String::from("0"), Funcion::Tarjetas(Arc::clone(&self.lector) as Arc<dyn LectorTarjetas>))]
    }

    fn atender(&mut self, numero: u32, paquete: &Paquete) -> Vec<CambioPeriferico> {
        let l = &self.lector;
        let id = paquete.datos[0];
        match numero {
            LLEGO => l.entrada.atender(&l.usb, &l.avisos, id, |_| {}),
            SALIO => l.salida.atender(&l.usb, id),
            RANURAS => {
                if let Some(i) = &l.interrupcion {
                    i.atender(&l.usb, &l.avisos, id, |d| {
                        l.cambio_de_ranuras(d);
                        d.clear();
                    });
                }
            }
            RETIRO => {
                l.retirado.store(true, Ordering::Release);
                self.parar();
                self.lector.cambio.avisar_todos();
            }
            _ => {}
        }
        Vec::new()
    }
}

impl Drop for Controlador {
    fn drop(&mut self) {
        self.lector.retirado.store(true, Ordering::Release);
        self.parar();
        self.lector.cambio.avisar_todos();
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPeriferico>, Fallo> {
    let Contexto { nombre, aparato, avisos, mut diario, .. } = contexto;
    let aparato = aparato.usb()?;
    let interfaz = usb::primera(&*aparato)?;
    let clase = clase(&interfaz, &aparato.descriptores().1)?;
    let nivel = clase.rasgos & NIVEL;
    if nivel == 0 {
        return Err(Fallo::no_soportado("un lector CCID de nivel carácter"));
    }
    let (entrada, salida) = usb::bulk(&interfaz)?;
    let interrupcion = interfaz
        .punto(TipoPunto::Interrupcion, true)
        .map(|p| Entrada::nueva(p.direccion, usize::from(p.paquete_maximo).max(8), RANURAS, 1));
    let largo = usb::largo_de_lectura(&entrada, clase.mensaje_maximo.clamp(512, 4096));
    let ranuras = usize::from(clase.ultima_ranura) + 1;
    let usb = Arc::new(Usb::nuevo(aparato));
    let lector = Arc::new(Ccid {
        usb: Arc::clone(&usb),
        avisos: avisos.duplicar()?,
        clase,
        interfaz: u16::from(interfaz.numero),
        entrada: Entrada::nueva(entrada.direccion, largo, LLEGO, 1),
        salida: Salida::nueva(salida.direccion, 4096, SALIO),
        interrupcion,
        turno: Mutex::new(0),
        sesiones: Mutex::new(alloc::vec![None; ranuras]),
        cambios: Mutex::new(Cambios::default()),
        cambio: Condvar::new(),
        retirado: AtomicBool::new(false),
    });
    usb.aparato().avisar_retiro(&avisos, RETIRO)?;
    diario.anotar(format!("{}: {} ranura(s)", nombre, ranuras));
    let c = Controlador { nombre, lector, diario };
    c.arrancar()?;
    Ok(Box::new(c))
}
