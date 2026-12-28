//! La sintonía de canal de los chips 802.11ax de primera generación (la del
//! RTL8852A y la del RTL8852C, en lo suyo, están aparte): el MAC (anchura y
//! subcanal), la banda base (filtros, ganancias de recepción, anchura) y la
//! radio (canal y filtro de banda base de cada cadena).

use alloc::format;

use controlador::espera;
use controlador::familias::wifi::{Ancho, Banda, Canal, numero_de};
use controlador::fallo::{Causa, Fallo};
use realtek_wifi::Regs;

use crate::archivo::{Archivo, ELEMENTO_BB_GANANCIA, recorrer};
use crate::banda_base::{self, TODO_RF, campo, escribir, poner, poner_campo, quitar, rf_escribir, rf_leer};
use crate::chip::Chip;
use crate::ordenes::Ordenes;
use crate::sintonia_8852a;
use crate::sintonia_8852c;
use crate::transporte::Bus;

/// Un canal como lo entiende el chip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sintonia {
    /// En 5 o en 6 GHz: lo que no es la banda de 2,4.
    pub cinco: bool,
    pub seis: bool,
    /// El centro de todo el ancho y el primario de 20 MHz, en números de canal.
    pub central: u8,
    pub primario: u8,
    /// 0 para 20 MHz, 1 para 40, 2 para 80 y 3 para 160.
    pub ancho: u8,
    /// Dónde cae el primario dentro del ancho.
    pub lugar: u8,
    pub centro_mhz: u16,
}

impl Sintonia {
    pub fn de(canal: &Canal) -> Result<Sintonia, Fallo> {
        let (cinco, seis) = match canal.banda {
            Banda::G2 => (false, false),
            Banda::G5 => (true, false),
            Banda::G6 => (true, true),
        };
        let ancho = match canal.ancho {
            Ancho::M20SinHt | Ancho::M20 => 0,
            Ancho::M40 => 1,
            Ancho::M80 => 2,
            Ancho::M160 => 3,
            _ => return Err(Fallo::no_soportado("canales de 320 MHz o de 80+80")),
        };
        let numero = |mhz| {
            numero_de(mhz).ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("{mhz} MHz no es el centro de un canal")))
        };
        let (central, primario) = (numero(canal.centro)?, numero(canal.primario)?);
        let (p, c) = (i32::from(canal.primario), i32::from(canal.centro));
        let lugar = match ancho {
            0 => 0,
            1 => {
                if p > c { 1 } else { 2 }
            }
            _ => {
                let lejos = ((p - c).abs() - 10).clamp(0, 60) / 20;
                (if p > c { 1 } else { 2 } + lejos * 2) as u8
            }
        };
        Ok(Sintonia { cinco, seis, central, primario, ancho, lugar, centro_mhz: canal.centro })
    }

    /// El tramo de banda con ganancias propias: 0 para 2,4 GHz, 1 a 3 para las
    /// partes baja, media y alta de 5 GHz y 4 a 7 para las cuatro de 6 GHz.
    pub(crate) fn tramo(&self) -> usize {
        if self.seis {
            return match self.central {
                ..=61 => 4,
                62..=125 => 5,
                126..=189 => 6,
                _ => 7,
            };
        }
        match (self.cinco, self.central) {
            (false, _) => 0,
            (true, 100..=144) => 2,
            (true, 149..=177) => 3,
            (true, _) => 1,
        }
    }

    /// El subcanal de `parte` MHz (20, 40 u 80) que ocupa el primario.
    fn subcanal(&self, parte: u8) -> u32 {
        let (p, c) = (u32::from(self.primario), u32::from(self.central));
        match (self.ancho, parte) {
            (0, _) | (1, 40) => 0,
            (1, _) => {
                if p > c { 1 } else { 2 }
            }
            (_, 20) => {
                if p > c { (p - c) >> 1 } else { (c.saturating_sub(p) >> 1) + 1 }
            }
            // En 160 MHz las cuatro parejas de 40 y las dos mitades de 80.
            (3, 40) => match self.subcanal(20) {
                1 | 3 => 9,
                2 | 4 => 10,
                5 | 7 => 11,
                _ => 12,
            },
            (3, _) => {
                if p > c { 13 } else { 14 }
            }
            _ => {
                if p > c { 9 } else { 10 }
            }
        }
    }

    /// Un canal (`numero`, de esta banda) codificado como acompaña a los
    /// informes de recepción: grupo y lugar dentro del grupo.
    pub(crate) fn codigo(&self, numero: u8) -> u8 {
        if !self.cinco {
            return numero & 0x0f;
        }
        const DE_5: [u8; 4] = [36, 100, 132, 149];
        const DE_6: [u8; 8] = [1, 33, 65, 97, 129, 161, 193, 225];
        let (bases, primero): (&[u8], u8) = if self.seis { (&DE_6, 7) } else { (&DE_5, 2) };
        bases
            .iter()
            .enumerate()
            .rev()
            .find(|&(_, &b)| numero >= b)
            .map_or(0, |(i, &b)| ((i as u8 + primero) << 4) | ((numero - b) >> 1 & 0x0f))
    }
}

