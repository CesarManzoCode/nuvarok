//! El transporte PCI Express: registros en el BAR 2, un anillo de envío por cola
//! y un anillo de recepción en memoria que el chip lee y escribe solo.
//!
//! Hay dos formas de anillo. La de 8188EE, 8192CE, 8723AE y 8723BE: cada
//! entrada es el descriptor con la dirección de su trama, y un bit dice de quién
//! es. La del 8192EE: un anillo de punteros por cola (descriptor y trama por
//! separado) y los índices de cada lado en un registro.

use alloc::format;
use alloc::vec::Vec;

use biblioteca::Aparato;
use biblioteca::interfaz::Paquete;
use controlador::Avisos;
use controlador::fallo::{Causa, Con, Fallo};
use controlador::familias::wifi::ErrorTx;
use controlador::pci::dma::{barrera, publicar, recoger};
use controlador::pci::{Coherente, Dma, Registros, Vectores};
use realtek_wifi_n::{Bus, Chip, Cola, Recibido, TipoBus};

/// El aviso de la interrupción.
pub const AVISO_IRQ: u32 = 1;

/// Entradas de cada anillo de envío y de recepción.
const ENTRADAS: usize = 64;
/// Bytes de una entrada de envío (descriptor o punteros).
const PASO: usize = 64;
/// Lugar de cada trama a enviar.
const TAMANO_TX: usize = 4096;
/// Lugar de cada trama recibida (la A-MSDU mayor y su cabecera).
const TAMANO_RX: usize = 9216;
/// Entradas del anillo de balizas.
const BALIZAS: usize = 2;
/// Tramas que se entregan como mucho en una vuelta.
const POR_VUELTA: usize = 256;

const DUENO: u32 = 1 << 31;
const FIN_DE_ANILLO: u32 = 1 << 30;

/// Colas con anillo, en el orden del bit de su timbre.
const COLAS: usize = 7;
const BALIZA: usize = 4;
/// Bit del timbre (registro 0x300) de cada anillo.
const TIMBRE: [u16; COLAS] = [1 << 0, 1 << 1, 1 << 2, 1 << 3, 1 << 4, 1 << 6, 1 << 7];
/// Dónde se anuncia cada anillo en la forma antigua y en la del 8192EE.
const BASE_VIEJA: [usize; COLAS] = [0x338, 0x330, 0x328, 0x320, 0x308, 0x318, 0x310];
const BASE_NUEVA: [usize; COLAS] = [0x330, 0x328, 0x320, 0x318, 0x308, 0x310, 0x340];
const RX_VIEJA: usize = 0x340;
const RX_NUEVA: usize = 0x338;
/// Registros de índices y de cantidad de entradas del 8192EE (baliza sin ellos).
const INDICE: [usize; COLAS] = [0x3ac, 0x3a8, 0x3a4, 0x3a0, 0, 0x3b0, 0x3b8];
const CUANTAS: [usize; COLAS] = [0x38a, 0x388, 0x386, 0x384, 0, 0x380, 0x38c];
const INDICE_RX: usize = 0x3b4;

struct Anillo {
    mandos: Coherente,
    /// Descriptores aparte (solo el 8192EE).
    descriptores: Option<Coherente>,
    datos: Coherente,
    entradas: usize,
    /// La próxima a escribir y la más vieja sin terminar.
    cabeza: usize,
    cola: usize,
}

pub struct Pcie {
    aparato: Aparato,
    registros: Registros,
    avisos: Avisos,
    chip: Chip,
    vectores: Option<Vectores>,
    envios: Vec<Anillo>,
    rx_mandos: Coherente,
    rx_datos: Coherente,
    rx_sigue: usize,
    andando: bool,
    lleno: bool,
    libre: bool,
    errores_rx: u64,
    errores_tx: u64,
}

