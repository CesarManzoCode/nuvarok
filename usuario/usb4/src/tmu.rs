//! La unidad de tiempo (TMU): mantiene el mismo reloj en todos los enrutadores,
//! que DisplayPort y USB isócrono necesitan para salir al ritmo con que
//! entraron.
//!
//! La precisión se paga en energía: con mucha, el enlace no baja a CL1 ni CL2.
//! Por eso se usa la menor que sirve y se sube cuando hay un túnel DisplayPort.

use alloc::format;

use controlador::{Causa, Fallo, espera};

use crate::dominio::Dominio;
use crate::registros::{poner, tmu};
use crate::topologia::{Ad, Modelo};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ModoTmu {
    #[default]
    Apagado,
    /// Poca precisión en un sentido: la que deja dormir al enlace.
    Bajo,
    AltoUnSentido,
    AltoDosSentidos,
    /// La de USB4 v2: mediana, un sentido y ahorro.
    Mejorado,
}

struct Parametros {
    ventana: u32,
    promedio: u32,
    delta: u32,
    plazo: u32,
    umbral: u32,
    repetir: u32,
    sentido: u32,
}

impl ModoTmu {
    /// Microsegundos entre paquetes de tiempo.
    const fn intervalo(self) -> u32 {
        match self {
            ModoTmu::Apagado => 0,
            ModoTmu::Bajo => 1000,
            _ => 16,
        }
    }

    const fn parametros(self) -> Parametros {
        let (ventana, promedio) = match self {
            ModoTmu::Apagado => (0, 0),
            ModoTmu::Bajo => (30, 4),
            ModoTmu::Mejorado => (800, 4),
            _ => (800, 8),
        };
        let (plazo, umbral, repetir, sentido) = match self {
            ModoTmu::Mejorado => (3125, 25, 128, 255),
            _ => (0, 0, 0, 0),
        };
        Parametros { ventana, promedio, delta: 0, plazo, umbral, repetir, sentido }
    }

    fn un_sentido(self) -> bool {
        matches!(self, ModoTmu::Bajo | ModoTmu::AltoUnSentido)
    }

    pub const fn nombre(self) -> &'static str {
        match self {
            ModoTmu::Apagado => "apagada",
            ModoTmu::Bajo => "baja precisión, un sentido",
            ModoTmu::AltoUnSentido => "alta precisión, un sentido",
            ModoTmu::AltoDosSentidos => "alta precisión, dos sentidos",
            ModoTmu::Mejorado => "mejorada, un sentido",
        }
    }
}

impl Dominio {
    fn tmu_de(&self, e: u32, desde: u32) -> Result<u32, Fallo> {
        match self.topo.enr(e)?.cap_tmu {
            0 => Err(Fallo::no_soportado("un enrutador sin unidad de tiempo")),
            cap => Ok(cap + desde),
        }
    }

    fn tmu_v2(&self, e: u32) -> bool {
        self.topo.ver(e).is_some_and(|x| x.usb4 > 1)
    }

    /// Lee en qué modo está: pudo dejarlo puesto el firmware del equipo.
    pub(crate) fn iniciar_tmu(&mut self, e: u32) -> Result<(), Fallo> {
        if self.firmware.is_some() || self.topo.enr(e)?.cap_tmu == 0 {
            return Ok(());
        }
        let r = self.tmu_de(e, tmu::CS_0)?;
        let unidireccional = self.enr1(e, r)? & tmu::CS_0_UNIDIRECCIONAL != 0;
        let intervalo = self.enr1(e, r + tmu::CS_3)? >> 16;
        let raiz = self.topo.ruta(e) == 0;
        let sube = self.topo.subida(e);
        let modo = if !raiz && self.tmu_v2(e) && self.tmu_ad_bit(sube, tmu::AD_8, tmu::AD_8_MEJORADO) {
            ModoTmu::Mejorado
        } else if !raiz && unidireccional && self.tmu_ad_bit(sube, tmu::AD_3, tmu::AD_3_UNIDIRECCIONAL) {
            match intervalo {
                1000 => ModoTmu::Bajo,
                16 => ModoTmu::AltoUnSentido,
                _ => ModoTmu::Apagado,
            }
        } else if intervalo != 0 {
            ModoTmu::AltoDosSentidos
        } else {
            ModoTmu::Apagado
        };
        let x = self.topo.enr_mut(e)?;
        (x.tmu, x.tmu_pedido, x.tmu_unidireccional) = (modo, modo, unidireccional);
        Ok(())
    }

