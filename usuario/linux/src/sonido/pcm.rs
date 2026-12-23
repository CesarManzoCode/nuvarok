//! Un flujo PCM (`pcmC0D0p` y `pcmC0D0c`). El búfer circular del programa es
//! un objeto de memoria con sus páginas de estado y de control donde ALSA las
//! espera; un hilo lo lleva al flujo del servicio a la velocidad a la que
//! suena.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::any::Any;
use core::sync::atomic::{AtomicU32, Ordering};

use biblioteca as nv;
use nv::sinc::Mutex;
use nv::{Memoria, eprintln};
use sonido::{Captura, Flujo, FormatoPcm, PREDETERMINADA};

use super::parametros::{self, ACCESO_MAPEADO, ACCESO_ESCRITURA, Config};
use super::{Tarjeta, marca, poner_texto};
use crate::archivo::{Archivo, Estado, Mapeable, modo, numero_aparato, o};
use crate::errno::{Errno, Res};
use crate::espera::{Cola, esperar, ev};
use crate::hilo::Hilo;
use crate::usuario;

/// Desplazamientos de `mmap` (`SNDRV_PCM_MMAP_OFFSET_*`).
const PAGINA_ESTADO: u64 = 0x8000_0000;
const PAGINA_CONTROL: u64 = 0x8100_0000;
/// La memoria es dispersa: solo ocupa lo que se toca.
const TAMANO_MEMORIA: u64 = PAGINA_CONTROL + 0x1000;

const EBADFD: Errno = Errno(77);

const ABIERTO: u32 = 0;
const CONFIGURADO: u32 = 1;
const PREPARADO: u32 = 2;
const EN_MARCHA: u32 = 3;
const XRUN: u32 = 4;
const VACIANDO: u32 = 5;
const PAUSADO: u32 = 6;

/// `struct snd_pcm_sw_params`: lo que se usa.
#[derive(Clone, Copy, Default)]
struct Umbrales {
    arranque: u64,
    parada: u64,
    limite: u64,
}

struct Interior {
    estado: u32,
    config: Option<Config>,
    umbrales: Umbrales,
    memoria: Arc<Memoria>,
    /// Posición del aparato y del programa, en cuadros módulo `limite`.
    hw: u64,
    appl: u64,
    avail_min: u64,
    /// Posición en que se abrió el flujo del servicio, y cuadros desde ella.
    base: u64,
    enviados: u64,
    sonados: u64,
    flujo: Option<Flujo<'static>>,
    captura: Option<Captura<'static>>,
    disparo: [u64; 2],
    acceso: u32,
}

/// Lo que de un flujo abierto muestra `/proc/asound`.
pub struct Informe {
    /// Proceso que lo abrió.
    pub pid: i32,
    /// `None` mientras no se han fijado sus parámetros.
    pub config: Option<Config>,
    pub acceso: u32,
    pub estado: u32,
    pub disparo: [u64; 2],
    pub marca: [u64; 2],
    pub demora: i64,
    pub disponible: u64,
    pub hw: u64,
    pub appl: u64,
}

pub struct Pcm {
    tarjeta: &'static Tarjeta,
    grabacion: bool,
    pid: i32,
    subdispositivo: AtomicU32,
    banderas: AtomicU32,
    interior: Mutex<Interior>,
    cola: Cola,
}

/// De una muestra del programa a 32 bits con signo a plena escala.
fn a_entero(formato: u32, b: &[u8]) -> i32 {
    match formato {
        1 => (i32::from(b[0]) - 128) << 24,
        2 => i32::from(i16::from_le_bytes([b[0], b[1]])) << 16,
        6 => i32::from_le_bytes([0, b[0], b[1], b[2]]),
        14 => (f32::from_le_bytes([b[0], b[1], b[2], b[3]]) * 2_147_483_648.0) as i32,
        32 => i32::from_le_bytes([0, b[0], b[1], b[2]]),
        _ => i32::from_le_bytes([b[0], b[1], b[2], b[3]]),
    }
}

fn de_entero(formato: u32, v: i32, b: &mut [u8]) {
    match formato {
        1 => b[0] = ((v >> 24) + 128) as u8,
        2 => b.copy_from_slice(&((v >> 16) as i16).to_le_bytes()),
        6 => b.copy_from_slice(&(v >> 8).to_le_bytes()),
        14 => b.copy_from_slice(&(v as f32 / 2_147_483_648.0).to_le_bytes()),
        32 => b.copy_from_slice(&v.to_le_bytes()[1..4]),
        _ => b.copy_from_slice(&v.to_le_bytes()),
    }
}

