//! MIPI I3C HCI (órdenes de la versión 1, por PIO y sondeo): Intel por PCI, el
//! AMD `1022:444c` y `AMDI5017`. Los datos de una transacción se cargan antes de
//! las órdenes, así que caben los que quepan en las FIFO.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::Aparato as Pci;
use biblioteca::interfaz::Paquete;
use biblioteca::manija::Interrupcion;
use comun_buses::Estado;
use comun_buses::espera::Plazo;
use comun_buses::i3c::{self, Aparato, BusI3c, Destino, Maestro};
use controlador::buses::acpi::AparatoAcpi;
use controlador::buses::i2c::Tramo;
use controlador::espera;
use controlador::familias::buses::{Buses, CambioBus, ControladorBuses, Ofrecido};
use controlador::familias::{Comun, Reanudacion};
use controlador::pci::Vectores;
use controlador::modulo::AparatoModulo;
use controlador::pci::{Capacidades, Registros};
use controlador::{Avisos, Causa, Con, Contexto, Fallo, Regla};

controlador::modulo! {
    nombre: "ctl-buses-i3c-hci",
    familia: Buses,
    reglas: &[
        Regla::pci(0x8086, 0x4d7c), Regla::pci(0x8086, 0x4d6f), Regla::pci(0x8086, 0xe37c),
        Regla::pci(0x8086, 0xe36f), Regla::pci(0x8086, 0xe47c), Regla::pci(0x8086, 0xe46f),
        Regla::pci(0x8086, 0x6e2c), Regla::pci(0x8086, 0x6e2d), Regla::pci(0x8086, 0xd37c),
        Regla::pci(0x8086, 0xd36f), Regla::pci(0x1022, 0x444c), Regla::acpi("AMDI5017"),
    ],
    firmware: &[],
    iniciar: iniciar,
}

const VERSION: usize = 0x00;
const CONTROL: usize = 0x04;
const DIRECCION_PROPIA: usize = 0x08;
const CAPACIDADES: usize = 0x0c;
const REINICIO: usize = 0x10;
const AVISOS_ESTADO: usize = 0x24;
const AVISOS_SENAL: usize = 0x28;
const SECCION_DAT: usize = 0x30;
const SECCION_DCT: usize = 0x34;
const SECCION_PIO: usize = 0x3c;

const BUS_ENCENDIDO: u32 = 1 << 31;
const SEGUIR: u32 = 1 << 30;
const ABORTAR: u32 = 1 << 29;
const RECHAZAR_CONEXION: u32 = 1 << 8;
const HAY_I2C: u32 = 1 << 7;
const POR_PIO: u32 = 1 << 6;
const DATOS_AL_REVES: u32 = 1 << 4;
const CON_DIFUSION: u32 = 1;
const COLAS: u32 = 1 << 1 | 1 << 2 | 1 << 3 | 1 << 4 | 1 << 5;

/// Desde la sección PIO.
const ORDENES: usize = 0x00;
const RESPUESTAS: usize = 0x04;
const DATOS: usize = 0x08;
const PUERTO_IBI: usize = 0x0c;
const UMBRALES: usize = 0x10;
const COLA_ALTERNA: usize = 0x1c;
const HAY_IBI: u32 = 1 << 2;
const IBI_ERROR: u32 = 1 << 30;
const IBI_ULTIMO: u32 = 1 << 24;
/// El aviso de la interrupción del controlador.
const AVISO_IRQ: u32 = 1;
/// Lo más que se junta de una interrupción en banda.
const IBI_MAXIMO: usize = 4096;
const TAMANOS: usize = 0x18;
const PIO_ESTADO: usize = 0x20;
const PIO_HABILITAR: usize = 0x24;
const PIO_SENAL: usize = 0x28;
const PIO_CONTROL: usize = 0x30;
const HAY_RESPUESTA: u32 = 1 << 4;
const CABE_ORDEN: u32 = 1 << 3;
const PIO_ENCENDIDO: u32 = 1;
const PIO_MARCHA: u32 = 1 << 1;

