//! Las tuberías de una topología en marcha: por cada PCM que se abre se crean en
//! el DSP los componentes de su camino (los que ya estén por otro flujo se
//! comparten), se unen, y se arrancan, paran y deshacen. Vale para los dos IPC.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use controlador::fallo::Causa;
use controlador::familias::sonido::{FRECUENCIAS, Modo};
use controlador::{Con, Fallo};

use crate::bytes::Escritor;
use crate::buzon::Buzon;
use crate::firmware::Tabla4;
use crate::ipc3::{self, Comp, ConfigComp, Disparo};
use crate::ipc4::{self, Estado, Extremo};
use crate::tokens as tk;
use crate::tplg::{ConfigHw, Enlace, Topologia, Widget, clase};

/// El formato de un flujo del anfitrión.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FormatoPcm {
    pub frecuencia: u32,
    /// 16 o 32.
    pub contenedor: u32,
    pub validos: u32,
    pub canales: u32,
}

/// El búfer y el canal de DMA del anfitrión de un flujo.
#[derive(Clone, Copy, Debug, Default)]
pub struct Anfitrion {
    /// La etiqueta de flujo (Intel) o el canal de DMA.
    pub etiqueta: u32,
    /// IPC 3: la dirección física de la tabla de páginas y cuántas son.
    pub tabla: u32,
    pub paginas: u32,
    pub bytes: u32,
    pub bytes_periodo: u32,
}

/// Un enlace digital de la topología.
pub struct Dai<'a> {
    /// «SSP», «DMIC», «HDA», «ALH», «ACPSP»…
    pub tipo: String,
    pub indice: u32,
    pub widget: &'a Widget,
    pub enlace: Option<&'a Enlace>,
    pub captura: bool,
}

/// IPC 3: la configuración de un DAI, que arma la plataforma.
#[derive(Default)]
pub struct Dai3 {
    pub tipo: u32,
    pub indice: u32,
    pub formato: u16,
    pub parametros: Vec<u8>,
}

/// IPC 4: la pasarela de un copiador de DAI.
#[derive(Default)]
pub struct Pasarela {
    pub nodo: u32,
    /// El bloque de configuración, en múltiplos de 4 bytes.
    pub datos: Vec<u8>,
}

/// Lo que solo la plataforma sabe de sus enlaces y de su DMA.
pub trait Plataforma {
    fn dai3(&mut self, dai: &Dai<'_>, formato: &FormatoPcm) -> Result<Dai3, Fallo> {
        let _ = formato;
        Err(Fallo::no_soportado(&format!("el DAI {} en esta plataforma", dai.tipo)))
    }

    /// IPC 3: el anfitrión no tiene un DMA propio del que leer la posición y la
    /// toma del buzón, donde el DSP la va escribiendo.
    fn posicion_continua(&self) -> bool {
        false
    }

    fn dai4(&mut self, dai: &Dai<'_>, formato_enlace: &ipc4::Formato) -> Result<Pasarela, Fallo> {
        let _ = formato_enlace;
        Err(Fallo::no_soportado(&format!("el DAI {} en esta plataforma", dai.tipo)))
    }

    /// IPC 4: el índice de la pasarela del anfitrión para ese canal de DMA (el
    /// tipo de nodo lo dice la topología).
    fn anfitrion4(&mut self, captura: bool, etiqueta: u32) -> u32 {
        let _ = (captura, etiqueta);
        0xffff_ffff
    }
}

/// Un PCM de la topología que se puede abrir en un sentido.
pub struct Punto {
    pub pcm: usize,
    pub nombre: String,
    pub captura: bool,
    /// El tipo e índice del DAI al que llega.
    pub dai: String,
    pub dai_indice: u32,
    pub dai_nombre: String,
    pub canales_min: u32,
    pub canales_max: u32,
    pub formatos: u64,
    pub frecuencias: u32,
    /// El formato de muestra que la topología pone al DAI («s32le»).
    pub dai_formato: String,
    /// Cómo va el enlace, si la topología lo dice.
    pub dai_config: Option<ConfigHw>,
}

#[derive(Clone)]
struct Activo {
    camino: Vec<usize>,
    captura: bool,
    anfitrion: usize,
    formato: FormatoPcm,
    host: Anfitrion,
    corriendo: bool,
    /// IPC 3: dónde escribe el DSP la posición, dentro de la zona de flujos.
    posicion: u32,
}

/// El estado de un componente creado.
#[derive(Clone, Copy, Default)]
struct Hecho {
    usos: u32,
    instancia: u8,
    modulo: u16,
    /// IPC 4: el formato con que se creó, para los que vienen detrás.
    salida: ipc4::Formato,
}

/// Los modos que admite un PCM de la topología: 16 y 32 bits.
pub fn modos(p: &Punto) -> Vec<Modo> {
    const S16: u64 = 1 << 2;
    const S32: u64 = 1 << 10;
    let mut profundidades = 0;
    if p.formatos & S16 != 0 || p.formatos == 0 {
        profundidades |= 1 << 1;
    }
    if p.formatos & S32 != 0 {
        profundidades |= 1 << 4;
    }
    let desde = p.canales_min.clamp(1, 8);
    let hasta = p.canales_max.clamp(desde, 8);
    (desde..=hasta).map(|canales| Modo { canales, frecuencias: mascara_frecuencias(p.frecuencias), profundidades }).collect()
}

