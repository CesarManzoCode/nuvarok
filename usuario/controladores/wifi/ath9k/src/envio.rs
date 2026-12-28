//! El envío: una cola por categoría de acceso, los agregados con su ventana y lo
//! que el chip contesta de cada trama.
//!
//! Cada cola tiene a lo sumo una tanda en el chip (una trama suelta, varias
//! encadenadas o un agregado); las siguientes esperan y así se juntan.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use atheros_hal::ath9::desc::{self, Agregado, Serie};
use atheros_hal::ath9::{Ath9, mac};
use atheros_hal::{tasas, trama};
use biblioteca::tiempo::Instante;
use controlador::familias::wifi::{AccionBa, Cifrado, Enviada, Envio, ErrorTx, Intento, Tasa};
use controlador::pci::{Coherente, Dma, publicar, recoger};
use controlador::{Causa, Fallo};

/// Buffers de envío, de una página cada uno: el descriptor y detrás la trama.
const BUFFERS: usize = 192;
const PAGINA: usize = 4096;
const DATOS: usize = 128;
const MAXIMA: usize = PAGINA - DATOS;
/// Tramas que aguarda cada cola antes de contestar `ColaLlena`.
const EN_COLA: usize = 256;
const DE_UNA_VEZ: usize = 8;
const SUBTRAMAS: usize = 32;
/// Veces que se vuelve a meter en un agregado una subtrama sin acuse.
const REINTENTOS: u8 = 10;
/// Entradas del anillo de estado de AR9003.
const ESTADOS: usize = 512;
const LARGO_ESTADO: usize = desc::PALABRAS_ESTADO_9003 * 4;
/// Una tanda que no contesta en este tiempo es un chip colgado.
const ATASCO_MS: u64 = 1_000;

pub const COLAS: usize = 5;
/// La cola de los grupos que salen tras la baliza DTIM.
pub const CAB: usize = 4;

fn cola_del_chip(q: usize) -> u32 {
    if q == CAB { mac::COLA_CAB } else { q as u32 }
}

const REINTENTO: u8 = 0x08;

/// Lo que se sabe de una estación para mandarle tramas.
pub struct Destino {
    pub id: u16,
    /// Lo más que mide un A-MPDU que recibe.
    pub maximo: u32,
    /// Microsegundos mínimos entre subtramas.
    pub densidad: u8,
    pub ldpc: bool,
    /// Ventana acordada por TID; `None` sin acuerdo.
    pub sesiones: [Option<u16>; 8],
}

impl Destino {
    /// A partir del tercer octeto del elemento `HT Capabilities` de la estación.
    pub fn nuevo(id: u16, ampdu: u8, ldpc: bool) -> Destino {
        let densidad = match ampdu >> 2 & 7 {
            0 => 0,
            1..=3 => 1,
            4 => 2,
            5 => 4,
            6 => 8,
            _ => 16,
        };
        Destino { id, maximo: (1u32 << (13 + u32::from(ampdu & 3))) - 1, densidad, ldpc, sesiones: [None; 8] }
    }
}

/// Una trama que espera salir o está saliendo.
struct Pendiente {
    /// Ya con la cabecera rellenada.
    datos: Vec<u8>,
    /// Lo que ocupa en el aire: con el FCS y lo que agrega el cifrado.
    largo_aire: u16,
    estacion: Option<u16>,
    tid: Option<u8>,
    marca: u32,
    clave: Option<(u8, u32)>,
    intentos: [Intento; 4],
    sin_acuse: bool,
    agregable: bool,
    reintentos: u8,
}

impl Pendiente {
    fn secuencia(&self) -> u16 {
        u16::from_le_bytes([self.datos.get(22).copied().unwrap_or(0), self.datos.get(23).copied().unwrap_or(0)]) >> 4
    }

    fn direccion(&self, desde: usize) -> [u8; 6] {
        self.datos.get(desde..desde + 6).and_then(|d| d.try_into().ok()).unwrap_or([0; 6])
    }
}

#[derive(Default)]
struct Cola {
    pendientes: VecDeque<Pendiente>,
    /// La tanda que tiene el chip, con el buffer de cada una.
    volando: VecDeque<(usize, Pendiente)>,
    agregado: bool,
    desde: Option<Instante>,
    llena: bool,
}

