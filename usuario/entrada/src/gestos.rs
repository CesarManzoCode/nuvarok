//! Los gestos de un panel táctil: de los contactos de cada instante a
//! movimiento, rueda, botones y gestos. Toque con uno, dos y tres dedos,
//! toque y arrastrar, desplazar con dos (con inercia), pellizcar, deslizar con
//! tres o cuatro, zonas de botón, palma y quietud al escribir.
//!
//! Las posiciones se llevan en micrómetros desde la esquina del panel, así los
//! umbrales valen para cualquier tamaño.

use alloc::vec::Vec;

use biblioteca::tiempo::{Duracion, Instante};
use controlador::familias::entrada::{Contacto, PASOS_RUEDA, Superficie, boton};

use crate::config::{Clic, Config};
use crate::puntero::raiz;
use crate::red::{fase, gesto};

/// Lo que hace un panel.
#[derive(Clone, Copy, Debug)]
pub enum Accion {
    /// Micrómetros de dedo y el tiempo en que se recorrieron.
    Mover { dx: i32, dy: i32, dt_us: u32 },
    Rueda { vertical: i32, horizontal: i32 },
    Boton { codigo: u16, presionado: bool },
    /// Desplazamiento en décimas de milímetro y escala en milésimas.
    Gesto { codigo: u16, dedos: u8, fase: u8, dx: i32, dy: i32, escala: i32 },
}

/// Lo que dura como mucho un toque, y lo que se espera al segundo para arrastrar.
const TOQUE: Duracion = Duracion::desde_ms(180);
/// Lo que se puede mover un dedo que solo toca.
const TOQUE_MOVIDO: i32 = 1_500;
/// El dedo al hundir un clic no mueve el puntero.
const QUIETO_AL_HUNDIR: Duracion = Duracion::desde_ms(80);
/// Tras la última tecla, los dedos que lleguen no cuentan.
const TRAS_ESCRIBIR: Duracion = Duracion::desde_ms(500);
/// Cuánto recorren dos dedos para un diente de rueda.
const POR_DIENTE: i64 = 4_000;
const EMPIEZA_DESPLAZAR: i32 = 1_500;
const EMPIEZA_PELLIZCO: i32 = 4_000;
const EMPIEZA_DESLIZAR: i32 = 10_000;
/// Un contacto más grande que esto es la palma.
const PALMA: i32 = 25_000;
/// Inercia: paso, velocidad en mm/s para empezar y para parar, y lo que queda
/// en cada paso.
const PASO_INERCIA: Duracion = Duracion::desde_ms(16);
const INERCIA_DESDE: i64 = 80;
const INERCIA_HASTA: i64 = 20;
const INERCIA_QUEDA: i64 = 95;
/// Tras desplazar, lo que se espera antes de que el dedo que queda mueva el
/// puntero: casi nunca se levantan los dos a la vez.
const AL_DEJAR_DE_DESPLAZAR: Duracion = Duracion::desde_ms(150);
/// De cuánto atrás se mide la velocidad al levantar.
const VENTANA: Duracion = Duracion::desde_ms(100);
const MAX_DEDOS: usize = 16;

