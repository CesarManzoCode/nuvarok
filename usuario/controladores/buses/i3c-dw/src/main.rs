//! DesignWare I3C como maestro (`AMDI0015`), por sondeo. Los datos se cargan
//! antes de las órdenes, así que un tramo no pasa de la FIFO.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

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
use controlador::pci::Registros;
use controlador::{Causa, Con, Contexto, Fallo, Regla};

controlador::modulo! {
    nombre: "ctl-buses-i3c-dw",
    familia: Buses,
    reglas: &[Regla::acpi("AMDI0015")],
    firmware: &[],
    iniciar: iniciar,
}

const CONTROL: usize = 0x00;
const DIRECCION_PROPIA: usize = 0x04;
const ORDENES: usize = 0x0c;
const RESPUESTAS: usize = 0x10;
const DATOS: usize = 0x14;
const PUERTO_IBI: usize = 0x18;
const UMBRAL_COLAS: usize = 0x1c;
const RECHAZAR_MAESTRO: usize = 0x2c;
const RECHAZAR_IBI: usize = 0x30;
const REINICIO: usize = 0x34;
const AVISOS_ESTADO: usize = 0x3c;
const AVISOS_HABILITAR: usize = 0x40;
const AVISOS_SENAL: usize = 0x44;
const NIVEL_COLAS: usize = 0x4c;
const NIVEL_DATOS: usize = 0x50;
const PUNTERO_DAT: usize = 0x5c;
const TIEMPOS_OD: usize = 0xb4;
const TIEMPOS_PP: usize = 0xb8;
const TIEMPOS_I2C_FM: usize = 0xbc;
const TIEMPOS_I2C_FMP: usize = 0xc0;
const TIEMPOS_SDR: usize = 0xc8;
const BUS_LIBRE: usize = 0xd4;

const ENCENDIDO: u32 = 1 << 31;
const SEGUIR: u32 = 1 << 30;
const RECHAZAR_CONEXION: u32 = 1 << 8;
const HAY_I2C: u32 = 1 << 7;
const COLAS: u32 = 1 << 1 | 1 << 2 | 1 << 3 | 1 << 4 | 1 << 5;

const ARGUMENTO: u32 = 1;
const REPARTIR: u32 = 3;
const PARADA: u32 = 1 << 30;
const LEER: u32 = 1 << 28;
const CON_RESPUESTA: u32 = 1 << 26;
const CON_CCC: u32 = 1 << 15;
const DAT_IBI_CON_DATOS: u32 = 1 << 12;
const DAT_SIN_IBI: u32 = 1 << 13;
const HAY_IBI: u32 = 1 << 2;
/// El aviso de la interrupción del controlador.
const AVISO_IRQ: u32 = 1;
const DAT_I2C: u32 = 1 << 31;

/// Reloj que entra al bloque en AMD.
const RELOJ_HZ: u32 = 125_000_000;
/// Tiempos que AMD fija para 12,5 MHz.
const AMD_OD: u32 = 0x004c_007c;
const AMD_PP: u32 = 0x0008_001a;

struct Dw {
    regs: Registros,
    dat: usize,
    entradas: usize,
    ordenes: usize,
    /// Palabras de la FIFO de datos.
    fifo: usize,
    /// Si la cola de interrupciones en banda trae datos (`IC_HAS_IBI_DATA`).
    cola_con_datos: bool,
    con_irq: bool,
    /// Las direcciones que se rechazan, un bit por cubo de direcciones.
    rechazadas: u32,
}

impl Dw {
    fn nuevo(regs: Registros) -> Result<Dw, Fallo> {
        let puntero = regs.leer32(PUNTERO_DAT);
        if puntero == u32::MAX {
            return Err(Fallo::ausente("el I3C DesignWare"));
        }
        let dat = (puntero & 0xffff) as usize;
        let entradas = ((puntero >> 16) as usize).min(32);
        regs.escribir32(REINICIO, COLAS);
        let _ = espera::hasta(10_000, || regs.leer32(REINICIO) & COLAS == 0);
        // Con las colas vacías, sus niveles libres son sus fondos.
        let ordenes = (regs.leer32(NIVEL_COLAS) & 0xff) as usize;
        let fifo = (regs.leer32(NIVEL_DATOS) & 0xff) as usize;
        if dat == 0 || dat % 4 != 0 || dat + entradas * 4 > regs.largo() || entradas < 2 || ordenes == 0 || fifo == 0 {
            return Err(Fallo::protocolo(format!("I3C DesignWare: DAT {:#x} x {}, colas {}/{}", dat, entradas, ordenes, fifo)));
        }
        Ok(Dw { regs, dat, entradas, ordenes, fifo, cola_con_datos: false, con_irq: false, rechazadas: u32::MAX })
    }

