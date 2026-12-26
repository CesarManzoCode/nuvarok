//! Los transportes UART de tres hilos: H5 (Core Specification 5.4, volumen 4,
//! parte D) y su antecesor BCSP, de los chips de CSR. Comparten el entramado:
//! tramas SLIP con cabecera de cuatro bytes (número, acuse, clase y largo), CRC
//! opcional, ventana deslizante con reenvío para lo fiable y mensajes propios
//! para enlazarse. Cambian los números de canal y los mensajes de enlace.
//!
//! El puerto va a 8 bits con paridad par (H5 y BCSP) y sin control de flujo.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use biblioteca::tiempo::monotonico;
use controlador::buses::serie::{ModoSerie, Paridad, PuertoSerie};
use controlador::familias::bluetooth::{Capacidades, ErrorEnvio, Novedades, PaqueteHci, TipoHci, Transporte};
use controlador::{Avisos, Causa, Fallo, espera};

use crate::Enlace;

const AVISO_LECTURA: u32 = 1;
const PLAZO_ESCRIBIR_MS: u32 = 2000;
const VUELTAS: usize = 256;

const DELIMITA: u8 = 0xc0;
const ESCAPA: u8 = 0xdb;
const ESCAPADO_DELIMITA: u8 = 0xdc;
const ESCAPADO_ESCAPA: u8 = 0xdd;
/// Cabecera, 4095 de carga y CRC.
const MAX_TRAMA: usize = 4 + 0x0fff + 2;

/// Clases de trama que son iguales en los dos.
const CANAL_ACUSE: u8 = 0;

const H5_SYNC: [u8; 2] = [0x01, 0x7e];
const H5_SYNC_RSP: [u8; 2] = [0x02, 0x7d];
const H5_CONF: [u8; 2] = [0x03, 0xfc];
const H5_CONF_RSP: [u8; 2] = [0x04, 0x7b];
const H5_WAKEUP: [u8; 2] = [0x05, 0xfa];
const H5_WOKEN: [u8; 2] = [0x06, 0xf9];
const H5_SLEEP: [u8; 2] = [0x07, 0x78];
const H5_CANAL_ENLACE: u8 = 15;
/// Ventana de 4 y CRC: lo que se propone.
const H5_CONFIG: u8 = 0x14;

const BCSP_SYNC: [u8; 4] = [0xda, 0xdc, 0xed, 0xed];
const BCSP_SYNC_RSP: [u8; 4] = [0xac, 0xaf, 0xef, 0xee];
const BCSP_CONF: [u8; 4] = [0xad, 0xef, 0xac, 0xed];
const BCSP_CONF_RSP: [u8; 4] = [0xde, 0xad, 0xd0, 0xd0];
const BCSP_CANAL_ENLACE: u8 = 1;

