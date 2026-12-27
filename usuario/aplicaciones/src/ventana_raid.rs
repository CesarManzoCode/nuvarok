//! La ventana de los volúmenes que el firmware hizo con varios discos: verlos,
//! armarlos, soltarlos y cambiarles discos. Lo que escribe pide el super sudo.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use dibujo::Rect;
use entorno::ancla::{Disco, GrupoRaid, VolumenRaid, opcion_raid, proteccion};
use entorno::llamar::R;
use entorno::sesion::Sesion;
use entorno::terminal::tecla;
use entorno::ventanas::{Escritorio, Suceso};
use nv::Error;
use nv::tiempo::{Duracion, Instante};

use biblioteca as nv;

use crate::base::{App, Escena};
use crate::controles::{Campo, Dialogo, IZQUIERDO, Lista, Raton, boton, botonera};

const BOTONES: [&str; 7] = ["Armar", "Armar para leer", "Soltar", "Dar un disco", "Sacar miembro", "Comprobar", "Mirar otra vez"];
/// Cada cuánto se vuelve a mirar mientras un volumen trabaja. Mirar lee de los
/// discos que no están armados: sin nada en curso solo se hace a pedido.
const CADA: Duracion = Duracion::desde_s(5);

#[derive(Clone)]
enum Hacer {
    Armar { disco: u32, volumen: String, opciones: u32 },
    Soltar { nodo: u32 },
    Agregar { nodo: u32, disco: u32 },
    Sacar { nodo: u32, miembro: u32 },
    Comprobar { nodo: u32 },
}

/// Para qué es el diálogo abierto.
enum Pide {
    /// Solo se lee.
    Nada,
    Confirmar(Hacer),
    /// El número del disco para un volumen, o del miembro que sale.
    Disco(VolumenRaid),
    Miembro(VolumenRaid),
    SuperSudo(Hacer),
}

struct Ventana<'a> {
    s: &'a Sesion,
    grupos: Vec<GrupoRaid>,
    /// Cada volumen, por grupo y por su lugar en él.
    filas: Vec<(usize, usize)>,
    lista: Lista,
    foco: usize,
    aviso: String,
    error: String,
    dialogo: Option<(Dialogo, Pide)>,
}

fn tamano(bytes: u64) -> String {
    match bytes {
        b if b >= 1 << 40 => format!("{}.{} TiB", b >> 40, (b >> 30) % 1024 * 10 / 1024),
        b if b >= 1 << 30 => format!("{} GiB", b >> 30),
        b => format!("{} MiB", b >> 20),
    }
}

