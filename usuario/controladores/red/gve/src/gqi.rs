//! Colas GQI (descriptores en big endian), con sus dos modos de direcciones:
//! - QPL: el aparato solo toca las páginas registradas antes; los descriptores
//!   llevan el desplazamiento dentro de esa lista.
//! - RDA: los descriptores llevan la dirección de bus.
//!
//! El envío copia cada trama a una cola circular de bytes (FIFO): así los dos
//! modos usan el mismo camino. Las terminaciones de envío las cuenta el aparato
//! en un arreglo de contadores; las tramas recibidas llegan en orden, con un
//! número de secuencia de 1 a 7.

use alloc::format;
use alloc::vec;
use alloc::vec::Vec;

use controlador::Fallo;
use controlador::familias::red::{Envio, ErrorTx, Suma, Trama};
use controlador::pci::{Coherente, Dma, Tramos, dma};
use rednube::{Cabeceras, Red, Vigia};

pub const PAGINA: usize = 4096;
/// Alineación de cada trozo dentro de la FIFO.
const ALINEA: usize = 64;
/// Lo mínimo que lleva el primer descriptor cuando no hay cabeceras que mirar.
const PRIMER_TROZO: usize = 182;
const BUFER_RX: usize = 2048;
/// El aparato pone dos bytes delante del primer trozo de cada trama.
const RELLENO_RX: usize = 2;
const DESC_RX: usize = 64;

const TXD_STD: u8 = 0x00;
const TXD_TSO: u8 = 0x10;
const TXD_SEG: u8 = 0x20;
const TXF_SUMA: u8 = 1 << 0;
const TXSF_IPV6: u8 = 1 << 1;

const RXF_FRAGMENTO: u16 = 1 << 6;
const RXF_ERROR: u16 = 1 << 11;
const RXF_SIGUE: u16 = 1 << 13;

/// Dónde están los bytes por enviar y qué dirección conoce el aparato.
enum Fifo {
    Lista(Tramos),
    Contigua(Coherente),
}

impl Fifo {
    fn copiar(&self, en: usize, datos: &[u8]) {
        match self {
            Fifo::Lista(m) => m.copiar_a(en, datos),
            Fifo::Contigua(m) => m.copiar_a(en, datos),
        }
    }

    fn direccion(&self, en: usize) -> u64 {
        match self {
            // Con páginas registradas, el desplazamiento en la lista.
            Fifo::Lista(_) => en as u64,
            Fifo::Contigua(m) => m.bus_en(en),
        }
    }
}

pub struct Tx {
    pub anillo: Coherente,
    fifo: Fifo,
    largo_fifo: usize,
    cabeza_fifo: usize,
    libre_fifo: usize,
    /// Bytes de la FIFO que suelta cada casilla al terminar.
    uso: Vec<u32>,
    /// Descriptores entregados y terminados, sin recortar.
    req: u32,
    pub hechas: u32,
    pub vigia: Vigia,
}

impl Tx {
    /// `paginas`: las de la FIFO; `registradas`: modo QPL.
    pub fn nueva(dma: &Dma, entradas: usize, paginas: usize, registradas: bool) -> Result<Tx, Fallo> {
        let largo_fifo = paginas * PAGINA;
        let fifo = if registradas {
            Fifo::Lista(dma.tramos(largo_fifo)?)
        } else {
            Fifo::Contigua(dma.coherente(largo_fifo)?)
        };
        Ok(Tx {
            anillo: dma.coherente(entradas * 16)?,
            fifo,
            largo_fifo,
            cabeza_fifo: 0,
            libre_fifo: largo_fifo,
            uso: vec![0; entradas],
            req: 0,
            hechas: 0,
            vigia: Vigia::default(),
        })
    }

    /// Las direcciones de las páginas para registrar la lista.
    pub fn paginas(&self) -> Option<Vec<u64>> {
        match &self.fifo {
            Fifo::Lista(m) => (0..self.largo_fifo / PAGINA).map(|i| m.bus_en(i * PAGINA)).collect(),
            Fifo::Contigua(_) => None,
        }
    }

    pub fn pendientes(&self) -> usize {
        self.req.wrapping_sub(self.hechas) as usize
    }

