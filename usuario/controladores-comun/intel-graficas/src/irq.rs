//! Las interrupciones de la pantalla: blanqueo de cada tubería y conexión de
//! cada puerto. Un vector (MSI o INTx); lo que no sea de la pantalla queda
//! enmascarado.

use controlador::avisos::Avisos;
use controlador::fallo::Fallo;
use controlador::pci::Vectores;

use crate::chip::Chip;
use crate::mmio::Mmio;

/// Gen 9 y 10: el maestro. Desde gen 11: el de la pantalla. Los mismos bits.
const MAESTRO_PANTALLA: u32 = 0x44200;
const MAESTRO_GFX: u32 = 0x190010;
/// Tarjetas: el maestro por encima de `MAESTRO_GFX`.
const MAESTRO_PLACA: u32 = 0x190008;
const ACTIVAR: u32 = 1 << 31;
const GFX_PANTALLA: u32 = 1 << 16;
const PICO_PCH: u32 = 1 << 23;
const PICO_HPD: u32 = 1 << 21;
const PICO_PUERTO: u32 = 1 << 20;

// Cada juego: máscara (IMR), identidad (IIR, +4) y habilitación (IER, +8).
const TUBERIA: u32 = 0x44404;
const PUERTO: u32 = 0x44444;
const CONEXION_TC: u32 = 0x44474;
const PCH: u32 = 0xc4004;
const PICA: u32 = 0x16fe54;
const PCH_PICA: u32 = 1 << 31;

const BLANQUEO: u32 = 1 << 0;

const HPD_PCH: u32 = 0xc4030;
const HPD_PCH_TC: u32 = 0xc4034;
const HPD_PCH_E: u32 = 0xc403c;
const HPD_TBT: u32 = 0x44030;
const HPD_TC: u32 = 0x44038;
const HPD_PICA: u32 = 0x16f270;

/// Cómo llega la conexión en esta gráfica.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Camino {
    /// Broxton y Gemini Lake: por la gráfica.
    Puerto,
    /// PCH Sunrise y Cannon Point.
    Spt,
    /// PCH Ice Lake en adelante (con los TC también por la gráfica).
    Icp,
    /// Desde Meteor Lake: PICA.
    Pica,
}

fn camino(chip: &Chip) -> Camino {
    match chip.pantalla {
        _ if chip.es_atom9() => Camino::Puerto,
        9 | 10 => Camino::Spt,
        11..=13 => Camino::Icp,
        _ => Camino::Pica,
    }
}

/// Lo que dijo una interrupción.
#[derive(Default)]
pub struct Eventos {
    /// Un bit por tubería que empezó un blanqueo.
    pub blanqueos: u8,
    pub conexion: bool,
}

pub struct Interrupciones {
    vectores: Vectores,
    camino: Camino,
    pantalla: u32,
    placa: bool,
    tuberias: u8,
    /// Tuberías de las que se quiere el blanqueo.
    pedidas: u8,
}

/// Borra lo anotado (se guardan dos) y deja en `habilitadas` solo esas.
fn juego(m: &Mmio, imr: u32, habilitadas: u32) {
    m.escribir(imr, !habilitadas);
    for _ in 0..2 {
        m.escribir(imr + 4, u32::MAX);
        m.asentar(imr + 4);
    }
    m.escribir(imr + 8, habilitadas);
    m.asentar(imr + 8);
}

/// Lee lo anotado y lo borra.
fn tomar(m: &Mmio, imr: u32) -> u32 {
    let v = m.leer(imr + 4);
    if v != 0 && v != u32::MAX {
        m.escribir(imr + 4, v);
        m.asentar(imr + 4);
        return v;
    }
    0
}

impl Interrupciones {
    pub fn nuevas(aparato: &biblioteca::Aparato, avisos: &Avisos, m: &Mmio, chip: &Chip) -> Result<Interrupciones, Fallo> {
        let vectores = Vectores::pedir(aparato, avisos, 0, 1, 1)?;
        let i = Interrupciones {
            vectores,
            camino: camino(chip),
            pantalla: chip.pantalla,
            placa: chip.discreta || chip.graficos >= 1210,
            tuberias: chip.tuberias,
            pedidas: 0,
        };
        i.programar(m);
        Ok(i)
    }

