//! Los informes: cada uno ordenado por lo que más pesa.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write;
use std::fs;
use std::path::Path;

use comun::medicion::{LINUX_FALLO, OPERACIONES, clase, dibujar, modo, nota, parte, vuelta};

use crate::R;
use crate::escritorio;
use crate::lectura::{Medicion, Nota, Pila, leer};
use crate::nombres::Nombres;
use crate::simbolos::{Punto, Simbolos};

/// Filas de cada lista.
pub const TOPE: usize = 150;
/// Funciones que se escriben de cada pila.
const MARCOS: usize = 24;

pub fn ms(ns: u64) -> f64 {
    ns as f64 / 1e6
}

pub fn entre(a: u64, b: u64) -> f64 {
    if b == 0 { 0.0 } else { a as f64 / b as f64 }
}

/// Percentil de una lista ya ordenada.
pub fn percentil(v: &[u64], por_ciento: usize) -> u64 {
    if v.is_empty() { 0 } else { v[(v.len() - 1) * por_ciento / 100] }
}

pub fn reparto(v: &mut [u64]) -> String {
    v.sort_unstable();
    format!(
        "{} veces, {:.1} s en total; mitad {:.3} ms, 90 % {:.3} ms, 99 % {:.3} ms, máximo {:.3} ms",
        v.len(),
        ms(v.iter().sum()) / 1e3,
        ms(percentil(v, 50)),
        ms(percentil(v, 90)),
        ms(percentil(v, 99)),
        ms(v.last().copied().unwrap_or(0))
    )
}

#[derive(Clone, Copy, Default)]
struct Peso {
    veces: u64,
    valores: [u64; 5],
}

impl Peso {
    fn sumar(&mut self, p: &Pila) {
        self.veces += p.veces;
        for (i, v) in self.valores.iter_mut().enumerate() {
            *v = if i == 1 && p.clase != clase::MUESTRA { (*v).max(p.valores[1]) } else { *v + p.valores[i] };
        }
    }
}

fn ordenado<K: Ord + Clone>(m: &BTreeMap<K, Peso>, por: impl Fn(&Peso) -> u64) -> Vec<(K, Peso)> {
    let mut v: Vec<_> = m.iter().map(|(k, p)| (k.clone(), *p)).collect();
    v.sort_by_key(|(_, p)| std::cmp::Reverse(por(p)));
    v
}

fn de_donde(m: &Medicion, p: &Pila) -> String {
    if p.proceso == 0 { "núcleo".into() } else { m.nombre(p.proceso) }
}

fn escribir_pila(t: &mut String, puntos: &[(bool, Punto)]) {
    for (nucleo, p) in puntos.iter().take(MARCOS) {
        let _ = writeln!(t, "        {} {}  [{}]", if *nucleo { "N" } else { "·" }, p.funcion, p.linea);
    }
    if puntos.len() > MARCOS {
        let _ = writeln!(t, "        … {} más", puntos.len() - MARCOS);
    }
}

struct Todo {
    m: Medicion,
    s: Simbolos,
    n: Nombres,
}

impl Todo {
    fn abrir(carpeta: &Path) -> R<Todo> {
        Todo::abrir_tramo(carpeta, None)
    }

    fn abrir_tramo(carpeta: &Path, tramo: Option<(i64, i64)>) -> R<Todo> {
        let m = leer(carpeta, tramo)?;
        let s = Simbolos::de(&m, carpeta)?;
        Ok(Todo { m, s, n: Nombres::leer() })
    }

    fn de_clase(&self, c: u8) -> impl Iterator<Item = &Pila> {
        self.m.pilas.iter().filter(move |p| p.clase == c && p.veces != 0)
    }

    fn notas(&self, clave: u32) -> impl Iterator<Item = &Nota> {
        self.m.notas.iter().filter(move |n| n.clave == clave)
    }

    fn segundos_de(&self, veces: u64) -> f64 {
        veces as f64 * f64::from(self.m.periodo) / 1e9
    }

    /// Los programas de Linux que corrió cada proceso del núcleo.
    fn programas_de_linux(&self) -> HashMap<u64, String> {
        let mut v: HashMap<u64, Vec<String>> = HashMap::new();
        for n in self.notas(nota::LINUX_PROGRAMA) {
            let lista = v.entry(n.proceso).or_default();
            if lista.last() != Some(&n.texto()) {
                lista.push(n.texto());
            }
        }
        v.into_iter().map(|(p, l)| (p, l.join(" → "))).collect()
    }

