//! Las estaciones de 7000 a 9000 (`ADD_STA`), sus colas, sus tasas, lo que se
//! agrega y las que duermen.
//!
//! Las colas son 31 y las reparte el equipo: cuatro fijas, cuatro de gestión y las
//! demás para datos, una por estación y TID mientras alcancen.

use alloc::format;

use biblioteca::tiempo::monotonico;
use controlador::Fallo;
use controlador::fallo::Causa;
use controlador::familias::wifi::{AccionBa, Banda, EstadoEstacion, Evento};
use intel_wifi::tasas::{Escala, Pareja};
use intel_wifi::{Arma, Paq, en32};

use crate::chip::{Chip, Esta, Interna, TID_GESTION};
use crate::enlaces::ancho_fw;
use crate::envio::{Cabeza, acceso_de};
use crate::estaciones::{Clase, bit};
use crate::tlc::{ampdu, flujos, ht_info, smps, vht_info};

/// Las clases de estación de estos firmware.
const PAREJA: u8 = 0;
const GENERAL: u8 = 1;
const GRUPO: u8 = 2;
pub(super) const AUXILIAR: u8 = 4;

const COLA_MONITOR: usize = 2;
pub(super) const COLA_GRUPO: usize = 3;
const COLA_DIFUSION: usize = 9;
const DE_GESTION: core::ops::RangeInclusive<usize> = 5..=8;
const DE_DATOS: core::ops::RangeInclusive<usize> = 10..=30;
const FIFO_NORMAL: u8 = 1;
const FIFO_VOZ: u8 = 3;
pub(super) const FIFO_GRUPO: u8 = 5;

/// Tramas de una agregación que pueden ir en el aire a la vez.
const VENTANA: u8 = 64;
/// Lo más que se da por abierto un periodo de U-APSD cuyo fin no se avisó.
const PLAZO_SERVICIO: i64 = 500_000_000;
/// Lo que admite la tabla de tasas.
const LOTE_MAX: u16 = 63;

/// Qué cambia en `ADD_STA`.
mod cambia {
    pub const AGREGAR: u8 = 2;
    pub const UAPSD: u8 = 4;
    pub const PONE_BA: u8 = 8;
    pub const QUITA_BA: u8 = 0x10;
    pub const DORMIDA: u8 = 0x20;
    pub const COLAS: u8 = 0x80;
}

mod marca {
    pub const DUERME: u32 = 1 << 8;
    pub const TIRA: u32 = 1 << 12;
    pub const RTS_MIMO: u32 = 1 << 17;
    pub const AGREGADO: u32 = 0xf << 19;
    pub const SEPARACION: u32 = 7 << 23;
    pub const ANCHO: u32 = 3 << 26;
    pub const FLUJOS: u32 = 3 << 28;
}

mod sueno {
    pub const POR_PEDIDO: u8 = 1;
    pub const UAPSD: u8 = 2;
    pub const QUEDAN: u8 = 4;
}

/// Lo que lleva una orden `ADD_STA`; lo que no se dice va en cero.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Alta {
    pub modifica: bool,
    pub mac: u8,
    pub sta: u8,
    pub clase: u8,
    pub direccion: [u8; 6],
    /// Un bit por cada TID que no agrega.
    pub sin_agregar: u16,
    pub que: u8,
    pub marcas: u32,
    pub mascara: u32,
    pub ba_pone: u8,
    pub ba_quita: u8,
    pub ba_desde: u16,
    pub ba_ventana: u16,
    pub despiertas: u8,
    pub sueltas: u16,
    pub sueno: u8,
    pub aid: u16,
    pub colas: u32,
    pub por_servicio: u8,
    pub uapsd: u8,
}

impl Esta {
    /// Un bit por cada cola suya.
    pub fn colas_fw(&self) -> u32 {
        self.colas.iter().flatten().fold(0, |m, c| m | bit(*c as u8))
    }

    /// Un bit por cada TID que no agrega.
    fn sin_agregar(&self) -> u16 {
        self.agrega.iter().enumerate().filter(|(_, v)| v.is_some()).fold(0xffff, |m, (t, _)| m & !(1 << t))
    }

    /// Las categorías con U-APSD, en el orden del firmware: fondo, normal, video y voz.
    fn uapsd_fw(&self) -> u8 {
        let u = self.e.uapsd;
        u >> 2 & 1 | (u >> 3 & 1) << 1 | (u >> 1 & 1) << 2 | (u & 1) << 3
    }
}

