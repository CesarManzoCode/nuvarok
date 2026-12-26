//! Wii Remote, con Nunchuk o Classic Controller, y el Wii U Pro. Solo por
//! Bluetooth.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::tiempo::Instante;
use controlador::familias::entrada::{
    Cambios, Capacidades, InfoAparato, Salida, Suceso, Vibracion, boton, clase, eje, luz,
};
use controlador::modulo::Diario;
use controlador::Fallo;
use hid::dispositivo::{aparato, ejes_de_mando};
use hid::{Datos, Previo, Protocolo, TipoInforme, Transporte};

pub const MAYOR: usize = 23;

const SALIDA_LUCES: u8 = 0x11;
const SALIDA_MODO: u8 = 0x12;
const SALIDA_ESTADO: u8 = 0x15;
const SALIDA_ESCRIBIR: u8 = 0x16;
const SALIDA_LEER: u8 = 0x17;
const ENTRADA_ESTADO: u8 = 0x20;
const ENTRADA_MEMORIA: u8 = 0x21;
const ENTRADA_ACUSE: u8 = 0x22;
/// Botones, aceleración y 16 bytes de la extensión.
const MODO: u8 = 0x35;
/// En las órdenes de memoria: los registros y no la flash.
const REGISTROS: u8 = 0x04;
const TOPE: i32 = 32767;

/// Los dos bytes de botones del mando, juntos.
const BOTONES: [(u32, u16); 7] = [
    (0x0010, boton::INICIO),
    (0x1000, boton::SELECCION),
    (0x8000, boton::GUIA),
    (0x0800, boton::SUR),
    (0x0400, boton::ESTE),
    (0x0200, boton::OESTE),
    (0x0100, boton::NORTE),
];

