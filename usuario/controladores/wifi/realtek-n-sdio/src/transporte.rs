//! El transporte SDIO del 8723BS. Todo pasa por la función 1: cada dirección
//! lleva arriba a qué parte va (registros locales de SDIO, registros del chip o
//! una de las memorias de tramas).

use alloc::boxed::Box;
use alloc::format;
use alloc::vec::Vec;
use core::cell::RefCell;
use core::sync::atomic::{AtomicU64, Ordering};

use biblioteca::interfaz::Paquete;
use controlador::Avisos;
use controlador::buses::sdio::AparatoSdio;
use controlador::fallo::Fallo;
use controlador::familias::wifi::ErrorTx;
use realtek_wifi_n::{Bus, Cola, Recibido, TipoBus};

/// El aviso de la interrupción.
pub const AVISO_IRQ: u32 = 1;

const BLOQUE: usize = 512;
/// Bytes de una página de envío.
const PAGINA: usize = 128;

/// Las partes a las que se dirige un acceso (van desde el bit 13).
const LOCAL: u32 = 0 << 13;
const ENVIO_ALTA: u32 = 4 << 13;
const ENVIO_MEDIA: u32 = 5 << 13;
const ENVIO_BAJA: u32 = 6 << 13;
const RECEPCION: u32 = 7 << 13;
const REGISTROS: u32 = 8 << 13;

// Registros locales.
const HIMR: u16 = 0x0014;
const HISR: u16 = 0x0018;
const LARGO_RECIBIDO: u16 = 0x001c;
const COLA_DE_SALIDA: u16 = 0x001e;
const PAGINAS_LIBRES: u16 = 0x0020;

const HAY_RECIBIDO: u32 = 1 << 0;
const HAY_PAGINAS: u32 = 1 << 1;

/// Lecturas de recepción que se hacen como mucho en una vuelta.
const POR_VUELTA: usize = 64;

pub struct Sdio {
    aparato: Box<dyn AparatoSdio>,
    avisos: Avisos,
    error: RefCell<Option<Fallo>>,
    vinculada: bool,
    andando: bool,
    /// La recepción se lee con un número de secuencia en la dirección.
    secuencia: u32,
    lleno: bool,
    libre: bool,
    errores_rx: AtomicU64,
    errores_tx: AtomicU64,
}

impl Sdio {
    pub fn nuevo(aparato: Box<dyn AparatoSdio>, avisos: Avisos) -> Sdio {
        Sdio {
            aparato,
            avisos,
            error: RefCell::new(None),
            vinculada: false,
            andando: false,
            secuencia: 0,
            lleno: false,
            libre: false,
            errores_rx: AtomicU64::new(0),
            errores_tx: AtomicU64::new(0),
        }
    }

    fn anotar(&self, f: Fallo) {
        let mut e = self.error.borrow_mut();
        if e.is_none() {
            *e = Some(f);
        }
    }

    /// Los primeros registros se acceden byte a byte: los demás admiten el
    /// acceso entero.
    fn leer<const N: usize>(&self, direccion: u32, entero: bool) -> [u8; N] {
        let mut b = [0u8; N];
        let r = if entero && N > 1 {
            self.aparato.leer(direccion, &mut b, false)
        } else {
            (|| {
                for (i, v) in (0u32..).zip(b.iter_mut()) {
                    *v = self.aparato.leer8(direccion + i)?;
                }
                Ok(())
            })()
        };
        if let Err(f) = r {
            self.anotar(f.en(&format!("leer por SDIO {:#07x}", direccion)));
            b = [0xff; N];
        }
        b
    }

    fn escribir(&self, direccion: u32, datos: &[u8], entero: bool) {
        let r = if entero && datos.len() > 1 {
            self.aparato.escribir(direccion, datos, false)
        } else {
            (0u32..).zip(datos.iter()).try_for_each(|(i, &v)| self.aparato.escribir8(direccion + i, v))
        };
        if let Err(f) = r {
            self.anotar(f.en(&format!("escribir por SDIO {:#07x}", direccion)));
        }
    }

