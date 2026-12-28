//! El contexto de un motor: lo que el hardware guarda y repone de cada quien al
//! cambiar de trabajo, su anillo de órdenes y las órdenes que envuelven cada
//! trabajo (vaciar las cachés antes y después, y escribir la valla).

use alloc::format;
use alloc::vec::Vec;

use controlador::fallo::{Causa, Fallo};

use crate::chip::Chip;
use crate::gt::{Clase, Topologia, Unidad};
use crate::memoria::{Bufer, Gestor, PAGINA, Vista};
use crate::mmio::{Mmio, con_mascara, sin_mascara};

pub const MI_NOOP: u32 = 0;
pub const MI_BATCH_BUFFER_END: u32 = 0x0a << 23;
const MI_FLUSH_DW: u32 = (0x26 << 23 | 1) + 1;
const MI_FLUSH_DW_GUARDAR: u32 = 1 << 14;
const MI_FLUSH_DW_EN_GGTT: u32 = 1 << 2;
const MI_FLUSH_DW_CCS: u32 = 1 << 16;
const MI_INVALIDAR_TLB: u32 = 1 << 18;
/// Vacía la caché de los motores de video (solo en VDBOX).
const MI_INVALIDAR_BSD: u32 = 1 << 7;
const MI_BATCH_BUFFER_START: u32 = 0x31 << 23 | 1;
const MI_LOTE_EN_PPGTT: u32 = 1 << 8;
pub const MI_LOAD_REGISTER_IMM: u32 = 0x22 << 23;
const MI_LRI_FORZADO: u32 = 1 << 12;
const MI_LRI_RELATIVO: u32 = 1 << 19;
/// Deja o no que el lector adelantado de órdenes siga: hay que pararlo mientras
/// se tiran las cachés.
const MI_ARB_CHECK: u32 = 0x05 << 23;
const MI_ARB_ON_OFF: u32 = 0x08 << 23;

/// Las órdenes PIPE_CONTROL y sus bits. Los de la primera palabra van aparte.
pub const PIPE_CONTROL: u32 = 0x7a00_0004;
const PC0_HDC: u32 = 1 << 9;
const PC0_L3_LECTURA: u32 = 1 << 10;
const PC0_DATOS_SIN_TIPO: u32 = 1 << 11;
pub mod pc {
    pub const PROFUNDIDAD: u32 = 1 << 0;
    pub const ESPERAR_PIXELES: u32 = 1 << 1;
    pub const SIN_ESTADO: u32 = 1 << 2;
    pub const SIN_CONSTANTES: u32 = 1 << 3;
    pub const SIN_VERTICES: u32 = 1 << 4;
    pub const DATOS: u32 = 1 << 5;
    pub const VACIAR: u32 = 1 << 7;
    pub const SIN_TEXTURAS: u32 = 1 << 10;
    pub const SIN_INSTRUCCIONES: u32 = 1 << 11;
    pub const DIBUJO: u32 = 1 << 12;
    pub const ESPERAR_PROFUNDIDAD: u32 = 1 << 13;
    pub const ESCRIBIR: u32 = 1 << 14;
    pub const SIN_TLB: u32 = 1 << 18;
    pub const ESPERAR: u32 = 1 << 20;
    pub const EN_GGTT: u32 = 1 << 24;
    pub const MOSAICOS: u32 = 1 << 28;
    pub const SIN_ORDENES: u32 = 1 << 29;
    pub const L3: u32 = 1 << 30;
    /// Lo que un motor de cómputo no entiende.
    pub const SOLO_DIBUJO: u32 = DIBUJO | PROFUNDIDAD | MOSAICOS | ESPERAR_PROFUNDIDAD | ESPERAR_PIXELES | SIN_VERTICES | 1 << 17 | 1 << 19 | 1 << 25;
}

const STOP_RING: u32 = 1 << 8;
/// CS_DEBUG_MODE2: tirar la caché del estado de las instrucciones.
const CS_DEBUG_MODE2: u32 = 0xd8;
const TIRAR_ESTADO: u32 = 1 << 6;

/// Sitios de la página de estado donde se escribe.
pub const HWS_VALLA: usize = 0x100;
pub const HWS_DESCARTE: usize = 0x140;

const ANILLO: u64 = 16 * 1024;
/// La primera página del contexto es de estado; en la segunda van sus registros.
const ESTADO: usize = 4096;
const R_PWR_CLK_STATE: u16 = 0xc8;

