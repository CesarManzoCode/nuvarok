//! Los efectos de la pantalla entera en el bucle: los fondos, el acercamiento,
//! los filtros y la luz por hora, el sombreador, el puntero, y lo que avanza en
//! cada cuadro. Lo que está apagado no guarda nada ni despierta.

use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use aspecto::Recursos;
use aspecto::valores;
use biblioteca as nv;
use dibujo::Rect;
use dibujo::filtros::Filtro;
use dibujo::vidrios::{Toque, Variante};
use entorno::ajustes::Ajustes;
use entorno::servidor::Servidor;
use nv::Canal;

use super::{CLAVE_FONDO, Escritorio, ahora, despertar_con};
use crate::animaciones::{Animacion, Animaciones, entre};
use crate::atajos;
use crate::compositor::{Remate, con_sombra};
use crate::cursor::{self, FORMAS, Forma, LADO, Vestido};
use crate::efectos::Estados;
use crate::estilo::Estilo;
use crate::fondo::{Donde, Fondos};
use crate::gestor::Item;
use crate::sombreador::Programa;
use crate::tono::Matiz;

const NS: u64 = 1_000_000_000;
/// Cada cuánto avanza lo que se mueve solo y despacio, y cuánto antes vale si ya se está
/// dibujando.
const DESPACIO: u64 = 30_000_000;
const HOLGURA_DESPACIO: u64 = 2_000_000;
/// El blanco que no cambia nada.
const NEUTRA: u32 = 6500;
/// Clics y pasos del puntero que se recuerdan.
const MAX_TOQUES: usize = 16;
/// Lo que el puntero avanza para dejar otro aro.
const PASO_DE_TOQUE: i32 = 24;

/// El color del blanco según su temperatura, junto al de 6500 K, en 65536 = igual:
/// la luz de un cuerpo negro vista por el ojo y llevada a la pantalla.
const BLANCOS: [(u32, [u32; 3]); 20] = [
    (1000, [65536, 13390, 0]),
    (1500, [65536, 27985, 0]),
    (2000, [65536, 36866, 7192]),
    (2500, [65536, 43347, 19345]),
    (3000, [65536, 48367, 28139]),
    (3500, [65536, 52379, 35684]),
    (4000, [65536, 55650, 42300]),
    (4500, [65536, 58356, 48135]),
    (5000, [65536, 60618, 53295]),
    (5500, [65536, 62526, 57867]),
    (6000, [65536, 64147, 61925]),
    (6500, [65536, 65536, 65536]),
    (7000, [62466, 63606, 65536]),
    (8000, [57865, 60638, 65536]),
    (9000, [54607, 58471, 65536]),
    (10000, [52198, 56829, 65536]),
    (12000, [48905, 54521, 65536]),
    (14000, [46783, 52990, 65536]),
    (17000, [44740, 51481, 65536]),
    (20000, [43431, 50494, 65536]),
];

fn blanco(kelvin: u32) -> [u32; 3] {
    let k = kelvin.clamp(1000, 20_000);
    let i = BLANCOS.iter().rposition(|b| b.0 <= k).unwrap_or(0).min(BLANCOS.len() - 2);
    let ((ka, a), (kb, b)) = (BLANCOS[i], BLANCOS[i + 1]);
    core::array::from_fn(|c| {
        let (a, b) = (i64::from(a[c]), i64::from(b[c]));
        (a + (b - a) * i64::from(k - ka) / i64::from(kb - ka)) as u32
    })
}

/// `[luz_nocturna.NOMBRE]`.
struct Perfil {
    nombre: String,
    /// Minutos desde medianoche.
    hora: u32,
    luz: (u32, u32),
    transicion: u64,
    accion: String,
}

/// La temperatura y la luz (en tanto por ciento) de la pantalla.
#[derive(Default)]
struct Luz {
    perfiles: Vec<Perfil>,
    /// Lo de `[filtro]`, si no hay perfiles.
    general: (u32, u32),
    maxima: u32,
    /// Cuál rige; `None` hasta mirar la hora.
    rige: Option<usize>,
    /// Lo puesto con una acción, hasta que cambie el perfil.
    a_mano: (Option<u32>, Option<u32>),
    ahora: (u32, u32),
    desde: (u32, u32),
    hasta: (u32, u32),
    inicio: u64,
    ns: u64,
    /// El cambio es de un perfil: va a paso igual.
    de_perfil: bool,
    animacion: Option<Rc<Animacion>>,
}