impl Pcie {
    pub fn nuevo(aparato: Aparato, avisos: Avisos, chip: Chip) -> Result<Pcie, Fallo> {
        aparato.bus_maestro(true).con("habilitar el DMA")?;
        let registros = Registros::bar(&aparato, 2, 0x1000)?;
        // Los descriptores llevan direcciones de 32 bits.
        let dma = Dma::nuevo(&aparato, 32)?;
        let nueva = chip == Chip::R8192E;
        let mut envios = Vec::with_capacity(COLAS);
        for n in 0..COLAS {
            let entradas = if n == BALIZA { BALIZAS } else { ENTRADAS };
            envios.push(Anillo {
                mandos: dma.coherente(entradas * PASO)?,
                descriptores: if nueva { Some(dma.coherente(entradas * PASO)?) } else { None },
                datos: dma.coherente(entradas * TAMANO_TX)?,
                entradas,
                cabeza: 0,
                cola: 0,
            });
        }
        let paso_rx = if nueva { 16 } else { 32 };
        let rx_mandos = dma.coherente(ENTRADAS * paso_rx)?;
        let rx_datos = dma.coherente(ENTRADAS * TAMANO_RX)?;
        Ok(Pcie {
            aparato,
            registros,
            avisos,
            chip,
            vectores: None,
            envios,
            rx_mandos,
            rx_datos,
            rx_sigue: 0,
            andando: false,
            lleno: false,
            libre: false,
            errores_rx: 0,
            errores_tx: 0,
        })
    }

    fn nueva(&self) -> bool {
        self.chip == Chip::R8192E
    }

    /// Máscara y estado de las interrupciones de cada generación, y qué causas
    /// se piden: recibido, anillos vacíos, desbordes y cada cola terminada.
    fn interrupciones(&self) -> (usize, usize, usize, u32) {
        match self.chip {
            Chip::R8192C => (0x120, 0x128, 0x124, 0x195f),
            Chip::R8723A => (0x3a8, 0x3ac, 0x3a0, 0x195f),
            _ => (0xb0, 0xb8, 0xb4, 0x01ff),
        }
    }

    fn cabe(&self, r: u16, ancho: usize) -> Option<usize> {
        let d = usize::from(r);
        (d + ancho <= self.registros.largo()).then_some(d)
    }

    /// Deja la entrada de recepción `i` otra vez del chip.
    fn rearmar(&self, i: usize) {
        let direccion = self.rx_datos.bus_en(i * TAMANO_RX) as u32;
        if self.nueva() {
            let base = i * 16;
            self.rx_mandos.escribir(base + 4, direccion);
            self.rx_mandos.escribir(base + 8, 0u32);
            barrera();
            // Largo del lugar; sin primer ni último trozo ni largo recibido.
            self.rx_mandos.escribir(base, TAMANO_RX as u32);
        } else {
            let base = i * 32;
            self.rx_mandos.escribir(base + 24, direccion);
            barrera();
            let fin = if i == ENTRADAS - 1 { FIN_DE_ANILLO } else { 0 };
            self.rx_mandos.escribir(base, TAMANO_RX as u32 | fin | DUENO);
        }
    }

    /// Lo que el chip ya entregó.
    fn recoger_rx(&mut self, rx: &mut Vec<Recibido>) {
        let nueva = self.nueva();
        for _ in 0..POR_VUELTA.min(ENTRADAS) {
            let i = self.rx_sigue;
            let comienzo = i * TAMANO_RX;
            recoger();
            // Dónde está el descriptor de recepción y dónde sigue lo recibido.
            let (desc, cuerpo) = if nueva {
                // El chip escribe en la entrada el largo y las marcas de trozo.
                if self.rx_mandos.leer32(i * 16) & 0x7fff_8000 == 0 {
                    break;
                }
                recoger();
                let mut desc = [0u32; 6];
                for (k, w) in desc.iter_mut().enumerate() {
                    *w = self.rx_datos.leer32(comienzo + 4 * k);
                }
                (desc, comienzo + 24)
            } else {
                if self.rx_mandos.leer32(i * 32) & DUENO != 0 {
                    break;
                }
                recoger();
                let mut desc = [0u32; 6];
                for (k, w) in desc.iter_mut().enumerate() {
                    *w = self.rx_mandos.leer32(i * 32 + 4 * k);
                }
                (desc, comienzo)
            };
            let largo = (desc[0] & 0x3fff) as usize;
            let info = ((desc[0] >> 16) & 0xf) as usize * 8;
            let corrimiento = ((desc[0] >> 24) & 3) as usize;
            let total = largo + info + corrimiento;
            if largo != 0 && cuerpo + total <= comienzo + TAMANO_RX {
                let mut datos = alloc::vec![0u8; total];
                self.rx_datos.copiar_de(cuerpo, &mut datos);
                rx.push(Recibido::Trama { desc, datos });
            } else {
                self.errores_rx = self.errores_rx.saturating_add(1);
            }
            self.rearmar(i);
            self.rx_sigue = (i + 1) % ENTRADAS;
            if nueva {
                publicar();
                self.registros.escribir16(INDICE_RX, self.rx_sigue as u16);
            }
        }
    }

