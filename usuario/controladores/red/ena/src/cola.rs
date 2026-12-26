//! Las colas de envío y recepción de un ENA. Cada una son dos anillos: el de
//! envío (SQ), en memoria del equipo o del aparato (LLQ), y el de terminaciones
//! (CQ). La fase de cada entrada dice si ya es del otro lado.

use alloc::collections::VecDeque;
use alloc::vec;
use alloc::vec::Vec;

use controlador::familias::red::{ErrorTx, Suma, Trama};
use controlador::pci::{Coherente, Dma, Registros, Tramos, dma};
use controlador::{Causa, Fallo};
use rednube::Vigia;

use crate::regs::motivo;

const DESC: usize = 16;
pub const TERMINADA_TX: usize = 8;
pub const TERMINADA_RX: usize = 16;
pub const BUFER_RX: usize = 4096;
/// Descriptores que puede ocupar una trama recibida.
const MAX_PARTES: usize = 32;
/// Lo más que se admite de una línea de LLQ.
pub const MAX_LINEA: usize = 256;
const MINIMO_TRAMA: usize = 60;

const META: u32 = 1 << 23;
const PRIMERO: u32 = 1 << 26;
const ULTIMO: u32 = 1 << 27;
const PEDIR_FIN: u32 = 1 << 28;

/// Anillo de terminaciones.
pub struct Cq {
    pub memoria: Coherente,
    profundidad: u16,
    cabeza: u16,
    fase: u8,
    /// El número que le dio el aparato.
    pub idx: u16,
    /// Registro con el que se vuelve a permitir su interrupción.
    pub destapar: usize,
}

impl Cq {
    fn nueva(dma: &Dma, profundidad: u16, ancho: usize) -> Result<Cq, Fallo> {
        let memoria = dma.coherente(usize::from(profundidad) * ancho)?;
        Ok(Cq { memoria, profundidad, cabeza: 0, fase: 1, idx: 0, destapar: 0 })
    }

    fn posicion(&self) -> usize {
        usize::from(self.cabeza & (self.profundidad - 1))
    }

    fn avanzar(&mut self) {
        self.cabeza = self.cabeza.wrapping_add(1);
        if self.cabeza & (self.profundidad - 1) == 0 {
            self.fase ^= 1;
        }
    }
}

/// Cómo quedó configurada la cola de baja latencia.
#[derive(Clone, Copy, Debug)]
pub struct Llq {
    /// Bytes de cada línea.
    pub linea: usize,
    /// Descriptores que van antes de la cabecera en la primera línea.
    pub antes: usize,
    /// Descriptores en cada línea siguiente.
    pub por_linea: usize,
    /// Cada envío lleva su descriptor de datos previos.
    pub sin_cache_meta: bool,
    /// Líneas que se pueden dar entre dos timbres; 0 sin tope.
    pub rafaga: u16,
}

impl Llq {
    /// Bytes de cabecera que se empujan junto a los descriptores.
    pub fn cabecera(&self) -> usize {
        self.linea.saturating_sub(self.antes * DESC)
    }
}

/// Lo que dice el descriptor previo de un envío con descargas.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Meta {
    pub mss: u16,
    pub largo_l3: u8,
    pub desde_l3: u8,
    pub palabras_l4: u8,
}

/// Lo que se le pide al aparato en un envío.
#[derive(Default)]
pub struct Pedido {
    /// Hay descargas: valen `meta` y `control`.
    pub descarga: bool,
    pub meta: Meta,
    /// Protocolos y banderas de sumas y segmentación del descriptor.
    pub control: u32,
    /// Cabeceras retocadas que sustituyen al comienzo de la trama.
    pub cabeceras: Vec<u8>,
}

struct Vuelo {
    entradas: u16,
    gasto: usize,
    hecho: bool,
}