impl Luz {
    fn configurar(&mut self, a: &Ajustes, animacion: Option<Rc<Animacion>>, problemas: &mut Vec<String>) {
        let numero = |v: i64, menor: i64, mayor: i64| v.clamp(menor, mayor) as u32;
        let temperatura = match numero(a.entero("filtro.temperatura", 0), 0, 20_000) {
            0 => NEUTRA,
            t => t.max(1000),
        };
        self.maxima = numero(a.entero("filtro.gama_maxima", 100), 0, 200);
        self.general = (temperatura, numero(a.entero("filtro.gama", 100), 0, 200));
        self.animacion = animacion;
        let antes = self.rige.and_then(|i| self.perfiles.get(i)).map(|p| p.nombre.clone());
        self.perfiles.clear();
        for n in a.objetos("luz_nocturna") {
            let o = a.objeto("luz_nocturna", n, "");
            let Some(hora) = o.texto("hora").and_then(minutos) else {
                problemas.push(format!("luz_nocturna.{}.hora: falta una hora como 21:30", n));
                continue;
            };
            let k = if o.si("identidad", false) { NEUTRA } else { numero(o.entero("temperatura", 6000), 1000, 20_000) };
            self.perfiles.push(Perfil {
                nombre: String::from(n),
                hora,
                luz: (k, numero(o.entero("gama", 100), 0, 200)),
                transicion: u64::from(numero(o.entero("transicion", 0), 0, 7_200_000)) * 1_000_000,
                accion: String::from(o.texto("al_activarse").unwrap_or("").trim()),
            });
        }
        self.perfiles.sort_by_key(|p| p.hora);
        // El mismo perfil sigue rigiendo: no se vuelve a estrenar.
        self.rige = antes.and_then(|n| self.perfiles.iter().position(|p| p.nombre == n));
    }

    /// Lo que debería verse.
    fn toca(&self) -> (u32, u32) {
        let (k, g) = self.rige.and_then(|i| self.perfiles.get(i)).map_or(self.general, |p| p.luz);
        (self.a_mano.0.unwrap_or(k), self.a_mano.1.unwrap_or(g).min(self.maxima))
    }

    /// Mira la hora y adelanta el cambio. Da lo que hay que hacer si empezó un perfil.
    fn mirar(&mut self, zona: i32, momento: u64) -> Option<String> {
        let mut accion = None;
        let mut transicion = None;
        if !self.perfiles.is_empty() {
            let m = ((nv::tiempo::pared() / 60_000_000_000 + i64::from(zona)).rem_euclid(1440)) as u32;
            // El último que ya empezó hoy; antes del primero, el último de ayer.
            let rige = self.perfiles.iter().rposition(|p| p.hora <= m).unwrap_or(self.perfiles.len() - 1);
            if self.rige != Some(rige) {
                let estrena = self.rige.is_some();
                self.rige = Some(rige);
                let p = &self.perfiles[rige];
                if estrena {
                    self.a_mano = (None, None);
                    transicion = Some(p.transicion);
                    accion = Some(p.accion.clone()).filter(|a| !a.is_empty());
                }
            }
        }
        let hasta = self.toca();
        if self.ahora.0 == 0 {
            // Recién empezado, de golpe.
            (self.ahora, self.desde, self.hasta) = (hasta, hasta, hasta);
        }
        if hasta != self.hasta {
            (self.desde, self.hasta, self.inicio) = (self.ahora, hasta, momento);
            self.de_perfil = transicion.is_some();
            self.ns = transicion.unwrap_or_else(|| self.animacion.as_ref().map_or(0, |a| a.ns));
        }
        if self.ahora != self.hasta {
            let van = momento.saturating_sub(self.inicio);
            self.ahora = if van >= self.ns {
                self.hasta
            } else {
                let igual = (u128::from(van) * 65536 / u128::from(self.ns)) as i32;
                let suya = self.animacion.as_ref().filter(|_| !self.de_perfil);
                let p = suya.map_or(igual, |a| a.progreso(self.inicio, momento).0).clamp(0, 65536);
                let en = |a: u32, b: u32| entre(a as i32, b as i32, p) as u32;
                // De diez en diez: menos no se nota y cada cambio cuesta.
                (en(self.desde.0, self.hasta.0) / 10 * 10, en(self.desde.1, self.hasta.1))
            };
        }
        accion
    }

    fn canales(&self) -> [u32; 3] {
        let (k, g) = self.ahora;
        if (k, g) == (NEUTRA, 100) || k == 0 {
            return [65536; 3];
        }
        blanco(k).map(|c| c * g / 100)
    }