    fn resumen(&self) -> String {
        let m = &self.m;
        let mut t = String::new();
        let _ = writeln!(t, "{:.0} s medidos, {} CPU, una muestra cada {:.3} ms", m.segundos(), m.cpus, f64::from(m.periodo) / 1e6);
        if let Some(v) = m.ventanas.last() {
            let _ = writeln!(t, "registros perdidos: {}; pilas que no cupieron: {}", v.perdidos, v.sin_lugar);
            let s = &v.sistema;
            let _ = writeln!(
                t,
                "arranque: cargador {:.0} ms, núcleo {:.0} ms; memoria libre {} de {} MiB",
                ms(s.arranque_cargador_ns),
                ms(s.arranque_nucleo_ns),
                s.memoria_libre >> 20,
                s.memoria_total >> 20
            );
        }
        let _ = writeln!(t, "\n== Momentos (segundos desde el encendido)");
        for n in m.notas.iter().filter(|n| matches!(n.clave, nota::HITO | nota::LANZAR | nota::VENTANA | nota::VENTANA_FIN | nota::PRIMER_CUADRO)) {
            let que = match n.clave {
                nota::HITO => n.texto(),
                nota::LANZAR => format!("el escritorio lanza «{}»", n.texto()),
                nota::VENTANA => format!("se crea la ventana {} «{}»", n.valor, n.texto()),
                nota::VENTANA_FIN => format!("se cierra la ventana {}", n.valor),
                _ => format!("la ventana {} muestra algo", n.valor),
            };
            let _ = writeln!(t, "{:10.3}  {}", n.instante as f64 / 1e9, que);
        }
        let _ = writeln!(t, "\n== Ventanas de tiempo\n  hasta(s)  programas  núcleo  interrup.  nada   MHz  cambios/s  fallos/s  espera de turno 99 %/máx (ms)  libre(MiB)");
        let mut anterior: Option<&crate::lectura::Ventana> = None;
        for (i, v) in m.ventanas.iter().enumerate() {
            // Juntas de 10 s, menos las últimas, que son lo que hubo antes de pararse.
            if i + 15 < m.ventanas.len() && v.hasta - anterior.map_or(v.desde, |a| a.hasta) < 10_000_000_000 {
                continue;
            }
            let antes = anterior.map(|a| &a.cpus);
            let suma = |f: fn(&comun::llamadas::MedicionesCpu) -> u64| {
                let de = |c: &[comun::llamadas::MedicionesCpu]| c.iter().map(f).sum::<u64>();
                de(&v.cpus).saturating_sub(antes.map_or(0, |a| de(a)))
            };
            let (u, n, x, z) =
                (suma(|c| c.tiempo_usuario_ns), suma(|c| c.tiempo_nucleo_ns), suma(|c| c.tiempo_interrupciones_ns), suma(|c| c.tiempo_inactivo_ns));
            let todo = u + n + x + z;
            let s = (v.hasta - anterior.map_or(m.ventanas[0].desde, |a| a.hasta)).max(1) as f64 / 1e9;
            anterior = Some(v);
            let _ = writeln!(
                t,
                "{:10.1} {:9.1}% {:6.1}% {:9.1}% {:5.1}% {:5} {:10.0} {:9.0} {:20.3}/{:<9.3} {:10}{}",
                v.hasta as f64 / 1e9,
                entre(u, todo) * 100.0,
                entre(n, todo) * 100.0,
                entre(x, todo) * 100.0,
                entre(z, todo) * 100.0,
                v.cpus.iter().map(|c| u64::from(c.frecuencia_mhz)).max().unwrap_or(0),
                suma(|c| c.cambios_contexto) as f64 / s,
                suma(|c| c.fallos_pagina) as f64 / s,
                ms(v.cpus.iter().map(|c| c.latencia_ns[2]).max().unwrap_or(0)),
                ms(v.cpus.iter().map(|c| c.latencia_ns[3]).max().unwrap_or(0)),
                v.sistema.memoria_libre >> 20,
                // Sin una anterior con qué restar, los porcentajes son de todo lo que lleva.
                if antes.is_none() { "  (porcentajes desde el encendido)" } else { "" }
            );
        }
        let mut contadores = BTreeMap::new();
        for n in self.notas(nota::CONTADOR) {
            contadores.insert(n.texto(), n.valor);
        }
        let _ = writeln!(t, "\n== Contadores de los servicios (lo último)");
        for (nombre, valor) in contadores.iter().filter(|(_, v)| **v != 0) {
            let _ = writeln!(t, "{valor:16}  {nombre}");
        }
        t
    }