#[derive(Clone, Copy)]
struct Dedo {
    id: u32,
    inicio: (i32, i32),
    ahora: (i32, i32),
    /// Lo recorrido desde el cuadro anterior.
    paso: (i32, i32),
    movido: bool,
    /// Palma, o llegó mientras se escribía: no cuenta hasta que se levante.
    ignorado: bool,
    /// Empezó en un borde lateral: no mueve hasta salir de él.
    borde: bool,
    /// Apoyado en la franja de los botones de un panel que se hunde.
    abajo: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Modo {
    Indeciso,
    Puntero,
    Desplazar,
    Pellizco,
    Deslizar,
}

/// Desde el primer dedo hasta que no queda ninguno.
struct Sesion {
    desde: Instante,
    maximo: u8,
    movido: bool,
    hundido: bool,
    arrastrando: bool,
    modo: Modo,
    /// Cuánto se movió el centro de los dedos desde que hay los que hay.
    centro: (i32, i32),
    separacion: i32,
    cuantos: u8,
    /// La última vez que cambió cuántos hay.
    cambio: Instante,
}

struct Inercia {
    /// Milésimas de paso de rueda que quedan sin mandar, y velocidad en mm/s.
    resto: (i64, i64),
    velocidad: (i64, i64),
    proximo: Instante,
}

pub struct Panel {
    origen: (i32, i32),
    /// Unidades por metro en cada eje (para pasar a micrómetros).
    por_metro: (i64, i64),
    /// Tamaño en micrómetros.
    ancho: i32,
    alto: i32,
    clickpad: bool,
    dedos: Vec<Dedo>,
    sesion: Option<Sesion>,
    /// El botón que se mandó al hundir, para soltar el mismo.
    hundido: Option<u16>,
    quieto_hasta: Instante,
    /// Botón de un toque que todavía no se soltó, y cuándo.
    soltar: Option<(u16, Instante)>,
    escrito: Option<Instante>,
    antes: Instante,
    reloj: Option<u32>,
    muestras: Vec<(Instante, i32, i32)>,
    inercia: Option<Inercia>,
}

fn distancia(a: (i32, i32), b: (i32, i32)) -> i32 {
    let (x, y) = (i64::from(a.0) - i64::from(b.0), i64::from(a.1) - i64::from(b.1));
    raiz((x.saturating_mul(x).saturating_add(y.saturating_mul(y))) as u64).min(i32::MAX as u64) as i32
}

impl Panel {
    pub fn nuevo(superficie: Option<Superficie>, clickpad: bool) -> Panel {
        let s = superficie.unwrap_or_default();
        let largo = |min: i32, max: i32| (i64::from(max) - i64::from(min)).max(1);
        let (lx, ly) = (largo(s.x.minimo, s.x.maximo), largo(s.y.minimo, s.y.maximo));
        // Sin resolución se toma un panel de 100 mm de ancho.
        let rx = if s.x.resolucion > 0 { i64::from(s.x.resolucion) * 1000 } else { (lx * 10).max(1) };
        let ry = if s.y.resolucion > 0 { i64::from(s.y.resolucion) * 1000 } else { rx };
        let um = |v: i64, r: i64| (v.saturating_mul(1_000_000) / r).clamp(1, i64::from(i32::MAX)) as i32;
        Panel {
            origen: (s.x.minimo, s.y.minimo),
            por_metro: (rx, ry),
            ancho: um(lx, rx),
            alto: um(ly, ry),
            clickpad,
            dedos: Vec::new(),
            sesion: None,
            hundido: None,
            quieto_hasta: Instante::ahora(),
            soltar: None,
            escrito: None,
            antes: Instante::ahora(),
            reloj: None,
            muestras: Vec::new(),
            inercia: None,
        }
    }

    /// Se acaba de pulsar una tecla que escribe.
    pub fn tecleando(&mut self) {
        self.escrito = Some(Instante::ahora());
        self.inercia = None;
    }

    fn micrometros(&self, c: &Contacto) -> (i32, i32) {
        let um = |v: i32, origen: i32, r: i64| {
            ((i64::from(v) - i64::from(origen)).saturating_mul(1_000_000) / r).clamp(-1_000_000, 10_000_000) as i32
        };
        (um(c.x, self.origen.0, self.por_metro.0), um(c.y, self.origen.1, self.por_metro.1))
    }

    fn es_palma(&self, c: &Contacto) -> bool {
        let lado = |v: i32, r: i64| (i64::from(v).saturating_mul(1_000_000) / r).min(i64::from(i32::MAX)) as i32;
        !c.confianza || lado(c.ancho, self.por_metro.0) > PALMA || lado(c.alto, self.por_metro.1) > PALMA
    }

