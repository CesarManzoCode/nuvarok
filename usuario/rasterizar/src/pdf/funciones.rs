//! Las funciones de PDF (§7.10): muestreadas (tipo 0), exponenciales (2), cosidas
//! (3) y de calculadora (4).

use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use super::documento::Documento;
use super::objetos::{Lexico, Objeto};
use crate::numeros::{absoluto, arcotangente2, coseno, logaritmo, piso, potencia, raiz, redondear, seno, techo, truncar};

pub enum Funcion {
    Muestras { dominio: Vec<f64>, rango: Vec<f64>, tamanos: Vec<usize>, bits: u32, codificar: Vec<f64>, descodificar: Vec<f64>, datos: Vec<u8> },
    Exponencial { dominio: Vec<f64>, c0: Vec<f64>, c1: Vec<f64>, n: f64 },
    Cosida { dominio: Vec<f64>, partes: Vec<Funcion>, limites: Vec<f64>, codificar: Vec<f64> },
    Calculadora { dominio: Vec<f64>, rango: Vec<f64>, programa: Vec<Paso> },
    /// Una lista de funciones de una salida cada una.
    Juntas(Vec<Funcion>),
}

#[derive(Clone)]
pub enum Paso {
    Numero(f64),
    Logico(bool),
    Operador(Rc<str>),
    Bloque(Rc<Vec<Paso>>),
}

fn mal() -> String {
    String::from("función de PDF dañada")
}

/// Lee una función (o una lista de ellas).
pub fn leer(doc: &Documento, o: &Objeto, hondura: u32) -> Result<Funcion, String> {
    if hondura > 8 {
        return Err(mal());
    }
    let o = doc.resolver(o);
    if let Some(l) = o.lista() {
        return Ok(Funcion::Juntas(l.iter().take(32).map(|f| leer(doc, f, hondura + 1)).collect::<Result<_, _>>()?));
    }
    let d = o.dicc().ok_or_else(mal)?;
    let de = |k: &str| doc.numeros(&doc.de(d, k));
    let dominio = de("Domain");
    if dominio.len() < 2 || dominio.len() > 64 {
        return Err(mal());
    }
    let rango = de("Range");
    match doc.de(d, "FunctionType").entero().ok_or_else(mal)? {
        0 => {
            let Objeto::Flujo(f) = &o else { return Err(mal()) };
            let datos = doc.datos(f)?.bytes;
            let m = dominio.len() / 2;
            let tamanos: Vec<usize> = de("Size").iter().map(|&s| (s.max(1.0) as usize).min(1 << 16)).collect();
            let bits = doc.de(d, "BitsPerSample").entero().unwrap_or(8).clamp(1, 32) as u32;
            if tamanos.len() < m || m > 8 || rango.len() < 2 || rango.len() > 64 {
                return Err(mal());
            }
            let codificar = match de("Encode") {
                v if v.len() >= 2 * m => v,
                _ => tamanos.iter().flat_map(|&s| [0.0, (s - 1) as f64]).collect(),
            };
            let descodificar = match de("Decode") {
                v if v.len() >= rango.len() => v,
                _ => rango.clone(),
            };
            Ok(Funcion::Muestras { dominio, rango, tamanos, bits, codificar, descodificar, datos })
        }
        2 => {
            let c0 = Some(de("C0")).filter(|v| !v.is_empty()).unwrap_or_else(|| alloc::vec![0.0]);
            let c1 = Some(de("C1")).filter(|v| !v.is_empty()).unwrap_or_else(|| alloc::vec![1.0]);
            Ok(Funcion::Exponencial { dominio, c0, c1, n: doc.de(d, "N").numero().unwrap_or(1.0) })
        }
        3 => {
            let lista = doc.de(d, "Functions");
            let partes: Vec<Funcion> =
                lista.lista().ok_or_else(mal)?.iter().take(256).map(|f| leer(doc, f, hondura + 1)).collect::<Result<_, _>>()?;
            let (limites, codificar) = (de("Bounds"), de("Encode"));
            if partes.is_empty() || limites.len() + 1 < partes.len() || codificar.len() < 2 * partes.len() {
                return Err(mal());
            }
            Ok(Funcion::Cosida { dominio, partes, limites, codificar })
        }
        4 => {
            let Objeto::Flujo(f) = &o else { return Err(mal()) };
            let datos = doc.datos(f)?.bytes;
            let mut l = Lexico::nuevo(&datos, 0);
            // La llave de fuera.
            while let Some(o) = l.objeto() {
                if matches!(&o, Objeto::Palabra(p) if &**p == "{") {
                    break;
                }
            }
            let programa = bloque(&mut l, 0);
            if rango.len() < 2 {
                return Err(mal());
            }
            Ok(Funcion::Calculadora { dominio, rango, programa })
        }
        _ => Err(mal()),
    }
}

