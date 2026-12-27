//! Switch Pro y Joy-Con. Se preparan paso a paso: cada orden espera su
//! respuesta o su plazo antes de la siguiente.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::tiempo::{Duracion, Instante};
use controlador::familias::entrada::{
    Cambios, Capacidades, Conexion, InfoAparato, Salida, Suceso, Vibracion, boton, clase, eje, luz,
};
use controlador::modulo::Diario;
use controlador::{Causa, Fallo};
use hid::dispositivo::{aparato, ejes_de_mando, ejes_de_movimiento};
use hid::{Datos, Previo, Protocolo, TipoInforme, Transporte};

pub const MAYOR: usize = 64;

const SALIDA_ORDEN: u8 = 0x01;
const SALIDA_VIBRACION: u8 = 0x10;
const SALIDA_USB: u8 = 0x80;
const ENTRADA_RESPUESTA: u8 = 0x21;
const ENTRADA_COMPLETA: u8 = 0x30;
const ENTRADA_USB: u8 = 0x81;

const PEDIR_APARATO: u8 = 0x02;
const MODO_DE_INFORME: u8 = 0x03;
const LEER_FLASH: u8 = 0x10;
const LUCES: u8 = 0x30;
const ENCENDER_IMU: u8 = 0x40;
const ENCENDER_VIBRACION: u8 = 0x48;

/// Calibraciones en la memoria del mando: (dirección, largo). La del usuario
/// lleva delante la marca 0xB2 0xA1.
const USUARIO_IZQUIERDA: (u16, u8) = (0x8010, 11);
const USUARIO_DERECHA: (u16, u8) = (0x801b, 11);
const FABRICA_IZQUIERDA: (u16, u8) = (0x603d, 9);
const FABRICA_DERECHA: (u16, u8) = (0x6046, 9);

const ESPERA: Duracion = Duracion::desde_ms(150);
const INTENTOS: u8 = 3;
/// Cada cuánto hay que repetir la vibración para que siga.
const REPETIR: Duracion = Duracion::desde_ms(40);
const QUIETO: [u8; 4] = [0x00, 0x01, 0x40, 0x40];
const TOPE: i32 = 32767;

