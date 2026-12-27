//! Sintonizadores R820T, R820T2 y R828D de Rafael Micro.
//!
//! Sus registros no se leen de vuelta donde se escriben: se guarda lo escrito.
//! Las lecturas salen siempre desde el registro 0 y con los bits al revés.

use alloc::format;

use controlador::{Fallo, espera};

use crate::comun::Bus;

const PRIMERO: u8 = 5;
const REGISTROS: usize = 27;
/// Los registros 0x05 a 0x1f recién encendido.
const INICIALES: [u8; REGISTROS] = [
    0x83, 0x32, 0x75, 0xc0, 0x40, 0xd6, 0x6c, 0xf5, 0x63, 0x75, 0x68, 0x6c, 0x83, 0x80, 0x00, 0x0f, 0x00, 0xc0, 0x30,
    0x48, 0xcc, 0x60, 0x00, 0x54, 0xae, 0x4a, 0xc0,
];

/// Desde qué MHz vale cada fila: drenador, multiplexor de entrada, filtro de
/// seguimiento y condensador del cristal.
const BANDAS: [(u32, u8, u8, u8, u8); 21] = [
    (0, 0x08, 0x02, 0xdf, 0x00), (50, 0x08, 0x02, 0xbe, 0x00), (55, 0x08, 0x02, 0x8b, 0x00),
    (60, 0x08, 0x02, 0x7b, 0x00), (65, 0x08, 0x02, 0x69, 0x00), (70, 0x08, 0x02, 0x58, 0x00),
    (75, 0x00, 0x02, 0x44, 0x00), (80, 0x00, 0x02, 0x44, 0x00), (90, 0x00, 0x02, 0x34, 0x00),
    (100, 0x00, 0x02, 0x34, 0x00), (110, 0x00, 0x02, 0x24, 0x00), (120, 0x00, 0x02, 0x24, 0x00),
    (140, 0x00, 0x02, 0x14, 0x00), (180, 0x00, 0x02, 0x13, 0x00), (220, 0x00, 0x02, 0x13, 0x00),
    (250, 0x00, 0x02, 0x11, 0x00), (280, 0x00, 0x02, 0x00, 0x00), (310, 0x00, 0x41, 0x00, 0x00),
    (450, 0x00, 0x41, 0x00, 0x00), (588, 0x00, 0x40, 0x00, 0x00), (650, 0x00, 0x40, 0x00, 0x00),
];

pub struct R820t {
    dir: u8,
    cristal: u32,
    es_828d: bool,
    copia: [u8; REGISTROS],
    /// El código de calibración del filtro y para qué ancho se sacó.
    filtro: Option<(u32, u8)>,
}

/// Cómo queda el filtro de canal según el ancho.
struct Canal {
    fi_khz: u32,
    calibrar_khz: u32,
    paso_alto: u8,
}

fn canal_de(ancho_hz: u32) -> Canal {
    match ancho_hz {
        0..=6_000_000 => Canal { fi_khz: 3570, calibrar_khz: 56_000, paso_alto: 0x6b },
        6_000_001..=7_000_000 => Canal { fi_khz: 4570, calibrar_khz: 63_000, paso_alto: 0x2a },
        _ => Canal { fi_khz: 4570, calibrar_khz: 68_500, paso_alto: 0x0b },
    }
}

impl R820t {
    pub fn nuevo(es_828d: bool) -> R820t {
        let (dir, cristal) = if es_828d { (0x3a, 16_000_000) } else { (0x1a, 28_800_000) };
        R820t { dir, cristal, es_828d, copia: INICIALES, filtro: None }
    }

