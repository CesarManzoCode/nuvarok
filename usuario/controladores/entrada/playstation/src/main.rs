//! DualShock 3 y 4, DualSense y DualSense Edge, por USB y por Bluetooth:
//! mando con movimiento, panel táctil aparte, luces, vibración y vibración de
//! los gatillos. El movimiento sale calibrado. En DualSense por USB el audio
//! lo mueve el controlador de sonido; aquí se elige altavoz o auriculares y se
//! calla el micrófono, y sin motores puestos la vibración fina sigue al audio.
//! Formatos en la hoja I-121.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::tiempo::Instante;
use controlador::familias::entrada::{
    Cambios, Capacidades, Conexion, Contacto, ControladorEntrada, Entrada, InfoAparato, InfoEje, Salida, Suceso,
    Superficie, Vibracion, boton, clase, eje, luz,
};
use controlador::modulo::Diario;
use controlador::{Contexto, Fallo, Regla};
use hid::dispositivo::{BOTONES_DE_MANDO, aparato, byte, crc32, ejes_de_mando, ejes_de_movimiento, le16};
use hid::{Datos, Dispositivo, Previo, Protocolo, TipoInforme, Transporte};

const DS3: u64 = 3;
const DS4: u64 = 4;
const DS5: u64 = 5;

controlador::modulo! {
    nombre: "ctl-entrada-playstation",
    familia: Entrada,
    reglas: &[
        Regla::usb(0x054c, 0x0268).interfaz_usb(3, 0, 0).dato(DS3),
        Regla::usb(0x054c, 0x05c4).interfaz_usb(3, 0, 0).dato(DS4),
        Regla::usb(0x054c, 0x09cc).interfaz_usb(3, 0, 0).dato(DS4),
        Regla::usb(0x054c, 0x0ba0).interfaz_usb(3, 0, 0).dato(DS4),
        Regla::usb(0x054c, 0x0ce6).interfaz_usb(3, 0, 0).dato(DS5),
        Regla::usb(0x054c, 0x0df2).interfaz_usb(3, 0, 0).dato(DS5),
        Regla::otro("bluetooth", "hid:054c:0268").dato(DS3),
        Regla::otro("bluetooth", "hid:054c:05c4").dato(DS4),
        Regla::otro("bluetooth", "hid:054c:09cc").dato(DS4),
        Regla::otro("bluetooth", "hid:054c:0ce6").dato(DS5),
        Regla::otro("bluetooth", "hid:054c:0df2").dato(DS5),
    ],
    firmware: &[],
    iniciar: iniciar,
}

const MAYOR: usize = 78;
/// Semillas del CRC de los informes por Bluetooth.
const CRC_ENTRADA: u8 = 0xa1;
const CRC_SALIDA: u8 = 0xa2;
const PALETAS_EDGE: [u16; 4] = [boton::GENERICO, boton::GENERICO + 1, boton::GENERICO + 2, boton::GENERICO + 3];
const EJES_MOVIMIENTO: [u16; 6] = [eje::GIRO_X, eje::GIRO_Y, eje::GIRO_Z, eje::ACEL_X, eje::ACEL_Y, eje::ACEL_Z];

/// Unidades por g y por grado/s de los ejes de movimiento calibrados.
const POR_G: i32 = 8192;
const POR_GRADO: i32 = 1024;

/// Cómo se corrige un sensor: `(crudo - sesgo) * numerador / divisor`.
#[derive(Clone, Copy)]
struct Calibracion {
    sesgo: i32,
    numerador: i64,
    divisor: i64,
}

impl Calibracion {
    /// La nominal, para el sensor `n` (tres giros y tres aceleraciones) sin datos.
    fn nominal(n: usize) -> Calibracion {
        let tope = if n < 3 { 2048 * POR_GRADO } else { 4 * POR_G };
        Calibracion { sesgo: 0, numerador: i64::from(tope), divisor: 32767 }
    }

    fn corregir(&self, crudo: i16) -> i32 {
        let v = (i64::from(crudo) - i64::from(self.sesgo)) * self.numerador / self.divisor;
        v.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
    }
}

