//! La pantalla: quién está enchufado, qué se ve en cada una y cómo se cambia.
//! Las señales las enciende el RM; las imágenes, las curvas y el puntero van
//! por los canales de la pantalla.
//!
//! Hasta el primer cambio no se toca nada: se ve lo que dejó el firmware. Ese
//! primer cambio toma la pantalla entera.
//!
//! | Archivo | Qué es |
//! |---|---|
//! | `instancia`, `canal` | la memoria y las colas de los canales |
//! | `nucleo`, `ventana`, `curva` | los métodos de cabezas y ventanas |
//! | `salida`, `paquetes` | monitores, enlaces y lo que va en el blanqueo |
//! | `firmware` | la imagen que había al llegar |
//! | `pedido` | lo que se quiere ver, revisado |
//! | `compresion`, `frl` | lo que no cabe entero: DSC y HDMI 2.1 |

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::tiempo::Instante;
use controlador::familias::video::{
    AudioMonitor, EnPantalla, Encendida, EstadoConector, FormatoPixel, Gama, MezclaPlano, Modo, Suceso, Superficie, TipoConector, TipoSenal,
    Zona2d,
};
use controlador::{Causa, Fallo, espera};
use pantalla::edid::{self, Edid};
use pantalla::enlace::Capacidades;
use pantalla::{infoframe, mst, panel};

pub mod canal;
pub mod compresion;
pub mod curva;
pub mod firmware;
pub mod frl;
pub mod instancia;
pub mod nucleo;
pub mod paquetes;
pub mod pedido;
pub mod salida;
pub mod ventana;

use canal::Cursor;
use curva::Curva;
use instancia::Instancia;
use nucleo::{Nucleo, Senal, bits, ventanas_de};
use pedido::{Cable, Deseo, Eleccion, Fuente, Plano};
use salida::{COMUN, Carga, Ordenes, Toma};
use ventana::{Entrada, Escala, Imagen, Puesta, Ventana};

use crate::chip::{ClasesPantalla, Generacion};
use crate::datos::Datos;
use crate::memoria::{BuferVideo, Video};
use crate::rm::{Cliente, Rm};

/// Lado de la imagen propia del puntero.
pub const LADO_CURSOR: u32 = 256;
/// Los números de las ramas MST empiezan aquí.
const PRIMERA_RAMA: u32 = 0x100;
/// Dos cuadros de la pantalla más lenta.
const DOS_CUADROS_US: u64 = 100_000;

const AVISO_ENCHUFE: u32 = 0x007e_0000;
const AVISO_DP: u32 = 0x007e_0001;

/// Un monitor detrás de un concentrador.
struct Rama {
    id: u32,
    toma: u32,
    camino: Vec<u8>,
}

/// Lo repartido a un monitor detrás de un concentrador.
#[derive(Clone, Copy)]
struct Reparto {
    canal: u8,
    desde: u8,
    cuantas: u8,
    pbn: u16,
}

/// Una pantalla encendida por este módulo.
struct Encendido {
    deseo: Deseo,
    cabeza: u32,
    toma: usize,
    via: usize,
    codificador: u32,
    /// Con qué bit la nombra el RM: el de la salida, o el de la rama.
    id: u32,
    reparto: Option<Reparto>,
    curva: Rc<Curva>,
    /// Lo que se veía antes en cada ventana, hasta que entre lo nuevo.
    detras: [Option<Fuente>; 2],
    ycc: [bool; 2],
    /// Lo que se le dejó escalar a cada ventana.
    escalas: [Escala; 2],
    sonido: bool,
    /// Dónde está la punta del puntero.
    punta: (i32, i32),
}

/// Lo que mostraba el firmware.
struct DelFirmware {
    toma: usize,
    via: usize,
    cabeza: u32,
    puesta: firmware::Puesta,
}

/// Lo que pasa a la pantalla que se arma después de reiniciar la gráfica.
#[derive(Default)]
pub struct Herencia {
    siguiente_rama: u32,
    firmware: Option<Vec<DelFirmware>>,
}

/// Los canales, desde el primer cambio.
struct Motor {
    nucleo: Nucleo,
    ventanas: BTreeMap<u32, Ventana>,
    cursores: BTreeMap<u32, Cursor>,
    /// Dos imágenes de puntero por cabeza, y cuál se usa.
    punteros: BTreeMap<u32, ([Rc<BuferVideo>; 2], usize)>,
}

pub struct Pantalla {
    o: Ordenes,
    c: Rc<Cliente>,
    clases: ClasesPantalla,
    video: Rc<Video>,
    instancia: Instancia,
    avisos: Rc<BuferVideo>,
    identidad: Rc<Curva>,
    cabezas: u32,
    tomas: Vec<Toma>,
    conectadas: u32,
    redes: BTreeMap<u32, mst::Red>,
    /// Tomas ya miradas desde que se enchufaron, y que no son concentradores.
    sencillas: Vec<u32>,
    ramas: Vec<Rama>,
    siguiente_rama: u32,
    /// Los canales ya tienen los nombres con que llaman a la memoria.
    nombrados: bool,
    motor: Option<Motor>,
    /// Ya no se ve lo que dejó el firmware.
    cambiada: bool,
    encendidos: Vec<Encendido>,
    firmware: Vec<DelFirmware>,
    /// Paneles con brillo por AUX.
    brillos: BTreeMap<u32, Option<panel::Brillo>>,
    /// Cabezas cuyo blanqueo se avisa por pedido.
    avisar: u32,
    /// Cambios que todavía no se ven: conector y marca.
    pendientes: Vec<(u32, u64)>,
    notas: Vec<String>,
}

fn argumento(texto: String) -> Fallo {
    Fallo::nuevo(Causa::Argumento, texto)
}

impl Pantalla {
    /// `antes` viene de la pantalla anterior si la gráfica se reinició.
    pub fn nueva(rm: &Rc<Rm>, video: &Rc<Video>, clases: ClasesPantalla, memoria: u64, antes: &mut Herencia) -> Result<Pantalla, Fallo> {
        let instancia = Instancia::nueva(rm, video)?;
        let c = Rc::new(rm.cliente()?);
        c.crear(Cliente::APARATO, COMUN, 0x73, &Datos::nuevos(0)).map_err(|f| f.en("las órdenes de pantalla"))?;
        rm.interno(0x2080_0a01, &Datos::nuevos(0x34)).map_err(|f| f.en("los datos fijos de la pantalla"))?;
        let mut notas = Vec::new();
        // No hay quien conteste por la tabla de brillo del ACPI: se dice así.
        if let Err(f) = rm.interno(0x2080_0ac6, &Datos::nuevos(0x1008).con(&[(0, 0x56)])) {
            notas.push(format!("el brillo del panel: {}", f));
        }
        let o = Ordenes(c.clone());
        // El entrenamiento se pide desde aquí.
        o.dar(0x73_1365, &Datos::nuevos(4)).map_err(|f| f.en("tomar los DisplayPort"))?;
        let cabezas = o.dar(0x73_0287, &Datos::nuevos(8))?.n32(4) & firmware::cabezas(&rm.b.r);
        let (tomas, fuera) = salida::tomas(&o)?;
        notas.extend(fuera);
        c.avisar(AVISO_ENCHUFE, 1)?;
        c.avisar(AVISO_DP, 7)?;
        c.crear(Cliente::APARATO, clases.raiz << 16, clases.raiz, &Datos::nuevos(0)).map_err(|f| f.en("la pantalla"))?;
        salida::preparar_calculo(&c)?;
        let mut p = Pantalla {
            o,
            c,
            clases,
            video: video.clone(),
            instancia,
            avisos: Rc::new(video.reservar(0x1000, 0x1000)?),
            identidad: Rc::new(Curva::identidad_entrada(video)?),
            cabezas,
            tomas,
            conectadas: 0,
            redes: BTreeMap::new(),
            sencillas: Vec::new(),
            ramas: Vec::new(),
            siguiente_rama: antes.siguiente_rama.max(PRIMERA_RAMA),
            nombrados: false,
            motor: None,
            cambiada: antes.firmware.is_some(),
            encendidos: Vec::new(),
            firmware: Vec::new(),
            brillos: BTreeMap::new(),
            avisar: 0,
            pendientes: Vec::new(),
            notas,
        };
        match antes.firmware.take() {
            // El reinicio apagó todo: lo que había se sabe por la anterior.
            Some(f) => p.firmware = f,
            None => p.leer_firmware(memoria),
        }
        Ok(p)
    }

    pub fn heredar(mut self) -> Herencia {
        Herencia { siguiente_rama: self.siguiente_rama, firmware: Some(core::mem::take(&mut self.firmware)) }
    }

