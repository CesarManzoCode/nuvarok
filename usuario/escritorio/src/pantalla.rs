//! La pantalla tomada al servicio `video`: dos superficies que se muestran en
//! vsync, a las que se copia solo lo dañado (nunca se leen), el cursor de la
//! gráfica y la vuelta a la consola, siempre (`Drop`).
//!
//! Con una gráfica que dibuje el escritorio, lo dañado lo escribe ella (`compositor`).
//!
//! Eso es la principal. Las demás están en `extras`, y con ellas la principal
//! también se muestra sin esperar el vsync si la gráfica avisa cuándo entró: una
//! pantalla lenta no frena a las otras.

use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use biblioteca as nv;
use dibujo::Rect;
use dibujo::cuadrilla::{Prestado, repartir};
use entorno::codec::Escritor;
use entorno::llamar::{Conexion, Pendiente};
use entorno::pantallas::{Preferencia, nombra};
use nv::Canal;
use nv::tiempo::{Duracion, Instante, plazo_en};
use video::cliente::{Cliente, ErrorVideo, Superficie, Suscripcion};
use video::interfaz::{CambioPantalla, CambioPlano, Modo, Senal};
use video::protocolo::varias::{GraficaRed, HEREDADA, PantallaRed, cuando, es, estado_grafica, puede};
use video::protocolo::{CuerpoCopia, ENTRADAS_GAMA, EstadoRed, Rectangulo, evento, formato, operacion, tipo_conector};

use crate::compositor::taller::Taller;
use crate::compositor::{self, Compositor};
use crate::cursor::LADO;
use crate::dano::Danos;
use crate::estilo::Estilo;
use crate::extras::{Color, Extra, PLAZO_ENTRO, color, tono};
use crate::gestor::ClaveVista;
use crate::plano;
use crate::tono::{Matiz, Paso};

/// Cuánto se espera una copia de la gráfica antes de seguir sin ella.
const PLAZO_COPIA: Duracion = Duracion::desde_ms(500);
/// Cuánto se espera que una superficie quede a la vista (lo que `Cliente`).
const PLAZO_MOSTRAR: Duracion = Duracion::desde_s(20);
/// Veces que se vuelve a intentar componer con la gráfica tras fallar.
const TROPIEZOS: u32 = 3;
/// Los sucesos que se piden al servicio.
const OIDOS: u32 = evento::CONEXION
    | evento::RECUPERADO
    | evento::ENTRO
    | evento::PANTALLAS
    | evento::GRAFICAS
    | evento::RECUPERADA;
/// Puntos por lado que se leen para comprobar una copia de la gráfica.
const MUESTRAS: usize = 32;
/// Los renglones que copia un hilo de una vez.
const RENGLONES: usize = 64;
/// Con menos píxeles que estos copia un solo hilo.
const POCO: i64 = 128 * 1024;

pub(crate) fn dice(que: &str, e: ErrorVideo) -> String {
    format!("video: {}: {}", que, e)
}

/// Los píxeles como bytes, para escribirlos en una superficie.
pub(crate) fn bytes(p: &[u32]) -> &[u8] {
    // SEGURIDAD: cualquier patrón de `u32` son cuatro bytes válidos, contiguos
    // y menos alineados; el préstamo dura lo que el de `p`.
    unsafe { core::slice::from_raw_parts(p.as_ptr().cast(), core::mem::size_of_val(p)) }
}

/// El modo que pide `pantalla.modo` (`automatico` o `1920x1080@60`).
pub fn modo_pedido(texto: &str) -> Option<(u32, u32, u64)> {
    let (medida, ritmo) = texto.trim().split_once('@').map_or((texto.trim(), ""), |(m, r)| (m, r));
    let (ancho, alto) = medida.split_once(['x', '×'])?;
    let ritmo = ritmo.trim().trim_end_matches("Hz").trim().parse::<u64>().unwrap_or(60);
    Some((ancho.trim().parse().ok()?, alto.trim().parse().ok()?, ritmo))
}

/// Un monitor con el aparato de su gráfica.
struct Nombrado {
    red: PantallaRed,
    aparato: String,
    de_la_principal: bool,
}

impl Nombrado {
    fn conectado(&self) -> bool {
        self.red.es(es::CONECTADA)
    }

    fn se_llama(&self, nombre: &str) -> bool {
        nombra(nombre, &self.aparato, self.red.nombre())
    }
}

fn nombrados(video: &Cliente) -> Result<Vec<Nombrado>, String> {
    let graficas = video.graficas().map_err(|e| dice("GRAFICAS", e))?;
    let pantallas = video.pantallas().map_err(|e| dice("PANTALLAS", e))?;
    let una = |red: PantallaRed| {
        let g = graficas.iter().find(|g| g.id == red.grafica);
        Nombrado {
            red,
            aparato: g.map_or("", |g| g.aparato()).into(),
            de_la_principal: g.is_some_and(|g| g.principal != 0),
        }
    };
    Ok(pantallas.into_iter().map(una).collect())
}

/// Lo que toca en la pantalla principal.
struct Eleccion {
    conector: u32,
    modo: Modo,
    /// Si no es lo que se pidió, qué falta.
    aviso: Option<String>,
    /// Lo que la persona dijo de ese monitor, sin su lugar: es el origen del plano.
    preferencia: Option<Preferencia>,
}

/// Un modo de cualquier medida para una pantalla virtual, que no usa los
/// tiempos: solo dicen que son 60 cuadros por segundo.
fn modo_libre(ancho: u32, alto: u32) -> Modo {
    Modo {
        ancho,
        alto,
        reloj_khz: u32::try_from(u64::from(ancho) * u64::from(alto) * 60 / 1000).unwrap_or(u32::MAX),
        h_total: ancho,
        h_sinc_inicio: ancho,
        h_sinc_fin: ancho,
        v_total: alto,
        v_sinc_inicio: alto,
        v_sinc_fin: alto,
        h_positivo: false,
        v_positivo: false,
        entrelazado: false,
        vic: 0,
        preferido: false,
    }
}

fn elegir(video: &Cliente, estilo: &Estilo) -> Result<Eleccion, String> {
    let quiere = &estilo.pantallas;
    let hay = if quiere.principal.is_some() || !quiere.monitores.is_empty() { nombrados(video)? } else { Vec::new() };
    let pedido_por_nombre = quiere.principal.as_ref().and_then(|n| {
        hay.iter().find(|h| h.de_la_principal && h.conectado() && h.se_llama(n)).map(|h| h.red.conector)
    });
    let estado = video.estado().map_err(|e| dice("ESTADO", e))?;
    let conectores = video.conectores().map_err(|e| dice("CONECTORES", e))?;
    let conectado = |c: &u32| conectores.iter().any(|k| k.datos.id == *c && k.datos.conectado != 0);
    let conector = pedido_por_nombre
        .or(Some(estado.conector))
        .filter(conectado)
        .or_else(|| conectores.iter().find(|k| k.datos.conectado != 0).map(|k| k.datos.id))
        .ok_or_else(|| String::from("video: no hay ningún monitor conectado"))?;
    let preferencia = hay
        .iter()
        .find(|h| h.de_la_principal && h.red.conector == conector)
        .and_then(|h| quiere.monitores.iter().find(|p| h.se_llama(&p.nombre)))
        .map(|p| Preferencia { lugar: Default::default(), ..p.clone() });
    let (modo, aviso) = elegir_modo(video, estado, conector, &estilo.modo, preferencia.as_ref())?;
    Ok(Eleccion { conector, modo, aviso, preferencia })
}

