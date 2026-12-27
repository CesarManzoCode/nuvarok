//! La radio del adaptador inalámbrico de Xbox: un MediaTek MT76 con el
//! firmware de Microsoft, que se hace punto de acceso para los mandos.
//! Registros, órdenes y tramas en la hoja I-121.

use alloc::boxed::Box;
use alloc::format;
use alloc::vec::Vec;

use biblioteca::hilo::dormir;
use biblioteca::tiempo::Duracion;
use controlador::buses::usb::{AparatoUsb, Pedido, tipo};
use controlador::{Causa, Fallo};

pub const SALIDA: u8 = 0x04;
pub const ENTRADA_ORDENES: u8 = 0x85;
pub const ENTRADA_RADIO: u8 = 0x84;
const PLAZO_MS: u32 = 1000;
const INTENTOS: u32 = 50;

const LEER: u8 = 0x07;
const ESCRIBIR: u8 = 0x06;
const LEER_CONFIG: u8 = 0x47;
const ESCRIBIR_CONFIG: u8 = 0x46;
const MODO: u8 = 0x01;
/// En una dirección: es del espacio de configuración.
const CONFIG: u32 = 1 << 30;

const ORDEN_FUNCION: u32 = 1;
const ORDEN_CARGAR_CR: u32 = 2;
/// Las órdenes propias del firmware de Microsoft van por esta.
const ORDEN_PROPIA: u32 = 3;
const ORDEN_RAFAGA: u32 = 8;
const ORDEN_LUZ: u32 = 16;
const ORDEN_ENERGIA: u32 = 20;
const ORDEN_CANAL: u32 = 30;
const ORDEN_CALIBRAR: u32 = 31;

const PROPIA_DIRECCION: u32 = 0x00;
const PROPIA_ALTA: u32 = 0x01;
const PROPIA_BAJA: u32 = 0x02;
const PROPIA_REPOSO: u32 = 0x05;
const PROPIA_CANALES: u32 = 0x07;

pub const LUZ_PARPADEA: u32 = 0;
pub const LUZ_FIJA: u32 = 1;
pub const LUZ_APAGADA: u32 = 2;

const CONTROL_MAC: u32 = 0x1004;
const FILTRO: u32 = 0x1400;
const TIEMPO_BALIZA: u32 = 0x1114;
const BALIZA: u32 = 0xc000;
const MEMORIA_WLAN: u32 = 0x41_0000;
const WCID_DIRECCION: u32 = 0x1800;
const WCID_CLAVE: u32 = 0x8000;
const WCID_IV: u32 = 0xa000;
const WCID_ATRIBUTOS: u32 = 0xa800;
const DMA_DIRECCION: u32 = 0x0230;
const DMA_LARGO: u32 = 0x0234;

/// Los registros que se dejan puestos al encender.
const INICIALES: [(u32, u32); 63] = [
    (0x0238, 0),
    (0x1004, 0),
    (0x1204, 0),
    (0x0070, 0x6b00_6464),
    (0x0208, 0x70),
    (0x0214, 0x2273),
    (0x0218, 0x2344),
    (0x021c, 0x34aa),
    (0x0230, 0x04_1200),
    (0x0250, 0),
    (0x0400, 0x08_0c00),
    (0x0408, 0x1fbf_1f1f),
    (0x0800, 0x01),
    (0x1004, 0x0c),
    (0x1404, 0x13),
    (0x1018, 0x3e_3fff),
    (0x1030, 0xfffc_9855),
    (0x1034, 0xff),
    (0x1104, 0x0109),
    (0x1204, 0),
    (0x1300, 0x06_4320),
    (0x1304, 0x0a_4700),
    (0x1308, 0x04_3238),
    (0x130c, 0x03_212f),
    (0x1328, 0x15_0f0f),
    (0x1330, 0x10_1001),
    (0x1334, 0x01_0000),
    (0x1340, 0x10_583f),
    (0x1348, 0x0a_0f90),
    (0x134c, 0x47d0_1f0f),
    (0x1364, 0x03f4_0003),
    (0x1368, 0x03f4_0003),
    (0x136c, 0x0174_2004),
    (0x1374, 0x0174_2004),
    (0x1378, 0x03f4_2084),
    (0x1380, 0x2c_00dc),
    (0x13a8, 0x2216_0a00),
    (0x13ac, 0x2216_0a76),
    (0x13b0, 0x3f3f_1818),
    (0x13c0, 0x0606),
    (0x13ec, 0x06_0fff),
    (0x1400, 0x01_7f17),
    (0x1408, 0x017f),
    (0x140c, 0x8003),
    (0x150c, 0x02),
    (0x1608, 0x02),
    (0x13e0, 0xe3f4_2004),
    (0x13e4, 0xe3f4_2084),
    (0x13e8, 0xe3f4_2104),
    (0x1264, 0),
    (0x1228, 0xee00_0000),
    (0x122c, 0xee00_0000),
    (0x13a0, 0x0f3c_3c3c),
    (0x13a4, 0x0f3c_3c3c),
    (0x0404, 0x1efe_bcf5),
    (0x0a38, 0x0a),
    (0x0504, 0x7f00_0000),
    (0x050c, 0x1a80_0000),
    (0x1100, 0x33a4_0e0a),
    (0x080c, 0x03ff_0223),
    (0x1344, 0),
    (0x1114, 0x0640),
    (0x141c, 0xf0e4),
];
/// El último de la tabla de arranque, aparte.
const TIEMPO_DE_CANAL: (u32, u32) = (0x110c, 0x015f);

