//! El editor de texto. Con un archivo de la configuración, además, dice tras
//! guardar lo que el servicio no aceptó y pide el super sudo para lo protegido.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use aplicaciones::resaltado::{self, Abierto, Clase, Lenguaje};
use aplicaciones::{protegidas, rutas};
use aplicaciones::texto::{Buffer, Pos};
use archivos::Cliente;
use archivos::protocolo::abrir;
use biblioteca as nv;
use comun::archivos::ErrorArchivos;
use dibujo::Rect;
use entorno::ajustes::Ajustes;
use entorno::ancla::proteccion;
use entorno::configuracion;
use entorno::sesion::{self, Sesion};
use entorno::terminal::{Tecla, tecla};
use entorno::ventanas::{Escritorio, NOMBRE_APLICACIONES, Suceso};
use nv::Canal;
use nv::interfaz::PLAZO_INFINITO;
use nv::tiempo::{Duracion, Instante};

use crate::base::{App, Escena, Pieza};
use crate::dedo::{self, Dedo, Mirada};
use crate::imprimir::{self, Impresion};
use crate::controles::{
    Barra, Botones, Campo, DERECHO, DeMenu, Dialogo, IZQUIERDO, MEDIO, Menu, Raton, alto_boton, ancho_desplazamiento, barra_estado,
    parte, pide_menu, repartir, todo,
};

/// Más que esto no se abre: cabe entero en memoria.
const MAX_ARCHIVO: u64 = 64 * 1024 * 1024;
/// Hasta dónde se busca el paréntesis que hace par.
const MAX_PAR: usize = 20_000;

const BOTONES: [(&str, &str); 8] = [
    ("guardar", "Guardar"),
    ("deshacer", "Deshacer"),
    ("rehacer", "Rehacer"),
    ("copiar", "Copiar"),
    ("cortar", "Cortar"),
    ("pegar", "Pegar"),
    ("buscar", "Buscar"),
    // Solo con la configuración abierta: es donde se cambian los ajustes.
    ("distribuciones", "Distribuciones"),
];
const MENU: [(&str, &str); 10] = [
    ("deshacer", "Deshacer"),
    ("rehacer", "Rehacer"),
    ("copiar", "Copiar"),
    ("cortar", "Cortar"),
    ("pegar", "Pegar"),
    ("todo", "Elegir todo"),
    ("buscar", "Buscar"),
    ("guardar", "Guardar"),
    ("guardar_como", "Guardar como"),
    ("imprimir", "Imprimir"),
];
const ATAJOS: [(&str, &str); 15] = [
    ("ctrl+s", "guardar"),
    ("ctrl+mayus+s", "guardar_como"),
    ("ctrl+z", "deshacer"),
    ("ctrl+mayus+z", "rehacer"),
    ("ctrl+y", "rehacer"),
    ("ctrl+c", "copiar"),
    ("ctrl+x", "cortar"),
    ("ctrl+v", "pegar"),
    ("ctrl+p", "imprimir"),
    ("ctrl+f", "buscar"),
    ("ctrl+a", "todo"),
    ("ctrl+w", "cerrar"),
    ("ctrl+q", "cerrar"),
    ("f3", "siguiente"),
    ("mayus+f3", "anterior"),
];
const PARTES: [&str; 4] = ["botones", "buscar", "texto", "estado"];
const ESTADO: &str = "{marca}Ln {linea}, Col {columna} · {ruta} · {estado}";

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Numeros {
    #[default]
    Absolutos,
    Relativos,
    No,
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Cursor {
    #[default]
    Bloque,
    Raya,
    Subrayado,
}

/// Lo que la configuración decide de esta ventana.
#[derive(Default)]
struct Opciones {
    botones: Botones,
    /// Con «Distribuciones», para los archivos de configuración.
    de_ajustes: Botones,
    partes: Vec<&'static str>,
    numeros: Numeros,
    renglon_actual: bool,
    guias: bool,
    espacios: bool,
    tabulador: usize,
    con_espacios: bool,
    sangria_sola: bool,
    ajuste: bool,
    columna_guia: usize,
    cursor: Cursor,
    resaltado: bool,
    parentesis: bool,
    guardar_solo: u64,
    /// `None` = los que traía el archivo.
    crlf: Option<bool>,
    estado: String,
    /// El color de cada `Clase`.
    colores: [u32; 9],
    lenguajes: Vec<Lenguaje>,
}

/// Los escritos en `[lenguaje.NOMBRE]`, primero, y los de fábrica.
fn lenguajes(a: &Ajustes) -> Vec<Lenguaje> {
    let mut casa = resaltado::de_fabrica();
    let mut v = Vec::new();
    for nombre in a.objetos("lenguaje") {
        let mut l = match casa.iter().position(|l| l.nombre == nombre) {
            Some(i) => casa.remove(i),
            None => Lenguaje { nombre: String::from(nombre), ..Lenguaje::default() },
        };
        let o = a.objeto("lenguaje", nombre, "");
        let dicho = |k: &str| o.texto(k).filter(|v| !v.is_empty());
        if let Some(x) = dicho("extensiones") {
            l.extensiones = resaltado::lista(x);
        }
        if let Some(x) = dicho("nombres") {
            l.nombres = resaltado::lista(x);
        }
        if let Some(x) = dicho("comentario") {
            l.comentario = String::from(if x == "almohadilla" { "#" } else { x });
        }
        if let Some((abre, cierra)) = dicho("bloque").and_then(|x| x.split_once(' ')) {
            l.bloque = (String::from(abre), String::from(cierra.trim()));
        }
        if let Some(x) = dicho("cadenas") {
            l.cadenas = String::from(x);
        }
        if let Some(x) = dicho("palabras") {
            l.palabras = resaltado::lista(x);
        }
        if let Some(x) = dicho("tipos") {
            l.tipos = resaltado::lista(x);
        }
        v.push(l);
    }
    v.extend(casa);
    v
}

impl Opciones {
    fn de(app: &App) -> Opciones {
        let t = app.tema;
        let tema = app.opcion("tema_sintaxis").unwrap_or("");
        let sintaxis = app.ajustes.objeto("sintaxis", tema, "");
        // En el orden de `Clase`.
        let colores = [
            ("", t.texto),
            ("palabra", 0xffbb_9af7),
            ("tipo", 0xff2a_c3de),
            ("cadena", 0xff9e_ce6a),
            ("numero", 0xffff_9e64),
            ("comentario", t.tenue),
            ("funcion", t.acento),
            ("titulo", t.acento),
            ("simbolo", t.texto),
        ]
        .map(|(clave, color)| if clave.is_empty() { color } else { sintaxis.color(clave, color) });
        let suyos = |de_ajustes: bool| {
            let n = BOTONES.len() - usize::from(!de_ajustes);
            Botones::nuevos(app, &BOTONES[..n], &ATAJOS)
        };
        Opciones {
            botones: suyos(false),
            de_ajustes: suyos(true),
            partes: app.partes(&PARTES),
            numeros: match app.opcion("numeros") {
                Some("relativos") => Numeros::Relativos,
                Some("no") => Numeros::No,
                _ => Numeros::Absolutos,
            },
            renglon_actual: app.si("renglon_actual", false),
            guias: app.si("guias", false),
            espacios: app.si("espacios_visibles", false),
            tabulador: app.entero("tabulador", 4).clamp(1, 16) as usize,
            con_espacios: app.opcion("sangria") == Some("espacios"),
            sangria_sola: app.si("sangria_sola", false),
            ajuste: app.si("ajuste_renglon", false),
            columna_guia: app.entero("columna_guia", 0).clamp(0, 400) as usize,
            cursor: match app.opcion("cursor") {
                Some("raya") => Cursor::Raya,
                Some("subrayado") => Cursor::Subrayado,
                _ => Cursor::Bloque,
            },
            resaltado: app.si("resaltado", false),
            parentesis: app.si("parentesis", false),
            guardar_solo: app.entero("guardar_solo", 0).clamp(0, 3600) as u64,
            crlf: match app.opcion("finales") {
                Some("lf") => Some(false),
                Some("crlf") => Some(true),
                _ => None,
            },
            estado: String::from(app.opcion("formato_estado").unwrap_or(ESTADO)),
            colores,
            lenguajes: lenguajes(&app.ajustes),
        }
    }
}

/// El color a medio camino entre dos.
fn mezcla(a: u32, b: u32) -> u32 {
    ((a >> 1) & 0x7f7f_7f7f) + ((b >> 1) & 0x7f7f_7f7f)
}

enum Para {
    Nada,
    /// `true`: cerrar después.
    GuardarComo(bool),
    Cerrar,
    /// Guardar en `/sistema` con la conexión del dueño.
    ConSuperSudo(bool),
    SuperSudo,
    IrA,
}

struct Editor<'s> {
    s: &'s Sesion,
    disco: Cliente,
    ruta: Option<String>,
    texto: Buffer,
    cursor: Pos,
    ancla: Option<Pos>,
    primera: usize,
    izquierda: usize,
    seguir: bool,
    barra: Barra,
    arrastrando: bool,
    buscando: Option<Campo>,
    menu: Option<Menu>,
    dialogo: Option<(Dialogo, Para)>,
    /// La lectura que acompaña al diálogo del super sudo.
    dedo: Option<Dedo>,
    impresion: Option<Impresion>,
    estado: String,
    salir: bool,
    opciones: Opciones,
    /// Con ajuste de renglón, cuántas filas del primero quedan arriba.
    sub: usize,
    /// Lo que cada renglón recibe abierto, hasta donde se ha mirado.
    abiertos: Vec<Abierto>,
    /// El último cambio sin guardar, para guardar solo.
    cambiado: Option<Instante>,
}