    fn plazo(&self, momento: u64) -> Option<u64> {
        // Las largas avanzan con el vistazo de siempre.
        (self.ahora != self.hasta && self.ns < 60 * NS).then(|| momento + 16_000_000)
    }
}

/// `21:30` en minutos.
fn minutos(t: &str) -> Option<u32> {
    let (h, m) = t.trim().split_once(':')?;
    let (h, m) = (h.trim().parse::<u32>().ok()?, m.trim().parse::<u32>().ok()?);
    (h < 24 && m < 60).then_some(h * 60 + m)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Seguir {
    #[default]
    Proporcional,
    Centrado,
    Orilla,
}

/// Lo que se acerca la pantalla donde está el puntero. 65536 = nada.
struct Acercar {
    actual: i32,
    desde: i32,
    hasta: i32,
    inicio: u64,
    /// Lo que dice la configuración.
    general: i32,
    paso: i32,
    seguir: Seguir,
    suave: bool,
    animacion: Option<Rc<Animacion>>,
    vista: usize,
    esquina: (i64, i64),
}

impl Default for Acercar {
    fn default() -> Acercar {
        Acercar {
            actual: 65536,
            desde: 65536,
            hasta: 65536,
            inicio: 0,
            general: 65536,
            paso: 32768,
            seguir: Seguir::Proporcional,
            suave: true,
            animacion: None,
            vista: 0,
            esquina: (0, 0),
        }
    }
}

impl Acercar {
    fn poner(&mut self, factor: i32, momento: u64) {
        let factor = factor.clamp(65536, 10 * 65536);
        if factor != self.hasta {
            (self.desde, self.hasta, self.inicio) = (self.actual, factor, momento);
        }
    }

    /// Adelanta el cambio y corre la vista tras el puntero. `true` si sigue.
    fn mirar(&mut self, vista: usize, pantalla: Rect, puntero: (i32, i32), momento: u64) -> bool {
        if self.actual != self.hasta {
            let (p, llego) = self.animacion.as_ref().map_or((65536, true), |a| a.progreso(self.inicio, momento));
            self.actual = if llego { self.hasta } else { entre(self.desde, self.hasta, p).max(65536) };
        }
        if self.actual == 65536 {
            (self.vista, self.esquina) = (vista, (0, 0));
            return self.actual != self.hasta;
        }
        let otra = self.vista != vista;
        self.vista = vista;
        let f = i64::from(self.actual);
        let eje = |antes: i64, p: i32, largo: i32| {
            let (p, largo) = (i64::from(p.clamp(0, largo.max(1) - 1)) << 16, i64::from(largo) << 16);
            let visto = (largo << 16) / f;
            let v = match self.seguir {
                Seguir::Proporcional => p - (p << 16) / f,
                Seguir::Centrado => p - visto / 2,
                Seguir::Orilla if otra => p - visto / 2,
                // Con un poco de aire: se corre antes de que se salga.
                Seguir::Orilla => {
                    let aire = visto / 16;
                    antes.clamp(p + aire - visto, p - aire)
                }
            };
            v.clamp(0, largo - visto)
        };
        let (x, y) = (puntero.0 - pantalla.x, puntero.1 - pantalla.y);
        self.esquina = (eje(self.esquina.0, x, pantalla.ancho), eje(self.esquina.1, y, pantalla.alto));
        self.actual != self.hasta
    }
}

/// Cómo se ve el puntero y cuándo se oculta.
#[derive(Default)]
struct DelPuntero {
    vestido: Vestido,
    /// Las formas con imagen propia, ya a su medida.
    imagenes: Vec<(Forma, Vec<u32>, (u32, u32))>,
    escondido: bool,
    tras: u64,
    al_escribir: bool,
    /// Hasta que se mueva.
    oculto: bool,
    visto: (i32, i32),
    botones: u32,
    movido: u64,
}

impl DelPuntero {
    fn visible(&self, momento: u64) -> bool {
        !self.escondido && !self.oculto && (self.tras == 0 || momento < self.movido.saturating_add(self.tras))
    }
}

#[derive(Default)]
pub(super) struct DeEfectos {
    pub(super) estados: Estados,
    fondos: Fondos,
    /// El puerto despierta cuando el hilo avisa.
    vigilado: bool,
    luz: Luz,
    acercar: Acercar,
    puntero: DelPuntero,
    /// Los filtros están puestos, y quitados con una acción.
    con_filtro: bool,
    filtro_quitado: bool,
    filtro: Option<Filtro>,
    programa: Option<Programa>,
    /// Lo que dura un toque, y si también dejan rastro los pasos (0: no hay).
    dura_toque: u64,
    con_pasos: bool,
    toques: Vec<(i32, i32, u64)>,
    pub(super) toques_hoy: Vec<Toque>,
    /// Algo avanza en cada cuadro.
    pub(super) sigue: bool,
    /// Cuándo avanza otra vez lo que se mueve solo y despacio (0 = nada).
    despacio: u64,
    problemas: Vec<String>,
}

impl DeEfectos {
    /// Lee lo suyo. Lo que ya estaba cambiado a mano (acercar, quitar el filtro) sigue.
    pub(super) fn configurar(&mut self, a: &Ajustes, estilo: &Estilo, animaciones: &Animaciones, recursos: &mut Recursos) {
        self.problemas.clear();
        self.problemas.extend(estilo.efectos.problemas.iter().cloned());
        self.estados.configurar(&estilo.efectos, animaciones);
        self.fondos.configurar(a, animaciones.para("fondo"), recursos);
        self.luz.configurar(a, animaciones.para("filtro"), &mut self.problemas);

        let q16 = |clave: &str, fabrica: i64, menor: i64, mayor: i64| {
            (a.milesimas(clave, fabrica).clamp(menor, mayor) * 65536 / 1000) as i32
        };
        let z = &mut self.acercar;
        let general = q16("zoom.factor", 1000, 1000, 10_000);
        if general != z.general {
            z.general = general;
            z.poner(general, ahora());
        }
        z.paso = q16("zoom.paso", 500, 0, 10_000);
        z.suave = a.si("zoom.suave", true);
        z.seguir = match a.texto("zoom.seguimiento") {
            Some("centrado") => Seguir::Centrado,
            Some("orilla") => Seguir::Orilla,
            _ => Seguir::Proporcional,
        };
        z.animacion = animaciones.para("acercamiento");

        self.con_filtro = a.si("filtro.poner", true);
        self.filtro = match valores::filtro(a.texto("filtro.colores").unwrap_or("")) {
            Ok(f) => f.filter(|f| *f != Filtro::default()),
            Err(e) => {
                self.problemas.push(format!("filtro.colores: {}", e));
                None
            }
        };
        self.programa = None;
        if a.si("sombreador.poner", true)
            && let Some(t) = a.texto("sombreador.programa").filter(|t| !t.trim().is_empty())
        {
            match Programa::compilar(t) {
                Ok(p) => self.programa = Some(p).filter(|p| !p.vacio()),
                Err(e) => self.problemas.push(format!("sombreador.programa: {}", e)),
            }
        }

        let v = estilo.efectos.desenfoque.variante;
        let variante = if estilo.desenfoque { v } else { Variante::Ninguna };
        self.dura_toque = u64::from(variante.dura()) * 1_000_000;
        self.con_pasos = variante.sigue_al_puntero();
        if self.dura_toque == 0 {
            (self.toques, self.toques_hoy) = (Vec::new(), Vec::new());
        }

        let p = &mut self.puntero;
        let fabrica = Vestido::default();
        p.vestido = Vestido {
            tamano: a.texto("cursor.tamano").and_then(|t| t.trim().parse::<u32>().ok()).map(|t| t.clamp(1, LADO as u32)),
            claro: a.color("cursor.color", fabrica.claro),
            oscuro: a.color("cursor.borde", fabrica.oscuro),
            sombra: a.color("cursor.sombra", fabrica.sombra),
            alcance: a.entero("cursor.sombra_alcance", 3).clamp(0, 16) as i32,
        };
        p.escondido = !a.si("cursor.visible", true);
        p.tras = a.milesimas("cursor.ocultar_tras", 0).clamp(0, 3_600_000) as u64 * 1_000_000;
        p.al_escribir = a.si("cursor.ocultar_al_escribir", false);
        p.imagenes.clear();
        for n in a.objetos("forma") {
            if !FORMAS.iter().any(|f| f.0 == n) {
                let hay: Vec<&str> = FORMAS.iter().map(|f| f.0).collect();
                self.problemas.push(format!("forma.{}: no hay esa forma; las que hay: {}", n, hay.join(", ")));
            }
        }
    }

    /// La imagen de una forma del puntero y el punto que señala.
    pub(super) fn vestir(&self, forma: Forma, escala: i32) -> (Vec<u32>, (u32, u32)) {
        match self.puntero.imagenes.iter().find(|i| i.0 == forma) {
            Some(i) => (i.1.clone(), i.2),
            None => cursor::vestida(forma, escala, &self.puntero.vestido),
        }
    }

    /// Se pulsó una tecla.
    pub(super) fn al_teclear(&mut self) {
        self.puntero.oculto |= self.puntero.al_escribir;
    }

    /// Hay luz, filtros o temperatura que aplicar.
    fn filtra(&self) -> bool {
        self.con_filtro && !self.filtro_quitado
    }

    pub(super) fn matiz(&self, estilo: &Estilo) -> Matiz {
        let canales = if self.filtra() { self.luz.canales() } else { [65536; 3] };
        Matiz { brillo: estilo.brillo, gama: estilo.gama, canales }
    }

    /// Lo que se le hace a esa pantalla después de componerla.
    pub(super) fn remate(&self, vista: usize, momento: u64) -> Remate<'_> {
        let z = &self.acercar;
        let (factor, esquina) = if z.vista == vista { (z.actual, z.esquina) } else { (65536, (0, 0)) };
        Remate {
            factor,
            esquina,
            suave: z.suave,
            filtro: self.filtro.filter(|_| self.filtra()),
            programa: self.programa.as_ref(),
            ms: momento / 1_000_000,
        }
    }

    /// Cuándo hay que volver, si antes del vistazo de siempre. Lo que ya pasó no
    /// adelanta la vuelta: lo detiene algo.
    pub(super) fn plazo(&self, momento: u64) -> Option<u64> {
        let p = &self.puntero;
        let oculta = (p.tras != 0 && p.visible(momento)).then(|| p.movido.saturating_add(p.tras));
        // Con un cuadro en camino despierta antes la pantalla.
        let cuadro = self.sigue.then(|| momento + 4_000_000);
        let despacio = (self.despacio != 0).then_some(self.despacio);
        [despacio, self.fondos.plazo(momento), self.luz.plazo(momento), oculta, cuadro].into_iter().flatten().min().map(|t| t.max(momento + 1_000_000))
    }
}

