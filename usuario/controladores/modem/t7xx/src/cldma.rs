//! CLDMA: las colas de control del T7xx. Cada cola es un anillo cerrado de
//! descriptores; el bit «del aparato» (HWO) dice quién tiene cada uno. Hay un
//! CLDMA hacia el módem (MD) y otro hacia el procesador de aplicaciones (AP).

use alloc::collections::VecDeque;
use alloc::vec;
use alloc::vec::Vec;

use controlador::Fallo;
use controlador::pci::dma::{self, Coherente, Dma};

use crate::chip::Chip;

pub const COLAS: usize = 8;
/// Cabecera CCCI más datos en una cola compartida.
pub const BUFER: usize = 3584;
/// La última cola recibe paquetes grandes.
const BUFER_GRANDE: usize = 63 * 1024 + 16;
/// Descriptores por cola.
const LARGO: usize = 16;
const DESCRIPTOR: usize = 32;

const DEL_APARATO: u32 = 1;
const CON_AVISO: u32 = 1 << 7;

// Registros del bloque «PD».
const UL_INICIO: u32 = 0x004;
const UL_ESTADO: u32 = 0x084;
const UL_ARRANCAR: u32 = 0x088;
const UL_SEGUIR: u32 = 0x08c;
const UL_DETENER: u32 = 0x090;
const UL_CFG: u32 = 0x098;
const UL_MEM: u32 = 0x09c;
const DL_MEM: u32 = 0x508;
const DL_ARRANCAR: u32 = 0x5bc;
const DL_SEGUIR: u32 = 0x5c0;
const DL_DETENER: u32 = 0x5c4;
const L2TX_ESTADO: u32 = 0x810;
const L2TX_PERMITIR: u32 = 0x820;
const L2TX_ENMASCARAR: u32 = 0x828;
const L2RX_ESTADO: u32 = 0x850;
const IP_OCUPADO: u32 = 0x8b4;
// Registros del bloque «AO» (los que sobreviven al sueño).
const DL_CFG: u32 = 0x404;
const DL_INICIO: u32 = 0x478;
const DL_ESTADO: u32 = 0x4f8;
const L2RX_PERMITIR: u32 = 0x860;
const L2RX_ENMASCARAR: u32 = 0x868;
const OCUPADO_MASCARA: u32 = 0x954;
const INT_MASCARA: u32 = 0x960;

struct Cola {
    anillo: Coherente,
    bufers: Vec<Coherente>,
    /// Envío: el siguiente a usar. Recepción: el siguiente en llegar.
    sigue: usize,
    /// Envío: el más antiguo sin recuperar.
    libre: usize,
    en_vuelo: usize,
}

impl Cola {
    fn nueva(dma: &Dma, bytes: usize) -> Result<Cola, Fallo> {
        let anillo = dma.coherente(LARGO * DESCRIPTOR)?;
        let mut bufers = Vec::new();
        for _ in 0..LARGO {
            bufers.push(dma.coherente(bytes)?);
        }
        Ok(Cola { anillo, bufers, sigue: 0, libre: 0, en_vuelo: 0 })
    }

    fn direccion(&self, i: usize) -> u64 {
        self.anillo.bus() + (i * DESCRIPTOR) as u64
    }

    /// Los enlaces del anillo y los búferes; en recepción, todo del aparato.
    fn armar(&mut self, recibe: bool) {
        self.anillo.poner_cero(0, LARGO * DESCRIPTOR);
        for (i, b) in self.bufers.iter().enumerate() {
            let en = i * DESCRIPTOR;
            let (sigue, bufer) = (self.direccion((i + 1) % LARGO), b.bus());
            self.anillo.escribir::<u32>(en + 4, (sigue >> 32) as u32);
            self.anillo.escribir::<u32>(en + 8, sigue as u32);
            self.anillo.escribir::<u32>(en + 12, (bufer >> 32) as u32);
            self.anillo.escribir::<u32>(en + 16, bufer as u32);
            if recibe {
                // Banderas y lo más que se le puede escribir.
                let permitido = b.largo().min(0xffff) as u32;
                self.anillo.escribir::<u32>(en, DEL_APARATO | CON_AVISO | permitido << 16);
            } else {
                self.anillo.escribir::<u32>(en, CON_AVISO);
            }
        }
        self.sigue = 0;
        self.libre = 0;
        self.en_vuelo = 0;
    }

