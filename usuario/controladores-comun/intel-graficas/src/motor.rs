//! Los motores: copias, dibujo y cómputo. Hasta DG1 se les mandan los contextos
//! directamente (execlists); desde DG2, por el GuC. Hay un contexto del módulo
//! por motor y los de cada cliente, que se crean al usarlos, con un espacio de
//! direcciones para cada quien. Hay un solo trabajo en vuelo: el siguiente
//! espera a que acabe.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::mem;

use biblioteca as nv;
use controlador::espera;
use controlador::fallo::{Causa, Fallo};
use controlador::familias::video::{EstadoTrabajo, Motor, Perfil};
use controlador::pci::dma;
use nv::tiempo::monotonico;

use crate::candado_sfc;
use crate::cache;
use crate::chip::Chip;
use crate::computo::{self, Taller};
use crate::contexto::{self, Cuerpo, HWS_VALLA, Hilo, MI_BATCH_BUFFER_END, MI_NOOP, Molde, envolver};
use crate::gsc::Gsc;
use crate::gt::{Clase, GDRST, Gt, Topologia, Unidad};
use crate::guc::{Aviso, CCS_MODE, Cargado, Guc, RCU_MODE};
use crate::memoria::{Bufer, Gestor, PAGINA, Vista};
use crate::mmio::{Mmio, con_mascara, sin_mascara};
use crate::ppgtt::Espacio;
use crate::remedios::{self, Caso};
use crate::sombreadores::Cual;
use crate::uc::{Archivo, Imagen};

// Registros de un motor, desde su base.
pub(crate) const RING_TAIL: u32 = 0x30;
pub(crate) const RING_HEAD: u32 = 0x34;
const RING_HWS_PGA: u32 = 0x80;
const RING_HWSTAM: u32 = 0x98;
pub(crate) const RING_MI_MODE: u32 = 0x9c;
const RING_RESET_CTL: u32 = 0xd0;
const RING_ELSP: u32 = 0x230;
const RING_MODE: u32 = 0x29c;
const RING_SQ_CONTENIDO: u32 = 0x510;
const RING_EXECLIST_CONTROL: u32 = 0x550;

const STOP_RING: u32 = 1 << 8;
pub(crate) const MODE_IDLE: u32 = 1 << 9;
const GFX_RUN_LIST_ENABLE: u32 = 1 << 15;
const GFX_DISABLE_LEGACY_MODE: u32 = 1 << 3;
const RESET_PEDIDO: u32 = 1 << 0;
const RESET_LISTO: u32 = 1 << 1;
const RESET_CATASTROFE: u32 = 1 << 2;
const GRDOM_RCS: u32 = 1 << 1;
const GRDOM_BLT_GEN9: u32 = 1 << 3;
const GRDOM_BLT_GEN11: u32 = 1 << 2;
const L2_TIRAR: u32 = 0xb404;

const XY_COLOR_BLT: u32 = 2 << 29 | 0x50 << 22;
const XY_FAST_COPY_BLT: u32 = 2 << 29 | 0x42 << 22;
/// Desde DG2, en lugar de XY_COLOR_BLT.
const XY_FAST_COLOR_BLT: u32 = 2 << 29 | 0x44 << 22;
const BLT_ESCRIBIR_RGBA: u32 = 3 << 20;
const BLT_16: u32 = 1 << 24;
const BLT_32: u32 = 3 << 24;
const BLT_ROP_COLOR: u32 = 0xf0 << 16;

const LOTE: u64 = 64 * 1024;
/// Dónde van en el espacio de un cliente (bajo `INICIO_CLIENTE`) su lote y el
/// taller con el que el módulo dibuja por él.
const VA_LOTE: u64 = 16 << 20;
const VA_TALLER: u64 = 32 << 20;
const CLIENTES: u32 = 64;
const PLAZO_MODULO_US: u64 = 1_000_000;
pub(crate) const PLAZO_CLIENTE_US: u64 = 2_000_000;
/// Un trabajo que sigue en vuelo tras esto se da por colgado.
const COLGADO_NS: i64 = 5_000_000_000;
const RECORDADOS: usize = 256;
const ESPACIO_MODULO: u32 = 1;
/// Las gráficas gen 9 (GT3 y GT4) que traen un segundo VDBOX.
const DOS_VDBOX: [u16; 17] = [
    0x1923, 0x1926, 0x1927, 0x192a, 0x192b, 0x192d, 0x1932, 0x193a, 0x193b, 0x193d, 0x5923, 0x5926, 0x5927, 0x3ea5, 0x3ea6,
    0x3ea7, 0x3ea8,
];

/// Una superficie en el espacio del módulo.
#[derive(Clone, Copy)]
pub struct Superficie {
    pub va: u64,
    pub paso: u32,
    /// Bytes por píxel.
    pub bytes: u32,
    /// El formato, como lo cuentan los sombreadores, si es uno de los suyos.
    pub formato: Option<u32>,
    /// Está en la memoria propia de la tarjeta.
    pub propia: bool,
}

/// Un rectángulo que pasa por las unidades de cálculo.
#[derive(Clone, Copy)]
pub struct Componer {
    pub que: Composicion,
    pub destino: Superficie,
    /// (x, y, ancho, alto)
    pub hasta: (u32, u32, u32, u32),
    pub origen: Option<Superficie>,
    pub desde: (u32, u32, u32, u32),
    pub bilineal: bool,
}

#[derive(Clone, Copy)]
pub enum Composicion {
    /// Con un color en el formato del destino.
    Llenar([u32; 2]),
    /// Copia, y si hace falta escala o convierte.
    Copiar,
    /// Encima de lo que hay, con una opacidad de 0 a 1.
    Mezclar(f32),
}

pub(crate) struct Cliente {
    pub(crate) espacio: Espacio,
    /// Los contextos que ha usado, uno por motor.
    hilos: BTreeMap<Clase, Hilo>,
    lote: Bufer,
    vista_lote: Vista,
    pub(crate) taller: Option<Taller>,
    /// Por dirección.
    pub(crate) mapas: BTreeMap<u64, Mapa>,
}

#[derive(Clone, Copy)]
pub(crate) struct Mapa {
    bufer: u32,
    pub(crate) bytes: u64,
    pub(crate) escribir: bool,
}

#[derive(Clone, Copy)]
struct EnVuelo {
    trabajo: u64,
    cliente: Option<u32>,
    unidad: Unidad,
    /// El número de su contexto.
    contexto: u32,
    desde: i64,
}

/// A qué contexto va un trabajo: al de una clase (del módulo o de un cliente) o
/// a uno de los de video del módulo.
#[derive(Clone, Copy)]
enum Hacia {
    Clase(Clase),
    Video(usize),
}

/// Quién reparte los trabajos.
enum Envio {
    Execlists,
    Guc(Box<PorGuc>),
}

struct PorGuc {
    firmware: Cargado,
    huc: Option<Cargado>,
    principal: Guc,
    /// El del GT de video, si es aparte: autentica al HuC.
    medios: Option<Guc>,
    /// Quien carga el HuC en una DG2.
    gsc: Option<Gsc>,
}

/// Cómo se le dice a un trabajo que falló.
enum Averia {
    /// Se cuelga o hace algo que no puede: basta con quitar su contexto.
    Suya(Fallo),
    /// El que reparte ya no responde: hay que reiniciar el GT.
    DelGt(Fallo),
}

pub struct Copias {
    pub(crate) chip: Chip,
    /// Identificador y revisión PCI.
    aparato: (u16, u8),
    estado: Bufer,
    vista: Vista,
    espacio: Espacio,
    modulo: BTreeMap<Clase, Hilo>,
    /// Los contextos del módulo en los motores de video, uno por motor (puede
    /// haber varios de una clase).
    de_video: Vec<Hilo>,
    clientes: BTreeMap<u32, Cliente>,
    /// El motor que se usa de cada clase.
    unidades: BTreeMap<Clase, Unidad>,
    envio: Envio,
    /// El estado de un contexto ya usado de cada clase.
    moldes: BTreeMap<Clase, Vec<u32>>,
    /// Registros que un contexto de dibujo sin molde pone la primera vez.
    arreglos: Vec<(u32, u32)>,
    pub(crate) topologia: Topologia,
    potencia: u32,
    taller: Option<Taller>,
    /// El último trabajo mandado.
    ultimo: u64,
    en_vuelo: Option<EnVuelo>,
    fallidos: BTreeMap<u64, Fallo>,
    pegas: Vec<String>,
    /// La memoria propia, guardada mientras duerme.
    dormida: Vec<(Bufer, u64, u64)>,
}

