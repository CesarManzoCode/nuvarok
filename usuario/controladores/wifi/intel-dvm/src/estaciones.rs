//! Las estaciones del firmware (`ADD_STA`), la tabla de tasas de cada una, lo que
//! se le manda agregado y las que duermen.
//!
//! Lugares: 0 es el punto al que se está unido, de 2 a 13 las que se unen al punto
//! propio, 14 y 15 la difusión de cada red.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::tiempo::monotonico;
use controlador::Fallo;
use controlador::fallo::Causa;
use controlador::familias::wifi::{AccionBa, Acceso, Banda, EnlaceEstacion, Estacion, EstadoEstacion, Evento, Modo, Tasa};
use intel_wifi::tasas::{Escala, Escrita, INTENTOS, Pareja, al_chip};
use intel_wifi::{Arma, Reparto, en8, en16};

use crate::chip::{Agregado, BSS, Chip, Esta, PAN};
use crate::envio::Cabeza;

/// El lugar de la difusión de cada red.
pub const DIFUSION: [u8; 2] = [15, 14];
const PUNTO: u8 = 0;
const CLIENTES: core::ops::RangeInclusive<u8> = 2..=13;

/// Las colas de cada red por categoría: fondo, normal, video y voz.
pub const COLAS: [[usize; 4]; 2] = [[3, 2, 1, 0], [4, 5, 6, 7]];
/// Lo de grupo del punto propio, tras cada DTIM.
pub const COLA_GRUPO: usize = 8;
const COLA_AUXILIAR: usize = 10;
const FIFOS: [[u8; 4]; 2] = [[0, 1, 2, 3], [0, 4, 2, 5]];
const FIFO_GRUPO: u8 = 4;
const FIFO_AUXILIAR: u8 = 5;
/// Una por cada TID que se envía agregado.
const DE_AGREGAR: core::ops::RangeInclusive<usize> = 11..=19;

/// Qué cambia en `ADD_STA`.
mod cambia {
    pub const AGREGAR: u8 = 2;
    pub const PONE_BA: u8 = 8;
    pub const QUITA_BA: u8 = 0x10;
    pub const DORMIDA: u8 = 0x20;
}

mod marca {
    pub const DUERME: u32 = 1 << 8;
    pub const DE_PAN: u32 = 1 << 13;
    pub const RTS_MIMO: u32 = 1 << 17;
    pub const AGREGADO: u32 = 19;
    pub const A40: u32 = 1 << 21;
    pub const SIN_MIMO: u32 = 1 << 22;
    pub const SEPARACION: u32 = 23;
    pub const DE_HT: u32 = RTS_MIMO | 3 << AGREGADO | A40 | SIN_MIMO | 7 << SEPARACION;
}

const LARGO_ALTA: usize = 92;
/// Tramas de una agregación, y la duración de una en µs: menos si el Bluetooth
/// también necesita el aire.
const LOTE: u8 = 63;
const DURACION: u16 = 4000;
const DURACION_BT: u16 = 1200;

/// Lo que cambia de una estación que ya está; lo demás va en cero.
#[derive(Clone, Copy, Default)]
struct Cambio {
    que: u8,
    marcas: u32,
    mascara: u32,
    ba_pone: u8,
    ba_quita: u8,
    ba_desde: u16,
    sueltas: u16,
}

/// 0 si solo recibe con una antena, 1 si hay que despertarle las demás con un RTS.
fn smps(l: &EnlaceEstacion) -> u8 {
    l.ht.map_or(3, |h| (en16(&h, 0) >> 2 & 3) as u8)
}

fn flujos(l: &EnlaceEstacion) -> u8 {
    if smps(l) == 0 { 1 } else { l.flujos.max(1) }
}

impl Chip {
    // --- Poner y quitar -----------------------------------------------------------------------

