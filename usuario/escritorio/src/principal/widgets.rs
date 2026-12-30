//! Los widgets en el bucle: sus variables, sus capas y lo que se hace con el
//! ratón y las teclas sobre ellos.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use aspecto::arbol::Nodo;
use biblioteca as nv;
use dibujo::Rect;
use entorno::servidor::Servidor;
use entorno::terminal::{Tecla, tecla};
use usb::boton;

use crate::capas::Nivel;
use crate::lamina::{self, Lamina, Puesta};
use crate::widgets::Zona;
use crate::widgets::expresiones::Valor;

use super::barra::cambiar_imagen;
use super::ordenes::Dueno;
use super::{Escritorio, SucesoDeCapa, ahora};

const CAPA_WIDGETS: u64 = 5000;
/// La clave de la caja de un widget en su árbol.
const CAJA: u64 = u64::MAX;
const LETRAS: usize = 256;

const DIAS: [&str; 7] = ["lunes", "martes", "miércoles", "jueves", "viernes", "sábado", "domingo"];
const MESES: [&str; 12] =
    ["enero", "febrero", "marzo", "abril", "mayo", "junio", "julio", "agosto", "septiembre", "octubre", "noviembre", "diciembre"];

/// Un widget puesto en una pantalla.
pub(super) struct WidgetPuesto {
    pub(super) nombre: String,
    pub(super) vista: usize,
    pub(super) lamina: Lamina,
    pub(super) zonas: Vec<Zona>,
    arbol: Nodo,
    /// La configuración con que se armó.
    sello: u64,
    /// El nivel, el difuminado y el ratón con que se puso.
    como: Option<(Nivel, bool, bool)>,
}

