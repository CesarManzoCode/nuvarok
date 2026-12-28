//! La cadena de satélite (DVB-S y S2): el demodulador M88DS3103 de Montage en
//! sus tres revisiones, el sintonizador TS2022 o TS2020 que cuelga de él y el
//! A8293 de Allegro, que alimenta la antena.

use alloc::format;

use controlador::familias::camara::{EstadoSenal, Lnb, Parametros, Sistema};
use controlador::modulo::Diario;
use controlador::{Fallo, Firmware, espera};

use crate::comun::{Bus, argumento, decibelios};
use crate::montagetablas as tablas;

const SINTONIZADOR: u8 = 0x60;
const ALIMENTADOR: u8 = 0x08;
/// El cristal del sintonizador, en kHz.
const CRISTAL_KHZ: u32 = 27_000;
/// El ritmo del transporte en paralelo, en Hz.
const RITMO_TS: u32 = 16_000_000;
/// Lo que se escribe de una vez, sin contar el registro.
const TROZO: usize = 32;

/// Qué revisión monta la placa.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Revision {
    A,
    B,
    C,
}

/// La tensión de la antena en el A8293: subiendo se va por escalones, para no
/// hundir la alimentación del aparato. `escalon` es en el que está (0: sin
/// tensión).
pub fn tension_a8293(bus: &mut dyn Bus, escalon: &mut usize, voltios: u8) -> Result<(), Fallo> {
    // Milivoltios y registro de cada escalón.
    const ESCALONES: [(u64, u8); 9] = [
        (0, 0x00), (12_709, 0x20), (13_042, 0x21), (13_375, 0x22), (14_042, 0x24), (15_042, 0x27),
        (18_042, 0x28), (18_709, 0x2a), (19_042, 0x2b),
    ];
    const ODT: u8 = 0x10;
    const NANOS_POR_MILIVOLTIO: u64 = 20;
    let meta = match voltios {
        0 => 0,
        13 => 2,
        18 => 6,
        v => return Err(argumento(format!("la antena se alimenta con 0, 13 o 18 V, no con {v}"))),
    };
    // Leer el estado borra las averías anteriores.
    let mut estado = [0u8; 1];
    bus.pedir(ALIMENTADOR, &mut estado)?;
    if meta > *escalon {
        for n in *escalon + 1..=meta {
            let (Some(&(antes, _)), Some(&(ahora, registro))) = (ESCALONES.get(n - 1), ESCALONES.get(n)) else { break };
            bus.enviar(ALIMENTADOR, &[registro | ODT])?;
            *escalon = n;
            espera::pausa_us((ahora.saturating_sub(antes) * NANOS_POR_MILIVOLTIO).div_ceil(1000));
        }
    } else {
        let registro = ESCALONES.get(meta).map_or(0, |e| e.1);
        bus.enviar(ALIMENTADOR, &[registro | ODT])?;
        *escalon = meta;
    }
    bus.enviar(ALIMENTADOR, &[0x82])?;
    espera::pausa_ms(2);
    Ok(())
}

pub struct Satelite {
    dir: u8,
    revision: Revision,
    /// La identidad que dio el chip: 0x70, 0x71 o 0x74.
    identidad: u8,
    /// Dónde contesta el aparato de reloj que llevan B y C.
    reloj: u8,
    reloj_maestro: u32,
    es_2022: bool,
    /// El sistema cuya tabla está cargada.
    tabla: Option<Sistema>,
    despierto: bool,
    sistema: Option<Sistema>,
    /// El escalón de tensión en el que está la antena; 0 sin tensión.
    escalon: usize,
}

fn leer(bus: &mut dyn Bus, dir: u8, registro: u8, destino: &mut [u8]) -> Result<(), Fallo> {
    bus.preguntar(dir, registro, destino)
}

fn leer1(bus: &mut dyn Bus, dir: u8, registro: u8) -> Result<u8, Fallo> {
    let mut b = [0u8; 1];
    leer(bus, dir, registro, &mut b)?;
    Ok(b[0])
}

fn escribir(bus: &mut dyn Bus, dir: u8, registro: u8, datos: &[u8]) -> Result<(), Fallo> {
    let mut b = [0u8; TROZO + 1];
    b[0] = registro;
    let n = datos.len().min(TROZO);
    b[1..1 + n].copy_from_slice(&datos[..n]);
    bus.enviar(dir, &b[..1 + n])
}

/// Habla con el sintonizador: el demodulador abre el paso para una sola
/// transferencia.
struct Paso<'a> {
    bus: &'a mut dyn Bus,
    demodulador: u8,
}

