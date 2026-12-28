//! Potencia de envío de los chips 802.11ax de primera generación: por cada tasa, los topes de la
//! norma del país (con y sin reparto por tonos) y la forma del espectro. Las
//! tablas vienen como elementos del archivo de firmware, con variantes según el
//! tipo de placa. Las potencias de registro van en medios dBm.

use alloc::vec::Vec;

use controlador::familias::wifi::CanalPermitido;
use controlador::fallo::Fallo;
use realtek_wifi::Regs;

use crate::archivo::Archivo;
use crate::banda_base::{self, escribir, poner_campo};
use crate::chip::Chip;
use crate::paises::PAISES;
use crate::sintonia::Sintonia;
use crate::transporte::Bus;

const TASAS: u32 = 9;
const TOPES_2: u32 = 10;
const TOPES_5: u32 = 11;
const TOPES_6: u32 = 12;
const TONOS_2: u32 = 13;
const TONOS_5: u32 = 14;
const TONOS_6: u32 = 15;
const FORMA: u32 = 16;
const NORMAS: u32 = 20;

/// La norma «en todo el mundo», que vale donde la del país no dice nada.
const MUNDO: u8 = 0;

const CCK: u8 = 0;
const OFDM: u8 = 1;
const MCS: u8 = 2;
const HEDCM: u8 = 3;
const DESPLAZAMIENTO: u8 = 4;

/// Una fila de tabla, completada con ceros si el archivo la trae más corta.
type Fila = [u8; 11];

#[derive(Default)]
pub struct Tablas {
    tasas: Vec<Fila>,
    /// Por banda: 2,4, 5 y 6 GHz (esta última solo en los chips que la tienen).
    topes: [Vec<Fila>; 3],
    tonos: [Vec<Fila>; 3],
    forma: Vec<Fila>,
    normas: Vec<Fila>,
}

/// Las filas del elemento `id` para esta placa: la variante de su tipo y, si no
/// la hay, la general.
fn filas(archivo: &Archivo, id: u32, placa: u8, largo: usize) -> Vec<Fila> {
    let mut elegida: Option<(u8, usize, &[u8])> = None;
    for (tipo, fila, datos) in archivo.variantes(id) {
        let general = tipo == 0 && elegida.is_none_or(|e| e.0 == 0);
        if tipo == placa || general {
            elegida = Some((tipo, fila, datos));
        }
    }
    let Some((_, fila, datos)) = elegida else { return Vec::new() };
    if fila == 0 {
        return Vec::new();
    }
    datos
        .chunks_exact(fila)
        // Lo que sobre de una fila más nueva tiene que venir en cero.
        .filter(|f| f.iter().skip(largo).all(|&b| b == 0))
        .map(|f| {
            let mut v = [0; 11];
            for (d, s) in v.iter_mut().zip(f.iter().take(largo)) {
                *d = *s;
            }
            v
        })
        .collect()
}

/// Las filas de 6 GHz dicen además para qué clase de equipo son (en `donde`):
/// se toman las de muy baja potencia, que valen siempre, y quedan con la forma
/// de las de las otras bandas.
fn de_6_ghz(filas: Vec<Fila>, donde: usize) -> Vec<Fila> {
    filas
        .into_iter()
        .filter(|f| f.get(donde) == Some(&0))
        .map(|mut f| {
            f.copy_within(donde + 1.., donde);
            f
        })
        .collect()
}

impl Tablas {
    /// `placa` es el tipo de placa del eFuse.
    pub fn nuevas(archivo: &Archivo, placa: u8) -> Tablas {
        Tablas {
            tasas: filas(archivo, TASAS, placa, 11),
            topes: [
                filas(archivo, TOPES_2, placa, 7),
                filas(archivo, TOPES_5, placa, 7),
                de_6_ghz(filas(archivo, TOPES_6, placa, 8), 5),
            ],
            tonos: [
                filas(archivo, TONOS_2, placa, 5),
                filas(archivo, TONOS_5, placa, 5),
                de_6_ghz(filas(archivo, TONOS_6, placa, 6), 3),
            ],
            forma: filas(archivo, FORMA, placa, 5),
            // La lista de países no depende de la placa.
            normas: filas(archivo, NORMAS, 0, 9),
        }
    }

    pub fn completas(&self) -> bool {
        // Las de 6 GHz solo las traen los chips que tienen esa banda.
        !self.tasas.is_empty() && self.topes.iter().take(2).chain(self.tonos.iter().take(2)).all(|t| !t.is_empty())
    }

