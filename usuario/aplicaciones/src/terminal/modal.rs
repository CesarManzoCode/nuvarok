//! Lo que se pregunta o se elige encima de la terminal: confirmaciones, un
//! renglón que escribir, etiquetas, la paleta de órdenes y redimensionar.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use dibujo::Rect;
use dibujo::rejilla::{Que, Reglas, Trozo};
use entorno::terminal::{Tecla, tecla};

use super::Terminal;
use super::acciones::ACCIONES;
use super::panel::{Clase, Seleccion};

/// Para qué es lo que se escribe.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Linea {
    Buscar,
    TituloPanel(u32),
    TituloPestana,
    Marcar,
    Unicode,
    Sesion,
}

pub enum Destino {
    Trozo(Trozo),
    Panel(u32),
    Pestana(usize),
}

pub struct Etiqueta {
    pub letras: String,
    pub donde: Rect,
    pub destino: Destino,
}

pub enum Modal {
    Confirmar { pregunta: String, accion: String },
    Pegar { pregunta: String, panel: u32, texto: String },
    Linea { para: Linea, rotulo: &'static str, texto: String },
    /// `hacer`: `abrir`, `copiar`, `pegar`, `ir` o `intercambiar`.
    Etiquetas { panel: u32, hacer: String, tecleado: String, items: Vec<Etiqueta> },
    Paleta { filtro: String, elegida: usize },
    Redimensionar,
}

/// Las acciones que casan con lo escrito.
pub fn filtradas(filtro: &str) -> impl Iterator<Item = &'static str> {
    ACCIONES.iter().copied().filter(move |a| filtro.split_whitespace().all(|p| a.contains(p)))
}

/// Una o dos letras por cada cosa.
fn rotulos(n: usize, de: &[char]) -> Vec<String> {
    let b = de.len().max(2);
    if n <= de.len() {
        return de.iter().take(n).map(|c| String::from(*c)).collect();
    }
    (0..n.min(b * b)).map(|i| [de[i / b % de.len()], de[i % b % de.len()]].iter().collect()).collect()
}

