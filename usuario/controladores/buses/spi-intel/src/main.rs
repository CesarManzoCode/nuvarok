//! SPI de Intel LPSS: un SSP del tipo PXA con sus registros privados de LPSS,
//! por PCI (Sunrise Point en adelante) o por ACPI (Bay Trail a Broadwell). Se
//! mueve palabra a palabra, por sondeo.

#![no_std]
#![no_main]

extern crate alloc;

mod ids;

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
use controlador::buses::acpi::AparatoAcpi;
use controlador::buses::spi::{BusSpi, ModoSpi, Tramo};
use controlador::espera;
use controlador::familias::buses::{Buses, ControladorBuses};
use controlador::modulo::AparatoModulo;
use controlador::pci::{Capacidades, Registros};
use controlador::{Causa, Con, Contexto, Fallo, Regla};

const SSCR0: usize = 0x00;
const SSCR1: usize = 0x04;
const SSSR: usize = 0x08;
const SSDR: usize = 0x10;
const SSTO: usize = 0x28;
const SSPSP: usize = 0x2c;

const SSCR0_ENCENDIDO: u32 = 1 << 7;
const SSCR0_AMPLIADO: u32 = 1 << 20;
const SSCR1_POLARIDAD: u32 = 1 << 3;
const SSCR1_FASE: u32 = 1 << 4;
const SSSR_CABE: u32 = 1 << 2;
const SSSR_HAY: u32 = 1 << 3;
const SSSR_OCUPADO: u32 = 1 << 4;
const SSSR_DESBORDE: u32 = 1 << 7;

/// En el espacio privado de LPSS.
const RELOJ: usize = 0x00;
const REINICIOS: usize = 0x04;
const COMPUERTA: usize = 0x38;
const CAPACIDADES: usize = 0xfc;
const CS_MANUAL: u32 = 1;
const CS_EN_ALTO: u32 = 1 << 1;
/// Palabras sin recoger a la vez.
const EN_VUELO: usize = 16;

/// Cómo está puesto el bloque privado en cada generación.
#[derive(Clone, Copy)]
pub struct Forma {
    privado: usize,
    control_cs: usize,
    reloj_hz: u32,
    /// Bit del campo que elige la selección; 0 si hay una sola.
    desplazamiento_cs: u32,
    selecciones: u8,
    /// La compuerta de reloj hay que abrirla y cerrarla al cambiar la selección.
    compuerta: bool,
    capacidades: bool,
    reinicio: Reinicio,
}

/// Cómo se sacan de reinicio las funciones del bloque.
#[derive(Clone, Copy)]
enum Reinicio {
    /// Se reinicia y se suelta (LPSS por PCI).
    Completo,
    /// Solo se sueltan los dos primeros bits (Braswell).
    Soltar,
    /// No se toca (Lynx Point y Bay Trail).
    Ninguno,
}

pub const SPT: Forma = Forma { privado: 0x200, control_cs: 0x24, reloj_hz: 120_000_000, desplazamiento_cs: 0, selecciones: 1, compuerta: false, capacidades: false, reinicio: Reinicio::Completo };
pub const CNL: Forma = Forma { privado: 0x200, control_cs: 0x24, reloj_hz: 120_000_000, desplazamiento_cs: 8, selecciones: 4, compuerta: true, capacidades: true, reinicio: Reinicio::Completo };
pub const BXT: Forma = Forma { reloj_hz: 100_000_000, ..CNL };
pub const TGL: Forma = Forma { reloj_hz: 100_000_000, ..CNL };
const LPT: Forma = Forma { privado: 0x800, control_cs: 0x18, reloj_hz: 100_000_000, desplazamiento_cs: 0, selecciones: 1, compuerta: false, capacidades: false, reinicio: Reinicio::Ninguno };
const BYT: Forma = Forma { privado: 0x400, ..LPT };
const BSW: Forma = Forma { privado: 0x400, desplazamiento_cs: 2, selecciones: 2, reinicio: Reinicio::Soltar, ..LPT };

const POR_ACPI: &[Regla] = &[
    Regla::acpi("INT33C0"), Regla::acpi("INT33C1"), Regla::acpi("INT3430"), Regla::acpi("INT3431"),
    Regla::acpi("80860F0E"), Regla::acpi("8086228E"),
];

