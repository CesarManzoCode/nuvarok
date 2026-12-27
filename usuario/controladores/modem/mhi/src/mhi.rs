//! El lado del equipo de MHI (*Modem Host Interface*), el enlace de los módems
//! de Qualcomm por PCIe: anillos de transferencia por canal, anillos de
//! eventos, un anillo de órdenes y un contexto en memoria para cada uno.
//! Registros y formatos, en la ficha I-106.
//!
//! Los anillos caben en una página. El búfer de cada elemento es el de su mismo
//! índice: como las terminaciones llegan en orden, no hace falta llevar cuál es
//! de cuál.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca::Aparato;
use biblioteca::tiempo::monotonico;
use controlador::pci::dma::{self, Coherente, Dma};
use controlador::pci::{Registros, Vectores};
use controlador::{Avisos, Causa, Fallo, Firmware, espera};

mod reg {
    pub const MHIREGLEN: usize = 0x00;
    pub const MHIVER: usize = 0x08;
    pub const MHICFG: usize = 0x10;
    pub const CHDBOFF: usize = 0x18;
    pub const ERDBOFF: usize = 0x20;
    pub const BHIOFF: usize = 0x28;
    pub const MHICTRL: usize = 0x38;
    pub const MHISTATUS: usize = 0x48;
    pub const CCABAP: usize = 0x58;
    pub const ECABAP: usize = 0x60;
    pub const CRCBAP: usize = 0x68;
    pub const CRDB: usize = 0x70;
    pub const CTRLBASE: usize = 0x80;
    pub const CTRLLIMITE: usize = 0x88;
    pub const DATABASE: usize = 0x98;
    pub const DATALIMITE: usize = 0xa0;
    pub const REINICIO_SOC: usize = 0xb0;
    /// Desde `BHIOFF`.
    pub const BHI_IMGADDR_BAJA: usize = 0x08;
    pub const BHI_IMGADDR_ALTA: usize = 0x0c;
    pub const BHI_IMGSIZE: usize = 0x10;
    pub const BHI_IMGTXDB: usize = 0x18;
    pub const BHI_INTVEC: usize = 0x20;
    pub const BHI_EXECENV: usize = 0x28;
    pub const BHI_STATUS: usize = 0x2c;
    pub const BHI_ERRCODE: usize = 0x30;
    pub const BHI_ERRDBG1: usize = 0x34;
    /// Lo que hay que tener de BHI para subir una imagen.
    pub const BHI_LARGO: usize = 0x40;
}

const RESET: u32 = 1 << 1;
const LISTO: u32 = 1;
const SYSERR: u32 = 1 << 2;
const ESTADO_MASCARA: u32 = 0xff << 8;

pub mod estado {
    pub const RESET: u32 = 0;
    pub const M0: u32 = 2;
    pub const M3: u32 = 5;
    pub const SYS_ERR: u32 = 0xff;
}

/// Entornos de ejecución: el cargador de la ROM, el firmware principal y el
/// modo de descarga de emergencia.
const EE_PBL: u32 = 0;
const EE_AMSS: u32 = 2;
const EE_EDL: u32 = 6;
/// Cuánto puede tardar el módem en tomar la imagen y en arrancarla.
const PLAZO_IMAGEN_US: u64 = 30_000_000;

mod paquete {
    pub const TRANSFERENCIA: u32 = 0x02;
    pub const DETENER_CANAL: u32 = 0x11;
    pub const ARRANCAR_CANAL: u32 = 0x12;
    pub const CAMBIO_ESTADO: u32 = 0x20;
    pub const ORDEN_TERMINADA: u32 = 0x21;
    pub const EVENTO_TRANSFERENCIA: u32 = 0x22;
}

mod codigo {
    pub const BIEN: u32 = 1;
    pub const FIN_TRANSFERENCIA: u32 = 2;
    pub const DESBORDE: u32 = 3;
    pub const FIN_BLOQUE: u32 = 4;
    pub const SIN_ELEMENTOS: u32 = 5;
    pub const MODO_TIMBRE: u32 = 6;
}