/// (canal, banda, ancho, grupo de potencia, explorando).
const CANALES: [(u8, u8, u8, u8, bool); 12] = [
    (0x01, 1, 0, 0, true),
    (0x06, 2, 0, 0, true),
    (0x0b, 3, 0, 0, true),
    (0x24, 1, 1, 1, true),
    (0x28, 1, 1, 1, false),
    (0x2c, 2, 1, 1, true),
    (0x30, 2, 1, 1, false),
    (0x95, 1, 2, 5, true),
    (0x99, 1, 2, 5, false),
    (0x9d, 2, 2, 5, true),
    (0xa1, 2, 2, 5, false),
    (0xa5, 2, 2, 5, false),
];

pub struct Radio {
    pub usb: Box<dyn AparatoUsb>,
    pub direccion: [u8; 6],
    /// Canal, ancho y potencia en el que se quedó.
    canal: (u8, u8, u8),
}

fn a_cuatro(mut d: Vec<u8>) -> Vec<u8> {
    let largo = d.len().div_ceil(4) * 4;
    d.resize(largo, 0);
    d
}

/// Un mensaje al chip: la cabecera con el largo, la carga y cuatro ceros.
fn mensaje(info: u32, carga: Vec<u8>) -> Vec<u8> {
    let carga = a_cuatro(carga);
    let mut m = Vec::from((info | (carga.len() as u32 & 0xffff)).to_le_bytes());
    m.extend_from_slice(&carga);
    m.extend_from_slice(&[0; 4]);
    m
}

/// La orden número `n` al procesador del chip.
fn orden_de(n: u32, carga: Vec<u8>) -> Vec<u8> {
    // Orden, hacia el puerto de transmisión del procesador.
    mensaje(1 << 30 | 2 << 27 | n << 20, carga)
}

/// El descriptor de transmisión: espera acuse y va a 6 Mb/s OFDM.
fn txwi(banderas: u16, acuse: u8, wcid: u8, largo: usize) -> [u8; 20] {
    let mut t = [0; 20];
    t[0..2].copy_from_slice(&banderas.to_le_bytes());
    t[2..4].copy_from_slice(&0x2000u16.to_le_bytes());
    t[4] = acuse;
    t[5] = wcid;
    t[6..8].copy_from_slice(&(largo as u16).to_le_bytes());
    t
}

/// Densidad de MPDU de 4 µs.
const DENSIDAD: u16 = 5 << 5;

/// La cabecera 802.11 de 24 bytes.
fn cabecera(control: u16, duracion: u16, destino: &[u8; 6], propia: &[u8; 6]) -> Vec<u8> {
    let mut h = Vec::with_capacity(26);
    h.extend_from_slice(&control.to_le_bytes());
    h.extend_from_slice(&duracion.to_le_bytes());
    h.extend_from_slice(destino);
    h.extend_from_slice(propia);
    h.extend_from_slice(propia);
    h.extend_from_slice(&[0, 0]);
    h
}

impl Radio {
    pub fn nueva(usb: Box<dyn AparatoUsb>) -> Radio {
        Radio { usb, direccion: [0; 6], canal: (1, 0, 0) }
    }