/// La calibración que da el mando. `por_signo` es el orden del DualShock 4 por
/// Bluetooth: los tres topes positivos y luego los tres negativos.
fn calibraciones(r: &[u8], por_signo: bool) -> [Calibracion; 6] {
    let v = |p: usize| i32::from(le16(r, p));
    let mut c: [Calibracion; 6] = core::array::from_fn(Calibracion::nominal);
    if r.len() < 35 {
        return c;
    }
    let velocidad = i64::from(v(19) + v(21));
    for n in 0..3 {
        let sesgo = v(1 + 2 * n);
        let (mas, menos) = if por_signo { (v(7 + 2 * n), v(13 + 2 * n)) } else { (v(7 + 4 * n), v(9 + 4 * n)) };
        let divisor = i64::from((mas - sesgo).abs()) + i64::from((menos - sesgo).abs());
        if divisor != 0 && velocidad != 0 {
            c[n] = Calibracion { sesgo: 0, numerador: velocidad * i64::from(POR_GRADO), divisor };
        }
        let (mas, menos) = (v(23 + 4 * n), v(25 + 4 * n));
        let rango = mas - menos;
        if rango != 0 {
            c[3 + n] = Calibracion { sesgo: mas - rango / 2, numerador: 2 * i64::from(POR_G), divisor: i64::from(rango) };
        }
    }
    c
}

/// Botones de DualShock 4 y DualSense en tres bytes juntos.
const BOTONES: [(u32, u16); 13] = [
    (0x0010, boton::OESTE),
    (0x0020, boton::SUR),
    (0x0040, boton::ESTE),
    (0x0080, boton::NORTE),
    (0x0100, boton::L1),
    (0x0200, boton::R1),
    (0x0400, boton::L2),
    (0x0800, boton::R2),
    (0x1000, boton::SELECCION),
    (0x2000, boton::INICIO),
    (0x4000, boton::L3),
    (0x8000, boton::R3),
    (0x1_0000, boton::GUIA),
];

/// Los de DualShock 3.
const BOTONES_3: [(u32, u16); 13] = [
    (0x0001, boton::SELECCION),
    (0x0002, boton::L3),
    (0x0004, boton::R3),
    (0x0008, boton::INICIO),
    (0x0100, boton::L2),
    (0x0200, boton::R2),
    (0x0400, boton::L1),
    (0x0800, boton::R1),
    (0x1000, boton::NORTE),
    (0x2000, boton::ESTE),
    (0x4000, boton::SUR),
    (0x8000, boton::OESTE),
    (0x1_0000, boton::GUIA),
];

struct Mando {
    modelo: u64,
    datos: Datos,
    mando: Previo,
    panel: Previo,
    contactos: Vec<Contacto>,
    bateria: Option<(u8, bool)>,
    /// Falso en el receptor de DualShock 4 sin mando.
    presente: bool,
    color: [u8; 3],
    jugador: u8,
    motores: Vibracion,
    secuencia: u8,
    crc_malos: u32,
    calibracion: [Calibracion; 6],
    /// Si hay auriculares puestos, cuando ya se sabe.
    auriculares: Option<bool>,
    mudo: bool,
    tecla_mudo: bool,
}

impl Mando {
    fn bluetooth(&self) -> bool {
        self.datos.conexion == Conexion::Bluetooth
    }

    fn palancas(&mut self, d: &[u8], salida: &mut Salida) {
        for (n, e) in [eje::X, eje::Y, eje::RX, eje::RY].into_iter().enumerate() {
            self.mando.eje(0, e, i32::from(byte(d, n)) - 128, salida);
        }
    }

    fn gatillos(&mut self, izquierdo: u8, derecho: u8, salida: &mut Salida) {
        self.mando.eje(0, eje::GATILLO_IZQUIERDO, i32::from(izquierdo), salida);
        self.mando.eje(0, eje::GATILLO_DERECHO, i32::from(derecho), salida);
    }

