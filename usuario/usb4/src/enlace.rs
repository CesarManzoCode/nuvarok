//! El enlace entre dos enrutadores: esperar a que suba, unir sus carriles,
//! hacerlo asimétrico y marcarlo como configurado.

use alloc::format;

use controlador::{Causa, Fallo, espera};

use crate::control::pasados_ms;
use crate::dominio::Dominio;
use crate::registros::{ad, carril, puerto, sacar, tipo};
use crate::topologia::{Ad, ancho};

/// Estados de un carril (los que significan que el enlace sirve van de 2 a 6).
const DESHABILITADO: u32 = 0;
const DESCONECTADO: u32 = 7;

impl Dominio {
    /// Espera a que el enlace de un carril suba, un segundo como mucho. Da
    /// `false` si no hay nada conectado; con `insistir` sigue esperando también
    /// entonces (al despertar tarda en volver).
    pub(crate) fn esperar_enlace(&mut self, a: Ad, insistir: bool) -> Result<bool, Fallo> {
        let r = self.de_carril(a, carril::CS_0 + 1)?;
        for _ in 0..10 {
            match self.ad1(a, r)? >> 26 & 0xF {
                DESHABILITADO => return Ok(false),
                DESCONECTADO if !insistir => return Ok(false),
                2..=6 => return Ok(true),
                _ => {}
            }
            espera::pausa_ms(100);
        }
        Ok(false)
    }

    /// Abre un puerto: hasta entonces no deja pasar pedidos a lo que está más allá.
    pub(crate) fn abrir_puerto(&mut self, a: Ad) -> Result<(), Fallo> {
        if !self.topo.enr(a.e)?.es_usb4() {
            return Ok(());
        }
        self.cambiar_ad(a, ad::CS_4, ad::CS_4_CERRADO, 0)
    }

    pub(crate) fn enlace_es_usb4(&mut self, a: Ad) -> bool {
        let Ok(r) = self.de_puerto(a, puerto::CS_18) else { return false };
        self.ad1(a, r).is_ok_and(|v| v & puerto::CS_18_TBT3 == 0)
    }

    /// Gigabits por segundo de cada carril.
    pub(crate) fn velocidad(&mut self, a: Ad) -> Result<u8, Fallo> {
        let r = self.de_carril(a, carril::CS_1)?;
        Ok(match self.ad1(a, r)? >> 16 & 0xF {
            2 => 40,
            4 => 20,
            _ => 10,
        })
    }

    /// 2, 3 o 4.
    pub(crate) fn generacion_enlace(&mut self, a: Ad) -> Result<u8, Fallo> {
        Ok(match self.velocidad(a)? {
            40 => 4,
            20 => 3,
            _ => 2,
        })
    }

    pub(crate) fn ancho(&mut self, a: Ad) -> Result<u8, Fallo> {
        let r = self.de_carril(a, carril::CS_1)?;
        Ok((self.ad1(a, r)? >> 20 & 0x3F) as u8)
    }

    pub(crate) fn admite_ancho(&mut self, a: Ad, cual: u8) -> bool {
        if cual & (ancho::ASIMETRICO_TX | ancho::ASIMETRICO_RX) != 0 {
            let asimetrico = self
                .de_puerto(a, puerto::CS_18)
                .and_then(|r| self.ad1(a, r))
                .is_ok_and(|v| v & puerto::CS_18_ASIMETRICO != 0);
            if !asimetrico || !self.generacion_enlace(a).is_ok_and(|g| g >= 4) {
                return false;
            }
        }
        self.de_carril(a, carril::CS_0)
            .and_then(|r| self.ad1(a, r))
            .is_ok_and(|v| (v >> 20 & 0x3F) as u8 & cual != 0)
    }

    /// Los dos lados de un enlace pueden ser asimétricos hacia ese sentido.
    pub(crate) fn enlace_asimetrico(&mut self, bajada: Ad) -> bool {
        let Some(otro) = self.topo.ad(bajada).remoto else { return false };
        let los_dos = ancho::ASIMETRICO_TX | ancho::ASIMETRICO_RX;
        self.admite_ancho(bajada, los_dos) && self.admite_ancho(otro, los_dos)
    }