/// Lo que se le pide al servicio: 8 y 16 bits tal cual y lo demás en 32.
fn formato_del_servicio(c: &Config) -> FormatoPcm {
    let bits = match c.formato {
        1 => 8,
        2 => 16,
        _ => 32,
    };
    FormatoPcm { frecuencia: c.frecuencia, bits, canales: c.canales }
}

impl Interior {
    /// `a - b` en la rueda de posiciones.
    fn distancia(&self, a: u64, b: u64) -> u64 {
        let l = self.umbrales.limite.max(1);
        (a % l + l - b % l) % l
    }

    fn sumar(&self, a: u64, n: u64) -> u64 {
        (a + n) % self.umbrales.limite.max(1)
    }

    /// Cuadros escritos y no sonados; negativo si el aparato pasó al programa.
    fn pendientes(&self) -> i64 {
        let d = self.distancia(self.appl, self.hw);
        if d > self.umbrales.limite / 2 { d as i64 - self.umbrales.limite as i64 } else { d as i64 }
    }

    /// Lo que el programa puede escribir o leer ya.
    fn disponible(&self, grabacion: bool) -> u64 {
        let Some(c) = self.config else { return 0 };
        if grabacion {
            self.distancia(self.hw, self.appl)
        } else {
            (c.bufer as i64 - self.pendientes()).max(0) as u64
        }
    }

    fn leer_control(&mut self) {
        let mut b = [0u8; 16];
        if self.memoria.leer(PAGINA_CONTROL, &mut b).is_ok() {
            let palabra = |i: usize| b.get(i..i + 8).and_then(|x| x.try_into().ok()).map_or(0, u64::from_le_bytes);
            self.appl = palabra(0) % self.umbrales.limite.max(1);
            self.avail_min = palabra(8).max(1);
        }
    }

    fn escribir_pagina(&self, donde: u64, palabras: &[u64]) {
        let bytes: Vec<u8> = palabras.iter().flat_map(|p| p.to_le_bytes()).collect();
        if let Err(e) = self.memoria.escribir(donde, &bytes) {
            eprintln!("linux: sonido: no se pudo publicar la posición: {}", e.nombre());
        }
    }

    fn publicar_control(&self) {
        self.escribir_pagina(PAGINA_CONTROL, &[self.appl, self.avail_min]);
    }

    fn publicar_estado(&self) {
        let [s, ns] = marca();
        // state, hw_ptr, tstamp, suspended_state y audio_tstamp.
        self.escribir_pagina(PAGINA_ESTADO, &[u64::from(self.estado), self.hw, s, ns, 0, s, ns]);
    }

    fn cambiar(&mut self, estado: u32) {
        self.estado = estado;
        self.disparo = marca();
        self.publicar_estado();
    }

    /// Cierra los flujos del servicio: lo que quedaba sin sonar no suena.
    fn cerrar_flujo(&mut self) {
        self.flujo = None;
        self.captura = None;
        (self.base, self.enviados, self.sonados) = (self.hw, 0, 0);
    }

    fn fallar(&mut self, que: &str, e: impl core::fmt::Display) {
        eprintln!("linux: sonido: {}: {}", que, e);
        self.cerrar_flujo();
        self.cambiar(XRUN);
    }

    /// Copia `n` cuadros del programa desde la posición `desde`, convertidos.
    fn sacar(&self, c: &Config, desde: u64, n: u64, destino: &mut Vec<u8>) -> bool {
        let (cuadro, muestra) = (c.bytes_cuadro(), c.bytes_muestra());
        let salida = formato_del_servicio(c);
        let mut hechos = 0;
        destino.clear();
        while hechos < n {
            let en = (desde + hechos) % c.bufer;
            let trozo = (n - hechos).min(c.bufer - en);
            let mut crudo = alloc::vec![0u8; trozo as usize * cuadro];
            if self.memoria.leer(en * cuadro as u64, &mut crudo).is_err() {
                return false;
            }
            for m in crudo.chunks_exact(muestra) {
                let v = a_entero(c.formato, m);
                match salida.bits {
                    8 => destino.push(((v >> 24) + 128) as u8),
                    16 => destino.extend_from_slice(&((v >> 16) as i16).to_le_bytes()),
                    _ => destino.extend_from_slice(&v.to_le_bytes()),
                }
            }
            hechos += trozo;
        }
        true
    }

