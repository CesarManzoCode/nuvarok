//! Los ajustes que se hacen en marcha con las estadísticas del firmware: cuánta
//! señal pide el receptor para dar algo por trama, y cuánto ruido mete cada
//! antena. Con el primero mal puesto se pierden balizas; con el segundo, 802.11n.

use alloc::format;

use biblioteca::tiempo::monotonico;
use controlador::Fallo;
use controlador::familias::wifi::Banda;
use intel_wifi::{Arma, Paq, en32};

use crate::chip::{BSS, Chip, SEGUNDO};
use crate::modelos::Sensibilidad;

const SENSIBILIDAD: u8 = 0xa8;
const CALIBRA: u8 = 0xb0;
const PIDE_ESTADISTICAS: u8 = 0x9c;

/// Falsas alarmas por cada 200 ms de escucha entre las que se deja quieto.
const ALARMAS_MAX: u32 = 50;
const ALARMAS_MIN: u32 = 5;
const VENTANA_US: u64 = 200 * 1024;
const PASO_CCK: u32 = 3;
const CCK_BASE: u32 = 160;
const RUIDO_MUESTRAS: usize = 20;
const ENERGIA_MUESTRAS: usize = 10;

/// Estadísticas que se promedian para comparar las antenas, y cuánto menos que la
/// mejor recibe una que no está conectada.
const RONDAS: u32 = 16;
const DESCONECTADA: u32 = 15;

/// Sin una estadística en este tiempo se pide.
const SILENCIO: i64 = 60 * SEGUNDO;
/// No se reinicia la radio más seguido.
const ENTRE_REINICIOS: i64 = 3 * SEGUNDO;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Alarmas {
    #[default]
    Muchas,
    Pocas,
    Bien,
}

#[derive(Clone, Copy, Default)]
struct Sensible {
    /// OFDM, OFDM combinada, OFDM×1 y OFDM×1 combinada.
    ofdm: [u32; 4],
    cck: u32,
    cck_combinada: u32,
    energia_cck: u32,
    energia_ofdm: u32,
    como: Alarmas,
    /// El silencio cuando la CCK quedó bien, y las rondas seguidas sin alarmas.
    referencia: u32,
    sin_alarmas: u32,
    silencios: [u32; RUIDO_MUESTRAS],
    cual_silencio: usize,
    energias: [u32; ENERGIA_MUESTRAS],
    cual_energia: usize,
    /// Los contadores de la vez anterior: alarmas y cabeceras malas, OFDM y CCK.
    antes: [u32; 4],
    mandada: Option<[u16; 11]>,
}

#[derive(Clone, Copy, Default)]
struct Ruido {
    rondas: u32,
    silencio: [u32; 3],
    senal: [u32; 3],
    listo: bool,
}

#[derive(Clone, Copy, Default)]
pub struct Ajuste {
    /// Hay una conexión de la que aprender.
    corre: bool,
    sensible: Sensible,
    ruido: Ruido,
    /// Las antenas de recepción que resultaron conectadas; 0 si no se sabe.
    pub activas: u8,
    ultima: i64,
    /// Errores de cabecera la vez anterior y cuándo se contaron.
    cabeceras: u32,
    contadas: i64,
    reiniciada: i64,
}

impl Ajuste {
    pub fn detener(&mut self) {
        self.corre = false;
    }

    pub fn reiniciar_sensibilidad(&mut self, s: &Sensibilidad) {
        self.sensible = Sensible {
            ofdm: s.ofdm.map(|v| v.0),
            cck: s.cck.0,
            cck_combinada: s.cck_combinada.0,
            energia_cck: s.energia_cck,
            energia_ofdm: s.energia_ofdm,
            antes: self.sensible.antes,
            ..Sensible::default()
        };
    }
}

/// Lo que se usa de `STATISTICS`; la forma con Bluetooth lleva tres palabras más.
struct Medida<'a> {
    d: &'a [u8],
    corre: usize,
}

impl Medida<'_> {
    fn de(d: &[u8]) -> Option<Medida<'_>> {
        match d.len() {
            480..=523 => Some(Medida { d, corre: 0 }),
            524.. => Some(Medida { d, corre: 12 }),
            _ => None,
        }
    }

    fn marcas(&self) -> u32 {
        en32(self.d, 0)
    }

    fn ofdm(&self, n: usize) -> u32 {
        en32(self.d, 4 + 4 * n)
    }

    fn cck(&self, n: usize) -> u32 {
        en32(self.d, 84 + 4 * n)
    }

    fn general(&self, n: usize) -> u32 {
        en32(self.d, 164 + 4 * n)
    }

    fn cabeceras_ht(&self) -> u32 {
        en32(self.d, 248 + self.corre)
    }

    fn temperatura(&self) -> i32 {
        en32(self.d, 392 + self.corre) as i32
    }
}

