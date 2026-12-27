//! Steam Controller (con cable y su receptor) y los controles del Steam Deck.
//! Se apaga su «modo lagartija» (teclado y ratón emulados) para leer el mando
//! entero; el panel derecho sigue haciendo de ratón. Formatos en la hoja I-121.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::tiempo::{Duracion, Instante};
use controlador::familias::entrada::{
    Cambios, Capacidades, ControladorEntrada, Entrada, InfoAparato, Salida, Suceso, Vibracion, boton, clase, eje,
};
use controlador::modulo::Diario;
use controlador::{Contexto, Fallo, Regla};
use hid::dispositivo::{aparato, ejes_de_mando, ejes_de_movimiento, le16};
use hid::{Datos, Descriptor, Dispositivo, Previo, Protocolo, TipoInforme, Transporte};

const CON_CABLE: u64 = 1;
const RECEPTOR: u64 = 2;
const DECK: u64 = 3;

const MAYOR: usize = 64;

const BORRAR_ASIGNACIONES: u8 = 0x81;
const PONER_AJUSTES: u8 = 0x87;
const AJUSTES_DE_FABRICA: u8 = 0x8e;
const PULSO: u8 = 0x8f;
const VIBRAR: u8 = 0xeb;

const AJUSTE_PANEL_IZQUIERDO: u8 = 7;
const AJUSTE_PANEL_DERECHO: u8 = 8;
const AJUSTE_LAGARTIJA: u8 = 9;
const AJUSTE_MOVIMIENTO: u8 = 48;
const AJUSTE_VIGILANTE: u8 = 71;
const PANEL_SIN_USO: u16 = 7;
/// Aceleración y giro en crudo.
const MOVIMIENTO_CRUDO: u16 = 0x08 | 0x10;

const ESTADO: u8 = 1;
const RADIO: u8 = 3;
const SITUACION: u8 = 4;
const ESTADO_DECK: u8 = 9;

/// El mando puede volver a su modo si nadie le habla: se le repite.
const RECORDAR: Duracion = Duracion::desde_ms(3000);
/// Cada tramo de vibración del Steam Controller.
const TRAMO: Duracion = Duracion::desde_ms(200);
const PERIODO_US: u32 = 20_000;
const TOPE: i32 = 32767;
/// Unidades de panel por unidad de movimiento del ratón.
const DIVISOR: i32 = 64;

/// (byte del informe, bit, código). Iguales en los dos mandos.
const COMUNES: [(usize, u8, u16); 13] = [
    (8, 0, boton::R2),
    (8, 1, boton::L2),
    (8, 2, boton::R1),
    (8, 3, boton::L1),
    (8, 4, boton::NORTE),
    (8, 5, boton::ESTE),
    (8, 6, boton::OESTE),
    (8, 7, boton::SUR),
    (9, 4, boton::SELECCION),
    (9, 5, boton::GUIA),
    (9, 6, boton::INICIO),
    (10, 6, boton::L3),
    // Pulsación del panel derecho.
    (10, 2, boton::GENERICO),
];

/// Palancas traseras y pulsación del panel izquierdo.
const DEL_MANDO: [(usize, u8, u16); 2] = [(9, 7, boton::GENERICO + 1), (10, 0, boton::GENERICO + 2)];

const DEL_DECK: [(usize, u8, u16); 7] = [
    (11, 2, boton::R3),
    (10, 1, boton::GENERICO + 3),
    (9, 7, boton::GENERICO + 1),
    (10, 0, boton::GENERICO + 2),
    (13, 1, boton::GENERICO + 4),
    (13, 2, boton::GENERICO + 5),
    // Botón de acceso rápido.
    (14, 2, boton::GENERICO + 6),
];

