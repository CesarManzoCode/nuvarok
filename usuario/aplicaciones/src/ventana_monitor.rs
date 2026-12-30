//! El monitor: memoria, procesador, procesos de la sesión y estado del equipo.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use aplicaciones::rutas;
use biblioteca as nv;
use dibujo::Rect;
use entorno::sesion::Sesion;
use entorno::sistema::{Estado, ProcesoLanzado};
use entorno::ventanas::{Escritorio, Suceso};
use nv::tiempo::Instante;

use crate::base::{App, Escena};
use crate::controles::{
    Botones, Columna, DeMenu, Dialogo, IZQUIERDO, Lista, Menu, Raton, alto_boton, ancho_desplazamiento, encabezados, medidor,
    parte, pide_menu, repartir, repartir_columnas, todo,
};
use crate::estilos::Control;

const TERMINAR: u32 = 1;
const CADA: u64 = 1000;
/// Muestras que se guardan como mucho.
const MUESTRAS: usize = 36_000;
const PARTES: [&str; 5] = ["equipo", "memoria", "graficas", "procesos", "acciones"];
const COLUMNAS: [Columna; 5] =
    [("id", "Id", 8), ("proceso", "Proceso", 0), ("memoria", "Memoria", 12), ("tiempo", "Tiempo", 12), ("cpu", "CPU", 8)];
const BOTONES: [(&str, &str); 1] = [("terminar", "Terminar")];
const ATAJOS: [(&str, &str); 1] = [("suprimir", "terminar")];

/// Lo que la configuración decide de esta ventana.
#[derive(Default)]
struct Opciones {
    botones: Botones,
    partes: Vec<&'static str>,
    columnas: Vec<Columna>,
    /// Las gráficas: de qué, en su orden.
    graficas: Vec<&'static str>,
    segundos: u64,
    /// Cada cuánto se mide, en milisegundos.
    cada: u64,
    orden: (String, bool),
}

impl Opciones {
    fn de(app: &App) -> Opciones {
        let graficas = app
            .opcion("graficas")
            .unwrap_or("procesador")
            .split(',')
            .filter_map(|g| ["procesador", "memoria"].into_iter().find(|x| *x == g.trim()))
            .collect();
        let (orden, atras) = app.orden("id");
        Opciones {
            botones: Botones::nuevos(app, &BOTONES, &ATAJOS),
            partes: app.partes(&PARTES),
            columnas: app.columnas(&COLUMNAS),
            graficas,
            segundos: app.entero("segundos", 60).clamp(10, 3600) as u64,
            cada: app.cada(CADA).como_ms(),
            orden: (String::from(orden), atras),
        }
    }

    fn muestras(&self) -> usize {
        ((self.segundos * 1000 / self.cada.max(1)) as usize).clamp(2, MUESTRAS)
    }
}

#[derive(Default)]
struct Monitor {
    estado: Option<Estado>,
    procesos: Vec<ProcesoLanzado>,
    /// Por proceso: milésimas de un procesador en el último segundo.
    usos: BTreeMap<u64, u64>,
    tiempos: BTreeMap<u64, u64>,
    antes: Option<Instante>,
    /// Milésimas de procesador y de memoria usadas en cada medida.
    historia: VecDeque<(u32, u32)>,
    opciones: Opciones,
    lista: Lista,
    errores: Vec<String>,
    menu: Option<Menu>,
    /// Con el id del proceso que se pide terminar.
    dialogo: Option<(Dialogo, Option<u64>)>,
}

struct Zonas {
    equipo: Rect,
    memoria: Rect,
    graficas: Vec<Rect>,
    cabecera: Rect,
    lista: Rect,
    botones: Rect,
    error: Rect,
}

