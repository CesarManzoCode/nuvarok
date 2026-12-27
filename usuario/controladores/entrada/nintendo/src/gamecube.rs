//! El adaptador de mandos de GameCube: cuatro puestos en un informe.

use alloc::format;
use alloc::vec::Vec;

use biblioteca::tiempo::Instante;
use controlador::familias::entrada::{Cambios, Capacidades, InfoAparato, Salida, Vibracion, boton, clase, eje};
use controlador::modulo::Diario;
use controlador::{Causa, Fallo};
use hid::dispositivo::{aparato, ejes_de_mando};
use hid::{Datos, Previo, Protocolo, TipoInforme, Transporte};

pub const MAYOR: usize = 37;
const INFORME: u8 = 0x21;
/// Recorrido de una palanca desde su centro.
const TOPE: i32 = 88;

const BOTONES: [(u32, u16); 8] = [
    (0x0001, boton::SUR),
    (0x0002, boton::OESTE),
    (0x0004, boton::ESTE),
    (0x0008, boton::NORTE),
    (0x0100, boton::INICIO),
    (0x0200, boton::R1),
    (0x0400, boton::R2),
    (0x0800, boton::L2),
];

#[derive(Default)]
struct Puesto {
    presente: bool,
    /// Tiene energía para su motor.
    motor: bool,
    previo: Previo,
}

pub struct Adaptador {
    datos: Datos,
    puestos: [Puesto; 4],
    motores: [u8; 4],
}

impl Adaptador {
    pub fn nuevo(datos: Datos) -> Adaptador {
        Adaptador { datos, puestos: Default::default(), motores: [0; 4] }
    }

    fn poner_motores(&self, t: &mut dyn Transporte) -> Result<(), Fallo> {
        let [a, b, c, d] = self.motores;
        t.poner(TipoInforme::Salida, 0x11, &[0x11, a, b, c, d])
    }
}

impl Protocolo for Adaptador {
    fn preparar(&mut self, t: &mut dyn Transporte, _diario: &mut Diario) -> Result<(), Fallo> {
        t.poner(TipoInforme::Salida, 0x13, &[0x13]).map_err(|e| e.en("empezar a sondear los mandos"))
    }

    fn aparatos(&self) -> Vec<InfoAparato> {
        let puestos = self.puestos.iter().enumerate().filter(|p| p.1.presente);
        puestos
            .map(|(n, p)| {
                let capacidades = Capacidades {
                    botones: BOTONES.iter().map(|b| b.1).collect(),
                    ejes: ejes_de_mando(TOPE, 12, 255),
                    motores: u8::from(p.motor),
                    ..Capacidades::default()
                };
                let mut a = aparato(&self.datos, n as u16, clase::MANDO, capacidades);
                a.nombre = format!("mando de GameCube, puesto {}", n + 1);
                a
            })
            .collect()
    }

    fn informe(&mut self, _t: &mut dyn Transporte, d: &[u8], _ahora: Instante, salida: &mut Salida, cambios: &mut Cambios) {
        if d.len() < MAYOR || d[0] != INFORME {
            return;
        }
        for (n, (b, p)) in d[1..MAYOR].chunks_exact(9).zip(&mut self.puestos).enumerate() {
            let id = n as u16;
            // 0x10 con cable, 0x20 inalámbrico; 0x04, motor alimentado.
            let presente = b[0] & 0x30 != 0;
            let motor = b[0] & 0x04 != 0;
            if presente != p.presente || (presente && motor != p.motor) {
                cambios.aparatos = true;
                if !presente {
                    p.previo.soltar(id, salida);
                }
                p.presente = presente;
                p.motor = motor;
            }
            if !presente {
                continue;
            }
            let palabra = u32::from(b[1]) | u32::from(b[2]) << 8;
            p.previo.botones(id, palabra, &BOTONES, salida);
            p.previo.cruz(id, b[1] & 0x80 != 0, b[1] & 0x40 != 0, b[1] & 0x10 != 0, b[1] & 0x20 != 0, salida);
            let centrado = |v: u8| (i32::from(v) - 128).clamp(-TOPE, TOPE);
            p.previo.eje(id, eje::X, centrado(b[3]), salida);
            p.previo.eje(id, eje::Y, -centrado(b[4]), salida);
            p.previo.eje(id, eje::RX, centrado(b[5]), salida);
            p.previo.eje(id, eje::RY, -centrado(b[6]), salida);
            p.previo.eje(id, eje::GATILLO_IZQUIERDO, i32::from(b[7]), salida);
            p.previo.eje(id, eje::GATILLO_DERECHO, i32::from(b[8]), salida);
        }
    }

    fn olvidar(&mut self, salida: &mut Salida) {
        for (n, p) in self.puestos.iter_mut().enumerate() {
            p.previo.soltar(n as u16, salida);
        }
    }

    fn apagar(&mut self, t: &mut dyn Transporte) {
        self.motores = [0; 4];
        let _ = self.poner_motores(t);
    }

    fn vibrar(&mut self, t: &mut dyn Transporte, aparato: u16, v: &Vibracion) -> Result<(), Fallo> {
        let puesto = self.puestos.get(usize::from(aparato)).filter(|p| p.presente);
        if !puesto.is_some_and(|p| p.motor) {
            return Err(Fallo::nuevo(Causa::NoSoportado, "ese puesto no tiene un motor alimentado"));
        }
        if let Some(m) = self.motores.get_mut(usize::from(aparato)) {
            *m = u8::from(v.fuerte != 0 || v.debil != 0);
        }
        self.poner_motores(t)
    }
}
