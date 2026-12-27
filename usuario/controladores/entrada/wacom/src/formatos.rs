//! La lectura de cada informe de Wacom: lápiz, teclas de la tableta y dedos.
//! El largo del informe (con su número) y el número dicen de qué es.

use alloc::vec::Vec;

use controlador::familias::entrada::{Contacto, Lapiz, Salida, Suceso, boton, eje};
use tactil::{Dedos, contacto};

use crate::modelos::{self, Formato, Modelo, Pad};

pub const LAPIZ: u16 = 1;
pub const TACTO: u16 = 2;
/// El ratón o la lente que se usan sobre la tableta.
pub const RATON: u16 = 3;

pub const BOTONES_RATON: [u16; 5] = [boton::IZQUIERDO, boton::DERECHO, boton::MEDIO, boton::ATRAS, boton::ADELANTE];

/// Espacios de contactos que se recuerdan.
const ESPACIOS: usize = 16;

pub struct Estado {
    pub hay_lapiz: bool,
    pub hay_tacto: bool,
    /// Extensión de la superficie de dedos.
    pub tacto: (i32, i32),
    pluma: Lapiz,
    /// El número de la herramienta presente.
    herramienta: u32,
    /// La herramienta es un ratón o una lente.
    raton: bool,
    /// Ya se vio uno: se anuncia como un aparato más.
    pub hay_raton: bool,
    /// Sus botones apretados, en el orden de `BOTONES_RATON`.
    del_raton: u8,
    teclas: u32,
    ejes: [i32; 2],
    dedos: Dedos,
    /// Los contactos puestos, por su número.
    puestos: [Option<Contacto>; ESPACIOS],
    /// Contactos que quedan por llegar en los siguientes paquetes.
    faltan: usize,
    apretado: u8,
}

fn le(b: &[u8], i: usize) -> i32 {
    b.get(i..i + 2).map_or(0, |v| i32::from(u16::from_le_bytes([v[0], v[1]])))
}

fn be(b: &[u8], i: usize) -> i32 {
    b.get(i..i + 2).map_or(0, |v| i32::from(u16::from_be_bytes([v[0], v[1]])))
}

impl Estado {
    pub fn nuevo(hay_lapiz: bool, hay_tacto: bool, tacto: (i32, i32)) -> Estado {
        Estado {
            hay_lapiz,
            hay_tacto,
            tacto,
            pluma: Lapiz::default(),
            herramienta: 0,
            raton: false,
            hay_raton: false,
            del_raton: 0,
            teclas: 0,
            ejes: [0; 2],
            dedos: Dedos::default(),
            puestos: [None; ESPACIOS],
            faltan: 0,
            apretado: 0,
        }
    }

    pub fn olvidar(&mut self) {
        self.pluma = Lapiz::default();
        self.raton = false;
        self.del_raton = 0;
        self.teclas = 0;
        self.ejes = [0; 2];
        self.dedos.olvidar();
        self.puestos = [None; ESPACIOS];
        self.faltan = 0;
        self.apretado = 0;
    }

    /// Pone la posición (en unidades de la tableta) y la presión (cruda).
    fn lugar(&mut self, m: &Modelo, x: i32, y: i32, presion: i32) {
        let (izquierda, arriba, derecha, abajo) = m.margen;
        self.pluma.x = x.saturating_sub(izquierda).clamp(0, (m.x_max - izquierda - derecha).max(0));
        self.pluma.y = y.saturating_sub(arriba).clamp(0, (m.y_max - arriba - abajo).max(0));
        let maxima = i64::from(m.presion.max(1));
        self.pluma.presion = (i64::from(presion).clamp(0, maxima) * 65535 / maxima) as u16;
    }

    fn botones(&mut self, primero: bool, segundo: bool) {
        self.pluma.botones = u8::from(primero) | u8::from(segundo) << 1;
    }

    fn dar(&mut self, salida: &mut Salida) {
        self.hay_lapiz = true;
        salida.push((LAPIZ, Suceso::Lapiz(self.pluma)));
    }

