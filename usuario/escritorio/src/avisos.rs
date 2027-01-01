//! Los avisos: cuáles hay, cuánto duran, qué reglas les tocan, lo que se
//! guarda y cómo se arman a la vista. No pinta ni habla con nadie.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use aspecto::arbol::{Nodo, Que};
use entorno::ajustes::Ajustes;
use entorno::ventanas::cierre_de_aviso;

use crate::estilo::Estilo;
use crate::lamina;

/// Cuánto queda un aviso a la vista, de fábrica.
pub const DURA_AVISO_NS: u64 = 6_000_000_000;
/// Avisos vivos como mucho, entre los que se ven y los que esperan.
const VIVOS: usize = 100;
const TITULO: usize = 200;
const CUERPO: usize = 2000;
const CORTO: usize = 256;
const ACCIONES: usize = 6;

/// La clave del cuerpo del aviso en su árbol, y la de sus botones.
pub const CUERPO_DEL_AVISO: u64 = 1;
pub const BOTONES: u64 = 10;

pub const BAJA: u32 = 0;
pub const NORMAL: u32 = 1;
pub const CRITICA: u32 = 2;

/// Lo que trae un aviso al llegar.
#[derive(Clone, Debug, Default)]
pub struct Nuevo {
    pub aplicacion: String,
    pub titulo: String,
    pub cuerpo: String,
    pub urgencia: u32,
    pub categoria: String,
    /// Una ruta o el nombre de un icono.
    pub icono: String,
    /// De 0 a 100.
    pub progreso: Option<i32>,
    /// Con la misma etiqueta del mismo programa, reemplaza.
    pub etiqueta: String,
    pub duracion_ms: Option<u32>,
    /// Identificador y rótulo.
    pub acciones: Vec<(String, String)>,
    /// El número del que viene a sustituir; 0 ninguno.
    pub reemplaza: u32,
    /// El programa que lo puso; `None`, el escritorio.
    pub de: Option<u32>,
}

#[derive(Clone, Debug)]
pub struct Aviso {
    pub id: u32,
    pub d: Nuevo,
    pub regla: Option<String>,
    /// Hora de la máquina al llegar.
    pub pared_ns: u64,
    pub llegado: u64,
    /// Cuándo se quita; 0 aún no corre y `u64::MAX` nunca.
    pub vence: u64,
    dura_ns: u64,
    /// Cuántos iguales juntó.
    pub cuantos: u32,
    guardar: bool,
    /// Lo que quedaba al poner el ratón encima.
    pausa: Option<u64>,
}

#[derive(Clone, Debug)]
struct Regla {
    nombre: String,
    patrones: [String; 4],
    urgencia: Option<u32>,
    activa: bool,
    mostrar: bool,
    guardar: bool,
    urgencia_nueva: Option<u32>,
    duracion: Option<u32>,
    ejecutar: String,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub maximo: usize,
    esperar: bool,
    orden: String,
    agrupar: String,
    /// Baja, normal y crítica, en ms.
    duracion: [u64; 3],
    formato_titulo: String,
    formato_cuerpo: String,
    pub columnas: i32,
    pub renglones_cuerpo: i32,
    pub iconos: bool,
    pub icono_lado: String,
    pub tamano_icono: i32,
    pub barra: bool,
    pub botones: bool,
    pub clics: [String; 3],
    pub pausar_encima: bool,
    pub contador_ocultos: bool,
    historial: usize,
    criticos_pasan: bool,
}

impl Default for Config {
    fn default() -> Config {
        Config {
            maximo: 4,
            esperar: false,
            orden: String::from("llegada"),
            agrupar: String::from("no"),
            duracion: [6000; 3],
            formato_titulo: String::from("{titulo}"),
            formato_cuerpo: String::from("{cuerpo}"),
            columnas: 44,
            renglones_cuerpo: 6,
            iconos: true,
            icono_lado: String::from("izquierda"),
            tamano_icono: 32,
            barra: true,
            botones: true,
            clics: [String::from("cerrar"), String::from("cerrar"), String::from("cerrar")],
            pausar_encima: false,
            contador_ocultos: false,
            historial: 50,
            criticos_pasan: true,
        }
    }
}

fn urgencia(t: &str) -> Option<u32> {
    match t {
        "baja" => Some(BAJA),
        "normal" => Some(NORMAL),
        "critica" => Some(CRITICA),
        _ => None,
    }
}

