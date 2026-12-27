//! Las dos redes del firmware: en qué canal están, con quién y con qué reglas.
//! Todo eso va en una sola orden (`RXON`). Cambiar algo de fondo obliga a soltar
//! la red y tomarla otra vez, y al soltarla el firmware olvida sus estaciones y
//! sus claves: aquí se reponen.

use alloc::format;
use alloc::vec::Vec;

use biblioteca::tiempo::monotonico;
use controlador::Fallo;
use controlador::fallo::Causa;
use controlador::familias::wifi::{Ancho, Banda, Canal, Enlace, Evento, Interfaz, Mac, Modo, cambio};
use intel_wifi::{Arma, Paq, en32};

use crate::chip::{BSS, Chip, PAN, SEGUNDO};

/// Marcas de `RXON`.
mod marca {
    pub const G2: u32 = 1 << 0;
    pub const DETECTA: u32 = 1 << 2;
    pub const PROTEGE_B: u32 = 1 << 3;
    pub const RANURA_CORTA: u32 = 1 << 4;
    pub const PREAMBULO_CORTO: u32 = 1 << 5;
    /// Que cada trama recibida traiga la hora de la red.
    pub const HORA: u32 = 1 << 15;
    pub const SECUNDARIO_ABAJO: u32 = 1 << 22;
    pub const PROTECCION: u32 = 23;
    pub const SOLO_40: u32 = 1 << 25;
    pub const MEZCLA_40: u32 = 2 << 25;
    pub const CTS_PROPIO: u32 = 1 << 30;
}

/// Qué deja pasar el receptor.
mod filtro {
    pub const TODO: u32 = 1 << 0;
    pub const CONTROL: u32 = 1 << 1;
    pub const GRUPO: u32 = 1 << 2;
    pub const ASOCIADA: u32 = 1 << 5;
    pub const BALIZAS: u32 = 1 << 6;
}

/// Qué es el chip en esa red.
mod tipo {
    pub const ESTACION: u8 = 3;
    pub const MONITOR: u8 = 6;
    pub const PUNTO: u8 = 7;
    pub const NADA_PAN: u8 = 9;
}

const RXON: [u8; 2] = [0x10, 0xb3];
const RXON_AJUSTE: [u8; 2] = [0x11, 0xb6];
const HORARIO: [u8; 2] = [0x14, 0xb4];
const PRIORIDADES: [u8; 2] = [0x13, 0xb7];
const TURNOS: u8 = 0xb2;
const POTENCIA: u8 = 0x95;
const PAN_SOLTADA: u8 = 0xbd;

/// El turno más corto de una red mientras la otra necesita el aire, y el intervalo
/// que se supone sin uno, en unidades de 1024 µs.
const TURNO_MINIMO: u32 = 20;
const INTERVALO: u32 = 100;
/// El intervalo más largo que lleva el firmware.
const INTERVALO_MAX: u32 = 4096;
const ESCUCHA: u16 = 10;

/// Lo que se le pide al receptor, como va en la orden.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rxon {
    pub nodo: Mac,
    pub bssid: Mac,
    pub tipo: u8,
    pub cadenas: u16,
    pub ofdm: u8,
    pub cck: u8,
    pub aid: u16,
    pub marcas: u32,
    pub filtro: u32,
    pub canal: u16,
}

impl Rxon {
    pub fn asociada(&self) -> bool {
        self.filtro & filtro::ASOCIADA != 0
    }

    pub fn banda(&self) -> Banda {
        if self.marcas & marca::G2 != 0 { Banda::G2 } else { Banda::G5 }
    }

    /// La red usa canales de 40 MHz sin nadie de 20 que proteger.
    pub fn solo_40(&self) -> bool {
        self.marcas & 3 << 25 == marca::SOLO_40
    }