    /// El lápiz se fue.
    fn fuera(&mut self, salida: &mut Salida) {
        if self.pluma.cerca {
            self.pluma = Lapiz { x: self.pluma.x, y: self.pluma.y, serie: self.pluma.serie, ..Lapiz::default() };
            self.dar(salida);
        }
    }

    /// Las teclas de la tableta, un bit por cada una.
    fn teclas(&mut self, mascara: u32, salida: &mut Salida) {
        for i in 0..21u16 {
            if (mascara ^ self.teclas) & 1 << i != 0 {
                let s = Suceso::Boton { codigo: boton::GENERICO + i, presionado: mascara & 1 << i != 0 };
                salida.push((LAPIZ, s));
            }
        }
        self.teclas = mascara;
    }

    fn eje(&mut self, n: usize, codigo: u16, valor: i32, salida: &mut Salida) {
        if self.ejes[n] != valor {
            self.ejes[n] = valor;
            salida.push((LAPIZ, Suceso::Eje { eje: codigo, valor }));
        }
    }

    pub fn informe(&mut self, m: &Modelo, b: &[u8], salida: &mut Salida) {
        if b.len() < 2 {
            return;
        }
        match m.formato {
            Formato::Penpartner => self.penpartner(m, b, salida),
            Formato::Pl => self.pl(m, b, salida),
            Formato::Ptu => self.ptu(m, b, salida),
            Formato::Dtu => self.dtu(m, b, salida),
            Formato::Dtus => self.dtus(m, b, salida),
            Formato::Graphire => self.graphire(m, b, salida),
            Formato::Intuos => match b.len() {
                64 => self.bpt3(m, b, salida),
                _ => self.intuos(m, b, salida),
            },
            Formato::Bamboo => match b.len() {
                20 => self.bpt(b, salida),
                64 => self.bpt3(m, b, salida),
                9 | 10 => self.bamboo(m, b, salida),
                _ => {}
            },
            Formato::Tpc => self.tpc(m, b, salida),
            Formato::Toque24 => self.toques(b, 61, 4, 14, 6, salida),
            Formato::Toque27 => self.toques(b, 63, 10, 6, 4, salida),
        }
    }

    fn penpartner(&mut self, m: &Modelo, b: &[u8], salida: &mut Salida) {
        if b.len() < 7 || !matches!(b[0], 1 | 2) {
            return;
        }
        if b[0] == 1 && b[5] & 0x80 == 0 {
            return self.fuera(salida);
        }
        let presion = i32::from(b[6] as i8) + 127;
        self.lugar(m, le(b, 1), le(b, 3), presion);
        self.pluma.cerca = true;
        self.pluma.borrador = b[0] == 1 && b[5] & 0x20 != 0;
        self.pluma.tocando = if b[0] == 1 { presion > 0 } else { presion > 47 && b[5] & 0x20 == 0 };
        self.botones(b[5] & 0x40 != 0, false);
        self.dar(salida);
    }

    fn pl(&mut self, m: &Modelo, b: &[u8], salida: &mut Salida) {
        if b.len() < 8 || b[0] != 2 {
            return;
        }
        if b[1] & 0x40 == 0 {
            return self.fuera(salida);
        }
        let mut presion = i32::from(((b[7] << 1) | ((b[4] >> 2) & 1)) as i8);
        if m.presion > 255 {
            presion = (presion << 1) | i32::from((b[4] >> 6) & 1);
        }
        presion += (m.presion + 1) / 2;
        let x = i32::from(b[3]) | i32::from(b[2]) << 7 | i32::from(b[1] & 3) << 14;
        let y = i32::from(b[6]) | i32::from(b[5]) << 7 | i32::from(b[4] & 3) << 14;
        self.lugar(m, x, y, presion);
        self.pluma.cerca = true;
        self.pluma.borrador = b[4] & 0x20 != 0;
        self.pluma.tocando = b[4] & 0x08 != 0;
        self.botones(b[4] & 0x10 != 0, false);
        self.dar(salida);
    }