    fn del_aparato(&self, i: usize) -> bool {
        self.anillo.leer32(i * DESCRIPTOR) & DEL_APARATO != 0
    }
}

pub struct Cldma {
    pd: u32,
    ao: u32,
    recepcion: Vec<Cola>,
    /// Solo las que se usan.
    envio: Vec<(usize, Cola)>,
    arrancadas: u32,
}

impl Cldma {
    /// `modem`: el que habla con el módem; si no, con el procesador de aplicaciones.
    pub fn nuevo(dma: &Dma, modem: bool, envian: &[usize]) -> Result<Cldma, Fallo> {
        let (ao, pd) = if modem { (0x1004_b000, 0x1021_f000) } else { (0x1004_9000, 0x1021_d000) };
        let mut recepcion = Vec::new();
        for q in 0..COLAS {
            recepcion.push(Cola::nueva(dma, if q == COLAS - 1 { BUFER_GRANDE } else { BUFER })?);
        }
        let mut envio = Vec::new();
        for &q in envian {
            envio.push((q, Cola::nueva(dma, BUFER)?));
        }
        Ok(Cldma { pd, ao, recepcion, envio, arrancadas: 0 })
    }

    fn pd(&self, chip: &Chip, d: u32, v: u32) {
        chip.escribir(self.pd + d, v);
    }

    fn ao(&self, chip: &Chip, d: u32, v: u32) {
        chip.escribir(self.ao + d, v);
    }

    /// Calla, limpia y fija los modos (direcciones de 64 bits).
    pub fn preparar(&self, chip: &Chip) {
        for mascara in [0x00ff, 0xff00] {
            self.pd(chip, L2TX_ENMASCARAR, mascara);
            self.ao(chip, L2RX_ENMASCARAR, mascara);
        }
        self.pd(chip, L2RX_ESTADO, 0xffff);
        self.pd(chip, L2TX_ESTADO, 0xffff);
        let ul = chip.leer(self.pd + UL_CFG) & !0xe0;
        self.pd(chip, UL_CFG, ul | 1 << 7);
        let dl = chip.leer(self.ao + DL_CFG) & !0x1c00;
        self.ao(chip, DL_CFG, dl | 1 << 12 | 1 << 2);
        self.ao(chip, INT_MASCARA, 0);
        self.ao(chip, OCUPADO_MASCARA, 1 << 2);
        self.pd(chip, UL_MEM, 1);
        self.pd(chip, DL_MEM, 1);
    }

    pub fn arrancar(&mut self, chip: &Chip) {
        for c in &mut self.recepcion {
            c.armar(true);
        }
        for (_, c) in &mut self.envio {
            c.armar(false);
        }
        self.arrancadas = 0;
        dma::publicar();
        for (q, c) in &self.envio {
            chip.escribir64(self.pd + UL_INICIO + 8 * *q as u32, c.direccion(0));
        }
        for (q, c) in self.recepcion.iter().enumerate() {
            chip.escribir64(self.ao + DL_INICIO + 8 * q as u32, c.direccion(0));
        }
        self.pd(chip, DL_ARRANCAR, 0xff);
        self.pd(chip, L2TX_PERMITIR, 0x00ff);
        self.ao(chip, L2RX_PERMITIR, 0x00ff);
        self.pd(chip, L2TX_PERMITIR, 0xff00);
        self.ao(chip, L2RX_PERMITIR, 0xff00);
    }