/// El modo que toca en un conector, y un aviso si no es lo que se pidió.
fn elegir_modo(
    video: &Cliente,
    estado: EstadoRed,
    conector: u32,
    pedido: &str,
    preferencia: Option<&Preferencia>,
) -> Result<(Modo, Option<String>), String> {
    let modos = video.modos(conector);
    let puesto = Modo::from(&estado.modo);
    let automatico = |modos: &Result<Vec<Modo>, ErrorVideo>| -> Result<Modo, String> {
        if puesto.ancho != 0 && conector == estado.conector {
            return Ok(puesto);
        }
        let modos = modos.as_ref().map_err(|e| format!("video: MODOS: {}", e))?;
        modos
            .iter()
            .find(|m| m.preferido)
            .or_else(|| modos.iter().find(|m| !m.entrelazado))
            .copied()
            .ok_or_else(|| String::from("video: el monitor no declara ningún modo"))
    };
    // Lo que se dijo de ese monitor va antes que lo dicho de cualquiera.
    let suyo = preferencia.and_then(|p| p.modo).map(|(ancho, alto, ritmo)| (ancho, alto, u64::from(ritmo)));
    let Some((ancho, alto, ritmo)) = suyo.or_else(|| modo_pedido(pedido)) else {
        let aviso = (pedido.trim() != "automatico")
            .then(|| format!("pantalla.modo = «{}» no se entiende: queda el modo puesto", pedido));
        return Ok((automatico(&modos)?, aviso));
    };
    let distancia = |m: &Modo| u64::from(m.milihertz()).abs_diff(ritmo.saturating_mul(1000));
    let hallado = modos.as_ref().ok().and_then(|ms| {
        ms.iter()
            .filter(|m| m.ancho == ancho && m.alto == alto && !m.entrelazado && distancia(m) < 1500)
            .min_by_key(|m| distancia(m))
            .copied()
    });
    match hallado {
        Some(m) => Ok((m, None)),
        None => {
            let aviso = format!("el monitor no tiene {}×{} a {} Hz: queda el modo puesto", ancho, alto, ritmo);
            Ok((automatico(&modos)?, Some(aviso)))
        }
    }
}

/// Lo que hace distinta a la principal cuando la persona pidió algo de ella.
#[derive(Default)]
struct Vestido {
    preferencia: Option<Preferencia>,
    /// Escala, giro o color; `None`: los puntos van tal cual.
    paso: Option<Paso>,
    /// Señal de 10 bits o HDR.
    color: Option<Color>,
    variable: bool,
}

struct Anterior {
    conector: u32,
    modo: Modo,
    superficies: Vec<Superficie>,
    vestido: Vestido,
}

/// Lo que avisó el servicio desde la última vez.
#[derive(Clone, Copy, Debug, Default)]
pub struct Sucesos {
    /// Cambió un monitor de la gráfica principal.
    pub conexion: bool,
    pub recuperado: bool,
    /// Cambió algo que decide qué otras pantallas hay.
    pub otras: bool,
}

pub struct Pantalla {
    video: Cliente,
    /// La misma conexión, para pedir `MOSTRAR` sin quedarse esperando el
    /// vsync; `None` si no se pudo duplicar (se muestra esperando).
    directo: Option<Conexion>,
    /// El `MOSTRAR` pedido: hasta su respuesta, la superficie que se veía
    /// no se puede tocar.
    en_vuelo: Option<Pendiente>,
    sucesos: Option<Suscripcion>,
    conector: u32,
    modo: Modo,
    superficies: Vec<Superficie>,
    /// Lo que le falta a cada superficie.
    pendientes: [Danos; 2],
    oculta: usize,
    fijado: bool,
    /// Superficie en memoria del sistema para que copie la gráfica, si conviene.
    puente: Option<Superficie>,
    /// El puente tiene el cuadro entero: basta llevarle lo que cambie.
    puente_al_dia: bool,
    medido: bool,
    /// Con lo que la gráfica compone, si puede, y si ya se intentó desde la última vez
    /// que se recuperó.
    taller: Option<Rc<RefCell<Taller>>>,
    taller_probado: bool,
    tropiezos: u32,
    cursor: Option<Superficie>,
    punta: (u32, u32),
    /// Falta decirle a la gráfica cuál es: se cambió mientras se esperaba el vsync.
    por_poner: bool,
    /// Dónde se puso el puntero de la gráfica por última vez.
    puesto: Option<(i32, i32)>,
    /// El cursor de la gráfica sirve (si no, lo dibuja el escritorio).
    pub cursor_hw: bool,
    /// El conector de la principal; vacío hasta que se sepa.
    pub nombre: String,
    /// La configuración pide que lo dibuje el escritorio.
    puntero_propio: bool,
    anterior: Option<Anterior>,
    /// `None`: no se sabe qué tiene la gráfica.
    matiz: Option<Matiz>,
    /// Sin imagen hasta que alguien la pida.
    apagada: bool,
    /// Tamaño de lo acercado: cuánto (65536 = nada) y la esquina de lo que se ve.
    zoom: (i32, (i64, i64)),
    soltada: bool,
    vestido: Vestido,
    /// La gráfica principal y todas las que hay.
    grafica: u32,
    graficas: Vec<GraficaRed>,
    /// Las demás pantallas encendidas.
    pub extras: Vec<Extra>,
    /// Las que no se pudieron usar: no se insiste hasta que algo cambie.
    fallidas: Vec<ClaveVista>,
    /// Gráficas a las que ya se les pidió volver a tener corriente.
    despertadas: Vec<u32>,
    /// El tamaño que pide la ventana del anfitrión, en una pantalla virtual.
    medida: Option<(u32, u32)>,
    /// El último tamaño preferido que dijo su controlador: conector y medida.
    preferido_visto: Option<(u32, u32, u32)>,
    /// El último cuadro pedido con aviso: su marca y hasta cuándo se espera.
    aviso: Option<(u64, Instante)>,
    marca: u64,
    /// Se pide mostrar sin que el servicio se quede esperando al monitor.
    con_aviso: bool,
    /// Un momento en que el monitor empezó un cuadro, afinado con cada uno (0 = no se sabe).
    compas: u64,
    /// El panel tiene brillo propio.
    con_brillo: bool,
    /// El puntero está en otra pantalla.
    oculto: bool,
    visto: Sucesos,
    /// Lo que conviene contar (modo no encontrado, vuelta al procesador…).
    pub avisos: Vec<String>,
}

impl Pantalla {
    /// Toma la pantalla con el modo pedido. El modo se fija al mostrar el
    /// primer cuadro, así no se ve una superficie vacía.
    pub fn tomar(video: Canal, estilo: &Estilo) -> Result<Pantalla, String> {
        let directo = video.duplicar_igual().ok().map(|m| {
            let mut c = Conexion::nueva(Canal::desde_manija(m));
            c.espera = PLAZO_MOSTRAR;
            c
        });
        let video = Cliente::nuevo(video);
        let mut avisos = Vec::new();
        if let Some(g) = grafica_pedida(&video, estilo)
            && let Err(e) = video.elegir_principal(Some(g))
        {
            avisos.push(dice("PRINCIPAL", e));
        }
        let Eleccion { conector, modo, aviso, preferencia } = elegir(&video, estilo)?;
        avisos.extend(aviso);
        video.tomar().map_err(|e| dice("TOMAR", e))?;
        // Desde aquí soltar al fallar lo hace `Drop`.
        let mut p = Pantalla {
            video,
            directo,
            en_vuelo: None,
            sucesos: None,
            conector,
            modo,
            superficies: Vec::new(),
            pendientes: Default::default(),
            oculta: 0,
            fijado: false,
            puente: None,
            puente_al_dia: false,
            medido: false,
            medida: None,
            preferido_visto: None,
            taller: None,
            taller_probado: false,
            tropiezos: 0,
            cursor: None,
            punta: (0, 0),
            por_poner: false,
            puesto: None,
            cursor_hw: true,
            nombre: String::new(),
            puntero_propio: false,
            anterior: None,
            matiz: Some(Matiz::NEUTRO),
            apagada: false,
            zoom: (65536, (0, 0)),
            soltada: false,
            vestido: Vestido::default(),
            grafica: HEREDADA,
            graficas: Vec::new(),
            extras: Vec::new(),
            fallidas: Vec::new(),
            despertadas: Vec::new(),
            aviso: None,
            marca: 0,
            con_aviso: false,
            compas: 0,
            con_brillo: false,
            oculto: false,
            visto: Sucesos::default(),
            avisos,
        };
        p.mirar_graficas();
        p.vestir(preferencia);
        p.superficies = p.crear(modo)?;
        p.repintar();
        match p.video.suscribir(OIDOS) {
            Ok(s) => p.sucesos = Some(s),
            Err(e) => p.avisos.push(dice("no se oirán los cambios de monitor (SUSCRIBIR)", e)),
        }
        Ok(p)
    }

