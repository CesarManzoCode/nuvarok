//! Los dos ajustes que el sintonizador se hace una sola vez: el condensador
//! del cristal (solo el R828D) y el rechazo de la frecuencia imagen, con el
//! oscilador de anillo del propio chip como señal. Se prueba cada corrección
//! de ganancia y de fase y se queda la que deja menos imagen.

use controlador::{Fallo, espera};

use super::{INICIALES, PRIMERO, R820t};
use crate::comun::Bus;

/// Hasta qué magnitud se sigue buscando.
const TOPE: u8 = 9;
/// Las frecuencias del anillo que se calibran: cuánto divide a su oscilador y
/// los bits que van a los registros 0x18, 0x19 y 0x1f.
const ANILLO: [(u32, u8, u8, u8); 5] =
    [(48, 0x20, 0x03, 0x02), (16, 0x00, 0x02, 0x00), (8, 0x00, 0x01, 0x03), (6, 0x20, 0x00, 0x03), (4, 0x00, 0x00, 0x01)];

/// Corrección de ganancia y de fase; el bit 5 elige la rama I o la Q.
#[derive(Clone, Copy, Default)]
pub struct Correccion {
    pub ganancia: u8,
    pub fase: u8,
}

#[derive(Clone, Copy, PartialEq)]
enum Eje {
    Ganancia,
    Fase,
}

impl Correccion {
    fn con(mut self, eje: Eje, valor: u8) -> Correccion {
        match eje {
            Eje::Ganancia => self.ganancia = valor,
            Eje::Fase => self.fase = valor,
        }
        self
    }

    fn de(self, eje: Eje) -> u8 {
        match eje {
            Eje::Ganancia => self.ganancia,
            Eje::Fase => self.fase,
        }
    }
}

/// Los dos de al lado: desde cero, un paso por cada rama.
fn vecinos(v: u8) -> [u8; 2] {
    if v & 0x1f == 0 {
        [v & 0xc0 | 0x01, v & 0xc0 | 0x21]
    } else {
        [v.wrapping_add(1), v.wrapping_sub(1)]
    }
}

type Punto = (Correccion, u16);

fn menor(a: Punto, b: Punto) -> Punto {
    if b.1 < a.1 { b } else { a }
}

impl R820t {
    fn copiado(&self, registro: u8) -> u8 {
        registro.checked_sub(PRIMERO).and_then(|i| self.copia.get(usize::from(i))).copied().unwrap_or(0)
    }

    pub(super) fn escribir_inicio(&mut self, bus: &mut dyn Bus) -> Result<(), Fallo> {
        for (i, v) in INICIALES.into_iter().enumerate() {
            self.escribir(bus, PRIMERO + i as u8, v)?;
        }
        Ok(())
    }

    /// Qué condensador deja engancharse al cristal: la mayor de tres medidas.
    pub(super) fn medir_cristal(&mut self, bus: &mut dyn Bus) -> Result<u8, Fallo> {
        let mut elegido = 0;
        for _ in 0..3 {
            self.escribir_inicio(bus)?;
            self.poner(bus, 0x10, 0x0b, 0x0b)?;
            self.poner(bus, 0x1a, 0x00, 0x0c)?;
            self.poner(bus, 0x13, 0x7f, 0x7f)?;
            self.poner(bus, 0x13, 0x00, 0x40)?;
            let mut hallado = None;
            // De 30 pF en baja excitación a 0 pF en alta.
            for (i, valor) in [0x0b, 0x02, 0x01, 0x00, 0x10].into_iter().enumerate() {
                self.poner(bus, 0x10, valor, 0x1b)?;
                espera::pausa_ms(5);
                let mut d = [0u8; 3];
                self.leer(bus, &mut d)?;
                if d[2] & 0x40 == 0 {
                    continue;
                }
                let v = d[2] & 0x3f;
                if (self.cristal == 16_000_000 && !(23..=29).contains(&v)) || v != 0x3f {
                    hallado = Some(i as u8);
                    break;
                }
            }
            let hallado = hallado.ok_or_else(|| Fallo::plazo("el enganche con ningún condensador del cristal"))?;
            elegido = elegido.max(hallado);
        }
        Ok(elegido)
    }

    /// El nivel de la imagen: seis lecturas sin la mayor ni la menor.
    fn medir(&self, bus: &mut dyn Bus) -> Result<u16, Fallo> {
        espera::pausa_ms(5);
        let (mut suma, mut minimo, mut maximo) = (0u16, u8::MAX, 0u8);
        for _ in 0..6 {
            let mut d = [0u8; 2];
            self.leer(bus, &mut d)?;
            suma = suma.saturating_add(u16::from(d[1]));
            minimo = minimo.min(d[1]);
            maximo = maximo.max(d[1]);
        }
        Ok(suma.saturating_sub(u16::from(minimo)).saturating_sub(u16::from(maximo)))
    }

    fn probar(&mut self, bus: &mut dyn Bus, c: Correccion) -> Result<Punto, Fallo> {
        self.escribir(bus, 0x08, c.ganancia)?;
        self.escribir(bus, 0x09, c.fase)?;
        Ok((c, self.medir(bus)?))
    }

