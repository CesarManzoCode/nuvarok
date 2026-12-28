//! Colas DQO con direcciones de bus (RDA), en little endian.
//!
//! Envío: un anillo de descriptores de 16 bytes y otro de terminaciones de 8;
//! cada terminación trae la etiqueta del paquete (puede llegar desordenada) o
//! hasta dónde leyó el aparato. Recepción: un anillo donde se le entregan
//! búferes y otro donde avisa qué llenó. En los de terminación, un bit de
//! generación que cambia en cada vuelta dice qué entradas son nuevas.

use alloc::vec;
use alloc::vec::Vec;

use controlador::Fallo;
use controlador::familias::red::{Envio, ErrorTx, Suma, Trama};
use controlador::pci::{Coherente, Dma, Tramos, dma};
use rednube::{Cabeceras, Vigia};

const BUFER_TX: usize = 4096;
const BUFERES_TX: usize = 512;
const ETIQUETAS: usize = 256;
pub const BUFER_RX: usize = 2048;
const DESC_RX: usize = 32;
/// Cada cuántos descriptores se pide saber hasta dónde leyó el aparato.
const INTERVALO_AVISO: usize = 32;
/// El timbre de búferes se escribe de a tantos.
const LOTE_RX: usize = 32;
pub const MSS_MINIMO: u16 = 88;
const CABECERAS_MAXIMAS: usize = 255;

const DTIPO_PAQUETE: u8 = 0x0c;
const DTIPO_TSO: u8 = 0x05;
const DTIPO_GENERAL: u8 = 0x04;
const PAQUETE_FIN: u8 = 1 << 5;
const PAQUETE_SUMA: u8 = 1 << 6;
const PAQUETE_AVISAR: u8 = 1 << 7;
const COMP_PAQUETE: u16 = 0x2;
const COMP_DESCRIPTOR: u16 = 0x4;

#[derive(Clone, Default)]
struct Pendiente {
    en_uso: bool,
    bufs: Vec<u16>,
}

pub struct Tx {
    pub anillo: Coherente,
    pub terminadas: Coherente,
    zona: Tramos,
    entradas: usize,
    entradas_comp: usize,
    libres: Vec<u16>,
    pendientes: Vec<Pendiente>,
    etiquetas: Vec<u16>,
    cola: usize,
    cabeza_hw: usize,
    cabeza_comp: usize,
    generacion: bool,
    ultimo_aviso: usize,
    pub hechos: u64,
    pub vigia: Vigia,
}

impl Tx {
    pub fn nueva(dma: &Dma, entradas: usize, entradas_comp: usize) -> Result<Tx, Fallo> {
        let etiquetas = ETIQUETAS.min(entradas_comp / 4);
        Ok(Tx {
            anillo: dma.coherente(entradas * 16)?,
            terminadas: dma.coherente(entradas_comp * 8)?,
            zona: dma.tramos(BUFERES_TX * BUFER_TX)?,
            entradas,
            entradas_comp,
            libres: (0..BUFERES_TX as u16).rev().collect(),
            pendientes: vec![Pendiente::default(); etiquetas],
            etiquetas: (0..etiquetas as u16).rev().collect(),
            cola: 0,
            cabeza_hw: 0,
            cabeza_comp: 0,
            generacion: false,
            ultimo_aviso: 0,
            hechos: 0,
            vigia: Vigia::default(),
        })
    }

    pub fn pendientes(&self) -> usize {
        self.pendientes.len() - self.etiquetas.len()
    }

    fn lugar(&self) -> usize {
        let usadas = (self.cola + self.entradas - self.cabeza_hw) % self.entradas;
        self.entradas - 1 - usadas
    }

    fn escribir_desc(&mut self, bytes: [u8; 16]) -> usize {
        let en = self.cola;
        self.anillo.copiar_a(en * 16, &bytes);
        self.cola = (en + 1) % self.entradas;
        en
    }