/// Las ganancias de recepción que el firmware trae tabuladas, por tramo de
/// banda y cadena.
#[derive(Clone, Copy, Default)]
pub(crate) struct Ganancias {
    pub(crate) lna: [u8; 7],
    pub(crate) tia: [u8; 2],
    /// Solo el 8852C: la ganancia con la primera etapa puenteada y, fuera de
    /// 2,4 GHz, los puntos de compresión de la entrada.
    pub(crate) puente: [u8; 7],
    pub(crate) compresion_lna: [u8; 7],
    pub(crate) compresion_tia: [u8; 8],
    /// Correcciones de la potencia informada: en 20 MHz, en 40 (todo, y cada
    /// mitad) y en 80 (todo, cada cuarto y cada mitad).
    ajuste20: i8,
    ajuste40: [i8; 3],
    ajuste80: [i8; 11],
}

/// Lo que la memoria de fábrica dice de la recepción de esta tarjeta.
#[derive(Clone, Copy, Default)]
pub struct Ajuste {
    /// (cadena A, cadena B) para CCK, OFDM de 2,4 GHz, los tres tramos de 5 y
    /// (solo el 8852C) los ocho de 6.
    pub(crate) fabrica: Option<[[i8; 2]; 13]>,
    /// Compensación por cadena y tramo de banda.
    compensacion: Option<[[i8; 4]; 2]>,
    /// La diferencia de tiempos del convertidor de recepción (8851B).
    adc: u8,
}

fn nibble(v: u8) -> i8 {
    ((v << 4) as i8) >> 4
}

impl Ajuste {
    /// `logica` son los bytes de la memoria lógica en 0x2d6 (CCK), 0x2d4 (OFDM
    /// de 2,4 GHz), 0x2d8, 0x2da, 0x2dc y los de 6 GHz (de 0x3a8 a 0x3b6, de
    /// dos en dos); `capacidades`, los de la física entre 0x58d y 0x5bb (más
    /// 0x5af, del 8851B).
    pub fn nuevo(logica: [u8; 13], capacidades: impl Fn(u32) -> u8) -> Ajuste {
        let mut a = Ajuste::default();
        if logica.iter().any(|&b| b != 0xff) {
            a.fabrica = Some(logica.map(|b| [nibble(b >> 4), nibble(b)]));
        }
        const DONDE: [[u32; 4]; 2] = [[0x5bb, 0x5ba, 0x5b9, 0x5b8], [0x590, 0x58f, 0x58e, 0x58d]];
        let bytes = DONDE.map(|cadena| cadena.map(&capacidades));
        if bytes.iter().flatten().any(|&b| b != 0xff) {
            a.compensacion = Some(bytes.map(|cadena| cadena.map(nibble)));
        }
        a.adc = capacidades(0x5af) & 0x1f;
        a
    }
}

pub struct Sintonizador {
    pub(crate) tramos: [[Ganancias; 2]; 8],
    pub(crate) ajuste: Ajuste,
    /// El tipo de placa.
    rfe: u8,
    /// El corte del chip.
    pub(crate) corte: u8,
    /// Bases que la banda base trae en sus tablas: ganancia y potencia.
    pub(crate) base_ganancia: i8,
    base_potencia: i8,
}

/// Los registros de cada paso del amplificador de entrada: (2,4 GHz por cadena,
/// 5 GHz por cadena, máscara).
pub(crate) const PASOS_LNA: [([u32; 2], [u32; 2], u32); 7] = [
    ([0x4678, 0x475c], [0x45dc, 0x4740], 0x00ff_0000),
    ([0x4678, 0x475c], [0x45dc, 0x4740], 0xff00_0000),
    ([0x467c, 0x4760], [0x4660, 0x4744], 0x0000_00ff),
    ([0x467c, 0x4760], [0x4660, 0x4744], 0x0000_ff00),
    ([0x467c, 0x4760], [0x4660, 0x4744], 0x00ff_0000),
    ([0x467c, 0x4760], [0x4660, 0x4744], 0xff00_0000),
    ([0x4680, 0x4764], [0x4664, 0x4748], 0x0000_00ff),
];
pub(crate) const PASOS_TIA: [([u32; 2], [u32; 2], u32); 2] = [
    ([0x4680, 0x4764], [0x4664, 0x4748], 0x00ff_0000),
    ([0x4680, 0x4764], [0x4664, 0x4748], 0xff00_0000),
];

/// Los filtros del CCK: el del canal 14 y el de los demás.
pub(crate) const FILTRO_14: [u32; 8] = [0x3b13ff, 0x1c42de, 0xfdb0ad, 0xf60f6e, 0xfd8f92, 0x02d011, 0x01c02c, 0xfff00a];
pub(crate) const FILTRO_CCK: [u32; 8] = [0x3d23ff, 0x29b354, 0x0fc1c8, 0xfdb053, 0xf86f9a, 0xfaef92, 0xfe5fcc, 0xffdff5];

/// Los umbrales del CCK de cada canal de 2,4 GHz: para Barker y para CCK.
pub(crate) const UMBRAL_BARKER: [u32; 14] = [
    0x1cfea, 0x1d0e1, 0x1d1d7, 0x1d2cd, 0x1d3c3, 0x1d4b9, 0x1d5b0, 0x1d6a6, 0x1d79c, 0x1d892, 0x1d988, 0x1da7f, 0x1db75,
    0x1ddc4,
];
pub(crate) const UMBRAL_CCK: [u32; 14] = [
    0x27de3, 0x27f35, 0x28088, 0x281da, 0x2832d, 0x2847f, 0x285d2, 0x28724, 0x28877, 0x289c9, 0x28b1c, 0x28c6e, 0x28dc1,
    0x290ed,
];