/// Un trozo de la imagen: palabras en blanco, y una orden que carga registros.
struct Grupo {
    hueco: usize,
    forzado: bool,
    registros: &'static [u16],
}

const fn g(hueco: usize, registros: &'static [u16]) -> Grupo {
    Grupo { hueco, forzado: true, registros }
}

const fn libre(hueco: usize, registros: &'static [u16]) -> Grupo {
    Grupo { hueco, forzado: false, registros }
}

const PDP: &[u16] = &[0x3a8, 0x28c, 0x288, 0x284, 0x280, 0x27c, 0x278, 0x274, 0x270];
const PDP_XE2: &[u16] = &[0x3a8, 0x3ac, 0x108, 0x284, 0x280, 0x27c, 0x278, 0x274, 0x270];
const CABEZA_GEN9: &[u16] = &[0x244, 0x34, 0x30, 0x38, 0x3c, 0x168, 0x140, 0x110, 0x11c, 0x114, 0x118, 0x1c0, 0x1c4, 0x1c8];
const CABEZA_GEN11: &[u16] = &[0x244, 0x34, 0x30, 0x38, 0x3c, 0x168, 0x140, 0x110, 0x11c, 0x114, 0x118, 0x1c0, 0x1c4, 0x1c8, 0x180];
const CABEZA_GEN12: &[u16] = &[0x244, 0x34, 0x30, 0x38, 0x3c, 0x168, 0x140, 0x110, 0x1c0, 0x1c4, 0x1c8, 0x180, 0x2b4];
const CABEZA_DG2: &[u16] = &[0x244, 0x34, 0x30, 0x38, 0x3c, 0x168, 0x140, 0x110, 0x1c0, 0x1c4, 0x1c8, 0x180, 0x2b4, 0x120, 0x124];
const RESTO_GEN9: &[u16] = &[
    0x28, 0x9c, 0xc0, 0x178, 0x17c, 0x358, 0x170, 0x150, 0x154, 0x158, 0x41c, 0x600, 0x604, 0x608, 0x60c, 0x610, 0x614, 0x618,
    0x61c, 0x620, 0x624, 0x628, 0x62c, 0x630, 0x634, 0x638, 0x63c, 0x640, 0x644, 0x648, 0x64c, 0x650, 0x654, 0x658, 0x65c, 0x660,
    0x664, 0x668, 0x66c, 0x670, 0x674, 0x678, 0x67c, 0x68,
];
const RESTO_GEN12: &[u16] = &[
    0x588, 0x588, 0x588, 0x588, 0x588, 0x588, 0x28, 0x9c, 0xc0, 0x178, 0x17c, 0x358, 0x170, 0x150, 0x154, 0x158, 0x41c, 0x600,
    0x604, 0x608, 0x60c, 0x610, 0x614, 0x618, 0x61c, 0x620, 0x624, 0x628, 0x62c, 0x630, 0x634, 0x638, 0x63c, 0x640, 0x644, 0x648,
    0x64c, 0x650, 0x654, 0x658, 0x65c, 0x660, 0x664, 0x668, 0x66c, 0x670, 0x674, 0x678, 0x67c, 0x68, 0x84,
];
const POTENCIA: &[u16] = &[R_PWR_CLK_STATE];

const GEN9: &[Grupo] = &[g(1, CABEZA_GEN9), g(3, PDP), g(13, &[0x200]), g(13, RESTO_GEN9)];
const GEN9_DIBUJO: &[Grupo] = &[g(1, CABEZA_GEN9), g(3, PDP), libre(13, POTENCIA), g(13, RESTO_GEN9)];
const GEN11_DIBUJO: &[Grupo] = &[g(1, CABEZA_GEN11), g(1, PDP), g(0, &[0x1b0]), libre(10, POTENCIA)];
const GEN12: &[Grupo] = &[g(1, CABEZA_GEN12), g(5, PDP)];
const GEN12_DIBUJO: &[Grupo] =
    &[g(1, CABEZA_GEN12), g(5, PDP), g(0, &[0x1b0, 0x5a8, 0x5ac]), libre(6, POTENCIA), g(13, RESTO_GEN12)];