fn mascara_frecuencias(alsa: u32) -> u32 {
    // Los bits de ALSA, por frecuencia.
    const ALSA: [u32; 13] = [5512, 8000, 11025, 16000, 22050, 32000, 44100, 48000, 64000, 88200, 96000, 176400, 192000];
    let mut m = 0;
    for (i, f) in ALSA.iter().enumerate() {
        if alsa & (1 << i) != 0
            && let Some(j) = FRECUENCIAS.iter().position(|x| x == f)
        {
            m |= 1 << j;
        }
    }
    if m == 0 { 1 << 6 } else { m }
}

pub struct Motor {
    pub topologia: Topologia,
    /// La tabla de módulos del firmware: con ella se habla IPC 4.
    modulos: Option<Tabla4>,
    hechos: BTreeMap<usize, Hecho>,
    tuberias: BTreeMap<u32, u32>,
    uniones: BTreeMap<(usize, usize), (u32, u8)>,
    activos: Vec<Option<Activo>>,
    /// Volumen (0..=100) y silencio pedidos por componente.
    volumenes: BTreeMap<usize, (u32, bool)>,
}

fn texto_dai(w: &Widget) -> String {
    String::from(w.datos.texto(tk::DAI_TIPO).unwrap_or(""))
}

fn es_dai(w: &Widget) -> bool {
    w.clase == clase::DAI_ENTRADA || w.clase == clase::DAI_SALIDA
}

fn es_anfitrion(w: &Widget) -> bool {
    w.clase == clase::AIF_ENTRADA || w.clase == clase::AIF_SALIDA
}

/// Medio decibelio por cada punto de volumen por debajo de 100: la ganancia
/// lineal sobre `cero`.
pub fn ganancia(cero: u32, volumen: u32, silencio: bool) -> u32 {
    if silencio || volumen == 0 {
        return 0;
    }
    // 10^(-0,5/20) con 32 bits de fracción.
    const PASO: u64 = 4_054_710_587;
    let mut g = u64::from(cero);
    for _ in volumen.min(100)..100 {
        g = ((u128::from(g) * u128::from(PASO)) >> 32) as u64;
    }
    g as u32
}

/// Los formatos de un lado de un módulo IPC 4: `(formato, búfer)` por índice.
fn formatos4(w: &Widget, salida: bool) -> Vec<(ipc4::Formato, u32)> {
    let base = if salida { tk::FMT_SALIDA_FRECUENCIA } else { tk::FMT_ENTRADA_FRECUENCIA };
    // Frecuencia, bits, mapa, configuración, intercalado y banderas.
    let col = |d: u32| w.datos.numeros(base + d);
    let (frec, cont, mapa, conf, inter, fmt) = (col(0), col(1), col(4), col(5), col(6), col(7));
    let pines = col(9);
    let tamanos = w.datos.numeros(if salida { tk::FMT_OBS } else { tk::FMT_IBS });
    let en = |v: &[u32], i: usize| v.get(i).copied().unwrap_or(0);
    (0..frec.len())
        .filter(|&i| en(&pines, i) == 0)
        .map(|i| {
            let f = ipc4::Formato {
                frecuencia: en(&frec, i),
                contenedor: en(&cont, i),
                mapa: en(&mapa, i),
                configuracion: en(&conf, i),
                intercalado: en(&inter, i),
                fmt: en(&fmt, i),
            };
            (f, en(&tamanos, i))
        })
        .collect()
}

/// Elige el formato de entrada que casa con `quiere` (o el único que haya).
fn elegir(lista: &[(ipc4::Formato, u32)], frecuencia: u32, canales: u32, validos: u32) -> Option<usize> {
    if lista.len() == 1 {
        return Some(0);
    }
    lista
        .iter()
        .position(|(f, _)| f.frecuencia == frecuencia && f.canales() == canales && f.validos() == validos)
        .or_else(|| lista.iter().position(|(f, _)| f.frecuencia == frecuencia && f.canales() == canales))
}

impl Motor {
    /// `modulos` es `None` para IPC 3.
    pub fn nuevo(topologia: Topologia, modulos: Option<Tabla4>) -> Motor {
        Motor {
            topologia,
            modulos,
            hechos: BTreeMap::new(),
            tuberias: BTreeMap::new(),
            uniones: BTreeMap::new(),
            activos: Vec::new(),
            volumenes: BTreeMap::new(),
        }
    }

    /// El DSP se reinició: nada de lo creado existe. Los flujos abiertos se
    /// olvidan y los volúmenes pedidos se conservan.
    pub fn olvidar(&mut self) {
        self.hechos.clear();
        self.tuberias.clear();
        self.uniones.clear();
        self.activos.clear();
    }

    pub fn hay_flujos(&self) -> bool {
        self.activos.iter().any(Option::is_some)
    }