impl Escritorio {
    /// Lo que se lee de la configuración para los efectos. Va tras `gestor.configurar`:
    /// usa sus animaciones.
    pub(super) fn configurar_efectos(&mut self) {
        self.capas.configurar(&self.ajustes, &self.gestor.animaciones, &mut self.danos);
        self.efectos.configurar(&self.ajustes, &self.estilo, &self.gestor.animaciones, &mut self.recursos);
        self.efectos.fondos.repintar();
        self.pantalla.dibujar_puntero(self.ajustes.texto("cursor.de_la_grafica") == Some("no"));
        self.lanzar_obrero();
        // Las imágenes del puntero llegan después; mientras, el de siempre.
        for (nombre, _) in FORMAS {
            let o = self.ajustes.objeto("forma", nombre, "");
            let Some(ruta) = o.texto("imagen").map(str::trim).filter(|r| !r.is_empty()) else { continue };
            let mut punta = o.texto("punta").unwrap_or("").split_whitespace().map(|v| v.parse::<u32>().unwrap_or(0).min(16_384));
            let punta = (punta.next().unwrap_or(0), punta.next().unwrap_or(0));
            self.efectos.fondos.pedir_puntero(nombre, ruta, punta, self.efectos.puntero.vestido.tamano);
        }
    }