pub struct ColaTx {
    pub cq: Cq,
    pub sq: u16,
    pub timbre: usize,
    pub profundidad: u16,
    /// En memoria del equipo: el anillo de descriptores.
    anillo: Option<Coherente>,
    llq: Option<Llq>,
    /// Dónde está la cola en el BAR de memoria del aparato.
    pub desde_llq: usize,
    cola: u16,
    acusado: u16,
    fase: u8,
    /// Donde se copian las tramas, una tras otra.
    fifo: Coherente,
    escrito: usize,
    usado: usize,
    libres: Vec<u16>,
    vuelo: Vec<Option<Vuelo>>,
    orden: VecDeque<u16>,
    meta_vista: Meta,
    pub hechos: u64,
    pub vigia: Vigia,
}

impl ColaTx {
    pub fn nueva(dma: &Dma, profundidad: u16, llq: Option<Llq>) -> Result<ColaTx, Fallo> {
        let n = usize::from(profundidad);
        let anillo = match llq {
            Some(_) => None,
            None => Some(dma.coherente(n * DESC)?),
        };
        // La memoria seguida grande puede faltar: con menos también sirve.
        let fifo = dma.coherente(512 * 1024).or_else(|_| dma.coherente(256 * 1024)).or_else(|_| dma.coherente(128 * 1024))?;
        let mut vuelo = Vec::new();
        vuelo.resize_with(n, || None);
        Ok(ColaTx {
            cq: Cq::nueva(dma, profundidad, TERMINADA_TX)?,
            sq: 0,
            timbre: 0,
            profundidad,
            anillo,
            llq,
            desde_llq: 0,
            cola: 0,
            acusado: 0,
            fase: 1,
            fifo,
            escrito: 0,
            usado: 0,
            libres: (0..profundidad).rev().collect(),
            vuelo,
            orden: VecDeque::new(),
            meta_vista: Meta::default(),
            hechos: 0,
            vigia: Vigia::default(),
        })
    }

    /// El anillo en memoria del equipo, si no es LLQ.
    pub fn bus_anillo(&self) -> Option<u64> {
        self.anillo.as_ref().map(Coherente::bus)
    }

    pub fn pendientes(&self) -> usize {
        self.orden.len()
    }

    fn sitio(&self) -> u16 {
        (self.profundidad - 1).saturating_sub(self.cola.wrapping_sub(self.acusado))
    }

    fn avanzar(&mut self) {
        self.cola = self.cola.wrapping_add(1);
        if self.cola & (self.profundidad - 1) == 0 {
            self.fase ^= 1;
        }
    }

    /// Escribe los descriptores (y con LLQ la cabecera) de un envío. Devuelve
    /// las entradas del anillo que ocupó.
    fn poner(&mut self, descs: &[[u32; 4]], cabecera: &[u8], bar: Option<&Registros>) -> u16 {
        let antes = self.cola;
        let mascara = self.profundidad - 1;
        match (self.llq, bar) {
            (Some(llq), Some(bar)) => {
                let mut linea = [0u8; MAX_LINEA];
                let mut caben = llq.antes;
                let mut puestos = 0;
                let inicio = llq.antes * DESC;
                if let Some(d) = linea.get_mut(inicio..inicio + cabecera.len()) {
                    d.copy_from_slice(cabecera);
                }
                for (i, desc) in descs.iter().enumerate() {
                    let mut palabras = *desc;
                    palabras[0] |= u32::from(self.fase) << 24;
                    for (k, p) in palabras.iter().enumerate() {
                        let en = puestos * DESC + k * 4;
                        if let Some(d) = linea.get_mut(en..en + 4) {
                            d.copy_from_slice(&p.to_le_bytes());
                        }
                    }
                    puestos += 1;
                    if puestos == caben || i + 1 == descs.len() {
                        let destino = self.desde_llq + usize::from(self.cola & mascara) * llq.linea;
                        dma::barrera();
                        for (k, trozo) in linea.iter().take(llq.linea).collect::<Vec<_>>().chunks_exact(8).enumerate() {
                            let mut b = [0u8; 8];
                            for (x, y) in b.iter_mut().zip(trozo) {
                                *x = **y;
                            }
                            bar.escribir64(destino + k * 8, u64::from_le_bytes(b));
                        }
                        self.avanzar();
                        linea = [0; MAX_LINEA];
                        caben = llq.por_linea;
                        puestos = 0;
                    }
                }
            }
            _ => {
                for desc in descs {
                    let en = usize::from(self.cola & mascara) * DESC;
                    let fase = u32::from(self.fase) << 24;
                    if let Some(a) = &self.anillo {
                        for (k, p) in desc.iter().enumerate().skip(1) {
                            a.escribir(en + k * 4, *p);
                        }
                        dma::publicar();
                        a.escribir(en, desc[0] | fase);
                    }
                    self.avanzar();
                }
            }
        }
        self.cola.wrapping_sub(antes)
    }

