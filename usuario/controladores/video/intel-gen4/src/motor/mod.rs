//! Los motores de la gráfica: dibujo (RCS), copias (BCS, desde gen 6) y video
//! (VCS, desde G45).
//!
//! En gen 4 a 7 cada motor tiene un anillo de órdenes; en gen 8 cada espacio
//! tiene su contexto con su anillo y se le entrega al motor por su puerto de
//! envío (*execlists*). Todo trabajo es un lote aparte: el del módulo va en la
//! GGTT con privilegios, el de un cliente en su espacio propio y sin ellos.
//! Al final de cada uno el motor escribe su número, que es como se sabe que
//! terminó; si deja de avanzar, se reinicia y sus trabajos fallan.

mod ilk;
mod anillo;
mod contexto;
mod dibujo;
pub mod energia;
mod operaciones;
pub mod ordenes;
pub mod ppgtt;
mod reinicio;

use alloc::collections::{BTreeMap, VecDeque};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::tiempo::{Duracion, Instante};
use controlador::familias::video::tipos::{EstadoTrabajo, FIN_CLIENTE, INICIO_CLIENTE, Motor, Perfil};
use controlador::{Causa, Fallo, espera};

use crate::chip::{Chip, Plataforma};
use crate::memoria::{Bufers, PAGINA};
use crate::mmio::Mmio;
use anillo::Anillo;
use contexto::Contexto;
use energia::{Energia, poner, quitar};
pub(crate) use contexto::PALABRAS_DE_LOTE_PROPIO;
use ordenes::{Clase, FIN_DE_LOTE, NADA};
use ppgtt::Ppgtt;

/// Plazo para un trabajo que se espera y para que haya sitio en el anillo.
pub const PLAZO_US: u64 = 5_000_000;
/// Sin moverse este tiempo, el motor está colgado.
const SIN_AVANZAR: Duracion = Duracion::desde_ms(3_000);
/// Ni moviéndose puede tardar más que esto.
const TOPE_DE_TRABAJO: Duracion = Duracion::desde_ms(10_000);
/// Los trabajos fallidos que se recuerdan.
const FALLIDOS_MAXIMOS: usize = 1024;

/// Registros de un motor, desde su bloque.
const RING_COLA: usize = 0x30;
const RING_CABEZA: usize = 0x34;
const RING_COMIENZO: usize = 0x38;
const RING_CONTROL: usize = 0x3c;
const RING_ACTHD: usize = 0x74;
const RING_HWS: usize = 0x80;
const RING_HWSTAM: usize = 0x98;
const RING_MI_MODE: usize = 0x9c;
const RING_HWS_GEN6: usize = 0x2080;
const RING_MODO_GEN7: usize = 0x29c;
const PARAR_ANILLO: u32 = 1 << 8;
const ANILLO_VALIDO: u32 = 1;
const PPGTT_ENCENDIDA: u32 = 1 << 9;
const CON_EXECLISTS: u32 = 1 << 15;

/// Activan los espacios propios en gen 6 y 7.
const GAC_ECO_BITS: usize = 0x14090;
const GAB_CTL: usize = 0x24000;
const GAM_ECOCHK: usize = 0x4090;
const GFX_MODE: usize = 0x2520;
/// Gen 8: la tabla de tipos de caché de las páginas.
const PAT_BAJA: usize = 0x40e0;
const PAT_ALTA: usize = 0x40e4;
/// Gen 7 tiene las páginas de estado de cada motor aparte.
const HWS_RCS_GEN7: usize = 0x4080;
const HWS_BCS_GEN7: usize = 0x4280;
const HWS_VCS_GEN7: usize = 0x4180;

/// El bloque de cada motor.
const BASE_RCS: usize = 0x2000;
const BASE_VCS_GEN4: usize = 0x4000;
const BASE_VCS: usize = 0x12000;
const BASE_BCS: usize = 0x22000;
const BASE_VECS: usize = 0x1a000;

const BYTES_ANILLO: u32 = 64 * 1024;

/// El contexto del módulo.
pub const DEL_MODULO: u32 = 0;

struct Pendiente {
    trabajo: u64,
    marca: u32,
    contexto: u32,
    /// Dónde acaba en su anillo.
    cola: u32,
    enviado: Instante,
}