    /// Los seis sensores de 16 bits desde `p`: giro y aceleración.
    fn movimiento(&mut self, d: &[u8], p: usize, salida: &mut Salida) {
        for (n, e) in EJES_MOVIMIENTO.into_iter().enumerate() {
            self.mando.eje(0, e, self.calibracion[n].corregir(le16(d, p + 2 * n)), salida);
        }
    }

    /// Los dos puntos del panel, de cuatro bytes cada uno desde `p`.
    fn tocar(&mut self, d: &[u8], p: usize, salida: &mut Salida) {
        let mut dedos = Vec::new();
        for n in 0..2 {
            let Some(b) = d.get(p + 4 * n..p + 4 * n + 4) else { return };
            if b[0] & 0x80 != 0 {
                continue;
            }
            dedos.push(Contacto {
                id: u32::from(b[0] & 0x7f),
                x: i32::from(b[1]) | i32::from(b[2] & 0x0f) << 8,
                y: i32::from(b[2] >> 4) | i32::from(b[3]) << 4,
                tocando: true,
                confianza: true,
                ..Contacto::default()
            });
        }
        if dedos != self.contactos {
            self.contactos = dedos.clone();
            salida.push((1, Suceso::Contactos { dedos, reloj_us: None }));
        }
    }

    fn pila(&mut self, porcentaje: u8, cargando: bool, salida: &mut Salida) {
        if self.bateria != Some((porcentaje, cargando)) {
            self.bateria = Some((porcentaje, cargando));
            salida.push((0, Suceso::Bateria { porcentaje: Some(porcentaje), cargando: Some(cargando) }));
        }
    }

    /// Auriculares o altavoz, y el botón de callar el micrófono. Solo por USB:
    /// por Bluetooth no hay audio.
    fn audio(&mut self, t: &mut dyn Transporte, c: &[u8], cambios: &mut Cambios) {
        if self.bluetooth() || c.len() < 54 {
            return;
        }
        let mut comun = [0u8; 47];
        let puestos = c[53] & 0x01 != 0;
        if self.auriculares != Some(puestos) {
            self.auriculares = Some(puestos);
            // La ruta de salida, en los bits 4 y 5.
            comun[0] |= 0x80;
            if !puestos {
                // Al altavoz, con su volumen al tope y 6 dB de preamplificación.
                comun[7] = 3 << 4;
                comun[0] |= 0x20;
                comun[5] = 0x64;
                comun[1] |= 0x80;
                comun[37] = 0x02;
            }
        }
        let tecla = c[9] & 0x04 != 0;
        if tecla && !self.tecla_mudo {
            self.mudo = !self.mudo;
            comun[1] |= 0x01 | 0x02;
            comun[8] = u8::from(self.mudo);
            comun[9] = if self.mudo { 0x10 } else { 0 };
        }
        self.tecla_mudo = tecla;
        if (comun[0] | comun[1]) != 0
            && let Err(e) = self.enviar_ds5(t, &comun)
        {
            cambios.notas.push(format!("no cambió el audio del mando: {}", e));
        }
    }

    fn dualsense(&mut self, c: &[u8], salida: &mut Salida) {
        if c.len() < 53 {
            return;
        }
        self.palancas(c, salida);
        self.gatillos(c[4], c[5], salida);
        let b = u32::from(c[7]) | u32::from(c[8]) << 8 | u32::from(c[9]) << 16;
        self.mando.botones(0, b, &BOTONES, salida);
        self.mando.sombrero(0, c[7] & 0x0f, salida);
        if self.datos.producto == 0x0df2 {
            for (codigo, m) in PALETAS_EDGE.into_iter().zip([0x10u8, 0x20, 0x40, 0x80]) {
                self.mando.boton(0, codigo, c[9] & m != 0, salida);
            }
        }
        self.panel.boton(1, boton::IZQUIERDO, c[9] & 0x02 != 0, salida);
        self.movimiento(c, 15, salida);
        self.tocar(c, 32, salida);
        let (nivel, estado) = (c[52] & 0x0f, c[52] >> 4);
        let porcentaje = if estado == 2 { 100 } else { (nivel * 10 + 5).min(100) };
        self.pila(porcentaje, estado == 1, salida);
    }