fn zonas(escena: &Escena, o: &Opciones) -> Zonas {
    let (em, r) = (escena.em(), escena.renglon());
    let ancho = escena.ancho - em;
    let grafica = (escena.alto / 5).max(2 * r);
    let cuantas = o.graficas.len() as i32;
    let acciones = alto_boton(escena) + em;
    let alto = |p: &str| match p {
        "equipo" => 3 * r + em / 2,
        "memoria" => 2 * r + em / 2,
        "graficas" if cuantas > 0 => cuantas * (grafica + em / 2),
        "acciones" => acciones,
        "procesos" => 0,
        // Sin gráficas no ocupa; `repartir` daría el resto a un cero.
        _ => -1,
    };
    let visibles: Vec<&'static str> = o.partes.iter().copied().filter(|p| alto(p) >= 0).collect();
    let l = repartir(&visibles, todo(escena), alto);
    let en = |p: &str, de: i32, alto: i32| {
        let p = parte(&l, p);
        if p.vacio() { p } else { Rect::nuevo(em / 2, p.y + de, ancho, alto.min(p.alto - de).max(0)) }
    };
    let graficas = (0..cuantas).map(|i| en("graficas", i * (grafica + em / 2), grafica)).collect();
    let procesos = parte(&l, "procesos");
    let abajo = parte(&l, "acciones");
    let (mut botones, mut error) = (Rect::default(), Rect::default());
    if !abajo.vacio() {
        botones = Rect::nuevo(0, abajo.y, escena.ancho, acciones);
        let derecha = o.botones.sitios(escena, abajo.y).last().map_or(em / 2, |b| b.0.derecha() + em);
        let y = abajo.y + em / 2;
        error = Rect::nuevo(derecha, y, escena.ancho - derecha - em, alto_boton(escena));
    }
    Zonas {
        equipo: en("equipo", em / 2, 3 * r),
        memoria: en("memoria", 0, 2 * r),
        graficas,
        cabecera: en("procesos", 0, r),
        lista: en("procesos", r, procesos.alto - r - em / 2),
        botones,
        error,
    }
}