    fn ptu(&mut self, m: &Modelo, b: &[u8], salida: &mut Salida) {
        if b.len() < 8 || b[0] != 2 {
            return;
        }
        if b[1] & 0x20 == 0 {
            return self.fuera(salida);
        }
        let goma = b[1] & 0x04 != 0;
        self.lugar(m, le(b, 2), le(b, 4), le(b, 6));
        self.pluma.cerca = true;
        self.pluma.borrador = goma;
        self.pluma.tocando = b[1] & if goma { 0x08 } else { 0x01 } != 0;
        self.botones(b[1] & 0x02 != 0, b[1] & 0x10 != 0);
        self.dar(salida);
    }

    /// El paquete de lápiz de DTU y de los digitalizadores de portátil.
    fn dtu(&mut self, m: &Modelo, b: &[u8], salida: &mut Salida) {
        if b.len() < 8 {
            return;
        }
        if b[1] & 0x20 == 0 {
            return self.fuera(salida);
        }
        if !self.pluma.cerca {
            self.pluma.borrador = b[1] & 0x0c != 0;
        }
        let presion = i32::from(b[7] & if m.formato == Formato::Tpc { 0x07 } else { 0x01 }) << 8 | i32::from(b[6]);
        self.lugar(m, le(b, 2), le(b, 4), presion);
        self.pluma.cerca = true;
        self.pluma.tocando = b[1] & 0x05 != 0;
        self.botones(b[1] & 0x02 != 0, b[1] & 0x10 != 0);
        self.dar(salida);
    }

    fn dtus(&mut self, m: &Modelo, b: &[u8], salida: &mut Salida) {
        match b[0] {
            21 => self.teclas(u32::from(b[1] & 0x0f), salida),
            17 if b.len() >= 7 => {
                if b[1] & 0x80 == 0 {
                    return self.fuera(salida);
                }
                match (b[1] >> 3) & 3 {
                    1 => self.pluma.borrador = true,
                    2 => self.pluma.borrador = false,
                    _ => {}
                }
                let presion = i32::from(b[1] & 3) << 8 | i32::from(b[2]);
                self.lugar(m, be(b, 3), be(b, 5), presion);
                self.pluma.cerca = true;
                self.pluma.tocando = presion > 10;
                self.botones(b[1] & 0x20 != 0, b[1] & 0x40 != 0);
                self.dar(salida);
            }
            _ => {}
        }
    }

    fn graphire(&mut self, m: &Modelo, b: &[u8], salida: &mut Salida) {
        if b.len() < 8 || b[0] != 2 {
            return;
        }
        if b[1] & 0x80 != 0 {
            // 2 y 3 son el ratón de la tableta.
            let tipo = (b[1] >> 5) & 3;
            if tipo < 2 {
                self.lugar(m, le(b, 2), le(b, 4), i32::from(b[6]) | i32::from(b[7] & 3) << 8);
                self.pluma.cerca = true;
                self.pluma.borrador = tipo == 1;
                self.pluma.tocando = b[1] & 0x01 != 0;
                self.botones(b[1] & 0x02 != 0, b[1] & 0x04 != 0);
                self.dar(salida);
            }
        } else {
            self.fuera(salida);
        }
        match m.pad {
            Pad::G4 => self.teclas(u32::from(b[7] >> 6) & 3, salida),
            Pad::Mo if b.len() >= 9 => {
                self.teclas(u32::from(b[7] >> 3) & 0x0f, salida);
                self.eje(0, eje::DIAL, i32::from(b[8] & 0x7f), salida);
            }
            _ => {}
        }
    }