    /// Pone la trama y devuelve el valor para el timbre.
    pub fn enviar(&mut self, envio: &Envio<'_>, c: &Cabeceras) -> Result<u32, ErrorTx> {
        let largo = envio.datos.len();
        if let Some(mss) = envio.segmentar
            && (mss < MSS_MINIMO || c.datos > CABECERAS_MAXIMAS)
        {
            return Err(ErrorTx::NoSoportado);
        }
        let bufs = largo.div_ceil(BUFER_TX);
        // Los de datos, el de contexto general y el de TSO.
        if bufs + 2 > self.lugar() || bufs > self.libres.len() {
            return Err(ErrorTx::ColaLlena);
        }
        let Some(etiqueta) = self.etiquetas.pop() else { return Err(ErrorTx::ColaLlena) };

        if let Some(mss) = envio.segmentar {
            let mut ctx = [0u8; 16];
            let carga = (largo - c.datos) as u32;
            ctx[0..3].copy_from_slice(&carga.to_le_bytes()[..3]);
            ctx[4..6].copy_from_slice(&(mss & 0x3fff).to_le_bytes());
            ctx[6] = c.datos as u8;
            ctx[8] = DTIPO_TSO | 1 << 5;
            self.escribir_desc(ctx);
        }
        let mut ctx = [0u8; 16];
        ctx[8] = DTIPO_GENERAL;
        self.escribir_desc(ctx);

        let mut usados = Vec::with_capacity(bufs);
        let mut ultimo = 0;
        for (i, trozo) in envio.datos.chunks(BUFER_TX).enumerate() {
            // Había suficientes libres: se comprobó arriba.
            let Some(b) = self.libres.pop() else { break };
            usados.push(b);
            let en = usize::from(b) * BUFER_TX;
            if i == 0 && envio.segmentar.is_some() {
                let mut copia = trozo.to_vec();
                rednube::seudocabecera_sin_largo(&mut copia, c);
                self.zona.copiar_a(en, &copia);
            } else {
                self.zona.copiar_a(en, trozo);
            }
            let mut desc = [0u8; 16];
            // La zona se fijó entera, así que toda posición tiene dirección.
            desc[0..8].copy_from_slice(&self.zona.bus_en(en).unwrap_or(0).to_le_bytes());
            desc[8] = DTIPO_PAQUETE;
            if i + 1 == bufs {
                desc[8] |= PAQUETE_FIN;
            }
            if envio.suma.is_some() {
                desc[8] |= PAQUETE_SUMA;
            }
            desc[12..14].copy_from_slice(&etiqueta.to_le_bytes());
            desc[14..16].copy_from_slice(&(trozo.len() as u16).to_le_bytes());
            ultimo = self.escribir_desc(desc);
        }
        if (ultimo + self.entradas - self.ultimo_aviso) % self.entradas >= INTERVALO_AVISO {
            // SEGURIDAD: cualquier contenido es un `u8`.
            let b = unsafe { self.anillo.leer::<u8>(ultimo * 16 + 8) };
            self.anillo.escribir(ultimo * 16 + 8, b | PAQUETE_AVISAR);
            self.ultimo_aviso = ultimo;
        }
        if let Some(p) = self.pendientes.get_mut(usize::from(etiqueta)) {
            *p = Pendiente { en_uso: true, bufs: usados };
        }
        dma::publicar();
        Ok(self.cola as u32)
    }

    /// Recoge las terminaciones. `false` si el aparato nombró algo que no tenía.
    pub fn recoger(&mut self) -> bool {
        let mut bien = true;
        for _ in 0..self.entradas_comp {
            let base = self.cabeza_comp * 8;
            // SEGURIDAD: cualquier contenido es un `u8`.
            let gen_bit = unsafe { self.terminadas.leer::<u8>(base + 1) } & 0x80 != 0;
            if gen_bit == self.generacion {
                break;
            }
            dma::recoger();
            // SEGURIDAD: cualquier contenido es un `u16`.
            let palabra = u16::from_le(unsafe { self.terminadas.leer::<u16>(base) });
            // SEGURIDAD: igual.
            let valor = u16::from_le(unsafe { self.terminadas.leer::<u16>(base + 2) });
            match (palabra >> 11) & 7 {
                COMP_DESCRIPTOR => self.cabeza_hw = usize::from(valor) % self.entradas,
                COMP_PAQUETE => match self.pendientes.get_mut(usize::from(valor)) {
                    Some(p) if p.en_uso => {
                        p.en_uso = false;
                        self.libres.append(&mut p.bufs);
                        self.etiquetas.push(valor);
                        self.hechos = self.hechos.wrapping_add(1);
                    }
                    _ => bien = false,
                },
                _ => {}
            }
            self.cabeza_comp = (self.cabeza_comp + 1) % self.entradas_comp;
            if self.cabeza_comp == 0 {
                self.generacion = !self.generacion;
            }
        }
        bien
    }
}

/// Lo que dice el aparato de cada tipo de paquete: (capa 3, capa 4).
pub type Tipos = Vec<(u8, u8)>;

pub struct Rx {
    pub libres: Coherente,
    pub terminadas: Coherente,
    zona: Tramos,
    entradas_bufs: usize,
    entradas_comp: usize,
    cabeza_bufs: usize,
    cabeza_comp: usize,
    generacion: bool,
    parcial: Vec<u8>,
    descartar: bool,
    maximo: usize,
    pub errores: u64,
}