    /// Actualiza los dedos con los contactos de un instante.
    fn seguir(&mut self, contactos: &[Contacto], config: &Config, ahora: Instante) {
        let callar = config.callar_al_escribir && self.escrito.is_some_and(|t| ahora < t.mas(TRAS_ESCRIBIR));
        self.dedos.retain(|d| contactos.iter().any(|c| c.tocando && c.id == d.id));
        for c in contactos.iter().filter(|c| c.tocando) {
            let p = self.micrometros(c);
            let palma = config.rechazar_palma && self.es_palma(c);
            let orilla = self.ancho / 25;
            let en_borde = p.0 < orilla || p.0 > self.ancho - orilla;
            let hay_lugar = self.dedos.len() < MAX_DEDOS;
            match self.dedos.iter_mut().find(|d| d.id == c.id) {
                Some(d) => {
                    d.paso = (p.0.saturating_sub(d.ahora.0), p.1.saturating_sub(d.ahora.1));
                    d.ahora = p;
                    d.movido |= distancia(d.inicio, p) > TOQUE_MOVIDO;
                    d.ignorado |= palma;
                    d.borde &= en_borde;
                }
                None if hay_lugar => self.dedos.push(Dedo {
                    id: c.id,
                    inicio: p,
                    ahora: p,
                    paso: (0, 0),
                    movido: false,
                    ignorado: palma || callar,
                    borde: config.rechazar_palma && en_borde,
                    abajo: self.clickpad && p.1 > self.alto - self.alto * 3 / 20,
                }),
                None => {}
            }
        }
    }

    /// El centro de los dedos que cuentan y la separación entre los dos primeros.
    fn centro(&self) -> (u8, (i32, i32), i32) {
        let validos = || self.dedos.iter().filter(|d| !d.ignorado && !d.borde);
        let n = validos().count();
        if n == 0 {
            return (0, (0, 0), 0);
        }
        let (x, y) = validos().fold((0i64, 0i64), |s, d| (s.0 + i64::from(d.ahora.0), s.1 + i64::from(d.ahora.1)));
        let centro = ((x / n as i64) as i32, (y / n as i64) as i32);
        let mut par = validos();
        let separacion = match (par.next(), par.next()) {
            (Some(a), Some(b)) => distancia(a.ahora, b.ahora),
            _ => 0,
        };
        (n.min(255) as u8, centro, separacion)
    }