const DG2: &[Grupo] = &[g(1, CABEZA_DG2), g(1, PDP)];
const DG2_DIBUJO: &[Grupo] = &[g(1, CABEZA_DG2), g(1, PDP), g(0, &[0x1b0, 0x5a8, 0x5ac]), libre(6, POTENCIA)];
const MTL_DIBUJO: &[Grupo] = &[g(1, CABEZA_DG2), g(1, PDP), g(2, &[0x5a8, 0x5ac]), libre(6, POTENCIA)];
const XE2: &[Grupo] = &[g(1, CABEZA_DG2), g(1, PDP_XE2)];
const XE2_DIBUJO: &[Grupo] = &[g(1, CABEZA_DG2), g(1, PDP_XE2), g(2, &[0x5a8, 0x5ac]), libre(6, POTENCIA)];
const XE2_COPIAS: &[Grupo] = &[g(1, CABEZA_DG2), g(1, PDP_XE2), g(13, &[0x200, 0x204])];

fn imagen(chip: &Chip, clase: Clase) -> &'static [Grupo] {
    match (clase, chip.graficos) {
        (Clase::Dibujo, 0..1100) => GEN9_DIBUJO,
        (Clase::Dibujo, 1100..1200) => GEN11_DIBUJO,
        (Clase::Dibujo, 1200..1255) => GEN12_DIBUJO,
        (Clase::Dibujo, 1255..1270) => DG2_DIBUJO,
        (Clase::Dibujo, 1270..2000) => MTL_DIBUJO,
        (Clase::Dibujo, _) => XE2_DIBUJO,
        (Clase::Copias, 2000..) => XE2_COPIAS,
        (_, 2000..) => XE2,
        (Clase::Copias, 1200..) | (_, 1200..1255) => GEN12,
        (_, 1255..) => DG2,
        _ => GEN9,
    }
}

/// Lo que ocupa el contexto entero de una clase.
pub fn bytes(chip: &Chip, clase: Clase) -> u64 {
    let paginas = match (clase, chip.graficos) {
        (Clase::Dibujo, 0..1100) => 22,
        (Clase::Dibujo, 1100..2000) => 14,
        (Clase::Dibujo, _) => 4,
        (Clase::Computo, 0..2000) => 14,
        (Clase::Computo, _) => 3,
        // Dos bastan; el resto es margen.
        (_, 0..1255) => 8,
        _ => 2,
    };
    paginas * PAGINA
}

// Índices (en palabras) de los valores que se ponen en el estado.
const CTX_CONTROL: usize = 3;
const CTX_HEAD: usize = 5;
const CTX_TAIL: usize = 7;
const CTX_START: usize = 9;
const CTX_CTL: usize = 11;
const CTX_TIEMPO: [usize; 2] = [0x23, 0x25];
const CTX_ASID: usize = 0x2f;
const CTX_PDP0_ALTO: usize = 49;
const CTX_PDP0_BAJO: usize = 51;

/// Lo que un contexto de dibujo pide encendido: todas las rodajas, subrodajas y
/// unidades de cálculo que hay. Sin pedirlas, el ahorro puede dejar algunas a
/// medias.
pub fn potencia(chip: &Chip, t: &Topologia) -> u32 {
    if chip.graficos >= 1255 {
        return 0;
    }
    const PEDIDO: u32 = 1 << 31;
    let unidades = t.unidades.min(8) | t.unidades.min(8) << 4;
    let por_rodaja = (t.subrodajas / t.rodajas.max(1)).min(7);
    if chip.graficos >= 1200 {
        return PEDIDO | 1 << 18 | t.rodajas << 12;
    }
    if chip.graficos >= 1100 {
        // Con más de media rodaja se piden dos medias.
        if t.subrodajas > 4 {
            return PEDIDO | 1 << 18 | 2 << 12 | unidades;
        }
        return PEDIDO | 1 << 18 | 1 << 12 | 1 << 11 | por_rodaja << 8 | unidades;
    }
    let mut v = 0;
    if !chip.es_atom9() && t.rodajas > 1 {
        v |= PEDIDO | 1 << 18 | t.rodajas << 15;
    }
    if chip.es_atom9() && t.subrodajas > 1 {
        v |= PEDIDO | 1 << 11 | por_rodaja << 8;
    }
    if t.unidades > 2 {
        v |= PEDIDO | unidades;
    }
    v
}

/// Con qué se arma un contexto, además de su clase.
pub struct Molde<'a> {
    pub chip: &'a Chip,
    /// La raíz de su espacio de direcciones y el número de este.
    pub raiz: u64,
    pub espacio: u32,
    pub potencia: u32,
    /// El estado que guardó un contexto ya usado, sin su primera página.
    pub usado: Option<&'a [u32]>,
}