    fn leer_registro(&self, direccion: u32) -> Result<u32, Fallo> {
        let (pedido, d) = if direccion & CONFIG != 0 { (LEER_CONFIG, direccion & !CONFIG) } else { (LEER, direccion) };
        let p = Pedido { tipo: tipo::FABRICANTE | tipo::APARATO, pedido, valor: (d >> 16) as u16, indice: d as u16 };
        let mut r = [0; 4];
        if self.usb.control_entrada(p, &mut r, PLAZO_MS)? != 4 {
            return Err(Fallo::protocolo(format!("el registro {:#x} contestó incompleto", d)));
        }
        Ok(u32::from_le_bytes(r))
    }

    pub fn escribir_registro(&self, direccion: u32, valor: u32) -> Result<(), Fallo> {
        let (pedido, d) =
            if direccion & CONFIG != 0 { (ESCRIBIR_CONFIG, direccion & !CONFIG) } else { (ESCRIBIR, direccion) };
        let p = Pedido { tipo: tipo::FABRICANTE | tipo::APARATO, pedido, valor: (d >> 16) as u16, indice: d as u16 };
        self.usb.control_salida(p, &valor.to_le_bytes(), PLAZO_MS)
    }

    fn esperar(&self, direccion: u32, mascara: u32, valor: u32, que: &str) -> Result<(), Fallo> {
        for _ in 0..INTENTOS {
            if self.leer_registro(direccion)? & mascara == valor {
                return Ok(());
            }
            dormir(Duracion::desde_ms(10));
        }
        Err(Fallo::nuevo(Causa::PlazoVencido, format!("la radio no terminó de {}", que)))
    }

    fn mandar(&self, m: &[u8]) -> Result<(), Fallo> {
        self.usb.escribir(SALIDA, m, PLAZO_MS)
    }

    fn orden(&self, n: u32, palabras: &[u32], resto: &[u8]) -> Result<(), Fallo> {
        let mut carga: Vec<u8> = palabras.iter().flat_map(|p| p.to_le_bytes()).collect();
        carga.extend_from_slice(resto);
        self.mandar(&orden_de(n, carga))
    }

    fn rafaga(&self, direccion: u32, datos: &[u8]) -> Result<(), Fallo> {
        self.orden(ORDEN_RAFAGA, &[direccion + MEMORIA_WLAN], datos)
    }

    pub fn luz(&self, modo: u32) -> Result<(), Fallo> {
        self.orden(ORDEN_LUZ, &[modo], &[])
    }

    fn fusible(&self, direccion: u16, destino: &mut [u8]) -> Result<(), Fallo> {
        const CONTROL: u32 = 0x0024;
        const PEDIR: u32 = 1 << 30;
        let mut c = self.leer_registro(CONTROL)?;
        c &= !(0x3ff << 16 | 3 << 6);
        c |= PEDIR | u32::from(direccion & !0x0f) << 16;
        self.escribir_registro(CONTROL, c)?;
        self.esperar(CONTROL, PEDIR, 0, "leer su memoria fija")?;
        for (n, trozo) in destino.chunks_mut(4).enumerate() {
            let desde = u32::from(direccion & 0x0c) + 4 * n as u32;
            let v = self.leer_registro(0x0028 + desde)?.to_le_bytes();
            for (d, o) in trozo.iter_mut().zip(v) {
                *d = o;
            }
        }
        Ok(())
    }

    fn parte(&self, base: u32, datos: &[u8]) -> Result<(), Fallo> {
        const TROZO: usize = 0x3800;
        for (n, trozo) in datos.chunks(TROZO).enumerate() {
            let largo = (trozo.len().div_ceil(4) * 4) as u32;
            self.escribir_registro(DMA_DIRECCION | CONFIG, base.wrapping_add((n * TROZO) as u32))?;
            self.escribir_registro(DMA_LARGO | CONFIG, largo << 16)?;
            self.mandar(&orden_de(0, trozo.to_vec()))?;
            self.esperar(DMA_LARGO | CONFIG, u32::MAX, 0xc000_0000 | largo << 16, "recibir el firmware")?;
        }
        Ok(())
    }

    fn cargar_vectores(&self) -> Result<(), Fallo> {
        let p = Pedido { tipo: tipo::FABRICANTE | tipo::APARATO, pedido: MODO, valor: 0x12, indice: 0 };
        self.usb.control_salida(p, &[], PLAZO_MS)
    }

