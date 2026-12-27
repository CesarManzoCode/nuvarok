//! Buscar redes: el firmware recorre los canales solo, con la sonda que se le
//! arma. Cada orden lleva los de una sola banda.

use alloc::format;
use alloc::vec::Vec;

use biblioteca::tiempo::monotonico;
use controlador::Fallo;
use controlador::fallo::Causa;
use controlador::familias::wifi::{Banda, Buscar, Evento, TASAS_LEGADAS, Tasa, numero_de};
use intel_wifi::tasas::{Escrita, al_chip};
use intel_wifi::{Arma, Paq, en8, en32};

use crate::chip::{BSS, Busca, Chip, PAN, SEGUNDO};
use crate::envio::{OrdenTx, bandera};
use crate::estaciones::DIFUSION;

const EMPIEZA: u8 = 0x80;
const CORTA: u8 = 0x81;
/// La respuesta de que sí había una que cortar.
const CORTADA: u32 = 1;

/// Los que caben en una orden, y los nombres que van aparte del de la sonda.
const CANALES: usize = 50;
const NOMBRES: usize = 20;
/// Sin avisar que terminó en este tiempo, se perdió.
const PLAZO: i64 = 15 * SEGUNDO;
/// Lo que se pasa fuera del canal propio, en µs, y lo que se vuelve a él, en
/// unidades de 1024 µs.
const FUERA: u32 = 200 * 1024;
const DENTRO: u32 = 100;
/// Lo que tarda en cambiar de canal, y el canal prestado para reiniciar la radio.
const CAMBIO: u16 = 5;
const REINICIO: u16 = 5;

/// La recepción de una búsqueda: 2.4 GHz, y distinguir DSSS de OFDM.
const RADIO_G2: u32 = 1 << 0 | 1 << 2;
/// Deja pasar las de grupo y las balizas.
const FILTRO: u32 = 1 << 2 | 1 << 6;

impl Chip {
    pub fn empezar_busqueda(&mut self, que: &Buscar) -> Result<(), Fallo> {
        self.red(que.interfaz)?;
        if que.canales.is_empty() {
            return Err(Fallo::nuevo(Causa::Argumento, "buscar sin ningún canal"));
        }
        if que.nombres.len() > NOMBRES {
            return Err(Fallo::nuevo(Causa::Argumento, format!("el chip pregunta por {} nombres a la vez, y son {}", NOMBRES, que.nombres.len())));
        }
        if let Some(b) = &mut self.busca {
            if b.interna {
                // La propia acaba enseguida, y detrás va esta.
                b.interna = false;
                b.interfaz = que.interfaz;
                b.resto = Some(que.clone());
                return Ok(());
            }
            return Err(Fallo::nuevo(Causa::Lleno, "ya hay una búsqueda en marcha"));
        }
        self.busca = Some(Busca { interfaz: que.interfaz, cancelada: false, resto: None, desde: monotonico(), interna: false, terminada: false });
        if let Err(f) = self.recorrer(que) {
            self.recoger_busqueda();
            return Err(f);
        }
        Ok(())
    }

    /// Manda los canales de la primera banda que falte y deja anotado el resto.
    fn recorrer(&mut self, que: &Buscar) -> Result<(), Fallo> {
        let banda_de = |c: &(u16, bool)| Banda::de_mhz(c.0).filter(|b| *b != Banda::G6);
        let banda = que.canales.iter().find_map(banda_de).ok_or_else(|| Fallo::no_soportado("buscar en 6 GHz con un chip de 802.11n"))?;
        let (mut esta, mut luego): (Vec<_>, Vec<_>) = que.canales.iter().copied().filter(|c| banda_de(c).is_some()).partition(|c| banda_de(c) == Some(banda));
        if esta.len() > CANALES {
            luego.extend(esta.split_off(CANALES));
        }
        if let Some(b) = &mut self.busca {
            b.resto = (!luego.is_empty()).then(|| Buscar { canales: luego, ..que.clone() });
        }
        // El primer nombre va en la sonda y los demás en la orden, donde uno vacío no
        // cuenta.
        let mut nombres = que.nombres.clone();
        nombres.sort_by_key(|n| !n.is_empty());
        let mas = nombres.len().saturating_sub(1) as u16;
        let base = if banda == Banda::G2 { 30 + 3 * (mas + 1) } else { 20 + 2 * (mas + 1) };
        let activa = que.activa_ms.max(base).min((FUERA / 1024) as u16);
        let pasiva = que.pasiva_ms.max(if banda == Banda::G2 { 120 } else { 110 });
        let pasiva = self.acotar(pasiva).max(activa + 1);
        let sonda = self.sonda(que, nombres.first().map_or(&[][..], |n| &n[..]), banda);
        let bi = self.redes[BSS].datos.as_ref().map_or(0, |d| u32::from(d.intervalo));
        let sondas = if mas == 0 { 0 } else { (1u32 << mas) | ((1 << mas) - 2) };
        let canales: Vec<_> = esta.iter().filter_map(|(mhz, puede)| numero_de(*mhz).map(|n| (n, u32::from(*puede && !nombres.is_empty()) | sondas))).collect();
        self.mandar_busqueda(banda, &sonda, nombres.get(1..).unwrap_or_default(), !nombres.is_empty(), &canales, (activa, pasiva), 10, bi)
    }

