//! El protocolo IPC de los XMM de Intel: una zona de memoria compartida con la
//! información del equipo, un anillo de mensajes (abrir y cerrar tubos,
//! dormir) y tubos de descriptores (TD), y tres timbres. Ficha I-106.

use alloc::vec::Vec;

use controlador::pci::dma::{self, Coherente, Dma};
use controlador::pci::Registros;
use controlador::{Causa, Fallo, espera};

// BAR 0: un registro de timbre cada 0x20 a partir de 0x10.
const TIMBRE: usize = 0x10;
const TIMBRE_PASO: usize = 0x20;
const TIMBRE_HPDA: usize = 0;
const TIMBRE_IPC: usize = 1;
const TIMBRE_SUENO: usize = 2;

// BAR 2.
const M_ETAPA: usize = 0x00;
const M_CHIP: usize = 0x04;
const M_IPC: usize = 0x60;
const M_CONTEXTO: usize = 0x64;
const M_VENTANA: usize = 0x6c;
const M_VENTANA_FIN: usize = 0x74;
const M_VERSION: usize = 0xf0;
const M_CAPACIDADES: usize = 0xf4;

pub const ETAPA_MARCHA: u32 = 0x600d_f00d;
pub const ETAPA_CAIDA: u32 = 0x8bad_f00d;
pub const ETAPA_ARRANQUE: u32 = 0xfeed_b007;
pub const ETAPA_PSI: u32 = 0xfeed_beef;
pub const ETAPA_EBL: u32 = 0xfeed_cafe;

const IPC_SIN_INICIAR: u32 = 0;
const IPC_INICIADO: u32 = 1;
const IPC_MARCHA: u32 = 2;

// Desplazamientos en la zona compartida. El contexto (lo único cuyo dibujo fija
// el equipo) va primero; lo demás se le dice por direcciones.
const C_EQUIPO: usize = 0;
const C_CABEZAS: usize = 8;
const C_COLAS: usize = 16;
const C_MSG_CABEZA: usize = 24;
const C_MSG_COLA: usize = 32;
const C_MSG_ANILLO: usize = 40;
const C_MSG_ENTRADAS: usize = 48;
const EQUIPO: usize = 64;
const E_ETAPA: usize = EQUIPO;
const E_IPC: usize = EQUIPO + 4;
const E_SUENO: usize = EQUIPO + 8;
const MSG_CABEZA: usize = 80;
const MSG_COLA: usize = 84;
const TUBOS: usize = 24;
const CABEZAS: usize = 128;
const COLAS: usize = CABEZAS + TUBOS * 4;
const MSG_ANILLO: usize = 512;
const MENSAJES: usize = 128;
const MENSAJE: usize = 24;
const ZONA: usize = MSG_ANILLO + MENSAJES * MENSAJE;

const MSG_ABRIR: u8 = 1;
const MSG_CERRAR: u8 = 2;
const MSG_DORMIR: u8 = 4;
const MSG_RASGOS: u8 = 0xf0;
const EXITO: u32 = 1;

/// Identificadores que acompañan al timbre de «hay descriptores nuevos».
pub mod hp {
    pub const MENSAJE: u32 = 0;
    pub const TRAS_SUENO: u32 = 1;
    pub const ENVIO: u32 = 6;
    pub const RECIBIDO: u32 = 7;
}

/// Un tubo: un anillo de descriptores con un búfer cada uno.
pub struct Tubo {
    pub numero: usize,
    tdr: Coherente,
    bufers: Vec<Coherente>,
    medida: usize,
    cabeza: usize,
    cola: usize,
    baja: bool,
}

impl Tubo {
    pub fn nuevo(dma: &Dma, numero: usize, entradas: usize, medida: usize, baja: bool) -> Result<Tubo, Fallo> {
        let mut bufers = Vec::new();
        for _ in 0..entradas {
            bufers.push(dma.coherente(medida)?);
        }
        Ok(Tubo { numero, tdr: dma.coherente(entradas * 16)?, bufers, medida, cabeza: 0, cola: 0, baja })
    }

    pub fn medida(&self) -> usize {
        self.medida
    }