    fn mirar_graficas(&mut self) {
        match self.video.graficas() {
            Ok(l) => self.graficas = l,
            Err(e) => nv::eprintln!("escritorio: {}", dice("GRAFICAS", e)),
        }
        if let Some(g) = self.graficas.iter().find(|g| g.principal != 0) {
            (self.grafica, self.con_aviso) = (g.id, g.puede(puede::CON_AVISO));
        }
    }

    /// Con lo que la gráfica `de` compone el escritorio: se prepara y se comprueba la
    /// primera vez. `None`: esa no puede, o falló y lo hace el procesador.
    pub fn taller(&mut self, de: Option<u32>) -> Option<Rc<RefCell<Taller>>> {
        if self.taller.as_ref().is_some_and(|t| !t.borrow().sano()) {
            self.tropiezos += 1;
            self.cerrar_taller();
        }
        if de.is_some_and(|g| g != self.grafica) {
            return None;
        }
        if !core::mem::replace(&mut self.taller_probado, true) && self.tropiezos < TROPIEZOS {
            match self.abrir_taller() {
                Ok(t) => self.taller = t,
                Err(e) => {
                    self.tropiezos += 1;
                    self.avisos.push(compositor::aviso(&e));
                }
            }
        }
        self.taller.clone()
    }

    fn abrir_taller(&self) -> Result<Option<Rc<RefCell<Taller>>>, String> {
        let suya = self.graficas.iter().find(|g| g.id == self.grafica).map(|g| g.arquitectura);
        let Some(nombre) = suya else { return Ok(None) };
        let largo = nombre.iter().position(|b| *b == 0).unwrap_or(nombre.len());
        if !core::str::from_utf8(&nombre[..largo]).is_ok_and(Taller::sirve) {
            return Ok(None);
        }
        // La misma conexión: así ve las superficies que se muestran.
        let Some(directo) = &self.directo else { return Ok(None) };
        let canal = directo.canal().duplicar_igual().map_err(|e| format!("video: no se pudo duplicar el canal: {}", e.nombre()))?;
        let mut t = Taller::abrir(Cliente::nuevo(Canal::desde_manija(canal)))?;
        compositor::comprobar(&mut t)?;
        Ok(Some(Rc::new(RefCell::new(t))))
    }

    /// Suelta lo de componer con la gráfica; los compositores lo notan en su cuadro.
    fn cerrar_taller(&mut self) {
        if let Some(t) = self.taller.take() {
            t.borrow_mut().cerrar();
        }
    }

    fn destruir(&self, s: Superficie) {
        if let Some(t) = &self.taller {
            t.borrow_mut().olvidar(s.id());
        }
        let _ = self.video.destruir(s);
    }

    /// Prepara lo que la persona pidió del monitor principal. Va antes de crear sus
    /// superficies.
    fn vestir(&mut self, preferencia: Option<Preferencia>) {
        let mut v = Vestido { preferencia, ..Vestido::default() };
        if let Some(p) = &v.preferencia
            && let Some(g) = self.graficas.iter().find(|g| g.id == self.grafica)
        {
            if p.apagado {
                self.avisos.push(format!("{} es la pantalla principal: no se apaga", p.nombre));
            }
            if p.hdr || p.bits >= 10 {
                let (c, avisos) = color(&self.video, g, self.conector, self.modo, p);
                self.avisos.extend(avisos);
                v.color = Some(c).filter(|c| c.formato != formato::XRGB8888);
            }
            v.variable = p.variable && g.puede(puede::VARIABLE);
            if p.variable && !v.variable {
                self.avisos.push(format!("{}: la gráfica no tiene frecuencia variable", p.nombre));
            }
            if p.escala != 100 || p.giro != 0 || v.color.is_some() {
                let (formato, hdr) = v.color.as_ref().map_or((formato::XRGB8888, false), |c| (c.formato, c.hdr));
                let medida = (self.modo.ancho as i32, self.modo.alto as i32);
                // El brillo y la gama los pone la gráfica, salvo en HDR.
                v.paso = Some(Paso::nuevo(medida, p.escala, p.giro, tono(formato, hdr, 1, Matiz::NEUTRO)));
            }
        }
        self.vestido = v;
        // Medir es para elegir quién copia los puntos tal cual.
        self.medido = self.vestido.paso.is_some();
    }

    /// Los puntos que se componen son los de la superficie.
    pub fn puntero_de_la_grafica(&self) -> bool {
        self.cursor_hw && !self.puntero_propio && self.vestido.paso.is_none()
    }

    fn crear(&self, modo: Modo) -> Result<Vec<Superficie>, String> {
        let formato = self.vestido.color.as_ref().map_or(formato::XRGB8888, |c| c.formato);
        (0..2)
            .map(|_| {
                self.video
                    .crear_superficie(modo.ancho, modo.alto, formato, false)
                    .map_err(|e| dice("CREAR_SUPERFICIE", e))
            })
            .collect()
    }

    /// Lo que se compone para ella.
    pub fn tamano(&self) -> (i32, i32) {
        if let Some(p) = &self.vestido.paso {
            return p.tamano();
        }
        (self.modo.ancho as i32, self.modo.alto as i32)
    }

    pub fn modo(&self) -> &Modo {
        &self.modo
    }

    /// Las dos superficies están por dibujarse enteras.
    pub fn repintar(&mut self) {
        self.puente_al_dia = false;
        let (ancho, alto) = self.tamano();
        for p in &mut self.pendientes {
            *p = Danos::nuevos(ancho, alto);
            p.todo();
        }
    }

    fn escribir(s: &Superficie, lienzo: &[u32], ancho: usize, r: Rect) {
        // SEGURIDAD: cada parte escribe solo sus renglones de la superficie.
        let s = unsafe { Prestado::nuevo(s) };
        let copiar = |parte: usize| {
            let desde = r.y + (parte * RENGLONES) as i32;
            for y in desde..r.abajo().min(desde + RENGLONES as i32) {
                let i = y as usize * ancho + r.x as usize;
                let d = y as usize * s.ver().datos.paso as usize + r.x as usize * 4;
                s.ver().escribir(d, bytes(&lienzo[i..i + r.ancho as usize]));
            }
        };
        let partes = (r.alto.max(0) as usize).div_ceil(RENGLONES);
        if i64::from(r.ancho) * i64::from(r.alto) < POCO {
            (0..partes).for_each(copiar);
        } else {
            repartir(partes, &copiar);
        }
    }