const CUANTAS: usize = ids::REGLAS_PCI.len() + POR_ACPI.len();

const TODAS: [Regla; CUANTAS] = {
    let mut todas = [Regla::VACIA; CUANTAS];
    let mut n = 0;
    while n < CUANTAS {
        todas[n] = if n < ids::REGLAS_PCI.len() { ids::REGLAS_PCI[n] } else { POR_ACPI[n - ids::REGLAS_PCI.len()] };
        n += 1;
    }
    todas
};

controlador::modulo! {
    nombre: "ctl-buses-spi-intel",
    familia: Buses,
    reglas: &TODAS,
    firmware: &[],
    iniciar: iniciar,
}

struct Ssp {
    regs: Registros,
    forma: Forma,
}

impl Ssp {
    fn privado(&self, r: usize) -> usize {
        self.forma.privado + r
    }

    /// Saca de reinicio, da reloj sin dividir y toma la selección a mano.
    fn encender(&self) {
        match self.forma.reinicio {
            Reinicio::Completo => {
                self.regs.escribir32(self.privado(REINICIOS), 0);
                espera::pausa_us(10);
                self.regs.escribir32(self.privado(REINICIOS), 7);
            }
            Reinicio::Soltar => self.regs.cambiar32(self.privado(REINICIOS), 0, 3),
            Reinicio::Ninguno => {}
        }
        // Divisor 1/1, encendido y aplicado.
        let reloj = 1 << 16 | 1 << 1 | 1;
        self.regs.escribir32(self.privado(RELOJ), reloj);
        self.regs.escribir32(self.privado(RELOJ), reloj | 1 << 31);
        self.regs.escribir32(SSCR0, 0);
        self.regs.cambiar32(self.privado(self.forma.control_cs), 0, CS_MANUAL | CS_EN_ALTO);
    }

    fn seleccion(&self, cual: u8, activa: bool) {
        let en = self.privado(self.forma.control_cs);
        if self.forma.desplazamiento_cs != 0 {
            let mascara = u32::from(self.forma.selecciones.saturating_sub(1)) << self.forma.desplazamiento_cs;
            self.regs.cambiar32(en, mascara, u32::from(cual) << self.forma.desplazamiento_cs & mascara);
        }
        self.regs.cambiar32(en, CS_EN_ALTO, if activa { 0 } else { CS_EN_ALTO });
        if self.forma.compuerta {
            // Forzar el reloj un momento hace que la selección se mueva.
            self.regs.cambiar32(self.privado(COMPUERTA), 0, 3);
            self.regs.cambiar32(self.privado(COMPUERTA), 3, 0);
        }
        let _ = self.regs.leer32(en);
    }

    fn quieto(&self, plazo: &Plazo) -> Result<(), Fallo> {
        if !espera::hasta(plazo.restante_us(), || self.regs.leer32(SSSR) & SSSR_OCUPADO == 0) {
            return Err(Fallo::plazo("que el SSP termine"));
        }
        Ok(())
    }

    /// Manda y recibe `palabras` de `ancho` bytes.
    fn mover(&self, salida: Option<&[u8]>, mut entrada: Option<&mut [u8]>, largo: usize, ancho: usize, plazo: &Plazo) -> Result<(), Fallo> {
        let palabras = largo / ancho;
        let (mut mandadas, mut recibidas) = (0usize, 0usize);
        while recibidas < palabras {
            let estado = self.regs.leer32(SSSR);
            if estado == u32::MAX {
                return Err(Fallo::ausente("el SSP"));
            }
            if estado & SSSR_DESBORDE != 0 {
                self.regs.escribir32(SSSR, SSSR_DESBORDE);
                return Err(Fallo::protocolo("se desbordó la FIFO de recepción del SSP"));
            }
            let mut avanzo = false;
            if mandadas < palabras && mandadas - recibidas < EN_VUELO && estado & SSSR_CABE != 0 {
                let mut bytes = [0u8; 4];
                if let Some(origen) = salida.and_then(|s| s.get(mandadas * ancho..(mandadas + 1) * ancho))
                    && let Some(d) = bytes.get_mut(..ancho)
                {
                    d.copy_from_slice(origen);
                }
                self.regs.escribir32(SSDR, u32::from_le_bytes(bytes));
                mandadas += 1;
                avanzo = true;
            }
            if self.regs.leer32(SSSR) & SSSR_HAY != 0 && recibidas < mandadas {
                let bytes = self.regs.leer32(SSDR).to_le_bytes();
                if let Some(destino) = entrada.as_mut().and_then(|e| e.get_mut(recibidas * ancho..(recibidas + 1) * ancho))
                    && let Some(o) = bytes.get(..ancho)
                {
                    destino.copy_from_slice(o);
                }
                recibidas += 1;
                avanzo = true;
            }
            if !avanzo && plazo.vencido() {
                return Err(Fallo::plazo(&format!("el SSP: {} de {} palabras (SSSR = {:#x})", recibidas, palabras, estado)));
            }
        }
        Ok(())
    }
}