const ORDEN_INMEDIATA: u32 = 1;
const ORDEN_DIRECCIONES: u32 = 2;
const CON_RESPUESTA: u32 = 1 << 30;
const CON_PARADA: u32 = 1 << 31;
const LEER: u32 = 1 << 29;
const MODO_HDR_DDR: u32 = 6;
const CON_CCC: u32 = 1 << 15;

const DAT_IBI_CON_DATOS: u32 = 1 << 12;
const DAT_SIN_IBI: u32 = 1 << 13;
const DAT_SIN_MAESTRO: u32 = 1 << 14;
const DAT_I2C: u32 = 1 << 31;

/// Registros privados de los de Intel.
const INTEL_PRIVADO: usize = 0x2b0;
const INTEL_REINICIOS: usize = 0x04;

struct Hci {
    regs: Registros,
    pio: usize,
    dat: usize,
    /// Entradas de la DAT; la última es la de los I²C.
    entradas: usize,
    dct: usize,
    ordenes: usize,
    /// Palabras de las FIFO de datos.
    fifo: usize,
    version: u32,
    con_hdr_ddr: bool,
    /// Si hay una interrupción por la que enterarse de las que van en banda.
    con_irq: bool,
    /// Una interrupción en banda a medio recibir.
    parcial: Option<(u8, Vec<u8>)>,
    ibi_pedidas: bool,
}

impl Hci {
    fn nuevo(regs: Registros) -> Result<Hci, Fallo> {
        let version = regs.leer32(VERSION);
        if !matches!(version & !0xf, 0x100 | 0x110 | 0x120 | 0x200) {
            return Err(Fallo::nuevo(Causa::NoSoportado, format!("versión {:#x} de I3C HCI", version)));
        }
        if regs.leer32(CAPACIDADES) >> 20 & 3 != 0 {
            return Err(Fallo::no_soportado("las órdenes de la versión 2 de I3C HCI"));
        }
        let pio = (regs.leer32(SECCION_PIO) & 0xffff) as usize;
        let dat = regs.leer32(SECCION_DAT);
        let dct = regs.leer32(SECCION_DCT);
        // Antes de la 1.1 los tamaños van en palabras y no en entradas.
        let mut entradas = (dat >> 12 & 0x7f) as usize;
        if version < 0x110 {
            entradas /= 2;
        }
        let (dat, dct) = ((dat & 0xfff) as usize, (dct & 0xfff) as usize);
        let cabe = |desde: usize, largo: usize| desde != 0 && desde % 4 == 0 && desde + largo <= regs.largo();
        if !cabe(pio, 0x40) || !cabe(dat, entradas * 8) || !cabe(dct, 16) || entradas < 2 {
            return Err(Fallo::protocolo(format!("secciones del HCI imposibles: PIO {:#x}, DAT {:#x}, DCT {:#x}", pio, dat, dct)));
        }
        let tamanos = regs.leer32(pio + TAMANOS);
        let ordenes = (tamanos & 0xff) as usize;
        let lado = |campo: u32| 2usize << (tamanos >> campo & 0xff).min(12);
        let fifo = lado(16).min(lado(24));
        if ordenes == 0 {
            return Err(Fallo::protocolo("la cola de órdenes dice tener 0 entradas"));
        }
        let con_hdr_ddr = regs.leer32(CAPACIDADES) & 1 << 6 != 0;
        Ok(Hci { regs, pio, dat, entradas, dct, ordenes, fifo, version, con_hdr_ddr, con_irq: false, parcial: None, ibi_pedidas: false })
    }

    fn poner_dat(&self, n: usize, valor: u32) {
        self.regs.escribir32(self.dat + n * 8, valor);
        self.regs.escribir32(self.dat + n * 8 + 4, 0);
    }

    /// Manda una orden con su palabra de argumento.
    fn ordenar(&self, orden: u32, argumento: u32, plazo: &Plazo) -> Result<(), Fallo> {
        if !espera::hasta(plazo.restante_us(), || self.regs.leer32(self.pio + PIO_ESTADO) & CABE_ORDEN != 0) {
            return Err(Fallo::plazo("sitio en la cola de órdenes I3C"));
        }
        self.regs.escribir32(self.pio + ORDENES, orden);
        self.regs.escribir32(self.pio + ORDENES, argumento);
        Ok(())
    }