    fn poner_dat(&self, n: usize, valor: u32) {
        self.regs.escribir32(self.dat + n * 4, valor);
    }

    fn respuesta(&self, plazo: &Plazo) -> Result<(u32, usize), Fallo> {
        if !espera::hasta(plazo.restante_us(), || self.regs.leer32(NIVEL_COLAS) >> 8 & 0xff != 0) {
            return Err(Fallo::plazo("la respuesta del I3C"));
        }
        let r = self.regs.leer32(RESPUESTAS);
        Ok((r >> 28, (r & 0xffff) as usize))
    }

    fn recomponer(&self) {
        self.regs.escribir32(REINICIO, COLAS);
        let _ = espera::hasta(10_000, || self.regs.leer32(REINICIO) & COLAS == 0);
        self.regs.cambiar32(CONTROL, 0, SEGUIR);
        self.regs.escribir32(AVISOS_ESTADO, self.regs.leer32(AVISOS_ESTADO));
    }

    /// Orden común a todos, con hasta un byte.
    fn difundir(&self, ccc: u8, dato: Option<u8>, plazo: &Plazo) -> Result<(), Fallo> {
        if let Some(d) = dato {
            self.regs.escribir32(DATOS, u32::from(d));
        }
        self.regs.escribir32(ORDENES, ARGUMENTO | u32::from(dato.is_some()) << 16);
        self.regs.escribir32(ORDENES, u32::from(ccc) << 7 | CON_CCC | CON_RESPUESTA | PARADA);
        let (error, _) = self.respuesta(plazo)?;
        if error != 0 {
            self.recomponer();
            // Sin ningún aparato I3C nadie contesta.
            if !matches!(error, 4 | 5) {
                return Err(Fallo::protocolo(format!("la orden común {:#04x} falló con el error {}", ccc, error)));
            }
        }
        Ok(())
    }

    fn tiempos(&self) {
        let periodo_ns = 1_000_000_000 / RELOJ_HZ;
        let ciclos = |ns: u32| ns.div_ceil(periodo_ns);
        let alto = (ciclos(41) - 1).max(5);
        self.regs.escribir32(TIEMPOS_PP, AMD_PP);
        self.regs.escribir32(TIEMPOS_OD, AMD_OD);
        // Nivel bajo de SDR1 a SDR4 (8, 6, 4 y 2 MHz).
        let extra = [8_000_000u32, 6_000_000, 4_000_000, 2_000_000]
            .iter()
            .enumerate()
            .fold(0u32, |v, (i, hz)| v | (RELOJ_HZ.div_ceil(*hz) - alto) << (i * 8));
        self.regs.escribir32(TIEMPOS_SDR, extra);
        let bajo_fmp = ciclos(500);
        self.regs.escribir32(TIEMPOS_I2C_FMP, (RELOJ_HZ.div_ceil(1_000_000) - bajo_fmp) << 16 | bajo_fmp);
        let bajo_fm = ciclos(1300);
        self.regs.escribir32(TIEMPOS_I2C_FM, (RELOJ_HZ.div_ceil(400_000) - bajo_fm) << 16 | bajo_fm);
        self.regs.escribir32(BUS_LIBRE, bajo_fm);
    }

