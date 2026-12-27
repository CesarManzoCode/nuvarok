//! El punto de acceso: la plantilla de la baliza, su TIM y las cuentas para
//! cambiar de canal. El firmware la transmite solo.

use alloc::format;
use alloc::vec::Vec;

use controlador::Fallo;
use controlador::fallo::Causa;
use controlador::familias::wifi::{Baliza, Banda, Evento, Modo, TASAS_LEGADAS, Tasa};
use intel_wifi::tasas::al_chip;
use intel_wifi::{Arma, Paq, en16, en32};

use crate::buscar::ssid_corto;
use crate::chip::Chip;
use crate::enlaces::parte;
use crate::envio::mas_baja;
use crate::estaciones::{Clase, FW_GESTION, MAC_DIFUSION, MAC_GRUPO};

/// Donde empiezan los elementos: tras la cabecera, la marca de tiempo, el intervalo
/// y las capacidades.
const ELEMENTOS: usize = 36;
const TIM: u8 = 5;
const CAMBIO: u8 = 37;
const CAMBIO_LARGO: u8 = 60;
const TWT: u8 = 216;

/// El código de cada tasa legada en los firmware que la escriben como en el aire.
const EN_EL_AIRE: [u8; 12] = [10, 20, 55, 110, 13, 15, 5, 7, 9, 11, 1, 3];

/// Dónde está un elemento en la trama; 0 si no está.
fn elemento(t: &[u8], cual: u8) -> usize {
    let mut n = ELEMENTOS;
    while let Some([id, largo]) = t.get(n..n + 2) {
        if *id == cual {
            return n;
        }
        n += 2 + usize::from(*largo);
    }
    0
}

/// El TIM: qué estaciones dormidas tienen algo guardado, y si lo hay de grupo.
fn tim(dtim: u8, aids: &[u16]) -> Vec<u8> {
    let mut mapa = [0u8; 251];
    for a in aids.iter().filter(|a| **a != 0) {
        if let Some(b) = mapa.get_mut(usize::from(a / 8)) {
            *b |= 1 << (a % 8);
        }
    }
    // Solo va el tramo con algo, desde un byte par.
    let primero = mapa.iter().position(|b| *b != 0).unwrap_or(0) & !1;
    let ultimo = mapa.iter().rposition(|b| *b != 0).unwrap_or(0).max(primero);
    let mut t = Vec::from([TIM, (ultimo - primero + 4) as u8, 0, dtim.max(1), primero as u8 | u8::from(aids.contains(&0))]);
    t.extend_from_slice(&mapa[primero..=ultimo]);
    t
}

impl Chip {
    /// Pone, cambia o quita (`None`) la baliza de un enlace. Ponerla empieza el
    /// punto de acceso.
    pub fn poner_baliza(&mut self, interfaz: u8, enlace: u8, b: Option<&Baliza>) -> Result<(), Fallo> {
        let (i, e) = self.donde(interfaz, enlace)?;
        if self.interfaces[i].i.modo != Modo::PuntoAcceso {
            return Err(Fallo::nuevo(Causa::Argumento, format!("la interfaz {} no es un punto de acceso", interfaz)));
        }
        let Some(b) = b else { return self.apagar_punto(i, e) };
        if b.cabeza.len() < ELEMENTOS {
            return Err(Fallo::nuevo(Causa::Argumento, format!("la baliza trae {} bytes antes del TIM", b.cabeza.len())));
        }
        if self.interfaces[i].enlaces[e].contexto.is_none() {
            return Err(Fallo::nuevo(Causa::Argumento, "el punto de acceso no tiene canal"));
        }
        let l = &mut self.interfaces[i].enlaces[e];
        let empieza = l.baliza.is_none();
        l.baliza = Some(b.clone());
        l.datos.intervalo = b.intervalo;
        l.datos.dtim = b.dtim;
        if !empieza {
            return self.mandar_baliza(i, e);
        }
        let hecho = self.empezar_punto(i, e);
        if hecho.is_err() {
            let _ = self.apagar_punto(i, e);
        }
        hecho
    }

