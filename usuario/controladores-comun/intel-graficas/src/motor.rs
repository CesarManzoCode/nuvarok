//! El motor de copias (BCS) por execlists, hasta Xe: la tabla PAT, el contexto
//! del módulo y uno por cliente, con su anillo, su espacio y su valla. Hay un
//! solo trabajo en vuelo: el siguiente espera a que acabe. Desde DG2 los
//! trabajos se mandan por el GuC, que no está hecho.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::espera;
use controlador::fallo::{Causa, Fallo};
use controlador::familias::video::EstadoTrabajo;
use controlador::pci::dma;
use nv::tiempo::monotonico;

use crate::chip::Chip;
use crate::memoria::{Bufer, Gestor, PAGINA, Vista};
use crate::mmio::{Mmio, con_mascara, sin_mascara};
use crate::ppgtt::Espacio;

const BCS: u32 = 0x22000;
// Registros del motor, desde su base.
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
const GDRST: u32 = 0x941c;
const GRDOM_BLT_GEN9: u32 = 1 << 3;
const GRDOM_BLT_GEN11: u32 = 1 << 2;

const PAT_GEN9: u32 = 0x40e0;
const PAT_GEN12: u32 = 0x4800;

pub(crate) const MI_NOOP: u32 = 0;
pub(crate) const MI_BATCH_BUFFER_END: u32 = 0x0a << 23;
pub(crate) const MI_FLUSH_DW: u32 = (0x26 << 23 | 1) + 1;
pub(crate) const MI_FLUSH_DW_GUARDAR: u32 = 1 << 14;
pub(crate) const MI_FLUSH_DW_EN_GGTT: u32 = 1 << 2;
pub(crate) const MI_INVALIDAR_TLB: u32 = 1 << 18;
pub(crate) const MI_BATCH_BUFFER_START: u32 = 0x31 << 23 | 1;
pub(crate) const MI_LOTE_EN_PPGTT: u32 = 1 << 8;
const MI_LOAD_REGISTER_IMM: u32 = 0x22 << 23;
const MI_LRI_FORZADO: u32 = 1 << 12;
const MI_LRI_RELATIVO: u32 = 1 << 19;

const XY_COLOR_BLT: u32 = 2 << 29 | 0x50 << 22;
const XY_FAST_COPY_BLT: u32 = 2 << 29 | 0x42 << 22;
const BLT_ESCRIBIR_RGBA: u32 = 3 << 20;
const BLT_16: u32 = 1 << 24;
const BLT_32: u32 = 3 << 24;
const BLT_ROP_COLOR: u32 = 0xf0 << 16;

/// Sitios de la página de estado donde se escribe.
const HWS_VALLA: usize = 0x100;
const HWS_DESCARTE: usize = 0x140;

const ANILLO: u64 = 16 * 1024;
const LOTE: u64 = 64 * 1024;
/// El estado de un contexto de copias son dos páginas; el resto es margen.
const CONTEXTO: u64 = 8 * PAGINA;
/// La segunda página del contexto, donde van sus registros.
const ESTADO: usize = 4096;
/// Dónde va el lote en el espacio de un cliente (bajo `INICIO_CLIENTE`).
const VA_LOTE: u64 = 16 << 20;
const CLIENTES: u32 = 64;
const PLAZO_MODULO_US: u64 = 1_000_000;
const PLAZO_CLIENTE_US: u64 = 2_000_000;
/// Un trabajo que sigue en vuelo tras esto se da por colgado.
const COLGADO_NS: i64 = 5_000_000_000;
const RECORDADOS: usize = 256;