/// Canales que lleva la tabla de contextos.
const CANALES: usize = 128;
/// Timbre que mantiene despierto al aparato.
const TIMBRE_DESPERTAR: usize = 127;
/// Bytes de un contexto (de canal, de eventos o de órdenes).
const CONTEXTO: usize = 44;
const ELEMENTO: usize = 16;
/// Ráfaga de timbres: apagada y encendida.
const BRST_NO: u32 = 2;
const BRST_SI: u32 = 3;
const PLAZO_US: u64 = 10_000_000;
const PLAZO_LISTO_US: u64 = 30_000_000;

/// Escribe un valor de 64 bits en memoria que puede no estar alineada a 8.
fn poner64(m: &Coherente, d: usize, v: u64) {
    m.escribir::<u32>(d, v as u32);
    m.escribir::<u32>(d + 4, (v >> 32) as u32);
}

fn leer64(m: &Coherente, d: usize) -> u64 {
    u64::from(m.leer32(d)) | u64::from(m.leer32(d + 4)) << 32
}

/// Un anillo de elementos de 16 bytes.
struct Anillo {
    memoria: Coherente,
    n: usize,
    lee: usize,
    escribe: usize,
}

impl Anillo {
    fn nuevo(dma: &Dma, n: usize) -> Result<Anillo, Fallo> {
        Ok(Anillo { memoria: dma.coherente(n * ELEMENTO)?, n, lee: 0, escribe: 0 })
    }

    fn base(&self) -> u64 {
        self.memoria.bus()
    }

    fn direccion(&self, i: usize) -> u64 {
        self.memoria.bus() + (i * ELEMENTO) as u64
    }

    /// El índice de una dirección que dio el aparato, si es de este anillo.
    fn indice(&self, direccion: u64) -> Option<usize> {
        let d = usize::try_from(direccion.checked_sub(self.base())?).ok()?;
        (d % ELEMENTO == 0 && d / ELEMENTO < self.n).then_some(d / ELEMENTO)
    }

    fn en_uso(&self) -> usize {
        (self.escribe + self.n - self.lee) % self.n
    }

    fn lleno(&self) -> bool {
        self.en_uso() + 1 >= self.n
    }

    fn poner(&mut self, puntero: u64, d0: u32, d1: u32) {
        let en = self.escribe * ELEMENTO;
        poner64(&self.memoria, en, puntero);
        self.memoria.escribir::<u32>(en + 8, d0);
        self.memoria.escribir::<u32>(en + 12, d1);
        self.escribe = (self.escribe + 1) % self.n;
    }

    fn elemento(&self, i: usize) -> (u64, u32, u32) {
        let en = i * ELEMENTO;
        (leer64(&self.memoria, en), self.memoria.leer32(en + 8), self.memoria.leer32(en + 12))
    }
}

struct Eventos {
    anillo: Anillo,
    /// Los de datos se llenan solo ya en marcha.
    hardware: bool,
}

/// Lo que se pide de un canal.
pub struct Pedido {
    pub numero: u8,
    /// Del módem hacia el equipo.
    pub entrada: bool,
    pub elementos: usize,
    pub bytes: usize,
    pub eventos: usize,
    /// Los de datos por hardware usan ráfaga de timbres.
    pub hardware: bool,
}

struct Canal {
    numero: u8,
    entrada: bool,
    eventos: usize,
    brst: u32,
    hay_que_timbrar: bool,
    anillo: Anillo,
    bufers: Vec<Coherente>,
    bytes: usize,
    andando: bool,
}

/// Lo que dio una pasada por los eventos.
#[derive(Default)]
pub struct Pasada {
    /// Por canal de entrada, lo que llegó.
    pub llegado: VecDeque<(u8, Vec<u8>)>,
    /// Se liberó lugar para escribir.
    pub hay_lugar: bool,
    /// El módem se cayó: hay que arrancarlo de nuevo.
    pub caido: bool,
}

