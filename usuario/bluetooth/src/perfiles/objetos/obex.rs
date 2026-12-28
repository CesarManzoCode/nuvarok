//! OBEX (IrDA, con lo que le pone GOEP): paquetes `[código][largo, 2][…]` con
//! cabeceras cuyo identificador dice en sus dos bits altos cómo viene.

use alloc::string::String;
use alloc::vec::Vec;

pub mod codigo {
    pub const CONECTAR: u8 = 0x80;
    pub const DESCONECTAR: u8 = 0x81;
    pub const PONER: u8 = 0x02;
    pub const TRAER: u8 = 0x03;
    pub const RUTA: u8 = 0x85;
    pub const ABORTAR: u8 = 0xff;
    /// El bit del último paquete de una petición.
    pub const FINAL: u8 = 0x80;
    pub const CONTINUA: u8 = 0x90;
    pub const BIEN: u8 = 0xa0;
    pub const MAL_PEDIDO: u8 = 0xc0;
    pub const PROHIBIDO: u8 = 0xc3;
    pub const NO_ENCONTRADO: u8 = 0xc4;
    pub const FALLO_PROPIO: u8 = 0xd0;
    pub const SIN_HACER: u8 = 0xd1;
}

pub mod cabecera {
    pub const NOMBRE: u8 = 0x01;
    pub const TIPO: u8 = 0x42;
    pub const LARGO: u8 = 0xc3;
    pub const DESTINO: u8 = 0x46;
    pub const CUERPO: u8 = 0x48;
    pub const FIN_DE_CUERPO: u8 = 0x49;
    pub const QUIEN: u8 = 0x4a;
    pub const CONEXION: u8 = 0xcb;
    pub const PARAMETROS: u8 = 0x4c;
}

/// Lo que se ofrece y se acepta como paquete más largo.
pub const MAXIMO: usize = 8192;
/// El mínimo que todo el mundo admite (OBEX).
pub const MINIMO: usize = 255;

/// Junta lo que llega a trozos.
#[derive(Default)]
pub struct Armador(Vec<u8>);

impl Armador {
    pub fn agregar(&mut self, datos: &[u8]) {
        self.0.extend_from_slice(datos);
    }

    /// El siguiente paquete entero: `(código, lo que sigue al largo)`. `Err` si
    /// el flujo ya no se puede entender.
    pub fn siguiente(&mut self) -> Result<Option<(u8, Vec<u8>)>, &'static str> {
        let Some(&[c, a, b]) = self.0.first_chunk::<3>() else { return Ok(None) };
        let largo = usize::from(u16::from_be_bytes([a, b]));
        if !(3..=MAXIMO).contains(&largo) {
            self.0.clear();
            return Err("paquete OBEX de un largo imposible");
        }
        if self.0.len() < largo {
            return Ok(None);
        }
        let cuerpo = self.0[3..largo].to_vec();
        self.0.drain(..largo);
        Ok(Some((c, cuerpo)))
    }
}

/// Las cabeceras de un paquete: identificador y contenido (sin el largo).
pub fn cabeceras(mut d: &[u8]) -> impl Iterator<Item = (u8, &[u8])> {
    core::iter::from_fn(move || {
        let (&id, resto) = d.split_first()?;
        let (valor, sigue) = match id >> 6 {
            0 | 1 => {
                let (&[a, b], resto) = resto.split_first_chunk::<2>()?;
                let n = usize::from(u16::from_be_bytes([a, b])).checked_sub(3)?;
                (resto.get(..n)?, &resto[n..])
            }
            2 => (resto.get(..1)?, &resto[1..]),
            _ => (resto.get(..4)?, &resto[4..]),
        };
        d = sigue;
        Some((id, valor))
    })
}

pub fn buscar(d: &[u8], id: u8) -> Option<&[u8]> {
    cabeceras(d).find(|(i, _)| *i == id).map(|(_, v)| v)
}

/// El nombre, que viaja en UTF-16 con el más significativo primero y un cero.
pub fn texto(v: &[u8]) -> String {
    let unidades = v.chunks_exact(2).map(|b| u16::from_be_bytes([b[0], b[1]])).take_while(|&u| u != 0);
    char::decode_utf16(unidades).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)).collect()
}

/// Arma un paquete.
pub struct Paquete(Vec<u8>);

impl Paquete {
    pub fn nuevo(codigo: u8) -> Paquete {
        Paquete(Vec::from([codigo, 0, 0]))
    }

    /// Bytes fijos tras el largo (los de CONNECT y SETPATH).
    pub fn fijos(mut self, b: &[u8]) -> Paquete {
        self.0.extend_from_slice(b);
        self
    }

    /// Una cabecera de secuencia de bytes.
    pub fn bytes(mut self, id: u8, v: &[u8]) -> Paquete {
        let largo = v.len().saturating_add(3).min(usize::from(u16::MAX));
        self.0.push(id);
        self.0.extend_from_slice(&(largo as u16).to_be_bytes());
        self.0.extend_from_slice(&v[..largo - 3]);
        self
    }

    pub fn nombre(self, v: &str) -> Paquete {
        let mut b: Vec<u8> = v.encode_utf16().flat_map(u16::to_be_bytes).collect();
        // Un nombre vacío va sin el cero.
        if !b.is_empty() {
            b.extend_from_slice(&[0, 0]);
        }
        self.bytes(cabecera::NOMBRE, &b)
    }

    /// El tipo MIME, terminado en cero.
    pub fn tipo(self, v: &str) -> Paquete {
        let mut b = Vec::from(v.as_bytes());
        b.push(0);
        self.bytes(cabecera::TIPO, &b)
    }

    pub fn numero(mut self, id: u8, v: u32) -> Paquete {
        self.0.push(id);
        self.0.extend_from_slice(&v.to_be_bytes());
        self
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn cerrar(mut self) -> Vec<u8> {
        let n = (self.0.len().min(usize::from(u16::MAX)) as u16).to_be_bytes();
        self.0[1..3].copy_from_slice(&n);
        self.0
    }
}

/// Un nombre que mandó el otro y sirve como nombre de archivo aquí: sin
/// barras, ni `.` ni `..`, ni controles, ni más largo que lo que admite el disco.
pub fn nombre_seguro(n: &str) -> Option<&str> {
    let bien = !n.is_empty() && n != "." && n != ".." && n.len() <= 255 && !n.chars().any(|c| c == '/' || c.is_control());
    bien.then_some(n)
}