    pub fn poner_estacion(&mut self, d: &Estacion, estado: EstadoEstacion) -> Result<(), Fallo> {
        let red = self.red(d.interfaz)?;
        let punto = self.redes[red].modo() == Some(Modo::PuntoAcceso);
        let k = match self.estaciones.iter().position(|e| e.e.id == d.id) {
            Some(k) => {
                self.estaciones[k].e = d.clone();
                self.estaciones[k].estado = estado;
                k
            }
            None => {
                let libre = |n: &u8| self.de_fw(*n).is_none();
                let sta = if punto { CLIENTES.into_iter().find(libre) } else { Some(PUNTO).filter(libre) };
                let sta = sta.ok_or_else(|| Fallo::nuevo(Causa::Lleno, "el firmware no lleva más estaciones"))?;
                self.estaciones.push(Esta {
                    e: d.clone(),
                    estado,
                    sta,
                    red,
                    puesta: false,
                    agrega: [None; 8],
                    recibe: [false; 8],
                    dormida: false,
                    m: Default::default(),
                    ultima: monotonico(),
                    claves: Vec::new(),
                    escala: None,
                    secuencias: [0; 9],
                    en_vuelo: [0; 9],
                    fallos_seguidos: 0,
                });
                self.estaciones.len() - 1
            }
        };
        // El firmware lleva pocas: a las que se unen se les da lugar al asociarse.
        if !self.estaciones[k].puesta && (!punto || estado >= EstadoEstacion::Asociada) {
            if let Err(f) = self.dar_alta(k) {
                self.estaciones.remove(k);
                return Err(f);
            }
            self.estaciones[k].puesta = true;
            self.mandar_tabla(k, true)?;
        }
        if estado >= EstadoEstacion::Asociada {
            self.poner_ht(k)?;
            self.rehacer_escala(k)?;
        }
        Ok(())
    }

    pub fn sacar_estacion(&mut self, id: u16) -> Result<(), Fallo> {
        let k = self.esta(id)?;
        for tid in 0..8 {
            self.soltar_agregado(k, tid)?;
        }
        self.tirar_de(k)?;
        for indice in 0..4 {
            self.sacar_clave_de(k, indice)?;
        }
        if self.estaciones[k].puesta {
            let mut a = Arma::nueva();
            a.b(1).ceros(3).bytes(&self.estaciones[k].e.mac).h(0);
            let r = self.orden(0x19, &a)?;
            if en8(&r, 0) != 1 {
                self.diario.anotar(format!("el firmware no quitó la estación {} ({:#x})", id, en8(&r, 0)));
            }
        }
        self.estaciones.remove(k);
        Ok(())
    }

    /// `ADD_STA`, y qué contestó.
    fn mandar_alta(&mut self, a: &Arma, sta: u8) -> Result<(), Fallo> {
        let r = self.orden(0x18, a)?;
        match en8(&r, 0) {
            1 => Ok(()),
            2 => Err(Fallo::nuevo(Causa::Lleno, "el firmware no tiene lugar para otra estación")),
            4 => Err(Fallo::nuevo(Causa::Lleno, "el firmware no lleva más agregaciones")),
            otro => Err(Fallo::nuevo(Causa::Rechazado, format!("el firmware no tomó la estación {} ({:#x})", sta, otro))),
        }
    }

    /// La alta completa de una estación.
    pub fn dar_alta(&mut self, k: usize) -> Result<(), Fallo> {
        let s = &self.estaciones[k];
        let (sta, red, mac) = (s.sta, s.red, s.e.mac);
        let marcas = self.marcas_ht(k) | if red == PAN { marca::DE_PAN } else { 0 };
        self.alta(sta, &mac, marcas)
    }

    fn alta(&mut self, sta: u8, mac: &[u8; 6], marcas: u32) -> Result<(), Fallo> {
        let mut a = Arma::nueva();
        a.b(0).ceros(3).bytes(mac).h(0).b(sta).hasta(72).w(marcas).w(marcas).hasta(LARGO_ALTA);
        self.mandar_alta(&a, sta)
    }