    /// Libera las entradas de envío que el chip terminó.
    fn liberar(&mut self) {
        let nueva = self.nueva();
        for (n, a) in self.envios.iter_mut().enumerate() {
            if n == BALIZA || a.cola == a.cabeza {
                continue;
            }
            // En el 8192EE el chip dice hasta dónde leyó.
            let leido = if nueva { (self.registros.leer32(INDICE[n]) >> 16) as usize & 0x0fff } else { 0 };
            while a.cola != a.cabeza {
                let termino = if nueva { a.cola != leido } else { a.mandos.leer32(a.cola * PASO) & DUENO == 0 };
                if !termino {
                    break;
                }
                a.cola = (a.cola + 1) % a.entradas;
                if self.lleno {
                    self.lleno = false;
                    self.libre = true;
                }
            }
        }
    }

    /// Pone los índices de todos los anillos al principio y sus entradas vacías.
    fn vaciar_anillos(&mut self) {
        for a in &mut self.envios {
            a.cabeza = 0;
            a.cola = 0;
            a.mandos.poner_cero(0, a.entradas * PASO);
        }
        self.rx_sigue = 0;
        let largo = ENTRADAS * if self.nueva() { 16 } else { 32 };
        self.rx_mandos.poner_cero(0, largo);
    }
}

impl Bus for Pcie {
    fn tipo(&self) -> TipoBus {
        TipoBus::Pci
    }

    fn leer8(&self, r: u16) -> u8 {
        self.cabe(r, 1).map_or(0xff, |d| self.registros.leer8(d))
    }

    fn leer16(&self, r: u16) -> u16 {
        match self.cabe(r, 2) {
            Some(d) if d % 2 == 0 => self.registros.leer16(d),
            Some(d) => u16::from_le_bytes([self.registros.leer8(d), self.registros.leer8(d + 1)]),
            None => 0xffff,
        }
    }

    fn leer32(&self, r: u16) -> u32 {
        match self.cabe(r, 4) {
            Some(d) if d % 4 == 0 => self.registros.leer32(d),
            Some(d) => u32::from_le_bytes([0, 1, 2, 3].map(|k| self.registros.leer8(d + k))),
            None => 0xffff_ffff,
        }
    }

    fn escribir8(&self, r: u16, v: u8) {
        if let Some(d) = self.cabe(r, 1) {
            self.registros.escribir8(d, v);
        }
    }

    fn escribir16(&self, r: u16, v: u16) {
        match self.cabe(r, 2) {
            Some(d) if d % 2 == 0 => self.registros.escribir16(d, v),
            Some(d) => {
                for (k, b) in v.to_le_bytes().into_iter().enumerate() {
                    self.registros.escribir8(d + k, b);
                }
            }
            None => {}
        }
    }

    fn escribir32(&self, r: u16, v: u32) {
        match self.cabe(r, 4) {
            Some(d) if d % 4 == 0 => self.registros.escribir32(d, v),
            Some(d) => {
                for (k, b) in v.to_le_bytes().into_iter().enumerate() {
                    self.registros.escribir8(d + k, b);
                }
            }
            None => {}
        }
    }