    /// El hilo que abre imágenes, solo mientras haga falta.
    fn lanzar_obrero(&mut self) {
        let con_formas = FORMAS.iter().any(|f| {
            self.ajustes.objeto("forma", f.0, "").texto("imagen").is_some_and(|r| !r.trim().is_empty())
        });
        let hace_falta = self.efectos.fondos.con_imagenes() || con_formas;
        if !hace_falta {
            if self.efectos.fondos.canal().is_some() {
                self.por_cancelar.push(CLAVE_FONDO);
                self.efectos.fondos.soltar();
                self.efectos.vigilado = false;
            }
            return;
        }
        if self.efectos.fondos.canal().is_none() {
            match self.sesion.archivos.manija().duplicar_igual() {
                Ok(m) => self.efectos.fondos.lanzar(Canal::desde_manija(m), self.recursos.casa()),
                Err(e) => self.efectos.problemas.push(format!("no se podrán abrir imágenes: {}", e.nombre())),
            }
        }
    }

    /// Lo que no espera a un cuadro: lo que trajo el hilo, la hora y lo que se avisa.
    pub(super) fn efectos_al_dia(&mut self, s: &mut Servidor, momento: u64) {
        if self.efectos.fondos.canal().is_some() {
            if self.efectos.fondos.recoger(momento) {
                self.efectos.vigilado = false;
            }
            let llegaron = self.efectos.fondos.punteros();
            if !llegaron.is_empty() {
                for (nombre, imagen, punta) in llegaron {
                    let Some(f) = FORMAS.iter().find(|f| f.0 == nombre) else { continue };
                    let v = self.efectos.puntero.vestido;
                    let imagen = cursor::con_sombra(imagen, v.sombra, v.alcance);
                    self.efectos.puntero.imagenes.retain(|i| i.0 != f.1);
                    self.efectos.puntero.imagenes.push((f.1, imagen, punta));
                }
                self.vestir_puntero();
            }
            if !self.efectos.vigilado && let Some(c) = self.efectos.fondos.canal() {
                despertar_con(s, c, CLAVE_FONDO);
                self.efectos.vigilado = true;
            }
        }
        let accion = self.efectos.luz.mirar(self.estilo.zona, momento);
        if !self.pantalla.ocupado() {
            self.matizar();
        }
        if let Some(a) = accion {
            match atajos::accion(&a) {
                Ok(a) => self.ejecutar(s, a),
                Err(e) => self.aviso("Luz nocturna", &e),
            }
        }
        let mut problemas = core::mem::take(&mut self.efectos.problemas);
        problemas.append(&mut self.efectos.fondos.problemas);
        for p in problemas {
            self.aviso("Configuración", &p);
        }
    }