    /// Pide un ancho para un carril. No espera a que cambie.
    pub(crate) fn pedir_ancho(&mut self, a: Ad, cual: u8) -> Result<(), Fallo> {
        let r = self.de_carril(a, carril::CS_1)?;
        let gen4 = self.generacion_enlace(a)? >= 4;
        let (campo, valor) = match cual {
            ancho::UNO if gen4 => return Err(Fallo::no_soportado("un enlace de 40 Gbit/s con un solo carril")),
            ancho::UNO => (carril::CS_1_ANCHO, carril::CS_1_ANCHO_UNO),
            ancho::DOS if !gen4 => (carril::CS_1_ANCHO, carril::CS_1_ANCHO_DOS),
            ancho::DOS => (carril::CS_1_ASIMETRIA, 0),
            ancho::ASIMETRICO_TX => (carril::CS_1_ASIMETRIA, carril::CS_1_ASIMETRIA_TX),
            ancho::ASIMETRICO_RX => (carril::CS_1_ASIMETRIA, carril::CS_1_ASIMETRIA_RX),
            _ => return Err(Fallo::nuevo(Causa::Argumento, "ese ancho de enlace no existe")),
        };
        self.cambiar_ad(a, r, campo, valor)
    }

    pub(crate) fn esperar_ancho(&mut self, a: Ad, cuales: u8, plazo_ms: u64) -> Result<(), Fallo> {
        let inicio = biblioteca::tiempo::monotonico();
        loop {
            match self.ancho(a) {
                Ok(v) if v & cuales != 0 => return Ok(()),
                // Mientras cambia, el puerto se cierra un momento.
                Err(f) if f.causa != Causa::Rechazado => return Err(f),
                _ => {}
            }
            if pasados_ms(inicio) >= plazo_ms {
                return Err(Fallo::plazo("el cambio de ancho del enlace"));
            }
            espera::pausa_ms(1);
        }
    }

    /// Une los dos carriles de un lado del enlace.
    pub(crate) fn unir_carriles(&mut self, a: Ad) -> Result<(), Fallo> {
        let otro = self.topo.pareja(a).ok_or_else(|| Fallo::no_soportado("unir los carriles de un puerto que tiene uno"))?;
        let mut uno = false;
        for x in [a, otro] {
            uno = self.ancho(x)? == ancho::UNO;
            if uno {
                if let Err(f) = self.pedir_ancho(x, ancho::DOS) {
                    let _ = self.pedir_ancho(a, ancho::UNO);
                    return Err(f);
                }
            }
        }
        // Lo inicia el lado de abajo, y no si ya venían unidos.
        if uno && !self.topo.es_subida(a) {
            let r = self.de_carril(a, carril::CS_1)?;
            if let Err(f) = self.cambiar_ad(a, r, 0, carril::CS_1_UNIR) {
                let _ = self.pedir_ancho(otro, ancho::UNO);
                let _ = self.pedir_ancho(a, ancho::UNO);
                return Err(f);
            }
        }
        self.topo.cambiar(a, |x| x.unido = true);
        self.topo.cambiar(otro, |x| x.unido = true);
        Ok(())
    }

    pub(crate) fn separar_carriles(&mut self, a: Ad) {
        let r = self.de_carril(a, carril::CS_1).and_then(|r| self.cambiar_ad(a, r, carril::CS_1_UNIR, 0));
        if let Err(f) = r {
            self.anotar(format!("al separar los carriles del adaptador {}: {}", a.p, f));
        }
        for x in [self.topo.pareja(a), Some(a)].into_iter().flatten() {
            if let Err(f) = self.pedir_ancho(x, ancho::UNO) {
                self.anotar(format!("al dejar en un carril el adaptador {}: {}", x.p, f));
            }
            self.topo.cambiar(x, |x| x.unido = false);
        }
    }

    /// Apaga o enciende un carril.
    pub(crate) fn encender_carril(&mut self, a: Ad, si: bool) -> Result<(), Fallo> {
        let r = self.de_carril(a, carril::CS_1)?;
        if si { self.cambiar_ad(a, r, carril::CS_1_APAGADO, 0) } else { self.cambiar_ad(a, r, 0, carril::CS_1_APAGADO) }
    }