pub struct Mhi {
    regs: Registros,
    dma: Dma,
    vectores: Vectores,
    bhi: usize,
    timbres_canal: usize,
    timbres_eventos: usize,
    contexto_canales: Coherente,
    contexto_eventos: Coherente,
    contexto_ordenes: Coherente,
    eventos: Vec<Eventos>,
    ordenes: Anillo,
    canales: Vec<Canal>,
    /// Resultado de las órdenes terminadas: (canal, código).
    terminadas: Vec<(u8, u32)>,
    /// El último estado que avisó el aparato.
    avisado: u32,
    pub version: u32,
    pub errores: u32,
    /// El cargador que se le sube si espera uno en la ROM.
    cargador: Option<(Firmware, &'static str)>,
    /// La imagen subida: se conserva por si el módem la sigue leyendo.
    imagen: Option<Coherente>,
}

/// Elementos de los anillos de eventos: control y los dos de datos.
const EVENTOS: [(usize, bool); 3] = [(128, false), (256, true), (256, true)];
const ORDENES: usize = 128;

impl Mhi {
    pub fn nuevo(aparato: &Aparato, avisos: &Avisos, primer_aviso: u32) -> Result<Mhi, Fallo> {
        let regs = Registros::bar(aparato, 0, 0x100)?;
        // El módem solo admite direcciones de 32 bits.
        let dma = Dma::nuevo(aparato, 32)?;
        let vectores = Vectores::pedir(aparato, avisos, primer_aviso, 1 + EVENTOS.len() as u32, 1)?;
        let contexto_canales = dma.coherente(CANALES * CONTEXTO)?;
        let contexto_eventos = dma.coherente(EVENTOS.len() * CONTEXTO)?;
        let contexto_ordenes = dma.coherente(CONTEXTO)?;
        let mut eventos = Vec::new();
        for (n, hardware) in EVENTOS {
            eventos.push(Eventos { anillo: Anillo::nuevo(&dma, n)?, hardware });
        }
        let ordenes = Anillo::nuevo(&dma, ORDENES)?;
        Ok(Mhi {
            regs,
            dma,
            vectores,
            bhi: 0,
            timbres_canal: 0,
            timbres_eventos: 0,
            contexto_canales,
            contexto_eventos,
            contexto_ordenes,
            eventos,
            ordenes,
            canales: Vec::new(),
            terminadas: Vec::new(),
            avisado: estado::RESET,
            version: 0,
            errores: 0,
            cargador: None,
            imagen: None,
        })
    }

    /// El archivo que este módem espera del equipo para arrancar.
    pub fn con_cargador(&mut self, firmware: Firmware, nombre: &'static str) {
        self.cargador = Some((firmware, nombre));
    }

    /// Sube el cargador por BHI (una sola transferencia contigua).
    fn subir(&mut self, bhi: usize) -> Result<(), Fallo> {
        let Some((firmware, nombre)) = &self.cargador else {
            return Ok(());
        };
        if bhi + reg::BHI_LARGO > self.regs.largo() {
            return Err(Fallo::protocolo(format!("BHI no cabe en los registros: {:#x}", bhi)));
        }
        let datos = firmware.leer(nombre)?;
        if datos.is_empty() {
            return Err(Fallo::protocolo(format!("el firmware «{}» está vacío", nombre)));
        }
        let memoria = self.dma.coherente(datos.len())?;
        memoria.copiar_a(0, &datos);
        dma::publicar();
        // La secuencia no puede ser cero (30 bits).
        let secuencia = (monotonico() as u32 & 0x3fff_ffff) | 1;
        self.regs.escribir32(bhi + reg::BHI_STATUS, 0);
        self.regs.escribir32(bhi + reg::BHI_IMGADDR_ALTA, (memoria.bus() >> 32) as u32);
        self.regs.escribir32(bhi + reg::BHI_IMGADDR_BAJA, memoria.bus() as u32);
        self.regs.escribir32(bhi + reg::BHI_IMGSIZE, datos.len() as u32);
        self.regs.escribir32(bhi + reg::BHI_IMGTXDB, secuencia);
        self.imagen = Some(memoria);
        // Bits 30 y 31: 2 es bien, 3 es error.
        let estado = || self.regs.leer32(bhi + reg::BHI_STATUS) >> 30;
        if !espera::hasta(PLAZO_IMAGEN_US, || estado() != 0) {
            return Err(Fallo::protocolo(format!("el módem no terminó de tomar «{}»", nombre)));
        }
        if estado() != 2 {
            return Err(Fallo::protocolo(format!(
                "el módem rechazó «{}»: código {:#x}, detalle {:#x}",
                nombre,
                self.regs.leer32(bhi + reg::BHI_ERRCODE),
                self.regs.leer32(bhi + reg::BHI_ERRDBG1)
            )));
        }
        Ok(())
    }

