//! La ventana del DSP (el BAR 4): sus registros de aviso entre el anfitrión y
//! el DSP, que cambian de sitio con cada generación, y los buzones en su
//! memoria compartida.

use alloc::sync::Arc;
use alloc::vec::Vec;

use controlador::pci::Registros;
use soundwire::Registros32;

use crate::plataforma::Gen;

/// Los registros del DSP, con todo acceso comprobado: un desplazamiento que
/// venga del firmware y no quepa se lee como 0 y no se escribe.
#[derive(Clone)]
/// `None` si la máquina no expone la memoria del DSP: todo se lee en cero y lo
/// que se escriba se pierde.
pub struct Ventana(pub Option<Arc<Registros>>);

impl Ventana {
    fn cabe(&self, d: usize, n: usize) -> bool {
        d.checked_add(n).is_some_and(|fin| self.0.as_ref().is_some_and(|r| fin <= r.largo()))
    }

    pub fn leer(&self, d: usize) -> u32 {
        match &self.0 {
            Some(r) if d % 4 == 0 && self.cabe(d, 4) => r.leer32(d),
            _ => 0,
        }
    }

    pub fn escribir(&self, d: usize, v: u32) {
        if let Some(r) = &self.0
            && d % 4 == 0
            && self.cabe(d, 4)
        {
            r.escribir32(d, v);
        }
    }

    pub fn cambiar(&self, d: usize, quitar: u32, poner: u32) {
        self.escribir(d, self.leer(d) & !quitar | poner);
    }

    pub fn leer16(&self, d: usize) -> u16 {
        match &self.0 {
            Some(r) if d % 2 == 0 && self.cabe(d, 2) => r.leer16(d),
            _ => 0,
        }
    }

    pub fn escribir16(&self, d: usize, v: u16) {
        if let Some(r) = &self.0
            && d % 2 == 0
            && self.cabe(d, 2)
        {
            r.escribir16(d, v);
        }
    }

    pub fn cambiar16(&self, d: usize, quitar: u16, poner: u16) {
        self.escribir16(d, self.leer16(d) & !quitar | poner);
    }

    pub fn leer_bytes(&self, d: usize, n: usize) -> Vec<u8> {
        let mut v = alloc::vec![0u8; n.min(0x1_0000)];
        if let Some(r) = &self.0
            && d % 4 == 0
            && self.cabe(d, v.len().div_ceil(4) * 4)
        {
            r.copiar_de(d, &mut v);
        }
        v
    }

    pub fn escribir_bytes(&self, d: usize, datos: &[u8]) {
        if let Some(r) = &self.0
            && d % 4 == 0
            && self.cabe(d, datos.len().div_ceil(4) * 4)
        {
            r.copiar_a(d, datos);
        }
    }
}

impl Registros32 for Ventana {
    fn leer32(&self, desplazamiento: u32) -> u32 {
        self.leer(desplazamiento as usize)
    }

    fn escribir32(&self, desplazamiento: u32, valor: u32) {
        self.escribir(desplazamiento as usize, valor);
    }
}

// cAVS 1.5+ (HIPC): lo que manda el DSP (T) y lo que manda el anfitrión (I).
const HIPCT: usize = 0x40;
const HIPCTE: usize = 0x44;
const HIPCI: usize = 0x48;
const HIPCIE: usize = 0x4c;
const HIPCCTL: usize = 0x50;
// cAVS 1.8 a 2.5.
const HIPCTDR: usize = 0xc0;
const HIPCTDA: usize = 0xc4;
const HIPCTDD: usize = 0xc8;
const HIPCIDR: usize = 0xd0;
const HIPCIDA: usize = 0xd4;
const HIPCIDD: usize = 0xd8;
const HIPCCTL_CNL: usize = 0xe8;
// ACE.
const HFIPCXTDR: usize = 0x73200;
const HFIPCXTDA: usize = 0x73204;
const HFIPCXIDR: usize = 0x73210;
const HFIPCXIDA: usize = 0x73214;
const HFIPCXCTL: usize = 0x73228;
const HFIPCXTDDY: usize = 0x73300;
const HFIPCXIDDY: usize = 0x73380;

const OCUPADO: u32 = 1 << 31;
/// HIPCIE de cAVS 1.5 lleva «hecho» en el bit 30.
const HECHO_15: u32 = 1 << 30;
const CTL_OCUPADO: u32 = 1 << 0;
const CTL_HECHO: u32 = 1 << 1;
/// Interrupción de IPC en `ADSPIC`.
const ADSPIC: usize = 0x08;
const ADSPIC_IPC: u32 = 1 << 0;

pub struct Puerta {
    pub ventana: Ventana,
    gen_: Gen,
    /// Buzón de lo que escribe el DSP.
    pub subida: usize,
    /// Buzón de lo que escribe el anfitrión.
    pub bajada: usize,
}

impl Puerta {
    pub fn nueva(ventana: Ventana, gen_: Gen) -> Puerta {
        let (subida, bajada) = if gen_.es_ace() { (0x181000, 0x188000) } else { (0x81000, 0xa0000) };
        Puerta { ventana, gen_, subida, bajada }
    }

