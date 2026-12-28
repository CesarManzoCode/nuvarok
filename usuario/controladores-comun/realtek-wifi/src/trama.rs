//! Lo que un controlador necesita leer de una cabecera 802.11 (IEEE 802.11,
//! «frame format»): tipo, direcciones, secuencia y TID.

/// Tipos del campo de control (bits 2 y 3).
pub const GESTION: u8 = 0;
pub const CONTROL: u8 = 1;
pub const DATOS: u8 = 2;

#[derive(Clone, Copy, Debug, Default)]
pub struct Cabecera {
    pub tipo: u8,
    pub subtipo: u8,
    pub a_ds: bool,
    pub de_ds: bool,
    pub protegida: bool,
    pub dir1: [u8; 6],
    pub dir2: [u8; 6],
    pub secuencia: u16,
    /// El del campo de QoS.
    pub tid: Option<u8>,
    /// Bytes de la cabecera (con QoS y HT si los hay).
    pub largo: usize,
}

impl Cabecera {
    pub fn de(t: &[u8]) -> Option<Cabecera> {
        let (&c0, &c1) = (t.first()?, t.get(1)?);
        let mut c = Cabecera {
            tipo: (c0 >> 2) & 3,
            subtipo: c0 >> 4,
            a_ds: c1 & 1 != 0,
            de_ds: c1 & 2 != 0,
            protegida: c1 & 0x40 != 0,
            largo: 10,
            ..Cabecera::default()
        };
        c.dir1.copy_from_slice(t.get(4..10)?);
        if let Some(d) = t.get(10..16) {
            c.dir2.copy_from_slice(d);
            c.largo = 16;
        }
        if c.tipo == CONTROL {
            return Some(c);
        }
        c.secuencia = u16::from_le_bytes([*t.get(22)?, *t.get(23)?]) >> 4;
        c.largo = 24;
        if c.tipo == DATOS {
            if c.a_ds && c.de_ds {
                c.largo = 30;
            }
            if c.subtipo & 8 != 0 {
                c.tid = Some(t.get(c.largo)? & 0x0f);
                c.largo += 2;
                if c1 & 0x80 != 0 {
                    c.largo += 4;
                }
            }
        }
        (t.len() >= c.largo).then_some(c)
    }

    pub fn de_grupo(&self) -> bool {
        self.dir1[0] & 1 != 0
    }
}
