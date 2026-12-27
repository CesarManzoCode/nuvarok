//! Los sombreadores incluidos, ensamblados aquí: órdenes de 128 bits, iguales de
//! Turing a Blackwell salvo la de leer una textura. Cada uno va detrás de un
//! encabezado de 32 palabras que dice qué lee y qué da.

use alloc::vec::Vec;

/// Registros que se declaran: los que usan y dos que se queda la gráfica.
pub const REGISTROS: u32 = 32;
/// Lo que mide el encabezado, en bytes.
pub const LARGO_ENCABEZADO: usize = 0x80;

/// Lo que un dibujo les pasa, en el búfer de constantes 0: la matriz por
/// columnas, el color y qué textura y muestreador se usan.
pub const COLOR: u16 = 64;
pub const TEXTURA: u16 = 80;
pub const PALABRAS_CONSTANTES: usize = 21;

/// Lugares de los atributos.
const POSICION: u16 = 0x70;
const INVERSO_W: u16 = 0x7c;
const GENERICO: u16 = 0x80;

const CERO: u8 = 255;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cual {
    Vertices,
    Color,
    /// La textura sin su alfa.
    Textura,
    TexturaAlfa,
}

impl Cual {
    pub const TODOS: [Cual; 4] = [Cual::Vertices, Cual::Color, Cual::Textura, Cual::TexturaAlfa];
}

/// Una orden mientras se arma.
#[derive(Clone, Copy)]
struct Orden(u128);

impl Orden {
    /// Sin condición: el predicado 7 siempre es cierto.
    fn nueva(codigo: u16) -> Orden {
        Orden(u128::from(codigo) | 7 << 12)
    }

    fn con(self, bit: u32, valor: u32) -> Orden {
        Orden(self.0 | u128::from(valor) << bit)
    }

    fn destino(self, r: u8) -> Orden {
        self.con(16, u32::from(r))
    }

    /// El segundo operando, leído del búfer de constantes 0.
    fn constante(self, byte: u16) -> Orden {
        self.con(38, u32::from(byte))
    }
}

/// Los que tardan un tiempo que no se sabe avisan con una barrera.
const ESCRITO: u32 = 0;
const LEIDO: u32 = 1;
const NINGUNA: u32 = 7;
/// Los de tiempo fijo terminan de sobra en esto.
const RETRASO: u32 = 15;

struct Ensamblador {
    ordenes: Vec<u128>,
    /// La lectura de texturas de Blackwell.
    nueva: bool,
    abiertas: u32,
    espera: u32,
}

impl Ensamblador {
    fn emitir(&mut self, o: Orden, retraso: u32, escribe: u32, lee: u32) {
        let o = o.con(105, retraso).con(110, escribe).con(113, lee).con(116, self.espera);
        self.espera = 0;
        for b in [escribe, lee] {
            if b != NINGUNA {
                self.abiertas |= 1 << b;
            }
        }
        self.ordenes.push(o.0);
    }

    fn fija(&mut self, o: Orden) {
        self.emitir(o, RETRASO, NINGUNA, NINGUNA);
    }

    fn variable(&mut self, o: Orden) {
        self.emitir(o, 2, ESCRITO, NINGUNA);
    }

    /// Lo que sigue espera a todo lo anterior, tarde lo que tarde.
    fn asentar(&mut self) {
        self.espera = self.abiertas;
        self.abiertas = 0;
        self.fija(Orden::nueva(0x918));
    }

    fn leer_atributo(&mut self, d: u8, en: u16, cuantos: u32) {
        let o = Orden::nueva(0x321).destino(d).con(24, u32::from(CERO)).con(32, u32::from(CERO));
        self.variable(o.con(40, u32::from(en)).con(74, cuantos - 1));
    }

    fn dar_atributo(&mut self, r: u8, en: u16, cuantos: u32) {
        let o = Orden::nueva(0x322).con(24, u32::from(CERO)).con(32, u32::from(r)).con(64, u32::from(CERO));
        self.emitir(o.con(40, u32::from(en)).con(74, cuantos - 1), 2, NINGUNA, LEIDO);
    }

    /// El valor de un atributo en el píxel, todavía dividido entre w.
    fn interpolar(&mut self, d: u8, en: u16) {
        let o = Orden::nueva(0x326).destino(d).con(32, u32::from(CERO));
        self.variable(o.con(64, u32::from(en >> 2)).con(81, 7));
    }

    fn inverso(&mut self, d: u8, a: u8) {
        self.variable(Orden::nueva(0x108 | 1 << 9).destino(d).con(32, u32::from(a)).con(74, 4));
    }

    fn multiplicar(&mut self, d: u8, a: u8, b: u8, hacia_cero: bool) {
        let o = Orden::nueva(0x020 | 1 << 9).destino(d).con(24, u32::from(a)).con(32, u32::from(b)).con(64, u32::from(CERO));
        self.fija(o.con(78, if hacia_cero { 3 } else { 0 }).con(84, 4));
    }

    fn multiplicar_constante(&mut self, d: u8, a: u8, byte: u16) {
        let o = Orden::nueva(0x020 | 5 << 9).destino(d).con(24, u32::from(a)).constante(byte).con(64, u32::from(CERO));
        self.fija(o.con(84, 4));
    }

    /// d = a × constante + c.
    fn sumar_producto(&mut self, d: u8, a: u8, byte: u16, c: u8) {
        self.fija(Orden::nueva(0x023 | 5 << 9).destino(d).con(24, u32::from(a)).constante(byte).con(64, u32::from(c)));
    }

