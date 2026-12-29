//! Reparto de tiempos con el Bluetooth del mismo chip. El firmware del wifi
//! lleva los turnos (TDMA) y la tabla de prioridades del árbitro; aquí se le
//! dice cómo son las antenas, qué hace el wifi y qué turnos tocan según lo que
//! el Bluetooth anuncia en el marcador compartido: audio, entrada, archivos,
//! llamada o solo conexión. El formato de cada orden depende de la versión del
//! firmware; con una que no está cotejada queda solo el árbitro de hardware.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::espera;
use controlador::fallo::Fallo;
use realtek_wifi::Regs;

use crate::chip::{Chip, Parametros};
use crate::ordenes::{CATEGORIA_EXTERNA, Orden, Ordenes};
use crate::transporte::Bus;

/// El marcador: el wifi escribe el suyo y al leer da el del Bluetooth.
const MARCADOR: u32 = 0x00ac;

// Lo que anuncia el Bluetooth.
const BT_ENCENDIDO: u32 = 1 << 1;
const BT_A2DP: u32 = 1 << 4;
const BT_CONECTADO: u32 = 1 << 16;
const BT_ENTRADA: u32 = 1 << 23;
const BT_RED: u32 = 1 << 28;
const BT_LLAMADA: u32 = 1 << 29;

// Lo que anuncia el wifi.
const WL_ACTIVO: u32 = 1 << 0;
const WL_ENCENDIDO: u32 = 1 << 1;
const WL_RECORRE: u32 = 1 << 2;
const WL_CANALES_ALTOS: u32 = 1 << 6;
const WL_OCUPADO: u32 = 1 << 7;
const WL_TURNOS: u32 = 1 << 9;

const CLASE: u32 = 0x10;
const PONER_RANURAS: u32 = 1;
const PONER_TURNOS: u32 = 3;
const PONER_DATOS: u32 = 5;

const DATOS_ARRANQUE: u8 = 0;
const DATOS_PAPEL: u8 = 1;
const DATOS_CONTROL: u8 = 6;

const fn version(a: u32, b: u32, c: u32, d: u32) -> u32 {
    a << 24 | b << 16 | c << 8 | d
}

/// Las formas de las órdenes que entiende un firmware.
#[derive(Clone, Copy)]
struct Formato {
    turnos: u8,
    ranuras: u8,
    papel: u8,
    control: u8,
    arranque: u8,
    /// El número con que se manda el control.
    indice_control: u8,
}

fn formato(chip: Chip, v: u32) -> Option<Formato> {
    let f = |turnos, ranuras, papel, control, arranque, indice_control| {
        Some(Formato { turnos, ranuras, papel, control, arranque, indice_control })
    };
    let entre = |desde: u32, hasta: u32| v >= desde && v < hasta;
    let be = version(0, 35, 63, 0);
    match chip {
        Chip::R8852a if entre(version(0, 13, 0, 0), version(0, 13, 37, 0)) => f(1, 1, 0, 0, 0, DATOS_CONTROL),
        Chip::R8852b | Chip::R8851b if entre(version(0, 29, 29, 0), version(0, 29, 122, 0)) => {
            f(3, 1, 2, 1, 0, DATOS_CONTROL)
        }
        // El 8851B no cambia de formato hasta la 0.29.133.
        Chip::R8851b if entre(version(0, 29, 122, 0), version(0, 29, 133, 0)) => f(3, 1, 2, 1, 0, DATOS_CONTROL),
        Chip::R8852b if entre(version(0, 29, 122, 0), version(0, 29, 133, 0)) => f(7, 7, 7, 7, 7, 2),
        Chip::R8852bt if entre(version(0, 29, 90, 0), version(0, 29, 133, 0)) => f(7, 7, 7, 7, 7, 2),
        Chip::R8852c if entre(version(0, 27, 97, 0), version(0, 28, 0, 0)) => f(4, 2, 101, 1, 0, DATOS_CONTROL),
        Chip::R8922a if entre(be, version(0, 35, 111, 0)) => f(7, 7, 8, 7, 7, 2),
        Chip::R8922a | Chip::R8922d if entre(version(0, 35, 111, 0), version(0, 35, 119, 3)) => f(8, 7, 10, 9, 11, 2),
        Chip::R8922a | Chip::R8922d if entre(version(0, 35, 119, 3), version(0, 36, 0, 0)) => f(8, 7, 11, 9, 11, 2),
        _ => None,
    }
}