    /// El cuerpo común de DualShock 4; `corto` es el informe mínimo por
    /// Bluetooth, que solo trae palancas, botones y gatillos.
    fn dualshock4(&mut self, c: &[u8], corto: bool, salida: &mut Salida) {
        if c.len() < 9 {
            return;
        }
        self.palancas(c, salida);
        self.gatillos(c[7], c[8], salida);
        let b = u32::from(c[4]) | u32::from(c[5]) << 8 | u32::from(c[6] & 1) << 16;
        self.mando.botones(0, b, &BOTONES, salida);
        self.mando.sombrero(0, c[4] & 0x0f, salida);
        if corto || c.len() < 41 {
            return;
        }
        self.panel.boton(1, boton::IZQUIERDO, c[6] & 0x02 != 0, salida);
        self.movimiento(c, 12, salida);
        // Cuántos informes de toque trae; el primero tras su marca de tiempo.
        if c[32] != 0 {
            self.tocar(c, 34, salida);
        }
        let (nivel, cable) = (c[29] & 0x0f, c[29] & 0x10 != 0);
        let porcentaje = (nivel.min(10) * 10 + 5).min(100);
        self.pila(porcentaje, cable && nivel < 10, salida);
    }

    fn dualshock3(&mut self, d: &[u8], salida: &mut Salida) {
        // Por Bluetooth llega a veces uno vacío con 0xff: no dice nada.
        if d.len() < 49 || byte(d, 1) == 0xff {
            return;
        }
        let b = u32::from(d[2]) | u32::from(d[3]) << 8 | u32::from(d[4] & 1) << 16;
        self.mando.botones(0, b, &BOTONES_3, salida);
        self.mando.cruz(0, d[2] & 0x10 != 0, d[2] & 0x40 != 0, d[2] & 0x80 != 0, d[2] & 0x20 != 0, salida);
        self.palancas(&d[6..], salida);
        self.gatillos(d[18], d[19], salida);
        let be = |p: usize| i32::from(u16::from_be_bytes([d[p], d[p + 1]]));
        self.mando.eje(0, eje::ACEL_X, be(41) - 511, salida);
        self.mando.eje(0, eje::ACEL_Y, 511 - be(45), salida);
        self.mando.eje(0, eje::ACEL_Z, 511 - be(43), salida);
        match d[30] {
            0xee => self.pila(100, true, salida),
            0xef => self.pila(100, false, salida),
            n => self.pila([0, 1, 25, 50, 75, 100][usize::from(n.min(5))], false, salida),
        }
    }

