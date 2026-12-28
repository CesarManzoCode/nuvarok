//! HFP 1.8 y HSP 1.2 por RFCOMM: como pasarela hacia auriculares (con su
//! micrófono) y como manos libres de un teléfono. La voz va por SCO o eSCO, en
//! CVSD (8 kHz, lo codifica el controlador) o en mSBC (16 kHz, aquí, con la
//! cabecera H2 delante de cada trama).

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use bluetooth_pila::datos::Direccion;
use bluetooth_pila::voz::CodecVoz;

use crate::codecs::sbc::{Codificador, Decodificador, MSBC};
use crate::perfil::Contexto;

/// Canales de RFCOMM propios.
pub const CANAL_MANOS_LIBRES: u8 = 7;
pub const CANAL_PASARELA_HSP: u8 = 12;
pub const CANAL_PASARELA: u8 = 13;

/// Como pasarela: negociación de códec e indicadores de manos libres.
const RASGOS_PASARELA: u32 = 1 << 9 | 1 << 10;
/// Como manos libres: identificación de llamada, volumen y negociación de códec.
const RASGOS_MANOS_LIBRES: u32 = 1 << 2 | 1 << 4 | 1 << 7;
/// El indicador de manos libres de la carga de la batería (números asignados).
const INDICADOR_BATERIA: u32 = 2;
const PLAZO: i64 = 3_000_000_000;
const CVSD: u8 = 1;
const WIDEBAND: u8 = 2;
/// Los segundos octetos de la cabecera H2, por número de secuencia.
const H2: [u8; 4] = [0x08, 0x38, 0xc8, 0xf8];
/// PCM que se guarda sin mandar como mucho, en muestras.
const MAX_PCM: usize = 8000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Rol {
    /// Somos la pasarela: el otro son los auriculares.
    #[default]
    Pasarela,
    /// Somos el manos libres: el otro es el teléfono.
    ManosLibres,
}

/// A qué canal del otro conectarse.
#[derive(Clone, Copy, Debug)]
pub struct Remoto {
    pub canal: u8,
    pub rol: Rol,
    pub hsp: bool,
}

pub enum Novedad {
    Puntos,
    /// Voz recibida, con su frecuencia.
    Recibido(Vec<i16>, u32),
    /// Un botón de los auriculares (operation_id de AV/C).
    Tecla(u8),
    Aviso(String),
    Averia(String),
}

#[derive(Default)]
pub struct Hfp {
    pub remoto: Option<Remoto>,
    esperando: bool,
    pub rol: Rol,
    hsp: bool,
    dlci: Option<u8>,
    linea: Vec<u8>,
    /// La conexión de servicio está armada.
    pub listo: bool,
    /// Paso de la preparación como manos libres.
    paso: u8,
    rasgos: u32,
    banda_ancha: bool,
    codec: u8,
    negociando: bool,
    pub voz: Option<u16>,
    pidiendo: bool,
    pub quiere_voz: bool,
    intento: usize,
    plazo: Option<i64>,
    pub bateria: Option<u8>,
    pub volumen: u8,
    /// Nombres de los indicadores del teléfono, en orden.
    indicadores: Vec<String>,
    llamada: u8,
    codificador: Option<Codificador>,
    decodificador: Option<Decodificador>,
    pcm: VecDeque<i16>,
    pub consumidas: u64,
    salida: VecDeque<u8>,
    entrada: Vec<u8>,
    secuencia: u8,
}

fn numeros(texto: &str) -> impl Iterator<Item = u32> + '_ {
    texto.split(',').filter_map(|x| x.trim().parse().ok())
}

impl Hfp {
    pub fn frecuencia(&self) -> u32 {
        if self.banda_ancha { 16000 } else { 8000 }
    }

