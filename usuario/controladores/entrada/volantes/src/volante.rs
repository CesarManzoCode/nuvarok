//! Un volante: sus informes de entrada y su forma de recibir la fuerza.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::tiempo::{Duracion, Instante};
use controlador::familias::entrada::{
    Cambios, Capacidades, Condicion, Efecto, Forma, InfoAparato, InfoEje, Salida, Vibracion, boton, clase, efecto,
    eje, luz,
};
use controlador::modulo::Diario;
use controlador::{Causa, Fallo};
use hid::dispositivo::aparato;
use hid::interprete::Interprete;
use hid::{Datos, Descriptor, Previo, Protocolo, TipoInforme, Transporte};

use crate::mezcla::{Mezcla, RANURAS};

/// Cada cuánto se recalcula la fuerza mientras algo suena.
const PASO: Duracion = Duracion::desde_ms(10);
const INFORME_THRUSTMASTER: u8 = 0x60;
const ENTRADA_T300: u8 = 0x07;
/// Grados de giro que se piden a un Thrustmaster.
const GIRO_THRUSTMASTER: u16 = 900;

/// Efectos que se suman aquí y se mandan como fuerza constante.
const SUMADOS: u32 = efecto::CONSTANTE
    | efecto::RAMPA
    | efecto::CUADRADA
    | efecto::SENOIDE
    | efecto::TRIANGULAR
    | efecto::SIERRA_SUBE
    | efecto::SIERRA_BAJA;
/// Los que solo saben hacer las bases Fanatec.
const CONDICIONES: u32 = efecto::RESORTE | efecto::AMORTIGUADOR | efecto::INERCIA | efecto::FRICCION;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Marca {
    Logitech,
    Fanatec,
    Thrustmaster,
}

impl Marca {
    pub fn de(fabricante: u16) -> Marca {
        match fabricante {
            0x0eb7 => Marca::Fanatec,
            0x044f => Marca::Thrustmaster,
            _ => Marca::Logitech,
        }
    }
}

pub struct Volante {
    marca: Marca,
    datos: Datos,
    /// `None`: el informe del T300RS, que se lee a mano.
    interprete: Option<Interprete>,
    previo: Previo,
    mezcla: Mezcla,
    ganancia: u16,
    /// La última fuerza mandada.
    puesta: i16,
    /// Las condiciones puestas en cada ranura de la base (1 a 4).
    condiciones: [[u8; 7]; 4],
    cargado: bool,
    reloj: Option<Instante>,
    /// La ranura de la mezcla que usa la vibración simple.
    vibracion: Option<u16>,
}

impl Volante {
    pub fn nuevo(marca: Marca, datos: Datos, descriptor: Option<Descriptor>) -> Volante {
        let interprete = descriptor.map(|d| Interprete::nuevo(d, datos.clone()));
        Volante {
            marca,
            datos,
            interprete,
            previo: Previo::default(),
            mezcla: Mezcla::default(),
            ganancia: u16::MAX,
            puesta: 0,
            condiciones: [[0; 7]; 4],
            cargado: false,
            reloj: None,
            vibracion: None,
        }
    }

    /// Los siete bytes de una orden de Logitech y Fanatec.
    fn orden(&self, t: &mut dyn Transporte, bytes: [u8; 7]) -> Result<(), Fallo> {
        t.poner(TipoInforme::Salida, 0, &bytes)
    }

    fn thrustmaster(&self, t: &mut dyn Transporte, cuerpo: &[u8]) -> Result<(), Fallo> {
        let mut r = [0u8; 64];
        r[0] = INFORME_THRUSTMASTER;
        for (d, o) in r[1..].iter_mut().zip(cuerpo) {
            *d = *o;
        }
        t.poner(TipoInforme::Salida, INFORME_THRUSTMASTER, &r)
    }

    /// Bases Fanatec de 16 bits de fuerza.
    fn fina(&self) -> bool {
        matches!(self.datos.producto, 0x0005 | 0x0006 | 0x0007 | 0x0020 | 0x0e03)
    }

    /// Las que aceptan los coeficientes de 8 bits.
    fn coeficientes_de_8(&self) -> bool {
        matches!(self.datos.producto, 0x0006 | 0x0007)
    }