/// La compensación del desplazamiento del reloj de muestreo según el canal.
pub(crate) fn compensacion_de_reloj(central: u8) -> u32 {
    match central {
        1 => 109,
        2..=6 => 108,
        7..=10 => 107,
        11..=14 => 106,
        36 | 38 => 51,
        40..=58 => 50,
        60..=64 => 49,
        100 | 102 => 48,
        104..=126 => 47,
        128..=151 => 46,
        153..=177 => 45,
        _ => 0,
    }
}

fn s8(v: i32) -> u32 {
    u32::from(v.clamp(-128, 127) as i8 as u8)
}

impl Sintonizador {
    /// Lee la tabla de ganancias del firmware y las bases de la banda base, que
    /// tiene que estar ya cargada.
    pub fn nuevo(
        r: &mut Regs<Bus>,
        chip: Chip,
        archivo: &Archivo,
        ajuste: Ajuste,
        rfe: u8,
        corte: u8,
    ) -> Result<Sintonizador, Fallo> {
        let mut tramos = [[Ganancias::default(); 2]; 8];
        // El 8852A no tiene ganancias por canal.
        let tabla = match archivo.elemento(ELEMENTO_BB_GANANCIA) {
            Some(t) => t,
            None if chip == Chip::R8852a => &[],
            None => return Err(Fallo::nuevo(Causa::FaltaFirmware, "el archivo de firmware no trae la tabla de ganancias")),
        };
        recorrer(tabla, rfe, corte, |dir, dato| {
            // La dirección dice: tipo (o subcanal y ancho), cadena, tramo y clase.
            let [tipo, cadena, tramo, clase] = dir.to_le_bytes();
            let Some(g) = tramos.get_mut(usize::from(tramo)).and_then(|t| t.get_mut(usize::from(cadena))) else {
                return Ok(());
            };
            let bytes = dato.to_le_bytes();
            let con_signo = bytes.map(|b| b as i8);
            match (clase, tipo) {
                (0, 0) => g.lna[0..4].copy_from_slice(&bytes),
                (0, 1) => g.lna[4..7].copy_from_slice(&bytes[..3]),
                (0, 2) => g.tia.copy_from_slice(&bytes[..2]),
                (2, 0) => g.puente[0..4].copy_from_slice(&bytes),
                (2, 1) => g.puente[4..7].copy_from_slice(&bytes[..3]),
                (3, 0) => g.compresion_lna[0..4].copy_from_slice(&bytes),
                (3, 1) => g.compresion_lna[4..7].copy_from_slice(&bytes[..3]),
                (3, 2) => g.compresion_tia[0..4].copy_from_slice(&bytes),
                (3, 3) => g.compresion_tia[4..8].copy_from_slice(&bytes),
                (1, _) => match (tipo >> 4, tipo & 0x0f) {
                    (0, _) => g.ajuste20 = con_signo[0],
                    (1, 0) => g.ajuste40[0] = con_signo[0],
                    (1, 1) => g.ajuste40[1..3].copy_from_slice(&con_signo[..2]),
                    (2, 0) => g.ajuste80[0] = con_signo[0],
                    (2, 1) => g.ajuste80[1..5].copy_from_slice(&con_signo),
                    (2, 9) => g.ajuste80[9..11].copy_from_slice(&con_signo[..2]),
                    _ => {}
                },
                _ => {}
            }
            Ok(())
        })?;
        let donde = if chip == Chip::R8852c { 0x4df0 } else { 0x49b0 };
        let base_ganancia = campo(r, donde, 0xff) as u8 as i8;
        let base_potencia = campo(r, 0x4a00, 0xff) as u8 as i8;
        r.comprobar("leer las bases de ganancia")?;
        Ok(Sintonizador { tramos, ajuste, base_ganancia, base_potencia, rfe, corte })
    }

    fn ganancias(&self, r: &mut Regs<Bus>, chip: Chip, s: &Sintonia) {
        let tramo = s.tramo();
        let Some(cadenas) = self.tramos.get(tramo) else { return };
        for (cadena, g) in cadenas.iter().enumerate().take(cuantas(chip)) {
            for (pasos, valores) in [(&PASOS_LNA[..], &g.lna[..]), (&PASOS_TIA[..], &g.tia[..])] {
                for (&(dos, cinco, mascara), &v) in pasos.iter().zip(valores) {
                    let registros = if s.cinco { cinco } else { dos };
                    if let Some(&d) = registros.get(cadena) {
                        poner_campo(r, d, mascara, u32::from(v));
                    }
                }
            }
        }
    }

    /// Corrige la ganancia informada con lo medido en fábrica.
    fn correccion_de_fabrica(&self, r: &mut Regs<Bus>, chip: Chip, s: &Sintonia) {
        let tramo = s.tramo();
        if let Some(c) = self.ajuste.compensacion {
            for (cadena, dir) in [0x4acc, 0x4ad8].into_iter().enumerate().take(cuantas(chip)) {
                let v = i32::from(c.get(cadena).and_then(|t| t.get(tramo)).copied().unwrap_or(0));
                poner_campo(r, dir, 0xff, s8(v << 2));
            }
        }
        let Some(f) = self.ajuste.fabrica else { return };
        // La fila 0 es la de CCK y las siguientes las de OFDM de cada tramo.
        let ofdm = f.get(tramo + 1).copied().unwrap_or_default();
        let cck = f[0];
        let (ganancia, potencia) = (i32::from(self.base_ganancia), i32::from(self.base_potencia));
        for (cadena, dir) in [0x4694, 0x4778].into_iter().enumerate().take(cuantas(chip)) {
            let desfase = -i32::from(ofdm.get(cadena).copied().unwrap_or(0));
            poner_campo(r, dir, 0x00ff_0000, s8(-((desfase << 2) + (ganancia >> 2))));
        }
        let ofdm_a = -i32::from(ofdm[0]);
        poner_campo(r, 0x49b0, 0xff, s8((ofdm_a << 4) + ganancia));
        poner_campo(r, 0x4a00, 0xff, s8((ofdm_a << 4) + potencia));
        if !s.cinco {
            let v = (-i32::from(cck[0]) << 3) + (ganancia >> 1);
            poner_campo(r, 0x23ac, 0x7f, v.clamp(-64, 63) as u32 & 0x7f);
        }
    }