/// Un contexto del motor: su estado y su anillo.
pub struct Hilo {
    pub unidad: Unidad,
    estado: Bufer,
    anillo: Bufer,
    vista_estado: Vista,
    vista_anillo: Vista,
    /// Dónde va la próxima orden del anillo, en palabras.
    cola: usize,
    /// Número que lo distingue ante el motor y ante el GuC (de 1 en adelante).
    pub numero: u32,
    /// Ya lo conoce el GuC.
    pub registrado: bool,
    /// Todavía no se le pusieron los arreglos de su chip.
    pub sin_arreglos: bool,
}

impl Hilo {
    pub fn nuevo(mmio: &Mmio, gestor: &mut Gestor, unidad: Unidad, numero: u32, molde: &Molde) -> Result<Hilo, Fallo> {
        let largo = bytes(molde.chip, unidad.clase);
        let estado = gestor.crear(mmio, largo, true)?;
        let anillo = match gestor.crear(mmio, ANILLO, true) {
            Ok(a) => a,
            Err(f) => {
                gestor.soltar(mmio, estado);
                return Err(f);
            }
        };
        match Vista::nueva(&estado.memoria, largo).and_then(|e| Ok((e, Vista::nueva(&anillo.memoria, ANILLO)?))) {
            Ok((vista_estado, vista_anillo)) => {
                let mut h =
                    Hilo { unidad, estado, anillo, vista_estado, vista_anillo, cola: 0, numero, registrado: false, sin_arreglos: true };
                h.armar(molde);
                Ok(h)
            }
            Err(f) => {
                gestor.soltar(mmio, estado);
                gestor.soltar(mmio, anillo);
                Err(f)
            }
        }
    }

    fn poner(&self, indice: usize, v: u32) {
        self.vista_estado.escribir32(ESTADO + indice * 4, v);
    }

    /// La imagen de un contexto sin estrenar: el anillo vacío, y el estado del
    /// molde o, si no hay, ninguno que restaurar.
    pub fn armar(&mut self, molde: &Molde) {
        let chip = molde.chip;
        self.vista_estado.poner_cero();
        self.vista_anillo.poner_cero();
        self.cola = 0;
        self.registrado = false;
        self.sin_arreglos = molde.usado.is_none();
        let gen11 = chip.graficos >= 1100;
        if let Some(usado) = molde.usado {
            for (i, &v) in usado.iter().enumerate() {
                self.poner(i, v);
            }
        } else {
            let relativo = if gen11 { MI_LRI_RELATIVO } else { 0 };
            let mut i = 0;
            for grupo in imagen(chip, self.unidad.clase) {
                i += grupo.hueco;
                let forzado = if grupo.forzado { MI_LRI_FORZADO } else { 0 };
                self.poner(i, MI_LOAD_REGISTER_IMM | (2 * grupo.registros.len() as u32 - 1) | forzado | relativo);
                i += 1;
                for &r in grupo.registros {
                    self.poner(i, self.unidad.base + u32::from(r));
                    if r == R_PWR_CLK_STATE {
                        self.poner(i + 1, molde.potencia);
                    }
                    i += 2;
                }
            }
            self.poner(i, MI_BATCH_BUFFER_END | u32::from(gen11));
        }

        // Sin restaurar el estado del motor si no hay ninguno; en gen9, además,
        // que lo guarde y sin contexto del repartidor de recursos.
        let mut control = con_mascara(1 << 3);
        control |= if molde.usado.is_none() { con_mascara(1 << 0) } else { sin_mascara(1 << 0) };
        if !gen11 {
            control |= sin_mascara(1 << 2 | 1 << 1);
        }
        self.poner(CTX_CONTROL, control);
        self.poner(CTX_HEAD, 0);
        self.poner(CTX_TAIL, 0);
        self.poner(CTX_START, self.anillo.ggtt as u32);
        self.poner(CTX_CTL, (ANILLO - PAGINA) as u32 | 1);
        self.poner(CTX_TIEMPO[0], 0);
        if chip.graficos >= 2000 {
            self.poner(CTX_TIEMPO[1], 0);
            self.poner(CTX_ASID, molde.espacio);
        }
        self.poner(CTX_PDP0_ALTO, (molde.raiz >> 32) as u32);
        self.poner(CTX_PDP0_BAJO, molde.raiz as u32);
        let modo = match chip.graficos {
            0..1200 => 0x55,
            1200..1255 => 0x61,
            _ => 0x71,
        };
        self.poner(modo, sin_mascara(STOP_RING));
    }