    fn constante(&mut self, t: &mut dyn Transporte, nivel: i16) -> Result<(), Fallo> {
        let nivel = (i64::from(nivel) * i64::from(self.ganancia) / 65535) as i16;
        if nivel == self.puesta {
            return Ok(());
        }
        self.puesta = nivel;
        match self.marca {
            Marca::Logitech => {
                if nivel == 0 {
                    return self.orden(t, [0x13, 0, 0, 0, 0, 0, 0]);
                }
                let x = (0x80 + i32::from(nivel) * 127 / 32767) as u8;
                self.orden(t, [0x11, 0x08, x, 0x80, 0, 0, 0])
            }
            Marca::Fanatec => {
                let parar = if nivel == 0 { 0x02 } else { 0 };
                let sin_signo = (i32::from(nivel) + 0x8000) as u16;
                if self.fina() {
                    let [bajo, alto] = sin_signo.to_le_bytes();
                    self.orden(t, [0x01 | parar, 0x08, bajo, alto, 0, 0, 0x01])
                } else {
                    self.orden(t, [0x01 | parar, 0x08, (sin_signo >> 8) as u8, 0, 0, 0, 0])
                }
            }
            Marca::Thrustmaster => {
                // El volante cuenta la mitad de la escala.
                let [a, b] = (nivel / 2).to_le_bytes();
                if !self.cargado {
                    // Sin fin, sin envolvente.
                    let carga = [0, 1, 0x6a, a, b, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x4f, 0xff, 0xff, 0, 0, 0, 0, 0, 0xff, 0xff];
                    self.thrustmaster(t, &carga)?;
                    self.thrustmaster(t, &[0, 1, 0x89, 0x41, 0, 0])?;
                    self.cargado = true;
                    return Ok(());
                }
                self.thrustmaster(t, &[0, 1, 0x6a, a, b, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x45, 0xff, 0xff, 0, 0])
            }
        }
    }

    /// Escribe en las ranuras 1 a 4 de la base Fanatec las condiciones que
    /// suenan.
    fn poner_condiciones(&mut self, t: &mut dyn Transporte) -> Result<(), Fallo> {
        if self.marca != Marca::Fanatec {
            return Ok(());
        }
        // Parada: bit 1 del primer byte; amortiguación y demás, con 0xff al fin.
        let mut nuevas =
            [[0x13, 0x0b, 0, 0, 0, 0, 0], [0x23, 0x0c, 0, 0, 0, 0, 0xff], [0x33, 0x0c, 0, 0, 0, 0, 0xff], [
                0x43, 0x0c, 0, 0, 0, 0, 0xff,
            ]];
        let bits = if self.coeficientes_de_8() { 8 } else { 4 };
        for e in self.mezcla.condiciones() {
            let Forma::Condicion { tipo, ejes: [c, _] } = e.forma else { continue };
            let n = match tipo {
                efecto::RESORTE => 0,
                efecto::AMORTIGUADOR => 1,
                efecto::INERCIA => 2,
                _ => 3,
            };
            nuevas[n] = condicion(n, &c, self.ganancia, bits);
        }
        for (n, nueva) in nuevas.into_iter().enumerate() {
            // Lo que nunca se puso y sigue parado no se manda.
            let parada = nueva[0] & 0x02 != 0;
            let nunca = self.condiciones[n] == [0; 7];
            if nueva != self.condiciones[n] && !(parada && nunca) {
                self.condiciones[n] = nueva;
                self.orden(t, nueva)?;
            }
        }
        Ok(())
    }

    fn actualizar(&mut self, t: &mut dyn Transporte, ahora: Instante) -> Result<(), Fallo> {
        let nivel = self.mezcla.total(ahora);
        self.reloj = self.mezcla.suena().then(|| ahora.mas(PASO));
        self.constante(t, nivel)?;
        self.poner_condiciones(t)
    }

