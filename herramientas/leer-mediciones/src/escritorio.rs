//! Lo que se midió del escritorio: en qué se va cada cuadro, qué tan fluido fue, qué
//! tanto tardó en responder, por qué se repintó y con qué configuración.

use std::collections::BTreeMap;
use std::fmt::Write;

use comun::medicion::{Cuadro, dibujar, nota, parte, pasaba, pintado, reparto as hilos, vuelta};

use crate::informe::{TOPE, entre, juntar, ms, percentil, reparto, tabla};
use crate::lectura::Medicion;

/// Cuadros malos que se escriben uno por uno.
const PEORES: usize = 80;
/// Cambios de la configuración que se cuentan como uno.
const A_LA_VEZ: i64 = 1_000_000_000;

pub struct Visto {
    pub instante: i64,
    pub total: u64,
    pub c: Cuadro,
    motivo: String,
}

impl Visto {
    /// Cuadros del monitor que pasaron sin nada nuevo cuando ya había algo que mostrar.
    fn perdidos(&self) -> u64 {
        let (paso, periodo) = (u64::from(self.c.desde_anterior), u64::from(self.c.periodo));
        if self.c.pasaba & pasaba::SEGUIDO == 0 || paso == 0 || periodo == 0 {
            return 0;
        }
        ((paso + periodo / 2) / periodo).saturating_sub(1)
    }

    /// Lo que costó hacerlo, sin esperar al monitor.
    fn hacer(&self) -> u64 {
        self.c.partes.iter().enumerate().filter(|(i, _)| *i != parte::MOSTRAR).map(|(_, v)| u64::from(*v)).sum()
    }

    fn que_pasaba(&self) -> String {
        let v: Vec<&str> = pasaba::NOMBRES.iter().enumerate().filter(|(i, _)| self.c.pasaba & 1 << i != 0).map(|(_, n)| *n).collect();
        if v.is_empty() { "nada en especial".into() } else { v.join(", ") }
    }
}

pub fn cuadros(m: &Medicion) -> Vec<Visto> {
    m.notas
        .iter()
        .filter(|n| n.clave == nota::CUADRO)
        .filter_map(|n| {
            let motivo = String::from_utf8_lossy(n.bytes.get(Cuadro::BYTES..)?).into_owned();
            Some(Visto { instante: n.instante, total: n.valor, c: Cuadro::de(&n.bytes)?, motivo })
        })
        .collect()
}

/// Lo de un grupo de cuadros, en una fila.
#[derive(Default)]
struct Grupo {
    cuadros: u64,
    hacer: Vec<u64>,
    tarde: u64,
    perdidos: u64,
    puntos: u64,
}

impl Grupo {
    fn sumar(&mut self, v: &Visto) {
        self.cuadros += 1;
        self.hacer.push(v.hacer());
        let perdidos = v.perdidos();
        self.tarde += u64::from(perdidos != 0);
        self.perdidos += perdidos;
        self.puntos += u64::from(v.c.puntos);
    }

    fn fila(&mut self) -> String {
        self.hacer.sort_unstable();
        format!(
            "{:8} {:9.2} {:9.2} {:9.2} {:9.2} {:7} {:9} {:10.3}",
            self.cuadros,
            entre(self.hacer.iter().sum(), self.cuadros) / 1e6,
            ms(percentil(&self.hacer, 90)),
            ms(percentil(&self.hacer, 99)),
            ms(self.hacer.last().copied().unwrap_or(0)),
            self.tarde,
            self.perdidos,
            entre(self.puntos, self.cuadros) / 1e6
        )
    }
}

const GRUPO: &str = " cuadros  media ms   90 % ms   99 % ms    máx ms   tarde  perdidos  Mpuntos/c\n";

