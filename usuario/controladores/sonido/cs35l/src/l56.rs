//! CS35L54, CS35L56 y CS35L57 con el programa que traen grabado, sin las
//! correcciones ni los ajustes que se cargan aparte.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use biblioteca::interfaz::Paquete;
use controlador::Fallo;
use controlador::buses::acpi::{AparatoAcpi, Valor};
use controlador::buses::gpio::LineaGpio;
use controlador::buses::i2c::AparatoI2c;
use controlador::familias::sonido::{CodecSonido, Enlace, Novedad, Punto, TipoEnlace};
use controlador::familias::{Comun, Reanudacion};
use nv::tiempo::Duracion;

use crate::{Registros32, dormir_ms, propiedad, reinicio_dsd, tomar_linea};

const DEVID: u32 = 0x0000_0000;
const REVID: u32 = 0x0000_0004;
const ASP1_ENABLES1: u32 = 0x0000_4800;
const BUZON: u32 = 0x0001_1020;
const PROTECCION: u32 = 0x0340_00d8;
const SILENCIO: u32 = 0x0340_0024;
const ESTADO_POTENCIA: u32 = 0x0340_0150;
/// Estado del procesador interno: en la revisión B0 y en las demás.
const HALO_B0: u32 = 0x0280_21e0;
const HALO: u32 = 0x0280_3d20;

const ARRANCADO: u32 = 2;
const SIN_CORRECCIONES: u32 = 1;
const SONAR: u32 = 0x0b00_0001;
const PAUSAR: u32 = 0x0b00_0002;
const NO_HIBERNAR: u32 = 0x0200_0003;
const REINICIAR: u32 = 0x0200_0007;
const RX1_RX2: u32 = (1 << 16) | (1 << 17);
const TX_TODOS: u32 = 0x0f;

/// El programa grabado puede haber cambiado el enlace para SoundWire: estos son
/// los valores de partida.
const PARTIDA: &[(u32, u32, u32)] = &[
    (ASP1_ENABLES1, 0x0000_0000, 0),
    (0x0000_4804, 0x0000_0028, 0),
    (0x0000_4808, 0x1818_0200, 0),
    (0x0000_480c, 0x0000_0002, 0),
    (0x0000_4810, 0x0302_0100, 0),
    (0x0000_4820, 0x0002_0100, 0),
    (0x0000_4830, 0x0000_0018, 0),
    (0x0000_4840, 0x0000_0018, 0),
    (0x0000_4c20, 0x0000_0000, 0),
    (0x0000_4c24, 0x0000_0000, 0),
    (0x0000_4c28, 0x0000_0000, 0),
    (0x0000_4c2c, 0x0000_0000, 0),
    (0x0000_4c70, 0x0000_0018, 0),
    (0x0000_4c74, 0x0000_0019, 0),
    (0x0000_4c78, 0x0000_0029, 0),
    (0x0000_4c7c, 0x0000_0028, 0),
    (0x0000_e0d4, 0x1f7d_f0ff, 0),
    // Silencio, volumen (0 dB) y postura: el reinicio por programa no los borra.
    (SILENCIO, 0, 0),
    (0x0340_002c, 0, 0),
    (0x0340_0094, 0, 0),
];

/// I²S de 24 bits en ranuras de 32, con el códec llevando los relojes.
const ENLACE: &[(u32, u32, u32)] = &[
    (0x0000_4804, 0x0000_0021, 0),
    (0x0000_4808, 0x2020_0200, 0),
    (0x0000_480c, 0x0000_0003, 0),
    (0x0000_4810, 0x0302_0100, 0),
    (0x0000_4820, 0x0002_0100, 0),
    (0x0000_4840, 0x0000_0018, 0),
    (0x0000_4830, 0x0000_0018, 0),
    (ASP1_ENABLES1, 0x0000_0000, 0),
    (0x0000_4c20, 0x0000_0018, 0),
    (0x0000_4c24, 0x0000_0019, 0),
    (0x0000_4c28, 0x0000_0020, 0),
    (0x0000_4c2c, 0x0000_0028, 0),
];