    fn giro(&self, t: &mut dyn Transporte) -> Result<(), Fallo> {
        let producto = self.datos.producto;
        match self.marca {
            Marca::Logitech => match producto {
                // G25, DFGT, G27 y G29.
                0xc299 | 0xc29a | 0xc29b | 0xc24f => {
                    let [a, b] = 900u16.to_le_bytes();
                    self.orden(t, [0xf8, 0x81, a, b, 0, 0, 0])
                }
                // Driving Force Pro: el límite grueso de 900 y sin límite fino.
                0xc298 => {
                    self.orden(t, [0xf8, 0x03, 0, 0, 0, 0, 0])?;
                    self.orden(t, [0x81, 0x0b, 0, 0, 0, 0, 0])
                }
                _ => Ok(()),
            },
            Marca::Fanatec => {
                // Las que avisan por sucesos no reciben el giro así.
                if matches!(producto, 0x0004 | 0x0005 | 0x0006 | 0x0007 | 0x0020) {
                    return Ok(());
                }
                let grados: u16 = if matches!(producto, 0x0001 | 0x0011 | 0x0197) { 900 } else { 1090 };
                let [a, b] = grados.to_le_bytes();
                self.orden(t, [0xf5, 0, 0, 0, 0, 0, 0])?;
                self.orden(t, [0xf8, 0x09, 0x01, 0x06, 0x01, 0, 0])?;
                self.orden(t, [0xf8, 0x81, a, b, 0, 0, 0])
            }
            Marca::Thrustmaster => {
                let [a, b] = (GIRO_THRUSTMASTER * 0x3c).to_le_bytes();
                self.thrustmaster(t, &[0x08, 0x11, a, b])
            }
        }
    }

    /// Un Logitech que se anuncia como volante corriente: su versión dice cuál
    /// es, y se le pide su modo propio.
    fn cambiar_de_modo(&self, t: &mut dyn Transporte, diario: &mut Diario) -> Result<bool, Fallo> {
        if self.marca != Marca::Logitech || self.datos.producto != 0xc294 {
            return Ok(false);
        }
        let v = self.datos.version;
        // (máscara, versión) y el número del modo.
        let cual = [
            (0xfff8, 0x1350, 0x05),
            (0xff00, 0x8900, 0x05),
            (0xff00, 0x1300, 0x03),
            (0xfff0, 0x1230, 0x04),
            (0xff00, 0x1200, 0x02),
            (0xf000, 0x1000, 0x01),
        ]
        .into_iter()
        .find(|c| v & c.0 == c.1);
        let Some((_, _, modo)) = cual else { return Ok(false) };
        diario.anotar(format!("volante en modo corriente (versión {:04x}): se pide el modo {}", v, modo));
        match modo {
            // DFP: una sola orden; G25: otra suya.
            0x01 => self.orden(t, [0xf8, 0x01, 0, 0, 0, 0, 0])?,
            0x02 => self.orden(t, [0xf8, 0x10, 0, 0, 0, 0, 0])?,
            _ => {
                self.orden(t, [0xf8, 0x0a, 0, 0, 0, 0, 0])?;
                self.orden(t, [0xf8, 0x09, modo, 0x01, u8::from(modo == 0x05), 0, 0])?;
            }
        }
        Ok(true)
    }

    fn informe_t300(&mut self, d: &[u8], salida: &mut Salida) {
        if d.len() < 15 || d[0] != ENTRADA_T300 {
            return;
        }
        let le = |p: usize| i32::from(u16::from_le_bytes([d[p], d[p + 1]]));
        self.previo.eje(0, eje::X, le(1), salida);
        self.previo.eje(0, eje::FRENO, le(3), salida);
        self.previo.eje(0, eje::ACELERADOR, le(5), salida);
        self.previo.eje(0, eje::EMBRAGUE, le(7), salida);
        let botones = le(11) as u16;
        for n in 0..13u16 {
            self.previo.boton(0, boton::GENERICO + 1 + n, botones & (1 << n) != 0, salida);
        }
        self.previo.sombrero(0, d[14] & 0x0f, salida);
    }

    fn jugadores(&self) -> bool {
        self.marca == Marca::Logitech && matches!(self.datos.producto, 0xc29b | 0xc24f)
    }
}

