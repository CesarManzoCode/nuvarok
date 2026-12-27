//! Clase de almacenamiento masivo USB: memorias y discos USB con el protocolo
//! «solo bulk» (BOT, USB Mass Storage Class Bulk-Only Transport 1.0) y el
//! conjunto de órdenes SCSI transparente (subclase 6, protocolo 0x50).
//!
//! # Qué hace
//! - Reclama la interfaz de clase 8, subclase 6, protocolo 0x50 con un endpoint
//!   bulk de entrada y otro de salida (si el aparato también ofrece UAS, que
//!   es otra configuración alterna de la misma interfaz, se la deja al módulo).
//! - Al arrancar pregunta INQUIRY, espera con TEST UNIT READY a que el medio
//!   esté listo (hasta 10 s) y lee READ CAPACITY(10). Todo es asíncrono: el
//!   manejador nunca espera, avanza cuando termina cada transferencia
//!   (`completada`) o cuando vence un plazo (`tic`).
//! - Atiende **una orden a la vez** pedida por el servicio (`Masa::pedir`):
//!   lectura, escritura y vaciado de bloques. El resultado se recoge con
//!   `Masa::tomar_resultado`.
//!
//! # Una orden BOT
//! CBW por el bulk de salida → datos (si hay) por el bulk de entrada o de
//! salida → CSW de 13 bytes por el bulk de entrada. Las tres se dejan armadas
//! de una vez: el aparato contesta «todavía no» (NAK) a la entrada hasta que
//! tiene qué mandar, y el controlador pasa de una a otra sin esperar al
//! programa. Sus finales se atienden en el orden del protocolo aunque lleguen
//! en otro. Un error en un endpoint retira lo armado detrás en él (el
//! controlador, al recuperarlo). Un STALL en los datos o en
//! el CSW se limpia con `CLEAR_FEATURE(ENDPOINT_HALT)` (el CSW se vuelve a leer
//! una vez). Un CSW con estado 1 (falla) dispara un REQUEST SENSE y la causa
//! SCSI (clave, ASC y ASCQ) vuelve en el resultado. Cualquier otra cosa (un CSW
//! mal formado, un error de transferencia, un plazo vencido, un error de fase)
//! hace la recuperación de reinicio del protocolo: se detienen los dos
//! endpoints, `Bulk-Only Mass Storage Reset` y `CLEAR_FEATURE` en los dos; el
//! resultado dice qué pasó, completo (D-035).
//!
//! # Lo que deja a los módulos
//! Atiende memorias: medio extraíble de bloques. Al reconocer, deja lo que ofrece
//! UAS y lo que `usb_almacen::modo` trata aparte (cambio de modo, puentes y
//! lectores con preparación propia). Tras INQUIRY, lo que no es un disco de
//! bloques, los discos fijos (cajas y puentes) y los que dicen ser lectores; y
//! después, lo que no tiene medio o tiene uno que no sabe leer. A una memoria no
//! se le manda nada de más para saberlo.
//!
//! # Lo que no hace
//! No escribe nada por su cuenta: solo las órdenes de `inicio` por el servicio
//! llegan hasta una escritura. No usa READ CAPACITY(16), ni varios LUN (usa el
//! 0), ni UAS.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::fmt;

use biblioteca::tiempo::{Duracion, Instante};

use controlador::familias::usb::Fin;

use super::{Clase, Completada, ContextoClase, InfoDispositivo, Manejador, Reclamo};
use crate::descriptores::{ConfiguracionUsb, SolicitudControl, TipoTransferencia, solicitud, tipo_solicitud};
use crate::error::{ErrorUsb, R};

const CLASE_ALMACENAMIENTO: u8 = 0x08;
const SUBCLASE_SCSI: u8 = 0x06;
const PROTOCOLO_BOT: u8 = 0x50;
const PROTOCOLO_UAS: u8 = 0x62;
/// Lo que llevan en el nombre los lectores de tarjetas.
const DE_LECTOR: [&str; 3] = ["reader", "card", "crw"];
/// Sin medio: clave «no está listo» y ASC 0x3A (SPC).
const CLAVE_NO_LISTO: u8 = 2;
const ASC_SIN_MEDIO: u8 = 0x3a;
/// `dCBWSignature`: «USBC».
const FIRMA_CBW: u32 = 0x4342_5355;
/// `dCSWSignature`: «USBS».
const FIRMA_CSW: u32 = 0x5342_5355;
const LARGO_CBW: usize = 31;
const LARGO_CSW: usize = 13;
/// `bRequest` de «Bulk-Only Mass Storage Reset».
const SOLICITUD_REINICIO_BOT: u8 = 0xff;
/// `ENDPOINT_HALT`.
const CARACTERISTICA_HALT: u16 = 0;
/// Plazo de cada orden de arranque.
const PLAZO_ARRANQUE: Duracion = Duracion::desde_ms(5000);
/// Plazo de cada orden de un cliente.
const PLAZO_CLIENTE: Duracion = Duracion::desde_ms(20_000);
/// Espera entre dos TEST UNIT READY mientras el medio se prepara.
const ESPERA_PREPARAR: Duracion = Duracion::desde_ms(250);
/// Cuántos TEST UNIT READY se intentan.
const MAX_PREPARAR: u32 = 40;
/// Bytes de datos que cabe una orden (una transferencia del controlador).
pub const MAX_BYTES_ORDEN: usize = usb::MAX_BYTES_ALMACEN;

