//! Una división: su programa, su rejilla, lo elegido y por dónde va.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use dibujo::Rect;
use dibujo::rejilla::{Celda, Rejilla, Trozo};
use entorno::linux::EnMarcha;
use entorno::sesion::{self, Sesion};
use entorno::terminal::Entrada;
use entorno::ventanas::Escritorio;
use nv::interfaz::senales;
use nv::tiempo::Instante;
use nv::{Canal, Error, Proceso};

use super::config::Opciones;

pub const INTERPRETE: &str = "interprete.elf";

/// Columna y número de renglón (`Rejilla::linea`).
pub type Punto = (u64, u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clase {
    Normal,
    Rectangulo,
    Palabra,
    Renglon,
}

#[derive(Clone, Copy, Debug)]
pub struct Seleccion {
    pub clase: Clase,
    /// Lo que se tomó al empezar: una celda, una palabra o un renglón.
    pub ancla: (Punto, Punto),
    pub punto: Punto,
}

/// Lo que corre en la división.
pub enum Corre {
    Programa(Proceso),
    Linux(EnMarcha),
}

impl Corre {
    pub fn final_en(&self) -> (&nv::Manija, u32) {
        match self {
            Corre::Programa(p) => (p.manija(), senales::TERMINADO),
            Corre::Linux(e) => (e.0.manija(), senales::LEGIBLE | senales::PAR_CERRADO),
        }
    }
}

/// Lanza `orden`: vacía, el intérprete; `linux DISTRIBUCION ORDEN…`; o un
/// programa de Nuvarok con sus argumentos.
pub fn lanzar(s: &Sesion, esc: &Escritorio, orden: &[String], tamano: (u32, u32)) -> Result<(Canal, Corre), String> {
    let (nuestro, suyo) = Canal::crear().map_err(|e| format!("no se pudo crear el canal de la terminal: {}", e.nombre()))?;
    if orden.first().is_some_and(|p| p == "linux") {
        let en_marcha = crate::linux::empezar(s, esc, &orden[1..], &suyo, tamano)?;
        return Ok((nuestro, Corre::Linux(en_marcha)));
    }
    let escritorio = esc.0.conectar_canal().map_err(|f| format!("no hay otra conexión con el escritorio: {}", f))?;
    let programa = match orden.first() {
        None => String::from(INTERPRETE),
        Some(p) if p.ends_with(".elf") => p.clone(),
        Some(p) => format!("{}.elf", p),
    };
    let argumentos: Vec<&str> = orden.iter().skip(1).map(String::as_str).collect();
    let proceso = s
        .sistema
        .lanzar(&programa, &argumentos, &[(sesion::TERMINAL, &suyo), (sesion::ESCRITORIO, &escritorio)])
        .map_err(|f| format!("no se pudo lanzar {}: {}", programa, f))?;
    Ok((nuestro, Corre::Programa(proceso)))
}

pub struct Panel {
    pub id: u32,
    pub perfil: String,
    pub op: Rc<Opciones>,
    pub rejilla: Rejilla,
    pub canal: Option<Canal>,
    pub corre: Option<Corre>,
    pendientes: VecDeque<Vec<u8>>,
    pub columnas: u32,
    pub filas: u32,
    /// Toda la división, con borde y márgenes.
    pub marco: Rect,
    /// Donde van las celdas.
    pub texto: Rect,
    /// El renglón de su título.
    pub titulo_en: Rect,
    pub seleccion: Option<Seleccion>,
    pub arrastrando: bool,
    /// El nombre que puso la persona.
    pub nombre: Option<String>,
    pub titulo: String,
    pub campana: bool,
    pub actividad: bool,
    pub progreso: (u8, u8),
    pub orden_desde: Option<Instante>,
    /// Lo que se ve cada renglón, para redibujar solo lo que cambió.
    pub vistos: Vec<Vec<Celda>>,
    /// Píxeles que falta desplazar y desde cuándo.
    pub suave: Option<(i32, Instante)>,
    /// (texto, sin mayúsculas, color 0 a 2).
    pub marcas: Vec<(String, bool, usize)>,
    /// El enlace bajo el puntero.
    pub senalado: Option<Trozo>,
    /// El cursor (columna, fila) y desde cuándo está ahí.
    pub cursor_en: ((u32, u32), Instante),
    /// De dónde sale la estela y cuándo empezó.
    pub estela: Option<((u32, u32), Instante)>,
    /// La estela dibujada: las celdas de sus dos esquinas.
    pub estela_pintada: Option<((u32, u32), (u32, u32))>,
    /// Con qué renglón arriba y cuánto corrimiento se dibujó `vistos`.
    pub pintado_en: (u64, i32),
    /// Lo que se ve y no son sus renglones, resumido.
    pub firma: u64,
    /// El cursor dibujado: columna, renglón, opacidad y forma.
    pub cursor_pintado: (u32, u64, u32, u8),
    pub barra_pintada: u64,
}

impl Panel {
    pub fn nuevo(id: u32, perfil: &str, op: Rc<Opciones>) -> Panel {
        let mut rejilla = Rejilla::nueva(80, 24);
        op.apariencia.aplicar(&mut rejilla);
        rejilla.habilitar(op.capacidades);
        Panel {
            id,
            perfil: String::from(perfil),
            op,
            rejilla,
            canal: None,
            corre: None,
            pendientes: VecDeque::new(),
            columnas: 80,
            filas: 24,
            marco: Rect::default(),
            texto: Rect::default(),
            titulo_en: Rect::default(),
            seleccion: None,
            arrastrando: false,
            nombre: None,
            titulo: String::from("Terminal"),
            campana: false,
            actividad: false,
            progreso: (0, 0),
            orden_desde: None,
            vistos: Vec::new(),
            suave: None,
            marcas: Vec::new(),
            senalado: None,
            cursor_en: ((0, 0), Instante::desde_ns(0)),
            estela: None,
            estela_pintada: None,
            pintado_en: (0, 0),
            firma: 0,
            cursor_pintado: (0, 0, 0, 255),
            barra_pintada: 0,
        }
    }

    pub fn vestir(&mut self, op: Rc<Opciones>) {
        op.apariencia.aplicar(&mut self.rejilla);
        self.rejilla.habilitar(op.capacidades);
        self.op = op;
        self.vistos.clear();
    }

    pub fn titulo(&self) -> &str {
        self.nombre.as_deref().unwrap_or(&self.titulo)
    }

    /// Lo que corre es el intérprete o una orden que no ha terminado.
    pub fn ocupado(&self) -> bool {
        self.corre.is_some() && (self.orden_desde.is_some() || self.rejilla.en_alterna() || matches!(self.corre, Some(Corre::Linux(_))))
    }

    pub fn medir(&mut self, columnas: u32, filas: u32, celda: (u32, u32)) {
        self.rejilla.celda_en_pixeles(celda.0, celda.1);
        if (columnas, filas) != (self.columnas, self.filas) || self.rejilla.tamano() != (columnas, filas) {
            (self.columnas, self.filas) = (columnas, filas);
            self.rejilla.cambiar_tamano(columnas, filas);
            self.seleccion = None;
            self.mandar(Entrada::Tamano(columnas, filas));
        }
    }

    pub fn mandar(&mut self, e: Entrada) {
        if self.canal.is_some() && self.pendientes.len() < 8192 {
            self.pendientes.push_back(e.bytes());
        }
    }

    pub fn mandar_todas(&mut self, v: impl IntoIterator<Item = Entrada>) {
        for e in v {
            self.mandar(e);
        }
    }

    /// Manda en orden lo que quepa; `true` si algo aguarda lugar.
    pub fn vaciar(&mut self) -> bool {
        let Some(canal) = &self.canal else {
            self.pendientes.clear();
            return false;
        };
        while let Some(m) = self.pendientes.front() {
            match canal.escribir(m) {
                Ok(()) => drop(self.pendientes.pop_front()),
                // Sin nadie al otro lado no hay a quién mandarlo.
                Err(Error::ParCerrado) => self.pendientes.clear(),
                Err(_) => return true,
            }
        }
        false
    }

    /// Escribe lo del programa. Lo elegido se suelta solo si cambió su texto.
    pub fn escribir(&mut self, texto: &str) {
        let antes = self.texto_elegido();
        self.rejilla.escribir(texto);
        if antes.is_some() && self.texto_elegido() != antes {
            self.seleccion = None;
        }
        let v = self.rejilla.respuestas();
        self.mandar_todas(v);
    }

    /// Una línea de la propia terminal.
    pub fn decir(&mut self, texto: &str) {
        self.rejilla.escribir(&format!("\r\n[{}]\r\n", texto.replace('\n', "\r\n")));
    }

    pub fn al_final(&mut self) {
        let atras = self.rejilla.atras() as i32;
        self.rejilla.desplazar(-atras);
        self.suave = None;
    }

    /// Lo elegido como `[desde, hasta]`, con las dos celdas incluidas.
    pub fn elegido(&self) -> Option<(Punto, Punto, bool)> {
        let s = self.seleccion?;
        let trozo = |p: Punto| -> (Punto, Punto) {
            let t = match s.clase {
                Clase::Palabra => self.rejilla.palabra_en(p.0, p.1, &self.op.raton.caracteres_palabra),
                Clase::Renglon => self.rejilla.renglon_de(p.0),
                _ => None,
            };
            t.map_or((p, p), |t| (t.desde, t.hasta))
        };
        let (a, b) = trozo(s.punto);
        let desde = a.min(s.ancla.0);
        let hasta = b.max(s.ancla.1);
        if s.clase == Clase::Normal && desde == hasta && s.ancla.0 == s.ancla.1 && s.punto == s.ancla.0 {
            return None;
        }
        Some((desde, hasta, s.clase == Clase::Rectangulo))
    }

    pub fn texto_elegido(&self) -> Option<String> {
        self.texto_de_seleccion(false)
    }

    pub fn texto_de_seleccion(&self, ansi: bool) -> Option<String> {
        let (a, b, caja) = self.elegido()?;
        let (izquierda, derecha) = (a.1.min(b.1), a.1.max(b.1));
        let r = &self.op.raton;
        let quitar = match r.quitar_espacios.as_str() {
            "nunca" => false,
            "inteligente" => a.0 != b.0,
            _ => true,
        };
        let mut s = String::new();
        for n in a.0..=b.0 {
            let (desde, hasta) = if caja {
                (izquierda, derecha + 1)
            } else {
                (if n == a.0 { a.1 } else { 0 }, if n == b.0 { b.1 + 1 } else { self.columnas })
            };
            let hasta = hasta.min(self.columnas);
            let junto = !caja && r.copiar_uniendo && self.rejilla.seguido(n);
            if n > a.0 && !junto {
                s.push('\n');
            }
            let linea = if ansi { self.rejilla.texto_ansi(n, desde, hasta) } else { self.rejilla.texto_en(n, desde, hasta) };
            if quitar && !(r.copiar_uniendo && self.rejilla.seguido(n + 1)) {
                s.push_str(linea.trim_end_matches([' ', '\0']));
            } else {
                s.push_str(&linea);
            }
        }
        Some(s)
    }

    /// El código con que salió lo que corría.
    pub fn final_de(&self) -> Option<Result<i64, Error>> {
        match self.corre.as_ref()? {
            Corre::Programa(p) => Some(p.codigo_salida()),
            Corre::Linux(e) => Some(e.esperar_hasta(Instante::ahora().plazo()).map(|f| i64::from(f.como_codigo()))),
        }
    }
}