impl Copias {
    /// `archivos`: el GuC y el HuC de esta gráfica, donde hacen falta.
    pub fn nuevo(
        mmio: &Mmio,
        chip: &Chip,
        gestor: &mut Gestor,
        aparato: (u16, u8),
        (guc, huc): (Option<Archivo>, Option<Archivo>),
    ) -> Result<Copias, Fallo> {
        let mut pegas = Vec::new();
        let envio = if chip.graficos < 1255 {
            Envio::Execlists
        } else {
            let (nombre, datos) =
                guc.ok_or_else(|| Fallo::nuevo(Causa::FaltaFirmware, "el GuC, que en esta gráfica reparte los trabajos"))?;
            let imagen = Imagen::leer(&nombre, datos)?;
            Envio::Guc(Box::new(PorGuc::nuevo(mmio, chip, gestor, aparato, imagen, huc, &mut pegas)?))
        };
        let estado = gestor.crear(mmio, PAGINA, true)?;
        let vista = Vista::nueva(&estado.memoria, PAGINA)?;
        let espacio = Espacio::nuevo(gestor)?;
        let gt = Gt::principal(mmio, chip);
        let (topologia, motores) = mmio.despierto(|| Ok((gt.topologia(), gt.motores(chip))))?;
        let mut unidades = BTreeMap::new();
        for u in motores.into_iter().filter(|u| matches!(u.clase, Clase::Dibujo | Clase::Copias | Clase::Computo)) {
            unidades.entry(u.clase).or_insert(u);
        }
        let mut c = Copias {
            chip: *chip,
            aparato,
            estado,
            vista,
            espacio,
            modulo: BTreeMap::new(),
            de_video: Vec::new(),
            clientes: BTreeMap::new(),
            unidades,
            envio,
            moldes: BTreeMap::new(),
            arreglos: Vec::new(),
            topologia,
            potencia: contexto::potencia(chip, &topologia),
            taller: None,
            ultimo: 0,
            en_vuelo: None,
            fallidos: BTreeMap::new(),
            pegas,
            dormida: Vec::new(),
        };
        match c.arrancar(mmio).and_then(|()| c.estrenar(mmio, gestor)) {
            Ok(()) => Ok(c),
            Err(f) => {
                // Lo reservado se suelta: nada puede quedar usándolo.
                let _ = c.parar(mmio);
                Err(f)
            }
        }
    }

    /// Un contexto del módulo en cada motor, con un trabajo vacío: comprueba que
    /// anda y deja un estado del que copiar los demás. Sin el de copias no hay
    /// nada; sin los otros, no se dibuja.
    fn estrenar(&mut self, mmio: &Mmio, gestor: &mut Gestor) -> Result<(), Fallo> {
        let clases: Vec<Clase> = self.unidades.keys().copied().collect();
        for clase in clases {
            if let Err(f) = self.estrenar_uno(mmio, gestor, clase) {
                if clase == Clase::Copias {
                    return Err(f);
                }
                self.pegas.push(format!("sin el motor {}: {f}", clase.nombre()));
                self.unidades.remove(&clase);
            }
        }
        if let Some(u) = self.unidad_calculo() {
            let taller = Taller::nuevo(mmio, gestor, &mut self.espacio, &self.chip, (u, &self.topologia), None, false);
            match taller {
                Ok(t) => self.taller = Some(t),
                Err(f) => self.pegas.push(format!("sin cálculo en la gráfica: {f}")),
            }
        }
        Ok(())
    }

    fn estrenar_uno(&mut self, mmio: &Mmio, gestor: &mut Gestor, clase: Clase) -> Result<(), Fallo> {
        self.asegurar_hilo(mmio, gestor, None, clase)?;
        let trabajo = self.enviar(mmio, None, clase, &[], &Cuerpo::Anillo(&[]))?;
        self.esperar(mmio, trabajo, PLAZO_MODULO_US)?;
        let Some(h) = self.modulo.get(&clase) else {
            return Ok(());
        };
        if let Some(molde) = self.molde_de(mmio, h)? {
            self.guardar_molde(clase, molde);
        }
        Ok(())
    }

    /// El estado que dejó un contexto, completo cuando el motor lo suelta.
    fn molde_de(&self, mmio: &Mmio, h: &Hilo) -> Result<Option<Vec<u32>>, Fallo> {
        let base = h.unidad.base;
        let suelto = || h.guardado() && mmio.leer(base + RING_MI_MODE) & MODE_IDLE != 0;
        let gt = gt_de(mmio, &self.chip, h.unidad.clase);
        if !gt.despierto(|| gt.con_motor(&h.unidad, || Ok(espera::hasta(50_000, suelto))))? {
            return Ok(None);
        }
        dma::recoger();
        Ok(Some(h.copiar_estado(&self.chip)))
    }

    fn guardar_molde(&mut self, clase: Clase, molde: Vec<u32>) {
        if let Envio::Guc(g) = &self.envio
            && let Some(guc) = g.de(&self.chip, clase)
        {
            guc.dorado(clase, &molde);
        }
        self.moldes.insert(clase, molde);
    }

    // --- Video --------------------------------------------------------------------------

    /// Los motores de video de esta gráfica que no apagaron los fusibles.
    pub(crate) fn motores_de_video(&self, mmio: &Mmio) -> Result<Vec<Unidad>, Fallo> {
        if self.chip.graficos < 1100 {
            let u = |clase, instancia, base| Unidad { clase, instancia, logica: instancia, base };
            let mut v = Vec::from([u(Clase::Video, 0, 0x1_2000), u(Clase::MejoraVideo, 0, 0x1_a000)]);
            if DOS_VDBOX.contains(&self.aparato.0) {
                v.push(u(Clase::Video, 1, 0x1_c000));
            }
            return Ok(v);
        }
        if let Envio::Guc(g) = &self.envio
            && g.de(&self.chip, Clase::Video).is_none_or(|x| !x.vivo())
        {
            return Err(Fallo::nuevo(Causa::Ausente, "el GuC del GT de video no está en marcha"));
        }
        let gt = gt_de(mmio, &self.chip, Clase::Video);
        let todos = gt.despierto(|| Ok(gt.motores(&self.chip)))?;
        Ok(todos.into_iter().filter(|u| matches!(u.clase, Clase::Video | Clase::MejoraVideo)).collect())
    }

    /// Pone un contexto del módulo en un motor de video, con un trabajo vacío
    /// que comprueba que anda, y devuelve cómo nombrarlo.
    pub(crate) fn abrir_video(&mut self, mmio: &Mmio, gestor: &mut Gestor, unidad: Unidad) -> Result<usize, Fallo> {
        if matches!(self.envio, Envio::Execlists) {
            self.habilitar_directo(mmio, unidad)?;
        }
        let numero = self.numero_libre();
        let raiz = self.espacio.raiz();
        let usado = self.moldes.get(&unidad.clase).map(Vec::as_slice);
        let molde = Molde { chip: &self.chip, raiz, espacio: ESPACIO_MODULO, potencia: self.potencia, usado };
        let h = Hilo::nuevo(mmio, gestor, unidad, numero, &molde)?;
        self.de_video.push(h);
        let n = self.de_video.len() - 1;
        let probado = self
            .enviar_a(mmio, None, Hacia::Video(n), &[], &Cuerpo::Anillo(&[]))
            .and_then(|t| self.esperar(mmio, t, PLAZO_MODULO_US))
            .and_then(|()| match self.de_video.get(n) {
                Some(h) if !self.moldes.contains_key(&unidad.clase) => self.molde_de(mmio, h),
                _ => Ok(None),
            });
        match probado {
            Ok(molde) => {
                if let Some(molde) = molde {
                    self.guardar_molde(unidad.clase, molde);
                }
                Ok(n)
            }
            Err(f) => {
                if let Some(h) = self.de_video.pop() {
                    self.retirar(mmio, gestor, h);
                }
                Err(f.en(&format!("el motor {} {}", unidad.clase.nombre(), unidad.instancia)))
            }
        }
    }