    /// Una red en marcha no puede perder sus balizas mientras se escucha otro canal.
    fn acotar(&self, ms: u16) -> u16 {
        let vive = |r: usize| if r == PAN { self.redes[r].i.is_some() } else { self.redes[r].asociada() };
        let vivas: Vec<u16> = (0..self.hay_redes()).filter(|r| vive(*r)).map(|r| self.redes[r].intervalo).collect();
        let n = vivas.len() as u16;
        vivas.into_iter().fold(ms, |v, i| {
            let i = if i == 0 { 100 } else { u32::from(i) };
            v.min(((i * 98 / 100) as u16).saturating_sub(CAMBIO * 2) / n)
        })
    }

    /// La sonda, sin lo que agrega el servicio si con eso no cabe.
    fn sonda(&self, que: &Buscar, nombre: &[u8], banda: Banda) -> Vec<u8> {
        let mut s = cabecera(&que.mac);
        let nombre = nombre.get(..32).unwrap_or(nombre);
        s.extend_from_slice(&[0, nombre.len() as u8]);
        s.extend_from_slice(nombre);
        let desde = if banda == Banda::G2 { 0 } else { 4 };
        let tasas: Vec<u8> = TASAS_LEGADAS[desde..].iter().map(|x| (x / 5) as u8).collect();
        let (unas, otras) = tasas.split_at(tasas.len().min(8));
        s.extend_from_slice(&[1, unas.len() as u8]);
        s.extend_from_slice(unas);
        if !otras.is_empty() {
            s.extend_from_slice(&[50, otras.len() as u8]);
            s.extend_from_slice(otras);
        }
        let extra = &que.extra[if banda == Banda::G2 { 0 } else { 1 }];
        if s.len() + extra.len() <= self.u.sonda_max as usize {
            s.extend_from_slice(extra);
        }
        s
    }

    #[allow(clippy::too_many_arguments)]
    fn mandar_busqueda(
        &mut self,
        banda: Banda,
        sonda: &[u8],
        nombres: &[Vec<u8>],
        activa: bool,
        canales: &[(u8, u32)],
        espera: (u16, u16),
        callado: u16,
        intervalo: u32,
    ) -> Result<(), Fallo> {
        let g2 = banda == Banda::G2;
        self.alternar();
        let antena = self.antena(banda);
        // Una red de solo 40 MHz no entiende las de 802.11b.
        let sin_cck = !g2 || self.redes[BSS].puesto.is_some_and(|p| p.solo_40());
        let tasa = Tasa::Legado { x100k: if sin_cck { 60 } else { 10 }, preambulo_corto: false };
        let envio = OrdenTx {
            largo: sonda.len() as u16,
            banderas: bandera::NUMERA | if g2 && self.m.bluetooth() { bandera::SIN_CEDER } else { 0 },
            tasa: al_chip(&tasa, antena, false, Escrita::V1),
            sta: DIFUSION[BSS],
            clave: None,
            rts: 0,
            datos: 0,
            tid: 0,
            espera: 0,
        };
        // Durmiendo se escucha por una sola antena.
        let mut oye = self.antenas_rx;
        if self.duerme() {
            let hay = if self.ajuste.activas != 0 { self.ajuste.activas } else { oye };
            oye = hay & hay.wrapping_neg();
        }
        let cadenas = u16::from(self.antenas_rx) << 1 | u16::from(oye) << 7 | u16::from(oye) << 4 | 1;
        let (fuera, dentro) = if self.unida() {
            let i = if intervalo == 0 { DENTRO } else { intervalo };
            (FUERA, DENTRO / i << 22 | DENTRO % i * 1024)
        } else {
            (0, 0)
        };
        // En un canal de solo escuchar no sondea hasta oír a alguien; los firmware
        // viejos cambian a sondear con cualquier cosa y ahí se apaga.
        let oidas = match (activa, self.u.banderas & 2 != 0) {
            (true, _) => 1,
            (false, true) => 0,
            (false, false) => 0xffff,
        };
        let mut a = Arma::nueva();
        a.h(0).b(0).b(canales.len() as u8).h(callado).h(1).h(oidas).h(cadenas);
        a.w(fuera).w(dentro).w(if g2 { RADIO_G2 } else { 0 }).w(FILTRO);
        envio.escribir(&mut a);
        // En la orden van del último al segundo.
        for n in nombres.iter().rev() {
            let n = n.get(..32).unwrap_or(n);
            a.b(0).b(n.len() as u8).campo(n, 32);
        }
        a.ceros((NOMBRES - nombres.len().min(NOMBRES)) * 34);
        a.bytes(sonda);
        for (numero, como) in canales {
            a.w(*como).h(u16::from(*numero)).b(if g2 { 0x28 } else { 0x3b }).b(110).h(espera.0).h(espera.1);
        }
        let largo = a.largo() as u16;
        a.pon(0, &largo.to_le_bytes());
        if let Some(b) = &mut self.busca {
            b.terminada = false;
            b.desde = monotonico();
        }
        // La red del punto cede casi todo el aire mientras dure.
        self.repartir_turnos()?;
        self.orden(EMPIEZA, &a).map_err(|f| f.en("empezar a buscar"))?;
        Ok(())
    }

