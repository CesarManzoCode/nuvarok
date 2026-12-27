//! Las tabletas de Huion, XP-Pen, UC-Logic, Gaomon y compañía que no describen
//! bien sus informes: las medidas se piden en descriptores de texto y los
//! informes se leen con la disposición de cada protocolo. Las que ya se
//! describen bien las lleva `hid-usb`.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::tiempo::{Duracion, Instante};
use controlador::buses::usb::{AparatoUsb, Pedido, TipoPunto, tipo};
use controlador::familias::entrada::{
    Capacidades, Conexion, ControladorEntrada, Entrada, InfoAparato, InfoEje, Lapiz, PASOS_RUEDA, Salida, Suceso, boton, clase, eje,
};
use controlador::modulo::{AparatoModulo, Diario};
use controlador::{Avisos, Contexto, Fallo, Regla};
use tactil::usb::Tuberia;
use tactil::{Ficha, Linea, Medida, Montado, Tactil};

/// Cómo se arranca cada tableta (`dato`).
const HUION: u64 = 0;
const SOLO_V1: u64 = 1;
const DECO01: u64 = 2;
const UGEE: u64 = 3;
const ARTIST_22R: u64 = 4;
const ARTIST_24: u64 = 5;
/// Las UC-Logic sin preguntas: informes fijos y las medidas por el modelo.
const ANTIGUA: u64 = 6;
/// Las teclas de la TWHA60, en su propia interfaz.
const TECLAS_TWHA60: u64 = 7;
const G5: u64 = 8;
const EX07S: u64 = 9;

/// La interfaz del lápiz según la forma de arrancar.
const fn t(fabricante: u16, producto: u16, forma: u64) -> Regla {
    let interfaz = match forma {
        HUION | ANTIGUA => 0,
        SOLO_V1 | DECO01 | TECLAS_TWHA60 | G5 | EX07S => 1,
        _ => 2,
    };
    Regla::usb(fabricante, producto).numero_interfaz(interfaz).dato(forma)
}

controlador::modulo! {
    nombre: "ctl-entrada-huion-uclogic",
    familia: Entrada,
    reglas: &[
        // Huion y Gaomon.
        t(0x256c, 0x006e, HUION), t(0x256c, 0x006d, HUION),
        // UC-Logic, Yiynova y Ugee antiguas.
        t(0x5543, 0x006e, HUION), t(0x5543, 0x004d, HUION), t(0x5543, 0x0081, HUION), t(0x5543, 0x0045, HUION),
        t(0x5543, 0x0047, HUION), t(0x5543, 0x3031, HUION),
        // Las UC-Logic de informes fijos: PF1209, WP4030U, WP5540U, WP8060U,
        // WP1062, TWHL850 y TWHA60.
        t(0x5543, 0x0042, ANTIGUA), t(0x5543, 0x0003, ANTIGUA), t(0x5543, 0x0004, ANTIGUA),
        t(0x5543, 0x0005, ANTIGUA), t(0x5543, 0x0064, ANTIGUA), t(0x5543, 0x0522, ANTIGUA),
        t(0x5543, 0x0781, ANTIGUA), t(0x5543, 0x0781, TECLAS_TWHA60),
        // UGTizer, XP-Pen, Trust y Ugee con el protocolo primero.
        t(0x2179, 0x0053, SOLO_V1), t(0x2179, 0x0077, SOLO_V1), t(0x28bd, 0x0075, SOLO_V1),
        t(0x28bd, 0x0094, SOLO_V1), t(0x28bd, 0x0078, SOLO_V1), t(0x28bd, 0x0055, SOLO_V1),
        t(0x145f, 0x0212, SOLO_V1), t(0x28bd, 0x0074, G5), t(0x28bd, 0x0071, EX07S),
        t(0x28bd, 0x0042, DECO01),
        // XP-Pen y Parblo a las que hay que llamar primero.
        t(0x28bd, 0x1903, UGEE), t(0x28bd, 0x0905, UGEE), t(0x28bd, 0x0935, UGEE), t(0x28bd, 0x0934, UGEE),
        t(0x28bd, 0x0909, UGEE), t(0x28bd, 0x094a, UGEE), t(0x28bd, 0x0933, UGEE),
        t(0x28bd, 0x091b, ARTIST_22R), t(0x28bd, 0x092d, ARTIST_24),
    ],
    firmware: &[],
    iniciar: iniciar,
}