    fn fila_cpu(&self, t: &mut String, p: &Peso, total: u64, que: &str) {
        let [ciclos, instrucciones, l2, tlb, saltos] = p.valores;
        let mil = |v: u64| entre(v * 1000, instrucciones);
        let _ = writeln!(
            t,
            "{:8.2} s {:5.1}%  {:5.2}  {:7.2} {:7.2} {:7.2}  {}",
            self.segundos_de(p.veces),
            entre(p.veces, total) * 100.0,
            entre(instrucciones, ciclos),
            mil(l2),
            mil(tlb),
            mil(saltos),
            que
        );
    }

    fn procesador(&self) -> String {
        let (mut procesos, mut propias, mut lineas, mut completas) =
            (BTreeMap::<String, Peso>::new(), BTreeMap::<String, Peso>::new(), BTreeMap::<String, Peso>::new(), BTreeMap::<String, Peso>::new());
        let mut pilas = BTreeMap::<Vec<String>, (Peso, &Pila)>::new();
        let linux = self.programas_de_linux();
        let mut total = 0;
        for p in self.de_clase(clase::MUESTRA) {
            total += p.veces;
            let quien = de_donde(&self.m, p);
            let lado = match p.modo {
                modo::NUCLEO => "en el núcleo",
                modo::HUESPED => "en el programa de Linux",
                _ => "en su código",
            };
            let suyo = linux.get(&p.proceso).map_or(String::new(), |l| format!(" ({l})"));
            procesos.entry(format!("{quien}{suyo}, {lado}")).or_default().sumar(p);
            let puntos = self.s.pila(&self.m, p);
            let marca = |n: bool| if n { "núcleo".to_string() } else { quien.clone() };
            if let Some((n, x)) = puntos.first() {
                let funcion = if p.modo == modo::HUESPED { "código del programa de Linux".to_string() } else { x.funcion.clone() };
                propias.entry(format!("{}: {}", marca(*n), funcion)).or_default().sumar(p);
                if p.modo != modo::HUESPED {
                    lineas.entry(format!("{}: {}  [{}]", marca(*n), x.funcion, x.linea)).or_default().sumar(p);
                }
            }
            let vistas: BTreeSet<String> = puntos.iter().filter(|x| x.1.linea != "?").map(|(n, x)| format!("{}: {}", marca(*n), x.funcion)).collect();
            for f in vistas {
                completas.entry(f).or_default().sumar(p);
            }
            let mut llave = vec![quien.clone()];
            llave.extend(puntos.iter().map(|x| x.1.funcion.clone()));
            pilas.entry(llave).or_insert((Peso::default(), p)).0.sumar(p);
        }
        let mut t = format!("{:.1} s de procesador entre todas las CPU\n", self.segundos_de(total));
        let columnas = "    tiempo     %   instr/ciclo; por mil instr.: L2, TLB, saltos fallados\n";
        for (titulo, mapa) in [
            ("Por programa", &procesos),
            ("Por función (lo suyo, sin lo que llama)", &propias),
            ("Por línea", &lineas),
            ("Por función (con todo lo que llama)", &completas),
        ] {
            let _ = write!(t, "\n== {titulo}\n{columnas}");
            for (que, p) in ordenado(mapa, |p| p.veces).iter().take(TOPE) {
                self.fila_cpu(&mut t, p, total, que);
            }
        }
        let _ = write!(t, "\n== Por pila (N = núcleo)\n{columnas}");
        let mut v: Vec<_> = pilas.into_iter().collect();
        v.sort_by_key(|(_, (p, _))| std::cmp::Reverse(p.veces));
        for (llave, (peso, p)) in v.iter().take(TOPE) {
            self.fila_cpu(&mut t, peso, total, &llave[0]);
            escribir_pila(&mut t, &self.s.pila(&self.m, p));
        }
        t
    }