    fn bamboo(&mut self, m: &Modelo, b: &[u8], salida: &mut Salida) {
        if b.len() < 9 || b[0] != 2 {
            return;
        }
        let (alcance, cerca, listo) = (b[1] & 0x80 != 0, b[1] & 0x40 != 0, b[1] & 0x20 != 0);
        if !alcance {
            return self.fuera(salida);
        }
        if !cerca {
            return;
        }
        let presion = if listo { le(b, 6) } else { 0 };
        self.lugar(m, le(b, 2), le(b, 4), presion);
        self.pluma.cerca = true;
        self.pluma.borrador = b[1] & 0x08 != 0;
        self.pluma.tocando = listo && b[1] & 0x01 != 0;
        self.botones(listo && b[1] & 0x02 != 0, listo && b[1] & 0x04 != 0);
        self.dar(salida);
    }

    fn intuos_teclas(&mut self, m: &Modelo, b: &[u8], salida: &mut Salida) {
        if b.len() < 10 {
            return;
        }
        let d = |i: usize| u32::from(b[i]);
        let numeradas = u32::from(m.teclas).min(21);
        let mut teclas;
        let mut aparte = 0;
        match m.pad {
            Pad::Intuos4 => {
                teclas = d(3) << 1 | d(2) & 1;
                self.aro(0, b[1], salida);
            }
            Pad::Intuos5 => {
                teclas = d(4) << 1 | d(3) & 1;
                self.aro(0, b[2], salida);
            }
            Pad::Dtk => teclas = d(6),
            Pad::Cintiq13 => teclas = d(4) << 1 | d(3) & 1,
            Pad::Hibrido => teclas = d(4) << 1 | d(3) & 1,
            Pad::Companion => teclas = (d(2) >> 4) << 7 | (d(1) & 0x04) << 4 | (d(2) & 0x0f) << 2 | d(1) & 0x03,
            Pad::Cintiq24 => {
                teclas = d(8) << 8 | d(6);
                self.aro(0, b[1], salida);
                self.aro(1, b[2], salida);
                aparte = u32::from(d(4) & 0x07 != 0) | u32::from(d(4) & 0xe0 != 0) << 1 | u32::from(d(3) & 0x1c != 0) << 2;
            }
            Pad::Cintiq27 => {
                teclas = 0;
                aparte = d(2) & 0x07;
            }
            _ => {
                if matches!(m.pad, Pad::Ux2 | Pad::Hd22) {
                    teclas = d(8) << 10 | (d(7) & 1) << 9 | d(6) << 1 | d(5) & 1;
                    if m.pad == Pad::Hd22 {
                        aparte = d(9) & 0x07;
                    }
                } else {
                    teclas = (d(6) & 0x10) << 5 | (d(5) & 0x10) << 4 | (d(6) & 0x0f) << 4 | d(5) & 0x0f;
                }
                // Cada tira es un bit por posición: vale el más alto.
                for (n, (alto, bajo), codigo) in [(0, (1, 2), eje::RX), (1, (3, 4), eje::RY)] {
                    let tira = (d(alto) & 0x1f) << 8 | d(bajo);
                    let posicion = if tira == 0 { 0 } else { (32 - tira.leading_zeros()) as i32 };
                    self.eje(n, codigo, posicion, salida);
                }
            }
        }
        teclas &= (1u32 << numeradas) - 1;
        self.teclas(teclas | aparte << numeradas, salida);
    }

    fn aro(&mut self, n: usize, v: u8, salida: &mut Salida) {
        if v & 0x80 != 0 {
            let codigo = if n == 0 { eje::DIAL } else { eje::DESLIZADOR };
            self.eje(n, codigo, i32::from(v & 0x7f), salida);
        }
    }