    fn repartir(&self, plazo: &Plazo) -> Result<Vec<Aparato>, Fallo> {
        // La última entrada queda para los I²C.
        let caben = self.entradas - 1;
        let mut direcciones = Vec::new();
        for n in 0..caben {
            let Some(d) = i3c::direccion_dinamica(n) else { break };
            let par = u32::from(i3c::paridad(d)) << 7;
            self.poner_dat(n, DAT_SIN_IBI | (u32::from(d) | par) << 16);
            direcciones.push(d);
        }
        let cuantas = direcciones.len() as u32;
        self.regs.escribir32(ORDENES, ARGUMENTO);
        self.regs
            .escribir32(ORDENES, REPARTIR | u32::from(i3c::CCC_ENTDAA) << 7 | cuantas << 21 | CON_RESPUESTA | PARADA);
        let (error, sin_usar) = self.respuesta(plazo)?;
        if error != 0 {
            self.recomponer();
            if !matches!(error, 4 | 5) {
                return Err(Fallo::protocolo(format!("ENTDAA falló con el error {}", error)));
            }
        }
        // La respuesta dice cuántas direcciones quedaron sin repartir.
        direcciones.truncate((cuantas as usize).saturating_sub(sin_usar));
        Ok(direcciones.into_iter().map(|direccion| Aparato { direccion, identidad: None }).collect())
    }
}

impl Maestro for Dw {
    fn tramo_maximo(&self) -> usize {
        self.fifo * 4
    }

    fn tramos_maximos(&self) -> usize {
        // Cada orden ocupa dos entradas.
        (self.ordenes / 2).clamp(1, 8)
    }

    fn iniciar(&mut self) -> Result<Vec<Aparato>, Fallo> {
        let plazo = Plazo::ms(500);
        self.apagar();
        self.regs.escribir32(REINICIO, 1);
        if !espera::hasta(10_000, || self.regs.leer32(REINICIO) & 1 == 0) {
            return Err(Fallo::plazo("el reinicio del I3C DesignWare"));
        }
        self.tiempos();
        self.regs.escribir32(AVISOS_SENAL, 0);
        self.regs.escribir32(AVISOS_ESTADO, 0xffff_ffff);
        self.regs.escribir32(AVISOS_HABILITAR, 0xffff_ffff);
        // Una respuesta basta para avisar.
        self.regs.cambiar32(UMBRAL_COLAS, 0xff << 8, 0);
        self.regs.cambiar32(UMBRAL_COLAS, 0x1f << 16, 2 << 16);
        self.cola_con_datos = self.regs.leer32(UMBRAL_COLAS) & 0x1f << 16 != 0;
        // Cada interrupción en banda avisa, con trozos de hasta 31 palabras.
        self.regs.cambiar32(UMBRAL_COLAS, 0xff << 24 | 0x1f << 16, 31 << 16);
        self.rechazadas = u32::MAX;
        self.regs.escribir32(RECHAZAR_IBI, self.rechazadas);
        self.regs.escribir32(RECHAZAR_MAESTRO, 0xffff_ffff);
        for n in 0..self.entradas {
            self.poner_dat(n, 0);
        }
        self.regs.escribir32(DIRECCION_PROPIA, 1 << 31 | u32::from(i3c::DIRECCION_MAESTRO) << 16);
        self.regs.escribir32(CONTROL, ENCENDIDO | RECHAZAR_CONEXION | HAY_I2C);
        self.difundir(i3c::CCC_RSTDAA, None, &plazo)?;
        self.difundir(i3c::CCC_DISEC, Some(i3c::DISEC_TODO), &plazo)?;
        self.repartir(&plazo)
    }

