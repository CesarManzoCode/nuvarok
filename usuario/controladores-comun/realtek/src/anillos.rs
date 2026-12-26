//! Los anillos de descriptores y sus búferes.

use alloc::vec;
use alloc::vec::Vec;

use controlador::fallo::Fallo;
use controlador::familias::red::{Suma, Trama};
use controlador::pci::{Anillo, Coherente, Dma, dma};

use crate::version::FormatoRss;

const PROPIO: u32 = 1 << 31;
const FIN_ANILLO: u32 = 1 << 30;
const PRIMERO: u32 = 1 << 29;
const ULTIMO: u32 = 1 << 28;
const LARGO: u32 = 0x3fff;
/// El envío grande lo parte el chip.
const ENVIO_GRANDE: u32 = 1 << 27;

pub const DESC_ENVIO: usize = 256;
const BUFER_ENVIO: usize = 2048;

/// Los bits de un descriptor de envío además de dueño, extremos y largo.
#[derive(Clone, Copy, Default)]
pub struct Opciones {
    pub uno: u32,
    pub dos: u32,
}

impl Opciones {
    /// Envío grande de la primera generación (8169 a 8168c).
    pub fn grande_v1(mss: u16) -> Opciones {
        Opciones { uno: ENVIO_GRANDE | u32::from(mss & 0x7ff) << 16, dos: 0 }
    }
}

pub struct ColaEnvio {
    pub desc: Coherente,
    bufs: Coherente,
    anillo: Anillo,
    /// De cada descriptor en vuelo: los bytes de la trama si la termina.
    fin: Vec<Option<u32>>,
}

/// Lo que se recogió de la cola de envío.
#[derive(Default)]
pub struct Enviado {
    pub tramas: u64,
    pub bytes: u64,
}

impl ColaEnvio {
    pub fn nueva(dma: &Dma) -> Result<ColaEnvio, Fallo> {
        Ok(ColaEnvio {
            desc: dma.coherente(DESC_ENVIO * 16)?,
            bufs: dma.coherente(DESC_ENVIO * BUFER_ENVIO)?,
            anillo: Anillo::nuevo(DESC_ENVIO),
            fin: vec![None; DESC_ENVIO],
        })
    }

    pub fn en_vuelo(&self) -> usize {
        self.anillo.en_uso()
    }

    pub fn vaciar(&mut self) {
        self.anillo.vaciar();
        self.desc.poner_cero(0, DESC_ENVIO * 16);
        self.desc.escribir((DESC_ENVIO - 1) * 16, FIN_ANILLO);
        self.fin.iter_mut().for_each(|f| *f = None);
    }

    /// Copia la trama y la entrega. `false` si no hay sitio.
    pub fn poner(&mut self, datos: &[u8], o: Opciones) -> bool {
        let partes = datos.len().div_ceil(BUFER_ENVIO);
        if partes == 0 || partes > self.anillo.libres() {
            return false;
        }
        let mut primero: Option<(usize, u32)> = None;
        for (n, trozo) in datos.chunks(BUFER_ENVIO).enumerate() {
            let Some(i) = self.anillo.tomar() else { return false };
            self.bufs.copiar_a(i * BUFER_ENVIO, trozo);
            let mut uno = o.uno | trozo.len() as u32;
            if i == DESC_ENVIO - 1 {
                uno |= FIN_ANILLO;
            }
            if n == 0 {
                uno |= PRIMERO;
            }
            if n + 1 == partes {
                uno |= ULTIMO;
            }
            if let Some(f) = self.fin.get_mut(i) {
                *f = (n + 1 == partes).then_some(datos.len() as u32);
            }
            self.desc.escribir(i * 16 + 8, self.bufs.bus_en(i * BUFER_ENVIO));
            self.desc.escribir(i * 16 + 4, o.dos);
            if n == 0 {
                primero = Some((i, uno));
            } else {
                self.desc.escribir(i * 16, uno | PROPIO);
            }
        }
        // El primero se entrega el último: el chip no ve media trama.
        if let Some((i, uno)) = primero {
            dma::publicar();
            self.desc.escribir(i * 16, uno | PROPIO);
        }
        true
    }

    /// Libera lo que el chip ya mandó.
    pub fn recoger(&mut self) -> Enviado {
        let mut hecho = Enviado::default();
        while let Some(i) = self.anillo.cola() {
            if self.desc.leer32(i * 16) & PROPIO != 0 {
                break;
            }
            self.anillo.soltar();
            if let Some(bytes) = self.fin.get_mut(i).and_then(Option::take) {
                hecho.tramas = hecho.tramas.wrapping_add(1);
                hecho.bytes = hecho.bytes.wrapping_add(u64::from(bytes));
            }
        }
        hecho
    }
}

/// La forma del descriptor de recepción.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FormaRx {
    Clasica,
    Rss(FormatoRss),
}

impl FormaRx {
    /// (bytes, dónde va la dirección, dónde `opts2`, dónde `opts1`).
    fn mapa(self) -> (usize, usize, usize, usize) {
        match self {
            FormaRx::Clasica => (16, 8, 4, 0),
            FormaRx::Rss(FormatoRss::Largo) => (32, 16, 24, 28),
            FormaRx::Rss(FormatoRss::Corto) => (16, 0, 8, 12),
        }
    }