    /// (error, bytes) de la siguiente respuesta.
    fn respuesta(&self, plazo: &Plazo) -> Result<(u32, usize), Fallo> {
        if !espera::hasta(plazo.restante_us(), || self.regs.leer32(self.pio + PIO_ESTADO) & HAY_RESPUESTA != 0) {
            return Err(Fallo::plazo("la respuesta del I3C"));
        }
        let r = self.regs.leer32(self.pio + RESPUESTAS);
        Ok((r >> 28, (r & 0xffff) as usize))
    }

    /// Tras un error: vacía las colas y saca al controlador de la parada.
    fn recomponer(&self, abortar: bool) {
        if abortar {
            self.regs.cambiar32(CONTROL, 0, ABORTAR);
            espera::pausa_us(100);
        }
        self.regs.escribir32(REINICIO, COLAS);
        let _ = espera::hasta(10_000, || self.regs.leer32(REINICIO) & COLAS == 0);
        if self.version >= 0x120 {
            self.regs.cambiar32(self.pio + PIO_CONTROL, 0, PIO_ENCENDIDO | PIO_MARCHA);
        }
        self.regs.cambiar32(CONTROL, ABORTAR, SEGUIR);
    }

    /// Una orden a todos (`CCC` de difusión) con hasta un byte.
    fn difundir(&self, ccc: u8, dato: Option<u8>, plazo: &Plazo) -> Result<(), Fallo> {
        let orden = ORDEN_INMEDIATA
            | u32::from(ccc) << 7
            | CON_CCC
            | u32::from(dato.is_some()) << 23
            | CON_RESPUESTA
            | CON_PARADA;
        self.ordenar(orden, u32::from(dato.unwrap_or(0)), plazo)?;
        let (error, _) = self.respuesta(plazo)?;
        if error != 0 {
            self.recomponer(false);
            // Sin ningún aparato I3C nadie contesta a la difusión.
            if !matches!(error, 4 | 5) {
                return Err(Fallo::protocolo(format!("la orden común {:#04x} falló con el error {}", ccc, error)));
            }
        }
        Ok(())
    }

    fn repartir(&mut self, plazo: &Plazo) -> Result<Vec<Aparato>, Fallo> {
        let mut aparatos = Vec::new();
        while aparatos.len() + 1 < self.entradas {
            let n = aparatos.len();
            let Some(direccion) = i3c::direccion_dinamica(n) else { break };
            let par = u32::from(i3c::paridad(direccion)) << 23;
            self.poner_dat(n, DAT_SIN_IBI | DAT_SIN_MAESTRO | u32::from(direccion) << 16 | par);
            // El índice de la DCT vuelve a 0.
            self.regs.cambiar32(SECCION_DCT, 0x1f << 19, 0);
            let orden = ORDEN_DIRECCIONES
                | u32::from(i3c::CCC_ENTDAA) << 7
                | (n as u32) << 16
                | 1 << 26
                | CON_RESPUESTA
                | CON_PARADA;
            self.ordenar(orden, 0, plazo)?;
            let (error, largo) = self.respuesta(plazo)?;
            if error != 0 {
                self.recomponer(false);
                self.poner_dat(n, 0);
                if matches!(error, 4 | 5) && largo == 1 {
                    break;
                }
                return Err(Fallo::protocolo(format!("ENTDAA falló con el error {}", error)));
            }
            let p: [u32; 3] = core::array::from_fn(|i| self.regs.leer32(self.dct + i * 4));
            let pid = u64::from(p[0]) << 16 | u64::from(p[1] & 0xffff);
            aparatos.push(Aparato { direccion, identidad: Some((pid, (p[2] >> 8) as u8, p[2] as u8)) });
        }
        Ok(aparatos)
    }