/// Los tres bytes de botones juntos.
const BOTONES: [(u32, u16); 18] = [
    (1 << 0, boton::OESTE),
    (1 << 1, boton::NORTE),
    (1 << 2, boton::SUR),
    (1 << 3, boton::ESTE),
    (1 << 6, boton::R1),
    (1 << 7, boton::R2),
    (1 << 8, boton::SELECCION),
    (1 << 9, boton::INICIO),
    (1 << 10, boton::R3),
    (1 << 11, boton::L3),
    (1 << 12, boton::GUIA),
    // Captura.
    (1 << 13, boton::GENERICO),
    (1 << 22, boton::L1),
    (1 << 23, boton::L2),
    // SL y SR de cada Joy-Con.
    (1 << 5, boton::GENERICO + 1),
    (1 << 4, boton::GENERICO + 2),
    (1 << 21, boton::GENERICO + 3),
    (1 << 20, boton::GENERICO + 4),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Paso {
    /// Las órdenes propias de USB, que contesta con 0x81.
    Usb(u8),
    /// Ya no hay respuesta que esperar (0x04 la apaga).
    UsbSin(u8),
    Orden(u8),
    Leer((u16, u8)),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tipo {
    Izquierdo,
    Derecho,
    Pro,
}

/// Centro y recorrido hacia cada lado de un eje de palanca.
#[derive(Clone, Copy)]
struct Calibre {
    centro: i32,
    menos: i32,
    mas: i32,
}

/// Lo que se usa si el mando no da la suya.
const SIN_CALIBRAR: Calibre = Calibre { centro: 2000, menos: 1500, mas: 1500 };

impl Calibre {
    fn aplicar(self, v: i32) -> i32 {
        let d = v - self.centro;
        let lado = if d < 0 { self.menos } else { self.mas };
        (d.saturating_mul(TOPE) / lado.max(1)).clamp(-TOPE, TOPE)
    }
}

pub struct Switch {
    datos: Datos,
    tipo: Tipo,
    pasos: Vec<Paso>,
    paso: usize,
    intentos: u8,
    plazo: Option<Instante>,
    numero: u8,
    previo: Previo,
    /// Por palanca, x e y.
    calibres: [[Calibre; 2]; 2],
    del_usuario: [bool; 2],
    jugador: u8,
    fuerza: (u16, u16),
    repetir: Option<Instante>,
    bateria: Option<(u8, bool)>,
}

/// Los doce bits de cada uno de dos valores juntos en tres bytes.
fn par(b: &[u8]) -> (i32, i32) {
    match b {
        [a, b, c, ..] => (i32::from(*a) | i32::from(b & 0x0f) << 8, i32::from(b >> 4) | i32::from(*c) << 4),
        _ => (0, 0),
    }
}

/// Vibración «HD» con las frecuencias de fábrica (320 y 160 Hz) y la amplitud
/// de 0 a 100 de la tabla: alta = 2n, baja = 0x40 + n/2 con el bit 15 en los
/// impares.
fn codificar(fuerza: u16) -> [u8; 4] {
    let n = (u32::from(fuerza) * 100 / 65535) as u16;
    if n == 0 {
        return QUIETO;
    }
    let baja = (0x40 + n / 2) | (n % 2) << 15;
    let [alto, bajo] = baja.to_be_bytes();
    [0x00, 0x01 + (2 * n) as u8, 0x40 + alto, bajo]
}

impl Switch {
    pub fn nuevo(datos: Datos) -> Switch {
        let tipo = match datos.producto {
            0x2006 => Tipo::Izquierdo,
            0x2007 => Tipo::Derecho,
            _ => Tipo::Pro,
        };
        Switch {
            datos,
            tipo,
            pasos: Vec::new(),
            paso: 0,
            intentos: 0,
            plazo: None,
            numero: 0,
            previo: Previo::default(),
            calibres: [[SIN_CALIBRAR; 2]; 2],
            del_usuario: [false; 2],
            jugador: 1,
            fuerza: (0, 0),
            repetir: None,
            bateria: None,
        }
    }

    fn vibracion(&self) -> [u8; 8] {
        let (izquierda, derecha) = (codificar(self.fuerza.0), codificar(self.fuerza.1));
        let mut v = [0u8; 8];
        v[..4].copy_from_slice(&izquierda);
        v[4..].copy_from_slice(&derecha);
        v
    }

    /// Manda un informe de salida: por USB van de 64 bytes.
    fn mandar(&mut self, t: &mut dyn Transporte, mut r: Vec<u8>) -> Result<(), Fallo> {
        if self.datos.conexion == Conexion::Usb {
            r.resize(64, 0);
        }
        let id = r.first().copied().unwrap_or(0);
        t.poner(TipoInforme::Salida, id, &r)
    }

    fn orden(&mut self, t: &mut dyn Transporte, orden: u8, datos: &[u8]) -> Result<(), Fallo> {
        let mut r = alloc::vec![SALIDA_ORDEN, self.numero];
        self.numero = (self.numero + 1) & 0x0f;
        r.extend_from_slice(&self.vibracion());
        r.push(orden);
        r.extend_from_slice(datos);
        self.mandar(t, r)
    }

    fn hacer(&mut self, t: &mut dyn Transporte) -> Result<(), Fallo> {
        let Some(&paso) = self.pasos.get(self.paso) else {
            self.plazo = None;
            return Ok(());
        };
        self.plazo = Some(Instante::ahora().mas(ESPERA));
        match paso {
            Paso::Usb(c) | Paso::UsbSin(c) => self.mandar(t, alloc::vec![SALIDA_USB, c]),
            Paso::Leer((direccion, largo)) => {
                let [a, b] = direccion.to_le_bytes();
                self.orden(t, LEER_FLASH, &[a, b, 0, 0, largo])
            }
            Paso::Orden(o) => {
                let dato: &[u8] = match o {
                    MODO_DE_INFORME => &[ENTRADA_COMPLETA],
                    LUCES => &[(1 << self.jugador.min(4)) - 1],
                    ENCENDER_IMU | ENCENDER_VIBRACION => &[1],
                    _ => &[],
                };
                self.orden(t, o, dato)
            }
        }
    }

    fn seguir(&mut self, t: &mut dyn Transporte, cambios: &mut Cambios) {
        self.paso += 1;
        self.intentos = 0;
        if let Err(e) = self.hacer(t) {
            cambios.notas.push(format!("preparación, paso {}: {}", self.paso, e));
        }
    }

    fn calibrar(&mut self, direccion: u16, d: &[u8]) {
        let (lado, del_usuario) = match direccion {
            a if a == USUARIO_IZQUIERDA.0 => (0, true),
            a if a == USUARIO_DERECHA.0 => (1, true),
            a if a == FABRICA_IZQUIERDA.0 => (0, false),
            a if a == FABRICA_DERECHA.0 => (1, false),
            _ => return,
        };
        let d = match (del_usuario, d) {
            (true, [0xb2, 0xa1, resto @ ..]) => resto,
            (true, _) => return,
            (false, _) if self.del_usuario[lado] => return,
            (false, _) => d,
        };
        if d.len() < 9 {
            return;
        }
        let (a, b, c) = (par(&d[0..]), par(&d[3..]), par(&d[6..]));
        // La izquierda: sobre el centro, centro, bajo él. La derecha: centro,
        // bajo, sobre.
        let (centro, menos, mas) = if lado == 0 { (b, c, a) } else { (a, b, c) };
        let x = Calibre { centro: centro.0, menos: menos.0, mas: mas.0 };
        let y = Calibre { centro: centro.1, menos: menos.1, mas: mas.1 };
        let creible = |c: Calibre| c.menos > 0 && c.mas > 0 && c.centro > 0 && c.centro < 0xfff;
        if creible(x) && creible(y) {
            self.calibres[lado] = [x, y];
            self.del_usuario[lado] = del_usuario;
        }
    }

    fn estado(&mut self, d: &[u8], salida: &mut Salida) {
        if d.len() < 13 {
            return;
        }
        let porcentaje = [0, 10, 40, 70, 100][usize::from((d[2] >> 5).min(4))];
        let cargando = d[2] & 0x10 != 0;
        if self.bateria != Some((porcentaje, cargando)) {
            self.bateria = Some((porcentaje, cargando));
            salida.push((0, Suceso::Bateria { porcentaje: Some(porcentaje), cargando: Some(cargando) }));
        }
        let b = u32::from(d[3]) | u32::from(d[4]) << 8 | u32::from(d[5]) << 16;
        self.previo.botones(0, b, &BOTONES, salida);
        if self.tipo != Tipo::Derecho {
            self.previo.cruz(0, b & 1 << 17 != 0, b & 1 << 16 != 0, b & 1 << 19 != 0, b & 1 << 18 != 0, salida);
        }
        for (lado, ejes, desde) in [(0usize, [eje::X, eje::Y], 6), (1, [eje::RX, eje::RY], 9)] {
            if (lado == 0 && self.tipo == Tipo::Derecho) || (lado == 1 && self.tipo == Tipo::Izquierdo) {
                continue;
            }
            let (x, y) = par(&d[desde..]);
            self.previo.eje(0, ejes[0], self.calibres[lado][0].aplicar(x), salida);
            // El mando cuenta hacia arriba.
            self.previo.eje(0, ejes[1], -self.calibres[lado][1].aplicar(y), salida);
        }
        // La primera de las tres muestras de movimiento: aceleración y giro.
        if d[0] == ENTRADA_COMPLETA && d.len() >= 25 {
            let ejes = [eje::ACEL_X, eje::ACEL_Y, eje::ACEL_Z, eje::GIRO_X, eje::GIRO_Y, eje::GIRO_Z];
            for (n, e) in ejes.into_iter().enumerate() {
                self.previo.eje(0, e, i32::from(hid::dispositivo::le16(d, 13 + 2 * n)), salida);
            }
        }
    }
}

impl Protocolo for Switch {
    fn preparar(&mut self, t: &mut dyn Transporte, _diario: &mut Diario) -> Result<(), Fallo> {
        self.pasos.clear();
        if self.datos.conexion == Conexion::Usb {
            self.pasos.extend([Paso::Usb(0x02), Paso::Usb(0x03), Paso::Usb(0x02), Paso::UsbSin(0x04)]);
        }
        self.pasos.extend([
            Paso::Orden(PEDIR_APARATO),
            Paso::Leer(USUARIO_IZQUIERDA),
            Paso::Leer(FABRICA_IZQUIERDA),
            Paso::Leer(USUARIO_DERECHA),
            Paso::Leer(FABRICA_DERECHA),
            Paso::Orden(ENCENDER_IMU),
            Paso::Orden(ENCENDER_VIBRACION),
            Paso::Orden(MODO_DE_INFORME),
            Paso::Orden(LUCES),
        ]);
        self.paso = 0;
        self.intentos = 0;
        self.hacer(t)
    }

    fn aparatos(&self) -> Vec<InfoAparato> {
        let (izq, der) = (self.tipo != Tipo::Derecho, self.tipo != Tipo::Izquierdo);
        let propios = BOTONES.iter().filter(|(bit, _)| match self.tipo {
            Tipo::Pro => !matches!(bit.trailing_zeros(), 4 | 5 | 20 | 21),
            Tipo::Derecho => matches!(bit.trailing_zeros(), 0..=7 | 9 | 10 | 12),
            Tipo::Izquierdo => matches!(bit.trailing_zeros(), 8 | 11 | 13 | 20..=23),
        });
        let mut ejes = ejes_de_mando(TOPE, 3000, 0);
        ejes.retain(|e| match e.eje {
            eje::X | eje::Y | eje::CRUZ_X | eje::CRUZ_Y => izq,
            eje::RX | eje::RY => der,
            _ => false,
        });
        ejes.extend(ejes_de_movimiento());
        let capacidades = Capacidades {
            botones: propios.map(|b| b.1).collect(),
            ejes,
            luces: luz::JUGADOR_1 | luz::JUGADOR_2 | luz::JUGADOR_3 | luz::JUGADOR_4,
            motores: if self.tipo == Tipo::Pro { 2 } else { 1 },
            bateria: true,
            ..Capacidades::default()
        };
        alloc::vec![aparato(&self.datos, 0, clase::MANDO, capacidades)]
    }

    fn informe(&mut self, t: &mut dyn Transporte, d: &[u8], _ahora: Instante, salida: &mut Salida, cambios: &mut Cambios) {
        let esperado = self.pasos.get(self.paso).copied();
        match d.first().copied() {
            Some(ENTRADA_USB) if matches!(esperado, Some(Paso::Usb(c)) if d.get(1) == Some(&c)) => {
                self.seguir(t, cambios);
            }
            Some(ENTRADA_COMPLETA) => self.estado(d, salida),
            Some(ENTRADA_RESPUESTA) if d.len() >= 15 => {
                self.estado(d, salida);
                let (acuse, orden) = (d[13], d[14]);
                match esperado {
                    Some(Paso::Orden(o)) if o == orden => {
                        if acuse & 0x80 == 0 {
                            cambios.notas.push(format!("el mando rechazó la orden {:#04x}", o));
                        } else if o == PEDIR_APARATO {
                            // El tercer byte dice cuál es: en el soporte de
                            // carga los dos se anuncian igual.
                            let tipo = match d.get(17) {
                                Some(1) => Tipo::Izquierdo,
                                Some(2) => Tipo::Derecho,
                                _ => Tipo::Pro,
                            };
                            if tipo != self.tipo {
                                self.tipo = tipo;
                                cambios.aparatos = true;
                            }
                        }
                        self.seguir(t, cambios);
                    }
                    Some(Paso::Leer((direccion, largo))) if orden == LEER_FLASH => {
                        let dicha = d.get(15..19).map(|v| u32::from_le_bytes([v[0], v[1], v[2], v[3]]));
                        if dicha == Some(u32::from(direccion)) {
                            if let Some(leido) = d.get(20..20 + usize::from(largo)) {
                                self.calibrar(direccion, leido);
                            }
                            self.seguir(t, cambios);
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn proximo_plazo(&self) -> Option<Instante> {
        [self.plazo, self.repetir].into_iter().flatten().min()
    }

    fn vencer(&mut self, t: &mut dyn Transporte, ahora: Instante, _salida: &mut Salida, cambios: &mut Cambios) {
        if self.plazo.is_some_and(|p| ahora >= p) {
            self.intentos += 1;
            let sin_respuesta = matches!(self.pasos.get(self.paso), Some(Paso::UsbSin(_)));
            if sin_respuesta || self.intentos >= INTENTOS {
                if !sin_respuesta {
                    cambios.notas.push(format!("sin respuesta al paso {} de la preparación", self.paso));
                }
                self.seguir(t, cambios);
            } else if let Err(e) = self.hacer(t) {
                cambios.notas.push(format!("preparación: {}", e));
            }
        }
        if self.repetir.is_some_and(|p| ahora >= p) {
            self.repetir = (self.fuerza != (0, 0)).then(|| ahora.mas(REPETIR));
            let mut r = alloc::vec![SALIDA_VIBRACION, self.numero];
            self.numero = (self.numero + 1) & 0x0f;
            r.extend_from_slice(&self.vibracion());
            if let Err(e) = self.mandar(t, r) {
                cambios.notas.push(format!("vibración: {}", e));
                self.repetir = None;
            }
        }
    }

    fn olvidar(&mut self, salida: &mut Salida) {
        self.previo.soltar(0, salida);
        self.bateria = None;
    }

    fn detalle(&self) -> String {
        let cual = match self.tipo {
            Tipo::Izquierdo => "Joy-Con izquierdo",
            Tipo::Derecho => "Joy-Con derecho",
            Tipo::Pro => "Switch Pro",
        };
        format!("{}, preparación en el paso {} de {}", cual, self.paso, self.pasos.len())
    }

    fn apagar(&mut self, t: &mut dyn Transporte) {
        self.plazo = None;
        let _ = self.vibrar(t, 0, &Vibracion::default());
    }

    fn luces(&mut self, t: &mut dyn Transporte, _aparato: u16, luces: u32) -> Result<(), Fallo> {
        if self.paso < self.pasos.len() {
            return Err(Fallo::nuevo(Causa::Lleno, "el mando todavía se está preparando"));
        }
        self.jugador = crate::JUGADORES.iter().position(|&j| luces & j != 0).map_or(0, |n| n as u8 + 1);
        self.orden(t, LUCES, &[(1 << self.jugador) - 1])
    }

    fn vibrar(&mut self, t: &mut dyn Transporte, _aparato: u16, v: &Vibracion) -> Result<(), Fallo> {
        // Cada lado tiene un motor: el fuerte a la izquierda y el débil a la
        // derecha; un Joy-Con solo toma el mayor.
        self.fuerza = match self.tipo {
            Tipo::Pro => (v.fuerte, v.debil),
            _ => (v.fuerte.max(v.debil), v.fuerte.max(v.debil)),
        };
        let mut r = alloc::vec![SALIDA_VIBRACION, self.numero];
        self.numero = (self.numero + 1) & 0x0f;
        r.extend_from_slice(&self.vibracion());
        self.repetir = (self.fuerza != (0, 0)).then(|| Instante::ahora().mas(REPETIR));
        self.mandar(t, r)
    }
}