    /// Esperas o candados, juntando las pilas que pasan por las mismas funciones.
    fn lugares(&self, c: u8) -> String {
        let mut grupos: BTreeMap<&str, BTreeMap<Vec<String>, (Peso, &Pila)>> = BTreeMap::new();
        for p in self.de_clase(c) {
            let puntos = self.s.pila(&self.m, p);
            let pasa = |que: &str| puntos.iter().any(|x| x.1.funcion.contains(que));
            let grupo = if c == clase::CANDADO {
                "4. Giros por un candado del núcleo"
            } else if pasa("canal_llamar") {
                "1. Esperando que conteste un servicio"
            } else if pasa("fallo_de_pagina") {
                "2. Esperando memoria (fallo de página)"
            } else if pasa("puerto_esperar") || pasa("esperar_varios") || pasa("esperar_mensaje") {
                "5. Esperando trabajo (servicios sin nada que hacer)"
            } else {
                "3. Lo demás: candados de los programas, dormir, esperar eventos"
            };
            let mut llave = vec![de_donde(&self.m, p)];
            llave.extend(puntos.iter().map(|x| x.1.funcion.clone()));
            grupos.entry(grupo).or_default().entry(llave).or_insert((Peso::default(), p)).0.sumar(p);
        }
        let mut t = String::new();
        for (titulo, pilas) in grupos {
            let _ = writeln!(t, "\n== {titulo}\n    total s     veces   media ms   máximo ms");
            let mut v: Vec<_> = pilas.into_iter().collect();
            v.sort_by_key(|(_, (p, _))| std::cmp::Reverse(p.valores[0]));
            for (llave, (peso, p)) in v.iter().take(TOPE) {
                let _ = writeln!(
                    t,
                    "{:11.3} {:9} {:10.3} {:11.3}  {}",
                    ms(peso.valores[0]) / 1e3,
                    peso.veces,
                    ms(peso.valores[0]) / peso.veces.max(1) as f64,
                    ms(peso.valores[1]),
                    llave[0]
                );
                escribir_pila(&mut t, &self.s.pila(&self.m, p));
            }
        }
        t
    }

    fn usb(&self) -> String {
        #[derive(Clone, Copy)]
        struct Orden {
            fin: i64,
            que: u8,
            bloque: u64,
            bloques: u64,
            bytes: u64,
            ns: u64,
            propia: bool,
        }
        let mut ordenes = Vec::new();
        for n in self.notas(nota::USB_ORDEN).filter(|n| n.bytes.len() >= 21) {
            let b = &n.bytes;
            let u32_en = |i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
            let (aparato, bloque, bloques) = (u32_en(1), u64::from_le_bytes(b[5..13].try_into().unwrap()), u64::from(u32_en(13)));
            let propia = self.m.zona.is_some_and(|(a, desde, cuantos)| a == aparato && (desde..desde + cuantos).contains(&bloque));
            ordenes.push(Orden { fin: n.instante, que: b[0], bloque, bloques, bytes: bloques * u64::from(u32_en(17)), ns: n.valor, propia });
        }
        ordenes.sort_by_key(|o| o.fin);
        let mut t = String::new();
        for (que, titulo) in [(0u8, "Lecturas"), (1, "Escrituras"), (2, "Vaciados")] {
            let v: Vec<Orden> = ordenes.iter().filter(|o| o.que == que && !o.propia).copied().collect();
            let bytes: u64 = v.iter().map(|o| o.bytes).sum();
            let ns: u64 = v.iter().map(|o| o.ns).sum();
            let seguidas = v.windows(2).filter(|w| w[0].bloque + w[0].bloques == w[1].bloque).count();
            let _ = writeln!(t, "\n== {titulo}\n{}", reparto(&mut v.iter().map(|o| o.ns).collect::<Vec<_>>()));
            let _ = writeln!(t, "{:.1} MiB, {:.2} MiB/s mientras se atendían; {seguidas} seguían a la anterior", bytes as f64 / (1 << 20) as f64, entre(bytes, ns) * 1e9 / (1 << 20) as f64);
            let mut tamanos: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
            for o in &v {
                tamanos.entry(o.bytes).or_default().push(o.ns);
            }
            for (bytes, mut ns) in tamanos {
                let _ = writeln!(t, "  de {:3} KiB: {}", bytes >> 10, reparto(&mut ns));
            }
            let mut repetidos: HashMap<u64, u64> = HashMap::new();
            for o in &v {
                *repetidos.entry(o.bloque).or_default() += 1;
            }
            let mut repetidos: Vec<_> = repetidos.into_iter().filter(|r| que != 2 && r.1 > 3).collect();
            repetidos.sort_by_key(|r| std::cmp::Reverse(r.1));
            for (bloque, veces) in repetidos.iter().take(20) {
                let _ = writeln!(t, "  el bloque {bloque}: {veces} veces");
            }
        }
        let mut propias: Vec<u64> = ordenes.iter().filter(|o| o.propia).map(|o| o.ns).collect();
        let _ = writeln!(t, "\n== Lo que escribió la propia medición\n{}", reparto(&mut propias));
        let _ = writeln!(t, "\n== Por cada 5 s: segundos ocupada, órdenes, MiB");
        let mut tramos: BTreeMap<i64, (u64, u64, u64)> = BTreeMap::new();
        for o in ordenes.iter().filter(|o| !o.propia) {
            let x = tramos.entry(o.fin / 5_000_000_000).or_default();
            *x = (x.0 + o.ns, x.1 + 1, x.2 + o.bytes);
        }
        for (tramo, (ns, n, bytes)) in tramos {
            let _ = writeln!(t, "{:6} s  {:5.2}  {:6}  {:7.2}", tramo * 5, ms(ns) / 1e3, n, bytes as f64 / (1 << 20) as f64);
        }
        t
    }