/// Cómo están las antenas, según el tipo de placa de la memoria de fábrica.
#[derive(Clone, Copy, Default)]
struct Antenas {
    placa: u8,
    propia: bool,
    cuantas: u8,
    aislamiento: u8,
    sola: u8,
    diversidad: u8,
    del_bt: u8,
    flujos: u8,
    /// 1 si el Bluetooth entra por la electrónica de una cadena del wifi.
    lugar_bt: u8,
    conmutador: u8,
    remedio: u8,
    /// Solo el 8922D: el segundo Bluetooth, las cadenas y qué va en cada antena.
    lugar_bt1: u8,
    conmutador_bt1: u8,
    caminos: u8,
    funciones: [u8; 5],
    mapa: [u8; 8],
}

const EN_CADENA: u8 = 1;

fn antenas(chip: Chip, placa: u8, corte: u8, fabrica_bt: [u8; 2]) -> Antenas {
    let impar = placa % 2 == 1;
    let mut a = Antenas { placa, cuantas: 2, ..Antenas::default() };
    match chip {
        Chip::R8852a | Chip::R8852b | Chip::R8852c => {
            a.aislamiento = 10;
            a.propia = placa != 0 && !impar;
            a.cuantas = if a.propia { 3 } else { 2 };
            a.lugar_bt = u8::from(!a.propia);
        }
        Chip::R8851b => {
            a.aislamiento = 10;
            if placa == 0 {
                a.cuantas = 0;
                return a;
            }
            a.cuantas = if placa % 3 == 1 { 1 } else { 2 };
            a.propia = a.cuantas == 2;
            a.flujos = 1;
            a.lugar_bt = u8::from(!a.propia);
            a.remedio = u8::from(!a.propia);
            // Conmutador externo cuando tiene antena suya.
            a.conmutador = u8::from(a.propia);
            a.diversidad = u8::from(a.propia && placa % 3 == 2);
        }
        Chip::R8852bt => {
            a.aislamiento = 10;
            a.del_bt = 1;
            a.lugar_bt = EN_CADENA;
            if placa != 0 {
                a.cuantas = if impar { 2 } else { 3 };
                a.propia = !impar;
                a.lugar_bt = u8::from(impar);
                a.flujos = 2;
                // Barrido inicial en el turno del wifi y, compartida, el
                // retraso de las llamadas.
                a.remedio = 1 << 4 | if impar { 1 << 3 } else { 0 };
            }
        }
        Chip::R8922a => {
            a.del_bt = 1;
            a.flujos = 2;
            a.remedio = if corte <= 1 { 1 << 2 } else { 0 };
            a.propia = placa != 0 && corte != 0 && !impar;
            a.cuantas = if a.propia { 3 } else { 2 };
            a.lugar_bt = u8::from(!a.propia);
            a.conmutador = u8::from(!a.propia);
            a.caminos = 0x44;
            if a.propia {
                a.funciones[2] = 1;
            } else {
                a.funciones[1] = 1;
                a.mapa[4] = 1;
            }
        }
        Chip::R8922d => {
            let [b2, b3] = fabrica_bt;
            let (funcion, numero) = (b2 & 0x1f, b3 >> 5);
            let (junto, compartida) = ((b3 >> 1) & 7 != 0, b3 & 1 != 0);
            a.cuantas = if numero == 0 { 2 } else { numero.min(5) };
            a.flujos = 0x22;
            a.del_bt = 1;
            a.caminos = 0x44;
            a.lugar_bt = EN_CADENA;
            a.conmutador = 1;
            let propio = |a: &mut Antenas| {
                a.propia = true;
                a.lugar_bt = 0;
                a.conmutador = 0;
            };
            // El mapa: por cadena, qué Bluetooth entra por ella.
            match a.cuantas {
                1 => {
                    a.del_bt = 0;
                    a.funciones[0] = 1;
                    a.mapa[0] = 1;
                }
                2 => {
                    if junto {
                        a.funciones[0] = if funcion == 3 { 2 } else { 0 };
                        a.funciones[1] = 1;
                    }
                    if compartida {
                        a.mapa[4] = 1;
                    } else {
                        propio(&mut a);
                    }
                    if a.funciones[0] == 2 {
                        a.mapa[1] = 1;
                        if b2 & 1 << 5 == 0 {
                            a.lugar_bt1 = EN_CADENA;
                            a.conmutador_bt1 = 1;
                        } else {
                            a.conmutador_bt1 = match b2 >> 6 {
                                0 => 5,
                                1 => 11,
                                2 => 15,
                                _ => 20,
                            };
                        }
                    }
                }
                3 => {
                    if compartida {
                        a.funciones[1] = 1;
                        a.funciones[2] = funcion & !1;
                        a.mapa[4] = 1;
                    } else {
                        a.funciones[2] = funcion;
                        propio(&mut a);
                    }
                }
                4 => {
                    a.funciones[2] = 1;
                    a.funciones[3] = funcion & !1;
                    propio(&mut a);
                }
                _ => {
                    a.funciones[2] = 1;
                    a.funciones[3] = 2;
                    a.funciones[4] = 4;
                    propio(&mut a);
                }
            }
        }
    }
    a
}