    fn intuos(&mut self, m: &Modelo, b: &[u8], salida: &mut Salida) {
        match b[0] {
            3 | 12 | 17 => return self.intuos_teclas(m, b, salida),
            2 | 5 | 6 | 16 => {}
            _ => return,
        }
        if b.len() < 10 {
            return;
        }
        // La herramienta se presenta al entrar en alcance.
        if b[1] & 0xfc == 0xc0 {
            self.herramienta = u32::from(b[2]) << 4 | u32::from(b[3] >> 4) | u32::from(b[7] & 0x0f) << 16
                | u32::from(b[8] & 0xf0) << 8;
            self.raton = matches!(self.herramienta, 0x007 | 0x09c | 0x094 | 0x017 | 0x806 | 0x096 | 0x097 | 0x006);
            let lapices_con_ese_bit =
                matches!(self.herramienta, 0x812 | 0x801 | 0x12802 | 0x012 | 0xd12 | 0x912 | 0x112 | 0x913 | 0x902 | 0x10902);
            self.pluma = Lapiz {
                borrador: self.herramienta & 0x0008 != 0 && !lapices_con_ese_bit && !self.raton,
                serie: u64::from(b[3] & 0x0f) << 28 | u64::from(b[4]) << 20 | u64::from(b[5]) << 12
                    | u64::from(b[6]) << 4 | u64::from(b[7] >> 4),
                ..Lapiz::default()
            };
            return;
        }
        if b[1] & 0xfe == 0x20 {
            // En alcance pero ya sin datos: se levanta.
            if self.pluma.tocando {
                (self.pluma.tocando, self.pluma.presion) = (false, 0);
                self.dar(salida);
            }
            return;
        }
        if b[1] & 0xfe == 0x80 {
            if self.raton {
                self.botones_del_raton(0, salida);
                return;
            }
            return self.fuera(salida);
        }
        if !matches!(b[0], 2 | 6 | 16) || (m.marca(modelos::LISTO) && b[1] & 0x40 == 0) {
            return;
        }
        let mut x = be(b, 2) << 1 | i32::from((b[9] >> 1) & 1);
        let mut y = be(b, 4) << 1 | i32::from(b[9] & 1);
        if m.marca(modelos::VIEJA) {
            (x, y) = (x >> 1, y >> 1);
        }
        if self.raton {
            return self.del_raton_en(m, b, x, y, salida);
        }
        match (b[1] >> 1) & 0x0f {
            0..=3 => {
                let mut presion = i32::from(b[6]) << 3 | i32::from(b[7] & 0xc0) >> 5 | i32::from(b[1] & 1);
                if m.presion < 2047 {
                    presion >>= 1;
                }
                self.lugar(m, x, y, presion);
                if !m.marca(modelos::SIN_INCLINACION) {
                    let tx = i16::from((b[7] << 1) & 0x7e | b[8] >> 7) - 64;
                    let ty = i16::from(b[8] & 0x7f) - 64;
                    (self.pluma.inclinacion_x, self.pluma.inclinacion_y) = (tx * 100, ty * 100);
                }
                self.pluma.cerca = true;
                self.pluma.tocando = presion > 10;
                self.botones(b[1] & 0x02 != 0, b[1] & 0x04 != 0);
                self.dar(salida);
            }
            // El giro, en quintos de grado.
            0x05 if !m.marca(modelos::VIEJA) => {
                let t = i32::from(b[6]) << 3 | i32::from(b[7] >> 5);
                let giro = if b[7] & 0x20 != 0 { (t - 1) / 2 } else { -(t / 2) };
                self.pluma.giro = (giro * 20).rem_euclid(36000) as u16;
            }
            _ => {}
        }
    }

    fn botones_del_raton(&mut self, ahora: u8, salida: &mut Salida) {
        for (i, codigo) in BOTONES_RATON.into_iter().enumerate() {
            if (ahora ^ self.del_raton) & 1 << i != 0 {
                salida.push((RATON, Suceso::Boton { codigo, presionado: ahora & 1 << i != 0 }));
            }
        }
        self.del_raton = ahora;
    }