const PLAZO_MS: u32 = 500;
const PEDIR_DESCRIPTOR: u8 = 6;
const IDIOMA: u16 = 0x0409;
/// Sin decir que se va, el lápiz se da por ido tras este silencio.
const SILENCIO_MS: u64 = 100;
/// El saludo de los XP-Pen y el punto de salida al que va.
const SALUDO: [u8; 10] = [0x02, 0xb0, 0x04, 0, 0, 0, 0, 0, 0, 0];
const PUNTO_SALUDO: u8 = 0x03;
/// Firmware de Huion que no responde a las preguntas del protocolo nuevo.
const DE_TRANSICION: &str = "HUION_T153_160607";
/// Las medidas del modelo con aro (HS610); los demás tienen tira.
const CON_ARO: [u8; 19] = [
    0x13, 0x03, 0x70, 0xc6, 0x00, 0x06, 0x7c, 0x00, 0xff, 0x1f, 0xd8, 0x13, 0x03, 0x0d, 0x10, 0x01, 0x04, 0x3c, 0x3e,
];
const LAPIZ: u16 = 1;
/// El ratón que traen algunas antiguas.
const RATON: u16 = 2;

/// Las de informes fijos: producto, máximos, milésimas de pulgada de cada lado,
/// el bit de «en alcance» (0: no lo dice) y si traen ratón.
const ANTIGUAS: [(u16, i32, i32, i32, i32, u8, bool); 7] = [
    (0x0042, 32767, 32767, 12000, 9000, 0, true),
    (0x0003, 32767, 32767, 4000, 3000, 0, false),
    (0x0004, 32767, 32767, 5500, 4000, 0, true),
    (0x0005, 32767, 32767, 8000, 6000, 0, true),
    (0x0064, 20000, 13166, 10000, 6583, 0x80, false),
    (0x0522, 32000, 20000, 8000, 5000, 0x40, false),
    (0x0781, 39999, 24999, 10000, 6250, 0x80, false),
];
const TECLAS: [u16; 20] = {
    let mut t = [0u16; 20];
    let mut i = 0;
    while i < t.len() {
        t[i] = boton::GENERICO + i as u16;
        i += 1;
    }
    t
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Protocolo {
    /// Informe 7: posición de 16 bits y «en alcance» al revés.
    V1,
    /// Informe 8: posición de 24 bits partida, inclinación y sin «en alcance».
    V2,
    /// Informe 2 de XP-Pen.
    Ugee,
    /// Informe 9 de las UC-Logic antiguas.
    Fijo,
    /// Informe 5: veinticuatro teclas de función.
    Teclas,
}

#[derive(Clone, Copy, Default)]
struct Parametros {
    x_max: i32,
    y_max: i32,
    presion: i32,
    /// Líneas por pulgada.
    resolucion: i32,
}

struct Tableta {
    aparato: Box<dyn AparatoUsb>,
    interfaz: u8,
    forma: u64,
    entrada: Tuberia,
    protocolo: Protocolo,
    medidas: Parametros,
    /// Teclas de la tableta.
    teclas: u8,
    rueda: bool,
    /// Posiciones del aro o la tira, y dónde se da la vuelta.
    tira: (i32, i32),
    pluma: Lapiz,
    apretadas: u32,
    /// Fijo: el bit de «en alcance» y los botones del ratón.
    en_alcance: u8,
    raton: Option<u8>,
    /// G5: el estado de su rueda, en código Gray.
    giro: u8,
    plazo: Option<Instante>,
}

fn le(b: &[u8], i: usize) -> i32 {
    b.get(i..i + 2).map_or(0, |v| i32::from(u16::from_le_bytes([v[0], v[1]])))
}

fn le24(b: &[u8], i: usize) -> i32 {
    le(b, i) | b.get(i + 2).map_or(0, |&v| i32::from(v) << 16)
}

impl Tableta {
    fn texto(&self, indice: u8, destino: &mut [u8]) -> Result<usize, Fallo> {
        let p = Pedido {
            tipo: tipo::ESTANDAR,
            pedido: PEDIR_DESCRIPTOR,
            valor: 0x0300 | u16::from(indice),
            indice: IDIOMA,
        };
        self.aparato.control_entrada(p, destino, PLAZO_MS)
    }

    /// Un descriptor de texto como letras, para los que responden con palabras.
    fn palabra(&self, indice: u8) -> Option<String> {
        let mut b = [0u8; 64];
        let n = self.texto(indice, &mut b).ok()?;
        let letras = b.get(2..n)?;
        Some(letras.chunks_exact(2).map(|c| char::from(c[0])).collect())
    }

    fn medidas_v2(&mut self) -> Option<Parametros> {
        let mut b = [0u8; 32];
        let n = self.texto(200, &mut b).ok()?;
        let b = b.get(..n).filter(|b| b.len() >= 18)?;
        // Si es puro texto, no son las medidas.
        if b[2..].chunks_exact(2).all(|c| (0x20..0x7f).contains(&c[0]) && c[1] == 0) {
            return None;
        }
        self.tira = if b == CON_ARO { (12, 7) } else { (8, 0) };
        Some(Parametros { x_max: le24(b, 2), y_max: le24(b, 5), presion: le(b, 8), resolucion: le(b, 10) })
    }

    fn medidas_v1(&mut self) -> Result<Parametros, Fallo> {
        let mut b = [0u8; 12];
        let n = self.texto(100, &mut b).map_err(|f| f.en("las medidas de la tableta"))?;
        if n != b.len() {
            return Err(Fallo::no_soportado("esta tableta no dice sus medidas como se espera"));
        }
        Ok(Parametros { x_max: le(&b, 2), y_max: le(&b, 4), presion: le(&b, 8), resolucion: le(&b, 10) })
    }

    /// Averigua el protocolo y las medidas.
    fn preguntar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        match self.forma {
            TECLAS_TWHA60 => self.protocolo = Protocolo::Teclas,
            ANTIGUA => {
                // La WP5540U de segunda versión sí contesta como las v1.
                if self.aparato.producto() == 0x0004
                    && let Ok(m) = self.medidas_v1()
                {
                    (self.protocolo, self.medidas) = (Protocolo::V1, m);
                    return Ok(());
                }
                let producto = self.aparato.producto();
                let Some(&(_, x, y, ancho, _, bit, raton)) = ANTIGUAS.iter().find(|a| a.0 == producto) else {
                    return Err(Fallo::no_soportado("esta UC-Logic antigua"));
                };
                // Unidades por mil pulgadas a líneas por pulgada.
                let resolucion = i32::try_from(i64::from(x) * 1000 / i64::from(ancho.max(1))).unwrap_or(0);
                self.medidas = Parametros { x_max: x, y_max: y, presion: 1023, resolucion };
                (self.protocolo, self.en_alcance, self.raton) = (Protocolo::Fijo, bit, raton.then_some(0));
            }
            HUION => {
                let version = self.palabra(201).unwrap_or_default();
                diario.anotar(format!("firmware: {}", version));
                if version != DE_TRANSICION
                    && let Some(m) = self.medidas_v2()
                {
                    (self.protocolo, self.medidas, self.teclas, self.rueda) = (Protocolo::V2, m, 12, true);
                    return Ok(());
                }
                self.medidas = self.medidas_v1()?;
                self.protocolo = Protocolo::V1;
                // Leer este texto pasa las teclas a su modo corriente.
                self.teclas = if self.palabra(123).is_some_and(|p| p.starts_with("HK On")) { 10 } else { 0 };
            }
            SOLO_V1 | DECO01 | G5 | EX07S => {
                self.medidas = self.medidas_v1()?;
                self.protocolo = Protocolo::V1;
                self.teclas = match self.forma {
                    DECO01 => 8,
                    G5 => 5,
                    EX07S => 6,
                    _ => 0,
                };
            }
            _ => {
                self.aparato.escribir(PUNTO_SALUDO, &SALUDO, PLAZO_MS).map_err(|f| f.en("el saludo a la tableta"))?;
                let mut b = [0u8; 14];
                let largo = if self.forma == ARTIST_24 { 14 } else { 12 };
                let n = self.texto(100, &mut b[..largo]).map_err(|f| f.en("las medidas de la tableta"))?;
                if n < 12 {
                    return Err(Fallo::protocolo(format!("las medidas de la tableta miden {} bytes", n)));
                }
                let mut x_max = le(&b, 2);
                if n > 12 {
                    x_max |= i32::from(b[12]) << 16;
                }
                self.medidas = Parametros { x_max, y_max: le(&b, 4), presion: le(&b, 8), resolucion: le(&b, 10) };
                self.protocolo = Protocolo::Ugee;
                // Los de 22 y 24 pulgadas dicen mal cuántas teclas tienen.
                self.teclas = if matches!(self.forma, ARTIST_22R | ARTIST_24) { 20 } else { b[6].min(10) };
                self.rueda = b[7] == 1;
            }
        }
        Ok(())
    }

    fn dar(&mut self, salida: &mut Salida) {
        salida.push((LAPIZ, Suceso::Lapiz(self.pluma)));
    }

    fn fuera(&mut self, salida: &mut Salida) {
        self.plazo = None;
        if self.pluma.cerca {
            self.pluma = Lapiz { x: self.pluma.x, y: self.pluma.y, ..Lapiz::default() };
            self.dar(salida);
        }
    }

    fn marcar(&mut self, mascara: u32, salida: &mut Salida) {
        let mascara = mascara & ((1u32 << self.teclas.min(20)) - 1);
        for i in 0..20u16 {
            if (mascara ^ self.apretadas) & 1 << i != 0 {
                let s = Suceso::Boton { codigo: boton::GENERICO + i, presionado: mascara & 1 << i != 0 };
                salida.push((LAPIZ, s));
            }
        }
        self.apretadas = mascara;
    }

    /// Un paso de rueda: 1 es adelante y 2 atrás.
    fn girar(v: u8, horizontal: bool, salida: &mut Salida) {
        let paso = match v {
            1 => PASOS_RUEDA,
            2 => -PASOS_RUEDA,
            _ => return,
        };
        let (vertical, horizontal) = if horizontal { (0, paso) } else { (paso, 0) };
        salida.push((LAPIZ, Suceso::Rueda { vertical, horizontal }));
    }

    fn lapiz(&mut self, x: i32, y: i32, presion: i32, estado: u8, salida: &mut Salida) {
        let maxima = i64::from(self.medidas.presion.max(1));
        self.pluma.x = x.clamp(0, self.medidas.x_max.max(0));
        self.pluma.y = y.clamp(0, self.medidas.y_max.max(0));
        self.pluma.presion = (i64::from(presion).clamp(0, maxima) * 65535 / maxima) as u16;
        self.pluma.cerca = true;
        self.pluma.tocando = estado & 1 != 0;
        self.pluma.botones = (estado >> 1) & 3;
        self.dar(salida);
    }

    /// La rueda de la G5: cada cambio de su código Gray es un paso.
    fn rueda_gris(&mut self, estado: u8, salida: &mut Salida) {
        match (self.giro, estado) {
            (1, 0) | (2, 3) => Tableta::girar(1, false, salida),
            (2, 0) | (1, 3) => Tableta::girar(2, false, salida),
            _ => {}
        }
        self.giro = estado;
    }

    fn informe(&mut self, b: &[u8], salida: &mut Salida) {
        if self.forma == TECLAS_TWHA60 {
            if let Some(&[5, _, a, m, c]) = b.get(..5) {
                let ahora = u32::from_le_bytes([a, m, c, 0]);
                for i in 0..24u16 {
                    if (ahora ^ self.apretadas) & 1 << i != 0 {
                        // F1 a F12 y F13 a F24.
                        let uso = if i < 12 { 0x3a + i } else { 0x68 + i - 12 };
                        salida.push((LAPIZ, Suceso::Tecla { pagina: 7, uso, presionada: ahora & 1 << i != 0 }));
                    }
                }
                self.apretadas = ahora;
            }
            return;
        }
        if b.len() < 5 {
            return;
        }
        if self.forma == G5 && b[0] == 6 {
            self.marcar(u32::from(b[1] & 0x1f), salida);
            self.rueda_gris(b[4] >> 6, salida);
            return;
        }
        if self.forma == EX07S && b[0] == 6 {
            // Las teclas 3 a 6 en el primer byte; la 1 y la 2 en el último.
            self.marcar(u32::from(b[4] >> 6) | u32::from(b[1] & 0x0f) << 2, salida);
            return;
        }
        if let Some(antes) = self.raton
            && b[0] == 8
        {
            for (i, codigo) in [boton::IZQUIERDO, boton::DERECHO, boton::MEDIO].into_iter().enumerate() {
                if (antes ^ b[1]) & 1 << i != 0 {
                    salida.push((RATON, Suceso::Boton { codigo, presionado: b[1] & 1 << i != 0 }));
                }
            }
            self.raton = Some(b[1]);
            let (dx, dy) = (i32::from(b[2] as i8), i32::from(b[3] as i8));
            if dx != 0 || dy != 0 {
                salida.push((RATON, Suceso::Movimiento { dx, dy }));
            }
            if b[4] as i8 != 0 {
                let vertical = i32::from(b[4] as i8) * PASOS_RUEDA;
                salida.push((RATON, Suceso::Rueda { vertical, horizontal: 0 }));
            }
            return;
        }
        if b.len() < 8 {
            return;
        }
        match self.protocolo {
            Protocolo::Teclas => {}
            Protocolo::Fijo => {
                if b[0] != 9 {
                } else if self.en_alcance != 0 && b[1] & self.en_alcance == 0 {
                    self.fuera(salida);
                } else {
                    self.lapiz(le(b, 2), le(b, 4), le(b, 6), b[1], salida);
                    if self.en_alcance == 0 {
                        self.plazo = Some(Instante::ahora().mas(Duracion::desde_ms(SILENCIO_MS)));
                    }
                }
            }
            Protocolo::V1 => {
                if self.forma == DECO01 && b[0] == 6 {
                    self.marcar(u32::from(b[1]), salida);
                } else if b[0] != 7 {
                } else if b[1] == 0xe0 {
                    self.marcar(le(b, 4) as u32, salida);
                } else if b[1] & 0x40 != 0 {
                    self.fuera(salida);
                } else {
                    self.lapiz(le(b, 2), le(b, 4), le(b, 6), b[1], salida);
                }
            }
            Protocolo::V2 => {
                if b[0] != 8 || b.len() < 12 {
                    return;
                }
                match b[1] {
                    0xe0 => self.marcar(le(b, 4) as u32, salida),
                    // El aro o la tira: la posición tocada, o 0 sin dedo.
                    0xf0 => {
                        let (posiciones, vuelta) = self.tira;
                        let mut v = i32::from(b[5]);
                        if v != 0 {
                            if vuelta != 0 {
                                v = vuelta - v;
                                if v <= 0 {
                                    v += posiciones;
                                }
                            }
                            salida.push((LAPIZ, Suceso::Eje { eje: eje::DIAL, valor: v - 1 }));
                        }
                    }
                    0xf1 => Tableta::girar(b[5], false, salida),
                    _ => {
                        self.pluma.inclinacion_x = i16::from(b[10] as i8) * 100;
                        self.pluma.inclinacion_y = -i16::from(b[11] as i8) * 100;
                        let x = le(b, 2) | i32::from(b[8]) << 16;
                        let y = le(b, 4) | i32::from(b[9]) << 16;
                        self.lapiz(x, y, le(b, 6), b[1], salida);
                        self.plazo = Some(Instante::ahora().mas(Duracion::desde_ms(SILENCIO_MS)));
                    }
                }
            }
            Protocolo::Ugee => {
                if b[0] != 2 || b.len() < 10 {
                    return;
                }
                if b[1] == 0xf0 {
                    let mut teclas = le(b, 2) as u32;
                    if matches!(self.forma, ARTIST_22R | ARTIST_24) {
                        teclas |= u32::from(b[4] & 0x0f) << 16;
                        match b[7] {
                            16 => Tableta::girar(1, true, salida),
                            32 => Tableta::girar(2, true, salida),
                            v => Tableta::girar(v, false, salida),
                        }
                    } else if self.rueda {
                        Tableta::girar(b[7], false, salida);
                    }
                    self.marcar(teclas, salida);
                } else if b[1] & 0x20 == 0 {
                    self.fuera(salida);
                } else {
                    // En los informes largos la X sigue al final.
                    let x = le(b, 2) | if b.len() >= 12 { le(b, 10) << 16 } else { 0 };
                    self.pluma.borrador = b[1] & 0x08 != 0;
                    self.pluma.inclinacion_x = i16::from(b[8] as i8) * 100;
                    self.pluma.inclinacion_y = i16::from(b[9] as i8) * 100;
                    self.lapiz(x, le(b, 4), le(b, 6) & 0x1fff, b[1], salida);
                }
            }
        }
    }
}