    fn servicios(&self) -> String {
        let nombres: HashMap<(u64, u64), String> = self.notas(nota::SERVICIO_NOMBRE).map(|n| ((n.proceso, n.valor), n.texto())).collect();
        let mut filas: BTreeMap<String, (u64, u64, u64)> = BTreeMap::new();
        for ((proceso, clave, lugar), f) in &self.m.tablas {
            let que = match *clave {
                nota::SERVICIO => {
                    let (cual, n) = (u64::from(*lugar) / OPERACIONES as u64, u32::from(*lugar) % OPERACIONES as u32);
                    let servicio = nombres.get(&(*proceso, cual)).cloned().unwrap_or_else(|| self.m.nombre(*proceso));
                    format!("{servicio}: {}", self.n.operacion(&servicio, n))
                }
                nota::PAGINADOR => format!("{}: traer páginas de lo mapeado", self.m.nombre(*proceso)),
                _ => continue,
            };
            juntar(&mut filas, que, *f);
        }
        format!("Desde que el servicio lee la petición hasta que la contesta.\n{}", tabla(&filas))
    }

    fn llamadas(&self) -> String {
        let filas = self.m.cuentas.iter().map(|(l, (veces, ns))| (self.n.cuenta(*l), (*veces, *ns, 0))).collect();
        format!("Desde el encendido, con lo que durmieron.\n{}", tabla(&filas))
    }

    fn linux(&self) -> String {
        let mut filas = BTreeMap::new();
        for ((_, clave, lugar), f) in &self.m.tablas {
            if *clave == nota::LINUX {
                juntar(&mut filas, self.n.linux(u32::from(*lugar)), *f);
            }
        }
        let mut t = format!("== Llamadas de Linux (la {LINUX_FALLO} es traer memoria)\n{}", tabla(&filas));
        let _ = writeln!(t, "\n== Las que tardaron más de 5 ms, por programa");
        let mut largas = BTreeMap::new();
        for n in self.notas(nota::LINUX_LARGA).filter(|n| n.bytes.len() >= 8) {
            let llamada = u32::from_le_bytes(n.bytes[..4].try_into().unwrap());
            let programa = String::from_utf8_lossy(&n.bytes[8..]).into_owned();
            juntar(&mut largas, format!("{programa}: {}", self.n.linux(llamada)), (1, n.valor, n.valor));
        }
        t.push_str(&tabla(&largas));
        let _ = writeln!(t, "\n== Programas que empezaron (segundos desde el encendido)");
        for n in self.notas(nota::LINUX_PROGRAMA) {
            let _ = writeln!(t, "{:10.3}  {:6}  {}", n.instante as f64 / 1e9, n.valor, n.texto());
        }
        t
    }
}