    /// El 8852BT ajusta el umbral de canal ocupado con la media de lo que se
    /// pierde en cada cadena antes del chip.
    fn umbral_de_energia(&self, r: &mut Regs<Bus>, s: &Sintonia) {
        let perdida = |cadena: usize| {
            self.ajuste.fabrica.and_then(|f| f.get(s.tramo() + 1).copied()).map_or(0, |t| {
                let desfase = -i32::from(t.get(cadena).copied().unwrap_or(0));
                (desfase << 2) + (i32::from(self.base_ganancia) >> 2)
            })
        };
        let (a, b) = (perdida(0), perdida(1));
        // Media de dos potencias en decibelios: la menor más
        // 10·log10((10^(d/10) + 1) / 2), redondeado.
        const MEDIA: [i32; 12] = [0, 1, 1, 2, 2, 3, 4, 5, 6, 7, 7, 8];
        let d = (a - b).abs();
        let media = a.min(b) + MEDIA.get(d as usize).copied().unwrap_or(d - 3);
        let sobre = (media + if media >= 0 { 2 } else { -2 }) / 4 + 16;
        poner_campo(r, 0x488c, 0x003e_0000, sobre.clamp(18, 31) as u32);
    }

    /// La potencia recibida que se informa, corregida según la parte del ancho
    /// que ocupa cada trama (media de las cadenas que hay).
    fn correccion_por_subcanal(&self, r: &mut Regs<Bus>, chip: Chip, s: &Sintonia) {
        let Some([a, b]) = self.tramos.get(s.tramo()) else { return };
        let b = if cuantas(chip) == 1 { a } else { b };
        let media = |x: i8, y: i8| u32::from(((i16::from(x) + i16::from(y)) >> 1) as u8);
        let empaquetar = |v: [u32; 4]| v[0] | v[1] << 8 | v[2] << 16 | v[3] << 24;
        let v = empaquetar([0, media(a.ajuste20, b.ajuste20), media(a.ajuste40[0], b.ajuste40[0]), media(a.ajuste40[1], b.ajuste40[1])]);
        for d in [0x49b0, 0x4a00] {
            poner_campo(r, d, 0xffff_ff00, v >> 8);
        }
        let de = |i: usize| media(a.ajuste80[i], b.ajuste80[i]);
        let v = empaquetar([media(a.ajuste40[2], b.ajuste40[2]), de(0), de(1), de(10)]);
        escribir(r, 0x49b4, v);
        escribir(r, 0x4a04, v);
        let v = empaquetar([de(2), de(3), de(4), de(9)]);
        escribir(r, 0x49b8, v);
        escribir(r, 0x4a08, v);
    }

    /// Para el envío y la banda base mientras se cambia de canal. Devuelve las
    /// colas que estaban activas.
    fn detener(&self, r: &mut Regs<Bus>, chip: Chip, ordenes: &mut Ordenes) -> Result<u16, Fallo> {
        let activas = r.l16(0xc348);
        ordenes.colas_de_envio(r, chip, 0)?;
        // Sin informes de cada trama recibida mientras tanto.
        r.quitar32(0xce40, 0x1);
        if matches!(chip, Chip::R8852a | Chip::R8852c) {
            // Sin detección de radares mientras tanto.
            quitar(r, 0x0000, 1 << 31);
        }
        for &(d, bit) in antes_del_cambio(chip) {
            poner(r, d, bit);
        }
        // Convertidores parados.
        poner_campo(r, 0x20fc, 0xff00_0000, 0xf);
        espera::pausa_us(40);
        if chip != Chip::R8852a {
            let (cck, bit) = sin_cck(chip);
            poner(r, cck, bit);
            poner(r, 0x0c3c, 1 << 9);
            for &d in puertos_de(chip) {
                poner_campo(r, d, 0x7000_0000, 0x7);
            }
            espera::pausa_us(1);
        }
        poner_campo(r, 0x0704, 0x2, 0);
        r.comprobar("parar la banda base para cambiar de canal")?;
        Ok(activas)
    }

    fn reanudar(&self, r: &mut Regs<Bus>, chip: Chip, s: &Sintonia, ordenes: &mut Ordenes, activas: u16) -> Result<(), Fallo> {
        // Informes de recepción: cabecera física, datos del MAC y suma, al
        // equipo.
        r.e32(0xce40, 1 << 5 | 1 << 3 | 1 << 1 | 1);
        r.poner_campo32(0x9c18, 0x3, 1);
        poner_campo(r, 0x20fc, 0xff00_0000, 0);
        if matches!(chip, Chip::R8852a | Chip::R8852c) {
            poner(r, 0x0000, 1 << 31);
        }
        for &(d, bit) in antes_del_cambio(chip) {
            quitar(r, d, bit);
        }
        if chip != Chip::R8852a {
            for &d in puertos_de(chip) {
                poner_campo(r, d, 0x7000_0000, 0);
            }
        }
        poner_campo(r, 0x0704, 0x2, 1);
        if chip != Chip::R8852a {
            if !s.cinco {
                let (cck, bit) = sin_cck(chip);
                quitar(r, cck, bit);
            }
            quitar(r, 0x0c3c, 1 << 9);
        }
        r.comprobar("reanudar la banda base")?;
        ordenes.colas_de_envio(r, chip, activas)
    }