    fn entradas(&self) -> usize {
        self.bufers.len()
    }

    fn poner(&self, i: usize, largo: usize) {
        let d = self.bufers.get(i).map_or(0, Coherente::bus);
        self.tdr.escribir::<u32>(i * 16, d as u32);
        self.tdr.escribir::<u32>(i * 16 + 4, (d >> 32) as u32);
        self.tdr.escribir::<u32>(i * 16 + 8, largo as u32 & 0x00ff_ffff);
        self.tdr.escribir::<u32>(i * 16 + 12, 0);
    }
}

pub struct Ipc {
    timbres: Registros,
    mmio: Registros,
    zona: Coherente,
    mensaje_cola: usize,
    dormido: bool,
    pendiente: bool,
}

impl Ipc {
    pub fn nuevo(dma: &Dma, timbres: Registros, mmio: Registros) -> Result<Ipc, Fallo> {
        let zona = dma.coherente(ZONA)?;
        Ok(Ipc { timbres, mmio, zona, mensaje_cola: 0, dormido: false, pendiente: false })
    }

    fn timbre(&self, n: usize, v: u32) {
        self.timbres.escribir32(TIMBRE + n * TIMBRE_PASO, v);
    }

    /// Avisa que hay algo nuevo; si el equipo duerme, lo despierta primero.
    pub fn avisar(&mut self, identificador: u32) {
        dma::publicar();
        if self.dormido {
            self.pendiente = true;
            self.timbre(TIMBRE_SUENO, 2);
        } else {
            self.timbre(TIMBRE_HPDA, identificador & 0xff);
        }
    }

    /// Lo que el equipo pide sobre dormir el enlace.
    pub fn atender_sueno(&mut self) {
        match self.zona.leer32(E_SUENO) {
            1 if !self.dormido => {
                self.dormido = true;
                self.timbre(TIMBRE_SUENO, 1);
            }
            0 if self.dormido => {
                self.dormido = false;
                self.timbre(TIMBRE_SUENO, 0);
                if core::mem::take(&mut self.pendiente) {
                    self.avisar(hp::TRAS_SUENO);
                }
            }
            _ => {}
        }
    }

    pub fn ausente(&self) -> bool {
        self.mmio.ausente(M_ETAPA)
    }

    /// La etapa de arranque: de la zona compartida cuando ya está en marcha.
    pub fn etapa(&self) -> u32 {
        let v = self.zona.leer32(E_ETAPA);
        if v != 0 && self.zona.leer32(E_IPC) == IPC_MARCHA { v } else { self.mmio.leer32(M_ETAPA) }
    }

    pub fn version(&self) -> u32 {
        self.mmio.leer32(M_VERSION)
    }

    /// (agrupa en bloques, el envío va por créditos).
    pub fn capacidades(&self) -> (bool, bool) {
        let v = self.mmio.leer32(M_VERSION);
        let c = self.mmio.leer32(M_CAPACIDADES);
        (v >= 0x100 && c & (1 << 8 | 1 << 9) != 0, v >= 0x100 && c & (1 << 21) != 0)
    }

    /// Lleva el IPC del equipo a «sin iniciar».
    pub fn apagar(&mut self) -> bool {
        self.timbre(TIMBRE_IPC, IPC_SIN_INICIAR);
        espera::hasta(1_000_000, || self.mmio.leer32(M_IPC) == IPC_SIN_INICIAR || self.ausente())
    }