    /// Manda los tramos a la entrada `indice`; `hdr` son los bits de la orden HDR.
    fn mover(&mut self, indice: usize, modo: u32, hdr: u32, tramos: &mut [Tramo<'_>], plazo: &Plazo) -> Result<(), Fallo> {
        let (mut a_enviar, mut a_recibir) = (0usize, 0usize);
        for t in tramos.iter() {
            match t {
                Tramo::Escribir(d) if d.len() > 4 => a_enviar += d.len().div_ceil(4),
                Tramo::Escribir(_) => {}
                Tramo::Leer(d) => a_recibir += d.len().div_ceil(4),
            }
        }
        if a_enviar > self.fifo || a_recibir > self.fifo {
            return Err(Fallo::nuevo(Causa::Argumento, format!("la transacción no cabe en las FIFO de {} bytes", self.fifo * 4)));
        }
        // Primero todos los datos de envío, en el orden de las órdenes.
        for t in tramos.iter() {
            if let Tramo::Escribir(d) = t
                && d.len() > 4
            {
                for trozo in d.chunks(4) {
                    let mut p = [0u8; 4];
                    p.iter_mut().zip(trozo).for_each(|(a, b)| *a = *b);
                    self.regs.escribir32(self.pio + DATOS, u32::from_le_bytes(p));
                }
            }
        }
        let cuantos = tramos.len();
        for (i, t) in tramos.iter().enumerate() {
            let parada = if i + 1 == cuantos { CON_PARADA } else { 0 };
            let comun = (i as u32) << 3 | (indice as u32) << 16 | modo << 26 | hdr | CON_RESPUESTA | parada;
            let (orden, argumento) = match t {
                Tramo::Escribir(d) if d.len() <= 4 => {
                    let mut p = [0u8; 4];
                    p.iter_mut().zip(d.iter()).for_each(|(a, b)| *a = *b);
                    (comun | ORDEN_INMEDIATA | (d.len() as u32) << 23, u32::from_le_bytes(p))
                }
                Tramo::Escribir(d) => (comun, (d.len() as u32) << 16),
                Tramo::Leer(d) => (comun | LEER, (d.len() as u32) << 16),
            };
            self.ordenar(orden, argumento, plazo)?;
        }
        for t in tramos.iter_mut() {
            let (error, largo) = match self.respuesta(plazo) {
                Ok(r) => r,
                Err(f) => {
                    self.recomponer(true);
                    return Err(f);
                }
            };
            if error != 0 {
                self.recomponer(false);
                let causa = if matches!(error, 4 | 5 | 9) { Causa::Rechazado } else { Causa::Protocolo };
                return Err(Fallo::nuevo(causa, format!("la transferencia I3C falló con el error {}", error)));
            }
            if let Tramo::Leer(d) = t {
                if largo != d.len() {
                    self.recomponer(false);
                    return Err(Fallo::protocolo(format!("se leyeron {} bytes de {}", largo, d.len())));
                }
                for trozo in d.chunks_mut(4) {
                    let p = self.regs.leer32(self.pio + DATOS).to_le_bytes();
                    trozo.iter_mut().zip(p).for_each(|(a, b)| *a = b);
                }
            }
        }
        Ok(())
    }
}

impl Maestro for Hci {
    fn tramo_maximo(&self) -> usize {
        (self.fifo * 4).min(0xffff)
    }

    fn tramos_maximos(&self) -> usize {
        self.ordenes.min(8)
    }