impl Paso<'_> {
    fn poner(&mut self, registro: u8, valor: u8) -> Result<(), Fallo> {
        escribir(self.bus, self.demodulador, 0x03, &[0x11])?;
        escribir(self.bus, SINTONIZADOR, registro, &[valor])
    }

    fn mirar(&mut self, registro: u8) -> Result<u8, Fallo> {
        escribir(self.bus, self.demodulador, 0x03, &[0x11])?;
        leer1(self.bus, SINTONIZADOR, registro)
    }

    /// El golpe que hace que el sintonizador tome lo escrito.
    fn tomar(&mut self, cual: u8) -> Result<(), Fallo> {
        self.poner(0x51, 0x1f - cual)?;
        self.poner(0x51, 0x1f)?;
        self.poner(0x50, cual)?;
        self.poner(0x50, 0x00)?;
        espera::pausa_ms(20);
        Ok(())
    }
}

impl Satelite {
    pub fn buscar(bus: &mut dyn Bus, dir: u8, revision: Revision) -> Result<Satelite, Fallo> {
        let identidad = leer1(bus, dir, 0x00)? >> 1;
        if !matches!(identidad, 0x70 | 0x71 | 0x74) {
            return Err(Fallo::no_soportado(&format!("el demodulador de satélite de identidad {identidad:#04x}")));
        }
        let mut s = Satelite {
            dir,
            revision,
            identidad,
            reloj: 0,
            reloj_maestro: 96_000_000,
            es_2022: true,
            tabla: None,
            despierto: false,
            sistema: None,
            escalon: 0,
        };
        // Sin sacar reloj; en los de la familia 0x74 y 0x71, a cero.
        escribir(bus, dir, 0x29, &[if identidad == 0x70 { 0x80 } else { 0x00 }])?;
        s.reposo(bus)?;
        if revision != Revision::A {
            s.paso_reloj(bus, true)?;
            s.reloj = match revision {
                Revision::C => 0x2e,
                _ if leer1(bus, dir, 0x29)? & 0x80 == 0 => 0x21,
                _ => 0x20,
            };
        }
        s.buscar_sintonizador(bus)?;
        Ok(s)
    }

    fn cambiar(&self, bus: &mut dyn Bus, registro: u8, mascara: u8, valor: u8) -> Result<(), Fallo> {
        let antes = leer1(bus, self.dir, registro)?;
        escribir(bus, self.dir, registro, &[antes & !mascara | valor & mascara])
    }

    fn poner(&self, bus: &mut dyn Bus, registro: u8, valor: u8) -> Result<(), Fallo> {
        escribir(bus, self.dir, registro, &[valor])
    }

    /// La llave del bus del aparato de reloj.
    fn paso_reloj(&self, bus: &mut dyn Bus, cerrado: bool) -> Result<(), Fallo> {
        let (r, bit) = if self.identidad == 0x71 { (0x04, 0x10) } else { (0x11, 0x01) };
        self.cambiar(bus, r, bit, if cerrado { bit } else { 0 })
    }

    fn reloj_poner(&self, bus: &mut dyn Bus, registro: u8, valor: u8) -> Result<(), Fallo> {
        self.paso_reloj(bus, false)?;
        self.poner(bus, 0x03, 0x11)?;
        let r = escribir(bus, self.reloj, registro, &[valor]);
        self.paso_reloj(bus, true)?;
        r
    }

    fn reloj_leer(&self, bus: &mut dyn Bus, registro: u8) -> Result<u8, Fallo> {
        self.paso_reloj(bus, false)?;
        self.poner(bus, 0x03, if self.identidad == 0x71 { 0x11 } else { 0x12 })?;
        let r = leer1(bus, self.reloj, registro);
        self.paso_reloj(bus, true)?;
        r
    }

    fn buscar_sintonizador(&mut self, bus: &mut dyn Bus) -> Result<(), Fallo> {
        let mut t = Paso { bus, demodulador: self.dir };
        if t.mirar(0x00)? & 0x03 == 0x00 {
            t.poner(0x00, 0x01)?;
            espera::pausa_ms(2);
        }
        t.poner(0x00, 0x03)?;
        espera::pausa_ms(2);
        self.es_2022 = match t.mirar(0x00)? {
            0x01 | 0x41 | 0x81 => false,
            0x83 | 0xc3 => true,
            v => return Err(Fallo::no_soportado(&format!("el sintonizador de satélite de identidad {v:#04x}"))),
        };
        if self.es_2022 {
            t.poner(0x42, 0x60)?;
            t.poner(0x62, 0x6c)?;
        }
        t.poner(0x00, 0x00)
    }

    /// Demodulador a dormir.
    fn reposo(&self, bus: &mut dyn Bus) -> Result<(), Fallo> {
        self.cambiar(bus, 0x08, 0x01, 0x00)?;
        if self.identidad == 0x71 && self.reloj != 0 {
            self.reloj_poner(bus, 0x10, 0x00)?;
            self.reloj_poner(bus, 0x11, 0x00)?;
        }
        self.cambiar(bus, 0x04, 0x01, 0x01)?;
        self.cambiar(bus, 0x23, 0x10, 0x10)
    }

