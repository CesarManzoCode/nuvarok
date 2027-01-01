//! Todo lo que un atajo, un botón, una sesión o un programa pueden pedir.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use dibujo::rejilla::Que;
use entorno::terminal::{Entrada, Tecla, tecla};
use entorno::ventanas::cambio;

use super::Terminal;
use super::acomodos::{Direccion, Nodo};
use super::modal::{Linea, Modal};
use super::panel::{Clase, Corre, Seleccion};

/// Los nombres, para la paleta.
pub const ACCIONES: &[&str] = &[
    "copiar", "copiar_o_interrumpir", "copiar_y_limpiar_o_interrumpir", "copiar_o_pasar", "copiar_ansi", "copiar_salida",
    "copiar_seleccion_o_salida", "quitar_seleccion", "pegar", "pegar_seleccion", "pasar_seleccion", "renglon_arriba",
    "renglon_abajo", "pagina_arriba", "pagina_abajo", "principio", "final", "orden_anterior", "orden_siguiente",
    "orden_al_fondo", "orden_arriba", "ver_historial", "ver_salida", "ver_primera_salida", "ver_ultima_no_vacia",
    "ver_salida_visitada", "buscar", "ventana_nueva", "ventana_nueva aqui", "cerrar_ventana", "cerrar_ventana_confirmando",
    "cerrar_otras_ventanas", "siguiente_ventana", "anterior_ventana", "ventana_vecina izquierda", "ventana_vecina derecha",
    "ventana_vecina arriba", "ventana_vecina abajo", "mover_ventana izquierda", "mover_ventana derecha", "mover_ventana arriba",
    "mover_ventana abajo", "ventana_adelante", "ventana_atras", "ventana_arriba", "intercambiar_con", "elegir_ventana",
    "redimensionar_interactivo", "restablecer_tamanos", "titulo_ventana", "separar_ventana", "ver_titulos", "pestana_nueva",
    "pestana_nueva aqui", "cerrar_pestana", "cerrar_otras_pestanas", "pestana_siguiente", "pestana_anterior",
    "mover_pestana_adelante", "mover_pestana_atras", "elegir_pestana", "titulo_pestana", "ventana_sistema_nueva", "cerrar_todo",
    "pantalla_completa", "minimizar", "salir", "acomodo_siguiente", "acomodo_ultimo", "acomodo_accion mas_completas",
    "acomodo_accion menos_completas", "acomodo_accion espejo", "acomodo_accion girar", "acomodo_accion igualar",
    "acomodo_accion maximizar horizontal", "acomodo_accion maximizar vertical", "letra_tamano +1", "letra_tamano -1",
    "letra_tamano 0", "opacidad +5", "opacidad -5", "opacidad fabrica", "limpiar reset", "limpiar pantalla", "limpiar historial",
    "limpiar hasta_cursor", "limpiar ultima_orden", "quitar_marca", "ir_marca anterior", "ir_marca siguiente", "elegir_enlace",
    "pistas ruta", "pistas renglon", "pistas palabra", "pistas hash", "pistas numero", "unicode", "editar_configuracion",
    "recargar_configuracion", "ver_configuracion", "salir_modo", "sesion_guardar", "sesion_ir", "cerrar_sesion",
    "paleta_ordenes", "limpiar_campanas",
];

/// `"texto"`, con `\n`, `\t`, `\e` y `\xNN`.
fn escapado(t: &str) -> String {
    let mut s = String::new();
    let mut c = t.chars();
    while let Some(x) = c.next() {
        if x != '\\' {
            s.push(x);
            continue;
        }
        match c.next() {
            Some('n') => s.push('\r'),
            Some('t') => s.push('\t'),
            Some('e') => s.push('\x1b'),
            Some('x') => {
                let h: String = c.by_ref().take(2).collect();
                if let Ok(n) = u8::from_str_radix(&h, 16) {
                    s.push(n as char);
                }
            }
            Some(o) => s.push(o),
            None => s.push('\\'),
        }
    }
    s
}