    /// Lleva `nuevas` al puente y hace que la gráfica copie `zonas` a `a`.
    fn copiar_con_grafica(
        &self,
        puente: &Superficie,
        lienzo: &[u32],
        ancho: usize,
        nuevas: &[Rect],
        zonas: &[Rect],
        a: u32,
    ) -> Result<(), ErrorVideo> {
        for &r in nuevas {
            Self::escribir(puente, lienzo, ancho, r);
        }
        let mut vallas = Vec::with_capacity(zonas.len());
        for r in zonas {
            let rect = Rectangulo { x: r.x as u32, y: r.y as u32, ancho: r.ancho as u32, alto: r.alto as u32 };
            let cuerpo = CuerpoCopia { origen: puente.id(), destino: a, rect_origen: rect, rect_destino: rect, color: 0, alfa: 255 };
            vallas.push(self.video.operar(operacion::COPIAR, &cuerpo)?);
        }
        for (motor, valla) in vallas {
            self.video.esperar_valla(motor, valla, PLAZO_COPIA)?;
        }
        Ok(())
    }

    /// Comprueba que la gráfica deja en `s` lo que el procesador puso en el
    /// puente: copia el cuadro al revés, que no se confunde con nada de lo que
    /// hubiera, y lee puntos repartidos. Deja `s` por dibujar entera.
    fn copia_fiel(&self, puente: &Superficie, lienzo: &[u32], s: &Superficie) -> Result<(), String> {
        let (ancho, alto) = (self.modo.ancho as usize, self.modo.alto as usize);
        let mut fila = Vec::with_capacity(ancho);
        for y in 0..alto {
            fila.clear();
            fila.extend(lienzo[y * ancho..(y + 1) * ancho].iter().map(|p| !p));
            puente.escribir(y * puente.datos.paso as usize, bytes(&fila));
        }
        let todo = Rectangulo { x: 0, y: 0, ancho: ancho as u32, alto: alto as u32 };
        let cuerpo = CuerpoCopia { origen: puente.id(), destino: s.id(), rect_origen: todo, rect_destino: todo, color: 0, alfa: 255 };
        let (motor, valla) = self.video.operar(operacion::COPIAR, &cuerpo).map_err(|e| dice("COPIAR", e))?;
        self.video.esperar_valla(motor, valla, PLAZO_COPIA).map_err(|e| dice("ESPERAR_VALLA", e))?;
        let punto = |i: usize, lado: usize| (2 * i + 1) * lado / (2 * MUESTRAS);
        let mut malos = 0;
        let mut primero = None;
        for (x, y) in (0..MUESTRAS * MUESTRAS).map(|k| (punto(k % MUESTRAS, ancho), punto(k / MUESTRAS, alto))) {
            let (hay, va) = (s.pixel(x as u32, y as u32) & 0xff_ffff, !lienzo[y * ancho + x] & 0xff_ffff);
            if hay != va {
                malos += 1;
                primero.get_or_insert((x, y, hay, va));
            }
        }
        match primero {
            None => Ok(()),
            Some((x, y, hay, va)) => Err(format!(
                "la gráfica dijo haber copiado y {} de {} puntos no llegaron; el primero, ({}, {}): {:#08x} en vez de {:#08x}",
                malos,
                MUESTRAS * MUESTRAS,
                x,
                y,
                hay,
                va
            )),
        }
    }

    /// Mide un cuadro entero por el procesador y con la gráfica copiando desde
    /// memoria del sistema, y se queda con el camino más rápido. El de la
    /// gráfica, solo si se comprobó que copia bien (E-272).
    fn medir(&mut self, lienzo: &[u32]) {
        self.medido = true;
        let (ancho, alto) = self.tamano();
        let todo = [Rect::nuevo(0, 0, ancho, alto)];
        let oculta = &self.superficies[self.oculta];
        let desde = Instante::ahora();
        Self::escribir(oculta, lienzo, ancho as usize, todo[0]);
        let procesador = desde.transcurrido().como_us();
        let Ok(puente) = self.video.crear_superficie(ancho as u32, alto as u32, formato::XRGB8888, true) else { return };
        let desde = Instante::ahora();
        let hecho = self.copiar_con_grafica(&puente, lienzo, ancho as usize, &todo, &todo, oculta.id());
        let grafica = desde.transcurrido().como_us();
        match hecho {
            Ok(()) if grafica * 10 < procesador * 8 => match self.copia_fiel(&puente, lienzo, oculta) {
                Ok(()) => self.puente = Some(puente),
                Err(e) => {
                    self.avisos.push(format!("{}; se copia con el procesador", e));
                    let _ = self.video.destruir(puente);
                }
            },
            Ok(()) => drop(self.video.destruir(puente)),
            Err(e) => {
                self.avisos.push(dice("la copia con la gráfica falló; se copia con el procesador", e));
                let _ = self.video.destruir(puente);
            }
        }
    }

    /// Si hay un cuadro que todavía no está a la vista.
    pub fn mostrando(&self) -> bool {
        self.en_vuelo.is_some() || self.aviso.is_some()
    }

    /// ns entre dos cuadros de la principal.
    pub fn periodo_ns(&self) -> u64 {
        1_000_000_000_000 / u64::from(self.modo.milihertz().max(1_000))
    }

    /// Un cuadro acaba de quedar a la vista: el siguiente saldrá un periodo después.
    fn al_compas(&mut self) {
        let (ahora, periodo) = (Instante::ahora().como_ns().max(0) as u64, self.periodo_ns());
        let lejos = (ahora.saturating_sub(self.compas) % periodo) as i64;
        let lejos = if lejos > periodo as i64 / 2 { lejos - periodo as i64 } else { lejos };
        let seguido = self.compas != 0 && lejos.unsigned_abs() < periodo / 4;
        // Quien avisa se atrasa un poco cada vez: solo se sigue parte de lo que varía.
        self.compas = if seguido { ahora.saturating_add_signed(lejos / 4 - lejos) } else { ahora };
    }

    /// Cuándo se verá lo que se dibuje desde `ahora`. Lo que se mueve se pone donde va a
    /// estar entonces: con la hora en que se empezó, que varía, avanzaría a tirones.
    pub fn a_la_vista_en(&self, ahora: u64) -> u64 {
        const DEJADO: u64 = 1_000_000_000;
        let periodo = self.periodo_ns();
        if self.compas == 0 || ahora.saturating_sub(self.compas) > DEJADO {
            return ahora;
        }
        // Lo que falte de menos para el que empieza ya no llega a él.
        let van = (ahora + periodo / 8).saturating_sub(self.compas).div_ceil(periodo);
        (self.compas + van * periodo).max(ahora)
    }

    /// Si lo que avisa que entró un cuadro llega por los sucesos.
    pub fn con_aviso(&self) -> bool {
        self.con_aviso
    }

    /// Si el servicio está esperando el vsync y no atendería nada más.
    pub fn ocupado(&self) -> bool {
        self.en_vuelo.is_some()
    }

    /// Si ya se vio el primer cuadro del modo.
    pub fn fijado(&self) -> bool {
        self.fijado
    }

    /// El canal por el que llega la respuesta de `MOSTRAR`, si se espera una.
    pub fn respuestas(&self) -> Option<&Canal> {
        self.directo.as_ref().filter(|_| self.en_vuelo.is_some()).map(Conexion::canal)
    }

    /// El canal por el que llegan los sucesos.
    pub fn avisa_por(&self) -> Option<&Canal> {
        self.sucesos.as_ref().map(Suscripcion::canal)
    }

    /// Hasta cuándo se espera el aviso de la principal, si se espera.
    pub fn hasta(&self) -> Option<Instante> {
        self.aviso.map(|a| a.1)
    }

    /// El cuadro pedido con aviso; `None` si no hay o si todavía no entra.
    fn entro(&mut self, esperar: bool) -> Option<Result<(), String>> {
        let (_, hasta) = self.aviso?;
        loop {
            self.leer_sucesos(if esperar { hasta.plazo() } else { plazo_en(Duracion::CERO) });
            if self.aviso.is_none() {
                self.al_compas();
                return Some(Ok(()));
            }
            if hasta.vencido() || self.sucesos.is_none() {
                // Si los avisos no llegan, se espera a cada cuadro; con otras pantallas no,
                // que se detendrían con ella.
                self.aviso = None;
                self.con_aviso &= !self.extras.is_empty();
                return Some(Ok(()));
            }
            if !esperar {
                return None;
            }
        }
    }