    /// La norma de un país en la banda (0 la de 2,4 GHz, 1 la de 5, 2 la de 6).
    fn norma(&self, pais: [u8; 2], banda: usize) -> u8 {
        if let Some(f) = self.normas.iter().find(|f| f[..2] == pais) {
            return f[2 + banda];
        }
        PAISES
            .chunks_exact(5)
            .find(|f| f[..2] == pais)
            .and_then(|f| char::from(f[2 + banda]).to_digit(36))
            .map_or(MUNDO, |v| v as u8)
    }

    /// La potencia de una tasa antes de topes. `rs` es la clase de tasa.
    fn tasa(&self, banda: usize, flujos: u8, rs: u8, indice: u8) -> i8 {
        // Banda, flujos, clase, primer índice, cuántos, cuatro valores, ancho
        // y reparto.
        let banda = if rs == CCK { 0 } else { banda as u8 };
        self.tasas
            .iter()
            .rev()
            .filter(|f| f[0] == banda && f[1] == flujos && f[2] == rs && f[9] == 0 && f[10] == 0)
            .find(|f| indice >= f[3] && indice - f[3] < f[4].min(4))
            .map_or(0, |f| f[5 + usize::from(indice - f[3])] as i8 >> 1)
    }

    /// Las escrituras de la norma se buscan de atrás hacia delante: vale la
    /// última.
    fn tope(&self, banda: usize, clave: [u8; 4], norma: u8, canal: u8) -> i8 {
        let de = |norma| {
            self.topes[banda]
                .iter()
                .rev()
                .find(|f| f[..4] == clave && f[4] == norma && f[5] == canal)
                .map_or(0, |f| f[6] as i8)
        };
        let v = de(norma);
        if v != 0 { v } else { de(MUNDO) }
    }

    fn tope_de_tonos(&self, banda: usize, tonos: u8, flujos: u8, norma: u8, canal: u8) -> i8 {
        let de = |norma| {
            self.tonos[banda]
                .iter()
                .rev()
                .find(|f| f[0] == tonos && f[1] == flujos && f[2] == norma && f[3] == canal)
                .map_or(0, |f| f[4] as i8)
        };
        let v = de(norma);
        if v != 0 { v } else { de(MUNDO) }
    }
}

/// El lugar de un canal en las tablas de topes.
fn lugar_de_canal(banda: usize, canal: i16) -> Option<u8> {
    if banda == 2 {
        // De 6 GHz: los impares de 1 a 253, con un hueco cada 32.
        let v = (1..=253).contains(&canal).then(|| (canal - 1 - 2 * ((canal - 1) / 32)) / 2)?;
        return u8::try_from(v).ok();
    }
    let v = match canal {
        1..=14 => canal - 1,
        36..=64 => (canal - 36) / 2,
        100..=144 => (canal - 100) / 2 + 15,
        149..=177 => (canal - 149) / 2 + 38,
        _ => return None,
    };
    u8::try_from(v).ok()
}

/// Lo que hace falta para calcular los topes del canal puesto.
struct Canal<'a> {
    t: &'a Tablas,
    banda: usize,
    norma: u8,
    centro: i16,
    primario: i16,
    techo: i8,
}