/// Lugares dentro de cada parte.
const CABECERA_MALA: usize = 2;
const FALSA_ALARMA: usize = 7;
const SILENCIO_A: usize = 9;
const VALE: usize = 12;
const ESCUCHA: usize = 13;
const SENAL_A: usize = 15;
const ENERGIA_A: usize = 18;

impl Chip {
    /// Al tomar una red: vuelta al principio.
    pub fn empezar_ajuste(&mut self) -> Result<(), Fallo> {
        self.ajuste.corre = false;
        self.ajuste.reiniciar_sensibilidad(self.m.sensibilidad());
        self.mandar_sensibilidad()
    }

    /// Al asociarse: las ganancias a cero y a medir de nuevo cada antena.
    pub fn empezar_ruido(&mut self) -> Result<(), Fallo> {
        self.ajuste.ruido = Ruido::default();
        self.ajuste.corre = true;
        self.ajuste.ultima = monotonico();
        let op = self.u.calibracion_largo as u8;
        self.orden(CALIBRA, Arma::nueva().b(op).b(0).b(1).b(1).ceros(4)).map_err(|f| f.en("poner en cero las ganancias"))?;
        Ok(())
    }

    /// Pide las estadísticas; con `limpia` el firmware vuelve a contar desde cero.
    pub fn pedir_estadisticas(&mut self, limpia: bool) -> Result<(), Fallo> {
        self.t.orden_suelta(0, PIDE_ESTADISTICAS, &u32::from(limpia).to_le_bytes())
    }

    /// `STATISTICS`: el firmware las manda tras cada baliza.
    pub fn aviso_estadisticas(&mut self, p: &Paq, pedidas: bool) {
        let ahora = monotonico();
        let Some(m) = Medida::de(&p.datos) else {
            return self.diario.anotar(format!("estadísticas de {} bytes", p.datos.len()));
        };
        self.anotar_temperatura(m.temperatura());
        self.anotar_ruido_de_fondo(&m);
        if pedidas {
            // Si fueron para limpiar, los contadores vuelven a cero.
            if m.marcas() & 1 != 0 {
                self.ajuste.sensible.antes = [0; 4];
                self.ajuste.cabeceras = 0;
                self.ajuste.contadas = ahora;
            }
            return;
        }
        self.ajuste.ultima = ahora;
        if self.busca.is_some() {
            return;
        }
        let reinicia = self.unida() && self.radio_enferma(&m, ahora);
        if self.ajuste.corre {
            let hecho = self.ajustar_sensibilidad(&m).and_then(|()| self.comparar_antenas(&m));
            if let Err(f) = hecho {
                self.diario.avisar(format!("ajustar el receptor: {}", f));
            }
        }
        if reinicia && let Err(f) = self.reiniciar_radio() {
            self.diario.avisar(format!("reiniciar la radio: {}", f));
        }
    }

    /// Cada segundo: si el firmware se quedó sin mandarlas, se piden.
    pub fn revisar_estadisticas(&mut self, ahora: i64) {
        if self.ajuste.corre && ahora.saturating_sub(self.ajuste.ultima) >= SILENCIO {
            self.ajuste.ultima = ahora;
            if let Err(f) = self.pedir_estadisticas(false) {
                self.diario.anotar(format!("pedir las estadísticas: {}", f));
            }
        }
    }

    fn anotar_ruido_de_fondo(&mut self, m: &Medida<'_>) {
        let (mut suma, mut n) = (0, 0);
        for i in 0..3 {
            let v = m.general(SILENCIO_A + i) & 0xff;
            if v != 0 {
                suma += v;
                n += 1;
            }
        }
        if n != 0 {
            self.ruido = (suma as i32 / n - 107).clamp(-127, 0) as i8;
        }
    }

    /// Demasiadas cabeceras malas seguidas son de una radio que quedó mal afinada.
    fn radio_enferma(&mut self, m: &Medida<'_>, ahora: i64) -> bool {
        let a = &mut self.ajuste;
        let ms = ahora.saturating_sub(a.contadas) / 1_000_000;
        if ms < 99 {
            return false;
        }
        let total = m.ofdm(CABECERA_MALA).wrapping_add(m.cabeceras_ht());
        let nuevas = total.wrapping_sub(a.cabeceras) as i32;
        let primera = a.contadas == 0;
        a.cabeceras = total;
        a.contadas = ahora;
        if primera || nuevas <= 0 || i64::from(nuevas) * 100 / ms <= i64::from(self.m.tope_plcp()) {
            return false;
        }
        if ahora.saturating_sub(a.reiniciada) < ENTRE_REINICIOS {
            return false;
        }
        a.reiniciada = ahora;
        self.diario.anotar(format!("{} cabeceras malas en {} ms: se reafina la radio", nuevas, ms));
        true
    }

