//! Lo que gasta y lo que se calienta: dormir entre balizas, frenar cuando el chip
//! se calienta y apagarlo antes de que se dañe.

use alloc::format;
use alloc::string::String;

use biblioteca::tiempo::monotonico;
use controlador::Fallo;
use controlador::familias::wifi::{Ahorro, Evento, Interruptor};
use intel_wifi::reg::{DRV_GP1_CLR, DRV_GP1_SET, GP1_CMD_BLOCKED, GP1_CT_KILL_EXIT};
use intel_wifi::{Arma, Paq, en32};

use crate::chip::{BSS, Chip, PAN, SEGUNDO};
use crate::modelos::Serie;

const TABLA: u8 = 0x77;
const CORTE: u8 = 0xa4;
/// Por aquí también se le dice al firmware que no se le mandarán órdenes.
const MBX_C: usize = 0x430;
const MBX_SIN_ORDENES: u32 = 4;

/// Lo que se deja enfriar.
const ENFRIAR: i64 = 5 * SEGUNDO;
/// Una medida que mandaría apagar se confirma con otra.
const CONFIRMAR: i64 = 300_000_000;

mod bandera {
    pub const DUERME: u16 = 1 << 0;
    pub const ADMINISTRA: u16 = 1 << 1;
    pub const SALTA_DTIM: u16 = 1 << 2;
    pub const AVANZADO: u16 = 1 << 9;
}

/// Cuánto espera tras recibir y tras enviar (ms), cuántas balizas duerme cada vez
/// que no hay nada, y cuántos DTIM se salta.
type Renglon = (u32, u32, [u32; 5], u32);
/// La última siesta llega hasta el DTIM.
const DTIM: u32 = 0xff;

/// Por cada cuánto va el DTIM: hasta 2 balizas, hasta 10 y más.
const TABLAS: [[Renglon; 5]; 3] = [
    [
        (200, 500, [1, 1, 2, 2, DTIM], 0),
        (200, 300, [1, 2, 2, 2, DTIM], 0),
        (50, 100, [2, 2, 2, 2, DTIM], 0),
        (50, 25, [2, 2, 4, 4, DTIM], 1),
        (25, 25, [2, 2, 4, 6, DTIM], 2),
    ],
    [(200, 500, [1, 2, 3, 4, 4], 0), (200, 300, [1, 2, 3, 4, 7], 0), (50, 100, [2, 4, 6, 7, 9], 0), (50, 25, [2, 4, 6, 9, 10], 1), (25, 25, [2, 4, 6, 10, 10], 2)],
    [
        (200, 500, [1, 2, 3, 4, DTIM], 0),
        (200, 300, [2, 4, 6, 7, DTIM], 0),
        (50, 100, [2, 7, 9, 9, DTIM], 0),
        (50, 25, [2, 7, 9, 9, DTIM], 0),
        (25, 25, [4, 7, 10, 10, DTIM], 0),
    ],
];
/// Las del ahorro avanzado son las mismas para cualquier DTIM.
const AVANZADA: ([u32; 5], [u32; 5]) = ([1, 2, 4, 6, DTIM], [1, 2, 6, 8, DTIM]);
const ESPERA_AVANZADA: u32 = 50;
/// Balizas que puede dormir de una vez.
const SIESTA_MAX: u32 = 10;
const NIVELES: usize = 5;

#[derive(Clone, Copy, Debug, Default)]
pub struct Calor {
    /// Cuánto se frena: 0 nada, 1 con una antena de envío, 2 además sin 802.11n.
    pub nivel: u8,
    pub grados: Option<i32>,
    /// Cuándo se vuelve a medir una temperatura que mandaría apagar.
    confirmar: i64,
    /// Lo último que se le dijo sobre dormir.
    mandada: Option<Dormir>,
}

/// La orden de dormir.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Dormir {
    banderas: u16,
    /// Tras recibir y tras enviar, en µs.
    esperas: (u32, u32),
    siestas: [u32; 5],
    balizas: u32,
}

impl Calor {
    pub fn olvidar(&mut self) {
        *self = Calor { grados: self.grados, ..Calor::default() };
    }
}

