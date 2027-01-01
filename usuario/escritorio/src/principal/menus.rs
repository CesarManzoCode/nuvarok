//! Los paneles en el bucle: el lanzador y el menú de salida, los avisos y su
//! centro, el indicador, las candidatas, y el ratón y las teclas sobre ellos.

use alloc::rc::Rc;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use aspecto::arbol::Nodo;
use biblioteca as nv;
use dibujo::Rect;
use entorno::ajustes::Ajustes;
use entorno::codec::{Escritor, Lector};
use entorno::llamar::R;
use entorno::servidor::{Contestacion, Servidor, canal_adjunto};
use entorno::terminal::{Tecla, tecla};
use entorno::ventanas::{NOMBRE_APLICACIONES, NOMBRE_ARCHIVO};
use nv::canal::ManijaRecibida;
use nv::tiempo::FechaHora;
use usb::{boton, estado_tecla};

use crate::atajos::{Accion, combinacion};
use crate::avisos::{self, BOTONES, CUERPO_DEL_AVISO, Nuevo};
use crate::bloqueo;
use crate::capas::Nivel;
use crate::inactividad::Inactividad;
use crate::indicador::{self, Indicacion};
use crate::lamina::{self, IDS, Lamina, Puesta};
use crate::lanzador::{self, Entrada, Extra, GolpeMenu, Interno, Menu};
use crate::salida;
use crate::widgets::{Widgets, Zona};

use super::ordenes::Dueno;
use super::widgets::WidgetPuesto;
use super::{CualMenu, Escritorio, Gesto, SIN_APLICACIONES, SucesoDeCapa, ahora};

/// Las capas fijas de los paneles; las demás se cuentan a partir de su base.
const CAPA_MENU: u64 = IDS + 1;
const CAPA_OCULTOS: u64 = 2;
const CAPA_CENTRO: u64 = 3;
const CAPA_INDICADOR: u64 = 4;
const CAPA_CANDIDATAS: u64 = 5;
const CAPA_AVISOS: u64 = 1000;

/// Claves del centro de avisos; las de las partes de los widgets van debajo.
const VACIAR: u64 = 600;
const NO_MOLESTAR: u64 = 601;
const GUARDADO: u64 = 1 << 32;

const USOS: &str = "/.local/state/nuvarok/lanzador-usos";
const LINEAS_DE_USO: usize = 500;
/// Archivos que se listan de una carpeta y elementos de una lista propia.
const ARCHIVOS: usize = 2000;

const DE_SIEMPRE: [(&str, &str); 12] = [
    ("Terminal", "terminal"),
    ("Archivos", "archivos"),
    ("Editor", "editor"),
    ("Monitor del sistema", "monitor"),
    ("Redes Wi-Fi", "wifi"),
    ("Datos móviles", "modem"),
    ("Cámara y TV", "camara"),
    ("Pantallas", "pantallas"),
    ("Impresoras y escáneres", "impresoras"),
    ("Bluetooth", "bluetooth"),
    ("Huellas", "huellas"),
    ("Discos en RAID", "raid"),
];

pub(super) struct Paneles {
    /// La configuración con lo de fábrica de los paneles encima.
    pub(super) a: Ajustes,
    casa: Option<String>,
    persona: String,
    disco: Option<archivos_cliente::Cliente>,
    /// Cuántas veces se ha elegido cada cosa y qué órdenes se han corrido.
    usos: Option<BTreeMap<String, u32>>,
    /// El modo pedido para la próxima vez, el puesto y la carpeta que se ve.
    pedido: Option<String>,
    modo: String,
    carpeta: String,
    /// Lo que dio la orden de la lista propia puesta.
    lineas: Vec<String>,
    menu_puesto: bool,
    /// Las acciones que piden las reglas de avisos, por correr.
    de_reglas: Vec<String>,
    /// Órdenes de listas y variables, por lanzar en la vuelta.
    pub(super) por_pedir: Vec<(Dueno, String, bool)>,
    laminas_avisos: Vec<(u32, Lamina)>,
    ocultos: Lamina,
    /// Por dónde se dice qué acción se eligió de cada aviso.
    canales: Vec<(u32, nv::Canal)>,
    centro: Option<Lamina>,
    pub(super) zonas_centro: Vec<Zona>,
    desde_centro: usize,
    centro_sucio: bool,
    indicacion: Option<(Indicacion, u64)>,
    osd: Lamina,
    /// Lo último que se vio de lo que se indica.
    conocido: Option<[String; 4]>,
    teclas_fijas: Option<(bool, bool)>,
    candidatas: Lamina,
    panel: Option<(String, Vec<String>, usize)>,
    pub(super) pantallas_bloqueo: Vec<bloqueo::Pantalla>,
    pub(super) partes_bloqueo: Vec<String>,
    pub(super) estado_bloqueo: bloqueo::Estado,
    /// Lo último pintado y el segundo en que fue.
    pub(super) bloqueo_pintado: Option<(bloqueo::Estado, i64)>,
    pub(super) capas_bloqueo: usize,
    pub(super) fallo_hasta: Option<u64>,
    pub(super) inactividad: Inactividad,
    /// El alfa del negro puesto por inactividad.
    pub(super) velo: Option<u32>,
    pub(super) capas_velo: usize,
    pub(super) widgets: Widgets,
    pub(super) laminas_widgets: Vec<WidgetPuesto>,
    pub(super) widgets_sucios: bool,
    pub(super) segundo: i64,
    /// El deslizador que se arrastra y su último valor.
    pub(super) tomando: Option<(u64, u64, i32)>,
    /// La ventana que tenía el foco al pulsar un campo.
    foco_del_campo: Option<u32>,
    sobre: Option<u64>,
}

impl Paneles {
    pub(super) fn persona(&self) -> &str {
        &self.persona
    }

    pub(super) fn centro_abierto(&self) -> bool {
        self.centro.is_some()
    }

    /// Lo de dentro del centro cambia con el reloj y las variables.
    pub(super) fn refrescar_centro(&mut self) {
        self.centro_sucio |= self.centro.is_some();
    }

    pub(super) fn enfocar_campo(&mut self, campo: &str, foco: Option<u32>) {
        self.widgets.enfocado = Some(String::from(campo));
        (self.foco_del_campo, self.widgets_sucios) = (foco, true);
    }

    /// Lo de volver de la inactividad se corre en la vuelta.
    pub(super) fn al_volver(&mut self, accion: String) {
        if self.de_reglas.len() < 16 {
            self.de_reglas.push(accion);
        }
    }
}

impl Default for Paneles {
    fn default() -> Paneles {
        Paneles {
            a: Ajustes::default(),
            casa: None,
            persona: String::new(),
            disco: None,
            usos: None,
            pedido: None,
            modo: String::new(),
            carpeta: String::new(),
            lineas: Vec::new(),
            menu_puesto: false,
            de_reglas: Vec::new(),
            por_pedir: Vec::new(),
            laminas_avisos: Vec::new(),
            ocultos: Lamina::nueva(CAPA_OCULTOS),
            canales: Vec::new(),
            centro: None,
            zonas_centro: Vec::new(),
            desde_centro: 0,
            centro_sucio: false,
            indicacion: None,
            osd: Lamina::nueva(CAPA_INDICADOR),
            conocido: None,
            teclas_fijas: None,
            candidatas: Lamina::nueva(CAPA_CANDIDATAS),
            panel: None,
            pantallas_bloqueo: Vec::new(),
            partes_bloqueo: Vec::new(),
            estado_bloqueo: bloqueo::Estado::default(),
            bloqueo_pintado: None,
            capas_bloqueo: 0,
            fallo_hasta: None,
            inactividad: Inactividad::default(),
            velo: None,
            capas_velo: 0,
            widgets: Widgets::default(),
            laminas_widgets: Vec::new(),
            widgets_sucios: false,
            segundo: 0,
            tomando: None,
            foco_del_campo: None,
            sobre: None,
        }
    }
}

/// Una acción del escritorio escrita.
fn igual(c: &crate::atajos::Combinacion, t: &Tecla) -> bool {
    (c.con, c.codigo, c.ctrl, c.alt, c.mayus, c.superior) == (0, t.codigo, t.ctrl, t.alt, t.mayus, t.superior)
}

impl Escritorio {
    /// La escala en centésimas.
    pub(super) fn escala_de_paneles(&self) -> i32 {
        self.estilo.escala_c
    }

    /// La hora de la máquina en la zona de la persona.
    pub(super) fn ahora_local(&self, pared_ns: i64) -> FechaHora {
        FechaHora::desde_ns(pared_ns + i64::from(self.estilo.zona) * 60_000_000_000)
    }

    pub(super) fn casa(&mut self) -> String {
        if let Some(c) = &self.paneles.casa {
            return c.clone();
        }
        let (persona, casa) = self
            .sesion
            .usuarios
            .manija()
            .duplicar_igual()
            .ok()
            .and_then(|m| {
                let u = usuarios::Cliente::nuevo(nv::Canal::desde_manija(m));
                u.yo().and_then(|y| u.info_usuario(&y.nombre)).map(|i| (i.nombre, i.inicio)).ok()
            })
            .unwrap_or_default();
        self.paneles.persona = persona;
        self.paneles.casa = Some(casa.clone());
        casa
    }

    fn disco(&mut self) -> Option<&archivos_cliente::Cliente> {
        if self.paneles.disco.is_none() {
            let m = self.sesion.archivos.manija().duplicar_igual().ok()?;
            self.paneles.disco = Some(archivos_cliente::Cliente::nuevo(nv::Canal::desde_manija(m)));
        }
        self.paneles.disco.as_ref()
    }