fn bloque(l: &mut Lexico, hondura: u32) -> Vec<Paso> {
    let mut v = Vec::new();
    while let Some(o) = l.objeto() {
        if v.len() > 10_000 {
            break;
        }
        match o {
            Objeto::Entero(n) => v.push(Paso::Numero(n as f64)),
            Objeto::Real(n) => v.push(Paso::Numero(n)),
            Objeto::Logico(b) => v.push(Paso::Logico(b)),
            Objeto::Palabra(p) if &*p == "{" && hondura < 16 => v.push(Paso::Bloque(Rc::new(bloque(l, hondura + 1)))),
            Objeto::Palabra(p) if &*p == "}" => break,
            Objeto::Palabra(p) => v.push(Paso::Operador(p)),
            _ => {}
        }
    }
    v
}

fn acotar(v: f64, par: &[f64], i: usize) -> f64 {
    match (par.get(2 * i), par.get(2 * i + 1)) {
        (Some(&a), Some(&b)) => v.max(a.min(b)).min(a.max(b)),
        _ => v,
    }
}

fn interpolar(x: f64, a: f64, b: f64, c: f64, d: f64) -> f64 {
    if a == b { c } else { c + (x - a) * (d - c) / (b - a) }
}

impl Funcion {
    pub fn evaluar(&self, x: &[f64], salida: &mut Vec<f64>) {
        salida.clear();
        self.agregar(x, salida);
    }