    fn cambiar(&mut self, k: usize, c: Cambio, espera: bool) -> Result<(), Fallo> {
        let s = &self.estaciones[k];
        if !s.puesta {
            return Err(Fallo::nuevo(Causa::Argumento, format!("la estación {} no está en el firmware", s.e.id)));
        }
        let sta = s.sta;
        let mut a = Arma::nueva();
        a.b(1).ceros(3).bytes(&s.e.mac).h(0).b(sta).b(c.que).hasta(72).w(c.marcas).w(c.mascara);
        a.h(0).h(0).b(c.ba_pone).b(c.ba_quita).h(c.ba_desde).h(c.sueltas).hasta(LARGO_ALTA);
        if espera { self.mandar_alta(&a, sta) } else { self.t.orden_suelta(0, 0x18, &a.0) }
    }

    fn marcas_ht(&self, k: usize) -> u32 {
        let s = &self.estaciones[k];
        let Some((l, h)) = s.e.enlaces.first().and_then(|l| Some((l, l.ht?))) else { return 0 };
        if s.estado < EstadoEstacion::Asociada || self.calor.nivel >= 2 {
            return 0;
        }
        let mut m = u32::from(h[2] & 3) << marca::AGREGADO | u32::from(h[2] >> 2 & 7) << marca::SEPARACION;
        m |= match smps(l) {
            0 => marca::SIN_MIMO,
            1 => marca::RTS_MIMO,
            _ => 0,
        };
        if l.ancho.mhz() >= 40 && self.canal_de(s.red).is_some_and(|c| c.ancho.mhz() >= 40) {
            m |= marca::A40;
        }
        m
    }

    /// Lo que la estación sabe hacer de 802.11n, cuando ya se sabe.
    pub fn poner_ht(&mut self, k: usize) -> Result<(), Fallo> {
        if !self.estaciones[k].puesta {
            return Ok(());
        }
        let marcas = self.marcas_ht(k);
        self.cambiar(k, Cambio { marcas, mascara: marca::DE_HT, ..Cambio::default() }, true)
    }

    /// La estación de difusión de una red, por la que sale todo lo que no son datos.
    pub fn poner_difusion(&mut self, r: usize) -> Result<(), Fallo> {
        self.alta(DIFUSION[r], &[0xff; 6], if r == PAN { marca::DE_PAN } else { 0 })?;
        let banda = self.redes[r].puesto.map_or(self.banda(), |p| p.banda());
        let tasas = [self.tasa_base(banda); INTENTOS];
        let a = self.escribir_tabla(DIFUSION[r], &tasas, 0, LOTE, false);
        self.orden(0x4e, &a).map(drop)
    }

    // --- Tasas ------------------------------------------------------------------------------

    /// La más baja de la banda, por la primera antena.
    fn tasa_base(&self, banda: Banda) -> u32 {
        let x100k = if banda == Banda::G2 { 10 } else { 60 };
        al_chip(&Tasa::Legado { x100k, preambulo_corto: false }, self.antena_sola(), false, Escrita::V1)
    }

    fn escribir_tabla(&self, sta: u8, tasas: &[u32; INTENTOS], varios: u8, lote: u8, rts: bool) -> Arma {
        let hay = self.antenas_tx;
        // Dos flujos salen por dos antenas; con tres, por las que no son la primera.
        let dobles = match hay.count_ones() {
            1 => 3,
            2 => hay,
            _ => hay & !(hay & hay.wrapping_neg()),
        };
        let mut a = Arma::nueva();
        a.b(sta).b(0).h(0).b(u8::from(rts)).b(varios).b(self.antena_sola()).b(dobles).w(0);
        a.h(if self.m.bluetooth() { DURACION_BT } else { DURACION }).b(3).b(lote).w(0);
        for t in tasas {
            a.w(*t);
        }
        a.w(0);
        a
    }