    /// Manda el estado entero de luces y motores.
    fn salida(&mut self, t: &mut dyn Transporte) -> Result<(), Fallo> {
        let v = self.motores;
        let (fuerte, debil) = ((v.fuerte >> 8) as u8, (v.debil >> 8) as u8);
        match self.modelo {
            DS3 => {
                let mut r = [
                    0x01, 0x01, 0xff, 0x00, 0xff, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0x27, 0x10, 0x00, 0x32, 0xff,
                    0x27, 0x10, 0x00, 0x32, 0xff, 0x27, 0x10, 0x00, 0x32, 0xff, 0x27, 0x10, 0x00, 0x32, 0, 0, 0, 0, 0,
                ];
                r[3] = u8::from(debil != 0);
                r[5] = fuerte;
                // LED1 es el bit 1; sin ninguno, el bit que apaga todos.
                r[10] = if self.jugador == 0 { 0x20 } else { 1 << self.jugador };
                t.poner(TipoInforme::Salida, 0x01, &r)
            }
            DS4 => {
                let comun = [0x03, 0x00, 0x00, debil, fuerte, self.color[0], self.color[1], self.color[2], 0, 0];
                if !self.bluetooth() {
                    let mut r = [0u8; 32];
                    r[0] = 0x05;
                    r[1..11].copy_from_slice(&comun);
                    return t.poner(TipoInforme::Salida, 0x05, &r);
                }
                let mut r = [0u8; 78];
                r[0] = 0x11;
                // HID con CRC.
                r[1] = 0xc0;
                r[3..13].copy_from_slice(&comun);
                let c = crc32(&[&[CRC_SALIDA], &r[..74]]);
                r[74..].copy_from_slice(&c.to_le_bytes());
                t.poner(TipoInforme::Salida, 0x11, &r)
            }
            _ => {
                let mut comun = [0u8; 47];
                // Gatillos y luces.
                comun[0] = 0x04 | 0x08;
                comun[1] = 0x04 | 0x10;
                // Los motores solo si hay algo que mover: sin estos bits los
                // actuadores vuelven a seguir los canales 3 y 4 del audio.
                if debil != 0 || fuerte != 0 {
                    comun[0] |= 0x01 | 0x02;
                    comun[2] = debil;
                    comun[3] = fuerte;
                    // La vibración compatible de los firmware nuevos.
                    comun[38] = 0x04;
                }
                gatillo(&mut comun[10..21], v.gatillo_derecho);
                gatillo(&mut comun[21..32], v.gatillo_izquierdo);
                comun[43] = [0x00, 0x04, 0x0a, 0x15, 0x1b][usize::from(self.jugador.min(4))];
                comun[44..47].copy_from_slice(&self.color);
                self.enviar_ds5(t, &comun)
            }
        }
    }

    fn enviar_ds5(&mut self, t: &mut dyn Transporte, comun: &[u8; 47]) -> Result<(), Fallo> {
        if !self.bluetooth() {
            let mut r = [0u8; 63];
            r[0] = 0x02;
            r[1..48].copy_from_slice(comun);
            return t.poner(TipoInforme::Salida, 0x02, &r);
        }
        let mut r = [0u8; 78];
        r[0] = 0x31;
        r[1] = self.secuencia << 4;
        self.secuencia = (self.secuencia + 1) & 0x0f;
        r[2] = 0x10;
        r[3..50].copy_from_slice(comun);
        let c = crc32(&[&[CRC_SALIDA], &r[..74]]);
        r[74..].copy_from_slice(&c.to_le_bytes());
        t.poner(TipoInforme::Salida, 0x31, &r)
    }

    fn calibrar(&mut self, t: &mut dyn Transporte, id: u8, largo: usize, diario: &mut Diario) {
        match t.pedir(TipoInforme::Caracteristica, id, largo) {
            Ok(r) if r.len() >= 35 && r[0] == id => {
                self.calibracion = calibraciones(&r, self.modelo == DS4 && self.bluetooth());
            }
            Ok(r) => diario.avisar(format!("calibración ilegible ({} bytes): el movimiento sale sin corregir", r.len())),
            Err(e) => diario.avisar(format!("no dio la calibración: {}", e)),
        }
    }

    fn crc_bien(&mut self, d: &[u8], cambios: &mut Cambios) -> bool {
        let Some((cuerpo, c)) = d.split_last_chunk::<4>() else { return false };
        if crc32(&[&[CRC_ENTRADA], cuerpo]) == u32::from_le_bytes(*c) {
            return true;
        }
        self.crc_malos = self.crc_malos.saturating_add(1);
        if self.crc_malos.is_power_of_two() {
            cambios.notas.push(format!("{} informes con el CRC mal", self.crc_malos));
        }
        false
    }
}

/// El efecto de un gatillo de DualSense: vibración (0x26) en sus diez zonas con
/// fuerza de 1 a 8, o apagado (0x05).
fn gatillo(destino: &mut [u8], fuerza: u16) {
    destino.fill(0);
    if fuerza == 0 {
        destino[0] = 0x05;
        return;
    }
    let f = u32::from(fuerza >> 13);
    let zonas = (0..10).fold(0u32, |z, i| z | f << (3 * i));
    destino[0] = 0x26;
    destino[1..3].copy_from_slice(&0x03ffu16.to_le_bytes());
    destino[3..7].copy_from_slice(&zonas.to_le_bytes());
    destino[9] = 40;
}