/// Lo que duerme en ese nivel con el DTIM cada tantas balizas.
fn dormir(nivel: usize, dtim: u32, avanzado: bool) -> Dormir {
    let rango = match dtim {
        0..=2 => 0,
        3..=10 => 1,
        _ => 2,
    };
    let n = nivel.min(NIVELES - 1);
    let (mut d, tabla, salta) = if avanzado {
        let hondo = n == NIVELES - 1;
        let tabla = if hondo { AVANZADA.1 } else { AVANZADA.0 };
        let balizas = if hondo && rango != 1 { 2 } else { 0 };
        let banderas = bandera::DUERME | bandera::ADMINISTRA | bandera::AVANZADO;
        (Dormir { banderas, esperas: (ESPERA_AVANZADA, ESPERA_AVANZADA), siestas: tabla, balizas }, tabla, if hondo { 2 } else { 0 })
    } else {
        let (rx, tx, tabla, salta) = TABLAS[rango][n];
        (Dormir { banderas: bandera::DUERME, esperas: (rx * 1024, tx * 1024), siestas: tabla, balizas: 0 }, tabla, salta)
    };
    let (salta, periodo) = if dtim == 0 { (0, 1) } else { (salta, dtim) };
    let mut maximo = if dtim == 0 { [1; 5] } else { tabla };
    if dtim != 0 {
        maximo[4] = salta + 1;
    }
    if salta != 0 {
        d.banderas |= bandera::SALTA_DTIM;
    }
    if d.siestas[4] == DTIM {
        d.siestas[4] = periodo * (salta + 1);
    }
    if d.siestas[4] > periodo {
        d.siestas[4] = d.siestas[4] / periodo * periodo;
    }
    d.siestas[4] = d.siestas[4].min(SIESTA_MAX);
    // Ninguna más larga que la que le sigue.
    for i in (0..5).rev() {
        d.siestas[i] = d.siestas[i].min(maximo[i] * periodo);
        if i < 4 {
            d.siestas[i] = d.siestas[i].min(d.siestas[i + 1]);
        }
    }
    d
}

impl Chip {
    // --- Dormir ----------------------------------------------------------------------------

    /// El firmware puede apagar el receptor entre balizas.
    pub fn duerme(&self) -> bool {
        self.calor.mandada.is_some_and(|d| d.banderas & bandera::DUERME != 0)
    }

    pub fn poner_ahorro(&mut self, interfaz: u8, a: &Ahorro) -> Result<(), Fallo> {
        let r = self.red(interfaz)?;
        self.redes[r].ahorro = *a;
        self.fijar_sueno(false)
    }

    /// Cuánto conviene dormir ahora.
    fn conviene(&self) -> Dormir {
        let bss = &self.redes[BSS];
        // Un punto propio y un monitor tienen que oír siempre.
        if self.redes[PAN].i.is_some() || self.hay_monitor() {
            return Dormir::default();
        }
        let avanzado = self.m.ahorro_avanzado();
        let dtim = bss.datos.as_ref().map_or(1, |d| u32::from(d.dtim.max(1)));
        // Caliente se duerme aunque no se haya pedido.
        let por_calor = match (self.calor.nivel, self.m.vieja()) {
            (0, _) => None,
            (1, true) => Some(2),
            (2, true) => Some(3),
            _ => Some(4),
        };
        if let Some(n) = por_calor.filter(|_| bss.asociada()) {
            return dormir(n, dtim, avanzado);
        }
        if !bss.ahorro.activo {
            return Dormir::default();
        }
        if bss.asociada() {
            let nivel = match bss.ahorro.dormir_dtims {
                0 | 1 => 0,
                2 => 3,
                _ => 4,
            };
            return dormir(nivel, dtim, avanzado);
        }
        // Sin conexión ni intento de tenerla no hay nada que oír; los 5000 no saben.
        if bss.contexto.is_none() && !matches!(self.m.serie, Serie::K5000 | Serie::K5150) {
            return dormir(4, 20, avanzado);
        }
        Dormir::default()
    }

    /// `POWER_TABLE`. No se toca durante una búsqueda: se rehace al terminar.
    pub fn fijar_sueno(&mut self, forzar: bool) -> Result<(), Fallo> {
        let d = self.conviene();
        if self.busca.is_some() || !forzar && self.calor.mandada == Some(d) {
            return Ok(());
        }
        let mut a = Arma::nueva();
        a.h(d.banderas).b(0).b(0).w(d.esperas.0).w(d.esperas.1);
        for s in d.siestas {
            a.w(s);
        }
        a.w(d.balizas);
        self.orden(TABLA, &a).map_err(|f| f.en("decir cuánto dormir"))?;
        self.calor.mandada = Some(d);
        // Con el receptor durmiendo cambian las antenas que se fuerzan.
        for r in 0..self.hay_redes() {
            if self.redes[r].i.is_some() {
                self.comprometer(r, false)?;
            }
        }
        Ok(())
    }

    // --- Calor -------------------------------------------------------------------------------

    /// Con cuántos grados el firmware corta la radio por su cuenta.
    pub fn fijar_corte(&mut self) -> Result<(), Fallo> {
        self.t.registros().escribir32(DRV_GP1_CLR, GP1_CT_KILL_EXIT);
        let mut a = Arma::nueva();
        if self.m.sale_del_corte() {
            a.w(VUELVE as u32).w(0).w(self.m.corte() as u32);
        } else {
            // El 5150 mide en unidades suyas.
            let tope = if self.m.serie == Serie::K5150 { (self.m.corte() + KELVIN - self.desvio()) * -5 } else { self.m.corte() };
            a.w(0).w(0).w(tope as u32);
        }
        self.orden(CORTE, &a).map_err(|f| f.en("fijar el corte por calor"))?;
        Ok(())
    }

    /// Lo que se aparta de la recta el termómetro del 5150, según la fábrica.
    fn desvio(&self) -> i32 {
        i32::from(self.fab.kelvin) - i32::from(self.fab.kelvin_tension) / -5
    }