    /// Lo que hay en una carpeta: nombre y si es otra carpeta.
    fn listar(&mut self, ruta: &str) -> Vec<(String, bool)> {
        let Some(d) = self.disco() else { return Vec::new() };
        let Ok(mut entradas) = d.directorio(ruta) else { return Vec::new() };
        entradas.truncate(ARCHIVOS);
        let mut v: Vec<(String, bool)> = entradas
            .iter()
            .map(|e| (e.nombre_texto(), matches!(e.tipo, comun::archivos::TipoNodo::Directorio)))
            .collect();
        v.sort_by(|a, b| (!a.1, &a.0).cmp(&(!b.1, &b.0)));
        v
    }

    /// Rehace lo de fábrica de los paneles tras cambiar la configuración.
    pub(super) fn paneles_vestir(&mut self) {
        let momento = ahora();
        let escala_c = self.escala_de_paneles();
        self.casa();
        self.avisos.configurar(&self.ajustes);
        let mut a = self.ajustes.clone();
        avisos::vestir(&mut a, &self.estilo, escala_c, &self.avisos.config);
        avisos::vestir_reglas(&mut a);
        indicador::vestir(&mut a, &self.estilo, escala_c);
        indicador::vestir_candidatas(&mut a, &self.estilo, escala_c);
        self.vestir_centro(&mut a);
        lanzador::vestir(&mut a, "centro", &self.estilo, escala_c);
        lamina::base(&mut a, "widget", self.estilo.texto());
        lamina::base(&mut a, "parte", self.estilo.texto());
        self.paneles.partes_bloqueo = bloqueo::vestir(&mut a, &mut self.recursos, escala_c);
        lamina::hacer_sitio(&mut a, "avisos", "avisos", "caja", &mut self.recursos, escala_c);
        lamina::hacer_sitio(&mut a, "indicador", "indicador", "ventana", &mut self.recursos, escala_c);
        lamina::hacer_sitio(&mut a, "candidatas", "candidatas", "ventana", &mut self.recursos, escala_c);
        lamina::hacer_sitio(&mut a, "centro", "centro", "ventana", &mut self.recursos, escala_c);
        self.paneles.widgets.configurar(&a);
        for w in &self.paneles.widgets.lista {
            lamina::hacer_sitio(&mut a, &format!("widget_{}", w.nombre), "widget", &w.nombre, &mut self.recursos, escala_c);
        }
        self.paneles.a = a;
        self.paneles.inactividad.configurar(&self.ajustes, momento);
        self.paneles.bloqueo_pintado = None;
        (self.paneles.widgets_sucios, self.paneles.centro_sucio, self.avisos.sucio) = (true, true, true);
        self.paneles.panel = None;
        self.indicar_cambios(momento);
    }

    fn vestir_centro(&self, a: &mut Ajustes) {
        let e = self.estilo.escala;
        let escala_c = self.escala_de_paneles();
        let pt = |px: i32| (px * 100 / escala_c.max(1)).to_string();
        let realce = lamina::color(self.estilo.realce());
        let tenue = lamina::color(self.estilo.tenue());
        let radio = pt(self.estilo.radio / 2);
        let mut pon = |objeto: &str, clave: &str, valor: &str| lamina::defecto(a, "centro", objeto, "", clave, valor);
        pon("ventana", "ancho", &pt(360 * e));
        for objeto in ["caja", "no_molestar", "vaciar"] {
            pon(objeto, "fondo", &realce);
            pon(objeto, "radio", &radio);
            pon(objeto, "relleno", "6 10");
            pon(objeto, "margen", "4 0 0 0");
        }
        pon("vaciar", "alinear", "centro");
        pon("cuerpo", "ajustar", "si");
        pon("cuerpo", "renglones", "4");
        pon("cuerpo", "ancho_maximo", &pt(360 * e - 40));
        pon("hora", "color", &tenue);
        pon("aplicacion", "color", &lamina::color(self.estilo.acento()));
        pon("aplicacion", "margen", "6 0 0 0");
    }

    // Menús.

    pub(super) fn cerrar_menu(&mut self) {
        if self.menu.take().is_some() {
            self.quitar_capa_del_menu();
        }
    }

    fn quitar_capa_del_menu(&mut self) {
        if core::mem::take(&mut self.paneles.menu_puesto) {
            self.capas.quitar(CAPA_MENU, &mut self.danos, ahora());
        }
    }

    /// La pantalla donde está el menú; sin él, donde se abriría: la del foco.
    pub(super) fn pantalla_del_menu(&self) -> Rect {
        let suya = self.menu.as_ref().and_then(|(_, m)| self.gestor.vista_en(m.rect.x + m.rect.ancho / 2, m.rect.y + m.rect.alto / 2));
        self.gestor.pantalla_de(suya.unwrap_or(self.gestor.vista_activa()))
    }

    fn pantalla_pedida(&self, texto: &str) -> usize {
        lamina::pantallas(texto, self.gestor.vistas(), self.gestor.vista_activa()).first().copied().unwrap_or(0)
    }

    pub(super) fn abrir_menu(&mut self, cual: CualMenu) {
        // Uno nuevo entra como tal: sale el anterior.
        self.quitar_capa_del_menu();
        let menu = match cual {
            CualMenu::Lanzador => {
                let modo = self.paneles.pedido.take().unwrap_or_else(|| self.ajustes.texto("lanzador.modo").unwrap_or("programas").to_string());
                self.paneles.modo = modo;
                self.paneles.lineas.clear();
                let casa = self.casa();
                self.paneles.carpeta = lamina::ruta(self.ajustes.texto("lanzador.carpeta").filter(|c| !c.is_empty()).unwrap_or("~"), &casa);
                self.pedir_lista();
                self.menu_del_lanzador()
            }
            CualMenu::Salida => {
                let casa = self.casa();
                let (entradas, extras) = salida::botones(&self.ajustes, &casa);
                let titulo = self.ajustes.texto("salida.titulo").unwrap_or("Salir").to_string();
                Some(self.menu_de_salida(&titulo, entradas, extras))
            }
            CualMenu::Confirmar(otras) => {
                if !self.ajustes.si("salida.confirmar_salir", true) {
                    self.fin = Some(None);
                    return;
                }
                let cuantas = if otras == 1 { String::from("otra ventana") } else { format!("otras {} ventanas", otras) };
                let entrada = |texto: String, accion| Entrada { texto, accion, distribucion: None };
                let lista = alloc::vec![
                    entrada(String::from("Cancelar"), Accion::Nada),
                    entrada(format!("Salir y cerrar {}", cuantas), Accion::SalirDelEscritorio),
                ];
                Some(self.menu_de_salida("¿Salir del escritorio?", lista, BTreeMap::new()))
            }
        };
        let Some(menu) = menu else { return };
        self.menu = Some((cual, menu));
        self.gesto = Gesto::Nada;
    }

    fn menu_de_salida(&mut self, titulo: &str, entradas: Vec<Entrada>, extras: BTreeMap<String, Extra>) -> Menu {
        let pantalla = self.gestor.pantalla_de(self.pantalla_pedida(self.ajustes.texto("salida.monitor").unwrap_or("foco")));
        let mut a = self.paneles.a.clone();
        lanzador::vestir(&mut a, "salida", &self.estilo, self.escala_de_paneles());
        if self.ajustes.si("salida.iconos", false) {
            lamina::defecto(&mut a, "salida", "", "", "icono_arriba", "si");
        }
        Menu::nuevo("salida", a, pantalla, titulo, entradas, false, extras)
    }

    fn menu_del_lanzador(&mut self) -> Option<Menu> {
        let pantalla = self.gestor.pantalla_de(self.pantalla_pedida(self.ajustes.texto("lanzador.monitor").unwrap_or("foco")));
        let mut a = self.paneles.a.clone();
        lanzador::vestir(&mut a, "lanzador", &self.estilo, self.escala_de_paneles());
        // El modo puesto, para lo que filtra la lista.
        a.sustituir("lanzador.modo", &self.paneles.modo);
        let (titulo, entradas, extras) = self.entradas_del_modo();
        let titulo = self.ajustes.texto("lanzador.titulo").filter(|t| !t.is_empty()).map_or(titulo, String::from);
        Some(Menu::nuevo("lanzador", a, pantalla, &titulo, entradas, true, extras))
    }

    fn usos(&mut self) -> &BTreeMap<String, u32> {
        if self.paneles.usos.is_none() {
            let ruta = format!("{}{USOS}", self.casa());
            let datos = self.disco().and_then(|d| d.atributos(&ruta).ok().filter(|a| a.tamano < 65536).and_then(|_| d.leer_todo(&ruta).ok()));
            let mut usos = BTreeMap::new();
            for l in String::from_utf8_lossy(&datos.unwrap_or_default()).lines().take(LINEAS_DE_USO) {
                if let Some((n, que)) = l.split_once(' ')
                    && let Ok(n) = n.parse()
                {
                    usos.insert(String::from(que), n);
                }
            }
            self.paneles.usos = Some(usos);
        }
        self.paneles.usos.get_or_insert_default()
    }