const ETAPA_CBW: u64 = 1;
const ETAPA_DATOS: u64 = 2;
const ETAPA_CSW: u64 = 3;

// --- La orden y su resultado ---------------------------------------------------------------------

/// Una orden SCSI con su etapa de datos.
#[derive(Clone, Debug)]
pub struct Orden {
    cdb: [u8; 16],
    largo_cdb: u8,
    /// La etapa de datos es de entrada (aparato → anfitrión).
    entrada: bool,
    /// Bytes de la etapa de datos (0 si no hay).
    largo: usize,
    /// Lo que se manda en la etapa de datos de salida.
    salida: Vec<u8>,
}

impl Orden {
    fn nueva(cdb: &[u8], entrada: bool, largo: usize, salida: Vec<u8>) -> Orden {
        let mut b = [0u8; 16];
        b[..cdb.len()].copy_from_slice(cdb);
        Orden { cdb: b, largo_cdb: cdb.len() as u8, entrada, largo, salida }
    }

    pub fn inquiry() -> Orden {
        Orden::nueva(&[0x12, 0, 0, 0, 36, 0], true, 36, Vec::new())
    }

    pub fn preparado() -> Orden {
        Orden::nueva(&[0x00, 0, 0, 0, 0, 0], true, 0, Vec::new())
    }

    pub fn sentido() -> Orden {
        Orden::nueva(&[0x03, 0, 0, 0, 18, 0], true, 18, Vec::new())
    }

    pub fn capacidad() -> Orden {
        Orden::nueva(&[0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0], true, 8, Vec::new())
    }

    /// READ(10) de `bloques` bloques de `tamano_bloque` bytes.
    pub fn leer(lba: u32, bloques: u16, tamano_bloque: u32) -> Orden {
        let mut cdb = [0u8; 10];
        cdb[0] = 0x28;
        cdb[2..6].copy_from_slice(&lba.to_be_bytes());
        cdb[7..9].copy_from_slice(&bloques.to_be_bytes());
        Orden::nueva(&cdb, true, usize::from(bloques) * tamano_bloque as usize, Vec::new())
    }

    /// WRITE(10) de `datos` (un múltiplo del tamaño de bloque).
    pub fn escribir(lba: u32, bloques: u16, datos: Vec<u8>) -> Orden {
        let mut cdb = [0u8; 10];
        cdb[0] = 0x2a;
        cdb[2..6].copy_from_slice(&lba.to_be_bytes());
        cdb[7..9].copy_from_slice(&bloques.to_be_bytes());
        let largo = datos.len();
        Orden::nueva(&cdb, false, largo, datos)
    }

    /// SYNCHRONIZE CACHE(10) de todo el aparato.
    pub fn vaciar() -> Orden {
        Orden::nueva(&[0x35, 0, 0, 0, 0, 0, 0, 0, 0, 0], true, 0, Vec::new())
    }

    /// El código de operación SCSI.
    pub fn operacion(&self) -> u8 {
        self.cdb[0]
    }
}

/// La causa que da un REQUEST SENSE.
#[derive(Clone, Copy, Debug)]
pub struct Sentido {
    pub clave: u8,
    pub asc: u8,
    pub ascq: u8,
}

impl Sentido {
    fn de_bytes(b: &[u8]) -> Option<Sentido> {
        if b.len() < 14 {
            return None;
        }
        Some(Sentido { clave: b[2] & 0x0f, asc: b[12], ascq: b[13] })
    }

    /// El aparato no informa de ningún error: clave, ASC y ASCQ en cero.
    pub fn sin_causa(&self) -> bool {
        self.clave == 0 && self.asc == 0 && self.ascq == 0
    }