    /// Llegaron los contactos de un instante.
    pub fn cuadro(&mut self, contactos: &[Contacto], reloj_us: Option<u32>, config: &Config, salida: &mut Vec<Accion>) {
        let ahora = Instante::ahora();
        // El reloj del aparato mide mejor que la hora de llegada.
        let dt_us = match (self.reloj, reloj_us) {
            (Some(a), Some(b)) if b.wrapping_sub(a) > 0 && b.wrapping_sub(a) < 200_000 => b.wrapping_sub(a),
            _ => ahora.duracion_desde(self.antes).como_us().min(200_000) as u32,
        };
        self.reloj = reloj_us;
        self.antes = ahora;
        self.seguir(contactos, config, ahora);
        let (n, centro, separacion) = self.centro();
        if self.dedos.is_empty() {
            self.levantar(config, ahora, salida);
            return;
        }
        // Un dedo que llega para el desplazamiento solo y toma el arrastre.
        if self.sesion.is_none() && n > 0 {
            self.inercia = None;
            self.muestras.clear();
            let arrastrando = config.arrastre_con_toque && n == 1 && self.soltar.is_some_and(|s| s.0 == boton::IZQUIERDO);
            if arrastrando {
                self.soltar = None;
            } else {
                self.soltar_pendiente(salida);
            }
            self.sesion = Some(Sesion {
                desde: ahora,
                maximo: n,
                movido: false,
                hundido: self.hundido.is_some(),
                arrastrando,
                modo: Modo::Indeciso,
                centro,
                separacion,
                cuantos: n,
                cambio: ahora,
            });
        }
        let Some(s) = &mut self.sesion else { return };
        if n != s.cuantos {
            // Cambió el número de dedos: se vuelve a medir desde aquí.
            if s.modo == Modo::Deslizar || s.modo == Modo::Pellizco {
                let codigo = if s.modo == Modo::Deslizar { gesto::DESLIZAR } else { gesto::PELLIZCO };
                salida.push(Accion::Gesto { codigo, dedos: s.cuantos, fase: fase::TERMINA, dx: 0, dy: 0, escala: 1000 });
                s.modo = Modo::Indeciso;
            }
            if n > s.cuantos {
                self.muestras.clear();
            }
            s.cuantos = n;
            s.cambio = ahora;
            s.maximo = s.maximo.max(n);
            s.centro = centro;
            s.separacion = separacion;
            return;
        }
        s.movido |= self.dedos.iter().any(|d| !d.ignorado && d.movido);
        let desde_centro = (centro.0.saturating_sub(s.centro.0), centro.1.saturating_sub(s.centro.1));
        let avanzado = distancia((0, 0), desde_centro);
        let apretado = self.hundido.is_some();
        match n {
            0 => {}
            // Con el clic hundido mueve el dedo que se mueve, aunque otro repose.
            _ if n == 1 || apretado || s.arrastrando => {
                let cual = self
                    .dedos
                    .iter()
                    .filter(|d| !d.ignorado && !d.borde)
                    .max_by_key(|d| i64::from(d.paso.0).abs() + i64::from(d.paso.1).abs());
                let Some(d) = cual else { return };
                // Hasta saber si es un toque no se mueve.
                if !d.movido && ahora < s.desde.mas(TOQUE) {
                    return;
                }
                if s.modo == Modo::Desplazar && !apretado && ahora < s.cambio.mas(AL_DEJAR_DE_DESPLAZAR) {
                    return;
                }
                s.modo = Modo::Puntero;
                self.muestras.clear();
                if ahora >= self.quieto_hasta && d.paso != (0, 0) && !(d.abajo && !d.movido) {
                    salida.push(Accion::Mover { dx: d.paso.0, dy: d.paso.1, dt_us });
                }
            }
            2 => {
                let abierto = separacion.saturating_sub(s.separacion).saturating_abs();
                if s.modo == Modo::Indeciso || s.modo == Modo::Puntero {
                    if abierto > EMPIEZA_PELLIZCO && abierto > avanzado {
                        s.modo = Modo::Pellizco;
                        let escala = escala(separacion, s.separacion);
                        salida.push(Accion::Gesto { codigo: gesto::PELLIZCO, dedos: 2, fase: fase::EMPIEZA, dx: 0, dy: 0, escala });
                    } else if avanzado > EMPIEZA_DESPLAZAR && config.desplazar_con_dos {
                        s.modo = Modo::Desplazar;
                    }
                }
                let suma = self.dedos.iter().filter(|d| !d.ignorado && !d.borde).fold((0i32, 0i32), |a, d| (a.0.saturating_add(d.paso.0), a.1.saturating_add(d.paso.1)));
                match s.modo {
                    Modo::Desplazar => {
                        self.muestras.retain(|m| ahora < m.0.mas(VENTANA));
                        self.muestras.push((ahora, centro.0, centro.1));
                        let (vertical, horizontal) = rueda((suma.0 / 2, suma.1 / 2), config);
                        if vertical != 0 || horizontal != 0 {
                            salida.push(Accion::Rueda { vertical, horizontal });
                        }
                    }
                    Modo::Pellizco => salida.push(Accion::Gesto {
                        codigo: gesto::PELLIZCO,
                        dedos: 2,
                        fase: fase::SIGUE,
                        dx: desde_centro.0 / 100,
                        dy: desde_centro.1 / 100,
                        escala: escala(separacion, s.separacion),
                    }),
                    _ => {}
                }
            }
            _ => {
                let empieza = s.modo != Modo::Deslizar;
                if empieza && avanzado <= EMPIEZA_DESLIZAR {
                    return;
                }
                s.modo = Modo::Deslizar;
                salida.push(Accion::Gesto {
                    codigo: gesto::DESLIZAR,
                    dedos: n,
                    fase: if empieza { fase::EMPIEZA } else { fase::SIGUE },
                    dx: desde_centro.0 / 100,
                    dy: desde_centro.1 / 100,
                    escala: 1000,
                });
            }
        }
    }