/// `*` vale por cualquier cosa; lo demás, tal cual y sin mirar mayúsculas.
fn casa(patron: &str, texto: &str) -> bool {
    if patron.is_empty() {
        return true;
    }
    let (patron, texto) = (patron.to_lowercase(), texto.to_lowercase());
    let mut trozos = patron.split('*');
    let primero = trozos.next().unwrap_or("");
    let Some(mut resto) = texto.strip_prefix(primero) else { return false };
    let mut ultimo = None;
    for t in trozos {
        if let Some(anterior) = ultimo.replace(t)
            && !anterior.is_empty()
        {
            let Some(i) = resto.find(anterior) else { return false };
            resto = &resto[i + str::len(anterior)..];
        }
    }
    ultimo.map_or(resto.is_empty(), |u| resto.ends_with(u))
}

fn corto(t: &str, n: usize) -> String {
    t.chars().take(n).collect()
}

#[derive(Debug, Default)]
pub struct Avisos {
    pub lista: Vec<Aviso>,
    /// Los cerrados, el más nuevo delante.
    pub historial: VecDeque<Aviso>,
    pub config: Config,
    reglas: Vec<Regla>,
    /// Lo puesto con `avisos regla`.
    activadas: Vec<(String, bool)>,
    pub no_molestar: bool,
    /// Se empezó con lo de la configuración.
    empezado: Option<bool>,
    ultimo: u32,
    /// Lo que se ve cambió.
    pub sucio: bool,
    /// Los cerrados desde la última vuelta y por qué (`cierre_de_aviso`).
    pub cerrados: Vec<(u32, u32)>,
}

impl Avisos {
    pub fn configurar(&mut self, a: &Ajustes) {
        let t = |k: &str, d: &str| a.texto(k).unwrap_or(d).to_string();
        let n = |k: &str, d: i64| a.entero(k, d);
        let dura = |k: &str| n(k, 6000).clamp(0, 600_000) as u64;
        self.config = Config {
            maximo: n("avisos.maximo", 4).clamp(0, 50) as usize,
            esperar: t("avisos.al_llenar", "") == "esperar",
            orden: t("avisos.orden", "llegada"),
            agrupar: t("avisos.agrupar", "no"),
            duracion: [dura("avisos.duracion_baja"), dura("avisos.duracion"), dura("avisos.duracion_critica")],
            formato_titulo: t("avisos.formato_titulo", "{titulo}"),
            formato_cuerpo: t("avisos.formato_cuerpo", "{cuerpo}"),
            columnas: n("avisos.columnas", 44).clamp(8, 200) as i32,
            renglones_cuerpo: n("avisos.renglones_cuerpo", 6).clamp(0, 50) as i32,
            iconos: a.si("avisos.iconos", true),
            icono_lado: t("avisos.icono_lado", "izquierda"),
            tamano_icono: n("avisos.tamano_icono", 32).clamp(8, 512) as i32,
            barra: a.si("avisos.barra", true),
            botones: a.si("avisos.botones", true),
            clics: [t("avisos.clic_izquierdo", "cerrar"), t("avisos.clic_medio", "cerrar"), t("avisos.clic_derecho", "cerrar")],
            pausar_encima: a.si("avisos.pausar_encima", false),
            contador_ocultos: a.si("avisos.contador_ocultos", false),
            historial: n("avisos.historial", 50).clamp(0, 500) as usize,
            criticos_pasan: a.si("avisos.criticos_pasan", true),
        };
        // Lo cambiado con una acción rige hasta que cambie la configuración.
        let callado = a.si("avisos.no_molestar", false);
        if self.empezado != Some(callado) {
            (self.empezado, self.no_molestar) = (Some(callado), callado);
        }
        self.reglas = a
            .objetos("aviso_regla")
            .into_iter()
            .take(64)
            .map(|nombre| {
                let o = a.objeto("aviso_regla", nombre, "");
                let t = |k: &str| o.texto(k).unwrap_or("").to_string();
                Regla {
                    nombre: String::from(nombre),
                    patrones: [t("aplicacion"), t("titulo"), t("cuerpo"), t("categoria")],
                    urgencia: urgencia(&t("urgencia")),
                    activa: o.si("activa", true),
                    mostrar: o.si("mostrar", true),
                    guardar: o.si("guardar", true),
                    urgencia_nueva: urgencia(&t("urgencia_nueva")),
                    duracion: t("duracion").parse().ok(),
                    ejecutar: t("ejecutar"),
                }
            })
            .collect();
        self.historial.truncate(self.config.historial);
        self.sucio = true;
    }

