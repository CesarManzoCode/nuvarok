//! Los controladores NXP (NPC100, PN547, PN7120, PN7150…) con NCI sobre I²C,
//! como los declara el ACPI: paquetes de tres bytes de cabecera y los pines de
//! interrupción, firmware y encendido. Leen etiquetas y se presentan como una
//! de tipo 4 (modo de escucha, con el ISO-DEP que hace el chip).

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::buses::acpi::Recurso;
use controlador::buses::gpio::LineaGpio;
use controlador::buses::i2c::{AparatoI2c, Tramo};
use controlador::familias::periferico::{Etiqueta, InfoNfc, LectorNfc, TipoEtiqueta};
use controlador::modulo::Diario;
use controlador::{Causa, Fallo};
use biblioteca::sinc::Mutex;
use biblioteca::tiempo::{Duracion, Instante};
use nfc::emulacion::Tipo4;

use crate::Lector;

const PLAZO_BUS_MS: u32 = 100;
const PLAZO_ORDEN_MS: u64 = 1_000;
const MAX_RESPUESTA: usize = 65_538;
/// Notificaciones que se guardan sin atender.
const MAX_COLA: usize = 16;

// Tipos de paquete (MT).
const DATOS: u8 = 0;
const RESPUESTA: u8 = 2;
const NOTIFICACION: u8 = 3;
/// El paquete sigue en otro.
const SIGUE: u8 = 0x10;

// Grupos y órdenes.
const NUCLEO: u8 = 0x0;
const RF: u8 = 0x1;
const REINICIAR: u8 = 0x00;
const INICIAR: u8 = 0x01;
const CREDITOS: u8 = 0x06;
const CONFIGURAR: u8 = 0x02;
/// `RF_SET_LISTEN_MODE_ROUTING`.
const ENRUTAR: u8 = 0x01;
const ERROR_DE_INTERFAZ: u8 = 0x08;
const MAPA: u8 = 0x00;
const DESCUBRIR: u8 = 0x03;
const ELEGIR: u8 = 0x04;
const ACTIVADO: u8 = 0x05;
const DESACTIVAR: u8 = 0x06;

// Interfaces y protocolos de radio.
const INTERFAZ_TRAMA: u8 = 0x01;
const INTERFAZ_ISO_DEP: u8 = 0x02;
const PROTOCOLO_T1: u8 = 0x01;
const PROTOCOLO_T2: u8 = 0x02;
const PROTOCOLO_T3: u8 = 0x03;
const PROTOCOLO_ISO_DEP: u8 = 0x04;
const PROTOCOLO_T5: u8 = 0x06;

// Tecnologías de sondeo.
const A: u8 = 0x00;
const B: u8 = 0x01;
const F: u8 = 0x02;
const V: u8 = 0x06;
/// Escuchar como etiqueta A pasiva.
const ESCUCHA_A: u8 = 0x80;

// Para escuchar: lo que dice el SAK (ISO-DEP) y a quién va (a este equipo,
// encendido).
const PARAMETRO_SEL_INFO: u8 = 0x32;
const SEL_INFO_ISO_DEP: u8 = 0x20;
const RUTA_POR_PROTOCOLO: u8 = 0x01;
const EQUIPO: u8 = 0x00;
const ENCENDIDO: u8 = 0x01;

#[derive(Clone, Copy)]
struct Activa {
    protocolo: u8,
    tipo: TipoEtiqueta,
    /// Datos por paquete hacia la etiqueta.
    trozo: usize,
    creditos: u8,
}

struct Interno {
    i2c: Box<dyn AparatoI2c>,
    /// La línea de interrupción; sin ella se pregunta leyendo.
    irq: Option<Box<dyn LineaGpio>>,
    firmware: Box<dyn LineaGpio>,
    encendido: Box<dyn LineaGpio>,
    cola: VecDeque<Vec<u8>>,
    activa: Option<Activa>,
    version: u8,
    iso_dep: bool,
}

fn pausa(ms: u32) {
    controlador::espera::pausa_ms(u64::from(ms));
}