    fn agregar(&self, x: &[f64], salida: &mut Vec<f64>) {
        match self {
            Funcion::Juntas(fs) => {
                for f in fs {
                    f.agregar(x, salida);
                }
            }
            Funcion::Exponencial { dominio, c0, c1, n } => {
                let v = acotar(x.first().copied().unwrap_or(0.0), dominio, 0);
                let p = if v <= 0.0 { if *n == 0.0 { 1.0 } else { 0.0 } } else { potencia(v, *n) };
                salida.extend(c0.iter().zip(c1).map(|(a, b)| a + p * (b - a)));
            }
            Funcion::Cosida { dominio, partes, limites, codificar } => {
                let v = acotar(x.first().copied().unwrap_or(0.0), dominio, 0);
                let k = limites.iter().take(partes.len() - 1).take_while(|&&l| v >= l).count();
                let desde = if k == 0 { dominio[0] } else { limites[k - 1] };
                let hasta = if k + 1 >= partes.len() { dominio[1] } else { limites[k] };
                let e = interpolar(v, desde, hasta, codificar[2 * k], codificar[2 * k + 1]);
                partes[k].agregar(&[e], salida);
            }
            Funcion::Muestras { dominio, rango, tamanos, bits, codificar, descodificar, datos } => {
                let m = dominio.len() / 2;
                let n = rango.len() / 2;
                // La celda y la fracción en cada entrada.
                let mut base = [0usize; 8];
                let mut fraccion = [0.0f64; 8];
                for i in 0..m.min(8) {
                    let v = acotar(x.get(i).copied().unwrap_or(0.0), dominio, i);
                    let e = interpolar(v, dominio[2 * i], dominio[2 * i + 1], codificar[2 * i], codificar[2 * i + 1]);
                    let e = e.max(0.0).min((tamanos[i] - 1) as f64);
                    base[i] = e as usize;
                    fraccion[i] = e - base[i] as f64;
                }
                let muestra = |indice: usize| -> f64 {
                    let bits = *bits as usize;
                    let desde = indice.saturating_mul(bits);
                    let mut v = 0u64;
                    for k in desde..desde.saturating_add(bits) {
                        let b = datos.get(k / 8).map_or(0, |b| u64::from(b >> (7 - k % 8)) & 1);
                        v = v << 1 | b;
                    }
                    v as f64 / ((1u64 << bits) - 1) as f64
                };
                for j in 0..n {
                    let mut suma = 0.0;
                    for esquina in 0..1usize << m.min(8) {
                        let (mut peso, mut indice, mut paso) = (1.0, 0usize, 1usize);
                        for i in 0..m.min(8) {
                            let arriba = esquina >> i & 1 == 1;
                            peso *= if arriba { fraccion[i] } else { 1.0 - fraccion[i] };
                            indice = indice.saturating_add((base[i] + usize::from(arriba)).min(tamanos[i] - 1).saturating_mul(paso));
                            paso = paso.saturating_mul(tamanos[i]);
                        }
                        if peso > 0.0 {
                            suma += peso * muestra(indice.saturating_mul(n).saturating_add(j));
                        }
                    }
                    let v = interpolar(suma, 0.0, 1.0, descodificar[2 * j], descodificar[2 * j + 1]);
                    salida.push(acotar(v, rango, j));
                }
            }
            Funcion::Calculadora { dominio, rango, programa } => {
                let mut pila: Vec<Valor> =
                    x.iter().enumerate().take(dominio.len() / 2).map(|(i, &v)| Valor::N(acotar(v, dominio, i))).collect();
                let mut pasos = 0;
                calcular(programa, &mut pila, &mut pasos);
                let n = rango.len() / 2;
                let desde = pila.len().saturating_sub(n);
                for i in 0..n {
                    let v = pila.get(desde + i).map_or(0.0, |v| v.numero());
                    salida.push(acotar(v, rango, i));
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Valor<'a> {
    N(f64),
    L(bool),
    B(&'a [Paso]),
}

impl Valor<'_> {
    fn numero(self) -> f64 {
        match self {
            Valor::N(n) => n,
            Valor::L(b) => f64::from(u8::from(b)),
            Valor::B(_) => 0.0,
        }
    }

    fn cierto(self) -> bool {
        match self {
            Valor::L(b) => b,
            v => v.numero() != 0.0,
        }
    }
}

fn calcular<'a>(programa: &'a [Paso], pila: &mut Vec<Valor<'a>>, pasos: &mut u32) {
    for p in programa {
        *pasos += 1;
        if *pasos > 100_000 || pila.len() > 1000 {
            return;
        }
        match p {
            Paso::Numero(n) => pila.push(Valor::N(*n)),
            Paso::Logico(b) => pila.push(Valor::L(*b)),
            Paso::Bloque(b) => pila.push(Valor::B(b)),
            Paso::Operador(op) => operar(op, pila, pasos),
        }
    }
}

fn operar<'a>(op: &str, pila: &mut Vec<Valor<'a>>, pasos: &mut u32) {
    let sacar = |p: &mut Vec<Valor<'a>>| p.pop().unwrap_or(Valor::N(0.0));
    let grados = core::f64::consts::PI / 180.0;
    match op {
        "if" => {
            let b = sacar(pila);
            let c = sacar(pila);
            if let (Valor::B(b), true) = (b, c.cierto()) {
                calcular(b, pila, pasos);
            }
        }
        "ifelse" => {
            let no = sacar(pila);
            let si = sacar(pila);
            let c = sacar(pila);
            if let Valor::B(b) = if c.cierto() { si } else { no } {
                calcular(b, pila, pasos);
            }
        }
        "dup" => {
            if let Some(&v) = pila.last() {
                pila.push(v);
            }
        }
        "pop" => {
            pila.pop();
        }
        "exch" => {
            let n = pila.len();
            if n >= 2 {
                pila.swap(n - 1, n - 2);
            }
        }
        "copy" => {
            let n = sacar(pila).numero().max(0.0) as usize;
            if n <= pila.len() && n <= 100 {
                let desde = pila.len() - n;
                pila.extend_from_within(desde..);
            }
        }
        "index" => {
            let n = sacar(pila).numero().max(0.0) as usize;
            let v = pila.len().checked_sub(n.saturating_add(1)).map_or(Valor::N(0.0), |k| pila[k]);
            pila.push(v);
        }
        "roll" => {
            let j = sacar(pila).numero() as i64;
            let n = sacar(pila).numero().max(0.0) as usize;
            let largo = pila.len();
            if n > 0 && n <= largo {
                pila[largo - n..].rotate_right(j.rem_euclid(n as i64) as usize);
            }
        }
        "true" => pila.push(Valor::L(true)),
        "false" => pila.push(Valor::L(false)),
        "abs" | "neg" | "ceiling" | "floor" | "round" | "truncate" | "cvi" | "cvr" | "sqrt" | "sin" | "cos" | "ln" | "log" => {
            let a = sacar(pila).numero();
            pila.push(Valor::N(match op {
                "abs" => absoluto(a),
                "neg" => -a,
                "ceiling" => techo(a),
                "floor" => piso(a),
                "round" => redondear(a),
                "truncate" | "cvi" => truncar(a),
                "sqrt" => raiz(a.max(0.0)),
                "sin" => seno(a * grados),
                "cos" => coseno(a * grados),
                "ln" => logaritmo(a),
                "log" => logaritmo(a) / core::f64::consts::LN_10,
                _ => a,
            }));
        }
        "not" => {
            let a = sacar(pila);
            pila.push(match a {
                Valor::L(b) => Valor::L(!b),
                v => Valor::N(!(v.numero() as i64) as f64),
            });
        }
        _ => {
            let b = sacar(pila);
            let a = sacar(pila);
            let logicos = matches!((a, b), (Valor::L(_), Valor::L(_)));
            let (x, y) = (a.numero(), b.numero());
            let (i, j) = (x as i64, y as i64);
            let bits = |f: fn(i64, i64) -> i64| {
                if logicos { Valor::L(f(i, j) != 0) } else { Valor::N(f(i, j) as f64) }
            };
            pila.push(match op {
                "add" => Valor::N(x + y),
                "sub" => Valor::N(x - y),
                "mul" => Valor::N(x * y),
                "div" => Valor::N(if y == 0.0 { 0.0 } else { x / y }),
                "idiv" => Valor::N(i.checked_div(j).unwrap_or(0) as f64),
                "mod" => Valor::N(i.checked_rem(j).unwrap_or(0) as f64),
                "exp" => Valor::N(potencia(x, y)),
                "atan" => {
                    let g = arcotangente2(x, y) / grados;
                    Valor::N(if g < 0.0 { g + 360.0 } else { g })
                }
                "eq" => Valor::L(x == y),
                "ne" => Valor::L(x != y),
                "gt" => Valor::L(x > y),
                "ge" => Valor::L(x >= y),
                "lt" => Valor::L(x < y),
                "le" => Valor::L(x <= y),
                "and" => bits(|a, b| a & b),
                "or" => bits(|a, b| a | b),
                "xor" => bits(|a, b| a ^ b),
                "bitshift" => Valor::N(if j >= 0 { i.wrapping_shl(j.min(63) as u32) } else { ((i as u64) >> j.unsigned_abs().min(63)) as i64 } as f64),
                _ => a,
            });
        }
    }
}