    /// Manda el lote en `va` del espacio del módulo a un motor de video y
    /// espera a que acabe.
    pub(crate) fn ejecutar_video(&mut self, mmio: &Mmio, n: usize, va: u64) -> Result<(), Fallo> {
        let trabajo = self.enviar_a(mmio, None, Hacia::Video(n), &[], &Cuerpo::Lote(va))?;
        self.esperar(mmio, trabajo, PLAZO_MODULO_US)
    }

    /// Deja sin contextos los motores de video.
    pub(crate) fn cerrar_video(&mut self, mmio: &Mmio, gestor: &mut Gestor) {
        let _ = self.desocupar(mmio, self.plazo());
        while let Some(h) = self.de_video.pop() {
            self.retirar(mmio, gestor, h);
        }
    }

    /// Quita un contexto que no tiene nada en vuelo.
    fn retirar(&mut self, mmio: &Mmio, gestor: &mut Gestor, h: Hilo) {
        match &mut self.envio {
            Envio::Guc(g) => {
                if h.registrado
                    && let Some(guc) = g.de_mut(&self.chip, h.unidad.clase)
                    && guc.quitar(mmio, h.numero).is_err()
                    && let Err(f) = self.reiniciar(mmio)
                {
                    self.pegas.push(format!("al quitar un contexto: {f}"));
                }
            }
            Envio::Execlists => {
                let base = h.unidad.base;
                let gt = gt_de(mmio, &self.chip, h.unidad.clase);
                let _ = gt.despierto(|| gt.con_motor(&h.unidad, || Ok(espera::hasta(10_000, || mmio.leer(base + RING_MI_MODE) & MODE_IDLE != 0))));
            }
        }
        h.soltar(mmio, gestor);
    }

    /// Un motor listo para recibir contextos directos, con sus arreglos.
    fn habilitar_directo(&self, mmio: &Mmio, u: Unidad) -> Result<(), Fallo> {
        let gt = Gt::principal(mmio, &self.chip);
        gt.despierto(|| {
            gt.con_motor(&u, || {
                let caso = Caso::nuevo(&self.chip, gt.version(&self.chip, self.aparato.1), false, self.aparato.0);
                remedios::al_motor(&gt, &caso, &u, u.clase == Clase::Dibujo);
                habilitar_anillo(mmio, &self.chip, u.base, self.estado.ggtt);
                Ok(())
            })
        })
    }

    fn numero_libre(&self) -> u32 {
        let clientes = self.clientes.values().flat_map(|c| c.hilos.values());
        let usados: Vec<u32> = self.modulo.values().chain(&self.de_video).chain(clientes).map(|h| h.numero).collect();
        (1..).find(|n| !usados.contains(n)).unwrap_or(1)
    }

    /// El motor que calcula: el de cómputo o, donde no lo hay, el de dibujo.
    pub(crate) fn unidad_calculo(&self) -> Option<Unidad> {
        self.unidades.get(&Clase::Computo).or_else(|| self.unidades.get(&Clase::Dibujo)).copied()
    }

    pub fn calcula(&self) -> bool {
        self.taller.is_some()
    }

    pub fn motores(&self) -> Vec<Motor> {
        let mut v = Vec::from([Motor::Copias]);
        if self.unidades.contains_key(&Clase::Dibujo) {
            v.push(Motor::Graficos);
        }
        if self.unidad_calculo().is_some() {
            v.push(Motor::Computo);
        }
        v
    }

    /// Lo que no salió bien desde la última vez.
    pub fn pegas(&mut self) -> Vec<String> {
        mem::take(&mut self.pegas)
    }

    pub fn describir(&self) -> String {
        let clases: Vec<&str> = self.unidades.keys().map(|c| c.nombre()).collect();
        let por = match &self.envio {
            Envio::Execlists => String::from("directos"),
            Envio::Guc(g) => {
                let (a, b, c) = g.firmware.imagen.version;
                let huc = match g.huc_listo() {
                    true => "HuC en marcha",
                    false if g.gsc.is_some() => "HuC por cargar",
                    false => "sin HuC",
                };
                format!("por el GuC {a}.{b}.{c}, de {} a {} MHz, {huc}", g.principal.frecuencia.minima, g.principal.frecuencia.maxima)
            }
        };
        format!("motores {}, {por}", clases.join(", "))
    }

    // --- El hardware --------------------------------------------------------------------

    /// Deja los motores listos y sin nada en marcha.
    fn arrancar(&mut self, mmio: &Mmio) -> Result<(), Fallo> {
        self.vista.poner_cero();
        dma::barrera();
        let (chip, aparato, pagina) = (self.chip, self.aparato, self.estado.ggtt);
        let gt = Gt::principal(mmio, &chip);
        match &mut self.envio {
            Envio::Execlists => {
                self.arreglos = mmio.despierto(|| {
                    let caso = Caso::nuevo(&chip, gt.version(&chip, aparato.1), false, aparato.0);
                    cache::pat(&gt, &chip);
                    cache::mocs(&gt, &chip);
                    remedios::al_gt(&gt, &caso);
                    for u in self.unidades.values().copied().chain(self.de_video.iter().map(|h| h.unidad)) {
                        gt.con_motor(&u, || {
                            remedios::al_motor(&gt, &caso, &u, u.clase == Clase::Dibujo);
                            habilitar_anillo(mmio, &chip, u.base, pagina);
                            Ok(())
                        })?;
                    }
                    Ok(remedios::al_contexto(&gt, &caso))
                })?;
            }
            Envio::Guc(g) => {
                let huc = g.huc.as_ref().filter(|_| g.medios.is_none());
                let pegas = arrancar_gt(&gt, &chip, aparato, pagina, &mut g.principal, &g.firmware, huc)?;
                self.pegas.extend(pegas.into_iter().map(|f| format!("{f}")));
                if let (Some(medios), Some(gt_medios)) = (&mut g.medios, Gt::de_medios(mmio, &chip)) {
                    // Sin él solo falta el video.
                    match arrancar_gt(&gt_medios, &chip, aparato, pagina, medios, &g.firmware, g.huc.as_ref()) {
                        Ok(pegas) => self.pegas.extend(pegas.into_iter().map(|f| format!("{f}"))),
                        Err(f) => self.pegas.push(format!("sin el GT de video: {f}")),
                    }
                }
                self.arreglos =
                    mmio.despierto(|| Ok(remedios::al_contexto(&gt, &Caso::nuevo(&chip, gt.version(&chip, aparato.1), false, aparato.0))))?;
                for (&clase, molde) in &self.moldes {
                    if let Some(guc) = g.de(&chip, clase) {
                        guc.dorado(clase, molde);
                    }
                }
            }
        }
        Ok(())
    }

    fn terminado(&self, trabajo: u64) -> bool {
        self.vista.leer32(HWS_VALLA) == trabajo as u32
    }

    /// Da por acabado lo que ya escribió su valla.
    fn recoger(&mut self) {
        if self.en_vuelo.is_some_and(|v| self.terminado(v.trabajo)) {
            dma::recoger();
            self.en_vuelo = None;
        }
    }

    fn fallar(&mut self, trabajo: u64, f: Fallo) {
        self.fallidos.insert(trabajo, f);
        while self.fallidos.len() > RECORDADOS {
            self.fallidos.pop_first();
        }
    }

    /// Lo que cuente el GuC que impida seguir con `contexto`.
    fn averia(envio: &mut Envio, chip: &Chip, clase: Clase, contexto: u32) -> Option<Averia> {
        let Envio::Guc(g) = envio else {
            return None;
        };
        let avisos = match g.de_mut(chip, clase)?.atender() {
            Ok(a) => a,
            Err(f) if f.causa == Causa::Protocolo => return Some(Averia::DelGt(f)),
            Err(f) => return Some(Averia::Suya(f)),
        };
        let mut peor = None;
        for a in avisos {
            match a {
                Aviso::SinMemoria { contexto: c } if c == contexto => {
                    return Some(Averia::Suya(Fallo::protocolo("tocó memoria que no tiene mapeada")));
                }
                Aviso::Reiniciado { contexto: c } if c == contexto => {
                    peor = Some(Averia::Suya(Fallo::protocolo("se colgó y el GuC reinició su motor")));
                }
                Aviso::MotorPerdido { clase, instancia, razon } => {
                    return Some(Averia::DelGt(Fallo::protocolo(format!(
                        "el GuC no pudo reiniciar el motor {instancia} de su clase {clase} (razón {razon:#x})"
                    ))));
                }
                Aviso::Caido { accion } => {
                    return Some(Averia::DelGt(Fallo::protocolo(format!("el GuC se cayó (aviso {accion:#x})"))));
                }
                _ => {}
            }
        }
        peor
    }