/// La orden de una condición para la ranura `n` (0 a 3) de una base Fanatec.
fn condicion(n: usize, c: &Condicion, ganancia: u16, bits: u32) -> [u8; 7] {
    let escalado = |v: u16| (u32::from(v) * u32::from(ganancia) / 65535).min(32767);
    // Coeficiente de 0 a 2^bits-1, redondeado.
    let coef = |v: i16, bits: u32| {
        let m = escalado(v.unsigned_abs());
        ((m * ((1 << bits) - 1) + 16383) / 32767) as u8
    };
    let tope = ((escalado(c.tope_positivo) * 2).min(0xffff) >> 8) as u8;
    let mando = ((n as u8 + 1) << 4) | 0x01 | if tope == 0 { 0x02 } else { 0 };
    if n == 0 {
        // Los dos bordes de la zona muerta, en 11 bits (se mandan 8).
        let borde = |v: i32| ((v + 0x8000).clamp(0, 0xffff) >> 8) as u8;
        let medio = i32::from(c.zona_muerta) / 2;
        let signos = u8::from(c.coef_positivo < 0) << 4 | u8::from(c.coef_negativo < 0);
        let coefs = coef(c.coef_positivo, 4) << 4 | coef(c.coef_negativo, 4);
        let (d1, d2) = (borde(i32::from(c.centro) - medio), borde(i32::from(c.centro) + medio));
        return [mando, 0x0b, d1, d2, coefs, signos, tope];
    }
    [
        mando,
        0x0c,
        coef(c.coef_negativo, bits),
        u8::from(c.coef_negativo < 0),
        coef(c.coef_positivo, bits),
        u8::from(c.coef_positivo < 0),
        tope,
    ]
}

impl Protocolo for Volante {
    fn preparar(&mut self, t: &mut dyn Transporte, diario: &mut Diario) -> Result<(), Fallo> {
        self.puesta = 0;
        self.cargado = false;
        self.condiciones = [[0; 7]; 4];
        self.mezcla.parar();
        self.reloj = None;
        if self.cambiar_de_modo(t, diario)? {
            return Ok(());
        }
        if self.marca == Marca::Thrustmaster {
            self.thrustmaster(t, &[0x01, 0x05]).map_err(|e| e.en("abrir la fuerza del volante"))?;
        }
        if self.marca == Marca::Logitech {
            // Quita el centrado de fábrica, que pelearía con los efectos.
            self.orden(t, [0xf5, 0, 0, 0, 0, 0, 0]).map_err(|e| e.en("quitar el centrado del volante"))?;
        }
        self.giro(t).map_err(|e| e.en("fijar el giro del volante"))
    }

    fn aparatos(&self) -> Vec<InfoAparato> {
        let tipos = if self.marca == Marca::Fanatec { SUMADOS | CONDICIONES } else { SUMADOS };
        let mut aparatos = match &self.interprete {
            Some(i) => i.aparatos(),
            None => {
                let mut ejes = alloc::vec![InfoEje { eje: eje::X, minimo: 0, maximo: 65535, ..InfoEje::default() }];
                for e in [eje::FRENO, eje::ACELERADOR, eje::EMBRAGUE] {
                    ejes.push(InfoEje { eje: e, minimo: 0, maximo: 1023, ..InfoEje::default() });
                }
                for e in [eje::CRUZ_X, eje::CRUZ_Y] {
                    ejes.push(InfoEje { eje: e, minimo: -1, maximo: 1, ..InfoEje::default() });
                }
                let botones = (0..13).map(|n| boton::GENERICO + 1 + n).collect();
                let capacidades = Capacidades { botones, ejes, ..Capacidades::default() };
                alloc::vec![aparato(&self.datos, 0, clase::VOLANTE, capacidades)]
            }
        };
        let jugadores = self.jugadores();
        if let Some(a) = aparatos.first_mut() {
            a.clase |= clase::VOLANTE;
            a.capacidades.efectos = tipos;
            a.capacidades.ranuras_efecto = RANURAS;
            a.capacidades.motores = 1;
            if jugadores {
                a.capacidades.luces = luz::JUGADOR_1 | luz::JUGADOR_2 | luz::JUGADOR_3 | luz::JUGADOR_4;
            }
        }
        aparatos
    }

    fn informe(&mut self, _t: &mut dyn Transporte, d: &[u8], ahora: Instante, salida: &mut Salida, _cambios: &mut Cambios) {
        match &mut self.interprete {
            Some(i) => i.informe(d, ahora, salida),
            None => self.informe_t300(d, salida),
        }
    }

    fn proximo_plazo(&self) -> Option<Instante> {
        let del_interprete = self.interprete.as_ref().and_then(Interprete::proximo_plazo);
        [self.reloj, del_interprete].into_iter().flatten().min()
    }