impl Interno {
    fn enviar(&mut self, paquete: &[u8]) -> Result<(), Fallo> {
        if self.i2c.escribir(paquete, PLAZO_BUS_MS).is_ok() {
            return Ok(());
        }
        // Estaba en reposo: se despierta con el primer intento.
        pausa(110);
        self.i2c.escribir(paquete, PLAZO_BUS_MS)
    }

    fn recibir(&mut self, limite: Instante) -> Result<Option<Vec<u8>>, Fallo> {
        loop {
            let hay = match &self.irq {
                Some(l) => l.leer()?,
                None => true,
            };
            if hay {
                let mut h = [0u8; 3];
                match self.i2c.transferir(&mut [Tramo::Leer(&mut h)], PLAZO_BUS_MS) {
                    Ok(()) if h != [0xff; 3] && h != [0; 3] => {
                        let mut p = h.to_vec();
                        if h[2] != 0 {
                            p.resize(3 + usize::from(h[2]), 0);
                            self.i2c.transferir(&mut [Tramo::Leer(&mut p[3..])], PLAZO_BUS_MS)?;
                        }
                        return Ok(Some(p));
                    }
                    Ok(()) => {}
                    Err(f) if self.irq.is_some() => return Err(f),
                    // Sin línea, no contestar es no tener nada.
                    Err(_) => {}
                }
            }
            if limite.vencido() {
                return Ok(None);
            }
            pausa(if hay { 5 } else { 2 });
        }
    }

    fn guardar(&mut self, p: Vec<u8>) {
        if self.cola.len() >= MAX_COLA {
            self.cola.pop_front();
        }
        self.cola.push_back(p);
    }

    /// Manda una orden y devuelve la carga de su respuesta.
    fn orden(&mut self, grupo: u8, orden: u8, datos: &[u8]) -> Result<Vec<u8>, Fallo> {
        let mut p = alloc::vec![0x20 | grupo, orden, datos.len() as u8];
        p.extend_from_slice(datos);
        self.enviar(&p)?;
        let limite = Instante::ahora() + Duracion::desde_ms(PLAZO_ORDEN_MS);
        loop {
            let Some(r) = self.recibir(limite)? else {
                return Err(Fallo::plazo(&format!("la respuesta NCI a {}/{:#04x}", grupo, orden)));
            };
            match r[0] >> 5 {
                RESPUESTA if r[0] & 0x0f == grupo && r[1] & 0x3f == orden => return Ok(r[3..].to_vec()),
                NOTIFICACION => self.guardar(r),
                _ => {}
            }
        }
    }

    /// Como `orden`, exigiendo el estado cero.
    fn exigir(&mut self, grupo: u8, orden: u8, datos: &[u8]) -> Result<Vec<u8>, Fallo> {
        let r = self.orden(grupo, orden, datos)?;
        match r.first() {
            Some(0) => Ok(r),
            e => Err(Fallo::nuevo(Causa::Rechazado, format!("el chip NFC contestó {:?} a la orden NCI {}/{:#04x}", e, grupo, orden))),
        }
    }

    /// La siguiente notificación, de las guardadas o del bus.
    fn notificacion(&mut self, limite: Instante) -> Result<Option<Vec<u8>>, Fallo> {
        if let Some(p) = self.cola.pop_front() {
            return Ok(Some(p));
        }
        loop {
            match self.recibir(limite)? {
                Some(p) if p[0] >> 5 == NOTIFICACION => return Ok(Some(p)),
                Some(_) => {}
                None => return Ok(None),
            }
        }
    }