    /// Espera a lo que esté en vuelo; si no acaba, quita su contexto y ese
    /// trabajo falla.
    fn desocupar(&mut self, mmio: &Mmio, plazo_us: u64) -> Result<(), Fallo> {
        let Some(v) = self.en_vuelo else {
            return Ok(());
        };
        let mut averia = None;
        let chip = self.chip;
        let (vista, envio) = (&self.vista, &mut self.envio);
        espera::hasta(plazo_us, || {
            if vista.leer32(HWS_VALLA) == v.trabajo as u32 {
                return true;
            }
            averia = Copias::averia(envio, &chip, v.unidad.clase, v.contexto);
            averia.is_some()
        });
        if self.terminado(v.trabajo) {
            self.recoger();
            return Ok(());
        }
        let r = |d: u32| mmio.leer(v.unidad.base + d);
        let gt = gt_de(mmio, &chip, v.unidad.clase);
        let donde = gt
            .despierto(|| gt.con_motor(&v.unidad, || Ok((r(RING_HEAD), r(RING_TAIL)))))
            .map(|(h, t)| format!(" (cabeza {h:#x}, cola {t:#x})"))
            .unwrap_or_default();
        let que = format!("el trabajo {} del motor {}{donde}", v.trabajo, v.unidad.clase.nombre());
        let (f, entero) = match averia {
            Some(Averia::Suya(f)) => (f.en(&que), false),
            Some(Averia::DelGt(f)) => (f.en(&que), true),
            None => (Fallo::plazo(&que), false),
        };
        self.fallar(v.trabajo, f.clone());
        if entero || self.quitar_colgado(mmio, &v).is_err() {
            self.reiniciar(mmio)?;
        }
        self.en_vuelo = None;
        Err(f)
    }

    /// Deja sin estrenar el contexto de un trabajo colgado y su motor libre. Los
    /// demás contextos no pierden nada.
    fn quitar_colgado(&mut self, mmio: &Mmio, v: &EnVuelo) -> Result<(), Fallo> {
        match &mut self.envio {
            Envio::Guc(g) => {
                let guc = g.de_mut(&self.chip, v.unidad.clase).ok_or_else(|| Fallo::protocolo("sin el GuC de ese motor"))?;
                guc.quitar(mmio, v.contexto)?
            }
            Envio::Execlists => {
                let (chip, u) = (self.chip, v.unidad);
                let gt = Gt::principal(mmio, &chip);
                gt.despierto(|| {
                    reiniciar_motor(&gt, &chip, &u)?;
                    cache::mocs(&gt, &chip);
                    Ok(())
                })?;
                self.habilitar_directo(mmio, u)?;
            }
        }
        self.rearmar(|h| h.numero == v.contexto);
        Ok(())
    }

    /// Vuelve a dejar sin estrenar los contextos que diga `cuales`.
    fn rearmar(&mut self, cuales: impl Fn(&Hilo) -> bool) {
        let chip = self.chip;
        let raiz = self.espacio.raiz();
        let suyos = self.modulo.values_mut().chain(&mut self.de_video).map(|h| (raiz, ESPACIO_MODULO, h));
        let ajenos = self
            .clientes
            .iter_mut()
            .flat_map(|(&id, c)| {
                let r = c.espacio.raiz();
                c.hilos.values_mut().map(move |h| (r, ESPACIO_MODULO + id, h))
            });
        for (raiz, espacio, h) in suyos.chain(ajenos).filter(|(_, _, h)| cuales(h)) {
            let usado = self.moldes.get(&h.unidad.clase).map(Vec::as_slice);
            h.armar(&Molde { chip: &chip, raiz, espacio, potencia: self.potencia, usado });
        }
    }

    /// Crea, si falta, el contexto de alguien en un motor.
    fn asegurar_hilo(&mut self, mmio: &Mmio, gestor: &mut Gestor, cliente: Option<u32>, clase: Clase) -> Result<(), Fallo> {
        let unidad = *self.unidades.get(&clase).ok_or_else(|| Fallo::no_soportado(&format!("el motor {} en esta gráfica", clase.nombre())))?;
        let numero = self.numero_libre();
        let (espacio, hilos, id) = match cliente {
            None => (&self.espacio, &mut self.modulo, ESPACIO_MODULO),
            Some(c) => {
                let suyo = self.clientes.get_mut(&c).ok_or_else(|| sin_cliente(c))?;
                (&suyo.espacio, &mut suyo.hilos, ESPACIO_MODULO + c)
            }
        };
        if hilos.contains_key(&clase) {
            return Ok(());
        }
        let raiz = espacio.raiz();
        let usado = self.moldes.get(&clase).map(Vec::as_slice);
        let molde = Molde { chip: &self.chip, raiz, espacio: id, potencia: self.potencia, usado };
        let h = Hilo::nuevo(mmio, gestor, unidad, numero, &molde)?;
        hilos.insert(clase, h);
        Ok(())
    }

    /// Manda `cuerpo` en un contexto que ya existe.
    fn enviar(&mut self, mmio: &Mmio, cliente: Option<u32>, clase: Clase, registros: &[(u32, u32)], cuerpo: &Cuerpo) -> Result<u64, Fallo> {
        self.enviar_a(mmio, cliente, Hacia::Clase(clase), registros, cuerpo)
    }

    fn enviar_a(&mut self, mmio: &Mmio, cliente: Option<u32>, hacia: Hacia, registros: &[(u32, u32)], cuerpo: &Cuerpo) -> Result<u64, Fallo> {
        // Si lo anterior se colgó, quien lo mandó lo sabrá por su trabajo.
        let _ = self.desocupar(mmio, self.plazo());
        if self.en_vuelo.is_some() {
            return Err(Fallo::protocolo("los motores no se dejan reiniciar"));
        }
        let mut trabajo = self.ultimo + 1;
        if trabajo as u32 == 0 {
            trabajo += 1;
        }
        let chip = self.chip;
        let h = match hacia {
            Hacia::Video(n) => self.de_video.get_mut(n).ok_or_else(|| Fallo::protocolo("un motor de video que no se abrió"))?,
            Hacia::Clase(clase) => {
                let hilos = match cliente {
                    None => &mut self.modulo,
                    Some(c) => &mut self.clientes.get_mut(&c).ok_or_else(|| sin_cliente(c))?.hilos,
                };
                hilos.get_mut(&clase).ok_or_else(|| Fallo::no_soportado(&format!("el motor {} en esta gráfica", clase.nombre())))?
            }
        };
        let mut antes = Vec::new();
        if h.sin_arreglos && h.unidad.clase == Clase::Dibujo {
            antes.extend_from_slice(&self.arreglos);
        }
        antes.extend_from_slice(registros);
        h.anotar(&envolver(&chip, &h.unidad, self.estado.ggtt as u32, &antes, cuerpo, trabajo as u32))?;
        h.sin_arreglos = false;
        let (unidad, contexto, descriptor) = (h.unidad, h.numero, h.descriptor(&chip));
        let mandado = match &mut self.envio {
            Envio::Execlists => {
                let gt = Gt::principal(mmio, &chip);
                gt.despierto(|| gt.con_motor(&unidad, || lanzar_contexto(mmio, &chip, unidad.base, descriptor.0, descriptor.1)))
            }
            Envio::Guc(g) => {
                // Las escrituras combinadas salen antes de avisar.
                dma::barrera();
                match g.de_mut(&chip, unidad.clase) {
                    None => Err(Fallo::nuevo(Causa::Ausente, "el GuC del GT de video no está en marcha")),
                    Some(guc) if h.registrado => guc.programar(mmio, contexto),
                    Some(guc) => {
                        h.registrado = true;
                        guc.registrar(mmio, contexto, &unidad, descriptor)
                    }
                }
            }
        };
        self.ultimo = trabajo;
        if let Err(f) = mandado {
            // Lo que quedó en el anillo no se puede quitar: se empieza de cero.
            self.fallar(trabajo, f.clone());
            self.reiniciar(mmio)?;
            return Err(f);
        }
        self.en_vuelo = Some(EnVuelo { trabajo, cliente, unidad, contexto, desde: monotonico() });
        Ok(trabajo)
    }