struct Zonas {
    botones: Rect,
    buscar: Rect,
    numeros: Rect,
    texto: Rect,
    barra: Rect,
    estado: Rect,
}

impl Editor<'_> {
    fn botones(&self) -> &Botones {
        if self.ruta.as_deref().is_some_and(configuracion::es_de_configuracion) { &self.opciones.de_ajustes } else { &self.opciones.botones }
    }

    fn zonas(&self, escena: &Escena) -> Zonas {
        let (em, r) = (escena.em(), escena.renglon());
        let campo = alto_boton(escena);
        let alto = |p: &str| match p {
            "botones" => self.botones().alto(escena),
            "buscar" => campo + em / 2,
            "estado" => r,
            _ => 0,
        };
        let partes: Vec<&'static str> =
            self.opciones.partes.iter().copied().filter(|p| self.buscando.is_some() || *p != "buscar").collect();
        let l = repartir(&partes, todo(escena), alto);
        let p = parte(&l, "buscar");
        let buscar = if p.vacio() { p } else { Rect::nuevo(9 * em, p.y, escena.ancho - 10 * em, campo) };
        let p = parte(&l, "estado");
        let estado = if p.vacio() { p } else { Rect::nuevo(em / 2, p.y, escena.ancho - em, p.alto) };
        let cuerpo = parte(&l, "texto");
        let digitos = 1 + self.texto.lineas().checked_ilog10().unwrap_or(0) as i32;
        let ancho = if self.opciones.numeros == Numeros::No { em / 2 } else { (digitos + 2) * em };
        let numeros = Rect::nuevo(0, cuerpo.y, ancho, cuerpo.alto);
        let grosor = ancho_desplazamiento(escena);
        let barra = Rect::nuevo(escena.ancho - grosor, cuerpo.y, grosor, cuerpo.alto);
        let texto = Rect::nuevo(numeros.derecha(), cuerpo.y, barra.x - numeros.derecha(), cuerpo.alto);
        Zonas { botones: parte(&l, "botones"), buscar, numeros, texto, barra, estado }
    }

    /// Cuántas filas y columnas caben en el texto.
    fn caben(escena: &Escena, z: &Zonas) -> (usize, usize) {
        ((z.texto.alto / escena.celda()).max(1) as usize, (z.texto.ancho / escena.em()).max(1) as usize)
    }

    /// Las filas que ocupa un renglón.
    fn filas_de(&self, linea: usize, columnas: usize) -> usize {
        if !self.opciones.ajuste {
            return 1;
        }
        let ancho = self.texto.visual(linea, self.texto.largo(linea));
        // El cursor al final de un renglón lleno necesita su fila.
        ancho / columnas + 1
    }

    /// Cada fila a la vista: su renglón y la columna en que empieza.
    fn filas(&self, visibles: usize, columnas: usize) -> Vec<(usize, usize)> {
        let mut v = Vec::with_capacity(visibles);
        let mut linea = self.primera;
        let mut k = self.sub;
        while v.len() < visibles && linea < self.texto.lineas() {
            let total = self.filas_de(linea, columnas);
            while k < total && v.len() < visibles {
                v.push((linea, if self.opciones.ajuste { k * columnas } else { self.izquierda }));
                k += 1;
            }
            (linea, k) = (linea + 1, 0);
        }
        v
    }

    /// Deja el cursor a la vista.
    fn revelar(&mut self, visibles: usize, columnas: usize) {
        let c = self.cursor;
        let v = self.texto.visual(c.linea, c.columna);
        if !self.opciones.ajuste {
            self.sub = 0;
            if c.linea < self.primera {
                self.primera = c.linea;
            } else if c.linea >= self.primera + visibles {
                self.primera = c.linea + 1 - visibles;
            }
            if v < self.izquierda {
                self.izquierda = v;
            } else if v >= self.izquierda + columnas {
                self.izquierda = v + 1 - columnas;
            }
            return;
        }
        self.izquierda = 0;
        let fila = v / columnas;
        if (c.linea, fila) < (self.primera, self.sub) {
            (self.primera, self.sub) = (c.linea, fila);
        } else if !self.filas(visibles, columnas).contains(&(c.linea, fila * columnas)) {
            // Se retrocede desde el cursor lo que cabe.
            let (mut linea, mut k) = (c.linea, fila);
            for _ in 1..visibles {
                if k > 0 {
                    k -= 1;
                } else if linea > 0 {
                    linea -= 1;
                    k = self.filas_de(linea, columnas) - 1;
                }
            }
            (self.primera, self.sub) = (linea, k);
        }
    }

    /// Una fila arriba (-1) o abajo (1) del cursor, por la columna `columnas`.
    fn vecina(&self, c: Pos, paso: i64, columnas: usize) -> Pos {
        let v = self.texto.visual(c.linea, c.columna);
        let ultima = self.texto.lineas() - 1;
        let (linea, visual) = if !self.opciones.ajuste {
            (if paso < 0 { c.linea.saturating_sub(1) } else { (c.linea + 1).min(ultima) }, v)
        } else if paso < 0 {
            if v >= columnas {
                (c.linea, v - columnas)
            } else if c.linea == 0 {
                (0, v)
            } else {
                (c.linea - 1, (self.filas_de(c.linea - 1, columnas) - 1) * columnas + v)
            }
        } else if v / columnas + 1 < self.filas_de(c.linea, columnas) {
            (c.linea, v + columnas)
        } else if c.linea == ultima {
            (c.linea, v)
        } else {
            (c.linea + 1, v % columnas)
        };
        Pos { linea, columna: self.texto.columna(linea, visual) }
    }

    /// Lo que se olvida del resaltado al cambiar desde ese renglón.
    fn olvidar_desde(&mut self, linea: usize) {
        self.abiertos.truncate(linea + 1);
        self.cambiado = Some(Instante::ahora());
    }

    /// Mira lo que queda abierto hasta `hasta`.
    fn mirar_hasta(&mut self, l: &Lenguaje, hasta: usize) {
        if self.abiertos.is_empty() {
            self.abiertos.push(Abierto::Nada);
        }
        while self.abiertos.len() <= hasta.min(self.texto.lineas() - 1) {
            let i = self.abiertos.len() - 1;
            let sigue = resaltado::renglon(l, self.texto.linea(i), self.abiertos[i]).1;
            self.abiertos.push(sigue);
        }
    }

    /// El paréntesis junto al cursor y el que le hace par.
    fn par(&self) -> Option<[Pos; 2]> {
        const PARES: [(char, char); 3] = [('(', ')'), ('[', ']'), ('{', '}')];
        let caracter = |p: Pos| self.texto.linea(p.linea).chars().nth(p.columna);
        let antes = Pos { columna: self.cursor.columna.wrapping_sub(1), ..self.cursor };
        let (de, c) = [Some(self.cursor), (self.cursor.columna > 0).then_some(antes)]
            .into_iter()
            .flatten()
            .find_map(|p| caracter(p).filter(|c| PARES.iter().any(|x| x.0 == *c || x.1 == *c)).map(|c| (p, c)))?;
        let (abre, cierra) = *PARES.iter().find(|x| x.0 == c || x.1 == c)?;
        let adelante = c == abre;
        let (mut p, mut hondo) = (de, 0i32);
        for _ in 0..MAX_PAR {
            let otro = if adelante { self.texto.derecha(p) } else { self.texto.izquierda(p) };
            if otro == p {
                break;
            }
            p = otro;
            match caracter(p) {
                Some(x) if x == c => hondo += 1,
                Some(x) if x == if adelante { cierra } else { abre } => {
                    if hondo == 0 {
                        return Some([de, p]);
                    }
                    hondo -= 1;
                }
                _ => {}
            }
        }
        None
    }

    /// Abre el diálogo de impresión con lo que se está editando, guardado o no.
    fn imprimir(&mut self) {
        let nombre = self.ruta.as_deref().map_or("sin nombre", rutas::nombre);
        match Impresion::abrir(self.s, nombre, self.texto.texto().into_bytes(), "texto") {
            Ok(x) => self.impresion = Some(x),
            Err(texto) => self.fallo("No se puede imprimir", texto),
        }
    }

    fn fallo(&mut self, que: &str, texto: String) {
        self.dialogo = Some((Dialogo::error(que, texto), Para::Nada));
    }

    fn tramo(&self) -> Option<(Pos, Pos)> {
        self.ancla.filter(|&a| a != self.cursor).map(|a| (a.min(self.cursor), a.max(self.cursor)))
    }

    fn mover(&mut self, a: Pos, marcando: bool) {
        self.ancla = if marcando { self.ancla.or(Some(self.cursor)) } else { None };
        self.cursor = self.texto.ajustar(a);
        self.seguir = true;
    }

    /// Cambia lo elegido (o mete en el cursor) `nuevo`.
    fn meter(&mut self, nuevo: &str, tecleado: bool) {
        let (a, b) = self.tramo().unwrap_or((self.cursor, self.cursor));
        self.olvidar_desde(a.linea);
        self.cursor = self.texto.reemplazar(a, b, nuevo, self.cursor, tecleado && a == b);
        self.ancla = None;
        self.seguir = true;
    }

    fn cargar(&mut self, ruta: String) {
        let leido = (|| {
            let a = match self.disco.abrir_lectura(&ruta) {
                Ok(a) => a,
                Err(e) if e.es(ErrorArchivos::NoExiste) => return Ok(None),
                Err(e) => return Err(format!("{}: {}", ruta, e)),
            };
            if a.atributos.tamano > MAX_ARCHIVO {
                return Err(format!("{} pesa {}: el editor abre hasta {}", ruta, rutas::tamano(a.atributos.tamano), rutas::tamano(MAX_ARCHIVO)));
            }
            let bytes = a.leer_todo().map_err(|e| format!("{}: {}", ruta, e))?;
            String::from_utf8(bytes)
                .map(Some)
                .map_err(|e| format!("{}: no es texto UTF-8 (byte {}): no se abre para no dañarlo", ruta, e.utf8_error().valid_up_to()))
        })();
        match leido {
            Ok(t) => {
                if t.is_none() {
                    self.estado = String::from("Archivo nuevo");
                }
                self.texto = Buffer::nuevo(t.as_deref().unwrap_or(""));
                self.texto.tabular(self.opciones.tabulador);
                self.abiertos.clear();
                self.ruta = Some(ruta);
            }
            // Sin ruta: guardar no puede pisar lo que no se leyó.
            Err(texto) => self.fallo("No se pudo abrir", texto),
        }
    }

    fn escribir_en(disco: &Cliente, ruta: &str, datos: &[u8]) -> Result<(), archivos::ErrorServicio> {
        // Se escribe encima y se recorta al final: si falla a la mitad no queda vacío.
        let a = disco.abrir(ruta, abrir::ESCRIBIR | abrir::CREAR, 0o644)?;
        let n = a.escribir(datos)?;
        if n != datos.len() {
            return Err(archivos::ErrorServicio::Archivos {
                error: ErrorArchivos::SinEspacio,
                texto: format!("solo se escribieron {} de {} bytes", n, datos.len()),
            });
        }
        a.truncar(datos.len() as u64)?;
        a.vaciar()
    }

    fn guardar(&mut self, cerrar: bool) {
        let Some(ruta) = self.ruta.clone() else { return self.pedir_ruta(cerrar) };
        match Editor::escribir_en(&self.disco, &ruta, self.texto.texto_con(self.opciones.crlf).as_bytes()) {
            Ok(()) => self.guardado(&ruta, cerrar),
            Err(e) if e.es(ErrorArchivos::SinPermiso) && rutas::dentro(&ruta, "/sistema") => {
                let texto = format!("{}: {}\nCon el super sudo se puede guardar.", ruta, e);
                let mut campo = Campo::nuevo("");
                campo.oculto = true;
                self.dedo = Dedo::pedir(&self.s.ancla, proteccion::SISTEMA, 1);
                let texto = if self.dedo.is_some() { format!("{}\n{}", texto, dedo::AVISO) } else { texto };
                let d = Dialogo::nuevo("Sin permiso: super sudo", texto, Some(campo), &["Guardar", "Cancelar"]);
                self.dialogo = Some((d, Para::ConSuperSudo(cerrar)));
            }
            Err(e) => self.fallo("No se pudo guardar", format!("{}: {}", ruta, e)),
        }
    }

    /// Sin clave: ya lo levantó el dedo.
    fn guardar_con_super_sudo(&mut self, clave: Option<&[u8]>, cerrar: bool) {
        let Some(ruta) = self.ruta.clone() else { return };
        let ancla = &self.s.ancla;
        let hecho = (|| {
            if let Some(clave) = clave {
                ancla.levantar(proteccion::SISTEMA, 1, clave).map_err(|f| format!("{}", f))?;
            }
            let escrito = ancla.archivos().map_err(|f| format!("{}", f)).and_then(|c| {
                Editor::escribir_en(&Cliente::nuevo(c), &ruta, self.texto.texto_con(self.opciones.crlf).as_bytes())
                    .map_err(|e| format!("{}: {}", ruta, e))
            });
            let bajado = ancla.bajar().map_err(|f| format!("el super sudo no se pudo bajar: {}", f));
            escrito.and(bajado)
        })();
        match hecho {
            Ok(()) => self.guardado(&ruta, cerrar),
            Err(texto) => self.fallo("No se pudo guardar", texto),
        }
    }

    fn guardado(&mut self, ruta: &str, cerrar: bool) {
        self.texto.marcar_guardado();
        self.cambiado = None;
        self.estado = format!("Guardado: {}", ruta);
        if configuracion::es_de_configuracion(ruta) {
            self.revisar_configuracion();
        }
        // Con algo que decir, la ventana se queda hasta que se lea.
        self.salir = cerrar && self.dialogo.is_none();
    }

    fn revisar_configuracion(&mut self) {
        let c = &self.s.configuracion;
        let problemas = c.aplicar(None).and_then(|_| c.problemas());
        let problemas = match problemas {
            Ok(p) => p,
            Err(f) => return self.fallo("La configuración se guardó pero no se pudo comprobar", format!("{}", f)),
        };
        let (pendientes, problemas) = protegidas::repartir(problemas);
        if !pendientes.is_empty() {
            // Si el ancla no protege lo del sistema, no hace falta la clave.
            if self.s.ancla.estado().is_ok_and(|e| e.abiertas() & proteccion::SISTEMA != 0) {
                return self.aplicar_protegidas();
            }
            let texto = format!(
                "{}\n\nPiden super sudo y siguen pendientes:\n{}",
                problemas.join("\n"),
                pendientes.join("\n")
            );
            let mut campo = Campo::nuevo("");
            campo.oculto = true;
            self.dedo = Dedo::pedir(&self.s.ancla, proteccion::SISTEMA, 1);
            let mut texto = String::from(texto.trim_start());
            if self.dedo.is_some() {
                texto = format!("{}\n{}", texto, dedo::AVISO);
            }
            let d = Dialogo::nuevo("Super sudo", texto, Some(campo), &["Aplicar", "Dejar pendiente"]);
            self.dialogo = Some((d, Para::SuperSudo));
        } else if !problemas.is_empty() {
            self.fallo("La configuración tiene problemas", problemas.join("\n"));
        }
    }

    fn aplicar_y_bajar(&mut self) {
        self.aplicar_protegidas();
        if let Err(f) = self.s.ancla.bajar() {
            self.fallo("El super sudo no se pudo bajar", format!("{}", f));
        }
    }

    /// Si el dedo levantó, hace lo que el diálogo abierto iba a hacer.
    fn mirar_dedo(&mut self) {
        let Some(dedo) = &mut self.dedo else { return };
        match dedo.mirar(&self.s.ancla) {
            Mirada::Sigue => {}
            Mirada::No(texto) => {
                self.dedo = None;
                self.estado = format!("el dedo no sirvió ({}): escriba la clave", texto);
            }
            Mirada::Levantado => {
                self.dedo = None;
                match self.dialogo.take() {
                    Some((_, Para::ConSuperSudo(cerrar))) => self.guardar_con_super_sudo(None, cerrar),
                    Some((_, Para::SuperSudo)) => self.aplicar_y_bajar(),
                    otro => self.dialogo = otro,
                }
            }
        }
    }

    fn aplicar_protegidas(&mut self) {
        match self.s.configuracion.aplicar(Some(&self.s.ancla)) {
            Ok(p) if p.is_empty() => self.estado = String::from("Guardado y aplicado"),
            Ok(p) => self.fallo("La configuración tiene problemas", p.join("\n")),
            Err(f) => self.fallo("No se pudo aplicar", format!("{}", f)),
        }
    }

    fn pedir_ruta(&mut self, cerrar: bool) {
        let inicial = self.ruta.clone().unwrap_or_else(|| match self.s.sistema.estado() {
            Ok(e) => format!("/personas/{}/", e.persona),
            Err(_) => String::from("/"),
        });
        let d = Dialogo::nuevo("Guardar como", "Ruta:", Some(Campo::nuevo(&inicial)), &["Guardar", "Cancelar"]);
        self.dialogo = Some((d, Para::GuardarComo(cerrar)));
    }

    fn contestar(&mut self, boton: usize) {
        let Some((d, para)) = self.dialogo.take() else { return };
        if let Some(dedo) = self.dedo.take() {
            dedo.soltar(&self.s.ancla);
        }
        let valor = d.campo.as_ref().map(Campo::valor).unwrap_or_default();
        match para {
            Para::Cerrar => match boton {
                0 => self.guardar(true),
                1 => self.salir = true,
                _ => {}
            },
            _ if boton != 0 => {}
            Para::GuardarComo(cerrar) => {
                if valor.is_empty() || valor.ends_with('/') {
                    return self.fallo("No se pudo guardar", format!("«{}» no es un archivo", valor));
                }
                self.ruta = Some(rutas::normalizar("/", &valor));
                self.guardar(cerrar);
            }
            Para::ConSuperSudo(cerrar) => self.guardar_con_super_sudo(Some(valor.as_bytes()), cerrar),
            Para::SuperSudo => {
                if let Err(f) = self.s.ancla.levantar(proteccion::SISTEMA, 1, valor.as_bytes()) {
                    return self.fallo("El super sudo no se levantó", format!("{}", f));
                }
                self.aplicar_y_bajar();
            }
            Para::IrA => {
                if let Ok(n) = valor.trim().parse::<usize>() {
                    let linea = n.saturating_sub(1).min(self.texto.lineas() - 1);
                    self.mover(Pos { linea, columna: 0 }, false);
                }
            }
            Para::Nada => {}
        }
    }

    /// `preguntar`: sin él, con cambios se guarda y se cierra.
    fn cerrar(&mut self, preguntar: bool) {
        self.menu = None;
        if !self.texto.modificado() {
            self.salir = true;
            return;
        }
        if !preguntar {
            return self.guardar(true);
        }
        let texto = "Hay cambios sin guardar.";
        let d = Dialogo::nuevo("Cerrar", texto, None, &["Guardar", "Descartar", "Cancelar"]);
        self.dialogo = Some((d, Para::Cerrar));
    }

    fn buscar(&mut self, atras: bool) {
        let Some(que) = self.buscando.as_ref().map(Campo::valor) else { return };
        let desde = match self.tramo() {
            Some((a, b)) => {
                if atras { a } else { b }
            }
            None => self.cursor,
        };
        match self.texto.buscar(&que, desde, atras) {
            Some((a, b)) => {
                (self.ancla, self.cursor, self.seguir) = (Some(a), b, true);
                self.estado.clear();
            }
            None => self.estado = format!("No se encontró «{}»", que),
        }
    }

    fn abrir_distribuciones(&mut self, app: &App) {
        let hecho = app.esc.0.conectar_canal().and_then(|c| {
            self.s.sistema.lanzar(NOMBRE_APLICACIONES, &["distribuciones"], &[(sesion::ESCRITORIO, &c)])
        });
        if let Err(f) = hecho {
            self.fallo("No se pudo abrir", format!("{}", f));
        }
    }

    fn hacer(&mut self, que: &str, app: &App, menu: (i32, i32)) {
        match que {
            "distribuciones" => self.abrir_distribuciones(app),
            "guardar" => self.guardar(false),
            "imprimir" => self.imprimir(),
            "guardar_como" => self.pedir_ruta(false),
            "deshacer" | "rehacer" => {
                let p = if que == "deshacer" { self.texto.deshacer() } else { self.texto.rehacer() };
                match p {
                    Some(p) => {
                        self.olvidar_desde(0);
                        self.mover(p, false);
                    }
                    None => self.estado = String::from("No hay más que deshacer o rehacer"),
                }
            }
            "copiar" | "cortar" => {
                if let Some((a, b)) = self.tramo() {
                    match app.esc.copiar(&self.texto.tramo(a, b)) {
                        Ok(()) if que == "cortar" => self.meter("", false),
                        Ok(()) => {}
                        Err(f) => self.fallo("No se pudo copiar", format!("{}", f)),
                    }
                }
            }
            "pegar" => match app.esc.pegar() {
                Ok(s) => self.meter(&s, false),
                Err(f) => self.fallo("No se pudo pegar", format!("{}", f)),
            },
            "buscar" => {
                let inicial = match self.tramo() {
                    Some((a, b)) if a.linea == b.linea => self.texto.tramo(a, b),
                    _ => String::new(),
                };
                self.buscando = Some(Campo::nuevo(&inicial));
            }
            "siguiente" | "anterior" => {
                if self.buscando.is_none() {
                    return self.hacer("buscar", app, menu);
                }
                self.buscar(que == "anterior");
            }
            "todo" => {
                self.ancla = Some(Pos::default());
                self.cursor = self.texto.fin();
            }
            "cerrar" => self.cerrar(app.confirmar()),
            "menu" => self.menu_en(menu.0, menu.1),
            "numeros" => {
                self.opciones.numeros = match self.opciones.numeros {
                    Numeros::Absolutos => Numeros::Relativos,
                    Numeros::Relativos => Numeros::No,
                    Numeros::No => Numeros::Absolutos,
                };
            }
            "ajuste" => (self.opciones.ajuste, self.sub, self.seguir) = (!self.opciones.ajuste, 0, true),
            "espacios" => self.opciones.espacios = !self.opciones.espacios,
            "ir_a" => {
                let d = Dialogo::nuevo("Ir al renglón", "Número:", Some(Campo::nuevo("")), &["Ir", "Cancelar"]);
                self.dialogo = Some((d, Para::IrA));
            }
            _ => {}
        }
    }

    fn tecla(&mut self, t: &Tecla, app: &App, escena: &Escena) {
        let atajo = app.atajo(t, &ATAJOS);
        if matches!(atajo.as_deref(), Some("siguiente" | "anterior")) {
            return self.hacer(atajo.as_deref().unwrap_or(""), app, (0, 0));
        }
        if let Some(campo) = &mut self.buscando {
            if t.codigo == tecla::ESCAPE {
                self.buscando = None;
                return;
            } else if t.es_entrar() {
                self.buscar(t.mayus);
                return;
            } else if campo.tecla(t, &app.esc) {
                return;
            }
            // Lo que el campo no usa (ctrl+S, ctrl+Z…) sigue valiendo.
        }
        let z = self.zonas(escena);
        let (pagina, columnas) = Editor::caben(escena, &z);
        let c = self.cursor;
        let em = escena.em();
        let fila = self.filas(pagina, columnas).iter().position(|f| f.0 == c.linea).unwrap_or(0) as i32;
        let junto = (z.texto.x + 2 * em, z.texto.y + (fila + 1) * escena.celda());
        if let Some(a) = atajo {
            return self.hacer(&a, app, junto);
        }
        let saltar = |yo: &Editor<'_>, paso: i64| (0..pagina).fold(c, |p, _| yo.vecina(p, paso, columnas));
        let destino = match t.codigo {
            tecla::IZQUIERDA if t.ctrl => Some(self.texto.palabra_izquierda(c)),
            tecla::DERECHA if t.ctrl => Some(self.texto.palabra_derecha(c)),
            tecla::IZQUIERDA => Some(self.texto.izquierda(c)),
            tecla::DERECHA => Some(self.texto.derecha(c)),
            tecla::ARRIBA => Some(self.vecina(c, -1, columnas)),
            tecla::ABAJO => Some(self.vecina(c, 1, columnas)),
            tecla::RE_PAG => Some(saltar(self, -1)),
            tecla::AV_PAG => Some(saltar(self, 1)),
            tecla::INICIO if t.ctrl => Some(Pos::default()),
            tecla::FIN if t.ctrl => Some(self.texto.fin()),
            tecla::INICIO => Some(Pos { columna: 0, ..c }),
            tecla::FIN => Some(Pos { columna: self.texto.largo(c.linea), ..c }),
            _ => None,
        };
        if let Some(d) = destino {
            return self.mover(d, t.mayus);
        }
        if t.codigo == tecla::RETROCESO || t.codigo == tecla::SUPRIMIR {
            if self.tramo().is_none() {
                let otro = if t.codigo == tecla::RETROCESO { self.texto.izquierda(c) } else { self.texto.derecha(c) };
                self.ancla = Some(otro);
            }
            self.meter("", false);
        } else if t.es_entrar() {
            let mut nuevo = String::from("\n");
            if self.opciones.sangria_sola {
                let desde = self.tramo().map_or(c, |x| x.0);
                nuevo.extend(self.texto.linea(desde.linea).chars().take(desde.columna).take_while(|c| matches!(c, ' ' | '\t')));
            }
            self.meter(&nuevo, false);
        } else if t.codigo == tecla::TABULADOR && !t.ctrl && !t.alt {
            if self.opciones.con_espacios {
                let desde = self.tramo().map_or(c, |x| x.0);
                let n = self.opciones.tabulador;
                let faltan = n - self.texto.visual(desde.linea, desde.columna) % n;
                self.meter(&" ".repeat(faltan), false);
            } else {
                self.meter("\t", false);
            }
        } else if pide_menu(t) {
            self.menu_en(junto.0, junto.1);
        } else if let (Some(ch), false, false) = (t.caracter, t.ctrl, t.alt)
            && !ch.is_control()
        {
            let mut b = [0u8; 4];
            self.meter(ch.encode_utf8(&mut b), true);
        }
    }

    fn menu_en(&mut self, x: i32, y: i32) {
        let opciones = MENU.iter().enumerate().map(|(i, m)| (m.1, i as u32)).collect();
        self.menu = Some(Menu::nuevo(x, y, opciones));
    }

    fn raton(&mut self, m: Raton, app: &App, escena: &Escena) {
        let z = self.zonas(escena);
        let (em, alto) = (escena.em(), escena.celda());
        if m.pulsado(IZQUIERDO)
            && let Some(a) = self.botones().en(escena, z.botones, m)
        {
            return self.hacer(a, app, (0, 0));
        }
        let (visibles, columnas) = Editor::caben(escena, &z);
        if let Some(p) = self.barra.raton(z.barra, m, visibles, self.texto.lineas()) {
            (self.primera, self.sub) = (p, 0);
            return;
        }
        if let Some(campo) = &mut self.buscando {
            campo.raton(z.buscar, em, m);
        }
        let filas = self.filas(visibles, columnas);
        let fila = ((m.y - z.texto.y).max(0) / alto) as usize;
        let ultima = (self.texto.lineas() - 1, self.izquierda);
        let (linea, desde) = filas.get(fila).copied().unwrap_or_else(|| filas.last().copied().unwrap_or(ultima));
        let visual = desde + ((m.x - z.texto.x + em / 2).max(0) / em) as usize;
        let p = Pos { linea, columna: self.texto.columna(linea, visual) };
        if m.pulsado(IZQUIERDO) && (m.en(z.texto) || m.en(z.numeros)) {
            self.arrastrando = true;
            self.mover(p, false);
            self.ancla = Some(p);
        } else if self.arrastrando && m.botones & IZQUIERDO != 0 {
            (self.cursor, self.seguir) = (p, true);
        } else if (m.pulsado(DERECHO) || m.pulsado(MEDIO)) && m.en(z.texto) {
            let (clave, fabrica) = if m.pulsado(DERECHO) { ("clic_derecho", "menu") } else { ("clic_medio", "") };
            let que = String::from(app.opcion(clave).unwrap_or(fabrica));
            if que.is_empty() {
                return;
            }
            if self.tramo().is_none() {
                self.mover(p, false);
            }
            self.hacer(&que, app, (m.x, m.y));
        } else {
            self.arrastrando = false;
        }
    }

    fn suceso(&mut self, s: &Suceso, app: &App) {
        if *s == Suceso::Tema {
            self.opciones = Opciones::de(app);
            self.texto.tabular(self.opciones.tabulador);
            self.abiertos.clear();
            (self.sub, self.izquierda, self.seguir) = (0, 0, true);
            return;
        }
        let escena = app.escena();
        if let Some(i) = &mut self.impresion {
            match i.suceso(&escena, s, &app.esc) {
                imprimir::Fin::Sigue => {}
                imprimir::Fin::Cerrar => self.impresion = None,
                imprimir::Fin::Enviado(m) => {
                    self.impresion = None;
                    self.estado = m;
                }
            }
            return;
        }
        if let Some((d, _)) = &mut self.dialogo {
            if let Some(b) = d.suceso(&escena, s, &app.esc) {
                self.contestar(b);
            }
            return;
        }
        if let Some(m) = &mut self.menu {
            match m.suceso(&escena, s) {
                DeMenu::Nada => {}
                DeMenu::Cerrar => self.menu = None,
                DeMenu::Elegido(que) => {
                    self.menu = None;
                    if let Some(m) = MENU.get(que as usize) {
                        self.hacer(m.0, app, (0, 0));
                    }
                }
            }
            return;
        }
        match s {
            Suceso::Tecla(t) if t.presionada => self.tecla(t, app, &escena),
            Suceso::Rueda { pasos, .. } => {
                let tope = self.texto.lineas().saturating_sub(1) as i64;
                self.primera = (self.primera as i64 - i64::from(*pasos)).clamp(0, tope) as usize;
                self.sub = 0;
            }
            Suceso::Raton { .. } => {
                if let Some(m) = Raton::de(s) {
                    self.raton(m, app, &escena);
                }
            }
            _ => {}
        }
    }

    fn barra_de_estado(&self) -> String {
        let marca = if self.texto.modificado() { "• sin guardar · " } else { "" };
        let ruta = self.ruta.as_deref().unwrap_or("sin nombre");
        let lenguaje = resaltado::de(&self.opciones.lenguajes, ruta).map_or("texto", |l| l.nombre.as_str());
        let mut s = String::new();
        let mut resto = self.opciones.estado.as_str();
        // Una pasada: lo que se mete no vuelve a mirarse.
        while let Some(i) = resto.find('{') {
            s.push_str(&resto[..i]);
            let Some(j) = resto[i..].find('}') else {
                resto = &resto[i..];
                break;
            };
            match &resto[i + 1..i + j] {
                "marca" => s.push_str(marca),
                "linea" => s.push_str(&format!("{}", self.cursor.linea + 1)),
                "columna" => s.push_str(&format!("{}", self.texto.visual(self.cursor.linea, self.cursor.columna) + 1)),
                "total" => s.push_str(&format!("{}", self.texto.lineas())),
                "lenguaje" => s.push_str(lenguaje),
                "ruta" => s.push_str(ruta),
                "estado" => s.push_str(&self.estado),
                _ => s.push_str(&resto[i..=i + j]),
            }
            resto = &resto[i + j + 1..];
        }
        s.push_str(resto);
        s
    }

    /// El texto, los números de renglón y sus marcas.
    fn dibujar_texto(&mut self, escena: &mut Escena, z: &Zonas, foco: bool) {
        if z.texto.vacio() {
            return;
        }
        let t = escena.tema;
        let (em, alto) = (escena.em(), escena.celda());
        let (visibles, columnas) = Editor::caben(escena, z);
        if core::mem::take(&mut self.seguir) {
            self.revelar(visibles, columnas);
        }
        let filas = self.filas(visibles, columnas);
        let lenguajes = core::mem::take(&mut self.opciones.lenguajes);
        let lenguaje = self.ruta.as_deref().filter(|_| self.opciones.resaltado).and_then(|r| resaltado::de(&lenguajes, r));
        if let (Some(l), Some(ultima)) = (lenguaje, filas.last()) {
            self.mirar_hasta(l, ultima.0);
        }
        let tramo = self.tramo();
        let par = if self.opciones.parentesis { self.par() } else { None };
        let actual = mezcla(t.fondo, t.realce);
        let mut clases: Option<(usize, Vec<Clase>)> = None;
        for (n, &(i, desde)) in filas.iter().enumerate() {
            let y = z.texto.y + n as i32 * alto;
            let del_cursor = i == self.cursor.linea;
            let primera_fila = !self.opciones.ajuste || desde == 0;
            if self.opciones.numeros != Numeros::No && primera_fila {
                let color = if del_cursor { t.texto } else { t.tenue };
                let numero = if self.opciones.numeros == Numeros::Relativos && !del_cursor {
                    i.abs_diff(self.cursor.linea)
                } else {
                    i + 1
                };
                let numero = format!("{:>1$} ", numero, (z.numeros.ancho / em - 1).max(1) as usize);
                escena.texto(Rect::nuevo(0, y, z.numeros.ancho, alto), numero, color);
            }
            if let Some(l) = lenguaje
                && clases.as_ref().is_none_or(|c| c.0 != i)
            {
                let abierto = self.abiertos.get(i).copied().unwrap_or_default();
                clases = Some((i, resaltado::renglon(l, self.texto.linea(i), abierto).0));
            }
            let marca = tramo.filter(|(a, b)| i >= a.linea && i <= b.linea).map(|(a, b)| {
                let desde = if i == a.linea { self.texto.visual(i, a.columna) } else { 0 };
                // El salto de renglón elegido se ve como una columna más.
                let hasta = if i == b.linea {
                    self.texto.visual(i, b.columna)
                } else {
                    self.texto.visual(i, self.texto.largo(i)) + 1
                };
                (desde, hasta)
            });
            let cursor = (foco && del_cursor && self.buscando.is_none()).then(|| self.texto.visual(i, self.cursor.columna));
            let parejas: Vec<usize> = par.iter().flatten().filter(|p| p.linea == i).map(|p| self.texto.visual(i, p.columna)).collect();
            let vistas = self.texto.columnas(i, desde, columnas);
            let fondo = if del_cursor && self.opciones.renglon_actual { actual } else { 0 };
            let celdas = (0..columnas)
                .map(|k| {
                    let v = desde + k;
                    let (mut c, mut color) = (' ', t.texto);
                    if let Some(&(x, columna, primera)) = vistas.get(k) {
                        if let Some(clase) = clases.as_ref().and_then(|c| c.1.get(columna)) {
                            color = self.opciones.colores[*clase as usize];
                        }
                        c = if x == '\t' || x.is_control() { ' ' } else { x };
                        if self.opciones.espacios && (x == ' ' || x == '\t' && primera) {
                            (c, color) = (if x == ' ' { '·' } else { '»' }, t.tenue);
                        }
                    }
                    if cursor == Some(v) && self.opciones.cursor == Cursor::Bloque {
                        (c, t.fondo, t.acento)
                    } else if marca.is_some_and(|(a, b)| v >= a && v < b) {
                        (c, color, t.realce)
                    } else if parejas.contains(&v) {
                        (c, color, mezcla(t.fondo, t.acento))
                    } else {
                        (c, color, fondo)
                    }
                })
                .collect();
            escena.poner(Rect::nuevo(z.texto.x, y, columnas as i32 * em, alto), Pieza::Celdas(celdas));
            if self.opciones.guias && primera_fila {
                let sangria = self.texto.linea(i).chars().take_while(|c| matches!(c, ' ' | '\t')).count();
                let ancho = self.texto.visual(i, sangria);
                for v in (self.opciones.tabulador..ancho).step_by(self.opciones.tabulador) {
                    if v >= desde && v < desde + columnas {
                        escena.fondo(Rect::nuevo(z.texto.x + (v - desde) as i32 * em, y, escena.e, alto), t.realce);
                    }
                }
            }
            if let Some(v) = cursor.filter(|v| *v >= desde && *v < desde + columnas) {
                let x = z.texto.x + (v - desde) as i32 * em;
                let grueso = 2 * escena.e;
                match self.opciones.cursor {
                    Cursor::Bloque => {}
                    Cursor::Raya => escena.fondo(Rect::nuevo(x, y, grueso, alto), t.acento),
                    Cursor::Subrayado => escena.fondo(Rect::nuevo(x, y + alto - grueso, em, grueso), t.acento),
                }
            }
        }
        let guia = self.opciones.columna_guia;
        let izquierda = if self.opciones.ajuste { 0 } else { self.izquierda };
        if guia > izquierda && guia - izquierda < columnas {
            escena.fondo(Rect::nuevo(z.texto.x + (guia - izquierda) as i32 * em, z.texto.y, escena.e, z.texto.alto), t.realce);
        }
        self.opciones.lenguajes = lenguajes;
        self.barra.dibujar(escena, z.barra, self.primera, visibles, self.texto.lineas());
    }

    fn dibujar(&mut self, app: &mut App) {
        let mut escena = app.escena();
        let t = escena.tema;
        let z = self.zonas(&escena);
        self.botones().dibujar(&mut escena, z.botones, |_| false);
        let em = escena.em();
        if let Some(campo) = &mut self.buscando
            && !z.buscar.vacio()
        {
            escena.texto(Rect::nuevo(em / 2, z.buscar.y, 8 * em, z.buscar.alto), "Buscar:", t.tenue);
            campo.dibujar(&mut escena, z.buscar, true);
        }
        self.dibujar_texto(&mut escena, &z, app.foco);
        barra_estado(&mut escena, z.estado, self.barra_de_estado(), None);
        if let Some(m) = &self.menu {
            m.dibujar(&mut escena);
        }
        if let Some((d, _)) = &mut self.dialogo {
            d.dibujar(&mut escena);
        }
        if let Some(i) = &mut self.impresion {
            i.dibujar(&mut escena);
        }
        app.mostrar(escena);
    }

    /// Cuándo toca guardar solo, si toca.
    fn guardado_pendiente(&self) -> Option<Instante> {
        let n = self.opciones.guardar_solo;
        // Lo del sistema pide super sudo: se guarda a pedido.
        let se_puede = self.ruta.as_deref().is_some_and(|r| !rutas::dentro(r, "/sistema"))
            && self.texto.modificado()
            && self.dialogo.is_none();
        self.cambiado.filter(|_| n != 0 && se_puede).map(|i| i.mas(Duracion::desde_s(n)))
    }
}