    fn tmu_ad_bit(&mut self, a: Ad, desde: u32, bit: u32) -> bool {
        self.de_tiempo(a, desde).and_then(|r| self.ad1(a, r)).is_ok_and(|v| v & bit != 0)
    }

    fn tmu_ad(&mut self, a: Ad, desde: u32, quitar: u32, poner: u32) -> Result<(), Fallo> {
        let r = self.de_tiempo(a, desde)?;
        self.cambiar_ad(a, r, quitar, poner)
    }

    fn tmu_sentido(&mut self, a: Ad, uno: bool) -> Result<(), Fallo> {
        if !self.topo.enr(a.e)?.tmu_unidireccional {
            return Ok(());
        }
        self.tmu_ad(a, tmu::AD_3, tmu::AD_3_UNIDIRECCIONAL, if uno { tmu::AD_3_UNIDIRECCIONAL } else { 0 })
    }

    fn tmu_sincronia(&mut self, a: Ad, si: bool) -> Result<(), Fallo> {
        self.tmu_ad(a, tmu::AD_6, tmu::AD_6_SIN_SINCRONIA, if si { 0 } else { tmu::AD_6_SIN_SINCRONIA })
    }

    fn tmu_intervalo(&mut self, e: u32, us: u32) -> Result<(), Fallo> {
        let r = self.tmu_de(e, tmu::CS_3)?;
        self.cambiar_enr(e, r, tmu::CS_3_INTERVALO, us << 16)
    }

    /// Avisa al enrutador que su hora va a saltar, o que ya no.
    fn tmu_interrumpir(&mut self, e: u32, si: bool) -> Result<(), Fallo> {
        let x = self.topo.enr(e)?;
        let (r, bit) = if x.es_usb4() {
            (self.tmu_de(e, tmu::CS_0)?, tmu::CS_0_INTERRUMPIDO)
        } else if x.cap_tiempo != 0 {
            (x.cap_tiempo + tmu::PROPIA_26, tmu::PROPIA_26_INTERRUMPIDO)
        } else {
            return Err(Fallo::no_soportado("un enrutador sin capacidad de tiempo"));
        };
        self.cambiar_enr(e, r, bit, if si { bit } else { 0 })
    }

    fn tmu_parametros(&mut self, e: u32, modo: ModoTmu) -> Result<(), Fallo> {
        let p = modo.parametros();
        let r = self.tmu_de(e, 0)?;
        self.cambiar_enr(e, r + tmu::CS_0, tmu::CS_0_VENTANA, p.ventana << 16)?;
        let promedios = p.promedio | p.promedio << 6 | p.promedio << 12 | p.promedio << 18;
        self.cambiar_enr(e, r + tmu::CS_15, 0x00FF_FFFF, promedios)?;
        if self.tmu_v2(e) {
            self.cambiar_enr(e, r + tmu::CS_18, tmu::CS_18_DELTA, p.delta << 16)?;
        }
        Ok(())
    }