    fn plazo(&self) -> u64 {
        if self.en_vuelo.is_some_and(|v| v.cliente.is_some()) { PLAZO_CLIENTE_US } else { PLAZO_MODULO_US }
    }

    // --- El espacio del módulo --------------------------------------------------------

    /// Los búferes del módulo se ven en su espacio en su dirección de la GGTT.
    pub fn mapear_modulo(&mut self, gestor: &mut Gestor, b: &Bufer) -> Result<(), Fallo> {
        self.espacio.mapear(gestor, b.ggtt, &b.paginas, b.en_lmem, true)
    }

    /// Quita del espacio del módulo un búfer suyo que se va a soltar.
    pub(crate) fn desmapear_modulo(&mut self, gestor: &mut Gestor, b: &Bufer) {
        self.espacio.desmapear(gestor, b.ggtt, b.bytes);
    }

    /// Quita un búfer que se va a soltar del espacio del módulo y de los de los
    /// clientes. Antes hay que `terminar`.
    pub fn olvidar(&mut self, gestor: &mut Gestor, id: u32, va: u64, bytes: u64) {
        self.espacio.desmapear(gestor, va, bytes);
        for c in self.clientes.values_mut() {
            let suyos: Vec<(u64, u64)> = c.mapas.iter().filter(|(_, m)| m.bufer == id).map(|(&d, m)| (d, m.bytes)).collect();
            for (d, largo) in suyos {
                c.espacio.desmapear(gestor, d, largo);
                c.mapas.remove(&d);
            }
        }
    }

    /// Llena el rectángulo (`x`, `y`, `ancho`, `alto`), ya recortado. El píxel es
    /// de 2 o 4 bytes.
    pub fn llenar(&mut self, mmio: &Mmio, s: Superficie, (x, y, ancho, alto): (u32, u32, u32, u32), color: u32) -> Result<u64, Fallo> {
        let (esquina, final_) = (y << 16 | x, (y + alto) << 16 | (x + ancho));
        let (bajo, alta) = (s.va as u32, (s.va >> 32) as u32);
        if self.chip.graficos < 1255 {
            let (profundidad, escribir) = if s.bytes == 2 { (BLT_16, 0) } else { (BLT_32, BLT_ESCRIBIR_RGBA) };
            let ordenes = [
                XY_COLOR_BLT | escribir | (7 - 2),
                profundidad | BLT_ROP_COLOR | s.paso,
                esquina,
                final_,
                bajo,
                alta,
                color,
                MI_NOOP,
            ];
            return self.enviar(mmio, None, Clase::Copias, &[], &Cuerpo::Anillo(&ordenes));
        }
        let profundidad = if s.bytes == 2 { 1 } else { 2 } << 19;
        let mocs = cache::mocs_sin_cache(&self.chip) << if self.chip.graficos >= 2000 { 24 } else { 22 };
        let mut ordenes = [0u32; 16];
        ordenes[..11].copy_from_slice(&[
            XY_FAST_COLOR_BLT | profundidad | (16 - 2),
            mocs | (s.paso - 1),
            esquina,
            final_,
            bajo,
            alta,
            u32::from(!s.propia) << 31,
            color,
            color,
            color,
            color,
        ]);
        self.enviar(mmio, None, Clase::Copias, &[], &Cuerpo::Anillo(&ordenes))
    }

    /// Copia `ancho`×`alto` de (`ox`, `oy`) del origen a (`x`, `y`) del destino.
    pub fn copiar(
        &mut self,
        mmio: &Mmio,
        destino: Superficie,
        (x, y, ancho, alto): (u32, u32, u32, u32),
        origen: Superficie,
        (ox, oy): (u32, u32),
    ) -> Result<u64, Fallo> {
        let profundidad = if destino.bytes == 2 { BLT_16 } else { BLT_32 };
        let mocs = if self.chip.graficos >= 2000 { cache::mocs_sin_cache(&self.chip) << 20 } else { 0 };
        let ordenes = [
            XY_FAST_COPY_BLT | (10 - 2),
            profundidad | mocs | destino.paso,
            y << 16 | x,
            (y + alto) << 16 | (x + ancho),
            destino.va as u32,
            (destino.va >> 32) as u32,
            oy << 16 | ox,
            mocs | origen.paso,
            origen.va as u32,
            (origen.va >> 32) as u32,
        ];
        self.enviar(mmio, None, Clase::Copias, &[], &Cuerpo::Anillo(&ordenes))
    }

    /// Lo que las copias no saben: mezclar, escalar, convertir y los píxeles de
    /// más de 4 bytes.
    pub fn componer(&mut self, mmio: &Mmio, c: &Componer) -> Result<u64, Fallo> {
        if c.destino.formato.is_none() || c.origen.is_some_and(|o| o.formato.is_none()) {
            return Err(Fallo::no_soportado("calcular con ese formato"));
        }
        let u = self.unidad_calculo().ok_or_else(sin_calculo)?;
        let _ = self.desocupar(mmio, self.plazo());
        let t = self.taller.as_mut().ok_or_else(sin_calculo)?;
        t.empezar();
        let parametros = t.parametros(&pedido(c))?;
        t.lanzar(Cual::Componer, parametros, (c.hasta.2.div_ceil(8), c.hasta.3.div_ceil(8), 1))?;
        let lote = t.cerrar()?;
        self.enviar(mmio, None, u.clase, &computo::registros(&self.chip, &u), &Cuerpo::Lote(lote))
    }

    // --- Clientes -----------------------------------------------------------------------

    pub fn abrir_cliente(&mut self, mmio: &Mmio, gestor: &mut Gestor) -> Result<u32, Fallo> {
        let id = (1..=CLIENTES)
            .find(|i| !self.clientes.contains_key(i))
            .ok_or_else(|| Fallo::nuevo(Causa::Lleno, format!("ya hay {CLIENTES} espacios abiertos")))?;
        let lote = gestor.crear(mmio, LOTE + PAGINA, true)?;
        let armado = Vista::nueva(&lote.memoria, LOTE).and_then(|v| Ok((v, Espacio::nuevo(gestor)?)));
        let (vista_lote, mut espacio) = match armado {
            Ok(x) => x,
            Err(f) => {
                gestor.soltar(mmio, lote);
                return Err(f);
            }
        };
        // La página de más es lo que el motor puede leer pasado el final.
        if let Err(f) = espacio.mapear(gestor, VA_LOTE, &lote.paginas, lote.en_lmem, self.chip.graficos >= 1100) {
            espacio.soltar(gestor);
            gestor.soltar(mmio, lote);
            return Err(f);
        }
        self.clientes.insert(id, Cliente { espacio, hilos: BTreeMap::new(), lote, vista_lote, taller: None, mapas: BTreeMap::new() });
        Ok(id)
    }

    pub fn cerrar_cliente(&mut self, mmio: &Mmio, gestor: &mut Gestor, id: u32) -> Result<(), Fallo> {
        if !self.clientes.contains_key(&id) {
            return Err(sin_cliente(id));
        }
        if self.en_vuelo.is_some_and(|v| v.cliente == Some(id)) {
            let _ = self.desocupar(mmio, PLAZO_CLIENTE_US);
        }
        let Some(c) = self.clientes.remove(&id) else {
            return Ok(());
        };
        let Cliente { espacio, hilos, lote, vista_lote, taller, .. } = c;
        let mut reiniciado = false;
        for h in hilos.into_values() {
            // Su contexto puede seguir cargado hasta que sale.
            match &mut self.envio {
                Envio::Guc(g) => {
                    // Si el GuC no lo suelta, solo un reinicio lo garantiza.
                    if h.registrado && !reiniciado && g.principal.quitar(mmio, h.numero).is_err() {
                        reiniciado = true;
                        self.reiniciar(mmio)?;
                    }
                }
                Envio::Execlists => {
                    let base = h.unidad.base;
                    let _ = mmio.despierto(|| Ok(espera::hasta(10_000, || mmio.leer(base + RING_MI_MODE) & MODE_IDLE != 0)));
                }
            }
            h.soltar(mmio, gestor);
        }
        drop(vista_lote);
        if let Some(t) = taller {
            t.soltar(mmio, gestor);
        }
        espacio.soltar(gestor);
        gestor.soltar(mmio, lote);
        Ok(())
    }