    fn escribir(&self) -> Arma {
        let mut a = Arma::nueva();
        a.bytes(&self.nodo).h(0).bytes(&self.bssid).h(0).ceros(8);
        a.b(self.tipo).b(0).h(self.cadenas).b(self.ofdm).b(self.cck).h(self.aid);
        a.w(self.marcas).w(self.filtro).h(self.canal).bytes(&[0xff, 0xff, 0xff, 0]).h(0).h(0);
        a
    }

    /// De este a `otro` se pasa sin soltar la red.
    fn ajustable(&self, otro: &Rxon) -> bool {
        let fijo = |r: &Rxon| (r.nodo, r.bssid, r.tipo, r.canal, r.aid, r.marcas & marca::G2, r.asociada());
        self.asociada() && fijo(self) == fijo(otro)
    }
}

/// Las tasas obligatorias. Una estación contesta los acuses con la obligatoria que
/// no pase de la recibida: tienen que estar las que faltan por debajo de la menor.
fn basicas(puestas: u16) -> (u8, u8) {
    let (mut cck, mut ofdm) = ((puestas & 0xf) as u8, (puestas >> 4) as u8);
    let menor_ofdm = ofdm.trailing_zeros().min(8);
    let menor_cck = cck.trailing_zeros().min(8);
    // 24, 12 y 6 Mb/s; 11, 5.5, 2 y 1.
    for n in [4, 2, 0] {
        if n < menor_ofdm || n == 0 {
            ofdm |= 1 << n;
        }
    }
    for n in [3, 2, 1, 0] {
        if n < menor_cck || n == 0 {
            cck |= 1 << n;
        }
    }
    (ofdm, cck)
}

fn intervalo_fw(pedido: u16) -> u16 {
    let i = u32::from(pedido);
    if i == 0 {
        return INTERVALO as u16;
    }
    (i / ((i + INTERVALO_MAX) / INTERVALO_MAX)) as u16
}

impl Chip {
    // --- La orden ------------------------------------------------------------------------

    /// Lo que debería tener puesto una red, con todo lo que se sabe.
    fn armar(&self, r: usize) -> Rxon {
        let red = &self.redes[r];
        let modo = red.modo();
        // Sin canal propio se queda donde está la otra o donde ya estaba.
        let canal = self.canal_de(r).or_else(|| self.canal_de(1 - r));
        let (banda, numero) = match canal {
            Some(c) => (c.banda, u16::from(c.numero())),
            None => match red.puesto {
                Some(p) => (p.banda(), p.canal),
                None if self.fab.g2 => (Banda::G2, 1),
                None => (Banda::G5, 36),
            },
        };
        let g2 = banda == Banda::G2;
        let d = red.datos.as_ref();
        let mut x = Rxon {
            nodo: red.i.as_ref().map_or(self.fab.mac, |i| i.mac),
            bssid: d.map_or([0; 6], |d| d.bssid),
            tipo: match (modo, r) {
                (Some(Modo::Monitor), _) => tipo::MONITOR,
                (Some(Modo::PuntoAcceso), _) => tipo::PUNTO,
                (None, PAN) => tipo::NADA_PAN,
                _ => tipo::ESTACION,
            },
            cadenas: self.cadenas(),
            ofdm: 0,
            cck: 0,
            aid: d.filter(|d| d.asociado).map_or(0, |d| d.aid & 0x3fff),
            marcas: marca::HORA,
            filtro: 0,
            canal: numero,
        };
        (x.ofdm, x.cck) = basicas(d.map_or(0, |d| d.tasas_basicas));
        x.marcas |= if g2 { marca::G2 | marca::DETECTA } else { marca::RANURA_CORTA };
        if !self.m.rts_al_agregar() {
            x.marcas |= marca::CTS_PROPIO;
        }
        if let Some(d) = d {
            if d.ranura_corta {
                x.marcas |= marca::RANURA_CORTA;
            }
            if d.preambulo_corto {
                x.marcas |= marca::PREAMBULO_CORTO;
            }
            if d.proteger_erp {
                x.marcas |= marca::CTS_PROPIO | if g2 { marca::PROTEGE_B } else { 0 };
            }
        }
        if let Some(c) = canal.filter(|c| c.ancho != Ancho::M20SinHt) {
            let proteccion = d.map_or(0, |d| u32::from(d.modo_ht & 3));
            x.marcas |= proteccion << marca::PROTECCION;
            if c.ancho.mhz() >= 40 {
                x.marcas |= if proteccion == 2 { marca::SOLO_40 } else { marca::MEZCLA_40 };
                if !c.secundario_arriba() {
                    x.marcas |= marca::SECUNDARIO_ABAJO;
                }
            }
        }
        match modo {
            Some(Modo::Estacion) => {
                x.filtro |= filtro::GRUPO;
                // La hora de la primera baliza la toma quien aún no está asociado.
                x.filtro |= if red.asociada() { filtro::ASOCIADA } else { filtro::BALIZAS };
            }
            Some(Modo::PuntoAcceso) if red.baliza.is_some() => x.filtro |= filtro::ASOCIADA,
            Some(Modo::Monitor) => x.filtro |= filtro::TODO | filtro::CONTROL | filtro::GRUPO | filtro::BALIZAS,
            _ => {}
        }
        if self.filtro.otras_balizas {
            x.filtro |= filtro::BALIZAS;
        }
        x
    }