    pub fn detener(&self, chip: &Chip) -> bool {
        self.pd(chip, UL_DETENER, 0xff);
        self.pd(chip, DL_DETENER, 0xff);
        let quieto = controlador::espera::hasta(1_000_000, || {
            chip.leer(self.pd + UL_ESTADO) & 0xff == 0 && chip.leer(self.ao + DL_ESTADO) & 0xff == 0
        });
        for mascara in [0x00ff, 0xff00] {
            self.pd(chip, L2TX_ENMASCARAR, mascara);
            self.ao(chip, L2RX_ENMASCARAR, mascara);
        }
        quieto || chip.ausente()
    }

    /// `false` si la cola está llena.
    pub fn enviar(&mut self, chip: &Chip, cola: usize, datos: &[u8]) -> Result<bool, Fallo> {
        let pd = self.pd;
        let arrancada = self.arrancadas & (1 << cola) != 0;
        let c = self
            .envio
            .iter_mut()
            .find(|(q, _)| *q == cola)
            .map(|(_, c)| c)
            .ok_or_else(|| Fallo::no_soportado("esa cola de envío"))?;
        // Recuperar los ya enviados.
        while c.en_vuelo > 0 && !c.del_aparato(c.libre) {
            c.libre = (c.libre + 1) % LARGO;
            c.en_vuelo -= 1;
        }
        if c.en_vuelo >= LARGO {
            return Ok(false);
        }
        if datos.len() > BUFER {
            return Err(Fallo::nuevo(controlador::Causa::Argumento, "paquete de control más largo que su búfer"));
        }
        let en = c.sigue * DESCRIPTOR;
        if let Some(b) = c.bufers.get(c.sigue) {
            b.copiar_a(0, datos);
        }
        c.anillo.escribir::<u32>(en + 20, datos.len() as u32);
        dma::publicar();
        c.anillo.escribir::<u32>(en, CON_AVISO | DEL_APARATO);
        dma::publicar();
        c.sigue = (c.sigue + 1) % LARGO;
        c.en_vuelo += 1;
        chip.escribir(pd + if arrancada { UL_SEGUIR } else { UL_ARRANCAR }, 1 << cola);
        self.arrancadas |= 1 << cola;
        Ok(true)
    }

    /// Todo lo que llegó por las colas de recepción.
    pub fn recibir(&mut self, chip: &Chip, llegado: &mut VecDeque<Vec<u8>>) {
        let estado = chip.leer(self.pd + L2RX_ESTADO);
        if estado != u32::MAX && estado != 0 {
            self.pd(chip, L2RX_ESTADO, estado & 0xffff);
        }
        let estado = chip.leer(self.pd + L2TX_ESTADO);
        if estado != u32::MAX && estado != 0 {
            self.pd(chip, L2TX_ESTADO, estado & 0xffff);
        }
        let mut seguir = 0u32;
        for (q, c) in self.recepcion.iter_mut().enumerate() {
            for _ in 0..LARGO {
                if c.del_aparato(c.sigue) {
                    break;
                }
                dma::recoger();
                let en = c.sigue * DESCRIPTOR;
                let largo = (c.anillo.leer32(en + 20) & 0xffff) as usize;
                let permitido = c.bufers.get(c.sigue).map_or(0, Coherente::largo).min(0xffff);
                if largo > 0 && largo <= permitido {
                    let mut d = vec![0u8; largo];
                    if let Some(b) = c.bufers.get(c.sigue) {
                        b.copiar_de(0, &mut d);
                    }
                    llegado.push_back(d);
                }
                c.anillo.escribir::<u32>(en + 20, 0);
                dma::publicar();
                c.anillo.escribir::<u32>(en, DEL_APARATO | CON_AVISO | (permitido as u32) << 16);
                c.sigue = (c.sigue + 1) % LARGO;
                seguir |= 1 << q;
            }
        }
        if seguir != 0 {
            dma::publicar();
            self.pd(chip, DL_SEGUIR, seguir);
        }
        let v = chip.leer(self.pd + IP_OCUPADO);
        if v != u32::MAX {
            self.pd(chip, IP_OCUPADO, v | 1);
        }
    }
}