    fn arrancar(&mut self) -> Result<(), Fallo> {
        self.firmware.escribir(false)?;
        self.encendido.escribir(false)?;
        pausa(10);
        self.encendido.escribir(true)?;
        pausa(15);
        self.cola.clear();
        self.activa = None;
        // Reinicio con la configuración de fábrica.
        let r = self.exigir(NUCLEO, REINICIAR, &[0x01])?;
        self.version = if r.len() == 1 {
            // NCI 2: la versión viene en la notificación que sigue.
            let limite = Instante::ahora() + Duracion::desde_ms(PLAZO_ORDEN_MS);
            loop {
                let Some(n) = self.notificacion(limite)? else { return Err(Fallo::plazo("el aviso de reinicio del chip NFC")) };
                if n[0] & 0x0f == NUCLEO && n[1] & 0x3f == REINICIAR {
                    break n.get(5).copied().unwrap_or(0x20);
                }
            }
        } else {
            r.get(1).copied().unwrap_or(0x10)
        };
        let nueva = self.version & 0x20 != 0;
        let r = self.exigir(NUCLEO, INICIAR, if nueva { &[0, 0] } else { &[] })?;
        // Las interfaces de radio que sabe: en NCI 2 con sus extensiones.
        let mut iso_dep = false;
        if nueva {
            let n = r.get(13).copied().unwrap_or(0);
            let mut pos = 14;
            for _ in 0..n {
                let Some(&[interfaz, extensiones]) = r.get(pos..pos + 2) else { break };
                iso_dep |= interfaz == INTERFAZ_ISO_DEP;
                pos += 2 + usize::from(extensiones);
            }
        } else {
            let n = usize::from(r.get(5).copied().unwrap_or(0));
            iso_dep = r.get(6..6 + n).is_some_and(|i| i.contains(&INTERFAZ_ISO_DEP));
        }
        if iso_dep {
            // ISO-DEP lo hace el chip, al leer y al emular.
            self.exigir(RF, MAPA, &[1, PROTOCOLO_ISO_DEP, 0x03, INTERFAZ_ISO_DEP])?;
        }
        self.iso_dep = iso_dep;
        Ok(())
    }

    fn desactivar(&mut self) {
        self.activa = None;
        // A reposo; la notificación que sigue no importa.
        let _ = self.orden(RF, DESACTIVAR, &[0x00]);
        self.cola.clear();
    }

    /// La etiqueta y lo que hace falta para hablarle, según la notificación de
    /// activación.
    fn activada(&mut self, d: &[u8]) -> Option<Etiqueta> {
        let [_, _, protocolo, tecnologia, maximo, creditos, n, ref resto @ ..] = *d else { return None };
        let (p, resto) = resto.split_at_checked(usize::from(n))?;
        let mut e = Etiqueta::default();
        match tecnologia {
            A => {
                let [a, b, largo, ref r @ ..] = *p else { return None };
                let (uid, r) = r.split_at_checked(usize::from(largo))?;
                e.atq = alloc::vec![a, b];
                e.uid = uid.to_vec();
                if let [n, sak, ..] = *r
                    && n > 0
                {
                    e.sak = alloc::vec![sak];
                }
            }
            B => {
                // SENSB_RES sin el byte de respuesta.
                let r = p.get(1..)?;
                e.uid = r.get(..4)?.to_vec();
                e.atq = alloc::vec![0x50];
                e.atq.extend_from_slice(r);
            }
            F => {
                // Velocidad, largo y SENSF_RES desde el IDm.
                let r = p.get(2..)?;
                e.uid = r.get(..8)?.to_vec();
                e.sak = r.get(16..18).unwrap_or_default().to_vec();
            }
            V => e.uid = p.get(2..10)?.to_vec(),
            _ => return None,
        }
        // Tecnología y velocidades de datos, y los parámetros de activación.
        if protocolo == PROTOCOLO_ISO_DEP
            && let Some(&largo) = resto.get(3)
        {
            e.ats = resto.get(4..4 + usize::from(largo)).unwrap_or_default().to_vec();
        }
        e.tipo = match protocolo {
            PROTOCOLO_T1 => TipoEtiqueta::Tipo1,
            PROTOCOLO_T2 => TipoEtiqueta::Tipo2,
            PROTOCOLO_T3 => TipoEtiqueta::Tipo3,
            PROTOCOLO_ISO_DEP if tecnologia == B => TipoEtiqueta::Tipo4B,
            PROTOCOLO_ISO_DEP => TipoEtiqueta::Tipo4A,
            PROTOCOLO_T5 => TipoEtiqueta::Tipo5,
            _ => TipoEtiqueta::Otra,
        };
        self.activa = Some(Activa { protocolo, tipo: e.tipo, trozo: usize::from(maximo).max(1), creditos });
        Some(e)
    }