/// Lo que se espera un acuse antes de reenviar.
const PLAZO_ACUSE_NS: i64 = 250_000_000;
const PERIODO_ENLACE_NS: i64 = 100_000_000;
/// Reenvíos sin acuse antes de dar el chip por colgado (10 s).
const REENVIOS: u32 = 40;
const MAX_EN_COLA: usize = 128;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Variante {
    H5,
    Bcsp,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Estado {
    /// Mandando SYNC hasta que conteste.
    Sincronizando,
    /// Mandando CONF hasta que conteste.
    Configurando,
    Activo,
}

pub struct TresHilos {
    variante: Variante,
    puerto: Box<dyn PuertoSerie>,
    avisos: Avisos,
    estado: Estado,
    // Recepción.
    trama: Vec<u8>,
    escapando: bool,
    descartando: bool,
    llegados: VecDeque<PaqueteHci>,
    esperado: u8,
    debe_acuse: bool,
    // Envío.
    secuencia: u8,
    ventana: usize,
    con_crc: bool,
    cola: VecDeque<(u8, Vec<u8>)>,
    sin_acuse: VecDeque<(u8, u8, Vec<u8>)>,
    reenviar_en: Option<i64>,
    reenvios: u32,
    /// H5: el chip avisó que duerme.
    dormido: bool,
    averia: Option<String>,
    arrancado: bool,
    suspendido: bool,
    ausente: bool,
}

fn crc(mut valor: u16, datos: &[u8]) -> u16 {
    for &b in datos {
        valor ^= u16::from(b);
        for _ in 0..8 {
            valor = if valor & 1 != 0 { (valor >> 1) ^ 0x8408 } else { valor >> 1 };
        }
    }
    valor
}

impl TresHilos {
    /// Pone el puerto en 8E1 a la velocidad inicial del chip.
    pub fn abrir(
        variante: Variante,
        mut puerto: Box<dyn PuertoSerie>,
        avisos: Avisos,
        baudios: u32,
    ) -> Result<TresHilos, Fallo> {
        puerto.fijar_modo(ModoSerie { baudios, bits: 8, paridad: Paridad::Par, paradas: 1, flujo: false })?;
        puerto.vaciar()?;
        Ok(TresHilos {
            variante,
            puerto,
            avisos,
            estado: Estado::Sincronizando,
            trama: Vec::new(),
            escapando: false,
            descartando: false,
            llegados: VecDeque::new(),
            esperado: 0,
            debe_acuse: false,
            secuencia: 0,
            ventana: 4,
            con_crc: variante == Variante::Bcsp,
            cola: VecDeque::new(),
            sin_acuse: VecDeque::new(),
            reenviar_en: None,
            reenvios: 0,
            dormido: false,
            averia: None,
            arrancado: false,
            suspendido: false,
            ausente: false,
        })
    }

    pub fn puerto(&mut self) -> &mut dyn PuertoSerie {
        self.puerto.as_mut()
    }

    pub fn fijar_baudios(&mut self, baudios: u32) -> Result<(), Fallo> {
        let modo = ModoSerie { baudios, ..self.puerto.modo() };
        self.puerto.fijar_modo(modo)
    }

    /// Sincroniza y configura el enlace. Va antes de la primera orden y después
    /// de todo lo que reinicie el chip. Los chips BCSP que no hacen este paso no
    /// contestan: se sigue sin él.
    pub fn enlazar(&mut self, plazo_ms: u32) -> Result<(), Fallo> {
        self.olvidar();
        let fin = monotonico().saturating_add(i64::from(plazo_ms).saturating_mul(1_000_000));
        let mut proximo = 0;
        while self.estado != Estado::Activo {
            let ahora = monotonico();
            if ahora >= proximo {
                self.mandar_enlace()?;
                proximo = ahora.saturating_add(PERIODO_ENLACE_NS);
            }
            self.recoger();
            if self.ausente {
                return Err(Fallo::ausente("el puerto serie"));
            }
            if ahora >= fin {
                if self.variante == Variante::Bcsp && self.estado == Estado::Sincronizando {
                    self.estado = Estado::Activo;
                    break;
                }
                let fase = if self.estado == Estado::Sincronizando { "SYNC" } else { "CONF" };
                return Err(Fallo::plazo(&format!("enlazar: sin respuesta a {fase}")));
            }
            espera::pausa_ms(1);
        }
        Ok(())
    }

    fn olvidar(&mut self) {
        self.estado = Estado::Sincronizando;
        self.trama.clear();
        self.escapando = false;
        self.descartando = false;
        self.esperado = 0;
        self.debe_acuse = false;
        self.secuencia = 0;
        self.cola.clear();
        self.sin_acuse.clear();
        self.reenviar_en = None;
        self.reenvios = 0;
        self.dormido = false;
        self.averia = None;
    }

    fn mandar_enlace(&mut self) -> Result<(), Fallo> {
        match (self.variante, self.estado) {
            (Variante::H5, Estado::Sincronizando) => self.mensaje(&H5_SYNC),
            (Variante::H5, Estado::Configurando) => self.mensaje(&[H5_CONF[0], H5_CONF[1], H5_CONFIG]),
            (Variante::Bcsp, Estado::Sincronizando) => self.mensaje(&BCSP_SYNC),
            (Variante::Bcsp, Estado::Configurando) => self.mensaje(&BCSP_CONF),
            (_, Estado::Activo) => Ok(()),
        }
    }

    /// Un mensaje de enlace: sin fiabilidad.
    fn mensaje(&mut self, datos: &[u8]) -> Result<(), Fallo> {
        let canal = match self.variante {
            Variante::H5 => H5_CANAL_ENLACE,
            Variante::Bcsp => BCSP_CANAL_ENLACE,
        };
        self.escribir_trama(canal, None, datos)
    }

    /// Arma y manda una trama; con `numero`, es de las fiables.
    fn escribir_trama(&mut self, canal: u8, numero: Option<u8>, datos: &[u8]) -> Result<(), Fallo> {
        // H5 solo pone CRC en lo fiable; BCSP en todo.
        let con_crc = self.con_crc && (numero.is_some() || self.variante == Variante::Bcsp);
        let largo = datos.len().min(0x0fff);
        let mut cabecera = [0u8; 4];
        cabecera[0] = (self.esperado << 3) | numero.map_or(0, |n| 0x80 | n);
        if con_crc {
            cabecera[0] |= 0x40;
        }
        cabecera[1] = (((largo & 0x0f) as u8) << 4) | (canal & 0x0f);
        cabecera[2] = (largo >> 4) as u8;
        cabecera[3] = !cabecera[0].wrapping_add(cabecera[1]).wrapping_add(cabecera[2]);
        let mut salida = Vec::with_capacity(largo.saturating_mul(2).saturating_add(16));
        salida.push(DELIMITA);
        let mut poner = |b: u8| match b {
            DELIMITA => salida.extend_from_slice(&[ESCAPA, ESCAPADO_DELIMITA]),
            ESCAPA => salida.extend_from_slice(&[ESCAPA, ESCAPADO_ESCAPA]),
            _ => salida.push(b),
        };
        let datos = &datos[..largo];
        cabecera.iter().chain(datos).for_each(|&b| poner(b));
        if con_crc {
            let suma = crc(crc(0xffff, &cabecera), datos).reverse_bits();
            suma.to_be_bytes().iter().for_each(|&b| poner(b));
        }
        salida.push(DELIMITA);
        self.debe_acuse = false;
        self.puerto.escribir(&salida, PLAZO_ESCRIBIR_MS)
    }

    fn anotar_fallo(&mut self, e: Fallo) {
        if e.causa == Causa::Ausente {
            self.ausente = true;
        } else {
            self.averia = Some(e.en("el puerto serie").texto);
        }
    }

    /// Manda lo fiable que quepa en la ventana.
    fn bombear(&mut self) {
        while !self.dormido && self.estado == Estado::Activo && self.sin_acuse.len() < self.ventana {
            let Some((canal, datos)) = self.cola.pop_front() else { break };
            let numero = self.secuencia;
            self.secuencia = self.secuencia.wrapping_add(1) & 7;
            if let Err(e) = self.escribir_trama(canal, Some(numero), &datos) {
                self.anotar_fallo(e);
            }
            self.sin_acuse.push_back((numero, canal, datos));
            if self.reenviar_en.is_none() {
                self.reenviar_en = Some(monotonico().saturating_add(PLAZO_ACUSE_NS));
            }
        }
    }

    fn recoger(&mut self) {
        let mut trozo = [0u8; 1024];
        for _ in 0..VUELTAS {
            match self.puerto.leer(&mut trozo) {
                Ok(0) => break,
                Ok(n) => {
                    for &b in trozo.get(..n).unwrap_or(&[]) {
                        self.byte(b);
                    }
                }
                Err(e) => {
                    self.anotar_fallo(e);
                    break;
                }
            }
        }
        self.bombear();
        if self.debe_acuse
            && let Err(e) = self.escribir_trama(CANAL_ACUSE, None, &[])
        {
            self.anotar_fallo(e);
        }
    }

    fn byte(&mut self, b: u8) {
        if b == DELIMITA {
            let trama = core::mem::take(&mut self.trama);
            if !self.descartando && !self.escapando && !trama.is_empty() {
                self.trama_entera(&trama);
            }
            self.escapando = false;
            self.descartando = false;
            return;
        }
        if self.descartando {
            return;
        }
        let b = if self.escapando {
            self.escapando = false;
            match b {
                ESCAPADO_DELIMITA => DELIMITA,
                ESCAPADO_ESCAPA => ESCAPA,
                _ => {
                    self.descartando = true;
                    return;
                }
            }
        } else if b == ESCAPA {
            self.escapando = true;
            return;
        } else {
            b
        };
        if self.trama.len() >= MAX_TRAMA {
            self.descartando = true;
        } else {
            self.trama.push(b);
        }
    }

    fn trama_entera(&mut self, t: &[u8]) {
        let [h0, h1, h2, h3, resto @ ..] = t else { return };
        if h0.wrapping_add(*h1).wrapping_add(*h2).wrapping_add(*h3) != 0xff {
            return;
        }
        let largo = usize::from(h1 >> 4) | (usize::from(*h2) << 4);
        let Some(datos) = resto.get(..largo) else { return };
        if h0 & 0x40 != 0 {
            let Some(suma) = resto.get(largo..largo.saturating_add(2)) else { return };
            if crc(crc(0xffff, &[*h0, *h1, *h2, *h3]), datos).reverse_bits().to_be_bytes() != suma {
                return;
            }
        }
        let canal = h1 & 0x0f;
        if self.estado == Estado::Activo {
            self.atender_acuse((h0 >> 3) & 7);
        }
        if h0 & 0x80 != 0 {
            // Fiable: solo el que toca; todos piden acuse.
            self.debe_acuse = true;
            if h0 & 7 != self.esperado {
                return;
            }
            self.esperado = self.esperado.wrapping_add(1) & 7;
        }
        let enlace = match self.variante {
            Variante::H5 => canal == H5_CANAL_ENLACE,
            Variante::Bcsp => canal == BCSP_CANAL_ENLACE,
        };
        if enlace {
            self.mensaje_llegado(datos);
            return;
        }
        let tipo = match (self.variante, canal) {
            (Variante::H5, 2) | (Variante::Bcsp, 6) => TipoHci::Acl,
            (Variante::H5, 3) | (Variante::Bcsp, 7) => TipoHci::Sco,
            (Variante::H5, 4) | (Variante::Bcsp, 5) => TipoHci::Evento,
            (Variante::H5, 5) => TipoHci::Iso,
            // Acuses solos y canales de fabricante.
            _ => return,
        };
        if tipo.largo_total(datos) == Some(datos.len()) {
            self.llegados.push_back(PaqueteHci { tipo, datos: datos.to_vec() });
        }
    }

    fn atender_acuse(&mut self, acuse: u8) {
        let Some(&(primero, _, _)) = self.sin_acuse.front() else { return };
        let confirmados = usize::from(acuse.wrapping_sub(primero) & 7);
        if confirmados == 0 || confirmados > self.sin_acuse.len() {
            return;
        }
        self.sin_acuse.drain(..confirmados);
        self.reenvios = 0;
        self.reenviar_en =
            (!self.sin_acuse.is_empty()).then(|| monotonico().saturating_add(PLAZO_ACUSE_NS));
    }

    fn mensaje_llegado(&mut self, m: &[u8]) {
        let r = match self.variante {
            Variante::H5 => self.mensaje_h5(m),
            Variante::Bcsp => self.mensaje_bcsp(m),
        };
        if let Err(e) = r {
            self.anotar_fallo(e);
        }
    }

    /// El otro lado volvió a sincronizar con el enlace ya activo.
    fn se_reinicio(&mut self) {
        if self.estado == Estado::Activo && self.arrancado {
            self.averia = Some(String::from("el chip se reinició solo: volvió a pedir sincronía"));
        }
    }

    fn mensaje_h5(&mut self, m: &[u8]) -> Result<(), Fallo> {
        let Some(codigo) = m.get(..2) else { return Ok(()) };
        if codigo == H5_SYNC {
            self.se_reinicio();
            self.mensaje(&H5_SYNC_RSP)
        } else if codigo == H5_SYNC_RSP {
            if self.estado == Estado::Sincronizando {
                self.estado = Estado::Configurando;
                return self.mandar_enlace();
            }
            Ok(())
        } else if codigo == H5_CONF {
            // Se contesta lo que los dos admiten.
            let suya = m.get(2).copied().unwrap_or(0x01);
            let comun = (suya & 0x07).clamp(1, H5_CONFIG & 0x07) | (suya & H5_CONFIG & 0x10);
            self.mensaje(&[H5_CONF_RSP[0], H5_CONF_RSP[1], comun])
        } else if codigo == H5_CONF_RSP {
            if self.estado == Estado::Configurando {
                let campo = m.get(2).copied().unwrap_or(0x01);
                self.ventana = usize::from((campo & 0x07).clamp(1, H5_CONFIG & 0x07));
                self.con_crc = campo & 0x10 != 0;
                self.estado = Estado::Activo;
            }
            Ok(())
        } else if codigo == H5_SLEEP {
            self.dormido = true;
            Ok(())
        } else if codigo == H5_WAKEUP {
            self.dormido = false;
            self.mensaje(&H5_WOKEN)
        } else {
            if codigo == H5_WOKEN {
                self.dormido = false;
            }
            Ok(())
        }
    }

    fn mensaje_bcsp(&mut self, m: &[u8]) -> Result<(), Fallo> {
        let Some(codigo) = m.get(..4) else { return Ok(()) };
        if codigo == BCSP_SYNC {
            self.se_reinicio();
            self.mensaje(&BCSP_SYNC_RSP)
        } else if codigo == BCSP_SYNC_RSP {
            if self.estado == Estado::Sincronizando {
                self.estado = Estado::Configurando;
                return self.mandar_enlace();
            }
            Ok(())
        } else if codigo == BCSP_CONF {
            self.mensaje(&BCSP_CONF_RSP)
        } else {
            if codigo == BCSP_CONF_RSP && self.estado == Estado::Configurando {
                self.estado = Estado::Activo;
            }
            Ok(())
        }
    }

    fn entregar(&mut self) -> Novedades {
        Novedades { paquetes: self.llegados.drain(..).collect(), averia: self.averia.take() }
    }
}

impl Enlace for TresHilos {
    fn transporte(&self) -> Transporte {
        match self.variante {
            Variante::H5 => Transporte::H5,
            Variante::Bcsp => Transporte::Bcsp,
        }
    }

    fn capacidades(&self) -> Capacidades {
        Capacidades { voz: true, iso: self.variante == Variante::H5, despierta: false }
    }

    fn enviar(&mut self, tipo: TipoHci, datos: &[u8]) -> Result<(), ErrorEnvio> {
        if self.ausente {
            return Err(ErrorEnvio::Ausente);
        }
        if self.suspendido {
            return Err(ErrorEnvio::Suspendido);
        }
        if datos.len() > 0x0fff {
            return Err(ErrorEnvio::Medida);
        }
        let (canal, fiable) = match (self.variante, tipo) {
            (Variante::H5, TipoHci::Orden) => (1, true),
            (Variante::H5, TipoHci::Acl) => (2, true),
            (Variante::H5, TipoHci::Sco) => (3, false),
            (Variante::H5, TipoHci::Iso) => (5, false),
            (Variante::Bcsp, TipoHci::Orden) => (5, true),
            (Variante::Bcsp, TipoHci::Acl) => (6, true),
            (Variante::Bcsp, TipoHci::Sco) => (7, false),
            _ => return Err(ErrorEnvio::NoSoportado),
        };
        if !fiable {
            return self.escribir_trama(canal, None, datos).map_err(|_| ErrorEnvio::Ausente);
        }
        if self.cola.len() >= MAX_EN_COLA {
            return Err(ErrorEnvio::Lleno);
        }
        self.cola.push_back((canal, datos.to_vec()));
        if self.dormido {
            let _ = self.mensaje(&H5_WAKEUP);
            self.reenviar_en = Some(monotonico().saturating_add(PERIODO_ENLACE_NS));
        }
        self.bombear();
        Ok(())
    }

    fn esperar(&mut self, plazo_ms: u32) -> Result<Option<PaqueteHci>, Fallo> {
        let fin = monotonico().saturating_add(i64::from(plazo_ms).saturating_mul(1_000_000));
        loop {
            self.recoger();
            if self.ausente {
                return Err(Fallo::ausente("el puerto serie"));
            }
            if let Some(p) = self.llegados.pop_front() {
                return Ok(Some(p));
            }
            let ahora = monotonico();
            if ahora >= fin {
                return Ok(None);
            }
            if self.reenviar_en.is_some_and(|t| ahora >= t) {
                self.reenviar();
            }
            espera::pausa_ms(1);
        }
    }

    fn arrancar(&mut self) -> Result<(), Fallo> {
        self.puerto.avisar_lectura(&self.avisos, AVISO_LECTURA)?;
        self.arrancado = true;
        self.avisos.avisar(0, [0; 4])
    }

    fn detener(&mut self) {
        self.arrancado = false;
    }

    fn atender(&mut self, _numero: u32, _paquete: &Paquete) -> Novedades {
        if !self.suspendido {
            self.recoger();
        }
        self.entregar()
    }

    fn plazo(&self) -> Option<i64> {
        if self.suspendido { None } else { self.reenviar_en }
    }

    fn vencer(&mut self, ahora: i64) -> Novedades {
        if !self.suspendido && self.reenviar_en.is_some_and(|t| ahora >= t) {
            self.recoger();
            if self.reenviar_en.is_some_and(|t| ahora >= t) {
                self.reenviar();
            }
        }
        self.entregar()
    }

    fn suspender(&mut self, _despertar: bool) -> Vec<String> {
        self.suspendido = true;
        Vec::new()
    }

    fn reanudar(&mut self) -> Result<(), Fallo> {
        self.suspendido = false;
        let modo = self.puerto.modo();
        self.puerto.fijar_modo(modo)?;
        self.arrancar()
    }

    fn reiniciar(&mut self) -> Result<(), Fallo> {
        self.olvidar();
        self.llegados.clear();
        self.puerto.vaciar()
    }

    fn ausente(&self) -> bool {
        self.ausente
    }

    fn describir(&self) -> String {
        format!("UART {} a {} baudios", self.transporte().nombre(), self.puerto.modo().baudios)
    }
}

impl TresHilos {
    /// Venció el acuse: se reenvía la ventana (o se vuelve a llamar al dormido).
    fn reenviar(&mut self) {
        self.reenvios = self.reenvios.saturating_add(1);
        if self.reenvios > REENVIOS {
            self.averia = Some(format!("el chip no acusa recibo tras {REENVIOS} reenvíos"));
            self.reenviar_en = None;
            return;
        }
        if self.dormido {
            let _ = self.mensaje(&H5_WAKEUP);
            self.reenviar_en = Some(monotonico().saturating_add(PERIODO_ENLACE_NS));
            return;
        }
        let pendientes: Vec<(u8, u8, Vec<u8>)> = self.sin_acuse.iter().cloned().collect();
        for (numero, canal, datos) in &pendientes {
            if let Err(e) = self.escribir_trama(*canal, Some(*numero), datos) {
                self.anotar_fallo(e);
                break;
            }
        }
        self.reenviar_en =
            (!self.sin_acuse.is_empty()).then(|| monotonico().saturating_add(PLAZO_ACUSE_NS));
        self.bombear();
    }
}