/// Lo que dice el marcador que hace el Bluetooth.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Uso {
    Apagado,
    Sin,
    Conexion,
    Audio,
    Entrada,
    AudioYEntrada,
    Archivos,
    Llamada,
}

fn uso(marcador: u32) -> Uso {
    if marcador == u32::MAX || marcador & BT_ENCENDIDO == 0 {
        return Uso::Apagado;
    }
    let tiene = |b: u32| marcador & b != 0;
    if tiene(BT_LLAMADA) {
        Uso::Llamada
    } else if tiene(BT_A2DP) && tiene(BT_ENTRADA) {
        Uso::AudioYEntrada
    } else if tiene(BT_A2DP) {
        Uso::Audio
    } else if tiene(BT_RED) {
        Uso::Archivos
    } else if tiene(BT_ENTRADA) {
        Uso::Entrada
    } else if tiene(BT_CONECTADO) {
        Uso::Conexion
    } else {
        Uso::Sin
    }
}

/// Qué hace el wifi.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Actividad {
    Ociosa,
    /// Con tráfico; `subida` si manda más de lo que recibe.
    Ocupada { subida: bool },
    Recorre,
    Asocia,
}

/// La red propia, para el firmware.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Red {
    pub punto: bool,
    pub conectada: bool,
    pub clientes: u8,
    /// 0: 2,4 GHz; 1: 5; 2: 6.
    pub banda: u8,
    /// 0: 20 MHz, 1: 40, 2: 80, 3: 160.
    pub ancho: u8,
    pub canal: u8,
}

/// Las tablas de prioridades del árbitro.
const T_TODO: u32 = 0xffff_ffff;
const T_WL: u32 = 0xaaaa_aaaa;
const T_BT: u32 = 0xe555_5555;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Ranura {
    numero: u8,
    dur: u16,
    tabla: u32,
    /// Sin admitir al Bluetooth de poca prioridad.
    aislada: bool,
}

const R_OFF: u8 = 0;
const R_W1: u8 = 2;
const R_B1: u8 = 5;
const RANURAS: usize = 18;