    /// Guarda en el búfer, desde `desde`, lo capturado.
    fn meter(&self, c: &Config, desde: u64, datos: &[u8]) -> u64 {
        let de = formato_del_servicio(c);
        let (cuadro, muestra, origen) = (c.bytes_cuadro(), c.bytes_muestra(), de.bytes_muestra());
        let n = (datos.len() / de.bytes_cuadro()) as u64;
        let mut salida = alloc::vec![0u8; muestra];
        let mut convertido = Vec::with_capacity(n as usize * cuadro);
        for m in datos.chunks_exact(origen).take(n as usize * c.canales as usize) {
            let v = match de.bits {
                8 => (i32::from(m[0]) - 128) << 24,
                16 => i32::from(i16::from_le_bytes([m[0], m[1]])) << 16,
                _ => i32::from_le_bytes([m[0], m[1], m[2], m[3]]),
            };
            de_entero(c.formato, v, &mut salida);
            convertido.extend_from_slice(&salida);
        }
        let mut hechos = 0;
        while hechos < n {
            let en = (desde + hechos) % c.bufer;
            let trozo = (n - hechos).min(c.bufer - en);
            let (a, b) = (hechos as usize * cuadro, (hechos + trozo) as usize * cuadro);
            let Some(x) = convertido.get(a..b) else { break };
            if self.memoria.escribir(en * cuadro as u64, x).is_err() {
                break;
            }
            hechos += trozo;
        }
        hechos
    }

    fn sonar(&mut self, t: &'static Tarjeta, c: Config) {
        let formato = formato_del_servicio(&c);
        if self.flujo.is_none() {
            match t.cliente.abrir(PREDETERMINADA, formato) {
                Ok(f) => {
                    (self.base, self.enviados, self.sonados) = (self.hw, 0, 0);
                    self.flujo = Some(f);
                }
                Err(e) => return self.fallar("no se pudo abrir la salida", e),
            }
        }
        let Some(flujo) = &self.flujo else { return };
        let p = match flujo.posicion() {
            Ok(p) => p,
            Err(e) => return self.fallar("se perdió el flujo de salida", e),
        };
        let sonados = (p.reproducidos.min(p.aceptados) / formato.bytes_cuadro() as u64).min(self.enviados);
        self.sonados = sonados.max(self.sonados);
        self.hw = self.sumar(self.base, self.sonados);
        // Hasta unos 100 ms por delante: más solo retrasaría las pausas.
        let ventana = u64::from(c.frecuencia / 10);
        // Sin parada por falta de datos (`stop_threshold` sobre el búfer), el
        // aparato sigue adelante y suena silencio.
        let libre = self.umbrales.parada > c.bufer;
        let mut datos = Vec::new();
        while self.enviados - self.sonados < ventana {
            let escritos = self.distancia(self.appl, self.base);
            let por_enviar = if escritos > self.umbrales.limite / 2 { 0 } else { escritos.saturating_sub(self.enviados) };
            let hueco = ventana - (self.enviados - self.sonados);
            let n = if por_enviar != 0 {
                let n = por_enviar.min(hueco).min(2048);
                if !self.sacar(&c, self.sumar(self.base, self.enviados), n, &mut datos) {
                    return self.fallar("no se pudo leer el búfer", "la memoria no alcanza");
                }
                n
            } else if libre && self.estado == EN_MARCHA && self.enviados - self.sonados < u64::from(c.frecuencia / 50) {
                let n = u64::from(c.frecuencia / 100);
                datos.clear();
                datos.resize(n as usize * formato.bytes_cuadro(), if formato.bits == 8 { 128 } else { 0 });
                n
            } else {
                break;
            };
            let Some(flujo) = &self.flujo else { return };
            match flujo.escribir(&datos) {
                Ok(0) => break,
                Ok(bytes) => {
                    let aceptados = (bytes / formato.bytes_cuadro()) as u64;
                    self.enviados += aceptados;
                    if aceptados < n {
                        break;
                    }
                }
                Err(e) => return self.fallar("no se pudo escribir a la salida", e),
            }
        }
        let todo_enviado = self.distancia(self.appl, self.base) <= self.enviados;
        if self.estado == VACIANDO {
            if todo_enviado {
                let Some(flujo) = &self.flujo else { return };
                match flujo.pedir_vaciado() {
                    Ok(p) if p.terminado() => {
                        self.hw = self.appl;
                        self.cerrar_flujo();
                        self.cambiar(CONFIGURADO);
                    }
                    Ok(_) => {}
                    Err(e) => self.fallar("no se pudo vaciar la salida", e),
                }
            }
        } else if self.disponible(false) >= self.umbrales.parada {
            self.cerrar_flujo();
            self.cambiar(XRUN);
        }
    }

