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
use entorno::terminal::tecla;
use entorno::ventanas::{Escritorio, Suceso};
use nv::tiempo::{Duracion, Instante};

use crate::base::{App, Escena};
use crate::controles::{Clic, DeMenu, Dialogo, IZQUIERDO, Lista, Menu, Raton, boton, pide_menu};

/// Segundos de la gráfica del procesador.
const MUESTRAS: usize = 60;
const TERMINAR: u32 = 1;

#[derive(Default)]
struct Monitor {
    estado: Option<Estado>,
    procesos: Vec<ProcesoLanzado>,
    /// Por proceso: milésimas de un procesador en el último segundo.
    usos: BTreeMap<u64, u64>,
    tiempos: BTreeMap<u64, u64>,
    antes: Option<Instante>,
    historia: VecDeque<u32>,
    lista: Lista,
    errores: Vec<String>,
    menu: Option<Menu>,
    /// Con el id del proceso que se pide terminar.
    dialogo: Option<(Dialogo, Option<u64>)>,
}

struct Zonas {
    equipo: Rect,
    memoria: Rect,
    grafica: Rect,
    cabecera: Rect,
    lista: Rect,
    terminar: Rect,
    error: Rect,
}

fn zonas(escena: &Escena) -> Zonas {
    let (em, r) = (escena.em(), escena.renglon());
    let ancho = escena.ancho - em;
    let equipo = Rect::nuevo(em / 2, em / 2, ancho, 3 * r);
    let memoria = Rect::nuevo(em / 2, equipo.abajo(), ancho, 2 * r);
    let grafica = Rect::nuevo(em / 2, memoria.abajo() + em / 2, ancho, (escena.alto / 5).max(2 * r));
    let cabecera = Rect::nuevo(em / 2, grafica.abajo() + em / 2, ancho, r);
    let terminar = Rect::nuevo(em / 2, escena.alto - 24 * escena.e - em / 2, 12 * em, 24 * escena.e);
    let error = Rect::nuevo(terminar.derecha() + em, terminar.y, escena.ancho - terminar.derecha() - 2 * em, terminar.alto);
    let lista = Rect::nuevo(em / 2, cabecera.abajo(), ancho, terminar.y - cabecera.abajo() - em / 2);
    Zonas { equipo, memoria, grafica, cabecera, lista, terminar, error }
}