    pub fn mapear(&mut self, gestor: &mut Gestor, id: u32, bufer: u32, b: &Bufer, direccion: u64, escribir: bool) -> Result<(), Fallo> {
        let c = self.clientes.get_mut(&id).ok_or_else(|| sin_cliente(id))?;
        // Desde gen 11 fallan las entradas de solo lectura: ahí va con escritura.
        c.espacio.mapear(gestor, direccion, &b.paginas, b.en_lmem, escribir || self.chip.graficos >= 1100)?;
        c.mapas.insert(direccion, Mapa { bufer, bytes: b.bytes, escribir });
        Ok(())
    }

    pub fn desmapear(&mut self, mmio: &Mmio, gestor: &mut Gestor, id: u32, direccion: u64) -> Result<(), Fallo> {
        if self.en_vuelo.is_some_and(|v| v.cliente == Some(id)) {
            let _ = self.desocupar(mmio, PLAZO_CLIENTE_US);
        }
        let c = self.clientes.get_mut(&id).ok_or_else(|| sin_cliente(id))?;
        let m = c.mapas.remove(&direccion).ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("en {direccion:#x} no hay un búfer mapeado")))?;
        c.espacio.desmapear(gestor, direccion, m.bytes);
        Ok(())
    }

    /// Las órdenes del cliente van en un lote de su espacio, que el hardware
    /// trata como sin privilegio: no alcanza nada fuera de él.
    pub fn ordenar(&mut self, mmio: &Mmio, gestor: &mut Gestor, id: u32, motor: Motor, palabras: &[u32]) -> Result<u64, Fallo> {
        let clase = match motor {
            Motor::Copias => Clase::Copias,
            Motor::Graficos => Clase::Dibujo,
            Motor::Computo => self.unidad_calculo().ok_or_else(sin_calculo)?.clase,
        };
        let maximo = (LOTE / 4) as usize - 2;
        if palabras.is_empty() || palabras.len() > maximo {
            return Err(Fallo::nuevo(Causa::Argumento, format!("un lote de {} palabras; caben {maximo}", palabras.len())));
        }
        self.asegurar_hilo(mmio, gestor, Some(id), clase)?;
        // El lote anterior puede estar leyéndose.
        if self.en_vuelo.is_some_and(|v| v.cliente == Some(id)) {
            let _ = self.desocupar(mmio, PLAZO_CLIENTE_US);
        }
        let c = self.clientes.get(&id).ok_or_else(|| sin_cliente(id))?;
        for (i, &p) in palabras.iter().enumerate() {
            c.vista_lote.escribir32(i * 4, p);
        }
        c.vista_lote.escribir32(palabras.len() * 4, MI_BATCH_BUFFER_END);
        c.vista_lote.escribir32(palabras.len() * 4 + 4, MI_NOOP);
        self.enviar(mmio, Some(id), clase, &[], &Cuerpo::Lote(VA_LOTE))
    }

    pub(crate) fn cliente(&self, id: u32) -> Result<&Cliente, Fallo> {
        self.clientes.get(&id).ok_or_else(|| sin_cliente(id))
    }

    /// Deja libre y vacío el taller de un cliente, creándolo si falta.
    pub(crate) fn preparar_taller(&mut self, mmio: &Mmio, gestor: &mut Gestor, id: u32) -> Result<&mut Taller, Fallo> {
        let u = self.unidad_calculo().ok_or_else(sin_calculo)?;
        self.asegurar_hilo(mmio, gestor, Some(id), u.clase)?;
        let _ = self.desocupar(mmio, self.plazo());
        let (chip, topologia) = (self.chip, self.topologia);
        let c = self.clientes.get_mut(&id).ok_or_else(|| sin_cliente(id))?;
        let taller = match c.taller.take() {
            Some(t) => {
                t.poner_codigo();
                t
            }
            None => Taller::nuevo(mmio, gestor, &mut c.espacio, &chip, (u, &topologia), Some(VA_TALLER), true)?,
        };
        let t = c.taller.insert(taller);
        t.empezar();
        Ok(t)
    }

    pub(crate) fn taller_de(&mut self, id: u32) -> Result<&mut Taller, Fallo> {
        self.clientes.get_mut(&id).ok_or_else(|| sin_cliente(id))?.taller.as_mut().ok_or_else(sin_calculo)
    }

    /// Manda lo que se armó en el taller de un cliente.
    pub(crate) fn enviar_taller(&mut self, mmio: &Mmio, id: u32) -> Result<u64, Fallo> {
        let u = self.unidad_calculo().ok_or_else(sin_calculo)?;
        let c = self.clientes.get_mut(&id).ok_or_else(|| sin_cliente(id))?;
        let lote = c.taller.as_mut().ok_or_else(sin_calculo)?.cerrar()?;
        self.enviar(mmio, Some(id), u.clase, &computo::registros(&self.chip, &u), &Cuerpo::Lote(lote))
    }

    // --- Vallas, cuelgues y reinicio ----------------------------------------------------

    pub fn estado(&mut self, trabajo: u64) -> Result<EstadoTrabajo, Fallo> {
        if trabajo == 0 || trabajo > self.ultimo {
            return Err(Fallo::nuevo(Causa::Argumento, format!("el trabajo {trabajo} no se mandó")));
        }
        self.recoger();
        if let Some(f) = self.fallidos.get(&trabajo) {
            return Ok(EstadoTrabajo::Fallido(f.clone()));
        }
        Ok(if self.en_vuelo.is_some_and(|v| v.trabajo == trabajo) { EstadoTrabajo::EnCurso } else { EstadoTrabajo::Terminado })
    }

    pub fn esperar(&mut self, mmio: &Mmio, trabajo: u64, plazo_us: u64) -> Result<(), Fallo> {
        match self.estado(trabajo)? {
            EstadoTrabajo::Terminado => Ok(()),
            EstadoTrabajo::Fallido(f) => Err(f),
            EstadoTrabajo::EnCurso => self.desocupar(mmio, plazo_us),
        }
    }

    pub fn terminar(&mut self, mmio: &Mmio) -> Result<(), Fallo> {
        self.desocupar(mmio, self.plazo())
    }

    /// Si un trabajo lleva demasiado, lo da por colgado y libera su motor.
    pub fn vigilar(&mut self, mmio: &Mmio) -> Option<String> {
        self.recoger();
        let v = self.en_vuelo?;
        if monotonico().saturating_sub(v.desde) < COLGADO_NS {
            return None;
        }
        match self.desocupar(mmio, 0) {
            Ok(()) => None,
            Err(f) => Some(format!("un motor de la gráfica se colgó y se reinició: {f}")),
        }
    }

    /// Para los motores: ni ejecutan ni tocan memoria.
    pub fn parar(&mut self, mmio: &Mmio) -> Result<(), Fallo> {
        let chip = self.chip;
        match &mut self.envio {
            Envio::Execlists => mmio.despierto(|| {
                let mut salida = Ok(());
                let gt = Gt::principal(mmio, &chip);
                for u in self.unidades.values().copied().chain(self.de_video.iter().map(|h| h.unidad)) {
                    let r = reiniciar_motor(&gt, &chip, &u);
                    salida = salida.and(r);
                }
                // Lo que un motor suelto no suelta, lo suelta el GT entero.
                salida.or_else(|_| gt.reiniciar())
            }),
            Envio::Guc(g) => {
                g.principal.apagado();
                if let Some(m) = &mut g.medios {
                    m.apagado();
                }
                let mut salida = Ok(());
                for gt in [Some(Gt::principal(mmio, &chip)), Gt::de_medios(mmio, &chip)].into_iter().flatten() {
                    salida = salida.and(gt.despierto(|| gt.reiniciar()));
                }
                salida
            }
        }
    }

    /// Reinicia los motores enteros y deja los contextos sin estrenar. Lo que
    /// estaba en vuelo falla.
    pub fn reiniciar(&mut self, mmio: &Mmio) -> Result<(), Fallo> {
        self.recoger();
        self.parar(mmio)?;
        if let Some(v) = self.en_vuelo.take()
            && !self.fallidos.contains_key(&v.trabajo)
        {
            self.fallar(v.trabajo, Fallo::nuevo(Causa::Protocolo, "los motores se reiniciaron"));
        }
        self.rearmar(|_| true);
        self.arrancar(mmio)
    }

    // --- Frecuencia ---------------------------------------------------------------------

    /// Fija el perfil si la frecuencia la lleva el GuC. `None`: no la lleva.
    pub fn fijar_perfil(&mut self, mmio: &Mmio, perfil: Perfil) -> Option<Result<(), Fallo>> {
        let Envio::Guc(g) = &mut self.envio else {
            return None;
        };
        let principal = g.principal.fijar_perfil(mmio, perfil);
        let medios = g.medios.as_mut().filter(|m| m.vivo()).map_or(Ok(()), |m| m.fijar_perfil(mmio, perfil));
        Some(principal.and(medios))
    }

    // --- HuC ----------------------------------------------------------------------------

    /// Deja el HuC en marcha para los motores de video. En una DG2 lo carga
    /// ahora, que tarda; en las demás ya se cargó con el GuC.
    pub fn asegurar_huc(&mut self, mmio: &Mmio) -> Result<(), Fallo> {
        let Envio::Guc(g) = &self.envio else {
            return Err(Fallo::no_soportado("el HuC en esta gráfica"));
        };
        if g.huc_listo() {
            return Ok(());
        }
        match &g.gsc {
            Some(gsc) => gsc.cargar(mmio),
            None => Err(Fallo::nuevo(Causa::FaltaFirmware, "el HuC no se cargó al arrancar")),
        }
    }

    // --- Dormir -------------------------------------------------------------------------

    /// Antes de dormir: acaba lo pendiente, guarda la memoria propia y para.
    /// `bufers`: los que hay que conservar; los copia el motor, que es mucho más
    /// rápido leyendo su memoria que el procesador.
    pub fn dormir(&mut self, mmio: &Mmio, gestor: &mut Gestor, bufers: &[&Bufer]) -> Vec<Fallo> {
        let mut fallos = Vec::new();
        fallos.extend(self.terminar(mmio).err());
        let mut copiados = Vec::new();
        for &b in bufers.iter().filter(|b| b.en_lmem) {
            match self.guardar(mmio, gestor, b.ggtt, b.bytes) {
                Ok(()) => copiados.push(b),
                // Va con lo que lee el procesador.
                Err(f) => fallos.push(f.en(&format!("copiar {} bytes de la memoria de la tarjeta", b.bytes))),
            }
        }
        fallos.extend(gestor.guardar_propia(&copiados).err());
        if matches!(self.envio, Envio::Guc(_)) {
            fallos.extend(self.parar(mmio).err());
        }
        fallos
    }

    fn guardar(&mut self, mmio: &Mmio, gestor: &mut Gestor, va: u64, bytes: u64) -> Result<(), Fallo> {
        let copia = gestor.crear(mmio, bytes, false)?;
        let hecho = self.mapear_modulo(gestor, &copia).and_then(|()| {
            self.copiar_seguido(mmio, (copia.ggtt, false), (va, true), bytes).inspect_err(|_| self.espacio.desmapear(gestor, copia.ggtt, copia.bytes))
        });
        match hecho {
            Ok(()) => {
                self.dormida.push((copia, va, bytes));
                Ok(())
            }
            Err(f) => {
                gestor.soltar(mmio, copia);
                Err(f)
            }
        }
    }

    /// Copia memoria sin forma. Las direcciones van con si están en la memoria
    /// propia.
    fn copiar_seguido(&mut self, mmio: &Mmio, destino: (u64, bool), origen: (u64, bool), bytes: u64) -> Result<(), Fallo> {
        const LINEA: u64 = 4096;
        const LINEAS: u64 = 16384;
        let como = |(va, propia): (u64, bool), d: u64| Superficie { va: va + d, paso: LINEA as u32, bytes: 4, formato: None, propia };
        let mut d = 0;
        while d < bytes {
            let lineas = ((bytes - d).div_ceil(LINEA)).min(LINEAS);
            let zona = (0, 0, LINEA as u32 / 4, lineas as u32);
            let trabajo = self.copiar(mmio, como(destino, d), zona, como(origen, d), (0, 0))?;
            self.esperar(mmio, trabajo, PLAZO_CLIENTE_US)?;
            d += lineas * LINEA;
        }
        Ok(())
    }

    /// Tras dormir: la GGTT, la memoria propia y los motores.
    pub fn reanudar(&mut self, mmio: &Mmio, gestor: &mut Gestor) -> Result<(), Fallo> {
        gestor.devolver_propia()?;
        gestor.reponer(mmio, &self.estado);
        let clientes = self.clientes.values();
        for h in self.modulo.values().chain(&self.de_video).chain(clientes.flat_map(|c| c.hilos.values())) {
            h.reponer(mmio, gestor);
        }
        for c in self.clientes.values() {
            gestor.reponer(mmio, &c.lote);
        }
        for t in self.taller.iter().chain(self.clientes.values().filter_map(|c| c.taller.as_ref())) {
            gestor.reponer(mmio, &t.b);
        }
        if let Envio::Guc(g) = &self.envio {
            g.reponer(mmio, gestor);
        }
        let dormida = mem::take(&mut self.dormida);
        for (b, ..) in &dormida {
            gestor.reponer(mmio, b);
        }
        self.en_vuelo = None;
        let mut salida = self.reiniciar(mmio);
        for (b, va, bytes) in dormida {
            if salida.is_ok() {
                salida = self.copiar_seguido(mmio, (va, true), (b.ggtt, false), bytes);
            }
            self.espacio.desmapear(gestor, b.ggtt, b.bytes);
            gestor.soltar(mmio, b);
        }
        salida
    }
}