    fn transferir(&mut self, destino: Destino, velocidad: u32, tramos: &mut [Tramo<'_>], plazo: &Plazo) -> Result<(), Fallo> {
        // Velocidad: 0 es SDR0 en I3C y Fm en I²C; 1 es Fm+ en I²C.
        let (indice, modo) = match destino {
            Destino::I3c(n) => (n, 0),
            Destino::I2c(direccion) => {
                let n = self.entradas - 1;
                self.poner_dat(n, DAT_I2C | DAT_SIN_IBI | u32::from(direccion));
                (n, u32::from(velocidad > 400_000))
            }
        };
        let (mut envio, mut recibo) = (0usize, 0usize);
        for t in tramos.iter() {
            match t {
                Tramo::Escribir(d) => envio += d.len().div_ceil(4),
                Tramo::Leer(d) => recibo += d.len().div_ceil(4),
            }
        }
        if envio > self.fifo || recibo > self.fifo {
            return Err(Fallo::nuevo(Causa::Argumento, format!("la transacción no cabe en las FIFO de {} bytes", self.fifo * 4)));
        }
        for t in tramos.iter() {
            if let Tramo::Escribir(d) = t {
                for trozo in d.chunks(4) {
                    let mut p = [0u8; 4];
                    p.iter_mut().zip(trozo).for_each(|(a, b)| *a = *b);
                    self.regs.escribir32(DATOS, u32::from_le_bytes(p));
                }
            }
        }
        let cuantos = tramos.len();
        for (i, t) in tramos.iter().enumerate() {
            let (largo, leer) = match t {
                Tramo::Escribir(d) => (d.len(), 0),
                Tramo::Leer(d) => (d.len(), LEER),
            };
            let parada = if i + 1 == cuantos { PARADA } else { 0 };
            self.regs.escribir32(ORDENES, ARGUMENTO | (largo as u32) << 16);
            self.regs.escribir32(
                ORDENES,
                (i as u32) << 3 | (indice as u32) << 16 | modo << 21 | leer | CON_RESPUESTA | parada,
            );
        }
        for t in tramos.iter_mut() {
            let (error, largo) = match self.respuesta(plazo) {
                Ok(r) => r,
                Err(f) => {
                    self.recomponer();
                    return Err(f);
                }
            };
            if error != 0 {
                self.recomponer();
                let causa = if matches!(error, 4 | 5 | 9) { Causa::Rechazado } else { Causa::Protocolo };
                return Err(Fallo::nuevo(causa, format!("la transferencia I3C falló con el error {}", error)));
            }
            if let Tramo::Leer(d) = t {
                if largo != d.len() {
                    self.recomponer();
                    return Err(Fallo::protocolo(format!("se leyeron {} bytes de {}", largo, d.len())));
                }
                for trozo in d.chunks_mut(4) {
                    let p = self.regs.leer32(DATOS).to_le_bytes();
                    trozo.iter_mut().zip(p).for_each(|(a, b)| *a = b);
                }
            }
        }
        Ok(())
    }

    fn ibi(&mut self, indice: usize, direccion: u8, si: bool, con_datos: bool, plazo: &Plazo) -> Result<(), Fallo> {
        if si && !self.con_irq {
            return Err(Fallo::no_soportado("interrupciones en banda sin la interrupción del controlador"));
        }
        let base = (u32::from(direccion) | u32::from(i3c::paridad(direccion)) << 7) << 16;
        // El rechazo va por cubos: la suma de los 5 bits bajos y los 2 altos.
        let cubo = 1u32 << ((u32::from(direccion & 0x1f) + u32::from(direccion >> 5 & 3)) % 32);
        if si {
            let datos = if con_datos { DAT_IBI_CON_DATOS } else { 0 };
            self.poner_dat(indice, base | datos);
            self.rechazadas &= !cubo;
            self.regs.escribir32(RECHAZAR_IBI, self.rechazadas);
            self.regs.cambiar32(AVISOS_SENAL, 0, HAY_IBI);
        }
        let ccc = if si { i3c::CCC_ENEC_A_UNO } else { i3c::CCC_DISEC_A_UNO };
        self.regs.escribir32(DATOS, u32::from(i3c::EVENTO_IBI));
        self.regs.escribir32(ORDENES, ARGUMENTO | 1 << 16);
        self.regs
            .escribir32(ORDENES, u32::from(ccc) << 7 | CON_CCC | (indice as u32) << 16 | CON_RESPUESTA | PARADA);
        let r = match self.respuesta(plazo) {
            Ok((0, _)) => Ok(()),
            Ok((error, _)) => {
                self.recomponer();
                Err(Fallo::protocolo(format!("la orden común {:#04x} falló con el error {}", ccc, error)))
            }
            Err(f) => {
                self.recomponer();
                Err(f)
            }
        };
        if !si || r.is_err() {
            self.poner_dat(indice, base | DAT_SIN_IBI);
            self.rechazadas |= cubo;
            self.regs.escribir32(RECHAZAR_IBI, self.rechazadas);
        }
        r
    }

    fn recoger_ibi(&mut self, llegadas: &mut Vec<(u8, Vec<u8>)>) {
        let niveles = self.regs.leer32(NIVEL_COLAS);
        let cuantas = if self.cola_con_datos { niveles >> 24 & 0x1f } else { niveles >> 16 & 0xff };
        for _ in 0..cuantas {
            let estado = self.regs.leer32(PUERTO_IBI);
            let id = (estado >> 8 & 0xff) as u8;
            let largo = (estado & 0xff) as usize;
            let mut datos = Vec::with_capacity(largo);
            for _ in 0..largo.div_ceil(4) {
                datos.extend_from_slice(&self.regs.leer32(PUERTO_IBI).to_le_bytes());
            }
            datos.truncate(largo);
            // De un aparato: con el bit de lectura y fuera de la dirección de
            // conexión en caliente.
            if id & 1 != 0 && id >> 1 != 0x02 {
                llegadas.push((id >> 1, datos));
            }
        }
    }

    fn apagar(&mut self) {
        self.regs.cambiar32(CONTROL, ENCENDIDO, 0);
        let _ = espera::hasta(100_000, || self.regs.leer32(CONTROL) & ENCENDIDO == 0);
    }
}

struct Modulo {
    bus: Arc<BusI3c<Dw>>,
    acpi: Box<dyn AparatoAcpi>,
    estado: Arc<Estado>,
    irq: Option<Interrupcion>,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorBuses>, Fallo> {
    let Contexto { aparato, nombre, avisos, .. } = contexto;
    let acpi = aparato.acpi()?;
    let estado = Arc::new(Estado::default());
    if let Err(f) = acpi.fijar_energia(0) {
        estado.anotar(format!("_PS0: {}", f));
    }
    let regs = comun_buses::acpi::registros(&*acpi, 0, BUS_LIBRE + 4)?;
    let irq = match acpi.interrupcion(0).and_then(|irq| avisos.vincular(AVISO_IRQ, &irq).map(|()| irq)) {
        Ok(irq) => Some(irq),
        Err(f) => {
            estado.anotar(format!("sin interrupción (y sin las que van en banda): {}", f));
            None
        }
    };
    let mut dw = Dw::nuevo(regs)?;
    dw.con_irq = irq.is_some();
    let bus = Arc::new(BusI3c::nuevo(nombre, dw, estado.clone())?);
    Ok(Box::new(Modulo { bus, acpi, estado, irq }))
}

impl Drop for Modulo {
    fn drop(&mut self) {
        if !self.estado.ausente() {
            self.bus.maestro.tomar().apagar();
        }
        self.estado.suspender(true);
    }
}

impl Comun for Modulo {
    fn describir(&self) -> String {
        self.bus.describir()
    }