#[derive(Default)]
pub struct Cuentas {
    pub tramas: u64,
    pub bytes: u64,
    pub errores: u64,
    pub sin_acuse: u64,
    pub reintentos: u64,
}

/// Lo que dejó de una vez la atención del envío.
#[derive(Default)]
pub struct Resultado {
    pub enviadas: Vec<Enviada>,
    /// Un bit por categoría con lugar otra vez.
    pub hay_lugar: u8,
}

/// Lo que hay que saber del canal y del punto para armar las series.
#[derive(Clone, Copy)]
pub struct Medio {
    pub es_5g: bool,
    pub ht40: bool,
}

pub struct Envios {
    buffers: Vec<Coherente>,
    libres: Vec<usize>,
    colas: [Cola; COLAS],
    estados: Option<Coherente>,
    cabeza: usize,
    pub destinos: Vec<Destino>,
    pub cuentas: Cuentas,
}

impl Envios {
    pub fn nuevo(dma: &Dma, ar9003: bool) -> Result<Envios, Fallo> {
        let mut buffers = Vec::with_capacity(BUFFERS);
        for _ in 0..BUFFERS {
            buffers.push(dma.coherente(PAGINA)?);
        }
        let estados = if ar9003 { Some(dma.coherente(ESTADOS * LARGO_ESTADO)?) } else { None };
        Ok(Envios {
            buffers,
            libres: (0..BUFFERS).collect(),
            colas: Default::default(),
            estados,
            cabeza: 0,
            destinos: Vec::new(),
            cuentas: Cuentas::default(),
        })
    }

    /// Tras un reinicio del chip: el anillo de estado vuelve a empezar y lo que
    /// estaba en el chip vuelve a la cola.
    pub fn tras_reiniciar(&mut self, ah: &mut Ath9) {
        self.recoger_tandas();
        if let Some(e) = &self.estados {
            e.poner_cero(0, ESTADOS * LARGO_ESTADO);
            self.cabeza = 0;
            publicar();
            ah.anillo_de_estado(e.bus() as u32, e.bus() as u32 + (ESTADOS * LARGO_ESTADO) as u32);
        }
    }

    /// Lo que el chip tenía vuelve al principio de su cola.
    fn recoger_tandas(&mut self) {
        for c in &mut self.colas {
            while let Some((b, mut p)) = c.volando.pop_back() {
                self.libres.push(b);
                if p.datos.len() > 1 {
                    p.datos[1] |= REINTENTO;
                }
                c.pendientes.push_front(p);
            }
            c.desde = None;
        }
    }

    /// Descarta todo lo encolado; contesta cuántas tramas eran.
    pub fn tirar(&mut self) -> usize {
        self.recoger_tandas();
        let n = self.colas.iter().map(|c| c.pendientes.len()).sum();
        for c in &mut self.colas {
            c.pendientes.clear();
        }
        n
    }

    pub fn tirar_de(&mut self, estacion: u16) {
        for c in &mut self.colas {
            c.pendientes.retain(|p| p.estacion != Some(estacion));
        }
        self.destinos.retain(|d| d.id != estacion);
    }

    pub fn quieto(&self) -> bool {
        self.colas.iter().all(|c| c.pendientes.is_empty() && c.volando.is_empty())
    }

    pub fn hay_en_cab(&self) -> bool {
        !self.colas[CAB].pendientes.is_empty()
    }

