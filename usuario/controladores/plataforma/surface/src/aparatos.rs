//! El teclado, el panel táctil y lo demás que las Surface llevan por el SAM en
//! vez de por USB o I²C: se publican como aparatos HID del bus `sam-hid` y los
//! interpreta la familia de entrada. Las Laptop 1 y 2 tienen un teclado con
//! órdenes propias, más antiguas. Fuentes: I-116.

use alloc::vec::Vec;

use controlador::remoto::hid::PedidoHid;
use controlador::{Causa, Fallo};
use marcas::{le16, le32};

use crate::sam::{Destino, Mensaje, Sam};

pub const HID: u8 = 0x15;
pub const TECLADO_VIEJO: u8 = 0x08;

// Órdenes de la categoría HID.
const SALIDA: u8 = 0x01;
const PEDIR_CARACTERISTICA: u8 = 0x02;
const PONER_CARACTERISTICA: u8 = 0x03;
const DESCRIPTOR: u8 = 0x04;
// Órdenes del teclado viejo.
const VIEJO_DESCRIPTOR: u8 = 0x00;
const VIEJO_MAYUSCULAS: u8 = 0x01;
const VIEJO_SUCESO: u8 = 0x03;
const VIEJO_SUCESO_DE_ATAJOS: u8 = 0x04;
const VIEJO_CARACTERISTICA: u8 = 0x0b;
const LARGO_VIEJO_CARACTERISTICA: usize = 7;
// Entradas del descriptor.
const DE_HID: u8 = 0;
const DE_INFORMES: u8 = 1;
const DE_ATRIBUTOS: u8 = 2;
const LARGO_HID: usize = 9;
const LARGO_ATRIBUTOS: usize = 32;
/// La cabecera de un trozo (entrada, desde, largo, fin) y lo que cabe detrás.
const CABECERA_DE_TROZO: usize = 10;
const TROZO: usize = 0x76;
const DESCRIPTOR_MAXIMO: usize = 4096;
/// Página de luces, Bloq Mayús.
const USO_MAYUSCULAS: u32 = 0x0008_0002;

pub struct Aparato {
    /// Quién (1 el SAM, 2 el controlador del teclado) y cuál de los suyos.
    pub quien: u8,
    pub instancia: u8,
    /// Con las órdenes del teclado de las Laptop 1 y 2.
    pub viejo: bool,
    fabricante: u16,
    producto: u16,
    version: u16,
    descriptor: Vec<u8>,
    /// Sus sucesos están pedidos.
    pub escuchado: bool,
}

impl Aparato {
    pub fn id(&self) -> u16 {
        u16::from(self.quien) << 8 | u16::from(self.instancia)
    }

    pub fn categoria(&self) -> u8 {
        if self.viejo { TECLADO_VIEJO } else { HID }
    }