    /// Los PCM de la topología con camino hasta un enlace.
    pub fn puntos(&self) -> Vec<Punto> {
        let t = &self.topologia;
        let mut v = Vec::new();
        for (i, pcm) in t.pcms.iter().enumerate() {
            for captura in [false, true] {
                let caps = if captura { &pcm.captura } else { &pcm.reproduccion };
                let Some(caps) = caps else { continue };
                let Some(camino) = t.camino(pcm, captura) else { continue };
                let extremo = if captura { camino.first() } else { camino.last() };
                let Some(w) = extremo.and_then(|&x| t.widgets.get(x)) else { continue };
                v.push(Punto {
                    pcm: i,
                    nombre: pcm.nombre.clone(),
                    captura,
                    dai: texto_dai(w),
                    dai_indice: w.datos.numero_o(tk::DAI_INDICE, 0),
                    dai_nombre: w.flujo.clone(),
                    canales_min: caps.canales_min,
                    canales_max: caps.canales_max,
                    formatos: caps.formatos,
                    frecuencias: caps.frecuencias,
                    dai_formato: String::from(w.datos.texto(tk::COMP_FORMATO).unwrap_or("")),
                    dai_config: extremo.and_then(|&x| t.enlace_de(x)).and_then(|e| e.config()).copied(),
                });
            }
        }
        v
    }