    /// Despierta el demodulador, le carga el firmware si no lo tiene y
    /// enciende el sintonizador.
    pub fn iniciar(&mut self, bus: &mut dyn Bus, firmware: &Firmware, diario: &mut Diario) -> Result<(), Fallo> {
        if self.despierto {
            return Ok(());
        }
        if self.revision == Revision::C {
            self.cambiar(bus, 0x0b, 0x90, 0x80)?;
            self.reloj_poner(bus, 0x04, 0x01)?;
            self.reloj_poner(bus, 0x04, 0x00)?;
            espera::pausa_ms(1);
            self.cambiar(bus, 0x04, 0x01, 0x00)?;
            self.reloj_poner(bus, 0x10, 0x01)?;
            self.reloj_poner(bus, 0x11, 0x01)?;
            self.cambiar(bus, 0x08, 0x01, 0x01)?;
            self.cambiar(bus, 0x0b, 0x01, 0x01)?;
            self.poner(bus, 0x07, 0x80)?;
            self.poner(bus, 0x07, 0x00)?;
            espera::pausa_ms(1);
            self.cambiar(bus, 0x08, 0x01, 0x01)?;
            for (r, v) in [(0x10, 0x01), (0x11, 0x01), (0x24, 0x04), (0x84, 0x04), (0x15, 0x6c)] {
                self.reloj_poner(bus, r, v)?;
            }
            espera::pausa_ms(1);
        } else {
            self.cambiar(bus, 0x08, 0x01, 0x01)?;
            self.cambiar(bus, 0x04, 0x01, 0x00)?;
            self.cambiar(bus, 0x23, 0x10, 0x00)?;
        }
        self.poner(bus, 0x07, 0xe0)?;
        self.poner(bus, 0x07, 0x00)?;
        if leer1(bus, self.dir, 0xb9)? == 0 {
            self.cargar(bus, firmware, diario)?;
        }
        self.iniciar_sintonizador(bus)?;
        self.tabla = None;
        self.despierto = true;
        Ok(())
    }

    fn cargar(&mut self, bus: &mut dyn Bus, firmware: &Firmware, diario: &mut Diario) -> Result<(), Fallo> {
        let nombre = match (self.revision, self.identidad) {
            (Revision::B, _) => "dvb-demod-m88ds3103b.fw",
            (Revision::C, _) => "dvb-demod-m88ds3103c.fw",
            (_, 0x74) => "dvb-demod-m88rs6000.fw",
            _ => "dvb-demod-m88ds3103.fw",
        };
        let datos = firmware.leer(nombre)?;
        self.poner(bus, 0xb2, 0x01)?;
        for trozo in datos.chunks(TROZO) {
            escribir(bus, self.dir, 0xb0, trozo).map_err(|e| e.en("cargar el firmware del demodulador de satélite"))?;
        }
        self.poner(bus, 0xb2, 0x00)?;
        let version = leer1(bus, self.dir, 0xb9)?;
        if version == 0 {
            return Err(Fallo::protocolo(format!("{nombre}: el demodulador no lo arrancó")));
        }
        diario.anotar(format!("demodulador de satélite: {nombre}, versión {:x}.{:x}", version >> 4, version & 0x0f));
        if self.revision == Revision::C {
            // Transporte en paralelo.
            self.cambiar(bus, 0x0b, 0x01, 0x00)?;
            let modo = leer1(bus, self.dir, 0xfd)? & !0x05;
            self.poner(bus, 0xfa, 0x01)?;
            self.poner(bus, 0xf1, 0x60)?;
            self.poner(bus, 0xfa, 0x00)?;
            self.poner(bus, 0xfd, (modo & !0xb8) | 0x42 | 0x80)?;
            self.poner(bus, 0x0a, 0xff)?;
            self.cambiar(bus, 0x0b, 0x21, 0x01)?;
            let c = leer1(bus, self.dir, 0x0c)?;
            self.poner(bus, 0xf4, 0x01)?;
            self.poner(bus, 0x0c, c & !0x80)?;
            self.cambiar(bus, 0x4d, 0x02, 0x00)?;
            self.cambiar(bus, 0x30, 0x10, 0x00)?;
        }
        if self.revision == Revision::B {
            for (r, v) in [(0x21, 0x92), (0x15, 0x6c), (0x17, 0xc1), (0x17, 0x81)] {
                self.reloj_poner(bus, r, v)?;
            }
        }
        Ok(())
    }