    fn buscar(&mut self, limite: Instante) -> Result<Option<Etiqueta>, Fallo> {
        if self.activa.is_some() {
            self.desactivar();
        }
        self.cola.clear();
        self.exigir(RF, DESCUBRIR, &[4, A, 1, B, 1, F, 1, V, 1])?;
        // Con varias etiquetas delante se elige la primera.
        let mut primera = None;
        loop {
            let Some(n) = self.notificacion(limite)? else {
                self.desactivar();
                return Ok(None);
            };
            if n[0] & 0x0f != RF {
                continue;
            }
            let carga = &n[3..];
            match n[1] & 0x3f {
                ACTIVADO => {
                    if let Some(mut e) = self.activada(carga) {
                        // En las de tipo 1 el UID lo da RID.
                        if e.tipo == TipoEtiqueta::Tipo1 && e.uid.len() < 4 {
                            let r = self.intercambiar(&[0x78, 0, 0, 0, 0, 0, 0], 500)?;
                            e.uid = r.get(2..6).unwrap_or_default().to_vec();
                        }
                        return Ok(Some(e));
                    }
                    self.desactivar();
                    return Err(Fallo::protocolo("el chip NFC avisó de una etiqueta que no se entiende"));
                }
                DESCUBRIR => {
                    if let [id, protocolo, ..] = *carga {
                        primera.get_or_insert((id, protocolo));
                    }
                    // 2: faltan más por avisar.
                    if carga.last() != Some(&2)
                        && let Some((id, protocolo)) = primera
                    {
                        let interfaz = if protocolo == PROTOCOLO_ISO_DEP { INTERFAZ_ISO_DEP } else { INTERFAZ_TRAMA };
                        self.exigir(RF, ELEGIR, &[id, protocolo, interfaz])?;
                    }
                }
                _ => {}
            }
        }
    }

    /// Atiende una notificación que llega en medio de un intercambio.
    fn en_intercambio(&mut self, n: &[u8]) -> Result<(), Fallo> {
        match (n[0] & 0x0f, n[1] & 0x3f) {
            (NUCLEO, CREDITOS) => {
                if let (Some(a), [_, 0, c, ..]) = (self.activa.as_mut(), &n[3..]) {
                    a.creditos = a.creditos.saturating_add(*c);
                }
                Ok(())
            }
            (NUCLEO, ERROR_DE_INTERFAZ) => Err(Fallo::protocolo("la etiqueta no contestó bien")),
            (RF, DESACTIVAR) => {
                self.activa = None;
                Err(Fallo::nuevo(Causa::Ausente, "la etiqueta se fue"))
            }
            _ => Ok(()),
        }
    }

    /// Un mensaje por la conexión de datos, troceado: un crédito por paquete
    /// (0xFF es sin control).
    fn mandar(&mut self, datos: &[u8], trozo: usize, limite: Instante) -> Result<(), Fallo> {
        let mut trozos = datos.chunks(trozo).peekable();
        while let Some(t) = trozos.next() {
            while self.activa.is_some_and(|a| a.creditos == 0) {
                let Some(n) = self.notificacion(limite)? else { return Err(Fallo::plazo("crédito del chip NFC")) };
                self.en_intercambio(&n)?;
            }
            let mas = if trozos.peek().is_some() { SIGUE } else { 0 };
            let mut p = alloc::vec![mas, 0, t.len() as u8];
            p.extend_from_slice(t);
            self.enviar(&p)?;
            if let Some(a) = self.activa.as_mut()
                && a.creditos != 0xff
            {
                a.creditos = a.creditos.saturating_sub(1);
            }
        }
        Ok(())
    }