    /// Con cuáles antenas recibe y con cuántas a la vez.
    fn cadenas(&self) -> u16 {
        let mut hay = if self.ajuste.activas != 0 { self.ajuste.activas } else { self.antenas_rx };
        let cargado = self.bt.cargado();
        if cargado {
            // La otra antena la está usando el Bluetooth.
            hay &= hay.wrapping_neg();
        }
        let n = hay.count_ones() as u16;
        let uno = self.antenas_rx.count_ones() == 1 && !self.m.diversidad;
        let activas = n.min(if uno || cargado || self.calor.nivel >= 2 { 2 } else { 3 });
        let quietas = if cargado { 1 } else { activas };
        let forzada = !uno && activas >= 2 && !self.duerme();
        u16::from(hay) << 1 | quietas << 10 | activas << 12 | u16::from(forzada) << 14
    }

    /// Hace que el firmware tenga lo que esa red debería tener.
    pub fn comprometer(&mut self, r: usize, forzar: bool) -> Result<(), Fallo> {
        if r == PAN && (!self.pan || self.redes[r].i.is_none() && self.redes[r].puesto.is_none()) {
            return Ok(());
        }
        let x = self.armar(r);
        if x.canal == 0 || x.bssid[0] & 1 != 0 || x.aid > 2007 {
            return Err(Fallo::nuevo(Causa::Argumento, format!("una red en el canal {}, con el punto {:02x?} y el número {}", x.canal, x.bssid, x.aid)));
        }
        if !forzar && let Some(p) = self.redes[r].puesto {
            if p == x {
                return Ok(());
            }
            if p.ajustable(&x) {
                let mut a = Arma::nueva();
                a.w(x.marcas).w(x.filtro).b(x.ofdm).b(x.cck).h(0).bytes(&[0xff, 0xff, 0xff, 0]).h(x.cadenas).h(0).w(0);
                self.orden(RXON_AJUSTE[r], &a)?;
                self.redes[r].puesto = Some(x);
                self.mandar_potencia(false)?;
                return self.fijar_sueno(false);
            }
        }
        self.soltar(r, x)?;
        if self.redes[r].i.is_none() && r == PAN {
            self.redes[r].puesto = None;
            return self.repartir_turnos();
        }
        self.reponer(r)?;
        self.repartir_turnos()?;
        if x.asociada() { self.tomar(r, x) } else { Ok(()) }
    }