/// Las ranuras de partida: duración, tabla y si va aislada.
const PARTIDA: [(u16, u32, bool); RANURAS] = [
    (100, 0x5555_5555, false),
    (5, 0xea5a_5a5a, true),
    (70, 0xea5a_5a5a, true),
    (15, 0xea5a_5a5a, true),
    (15, 0xea5a_5a5a, true),
    (250, 0xe555_5555, false),
    (7, 0xea5a_5a5a, false),
    (5, 0xe555_5555, false),
    (50, 0xe555_5555, false),
    (20, 0xea5a_5a5a, true),
    (500, 0x5555_5555, false),
    (5, 0xea5a_5a5a, false),
    (5, 0xffff_ffff, true),
    (5, 0xe555_5555, false),
    (5, 0x5555_5555, false),
    (250, 0xea5a_5a5a, false),
    (50, 0xffff_ffff, true),
    (50, 0xffff_dfff, true),
];

/// El tipo de turnos: sin ellos, fijos o automáticos, y si el wifi se protege
/// con tramas nulas.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Turnos {
    tipo: u8,
    nulas: bool,
}

const SIN_TURNOS: Turnos = Turnos { tipo: 0, nulas: false };
const FIJOS: Turnos = Turnos { tipo: 1, nulas: false };
const FIJOS_CON_NULAS: Turnos = Turnos { tipo: 1, nulas: true };
const AUTOMATICOS: Turnos = Turnos { tipo: 2, nulas: false };
const AUTOMATICOS_CON_NULAS: Turnos = Turnos { tipo: 2, nulas: true };

impl Turnos {
    fn bytes(self) -> [u8; 8] {
        let n = u8::from(self.nulas);
        // Tipo, control de recepción, pausa de envío, atadura, fugas (5).
        [self.tipo, n, n, 0, n * 5, 0, 0, 0]
    }
}

#[derive(Clone, PartialEq, Eq)]
struct Politica {
    turnos: Turnos,
    ranuras: Vec<Ranura>,
}

fn sin_turnos(tabla: u32, aislada: bool) -> Politica {
    Politica { turnos: SIN_TURNOS, ranuras: alloc::vec![Ranura { numero: R_OFF, dur: 100, tabla, aislada }] }
}

fn alternando(turnos: Turnos, w1: (u16, u32), b1: (u16, u32), b1_aislada: bool) -> Politica {
    Politica {
        turnos,
        ranuras: alloc::vec![
            Ranura { numero: R_W1, dur: w1.0, tabla: w1.1, aislada: true },
            Ranura { numero: R_B1, dur: b1.0, tabla: b1.1, aislada: b1_aislada },
        ],
    }
}