impl PorGuc {
    /// El GuC que reparte los motores de una clase: desde Meteor Lake los de
    /// video tienen el suyo.
    fn de(&self, chip: &Chip, clase: Clase) -> Option<&Guc> {
        if en_medios(chip, clase) { self.medios.as_ref() } else { Some(&self.principal) }
    }

    fn de_mut(&mut self, chip: &Chip, clase: Clase) -> Option<&mut Guc> {
        if en_medios(chip, clase) { self.medios.as_mut() } else { Some(&mut self.principal) }
    }

    fn nuevo(
        mmio: &Mmio,
        chip: &Chip,
        gestor: &mut Gestor,
        aparato: (u16, u8),
        imagen: Imagen,
        huc: Option<Archivo>,
        pegas: &mut Vec<String>,
    ) -> Result<PorGuc, Fallo> {
        let mut crear = |gt: Gt| {
            gt.despierto(|| {
                let v = gt.version(chip, aparato.1);
                Guc::nuevo(&gt, gestor, chip, v, aparato, &imagen)
            })
        };
        let principal = crear(Gt::principal(mmio, chip))?;
        let medios = match Gt::de_medios(mmio, chip).map(crear) {
            Some(Ok(g)) => Some(g),
            Some(Err(f)) => {
                pegas.push(format!("sin el GT de video: {f}"));
                None
            }
            None => None,
        };
        let firmware = Cargado::nuevo(mmio, gestor, imagen)?;
        let mut g = PorGuc { firmware, huc: None, principal, medios, gsc: None };
        // Sin HuC solo faltan algunas funciones de los motores de video.
        let puesto = match huc {
            None => Err(Fallo::nuevo(Causa::FaltaFirmware, "su archivo")),
            // En una DG2 su paquete solo lo entiende el GSC.
            Some((nombre, datos)) if chip.graficos < 1270 => Gsc::nuevo(mmio, gestor, &nombre, &datos).map(|x| g.gsc = Some(x)),
            Some((nombre, datos)) => {
                Imagen::leer(&nombre, datos).and_then(|i| Cargado::nuevo(mmio, gestor, i)).map(|x| g.huc = Some(x))
            }
        };
        if let Err(f) = puesto {
            pegas.push(format!("sin HuC: {f}"));
        }
        Ok(g)
    }

    fn huc_listo(&self) -> bool {
        self.principal.huc_listo || self.medios.as_ref().is_some_and(|m| m.huc_listo)
    }

    fn reponer(&self, mmio: &Mmio, gestor: &mut Gestor) {
        for c in [Some(&self.firmware), self.huc.as_ref()].into_iter().flatten() {
            gestor.reponer(mmio, &c.b);
        }
        for g in [Some(&self.principal), self.medios.as_ref()].into_iter().flatten() {
            g.reponer(mmio, gestor);
        }
        if let Some(g) = &self.gsc {
            g.reponer(mmio, gestor);
        }
    }
}