    /// Recoge la respuesta del `MOSTRAR` pedido; `None` si no hay ninguno o,
    /// sin `esperar`, si todavía no llegó. Si falló, la superficie pedida
    /// sigue siendo la oculta.
    pub fn mostrado(&mut self, esperar: bool) -> Option<Result<(), String>> {
        if self.aviso.is_some() {
            return self.entro(esperar);
        }
        let (directo, p) = (self.directo.as_ref()?, self.en_vuelo?);
        let hecho = match directo.mirar_mensaje(&p, esperar)? {
            Ok(m) => contestado(&m.datos),
            Err(f) => Err(ErrorVideo { error: f.error, texto: f.texto }),
        };
        self.en_vuelo = None;
        if hecho.is_ok() {
            self.al_compas();
        }
        Some(hecho.map_err(|e| {
            self.oculta = 1 - self.oculta;
            self.repintar();
            dice("MOSTRAR", e)
        }))
    }

    /// Pide que `id` quede a la vista en el vsync, sin esperarlo si se puede.
    /// `true` si ya está a la vista.
    fn pedir_mostrar(&mut self, id: u32) -> Result<bool, ErrorVideo> {
        if self.con_aviso && self.sucesos.is_some() {
            let marca = self.otra_marca();
            let cambio = CambioPantalla::mostrar(self.conector, id);
            match self.video.cambiar(&[(self.grafica, cambio)], cuando::CON_AVISO, marca) {
                Ok(()) => {
                    self.aviso = Some((marca, Instante::ahora().mas(PLAZO_ENTRO)));
                    return Ok(false);
                }
                Err(e) if !self.extras.is_empty() => return Err(e),
                Err(_) => self.con_aviso = false,
            }
        }
        let Some(directo) = &self.directo else { return self.video.mostrar(id, true).map(|_| true) };
        // El cuerpo de `Peticion`: identificador, `a` = en vsync y `b`.
        let mut cuerpo = Escritor::default();
        cuerpo.u32(id).u64(1).u64(0);
        let p = directo.enviar(operacion::MOSTRAR, &cuerpo).map_err(|f| ErrorVideo { error: f.error, texto: f.texto })?;
        self.en_vuelo = Some(p);
        Ok(false)
    }

    fn otra_marca(&mut self) -> u64 {
        self.marca = self.marca.wrapping_add(1);
        self.marca
    }

    /// Enciende el monitor con su modo y esa superficie.
    fn fijar(&self, id: u32) -> Result<(), String> {
        let Some(c) = &self.vestido.color else {
            return self.video.fijar_modo(self.conector, &self.modo, Some(id)).map(|_| ()).map_err(|e| dice("FIJAR_MODO", e));
        };
        let cambio = CambioPantalla {
            senal: Some(Senal::Encender(alloc::boxed::Box::new(c.senal.clone()))),
            planos: alloc::vec![CambioPlano::imagen(id)],
            ..CambioPantalla::de(self.conector)
        };
        self.video.cambiar(&[(self.grafica, cambio)], cuando::AHORA, 0).map_err(|e| dice("CAMBIAR", e))
    }

    /// Lleva a la superficie oculta lo que le falta y la muestra en vsync.
    /// `false` si eso último queda por contestar (`mostrado`).
    pub fn presentar(&mut self, compuesto: &mut Compositor, danos: &Danos) -> Result<bool, String> {
        // La oculta era la que se veía: hasta el vsync no se toca.
        if let Some(hecho) = self.mostrado(true) {
            hecho?;
        }
        if self.superficies.len() != self.pendientes.len() {
            return Err(String::from("la pantalla se quedó sin superficies al cambiar de gráfica"));
        }
        let (ancho, alto) = self.tamano();
        if (compuesto.ancho, compuesto.alto) != (ancho, alto) {
            return Err(String::from("el cuadro compuesto no mide lo que la pantalla"));
        }
        for p in &mut self.pendientes {
            p.sumar(danos);
        }
        let i = self.oculta;
        let mut hecho = compuesto.entregar(&self.superficies[i], self.vestido.paso.as_ref(), self.pendientes[i].zonas())?;
        let entregado = hecho;
        let lienzo = compuesto.pixeles();
        if entregado {
            self.puente_al_dia = false;
        } else if !self.medido {
            self.medir(lienzo);
        }
        let s = &self.superficies[i];
        let zonas = self.pendientes[i].zonas();
        if let Some(puente) = self.puente.as_ref().filter(|_| !entregado) {
            // El puente conserva lo anterior: solo le falta este cuadro.
            let todo = [Rect::nuevo(0, 0, ancho, alto)];
            let nuevas = if self.puente_al_dia { danos.zonas() } else { &todo[..] };
            match self.copiar_con_grafica(puente, lienzo, ancho as usize, nuevas, zonas, s.id()) {
                Ok(()) => (hecho, self.puente_al_dia) = (true, true),
                Err(e) => {
                    self.avisos.push(dice("la copia con la gráfica falló; se sigue con el procesador", e));
                    if let Some(puente) = self.puente.take() {
                        let _ = self.video.destruir(puente);
                    }
                }
            }
        }
        if let Some(paso) = self.vestido.paso.as_ref().filter(|_| !entregado) {
            paso.pasar(s, lienzo, zonas);
        } else if !hecho {
            for &r in zonas {
                Self::escribir(s, lienzo, ancho as usize, r);
            }
        }
        let id = s.id();
        let mut a_la_vista = true;
        if self.fijado {
            a_la_vista = self.pedir_mostrar(id).map_err(|e| dice("MOSTRAR", e))?;
        } else if let Err(e) = self.fijar(id) {
            return Err(self.volver(e));
        } else {
            self.fijado = true;
            // Las del modo anterior ya no se ven.
            for s in self.anterior.take().into_iter().flat_map(|a| a.superficies) {
                self.destruir(s);
            }
            // Un modo nuevo trae la gama de fábrica y sin puntero puesto.
            self.matiz = Some(Matiz::NEUTRO);
            self.poner_cursor();
            if self.vestido.variable {
                let cambio = CambioPantalla { variable: Some(true), ..CambioPantalla::de(self.conector) };
                if let Err(e) = self.video.cambiar(&[(self.grafica, cambio)], cuando::AHORA, 0) {
                    self.avisos.push(dice("CAMBIAR a frecuencia variable", e));
                }
            }
        }
        self.pendientes[i].limpiar();
        self.oculta = 1 - i;
        Ok(a_la_vista)
    }