impl Ventana<'_> {
    fn mirar(&mut self) {
        match self.s.ancla.raid() {
            Ok((grupos, fallos)) => {
                self.filas = grupos.iter().enumerate().flat_map(|(g, x)| (0..x.volumenes.len()).map(move |v| (g, v))).collect();
                let rotos = grupos.iter().filter(|g| !g.fallo.is_empty()).map(|g| g.fallo.clone());
                self.error = fallos.into_iter().chain(rotos).collect::<Vec<_>>().join("\n");
                self.grupos = grupos;
            }
            Err(f) => self.error = f.to_string(),
        }
    }

    fn trabaja(&self) -> bool {
        self.grupos.iter().flat_map(|g| &g.volumenes).any(|v| v.trabajando)
    }

    fn actual(&self) -> Option<(&GrupoRaid, &VolumenRaid)> {
        let &(g, v) = self.filas.get(self.lista.elegido)?;
        let grupo = self.grupos.get(g)?;
        Some((grupo, grupo.volumenes.get(v)?))
    }

    fn detalle(&self) -> Vec<String> {
        let Some((g, v)) = self.actual() else {
            return Vec::from([String::from("No hay volúmenes de RAID hechos por el firmware.")]);
        };
        let discos: Vec<String> = g.discos.iter().map(|(id, nombre)| format!("{} «{}»", id, nombre)).collect();
        let mut t = Vec::from([format!("{} en los discos {}", g.formato, discos.join(", "))]);
        if !g.repuestos.is_empty() {
            t.push(format!("De repuesto: {}", g.repuestos.join(", ")));
        }
        t.push(match (v.armado, v.solo_lectura) {
            (true, true) => format!("Armado de solo lectura: es el disco {}", v.disco),
            (true, false) => format!("Armado: es el disco {}", v.disco),
            _ => String::from("Sin armar"),
        });
        if v.trabajando && v.total != 0 {
            t.push(format!("Va en {} %", u128::from(v.hecho) * 100 / u128::from(v.total)));
        }
        t.extend(v.lugares.iter().cloned());
        t
    }

    /// Los botones y dónde va la lista.
    fn sitios(&self, escena: &Escena) -> (Vec<Rect>, Rect) {
        let (rects, abajo) = botonera(escena, &BOTONES);
        let em = escena.em();
        let filas = self.filas.len().clamp(1, 6) as i32;
        (rects, Rect::nuevo(em, abajo + em, escena.ancho - 2 * em, filas * escena.renglon()))
    }

    fn dibujar(&mut self, app: &mut App) {
        let mut escena = app.escena();
        let t = escena.tema;
        let (rects, area) = self.sitios(&escena);
        for (i, (r, texto)) in rects.iter().zip(BOTONES).enumerate() {
            boton(&mut escena, *r, texto, i == self.foco);
        }
        let alto = escena.renglon();
        self.lista.ajustar(self.filas.len(), Lista::visibles(area, alto));
        let renglones: Vec<String> = self
            .filas
            .iter()
            .filter_map(|&(g, v)| self.grupos.get(g)?.volumenes.get(v))
            .map(|v| format!("{}   {}   {}   {}", v.nombre, v.nivel, tamano(v.bytes), v.estado))
            .collect();
        self.lista.dibujar(&mut escena, area, renglones.len(), |e, i, r| {
            if let Some(x) = renglones.get(i) {
                e.texto(r, x.clone(), t.texto);
            }
        });
        let mut y = area.abajo() + escena.em();
        let detalle = self.detalle();
        let pie = [(self.aviso.as_str(), t.acento), (self.error.as_str(), t.error)];
        for (linea, color) in detalle.iter().map(|l| (l.as_str(), t.texto)).chain(pie.into_iter().flat_map(|(x, c)| x.lines().map(move |l| (l, c)))) {
            escena.texto(Rect::nuevo(area.x, y, area.ancho, alto), linea, color);
            y += alto;
        }
        if let Some((d, _)) = &mut self.dialogo {
            d.dibujar(&mut escena);
        }
        app.mostrar(escena);
    }

    fn pedir(&self, que: &Hacer) -> R<String> {
        let a = &self.s.ancla;
        Ok(match que {
            Hacer::Armar { disco, volumen, opciones } => {
                format!("Armado: {}. Se monta con «montar» en la terminal.", a.raid_armar(*disco, volumen, *opciones)?.join(", "))
            }
            Hacer::Soltar { nodo } => a.raid_soltar(*nodo).map(|()| String::from("Suelto."))?,
            Hacer::Agregar { nodo, disco } => a.raid_agregar(*nodo, *disco).map(|()| String::from("Disco sumado."))?,
            Hacer::Sacar { nodo, miembro } => a.raid_sacar(*nodo, *miembro).map(|()| String::from("Miembro fuera."))?,
            Hacer::Comprobar { nodo } => a.raid_comprobar(*nodo, false).map(|()| String::from("Comprobando."))?,
        })
    }

    fn hacer(&mut self, que: Hacer) {
        match self.pedir(&que) {
            Ok(t) => (self.aviso, self.dialogo) = (t, None),
            Err(f) if f.error == Error::SinDerechos => {
                let mut campo = Campo::nuevo("");
                campo.oculto = true;
                let d = Dialogo::nuevo("Super sudo", f.texto, Some(campo), &["Aceptar", "Cancelar"]);
                self.dialogo = Some((d, Pide::SuperSudo(que)));
                return;
            }
            Err(f) => self.dialogo = Some((Dialogo::error("No se pudo", f.texto), Pide::Nada)),
        }
        self.mirar();
    }

    /// Levanta lo que hace falta, lo hace y lo vuelve a bajar.
    fn con_super_sudo(&mut self, que: Hacer, clave: &[u8]) {
        // Dar un disco lo borra, y puede ser el que arranca otra cosa.
        let piden = if matches!(que, Hacer::Agregar { .. }) { proteccion::DISCOS | proteccion::ARRANQUE } else { proteccion::DISCOS };
        let r = self.s.ancla.levantar(piden, 1, clave).and_then(|()| {
            let r = self.pedir(&que);
            if let Err(f) = self.s.ancla.bajar() {
                nv::eprintln!("aplicaciones: el super sudo no se pudo bajar: {}", f);
            }
            r
        });
        match r {
            Ok(t) => self.aviso = t,
            Err(f) => self.dialogo = Some((Dialogo::error("No se pudo", f.texto), Pide::Nada)),
        }
        self.mirar();
    }

    fn preguntar(&mut self, titulo: &str, texto: String, si: &'static str, pide: Pide) {
        let campo = matches!(pide, Pide::Disco(_) | Pide::Miembro(_)).then(|| Campo::nuevo(""));
        let sin_campo = campo.is_none();
        let mut d = Dialogo::nuevo(titulo, texto, campo, &[si, "Cancelar"]);
        if sin_campo {
            // Lo que se pierde no se acepta sin querer.
            d.enfocar(1);
        }
        self.dialogo = Some((d, pide));
    }

    fn pulsar(&mut self, i: usize) {
        self.aviso.clear();
        if i == 6 {
            return self.mirar();
        }
        let Some((g, v)) = self.actual() else { return };
        let (v, disco) = (v.clone(), g.discos.first().map(|d| d.0));
        if i < 2 {
            let Some(disco) = disco.filter(|_| !v.armado) else {
                self.aviso = String::from("Ya está armado.");
                return;
            };
            let opciones = if i == 1 { opcion_raid::SOLO_LECTURA } else { 0 };
            let que = |mas: u32| Hacer::Armar { disco, volumen: v.nombre.clone(), opciones: opciones | mas };
            // `lugares` dice lo que falta: sin un disco se avisa antes.
            if v.lugares.iter().any(|l| l.starts_with("lugar ")) {
                let texto = format!("A «{}» le falta algo:\n{}\nSe puede armar así; si falla otro disco se pierde.", v.nombre, v.lugares.join("\n"));
                return self.preguntar("Armar incompleto", texto, "Armar", Pide::Confirmar(que(opcion_raid::INCOMPLETO)));
            }
            return self.hacer(que(0));
        }
        if !v.armado {
            self.aviso = String::from("Primero hay que armarlo.");
            return;
        }
        match i {
            2 => self.hacer(Hacer::Soltar { nodo: v.nodo }),
            3 => match self.s.ancla.discos() {
                Ok(discos) => {
                    let suyos = self.actual().map(|(g, _)| g.discos.iter().map(|d| d.0).collect::<Vec<_>>()).unwrap_or_default();
                    let ajeno = |d: &&Disco| d.interno && !d.arranque && d.id != v.disco && !suyos.contains(&d.id);
                    let lista: Vec<String> = discos.iter().filter(ajeno).map(|d| format!("{}: {} ({})", d.id, d.nombre, tamano(d.bytes()))).collect();
                    if lista.is_empty() {
                        self.aviso = String::from("No hay otro disco interno que darle.");
                        return;
                    }
                    let texto = format!("Número del disco. Se pierde TODO lo que tenga.\n{}", lista.join("\n"));
                    self.preguntar("Dar un disco al RAID", texto, "Dar", Pide::Disco(v));
                }
                Err(f) => self.dialogo = Some((Dialogo::error("No se pudieron ver los discos", f.texto), Pide::Nada)),
            },
            4 => {
                let texto = format!("Número del miembro que se da por fallido.\n{}", v.lugares.join("\n"));
                self.preguntar("Sacar un miembro", texto, "Sacar", Pide::Miembro(v));
            }
            _ => self.hacer(Hacer::Comprobar { nodo: v.nodo }),
        }
    }

    fn contestar(&mut self, pide: Pide, valor: String, boton: usize) {
        if boton != 0 {
            return;
        }
        let numero = valor.trim().parse::<u32>();
        match (pide, numero) {
            (Pide::Nada, _) => {}
            (Pide::Confirmar(que), _) => self.hacer(que),
            (Pide::SuperSudo(que), _) => self.con_super_sudo(que, valor.as_bytes()),
            (Pide::Disco(v), Ok(disco)) => {
                let texto = format!("El disco {} pasa a ser del RAID de «{}» y se borra entero.", disco, v.nombre);
                self.preguntar("¿Borrar el disco?", texto, "Borrar y dar", Pide::Confirmar(Hacer::Agregar { nodo: v.nodo, disco }));
            }
            (Pide::Miembro(v), Ok(miembro)) => self.hacer(Hacer::Sacar { nodo: v.nodo, miembro }),
            (Pide::Disco(_) | Pide::Miembro(_), Err(_)) => self.aviso = format!("«{}» no es un número.", valor),
        }
    }

    fn suceso(&mut self, app: &mut App, s: &Suceso) {
        let escena = app.escena();
        if let Some((d, _)) = &mut self.dialogo {
            if let Some(b) = d.suceso(&escena, s, &app.esc)
                && let Some((d, pide)) = self.dialogo.take()
            {
                let valor = d.campo.as_ref().map(Campo::valor).unwrap_or_default();
                self.contestar(pide, valor, b);
            }
            return;
        }
        let (botones, area) = self.sitios(&escena);
        let visibles = Lista::visibles(area, escena.renglon());
        match s {
            Suceso::Tecla(t) if t.presionada => {
                if self.lista.tecla(t, self.filas.len(), visibles) {
                } else if t.es_entrar() {
                    self.pulsar(self.foco);
                } else if t.codigo == tecla::IZQUIERDA || (t.codigo == tecla::TABULADOR && t.mayus) {
                    self.foco = (self.foco + BOTONES.len() - 1) % BOTONES.len();
                } else if t.codigo == tecla::DERECHA || t.codigo == tecla::TABULADOR {
                    self.foco = (self.foco + 1) % BOTONES.len();
                }
            }
            Suceso::Raton { .. } => {
                let Some(m) = Raton::de(s) else { return };
                if let Some(i) = botones.iter().position(|r| m.pulsado(IZQUIERDO) && m.en(*r)) {
                    self.foco = i;
                    self.pulsar(i);
                } else {
                    let _ = self.lista.raton(area, escena.renglon(), escena.e, self.filas.len(), m);
                }
            }
            _ => {}
        }
    }
}

pub fn correr(s: &Sesion, esc: Escritorio) -> Result<(), String> {
    let mut app = App::nueva(esc, "Discos en RAID", 760, 460)?;
    let mut x = Ventana {
        s,
        grupos: Vec::new(),
        filas: Vec::new(),
        lista: Lista::default(),
        foco: 0,
        aviso: String::new(),
        error: String::new(),
        dialogo: None,
    };
    x.mirar();
    let mut proxima = Instante::ahora().mas(CADA);
    loop {
        if proxima.vencido() {
            if x.trabaja() && x.dialogo.is_none() {
                x.mirar();
            }
            proxima = Instante::ahora().mas(CADA);
        }
        x.dibujar(&mut app);
        let sucesos = app.esperar(proxima.plazo()).map_err(|e| format!("se perdió la ventana: {}", e.nombre()))?;
        for suceso in &sucesos {
            if *suceso == Suceso::Cerrar {
                app.cerrar();
                return Ok(());
            }
            x.suceso(&mut app, suceso);
        }
    }
}