struct Amplificador {
    regs: Registros32,
    /// Lo que dice el ACPI: 0x54, 0x56 o 0x57.
    tipo: u8,
    /// Su lugar entre los amplificadores del equipo; es su ranura de vuelta.
    indice: usize,
    linea: Option<Box<dyn LineaGpio>>,
    revision: u32,
    sin_correcciones: bool,
    sonando: bool,
    callado: bool,
    diario: Vec<String>,
    fallos: Vec<String>,
}

impl Amplificador {
    fn esperar_arranque(&self) -> Result<(), Fallo> {
        let halo = if self.revision == 0xb0 { HALO_B0 } else { HALO };
        let mut ultimo = 0;
        for _ in 0..250 {
            // Mientras arranca puede no contestar.
            if let Ok(v) = self.regs.leer(halo) {
                if (ARRANCADO..0xffff).contains(&v) {
                    return Ok(());
                }
                ultimo = v;
            }
            dormir_ms(1);
        }
        Err(Fallo::protocolo(format!("el programa del CS35L{:02x} no arrancó en 250 ms (estado {:#x})", self.tipo, ultimo)))
    }

    /// Manda una orden al programa y espera a que la recoja.
    fn orden(&self, orden: u32) -> Result<(), Fallo> {
        self.regs.escribir(BUZON, orden)?;
        for _ in 0..20 {
            if self.regs.leer(BUZON)? == 0 {
                return Ok(());
            }
            nv::hilo::dormir(Duracion::desde_us(250));
        }
        Err(Fallo::protocolo(format!("el CS35L{:02x} no recogió la orden {:#x} en 5 ms", self.tipo, orden)))
    }

    /// Lo despierta, comprueba quién es, lo reinicia y lo deja configurado y en pausa.
    fn preparar_chip(&mut self) -> Result<(), Fallo> {
        // Si el firmware lo dejó hibernando, el primer acceso solo lo despierta.
        let _ = self.regs.leer(REVID);
        dormir_ms(3);
        self.revision = self.regs.leer(REVID)? & 0xff;
        self.esperar_arranque()?;
        let id = self.regs.leer(DEVID)? & 0x00ff_ffff;
        if !matches!(id, 0x35a54 | 0x35a56 | 0x35a57) {
            return Err(Fallo::protocolo(format!("identificador {:#x}: no es un CS35L54/56/57", id)));
        }
        let halo = if self.revision == 0xb0 { HALO_B0 } else { HALO };
        self.regs.escribir(halo, 0)?;
        self.regs.escribir(BUZON, REINICIAR)?;
        dormir_ms(3);
        self.esperar_arranque()?;
        self.regs.secuencia(PARTIDA)?;
        self.orden(NO_HIBERNAR)?;
        self.sin_correcciones = self.regs.leer(PROTECCION)? & SIN_CORRECCIONES != 0;
        self.regs.secuencia(ENLACE)?;
        self.regs.escribir(SILENCIO, u32::from(self.callado))
    }

    fn sonar(&mut self) -> Result<(), Fallo> {
        if self.sonando {
            return Ok(());
        }
        self.sonando = true;
        let r = self.orden(SONAR).and_then(|_| {
            for _ in 0..100 {
                if self.regs.leer(ESTADO_POTENCIA)? == 0 {
                    return Ok(());
                }
                nv::hilo::dormir(Duracion::desde_us(500));
            }
            Err(Fallo::protocolo(format!("el CS35L{:02x} no llegó a encenderse en 50 ms", self.tipo)))
        });
        // Cada amplificador devuelve por su propia ranura para no pisarse.
        let vuelta = 1u32.checked_shl(self.indice as u32).unwrap_or(0) & TX_TODOS;
        self.regs.cambiar(ASP1_ENABLES1, RX1_RX2 | vuelta, RX1_RX2 | vuelta)?;
        r
    }

    fn parar(&mut self) -> Result<(), Fallo> {
        if !self.sonando {
            return Ok(());
        }
        self.sonando = false;
        let r = self.orden(PAUSAR);
        self.regs.cambiar(ASP1_ENABLES1, RX1_RX2 | TX_TODOS, 0)?;
        r
    }
}

