//! SPI del FCH de AMD (`AMDI0061`, `AMDI0062`, `AMDI0063`): una orden, hasta 70
//! bytes entre lo que se manda y lo que se lee, en una FIFO común.
//!
//! En este bus suele estar la flash del firmware: en la selección donde conteste
//! una memoria flash no se deja habilitar la escritura.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::sinc::Mutex;
use comun_buses::Estado;
use comun_buses::espera::Plazo;
use comun_buses::fijo::{Chip, Cosa, ModuloFijo};
use controlador::buses::acpi::AparatoAcpi;
use controlador::buses::spi::{BusSpi, ModoSpi, Tramo};
use controlador::espera;
use controlador::familias::buses::{Buses, ControladorBuses};
use controlador::pci::Registros;
use controlador::{Causa, Contexto, Fallo, Regla};

controlador::modulo! {
    nombre: "ctl-buses-spi-amd",
    familia: Buses,
    reglas: &[Regla::acpi("AMDI0061"), Regla::acpi("AMDI0062"), Regla::acpi("AMDI0063")],
    firmware: &[],
    iniciar: iniciar,
}

const CONTROL: usize = 0x00;
const SELECCION: usize = 0x1d;
const HABILITAR: usize = 0x20;
const ORDEN: usize = 0x45;
const DISPARAR: usize = 0x47;
const CUENTA_ENVIO: usize = 0x48;
const CUENTA_LECTURA: usize = 0x4b;
const ESTADO: usize = 0x4c;
const VELOCIDAD_7: usize = 0x6c;
const FIFO: usize = 0x80;
const CABEN: usize = 70;

const EJECUTAR: u32 = 1 << 16;
const VACIAR_FIFO: u32 = 1 << 20;
const OCUPADO: u32 = 1 << 31;

/// (Hz, código, código extra cuando el código es 7).
const VELOCIDADES: [(u32, u32, u32); 9] = [
    (100_000_000, 4, 0),
    (66_660_000, 0, 0),
    (50_000_000, 7, 4),
    (33_330_000, 1, 0),
    (22_220_000, 2, 0),
    (16_660_000, 3, 0),
    (4_000_000, 7, 0x32),
    (3_170_000, 7, 0x3f),
    (800_000, 5, 0),
];

struct Motor {
    regs: Registros,
    /// La segunda versión en adelante tiene la orden y el disparo aparte.
    nueva: bool,
    /// Selecciones donde contestó una flash.
    con_flash: [bool; 2],
}

impl Motor {
    fn libre(&self, plazo: &Plazo) -> Result<(), Fallo> {
        let en = if self.nueva { ESTADO } else { CONTROL };
        if !espera::hasta(plazo.restante_us(), || self.regs.leer32(en) & OCUPADO == 0) {
            return Err(Fallo::plazo(&format!("el SPI del FCH (estado {:#010x})", self.regs.leer32(en))));
        }
        Ok(())
    }

    fn velocidad(&self, hz: u32) {
        let (_, codigo, extra) = *VELOCIDADES.iter().find(|v| hz >= v.0).unwrap_or(&VELOCIDADES[8]);
        self.regs.cambiar32(HABILITAR, 0xf << 20, codigo << 20);
        if hz >= 100_000_000 {
            self.regs.cambiar32(HABILITAR, 0, 1);
        }
        if extra != 0 {
            self.regs.cambiar32(VELOCIDAD_7, 0x3f << 8, extra << 8);
        }
    }

    fn ejecutar(&self, seleccion: u8, envio: &[u8], lectura: &mut [u8], plazo: &Plazo) -> Result<(), Fallo> {
        let Some((orden, datos)) = envio.split_first() else {
            return Err(Fallo::nuevo(Causa::Argumento, "este SPI empieza siempre mandando la orden"));
        };
        if datos.len() + lectura.len() > CABEN {
            return Err(Fallo::nuevo(Causa::Argumento, format!("caben {} bytes tras la orden", CABEN)));
        }
        self.libre(plazo)?;
        self.regs.escribir8(SELECCION, self.regs.leer8(SELECCION) & !3 | seleccion & 3);
        if self.nueva {
            self.regs.escribir8(ORDEN, *orden);
        } else {
            self.regs.cambiar32(CONTROL, 0xff, u32::from(*orden));
        }
        for (n, b) in datos.iter().enumerate() {
            self.regs.escribir8(FIFO + n, *b);
        }
        self.regs.escribir8(CUENTA_ENVIO, datos.len() as u8);
        self.regs.escribir8(CUENTA_LECTURA, lectura.len() as u8);
        self.regs.cambiar32(CONTROL, VACIAR_FIFO, VACIAR_FIFO);
        if self.nueva {
            self.regs.escribir8(DISPARAR, self.regs.leer8(DISPARAR) | 0x80);
        } else {
            self.regs.cambiar32(CONTROL, 0, EJECUTAR);
        }
        self.libre(plazo)?;
        for (n, d) in lectura.iter_mut().enumerate() {
            *d = self.regs.leer8(FIFO + datos.len() + n);
        }
        Ok(())
    }
}

struct Bus {
    nombre: String,
    motor: Mutex<Motor>,
    estado: Arc<Estado>,
}

