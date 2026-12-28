//! El punto de acceso: las dos plantillas de baliza que el chip manda solo, su
//! TIM y el cambio de canal anunciado.

use alloc::format;
use alloc::vec::Vec;

use biblioteca::tiempo::monotonico;
use controlador::Fallo;
use controlador::familias::wifi::{Baliza, Canal, Evento, Modo, Novedades, TASAS_LEGADAS};

use crate::broadcom::Broadcom;
use crate::d11::*;
use crate::trama;

/// Órdenes de `MACCMD`: la plantilla 0 o la 1 están listas para salir.
const BALIZA_0_LISTA: u32 = 0x0000_0001;
const BALIZA_1_LISTA: u32 = 0x0000_0002;
/// Lo que cabe en una plantilla, sin los seis bytes del PLCP.
const BALIZA_MAS_LARGA: usize = 0x200 - 6;
const AID_MAXIMO: u16 = 2007;
/// El mapa de bits entero del TIM.
const BYTES_TIM: usize = 251;
/// Del control de la capa física de la baliza: preámbulo corto, antena y
/// modulación.
const FISICA_PREAMBULO_CORTO: u16 = 0x0010;
const FISICA_ANTENA: u16 = 0x03C0;
const FISICA_MODULACION: u16 = 0x0003;
const FISICA_ANTENA_AUTO: u16 = 0x00C0;
const FISICA_OFDM: u16 = 0x0001;

pub struct Punto {
    baliza: Option<Baliza>,
    tim: [u8; BYTES_TIM],
    /// Hay tramas de grupo esperando a la DTIM.
    grupo: bool,
    cargada: [bool; 2],
    /// Todavía no se le dio ninguna baliza al chip.
    virgen: bool,
}

impl Punto {
    pub fn nuevo() -> Punto {
        Punto { baliza: None, tim: [0; BYTES_TIM], grupo: false, cargada: [false; 2], virgen: true }
    }

    pub fn de_interfaz(&self, id: u8) -> bool {
        self.baliza.as_ref().is_some_and(|b| b.interfaz == id)
    }

    /// Anota en el TIM si hay tramas guardadas para `aid` (0: las de grupo).
    pub fn marcar(&mut self, aid: u16, hay: bool) -> Result<(), Fallo> {
        if aid == 0 {
            self.grupo_pendiente(hay);
            return Ok(());
        }
        if aid > AID_MAXIMO {
            return Err(Fallo::protocolo(format!("un identificador de asociación {aid}")));
        }
        let Some(byte) = self.tim.get_mut(usize::from(aid / 8)) else { return Ok(()) };
        let bit = 1u8 << (aid % 8);
        let nuevo = if hay { *byte | bit } else { *byte & !bit };
        if nuevo != *byte {
            *byte = nuevo;
            self.cargada = [false; 2];
        }
        Ok(())
    }

    /// Contesta `true` si hay que volver a cargar las plantillas.
    pub fn grupo_pendiente(&mut self, hay: bool) -> bool {
        if self.grupo == hay || self.baliza.is_none() {
            return false;
        }
        self.grupo = hay;
        self.cargada = [false; 2];
        true
    }

    /// El elemento TIM con la parte del mapa que no está vacía.
    fn elemento_tim(&self, dtim: u8) -> Vec<u8> {
        let primero = self.tim.iter().position(|b| *b != 0).map_or(0, |i| i & !1);
        let ultimo = self.tim.iter().rposition(|b| *b != 0).unwrap_or(0).max(primero);
        let mapa = self.tim.get(primero..=ultimo).unwrap_or(&[0]);
        // La cuenta de la DTIM la va poniendo el microcódigo.
        let mut e = alloc::vec![5, (mapa.len() + 3) as u8, 0, dtim.max(1), primero as u8 | u8::from(self.grupo)];
        e.extend_from_slice(mapa);
        e
    }
}

/// Un cambio de canal que la baliza anuncia.
pub struct CambioDeCanal {
    interfaz: u8,
    enlace: u8,
    canal: Canal,
    cuenta: u8,
    callar: bool,
    /// Por si el chip no avisa de los TBTT.
    pub plazo_ns: i64,
}