    /// El modo mejorado de un adaptador, con su intervalo. En los que no son v2
    /// no hay nada que hacer.
    fn tmu_mejorado(&mut self, a: Ad, modo: ModoTmu) -> Result<(), Fallo> {
        if !self.tmu_v2(a.e) {
            return Ok(());
        }
        let encender = modo == ModoTmu::Mejorado;
        if encender {
            let p = modo.parametros();
            let v = p.plazo & tmu::AD_8_PLAZO | p.umbral << 16;
            self.tmu_ad(a, tmu::AD_8, tmu::AD_8_PLAZO | tmu::AD_8_UMBRAL, v)?;
            self.tmu_ad(a, tmu::AD_9, tmu::AD_9_REPETIR | tmu::AD_9_SENTIDO, p.repetir | p.sentido << 8)?;
        }
        self.tmu_ad(a, tmu::AD_9, tmu::AD_9_INTERVALO, modo.intervalo() << 16)?;
        self.tmu_ad(a, tmu::AD_8, tmu::AD_8_MEJORADO, if encender { tmu::AD_8_MEJORADO } else { 0 })
    }

    /// Pasa la hora del enrutador del equipo a uno recién conectado, para que
    /// empiece ya cerca.
    pub(crate) fn tmu_dar_hora(&mut self, e: u32) -> Result<(), Fallo> {
        let x = self.topo.enr(e)?;
        if x.ruta == 0 || !x.es_usb4() {
            return Ok(());
        }
        let Some(raiz) = self.topo.raiz else { return Ok(()) };
        let Ok(de) = self.tmu_de(raiz, tmu::CS_1) else { return Ok(()) };
        let mut hora = [0; 3];
        self.leer_enr(raiz, de, &mut hora)?;
        // Los nanosegundos ocupan 64 bits repartidos en tres palabras; lo de más
        // abajo es la fracción.
        let ns = u64::from(hora[2] & 0xFFFF) << 48 | u64::from(hora[1]) << 16 | u64::from(hora[0] >> 16);
        let r = self.tmu_de(e, 0)?;
        self.tmu_interrumpir(e, true)?;
        let dada = self.tmu_escribir_hora(e, r, ns);
        self.tmu_interrumpir(e, false)?;
        dada
    }

    fn tmu_escribir_hora(&mut self, e: u32, r: u32, ns: u64) -> Result<(), Fallo> {
        self.escribir_enr(e, r + tmu::CS_22, &[ns as u32, (ns >> 32) as u32])?;
        // Una hora de destino imposible de alcanzar hace el salto de una vez; el
        // enrutador la pone en cero al terminar.
        self.escribir_enr(e, r + tmu::CS_24, &[1, u32::MAX])?;
        self.escribir_enr(e, r + tmu::CS_25, &[0])?;
        for _ in 0..100 {
            espera::pausa_us(5);
            let mut v = [0; 2];
            self.leer_enr(e, r + tmu::CS_24, &mut v)?;
            if v == [0, 0] {
                return Ok(());
            }
        }
        Err(Fallo::plazo("el enrutador al tomar la hora"))
    }

    /// Dice qué modo se quiere; lo pone `encender_tmu`.
    pub(crate) fn pedir_tmu(&mut self, e: u32, modo: ModoTmu) -> Result<(), Fallo> {
        let x = self.topo.enr(e)?;
        let sirve = match modo {
            ModoTmu::Bajo | ModoTmu::AltoUnSentido => x.tmu_unidireccional,
            ModoTmu::Mejorado => self.tmu_v2(e) && x.padre.is_some_and(|p| self.tmu_v2(p)),
            _ => true,
        };
        if !sirve {
            return Err(Fallo::no_soportado(&format!("la unidad de tiempo en modo «{}»", modo.nombre())));
        }
        self.topo.enr_mut(e)?.tmu_pedido = modo;
        Ok(())
    }