pub fn correr(s: &Sesion, esc: Escritorio) -> Result<(), String> {
    let mut app = App::nueva(esc, "Editor", 760, 500)?;
    let canal = s.archivos.manija().duplicar_igual().map_err(|e| format!("el canal de archivos: {}", e.nombre()))?;
    let mut x = Editor {
        s,
        disco: Cliente::nuevo(Canal::desde_manija(canal)),
        ruta: None,
        texto: Buffer::nuevo(""),
        cursor: Pos::default(),
        ancla: None,
        primera: 0,
        izquierda: 0,
        seguir: false,
        barra: Barra::default(),
        arrastrando: false,
        buscando: None,
        menu: None,
        dialogo: None,
        dedo: None,
        impresion: None,
        estado: String::new(),
        salir: false,
        opciones: Opciones::de(&app),
        sub: 0,
        abiertos: Vec::new(),
        cambiado: None,
    };
    x.texto.tabular(x.opciones.tabulador);
    if let Some(r) = s.argumentos.get(1) {
        x.cargar(rutas::normalizar("/", r));
    }
    loop {
        let nombre = x.ruta.as_deref().map_or("sin nombre", rutas::nombre);
        app.titular(format!("{}{} — Editor", if x.texto.modificado() { "• " } else { "" }, nombre));
        x.dibujar(&mut app);
        let pendiente = x.guardado_pendiente();
        let plazo = x.dedo.as_ref().map_or_else(|| pendiente.map_or(PLAZO_INFINITO, Instante::plazo), Dedo::plazo);
        let sucesos = app.esperar(plazo).map_err(|e| format!("se perdió la ventana: {}", e.nombre()))?;
        x.mirar_dedo();
        if x.guardado_pendiente().is_some_and(Instante::vencido) {
            x.cambiado = None;
            x.guardar(false);
        }
        if x.salir {
            app.cerrar();
            return Ok(());
        }
        for suceso in &sucesos {
            if *suceso == Suceso::Cerrar {
                // Con otro diálogo a la vista, primero se contesta ese.
                if x.dialogo.is_none() {
                    x.cerrar(app.confirmar());
                }
            } else {
                x.suceso(suceso, &app);
            }
            if x.salir {
                app.cerrar();
                return Ok(());
            }
        }
    }
}