    pub fn regla(&mut self, nombre: &str, como: &str) {
        let ahora = self.activadas.iter().find(|x| x.0 == nombre).map(|x| x.1);
        let ahora = ahora.or_else(|| self.reglas.iter().find(|r| r.nombre == nombre).map(|r| r.activa)).unwrap_or(true);
        let nuevo = match como {
            "si" => true,
            "no" => false,
            _ => !ahora,
        };
        self.activadas.retain(|x| x.0 != nombre);
        if self.activadas.len() < 64 {
            self.activadas.push((String::from(nombre), nuevo));
        }
    }

    /// Uno nuevo del escritorio, sin más que su título y su texto.
    pub fn poner(&mut self, titulo: &str, cuerpo: &str, ahora: u64) {
        let n = Nuevo { titulo: String::from(titulo), cuerpo: String::from(cuerpo), urgencia: NORMAL, ..Nuevo::default() };
        self.llegar(n, ahora, 0);
    }

    /// Da el número del aviso y la acción que pida su regla.
    pub fn llegar(&mut self, mut n: Nuevo, ahora: u64, pared_ns: u64) -> (u32, Option<String>) {
        n.titulo = corto(&n.titulo, TITULO);
        n.cuerpo = corto(&n.cuerpo, CUERPO);
        for t in [&mut n.aplicacion, &mut n.categoria, &mut n.icono, &mut n.etiqueta] {
            *t = corto(t, CORTO);
        }
        n.urgencia = n.urgencia.min(CRITICA);
        n.progreso = n.progreso.map(|p| p.clamp(0, 100));
        n.acciones.truncate(ACCIONES);

        let activa = |r: &Regla| self.activadas.iter().find(|x| x.0 == r.nombre).map_or(r.activa, |x| x.1);
        let campos = [&n.aplicacion, &n.titulo, &n.cuerpo, &n.categoria];
        let toca: Vec<&Regla> = self
            .reglas
            .iter()
            .filter(|r| activa(r) && r.urgencia.is_none_or(|u| u == n.urgencia) && r.patrones.iter().zip(campos).all(|(p, t)| casa(p, t)))
            .collect();
        let (mut mostrar, mut guardar, mut dura, mut ejecutar, mut vestida, mut nueva) = (true, true, n.duracion_ms, None, None, n.urgencia);
        // Las de después pisan a las de antes.
        for r in toca {
            (mostrar, guardar) = (r.mostrar, r.guardar);
            nueva = r.urgencia_nueva.unwrap_or(nueva);
            dura = r.duracion.or(dura);
            if !r.ejecutar.is_empty() {
                ejecutar = Some(r.ejecutar.clone());
            }
            vestida = Some(r.nombre.clone());
        }
        n.urgencia = nueva;
        let dura_ms = dura.map_or(self.config.duracion[nueva as usize], |d| u64::from(d).min(600_000));

        self.ultimo = self.ultimo.wrapping_add(1).max(1);
        let mut aviso = Aviso {
            id: self.ultimo,
            regla: vestida,
            pared_ns,
            llegado: ahora,
            vence: 0,
            dura_ns: dura_ms * 1_000_000,
            cuantos: 1,
            guardar,
            pausa: None,
            d: n,
        };
        let callado = self.no_molestar && !(self.config.criticos_pasan && aviso.d.urgencia == CRITICA);
        if !mostrar || callado || self.config.maximo == 0 {
            let id = aviso.id;
            self.cerrados.push((id, cierre_de_aviso::OTRO));
            self.guardar(aviso);
            return (id, ejecutar);
        }
        let d = &aviso.d;
        let previo = self.lista.iter().position(|x| {
            (d.reemplaza != 0 && x.id == d.reemplaza)
                || (!d.etiqueta.is_empty() && x.d.etiqueta == d.etiqueta && x.d.aplicacion == d.aplicacion)
                || match self.config.agrupar.as_str() {
                    "igual" => x.d.aplicacion == d.aplicacion && x.d.titulo == d.titulo && x.d.cuerpo == d.cuerpo,
                    "aplicacion" => !d.aplicacion.is_empty() && x.d.aplicacion == d.aplicacion,
                    _ => false,
                }
        });
        match previo {
            // Ocupa el sitio del anterior y vuelve a contar.
            Some(i) => {
                let x = &self.lista[i];
                aviso.id = x.id;
                if matches!(self.config.agrupar.as_str(), "igual" | "aplicacion") && x.d.etiqueta.is_empty() {
                    aviso.cuantos = x.cuantos.saturating_add(1);
                }
                self.lista[i] = aviso.clone();
            }
            None => {
                let tope = if self.config.esperar { VIVOS } else { self.config.maximo };
                while self.lista.len() >= tope {
                    let viejo = self.lista.remove(0);
                    self.cerrados.push((viejo.id, cierre_de_aviso::OTRO));
                    self.guardar(viejo);
                }
                self.lista.push(aviso.clone());
            }
        }
        self.sucio = true;
        (aviso.id, ejecutar)
    }