fn grupos<K: Ord>(todos: &[Visto], de: impl Fn(&Visto) -> Vec<K>, texto: impl Fn(&K) -> String) -> String {
    let mut g: BTreeMap<K, Grupo> = BTreeMap::new();
    for v in todos {
        for k in de(v) {
            g.entry(k).or_default().sumar(v);
        }
    }
    let mut filas: Vec<_> = g.into_iter().collect();
    filas.sort_by_key(|(_, g)| std::cmp::Reverse(g.hacer.iter().sum::<u64>()));
    let mut t = GRUPO.to_string();
    for (k, g) in filas.iter_mut().take(TOPE) {
        let _ = writeln!(t, "{}  {}", g.fila(), texto(k));
    }
    t
}

/// Una lista de tiempos por cuadro: qué parte del total es y cómo se reparte.
fn partes<const N: usize>(todos: &[&Visto], nombres: &[&str; N], de: impl Fn(&Visto) -> [u32; N]) -> String {
    let mut listas: Vec<(usize, Vec<u64>)> = (0..N).map(|i| (i, Vec::new())).collect();
    for v in todos {
        for (lista, ns) in listas.iter_mut().zip(de(v)) {
            lista.1.push(ns.into());
        }
    }
    let total: u64 = listas.iter().flat_map(|l| &l.1).sum();
    listas.sort_by_key(|l| std::cmp::Reverse(l.1.iter().sum::<u64>()));
    let mut t = String::from("      %  media ms   90 % ms   99 % ms    máx ms  en cuántos\n");
    for (i, mut v) in listas {
        v.sort_unstable();
        let suma: u64 = v.iter().sum();
        let _ = writeln!(
            t,
            "{:6.1}% {:9.3} {:9.3} {:9.3} {:9.3} {:11}  {}",
            entre(suma, total) * 100.0,
            entre(suma, v.len() as u64) / 1e6,
            ms(percentil(&v, 90)),
            ms(percentil(&v, 99)),
            ms(v.last().copied().unwrap_or(0)),
            v.iter().filter(|x| **x != 0).count(),
            nombres[i]
        );
    }
    t
}

pub fn cuadros_en_detalle(m: &Medicion) -> String {
    let todos = cuadros(m);
    let mut t = String::new();
    if todos.is_empty() {
        return "No se midió ningún cuadro.\n".into();
    }
    let mut monitores: BTreeMap<u16, Vec<&Visto>> = BTreeMap::new();
    for v in &todos {
        monitores.entry(v.c.monitor).or_default().push(v);
    }
    for (monitor, v) in &monitores {
        let c = &v[0].c;
        let _ = writeln!(t, "== Monitor {monitor}: {:.1} Hz, {:.2} Mpuntos", entre(1_000_000_000, c.periodo.into()), f64::from(c.pantalla) / 1e6);
        let _ = writeln!(t, "hacerlo (sin esperar al monitor): {}", reparto(&mut v.iter().map(|v| v.hacer()).collect::<Vec<_>>()));
        let _ = writeln!(t, "hasta que se ve:                  {}", reparto(&mut v.iter().map(|v| v.total).collect::<Vec<_>>()));
        let caros = v.iter().filter(|v| v.hacer() > u64::from(v.c.periodo)).count();
        let _ = writeln!(t, "costaron más de un periodo: {caros} ({:.1} %)\n", entre(caros as u64, v.len() as u64) * 100.0);
    }
    let juntos: Vec<&Visto> = todos.iter().collect();
    let caros: Vec<&Visto> = todos.iter().filter(|v| v.hacer() > u64::from(v.c.periodo)).collect();
    for (titulo, v) in [("todos los cuadros", &juntos), ("los que costaron más de un periodo", &caros)] {
        let _ = writeln!(t, "== En qué se van, por el reloj: {titulo}\n{}", partes(v, &parte::NOMBRES, |v| v.c.partes));
        let _ = writeln!(t, "== Qué se pinta, sumando todos los hilos: {titulo}\n{}", partes(v, &pintado::NOMBRES, |v| v.c.pintado));
    }
    let espera = todos.iter().map(|v| u64::from(v.c.espera)).collect::<Vec<_>>();
    let _ = writeln!(t, "== Esperar a los demás hilos, por cuadro\n{}", reparto(&mut espera.clone()));
    let _ = writeln!(t, "\n== Según cuánto se repintó de la pantalla");
    let tramo = |v: &Visto| entre(u64::from(v.c.puntos) * 100, v.c.pantalla.into()) as u32;
    let hasta = |v: &Visto| vec![[1, 5, 10, 25, 50, 75, 99].into_iter().find(|h| tramo(v) < *h).unwrap_or(100)];
    t.push_str(&grupos(&todos, hasta, |h| if *h == 100 { "todo o más (zonas encimadas)".into() } else { format!("menos del {h} %") }));
    let _ = writeln!(t, "\n== Según cuántos desenfoques se rehicieron");
    t.push_str(&grupos(&todos, |v| vec![v.c.desenfoques], |n| format!("{n}")));
    let _ = writeln!(t, "\n== Según cuántas ventanas había");
    t.push_str(&grupos(&todos, |v| vec![v.c.ventanas], |n| format!("{n}")));
    let _ = writeln!(t, "\n== Por qué se repintó: dónde del escritorio se pidió lo más grande de cada cuadro");
    t.push_str(&grupos(&todos, |v| vec![v.motivo.clone()], String::clone));
    t
}

