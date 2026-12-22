//! El HPET: contador de 64 bits a 100 MHz y tres comparadores (de un disparo
//! o periódicos, por flanco, por nivel o por MSI, con el reemplazo heredado
//! del PIT y el RTC).

use alloc::sync::Arc;

use biblioteca::sinc::Mutex;

use super::interrupciones::{Fuente, Interrupciones, LineaVirtual};
use super::reloj::{Reloj, Temporizado};
use crate::interfaz::{AparatoVirtual, Linea, Mensajes};

/// Nanosegundos por tic.
const PERIODO_NS: i64 = 10;
const COMPARADORES: usize = 3;
/// GSI a los que se puede encaminar un comparador (20 a 23).
const RUTAS: u32 = 0x00F0_0000;
const PERIODO_MINIMO_TICS: u64 = 5_000;

/// Capacidades: revisión 1, tres comparadores, 64 bits, reemplazo heredado,
/// fabricante y periodo en femtosegundos.
pub const CAPACIDADES: u64 =
    0x01 | ((COMPARADORES as u64 - 1) << 8) | (1 << 13) | (1 << 15) | (0x4E55 << 16) | ((PERIODO_NS as u64 * 1_000_000) << 32);

const POR_NIVEL: u64 = 1 << 1;
const HABILITADO: u64 = 1 << 2;
const PERIODICO: u64 = 1 << 3;
const PUEDE_PERIODICO: u64 = 1 << 4;
const DE_64: u64 = 1 << 5;
const FIJAR_ACUMULADOR: u64 = 1 << 6;
const MODO_32: u64 = 1 << 8;
const POR_MSI: u64 = 1 << 14;
const PUEDE_MSI: u64 = 1 << 15;
/// Bits que escribe el invitado.
const ESCRIBIBLES: u64 = POR_NIVEL | HABILITADO | PERIODICO | FIJAR_ACUMULADOR | MODO_32 | (0x1F << 9) | POR_MSI;

#[derive(Clone, Copy)]
struct Comparador {
    configuracion: u64,
    comparador: u64,
    periodo: u64,
    msi: u64,
    /// Valor del contador en el que dispara la próxima vez.
    proximo: Option<i64>,
}

struct Estado {
    general: u64,
    estado_interrupcion: u64,
    /// Valor del contador mientras está parado, o al arrancar.
    base: u64,
    inicio: i64,
    comparadores: [Comparador; COMPARADORES],
}

fn estado_inicial() -> Estado {
    let comparador = Comparador {
        configuracion: PUEDE_PERIODICO | DE_64 | PUEDE_MSI | (u64::from(RUTAS) << 32),
        comparador: u64::MAX,
        periodo: 0,
        msi: 0,
        proximo: None,
    };
    Estado { general: 0, estado_interrupcion: 0, base: 0, inicio: 0, comparadores: [comparador; COMPARADORES] }
}

impl Estado {
    fn en_marcha(&self) -> bool {
        self.general & 1 != 0
    }

    fn contador(&self, ahora: i64) -> u64 {
        if self.en_marcha() {
            self.base.wrapping_add(((ahora - self.inicio).max(0) / PERIODO_NS) as u64)
        } else {
            self.base
        }
    }

    /// Instante en que el contador llega al comparador.
    fn programar(&mut self, i: usize, ahora: i64) {
        let en_marcha = self.en_marcha();
        let contador = self.contador(ahora);
        let c = &mut self.comparadores[i];
        c.proximo = en_marcha.then(|| {
            let mut faltan = c.comparador.wrapping_sub(contador);
            if c.configuracion & MODO_32 != 0 {
                faltan &= 0xFFFF_FFFF;
            }
            ahora.saturating_add(i64::try_from(faltan).unwrap_or(i64::MAX).saturating_mul(PERIODO_NS))
        });
    }
}

pub struct Hpet {
    estado: Mutex<Estado>,
    reloj: Arc<Reloj>,
    tejido: Arc<Interrupciones>,
    heredadas: [LineaVirtual; 2],
    rutas: [LineaVirtual; 4],
}

