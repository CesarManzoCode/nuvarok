//! DesignWare SSI como maestro: el SPI del PSE de Elkhart Lake. El bloque suelta
//! la selección en cuanto se le vacía la FIFO de envío, así que una transacción
//! se carga entera antes de elegir el aparato: por eso no pasa de la FIFO.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::Aparato;
use biblioteca::sinc::Mutex;
use comun_buses::Estado;
use comun_buses::espera::Plazo;
use comun_buses::fijo::{Chip, Cosa, ModuloFijo};
use controlador::buses::spi::{BusSpi, ModoSpi, Tramo};
use controlador::familias::buses::{Buses, ControladorBuses};
use controlador::pci::{Capacidades, Registros};
use controlador::{Causa, Contexto, Fallo, Regla};

controlador::modulo! {
    nombre: "ctl-buses-spi-dw",
    familia: Buses,
    reglas: &[
        Regla::pci(0x8086, 0x4b84), Regla::pci(0x8086, 0x4b85),
        Regla::pci(0x8086, 0x4b86), Regla::pci(0x8086, 0x4b87),
    ],
    firmware: &[],
    iniciar: iniciar,
}

const CTRLR0: usize = 0x00;
const ENCENDER: usize = 0x08;
const ELEGIR: usize = 0x10;
const DIVISOR: usize = 0x14;
const UMBRAL_ENVIO: usize = 0x18;
const EN_ENVIO: usize = 0x20;
const EN_RECEPCION: usize = 0x24;
const ESTADO: usize = 0x28;
const MASCARA: usize = 0x2c;
const DESBORDE_RECEPCION: usize = 0x34;
const BORRAR: usize = 0x48;
const DATO: usize = 0x60;

const FASE: u32 = 1 << 6;
const POLARIDAD: u32 = 1 << 7;
const OCUPADO: u32 = 1;
const RELOJ_HZ: u32 = 100_000_000;

struct Motor {
    regs: Registros,
    fondo: usize,
    /// El tamaño de palabra va en los bits 20:16 y no en 3:0.
    dfs_alto: bool,
}

impl Motor {
    fn apagar(&self) {
        self.regs.escribir32(ENCENDER, 0);
        self.regs.escribir32(ELEGIR, 0);
        self.regs.escribir32(MASCARA, 0);
    }
}

struct Bus {
    nombre: String,
    motor: Mutex<Motor>,
    fondo: usize,
    estado: Arc<Estado>,
}

impl BusSpi for Bus {
    fn nombre(&self) -> String {
        self.nombre.clone()
    }

    fn velocidad_maxima(&self) -> u32 {
        RELOJ_HZ / 2
    }

    fn selecciones(&self) -> u8 {
        2
    }

    fn maximo(&self) -> usize {
        self.fondo
    }