impl Canal<'_> {
    /// El tope de una clase de tasa de `ancho` (0 para 20 MHz, 1 para 40 y 2
    /// para 80) centrada a `corrido` canales del centro, sin y con formación de
    /// haz.
    fn tope(&self, cadenas: u8, ancho: u8, rs: u8, canal: i16) -> [u8; 2] {
        let mut v = [0; 2];
        let Some(lugar) = lugar_de_canal(self.banda, canal) else { return v };
        for (bf, d) in (0u8..).zip(v.iter_mut()) {
            let t = self.t.tope(self.banda, [ancho, cadenas, rs, bf], self.norma, lugar);
            *d = (t >> 1).min(self.techo) as u8;
        }
        v
    }

    fn de_tonos(&self, cadenas: u8, tonos: u8, canal: i16) -> u8 {
        let Some(lugar) = lugar_de_canal(self.banda, canal) else { return 0 };
        let t = self.t.tope_de_tonos(self.banda, tonos, cadenas, self.norma, lugar);
        (t >> 1).min(self.techo) as u8
    }

    /// Los veinte registros de topes por tasa de una cantidad de cadenas.
    fn pagina(&self, cadenas: u8, ancho: u8) -> [u8; 40] {
        // CCK de 20 y 40 MHz, OFDM, ocho tramos de MCS de 20 MHz, cuatro de
        // 40, dos de 80, uno de 160 y los dos de 40 corridos.
        let mut p = [0u8; 40];
        let mut poner = |lugar: usize, v: [u8; 2]| {
            if let Some(d) = p.get_mut(lugar..lugar + 2) {
                d.copy_from_slice(&v);
            }
        };
        let (c, pri) = (self.centro, self.primario);
        match ancho {
            0 => {
                poner(0, self.tope(cadenas, 0, CCK, c));
                poner(2, self.tope(cadenas, 1, CCK, c));
                poner(4, self.tope(cadenas, 0, OFDM, c));
                poner(6, self.tope(cadenas, 0, MCS, c));
            }
            1 => {
                poner(0, self.tope(cadenas, 0, CCK, c - 2));
                poner(2, self.tope(cadenas, 1, CCK, c));
                poner(4, self.tope(cadenas, 0, OFDM, pri));
                poner(6, self.tope(cadenas, 0, MCS, c - 2));
                poner(8, self.tope(cadenas, 0, MCS, c + 2));
                poner(22, self.tope(cadenas, 1, MCS, c));
            }
            _ => {
                poner(4, self.tope(cadenas, 0, OFDM, pri));
                for (i, corrido) in (0..).zip([-6, -2, 2, 6]) {
                    poner(6 + i * 2, self.tope(cadenas, 0, MCS, c + corrido));
                }
                let (abajo, arriba) = (self.tope(cadenas, 1, MCS, c - 4), self.tope(cadenas, 1, MCS, c + 4));
                poner(22, abajo);
                poner(24, arriba);
                poner(30, self.tope(cadenas, 2, MCS, c));
                let menor = |i: usize| (abajo[i] as i8).min(arriba[i] as i8) as u8;
                poner(36, [menor(0), menor(1)]);
            }
        }
        p
    }

    /// Los seis registros de topes por tonos (26, 52 y 106) de una cantidad de
    /// cadenas.
    fn pagina_de_tonos(&self, cadenas: u8, ancho: u8) -> [u8; 24] {
        let mut p = [0u8; 24];
        let tramos: &[i16] = match ancho {
            0 => &[0],
            1 => &[-2, 2],
            _ => &[-6, -2, 2, 6],
        };
        for tonos in 0..3u8 {
            for (i, corrido) in tramos.iter().enumerate() {
                if let Some(d) = p.get_mut(usize::from(tonos) * 8 + i) {
                    *d = self.de_tonos(cadenas, tonos, self.centro + corrido);
                }
            }
        }
        p
    }
}

/// Qué se quiere transmitir.
pub struct Pedido<'a> {
    pub pais: [u8; 2],
    pub primario_mhz: u16,
    /// La regla del país como quedó, con su potencia por canal.
    pub permitidos: &'a [CanalPermitido],
    /// El tope que puso el usuario, en dBm.
    pub del_usuario: Option<i8>,
    pub chip: Chip,
}

/// Los coeficientes del filtro que da forma al espectro en 2,4 GHz: plano,
/// agudo y el del canal 14.
const FILTROS: [[u32; 8]; 3] = [
    [0x023d23ff, 0x0029b354, 0x000fc1c8, 0x00fdb053, 0x00f86f9a, 0x06faef92, 0x00fe5fcc, 0x00ffdff5],
    [0x023d83ff, 0x002c636a, 0x0013f204, 0x00008090, 0x00f87fb0, 0x06f99f83, 0x00fdbfba, 0x00003ff5],
    [0x023b13ff, 0x001c42de, 0x00fdb0ad, 0x00f60f6e, 0x00fd8f92, 0x0602d011, 0x0001c02c, 0x00fff00a],
];

/// Los ajustes que se hacen una vez.
pub fn iniciar(r: &mut Regs<Bus>, chip: Chip) -> Result<(), Fallo> {
    if chip == Chip::R8852c {
        r.e32(0xd248, 0x0776_3333);
        r.e32(0xd220, 0x01eb_f000);
        r.e32(0xd240, 0x0002_f8ff);
        // Sin desfase en el envío por turnos: 0 con una cadena y -3 dB con dos.
        r.e32(0xd28c, 0);
        r.e32(0xd290, 0xf4f4_f4f4);
        return r.comprobar("preparar la potencia de envío");
    }
    let a = chip == Chip::R8852a;
    r.e32(0xd248, 0x0776_3333);
    r.e32(0xd220, if a { 0x01eb_f004 } else { 0x01eb_f000 });
    r.e32(0xd240, 0x0002_f8ff);
    // El desfase del envío por turnos (UL) no existe en el 8852A.
    if !a {
        r.poner32(0xd288, 1 << 31);
        r.poner_campo32(0xd28c, 0x1f, 0);
        r.poner_campo32(0xd290, 0x1f, 0x1d);
    }
    r.comprobar("preparar la potencia de envío")
}