    pub fn cabezas(&self) -> u32 {
        self.cabezas.count_ones()
    }

    fn generacion(&self) -> Generacion {
        self.c.rm.b.chip.generacion
    }

    /// Qué dejó encendido el firmware. Lo que no se entiende queda en las notas.
    fn leer_firmware(&mut self, memoria: u64) {
        for h in bits(self.cabezas) {
            let id = match self.o.activa(h) {
                Ok(0) => continue,
                Ok(id) => id,
                Err(f) => {
                    self.notas.push(format!("qué muestra la cabeza {}: {}", h, f));
                    continue;
                }
            };
            let donde = self.tomas.iter().enumerate().find_map(|(t, x)| x.vias.iter().position(|v| v.id & id != 0).map(|v| (t, v)));
            let puesta = firmware::leer(&self.c.rm.b.r, self.generacion(), h, memoria);
            match (donde, puesta) {
                (Some((toma, via)), Some(puesta)) => {
                    if puesta.imagen.is_none() {
                        self.notas.push(format!("la cabeza {} muestra una imagen que no se sabe describir", h));
                    }
                    self.firmware.push(DelFirmware { toma, via, cabeza: h, puesta });
                }
                _ => self.notas.push(format!("la cabeza {} muestra la salida {:#x} con un modo que no se entiende", h, id)),
            }
        }
    }

    /// Las imágenes que dejó el firmware, para no reservar encima.
    pub fn imagenes_firmware(&self) -> Vec<Imagen> {
        self.firmware.iter().filter_map(|f| f.puesta.imagen).collect()
    }

    // --- Monitores ------------------------------------------------------------------------

    /// La toma y, si es una rama, el camino por los concentradores.
    fn lugar(&self, conector: u32) -> Result<(usize, Option<Vec<u8>>), Fallo> {
        let toma = |n: u32| self.tomas.iter().position(|t| t.numero == n);
        if let Some(t) = toma(conector) {
            return Ok((t, None));
        }
        let r = self.ramas.iter().find(|r| r.id == conector);
        r.and_then(|r| toma(r.toma).map(|t| (t, Some(r.camino.clone()))))
            .ok_or_else(|| argumento(format!("no existe el conector {}", conector)))
    }

    /// Por dónde sale una toma: por lo que está enchufado o, sin nada, la primera.
    fn via(&self, toma: usize) -> usize {
        self.tomas[toma].vias.iter().position(|v| v.id & self.conectadas != 0).unwrap_or(0)
    }

    /// La toma muestra algo con una señal sola: no se le cambia el modo de enlace.
    fn en_uso_sencillo(&self, toma: usize) -> bool {
        if !self.cambiada {
            return self.firmware.iter().any(|f| f.toma == toma);
        }
        self.encendidos.iter().any(|e| e.toma == toma && e.reparto.is_none())
    }

    /// Abre o atiende el concentrador de una toma. Lo que falla deja la toma
    /// como si fuera de un monitor solo.
    fn mirar_red(&mut self, toma: usize) {
        let numero = self.tomas[toma].numero;
        let via = self.via(toma);
        let v = &self.tomas[toma].vias[via];
        if v.id & self.conectadas == 0 {
            self.redes.remove(&numero);
            self.sencillas.retain(|n| *n != numero);
            self.brillos.remove(&numero);
            return;
        }
        let mut aux = v.aux(&self.o);
        if let Some(red) = self.redes.get_mut(&numero) {
            if let Err(f) = red.atender(&mut aux) {
                self.notas.push(format!("el concentrador del conector {}: {}", numero, f));
            }
            return;
        }
        if !v.admite_mst || self.sencillas.contains(&numero) || self.en_uso_sencillo(toma) {
            return;
        }
        let red = Capacidades::leer(&mut aux, false).and_then(|c| if c.mst { mst::Red::abrir(&mut aux).map(Some) } else { Ok(None) });
        match red {
            Ok(Some(r)) => {
                self.redes.insert(numero, r);
            }
            Ok(None) => self.sencillas.push(numero),
            Err(f) => {
                self.notas.push(format!("el concentrador del conector {}: {}", numero, f));
                self.sencillas.push(numero);
            }
        }
    }

    pub fn conectores(&mut self) -> Result<Vec<EstadoConector>, Fallo> {
        let todas = self.tomas.iter().flat_map(|t| &t.vias).fold(0, |m, v| m | v.id);
        self.conectadas = self.o.conectadas(todas)?;
        for t in 0..self.tomas.len() {
            if self.tomas[t].vias.iter().any(|v| v.admite_mst) {
                self.mirar_red(t);
            }
        }
        let mut lista = Vec::new();
        for t in &self.tomas {
            let red = self.redes.get(&t.numero);
            lista.push(EstadoConector {
                id: t.numero,
                tipo: t.tipo,
                conectado: red.is_none() && t.vias.iter().any(|v| v.id & self.conectadas != 0),
                rama: None,
                brillo: t.tipo.interno(),
            });
            let caminos: Vec<Vec<u8>> = red.map(|r| r.monitores().map(|p| p.camino.clone()).collect()).unwrap_or_default();
            // Una rama encendida que se desenchufó sigue hasta que se apague.
            self.ramas.retain(|r| r.toma != t.numero || caminos.contains(&r.camino) || self.encendidos.iter().any(|e| e.deseo.conector == r.id));
            for camino in &caminos {
                if !self.ramas.iter().any(|r| r.toma == t.numero && r.camino == *camino) {
                    self.ramas.push(Rama { id: self.siguiente_rama, toma: t.numero, camino: camino.clone() });
                    self.siguiente_rama += 1;
                }
            }
            for r in self.ramas.iter().filter(|r| r.toma == t.numero) {
                lista.push(EstadoConector {
                    id: r.id,
                    tipo: TipoConector::DisplayPort,
                    conectado: caminos.contains(&r.camino),
                    rama: Some((t.numero, r.camino.clone())),
                    brillo: false,
                });
            }
        }
        Ok(lista)
    }

    pub fn edid(&mut self, conector: u32) -> Result<Vec<u8>, Fallo> {
        let (toma, camino) = self.lugar(conector)?;
        let v = &self.tomas[toma].vias[self.via(toma)];
        let Some(camino) = camino else { return v.edid(&self.o).map_err(|f| f.en(&format!("el EDID del conector {}", conector))) };
        let red = self.redes.get_mut(&self.tomas[toma].numero).ok_or_else(|| Fallo::ausente("el concentrador"))?;
        red.edid(&mut v.aux(&self.o), &camino)
    }

    pub fn i2c(&mut self, conector: u32, direccion: u8, escribir: &[u8], leer: &mut [u8]) -> Result<(), Fallo> {
        let (toma, camino) = self.lugar(conector)?;
        let v = &self.tomas[toma].vias[self.via(toma)];
        if !v.es_dp() || camino.is_some() {
            return Err(Fallo::no_soportado("hablar por I²C con un monitor que no está directo en un DisplayPort"));
        }
        pantalla::ddc::hablar(&mut pantalla::canal_aux::DdcPorAux(&mut v.aux(&self.o)), direccion, escribir, leer)
    }

    /// Un aviso del RM a la pantalla.
    pub fn aviso(&mut self, objeto: u32) -> Vec<Suceso> {
        match objeto {
            AVISO_ENCHUFE => alloc::vec![Suceso::Conectores],
            AVISO_DP => self.revisar_enlaces(),
            _ => Vec::new(),
        }
    }

    pub fn es_mio(&self, cliente: u32) -> bool {
        self.c.h == cliente
    }

    /// Un monitor DisplayPort llamó: si perdió el enlace, se entrena otra vez.
    fn revisar_enlaces(&mut self) -> Vec<Suceso> {
        let mut sucesos = alloc::vec![Suceso::Conectores];
        for n in 0..self.encendidos.len() {
            let e = &self.encendidos[n];
            let (toma, via, eleccion) = (e.toma, e.via, e.deseo.senal.clone());
            let interno = self.tomas[toma].tipo.interno();
            let v = &mut self.tomas[toma].vias[via];
            let Some(t) = v.entrenado.filter(|_| v.id & self.conectadas != 0) else { continue };
            let mut aux = v.aux(&self.o);
            if !t.mst {
                let _ = pantalla::enlace::avisos(&mut aux);
            }
            if pantalla::enlace::sano(&mut aux, &t.enlace).is_ok() {
                continue;
            }
            let comprimido = eleccion.dsc_dp.is_some();
            let r = v.entrenar(&self.o, interno, eleccion.modo.reloj_khz, eleccion.bpp_16(), comprimido, t.mst);
            sucesos.push(Suceso::Aviso(match r {
                Ok(_) => format!("el conector {} perdió el enlace y se entrenó otra vez", self.tomas[toma].numero),
                Err(f) => format!("FALLO: el conector {} perdió el enlace: {}", self.tomas[toma].numero, f),
            }));
        }
        sucesos
    }