    fn escribir_bloque(&self, r: u16, datos: &[u8]) -> Result<(), Fallo> {
        let Some(base) = self.cabe(r, datos.len()) else {
            return Err(Fallo::protocolo(format!("el bloque en {:#06x} se sale de los registros", r)));
        };
        let mut palabras = datos.chunks_exact(4);
        let mut d = base;
        for c in &mut palabras {
            if d % 4 != 0 {
                return Err(Fallo::protocolo(format!("el bloque en {:#06x} no está alineado", r)));
            }
            self.registros.escribir32(d, u32::from_le_bytes([c[0], c[1], c[2], c[3]]));
            d += 4;
        }
        for &b in palabras.remainder() {
            self.registros.escribir8(d, b);
            d += 1;
        }
        Ok(())
    }

    fn tomar_error(&self) -> Option<Fallo> {
        self.ausente().then(|| Fallo::nuevo(Causa::Ausente, format!("el aparato PCI dejó de contestar")))
    }

    fn ausente(&self) -> bool {
        // El registro de configuración del chip nunca vale todo unos.
        self.leer32(0x00f0) == 0xffff_ffff
    }

    fn anunciar_anillos(&mut self) {
        self.vaciar_anillos();
        let nueva = self.nueva();
        let bases = if nueva { &BASE_NUEVA } else { &BASE_VIEJA };
        for (n, a) in self.envios.iter().enumerate() {
            let direccion = a.mandos.bus() as u32;
            self.registros.escribir32(bases[n], direccion);
            if nueva {
                self.registros.escribir32(bases[n] + 4, 0);
                if n != BALIZA {
                    // Dos trozos por entrada: el descriptor y la trama.
                    self.registros.escribir16(CUANTAS[n], a.entradas as u16 | (1 << 12));
                }
            } else {
                // Cada entrada dice dónde está la siguiente.
                for i in 0..a.entradas {
                    let sigue = a.mandos.bus_en(((i + 1) % a.entradas) * PASO) as u32;
                    let campo = if self.chip == Chip::R8723B { 48 } else { 40 };
                    a.mandos.escribir(i * PASO + campo, sigue);
                }
            }
        }
        for i in 0..ENTRADAS {
            self.rearmar(i);
        }
        let rx = self.rx_mandos.bus() as u32;
        if nueva {
            self.registros.escribir32(RX_NUEVA, rx);
            self.registros.escribir32(RX_NUEVA + 4, 0);
            self.registros.escribir32(0x039c, 0x3fff_ffff);
            self.registros.escribir16(0x0382, ENTRADAS as u16 | (1 << 13) | 0x8000);
            self.registros.escribir32(0x039c, 0xffff_ffff);
        } else {
            self.registros.escribir32(RX_VIEJA, rx);
        }
        publicar();
    }

    fn arrancar(&mut self) -> Result<(), Fallo> {
        if self.vectores.is_none() {
            self.vectores = Some(Vectores::pedir(&self.aparato, &self.avisos, AVISO_IRQ, 1, 1)?);
        }
        let (mascara, extra, estado, causas) = self.interrupciones();
        self.registros.escribir32(estado, 0xffff_ffff);
        self.registros.escribir32(extra, 0);
        self.registros.escribir32(mascara, causas);
        self.andando = true;
        if let Some(v) = &self.vectores {
            let _ = v.confirmar(0);
        }
        Ok(())
    }

    fn parar(&mut self) {
        let (mascara, extra, estado, _) = self.interrupciones();
        self.registros.escribir32(mascara, 0);
        self.registros.escribir32(extra, 0);
        self.registros.escribir32(estado, 0xffff_ffff);
        self.andando = false;
        self.lleno = false;
    }