    fn iniciar_sintonizador(&mut self, bus: &mut dyn Bus) -> Result<(), Fallo> {
        let mut t = Paso { bus, demodulador: self.dir };
        let lista: &[(u8, u8)] = if self.es_2022 {
            &[
                (0x00, 0x01), (0x00, 0x03), (0x42, 0x60), (0x62, 0x6c), (0x7d, 0x9d), (0x7c, 0x9a), (0x7a, 0x76),
                (0x3b, 0x01), (0x63, 0x88), (0x61, 0x85), (0x22, 0x30), (0x30, 0x40), (0x20, 0x23), (0x24, 0x02),
                (0x12, 0xa0),
            ]
        } else {
            &[(0x42, 0x73), (0x05, 0x00), (0x20, 0x27), (0x07, 0x02), (0x11, 0xff), (0x60, 0xf9), (0x08, 0x01), (0x00, 0x41)]
        };
        for &(r, v) in lista {
            t.poner(r, v)?;
        }
        Ok(())
    }

    /// Pone el oscilador en `khz` con un filtro para `ancho_hz`; devuelve la
    /// frecuencia en la que quedó de verdad.
    fn sintonizador(&self, bus: &mut dyn Bus, khz: u32, ancho_hz: u32) -> Result<u32, Fallo> {
        let mut t = Paso { bus, demodulador: self.dir };
        let referencia = (CRISTAL_KHZ + 1000) / 2000;
        let cambio = if self.es_2022 { 1_103_000 } else { 1_060_000 };
        let (salida, r10) = if khz < cambio { (4, 0x10u8) } else { (2, 0x00) };
        let vco = khz.saturating_mul(salida);
        let mut n = vco.saturating_mul(referencia) / CRISTAL_KHZ;
        n += n % 2;
        let real = n * CRISTAL_KHZ / referencia / salida;
        if self.es_2022 {
            t.poner(0x10, r10 | 0x0b)?;
            t.poner(0x11, 0x40)?;
        } else {
            t.poner(0x10, r10 | 0x01)?;
        }
        let [alto, bajo] = (n.saturating_sub(1024) as u16).to_be_bytes();
        t.poner(0x01, alto)?;
        t.poner(0x02, bajo)?;
        t.poner(0x03, (referencia - 8) as u8)?;
        t.tomar(0x10)?;
        t.tomar(0x08)?;
        if !self.es_2022 {
            let v = t.mirar(0x3d)? & 0x7f;
            t.poner(0x60, if v < 0x16 { 0xa1 } else if v == 0x16 { 0x99 } else { 0xf9 })?;
            t.tomar(0x08)?;
        }
        let ganancia = (CRISTAL_KHZ / 1000 * 1694 + 500) / 1000;
        t.poner(0x04, ganancia as u8)?;
        t.tomar(0x04)?;
        if self.es_2022 {
            for (r, v) in [(0x25, 0x00), (0x27, 0x70), (0x41, 0x09), (0x08, 0x0b)] {
                t.poner(r, v)?;
            }
        }
        // El filtro de banda base: se ajusta con lo que el chip mide de sí.
        let medido = u32::from(t.mirar(0x26)?);
        let corte = (ancho_hz / 2000 + 2000 + 3000).clamp(7000, 40_000);
        let ganancia = ganancia * 207 / (medido * 2 + 151);
        let maximo = (ganancia * 135 / 100).min(63);
        let minimo = ganancia * 78 / 100;
        let coeficiente = if self.es_2022 { 3200 } else { 2766 };
        let cristal = CRISTAL_KHZ / 1000;
        let mut nlpf = ((corte * ganancia * 2 / coeficiente / cristal + 1) / 2).clamp(1, 23);
        let divisor = |n: u32| (n * cristal * coeficiente * 2 / corte + 1) / 2;
        let mut mx = divisor(nlpf);
        if mx < minimo {
            nlpf += 1;
            mx = divisor(nlpf);
        }
        t.poner(0x04, mx.min(maximo) as u8)?;
        t.poner(0x06, nlpf as u8)?;
        t.tomar(0x04)?;
        t.tomar(0x01)?;
        espera::pausa_ms(80);
        Ok(real)
    }

    /// Tensión, tono y órdenes a la antena.
    fn antena(&mut self, bus: &mut dyn Bus, lnb: &Lnb) -> Result<(), Fallo> {
        self.tono(bus, false)?;
        self.tension(bus, lnb.voltios)?;
        espera::pausa_ms(15);
        for orden in &lnb.diseqc {
            self.diseqc(bus, orden)?;
            espera::pausa_ms(15);
        }
        self.tono(bus, lnb.tono)
    }

    fn tension(&mut self, bus: &mut dyn Bus, voltios: u8) -> Result<(), Fallo> {
        tension_a8293(bus, &mut self.escalon, voltios)
    }