    /// `hechas`: el contador de sucesos de la cola.
    pub fn recoger(&mut self, contador: u32) {
        let pendientes = self.req.wrapping_sub(self.hechas);
        let terminadas = contador.wrapping_sub(self.hechas).min(pendientes);
        for _ in 0..terminadas {
            let casilla = self.hechas as usize % self.uso.len();
            self.libre_fifo = (self.libre_fifo + self.uso[casilla] as usize).min(self.largo_fifo);
            self.uso[casilla] = 0;
            self.hechas = self.hechas.wrapping_add(1);
        }
    }

    /// Toma `largo` bytes seguidos (o partidos en el final) y devuelve los dos
    /// trozos; `gastado` suma también el relleno de alineación.
    fn tomar(&mut self, largo: usize, gastado: &mut usize) -> [(usize, usize); 2] {
        let primero = largo.min(self.largo_fifo - self.cabeza_fifo);
        let trozos = [(self.cabeza_fifo, primero), (0, largo - primero)];
        let fin = if largo > primero { largo - primero } else { self.cabeza_fifo + primero };
        let alineado = fin.next_multiple_of(ALINEA);
        *gastado += largo + (alineado - fin);
        self.cabeza_fifo = if alineado >= self.largo_fifo { 0 } else { alineado };
        trozos
    }

    fn escribir_desc(&self, numero: u32, bytes: [u8; 16]) {
        let casilla = numero as usize % self.uso.len();
        self.anillo.copiar_a(casilla * 16, &bytes);
    }

    /// Pone la trama y devuelve el valor para el timbre.
    pub fn enviar(&mut self, envio: &Envio<'_>, c: &Cabeceras) -> Result<u32, ErrorTx> {
        let largo = envio.datos.len();
        let tso = envio.segmentar.is_some();
        let primero = if c.datos > 0 { c.datos } else { PRIMER_TROZO.min(largo) };
        // El campo de desplazamiento de la suma va en unidades de dos bytes.
        let (csum_en, l4_en) = match envio.suma {
            Some(s) => {
                let (desde, rel) = (usize::from(s.desde), usize::from(s.lugar - s.desde));
                if desde % 2 != 0 || rel % 2 != 0 || desde >= 512 || rel >= 512 {
                    return Err(ErrorTx::NoSoportado);
                }
                ((rel / 2) as u8, (desde / 2) as u8)
            }
            None => (0, 0),
        };
        if largo > usize::from(u16::MAX) || primero > self.largo_fifo {
            return Err(ErrorTx::Medida);
        }
        // Casillas: la del paquete y hasta dos de datos, dejando una libre.
        let relleno = if self.cabeza_fifo + primero > self.largo_fifo { self.largo_fifo - self.cabeza_fifo } else { 0 };
        if self.uso.len() - self.pendientes() < 5 || self.libre_fifo < relleno + largo + 2 * ALINEA {
            return Err(ErrorTx::ColaLlena);
        }
        let mut gastado = relleno;
        if relleno > 0 {
            self.cabeza_fifo = 0;
        }
        let cabecera = self.tomar(primero, &mut gastado)[0].0;
        let resto = largo - primero;
        let trozos = if resto > 0 { self.tomar(resto, &mut gastado) } else { [(0, 0), (0, 0)] };
        let cuantos = 1 + trozos.iter().filter(|t| t.1 > 0).count() as u32;

        if tso {
            let mut copia = envio.datos[..primero].to_vec();
            rednube::seudocabecera_sin_largo(&mut copia, c);
            self.fifo.copiar(cabecera, &copia);
        } else {
            self.fifo.copiar(cabecera, &envio.datos[..primero]);
        }
        let mut desc = [0u8; 16];
        desc[0] = match (tso, envio.suma.is_some()) {
            (true, _) => TXD_TSO | TXF_SUMA,
            (false, true) => TXD_STD | TXF_SUMA,
            (false, false) => TXD_STD,
        };
        desc[1] = csum_en;
        desc[2] = l4_en;
        desc[3] = cuantos as u8;
        desc[4..6].copy_from_slice(&(largo as u16).to_be_bytes());
        desc[6..8].copy_from_slice(&(primero as u16).to_be_bytes());
        desc[8..16].copy_from_slice(&self.fifo.direccion(cabecera).to_be_bytes());
        self.escribir_desc(self.req, desc);

        let mut hecho = primero;
        let mut numero = self.req.wrapping_add(1);
        for (en, n) in trozos.into_iter().filter(|t| t.1 > 0) {
            self.fifo.copiar(en, &envio.datos[hecho..hecho + n]);
            hecho += n;
            let mut seg = [0u8; 16];
            seg[0] = TXD_SEG;
            if let Some(mss) = envio.segmentar {
                if c.red == Red::Ipv6 {
                    seg[0] |= TXSF_IPV6;
                }
                seg[1] = (c.l3 / 2) as u8;
                seg[4..6].copy_from_slice(&mss.to_be_bytes());
            }
            seg[6..8].copy_from_slice(&(n as u16).to_be_bytes());
            seg[8..16].copy_from_slice(&self.fifo.direccion(en).to_be_bytes());
            self.escribir_desc(numero, seg);
            numero = numero.wrapping_add(1);
        }
        let casilla = self.req as usize % self.uso.len();
        self.uso[casilla] = gastado as u32;
        self.libre_fifo = self.libre_fifo.saturating_sub(gastado);
        self.req = numero;
        dma::publicar();
        Ok(self.req)
    }
}