    // --- Qué se quiere --------------------------------------------------------------------

    /// Lo que se ve ahora, sea de este módulo o del firmware.
    pub fn deseos(&self) -> Vec<Deseo> {
        if self.cambiada { self.encendidos.iter().map(|e| e.deseo.clone()).collect() } else { self.del_firmware() }
    }

    /// La señal con que se encendería un conector.
    pub fn elegir(&mut self, conector: u32, e: &controlador::familias::video::Encender) -> Result<Eleccion, Fallo> {
        let (toma, camino) = self.lugar(conector)?;
        let firmware = self.firmware.iter().find(|f| f.toma == toma && camino.is_none()).map(|f| f.puesta.modo);
        // Sin EDID todavía se puede poner lo que puso el firmware.
        let leido = match &e.monitor {
            Some(b) => Some(b.clone()),
            None => match self.edid(conector) {
                Ok(b) => Some(b),
                Err(_) if firmware.is_some_and(|f| pedido::mismo_modo(&f, &e.modo)) => None,
                Err(f) => return Err(f),
            },
        };
        let monitor = leido.as_deref().map(Edid::leer).transpose()?;
        let interno = self.tomas[toma].tipo.interno();
        let v = &self.tomas[toma].vias[self.via(toma)];
        // HDMI FRL, desde Ampere y con los dos extremos.
        let foro = leido.as_deref().filter(|_| !v.es_dp() && self.generacion() >= Generacion::Ampere).and_then(frl::foro);
        let gpu_frl = if foro.is_some() { frl::velocidad_gpu(&self.o)? } else { 0 };
        let cable = Cable {
            dp: v.es_dp(),
            tmds_maximo_khz: v.tmds_maximo_khz(monitor.as_ref()),
            hace_420: self.generacion() >= Generacion::Ampere,
            frl: gpu_frl != 0,
            firmware,
        };
        let tmds_maximo_khz = cable.tmds_maximo_khz;
        let mut s = pedido::elegir(e, monitor, &cable)?;
        if v.es_dp() {
            if camino.is_none() && !v.alcanza_dp(&self.o, interno, s.modo.reloj_khz, u32::from(s.bits) * 48, false)? {
                s.dsc_dp = Some(compresion::dp(&self.o, v, interno, &s)?);
            }
        } else if let Some(f) = foro.filter(|_| s.hdmi && s.tmds_khz() > tmds_maximo_khz) {
            // El núcleo cuenta los puntos por segundo en 31 bits hasta GB20x.
            if s.modo.reloj_khz > 0x7fff_ffff / 1000 && self.generacion() < Generacion::Gb20x {
                return Err(Fallo::no_soportado(&format!("un reloj de {} kHz en esta gráfica", s.modo.reloj_khz)));
            }
            s.frl = Some(frl::planear(&self.o, &s, &f, gpu_frl)?);
        }
        Ok(s)
    }

    /// Si todas esas pantallas se pueden tener a la vez.
    pub fn revisar(&mut self, deseos: &[Deseo]) -> Result<(), Fallo> {
        if deseos.len() > self.cabezas() as usize {
            return Err(Fallo::no_soportado(&format!("{} pantallas: la gráfica tiene {} cabezas", deseos.len(), self.cabezas())));
        }
        for d in deseos {
            for (n, p) in d.planos.iter().enumerate() {
                if let Some(p) = p {
                    pedido::revisar_plano(p, &d.senal.modo, n == 0)?;
                    self.revisar_ventana(p, n as u32)?;
                }
            }
            if let Some(g) = &d.gama {
                curva::revisar(g)?;
            }
            if let Some(m) = &d.matriz {
                curva::matriz(m)?;
            }
            if d.variable {
                self.espera_maxima(d)?;
            }
        }
        // En una toma, o una señal sola o las ramas de su concentrador.
        for (n, d) in deseos.iter().enumerate() {
            let (toma, camino) = self.lugar(d.conector)?;
            for otro in &deseos[..n] {
                let (t, c) = self.lugar(otro.conector)?;
                if t == toma && (camino.is_none() || c.is_none()) {
                    return Err(argumento(format!("los conectores {} y {} son el mismo", d.conector, otro.conector)));
                }
            }
        }
        let cargas: Vec<Carga> = bits(self.cabezas)
            .zip(deseos)
            .map(|(cabeza, d)| Carga {
                cabeza,
                modo: d.senal.modo,
                en_420: d.senal.en_420(),
                ycc: d.planos.iter().flatten().any(|p| ventana::es_ycc(p.fuente.imagen.formato)),
                escalas: self.escalas(d),
                dsc: d.senal.dsc(),
            })
            .collect();
        if cargas.is_empty() { Ok(()) } else { salida::caben(&self.c, &cargas) }
    }

    /// Que la ventana de un plano pueda escalarlo y girarlo como se pide.
    fn revisar_ventana(&self, p: &Plano, plano: u32) -> Result<(), Fallo> {
        // Lo que dicen de sí mismos el aparato y cada ventana.
        const CAPACIDADES: usize = 0x64_0000;
        let r = &self.c.rm.b.r;
        if p.volteado && (self.generacion() < Generacion::Ampere || r.leer32(CAPACIDADES + 0x18) >> 12 & 1 == 0) {
            return Err(Fallo::no_soportado("girar 180° un plano: la gráfica no lee las superficies al revés"));
        }
        if p.escala() == Escala::IGUAL {
            return Ok(());
        }
        let (o, d) = (&p.origen, &p.destino);
        let no = |que: &str| Err(Fallo::no_soportado(&format!("escalar un plano de {}×{} a {}×{}: {}", o.ancho, o.alto, d.ancho, d.alto, que)));
        if o.ancho.max(o.alto).max(d.ancho).max(d.alto) > 8192 {
            return no("el filtro llega a 8192 puntos");
        }
        // Con dos tomas se achica hasta la mitad.
        if u64::from(o.ancho) > u64::from(d.ancho) * 2 || u64::from(o.alto) > u64::from(d.alto) * 2 {
            return no("no achica a menos de la mitad");
        }
        for h in bits(self.cabezas) {
            let en = CAPACIDADES + (h * nucleo::VENTANAS + plano) as usize * 32;
            if r.leer32(en + 0x780) >> 19 & 1 == 0 {
                return no("la ventana no tiene filtro");
            }
            // Las líneas que el filtro vertical guarda para dos tomas.
            if o.ancho.min(d.ancho) > r.leer32(en + 0x794) & 0xffff {
                return no("la línea es más ancha que lo que guarda el filtro");
            }
        }
        Ok(())
    }

    /// Lo que hay que reservar para escalar: lo que se pide y lo que ya se
    /// tiene, que no se baja sin volver a encender.
    fn escalas(&self, d: &Deseo) -> [Escala; 2] {
        let ya = self.encendidos.iter().find(|e| e.deseo.conector == d.conector && Rc::ptr_eq(&e.deseo.senal, &d.senal));
        core::array::from_fn(|k| {
            let pide = d.planos[k].as_ref().map_or(Escala::IGUAL, Plano::escala);
            ya.map_or(pide, |e| pide.junta(e.escalas[k]))
        })
    }

    /// Con frecuencia variable, cuánto puede esperar la pantalla un cuadro nuevo.
    fn espera_maxima(&mut self, d: &Deseo) -> Result<u32, Fallo> {
        let no = |que: &str| Err(Fallo::no_soportado(&format!("frecuencia variable en el conector {}: {}", d.conector, que)));
        let (toma, camino) = self.lugar(d.conector)?;
        let via = self.via(toma);
        let interno = self.tomas[toma].tipo.interno();
        let numero = self.tomas[toma].numero;
        let v = &self.tomas[toma].vias[via];
        let mut hdmi = None;
        if v.es_dp() {
            if let Some(camino) = &camino {
                let red = self.redes.get_mut(&numero).ok_or_else(|| Fallo::ausente("el concentrador"))?;
                let mut aux = v.aux(&self.o);
                // El monitor y, si cuelga de otro aparato, también ese tienen
                // que decir que pueden no mirar los tiempos.
                for hasta in (1..=camino.len()).rev().take(2) {
                    let mut b = [0];
                    red.leer_dpcd(&mut aux, &camino[..hasta], 0x007, &mut b)?;
                    if b[0] & 0x40 == 0 {
                        return no("el camino por el concentrador no la admite");
                    }
                }
            } else if !v.capacidades_dp(&self.o, interno)?.variable {
                return no("el monitor no la admite");
            }
        } else {
            if !d.senal.hdmi {
                return no("por una DVI no hay");
            }
            // La trae HDMI 2.1, y Volta y anteriores no la mandan.
            hdmi = d.senal.monitor.as_ref().and_then(|m| m.cta.hdmi_forum).and_then(|f| f.vrr).map(|(minimo, _)| u32::from(minimo));
            if hdmi.is_none() {
                return no("el monitor no la declara");
            }
        }
        let minimo = hdmi.unwrap_or_else(|| d.senal.monitor.as_ref().and_then(|m| m.rangos).map_or(0, |r| r.v_minimo_hz));
        // Hace falta un margen de un décimo sobre la frecuencia mínima.
        if minimo == 0 || d.senal.modo.milihertz() < minimo * 1100 {
            return no("el modo no va más rápido que el mínimo del monitor");
        }
        Ok(1_000_000 / minimo)
    }