impl Protocolo for Mando {
    fn preparar(&mut self, t: &mut dyn Transporte, diario: &mut Diario) -> Result<(), Fallo> {
        match self.modelo {
            DS3 if self.bluetooth() => t.poner(TipoInforme::Caracteristica, 0xf4, &[0xf4, 0x42, 0x03, 0x00, 0x00])?,
            DS3 => {
                // Las dos lecturas que lo ponen a mandar por USB.
                t.pedir(TipoInforme::Caracteristica, 0xf2, 17).map_err(|e| e.en("característica 0xf2"))?;
                t.pedir(TipoInforme::Caracteristica, 0xf5, 8).map_err(|e| e.en("característica 0xf5"))?;
            }
            DS4 | DS5 if self.bluetooth() => {
                // Leer la calibración lo pasa al informe completo.
                self.calibrar(t, 0x05, 41, diario);
            }
            DS4 => self.calibrar(t, 0x02, 37, diario),
            DS5 => self.calibrar(t, 0x05, 41, diario),
            _ => {}
        }
        if self.modelo == DS5 {
            // Toma la barra de luz, que arranca en manos del mando.
            let mut comun = [0u8; 47];
            comun[38] = 0x02;
            comun[41] = 0x02;
            if let Err(e) = self.enviar_ds5(t, &comun) {
                diario.avisar(format!("no soltó la barra de luz: {}", e));
            }
        }
        if let Err(e) = self.salida(t) {
            diario.avisar(format!("no aceptó luces y motores: {}", e));
        }
        Ok(())
    }

    fn aparatos(&self) -> Vec<InfoAparato> {
        if !self.presente {
            return Vec::new();
        }
        let mut botones: Vec<u16> = BOTONES_DE_MANDO.into();
        if self.datos.producto == 0x0df2 {
            botones.extend(PALETAS_EDGE);
        }
        let mut ejes = ejes_de_mando(127, 8, 255);
        // DualShock 3 solo da la aceleración.
        ejes.extend(ejes_de_movimiento().into_iter().filter(|e| self.modelo != DS3 || e.eje <= eje::ACEL_Z).map(|mut e| {
            // Calibrados: su rango y cuántas unidades son un g o un grado/s.
            if self.modelo != DS3 {
                let (por, tope) = if e.eje <= eje::ACEL_Z { (POR_G, 4) } else { (POR_GRADO, 2048) };
                (e.minimo, e.maximo, e.resolucion) = (-tope * por, tope * por, por);
            }
            e
        }));
        let jugadores = luz::JUGADOR_1 | luz::JUGADOR_2 | luz::JUGADOR_3 | luz::JUGADOR_4;
        let capacidades = Capacidades {
            botones,
            ejes,
            luces: jugadores,
            motores: if self.modelo == DS5 { 4 } else { 2 },
            bateria: true,
            ..Capacidades::default()
        };
        let mut lista = alloc::vec![aparato(&self.datos, 0, clase::MANDO, capacidades)];
        if self.modelo != DS3 {
            let lado = |e, maximo| InfoEje { eje: e, minimo: 0, maximo, zona_muerta: 0, resolucion: 0 };
            let alto = if self.modelo == DS4 { 941 } else { 1079 };
            let capacidades = Capacidades {
                botones: alloc::vec![boton::IZQUIERDO],
                superficie: Some(Superficie { x: lado(eje::X, 1919), y: lado(eje::Y, alto) }),
                contactos: 2,
                clickpad: true,
                ..Capacidades::default()
            };
            lista.push(aparato(&self.datos, 1, clase::PANEL, capacidades));
        }
        lista
    }