    fn anotar_uso(&mut self, que: &str) {
        let recuerda = self.ajustes.texto("lanzador.orden") == Some("uso") || que.starts_with("orden:");
        if !recuerda || que.contains('\n') || que.len() > 512 {
            return;
        }
        self.usos();
        let Some(usos) = &mut self.paneles.usos else { return };
        if usos.len() >= LINEAS_DE_USO && !usos.contains_key(que) {
            let menos = usos.iter().min_by_key(|x| *x.1).map(|x| x.0.clone());
            menos.map(|m| usos.remove(&m));
        }
        let n = usos.entry(String::from(que)).or_insert(0);
        *n = n.saturating_add(1);
        let texto: String = usos.iter().map(|(q, n)| format!("{n} {q}\n")).collect();
        let casa = self.casa();
        let Some(d) = self.disco() else { return };
        for carpeta in ["/.local", "/.local/state", "/.local/state/nuvarok"] {
            let _ = d.crear_directorio(&format!("{casa}{carpeta}"), 0o700);
        }
        if d.escribir_archivo(&format!("{casa}{USOS}"), texto.as_bytes(), 0o600).is_err() {
            nv::eprintln!("escritorio: no se pudo anotar el uso del lanzador");
        }
    }

    /// Los iconos de la carpeta elegida, por nombre.
    fn iconos(&mut self, clave: &str) -> BTreeMap<String, String> {
        let carpeta = self.ajustes.texto(clave).unwrap_or("").to_string();
        let mut v = BTreeMap::new();
        if carpeta.is_empty() {
            return v;
        }
        let casa = self.casa();
        let carpeta = lamina::ruta(&carpeta, &casa);
        for (nombre, es_carpeta) in self.listar(&carpeta) {
            if let Some((base, tipo)) = nombre.rsplit_once('.')
                && !es_carpeta
                && matches!(tipo, "svg" | "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp")
            {
                v.entry(String::from(base)).or_insert_with(|| format!("{carpeta}/{nombre}"));
            }
        }
        v
    }

    fn entradas_del_modo(&mut self) -> (String, Vec<Entrada>, BTreeMap<String, Extra>) {
        let entrada = |texto: String, accion| Entrada { texto, accion, distribucion: None };
        let modo = self.paneles.modo.clone();
        let (como, resto) = modo.split_once(' ').unwrap_or((&modo, ""));
        let mut lista = Vec::new();
        let mut extras: BTreeMap<String, Extra> = BTreeMap::new();
        let titulo = match como {
            "ventanas" => {
                let ids: Vec<u32> = self
                    .enlaces
                    .iter()
                    .map(|e| e.ventana)
                    .filter(|v| !self.hijas.iter().any(|h| h.id == *v))
                    .chain(self.consolas.iter().filter_map(|c| c.1.ventana))
                    .collect();
                for (n, id) in ids.into_iter().enumerate() {
                    let Some(v) = self.gestor.ventana(id) else { continue };
                    let mut texto = v.titulo.clone();
                    if texto.is_empty() || extras.contains_key(&texto) {
                        texto = format!("{texto} ({})", n + 1);
                    }
                    extras.insert(texto.clone(), Extra { interno: Some(Interno::Ventana(id)), ..Extra::default() });
                    lista.push(entrada(texto, Accion::Nada));
                }
                String::from("Ventanas")
            }
            "ordenes" => {
                let mut pasadas: Vec<(u32, String)> =
                    self.usos().iter().filter_map(|(q, n)| q.strip_prefix("orden:").map(|o| (*n, String::from(o)))).collect();
                pasadas.sort_by(|a, b| b.0.cmp(&a.0));
                for (_, o) in pasadas {
                    extras.insert(o.clone(), Extra { interno: Some(Interno::Orden(o.clone())), ..Extra::default() });
                    lista.push(entrada(o, Accion::Nada));
                }
                String::from("Ejecutar")
            }
            "archivos" => {
                let carpeta = self.paneles.carpeta.clone();
                let ocultos = self.ajustes.si("lanzador.ocultos", false);
                if let Some((arriba, _)) = carpeta.rsplit_once('/') {
                    let arriba = if arriba.is_empty() { "/" } else { arriba };
                    extras.insert(String::from(".."), Extra { interno: Some(Interno::Carpeta(String::from(arriba))), ..Extra::default() });
                    lista.push(entrada(String::from(".."), Accion::Nada));
                }
                for (nombre, es_carpeta) in self.listar(&carpeta) {
                    if nombre.starts_with('.') && !ocultos {
                        continue;
                    }
                    let ruta = format!("{}/{nombre}", carpeta.trim_end_matches('/'));
                    let texto = if es_carpeta { format!("{nombre}/") } else { nombre };
                    let interno = if es_carpeta { Interno::Carpeta(ruta) } else { Interno::Archivo(ruta) };
                    extras.insert(texto.clone(), Extra { interno: Some(interno), ..Extra::default() });
                    lista.push(entrada(texto, Accion::Nada));
                }
                carpeta
            }
            "calculo" => String::from("Calcular"),
            "lista" => {
                let o = self.ajustes.objeto("lanzador_lista", resto, "");
                let t = |k: &str| o.texto(k).unwrap_or("").to_string();
                let (titulo, accion, fijos) = (t("titulo"), t("accion"), t("elementos"));
                let fijos = fijos.split(',').map(str::trim).filter(|e| !e.is_empty()).map(String::from);
                for e in fijos.chain(self.paneles.lineas.iter().cloned()).take(ARCHIVOS) {
                    let interno = if accion.is_empty() { Interno::Copiar(e.clone()) } else { Interno::Accion(accion.replace("{}", &e)) };
                    extras.insert(e.clone(), Extra { nombre: format!("{resto}:{e}"), interno: Some(interno), ..Extra::default() });
                    lista.push(entrada(e, Accion::Nada));
                }
                if titulo.is_empty() { String::from(resto) } else { titulo }
            }
            _ => {
                self.entradas_de_programas(&mut lista, &mut extras);
                String::from("Programas")
            }
        };
        (titulo, lista, extras)
    }

    fn entradas_de_programas(&mut self, lista: &mut Vec<Entrada>, extras: &mut BTreeMap<String, Extra>) {
        let entrada = |texto: &str, accion| Entrada { texto: String::from(texto), accion, distribucion: None };
        lista.extend(DE_SIEMPRE.iter().map(|(t, n)| entrada(t, Accion::Abrir(String::from(*n)))));
        match self.sesion.sistema.programas() {
            Ok(programas) => {
                for p in programas {
                    let nombre = p.strip_suffix(".elf").unwrap_or(&p);
                    if p != NOMBRE_ARCHIVO && p != NOMBRE_APLICACIONES && !lista.iter().any(|e| e.accion == Accion::Abrir(String::from(nombre))) {
                        lista.push(entrada(nombre, Accion::Abrir(String::from(nombre))));
                    }
                }
            }
            Err(f) => self.aviso("No se pudo pedir la lista de programas", &f.to_string()),
        }
        let iconos = if self.ajustes.si("lanzador.iconos", false) { self.iconos("lanzador.carpeta_iconos") } else { BTreeMap::new() };
        for e in lista.iter() {
            if let Accion::Abrir(n) = &e.accion {
                extras.insert(e.texto.clone(), Extra { nombre: n.clone(), icono: iconos.get(n).cloned(), ..Extra::default() });
            }
        }
        let casa = self.casa();
        for nombre in self.ajustes.objetos("lanzador_entrada").into_iter().take(128) {
            let o = self.ajustes.objeto("lanzador_entrada", nombre, "");
            let t = |k: &str| o.texto(k).filter(|v| !v.is_empty());
            let Some(accion) = t("accion") else { continue };
            let texto = String::from(t("texto").unwrap_or(nombre));
            let distribucion = t("seccion").map(String::from);
            let extra = Extra {
                nombre: String::from(nombre),
                icono: t("icono").map(|r| lamina::ruta(r, &casa)),
                detalle: String::from(t("detalle").unwrap_or("")),
                interno: Some(Interno::Accion(String::from(accion))),
                ..Extra::default()
            };
            extras.insert(texto.clone(), extra);
            lista.push(Entrada { texto, accion: Accion::Nada, distribucion });
        }
        let personalidad = self.sesion.configuracion.leer(entorno::linux::CLAVE_PERSONALIDAD);
        if personalidad.map_or(true, |p| p == entorno::linux::PERSONALIDAD) {
            if let Err(f) = self.pedir_aplicaciones() {
                self.aviso(SIN_APLICACIONES, &f.to_string());
            }
            lista.push(entrada("Distribuciones de Linux…", Accion::Abrir(String::from("distribuciones"))));
        }
        if self.ajustes.si("lanzador.minimizadas", true) {
            // Las primeras de la sección de su aplicación.
            let suyas = self.gestor.minimizadas().into_iter().map(|v| Entrada {
                texto: format!("Restaurar: {}", v.titulo),
                accion: Accion::Restaurar(Some(v.id)),
                distribucion: Some(&v.distribucion).filter(|d| !d.is_empty()).cloned(),
            });
            lista.splice(0..0, suyas);
        }
        if self.ajustes.si("lanzador.salir", true) {
            lista.push(entrada("Salir, apagar, reiniciar…", Accion::Menu));
        }
        match self.ajustes.texto("lanzador.orden") {
            Some("alfabetico") => lista.sort_by_cached_key(|e| e.texto.to_lowercase()),
            Some("uso") => {
                let usos = self.usos();
                let clave = |e: &Entrada| extras.get(&e.texto).filter(|x| !x.nombre.is_empty()).map_or(&e.texto, |x| &x.nombre).clone();
                lista.sort_by_cached_key(|e| u32::MAX - usos.get(&clave(e)).copied().unwrap_or(0));
            }
            _ => {}
        }
        // La general primero y cada sección junta.
        lista.sort_by(|a, b| a.distribucion.cmp(&b.distribucion));
    }

