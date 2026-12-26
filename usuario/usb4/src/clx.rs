//! Los estados de bajo consumo de un enlace: CL0s, CL1 y CL2.
//!
//! Solo se usan en el primer enlace de cada cadena, que es donde el ahorro llega
//! al procesador, y nunca con un túnel entre equipos encima: la red se frena.

use alloc::format;

use controlador::{Causa, Fallo};

use crate::dominio::Dominio;
use crate::registros::{carril, puerto};
use crate::topologia::{Ad, Modelo};
use crate::tuneles::Clase;

pub const CL0S: u8 = 1;
pub const CL1: u8 = 2;
pub const CL2: u8 = 4;

fn bits_admite(clx: u8) -> u32 {
    [(CL0S, carril::CS_0_CL0S), (CL1, carril::CS_0_CL1), (CL2, carril::CS_0_CL2)]
        .into_iter()
        .filter(|(c, _)| clx & c != 0)
        .fold(0, |v, (_, b)| v | b)
}

fn bits_poner(clx: u8) -> u32 {
    [(CL0S, carril::CS_1_CL0S), (CL1, carril::CS_1_CL1), (CL2, carril::CS_1_CL2)]
        .into_iter()
        .filter(|(c, _)| clx & c != 0)
        .fold(0, |v, (_, b)| v | b)
}

impl Dominio {
    fn enrutador_admite_clx(&self, e: u32) -> bool {
        // Los USB4 de Intel anteriores a Alder Lake dicen que sí y fallan.
        self.opciones.clx
            && self.topo.ver(e).is_some_and(|x| {
                !x.rarezas.sin_clx && x.modelo != Modelo::TigerLake && (x.es_usb4() || x.modelo == Modelo::TitanRidge)
            })
    }

    fn puerto_admite_clx(&mut self, a: Ad, clx: u8) -> bool {
        let x = self.topo.ad(a);
        if (!x.unido && x.pareja.is_some()) || x.equipo.is_some() {
            return false;
        }
        let admite = if self.topo.ver(a.e).is_some_and(|e| e.es_usb4()) {
            self.de_puerto(a, puerto::CS_18).and_then(|r| self.ad1(a, r)).is_ok_and(|v| v & puerto::CS_18_CLX != 0)
        } else {
            self.lc_admite_clx(a).unwrap_or(false)
        };
        admite && self.de_carril(a, carril::CS_0).and_then(|r| self.ad1(a, r)).is_ok_and(|v| v & bits_admite(clx) != 0)
    }

    fn clx_puesto(&mut self, a: Ad) -> u8 {
        if !self.puerto_admite_clx(a, CL0S | CL1 | CL2) {
            return 0;
        }
        let v = self.de_carril(a, carril::CS_1).and_then(|r| self.ad1(a, r)).unwrap_or(0);
        [CL0S, CL1, CL2].into_iter().filter(|c| v & bits_poner(*c) != 0).fold(0, |t, c| t | c)
    }

    /// Lee cuáles dejó encendidos el firmware del equipo.
    pub(crate) fn iniciar_clx(&mut self, e: u32) {
        if self.firmware.is_some() || !self.enrutador_admite_clx(e) {
            return;
        }
        let Some(bajada) = self.topo.bajada_hacia(e) else { return };
        let (arriba, abajo) = (self.clx_puesto(self.topo.subida(e)), self.clx_puesto(bajada));
        if arriba != abajo {
            self.anotar(format!("los dos lados del enlace de {} tienen distintos estados CL ({:#x} y {:#x})", e, arriba, abajo));
        }
        if let Ok(x) = self.topo.enr_mut(e) {
            x.clx = arriba;
        }
    }

