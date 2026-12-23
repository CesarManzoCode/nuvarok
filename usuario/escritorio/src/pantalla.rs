//! La pantalla tomada al servicio `video`: dos superficies que se muestran en
//! vsync, a las que se copia solo lo dañado (nunca se leen), el cursor de la
//! gráfica y la vuelta a la consola, siempre (`Drop`).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use dibujo::Rect;
use nv::tiempo::{Duracion, Instante, plazo_en};
use video::cliente::{Cliente, ErrorVideo, Superficie, Suscripcion};
use video::interfaz::Modo;
use video::protocolo::{CuerpoCopia, ENTRADAS_GAMA, Rectangulo, evento, formato, operacion};

use crate::cursor::LADO;
use crate::dano::Danos;

/// Cuánto se espera una copia de la gráfica antes de seguir sin ella.
const PLAZO_COPIA: Duracion = Duracion::desde_ms(500);
/// Puntos por lado que se leen para comprobar una copia de la gráfica.
const MUESTRAS: usize = 32;

fn dice(que: &str, e: ErrorVideo) -> String {
    format!("video: {}: {}", que, e)
}

/// Los píxeles como bytes, para escribirlos en una superficie.
fn bytes(p: &[u32]) -> &[u8] {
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

/// El conector y el modo que tocan, y un aviso si no es lo que se pidió.
fn elegir(video: &Cliente, pedido: &str) -> Result<(u32, Modo, Option<String>), String> {
    let estado = video.estado().map_err(|e| dice("ESTADO", e))?;
    let conectores = video.conectores().map_err(|e| dice("CONECTORES", e))?;
    let conectado = |c: &u32| conectores.iter().any(|k| k.datos.id == *c && k.datos.conectado != 0);
    let conector = Some(estado.conector)
        .filter(conectado)
        .or_else(|| conectores.iter().find(|k| k.datos.conectado != 0).map(|k| k.datos.id))
        .ok_or_else(|| String::from("video: no hay ningún monitor conectado"))?;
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
    let Some((ancho, alto, ritmo)) = modo_pedido(pedido) else {
        let aviso = (pedido.trim() != "automatico")
            .then(|| format!("pantalla.modo = «{}» no se entiende: queda el modo puesto", pedido));
        return Ok((conector, automatico(&modos)?, aviso));
    };
    let distancia = |m: &Modo| u64::from(m.milihertz()).abs_diff(ritmo.saturating_mul(1000));
    let hallado = modos.as_ref().ok().and_then(|ms| {
        ms.iter()
            .filter(|m| m.ancho == ancho && m.alto == alto && !m.entrelazado && distancia(m) < 1500)
            .min_by_key(|m| distancia(m))
            .copied()
    });
    match hallado {
        Some(m) => Ok((conector, m, None)),
        None => {
            let aviso = format!("el monitor no tiene {}×{} a {} Hz: queda el modo puesto", ancho, alto, ritmo);
            Ok((conector, automatico(&modos)?, Some(aviso)))
        }
    }
}

struct Anterior {
    conector: u32,
    modo: Modo,
    superficies: Vec<Superficie>,
}

pub struct Pantalla {
    video: Cliente,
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
    medido: bool,
    cursor: Option<Superficie>,
    punta: (u32, u32),
    /// Dónde se puso el puntero de la gráfica por última vez.
    puesto: Option<(i32, i32)>,
    /// El cursor de la gráfica sirve (si no, lo dibuja el escritorio).
    pub cursor_hw: bool,
    anterior: Option<Anterior>,
    brillo_gama: (u32, u32),
    soltada: bool,
    /// Lo que conviene contar (modo no encontrado, vuelta al procesador…).
    pub avisos: Vec<String>,
}

impl Pantalla {
    /// Toma la pantalla con el modo pedido. El modo se fija al mostrar el
    /// primer cuadro, así no se ve una superficie vacía.
    pub fn tomar(video: Cliente, pedido: &str) -> Result<Pantalla, String> {
        let (conector, modo, aviso) = elegir(&video, pedido)?;
        video.tomar().map_err(|e| dice("TOMAR", e))?;
        // Desde aquí soltar al fallar lo hace `Drop`.
        let mut p = Pantalla {
            video,
            sucesos: None,
            conector,
            modo,
            superficies: Vec::new(),
            pendientes: Default::default(),
            oculta: 0,
            fijado: false,
            puente: None,
            medido: false,
            cursor: None,
            punta: (0, 0),
            puesto: None,
            cursor_hw: true,
            anterior: None,
            brillo_gama: (100, 100),
            soltada: false,
            avisos: aviso.into_iter().collect(),
        };
        p.superficies = p.crear(modo)?;
        p.repintar();
        match p.video.suscribir(evento::CONEXION | evento::RECUPERADO) {
            Ok(s) => p.sucesos = Some(s),
            Err(e) => p.avisos.push(dice("no se oirán los cambios de monitor (SUSCRIBIR)", e)),
        }
        Ok(p)
    }

    fn crear(&self, modo: Modo) -> Result<Vec<Superficie>, String> {
        (0..2)
            .map(|_| {
                self.video
                    .crear_superficie(modo.ancho, modo.alto, formato::XRGB8888, false)
                    .map_err(|e| dice("CREAR_SUPERFICIE", e))
            })
            .collect()
    }

    pub fn tamano(&self) -> (i32, i32) {
        (self.modo.ancho as i32, self.modo.alto as i32)
    }

    pub fn modo(&self) -> &Modo {
        &self.modo
    }

    /// Las dos superficies están por dibujarse enteras.
    pub fn repintar(&mut self) {
        let (ancho, alto) = self.tamano();
        for p in &mut self.pendientes {
            *p = Danos::nuevos(ancho, alto);
            p.todo();
        }
    }

    fn escribir(s: &Superficie, lienzo: &[u32], ancho: usize, r: Rect) {
        for y in r.y..r.abajo() {
            let i = y as usize * ancho + r.x as usize;
            let d = y as usize * s.datos.paso as usize + r.x as usize * 4;
            s.escribir(d, bytes(&lienzo[i..i + r.ancho as usize]));
        }
    }

    fn copiar_con_grafica(&self, puente: &Superficie, lienzo: &[u32], ancho: usize, zonas: &[Rect], a: u32) -> Result<(), ErrorVideo> {
        for &r in zonas {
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
        let hecho = self.copiar_con_grafica(&puente, lienzo, ancho as usize, &todo, oculta.id());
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

    /// Lleva a la superficie oculta lo que le falta y la muestra en vsync.
    pub fn presentar(&mut self, lienzo: &[u32], danos: &Danos) -> Result<(), String> {
        let (ancho, alto) = self.tamano();
        if lienzo.len() < (ancho * alto) as usize {
            return Err(String::from("el cuadro compuesto no mide lo que la pantalla"));
        }
        for p in &mut self.pendientes {
            p.sumar(danos);
        }
        if !self.medido {
            self.medir(lienzo);
        }
        let i = self.oculta;
        let s = &self.superficies[i];
        let zonas = self.pendientes[i].zonas();
        let mut hecho = false;
        if let Some(puente) = &self.puente {
            match self.copiar_con_grafica(puente, lienzo, ancho as usize, zonas, s.id()) {
                Ok(()) => hecho = true,
                Err(e) => {
                    self.avisos.push(dice("la copia con la gráfica falló; se sigue con el procesador", e));
                    if let Some(puente) = self.puente.take() {
                        let _ = self.video.destruir(puente);
                    }
                }
            }
        }
        if !hecho {
            for &r in zonas {
                Self::escribir(s, lienzo, ancho as usize, r);
            }
        }
        let id = s.id();
        if self.fijado {
            self.video.mostrar(id, true).map_err(|e| dice("MOSTRAR", e))?;
        } else if let Err(e) = self.video.fijar_modo(self.conector, &self.modo, Some(id)) {
            return Err(self.volver(dice("FIJAR_MODO", e)));
        } else {
            self.fijado = true;
            // Las del modo anterior ya no se ven.
            for s in self.anterior.take().into_iter().flat_map(|a| a.superficies) {
                let _ = self.video.destruir(s);
            }
            // Un modo nuevo trae la gama de fábrica y sin puntero puesto.
            self.brillo_gama = (100, 100);
            self.poner_cursor();
        }
        self.pendientes[i].limpiar();
        self.oculta = 1 - i;
        Ok(())
    }

    /// Cambia de modo o de monitor según `pedido`. `true` si cambia: entonces
    /// hay que componer a `tamano()` y presentar, que es cuando se fija.
    pub fn cambiar_modo(&mut self, pedido: &str) -> Result<bool, String> {
        let (conector, modo, aviso) = elegir(&self.video, pedido)?;
        self.avisos.extend(aviso);
        if conector == self.conector && modo == self.modo {
            return Ok(false);
        }
        let superficies = self.crear(modo)?;
        let anterior = Anterior { conector: self.conector, modo: self.modo, superficies: core::mem::replace(&mut self.superficies, superficies) };
        self.anterior = Some(anterior);
        (self.conector, self.modo) = (conector, modo);
        if let Some(p) = self.puente.take() {
            let _ = self.video.destruir(p);
        }
        (self.medido, self.fijado, self.oculta) = (false, false, 0);
        self.repintar();
        Ok(true)
    }

    /// El modo nuevo no entró: el servicio ya volvió al anterior.
    fn volver(&mut self, causa: String) -> String {
        if let Some(a) = self.anterior.take() {
            let nuevas = core::mem::replace(&mut self.superficies, a.superficies);
            for s in nuevas {
                let _ = self.video.destruir(s);
            }
            (self.conector, self.modo) = (a.conector, a.modo);
            (self.fijado, self.medido, self.oculta) = (true, true, 0);
            self.repintar();
        }
        causa
    }

    /// Pone esa imagen en el cursor de la gráfica.
    pub fn forma(&mut self, imagen: &[u32], punta: (u32, u32)) {
        if !self.cursor_hw || !self.fijado {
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
            s.escribir(y * s.datos.paso as usize, bytes(&imagen[y * LADO..(y + 1) * LADO]));
        }
        self.punta = punta;
        self.poner_cursor();
    }

    fn poner_cursor(&mut self) {
        let Some(s) = &self.cursor else { return };
        if self.cursor_hw && let Err(e) = self.video.cursor(s.id(), self.punta.0, self.punta.1) {
            self.sin_cursor(dice("CURSOR", e));
        }
        self.puesto = None;
    }

    pub fn mover_cursor(&mut self, x: i32, y: i32) {
        if !self.cursor_hw || !self.fijado || self.cursor.is_none() || self.puesto == Some((x, y)) {
            return;
        }
        self.puesto = Some((x, y));
        if let Err(e) = self.video.mover_cursor(x, y) {
            self.sin_cursor(dice("MOVER_CURSOR", e));
        }
    }

    fn sin_cursor(&mut self, causa: String) {
        self.cursor_hw = false;
        let _ = self.video.cursor(0, 0, 0);
        self.avisos.push(format!("{}; el puntero lo dibuja el escritorio", causa));
    }

    /// Brillo (5 a 100) y gama (30 a 300), en centésimas.
    pub fn gama(&mut self, brillo: u32, gama: u32) {
        if !self.fijado || self.brillo_gama == (brillo, gama) {
            return;
        }
        let hecho = if (brillo, gama) == (100, 100) {
            self.video.gama(None)
        } else {
            self.video.gama(Some(&tabla_gama(brillo, gama)))
        };
        self.brillo_gama = (brillo, gama);
        if let Err(e) = hecho {
            self.avisos.push(dice("GAMA", e));
        }
    }

    /// Tras `RECUPERADO`: se vuelve a poner todo.
    pub fn recuperar(&mut self) {
        self.repintar();
        self.brillo_gama = (100, 100);
    }

    /// Sin esperar: (cambió un monitor, se recuperó la gráfica).
    pub fn sucesos(&mut self) -> (bool, bool) {
        let (mut conexion, mut recuperado) = (false, false);
        while let Some(s) = &self.sucesos {
            match s.esperar(plazo_en(Duracion::CERO)) {
                Ok(e) => {
                    conexion |= e.tipo == evento::CONEXION;
                    recuperado |= e.tipo == evento::RECUPERADO;
                }
                Err(nv::Error::PlazoVencido | nv::Error::DebeEsperar) => break,
                Err(_) => self.sucesos = None,
            }
        }
        (conexion, recuperado)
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

impl Drop for Pantalla {
    fn drop(&mut self) {
        if let Err(e) = self.soltar() {
            nv::eprintln!("escritorio: {}", e);
        }
    }
}

/// Logaritmo natural de un número positivo (sin biblioteca matemática).
fn logaritmo(mut x: f64) -> f64 {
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

fn exponencial(x: f64) -> f64 {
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

pub fn tabla_gama(brillo: u32, gama: u32) -> [[u16; 3]; ENTRADAS_GAMA] {
    let exponente = 100.0 / f64::from(gama.clamp(30, 300));
    let tope = 65535.0 * f64::from(brillo.min(100)) / 100.0;
    let mut tabla = [[0u16; 3]; ENTRADAS_GAMA];
    for (i, e) in tabla.iter_mut().enumerate().skip(1) {
        let v = exponencial(exponente * logaritmo(i as f64 / (ENTRADAS_GAMA - 1) as f64));
        *e = [(v * tope + 0.5).min(65535.0) as u16; 3];
    }
    tabla
}