    pub(super) fn alternar_menu(&mut self, cual: CualMenu) {
        let era = self.menu.as_ref().map(|m| m.0);
        self.cerrar_menu();
        if era != Some(cual) {
            self.abrir_menu(cual);
        }
    }

    /// Abre el lanzador en ese modo; si ya estaba en él, lo cierra.
    fn abrir_lanzador(&mut self, modo: String) {
        let estaba = matches!(self.menu, Some((CualMenu::Lanzador, _))) && self.paneles.modo == modo;
        self.cerrar_menu();
        if !estaba {
            self.paneles.pedido = Some(modo);
            self.abrir_menu(CualMenu::Lanzador);
        }
    }

    /// Las listas propias con orden la corren al abrirse.
    fn pedir_lista(&mut self) {
        let Some(nombre) = self.paneles.modo.strip_prefix("lista ") else { return };
        let orden = self.ajustes.texto(&format!("lanzador_lista.{nombre}.orden")).unwrap_or("").to_string();
        if !orden.is_empty() {
            let dueno = Dueno::Widget(format!("lanzador:{nombre}"));
            self.paneles.por_pedir.push((dueno, orden, false));
        }
    }

    /// Lo que dio la orden de una lista propia.
    pub(super) fn lista_contestada(&mut self, nombre: &str, texto: &str) {
        if !matches!(self.menu, Some((CualMenu::Lanzador, _))) || self.paneles.modo.strip_prefix("lista ") != Some(nombre) {
            return;
        }
        self.paneles.lineas = texto.lines().map(str::trim).filter(|l| !l.is_empty()).take(ARCHIVOS).map(|l| l.chars().take(512).collect()).collect();
        let (titulo, entradas, extras) = self.entradas_del_modo();
        if let Some((_, m)) = &mut self.menu {
            m.cambiar(&titulo, entradas, extras);
        }
    }

    /// El modo de al lado de `lanzador.modos`.
    fn otro_modo(&mut self, pasos: i32) {
        let modos: Vec<String> =
            self.ajustes.texto("lanzador.modos").unwrap_or("").split(',').map(|m| m.trim().to_string()).filter(|m| !m.is_empty()).take(16).collect();
        if modos.is_empty() {
            return;
        }
        let i = modos.iter().position(|m| *m == self.paneles.modo).map_or(0, |i| (i as i32 + pasos).rem_euclid(modos.len() as i32) as usize);
        self.abrir_lanzador(modos[i].clone());
    }

    pub(super) fn elegir(&mut self, s: &mut Servidor, i: usize) {
        let Some(mut e) = self.menu.as_ref().and_then(|m| m.1.elegido(i)) else { return };
        let salida = self.menu.as_ref().is_some_and(|m| m.0 != CualMenu::Lanzador);
        if let Some(Interno::Carpeta(ruta)) = &e.interno {
            self.paneles.carpeta = ruta.clone();
            let (titulo, entradas, extras) = self.entradas_del_modo();
            if let Some((_, m)) = &mut self.menu {
                m.cambiar(&titulo, entradas, extras);
            }
            return;
        }
        if e.confirmar {
            let extra = Extra { nombre: e.nombre.clone(), interno: e.interno.take(), ..Extra::default() };
            let entrada = |texto: String, accion| Entrada { texto, accion, distribucion: None };
            let lista = alloc::vec![entrada(String::from("Cancelar"), Accion::Nada), entrada(e.texto.clone(), e.accion)];
            let extras = BTreeMap::from([(e.texto, extra)]);
            let menu = self.menu_de_salida("¿Seguro?", lista, extras);
            self.quitar_capa_del_menu();
            self.menu = Some((CualMenu::Salida, menu));
            return;
        }
        if !salida {
            let que = if e.nombre.is_empty() { &e.texto } else { &e.nombre };
            self.anotar_uso(que);
        }
        self.cerrar_menu();
        match e.interno {
            Some(Interno::Accion(a)) => self.hacer(s, &a),
            Some(Interno::Orden(o)) => {
                self.anotar_uso(&format!("orden:{o}"));
                self.hacer(s, &format!("ejecutar {o}"));
            }
            Some(Interno::Archivo(ruta)) => {
                if let Err(f) = self.lanzar_programa(s, "editor", NOMBRE_APLICACIONES, &["editor", &ruta], false) {
                    self.aviso("No se pudo abrir", &f.to_string());
                }
            }
            Some(Interno::Copiar(t)) => self.portapapeles = t,
            Some(Interno::Ventana(id)) => {
                if self.gestor.ventana(id).is_some_and(|v| v.minimizada) {
                    self.gestor.restaurar(id, ahora());
                } else {
                    self.gestor.enfocar(id, ahora());
                }
                self.danos.todo();
            }
            Some(Interno::Carpeta(_)) => {}
            None => match e.accion {
                // Desde el lanzador, «Salir…» abre el otro menú.
                Accion::Menu => self.abrir_menu(CualMenu::Salida),
                otra => self.ejecutar(s, otra),
            },
        }
    }

    /// Una acción escrita: de un panel o del escritorio.
    pub(super) fn hacer(&mut self, s: &mut Servidor, texto: &str) {
        let texto = texto.trim();
        if texto.is_empty() {
            return;
        }
        let palabras: Vec<String> = texto.split_whitespace().map(String::from).collect();
        match palabras.first().map(String::as_str) {
            Some("lanzador" | "avisos" | "bloqueo" | "salida" | "indicador" | "widget") if palabras.len() > 1 => {
                self.accion_de_paneles(s, &palabras);
            }
            _ => match crate::atajos::accion(texto) {
                Ok(a) => self.ejecutar(s, a),
                Err(e) => self.aviso("Acción", &e),
            },
        }
    }

    /// `lanzador …`, `avisos …`, `bloqueo …`, `salida …`, `indicador …` y
    /// `widget …`; la primera palabra es la de la parte.
    pub(super) fn accion_de_paneles(&mut self, s: &mut Servidor, palabras: &[String]) {
        let p: Vec<&str> = palabras.iter().map(String::as_str).collect();
        let momento = ahora();
        if self.cerrojo.is_some() && !matches!(p.first(), Some(&"bloqueo" | &"indicador")) {
            return;
        }
        match p.as_slice() {
            ["lanzador"] => self.alternar_menu(CualMenu::Lanzador),
            ["lanzador", "cerrar"] => self.cerrar_menu(),
            ["lanzador", "lista", nombre] => self.abrir_lanzador(format!("lista {nombre}")),
            ["lanzador", modo] => self.abrir_lanzador(String::from(*modo)),
            ["salida"] => self.alternar_menu(CualMenu::Salida),
            ["salida", nombre] => {
                let casa = self.casa();
                let mut a = self.ajustes.clone();
                a.sustituir("salida.botones", nombre);
                let (entradas, extras) = salida::botones(&a, &casa);
                let Some(e) = entradas.first() else { return };
                match extras.get(&e.texto).and_then(|x| x.interno.clone()) {
                    Some(Interno::Accion(a)) if !a.starts_with("salida") => self.hacer(s, &a),
                    Some(_) => {}
                    None => self.ejecutar(s, e.accion.clone()),
                }
            }
            ["avisos", resto @ ..] => self.accion_de_avisos(s, resto),
            ["bloqueo"] => self.ejecutar(s, Accion::Bloquear),
            ["bloqueo", "atenuar", n] => self.poner_velo(n.parse::<u32>().unwrap_or(50).min(100) * 255 / 100),
            ["bloqueo", "apagar_pantalla"] => self.apagar_pantallas(true),
            ["bloqueo", "velo", "no"] => self.quitar_velo(),
            ["bloqueo", "inhibir", como] => {
                let i = &mut self.paneles.inactividad;
                i.inhibida = match *como {
                    "si" => true,
                    "no" => false,
                    _ => !i.inhibida,
                };
            }
            ["indicador", cual] => self.indicar(cual, None, momento),
            ["indicador", cual, valor] => self.indicar(cual, valor.parse().ok(), momento),
            ["widget", resto @ ..] => self.accion_de_widget(resto),
            _ => self.aviso("Acción", &format!("no se entiende «{}»", p.join(" "))),
        }
    }

    fn accion_de_avisos(&mut self, s: &mut Servidor, p: &[&str]) {
        let momento = ahora();
        match p {
            ["cerrar"] => {
                if let Some(id) = self.avisos.nuevo() {
                    self.avisos.cerrar(id);
                }
            }
            ["cerrar_todo"] => self.avisos.cerrar_todo(),
            ["recuperar"] => self.avisos.recuperar(),
            ["borrar_historial"] => self.avisos.borrar_historial(),
            ["centro"] => {
                self.alternar_centro();
            }
            ["accion", resto @ ..] => {
                if let Some(id) = self.avisos.nuevo() {
                    let n = resto.first().and_then(|n| n.parse::<usize>().ok()).unwrap_or(1);
                    self.accion_elegida(id, n.saturating_sub(1));
                }
            }
            ["no_molestar", resto @ ..] => {
                self.avisos.no_molestar = match resto.first() {
                    Some(&"si") => true,
                    Some(&"no") => false,
                    _ => !self.avisos.no_molestar,
                };
                (self.avisos.sucio, self.paneles.centro_sucio) = (true, true);
            }
            ["regla", nombre, como] => self.avisos.regla(nombre, como),
            ["enviar", texto @ ..] => self.avisos.poner("Aviso", &texto.join(" "), momento),
            _ => self.aviso("Acción", &format!("no se entiende «avisos {}»", p.join(" "))),
        }
    }