    fn entero(r: u16, ancho: u16) -> bool {
        r >= 0x100 && r % ancho == 0
    }

    fn local32(&self, r: u16) -> u32 {
        u32::from_le_bytes(self.leer(LOCAL | u32::from(r), false))
    }

    fn poner_local32(&self, r: u16, v: u32) {
        self.escribir(LOCAL | u32::from(r), &v.to_le_bytes(), false);
    }

    /// Todo lo que el chip tenga para entregar.
    fn recoger_rx(&mut self, rx: &mut Vec<Recibido>) {
        for _ in 0..POR_VUELTA {
            let largo = usize::from(u16::from_le_bytes(self.leer(LOCAL | u32::from(LARGO_RECIBIDO), false)));
            if largo == 0 || largo == 0xffff {
                break;
            }
            let pedido = largo.next_multiple_of(4);
            let pedido = if pedido > BLOQUE { pedido.next_multiple_of(BLOQUE) } else { pedido };
            let mut datos = alloc::vec![0u8; pedido];
            let direccion = RECEPCION | (self.secuencia & 3);
            self.secuencia = self.secuencia.wrapping_add(1);
            if let Err(f) = self.aparato.leer(direccion, &mut datos, false) {
                self.errores_rx.fetch_add(1, Ordering::Relaxed);
                self.anotar(f.en("leer lo recibido"));
                break;
            }
            datos.truncate(largo);
            rx.push(Recibido::Bloque(datos));
        }
    }

    fn paginas_libres(&mut self) {
        if self.lleno {
            self.lleno = false;
            self.libre = true;
        }
    }
}

impl Bus for Sdio {
    fn tipo(&self) -> TipoBus {
        TipoBus::Sdio
    }

    fn leer8(&self, r: u16) -> u8 {
        self.leer::<1>(REGISTROS | u32::from(r), false)[0]
    }

    fn leer16(&self, r: u16) -> u16 {
        u16::from_le_bytes(self.leer(REGISTROS | u32::from(r), Sdio::entero(r, 2)))
    }

    fn leer32(&self, r: u16) -> u32 {
        u32::from_le_bytes(self.leer(REGISTROS | u32::from(r), Sdio::entero(r, 4)))
    }

    fn escribir8(&self, r: u16, v: u8) {
        self.escribir(REGISTROS | u32::from(r), &[v], false);
    }

    fn escribir16(&self, r: u16, v: u16) {
        self.escribir(REGISTROS | u32::from(r), &v.to_le_bytes(), Sdio::entero(r, 2));
    }

    fn escribir32(&self, r: u16, v: u32) {
        self.escribir(REGISTROS | u32::from(r), &v.to_le_bytes(), Sdio::entero(r, 4));
    }

    fn escribir_bloque(&self, r: u16, datos: &[u8]) -> Result<(), Fallo> {
        for (i, trozo) in datos.chunks(BLOQUE).enumerate() {
            let donde = u32::from(r).saturating_add(u32::try_from(i * BLOQUE).unwrap_or(u32::MAX));
            self.escribir(REGISTROS | donde, trozo, true);
        }
        match self.tomar_error() {
            Some(f) => Err(f),
            None => Ok(()),
        }
    }

    fn leer_local8(&self, r: u16) -> u8 {
        self.leer::<1>(LOCAL | u32::from(r), false)[0]
    }

    fn escribir_local8(&self, r: u16, v: u8) {
        self.escribir(LOCAL | u32::from(r), &[v], false);
    }

    fn tomar_error(&self) -> Option<Fallo> {
        self.error.borrow_mut().take()
    }

    fn ausente(&self) -> bool {
        self.aparato.ausente()
    }

    /// Las tres memorias de envío.
    fn salidas(&self) -> u8 {
        3
    }