    /// Vuelve a poner la imagen de la forma que rige. La de un programa no cambia.
    pub(super) fn vestir_puntero(&mut self) {
        if self.forma != Forma::Propia {
            self.cursor = self.efectos.vestir(self.forma, self.estilo.escala);
        }
        self.pantalla.forma(&self.cursor.0, self.cursor.1);
        self.danos.agregar(self.puntero_dibujado);
    }

    /// Pone el puntero donde está, lo oculta si toca, y corre la vista acercada tras
    /// él. El dibujado por programa ensucia donde estaba y donde está.
    pub(super) fn llevar_puntero(&mut self, momento: u64) {
        let (x, y) = self.puntero;
        let p = &mut self.efectos.puntero;
        let movio = p.visto != (x, y);
        if movio {
            (p.visto, p.oculto) = ((x, y), false);
        }
        let apretado = self.botones & !p.botones != 0;
        if movio || p.botones != self.botones {
            (p.botones, p.movido) = (self.botones, momento);
        }
        if self.efectos.dura_toque != 0 {
            let lejos = self.efectos.toques.last().is_none_or(|t| (t.0 - x).abs().max((t.1 - y).abs()) >= PASO_DE_TOQUE);
            if apretado || (movio && self.efectos.con_pasos && lejos) {
                if self.efectos.toques.len() >= MAX_TOQUES {
                    self.efectos.toques.remove(0);
                }
                self.efectos.toques.push((x, y, momento));
            }
        }
        let vista = self.gestor.vista_en(x, y).unwrap_or(0);
        let pantalla = self.gestor.pantalla_de(vista);
        self.efectos.acercar.mirar(vista, pantalla, (x, y), momento);
        let de_la_principal = self.efectos.remate(0, momento);
        self.pantalla.acercar(de_la_principal.factor, de_la_principal.esquina);

        // El de la gráfica solo sale en la principal.
        let visible = self.efectos.puntero.visible(momento);
        let en_la_principal = vista == 0;
        if visible && en_la_principal {
            self.pantalla.mover_cursor(x, y);
        } else {
            self.pantalla.esconder_cursor();
        }
        let punta = self.cursor.1;
        let nuevo = if !visible || (en_la_principal && self.pantalla.puntero_de_la_grafica()) {
            Rect::default()
        } else {
            Rect::nuevo(x - punta.0 as i32, y - punta.1 as i32, LADO as i32, LADO as i32)
        };
        if nuevo != self.puntero_dibujado {
            self.danos.agregar(self.puntero_dibujado);
            self.danos.agregar(nuevo);
            self.puntero_dibujado = nuevo;
        }
    }