    fn mejor_vecino(&mut self, bus: &mut dyn Bus, c: Correccion, eje: Eje) -> Result<Punto, Fallo> {
        let mut mejor = self.probar(bus, c)?;
        for v in vecinos(c.de(eje)) {
            mejor = menor(mejor, self.probar(bus, c.con(eje, v))?);
        }
        Ok(mejor)
    }

    /// Sigue subiendo por `eje` mientras no empeore.
    fn avanzar(&mut self, bus: &mut dyn Bus, mut mejor: Punto, eje: Eje) -> Result<Punto, Fallo> {
        let mut c = mejor.0;
        while c.ganancia & 0x1f < TOPE && c.fase & 0x1f < TOPE {
            c = c.con(eje, c.de(eje).wrapping_add(1));
            let medido = self.probar(bus, c)?;
            if medido.1 > mejor.1 {
                break;
            }
            mejor = medido;
        }
        Ok(mejor)
    }

    /// La columna del punto y las dos de al lado, cada una con sus fases.
    fn seccion(&mut self, bus: &mut dyn Bus, c: Correccion) -> Result<Punto, Fallo> {
        let mut mejor = self.mejor_vecino(bus, c, Eje::Fase)?;
        for g in vecinos(c.ganancia) {
            mejor = menor(mejor, self.mejor_vecino(bus, c.con(Eje::Ganancia, g), Eje::Fase)?);
        }
        Ok(mejor)
    }

    /// Sube la ganancia hasta que la imagen se pueda medir.
    fn realzar(&mut self, bus: &mut dyn Bus) -> Result<(), Fallo> {
        for ganancia in 12..16 {
            self.poner(bus, 0x0c, ganancia, 0x0f)?;
            espera::pausa_ms(10);
            if self.medir(bus)? > 160 {
                break;
            }
        }
        Ok(())
    }

    fn buscar_entera(&mut self, bus: &mut dyn Bus) -> Result<Correccion, Fallo> {
        self.realzar(bus)?;
        let cero = Correccion { ganancia: self.copiado(0x08) & 0xc0, fase: self.copiado(0x09) & 0xc0 };
        // La cruz alrededor de cero dice por qué eje baja más.
        let mut mejor = self.probar(bus, cero)?;
        let mut eje = Eje::Ganancia;
        for e in [Eje::Fase, Eje::Ganancia] {
            for v in vecinos(cero.de(e)) {
                let medido = self.probar(bus, cero.con(e, v))?;
                if medido.1 < mejor.1 {
                    (mejor, eje) = (medido, e);
                }
            }
        }
        let otro = if eje == Eje::Ganancia { Eje::Fase } else { Eje::Ganancia };
        let mejor = self.avanzar(bus, mejor, eje)?;
        let mejor = self.mejor_vecino(bus, mejor.0, otro)?;
        let mejor = self.avanzar(bus, mejor, otro)?;
        let mejor = self.mejor_vecino(bus, mejor.0, eje)?;
        Ok(self.seccion(bus, mejor.0)?.0)
    }

    /// Pone el anillo en la frecuencia número `cual` y sintoniza a su lado.
    fn anillo(&mut self, bus: &mut dyn Bus, cual: usize) -> Result<(), Fallo> {
        let referencia = if self.cristal > 24_000_000 { self.cristal / 2000 } else { self.cristal / 1000 };
        let n = (0..16u32).find(|n| (16 + n) * 8 * referencia >= 3_100_000).unwrap_or(15);
        let (divisor, b18, b19, b1f) = ANILLO.get(cual).copied().unwrap_or(ANILLO[0]);
        let r18 = (self.copiado(0x18) & 0xf0 | n as u8) & 0xdf | b18;
        let r19 = self.copiado(0x19) & 0xfc | b19;
        let r1f = self.copiado(0x1f) & 0xfc | b1f;
        self.escribir(bus, 0x18, r18)?;
        self.escribir(bus, 0x19, r19)?;
        self.escribir(bus, 0x1f, r1f)?;
        let khz = ((16 + n) * 8 * referencia / divisor).saturating_sub(5300);
        self.entrada(bus, khz.saturating_mul(1000))?;
        self.oscilador(bus, khz.saturating_mul(1000))
    }

    /// Las cinco correcciones de imagen, una por tramo de frecuencias.
    pub(super) fn medir_imagen(&mut self, bus: &mut dyn Bus) -> Result<[Correccion; 5], Fallo> {
        self.escribir_inicio(bus)?;
        for (r, v, mascara) in [
            (0x05, 0x20, 0x20), (0x07, 0x00, 0x10), (0x0a, 0x0f, 0x0f), (0x0b, 0x60, 0x6f), (0x0c, 0x0b, 0x9f),
            (0x0f, 0x00, 0x08), (0x18, 0x10, 0x10), (0x1c, 0x02, 0x02), (0x1e, 0x80, 0x80), (0x06, 0x20, 0x20),
        ] {
            self.poner(bus, r, v, mascara)?;
        }
        let mut hallado = [Correccion::default(); 5];
        // Primero la del medio, entera; las demás se buscan alrededor de ella.
        self.anillo(bus, 3)?;
        let centro = self.buscar_entera(bus)?;
        hallado[3] = centro;
        for cual in [1, 0, 2, 4] {
            self.anillo(bus, cual)?;
            self.realzar(bus)?;
            let c = self.seccion(bus, centro)?.0;
            if let Some(h) = hallado.get_mut(cual) {
                *h = c;
            }
        }
        Ok(hallado)
    }
}