    fn empezar_punto(&mut self, i: usize, e: usize) -> Result<(), Fallo> {
        self.mandar_baliza(i, e)?;
        if !self.nuevo() {
            return self.empezar_punto_viejo(i, e);
        }
        let menos = if self.siete() { parte::EHT } else { 0 };
        self.mandar_enlace(i, e, crate::chip::CAMBIAR, parte::TODO & !menos)?;
        let grupo = self.crear_interna(i, e, Clase::Grupo, Some(MAC_GRUPO))?;
        self.interfaces[i].enlaces[e].grupo = Some(grupo);
        let difusion = self.crear_interna(i, e, Clase::Difusion, Some(MAC_DIFUSION))?;
        self.interfaces[i].enlaces[e].difusion = Some(difusion);
        self.poner_claves_grupo(i, e)
    }

    /// Deja de ser punto de acceso en ese enlace.
    pub fn apagar_punto(&mut self, i: usize, e: usize) -> Result<(), Fallo> {
        if self.interfaces[i].enlaces[e].baliza.take().is_none() {
            return Ok(());
        }
        self.interfaces[i].enlaces[e].tim.clear();
        self.quitar_claves_grupo(i, e)?;
        if let Some(n) = self.interfaces[i].enlaces[e].difusion.take() {
            self.borrar_interna(n, FW_GESTION)?;
        }
        if let Some(n) = self.interfaces[i].enlaces[e].grupo.take() {
            self.borrar_interna(n, 0)?;
        }
        if !self.nuevo() {
            self.parar_punto_viejo(i, e)?;
        }
        Ok(())
    }

    /// Hay (o ya no) tramas guardadas para `aid`; 0 son las de grupo.
    pub fn marcar_tim(&mut self, interfaz: u8, aid: u16, hay: bool) -> Result<(), Fallo> {
        let i = self.inter(interfaz)?;
        for e in 0..self.interfaces[i].enlaces.len() {
            let l = &mut self.interfaces[i].enlaces[e];
            if l.baliza.is_none() || l.tim.contains(&aid) == hay {
                continue;
            }
            if hay {
                l.tim.push(aid);
            } else {
                l.tim.retain(|a| *a != aid);
            }
            self.mandar_baliza(i, e)?;
        }
        Ok(())
    }

    /// `BEACON_TEMPLATE`, en cualquiera de sus formas.
    fn mandar_baliza(&mut self, i: usize, e: usize) -> Result<(), Fallo> {
        let x = &self.interfaces[i];
        let l = &x.enlaces[e];
        let Some(b) = &l.baliza else { return Ok(()) };
        let canal = self.canal_de(i, e).unwrap_or_default();
        let mut t = b.cabeza.clone();
        let en_tim = t.len();
        t.extend_from_slice(&tim(b.dtim, &l.tim));
        let largo_tim = t.len() - en_tim - 2;
        t.extend_from_slice(&b.cola);
        if t.len() > 1800 {
            return Err(Fallo::nuevo(Causa::Argumento, format!("la baliza mide {} bytes", t.len())));
        }
        let tasa = mas_baja(canal.banda, l.datos.tasas_basicas);
        let (cambio, cambio_largo) = (elemento(&t, CAMBIO) as u32, elemento(&t, CAMBIO_LARGO) as u32);

        let mut a = Arma::nueva();
        if self.nuevo() || self.u.capa(70) && self.u.api(34) {
            let version = self.v(0, 0x91, if self.siete() { 14 } else { 0 });
            let n = match tasa {
                Tasa::Legado { x100k, .. } => TASAS_LEGADAS.iter().position(|t| *t == x100k).unwrap_or(0),
                _ => 0,
            };
            let codigo = if self.siete() || self.v(0, 0x1c, 0).max(self.v(1, 0x1c, 0)) > 8 { if n >= 4 { n as u16 - 4 } else { n as u16 } } else { u16::from(EN_EL_AIRE[n]) };
            let (cck, fils) = if version > 10 { (1 << 5, 1 << 8) } else { (1 << 8, 1 << 12) };
            let mut marcas = codigo | if n < 4 { cck } else { 0 };
            let mut corto = 0;
            if canal.banda == Banda::G6 && (canal.numero() % 16 == 5 || canal.ancho.mhz() >= 80) {
                // Además se deja encontrar con anuncios cortos cada 20 ms.
                marcas |= fils;
                corto = ssid_corto(&l.datos.ssid);
            }
            let quien = if version > 12 { l.fw } else { x.fw };
            let quinto = if version >= 14 { elemento(&t, TWT) as u32 } else { largo_tim as u32 };
            a.h(t.len() as u16).h(marcas).w(corto).w(0).w(u32::from(quien)).w(en_tim as u32).w(quinto).w(cambio_largo).w(cambio);
        } else {
            let sta = match l.difusion {
                Some(d) => d.sta,
                None => self.difusion_por_venir()?,
            };
            let antena = if self.u.capa(71) { 0 } else { self.antena(canal.banda) };
            // El firmware la numera y le pone la hora; en 2.4 GHz pasa antes que el
            // Bluetooth.
            let marcas = 0x2000 | 0x1_0000 | if canal.banda == Banda::G2 { 3 << 11 } else { 0 };
            a.h(t.len() as u16).h(0).w(marcas).w(0).w(al_chip(&tasa, antena, false, self.escrita)).b(sta).ceros(3);
            a.ceros(16).w(0).w(0xffff_ffff).ceros(12);
            a.w(u32::from(x.fw)).w(en_tim as u32).w(largo_tim as u32);
            if self.u.capa(70) {
                a.w(cambio_largo).w(cambio);
            }
        }
        a.bytes(&t);
        self.orden(0, 0x91, &a)?;
        self.alternar();
        Ok(())
    }