    /// Adelanta lo que se mueve y ensucia lo que cambia: las capas, los efectos de las
    /// ventanas, los vidrios vivos y los fondos.
    pub(super) fn animar_efectos(&mut self, momento: u64) {
        let vistas = self.gestor.vistas();
        let gestor = &self.gestor;
        self.capas.poner_pantallas((0..vistas).map(|i| (gestor.pantalla_de(i), gestor.completa_en(i))), &mut self.danos);
        let mut sigue = self.capas.animar(momento, &mut self.danos);
        let e = &mut self.efectos;
        sigue |= e.acercar.actual != e.acercar.hasta;
        // Lo que gira o fluye solo y despacio no se repinta en cada cuadro del monitor: entre
        // dos no se nota la diferencia, y lo demás se queda sin ese tiempo.
        let toca = momento.saturating_add(HOLGURA_DESPACIO) >= e.despacio;
        let mut despacio = false;

        if e.estados.activos() {
            e.estados.empezar();
            for i in 0..vistas {
                gestor.escena_de(i, momento, &mut self.items);
                let estilo = &self.estilo;
                // En las esquinas el borde se mete lo que su radio.
                let orla = |i: &Item| {
                    let v = if i.fantasma { gestor.fantasma(i.id) } else { gestor.ventana(i.id) };
                    v.map_or(0, |v| gestor.borde_de(v) + v.aspecto.radio.unwrap_or(estilo.radio).max(0) + 1)
                };
                sigue |= e.estados.mirar(&estilo.efectos, &self.items, momento, &mut self.danos, |r| con_sombra(estilo, r), orla, toca);
                despacio |= e.estados.despacio;
            }
            e.estados.terminar();
        }

        // Los vidrios que se mueven solos o por un toque.
        let habia = !e.toques_hoy.is_empty();
        e.toques.retain(|t| momento.saturating_sub(t.2) < e.dura_toque);
        e.toques_hoy.clear();
        e.toques_hoy.extend(e.toques.iter().map(|t| Toque { x: t.0, y: t.1, hace: (momento.saturating_sub(t.2) / 1_000_000) as u32 }));
        let variante = self.estilo.efectos.desenfoque.variante;
        let viva = self.estilo.desenfoque && variante.viva();
        let tocada = habia || !e.toques_hoy.is_empty();
        let lenta = viva && variante.lenta() && !tocada;
        if lenta && !toca {
            despacio = true;
        } else if viva || tocada {
            let mut hay = false;
            for (id, r) in self.compositor.vivos() {
                self.danos.principal.agregar_de(id, r);
                hay = true;
            }
            for (x, (_, danos)) in self.pantalla.extras.iter().zip(&mut self.danos.otras) {
                for (id, r) in x.compositor.vivos() {
                    danos.agregar_de(id, r);
                    hay = true;
                }
            }
            if lenta { despacio |= hay } else { sigue |= hay }
        }
        if !despacio {
            e.despacio = 0;
        } else if toca {
            e.despacio = momento + DESPACIO;
        }

        if e.fondos.activos() {
            let programas = &self.programas;
            let abierto = |n: &str| {
                programas.iter().any(|p| p.nombre.eq_ignore_ascii_case(n)) || gestor.ventanas().any(|v| v.programa.eq_ignore_ascii_case(n))
            };
            for i in 0..vistas {
                let (espacio, especial) = gestor.espacios_de(i);
                let mut tapado = (gestor.completa_en(i), false, false);
                for v in gestor.ventanas().filter(|v| (v.espacio == espacio || Some(v.espacio) == especial) && !v.minimizada && !v.escondida) {
                    tapado.1 |= v.maximizada;
                    tapado.2 = true;
                }
                let d = Donde {
                    vista: i,
                    nombre: gestor.nombre_de_pantalla(i),
                    espacio: gestor.nombre_de_espacio(espacio),
                    desenfocar: self.estilo.desenfoque,
                    tapado,
                    abierto: &abierto,
                };
                if i == 0 {
                    if e.fondos.mirar(&d, &mut self.compositor, momento) {
                        self.danos.principal.todo();
                    }
                } else if let (Some(x), Some((_, danos))) = (self.pantalla.extras.get_mut(i - 1), self.danos.otras.get_mut(i - 1))
                    && e.fondos.mirar(&d, &mut x.compositor, momento)
                {
                    danos.todo();
                }
            }
            e.fondos.cuantas(vistas);
        }
        sigue |= e.programa.as_ref().is_some_and(|p| p.con_tiempo);
        e.sigue = sigue;
    }

    /// El compositor de alguna pantalla es nuevo: su fondo hay que volver a ponerlo.
    pub(super) fn repintar_fondos(&mut self) {
        self.efectos.fondos.repintar();
    }

    /// Duerme los monitores, o los despierta. Dormidos no se compone nada.
    pub(super) fn apagar_pantallas(&mut self, apagar: bool) {
        if self.pantalla.apagada() == apagar {
            return;
        }
        if let Err(e) = self.pantalla.apagar_imagen(apagar) {
            self.aviso("Pantalla", &e);
        }
        self.danos.todo();
    }