impl Comun for Amplificador {
    fn describir(&self) -> String {
        format!(
            "amplificador CS35L{:02x} en I²C {:#04x}, revisión {:#x}, número {}{}\n",
            self.tipo,
            self.regs.i2c.direccion(),
            self.revision,
            self.indice.saturating_add(1),
            if self.sin_correcciones { ", solo con su programa grabado (sin correcciones ni ajuste del equipo)" } else { "" },
        )
    }

    fn diario(&self) -> Vec<String> {
        self.diario.clone()
    }

    fn ausente(&self) -> bool {
        false
    }

    fn suspender(&mut self) -> Vec<String> {
        match self.parar() {
            Ok(()) => Vec::new(),
            Err(f) => alloc::vec![format!("CS35L{:02x} al dormir: {}", self.tipo, f)],
        }
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        if let Some(l) = &self.linea {
            l.escribir(true)?;
        }
        self.sonando = false;
        self.preparar_chip()?;
        let nota = format!("CS35L{:02x}: reiniciado y configurado", self.tipo);
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: alloc::vec![nota] })
    }
}

impl CodecSonido for Amplificador {
    fn enlace(&self) -> TipoEnlace {
        TipoEnlace::I2s
    }

    fn es_amplificador(&self) -> bool {
        true
    }

    fn puntos(&self) -> Vec<Punto> {
        Vec::new()
    }

    fn tomar_fallos(&mut self) -> Vec<String> {
        core::mem::take(&mut self.fallos)
    }

    fn preparar(&mut self, punto: u32, volumen: u32, silencio: bool) -> Result<Option<i32>, Fallo> {
        self.fijar_volumen(punto, volumen, silencio)
    }

    fn conectar(&mut self, _punto: u32, _enlace: &Enlace) -> Result<(), Fallo> {
        self.sonar()
    }

    fn desconectar(&mut self, _punto: u32) -> Result<(), Fallo> {
        self.parar()
    }

    /// El volumen lo pone el conversor del códec; aquí solo se calla.
    fn fijar_volumen(&mut self, _punto: u32, volumen: u32, silencio: bool) -> Result<Option<i32>, Fallo> {
        self.callado = silencio || volumen == 0;
        self.regs.escribir(SILENCIO, u32::from(self.callado))?;
        Ok(None)
    }

    fn atender(&mut self, _numero: u32, _paquete: &Paquete) -> Vec<Novedad> {
        Vec::new()
    }
}

/// El número de este amplificador según su dirección de I²C. Las direcciones que
/// el equipo no nombra son alias para hablar a varios a la vez: no se toman.
fn indice(acpi: &dyn AparatoAcpi, direccion: u16) -> Result<usize, Fallo> {
    // Lenovo Yoga Book 9i: su `cirrus,dev-index` está mal.
    let yoga = acpi.tiene("_SUB")
        && matches!(acpi.evaluar("_SUB", &[])?, Valor::Texto(t) if t.eq_ignore_ascii_case("17AA390B"));
    if yoga {
        return match direccion {
            0x30 => Ok(1),
            0x31 => Ok(0),
            _ => Err(Fallo::ausente("un amplificador en esa dirección (es un alias)")),
        };
    }
    let Some(lista) = propiedad(acpi, "cirrus,dev-index")? else {
        return Err(Fallo::no_soportado("un equipo que no describe sus amplificadores en _DSD"));
    };
    lista
        .iter()
        .position(|d| *d == u64::from(direccion))
        .ok_or_else(|| Fallo::ausente("un amplificador en esa dirección (cirrus,dev-index no la nombra)"))
}

pub fn arrancar(i2c: Box<dyn AparatoI2c>, tipo: u8) -> Result<Box<dyn CodecSonido>, Fallo> {
    let Some(acpi) = i2c.acpi() else {
        return Err(Fallo::ausente("el aparato del ACPI del amplificador"));
    };
    let indice = indice(acpi, i2c.direccion())?;
    let mut diario = Vec::new();
    let reinicio = reinicio_dsd(acpi, indice)?;
    let linea = tomar_linea(acpi, reinicio, &mut diario);
    let mut a = Amplificador {
        regs: Registros32 { i2c },
        tipo,
        indice,
        linea,
        revision: 0,
        sin_correcciones: false,
        sonando: false,
        callado: false,
        diario,
        fallos: Vec::new(),
    };
    a.preparar_chip()?;
    Ok(Box::new(a))
}
