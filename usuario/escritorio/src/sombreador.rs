//! El sombreador de la persona: una expresión por píxel escrita en la
//! configuración, que se compila a un programa corto de enteros y se corre por
//! tramos. Los valores van en 65536 = 1 y nunca se salen: todo se acota.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use dibujo::entero::{coseno, exp2, log2, seno};

/// Píxeles que se calculan a la vez.
const TRAMO: usize = 64;
const PILA: usize = 24;
const VARIABLES: usize = 32;
const MAX_PASOS: usize = 256;
/// Paréntesis y funciones unos dentro de otros.
const MAX_HONDO: u32 = 32;
const UNO: i64 = 65536;

/// Las que ya vienen puestas; las tres primeras son también la salida.
const DADAS: [&str; 10] = ["rojo", "verde", "azul", "x", "y", "columna", "renglon", "ancho", "alto", "tiempo"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Una {
    Menos,
    Absoluto,
    Seno,
    Coseno,
    Raiz,
    Piso,
    Fraccion,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Dos {
    Suma,
    Resta,
    Por,
    Entre,
    Resto,
    Menor,
    MenorIgual,
    Igual,
    Minimo,
    Maximo,
    Potencia,
    /// 1 si el segundo llega al primero.
    Paso,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tres {
    Mezcla,
    Limitar,
    /// El segundo si el primero no es 0; si no, el tercero.
    Si,
    /// De 0 a 1, suave, entre los dos primeros.
    Suave,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Orden {
    Numero(i32),
    Leer(u8),
    Guardar(u8),
    Una(Una),
    Dos(Dos),
    Tres(Tres),
    /// Un color (16, 8 o 0) del punto a esa distancia, en píxeles.
    Punto(u8),
}

#[derive(Debug, PartialEq, Eq)]
pub struct Programa {
    ordenes: Vec<Orden>,
    /// Mira otros puntos: un cambio en uno toca a los demás.
    pub vecinos: bool,
    /// Cambia solo con el tiempo.
    pub con_tiempo: bool,
}

/// La memoria donde corre, que se pide una vez.
pub struct Taller {
    pila: Box<[[i32; TRAMO]]>,
    variables: Box<[[i32; TRAMO]]>,
}

impl Default for Taller {
    fn default() -> Taller {
        let hacer = |n: usize| alloc::vec![[0; TRAMO]; n].into_boxed_slice();
        Taller { pila: hacer(PILA), variables: hacer(VARIABLES) }
    }
}

/// Lo compuesto, de donde se leen los puntos.
pub struct Cuadro<'a> {
    pub pixeles: &'a [u32],
    pub ancho: i32,
    pub alto: i32,
}

fn acotar(v: i64) -> i32 {
    v.clamp(-(i32::MAX as i64), i32::MAX as i64) as i32
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Trozo<'a> {
    Numero(i32),
    Nombre(&'a str),
    Signo(&'static str),
    Fin,
}

const SIGNOS: [&str; 17] = ["<=", ">=", "==", "+", "-", "*", "/", "%", "(", ")", ",", ";", "=", "<", ">", "[", "]"];

struct Lectura<'a> {
    resto: &'a str,
    ahora: Trozo<'a>,
    nombres: Vec<&'a str>,
    ordenes: Vec<Orden>,
    en_pila: usize,
}

impl<'a> Lectura<'a> {
    fn seguir(&mut self) -> Result<(), String> {
        let t = self.resto.trim_start();
        let Some(c) = t.chars().next() else {
            (self.resto, self.ahora) = ("", Trozo::Fin);
            return Ok(());
        };
        if c.is_ascii_digit() || c == '.' {
            let fin = t.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(t.len());
            let (n, resto) = t.split_at(fin);
            (self.resto, self.ahora) = (resto, Trozo::Numero(numero(n)?));
        } else if c.is_ascii_alphabetic() || c == '_' {
            let fin = t.find(|c: char| !c.is_ascii_alphanumeric() && c != '_').unwrap_or(t.len());
            let (n, resto) = t.split_at(fin);
            (self.resto, self.ahora) = (resto, Trozo::Nombre(n));
        } else {
            let s = SIGNOS.into_iter().find(|s| t.starts_with(s)).ok_or_else(|| format!("«{}» no se entiende", c))?;
            (self.resto, self.ahora) = (&t[s.len()..], Trozo::Signo(s));
        }
        Ok(())
    }

    fn es(&self, s: &str) -> bool {
        matches!(self.ahora, Trozo::Signo(x) if x == s)
    }

    fn pedir(&mut self, s: &str) -> Result<(), String> {
        if !self.es(s) {
            return Err(format!("falta «{}»", s));
        }
        self.seguir()
    }

    /// `quita` y `pone`: lo que hace con la pila.
    fn dar(&mut self, o: Orden, quita: usize, pone: usize) -> Result<(), String> {
        self.en_pila = self.en_pila.saturating_sub(quita) + pone;
        if self.en_pila > PILA || self.ordenes.len() >= MAX_PASOS {
            return Err(String::from("el programa es demasiado largo"));
        }
        self.ordenes.push(o);
        Ok(())
    }

    fn comparar(&mut self, hondo: u32) -> Result<(), String> {
        if hondo > MAX_HONDO {
            return Err(String::from("hay demasiados paréntesis unos dentro de otros"));
        }
        self.sumar(hondo)?;
        for (s, o, al_reves) in [
            ("<=", Dos::MenorIgual, false),
            (">=", Dos::Menor, true),
            ("==", Dos::Igual, false),
            ("<", Dos::Menor, false),
            (">", Dos::MenorIgual, true),
        ] {
            if self.es(s) {
                self.seguir()?;
                self.sumar(hondo)?;
                self.dar(Orden::Dos(o), 2, 1)?;
                // `a >= b` es que no sea `a < b`.
                if al_reves {
                    self.dar(Orden::Numero(0), 0, 1)?;
                    self.dar(Orden::Dos(Dos::Igual), 2, 1)?;
                }
                break;
            }
        }
        Ok(())
    }

    fn sumar(&mut self, hondo: u32) -> Result<(), String> {
        self.multiplicar(hondo)?;
        loop {
            let o = if self.es("+") {
                Dos::Suma
            } else if self.es("-") {
                Dos::Resta
            } else {
                return Ok(());
            };
            self.seguir()?;
            self.multiplicar(hondo)?;
            self.dar(Orden::Dos(o), 2, 1)?;
        }
    }

    fn multiplicar(&mut self, hondo: u32) -> Result<(), String> {
        self.uno(hondo)?;
        loop {
            let o = if self.es("*") {
                Dos::Por
            } else if self.es("/") {
                Dos::Entre
            } else if self.es("%") {
                Dos::Resto
            } else {
                return Ok(());
            };
            self.seguir()?;
            self.uno(hondo)?;
            self.dar(Orden::Dos(o), 2, 1)?;
        }
    }

    fn uno(&mut self, hondo: u32) -> Result<(), String> {
        if hondo > MAX_HONDO {
            return Err(String::from("hay demasiados paréntesis unos dentro de otros"));
        }
        match self.ahora {
            Trozo::Numero(n) => {
                self.seguir()?;
                self.dar(Orden::Numero(n), 0, 1)
            }
            Trozo::Signo("-") => {
                self.seguir()?;
                self.uno(hondo + 1)?;
                self.dar(Orden::Una(Una::Menos), 1, 1)
            }
            Trozo::Signo("(") => {
                self.seguir()?;
                self.comparar(hondo + 1)?;
                self.pedir(")")
            }
            Trozo::Nombre(n) => {
                self.seguir()?;
                if self.es("(") {
                    return self.funcion(n, hondo);
                }
                let k = self.nombres.iter().position(|x| *x == n).ok_or_else(|| format!("«{}» no tiene valor todavía", n))?;
                self.dar(Orden::Leer(k as u8), 0, 1)
            }
            _ => Err(String::from("falta un valor")),
        }
    }

    fn funcion(&mut self, nombre: &str, hondo: u32) -> Result<(), String> {
        let (o, cuantos) = match nombre {
            "abs" => (Orden::Una(Una::Absoluto), 1),
            "seno" => (Orden::Una(Una::Seno), 1),
            "coseno" => (Orden::Una(Una::Coseno), 1),
            "raiz" => (Orden::Una(Una::Raiz), 1),
            "piso" => (Orden::Una(Una::Piso), 1),
            "fraccion" => (Orden::Una(Una::Fraccion), 1),
            "minimo" => (Orden::Dos(Dos::Minimo), 2),
            "maximo" => (Orden::Dos(Dos::Maximo), 2),
            "potencia" => (Orden::Dos(Dos::Potencia), 2),
            "paso" => (Orden::Dos(Dos::Paso), 2),
            "mezcla" => (Orden::Tres(Tres::Mezcla), 3),
            "limitar" => (Orden::Tres(Tres::Limitar), 3),
            "si" => (Orden::Tres(Tres::Si), 3),
            "suave" => (Orden::Tres(Tres::Suave), 3),
            "rojo_en" => (Orden::Punto(16), 2),
            "verde_en" => (Orden::Punto(8), 2),
            "azul_en" => (Orden::Punto(0), 2),
            _ => return Err(format!("no hay una función «{}»", nombre)),
        };
        self.pedir("(")?;
        for i in 0..cuantos {
            if i != 0 {
                self.pedir(",")?;
            }
            self.comparar(hondo + 1)?;
        }
        self.pedir(")")?;
        self.dar(o, cuantos, 1)
    }
}

/// `0.25` en 65536 = 1.
fn numero(t: &str) -> Result<i32, String> {
    let mal = || format!("«{}» no es un número de 0 a 32767", t);
    let (entera, parte) = t.split_once('.').unwrap_or((t, ""));
    let n: i64 = if entera.is_empty() { 0 } else { entera.parse().map_err(|_| mal())? };
    if n > 32767 || parte.contains('.') || (entera.is_empty() && parte.is_empty()) {
        return Err(mal());
    }
    let (mut f, mut d) = (0i64, 1i64);
    for b in parte.bytes().take(6) {
        (f, d) = (f * 10 + i64::from(b - b'0'), d * 10);
    }
    Ok(acotar(n * UNO + f * UNO / d))
}

impl Programa {
    /// `rojo = rojo * 0.9; linea = seno(y * 200); verde = verde * linea`.
    pub fn compilar(texto: &str) -> Result<Programa, String> {
        let mut l = Lectura { resto: texto, ahora: Trozo::Fin, nombres: DADAS.to_vec(), ordenes: Vec::new(), en_pila: 0 };
        l.seguir()?;
        while l.ahora != Trozo::Fin {
            if l.es(";") {
                l.seguir()?;
                continue;
            }
            let Trozo::Nombre(n) = l.ahora else { return Err(String::from("se esperaba «nombre = expresión»")) };
            l.seguir()?;
            l.pedir("=")?;
            l.comparar(0)?;
            let k = match l.nombres.iter().position(|x| *x == n) {
                Some(k) if (3..DADAS.len()).contains(&k) => return Err(format!("«{}» no se puede cambiar", n)),
                Some(k) => k,
                None if l.nombres.len() < VARIABLES => {
                    l.nombres.push(n);
                    l.nombres.len() - 1
                }
                None => return Err(String::from("hay demasiados nombres")),
            };
            l.dar(Orden::Guardar(k as u8), 1, 0)?;
            if l.ahora != Trozo::Fin && !l.es(";") {
                return Err(String::from("falta «;» entre dos expresiones"));
            }
        }
        let tiempo = DADAS.len() as u8 - 1;
        Ok(Programa {
            vecinos: l.ordenes.iter().any(|o| matches!(o, Orden::Punto(_))),
            con_tiempo: l.ordenes.contains(&Orden::Leer(tiempo)),
            ordenes: l.ordenes,
        })
    }

    pub fn vacio(&self) -> bool {
        self.ordenes.is_empty()
    }

    /// Cambia `fila`, que son puntos del cuadro desde `(x, y)`. `ms`, el tiempo.
    pub fn renglon(&self, t: &mut Taller, cuadro: &Cuadro<'_>, fila: &mut [u32], x: i32, y: i32, ms: u64) {
        let (ancho, alto) = (cuadro.ancho.max(1), cuadro.alto.max(1));
        // Da la vuelta cada mil segundos: cabe siempre.
        let tiempo = acotar((ms % 1_000_000) as i64 * UNO / 1000);
        for (n, tramo) in fila.chunks_mut(TRAMO).enumerate() {
            let x = x + (n * TRAMO) as i32;
            let largo = tramo.len();
            for (i, p) in tramo.iter().enumerate() {
                let canal = |de: u32| {
                    let c = (*p >> de & 0xff) as i32;
                    c * 257 + (c >> 7)
                };
                let columna = x + i as i32;
                t.variables[0][i] = canal(16);
                t.variables[1][i] = canal(8);
                t.variables[2][i] = canal(0);
                t.variables[3][i] = (i64::from(columna) * UNO / i64::from(ancho)) as i32;
                t.variables[5][i] = columna.clamp(0, 32767) << 16;
            }
            t.variables[4][..largo].fill((i64::from(y) * UNO / i64::from(alto)) as i32);
            t.variables[6][..largo].fill(y.clamp(0, 32767) << 16);
            t.variables[7][..largo].fill(ancho.min(32767) << 16);
            t.variables[8][..largo].fill(alto.min(32767) << 16);
            t.variables[9][..largo].fill(tiempo);
            self.correr(t, cuadro, largo, x, y);
            for (i, p) in tramo.iter_mut().enumerate() {
                let canal = |k: usize| ((t.variables[k][i].clamp(0, 65536) * 255 + 32768) >> 16) as u32;
                *p = 0xff00_0000 | canal(0) << 16 | canal(1) << 8 | canal(2);
            }
        }
    }

    fn correr(&self, t: &mut Taller, cuadro: &Cuadro<'_>, largo: usize, x: i32, y: i32) {
        // `compilar` comprobó que la pila nunca se pasa ni se vacía.
        let mut n = 0;
        for o in &self.ordenes {
            match *o {
                Orden::Numero(v) => {
                    t.pila[n][..largo].fill(v);
                    n += 1;
                }
                Orden::Leer(k) => {
                    t.pila[n] = t.variables[k as usize];
                    n += 1;
                }
                Orden::Guardar(k) => {
                    n -= 1;
                    t.variables[k as usize] = t.pila[n];
                }
                Orden::Una(f) => {
                    for v in &mut t.pila[n - 1][..largo] {
                        *v = una(f, *v);
                    }
                }
                Orden::Dos(f) => {
                    n -= 1;
                    let (abajo, arriba) = t.pila.split_at_mut(n);
                    for (a, b) in abajo[n - 1][..largo].iter_mut().zip(&arriba[0]) {
                        *a = dos(f, *a, *b);
                    }
                }
                Orden::Tres(f) => {
                    n -= 2;
                    let (abajo, arriba) = t.pila.split_at_mut(n);
                    for (i, a) in abajo[n - 1][..largo].iter_mut().enumerate() {
                        *a = tres(f, *a, arriba[0][i], arriba[1][i]);
                    }
                }
                Orden::Punto(de) => {
                    n -= 1;
                    let (abajo, arriba) = t.pila.split_at_mut(n);
                    for (i, a) in abajo[n - 1][..largo].iter_mut().enumerate() {
                        let cx = (x + i as i32 + (*a >> 16)).clamp(0, cuadro.ancho - 1);
                        let cy = (y + (arriba[0][i] >> 16)).clamp(0, cuadro.alto - 1);
                        let p = cuadro.pixeles.get(cy as usize * cuadro.ancho as usize + cx as usize).copied().unwrap_or(0);
                        let c = (p >> de & 0xff) as i32;
                        *a = c * 257 + (c >> 7);
                    }
                }
            }
        }
    }
}

fn una(f: Una, v: i32) -> i32 {
    match f {
        Una::Menos => -v,
        Una::Absoluto => v.abs(),
        Una::Seno => seno(v),
        Una::Coseno => coseno(v),
        Una::Raiz => acotar(((v.max(0) as u64) << 16).isqrt() as i64),
        Una::Piso => v & !0xffff,
        Una::Fraccion => v & 0xffff,
    }
}

fn dos(f: Dos, a: i32, b: i32) -> i32 {
    let (x, y) = (i64::from(a), i64::from(b));
    let verdad = |c: bool| if c { 65536 } else { 0 };
    match f {
        Dos::Suma => acotar(x + y),
        Dos::Resta => acotar(x - y),
        Dos::Por => acotar((x * y) >> 16),
        Dos::Entre => if b == 0 { 0 } else { acotar((x << 16) / y) },
        Dos::Resto => if b == 0 { 0 } else { acotar(x.rem_euclid(y)) },
        Dos::Menor => verdad(a < b),
        Dos::MenorIgual => verdad(a <= b),
        Dos::Igual => verdad(a == b),
        Dos::Minimo => a.min(b),
        Dos::Maximo => a.max(b),
        Dos::Potencia => {
            if a <= 0 {
                return 0;
            }
            let l = (i64::from(log2(a as u32)) * y) >> 16;
            acotar(i64::from(exp2(l.clamp(-(32 << 16), 15 << 16) as i32)))
        }
        Dos::Paso => verdad(b >= a),
    }
}

fn tres(f: Tres, a: i32, b: i32, c: i32) -> i32 {
    let (x, y, z) = (i64::from(a), i64::from(b), i64::from(c));
    match f {
        Tres::Mezcla => acotar(x + (((y - x) * z.clamp(0, UNO)) >> 16)),
        Tres::Limitar => a.max(b).min(c),
        Tres::Si => if a != 0 { b } else { c },
        Tres::Suave => {
            if a == b {
                return if c >= b { 65536 } else { 0 };
            }
            let t = (((z - x) << 16) / (y - x)).clamp(0, UNO);
            (((t * t) >> 16) * (3 * UNO - 2 * t) >> 16) as i32
        }
    }
}