    /// El número que va a tener la estación de difusión, que la primera plantilla de
    /// los firmware viejos nombra antes de que exista.
    fn difusion_por_venir(&self) -> Result<u8, Fallo> {
        let primera = self.sta_libre()?;
        if !self.u.api(30) {
            return Ok(primera);
        }
        // Antes se agrega la de grupo.
        self.sta_libre_desde(primera.saturating_add(1))
    }

    /// Salió una baliza. Los firmware de wifi 6 y anteriores dejan al equipo la
    /// cuenta de un cambio de canal anunciado.
    pub fn aviso_baliza_enviada(&mut self, p: &Paq) {
        if self.siete() {
            return;
        }
        let d = &p.datos;
        // El aviso corto empieza por el estado; el largo, por la respuesta entera.
        let bien = if self.u.api(46) {
            en32(d, 0) & 0xff == 1
        } else if self.nuevo() {
            en16(d, 40) & 0xff == 1
        } else {
            en16(d, 36) & 0xff == 1
        };
        if !bien {
            return;
        }
        for i in 0..self.interfaces.len() {
            for e in 0..self.interfaces[i].enlaces.len() {
                let (interfaz, enlace) = (self.interfaces[i].i.id, self.interfaces[i].enlaces[e].datos.id);
                let Some(b) = &mut self.interfaces[i].enlaces[e].baliza else { continue };
                let Some(en) = b.cuenta_cambio else { continue };
                let Some(cuenta) = b.cola.get_mut(usize::from(en)) else {
                    b.cuenta_cambio = None;
                    continue;
                };
                if *cuenta > 1 {
                    *cuenta -= 1;
                    if let Err(f) = self.mandar_baliza(i, e) {
                        self.diario.avisar(format!("bajar la cuenta del cambio de canal: {}", f));
                    }
                } else {
                    b.cuenta_cambio = None;
                    self.evento(Evento::CuentaCumplida { interfaz, enlace });
                }
            }
        }
    }

    /// El firmware terminó la cuenta de un cambio de canal. Como estación, el
    /// servicio lleva la suya con lo que dijo el punto.
    pub fn aviso_cambio(&mut self, p: &Paq) {
        let id = en32(&p.datos, 0) as u8;
        let Some((i, e)) = self.de_enlace(id) else { return };
        if self.interfaces[i].i.modo != Modo::PuntoAcceso {
            return;
        }
        let (interfaz, enlace) = (self.interfaces[i].i.id, self.interfaces[i].enlaces[e].datos.id);
        if let Some(b) = &mut self.interfaces[i].enlaces[e].baliza
            && b.cuenta_cambio.take().is_some()
        {
            self.evento(Evento::CuentaCumplida { interfaz, enlace });
        }
    }
}