/// La política de cada situación.
fn politica(chip: Chip, propia: bool, red: Option<&Red>, actividad: Actividad, uso: Uso) -> Politica {
    // Sin Bluetooth encendido el wifi va por delante; en 5 y 6 GHz no chocan.
    if uso == Uso::Apagado {
        return sin_turnos(T_WL, false);
    }
    if red.is_some_and(|r| r.banda != 0) {
        return sin_turnos(T_TODO, true);
    }
    let asocia = actividad == Actividad::Asocia;
    let subida = matches!(actividad, Actividad::Ocupada { subida: true });
    let entrada = matches!(uso, Uso::Entrada | Uso::AudioYEntrada);
    // Las tablas de cada turno, con antena compartida o propia.
    let w1 = if !propia {
        if asocia { T_WL } else { 0xea5a_5a5a }
    } else if subida && entrada {
        0xfafa_dafa
    } else {
        0xfafa_fafa
    };
    let b1 = if propia { 0xffff_ddff } else { T_BT };

    let turnos_de_audio = |t: Turnos| alternando(t, (20, w1), (250, b1), false);
    match uso {
        Uso::Apagado => sin_turnos(T_WL, false),
        Uso::Sin | Uso::Conexion => {
            if propia {
                return sin_turnos(T_TODO, true);
            }
            match actividad {
                Actividad::Ociosa => sin_turnos(0xea5a_5a5a, false),
                Actividad::Asocia => alternando(FIJOS, (70, w1), (10, b1), false),
                _ if uso == Uso::Conexion => alternando(FIJOS, (40, w1), (10, b1), false),
                Actividad::Ocupada { subida: false } => alternando(FIJOS, (40, 0xea6a_5a5a), (10, 0xea6a_5a5a), true),
                _ => alternando(FIJOS, (40, 0xea6a_6a6a), (10, 0xea6a_5a5a), false),
            }
        }
        Uso::Llamada => match (propia, asocia, subida) {
            (false, true, _) => sin_turnos(T_WL, false),
            (false, _, true) => sin_turnos(0xda5a_5a5a, false),
            (false, ..) => sin_turnos(0xea5a_5a5a, false),
            (true, _, true) => sin_turnos(0xffff_dfff, false),
            (true, ..) => sin_turnos(T_TODO, false),
        },
        Uso::Entrada => match (propia, asocia, subida) {
            (false, true, _) => sin_turnos(T_WL, false),
            (false, _, true) => sin_turnos(0xda5a_5a5a, false),
            // La tercera variante de la tabla es la del 8852C.
            (false, ..) => sin_turnos(if chip == Chip::R8852c { 0xfa5a_5a5a } else { 0xea5a_5a5a }, false),
            (true, _, true) => sin_turnos(0xfaff_5aff, false),
            (true, ..) => sin_turnos(0xfaff_faff, false),
        },
        Uso::Audio | Uso::AudioYEntrada => match actividad {
            Actividad::Ocupada { .. } => turnos_de_audio(AUTOMATICOS_CON_NULAS),
            Actividad::Ociosa if uso == Uso::AudioYEntrada => turnos_de_audio(AUTOMATICOS_CON_NULAS),
            _ => turnos_de_audio(AUTOMATICOS),
        },
        Uso::Archivos => match actividad {
            Actividad::Ocupada { .. } => alternando(FIJOS_CON_NULAS, (50, w1), (50, b1), false),
            Actividad::Recorre => alternando(FIJOS, (30, w1), (30, b1), false),
            Actividad::Asocia => alternando(FIJOS, (40, T_WL), (10, b1), false),
            Actividad::Ociosa => alternando(FIJOS_CON_NULAS, (20, w1), (80, b1), false),
        },
    }
}

/// La orden con los turnos y las ranuras, en la forma del firmware.
fn orden_de_turnos(f: Formato, p: &Politica) -> Vec<u8> {
    let turnos = p.turnos.bytes();
    let mut c = Vec::new();
    match f.turnos {
        1 => {
            c.extend_from_slice(&[0, 8]);
            c.extend_from_slice(&turnos);
        }
        3 => {
            c.extend_from_slice(&[0, 12, 3, 0, 0, 0]);
            c.extend_from_slice(&turnos);
        }
        v => {
            c.extend_from_slice(&[0, v, 8]);
            c.extend_from_slice(&turnos);
        }
    }
    if f.ranuras == 1 {
        for r in &p.ranuras {
            c.extend_from_slice(&[1, 10, 1, r.numero]);
            c.extend_from_slice(&r.dur.to_le_bytes());
            c.extend_from_slice(&r.tabla.to_le_bytes());
            c.extend_from_slice(&u16::from(r.aislada).to_le_bytes());
        }
    } else {
        // Una cabecera para todas, con el largo de cada una.
        c.extend_from_slice(&[1, f.ranuras, 9]);
        for r in &p.ranuras {
            c.push(r.numero);
            c.extend_from_slice(&r.dur.to_le_bytes());
            c.extend_from_slice(&u16::from(r.aislada).to_le_bytes());
            c.extend_from_slice(&r.tabla.to_le_bytes());
        }
    }
    c
}