impl Hpet {
    pub fn nuevo(reloj: Arc<Reloj>, tejido: Arc<Interrupciones>) -> Hpet {
        let linea = |f: Fuente| LineaVirtual::nueva(tejido.clone(), f);
        Hpet {
            estado: Mutex::new(estado_inicial()),
            reloj,
            heredadas: [linea(Fuente::isa(0)), linea(Fuente::isa(8))],
            rutas: [linea(Fuente::patilla(20)), linea(Fuente::patilla(21)), linea(Fuente::patilla(22)), linea(Fuente::patilla(23))],
            tejido,
        }
    }

    /// La línea del comparador `i` según su configuración.
    fn linea(&self, e: &Estado, i: usize) -> Option<&LineaVirtual> {
        if e.general & 2 != 0 && i < 2 {
            return Some(&self.heredadas[i]);
        }
        let ruta = (e.comparadores[i].configuracion >> 9) & 0x1F;
        self.rutas.get(usize::try_from(ruta).ok()?.checked_sub(20)?)
    }

    fn bajar(&self, e: &mut Estado, i: usize) {
        e.estado_interrupcion &= !(1 << i);
        if let Some(l) = self.linea(e, i) {
            l.nivel(false);
        }
    }

    fn disparar(&self, e: &mut Estado, i: usize) {
        let c = e.comparadores[i];
        let por_nivel = c.configuracion & POR_NIVEL != 0;
        if por_nivel {
            e.estado_interrupcion |= 1 << i;
        }
        if c.configuracion & HABILITADO == 0 {
            return;
        }
        if c.configuracion & POR_MSI != 0 {
            self.tejido.enviar(c.msi >> 32, c.msi as u32);
        } else if let Some(l) = self.linea(e, i) {
            if por_nivel {
                l.nivel(true);
            } else {
                l.pulso();
            }
        }
    }

    fn registro(e: &Estado, desplazamiento: u64, ahora: i64) -> u64 {
        match desplazamiento {
            0x000 => CAPACIDADES,
            0x010 => e.general,
            0x020 => e.estado_interrupcion,
            0x0F0 => e.contador(ahora),
            0x100..=0x15F => {
                let c = &e.comparadores[((desplazamiento - 0x100) / 0x20) as usize];
                match (desplazamiento - 0x100) % 0x20 {
                    0x00 => c.configuracion,
                    0x08 => c.comparador,
                    0x10 => c.msi,
                    _ => 0,
                }
            }
            _ => 0,
        }
    }

    /// Escribe los bits `mascara` del registro de 64 bits en `desplazamiento`.
    fn fijar(&self, e: &mut Estado, desplazamiento: u64, valor: u64, mascara: u64, ahora: i64) {
        let mezclar = |viejo: u64| (viejo & !mascara) | (valor & mascara);
        match desplazamiento {
            0x010 => {
                let nuevo = mezclar(e.general) & 3;
                if nuevo == e.general {
                    return;
                }
                for i in 0..COMPARADORES {
                    self.bajar(e, i);
                }
                let contador = e.contador(ahora);
                e.general = nuevo;
                e.base = contador;
                e.inicio = ahora;
                self.tejido.fijar_reemplazo_hpet(nuevo & 2 != 0);
                for i in 0..COMPARADORES {
                    e.programar(i, ahora);
                }
            }
            0x020 => {
                for i in 0..COMPARADORES {
                    if valor & mascara & (1 << i) != 0 {
                        self.bajar(e, i);
                    }
                }
            }
            0x0F0 => {
                e.base = mezclar(e.contador(ahora));
                e.inicio = ahora;
                for i in 0..COMPARADORES {
                    e.programar(i, ahora);
                }
            }
            0x100..=0x15F => {
                let i = ((desplazamiento - 0x100) / 0x20) as usize;
                match (desplazamiento - 0x100) % 0x20 {
                    0x00 => {
                        self.bajar(e, i);
                        let c = &mut e.comparadores[i];
                        let m = mascara & ESCRIBIBLES;
                        c.configuracion = (c.configuracion & !m) | (valor & m);
                        if c.configuracion & MODO_32 != 0 {
                            c.comparador &= 0xFFFF_FFFF;
                            c.periodo &= 0xFFFF_FFFF;
                        }
                        e.programar(i, ahora);
                    }
                    0x08 => {
                        let c = &mut e.comparadores[i];
                        let ancho = if c.configuracion & MODO_32 != 0 { 0xFFFF_FFFF } else { u64::MAX };
                        let periodico = c.configuracion & PERIODICO != 0;
                        if !periodico || c.configuracion & FIJAR_ACUMULADOR != 0 {
                            c.comparador = mezclar(c.comparador) & ancho;
                        }
                        if periodico {
                            c.periodo = (mezclar(c.periodo) & ancho).min(ancho >> 1);
                        }
                        c.configuracion &= !FIJAR_ACUMULADOR;
                        e.programar(i, ahora);
                    }
                    0x10 => e.comparadores[i].msi = mezclar(e.comparadores[i].msi),
                    _ => {}
                }
            }
            _ => {}
        }
        self.reloj.avisar();
    }
}