    /// Hace de nuevo la escala de una estación, con lo que sabe ahora.
    pub fn rehacer_escala(&mut self, k: usize) -> Result<(), Fallo> {
        let s = &self.estaciones[k];
        if s.estado < EstadoEstacion::Asociada || !s.puesta {
            return Ok(());
        }
        let Some(l) = s.e.enlaces.first() else { return Ok(()) };
        let canal = self.canal_de(s.red).unwrap_or_default();
        let g2 = canal.banda == Banda::G2;
        // El calor y el Bluetooth dejan una sola antena de envío.
        let una = self.calor.nivel >= 1 || g2 && self.bt.cargado();
        let antenas = if una { self.antena_sola() } else { self.antenas_tx };
        let mut ht = l.ht;
        if let Some(h) = &mut ht {
            // Ninguno sabe LDPC.
            h[0] &= !1;
        }
        let pareja = Pareja {
            tasas: if l.tasas != 0 { l.tasas } else if g2 { 0xfff } else { 0xff0 },
            ht: ht.as_ref().filter(|_| self.calor.nivel < 2),
            vht: None,
            ancho: l.ancho.min(canal.ancho),
            flujos: flujos(l).min((antenas.count_ones() as u8).max(1)),
        };
        let escala = Escala::nueva(&pareja, antenas, Escrita::V1, monotonico());
        self.estaciones[k].escala = Some(escala);
        self.mandar_tabla(k, true)
    }

    /// `LINK_QUALITY`: los 16 intentos que recorre el firmware con cada trama.
    pub fn mandar_tabla(&mut self, k: usize, espera: bool) -> Result<(), Fallo> {
        let s = &self.estaciones[k];
        if !s.puesta {
            return Ok(());
        }
        let banda = self.canal_de(s.red).map_or(self.banda(), |c| c.banda);
        let (tasas, varios) = match &s.escala {
            Some(e) => {
                let t = e.tabla();
                (t.tasas, t.varios_flujos)
            }
            None => ([self.tasa_base(banda); INTENTOS], 0),
        };
        let lote = s.agrega.iter().flatten().map(|a| a.ventana).min().unwrap_or(LOTE).min(LOTE);
        let rts = self.m.rts_al_agregar() && s.agrega.iter().any(|a| a.is_some());
        let a = self.escribir_tabla(s.sta, &tasas, varios, lote, rts);
        if espera { self.orden(0x4e, &a).map(drop) } else { self.t.orden_suelta(0, 0x4e, &a.0) }
    }

    /// Las tasas de todas, tras un cambio del calor o del Bluetooth.
    pub fn rehacer_escalas(&mut self) -> Result<(), Fallo> {
        for k in 0..self.estaciones.len() {
            self.poner_ht(k)?;
            self.rehacer_escala(k)?;
        }
        Ok(())
    }

    /// Mira si conviene otra tasa y se la dice al firmware sin esperar.
    pub fn decidir_tasa(&mut self, k: usize) {
        let ahora = monotonico();
        if self.estaciones[k].escala.as_mut().is_some_and(|e| e.decidir(ahora))
            && let Err(f) = self.mandar_tabla(k, false)
        {
            self.diario.anotar(format!("cambiar la tasa de la estación {}: {}", self.estaciones[k].e.id, f));
        }
    }

    // --- Colas ------------------------------------------------------------------------------

    /// Las colas fijas, al arrancar.
    pub fn abrir_colas(&mut self) -> Result<(), Fallo> {
        for r in 0..self.hay_redes() {
            for (n, cola) in COLAS[r].iter().enumerate() {
                self.t.usar_cola(*cola, 0, Some(fija(FIFOS[r][n])))?;
            }
        }
        if self.pan {
            self.t.usar_cola(COLA_GRUPO, 0, Some(fija(FIFO_GRUPO)))?;
            self.t.usar_cola(COLA_AUXILIAR, 0, Some(fija(FIFO_AUXILIAR)))?;
        }
        Ok(())
    }

    /// Las colas de una red, un bit por cada una.
    pub fn colas_de(&self, r: usize) -> u32 {
        let fijas = COLAS[r].iter().fold(if r == PAN { 1 << COLA_GRUPO } else { 0 }, |m, c| m | 1u32 << c);
        self.estaciones.iter().filter(|s| s.red == r).flat_map(|s| s.agrega.iter().flatten()).fold(fijas, |m, a| m | 1u32 << a.cola)
    }