    fn mover(&mut self, d: u8, a: u8) {
        self.fija(Orden::nueva(0x002 | 1 << 9).destino(d).con(32, u32::from(a)).con(72, 0xf));
    }

    fn mover_constante(&mut self, d: u8, byte: u16) {
        self.fija(Orden::nueva(0x002 | 5 << 9).destino(d).constante(byte).con(72, 0xf));
    }

    /// Rojo y verde quedan en `d` y el siguiente; azul y alfa, en los otros dos.
    /// Las coordenadas están en `donde` y el siguiente.
    fn leer_textura(&mut self, d: u8, donde: u8, cual: u8) {
        let o = Orden::nueva(if self.nueva { 0xd61 } else { 0x361 }).destino(d).con(64, u32::from(d) + 2);
        let o = o.con(24, u32::from(donde)).con(32, u32::from(cual));
        // De dos dimensiones, los cuatro colores, sin condición de falla.
        let o = o.con(61, 1).con(72, 0xf).con(81, 7).con(84, 1);
        // Siempre el nivel 0.
        let o = if self.nueva { o.con(91, 1).con(40, 0xff).con(48, 0xff).con(59, 1) } else { o.con(59, 1).con(87, 1) };
        self.variable(o);
    }

    fn salir(&mut self) {
        self.fija(Orden::nueva(0x94d).con(87, 7));
    }
}

fn poner_bits(e: &mut [u32; 32], desde: usize, valor: u32) {
    let v = u64::from(valor) << (desde % 32);
    for (n, parte) in [v as u32, (v >> 32) as u32].into_iter().enumerate() {
        if let Some(p) = e.get_mut(desde / 32 + n) {
            *p |= parte;
        }
    }
}

fn encabezado(cual: Cual) -> [u32; 32] {
    let mut e = [0; 32];
    // Versión 4 del encabezado y 1 del código.
    let comun = 4 << 5 | 1 << 17;
    if cual == Cual::Vertices {
        poner_bits(&mut e, 0, comun | 1 | 1 << 10);
        // Lee posición, color y coordenadas.
        poner_bits(&mut e, 192, 0x3ff);
        // Da la posición, el color y las coordenadas.
        poner_bits(&mut e, 400, 0xf << 28);
        poner_bits(&mut e, 432, 0x3f);
        poner_bits(&mut e, 140, u32::from(POSICION / 4));
        poner_bits(&mut e, 152, u32::from((GENERICO + 0x18 - 1) / 4));
    } else {
        poner_bits(&mut e, 0, comun | 2 | 5 << 10 | 1 << 14);
        // Lee w, y con perspectiva el color y las coordenadas.
        poner_bits(&mut e, 160, 1 << 31);
        poner_bits(&mut e, 192, if cual == Cual::Color { 0xaa } else { 0xaaa });
        // Da los cuatro colores del primer destino.
        poner_bits(&mut e, 576, 0xf);
    }
    e
}

fn vertices(a: &mut Ensamblador) {
    a.leer_atributo(0, GENERICO, 4);
    a.leer_atributo(4, GENERICO + 0x10, 4);
    a.leer_atributo(8, GENERICO + 0x20, 2);
    a.asentar();
    for columna in 0..4u8 {
        for fila in 0..4u8 {
            let byte = u16::from(columna * 4 + fila) * 4;
            if columna == 0 {
                a.multiplicar_constante(12 + fila, 0, byte);
            } else {
                a.sumar_producto(12 + fila, columna, byte, 12 + fila);
            }
        }
    }
    for c in 0..4u8 {
        a.multiplicar_constante(16 + c, 4 + c, COLOR + u16::from(c) * 4);
    }
    a.asentar();
    a.dar_atributo(12, POSICION, 4);
    a.dar_atributo(16, GENERICO, 4);
    a.dar_atributo(8, GENERICO + 0x10, 2);
    a.asentar();
}

/// El color queda en los registros 8 a 11 y las coordenadas en 4 y 5.
fn pixeles(a: &mut Ensamblador, cual: Cual) {
    let con_textura = cual != Cual::Color;
    a.interpolar(6, INVERSO_W);
    for c in 0..4u8 {
        a.interpolar(8 + c, GENERICO + u16::from(c) * 4);
    }
    if con_textura {
        a.interpolar(4, GENERICO + 0x10);
        a.interpolar(5, GENERICO + 0x14);
    }
    a.asentar();
    a.inverso(6, 6);
    a.asentar();
    for c in 0..4u8 {
        a.multiplicar(8 + c, 8 + c, 6, true);
    }
    if con_textura {
        a.multiplicar(4, 4, 6, true);
        a.multiplicar(5, 5, 6, true);
        a.mover_constante(7, TEXTURA);
        a.asentar();
        a.leer_textura(0, 4, 7);
        a.asentar();
    }
    for c in 0..4u8 {
        if con_textura && (c < 3 || cual == Cual::TexturaAlfa) {
            a.multiplicar(c, c, 8 + c, false);
        } else {
            a.mover(c, 8 + c);
        }
    }
    a.asentar();
}

/// El sombreador entero, encabezado y código. `nueva`: Blackwell.
pub fn armar(cual: Cual, nueva: bool) -> Vec<u32> {
    let mut a = Ensamblador { ordenes: Vec::new(), nueva, abiertas: 0, espera: 0 };
    match cual {
        Cual::Vertices => vertices(&mut a),
        _ => pixeles(&mut a, cual),
    }
    a.salir();
    let mut palabras = encabezado(cual).to_vec();
    for o in a.ordenes {
        palabras.extend([o as u32, (o >> 32) as u32, (o >> 64) as u32, (o >> 96) as u32]);
    }
    palabras
}