    /// Los paquetes del ratón y la lente: el tipo dice dónde van sus botones.
    fn del_raton_en(&mut self, m: &Modelo, b: &[u8], x: i32, y: i32, salida: &mut Salida) {
        let lente = matches!(self.herramienta, 0x096 | 0x097 | 0x006);
        // Bit de `v` que corresponde a cada botón de `BOTONES_RATON`.
        let poner = |v: u8, bits: [u8; 5]| bits.iter().enumerate().fold(0u8, |a, (i, &bit)| a | u8::from(v & bit != 0) << i);
        let (botones, rueda) = match (b[1] >> 1) & 0x0f {
            // Ratón de cinco botones de las primeras Intuos.
            0x04 => (poner(b[8], [0x01, 0x04, 0x02, 0x20, 0x10]), 0),
            // Ratón de la Intuos4.
            0x06 => (poner(b[6], [0x01, 0x04, 0x02, 0x08, 0x10]), i32::from(b[7] >> 7) - i32::from(b[7] >> 6 & 1)),
            0x08 if lente => (poner(b[8], [0x01, 0x04, 0x02, 0x10, 0x08]), 0),
            0x08 => (poner(b[8], [0x04, 0x10, 0x08, 0x40, 0x20]), i32::from(b[8] & 1) - i32::from(b[8] >> 1 & 1)),
            _ => return,
        };
        self.hay_raton = true;
        let (izquierda, arriba, ..) = m.margen;
        salida.push((RATON, Suceso::Posicion { x: x.saturating_sub(izquierda).max(0), y: y.saturating_sub(arriba).max(0) }));
        self.botones_del_raton(botones, salida);
        if rueda != 0 {
            let vertical = rueda * controlador::familias::entrada::PASOS_RUEDA;
            salida.push((RATON, Suceso::Rueda { vertical, horizontal: 0 }));
        }
    }

    /// Da los contactos que haya puestos.
    fn dar_toques(&mut self, salida: &mut Salida) {
        self.hay_tacto = true;
        let lista: Vec<Contacto> = self.puestos.iter().filter_map(|c| *c).collect();
        self.dedos.informar(TACTO, lista, salida);
    }

    /// Pone o quita el contacto que el aparato numera con `id`.
    fn toque(&mut self, id: u32, donde: Option<(i32, i32, i32)>) {
        let lugar = self.puestos.iter().position(|c| c.is_some_and(|c| c.id == id));
        match donde {
            Some((x, y, ancho)) => {
                let libre = lugar.or_else(|| self.puestos.iter().position(|c| c.is_none()));
                if let Some(n) = libre {
                    let x = x.clamp(0, self.tacto.0.max(0));
                    let y = y.clamp(0, self.tacto.1.max(0));
                    self.puestos[n] = Some(contacto(id, x, y, 0, ancho));
                }
            }
            None => {
                if let Some(n) = lugar {
                    self.puestos[n] = None;
                }
            }
        }
    }

    /// Los botones bajo el panel: derecho, atrás, adelante e izquierdo.
    fn botones_de_panel(&mut self, v: u8, ht: bool, salida: &mut Salida) {
        let codigos = if ht {
            [boton::DERECHO, boton::IZQUIERDO, boton::ADELANTE, boton::ATRAS]
        } else {
            [boton::DERECHO, boton::ATRAS, boton::ADELANTE, boton::IZQUIERDO]
        };
        for (i, codigo) in codigos.into_iter().enumerate() {
            if (v ^ self.apretado) & 1 << i != 0 {
                salida.push((TACTO, Suceso::Boton { codigo, presionado: v & 1 << i != 0 }));
            }
        }
        self.apretado = v;
    }

    /// Los Bamboo de dos dedos.
    fn bpt(&mut self, b: &[u8], salida: &mut Salida) {
        if b[0] != 2 {
            return;
        }
        for i in 0..2usize {
            let en = if b[1] & 0x80 != 0 { 8 * i } else { 9 * i };
            let toca = b.get(en + 3).is_some_and(|v| v & 0x80 != 0);
            // Once bits por eje; el máximo del descriptor está en los mismos.
            let donde = toca.then(|| (be(b, en + 3) & 0x7ff, be(b, en + 5) & 0x7ff, 0));
            self.toque(i as u32, donde);
        }
        self.botones_de_panel(b[1] & 0x0f, false, salida);
        self.dar_toques(salida);
    }