    pub fn interrupciones(&self) -> (&'static str, u32) {
        (self.vectores.nombre(), self.vectores.cantidad())
    }

    pub fn confirmar(&self, vector: u32) -> Result<(), Fallo> {
        self.vectores.confirmar(vector)
    }

    pub fn ausente(&self) -> bool {
        self.regs.ausente(reg::MHIREGLEN)
    }

    pub fn estado_actual(&self) -> u32 {
        (self.regs.leer32(reg::MHISTATUS) & ESTADO_MASCARA) >> 8
    }

    pub fn caido(&self) -> bool {
        let s = self.regs.leer32(reg::MHISTATUS);
        !self.ausente() && (s & SYSERR != 0 || (s & ESTADO_MASCARA) >> 8 == estado::SYS_ERR)
    }

    fn fijar_estado(&self, e: u32) {
        let v = self.regs.leer32(reg::MHICTRL) & !ESTADO_MASCARA;
        self.regs.escribir32(reg::MHICTRL, v | (e << 8));
    }

    /// La parte alta se escribe antes que la baja, que es la que dispara.
    fn par(&self, d: usize, v: u64) {
        self.regs.escribir32(d + 4, (v >> 32) as u32);
        self.regs.escribir32(d, v as u32);
    }

    fn timbre(&self, d: usize, v: u64) {
        dma::publicar();
        self.par(d, v);
    }

    /// Reinicia la máquina MHI del aparato: deja de tocar la memoria.
    pub fn parar(&mut self) -> Result<(), Fallo> {
        if self.ausente() {
            return Ok(());
        }
        let v = self.regs.leer32(reg::MHICTRL);
        self.regs.escribir32(reg::MHICTRL, v | RESET);
        for c in &mut self.canales {
            c.andando = false;
        }
        espera::exigir("el reinicio de MHI", PLAZO_US, || self.regs.leer32(reg::MHICTRL) & RESET == 0)
    }

    /// Reinicia el chip entero.
    pub fn reiniciar_chip(&mut self) {
        self.regs.escribir32(reg::REINICIO_SOC, 1);
    }