pub(crate) struct UnMotor {
    pub clase: Clase,
    pub base: usize,
    nombre: &'static str,
    /// En gen 4 a 7.
    anillo: Option<Anillo>,
    /// La página de estado del motor.
    estado: u64,
    estado_cpu: usize,
    ultima_marca: u32,
    pendientes: VecDeque<Pendiente>,
    avance: (u32, u32, Instante),
    /// El contexto que el motor tiene cargado.
    cargado: Option<u32>,
    reinicios: u32,
}

impl UnMotor {
    /// El número de 32 bits que hay en `d` bytes de la página de estado.
    fn leer(&self, d: usize) -> u32 {
        // SEGURIDAD: `d` es una constante múltiplo de 4 dentro de la página
        // propia, que el motor escribe.
        unsafe { core::ptr::read_volatile((self.estado_cpu + d) as *const u32) }
    }
}

/// Desplazamientos en la página de estado.
const MARCA: usize = 0x200;
const BORRADOR: usize = 0x300;

pub struct Motores {
    chip: Chip,
    pub energia: Energia,
    motores: Vec<UnMotor>,
    contextos: BTreeMap<u32, Contexto>,
    siguiente_contexto: u32,
    siguiente_trabajo: u64,
    fallidos: BTreeMap<u64, Fallo>,
    /// Búfer de paso para copias que se solapan.
    paso: Option<(u32, u64, u64)>,
    notas: Vec<String>,
    /// Qué búfer hay en cada dirección de cada cliente.
    mapas: BTreeMap<(u32, u64), u32>,
    /// En G45 el reinicio va por la configuración PCI: lo hace el controlador.
    falta_reinicio_pci: bool,
    /// Las hojas de estado de dibujo de cada contexto.
    hojas: BTreeMap<u32, dibujo::Hojas>,
    /// Lo mapeado en el espacio de dibujo del módulo: dirección → búfer y
    /// largo.
    internos: BTreeMap<u64, (u32, u64)>,
    /// Ironlake: la imagen de energía y la de contexto que pide su RC6.
    rc6_ilk: Option<(u64, u64)>,
}

fn hardware(texto: String) -> Fallo {
    Fallo::nuevo(Causa::Sistema(biblioteca::Error::Hardware), texto)
}

/// `a` ya pasó `b`, contando que dan la vuelta.
fn alcanzado(a: u32, b: u32) -> bool {
    a.wrapping_sub(b) as i32 >= 0
}