impl AparatoVirtual for Hpet {
    fn nombre(&self) -> &str {
        "hpet"
    }

    fn leer(&self, desplazamiento: u64, datos: &mut [u8]) {
        let ahora = self.reloj.ahora();
        let e = self.estado.tomar();
        let valor = Self::registro(&e, desplazamiento & !7, ahora) >> ((desplazamiento & 7) * 8);
        for (destino, origen) in datos.iter_mut().zip(valor.to_le_bytes()) {
            *destino = origen;
        }
    }

    fn escribir(&self, desplazamiento: u64, datos: &[u8]) {
        if datos.len() > 8 {
            return;
        }
        let ahora = self.reloj.ahora();
        let corrimiento = (desplazamiento & 7) * 8;
        let mut crudo = [0u8; 8];
        crudo[..datos.len()].copy_from_slice(datos);
        let mascara = if datos.len() == 8 { u64::MAX } else { (1 << (datos.len() * 8)) - 1 };
        let mut e = self.estado.tomar();
        self.fijar(&mut e, desplazamiento & !7, u64::from_le_bytes(crudo) << corrimiento, mascara << corrimiento, ahora);
    }

    fn reiniciar(&self) {
        *self.estado.tomar() = estado_inicial();
        self.tejido.fijar_reemplazo_hpet(false);
    }
}

impl Temporizado for Hpet {
    fn proximo(&self) -> Option<i64> {
        self.estado.tomar().comparadores.iter().filter_map(|c| c.proximo).min()
    }

    fn vencer(&self, ahora: i64) {
        let mut e = self.estado.tomar();
        for i in 0..COMPARADORES {
            let Some(proximo) = e.comparadores[i].proximo.filter(|p| *p <= ahora) else {
                continue;
            };
            let c = &mut e.comparadores[i];
            if c.configuracion & PERIODICO != 0 && c.periodo != 0 {
                let periodo = c.periodo.max(PERIODO_MINIMO_TICS);
                let ns = (periodo as i64).saturating_mul(PERIODO_NS);
                // Se saltan los periodos perdidos y el comparador sigue su serie.
                let vueltas = 1 + (ahora - proximo) / ns;
                c.comparador = c.comparador.wrapping_add((vueltas as u64).wrapping_mul(periodo));
                if c.configuracion & MODO_32 != 0 {
                    c.comparador &= 0xFFFF_FFFF;
                }
                c.proximo = Some(proximo.saturating_add(vueltas.saturating_mul(ns)));
            } else {
                // De un disparo: la próxima coincidencia es tras la vuelta entera.
                c.proximo = None;
            }
            self.disparar(&mut e, i);
        }
    }
}