    fn guardar(&mut self, a: Aviso) {
        if a.guardar && self.config.historial > 0 {
            self.historial.push_front(a);
            self.historial.truncate(self.config.historial);
            self.sucio = true;
        }
    }

    /// Los que se ven, en el orden en que se ponen desde su orilla.
    pub fn a_la_vista(&self) -> Vec<&Aviso> {
        let mut v: Vec<&Aviso> = self.lista.iter().collect();
        match self.config.orden.as_str() {
            "nuevos_primero" => v.reverse(),
            "urgencia" => v.sort_by_key(|a| CRITICA - a.d.urgencia),
            _ => {}
        }
        v.truncate(self.config.maximo);
        v
    }

    pub fn ocultos(&self) -> usize {
        self.lista.len().saturating_sub(self.config.maximo)
    }

    pub fn por_numero(&self, id: u32) -> Option<&Aviso> {
        self.lista.iter().find(|a| a.id == id)
    }

    /// El más nuevo de los que hay.
    pub fn nuevo(&self) -> Option<u32> {
        self.lista.iter().max_by_key(|a| a.llegado).map(|a| a.id)
    }

    /// Lo cierra la persona.
    pub fn cerrar(&mut self, id: u32) {
        self.cerrar_por(id, cierre_de_aviso::LA_PERSONA);
    }

    /// Lo quita el programa que lo puso; el de otro no se toca.
    pub fn quitar(&mut self, id: u32, de: u32) {
        if self.por_numero(id).is_some_and(|a| a.d.de == Some(de)) {
            self.cerrar_por(id, cierre_de_aviso::EL_PROGRAMA);
        }
    }

    fn cerrar_por(&mut self, id: u32, razon: u32) {
        if let Some(i) = self.lista.iter().position(|a| a.id == id) {
            let a = self.lista.remove(i);
            self.cerrados.push((id, razon));
            self.guardar(a);
            self.sucio = true;
        }
    }

    pub fn cerrar_todo(&mut self) {
        for a in core::mem::take(&mut self.lista) {
            self.cerrados.push((a.id, cierre_de_aviso::LA_PERSONA));
            self.guardar(a);
        }
        self.sucio = true;
    }

    pub fn cerrar_grupo(&mut self, id: u32) {
        let Some(app) = self.por_numero(id).map(|a| a.d.aplicacion.clone()) else { return };
        let ids: Vec<u32> = self.lista.iter().filter(|a| a.d.aplicacion == app).map(|a| a.id).collect();
        ids.into_iter().for_each(|i| self.cerrar(i));
    }

    /// El último cerrado vuelve a la vista.
    pub fn recuperar(&mut self) {
        if let Some(mut a) = self.historial.pop_front() {
            (a.vence, a.pausa) = (0, None);
            self.lista.push(a);
            self.sucio = true;
        }
    }

    pub fn olvidar(&mut self, id: u32) {
        self.historial.retain(|a| a.id != id);
        self.sucio = true;
    }

    pub fn borrar_historial(&mut self) {
        self.historial.clear();
        self.sucio = true;
    }

    pub fn pausar(&mut self, id: u32, si: bool, ahora: u64) {
        let Some(a) = self.lista.iter_mut().find(|a| a.id == id) else { return };
        match (si, a.pausa) {
            (true, None) if a.vence != u64::MAX => (a.pausa, a.vence) = (Some(a.vence.saturating_sub(ahora).max(1)), u64::MAX),
            (false, Some(queda)) => (a.pausa, a.vence) = (None, ahora.saturating_add(queda)),
            _ => {}
        }
    }

    /// Echa a andar el reloj de los que se ven y quita los vencidos; `true` si
    /// quitó alguno.
    pub fn caducar(&mut self, ahora: u64) -> bool {
        let vistos: Vec<u32> = self.a_la_vista().iter().map(|a| a.id).collect();
        for a in &mut self.lista {
            if a.vence == 0 && vistos.contains(&a.id) {
                a.vence = if a.dura_ns == 0 { u64::MAX } else { ahora.saturating_add(a.dura_ns) };
            }
        }
        let vencidos: Vec<u32> = self.lista.iter().filter(|a| a.vence != 0 && a.vence <= ahora).map(|a| a.id).collect();
        let hubo = !vencidos.is_empty();
        vencidos.into_iter().for_each(|i| self.cerrar_por(i, cierre_de_aviso::VENCIO));
        hubo
    }