    /// No queda ningún dedo: termina el gesto y se decide si fue un toque.
    fn levantar(&mut self, config: &Config, ahora: Instante, salida: &mut Vec<Accion>) {
        let Some(s) = self.sesion.take() else { return };
        match s.modo {
            Modo::Deslizar | Modo::Pellizco => {
                let codigo = if s.modo == Modo::Deslizar { gesto::DESLIZAR } else { gesto::PELLIZCO };
                salida.push(Accion::Gesto { codigo, dedos: s.cuantos, fase: fase::TERMINA, dx: 0, dy: 0, escala: 1000 });
            }
            _ => {}
        }
        // Se levantan los dedos de uno en uno: el desplazamiento terminó antes.
        if config.inercia && s.modo == Modo::Desplazar {
            self.soltar_inercia(ahora, config);
        }
        let toque = config.toque && !s.movido && !s.hundido && ahora < s.desde.mas(TOQUE) && s.maximo <= 3 && s.maximo > 0;
        if s.arrastrando {
            salida.push(Accion::Boton { codigo: boton::IZQUIERDO, presionado: false });
            // Toque y toque: el segundo es otro clic.
            if toque {
                salida.push(Accion::Boton { codigo: boton::IZQUIERDO, presionado: true });
                salida.push(Accion::Boton { codigo: boton::IZQUIERDO, presionado: false });
            }
            return;
        }
        if toque {
            let codigo = match s.maximo {
                1 => boton::IZQUIERDO,
                2 => boton::DERECHO,
                _ => boton::MEDIO,
            };
            salida.push(Accion::Boton { codigo, presionado: true });
            if config.arrastre_con_toque && codigo == boton::IZQUIERDO {
                self.soltar = Some((codigo, ahora.mas(TOQUE)));
            } else {
                salida.push(Accion::Boton { codigo, presionado: false });
            }
        }
    }

    fn soltar_inercia(&mut self, ahora: Instante, config: &Config) {
        let muestras = core::mem::take(&mut self.muestras);
        let (Some(primera), Some(ultima)) = (muestras.first(), muestras.last()) else { return };
        let ms = ultima.0.duracion_desde(primera.0).como_ms();
        if ms < 8 || ahora >= ultima.0.mas(VENTANA) {
            return;
        }
        // Micrómetros por milisegundo: milímetros por segundo.
        let v = (
            (i64::from(ultima.1) - i64::from(primera.1)) / ms.min(1_000) as i64,
            (i64::from(ultima.2) - i64::from(primera.2)) / ms.min(1_000) as i64,
        );
        if config.desplazar_con_dos && v.0.abs().max(v.1.abs()) >= INERCIA_DESDE {
            self.inercia = Some(Inercia { resto: (0, 0), velocidad: v, proximo: ahora.mas(PASO_INERCIA) });
        }
    }