fn fila_mala(t: &mut String, v: &Visto) {
    let mut p: Vec<(usize, u32)> = v.c.partes.iter().copied().enumerate().filter(|p| p.1 > 100_000).collect();
    p.sort_by_key(|p| std::cmp::Reverse(p.1));
    let partes: Vec<String> = p.iter().map(|(i, ns)| format!("{} {:.1}", parte::NOMBRES[*i], f64::from(*ns) / 1e6)).collect();
    let _ = writeln!(
        t,
        "{:10.3}  perdidos {:3}  hacerlo {:7.2} ms  desde el anterior {:7.1} ms  repintó {:5.1} %  desenfoques {:2}  [{}]\n            {}\n            {}",
        v.instante as f64 / 1e9,
        v.perdidos(),
        ms(v.hacer()),
        ms(v.c.desde_anterior.into()),
        entre(u64::from(v.c.puntos) * 100, v.c.pantalla.into()),
        v.c.desenfoques,
        v.motivo,
        v.que_pasaba(),
        partes.join(", ")
    );
}

/// Los cuadros de ese rato, uno por renglón, con las partes en milisegundos.
pub fn cuadros_entre(m: &Medicion, desde: i64, hasta: i64) -> String {
    let mut t = String::from("  segundo  perdió");
    for n in parte::NOMBRES {
        let _ = write!(t, "  {n}");
    }
    t.push_str("  repintó %  desenfoques  ventanas  dónde  qué pasaba\n");
    for v in cuadros(m).iter().filter(|v| (desde..=hasta).contains(&v.instante)) {
        let _ = write!(t, "{:9.3} {:7}", v.instante as f64 / 1e9, v.perdidos());
        for (n, ns) in parte::NOMBRES.iter().zip(v.c.partes) {
            let _ = write!(t, "  {:>1$.2}", f64::from(ns) / 1e6, n.chars().count());
        }
        let repintado = entre(u64::from(v.c.puntos) * 100, v.c.pantalla.into());
        let _ = writeln!(t, "  {repintado:9.1}  {:11}  {:8}  {}  {}", v.c.desenfoques, v.c.ventanas, v.motivo, v.que_pasaba());
    }
    t
}