    /// Un paso por otro canal deja la radio como recién afinada.
    pub fn reiniciar_radio(&mut self) -> Result<(), Fallo> {
        if self.busca.is_some() || self.redes.iter().any(|r| r.protegida != 0) {
            return Ok(());
        }
        let banda = self.banda();
        let usados: Vec<u16> = (0..2).filter_map(|r| self.canal_de(r)).map(|c| c.primario).collect();
        let Some(otro) = self.fab.canales_de(banda).iter().find(|c| !usados.contains(&c.mhz)).and_then(|c| numero_de(c.mhz)) else { return Ok(()) };
        self.diario.anotar("la radio recibe mal: se reinicia pasando por otro canal");
        self.busca = Some(Busca { interfaz: 0, cancelada: false, resto: None, desde: 0, interna: true, terminada: false });
        let mut sonda = cabecera(&[0xff; 6]);
        sonda.extend_from_slice(&[0, 0]);
        let hecho = self.mandar_busqueda(banda, &sonda, &[], false, &[(otro, 0)], (REINICIO, REINICIO), REINICIO, 0);
        if hecho.is_err() {
            self.recoger_busqueda();
        }
        hecho
    }

    // --- Terminar -------------------------------------------------------------------------

    /// El aviso de que terminó llega como siempre, salvo que el firmware ya no la
    /// tuviera.
    pub fn cortar_busqueda(&mut self) -> Result<(), Fallo> {
        let Some(b) = &mut self.busca else { return Ok(()) };
        if b.cancelada {
            return Ok(());
        }
        b.cancelada = true;
        b.resto = None;
        let seguia = self.orden(CORTA, &Arma::nueva());
        if !matches!(&seguia, Ok(r) if en32(r, 0) == CORTADA) {
            self.acabar_busqueda(true);
        }
        seguia.map(drop)
    }

    /// `SCAN_COMPLETE`.
    pub fn fin_busqueda(&mut self, p: &Paq) {
        let bien = en8(&p.datos, 1) == 1;
        let Some(b) = &mut self.busca else { return };
        b.terminada = true;
        let cortada = b.cancelada || !bien && !b.interna;
        if let Some(q) = b.resto.take()
            && !cortada
        {
            match self.recorrer(&q) {
                Ok(()) => return,
                Err(f) => self.diario.avisar(format!("seguir buscando: {}", f)),
            }
            return self.acabar_busqueda(true);
        }
        self.acabar_busqueda(cortada);
    }

    /// Cada segundo: una que nunca terminó se da por cortada.
    pub fn vigilar_busqueda(&mut self, ahora: i64) {
        if self.busca.as_ref().is_some_and(|b| ahora.saturating_sub(b.desde) >= PLAZO) {
            self.diario.avisar("el firmware no avisó que terminó de buscar");
            self.acabar_busqueda(true);
        }
    }

    fn acabar_busqueda(&mut self, cancelada: bool) {
        let Some(b) = self.recoger_busqueda() else { return };
        if !b.interna {
            self.evento(Evento::FinBusqueda { interfaz: b.interfaz, cancelada });
        }
    }

    /// Quita la búsqueda y pone lo que esperaba a que terminara.
    fn recoger_busqueda(&mut self) -> Option<Busca> {
        let b = self.busca.take()?;
        let hecho = (|| -> Result<(), Fallo> {
            self.fijar_sueno(false)?;
            self.mandar_potencia(false)?;
            self.rehacer_antenas()?;
            self.repartir_turnos()
        })();
        if let Err(f) = hecho {
            self.diario.avisar(format!("volver de la búsqueda: {}", f));
        }
        Some(b)
    }
}

/// Una sonda para todos.
fn cabecera(de: &[u8; 6]) -> Vec<u8> {
    let mut s = Vec::from([0x40, 0, 0, 0]);
    s.extend_from_slice(&[0xff; 6]);
    s.extend_from_slice(de);
    s.extend_from_slice(&[0xff; 6]);
    s.extend_from_slice(&[0, 0]);
    s
}