    fn preparar_mac(&mut self) -> Result<(), Fallo> {
        self.aparato.habilitar(1000)?;
        self.aparato.fijar_bloque(BLOQUE as u16)?;
        self.aparato.mantener_encendida(true)
    }

    fn arrancar(&mut self) -> Result<(), Fallo> {
        if !self.vinculada {
            self.aparato.vincular_interrupcion(&self.avisos, AVISO_IRQ)?;
            self.vinculada = true;
        }
        self.poner_local32(HIMR, HAY_RECIBIDO | HAY_PAGINAS);
        self.andando = true;
        self.aparato.confirmar_interrupcion()?;
        match self.tomar_error() {
            Some(f) => Err(f),
            None => Ok(()),
        }
    }

    fn parar(&mut self) {
        self.andando = false;
        self.lleno = false;
        self.poner_local32(HIMR, 0);
    }

    fn enviar(&mut self, cola: Cola, desc: &[u32], trama: &[u8]) -> Result<(), ErrorTx> {
        if !self.andando && cola != Cola::Baliza {
            return Err(ErrorTx::Suspendido);
        }
        if self.aparato.ausente() {
            return Err(ErrorTx::Ausente);
        }
        // A qué memoria va y cuál de las cuentas de páginas es la suya.
        let (parte, cuenta) = match cola {
            Cola::Vi => (ENVIO_MEDIA, 1),
            Cola::Be | Cola::Bk => (ENVIO_BAJA, 2),
            _ => (ENVIO_ALTA, 0),
        };
        let largo = desc.len().saturating_mul(4).saturating_add(trama.len());
        let paginas = largo.div_ceil(PAGINA);
        let libres: [u8; 4] = self.leer(LOCAL | u32::from(PAGINAS_LIBRES), false);
        let hay = usize::from(libres[cuenta]).saturating_add(usize::from(libres[3]));
        let datos = matches!(cola, Cola::Vo | Cola::Vi | Cola::Be | Cola::Bk);
        if hay < paginas || (datos && self.leer_local8(COLA_DE_SALIDA) == 0) {
            self.lleno = true;
            return Err(ErrorTx::ColaLlena);
        }
        let pedido = largo.next_multiple_of(4);
        let total = if pedido > BLOQUE { pedido.next_multiple_of(BLOQUE) } else { pedido };
        let mut b = Vec::new();
        b.reserve_exact(total);
        for p in desc {
            b.extend_from_slice(&p.to_le_bytes());
        }
        b.extend_from_slice(trama);
        b.resize(total, 0);
        // La dirección lleva el largo en palabras.
        let direccion = parte | ((pedido / 4) as u32 & 0x1fff);
        match self.aparato.escribir(direccion, &b, false) {
            Ok(()) => Ok(()),
            Err(f) => {
                self.errores_tx.fetch_add(1, Ordering::Relaxed);
                self.anotar(f.en("enviar una trama"));
                Err(ErrorTx::Ausente)
            }
        }
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete, rx: &mut Vec<Recibido>) {
        if !self.andando {
            return;
        }
        let estado = self.local32(HISR);
        if estado != 0 && estado != 0xffff_ffff {
            self.poner_local32(HISR, estado);
            if estado & HAY_PAGINAS != 0 {
                self.paginas_libres();
            }
        }
        self.recoger_rx(rx);
        if numero == AVISO_IRQ
            && let Err(f) = self.aparato.confirmar_interrupcion()
        {
            self.anotar(f.en("confirmar la interrupción"));
        }
    }

    fn hay_lugar(&mut self) -> bool {
        core::mem::take(&mut self.libre)
    }

    fn revisar(&mut self, rx: &mut Vec<Recibido>) {
        // Por si se perdió una interrupción.
        if self.andando {
            self.recoger_rx(rx);
            self.paginas_libres();
            let _ = self.aparato.confirmar_interrupcion();
        }
    }

    fn errores(&self) -> (u64, u64) {
        (self.errores_rx.load(Ordering::Relaxed), self.errores_tx.load(Ordering::Relaxed))
    }
}