    /// Se presenta como una etiqueta de tipo 4 hasta que la lean entera y se
    /// vayan, o venza el plazo.
    fn emular(&mut self, tipo4: &mut Tipo4, limite: Instante) -> Result<(), Fallo> {
        if !self.iso_dep {
            return Err(Fallo::no_soportado("emular una etiqueta con un chip sin ISO-DEP"));
        }
        if self.activa.is_some() {
            self.desactivar();
        }
        self.exigir(NUCLEO, CONFIGURAR, &[1, PARAMETRO_SEL_INFO, 1, SEL_INFO_ISO_DEP])?;
        self.exigir(RF, ENRUTAR, &[0, 1, RUTA_POR_PROTOCOLO, 3, EQUIPO, ENCENDIDO, PROTOCOLO_ISO_DEP])?;
        self.cola.clear();
        self.exigir(RF, DESCUBRIR, &[1, ESCUCHA_A, 1])?;
        let r = self.escuchar(tipo4, limite);
        self.desactivar();
        r
    }

    fn escuchar(&mut self, tipo4: &mut Tipo4, limite: Instante) -> Result<(), Fallo> {
        let mut apdu = Vec::new();
        loop {
            if limite.vencido() {
                return Ok(());
            }
            let p = match self.cola.pop_front() {
                Some(p) => p,
                None => match self.recibir(limite)? {
                    Some(p) => p,
                    None => return Ok(()),
                },
            };
            match p[0] >> 5 {
                NOTIFICACION if p[0] & 0x0f == RF && p[1] & 0x3f == ACTIVADO => {
                    if let [_, _, PROTOCOLO_ISO_DEP, ESCUCHA_A, maximo, creditos, ..] = p[3..] {
                        apdu.clear();
                        let trozo = usize::from(maximo).max(1);
                        self.activa = Some(Activa { protocolo: PROTOCOLO_ISO_DEP, tipo: TipoEtiqueta::Tipo4A, trozo, creditos });
                    }
                }
                // Quien leía se fue (o el enlace falló): se sigue escuchando.
                NOTIFICACION => match self.en_intercambio(&p) {
                    Err(f) if f.causa != Causa::Ausente && f.causa != Causa::Protocolo => return Err(f),
                    Err(_) if tipo4.leido() => return Ok(()),
                    _ => {}
                },
                DATOS if p[0] & 0x0f == 0 => {
                    let Some(activa) = self.activa else { continue };
                    if apdu.len() + p.len() > MAX_RESPUESTA {
                        return Err(Fallo::protocolo("el lector no termina su orden"));
                    }
                    apdu.extend_from_slice(&p[3..]);
                    if p[0] & SIGUE != 0 {
                        continue;
                    }
                    let contesta = tipo4.responder(&apdu);
                    apdu.clear();
                    match self.mandar(&contesta, activa.trozo, limite) {
                        Err(f) if f.causa != Causa::Ausente => return Err(f),
                        _ => {}
                    }
                }
                _ => {}
            }
        }
    }

    fn intercambiar(&mut self, datos: &[u8], plazo_ms: u32) -> Result<Vec<u8>, Fallo> {
        let Some(activa) = self.activa else {
            return Err(Fallo::nuevo(Causa::Argumento, "no hay una etiqueta activada"));
        };
        let limite = Instante::ahora() + Duracion::desde_ms(u64::from(plazo_ms.max(100)));
        self.mandar(datos, activa.trozo, limite)?;
        let mut r = Vec::new();
        loop {
            let Some(p) = self.recibir(limite)? else { return Err(Fallo::plazo("que la etiqueta conteste")) };
            match p[0] >> 5 {
                DATOS if p[0] & 0x0f == 0 => {
                    if r.len() + p.len() > MAX_RESPUESTA {
                        return Err(Fallo::protocolo("la etiqueta no termina de contestar"));
                    }
                    r.extend_from_slice(&p[3..]);
                    if p[0] & SIGUE == 0 {
                        break;
                    }
                }
                NOTIFICACION => self.en_intercambio(&p)?,
                _ => {}
            }
        }
        // En la interfaz de tramas va al final el estado de la recepción.
        if activa.protocolo != PROTOCOLO_ISO_DEP {
            match r.pop() {
                Some(0) => {}
                e => return Err(Fallo::protocolo(format!("la etiqueta contestó mal (estado {:?})", e))),
            }
            // Tipo 2: ACK (0x0A) no trae datos.
            if activa.tipo == TipoEtiqueta::Tipo2 && r.len() == 1 {
                if r[0] & 0x0f != 0x0a {
                    return Err(Fallo::nuevo(Causa::Rechazado, format!("la etiqueta contestó NAK {:#x}", r[0] & 0x0f)));
                }
                r.clear();
            }
        }
        Ok(r)
    }
}