    // --- Agregación -------------------------------------------------------------------------

    pub fn agregar(&mut self, estacion: u16, tid: u8, que: AccionBa) -> Result<u16, Fallo> {
        let k = self.esta(estacion)?;
        let t = usize::from(tid);
        if t >= 8 {
            return Err(Fallo::nuevo(Causa::Argumento, format!("no hay TID {}", tid)));
        }
        match que {
            AccionBa::RecibirDesde { secuencia, .. } => {
                if core::mem::take(&mut self.estaciones[k].recibe[t]) {
                    self.cambiar(k, Cambio { que: cambia::QUITA_BA, ba_quita: tid, ..Cambio::default() }, true)?;
                }
                self.cambiar(k, Cambio { que: cambia::PONE_BA, ba_pone: tid, ba_desde: secuencia & 0xfff, ..Cambio::default() }, true)?;
                self.estaciones[k].recibe[t] = true;
                Ok(0)
            }
            AccionBa::DejarDeRecibir => {
                if core::mem::take(&mut self.estaciones[k].recibe[t]) {
                    self.cambiar(k, Cambio { que: cambia::QUITA_BA, ba_quita: tid, ..Cambio::default() }, true)?;
                }
                Ok(0)
            }
            AccionBa::PrepararEnvio => {
                if self.estaciones[k].agrega[t].is_some() || self.cola_libre().is_none() {
                    return Err(Fallo::nuevo(Causa::Lleno, "todas las colas de agregación están en uso"));
                }
                Ok(self.estaciones[k].secuencias[t])
            }
            AccionBa::Enviar { ventana, .. } => {
                if self.estaciones[k].agrega[t].is_some() {
                    return Ok(self.estaciones[k].secuencias[t]);
                }
                let cola = self.cola_libre().ok_or_else(|| Fallo::nuevo(Causa::Lleno, "todas las colas de agregación están en uso"))?;
                // Lo que ya va por la cola de la red tiene que llegar antes.
                self.esperar_tid(k, t)?;
                let ventana = if ventana == 0 { LOTE } else { ventana.min(u16::from(LOTE)) as u8 };
                let (sta, red) = (self.estaciones[k].sta, self.estaciones[k].red);
                self.cambiar(k, Cambio { que: cambia::AGREGAR, ..Cambio::default() }, true)?;
                let desde = self.estaciones[k].secuencias[t];
                let fifo = FIFOS[red][Acceso::de_tid(tid) as usize];
                self.t.usar_cola(cola, desde, Some(Reparto { fifo, estacion: sta, tid, agregada: true, limite: ventana }))?;
                self.estaciones[k].agrega[t] = Some(Agregado { cola, ventana });
                self.mandar_tabla(k, true)?;
                Ok(desde)
            }
            AccionBa::DejarDeEnviar => {
                self.soltar_agregado(k, t)?;
                Ok(0)
            }
        }
    }

    fn cola_libre(&self) -> Option<usize> {
        DE_AGREGAR.into_iter().find(|c| !self.estaciones.iter().flat_map(|s| s.agrega.iter().flatten()).any(|a| a.cola == *c))
    }

    /// Lo que salga después va por la cola de la red, detrás de lo que quedaba.
    fn soltar_agregado(&mut self, k: usize, t: usize) -> Result<(), Fallo> {
        let Some(a) = self.estaciones[k].agrega[t] else { return Ok(()) };
        if self.t.ocupados(a.cola) != 0 && !self.estaciones[k].dormida {
            self.esperar_salida("terminar una agregación", |c| c.t.ocupados(a.cola) == 0)?;
        }
        self.estaciones[k].agrega[t] = None;
        let fichas = self.t.dejar_cola(a.cola, true)?;
        self.perder(fichas);
        self.mandar_tabla(k, true)
    }