/// Los registros de la imagen de un contexto de copias, gen9 y gen11.
const OFFSETS_GEN9: [&[u32]; 4] = [
    &[0x244, 0x34, 0x30, 0x38, 0x3c, 0x168, 0x140, 0x110, 0x11c, 0x114, 0x118, 0x1c0, 0x1c4, 0x1c8],
    &[0x3a8, 0x28c, 0x288, 0x284, 0x280, 0x27c, 0x278, 0x274, 0x270],
    &[0x200],
    &[
        0x28, 0x9c, 0xc0, 0x178, 0x17c, 0x358, 0x170, 0x150, 0x154, 0x158, 0x41c, 0x600, 0x604, 0x608, 0x60c, 0x610, 0x614,
        0x618, 0x61c, 0x620, 0x624, 0x628, 0x62c, 0x630, 0x634, 0x638, 0x63c, 0x640, 0x644, 0x648, 0x64c, 0x650, 0x654,
        0x658, 0x65c, 0x660, 0x664, 0x668, 0x66c, 0x670, 0x674, 0x678, 0x67c, 0x68,
    ],
];
/// Palabras en blanco antes de cada grupo de `OFFSETS_GEN9`.
const HUECOS_GEN9: [usize; 4] = [1, 3, 13, 13];
/// Lo mismo desde gen12.
const OFFSETS_GEN12: [&[u32]; 2] = [
    &[0x244, 0x34, 0x30, 0x38, 0x3c, 0x168, 0x140, 0x110, 0x1c0, 0x1c4, 0x1c8, 0x180, 0x2b4],
    &[0x3a8, 0x28c, 0x288, 0x284, 0x280, 0x27c, 0x278, 0x274, 0x270],
];
const HUECOS_GEN12: [usize; 2] = [1, 5];

// Índices (en palabras) de los valores que se ponen en el estado.
const CTX_CONTROL: usize = 3;
const CTX_HEAD: usize = 5;
const CTX_TAIL: usize = 7;
const CTX_START: usize = 9;
const CTX_CTL: usize = 11;
const CTX_PDP0_ALTO: usize = 49;
const CTX_PDP0_BAJO: usize = 51;

/// Qué se puede con esta gráfica.
pub fn hay(chip: &Chip) -> bool {
    chip.graficos <= 1210
}

/// Una superficie para una copia: su dirección en el espacio del módulo.
#[derive(Clone, Copy)]
pub struct Superficie {
    pub va: u64,
    pub paso: u32,
    /// Bytes por píxel: 2 o 4.
    pub bytes: u32,
}

/// Un contexto del motor: su estado, su anillo y su espacio.
struct Hilo {
    estado: Bufer,
    anillo: Bufer,
    vista_estado: Vista,
    vista_anillo: Vista,
    /// Dónde va la próxima orden del anillo, en palabras.
    cola: usize,
    espacio: Espacio,
    /// Número que lo distingue ante el motor (de 1 en adelante).
    numero: u32,
}

impl Hilo {
    fn nuevo(mmio: &Mmio, chip: &Chip, gestor: &mut Gestor, numero: u32) -> Result<Hilo, Fallo> {
        let estado = gestor.crear(mmio, CONTEXTO, true)?;
        let anillo = match gestor.crear(mmio, ANILLO, true) {
            Ok(a) => a,
            Err(f) => {
                gestor.soltar(mmio, estado);
                return Err(f);
            }
        };
        let resto = Vista::nueva(&estado.memoria, CONTEXTO)
            .and_then(|e| Ok((e, Vista::nueva(&anillo.memoria, ANILLO)?, Espacio::nuevo(gestor)?)));
        match resto {
            Ok((vista_estado, vista_anillo, espacio)) => {
                let mut h = Hilo { estado, anillo, vista_estado, vista_anillo, cola: 0, espacio, numero };
                h.armar(chip);
                Ok(h)
            }
            Err(f) => {
                gestor.soltar(mmio, estado);
                gestor.soltar(mmio, anillo);
                Err(f)
            }
        }
    }

    /// La imagen de un contexto sin estrenar: el anillo vacío y el motor sin
    /// estado que restaurar.
    fn armar(&mut self, chip: &Chip) {
        self.vista_anillo.poner_cero();
        self.cola = 0;
        imagen_de_contexto(&self.vista_estado, chip, BCS, self.anillo.ggtt, ANILLO, self.espacio.raiz());
    }