    /// Cambia de canal.
    pub fn sintonizar(
        &self,
        r: &mut Regs<Bus>,
        chip: Chip,
        s: &Sintonia,
        ordenes: &mut Ordenes,
        monitor: bool,
    ) -> Result<(), Fallo> {
        if matches!(chip, Chip::R8922a | Chip::R8922d) {
            return Err(Fallo::no_soportado("la sintonía de canal de este chip"));
        }
        if s.seis && chip != Chip::R8852c {
            return Err(Fallo::no_soportado("la banda de 6 GHz en este chip"));
        }
        let activas = self.detener(r, chip, ordenes)?;
        mac(r, chip, s);
        let resultado = match chip {
            Chip::R8852a => sintonia_8852a::banda_base_y_radio(r, s),
            Chip::R8852c => sintonia_8852c::banda_base_y_radio(r, self, s),
            _ => self.banda_base(r, chip, s, monitor).and_then(|()| radio(r, chip, s)),
        };
        // Se reanuda también si algo falló, para no dejar el chip parado.
        let vuelta = self.reanudar(r, chip, s, ordenes, activas);
        resultado.and(vuelta)
    }

    fn banda_base(&self, r: &mut Regs<Bus>, chip: Chip, s: &Sintonia, monitor: bool) -> Result<(), Fallo> {
        let bt = chip == Chip::R8852bt;
        if !s.cinco {
            let i = usize::from(s.primario.saturating_sub(1)).min(13);
            poner_campo(r, 0x23b0, 0x7_ffff, UMBRAL_BARKER[i]);
            poner_campo(r, 0x23b4, 0x7_ffff, UMBRAL_CCK[i]);
        }
        let dos = u32::from(!s.cinco);
        poner_campo(r, 0x4738, 0x2_0000, dos);
        if chip != Chip::R8851b {
            poner_campo(r, 0x4aa4, 0x2_0000, dos);
        }
        poner_campo(r, 0x49c0, 0x7f, compensacion_de_reloj(s.central));
        let filtro = if s.central == 14 { &FILTRO_14 } else { &FILTRO_CCK };
        for (i, &v) in filtro.iter().enumerate() {
            poner_campo(r, 0x2300 + 4 * i as u32, 0x00ff_ffff, v);
        }
        self.ganancias(r, chip, s);
        self.correccion_de_fabrica(r, chip, s);
        if bt {
            self.umbral_de_energia(r, s);
        }
        self.correccion_por_subcanal(r, chip, s);

        anchura(r, chip, s, self.ajuste.adc, self.rfe);

        // El CCK solo existe en 2,4 GHz.
        poner_campo(r, 0x0700, 0x20, u32::from(!s.cinco));
        poner_campo(r, 0x2344, 1 << 31, u32::from(s.cinco));
        if chip == Chip::R8851b {
            poner_campo(r, 0x0c80, 1 << 31, u32::from(s.cinco));
            muesca(r, s);
            recorte_de_picos(r, s);
        }
        if bt || chip == Chip::R8851b {
            tono_espurio(r, chip, s);
        }
        antena_compartida(r, chip, s);
        poner_campo(r, 0x0734, 0x00ff_0000, u32::from(s.codigo(s.central)));
        mascara_de_5_mhz(r, chip, s);
        if monitor && chip != Chip::R8851b {
            quitar(r, 0x47d4, 0x100);
        }
        banda_base::pulso_con_puertos(r, puertos_de(chip));
        r.comprobar("sintonizar la banda base")
    }
}

pub(crate) fn cuantas(chip: Chip) -> usize {
    usize::from(banda_base::cadenas(chip))
}

/// Las puertas de la banda base que se cierran mientras se reinicia.
fn puertos_de(chip: Chip) -> &'static [u32] {
    if chip == Chip::R8851b { &[0x1200] } else { &[0x1200, 0x3200] }
}

/// Lo que se congela del seguimiento de potencia mientras se cambia de canal:
/// (registro, bit).
fn antes_del_cambio(chip: Chip) -> &'static [(u32, u32)] {
    const B30: u32 = 1 << 30;
    match chip {
        Chip::R8852b => &[(0x58dc, B30), (0x78dc, B30), (0x5818, B30), (0x7818, B30)],
        Chip::R8851b => &[(0x58dc, B30), (0x5818, B30)],
        Chip::R8852c => &[(0x5818, B30), (0x5820, 1 << 31), (0x7818, B30), (0x7820, 1 << 31)],
        _ => &[(0x5818, B30), (0x7818, B30)],
    }
}

/// Dónde se apaga la recepción de CCK: (registro, bit).
fn sin_cck(chip: Chip) -> (u32, u32) {
    if chip == Chip::R8852c { (0x2320, 1) } else { (0x2344, 1 << 31) }
}