    /// Si ya corre un firmware se reinicia; si no, se le sube el de `bytes`.
    pub fn firmware(&self, bytes: &[u8]) -> Result<bool, Fallo> {
        if self.leer_registro(DMA_DIRECCION | CONFIG)? != 0 {
            let parche = self.leer_registro(0x0130 | CONFIG)?;
            self.escribir_registro(0x0130 | CONFIG, parche & !(1 << 19))?;
            self.cargar_vectores()?;
            self.esperar(DMA_DIRECCION | CONFIG, 0x8000_0000, 0x8000_0000, "reiniciar su firmware")?;
            return Ok(false);
        }
        // Cabecera de 32 bytes: largo de instrucciones y de datos.
        let largo = |p: usize| bytes.get(p..p + 4).and_then(|b| <[u8; 4]>::try_from(b).ok()).map(u32::from_le_bytes);
        let (Some(ilm), Some(dlm)) = (largo(0), largo(4)) else {
            return Err(Fallo::protocolo("el firmware de la radio es demasiado corto"));
        };
        let (ilm, dlm) = (ilm as usize, dlm as usize);
        if Some(bytes.len()) != ilm.checked_add(dlm).and_then(|n| n.checked_add(32)) {
            return Err(Fallo::protocolo("el firmware de la radio no tiene el largo que dice"));
        }
        // DMA por bulk y el motor que copia el firmware.
        self.escribir_registro(0x9018 | CONFIG, 1 << 22 | 1 << 23)?;
        for (r, v) in [(0x0800, 0x01), (0x09a0, 0x0040_0230), (0x09a4, 0x01), (0x09a8, 0x01), (0x09c4, 0x44), (0x0a6c, 0x03)] {
            self.escribir_registro(r, v)?;
        }
        let cuerpo = &bytes[32..];
        self.parte(0x08_0000, &cuerpo[..ilm])?;
        self.parte(0x11_0800, &cuerpo[ilm..])?;
        self.escribir_registro(DMA_DIRECCION | CONFIG, 0)?;
        self.cargar_vectores()?;
        self.esperar(DMA_DIRECCION | CONFIG, 0x01, 0x01, "arrancar su firmware")?;
        Ok(true)
    }

    fn canal(&self, canal: u8, ancho: u8, potencia: u8, explorar: bool) -> Result<(), Fallo> {
        let mut m = [0u8; 20];
        m[0] = canal;
        // Una antena para transmitir y otra para recibir.
        m[4..6].copy_from_slice(&0x0101u16.to_le_bytes());
        m[16] = ancho;
        m[17] = potencia;
        m[18] = u8::from(explorar);
        self.orden(ORDEN_CANAL, &[], &m)
    }

    fn potencia(&self, banda: u8, ancho: u8, grupo: u8) -> Result<u8, Fallo> {
        let (direccion, i) = if ancho == 0 { (0x56, 4) } else { (0x62 + u16::from(grupo) * 5, 5) };
        let mut e = [0u8; 8];
        self.fusible(direccion, &mut e)?;
        let objetivo = e[i];
        let ajuste = e.get(i + usize::from(banda)).copied().unwrap_or(0);
        // El bit 7 dice que hay ajuste y el 6, si suma.
        Ok(match ajuste {
            a if a & 0x80 == 0 => objetivo,
            a if a & 0x40 != 0 => objetivo.saturating_add(a & 0x3f),
            a => objetivo.saturating_sub(a & 0x3f),
        })
    }

    fn canales(&mut self) -> Result<(), Fallo> {
        // Se recorre escuchando todo y se queda en el último.
        self.escribir_registro(FILTRO, 0x01_4f13)?;
        for (canal, banda, ancho, grupo, explorar) in CANALES {
            let potencia = self.potencia(banda, ancho, grupo)?;
            self.canal(canal, ancho, potencia, explorar)?;
            self.canal = (canal, ancho, potencia);
        }
        self.escribir_registro(FILTRO, 0x01_7f17)?;
        let (canal, ancho, potencia) = self.canal;
        self.canal(canal, ancho, potencia, true)?;
        self.orden(ORDEN_ENERGIA, &[0x30], &[])?;
        dormir(Duracion::desde_ms(50));
        self.orden(ORDEN_ENERGIA, &[0x31], &[])?;
        self.canal(canal, ancho, potencia, false)?;
        // Los canales a los que puede saltar, el actual primero.
        let otros = CANALES.iter().map(|c| c.0).filter(|c| *c != canal);
        let mut palabras = alloc::vec![PROPIA_CANALES, 1, u32::from(canal), CANALES.len() as u32 - 1];
        palabras.extend(otros.map(u32::from));
        self.orden(ORDEN_PROPIA, &palabras, &[])
    }