    fn iniciar(&mut self) -> Result<Vec<Aparato>, Fallo> {
        let plazo = Plazo::ms(500);
        let quieto = espera::hasta(10_000, || self.regs.leer32(REINICIO) & 1 == 0);
        self.regs.escribir32(REINICIO, 1);
        if !quieto || !espera::hasta(10_000, || self.regs.leer32(REINICIO) & 1 == 0) {
            return Err(Fallo::plazo("el reinicio del I3C HCI"));
        }
        self.regs.escribir32(AVISOS_SENAL, 0);
        self.regs.escribir32(AVISOS_ESTADO, 0xffff_fc00);
        self.regs.cambiar32(CONTROL, DATOS_AL_REVES, POR_PIO);
        if self.version >= 0x110 && self.regs.leer32(CONTROL) & POR_PIO == 0 {
            return Err(Fallo::protocolo("el HCI no pasa a modo PIO"));
        }
        self.regs.escribir32(self.pio + PIO_SENAL, 0);
        self.regs.escribir32(self.pio + PIO_HABILITAR, 0xffff_ffff);
        if self.version >= 0x120 {
            self.regs.cambiar32(self.pio + PIO_CONTROL, 0, PIO_ENCENDIDO | PIO_MARCHA);
        }
        for n in 0..self.entradas {
            self.poner_dat(n, 0);
        }
        self.regs.escribir32(DIRECCION_PROPIA, 1 << 31 | u32::from(i3c::DIRECCION_MAESTRO) << 16);
        // Cada palabra de la cola de interrupciones en banda se anuncia.
        let mut ibi = self.regs.leer32(self.pio + TAMANOS) >> 8 & 0xff;
        if self.version >= 0x120 && self.regs.leer32(self.pio + COLA_ALTERNA) & 1 << 28 != 0 {
            ibi *= 8;
        }
        let segmento = (ibi / 2).clamp(1, 63);
        self.regs.cambiar32(self.pio + UMBRALES, 0xffff << 16, 1 << 24 | segmento << 16);
        self.parcial = None;
        self.regs.cambiar32(CONTROL, 0, BUS_ENCENDIDO | RECHAZAR_CONEXION | HAY_I2C | CON_DIFUSION);
        self.difundir(i3c::CCC_RSTDAA, None, &plazo)?;
        self.difundir(i3c::CCC_DISEC, Some(i3c::DISEC_TODO), &plazo)?;
        self.repartir(&plazo)
    }