    pub fn nombre_perfil(&self) -> &'static str {
        if self.hsp { "HSP" } else { "HFP" }
    }

    /// Hay volumen que mandarle.
    pub fn tiene_volumen(&self) -> bool {
        self.rol == Rol::Pasarela && (self.hsp || self.rasgos & 1 << 4 != 0)
    }

    pub fn en_llamada(&self) -> bool {
        self.llamada != 0
    }

    pub fn abrir(&mut self, ctx: &mut Contexto, d: Direccion) {
        let Some(r) = self.remoto else { return };
        if self.dlci.is_some() || self.esperando {
            return;
        }
        match ctx.pila.rfcomm_abrir(d, r.canal, ctx.ahora) {
            Ok(()) => self.esperando = true,
            Err(t) => ctx.avisos.push(format!("{d}: no se abrió el canal de voz: {t}")),
        }
    }

    /// `true` si el canal RFCOMM es de este aparato de voz.
    pub fn abierto(&mut self, ctx: &mut Contexto, d: Direccion, canal: u8, dlci: u8, entrante: bool) -> bool {
        let pedido = self.remoto.filter(|r| !entrante && self.esperando && r.canal == canal);
        let (rol, hsp) = match (pedido, canal) {
            (Some(r), _) => (r.rol, r.hsp),
            (None, CANAL_PASARELA) if entrante => (Rol::Pasarela, false),
            (None, CANAL_PASARELA_HSP) if entrante => (Rol::Pasarela, true),
            (None, CANAL_MANOS_LIBRES) if entrante => (Rol::ManosLibres, false),
            _ => return false,
        };
        if pedido.is_some() {
            self.esperando = false;
        }
        if self.dlci.is_some() {
            ctx.pila.rfcomm_cerrar(d, dlci, ctx.ahora);
            return true;
        }
        self.dlci = Some(dlci);
        self.rol = rol;
        self.hsp = hsp;
        self.linea.clear();
        // HSP no prepara nada: ya sirve.
        self.listo = hsp;
        if rol == Rol::ManosLibres {
            self.paso = 1;
            self.plazo = Some(ctx.ahora.saturating_add(PLAZO));
            self.mandar(ctx, d, &format!("AT+BRSF={RASGOS_MANOS_LIBRES}\r"));
        }
        true
    }

    pub fn es_mio(&self, dlci: u8) -> bool {
        self.dlci == Some(dlci)
    }

    /// `true` si era su canal o el que esperaba.
    pub fn cerrado(&mut self, ctx: &mut Contexto, dlci: u8) -> bool {
        if self.dlci != Some(dlci) {
            if self.esperando && self.remoto.is_some_and(|r| r.canal == dlci >> 1) {
                self.esperando = false;
                return true;
            }
            return false;
        }
        self.colgar_voz(ctx);
        let (remoto, consumidas) = (self.remoto, self.consumidas);
        *self = Hfp { remoto, consumidas, voz: self.voz, ..Hfp::default() };
        true
    }

    fn mandar(&mut self, ctx: &mut Contexto, d: Direccion, texto: &str) {
        if let Some(dlci) = self.dlci
            && let Err(t) = ctx.pila.rfcomm_enviar(d, dlci, texto.as_bytes(), ctx.ahora)
        {
            ctx.avisos.push(format!("{d}: no salió una orden de voz: {t}"));
        }
    }

    /// Una respuesta de la pasarela: `\r\n…\r\n`.
    fn contestar(&mut self, ctx: &mut Contexto, d: Direccion, texto: &str) {
        self.mandar(ctx, d, &format!("\r\n{texto}\r\n"));
    }

    pub fn datos(&mut self, ctx: &mut Contexto, d: Direccion, datos: &[u8]) -> Vec<Novedad> {
        let mut novedades = Vec::new();
        for &b in datos {
            if b == b'\r' || b == b'\n' {
                if self.linea.is_empty() {
                    continue;
                }
                let texto = String::from_utf8_lossy(&core::mem::take(&mut self.linea)).into_owned();
                let texto = texto.trim();
                match self.rol {
                    Rol::Pasarela => self.orden(ctx, d, texto, &mut novedades),
                    Rol::ManosLibres => self.respuesta(ctx, d, texto, &mut novedades),
                }
            } else if self.linea.len() < 512 {
                self.linea.push(b);
            }
        }
        novedades
    }

    /// Una orden AT de los auriculares.
    fn orden(&mut self, ctx: &mut Contexto, d: Direccion, texto: &str, novedades: &mut Vec<Novedad>) {
        let mayus = texto.to_ascii_uppercase();
        let (nombre, valor) = match mayus.split_once('=') {
            Some((n, v)) => (n, v),
            None => (mayus.as_str(), ""),
        };
        let mut bien = true;
        match nombre {
            "AT+BRSF" => {
                self.rasgos = numeros(valor).next().unwrap_or(0);
                self.contestar(ctx, d, &format!("+BRSF: {RASGOS_PASARELA}"));
            }
            "AT+BAC" => {
                self.banda_ancha = numeros(valor).any(|c| c == u32::from(WIDEBAND));
                novedades.push(Novedad::Puntos);
            }
            "AT+CIND" if valor == "?" => self.contestar(
                ctx,
                d,
                "+CIND: (\"service\",(0,1)),(\"call\",(0,1)),(\"callsetup\",(0-3)),(\"callheld\",(0-2)),(\"signal\",(0-5)),(\"roam\",(0,1)),(\"battchg\",(0-5))",
            ),
            "AT+CIND?" => self.contestar(ctx, d, "+CIND: 0,0,0,0,0,0,5"),
            "AT+CMER" => {
                // Sin indicadores de manos libres, con esto queda preparada.
                if self.rasgos & 1 << 8 == 0 {
                    self.listo = true;
                    novedades.push(Novedad::Puntos);
                }
            }
            "AT+BIND" if valor == "?" => self.contestar(ctx, d, &format!("+BIND: ({INDICADOR_BATERIA})")),
            "AT+BIND?" => {
                self.contestar(ctx, d, &format!("+BIND: {INDICADOR_BATERIA},1"));
                self.listo = true;
                novedades.push(Novedad::Puntos);
            }
            "AT+BIEV" => {
                let v: Vec<u32> = numeros(valor).collect();
                if let [INDICADOR_BATERIA, n @ 0..=100] = v[..] {
                    self.bateria = Some(n as u8);
                }
            }
            "AT+BCC" => {
                self.contestar(ctx, d, "OK");
                self.quiere_voz = true;
                self.pedir_voz(ctx, d);
                return;
            }
            "AT+BCS" => {
                if self.negociando && numeros(valor).next() == Some(self.codec.into()) {
                    self.negociando = false;
                    self.plazo = None;
                    self.contestar(ctx, d, "OK");
                    self.conectar_voz(ctx, d, novedades);
                    return;
                }
                bien = false;
            }
            "AT+VGS" => self.volumen = numeros(valor).next().map_or(self.volumen, |v| v.min(15) as u8),
            "AT+CKPD" => novedades.push(Novedad::Tecla(0x44)),
            "AT+COPS?" => self.contestar(ctx, d, "+COPS: 0"),
            "AT+BTRH?" | "AT+VGM" | "AT+CLIP" | "AT+CCWA" | "AT+NREC" | "AT+CMEE" | "AT+CHUP" | "ATA" | "AT+CLCC" | "AT+COPS"
            | "AT+CNUM" | "AT+BIA" | "AT+BIND" => {}
            _ => bien = false,
        }
        self.contestar(ctx, d, if bien { "OK" } else { "ERROR" });
    }

    /// Una línea de la pasarela (el teléfono).
    fn respuesta(&mut self, ctx: &mut Contexto, d: Direccion, texto: &str, novedades: &mut Vec<Novedad>) {
        if let Some(v) = texto.strip_prefix("+BRSF:") {
            self.rasgos = numeros(v).next().unwrap_or(0);
            // Con negociación, lo normal es que elija mSBC.
            self.banda_ancha = self.rasgos & 1 << 9 != 0;
        } else if let Some(v) = texto.strip_prefix("+CIND:") {
            let v = v.trim();
            if v.starts_with('(') {
                self.indicadores = v.split('"').skip(1).step_by(2).map(String::from).collect();
            } else {
                for (i, n) in numeros(v).enumerate() {
                    self.indicador(i, n, novedades);
                }
            }
        } else if let Some(v) = texto.strip_prefix("+CIEV:") {
            let v: Vec<u32> = numeros(v).collect();
            if let [i, n] = v[..]
                && i >= 1
            {
                self.indicador(i as usize - 1, n, novedades);
            }
        } else if let Some(v) = texto.strip_prefix("+BCS:") {
            let c = numeros(v).next().unwrap_or(0);
            if c == u32::from(CVSD) || c == u32::from(WIDEBAND) {
                self.codec = c as u8;
                self.banda_ancha = c == u32::from(WIDEBAND);
                self.mandar(ctx, d, &format!("AT+BCS={c}\r"));
                novedades.push(Novedad::Puntos);
            } else {
                self.mandar(ctx, d, "AT+BAC=1,2\r");
            }
        } else if texto == "RING" {
            novedades.push(Novedad::Aviso(String::from("llama: «bluetooth contestar» o «bluetooth colgar»")));
        } else if let Some(v) = texto.strip_prefix("+CLIP:") {
            novedades.push(Novedad::Aviso(format!("llamada de {}", v.split(',').next().unwrap_or("").trim().trim_matches('"'))));
        } else if (texto == "OK" || texto == "ERROR") && self.paso != 0 {
            self.paso += 1;
            loop {
                let orden = match self.paso {
                    2 if self.rasgos & 1 << 9 != 0 => "AT+BAC=1,2\r",
                    3 => "AT+CIND=?\r",
                    4 => "AT+CIND?\r",
                    5 => "AT+CMER=3,0,0,1\r",
                    6 => "AT+CLIP=1\r",
                    2 => {
                        self.paso += 1;
                        continue;
                    }
                    _ => {
                        self.paso = 0;
                        self.plazo = None;
                        self.listo = true;
                        novedades.push(Novedad::Puntos);
                        break;
                    }
                };
                self.plazo = Some(ctx.ahora.saturating_add(PLAZO));
                self.mandar(ctx, d, orden);
                break;
            }
        }
    }

    fn indicador(&mut self, i: usize, v: u32, novedades: &mut Vec<Novedad>) {
        match self.indicadores.get(i).map(String::as_str) {
            Some("call") => {
                let antes = self.llamada;
                self.llamada = if v != 0 { self.llamada | 1 } else { self.llamada & !1 };
                if antes != self.llamada {
                    novedades.push(Novedad::Aviso(String::from(if v != 0 { "llamada en curso" } else { "llamada terminada" })));
                }
            }
            Some("callsetup") => self.llamada = if v != 0 { self.llamada | 2 } else { self.llamada & !2 },
            Some("battchg") => self.bateria = Some((v.min(5) * 20) as u8),
            _ => {}
        }
    }

    /// Una orden de llamada hacia el teléfono.
    pub fn llamada(&mut self, ctx: &mut Contexto, d: Direccion, que: &str) -> Result<(), &'static str> {
        if self.rol != Rol::ManosLibres || !self.listo {
            return Err("ese aparato no es un teléfono conectado como manos libres");
        }
        match que.split_once(' ') {
            None if que == "contestar" => self.mandar(ctx, d, "ATA\r"),
            None if que == "colgar" => self.mandar(ctx, d, "AT+CHUP\r"),
            Some(("marcar", n)) if !n.is_empty() && n.len() <= 40 && n.bytes().all(|b| b"0123456789+*#".contains(&b)) => {
                self.mandar(ctx, d, &format!("ATD{n};\r"));
            }
            _ => return Err("se espera contestar, colgar o marcar <número>"),
        }
        Ok(())
    }

    /// Pone el volumen de los auriculares (0..=15).
    pub fn poner_volumen(&mut self, ctx: &mut Contexto, d: Direccion, v: u8) {
        self.volumen = v.min(15);
        let texto = format!("+VGS: {}", self.volumen);
        self.contestar(ctx, d, &texto);
    }

    pub fn pedir_voz(&mut self, ctx: &mut Contexto, d: Direccion) {
        self.quiere_voz = true;
        if !self.listo || self.voz.is_some() || self.pidiendo || self.negociando {
            return;
        }
        self.intento = 0;
        match self.rol {
            Rol::Pasarela if !self.hsp && self.rasgos & 1 << 7 != 0 => {
                self.codec = if self.banda_ancha { WIDEBAND } else { CVSD };
                self.negociando = true;
                self.plazo = Some(ctx.ahora.saturating_add(PLAZO));
                let texto = format!("+BCS: {}", self.codec);
                self.contestar(ctx, d, &texto);
            }
            // El teléfono abre la voz tras negociar.
            Rol::ManosLibres if self.rasgos & 1 << 9 != 0 => self.mandar(ctx, d, "AT+BCC\r"),
            _ => {
                self.codec = CVSD;
                self.banda_ancha = false;
                let mut n = Vec::new();
                self.conectar_voz(ctx, d, &mut n);
            }
        }
    }

    fn codec_de_voz(&self) -> CodecVoz {
        if self.codec == WIDEBAND { CodecVoz::Transparente } else { CodecVoz::Cvsd }
    }

    fn conectar_voz(&mut self, ctx: &mut Contexto, d: Direccion, novedades: &mut Vec<Novedad>) {
        match ctx.pila.voz_pedir(d, self.codec_de_voz(), self.intento) {
            Ok(()) => {
                self.pidiendo = true;
                self.plazo = Some(ctx.ahora.saturating_add(PLAZO));
            }
            Err(t) => {
                self.pidiendo = false;
                self.quiere_voz = false;
                novedades.push(Novedad::Averia(format!("no se abrió la voz: {t}")));
            }
        }
    }

    pub fn colgar_voz(&mut self, ctx: &mut Contexto) {
        self.quiere_voz = false;
        self.negociando = false;
        self.pcm.clear();
        if let Some(e) = self.voz {
            ctx.pila.voz_colgar(e);
        }
    }

    /// El otro quiere abrir la voz.
    pub fn aceptar_voz(&mut self, ctx: &mut Contexto, d: Direccion) -> bool {
        if self.dlci.is_none() {
            return false;
        }
        if self.codec == 0 {
            self.codec = CVSD;
        }
        ctx.pila.voz_aceptar(d, self.codec_de_voz());
        self.pidiendo = true;
        true
    }

    /// Terminó de abrirse (o no) la voz que este lado esperaba.
    pub fn voz_lista(&mut self, ctx: &mut Contexto, d: Direccion, r: &Result<u16, String>) -> Vec<Novedad> {
        let mut novedades = Vec::new();
        if !self.pidiendo {
            return novedades;
        }
        self.pidiendo = false;
        self.plazo = None;
        match r {
            Ok(e) => {
                self.voz = Some(*e);
                self.salida.clear();
                self.entrada.clear();
                self.codificador = (self.codec == WIDEBAND).then(|| Codificador::nuevo(MSBC)).flatten();
                self.decodificador = (self.codec == WIDEBAND).then(|| Decodificador::nuevo(true));
                novedades.push(Novedad::Puntos);
            }
            Err(t) if self.quiere_voz => {
                // Los parámetros siguientes, de mejor a peor.
                self.intento += 1;
                let antes = t.clone();
                self.conectar_voz(ctx, d, &mut novedades);
                if !self.pidiendo {
                    novedades.push(Novedad::Aviso(format!("la voz se rechazó: {antes}")));
                }
            }
            Err(_) => {}
        }
        novedades
    }

    pub fn voz_cerrada(&mut self, enlace: u16) -> bool {
        if self.voz != Some(enlace) {
            return false;
        }
        self.voz = None;
        self.salida.clear();
        self.entrada.clear();
        true
    }

    /// PCM mono a la frecuencia de la voz para mandar.
    pub fn escribir(&mut self, pcm: impl Iterator<Item = i16>) {
        for m in pcm {
            if self.pcm.len() >= MAX_PCM {
                self.pcm.pop_front();
            }
            self.pcm.push_back(m);
        }
    }

    /// Llegó voz: se decodifica y se manda otro tanto, que es lo que marca el
    /// ritmo.
    pub fn voz_datos(&mut self, ctx: &mut Contexto, datos: &[u8]) -> Vec<Novedad> {
        let Some(enlace) = self.voz else { return Vec::new() };
        let mut pcm = Vec::new();
        if let Some(dec) = &mut self.decodificador {
            self.entrada.extend_from_slice(datos);
            // Cada trama: 0x01, secuencia, 57 bytes de mSBC y uno de relleno.
            let mut i = 0;
            while i + 59 <= self.entrada.len() {
                if self.entrada[i] == 0x01 && H2.contains(&self.entrada[i + 1]) && self.entrada[i + 2] == 0xad {
                    let mut trama = Vec::new();
                    // Una trama dañada suena a silencio de su mismo largo.
                    match dec.decodificar(&self.entrada[i + 2..i + 59], &mut trama) {
                        Ok(_) => pcm.extend(trama),
                        Err(_) => pcm.resize(pcm.len() + 120, 0),
                    }
                    i += 59;
                } else {
                    i += 1;
                }
            }
            self.entrada.drain(..i);
        } else {
            pcm.extend(datos.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])));
        }
        // La misma cantidad de bytes de vuelta.
        while self.salida.len() < datos.len() {
            match &mut self.codificador {
                Some(cod) => {
                    let mut muestras = [0i16; 120];
                    for m in &mut muestras {
                        if let Some(v) = self.pcm.pop_front() {
                            *m = v;
                            self.consumidas = self.consumidas.saturating_add(1);
                        }
                    }
                    let mut trama = Vec::with_capacity(60);
                    trama.extend_from_slice(&[0x01, H2[usize::from(self.secuencia & 3)]]);
                    self.secuencia = self.secuencia.wrapping_add(1);
                    cod.codificar(&muestras, &mut trama);
                    trama.push(0);
                    self.salida.extend(trama);
                }
                None => {
                    let v = match self.pcm.pop_front() {
                        Some(v) => {
                            self.consumidas = self.consumidas.saturating_add(1);
                            v
                        }
                        None => 0,
                    };
                    self.salida.extend(v.to_le_bytes());
                }
            }
        }
        let envio: Vec<u8> = self.salida.drain(..datos.len()).collect();
        ctx.pila.voz_enviar(enlace, &envio);
        if pcm.is_empty() { Vec::new() } else { Vec::from([Novedad::Recibido(pcm, self.frecuencia())]) }
    }

    pub fn plazo(&self) -> Option<i64> {
        self.plazo
    }

    pub fn tic(&mut self, ctx: &mut Contexto) -> Vec<Novedad> {
        if self.plazo.is_some_and(|t| ctx.ahora >= t) {
            self.plazo = None;
            if self.paso != 0 {
                self.paso = 0;
                return Vec::from([Novedad::Aviso(String::from("el teléfono no contestó al preparar el manos libres"))]);
            }
            self.negociando = false;
            self.pidiendo = false;
            self.quiere_voz = false;
            return Vec::from([Novedad::Averia(String::from("el aparato no contestó al abrir la voz"))]);
        }
        Vec::new()
    }
}