pub struct Nci {
    interno: Mutex<Interno>,
}

impl Nci {
    pub fn nuevo(i2c: Box<dyn AparatoI2c>, diario: &mut Diario) -> Result<Nci, Fallo> {
        let acpi = i2c.acpi().ok_or_else(|| Fallo::no_soportado("un NXP NCI que no declara el ACPI"))?;
        let recursos = acpi.recursos()?;
        // Los recursos GPIO en orden: interrupción, firmware y encendido.
        let gpios: Vec<usize> = recursos
            .iter()
            .enumerate()
            .filter(|(_, r)| matches!(r, Recurso::Gpio { .. } | Recurso::InterrupcionGpio { .. }))
            .map(|(i, _)| i)
            .collect();
        let [primero, firmware, encendido, ..] = gpios[..] else {
            return Err(Fallo::no_soportado("un NXP NCI sin sus tres líneas GPIO en el ACPI"));
        };
        let irq = matches!(recursos.get(primero), Some(Recurso::InterrupcionGpio { .. })).then(|| acpi.gpio(primero, 0)).transpose()?;
        let firmware = acpi.gpio(firmware, 0)?;
        let encendido = acpi.gpio(encendido, 0)?;
        let mut interno = Interno { i2c, irq, firmware, encendido, cola: VecDeque::new(), activa: None, version: 0, iso_dep: false };
        interno.arrancar()?;
        diario.anotar(format!("chip NFC con NCI {}.{}", interno.version >> 4, interno.version & 0x0f));
        Ok(Nci { interno: Mutex::new(interno) })
    }
}

impl LectorNfc for Nci {
    fn info(&self) -> InfoNfc {
        let (v, emula) = {
            let i = self.interno.tomar();
            (i.version, i.iso_dep)
        };
        InfoNfc {
            chip: format!("NXP NCI {}.{}", v >> 4, v & 0x0f),
            tipos: alloc::vec![
                TipoEtiqueta::Tipo1,
                TipoEtiqueta::Tipo2,
                TipoEtiqueta::Tipo3,
                TipoEtiqueta::Tipo4A,
                TipoEtiqueta::Tipo4B,
                TipoEtiqueta::Tipo5
            ],
            emula,
        }
    }

    fn buscar(&self, plazo_ms: u32) -> Result<Option<Etiqueta>, Fallo> {
        let limite = Instante::ahora() + Duracion::desde_ms(u64::from(plazo_ms));
        self.interno.tomar().buscar(limite)
    }

    fn intercambiar(&self, datos: &[u8], plazo_ms: u32) -> Result<Vec<u8>, Fallo> {
        self.interno.tomar().intercambiar(datos, plazo_ms)
    }

    fn emular(&self, ndef: &[u8], plazo_ms: u32) -> Result<bool, Fallo> {
        let mut tipo4 = Tipo4::nueva(ndef).ok_or_else(|| Fallo::nuevo(Causa::Lleno, "el mensaje no cabe en una etiqueta de tipo 4"))?;
        let limite = Instante::ahora() + Duracion::desde_ms(u64::from(plazo_ms));
        self.interno.tomar().emular(&mut tipo4, limite)?;
        Ok(tipo4.leido())
    }

    fn soltar(&self) -> Result<(), Fallo> {
        let mut i = self.interno.tomar();
        if i.activa.is_some() {
            i.desactivar();
        }
        Ok(())
    }
}

impl Lector for Nci {
    fn suspender(&self) -> Vec<String> {
        let mut i = self.interno.tomar();
        i.activa = None;
        match i.encendido.escribir(false) {
            Ok(()) => Vec::new(),
            Err(f) => alloc::vec![format!("no se pudo apagar el chip NFC: {}", f)],
        }
    }

    fn reanudar(&self) -> Result<(), Fallo> {
        self.interno.tomar().arrancar()
    }

    fn retirar(&self) {}

    fn ausente(&self) -> bool {
        false
    }
}