impl Chip {
    /// `ADD_STA`. Devuelve lo que contestó, ya comprobado.
    pub(super) fn dar_alta(&mut self, d: &Alta) -> Result<u32, Fallo> {
        let a = self.escribir_alta(d);
        let r = self.t.orden_estado(0, 0x18, &a.0)?;
        match r & 0xff {
            1 => Ok(r),
            4 => Err(Fallo::nuevo(Causa::Lleno, "el firmware no lleva más agregaciones")),
            otro => Err(Fallo::nuevo(Causa::Rechazado, format!("el firmware no tomó la estación {} ({:#x})", d.sta, otro))),
        }
    }

    fn escribir_alta(&self, d: &Alta) -> Arma {
        // Con las clases de estación la orden creció cuatro bytes.
        let clases = self.u.api(30);
        let larga = clases || self.u.capa(68);
        let mut a = Arma::nueva();
        a.b(u8::from(d.modifica)).b(d.despiertas).h(d.sin_agregar).w(u32::from(d.mac)).bytes(&d.direccion).h(0);
        a.b(d.sta).b(d.que).h(0).w(d.marcas).w(d.mascara).b(d.ba_pone).b(d.ba_quita).h(d.ba_desde);
        a.h(d.sueltas).b(d.sueno).b(if clases { d.clase } else { 0 }).h(d.aid).h(0).w(d.colas);
        if larga {
            a.h(d.ba_ventana).b(d.por_servicio).b(d.uapsd);
        }
        a
    }