    /// De como esté a M0, con los canales pedidos en marcha.
    pub fn arrancar(&mut self, pedidos: &[Pedido]) -> Result<(), Fallo> {
        if self.ausente() {
            return Err(Fallo::ausente("arrancar MHI"));
        }
        let largo = self.regs.leer32(reg::MHIREGLEN) as usize;
        if largo < 0x100 || largo > self.regs.largo() {
            return Err(Fallo::protocolo(format!("los registros de MHI dicen medir {:#x} bytes", largo)));
        }
        self.version = self.regs.leer32(reg::MHIVER);
        // Lo que dejó el arranque o una vez anterior se descarta.
        let s = self.regs.leer32(reg::MHISTATUS);
        if (s & ESTADO_MASCARA) >> 8 != estado::RESET || s & SYSERR != 0 {
            self.parar()?;
        }
        let bhi = self.regs.leer32(reg::BHIOFF) as usize;
        if bhi < 0x100 || bhi + reg::BHI_EXECENV + 4 > self.regs.largo() {
            return Err(Fallo::protocolo(format!("BHIOFF fuera de los registros: {:#x}", bhi)));
        }
        self.bhi = bhi;
        self.regs.escribir32(bhi + reg::BHI_INTVEC, 0);
        espera::exigir("que MHI salga del reinicio", PLAZO_US, || self.regs.leer32(reg::MHICTRL) & RESET == 0)?;
        espera::exigir("que el módem esté listo", PLAZO_LISTO_US, || self.regs.leer32(reg::MHISTATUS) & LISTO != 0)?;
        // En la ROM, los que no traen su arranque en la memoria del módem lo
        // esperan del equipo.
        if self.regs.leer32(bhi + reg::BHI_EXECENV) == EE_PBL {
            self.subir(bhi)?;
        }
        if !espera::hasta(PLAZO_IMAGEN_US, || self.regs.leer32(bhi + reg::BHI_EXECENV) == EE_AMSS) {
            let entorno = self.regs.leer32(bhi + reg::BHI_EXECENV);
            return Err(Fallo::no_soportado(&match entorno {
                EE_PBL => String::from(
                    "el módem sigue en su ROM y no hay cargador conocido para este modelo: hay que grabarle el firmware",
                ),
                EE_EDL => String::from(
                    "el módem está en descarga de emergencia (EDL): hay que grabarle el firmware con la herramienta de su fabricante",
                ),
                e => format!("el módem quedó en el entorno {} y no en su firmware principal", e),
            }));
        }

        let canales = self.regs.leer32(reg::CHDBOFF) as usize;
        let eventos = self.regs.leer32(reg::ERDBOFF) as usize;
        let cabe = |base: usize, n: usize| base >= 0x100 && base.checked_add(n * 8).is_some_and(|f| f <= self.regs.largo());
        if !cabe(canales, TIMBRE_DESPERTAR + 1) || !cabe(eventos, EVENTOS.len()) {
            return Err(Fallo::protocolo("los timbres caen fuera de los registros"));
        }
        self.timbres_canal = canales;
        self.timbres_eventos = eventos;

        self.preparar_contextos(pedidos)?;
        for (d, v) in [
            (reg::CCABAP, self.contexto_canales.bus()),
            (reg::ECABAP, self.contexto_eventos.bus()),
            (reg::CRCBAP, self.contexto_ordenes.bus()),
            (reg::CTRLBASE, 0),
            (reg::DATABASE, 0),
            (reg::CTRLLIMITE, u64::from(u32::MAX)),
            (reg::DATALIMITE, u64::from(u32::MAX)),
        ] {
            self.par(d, v);
        }
        // Anillos de eventos (bits 16 a 23) y cuántos son de hardware (24 a 31).
        let de_hardware = EVENTOS.iter().filter(|e| e.1).count() as u32;
        let cfg = self.regs.leer32(reg::MHICFG) & 0x0000_ffff;
        self.regs.escribir32(reg::MHICFG, cfg | (EVENTOS.len() as u32) << 16 | de_hardware << 24);

        self.avisado = estado::RESET;
        self.llenar_eventos(false);
        self.fijar_estado(estado::M0);
        self.esperar_estado(estado::M0)?;
        self.llenar_eventos(true);
        // Que no se duerma a media conversación.
        self.timbre(self.timbres_canal + 8 * TIMBRE_DESPERTAR, 1);
        for i in 0..self.canales.len() {
            self.arrancar_canal(i)?;
        }
        Ok(())
    }

    fn preparar_contextos(&mut self, pedidos: &[Pedido]) -> Result<(), Fallo> {
        self.contexto_canales.poner_cero(0, CANALES * CONTEXTO);
        for (i, e) in self.eventos.iter_mut().enumerate() {
            e.anillo.lee = 0;
            e.anillo.escribe = 0;
            e.anillo.memoria.poner_cero(0, e.anillo.n * ELEMENTO);
            let en = i * CONTEXTO;
            let c = &self.contexto_eventos;
            // Moderación en milisegundos en los de datos; anillo válido; vector.
            let moderacion: u32 = if e.hardware { 1 } else { 0 };
            c.escribir::<u32>(en, moderacion << 16);
            c.escribir::<u32>(en + 4, 1);
            let vector = if self.vectores.cantidad() > EVENTOS.len() as u32 { i as u32 + 1 } else { 0 };
            c.escribir::<u32>(en + 8, vector);
            for (d, v) in [(12, e.anillo.base()), (20, (e.anillo.n * ELEMENTO) as u64), (28, e.anillo.base()), (36, e.anillo.base())] {
                poner64(c, en + d, v);
            }
        }
        self.ordenes.lee = 0;
        self.ordenes.escribe = 0;
        let base = self.ordenes.base();
        self.contexto_ordenes.poner_cero(0, CONTEXTO);
        for (d, v) in [(12, base), (20, (ORDENES * ELEMENTO) as u64), (28, base), (36, base)] {
            poner64(&self.contexto_ordenes, d, v);
        }
        self.terminadas.clear();

        // La memoria de los canales se pide una sola vez.
        if self.canales.is_empty() {
            for p in pedidos {
                let mut bufers = Vec::new();
                for _ in 0..p.elementos {
                    bufers.push(self.dma.coherente(p.bytes)?);
                }
                self.canales.push(Canal {
                    numero: p.numero,
                    entrada: p.entrada,
                    eventos: p.eventos.min(EVENTOS.len() - 1),
                    brst: if p.hardware { BRST_SI } else { BRST_NO },
                    hay_que_timbrar: true,
                    anillo: Anillo::nuevo(&self.dma, p.elementos)?,
                    bufers,
                    bytes: p.bytes,
                    andando: false,
                });
            }
        }
        for c in &mut self.canales {
            c.andando = false;
            let en = usize::from(c.numero) * CONTEXTO;
            // Estado deshabilitado y ráfaga; sentido (1 hacia el módem, 2 desde).
            self.contexto_canales.escribir::<u32>(en, c.brst << 8);
            self.contexto_canales.escribir::<u32>(en + 4, if c.entrada { 2 } else { 1 });
            self.contexto_canales.escribir::<u32>(en + 8, c.eventos as u32);
        }
        dma::publicar();
        Ok(())
    }