/// Lo de la máquina, tomado de una vez para evaluar con ello.
pub(super) struct Foto(Vec<(&'static str, Valor)>);

impl Foto {
    pub(super) fn de(&self, nombre: &str) -> Option<Valor> {
        let nombre = if nombre == "cpu" { "procesador" } else { nombre };
        self.0.iter().find(|v| v.0 == nombre).map(|v| v.1.clone())
    }
}

impl Escritorio {
    pub(super) fn foto(&self) -> Foto {
        let mut v: Vec<(&'static str, Valor)> = Vec::with_capacity(32);
        let texto = |t: &str| Valor::Texto(String::from(t));
        let dos = |n: u8| Valor::Texto(format!("{n:02}"));
        let pared = nv::tiempo::pared();
        if pared > 0 {
            let local = pared + i64::from(self.estilo.zona) * 60_000_000_000;
            let f = self.ahora_local(pared);
            // El día 0 fue jueves.
            let semana = (local.div_euclid(86_400_000_000_000) + 3).rem_euclid(7) as usize;
            let mes = usize::from(f.mes.clamp(1, 12)) - 1;
            v.extend([
                ("hora", dos(f.hora)),
                ("hora12", Valor::Texto(format!("{}", (f.hora + 11) % 12 + 1))),
                ("ampm", texto(if f.hora < 12 { "a. m." } else { "p. m." })),
                ("minutos", dos(f.minuto)),
                ("segundos", dos(f.segundo)),
                ("reloj", Valor::Texto(format!("{:02}:{:02}", f.hora, f.minuto))),
                ("fecha", Valor::Texto(format!("{:02}/{:02}/{}", f.dia, f.mes, f.anio))),
                ("fecha_larga", Valor::Texto(format!("{} {} de {}", DIAS[semana], f.dia, MESES[mes]))),
                ("dia", texto(DIAS[semana])),
                ("dia_semana", Valor::Num(semana as f64)),
                ("dia_del_mes", Valor::Num(f64::from(f.dia))),
                ("mes", Valor::Num(f64::from(f.mes))),
                ("mes_nombre", texto(MESES[mes])),
                ("anio", Valor::Num(f64::from(f.anio))),
            ]);
        }
        if let Some(e) = &self.barras.datos.estado {
            let usada = e.memoria_total.saturating_sub(e.memoria_libre);
            v.push(("memoria", Valor::Num((u128::from(usada) * 100 / u128::from(e.memoria_total.max(1))) as f64)));
            v.push(("procesador", Valor::Num(e.uso as f64)));
        }
        let titulo = self.gestor.foco().and_then(|f| self.gestor.ventana(f)).map_or("", |w| w.titulo.as_str());
        v.extend([
            ("titulo", texto(titulo)),
            ("espacio", Valor::Num((self.gestor.actual + 1) as f64)),
            ("ventanas", Valor::Num(self.gestor.cuantas() as f64)),
            ("persona", texto(self.paneles.persona())),
            ("maquina", texto(self.ajustes.texto("red.nombre").filter(|n| !n.is_empty()).unwrap_or("nuvarok"))),
            ("distribucion", texto(self.ajustes.texto("teclado.activa").unwrap_or(""))),
            ("mayus", Valor::Si(self.teclado.bloqueo_mayusculas())),
            ("num", Valor::Si(self.teclado.bloqueo_numerico())),
            ("volumen", Valor::Num(self.ajustes.entero("sonido.volumen", 0) as f64)),
            ("silencio", Valor::Si(self.ajustes.si("sonido.silencio", false))),
            ("brillo", Valor::Num(self.ajustes.entero("pantalla.brillo", 0) as f64)),
        ]);
        Foto(v)
    }

    /// Las partes de widgets que otro panel pone dentro de lo suyo.
    pub(super) fn partes_sueltas(&mut self, nombres: &[String], zonas: &mut Vec<Zona>) -> Vec<Nodo> {
        let foto = self.foto();
        self.paneles.widgets.sueltas(&self.paneles.a, nombres, &|n| foto.de(n), zonas)
    }

    /// Pide lo que toca, y rehace los que cambiaron. Sin ninguno abierto no hace
    /// nada.
    pub(super) fn widgets_al_dia(&mut self, momento: u64) {
        let abiertos = self.paneles.widgets.hay_abiertos() || self.paneles.centro_abierto() || self.cerrojo.is_some();
        if !abiertos && self.paneles.laminas_widgets.is_empty() {
            return;
        }
        let segundo = nv::tiempo::pared() / 1_000_000_000;
        let pasa = segundo != self.paneles.segundo;
        let w = &self.paneles.widgets;
        let mut toca: Vec<usize> = (0..w.variables.len())
            .filter(|&i| {
                let v = &w.variables[i];
                let su_hora = match v.clase.as_str() {
                    "orden" => v.proxima == 0,
                    "intervalo" => momento >= v.proxima,
                    "continua" => !v.corriendo && momento >= v.proxima,
                    _ => false,
                };
                su_hora && !v.orden.is_empty()
            })
            .collect();
        if abiertos && (pasa || !toca.is_empty()) {
            let foto = self.foto();
            let sistema = |n: &str| foto.de(n);
            let w = &self.paneles.widgets;
            toca.retain(|&i| w.atendida(&w.variables[i], &sistema));
            for i in toca {
                let v = &mut self.paneles.widgets.variables[i];
                let continua = v.clase == "continua";
                v.corriendo = true;
                v.proxima = if v.clase == "intervalo" { momento + v.cada_ns } else { u64::MAX };
                self.paneles.por_pedir.push((Dueno::Widget(v.nombre.clone()), v.orden.clone(), continua));
            }
            if pasa {
                self.paneles.segundo = segundo;
                self.paneles.widgets.muestrear(&self.paneles.a, &sistema);
            }
        }
        if core::mem::take(&mut self.paneles.widgets_sucios) || pasa {
            self.mostrar_widgets(momento);
            self.paneles.refrescar_centro();
        }
    }

    pub(super) fn plazo_de_widgets(&self) -> Option<u64> {
        let abiertos = self.paneles.widgets.hay_abiertos();
        let variables = self.paneles.widgets.variables.iter().filter(|v| abiertos && v.clase == "intervalo").map(|v| v.proxima);
        variables.chain(self.plazo_de_barras()).min()
    }

    fn mostrar_widgets(&mut self, momento: u64) {
        let foto = self.foto();
        let sistema = |n: &str| foto.de(n);
        let escala_c = self.escala_de_paneles();
        let sello = self.paneles.a.sello();
        let mut antes = core::mem::take(&mut self.paneles.laminas_widgets);
        let lista = self.paneles.widgets.lista.clone();
        let mut puestos = Vec::new();
        for (i, w) in lista.iter().enumerate() {
            if !self.paneles.widgets.visible(w, &sistema) {
                continue;
            }
            for vista in lamina::pantallas(&w.monitor, self.gestor.vistas(), self.gestor.vista_activa()) {
                let mut zonas = Vec::new();
                let Some(mut arbol) = self.paneles.widgets.arbol(&self.paneles.a, &w.nombre, &sistema, &mut zonas) else { continue };
                if let Some(caja) = arbol.hijos.first_mut() {
                    caja.clave = CAJA;
                }
                let nivel = match w.capa.as_str() {
                    "fondo" => Nivel::Fondo,
                    "arriba" => Nivel::Arriba,
                    "encima" => Nivel::Encima,
                    _ => Nivel::Abajo,
                };
                let area = if vista == 0 && nivel <= Nivel::Abajo { self.gestor.area_principal() } else { self.gestor.pantalla_de(vista) };
                let previo = antes.iter().position(|p| p.nombre == w.nombre && p.vista == vista).map(|p| antes.swap_remove(p));
                let mut p = previo.unwrap_or_else(|| WidgetPuesto {
                    nombre: w.nombre.clone(),
                    vista,
                    lamina: Lamina::nueva(CAPA_WIDGETS + (i * 16 + vista % 16) as u64),
                    zonas: Vec::new(),
                    arbol: Nodo::default(),
                    sello: 0,
                    como: None,
                });
                p.zonas = zonas;
                if p.lamina.puesta && p.sello == sello && p.arbol == arbol {
                    puestos.push(p);
                    continue;
                }
                (p.arbol, p.sello) = (arbol.clone(), sello);
                let tam = p.lamina.medir(arbol, (area.ancho, area.alto), &self.paneles.a, &mut self.recursos, escala_c, momento);
                let dentro = p.lamina.vista.rect_de(CAJA).unwrap_or_default();
                let lugar = lamina::lugar(&w.lugar).unwrap_or(lamina::Lugar { h: 0, v: 0 });
                let x = lamina::medida(&w.x, area.ancho, escala_c);
                let y = lamina::medida(&w.y, area.alto, escala_c);
                let r = lamina::situar(area, (dentro.ancho, dentro.alto), lugar, x, y);
                let nombre = format!("widget.{}", w.nombre);
                let puesta = Puesta { nombre: &nombre, pantalla: vista, nivel, desenfoque: w.difuminar, entrada: w.raton };
                let r = Rect::nuevo(r.x - dentro.x, r.y - dentro.y, tam.0, tam.1);
                // En su mismo sitio, solo se ensucia lo que se ve distinto.
                let como = Some((nivel, w.difuminar, w.raton));
                let misma = p.lamina.puesta && p.como == como && p.lamina.rect == r;
                p.como = como;
                match misma.then(|| lamina::imagen(&mut p.lamina.vista, &mut self.recursos, tam)).flatten() {
                    Some(nueva) => cambiar_imagen(&mut self.capas, &mut self.danos, p.lamina.id, nueva),
                    None => p.lamina.poner(r, puesta, &mut self.capas, &mut self.danos, &mut self.recursos, momento),
                }
                puestos.push(p);
            }
        }
        for mut p in antes {
            p.lamina.quitar(&mut self.capas, &mut self.danos, momento);
        }
        self.paneles.laminas_widgets = puestos;
    }

    /// Lo que escribió una orden de una variable o de una lista del lanzador.
    pub(super) fn orden_contestada_en_panel(&mut self, nombre: &str, texto: &str, terminada: bool) {
        if let Some(lista) = nombre.strip_prefix("lanzador:") {
            if terminada {
                self.lista_contestada(lista, texto);
            }
            return;
        }
        let momento = ahora();
        let Some(v) = self.paneles.widgets.variables.iter_mut().find(|v| v.nombre == nombre) else { return };
        let continua = v.clase == "continua";
        if terminada {
            v.corriendo = false;
            if continua {
                v.proxima = momento + v.cada_ns;
                if texto.is_empty() {
                    return;
                }
            }
        }
        if self.paneles.widgets.poner(nombre, texto.trim_end()) {
            self.paneles.widgets_sucios = true;
        }
    }

    pub(super) fn accion_de_widget(&mut self, p: &[&str]) {
        let hecho = match p {
            [como @ ("abrir" | "cerrar" | "alternar"), nombre] => self.paneles.widgets.abrir(nombre, como),
            ["cerrar_todo"] => {
                self.paneles.widgets.cerrar_todo();
                true
            }
            ["poner", nombre, resto @ ..] => {
                self.paneles.widgets.poner(nombre, &resto.join(" "));
                self.paneles.widgets.variables.iter().any(|v| v.nombre == *nombre)
            }
            _ => false,
        };
        if hecho {
            self.paneles.widgets_sucios = true;
        } else {
            self.aviso("Acción", &format!("no se entiende «widget {}»", p.join(" ")));
        }
    }

    pub(super) fn raton_en_widget(&mut self, s: &mut Servidor, id: u64, x: i32, y: i32, suceso: SucesoDeCapa) {
        let Some(p) = self.paneles.laminas_widgets.iter().find(|p| p.lamina.id == id) else { return };
        // Arrastrando un deslizador se sigue con él aunque el puntero salga.
        let clave = self.paneles.tomando.filter(|t| t.0 == id).map(|t| t.1).or_else(|| p.lamina.vista.golpe(x, y));
        let Some(clave) = clave else { return };
        let zona = p.zonas.get((clave as usize).wrapping_sub(1)).cloned();
        if let (Some(zona), Some(rect)) = (zona, p.lamina.vista.rect_de(clave)) {
            self.raton_en_zona(s, (id, clave), &zona, rect, (x, y), suceso);
        }
    }

    pub(super) fn raton_en_zona(
        &mut self,
        s: &mut Servidor,
        sitio: (u64, u64),
        zona: &Zona,
        rect: Rect,
        en: (i32, i32),
        suceso: SucesoDeCapa,
    ) {
        match suceso {
            SucesoDeCapa::Apretar(b) => {
                if b == boton::IZQUIERDO {
                    if zona.deslizador.is_some() {
                        self.paneles.tomando = Some((sitio.0, sitio.1, i32::MIN));
                        self.deslizar(s, zona, rect, en);
                        return;
                    }
                    if let Some(marcada) = zona.casilla {
                        let (a, valor) = if !marcada {
                            (&zona.al_cambiar, "si")
                        } else if zona.al_desmarcar.is_empty() {
                            (&zona.al_cambiar, "no")
                        } else {
                            (&zona.al_desmarcar, "no")
                        };
                        self.hacer_con(s, a, valor);
                    }
                    if let Some(campo) = &zona.campo {
                        self.paneles.enfocar_campo(campo, self.gestor.foco());
                    }
                    self.hacer_con(s, &zona.accion, "");
                } else if b == boton::MEDIO {
                    self.hacer_con(s, &zona.medio, "");
                } else {
                    self.hacer_con(s, &zona.derecho, "");
                }
                self.paneles.widgets_sucios = true;
            }
            SucesoDeCapa::Mover if self.paneles.tomando.is_some_and(|t| (t.0, t.1) == sitio) => {
                if self.botones & boton::IZQUIERDO != 0 {
                    self.deslizar(s, zona, rect, en);
                } else {
                    self.paneles.tomando = None;
                }
            }
            SucesoDeCapa::Soltar(_) => self.paneles.tomando = None,
            SucesoDeCapa::Rueda(n) if n != 0 => {
                let a = if n > 0 { &zona.rueda_arriba } else { &zona.rueda_abajo };
                self.hacer_con(s, a, "");
            }
            _ => {}
        }
    }

    fn deslizar(&mut self, s: &mut Servidor, zona: &Zona, rect: Rect, en: (i32, i32)) {
        let Some((min, max, vertical)) = zona.deslizador else { return };
        let (van, largo) = if vertical { (rect.abajo() - en.1, rect.alto) } else { (en.0 - rect.x, rect.ancho) };
        let largo = i64::from(largo.max(1));
        let v = (i64::from(min) + (i64::from(van).clamp(0, largo) * i64::from(max - min) + largo / 2) / largo) as i32;
        // Solo cuando cambia: no se corre una orden por cada punto recorrido.
        if let Some(t) = &mut self.paneles.tomando {
            if t.2 == v {
                return;
            }
            t.2 = v;
        }
        self.hacer_con(s, &zona.al_cambiar, &v.to_string());
    }

    fn hacer_con(&mut self, s: &mut Servidor, accion: &str, valor: &str) {
        if !accion.is_empty() {
            let a = accion.replace("{}", valor);
            self.hacer(s, &a);
        }
    }

    pub(super) fn tecla_en_campo(&mut self, s: &mut Servidor, t: &Tecla) {
        let Some(campo) = self.paneles.widgets.enfocado.clone() else { return };
        self.paneles.widgets_sucios = true;
        if t.codigo == tecla::ESCAPE {
            self.paneles.widgets.enfocado = None;
            return;
        }
        if t.es_entrar() {
            let escrito = self.paneles.widgets.escrito.get(&campo).cloned().unwrap_or_default();
            let zona = self
                .paneles
                .laminas_widgets
                .iter()
                .flat_map(|p| &p.zonas)
                .chain(&self.paneles.zonas_centro)
                .find(|z| z.campo.as_deref() == Some(&campo))
                .map(|z| z.al_cambiar.clone());
            if let Some(a) = zona {
                self.hacer_con(s, &a, &escrito);
            }
            return;
        }
        let texto = self.paneles.widgets.escrito.entry(campo).or_default();
        if t.codigo == tecla::RETROCESO {
            texto.pop();
        } else if let (Some(c), false, false) = (t.caracter, t.ctrl, t.alt)
            && !c.is_control()
            && texto.chars().count() < LETRAS
        {
            texto.push(c);
        }
    }
}
