//! Anfitriones I²C DesignWare: Intel LPSS por PCI (Sunrise Point en adelante) y
//! por ACPI (Bay Trail, Cherry Trail, Haswell, Broadwell), y AMD por ACPI.

#![no_std]
#![no_main]

extern crate alloc;

mod dw;
mod ids;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::Aparato;
use biblioteca::interfaz::Paquete;
use biblioteca::sinc::Mutex;
use comun_buses::Estado;
use comun_buses::espera::Senal;
use controlador::buses::acpi::AparatoAcpi;
use controlador::buses::i2c::{BusI2c, Tramo};
use controlador::familias::buses::{Buses, CambioBus, ControladorBuses, Ofrecido};
use controlador::familias::{Comun, Reanudacion};
use controlador::modulo::AparatoModulo;
use controlador::pci::{Capacidades, Registros};
use controlador::{Causa, Con, Contexto, Fallo, Regla};

use dw::{Dw, Perfil, Tablas};

controlador::modulo! {
    nombre: "ctl-buses-i2c-designware",
    familia: Buses,
    reglas: &REGLAS,
    firmware: &[],
    iniciar: iniciar,
}

const POR_ACPI: &[Regla] = &[
    Regla::acpi("80860F41"), Regla::acpi("808622C1"), Regla::acpi("INT33C2"), Regla::acpi("INT33C3"),
    Regla::acpi("INT3432"), Regla::acpi("INT3433"), Regla::acpi("AMD0010"), Regla::acpi("AMDI0010"),
    Regla::acpi("AMDI0019"),
];

const CUANTAS: usize = ids::REGLAS_PCI.len() + POR_ACPI.len();

const REGLAS: [Regla; CUANTAS] = {
    let mut todas = [Regla::VACIA; CUANTAS];
    let mut n = 0;
    while n < CUANTAS {
        todas[n] = if n < ids::REGLAS_PCI.len() { ids::REGLAS_PCI[n] } else { POR_ACPI[n - ids::REGLAS_PCI.len()] };
        n += 1;
    }
    todas
};

/// Registros privados de LPSS: por PCI están en 0x200 y por ACPI en 0x800.
const LPSS_PCI: usize = 0x200;
const LPSS_ACPI: usize = 0x800;
const LPSS_RELOJ: usize = 0x00;
const LPSS_REINICIOS: usize = 0x04;
/// El bloque y su DMA fuera de reinicio.
const LPSS_EN_MARCHA: u32 = 0x7;
const LPSS_CAPACIDADES: usize = 0xfc;

/// De dónde cuelga, y lo que hay que devolverle al despertar.
enum Origen {
    Pci { aparato: Aparato },
    Acpi { acpi: Box<dyn AparatoAcpi> },
}

struct Bus {
    nombre: String,
    /// Los registros privados de LPSS, si los tiene.
    lpss: Option<Registros>,
    dw: Mutex<Dw>,
    velocidad_maxima: u32,
    estado: Arc<Estado>,
}

impl BusI2c for Bus {
    fn nombre(&self) -> String {
        self.nombre.clone()
    }

    fn velocidad_maxima(&self) -> u32 {
        self.velocidad_maxima
    }

    fn tramo_maximo(&self) -> usize {
        0xffff
    }