    fn grabar(&mut self, t: &'static Tarjeta, c: Config) {
        if self.captura.is_none() {
            let entrada = t.cliente.entradas().map(|e| e.iter().find(|e| e.utilizable != 0 && e.conectada()).map(|e| e.id));
            let abierta = match entrada {
                Ok(Some(id)) => t.cliente.abrir_captura(id, formato_del_servicio(&c)),
                Ok(None) => return self.fallar("no hay ninguna entrada conectada", "conecte un micrófono"),
                Err(e) => Err(e),
            };
            match abierta {
                Ok(x) => self.captura = Some(x),
                Err(e) => return self.fallar("no se pudo abrir la entrada", e),
            }
        }
        // Con tope por vuelta.
        for _ in 0..8 {
            let Some(captura) = &self.captura else { return };
            let lectura = match captura.leer() {
                Ok(l) => l,
                Err(e) => return self.fallar("no se pudo leer la entrada", e),
            };
            if lectura.muestras.is_empty() {
                break;
            }
            let n = self.meter(&c, self.hw, &lectura.muestras);
            self.hw = self.sumar(self.hw, n);
            let lleno = self.disponible(true);
            if lleno >= self.umbrales.parada && self.umbrales.parada <= c.bufer {
                self.cerrar_flujo();
                self.cambiar(XRUN);
                return;
            }
        }
    }

    /// Pone al día las posiciones; `true` si el flujo sigue en marcha.
    fn avanzar(&mut self, t: &'static Tarjeta, grabacion: bool) -> bool {
        let Some(c) = self.config else { return false };
        self.leer_control();
        match self.estado {
            EN_MARCHA if grabacion => self.grabar(t, c),
            EN_MARCHA | VACIANDO => self.sonar(t, c),
            _ => return false,
        }
        self.publicar_estado();
        matches!(self.estado, EN_MARCHA | VACIANDO)
    }

    /// Los `ev::*` que tiene ahora.
    fn listo(&self, grabacion: bool) -> u32 {
        let bien = if grabacion { ev::ENTRADA | ev::ENTRADA_NORMAL } else { ev::SALIDA | ev::SALIDA_NORMAL };
        match self.estado {
            PREPARADO | EN_MARCHA | PAUSADO if self.disponible(grabacion) >= self.avail_min => bien,
            PREPARADO | EN_MARCHA | PAUSADO | VACIANDO => 0,
            _ => bien | ev::ERROR,
        }
    }

    fn exigir(&self, estados: &[u32]) -> Res<()> {
        if estados.contains(&self.estado) { Ok(()) } else { Err(EBADFD) }
    }

    fn arrancar(&mut self, t: &'static Tarjeta, grabacion: bool) -> Res<()> {
        self.exigir(&[PREPARADO])?;
        if !grabacion && self.pendientes() <= 0 && self.umbrales.parada <= self.config.map_or(0, |c| c.bufer) {
            return Err(Errno::EPIPE);
        }
        self.cerrar_flujo();
        self.cambiar(EN_MARCHA);
        t.timbre.tocar();
        Ok(())
    }

    fn preparar(&mut self) -> Res<()> {
        if self.config.is_none() {
            return Err(EBADFD);
        }
        if matches!(self.estado, EN_MARCHA | VACIANDO) {
            return Err(Errno::EBUSY);
        }
        self.cerrar_flujo();
        self.leer_control();
        self.appl = self.hw;
        self.publicar_control();
        self.cambiar(PREPARADO);
        Ok(())
    }

