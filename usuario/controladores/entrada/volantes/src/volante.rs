//! Un volante: sus informes de entrada y su forma de recibir la fuerza.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::tiempo::{Duracion, Instante};
use controlador::familias::entrada::{
    Ajuste, Cambios, Capacidades, Condicion, Efecto, Forma, InfoAparato, InfoEje, Salida, Vibracion, boton, clase,
    efecto, eje, luz,
};
use controlador::modulo::Diario;
use controlador::{Causa, Fallo};
use hid::dispositivo::aparato;
use hid::interprete::Interprete;
use hid::{Datos, Descriptor, Previo, Protocolo, TipoInforme, Transporte};

use crate::condiciones::{self, AMORTIGUADOR, FRICCION, INERCIA, RESORTE};
use crate::hidpp::{self, Hidpp};
use crate::mezcla::{Mezcla, RANURAS};

/// Cada cuánto se recalcula la fuerza mientras algo suena.
const PASO: Duracion = Duracion::desde_ms(10);
const INFORME_THRUSTMASTER: u8 = 0x60;
const ENTRADA_T300: u8 = 0x07;

/// Efectos que se suman aquí y se mandan como fuerza constante.
const SUMADOS: u32 = efecto::CONSTANTE
    | efecto::RAMPA
    | efecto::CUADRADA
    | efecto::SENOIDE
    | efecto::TRIANGULAR
    | efecto::SIERRA_SUBE
    | efecto::SIERRA_BAJA;
/// Ninguna condición puesta en el volante.
const SIN_CONDICION: [Vec<u8>; 4] = [Vec::new(), Vec::new(), Vec::new(), Vec::new()];

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Marca {
    Logitech,
    Fanatec,
    /// T300RS, T248, TX y TS-XW.
    Thrustmaster,
    /// T150 y TMX.
    T150,
    /// G920 y G923 de Xbox.
    Hidpp,
}