    /// Copia la trama y la describe. Devuelve el valor del timbre.
    pub fn enviar(&mut self, datos: &[u8], pedido: &Pedido, bar: Option<&Registros>) -> Result<u32, ErrorTx> {
        // Un envío ocupa como mucho dos entradas.
        if self.libres.is_empty() || self.sitio() < 3 {
            return Err(ErrorTx::ColaLlena);
        }
        let largo = datos.len().max(MINIMO_TRAMA);
        let hueco = (largo + 63) & !63;
        let total = self.fifo.largo();
        if hueco > total || largo > 0xffff {
            return Err(ErrorTx::Medida);
        }
        let (inicio, perdido) =
            if self.escrito + hueco > total { (0, total - self.escrito) } else { (self.escrito, 0) };
        if self.usado + perdido + hueco > total {
            return Err(ErrorTx::ColaLlena);
        }
        let Some(req) = self.libres.pop() else { return Err(ErrorTx::ColaLlena) };

        if datos.len() < MINIMO_TRAMA {
            self.fifo.poner_cero(inicio, hueco);
        }
        self.fifo.copiar_a(inicio, datos);
        if !pedido.cabeceras.is_empty() && pedido.cabeceras.len() <= datos.len() {
            self.fifo.copiar_a(inicio, &pedido.cabeceras);
        }

        let empujado = self.llq.map_or(0, |l| largo.min(l.cabecera()).min(255));
        let mut cabecera = [0u8; MAX_LINEA];
        self.fifo.copiar_de(inicio, &mut cabecera[..empujado]);
        let resto = largo - empujado;
        let bus = if resto == 0 { 0 } else { self.fifo.bus_en(inicio + empujado) };

        let sin_cache = self.llq.is_some_and(|l| l.sin_cache_meta);
        let con_meta = sin_cache || (pedido.descarga && pedido.meta != self.meta_vista);
        let meta = if pedido.descarga { pedido.meta } else { Meta::default() };
        let id = u32::from(req);
        let mut datos_desc = [
            resto as u32 | (id >> 10 & 0x3f) << 16 | ULTIMO | PEDIR_FIN,
            (id & 0x3ff) << 22 | if pedido.descarga { pedido.control } else { 0 },
            bus as u32,
            (bus >> 32) as u32 & 0xffff | (empujado as u32) << 24,
        ];
        if !con_meta {
            datos_desc[0] |= PRIMERO;
        }
        // Datos previos: extendidos y para guardar en la cola.
        let meta_desc = [
            META | 1 << 14 | 1 << 20 | 1 << 21 | PRIMERO | u32::from(meta.mss >> 10 & 0xf) << 16,
            0,
            u32::from(meta.largo_l3)
                | u32::from(meta.desde_l3) << 8
                | u32::from(meta.palabras_l4 & 0x3f) << 16
                | u32::from(meta.mss & 0x3ff) << 22,
            0,
        ];
        let dos = [meta_desc, datos_desc];
        let descs: &[[u32; 4]] = if con_meta { &dos } else { &dos[1..] };
        let entradas = self.poner(descs, &cabecera[..empujado], bar);
        if con_meta && !sin_cache {
            self.meta_vista = meta;
        }

        if let Some(v) = self.vuelo.get_mut(usize::from(req)) {
            *v = Some(Vuelo { entradas, gasto: perdido + hueco, hecho: false });
        }
        self.orden.push_back(req);
        self.escrito = inicio + hueco;
        self.usado += perdido + hueco;
        dma::publicar();
        Ok(u32::from(self.cola))
    }