    pub fn agregacion(&mut self, estacion: u16, tid: u8, que: AccionBa) -> Result<(), Fallo> {
        let d = self
            .destinos
            .iter_mut()
            .find(|d| d.id == estacion)
            .ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("no hay una estación {}", estacion)))?;
        let sesion = d
            .sesiones
            .get_mut(usize::from(tid))
            .ok_or_else(|| Fallo::nuevo(Causa::Argumento, "ese TID no se agrega"))?;
        match que {
            AccionBa::Enviar { ventana, .. } => *sesion = Some(ventana.clamp(1, 64)),
            AccionBa::DejarDeEnviar => *sesion = None,
            _ => {}
        }
        Ok(())
    }

    /// Encola una trama. `clave` es la entrada de la caché y su cifrado.
    pub fn transmitir(&mut self, envio: &Envio<'_>, clave: Option<(u8, Cifrado)>) -> Result<(), ErrorTx> {
        let q = if envio.tras_dtim { CAB } else { (envio.acceso as usize).min(3) };
        let d = envio.datos;
        let Some(cabecera) = trama::largo_cabecera(d) else { return Err(ErrorTx::Medida) };
        let (agrega, tipo_clave) = match clave.map(|c| c.1) {
            None => (0, desc::clave::CLARO),
            Some(Cifrado::Wep40 | Cifrado::Wep104) => (4, desc::clave::WEP),
            Some(Cifrado::Tkip) => (4, desc::clave::TKIP),
            Some(_) => (8, desc::clave::AES),
        };
        let mut datos = Vec::with_capacity(d.len() + 2);
        trama::acolchar(d, &mut datos);
        if datos.len() > MAXIMA || d.len() < cabecera {
            return Err(ErrorTx::Medida);
        }
        let c = &mut self.colas[q];
        if c.pendientes.len() >= EN_COLA {
            c.llena = true;
            return Err(ErrorTx::ColaLlena);
        }
        let mut intentos = [Intento::default(); 4];
        for (i, t) in intentos.iter_mut().zip(envio.tasas.iter()) {
            *i = *t;
        }
        let grupo = d.get(4).is_some_and(|b| b & 1 != 0);
        c.pendientes.push_back(Pendiente {
            largo_aire: (d.len() + agrega + 4) as u16,
            datos,
            estacion: envio.estacion,
            tid: envio.tid,
            marca: envio.marca,
            clave: clave.map(|c| (c.0, tipo_clave)),
            intentos,
            sin_acuse: envio.sin_acuse || grupo,
            agregable: envio.agregable && !grupo && !envio.sin_acuse && envio.marca == 0,
            reintentos: 0,
        });
        Ok(())
    }

    /// Las series de una trama en este canal, con su código de velocidad.
    fn series(ah: &Ath9, medio: Medio, p: &Pendiente, largo: usize) -> [Serie; 4] {
        let mut series = [Serie::default(); 4];
        let mut n = 0;
        for i in p.intentos.iter().filter(|i| i.veces > 0) {
            let Some(tasa) = tasas::codigo(i.tasa) else { continue };
            let (ht40, gi_corto) = match i.tasa {
                Tasa::Ht { ancho, gi_corto, .. } => (medio.ht40 && ancho.mhz() >= 40, gi_corto),
                _ => (false, false),
            };
            series[n] = Serie { tasa, intentos: i.veces.min(15), ht40, gi_corto, protegida: i.rts || i.cts, ..Serie::default() };
            n += 1;
        }
        // Sin tasas (gestión, tramas sueltas): la más baja de la banda.
        if n == 0 {
            series[0] = Serie { tasa: if medio.es_5g { 0x0b } else { 0x1b }, intentos: 10, ..Serie::default() };
        }
        for s in series.iter_mut().filter(|s| s.intentos > 0) {
            // AR9300 de tres cadenas en 5 GHz usa dos en las tasas bajas.
            s.cadenas = if ah.v.es_9003() && ah.caps.flujos_tx() == 3 && medio.es_5g && s.tasa < 0x90 {
                0x3
            } else {
                ah.caps.tx
            };
            s.duracion_us = desc::duracion(s.tasa, largo, s.ht40, s.gi_corto);
        }
        series
    }

    fn densidad(p: &Pendiente, d: &Destino, serie: &Serie, ar9003: bool) -> u32 {
        let largo = u32::from(p.largo_aire);
        let mut n = if largo >= 256 { 0 } else { (256 - largo).div_ceil(4) };
        if p.clave.is_some() && !ar9003 {
            n += 10;
        }
        if d.densidad > 0 && serie.tasa >= tasas::HT {
            let us = u32::from(d.densidad);
            let simbolos = if serie.gi_corto { (us * 5).saturating_sub(4) / 18 } else { us >> 2 }.max(1);
            let ancho = if serie.ht40 {
                controlador::familias::wifi::Ancho::M40
            } else {
                controlador::familias::wifi::Ancho::M20
            };
            let (bits, flujos) = tasas::ht(serie.tasa & 0x7f, ancho);
            let minimo = simbolos * bits * flujos / 8;
            if largo < minimo {
                n = n.max((minimo - largo) / 4);
            }
        }
        n.min(255)
    }

    /// Lo más que puede medir un agregado sin pasar de 4 ms en el aire (o del
    /// tiempo de la categoría) ni de lo que la estación recibe.
    fn limite(series: &[Serie; 4], destino: u32, txop_us: u32) -> u32 {
        let us = if txop_us == 0 || txop_us > 4096 { 4096 } else { txop_us };
        series.iter().filter(|s| s.intentos > 0).fold(destino.min(65535), |tope, s| {
            let ancho = if s.ht40 {
                controlador::familias::wifi::Ancho::M40
            } else {
                controlador::familias::wifi::Ancho::M20
            };
            let (bits, flujos) = tasas::ht(s.tasa & 0x7f, ancho);
            let util = us.saturating_sub(32 + 4 * flujos);
            let simbolos = if s.gi_corto { (util * 5).saturating_sub(4) / 18 } else { util >> 2 };
            tope.min((simbolos * bits * flujos).saturating_sub(22) / 8)
        })
    }

    /// Saca de la cola la próxima tanda.
    fn elegir(&mut self, ah: &Ath9, q: usize, medio: Medio, txop_us: u32) -> (Vec<Pendiente>, bool) {
        let libres = self.libres.len();
        let c = &mut self.colas[q];
        let mut tanda = Vec::new();
        if libres == 0 {
            return (tanda, false);
        }
        let Some(primera) = c.pendientes.pop_front() else { return (tanda, false) };
        let sesion = |p: &Pendiente, destinos: &[Destino]| {
            let tid = p.tid.filter(|_| p.agregable && q != CAB)?;
            destinos.iter().find(|d| Some(d.id) == p.estacion)?.sesiones.get(usize::from(tid)).copied().flatten()
        };
        let series = Self::series(ah, medio, &primera, usize::from(primera.largo_aire));
        let todas_ht = series.iter().all(|s| s.intentos == 0 || s.tasa >= tasas::HT);
        let ventana = sesion(&primera, &self.destinos).filter(|_| todas_ht);
        let (estacion, tid, inicio) = (primera.estacion, primera.tid, primera.secuencia());
        let mut total = u32::from(primera.largo_aire) + 4;
        tanda.push(primera);
        match ventana {
            Some(ventana) => {
                let destino = self.destinos.iter().find(|d| Some(d.id) == estacion);
                let (maximo, _) = destino.map_or((65535, 0), |d| (d.maximo, d.densidad));
                let limite = Self::limite(&series, maximo, txop_us);
                let mut i = 0;
                while i < c.pendientes.len() && tanda.len() < SUBTRAMAS.min(usize::from(ventana)).min(libres) {
                    let p = &c.pendientes[i];
                    if p.estacion != estacion || p.tid != tid {
                        i += 1;
                        continue;
                    }
                    // Un margen de delimitadores por subtrama.
                    let suma = total + u32::from(p.largo_aire) + 48;
                    if !p.agregable || p.secuencia().wrapping_sub(inicio) & 0xfff >= ventana || suma > limite {
                        break;
                    }
                    total = suma;
                    let Some(p) = c.pendientes.remove(i) else { break };
                    tanda.push(p);
                }
                let varias = tanda.len() > 1;
                (tanda, varias)
            }
            None => {
                while tanda.len() < DE_UNA_VEZ.min(libres)
                    && c.pendientes.front().is_some_and(|p| sesion(p, &self.destinos).is_none())
                {
                    let Some(p) = c.pendientes.pop_front() else { break };
                    tanda.push(p);
                }
                (tanda, false)
            }
        }
    }

    /// Da al chip la próxima tanda de cada cola que esté libre.
    pub fn lanzar(&mut self, ah: &mut Ath9, medio: Medio, txop_us: [u32; 4]) {
        for q in 0..COLAS {
            if !self.colas[q].volando.is_empty() || self.colas[q].pendientes.is_empty() {
                continue;
            }
            let (tanda, agregado) = self.elegir(ah, q, medio, txop_us.get(q).copied().unwrap_or(0));
            if tanda.is_empty() {
                continue;
            }
            self.entregar(ah, q, medio, tanda, agregado);
        }
    }

    fn entregar(&mut self, ah: &mut Ath9, q: usize, medio: Medio, tanda: Vec<Pendiente>, agregado: bool) {
        let ar9003 = ah.v.es_9003();
        let n = tanda.len();
        let buffers: Vec<usize> = (0..n).filter_map(|_| self.libres.pop()).collect();
        if buffers.len() < n {
            self.libres.extend(buffers);
            for p in tanda.into_iter().rev() {
                self.colas[q].pendientes.push_front(p);
            }
            return;
        }
        // Los delimitadores y el largo total del agregado.
        let mut delimitadores = alloc::vec![0u32; n];
        let mut total = 0u32;
        let mut relleno = 0u32;
        let mut primeras = [Serie::default(); 4];
        if agregado {
            primeras = Self::series(ah, medio, &tanda[0], usize::from(tanda[0].largo_aire));
            let destino = self.destinos.iter().find(|d| Some(d.id) == tanda[0].estacion);
            for (i, p) in tanda.iter().enumerate() {
                let subtrama = 4 + u32::from(p.largo_aire);
                total += relleno + subtrama;
                if i + 1 < n {
                    delimitadores[i] = destino.map_or(0, |d| Self::densidad(p, d, &primeras[0], ar9003));
                    relleno = (4 - subtrama % 4) % 4 + delimitadores[i] * 4;
                }
            }
            for s in primeras.iter_mut().filter(|s| s.intentos > 0) {
                s.duracion_us = desc::duracion(s.tasa, total as usize, s.ht40, s.gi_corto);
            }
        }
        for (i, p) in tanda.iter().enumerate() {
            let b = buffers[i];
            let Some(memoria) = self.buffers.get(b) else { continue };
            let series = if agregado { primeras } else { Self::series(ah, medio, p, usize::from(p.largo_aire)) };
            let ldpc = self.destinos.iter().any(|d| Some(d.id) == p.estacion && d.ldpc)
                && ah.caps.ldpc
                && series[0].tasa >= tasas::HT;
            let tipo = match (trama::tipo(&p.datos), trama::subtipo(&p.datos)) {
                (trama::TIPO_CONTROL, 10) => desc::trama::PSPOLL,
                (trama::TIPO_GESTION, 5) => desc::trama::RESPUESTA_SONDA,
                (trama::TIPO_GESTION, 8) => desc::trama::BALIZA,
                _ => desc::trama::NORMAL,
            };
            let rts = p.intentos[0].rts;
            let d = desc::Envio {
                siguiente: match buffers.get(i + 1).and_then(|&s| self.buffers.get(s)) {
                    Some(s) => s.bus() as u32,
                    None => 0,
                },
                buffer: memoria.bus() as u32 + DATOS as u32,
                largo_buffer: p.datos.len() as u16,
                largo_trama: p.largo_aire,
                tipo,
                tipo_clave: p.clave.map_or(desc::clave::CLARO, |c| c.1),
                entrada_clave: p.clave.map(|c| c.0),
                series,
                tasa_rts: if medio.es_5g { 0x0b } else { 0x1b },
                rts: rts && !(agregado && total > ah.caps.limite_rts),
                cts: !rts && p.intentos[0].cts,
                sin_acuse: p.sin_acuse,
                interrumpir: i + 1 == n,
                duracion_del_chip: tipo != desc::trama::PSPOLL,
                ldpc,
                potencia: 63,
                agregado: match (agregado, i) {
                    (false, _) => Agregado::No,
                    (true, 0) => Agregado::Primera { total: total.min(65535) as u16, delimitadores: delimitadores[0] as u8 },
                    (true, i) if i + 1 == n => Agregado::Ultima,
                    (true, i) => Agregado::Media { delimitadores: delimitadores[i] as u8 },
                },
                cola: cola_del_chip(q) as u8,
            };
            memoria.copiar_a(DATOS, &p.datos);
            if ar9003 {
                let mut palabras = d.para_9003();
                if ah.v.es_9462() || ah.v.es_9565() {
                    desc::Envio::alargar(&mut palabras);
                }
                for (k, w) in palabras.iter().enumerate() {
                    memoria.escribir::<u32>(4 * k, *w);
                }
            } else {
                for (k, w) in d.para_9002().iter().enumerate() {
                    memoria.escribir::<u32>(4 * k, *w);
                }
            }
        }
        publicar();
        let primero = buffers.first().and_then(|&b| self.buffers.get(b)).map(|m| m.bus() as u32);
        let c = &mut self.colas[q];
        c.volando = buffers.into_iter().zip(tanda).collect();
        c.agregado = agregado;
        c.desde = Some(Instante::ahora());
        if let Some(primero) = primero {
            ah.poner_inicio_de_cola(cola_del_chip(q), primero);
            if !ar9003 {
                ah.arrancar_cola(cola_del_chip(q));
            }
        }
    }

    /// La tasa con que salió y cuántos intentos hubo en total.
    fn lo_que_salio(p: &Pendiente, medio: Medio, e: &desc::Estado) -> (Option<Tasa>, u8) {
        let usadas: Vec<&Intento> = p.intentos.iter().filter(|i| i.veces > 0).collect();
        let serie = usize::from(e.serie).min(usadas.len().saturating_sub(1));
        let antes: u32 = usadas.iter().take(serie).map(|i| u32::from(i.veces)).sum();
        let total = (antes + u32::from(e.fallos_datos) + 1).min(255) as u8;
        let tasa = usadas.get(serie).map(|i| match i.tasa {
            Tasa::Ht { mcs, ancho, gi_corto } if !medio.ht40 && ancho.mhz() >= 40 => {
                Tasa::Ht { mcs, ancho: controlador::familias::wifi::Ancho::M20, gi_corto }
            }
            t => t,
        });
        (tasa, total)
    }

    /// Resuelve la tanda (o su primera trama) con lo que dejó el chip.
    fn resolver(&mut self, ah: &mut Ath9, q: usize, medio: Medio, e: &desc::Estado, r: &mut Resultado) {
        if e.sin_datos {
            ah.subir_disparo_tx();
        }
        let c = &mut self.colas[q];
        let agregado = c.agregado;
        let resueltas: Vec<(usize, Pendiente)> =
            if agregado { c.volando.drain(..).collect() } else { c.volando.pop_front().into_iter().collect() };
        c.desde = if c.volando.is_empty() { None } else { Some(Instante::ahora()) };
        let mut otra_vez = Vec::new();
        let (mut tramas, mut acusadas) = (0u16, 0u16);
        let mut informe: Option<(Option<u16>, Option<Tasa>, u8)> = None;
        for (b, mut p) in resueltas {
            self.libres.push(b);
            let acusada = if agregado {
                let distancia = p.secuencia().wrapping_sub(e.secuencia) & 0xfff;
                !e.filtrada && distancia < 64 && e.bloque.is_some_and(|m| m >> distancia & 1 != 0)
            } else {
                e.acusada
            };
            let (tasa, intentos) = Self::lo_que_salio(&p, medio, e);
            self.cuentas.reintentos = self.cuentas.reintentos.wrapping_add(u64::from(intentos.saturating_sub(1)));
            if agregado && !acusada && p.reintentos < REINTENTOS {
                p.reintentos += 1;
                if p.datos.len() > 1 {
                    p.datos[1] |= REINTENTO;
                }
                tramas += 1;
                informe = Some((p.estacion, tasa, intentos));
                otra_vez.push(p);
                continue;
            }
            if acusada {
                self.cuentas.tramas = self.cuentas.tramas.wrapping_add(1);
                self.cuentas.bytes = self.cuentas.bytes.wrapping_add(u64::from(p.largo_aire));
            } else {
                self.cuentas.errores = self.cuentas.errores.wrapping_add(1);
                self.cuentas.sin_acuse = self.cuentas.sin_acuse.wrapping_add(1);
                if agregado {
                    // Que el otro avance su ventana y no espere lo que ya no va.
                    let aviso = trama::pedir_avance(&p.direccion(4), &p.direccion(10), p.tid.unwrap_or(0), p.secuencia() + 1);
                    otra_vez.push(Pendiente {
                        datos: aviso.to_vec(),
                        largo_aire: aviso.len() as u16 + 4,
                        estacion: p.estacion,
                        tid: None,
                        marca: 0,
                        clave: None,
                        intentos: [Intento::default(); 4],
                        sin_acuse: false,
                        agregable: false,
                        reintentos: 0,
                    });
                }
            }
            if agregado {
                tramas += 1;
                acusadas += u16::from(acusada);
                informe = Some((p.estacion, tasa, intentos));
            } else if p.marca != 0 || p.estacion.is_some() {
                r.enviadas.push(Enviada {
                    marca: p.marca,
                    estacion: p.estacion,
                    acusada: acusada && !p.sin_acuse,
                    dormia: e.filtrada,
                    tasa,
                    intentos,
                    tramas: 0,
                    acusadas: 0,
                });
            }
        }
        if let Some((estacion, tasa, intentos)) = informe {
            r.enviadas.push(Enviada {
                marca: 0,
                estacion,
                acusada: acusadas > 0,
                dormia: e.filtrada,
                tasa,
                intentos,
                tramas,
                acusadas,
            });
        }
        let c = &mut self.colas[q];
        for p in otra_vez.into_iter().rev() {
            c.pendientes.push_front(p);
        }
        if c.llena && c.pendientes.len() < EN_COLA / 2 {
            c.llena = false;
            r.hay_lugar |= 1 << q.min(3);
        }
    }

    /// Recoge lo que el chip haya terminado.
    pub fn atender(&mut self, ah: &mut Ath9, medio: Medio, r: &mut Resultado) {
        if ah.v.es_9003() {
            for _ in 0..ESTADOS {
                let Some(anillo) = &self.estados else { return };
                let base = self.cabeza * LARGO_ESTADO;
                if anillo.leer32(base + 8 * 4) & 1 == 0 {
                    return;
                }
                recoger();
                let mut d = [0u32; desc::PALABRAS_ESTADO_9003];
                for (k, w) in d.iter_mut().enumerate() {
                    *w = anillo.leer32(base + 4 * k);
                }
                anillo.poner_cero(base, LARGO_ESTADO);
                self.cabeza = (self.cabeza + 1) % ESTADOS;
                if let Some(Ok((cola, e))) = desc::estado_9003(&d) {
                    // La de balizas también deja su estado: no hay nada que hacer con él.
                    if let Some(q) = (0..COLAS).find(|&q| cola_del_chip(q) == u32::from(cola))
                        && !self.colas[q].volando.is_empty()
                    {
                        self.resolver(ah, q, medio, &e, r);
                    }
                }
            }
            return;
        }
        for q in 0..COLAS {
            // En un agregado el estado queda en la última subtrama.
            loop {
                let c = &self.colas[q];
                let ultima = if c.agregado { c.volando.back() } else { c.volando.front() };
                let Some(memoria) = ultima.and_then(|(b, _)| self.buffers.get(*b)) else { break };
                if memoria.leer32(23 * 4) & 1 == 0 {
                    break;
                }
                recoger();
                let mut d = [0u32; desc::PALABRAS_TX_9002];
                for (k, w) in d.iter_mut().enumerate() {
                    *w = memoria.leer32(4 * k);
                }
                let Some(e) = desc::estado_9002(&d) else { break };
                self.resolver(ah, q, medio, &e, r);
            }
        }
    }

    /// Si alguna cola lleva demasiado sin contestar.
    pub fn atascado(&self) -> Option<String> {
        self.colas.iter().enumerate().find_map(|(q, c)| {
            let ms = c.desde?.transcurrido().como_ms();
            (ms > ATASCO_MS).then(|| format!("la cola {} no contesta hace {} ms", cola_del_chip(q), ms))
        })
    }
}