impl BusSpi for Bus {
    fn nombre(&self) -> String {
        self.nombre.clone()
    }

    fn velocidad_maxima(&self) -> u32 {
        100_000_000
    }

    fn selecciones(&self) -> u8 {
        2
    }

    fn maximo(&self) -> usize {
        CABEN
    }

    fn transferir(&self, seleccion: u8, modo: &ModoSpi, tramos: &mut [Tramo<'_>], plazo_ms: u32) -> Result<(), Fallo> {
        self.estado.usable(&self.nombre)?;
        if seleccion >= 2 {
            return Err(Fallo::nuevo(Causa::Argumento, format!("no hay una selección {}", seleccion)));
        }
        if modo.bits_por_palabra != 8 || modo.primero_bajo || modo.seleccion_alta || modo.polaridad != modo.fase {
            return Err(Fallo::no_soportado("el SPI del FCH: solo bytes, modos 0 y 3, el bit alto primero"));
        }
        let mut envio: Vec<u8> = Vec::new();
        let mut pedidos = 0usize;
        for t in tramos.iter() {
            match t {
                Tramo::Escribir(d) if pedidos == 0 => envio.extend_from_slice(d),
                Tramo::Leer(d) => pedidos = pedidos.saturating_add(d.len()),
                _ => return Err(Fallo::no_soportado("este SPI solo manda y después lee")),
            }
        }
        if pedidos > CABEN || envio.len() > CABEN + 1 {
            return Err(Fallo::nuevo(Causa::Argumento, format!("la transacción pasa de {} bytes", CABEN)));
        }
        let motor = self.motor.tomar();
        // Habilitar la escritura (06) o la del registro de estado volátil (50).
        if motor.con_flash.get(usize::from(seleccion)) == Some(&true) && matches!(envio.first(), Some(0x06 | 0x50)) {
            return Err(Fallo::nuevo(Causa::Rechazado, "en esta selección hay una memoria flash: es de solo lectura"));
        }
        let plazo = Plazo::ms(plazo_ms);
        motor.velocidad(modo.velocidad);
        let mut lectura = alloc::vec![0u8; pedidos];
        motor.ejecutar(seleccion, &envio, &mut lectura, &plazo).map_err(|f| f.en(&self.nombre))?;
        let mut resto = lectura.as_slice();
        for t in tramos.iter_mut() {
            if let Tramo::Leer(d) = t
                && let Some((ahora, despues)) = resto.split_at_checked(d.len())
            {
                d.copy_from_slice(ahora);
                resto = despues;
            }
        }
        Ok(())
    }
}

struct Modulo {
    bus: Arc<Bus>,
    acpi: Box<dyn AparatoAcpi>,
}

impl Chip for Modulo {
    fn describir(&self) -> String {
        let m = self.bus.motor.tomar();
        format!("SPI del FCH de AMD; flash en las selecciones: 0 = {}, 1 = {}", m.con_flash[0], m.con_flash[1])
    }

    fn suspender(&mut self) -> Vec<String> {
        let _en_curso = self.bus.motor.tomar();
        alloc::vec![String::from("SPI sin transacciones en curso")]
    }

    fn reanudar(&mut self) -> Result<Vec<String>, Fallo> {
        let m = self.bus.motor.tomar();
        m.libre(&Plazo::ms(100))?;
        Ok(alloc::vec![String::from("el SPI contesta")])
    }

    fn acpi(&self) -> Option<&dyn AparatoAcpi> {
        Some(&*self.acpi)
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorBuses>, Fallo> {
    let Contexto { aparato, nombre, .. } = contexto;
    let acpi = aparato.acpi()?;
    let tabla = [("AMDI0061", false), ("AMDI0062", true), ("AMDI0063", true)];
    let (_, nueva) = comun_buses::acpi::buscar_hid(&*acpi, &tabla)?;
    let regs = comun_buses::acpi::registros(&*acpi, 0, FIFO + CABEN + 2)?;
    let estado = Arc::new(Estado::default());
    let mut motor = Motor { regs, nueva, con_flash: [false; 2] };
    for cs in 0..2u8 {
        // Identificador JEDEC: un fabricante distinto de 0 y de 0xFF es una flash.
        let mut id = [0u8; 3];
        match motor.ejecutar(cs, &[0x9f], &mut id, &Plazo::ms(100)) {
            Ok(()) => {
                let hay = !matches!(id[0], 0 | 0xff);
                if let Some(c) = motor.con_flash.get_mut(usize::from(cs)) {
                    *c = hay;
                }
                estado.anotar(format!("selección {}: identificador JEDEC {:02x?}", cs, id));
            }
            Err(f) => {
                // Sin saber qué hay, se trata como flash.
                if let Some(c) = motor.con_flash.get_mut(usize::from(cs)) {
                    *c = true;
                }
                estado.anotar(format!("selección {}: {}", cs, f));
            }
        }
    }
    let bus = Arc::new(Bus { nombre, motor: Mutex::new(motor), estado: estado.clone() });
    let buses = alloc::vec![(String::from("0"), Cosa::Spi(bus.clone()))];
    Ok(Box::new(ModuloFijo::nuevo(Modulo { bus, acpi }, buses, estado)))
}