    pub fn nombre_clave(&self) -> &'static str {
        match self.clave {
            0 => "sin sentido",
            1 => "recuperado",
            2 => "no está listo",
            3 => "error del medio",
            4 => "error del hardware",
            5 => "petición ilegal",
            6 => "atención",
            7 => "protegido contra escritura",
            8 => "en blanco",
            9 => "propio del fabricante",
            0xb => "orden abortada",
            0xd => "volumen lleno",
            0xe => "no coincide",
            _ => "otra",
        }
    }
}

impl fmt::Display for Sentido {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "sentido SCSI: clave {:#x} ({}), ASC {:#04x}, ASCQ {:#04x}",
            self.clave,
            self.nombre_clave(),
            self.asc,
            self.ascq
        )
    }
}

/// Cómo terminó una orden.
#[derive(Clone, Debug)]
pub enum Termino {
    Bien,
    /// El aparato la rechazó (CSW con estado 1) y, si se pudo saber, por qué.
    Fallo(Option<Sentido>),
    /// El transporte falló (y se hizo la recuperación de reinicio): el texto
    /// dice qué y dónde.
    Roto(String),
}

impl fmt::Display for Termino {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Termino::Bien => f.write_str("bien"),
            Termino::Fallo(Some(s)) => write!(f, "el aparato la rechazó: {}", s),
            Termino::Fallo(None) => f.write_str("el aparato la rechazó (el REQUEST SENSE tampoco dio causa)"),
            Termino::Roto(t) => f.write_str(t),
        }
    }
}

/// Lo que dejó una orden de un cliente.
#[derive(Debug)]
pub struct Resultado {
    /// El número que dio `Masa::pedir`.
    pub orden: u64,
    pub termino: Termino,
    /// Los bytes de la etapa de datos de entrada.
    pub datos: Vec<u8>,
}

/// Lo que se sabe del aparato.
#[derive(Clone, Debug, Default)]
pub struct InfoMasa {
    /// Listo para recibir órdenes de un cliente.
    pub listo: bool,
    /// Por qué no quedó listo, si falló.
    pub fallo: Option<String>,
    pub bloques: u64,
    pub tamano_bloque: u32,
    pub vendedor: String,
    pub producto: String,
    pub revision: String,
}

// --- La clase ------------------------------------------------------------------------------------

pub struct ClaseMasa;

fn bulk(i: &crate::descriptores::InterfazUsb) -> (Option<u8>, Option<u8>) {
    let entrada = i.endpoints.iter().find(|e| e.es_entrada() && e.tipo() == TipoTransferencia::Bulk).map(|e| e.direccion);
    let salida = i.endpoints.iter().find(|e| !e.es_entrada() && e.tipo() == TipoTransferencia::Bulk).map(|e| e.direccion);
    (entrada, salida)
}

fn es_bot(i: &crate::descriptores::InterfazUsb) -> bool {
    i.clase == CLASE_ALMACENAMIENTO && i.subclase == SUBCLASE_SCSI && i.protocolo == PROTOCOLO_BOT
}

/// La misma interfaz ofrece UAS en otra alterna.
fn con_uas(configuracion: &ConfiguracionUsb, numero: u8) -> bool {
    let i = &configuracion.interfaces;
    i.iter().any(|i| (i.numero, i.clase, i.subclase, i.protocolo) == (numero, CLASE_ALMACENAMIENTO, SUBCLASE_SCSI, PROTOCOLO_UAS))
}

impl Clase for ClaseMasa {
    fn nombre(&self) -> &'static str {
        "masa"
    }

    fn reconocer(&self, aparato: &InfoDispositivo, configuracion: &ConfiguracionUsb) -> Vec<Reclamo> {
        if usb_almacen::modo::es_propio(aparato.fabricante, aparato.producto, aparato.bcd_dispositivo) {
            return Vec::new();
        }
        let mut reclamos: Vec<Reclamo> = Vec::new();
        for i in &configuracion.interfaces {
            if !es_bot(i) || con_uas(configuracion, i.numero) || reclamos.iter().any(|r| r.interfaces.iter().any(|&(n, _)| n == i.numero)) {
                continue;
            }
            if let (Some(_), Some(_)) = bulk(i) {
                reclamos.push(Reclamo { interfaces: vec![(i.numero, i.alterna)] });
            }
        }
        reclamos
    }

    fn crear(&self, _aparato: &InfoDispositivo, configuracion: &ConfiguracionUsb, reclamo: &Reclamo) -> R<Box<dyn Manejador>> {
        let (numero, alterna) = *reclamo.interfaces.first().ok_or_else(|| ErrorUsb::descriptor("reclamo de almacenamiento sin interfaz"))?;
        let interfaz = configuracion
            .interfaz(numero, alterna)
            .ok_or_else(|| ErrorUsb::descriptor(format!("la interfaz de almacenamiento {} no está en la configuración", numero)))?;
        let (entrada, salida) = bulk(interfaz);
        let entrada = entrada.ok_or_else(|| ErrorUsb::descriptor(format!("la interfaz {} no tiene bulk de entrada", numero)))?;
        let salida = salida.ok_or_else(|| ErrorUsb::descriptor(format!("la interfaz {} no tiene bulk de salida", numero)))?;
        Ok(Box::new(Masa::nueva(numero, entrada, salida)))
    }
}