    // --- Sensibilidad ------------------------------------------------------------------------

    fn ajustar_sensibilidad(&mut self, m: &Medida<'_>) -> Result<(), Fallo> {
        let escucha = u64::from(m.general(ESCUCHA));
        if m.general(VALE) != 1 || escucha == 0 {
            return Ok(());
        }
        let ahora = [m.ofdm(FALSA_ALARMA), m.ofdm(CABECERA_MALA), m.cck(FALSA_ALARMA), m.cck(CABECERA_MALA)];
        let s = &mut self.ajuste.sensible;
        let mut nuevas = [0u32; 4];
        for (n, v) in ahora.iter().enumerate() {
            // Uno que bajó es que el firmware volvió a contar.
            nuevas[n] = v.checked_sub(s.antes[n]).unwrap_or(*v);
        }
        s.antes = ahora;
        let alarmas = |a: u32, b: u32| (u64::from(a) + u64::from(b)) * VENTANA_US;
        let tabla = self.m.sensibilidad();
        s.ajustar_ofdm(alarmas(nuevas[0], nuevas[1]), escucha, tabla);
        let silencio = (0..3).map(|i| m.general(SILENCIO_A + i) >> 8 & 0xff).max().unwrap_or(0);
        let energia = (0..3).map(|i| m.general(ENERGIA_A + i)).min().unwrap_or(0);
        s.ajustar_cck(alarmas(nuevas[2], nuevas[3]), escucha, silencio, energia, tabla);
        self.mandar_sensibilidad()
    }

    pub fn mandar_sensibilidad(&mut self) -> Result<(), Fallo> {
        let s = &self.ajuste.sensible;
        let f = &self.m.sensibilidad().fijas;
        let v = |n: u32| n.min(0xffff) as u16;
        let tabla = [
            v(s.energia_cck),
            v(s.energia_ofdm),
            v(s.ofdm[2]),
            v(s.ofdm[3]),
            v(s.cck_combinada),
            v(s.ofdm[0]),
            v(s.ofdm[1]),
            v(f[0]),
            v(f[1]),
            v(s.cck),
            v(f[2]),
        ];
        if s.mandada == Some(tabla) {
            return Ok(());
        }
        let mut a = Arma::nueva();
        a.h(1);
        for n in tabla {
            a.h(n);
        }
        if self.u.sensibilidad_mejorada {
            let mas: [u16; 12] =
                if self.m.ampliada_dos() { [1, 1, 1, 600, 40, 486, 45, 853, 60, 476, 99, 0] } else { [0, 0, 0, 668, 4, 486, 37, 853, 4, 476, 99, 0] };
            for n in mas {
                a.h(n);
            }
        }
        self.orden(SENSIBILIDAD, &a).map_err(|f| f.en("ajustar la sensibilidad"))?;
        self.ajuste.sensible.mandada = Some(tabla);
        Ok(())
    }

    // --- Antenas ----------------------------------------------------------------------------------