impl Motores {
    pub fn abrir(chip: Chip, regs: &Mmio, bufers: &mut Bufers, notas_arranque: &mut Vec<String>) -> Result<Motores, Fallo> {
        let mut notas = Vec::new();
        let energia = Energia::abrir(&chip, regs, &mut notas);
        let mut lista: Vec<(Clase, usize, &'static str)> = alloc::vec![(Clase::Dibujo, BASE_RCS, "dibujo")];
        if chip.generacion() >= 6 {
            lista.push((Clase::Copias, BASE_BCS, "copias"));
            lista.push((Clase::Video, BASE_VCS, "video"));
        } else if chip.plataforma != Plataforma::I965 {
            lista.push((Clase::Video, BASE_VCS_GEN4, "video"));
        }
        let mut motores = Vec::new();
        for (clase, base, nombre) in lista {
            let (estado_bufer, estado) = bufers.interno(regs, PAGINA)?;
            let estado_cpu = bufers.dar_mut(estado_bufer)?.cpu()?;
            let anillo = if chip.generacion() < 8 { Some(Anillo::nuevo(regs, bufers, BYTES_ANILLO)?) } else { None };
            motores.push(UnMotor {
                clase,
                base,
                nombre,
                anillo,
                estado,
                estado_cpu,
                ultima_marca: 0,
                pendientes: VecDeque::new(),
                avance: (0, 0, Instante::ahora()),
                cargado: None,
                reinicios: 0,
            });
        }
        let mut m = Motores {
            chip,
            energia,
            motores,
            contextos: BTreeMap::new(),
            siguiente_contexto: 1,
            siguiente_trabajo: 1,
            fallidos: BTreeMap::new(),
            paso: None,
            notas,
            mapas: BTreeMap::new(),
            falta_reinicio_pci: false,
            hojas: BTreeMap::new(),
            internos: BTreeMap::new(),
            rc6_ilk: None,
        };
        m.preparar(regs)?;
        // El contexto del módulo: en gen 8 hace falta uno para cada motor, y
        // en gen 6 y 7 sirve para dejar a salvo el de un cliente que se cierra.
        let propio = Contexto::del_modulo(&m.chip, regs, bufers)?;
        m.contextos.insert(DEL_MODULO, propio);
        let bases = m.bases();
        m.energia.activar(regs, &bases)?;
        if let Err(f) = m.abrir_rc6_ilk(regs, bufers) {
            m.notas.push(format!("FALLO al encender RC6: {}", f));
        }
        notas_arranque.append(&mut m.notas.clone());
        Ok(m)
    }

    fn bases(&self) -> Vec<usize> {
        self.motores.iter().map(|m| m.base).collect()
    }

    /// Pone en marcha los motores, desde cero o tras un sueño.
    fn preparar(&mut self, regs: &Mmio) -> Result<(), Fallo> {
        self.energia.tomar(regs)?;
        let r = self.preparar_despierto(regs);
        self.energia.dejar(regs);
        r
    }

    fn preparar_despierto(&mut self, regs: &Mmio) -> Result<(), Fallo> {
        match self.chip.generacion() {
            6 => {
                self.energia.escribir(regs, GAC_ECO_BITS, regs.gt_leer(GAC_ECO_BITS) | 1 << 13 | 3 << 8);
                self.energia.escribir(regs, GAB_CTL, regs.gt_leer(GAB_CTL) | 1 << 8);
                self.energia.escribir(regs, GAM_ECOCHK, regs.gt_leer(GAM_ECOCHK) | 1 << 10 | 3 << 3);
                self.energia.escribir(regs, GFX_MODE, poner(PPGTT_ENCENDIDA));
            }
            7 => {
                self.energia.escribir(regs, GAC_ECO_BITS, regs.gt_leer(GAC_ECO_BITS) | 3 << 8);
                let mut v = regs.gt_leer(GAM_ECOCHK);
                if self.chip.plataforma == Plataforma::Haswell {
                    v |= 3 << 3;
                } else {
                    v = (v | 1 << 3) & !(1 << 4);
                }
                self.energia.escribir(regs, GAM_ECOCHK, v);
            }
            8 => {
                // Los tipos de caché de las entradas de página: el 3, que es
                // el que se usa, queda sin caché.
                let (baja, alta) = if self.chip.plataforma == Plataforma::Cherryview {
                    (0x0000_0040, 0x4040_4040)
                } else {
                    (0x000a_0907, 0x3b2b_1b0b)
                };
                self.energia.escribir(regs, PAT_BAJA, baja);
                self.energia.escribir(regs, PAT_ALTA, alta);
            }
            _ => {}
        }
        for i in 0..self.motores.len() {
            self.preparar_motor(regs, i)?;
        }
        Ok(())
    }

    fn preparar_motor(&mut self, regs: &Mmio, i: usize) -> Result<(), Fallo> {
        let generacion = self.chip.generacion();
        let Some(m) = self.motores.get_mut(i) else { return Ok(()) };
        let base = m.base;
        m.cargado = None;
        m.avance = (0, 0, Instante::ahora());
        let w = |r, v| self.energia.escribir(regs, r, v);
        if generacion >= 8 {
            w(base + RING_HWSTAM, !0);
            w(base + RING_MODO_GEN7, poner(CON_EXECLISTS));
            w(base + RING_MI_MODE, quitar(PARAR_ANILLO));
            w(base + RING_HWS, m.estado as u32);
            let _ = regs.gt_leer(base + RING_HWS);
            return Ok(());
        }
        let Some(a) = m.anillo.as_mut() else { return Ok(()) };
        // Parado y vacío antes de programarlo.
        w(base + RING_MI_MODE, poner(PARAR_ANILLO));
        w(base + RING_CABEZA, regs.gt_leer(base + RING_COLA));
        w(base + RING_CONTROL, 0);
        w(base + RING_CABEZA, 0);
        w(base + RING_COLA, 0);
        a.vaciar();
        let hws = match (generacion, m.clase) {
            (7, Clase::Dibujo) => HWS_RCS_GEN7,
            (7, Clase::Copias) => HWS_BCS_GEN7,
            (7, Clase::Video) => HWS_VCS_GEN7,
            (6, _) => base + RING_HWS_GEN6,
            (_, Clase::Dibujo) => 0x2080,
            _ => base + RING_HWS,
        };
        w(hws, m.estado as u32);
        w(base + RING_HWSTAM, !0);
        if generacion == 7 {
            w(base + RING_MODO_GEN7, poner(PPGTT_ENCENDIDA));
        }
        w(base + RING_COMIENZO, a.direccion as u32);
        w(base + RING_CONTROL, (a.bytes - PAGINA as u32) | ANILLO_VALIDO);
        espera::bits("anillo en marcha", 5_000, ANILLO_VALIDO, ANILLO_VALIDO, || regs.gt_leer(base + RING_CONTROL))?;
        w(base + RING_MI_MODE, quitar(PARAR_ANILLO));
        Ok(())
    }

    fn indice(&self, clase: Clase) -> Result<usize, Fallo> {
        self.motores
            .iter()
            .position(|m| m.clase == clase)
            .ok_or_else(|| Fallo::no_soportado(&format!("el motor de {:?} en esta gráfica", clase)))
    }

    /// El motor de copia; sin él (gen 4 y 5) las copias van por el de dibujo.
    pub(crate) fn indice_copias(&self) -> Result<usize, Fallo> {
        self.indice(Clase::Copias).or_else(|_| self.indice(Clase::Dibujo))
    }

    pub(crate) fn indice_video(&self) -> Result<usize, Fallo> {
        self.indice(Clase::Video)
    }

    /// Ocho bytes de la GGTT que el motor `i` puede escribir.
    pub(crate) fn borrador(&self, i: usize) -> Result<u64, Fallo> {
        let m = self.motores.get(i).ok_or_else(|| Fallo::protocolo(format!("no hay motor {}", i)))?;
        Ok(m.estado + BORRADOR as u64)
    }

    /// Un trabajo del módulo en el motor `i`.
    pub(crate) fn enviar_propio(
        &mut self,
        regs: &Mmio,
        bufers: &mut Bufers,
        i: usize,
        ordenes_del_lote: &[u32],
    ) -> Result<u64, Fallo> {
        self.enviar(regs, bufers, i, DEL_MODULO, ordenes_del_lote)
    }

    /// Los espacios propios existen desde gen 6.
    pub fn admite_clientes(&self) -> bool {
        self.chip.generacion() >= 6
    }

    // --- Envío ----------------------------------------------------------------------------

    /// Manda `trabajo` (las órdenes del lote, sin el fin) al motor `i` con el
    /// contexto `contexto` y da su número.
    pub(crate) fn enviar(
        &mut self,
        regs: &Mmio,
        bufers: &mut Bufers,
        i: usize,
        contexto: u32,
        ordenes_del_lote: &[u32],
    ) -> Result<u64, Fallo> {
        self.energia.tomar(regs)?;
        let r = self.enviar_despierto(regs, bufers, i, contexto, ordenes_del_lote);
        self.energia.dejar(regs);
        r
    }

    fn enviar_despierto(
        &mut self,
        regs: &Mmio,
        bufers: &mut Bufers,
        i: usize,
        contexto: u32,
        ordenes_del_lote: &[u32],
    ) -> Result<u64, Fallo> {
        self.recoger();
        if self.falta_reinicio_pci {
            return Err(hardware(String::from("un motor está colgado y todavía no se reinició")));
        }
        let generacion = self.chip.generacion();
        let haswell = self.chip.plataforma == Plataforma::Haswell;
        let cliente = contexto != DEL_MODULO;
        let (clase, base, estado) = match self.motores.get(i) {
            Some(m) => (m.clase, m.base, m.estado),
            None => return Err(Fallo::protocolo(format!("no hay motor {}", i))),
        };

        // El lote: se copia en el primer hueco libre de los del contexto.
        let hueco = self.hueco(contexto)?;
        if let Some(t) = hueco.ocupado {
            self.esperar_hueco(regs, t)?;
        }
        let mut lote = Vec::with_capacity(ordenes_del_lote.len() + 2);
        lote.extend_from_slice(ordenes_del_lote);
        lote.push(FIN_DE_LOTE);
        if lote.len() % 2 != 0 {
            lote.push(NADA);
        }
        let direccion_lote = self.copiar_lote(contexto, hueco.indice, &lote)?;

        let marca = self.motores.get(i).map_or(0, |m| m.ultima_marca).wrapping_add(1);

        // En execlists se envía de a uno: con una lista pendiente de entrar,
        // otra queda sin definir (PRM de Broadwell, «Execlists»).
        if generacion >= 8
            && let Some(t) = self.motores.get(i).and_then(|m| m.pendientes.back()).map(|p| p.trabajo)
        {
            self.esperar(regs, t, PLAZO_US)?;
        }

        let borrador = estado + BORRADOR as u64;
        let mut r = Vec::with_capacity(96);
        ordenes::invalidar(&mut r, clase, generacion, self.chip.plataforma != Plataforma::I965, borrador);
        if generacion == 6 || generacion == 7 {
            // También el del módulo: así ningún motor queda apuntando al
            // espacio de un cliente que ya se cerró.
            self.cargar_espacio(&mut r, contexto, base, borrador)?;
            ordenes::invalidar(&mut r, clase, generacion, true, borrador);
            if clase == Clase::Dibujo {
                self.cambiar_contexto(regs, bufers, &mut r, i, contexto)?;
            }
        }
        if clase == Clase::Dibujo && generacion >= 7 {
            ordenes::preparar_3d(&mut r, self.chip.plataforma, borrador);
        }
        ordenes::saltar(&mut r, generacion, haswell, direccion_lote, cliente);
        ordenes::marcar(&mut r, clase, generacion, borrador, estado + MARCA as u64, marca);

        let cola = if generacion >= 8 {
            self.enviar_execlist(regs, bufers, i, contexto, &r)?
        } else {
            self.enviar_anillo(regs, i, &r)?
        };

        let trabajo = self.siguiente_trabajo;
        self.siguiente_trabajo += 1;
        if let Some(m) = self.motores.get_mut(i) {
            m.ultima_marca = marca;
            m.cargado = Some(contexto);
            if m.pendientes.is_empty() {
                m.avance = (0, 0, Instante::ahora());
            }
            m.pendientes.push_back(Pendiente { trabajo, marca, contexto, cola, enviado: Instante::ahora() });
        }
        self.ocupar_hueco(contexto, hueco.indice, trabajo)?;
        self.energia.trabajando(regs, true);
        Ok(trabajo)
    }

    /// Espera al trabajo que ocupa un hueco de lote. Uno que se perdió por un
    /// cuelgue ya no lo usa: su error no impide volver a mandar (E-371).
    fn esperar_hueco(&mut self, regs: &Mmio, trabajo: u64) -> Result<(), Fallo> {
        match self.esperar(regs, trabajo, PLAZO_US) {
            Err(f) if self.pendiente(trabajo) => Err(f),
            _ => Ok(()),
        }
    }

    /// Espera a que quepan `palabras` en un anillo.
    fn esperar_sitio(&mut self, regs: &Mmio, i: usize, contexto: u32, palabras: usize) -> Result<(), Fallo> {
        let desde = Instante::ahora();
        loop {
            self.recoger();
            let cabe = if self.chip.generacion() >= 8 {
                self.anillo_de_contexto(i, contexto)?.cabe(palabras)
            } else {
                self.motores.get(i).and_then(|m| m.anillo.as_ref()).is_some_and(|a| a.cabe(palabras))
            };
            if cabe {
                return Ok(());
            }
            self.vigilar_motores(regs);
            if desde.transcurrido() > Duracion::desde_ms(PLAZO_US / 1000) {
                return Err(Fallo::plazo("sitio en el anillo de órdenes"));
            }
            espera::pausa_us(50);
        }
    }

    fn enviar_anillo(&mut self, regs: &Mmio, i: usize, r: &[u32]) -> Result<u32, Fallo> {
        self.esperar_sitio(regs, i, DEL_MODULO, r.len())?;
        let Some(m) = self.motores.get_mut(i) else { return Err(Fallo::protocolo(format!("no hay motor {}", i))) };
        let base = m.base;
        let a = m.anillo.as_mut().ok_or_else(|| Fallo::protocolo(String::from("el motor no tiene anillo")))?;
        a.escribir(r);
        let cola = a.cola;
        self.energia.escribir(regs, base + RING_COLA, cola);
        Ok(cola)
    }

    /// Recoge los trabajos que ya terminaron.
    pub fn recoger(&mut self) {
        for m in &mut self.motores {
            let marca = m.leer(MARCA);
            while let Some(p) = m.pendientes.front() {
                if !alcanzado(marca, p.marca) {
                    break;
                }
                let (contexto, cola, clase) = (p.contexto, p.cola, m.clase);
                m.pendientes.pop_front();
                if let Some(a) = m.anillo.as_mut() {
                    a.leido = cola;
                }
                if let Some(c) = self.contextos.get_mut(&contexto) {
                    c.hecho(clase, cola);
                }
            }
        }
    }

    fn pendiente(&self, trabajo: u64) -> bool {
        self.motores.iter().any(|m| m.pendientes.iter().any(|p| p.trabajo == trabajo))
    }

    pub fn estado(&mut self, trabajo: u64) -> Result<EstadoTrabajo, Fallo> {
        if trabajo == 0 || trabajo >= self.siguiente_trabajo {
            return Err(Fallo::nuevo(Causa::Argumento, format!("no hay trabajo {}", trabajo)));
        }
        self.recoger();
        Ok(match self.fallidos.get(&trabajo) {
            Some(f) => EstadoTrabajo::Fallido(f.clone()),
            None if self.pendiente(trabajo) => EstadoTrabajo::EnCurso,
            None => EstadoTrabajo::Terminado,
        })
    }

    /// Espera un trabajo. Si vence el plazo y su motor está colgado, lo
    /// reinicia y el trabajo falla.
    pub fn esperar(&mut self, regs: &Mmio, trabajo: u64, plazo_us: u64) -> Result<(), Fallo> {
        let desde = Instante::ahora();
        let mut vuelta = 0u32;
        loop {
            match self.estado(trabajo)? {
                EstadoTrabajo::Terminado => return Ok(()),
                EstadoTrabajo::Fallido(f) => return Err(f),
                EstadoTrabajo::EnCurso => {}
            }
            vuelta = vuelta.wrapping_add(1);
            if vuelta % 64 == 0 {
                self.vigilar_motores(regs);
            }
            if desde.transcurrido() > Duracion::desde_ms(plazo_us / 1000) {
                self.vigilar_motores(regs);
                return match self.estado(trabajo)? {
                    EstadoTrabajo::Terminado => Ok(()),
                    EstadoTrabajo::Fallido(f) => Err(f),
                    EstadoTrabajo::EnCurso => Err(Fallo::plazo(&format!("el fin del trabajo {}", trabajo))),
                };
            }
            // Los primeros instantes, sin ceder el procesador.
            if vuelta > 200 {
                espera::pausa_us(20);
            }
        }
    }

    /// Espera todo lo mandado.
    pub fn terminar(&mut self, regs: &Mmio) -> Result<(), Fallo> {
        let ultimos: Vec<u64> = self.motores.iter().filter_map(|m| m.pendientes.back().map(|p| p.trabajo)).collect();
        for t in ultimos {
            self.esperar(regs, t, PLAZO_US)?;
        }
        Ok(())
    }

    fn fallar(&mut self, i: usize, causa: &str) {
        let Some(m) = self.motores.get_mut(i) else { return };
        let nombre = m.nombre;
        while let Some(p) = m.pendientes.pop_front() {
            self.fallidos.insert(p.trabajo, hardware(format!("el trabajo {} se perdió: {} ({})", p.trabajo, causa, nombre)));
        }
        while self.fallidos.len() > FALLIDOS_MAXIMOS {
            self.fallidos.pop_first();
        }
    }

    /// Detecta motores colgados y los reinicia. Da lo que hizo.
    pub fn vigilar_motores(&mut self, regs: &Mmio) -> Vec<String> {
        self.recoger();
        let mut hechos = Vec::new();
        let ocupados = self.motores.iter().any(|m| !m.pendientes.is_empty());
        if !ocupados {
            self.energia.trabajando(regs, false);
            return hechos;
        }
        let Ok(_d) = self.energia.despertar(regs) else { return hechos };
        let mut colgados = Vec::new();
        for (i, m) in self.motores.iter_mut().enumerate() {
            let Some(primero) = m.pendientes.front() else { continue };
            let donde = (regs.gt_leer(m.base + RING_ACTHD), regs.gt_leer(m.base + RING_CABEZA));
            let viejo = primero.enviado.transcurrido() > TOPE_DE_TRABAJO;
            if (m.avance.0, m.avance.1) != donde {
                m.avance = (donde.0, donde.1, Instante::ahora());
            }
            if viejo || m.avance.2.transcurrido() > SIN_AVANZAR {
                colgados.push((i, m.nombre, donde));
            }
        }
        drop(_d);
        for (i, nombre, (acthd, cabeza)) in colgados {
            let diagnostico = self.diagnostico(regs, i);
            let mut texto =
                format!("el motor de {} dejó de avanzar (ACTHD {:#010x}, cabeza {:#010x}); {}", nombre, acthd, cabeza, diagnostico);
            match self.reiniciar_motor(regs, i) {
                Ok(()) => texto.push_str("; reiniciado"),
                Err(f) => texto.push_str(&format!("; y no se pudo reiniciar: {}", f)),
            }
            hechos.push(texto);
        }
        hechos
    }

    // --- Clientes -------------------------------------------------------------------------

    fn cliente(&mut self, id: u32) -> Result<&mut Contexto, Fallo> {
        self.contextos
            .get_mut(&id)
            .filter(|_| id != DEL_MODULO)
            .ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("no hay cliente {}", id)))
    }

    pub fn abrir_cliente(&mut self, regs: &Mmio, bufers: &mut Bufers) -> Result<u32, Fallo> {
        if !self.admite_clientes() {
            return Err(Fallo::no_soportado("los trabajos de los programas: sin espacio propio no se pueden aislar"));
        }
        let id = self.siguiente_contexto;
        let c = Contexto::de_cliente(&self.chip, regs, bufers, id)?;
        self.siguiente_contexto = id.checked_add(1).ok_or_else(|| Fallo::nuevo(Causa::Lleno, "se acabaron los clientes"))?;
        self.contextos.insert(id, c);
        Ok(id)
    }

    pub fn cerrar_cliente(&mut self, regs: &Mmio, bufers: &mut Bufers, id: u32) -> Result<(), Fallo> {
        self.cliente(id)?;
        let suyos: Vec<u64> = self
            .motores
            .iter()
            .filter_map(|m| m.pendientes.iter().rev().find(|p| p.contexto == id).map(|p| p.trabajo))
            .collect();
        for t in suyos {
            // Si falla, el motor ya se reinició y el trabajo quedó anulado.
            let _ = self.esperar(regs, t, PLAZO_US);
        }
        // El motor que todavía tenga cargado su contexto lo guardaría en
        // memoria ya suelta: se le carga antes el del módulo.
        for i in 0..self.motores.len() {
            if self.motores.get(i).is_some_and(|m| m.cargado == Some(id)) {
                let t = self.enviar(regs, bufers, i, DEL_MODULO, &[NADA])?;
                self.esperar(regs, t, PLAZO_US)?;
            }
        }
        if let Some(c) = self.contextos.remove(&id) {
            c.soltar(regs, bufers);
        }
        self.soltar_hojas(regs, bufers, id);
        self.mapas.retain(|&(cliente, _), _| cliente != id);
        Ok(())
    }

    fn espacio(&mut self, cliente: u32) -> Result<&mut Ppgtt, Fallo> {
        self.cliente(cliente)?.espacio.as_mut().ok_or_else(|| Fallo::protocolo(String::from("el cliente no tiene espacio")))
    }

    pub fn mapear(
        &mut self,
        regs: &Mmio,
        bufers: &Bufers,
        cliente: u32,
        bufer: u32,
        direccion: u64,
        escribir: bool,
    ) -> Result<(), Fallo> {
        let b = bufers.dar(bufer)?;
        let paginas = &b.paginas;
        let largo = paginas.len() as u64 * PAGINA;
        if direccion < INICIO_CLIENTE || direccion.checked_add(largo).is_none_or(|f| f > FIN_CLIENTE) {
            return Err(Fallo::nuevo(Causa::Argumento, format!("{:#x} está fuera de lo que puede usar un programa", direccion)));
        }
        self.espacio(cliente)?.mapear(regs, bufers, direccion, paginas, escribir)?;
        self.mapas.insert((cliente, direccion), bufer);
        Ok(())
    }

    /// Si algún cliente tiene mapeado el búfer: su memoria no se puede soltar.
    pub fn usa(&self, bufer: u32) -> bool {
        self.mapas.values().any(|&b| b == bufer)
    }

    pub fn desmapear(&mut self, regs: &Mmio, bufers: &Bufers, cliente: u32, direccion: u64) -> Result<(), Fallo> {
        // Lo que esté en curso puede estar usándolo.
        let suyos: Vec<u64> = self
            .motores
            .iter()
            .filter_map(|m| m.pendientes.iter().rev().find(|p| p.contexto == cliente).map(|p| p.trabajo))
            .collect();
        for t in suyos {
            let _ = self.esperar(regs, t, PLAZO_US);
        }
        self.espacio(cliente)?.desmapear(regs, bufers, direccion)?;
        self.mapas.remove(&(cliente, direccion));
        Ok(())
    }

    /// Órdenes de un cliente: van en un lote suyo sin privilegios, que no
    /// alcanza más que su espacio.
    pub fn ordenar(
        &mut self,
        regs: &Mmio,
        bufers: &mut Bufers,
        cliente: u32,
        motor: Motor,
        palabras: &[u32],
    ) -> Result<u64, Fallo> {
        self.cliente(cliente)?;
        if palabras.is_empty() || palabras.len() > contexto::PALABRAS_DE_LOTE - 2 {
            return Err(Fallo::nuevo(
                Causa::Argumento,
                format!("un trabajo lleva de 1 a {} palabras", contexto::PALABRAS_DE_LOTE - 2),
            ));
        }
        let i = match motor {
            Motor::Graficos | Motor::Computo => self.indice(Clase::Dibujo)?,
            Motor::Copias => self.indice_copias()?,
        };
        self.enviar(regs, bufers, i, cliente, palabras)
    }

    // --- Vida -------------------------------------------------------------------------------

    pub fn fijar_perfil(&mut self, regs: &Mmio, perfil: Perfil) -> Result<(), Fallo> {
        self.energia.fijar_perfil(regs, perfil)
    }

    pub fn suspender(&mut self, regs: &Mmio) -> Vec<String> {
        let mut notas = Vec::new();
        if let Err(f) = self.terminar(regs) {
            notas.push(format!("FALLO al suspender los motores: {}", f));
        }
        self.apagar_rc6_ilk(regs);
        self.energia.desactivar(regs);
        notas
    }

    /// Antes de soltar la memoria: deja terminar, para los anillos y, desde
    /// gen 6, reinicia cada motor para que no guarde nada después.
    pub fn detener(&mut self, regs: &Mmio) -> Vec<String> {
        let mut notas = Vec::new();
        if let Err(f) = self.terminar(regs) {
            notas.push(format!("FALLO al detener los motores: {}", f));
        }
        if let Err(f) = self.energia.tomar(regs) {
            notas.push(format!("FALLO al detener los motores: {}", f));
            return notas;
        }
        self.apagar_rc6_ilk(regs);
        for i in 0..self.motores.len() {
            let Some((clase, base)) = self.motores.get(i).map(|m| (m.clase, m.base)) else { continue };
            if self.chip.generacion() < 8 {
                self.energia.escribir(regs, base + RING_MI_MODE, poner(PARAR_ANILLO));
                self.energia.escribir(regs, base + RING_CONTROL, 0);
            }
            if self.chip.generacion() >= 6
                && let Err(f) = self.reiniciar_hardware(regs, clase, base)
            {
                notas.push(format!("FALLO al detener un motor: {}", f));
            }
        }
        self.energia.dejar(regs);
        self.energia.desactivar(regs);
        notas
    }

    pub fn reanudar(&mut self, regs: &Mmio, bufers: &Bufers) -> Result<(), Fallo> {
        for i in 0..self.motores.len() {
            self.fallar(i, "la máquina durmió");
        }
        for c in self.contextos.values_mut() {
            c.reanudar(regs, bufers);
        }
        self.preparar(regs)?;
        let bases = self.bases();
        self.energia.reanudar(regs, &bases)?;
        self.encender_rc6_ilk(regs)
    }

    pub fn describir(&self) -> String {
        let mut s = self.energia.describir();
        for m in &self.motores {
            s.push_str(&format!(
                "\nmotor de {} en {:#x}: {} en curso, marca {}, {} reinicios",
                m.nombre,
                m.base,
                m.pendientes.len(),
                m.leer(MARCA),
                m.reinicios
            ));
        }
        let clientes = self.contextos.keys().filter(|&&c| c != DEL_MODULO && c != dibujo::INTERNO).count();
        s.push_str(&format!("\nclientes: {}", clientes));
        for n in &self.notas {
            s.push_str(&format!("\nmotores: {}", n));
        }
        s
    }

    /// Uso de cada motor en este instante, en milésimas.
    pub fn uso(&mut self) -> Vec<(String, u32)> {
        self.recoger();
        self.motores.iter().map(|m| (String::from(m.nombre), if m.pendientes.is_empty() { 0 } else { 1000 })).collect()
    }

    /// Comprueba cada motor con un trabajo que solo escribe su marca.
    pub fn probar(&mut self, regs: &Mmio, bufers: &mut Bufers) -> Vec<(String, Result<String, Fallo>)> {
        let mut lista = Vec::new();
        for i in 0..self.motores.len() {
            let nombre = self.motores.get(i).map_or("", |m| m.nombre);
            let r = self.enviar(regs, bufers, i, DEL_MODULO, &[NADA]).and_then(|t| self.esperar(regs, t, PLAZO_US));
            lista.push((format!("motor de {}", nombre), r.map(|()| String::from("responde"))));
        }
        lista
    }
}