    /// El motor ya guardó aquí el contexto con todo su anillo hecho.
    pub fn guardado(&self) -> bool {
        self.cola != 0 && self.vista_estado.leer32(ESTADO + CTX_HEAD * 4) & 0x1f_fffc == (self.cola * 4) as u32
    }

    /// El estado que guardó el motor, para estrenar otros con él.
    pub fn copiar_estado(&self, chip: &Chip) -> Vec<u32> {
        let palabras = (bytes(chip, self.unidad.clase) as usize - ESTADO) / 4;
        (0..palabras).map(|i| self.vista_estado.leer32(ESTADO + i * 4)).collect()
    }

    /// Las dos mitades de su descriptor.
    pub fn descriptor(&self, chip: &Chip) -> (u32, u32) {
        // Direccionamiento de 64 bits, válido y con privilegio.
        let bajo = self.estado.ggtt as u32 | 3 << 3 | 1 << 0 | 1 << 8;
        if chip.graficos >= 1255 {
            // El número y la clase los pone el GuC.
            return (bajo, 0);
        }
        let mut alto = self.numero << (37 - 32);
        if chip.graficos >= 1100 {
            alto |= self.unidad.clase.hardware() << (61 - 32) | self.unidad.instancia << (48 - 32);
        }
        (bajo, alto)
    }

    /// Añade las órdenes al anillo y apunta la cola nueva en el contexto. El
    /// anillo está vacío: nada se manda hasta que acaba lo anterior.
    pub fn anotar(&mut self, ordenes: &[u32]) -> Result<(), Fallo> {
        let palabras = (ANILLO / 4) as usize;
        let largo = ordenes.len().next_multiple_of(2);
        if largo >= palabras / 2 {
            return Err(Fallo::nuevo(Causa::Argumento, format!("{largo} palabras no caben en el anillo")));
        }
        if self.cola + largo > palabras {
            for i in self.cola..palabras {
                self.vista_anillo.escribir32(i * 4, MI_NOOP);
            }
            self.cola = 0;
        }
        for i in 0..largo {
            self.vista_anillo.escribir32((self.cola + i) * 4, ordenes.get(i).copied().unwrap_or(MI_NOOP));
        }
        self.cola = (self.cola + largo) % palabras;
        self.poner(CTX_TAIL, (self.cola * 4) as u32);
        Ok(())
    }

    /// Tras dormir, sus sitios en la GGTT.
    pub fn reponer(&self, mmio: &Mmio, gestor: &mut Gestor) {
        gestor.reponer(mmio, &self.estado);
        gestor.reponer(mmio, &self.anillo);
    }

    pub fn soltar(self, mmio: &Mmio, gestor: &mut Gestor) {
        let Hilo { estado, anillo, vista_estado, vista_anillo, .. } = self;
        drop(vista_estado);
        drop(vista_anillo);
        gestor.soltar(mmio, anillo);
        gestor.soltar(mmio, estado);
    }
}

/// Lo que ejecuta un trabajo.
pub enum Cuerpo<'a> {
    /// Órdenes que van en el propio anillo, con privilegio.
    Anillo(&'a [u32]),
    /// Un lote en el espacio del contexto, que el hardware trata como sin
    /// privilegio.
    Lote(u64),
}