    /// Lo que identifica a una estación ya puesta, para cambiarle algo.
    fn cambio_de(&self, k: usize) -> Result<Alta, Fallo> {
        let s = &self.estaciones[k];
        let sta = s.fw.first().map(|f| f.1).ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("la estación {} no está en el firmware", s.e.id)))?;
        let i = self.inter(s.e.interfaz)?;
        Ok(Alta { modifica: true, mac: self.interfaces[i].fw, sta, ..Alta::default() })
    }

    pub fn mandar_estacion_vieja(&mut self, k: usize, sta: u8, nueva: bool) -> Result<(), Fallo> {
        let s = &self.estaciones[k];
        let i = self.inter(s.e.interfaz)?;
        let l = s.e.enlaces.first().ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("la estación {} no dice cómo es", s.e.id)))?;
        // Cada ancho incluye los bits de los menores.
        let ancho = [0, 1, 3, 3][usize::from(ancho_fw(l.ancho).min(3))];
        let mut marcas = ancho << 26 | u32::from(flujos(l).clamp(1, 3) - 1) << 28;
        if smps(l) == 1 {
            marcas |= marca::RTS_MIMO;
        }
        let mut mascara = marca::ANCHO | marca::FLUJOS | marca::RTS_MIMO;
        if l.ht.is_some() {
            let (largo, separa) = ampdu(l);
            marcas |= largo.min(9) << 19 | (separa & 7) << 23;
            mascara |= marca::AGREGADO | marca::SEPARACION;
        }
        let alta = Alta {
            modifica: !nueva,
            mac: self.interfaces[i].fw,
            sta,
            clase: PAREJA,
            direccion: if nueva { s.e.mac } else { [0; 6] },
            sin_agregar: s.sin_agregar(),
            que: if s.e.wmm { cambia::UAPSD } else { 0 },
            marcas,
            mascara,
            aid: if s.estado >= EstadoEstacion::Asociada { s.e.aid } else { 0 },
            colas: if nueva { s.colas_fw() } else { 0 },
            por_servicio: match (s.e.wmm, s.e.por_servicio) {
                (false, _) => 0,
                (true, 0) => 128,
                (true, n) => n.saturating_mul(2),
            },
            uapsd: if s.e.wmm { s.uapsd_fw() | s.uapsd_fw() << 4 } else { 0 },
            ..Alta::default()
        };
        self.dar_alta(&alta).map(drop)
    }

    pub fn borrar_sta_vieja(&mut self, sta: u8) -> Result<(), Fallo> {
        self.orden(0, 0x19, Arma::nueva().b(sta).ceros(3)).map(drop)
    }

    /// Descarta lo que haya en esas colas y espera a que el firmware lo diga.
    pub fn tirar_viejo(&mut self, sta: u8, colas: u32) -> Result<(), Fallo> {
        let suya = self.de_fw(sta);
        let drena = |c: &mut Chip, si: bool| -> Result<(), Fallo> {
            let Some(k) = suya else { return Ok(()) };
            let cambio = c.cambio_de(k)?;
            c.dar_alta(&Alta { marcas: if si { marca::TIRA } else { 0 }, mascara: marca::TIRA, ..cambio }).map(drop)
        };
        if colas == 0 {
            return Ok(());
        }
        drena(self, true)?;
        // `TXPATH_FLUSH`, hasta lo que ya está en los FIFO.
        self.orden(0, 0x1e, Arma::nueva().w(colas).h(2).h(0))?;
        let quedan = |c: &Chip| (0..31usize).filter(|q| colas & bit(*q as u8) != 0).map(|q| c.t.ocupados(q)).sum::<usize>();
        let fin = monotonico().saturating_add(200_000_000);
        while quedan(self) != 0 && monotonico() < fin {
            let Ok(p) = self.t.esperar_uno("lo descartado", 20_000, |p| p.es(0, 0x1c) || p.es(0, 0xc5)) else {
                if self.t.caido || self.t.ausente {
                    break;
                }
                continue;
            };
            if p.es(0, 0x1c) { self.aviso_envio_viejo(&p) } else { self.aviso_lote_viejo(&p) }
        }
        let n = quedan(self);
        if n != 0 {
            self.diario.anotar(format!("quedaron {} tramas sin salir de la estación {}", n, sta));
        }
        drena(self, false)
    }

    /// La de difusión o la de grupo de un punto, o la de un monitor (sin `mac`).
    pub fn crear_interna_vieja(&mut self, i: usize, clase: Clase, mac: Option<[u8; 6]>) -> Result<Interna, Fallo> {
        let sta = self.sta_libre()?;
        let (cola, fifo, tid, tipo) = match (clase, mac) {
            (_, None) => (COLA_MONITOR, FIFO_NORMAL, TID_GESTION as u8, GENERAL),
            (Clase::Grupo, _) => (COLA_GRUPO, FIFO_GRUPO, 0, GRUPO),
            _ => (COLA_DIFUSION, FIFO_VOZ, TID_GESTION as u8, GENERAL),
        };
        // En los más viejos, la cola de grupo es del MAC y se abre después.
        let despues = clase == Clase::Grupo && !self.u.api(30);
        if !despues {
            self.encender_cola(cola, sta, tid, fifo, 0, false, VENTANA)?;
        }
        let alta = Alta {
            mac: self.interfaces[i].fw,
            sta,
            clase: tipo,
            direccion: mac.unwrap_or_default(),
            sin_agregar: 0xffff,
            colas: if despues { 0 } else { bit(cola as u8) },
            ..Alta::default()
        };
        if let Err(f) = self.dar_alta(&alta) {
            if !despues {
                self.soltar_cola_vieja(cola, sta, tid)?;
            }
            return Err(f);
        }
        if despues {
            self.encender_cola(cola, sta, tid, fifo, 0, false, VENTANA)?;
        }
        Ok(Interna { sta, cola: Some(cola) })
    }

    // --- Colas ------------------------------------------------------------------------------

    /// `SCD_QUEUE_CFG`: pone en uso una cola desde esa secuencia. Devuelve desde cuál
    /// quedó, que en algunos chips se corre en uno.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn encender_cola(&mut self, cola: usize, sta: u8, tid: u8, fifo: u8, desde: u16, agrega: bool, ventana: u8) -> Result<u16, Fallo> {
        let desde = self.t.usar_cola(cola, desde, None)? & 0xfff;
        if let Err(f) = self.configurar_cola(cola, sta, tid, fifo, desde, agrega, ventana) {
            let fichas = self.t.dejar_cola(cola, false)?;
            self.perder(fichas);
            return Err(f);
        }
        Ok(desde)
    }

    #[allow(clippy::too_many_arguments)]
    fn configurar_cola(&mut self, cola: usize, sta: u8, tid: u8, fifo: u8, desde: u16, agrega: bool, ventana: u8) -> Result<(), Fallo> {
        let mut a = Arma::nueva();
        a.b(0).b(sta).b(tid).b(cola as u8).b(1).b(u8::from(agrega)).b(fifo).b(ventana).h(desde).h(0);
        self.orden(0, 0x1d, &a).map(drop)
    }

    pub fn soltar_cola_vieja(&mut self, cola: usize, sta: u8, tid: u8) -> Result<(), Fallo> {
        let fichas = self.t.dejar_cola(cola, false)?;
        self.perder(fichas);
        let mut a = Arma::nueva();
        a.b(0).b(sta).b(tid.min(TID_GESTION as u8)).b(cola as u8).ceros(8);
        self.orden(0, 0x1d, &a).map(drop)
    }

    fn cola_usada(&self, cola: usize) -> bool {
        self.estaciones.iter().any(|s| s.colas.contains(&Some(cola)))
    }

    /// Una cola libre para ese TID; si no quedan, la de otro que esté vacía.
    fn elegir_libre(&mut self, tid: usize) -> Result<usize, Fallo> {
        let hay = |c: &Chip, mut r: core::ops::RangeInclusive<usize>| r.find(|q| !c.cola_usada(*q));
        if tid >= TID_GESTION
            && let Some(q) = hay(self, DE_GESTION)
        {
            return Ok(q);
        }
        if let Some(q) = hay(self, DE_DATOS) {
            return Ok(q);
        }
        let ociosa = self.estaciones.iter().enumerate().find_map(|(k, s)| {
            let sirve = |(t, c): (usize, &Option<usize>)| {
                let c = (*c)?;
                let quieta = DE_DATOS.contains(&c) && self.t.ocupados(c) == 0 && s.agrega.get(t).is_none_or(|a| a.is_none());
                quieta.then_some((t, c))
            };
            s.colas.iter().enumerate().find_map(sirve).map(|(t, c)| (k, t, c))
        });
        let (k, t, cola) = ociosa.ok_or_else(|| Fallo::nuevo(Causa::Lleno, "todas las colas de envío están en uso"))?;
        self.estaciones[k].colas[t] = None;
        let cambio = self.cambio_de(k)?;
        self.soltar_cola_vieja(cola, cambio.sta, t as u8)?;
        self.decir_colas(k, 0)?;
        Ok(cola)
    }

    /// Le dice al firmware qué colas son de una estación, y otra más.
    fn decir_colas(&mut self, k: usize, otra: u32) -> Result<(), Fallo> {
        let s = &self.estaciones[k];
        let cambio = Alta { que: cambia::COLAS, direccion: s.e.mac, sin_agregar: s.sin_agregar(), colas: s.colas_fw() | otra, ..self.cambio_de(k)? };
        self.dar_alta(&cambio).map(drop)
    }

    pub fn abrir_cola_vieja(&mut self, k: usize, tid: usize) -> Result<usize, Fallo> {
        let cola = self.elegir_libre(tid)?;
        let sta = self.cambio_de(k)?.sta;
        let desde = self.estaciones[k].secuencias[tid];
        let quedo = self.encender_cola(cola, sta, tid as u8, acceso_de(tid) as u8, desde, DE_DATOS.contains(&cola), VENTANA)?;
        self.estaciones[k].secuencias[tid] = quedo;
        if let Err(f) = self.decir_colas(k, bit(cola as u8)) {
            self.soltar_cola_vieja(cola, sta, tid as u8)?;
            return Err(f);
        }
        Ok(cola)
    }

    // --- Agregación -------------------------------------------------------------------------

    pub fn recibir_agregado_viejo(&mut self, k: usize, tid: u8, secuencia: u16, ventana: u16) -> Result<u8, Fallo> {
        let sin_agregar = self.estaciones[k].sin_agregar();
        let cambio = self.cambio_de(k)?;
        let r = self.dar_alta(&Alta { que: cambia::PONE_BA, sin_agregar, ba_pone: tid, ba_desde: secuencia & 0xfff, ba_ventana: ventana.clamp(1, 64), ..cambio })?;
        // Solo los 9000 le ponen número.
        Ok(if r & 0x8000 != 0 { (r >> 8 & 0x7f) as u8 } else { 0 })
    }

    pub fn dejar_agregado_viejo(&mut self, k: usize, tid: u8) -> Result<(), Fallo> {
        let sin_agregar = self.estaciones[k].sin_agregar();
        let cambio = self.cambio_de(k)?;
        self.dar_alta(&Alta { que: cambia::QUITA_BA, sin_agregar, ba_quita: tid, ..cambio }).map(drop)
    }

    /// Lo que se envía agregado: lo negocia el servicio y aquí se prepara la cola.
    pub fn agregar_viejo(&mut self, k: usize, tid: u8, que: AccionBa) -> Result<u16, Fallo> {
        let t = usize::from(tid);
        match que {
            AccionBa::PrepararEnvio => {
                let cola = self.cola_de(k, t)?;
                // El lugar en el anillo y la secuencia tienen que ir parejos, y las
                // tramas partidas los separan: se salta hasta donde coinciden.
                let s = self.estaciones[k].secuencias[t];
                let falta = self.t.proximo(cola).map_or(0, |p| (p as u16).wrapping_sub(s) & 0xff);
                if falta == 0 {
                    return Ok(s);
                }
                self.esperar_vacia(cola)?;
                let desde = s.wrapping_add(falta) & 0xfff;
                let sta = self.cambio_de(k)?.sta;
                self.configurar_cola(cola, sta, tid, acceso_de(t) as u8, desde, DE_DATOS.contains(&cola), VENTANA)?;
                self.estaciones[k].secuencias[t] = desde;
                Ok(desde)
            }
            AccionBa::Enviar { ventana, amsdu } => {
                let cola = self.cola_de(k, t)?;
                if !DE_DATOS.contains(&cola) {
                    return Err(Fallo::nuevo(Causa::Lleno, "ese TID no tiene una cola que agregue"));
                }
                let ventana = if ventana == 0 { 64 } else { ventana.min(64) };
                let sta = self.cambio_de(k)?.sta;
                if ventana < u16::from(VENTANA) {
                    // Con otra ventana hay que configurarla vacía.
                    self.esperar_vacia(cola)?;
                    let desde = self.estaciones[k].secuencias[t];
                    self.configurar_cola(cola, sta, tid, acceso_de(t) as u8, desde, true, ventana as u8)?;
                }
                self.estaciones[k].agrega[t] = Some(ventana);
                if let Err(f) = self.decir_agregados(k) {
                    self.estaciones[k].agrega[t] = None;
                    return Err(f);
                }
                self.mandar_tabla(k, true)?;
                self.junta_vieja(k, tid, amsdu);
                Ok(self.estaciones[k].secuencias[t])
            }
            AccionBa::DejarDeEnviar => {
                self.junta_vieja(k, tid, false);
                if self.estaciones[k].agrega[t].take().is_some() {
                    self.decir_agregados(k)?;
                    self.mandar_tabla(k, true)?;
                }
                Ok(0)
            }
            _ => Err(Fallo::nuevo(Causa::Argumento, "eso es de lo que se recibe")),
        }
    }

    fn decir_agregados(&mut self, k: usize) -> Result<(), Fallo> {
        let s = &self.estaciones[k];
        let cambio = Alta { que: cambia::COLAS | cambia::AGREGAR, sin_agregar: s.sin_agregar(), colas: s.colas_fw(), ..self.cambio_de(k)? };
        self.dar_alta(&cambio).map(drop)
    }

    fn esperar_vacia(&mut self, cola: usize) -> Result<(), Fallo> {
        let fin = monotonico().saturating_add(200_000_000);
        while self.t.ocupados(cola) != 0 {
            if monotonico() >= fin {
                return Err(Fallo::plazo(&format!("vaciar la cola {}", cola)));
            }
            let p = self.t.esperar_uno("una cola vacía", 200_000, |p| p.es(0, 0x1c) || p.es(0, 0xc5))?;
            if p.es(0, 0x1c) { self.aviso_envio_viejo(&p) } else { self.aviso_lote_viejo(&p) }
        }
        Ok(())
    }

    // --- Tasas ------------------------------------------------------------------------------

    /// Hace de nuevo la tabla de tasas de una estación, con lo que sabe ahora.
    pub fn rehacer_escala(&mut self, k: usize) -> Result<(), Fallo> {
        let s = &self.estaciones[k];
        let Some((enlace, l)) = s.fw.first().map(|f| f.0).and_then(|e| Some((e, s.e.enlaces.iter().find(|l| l.enlace == e)?))) else { return Ok(()) };
        let (i, e) = self.donde(s.e.interfaz, enlace)?;
        let canal = self.canal_de(i, e).unwrap_or_default();
        let g2 = canal.banda == Banda::G2;
        let antenas = if g2 && self.bluetooth { self.antena_sola() } else { self.antenas_tx };
        let (mut ht, mut vht) = (l.ht, l.vht);
        if !self.m.ldpc {
            if let Some(h) = &mut ht {
                h[0] &= !1;
            }
            if let Some(v) = &mut vht {
                v[0] &= !0x10;
            }
        }
        let caben = if self.nvm.un_flujo { 1 } else { (antenas.count_ones() as u8).max(1) };
        let pareja = Pareja {
            tasas: if l.tasas != 0 { l.tasas } else if g2 { 0xfff } else { 0xff0 },
            ht: ht.as_ref(),
            vht: vht.as_ref(),
            ancho: l.ancho.min(canal.ancho),
            flujos: flujos(l).min(caben),
        };
        let escala = Escala::nueva(&pareja, antenas, self.escrita, monotonico());
        self.estaciones[k].escala = Some(escala);
        self.mandar_tabla(k, true)
    }

    /// `LQ_CMD`: los 16 intentos que recorre el firmware con cada trama.
    pub(super) fn mandar_tabla(&mut self, k: usize, espera: bool) -> Result<(), Fallo> {
        let s = &self.estaciones[k];
        let (Some(escala), Some((enlace, sta))) = (&s.escala, s.fw.first().copied()) else { return Ok(()) };
        let t = escala.tabla();
        let lote = s.agrega.iter().flatten().copied().min().unwrap_or(LOTE_MAX).min(LOTE_MAX);
        let g2 = self.donde(s.e.interfaz, enlace).ok().and_then(|(i, e)| self.canal_de(i, e)).is_some_and(|c| c.banda == Banda::G2);
        let color = self.viejo.colores.get_mut(usize::from(sta)).map_or(0, |c| {
            *c = c.wrapping_add(1) & 7;
            *c
        });
        let sola = if self.u.capa(45) { self.antena_sola() } else { self.antenas_tx & self.antenas_tx.wrapping_neg() };
        let mut a = Arma::nueva();
        a.b(sta).b(0).h(0).b(color << 1).b(t.varios_flujos).b(sola).b(3).w(0);
        // Con el Bluetooth en el aire, agregados más cortos.
        a.h(if g2 && self.bluetooth { 1200 } else { 4000 }).b(3).b(lote as u8).w(0);
        for r in t.tasas {
            a.w(r);
        }
        // Con un flujo y dos antenas, el firmware puede repetirlo por las dos (STBC).
        let recibe = s.e.enlaces.first().is_some_and(|l| vht_info(l) & 0x700 != 0 || ht_info(l) & 0x300 != 0);
        let stbc = recibe && self.antenas_tx.count_ones() > 1 && !(g2 && self.bluetooth);
        a.w(if self.u.api(18) { 1 << 31 | u32::from(stbc) } else { 0 });
        if espera { self.orden(0, 0x4e, &a).map(drop) } else { self.t.orden_suelta(0, 0x4e, &a.0) }
    }

    /// Lo que respondió una estación solo cuenta si salió con la tabla de ahora.
    pub(super) fn es_de_ahora(&self, sta: u8, info: u8) -> bool {
        self.viejo.colores.get(usize::from(sta)).is_none_or(|c| *c == info >> 4 & 7)
    }

    // --- Las que duermen -----------------------------------------------------------------------

    /// Deja salir una trama más hacia una estación que duerme.
    pub fn dejar_salir(&mut self, k: usize, tid: usize, fin: bool) -> Result<(), Fallo> {
        let ac = acceso_de(tid) as u8;
        let por_uapsd = self.estaciones[k].uapsd_fw() & 1 << ac != 0;
        let modo = if por_uapsd { sueno::UAPSD } else { sueno::POR_PEDIDO } | if fin { 0 } else { sueno::QUEDAN };
        let cambio = self.cambio_de(k)?;
        // La cuenta incluye las que se soltaron y todavía no salen.
        let sueltas = self.estaciones[k].sueltas.saturating_add(1);
        self.soltar_dormida(&Alta { que: cambia::DORMIDA, despiertas: 1 << ac, sueltas, sueno: modo, ..cambio })?;
        self.estaciones[k].sueltas = sueltas;
        if por_uapsd {
            self.estaciones[k].servicio = monotonico().saturating_add(PLAZO_SERVICIO);
        }
        Ok(())
    }

    fn soltar_dormida(&mut self, alta: &Alta) -> Result<(), Fallo> {
        if !self.nuevo() {
            return self.dar_alta(alta).map(drop);
        }
        // De las órdenes de estación viejas, es la única que siguen atendiendo.
        let a = self.escribir_alta(alta);
        self.t.orden_suelta(0, 0x18, &a.0)
    }

    /// Una estación dormida pide su periodo de U-APSD. Dice si hay que pedirle al
    /// servicio lo guardado: no con uno abierto, ni si quedaron tramas en el chip
    /// de uno cortado, que salen primero.
    pub fn pide_servicio(&mut self, k: usize) -> bool {
        let ahora = monotonico();
        if self.estaciones[k].servicio > ahora {
            return false;
        }
        let quedaron = self.estaciones[k].servicio == 0 && self.estaciones[k].sueltas != 0;
        if !quedaron {
            return true;
        }
        let sueltas = self.estaciones[k].sueltas;
        let despiertas = self.estaciones[k].uapsd_fw();
        let hecho = self
            .cambio_de(k)
            .and_then(|cambio| self.soltar_dormida(&Alta { que: cambia::DORMIDA, despiertas, sueltas, sueno: sueno::UAPSD, ..cambio }));
        match hecho {
            Ok(()) => {
                self.estaciones[k].servicio = ahora.saturating_add(PLAZO_SERVICIO);
                false
            }
            Err(f) => {
                self.diario.avisar(format!("soltar lo que quedó para la estación {}: {}", self.estaciones[k].e.id, f));
                true
            }
        }
    }

    /// `EOSP_NOTIFICATION`: terminó un periodo de U-APSD.
    pub fn aviso_fin_servicio(&mut self, p: &Paq) {
        let Some(k) = u8::try_from(en32(&p.datos, 4)).ok().and_then(|sta| self.de_fw(sta)) else { return };
        self.estaciones[k].servicio = 0;
        // Lo que no salió porque el punto dejó el canal; lo demás ya no espera.
        self.estaciones[k].sueltas = u16::try_from(en32(&p.datos, 0)).unwrap_or(u16::MAX).min(self.estaciones[k].sueltas);
    }

    pub fn despertar_vieja(&mut self, k: usize) -> Result<(), Fallo> {
        self.estaciones[k].sueltas = 0;
        self.estaciones[k].servicio = 0;
        if self.nuevo() {
            return Ok(());
        }
        let cambio = self.cambio_de(k)?;
        self.dar_alta(&Alta { mascara: marca::DUERME, ..cambio }).map(drop)
    }

    /// Los firmware que no avisan cuando una estación del punto se duerme dejan verlo
    /// en sus tramas.
    pub fn mirar_sueno(&mut self, k: usize, c: Cabeza) {
        let punto = self.inter(self.estaciones[k].e.interfaz).is_ok_and(|i| self.interfaces[i].enlaces.iter().any(|e| e.baliza.is_some()));
        if !punto || self.u.capa(38) {
            return;
        }
        let estacion = self.estaciones[k].e.id;
        let pide = c.control & 0xfc == 0xa4;
        // Las de control no dicen si duerme, y las partidas solo en la última.
        if (c.datos() || c.gestion()) && c.control & 0x400 == 0 {
            let dormida = c.control & 0x1000 != 0;
            if self.estaciones[k].dormida != dormida {
                if !dormida && let Err(f) = self.despertar_vieja(k) {
                    self.diario.avisar(format!("la estación {} despertó: {}", estacion, f));
                }
                self.estaciones[k].dormida = dormida;
                self.evento(Evento::Durmio { estacion, dormida });
                return;
            }
        }
        if !self.estaciones[k].dormida {
            return;
        }
        let dispara = c.datos() && c.tid.is_some_and(|t| self.estaciones[k].uapsd_fw() & 1 << acceso_de(usize::from(t)) as u8 != 0);
        if pide || dispara && self.pide_servicio(k) {
            self.evento(Evento::PideGuardadas { estacion, uapsd: !pide, tid: c.tid.unwrap_or(0) });
        }
    }
}
