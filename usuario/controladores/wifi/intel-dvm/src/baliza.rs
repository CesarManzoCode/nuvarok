//! El punto de acceso propio: la baliza, su TIM y las cuentas para cambiar de
//! canal. El firmware la transmite solo.

use alloc::format;
use alloc::vec::Vec;

use controlador::Fallo;
use controlador::fallo::Causa;
use controlador::familias::wifi::{Baliza, Evento, Modo};
use intel_wifi::tasas::{Escrita, al_chip};
use intel_wifi::{Arma, Paq, en16};

use crate::chip::{Chip, PAN};
use crate::envio::{OrdenTx, mas_baja};
use crate::estaciones::DIFUSION;

/// Donde empiezan los elementos: tras la cabecera, la marca de tiempo, el intervalo
/// y las capacidades.
const ELEMENTOS: usize = 36;
const TIM: u8 = 5;
const LARGO_MAX: usize = 1800;
/// Con la tasa que se dice, numerada y con la hora de la red.
const BANDERAS: u32 = 1 << 13 | 1 << 16;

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
    /// Pone, cambia o quita (`None`) la baliza. Ponerla empieza el punto de acceso.
    pub fn poner_baliza(&mut self, interfaz: u8, b: Option<&Baliza>) -> Result<(), Fallo> {
        let r = self.red(interfaz)?;
        if self.redes[r].modo() != Some(Modo::PuntoAcceso) {
            return Err(Fallo::nuevo(Causa::Argumento, format!("la interfaz {} no es un punto de acceso", interfaz)));
        }
        let Some(b) = b else {
            if self.redes[r].baliza.take().is_none() {
                return Ok(());
            }
            self.redes[r].tim.clear();
            return self.comprometer(r, false);
        };
        if b.cabeza.len() < ELEMENTOS {
            return Err(Fallo::nuevo(Causa::Argumento, format!("la baliza trae {} bytes antes del TIM", b.cabeza.len())));
        }
        if self.redes[r].contexto.is_none() {
            return Err(Fallo::nuevo(Causa::Argumento, "el punto de acceso no tiene canal"));
        }
        let antes = self.redes[r].baliza.replace(b.clone());
        // El paso entre balizas y el DTIM solo se cambian tomando otra vez la red.
        let igual = antes.as_ref().is_some_and(|a| a.intervalo == b.intervalo && a.dtim == b.dtim);
        if igual {
            return self.mandar_baliza(r);
        }
        let hecho = self.comprometer(r, antes.is_some());
        if hecho.is_err() && antes.is_none() {
            self.redes[r].baliza = None;
        }
        hecho
    }

    /// Hay (o ya no) tramas guardadas para `aid`; 0 son las de grupo.
    pub fn marcar_tim(&mut self, interfaz: u8, aid: u16, hay: bool) -> Result<(), Fallo> {
        let r = self.red(interfaz)?;
        let red = &mut self.redes[r];
        if red.baliza.is_none() || red.tim.contains(&aid) == hay {
            return Ok(());
        }
        if hay {
            red.tim.push(aid);
        } else {
            red.tim.retain(|a| *a != aid);
        }
        self.mandar_baliza(r)
    }

    /// `TX_BEACON`.
    pub fn mandar_baliza(&mut self, r: usize) -> Result<(), Fallo> {
        let red = &self.redes[r];
        let Some(b) = &red.baliza else { return Ok(()) };
        let banda = self.canal_de(r).map_or(self.banda(), |c| c.banda);
        let mut t = b.cabeza.clone();
        let en_tim = t.len();
        let mapa = tim(b.dtim, &red.tim);
        t.extend_from_slice(&mapa);
        t.extend_from_slice(&b.cola);
        if t.len() > LARGO_MAX {
            return Err(Fallo::nuevo(Causa::Argumento, format!("la baliza mide {} bytes", t.len())));
        }
        let tasa = mas_baja(banda, red.datos.as_ref().map_or(0, |d| d.tasas_basicas));
        let orden = OrdenTx {
            largo: t.len() as u16,
            banderas: BANDERAS,
            tasa: al_chip(&tasa, self.antena(banda), false, Escrita::V1),
            sta: DIFUSION[r],
            clave: None,
            rts: 0,
            datos: 0,
            tid: 0,
            espera: 0,
        };
        let mut a = Arma::nueva();
        orden.escribir(&mut a);
        a.h(en_tim as u16).b(mapa[1]).b(0).bytes(&t);
        self.orden(0x91, &a).map_err(|f| f.en("poner la baliza"))?;
        self.alternar();
        Ok(())
    }

    /// Salió una baliza: con cada una baja la cuenta de un cambio de canal anunciado.
    pub fn aviso_baliza_enviada(&mut self, p: &Paq) {
        if !matches!(en16(&p.datos, 36) & 0xff, 1 | 2) {
            return;
        }
        let (interfaz, enlace) = (self.redes[PAN].id(), self.redes[PAN].enlace());
        let Some(b) = &mut self.redes[PAN].baliza else { return };
        let Some(en) = b.cuenta_cambio else { return };
        match b.cola.get_mut(usize::from(en)) {
            Some(cuenta) if *cuenta > 1 => {
                *cuenta -= 1;
                if let Err(f) = self.mandar_baliza(PAN) {
                    self.diario.avisar(format!("bajar la cuenta del cambio de canal: {}", f));
                }
            }
            hay => {
                let cumplida = hay.is_some();
                b.cuenta_cambio = None;
                if cumplida {
                    self.evento(Evento::CuentaCumplida { interfaz, enlace });
                }
            }
        }
    }
}