    /// Las dos mitades de su descriptor.
    fn descriptor(&self, chip: &Chip) -> (u32, u32) {
        // Direccionamiento de 64 bits, válido y con privilegio.
        let bajo = self.estado.ggtt as u32 | 3 << 3 | 1 << 0 | 1 << 8;
        let mut alto = self.numero << (37 - 32);
        if chip.graficos >= 1100 {
            // La clase del motor de copias es la 3.
            alto |= 3 << (61 - 32);
        }
        (bajo, alto)
    }

    /// Añade las órdenes al anillo y apunta la cola nueva en el contexto. El
    /// anillo está vacío: nada se manda hasta que acaba lo anterior.
    fn anotar(&mut self, ordenes: &[u32]) -> Result<(), Fallo> {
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
        poner_cola(&self.vista_estado, (self.cola * 4) as u32);
        Ok(())
    }

    fn soltar(self, mmio: &Mmio, gestor: &mut Gestor) {
        let Hilo { estado, anillo, vista_estado, vista_anillo, espacio, .. } = self;
        drop(vista_estado);
        drop(vista_anillo);
        espacio.soltar(gestor);
        gestor.soltar(mmio, anillo);
        gestor.soltar(mmio, estado);
    }
}

struct Cliente {
    hilo: Hilo,
    lote: Bufer,
    vista_lote: Vista,
    /// Por dirección: (búfer, bytes).
    mapas: BTreeMap<u64, (u32, u64)>,
}

#[derive(Clone, Copy)]
struct EnVuelo {
    trabajo: u64,
    cliente: Option<u32>,
    desde: i64,
}

pub struct Copias {
    chip: Chip,
    estado: Bufer,
    vista: Vista,
    modulo: Hilo,
    clientes: BTreeMap<u32, Cliente>,
    /// El último trabajo mandado.
    ultimo: u64,
    en_vuelo: Option<EnVuelo>,
    fallidos: BTreeMap<u64, Fallo>,
}

impl Copias {
    pub fn nuevo(mmio: &Mmio, chip: &Chip, gestor: &mut Gestor) -> Result<Copias, Fallo> {
        let estado = gestor.crear(mmio, PAGINA, true)?;
        let listo = Vista::nueva(&estado.memoria, PAGINA).and_then(|v| Ok((v, Hilo::nuevo(mmio, chip, gestor, 1)?)));
        let (vista, modulo) = match listo {
            Ok(x) => x,
            Err(f) => {
                gestor.soltar(mmio, estado);
                return Err(f);
            }
        };
        let c = Copias { chip: *chip, estado, vista, modulo, clientes: BTreeMap::new(), ultimo: 0, en_vuelo: None, fallidos: BTreeMap::new() };
        c.habilitar(mmio)?;
        Ok(c)
    }