pub fn fluidez(m: &Medicion) -> String {
    let todos = cuadros(m);
    let mut t = String::from(
        "Un cuadro va tarde si ya había algo nuevo que mostrar y el monitor pasó uno o más\nperiodos sin nada nuevo: esos son los perdidos.\n",
    );
    let seguidos: Vec<&Visto> = todos.iter().filter(|v| v.c.pasaba & pasaba::SEGUIDO != 0 && v.c.desde_anterior != 0).collect();
    let tarde = seguidos.iter().filter(|v| v.perdidos() != 0).count() as u64;
    let perdidos: u64 = seguidos.iter().map(|v| v.perdidos()).sum();
    let n = seguidos.len() as u64;
    let _ = writeln!(t, "\n{} cuadros, {n} con otro justo antes; {tarde} tarde ({:.1} %), {perdidos} perdidos", todos.len(), entre(tarde, n) * 100.0);
    let _ = writeln!(t, "entre dos seguidos: {}", reparto(&mut seguidos.iter().map(|v| u64::from(v.c.desde_anterior)).collect::<Vec<_>>()));
    let _ = writeln!(t, "\n== Cuántos se perdieron de una vez");
    let mut veces: BTreeMap<u64, u64> = BTreeMap::new();
    for v in &seguidos {
        *veces.entry(v.perdidos().min(20)).or_default() += 1;
    }
    for (perdidos, veces) in veces {
        let _ = writeln!(t, "{veces:8} veces  {perdidos}{}", if perdidos == 20 { " o más" } else { "" });
    }
    let cada = |v: &Visto| {
        let mut k: Vec<usize> = (0..pasaba::NOMBRES.len()).filter(|i| v.c.pasaba & 1 << i != 0).collect();
        if k.is_empty() {
            k.push(usize::MAX);
        }
        k
    };
    let _ = writeln!(t, "\n== Según lo que pasaba (un cuadro puede estar en varias)");
    t.push_str(&grupos(&todos, cada, |i| pasaba::NOMBRES.get(*i).unwrap_or(&"nada en especial").to_string()));
    let _ = writeln!(t, "\n== Según todo lo que pasaba a la vez");
    t.push_str(&grupos(&todos, |v| vec![v.que_pasaba()], String::clone));
    let _ = writeln!(t, "\n== Por cada 10 s");
    let mut tramos: BTreeMap<i64, Grupo> = BTreeMap::new();
    for v in &todos {
        tramos.entry(v.instante / 10_000_000_000).or_default().sumar(v);
    }
    let _ = write!(t, "  desde  {GRUPO}");
    for (tramo, mut g) in tramos {
        let _ = writeln!(t, "{:6} s {}", tramo * 10, g.fila());
    }
    let _ = writeln!(t, "\n== Los peores (segundos desde el encendido)");
    let mut peores = seguidos;
    peores.retain(|v| v.perdidos() != 0);
    peores.sort_by_key(|v| std::cmp::Reverse((v.perdidos(), v.hacer())));
    for v in peores.into_iter().take(PEORES) {
        fila_mala(&mut t, v);
    }
    t
}

pub fn respuesta(m: &Medicion) -> String {
    let todos = cuadros(m);
    let mut t = String::new();
    for (titulo, de) in [
        ("De que se mueve el ratón o se oprime una tecla a que se ve", (|c| c.respuesta) as fn(&Cuadro) -> u32),
        ("De que un programa entrega lo que dibujó a que se ve", |c| c.de_programa),
    ] {
        let mut v: Vec<&Visto> = todos.iter().filter(|v| de(&v.c) != 0).collect();
        let _ = writeln!(t, "== {titulo}\n{}", reparto(&mut v.iter().map(|v| u64::from(de(&v.c))).collect::<Vec<_>>()));
        let mut por: BTreeMap<String, Vec<u64>> = BTreeMap::new();
        for x in &v {
            por.entry(x.que_pasaba()).or_default().push(de(&x.c).into());
        }
        let mut por: Vec<_> = por.into_iter().collect();
        por.sort_by_key(|p| std::cmp::Reverse(p.1.iter().sum::<u64>()));
        for (que, mut ns) in por.into_iter().take(30) {
            let _ = writeln!(t, "  {que}: {}", reparto(&mut ns));
        }
        let _ = writeln!(t, "\n  Las más largas:");
        v.sort_by_key(|x| std::cmp::Reverse(de(&x.c)));
        for x in v.into_iter().take(PEORES / 2) {
            let _ = writeln!(t, "{:9.1} ms", f64::from(de(&x.c)) / 1e6);
            fila_mala(&mut t, x);
        }
        t.push('\n');
    }
    t
}

