//! Lo que la configuración dice de cómo se ven las ventanas (bordes, sombras,
//! resplandor, desenfoque, opacidad, oscurecido) y lo que de eso está cambiando
//! en cada una. Quien lo pinta es `compositor`.

use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use aspecto::valores::{self, PinturaEscrita, centesimas};
use dibujo::Rect;
use dibujo::borroso::Cristal;
use dibujo::degradados::{Degradado, Tinta, Tipo};
use dibujo::formas::Trazo;
use dibujo::vidrios::Variante;

use crate::animaciones::{Animacion, Animaciones, Estilo as Modo, entre};
use crate::dano::DanosDelPlano;
use crate::gestor::Item;

/// Una vuelta sin fin que dura al menos esto no avanza en cada cuadro del monitor.
const VUELTA_LENTA: u64 = 5_000_000_000;

/// Una pintura que no necesita archivos.
#[derive(Clone, Debug)]
pub enum Pinta {
    Color(u32),
    /// Dos colores en diagonal, de esquina a esquina.
    Doble(u32, u32, Rc<Degradado>),
    /// Con su primer color y el último, para quien solo sabe usar dos.
    Degradado(Rc<Degradado>, u32, u32),
}

impl PartialEq for Pinta {
    fn eq(&self, o: &Pinta) -> bool {
        match (self, o) {
            (Pinta::Color(a), Pinta::Color(b)) => a == b,
            (Pinta::Doble(a, b, _), Pinta::Doble(c, d, _)) => (a, b) == (c, d),
            (Pinta::Degradado(a, ..), Pinta::Degradado(b, ..)) => Rc::ptr_eq(a, b),
            _ => false,
        }
    }
}

impl Pinta {
    pub fn doble(de: u32, a: u32) -> Pinta {
        if de == a {
            return Pinta::Color(de);
        }
        Pinta::Doble(de, a, Rc::new(Degradado::nuevo(Tipo::Lineal { angulo: 24_576 }, &[(0, de), (65536, a)])))
    }

    /// `nada` es transparente.
    pub fn leer(v: &str) -> Result<Pinta, String> {
        Ok(match valores::pintura(v)? {
            PinturaEscrita::Nada => Pinta::Color(0),
            PinturaEscrita::Color(c) => Pinta::Color(c),
            PinturaEscrita::Degradado(tipo, paradas) => {
                let color = |p: Option<&(u32, u32)>| p.map_or(0, |p| p.1);
                let (de, a) = (color(paradas.first()), color(paradas.last()));
                Pinta::Degradado(Rc::new(Degradado::nuevo(tipo, &paradas)), de, a)
            }
            PinturaEscrita::Imagen(..) => return Err(String::from("aquí no va una imagen: es un color o un degradado")),
        })
    }

    pub fn tinta(&self, caja: Rect, giro: i32) -> Tinta<'_> {
        match self {
            Pinta::Color(c) => Tinta::Color(*c),
            Pinta::Doble(_, _, d) | Pinta::Degradado(d, ..) => Tinta::Degradado { degradado: d, caja, giro },
        }
    }

    /// El primer color y el último.
    pub fn colores(&self) -> (u32, u32) {
        match *self {
            Pinta::Color(c) => (c, c),
            Pinta::Doble(de, a, _) | Pinta::Degradado(_, de, a) => (de, a),
        }
    }

    pub fn invisible(&self) -> bool {
        matches!(self, Pinta::Color(c) if c >> 24 == 0)
    }

    /// Si se nota que gire.
    fn gira(&self) -> bool {
        !matches!(self, Pinta::Color(_))
    }
}