    /// La tabla PAT y el motor en modo execlists, con su página de estado.
    fn habilitar(&self, mmio: &Mmio) -> Result<(), Fallo> {
        self.vista.poner_cero();
        mmio.despierto(|| {
            // La entrada 3 queda sin caché en todas.
            if self.chip.graficos >= 1200 {
                for (i, v) in [3, 1, 2, 0, 3, 3, 3, 3].into_iter().enumerate() {
                    mmio.escribir(PAT_GEN12 + 4 * i as u32, v);
                }
            } else {
                let tabla: [u32; 8] = if self.chip.es_atom9() {
                    // Sin LLC solo cuenta el bit de fisgar.
                    [0x40, 0, 0, 0, 0x40, 0x40, 0x40, 0x40]
                } else {
                    [0x07, 0x09, 0x03, 0x00, 0x0b, 0x1b, 0x2b, 0x3b]
                };
                if self.chip.graficos >= 1100 {
                    for (i, v) in tabla.into_iter().enumerate() {
                        mmio.escribir(PAT_GEN9 + 4 * i as u32, v);
                    }
                } else {
                    for (i, t) in tabla.chunks(4).enumerate() {
                        let v = t.iter().rev().fold(0u32, |a, &b| a << 8 | b);
                        mmio.escribir(PAT_GEN9 + 4 * i as u32, v);
                    }
                }
            }
            habilitar_anillo(mmio, &self.chip, BCS, self.estado.ggtt);
            Ok(())
        })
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

    /// Espera a lo que esté en vuelo; si no acaba, reinicia el motor y ese
    /// trabajo falla.
    fn desocupar(&mut self, mmio: &Mmio, plazo_us: u64) -> Result<(), Fallo> {
        let Some(v) = self.en_vuelo else {
            return Ok(());
        };
        if espera::hasta(plazo_us, || self.terminado(v.trabajo)) {
            self.recoger();
            return Ok(());
        }
        let cabeza = mmio.despierto(|| Ok((mmio.leer(BCS + RING_HEAD), mmio.leer(BCS + RING_TAIL))));
        let donde = cabeza.map(|(h, t)| format!(" (cabeza {h:#x}, cola {t:#x})")).unwrap_or_default();
        let f = Fallo::plazo(&format!("el trabajo {} del motor de copias{donde}", v.trabajo));
        self.fallar(v.trabajo, f.clone());
        self.reiniciar(mmio)?;
        Err(f)
    }

    /// Manda las órdenes en el contexto del módulo o en el de un cliente.
    fn enviar(&mut self, mmio: &Mmio, cliente: Option<u32>, ordenes: &[u32]) -> Result<u64, Fallo> {
        // Si lo anterior se colgó, quien lo mandó lo sabrá por su trabajo.
        let plazo = if self.en_vuelo.is_some_and(|v| v.cliente.is_some()) { PLAZO_CLIENTE_US } else { PLAZO_MODULO_US };
        let _ = self.desocupar(mmio, plazo);
        if self.en_vuelo.is_some() {
            return Err(Fallo::protocolo("el motor de copias no se deja reiniciar"));
        }
        let mut trabajo = self.ultimo + 1;
        if trabajo as u32 == 0 {
            trabajo += 1;
        }
        let pagina = self.estado.ggtt as u32;
        let mut todas = Vec::with_capacity(ordenes.len() + 10);
        // La TLB se vacía antes: los mapas pudieron cambiar.
        todas.extend_from_slice(&[
            MI_FLUSH_DW | MI_FLUSH_DW_GUARDAR | MI_INVALIDAR_TLB,
            (pagina + HWS_DESCARTE as u32) | MI_FLUSH_DW_EN_GGTT,
            0,
            0,
        ]);
        todas.extend_from_slice(ordenes);
        todas.extend_from_slice(&[MI_FLUSH_DW | MI_FLUSH_DW_GUARDAR, (pagina + HWS_VALLA as u32) | MI_FLUSH_DW_EN_GGTT, 0, trabajo as u32]);
        let chip = self.chip;
        let hilo = match cliente {
            None => &mut self.modulo,
            Some(c) => &mut self.clientes.get_mut(&c).ok_or_else(|| sin_cliente(c))?.hilo,
        };
        hilo.anotar(&todas)?;
        let (bajo, alto) = hilo.descriptor(&chip);
        lanzar_contexto(mmio, &chip, BCS, bajo, alto)?;
        self.ultimo = trabajo;
        self.en_vuelo = Some(EnVuelo { trabajo, cliente, desde: monotonico() });
        Ok(trabajo)
    }

    // --- El espacio del módulo --------------------------------------------------------

    /// Los búferes del módulo se ven en su espacio en su dirección de la GGTT.
    pub fn mapear_modulo(&mut self, gestor: &mut Gestor, b: &Bufer) -> Result<(), Fallo> {
        self.modulo.espacio.mapear(gestor, b.ggtt, &b.paginas, b.en_lmem, true)
    }

    /// Quita un búfer que se va a soltar del espacio del módulo y de los de los
    /// clientes. Antes hay que `terminar`.
    pub fn olvidar(&mut self, gestor: &mut Gestor, id: u32, va: u64, bytes: u64) {
        self.modulo.espacio.desmapear(gestor, va, bytes);
        for c in self.clientes.values_mut() {
            let suyos: Vec<(u64, u64)> = c.mapas.iter().filter(|(_, m)| m.0 == id).map(|(&d, m)| (d, m.1)).collect();
            for (d, largo) in suyos {
                c.hilo.espacio.desmapear(gestor, d, largo);
                c.mapas.remove(&d);
            }
        }
    }

    /// Llena el rectángulo (`x`, `y`, `ancho`, `alto`), ya recortado.
    pub fn llenar(&mut self, mmio: &Mmio, s: Superficie, (x, y, ancho, alto): (u32, u32, u32, u32), color: u32) -> Result<u64, Fallo> {
        let (profundidad, escribir) = if s.bytes == 2 { (BLT_16, 0) } else { (BLT_32, BLT_ESCRIBIR_RGBA) };
        let ordenes = [
            XY_COLOR_BLT | escribir | (7 - 2),
            profundidad | BLT_ROP_COLOR | s.paso,
            y << 16 | x,
            (y + alto) << 16 | (x + ancho),
            s.va as u32,
            (s.va >> 32) as u32,
            color,
            MI_NOOP,
        ];
        self.enviar(mmio, None, &ordenes)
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
        let ordenes = [
            XY_FAST_COPY_BLT | (10 - 2),
            profundidad | destino.paso,
            y << 16 | x,
            (y + alto) << 16 | (x + ancho),
            destino.va as u32,
            (destino.va >> 32) as u32,
            oy << 16 | ox,
            origen.paso,
            origen.va as u32,
            (origen.va >> 32) as u32,
        ];
        self.enviar(mmio, None, &ordenes)
    }

    // --- Clientes -----------------------------------------------------------------------

    pub fn abrir_cliente(&mut self, mmio: &Mmio, gestor: &mut Gestor) -> Result<u32, Fallo> {
        let id = (1..=CLIENTES)
            .find(|i| !self.clientes.contains_key(i))
            .ok_or_else(|| Fallo::nuevo(Causa::Lleno, format!("ya hay {CLIENTES} espacios abiertos")))?;
        let lote = gestor.crear(mmio, LOTE + PAGINA, true)?;
        let armado = Vista::nueva(&lote.memoria, LOTE).and_then(|v| Ok((v, Hilo::nuevo(mmio, &self.chip, gestor, id + 1)?)));
        let (vista_lote, mut hilo) = match armado {
            Ok(x) => x,
            Err(f) => {
                gestor.soltar(mmio, lote);
                return Err(f);
            }
        };
        // La página de más es lo que el motor puede leer pasado el final.
        if let Err(f) = hilo.espacio.mapear(gestor, VA_LOTE, &lote.paginas, lote.en_lmem, false) {
            hilo.soltar(mmio, gestor);
            gestor.soltar(mmio, lote);
            return Err(f);
        }
        self.clientes.insert(id, Cliente { hilo, lote, vista_lote, mapas: BTreeMap::new() });
        Ok(id)
    }

    pub fn cerrar_cliente(&mut self, mmio: &Mmio, gestor: &mut Gestor, id: u32) -> Result<(), Fallo> {
        if !self.clientes.contains_key(&id) {
            return Err(sin_cliente(id));
        }
        if self.en_vuelo.is_some_and(|v| v.cliente == Some(id)) {
            let _ = self.desocupar(mmio, PLAZO_CLIENTE_US);
        }
        // El motor puede tener cargado su contexto hasta que sale.
        let _ = mmio.despierto(|| {
            let _ = espera::hasta(10_000, || mmio.leer(BCS + RING_MI_MODE) & MODE_IDLE != 0);
            Ok(())
        });
        if let Some(c) = self.clientes.remove(&id) {
            let Cliente { hilo, lote, vista_lote, .. } = c;
            drop(vista_lote);
            hilo.soltar(mmio, gestor);
            gestor.soltar(mmio, lote);
        }
        Ok(())
    }

    pub fn mapear(&mut self, gestor: &mut Gestor, id: u32, bufer: u32, b: &Bufer, direccion: u64, escribir: bool) -> Result<(), Fallo> {
        let c = self.clientes.get_mut(&id).ok_or_else(|| sin_cliente(id))?;
        // Gen11 y gen12 fallan con las entradas de solo lectura: ahí va con
        // escritura.
        let escribir = escribir || self.chip.graficos >= 1100;
        c.hilo.espacio.mapear(gestor, direccion, &b.paginas, b.en_lmem, escribir)?;
        c.mapas.insert(direccion, (bufer, b.bytes));
        Ok(())
    }

    pub fn desmapear(&mut self, mmio: &Mmio, gestor: &mut Gestor, id: u32, direccion: u64) -> Result<(), Fallo> {
        if self.en_vuelo.is_some_and(|v| v.cliente == Some(id)) {
            let _ = self.desocupar(mmio, PLAZO_CLIENTE_US);
        }
        let c = self.clientes.get_mut(&id).ok_or_else(|| sin_cliente(id))?;
        let (_, largo) = c.mapas.remove(&direccion).ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("en {direccion:#x} no hay un búfer mapeado")))?;
        c.hilo.espacio.desmapear(gestor, direccion, largo);
        Ok(())
    }

    /// Las órdenes del cliente van en un lote de su espacio, que el hardware
    /// trata como sin privilegio: no alcanza nada fuera de él.
    pub fn ordenar(&mut self, mmio: &Mmio, id: u32, palabras: &[u32]) -> Result<u64, Fallo> {
        let maximo = (LOTE / 4) as usize - 2;
        if palabras.is_empty() || palabras.len() > maximo {
            return Err(Fallo::nuevo(Causa::Argumento, format!("un lote de {} palabras; caben {maximo}", palabras.len())));
        }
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
        let ordenes = [MI_BATCH_BUFFER_START | MI_LOTE_EN_PPGTT, VA_LOTE as u32, (VA_LOTE >> 32) as u32, MI_NOOP];
        self.enviar(mmio, Some(id), &ordenes)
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
        let plazo = if self.en_vuelo.is_some_and(|v| v.cliente.is_some()) { PLAZO_CLIENTE_US } else { PLAZO_MODULO_US };
        self.desocupar(mmio, plazo)
    }

    /// Si un trabajo lleva demasiado, lo da por colgado y reinicia el motor.
    pub fn vigilar(&mut self, mmio: &Mmio) -> Option<String> {
        self.recoger();
        let v = self.en_vuelo?;
        if monotonico().saturating_sub(v.desde) < COLGADO_NS {
            return None;
        }
        Some(match self.desocupar(mmio, 0) {
            Ok(()) => return None,
            Err(f) => format!("el motor de copias se colgó y se reinició: {f}"),
        })
    }

    /// Para el motor: ni ejecuta ni toca memoria.
    pub fn parar(&mut self, mmio: &Mmio) -> Result<(), Fallo> {
        let grdom = if self.chip.graficos >= 1100 { GRDOM_BLT_GEN11 } else { GRDOM_BLT_GEN9 };
        mmio.despierto(|| reiniciar_anillo(mmio, BCS, grdom, "de copias"))
    }

    /// Reinicia el motor y deja los contextos sin estrenar. Lo que estaba en
    /// vuelo falla.
    pub fn reiniciar(&mut self, mmio: &Mmio) -> Result<(), Fallo> {
        self.recoger();
        self.parar(mmio)?;
        if let Some(v) = self.en_vuelo.take()
            && !self.fallidos.contains_key(&v.trabajo)
        {
            self.fallar(v.trabajo, Fallo::nuevo(Causa::Protocolo, "el motor de copias se reinició"));
        }
        let chip = self.chip;
        self.modulo.armar(&chip);
        for c in self.clientes.values_mut() {
            c.hilo.armar(&chip);
        }
        self.habilitar(mmio)
    }

    /// Tras dormir: la GGTT y el motor.
    pub fn reanudar(&mut self, mmio: &Mmio, gestor: &mut Gestor) -> Result<(), Fallo> {
        gestor.reponer(mmio, &self.estado);
        gestor.reponer(mmio, &self.modulo.estado);
        gestor.reponer(mmio, &self.modulo.anillo);
        for c in self.clientes.values() {
            gestor.reponer(mmio, &c.hilo.estado);
            gestor.reponer(mmio, &c.hilo.anillo);
            gestor.reponer(mmio, &c.lote);
        }
        self.reiniciar(mmio)
    }
}