impl Rx {
    pub fn nueva(dma: &Dma, entradas_bufs: usize, entradas_comp: usize, maximo: usize) -> Result<Rx, Fallo> {
        Ok(Rx {
            libres: dma.coherente(entradas_bufs * DESC_RX)?,
            terminadas: dma.coherente(entradas_comp * DESC_RX)?,
            zona: dma.tramos(entradas_bufs * BUFER_RX)?,
            entradas_bufs,
            entradas_comp,
            cabeza_bufs: 0,
            cabeza_comp: 0,
            generacion: false,
            parcial: Vec::new(),
            descartar: false,
            maximo,
            errores: 0,
        })
    }

    /// Entrega un búfer; devuelve el valor para el timbre cuando toca escribirlo.
    fn entregar(&mut self, id: u16) -> Option<u32> {
        let base = self.cabeza_bufs * DESC_RX;
        self.libres.escribir(base, id.to_le());
        let bus = self.zona.bus_en(usize::from(id) * BUFER_RX).unwrap_or(0);
        self.libres.escribir(base + 8, bus.to_le());
        self.cabeza_bufs = (self.cabeza_bufs + 1) % self.entradas_bufs;
        (self.cabeza_bufs % LOTE_RX == 0).then(|| {
            dma::publicar();
            self.cabeza_bufs as u32
        })
    }

    /// Los búferes iniciales: todos menos uno. Devuelve el timbre.
    pub fn llenar(&mut self) -> Option<u32> {
        let mut timbre = None;
        for id in 0..self.entradas_bufs.saturating_sub(1) {
            timbre = self.entregar(id as u16).or(timbre);
        }
        timbre
    }

    fn generacion_de_cabeza(&self) -> bool {
        // SEGURIDAD: cualquier contenido es un `u8`.
        unsafe { self.terminadas.leer::<u8>(self.cabeza_comp * DESC_RX + 5) & 0x40 != 0 }
    }

    pub fn hay_trabajo(&self) -> bool {
        self.generacion_de_cabeza() != self.generacion
    }

    /// Entrega hasta `limite` tramas. Devuelve el último valor para el timbre.
    pub fn recoger(&mut self, cola: u16, limite: usize, tipos: &Tipos, salida: &mut Vec<Trama>) -> Option<u32> {
        let mut timbre = None;
        let mut entregadas = 0;
        let mut vistas = 0;
        while entregadas < limite && vistas < self.entradas_comp && self.hay_trabajo() {
            dma::recoger();
            vistas += 1;
            let mut d = [0u8; 16];
            self.terminadas.copiar_de(self.cabeza_comp * DESC_RX, &mut d);
            self.cabeza_comp = (self.cabeza_comp + 1) % self.entradas_comp;
            if self.cabeza_comp == 0 {
                self.generacion = !self.generacion;
            }
            let id = u16::from_le_bytes([d[12], d[13]]);
            if usize::from(id) >= self.entradas_bufs {
                self.descartar = true;
                self.errores = self.errores.saturating_add(1);
                continue;
            }
            let largo = usize::from(u16::from_le_bytes([d[4], d[5]]) & 0x3fff);
            let fin = d[8] & 1 << 1 != 0;
            // Error de recepción del aparato.
            if d[1] & 1 << 2 != 0 || largo > BUFER_RX || self.parcial.len() + largo > self.maximo {
                self.descartar = true;
            } else if !self.descartar {
                let desde = self.parcial.len();
                self.parcial.resize(desde + largo, 0);
                self.zona.copiar_de(usize::from(id) * BUFER_RX, &mut self.parcial[desde..]);
            }
            timbre = self.entregar(id).or(timbre);
            if !fin {
                continue;
            }
            if self.descartar {
                self.errores = self.errores.saturating_add(1);
                self.parcial.clear();
                self.descartar = false;
                continue;
            }
            let tipo = usize::from(u16::from_le_bytes([d[2], d[3]]) & 0x3ff);
            let datos = core::mem::take(&mut self.parcial);
            let suma = if suma_bien(d[8], d[1], tipos.get(tipo).copied()) { Suma::Bien } else { Suma::SinComprobar };
            salida.push(Trama { datos, suma, vlan: None, cola });
            entregadas += 1;
        }
        timbre
    }
}

/// `estado` es el byte 8 de la terminación y `otros` el byte 1.
fn suma_bien(estado: u8, otros: u8, tipo: Option<(u8, u8)>) -> bool {
    // Procesó L3 y L4.
    if estado & 1 << 3 == 0 {
        return false;
    }
    let Some((l3, l4)) = tipo else { return false };
    // Tipos del mapa: L3 2 IPv4 y 3 IPv6; L4 2 TCP y 3 UDP.
    if !matches!(l4, 2 | 3) {
        return false;
    }
    match l3 {
        // IP, L4, IP exterior y UDP exterior.
        2 => estado & 0xf0 == 0,
        // Con cabeceras de destino o de ruta la suma no vale.
        3 => estado & 0xf0 == 0 && otros & 1 << 1 == 0,
        _ => false,
    }
}