/// La tecla que manda `enviar_tecla ctrl+c`.
fn tecla_de(t: &str) -> Option<Tecla> {
    let mut v = Tecla { codigo: 0, caracter: None, ctrl: false, alt: false, mayus: false, superior: false, presionada: true };
    for p in t.split('+') {
        match p {
            "ctrl" => v.ctrl = true,
            "alt" => v.alt = true,
            "mayus" => v.mayus = true,
            "super" => v.superior = true,
            "enter" => v.codigo = tecla::ENTRAR,
            "escape" => v.codigo = tecla::ESCAPE,
            "tab" => v.codigo = tecla::TABULADOR,
            "retroceso" => v.codigo = tecla::RETROCESO,
            "suprimir" => v.codigo = tecla::SUPRIMIR,
            "inicio" => v.codigo = tecla::INICIO,
            "fin" => v.codigo = tecla::FIN,
            "repag" => v.codigo = tecla::RE_PAG,
            "avpag" => v.codigo = tecla::AV_PAG,
            "arriba" => v.codigo = tecla::ARRIBA,
            "abajo" => v.codigo = tecla::ABAJO,
            "izquierda" => v.codigo = tecla::IZQUIERDA,
            "derecha" => v.codigo = tecla::DERECHA,
            "espacio" => v.caracter = Some(' '),
            x => {
                let mut c = x.chars();
                v.caracter = c.next().filter(|_| c.next().is_none());
                v.caracter?;
            }
        }
    }
    Some(v)
}