    /// Cuándo vence el primero.
    pub fn plazo(&self) -> Option<u64> {
        self.lista.iter().map(|a| a.vence).filter(|v| *v != 0 && *v != u64::MAX).min()
    }

    pub fn formato(&self, a: &Aviso, hora: &str) -> (String, String) {
        let pon = |f: &str| {
            let progreso = a.d.progreso.map_or_else(String::new, |p| format!("{p}%"));
            let mut s = String::new();
            let mut resto = f;
            // Una sola pasada: lo que trae el aviso no se vuelve a sustituir.
            while let Some(i) = resto.find('{') {
                s.push_str(&resto[..i]);
                let cola = &resto[i..];
                let Some(j) = cola.find('}') else {
                    resto = cola;
                    break;
                };
                match &cola[..=j] {
                    "{titulo}" => s.push_str(&a.d.titulo),
                    "{cuerpo}" => s.push_str(&a.d.cuerpo),
                    "{aplicacion}" => s.push_str(&a.d.aplicacion),
                    "{categoria}" => s.push_str(&a.d.categoria),
                    "{progreso}" => s.push_str(&progreso),
                    "{hora}" => s.push_str(hora),
                    "{cuantos}" => s.push_str(&a.cuantos.to_string()),
                    otro => s.push_str(otro),
                }
                resto = &cola[j + 1..];
            }
            s.push_str(resto);
            s
        };
        let mut titulo = pon(&self.config.formato_titulo);
        if a.cuantos > 1 && !self.config.formato_titulo.contains("{cuantos}") {
            titulo = format!("{titulo} ({})", a.cuantos);
        }
        (titulo, pon(&self.config.formato_cuerpo))
    }

    /// El árbol de un aviso; `icono` es la ruta de su imagen.
    pub fn arbol(&self, a: &Aviso, hora: &str, icono: Option<String>) -> Nodo {
        let estados = |mut n: Nodo| {
            match a.d.urgencia {
                BAJA => n.estados.push(String::from("baja")),
                CRITICA => n.estados.push(String::from("critica")),
                _ => {}
            }
            n
        };
        let (titulo, cuerpo) = self.formato(a, hora);
        let mut textos = alloc::vec![estados(Nodo::texto(0, "avisos", "titulo", &titulo))];
        let icono = icono.filter(|_| self.config.iconos);
        if !cuerpo.is_empty() {
            let mut n = estados(Nodo::texto(0, "avisos", "cuerpo", &cuerpo));
            if icono.is_some() && self.config.icono_lado != "arriba" {
                n.estados.push(String::from("con_icono"));
            }
            textos.push(n);
        }
        let mut columna = Nodo::caja("avisos", "textos", textos);
        (columna.vertical, columna.crece) = (true, true);
        let mut fila = Nodo::caja("avisos", "fila", alloc::vec![columna]);
        if let Some(ruta) = icono {
            let n = estados(Nodo::nuevo(0, "avisos", "icono", Que::Imagen(ruta)));
            match self.config.icono_lado.as_str() {
                "derecha" => fila.hijos.push(n),
                "arriba" => {
                    fila.hijos.insert(0, n);
                    fila.vertical = true;
                }
                _ => fila.hijos.insert(0, n),
            }
            fila.separacion = 8;
        }
        let mut hijos = alloc::vec![fila];
        if let Some(p) = a.d.progreso.filter(|_| self.config.barra) {
            hijos.push(estados(Nodo::nuevo(0, "avisos", "barra", Que::Progreso { milesimas: p * 10, vertical: false })));
        }
        if self.config.botones && !a.d.acciones.is_empty() {
            let botones = a
                .d
                .acciones
                .iter()
                .enumerate()
                .map(|(i, (_, rotulo))| estados(Nodo::texto(BOTONES + i as u64, "avisos", "boton", rotulo)))
                .collect();
            let mut n = Nodo::caja("avisos", "botones", botones);
            n.separacion = 6;
            hijos.push(n);
        }
        let objeto = a.regla.as_ref().map_or_else(|| String::from("caja"), |r| format!("regla_{r}"));
        let mut caja = estados(Nodo::caja("avisos", &objeto, hijos));
        (caja.vertical, caja.clave) = (true, CUERPO_DEL_AVISO);
        lamina::enmarcar("avisos", caja)
    }
}