    // --- Cambiar lo que se ve -------------------------------------------------------------

    /// Los canales; la primera vez se toma la pantalla y se apaga lo del firmware.
    fn arrancar(&mut self) -> Result<(), Fallo> {
        if self.motor.is_some() {
            return Ok(());
        }
        let (c, clases) = (&self.c, &self.clases);
        let mut nucleo = Nucleo::nuevo(c, clases, &self.avisos)?;
        let mut m_ventanas = BTreeMap::new();
        let mut cursores = BTreeMap::new();
        let mut nombrados = self.nombrados;
        for h in bits(self.cabezas) {
            cursores.insert(h, Cursor::nuevo(c, clases.raiz << 16, clases.cursor, h)?);
        }
        for v in ventanas_de(self.cabezas) {
            m_ventanas.insert(v, Ventana::nueva(c, clases, v, &self.avisos, &self.identidad)?);
        }
        if self.generacion() < Generacion::Gb20x && !self.nombrados {
            let avisos = self.instancia.alcance(self.avisos.inicio(), self.avisos.inicio() + self.avisos.largo() - 1)?;
            let toda = self.instancia.alcance(0, self.c.rm.b.memoria_total()? - 1)?;
            for n in core::iter::once(nucleo.numero()).chain(m_ventanas.values().map(Ventana::numero)) {
                self.instancia.nombrar(n, self.c.h, instancia::AVISOS, avisos)?;
                self.instancia.nombrar(n, self.c.h, instancia::VIDEO, toda)?;
            }
            nombrados = true;
        }
        self.nombrados = nombrados;
        self.cambiada = true;
        nucleo.preparar(self.cabezas);
        nucleo.repartir(self.cabezas);
        for h in bits(self.cabezas) {
            nucleo.pantalla(h, 0);
        }
        for s in 0..4 {
            nucleo.codificador(s, 0, 0);
        }
        nucleo.actualizar(0, 0, true)?;
        nucleo.termino().map_err(|f| f.en("tomar la pantalla"))?;
        self.motor = Some(Motor { nucleo, ventanas: m_ventanas, cursores, punteros: BTreeMap::new() });
        Ok(())
    }

    /// Deja la pantalla como dicen los `deseos`. Lo que falle a medias queda
    /// anotado como está de verdad: repetirlo con otros deseos lo arregla.
    pub fn poner(&mut self, deseos: &[Deseo], entrada: Entrada) -> Result<(), Fallo> {
        self.arrancar()?;
        // Lo que el procesador dibujó tiene que estar antes de que se lea.
        self.video.asentar();
        let sigue = |e: &Encendido| deseos.iter().any(|d| d.conector == e.deseo.conector && Rc::ptr_eq(&d.senal, &e.deseo.senal));
        let fuera: Vec<u32> = self.encendidos.iter().filter(|e| !sigue(e)).map(|e| e.deseo.conector).collect();
        self.apagar(&fuera)?;
        for d in deseos {
            match self.encendidos.iter().position(|e| e.deseo.conector == d.conector) {
                Some(n) => self.cambiar(n, d, entrada)?,
                None => self.encender(d)?,
            }
        }
        Ok(())
    }

    /// Vuelve a empezar después de un canal trabado: suelta todo y lo apaga.
    pub fn rehacer(&mut self) {
        for e in core::mem::take(&mut self.encendidos) {
            let v = &mut self.tomas[e.toma].vias[e.via];
            let _ = v.soltar(&self.o);
        }
        self.pendientes.clear();
        self.motor = None;
    }

    fn apagar(&mut self, conectores: &[u32]) -> Result<(), Fallo> {
        if conectores.is_empty() {
            return Ok(());
        }
        let (idos, quedan): (Vec<Encendido>, Vec<Encendido>) =
            core::mem::take(&mut self.encendidos).into_iter().partition(|e| conectores.contains(&e.deseo.conector));
        self.encendidos = quedan;
        self.pendientes.retain(|(c, _)| !conectores.contains(c));
        let mut mal = None;
        let mut anotar = |r: Result<(), Fallo>| {
            if let Err(f) = r {
                mal.get_or_insert(f);
            }
        };
        for e in &idos {
            if e.sonido {
                anotar(self.tomas[e.toma].vias[e.via].apagar_sonido(&self.o, e.id, e.cabeza));
            }
            if e.deseo.variable {
                if !self.tomas[e.toma].vias[e.via].es_dp() {
                    anotar(paquetes::quitar_variable(&self.c.rm.b.r, self.generacion(), e.cabeza));
                }
                anotar(self.anunciar_variable(e, false));
            }
            if e.reparto.is_some() {
                anotar(self.tomas[e.toma].vias[e.via].configurar_ranuras(&self.o, e.cabeza, None));
            }
        }
        let cabezas = idos.iter().fold(0, |m, e| m | 1u32 << e.cabeza);
        let ventanas = ventanas_de(cabezas).fold(0, |m, v| m | 1u32 << v);
        let Some(m) = self.motor.as_mut() else { return Ok(()) };
        for v in ventanas_de(cabezas) {
            if let Some(w) = m.ventanas.get_mut(&v) {
                w.quitar();
                anotar(w.actualizar(true, 0, ventanas));
            }
        }
        for e in &idos {
            m.nucleo.cursor(e.cabeza, None);
            m.nucleo.variable(e.cabeza, None);
            m.nucleo.compresion(e.cabeza, None);
            m.nucleo.pantalla(e.cabeza, 0);
            let otras = self.encendidos.iter().filter(|x| x.codificador == e.codificador).fold(0, |m, x| m | 1u32 << x.cabeza);
            let protocolo = if otras == 0 { 0 } else { self.tomas[e.toma].vias[e.via].senal_nucleo(0, false) };
            m.nucleo.codificador(e.codificador, otras, protocolo);
        }
        anotar(m.nucleo.actualizar(ventanas, 0, true).and_then(|_| m.nucleo.termino()));
        for e in &idos {
            let (b, g) = (&self.c.rm.b, self.c.rm.b.chip.generacion);
            anotar(paquetes::quitar(&b.r, g, e.cabeza));
            if e.deseo.senal.frl.is_some() {
                anotar(frl::configurar(&self.o, e.id, 0));
            }
            if e.reparto.is_some() {
                anotar(self.soltar_rama(e));
            }
            let otras = self.encendidos.iter().any(|x| (x.toma, x.via) == (e.toma, e.via));
            if !otras {
                anotar(self.tomas[e.toma].vias[e.via].soltar(&self.o));
            }
        }
        mal.map_or(Ok(()), Err)
    }

    /// Le devuelve al concentrador las ranuras de una rama y corre las demás.
    fn soltar_rama(&mut self, e: &Encendido) -> Result<(), Fallo> {
        let Some(r) = e.reparto else { return Ok(()) };
        let v = &self.tomas[e.toma].vias[e.via];
        let mut aux = v.aux(&self.o);
        let libre = self.o.dar(0x73_135c, &Datos::nuevos(8).con(&[(4, e.id)])).map(|_| ());
        // Un concentrador que se fue no contesta, y no queda nada que devolverle.
        if v.id & self.conectadas == 0 {
            return libre;
        }
        mst::repartir(&mut aux, r.canal, r.desde, 0)?;
        for x in self.encendidos.iter_mut().filter(|x| (x.toma, x.via) == (e.toma, e.via)) {
            if let Some(y) = x.reparto.as_mut().filter(|y| y.desde > r.desde) {
                y.desde -= r.cuantas;
                mst::repartir(&mut aux, y.canal, y.desde, y.cuantas)?;
                v.configurar_ranuras(&self.o, x.cabeza, Some((y.desde, y.cuantas, y.pbn)))?;
            }
        }
        libre
    }