    // Teclas y ratón.

    /// Las teclas van primero aquí; `true` si la tomó un panel.
    pub(super) fn tecla_en_panel(&mut self, s: &mut Servidor, t: &Tecla, estado: u8) -> bool {
        self.paneles_activos(s);
        if self.cerrojo.is_some() {
            // Las lee `sistema`: aquí solo se mira para pintar.
            if t.presionada {
                let e = &mut self.paneles.estado_bloqueo;
                if t.es_entrar() {
                    e.comprobando = e.puntos > 0;
                } else {
                    (e.comprobando, e.fallo) = (false, false);
                }
            }
            return false;
        }
        if !t.presionada {
            return false;
        }
        if self.menu.is_some() {
            return self.tecla_en_menu(s, t, estado);
        }
        // Si el foco pasó a otra ventana, las teclas son de ella.
        if self.paneles.widgets.enfocado.is_some() && self.paneles.foco_del_campo != self.gestor.foco() {
            (self.paneles.widgets.enfocado, self.paneles.widgets_sucios) = (None, true);
        }
        if self.paneles.widgets.enfocado.is_some() && self.atajos.buscar(t).is_none() {
            self.tragar(t.codigo);
            self.tecla_en_campo(s, t);
            return true;
        }
        if self.paneles.centro.is_some() && t.codigo == tecla::ESCAPE {
            self.tragar(t.codigo);
            self.alternar_centro();
            return true;
        }
        false
    }

    fn tecla_en_menu(&mut self, s: &mut Servidor, t: &Tecla, estado: u8) -> bool {
        let propia = self.ajustes.objetos("lanzador_tecla").into_iter().take(64).find_map(|n| {
            let o = self.ajustes.objeto("lanzador_tecla", n, "");
            let c = o.texto("tecla").and_then(combinacion)?;
            igual(&c, t).then(|| o.texto("accion").unwrap_or("").to_string())
        });
        if let Some(a) = propia {
            self.tragar(t.codigo);
            self.orden_del_menu(s, &a);
            return true;
        }
        // Los atajos del escritorio siguen valiendo con el menú abierto.
        if self.atajos.buscar(t).is_some() {
            return false;
        }
        self.tragar(t.codigo);
        let Some((_, m)) = &mut self.menu else { return true };
        let (columnas, pagina) = (m.columnas(), m.pagina());
        let de_boton = if m.filtrable { None } else { m.de_tecla(|c| igual(c, t)) };
        let orden = match t.codigo {
            _ if de_boton.is_some() => {
                if estado != estado_tecla::REPETIDA
                    && let Some(i) = de_boton
                {
                    self.elegir(s, i);
                }
                return true;
            }
            tecla::ESCAPE => "cerrar",
            tecla::ARRIBA => "subir",
            tecla::ABAJO => "bajar",
            tecla::IZQUIERDA if columnas > 1 => "izquierda",
            tecla::DERECHA if columnas > 1 => "derecha",
            tecla::IZQUIERDA => "seccion_anterior",
            tecla::DERECHA => "seccion_siguiente",
            tecla::TABULADOR if !m.filtrable && t.mayus => "izquierda",
            tecla::TABULADOR if !m.filtrable => "derecha",
            tecla::TABULADOR if t.mayus => "seccion_anterior",
            tecla::TABULADOR => "seccion_siguiente",
            tecla::RE_PAG => {
                m.mover(-pagina);
                return true;
            }
            tecla::AV_PAG => {
                m.mover(pagina);
                return true;
            }
            tecla::INICIO => "primero",
            tecla::FIN => "ultimo",
            tecla::RETROCESO if t.ctrl => "borrar_palabra",
            tecla::RETROCESO => "borrar",
            _ if t.es_entrar() => {
                if estado == estado_tecla::REPETIDA {
                    return true;
                }
                "elegir"
            }
            _ => {
                if let (Some(c), false, false) = (t.caracter, t.ctrl, t.alt)
                    && !c.is_control()
                {
                    m.escribir(c);
                    let solo = m.cuantas() == 1 && m.filtrable && self.ajustes.si("lanzador.elegir_unico", false);
                    if solo && m.tipo == "lanzador" {
                        self.elegir(s, 0);
                    }
                }
                return true;
            }
        };
        self.orden_del_menu(s, orden);
        true
    }

    fn orden_del_menu(&mut self, s: &mut Servidor, orden: &str) {
        let (verbo, resto) = orden.split_once(' ').unwrap_or((orden, ""));
        let portapapeles = if verbo == "pegar" { self.portapapeles.clone() } else { String::new() };
        let Some((_, m)) = &mut self.menu else { return };
        match verbo {
            "cerrar" => self.cerrar_menu(),
            "subir" => m.mover(-m.columnas()),
            "bajar" => m.mover(m.columnas()),
            "izquierda" => m.mover(-1),
            "derecha" => m.mover(1),
            "pagina_arriba" => m.mover(-m.pagina()),
            "pagina_abajo" => m.mover(m.pagina()),
            "primero" => m.mover(-(m.elegida as i32)),
            "ultimo" => m.mover(m.cuantas() as i32 - 1 - m.elegida as i32),
            "borrar" => m.borrar(),
            "borrar_palabra" => m.borrar_palabra(),
            "borrar_todo" => m.borrar_todo(),
            "seccion_siguiente" => m.otra_seccion(1),
            "seccion_anterior" => m.otra_seccion(-1),
            "completar" => m.completar(),
            "pegar" => portapapeles.chars().take_while(|c| *c != '\n').take(256).for_each(|c| m.escribir(c)),
            "modo_siguiente" => self.otro_modo(1),
            "modo_anterior" => self.otro_modo(-1),
            "elegir" => {
                let i = resto.parse::<usize>().ok().map_or(m.elegida, |n| n.saturating_sub(1));
                self.elegir(s, i);
            }
            "elegir_texto" => {
                // Lo escrito tal cual, como orden.
                let t = m.filtro.clone();
                if !t.trim().is_empty() {
                    self.cerrar_menu();
                    self.anotar_uso(&format!("orden:{t}"));
                    self.hacer(s, &format!("ejecutar {t}"));
                }
            }
            _ => self.hacer(s, orden),
        }
    }

    /// Un botón apretado fuera de los paneles; `true` si solo sirvió para cerrar.
    pub(super) fn apretar_fuera_de_paneles(&mut self) -> bool {
        if self.paneles.widgets.enfocado.take().is_some() {
            self.paneles.widgets_sucios = true;
        }
        if let Some((_, m)) = &self.menu {
            if m.a.si(&format!("{}.cerrar_fuera", m.tipo), true) {
                self.cerrar_menu();
            }
            return true;
        }
        if self.paneles.centro.is_some() && self.ajustes.si("centro.cerrar_fuera", true) {
            self.alternar_centro();
            return true;
        }
        false
    }

    pub(super) fn raton_en_panel(&mut self, s: &mut Servidor, id: u64, x: i32, y: i32, suceso: SucesoDeCapa) {
        let momento = ahora();
        if self.cerrojo.is_some() {
            return;
        }
        let salio = matches!(suceso, SucesoDeCapa::Salir);
        if let Some(antes) = self.paneles.sobre.filter(|a| *a != id || salio) {
            self.puntero_en_lamina(antes, None, false);
            self.paneles.sobre = None;
        }
        if !salio {
            self.paneles.sobre = Some(id);
            let apretado = self.botones != 0 || matches!(suceso, SucesoDeCapa::Apretar(_));
            self.puntero_en_lamina(id, Some((x, y)), apretado && !matches!(suceso, SucesoDeCapa::Soltar(_)));
        }
        if id == CAPA_MENU {
            let Some((_, m)) = &mut self.menu else { return };
            let (gx, gy) = (x + m.lamina.rect.x, y + m.lamina.rect.y);
            let golpe = m.golpe(gx, gy);
            match suceso {
                SucesoDeCapa::Mover => {
                    if let GolpeMenu::Entrada(i) = golpe
                        && m.elegida != i
                    {
                        (m.elegida, m.sucio) = (i, true);
                    }
                }
                SucesoDeCapa::Rueda(n) => m.rueda(-n),
                SucesoDeCapa::Apretar(b) => match golpe {
                    GolpeMenu::Fuera => {
                        self.apretar_fuera_de_paneles();
                    }
                    GolpeMenu::Entrada(i) if b == boton::IZQUIERDO => self.elegir(s, i),
                    GolpeMenu::Seccion(cual) if b == boton::IZQUIERDO => m.ir(cual),
                    _ => {}
                },
                _ => {}
            }
            return;
        }
        if let Some(aviso) = self.paneles.laminas_avisos.iter().find(|l| l.1.id == id) {
            let (numero, clave) = (aviso.0, aviso.1.vista.golpe(x, y));
            match suceso {
                SucesoDeCapa::Mover if self.avisos.config.pausar_encima => self.avisos.pausar(numero, true, momento),
                SucesoDeCapa::Salir => self.avisos.pausar(numero, false, momento),
                SucesoDeCapa::Apretar(b) => {
                    if let Some(k) = clave.filter(|k| *k >= BOTONES) {
                        self.accion_elegida(numero, (k - BOTONES) as usize);
                    } else if clave == Some(CUERPO_DEL_AVISO) {
                        let cual = match b {
                            boton::IZQUIERDO => 0,
                            boton::MEDIO => 1,
                            _ => 2,
                        };
                        let clic = self.avisos.config.clics[cual].clone();
                        match clic.as_str() {
                            "cerrar" => self.avisos.cerrar(numero),
                            "cerrar_todo" => self.avisos.cerrar_todo(),
                            "cerrar_grupo" => self.avisos.cerrar_grupo(numero),
                            "accion" => self.accion_elegida(numero, 0),
                            "centro" => self.alternar_centro(),
                            "no_molestar" => self.accion_de_avisos(s, &["no_molestar"]),
                            "nada" => {}
                            otra => self.hacer(s, otra),
                        }
                    }
                }
                _ => {}
            }
            return;
        }
        if id == IDS + CAPA_CENTRO {
            let Some(clave) = self.paneles.centro.as_ref().and_then(|l| l.vista.golpe(x, y)) else {
                if let SucesoDeCapa::Rueda(n) = suceso {
                    self.correr_centro(-n);
                }
                return;
            };
            match suceso {
                SucesoDeCapa::Apretar(b) if clave >= GUARDADO => {
                    let numero = (clave - GUARDADO) as u32;
                    if b == boton::IZQUIERDO && self.avisos.por_numero(numero).is_some() {
                        self.accion_elegida(numero, 0);
                    }
                    self.avisos.cerrar(numero);
                    self.avisos.olvidar(numero);
                    self.paneles.centro_sucio = true;
                }
                SucesoDeCapa::Apretar(_) if clave == VACIAR => {
                    self.avisos.cerrar_todo();
                    self.avisos.borrar_historial();
                    self.paneles.centro_sucio = true;
                }
                SucesoDeCapa::Apretar(_) if clave == NO_MOLESTAR => self.accion_de_avisos(s, &["no_molestar"]),
                SucesoDeCapa::Rueda(n) if clave >= GUARDADO => self.correr_centro(-n),
                _ => {
                    let zona = self.paneles.zonas_centro.get((clave as usize).wrapping_sub(1)).cloned();
                    let rect = self.paneles.centro.as_ref().and_then(|l| l.vista.rect_de(clave));
                    if let (Some(zona), Some(rect)) = (zona, rect) {
                        self.raton_en_zona(s, (id, clave), &zona, rect, (x, y), suceso);
                    }
                }
            }
            return;
        }
        self.raton_en_widget(s, id, x, y, suceso);
    }