    /// Cambia de gráfica, de monitor o de modo según `estilo`. `true` si cambia:
    /// entonces hay que componer a `tamano()` y presentar, que es cuando se fija.
    /// Después siempre va `revisar_otras`.
    pub fn cambiar_modo(&mut self, estilo: &Estilo) -> Result<bool, String> {
        if let Some(g) = grafica_pedida(&self.video, estilo) {
            return self.mudar(g, estilo).map(|()| true);
        }
        let nueva = match elegir(&self.video, estilo) {
            Ok(n) => n,
            // Se fue el último monitor de esta gráfica: se sigue en el de otra.
            Err(e) => match self.otra_con_monitor() {
                Some(g) => return self.mudar(g, estilo).map(|()| true),
                None => return Err(e),
            },
        };
        let Eleccion { conector, mut modo, aviso, preferencia } = nueva;
        self.avisos.extend(aviso);
        if estilo.modo.trim() == "automatico" && preferencia.as_ref().is_none_or(|p| p.modo.is_none()) {
            modo = self.de_la_ventana(conector, modo);
        }
        if conector == self.conector && modo == self.modo && preferencia == self.vestido.preferencia {
            return Ok(false);
        }
        if let Some(Err(e)) = self.mostrado(true) {
            self.avisos.push(e);
        }
        // Si era una de las otras, deja de serlo.
        if let Some(i) = self.extras.iter().position(|e| e.clave == (self.grafica, conector)) {
            self.extras.remove(i).apagar(&self.video);
        }
        let (antes, modo_antes) = (self.conector, self.modo);
        (self.conector, self.modo) = (conector, modo);
        let vestido = core::mem::take(&mut self.vestido);
        self.vestir(preferencia);
        let superficies = match self.crear(modo) {
            Ok(s) => s,
            Err(e) => {
                (self.conector, self.modo, self.vestido, self.medido) = (antes, modo_antes, vestido, true);
                return Err(e);
            }
        };
        let superficies = core::mem::replace(&mut self.superficies, superficies);
        self.anterior = Some(Anterior { conector: antes, modo: modo_antes, superficies, vestido });
        if let Some(p) = self.puente.take() {
            let _ = self.video.destruir(p);
        }
        (self.fijado, self.oculta) = (false, 0);
        self.repintar();
        Ok(true)
    }

    /// El anfitrión pide que la pantalla mida esto; lo aplica `cambiar_modo`.
    pub fn pedir_medida(&mut self, ancho: u32, alto: u32) {
        self.medida = Some((ancho, alto));
    }

    /// En una pantalla virtual con el modo en automático, el que sigue a la
    /// ventana del anfitrión; en las demás, `modo`.
    fn de_la_ventana(&mut self, conector: u32, modo: Modo) -> Modo {
        let virtual_ = self.video.conectores().is_ok_and(|c| {
            c.iter().any(|k| k.datos.id == conector && k.datos.tipo == tipo_conector::OTRO)
        });
        if !virtual_ {
            return modo;
        }
        let modos = self.video.modos(conector).unwrap_or_default();
        // Lo que ahora prefiere el controlador: cambia con la ventana en los
        // que se lo dice su propio aparato.
        if let Some(p) = modos.iter().find(|m| m.preferido) {
            let visto = Some((conector, p.ancho, p.alto));
            if self.preferido_visto != visto && (self.preferido_visto.is_some() || self.medida.is_none()) {
                self.medida = Some((p.ancho, p.alto));
            }
            self.preferido_visto = visto;
        }
        let Some((ancho, alto)) = self.medida else { return modo };
        if (modo.ancho, modo.alto) == (ancho, alto) {
            return modo;
        }
        modos
            .iter()
            .find(|m| m.ancho == ancho && m.alto == alto && !m.entrelazado)
            .copied()
            .unwrap_or_else(|| modo_libre(ancho, alto))
    }

    /// Otra gráfica con un monitor, si la principal no tiene ninguno.
    fn otra_con_monitor(&self) -> Option<u32> {
        let hay = nombrados(&self.video).ok()?;
        if hay.iter().any(|h| h.de_la_principal && h.conectado()) {
            return None;
        }
        hay.iter().find(|h| h.conectado()).map(|h| h.red.grafica)
    }

    /// Otra gráfica pasa a ser la principal: se suelta todo y se vuelve a tomar.
    fn mudar(&mut self, a: u32, estilo: &Estilo) -> Result<(), String> {
        if let Some(Err(e)) = self.mostrado(true) {
            self.avisos.push(e);
        }
        for e in core::mem::take(&mut self.extras) {
            e.apagar(&self.video);
        }
        // Su espacio es de la gráfica que se deja.
        self.cerrar_taller();
        self.taller_probado = false;
        self.video.soltar().map_err(|e| dice("SOLTAR", e))?;
        let viejas = core::mem::take(&mut self.superficies);
        let anteriores = self.anterior.take().into_iter().flat_map(|a| a.superficies);
        for s in viejas.into_iter().chain(anteriores).chain(self.puente.take()).chain(self.cursor.take()) {
            let _ = self.video.destruir(s);
        }
        if let Err(e) = self.video.elegir_principal(Some(a)) {
            self.avisos.push(dice("PRINCIPAL", e));
        }
        let Eleccion { conector, modo, aviso, preferencia } = elegir(&self.video, estilo)?;
        self.avisos.extend(aviso);
        self.video.tomar().map_err(|e| dice("TOMAR", e))?;
        self.mirar_graficas();
        (self.conector, self.modo) = (conector, modo);
        self.vestir(preferencia);
        self.superficies = self.crear(modo)?;
        (self.fijado, self.oculta, self.cursor_hw) = (false, 0, true);
        self.repintar();
        Ok(())
    }

    // --- Las demás pantallas ---------------------------------------------------------------

    /// Enciende, cambia y apaga las demás pantallas para que estén las que la persona
    /// quiere, y dice dónde va cada una de `extras`, en su orden. `de_nuevo`: algo
    /// cambió, se prueban otra vez las que habían fallado.
    pub fn revisar_otras(&mut self, estilo: &Estilo, de_nuevo: bool) -> Vec<(ClaveVista, Rect)> {
        if de_nuevo {
            self.fallidas.clear();
        }
        self.mirar_graficas();
        let hay = match nombrados(&self.video) {
            Ok(h) => h,
            Err(e) => {
                self.avisos.push(e);
                Vec::new()
            }
        };
        let quiere = &estilo.pantallas;
        let mut deben: Vec<(PantallaRed, Preferencia, GraficaRed)> = Vec::new();
        for h in &hay {
            let clave = (h.red.grafica, h.red.conector);
            if clave == (self.grafica, self.conector) {
                self.nombre = String::from(h.red.nombre());
                let con_brillo = h.red.es(es::CON_BRILLO);
                if con_brillo != self.con_brillo {
                    self.con_brillo = con_brillo;
                    // Ninguna que se pida: la siguiente `gama` la vuelve a poner.
                    self.matiz = None;
                }
                continue;
            }
            let Some(g) = self.graficas.iter().find(|g| g.id == clave.0 && g.id != HEREDADA) else { continue };
            if !h.conectado() || g.estado != estado_grafica::EN_MARCHA || self.fallidas.contains(&clave) {
                continue;
            }
            let pref = quiere.monitores.iter().find(|p| h.se_llama(&p.nombre)).cloned();
            let pref = pref.unwrap_or_else(|| Preferencia::nueva(h.red.nombre()));
            if pref.apagado {
                // Pudo dejarla encendida el firmware.
                if h.red.es(es::ENCENDIDA) && !self.extras.iter().any(|e| e.clave == clave) {
                    let cambio = CambioPantalla { senal: Some(Senal::Apagar), ..CambioPantalla::de(clave.1) };
                    if let Err(e) = self.video.cambiar(&[(clave.0, cambio)], cuando::AHORA, 0) {
                        nv::eprintln!("escritorio: {}: {}", h.red.nombre(), dice("CAMBIAR para apagarla", e));
                    }
                }
                continue;
            }
            let usadas = deben.iter().filter(|d| d.0.grafica == g.id).count() + usize::from(g.principal != 0);
            if usadas >= g.pantallas as usize {
                self.avisos.push(format!("{} no se enciende: su gráfica muestra {} pantallas a la vez", h.red.nombre(), g.pantallas));
                continue;
            }
            deben.push((h.red, pref, *g));
        }
        let lugar = |clave: ClaveVista| deben.iter().position(|d| (d.0.grafica, d.0.conector) == clave);
        let (siguen, sobran): (Vec<Extra>, Vec<Extra>) =
            core::mem::take(&mut self.extras).into_iter().partition(|e| lugar(e.clave).is_some_and(|i| e.sirve(&deben[i].1)));
        for e in sobran {
            e.apagar(&self.video);
        }
        self.extras = siguen;
        for (red, pref, g) in &deben {
            let clave = (red.grafica, red.conector);
            if self.extras.iter().any(|e| e.clave == clave) {
                continue;
            }
            match Extra::nueva(&self.video, g, red, pref, estilo) {
                Ok((e, avisos)) => {
                    self.avisos.extend(avisos);
                    self.extras.push(e);
                }
                Err(e) => {
                    self.avisos.push(e);
                    self.fallidas.push(clave);
                }
            }
        }
        self.extras.sort_by_key(|e| lugar(e.clave));
        self.dar_corriente(quiere.sin_dedicada);
        let (ancho, alto) = self.tamano();
        let pedidos: Vec<_> = self
            .extras
            .iter()
            .map(|e| (lugar(e.clave).map(|i| deben[i].1.lugar).unwrap_or_default(), e.tamano()))
            .collect();
        let lugares = plano::colocar(Rect::nuevo(0, 0, ancho, alto), &pedidos);
        self.extras.iter().map(|e| e.clave).zip(lugares).collect()
    }