/// Lo que cambia según la ventana tenga o no el foco.
#[derive(Clone, Debug, PartialEq)]
pub struct Pintas {
    pub inactiva: Pinta,
    pub activa: Pinta,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Sombra {
    pub alcance: i32,
    /// Exponente de la caída, en centésimas.
    pub potencia: u32,
    pub nitida: bool,
    pub x: i32,
    pub y: i32,
    /// Tamaño respecto del de la ventana, en tanto por ciento.
    pub escala: i32,
    pub pintas: Pintas,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Resplandor {
    pub alcance: i32,
    pub potencia: u32,
    pub pintas: Pintas,
}

/// Cómo se difumina lo de detrás. Lo que decide si se difumina está en
/// `Estilo::desenfoque`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Desenfoque {
    pub cristal: Cristal,
    /// Las ventanas solo dejan ver el fondo, no a las otras.
    pub del_fondo: bool,
    /// Cuanto más opaca la ventana, menos difumina.
    pub segun_opacidad: bool,
    pub hijas: bool,
    /// Alfa desde el que se difumina detrás de una hija.
    pub hijas_minimo: u32,
    pub escritura: bool,
    pub variante: Variante,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Elastico {
    /// Lados de la malla.
    pub malla: usize,
    pub rigidez: i32,
    pub freno: i32,
    /// En centésimas.
    pub masa: i32,
    /// En tanto por ciento.
    pub intensidad: i32,
    /// Con menos corrido y menos velocidad que estos, se queda quieta (en
    /// dieciseisavos de píxel y de píxel por segundo).
    pub quieta: (i32, i32),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Efectos {
    pub borde: Pintas,
    /// Los de las ventanas que no pueden ir en un grupo.
    pub borde_sin_grupo: Option<Pintas>,
    pub trazo: Trazo,
    /// Exponente de las esquinas, en centésimas (200 = círculo).
    pub potencia: u32,
    /// El radio cuenta desde la orilla del borde; si no, desde el contenido.
    pub borde_dentro: bool,
    /// La de una ventana a pantalla completa, de 0 a 255.
    pub opacidad_completa: u32,
    /// Alfa del negro sobre las que no tienen el foco (0 = no).
    pub oscurecer_inactivas: u32,
    /// Y el de lo que está detrás de una ventana que lo pide.
    pub oscurecer_detras: u32,
    /// El de lo que queda bajo un diálogo con el foco, y bajo un espacio especial.
    pub oscurecer_dialogos: u32,
    pub oscurecer_especial: u32,
    pub oscurecer_color: u32,
    pub sombra: Sombra,
    pub resplandor: Option<Resplandor>,
    pub desenfoque: Desenfoque,
    /// Muestras de la estela al moverse (0 = no hay).
    pub estela: u32,
    pub elastico: Option<Elastico>,
    pub bloqueo_deja_ver: bool,
    /// Lo que no se entendió.
    pub problemas: Vec<String>,
}

impl Efectos {
    /// `buscar` da el texto de una clave, si la hay.
    pub fn de<'a>(buscar: &dyn Fn(&str) -> Option<&'a str>) -> Efectos {
        let mut problemas = Vec::new();
        let ver = |clave: &str| buscar(clave).map(str::trim).filter(|v| !v.is_empty());
        // La clave de ahora o, si no está, la vieja.
        let mut pinta = |clave: &str, vieja: &str| -> Option<Pinta> {
            let v = ver(clave).or_else(|| ver(vieja))?;
            Pinta::leer(v).map_err(|e| problemas.push(format!("{}: {}", clave, e))).ok()
        };
        let numero = |clave: &str, fabrica: i64, menor: i64, mayor: i64| {
            ver(clave).and_then(|v| v.parse::<i64>().ok()).unwrap_or(fabrica).clamp(menor, mayor)
        };
        let decimal = |clave: &str, fabrica: i64, menor: i64, mayor: i64| {
            ver(clave).and_then(|v| centesimas(v).ok()).unwrap_or(fabrica).clamp(menor, mayor)
        };
        let si = |clave: &str| ver(clave) == Some("si");
        let parte = |clave: &str, fabrica: i64| (numero(clave, fabrica, 0, 100) * 255 / 100) as u32;

        let activa = pinta("borde.activo", "escritorio.borde_activo").unwrap_or(Pinta::Color(0xff7a_a2f7));
        let segunda = pinta("borde.activo_2", "escritorio.borde_activo_2").unwrap_or(Pinta::Color(0xffbb_9af7));
        let activa = match (&activa, &segunda) {
            (Pinta::Color(a), Pinta::Color(b)) if b >> 24 != 0 => Pinta::doble(*a, *b),
            _ => activa,
        };
        let inactiva = pinta("borde.inactivo", "escritorio.borde_inactivo").unwrap_or(Pinta::Color(0xff3b_4261));
        let borde = Pintas { inactiva, activa };
        let (sin_activa, sin_inactiva) = (pinta("borde.sin_grupo_activo", ""), pinta("borde.sin_grupo", ""));
        let borde_sin_grupo = (sin_activa.is_some() || sin_inactiva.is_some()).then(|| Pintas {
            inactiva: sin_inactiva.unwrap_or_else(|| borde.inactiva.clone()),
            activa: sin_activa.unwrap_or_else(|| borde.activa.clone()),
        });

        let activa = pinta("sombra.color", "").unwrap_or(Pinta::Color(0x7800_0000));
        let inactiva = pinta("sombra.color_inactiva", "").unwrap_or_else(|| activa.clone());
        let sombra = Sombra {
            alcance: numero("sombra.alcance", 24, 0, 128) as i32,
            potencia: decimal("sombra.potencia", 200, 10, 1000) as u32,
            nitida: si("sombra.nitida"),
            x: numero("sombra.x", 0, -256, 256) as i32,
            y: numero("sombra.y", 6, -256, 256) as i32,
            escala: numero("sombra.escala", 100, 0, 200) as i32,
            pintas: Pintas { inactiva, activa },
        };
        let activa = pinta("resplandor.color", "").unwrap_or(Pinta::Color(0xee1a_1a1a));
        let inactiva = pinta("resplandor.color_inactiva", "").unwrap_or_else(|| activa.clone());
        let resplandor = si("resplandor.poner").then(|| Resplandor {
            alcance: numero("resplandor.alcance", 10, 1, 128) as i32,
            potencia: decimal("resplandor.potencia", 300, 10, 1000) as u32,
            pintas: Pintas { inactiva, activa },
        });
        let trazo = match ver("borde.estilo").map(valores::trazo) {
            Some(Ok(t)) => t,
            Some(Err(e)) => {
                problemas.push(format!("borde.estilo: {}", e));
                Trazo::Solido
            }
            None => Trazo::Solido,
        };

        let color = |clave: &str, fabrica: u32| ver(clave).and_then(entorno::configuracion::color).unwrap_or(fabrica);
        let veloz = |clave: &str| decimal(clave, 100, 0, 1000) as u32;
        let variante = match ver("desenfoque.variante").unwrap_or("ninguna") {
            "acrilico" => Variante::Acrilico {
                refraccion: numero("vidrio.acrilico_refraccion", 24, 0, 48) as i32,
                borde: numero("vidrio.acrilico_borde", 48, 4, 256) as i32,
                claridad: numero("vidrio.acrilico_claridad", 82, 0, 100) as u32,
                aberracion: numero("vidrio.acrilico_aberracion", 3, 0, 25) as u32,
                tinte: color("vidrio.acrilico_tinte", 0x14ee_f5ff),
            },
            "aurora" => Variante::Aurora {
                color_1: color("vidrio.aurora_color_1", 0x29f0_a0ff),
                color_2: color("vidrio.aurora_color_2", 0x7a4d_ffff),
                intensidad: numero("vidrio.aurora_intensidad", 35, 0, 100) as u32,
                velocidad: veloz("vidrio.aurora_velocidad"),
            },
            "gotas" => Variante::Gotas { velocidad: veloz("vidrio.gotas_velocidad") },
            "frasco" => Variante::Frasco {
                color: color("vidrio.frasco_color", 0xcc33_99ff),
                distorsion: numero("vidrio.frasco_distorsion", 8, 0, 48) as i32,
                lleno: numero("vidrio.frasco_lleno", 50, 0, 100) as u32,
                turbulencia: numero("vidrio.frasco_turbulencia", 120, 0, 500) as u32,
                velocidad: veloz("vidrio.frasco_velocidad"),
            },
            "vidrio" => Variante::Vidrio {
                refraccion: numero("vidrio.vidrio_refraccion", 20, 0, 64) as i32,
                relieve: numero("vidrio.vidrio_relieve", 100, 0, 500) as u32,
                tamano: numero("vidrio.vidrio_tamano", 40, 4, 512) as i32,
            },
            "bruma" => Variante::Bruma {
                intensidad: numero("vidrio.bruma_intensidad", 35, 0, 100) as u32,
                irisado: numero("vidrio.bruma_irisado", 70, 0, 100) as u32,
            },
            "calor" => Variante::Calor { velocidad: veloz("vidrio.calor_velocidad") },
            "onda" => Variante::Onda {
                ms: numero("vidrio.onda_ms", 450, 50, 5000) as u32,
                radio: numero("vidrio.onda_radio", 400, 8, 2000) as i32,
                fuerza: numero("vidrio.onda_fuerza", 30, 0, 64) as i32,
                ancho: numero("vidrio.onda_ancho", 32, 2, 256) as i32,
            },
            "agua" => Variante::Agua {
                ms: numero("vidrio.agua_ms", 4000, 100, 12_000) as u32,
                radio: numero("vidrio.agua_radio", 20, 2, 256) as i32,
                fuerza: numero("vidrio.agua_fuerza", 32, 0, 64) as i32,
                velocidad: numero("vidrio.agua_velocidad", 120, 0, 2000) as u32,
                amortiguacion: numero("vidrio.agua_amortiguacion", 95, 0, 100) as u32,
            },
            _ => Variante::Ninguna,
        };
        let desenfoque = Desenfoque {
            cristal: Cristal {
                tamano: numero("desenfoque.tamano", 12, 0, 256) as i32,
                pasadas: numero("desenfoque.pasadas", 3, 1, 8) as u32,
                ruido: numero("desenfoque.ruido", 0, 0, 100) as u32,
                contraste: numero("desenfoque.contraste", 100, 0, 200) as u32,
                brillo: numero("desenfoque.brillo", 100, 0, 200) as u32,
                viveza: numero("desenfoque.viveza", 0, 0, 100) as u32,
                oscurecer: numero("desenfoque.oscurecido", 0, 0, 100) as u32,
            },
            del_fondo: si("desenfoque.del_fondo"),
            segun_opacidad: si("desenfoque.segun_opacidad"),
            hijas: si("desenfoque.hijas"),
            hijas_minimo: parte("desenfoque.hijas_minimo", 20),
            escritura: si("desenfoque.metodo_de_entrada"),
            variante,
        };
        let elastico = si("elastico.poner").then(|| Elastico {
            malla: numero("elastico.malla", 12, 2, 24) as usize,
            rigidez: numero("elastico.rigidez", 200, 1, 2000) as i32,
            freno: numero("elastico.freno", 12, 0, 200) as i32,
            masa: decimal("elastico.masa", 100, 10, 10_000) as i32,
            intensidad: numero("elastico.intensidad", 20, 0, 100) as i32,
            quieta: (
                (decimal("elastico.umbral_lugar", 25, 1, 1000) * 16 / 100).max(1) as i32,
                (decimal("elastico.umbral_velocidad", 200, 1, 10_000) * 16 / 100).max(1) as i32,
            ),
        });
        Efectos {
            borde,
            borde_sin_grupo,
            trazo,
            potencia: decimal("borde.potencia", 200, 100, 1000) as u32,
            borde_dentro: ver("borde.parte_de_la_ventana") != Some("no"),
            opacidad_completa: parte("opacidad.completa", 100),
            oscurecer_inactivas: if si("oscurecer.inactivas") { parte("oscurecer.cuanto", 50) } else { 0 },
            oscurecer_detras: parte("oscurecer.detras", 40),
            oscurecer_dialogos: if si("oscurecer.tras_dialogos") { parte("oscurecer.cuanto", 50) } else { 0 },
            oscurecer_especial: parte("oscurecer.tras_especial", 0),
            oscurecer_color: color("oscurecer.color", 0xff00_0000) & 0x00ff_ffff,
            sombra,
            resplandor,
            desenfoque,
            estela: if si("estela.poner") { numero("estela.muestras", 7, 2, 32) as u32 } else { 0 },
            elastico,
            bloqueo_deja_ver: si("opacidad.bloqueo_deja_ver"),
            problemas,
        }
    }
}

/// Un cambio en camino, de 0 (sin el foco) a 65536 (con él).
#[derive(Clone, Copy, Debug, Default)]
struct Paso {
    valor: i32,
    desde: i32,
    inicio: u64,
    sigue: bool,
}

impl Paso {
    fn avanzar(&mut self, hasta: i32, cambio: bool, con: &Option<Rc<Animacion>>, ahora: u64) -> bool {
        let Some(a) = con else {
            (self.valor, self.sigue) = (hasta, false);
            return false;
        };
        if cambio {
            (self.desde, self.inicio, self.sigue) = (self.valor, ahora, true);
        }
        if self.sigue {
            let (p, llego) = a.progreso(self.inicio, ahora);
            (self.valor, self.sigue) = (if llego { hasta } else { entre(self.desde, hasta, p) }, !llego);
        }
        self.sigue
    }
}

/// Un punto de la malla elástica: cuánto se corrió y a qué velocidad, en 256
/// partes de dieciseisavo de píxel.
type Nudo = [i64; 4];

/// Lo que está cambiando en una ventana.
#[derive(Debug)]
pub struct Estado {
    id: u32,
    fantasma: bool,
    activa: bool,
    visto: bool,
    borde: Paso,
    opacidad: Paso,
    sombra: Paso,
    resplandor: Paso,
    oscuro: Paso,
    /// Cuándo le llegó el foco: desde ahí da su vuelta el degradado.
    foco: u64,
    giros: [i32; 3],
    /// Dónde se vio el cuadro pasado.
    antes: Rect,
    pub estela: Option<Rect>,
    nudos: Vec<Nudo>,
    /// Lo corrido, listo para pintar; vacío, quieta.
    pub malla: Vec<(i32, i32)>,
    ultimo: u64,
}

/// Cuánto de «con el foco» tiene cada cosa de una ventana (65536 = del todo) y
/// cuánto giró su degradado.
#[derive(Clone, Copy, Debug)]
pub struct Cambio {
    pub borde: i32,
    pub opacidad: i32,
    pub sombra: i32,
    pub resplandor: i32,
    pub oscuro: i32,
    /// Del borde, la sombra y el resplandor.
    pub giros: [i32; 3],
}

impl Cambio {
    pub fn quieto(activa: bool) -> Cambio {
        let v = if activa { 65536 } else { 0 };
        Cambio { borde: v, opacidad: v, sombra: v, resplandor: v, oscuro: v, giros: [0; 3] }
    }
}

/// Las animaciones que tocan a los efectos. Sin ninguna no se guarda nada.
#[derive(Default)]
pub struct Estados {
    lista: Vec<Estado>,
    foco: Option<Rc<Animacion>>,
    sombra: Option<Rc<Animacion>>,
    resplandor: Option<Rc<Animacion>>,
    oscuro: Option<Rc<Animacion>>,
    borde: Option<Rc<Animacion>>,
    giros: [Option<Rc<Animacion>>; 3],
    hace_falta: bool,
    /// Algo gira tan despacio que no avanza en cada cuadro.
    pub despacio: bool,
}

impl Estados {
    pub fn configurar(&mut self, e: &Efectos, a: &Animaciones) {
        self.foco = a.para("fundido_foco");
        self.sombra = a.para("fundido_sombra");
        self.resplandor = a.para("fundido_resplandor");
        self.oscuro = a.para("fundido_oscurecer");
        self.borde = a.para("borde");
        let gira = |p: &Pintas| p.activa.gira() || p.inactiva.gira();
        self.giros = [
            a.para("borde_giro").filter(|_| gira(&e.borde)),
            a.para("sombra_giro").filter(|_| gira(&e.sombra.pintas)),
            a.para("resplandor_giro").filter(|_| e.resplandor.as_ref().is_some_and(|r| gira(&r.pintas))),
        ];
        let alguna = [&self.foco, &self.sombra, &self.resplandor, &self.oscuro, &self.borde].iter().any(|x| x.is_some());
        self.hace_falta = alguna || self.giros.iter().any(Option::is_some) || e.estela != 0 || e.elastico.is_some();
        if !self.hace_falta {
            self.lista = Vec::new();
        }
    }

    pub fn activos(&self) -> bool {
        self.hace_falta
    }

    pub fn empezar(&mut self) {
        self.lista.iter_mut().for_each(|e| e.visto = false);
    }

    /// Adelanta lo de esas ventanas (del plano) y ensucia lo que cambia. `alcance` da lo que ocupa una ventana con su sombra, y `orla`, hasta dónde se mete su borde. `toca`: avanza también lo que gira despacio. `true` si algo sigue.
    pub fn mirar(
        &mut self,
        e: &Efectos,
        items: &[Item],
        ahora: u64,
        danos: &mut DanosDelPlano,
        alcance: impl Fn(Rect) -> Rect,
        orla: impl Fn(&Item) -> i32,
        toca: bool,
    ) -> bool {
        let mut sigue = false;
        self.despacio = false;
        for i in items {
            let k = match self.lista.iter().position(|x| (x.id, x.fantasma) == (i.id, i.fantasma)) {
                Some(k) => k,
                None => {
                    // Al cerrarse sigue como estaba.
                    if let Some(k) = self.lista.iter().position(|x| i.fantasma && x.id == i.id) {
                        self.lista[k].fantasma = true;
                        k
                    } else {
                        let v = if i.activa { 65536 } else { 0 };
                        let paso = Paso { valor: v, desde: v, inicio: ahora, sigue: false };
                        self.lista.push(Estado {
                            id: i.id,
                            fantasma: i.fantasma,
                            activa: i.activa,
                            visto: true,
                            borde: paso,
                            opacidad: paso,
                            sombra: paso,
                            resplandor: paso,
                            oscuro: paso,
                            foco: ahora,
                            giros: [0; 3],
                            antes: i.rect,
                            estela: None,
                            nudos: Vec::new(),
                            malla: Vec::new(),
                            ultimo: ahora,
                        });
                        self.lista.len() - 1
                    }
                }
            };
            let x = &mut self.lista[k];
            x.visto = true;
            let cambio = x.activa != i.activa && !i.fantasma;
            if cambio {
                (x.activa, x.foco) = (i.activa, ahora);
            }
            let hasta = if x.activa { 65536 } else { 0 };
            let mut entera = x.opacidad.avanzar(hasta, cambio, &self.foco, ahora);
            entera |= x.sombra.avanzar(hasta, cambio, &self.sombra, ahora);
            entera |= x.resplandor.avanzar(hasta, cambio, &self.resplandor, ahora);
            entera |= x.oscuro.avanzar(hasta, cambio, &self.oscuro, ahora);
            let mut orilla = x.borde.avanzar(hasta, cambio, &self.borde, ahora);
            for (k, giro) in self.giros.iter().enumerate() {
                let Some(a) = giro else {
                    x.giros[k] = 0;
                    continue;
                };
                let van = ahora.saturating_sub(x.foco);
                let sin_fin = a.estilo == Some(Modo::SinFin);
                let antes = x.giros[k];
                let lento = sin_fin && a.ns >= VUELTA_LENTA;
                x.giros[k] = if lento && !toca {
                    antes
                } else if sin_fin {
                    (u128::from(van % a.ns.max(1)) * 65536 / u128::from(a.ns.max(1))) as i32
                } else {
                    a.progreso(x.foco, ahora).0 & 0xffff
                };
                // En la que no gira, dar la vuelta no se ve.
                let pintas = [Some(&e.borde), Some(&e.sombra.pintas), e.resplandor.as_ref().map(|r| &r.pintas)][k];
                let mezclada = [x.borde.sigue, x.sombra.sigue, x.resplandor.sigue][k];
                let se_ve = pintas.is_none_or(|p| mezclada || if x.activa { p.activa.gira() } else { p.inactiva.gira() });
                let vivo = se_ve && (sin_fin || van < a.ns);
                if (vivo && !lento) || (se_ve && antes != x.giros[k]) {
                    if k == 0 { orilla = true } else { entera = true }
                }
                if lento { self.despacio |= vivo } else { sigue |= vivo }
            }
            let movio = Rect::nuevo(i.rect.x - x.antes.x, i.rect.y - x.antes.y, i.rect.ancho - x.antes.ancho, i.rect.alto - x.antes.alto);
            // Al abrirse y cerrarse cambia de tamaño sin que nadie la mueva.
            let quieto = i.estirar || movio == Rect::default();
            let habia = x.estela.take();
            if e.estela != 0 && !quieto {
                x.estela = Some(x.antes);
                danos.agregar(alcance(x.antes.unir(&i.rect)));
                sigue = true;
            } else if let Some(r) = habia {
                danos.agregar(alcance(r.unir(&i.rect)));
            }
            if let Some(el) = &e.elastico
                && (!quieto || !x.nudos.is_empty())
            {
                x.mecer(el, movio, ahora);
                let holgura = x.malla.iter().fold(0, |a, m| a.max(m.0.abs()).max(m.1.abs())) / 16 + 64;
                danos.agregar(alcance(i.rect.encoger(-holgura)));
                sigue |= !x.nudos.is_empty();
            }
            x.antes = i.rect;
            if entera {
                danos.agregar(alcance(i.rect));
            } else if orilla {
                // Solo el marco: lo de dentro no cambia. Las franjas no se pisan, o se
                // juntarían en la ventana entera.
                let r = i.rect;
                let (medio, lado) = (r.alto / 2, r.ancho / 2);
                let g = orla(i).min(medio).max(1);
                let ancho = orla(i).min(lado).max(1);
                for parte in [
                    Rect::nuevo(r.x, r.y, r.ancho, g),
                    Rect::nuevo(r.x, r.abajo() - g, r.ancho, g),
                    Rect::nuevo(r.x, r.y + g, ancho, r.alto - 2 * g),
                    Rect::nuevo(r.derecha() - ancho, r.y + g, ancho, r.alto - 2 * g),
                ] {
                    danos.agregar_de(u64::from(i.id), parte);
                }
            }
            sigue |= x.borde.sigue || x.opacidad.sigue || x.sombra.sigue || x.resplandor.sigue || x.oscuro.sigue;
        }
        sigue
    }

    /// Olvida las que ya no se ven.
    pub fn terminar(&mut self) {
        self.lista.retain(|e| e.visto);
    }

    pub fn de(&self, i: &Item) -> Option<&Estado> {
        self.lista.iter().find(|x| (x.id, x.fantasma) == (i.id, i.fantasma))
    }
}

impl Estado {
    pub fn cambio(&self) -> Cambio {
        Cambio {
            borde: self.borde.valor,
            opacidad: self.opacidad.valor,
            sombra: self.sombra.valor,
            resplandor: self.resplandor.valor,
            oscuro: self.oscuro.valor,
            giros: self.giros,
        }
    }

    /// Un paso de la malla: cada nudo tira hacia su sitio con un resorte y
    /// hacia sus vecinos, y lo que la ventana se movió lo deja atrás.
    fn mecer(&mut self, e: &Elastico, movio: Rect, ahora: u64) {
        let fila = e.malla + 1;
        if self.nudos.len() != fila * fila {
            self.nudos = alloc::vec![[0; 4]; fila * fila];
            self.malla = alloc::vec![(0, 0); fila * fila];
            self.ultimo = ahora;
        }
        let tirado = |v: i32, parte: i64| -> i64 { i64::from(v.clamp(-512, 512)) * 16 * 256 * parte / 1000 * i64::from(e.intensidad) / 100 };
        let n = e.malla as i64;
        for (k, x) in self.nudos.iter_mut().enumerate() {
            let (c, f) = ((k % fila) as i64, (k / fila) as i64);
            // Las orillas se quedan más atrás que el centro.
            let lejos = ((2 * c - n).abs().max((2 * f - n).abs()) * 1000 / n.max(1)).clamp(200, 1000);
            // Al cambiar de tamaño, el lado que se mueve arrastra más.
            x[0] -= tirado(movio.x, lejos) + tirado(movio.ancho, lejos * c / n.max(1));
            x[1] -= tirado(movio.y, lejos) + tirado(movio.alto, lejos * f / n.max(1));
            let tope = 256 * 16 * 256;
            (x[0], x[1]) = (x[0].clamp(-tope, tope), x[1].clamp(-tope, tope));
        }
        // Pasos de 4 ms: con el resorte más duro no se descontrola.
        let van = ahora.saturating_sub(self.ultimo) / 1_000_000;
        let mut faltan = van.min(64) as i64;
        // Lo que no llega al milisegundo cuenta para el cuadro que viene.
        self.ultimo += van * 1_000_000;
        while faltan > 0 {
            let dt = faltan.min(4);
            faltan -= dt;
            for k in 0..self.nudos.len() {
                for eje in 0..2 {
                    let suyo = self.nudos[k][eje];
                    let (c, f) = (k % fila, k / fila);
                    let mut vecinos = 0;
                    let mut cuantos = 0;
                    if c > 0 {
                        (vecinos, cuantos) = (vecinos + self.nudos[k - 1][eje], cuantos + 1);
                    }
                    if c + 1 < fila {
                        (vecinos, cuantos) = (vecinos + self.nudos[k + 1][eje], cuantos + 1);
                    }
                    if f > 0 {
                        (vecinos, cuantos) = (vecinos + self.nudos[k - fila][eje], cuantos + 1);
                    }
                    if f + 1 < fila {
                        (vecinos, cuantos) = (vecinos + self.nudos[k + fila][eje], cuantos + 1);
                    }
                    let tira = vecinos / i64::from(cuantos.max(1)) - suyo;
                    let v = self.nudos[k][eje + 2];
                    let fuerza = i64::from(e.rigidez) * (tira - suyo) - i64::from(e.freno) * v;
                    let v = (v + fuerza * 100 / i64::from(e.masa.max(1)) * dt / 1000).clamp(-1 << 32, 1 << 32);
                    self.nudos[k][eje + 2] = v;
                    self.nudos[k][eje] = (suyo + v * dt / 1000).clamp(-1 << 24, 1 << 24);
                }
            }
        }
        let quieta = self.nudos.iter().all(|x| {
            x[0].abs().max(x[1].abs()) < i64::from(e.quieta.0) * 256 && x[2].abs().max(x[3].abs()) < i64::from(e.quieta.1) * 256
        });
        if quieta {
            (self.nudos, self.malla) = (Vec::new(), Vec::new());
            return;
        }
        for (m, x) in self.malla.iter_mut().zip(&self.nudos) {
            *m = ((x[0] / 256) as i32, (x[1] / 256) as i32);
        }
    }
}