impl Broadcom {
    pub fn poner_baliza(&mut self, interfaz: u8, b: &Baliza) -> Result<(), Fallo> {
        if self.marcha.is_none() {
            return Err(Fallo::protocolo("poner una baliza con la radio apagada"));
        }
        if !self.interfaces.iter().any(|i| i.id == interfaz && i.modo == Modo::PuntoAcceso) {
            return Err(Fallo::protocolo("una baliza para una interfaz que no es punto de acceso"));
        }
        if b.cabeza.len() < 24 || b.cabeza.len() + b.cola.len() > BALIZA_MAS_LARGA {
            return Err(Fallo::no_soportado(&format!(
                "una baliza de {} bytes: en la plantilla caben {BALIZA_MAS_LARGA}",
                b.cabeza.len() + b.cola.len()
            )));
        }
        self.punto.baliza = Some(b.clone());
        self.punto.cargada = [false; 2];
        if b.intervalo != 0 {
            self.d.poner_intervalo(b.intervalo);
        }
        self.manejar_baliza();
        Ok(())
    }

    pub fn quitar_baliza(&mut self) {
        self.punto = Punto::nuevo();
        self.cambio = None;
        if let Some(m) = self.marcha.as_mut() {
            m.mascara &= !irq::BALIZA;
            self.d.w32(MASCARA_IRQ, m.mascara);
        }
    }

    /// Pone la baliza nueva en la plantilla que el chip no esté usando.
    pub fn manejar_baliza(&mut self) {
        if self.punto.baliza.is_none() || self.marcha.is_none() {
            return;
        }
        let orden = self.d.r32(MACCMD);
        let (lista0, lista1) = (orden & BALIZA_0_LISTA != 0, orden & BALIZA_1_LISTA != 0);
        if lista0 && lista1 {
            // Las dos están en uso: el chip avisará cuando suelte una.
            self.pedir_aviso_de_baliza(true);
            return;
        }
        if self.punto.virgen {
            self.punto.virgen = false;
            self.cargar(0);
            self.cargar(1);
            let v = self.d.r32(MACCMD);
            self.d.w32(MACCMD, v | BALIZA_0_LISTA);
        } else {
            let (n, lista) = if !lista0 { (0, BALIZA_0_LISTA) } else { (1, BALIZA_1_LISTA) };
            self.cargar(n);
            let v = self.d.r32(MACCMD);
            self.d.w32(MACCMD, v | lista);
        }
        // Mientras quede una plantilla con lo viejo se pide el aviso.
        let falta = self.punto.cargada.contains(&false);
        self.pedir_aviso_de_baliza(falta);
    }

    fn pedir_aviso_de_baliza(&mut self, si: bool) {
        let Some(m) = self.marcha.as_mut() else { return };
        let mascara = if si { m.mascara | irq::BALIZA } else { m.mascara & !irq::BALIZA };
        if mascara != m.mascara {
            m.mascara = mascara;
            self.d.w32(MASCARA_IRQ, mascara);
        }
    }

    /// La tasa de la baliza: la básica más baja de la red.
    fn tasa_de_baliza(&self, interfaz: u8) -> u16 {
        let basicas = self.enlaces.iter().find(|x| x.0 == interfaz).map_or(0, |x| x.1.tasas_basicas);
        TASAS_LEGADAS.iter().enumerate().find(|(i, _)| basicas & (1 << i) != 0).map_or(10, |x| *x.1)
    }