    /// `struct snd_pcm_status`.
    fn informe(&self, grabacion: bool) -> [u64; 19] {
        let mut s = [0u64; 19];
        let [seg, ns] = marca();
        s[0] = u64::from(self.estado);
        [s[1], s[2]] = self.disparo;
        (s[3], s[4]) = (seg, ns);
        (s[5], s[6]) = (self.appl, self.hw);
        s[7] = self.demora(grabacion) as u64;
        s[8] = self.disponible(grabacion);
        s[9] = self.config.map_or(0, |c| c.bufer);
        (s[12], s[13]) = (seg, ns);
        (s[14], s[15]) = (seg, ns);
        s
    }

    fn demora(&self, grabacion: bool) -> i64 {
        if grabacion { self.disponible(true) as i64 } else { self.pendientes() }
    }
}

impl Pcm {
    pub fn nuevo(tarjeta: &'static Tarjeta, grabacion: bool, banderas: u32, pid: i32) -> Res<Arc<Pcm>> {
        let memoria = Arc::new(Memoria::crear(TAMANO_MEMORIA)?);
        let interior = Interior {
            estado: ABIERTO,
            config: None,
            umbrales: Umbrales::default(),
            memoria,
            hw: 0,
            appl: 0,
            avail_min: 1,
            base: 0,
            enviados: 0,
            sonados: 0,
            flujo: None,
            captura: None,
            disparo: [0, 0],
            acceso: ACCESO_ESCRITURA,
        };
        Ok(Arc::new(Pcm {
            tarjeta,
            grabacion,
            pid,
            subdispositivo: AtomicU32::new(u32::MAX),
            banderas: AtomicU32::new(banderas),
            interior: Mutex::new(interior),
            cola: Cola::nueva(),
        }))
    }

    pub fn es(&self, grabacion: bool, subdispositivo: u32) -> bool {
        self.grabacion == grabacion && self.subdispositivo.load(Ordering::Relaxed) == subdispositivo
    }

    pub fn fijar_subdispositivo(&self, n: u32) {
        self.subdispositivo.store(n, Ordering::Relaxed);
    }

    pub fn informe_de_proc(&self) -> Informe {
        let mut i = self.interior.tomar();
        i.leer_control();
        Informe {
            pid: self.pid,
            config: i.config,
            acceso: i.acceso,
            estado: i.estado,
            disparo: i.disparo,
            marca: marca(),
            demora: i.demora(self.grabacion),
            disponible: i.disponible(self.grabacion),
            hw: i.hw,
            appl: i.appl,
        }
    }

    /// Una vuelta del hilo de sonido; `true` si sigue en marcha.
    pub fn paso(&self) -> bool {
        let (sigue, listo) = {
            let mut i = self.interior.tomar();
            let antes = i.estado;
            let sigue = i.avanzar(self.tarjeta, self.grabacion);
            let listo = if antes != i.estado { i.listo(self.grabacion) | ev::ERROR } else { i.listo(self.grabacion) };
            (sigue, listo)
        };
        if listo != 0 {
            self.cola.despertar(listo);
        }
        sigue
    }

    fn sin_esperar(&self) -> bool {
        self.banderas.load(Ordering::Relaxed) & o::SIN_ESPERAR != 0
    }