    /// `RXON` sin asociar: el firmware olvida lo que esa red tenía.
    fn soltar(&mut self, r: usize, x: Rxon) -> Result<(), Fallo> {
        let y = Rxon { filtro: x.filtro & !filtro::ASOCIADA, ..x };
        self.ajuste.detener();
        if r == PAN {
            self.orden(RXON[r], &Rxon { tipo: tipo::NADA_PAN, ..y }.escribir())?;
            self.t.esperar_aviso(0, PAN_SOLTADA, 1_000_000).map_err(|f| f.en("soltar la red añadida"))?;
            if self.redes[r].i.is_none() {
                return Ok(());
            }
            self.fijar_horario(r)?;
        }
        self.orden(RXON[r], &y.escribir()).map_err(|f| f.en("poner el canal"))?;
        self.redes[r].puesto = Some(y);
        Ok(())
    }

    /// `RXON` asociado: la red queda en marcha.
    fn tomar(&mut self, r: usize, x: Rxon) -> Result<(), Fallo> {
        if r == BSS {
            self.fijar_horario(r)?;
        }
        self.fijar_prioridades(r)?;
        if self.redes[r].modo() == Some(Modo::PuntoAcceso) {
            self.mandar_baliza(r)?;
        }
        self.orden(RXON[r], &x.escribir()).map_err(|f| f.en("tomar la red"))?;
        self.redes[r].puesto = Some(x);
        self.empezar_ajuste()?;
        self.mandar_potencia(true)
    }

    /// Las estaciones y las claves de una red, tras soltarla.
    fn reponer(&mut self, r: usize) -> Result<(), Fallo> {
        self.lugares &= !self.lugares_de(r);
        self.poner_difusion(r)?;
        for k in 0..self.estaciones.len() {
            if self.estaciones[k].red == r && self.estaciones[k].puesta {
                self.dar_alta(k)?;
                self.mandar_tabla(k, true)?;
                self.reponer_claves(k)?;
            }
        }
        self.reponer_grupo(r)
    }

    /// Cuándo salen las balizas y cuándo toca escuchar las del punto.
    fn fijar_horario(&mut self, r: usize) -> Result<(), Fallo> {
        let otra = &self.redes[1 - r];
        let ajeno = otra.puesto.is_some_and(|p| p.asociada()).then_some(otra.intervalo).filter(|i| *i != 0);
        let red = &self.redes[r];
        let suyo = match red.modo() {
            Some(Modo::PuntoAcceso) => red.baliza.as_ref().map_or(0, |b| b.intervalo),
            _ => red.datos.as_ref().map_or(0, |d| d.intervalo),
        };
        // Un punto propio junto a una conexión lleva el paso de la otra red.
        let intervalo = match ajeno {
            Some(i) if red.modo() != Some(Modo::Estacion) || suyo == 0 => i,
            _ => intervalo_fw(suyo),
        };
        let dtim = match red.modo() {
            Some(Modo::PuntoAcceso) => red.baliza.as_ref().map_or(1, |b| b.dtim),
            _ => red.datos.as_ref().map_or(1, |d| d.dtim),
        }
        .max(1);
        let hora = red.datos.as_ref().map_or(0, |d| d.tsf_baliza);
        let us = u64::from(intervalo.max(1)) * 1024;
        let falta = (us - hora % us) as u32;
        let mut a = Arma::nueva();
        a.d(hora).h(intervalo).h(0).w(falta).h(ESCUCHA).b(dtim).b(0);
        self.orden(HORARIO[r], &a).map_err(|f| f.en("fijar el horario de balizas"))?;
        self.redes[r].intervalo = intervalo;
        Ok(())
    }

    /// Cuánto espera cada categoría antes de transmitir.
    pub fn fijar_prioridades(&mut self, r: usize) -> Result<(), Fallo> {
        let con_ht = self.canal_de(r).is_some_and(|c| c.ancho != Ancho::M20SinHt);
        let Some(d) = &self.redes[r].datos else { return Ok(()) };
        let mut a = Arma::nueva();
        a.w(u32::from(d.wmm) | u32::from(con_ht) << 1);
        for c in &d.edca {
            a.h(c.cw_min).h(c.cw_max).b(c.aifsn).b(0).h(c.txop.saturating_mul(32));
        }
        self.orden(PRIORIDADES[r], &a).map(drop)
    }