    pub(crate) fn encender_tmu(&mut self, e: u32) -> Result<(), Fallo> {
        let x = self.topo.enr(e)?;
        let (actual, modo, modelo, raiz, cap) = (x.tmu, x.tmu_pedido, x.modelo, x.ruta == 0, x.cap_tiempo);
        if actual == modo || x.cap_tmu == 0 {
            return Ok(());
        }
        if modelo == Modelo::TitanRidge && modo.un_sentido() && cap != 0 {
            // Si no, la sincronía impide CL1 y CL2.
            self.cambiar_enr(e, cap + tmu::PROPIA_9, tmu::PROPIA_9_OBJECIONES, 0)?;
            self.tmu_ad(self.topo.subida(e), tmu::AD_6, 0, tmu::AD_6_SIN_OBJECIONES)?;
        }
        self.tmu_interrumpir(e, true)?;
        let r = if raiz {
            self.tmu_intervalo(e, modo.intervalo())
        } else {
            self.tmu_enlace(e, actual, modo)
        };
        match r {
            Ok(()) => self.topo.enr_mut(e)?.tmu = modo,
            Err(f) => self.anotar(format!("la unidad de tiempo del enrutador {} no pasó a «{}»: {}", e, modo.nombre(), f)),
        }
        self.tmu_interrumpir(e, false)
    }

    fn tmu_enlace(&mut self, e: u32, actual: ModoTmu, modo: ModoTmu) -> Result<(), Fallo> {
        let Some(bajada) = self.topo.bajada_hacia(e) else { return Ok(()) };
        let sube = self.topo.subida(e);
        if actual == ModoTmu::Mejorado {
            return Err(Fallo::nuevo(Causa::Argumento, "desde el modo mejorado primero hay que apagarla"));
        }
        let r = self.tmu_poner(e, bajada, sube, actual, modo);
        if r.is_err() {
            // Vuelve a lo que había: a medias, los relojes se separan.
            if actual == ModoTmu::Apagado {
                self.tmu_quitar(e, bajada, sube, modo);
            } else {
                let _ = self.tmu_poner(e, bajada, sube, actual, actual);
            }
        }
        r
    }

    fn tmu_poner(&mut self, e: u32, bajada: Ad, sube: Ad, actual: ModoTmu, modo: ModoTmu) -> Result<(), Fallo> {
        if modo == ModoTmu::Mejorado {
            if actual != ModoTmu::Apagado {
                return Err(Fallo::nuevo(Causa::Argumento, "al modo mejorado se pasa desde apagada"));
            }
            self.tmu_parametros(e, modo)?;
            self.tmu_mejorado(sube, modo)?;
            return self.tmu_mejorado(bajada, modo);
        }
        let uno = modo.un_sentido();
        self.tmu_sentido(bajada, uno)?;
        // En un sentido marca el ritmo el de arriba; en dos, el de abajo.
        self.tmu_intervalo(if uno { bajada.e } else { e }, modo.intervalo())?;
        self.tmu_parametros(e, modo)?;
        self.tmu_sentido(sube, uno)?;
        self.tmu_sincronia(bajada, true)?;
        self.tmu_sincronia(sube, true)
    }

    fn tmu_quitar(&mut self, e: u32, bajada: Ad, sube: Ad, modo: ModoTmu) {
        // Puede haberse ido: se hace lo que se pueda.
        let _ = self.tmu_sincronia(bajada, false);
        let _ = self.tmu_sincronia(sube, false);
        if modo == ModoTmu::Mejorado {
            let _ = self.tmu_mejorado(sube, ModoTmu::Apagado);
            let _ = self.tmu_mejorado(bajada, ModoTmu::Apagado);
        }
        let _ = self.tmu_intervalo(e, 0);
        let _ = self.tmu_sentido(bajada, false);
        let _ = self.tmu_sentido(sube, false);
    }

    pub(crate) fn apagar_tmu(&mut self, e: u32) {
        let Some(x) = self.topo.ver(e) else { return };
        let modo = x.tmu;
        if modo == ModoTmu::Apagado {
            return;
        }
        if let Some(bajada) = self.topo.bajada_hacia(e) {
            self.tmu_quitar(e, bajada, self.topo.subida(e), modo);
        } else {
            let _ = self.tmu_intervalo(e, 0);
        }
        if let Ok(x) = self.topo.enr_mut(e) {
            (x.tmu, x.tmu_pedido) = (ModoTmu::Apagado, ModoTmu::Apagado);
        }
    }
}

const _: () = assert!(poner(0, tmu::CS_0_VENTANA, 800) == 800 << 16);