/// Los de Classic y Wii U Pro, ya invertidos.
const BOTONES_CLASSIC: [(u32, u16); 11] = [
    (0x000002, boton::R1),
    (0x000004, boton::INICIO),
    (0x000008, boton::GUIA),
    (0x000010, boton::SELECCION),
    (0x000020, boton::L1),
    (0x000400, boton::R2),
    (0x000800, boton::NORTE),
    (0x001000, boton::ESTE),
    (0x002000, boton::OESTE),
    (0x004000, boton::SUR),
    (0x008000, boton::L2),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Extension {
    Ninguna,
    Nunchuk,
    Classic,
    Pro,
}

pub struct Wii {
    datos: Datos,
    extension: Extension,
    conectada: bool,
    previo: Previo,
    luces: u8,
    motor: bool,
    bateria: Option<u8>,
}

impl Wii {
    pub fn nuevo(datos: Datos) -> Wii {
        Wii { datos, extension: Extension::Ninguna, conectada: false, previo: Previo::default(), luces: 0x10, motor: false, bateria: None }
    }

    /// Toda orden lleva en su primer byte de datos el estado del motor.
    fn orden(&self, t: &mut dyn Transporte, id: u8, datos: &[u8]) -> Result<(), Fallo> {
        let mut r = alloc::vec![id];
        r.extend_from_slice(datos);
        if let Some(b) = r.get_mut(1) {
            *b = (*b & !1) | u8::from(self.motor);
        }
        t.poner(TipoInforme::Salida, id, &r)
    }

    fn escribir(&self, t: &mut dyn Transporte, direccion: u32, valor: u8) -> Result<(), Fallo> {
        let [_, a, b, c] = direccion.to_be_bytes();
        let mut d = [0u8; 21];
        d[..6].copy_from_slice(&[REGISTROS, a, b, c, 1, valor]);
        self.orden(t, SALIDA_ESCRIBIR, &d)
    }

    fn modo(&self, t: &mut dyn Transporte) -> Result<(), Fallo> {
        // 0x04: que mande siempre, no solo al cambiar.
        self.orden(t, SALIDA_MODO, &[0x04, MODO])
    }

    fn cambiar(&mut self, extension: Extension, salida: &mut Salida, cambios: &mut Cambios) {
        if extension != self.extension {
            self.previo.soltar(0, salida);
            self.extension = extension;
            cambios.aparatos = true;
        }
    }

    fn botones(&mut self, d: &[u8], salida: &mut Salida) {
        if self.extension == Extension::Pro || d.len() < 3 {
            return;
        }
        let b = u32::from(d[1]) | u32::from(d[2]) << 8;
        self.previo.botones(0, b, &BOTONES, salida);
        if !matches!(self.extension, Extension::Classic) {
            self.previo.cruz(0, d[1] & 0x08 != 0, d[1] & 0x04 != 0, d[1] & 0x01 != 0, d[1] & 0x02 != 0, salida);
        }
    }

    fn palanca(&mut self, e: u16, v: i32, centro: i32, recorrido: i32, invertir: bool, salida: &mut Salida) {
        let n = ((v - centro).saturating_mul(TOPE) / recorrido).clamp(-TOPE, TOPE);
        self.previo.eje(0, e, if invertir { -n } else { n }, salida);
    }

    /// Los botones y la cruz comunes a Classic y Pro: dos bytes, a cero lo
    /// pulsado.
    fn clasicos(&mut self, a: u8, b: u8, mas: u32, salida: &mut Salida) {
        let v = u32::from(!a) | u32::from(!b) << 8;
        let mut tabla = [(0, 0); 11];
        tabla.copy_from_slice(&BOTONES_CLASSIC);
        self.previo.botones(0, v | mas, &tabla, salida);
        self.previo.cruz(0, v & 0x100 != 0, v & 0x40 != 0, v & 0x200 != 0, v & 0x80 != 0, salida);
    }

    fn datos_de_extension(&mut self, e: &[u8], salida: &mut Salida) {
        if e.len() < 11 {
            return;
        }
        match self.extension {
            Extension::Nunchuk => {
                self.palanca(eje::X, i32::from(e[0]), 128, 100, false, salida);
                self.palanca(eje::Y, i32::from(e[1]), 128, 100, true, salida);
                self.previo.boton(0, boton::L2, e[5] & 0x01 == 0, salida);
                self.previo.boton(0, boton::L1, e[5] & 0x02 == 0, salida);
            }
            Extension::Classic => {
                let lx = i32::from(e[0] & 0x3f);
                let ly = i32::from(e[1] & 0x3f);
                let rx = i32::from(e[2] >> 7 | (e[1] >> 5) & 0x06 | (e[0] >> 3) & 0x18);
                let ry = i32::from(e[2] & 0x1f);
                self.palanca(eje::X, lx, 32, 28, false, salida);
                self.palanca(eje::Y, ly, 32, 28, true, salida);
                self.palanca(eje::RX, rx, 16, 13, false, salida);
                self.palanca(eje::RY, ry, 16, 13, true, salida);
                self.clasicos(e[4], e[5], 0, salida);
            }
            Extension::Pro => {
                let le = |p: usize| i32::from(u16::from_le_bytes([e[p], e[p + 1]]));
                self.palanca(eje::X, le(0), 2048, 1200, false, salida);
                self.palanca(eje::RX, le(2), 2048, 1200, false, salida);
                self.palanca(eje::Y, le(4), 2048, 1200, true, salida);
                self.palanca(eje::RY, le(6), 2048, 1200, true, salida);
                let c = !e[10];
                self.previo.boton(0, boton::R3, c & 0x01 != 0, salida);
                self.previo.boton(0, boton::L3, c & 0x02 != 0, salida);
                self.clasicos(e[8], e[9], 0, salida);
            }
            Extension::Ninguna => {}
        }
    }
}

impl Protocolo for Wii {
    fn preparar(&mut self, t: &mut dyn Transporte, _diario: &mut Diario) -> Result<(), Fallo> {
        self.conectada = false;
        self.orden(t, SALIDA_LUCES, &[self.luces])?;
        // La respuesta dice si hay extensión y arranca lo demás.
        self.orden(t, SALIDA_ESTADO, &[0])
    }

    fn aparatos(&self) -> Vec<InfoAparato> {
        let mut botones: Vec<u16> = BOTONES.iter().map(|b| b.1).collect();
        let mut ejes = ejes_de_mando(TOPE, 3000, 0);
        match self.extension {
            Extension::Ninguna => ejes.retain(|e| matches!(e.eje, eje::CRUZ_X | eje::CRUZ_Y)),
            Extension::Nunchuk => {
                botones.extend([boton::L1, boton::L2]);
                ejes.retain(|e| matches!(e.eje, eje::X | eje::Y | eje::CRUZ_X | eje::CRUZ_Y));
            }
            Extension::Classic | Extension::Pro => {
                botones = BOTONES_CLASSIC.iter().map(|b| b.1).collect();
                if self.extension == Extension::Pro {
                    botones.extend([boton::L3, boton::R3]);
                }
                ejes.retain(|e| !matches!(e.eje, eje::GATILLO_IZQUIERDO | eje::GATILLO_DERECHO));
            }
        }
        if self.extension != Extension::Pro {
            let acel = [eje::ACEL_X, eje::ACEL_Y, eje::ACEL_Z];
            ejes.extend(hid::dispositivo::ejes_de_movimiento().into_iter().filter(|e| acel.contains(&e.eje)));
        }
        let capacidades = Capacidades {
            botones,
            ejes,
            luces: luz::JUGADOR_1 | luz::JUGADOR_2 | luz::JUGADOR_3 | luz::JUGADOR_4,
            motores: 1,
            bateria: true,
            ..Capacidades::default()
        };
        alloc::vec![aparato(&self.datos, 0, clase::MANDO, capacidades)]
    }

    fn informe(&mut self, t: &mut dyn Transporte, d: &[u8], _ahora: Instante, salida: &mut Salida, cambios: &mut Cambios) {
        let fallo = match d.first().copied() {
            Some(ENTRADA_ESTADO) if d.len() >= 7 => {
                self.botones(d, salida);
                let porcentaje = (u32::from(d[6]) * 100 / 208).min(100) as u8;
                if self.bateria != Some(porcentaje) {
                    self.bateria = Some(porcentaje);
                    salida.push((0, Suceso::Bateria { porcentaje: Some(porcentaje), cargando: None }));
                }
                let conectada = d[3] & 0x02 != 0;
                if conectada && !self.conectada {
                    // Deja la extensión sin cifrar; sigue al acusarse.
                    self.conectada = true;
                    self.escribir(t, 0xa400f0, 0x55)
                } else {
                    if !conectada {
                        self.conectada = false;
                        self.cambiar(Extension::Ninguna, salida, cambios);
                    }
                    // Un informe de estado detiene los de datos.
                    self.modo(t)
                }
            }
            Some(ENTRADA_ACUSE) if d.len() >= 5 && d[3] == SALIDA_ESCRIBIR && self.conectada => {
                // La segunda escritura y, tras ella, leer qué es.
                if self.extension == Extension::Ninguna && d[4] == 0 {
                    self.escribir(t, 0xa400fb, 0x00).and_then(|()| {
                        self.orden(t, SALIDA_LEER, &[REGISTROS, 0xa4, 0x00, 0xfe, 0x00, 0x02])
                    })
                } else {
                    Ok(())
                }
            }
            Some(ENTRADA_MEMORIA) if d.len() >= 8 && d[4..6] == [0x00, 0xfe] => {
                if d[3] & 0x0f == 0 {
                    let extension = match (d[6], d[7]) {
                        (0x00, 0x00) => Extension::Nunchuk,
                        (0x01, 0x01) => Extension::Classic,
                        (0x01, 0x20) => Extension::Pro,
                        otra => {
                            cambios.notas.push(format!("extensión no soportada {:02x}{:02x}", otra.0, otra.1));
                            Extension::Ninguna
                        }
                    };
                    self.cambiar(extension, salida, cambios);
                } else {
                    cambios.notas.push(format!("la extensión no se dejó leer (error {})", d[3] & 0x0f));
                }
                self.modo(t)
            }
            Some(MODO) if d.len() >= 22 => {
                self.botones(d, salida);
                if self.extension != Extension::Pro {
                    for (n, e) in [eje::ACEL_X, eje::ACEL_Y, eje::ACEL_Z].into_iter().enumerate() {
                        self.previo.eje(0, e, (i32::from(d[3 + n]) - 128) * 256, salida);
                    }
                }
                self.datos_de_extension(&d[6..], salida);
                Ok(())
            }
            _ => Ok(()),
        };
        if let Err(e) = fallo {
            cambios.notas.push(format!("{}", e));
        }
    }

    fn olvidar(&mut self, salida: &mut Salida) {
        self.previo.soltar(0, salida);
        self.bateria = None;
    }

    fn detalle(&self) -> String {
        String::from(match self.extension {
            Extension::Ninguna => "Wii Remote",
            Extension::Nunchuk => "Wii Remote con Nunchuk",
            Extension::Classic => "Wii Remote con Classic Controller",
            Extension::Pro => "Wii U Pro Controller",
        })
    }

    fn apagar(&mut self, t: &mut dyn Transporte) {
        let _ = self.vibrar(t, 0, &Vibracion::default());
    }

    fn luces(&mut self, t: &mut dyn Transporte, _aparato: u16, luces: u32) -> Result<(), Fallo> {
        let jugadores = crate::JUGADORES.iter().enumerate();
        self.luces = jugadores.filter(|(_, j)| luces & **j != 0).fold(0, |m, (n, _)| m | 0x10 << n);
        self.orden(t, SALIDA_LUCES, &[self.luces])
    }

    fn vibrar(&mut self, t: &mut dyn Transporte, _aparato: u16, v: &Vibracion) -> Result<(), Fallo> {
        self.motor = v.fuerte != 0 || v.debil != 0;
        self.orden(t, SALIDA_LUCES, &[self.luces])
    }
}