    pub fn nombre(&self) -> &'static str {
        self.vectores.nombre()
    }

    /// Todo lo de la pantalla: al empezar y al despertar.
    pub fn programar(&self, m: &Mmio) {
        self.maestro(m, false);
        match self.camino {
            Camino::Puerto => {
                juego(m, PUERTO, 0x7 << 3);
                m.cambiar(HPD_PCH, 0, 1 << 28 | 1 << 12 | 1 << 4);
            }
            Camino::Spt => {
                juego(m, PCH, 0x1f << 21);
                m.cambiar(HPD_PCH, 0, 1 << 28 | 1 << 20 | 1 << 12 | 1 << 4);
                m.cambiar(HPD_PCH_E, 0, 1 << 4);
            }
            Camino::Icp => {
                // DDI A a D en 16..19; TC en 24..29 (25..30 en DG2).
                juego(m, PCH, 0x7fff_0000);
                m.cambiar(HPD_PCH, 0, 0x8888);
                m.cambiar(HPD_PCH_TC, 0, 0x0088_8888);
                juego(m, CONEXION_TC, 0x003f_003f);
                m.cambiar(HPD_TC, 0, 0x0088_8888);
                m.cambiar(HPD_TBT, 0, 0x0088_8888);
            }
            Camino::Pica => {
                juego(m, PICA, 0x000f_000f);
                for n in 0..4 {
                    m.cambiar(HPD_PICA + 0x200 * n, 0, 1 << 6 | 1 << 2);
                }
                juego(m, PCH, PCH_PICA | 0x000f_0000);
                m.cambiar(HPD_PCH, 0, 0x8888);
            }
        }
        self.tuberias_habilitadas(m);
        self.maestro(m, true);
    }

    /// Las máscaras de las tuberías. Se pierden al apagar su pozo: se vuelven a
    /// poner tras cada cambio de pantalla.
    pub fn tuberias_habilitadas(&self, m: &Mmio) {
        for t in 0..self.tuberias.min(4) {
            let quiere = if self.pedidas & 1 << t != 0 { BLANQUEO } else { 0 };
            juego(m, TUBERIA + 0x10 * u32::from(t), quiere);
        }
    }

    pub fn pedir_blanqueo(&mut self, m: &Mmio, tuberia: u8, si: bool) {
        let bit = 1u8 << tuberia.min(7);
        self.pedidas = if si { self.pedidas | bit } else { self.pedidas & !bit };
        self.tuberias_habilitadas(m);
    }

    fn maestro(&self, m: &Mmio, si: bool) {
        if self.pantalla >= 11 {
            m.escribir(MAESTRO_PANTALLA, if si { ACTIVAR } else { 0 });
            m.escribir(MAESTRO_GFX, if si { ACTIVAR } else { 0 });
            m.asentar(MAESTRO_GFX);
            if self.placa {
                m.escribir(MAESTRO_PLACA, if si { ACTIVAR } else { 0 });
                m.asentar(MAESTRO_PLACA);
            }
        } else {
            m.escribir(MAESTRO_PANTALLA, if si { ACTIVAR } else { 0 });
            m.asentar(MAESTRO_PANTALLA);
        }
    }

    pub fn apagar(&self, m: &Mmio) {
        self.maestro(m, false);
    }

    /// Recoge lo que pasó, lo borra y vuelve a habilitar.
    pub fn atender(&self, m: &Mmio) -> Eventos {
        let mut e = Eventos::default();
        let pico;
        if self.pantalla >= 11 {
            if self.placa {
                m.escribir(MAESTRO_PLACA, 0);
                let t = m.leer(MAESTRO_PLACA);
                m.escribir(MAESTRO_PLACA, t & !ACTIVAR);
            }
            m.escribir(MAESTRO_GFX, 0);
            let gfx = m.leer(MAESTRO_GFX);
            if self.placa {
                m.escribir(MAESTRO_GFX, gfx & !ACTIVAR);
            }
            pico = if gfx & GFX_PANTALLA != 0 {
                m.escribir(MAESTRO_PANTALLA, 0);
                m.leer(MAESTRO_PANTALLA)
            } else {
                0
            };
        } else {
            m.escribir(MAESTRO_PANTALLA, 0);
            pico = m.leer(MAESTRO_PANTALLA) & !ACTIVAR;
        }
        if pico != u32::MAX {
            for t in 0..self.tuberias.min(4) {
                if pico & 1 << (16 + t) != 0 && tomar(m, TUBERIA + 0x10 * u32::from(t)) & BLANQUEO != 0 {
                    e.blanqueos |= 1 << t;
                }
            }
            if pico & PICO_PUERTO != 0 {
                let v = tomar(m, PUERTO);
                e.conexion |= self.camino == Camino::Puerto && v & 0x7 << 3 != 0;
            }
            if pico & PICO_HPD != 0 && self.pantalla <= 13 {
                e.conexion |= tomar(m, CONEXION_TC) != 0;
            }
            if pico & PICO_PCH != 0 {
                // El de PICA se borra con sus habilitaciones quitadas, para no
                // perder ninguno.
                let mut sde = m.leer(PCH + 4);
                if self.camino == Camino::Pica && sde & PCH_PICA != 0 {
                    let antes = m.leer(PICA + 8);
                    m.escribir(PICA + 8, 0);
                    e.conexion |= tomar(m, PICA) != 0;
                    sde = tomar(m, PCH);
                    m.escribir(PICA + 8, antes);
                } else {
                    sde = tomar(m, PCH);
                }
                e.conexion |= sde & !PCH_PICA != 0;
            }
        }
        self.maestro(m, true);
        e
    }

    /// Vuelve a habilitar el vector, ya atendido.
    pub fn confirmar(&self) -> Result<(), Fallo> {
        self.vectores.confirmar(0)
    }
}