struct Bus {
    nombre: String,
    ssp: Mutex<Ssp>,
    forma: Forma,
    selecciones: u8,
    estado: Arc<Estado>,
}

impl BusSpi for Bus {
    fn nombre(&self) -> String {
        self.nombre.clone()
    }

    fn velocidad_maxima(&self) -> u32 {
        self.forma.reloj_hz / 2
    }

    fn selecciones(&self) -> u8 {
        self.selecciones
    }

    fn maximo(&self) -> usize {
        usize::MAX
    }

    fn transferir(&self, seleccion: u8, modo: &ModoSpi, tramos: &mut [Tramo<'_>], plazo_ms: u32) -> Result<(), Fallo> {
        self.estado.usable(&self.nombre)?;
        if seleccion >= self.selecciones {
            return Err(Fallo::nuevo(Causa::Argumento, format!("no hay una selección {}", seleccion)));
        }
        if !(4..=32).contains(&modo.bits_por_palabra) || modo.velocidad == 0 {
            return Err(Fallo::nuevo(Causa::Argumento, "modo SPI imposible"));
        }
        if modo.primero_bajo || modo.seleccion_alta {
            return Err(Fallo::no_soportado("primero el bit bajo o la selección en alto en el SSP de LPSS"));
        }
        let ancho = match modo.bits_por_palabra {
            0..=8 => 1,
            9..=16 => 2,
            _ => 4,
        };
        let partidos = tramos.iter().any(|t| match t {
            Tramo::Escribir(d) => d.len() % ancho != 0,
            Tramo::Leer(d) => d.len() % ancho != 0,
            Tramo::Ambos(a, b) => a.len() != b.len() || a.len() % ancho != 0,
            Tramo::Pausa(_) => false,
        });
        if partidos {
            return Err(Fallo::nuevo(Causa::Argumento, "un tramo no son palabras enteras"));
        }
        let ssp = self.ssp.tomar();
        let plazo = Plazo::ms(plazo_ms);
        // SCR: reloj / (SCR + 1), sin pasar de lo pedido.
        let divisor = self.forma.reloj_hz.div_ceil(modo.velocidad.min(self.forma.reloj_hz / 2)).clamp(2, 4096) - 1;
        let bits = u32::from(modo.bits_por_palabra);
        let tamano = if bits > 16 { SSCR0_AMPLIADO | (bits - 17) } else { bits - 1 };
        let cr0 = divisor << 8 | tamano;
        let cr1 = if modo.polaridad { SSCR1_POLARIDAD } else { 0 } | if modo.fase { SSCR1_FASE } else { 0 };
        ssp.regs.escribir32(SSCR0, 0);
        ssp.regs.escribir32(SSTO, 0);
        ssp.regs.escribir32(SSPSP, 0);
        ssp.regs.escribir32(SSCR1, cr1);
        ssp.regs.escribir32(SSCR0, cr0);
        ssp.regs.escribir32(SSCR0, cr0 | SSCR0_ENCENDIDO);
        ssp.seleccion(seleccion, true);
        let mut r = Ok(());
        for tramo in tramos.iter_mut() {
            r = match tramo {
                Tramo::Escribir(d) => ssp.mover(Some(d), None, d.len(), ancho, &plazo),
                Tramo::Leer(d) => {
                    let largo = d.len();
                    ssp.mover(None, Some(d), largo, ancho, &plazo)
                }
                Tramo::Ambos(a, b) => ssp.mover(Some(a), Some(b), a.len(), ancho, &plazo),
                Tramo::Pausa(us) => ssp.quieto(&plazo).map(|()| espera::pausa_us(u64::from(*us).min(plazo.restante_us()))),
            };
            if r.is_err() {
                break;
            }
        }
        let fin = ssp.quieto(&plazo);
        ssp.seleccion(seleccion, false);
        ssp.regs.escribir32(SSCR0, 0);
        if let Err(f) = &r {
            self.estado.anotar(format!("selección {}: {}", seleccion, f));
        }
        r.and(fin).map_err(|f| f.en(&self.nombre))
    }
}

enum Origen {
    Pci(Aparato),
    Acpi(Box<dyn AparatoAcpi>),
}

struct Modulo {
    bus: Arc<Bus>,
    origen: Origen,
}

impl Chip for Modulo {
    fn describir(&self) -> String {
        format!("SPI de Intel LPSS: reloj {} Hz, {} selecciones", self.bus.forma.reloj_hz, self.bus.selecciones)
    }