    /// Dónde cae la ventana de memoria `id` que anuncia el firmware.
    pub fn memoria(&self, id: u32) -> usize {
        let (base, paso) = if self.gen_.es_ace() { (0x180000usize, 0x8000usize) } else { (0x80000, 0x20000) };
        base.saturating_add(paso.saturating_mul(id as usize))
    }

    /// El registro donde la ROM y el firmware base dicen en qué estado están y
    /// el del código de error.
    pub fn estado_rom(&self) -> (u32, u32) {
        let (a, b) = match self.gen_ {
            Gen::Ace1 => (0x163200, 0x163204),
            Gen::Ace2 => (0x160200, 0x160204),
            _ => (0x80000, 0x80004),
        };
        (self.ventana.leer(a), self.ventana.leer(b))
    }

    /// El registro por el que se le manda la orden a la ROM y el de su acuse,
    /// con el bit de ocupado y el de hecho.
    pub fn registros_rom(&self) -> (usize, u32, usize, u32) {
        match self.gen_ {
            Gen::Cavs15 => (HIPCI, OCUPADO, HIPCIE, HECHO_15),
            Gen::Ace1 | Gen::Ace2 => (HFIPCXIDR, OCUPADO, HFIPCXIDA, OCUPADO),
            _ => (HIPCIDR, OCUPADO, HIPCIDA, OCUPADO),
        }
    }

    /// Escribe la cabecera del mensaje y toca el timbre. El cuerpo va antes en
    /// el buzón de bajada.
    pub fn tocar(&self, primario: u32, extension: u32) {
        let (ext, pri) = match self.gen_ {
            Gen::Cavs15 => (HIPCIE, HIPCI),
            Gen::Ace1 | Gen::Ace2 => (HFIPCXIDDY, HFIPCXIDR),
            _ => (HIPCIDD, HIPCIDR),
        };
        self.ventana.escribir(ext, extension);
        self.ventana.escribir(pri, primario | OCUPADO);
    }

    /// Si el DSP dio por tratado lo último que se le mandó; lo reconoce.
    pub fn hecho(&self) -> bool {
        let (registro, bit, ctl) = match self.gen_ {
            Gen::Cavs15 => (HIPCIE, HECHO_15, HIPCCTL),
            Gen::Ace1 | Gen::Ace2 => (HFIPCXIDA, OCUPADO, HFIPCXCTL),
            _ => (HIPCIDA, OCUPADO, HIPCCTL_CNL),
        };
        let v = self.ventana.leer(registro);
        if v & bit == 0 || v == u32::MAX {
            return false;
        }
        self.ventana.cambiar(ctl, CTL_HECHO, 0);
        self.ventana.escribir(registro, v);
        self.ventana.cambiar(ctl, 0, CTL_HECHO);
        true
    }

    /// Lo que mandó el DSP y está sin reconocer: sus dos palabras.
    pub fn entrante(&self) -> Option<(u32, u32)> {
        let (tdr, tdd, mascara) = match self.gen_ {
            Gen::Cavs15 => (HIPCT, HIPCTE, 0x3fff_ffff),
            Gen::Ace1 | Gen::Ace2 => (HFIPCXTDR, HFIPCXTDDY, u32::MAX),
            _ => (HIPCTDR, HIPCTDD, 0x7fff_ffff),
        };
        let v = self.ventana.leer(tdr);
        if v & OCUPADO == 0 || v == u32::MAX {
            return None;
        }
        Some((v & !OCUPADO, self.ventana.leer(tdd) & mascara))
    }

    /// Devuelve el buzón de subida al DSP.
    pub fn reconocer(&self) {
        match self.gen_ {
            Gen::Cavs15 => {
                self.ventana.cambiar(HIPCCTL, CTL_OCUPADO, 0);
                self.ventana.cambiar(HIPCT, 0, OCUPADO);
                self.ventana.cambiar(HIPCCTL, 0, CTL_OCUPADO);
            }
            Gen::Ace1 | Gen::Ace2 => {
                self.ventana.cambiar(HFIPCXTDR, 0, OCUPADO);
                self.ventana.cambiar(HFIPCXTDA, OCUPADO, 0);
            }
            _ => {
                self.ventana.cambiar(HIPCTDR, 0, OCUPADO);
                self.ventana.cambiar(HIPCTDA, 0, OCUPADO);
            }
        }
    }

    pub fn habilitar(&self, si: bool) {
        let ctl = match self.gen_ {
            Gen::Cavs15 => HIPCCTL,
            Gen::Ace1 | Gen::Ace2 => HFIPCXCTL,
            _ => HIPCCTL_CNL,
        };
        let bits = CTL_OCUPADO | CTL_HECHO;
        self.ventana.cambiar(ctl, bits, if si { bits } else { 0 });
        if !self.gen_.es_ace() {
            self.ventana.cambiar(ADSPIC, ADSPIC_IPC, if si { ADSPIC_IPC } else { 0 });
        }
    }
}