/// El filtro de la forma del espectro en 2,4 GHz del 8852C, que tiene sus
/// propios registros.
fn forma_8852c(r: &mut Regs<Bus>, s: &Sintonia, agudo: bool) {
    if !s.cinco {
        let cual = if s.central == 14 { 2 } else { usize::from(agudo) };
        const DONDE: [u32; 8] = [0x45bc, 0x45cc, 0x45d0, 0x45d4, 0x45d8, 0x45c0, 0x45c4, 0x45c8];
        for (dir, v) in DONDE.into_iter().zip(FILTROS[cual]) {
            poner_campo(r, dir, 0x00ff_ffff, v & 0x00ff_ffff);
        }
    }
    // La compensación del convertidor va después de la predistorsión.
    for dir in [0x58f8, 0x78f8] {
        banda_base::poner(r, dir, 1 << 31);
    }
}

/// Carga en el chip las potencias del canal puesto.
pub fn poner(r: &mut Regs<Bus>, t: &Tablas, s: &Sintonia, pedido: &Pedido) -> Result<(), Fallo> {
    let banda = if s.seis { 2 } else { usize::from(s.cinco) };
    let norma = t.norma(pedido.pais, banda);
    let regla = pedido.permitidos.iter().find(|c| c.mhz == pedido.primario_mhz).map(|c| c.potencia_max);
    let dbm = [regla, pedido.del_usuario].into_iter().flatten().min();
    let techo = dbm.map_or(63, |d| d.saturating_mul(2).clamp(-64, 63));
    let canal = Canal { t, banda, norma, centro: i16::from(s.central), primario: i16::from(s.primario), techo };

    // Por tasa: en cada flujo, las clases que lo admiten, de a cuatro tasas
    // por registro.
    let mut dir = 0xd2c0;
    for flujos in 0..2u8 {
        for (rs, cuantas, solo_uno) in [(CCK, 4u8, true), (OFDM, 8, true), (MCS, 12, false), (HEDCM, 4, false)] {
            if solo_uno && flujos > 0 {
                continue;
            }
            for primera in (0..cuantas).step_by(4) {
                let v = [0, 1, 2, 3].map(|i| t.tasa(banda, flujos, rs, primera + i) as u8);
                r.e32(dir, u32::from_le_bytes(v));
                dir += 4;
            }
        }
    }
    // Lo que se descuenta según la modulación: HE, VHT, HT, OFDM y CCK.
    let mut descuentos = 0u32;
    for i in 0..5u8 {
        descuentos |= (t.tasa(banda, 0, DESPLAZAMIENTO, i) as u32 & 0xf) << (4 * i);
    }
    r.poner_campo32(0xd204, 0x000f_ffff, descuentos);

    // La forma del espectro.
    let forma = |rs: u8| {
        t.forma
            .iter()
            .rev()
            .find(|f| usize::from(f[0]) == banda && f[1] == rs && f[2] == norma)
            .map_or(0, |f| f[3])
    };
    // El 8852A se queda con el filtro que pone la sintonía.
    if pedido.chip == Chip::R8852c {
        forma_8852c(r, s, forma(CCK) != 0);
    } else if pedido.chip != Chip::R8852a {
        if !s.cinco {
            let cual = if s.central == 14 { 2 } else { usize::from(forma(CCK) != 0) };
            for (dir, v) in (0x2300u32..).step_by(4).zip(FILTROS[cual]) {
                escribir(r, dir, v);
            }
        }
        poner_campo(r, 0x4494, 3 << 24, u32::from(forma(OFDM)));
    }

    let (mut dir, mut de_tonos) = (0xd2ec, 0xd33c);
    for cadenas in 0..2u8 {
        for v in canal.pagina(cadenas, s.ancho).chunks_exact(4) {
            r.e32(dir, u32::from_le_bytes([v[0], v[1], v[2], v[3]]));
            dir += 4;
        }
        for v in canal.pagina_de_tonos(cadenas, s.ancho).chunks_exact(4) {
            r.e32(de_tonos, u32::from_le_bytes([v[0], v[1], v[2], v[3]]));
            de_tonos += 4;
        }
    }

    // La referencia de la banda base, sin corrimiento entre cadenas: 0 dB en
    // la escala del MAC y sus dos valores equivalentes para cada modulación.
    r.poner_campo32(0xd200, 0x0fff_fc00, 0);
    let referencia = 0xac << 18 | 0x138 << 9;
    for base in [0x5800, 0x7800].into_iter().take(usize::from(banda_base::cadenas(pedido.chip))) {
        for dir in [base + 0x04, base + 0x08] {
            poner_campo(r, dir, 0x07ff_ffff, referencia);
        }
    }
    r.comprobar("cargar la potencia de envío del canal")
}