/// La cadena que en 2,4 GHz comparte el amplificador de entrada con el
/// Bluetooth (la B de los 8852B y BT). El 8851B solo lo suelta en 5 GHz.
fn antena_compartida(r: &mut Regs<Bus>, chip: Chip, s: &Sintonia) {
    if chip == Chip::R8851b {
        if s.cinco {
            quitar(r, 0x4738, 1 << 19 | 1 << 22);
            quitar(r, 0x49c4, 0x4000);
            quitar(r, 0x49c0, 0x03c0_0000);
            quitar(r, 0x4420, 1 << 31);
            quitar(r, 0x0c6c, 1 << 21);
        }
        return;
    }
    let dos = !s.cinco;
    poner_campo(r, 0x4738, 1 << 19, u32::from(dos));
    quitar(r, 0x4738, 1 << 22);
    poner_campo(r, 0x4aa4, 1 << 19 | 1 << 22, if dos { 0x9 } else { 0 });
    poner_campo(r, 0x476c, 0xff00_0000, if dos { 0x20 } else { 0x1a });
    poner_campo(r, 0x4778, 0x0000_00ff, if dos { 0x30 } else { 0x2a });
    poner_campo(r, 0x0980, 0x001e_0000, if dos { 0 } else { 0xc });
    poner_campo(r, 0x49c4, 0x4000, u32::from(dos));
    poner_campo(r, 0x49c0, 0x03c0_0000, if dos { 0x2 } else { 0 });
    poner(r, 0x4420, 1 << 31);
    poner_campo(r, 0x0c6c, 1 << 21, u32::from(dos));
}

/// Anchura y subcanales en el MAC, y qué tasas se comprueban en cada banda.
fn mac(r: &mut Regs<Bus>, chip: Chip, s: &Sintonia) {
    r.poner_campo8(0xc010, 0x3, s.ancho);
    let subcanales = match s.ancho {
        3 => s.subcanal(20) | s.subcanal(40) << 4 | s.subcanal(80) << 8,
        2 => s.subcanal(20) | s.subcanal(40) << 4,
        1 => s.subcanal(20),
        _ => 0,
    };
    r.e32(0xc088, subcanales);
    // El bit de banda no existe en el 8852A.
    if s.cinco {
        if chip != Chip::R8852a {
            r.quitar8(0xc628, 0x10);
        }
        r.poner8(0xc628, 0x3);
    } else {
        if chip != Chip::R8852a {
            r.poner8(0xc628, 0x10);
        }
        r.quitar8(0xc628, 0x3);
    }
}

/// Los convertidores del 8851B.
fn convertidores_8851b(r: &mut Regs<Bus>, s: &Sintonia, adc: u8) {
    let reloj = match adc {
        0x11 => 0x5,
        0x09 => 0x3,
        _ => 0x4,
    };
    poner_campo(r, 0xc0d8, 0x1e0, reloj);
    poner_campo(r, 0xc0c4, 0x003e_0000, 0xf);
    poner_campo(r, 0xc0e8, 0xffff_0000, 0xa);
    poner_campo(r, 0xc0ec, 0x00ff_0000, 0x3);
    poner_campo(r, 0xc0d4, 0x780, 0x8);
    poner_campo(r, 0xc0d4, 0x7800, 0x2);
    poner_campo(r, 0xc0d4, 0x0c00_0000, 0x2);
    poner_campo(r, 0xc0ec, 0x6000, if s.ancho == 2 { 0 } else { 2 });
    poner_campo(r, 0xc0e4, 0x30, 2);
    poner_campo(r, 0xc0f0, 1 << 16, 0);
    poner_campo(r, 0x12a0, 0xff80_0000, 0x92);
}

/// Los convertidores de una cadena del 8852BT, según se use todo el ancho de
/// 80 MHz o menos. `rfe` es el tipo de placa.
pub(crate) fn convertidores_8852bt(r: &mut Regs<Bus>, cadena: u32, ochenta: bool, rfe: u8) {
    let base = cadena * 0x100;
    convertidores_8852bt_sin_ancho(r, cadena);
    poner_campo(r, 0xc0d4 + base, 0x7800, 0x2);
    poner_campo(r, 0xc0d4 + base, 0x0c00_0000, if ochenta { 0x2 } else { 0x3 });
    poner_campo(r, 0xc0d8 + base, 0x1e0, if ochenta { 0x8 } else { 0xf });
    poner_campo(r, 0xc0c4 + base, 0x003e_0000, 0);
    poner_campo(r, 0xc0ec + base, 0x00ff_0000, if rfe >= 51 { 0x2 } else { 0x3 });
    poner_campo(r, 0x0704, 0x300, u32::from(ochenta));
}

/// Lo de esos convertidores que no depende de la anchura.
pub(crate) fn convertidores_8852bt_sin_ancho(r: &mut Regs<Bus>, cadena: u32) {
    let base = cadena * 0x100;
    poner_campo(r, 0xc0d4 + base, 0x780, 0x8);
    poner_campo(r, 0xc0e8 + base, 0xffff_0000, 0x9);
    poner_campo(r, 0xc0e4 + base, 0x30, 0x2);
    poner_campo(r, 0x12a0 + cadena * 0x2000, 0xff80_0000, 0x49);
    poner_campo(r, 0xc0ec + base, 0x6000, 0);
}