/// Lo de fábrica de los avisos, y la caja de cada regla.
pub fn vestir(a: &mut Ajustes, estilo: &Estilo, escala_c: i32, c: &Config) {
    let pt = |px: i32| (px * 100 / escala_c.max(1)).to_string();
    let e = estilo.escala;
    let ancho = 8 * e * c.columnas + 28;
    let grueso = estilo.borde.max(1);
    let borde = pt(grueso);
    // Las separaciones de siempre se cuentan desde la orilla, con el borde dentro.
    let sin_borde = |px: i32| pt((px - grueso).max(0));
    let acento = lamina::color(estilo.acento());
    let dentro = ancho - 2 * grueso - 2 * (14 - grueso).max(0);
    let lado_icono = c.tamano_icono * escala_c / 100;
    let mut pon = |objeto: &str, estado: &str, clave: &str, valor: &str| lamina::defecto(a, "avisos", objeto, estado, clave, valor);
    pon("caja", "", "fondo", &lamina::con_alfa(estilo.fondo(), 0xf0));
    pon("caja", "", "radio", &pt(estilo.radio));
    pon("caja", "", "borde", &borde);
    pon("caja", "", "borde_color", &acento);
    pon("caja", "", "relleno", &format!("{} {} {} {}", sin_borde(8), sin_borde(14), sin_borde(12), sin_borde(14)));
    pon("caja", "", "ancho", &pt(ancho));
    pon("caja", "critica", "borde_color", &lamina::color(estilo.error()));
    pon("titulo", "", "color", &acento);
    pon("titulo", "", "alto_minimo", &pt(16 * e + 2));
    pon("cuerpo", "", "ajustar", "si");
    pon("cuerpo", "", "renglones", &c.renglones_cuerpo.to_string());
    pon("cuerpo", "", "separacion_renglones", &pt(2));
    pon("cuerpo", "", "ancho_maximo", &pt(dentro));
    pon("icono", "", "ancho", &c.tamano_icono.to_string());
    pon("icono", "", "alto", &c.tamano_icono.to_string());
    pon("barra", "", "color", &acento);
    pon("barra", "", "fondo", &lamina::color(estilo.realce()));
    pon("barra", "", "radio", "4");
    pon("barra", "", "alto", "8");
    pon("barra", "", "margen", "4 0 0 0");
    pon("boton", "", "fondo", &lamina::color(estilo.realce()));
    pon("boton", "", "radio", &pt(estilo.radio / 2));
    pon("boton", "", "relleno", "4 10");
    pon("boton", "", "margen", "6 0 0 0");
    pon("boton", "encima", "color", &acento);
    pon("ocultos", "", "color", &lamina::color(estilo.tenue()));
    pon("ocultos", "", "fondo", &lamina::con_alfa(estilo.fondo(), 0xf0));
    pon("ocultos", "", "relleno", "4 12");
    pon("ocultos", "", "radio", &pt(estilo.radio));
    if c.icono_lado != "arriba" && lado_icono > 0 {
        // El cuerpo se parte antes si hay icono al lado.
        let ancho_con_icono = pt(dentro - lado_icono - 8);
        if a.texto("avisos.cuerpo.ancho_maximo") == Some(&pt(dentro)) {
            lamina::defecto(a, "avisos", "cuerpo", "con_icono", "ancho_maximo", &ancho_con_icono);
        }
    }
    // Al final: puesto antes, taparía el color de cada parte.
    lamina::base(a, "avisos", estilo.texto());
}

/// La caja de cada regla: la suya, y lo que no diga, la de los avisos.
pub fn vestir_reglas(a: &mut Ajustes) {
    let nombres: Vec<String> = a.objetos("aviso_regla").into_iter().take(64).map(String::from).collect();
    for n in nombres {
        for estado in ["", ":baja", ":critica", ":encima", ":apretado"] {
            for clave in aspecto::CLAVES {
                let de = |k: String| a.texto(&k).filter(|v| !v.is_empty()).map(String::from);
                let valor = de(format!("aviso_regla.{n}{estado}.{clave}"))
                    .or_else(|| de(format!("avisos.caja{estado}.{clave}")));
                if let Some(v) = valor {
                    a.completar(format!("avisos.regla_{n}{estado}.{clave}"), v);
                }
            }
        }
    }
}