fn columnas(r: Rect, em: i32) -> [Rect; 5] {
    let anchos = [8 * em, 12 * em, 12 * em, 8 * em];
    let nombre = (r.ancho - anchos.iter().sum::<i32>()).max(10 * em);
    let mut x = r.x + em / 2;
    [anchos[0], nombre, anchos[1], anchos[2], anchos[3]].map(|a| {
        let c = Rect::nuevo(x, r.y, a - em, r.alto);
        x += a;
        c
    })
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
                self.historia.push_back(e.uso_milesimas.min(1000));
                if self.historia.len() > MUESTRAS {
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
                self.procesos.sort_by_key(|p| p.id);
                if let Some(i) = elegido.and_then(|id| self.procesos.iter().position(|p| p.id == id)) {
                    self.lista.elegido = i;
                }
            }
            Err(f) => self.errores.push(format!("procesos: {}", f)),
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
        let escena = app.escena();
        let z = zonas(&escena);
        if let Some((d, id)) = &mut self.dialogo {
            let id = *id;
            if let Some(b) = d.suceso(&escena, x, &app.esc) {
                self.dialogo = None;
                if let (0, Some(id)) = (b, id) {
                    if let Err(f) = s.sistema.terminar(id) {
                        self.dialogo = Some((Dialogo::error("No se pudo terminar", format!("{}", f)), None));
                    }
                    self.medir(s);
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
                    self.pedir_terminar();
                }
            }
            return;
        }
        let renglon = escena.renglon();
        let visibles = Lista::visibles(z.lista, renglon);
        match x {
            Suceso::Tecla(t) if t.presionada => {
                if self.lista.tecla(t, self.procesos.len(), visibles) {
                } else if t.codigo == tecla::SUPRIMIR {
                    self.pedir_terminar();
                } else if pide_menu(t) {
                    let fila = self.lista.elegido.saturating_sub(self.lista.primero) as i32;
                    self.menu = Some(Menu::nuevo(z.lista.x + 40, z.lista.y + (fila + 1) * renglon, vec![("Terminar", TERMINAR)]));
                }
            }
            Suceso::Rueda { pasos, .. } => self.lista.rueda(*pasos, self.procesos.len(), visibles),
            Suceso::Raton { .. } => {
                let Some(m) = Raton::de(x) else { return };
                if m.pulsado(IZQUIERDO) && m.en(z.terminar) {
                    return self.pedir_terminar();
                }
                if let Some(Clic { derecho: true, .. }) =
                    self.lista.raton(z.lista, renglon, escena.e, self.procesos.len(), m)
                {
                    self.menu = Some(Menu::nuevo(m.x, m.y, vec![("Terminar", TERMINAR)]));
                }
            }
            _ => {}
        }
    }

    fn dibujar(&mut self, app: &mut App) {
        let mut escena = app.escena();
        let t = escena.tema;
        let z = zonas(&escena);
        let (em, r) = (escena.em(), escena.renglon());
        let fila = |a: Rect, n: i32| Rect::nuevo(a.x, a.y + n * r, a.ancho, r);
        if let Some(e) = &self.estado {
            escena.texto(fila(z.equipo, 0), format!("{} · {} · encendido {}", e.maquina, e.persona, duracion(e.encendido_ns)), t.acento);
            let instalado = if e.instalado { "instalado en disco" } else { "todo en memoria" };
            let video = if e.hay_video { "con video" } else { "sin video" };
            escena.texto(fila(z.equipo, 1), format!("{} · {}", instalado, video), t.texto);
            escena.texto(fila(z.equipo, 2), format!("{} CPU · {} procesos · {} hilos", e.cpus, e.procesos, e.hilos), t.texto);
            let usada = e.memoria_total.saturating_sub(e.memoria_libre);
            escena.texto(
                fila(z.memoria, 0),
                format!("Memoria: {} de {} · libre {}", rutas::tamano(usada), rutas::tamano(e.memoria_total), rutas::tamano(e.memoria_libre)),
                t.texto,
            );
            let barra = Rect::nuevo(z.memoria.x, z.memoria.y + r + r / 4, z.memoria.ancho, r / 2);
            escena.redondo(barra, t.realce);
            let parte = (u128::from(usada) * barra.ancho.max(0) as u128 / u128::from(e.memoria_total.max(1))) as i32;
            escena.redondo(Rect::nuevo(barra.x, barra.y, parte, barra.alto), t.acento);
        }
        escena.fondo(z.grafica, t.realce);
        let ancho = (z.grafica.ancho / MUESTRAS as i32).max(1);
        let desde = MUESTRAS - self.historia.len().min(MUESTRAS);
        for (i, uso) in self.historia.iter().enumerate() {
            let alto = (i64::from(*uso) * i64::from(z.grafica.alto) / 1000) as i32;
            let x = z.grafica.x + (desde + i) as i32 * ancho;
            escena.fondo(Rect::nuevo(x, z.grafica.abajo() - alto, ancho - 1, alto), t.acento);
        }
        let ultimo = self.historia.back().copied().unwrap_or(0);
        let rotulo = format!("Procesador {}.{} % (último minuto)", ultimo / 10, ultimo % 10);
        escena.texto(Rect::nuevo(z.grafica.x + em / 2, z.grafica.y, z.grafica.ancho - em, r), rotulo, t.texto);

        for (c, texto) in columnas(z.cabecera, em).into_iter().zip(["Id", "Proceso", "Memoria", "Tiempo", "CPU"]) {
            escena.texto(c, texto, t.tenue);
        }
        self.lista.ajustar(self.procesos.len(), Lista::visibles(z.lista, r));
        let (procesos, usos) = (&self.procesos, &self.usos);
        self.lista.dibujar(&mut escena, z.lista, procesos.len(), |escena, i, rect| {
            let p = &procesos[i];
            let uso = usos.get(&p.id).map_or(String::from("—"), |u| format!("{}.{} %", u / 10, u % 10));
            let textos = [format!("{}", p.id), p.nombre.clone(), rutas::tamano(p.memoria), duracion(p.tiempo_ns), uso];
            for (c, texto) in columnas(rect, em).into_iter().zip(textos) {
                escena.texto(c, texto, t.texto);
            }
        });
        boton(&mut escena, z.terminar, "Terminar", false);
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
    let mut x = Monitor::default();
    let mut proxima = Instante::ahora();
    loop {
        if proxima.vencido() {
            x.medir(s);
            proxima = Instante::ahora().mas(Duracion::desde_s(1));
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