    fn encender(&mut self, d: &Deseo) -> Result<(), Fallo> {
        let (toma, camino) = self.lugar(d.conector)?;
        let via = self.via(toma);
        let usadas = self.encendidos.iter().fold(0, |m, e| m | 1u32 << e.cabeza);
        let cabeza = bits(self.cabezas & !usadas).next().ok_or_else(|| Fallo::nuevo(Causa::Lleno, "no queda una cabeza libre"))?;
        let ocupados = self.encendidos.iter().fold(0, |m, e| m | 1u32 << e.codificador);
        let s = d.senal.clone();
        let curva = Rc::new(Curva::salida(&self.video, d.gama.as_deref())?);
        let interno = self.tomas[toma].tipo.interno();
        let suena = s.monitor.as_ref().is_some_and(|m| m.audio().is_some());
        let v = &mut self.tomas[toma].vias[via];
        let ya = v.entrenado.is_some();
        let codificador = v.tomar_codificador(&self.o, ocupados, suena)?;
        let preparado = (|| -> Result<(u32, Option<Reparto>), Fallo> {
            let v = &mut self.tomas[toma].vias[via];
            if !v.es_dp() {
                if s.hdmi {
                    if let Some(m) = &s.monitor {
                        v.encender_hdmi(&self.o, m, s.frl.map_or(0, |f| f.capacidades))?;
                    }
                }
                return Ok((v.id, None));
            }
            if camino.is_none() {
                v.entrenar(&self.o, interno, s.modo.reloj_khz, s.bpp_16(), s.dsc_dp.is_some(), false)?;
                v.configurar_flujo(&self.o, cabeza, &s.modo, s.bpp_16(), s.dsc_dp.is_some())?;
                return Ok((v.id, None));
            }
            if !ya {
                v.entrenar(&self.o, interno, 0, 8 * 48, false, true)?;
            }
            let id = v.pedir_rama(&self.o)?;
            Ok((id, Some(self.repartir_rama(toma, via, cabeza, &s)?)))
        })();
        let (id, reparto) = match preparado {
            Ok(x) => x,
            Err(f) => {
                if !self.encendidos.iter().any(|e| (e.toma, e.via) == (toma, via)) {
                    let _ = self.tomas[toma].vias[via].soltar(&self.o);
                }
                return Err(f.en(&format!("encender el conector {}", d.conector)));
            }
        };
        // Desde aquí está encendida: si algo falla, apagarla es de `apagar`.
        self.encendidos.push(Encendido {
            deseo: Deseo { planos: [None, None], cursor: None, ..d.clone() },
            cabeza,
            toma,
            via,
            codificador,
            id,
            reparto,
            curva: curva.clone(),
            detras: [None, None],
            ycc: [false; 2],
            escalas: [Escala::IGUAL; 2],
            sonido: false,
            punta: (0, 0),
        });
        let n = self.encendidos.len() - 1;
        self.mandar_paquetes(n)?;
        let protocolo = match s.frl {
            Some(_) => frl::PROTOCOLO,
            None => self.tomas[toma].vias[via].senal_nucleo(s.modo.reloj_khz, s.hdmi),
        };
        let juntas = self.encendidos.iter().filter(|e| e.codificador == codificador).fold(0, |m, e| m | 1u32 << e.cabeza);
        let matriz = d.matriz.as_ref().map(curva::matriz).transpose()?;
        let Some(m) = self.motor.as_mut() else { return Ok(()) };
        let mas_fina = d.planos.iter().flatten().any(|p| p.fuente.imagen.formato.bits() > s.bits);
        m.nucleo.senal(cabeza, &Senal { modo: s.modo, bits: s.bits, trama: mas_fina, salida: s.salida() });
        m.nucleo.curva(cabeza, &curva, matriz.as_ref());
        m.nucleo.compresion(cabeza, s.dsc().as_ref());
        for (k, p) in d.planos.iter().enumerate() {
            let ycc = p.as_ref().is_some_and(|p| ventana::es_ycc(p.fuente.imagen.formato));
            m.nucleo.formatos(cabeza * nucleo::VENTANAS + k as u32, ycc);
            self.encendidos[n].ycc[k] = ycc;
            let escala = p.as_ref().map_or(Escala::IGUAL, Plano::escala);
            m.nucleo.escala(cabeza * nucleo::VENTANAS + k as u32, escala);
            self.encendidos[n].escalas[k] = escala;
        }
        m.nucleo.pantalla(cabeza, id);
        m.nucleo.codificador(codificador, juntas, protocolo);
        self.encendidos[n].deseo.variable = false;
        self.poner_cursor(n, d.cursor.as_ref())?;
        let ventanas = self.poner_planos(n, d, Entrada::Blanqueo, true)?;
        let Some(m) = self.motor.as_mut() else { return Ok(()) };
        m.nucleo.actualizar(ventanas, 0, true)?;
        m.nucleo.termino().map_err(|f| f.en(&format!("encender el conector {}", d.conector)))?;
        // FRL se entrena con la cabeza ya dando la señal.
        if let Some(f) = s.frl {
            frl::configurar(&self.o, id, f.velocidad)?;
        }
        self.confirmar_rama(n, camino.as_deref())?;
        if d.variable { self.fijar_variable(n, d) } else { Ok(()) }
    }

    /// Reserva las ranuras de un monitor detrás de un concentrador.
    fn repartir_rama(&mut self, toma: usize, via: usize, cabeza: u32, s: &Eleccion) -> Result<Reparto, Fallo> {
        let v = &self.tomas[toma].vias[via];
        let t = v.entrenado.ok_or_else(|| Fallo::protocolo("el enlace del concentrador no está entrenado"))?;
        let pbn = mst::ancho(s.modo.reloj_khz, u32::from(s.bits) * 48);
        let otros: Vec<Reparto> = self.encendidos.iter().filter(|e| (e.toma, e.via) == (toma, via)).filter_map(|e| e.reparto).collect();
        let desde = 1 + otros.iter().map(|r| r.cuantas).sum::<u8>();
        let lleno = || Fallo::no_soportado(&format!("{}×{}: no queda lugar en el enlace del concentrador", s.modo.ancho, s.modo.alto));
        let cuantas = mst::ranuras(pbn, &t.enlace).ok_or_else(lleno)?;
        if desde + cuantas > mst::RANURAS + 1 {
            return Err(lleno());
        }
        let canal = (1..=63u8).find(|c| !otros.iter().any(|r| r.canal == *c)).ok_or_else(lleno)?;
        mst::repartir(&mut v.aux(&self.o), canal, desde, cuantas)?;
        v.configurar_ranuras(&self.o, cabeza, Some((desde, cuantas, pbn)))?;
        Ok(Reparto { canal, desde, cuantas, pbn })
    }

    /// Con la señal ya saliendo, el concentrador ve el cambio y abre el camino.
    fn confirmar_rama(&mut self, n: usize, camino: Option<&[u8]>) -> Result<(), Fallo> {
        let e = &self.encendidos[n];
        let (Some(r), Some(camino)) = (e.reparto, camino) else { return Ok(()) };
        let t = &self.tomas[e.toma];
        let mut aux = t.vias[e.via].aux(&self.o);
        mst::esperar_cambio(&mut aux)?;
        let red = self.redes.get_mut(&t.numero).ok_or_else(|| Fallo::ausente("el concentrador"))?;
        red.energia(&mut aux, camino, true)?;
        // Si el monitor suena, el flujo lleva sonido desde que se reserva.
        let sonido = e.deseo.senal.monitor.as_ref().is_some_and(|m| m.audio().is_some());
        red.reservar_camino(&mut aux, camino, r.canal, r.pbn, sonido)
    }

    /// Los paquetes que dicen qué imagen es.
    fn mandar_paquetes(&self, n: usize) -> Result<(), Fallo> {
        let e = &self.encendidos[n];
        let (s, b) = (&e.deseo.senal, &self.c.rm.b);
        let g = b.chip.generacion;
        if s.hdmi {
            let avi = infoframe::avi_con(&s.modo, s.monitor.as_ref(), s.codificacion, s.colorimetria);
            paquetes::avi(&b.r, e.cabeza, Some(&avi));
            let fabricante = (infoframe::vic_hdmi(&s.modo) != 0).then(|| infoframe::vendor_hdmi(&s.modo));
            let hdr = s.hdr.as_ref().map(|h| infoframe::hdr(Some(h)));
            return paquetes::extras(&b.r, g, e.cabeza, fabricante.as_ref(), hdr.as_ref());
        }
        if self.tomas[e.toma].vias[e.via].es_dp() {
            let admite = s.monitor.as_ref().is_some_and(|m| m.cta.hdr.is_some());
            if admite {
                let (cabecera, datos) = infoframe::hdr_dp(s.hdr.as_ref());
                return paquetes::hdr_dp(&self.o, g, e.cabeza, e.id, &cabecera, &datos, s.hdr.is_some());
            }
        }
        Ok(())
    }