    fn enviar(&mut self, cola: Cola, desc: &[u32], trama: &[u8]) -> Result<(), ErrorTx> {
        if !self.andando && cola != Cola::Baliza {
            return Err(ErrorTx::Suspendido);
        }
        let n = match cola {
            Cola::Bk => 0,
            Cola::Be => 1,
            Cola::Vi => 2,
            Cola::Vo => 3,
            Cola::Baliza => BALIZA,
            Cola::Gestion | Cola::Orden => 5,
            Cola::Alta => 6,
        };
        if trama.len() > TAMANO_TX || desc.is_empty() || desc.len() > PASO / 4 {
            return Err(ErrorTx::Medida);
        }
        self.liberar();
        let nueva = self.nueva();
        let chip = self.chip;
        let Some(a) = self.envios.get_mut(n) else { return Err(ErrorTx::Ausente) };
        // La baliza reusa siempre la primera entrada.
        let i = if n == BALIZA { 0 } else { a.cabeza };
        let sigue = (i + 1) % a.entradas;
        if n != BALIZA && sigue == a.cola {
            self.lleno = true;
            return Err(ErrorTx::ColaLlena);
        }
        a.datos.copiar_a(i * TAMANO_TX, trama);
        let direccion = a.datos.bus_en(i * TAMANO_TX) as u32;
        let largo = trama.len() as u32;
        // El descriptor como en USB, con el largo de la trama donde iba la suma.
        let base = i * PASO;
        let donde = a.descriptores.as_ref().unwrap_or(&a.mandos);
        for (k, &w) in desc.iter().enumerate().skip(1) {
            let w = if k == 7 { (w & 0xffff_0000) | largo } else { w };
            donde.escribir(base + 4 * k, w);
        }
        if let Some(d) = &a.descriptores {
            d.escribir(base, desc[0]);
            // Punteros: el descriptor (40 bytes) y la trama.
            let bloques = (largo + 40).div_ceil(256);
            a.mandos.escribir(base + 4, d.bus_en(base) as u32);
            a.mandos.escribir(base + 8, 0u32);
            a.mandos.escribir(base + 16, largo);
            a.mandos.escribir(base + 20, direccion);
            a.mandos.escribir(base + 24, 0u32);
            barrera();
            let dueno = if n == BALIZA { DUENO } else { 0 };
            a.mandos.escribir(base, 40 | (bloques << 16) | dueno);
        } else {
            let campo = if chip == Chip::R8723B { 40 } else { 32 };
            a.mandos.escribir(base + campo, direccion);
            a.mandos.escribir(base + campo + 8, a.mandos.bus_en(sigue * PASO) as u32);
            barrera();
            // El bit de propiedad, al final.
            a.mandos.escribir(base, desc[0] | DUENO);
        }
        publicar();
        if n != BALIZA {
            a.cabeza = sigue;
        }
        if nueva {
            if n != BALIZA {
                self.registros.escribir16(INDICE[n], sigue as u16);
            }
        } else {
            self.registros.escribir16(0x0300, TIMBRE[n]);
        }
        Ok(())
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete, rx: &mut Vec<Recibido>) {
        if !self.andando {
            return;
        }
        if numero == AVISO_IRQ {
            let (mascara, _, estado, causas) = self.interrupciones();
            // Se apaga mientras se atiende para que lo que llegue vuelva a avisar.
            self.registros.escribir32(mascara, 0);
            let hay = self.registros.leer32(estado);
            if hay != 0 && hay != 0xffff_ffff {
                self.registros.escribir32(estado, hay);
            }
            self.liberar();
            self.recoger_rx(rx);
            self.registros.escribir32(mascara, causas);
            if let Some(v) = &self.vectores {
                let _ = v.confirmar(0);
            }
        } else {
            self.liberar();
            self.recoger_rx(rx);
        }
    }

    fn en_vuelo(&mut self) -> bool {
        self.liberar();
        self.envios.iter().enumerate().any(|(n, a)| n != BALIZA && a.cola != a.cabeza)
    }

    fn hay_lugar(&mut self) -> bool {
        core::mem::take(&mut self.libre)
    }

    fn revisar(&mut self, rx: &mut Vec<Recibido>) {
        // Por si se perdió una interrupción.
        if self.andando {
            self.liberar();
            self.recoger_rx(rx);
            if let Some(v) = &self.vectores {
                let _ = v.confirmar(0);
            }
        }
    }

    fn errores(&self) -> (u64, u64) {
        (self.errores_rx, self.errores_tx)
    }
}