controlador::modulo! {
    nombre: "ctl-entrada-steam",
    familia: Entrada,
    reglas: &[
        Regla::usb(0x28de, 0x1102).interfaz_usb(3, 0, 0).dato(CON_CABLE),
        Regla::usb(0x28de, 0x1142).interfaz_usb(3, 0, 0).dato(RECEPTOR),
        Regla::usb(0x28de, 0x1205).interfaz_usb(3, 0, 0).dato(DECK),
    ],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorEntrada>, Fallo> {
    let Contexto { aparato, avisos, diario, dato, .. } = contexto;
    let usb = hid::usb::Usb::abrir(aparato.usb()?, avisos)?;
    // Los mandos anuncian varias interfaces; solo la del mando tiene informes
    // de característica (las otras son el ratón y el teclado emulados).
    let descriptor = Descriptor::analizar(&usb.descriptor_de_informes()?)?;
    if descriptor.mayor(TipoInforme::Caracteristica) == 0 {
        return Err(Fallo::no_soportado("la interfaz de ratón o teclado emulados del mando"));
    }
    let datos = usb.datos();
    Dispositivo::arrancar(Box::new(usb), Steam::nuevo(datos, dato), MAYOR, diario)
}

struct Steam {
    datos: Datos,
    cual: u64,
    conectado: bool,
    previo: Previo,
    raton: Previo,
    /// Lo último que dijo la palanca izquierda del Steam Controller.
    palanca: (i32, i32),
    /// Dónde estaba el dedo en el panel derecho.
    dedo: Option<(i32, i32)>,
    resto: (i32, i32),
    recordar: Option<Instante>,
    fuerza: (u16, u16),
    seguir: Option<Instante>,
    bateria: Option<u8>,
}

impl Steam {
    fn nuevo(datos: Datos, cual: u64) -> Steam {
        Steam {
            datos,
            cual,
            // El receptor no tiene mando hasta que uno le hable.
            conectado: cual != RECEPTOR,
            previo: Previo::default(),
            raton: Previo::default(),
            palanca: (0, 0),
            dedo: None,
            resto: (0, 0),
            recordar: None,
            fuerza: (0, 0),
            seguir: None,
            bateria: None,
        }
    }

    fn orden(&self, t: &mut dyn Transporte, bytes: &[u8]) -> Result<(), Fallo> {
        let mut r = [0u8; MAYOR];
        for (d, o) in r.iter_mut().zip(bytes) {
            *d = *o;
        }
        t.poner(TipoInforme::Caracteristica, 0, &r)
    }

    fn ajustes(&self, t: &mut dyn Transporte, pares: &[(u8, u16)]) -> Result<(), Fallo> {
        let mut r = alloc::vec![PONER_AJUSTES, (pares.len() * 3) as u8];
        for &(ajuste, valor) in pares {
            r.push(ajuste);
            r.extend_from_slice(&valor.to_le_bytes());
        }
        self.orden(t, &r)
    }

    fn tomar(&mut self, t: &mut dyn Transporte) -> Result<(), Fallo> {
        self.recordar = Some(Instante::ahora().mas(RECORDAR));
        self.orden(t, &[BORRAR_ASIGNACIONES])?;
        self.ajustes(
            t,
            &[
                (AJUSTE_LAGARTIJA, 0),
                (AJUSTE_VIGILANTE, 0),
                (AJUSTE_PANEL_IZQUIERDO, PANEL_SIN_USO),
                (AJUSTE_PANEL_DERECHO, PANEL_SIN_USO),
                (AJUSTE_MOVIMIENTO, MOVIMIENTO_CRUDO),
            ],
        )
    }

    fn soltar(&mut self, salida: &mut Salida) {
        self.previo.soltar(0, salida);
        self.raton.soltar(1, salida);
        self.dedo = None;
    }

    fn panel_como_raton(&mut self, tocado: bool, x: i32, y: i32, salida: &mut Salida) {
        if !tocado {
            self.dedo = None;
            return;
        }
        if let Some((ax, ay)) = self.dedo {
            // El panel cuenta hacia arriba.
            let (sx, sy) = (self.resto.0 + x - ax, self.resto.1 + ay - y);
            let (dx, dy) = (sx / DIVISOR, sy / DIVISOR);
            self.resto = (sx % DIVISOR, sy % DIVISOR);
            if dx != 0 || dy != 0 {
                salida.push((1, Suceso::Movimiento { dx, dy }));
            }
        }
        self.dedo = Some((x, y));
    }

    fn estado(&mut self, d: &[u8], salida: &mut Salida) {
        let deck = d[2] == ESTADO_DECK;
        let pulsado = |byte: usize, bit: u8| d[byte] & (1 << bit) != 0;
        let propios: &[(usize, u8, u16)] = if deck { &DEL_DECK } else { &DEL_MANDO };
        for &(byte, bit, codigo) in COMUNES.iter().chain(propios) {
            self.previo.boton(0, codigo, pulsado(byte, bit), salida);
        }
        // La cruz (en el Steam Controller, los cuadrantes del panel izquierdo).
        self.previo.cruz(0, pulsado(9, 0), pulsado(9, 3), pulsado(9, 2), pulsado(9, 1), salida);
        let v = |p: usize| i32::from(le16(d, p));
        let (derecha_x, derecha_y) = (v(20), v(22));
        let ejes: [(u16, i32); 12] = if deck {
            [
                (eje::X, v(48)),
                (eje::Y, -v(50)),
                (eje::RX, v(52)),
                (eje::RY, -v(54)),
                (eje::GATILLO_IZQUIERDO, v(44)),
                (eje::GATILLO_DERECHO, v(46)),
                (eje::ACEL_X, v(24)),
                (eje::ACEL_Y, v(28)),
                (eje::ACEL_Z, -v(26)),
                (eje::GIRO_X, v(30)),
                (eje::GIRO_Y, v(34)),
                (eje::GIRO_Z, -v(32)),
            ]
        } else {
            // La palanca y el panel izquierdo comparten sitio: el bit 3 dice
            // si es del panel y el 7, que van los dos a la vez.
            let panel = pulsado(10, 3);
            if !panel {
                self.palanca = (v(16), -v(18));
            } else if !pulsado(10, 7) {
                self.palanca = (0, 0);
            }
            // Con los dos a la vez, la palanca conserva lo último que dijo.
            let (x, y) = self.palanca;
            let gatillo = |p: usize| i32::from(d[p]) * TOPE / 255;
            [
                (eje::X, x),
                (eje::Y, y),
                (eje::RX, derecha_x),
                (eje::RY, -derecha_y),
                (eje::GATILLO_IZQUIERDO, gatillo(11)),
                (eje::GATILLO_DERECHO, gatillo(12)),
                (eje::ACEL_X, v(28)),
                (eje::ACEL_Y, v(32)),
                (eje::ACEL_Z, -v(30)),
                (eje::GIRO_X, v(34)),
                (eje::GIRO_Y, v(38)),
                (eje::GIRO_Z, v(36)),
            ]
        };
        for (e, valor) in ejes {
            self.previo.eje(0, e, valor.clamp(-TOPE, TOPE), salida);
        }
        self.panel_como_raton(pulsado(10, 4), derecha_x, derecha_y, salida);
        self.raton.boton(1, boton::IZQUIERDO, pulsado(10, 2), salida);
    }

    fn pulsos(&self, t: &mut dyn Transporte) -> Result<(), Fallo> {
        // Sin motores: trenes de pulsos en los paneles, tanto más largos cuanto
        // más fuerza. El informe nombra los lados al revés.
        for (panel, fuerza) in [(1u8, self.fuerza.0), (0u8, self.fuerza.1)] {
            if fuerza == 0 {
                continue;
            }
            let encendido = (u32::from(fuerza) * (PERIODO_US / 2) / 65535) as u16;
            let apagado = (PERIODO_US as u16).saturating_sub(encendido);
            let cuantos = (TRAMO.como_ms() as u32 * 1000 / PERIODO_US) as u16;
            let [a, b] = encendido.to_le_bytes();
            let [c, e] = apagado.to_le_bytes();
            let [f, g] = cuantos.to_le_bytes();
            self.orden(t, &[PULSO, 8, panel, a, b, c, e, f, g, 0])?;
        }
        Ok(())
    }
}

impl Protocolo for Steam {
    fn preparar(&mut self, t: &mut dyn Transporte, _diario: &mut Diario) -> Result<(), Fallo> {
        if self.conectado { self.tomar(t).map_err(|e| e.en("apagar el modo de teclado y ratón")) } else { Ok(()) }
    }

    fn aparatos(&self) -> Vec<InfoAparato> {
        if !self.conectado {
            return Vec::new();
        }
        let deck = self.cual == DECK;
        let propios: &[(usize, u8, u16)] = if deck { &DEL_DECK } else { &DEL_MANDO };
        let mut ejes = ejes_de_mando(TOPE, 3000, TOPE);
        ejes.extend(ejes_de_movimiento());
        let mando = Capacidades {
            botones: COMUNES.iter().chain(propios).map(|b| b.2).collect(),
            ejes,
            motores: 2,
            bateria: self.cual == RECEPTOR,
            ..Capacidades::default()
        };
        let raton = Capacidades { botones: alloc::vec![boton::IZQUIERDO], ..Capacidades::default() };
        let mut pad = aparato(&self.datos, 1, clase::RATON, raton);
        pad.nombre.push_str(" (panel derecho)");
        alloc::vec![aparato(&self.datos, 0, clase::MANDO, mando), pad]
    }

    fn informe(&mut self, t: &mut dyn Transporte, d: &[u8], _ahora: Instante, salida: &mut Salida, cambios: &mut Cambios) {
        if d.len() < MAYOR || d[0] != 1 || d[1] != 0 {
            return;
        }
        let mut llega = None;
        match d[2] {
            ESTADO | ESTADO_DECK => {
                llega = Some(true);
            }
            RADIO => {
                llega = match d[4] {
                    1 => Some(false),
                    2 => Some(true),
                    _ => None,
                }
            }
            SITUACION if self.cual == RECEPTOR => {
                llega = Some(true);
                let porcentaje = d[14].min(100);
                if self.bateria != Some(porcentaje) {
                    self.bateria = Some(porcentaje);
                    salida.push((0, Suceso::Bateria { porcentaje: Some(porcentaje), cargando: None }));
                }
            }
            _ => {}
        }
        if let Some(conectado) = llega
            && conectado != self.conectado
        {
            self.conectado = conectado;
            cambios.aparatos = true;
            if conectado {
                if let Err(e) = self.tomar(t) {
                    cambios.notas.push(format!("mando conectado: {}", e));
                }
            } else {
                self.soltar(salida);
                self.recordar = None;
                self.bateria = None;
            }
        }
        if self.conectado && matches!(d[2], ESTADO | ESTADO_DECK) {
            self.estado(d, salida);
        }
    }

    fn proximo_plazo(&self) -> Option<Instante> {
        [self.recordar, self.seguir].into_iter().flatten().min()
    }

    fn vencer(&mut self, t: &mut dyn Transporte, ahora: Instante, _salida: &mut Salida, cambios: &mut Cambios) {
        if self.recordar.is_some_and(|p| ahora >= p)
            && let Err(e) = self.tomar(t)
        {
            cambios.notas.push(format!("recordar el modo al mando: {}", e));
        }
        if self.seguir.is_some_and(|p| ahora >= p) {
            self.seguir = Some(ahora.mas(TRAMO));
            if let Err(e) = self.pulsos(t) {
                cambios.notas.push(format!("vibración: {}", e));
                self.seguir = None;
            }
        }
    }

    fn olvidar(&mut self, salida: &mut Salida) {
        self.soltar(salida);
        self.bateria = None;
    }

    fn detalle(&self) -> String {
        String::from(match (self.cual, self.conectado) {
            (DECK, _) => "Steam Deck",
            (RECEPTOR, false) => "receptor de Steam Controller, sin mando",
            (RECEPTOR, true) => "Steam Controller por su receptor",
            _ => "Steam Controller con cable",
        })
    }

    fn apagar(&mut self, t: &mut dyn Transporte) {
        self.recordar = None;
        self.seguir = None;
        if self.conectado {
            // Que vuelva a hacer de teclado y ratón.
            let _ = self.orden(t, &[AJUSTES_DE_FABRICA]);
        }
    }

    fn vibrar(&mut self, t: &mut dyn Transporte, _aparato: u16, v: &Vibracion) -> Result<(), Fallo> {
        self.fuerza = (v.fuerte, v.debil);
        if self.cual == DECK {
            let [a, b] = v.fuerte.to_le_bytes();
            let [c, d] = v.debil.to_le_bytes();
            return self.orden(t, &[VIBRAR, 9, 0, 0, 0, a, b, c, d, 2, 0]);
        }
        self.seguir = (self.fuerza != (0, 0)).then(|| Instante::ahora().mas(TRAMO));
        self.pulsos(t)
    }
}