impl Terminal<'_> {
    pub(super) fn preguntar(&mut self, pregunta: &str, accion: &str) {
        self.modal = Some(Modal::Confirmar { pregunta: String::from(pregunta), accion: String::from(accion) });
        self.toda_de_nuevo();
    }

    /// Pregunta si `confirmar_cierre` lo pide para esas divisiones; `true` si
    /// preguntó (y entonces `accion` se hace al decir que sí).
    pub(super) fn cerrar_con_cuidado(&mut self, ids: &[u32], accion: &str) -> bool {
        let n = self.op().divisiones.confirmar_cierre;
        let ocupados = self.paneles.iter().filter(|p| ids.contains(&p.id) && p.ocupado()).count();
        let preguntar = n < 0 || (n > 0 && ocupados >= n as usize);
        if preguntar {
            self.preguntar(&format!("¿Cerrar? Hay {} con algo en marcha.", ocupados), accion);
        }
        preguntar
    }

    pub(super) fn pedir_salir(&mut self) {
        let ids: Vec<u32> = self.paneles.iter().map(|p| p.id).collect();
        // Cerrar otra vez mientras pregunta, cierra.
        if matches!(self.modal, Some(Modal::Confirmar { .. })) || !self.cerrar_con_cuidado(&ids, "salir_ya") {
            self.salir = true;
        }
    }

    pub(super) fn pedir_linea(&mut self, para: Linea, rotulo: &'static str, inicial: &str) {
        self.modal = Some(Modal::Linea { para, rotulo, texto: String::from(inicial) });
        self.toda_de_nuevo();
    }

    fn etiquetar(&mut self, panel: u32, hacer: &str, cosas: Vec<(Rect, Destino)>) {
        if cosas.is_empty() {
            return;
        }
        let de = self.op().divisiones.numeros.clone();
        let items = rotulos(cosas.len(), &de)
            .into_iter()
            .zip(cosas)
            .map(|(letras, (donde, destino))| Etiqueta { letras, donde, destino })
            .collect();
        self.modal = Some(Modal::Etiquetas { panel, hacer: String::from(hacer), tecleado: String::new(), items });
        self.toda_de_nuevo();
    }

    pub(super) fn elegir_ventana(&mut self, intercambiar: bool) {
        let activo = self.activo();
        let Some(t) = self.pestanas.get(self.actual) else { return };
        let cosas = t
            .ids
            .iter()
            .filter_map(|&id| {
                let p = &self.paneles[self.indice(id)?];
                let centro = Rect::nuevo(p.texto.x + p.texto.ancho / 2, p.texto.y + p.texto.alto / 2, 0, 0);
                (!p.marco.vacio() && !(intercambiar && id == activo)).then_some((centro, Destino::Panel(id)))
            })
            .collect();
        self.etiquetar(activo, if intercambiar { "intercambiar" } else { "ir" }, cosas);
    }

    pub(super) fn elegir_pestana(&mut self) {
        let (ancho, alto) = (self.app.v.ancho as i32, self.app.v.alto as i32);
        let n = self.pestanas.len() as i32;
        let cosas = (0..n)
            .map(|k| (Rect::nuevo(ancho / 2, alto / 2 - n * 10 + k * 20, 0, 0), Destino::Pestana(k as usize)))
            .collect();
        let activo = self.activo();
        self.etiquetar(activo, "ir", cosas);
    }

    pub(super) fn pistas(&mut self, id: u32, que: Que, hacer: &str) {
        let Some(i) = self.indice(id) else { return };
        let p = &self.paneles[i];
        let e = &p.op.enlaces;
        let reglas = Reglas { prefijos: &e.prefijos, excluidos: &e.excluidos };
        let arriba = p.rejilla.linea(0);
        let (cw, ch) = (p.texto.ancho / p.columnas as i32, p.texto.alto / p.filas as i32);
        let cosas = p
            .rejilla
            .a_la_vista_de(que, &reglas, &p.op.raton.caracteres_palabra)
            .into_iter()
            .filter(|t| t.desde.0 >= arriba)
            .map(|t| {
                let x = p.texto.x + t.desde.1 as i32 * cw;
                let y = p.texto.y + (t.desde.0 - arriba) as i32 * ch;
                (Rect::nuevo(x, y, cw, ch), Destino::Trozo(t))
            })
            .collect();
        self.etiquetar(id, hacer, cosas);
    }

    fn elegido_en_etiquetas(&mut self, panel: u32, hacer: &str, destino: Destino) {
        match destino {
            Destino::Panel(id) if hacer == "intercambiar" => self.intercambiar(id),
            Destino::Panel(id) => self.activar(id),
            Destino::Pestana(k) => self.ir_pestana(k),
            Destino::Trozo(t) => match hacer {
                "abrir" => self.abrir_enlace(panel, &t.texto),
                "copiar" => {
                    if let Err(f) = self.app.esc.copiar(&t.texto) {
                        decir_en(self, panel, &format!("no se pudo copiar: {}", f));
                    }
                }
                _ => self.pegar(panel, &t.texto, false),
            },
        }
    }

    /// La coincidencia anterior (`atras`) o siguiente, elegida y a la vista.
    fn buscar(&mut self, texto: &str, atras: bool, desde_el_final: bool) {
        let Some(p) = self.panel() else { return };
        let desde = match p.seleccion {
            Some(s) if !desde_el_final => s.ancla.0,
            _ => (p.rejilla.fin_de_lineas(), 0),
        };
        let sin = texto.chars().all(|c| !c.is_uppercase());
        let Some(t) = p.rejilla.buscar(texto, desde, atras, sin) else { return };
        p.seleccion = Some(Seleccion { clase: Clase::Normal, ancla: (t.desde, t.desde), punto: t.hasta });
        let arriba = p.rejilla.linea(0);
        let filas = u64::from(p.rejilla.tamano().1);
        if t.desde.0 < arriba || t.desde.0 >= arriba + filas {
            p.rejilla.ir_a(t.desde.0.saturating_sub(filas / 2));
            if p.rejilla.fin_de_lineas() - t.desde.0 <= filas {
                p.al_final();
            }
        }
    }

    fn linea_entrada(&mut self, para: Linea, texto: &str) {
        match para {
            Linea::Buscar => {}
            Linea::TituloPanel(id) => {
                if let Some(i) = self.indice(id) {
                    self.paneles[i].nombre = (!texto.is_empty()).then(|| String::from(texto));
                }
            }
            Linea::TituloPestana => {
                if let Some(t) = self.pestanas.get_mut(self.actual) {
                    t.nombre = (!texto.is_empty()).then(|| String::from(texto));
                }
            }
            Linea::Marcar if !texto.is_empty() => self.ejecutar(&format!("marcar {}", texto)),
            Linea::Marcar => {}
            Linea::Unicode => {
                let c = u32::from_str_radix(texto.trim(), 16).ok().and_then(char::from_u32).filter(|c| !c.is_control());
                if let Some(c) = c {
                    let id = self.activo();
                    self.pegar(id, c.encode_utf8(&mut [0; 4]), true);
                }
            }
            Linea::Sesion => {
                self.abrir_sesion(texto);
            }
        }
    }

    pub(super) fn tecla_en_modal(&mut self, t: Tecla) {
        self.repintar = true;
        let Some(modal) = self.modal.take() else { return };
        let escrito = t.caracter.filter(|c| !c.is_control() && !t.ctrl && !t.alt && !t.superior);
        if t.codigo == tecla::ESCAPE {
            return;
        }
        match modal {
            Modal::Confirmar { pregunta, accion } => match t.caracter {
                Some('s' | 'S' | 'y' | 'Y') => self.ejecutar(&accion),
                Some('n' | 'N') => {}
                _ if t.es_entrar() => self.ejecutar(&accion),
                _ => self.modal = Some(Modal::Confirmar { pregunta, accion }),
            },
            Modal::Pegar { pregunta, panel, texto } => match t.caracter {
                Some('s' | 'S' | 'y' | 'Y') => self.pegar(panel, &texto, true),
                Some('n' | 'N') => {}
                _ if t.es_entrar() => self.pegar(panel, &texto, true),
                _ => self.modal = Some(Modal::Pegar { pregunta, panel, texto }),
            },
            Modal::Linea { para, rotulo, mut texto } => {
                if t.es_entrar() {
                    if para != Linea::Buscar {
                        return self.linea_entrada(para, &texto);
                    }
                    self.buscar(&texto, !t.mayus, false);
                } else {
                    let antes = texto.len();
                    if t.codigo == tecla::RETROCESO {
                        texto.pop();
                    } else if let Some(c) = escrito
                        && texto.len() < 1024
                    {
                        texto.push(c);
                    }
                    if para == Linea::Buscar && texto.len() != antes {
                        self.buscar(&texto, true, true);
                    }
                }
                self.modal = Some(Modal::Linea { para, rotulo, texto });
            }
            Modal::Etiquetas { panel, hacer, mut tecleado, mut items } => {
                if t.codigo == tecla::RETROCESO {
                    tecleado.pop();
                } else if let Some(c) = escrito {
                    tecleado.push(c);
                }
                let igual = |a: &str| a.eq_ignore_ascii_case(&tecleado);
                if let Some(k) = items.iter().position(|x| igual(&x.letras)) {
                    let x = items.swap_remove(k);
                    return self.elegido_en_etiquetas(panel, &hacer, x.destino);
                }
                let sigue = |a: &str| a.get(..tecleado.len()).is_some_and(|a| a.eq_ignore_ascii_case(&tecleado));
                if items.iter().any(|x| sigue(&x.letras)) {
                    self.modal = Some(Modal::Etiquetas { panel, hacer, tecleado, items });
                }
            }
            Modal::Paleta { mut filtro, mut elegida } => {
                if t.es_entrar() {
                    if let Some(a) = filtradas(&filtro).nth(elegida) {
                        self.ejecutar(a);
                    } else if !filtro.is_empty() {
                        // Lo que no está en la lista se hace tal cual se escribió.
                        self.ejecutar(&filtro);
                    }
                    return;
                }
                match t.codigo {
                    tecla::ARRIBA => elegida = elegida.saturating_sub(1),
                    tecla::ABAJO => elegida += 1,
                    tecla::RETROCESO => {
                        filtro.pop();
                        elegida = 0;
                    }
                    _ => {
                        if let Some(c) = escrito {
                            filtro.push(c);
                            elegida = 0;
                        }
                    }
                }
                elegida = elegida.min(filtradas(&filtro).count().saturating_sub(1));
                self.modal = Some(Modal::Paleta { filtro, elegida });
            }
            Modal::Redimensionar => {
                if t.es_entrar() {
                    return;
                }
                match t.codigo {
                    tecla::IZQUIERDA => self.redimensionar(true, -1),
                    tecla::DERECHA => self.redimensionar(true, 1),
                    tecla::ARRIBA => self.redimensionar(false, -1),
                    tecla::ABAJO => self.redimensionar(false, 1),
                    _ => match t.caracter {
                        Some('w') => self.redimensionar(true, 1),
                        Some('n') => self.redimensionar(true, -1),
                        Some('t') => self.redimensionar(false, 1),
                        Some('s') => self.redimensionar(false, -1),
                        Some('r') => self.ejecutar("restablecer_tamanos"),
                        Some('q') => return,
                        _ => {}
                    },
                }
                self.modal = Some(Modal::Redimensionar);
            }
        }
    }

    /// Un clic con algo abierto: elige la etiqueta que se toque o lo cierra.
    pub(super) fn clic_en_modal(&mut self, x: i32, y: i32) {
        if let Some(Modal::Etiquetas { panel, hacer, mut items, .. }) = self.modal.take() {
            let cerca = |r: &Rect| x >= r.x - 8 && x <= r.x + 24 && y >= r.y - 4 && y <= r.y + 24;
            if let Some(k) = items.iter().position(|i| cerca(&i.donde)) {
                let i = items.swap_remove(k);
                self.elegido_en_etiquetas(panel, &hacer, i.destino);
            }
        }
        self.toda_de_nuevo();
    }
}

fn decir_en(t: &mut Terminal<'_>, panel: u32, texto: &str) {
    if let Some(i) = t.indice(panel) {
        t.paneles[i].decir(texto);
    }
}