    fn tono(&self, bus: &mut dyn Bus, encendido: bool) -> Result<(), Fallo> {
        self.cambiar(bus, 0xa2, 0xe0, if encendido { 0x00 } else { 0x80 })?;
        if encendido {
            self.cambiar(bus, 0xa1, 0x47, 0x04)?;
        }
        Ok(())
    }

    fn diseqc(&self, bus: &mut dyn Bus, orden: &[u8]) -> Result<(), Fallo> {
        if !(3..=6).contains(&orden.len()) {
            return Err(argumento("una orden DiSEqC lleva de 3 a 6 bytes"));
        }
        self.cambiar(bus, 0xa2, 0xe0, 0x00)?;
        escribir(bus, self.dir, 0xa3, orden)?;
        self.poner(bus, 0xa1, ((orden.len() - 1) as u8) << 3 | 0x07)?;
        // Cada byte tarda 13,5 ms en salir.
        espera::pausa_ms((orden.len() as u64 * 135).div_ceil(10).saturating_sub(4));
        let mut fallo = None;
        let salio = espera::hasta(120_000, || match leer1(bus, self.dir, 0xa1) {
            Ok(v) => v & 0x40 == 0,
            Err(e) => {
                fallo = Some(e);
                true
            }
        });
        if let Some(e) = fallo {
            return Err(e);
        }
        if !salio {
            self.cambiar(bus, 0xa1, 0xc0, 0x40)?;
        }
        self.cambiar(bus, 0xa2, 0xc0, 0x80)?;
        if salio { Ok(()) } else { Err(Fallo::plazo("que saliera la orden DiSEqC")) }
    }

    /// Los pasos de reloj de las revisiones B y C.
    fn elegir_reloj(&mut self, bus: &mut dyn Bus, mhz: u32, rapido: bool) -> Result<(), Fallo> {
        let mut r16 = 115;
        if !rapido {
            r16 = 96;
            // El reloj cuyo múltiplo queda más lejos de la frecuencia.
            let mut lejos = 0;
            for (adc, codigo) in [(96u32, 96u8), (93, 92), (99, 100)] {
                let mut d = mhz % adc;
                if d > adc / 2 {
                    d = adc - d;
                }
                if d > lejos {
                    (lejos, r16, self.reloj_maestro) = (d, codigo, adc * 1_000_000);
                }
            }
        }
        let a0 = match self.reloj_maestro {
            93_000_000 => 0x42,
            99_000_000 => 0x46,
            110_250_000 => 0x4e,
            _ => 0x44,
        };
        self.poner(bus, 0xa0, a0)?;
        let r15 = self.reloj_leer(bus, 0x15)?;
        if self.revision != Revision::C {
            self.reloj_poner(bus, 0x05, 0x40)?;
            self.reloj_poner(bus, 0x11, 0x08)?;
        }
        self.reloj_poner(bus, 0x15, if rapido { r15 | 0x02 } else { r15 & !0x02 })?;
        self.reloj_poner(bus, 0x16, r16)?;
        espera::pausa_ms(5);
        if self.revision != Revision::C {
            self.reloj_poner(bus, 0x05, 0x00)?;
            self.reloj_poner(bus, 0x11, if rapido { 0x0e } else { 0x0a })?;
        }
        espera::pausa_ms(5);
        Ok(())
    }

    fn fijar_reloj(&mut self, bus: &mut dyn Bus, khz: u32) -> Result<(), Fallo> {
        let r15 = self.reloj_leer(bus, 0x15)?;
        let r16 = self.reloj_leer(bus, 0x16)?;
        let r1d = self.reloj_leer(bus, 0x1d)?;
        let factor = match r16 {
            92 => 93,
            100 => 99,
            _ => 96,
        };
        let khz = (khz * factor / 96).max(1);
        let multiplo = (u32::from(r15 & 0x01) << 8) + u32::from(r16) + 32;
        let div = 9000 * multiplo * 4 / khz;
        // El divisor se reparte entre dos, tres o cuatro tramos.
        let (tramos, mut f) = match div {
            0..=32 => (2u32, [0, div / 2, div - div / 2, 0]),
            33..=48 => {
                let f0 = div / 3;
                let f1 = (div - f0) / 2;
                (3, [f0, f1, div - f0 - f1, 0])
            }
            49..=64 => {
                let f0 = div / 4;
                let f1 = (div - f0) / 3;
                let f2 = (div - f0 - f1) / 2;
                (4, [f0, f1, f2, div - f0 - f1 - f2])
            }
            _ => (4, [16; 4]),
        };
        for v in &mut f {
            *v = match *v {
                16 => 0,
                1..9 => 9,
                v => v,
            };
        }
        if self.revision == Revision::B {
            self.reloj_poner(bus, 0x05, 0x40)?;
            self.reloj_poner(bus, 0x11, 0x08)?;
        }
        self.reloj_poner(bus, 0x1d, (r1d & !0x03) | (tramos - 1) as u8 | 0x80)?;
        self.reloj_poner(bus, 0x1e, (f[3] << 4).wrapping_add(f[2]) as u8)?;
        self.reloj_poner(bus, 0x1f, (f[1] << 4).wrapping_add(f[0]) as u8)?;
        self.reloj_poner(bus, 0x17, 0xc1)?;
        self.reloj_poner(bus, 0x17, 0x81)?;
        espera::pausa_ms(5);
        if self.revision == Revision::B {
            self.reloj_poner(bus, 0x05, 0x00)?;
            self.reloj_poner(bus, 0x11, 0x0a)?;
        }
        espera::pausa_ms(5);
        Ok(())
    }