/// Lo último que se anotó, en orden: si la máquina se congeló, lo que hacía entonces.
pub fn ultimo(m: &Medicion) -> String {
    let mut t = String::from("Lo último que se anotó (segundos desde el encendido)\n");
    let desde = m.notas.len().saturating_sub(600);
    for n in &m.notas[desde..] {
        if let Some(c) = Cuadro::de(&n.bytes).filter(|_| n.clave == nota::CUADRO) {
            let motivo = String::from_utf8_lossy(&n.bytes[Cuadro::BYTES..]).into_owned();
            fila_mala(&mut t, &Visto { instante: n.instante, total: n.valor, c, motivo });
            continue;
        }
        let que = match n.clave {
            nota::USB_ORDEN => "orden USB",
            nota::LINUX_LARGA => "llamada de Linux larga",
            nota::LINUX_PROGRAMA => "programa de Linux",
            nota::LANZAR => "se lanza",
            nota::VENTANA => "ventana",
            nota::PRIMER_CUADRO => "primer contenido de la ventana",
            nota::VENTANA_FIN => "se cierra la ventana",
            nota::HITO => "momento",
            nota::CONTADOR | nota::CONFIGURACION | nota::SERVICIO_NOMBRE => continue,
            _ => "nota",
        };
        let texto: String = match n.clave {
            nota::USB_ORDEN => String::new(),
            nota::LINUX_LARGA => String::from_utf8_lossy(n.bytes.get(8..).unwrap_or(&[])).into_owned(),
            _ => n.texto(),
        };
        let _ = writeln!(t, "{:10.3}  {}: {que} {} {texto}", n.instante as f64 / 1e9, m.nombre(n.proceso), n.valor);
    }
    t
}

/// Lo de una clave de tabla, de cada proceso.
fn filas(m: &Medicion, clave: u32) -> impl Iterator<Item = (u64, usize, (u64, u64, u64))> {
    m.tablas.iter().filter(move |(k, _)| k.1 == clave).map(|(k, f)| (k.0, usize::from(k.2), *f))
}

pub fn nucleos(m: &Medicion) -> String {
    let mut procesos: BTreeMap<u64, BTreeMap<usize, [(u64, u64, u64); hilos::LUGARES]>> = BTreeMap::new();
    for (proceso, lugar, f) in filas(m, nota::REPARTO) {
        procesos.entry(proceso).or_default().entry(lugar / hilos::LUGARES).or_default()[lugar % hilos::LUGARES] = f;
    }
    let mut t = String::from("Cómo se reparte entre hilos lo que se dibuja. El 0 es el que reparte.\n");
    for (proceso, hilos_de) in procesos {
        let mayor = hilos_de.values().map(|h| h[hilos::TRABAJA].1).max().unwrap_or(0);
        let suma: u64 = hilos_de.values().map(|h| h[hilos::TRABAJA].1).sum();
        let _ = writeln!(
            t,
            "\n== {}: {:.2} hilos ocupados de {} por lo que tarda el que más\n  hilo  trabaja s  encargos  media ms  máx ms    tiras  empezar µs  máx ms  esperar s  máx ms",
            m.nombre(proceso),
            entre(suma, mayor),
            hilos_de.len()
        );
        for (hilo, h) in hilos_de {
            let (trabaja, tarda, espera) = (h[hilos::TRABAJA], h[hilos::TARDA], h[hilos::ESPERA]);
            let _ = writeln!(
                t,
                "{hilo:6} {:10.3} {:9} {:9.3} {:7.2} {:8} {:11.1} {:7.2} {:10.3} {:7.2}",
                ms(trabaja.1) / 1e3,
                trabaja.0,
                entre(trabaja.1, trabaja.0) / 1e6,
                ms(trabaja.2),
                h[hilos::TIRAS].1,
                entre(tarda.1, tarda.0) / 1e3,
                ms(tarda.2),
                ms(espera.1) / 1e3,
                ms(espera.2)
            );
        }
    }
    t
}