    fn lamina_de(&mut self, id: u64) -> Option<&mut crate::lamina::Lamina> {
        if id == CAPA_MENU {
            self.menu.as_mut().map(|m| &mut m.1.lamina)
        } else if id == IDS + CAPA_CENTRO {
            self.paneles.centro.as_mut()
        } else if let Some(l) = self.paneles.laminas_avisos.iter_mut().find(|l| l.1.id == id) {
            Some(&mut l.1)
        } else {
            self.paneles.laminas_widgets.iter_mut().find(|p| p.lamina.id == id).map(|p| &mut p.lamina)
        }
    }

    /// El puntero que pide lo que hay debajo en ese panel.
    pub(super) fn forma_en_panel(&mut self, id: u64) -> Option<Rc<str>> {
        self.lamina_de(id)?.vista.forma()
    }

    fn puntero_en_lamina(&mut self, id: u64, en: Option<(i32, i32)>, apretado: bool) {
        let lamina = if id == CAPA_MENU {
            self.menu.as_mut().map(|m| &mut m.1.lamina)
        } else if id == IDS + CAPA_CENTRO {
            self.paneles.centro.as_mut()
        } else if let Some(l) = self.paneles.laminas_avisos.iter_mut().find(|l| l.1.id == id) {
            Some(&mut l.1)
        } else {
            self.paneles.laminas_widgets.iter_mut().find(|p| p.lamina.id == id).map(|p| &mut p.lamina)
        };
        if let Some(l) = lamina {
            l.puntero(en, apretado, &mut self.capas, &mut self.danos, &mut self.recursos);
        }
    }

    // Avisos.

    /// La orden AVISAR: título y texto y, para quien quiera, lo demás.
    pub(super) fn atender_avisar(&mut self, programa: u32, cuerpo: &mut Lector<'_>, manijas: Vec<ManijaRecibida>) -> R<Contestacion> {
        let mut n = Nuevo { titulo: cuerpo.texto()?, cuerpo: cuerpo.texto()?, urgencia: avisos::NORMAL, de: Some(programa), ..Nuevo::default() };
        if !cuerpo.0.is_empty() {
            n.aplicacion = cuerpo.texto()?;
            n.urgencia = cuerpo.u32()?;
            n.categoria = cuerpo.texto()?;
            n.icono = cuerpo.texto()?;
            n.progreso = Some(cuerpo.i32()?).filter(|p| *p >= 0);
            n.etiqueta = cuerpo.texto()?;
            n.duracion_ms = u32::try_from(cuerpo.i32()?).ok();
            n.acciones = cuerpo.textos()?.into_iter().take(6).map(|a| a.split_once('=').map_or((a.clone(), a.clone()), |(i, r)| (i.into(), r.into()))).collect();
            n.reemplaza = cuerpo.u32()?;
        }
        let canal = if manijas.is_empty() { None } else { Some(canal_adjunto(manijas)?) };
        let (id, hacer) = self.avisos.llegar(n, ahora(), nv::tiempo::pared().max(0) as u64);
        if let Some(c) = canal {
            self.paneles.canales.retain(|x| x.0 != id);
            if self.paneles.canales.len() >= 64 {
                self.paneles.canales.remove(0);
            }
            self.paneles.canales.push((id, c));
        }
        self.paneles.centro_sucio = true;
        // Sin servidor a mano, la de la regla se hace en la vuelta.
        if let Some(a) = hacer
            && self.paneles.de_reglas.len() < 16
        {
            self.paneles.de_reglas.push(a);
        }
        let mut r = Escritor::default();
        r.u32(id);
        Ok(r.into())
    }

    /// Se le dice a quien puso el aviso, y el aviso se cierra.
    fn accion_elegida(&mut self, numero: u32, i: usize) {
        let aviso = self.avisos.por_numero(numero).or_else(|| self.avisos.historial.iter().find(|a| a.id == numero));
        let Some(identificador) = aviso.and_then(|a| a.d.acciones.get(i)).map(|a| a.0.clone()) else { return };
        if let Some((_, c)) = self.paneles.canales.iter().find(|x| x.0 == numero) {
            let mut e = Escritor::default();
            e.u32(numero).texto(&identificador).u32(0);
            if let Err(f) = c.escribir(&e.0) {
                nv::eprintln!("escritorio: nadie recibió la acción del aviso: {}", f.nombre());
            }
        }
        self.avisos.cerrar(numero);
    }

    /// Dice a quien puso cada aviso que ya se cerró.
    fn decir_cerrados(&mut self) {
        for (numero, razon) in core::mem::take(&mut self.avisos.cerrados) {
            if let Some((_, c)) = self.paneles.canales.iter().find(|x| x.0 == numero) {
                let mut e = Escritor::default();
                e.u32(numero).texto("").u32(razon);
                // Si ya no hay quien lo oiga, da igual.
                let _ = c.escribir(&e.0);
            }
        }
    }

    fn hora_de(&self, pared_ns: u64) -> String {
        let f = self.ahora_local(pared_ns as i64);
        format!("{:02}:{:02}", f.hora, f.minuto)
    }

    fn mostrar_avisos(&mut self, momento: u64) {
        let escala_c = self.escala_de_paneles();
        let pantalla = self.pantalla_pedida(self.ajustes.texto("avisos.monitor").unwrap_or("principal"));
        let area = if pantalla == 0 { self.gestor.area_principal() } else { self.gestor.pantalla_de(pantalla) };
        let lugar = self.ajustes.texto("avisos.lugar").and_then(lamina::lugar).unwrap_or(lamina::Lugar { h: 2, v: 0 });
        let x = lamina::medida(self.ajustes.texto("avisos.x").unwrap_or("0"), area.ancho, escala_c);
        let mut y = lamina::medida(self.ajustes.texto("avisos.y").unwrap_or("0"), area.alto, escala_c);
        let separacion = self.ajustes.entero("avisos.separacion", 8).clamp(0, 200) as i32 * escala_c / 100;
        let nivel = if self.ajustes.texto("avisos.capa") == Some("arriba") { Nivel::Arriba } else { Nivel::Encima };
        let desenfoque = self.ajustes.texto("avisos.difuminar") == Some("si");
        let puesta = |nombre: &'static str| Puesta { nombre, pantalla, nivel, desenfoque, entrada: true };
        let icono_en = self.iconos("avisos.carpeta_iconos");
        let casa = self.casa();

        let trees: Vec<(u32, Nodo)> = self
            .avisos
            .a_la_vista()
            .into_iter()
            .map(|a| {
                let icono = (!a.d.icono.is_empty()).then(|| {
                    icono_en.get(&a.d.icono).cloned().unwrap_or_else(|| lamina::ruta(&a.d.icono, &casa))
                });
                (a.id, self.avisos.arbol(a, &self.hora_de(a.pared_ns), icono))
            })
            .collect();
        let mut antes = core::mem::take(&mut self.paneles.laminas_avisos);
        antes.retain_mut(|(id, l)| {
            let sigue = trees.iter().any(|t| t.0 == *id);
            if !sigue {
                l.quitar(&mut self.capas, &mut self.danos, momento);
            }
            sigue
        });
        for (id, arbol) in trees {
            let mut l = antes
                .iter()
                .position(|x| x.0 == id)
                .map_or_else(|| Lamina::nueva(CAPA_AVISOS + u64::from(id % 4000)), |i| antes.swap_remove(i).1);
            let tam = l.medir(arbol, (area.ancho, area.alto), &self.paneles.a, &mut self.recursos, escala_c, momento);
            let dentro = l.vista.rect_de(CUERPO_DEL_AVISO).unwrap_or_default();
            // Las sombras de uno y otro se montan; las cajas, no.
            let mut r = lamina::situar(area, (dentro.ancho, dentro.alto), lugar, x, y);
            r = Rect::nuevo(r.x - dentro.x, r.y - dentro.y, tam.0, tam.1);
            y += dentro.alto + separacion;
            l.poner(r, puesta("avisos"), &mut self.capas, &mut self.danos, &mut self.recursos, momento);
            self.paneles.laminas_avisos.push((id, l));
        }
        let ocultos = self.avisos.ocultos();
        if ocultos > 0 && self.avisos.config.contador_ocultos {
            let n = lamina::enmarcar("ocultos", Nodo::texto(1, "avisos", "ocultos", &format!("+{ocultos}")));
            let tam = self.paneles.ocultos.medir(n, (area.ancho, area.alto), &self.paneles.a, &mut self.recursos, escala_c, momento);
            let r = lamina::situar(area, tam, lugar, x, y);
            self.paneles.ocultos.poner(r, puesta("avisos"), &mut self.capas, &mut self.danos, &mut self.recursos, momento);
        } else {
            self.paneles.ocultos.quitar(&mut self.capas, &mut self.danos, momento);
        }
    }