    fn cargar_tabla(&self, bus: &mut dyn Bus, tabla: &[(u8, u8)]) -> Result<(), Fallo> {
        let mut i = 0;
        while let Some(&(primero, _)) = tabla.get(i) {
            // Los registros seguidos van de una vez.
            let mut datos = [0u8; TROZO];
            let mut n = 0;
            while n < TROZO
                && let Some(&(r, v)) = tabla.get(i + n)
                && r == primero.wrapping_add(n as u8)
            {
                datos[n] = v;
                n += 1;
            }
            escribir(bus, self.dir, primero, &datos[..n])?;
            i += n;
        }
        Ok(())
    }

    pub fn sintonizar(&mut self, bus: &mut dyn Bus, p: &Parametros) -> Result<(), Fallo> {
        let s2 = match p.sistema {
            Sistema::DvbS => false,
            Sistema::DvbS2 => true,
            s => return Err(Fallo::no_soportado(&format!("{s:?} en el demodulador de satélite"))),
        };
        if !(1_000_000..=45_000_000).contains(&p.simbolos) && !(self.identidad != 0x70 && p.simbolos <= 60_000_000) {
            return Err(argumento("el satélite necesita los símbolos por segundo, de 1 a 45 millones"));
        }
        let khz = u32::try_from(p.frecuencia_hz / 1000).map_err(|_| argumento("frecuencia fuera de rango"))?;
        if !(950_000..=2_150_000).contains(&khz) {
            return Err(argumento("la frecuencia de satélite es la intermedia, de 950 a 2150 MHz"));
        }
        self.sistema = None;
        if let Some(lnb) = &p.lnb {
            self.antena(bus, lnb).map_err(|e| e.en("mandar a la antena"))?;
        }
        let familia = self.identidad != 0x70;
        self.poner(bus, 0x07, 0x80)?;
        self.poner(bus, 0x07, 0x00)?;
        self.poner(bus, 0xf5, 0x00)?;
        if familia {
            if self.revision != Revision::A && leer1(bus, self.dir, 0xb2)? == 0x01 {
                self.poner(bus, 0x00, 0x00)?;
                self.poner(bus, 0xb2, 0x00)?;
            }
            self.poner(bus, 0x06, 0xe0)?;
        }
        let real = self.sintonizador(bus, khz, p.simbolos.saturating_add(p.simbolos / 100 * 35))?;
        let ritmo_alto = p.simbolos > 45_010_000;
        let objetivo: u32;
        if familia {
            self.reloj_maestro = if ritmo_alto { 110_250_000 } else { 96_000_000 };
            objetivo = if s2 { 144_000_000 } else { 96_000_000 };
            if self.revision != Revision::A {
                self.elegir_reloj(bus, khz / 1000, ritmo_alto)?;
                self.fijar_reloj(bus, objetivo / 1000)?;
            }
            self.poner(bus, 0x06, 0x00)?;
            espera::pausa_ms(10);
        } else {
            self.reloj_maestro = 96_000_000;
            objetivo = match p.simbolos {
                _ if !s2 => 96_000_000,
                ..18_000_000 => 96_000_000,
                ..28_000_000 => 144_000_000,
                _ => 192_000_000,
            };
            let (u1, u2) = match objetivo {
                144_000_000 => (0x00, 0x40),
                192_000_000 => (0xc0, 0x00),
                _ => (0x80, 0x40),
            };
            self.cambiar(bus, 0x22, 0xc0, u1)?;
            self.cambiar(bus, 0x24, 0xc0, u2)?;
        }
        self.poner(bus, 0xb2, 0x01)?;
        self.poner(bus, 0x00, 0x01)?;

        if self.tabla != Some(p.sistema) {
            let tabla = match (s2, self.identidad) {
                (false, 0x74) => tablas::S_RS6000,
                (true, 0x74) => tablas::S2_RS6000,
                (_, 0x71) => tablas::S_3103C,
                (false, _) => tablas::S_3103,
                (true, _) => tablas::S2_3103,
            };
            self.cargar_tabla(bus, tabla)?;
            self.tabla = Some(p.sistema);
        }
        if familia {
            if s2 && p.simbolos <= 5_000_000 {
                self.poner(bus, 0xc0, 0x04)?;
                escribir(bus, self.dir, 0x8a, &[0x09, 0x22, 0x88])?;
            }
            if self.identidad != 0x71 {
                self.cambiar(bus, 0x9d, 0x08, 0x08)?;
            }
            if self.revision != Revision::A {
                let b0 = self.reloj_leer(bus, 0x15)? & !0x03;
                let (b0, b1, maestro) = if ritmo_alto {
                    (b0 | 0x02, 147 - 32, 110_250_000)
                } else {
                    (b0, 128 - 32, 96_000_000)
                };
                self.reloj_maestro = maestro;
                self.reloj_poner(bus, 0x15, b0)?;
                self.reloj_poner(bus, 0x16, b1)?;
                if self.identidad == 0x71 {
                    self.poner(bus, 0x30, 0x08)?;
                } else {
                    let v = leer1(bus, self.dir, 0x30)?;
                    self.poner(bus, 0x30, v & !0x80)?;
                }
            }
            if self.identidad != 0x71 {
                self.poner(bus, 0xf1, 0x01)?;
            }
            if self.revision == Revision::A {
                self.cambiar(bus, 0x30, 0x80, 0x80)?;
            }
        }

        // El transporte sale en paralelo; solo la primera placa invierte su reloj.
        let (modo, fino) = match self.revision {
            Revision::A => (0x02 | 0x40, 0),
            _ => (0x01, 0x01),
        };
        if self.revision != Revision::C {
            self.poner(bus, 0xfd, modo)?;
        }
        if self.revision == Revision::B {
            self.cambiar(bus, 0x29, 0x01, fino)?;
        }
        let cociente = objetivo.div_ceil(RITMO_TS);
        let bajo = (cociente / 2).saturating_sub(1) as u8;
        let alto = cociente.div_ceil(2).saturating_sub(1) as u8;
        self.cambiar(bus, 0xfe, 0x0f, bajo >> 2)?;
        let ea = if self.revision == Revision::C { 0xcb } else { (bajo & 0x03) << 6 | alto };
        self.poner(bus, 0xea, ea)?;

        let c8 = match p.simbolos {
            ..=3_000_000 => 0x20,
            ..=10_000_000 => 0x10,
            _ => 0x06,
        };
        if self.revision != Revision::A {
            self.fijar_reloj(bus, objetivo / 1000)?;
        }
        for (r, v) in [(0xc3, 0x08), (0xc8, c8), (0xc4, 0x08), (0xc7, 0x00)] {
            self.poner(bus, r, v)?;
        }
        let maestro = u64::from(self.reloj_maestro);
        let simbolos = u64::from(p.simbolos);
        let ritmo = if self.revision == Revision::C {
            ((simbolos << 15) + maestro / 4 + maestro / 4) / (maestro / 2)
        } else {
            (simbolos * 0x1_0000 + maestro / 2) / maestro
        };
        escribir(bus, self.dir, 0x61, &(ritmo as u16).to_le_bytes())?;
        self.cambiar(bus, 0x4d, 0x02, 0x00)?;
        match self.revision {
            Revision::B => self.cambiar(bus, 0x30, 0x08, 0x00)?,
            Revision::C => {
                self.cambiar(bus, 0x08, 0x43, 0x43)?;
                self.cambiar(bus, 0x30, 0x18, 0x08)?;
            }
            Revision::A => self.cambiar(bus, 0x30, 0x10, 0x00)?,
        }
        self.poner(bus, 0x33, 0x99)?;
        if self.revision == Revision::B {
            self.cambiar(bus, 0x29, 0x10, if s2 { 0x00 } else { 0x10 })?;
        }
        if self.revision == Revision::C {
            self.cambiar(bus, 0x76, 0x80, 0x00)?;
            self.cambiar(bus, 0x22, 0x01, 0x01)?;
            self.cambiar(bus, 0x23, 0x01, 0x00)?;
            self.cambiar(bus, 0x24, 0x01, 0x00)?;
            self.cambiar(bus, 0xc9, 0x08, 0x08)?;
            let v = leer1(bus, self.dir, 0x08)?;
            if s2 {
                self.poner(bus, 0x08, v | 0x44)?;
            } else {
                self.poner(bus, 0x08, v & 0xfb | 0x40)?;
                self.poner(bus, 0xe0, 0xf8)?;
            }
        }
        // Lo que el sintonizador se desvió de lo pedido.
        let paso = i64::from((self.reloj_maestro / 1000).max(1));
        let desvio = 0x1_0000 * (i64::from(real) - i64::from(khz));
        let desvio = (desvio + if desvio < 0 { -paso / 2 } else { paso / 2 }) / paso;
        espera::pausa_ms(1);
        escribir(bus, self.dir, 0x5e, &(desvio as i16).to_le_bytes())?;
        self.poner(bus, 0x00, 0x00)?;
        self.poner(bus, 0xb2, 0x00)?;
        if self.revision == Revision::B {
            self.cambiar(bus, 0x11, 0x80, 0x00)?;
        }
        self.sistema = Some(p.sistema);
        Ok(())
    }