    fn cargar(&mut self, n: usize) {
        if self.punto.cargada.get(n).copied().unwrap_or(true) {
            return;
        }
        let Some(b) = &self.punto.baliza else { return };
        let tim = self.punto.elemento_tim(b.dtim);
        let posicion_tim = 6 + b.cabeza.len();
        let mut t = b.cabeza.clone();
        t.extend_from_slice(&tim);
        t.extend_from_slice(&b.cola);
        t.truncate(BALIZA_MAS_LARGA);
        let dtim = b.dtim;
        let tasa = self.tasa_de_baliza(b.interfaz);
        let (plantilla, largo_en) = if n == 0 {
            (shm::PLANTILLA_BALIZA_0, shm::LARGO_BALIZA_0)
        } else {
            (shm::PLANTILLA_BALIZA_1, shm::LARGO_BALIZA_1)
        };
        let d = &self.d;
        // El PLCP cuenta también los cuatro bytes de comprobación.
        let p = trama::plcp(t.len() + 4, tasa);
        d.plantilla(plantilla, u32::from_le_bytes([p[0], p[1], p[2], p[3]]));
        // Los dos bytes que faltan del PLCP quedan en blanco.
        let byte = |i: usize| u32::from(t.get(i).copied().unwrap_or(0));
        d.plantilla(plantilla + 4, byte(0) << 16 | byte(1) << 24);
        let mut i = 2;
        while i < t.len() {
            let v = byte(i) | byte(i + 1) << 8 | byte(i + 2) << 16 | byte(i + 3) << 24;
            d.plantilla(plantilla + 8 + (i - 2) as u16, v);
            i += 4;
        }
        d.escribir_compartida(largo_en, (t.len() + 6) as u16);

        let mut control = d.leer_compartida(shm::FISICA_BALIZA);
        control &= !(FISICA_PREAMBULO_CORTO | FISICA_ANTENA | FISICA_MODULACION);
        control |= FISICA_ANTENA_AUTO;
        if trama::es_ofdm(tasa) {
            control |= FISICA_OFDM;
        }
        d.escribir_compartida(shm::FISICA_BALIZA, control);
        d.escribir_compartida(shm::POSICION_TIM, posicion_tim as u16);
        d.escribir_compartida(shm::DTIM, u16::from(dtim.max(1)));
        if let Some(c) = self.punto.cargada.get_mut(n) {
            *c = true;
        }
    }

    pub fn preparar_cambio(&mut self, interfaz: u8, enlace: u8, canal: &Canal, cuenta: u8, callar: bool) {
        let intervalo = self.enlaces.iter().find(|x| x.0 == interfaz).map_or(100, |x| x.1.intervalo.max(1));
        // Un intervalo de baliza son `intervalo` veces 1024 µs.
        let espera = i64::from(intervalo) * 1_024_000 * (i64::from(cuenta) + 2);
        self.cambio = Some(CambioDeCanal {
            interfaz,
            enlace,
            canal: *canal,
            cuenta,
            callar,
            plazo_ns: monotonico().saturating_add(espera),
        });
        if callar && let Some(m) = &self.marcha {
            m.transporte.suspender_envio(&self.d, true);
        }
        if cuenta == 0 {
            // Se cambia en la revisión o en el próximo TBTT.
            if let Some(c) = &mut self.cambio {
                c.plazo_ns = monotonico();
            }
        }
    }

    /// Pasó el momento de una baliza.
    pub fn paso_tbtt(&mut self, n: &mut Novedades) {
        if let Some(c) = &mut self.cambio {
            c.cuenta = c.cuenta.saturating_sub(1);
            let quedan = c.cuenta;
            if quedan == 0 {
                self.cumplir_cambio(n);
            } else if let Some(b) = &mut self.punto.baliza
                && let Some(en) = b.cuenta_cambio
                && let Some(byte) = b.cola.get_mut(usize::from(en))
            {
                // La siguiente baliza anuncia una menos.
                *byte = quedan;
                self.punto.cargada = [false; 2];
            }
        }
        self.manejar_baliza();
    }

    pub fn cumplir_cambio(&mut self, n: &mut Novedades) {
        let Some(c) = self.cambio.take() else { return };
        let canal = c.canal.numero();
        if let Some(m) = self.marcha.as_mut() {
            if let Err(f) = m.fisica.sintonizar(&self.d, canal) {
                self.diario.avisar(format!("no se pudo cambiar al canal {canal}: {f}"));
            }
            if c.callar {
                m.transporte.suspender_envio(&self.d, false);
            }
        }
        self.mudar_contextos(&c.canal);
        n.eventos.push(Evento::CuentaCumplida { interfaz: c.interfaz, enlace: c.enlace });
    }
}