/// La tabla entera de ranuras, que se pone al arrancar.
fn orden_de_ranuras(f: Formato) -> Vec<u8> {
    let mut c = if f.ranuras == 1 {
        alloc::vec![1, RANURAS as u8]
    } else {
        alloc::vec![PONER_RANURAS as u8, f.ranuras, RANURAS as u8]
    };
    for (dur, tabla, aislada) in PARTIDA {
        c.extend_from_slice(&dur.to_le_bytes());
        if f.ranuras == 1 {
            c.extend_from_slice(&tabla.to_le_bytes());
            c.extend_from_slice(&u16::from(aislada).to_le_bytes());
        } else {
            c.extend_from_slice(&u16::from(aislada).to_le_bytes());
            c.extend_from_slice(&tabla.to_le_bytes());
        }
    }
    c
}

/// Cómo es la placa y sus antenas.
fn datos_de_arranque(f: Formato, a: &Antenas, corte: u8) -> Vec<u8> {
    let propia = u8::from(a.propia);
    // Canales de guarda del salto de frecuencia del Bluetooth.
    const GUARDA: u8 = 6;
    match f.arranque {
        0 => alloc::vec![
            DATOS_ARRANQUE,
            12,
            propia,
            a.cuantas,
            a.aislamiento,
            a.sola | a.diversidad << 1 | a.del_bt << 2 | a.flujos << 4,
            a.placa,
            corte,
            a.lugar_bt << 1 | a.conmutador << 2 | a.remedio << 3,
            0,
            GUARDA,
            // La radio ya arrancó.
            1 << 1,
            0,
            0,
        ],
        7 => {
            let mut c = alloc::vec![DATOS_ARRANQUE, 7, 24];
            c.extend_from_slice(&[GUARDA, 0, 1, 0, 0, 0, 0, 0]);
            c.extend_from_slice(&[a.placa, corte, 0, a.lugar_bt, a.conmutador, a.remedio, 0, 0]);
            c.extend_from_slice(&[propia, a.cuantas, a.aislamiento, a.sola, a.diversidad, a.del_bt, a.flujos, 0]);
            c
        }
        v => {
            let mut c = alloc::vec![DATOS_ARRANQUE, v, 40];
            // Orden de bytes, modo normal, radio arrancada, qué hay en cada
            // Bluetooth, árbitro de Realtek y hacia dentro.
            let bt1 = u8::from(a.funciones.contains(&2));
            c.extend_from_slice(&[0, 0, 1, 1, bt1, 0, 0, 0]);
            c.extend_from_slice(&[a.placa, a.remedio, corte, 0, a.lugar_bt, a.conmutador, a.lugar_bt1, a.conmutador_bt1]);
            c.extend_from_slice(&[propia, a.cuantas, a.aislamiento, a.sola, a.flujos, a.caminos, a.del_bt, 0]);
            c.extend_from_slice(&a.funciones);
            c.extend_from_slice(&a.mapa);
            c.extend_from_slice(&[0; 3]);
            c
        }
    }
}

/// El control: ni a mano ni sin Bluetooth.
fn datos_de_control(f: Formato) -> Vec<u8> {
    let i = f.indice_control;
    match f.control {
        7 => alloc::vec![i, 7, 4, 0, 0, 0, 0],
        9 => {
            let mut c = alloc::vec![i, 9, 20];
            c.resize(23, 0);
            c
        }
        _ => alloc::vec![i, 4, 0, 0, 0, 0],
    }
}

const PAPEL_ESTACION: u8 = 1;
const PAPEL_PUNTO: u8 = 2;