    /// Bits de `opts1`: (resumen de error, corta, CRC, primero, último).
    fn errores(self) -> (u32, u32, u32, u32, u32) {
        match self {
            FormaRx::Clasica => (1 << 21, 1 << 20, 1 << 19, PRIMERO, ULTIMO),
            FormaRx::Rss(FormatoRss::Largo) => (1 << 20, 1 << 19, 1 << 17, 1 << 25, 1 << 24),
            FormaRx::Rss(FormatoRss::Corto) => (1 << 22, 1 << 21, 1 << 20, PRIMERO, ULTIMO),
        }
    }

    /// `true` si el chip verificó la suma TCP o UDP y está bien.
    fn suma_bien(self, uno: u32, dos: u32) -> bool {
        match self {
            // Protocolo en los bits 17 (TCP) y 18 (UDP) y sus fallos en 14 y 15.
            FormaRx::Clasica => {
                let tipo = uno & (3 << 17);
                (tipo == 1 << 17 || tipo == 1 << 18) && uno & (7 << 14) == 0
            }
            FormaRx::Rss(FormatoRss::Largo) => {
                (dos & (1 << 28) != 0 && dos & (1 << 24) == 0) || (dos & (1 << 29) != 0 && dos & (1 << 25) == 0)
            }
            FormaRx::Rss(FormatoRss::Corto) => {
                (uno & (1 << 18) != 0 && uno & (1 << 15) == 0) || (uno & (1 << 19) != 0 && uno & (1 << 16) == 0)
            }
        }
    }
}

/// Errores de recepción contados.
#[derive(Default)]
pub struct ErroresRx {
    pub errores: u64,
    pub crc: u64,
    pub cortas: u64,
    pub partidas: u64,
}

pub struct ColaRx {
    pub desc: Coherente,
    bufs: Coherente,
    forma: FormaRx,
    cuantos: usize,
    tam: usize,
    actual: usize,
}

impl ColaRx {
    /// `tam`: bytes de cada búfer (múltiplo de 8, como mucho 0x3ff8).
    pub fn nueva(dma: &Dma, forma: FormaRx, cuantos: usize, tam: usize) -> Result<ColaRx, Fallo> {
        let cuantos = cuantos.max(2);
        let tam = tam.clamp(64, 0x3ff8) & !7;
        let (paso, ..) = forma.mapa();
        Ok(ColaRx { desc: dma.coherente(cuantos * paso)?, bufs: dma.coherente(cuantos * tam)?, forma, cuantos, tam, actual: 0 })
    }

    fn armar(&self, i: usize) {
        let (paso, dir, dos, uno) = self.forma.mapa();
        let d = i * paso;
        self.desc.escribir(d + dir, self.bufs.bus_en(i * self.tam));
        self.desc.escribir(d + dos, 0u32);
        dma::publicar();
        let fin = if i == self.cuantos - 1 { FIN_ANILLO } else { 0 };
        self.desc.escribir(d + uno, PROPIO | fin | self.tam as u32);
    }

    pub fn vaciar(&mut self) {
        let (paso, ..) = self.forma.mapa();
        self.desc.poner_cero(0, self.cuantos * paso);
        for i in 0..self.cuantos {
            self.armar(i);
        }
        self.actual = 0;
    }

    pub fn pendiente(&self) -> bool {
        let (paso, _, _, uno) = self.forma.mapa();
        self.desc.leer32(self.actual * paso + uno) & PROPIO == 0
    }

    /// Recoge hasta `tope` descriptores. `quitar_vlan`: la etiqueta que el chip
    /// sacó va aparte en la trama.
    pub fn recoger(&mut self, tope: usize, quitar_vlan: bool, cola: u16, errores: &mut ErroresRx, tramas: &mut Vec<Trama>) {
        let (paso, _, dos, uno) = self.forma.mapa();
        let (res, corta, crc, primero, ultimo) = self.forma.errores();
        for _ in 0..tope.min(self.cuantos) {
            let i = self.actual;
            let v = self.desc.leer32(i * paso + uno);
            if v & PROPIO != 0 {
                break;
            }
            dma::recoger();
            let v2 = self.desc.leer32(i * paso + dos);
            let largo = (v & LARGO) as usize;
            if v & (primero | ultimo) != (primero | ultimo) {
                errores.partidas = errores.partidas.wrapping_add(1);
            } else if v & res != 0 {
                errores.errores = errores.errores.wrapping_add(1);
                if v & crc != 0 {
                    errores.crc = errores.crc.wrapping_add(1);
                }
                if v & corta != 0 {
                    errores.cortas = errores.cortas.wrapping_add(1);
                }
            } else if largo < 14 + 4 || largo > self.tam {
                errores.errores = errores.errores.wrapping_add(1);
            } else {
                // Los últimos 4 son el CRC.
                let mut datos = vec![0u8; largo - 4];
                self.bufs.copiar_de(i * self.tam, &mut datos);
                let vlan = (quitar_vlan && v2 & (1 << 16) != 0).then(|| (v2 as u16).swap_bytes());
                let suma = if self.forma.suma_bien(v, v2) { Suma::Bien } else { Suma::SinComprobar };
                tramas.push(Trama { datos, suma, vlan, cola });
            }
            self.armar(i);
            self.actual = if i + 1 == self.cuantos { 0 } else { i + 1 };
        }
    }
}