    /// Lo que dice el termómetro del chip.
    pub fn anotar_temperatura(&mut self, cruda: i32) {
        let grados = if self.m.serie == Serie::K5150 { (cruda / -5).saturating_add(self.desvio()) - KELVIN } else { cruda };
        if !(-40..=200).contains(&grados) {
            return;
        }
        self.calor.grados = Some(grados);
        let tope = self.m.corte();
        if grados >= tope {
            let ahora = monotonico();
            if self.calor.confirmar == 0 {
                self.calor.confirmar = ahora.saturating_add(CONFIRMAR);
            } else if ahora >= self.calor.confirmar {
                self.calor.confirmar = 0;
                self.apagar_por_calor(grados);
            }
            return;
        }
        self.calor.confirmar = 0;
        let nivel = if self.m.vieja() {
            match grados {
                100.. => 2,
                90.. => 1,
                _ => 0,
            }
        } else {
            // Se frena a una temperatura y se suelta a otra, para no ir y venir.
            match (self.calor.nivel, grados) {
                (0, ..=104) => 0,
                (1, ..=95) => 0,
                (2, ..=100) => 1,
                (0, _) => 1,
                (_, 110..) => 2,
                (n, _) => n,
            }
        };
        if nivel == self.calor.nivel {
            return;
        }
        self.calor.nivel = nivel;
        self.diario.anotar(format!(
            "el chip está a {} °C: {}",
            grados,
            match nivel {
                0 => "vuelve a trabajar sin freno",
                1 => "duerme más y envía por una antena",
                _ => "envía y recibe lo mínimo",
            }
        ));
        if self.busca.is_some() {
            return;
        }
        if let Err(f) = self.fijar_sueno(true).and_then(|()| self.rehacer_antenas()) {
            self.diario.avisar(format!("frenar por calor: {}", f));
        }
    }

    /// Cada segundo: pide la medida que confirma un calor excesivo.
    pub fn revisar_calor(&mut self, ahora: i64) {
        if self.calor.confirmar != 0
            && ahora >= self.calor.confirmar
            && let Err(f) = self.pedir_estadisticas(false)
        {
            self.diario.anotar(format!("confirmar la temperatura: {}", f));
        }
    }

    pub fn apagar_por_calor(&mut self, grados: i32) {
        if self.enfriar != 0 {
            return;
        }
        self.diario.avisar(format!("el chip llegó a {} °C: se apaga para enfriarse y vuelve en 5 s", grados));
        self.enfriar = monotonico().saturating_add(ENFRIAR);
        self.motivo = format!("se apagó por calor ({} °C)", grados);
        if let Err(f) = self.t.parar() {
            self.diario.avisar(format!("parar el chip por calor: {}", f));
        }
        self.olvidar();
    }

    /// `CARD_STATE`: el firmware dejó de usar la radio, y por qué.
    pub fn aviso_tarjeta(&mut self, p: &Paq) {
        const INTERRUPTOR: u32 = 1;
        const EQUIPO: u32 = 2;
        const CALOR: u32 = 4;
        const SIN_RED: u32 = 0x10;
        let porque = en32(&p.datos, 0);
        if porque & (INTERRUPTOR | EQUIPO | CALOR) != 0 {
            let r = self.t.registros();
            r.escribir32(DRV_GP1_SET, GP1_CMD_BLOCKED);
            r.escribir32(MBX_C, MBX_SIN_ORDENES);
            if porque & SIN_RED == 0 {
                r.escribir32(DRV_GP1_CLR, GP1_CMD_BLOCKED);
                r.escribir32(MBX_C, MBX_SIN_ORDENES);
            }
        }
        if porque & CALOR != 0 {
            return self.apagar_por_calor(self.calor.grados.unwrap_or(self.m.corte()));
        }
        if porque & INTERRUPTOR != 0 && !self.tapada {
            self.tapada = true;
            self.diario.anotar("el interruptor apagó la radio");
            let _ = self.t.parar();
            self.olvidar();
            self.evento(Evento::Interruptor(Interruptor { apagada: true }));
        }
    }

    /// Lo que se sabe del chip en marcha, para `describir`.
    pub fn salud(&self) -> String {
        let mut s = String::from("tasas en el controlador");
        if let Some(g) = self.calor.grados {
            s.push_str(&format!(", {} °C", g));
        }
        if self.calor.nivel != 0 {
            s.push_str(&format!(" (freno {})", self.calor.nivel));
        }
        if self.ruido != 0 {
            s.push_str(&format!(", ruido de {} dBm", self.ruido));
        }
        if self.m.bluetooth() {
            s.push_str(&format!(", Bluetooth {} ({} esperas)", self.bt.texto(), self.bt.esperas));
        }
        if self.duerme() {
            s.push_str(", duerme entre balizas");
        }
        s
    }
}

/// Con cuántos el firmware vuelve solo de un corte.
const VUELVE: i32 = 95;
const KELVIN: i32 = 273;