impl Linea for Tableta {
    fn vincular(&self, avisos: &Avisos) -> Result<(), Fallo> {
        self.entrada.vincular(self.aparato.as_ref(), avisos)
    }

    fn confirmar(&self) -> Result<(), Fallo> {
        self.entrada.pedir(self.aparato.as_ref())
    }
}

impl Tactil for Tableta {
    fn linea(&self) -> &dyn Linea {
        self
    }

    fn conexion(&self) -> Conexion {
        Conexion::Usb
    }

    fn aparatos(&self) -> Vec<InfoAparato> {
        let m = self.medidas;
        // Líneas por pulgada a unidades por milímetro.
        let por_mm = m.resolucion.saturating_mul(10) / 254;
        let textos = self.aparato.textos();
        let ficha = Ficha {
            id: LAPIZ,
            clase: clase::TABLETA | clase::LAPIZ,
            nombre: if textos.1.is_empty() { "tableta gráfica" } else { &textos.1 },
            fabricante: self.aparato.fabricante(),
            producto: self.aparato.producto(),
            version: self.aparato.version(),
            medida: Medida { x_max: m.x_max.max(1), y_max: m.y_max.max(1), x_res: por_mm, y_res: por_mm },
            presion: true,
            botones: &TECLAS[..usize::from(self.teclas).min(TECLAS.len())],
            ..Ficha::default()
        };
        let mut a = tactil::aparato(&ficha, Conexion::Usb, &self.aparato.ruta());
        a.capacidades.inclinacion = self.protocolo != Protocolo::V1;
        if self.protocolo == Protocolo::V2 {
            let maximo = self.tira.0 - 1;
            a.capacidades.ejes.push(InfoEje { eje: eje::DIAL, minimo: 0, maximo, zona_muerta: 0, resolucion: 0 });
        }
        if self.protocolo == Protocolo::Teclas {
            a.clase = clase::TECLADO;
            a.capacidades = Capacidades::default();
        }
        let mut lista = alloc::vec![a];
        if self.raton.is_some() {
            let raton = Ficha {
                id: RATON,
                clase: clase::RATON,
                nombre: "ratón de la tableta",
                fabricante: self.aparato.fabricante(),
                producto: self.aparato.producto(),
                botones: &[boton::IZQUIERDO, boton::DERECHO, boton::MEDIO],
                ..Ficha::default()
            };
            lista.push(tactil::aparato(&raton, Conexion::Usb, &self.aparato.ruta()));
        }
        lista
    }

