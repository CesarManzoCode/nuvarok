//! `editar`: pantalla completa con las secuencias de `entorno::terminal`.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use comun::archivos::ErrorArchivos;
use entorno::Tecla;
use entorno::terminal::tecla;
use interprete::documento::Documento;

use crate::shell::Shell;

/// Columnas de un tabulador.
const SANGRIA: usize = 4;
const AYUDA: &str = "^S guardar  ^Q salir  ^F buscar  ^G siguiente  ^L renglón  ^K cortar  ^U pegar";

/// Columna en la pantalla del carácter `n` del renglón.
fn visual(r: &[char], n: usize) -> usize {
    r.iter().take(n).fold(0, |v, &c| if c == '\t' { v + SANGRIA - v % SANGRIA } else { v + 1 })
}

fn a_la_vista(r: &[char]) -> Vec<char> {
    let mut v = Vec::new();
    for &c in r {
        match c {
            '\t' => (0..SANGRIA - v.len() % SANGRIA).for_each(|_| v.push(' ')),
            c if c.is_control() => v.push('·'),
            c => v.push(c),
        }
    }
    v
}

struct Vista {
    arriba: usize,
    izquierda: usize,
    /// Lo pintado, para mandar solo los renglones que cambian.
    pintado: Vec<String>,
    mensaje: String,
}

impl Shell {
    /// `true` si se guardó algo.
    pub fn editar(&mut self, ruta: &str) -> Result<bool, String> {
        if self.consola.terminal.is_none() {
            return Err(String::from("hace falta una terminal"));
        }
        let fs = self.fs();
        let (mut doc, permisos, nuevo) = match fs.leer_todo(ruta) {
            Ok(datos) => {
                let t = String::from_utf8(datos)
                    .map_err(|e| format!("{}: no es texto (byte {}); no se abre para no estropearlo", ruta, e.utf8_error().valid_up_to()))?;
                let p = fs.atributos(ruta).map(|a| a.permisos.bits()).unwrap_or(0o644);
                (Documento::de_texto(&t), p, false)
            }
            Err(e) if e.archivos() == Some(ErrorArchivos::NoExiste) => (Documento::de_texto(""), 0o644, true),
            Err(e) => return Err(format!("{}: {}", ruta, e)),
        };
        let mut v = Vista { arriba: 0, izquierda: 0, pintado: Vec::new(), mensaje: String::from(if nuevo { "archivo nuevo" } else { "" }) };
        let mut guardado = false;
        let mut busqueda = String::new();
        let mut portapapeles: Vec<Vec<char>> = Vec::new();
        let mut cortando = false;
        self.consola.escribir("\x1b[2J");
        loop {
            self.pintar_editor(ruta, &doc, &mut v);
            let t = self.consola.tecla()?;
            v.mensaje.clear();
            let seguia = core::mem::replace(&mut cortando, t.es_ctrl('k'));
            let alto = self.consola.tamano().1.saturating_sub(2).max(1);
            let (fila, columna) = (doc.fila, doc.columna);
            if t.es_ctrl('s') || t.es_ctrl('o') {
                guardado |= self.guardar_documento(ruta, &mut doc, permisos, &mut v.mensaje);
            } else if t.es_ctrl('q') || t.es_ctrl('x') {
                if !doc.cambiado {
                    break;
                }
                match self.pedir_en_barra("Hay cambios sin guardar. ¿Guardar? (s/n, Esc sigue): ", true)?.as_deref() {
                    Some("s") => {
                        if self.guardar_documento(ruta, &mut doc, permisos, &mut v.mensaje) {
                            guardado = true;
                            break;
                        }
                    }
                    Some("n") => break,
                    _ => {}
                }
                v.pintado.clear();
            } else if t.es_ctrl('f') || t.es_ctrl('g') {
                if t.es_ctrl('f') || busqueda.is_empty() {
                    if let Some(q) = self.pedir_en_barra("Buscar: ", false)? {
                        busqueda = q;
                    }
                    v.pintado.clear();
                }
                if !busqueda.is_empty() && !doc.buscar(&busqueda) {
                    v.mensaje = format!("no está: {}", busqueda);
                }
            } else if t.es_ctrl('l') {
                if let Some(n) = self.pedir_en_barra("Ir al renglón: ", false)? {
                    match n.parse::<usize>() {
                        Ok(n) => doc.ir(n.saturating_sub(1), 0),
                        Err(_) => v.mensaje = format!("«{}» no es un número de renglón", n),
                    }
                }
                v.pintado.clear();
            } else if t.es_ctrl('k') {
                if !seguia {
                    portapapeles.clear();
                }
                portapapeles.push(doc.cortar());
            } else if t.es_ctrl('u') {
                portapapeles.iter().for_each(|r| doc.pegar(r));
            } else if t.es_ctrl('c') {
                v.mensaje = String::from("para salir: ctrl+q");
            } else if t.es_entrar() {
                doc.entrar();
            } else {
                match t.codigo {
                    tecla::RETROCESO => doc.borrar_atras(),
                    tecla::SUPRIMIR => doc.borrar_adelante(),
                    tecla::IZQUIERDA => doc.izquierda(),
                    tecla::DERECHA => doc.derecha(),
                    tecla::ARRIBA => doc.ir(fila.saturating_sub(1), columna),
                    tecla::ABAJO => doc.ir(fila + 1, columna),
                    tecla::RE_PAG => doc.ir(fila.saturating_sub(alto), columna),
                    tecla::AV_PAG => doc.ir(fila + alto, columna),
                    tecla::INICIO => doc.ir(if t.ctrl { 0 } else { fila }, 0),
                    tecla::FIN => doc.ir(if t.ctrl { usize::MAX } else { fila }, usize::MAX),
                    tecla::TABULADOR => doc.insertar('\t'),
                    _ => {
                        if let Tecla { caracter: Some(c), ctrl: false, alt: false, .. } = t
                            && !c.is_control()
                        {
                            doc.insertar(c);
                        }
                    }
                }
            }
        }
        self.consola.escribir("\x1b[0m\x1b[2J\x1b[?25h");
        Ok(guardado)
    }