/// Reinicia un GT entero, lo prepara y echa a andar su GuC.
fn arrancar_gt(
    gt: &Gt,
    chip: &Chip,
    aparato: (u16, u8),
    pagina: u64,
    guc: &mut Guc,
    firmware: &Cargado,
    huc: Option<&Cargado>,
) -> Result<Vec<Fallo>, Fallo> {
    guc.apagado();
    gt.despierto(|| {
        gt.reiniciar()?;
        cache::pat(gt, chip);
        let v = gt.version(chip, aparato.1);
        let caso = Caso::nuevo(chip, v, gt.medios, aparato.0);
        if !gt.medios && v.numero == 2001 {
            // 16023588340: la L2 empieza vacía.
            gt.escribir(L2_TIRAR, 1);
            let _ = espera::hasta(1_000, || gt.leer(L2_TIRAR) & 1 == 0);
        }
        gt.selectores();
        remedios::al_gt(gt, &caso);
        let motores = gt.motores(chip);
        let computos = motores.iter().filter(|u| u.clase == Clase::Computo);
        let rodajas = computos.fold(0u32, |m, u| m | 1 << u.instancia);
        if rodajas != 0 {
            // Deja repartir también a los motores de cómputo.
            gt.escribir(RCU_MODE, con_mascara(1));
        }
        let mut guardados = Vec::with_capacity(motores.len());
        for u in motores {
            let suyos = gt.con_motor(&u, || {
                habilitar_anillo(gt.m, chip, u.base, pagina);
                Ok(remedios::al_motor(gt, &caso, &u, u.clase == Clase::Dibujo))
            })?;
            guardados.push((u, suyos));
        }
        cache::mocs(gt, chip);
        if rodajas.count_ones() > 1 {
            // Todas las rodajas de cómputo para el primer motor, que es el que
            // se usa: un cero en el campo de cada una que existe.
            let modo = (0..4).filter(|i| rodajas >> i & 1 != 0).fold(0xfffu32, |m, i| m & !(7 << (3 * i)));
            gt.escribir(CCS_MODE, 0xfff << 16 | modo);
        }
        guc.iniciar(gt.m, firmware, huc, guardados)
    })
}

fn grdom(chip: &Chip, u: &Unidad) -> u32 {
    let gen11 = chip.graficos >= 1100;
    match u.clase {
        Clase::Copias if gen11 => GRDOM_BLT_GEN11,
        Clase::Copias => GRDOM_BLT_GEN9,
        Clase::Video if gen11 => 1 << (5 + u.instancia),
        Clase::Video if u.instancia == 0 => 1 << 2,
        Clase::Video => 1 << 7,
        Clase::MejoraVideo if gen11 => 1 << (13 + u.instancia),
        Clase::MejoraVideo => 1 << 4,
        _ => GRDOM_RCS,
    }
}

/// Si los motores de esa clase van en el GT de video.
fn en_medios(chip: &Chip, clase: Clase) -> bool {
    chip.graficos >= 1270 && matches!(clase, Clase::Video | Clase::MejoraVideo)
}

/// El GT donde está un motor.
fn gt_de<'a>(mmio: &'a Mmio, chip: &Chip, clase: Clase) -> Gt<'a> {
    match Gt::de_medios(mmio, chip) {
        Some(gt) if en_medios(chip, clase) => gt,
        _ => Gt::principal(mmio, chip),
    }
}

/// El motor de `base` en modo execlists, con su página de estado.
pub(crate) fn habilitar_anillo(mmio: &Mmio, chip: &Chip, base: u32, pagina_ggtt: u64) {
    mmio.escribir(base + RING_HWSTAM, 0xffff_ffff);
    let modo = if chip.graficos >= 1100 { GFX_DISABLE_LEGACY_MODE } else { GFX_RUN_LIST_ENABLE };
    mmio.escribir(base + RING_MODE, con_mascara(modo));
    mmio.escribir(base + RING_MI_MODE, sin_mascara(STOP_RING));
    mmio.escribir(base + RING_HWS_PGA, pagina_ggtt as u32);
    mmio.asentar(base + RING_HWS_PGA);
}

/// Manda al motor de `base` el contexto cuyo descriptor es (`bajo`, `alto`).
/// Es el envío por execlists (hasta gen 12); desde DG2 lo hace el GuC.
pub(crate) fn lanzar_contexto(mmio: &Mmio, chip: &Chip, base: u32, bajo: u32, alto: u32) -> Result<(), Fallo> {
    // Las escrituras combinadas salen antes de avisar al motor.
    dma::barrera();
    mmio.despierto(|| {
        // Que el contexto anterior haya salido; si tarda, el motor lo desaloja.
        let _ = espera::hasta(10_000, || mmio.leer(base + RING_MI_MODE) & MODE_IDLE != 0);
        if chip.graficos >= 1100 {
            let sq = base + RING_SQ_CONTENIDO;
            mmio.escribir(sq + 8, 0);
            mmio.escribir(sq + 12, 0);
            mmio.escribir(sq, bajo);
            mmio.escribir(sq + 4, alto);
            mmio.escribir(base + RING_EXECLIST_CONTROL, 1);
        } else {
            for v in [0, 0, alto, bajo] {
                mmio.escribir(base + RING_ELSP, v);
            }
        }
        mmio.asentar(base + RING_MI_MODE);
        Ok(())
    })
}

/// Reinicia un motor por su dominio: deja de ejecutar y de tocar memoria. Hay
/// que estar despierto.
fn reiniciar_motor(gt: &Gt, chip: &Chip, u: &Unidad) -> Result<(), Fallo> {
    gt.con_motor(u, || {
        let ctl = u.base + RING_RESET_CTL;
        // Ante un fallo catastrófico se salta el pedido de listo.
        let (pedido, mascara, esperado) = if gt.leer(ctl) & RESET_CATASTROFE != 0 {
            (RESET_CATASTROFE, RESET_CATASTROFE, 0)
        } else {
            (RESET_PEDIDO, RESET_LISTO, RESET_LISTO)
        };
        gt.escribir(ctl, con_mascara(pedido));
        // Si no contesta se reinicia igual.
        let _ = gt.esperar("el motor listo para reiniciarse", ctl, mascara, esperado, 700);
        let fin = candado_sfc::con_candado(gt, chip, u, |ademas| {
            let dominios = grdom(chip, u) | ademas;
            gt.escribir(GDRST, dominios);
            gt.esperar(&format!("el reinicio del motor {}", u.clase.nombre()), GDRST, dominios, 0, 100_000).map(|_| ())
        });
        gt.escribir(ctl, sin_mascara(RESET_PEDIDO));
        fin
    })
}

/// Los parámetros del sombreador que compone, como los lee él.
pub(crate) fn pedido(c: &Componer) -> [u32; 24] {
    let nada = Superficie { va: 0, paso: 0, bytes: 4, formato: None, propia: false };
    let o = c.origen.unwrap_or(nada);
    let (que, color, alfa) = match c.que {
        Composicion::Llenar(color) => (0, color, 1.0f32),
        Composicion::Copiar => (1, [0; 2], 1.0),
        Composicion::Mezclar(alfa) => (2, [0; 2], alfa),
    };
    // Píxeles de origen por cada uno de destino.
    let escala = |desde: u32, hasta: u32| (desde as f32 / hasta.max(1) as f32).to_bits();
    let (x, y, ancho, alto) = c.hasta;
    let (ox, oy, oancho, oalto) = c.desde;
    let d = c.destino;
    [
        d.va as u32,
        (d.va >> 32) as u32,
        o.va as u32,
        (o.va >> 32) as u32,
        d.paso,
        o.paso,
        d.formato.unwrap_or(0),
        o.formato.unwrap_or(0),
        x,
        y,
        ancho,
        alto,
        ox,
        oy,
        oancho,
        oalto,
        escala(oancho, ancho),
        escala(oalto, alto),
        alfa.to_bits(),
        que,
        color[0],
        color[1],
        u32::from(c.bilineal),
        0,
    ]
}

pub(crate) fn sin_calculo() -> Fallo {
    Fallo::no_soportado("calcular en esta gráfica: no quedó ningún motor que lo haga")
}

fn sin_cliente(id: u32) -> Fallo {
    Fallo::nuevo(Causa::Argumento, format!("no hay un espacio {id}"))
}