    fn iniciar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        self.pluma = Lapiz::default();
        self.apretadas = 0;
        self.plazo = None;
        self.preguntar(diario)?;
        if self.protocolo != Protocolo::Teclas && (self.medidas.x_max <= 0 || self.medidas.y_max <= 0) {
            return Err(Fallo::protocolo("la tableta dice que no tiene superficie"));
        }
        diario.anotar(self.describir());
        Ok(())
    }

    fn leer(&mut self, salida: &mut Salida) -> Result<(), Fallo> {
        if self.aparato.ausente() {
            return Err(Fallo::ausente("USB"));
        }
        if let Some(b) = self.entrada.recoger(self.aparato.as_ref())? {
            self.informe(&b, salida);
        }
        Ok(())
    }

    fn plazo(&self) -> Option<Instante> {
        self.plazo
    }

    fn vencido(&mut self, _ahora: Instante, salida: &mut Salida) {
        self.fuera(salida);
    }

    fn dormir(&mut self) -> Result<(), Fallo> {
        self.plazo = None;
        self.entrada.soltar(self.aparato.as_ref())?;
        self.aparato.suspender(false)
    }

    fn despertar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        self.aparato.reanudar()?;
        self.iniciar(diario)
    }

    fn describir(&self) -> String {
        format!(
            "tableta {:04x}:{:04x}, interfaz {}, {}x{} y {} niveles de presión, {} teclas",
            self.aparato.fabricante(),
            self.aparato.producto(),
            self.interfaz,
            self.medidas.x_max,
            self.medidas.y_max,
            self.medidas.presion,
            self.teclas
        )
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorEntrada>, Fallo> {
    let Contexto { aparato, avisos, diario, dato, .. } = contexto;
    let mut aparato = match aparato {
        AparatoModulo::Usb(u) => u,
        otro => otro.usb()?,
    };
    let interfaces = aparato.interfaces();
    let Some(i) = interfaces.first() else { return Err(Fallo::no_soportado("la tableta no entrega interfaz")) };
    let Some((punto, paquete)) = i.punto(TipoPunto::Interrupcion, true).map(|p| (p.direccion, p.paquete_maximo)) else {
        return Err(Fallo::protocolo("la interfaz del lápiz no tiene entrada de interrupción"));
    };
    let interfaz = i.numero;
    aparato.tomar_interfaz(interfaz)?;
    let tableta = Tableta {
        entrada: Tuberia::nueva(punto, usize::from(paquete).clamp(12, 64)),
        aparato,
        interfaz,
        forma: dato,
        protocolo: Protocolo::V1,
        medidas: Parametros::default(),
        teclas: 0,
        rueda: false,
        tira: (8, 0),
        pluma: Lapiz::default(),
        apretadas: 0,
        en_alcance: 0,
        raton: None,
        giro: 0,
        plazo: None,
    };
    Montado::arrancar(tableta, avisos, diario)
}