/// Las órdenes enteras de un trabajo: tira lo que hubiera en caché (los mapas y
/// los datos pudieron cambiar), pone los `arreglos` del contexto, hace el
/// trabajo, saca todo a la memoria y escribe `valla` en la página de estado.
pub fn envolver(chip: &Chip, unidad: &Unidad, pagina: u32, arreglos: &[(u32, u32)], cuerpo: &Cuerpo, valla: u32) -> Vec<u32> {
    let mut v = Vec::with_capacity(96 + 2 * arreglos.len());
    let calcula = matches!(unidad.clase, Clase::Dibujo | Clase::Computo);
    let descarte = pagina + HWS_DESCARTE as u32;
    let sello = pagina + HWS_VALLA as u32;
    if chip.graficos >= 1255 {
        v.push(MI_ARB_ON_OFF | 1);
    }
    let adelantado = chip.graficos >= 1200;
    if adelantado {
        v.push(MI_ARB_CHECK | 1 << 8 | 1);
    }
    if calcula {
        // En gen9 un PIPE_CONTROL vacío va delante del que tira los vértices.
        if chip.graficos < 1100 {
            v.extend_from_slice(&[PIPE_CONTROL, 0, 0, 0, 0, 0]);
        }
        let mut bits = pc::ESPERAR
            | pc::SIN_TLB
            | pc::SIN_INSTRUCCIONES
            | pc::SIN_TEXTURAS
            | pc::SIN_VERTICES
            | pc::SIN_CONSTANTES
            | pc::SIN_ESTADO
            | pc::ESCRIBIR
            | pc::EN_GGTT;
        if chip.graficos >= 1100 {
            bits |= pc::SIN_ORDENES;
        }
        v.extend_from_slice(&[primera(chip, false), bits_de(unidad, bits), descarte, 0, 0, 0]);
        if (1200..1255).contains(&chip.graficos) {
            // 18022495364: la caché del estado no se tira sola.
            v.extend_from_slice(&[MI_LOAD_REGISTER_IMM | 1, unidad.base + CS_DEBUG_MODE2, con_mascara(TIRAR_ESTADO)]);
        }
    } else {
        let bsd = if unidad.clase == Clase::Video { MI_INVALIDAR_BSD } else { 0 };
        v.extend_from_slice(&[MI_FLUSH_DW | MI_FLUSH_DW_GUARDAR | MI_INVALIDAR_TLB | bsd, descarte | MI_FLUSH_DW_EN_GGTT, 0, 0]);
    }
    if adelantado {
        v.push(MI_ARB_CHECK | 1 << 8);
    }
    if !arreglos.is_empty() {
        for grupo in arreglos.chunks(32) {
            v.push(MI_LOAD_REGISTER_IMM | MI_LRI_FORZADO | (2 * grupo.len() as u32 - 1));
            v.extend(grupo.iter().flat_map(|&(r, valor)| [r, valor]));
        }
    }
    match cuerpo {
        Cuerpo::Anillo(ordenes) => v.extend_from_slice(ordenes),
        Cuerpo::Lote(va) => v.extend_from_slice(&[MI_BATCH_BUFFER_START | MI_LOTE_EN_PPGTT, *va as u32, (*va >> 32) as u32, MI_NOOP]),
    }
    if chip.graficos >= 1255 {
        // Ya no se deja quitar: lo que falta es corto.
        v.push(MI_ARB_ON_OFF);
    }
    if !calcula {
        let ccs = if chip.graficos >= 1255 { MI_FLUSH_DW_CCS } else { 0 };
        v.extend_from_slice(&[MI_FLUSH_DW | MI_FLUSH_DW_GUARDAR | ccs, sello | MI_FLUSH_DW_EN_GGTT, 0, valla]);
    } else {
        // 14016712196: de DG2 a Arrow Lake la profundidad se saca antes, sola.
        if (1255..2000).contains(&chip.graficos) && unidad.clase == Clase::Dibujo {
            v.extend_from_slice(&[PIPE_CONTROL, pc::PROFUNDIDAD, 0, 0, 0, 0]);
        }
        let mut bits = pc::ESPERAR | pc::DIBUJO | pc::PROFUNDIDAD | pc::DATOS | pc::VACIAR;
        if chip.graficos >= 1100 {
            bits |= pc::MOSAICOS;
        }
        if (1200..1270).contains(&chip.graficos) {
            bits |= pc::L3;
        }
        if (1200..1255).contains(&chip.graficos) {
            bits |= pc::ESPERAR_PROFUNDIDAD;
        }
        v.extend_from_slice(&[primera(chip, true), bits_de(unidad, bits), 0, 0, 0, 0]);
        let escribir = pc::ESPERAR | pc::VACIAR | pc::ESCRIBIR | pc::EN_GGTT;
        v.extend_from_slice(&[PIPE_CONTROL, escribir, sello, 0, valla, 0]);
    }
    if chip.graficos >= 1255 {
        v.push(MI_ARB_ON_OFF | 1);
    }
    v
}

/// La primera palabra de un PIPE_CONTROL: desde gen 12 lleva las cachés de datos
/// de los sombreadores y la parte de solo lectura de la L3.
pub fn primera(chip: &Chip, sacar: bool) -> u32 {
    match (chip.graficos, sacar) {
        (0..1200, _) => PIPE_CONTROL,
        (_, false) => PIPE_CONTROL | PC0_L3_LECTURA,
        (1200..1255, true) => PIPE_CONTROL | PC0_HDC,
        (_, true) => PIPE_CONTROL | PC0_HDC | PC0_DATOS_SIN_TIPO,
    }
}

/// Los bits de un PIPE_CONTROL que ese motor entiende.
pub fn bits_de(unidad: &Unidad, bits: u32) -> u32 {
    if unidad.clase == Clase::Computo { bits & !pc::SOLO_DIBUJO } else { bits }
}