pub fn juntar(m: &mut BTreeMap<String, (u64, u64, u64)>, que: String, f: (u64, u64, u64)) {
    let x = m.entry(que).or_default();
    *x = (x.0 + f.0, x.1 + f.1, x.2.max(f.2));
}

pub fn tabla(filas: &BTreeMap<String, (u64, u64, u64)>) -> String {
    let mut t = String::from("    total s      veces    media µs   máximo ms\n");
    let mut v: Vec<_> = filas.iter().collect();
    v.sort_by_key(|(_, f)| std::cmp::Reverse(f.1));
    for (que, (veces, ns, maximo)) in v.into_iter().take(TOPE) {
        let _ = writeln!(t, "{:11.3} {:10} {:11.2} {:11.3}  {}", ms(*ns) / 1e3, veces, entre(*ns, *veces) / 1e3, ms(*maximo), que);
    }
    t
}

/// De una sesión, o de todas las que haya en la carpeta.
pub fn escribir(carpeta: &Path) -> R<()> {
    for sesion in crate::lectura::sesiones(carpeta)? {
        escribir_una(&sesion)?;
    }
    Ok(())
}

fn escribir_una(carpeta: &Path) -> R<()> {
    let t = Todo::abrir(carpeta)?;
    let informes = [
        ("resumen.txt", t.resumen()),
        ("procesador.txt", t.procesador()),
        ("esperas.txt", t.lugares(clase::ESPERA)),
        ("candados.txt", t.lugares(clase::CANDADO)),
        ("usb.txt", t.usb()),
        ("servicios.txt", t.servicios()),
        ("llamadas.txt", t.llamadas()),
        ("linux.txt", t.linux()),
        ("ultimo.txt", escritorio::ultimo(&t.m)),
        ("cuadros.txt", escritorio::cuadros_en_detalle(&t.m)),
        ("fluidez.txt", escritorio::fluidez(&t.m)),
        ("respuesta.txt", escritorio::respuesta(&t.m)),
        ("nucleos.txt", escritorio::nucleos(&t.m)),
        ("programas.txt", escritorio::programas(&t.m)),
        ("vueltas.txt", escritorio::vueltas(&t.m)),
        ("configuracion.txt", escritorio::configuracion(&t.m)),
        ("estadisticas.txt", t.m.estadisticas.clone()),
    ];
    for (nombre, texto) in informes {
        let ruta = carpeta.join(nombre);
        fs::write(&ruta, texto).map_err(|e| format!("escribir {}: {e}", ruta.display()))?;
        println!("{}", ruta.display());
    }
    Ok(())
}

fn segundos(t: &str) -> R<i64> {
    t.parse::<f64>().map(|s| (s * 1e9) as i64).map_err(|e| format!("«{t}» no son segundos: {e}"))
}

/// `procesador.txt` de solo un tramo.
pub fn tramo(carpeta: &Path, desde: &str, hasta: &str) -> R<()> {
    print!("{}", Todo::abrir_tramo(carpeta, Some((segundos(desde)?, segundos(hasta)?)))?.procesador());
    Ok(())
}

/// Cada valor que anotó un contador, con su segundo.
pub fn contador(carpeta: &Path, nombre: &str) -> R<()> {
    let t = Todo::abrir(carpeta)?;
    for n in t.notas(nota::CONTADOR).filter(|n| n.texto() == nombre) {
        println!("{:10.3} {:12}", n.instante as f64 / 1e9, n.valor);
    }
    Ok(())
}

pub fn listar_cuadros(carpeta: &Path, desde: &str, hasta: &str) -> R<()> {
    let (desde, hasta) = (segundos(desde)?, segundos(hasta)?);
    print!("{}", escritorio::cuadros_entre(&Todo::abrir(carpeta)?.m, desde, hasta));
    Ok(())
}