    fn alternar_centro(&mut self) {
        match self.paneles.centro.take() {
            Some(mut l) => l.quitar(&mut self.capas, &mut self.danos, ahora()),
            None => {
                self.paneles.centro = Some(Lamina::nueva(CAPA_CENTRO));
                (self.paneles.desde_centro, self.paneles.centro_sucio) = (0, true);
            }
        }
    }

    fn correr_centro(&mut self, pasos: i32) {
        let total = self.avisos.lista.len() + self.avisos.historial.len();
        let n = (self.paneles.desde_centro as i64 + i64::from(pasos.signum())).clamp(0, total.saturating_sub(1) as i64);
        (self.paneles.desde_centro, self.paneles.centro_sucio) = (n as usize, true);
    }

    fn mostrar_centro(&mut self, momento: u64) {
        let escala_c = self.escala_de_paneles();
        let Some(mut l) = self.paneles.centro.take() else { return };
        let pantalla = self.pantalla_pedida(self.ajustes.texto("centro.monitor").unwrap_or("foco"));
        let area = if pantalla == 0 { self.gestor.area_principal() } else { self.gestor.pantalla_de(pantalla) };
        let t = |k: &str, d: &str| String::from(self.ajustes.texto(k).unwrap_or(d));
        let (titulo, vacio, vaciar, callado) = (
            t("centro.titulo", "Avisos"),
            t("centro.texto_vacio", "No hay avisos"),
            t("centro.texto_vaciar", "Borrar todo"),
            t("centro.texto_no_molestar", "No molestar"),
        );
        let hora = t("centro.hora", "relativa");
        let partes = t("centro.partes", "titulo, no_molestar, avisos, vaciar");
        let maximo = self.ajustes.entero("centro.maximo", 8).clamp(1, 100) as usize;
        let agrupar = self.ajustes.si("centro.agrupar", false);

        let mut todos: Vec<&avisos::Aviso> = self.avisos.lista.iter().rev().chain(&self.avisos.historial).collect();
        if agrupar {
            todos.sort_by(|a, b| a.d.aplicacion.cmp(&b.d.aplicacion));
        }
        let mut entradas = Vec::new();
        let mut grupo = None;
        for a in todos.iter().skip(self.paneles.desde_centro).take(maximo) {
            if agrupar && grupo != Some(&a.d.aplicacion) {
                grupo = Some(&a.d.aplicacion);
                entradas.push(Nodo::texto(0, "centro", "aplicacion", &a.d.aplicacion));
            }
            let cuando = match hora.as_str() {
                "no" => String::new(),
                "hora" => self.hora_de(a.pared_ns),
                _ => match momento.saturating_sub(a.llegado) / 60_000_000_000 {
                    0 => String::from("ahora"),
                    m @ 1..=59 => format!("hace {m} min"),
                    m => format!("hace {} h", m / 60),
                },
            };
            let (tit, cuerpo) = self.avisos.formato(a, &cuando);
            let mut resumen = Nodo::texto(0, "centro", "resumen", &tit);
            resumen.crece = true;
            let mut cabecera = Nodo::caja("centro", "cabecera", alloc::vec![resumen, Nodo::texto(0, "centro", "hora", &cuando)]);
            cabecera.separacion = 8;
            let mut hijos = alloc::vec![cabecera];
            if !cuerpo.is_empty() {
                hijos.push(Nodo::texto(0, "centro", "cuerpo", &cuerpo));
            }
            let mut caja = Nodo::caja("centro", "caja", hijos);
            (caja.vertical, caja.clave) = (true, GUARDADO + u64::from(a.id));
            if a.d.urgencia == avisos::CRITICA {
                caja.estados.push(String::from("critica"));
            }
            entradas.push(caja);
        }

        let mut hijos = Vec::new();
        self.paneles.zonas_centro.clear();
        let mut zonas = Vec::new();
        for parte in partes.split(',').map(str::trim).filter(|p| !p.is_empty()).take(32) {
            match parte {
                "titulo" if !titulo.is_empty() => hijos.push(Nodo::texto(0, "centro", "titulo", &titulo)),
                "titulo" => {}
                "no_molestar" => {
                    let marca = if self.avisos.no_molestar { "[x]" } else { "[ ]" };
                    let mut n = Nodo::texto(NO_MOLESTAR, "centro", "no_molestar", &format!("{marca} {callado}"));
                    if self.avisos.no_molestar {
                        n.estados.push(String::from("elegida"));
                    }
                    hijos.push(n);
                }
                "avisos" if entradas.is_empty() => hijos.push(Nodo::texto(0, "centro", "vacio", &vacio)),
                "avisos" => {
                    let mut n = Nodo::caja("centro", "avisos", core::mem::take(&mut entradas));
                    n.vertical = true;
                    hijos.push(n);
                }
                "vaciar" => hijos.push(Nodo::texto(VACIAR, "centro", "vaciar", &vaciar)),
                otra => hijos.extend(self.partes_sueltas(&[String::from(otra)], &mut zonas)),
            }
        }
        self.paneles.zonas_centro = zonas;
        let mut ventana = Nodo::caja("centro", "ventana", hijos);
        (ventana.vertical, ventana.clave) = (true, VACIAR - 1);
        let tam = l.medir(lamina::enmarcar("centro", ventana), (area.ancho, area.alto), &self.paneles.a, &mut self.recursos, escala_c, momento);
        let dentro = l.vista.rect_de(VACIAR - 1).unwrap_or_default();
        let lugar = self.ajustes.texto("centro.lugar").and_then(lamina::lugar).unwrap_or(lamina::Lugar { h: 2, v: 0 });
        let x = lamina::medida(self.ajustes.texto("centro.x").unwrap_or("0"), area.ancho, escala_c);
        let y = lamina::medida(self.ajustes.texto("centro.y").unwrap_or("0"), area.alto, escala_c);
        let r = lamina::situar(area, (dentro.ancho, dentro.alto), lugar, x, y);
        let puesta = Puesta {
            nombre: "centro",
            pantalla,
            nivel: Nivel::Encima,
            desenfoque: self.ajustes.texto("centro.difuminar") == Some("si"),
            entrada: true,
        };
        l.poner(Rect::nuevo(r.x - dentro.x, r.y - dentro.y, tam.0, tam.1), puesta, &mut self.capas, &mut self.danos, &mut self.recursos, momento);
        self.paneles.centro = Some(l);
    }

    // Indicador y candidatas.

    /// Muestra el indicador de `cual`, esté o no puesto el de los cambios.
    fn indicar(&mut self, cual: &str, valor: Option<i32>, momento: u64) {
        let leer = |k: &str| self.ajustes.texto(k).and_then(|v| v.parse::<i32>().ok()).map(|v| v.clamp(0, 1000));
        let silencio = self.ajustes.si("sonido.silencio", false);
        let (nombre, texto, barra) = match cual {
            "volumen" => {
                let v = valor.or_else(|| leer("sonido.volumen"));
                (String::from("Volumen"), v.map(|v| format!("{v}%")).unwrap_or_default(), v)
            }
            "silencio" => (String::from("Sonido"), String::from(if silencio { "en silencio" } else { "activado" }), None),
            "brillo" => {
                let v = valor.or_else(|| leer("pantalla.brillo"));
                (String::from("Brillo"), v.map(|v| format!("{v}%")).unwrap_or_default(), v)
            }
            "microfono" => (String::from("Micrófono"), valor.map(|v| format!("{v}%")).unwrap_or_default(), valor),
            "distribucion" => (String::from("Teclado"), self.ajustes.texto("teclado.activa").unwrap_or("").to_string(), None),
            "bloqueos" => {
                let si = |b| if b { "sí" } else { "no" };
                let (m, n) = (self.teclado.bloqueo_mayusculas(), self.teclado.bloqueo_numerico());
                (String::from("Bloqueos"), format!("mayúsculas: {}, números: {}", si(m), si(n)), None)
            }
            otro => (String::from(otro), valor.map(|v| v.to_string()).unwrap_or_default(), valor),
        };
        let dura = self.ajustes.entero("indicador.duracion", 1500).clamp(100, 60_000) as u64;
        self.paneles.indicacion = Some((Indicacion { nombre, valor: texto, barra }, momento + dura * 1_000_000));
        self.mostrar_indicador(cual, momento);
    }