    fn transferir(&mut self, destino: Destino, velocidad: u32, tramos: &mut [Tramo<'_>], plazo: &Plazo) -> Result<(), Fallo> {
        // Modo: 0 es SDR0 en I3C y Fm en I²C; 1 es Fm+ en I²C.
        let (indice, modo) = match destino {
            Destino::I3c(n) => (n, 0),
            Destino::I2c(direccion) => {
                let n = self.entradas - 1;
                self.poner_dat(n, DAT_I2C | DAT_SIN_IBI | DAT_SIN_MAESTRO | u32::from(direccion));
                (n, u32::from(velocidad > 400_000))
            }
        };
        self.mover(indice, modo, 0, tramos, plazo)
    }

    fn transferir_hdr_ddr(&mut self, indice: usize, orden: u8, tramo: Tramo<'_>, plazo: &Plazo) -> Result<(), Fallo> {
        if !self.con_hdr_ddr {
            return Err(Fallo::no_soportado("HDR-DDR en este I3C HCI"));
        }
        // La orden viaja donde iría el código de una orden común.
        let bits = CON_CCC | u32::from(orden & 0x7f) << 7;
        self.mover(indice, MODO_HDR_DDR, bits, &mut [tramo], plazo)
    }

    fn ibi(&mut self, indice: usize, direccion: u8, si: bool, con_datos: bool, plazo: &Plazo) -> Result<(), Fallo> {
        if si && !self.con_irq {
            return Err(Fallo::no_soportado("interrupciones en banda sin la interrupción del controlador"));
        }
        let base = DAT_SIN_MAESTRO | u32::from(direccion) << 16 | u32::from(i3c::paridad(direccion)) << 23;
        if si {
            let datos = if con_datos { DAT_IBI_CON_DATOS } else { 0 };
            self.poner_dat(indice, base | datos);
            self.ibi_pedidas = true;
            self.regs.cambiar32(self.pio + PIO_SENAL, 0, HAY_IBI);
        }
        let ccc = if si { i3c::CCC_ENEC_A_UNO } else { i3c::CCC_DISEC_A_UNO };
        let orden = ORDEN_INMEDIATA
            | u32::from(ccc) << 7
            | CON_CCC
            | (indice as u32) << 16
            | 1 << 23
            | CON_RESPUESTA
            | CON_PARADA;
        let r = self.ordenar(orden, u32::from(i3c::EVENTO_IBI), plazo).and_then(|()| self.respuesta(plazo));
        let r = match r {
            Ok((0, _)) => Ok(()),
            Ok((error, _)) => {
                self.recomponer(false);
                Err(Fallo::protocolo(format!("la orden común {:#04x} falló con el error {}", ccc, error)))
            }
            Err(f) => {
                self.recomponer(true);
                Err(f)
            }
        };
        if !si || r.is_err() {
            self.poner_dat(indice, base | DAT_SIN_IBI);
        }
        r
    }

    fn recoger_ibi(&mut self, llegadas: &mut Vec<(u8, Vec<u8>)>) {
        // El umbral está en 1: la bandera dice que queda al menos una palabra.
        let hay = |h: &Hci| h.regs.leer32(h.pio + PIO_ESTADO) & HAY_IBI != 0;
        for _ in 0..64 {
            if !hay(self) {
                break;
            }
            let estado = self.regs.leer32(self.pio + PUERTO_IBI);
            if estado == u32::MAX {
                break;
            }
            if estado & IBI_ERROR != 0 {
                self.parcial = None;
                continue;
            }
            let direccion = (estado >> 9 & 0x7f) as u8;
            let mut datos = match self.parcial.take() {
                Some((d, datos)) if d == direccion => datos,
                _ => Vec::new(),
            };
            let mut faltan = (estado & 0xff) as usize;
            while faltan > 0 {
                if !espera::hasta(1_000, || hay(self)) {
                    return;
                }
                let palabra = self.regs.leer32(self.pio + PUERTO_IBI).to_le_bytes();
                let toma = faltan.min(4);
                if datos.len() + toma <= IBI_MAXIMO {
                    datos.extend(palabra.iter().take(toma));
                }
                faltan -= toma;
            }
            if estado & IBI_ULTIMO != 0 {
                llegadas.push((direccion, datos));
            } else {
                self.parcial = Some((direccion, datos));
            }
        }
    }

    fn apagar(&mut self) {
        self.regs.cambiar32(CONTROL, BUS_ENCENDIDO, 0);
        let _ = espera::hasta(500_000, || self.regs.leer32(CONTROL) & BUS_ENCENDIDO == 0);
    }
}

enum Origen {
    Pci(Pci),
    Acpi(Box<dyn AparatoAcpi>),
}

struct Modulo {
    buses: Vec<Arc<BusI3c<Hci>>>,
    /// Los registros enteros: de ellos salen las ventanas de cada instancia.
    todo: Registros,
    intel: bool,
    origen: Origen,
    estado: Arc<Estado>,
    irq: Irq,
}

enum Irq {
    Ninguna,
    Pci(Vectores),
    Acpi(Interrupcion),
}

fn pedir_irq(origen: &Origen, avisos: &Avisos) -> Result<Irq, Fallo> {
    match origen {
        Origen::Pci(pci) => {
            pci.bus_maestro(true).con("AparatoBusMaestro")?;
            Ok(Irq::Pci(Vectores::pedir(pci, avisos, AVISO_IRQ, 1, 1)?))
        }
        Origen::Acpi(acpi) => {
            let irq = acpi.interrupcion(0)?;
            avisos.vincular(AVISO_IRQ, &irq)?;
            Ok(Irq::Acpi(irq))
        }
    }
}

fn reiniciar_intel(todo: &Registros) {
    let en = INTEL_PRIVADO + INTEL_REINICIOS;
    todo.escribir32(en, 0);
    let _ = espera::hasta(10_000, || todo.leer32(en) & 2 != 0);
    todo.escribir32(en, 1);
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorBuses>, Fallo> {
    let Contexto { aparato, nombre, avisos, .. } = contexto;
    let estado = Arc::new(Estado::default());
    let (todo, intel, instancias, origen) = match aparato {
        AparatoModulo::Pci(pci) => {
            Capacidades::de(&pci).despertar()?;
            let fabricante = pci.config_leer(0, 2).con("fabricante")?;
            let id = pci.config_leer(2, 2).con("aparato")?;
            let todo = Registros::bar(&pci, 0, 0x100)?;
            let intel = fabricante == 0x8086;
            // Las de Intel con dos instancias van a 0x400 una de otra.
            let instancias = if intel && !matches!(id, 0x4d6f | 0xe36f | 0xe46f) { 2 } else { 1 };
            (todo, intel, instancias, Origen::Pci(pci))
        }
        otro => {
            let acpi = otro.acpi()?;
            if let Err(f) = acpi.fijar_energia(0) {
                estado.anotar(format!("_PS0: {}", f));
            }
            let todo = comun_buses::acpi::registros(&*acpi, 0, 0x100)?;
            (todo, false, 1, Origen::Acpi(acpi))
        }
    };
    if intel {
        reiniciar_intel(&todo);
    }
    let irq = match pedir_irq(&origen, &avisos) {
        Ok(irq) => irq,
        Err(f) => {
            estado.anotar(format!("sin interrupción (y sin las que van en banda): {}", f));
            Irq::Ninguna
        }
    };
    let mut buses = Vec::new();
    for n in 0..instancias {
        let desde = n * 0x400;
        if desde >= todo.largo() {
            break;
        }
        let largo = if instancias > 1 { (todo.largo() - desde).min(0x400) } else { todo.largo() };
        // SEGURIDAD: las ventanas viven lo que `todo`, que se guarda junto a ellas.
        let regs = unsafe { todo.parte(desde, largo) };
        let lugar = format!("{}-{}", nombre, n);
        let hci = Hci::nuevo(regs).map(|mut h| {
            h.con_irq = !matches!(irq, Irq::Ninguna);
            h
        });
        match hci.and_then(|h| BusI3c::nuevo(lugar.clone(), h, estado.clone())) {
            Ok(bus) => buses.push(Arc::new(bus)),
            Err(f) => estado.avisar(&lugar, format!("{}", f)),
        }
    }
    if buses.is_empty() {
        return Err(Fallo::nuevo(Causa::Protocolo, format!("ningún bus I3C arrancó: {}", estado.diario().join("; "))));
    }
    Ok(Box::new(Modulo { buses, todo, intel, origen, estado, irq }))
}

impl Drop for Modulo {
    fn drop(&mut self) {
        if !self.estado.ausente() {
            for bus in &self.buses {
                bus.maestro.tomar().apagar();
            }
        }
        self.estado.suspender(true);
    }
}

impl Comun for Modulo {
    fn describir(&self) -> String {
        self.buses.iter().map(|b| b.describir()).collect::<Vec<_>>().join("\n")
    }

    fn diario(&self) -> Vec<String> {
        self.estado.diario()
    }

    fn ausente(&self) -> bool {
        self.estado.ausente()
    }

    fn suspender(&mut self) -> Vec<String> {
        self.estado.suspender(true);
        for bus in &self.buses {
            bus.maestro.tomar().apagar();
        }
        let mut notas = alloc::vec![String::from("buses I3C apagados")];
        if let Origen::Acpi(acpi) = &self.origen
            && let Err(f) = acpi.fijar_energia(3)
        {
            notas.push(format!("_PS3: {}", f));
        }
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        match &self.origen {
            Origen::Pci(pci) => {
                Capacidades::de(pci).despertar()?;
            }
            Origen::Acpi(acpi) => acpi.fijar_energia(0).con("_PS0")?,
        }
        if self.intel {
            reiniciar_intel(&self.todo);
        }
        let mut notas = Vec::new();
        for bus in &self.buses {
            notas.push(format!("I3C: direcciones repartidas a {} aparatos", bus.reiniciar()?));
        }
        self.estado.suspender(false);
        Ok(Reanudacion { retomado: true, perdidas: 0, notas })
    }
}

impl ControladorBuses for Modulo {
    fn ofrecer(&mut self) -> Vec<(String, Ofrecido)> {
        self.buses
            .iter()
            .enumerate()
            .map(|(n, b)| (format!("{}", n), Ofrecido::I2c(b.clone())))
            .collect()
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Vec<CambioBus> {
        if numero == AVISO_IRQ {
            for bus in &self.buses {
                bus.atender();
            }
            // Vaciada la cola, la causa queda apagada.
            let r = match &self.irq {
                Irq::Pci(v) => v.confirmar(0),
                Irq::Acpi(i) => i.confirmar().con("InterrupcionConfirmar"),
                Irq::Ninguna => Ok(()),
            };
            if let Err(f) = r {
                self.estado.anotar(format!("interrupción: {}", f));
            }
        }
        Vec::new()
    }

    fn acpi(&self) -> Option<&dyn AparatoAcpi> {
        match &self.origen {
            Origen::Acpi(acpi) => Some(&**acpi),
            Origen::Pci(_) => None,
        }
    }
}