    pub fn nombre(&self) -> &'static str {
        if self.es_828d { "R828D" } else { "R820T" }
    }

    /// Los puentes que lo llevan solo dejan escribir un registro cada vez.
    fn escribir(&mut self, bus: &mut dyn Bus, registro: u8, valor: u8) -> Result<(), Fallo> {
        if let Some(c) = registro.checked_sub(PRIMERO).and_then(|i| self.copia.get_mut(usize::from(i))) {
            *c = valor;
        }
        bus.enviar(self.dir, &[registro, valor])
    }

    /// Cambia los bits de `mascara`.
    fn poner(&mut self, bus: &mut dyn Bus, registro: u8, valor: u8, mascara: u8) -> Result<(), Fallo> {
        let antes = registro.checked_sub(PRIMERO).and_then(|i| self.copia.get(usize::from(i))).copied().unwrap_or(0);
        self.escribir(bus, registro, (antes & !mascara) | (valor & mascara))
    }

    fn leer(&self, bus: &mut dyn Bus, destino: &mut [u8]) -> Result<(), Fallo> {
        bus.preguntar(self.dir, 0x00, destino)?;
        for b in destino {
            *b = b.reverse_bits();
        }
        Ok(())
    }

    pub fn iniciar(&mut self, bus: &mut dyn Bus) -> Result<(), Fallo> {
        self.filtro = None;
        for (i, v) in INICIALES.into_iter().enumerate() {
            self.escribir(bus, PRIMERO + i as u8, v)?;
        }
        Ok(())
    }

    fn entrada(&mut self, bus: &mut dyn Bus, oscilador_hz: u32) -> Result<(), Fallo> {
        let mhz = oscilador_hz / 1_000_000;
        let (_, drenador, mux, seguimiento, condensador) =
            BANDAS.iter().rev().find(|b| mhz >= b.0).copied().unwrap_or(BANDAS[0]);
        self.poner(bus, 0x17, drenador, 0x08)?;
        self.poner(bus, 0x1a, mux, 0xc3)?;
        self.escribir(bus, 0x1b, seguimiento)?;
        // Sin medir el cristal: el R820T usa los 0 pF altos y el R828D los bajos.
        let cristal = if self.es_828d { condensador | 0x08 } else { condensador };
        self.poner(bus, 0x10, cristal, 0x0b)?;
        self.poner(bus, 0x08, 0, 0x3f)?;
        self.poner(bus, 0x09, 0, 0x3f)
    }

    /// Engancha el oscilador en `hz`.
    fn oscilador(&mut self, bus: &mut dyn Bus, hz: u32) -> Result<(), Fallo> {
        const VCO_MINIMO: u32 = 1_770_000;
        let khz = hz / 1000;
        let referencia = self.cristal / 1000;
        self.poner(bus, 0x10, 0x00, 0x10)?;
        self.poner(bus, 0x1a, 0x00, 0x0c)?;
        self.poner(bus, 0x12, 0x80, 0xe0)?;
        let mut mezclador: u32 = 2;
        let mut divisor: u8 = 0;
        while mezclador <= 64 {
            let vco = khz.saturating_mul(mezclador);
            if (VCO_MINIMO..VCO_MINIMO * 2).contains(&vco) {
                let mut m = mezclador;
                while m > 2 {
                    m >>= 1;
                    divisor += 1;
                }
                break;
            }
            mezclador <<= 1;
        }
        if mezclador > 64 {
            return Err(Fallo::protocolo(format!("el {} no llega a {hz} Hz", self.nombre())));
        }
        let mut datos = [0u8; 5];
        self.leer(bus, &mut datos)?;
        let ajuste = (datos[4] & 0x30) >> 4;
        if !self.es_828d {
            if ajuste > 2 {
                divisor = divisor.saturating_sub(1);
            } else if ajuste < 2 {
                divisor = divisor.saturating_add(1);
            }
        }
        self.poner(bus, 0x10, divisor << 5, 0xe0)?;
        let vco = khz * mezclador;
        let mut entero = vco / (2 * referencia);
        let mut fraccion = vco - 2 * referencia * entero;
        // Los extremos de la fracción no enganchan.
        if fraccion < referencia / 64 {
            fraccion = 0;
        } else if fraccion > referencia * 127 / 64 {
            fraccion = 0;
            entero += 1;
        } else if fraccion > referencia * 127 / 128 && fraccion < referencia {
            fraccion = referencia * 127 / 128;
        } else if fraccion > referencia && fraccion < referencia * 129 / 128 {
            fraccion = referencia * 129 / 128;
        }
        let ni = entero.saturating_sub(13) / 4;
        let si = entero.saturating_sub(4 * ni + 13);
        self.escribir(bus, 0x14, (ni as u8).wrapping_add((si as u8) << 6))?;
        self.poner(bus, 0x12, if fraccion == 0 { 0x08 } else { 0x00 }, 0x08)?;
        let mut n: u32 = 2;
        let mut sdm: u32 = 0;
        while fraccion > 1 {
            if fraccion > 2 * referencia / n {
                sdm += 32768 / (n / 2);
                fraccion -= 2 * referencia / n;
                if n >= 0x8000 {
                    break;
                }
            }
            n <<= 1;
            if n > 0x1_0000 {
                break;
            }
        }
        self.escribir(bus, 0x16, (sdm >> 8) as u8)?;
        self.escribir(bus, 0x15, sdm as u8)?;
        for intento in 0..2 {
            espera::pausa_ms(10);
            let mut d = [0u8; 3];
            self.leer(bus, &mut d)?;
            if d[2] & 0x40 != 0 {
                return self.poner(bus, 0x1a, 0x08, 0x08);
            }
            if intento == 0 {
                // Más corriente al oscilador.
                self.poner(bus, 0x12, 0x60, 0xe0)?;
            }
        }
        Err(Fallo::plazo(&format!("el enganche del oscilador del {} en {hz} Hz", self.nombre())))
    }

    fn calibrar(&mut self, bus: &mut dyn Bus, ancho_hz: u32, canal: &Canal) -> Result<u8, Fallo> {
        if let Some((ancho, codigo)) = self.filtro
            && ancho == ancho_hz
        {
            return Ok(codigo);
        }
        let mut codigo = 0;
        for _ in 0..2 {
            self.poner(bus, 0x0b, canal.paso_alto, 0x60)?;
            self.poner(bus, 0x0f, 0x04, 0x04)?;
            self.poner(bus, 0x10, 0x00, 0x03)?;
            self.oscilador(bus, canal.calibrar_khz * 1000)?;
            self.poner(bus, 0x0b, 0x10, 0x10)?;
            espera::pausa_ms(1);
            self.poner(bus, 0x0b, 0x00, 0x10)?;
            self.poner(bus, 0x0f, 0x00, 0x04)?;
            let mut d = [0u8; 5];
            self.leer(bus, &mut d)?;
            codigo = d[4] & 0x0f;
            if codigo != 0 && codigo != 0x0f {
                break;
            }
        }
        if codigo == 0x0f {
            codigo = 0;
        }
        self.filtro = Some((ancho_hz, codigo));
        Ok(codigo)
    }

    /// Los ajustes de ganancia y corrientes según el sistema y la frecuencia.
    fn ganancias(&mut self, bus: &mut dyn Bus, hz: u32, t2: bool) -> Result<(), Fallo> {
        let (mezclador, bomba, divisor) = if !t2 && matches!(hz, 506_000_000 | 666_000_000 | 818_000_000) {
            (0x14, 0x28, 0x20)
        } else {
            (0x24, 0x38, 0x30)
        };
        self.poner(bus, 0x1d, 0xe5, 0xc7)?;
        self.poner(bus, 0x1c, mezclador, 0xf8)?;
        self.escribir(bus, 0x0d, 0x53)?;
        self.escribir(bus, 0x0e, 0x75)?;
        self.poner(bus, 0x05, 0x00, 0x60)?;
        self.poner(bus, 0x06, 0x00, 0x08)?;
        self.poner(bus, 0x11, bomba, 0x38)?;
        self.poner(bus, 0x17, divisor, 0x30)?;
        self.poner(bus, 0x0a, 0x40, 0x60)?;
        self.poner(bus, 0x1d, 0x00, 0x38)?;
        self.poner(bus, 0x1c, 0x00, 0x04)?;
        self.poner(bus, 0x06, 0x00, 0x40)?;
        self.poner(bus, 0x1a, 0x30, 0x30)?;
        espera::pausa_ms(250);
        self.poner(bus, 0x1d, 0x18, 0x38)?;
        self.poner(bus, 0x1c, mezclador, 0x04)?;
        self.poner(bus, 0x1e, 14, 0x1f)?;
        self.poner(bus, 0x1a, 0x20, 0x30)
    }

    /// Deja `hz` en la frecuencia intermedia, que devuelve.
    pub fn sintonizar(&mut self, bus: &mut dyn Bus, hz: u32, ancho_hz: u32, t2: bool) -> Result<u32, Fallo> {
        let canal = canal_de(ancho_hz);
        self.copia = INICIALES;
        self.poner(bus, 0x0c, 0x00, 0x0f)?;
        self.poner(bus, 0x13, 49, 0x3f)?;
        self.poner(bus, 0x1d, 0x00, 0x38)?;
        espera::pausa_ms(1);
        let codigo = self.calibrar(bus, ancho_hz, &canal)?;
        self.poner(bus, 0x0a, 0x10 | codigo, 0x1f)?;
        self.poner(bus, 0x0b, canal.paso_alto, 0xef)?;
        self.poner(bus, 0x07, 0x00, 0x80)?;
        self.poner(bus, 0x06, 0x10, 0x30)?;
        self.poner(bus, 0x1e, 0x60, 0x60)?;
        self.poner(bus, 0x05, 0x00, 0x80)?;
        self.poner(bus, 0x1f, 0x00, 0x80)?;
        self.poner(bus, 0x0f, 0x00, 0x80)?;
        self.poner(bus, 0x19, 0x60, 0x60)?;
        let fi = canal.fi_khz * 1000;
        let oscilador = hz.checked_add(fi).ok_or_else(|| crate::comun::argumento("frecuencia fuera de rango"))?;
        self.entrada(bus, oscilador)?;
        self.oscilador(bus, oscilador)?;
        self.ganancias(bus, hz, t2)?;
        Ok(fi)
    }

    pub fn dormir(&mut self, bus: &mut dyn Bus) -> Result<(), Fallo> {
        self.filtro = None;
        for (r, v) in [
            (0x06, 0xb1), (0x05, 0x03), (0x07, 0x3a), (0x08, 0x40), (0x09, 0xc0), (0x0a, 0x36),
            (0x0c, 0x35), (0x0f, 0x68), (0x11, 0x03), (0x17, 0xf4), (0x19, 0x0c),
        ] {
            self.escribir(bus, r, v)?;
        }
        Ok(())
    }
}