    fn suspender(&mut self) -> Vec<String> {
        let ssp = self.bus.ssp.tomar();
        ssp.regs.escribir32(SSCR0, 0);
        let mut notas = alloc::vec![String::from("SSP apagado")];
        if let Origen::Acpi(acpi) = &self.origen
            && let Err(f) = acpi.fijar_energia(3)
        {
            notas.push(format!("_PS3: {}", f));
        }
        notas
    }

    fn reanudar(&mut self) -> Result<Vec<String>, Fallo> {
        match &self.origen {
            Origen::Pci(aparato) => {
                Capacidades::de(aparato).despertar()?;
            }
            Origen::Acpi(acpi) => acpi.fijar_energia(0).con("_PS0")?,
        }
        self.bus.ssp.tomar().encender();
        Ok(alloc::vec![String::from("SSP en marcha")])
    }

    fn soltar(&mut self) {
        self.bus.ssp.tomar().regs.escribir32(SSCR0, 0);
    }

    fn acpi(&self) -> Option<&dyn AparatoAcpi> {
        match &self.origen {
            Origen::Acpi(acpi) => Some(&**acpi),
            Origen::Pci(_) => None,
        }
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorBuses>, Fallo> {
    let Contexto { aparato, nombre, dato, .. } = contexto;
    let estado = Arc::new(Estado::default());
    let (regs, forma, origen) = match aparato {
        AparatoModulo::Pci(aparato) => {
            let forma = *ids::FORMAS.get(dato as usize).ok_or_else(|| Fallo::nuevo(Causa::Argumento, "forma de LPSS desconocida"))?;
            Capacidades::de(&aparato).despertar()?;
            let regs = Registros::bar(&aparato, 0, forma.privado + 0x100)?;
            let tipo = regs.leer32(forma.privado + CAPACIDADES) >> 4 & 0xf;
            if tipo != 2 {
                return Err(Fallo::protocolo(format!("el bloque LPSS dice ser de tipo {} y no SPI", tipo)));
            }
            (regs, forma, Origen::Pci(aparato))
        }
        otro => {
            let acpi = otro.acpi()?;
            let tabla = [
                ("INT33C0", LPT),
                ("INT33C1", LPT),
                ("INT3430", LPT),
                ("INT3431", LPT),
                ("80860F0E", BYT),
                ("8086228E", BSW),
            ];
            let (_, forma) = comun_buses::acpi::buscar_hid(&*acpi, &tabla)?;
            if let Err(f) = acpi.fijar_energia(0) {
                estado.anotar(format!("_PS0: {}", f));
            }
            let regs = comun_buses::acpi::registros(&*acpi, 0, forma.privado + 0x100)?;
            (regs, forma, Origen::Acpi(acpi))
        }
    };
    let ssp = Ssp { regs, forma };
    ssp.encender();
    let selecciones = if forma.capacidades {
        let cs = ssp.regs.leer32(ssp.privado(CAPACIDADES)) >> 9 & 0xf;
        (cs.count_ones() as u8).clamp(1, forma.selecciones)
    } else {
        forma.selecciones
    };
    let bus = Arc::new(Bus { nombre, ssp: Mutex::new(ssp), forma, selecciones, estado: estado.clone() });
    let buses = alloc::vec![(String::from("0"), Cosa::Spi(bus.clone()))];
    Ok(Box::new(ModuloFijo::nuevo(Modulo { bus, origen }, buses, estado)))
}