// --- El manejador --------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fase {
    Cbw,
    Datos,
    Csw,
}

impl Fase {
    /// La etapa cuyo fin se espera en esta fase.
    fn etapa(self) -> u64 {
        match self {
            Fase::Cbw => ETAPA_CBW,
            Fase::Datos => ETAPA_DATOS,
            Fase::Csw => ETAPA_CSW,
        }
    }
}

/// Para qué se mandó una orden.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Proposito {
    Inquiry,
    Preparar,
    Capacidad,
    /// El REQUEST SENSE de una orden que falló.
    Sentido,
    /// Una orden de un cliente (su número).
    Cliente(u64),
}

struct EnVuelo {
    orden: Orden,
    proposito: Proposito,
    etiqueta: u32,
    fase: Fase,
    datos: Vec<u8>,
    /// Lo que terminó y no se ha atendido (lo de una etapa posterior espera).
    llegadas: Vec<Completada>,
    limite: Instante,
    csw_repetido: bool,
}

#[derive(Clone, Debug)]
enum Estado {
    Iniciando,
    Lista,
    Fallida(String),
    /// Es de un módulo: el servicio se lo quita a esta clase.
    Ajena(String),
}

pub struct Masa {
    interfaz: u8,
    entrada: u8,
    salida: u8,
    estado: Estado,
    vendedor: String,
    producto: String,
    revision: String,
    bloques: u64,
    tamano_bloque: u32,
    etiqueta: u32,
    generacion: u64,
    actual: Option<EnVuelo>,
    cola: VecDeque<(Orden, Proposito)>,
    /// El propósito de la orden que falló mientras corre su REQUEST SENSE.
    fallo_de: Option<Proposito>,
    resultado: Option<Resultado>,
    cliente_ocupado: bool,
    contador_cliente: u64,
    intentos_preparar: u32,
    reintento_en: Option<Instante>,
}

fn texto_ascii(b: &[u8]) -> String {
    let s: String = b.iter().map(|&c| if (0x20..0x7f).contains(&c) { c as char } else { ' ' }).collect();
    String::from(s.trim())
}

fn describir(c: &Completada) -> String {
    format!("terminó con {}, {} bytes transferidos", c.texto(), c.transferidos)
}

impl Masa {
    fn nueva(interfaz: u8, entrada: u8, salida: u8) -> Masa {
        Masa {
            interfaz,
            entrada,
            salida,
            estado: Estado::Iniciando,
            vendedor: String::new(),
            producto: String::new(),
            revision: String::new(),
            bloques: 0,
            tamano_bloque: 0,
            etiqueta: 0,
            generacion: 0,
            actual: None,
            cola: VecDeque::new(),
            fallo_de: None,
            resultado: None,
            cliente_ocupado: false,
            contador_cliente: 0,
            intentos_preparar: 0,
            reintento_en: None,
        }
    }

    fn es_lector(&self) -> bool {
        let nombre = format!("{} {}", self.vendedor, self.producto).to_ascii_lowercase();
        DE_LECTOR.iter().any(|p| nombre.contains(p))
    }

    /// Lo que se sabe del aparato.
    pub fn info(&self) -> InfoMasa {
        InfoMasa {
            listo: matches!(self.estado, Estado::Lista),
            fallo: match &self.estado {
                Estado::Fallida(t) | Estado::Ajena(t) => Some(t.clone()),
                _ => None,
            },
            bloques: self.bloques,
            tamano_bloque: self.tamano_bloque,
            vendedor: self.vendedor.clone(),
            producto: self.producto.clone(),
            revision: self.revision.clone(),
        }
    }

    /// Pide una orden de un cliente. Devuelve su número; el resultado llega a
    /// `tomar_resultado`. Una a la vez.
    pub fn pedir(&mut self, ctx: &mut dyn ContextoClase, orden: Orden) -> Result<u64, String> {
        match &self.estado {
            Estado::Lista => {}
            Estado::Iniciando => return Err(String::from("el aparato de almacenamiento todavía se está preparando")),
            Estado::Fallida(t) | Estado::Ajena(t) => return Err(format!("el aparato de almacenamiento no quedó listo: {}", t)),
        }
        if self.cliente_ocupado {
            return Err(String::from("ya hay una orden de un cliente en curso"));
        }
        if orden.largo > MAX_BYTES_ORDEN {
            return Err(format!("la orden pide {} bytes de datos y el máximo es {}", orden.largo, MAX_BYTES_ORDEN));
        }
        self.cliente_ocupado = true;
        self.contador_cliente += 1;
        let n = self.contador_cliente;
        self.lanzar(ctx, orden, Proposito::Cliente(n));
        Ok(n)
    }