    fn informe(&mut self, t: &mut dyn Transporte, d: &[u8], _ahora: Instante, salida: &mut Salida, cambios: &mut Cambios) {
        let bt = self.bluetooth();
        match (self.modelo, byte(d, 0)) {
            (DS3, 0x01) => self.dualshock3(d, salida),
            (DS4, 0x01) if bt => self.dualshock4(d.get(1..).unwrap_or_default(), true, salida),
            (DS4, 0x01) => {
                // El receptor dice en el estado si hay un mando.
                if self.datos.producto == 0x0ba0 {
                    let presente = byte(d, 31) & 0x04 == 0;
                    if presente != self.presente {
                        self.presente = presente;
                        cambios.aparatos = true;
                        if !presente {
                            self.olvidar(salida);
                            return;
                        }
                    }
                }
                if self.presente {
                    self.dualshock4(d.get(1..).unwrap_or_default(), false, salida);
                }
            }
            (DS4, 0x11) if d.len() == 78 && self.crc_bien(d, cambios) => {
                self.dualshock4(&d[3..74], false, salida);
            }
            (DS5, 0x01) if !bt => {
                let c = d.get(1..).unwrap_or_default();
                self.dualsense(c, salida);
                self.audio(t, c, cambios);
            }
            (DS5, 0x31) if d.len() == 78 && self.crc_bien(d, cambios) => self.dualsense(&d[2..74], salida),
            _ => {}
        }
    }

    fn olvidar(&mut self, salida: &mut Salida) {
        self.mando.soltar(0, salida);
        self.panel.soltar(1, salida);
        if !self.contactos.is_empty() {
            self.contactos.clear();
            salida.push((1, Suceso::Contactos { dedos: Vec::new(), reloj_us: None }));
        }
        self.bateria = None;
        self.auriculares = None;
    }

    fn detalle(&self) -> String {
        String::from(match self.modelo {
            DS3 => "DualShock 3",
            DS4 => "DualShock 4",
            _ => "DualSense",
        })
    }

    fn apagar(&mut self, t: &mut dyn Transporte) {
        self.motores = Vibracion::default();
        let _ = self.salida(t);
    }

    fn luces(&mut self, t: &mut dyn Transporte, aparato: u16, luces: u32) -> Result<(), Fallo> {
        if aparato != 0 {
            return Err(Fallo::no_soportado("las luces del panel"));
        }
        let jugadores = [luz::JUGADOR_1, luz::JUGADOR_2, luz::JUGADOR_3, luz::JUGADOR_4];
        self.jugador = jugadores.iter().position(|&j| luces & j != 0).map_or(0, |n| n as u8 + 1);
        // La barra de luz: azul, rojo, verde y rosa; apagada sin jugador.
        let colores = [[0, 0, 0], [0, 0, 0x40], [0x40, 0, 0], [0, 0x40, 0], [0x20, 0, 0x20]];
        self.color = colores[usize::from(self.jugador.min(4))];
        self.salida(t)
    }

    fn vibrar(&mut self, t: &mut dyn Transporte, aparato: u16, v: &Vibracion) -> Result<(), Fallo> {
        if aparato != 0 {
            return Err(Fallo::no_soportado("vibrar el panel"));
        }
        self.motores = *v;
        self.salida(t)
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorEntrada>, Fallo> {
    let Contexto { aparato, avisos, diario, dato, .. } = contexto;
    let (transporte, datos): (Box<dyn Transporte>, Datos) = match aparato {
        controlador::AparatoModulo::Usb(u) if dato == DS3 => {
            let mut usb = hid::usb::Usb::abrir(u, avisos)?;
            // Sus salidas van por control.
            usb.solo_por_control();
            let datos = usb.datos();
            (Box::new(usb), datos)
        }
        otro => hid::abrir(otro, avisos)?,
    };
    let protocolo = Mando {
        modelo: dato,
        presente: datos.producto != 0x0ba0,
        datos,
        mando: Previo::default(),
        panel: Previo::default(),
        contactos: Vec::new(),
        bateria: None,
        color: [0, 0, 0x40],
        jugador: 0,
        motores: Vibracion::default(),
        secuencia: 0,
        crc_malos: 0,
        calibracion: core::array::from_fn(Calibracion::nominal),
        auriculares: None,
        mudo: false,
        tecla_mudo: false,
    };
    Dispositivo::arrancar(transporte, protocolo, MAYOR, diario)
}