    /// Entrega al aparato todos los elementos libres de sus anillos de eventos.
    fn llenar_eventos(&mut self, hardware: bool) {
        for i in 0..self.eventos.len() {
            if self.eventos[i].hardware != hardware {
                continue;
            }
            let a = &mut self.eventos[i].anillo;
            a.escribe = a.n - 1;
            let wp = a.direccion(a.escribe);
            poner64(&self.contexto_eventos, i * CONTEXTO + 36, wp);
            self.timbre(self.timbres_eventos + 8 * i, wp);
        }
    }

    fn esperar_estado(&mut self, e: u32) -> Result<(), Fallo> {
        let mut pasada = Pasada::default();
        let listo = espera::hasta(PLAZO_US, || {
            self.pasada(&mut pasada);
            self.avisado == e || self.estado_actual() == e
        });
        if listo { Ok(()) } else { Err(Fallo::plazo(&format!("que MHI llegue al estado {} (está en {})", e, self.estado_actual()))) }
    }

    fn orden(&mut self, canal: u8, tipo: u32) -> Result<(), Fallo> {
        if self.ordenes.lleno() {
            return Err(Fallo::nuevo(Causa::Lleno, "el anillo de órdenes de MHI está lleno"));
        }
        self.terminadas.retain(|t| t.0 != canal);
        self.ordenes.poner(0, 0, u32::from(canal) << 24 | tipo << 16);
        let wp = self.ordenes.direccion(self.ordenes.escribe);
        dma::publicar();
        poner64(&self.contexto_ordenes, 36, wp);
        self.timbre(reg::CRDB, wp);
        let mut pasada = Pasada::default();
        let mut codigo = None;
        espera::hasta(PLAZO_US, || {
            self.pasada(&mut pasada);
            codigo = self.terminadas.iter().find(|t| t.0 == canal).map(|t| t.1);
            codigo.is_some()
        });
        match codigo {
            Some(codigo::BIEN) => Ok(()),
            Some(c) => Err(Fallo::nuevo(Causa::Rechazado, format!("el módem rechazó la orden {:#x} del canal {} (código {})", tipo, canal, c))),
            None => Err(Fallo::plazo(&format!("la orden {:#x} del canal {}", tipo, canal))),
        }
    }

    fn arrancar_canal(&mut self, i: usize) -> Result<(), Fallo> {
        let c = &mut self.canales[i];
        c.anillo.lee = 0;
        c.anillo.escribe = 0;
        c.hay_que_timbrar = true;
        let en = usize::from(c.numero) * CONTEXTO;
        let (base, largo) = (c.anillo.base(), (c.anillo.n * ELEMENTO) as u64);
        // Habilitado.
        self.contexto_canales.escribir::<u32>(en, c.brst << 8 | 1);
        for (d, v) in [(12, base), (20, largo), (28, base), (36, base)] {
            poner64(&self.contexto_canales, en + d, v);
        }
        let (numero, entrada) = (c.numero, c.entrada);
        dma::publicar();
        self.orden(numero, paquete::ARRANCAR_CANAL)?;
        self.canales[i].andando = true;
        if entrada {
            while !self.canales[i].anillo.lleno() {
                let bytes = self.canales[i].bytes;
                self.encolar(i, bytes);
            }
            self.timbrar(i);
        }
        Ok(())
    }