pub struct Rx {
    pub anillo: Coherente,
    pub datos: Coherente,
    bufs: Tramos,
    entradas: usize,
    registradas: bool,
    cnt: u32,
    /// Casillas entregadas al aparato, sin recortar.
    pub llenos: u32,
    secuencia: u16,
    parcial: Vec<u8>,
    trozos: u32,
    descartar: bool,
    maximo: usize,
    pub errores: u64,
}

impl Rx {
    pub fn nueva(dma: &Dma, entradas: usize, registradas: bool, maximo: usize) -> Result<Rx, Fallo> {
        let paso = if registradas { PAGINA } else { BUFER_RX };
        let r = Rx {
            anillo: dma.coherente(entradas * DESC_RX)?,
            datos: dma.coherente(entradas * 8)?,
            bufs: dma.tramos(entradas * paso)?,
            entradas,
            registradas,
            cnt: 0,
            llenos: entradas as u32,
            secuencia: 1,
            parcial: Vec::new(),
            trozos: 0,
            descartar: false,
            maximo,
            errores: 0,
        };
        for i in 0..entradas {
            let direccion = if registradas {
                (i * PAGINA) as u64
            } else {
                r.bufs.bus_en(i * BUFER_RX).ok_or_else(|| Fallo::protocolo(format!("el búfer de recepción {} quedó sin dirección", i)))?
            };
            r.datos.escribir(i * 8, direccion.to_be());
        }
        dma::publicar();
        Ok(r)
    }

    pub fn paginas(&self) -> Option<Vec<u64>> {
        if !self.registradas {
            return None;
        }
        (0..self.entradas).map(|i| self.bufs.bus_en(i * PAGINA)).collect()
    }

    fn banderas(&self) -> u16 {
        let casilla = self.cnt as usize % self.entradas;
        // SEGURIDAD: cualquier contenido es un `u16`.
        u16::from_be(unsafe { self.anillo.leer::<u16>(casilla * DESC_RX + 62) })
    }

    pub fn hay_trabajo(&self) -> bool {
        self.banderas() & 7 == self.secuencia
    }