    pub fn estado(&mut self, bus: &mut dyn Bus) -> Result<EstadoSenal, Fallo> {
        let Some(sistema) = self.sistema else { return Ok(EstadoSenal::default()) };
        let s2 = sistema == Sistema::DvbS2;
        let bloqueo = if s2 {
            leer1(bus, self.dir, 0x0d)? & 0x8f == 0x8f
        } else if self.revision == Revision::C {
            leer1(bus, self.dir, 0x0d)? & 0xf7 == 0xf7
        } else {
            leer1(bus, self.dir, 0xd1)? & 0x07 == 0x07
        };
        let mut e = EstadoSenal { senal: bloqueo, portadora: bloqueo, sincronia: bloqueo, bloqueo, ..Default::default() };
        if bloqueo {
            e.ruido_mdb = self.ruido(bus, s2)?.and_then(|r| i32::try_from(r).ok());
            e.errores_bit = self.errores(bus, s2)?;
        }
        Ok(e)
    }

    /// La relación señal/ruido, en milésimas de dB.
    fn ruido(&self, bus: &mut dyn Bus, s2: bool) -> Result<Option<i64>, Fallo> {
        if !s2 {
            let mut suma = 0u32;
            for _ in 0..3 {
                suma += u32::from(leer1(bus, self.dir, 0xff)?);
            }
            let v = (suma + 12) / 24;
            return Ok((v != 0).then(|| decibelios(v)));
        }
        let (mut ruido, mut senal) = (0u32, 0u32);
        for _ in 0..3 {
            let mut b = [0u8; 3];
            leer(bus, self.dir, 0x8c, &mut b)?;
            ruido += (u32::from(b[1]) << 6 | u32::from(b[0] & 0x3f)) >> 2;
            senal += (u32::from(b[2]) * u32::from(b[2])) >> 1;
        }
        let (ruido, senal) = (ruido / 3, senal / 3);
        Ok((ruido != 0 && senal > ruido).then(|| decibelios(senal / ruido)))
    }