    fn diario(&self) -> Vec<String> {
        self.estado.diario()
    }

    fn ausente(&self) -> bool {
        self.estado.ausente()
    }

    fn suspender(&mut self) -> Vec<String> {
        self.estado.suspender(true);
        self.bus.maestro.tomar().apagar();
        let mut notas = alloc::vec![String::from("bus I3C apagado")];
        if let Err(f) = self.acpi.fijar_energia(3) {
            notas.push(format!("_PS3: {}", f));
        }
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.acpi.fijar_energia(0).con("_PS0")?;
        let n = self.bus.reiniciar()?;
        self.estado.suspender(false);
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: alloc::vec![format!("I3C: {} aparatos", n)] })
    }
}

impl ControladorBuses for Modulo {
    fn ofrecer(&mut self) -> Vec<(String, Ofrecido)> {
        alloc::vec![(String::from("0"), Ofrecido::I2c(self.bus.clone()))]
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Vec<CambioBus> {
        if numero == AVISO_IRQ {
            self.bus.atender();
            if let Some(Err(e)) = self.irq.as_ref().map(Interrupcion::confirmar) {
                self.estado.anotar(format!("InterrupcionConfirmar: {}", e.nombre()));
            }
        }
        Vec::new()
    }

    fn acpi(&self) -> Option<&dyn AparatoAcpi> {
        Some(&*self.acpi)
    }
}