    /// Pone en el anillo el búfer que toca, con `bytes`.
    fn encolar(&mut self, i: usize, bytes: usize) {
        let c = &mut self.canales[i];
        let Some(b) = c.bufers.get(c.anillo.escribe) else { return };
        let direccion = b.bus();
        // Elemento de transferencia, con aviso al terminar (bit 9).
        c.anillo.poner(direccion, bytes as u32 & 0xffff, paquete::TRANSFERENCIA << 16 | 1 << 9);
        let wp = c.anillo.direccion(c.anillo.escribe);
        dma::publicar();
        poner64(&self.contexto_canales, usize::from(c.numero) * CONTEXTO + 36, wp);
    }

    fn timbrar(&mut self, i: usize) {
        let c = &mut self.canales[i];
        if c.brst == BRST_SI {
            if !c.hay_que_timbrar {
                return;
            }
            c.hay_que_timbrar = false;
        }
        let (numero, wp) = (usize::from(c.numero), c.anillo.direccion(c.anillo.escribe));
        self.timbre(self.timbres_canal + 8 * numero, wp);
    }

    fn lugar(&self, numero: u8) -> Option<usize> {
        self.canales.iter().position(|c| c.numero == numero)
    }

    pub fn hay_lugar(&self, canal: u8) -> bool {
        self.lugar(canal).is_some_and(|i| self.canales[i].andando && !self.canales[i].anillo.lleno())
    }

    pub fn maximo(&self, canal: u8) -> usize {
        self.lugar(canal).map_or(0, |i| self.canales[i].bytes)
    }

    /// `false` si el anillo está lleno.
    pub fn escribir(&mut self, canal: u8, datos: &[u8]) -> Result<bool, Fallo> {
        let i = self.lugar(canal).ok_or_else(|| Fallo::no_soportado("ese canal de MHI"))?;
        let c = &self.canales[i];
        if !c.andando {
            return Err(Fallo::nuevo(Causa::Suspendido, "el canal de MHI no está en marcha"));
        }
        if datos.len() > c.bytes || datos.is_empty() {
            return Err(Fallo::nuevo(Causa::Argumento, "transferencia vacía o más larga que su búfer"));
        }
        if c.anillo.lleno() {
            return Ok(false);
        }
        if let Some(b) = c.bufers.get(c.anillo.escribe) {
            b.copiar_a(0, datos);
        }
        self.encolar(i, datos.len());
        self.timbrar(i);
        Ok(true)
    }

    /// Lee todos los anillos de eventos.
    pub fn pasada(&mut self, r: &mut Pasada) {
        for e in 0..self.eventos.len() {
            self.pasada_de(e, r);
        }
        if self.avisado == estado::SYS_ERR || self.caido() {
            r.caido = true;
        }
    }

    fn pasada_de(&mut self, e: usize, r: &mut Pasada) {
        let rp = leer64(&self.contexto_eventos, e * CONTEXTO + 28);
        let Some(hasta) = self.eventos[e].anillo.indice(rp) else { return };
        dma::recoger();
        let mut hubo = false;
        let mut vueltas = 0;
        while self.eventos[e].anillo.lee != hasta && vueltas < self.eventos[e].anillo.n {
            vueltas += 1;
            hubo = true;
            let i = self.eventos[e].anillo.lee;
            let (puntero, d0, d1) = self.eventos[e].anillo.elemento(i);
            self.evento(puntero, d0, d1, r);
            let a = &mut self.eventos[e].anillo;
            a.lee = (a.lee + 1) % a.n;
            a.escribe = (a.escribe + 1) % a.n;
            let wp = a.direccion(a.escribe);
            poner64(&self.contexto_eventos, e * CONTEXTO + 36, wp);
        }
        if hubo {
            let a = &self.eventos[e].anillo;
            let wp = a.direccion(a.escribe);
            self.timbre(self.timbres_eventos + 8 * e, wp);
        }
    }