    pub fn arrancar(&mut self) -> Result<(), Fallo> {
        let mut etapa = 0;
        espera::exigir("que el módem diga en qué etapa está", 2_000_000, || {
            etapa = self.mmio.leer32(M_ETAPA);
            [ETAPA_MARCHA, ETAPA_CAIDA, ETAPA_ARRANQUE, ETAPA_PSI, ETAPA_EBL, 0xbadc_0ded].contains(&etapa)
        })?;
        if etapa != ETAPA_MARCHA {
            return Err(Fallo::no_soportado(if etapa == ETAPA_CAIDA {
                "un módem caído: hay que apagar y encender el equipo"
            } else {
                "un módem sin firmware en su memoria: hay que grabárselo (no es un arranque desde el equipo, y grabarlo no está)"
            }));
        }
        // La ficha del chip mide siempre lo mismo.
        if (self.mmio.leer32(M_CHIP) >> 8 & 0xff) + 2 != 60 {
            return Err(Fallo::protocolo("la ficha del módem no tiene el tamaño esperado"));
        }
        if self.mmio.leer32(M_IPC) != IPC_SIN_INICIAR && !self.apagar() {
            return Err(Fallo::plazo("que el módem cierre la sesión anterior"));
        }
        self.zona.poner_cero(0, ZONA);
        self.mensaje_cola = 0;
        self.dormido = false;
        self.pendiente = false;
        let base = self.zona.bus();
        for (campo, donde) in [
            (C_EQUIPO, EQUIPO),
            (C_CABEZAS, CABEZAS),
            (C_COLAS, COLAS),
            (C_MSG_CABEZA, MSG_CABEZA),
            (C_MSG_COLA, MSG_COLA),
            (C_MSG_ANILLO, MSG_ANILLO),
        ] {
            let d = base + donde as u64;
            self.zona.escribir::<u32>(campo, d as u32);
            self.zona.escribir::<u32>(campo + 4, (d >> 32) as u32);
        }
        // Entradas del anillo; las interrupciones, todas por el vector 0.
        self.zona.escribir::<u32>(C_MSG_ENTRADAS, MENSAJES as u32);
        dma::publicar();
        self.timbre(TIMBRE_IPC, IPC_INICIADO);
        espera::exigir("que el módem inicie el IPC", 10_000_000, || self.mmio.leer32(M_IPC) == IPC_INICIADO)?;
        for r in [M_VENTANA, M_VENTANA_FIN] {
            self.mmio.escribir32(r, 0);
            self.mmio.escribir32(r + 4, 0);
        }
        self.mmio.escribir32(M_CONTEXTO, base as u32);
        self.mmio.escribir32(M_CONTEXTO + 4, (base >> 32) as u32);
        dma::publicar();
        self.timbre(TIMBRE_IPC, IPC_MARCHA);
        espera::exigir("que el módem ponga el IPC en marcha", 10_000_000, || self.zona.leer32(E_IPC) == IPC_MARCHA)?;
        // Se le deja dormir y se pide que avise de sus caídas.
        let _ = self.mensaje(MSG_DORMIR, |z, en| z.escribir::<u32>(en + 8, 1));
        let _ = self.mensaje(MSG_RASGOS, |z, en| z.escribir::<u16>(en + 10, 1 << 7 | u16::from(MSG_RASGOS) << 8));
        Ok(())
    }

    /// Manda un mensaje y espera su respuesta.
    fn mensaje(&mut self, tipo: u8, llenar: impl FnOnce(&Coherente, usize)) -> Result<(), Fallo> {
        let cabeza = self.zona.leer32(MSG_CABEZA) as usize;
        if cabeza >= MENSAJES || (cabeza + 1) % MENSAJES == self.zona.leer32(MSG_COLA) as usize {
            return Err(Fallo::nuevo(Causa::Lleno, "el anillo de mensajes del módem está lleno"));
        }
        let en = MSG_ANILLO + cabeza * MENSAJE;
        self.zona.poner_cero(en, MENSAJE);
        llenar(&self.zona, en);
        self.zona.escribir::<u8>(en + 11, tipo);
        let sigue = (cabeza + 1) % MENSAJES;
        dma::publicar();
        self.zona.escribir::<u32>(MSG_CABEZA, sigue as u32);
        self.avisar(hp::MENSAJE);
        for _ in 0..5000 {
            self.atender_sueno();
            if self.zona.leer32(MSG_COLA) as usize == sigue {
                dma::recoger();
                self.mensaje_cola = sigue;
                return if self.zona.leer32(en + 20) == EXITO {
                    Ok(())
                } else {
                    Err(Fallo::protocolo("el módem rechazó un mensaje del IPC"))
                };
            }
            espera::pausa_us(100);
        }
        Err(Fallo::plazo("la respuesta del módem a un mensaje"))
    }

