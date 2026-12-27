//! El transporte de usbmux sobre su par de puntos bulk: paquetes con cabecera
//! propia (versiones 1 y 2) y, dentro, un TCP reducido hacia los puertos del
//! teléfono. Una conexión por vez: solo se usa para emparejar.

use alloc::vec;
use alloc::vec::Vec;

use red_usb::preludio::*;

const PROTO_VERSION: u32 = 0;
const PROTO_PREPARAR: u32 = 2;
const PROTO_TCP: u32 = 6;
const MAGIA: u32 = 0xfeed_face;
/// Lo más que entrega una transferencia.
const MRU: usize = 16 * 1024;
/// Lo más que se acepta de un paquete armado.
const TOPE: usize = 64 * 1024;
const SYN: u8 = 0x02;
const RST: u8 = 0x04;
const ACK: u8 = 0x10;
/// La ventana que se anuncia, en unidades de 256 bytes.
const VENTANA: u16 = 512;
const PLAZO_MS: u32 = 2000;

#[derive(Clone, Copy)]
pub struct Canales {
    pub entrada: u8,
    pub salida: u8,
    pub paquete: usize,
}

pub struct Mux {
    c: Canales,
    /// 0 hasta que el teléfono contesta la suya.
    version: u32,
    tx: u16,
    rx: u16,
    puerto: u16,
}

pub struct Conexion {
    origen: u16,
    destino: u16,
    seq: u32,
    ack: u32,
    /// Lo recibido y todavía no pedido.
    datos: Vec<u8>,
}

impl Mux {
    /// Acuerda la versión.
    pub fn abrir(usb: &Usb, c: Canales) -> Result<Mux, Fallo> {
        let mut m = Mux { c, version: 0, tx: 0, rx: 0xffff, puerto: 1 };
        // Versión 2.0 y 4 bytes de relleno.
        let mut v = [0u8; 12];
        v[..4].copy_from_slice(&2u32.to_be_bytes());
        m.enviar(usb, PROTO_VERSION, &v)?;
        let (proto, p) = m.recibir(usb)?;
        let version = p.first_chunk().map(|b| u32::from_be_bytes(*b)).unwrap_or(0);
        if proto != PROTO_VERSION || !(1..=2).contains(&version) {
            return Err(Fallo::protocolo(format!("usbmux contestó el protocolo {} con la versión {}", proto, version)));
        }
        m.version = version;
        if version >= 2 {
            m.enviar(usb, PROTO_PREPARAR, &[0x07])?;
        }
        Ok(m)
    }

    fn cabecera(&self) -> usize {
        if self.version >= 2 { 16 } else { 8 }
    }

    fn enviar(&mut self, usb: &Usb, proto: u32, carga: &[u8]) -> Result<(), Fallo> {
        let total = self.cabecera() + carga.len();
        let mut p = Vec::with_capacity(total);
        p.extend_from_slice(&proto.to_be_bytes());
        p.extend_from_slice(&(total as u32).to_be_bytes());
        if self.version >= 2 {
            if proto == PROTO_PREPARAR {
                (self.tx, self.rx) = (0, 0xffff);
            }
            p.extend_from_slice(&MAGIA.to_be_bytes());
            p.extend_from_slice(&self.tx.to_be_bytes());
            p.extend_from_slice(&self.rx.to_be_bytes());
            self.tx = self.tx.wrapping_add(1);
        }
        p.extend_from_slice(carga);
        usb.aparato.escribir(self.c.salida, &p, PLAZO_MS).con("escribir en usbmux")?;
        if p.len() % self.c.paquete.max(1) == 0 {
            usb.aparato.escribir(self.c.salida, &[], PLAZO_MS).con("cerrar la escritura en usbmux")?;
        }
        Ok(())
    }