    fn esperar_tid(&mut self, k: usize, t: usize) -> Result<(), Fallo> {
        if self.esperar_salida("vaciar un TID", |c| c.estaciones[k].en_vuelo[t] == 0)? {
            return Ok(());
        }
        Err(Fallo::plazo("que saliera lo que ya estaba en cola antes de agregar"))
    }

    /// Hasta 200 ms atendiendo solo lo que dice qué salió. `false`: no alcanzó.
    pub fn esperar_salida(&mut self, que: &str, listo: impl Fn(&Chip) -> bool) -> Result<bool, Fallo> {
        let fin = monotonico().saturating_add(200_000_000);
        while !listo(self) {
            if monotonico() >= fin {
                return Ok(false);
            }
            match self.t.esperar_uno(que, 20_000, |p| p.es(0, 0x1c) || p.es(0, 0xc5)) {
                Ok(p) if p.es(0, 0x1c) => self.aviso_envio(&p),
                Ok(p) => self.aviso_lote(&p),
                Err(f) if self.t.caido || self.t.ausente => return Err(f),
                Err(_) => {}
            }
        }
        Ok(true)
    }

    // --- Las que duermen -----------------------------------------------------------------------

    /// Deja salir una trama hacia una estación dormida.
    pub fn dejar_salir(&mut self, k: usize) -> Result<(), Fallo> {
        self.cambiar(k, Cambio { que: cambia::DORMIDA, marcas: marca::DUERME, mascara: marca::DUERME, sueltas: 1, ..Cambio::default() }, false)
    }

    /// El firmware nota solo que una se durmió, pero hay que decirle que despertó.
    fn despertar(&mut self, k: usize) -> Result<(), Fallo> {
        self.cambiar(k, Cambio { mascara: marca::DUERME, ..Cambio::default() }, false)
    }

    /// Si una estación del punto propio duerme se ve en sus tramas.
    pub fn mirar_sueno(&mut self, k: usize, c: Cabeza) {
        let s = &self.estaciones[k];
        if self.redes[s.red].modo() != Some(Modo::PuntoAcceso) || !s.puesta {
            return;
        }
        let estacion = s.e.id;
        // Las de control no dicen si duerme, y las partidas solo en la última.
        if (c.datos() || c.gestion()) && c.control & 0x400 == 0 {
            let dormida = c.control & 0x1000 != 0;
            if s.dormida != dormida {
                if !dormida && let Err(f) = self.despertar(k) {
                    self.diario.avisar(format!("la estación {} despertó: {}", estacion, f));
                }
                self.estaciones[k].dormida = dormida;
                self.evento(Evento::Durmio { estacion, dormida });
                return;
            }
        }
        if self.estaciones[k].dormida && c.control & 0xfc == 0xa4 {
            self.evento(Evento::PideGuardadas { estacion, uapsd: false, tid: 0 });
        }
    }

    // --- Para mirar --------------------------------------------------------------------------

    pub fn contar_estaciones(&self) -> Vec<String> {
        let una = |s: &Esta| {
            format!(
                "estación {} (lugar {}){}: {} dBm, envía a {}, recibe a {}, agrega {} TID",
                s.e.id,
                s.sta,
                if s.dormida { ", dormida" } else { "" },
                s.m.senal,
                s.m.tasa_tx.map_or_else(|| String::from("?"), |t| format!("{:?}", t)),
                s.m.tasa_rx.map_or_else(|| String::from("?"), |t| format!("{:?}", t)),
                s.agrega.iter().flatten().count()
            )
        };
        self.estaciones.iter().map(una).collect()
    }

    /// El punto de acceso de la conexión, si está asociada.
    pub fn punto_unido(&self) -> Option<usize> {
        self.punto_de(BSS).filter(|_| self.redes[BSS].asociada())
    }
}

fn fija(fifo: u8) -> Reparto {
    // La estación y el TID solo los mira el chip en las agregadas.
    Reparto { fifo, estacion: 0xf, tid: 0, agregada: false, limite: 64 }
}