    /// `fondo …`, `zoom …`, `filtro …` y `cursor …`.
    pub(super) fn accion_de_efectos(&mut self, _s: &mut Servidor, palabras: &[String]) {
        let momento = ahora();
        let p: Vec<&str> = palabras.iter().map(String::as_str).collect();
        let numero = |t: &str| t.parse::<i64>().ok().map(|v| v.clamp(-20_000, 20_000) as i32);
        let e = &mut self.efectos;
        let (temperatura, gama) = e.luz.toca();
        let mas = |v: u32, n: i32, menor: i32, mayor: i32| Some((v as i32 + n).clamp(menor, mayor) as u32);
        match p.as_slice() {
            ["fondo", "siguiente"] => e.fondos.pasar(false),
            ["fondo", "anterior"] => e.fondos.pasar(true),
            ["fondo", "volver"] => {
                e.fondos.poner(None);
                self.lanzar_obrero();
            }
            ["fondo", "poner", ruta @ ..] if !ruta.is_empty() => {
                e.fondos.poner(Some(&ruta.join(" ")));
                self.lanzar_obrero();
            }
            ["fondo", "pausar"] => {
                let texto = if e.fondos.pausar() { "En pausa" } else { "En marcha" };
                self.aviso("Fondo", texto);
            }
            ["fondo", "cual"] => {
                let cuales = e.fondos.cuales();
                let mut texto = String::new();
                for i in 0..self.gestor.vistas() {
                    let cual = cuales.get(i).map_or("un color o un degradado", String::as_str);
                    texto.push_str(&format!("{}{}: {}", if i == 0 { "" } else { "\n" }, self.gestor.nombre_de_pantalla(i), cual));
                }
                self.aviso("Fondo", &texto);
            }
            ["zoom", "mas"] => e.acercar.poner(e.acercar.hasta + e.acercar.paso, momento),
            ["zoom", "menos"] => e.acercar.poner(e.acercar.hasta - e.acercar.paso, momento),
            ["zoom", "quitar"] => e.acercar.poner(65536, momento),
            ["zoom", "factor", n] if numero(n).is_some() => {
                let n = numero(n).unwrap_or(100).clamp(100, 1000);
                e.acercar.poner((i64::from(n) * 65536 / 100) as i32, momento);
            }
            ["filtro", "alternar"] => e.filtro_quitado = !e.filtro_quitado,
            ["filtro", "temperatura", n] if numero(n).is_some() => e.luz.a_mano.0 = mas(0, numero(n).unwrap_or(0), 1000, 20_000),
            ["filtro", "temperatura_mas", n] if numero(n).is_some() => e.luz.a_mano.0 = mas(temperatura, numero(n).unwrap_or(0), 1000, 20_000),
            ["filtro", "temperatura_menos", n] if numero(n).is_some() => {
                e.luz.a_mano.0 = mas(temperatura, -numero(n).unwrap_or(0), 1000, 20_000);
            }
            ["filtro", "gama", n] if numero(n).is_some() => e.luz.a_mano.1 = mas(0, numero(n).unwrap_or(0), 0, 200),
            ["filtro", "gama_mas", n] if numero(n).is_some() => e.luz.a_mano.1 = mas(gama, numero(n).unwrap_or(0), 0, 200),
            ["filtro", "gama_menos", n] if numero(n).is_some() => e.luz.a_mano.1 = mas(gama, -numero(n).unwrap_or(0), 0, 200),
            ["filtro", "identidad"] => e.luz.a_mano.0 = Some(NEUTRA),
            ["filtro", "volver"] => e.luz.a_mano = (None, None),
            ["filtro", "volver_temperatura"] => e.luz.a_mano.0 = None,
            ["filtro", "volver_gama"] => e.luz.a_mano.1 = None,
            ["filtro", "perfil"] => {
                let l = &e.luz;
                let texto = match l.rige.and_then(|i| l.perfiles.get(i)) {
                    Some(p) => format!("{}, desde las {:02}:{:02}: {} K, luz {} %", p.nombre, p.hora / 60, p.hora % 60, temperatura, gama),
                    None => format!("Sin perfiles: {} K, luz {} %", temperatura, gama),
                };
                self.aviso("Luz nocturna", &texto);
            }
            ["cursor", "ocultar"] => e.puntero.oculto = true,
            ["cursor", "mostrar"] => (e.puntero.oculto, e.puntero.movido) = (false, momento),
            _ => self.aviso("Acción", &format!("no se entiende «{}»", p.join(" "))),
        }
    }
}