    fn dai<'a>(&'a self, i: usize, captura: bool) -> Result<Dai<'a>, Fallo> {
        let w = self.widget(i)?;
        Ok(Dai {
            tipo: texto_dai(w),
            indice: w.datos.numero_o(tk::DAI_INDICE, 0),
            widget: w,
            enlace: self.topologia.enlace_de(i),
            captura,
        })
    }

    fn widget(&self, i: usize) -> Result<&Widget, Fallo> {
        self.topologia.widgets.get(i).ok_or_else(|| Fallo::protocolo("componente de topología que no existe"))
    }

    /// Las tuberías del camino, desde la del origen del audio.
    fn tuberias_de(&self, camino: &[usize]) -> Vec<u32> {
        let mut v: Vec<u32> = Vec::new();
        for &i in camino {
            if let Some(w) = self.topologia.widgets.get(i)
                && !v.contains(&w.tuberia)
            {
                v.push(w.tuberia);
            }
        }
        v
    }

    /// Crea en el DSP lo del camino de un PCM y le da sus parámetros. Devuelve
    /// el número del flujo.
    pub fn abrir(
        &mut self,
        b: &mut dyn Buzon,
        p: &mut dyn Plataforma,
        pcm: usize,
        captura: bool,
        formato: FormatoPcm,
        host: Anfitrion,
    ) -> Result<usize, Fallo> {
        let camino = self
            .topologia
            .pcms
            .get(pcm)
            .and_then(|x| self.topologia.camino(x, captura))
            .ok_or_else(|| Fallo::protocolo(format!("la topología no tiene camino para el PCM {}", pcm)))?;
        let anfitrion = camino
            .iter()
            .copied()
            .find(|&i| self.topologia.widgets.get(i).is_some_and(es_anfitrion))
            .ok_or_else(|| Fallo::protocolo("el camino no tiene extremo de anfitrión"))?;
        let mut activo = Activo { camino, captura, anfitrion, formato, host, corriendo: false, posicion: 0 };
        let id = match self.activos.iter().position(Option::is_none) {
            Some(i) => i,
            None => {
                self.activos.push(None);
                self.activos.len() - 1
            }
        };
        let r = if self.modulos.is_some() {
            self.montar4(b, p, &activo)
        } else {
            self.montar3(b, p, &activo).map(|posicion| activo.posicion = posicion)
        };
        match r {
            Ok(()) => {
                self.activos[id] = Some(activo);
                Ok(id)
            }
            Err(f) => {
                self.desmontar(b, &activo);
                Err(f)
            }
        }
    }

    // --- IPC 3 ------------------------------------------------------------------------------------

    fn crear3(&mut self, b: &mut dyn Buzon, a: &Activo, i: usize) -> Result<(), Fallo> {
        let w = self.widget(i)?;
        let d = &w.datos;
        let uuid = d.uuid(tk::COMP_UUID);
        let c = Comp { id: i as u32, tuberia: w.tuberia, nucleo: d.numero_o(tk::COMP_NUCLEO, 0), uuid: uuid.as_ref() };
        let formato = match d.texto(tk::COMP_FORMATO) {
            Some("s16le") => 0,
            Some("s24le") => 1,
            Some("float") => 3,
            _ => 2,
        };
        let config = Some(ConfigComp {
            periodos_destino: d.numero_o(tk::COMP_PERIODOS_DESTINO, 0),
            periodos_origen: d.numero_o(tk::COMP_PERIODOS_ORIGEN, 0),
            formato,
        });
        let msg = match w.clase {
            clase::BUFER => ipc3::bufer_nuevo(c, d.numero_o(tk::BUF_SIZE, 0), d.numero_o(tk::BUF_CAPS, 0)),
            clase::AIF_ENTRADA | clase::AIF_SALIDA => {
                let resto = Escritor::nuevo()
                    .u32(u32::from(a.captura))
                    .u32(0)
                    .u32(d.numero_o(tk::PCM_DMAC, 0))
                    .fin();
                ipc3::comp_nuevo(c, ipc3::comp::ANFITRION, config, &resto)
            }
            clase::DAI_ENTRADA | clase::DAI_SALIDA => {
                let dai = self.dai(i, a.captura)?;
                let tipo = tipo_dai(&dai.tipo)?;
                let resto = Escritor::nuevo()
                    .u32(d.numero_o(tk::DAI_SENTIDO, u32::from(a.captura)))
                    .u32(dai.indice)
                    .u32(tipo)
                    .u32(0)
                    .fin();
                ipc3::comp_nuevo(c, ipc3::comp::DAI, config, &resto)
            }
            clase::PGA => {
                let ctl = w.controles.first();
                let canales = ctl.map_or(a.formato.canales, |x| x.canales.max(1));
                // La curva: 0 lineal, 1 logarítmica, 2 y 3 con cruce por cero.
                let resto = Escritor::nuevo()
                    .u32(canales)
                    .u32(0)
                    .u32(ipc3::VOLUMEN_0DB)
                    .u32(d.numero_o(tk::RAMPA_TIPO, 0))
                    .u32(d.numero_o(tk::RAMPA_MS, 0))
                    .fin();
                ipc3::comp_nuevo(c, ipc3::comp::VOLUMEN, config, &resto)
            }
            clase::MEZCLADOR => ipc3::comp_nuevo(c, ipc3::comp::MEZCLADOR, config, &[]),
            clase::MUX => ipc3::comp_nuevo(c, ipc3::comp::MUX, config, &[]),
            clase::SRC => {
                let resto = Escritor::nuevo()
                    .u32(d.numero_o(tk::SRC_ENTRADA, 0))
                    .u32(d.numero_o(tk::SRC_SALIDA, 0))
                    .u32(0)
                    .fin();
                ipc3::comp_nuevo(c, ipc3::comp::SRC, config, &resto)
            }
            clase::ASRC => {
                let resto = Escritor::nuevo()
                    .u32(d.numero_o(tk::ASRC_ENTRADA, 0))
                    .u32(d.numero_o(tk::ASRC_SALIDA, 0))
                    .u32(d.numero_o(tk::ASRC_ASINCRONO, 0))
                    .u32(d.numero_o(tk::ASRC_OPERACION, 0))
                    .ceros(16)
                    .fin();
                ipc3::comp_nuevo(c, ipc3::comp::ASRC, config, &resto)
            }
            clase::EFECTO => {
                let tipo = d.texto(tk::PROCESO_TIPO).unwrap_or("");
                let (comp, proceso) = match tipo {
                    "EQFIR" => (ipc3::comp::EQ_FIR, 1),
                    "EQIIR" => (ipc3::comp::EQ_IIR, 2),
                    "DCBLOCK" => (ipc3::comp::DCBLOCK, 8),
                    "DEMUX" => (ipc3::comp::DEMUX, 7),
                    otro => return Err(Fallo::no_soportado(&format!("el proceso de topología «{}»", otro))),
                };
                // Sin datos de configuración: el componente usa los suyos.
                let resto = Escritor::nuevo().u32(0).u32(proceso).ceros(28).fin();
                ipc3::comp_nuevo(c, comp, config, &resto)
            }
            otra => return Err(Fallo::no_soportado(&format!("el componente «{}» de clase {}", w.nombre, otra))),
        };
        ipc3::pedir(b, &msg).con(&w.nombre)?;
        Ok(())
    }

    /// Devuelve dónde escribirá el DSP la posición.
    fn montar3(&mut self, b: &mut dyn Buzon, p: &mut dyn Plataforma, a: &Activo) -> Result<u32, Fallo> {
        let mut nuevos = Vec::new();
        for &i in &a.camino {
            if !self.hechos.contains_key(&i) {
                self.crear3(b, a, i)?;
                self.hechos.insert(i, Hecho::default());
                nuevos.push(i);
            }
            if let Some(h) = self.hechos.get_mut(&i) {
                h.usos += 1;
            }
        }
        let mut tuberias_nuevas = Vec::new();
        for t in self.tuberias_de(&a.camino) {
            if let Some(n) = self.tuberias.get_mut(&t) {
                *n += 1;
                continue;
            }
            let pl = self.topologia.planificador(t).ok_or_else(|| Fallo::protocolo(format!("la tubería {} no tiene planificador", t)))?;
            let w = self.widget(pl)?;
            let d = &w.datos;
            let planificado = self.topologia.widget(&w.flujo).ok_or_else(|| {
                Fallo::protocolo(format!("el planificador «{}» apunta a «{}», que no existe", w.nombre, w.flujo))
            })?;
            let msg = ipc3::tuberia_nueva(&ipc3::Tuberia {
                comp_id: pl as u32,
                tuberia: t,
                planificado: planificado as u32,
                nucleo: d.numero_o(tk::SCHED_NUCLEO, 0),
                periodo_us: d.numero_o(tk::SCHED_PERIODO, 1000),
                prioridad: d.numero_o(tk::SCHED_PRIORIDAD, 0),
                mips: d.numero_o(tk::SCHED_MIPS, 0),
                cuadros: d.numero_o(tk::SCHED_CUADROS, 48),
                dominio: d.numero_o(tk::SCHED_DOMINIO, 0),
            });
            ipc3::pedir(b, &msg).con("crear la tubería")?;
            self.tuberias.insert(t, 1);
            tuberias_nuevas.push(pl);
        }
        for par in a.camino.windows(2) {
            let (x, y) = (par[0], par[1]);
            if let Some(n) = self.uniones.get_mut(&(x, y)) {
                n.0 += 1;
                continue;
            }
            ipc3::pedir(b, &ipc3::conectar(x as u32, y as u32)).con("unir componentes")?;
            self.uniones.insert((x, y), (1, 0));
        }
        for pl in tuberias_nuevas {
            ipc3::pedir(b, &ipc3::tuberia_completa(pl as u32)).con("completar la tubería")?;
        }
        for &i in &nuevos {
            if self.topologia.widgets.get(i).is_some_and(es_dai) {
                let dai = self.dai(i, a.captura)?;
                let c = p.dai3(&dai, &a.formato)?;
                ipc3::pedir(b, &ipc3::dai_config(c.tipo, c.indice, c.formato, 1, &c.parametros))
                    .con(&format!("configurar el DAI {}{}", dai.tipo, dai.indice))?;
            }
        }
        let f = a.formato;
        let posicion = ipc3::Parametros {
            comp_id: a.anfitrion as u32,
            tabla: a.host.tabla,
            paginas: a.host.paginas,
            bytes: a.host.bytes,
            captura: a.captura,
            formato: match (f.contenedor, f.validos) {
                (16, _) => 0,
                (_, 24) => 1,
                _ => 2,
            },
            frecuencia: f.frecuencia,
            etiqueta: a.host.etiqueta as u16,
            canales: f.canales as u16,
            bytes_validos: f.validos.div_ceil(8) as u16,
            bytes_muestra: (f.contenedor / 8) as u16,
            bytes_periodo: a.host.bytes_periodo,
            // Con DMA propio del anfitrión, la posición se lee de él.
            sin_posicion: !p.posicion_continua(),
            posicion_continua: p.posicion_continua(),
        };
        ipc3::pcm_parametros(b, &posicion)
    }

    /// IPC 3: dónde escribe el DSP la posición de ese flujo, desde el principio
    /// de la zona de flujos.
    pub fn posicion_buzon(&self, id: usize) -> Option<u32> {
        self.activo(id).ok().map(|a| a.posicion)
    }

    // --- IPC 4 ------------------------------------------------------------------------------------

    /// El primer número de instancia libre de un módulo.
    fn instancia_libre(&self, modulo: u16) -> Result<u8, Fallo> {
        (0..=u8::MAX)
            .find(|n| !self.hechos.values().any(|h| h.modulo == modulo && h.instancia == *n))
            .ok_or_else(|| Fallo::nuevo(Causa::Lleno, "no quedan instancias del módulo"))
    }

    /// Crea la instancia de un módulo que recibe audio con el formato `entra`.
    /// Devuelve con qué formato lo entrega.
    fn crear4(&mut self, b: &mut dyn Buzon, p: &mut dyn Plataforma, a: &Activo, i: usize, entra: ipc4::Formato) -> Result<Hecho, Fallo> {
        let w = self.widget(i)?;
        let d = &w.datos;
        let uuid = d.uuid(tk::COMP_UUID).ok_or_else(|| Fallo::protocolo(format!("«{}» no dice su módulo (UUID)", w.nombre)))?;
        let tabla = self.modulos.as_ref().ok_or_else(|| Fallo::protocolo("sin tabla de módulos"))?;
        let m = *tabla.modulo(&uuid).ok_or_else(|| Fallo::no_soportado(&format!("el módulo de «{}», que este firmware no trae", w.nombre)))?;
        let entradas = formatos4(w, false);
        let salidas = formatos4(w, true);
        let k = elegir(&entradas, entra.frecuencia, entra.canales(), entra.validos()).ok_or_else(|| {
            Fallo::no_soportado(&format!(
                "en «{}»: {} Hz, {} canales, {} bits",
                w.nombre,
                entra.frecuencia,
                entra.canales(),
                entra.validos()
            ))
        })?;
        let (ent, ibs) = entradas[k];
        // La salida: la del mismo índice; en los que convierten, la única que haya.
        let (sal, obs) = salidas
            .get(k)
            .or_else(|| salidas.first())
            .copied()
            .unwrap_or((ent, ibs));
        let paginas = d.numero_o(tk::COMP_PAGINAS, 0);
        let mut cpc = d.numero_o(tk::COMP_CPC, 0);
        if cpc == 0 {
            cpc = tabla.cpc(&m, ibs, obs);
        }
        let mut e = ent.escribir(Escritor::nuevo().u32(cpc).u32(ibs).u32(obs).u32(paginas));
        match w.clase {
            clase::AIF_ENTRADA | clase::AIF_SALIDA | clase::DAI_ENTRADA | clase::DAI_SALIDA => {
                let tipo_nodo = d.numero_o(tk::COPIADOR_NODO_TIPO, 0);
                let (nodo, datos, bufer) = if es_anfitrion(w) {
                    let nodo = p.anfitrion4(a.captura, a.host.etiqueta) | (tipo_nodo << 8);
                    let ms = d.numero_o(tk::COPIADOR_BUFER_HONDO_MS, if a.captura { 1 } else { 4 });
                    let lado = if a.captura { obs } else { ibs };
                    // Atributos de la pasarela, a cero.
                    (nodo, vec![0u8; 4], lado.saturating_mul(ms.max(1)).saturating_mul(2))
                } else {
                    let dai = self.dai(i, a.captura)?;
                    let enlace = if a.captura { ent } else { sal };
                    let g = p.dai4(&dai, &enlace)?;
                    let lado = if a.captura { ibs } else { obs };
                    (g.nodo | (tipo_nodo << 8), g.datos, lado.saturating_mul(2))
                };
                let e2 = sal.escribir(e).u32(0).u32(nodo).u32(bufer).u32(datos.len() as u32 / 4).bytes(&datos);
                e = e2;
            }
            clase::PGA => {
                let init = d.numero_o(tk::GANANCIA_VALOR, 0x7fff_ffff);
                e = e
                    .u32(0xffff_ffff)
                    .u32(init)
                    .u32(d.numero_o(tk::GANANCIA_RAMPA_TIPO, 0))
                    .u32(0)
                    .u32(d.numero_o(tk::GANANCIA_RAMPA_DURACION, 0))
                    .u32(0);
            }
            clase::SRC => e = e.u32(sal.frecuencia),
            clase::ASRC => e = e.u32(sal.frecuencia).u32(d.numero_o(tk::ASRC_OPERACION, 0)),
            _ => {
                // Los módulos con configuración ampliada declaran sus pines.
                if (m.tipo >> 8) & 0xf == 1 {
                    e = e.u16(1).u16(1).ceros(12);
                    e = ent.escribir(e.u32(0).u32(ibs));
                    e = sal.escribir(e.u32(0).u32(obs));
                }
            }
        }
        let instancia = self.instancia_libre(m.id)?;
        ipc4::iniciar_instancia(b, m.id, instancia, w.tuberia, d.numero_o(tk::COMP_NUCLEO, 0), &e.fin()).con(&w.nombre)?;
        Ok(Hecho { usos: 0, instancia, modulo: m.id, salida: sal })
    }

    fn montar4(&mut self, b: &mut dyn Buzon, p: &mut dyn Plataforma, a: &Activo) -> Result<(), Fallo> {
        for t in self.tuberias_de(&a.camino) {
            if let Some(n) = self.tuberias.get_mut(&t) {
                *n += 1;
                continue;
            }
            let d = self.topologia.planificador(t).and_then(|i| self.topologia.widgets.get(i)).map(|w| &w.datos);
            let n = |tok: u32, si_no: u32| d.map_or(si_no, |d| d.numero_o(tok, si_no));
            // Sin dato en la topología, dos páginas por componente del camino.
            let propios = a.camino.iter().filter(|&&i| self.topologia.widgets.get(i).is_some_and(|w| w.tuberia == t)).count();
            let paginas = n(tk::SCHED_PAGINAS, (propios as u32).saturating_mul(2).saturating_add(2));
            ipc4::crear_tuberia(b, t, n(tk::SCHED_PRIORIDAD, 0), paginas, n(tk::SCHED_BAJO_CONSUMO, 0) != 0, n(tk::SCHED_NUCLEO, 0))?;
            self.tuberias.insert(t, 1);
        }
        // El formato con que empieza el audio: el del anfitrión al reproducir, el
        // del enlace (primera entrada del DAI) al capturar.
        let f = a.formato;
        let mut formato = ipc4::Formato {
            frecuencia: f.frecuencia,
            contenedor: f.contenedor,
            fmt: f.canales | (f.validos << 8),
            ..ipc4::Formato::default()
        };
        if a.captura {
            let w = self.widget(*a.camino.first().ok_or_else(|| Fallo::protocolo("camino vacío"))?)?;
            let entradas = formatos4(w, false);
            let k = elegir(&entradas, f.frecuencia, f.canales, 32)
                .or_else(|| entradas.iter().position(|(x, _)| x.frecuencia == f.frecuencia))
                .ok_or_else(|| Fallo::no_soportado(&format!("capturar a {} Hz por «{}»", f.frecuencia, w.nombre)))?;
            formato = entradas[k].0;
        }
        for &i in &a.camino {
            if self.topologia.widgets.get(i).is_some_and(|w| w.clase == clase::BUFER || w.clase == clase::PLANIFICADOR) {
                continue;
            }
            if !self.hechos.contains_key(&i) {
                let h = self.crear4(b, p, a, i, formato)?;
                self.hechos.insert(i, h);
            }
            if let Some(h) = self.hechos.get_mut(&i) {
                h.usos += 1;
                formato = h.salida;
            }
        }
        // Uniones entre módulos seguidos, saltando los búferes de la topología.
        let modulos: Vec<usize> = a.camino.iter().copied().filter(|i| self.hechos.contains_key(i)).collect();
        for par in modulos.windows(2) {
            let (x, y) = (par[0], par[1]);
            if let Some(n) = self.uniones.get_mut(&(x, y)) {
                n.0 += 1;
                continue;
            }
            // La primera cola de entrada del destino que no tenga otra unión.
            let cola = (0..8u8)
                .find(|c| !self.uniones.iter().any(|(&(_, d), v)| d == y && v.1 == *c))
                .ok_or_else(|| Fallo::nuevo(Causa::Lleno, "no quedan colas de entrada en el mezclador"))?;
            ipc4::unir(b, self.extremo(x, 0)?, self.extremo(y, cola)?).con("unir módulos")?;
            self.uniones.insert((x, y), (1, cola));
        }
        Ok(())
    }

    fn extremo(&self, i: usize, cola: u8) -> Result<Extremo, Fallo> {
        let h = self.hechos.get(&i).ok_or_else(|| Fallo::protocolo("módulo sin crear"))?;
        Ok(Extremo { id: h.modulo, instancia: h.instancia, cola })
    }

    // --- Arrancar, parar y deshacer -------------------------------------------------------------

    fn activo(&self, id: usize) -> Result<&Activo, Fallo> {
        self.activos.get(id).and_then(Option::as_ref).ok_or_else(|| Fallo::protocolo("flujo del DSP que no existe"))
    }

    pub fn iniciar(&mut self, b: &mut dyn Buzon, id: usize) -> Result<(), Fallo> {
        let a = self.activo(id)?.clone();
        if a.corriendo {
            return Ok(());
        }
        // Los volúmenes antes de que suene.
        for &i in &a.camino {
            if let Some(&(v, s)) = self.volumenes.get(&i) {
                self.aplicar_volumen(b, i, v, s)?;
            }
        }
        if self.modulos.is_none() {
            ipc3::pedir(b, &ipc3::disparar(a.anfitrion as u32, Disparo::Arrancar)).con("arrancar el PCM")?;
        } else {
            // Primero los que consumen: del final del camino hacia el principio.
            let tuberias = self.tuberias_de(&a.camino);
            for &t in tuberias.iter().rev() {
                ipc4::estado_tuberia(b, t, Estado::Pausada).con("pausar la tubería")?;
            }
            for &t in tuberias.iter().rev() {
                ipc4::estado_tuberia(b, t, Estado::Corriendo).con("arrancar la tubería")?;
            }
        }
        if let Some(Some(x)) = self.activos.get_mut(id) {
            x.corriendo = true;
        }
        Ok(())
    }

    /// Las tuberías que ningún otro flujo en marcha usa.
    fn tuberias_propias(&self, id: usize, camino: &[usize]) -> Vec<u32> {
        let otras: Vec<u32> = self
            .activos
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != id)
            .filter_map(|(_, a)| a.as_ref().filter(|a| a.corriendo))
            .flat_map(|a| self.tuberias_de(&a.camino))
            .collect();
        self.tuberias_de(camino).into_iter().filter(|t| !otras.contains(t)).collect()
    }

    pub fn parar(&mut self, b: &mut dyn Buzon, id: usize) -> Result<(), Fallo> {
        let a = self.activo(id)?.clone();
        if !a.corriendo {
            return Ok(());
        }
        if let Some(Some(x)) = self.activos.get_mut(id) {
            x.corriendo = false;
        }
        if self.modulos.is_none() {
            return ipc3::pedir(b, &ipc3::disparar(a.anfitrion as u32, Disparo::Parar)).map(|_| ()).con("parar el PCM");
        }
        let tuberias = self.tuberias_propias(id, &a.camino);
        for &t in &tuberias {
            ipc4::estado_tuberia(b, t, Estado::Pausada).con("pausar la tubería")?;
        }
        for &t in &tuberias {
            ipc4::estado_tuberia(b, t, Estado::Reiniciada).con("reiniciar la tubería")?;
        }
        Ok(())
    }

    /// Libera lo del camino que no use nadie más. Devuelve lo que falló.
    fn desmontar(&mut self, b: &mut dyn Buzon, a: &Activo) -> Vec<Fallo> {
        let mut fallos = Vec::new();
        let mut anotar = |r: Result<(), Fallo>| {
            if let Err(f) = r {
                fallos.push(f);
            }
        };
        let ipc4_ = self.modulos.is_some();
        if !ipc4_ && self.hechos.contains_key(&a.anfitrion) {
            anotar(ipc3::pedir(b, &ipc3::disparar(a.anfitrion as u32, Disparo::Liberar)).map(|_| ()));
        }
        for par in a.camino.iter().copied().filter(|i| self.hechos.contains_key(i)).collect::<Vec<_>>().windows(2) {
            let (x, y) = (par[0], par[1]);
            let Some(u) = self.uniones.get_mut(&(x, y)) else { continue };
            u.0 = u.0.saturating_sub(1);
            if u.0 == 0 {
                let cola = u.1;
                if ipc4_ && let (Ok(o), Ok(d)) = (self.extremo(x, 0), self.extremo(y, cola)) {
                    anotar(ipc4::separar(b, o, d));
                }
                // En IPC 3 la unión se va con sus componentes.
                self.uniones.remove(&(x, y));
            }
        }
        for &i in &a.camino {
            let Some(h) = self.hechos.get_mut(&i) else { continue };
            h.usos = h.usos.saturating_sub(1);
            if h.usos > 0 {
                continue;
            }
            let h = *h;
            self.hechos.remove(&i);
            if ipc4_ {
                anotar(ipc4::borrar_instancia(b, h.modulo, h.instancia));
            } else {
                let bufer = self.topologia.widgets.get(i).is_some_and(|w| w.clase == clase::BUFER);
                let msg = if bufer { ipc3::bufer_libre(i as u32) } else { ipc3::comp_libre(i as u32) };
                anotar(ipc3::pedir(b, &msg).map(|_| ()));
            }
        }
        for t in self.tuberias_de(&a.camino) {
            let Some(n) = self.tuberias.get_mut(&t) else { continue };
            *n = n.saturating_sub(1);
            if *n > 0 {
                continue;
            }
            self.tuberias.remove(&t);
            if ipc4_ {
                anotar(ipc4::borrar_tuberia(b, t));
            } else if let Some(pl) = self.topologia.planificador(t) {
                anotar(ipc3::pedir(b, &ipc3::tuberia_libre(pl as u32)).map(|_| ()));
            }
        }
        fallos
    }

    pub fn cerrar(&mut self, b: &mut dyn Buzon, id: usize) -> Vec<Fallo> {
        let mut fallos = Vec::new();
        if let Err(f) = self.parar(b, id) {
            fallos.push(f);
        }
        if let Some(a) = self.activos.get_mut(id).and_then(Option::take) {
            fallos.extend(self.desmontar(b, &a));
        }
        fallos
    }

    // --- Volumen ----------------------------------------------------------------------------------

    fn aplicar_volumen(&mut self, b: &mut dyn Buzon, i: usize, volumen: u32, silencio: bool) -> Result<(), Fallo> {
        let Some(h) = self.hechos.get(&i).copied() else { return Ok(()) };
        if self.modulos.is_some() {
            let w = self.widget(i)?;
            let d = Escritor::nuevo()
                .u32(0xffff_ffff)
                .u32(ganancia(0x7fff_ffff, volumen, silencio))
                .u32(w.datos.numero_o(tk::GANANCIA_RAMPA_TIPO, 0))
                .u32(0)
                .u32(w.datos.numero_o(tk::GANANCIA_RAMPA_DURACION, 0))
                .u32(0)
                .fin();
            ipc4::config_grande(b, h.modulo, h.instancia, 0, &d).con("volumen")
        } else {
            let canales = self.widget(i)?.controles.first().map_or(2, |c| c.canales.clamp(1, 8));
            let valores = vec![ganancia(ipc3::VOLUMEN_0DB, volumen, silencio); canales as usize];
            ipc3::pedir(b, &ipc3::fijar_volumen(i as u32, &valores)).map(|_| ()).con("volumen")
        }
    }

    /// El primer componente de ganancia del camino de un PCM.
    fn ganancia_de(&self, pcm: usize, captura: bool) -> Option<usize> {
        let camino = self.topologia.camino(self.topologia.pcms.get(pcm)?, captura)?;
        camino.into_iter().find(|&i| self.topologia.widgets.get(i).is_some_and(|w| w.clase == clase::PGA))
    }

    /// `true` si el PCM tiene un componente de volumen.
    pub fn tiene_volumen(&self, pcm: usize, captura: bool) -> bool {
        self.ganancia_de(pcm, captura).is_some()
    }

    /// Guarda el volumen del PCM y, si está en marcha, lo manda. Devuelve las
    /// décimas de dB, o `None` si el camino no tiene volumen.
    pub fn volumen(&mut self, b: &mut dyn Buzon, pcm: usize, captura: bool, volumen: u32, silencio: bool) -> Result<Option<i32>, Fallo> {
        let Some(i) = self.ganancia_de(pcm, captura) else { return Ok(None) };
        self.volumenes.insert(i, (volumen, silencio));
        self.aplicar_volumen(b, i, volumen, silencio)?;
        Ok(Some(-((100 - volumen.min(100) as i32) * 5)))
    }
}