    pub fn nombre(&self) -> &'static str {
        match self.instancia {
            0 | 1 => "teclado",
            2 => "portalápiz",
            6 => "sensores",
            _ => "panel",
        }
    }

    fn destino(&self, orden: u8) -> Destino {
        Destino { categoria: self.categoria(), quien: self.quien, instancia: self.instancia, orden }
    }

    /// Si el mensaje es un informe de entrada suyo.
    pub fn es_informe(&self, m: &Mensaje) -> bool {
        m.categoria == self.categoria()
            && m.quien == self.quien
            && m.instancia == self.instancia
            && if self.viejo { matches!(m.orden, VIEJO_SUCESO | VIEJO_SUCESO_DE_ATAJOS) } else { m.orden == 0 }
    }

    /// El aparato en ese lugar, si contesta.
    pub fn buscar(sam: &mut Sam, quien: u8, instancia: u8, viejo: bool) -> Result<Aparato, Fallo> {
        let mut a = Aparato {
            quien,
            instancia,
            viejo,
            fabricante: 0,
            producto: 0,
            version: 0,
            descriptor: Vec::new(),
            escuchado: false,
        };
        let hid = a.leer_entrada(sam, DE_HID, LARGO_HID)?;
        if hid.first() != Some(&(LARGO_HID as u8)) {
            return Err(Fallo::protocolo("descriptor HID que no lo es"));
        }
        let largo = usize::from(le16(&hid, 7).unwrap_or(0));
        if !(1..=DESCRIPTOR_MAXIMO).contains(&largo) {
            return Err(Fallo::protocolo("descriptor de informes de largo imposible"));
        }
        a.descriptor = a.leer_entrada(sam, DE_INFORMES, largo)?;
        let atributos = a.leer_entrada(sam, DE_ATRIBUTOS, LARGO_ATRIBUTOS)?;
        a.fabricante = le16(&atributos, 4).unwrap_or(0);
        a.producto = le16(&atributos, 6).unwrap_or(0);
        a.version = le16(&atributos, 8).unwrap_or(0);
        Ok(a)
    }

    /// Una entrada del descriptor, de `largo` bytes justos.
    fn leer_entrada(&self, sam: &mut Sam, entrada: u8, largo: usize) -> Result<Vec<u8>, Fallo> {
        if self.viejo {
            let r = sam.sondear(self.destino(VIEJO_DESCRIPTOR), &[entrada])?;
            return if r.len() == largo { Ok(r) } else { Err(Fallo::protocolo("descriptor de otro largo")) };
        }
        let mut v = Vec::with_capacity(largo);
        // Con tope, por si nunca dice que acabó.
        for _ in 0..=DESCRIPTOR_MAXIMO / TROZO {
            if v.len() >= largo {
                break;
            }
            let mut carga = [0u8; CABECERA_DE_TROZO + TROZO];
            carga[0] = entrada;
            carga[1..5].copy_from_slice(&(v.len() as u32).to_le_bytes());
            carga[5..9].copy_from_slice(&(TROZO as u32).to_le_bytes());
            let r = sam.sondear(self.destino(DESCRIPTOR), &carga)?;
            let desde = le32(&r, 1).map(|x| x as usize);
            let n = le32(&r, 5).map(|x| x as usize);
            let (Some(desde), Some(n)) = (desde, n) else {
                return Err(Fallo::protocolo("trozo de descriptor corto"));
            };
            if desde != v.len() || n == 0 || n > TROZO {
                return Err(Fallo::protocolo("trozo de descriptor que no cuadra"));
            }
            let n = n.min(largo - v.len());
            let datos = r.get(CABECERA_DE_TROZO..CABECERA_DE_TROZO + n);
            v.extend_from_slice(datos.ok_or_else(|| Fallo::protocolo("trozo de descriptor cortado"))?);
            if r.get(9) != Some(&0) {
                break;
            }
        }
        if v.len() == largo { Ok(v) } else { Err(Fallo::protocolo("descriptor incompleto")) }
    }

    /// Lo que pide quien lo tomó, salvo empezar, que lo hace quien lleva los
    /// sucesos.
    pub fn pedir(&self, sam: &mut Sam, pedido: &PedidoHid) -> Result<Vec<u8>, Fallo> {
        match pedido {
            PedidoHid::Descripcion => {
                let mut v = Vec::with_capacity(6 + self.descriptor.len());
                for x in [self.fabricante, self.producto, self.version] {
                    v.extend_from_slice(&x.to_le_bytes());
                }
                v.extend_from_slice(&self.descriptor);
                Ok(v)
            }
            PedidoHid::Pedir { tipo: 3, id, largo } => {
                let mut r = if self.viejo {
                    let r = sam.pedir(self.destino(VIEJO_CARACTERISTICA), &[0], true)?;
                    if r.len() != LARGO_VIEJO_CARACTERISTICA || r.first() != Some(id) {
                        return Err(Fallo::no_soportado("esa característica en este teclado"));
                    }
                    r
                } else {
                    sam.pedir(self.destino(PEDIR_CARACTERISTICA), &[*id], true)?
                };
                r.truncate(usize::from(*largo));
                Ok(r)
            }
            PedidoHid::Poner { tipo, id, datos } if self.viejo => {
                if *tipo != 2 {
                    return Err(Fallo::no_soportado("este teclado solo admite la luz de mayúsculas"));
                }
                let encendida = self.mayusculas(*id, datos)?;
                sam.pedir(self.destino(VIEJO_MAYUSCULAS), &[u8::from(encendida)], false)
            }
            PedidoHid::Poner { tipo, id, datos } => {
                let orden = match tipo {
                    2 => SALIDA,
                    3 => PONER_CARACTERISTICA,
                    _ => return Err(Fallo::no_soportado("poner un informe de entrada")),
                };
                // El SAM quiere el número por delante, aunque sea 0.
                let mut carga = Vec::with_capacity(datos.len() + 1);
                if *id == 0 {
                    carga.push(0);
                }
                carga.extend_from_slice(datos);
                sam.pedir(self.destino(orden), &carga, false)
            }
            _ => Err(Fallo::no_soportado("ese pedido")),
        }
    }

    /// El bit de Bloq Mayús de un informe de luces.
    fn mayusculas(&self, id: u8, datos: &[u8]) -> Result<bool, Fallo> {
        let d = hid::Descriptor::analizar(&self.descriptor)?;
        for c in d.campos.iter().filter(|c| c.tipo == hid::TipoInforme::Salida && c.id == id) {
            if let Some(i) = (0..c.cuenta).find(|i| c.uso_numero(*i) == Some(USO_MAYUSCULAS)) {
                let bit = c.inicio as usize + i as usize * c.bits as usize;
                let byte = datos.get(usize::from(d.numerados) + bit / 8);
                return byte.map(|b| b & (1 << (bit % 8)) != 0).ok_or_else(|| Fallo::protocolo("informe de luces corto"));
            }
        }
        Err(Fallo::nuevo(Causa::NoSoportado, "ese informe no lleva la luz de mayúsculas"))
    }
}