    /// `WRITEI_FRAMES` y `READI_FRAMES`: cuántos cuadros se movieron.
    fn mover_cuadros(&self, h: &Hilo, dir: u64, cuadros: u64) -> Res<u64> {
        let mut hechos = 0u64;
        let grabacion = self.grabacion;
        let interes = if grabacion { ev::ENTRADA } else { ev::SALIDA } | ev::ERROR;
        let r = esperar(h, &[(&self.cola, interes)], None, || {
            let mut i = self.interior.tomar();
            i.leer_control();
            let Some(c) = i.config else { return Some(Err(EBADFD)) };
            match i.estado {
                XRUN => return Some(Err(Errno::EPIPE)),
                PREPARADO | EN_MARCHA | PAUSADO => {}
                _ => return Some(Err(EBADFD)),
            }
            // Leer de una entrada preparada la arranca.
            if grabacion && i.estado == PREPARADO {
                if let Err(e) = i.arrancar(self.tarjeta, true) {
                    return Some(Err(e));
                }
            }
            let cuadro = c.bytes_cuadro() as u64;
            loop {
                let en = i.appl % c.bufer;
                let n = (cuadros - hechos).min(i.disponible(grabacion)).min(c.bufer - en).min(4096);
                if n == 0 {
                    break;
                }
                let mut b = alloc::vec![0u8; (n * cuadro) as usize];
                let direccion = dir.saturating_add(hechos * cuadro);
                let copiado = if grabacion {
                    i.memoria.leer(en * cuadro, &mut b).map_err(Errno::from).and_then(|()| usuario::escribir_bytes(direccion, &b))
                } else {
                    usuario::leer_bytes(direccion, &mut b)
                        .and_then(|()| i.memoria.escribir(en * cuadro, &b).map_err(Errno::from))
                };
                if let Err(e) = copiado {
                    return Some(Err(e));
                }
                i.appl = i.sumar(i.appl, n);
                i.publicar_control();
                hechos += n;
            }
            if !grabacion && i.estado == PREPARADO && i.pendientes() >= i.umbrales.arranque as i64 {
                if let Err(e) = i.arrancar(self.tarjeta, false) {
                    return Some(Err(e));
                }
            }
            if hechos >= cuadros {
                Some(Ok(()))
            } else if self.sin_esperar() {
                Some(Err(Errno::EAGAIN))
            } else {
                None
            }
        });
        match r {
            Ok(()) => Ok(hechos),
            Err(_) if hechos != 0 => Ok(hechos),
            Err(e) => Err(e),
        }
    }

    /// `HW_REFINE` y `HW_PARAMS`.
    fn parametros(&self, dir: u64, elegir: bool) -> Res {
        let mut c = usuario::leer::<parametros::Crudo>(dir)?;
        if !elegir {
            parametros::refinar(&mut c)?;
        } else {
            let mut i = self.interior.tomar();
            i.exigir(&[ABIERTO, CONFIGURADO, PREPARADO])?;
            let (config, acceso) = parametros::elegir(&mut c)?;
            debug_assert!(acceso == ACCESO_MAPEADO || acceso == ACCESO_ESCRITURA);
            let mut limite = config.bufer;
            while limite * 2 <= i64::MAX as u64 - config.bufer {
                limite *= 2;
            }
            i.cerrar_flujo();
            i.config = Some(config);
            i.acceso = acceso;
            i.umbrales = Umbrales { arranque: 1, parada: config.bufer, limite };
            (i.hw, i.appl, i.base, i.avail_min) = (0, 0, 0, config.periodo);
            i.publicar_control();
            i.cambiar(CONFIGURADO);
        }
        usuario::escribir(dir, &c)?;
        Ok(0)
    }

    fn sincronizar(&self, dir: u64) -> Res {
        // `struct snd_pcm_sync_ptr`: banderas, estado y control.
        let mut s = usuario::leer::<[u64; 17]>(dir)?;
        let banderas = s[0] as u32;
        let mut i = self.interior.tomar();
        if banderas & 1 != 0 {
            i.avanzar(self.tarjeta, self.grabacion);
            if i.estado == XRUN {
                return Err(Errno::EPIPE);
            }
        }
        i.leer_control();
        if banderas & 2 == 0 {
            i.appl = s[9] % i.umbrales.limite.max(1);
        }
        if banderas & 4 == 0 {
            i.avail_min = s[10].max(1);
        }
        i.publicar_control();
        let [seg, ns] = marca();
        s[1..9].copy_from_slice(&[u64::from(i.estado), i.hw, seg, ns, 0, seg, ns, 0]);
        (s[9], s[10]) = (i.appl, i.avail_min);
        drop(i);
        usuario::escribir(dir, &s)?;
        Ok(0)
    }
}

