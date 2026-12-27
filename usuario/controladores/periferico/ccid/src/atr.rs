//! La respuesta al encendido de una tarjeta (ISO/IEC 7816-3): con qué
//! protocolo y a qué velocidad quiere hablar.

use alloc::format;
use alloc::vec::Vec;

use controlador::Fallo;

/// Fi y Di de la ISO/IEC 7816-3 según las dos mitades de TA1; 0, reservado.
const TABLA_F: [u32; 16] = [372, 372, 558, 744, 1116, 1488, 1860, 0, 0, 512, 768, 1024, 1536, 2048, 0, 0];
const TABLA_D: [u32; 16] = [0, 1, 2, 4, 8, 16, 32, 64, 12, 20, 0, 0, 0, 0, 0, 0];

/// TA1 sin indicar: Fi 372, Di 1.
pub const TA1_DE_FABRICA: u8 = 0x11;

pub struct Atr {
    /// Convención inversa (TS = 3F).
    pub inversa: bool,
    /// Los protocolos que ofrece, en su orden; el primero es el de partida.
    pub protocolos: Vec<u8>,
    pub ta1: Option<u8>,
    /// Si está, la tarjeta está en modo específico: no admite PPS.
    pub ta2: Option<u8>,
    /// Tiempo de guarda extra.
    pub tc1: Option<u8>,
    /// Espera de trabajo de T=0.
    pub tc2: Option<u8>,
    pub ifsc: Option<u8>,
    pub bwi_cwi: Option<u8>,
    /// T=1 con CRC en vez de LRC.
    pub crc: bool,
}

impl Atr {
    pub fn leer(atr: &[u8]) -> Result<Atr, Fallo> {
        let malo = || Fallo::protocolo(format!("la tarjeta contestó un ATR mal formado: {:02x?}", atr));
        let (inversa, t0) = match atr {
            [0x3b, t0, ..] => (false, *t0),
            [0x3f, t0, ..] => (true, *t0),
            _ => return Err(malo()),
        };
        let mut a = Atr {
            inversa,
            protocolos: Vec::new(),
            ta1: None,
            ta2: None,
            tc1: None,
            tc2: None,
            ifsc: None,
            bwi_cwi: None,
            crc: false,
        };
        let historicos = usize::from(t0 & 0x0f);
        let (mut pos, mut y, mut t, mut grupo) = (2usize, t0 >> 4, 0u8, 1u32);
        let (mut hay_tck, mut t1_visto) = (false, false);
        loop {
            let mut byte = |presente: bool| -> Result<Option<u8>, Fallo> {
                if !presente {
                    return Ok(None);
                }
                let v = *atr.get(pos).ok_or_else(malo)?;
                pos += 1;
                Ok(Some(v))
            };
            let ta = byte(y & 1 != 0)?;
            let tb = byte(y & 2 != 0)?;
            let tc = byte(y & 4 != 0)?;
            let td = byte(y & 8 != 0)?;
            match grupo {
                1 => (a.ta1, a.tc1) = (ta, tc),
                2 => (a.ta2, a.tc2) = (ta, tc),
                // Desde el tercero, los del primer grupo de T=1.
                _ if t == 1 && !t1_visto => {
                    t1_visto = true;
                    a.ifsc = ta;
                    a.bwi_cwi = tb;
                    a.crc = tc.is_some_and(|v| v & 1 != 0);
                }
                _ => {}
            }
            let Some(td) = td else { break };
            t = td & 0x0f;
            y = td >> 4;
            hay_tck |= t != 0;
            // T=15 no es un protocolo, sino datos globales.
            if t != 15 && !a.protocolos.contains(&t) {
                a.protocolos.push(t);
            }
            grupo += 1;
            if grupo > 8 {
                return Err(malo());
            }
        }
        if a.protocolos.is_empty() {
            a.protocolos.push(0);
        }
        let largo = pos + historicos + usize::from(hay_tck);
        if atr.len() < largo {
            return Err(malo());
        }
        // TCK hace que la suma de todo desde T0 dé cero.
        if hay_tck && atr.get(1..largo).is_some_and(|r| r.iter().fold(0, |x, b| x ^ b) != 0) {
            return Err(Fallo::protocolo("el ATR de la tarjeta tiene mal su comprobación"));
        }
        Ok(a)
    }

    /// La velocidad en baudios que pide `ta1` con ese reloj; `None` si usa
    /// valores reservados.
    pub fn velocidad(ta1: u8, reloj_khz: u32) -> Option<u32> {
        let f = TABLA_F[usize::from(ta1 >> 4)];
        let d = TABLA_D[usize::from(ta1 & 0x0f)];
        if f == 0 || d == 0 {
            return None;
        }
        u32::try_from(u64::from(reloj_khz) * 1000 * u64::from(d) / u64::from(f)).ok()
    }
}