    /// Cómo se reparten el aire las dos redes.
    pub fn repartir_turnos(&mut self) -> Result<(), Fallo> {
        if !self.pan || self.redes[PAN].i.is_none() && self.redes[PAN].puesto.is_none() {
            return Ok(());
        }
        let buscando = self.busca.as_ref().is_some_and(|b| !b.terminada);
        let hay = |r: &crate::chip::Red| r.i.is_some();
        let (bss, pan) = (&self.redes[BSS], &self.redes[PAN]);
        let dtim = u32::from(pan.baliza.as_ref().map_or(1, |b| b.dtim).max(1));
        let suyo = u32::from(pan.baliza.as_ref().map_or(0, |b| intervalo_fw(b.intervalo)));
        let (uno, dos, partido) = match (hay(bss), hay(pan)) {
            (_, false) => (300, 0, false),
            (true, true) => {
                let i = match suyo.max(u32::from(bss.intervalo)) {
                    0 => INTERVALO,
                    i => i,
                };
                let conectando = bss.contexto.is_some() && !bss.asociada();
                if buscando || conectando { ((dtim * i * 3).saturating_sub(TURNO_MINIMO), TURNO_MINIMO, true) } else { (i / 2, i - i / 2, true) }
            }
            (false, true) => {
                let i = INTERVALO.max(dtim * suyo);
                if buscando { (i * 3 - TURNO_MINIMO, TURNO_MINIMO, false) } else { (0, i, false) }
            }
        };
        let ancho = |v: u32| v.min(0xffff) as u16;
        let mut a = Arma::nueva();
        a.h(u16::from(partido) << 3).b(0).b(2);
        a.h(ancho(uno)).b(0).b(0).h(ancho(dos)).b(1).b(0).hasta(44);
        self.orden(TURNOS, &a).map_err(|f| f.en("repartir el aire entre las dos redes"))?;
        Ok(())
    }

    /// El límite de potencia, en medios dBm. No se toca durante una búsqueda.
    pub fn mandar_potencia(&mut self, forzar: bool) -> Result<(), Fallo> {
        if self.busca.is_some() && !forzar {
            return Ok(());
        }
        let mut dbm = i16::from(self.potencia);
        for r in 0..2 {
            let Some(c) = self.canal_de(r) else { continue };
            if let Some(f) = self.fab.canal(c.banda, c.numero()) {
                dbm = dbm.min((f.medios + 1) / 2);
            }
            if let Some(p) = self.region.canales.iter().find(|p| p.mhz == c.primario) {
                dbm = dbm.min(i16::from(p.potencia_max));
            }
            if let Some(d) = self.redes[r].datos.as_ref().filter(|d| d.potencia > 0) {
                dbm = dbm.min(i16::from(d.potencia));
            }
        }
        let mut medios = dbm.max(0) * 2;
        if self.fab.medios_max > 0 {
            medios = medios.min(self.fab.medios_max);
        }
        // En los de API 1 la orden es la 0x98.
        let orden = if self.u.api_mayor == 1 { 0x98 } else { POTENCIA };
        let mut a = Arma::nueva();
        a.b(medios.clamp(0, 127) as u8).b(0x40).b(0x7f).b(0);
        self.orden(orden, &a).map_err(|f| f.en("fijar la potencia"))?;
        Ok(())
    }

    // --- Interfaces y canales --------------------------------------------------------------

