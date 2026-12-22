//! La parte fija de ACPI: bloque de eventos y de control PM1, temporizador PM
//! de 3,579545 MHz, botón de encendido y apagado (`SLP_EN` con el tipo de
//! `\_S5`).

use alloc::sync::Arc;

use biblioteca::sinc::{Mutex, Una};

use super::interrupciones::{Fuente, Interrupciones, LineaVirtual};
use super::mapa;
use super::reloj::{Reloj, Temporizado};
use super::sistema::Mandos;
use crate::interfaz::{AparatoVirtual, Linea};

const FRECUENCIA_HZ: u64 = 3_579_545;
const TMR_STS: u16 = 1 << 0;
const PWRBTN_STS: u16 = 1 << 8;
/// Bits de habilitación que existen (TMR, botón global, de encendido, de
/// suspensión y RTC).
const EVENTOS: u16 = 0x0721;
const SCI_EN: u16 = 1;
const SLP_EN: u16 = 1 << 13;

#[derive(Default)]
struct Estado {
    estado: u16,
    habilitados: u16,
    control: u16,
    /// Vueltas del bit 31 ya contadas en `estado`.
    vueltas: u64,
}

pub struct Pm {
    estado: Mutex<Estado>,
    reloj: Arc<Reloj>,
    sci: LineaVirtual,
    mandos: Una<Arc<dyn Mandos>>,
}

impl Pm {
    pub fn nuevo(reloj: Arc<Reloj>, tejido: Arc<Interrupciones>) -> Pm {
        Pm {
            estado: Mutex::new(Estado::default()),
            reloj,
            sci: LineaVirtual::nueva(tejido, Fuente::isa(mapa::IRQ_SCI)),
            mandos: Una::new(),
        }
    }

    pub fn conectar(&self, mandos: Arc<dyn Mandos>) {
        let _ = self.mandos.iniciar(mandos);
    }

    fn cuenta(&self) -> u64 {
        (self.reloj.ahora().max(0) as u128 * u128::from(FRECUENCIA_HZ) / 1_000_000_000) as u64
    }

    fn actualizar(&self, e: &mut Estado) {
        let vueltas = self.cuenta() >> 31;
        if vueltas != e.vueltas {
            e.vueltas = vueltas;
            e.estado |= TMR_STS;
        }
        self.sci.nivel(e.estado & e.habilitados & EVENTOS != 0);
    }

    /// Pulsa el botón de encendido (el sistema invitado decide qué hacer).
    pub fn boton_encendido(&self) {
        let mut e = self.estado.tomar();
        e.estado |= PWRBTN_STS;
        self.actualizar(&mut e);
    }

    fn byte(&self, e: &Estado, puerto: u16) -> u8 {
        let palabra = |v: u16, alto: bool| v.to_le_bytes()[usize::from(alto)];
        match puerto.wrapping_sub(mapa::PM1_EVENTOS) {
            d @ 0..=1 => palabra(e.estado, d == 1),
            d @ 2..=3 => palabra(e.habilitados, d == 3),
            d @ 4..=5 => palabra(e.control | SCI_EN, d == 5),
            d @ 8..=11 => (self.cuenta() as u32).to_le_bytes()[usize::from(d - 8)],
            _ => 0xFF,
        }
    }
}

/// Un bloque de puertos de ACPI que empieza en `base`.
pub struct BloquePm {
    pub pm: Arc<Pm>,
    pub base: u16,
}

impl AparatoVirtual for BloquePm {
    fn nombre(&self) -> &str {
        "acpi-pm"
    }

    fn leer(&self, desplazamiento: u64, datos: &mut [u8]) {
        let mut e = self.pm.estado.tomar();
        self.pm.actualizar(&mut e);
        let inicio = self.base + desplazamiento as u16;
        // El temporizador se lee entero de una sola muestra.
        if inicio == mapa::PM_TEMPORIZADOR && datos.len() == 4 {
            datos.copy_from_slice(&(self.pm.cuenta() as u32).to_le_bytes());
            return;
        }
        for (i, byte) in datos.iter_mut().enumerate() {
            *byte = self.pm.byte(&e, inicio + i as u16);
        }
    }

    fn escribir(&self, desplazamiento: u64, datos: &[u8]) {
        let mut apagar = false;
        {
            let mut e = self.pm.estado.tomar();
            for (i, &v) in datos.iter().enumerate() {
                let puerto = self.base + (desplazamiento as usize + i) as u16;
                let d = puerto.wrapping_sub(mapa::PM1_EVENTOS);
                let corrimiento = (d & 1) * 8;
                let valor = u16::from(v) << corrimiento;
                let resto = !(0xFFu16 << corrimiento);
                match d {
                    0..=1 => e.estado &= !valor,
                    2..=3 => e.habilitados = (e.habilitados & resto) | valor,
                    4..=5 => {
                        e.control = ((e.control & resto) | valor) & !SLP_EN;
                        if valor & SLP_EN != 0 && (e.control >> 10) & 7 == mapa::SLP_TIPO_APAGAR {
                            apagar = true;
                        }
                    }
                    _ => {}
                }
            }
            self.pm.actualizar(&mut e);
        }
        self.pm.reloj.avisar();
        if apagar && let Some(m) = self.pm.mandos.obtener() {
            m.pedir_apagado();
        }
    }

    fn reiniciar(&self) {
        *self.pm.estado.tomar() = Estado::default();
    }
}

impl Temporizado for Pm {
    fn proximo(&self) -> Option<i64> {
        let e = self.estado.tomar();
        (e.habilitados & TMR_STS != 0).then(|| {
            let tics = (e.vueltas + 1) << 31;
            (u128::from(tics) * 1_000_000_000).div_ceil(u128::from(FRECUENCIA_HZ)) as i64
        })
    }

    fn vencer(&self, _ahora: i64) {
        let mut e = self.estado.tomar();
        self.actualizar(&mut e);
    }
}