    fn transferir(&self, direccion: u16, diez_bits: bool, velocidad: u32, tramos: &mut [Tramo<'_>], plazo_ms: u32) -> Result<(), Fallo> {
        self.estado.usable(&self.nombre)?;
        let velocidad = if velocidad == 0 { 100_000 } else { velocidad.min(self.velocidad_maxima) };
        let r = self.dw.tomar().transferir(direccion, diez_bits, velocidad, tramos, plazo_ms);
        if let Err(f) = &r {
            match f.causa {
                Causa::Ausente => self.estado.marcar_ausente(),
                // Un sondeo sin respuesta es normal.
                Causa::Rechazado => {}
                _ => self.estado.anotar(format!("dirección {:#x}: {}", direccion, f)),
            }
        }
        r.map_err(|f| f.en(&format!("{}: dirección {:#04x}", self.nombre, direccion)))
    }

    fn recuperar(&self) -> Result<(), Fallo> {
        self.estado.usable(&self.nombre)?;
        self.dw.tomar().recuperar()
    }
}

struct Modulo {
    bus: Arc<Bus>,
    origen: Origen,
}

/// Saca el bloque LPSS de reinicio.
fn encender_lpss(lpss: &Registros) {
    lpss.escribir32(LPSS_REINICIOS, 0);
    controlador::espera::pausa_us(10);
    lpss.escribir32(LPSS_REINICIOS, LPSS_EN_MARCHA);
}

/// Un LPSS por PCI: el perfil de reloj y tiempos sale del identificador.
fn iniciar_pci(aparato: Aparato, dato: u64) -> Result<(Option<Registros>, Dw, Origen), Fallo> {
    let perfil = *ids::PERFILES.get(dato as usize).ok_or_else(|| Fallo::nuevo(Causa::Argumento, "perfil de LPSS desconocido"))?;
    Capacidades::de(&aparato).despertar()?;
    let lpss = Registros::bar(&aparato, 0, LPSS_PCI + 0x100)?;
    let tipo = lpss.leer32(LPSS_PCI + LPSS_CAPACIDADES) >> 4 & 0xf;
    if tipo != 0 {
        return Err(Fallo::protocolo(format!("el bloque LPSS dice ser de tipo {} y no I²C", tipo)));
    }
    // SEGURIDAD: las ventanas viven lo que `lpss`, que se guarda junto a ellas.
    let privados = unsafe { lpss.parte(LPSS_PCI, 0x100) };
    encender_lpss(&privados);
    // INTx o MSI llegarían al puerto del servicio y no a quien transfiere: se
    // sondea, con la interrupción del bloque enmascarada.
    // SEGURIDAD: igual que la ventana de arriba.
    let regs = unsafe { lpss.parte(0, dw::LARGO) };
    let dw = Dw::iniciar(regs, perfil, Tablas::default(), Senal::nueva(None))?;
    // `lpss` mantiene el mapeo del que salen las dos ventanas.
    Ok((Some(lpss), dw, Origen::Pci { aparato }))
}

fn iniciar_acpi(acpi: Box<dyn AparatoAcpi>, estado: &Estado) -> Result<(Option<Registros>, Dw, Origen), Fallo> {
    #[derive(Clone, Copy, PartialEq)]
    enum Clase {
        Atom,
        Haswell,
        Amd(u32),
    }
    let tabla = [
        ("80860F41", Clase::Atom),
        ("808622C1", Clase::Atom),
        ("INT33C2", Clase::Haswell),
        ("INT33C3", Clase::Haswell),
        ("INT3432", Clase::Haswell),
        ("INT3433", Clase::Haswell),
        ("AMD0010", Clase::Amd(133_000)),
        ("AMDI0010", Clase::Amd(150_000)),
        ("AMDI0019", Clase::Amd(150_000)),
    ];
    let (hid, clase) = comun_buses::acpi::buscar_hid(&*acpi, &tabla)?;
    if hid == "AMDI0019" {
        return Err(Fallo::nuevo(
            Causa::NoSoportado,
            "AMDI0019 comparte el bus con el PSP de AMD: sin pedirle el arbitraje no se toca",
        ));
    }
    if clase == Clase::Atom && comun_buses::acpi::entero(&*acpi, "_SEM").unwrap_or(0) != 0 {
        return Err(Fallo::nuevo(
            Causa::NoSoportado,
            "_SEM: este I²C se comparte con la unidad de energía (PUNIT) y sin su semáforo no se toca",
        ));
    }
    if let Err(f) = acpi.fijar_energia(0) {
        estado.anotar(format!("_PS0: {}", f));
    }
    let tablas = Tablas {
        estandar: comun_buses::acpi::tripleta(&*acpi, "SSCN"),
        rapido: comun_buses::acpi::tripleta(&*acpi, "FMCN"),
        rapido_mas: comun_buses::acpi::tripleta(&*acpi, "FPCN"),
        alto: comun_buses::acpi::tripleta(&*acpi, "HSCN"),
    };
    let (lpss, reloj_khz) = match clase {
        Clase::Amd(reloj) => (None, reloj),
        Clase::Atom | Clase::Haswell => {
            let todo = comun_buses::acpi::registros(&*acpi, 0, LPSS_ACPI + 0x100)?;
            // SEGURIDAD: la ventana vive lo que `todo`, que se guarda junto a ella.
            let privados = unsafe { todo.parte(LPSS_ACPI, 0x100) };
            privados.escribir32(LPSS_REINICIOS, 3);
            // Bay Trail y Braswell: reloj de 133 MHz si el firmware lo programó.
            let reloj = if clase == Clase::Atom && privados.leer32(LPSS_RELOJ) != 0 { 133_000 } else { 100_000 };
            (Some(todo), reloj)
        }
    };
    let regs = match &lpss {
        // SEGURIDAD: igual que arriba.
        Some(todo) => unsafe { todo.parte(0, dw::LARGO) },
        None => comun_buses::acpi::registros(&*acpi, 0, dw::LARGO)?,
    };
    let perfil = Perfil { reloj_khz, sda_ns: 0, caida_sda_ns: 0, caida_scl_ns: 0 };
    let irq = match comun_buses::acpi::interrupcion(&*acpi) {
        Ok(irq) => irq,
        Err(f) => {
            estado.anotar(format!("sin interrupción, se sondea: {}", f));
            None
        }
    };
    let dw = Dw::iniciar(regs, perfil, tablas, Senal::nueva(irq))?;
    Ok((lpss, dw, Origen::Acpi { acpi }))
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorBuses>, Fallo> {
    let Contexto { aparato, nombre, dato, .. } = contexto;
    let estado = Arc::new(Estado::default());
    let (lpss, dw, origen) = match aparato {
        AparatoModulo::Pci(aparato) => iniciar_pci(aparato, dato)?,
        otro => iniciar_acpi(otro.acpi()?, &estado)?,
    };
    estado.anotar(dw.describir());
    let velocidad_maxima = dw.velocidad_maxima();
    let bus = Arc::new(Bus { nombre, lpss, dw: Mutex::new(dw), velocidad_maxima, estado });
    Ok(Box::new(Modulo { bus, origen }))
}

impl Drop for Modulo {
    fn drop(&mut self) {
        if !self.bus.estado.ausente() {
            let mut dw = self.bus.dw.tomar();
            let _ = dw.apagar();
        }
        self.bus.estado.suspender(true);
    }
}

impl Comun for Modulo {
    fn describir(&self) -> String {
        format!("{}\n{}", self.bus.nombre, self.bus.dw.tomar().describir())
    }

    fn diario(&self) -> Vec<String> {
        self.bus.estado.diario()
    }

    fn ausente(&self) -> bool {
        self.bus.estado.ausente()
    }

    fn suspender(&mut self) -> Vec<String> {
        // Espera a que acabe la transferencia en curso.
        let mut dw = self.bus.dw.tomar();
        self.bus.estado.suspender(true);
        let mut notas = alloc::vec![String::from("anfitrión I²C apagado")];
        if let Err(f) = dw.apagar() {
            notas.push(format!("{}", f));
        }
        if let Origen::Acpi { acpi } = &self.origen
            && let Err(f) = acpi.fijar_energia(3)
        {
            notas.push(format!("_PS3: {}", f));
        }
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        match &self.origen {
            Origen::Pci { aparato, .. } => {
                Capacidades::de(aparato).despertar()?;
                if let Some(lpss) = &self.bus.lpss {
                    // SEGURIDAD: la ventana no sobrevive a `lpss`.
                    encender_lpss(&unsafe { lpss.parte(LPSS_PCI, 0x100) });
                }
            }
            Origen::Acpi { acpi } => {
                acpi.fijar_energia(0).con("_PS0")?;
                if let Some(todo) = &self.bus.lpss {
                    // SEGURIDAD: la ventana no sobrevive a `todo`.
                    unsafe { todo.parte(LPSS_ACPI, 0x100) }.escribir32(LPSS_REINICIOS, 3);
                }
            }
        }
        // Cada transferencia programa todo de nuevo: basta con que el bloque conteste.
        self.bus.dw.tomar().apagar()?;
        self.bus.estado.suspender(false);
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: alloc::vec![String::from("anfitrión I²C de nuevo en marcha")] })
    }
}

impl ControladorBuses for Modulo {
    fn ofrecer(&mut self) -> Vec<(String, Ofrecido)> {
        alloc::vec![(String::from("0"), Ofrecido::I2c(self.bus.clone()))]
    }

    fn atender(&mut self, _numero: u32, _paquete: &Paquete) -> Vec<CambioBus> {
        Vec::new()
    }

    fn acpi(&self) -> Option<&dyn AparatoAcpi> {
        match &self.origen {
            Origen::Acpi { acpi } => Some(&**acpi),
            Origen::Pci { .. } => None,
        }
    }

    fn recuperar(&mut self) -> Result<(), Fallo> {
        self.bus.recuperar()
    }
}