    /// El resultado de la orden del cliente, si ya terminó.
    pub fn tomar_resultado(&mut self) -> Option<Resultado> {
        let r = self.resultado.take();
        if r.is_some() {
            self.cliente_ocupado = false;
        }
        r
    }

    /// Hay una orden de un cliente pedida cuyo resultado no se ha tomado.
    pub fn ocupada(&self) -> bool {
        self.cliente_ocupado
    }

    fn id(&self, etapa: u64) -> u64 {
        (self.generacion << 4) | etapa
    }

    fn lanzar(&mut self, ctx: &mut dyn ContextoClase, orden: Orden, proposito: Proposito) {
        if self.actual.is_some() {
            self.cola.push_back((orden, proposito));
        } else {
            self.empezar(ctx, orden, proposito);
        }
    }

    /// Arma las etapas de una orden: CBW, datos y CSW. No hay ninguna en vuelo.
    fn empezar(&mut self, ctx: &mut dyn ContextoClase, orden: Orden, proposito: Proposito) {
        self.generacion += 1;
        self.etiqueta = self.etiqueta.wrapping_add(1);
        let mut cbw = [0u8; LARGO_CBW];
        cbw[0..4].copy_from_slice(&FIRMA_CBW.to_le_bytes());
        cbw[4..8].copy_from_slice(&self.etiqueta.to_le_bytes());
        cbw[8..12].copy_from_slice(&(orden.largo as u32).to_le_bytes());
        cbw[12] = if orden.entrada && orden.largo > 0 { 0x80 } else { 0 };
        cbw[13] = 0;
        cbw[14] = orden.largo_cdb;
        cbw[15..31].copy_from_slice(&orden.cdb);
        let plazo = if matches!(proposito, Proposito::Cliente(_)) { PLAZO_CLIENTE } else { PLAZO_ARRANQUE };
        let ev = EnVuelo {
            orden,
            proposito,
            etiqueta: self.etiqueta,
            fase: Fase::Cbw,
            datos: Vec::new(),
            llegadas: Vec::new(),
            limite: Instante::ahora().mas(plazo),
            csw_repetido: false,
        };
        if let Err(e) = ctx.enviar(self.salida, &cbw, self.id(ETAPA_CBW)) {
            self.roto(ctx, ev, format!("no se pudo armar el CBW: {}", e));
            return;
        }
        let datos = if ev.orden.largo == 0 {
            Ok(())
        } else if ev.orden.entrada {
            ctx.recibir(self.entrada, ev.orden.largo, self.id(ETAPA_DATOS))
        } else {
            ctx.enviar(self.salida, &ev.orden.salida, self.id(ETAPA_DATOS))
        };
        match datos.and_then(|()| ctx.recibir(self.entrada, LARGO_CSW, self.id(ETAPA_CSW))) {
            Ok(()) => self.actual = Some(ev),
            Err(e) => self.roto(ctx, ev, format!("no se pudo armar la etapa siguiente: {}", e)),
        }
    }

    /// Termina de verdad lo que había en vuelo y sigue con lo que espera.
    fn siguiente(&mut self, ctx: &mut dyn ContextoClase) {
        if self.actual.is_some() {
            return;
        }
        if let Some((orden, proposito)) = self.cola.pop_front() {
            self.empezar(ctx, orden, proposito);
        }
    }

    fn limpiar_halt(&self, ctx: &mut dyn ContextoClase, endpoint: u8) -> Result<(), String> {
        let s = SolicitudControl::nueva(
            tipo_solicitud::SALIDA | tipo_solicitud::ESTANDAR | tipo_solicitud::ENDPOINT,
            solicitud::BORRAR_CARACTERISTICA,
            CARACTERISTICA_HALT,
            u16::from(endpoint),
        );
        ctx.control(s, &[], 0).map(|_| ()).map_err(|e| format!("CLEAR_FEATURE(ENDPOINT_HALT) del endpoint {:#04x}: {}", endpoint, e))
    }