    fn evento(&mut self, puntero: u64, d0: u32, d1: u32, r: &mut Pasada) {
        let codigo = d0 >> 24;
        match (d1 >> 16) & 0xff {
            paquete::CAMBIO_ESTADO => self.avisado = d0 >> 24,
            paquete::ORDEN_TERMINADA => {
                if let Some(i) = self.ordenes.indice(puntero) {
                    let (_, _, orden) = self.ordenes.elemento(i);
                    self.ordenes.lee = (i + 1) % self.ordenes.n;
                    self.terminadas.push(((orden >> 24) as u8, codigo));
                }
            }
            paquete::EVENTO_TRANSFERENCIA => {
                let Some(c) = self.lugar((d1 >> 24) as u8) else { return };
                match codigo {
                    codigo::FIN_TRANSFERENCIA | codigo::FIN_BLOQUE | codigo::DESBORDE => {
                        self.terminadas_hasta(c, puntero, (d0 & 0xffff) as usize, codigo == codigo::DESBORDE, r)
                    }
                    codigo::SIN_ELEMENTOS | codigo::MODO_TIMBRE => {
                        self.canales[c].hay_que_timbrar = true;
                        if self.canales[c].anillo.en_uso() != 0 {
                            self.timbrar(c);
                        }
                    }
                    _ => self.errores = self.errores.saturating_add(1),
                }
            }
            _ => {}
        }
    }

    /// Da por terminados los elementos del canal hasta el de `puntero`.
    fn terminadas_hasta(&mut self, c: usize, puntero: u64, largo: usize, desborde: bool, r: &mut Pasada) {
        let Some(ultimo) = self.canales[c].anillo.indice(puntero) else {
            self.errores = self.errores.saturating_add(1);
            return;
        };
        // Tiene que estar entre los entregados.
        let a = &self.canales[c].anillo;
        if (ultimo + a.n - a.lee) % a.n >= a.en_uso() {
            self.errores = self.errores.saturating_add(1);
            return;
        }
        loop {
            let canal = &self.canales[c];
            let i = canal.anillo.lee;
            let (entrada, numero, bytes) = (canal.entrada, canal.numero, canal.bytes);
            if entrada && !desborde {
                let n = if i == ultimo { largo.min(bytes) } else { bytes };
                let mut d = vec![0u8; n];
                if let Some(b) = canal.bufers.get(i) {
                    b.copiar_de(0, &mut d);
                }
                r.llegado.push_back((numero, d));
            } else if desborde {
                self.errores = self.errores.saturating_add(1);
            }
            let a = &mut self.canales[c].anillo;
            a.lee = (a.lee + 1) % a.n;
            if entrada {
                self.encolar(c, bytes);
                self.timbrar(c);
            } else {
                r.hay_lugar = true;
            }
            if i == ultimo {
                break;
            }
        }
    }

    /// A M3: el módem deja de usar el enlace y conserva su estado.
    pub fn dormir(&mut self) -> Result<(), Fallo> {
        self.fijar_estado(estado::M3);
        self.esperar_estado(estado::M3)
    }

    /// De M3 a M0. `false` si perdió el estado (se quedó sin energía).
    pub fn despertar(&mut self) -> Result<bool, Fallo> {
        if self.estado_actual() != estado::M3 {
            return Ok(false);
        }
        self.fijar_estado(estado::M0);
        self.esperar_estado(estado::M0)?;
        self.timbre(self.timbres_canal + 8 * TIMBRE_DESPERTAR, 1);
        for i in 0..self.canales.len() {
            self.canales[i].hay_que_timbrar = true;
            if self.canales[i].anillo.en_uso() != 0 {
                self.timbrar(i);
            }
        }
        Ok(true)
    }

    /// Detiene un canal antes de soltarlo.
    pub fn detener(&mut self, canal: u8) -> Result<(), Fallo> {
        let Some(i) = self.lugar(canal) else { return Ok(()) };
        if !self.canales[i].andando {
            return Ok(());
        }
        self.canales[i].andando = false;
        self.orden(canal, paquete::DETENER_CANAL)
    }
}