    /// Un paquete entero: (protocolo, carga).
    fn recibir(&mut self, usb: &Usb) -> Result<(u32, Vec<u8>), Fallo> {
        let mut todo = Vec::new();
        let mut b = vec![0u8; MRU];
        loop {
            let n = usb.aparato.leer(self.c.entrada, &mut b, PLAZO_MS).con("leer de usbmux")?;
            todo.extend_from_slice(b.get(..n).unwrap_or(&[]));
            let largo = todo.get(4..8).and_then(|l| l.first_chunk()).map(|l| u32::from_be_bytes(*l) as usize);
            match largo {
                Some(l) if l > TOPE || l < self.cabecera() => {
                    return Err(Fallo::protocolo(format!("usbmux anuncia un paquete de {} bytes", l)));
                }
                Some(l) if todo.len() >= l => {
                    let proto = todo.first_chunk().map(|p| u32::from_be_bytes(*p)).unwrap_or(u32::MAX);
                    if self.version >= 2
                        && let Some(r) = todo.get(14..16).and_then(|r| r.first_chunk())
                    {
                        self.rx = u16::from_be_bytes(*r);
                    }
                    todo.truncate(l);
                    todo.drain(..self.cabecera());
                    return Ok((proto, todo));
                }
                _ if n == 0 => return Err(Fallo::protocolo("usbmux cortó un paquete a la mitad")),
                _ => {}
            }
        }
    }

    fn segmento(&mut self, usb: &Usb, c: &Conexion, banderas: u8, datos: &[u8]) -> Result<(), Fallo> {
        let mut t = Vec::with_capacity(20 + datos.len());
        t.extend_from_slice(&c.origen.to_be_bytes());
        t.extend_from_slice(&c.destino.to_be_bytes());
        t.extend_from_slice(&c.seq.to_be_bytes());
        t.extend_from_slice(&c.ack.to_be_bytes());
        // Cabecera de 5 palabras, sin suma ni urgente.
        t.extend_from_slice(&[5 << 4, banderas]);
        t.extend_from_slice(&VENTANA.to_be_bytes());
        t.extend_from_slice(&[0; 4]);
        t.extend_from_slice(datos);
        self.enviar(usb, PROTO_TCP, &t)
    }

    /// El siguiente segmento de esta conexión: (banderas, datos).
    fn esperar(&mut self, usb: &Usb, c: &Conexion) -> Result<(u8, Vec<u8>), Fallo> {
        for _ in 0..32 {
            let (proto, mut p) = self.recibir(usb)?;
            // Los de control son mensajes del teléfono; se pasan.
            if proto != PROTO_TCP || p.len() < 20 {
                continue;
            }
            if be16(&p, 0) != Some(c.destino) || be16(&p, 2) != Some(c.origen) {
                continue;
            }
            let banderas = p[13];
            p.drain(..20);
            if banderas & RST != 0 {
                return Err(Fallo::protocolo(format!(
                    "el teléfono cortó la conexión al puerto {}: {}",
                    c.destino,
                    String::from_utf8_lossy(&p)
                )));
            }
            return Ok((banderas, p));
        }
        Err(Fallo::protocolo("usbmux no trajo nada de la conexión"))
    }

    pub fn conectar(&mut self, usb: &Usb, destino: u16) -> Result<Conexion, Fallo> {
        let mut c = Conexion { origen: self.puerto, destino, seq: 0, ack: 0, datos: Vec::new() };
        self.puerto = self.puerto.wrapping_add(1);
        self.segmento(usb, &c, SYN, &[])?;
        let (banderas, _) = self.esperar(usb, &c)?;
        if banderas != SYN | ACK {
            return Err(Fallo::protocolo(format!("el puerto {} contestó las banderas {:#04x}", destino, banderas)));
        }
        (c.seq, c.ack) = (1, 1);
        self.segmento(usb, &c, ACK, &[])?;
        Ok(c)
    }

    pub fn mandar(&mut self, usb: &Usb, c: &mut Conexion, datos: &[u8]) -> Result<(), Fallo> {
        for trozo in datos.chunks(4096) {
            self.segmento(usb, c, ACK, trozo)?;
            c.seq = c.seq.wrapping_add(trozo.len() as u32);
        }
        Ok(())
    }

    /// Exactamente `n` bytes de la conexión, confirmando lo que llega.
    pub fn tomar(&mut self, usb: &Usb, c: &mut Conexion, n: usize) -> Result<Vec<u8>, Fallo> {
        while c.datos.len() < n {
            let (_, d) = self.esperar(usb, c)?;
            if !d.is_empty() {
                c.ack = c.ack.wrapping_add(d.len() as u32);
                c.datos.extend_from_slice(&d);
                self.segmento(usb, c, ACK, &[])?;
            }
        }
        Ok(c.datos.drain(..n).collect())
    }
}