    fn comparar_antenas(&mut self, m: &Medida<'_>) -> Result<(), Fallo> {
        if self.ajuste.ruido.listo || m.general(VALE) != 1 {
            return Ok(());
        }
        // Tienen que ser del canal de la red y no de una búsqueda.
        let Some(p) = self.redes[BSS].puesto else { return Ok(()) };
        let banda = if m.marcas() & 2 != 0 { Banda::G2 } else { Banda::G5 };
        if p.canal != (m.marcas() >> 16) as u16 || p.banda() != banda {
            return Ok(());
        }
        let r = &mut self.ajuste.ruido;
        for i in 0..3 {
            r.silencio[i] += m.general(SILENCIO_A + i) & 0xff;
            r.senal[i] += m.general(SENAL_A + i) & 0xff;
        }
        r.rondas += 1;
        if r.rondas < RONDAS {
            return Ok(());
        }
        r.listo = true;
        let (silencio, senal) = (r.silencio.map(|v| v / RONDAS), r.senal.map(|v| v / RONDAS));
        let hay = |n: usize, m: u8| m >> n & 1 != 0;
        let mejor = (0..3).filter(|i| hay(*i, self.antenas_rx)).map(|i| senal[i]).max().unwrap_or(0);
        let mut activas = (0..3).filter(|i| hay(*i, self.antenas_rx) && mejor - senal[*i] <= DESCONECTADA).fold(0u8, |a, i| a | 1 << i);
        if self.m.bluetooth() {
            // Lo que baja una antena puede ser el Bluetooth y no el cable.
            activas = self.antenas_rx;
        }
        if activas & self.antenas_tx == 0 {
            activas |= self.antena_sola();
        }
        if activas != self.antenas_rx {
            self.diario.anotar(format!("de las antenas {:#x} solo están conectadas {:#x}", self.antenas_rx, activas));
        }
        self.ajuste.activas = activas;
        let primera = self.antenas_rx.trailing_zeros() as usize;
        let base = silencio.get(primera).copied().unwrap_or(0) as i32;
        let mut ganancias = [0u8; 3];
        for i in primera + 1..3 {
            if hay(i, activas) {
                let d = self.m.escala_ruido() * (base - silencio[i] as i32) / 1500;
                ganancias[i] = d.unsigned_abs().min(3) as u8 | if d < 0 { 4 } else { 0 };
            }
        }
        let op = (self.u.calibracion_largo as u8).wrapping_add(1);
        self.orden(CALIBRA, Arma::nueva().b(op).b(0).b(1).b(1).b(ganancias[1]).b(ganancias[2]).h(0)).map_err(|f| f.en("igualar el ruido de las antenas"))?;
        for r in 0..self.hay_redes() {
            if self.redes[r].i.is_some() {
                self.comprometer(r, false)?;
            }
        }
        self.fijar_sueno(true)
    }
}

impl Sensible {
    fn ajustar_ofdm(&mut self, alarmas: u64, escucha: u64, t: &Sensibilidad) {
        for (v, (min, max)) in self.ofdm.iter_mut().zip(t.ofdm) {
            if alarmas > u64::from(ALARMAS_MAX) * escucha {
                *v = (*v + 1).min(max);
            } else if alarmas < u64::from(ALARMAS_MIN) * escucha {
                *v = v.saturating_sub(1).max(min);
            }
        }
    }

    fn ajustar_cck(&mut self, alarmas: u64, escucha: u64, silencio: u32, energia: u32, t: &Sensibilidad) {
        self.silencios[self.cual_silencio] = silencio;
        self.cual_silencio = (self.cual_silencio + 1) % RUIDO_MUESTRAS;
        let referencia = self.silencios.iter().copied().max().unwrap_or(0);
        self.energias[self.cual_energia] = energia;
        self.cual_energia = (self.cual_energia + 1) % ENERGIA_MUESTRAS;
        // En esta escala, más es menos sensible.
        let tope = self.energias.iter().copied().max().unwrap_or(0).saturating_add(6);

        let (muchas, pocas) = (alarmas > u64::from(ALARMAS_MAX) * escucha, alarmas < u64::from(ALARMAS_MIN) * escucha);
        self.sin_alarmas = if pocas { self.sin_alarmas.saturating_add(1) } else { 0 };
        let mut diferencia = 0i64;
        let antes = self.como;
        if muchas && self.cck > CCK_BASE {
            self.como = Alarmas::Muchas;
            self.referencia = referencia;
            self.energia_cck = self.energia_cck.saturating_sub(2);
        } else if pocas {
            self.como = Alarmas::Pocas;
            diferencia = i64::from(self.referencia) - i64::from(referencia);
            if antes != Alarmas::Muchas && (diferencia > 2 || self.sin_alarmas > 100) {
                self.energia_cck = t.energia_min_cck.min(self.energia_cck.saturating_add(2));
            }
        } else {
            self.como = Alarmas::Bien;
            self.referencia = referencia;
            if antes == Alarmas::Muchas {
                // Se pasó: se vuelve atrás.
                self.energia_cck = if self.energia_cck > tope.saturating_add(8) { self.energia_cck - 8 } else { tope };
            }
        }
        self.energia_cck = self.energia_cck.max(tope);

        if !pocas {
            // Con alarmas de sobra o las justas, un poco más exigente.
            self.cck = if self.cck < CCK_BASE { CCK_BASE + 1 } else { (self.cck + PASO_CCK).min(t.cck.1) };
            self.cck_combinada = (self.cck_combinada + PASO_CCK).min(t.cck_combinada.1);
        } else if diferencia > 2 || self.sin_alarmas > 100 {
            self.cck = self.cck.saturating_sub(PASO_CCK).max(t.cck.0);
            self.cck_combinada = self.cck_combinada.saturating_sub(PASO_CCK).max(t.cck_combinada.0);
        }
    }
}
