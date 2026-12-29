//! El transporte de un chip: acceso a registros, escritura del firmware y las
//! tramas. Los registros se leen sin devolver error para que el código de
//! hardware se lea como la secuencia que es; el primer fallo del transporte
//! queda guardado y quien orquesta lo recoge con `tomar_error` (D-035).

use alloc::vec::Vec;
use biblioteca::interfaz::Paquete;
use controlador::fallo::Fallo;
use controlador::familias::wifi::ErrorTx;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TipoBus {
    Pci,
    Usb,
    Sdio,
}

/// Las colas de envío del MAC. El número es el que el descriptor USB/SDIO pone
/// en su campo de cola.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cola {
    Be = 0x00,
    Bk = 0x02,
    Vi = 0x05,
    Vo = 0x07,
    Baliza = 0x10,
    Alta = 0x11,
    Gestion = 0x12,
    Orden = 0x13,
}

/// Lo que entrega el transporte al recibir.
pub enum Recibido {
    /// Un bloque USB o SDIO: uno o varios descriptores, cada uno con su trama.
    Bloque(Vec<u8>),
    /// Una trama PCI: el descriptor está en el anillo, aparte de sus datos (los
    /// del PHY, el relleno y la trama).
    Trama { desc: [u32; 6], datos: Vec<u8> },
}

pub trait Bus {
    fn tipo(&self) -> TipoBus;

    fn leer8(&self, r: u16) -> u8;
    fn leer16(&self, r: u16) -> u16;
    fn leer32(&self, r: u16) -> u32;
    fn escribir8(&self, r: u16, v: u8);
    fn escribir16(&self, r: u16, v: u16);
    fn escribir32(&self, r: u16, v: u32);
    /// Escribe un bloque de la página de firmware desde `r`.
    fn escribir_bloque(&self, r: u16, datos: &[u8]) -> Result<(), Fallo>;
    /// Los registros propios de la interfaz SDIO (no los del MAC).
    fn leer_local8(&self, r: u16) -> u8 {
        let _ = r;
        0
    }
    fn escribir_local8(&self, r: u16, v: u8) {
        let _ = (r, v);
    }
    /// El primer fallo del transporte desde la última llamada.
    fn tomar_error(&self) -> Option<Fallo>;
    fn ausente(&self) -> bool;

    /// Cuántas salidas de envío tiene el aparato USB (1 a 3), para repartir las
    /// colas del MAC entre ellas; 0 en los demás transportes.
    fn salidas(&self) -> u8 {
        0
    }
    /// Ajustes del DMA propios del transporte, con el MAC ya encendido y antes
    /// de repartir sus páginas.
    fn preparar_mac(&mut self) -> Result<(), Fallo> {
        Ok(())
    }
    /// Reinicia el aparato en su bus después de apagar el chip, para que vuelva como
    /// recién conectado. Donde el bus no lo tiene, no hace nada.
    fn renacer(&mut self) -> Result<(), Fallo> {
        Ok(())
    }
    /// PCI: escribe en el chip dónde están los anillos de envío y de recepción,
    /// con las páginas del MAC ya repartidas.
    fn anunciar_anillos(&mut self) {}
    /// Deja el transporte recibiendo y con sus avisos o interrupciones.
    fn arrancar(&mut self) -> Result<(), Fallo>;
    fn parar(&mut self);
    /// Manda una trama con su descriptor (`desc`, en el orden del equipo).
    fn enviar(&mut self, cola: Cola, desc: &[u32], trama: &[u8]) -> Result<(), ErrorTx>;
    /// Atiende el aviso o interrupción `numero` y deja en `rx` lo llegado.
    fn atender(&mut self, numero: u32, paquete: &Paquete, rx: &mut Vec<Recibido>);
    /// Si tras un `ColaLlena` volvió a haber lugar (se pregunta una vez).
    /// Si quedan envíos entregados al aparato y sin terminar (recoge los que
    /// ya terminaron).
    fn en_vuelo(&mut self) -> bool {
        false
    }
    fn hay_lugar(&mut self) -> bool {
        false
    }
    /// Cada segundo: recupera envíos o recepciones que quedaran detenidos.
    fn revisar(&mut self, rx: &mut Vec<Recibido>) {
        let _ = rx;
    }
    /// Fallos de recepción y envío contados por el transporte, para diagnóstico.
    fn errores(&self) -> (u64, u64) {
        (0, 0)
    }
}

/// Cambios sobre un registro: primero apaga `quita`, luego enciende `pone`.
pub(crate) fn m8(bus: &dyn Bus, r: u16, quita: u32, pone: u32) {
    let v = bus.leer8(r);
    bus.escribir8(r, (v & !(quita as u8)) | pone as u8);
}

pub(crate) fn m16(bus: &dyn Bus, r: u16, quita: u32, pone: u32) {
    let v = bus.leer16(r);
    bus.escribir16(r, (v & !(quita as u16)) | pone as u16);
}

pub(crate) fn m32(bus: &dyn Bus, r: u16, quita: u32, pone: u32) {
    let v = bus.leer32(r);
    bus.escribir32(r, (v & !quita) | pone);
}

/// Espera hasta `intentos` pasos de `paso_us` a que `listo` sea verdadero.
pub(crate) fn esperar(
    que: &'static str,
    intentos: u32,
    paso_us: u64,
    mut listo: impl FnMut() -> bool,
) -> Result<(), Fallo> {
    for _ in 0..intentos {
        if listo() {
            return Ok(());
        }
        controlador::espera::pausa_us(paso_us);
    }
    Err(Fallo::plazo(que))
}