    /// Bits mal de cada mil millones, si ya hay una medida acabada.
    fn errores(&self, bus: &mut dyn Bus, s2: bool) -> Result<Option<u64>, Fallo> {
        let mut b = [0u8; 3];
        let bits: u64;
        if s2 {
            leer(bus, self.dir, 0xd5, &mut b)?;
            let paquetes = u64::from(u32::from_le_bytes([b[0], b[1], b[2], 0]));
            if paquetes <= 4000 {
                return Ok(None);
            }
            bits = 32 * paquetes;
        } else {
            let v = leer1(bus, self.dir, 0xf8)?;
            if v & 0x10 != 0 {
                return Ok(None);
            }
            bits = 0x80_0000;
        }
        let mut m = [0u8; 2];
        leer(bus, self.dir, if s2 { 0xf7 } else { 0xf6 }, &mut m)?;
        let mal = u64::from(u16::from_le_bytes(m));
        // Se empieza otra medida.
        if s2 {
            for (r, v) in [(0xd1, 0x01), (0xf9, 0x01), (0xf9, 0x00), (0xd1, 0x00)] {
                self.poner(bus, r, v)?;
            }
        } else {
            let v = leer1(bus, self.dir, 0xf8)?;
            self.poner(bus, 0xf8, v | 0x10)?;
        }
        Ok(mal.saturating_mul(1_000_000_000).checked_div(bits))
    }

    /// Sin tensión en la antena, sintonizador y demodulador dormidos.
    pub fn dormir(&mut self, bus: &mut dyn Bus) -> Result<(), Fallo> {
        self.sistema = None;
        self.tabla = None;
        self.tension(bus, 0)?;
        if !self.despierto {
            return Ok(());
        }
        self.despierto = false;
        let mut t = Paso { bus: &mut *bus, demodulador: self.dir };
        t.poner(if self.es_2022 { 0x00 } else { 0x0a }, 0x00)?;
        // El transporte en alta impedancia.
        let r = match self.identidad {
            0x74 => 0x29,
            0x71 => 0x0b,
            _ => 0x27,
        };
        self.cambiar(bus, r, 0x01, 0x00)?;
        self.reposo(bus)
    }

    /// Tras cortar la corriente no queda nada cargado.
    pub fn olvidar(&mut self) {
        self.despierto = false;
        self.tabla = None;
        self.sistema = None;
        self.escalon = 0;
    }
}