    pub fn hacer_interfaz(&mut self, i: &Interfaz) -> Result<(), Fallo> {
        if i.multienlace {
            return Err(Fallo::no_soportado("varios enlaces en un chip de 802.11n"));
        }
        let r = match i.modo {
            Modo::PuntoAcceso if !self.pan => {
                return Err(Fallo::no_soportado("ser punto de acceso con este firmware o esta tarjeta: no llevan la segunda red"));
            }
            Modo::PuntoAcceso => PAN,
            _ => BSS,
        };
        let monitor = i.modo == Modo::Monitor || self.hay_monitor();
        if self.redes[r].i.is_some() || monitor && self.redes.iter().any(|x| x.i.is_some()) {
            return Err(Fallo::nuevo(Causa::Lleno, "el chip lleva una conexión y un punto propio, o un monitor solo"));
        }
        self.redes[r] = crate::chip::Red { i: Some(*i), puesto: self.redes[r].puesto, ..Default::default() };
        if let Err(f) = self.comprometer(r, true) {
            self.redes[r].i = None;
            return Err(f);
        }
        Ok(())
    }

    pub fn deshacer_interfaz(&mut self, id: u8) -> Result<(), Fallo> {
        let r = self.red(id)?;
        if self.busca.as_ref().is_some_and(|b| b.interfaz == id || b.interna) {
            self.cortar_busqueda()?;
        }
        while let Some(k) = self.estaciones.iter().position(|e| e.red == r) {
            let id = self.estaciones[k].e.id;
            self.sacar_estacion(id)?;
        }
        self.vaciar_red(r)?;
        self.redes[r] = crate::chip::Red { puesto: self.redes[r].puesto, ..Default::default() };
        self.comprometer(r, true)
    }

    pub fn hacer_contexto(&mut self, id: u8, canal: &Canal) -> Result<(), Fallo> {
        if !matches!(canal.ancho.mhz(), 20 | 40) || canal.banda == Banda::G6 {
            return Err(Fallo::no_soportado(&format!("el {}", canal.texto())));
        }
        if self.fab.canal(canal.banda, canal.numero()).is_none() {
            return Err(Fallo::nuevo(Causa::Argumento, format!("la tarjeta no tiene habilitado el {}", canal.texto())));
        }
        // La radio es una sola: las dos redes van en el mismo canal.
        if let Some(otro) = self.canales.iter().find(|c| c.0 != id && c.1.primario != canal.primario) {
            return Err(Fallo::nuevo(Causa::Lleno, format!("el chip ya está en el {}", otro.1.texto())));
        }
        match self.canales.iter_mut().find(|c| c.0 == id) {
            Some(c) if c.1 == *canal => return Ok(()),
            Some(c) => c.1 = *canal,
            None => self.canales.push((id, *canal)),
        }
        for r in 0..self.hay_redes() {
            if self.redes[r].contexto == Some(id) {
                self.comprometer(r, false)?;
                for k in 0..self.estaciones.len() {
                    if self.estaciones[k].red == r {
                        self.poner_ht(k)?;
                        self.rehacer_escala(k)?;
                    }
                }
            }
        }
        Ok(())
    }

    pub fn deshacer_contexto(&mut self, id: u8) -> Result<(), Fallo> {
        for r in 0..self.hay_redes() {
            if self.redes[r].contexto == Some(id) {
                self.redes[r].contexto = None;
                self.comprometer(r, false)?;
            }
        }
        self.canales.retain(|c| c.0 != id);
        Ok(())
    }

    pub fn ligar(&mut self, interfaz: u8, contexto: Option<u8>) -> Result<(), Fallo> {
        let r = self.red(interfaz)?;
        if let Some(n) = contexto
            && !self.canales.iter().any(|c| c.0 == n)
        {
            return Err(Fallo::nuevo(Causa::Argumento, format!("no hay contexto de canal {}", n)));
        }
        self.redes[r].contexto = contexto;
        self.despertar_colas(r);
        self.comprometer(r, false)
    }