    /// La recuperación de reinicio del protocolo BOT. Devuelve lo que falló al
    /// hacerla (vacío si todo salió bien).
    fn recuperar(&self, ctx: &mut dyn ContextoClase) -> String {
        let mut notas = String::new();
        for ep in [self.salida, self.entrada] {
            if let Err(e) = ctx.cancelar(ep) {
                notas.push_str(&format!("; no se pudo detener el endpoint {:#04x}: {}", ep, e));
            } else if let Err(e) = ctx.reiniciar_secuencia(ep) {
                notas.push_str(&format!("; no se pudo volver a cero la secuencia del endpoint {:#04x}: {}", ep, e));
            }
        }
        let reinicio = SolicitudControl::nueva(
            tipo_solicitud::SALIDA | tipo_solicitud::CLASE | tipo_solicitud::INTERFAZ,
            SOLICITUD_REINICIO_BOT,
            0,
            u16::from(self.interfaz),
        );
        if let Err(e) = ctx.control(reinicio, &[], 0) {
            notas.push_str(&format!("; Bulk-Only Mass Storage Reset: {}", e));
        }
        for ep in [self.entrada, self.salida] {
            if let Err(e) = self.limpiar_halt(ctx, ep) {
                notas.push_str(&format!("; {}", e));
            }
        }
        notas
    }

    /// Falló el transporte: recuperación y fin de la orden con el motivo.
    fn roto(&mut self, ctx: &mut dyn ContextoClase, ev: EnVuelo, texto: String) {
        let fase = match ev.fase {
            Fase::Cbw => "CBW",
            Fase::Datos => "datos",
            Fase::Csw => "CSW",
        };
        let notas = self.recuperar(ctx);
        let completo = format!(
            "orden SCSI {:#04x} ({} bytes de datos), etapa {}: {}; recuperación de reinicio hecha{}",
            ev.orden.operacion(),
            ev.orden.largo,
            fase,
            texto,
            if notas.is_empty() { String::new() } else { format!(" con fallos{}", notas) }
        );
        ctx.anotar(format!("masa: {}", completo));
        self.terminar(ctx, ev.proposito, Termino::Roto(completo), Vec::new());
    }

    fn fin(&mut self, ctx: &mut dyn ContextoClase, ev: EnVuelo, termino: Termino) {
        self.terminar(ctx, ev.proposito, termino, ev.datos);
    }

    fn fallar(&mut self, texto: String) {
        self.estado = Estado::Fallida(texto);
    }

    fn dejar(&mut self, texto: String) {
        self.estado = Estado::Ajena(texto);
    }

    /// Lo que se hace con el resultado de una orden según para qué era.
    fn terminar(&mut self, ctx: &mut dyn ContextoClase, proposito: Proposito, termino: Termino, datos: Vec<u8>) {
        match proposito {
            Proposito::Sentido => {
                let original = self.fallo_de.take();
                let nuevo = match (&termino, original) {
                    (Termino::Bien, _) => Termino::Fallo(Sentido::de_bytes(&datos)),
                    (otro, _) => otro.clone(),
                };
                if let Some(p) = original {
                    self.terminar(ctx, p, nuevo, Vec::new());
                } else {
                    self.siguiente(ctx);
                }
                return;
            }
            Proposito::Inquiry => match termino {
                Termino::Bien if datos.len() >= 36 => {
                    self.vendedor = texto_ascii(&datos[8..16]);
                    self.producto = texto_ascii(&datos[16..32]);
                    self.revision = texto_ascii(&datos[32..36]);
                    let tipo = datos[0] & 0x1f;
                    if tipo != 0x00 && tipo != 0x0e {
                        self.dejar(format!("INQUIRY dice tipo de periférico {:#04x}: no es un disco de bloques", tipo));
                    } else if datos[1] & 0x80 == 0 {
                        self.dejar(format!("«{} {}» es un disco fijo", self.vendedor, self.producto));
                    } else if self.es_lector() {
                        self.dejar(format!("«{} {}» es un lector de tarjetas", self.vendedor, self.producto));
                    } else {
                        self.lanzar(ctx, Orden::preparado(), Proposito::Preparar);
                    }
                }
                Termino::Bien => self.fallar(format!("INQUIRY devolvió {} bytes y se esperaban 36", datos.len())),
                otro => self.fallar(format!("INQUIRY: {}", otro)),
            },
            Proposito::Preparar => match termino {
                Termino::Bien => self.lanzar(ctx, Orden::capacidad(), Proposito::Capacidad),
                otro => {
                    self.intentos_preparar += 1;
                    let sin_medio = matches!(&otro, Termino::Fallo(Some(s)) if s.clave == CLAVE_NO_LISTO && s.asc == ASC_SIN_MEDIO);
                    if self.intentos_preparar >= MAX_PREPARAR && sin_medio {
                        self.dejar(format!("no tiene medio: {}", otro));
                    } else if self.intentos_preparar >= MAX_PREPARAR {
                        self.fallar(format!("TEST UNIT READY: el medio no quedó listo tras {} intentos; el último: {}", self.intentos_preparar, otro));
                    } else {
                        self.reintento_en = Some(Instante::ahora().mas(ESPERA_PREPARAR));
                    }
                }
            },
            Proposito::Capacidad => match termino {
                Termino::Bien if datos.len() >= 8 => {
                    let ultimo = u32::from_be_bytes([datos[0], datos[1], datos[2], datos[3]]);
                    let tamano = u32::from_be_bytes([datos[4], datos[5], datos[6], datos[7]]);
                    if ultimo == u32::MAX {
                        self.dejar(String::from("READ CAPACITY(10) dice que pasa de 2 TiB"));
                    } else if tamano < 512 || !tamano.is_power_of_two() {
                        self.dejar(format!("READ CAPACITY(10) dice bloques de {} bytes", tamano));
                    } else {
                        self.bloques = u64::from(ultimo) + 1;
                        self.tamano_bloque = tamano;
                        self.estado = Estado::Lista;
                        ctx.anotar(format!(
                            "masa: «{} {}» rev. {}: {} bloques de {} bytes ({} MiB), listo",
                            self.vendedor,
                            self.producto,
                            self.revision,
                            self.bloques,
                            tamano,
                            self.bloques * u64::from(tamano) / (1024 * 1024)
                        ));
                    }
                }
                Termino::Bien => self.fallar(format!("READ CAPACITY(10) devolvió {} bytes y se esperaban 8", datos.len())),
                otro => self.fallar(format!("READ CAPACITY(10): {}", otro)),
            },
            Proposito::Cliente(n) => {
                self.resultado = Some(Resultado { orden: n, termino, datos });
            }
        }
        if let Estado::Fallida(t) = &self.estado {
            let t = t.clone();
            ctx.anotar(format!("masa: no quedó listo: {}", t));
        }
        self.siguiente(ctx);
    }