    /// Escribe los planos que cambian y da las ventanas tocadas. Con `junto`,
    /// entran con la próxima actualización del núcleo; si no, ya.
    fn poner_planos(&mut self, n: usize, d: &Deseo, entrada: Entrada, junto: bool) -> Result<u32, Fallo> {
        let e = &mut self.encendidos[n];
        let Some(m) = self.motor.as_mut() else { return Ok(0) };
        let mut tocadas = 0;
        for (k, (nuevo, viejo)) in d.planos.iter().zip(&e.deseo.planos).enumerate() {
            let numero = e.cabeza * nucleo::VENTANAS + k as u32;
            let Some(w) = m.ventanas.get_mut(&numero) else { continue };
            let puesta = nuevo.as_ref().map(|p| Puesta {
                imagen: p.fuente.imagen,
                origen: p.origen,
                destino: p.destino,
                alfa: p.alfa,
                mezcla: p.mezcla,
                completo: p.completo,
                // La de encima está más cerca.
                fondo: if k == 0 { 255 } else { 128 },
                colorimetria: p.colorimetria,
                volteada: p.volteado,
            });
            if puesta == w.puesta {
                continue;
            }
            // El aviso del cambio anterior tiene que llegar antes de reusar su lugar.
            w.esperar(DOS_CUADROS_US * 5)?;
            match &puesta {
                Some(p) => w.poner(p, entrada)?,
                None => w.quitar(),
            }
            e.detras[k] = viejo.as_ref().map(|p| p.fuente.clone());
            tocadas |= 1 << numero;
        }
        for v in bits(tocadas) {
            if let Some(w) = m.ventanas.get_mut(&v) {
                w.actualizar(junto, 0, tocadas)?;
            }
        }
        e.deseo.planos = d.planos.clone();
        Ok(tocadas)
    }

    fn poner_cursor(&mut self, n: usize, forma: Option<&(Fuente, (u32, u32))>) -> Result<(), Fallo> {
        let e = &mut self.encendidos[n];
        let Some(m) = self.motor.as_mut() else { return Ok(()) };
        let Some((f, punta)) = forma else {
            m.nucleo.cursor(e.cabeza, None);
            e.deseo.cursor = None;
            return Ok(());
        };
        let i = &f.imagen;
        let entero = i.ancho == i.alto && matches!(i.ancho, 32 | 64 | 128 | 256) && i.paso == i.ancho * 4;
        let (direccion, lado) = if let (true, Some(_)) = (entero, &f.sosten) {
            (i.direccion, i.ancho)
        } else {
            // De otra medida: se copia en una propia, a la que no se está viendo.
            if !m.punteros.contains_key(&e.cabeza) {
                let una = || self.video.reservar(u64::from(LADO_CURSOR * LADO_CURSOR * 4), 0x1000).map(Rc::new);
                m.punteros.insert(e.cabeza, ([una()?, una()?], 0));
            }
            let Some((b, cual)) = m.punteros.get_mut(&e.cabeza) else { return Ok(()) };
            *cual ^= 1;
            let destino = &b[*cual];
            destino.poner_cero();
            let origen = f.sosten.as_ref().ok_or_else(|| argumento(String::from("el puntero no tiene imagen")))?;
            let mut linea = alloc::vec![0u8; i.ancho.min(LADO_CURSOR) as usize * 4];
            for y in 0..i.alto.min(LADO_CURSOR) as usize {
                origen.copiar_de(y * i.paso as usize, &mut linea);
                destino.copiar_a(y * LADO_CURSOR as usize * 4, &linea);
            }
            self.video.asentar();
            (destino.inicio(), LADO_CURSOR)
        };
        m.nucleo.cursor(e.cabeza, Some((direccion, lado, *punta)));
        e.deseo.cursor = forma.cloned();
        if let Some(c) = m.cursores.get(&e.cabeza) {
            c.mover(e.punta.0, e.punta.1)?;
        }
        Ok(())
    }

    /// Un cambio sin volver a encender.
    fn cambiar(&mut self, n: usize, d: &Deseo, entrada: Entrada) -> Result<(), Fallo> {
        let mut permisos = false;
        {
            let e = &mut self.encendidos[n];
            let Some(m) = self.motor.as_mut() else { return Ok(()) };
            for (k, p) in d.planos.iter().enumerate() {
                let ycc = p.as_ref().is_some_and(|p| ventana::es_ycc(p.fuente.imagen.formato));
                // Solo se sube: bajarlo no puede ir con una ventana que todavía lo usa.
                if ycc && !e.ycc[k] {
                    m.nucleo.formatos(e.cabeza * nucleo::VENTANAS + k as u32, true);
                    e.ycc[k] = true;
                    permisos = true;
                }
                let escala = e.escalas[k].junta(p.as_ref().map_or(Escala::IGUAL, Plano::escala));
                if escala != e.escalas[k] {
                    m.nucleo.escala(e.cabeza * nucleo::VENTANAS + k as u32, escala);
                    e.escalas[k] = escala;
                    permisos = true;
                }
            }
            if permisos {
                m.nucleo.actualizar(0, 0, true)?;
                m.nucleo.termino()?;
            }
            let misma_gama = match (&d.gama, &e.deseo.gama) {
                (Some(a), Some(b)) => Rc::ptr_eq(a, b) || a == b,
                (None, None) => true,
                _ => false,
            };
            if !misma_gama || d.matriz != e.deseo.matriz {
                let curva = Rc::new(Curva::salida(&self.video, d.gama.as_deref())?);
                let matriz = d.matriz.as_ref().map(curva::matriz).transpose()?;
                m.nucleo.curva(e.cabeza, &curva, matriz.as_ref());
                // La vieja se suelta cuando ya entró la nueva.
                e.curva = {
                    m.nucleo.actualizar(0, 0, true)?;
                    m.nucleo.termino()?;
                    curva
                };
                e.deseo.gama = d.gama.clone();
                e.deseo.matriz = d.matriz;
            }
        }
        let igual = match (&d.cursor, &self.encendidos[n].deseo.cursor) {
            (Some(a), Some(b)) => a.1 == b.1 && a.0.imagen == b.0.imagen,
            (None, None) => true,
            _ => false,
        };
        if !igual {
            let antes = self.encendidos[n].deseo.cursor.clone();
            self.poner_cursor(n, d.cursor.as_ref())?;
            // Su imagen vieja se suelta después de que entre la nueva.
            if let Some(m) = self.motor.as_mut() {
                m.nucleo.actualizar(0, 0, true)?;
                m.nucleo.termino()?;
            }
            drop(antes);
        }
        if d.variable != self.encendidos[n].deseo.variable {
            self.fijar_variable(n, d)?;
        }
        self.poner_planos(n, d, entrada, false).map(|_| ())
    }

    // --- Frecuencia variable --------------------------------------------------------------

    /// Le cuenta al RM que una pantalla va a variar su frecuencia, o que deja de hacerlo.
    fn anunciar_variable(&self, e: &Encendido, si: bool) -> Result<(), Fallo> {
        let mut p = Datos::nuevos(0xc).con(&[(4, e.id)]);
        p.p8(8, u8::from(si));
        self.o.dar(0x73_012c, &p)?;
        if !si {
            self.o.dar(0x73_012e, &Datos::nuevos(8).con(&[(4, e.id)]))?;
        }
        Ok(())
    }

    /// Avisa que el próximo cambio del núcleo es solo de frecuencia variable, y
    /// después que ya entró.
    fn esperar_variable(&self, e: &Encendido, si: bool, abre: bool) -> Result<(), Fallo> {
        let m = &e.deseo.senal.modo;
        let mut p = Datos::nuevos(0x14).con(&[(4, e.id), (0xc, m.alto), (0x10, m.v_sinc_inicio.saturating_sub(m.alto) + 1)]);
        p.p8(8, u8::from(abre));
        p.p8(9, u8::from(si));
        self.o.dar(0x73_012f, &p).map(|_| ())
    }

    /// El monitor deja de medir los tiempos y sigue al blanqueo, o vuelve a
    /// medirlos.
    fn ignorar_tiempos(&mut self, n: usize, si: bool) -> Result<(), Fallo> {
        let e = &self.encendidos[n];
        let (toma, via, rama) = (e.toma, e.via, e.reparto.map(|_| e.deseo.conector));
        let v = &self.tomas[toma].vias[via];
        let mut aux = v.aux(&self.o);
        let Some(conector) = rama else { return pantalla::enlace::variable(&mut aux, si) };
        let camino = self.ramas.iter().find(|r| r.id == conector).map(|r| r.camino.clone()).ok_or_else(|| Fallo::ausente("el monitor del concentrador"))?;
        let red = self.redes.get_mut(&self.tomas[toma].numero).ok_or_else(|| Fallo::ausente("el concentrador"))?;
        let mut b = [0];
        red.leer_dpcd(&mut aux, &camino, 0x107, &mut b)?;
        b[0] = b[0] & !0x80 | u8::from(si) << 7;
        red.escribir_dpcd(&mut aux, &camino, 0x107, &b)
    }