fn anchura(r: &mut Regs<Bus>, chip: Chip, s: &Sintonia, adc: u8, rfe: u8) {
    let lugar = u32::from(s.lugar);
    let camino_solo = campo(r, 0x49c4, 0xf);
    poner_campo(r, 0x49c0, 0xc000_0000, u32::from(s.ancho));
    poner_campo(r, 0x49c4, 0x3000, 0);
    poner_campo(r, 0x49c4, 0xf00, if s.ancho == 0 { 0 } else { lugar });
    if chip == Chip::R8851b {
        if s.ancho == 1 {
            poner_campo(r, 0x237c, 0x1, u32::from(lugar == 1));
        }
        convertidores_8851b(r, s, adc);
        return;
    }
    for d in [0x12ac, 0x32ac] {
        poner_campo(r, d, 0x00ff_f000, 0x333);
    }
    if s.ancho == 0 && chip == Chip::R8852bt {
        poner(r, 0x4738, 1 << 16);
        poner(r, 0x4aa4, 1 << 16);
    }
    if s.ancho == 1 {
        poner_campo(r, 0x237c, 0x1, u32::from(lugar == 1));
    }
    for cadena in 0..2u32 {
        let base = cadena * 0x100;
        if chip == Chip::R8852b {
            poner_campo(r, 0xc0ec + base, 0x6000, 0);
            poner_campo(r, 0xc0e4 + base, 0x30, 2);
        } else {
            convertidores_8852bt(r, cadena, s.ancho == 2, rfe);
        }
    }
    // Con una sola cadena de recepción, la otra se queda sin reloj.
    if camino_solo == 1 {
        poner_campo(r, 0x32ac, 0x00ff_f000, 0x111);
    } else if camino_solo == 2 {
        poner_campo(r, 0x12ac, 0x00ff_f000, 0x111);
    }
}

/// Los armónicos del reloj que caen dentro de algunos canales de 5 GHz (MHz):
/// el 8852BT tiene el de 5760 y el 8851B, además, el de 5280.
fn espurio(chip: Chip, s: &Sintonia) -> Option<i32> {
    match (s.cinco, s.central) {
        (true, 151 | 153 | 155 | 163) => Some(5760),
        (true, 54 | 58) if chip == Chip::R8851b => Some(5280),
        _ => None,
    }
}

/// Se le dice a la banda base qué tono del armónico ignorar.
fn tono_espurio(r: &mut Regs<Bus>, chip: Chip, s: &Sintonia) {
    let Some(mhz) = espurio(chip, s) else {
        quitar(r, 0x42c8, 1 << 23);
        return;
    };
    poner_campo(r, 0x42b0, 0x7ff, tono_fino(mhz, s));
    poner(r, 0x42c8, 1 << 23);
}

/// Dónde cae un armónico de `mhz` para una muesca: la subportadora de
/// 312,5 kHz y los cuartos de ella que sobran.
pub(crate) fn tono_de_muesca(mhz: i32, s: &Sintonia) -> (u32, u32) {
    let diferencia = (mhz - i32::from(s.centro_mhz)) * 1_000_000;
    let (indice, resto) = (diferencia.div_euclid(312_500), diferencia.rem_euclid(312_500));
    let tono = match s.ancho {
        0 => (indice + 32).rem_euclid(64),
        1 => indice.rem_euclid(128),
        _ => indice.rem_euclid(256),
    };
    (tono as u32, ((resto + 39_062) / 78_125) as u32)
}

/// La subportadora de 78,125 kHz (de 2048) en la que cae un armónico.
pub(crate) fn tono_fino(mhz: i32, s: &Sintonia) -> u32 {
    let diferencia = (mhz - i32::from(s.centro_mhz)) * 1_000_000;
    let tono = (diferencia + diferencia.signum() * 39_062) / 78_125;
    tono.rem_euclid(2048) as u32
}

/// La muesca del 8851B sobre el armónico, en subportadoras de 312,5 kHz.
fn muesca(r: &mut Regs<Bus>, s: &Sintonia) {
    let Some(mhz) = espurio(Chip::R8851b, s) else {
        quitar(r, 0x46e4, 0x1000);
        quitar(r, 0x47a4, 0x1000);
        return;
    };
    let (tono, fraccion) = tono_de_muesca(mhz, s);
    poner_campo(r, 0x46e4, 0xff, tono);
    poner_campo(r, 0x46e4, 0xc00, fraccion);
    quitar(r, 0x46e4, 0x1000);
    poner(r, 0x46e4, 0x1000);
    quitar(r, 0x47a4, 0x1000);
}

/// El recorte de picos del envío del 8851B, más fuerte en los canales de los
/// bordes de 2,4 GHz.
fn recorte_de_picos(r: &mut Regs<Bus>, s: &Sintonia) {
    let borde = !s.cinco && s.ancho == 0 && matches!(s.central, 1 | 13);
    let [a, b, c, d] = if borde { [0xf8, 0x120, 0x0, 0x3] } else { [0x120, 0x3ff, 0x3, 0x7] };
    poner_campo(r, 0x4b30, 0x3ff, a);
    poner_campo(r, 0x4b30, 0x000f_fc00, b);
    poner_campo(r, 0x4b3c, 0xf000, c);
    poner_campo(r, 0x4b3c, 0x000f_0000, d);
}

/// Con el primario pegado a un borde, se recortan los 5 MHz de fuera.
pub(crate) fn mascara_de_5_mhz(r: &mut Regs<Bus>, chip: Chip, s: &Sintonia) {
    let (usar, abajo) = match s.ancho {
        1 => (true, s.lugar == 2),
        2 => (s.lugar == 3 || s.lugar == 4, s.lugar == 4),
        _ => (false, false),
    };
    let (registros, (reparto, bit)) = if chip == Chip::R8852c {
        ([0x4c4c, 0x4d10], (0x4450, 1 << 24))
    } else {
        ([0x46f8, 0x47b8], (0x4440, 1 << 31))
    };
    let caminos = &registros[..cuantas(chip).min(2)];
    if !usar {
        for &d in caminos {
            quitar(r, d, 0x1000);
        }
        quitar(r, reparto, bit);
        return;
    }
    for &d in caminos {
        poner_campo(r, d, 0x3f, 0x4);
        poner(r, d, 0x1000);
        poner_campo(r, d, 0x100, u32::from(!abajo));
        poner_campo(r, d, 0x40, u32::from(abajo));
    }
    poner(r, reparto, bit);
}