impl Terminal<'_> {
    pub(super) fn ejecutar(&mut self, accion: &str) {
        let id = self.activo();
        self.ejecutar_en(id, accion);
    }

    /// `a ;; b` hace las dos.
    pub(super) fn ejecutar_en(&mut self, id: u32, accion: &str) {
        for una in accion.split(";;").take(32) {
            let una = String::from(self.atajos.desplegar(una.trim()));
            for parte in una.split(";;").take(32) {
                self.una(id, parte.trim());
            }
        }
    }

    fn copiar_texto(&mut self, id: u32, s: &str) {
        if let Err(f) = self.app.esc.copiar(s)
            && let Some(i) = self.indice(id)
        {
            self.paneles[i].decir(&format!("no se pudo copiar: {}", f));
        }
    }

    /// Pega, preguntando antes si así se pidió.
    pub(super) fn pegar(&mut self, id: u32, texto: &str, preguntado: bool) {
        let Some(i) = self.indice(id) else { return };
        let p = &mut self.paneles[i];
        let cuando = &p.op.raton.pegar_confirmar;
        let dudoso = cuando.iter().any(|c| match c.as_str() {
            "control" => texto.chars().any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t')),
            "saltos" => texto.trim_end_matches('\n').contains('\n'),
            "grande" => texto.len() > 16 * 1024,
            _ => false,
        });
        if dudoso && !preguntado {
            let pregunta = format!("¿Pegar {} bytes en {} líneas?", texto.len(), texto.lines().count());
            self.modal = Some(Modal::Pegar { pregunta, panel: id, texto: String::from(texto) });
            return self.toda_de_nuevo();
        }
        p.al_final();
        let una_direccion = !texto.contains(char::is_whitespace) && texto.contains("://") && !texto.contains('\'');
        let citado;
        let texto = if p.op.raton.pegar_citar_urls && una_direccion {
            citado = format!("'{}'", texto);
            &citado
        } else {
            texto
        };
        let v = p.rejilla.pegado(texto);
        p.mandar_todas(v);
        self.sucia = true;
    }

    fn una(&mut self, id: u32, accion: &str) {
        let (nombre, resto) = accion.split_once(' ').unwrap_or((accion, ""));
        let resto = resto.trim();
        let primero = resto.split(' ').next().unwrap_or("");
        let Some(i) = self.indice(id) else { return };
        let perfil = self.paneles[i].perfil.clone();
        let filas = self.paneles[i].filas as i32;
        self.sucia = true;
        match nombre {
            "copiar" => {
                match self.paneles[i].texto_elegido() {
                    Some(s) => self.copiar_texto(id, &s),
                    None => self.avisar("Terminal", "No hay nada elegido para copiar."),
                }
            }
            "copiar_o_interrumpir" | "copiar_y_limpiar_o_interrumpir" => match self.paneles[i].texto_elegido() {
                Some(s) => {
                    self.copiar_texto(id, &s);
                    if nombre.starts_with("copiar_y") {
                        self.paneles[i].seleccion = None;
                    }
                }
                None => self.una(id, "enviar_tecla ctrl+c"),
            },
            "copiar_o_pasar" => match self.paneles[i].texto_elegido() {
                Some(s) => self.copiar_texto(id, &s),
                None => self.una(id, "enviar_tecla ctrl+mayus+c"),
            },
            "copiar_ansi" => {
                if let Some(s) = self.paneles[i].texto_de_seleccion(true) {
                    self.copiar_texto(id, &s);
                }
            }
            "copiar_salida" | "copiar_seleccion_o_salida" => {
                let p = &self.paneles[i];
                let elegido = if nombre == "copiar_seleccion_o_salida" { p.texto_elegido() } else { None };
                let s = elegido.or_else(|| p.rejilla.ultima_salida(false).map(|(a, b)| p.rejilla.texto_de(a, b)));
                if let Some(s) = s {
                    self.copiar_texto(id, &s);
                }
            }
            "quitar_seleccion" => self.paneles[i].seleccion = None,
            "pegar" if !resto.is_empty() => self.pegar(id, &escapado(resto), true),
            "pegar" => match self.app.esc.pegar() {
                Ok(s) => self.pegar(id, &s, false),
                Err(f) => self.paneles[i].decir(&format!("no se pudo pegar: {}", f)),
            },
            "pegar_seleccion" | "pegar_de" => {
                let cual = if nombre == "pegar_de" { resto } else { "seleccion" };
                if let Some(s) = self.bufs.iter().find(|b| b.0 == cual).map(|b| b.1.clone()) {
                    self.pegar(id, &s, false);
                }
            }
            "copiar_a" => {
                if let Some(s) = self.paneles[i].texto_elegido()
                    && self.bufs.len() < 64
                {
                    self.bufs.retain(|b| b.0 != resto);
                    self.bufs.push((String::from(resto), s));
                }
            }
            "pasar_seleccion" => {
                if let Some(s) = self.paneles[i].texto_elegido() {
                    self.pegar(id, &s, false);
                }
            }
            "renglon_arriba" => self.desplazar(i, 1),
            "renglon_abajo" => self.desplazar(i, -1),
            "pagina_arriba" => self.desplazar(i, (filas - 1).max(1)),
            "pagina_abajo" => self.desplazar(i, -(filas - 1).max(1)),
            "principio" => self.desplazar(i, i32::MAX / 2),
            "final" => self.paneles[i].al_final(),
            "orden_anterior" | "orden_siguiente" | "ir_marca" => {
                let p = &mut self.paneles[i];
                let hacia = if nombre == "orden_anterior" || resto == "anterior" { -1 } else { 1 };
                let desde = p.rejilla.linea(0);
                let destino = if nombre == "ir_marca" {
                    // El renglón más cercano con alguna de las marcas.
                    let r = &p.rejilla;
                    let tiene = |l: &u64| p.marcas.iter().any(|m| !r.donde_dice(*l, &m.0, m.1).is_empty());
                    if hacia < 0 { (r.primera_linea()..desde).rev().find(tiene) } else { (desde + 1..r.fin_de_lineas()).find(tiene) }
                } else {
                    p.rejilla.orden_desde(desde, hacia)
                };
                match destino {
                    Some(l) => p.rejilla.ir_a(l),
                    None if hacia > 0 => p.al_final(),
                    None => {}
                }
            }
            "orden_arriba" | "orden_al_fondo" => {
                let p = &mut self.paneles[i];
                if let Some((a, b)) = p.rejilla.ultima_salida(false) {
                    let l = if nombre == "orden_arriba" { a } else { b.saturating_sub(u64::from(p.rejilla.tamano().1)) };
                    p.rejilla.ir_a(l);
                }
            }
            "ver_historial" => {
                let tope = self.paneles[i].op.editor_renglones;
                let s = self.paneles[i].rejilla.todo_el_texto(tope);
                self.en_el_editor(&s);
            }
            "ver_salida" | "ver_primera_salida" | "ver_ultima_no_vacia" | "ver_salida_visitada" => {
                let p = &self.paneles[i];
                let r = &p.rejilla;
                let cual = match nombre {
                    "ver_primera_salida" => r.primera_salida_a_la_vista(),
                    "ver_salida_visitada" => r.salida_en(r.linea(0)),
                    _ => r.ultima_salida(nombre == "ver_ultima_no_vacia"),
                };
                if let Some(s) = cual.map(|(a, b)| r.texto_de(a, b)) {
                    self.en_el_editor(&s);
                }
            }
            "buscar" => self.pedir_linea(Linea::Buscar, "Buscar", ""),
            "ventana_nueva" => {
                let directorio = if primero == "aqui" { String::from(self.paneles[i].rejilla.directorio()) } else { String::new() };
                let eje = self.paneles[i].op.divisiones.eje.clone();
                self.dividir(&perfil, Vec::new(), &directorio, &eje);
            }
            "cerrar_ventana" => self.cerrar_panel(id),
            "cerrar_ventana_confirmando" => self.preguntar("¿Cerrar esta división?", "cerrar_ventana"),
            "cerrar_con_cuidado" => {
                if !self.cerrar_con_cuidado(&[id], "cerrar_ventana") {
                    self.cerrar_panel(id);
                }
            }
            "cerrar_otras_ventanas" => {
                let otras: Vec<u32> = self.pestanas.get(self.actual).map_or_else(Vec::new, |t| t.ids.iter().filter(|x| **x != id).copied().collect());
                otras.into_iter().for_each(|x| self.cerrar_panel(x));
            }
            "siguiente_ventana" => self.rotar(1),
            "anterior_ventana" => self.rotar(-1),
            "ventana" => {
                let n = primero.parse::<usize>().unwrap_or(0);
                if let Some(x) = self.pestanas.get(self.actual).and_then(|t| t.ids.get(n.saturating_sub(1))).copied() {
                    self.activar(x);
                }
            }
            "ventana_vecina" => {
                if let Some(v) = Direccion::de(primero).and_then(|d| self.vecina(d)) {
                    self.activar(v);
                }
            }
            "mover_ventana" => {
                if let Some(v) = Direccion::de(primero).and_then(|d| self.vecina(d)) {
                    self.intercambiar(v);
                }
            }
            "ventana_adelante" | "ventana_atras" | "ventana_arriba" => {
                if let Some(t) = self.pestanas.get(self.actual) {
                    let n = t.ids.len();
                    let k = t.ids.iter().position(|x| *x == t.activo).unwrap_or(0);
                    let otra = match nombre {
                        "ventana_adelante" => t.ids.get((k + 1) % n.max(1)),
                        "ventana_atras" => t.ids.get((k + n.saturating_sub(1)) % n.max(1)),
                        _ => t.ids.first(),
                    };
                    if let Some(o) = otra.copied() {
                        self.intercambiar(o);
                    }
                }
            }
            "intercambiar_con" => self.elegir_ventana(true),
            "elegir_ventana" => self.elegir_ventana(false),
            "redimensionar" => {
                let n = resto.split(' ').nth(1).and_then(|n| n.parse().ok()).unwrap_or(1i32);
                match Direccion::de(primero) {
                    Some(Direccion::Derecha) => self.redimensionar(true, n),
                    Some(Direccion::Izquierda) => self.redimensionar(true, -n),
                    Some(Direccion::Abajo) => self.redimensionar(false, n),
                    Some(Direccion::Arriba) => self.redimensionar(false, -n),
                    None => {}
                }
            }
            "redimensionar_interactivo" => {
                self.modal = Some(Modal::Redimensionar);
                self.toda_de_nuevo();
            }
            "restablecer_tamanos" => {
                if let Some(t) = self.pestanas.get_mut(self.actual) {
                    t.pesos.clear();
                    if let Some(a) = &mut t.arbol {
                        a.igualar();
                    }
                    self.medir = true;
                }
                let op = self.op();
                if let Some(t) = self.pestanas.get_mut(self.actual) {
                    (t.sesgo, t.completas) = (op.divisiones.sesgo, op.divisiones.completas);
                }
                self.toda_de_nuevo();
            }
            "titulo_ventana" if !resto.is_empty() => self.paneles[i].nombre = Some(String::from(resto)),
            "titulo_ventana" => {
                let actual = String::from(self.paneles[i].titulo());
                self.pedir_linea(Linea::TituloPanel(id), "Título de la división", &actual);
            }
            "separar_ventana" => self.separar(id),
            "ver_titulos" => {
                // Alterna la franja de título de las divisiones de este perfil.
                let mut op = (*self.paneles[i].op).clone();
                let barra = &mut op.divisiones.barra_titulo;
                *barra = String::from(if barra == "no" { "arriba" } else { "no" });
                op.divisiones.barra_titulo_minimo = 1;
                let op = alloc::rc::Rc::new(op);
                for p in self.paneles.iter_mut().filter(|p| p.perfil == perfil) {
                    p.op = op.clone();
                }
                self.medir = true;
                self.toda_de_nuevo();
            }
            "pestana_nueva" => {
                let mut palabras = resto.split_whitespace();
                let (mut directorio, mut nuevo) = (String::new(), perfil.clone());
                while let Some(p) = palabras.next() {
                    match p {
                        "aqui" => directorio = String::from(self.paneles[i].rejilla.directorio()),
                        "perfil" => nuevo = String::from(palabras.next().unwrap_or("")),
                        _ => {}
                    }
                }
                self.pestana_nueva(&nuevo, Vec::new(), &directorio);
            }
            "lanzar" => {
                // `lanzar PROGRAMA ARGUMENTOS…` en una división nueva.
                let orden = resto.split_whitespace().map(String::from).collect();
                let eje = self.paneles[i].op.divisiones.eje.clone();
                self.dividir(&perfil, orden, "", &eje);
            }
            "cerrar_pestana" | "cerrar_otras_pestanas" => {
                let actual = self.actual;
                let ids: Vec<u32> = self
                    .pestanas
                    .iter()
                    .enumerate()
                    .filter(|(k, _)| (*k == actual) == (nombre == "cerrar_pestana"))
                    .flat_map(|(_, t)| t.ids.iter().copied())
                    .collect();
                if resto == "ya" || !self.cerrar_con_cuidado(&ids, &format!("{} ya", nombre)) {
                    ids.into_iter().for_each(|x| self.cerrar_panel(x));
                }
            }
            "pestana_siguiente" | "pestana_anterior" => {
                let n = self.pestanas.len();
                if n > 0 {
                    let paso = if nombre == "pestana_siguiente" { 1 } else { n - 1 };
                    self.ir_pestana((self.actual + paso) % n);
                }
            }
            "ir_pestana" => {
                if let Ok(n) = primero.parse::<usize>() {
                    self.ir_pestana(n.clamp(1, self.pestanas.len().max(1)) - 1);
                }
            }
            "mover_pestana_adelante" | "mover_pestana_atras" => {
                let n = self.pestanas.len();
                if n > 1 {
                    let paso = if nombre == "mover_pestana_adelante" { 1 } else { n - 1 };
                    let destino = (self.actual + paso) % n;
                    self.pestanas.swap(self.actual, destino);
                    self.actual = destino;
                    self.toda_de_nuevo();
                }
            }
            "elegir_pestana" => self.elegir_pestana(),
            "titulo_pestana" => {
                if let Some(t) = self.pestanas.get_mut(self.actual) {
                    if resto.is_empty() {
                        let actual = t.nombre.clone().unwrap_or_default();
                        self.pedir_linea(Linea::TituloPestana, "Título de la pestaña", &actual);
                    } else {
                        t.nombre = Some(String::from(resto));
                    }
                    self.toda_de_nuevo();
                }
            }
            "ventana_sistema_nueva" => {
                let directorio = if primero == "aqui" { String::from(self.paneles[i].rejilla.directorio()) } else { String::new() };
                self.otra_ventana(&perfil, &directorio);
            }
            "cerrar_todo" | "salir" => self.pedir_salir(),
            "salir_ya" => self.salir = true,
            "pantalla_completa" | "minimizar" => {
                let que = if nombre == "minimizar" {
                    cambio::MINIMIZAR
                } else {
                    self.completa = !self.completa;
                    if self.completa { cambio::COMPLETA } else { cambio::NO_COMPLETA }
                };
                if let Err(f) = self.app.esc.cambiar(self.app.v.id, que) {
                    self.paneles[i].decir(&format!("el escritorio no cambió la ventana: {}", f));
                }
            }
            "acomodo_siguiente" => {
                if let Some(t) = self.pestanas.get(self.actual) {
                    let lista = &self.paneles[i].op.divisiones.acomodos;
                    let k = lista.iter().position(|a| *a == t.acomodo).map_or(0, |k| k + 1);
                    if let Some(a) = lista.get(k % lista.len().max(1)).cloned() {
                        self.poner_acomodo(&a);
                    }
                }
            }
            "ir_acomodo" => self.poner_acomodo(primero),
            "acomodo_ultimo" | "alternar_acomodo" => {
                if let Some(t) = self.pestanas.get(self.actual) {
                    let otro = if nombre == "alternar_acomodo" && t.acomodo != primero { String::from(primero) } else { t.acomodo_antes.clone() };
                    if !otro.is_empty() {
                        self.poner_acomodo(&otro);
                    }
                }
            }
            "acomodo_accion" => self.accion_de_acomodo(resto),
            "letra_tamano" => {
                let n = resto.parse::<i32>().unwrap_or(0).clamp(-256, 256);
                self.aumento = if resto.starts_with(['+', '-']) {
                    (self.aumento + n).clamp(-64, 256)
                } else if n == 0 {
                    0
                } else {
                    let puesto = self.paneles[i].op.letras.tamano;
                    n - if puesto == 0 { 16 } else { puesto }
                };
                self.tipografias.clear();
                self.medir = true;
                self.toda_de_nuevo();
            }
            "opacidad" => {
                let actual = self.opacidad.unwrap_or(self.paneles[i].op.colores.opacidad) as i32;
                let n = resto.parse::<i32>().unwrap_or(0).clamp(-100, 100);
                self.opacidad = match resto {
                    "fabrica" => None,
                    _ if resto.starts_with(['+', '-']) => Some((actual + n).clamp(0, 100) as u32),
                    _ => Some(n.clamp(0, 100) as u32),
                };
                self.toda_de_nuevo();
            }
            "enviar_texto" => {
                let s = escapado(resto);
                let p = &mut self.paneles[i];
                // Linux recibe los bytes tal cual; un programa de Nuvarok, teclas.
                if matches!(p.corre, Some(Corre::Linux(_))) {
                    p.mandar(Entrada::Respuesta(s));
                } else {
                    let v = p.rejilla.pegado(&s);
                    p.mandar_todas(v);
                }
            }
            "enviar_tecla" => {
                if let Some(t) = tecla_de(resto) {
                    let p = &mut self.paneles[i];
                    if let Some(e) = p.rejilla.tecla(t) {
                        p.mandar(e);
                    }
                }
            }
            "limpiar" => {
                let p = &mut self.paneles[i];
                match primero {
                    "reset" => p.rejilla.escribir("\x1bc"),
                    "pantalla" => p.rejilla.escribir("\x1b[H\x1b[2J"),
                    "historial" => p.rejilla.olvidar_historial(),
                    "hasta_cursor" => p.rejilla.limpiar_hasta_el_cursor(true),
                    "ultima_orden" => {
                        if p.rejilla.orden_desde(p.rejilla.fin_de_lineas(), -1).is_some() {
                            p.rejilla.limpiar_hasta_el_cursor(false);
                        }
                    }
                    _ => {}
                }
                p.seleccion = None;
                p.vistos.clear();
            }
            "marcar" | "marcar_sin_mayusculas" if !resto.is_empty() => {
                let p = &mut self.paneles[i];
                if p.marcas.len() < 16 {
                    let color = p.marcas.len() % 3;
                    p.marcas.push((String::from(resto), nombre == "marcar_sin_mayusculas", color));
                    p.vistos.clear();
                }
            }
            "marcar" => self.pedir_linea(Linea::Marcar, "Marcar", ""),
            "quitar_marca" => {
                self.paneles[i].marcas.clear();
                self.paneles[i].vistos.clear();
            }
            "abrir_enlace" => {
                if !resto.is_empty() {
                    self.abrir_enlace(id, resto);
                }
            }
            "elegir_enlace" => self.pistas(id, Que::Enlace, "abrir"),
            "pistas" => {
                let que = match primero {
                    "ruta" => Que::Ruta,
                    "renglon" => Que::Renglon,
                    "palabra" => Que::Palabra,
                    "hash" => Que::Suma,
                    "numero" => Que::Lugar,
                    _ => Que::Enlace,
                };
                let hacer = resto.split(' ').nth(1).unwrap_or(if que == Que::Enlace { "abrir" } else { "pegar" });
                self.pistas(id, que, hacer);
            }
            "unicode" => self.pedir_linea(Linea::Unicode, "Código Unicode en hexadecimal", ""),
            "editar_configuracion" => self.editar_configuracion(),
            "recargar_configuracion" => self.recargar(),
            "ver_configuracion" => {
                let s: String = self.pares.iter().filter(|p| p.0.starts_with("terminal")).map(|p| format!("{} = {}\n", p.0, p.1)).collect();
                self.en_el_editor(&s);
            }
            "modo" => self.atajos.modo = String::from(primero),
            "salir_modo" => self.atajos.modo.clear(),
            "colores" => {
                // `colores frente=#rrggbb fondo=#rrggbb color1=#rrggbb`.
                let mut s = String::new();
                for (k, v) in resto.split_whitespace().filter_map(|p| p.split_once('=')) {
                    let osc = match k {
                        "frente" => String::from("10"),
                        "fondo" => String::from("11"),
                        "cursor" => String::from("12"),
                        _ => match k.strip_prefix("color").and_then(|n| n.parse::<u8>().ok()) {
                            Some(n) => format!("4;{}", n),
                            None => continue,
                        },
                    };
                    s.push_str(&format!("\x1b]{};{}\x07", osc, v));
                }
                self.paneles[i].rejilla.escribir(&s);
            }
            "sesion_guardar" => self.sesion_guardar(resto),
            "sesion_ir" => {
                if resto.is_empty() {
                    self.pedir_linea(Linea::Sesion, "Archivo de la sesión", "");
                } else {
                    self.abrir_sesion(resto);
                }
            }
            "cerrar_sesion" => self.pedir_salir(),
            "paleta_ordenes" => {
                self.modal = Some(Modal::Paleta { filtro: String::new(), elegida: 0 });
                self.toda_de_nuevo();
            }
            "limpiar_campanas" => {
                for p in &mut self.paneles {
                    (p.campana, p.actividad) = (false, false);
                }
                self.toda_de_nuevo();
            }
            "elegir_salida" => {
                let p = &mut self.paneles[i];
                if let Some((a, b)) = p.rejilla.ultima_salida(false) {
                    let fin = (b.saturating_sub(1), p.columnas - 1);
                    p.seleccion = Some(Seleccion { clase: Clase::Normal, ancla: ((a, 0), (a, 0)), punto: fin });
                }
            }
            "descartar" | "nada" => {}
            _ => self.paneles[i].decir(&format!("no hay una acción «{}»", accion)),
        }
    }

    fn accion_de_acomodo(&mut self, resto: &str) {
        let op = self.op();
        let mut palabras = resto.split_whitespace();
        let (que, argumento) = (palabras.next().unwrap_or(""), palabras.next().unwrap_or(""));
        let Some(t) = self.pestanas.get_mut(self.actual) else { return };
        let id = t.activo;
        match que {
            "mas_completas" => t.completas = (t.completas + 1).min(32),
            "menos_completas" => t.completas = t.completas.saturating_sub(1).max(1),
            "espejo" => {
                t.espejo = match argumento {
                    "si" => true,
                    "no" => false,
                    _ => !t.espejo,
                }
            }
            "sesgo" => {
                // Con varios, se recorren; con uno, alterna con 50.
                let lista: Vec<i32> = resto.split_whitespace().skip(1).filter_map(|x| x.parse().ok()).collect();
                if let [uno] = lista[..] {
                    t.sesgo = if t.sesgo == uno { 50 } else { uno };
                } else if !lista.is_empty() {
                    let k = lista.iter().position(|x| *x == t.sesgo).map_or(0, |k| k + 1);
                    t.sesgo = lista[k % lista.len()];
                } else {
                    t.sesgo = op.divisiones.sesgo;
                }
                t.sesgo = t.sesgo.clamp(10, 90);
            }
            "girar" => {
                if let Some(a) = &mut t.arbol {
                    a.girar(id, argumento != "180", matches!(argumento, "180" | "270"));
                }
            }
            "mover_a_orilla" => {
                if let (Some(d), Some(a)) = (Direccion::de(argumento), t.arbol.take()) {
                    let primera = matches!(d, Direccion::Izquierda | Direccion::Arriba);
                    t.arbol = Some(match a.sin(id) {
                        Some(resto) => {
                            let (a, b) = if primera { (Nodo::Hoja(id), resto) } else { (resto, Nodo::Hoja(id)) };
                            let lado = matches!(d, Direccion::Izquierda | Direccion::Derecha);
                            Nodo::Corte { lado, parte: 500, a: alloc::boxed::Box::new(a), b: alloc::boxed::Box::new(b) }
                        }
                        None => Nodo::Hoja(id),
                    });
                }
            }
            "maximizar" => {
                // Otra vez lo deshace.
                let lado = argumento != "vertical";
                t.pesos.retain(|p| p.0 != id);
                if t.maximizada == Some(lado) {
                    t.maximizada = None;
                    if let Some(a) = &mut t.arbol {
                        a.igualar();
                    }
                } else {
                    t.maximizada = Some(lado);
                    t.pesos.push((id, 1000));
                    if let Some(a) = &mut t.arbol {
                        for _ in 0..8 {
                            a.estirar(id, lado, 950);
                        }
                    }
                }
            }
            "igualar" => {
                t.pesos.clear();
                if let Some(a) = &mut t.arbol {
                    a.igualar();
                }
            }
            _ => return,
        }
        self.medir = true;
        self.toda_de_nuevo();
    }
}