    fn fijar_variable(&mut self, n: usize, d: &Deseo) -> Result<(), Fallo> {
        let si = d.variable;
        let us = if si { Some(self.espera_maxima(d)?) } else { None };
        let e = &self.encendidos[n];
        let (cabeza, id, dp) = (e.cabeza, e.id, self.tomas[e.toma].vias[e.via].es_dp());
        let g = self.generacion();
        if si {
            if dp {
                self.ignorar_tiempos(n, true)?;
            }
            self.anunciar_variable(&self.encendidos[n], true)?;
            if !dp {
                paquetes::variable(&self.o, g, cabeza, id, true)?;
            }
        }
        let e = &self.encendidos[n];
        self.esperar_variable(e, si, true)?;
        let Some(m) = self.motor.as_mut() else { return Ok(()) };
        m.nucleo.variable(cabeza, us);
        m.nucleo.actualizar(0, 0, true)?;
        m.nucleo.termino()?;
        let e = &self.encendidos[n];
        self.esperar_variable(e, si, false)?;
        if !si {
            if !dp {
                paquetes::variable(&self.o, g, cabeza, id, false)?;
            }
            self.anunciar_variable(e, false)?;
            if dp {
                self.ignorar_tiempos(n, false)?;
            }
        }
        self.encendidos[n].deseo.variable = si;
        Ok(())
    }

    // --- Mientras se ve -------------------------------------------------------------------

    fn encendido(&self, conector: u32) -> Result<&Encendido, Fallo> {
        self.encendidos
            .iter()
            .find(|e| e.deseo.conector == conector)
            .ok_or_else(|| argumento(format!("el conector {} no está encendido", conector)))
    }

    /// Vuelve cuando ya no se lee lo que se quitó.
    pub fn terminar(&mut self, conector: u32) -> Result<(), Fallo> {
        let Some(m) = self.motor.as_ref() else { return Ok(()) };
        for e in self.encendidos.iter_mut().filter(|e| e.deseo.conector == conector) {
            for k in 0..nucleo::VENTANAS {
                if let Some(w) = m.ventanas.get(&(e.cabeza * nucleo::VENTANAS + k)) {
                    w.esperar(DOS_CUADROS_US)?;
                }
            }
            e.detras = [None, None];
        }
        Ok(())
    }

    pub fn mover_cursor(&mut self, conector: u32, x: i32, y: i32) -> Result<(), Fallo> {
        let cabeza = self.encendido(conector)?.cabeza;
        for e in self.encendidos.iter_mut().filter(|e| e.cabeza == cabeza) {
            e.punta = (x, y);
        }
        match self.motor.as_ref().and_then(|m| m.cursores.get(&cabeza)) {
            Some(c) => c.mover(x, y),
            None => Ok(()),
        }
    }

    /// La cabeza que muestra un conector y las líneas en que empieza y termina la imagen.
    fn cabeza_de(&self, conector: u32) -> Result<(u32, u32, u32), Fallo> {
        let rango = |m: &Modo| {
            let t = nucleo::Tiempos::de(m);
            (t.fin_blanqueo.1, t.inicio_blanqueo.1)
        };
        if !self.cambiada {
            let (toma, _) = self.lugar(conector)?;
            let f = self.firmware.iter().find(|f| f.toma == toma);
            let f = f.ok_or_else(|| argumento(format!("el conector {} no está encendido", conector)))?;
            let (a, b) = rango(&f.puesta.modo);
            return Ok((f.cabeza, a, b));
        }
        let e = self.encendido(conector)?;
        let (a, b) = rango(&e.deseo.senal.modo);
        Ok((e.cabeza, a, b))
    }

    /// Espera a que la pantalla termine de mandar la imagen.
    pub fn esperar_blanqueo(&self, conector: u32) -> Result<i64, Fallo> {
        let (cabeza, desde, hasta) = self.cabeza_de(conector)?;
        let r = &self.c.rm.b.r;
        let mandando = || {
            let linea = r.leer32(0x61_6330 + cabeza as usize * 0x800) & 0xffff;
            linea > desde && linea <= hasta
        };
        let mut visto = false;
        let llego = espera::hasta(DOS_CUADROS_US, || {
            let ahora = mandando();
            visto |= ahora;
            visto && !ahora
        });
        if llego { Ok(Instante::ahora().como_ns()) } else { Err(Fallo::plazo(&format!("el blanqueo del conector {}", conector))) }
    }

    /// Abre o cierra la interrupción de blanqueo de cada cabeza según haga falta.
    fn ajustar_avisos(&self) {
        let r = &self.c.rm.b.r;
        let permitir = if self.generacion() >= Generacion::Gb20x { 0x61_1ef0 } else { 0x61_1d80 };
        for h in bits(self.cabezas) {
            let espera = self.encendidos.iter().any(|e| e.cabeza == h && self.pendientes.iter().any(|(c, _)| *c == e.deseo.conector));
            let si = self.avisar >> h & 1 != 0 || espera;
            let en = permitir + h as usize * 4;
            if si == (r.leer32(en) & 2 != 0) {
                continue;
            }
            if si {
                r.escribir32(0x61_1800 + h as usize * 4, 2);
                r.cambiar32(en, 0, 2);
            } else {
                r.cambiar32(en, 2, 0);
            }
        }
    }

    pub fn avisar_blanqueo(&mut self, conector: u32, si: bool) -> Result<(), Fallo> {
        let (cabeza, _, _) = self.cabeza_de(conector)?;
        self.avisar = if si { self.avisar | 1 << cabeza } else { self.avisar & !(1 << cabeza) };
        self.ajustar_avisos();
        Ok(())
    }

    /// Dirá `Suceso::Entro` cuando se vea lo último que se puso en un conector.
    pub fn avisar_entrada(&mut self, conector: u32, marca: u64) {
        self.pendientes.push((conector, marca));
        self.ajustar_avisos();
    }

    /// La interrupción de la pantalla.
    pub fn atender(&mut self) -> Vec<Suceso> {
        let r = &self.c.rm.b.r;
        let mut sucesos = Vec::new();
        let instante = Instante::ahora().como_ns();
        for h in bits(r.leer32(0x61_1ec0) & self.cabezas) {
            if r.leer32(0x61_1c00 + h as usize * 4) & 2 == 0 {
                continue;
            }
            r.escribir32(0x61_1800 + h as usize * 4, 2);
            let de_firmware = self.firmware.iter().filter(|f| !self.cambiada && f.cabeza == h).map(|f| self.tomas[f.toma].numero);
            let conector = self.encendidos.iter().find(|e| e.cabeza == h).map(|e| e.deseo.conector).or(de_firmware.last());
            if let Some(conector) = conector.filter(|_| self.avisar >> h & 1 != 0) {
                sucesos.push(Suceso::Vsync { conector, instante });
            }
        }
        if self.generacion() >= Generacion::Gb20x {
            // Aquí el aviso es un mensaje: hay que pedir el siguiente.
            r.escribir32(0x61_1f34, 1);
        }
        sucesos.extend(self.entradas(instante));
        sucesos
    }

    /// Los cambios que ya se ven.
    fn entradas(&mut self, instante: i64) -> Vec<Suceso> {
        let mut sucesos = Vec::new();
        for (conector, marca) in core::mem::take(&mut self.pendientes) {
            let cabeza = self.encendidos.iter().find(|e| e.deseo.conector == conector).map(|e| e.cabeza);
            let entro = match (cabeza, &self.motor) {
                // El aviso de la ventana se escribe al empezar el cuadro.
                (Some(h), Some(m)) => {
                    let mut suyas = (0..nucleo::VENTANAS).filter_map(|k| m.ventanas.get(&(h * nucleo::VENTANAS + k)));
                    suyas.all(|w| espera::hasta(500, || w.entro()))
                }
                _ => true,
            };
            if entro {
                sucesos.push(Suceso::Entro { conector, marca, instante });
            } else {
                self.pendientes.push((conector, marca));
            }
        }
        if !sucesos.is_empty() {
            self.ajustar_avisos();
        }
        sucesos
    }

    /// Lo que se llama cada tanto: por si se perdió una interrupción.
    pub fn vigilar(&mut self) -> Vec<Suceso> {
        if self.pendientes.is_empty() { Vec::new() } else { self.entradas(Instante::ahora().como_ns()) }
    }