const CANAL_RF: u32 = 0x18;
/// La copia del registro de canal en la otra parte de la radio.
const CANAL_RF_DIGITAL: u32 = 0x1_0018;

/// Escribe el canal en la cadena A y espera a que el sintetizador lo tome.
fn sintetizador(r: &mut Regs<Bus>, chip: Chip, valor: u32) -> Result<bool, Fallo> {
    let bt = chip == Chip::R8852bt;
    let guardado = if bt {
        rf_escribir(r, chip, 0, 0xd3, 0x100, 1)?;
        0
    } else {
        let v = rf_leer(r, chip, 0, 0xb1, TODO_RF)?;
        rf_escribir(r, chip, 0, 0xb1, 0x1c0, 0x1)?;
        v
    };
    rf_escribir(r, chip, 0, CANAL_RF, TODO_RF, valor)?;
    let mut falla = None;
    let tomado = espera::hasta(1_000, || match rf_leer(r, chip, 0, 0xb7, 0x100) {
        Ok(v) => v == 0,
        Err(f) => {
            falla = Some(f);
            true
        }
    });
    if let Some(f) = falla {
        return Err(f);
    }
    if bt {
        rf_escribir(r, chip, 0, 0xd3, 0x100, 0)?;
    } else {
        rf_escribir(r, chip, 0, 0xb1, TODO_RF, guardado)?;
    }
    Ok(tomado)
}

/// El oscilador de la radio tiene que quedar enganchado; si no, se le empuja de
/// tres maneras, cada una más fuerte que la anterior.
fn enganchar(r: &mut Regs<Bus>, chip: Chip) -> Result<(), Fallo> {
    let libre = |r: &mut Regs<Bus>| -> Result<bool, Fallo> { Ok(rf_leer(r, chip, 0, 0xc5, 0x8000)? == 0) };
    if libre(r)? {
        for (mascara, v) in [(0x100, 1), (0x40, 0), (0x40, 1), (0x100, 0)] {
            rf_escribir(r, chip, 0, 0xd5, mascara, v)?;
        }
    }
    espera::pausa_us(10);
    for intento in 0..2 {
        if !libre(r)? {
            return Ok(());
        }
        if intento == 1 {
            for d in [0xa0, 0xaf] {
                let v = rf_leer(r, chip, 0, d, TODO_RF)?;
                rf_escribir(r, chip, 0, d, TODO_RF, v)?;
            }
            for (d, mascara, v) in [(0xdd, 0x10, 1), (0xa0, 0xc, 0), (0xa0, 0xc, 3), (0xdd, 0x10, 0)] {
                rf_escribir(r, chip, 0, d, mascara, v)?;
            }
        }
        rf_escribir(r, chip, 0, 0xd3, 0x100, 1)?;
        let v = rf_leer(r, chip, 0, CANAL_RF, TODO_RF)?;
        sintetizador(r, chip, v)?;
        rf_escribir(r, chip, 0, 0xd3, 0x100, 0)?;
    }
    if libre(r)? {
        return Err(Fallo::nuevo(Causa::PlazoVencido, "el oscilador de la radio no engancha en este canal"));
    }
    Ok(())
}

/// Canal, anchura y filtro de cada cadena de la radio.
fn radio(r: &mut Regs<Bus>, chip: Chip, s: &Sintonia) -> Result<(), Fallo> {
    let cadenas = banda_base::cadenas(chip);
    for dir in [CANAL_RF, CANAL_RF_DIGITAL] {
        for cadena in 0..cadenas {
            let mut v = rf_leer(r, chip, cadena, dir, TODO_RF)?;
            v &= !(0x3_0000 | 0xe000 | 0x300 | 0xff);
            v |= u32::from(s.central);
            if s.cinco {
                v |= 1 << 16 | 1 << 8;
            }
            v = (v & !0xf000) | 0x1000;
            if cadena == 0 && dir == CANAL_RF {
                if sintetizador(r, chip, v)? {
                    enganchar(r, chip)?;
                }
            } else {
                rf_escribir(r, chip, cadena, dir, TODO_RF, v)?;
            }
            rf_escribir(r, chip, cadena, 0xcf, 0x1, 0)?;
            rf_escribir(r, chip, cadena, 0xcf, 0x1, 1)?;
        }
    }
    let codigo: u32 = match s.ancho {
        0 => 3,
        1 => 2,
        _ => 1,
    };
    for dir in [CANAL_RF, CANAL_RF_DIGITAL] {
        for cadena in 0..cadenas {
            let v = rf_leer(r, chip, cadena, dir, TODO_RF)?;
            let v = (v & !(0xc00 | 0xf000)) | codigo << 10 | 0x1000;
            rf_escribir(r, chip, cadena, dir, TODO_RF, v)?;
        }
    }
    // El filtro de banda base de la radio.
    let filtro = match s.ancho {
        0 => 0x1b,
        1 => 0x13,
        _ => 0xb,
    };
    for cadena in 0..cadenas {
        for (d, mascara, v) in [(0xee, 0x4, 1), (0x33, 0x1f, 0x12), (0x3f, 0x3f, filtro), (0xee, 0x4, 0)] {
            rf_escribir(r, chip, cadena, d, mascara, v)?;
        }
    }
    r.comprobar("sintonizar la radio")
}