    fn mostrar_indicador(&mut self, cual: &str, momento: u64) {
        let Some((i, _)) = &self.paneles.indicacion else {
            self.paneles.osd.quitar(&mut self.capas, &mut self.danos, momento);
            return;
        };
        let i = i.clone();
        let escala_c = self.escala_de_paneles();
        let pantalla = self.pantalla_pedida(self.ajustes.texto("indicador.monitor").unwrap_or("foco"));
        let area = self.gestor.pantalla_de(pantalla);
        let icono = self.iconos("indicador.carpeta_iconos").get(cual).cloned();
        let arbol = indicador::arbol(&self.paneles.a, &i, icono);
        let tam = self.paneles.osd.medir(arbol, (area.ancho, area.alto), &self.paneles.a, &mut self.recursos, escala_c, momento);
        let lugar = self.ajustes.texto("indicador.lugar").and_then(lamina::lugar).unwrap_or(lamina::Lugar { h: 1, v: 2 });
        let x = lamina::medida(self.ajustes.texto("indicador.x").unwrap_or("0"), area.ancho, escala_c);
        let y = lamina::medida(self.ajustes.texto("indicador.y").unwrap_or("80"), area.alto, escala_c);
        let r = lamina::situar(area, tam, lugar, x, y);
        let puesta = Puesta {
            nombre: "indicador",
            pantalla,
            nivel: Nivel::Encima,
            desenfoque: self.ajustes.texto("indicador.difuminar") == Some("si"),
            entrada: false,
        };
        self.paneles.osd.poner(r, puesta, &mut self.capas, &mut self.danos, &mut self.recursos, momento);
    }

    /// Indica lo que la configuración dice que cambió.
    fn indicar_cambios(&mut self, momento: u64) {
        let t = |k: &str| self.ajustes.texto(k).unwrap_or("").to_string();
        let ahora = [t("sonido.volumen"), t("sonido.silencio"), t("pantalla.brillo"), t("teclado.activa")];
        let antes = self.paneles.conocido.replace(ahora.clone());
        let Some(antes) = antes else { return };
        for (i, cual) in ["volumen", "silencio", "brillo", "distribucion"].into_iter().enumerate() {
            if antes[i] != ahora[i] && indicador::puesto(&self.ajustes, cual) {
                self.indicar(cual, None, momento);
            }
        }
    }

    /// El micrófono y el brillo sin configuración no se anotan: llegan por su tecla.
    pub(super) fn indicador_de_tecla(&mut self, a: &teclado::Accion) {
        let cual = match a {
            teclado::Accion::Microfono => "microfono",
            _ => return,
        };
        if indicador::puesto(&self.ajustes, cual) {
            self.indicar(cual, None, ahora());
        }
    }

    fn mostrar_candidatas(&mut self, momento: u64) {
        let panel = self.teclado.panel().filter(|_| self.cerrojo.is_none());
        let ahora = panel.as_ref().map(|p| (p.preedicion.clone(), p.candidatas.clone(), p.elegida));
        if ahora == self.paneles.panel {
            return;
        }
        self.paneles.panel = ahora;
        let Some(panel) = panel else {
            self.paneles.candidatas.quitar(&mut self.capas, &mut self.danos, momento);
            return;
        };
        let escala_c = self.escala_de_paneles();
        let pantalla = self.pantalla_pedida(self.ajustes.texto("candidatas.monitor").unwrap_or("principal"));
        let area = if pantalla == 0 { self.gestor.area_principal() } else { self.gestor.pantalla_de(pantalla) };
        let arbol = indicador::candidatas(&self.paneles.a, &panel);
        let tam = self.paneles.candidatas.medir(arbol, (area.ancho, area.alto), &self.paneles.a, &mut self.recursos, escala_c, momento);
        let lugar = self.ajustes.texto("candidatas.lugar").and_then(lamina::lugar).unwrap_or(lamina::Lugar { h: 1, v: 2 });
        let x = lamina::medida(self.ajustes.texto("candidatas.x").unwrap_or("0"), area.ancho, escala_c);
        let y = lamina::medida(self.ajustes.texto("candidatas.y").unwrap_or("16"), area.alto, escala_c);
        let r = lamina::situar(area, tam, lugar, x, y);
        let puesta = Puesta { nombre: "candidatas", pantalla, nivel: Nivel::Encima, desenfoque: false, entrada: false };
        self.paneles.candidatas.poner(r, puesta, &mut self.capas, &mut self.danos, &mut self.recursos, momento);
    }

    // La vuelta.

    /// Lo que las reglas de avisos pidieron hacer.
    fn paneles_activos(&mut self, s: &mut Servidor) {
        for a in core::mem::take(&mut self.paneles.de_reglas) {
            self.hacer(s, &a);
        }
        for (dueno, orden, sigue) in core::mem::take(&mut self.paneles.por_pedir) {
            self.pedir_orden(s, dueno, &orden, sigue);
        }
    }

    /// Pone al día las capas de los paneles. Sin cambios no hace nada.
    pub(super) fn paneles_al_dia(&mut self, s: &mut Servidor) {
        let momento = ahora();
        self.paneles_activos(s);
        match &mut self.menu {
            Some((_, m)) if m.sucio => {
                m.sucio = false;
                let escala_c = self.estilo.escala_c;
                let rect = m.armar(&mut self.recursos, self.estilo.escala, escala_c, momento);
                let nivel = if m.a.texto(&format!("{}.capa", m.tipo)) == Some("arriba") { Nivel::Arriba } else { Nivel::Encima };
                let desenfoque = match m.a.texto(&format!("{}.difuminar", m.tipo)) {
                    Some("si") => true,
                    Some("no") => false,
                    _ => self.estilo.desenfoque,
                };
                let pantalla = self.gestor.vista_en(m.rect.x + m.rect.ancho / 2, m.rect.y + m.rect.alto / 2).unwrap_or(0);
                let puesta = Puesta { nombre: m.tipo, pantalla, nivel, desenfoque, entrada: true };
                m.lamina.poner(rect, puesta, &mut self.capas, &mut self.danos, &mut self.recursos, momento);
                self.paneles.menu_puesto = true;
            }
            Some(_) => {}
            None => self.quitar_capa_del_menu(),
        }
        if self.avisos.caducar(momento) {
            self.paneles.centro_sucio = true;
        }
        if core::mem::take(&mut self.avisos.sucio) {
            self.mostrar_avisos(momento);
            self.paneles.centro_sucio = true;
            // Los que esperaban empiezan a contar.
            self.avisos.caducar(momento);
        }
        self.decir_cerrados();
        if core::mem::take(&mut self.paneles.centro_sucio) {
            self.mostrar_centro(momento);
        }
        self.mostrar_candidatas(momento);
        let fijas = (self.teclado.bloqueo_mayusculas(), self.teclado.bloqueo_numerico());
        if self.paneles.teclas_fijas.replace(fijas).is_some_and(|a| a != fijas) && indicador::puesto(&self.ajustes, "bloqueos") {
            self.indicar("bloqueos", None, momento);
        }
        if self.paneles.indicacion.as_ref().is_some_and(|i| i.1 <= momento) {
            self.paneles.indicacion = None;
            self.mostrar_indicador("", momento);
        }
        self.inactividad_al_dia(s, momento);
        self.bloqueo_al_dia(momento);
        self.widgets_al_dia(momento);
        self.paneles_activos(s);
        self.animar_paneles(momento);
    }

    fn animar_paneles(&mut self, momento: u64) {
        // Con un cuadro en camino, lo que se pintara no se vería.
        if self.pantalla.mostrando() || self.pantalla.apagada() {
            return;
        }
        let laminas = self
            .menu
            .as_mut()
            .map(|m| &mut m.1.lamina)
            .into_iter()
            .chain(self.paneles.laminas_avisos.iter_mut().map(|l| &mut l.1))
            .chain(self.paneles.centro.as_mut())
            .chain(self.paneles.laminas_widgets.iter_mut().map(|p| &mut p.lamina))
            .chain([&mut self.paneles.osd, &mut self.paneles.candidatas, &mut self.paneles.ocultos]);
        for l in laminas {
            l.avanzar(&mut self.capas, &mut self.danos, &mut self.recursos, momento);
        }
    }

    /// Cuándo hay que volver por los paneles, si antes del vistazo de siempre.
    pub(super) fn plazo_de_paneles(&self) -> Option<u64> {
        let momento = ahora();
        let animando = self
            .menu
            .iter()
            .map(|m| &m.1.lamina)
            .chain(self.paneles.laminas_avisos.iter().map(|l| &l.1))
            .chain(self.paneles.laminas_widgets.iter().map(|p| &p.lamina))
            .chain([&self.paneles.osd])
            .any(|l| l.puesta && l.vista.en_marcha())
            || self.paneles.pantallas_bloqueo.iter().any(bloqueo::Pantalla::en_marcha);
        [
            animando.then(|| momento + 16_000_000),
            self.avisos.plazo(),
            self.paneles.indicacion.as_ref().map(|i| i.1),
            self.paneles.inactividad.plazo(),
            self.paneles.fallo_hasta,
            self.plazo_de_widgets(),
        ]
        .into_iter()
        .flatten()
        // Lo que ya pasó y no se hizo (algo lo detiene) no adelanta la vuelta.
        .filter(|t| *t > momento)
        .min()
    }
}