    fn guardar_documento(&mut self, ruta: &str, doc: &mut Documento, permisos: u16, mensaje: &mut String) -> bool {
        // El super sudo puede haber vencido mientras se editaba.
        self.refrescar_llave();
        match self.fs().escribir_archivo(ruta, doc.texto().as_bytes(), u32::from(permisos)) {
            Ok(()) => {
                doc.cambiado = false;
                *mensaje = format!("guardado: {} renglones", doc.renglones.len());
                true
            }
            Err(e) => {
                *mensaje = format!("NO se guardó: {}", e);
                false
            }
        }
    }

    /// Una respuesta en el último renglón. `None` con Esc o ctrl+C. Con `una`,
    /// basta una tecla.
    fn pedir_en_barra(&mut self, pregunta: &str, una: bool) -> Result<Option<String>, String> {
        let mut r = String::new();
        loop {
            let filas = self.consola.tamano().1;
            self.consola.escribir(&format!("\x1b[{};1H\x1b[7m{}\x1b[0m{}\x1b[K", filas, pregunta, r));
            let t = self.consola.tecla()?;
            if t.es_entrar() {
                return Ok(Some(r));
            } else if t.codigo == tecla::ESCAPE || t.es_ctrl('c') {
                return Ok(None);
            } else if t.codigo == tecla::RETROCESO {
                r.pop();
            } else if let Some(c) = t.caracter
                && !c.is_control()
                && !t.ctrl
                && !t.alt
            {
                r.push(c);
                if una {
                    return Ok(Some(r.to_lowercase()));
                }
            }
        }
    }

    fn pintar_editor(&mut self, ruta: &str, doc: &Documento, v: &mut Vista) {
        let (columnas, filas) = self.consola.tamano();
        let alto = filas.saturating_sub(2).max(1);
        let margen = format!("{}", doc.renglones.len()).len().max(3) + 1;
        let ancho = columnas.saturating_sub(margen + 1).max(1);
        v.arriba = v.arriba.min(doc.fila).max((doc.fila + 1).saturating_sub(alto));
        let columna = visual(&doc.renglones[doc.fila], doc.columna);
        v.izquierda = v.izquierda.min(columna).max((columna + 1).saturating_sub(ancho));

        let cortar = |s: &str| -> String { s.chars().take(columnas.saturating_sub(1)).collect() };
        let mut cuadro = Vec::with_capacity(filas);
        let marca = if doc.cambiado { " (sin guardar)" } else { "" };
        let titulo = cortar(&format!(" {}{}   renglón {}, columna {}", ruta, marca, doc.fila + 1, doc.columna + 1));
        cuadro.push(format!("\x1b[7m{}\x1b[0m", titulo));
        for i in v.arriba..v.arriba + alto {
            cuadro.push(match doc.renglones.get(i) {
                Some(r) => {
                    let texto: String = a_la_vista(r).into_iter().skip(v.izquierda).take(ancho).collect();
                    format!("\x1b[90m{:>w$} \x1b[0m{}", i + 1, texto, w = margen - 1)
                }
                None => String::new(),
            });
        }
        // Un mensaje largo ocupa los renglones de abajo: no se recorta.
        let mensaje: Vec<char> = if v.mensaje.is_empty() { AYUDA.chars().take(columnas.saturating_sub(1)).collect() } else { v.mensaje.chars().map(|c| if c.is_control() { ' ' } else { c }).collect() };
        let pie: Vec<String> = mensaje.chunks(columnas.saturating_sub(1).max(1)).map(|c| c.iter().collect()).collect();
        let desde = filas.saturating_sub(pie.len().max(1));
        for (i, linea) in pie.iter().enumerate() {
            let donde = desde + i;
            let linea = format!("\x1b[90m{}\x1b[0m", linea);
            if donde < cuadro.len() {
                cuadro[donde] = linea;
            } else {
                cuadro.push(linea);
            }
        }

        let mut s = String::from("\x1b[?25l");
        for (i, linea) in cuadro.iter().enumerate() {
            if v.pintado.get(i) != Some(linea) {
                s.push_str(&format!("\x1b[{};1H{}\x1b[K", i + 1, linea));
            }
        }
        v.pintado = cuadro;
        s.push_str(&format!("\x1b[{};{}H\x1b[?25h", doc.fila - v.arriba + 2, margen + columna - v.izquierda + 1));
        self.consola.escribir(&s);
    }
}