    /// Avisa al equipo que el anfitrión duerme o despierta.
    pub fn dormir(&mut self, dormir: bool) -> Result<(), Fallo> {
        let estado = u8::from(!dormir);
        self.mensaje(MSG_DORMIR, |z, en| z.escribir::<u16>(en + 8, u16::from(estado) << 8))
    }

    fn cabeza_de(t: &Tubo) -> usize {
        CABEZAS + t.numero * 4
    }

    fn cola_de(&self, t: &Tubo) -> usize {
        (self.zona.leer32(COLAS + t.numero * 4) as usize) % t.entradas()
    }

    pub fn abrir(&mut self, t: &mut Tubo, acumular: u32) -> Result<(), Fallo> {
        t.tdr.poner_cero(0, t.entradas() * 16);
        t.cabeza = 0;
        t.cola = 0;
        self.zona.escribir::<u32>(Self::cabeza_de(t), 0);
        self.zona.escribir::<u32>(COLAS + t.numero * 4, 0);
        let (d, n, nr) = (t.tdr.bus(), t.entradas() as u16, t.numero as u8);
        self.mensaje(MSG_ABRIR, |z, en| {
            z.escribir::<u32>(en, d as u32);
            z.escribir::<u32>(en + 4, (d >> 32) as u32);
            z.escribir::<u16>(en + 8, n);
            z.escribir::<u8>(en + 10, nr);
            z.escribir::<u32>(en + 16, acumular);
        })?;
        if t.baja {
            self.reponer(t);
            self.avisar(hp::RECIBIDO);
        }
        Ok(())
    }

    pub fn cerrar(&mut self, t: &Tubo) -> Result<(), Fallo> {
        let nr = t.numero as u8;
        self.mensaje(MSG_CERRAR, |z, en| z.escribir::<u8>(en + 10, nr))
    }

    /// Ofrece al equipo todos los búferes libres de un tubo de bajada.
    fn reponer(&mut self, t: &mut Tubo) {
        let n = t.entradas();
        while (t.cabeza + 1) % n != t.cola {
            t.poner(t.cabeza, t.medida);
            t.cabeza = (t.cabeza + 1) % n;
        }
        dma::publicar();
        self.zona.escribir::<u32>(Self::cabeza_de(t), t.cabeza as u32);
    }

    /// Entrega cada búfer que el equipo llenó y los vuelve a ofrecer.
    pub fn recibir(&mut self, t: &mut Tubo, mut llegado: impl FnMut(Vec<u8>)) {
        let hasta = self.cola_de(t);
        if hasta == t.cola {
            return;
        }
        dma::recoger();
        while t.cola != hasta {
            let scs = t.tdr.leer32(t.cola * 16 + 8);
            let largo = (scs & 0x00ff_ffff) as usize;
            // Estado 4: abortado.
            if scs >> 24 != 4
                && largo > 0
                && largo <= t.medida
                && let Some(b) = t.bufers.get(t.cola)
            {
                let mut d = alloc::vec![0u8; largo];
                b.copiar_de(0, &mut d);
                llegado(d);
            }
            t.cola = (t.cola + 1) % t.entradas();
        }
        self.reponer(t);
        self.avisar(hp::RECIBIDO);
    }

    /// `false` si el tubo está lleno.
    pub fn enviar(&mut self, t: &mut Tubo, datos: &[u8]) -> Result<bool, Fallo> {
        if datos.len() > t.medida {
            return Err(Fallo::nuevo(Causa::Argumento, "más largo que el búfer del tubo"));
        }
        t.cola = self.cola_de(t);
        let sigue = (t.cabeza + 1) % t.entradas();
        if sigue == t.cola {
            return Ok(false);
        }
        if let Some(b) = t.bufers.get(t.cabeza) {
            b.copiar_a(0, datos);
        }
        t.poner(t.cabeza, datos.len());
        t.cabeza = sigue;
        dma::publicar();
        self.zona.escribir::<u32>(Self::cabeza_de(t), sigue as u32);
        self.avisar(hp::ENVIO);
        Ok(true)
    }
}