    /// Libera lo terminado. `Err` con el motivo de reinicio si el aparato nombra
    /// un envío que no tiene.
    pub fn recoger(&mut self) -> Result<(), u32> {
        loop {
            let palabra = self.cq.memoria.leer32(self.cq.posicion() * TERMINADA_TX);
            if (palabra >> 24) as u8 & 1 != self.cq.fase {
                break;
            }
            dma::recoger();
            let req = usize::from(palabra as u16);
            let Some(Some(v)) = self.vuelo.get_mut(req) else { return Err(motivo::ENVIO_DESCONOCIDO) };
            if v.hecho {
                return Err(motivo::ENVIO_DESCONOCIDO);
            }
            v.hecho = true;
            self.acusado = self.acusado.wrapping_add(v.entradas);
            self.hechos = self.hechos.wrapping_add(1);
            self.cq.avanzar();
            // La memoria se libera en el orden en que se ocupó.
            while let Some(&primero) = self.orden.front() {
                let Some(hueco) = self.vuelo.get_mut(usize::from(primero)) else { break };
                if !hueco.as_ref().is_some_and(|v| v.hecho) {
                    break;
                }
                if let Some(v) = hueco.take() {
                    self.usado = self.usado.saturating_sub(v.gasto);
                }
                self.orden.pop_front();
                self.libres.push(primero);
            }
            if self.orden.is_empty() {
                self.usado = 0;
                self.escrito = 0;
            }
        }
        Ok(())
    }

    pub fn hay_terminadas(&self) -> bool {
        (self.cq.memoria.leer32(self.cq.posicion() * TERMINADA_TX) >> 24) as u8 & 1 == self.cq.fase
    }
}

pub struct ColaRx {
    pub cq: Cq,
    pub sq: u16,
    pub timbre: usize,
    pub profundidad: u16,
    pub anillo: Coherente,
    bufers: Tramos,
    cola: u16,
    acusado: u16,
    fase: u8,
    libres: Vec<u16>,
    puesto: Vec<bool>,
    /// La trama a medio llegar: (búfer, bytes), y dónde empieza en el primero.
    partes: Vec<(u16, u16)>,
    desfase: usize,
    pub errores: u64,
    pub sumas_malas: u64,
}

impl ColaRx {
    pub fn nueva(dma: &Dma, profundidad: u16) -> Result<ColaRx, Fallo> {
        let n = usize::from(profundidad);
        Ok(ColaRx {
            cq: Cq::nueva(dma, profundidad, TERMINADA_RX)?,
            sq: 0,
            timbre: 0,
            profundidad,
            anillo: dma.coherente(n * DESC)?,
            bufers: dma.tramos(n * BUFER_RX)?,
            cola: 0,
            acusado: 0,
            fase: 1,
            libres: (0..profundidad).rev().collect(),
            puesto: vec![false; n],
            partes: Vec::new(),
            desfase: 0,
            errores: 0,
            sumas_malas: 0,
        })
    }

    /// Da al aparato los búferes libres. `Some` con el valor del timbre si dio
    /// alguno.
    pub fn llenar(&mut self) -> Result<Option<u32>, Fallo> {
        let mut dio = false;
        while (self.profundidad - 1) > self.cola.wrapping_sub(self.acusado) {
            let Some(req) = self.libres.pop() else { break };
            let bus = self
                .bufers
                .bus_en(usize::from(req) * BUFER_RX)
                .ok_or_else(|| Fallo::nuevo(Causa::Argumento, "un búfer de recepción quedó fuera de su memoria"))?;
            let en = usize::from(self.cola & (self.profundidad - 1)) * DESC;
            self.anillo.escribir(en + 4, u32::from(req));
            self.anillo.escribir(en + 8, bus as u32);
            self.anillo.escribir(en + 12, (bus >> 32) as u32 & 0xffff);
            dma::publicar();
            // Primero, último y con terminación; la fase en el bit 0.
            let control = 1u32 << 2 | 1 << 3 | 1 << 4 | u32::from(self.fase);
            self.anillo.escribir(en, BUFER_RX as u32 | control << 24);
            if let Some(p) = self.puesto.get_mut(usize::from(req)) {
                *p = true;
            }
            self.cola = self.cola.wrapping_add(1);
            if self.cola & (self.profundidad - 1) == 0 {
                self.fase ^= 1;
            }
            dio = true;
        }
        dma::publicar();
        Ok(dio.then(|| u32::from(self.cola)))
    }