pub fn programas(m: &Medicion) -> String {
    let mut t = String::from("== Lo que tarda cada programa en dibujar su ventana y en entregarla\n");
    let mut v = BTreeMap::new();
    for (proceso, lugar, f) in filas(m, nota::DIBUJAR) {
        let que = dibujar::NOMBRES.get(lugar).unwrap_or(&"?");
        juntar(&mut v, format!("{}: {que}", m.nombre(proceso)), f);
    }
    t.push_str(&tabla(&v));
    let _ = writeln!(t, "\n== Lo que tarda el escritorio en recibir lo de cada ventana");
    let mut v = BTreeMap::new();
    for (_, lugar, f) in filas(m, nota::PRESENTADO) {
        let titulo = m.notas.iter().rfind(|n| n.clave == nota::VENTANA && n.valor % 512 == lugar as u64);
        juntar(&mut v, titulo.map_or_else(|| format!("ventana {lugar}"), |n| format!("«{}» (ventana {})", n.texto(), n.valor)), f);
    }
    t.push_str(&tabla(&v));
    let _ = writeln!(t, "\n== Desde que se lanza un programa hasta que se ve");
    let mut lanzados: Vec<(i64, String)> = Vec::new();
    for n in &m.notas {
        match n.clave {
            nota::LANZAR => lanzados.push((n.instante, n.texto())),
            nota::PRIMER_CUADRO => {
                if let Some((cuando, nombre)) = lanzados.pop() {
                    let _ = writeln!(t, "{:9.3} s  «{nombre}» (ventana {})", (n.instante - cuando) as f64 / 1e9, n.valor);
                }
            }
            _ => {}
        }
    }
    t
}

pub fn vueltas(m: &Medicion) -> String {
    let mut v = BTreeMap::new();
    for (_, lugar, f) in filas(m, nota::VUELTA) {
        juntar(&mut v, vuelta::NOMBRES.get(lugar).unwrap_or(&"?").to_string(), f);
    }
    format!("Las partes de cada vuelta del escritorio.\n{}", tabla(&v))
}

pub fn configuracion(m: &Medicion) -> String {
    let todos = cuadros(m);
    let mut rige: BTreeMap<String, (String, bool)> = BTreeMap::new();
    // Desde cuándo rige y qué cambió.
    let mut tramos: Vec<(i64, Vec<String>)> = Vec::new();
    for n in m.notas.iter().filter(|n| n.clave == nota::CONFIGURACION) {
        let texto = n.texto();
        let Some((clave, valor)) = texto.split_once(" = ") else { continue };
        let antes = rige.insert(clave.into(), (valor.into(), n.valor != 0));
        if tramos.is_empty() {
            tramos.push((n.instante, Vec::new()));
        }
        if let Some((antes, _)) = antes.filter(|a| a.0 != valor) {
            if tramos.last().is_some_and(|x| n.instante - x.0 > A_LA_VEZ) {
                tramos.push((n.instante, Vec::new()));
            }
            if let Some(x) = tramos.last_mut() {
                x.1.push(format!("{clave}: {antes} → {valor}"));
            }
        }
    }
    let mut t = format!("== Los cuadros con cada configuración (segundos desde el encendido)\n   desde s  {GRUPO}");
    for (i, (desde, cambios)) in tramos.iter().enumerate() {
        let hasta = tramos.get(i + 1).map_or(i64::MAX, |x| x.0);
        let mut g = Grupo::default();
        todos.iter().filter(|v| (*desde..hasta).contains(&v.instante)).for_each(|v| g.sumar(v));
        let _ = writeln!(t, "{:10.1}  {}", *desde as f64 / 1e9, g.fila());
        for c in cambios {
            let _ = writeln!(t, "            {c}");
        }
    }
    for (titulo, cambiada) in [("Distinta de la de fábrica", true), ("Como viene de fábrica", false)] {
        let _ = writeln!(t, "\n== {titulo}, al final");
        for (clave, (valor, _)) in rige.iter().filter(|r| r.1.1 == cambiada) {
            let _ = writeln!(t, "{clave} = {valor}");
        }
    }
    t
}