/// Escribe en `estado` (las páginas de un contexto) la imagen sin estrenar del
/// motor cuyos registros empiezan en `base`, con su anillo vacío de `largo`
/// bytes. Vale para copias, video y mejora de video.
pub(crate) fn imagen_de_contexto(estado: &Vista, chip: &Chip, base: u32, anillo_ggtt: u64, largo: u64, raiz: u64) {
    let poner = |indice: usize, v: u32| estado.escribir32(ESTADO + indice * 4, v);
    estado.poner_cero();
    let (grupos, huecos): (&[&[u32]], &[usize]) = if chip.graficos >= 1200 {
        (&OFFSETS_GEN12, &HUECOS_GEN12)
    } else {
        (&OFFSETS_GEN9, &HUECOS_GEN9)
    };
    let gen11 = chip.graficos >= 1100;
    let mut i = 0;
    for (registros, &hueco) in grupos.iter().zip(huecos) {
        i += hueco;
        let relativo = if gen11 { MI_LRI_RELATIVO } else { 0 };
        poner(i, MI_LOAD_REGISTER_IMM | (2 * registros.len() as u32 - 1) | MI_LRI_FORZADO | relativo);
        i += 1;
        for &r in *registros {
            poner(i, base + r);
            i += 2;
        }
    }
    poner(i, MI_BATCH_BUFFER_END | u32::from(gen11));

    // Sin restaurar el estado del motor la primera vez; en gen9, además, que
    // lo guarde y sin contexto del repartidor de recursos.
    let mut control = con_mascara(1 << 3 | 1 << 0);
    if !gen11 {
        control |= sin_mascara(1 << 2 | 1 << 1);
    }
    poner(CTX_CONTROL, control);
    poner(CTX_HEAD, 0);
    poner(CTX_TAIL, 0);
    poner(CTX_START, anillo_ggtt as u32);
    poner(CTX_CTL, (largo - PAGINA) as u32 | 1);
    poner(CTX_PDP0_ALTO, (raiz >> 32) as u32);
    poner(CTX_PDP0_BAJO, raiz as u32);
    let modo = if chip.graficos >= 1200 { 0x61 } else { 0x55 };
    poner(modo, sin_mascara(STOP_RING));
}