impl Archivo for Pcm {
    fn control(&self, h: &Hilo, orden: u32, arg: u64) -> Res {
        if (orden >> 8) & 0xff != u32::from(b'A') {
            return Err(Errno::ENOTTY);
        }
        let grabacion = self.grabacion;
        match orden & 0xff {
            // Versión del protocolo: 2.0.18.
            0x00 => usuario::escribir(arg, &(2i32 << 16 | 18))?,
            0x01 => {
                let mut b = [0u8; 288];
                let sub = self.subdispositivo.load(Ordering::Relaxed);
                b[4..8].copy_from_slice(&sub.to_le_bytes());
                b[8..12].copy_from_slice(&u32::from(grabacion).to_le_bytes());
                poner_texto(&mut b[16..80], "Nuvarok");
                poner_texto(&mut b[80..160], "Sonido de Nuvarok");
                poner_texto(&mut b[160..192], "subdevice #0");
                b[200..204].copy_from_slice(&8u32.to_le_bytes());
                b[204..208].copy_from_slice(&8u32.to_le_bytes());
                usuario::escribir_bytes(arg, &b)?;
            }
            // Marcas de tiempo y versión del programa: siempre monotónicas.
            0x02..=0x04 => {
                usuario::leer::<i32>(arg)?;
            }
            0x10 => return self.parametros(arg, false),
            0x11 => return self.parametros(arg, true),
            0x12 => {
                let mut i = self.interior.tomar();
                i.exigir(&[CONFIGURADO, PREPARADO, XRUN])?;
                i.cerrar_flujo();
                i.config = None;
                i.cambiar(ABIERTO);
            }
            0x13 => {
                let mut s = usuario::leer::<[u64; 17]>(arg)?;
                let mut i = self.interior.tomar();
                if i.config.is_none() {
                    return Err(EBADFD);
                }
                i.avail_min = s[2].max(1);
                (i.umbrales.arranque, i.umbrales.parada) = (s[4], s[5]);
                s[8] = i.umbrales.limite;
                i.publicar_control();
                drop(i);
                usuario::escribir(arg, &s)?;
            }
            0x20 | 0x24 => {
                let mut i = self.interior.tomar();
                i.avanzar(self.tarjeta, grabacion);
                let s = i.informe(grabacion);
                drop(i);
                usuario::escribir(arg, &s)?;
            }
            0x21 => {
                let mut i = self.interior.tomar();
                i.avanzar(self.tarjeta, grabacion);
                i.exigir(&[PREPARADO, EN_MARCHA, PAUSADO, VACIANDO, XRUN])?;
                if i.estado == XRUN {
                    return Err(Errno::EPIPE);
                }
                let d = i.demora(grabacion);
                drop(i);
                usuario::escribir(arg, &d)?;
            }
            0x22 => {
                let mut i = self.interior.tomar();
                i.avanzar(self.tarjeta, grabacion);
                if i.estado == XRUN {
                    return Err(Errno::EPIPE);
                }
            }
            0x23 => return self.sincronizar(arg),
            0x32 => {
                let mut b = usuario::leer::<[u8; 24]>(arg)?;
                let canal = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                let c = self.interior.tomar().config.ok_or(EBADFD)?;
                if canal >= c.canales {
                    return Err(Errno::EINVAL);
                }
                let bits = c.bytes_muestra() as u32 * 8;
                b[8..16].fill(0);
                b[16..20].copy_from_slice(&(canal * bits).to_le_bytes());
                b[20..24].copy_from_slice(&(bits * c.canales).to_le_bytes());
                usuario::escribir(arg, &b)?;
            }
            0x40 => self.interior.tomar().preparar()?,
            0x41 => {
                let mut i = self.interior.tomar();
                i.exigir(&[PREPARADO, EN_MARCHA, PAUSADO, VACIANDO])?;
                i.cerrar_flujo();
                i.appl = i.hw;
                i.publicar_control();
                self.tarjeta.timbre.tocar();
            }
            0x42 => {
                let mut i = self.interior.tomar();
                i.leer_control();
                i.arrancar(self.tarjeta, grabacion)?;
            }
            0x43 => {
                let mut i = self.interior.tomar();
                if i.config.is_none() {
                    return Err(EBADFD);
                }
                i.cerrar_flujo();
                i.cambiar(CONFIGURADO);
                drop(i);
                self.cola.despertar(ev::LECTURA | ev::ESCRITURA);
            }
            0x44 => {
                {
                    let mut i = self.interior.tomar();
                    i.leer_control();
                    match i.estado {
                        PREPARADO if !grabacion && i.pendientes() > 0 => {
                            i.cambiar(VACIANDO);
                            self.tarjeta.timbre.tocar();
                        }
                        EN_MARCHA if !grabacion => i.cambiar(VACIANDO),
                        PAUSADO if !grabacion => {
                            i.cambiar(VACIANDO);
                            self.tarjeta.timbre.tocar();
                        }
                        VACIANDO => {}
                        ABIERTO => return Err(EBADFD),
                        _ => {
                            i.cerrar_flujo();
                            i.cambiar(CONFIGURADO);
                        }
                    }
                }
                esperar(h, &[(&self.cola, ev::LECTURA | ev::ESCRITURA | ev::ERROR)], None, || {
                    match self.interior.tomar().estado {
                        VACIANDO if self.sin_esperar() => Some(Err(Errno::EAGAIN)),
                        VACIANDO => None,
                        XRUN => Some(Err(Errno::EPIPE)),
                        _ => Some(Ok(())),
                    }
                })?;
            }
            0x45 => {
                let mut i = self.interior.tomar();
                if arg != 0 {
                    i.exigir(&[EN_MARCHA])?;
                    i.avanzar(self.tarjeta, grabacion);
                    i.cerrar_flujo();
                    i.cambiar(PAUSADO);
                } else {
                    i.exigir(&[PAUSADO])?;
                    i.cambiar(EN_MARCHA);
                    self.tarjeta.timbre.tocar();
                }
            }
            // REWIND y FORWARD: mueven la posición del programa.
            0x46 | 0x49 => {
                let pedidos = usuario::leer::<u64>(arg)?;
                let mut i = self.interior.tomar();
                i.leer_control();
                i.exigir(&[PREPARADO, EN_MARCHA, PAUSADO])?;
                let n = if orden & 0xff == 0x49 {
                    let n = pedidos.min(i.disponible(grabacion));
                    i.appl = i.sumar(i.appl, n);
                    n
                } else {
                    let puede = if grabacion {
                        i.config.map_or(0, |c| c.bufer).saturating_sub(i.disponible(true))
                    } else {
                        // No se puede deshacer lo ya entregado al servicio.
                        i.distancia(i.appl, i.base).saturating_sub(i.enviados).min(i.pendientes().max(0) as u64)
                    };
                    let n = pedidos.min(puede);
                    i.appl = i.distancia(i.appl, n);
                    n
                };
                i.publicar_control();
                drop(i);
                usuario::escribir(arg, &n)?;
                return Ok(n as i64);
            }
            // RESUME: nunca se suspende.
            0x47 => return Err(Errno::ENOSYS),
            0x48 => {
                let mut i = self.interior.tomar();
                i.exigir(&[PREPARADO, EN_MARCHA, PAUSADO, VACIANDO])?;
                i.cerrar_flujo();
                i.cambiar(XRUN);
            }
            0x50 | 0x51 => {
                if (orden & 0xff == 0x51) != grabacion {
                    return Err(Errno::EINVAL);
                }
                // `struct snd_xferi`: resultado, búfer y cuadros.
                let [_, dir, cuadros] = usuario::leer::<[u64; 3]>(arg)?;
                let n = self.mover_cuadros(h, dir, cuadros)?;
                usuario::escribir(arg, &n)?;
            }
            // Sin entrelazar y enlazar flujos: no se admiten.
            0x52 | 0x53 => return Err(Errno::EINVAL),
            0x60 | 0x61 => return Err(Errno::EOPNOTSUPP),
            _ => return Err(Errno::ENOTTY),
        }
        Ok(0)
    }

    fn mapear(&self, _h: &Hilo, _escribible: bool) -> Res<Mapeable> {
        let memoria = self.interior.tomar().memoria.clone();
        Ok(Mapeable::Memoria { memoria, tamano: TAMANO_MEMORIA })
    }

    fn estado(&self, _h: &Hilo) -> Res<Estado> {
        Ok(Estado {
            modo: modo::CARACTERES | 0o666,
            enlaces: 1,
            aparato_propio: numero_aparato(116, if self.grabacion { 24 } else { 16 }),
            tamano_bloque: 4096,
            ..Estado::default()
        })
    }

    fn listo(&self, _h: &Hilo) -> u32 {
        let mut i = self.interior.tomar();
        i.leer_control();
        i.listo(self.grabacion)
    }

    fn colas(&self) -> Vec<&Cola> {
        alloc::vec![&self.cola]
    }

    fn banderas(&self, nuevas: u32) {
        self.banderas.store(nuevas, Ordering::Relaxed);
    }

    fn nombre(&self) -> String {
        String::from(if self.grabacion { "/dev/snd/pcmC0D0c" } else { "/dev/snd/pcmC0D0p" })
    }

    fn como_cualquiera(&self) -> &dyn Any {
        self
    }
}