    /// Se apretó o soltó un botón del panel.
    pub fn boton(&mut self, codigo: u16, presionado: bool, config: &Config, salida: &mut Vec<Accion>) {
        if !self.clickpad || codigo != boton::IZQUIERDO {
            salida.push(Accion::Boton { codigo, presionado });
            return;
        }
        if let Some(anterior) = self.hundido.take() {
            salida.push(Accion::Boton { codigo: anterior, presionado: false });
        }
        if !presionado {
            return;
        }
        self.soltar_pendiente(salida);
        self.inercia = None;
        let apoyados = self.dedos.iter().filter(|d| !d.ignorado).count();
        // El dedo que aprieta: el que está en la franja de abajo, si lo hay.
        let en_franja = self.dedos.iter().find(|d| !d.ignorado && d.ahora.1 > self.alto - self.alto * 3 / 20);
        let codigo = match (config.clic, en_franja) {
            (Clic::Zonas, Some(d)) if d.ahora.0 > self.ancho / 100 * 58 => boton::DERECHO,
            (Clic::Zonas, Some(d)) if d.ahora.0 > self.ancho / 100 * 42 => boton::MEDIO,
            (Clic::Zonas, Some(_)) if apoyados < 2 => boton::IZQUIERDO,
            _ => match apoyados {
                2 => boton::DERECHO,
                3 => boton::MEDIO,
                _ => boton::IZQUIERDO,
            },
        };
        self.hundido = Some(codigo);
        self.quieto_hasta = Instante::ahora().mas(QUIETO_AL_HUNDIR);
        if let Some(s) = &mut self.sesion {
            s.hundido = true;
        }
        salida.push(Accion::Boton { codigo, presionado: true });
    }

    fn soltar_pendiente(&mut self, salida: &mut Vec<Accion>) {
        if let Some((codigo, _)) = self.soltar.take() {
            salida.push(Accion::Boton { codigo, presionado: false });
        }
    }

    pub fn proximo_plazo(&self) -> Option<Instante> {
        let soltar = self.soltar.map(|s| s.1);
        let inercia = self.inercia.as_ref().map(|i| i.proximo);
        soltar.into_iter().chain(inercia).min()
    }

    pub fn vencer(&mut self, ahora: Instante, config: &Config, salida: &mut Vec<Accion>) {
        if self.soltar.is_some_and(|s| ahora >= s.1) {
            self.soltar_pendiente(salida);
        }
        let Some(i) = &mut self.inercia else { return };
        if ahora < i.proximo {
            return;
        }
        i.proximo = ahora.mas(PASO_INERCIA);
        let avance = |v: i64| (v * 16).clamp(-1_000_000, 1_000_000) as i32;
        let (vertical, horizontal) = rueda((avance(i.velocidad.0), avance(i.velocidad.1)), config);
        i.velocidad = (i.velocidad.0 * INERCIA_QUEDA / 100, i.velocidad.1 * INERCIA_QUEDA / 100);
        if i.velocidad.0.abs().max(i.velocidad.1.abs()) < INERCIA_HASTA {
            self.inercia = None;
        }
        if vertical != 0 || horizontal != 0 {
            salida.push(Accion::Rueda { vertical, horizontal });
        }
    }

    /// Se perdieron contactos o el panel se fue: suelta todo.
    pub fn olvidar(&mut self, salida: &mut Vec<Accion>) {
        self.dedos.clear();
        self.sesion = None;
        self.inercia = None;
        self.muestras.clear();
        self.soltar_pendiente(salida);
        if let Some(codigo) = self.hundido.take() {
            salida.push(Accion::Boton { codigo, presionado: false });
        }
    }
}

fn escala(ahora: i32, antes: i32) -> i32 {
    (i64::from(ahora) * 1000 / i64::from(antes.max(1))).clamp(1, 100_000) as i32
}

/// Lo que recorrieron dos dedos, en pasos de rueda `(vertical, horizontal)`.
fn rueda((x, y): (i32, i32), config: &Config) -> (i32, i32) {
    // Sin desplazamiento natural, bajar los dedos baja por el contenido.
    let signo: i64 = if config.desplazamiento_natural { -1 } else { 1 };
    let pasos = |d: i32| (i64::from(d) * i64::from(PASOS_RUEDA) / POR_DIENTE).clamp(-100_000, 100_000);
    // El eje que manda, solo: un desplazamiento vertical no se va de lado.
    if i64::from(y).abs() >= i64::from(x).abs() * 2 {
        ((-signo * pasos(y)) as i32, 0)
    } else if i64::from(x).abs() >= i64::from(y).abs() * 2 {
        (0, (signo * pasos(x)) as i32)
    } else {
        ((-signo * pasos(y)) as i32, (signo * pasos(x)) as i32)
    }
}