    /// Los paneles de Bamboo, Intuos 5 y Pro: hasta siete mensajes de 8 bytes.
    fn bpt3(&mut self, m: &Modelo, b: &[u8], salida: &mut Salida) {
        if b[0] != 2 {
            return;
        }
        let mut hubo = false;
        let cuantos = usize::from(b[1] & 0x07);
        for d in b.get(2..).unwrap_or(&[]).chunks_exact(8).take(cuantos) {
            match d[0] {
                2..=17 => {
                    let toca = d[1] & 0x80 != 0;
                    let x = i32::from(d[2]) << 4 | i32::from(d[4] >> 4);
                    let y = i32::from(d[3]) << 4 | i32::from(d[4] & 0x0f);
                    self.toque(u32::from(d[0]), toca.then_some((x, y, i32::from(d[5]))));
                    hubo = true;
                }
                128 => self.botones_de_panel(d[1] & 0x0f, m.marca(modelos::BOTONES_HT), salida),
                _ => {}
            }
        }
        if hubo {
            self.dar_toques(salida);
        }
    }

    /// Los digitalizadores de portátil: lápiz, un dedo, dos o muchos.
    fn tpc(&mut self, m: &Modelo, b: &[u8], salida: &mut Salida) {
        if b.len() == 8 || b[0] == 2 {
            return self.dtu(m, b, salida);
        }
        let uno = |s: &mut Estado, toca: bool, x: i32, y: i32, salida: &mut Salida| {
            s.toque(0, toca.then_some((x, y, 0)));
            s.dar_toques(salida);
        };
        match b.len() {
            5 => uno(self, b[0] & 1 != 0, le(b, 1), le(b, 3), salida),
            10 => uno(self, b[2] & 1 != 0, le(b, 3), le(b, 5), salida),
            14 => {
                for i in 0..2usize {
                    let toca = b[1] & 1 << i != 0;
                    let donde = toca.then(|| (le(b, 2 + 2 * i) & 0x7fff, le(b, 6 + 2 * i) & 0x7fff, 0));
                    self.toque(i as u32, donde);
                }
                self.dar_toques(salida);
            }
            _ if matches!(b[0], 6 | 15 | 16 | 18) && b.len() >= 6 => {
                uno(self, b[1] & 1 != 0, le(b, 2), le(b, 4), salida)
            }
            _ if matches!(b[0], 13 | 3) && b.len() >= 3 => {
                // Sin ancho ni alto, cada contacto es 4 bytes más corto.
                let corto = if m.marca(modelos::SIN_TAMANO) { 4 } else { 0 };
                if b[2] != 0 {
                    self.faltan = usize::from(b[2]);
                }
                let ahora = self.faltan.min(5);
                for i in 0..ahora {
                    let en = (11 - corto) * i + 3;
                    if en + 11 - corto > b.len() {
                        break;
                    }
                    let id = le(b, en + 1) as u32;
                    let toca = b[en] & 1 != 0;
                    self.toque(id, toca.then(|| (le(b, en + 7 - corto), le(b, en + 9 - corto), 0)));
                }
                self.faltan -= ahora;
                if self.faltan == 0 {
                    self.dar_toques(salida);
                }
            }
            _ => {}
        }
    }

    /// Las superficies de dedos de las Cintiq: el total va en el primer paquete y
    /// la Y en el byte `y` de cada contacto.
    fn toques(&mut self, b: &[u8], cuenta: usize, por_paquete: usize, cada: usize, y: usize, salida: &mut Salida) {
        let Some(&total) = b.get(cuenta) else { return };
        if total != 0 {
            self.faltan = usize::from(total);
        }
        let ahora = self.faltan.min(por_paquete);
        for i in 0..ahora {
            let en = cada * i + 1;
            if en + cada > b.len() {
                break;
            }
            let toca = b[en] & 1 != 0;
            let donde = toca.then(|| (le(b, en + 2), le(b, en + y), 0));
            self.toque(u32::from(b[en + 1]), donde);
        }
        self.faltan -= ahora;
        if self.faltan == 0 {
            self.dar_toques(salida);
        }
    }
}