/// El número de tipo de DAI del IPC 3.
pub fn tipo_dai(nombre: &str) -> Result<u32, Fallo> {
    Ok(match nombre {
        "SSP" => 1,
        "DMIC" => 2,
        "HDA" => 3,
        "ALH" => 4,
        "ACPBT" => 7,
        "ACPSP" => 8,
        "ACPDMIC" => 9,
        "ACPHS" => 11,
        "ACPSP_VIRTUAL" => 12,
        "ACPHS_VIRTUAL" => 13,
        "ACP_SDW" => 15,
        "ACPTDM" => 17,
        otro => return Err(Fallo::no_soportado(&format!("el tipo de DAI «{}»", otro))),
    })
}

/// La tabla de páginas comprimida que pide el IPC 3: 20 bits por página física.
pub fn tabla_de_paginas(paginas: &[u64]) -> Vec<u8> {
    let mut t = vec![0u8; (paginas.len() * 5).div_ceil(2) + 2];
    for (i, &d) in paginas.iter().enumerate() {
        let pfn = (d >> 12) as u32 & 0x000f_ffff;
        let en = (i * 5) / 2;
        let v = if i & 1 == 0 { pfn } else { pfn << 4 };
        for (k, b) in v.to_le_bytes().iter().take(3).enumerate() {
            if let Some(x) = t.get_mut(en + k) {
                *x |= b;
            }
        }
    }
    t.truncate((paginas.len() * 5).div_ceil(2));
    t
}