/// Qué es la red propia. Solo hay una, en el puerto 0 y el MACID 0.
fn datos_de_papel(f: Formato, red: Option<&Red>) -> Vec<u8> {
    let conectada = red.is_some_and(|r| r.conectada);
    let punto = red.is_some_and(|r| r.punto);
    let papel = if punto { PAPEL_PUNTO } else { PAPEL_ESTACION };
    // El modo del enlace: ninguno, estación o punto.
    let modo = match (conectada, punto) {
        (false, _) => 0,
        (true, false) => 1,
        (true, true) => 2,
    };
    let mapa: u32 = if conectada { 1 << papel } else { 0 };
    let cuantas = u8::from(conectada);
    let (banda, ancho, canal, clientes) =
        red.map_or((0, 0, 0, 0), |r| (r.banda, r.ancho, r.canal, r.clientes));
    let hay = u8::from(conectada);
    match f.papel {
        0 | 2 | 101 => {
            // Cabecera corta: tipo y largo.
            let largo: usize = if f.papel == 0 { 66 } else { 58 };
            let mut c = alloc::vec![0u8; largo];
            let [a, b, ..] = mapa.to_le_bytes();
            poner(&mut c, 0, &[DATOS_PAPEL, (largo - 2) as u8, cuantas, modo, a, b]);
            poner(&mut c, 6, &[hay | banda << 6, ancho << 1, papel, canal]);
            c
        }
        7 => {
            let mut c = alloc::vec![0u8; 103];
            poner(&mut c, 0, &[DATOS_PAPEL, 7, 100, cuantas, modo, 1, 0]);
            poner(&mut c, 7, &[hay, 0, 0, 0, banda, 0, ancho, papel, canal, 0, clientes, 0]);
            poner(&mut c, 79, &mapa.to_le_bytes());
            c
        }
        8 => {
            let mut c = alloc::vec![0u8; 167];
            poner(&mut c, 0, &[DATOS_PAPEL, 8, 164, cuantas, modo, 1, 0]);
            poner(&mut c, 11, &[hay, 0, 0, 0, banda, hay, ancho, papel, canal, 0, clientes, 0]);
            poner(&mut c, 155, &mapa.to_le_bytes());
            c
        }
        v => {
            let mut c = alloc::vec![0u8; 215];
            poner(&mut c, 0, &[DATOS_PAPEL, v, 212]);
            poner(&mut c, 3, &[hay, 0, 0, 0, banda, hay, ancho, papel, canal, 0, clientes, 0, 0]);
            poner(&mut c, 195, &[modo]);
            poner(&mut c, 203, &mapa.to_le_bytes());
            poner(&mut c, 207, &mapa.to_le_bytes());
            c
        }
    }
}

fn poner(c: &mut [u8], desde: usize, que: &[u8]) {
    if let Some(d) = c.get_mut(desde..desde.saturating_add(que.len())) {
        d.copy_from_slice(que);
    }
}

/// Escribe en el marcador lo que hace el wifi.
fn marcar(r: &mut Regs<Bus>, encendido: bool, bits: u32) {
    let antes = (r.l32(MARCADOR) >> 24) & 0x7f;
    // El aviso al firmware del Bluetooth: cambio de potencia o de tráfico.
    let aviso = (antes & !1) | if encendido { 0x81 } else { 0x80 };
    r.e32(MARCADOR, 1 << 31 | (bits & 0x00ff_ffff) | (aviso & 0x7f) << 24);
    espera::pausa_ms(1);
}

/// Lo que lleva el reparto mientras la radio está encendida.
pub struct Bluetooth {
    chip: Chip,
    formato: Option<Formato>,
    antenas: Antenas,
    corte: u8,
    marcado: Option<u32>,
    red: Option<Option<Red>>,
    politica: Option<Politica>,
    /// Lo último que se le vio hacer.
    pub uso: Uso,
}

impl Bluetooth {
    /// `fabrica_bt` son los bytes 0xcd y 0xce de la memoria (8922D).
    pub fn nuevo(chip: Chip, firmware: u32, placa: u8, corte: u8, fabrica_bt: [u8; 2]) -> Bluetooth {
        Bluetooth {
            chip,
            formato: formato(chip, firmware),
            antenas: antenas(chip, placa, corte, fabrica_bt),
            corte,
            marcado: None,
            red: None,
            politica: None,
            uso: Uso::Apagado,
        }
    }