/// Las dos mediciones no duran lo mismo ni hacen lo mismo: se compara lo que
/// cuesta cada vez, y el procesador por segundo medido.
pub fn comparar(antes: &Path, despues: &Path) -> R<()> {
    let (a, b) = (Todo::abrir(antes)?, Todo::abrir(despues)?);
    println!("antes: {:.0} s medidos; después: {:.0} s", a.m.segundos(), b.m.segundos());
    let filas = |t: &Todo| {
        let mut f: BTreeMap<String, (u64, u64, u64)> = BTreeMap::new();
        for n in t.notas(nota::USB_ORDEN).filter(|n| !n.bytes.is_empty()) {
            let que = ["leer", "escribir", "vaciar"].get(usize::from(n.bytes[0])).copied().unwrap_or("?");
            juntar(&mut f, format!("orden USB: {que}"), (1, n.valor, 0));
        }
        for v in escritorio::cuadros(&t.m) {
            juntar(&mut f, "cuadro del escritorio".into(), (1, v.total, 0));
            for (nombre, ns) in parte::NOMBRES.iter().zip(v.c.partes) {
                juntar(&mut f, format!("cuadro: {nombre}"), (1, ns.into(), 0));
            }
        }
        for (l, (veces, ns)) in &t.m.cuentas {
            juntar(&mut f, format!("núcleo: {}", t.n.cuenta(*l)), (*veces, *ns, 0));
        }
        for ((proceso, clave, lugar), x) in &t.m.tablas {
            let que = match *clave {
                nota::LINUX => format!("Linux: {}", t.n.linux(u32::from(*lugar))),
                nota::VUELTA => format!("escritorio: {}", vuelta::NOMBRES.get(usize::from(*lugar)).unwrap_or(&"?")),
                nota::DIBUJAR => format!("{}: {}", t.m.nombre(*proceso), dibujar::NOMBRES.get(usize::from(*lugar)).unwrap_or(&"?")),
                nota::SERVICIO if usize::from(*lugar) < OPERACIONES => {
                    let s = t.m.nombre(*proceso);
                    format!("servicio {s}: {}", t.n.operacion(&s, u32::from(*lugar)))
                }
                _ => continue,
            };
            juntar(&mut f, que, *x);
        }
        f
    };
    let (fa, fb) = (filas(&a), filas(&b));
    println!("\n== Lo que cuesta cada vez, en µs\n      antes     después   cambio   veces antes/después");
    let mut v: Vec<_> = fa.iter().filter_map(|(k, x)| Some((k, x, fb.get(k)?))).filter(|(_, x, y)| x.0 != 0 && y.0 != 0).collect();
    v.sort_by_key(|(_, x, _)| std::cmp::Reverse(x.1));
    for (que, x, y) in v.into_iter().take(TOPE) {
        let (m, n) = (entre(x.1, x.0) / 1e3, entre(y.1, y.0) / 1e3);
        println!("{m:11.2} {n:11.2} {:+7.0}%  {:>10}/{:<10} {que}", (n / m.max(1e-9) - 1.0) * 100.0, x.0, y.0);
    }
    let funciones = |t: &Todo| {
        let mut f: BTreeMap<String, u64> = BTreeMap::new();
        for p in t.de_clase(clase::MUESTRA).filter(|p| p.modo != modo::HUESPED) {
            if let Some((n, x)) = t.s.pila(&t.m, p).first() {
                *f.entry(format!("{}: {}", if *n { "núcleo".into() } else { de_donde(&t.m, p) }, x.funcion)).or_default() += p.veces;
            }
        }
        f
    };
    let (ca, cb) = (funciones(&a), funciones(&b));
    println!("\n== Procesador por función, en ms por segundo medido\n    antes  después");
    let por_segundo = |t: &Todo, veces: u64| t.segundos_de(veces) * 1e3 / t.m.segundos().max(1e-9);
    let mut v: Vec<(f64, f64, &String)> = ca
        .keys()
        .chain(cb.keys())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .map(|k| (por_segundo(&a, ca.get(k).copied().unwrap_or(0)), por_segundo(&b, cb.get(k).copied().unwrap_or(0)), k))
        .collect();
    v.sort_by(|x, y| y.0.max(y.1).total_cmp(&x.0.max(x.1)));
    for (x, y, k) in v.into_iter().take(TOPE) {
        println!("{x:9.3} {y:8.3}  {k}");
    }
    Ok(())
}