    pub fn hay_trabajo(&self) -> bool {
        (self.cq.memoria.leer32(self.cq.posicion() * TERMINADA_RX) >> 24) as u8 & 1 == self.cq.fase
    }

    fn armar(&mut self, estado: u32, cola: u16, tramas: &mut Vec<Trama>) {
        let largo: usize = self.partes.iter().map(|&(_, n)| usize::from(n)).sum();
        let mut datos = vec![0u8; largo];
        let mut en = 0;
        let mut bien = largo >= rednube::ETH;
        for (i, &(req, n)) in self.partes.iter().enumerate() {
            let desde = if i == 0 { self.desfase } else { 0 };
            let n = usize::from(n);
            match datos.get_mut(en..en + n) {
                Some(d) if desde + n <= BUFER_RX => self.bufers.copiar_de(usize::from(req) * BUFER_RX + desde, d),
                _ => bien = false,
            }
            en += n;
        }
        for &(req, _) in &self.partes {
            self.libres.push(req);
        }
        self.partes.clear();
        if !bien {
            self.errores = self.errores.saturating_add(1);
            return;
        }
        let (l3, l4) = (estado & 0x1f, estado >> 8 & 0x1f);
        let (mala_l3, mala_l4) = (estado & 1 << 13 != 0, estado & 1 << 14 != 0);
        let (fragmento, comprobada) = (estado & 1 << 15 != 0, estado & 1 << 16 != 0);
        let ipv4_mala = l3 == 8 && mala_l3;
        let tcp_udp = l4 == 12 || l4 == 13;
        if ipv4_mala || (tcp_udp && comprobada && mala_l4) {
            self.sumas_malas = self.sumas_malas.saturating_add(1);
        }
        let suma = if !fragmento && !ipv4_mala && tcp_udp && comprobada && !mala_l4 {
            Suma::Bien
        } else {
            Suma::SinComprobar
        };
        tramas.push(Trama { datos, suma, vlan: None, cola });
    }

    /// Recoge hasta `tope` tramas. `Err` con el motivo de reinicio si el aparato
    /// deja un descriptor imposible.
    pub fn recoger(&mut self, cola: u16, tope: usize, tramas: &mut Vec<Trama>) -> Result<(), u32> {
        let mut hechas = 0;
        while hechas < tope {
            let en = self.cq.posicion() * TERMINADA_RX;
            let estado = self.cq.memoria.leer32(en);
            if (estado >> 24) as u8 & 1 != self.cq.fase {
                break;
            }
            dma::recoger();
            let segunda = self.cq.memoria.leer32(en + 4);
            let (largo, req) = (segunda as u16, (segunda >> 16) as u16);
            match self.puesto.get_mut(usize::from(req)) {
                Some(p) if *p => *p = false,
                _ => return Err(motivo::RECEPCION_DESCONOCIDA),
            }
            if (estado & PRIMERO != 0) != self.partes.is_empty() {
                return Err(motivo::ESTADO_INVALIDO);
            }
            if self.partes.is_empty() {
                self.desfase = usize::from((self.cq.memoria.leer32(en + 12) >> 16) as u8);
            }
            if self.partes.len() >= MAX_PARTES {
                return Err(motivo::DEMASIADOS_DESCRIPTORES);
            }
            self.partes.push((req, largo));
            self.acusado = self.acusado.wrapping_add(1);
            self.cq.avanzar();
            if estado & ULTIMO != 0 {
                self.armar(estado, cola, tramas);
                hechas += 1;
            }
        }
        Ok(())
    }
}