    fn vencer(&mut self, t: &mut dyn Transporte, ahora: Instante, salida: &mut Salida, cambios: &mut Cambios) {
        if let Some(i) = &mut self.interprete {
            i.vencer(ahora, salida);
        }
        if self.reloj.is_some_and(|p| ahora >= p)
            && let Err(e) = self.actualizar(t, ahora)
        {
            cambios.notas.push(format!("fuerza del volante: {}", e));
            self.reloj = None;
        }
    }

    fn olvidar(&mut self, salida: &mut Salida) {
        match &mut self.interprete {
            Some(i) => i.olvidar(salida),
            None => self.previo.soltar(0, salida),
        }
    }

    fn detalle(&self) -> String {
        let como = match self.marca {
            Marca::Logitech => "Logitech: fuerza constante sumada aquí; sin resorte ni amortiguador",
            Marca::Fanatec => "Fanatec: fuerza constante sumada aquí; condiciones en la base",
            Marca::Thrustmaster => "Thrustmaster: fuerza constante sumada aquí; sin resorte ni amortiguador",
        };
        String::from(como)
    }

    fn apagar(&mut self, t: &mut dyn Transporte) {
        self.mezcla.parar();
        self.reloj = None;
        let _ = self.actualizar(t, Instante::ahora());
        if self.marca == Marca::Thrustmaster {
            let _ = self.thrustmaster(t, &[0x01]);
            self.cargado = false;
        }
    }

    fn luces(&mut self, t: &mut dyn Transporte, _aparato: u16, luces: u32) -> Result<(), Fallo> {
        if !self.jugadores() {
            return Err(Fallo::no_soportado("las luces de este volante"));
        }
        let jugadores = [luz::JUGADOR_1, luz::JUGADOR_2, luz::JUGADOR_3, luz::JUGADOR_4].into_iter().enumerate();
        let cuales = jugadores.filter(|(_, j)| luces & j != 0).fold(0u8, |m, (n, _)| m | 1 << n);
        self.orden(t, [0xf8, 0x12, cuales, 0, 0, 0, 0])
    }

    fn vibrar(&mut self, t: &mut dyn Transporte, _aparato: u16, v: &Vibracion) -> Result<(), Fallo> {
        // La vibración es una onda corta en su propia ranura.
        let nivel = v.fuerte.max(v.debil);
        let periodo_ms = if v.fuerte >= v.debil { 80 } else { 30 };
        let onda = Efecto {
            forma: Forma::Periodica {
                onda: efecto::SENOIDE,
                magnitud: (nivel / 4) as i16,
                desplazamiento: 0,
                fase: 0,
                periodo_ms,
            },
            direccion: 9000,
            duracion_ms: 0,
            retardo_ms: 0,
            envolvente: Default::default(),
        };
        let ranura = self.mezcla.cargar(&onda, self.vibracion)?;
        self.vibracion = Some(ranura);
        self.mezcla.reproducir(ranura, u8::from(nivel != 0))?;
        self.actualizar(t, Instante::ahora())
    }

    fn cargar_efecto(
        &mut self,
        t: &mut dyn Transporte,
        _aparato: u16,
        e: &Efecto,
        ranura: Option<u16>,
    ) -> Result<u16, Fallo> {
        if matches!(e.forma, Forma::Condicion { .. }) && self.marca != Marca::Fanatec {
            return Err(Fallo::no_soportado("resortes y amortiguadores en este volante"));
        }
        if ranura.is_some() && ranura == self.vibracion {
            return Err(Fallo::nuevo(Causa::Argumento, "esa ranura es de la vibración"));
        }
        let r = self.mezcla.cargar(e, ranura)?;
        self.actualizar(t, Instante::ahora())?;
        Ok(r)
    }

    fn reproducir_efecto(&mut self, t: &mut dyn Transporte, _aparato: u16, ranura: u16, veces: u8) -> Result<(), Fallo> {
        self.mezcla.reproducir(ranura, veces)?;
        self.actualizar(t, Instante::ahora())
    }

    fn borrar_efecto(&mut self, t: &mut dyn Transporte, _aparato: u16, ranura: u16) -> Result<(), Fallo> {
        self.mezcla.borrar(ranura)?;
        self.actualizar(t, Instante::ahora())
    }

    fn ganancia(&mut self, t: &mut dyn Transporte, _aparato: u16, ganancia: u16) -> Result<(), Fallo> {
        self.ganancia = ganancia;
        self.actualizar(t, Instante::ahora())
    }
}