    /// Vuelve a leer cuántos búferes hay: cambian con el ancho.
    pub(crate) fn releer_creditos(&mut self, a: Ad) -> Result<(), Fallo> {
        for x in [Some(a), self.topo.pareja(a)].into_iter().flatten() {
            let v = self.ad1(x, ad::CS_4)?;
            self.topo.cambiar(x, |x| {
                x.cs4 = v;
                x.creditos = (v >> 20 & 0x3FF) as u16;
            });
        }
        Ok(())
    }

    /// Velocidad y ancho del enlace por el que sube un enrutador.
    pub(crate) fn leer_enlace(&mut self, e: u32) -> Result<(), Fallo> {
        if self.topo.enr(e)?.ruta == 0 {
            return Ok(());
        }
        let sube = self.topo.subida(e);
        let (velocidad, ancho) = (self.velocidad(sube)?, self.ancho(sube)?);
        let x = self.topo.enr_mut(e)?;
        (x.velocidad, x.ancho) = (velocidad, ancho);
        Ok(())
    }

    /// Anota si los carriles ya venían unidos (los unió el firmware del equipo).
    pub(crate) fn iniciar_enlace(&mut self, e: u32) -> Result<(), Fallo> {
        let Some(bajada) = self.topo.bajada_hacia(e) else { return Ok(()) };
        let sube = self.topo.subida(e);
        let unido = self.topo.enr(e)?.ancho >= ancho::DOS;
        for a in [sube, bajada] {
            for x in [Some(a), self.topo.pareja(a)].into_iter().flatten() {
                self.topo.cambiar(x, |x| x.unido = unido);
            }
            self.releer_creditos(a)?;
        }
        if self.generacion_enlace(sube)? >= 4 {
            let x = self.topo.enr_mut(e)?;
            x.ancho_preferido = x.ancho;
        }
        Ok(())
    }

    fn unir_enlace(&mut self, e: u32, sube: Ad, bajada: Ad) -> Result<(), Fallo> {
        // El segundo carril tiene que llegar también al otro lado.
        let Some(segundo) = self.topo.pareja(sube) else { return Ok(()) };
        if self.topo.ad(segundo).remoto.is_none() {
            return Ok(());
        }
        let posible = if self.topo.enr(e)?.es_usb4() {
            let r = self.de_puerto(sube, puerto::CS_18)?;
            self.ad1(sube, r)? & puerto::CS_18_UNION != 0
        } else {
            self.lc_admite_union(sube)?
        };
        if !posible || !self.admite_ancho(sube, ancho::DOS) || !self.admite_ancho(bajada, ancho::DOS) {
            return Ok(());
        }
        if let Some(otro) = self.topo.pareja(bajada) {
            if !self.esperar_enlace(otro, false)? {
                return Err(Fallo::ausente("el segundo carril del enlace"));
            }
        }
        self.unir_carriles(sube)?;
        if let Err(f) = self.unir_carriles(bajada) {
            self.separar_carriles(sube);
            return Err(f);
        }
        self.esperar_ancho(bajada, ancho::DOS | ancho::ASIMETRICO_TX | ancho::ASIMETRICO_RX, 100)
    }

    /// Empieza el cambio de asimetría y espera a que termine.
    fn cambiar_asimetria(&mut self, a: Ad) -> Result<(), Fallo> {
        let r = self.de_puerto(a, puerto::CS_19)?;
        self.cambiar_ad(a, r, 0, puerto::CS_19_ASIMETRIA)?;
        self.esperar_ad(a, "el comienzo del cambio de asimetría", r, puerto::CS_19_ASIMETRIA, 0, 1000, 50)?;
        let r = self.de_puerto(a, puerto::CS_18)?;
        self.esperar_ad(a, "el cambio de asimetría", r, puerto::CS_18_CAMBIANDO, 0, 5000, 50).map(|_| ())
    }