    fn cristal(&self) -> Result<(), Fallo> {
        let mut t = [0u8; 4];
        self.fusible(0x009e, &mut t)?;
        let v = u16::from_le_bytes([t[2], t[3]]);
        let ajuste = match v {
            _ if v & 0xff == 0xff => 0,
            _ if v & 0x80 != 0 => -i32::from(v & 0x7f),
            _ => i32::from(v & 0x7f),
        };
        let mut base = v >> 8;
        if base == 0 || base == 0xff {
            self.fusible(0x003a, &mut t)?;
            base = u16::from(t[2]);
            if base == 0 || base == 0xff {
                base = 0x14;
            }
        }
        let carga = (i32::from(base & 0x7f) + ajuste) as u32;
        let c = self.leer_registro(0x0114 | CONFIG)?;
        self.escribir_registro(0x0114 | CONFIG, (c & !(0x7f << 8)) | carga << 8)?;
        self.escribir_registro(0x0118 | CONFIG, 0x7f << 8)?;
        self.escribir_registro(0x0020, 0x0091_a7ff)
    }

    fn direccion_propia(&mut self) -> Result<(), Fallo> {
        let mut d = [0u8; 6];
        self.fusible(0x0004, &mut d)?;
        // Los mandos solo se conectan a 62:45:bx:xx:xx:xx.
        if d[0] != 0x62 {
            d[..3].copy_from_slice(&[0x62, 0x45, 0xbd]);
        }
        self.direccion = d;
        self.rafaga(0x1008, &d)?;
        self.rafaga(0x1010, &d)?;
        self.orden(ORDEN_PROPIA, &[PROPIA_DIRECCION], &d)
    }

    /// Enciende la radio y la deja emitiendo su baliza, sin emparejar.
    pub fn encender(&mut self) -> Result<(), Fallo> {
        self.orden(ORDEN_FUNCION, &[1, 1], &[])?;
        self.orden(ORDEN_ENERGIA, &[0x31], &[])?;
        self.orden(ORDEN_CARGAR_CR, &[], &[2, 0, 0, 0])?;
        // Reiniciar la banda base y los registros antes de escribirlos.
        self.escribir_registro(CONTROL_MAC, 0x03)?;
        for (r, v) in INICIALES {
            self.escribir_registro(r, v)?;
        }
        self.escribir_registro(TIEMPO_DE_CANAL.0, TIEMPO_DE_CANAL.1)?;
        self.cristal()?;
        self.direccion_propia()?;
        // Que un mando quieto no se desconecte.
        self.orden(ORDEN_PROPIA, &[PROPIA_REPOSO, 64], &[])?;
        for (r, v) in [(0x2320, 0x1836_5efa), (0x2324, 0x1836_5efa), (CONTROL_MAC, 0), (0x0504, 0), (0x050c, 0)] {
            self.escribir_registro(r, v)?;
        }
        // Sensor de temperatura, continua de recepción y filtro RC.
        for (cual, v) in [(2, 0), (3, 1), (4, 0)] {
            self.orden(ORDEN_CALIBRAR, &[cual, v], &[])?;
        }
        self.escribir_registro(CONTROL_MAC, 0x0c)?;
        self.canales()?;
        // El chip pide esta pausa tras cambiar de canal.
        dormir(Duracion::desde_s(1));
        self.baliza(false)
    }