    /// Terminó la etapa que se esperaba de la orden en vuelo.
    fn etapa(&mut self, ctx: &mut dyn ContextoClase, c: Completada) {
        let Some(mut ev) = self.actual.take() else { return };
        match ev.fase {
            Fase::Cbw => {
                if !c.bien() {
                    self.roto(ctx, ev, format!("el CBW no salió: {}", describir(&c)));
                    return;
                }
                ev.fase = if ev.orden.largo > 0 { Fase::Datos } else { Fase::Csw };
                self.actual = Some(ev);
            }
            Fase::Datos => {
                ev.fase = Fase::Csw;
                if c.bien() {
                    if ev.orden.entrada {
                        ev.datos = c.datos;
                    }
                    self.actual = Some(ev);
                    return;
                }
                if c.fin != Fin::Rechazo {
                    ev.fase = Fase::Datos;
                    self.roto(ctx, ev, format!("la etapa de datos falló: {}", describir(&c)));
                    return;
                }
                // El aparato cortó los datos: se limpia el halt y se lee el CSW. El que estaba armado
                // sigue ahí si los datos eran de salida; si eran de entrada, se fue con la recuperación.
                let ep = if ev.orden.entrada { self.entrada } else { self.salida };
                if let Err(e) = self.limpiar_halt(ctx, ep) {
                    ev.fase = Fase::Datos;
                    self.roto(ctx, ev, format!("STALL en los datos y no se pudo limpiar: {}", e));
                    return;
                }
                if ev.orden.entrada
                    && let Err(e) = ctx.recibir(self.entrada, LARGO_CSW, self.id(ETAPA_CSW))
                {
                    self.roto(ctx, ev, format!("no se pudo armar la lectura del CSW: {}", e));
                    return;
                }
                self.actual = Some(ev);
            }
            Fase::Csw => {
                if c.fin == Fin::Rechazo && !ev.csw_repetido {
                    ev.csw_repetido = true;
                    if let Err(e) = self.limpiar_halt(ctx, self.entrada) {
                        self.roto(ctx, ev, format!("STALL al leer el CSW y no se pudo limpiar: {}", e));
                        return;
                    }
                    match ctx.recibir(self.entrada, LARGO_CSW, self.id(ETAPA_CSW)) {
                        Ok(()) => self.actual = Some(ev),
                        Err(e) => self.roto(ctx, ev, format!("no se pudo volver a armar la lectura del CSW: {}", e)),
                    }
                    return;
                }
                if !c.bien() {
                    self.roto(ctx, ev, format!("el CSW no llegó: {}", describir(&c)));
                    return;
                }
                if c.datos.len() != LARGO_CSW {
                    self.roto(ctx, ev, format!("el CSW mide {} bytes y debe medir {}: {:02x?}", c.datos.len(), LARGO_CSW, c.datos));
                    return;
                }
                let firma = u32::from_le_bytes([c.datos[0], c.datos[1], c.datos[2], c.datos[3]]);
                let etiqueta = u32::from_le_bytes([c.datos[4], c.datos[5], c.datos[6], c.datos[7]]);
                let residuo = u32::from_le_bytes([c.datos[8], c.datos[9], c.datos[10], c.datos[11]]);
                let estado = c.datos[12];
                if firma != FIRMA_CSW || etiqueta != ev.etiqueta {
                    let texto = format!(
                        "CSW inválido: firma {:#010x} (debe ser {:#010x}), etiqueta {} (debe ser {}): {:02x?}",
                        firma, FIRMA_CSW, etiqueta, ev.etiqueta, c.datos
                    );
                    self.roto(ctx, ev, texto);
                    return;
                }
                match estado {
                    0 => {
                        if residuo != 0 {
                            ctx.anotar(format!("masa: orden {:#04x}: el aparato dejó {} bytes sin transferir", ev.orden.operacion(), residuo));
                        }
                        self.fin(ctx, ev, Termino::Bien);
                    }
                    1 => {
                        if ev.proposito == Proposito::Sentido {
                            self.fin(ctx, ev, Termino::Fallo(None));
                        } else {
                            self.fallo_de = Some(ev.proposito);
                            self.empezar(ctx, Orden::sentido(), Proposito::Sentido);
                        }
                    }
                    otro => self.roto(ctx, ev, format!("el CSW dice estado {} (error de fase)", otro)),
                }
            }
        }
    }
}