    /// Cambia el ancho del enlace por el que sube `e`, con los dos lados. El
    /// ancho es el que ve `e`.
    pub(crate) fn poner_ancho(&mut self, e: u32, cual: u8) -> Result<(), Fallo> {
        let Some(bajada) = self.topo.bajada_hacia(e) else { return Ok(()) };
        let sube = self.topo.subida(e);
        let actual = self.topo.enr(e)?.ancho;
        let asimetrico = ancho::ASIMETRICO_TX | ancho::ASIMETRICO_RX;
        match cual {
            ancho::UNO => {
                if self.topo.ad(sube).unido {
                    if self.generacion_enlace(sube)? >= 4 {
                        return Err(Fallo::no_soportado("un enlace de 40 Gbit/s con un solo carril"));
                    }
                    self.separar_carriles(sube);
                    self.separar_carriles(bajada);
                    self.esperar_ancho(bajada, ancho::UNO, 100)?;
                }
            }
            ancho::DOS => {
                if actual & asimetrico != 0 {
                    self.pedir_ancho(sube, ancho::DOS)?;
                    self.pedir_ancho(bajada, ancho::DOS)?;
                    // Empieza el lado que deja de mandar por tres.
                    self.cambiar_asimetria(if actual == ancho::ASIMETRICO_TX { sube } else { bajada })?;
                    self.esperar_ancho(sube, ancho::DOS, 100)?;
                }
                self.unir_enlace(e, sube, bajada)?;
            }
            _ => {
                let (otro, empieza) = if cual == ancho::ASIMETRICO_TX {
                    (ancho::ASIMETRICO_RX, bajada)
                } else {
                    (ancho::ASIMETRICO_TX, sube)
                };
                self.pedir_ancho(sube, cual)?;
                self.pedir_ancho(bajada, otro)?;
                if actual != cual {
                    self.cambiar_asimetria(empieza)?;
                    self.esperar_ancho(sube, cual, 100)?;
                }
            }
        }
        self.releer_creditos(bajada)?;
        self.releer_creditos(sube)?;
        self.leer_enlace(e)
    }

    /// Marca los dos lados del enlace como configurados: sin eso no sobrevive a
    /// una suspensión.
    pub(crate) fn enlace_configurado(&mut self, e: u32, si: bool) -> Result<(), Fallo> {
        let Some(bajada) = self.topo.bajada_hacia(e) else { return Ok(()) };
        self.puerto_configurado(bajada, si)?;
        if self.topo.ido(e) { Ok(()) } else { self.puerto_configurado(self.topo.subida(e), si) }
    }

    fn puerto_configurado(&mut self, a: Ad, si: bool) -> Result<(), Fallo> {
        if !self.topo.enr(a.e)?.es_usb4() {
            return self.lc_configurado(a, si, false);
        }
        let r = self.de_puerto(a, puerto::CS_19)?;
        let bit = puerto::CS_19_CONFIGURADO;
        if si { self.cambiar_ad(a, r, 0, bit) } else { self.cambiar_ad(a, r, bit, 0) }
    }

    /// Marca un puerto como conectado a otro equipo.
    pub(crate) fn puerto_entre_equipos(&mut self, a: Ad, si: bool) -> Result<(), Fallo> {
        if !self.topo.enr(a.e)?.es_usb4() {
            return self.lc_configurado(a, si, true);
        }
        let r = self.de_puerto(a, puerto::CS_19)?;
        let bit = puerto::CS_19_ENTRE_EQUIPOS;
        if si { self.cambiar_ad(a, r, 0, bit) } else { self.cambiar_ad(a, r, bit, 0) }
    }

    /// Cambia los créditos sin control de flujo de un adaptador en `cuantos`.
    pub(crate) fn sumar_creditos(&mut self, a: Ad, cuantos: i32) -> Result<(), Fallo> {
        if cuantos == 0 || self.topo.ido(a.e) {
            return Ok(());
        }
        let x = self.topo.ad(a);
        // En USB4 solo se programan en los carriles.
        if self.topo.enr(a.e)?.es_usb4() && x.tipo != tipo::CARRIL {
            return Ok(());
        }
        let ahora = sacar(x.cs4, ad::CS_4_SIN_CONTROL) as i32;
        let nuevo = (ahora + cuantos).clamp(0, ad::CS_4_SIN_CONTROL as i32) as u32;
        let v = x.cs4 & !ad::CS_4_SIN_CONTROL | nuevo;
        self.topo.cambiar(a, |x| x.cs4 = v);
        self.escribir_ad(a, ad::CS_4, &[v])
    }
}
