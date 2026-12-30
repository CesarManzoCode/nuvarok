//! Lo que un módulo abre junto a la barra: su texto emergente, el calendario,
//! su menú o su deslizador.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use aspecto::arbol::{Nodo, Que};

use super::modulos::{Contexto, Modulo, Tipo, hora_de, lista, mes};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clase {
    Emergente,
    /// Con cuántos meses de diferencia.
    Calendario(i32),
    Menu,
    Deslizador,
}

/// Claves de lo que se pulsa dentro de la tarjeta.
pub const ENTRADA: u64 = 0x100;
pub const PISTA: u64 = 1;
pub const ANTERIOR: u64 = 2;
pub const SIGUIENTE: u64 = 3;

/// Las entradas del menú: rótulo y acción.
pub fn entradas<'a>(m: &'a Modulo, c: &Contexto<'a>) -> Vec<(&'a str, &'a str)> {
    lista(c.ajustes, &m.nombre, "menu").into_iter().filter_map(|e| e.split_once('=')).map(|(a, b)| (a.trim(), b.trim())).collect()
}

fn dias_del_mes(anio: i32, mes: u8) -> u8 {
    let bisiesto = anio % 4 == 0 && (anio % 100 != 0 || anio % 400 == 0);
    match mes {
        2 if bisiesto => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

fn renglon(celdas: impl Iterator<Item = (String, &'static str)>) -> Nodo {
    let hijos = celdas
        .map(|(t, estado)| {
            let mut n = Nodo::texto(0, "pieza", "dia", &t);
            if !estado.is_empty() {
                n.estados.push(String::from(estado));
            }
            n
        })
        .collect();
    let mut n = Nodo::caja("pieza", "semana", hijos);
    n.separacion = 2;
    n
}

fn calendario(m: &Modulo, c: &Contexto<'_>, corre: i32) -> Vec<Nodo> {
    let (hoy, _, dias) = hora_de(m, c);
    let meses = hoy.anio * 12 + i32::from(hoy.mes) - 1 + corre;
    let (anio, el_mes) = (meses.div_euclid(12), meses.rem_euclid(12) as u8 + 1);
    let lunes = c.ajustes.objeto("modulo", &m.nombre, "").texto("semana_empieza") != Some("domingo");
    // El día de la semana del 1 del mes: se llega a él contando desde hoy.
    let mut hasta_el_primero = -(i64::from(hoy.dia) - 1);
    let (mut a, mut n) = (hoy.anio, hoy.mes);
    for _ in 0..corre.unsigned_abs().min(1200) {
        if corre > 0 {
            hasta_el_primero += i64::from(dias_del_mes(a, n));
            (a, n) = if n == 12 { (a + 1, 1) } else { (a, n + 1) };
        } else {
            (a, n) = if n == 1 { (a - 1, 12) } else { (a, n - 1) };
            hasta_el_primero -= i64::from(dias_del_mes(a, n));
        }
    }
    // 0 = domingo.
    let semana = (dias + hasta_el_primero + 4).rem_euclid(7);
    let hueco = if lunes { (semana + 6) % 7 } else { semana } as i32;
    let largo = i32::from(dias_del_mes(anio, el_mes));
    let (antes_a, antes_m) = if el_mes == 1 { (anio - 1, 12) } else { (anio, el_mes - 1) };
    let largo_antes = i32::from(dias_del_mes(antes_a, antes_m));

    let mut cabeza = Nodo::caja(
        "pieza",
        "mes",
        alloc::vec![
            Nodo::texto(ANTERIOR, "pieza", "entrada", "‹"),
            Nodo { crece: true, ..Nodo::texto(0, "pieza", "titulo_mes", &format!("{} {}", mes(el_mes), anio)) },
            Nodo::texto(SIGUIENTE, "pieza", "entrada", "›"),
        ],
    );
    cabeza.separacion = 4;
    let dias_cortos: [&str; 7] = if lunes { ["lu", "ma", "mi", "ju", "vi", "sá", "do"] } else { ["do", "lu", "ma", "mi", "ju", "vi", "sá"] };
    let mut nodos = alloc::vec![cabeza, renglon(dias_cortos.iter().map(|d| (format!("{:>2}", d), "otro_mes")))];
    for s in 0..6 {
        nodos.push(renglon((0..7).map(|d| {
            let n = s * 7 + d - hueco + 1;
            if n < 1 {
                (format!("{:>2}", largo_antes + n), "otro_mes")
            } else if n > largo {
                (format!("{:>2}", n - largo), "otro_mes")
            } else {
                (format!("{:>2}", n), if corre == 0 && n == i32::from(hoy.dia) { "hoy" } else { "" })
            }
        })));
    }
    nodos
}

/// `None`: no hay nada que abrir.
pub fn nodo(m: &Modulo, c: &Contexto<'_>, clase: Clase) -> Option<Nodo> {
    let hijos = match clase {
        Clase::Emergente => {
            let t = super::modulos::emergente(m, c);
            if t.is_empty() {
                return None;
            }
            alloc::vec![Nodo::texto(0, "pieza", "texto", &t)]
        }
        Clase::Calendario(corre) => calendario(m, c, corre),
        Clase::Menu => {
            let e = entradas(m, c);
            if e.is_empty() {
                return None;
            }
            e.iter().take(64).enumerate().map(|(i, x)| Nodo::texto(ENTRADA + i as u64, "pieza", "entrada", x.0)).collect()
        }
        Clase::Deslizador => {
            let v = super::modulos::valor(m, c)?;
            let p = v.nivel.unwrap_or(0).min(100);
            let rotulo = match m.tipo {
                Tipo::Sonido if v.estados.contains(&"silencio") => String::from("mudo"),
                _ => format!("{}%", p.to_string()),
            };
            alloc::vec![
                Nodo::nuevo(PISTA, "pieza", "progreso", Que::Deslizador { milesimas: p as i32 * 10, vertical: false }),
                Nodo::texto(0, "pieza", "texto", &rotulo),
            ]
        }
    };
    let mut n = Nodo::caja("pieza", "emergente", hijos);
    (n.vertical, n.separacion) = (true, 2);
    Some(n)
}