fn duracion(ns: u64) -> String {
    let s = ns / 1_000_000_000;
    format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

impl Monitor {
    fn medir(&mut self, s: &Sesion) {
        self.errores.clear();
        let ahora = Instante::ahora();
        match s.sistema.estado() {
            Ok(e) => {
                let usada = e.memoria_total.saturating_sub(e.memoria_libre);
                let memoria = (u128::from(usada) * 1000 / u128::from(e.memoria_total.max(1))).min(1000) as u32;
                self.historia.push_back((e.uso_milesimas.min(1000), memoria));
                while self.historia.len() > self.opciones.muestras() {
                    self.historia.pop_front();
                }
                self.estado = Some(e);
            }
            Err(f) => self.errores.push(format!("estado: {}", f)),
        }
        match s.sistema.procesos() {
            Ok(p) => {
                let pasado = self.antes.map_or(0, |a| ahora.duracion_desde(a).como_ns());
                self.usos = p
                    .iter()
                    .filter_map(|p| {
                        let antes = self.tiempos.get(&p.id)?;
                        let uso = u128::from(p.tiempo_ns.saturating_sub(*antes)) * 1000 / u128::from(pasado.max(1));
                        Some((p.id, uso as u64))
                    })
                    .collect();
                self.tiempos = p.iter().map(|p| (p.id, p.tiempo_ns)).collect();
                self.antes = Some(ahora);
                let elegido = self.procesos.get(self.lista.elegido).map(|p| p.id);
                self.procesos = p;
                self.ordenar(elegido);
            }
            Err(f) => self.errores.push(format!("procesos: {}", f)),
        }
    }

    /// Ordena y deja señalado el proceso `elegido`.
    fn ordenar(&mut self, elegido: Option<u64>) {
        let usos = &self.usos;
        match self.opciones.orden.0.as_str() {
            "proceso" => self.procesos.sort_by(|a, b| a.nombre.cmp(&b.nombre)),
            "memoria" => self.procesos.sort_by_key(|p| p.memoria),
            "tiempo" => self.procesos.sort_by_key(|p| p.tiempo_ns),
            "cpu" => self.procesos.sort_by_key(|p| usos.get(&p.id).copied().unwrap_or(0)),
            _ => self.procesos.sort_by_key(|p| p.id),
        }
        if self.opciones.orden.1 {
            self.procesos.reverse();
        }
        if let Some(i) = elegido.and_then(|id| self.procesos.iter().position(|p| p.id == id)) {
            self.lista.elegido = i;
        }
    }

    fn terminar(&mut self, id: u64, s: &Sesion) {
        if let Err(f) = s.sistema.terminar(id) {
            self.dialogo = Some((Dialogo::error("No se pudo terminar", format!("{}", f)), None));
        }
        self.medir(s);
    }

    fn pedida(&mut self, accion: &str, app: &App, s: &Sesion, menu: (i32, i32)) {
        match accion {
            "terminar" if !app.confirmar() => {
                if let Some(id) = self.procesos.get(self.lista.elegido).map(|p| p.id) {
                    self.terminar(id, s);
                }
            }
            "terminar" => self.pedir_terminar(),
            "menu" => self.menu = Some(Menu::nuevo(menu.0, menu.1, vec![("Terminar", TERMINAR)])),
            "actualizar" => self.medir(s),
            _ => {}
        }
    }

    fn pedir_terminar(&mut self) {
        let Some(p) = self.procesos.get(self.lista.elegido) else { return };
        let texto = format!("Terminar «{}» (proceso {}). Lo que no haya guardado se pierde.", p.nombre, p.id);
        let mut d = Dialogo::nuevo("Terminar proceso", texto, None, &["Terminar", "Cancelar"]);
        d.enfocar(1);
        self.dialogo = Some((d, Some(p.id)));
    }

    fn suceso(&mut self, x: &Suceso, app: &App, s: &Sesion) {
        if *x == Suceso::Tema {
            self.opciones = Opciones::de(app);
            let elegido = self.procesos.get(self.lista.elegido).map(|p| p.id);
            return self.ordenar(elegido);
        }
        let escena = app.escena();
        let z = zonas(&escena, &self.opciones);
        if let Some((d, id)) = &mut self.dialogo {
            let id = *id;
            if let Some(b) = d.suceso(&escena, x, &app.esc) {
                self.dialogo = None;
                if let (0, Some(id)) = (b, id) {
                    self.terminar(id, s);
                }
            }
            return;
        }
        if let Some(m) = &mut self.menu {
            match m.suceso(&escena, x) {
                DeMenu::Nada => {}
                DeMenu::Cerrar => self.menu = None,
                DeMenu::Elegido(_) => {
                    self.menu = None;
                    self.pedida("terminar", app, s, (0, 0));
                }
            }
            return;
        }
        let renglon = escena.alto_fila();
        let visibles = Lista::visibles(z.lista, renglon);
        let fila = self.lista.elegido.saturating_sub(self.lista.primero) as i32;
        let junto = (z.lista.x + 40, z.lista.y + (fila + 1) * renglon);
        match x {
            Suceso::Tecla(t) if t.presionada => {
                if let Some(a) = app.atajo(t, &ATAJOS) {
                    self.pedida(&a, app, s, junto);
                } else if self.lista.tecla(t, self.procesos.len(), visibles) {
                } else if pide_menu(t) {
                    self.pedida("menu", app, s, junto);
                }
            }
            Suceso::Rueda { pasos, .. } => self.lista.rueda(*pasos, self.procesos.len(), visibles),
            Suceso::Raton { .. } => {
                let Some(m) = Raton::de(x) else { return };
                if m.pulsado(IZQUIERDO)
                    && let Some(a) = self.opciones.botones.en(&escena, z.botones, m)
                {
                    return self.pedida(a, app, s, junto);
                }
                let barra = ancho_desplazamiento(&escena);
                if let Some(c) = self.lista.raton(z.lista, renglon, barra, self.procesos.len(), m) {
                    self.pedida(&app.clic(&c, ["", "", "menu", ""]), app, s, (m.x, m.y));
                }
            }
            _ => {}
        }
    }

    /// Una gráfica de la historia: `de` saca su valor de cada medida.
    fn grafica(&self, escena: &mut Escena, r: Rect, de: fn(&(u32, u32)) -> u32) {
        if r.vacio() {
            return;
        }
        let e = escena.estilo(Control::Grafico, &[]);
        escena.caja(r, &e);
        let muestras = self.opciones.muestras();
        // Con más medidas que puntos a lo ancho, cada barra junta varias.
        let barras = muestras.min(r.ancho.max(1) as usize);
        let ancho = (r.ancho / barras as i32).max(1);
        let sin = muestras - self.historia.len().min(muestras);
        for k in 0..barras {
            let (a, b) = (k * muestras / barras, (k + 1) * muestras / barras);
            if b <= sin {
                continue;
            }
            let uso = (a.max(sin)..b).filter_map(|i| self.historia.get(i - sin)).map(de).max().unwrap_or(0);
            let alto = (i64::from(uso) * i64::from(r.alto) / 1000) as i32;
            let x = r.x + k as i32 * ancho;
            escena.fondo(Rect::nuevo(x, r.abajo() - alto, (ancho - 1).max(1), alto), e.color);
        }
    }

    fn dibujar(&mut self, app: &mut App) {
        let mut escena = app.escena();
        let t = escena.tema;
        let z = zonas(&escena, &self.opciones);
        let (em, r) = (escena.em(), escena.renglon());
        let fila = |a: Rect, n: i32| Rect::nuevo(a.x, a.y + n * r, a.ancho, r.min(a.alto));
        if let Some(e) = &self.estado {
            if !z.equipo.vacio() {
                escena.texto(fila(z.equipo, 0), format!("{} · {} · encendido {}", e.maquina, e.persona, duracion(e.encendido_ns)), t.acento);
                let instalado = if e.instalado { "instalado en disco" } else { "todo en memoria" };
                let video = if e.hay_video { "con video" } else { "sin video" };
                escena.texto(fila(z.equipo, 1), format!("{} · {}", instalado, video), t.texto);
                escena.texto(fila(z.equipo, 2), format!("{} CPU · {} procesos · {} hilos", e.cpus, e.procesos, e.hilos), t.texto);
            }
            if !z.memoria.vacio() {
                let usada = e.memoria_total.saturating_sub(e.memoria_libre);
                escena.texto(
                    fila(z.memoria, 0),
                    format!("Memoria: {} de {} · libre {}", rutas::tamano(usada), rutas::tamano(e.memoria_total), rutas::tamano(e.memoria_libre)),
                    t.texto,
                );
                let barra = Rect::nuevo(z.memoria.x, z.memoria.y + r + r / 4, z.memoria.ancho, r / 2);
                medidor(&mut escena, barra, (u128::from(usada) * 1000 / u128::from(e.memoria_total.max(1))) as i64);
            }
        }
        let ultimo = self.historia.back().copied().unwrap_or((0, 0));
        let tiempo = match self.opciones.segundos {
            60 => String::from("último minuto"),
            s if s % 60 == 0 => format!("últimos {} minutos", s / 60),
            s => format!("últimos {} s", s),
        };
        for (area, que) in z.graficas.iter().zip(&self.opciones.graficas) {
            let (nombre, uso, de): (&str, u32, fn(&(u32, u32)) -> u32) =
                if *que == "memoria" { ("Memoria", ultimo.1, |m| m.1) } else { ("Procesador", ultimo.0, |m| m.0) };
            self.grafica(&mut escena, *area, de);
            let rotulo = format!("{} {}.{} % ({})", nombre, uso / 10, uso % 10, tiempo);
            escena.texto(Rect::nuevo(area.x + em / 2, area.y, area.ancho - em, r.min(area.alto)), rotulo, t.texto);
        }

        let columnas = &self.opciones.columnas;
        encabezados(&mut escena, z.cabecera, columnas);
        self.lista.ajustar(self.procesos.len(), Lista::visibles(z.lista, escena.alto_fila()));
        let (procesos, usos) = (&self.procesos, &self.usos);
        self.lista.dibujar(&mut escena, z.lista, procesos.len(), |escena, i, rect| {
            let p = &procesos[i];
            for (id, c) in repartir_columnas(rect, em, columnas) {
                let texto = match id {
                    "id" => format!("{}", p.id),
                    "proceso" => p.nombre.clone(),
                    "memoria" => rutas::tamano(p.memoria),
                    "tiempo" => duracion(p.tiempo_ns),
                    _ => usos.get(&p.id).map_or(String::from("—"), |u| format!("{}.{} %", u / 10, u % 10)),
                };
                escena.texto(c, texto, escena.tema.texto);
            }
        });
        self.opciones.botones.dibujar(&mut escena, z.botones, |_| false);
        escena.texto(z.error, self.errores.join(" · "), t.error);
        if let Some(m) = &self.menu {
            m.dibujar(&mut escena);
        }
        if let Some((d, _)) = &mut self.dialogo {
            d.dibujar(&mut escena);
        }
        app.mostrar(escena);
    }
}

pub fn correr(s: &Sesion, esc: Escritorio) -> Result<(), String> {
    let mut app = App::nueva(esc, "Monitor", 640, 520)?;
    let mut x = Monitor { opciones: Opciones::de(&app), ..Monitor::default() };
    let mut proxima = Instante::ahora();
    loop {
        if proxima.vencido() {
            x.medir(s);
            proxima = Instante::ahora().mas(app.cada(CADA));
        }
        x.dibujar(&mut app);
        let sucesos = app.esperar(proxima.plazo()).map_err(|e| format!("se perdió la ventana: {}", e.nombre()))?;
        for suceso in &sucesos {
            if *suceso == Suceso::Cerrar {
                app.cerrar();
                return Ok(());
            }
            x.suceso(suceso, &app, s);
        }
    }
}