    /// Le quita la corriente a las gráficas que no muestran nada, o se la devuelve.
    fn dar_corriente(&mut self, sin_dedicada: bool) {
        for g in self.graficas.iter().filter(|g| g.principal == 0 && g.id != HEREDADA) {
            let usada = self.extras.iter().any(|e| e.clave.0 == g.id);
            let hecho = if sin_dedicada && !usada && g.estado == estado_grafica::EN_MARCHA {
                self.despertadas.retain(|d| *d != g.id);
                self.video.corriente(g.id, false)
            } else if !sin_dedicada && g.estado == estado_grafica::APAGADA && !self.despertadas.contains(&g.id) {
                self.despertadas.push(g.id);
                self.video.corriente(g.id, true)
            } else {
                continue;
            };
            if let Err(e) = hecho {
                nv::eprintln!("escritorio: {}: {}", g.aparato(), dice("CORRIENTE", e));
            }
        }
    }

    /// Muestra lo compuesto en una de las demás. `Err` con `true`: falló demasiado y ya
    /// no está; va `revisar_otras`.
    pub fn presentar_en(&mut self, i: usize, danos: &Danos) -> Result<(), (String, bool)> {
        let (marca, oye) = (self.otra_marca(), self.sucesos.is_some());
        let Some(e) = self.extras.get_mut(i) else { return Ok(()) };
        let hecho = e.presentar(&self.video, danos, marca, oye);
        if let Err((_, true)) = &hecho {
            let e = self.extras.remove(i);
            self.fallidas.push(e.clave);
            e.apagar(&self.video);
        }
        hecho
    }

    /// El modo nuevo no entró: el servicio ya volvió al anterior.
    fn volver(&mut self, causa: String) -> String {
        if let Some(a) = self.anterior.take() {
            let nuevas = core::mem::replace(&mut self.superficies, a.superficies);
            for s in nuevas {
                self.destruir(s);
            }
            (self.conector, self.modo, self.vestido) = (a.conector, a.modo, a.vestido);
            (self.fijado, self.medido, self.oculta) = (true, true, 0);
            self.repintar();
        }
        causa
    }

    /// Pone esa imagen en el cursor de la gráfica.
    pub fn forma(&mut self, imagen: &[u32], punta: (u32, u32)) {
        if !self.puntero_de_la_grafica() || !self.fijado {
            return;
        }
        if self.cursor.is_none() {
            match self.video.crear_superficie(LADO as u32, LADO as u32, formato::ARGB8888, false) {
                Ok(s) => self.cursor = Some(s),
                Err(e) => return self.sin_cursor(dice("CREAR_SUPERFICIE del cursor", e)),
            }
        }
        let Some(s) = &self.cursor else { return };
        for y in 0..LADO {
            // La gráfica lo quiere premultiplicado.
            let mut fila = [0u32; LADO];
            for (d, p) in fila.iter_mut().zip(&imagen[y * LADO..(y + 1) * LADO]) {
                let a = p >> 24;
                let c = |de: u32| ((p >> de & 0xff) * a + 127) / 255 << de;
                *d = if a == 255 { *p } else { a << 24 | c(16) | c(8) | c(0) };
            }
            s.escribir(y * s.datos.paso as usize, bytes(&fila));
        }
        self.punta = punta;
        self.poner_cursor();
    }

    fn poner_cursor(&mut self) {
        let Some(s) = &self.cursor else { return };
        if self.oculto || !self.puntero_de_la_grafica() {
            return;
        }
        // El servicio no lo atendería hasta el vsync: lo hace `mover_cursor` al contestar.
        self.por_poner = self.ocupado();
        if self.por_poner {
            self.puesto = None;
            return;
        }
        if let Err(e) = self.video.cursor(s.id(), self.punta.0, self.punta.1) {
            self.sin_cursor(dice("CURSOR", e));
        }
        self.puesto = None;
    }

    pub fn mover_cursor(&mut self, x: i32, y: i32) {
        // El servicio no lo atendería hasta el vsync: se mueve al contestar.
        if self.ocupado() || !self.puntero_de_la_grafica() || !self.fijado || self.cursor.is_none() {
            return;
        }
        if core::mem::take(&mut self.oculto) || self.por_poner {
            self.poner_cursor();
        }
        let (factor, (de_x, de_y)) = self.zoom;
        let en = |v: i32, de: i64| {
            if factor == 65536 { v } else { ((((i64::from(v) << 16) + 32768 - de) * i64::from(factor)) >> 32) as i32 }
        };
        let (x, y) = (en(x, de_x), en(y, de_y));
        if self.puesto == Some((x, y)) {
            return;
        }
        self.puesto = Some((x, y));
        if let Err(e) = self.video.mover_cursor(x, y) {
            self.sin_cursor(dice("MOVER_CURSOR", e));
        }
    }

    /// Quién dibuja el puntero: el escritorio, o la gráfica si puede.
    pub fn dibujar_puntero(&mut self, propio: bool) {
        if propio && !self.puntero_propio {
            self.esconder_cursor();
        }
        self.puntero_propio = propio;
        self.poner_cursor();
    }

    /// Lo que se acerca la pantalla, para poner el puntero donde se ve lo que señala.
    pub fn acercar(&mut self, factor: i32, esquina: (i64, i64)) {
        self.zoom = (factor.max(65536), esquina);
    }

    /// Quita la imagen de todos los monitores (se duermen) o la devuelve. Al volver hay
    /// que componer todo de nuevo: el primer cuadro los enciende.
    pub fn apagar_imagen(&mut self, apagar: bool) -> Result<(), String> {
        if apagar == self.apagada {
            return Ok(());
        }
        if apagar {
            if let Some(Err(e)) = self.mostrado(true) {
                self.avisos.push(e);
            }
            self.video.apagar().map_err(|e| dice("APAGAR", e))?;
            for e in &mut self.extras {
                e.sin_imagen(&self.video);
            }
        }
        self.apagada = apagar;
        self.fijado = false;
        self.repintar();
        Ok(())
    }

    /// Sin imagen: no se compone ni se muestra nada.
    pub fn apagada(&self) -> bool {
        self.apagada
    }

    /// El puntero pasó a otra pantalla, o no se quiere ver.
    pub fn esconder_cursor(&mut self) {
        if self.oculto || self.ocupado() {
            return;
        }
        self.oculto = true;
        if self.cursor.is_some() && self.fijado && self.puntero_de_la_grafica() {
            let _ = self.video.cursor(0, 0, 0);
        }
    }