impl Marca {
    pub fn de(fabricante: u16, producto: u16) -> Marca {
        match (fabricante, producto) {
            (0x0eb7, _) => Marca::Fanatec,
            (0x044f, 0xb677 | 0xb67f) => Marca::T150,
            (0x044f, _) => Marca::Thrustmaster,
            (0x046d, 0xc262 | 0xc26e) => Marca::Hidpp,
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
    /// Lo mandado al volante de cada condición; vacío si está parada.
    condiciones: [Vec<u8>; 4],
    /// Grados de giro configurados; 0, los de fábrica.
    grados: u16,
    hidpp: Hidpp,
    cargado: bool,
    reloj: Option<Instante>,
    /// La ranura de la mezcla que usa la vibración simple.
    vibracion: Option<u16>,
}

impl Volante {
    pub fn nuevo(marca: Marca, datos: Datos, descriptor: Option<Descriptor>) -> Volante {
        let largo = descriptor.as_ref().and_then(|d| d.largo(TipoInforme::Salida, 0x12)).map_or(64, |l| l + 1);
        let interprete = descriptor.map(|d| Interprete::nuevo(d, datos.clone()));
        Volante {
            marca,
            datos,
            interprete,
            previo: Previo::default(),
            mezcla: Mezcla::default(),
            ganancia: u16::MAX,
            puesta: 0,
            condiciones: SIN_CONDICION,
            grados: 0,
            hidpp: Hidpp::nuevo(largo),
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
            Marca::T150 => {
                let v = (nivel / 0x01ff) as i8 as u8;
                if !self.cargado {
                    self.t150_primera(t, 0, 0x02)?;
                    t.poner(TipoInforme::Salida, 0, &[0x03, 0x0e, 0, v, 0, 0, 0, 0, 0, 0, 0])?;
                    self.t150_fin(t, 0, 0x4000)?;
                    t.poner(TipoInforme::Salida, 0, &[0x41, 0, 0x41, 1])?;
                    self.cargado = true;
                    return Ok(());
                }
                t.poner(TipoInforme::Salida, 0, &[0x03, 0x0e, 0, v, 0, 0, 0, 0, 0, 0, 0])
            }
            Marca::Hidpp => {
                let [a, b] = nivel.to_be_bytes();
                let resto = [a, b, 0, 0, 0, 0, 0, 0];
                if !self.hidpp.descargar(t, hidpp::CONSTANTE, hidpp::TIPO_CONSTANTE, &resto)? {
                    // Se manda cuando el volante diga la ranura.
                    self.puesta = !self.puesta;
                }
                Ok(())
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

    fn t150_primera(&self, t: &mut dyn Transporte, n: u8, codigo: u8) -> Result<(), Fallo> {
        t.poner(TipoInforme::Salida, 0, &[codigo, n * 0x1c + 0x1c, 0, 0, 0, 0, 0, 0, 0, 0x46, 0x54])
    }

    /// La tercera parte: qué es el efecto. Sin fin y sin retardo.
    fn t150_fin(&self, t: &mut dyn Transporte, n: u8, tipo: u16) -> Result<(), Fallo> {
        let [a, b] = tipo.to_le_bytes();
        let (segunda, primera) = (n * 0x1c + 0x0e, n * 0x1c + 0x1c);
        t.poner(TipoInforme::Salida, 0, &[0x01, n, a, b, 0xff, 0xff, 0, 0, 0, segunda, 0, primera, 0, 0, 0])
    }

    /// Las condiciones que este volante calcula solo.
    fn efectos_propios(&self) -> u32 {
        let base = efecto::RESORTE | efecto::AMORTIGUADOR;
        let todas = base | efecto::INERCIA | efecto::FRICCION;
        match self.marca {
            Marca::Fanatec | Marca::Thrustmaster => todas,
            Marca::T150 => base,
            // La versión 1 del firmware no tiene fricción ni inercia.
            Marca::Hidpp => {
                if self.datos.version & 0xff > 1 {
                    todas
                } else {
                    base
                }
            }
            // La fricción, solo del Driving Force Pro al G27.
            Marca::Logitech => {
                if matches!(self.datos.producto, 0xc298 | 0xc299 | 0xc29a | 0xc29b) {
                    base | efecto::FRICCION
                } else {
                    base
                }
            }
        }
    }

    /// La orden de cada condición que suena; vacía la que no.
    fn condiciones_pedidas(&self) -> [Vec<u8>; 4] {
        let mut pedidas = SIN_CONDICION;
        for e in self.mezcla.condiciones() {
            let Forma::Condicion { tipo, ejes: [c, _] } = e.forma else { continue };
            let n = match tipo {
                efecto::RESORTE => RESORTE,
                efecto::AMORTIGUADOR => AMORTIGUADOR,
                efecto::INERCIA => INERCIA,
                _ => FRICCION,
            };
            let c: Condicion = condiciones::con_ganancia(c, self.ganancia);
            if c.tope_positivo == 0 && c.tope_negativo == 0 {
                continue;
            }
            pedidas[n] = match self.marca {
                Marca::Logitech => condiciones::logitech(n, &c),
                Marca::Fanatec => condiciones::fanatec(n, &c, self.coeficientes_de_8()),
                Marca::Thrustmaster => condiciones::t300(n, &c),
                Marca::T150 => condiciones::t150(n, &c).to_vec(),
                Marca::Hidpp => condiciones::hidpp(&c).to_vec(),
            };
        }
        pedidas
    }

    fn poner_condiciones(&mut self, t: &mut dyn Transporte) -> Result<(), Fallo> {
        for (n, nueva) in self.condiciones_pedidas().into_iter().enumerate() {
            if nueva != self.condiciones[n] {
                let sonaba = !self.condiciones[n].is_empty();
                if self.poner_condicion(t, n, &nueva, sonaba)? {
                    self.condiciones[n] = nueva;
                }
            }
        }
        Ok(())
    }

    /// Manda o para (con `orden` vacía) la condición `n`. Falso si hay que
    /// repetirlo más tarde.
    fn poner_condicion(&mut self, t: &mut dyn Transporte, n: usize, orden: &[u8], sonaba: bool) -> Result<bool, Fallo> {
        let p = |i: usize| orden.get(i).copied().unwrap_or(0);
        match self.marca {
            Marca::Logitech => {
                // La ranura 0 es de la fuerza constante; no hay de inercia.
                let ranura: u8 = match n {
                    RESORTE => 1,
                    AMORTIGUADOR => 2,
                    FRICCION => 3,
                    _ => return Ok(true),
                };
                let base = 0x10u8 << ranura;
                if orden.is_empty() {
                    self.orden(t, [base | 0x03, 0, 0, 0, 0, 0, 0])?;
                } else {
                    let op = if sonaba { 0x0c } else { 0x01 };
                    self.orden(t, [base | op, p(0), p(1), p(2), p(3), p(4), p(5)])?;
                }
            }
            Marca::Fanatec => {
                let ranura = (n as u8 + 1) << 4;
                if orden.is_empty() {
                    let (tipo, fin) = if n == RESORTE { (0x0b, 0) } else { (0x0c, 0xff) };
                    self.orden(t, [ranura | 0x03, tipo, 0, 0, 0, 0, fin])?;
                } else {
                    self.orden(t, [ranura | 0x01, p(0), p(1), p(2), p(3), p(4), p(5)])?;
                }
            }
            Marca::Thrustmaster => {
                // El efecto 1 es la fuerza constante.
                let id = n as u8 + 2;
                if orden.is_empty() {
                    self.thrustmaster(t, &[0, id, 0x89, 0])?;
                } else {
                    let mut carga = alloc::vec![0, id, 0x64];
                    carga.extend_from_slice(orden);
                    self.thrustmaster(t, &carga)?;
                    self.thrustmaster(t, &[0, id, 0x89, 0x41, 0, 0])?;
                }
            }
            Marca::T150 => {
                let (id, tipo): (u8, u16) = match n {
                    RESORTE => (1, 0x4040),
                    AMORTIGUADOR => (2, 0x4041),
                    _ => return Ok(true),
                };
                if orden.is_empty() {
                    t.poner(TipoInforme::Salida, 0, &[0x41, id, 0x00, 1])?;
                } else {
                    self.t150_primera(t, id, 0x05)?;
                    let mut segunda = alloc::vec![0x05, id * 0x1c + 0x0e, 0];
                    segunda.extend_from_slice(orden);
                    t.poner(TipoInforme::Salida, 0, &segunda)?;
                    self.t150_fin(t, id, tipo)?;
                    t.poner(TipoInforme::Salida, 0, &[0x41, id, 0x41, 1])?;
                }
            }
            Marca::Hidpp => {
                if !self.hidpp.listo() {
                    return Ok(false);
                }
                if orden.is_empty() {
                    return self.hidpp.quitar(t, n);
                } else {
                    return self.hidpp.descargar(t, n, hidpp::TIPOS[n], orden);
                }
            }
        }
        Ok(true)
    }

    fn actualizar(&mut self, t: &mut dyn Transporte, ahora: Instante) -> Result<(), Fallo> {
        let nivel = self.mezcla.total(ahora);
        self.reloj = self.mezcla.suena().then(|| ahora.mas(PASO));
        self.constante(t, nivel)?;
        self.poner_condiciones(t)
    }

    /// De cuánto a cuánto gira este volante y cuánto se le pone si no se dice;
    /// `None` si no se le puede cambiar.
    fn giros(&self) -> Option<(u16, u16, u16)> {
        let producto = self.datos.producto;
        match self.marca {
            Marca::Logitech => {
                matches!(producto, 0xc298 | 0xc299 | 0xc29a | 0xc29b | 0xc24f | 0xc266).then_some((40, 900, 900))
            }
            // Las que avisan por sucesos no reciben el giro así.
            Marca::Fanatec => match producto {
                0x0004 | 0x0005 | 0x0006 | 0x0007 | 0x0020 => None,
                0x0001 | 0x0011 | 0x0197 => Some((90, 900, 900)),
                _ => Some((90, 1090, 1090)),
            },
            Marca::Thrustmaster => Some(match producto {
                0xb669 | 0xb696 => (140, 900, 900),
                0xb692 => (140, 1080, 900),
                _ => (40, 1080, 900),
            }),
            Marca::T150 => Some(if producto == 0xb67f { (270, 900, 900) } else { (270, 1080, 900) }),
            Marca::Hidpp => Some((180, 900, 900)),
        }
    }

    fn giro(&mut self, t: &mut dyn Transporte) -> Result<(), Fallo> {
        let Some((minimo, maximo, fabrica)) = self.giros() else { return Ok(()) };
        let grados = if self.grados == 0 { fabrica } else { self.grados.clamp(minimo, maximo) };
        let [a, b] = grados.to_le_bytes();
        match self.marca {
            // El Driving Force Pro: un límite grueso de 200 o 900 y otro fino.
            Marca::Logitech if self.datos.producto == 0xc298 => {
                let (grueso, entero): (u8, u32) = if grados > 200 { (0x03, 900) } else { (0x02, 200) };
                self.orden(t, [0xf8, grueso, 0, 0, 0, 0, 0])?;
                if grados == 200 || grados == 900 {
                    return self.orden(t, [0x81, 0x0b, 0, 0, 0, 0, 0]);
                }
                let izquierda = (entero - u32::from(grados) + 1) * 2047 / entero;
                let derecha = 0xfff - izquierda;
                let bajos = ((derecha & 0xe) << 4 | (izquierda & 0xe)) as u8;
                self.orden(t, [0x81, 0x0b, (izquierda >> 4) as u8, (derecha >> 4) as u8, 0xff, bajos, 0xff])
            }
            Marca::Logitech => self.orden(t, [0xf8, 0x81, a, b, 0, 0, 0]),
            Marca::Fanatec => {
                self.orden(t, [0xf5, 0, 0, 0, 0, 0, 0])?;
                self.orden(t, [0xf8, 0x09, 0x01, 0x06, 0x01, 0, 0])?;
                self.orden(t, [0xf8, 0x81, a, b, 0, 0, 0])
            }
            Marca::Thrustmaster => {
                let [a, b] = (grados.wrapping_mul(0x3c)).to_le_bytes();
                self.thrustmaster(t, &[0x08, 0x11, a, b])
            }
            Marca::T150 => {
                let tope = u32::from(maximo);
                let [a, b] = (((u32::from(grados) * 0xffff + tope / 2) / tope) as u16).to_le_bytes();
                t.poner(TipoInforme::Salida, 0, &[0x40, 0x11, a, b])
            }
            Marca::Hidpp => self.hidpp.giro(t, grados),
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

    /// En el modo avanzado hay 25 botones y la cruz va en la otra mitad.
    fn avanzado(&self) -> bool {
        self.datos.producto == 0xb66f
    }

    fn botones_t300(&self) -> u16 {
        if self.avanzado() { 25 } else { 13 }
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
        let botones = u32::from_le_bytes([d[11], d[12], d[13], d[14]]);
        for n in 0..self.botones_t300() {
            self.previo.boton(0, boton::GENERICO + 1 + n, botones & (1 << n) != 0, salida);
        }
        let cruz = if self.avanzado() { d[14] >> 4 } else { d[14] & 0x0f };
        self.previo.sombrero(0, cruz, salida);
    }

    fn jugadores(&self) -> bool {
        self.marca == Marca::Logitech && matches!(self.datos.producto, 0xc29b | 0xc24f | 0xc266)
    }
}

impl Protocolo for Volante {
    fn preparar(&mut self, t: &mut dyn Transporte, diario: &mut Diario) -> Result<(), Fallo> {
        self.puesta = 0;
        self.cargado = false;
        self.condiciones = SIN_CONDICION;
        self.mezcla.parar();
        self.reloj = None;
        if self.cambiar_de_modo(t, diario)? {
            return Ok(());
        }
        if self.marca == Marca::Thrustmaster {
            self.thrustmaster(t, &[0x01, 0x05]).map_err(|e| e.en("abrir la fuerza del volante"))?;
        }
        if self.marca == Marca::T150 {
            // Abrir la entrada y quitar el centrado de fábrica.
            t.poner(TipoInforme::Salida, 0, &[0x42, 0x04]).map_err(|e| e.en("abrir el volante"))?;
            t.poner(TipoInforme::Salida, 0, &[0x40, 0x04, 0, 0]).map_err(|e| e.en("quitar el centrado del volante"))?;
        }
        if self.marca == Marca::Hidpp {
            // El giro y la fuerza siguen cuando conteste.
            return self.hidpp.empezar(t).map_err(|e| e.en("preguntar la fuerza del volante"));
        }
        if self.marca == Marca::Logitech {
            // Quita el centrado de fábrica, que pelearía con los efectos.
            self.orden(t, [0xf5, 0, 0, 0, 0, 0, 0]).map_err(|e| e.en("quitar el centrado del volante"))?;
        }
        self.giro(t).map_err(|e| e.en("fijar el giro del volante"))
    }

    fn aparatos(&self) -> Vec<InfoAparato> {
        let tipos = SUMADOS | self.efectos_propios();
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
                let botones = (0..self.botones_t300()).map(|n| boton::GENERICO + 1 + n).collect();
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

    fn informe(&mut self, t: &mut dyn Transporte, d: &[u8], ahora: Instante, salida: &mut Salida, cambios: &mut Cambios) {
        if self.marca == Marca::Hidpp && matches!(d.first(), Some(0x11 | 0x12)) {
            let grados = if self.grados == 0 { 900 } else { self.grados.clamp(180, 900) };
            let poner = self.hidpp.informe(t, d, grados, cambios).and_then(|otra| match otra {
                true => self.actualizar(t, ahora),
                false => Ok(()),
            });
            if let Err(e) = poner {
                cambios.notas.push(format!("fuerza del volante: {}", e));
            }
            return;
        }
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
            Marca::Logitech => "Logitech clásico",
            Marca::Fanatec => "Fanatec",
            Marca::Thrustmaster => "Thrustmaster T300",
            Marca::T150 => "Thrustmaster T150",
            Marca::Hidpp => "Logitech HID++",
        };
        format!("{}: fuerza constante sumada aquí; las condiciones en el volante", como)
    }

    fn apagar(&mut self, t: &mut dyn Transporte) {
        self.mezcla.parar();
        self.reloj = None;
        let _ = self.actualizar(t, Instante::ahora());
        if self.marca == Marca::Thrustmaster {
            let _ = self.thrustmaster(t, &[0x01]);
            self.cargado = false;
        }
        if self.marca == Marca::T150 {
            let _ = t.poner(TipoInforme::Salida, 0, &[0x41, 0, 0x00, 1]);
            let _ = t.poner(TipoInforme::Salida, 0, &[0x42, 0x00]);
            self.cargado = false;
        }
        if self.marca == Marca::Hidpp {
            let _ = self.hidpp.quitar(t, hidpp::CONSTANTE);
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
        if let Forma::Condicion { tipo, .. } = e.forma
            && self.efectos_propios() & tipo == 0
        {
            return Err(Fallo::no_soportado("esa condición en este volante"));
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

    fn ajustar(&mut self, t: &mut dyn Transporte, _aparato: u16, ajuste: Ajuste) -> Result<(), Fallo> {
        let Ajuste::Giro(grados) = ajuste else {
            return Err(Fallo::no_soportado("ese ajuste en un volante"));
        };
        if self.giros().is_none() {
            return Err(Fallo::no_soportado("cambiar el giro de este volante"));
        }
        self.grados = grados;
        self.giro(t)
    }

    fn ganancia(&mut self, t: &mut dyn Transporte, _aparato: u16, ganancia: u16) -> Result<(), Fallo> {
        self.ganancia = ganancia;
        self.actualizar(t, Instante::ahora())
    }
}