    /// Qué le falta a este firmware, para el diario.
    pub fn aviso(&self, version: &str) -> Option<String> {
        self.formato.is_none().then(|| {
            format!("sin reparto de tiempos con Bluetooth: las órdenes del firmware {} no están cotejadas", version)
        })
    }

    fn orden(
        &self,
        r: &mut Regs<Bus>,
        ordenes: &mut Ordenes,
        par: &Parametros,
        funcion: u32,
        carga: &[u8],
    ) -> Result<(), Fallo> {
        let orden = Orden { categoria: CATEGORIA_EXTERNA, clase: CLASE, funcion, acuse_al_terminar: false };
        ordenes.mandar(r, par, orden, carga)
    }

    /// Con el firmware en marcha: se anuncia el wifi y se le cuenta la placa.
    pub fn encender(&mut self, r: &mut Regs<Bus>, ordenes: &mut Ordenes, par: &Parametros) -> Result<(), Fallo> {
        (self.marcado, self.red, self.politica) = (None, None, None);
        marcar(r, true, WL_ACTIVO | WL_ENCENDIDO);
        r.comprobar("anunciar el wifi al Bluetooth")?;
        let Some(f) = self.formato else { return Ok(()) };
        self.orden(r, ordenes, par, PONER_DATOS, &datos_de_arranque(f, &self.antenas, self.corte))?;
        self.orden(r, ordenes, par, PONER_DATOS, &datos_de_control(f))?;
        self.orden(r, ordenes, par, PONER_RANURAS, &orden_de_ranuras(f))
    }

    /// Antes de apagar la radio.
    pub fn apagar(&mut self, r: &mut Regs<Bus>) {
        marcar(r, false, 0);
        (self.marcado, self.red, self.politica) = (None, None, None);
    }

    /// Lee qué hace el Bluetooth. Devuelve si sus turnos piden que el wifi no
    /// entre al ahorro (se protege con tramas nulas).
    pub fn mirar(&mut self, r: &mut Regs<Bus>, red: Option<&Red>) -> bool {
        self.uso = uso(r.l32(MARCADOR));
        let conectado = !matches!(self.uso, Uso::Apagado | Uso::Sin);
        self.formato.is_some() && conectado && red.is_none_or(|r| r.banda == 0)
    }

    /// Cada segundo, tras `mirar`: pone lo que haya cambiado.
    pub fn seguir(
        &mut self,
        r: &mut Regs<Bus>,
        ordenes: &mut Ordenes,
        par: &Parametros,
        red: Option<&Red>,
        actividad: Actividad,
    ) -> Result<(), Fallo> {
        let nueva = politica(self.chip, self.antenas.propia, red, actividad, self.uso);
        let mut bits = WL_ACTIVO | WL_ENCENDIDO;
        if actividad == Actividad::Recorre {
            bits |= WL_RECORRE;
        }
        if matches!(actividad, Actividad::Ocupada { .. }) {
            bits |= WL_OCUPADO;
        }
        if red.is_some_and(|r| r.banda == 1 && r.canal >= 100) {
            bits |= WL_CANALES_ALTOS;
        }
        if self.formato.is_some() && nueva.turnos.tipo != 0 {
            bits |= WL_TURNOS;
        }
        if self.marcado != Some(bits) {
            marcar(r, true, bits);
            self.marcado = Some(bits);
        }
        let Some(f) = self.formato else { return Ok(()) };
        let red = red.copied();
        if self.red != Some(red) {
            self.orden(r, ordenes, par, PONER_DATOS, &datos_de_papel(f, red.as_ref()))?;
            self.red = Some(red);
        }
        if self.politica.as_ref() != Some(&nueva) {
            self.orden(r, ordenes, par, PONER_TURNOS, &orden_de_turnos(f, &nueva))?;
            self.politica = Some(nueva);
        }
        Ok(())
    }
}