    fn sin_cursor(&mut self, causa: String) {
        self.cursor_hw = false;
        let _ = self.video.cursor(0, 0, 0);
        self.avisos.push(format!("{}; el puntero lo dibuja el escritorio", causa));
    }

    /// `true` si hay que volver a dibujar.
    pub fn matizar(&mut self, m: Matiz) -> bool {
        if !self.fijado || self.matiz == Some(m) {
            return false;
        }
        self.matiz = Some(m);
        let mut aqui = m;
        if self.con_brillo {
            // La luz del panel; la tabla queda solo para la gama.
            match self.video.fijar_brillo(self.grafica, self.conector, (m.brillo.min(100) * 65535 / 100) as u16) {
                Ok(_) => aqui.brillo = 100,
                Err(e) => self.avisos.push(dice("BRILLO", e)),
            }
        }
        if let (Some(c), Some(paso)) = (&self.vestido.color, &mut self.vestido.paso)
            && c.hdr
        {
            paso.tono = tono(c.formato, true, 1, aqui);
            self.repintar();
            return true;
        }
        let hecho = if aqui == Matiz::NEUTRO {
            self.video.gama(None)
        } else {
            self.video.gama(Some(&tabla_gama(aqui)))
        };
        if let Err(e) = hecho {
            self.avisos.push(dice("GAMA", e));
        }
        false
    }

    /// Tras `RECUPERADO`: se vuelve a poner todo.
    pub fn recuperar(&mut self) {
        // Lo que tenía en su memoria se perdió.
        self.cerrar_taller();
        self.taller_probado = false;
        self.repintar();
        self.matiz = Some(Matiz::NEUTRO);
        self.extras.iter_mut().for_each(Extra::repintar);
    }

    /// Lo que se avisó desde la última vez, sin esperar.
    pub fn sucesos(&mut self) -> Sucesos {
        self.leer_sucesos(plazo_en(Duracion::CERO));
        core::mem::take(&mut self.visto)
    }

    /// Lee lo que haya llegado; espera el primero hasta `plazo`.
    fn leer_sucesos(&mut self, mut plazo: nv::interfaz::Instante) {
        while let Some(s) = &self.sucesos {
            let e = match s.esperar_todo(plazo) {
                Ok(e) => e,
                Err(nv::Error::PlazoVencido | nv::Error::DebeEsperar) => break,
                Err(_) => {
                    self.sucesos = None;
                    break;
                }
            };
            plazo = plazo_en(Duracion::CERO);
            match e.tipo {
                evento::CONEXION => self.visto.conexion = true,
                evento::RECUPERADO => self.visto.recuperado = true,
                evento::ENTRO => {
                    if self.aviso.is_some_and(|a| a.0 == e.dato) {
                        self.aviso = None;
                    }
                    self.extras.iter_mut().for_each(|x| x.entro(e.dato));
                }
                evento::RECUPERADA => {
                    self.extras.iter_mut().filter(|x| x.clave.0 == e.grafica).for_each(Extra::repintar);
                    self.visto.otras = true;
                }
                evento::PANTALLAS | evento::GRAFICAS => self.visto.otras = true,
                _ => {}
            }
        }
    }

    /// Devuelve la pantalla a la consola del núcleo.
    pub fn soltar(&mut self) -> Result<(), String> {
        if self.soltada {
            return Ok(());
        }
        self.soltada = true;
        if self.cursor.is_some() {
            let _ = self.video.cursor(0, 0, 0);
        }
        self.video.soltar().map_err(|e| dice("SOLTAR", e))
    }
}

/// La gráfica que la persona eligió, si no es la principal y tiene un monitor: la del
/// monitor principal que nombró o la que nombró ella misma.
fn grafica_pedida(video: &Cliente, estilo: &Estilo) -> Option<u32> {
    let quiere = &estilo.pantallas;
    if quiere.principal.is_none() && quiere.grafica.is_none() {
        return None;
    }
    let hay = nombrados(video).ok()?;
    let conectados = || hay.iter().filter(|h| h.conectado());
    let por_monitor = quiere.principal.as_ref().and_then(|n| conectados().find(|h| h.se_llama(n)));
    let por_aparato = || quiere.grafica.as_ref().and_then(|a| conectados().find(|h| h.aparato == *a));
    por_monitor.or_else(por_aparato).filter(|h| !h.de_la_principal).map(|h| h.red.grafica)
}

impl Drop for Pantalla {
    fn drop(&mut self) {
        if let Err(e) = self.soltar() {
            nv::eprintln!("escritorio: {}", e);
        }
    }
}

/// Lo que dice la `Respuesta` del servicio (sin el identificador): el estado
/// al principio, el largo del texto en el byte 12 y el texto desde el 32.
fn contestado(r: &[u8]) -> Result<(), ErrorVideo> {
    let palabra = |i: usize| r.get(i..i + 4).and_then(|b| b.first_chunk::<4>()).map(|b| u32::from_le_bytes(*b));
    let (Some(estado), Some(largo)) = (palabra(0), palabra(12)) else { return Err(nv::Error::FormatoInvalido.into()) };
    if estado == 0 {
        return Ok(());
    }
    let resto = r.get(32..).unwrap_or(&[]);
    let texto = String::from_utf8_lossy(&resto[..(largo as usize).min(resto.len())]).into_owned();
    let error = nv::Error::desde_codigo(i64::from(estado as i32)).unwrap_or(nv::Error::FormatoInvalido);
    Err(ErrorVideo { error, texto })
}

/// Logaritmo natural de un número positivo (sin biblioteca matemática).
pub(crate) fn logaritmo(mut x: f64) -> f64 {
    let mut potencias = 0i32;
    while x > 1.5 {
        x /= 2.0;
        potencias += 1;
    }
    while x < 0.75 {
        x *= 2.0;
        potencias -= 1;
    }
    let y = (x - 1.0) / (x + 1.0);
    let y2 = y * y;
    let (mut termino, mut suma) = (y, 0.0);
    for k in 0..12 {
        suma += termino / f64::from(2 * k + 1);
        termino *= y2;
    }
    2.0 * suma + f64::from(potencias) * core::f64::consts::LN_2
}

pub(crate) fn exponencial(x: f64) -> f64 {
    let n = (x / core::f64::consts::LN_2) as i32 - i32::from(x < 0.0);
    let r = x - f64::from(n) * core::f64::consts::LN_2;
    let (mut termino, mut suma) = (1.0, 1.0);
    for k in 1..14 {
        termino *= r / f64::from(k);
        suma += termino;
    }
    let mut factor = 1.0;
    for _ in 0..n.unsigned_abs().min(1000) {
        factor *= if n < 0 { 0.5 } else { 2.0 };
    }
    suma * factor
}

/// Una curva de `entradas` valores de 0 a 65535 con ese brillo y gama, en centésimas.
pub(crate) fn curva_de_gama(brillo: u32, gama: u32, entradas: usize) -> Vec<u16> {
    let exponente = 100.0 / f64::from(gama.clamp(30, 300));
    let tope = 65535.0 * f64::from(brillo.min(100)) / 100.0;
    let ultima = entradas.max(2) - 1;
    (0..entradas)
        .map(|i| {
            if i == 0 {
                return 0;
            }
            let v = exponencial(exponente * logaritmo(i as f64 / ultima as f64));
            (v * tope + 0.5).min(65535.0) as u16
        })
        .collect()
}

pub fn tabla_gama(m: Matiz) -> [[u16; 3]; ENTRADAS_GAMA] {
    let mut tabla = [[0u16; 3]; ENTRADAS_GAMA];
    for (e, v) in tabla.iter_mut().zip(curva_de_gama(m.brillo, m.gama, ENTRADAS_GAMA)) {
        *e = [m.canal(v, 0), m.canal(v, 1), m.canal(v, 2)];
    }
    tabla
}