/// Apunta en el contexto la cola nueva de su anillo, en bytes.
pub(crate) fn poner_cola(estado: &Vista, cola: u32) {
    estado.escribir32(ESTADO + CTX_TAIL * 4, cola);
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

/// Reinicia el motor de `base` por su dominio `grdom`: deja de ejecutar y de
/// tocar memoria. Con los motores despiertos.
pub(crate) fn reiniciar_anillo(mmio: &Mmio, base: u32, grdom: u32, cual: &str) -> Result<(), Fallo> {
    let ctl = base + RING_RESET_CTL;
    let estado = mmio.leer(ctl);
    // Ante un fallo catastrófico se salta el pedido de listo.
    let (pedido, mascara, esperado) = if estado & RESET_CATASTROFE != 0 {
        (RESET_CATASTROFE, RESET_CATASTROFE, 0)
    } else {
        (RESET_PEDIDO, RESET_LISTO, RESET_LISTO)
    };
    mmio.escribir(ctl, con_mascara(pedido));
    // Si no contesta se reinicia igual.
    let _ = mmio.esperar("el motor listo para reiniciarse", ctl, mascara, esperado, 700);
    mmio.escribir(GDRST, grdom);
    let fin = mmio.esperar(&format!("el reinicio del motor {cual}"), GDRST, grdom, 0, 100_000);
    mmio.escribir(ctl, sin_mascara(RESET_PEDIDO));
    fin.map(|_| ())
}

fn sin_cliente(id: u32) -> Fallo {
    Fallo::nuevo(Causa::Argumento, format!("no hay un espacio {id}"))
}