    /// Entrega hasta `limite` tramas en `salida`. Devuelve si hay que escribir
    /// el timbre con `llenos`.
    pub fn recoger(&mut self, cola: u16, limite: usize, salida: &mut Vec<Trama>) -> bool {
        let mut hechos = 0u32;
        let mut entregadas = 0;
        while entregadas < limite && (hechos as usize) < self.entradas {
            let banderas = self.banderas();
            if banderas & 7 != self.secuencia {
                break;
            }
            dma::recoger();
            let casilla = self.cnt as usize % self.entradas;
            let base = casilla * DESC_RX;
            // SEGURIDAD: cualquier contenido es un `u16`.
            let largo = usize::from(u16::from_be(unsafe { self.anillo.leer::<u16>(base + 60) }));
            // SEGURIDAD: igual.
            let cruda = u16::from_be(unsafe { self.anillo.leer::<u16>(base + 58) });
            let relleno = if self.trozos == 0 { RELLENO_RX } else { 0 };
            if banderas & RXF_ERROR != 0 || largo < relleno || largo > BUFER_RX {
                self.descartar = true;
            } else if !self.descartar {
                let n = largo - relleno;
                if self.parcial.len() + n > self.maximo {
                    self.descartar = true;
                } else {
                    let en = casilla * if self.registradas { PAGINA } else { BUFER_RX } + relleno;
                    let desde = self.parcial.len();
                    self.parcial.resize(desde + n, 0);
                    self.bufs.copiar_de(en, &mut self.parcial[desde..]);
                }
            }
            self.trozos += 1;
            if banderas & RXF_SIGUE == 0 {
                if self.descartar {
                    self.errores = self.errores.saturating_add(1);
                    self.parcial.clear();
                } else {
                    let datos = core::mem::take(&mut self.parcial);
                    let entera = self.trozos == 1 && banderas & RXF_FRAGMENTO == 0;
                    let suma = if entera && cruda != 0 && suma_bien(&datos, cruda) { Suma::Bien } else { Suma::SinComprobar };
                    salida.push(Trama { datos, suma, vlan: None, cola });
                    entregadas += 1;
                }
                self.trozos = 0;
                self.descartar = false;
            }
            self.cnt = self.cnt.wrapping_add(1);
            self.secuencia = if self.secuencia == 7 { 1 } else { self.secuencia + 1 };
            hechos += 1;
        }
        if hechos > 0 {
            self.llenos = self.llenos.wrapping_add(hechos);
            dma::publicar();
        }
        hechos > 0
    }
}

fn sumar(bytes: &[u8]) -> u32 {
    bytes.chunks(2).fold(0u32, |s, p| s.wrapping_add(u32::from(p[0]) << 8 | p.get(1).map_or(0, |&b| u32::from(b))))
}

fn plegar(mut s: u32) -> u32 {
    while s >> 16 != 0 {
        s = (s & 0xffff) + (s >> 16);
    }
    s
}

/// `cruda` es la suma en complemento a uno de todo desde la cabecera IP. Con
/// ella se comprueba TCP o UDP sin recorrer los datos: se le resta la cabecera
/// IP, se le suma la seudocabecera y tiene que dar 0xffff. Si no da, la pila
/// comprueba por su cuenta.
fn suma_bien(trama: &[u8], cruda: u16) -> bool {
    let c = rednube::analizar(trama);
    if c.protocolo == 0 || c.etiquetada {
        return false;
    }
    let (direcciones, largo_l4) = match c.red {
        Red::Ipv4 => {
            if plegar(sumar(&trama[c.l3..c.l4])) != 0xffff {
                return false;
            }
            let total = usize::from(u16::from_be_bytes([trama[c.l3 + 2], trama[c.l3 + 3]]));
            (&trama[c.l3 + 12..c.l3 + 20], total.checked_sub(c.l4 - c.l3))
        }
        Red::Ipv6 => {
            let carga = usize::from(u16::from_be_bytes([trama[c.l3 + 4], trama[c.l3 + 5]]));
            (&trama[c.l3 + 8..c.l3 + 40], (carga + 40).checked_sub(c.l4 - c.l3))
        }
        Red::Otra => return false,
    };
    let Some(largo_l4) = largo_l4 else { return false };
    // Una suma de UDP en cero quiere decir que no la puso nadie.
    if c.protocolo == 17 && trama[c.l4 + 6..c.l4 + 8] == [0, 0] {
        return false;
    }
    let cabecera_ip = plegar(sumar(&trama[c.l3..c.l4]));
    let l4 = u32::from(cruda) + (!cabecera_ip & 0xffff);
    let total = plegar(sumar(direcciones) + u32::from(c.protocolo) + largo_l4 as u32 + l4);
    total == 0xffff
}