    /// La baliza dice si se están aceptando mandos nuevos.
    pub fn baliza(&self, emparejando: bool) -> Result<(), Fallo> {
        let p = &self.direccion;
        let mut trama = cabecera(0x0080, 0, &[0xff; 6], p);
        // Marca de tiempo (la pone el chip), cada 100 unidades, capacidades.
        trama.extend_from_slice(&[0; 8]);
        trama.extend_from_slice(&100u16.to_le_bytes());
        trama.extend_from_slice(&0xc631u16.to_le_bytes());
        // Elemento vacío y el de Microsoft (00:50:f2).
        trama.extend_from_slice(&[0x00, 0x00, 0xdd, 0x10, 0x00, 0x50, 0xf2, 0x11, 0x01, 0x10]);
        trama.push(u8::from(emparejando));
        trama.extend_from_slice(&[0xa5, 0x30, 0x99, 0, 0, 0, 0, 0, 0]);
        // Con marca de tiempo y número de secuencia del chip.
        let mut b = Vec::from(txwi(0x08, 0x02, 0, trama.len()));
        b.extend_from_slice(&trama);
        self.rafaga(BALIZA, &b)?;
        // Transmitir baliza, TBTT, modo punto de acceso y el reloj.
        self.escribir_registro(TIEMPO_BALIZA, 1 << 20 | 1 << 19 | 3 << 17 | 1 << 16 | 0x0640)
    }

    /// Una trama de gestión con su descriptor, por la cola de datos.
    fn gestion(&self, trama: &[u8]) -> Result<(), Fallo> {
        let mut b = Vec::from(txwi(DENSIDAD, 0x01, 0xff, trama.len()));
        b.extend_from_slice(trama);
        // Puerto WLAN, cola EDCA, sin clave y trama 802.11.
        self.mandar(&mensaje(2 << 25 | 1 << 24 | 1 << 19, b))
    }

    /// Contesta a un mando que pide emparejarse.
    pub fn emparejar(&self, mando: &[u8; 6]) -> Result<(), Fallo> {
        let mut t = cabecera(0x0070, 0, mando, &self.direccion);
        t.extend_from_slice(&[0x70, 0x02, 0x00, 0x45, 0x55, 0x01, 0x0f, 0x8f, 0xff, 0x87, 0x1f]);
        self.gestion(&t)
    }

    /// Admite al mando en el puesto `wcid` (de 1 en adelante).
    pub fn asociar(&self, wcid: u8, mando: &[u8; 6]) -> Result<(), Fallo> {
        self.rafaga(WCID_DIRECCION + u32::from(wcid) * 8, mando)?;
        self.orden(ORDEN_PROPIA, &[PROPIA_ALTA], &[wcid.wrapping_sub(1), 0, 0, 0, 0x40, 0x1f, 0, 0])?;
        let mut t = cabecera(0x0010, 0, mando, &self.direccion);
        // Capacidades, estado y número de asociación, y ocho ceros.
        t.extend_from_slice(&[0, 0, 0x10, 0x01, 0x00, 0x0f]);
        t.extend_from_slice(&[0; 8]);
        self.gestion(&t)
    }

    pub fn olvidar(&self, wcid: u8) -> Result<(), Fallo> {
        let w = u32::from(wcid);
        self.orden(ORDEN_PROPIA, &[PROPIA_BAJA], &[wcid.wrapping_sub(1), 0, 0, 0])?;
        self.rafaga(WCID_DIRECCION + w * 8, &[0; 6])?;
        self.rafaga(WCID_IV + w * 8, &[0; 8])?;
        self.rafaga(WCID_ATRIBUTOS + w * 4, &[0; 4])?;
        self.rafaga(WCID_CLAVE + w * 32, &[0; 16])
    }

    /// Un paquete GIP hacia el mando del puesto `wcid`.
    pub fn datos(&self, wcid: u8, mando: &[u8; 6], gip: &[u8]) -> Result<(), Fallo> {
        // Datos con QoS desde el punto de acceso, 144 µs.
        let mut h = cabecera(0x0288, 144, mando, &self.direccion);
        h.extend_from_slice(&[0, 0]);
        let w = wcid.wrapping_sub(1);
        let mut b = alloc::vec![0, 0, 0, w, 0, 0, 0, 0];
        b.extend_from_slice(&txwi(DENSIDAD, 0x01, w, h.len() + gip.len()));
        b.extend_from_slice(&h);
        b.extend_from_slice(&[0, 0]);
        b.extend_from_slice(gip);
        self.mandar(&orden_de(0, b))
    }

    pub fn apagar(&self) -> Result<(), Fallo> {
        self.escribir_registro(CONTROL_MAC, 0)?;
        self.orden(ORDEN_ENERGIA, &[0x30], &[])
    }
}