    /// La radio no deja el canal de sus redes si no es para buscar: basta con que no
    /// haya una búsqueda, y con que la otra red le ceda el aire.
    pub fn reservar(&mut self, interfaz: u8, mhz: Option<u16>, ms: u16) -> Result<(), Fallo> {
        let r = self.red(interfaz)?;
        let canal = self.canal_de(r).ok_or_else(|| Fallo::nuevo(Causa::Argumento, "ese enlace no tiene canal"))?;
        if mhz.is_some_and(|m| m != canal.primario) {
            return Err(Fallo::no_soportado("quedarse en un canal que no es el del enlace"));
        }
        if self.busca.is_some() {
            self.cortar_busqueda()?;
        }
        self.redes[r].protegida = monotonico().saturating_add(i64::from(ms) * SEGUNDO / 1000);
        self.repartir_turnos()?;
        self.evento(Evento::Protegido { interfaz });
        Ok(())
    }

    // --- Enlaces -------------------------------------------------------------------------------

    pub fn ajustar_enlace(&mut self, interfaz: u8, d: &Enlace, cambios: u32) -> Result<(), Fallo> {
        let r = self.red(interfaz)?;
        let antes = self.redes[r].asociada();
        self.redes[r].datos = Some(d.clone());
        let ahora = self.redes[r].asociada();
        if !ahora {
            self.redes[r].oida = None;
        }
        // Otro paso entre balizas solo se le dice soltando la red.
        let red = &self.redes[r];
        let horario = ahora && red.puesto.is_some_and(|p| p.asociada()) && d.intervalo != 0 && intervalo_fw(d.intervalo) != red.intervalo;
        self.comprometer(r, horario)?;
        if cambios & (cambio::EDCA | cambio::HT) != 0 {
            self.fijar_prioridades(r)?;
        }
        if cambios & cambio::POTENCIA != 0 {
            self.mandar_potencia(false)?;
        }
        if antes != ahora {
            if ahora {
                self.empezar_ruido()?;
            }
            self.mirar_potencia_bt()?;
            self.fijar_sueno(false)?;
        }
        Ok(())
    }

    /// Un chip de 802.11n tiene un solo enlace.
    pub fn elegir_enlaces(&mut self, interfaz: u8, cuales: u16) -> Result<(), Fallo> {
        let r = self.red(interfaz)?;
        let suyo = 1u16.checked_shl(u32::from(self.redes[r].enlace())).unwrap_or(0);
        if cuales & !suyo != 0 {
            return Err(Fallo::no_soportado("varios enlaces en un chip de 802.11n"));
        }
        Ok(())
    }

    // --- Avisos ------------------------------------------------------------------------------------

    /// `MISSED_BEACONS`: balizas seguidas que no llegaron.
    pub fn aviso_balizas(&mut self, p: &Paq) {
        let seguidas = en32(&p.datos, 0);
        if !self.redes[BSS].asociada() {
            return;
        }
        // Una sensibilidad mal puesta también se ve así.
        if seguidas > 5 && self.busca.is_none() {
            self.ajuste.reiniciar_sensibilidad(self.m.sensibilidad());
            if let Err(f) = self.mandar_sensibilidad() {
                self.diario.avisar(format!("volver a la sensibilidad inicial: {}", f));
            }
        }
        if seguidas >= SIN_BALIZAS {
            let (interfaz, enlace) = (self.redes[BSS].id(), self.redes[BSS].enlace());
            self.evento(Evento::SinBalizas { interfaz, enlace });
        }
    }

    /// Lo que se vence solo: las reservas de canal.
    pub fn vencer_reservas(&mut self, ahora: i64) {
        let mut fin = Vec::new();
        for r in self.redes.iter_mut().filter(|r| r.protegida != 0 && ahora >= r.protegida) {
            r.protegida = 0;
            fin.push(r.id());
        }
        for interfaz in fin {
            self.evento(Evento::FinProteccion { interfaz });
        }
    }
}

/// Las balizas perdidas seguidas con que se da por perdido al punto.
const SIN_BALIZAS: u32 = 16;