    pub fn encendidas(&self) -> Vec<Encendida> {
        let superficie = |i: &Imagen| {
            let formato: FormatoPixel = i.formato.pixel()?;
            Some(Superficie { direccion: i.direccion, ancho: i.ancho, alto: i.alto, paso: i.paso, formato })
        };
        let senal = |t: &Toma, dp: bool, hdmi: bool| match (t.tipo.interno(), dp, hdmi) {
            (true, _, _) => TipoSenal::Panel,
            (_, true, _) => TipoSenal::DisplayPort,
            (_, _, true) => TipoSenal::Hdmi,
            _ => TipoSenal::Dvi,
        };
        if !self.cambiada {
            let una = |f: &DelFirmware| {
                let t = &self.tomas[f.toma];
                let reloj_khz = f.puesta.modo.reloj_khz;
                Encendida {
                    conector: t.numero,
                    modo: f.puesta.modo,
                    senal: senal(t, t.vias[f.via].es_dp(), t.tipo == TipoConector::Hdmi),
                    reloj_khz,
                    superficie: f.puesta.imagen.as_ref().and_then(superficie),
                }
            };
            return self.firmware.iter().map(una).collect();
        }
        let una = |e: &Encendido| {
            let s = &e.deseo.senal;
            let dp = self.tomas[e.toma].vias[e.via].es_dp();
            Encendida {
                conector: e.deseo.conector,
                modo: s.modo,
                senal: senal(&self.tomas[e.toma], dp, s.hdmi),
                reloj_khz: if dp || s.frl.is_some() { s.modo.reloj_khz } else { s.tmds_khz() },
                superficie: e.deseo.planos[0].as_ref().and_then(|p| superficie(&p.fuente.imagen)),
            }
        };
        self.encendidos.iter().map(una).collect()
    }

    /// Lo que hay que poner para volver a lo que dejó el firmware, y lo que no se
    /// sabe describir. Nada si todavía se ve.
    pub fn deseos_firmware(&self) -> (Vec<Deseo>, Vec<Fallo>) {
        if !self.cambiada {
            return (Vec::new(), Vec::new());
        }
        let (lista, sin): (Vec<Deseo>, Vec<Deseo>) = self.del_firmware().into_iter().partition(|d| d.planos[0].is_some());
        let no = |d: &Deseo| Fallo::no_soportado(&format!("volver a la imagen del firmware en el conector {}: no se sabe dónde está", d.conector));
        (lista, sin.iter().map(no).collect())
    }

    fn del_firmware(&self) -> Vec<Deseo> {
        let mut lista = Vec::new();
        for f in &self.firmware {
            let t = &self.tomas[f.toma];
            let m = f.puesta.modo;
            let monitor = t.vias[f.via].edid(&self.o).ok().and_then(|b| Edid::leer(&b).ok());
            let hdmi = !t.vias[f.via].es_dp() && monitor.as_ref().is_some_and(Edid::es_hdmi);
            let senal = Eleccion {
                modo: m,
                bits: f.puesta.bits,
                codificacion: controlador::familias::video::Codificacion::Rgb,
                colorimetria: Default::default(),
                hdr: None,
                monitor,
                hdmi,
                frl: None,
                dsc_dp: None,
            };
            let plano = f.puesta.imagen.map(|imagen| Plano {
                fuente: Fuente { imagen, sosten: None },
                origen: Zona2d { x: 0, y: 0, ancho: m.ancho.min(imagen.ancho), alto: m.alto.min(imagen.alto) },
                destino: EnPantalla { x: 0, y: 0, ancho: m.ancho.min(imagen.ancho), alto: m.alto.min(imagen.alto) },
                alfa: 255,
                mezcla: MezclaPlano::Ignorar,
                completo: true,
                colorimetria: Default::default(),
                volteado: false,
            });
            lista.push(Deseo {
                conector: t.numero,
                senal: Rc::new(senal),
                planos: [plano, None],
                cursor: None,
                gama: None::<Rc<Gama>>,
                matriz: None,
                variable: false,
            });
        }
        lista
    }

    // --- Sonido y brillo ------------------------------------------------------------------

    pub fn encender_audio(&mut self, conector: u32, monitor: &AudioMonitor) -> Result<(), Fallo> {
        let e = self.encendido(conector)?;
        let v = &self.tomas[e.toma].vias[e.via];
        if !v.es_dp() && !e.deseo.senal.hdmi {
            return Err(Fallo::no_soportado("el sonido por una DVI"));
        }
        if e.reparto.is_some() && !e.deseo.senal.monitor.as_ref().is_some_and(|m| m.audio().is_some()) {
            // El camino se reservó sin sonido.
            return Err(Fallo::no_soportado("el sonido detrás de un concentrador a un monitor que no lo declara"));
        }
        let datos = edid::eld(monitor, e.deseo.senal.hdmi);
        v.encender_sonido(&self.o, e.id, e.cabeza, &datos)?;
        for e in self.encendidos.iter_mut().filter(|e| e.deseo.conector == conector) {
            e.sonido = true;
        }
        Ok(())
    }

    pub fn apagar_audio(&mut self, conector: u32) -> Result<(), Fallo> {
        for e in self.encendidos.iter_mut().filter(|e| e.deseo.conector == conector && e.sonido) {
            e.sonido = false;
            self.tomas[e.toma].vias[e.via].apagar_sonido(&self.o, e.id, e.cabeza)?;
        }
        Ok(())
    }

    /// El panel de un conector y si su brillo va por AUX.
    fn panel(&mut self, conector: u32) -> Result<(usize, Option<panel::Brillo>), Fallo> {
        let (toma, _) = self.lugar(conector)?;
        let t = &self.tomas[toma];
        if !t.tipo.interno() {
            return Err(Fallo::no_soportado(&format!("el brillo del conector {}: no es un panel", conector)));
        }
        if let Some(b) = self.brillos.get(&conector) {
            return Ok((toma, *b));
        }
        let v = &t.vias[self.via(toma)];
        let b = if v.es_dp() { v.brillo_aux(&self.o, v.capacidades_dp(&self.o, true)?.edp)? } else { None };
        self.brillos.insert(conector, b);
        Ok((toma, b))
    }

    pub fn brillo(&mut self, conector: u32) -> Result<u16, Fallo> {
        let (toma, por_aux) = self.panel(conector)?;
        let v = &self.tomas[toma].vias[self.via(toma)];
        match por_aux {
            Some(b) => b.leer(&mut v.aux(&self.o)),
            None => v.brillo(&self.o),
        }
    }

    pub fn fijar_brillo(&mut self, conector: u32, brillo: u16) -> Result<(), Fallo> {
        let (toma, por_aux) = self.panel(conector)?;
        let v = &self.tomas[toma].vias[self.via(toma)];
        match por_aux {
            Some(b) => b.encender(&mut v.aux(&self.o), brillo),
            None => v.fijar_brillo(&self.o, brillo),
        }
    }

    pub fn describir(&self) -> String {
        let mut s = format!("pantalla: cabezas {:#x}, {}\n", self.cabezas, if self.motor.is_some() { "tomada" } else { "como la dejó el firmware" });
        for t in &self.tomas {
            let vias: Vec<String> = t.vias.iter().map(|v| format!("{:#x} {:?} {:?}", v.id, v.protocolo, v.entrenado)).collect();
            s.push_str(&format!("conector {} {:?}: {}\n", t.numero, t.tipo, vias.join("; ")));
        }
        for (n, r) in &self.redes {
            s.push_str(&format!("concentrador del conector {}: {}\n", n, r.describir()));
        }
        for f in &self.firmware {
            s.push_str(&format!("el firmware dejó en la cabeza {}: {:?}\n", f.cabeza, f.puesta));
        }
        for e in &self.encendidos {
            s.push_str(&format!("conector {} en la cabeza {} por el codificador {}: {:?}\n", e.deseo.conector, e.cabeza, e.codificador, e.deseo.senal.modo));
        }
        if let Some(m) = &self.motor {
            s.push_str(&format!("{}\n", m.nucleo.describir()));
            for w in m.ventanas.values().filter(|w| w.puesta.is_some()) {
                s.push_str(&format!("{}\n", w.describir()));
            }
        }
        for n in &self.notas {
            s.push_str(&format!("nota: {}\n", n));
        }
        s
    }
}

impl Drop for Pantalla {
    fn drop(&mut self) {
        if self.c.rm.muerto() {
            return;
        }
        let r = &self.c.rm.b.r;
        for h in bits(self.cabezas) {
            r.cambiar32(if self.generacion() >= Generacion::Gb20x { 0x61_1ef0 } else { 0x61_1d80 } + h as usize * 4, 2, 0);
        }
    }
}