impl Manejador for Masa {
    fn nombre(&self) -> String {
        String::from("almacenamiento-masivo")
    }

    fn iniciar(&mut self, ctx: &mut dyn ContextoClase) -> R<()> {
        ctx.anotar(format!(
            "masa: interfaz {}, bulk de entrada {:#04x}, bulk de salida {:#04x}",
            self.interfaz, self.entrada, self.salida
        ));
        self.lanzar(ctx, Orden::inquiry(), Proposito::Inquiry);
        Ok(())
    }

    fn completada(&mut self, ctx: &mut dyn ContextoClase, c: Completada) {
        // Lo de una orden anterior (ya abandonada) se ignora.
        if c.id >> 4 != self.generacion {
            return;
        }
        let Some(ev) = self.actual.as_mut() else { return };
        ev.llegadas.push(c);
        loop {
            let generacion = self.generacion;
            let Some(ev) = self.actual.as_mut() else { return };
            let esperada = (generacion << 4) | ev.fase.etapa();
            let Some(p) = ev.llegadas.iter().position(|c| c.id == esperada) else { return };
            let c = ev.llegadas.remove(p);
            self.etapa(ctx, c);
        }
    }

    fn suelta(&self) -> Option<String> {
        match &self.estado {
            Estado::Ajena(t) => Some(t.clone()),
            _ => None,
        }
    }

    fn plazo(&self) -> Option<Instante> {
        if matches!(self.estado, Estado::Ajena(_)) {
            return Some(Instante::ahora());
        }
        let a = self.actual.as_ref().map(|e| e.limite);
        match (a, self.reintento_en) {
            (Some(x), Some(y)) => Some(x.min(y)),
            (x, y) => x.or(y),
        }
    }

    fn tic(&mut self, ctx: &mut dyn ContextoClase, ahora: Instante) {
        if self.reintento_en.is_some_and(|t| t <= ahora) {
            self.reintento_en = None;
            self.lanzar(ctx, Orden::preparado(), Proposito::Preparar);
        }
        if self.actual.as_ref().is_some_and(|e| e.limite <= ahora) {
            if let Some(ev) = self.actual.take() {
                self.roto(ctx, ev, String::from("sin respuesta del aparato en el plazo"));
            }
        }
    }

    fn desconectado(&mut self, _ctx: &mut dyn ContextoClase) {
        self.actual = None;
        self.cola.clear();
        self.reintento_en = None;
        if self.cliente_ocupado && self.resultado.is_none() {
            let n = self.contador_cliente;
            self.resultado = Some(Resultado { orden: n, termino: Termino::Roto(String::from("el aparato se desconectó")), datos: Vec::new() });
        }
        self.estado = Estado::Fallida(String::from("el aparato se desconectó"));
    }

    fn masa(&mut self) -> Option<&mut Masa> {
        Some(self)
    }
}