    fn poner_clx(&mut self, e: u32, clx: u8) -> Result<(), Fallo> {
        let Some(bajada) = self.topo.bajada_hacia(e) else { return Ok(()) };
        if self.topo.enr(e)?.clx == clx || !self.enrutador_admite_clx(e) || !self.enrutador_admite_clx(bajada.e) {
            return Ok(());
        }
        let v2 = |d: &Dominio, e: u32| d.topo.ver(e).is_some_and(|x| x.usb4 >= 2);
        if clx & CL2 != 0 && !(v2(self, e) && v2(self, bajada.e)) {
            return Err(Fallo::no_soportado("CL2 en un enlace anterior a USB4 v2"));
        }
        let sube = self.topo.subida(e);
        // El de abajo es el secundario: propone dormir y el de arriba decide.
        let r = self.de_carril(sube, carril::CS_1)?;
        self.cambiar_ad(sube, r, 0, carril::CS_1_SECUNDARIO)?;
        let r = self.de_carril(bajada, carril::CS_1)?;
        self.cambiar_ad(bajada, r, carril::CS_1_SECUNDARIO, 0)?;
        if !self.puerto_admite_clx(sube, clx) || !self.puerto_admite_clx(bajada, clx) {
            return Err(Fallo::no_soportado("estos estados CL en el enlace"));
        }
        let hecho = self
            .clx_carril(sube, clx, true)
            .and_then(|()| self.clx_carril(bajada, clx, true))
            .and_then(|()| self.clx_sin_objeciones(e));
        if let Err(f) = hecho {
            let _ = self.clx_carril(sube, clx, false);
            let _ = self.clx_carril(bajada, clx, false);
            return Err(f);
        }
        self.topo.enr_mut(e)?.clx |= clx;
        Ok(())
    }

    fn clx_carril(&mut self, a: Ad, clx: u8, si: bool) -> Result<(), Fallo> {
        let r = self.de_carril(a, carril::CS_1)?;
        let bits = bits_poner(clx);
        if si { self.cambiar_ad(a, r, 0, bits) } else { self.cambiar_ad(a, r, bits, 0) }
    }

    /// En Titan Ridge el puerto que no es de subida no puede impedir que el
    /// enlace duerma.
    fn clx_sin_objeciones(&mut self, e: u32) -> Result<(), Fallo> {
        let x = self.topo.enr(e)?;
        if x.modelo != Modelo::TitanRidge || x.cap_bajo_consumo == 0 {
            return Ok(());
        }
        const PUERTO_A: u32 = 0b11 << 1;
        const PUERTO_B: u32 = 0b11 << 3;
        let (desde, tapar, abrir) = if x.subida == 1 { (0x1, PUERTO_B, PUERTO_A) } else { (0x3, PUERTO_A, PUERTO_B) };
        let r = x.cap_bajo_consumo + desde;
        for n in 0..2 {
            self.cambiar_enr(e, r + n, abrir, tapar)?;
        }
        Ok(())
    }

    /// Enciende los estados CL del primer enlace de la cadena de `e`.
    pub(crate) fn encender_clx(&mut self, e: u32) {
        let mut n = e;
        while self.topo.ver(n).is_some_and(|x| x.profundidad > 1) {
            match self.topo.padre(n) {
                Some(p) => n = p,
                None => return,
            }
        }
        if self.topo.ver(n).is_none_or(|x| x.profundidad != 1) {
            return;
        }
        let sube = self.topo.subida(n);
        if self.tuneles.values().any(|t| t.clase == Clase::Equipos && t.pasa_por(sube)) {
            return;
        }
        let r = match self.poner_clx(n, CL0S | CL1 | CL2) {
            Err(f) if f.causa == Causa::NoSoportado => self.poner_clx(n, CL0S | CL1),
            r => r,
        };
        match r {
            Err(f) if f.causa != Causa::NoSoportado => self.anotar(format!("sin estados CL en el enlace de {}: {}", n, f)),
            _ => {}
        }
    }

    /// Apaga los de un enlace. Dice si había alguno.
    pub(crate) fn apagar_clx(&mut self, e: u32) -> Result<bool, Fallo> {
        let Ok(x) = self.topo.enr(e) else { return Ok(false) };
        let clx = x.clx;
        if clx == 0 {
            return Ok(false);
        }
        if x.ido {
            return Ok(true);
        }
        if let Some(bajada) = self.topo.bajada_hacia(e) {
            self.clx_carril(self.topo.subida(e), clx, false)?;
            self.clx_carril(bajada, clx, false)?;
        }
        self.topo.enr_mut(e)?.clx = 0;
        Ok(true)
    }

    /// Los apaga desde `e` hasta el equipo. Dice si había alguno.
    pub(crate) fn apagar_clx_hasta_raiz(&mut self, e: u32) -> bool {
        let mut habia = false;
        let mut n = Some(e);
        while let Some(x) = n {
            match self.apagar_clx(x) {
                Ok(h) => habia |= h,
                Err(f) => self.anotar(format!("no se pudieron apagar los estados CL de {}: {}", x, f)),
            }
            n = self.topo.padre(x);
        }
        habia
    }
}