    fn transferir(&self, seleccion: u8, modo: &ModoSpi, tramos: &mut [Tramo<'_>], plazo_ms: u32) -> Result<(), Fallo> {
        self.estado.usable(&self.nombre)?;
        if seleccion >= 2 || modo.velocidad == 0 {
            return Err(Fallo::nuevo(Causa::Argumento, "selección o velocidad imposibles"));
        }
        if modo.bits_por_palabra != 8 || modo.primero_bajo || modo.seleccion_alta {
            return Err(Fallo::no_soportado("el DesignWare SSI: solo bytes, el bit alto primero y selección en bajo"));
        }
        let mut envio: Vec<u8> = Vec::new();
        for t in tramos.iter() {
            match t {
                Tramo::Escribir(d) => envio.extend_from_slice(d),
                Tramo::Ambos(a, b) if a.len() == b.len() => envio.extend_from_slice(a),
                Tramo::Leer(d) => envio.resize(envio.len().saturating_add(d.len()).min(self.fondo + 1), 0),
                _ => return Err(Fallo::no_soportado("pausas dentro de una transacción en el DesignWare SSI")),
            }
            if envio.len() > self.fondo {
                return Err(Fallo::nuevo(Causa::Argumento, format!("la transacción pasa de {} bytes", self.fondo)));
            }
        }
        if envio.is_empty() {
            return Ok(());
        }
        let m = self.motor.tomar();
        let plazo = Plazo::ms(plazo_ms);
        m.apagar();
        let palabra = if m.dfs_alto { 7 << 16 } else { 7 };
        let cr0 = palabra | if modo.fase { FASE } else { 0 } | if modo.polaridad { POLARIDAD } else { 0 };
        // El divisor es par y de 2 en adelante.
        let divisor = RELOJ_HZ.div_ceil(modo.velocidad.min(RELOJ_HZ / 2)).saturating_add(1) & !1;
        m.regs.escribir32(CTRLR0, cr0);
        m.regs.escribir32(DIVISOR, divisor.clamp(2, 0xfffe));
        m.regs.escribir32(ENCENDER, 1);
        let _ = m.regs.leer32(BORRAR);
        for b in &envio {
            m.regs.escribir32(DATO, u32::from(*b));
        }
        m.regs.escribir32(ELEGIR, 1 << seleccion);
        let mut recibido: Vec<u8> = Vec::with_capacity(envio.len());
        let r = loop {
            let hay = m.regs.leer32(EN_RECEPCION).min(m.fondo as u32 + 1);
            for _ in 0..hay {
                recibido.push(m.regs.leer32(DATO) as u8);
            }
            if recibido.len() >= envio.len() && m.regs.leer32(ESTADO) & OCUPADO == 0 {
                break Ok(());
            }
            if m.regs.leer32(DESBORDE_RECEPCION) & (1 << 3) != 0 {
                break Err(Fallo::protocolo("se desbordó la FIFO de recepción"));
            }
            if plazo.vencido() {
                break Err(Fallo::plazo(&format!("el SPI: {} de {} bytes", recibido.len(), envio.len())));
            }
        };
        m.apagar();
        r.map_err(|f| f.en(&self.nombre))?;
        let mut desde = 0usize;
        for t in tramos.iter_mut() {
            let largo = match t {
                Tramo::Escribir(d) => d.len(),
                Tramo::Leer(d) | Tramo::Ambos(_, d) => {
                    if let Some(o) = recibido.get(desde..desde + d.len()) {
                        d.copy_from_slice(o);
                    }
                    d.len()
                }
                Tramo::Pausa(_) => 0,
            };
            desde += largo;
        }
        Ok(())
    }
}

struct Modulo {
    bus: Arc<Bus>,
    aparato: Aparato,
}

impl Chip for Modulo {
    fn describir(&self) -> String {
        format!("DesignWare SSI: FIFO de {} bytes, reloj {} Hz", self.bus.fondo, RELOJ_HZ)
    }

    fn suspender(&mut self) -> Vec<String> {
        self.bus.motor.tomar().apagar();
        alloc::vec![String::from("SSI apagado")]
    }

    fn reanudar(&mut self) -> Result<Vec<String>, Fallo> {
        Capacidades::de(&self.aparato).despertar()?;
        self.bus.motor.tomar().apagar();
        Ok(alloc::vec![String::from("SSI en D0")])
    }

    fn soltar(&mut self) {
        self.bus.motor.tomar().apagar();
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorBuses>, Fallo> {
    let Contexto { aparato, nombre, .. } = contexto;
    let aparato = aparato.pci()?;
    Capacidades::de(&aparato).despertar()?;
    let regs = Registros::bar(&aparato, 0, 0x100)?;
    if regs.leer32(ESTADO) == u32::MAX {
        return Err(Fallo::ausente("el DesignWare SSI"));
    }
    regs.escribir32(ENCENDER, 0);
    // El fondo de la FIFO: hasta dónde admite el umbral.
    let mut fondo = 2u32;
    while fondo < 256 {
        regs.escribir32(UMBRAL_ENVIO, fondo);
        if regs.leer32(UMBRAL_ENVIO) != fondo {
            break;
        }
        fondo += 1;
    }
    regs.escribir32(UMBRAL_ENVIO, 0);
    regs.escribir32(CTRLR0, 0xffff_ffff);
    let dfs_alto = regs.leer32(CTRLR0) & 0xf == 0;
    let motor = Motor { regs, fondo: fondo as usize, dfs_alto };
    motor.apagar();
    motor.regs.escribir32(CTRLR0, 0);
    let _ = motor.regs.leer32(EN_ENVIO);
    let estado = Arc::new(Estado::default());
    let fondo = motor.fondo;
    let bus = Arc::new(Bus { nombre, motor: Mutex::new(motor), fondo, estado: estado.clone() });
    let buses = alloc::vec![(String::from("0"), Cosa::Spi(bus.clone()))];
    Ok(Box::new(ModuloFijo::nuevo(Modulo { bus, aparato }, buses, estado)))
}
