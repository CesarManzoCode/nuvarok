//! Distribuciones de teclado y métodos de entrada: de los avisos del servicio
//! `usb` (posiciones HID) a la tecla traducida que entienden la consola, las
//! ventanas y el escritorio.
//!
//! Los modificadores salen de cada `EventoUsb`, así que perder avisos no deja
//! ninguno pegado; lo que sí se guarda (bloqueos, composición, teclas
//! reasignadas apretadas, pegajosas) se olvida con `RESINCRONIZADO` salvo los
//! bloqueos. Declaración: `docs/declaraciones/teclado.md`.

#![no_std]

extern crate alloc;

pub mod datos;
pub mod especiales;
mod filtros;
pub mod metodos;
pub mod opciones;
mod tablas;
pub mod xkb;

use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::tiempo::Instante;
use entorno::Tecla;
use entorno::terminal::tecla;
use usb::{EventoUsb, estado_tecla, modificador, pagina, tipo_evento};

use datos::{CADENA, COMPONER_TECLA, Composicion, FUNCION, MUERTA, NIVEL3, NIVEL5, Tabla};
pub use datos::cargar;
pub use especiales::Accion;
pub use metodos::{METODOS, Panel};
use metodos::Metodo;
pub use opciones::Opciones;
use opciones::{Atajo, Papel};
pub use tablas::Muerta;
use tablas::Valor;

/// Las tres de siempre, con sus tablas propias.
pub const PROPIAS: [&str; 3] = ["latinoamericano", "espanol", "ingles"];

const BLOQ_MAYUS: u16 = 0x39;
const BLOQ_NUM: u16 = 0x53;
const ESPACIO: u16 = 0x2c;
const F23: u16 = 0x72;
/// Cambian entre método y letras en teclados japoneses y coreanos (LANG1,
/// LANG2, henkan y muhenkan).
const TECLAS_DE_IDIOMA: [u16; 4] = [0x8a, 0x8b, 0x90, 0x91];
/// Teclas de una composición como mucho.
const MAX_SECUENCIA: usize = 7;

const CTRL: u8 = modificador::CTRL_IZQ | modificador::CTRL_DER;
const MAYUS: u8 = modificador::MAYUS_IZQ | modificador::MAYUS_DER;
const ALT: u8 = modificador::ALT_IZQ | modificador::ALT_DER;
const META: u8 = modificador::META_IZQ | modificador::META_DER;

/// Los nombres de todas las distribuciones que hay.
pub fn distribuciones() -> Vec<&'static str> {
    PROPIAS.into_iter().chain(datos::fichas().map(|f| f.nombre)).collect()
}

/// (nombre, descripción) de todas.
pub fn catalogo() -> Vec<(&'static str, &'static str)> {
    let propias = [("latinoamericano", "Español latinoamericano"), ("espanol", "Español de España"), ("ingles", "Inglés de EE. UU.")];
    propias.into_iter().chain(datos::fichas().map(|f| (f.nombre, f.descripcion))).collect()
}

pub fn existe(nombre: &str) -> bool {
    PROPIAS.contains(&nombre) || datos::ficha(nombre).is_some()
}

/// Si la tecla alt derecha da el tercer nivel.
pub fn tiene_altgr(nombre: &str) -> bool {
    match nombre {
        "latinoamericano" | "espanol" => true,
        "ingles" => false,
        _ => datos::ficha(nombre).is_none_or(|f| f.banderas & datos::CON_ALTGR != 0),
    }
}

#[derive(Debug)]
enum Base {
    Latinoamericano,
    Espanol,
    Ingles,
    Datos(Tabla),
}

impl Base {
    /// Una desconocida da la de fábrica (`latinoamericano`).
    fn cargar(nombre: &str) -> Base {
        match nombre {
            "latinoamericano" => Base::Latinoamericano,
            "espanol" => Base::Espanol,
            "ingles" => Base::Ingles,
            _ => Tabla::cargar(nombre).map_or(Base::Latinoamericano, Base::Datos),
        }
    }

    fn propia(&self) -> bool {
        !matches!(self, Base::Datos(_))
    }
}

/// Lo que sale de un aviso.
#[derive(Debug, Default)]
pub struct Salida {
    /// Cada tecla con su `usb::estado_tecla`.
    pub teclas: Vec<(Tecla, u8)>,
    pub acciones: Vec<Accion>,
    /// Se cambió de distribución o de método: el nombre del que quedó.
    pub cambio: Option<String>,
    /// Hay que volver a pintar la ventana de candidatas.
    pub panel: bool,
}

#[derive(Debug)]
pub struct Teclado {
    opciones: Opciones,
    base: Base,
    /// Entre lo que se cambia: distribuciones y después métodos.
    modos: Vec<String>,
    activo: usize,
    metodo: Option<Metodo>,
    /// Sin método: al pedir una contraseña.
    sin_metodo: bool,
    mayusculas: bool,
    numerico: bool,
    /// La composición a medias: muertas, componer y lo que siga.
    secuencia: Vec<u32>,
    filtros: filtros::Filtros,
    /// Apretadas que hacen de otra cosa: (tecla física, lo que hace).
    reasignadas: Vec<(u16, Papel)>,
    /// Apretadas que se quedó el teclado: al soltarlas no sale nada.
    tragadas: Vec<u16>,
    /// Pegajosas: modificadores y AltGr puestos para una tecla, y fijos.
    puestos: (u8, bool),
    fijos: (u8, bool),
    /// El modificador apretado solo, que al soltarlo queda puesto.
    solo: Option<u16>,
    /// Se apretó la combinación de cambiar y todavía nada más.
    armado: bool,
}

impl Teclado {
    /// Con una distribución y lo demás de fábrica.
    pub fn nueva(distribucion: &str) -> Teclado {
        Teclado::con(Opciones { distribucion: String::from(distribucion), ..Opciones::default() })
    }

    pub fn con(opciones: Opciones) -> Teclado {
        let mut t = Teclado {
            opciones,
            base: Base::Latinoamericano,
            modos: Vec::new(),
            activo: 0,
            metodo: None,
            sin_metodo: false,
            mayusculas: false,
            numerico: true,
            secuencia: Vec::new(),
            filtros: filtros::Filtros::default(),
            reasignadas: Vec::new(),
            tragadas: Vec::new(),
            puestos: (0, false),
            fijos: (0, false),
            solo: None,
            armado: false,
        };
        t.armar();
        t
    }

    /// Las claves cambiaron. Los bloqueos se conservan.
    pub fn configurar(&mut self, opciones: Opciones) {
        if opciones == self.opciones {
            return;
        }
        self.opciones = opciones;
        self.secuencia.clear();
        self.filtros.olvidar();
        self.puestos = (0, false);
        self.fijos = (0, false);
        self.armar();
    }

    fn armar(&mut self) {
        let o = &self.opciones;
        let mut modos = alloc::vec![o.distribucion.clone()];
        for m in o.distribuciones.iter().filter(|d| existe(d)).chain(o.metodos.iter().filter(|m| Metodo::nuevo(m).is_some())) {
            if !modos.contains(m) {
                modos.push(m.clone());
            }
        }
        let activo = modos.iter().position(|m| *m == o.activa).unwrap_or(0);
        self.modos = modos;
        self.poner_modo(activo);
    }

    fn poner_modo(&mut self, i: usize) {
        self.activo = i;
        self.secuencia.clear();
        let nombre = self.modos.get(i).map_or("", String::as_str);
        self.metodo = Metodo::nuevo(nombre);
        // Un método toma las letras de la primera distribución.
        let base = if self.metodo.is_some() { &self.opciones.distribucion } else { nombre };
        self.base = Base::cargar(base);
    }

    /// El nombre de la distribución o el método puesto.
    pub fn activa(&self) -> &str {
        self.modos.get(self.activo).map_or("", String::as_str)
    }

    pub fn opciones(&self) -> &Opciones {
        &self.opciones
    }

    pub fn bloqueo_mayusculas(&self) -> bool {
        self.mayusculas
    }

    pub fn bloqueo_numerico(&self) -> bool {
        self.numerico
    }

    /// Deja fuera el método de entrada (para contraseñas y nombres de cuenta).
    pub fn sin_metodo(&mut self, sin: bool) {
        self.sin_metodo = sin;
    }

    /// La ventana de candidatas, si hay algo componiéndose.
    pub fn panel(&self) -> Option<Panel> {
        if self.sin_metodo { None } else { self.metodo.as_ref().and_then(Metodo::panel) }
    }

    /// Cuándo hay que llamar a `vencer` (teclas lentas y repetición propia).
    pub fn proximo_plazo(&self) -> Option<Instante> {
        self.filtros.proximo_plazo()
    }

    pub fn vencer(&mut self) -> Salida {
        let mut s = Salida::default();
        if let Some(e) = self.filtros.vencer(&self.opciones) {
            self.seguir(&e, &mut s);
        }
        s
    }

    /// Solo la tecla, para quien no atiende acciones ni métodos.
    pub fn traducir(&mut self, e: &EventoUsb) -> Option<Tecla> {
        self.procesar(e).teclas.first().map(|t| t.0)
    }

    pub fn procesar(&mut self, e: &EventoUsb) -> Salida {
        let mut s = Salida::default();
        if e.tipo == tipo_evento::RESINCRONIZADO {
            self.secuencia.clear();
            self.filtros.olvidar();
            self.reasignadas.clear();
            self.tragadas.clear();
            self.puestos = (0, false);
            self.solo = None;
            self.armado = false;
            return s;
        }
        if e.tipo != tipo_evento::TECLA {
            return s;
        }
        if let Some(nombre) = especiales::nombre(e.pagina, e.codigo) {
            let accion = self.opciones.accion(nombre);
            if accion != Accion::Nada && (e.estado == estado_tecla::PRESIONADA || (e.estado == estado_tecla::REPETIDA && accion.repetible())) {
                s.acciones.push(accion);
            }
            return s;
        }
        if e.pagina != pagina::TECLADO {
            return s;
        }
        if let Some(e) = self.filtros.pasar(e, &self.opciones) {
            self.seguir(&e, &mut s);
        }
        s
    }

    /// Lo que hace una tecla física: lo que dijo el usuario o, si no, lo que
    /// diga la distribución.
    fn papel(&self, codigo: u16) -> Papel {
        if let Some(r) = self.opciones.reasignar.iter().find(|r| r.0 == codigo) {
            return r.1;
        }
        let funcion = match &self.base {
            Base::Datos(t) => t.posicion(codigo).map(|p| p.niveles[0]),
            _ => None,
        };
        match funcion {
            Some(NIVEL3) => Papel::Nivel3,
            Some(NIVEL5) => Papel::Nivel5,
            Some(COMPONER_TECLA) => Papel::Componer,
            Some(v) if v & FUNCION != 0 && v & (CADENA | MUERTA) == 0 => Papel::Tecla((v & 0xff) as u16),
            _ => Papel::Tecla(codigo),
        }
    }

    fn seguir(&mut self, e: &EventoUsb, s: &mut Salida) {
        let presionada = e.estado != estado_tecla::SOLTADA;
        let nueva = e.estado == estado_tecla::PRESIONADA;
        let fisica = e.codigo;

        // Reasignaciones: se recuerda con qué papel bajó para soltar el mismo.
        let papel = match self.reasignadas.iter().position(|r| r.0 == fisica) {
            Some(i) => {
                let p = self.reasignadas[i].1;
                if !presionada {
                    self.reasignadas.swap_remove(i);
                }
                p
            }
            None => {
                let p = self.papel(fisica);
                if presionada && p != Papel::Tecla(fisica) && self.reasignadas.len() < 16 {
                    self.reasignadas.push((fisica, p));
                }
                p
            }
        };
        let bit = |c: u16| if (0xe0..=0xe7).contains(&c) { 1u8 << (c - 0xe0) } else { 0 };
        let mut bits = e.modificadores;
        for &(f, _) in &self.reasignadas {
            bits &= !bit(f);
        }
        if papel != Papel::Tecla(fisica) {
            bits &= !bit(fisica);
        }
        let (mut nivel3, mut nivel5) = (false, false);
        for &(_, p) in &self.reasignadas {
            match p {
                Papel::Tecla(c) => bits |= bit(c),
                Papel::Nivel3 => nivel3 = true,
                Papel::Nivel5 => nivel5 = true,
                _ => {}
            }
        }
        let codigo = match papel {
            Papel::Nada => return,
            Papel::Tecla(c) => c,
            _ => fisica,
        };

        if !presionada
            && let Some(i) = self.tragadas.iter().position(|c| *c == fisica)
        {
            self.tragadas.swap_remove(i);
            return;
        }

        // La tecla Copilot llega como logotipo + mayúsculas + F23.
        if codigo == F23 && bits & META != 0 && bits & MAYUS != 0 {
            let accion = self.opciones.accion("copilot");
            if accion != Accion::Nada {
                if nueva {
                    s.acciones.push(accion);
                }
                return;
            }
        }

        if self.cambiar(fisica, codigo, bits, nueva, presionada, s) {
            return;
        }

        let es_modificador = (0xe0..=0xe7).contains(&codigo) || matches!(papel, Papel::Nivel3 | Papel::Nivel5);
        if self.opciones.pegajosas {
            self.pegar(codigo, papel, es_modificador, nueva, presionada);
            bits |= self.puestos.0 | self.fijos.0;
            nivel3 |= self.puestos.1 || self.fijos.1;
            if nueva && !es_modificador {
                self.puestos = (0, false);
            }
        }

        // Componer no escribe: empieza una secuencia.
        if papel == Papel::Componer {
            if nueva {
                self.secuencia.clear();
                self.secuencia.push(COMPONER_TECLA);
                self.tragadas.push(fisica);
            }
            return;
        }

        let mut evento = *e;
        evento.codigo = codigo;
        evento.modificadores = bits;
        let tecla = if matches!(papel, Papel::Tecla(_)) {
            self.escribir(&evento, nivel3, nivel5, s)
        } else {
            // AltGr y el quinto nivel solo cambian el nivel.
            Some(tecla_de(&evento))
        };
        let Some(t) = tecla else { return };

        if !self.sin_metodo && self.metodo.is_some() && !es_modificador && t.presionada {
            let fisico_us = fisico(codigo, bits & MAYUS != 0);
            let antes = self.metodo.as_ref().and_then(Metodo::panel);
            let Some(m) = &mut self.metodo else { return };
            let hecho = m.tecla(&t, fisico_us);
            s.panel = antes != m.panel();
            escribir_texto(&hecho.texto, s);
            if hecho.usada {
                if self.tragadas.len() < 32 && !self.tragadas.contains(&fisica) {
                    self.tragadas.push(fisica);
                }
                return;
            }
        }
        s.teclas.push((t, e.estado));
    }

    fn pegar(&mut self, codigo: u16, papel: Papel, es_modificador: bool, nueva: bool, presionada: bool) {
        if !es_modificador {
            if nueva {
                self.solo = None;
            }
            return;
        }
        if nueva {
            self.solo = Some(codigo);
        } else if !presionada && self.solo == Some(codigo) {
            // Puesto para una tecla; otra vez, fijo; otra más, fuera.
            self.solo = None;
            let tercero = papel == Papel::Nivel3;
            let b = if (0xe0..=0xe7).contains(&codigo) && !tercero { 1u8 << (codigo - 0xe0) } else { 0 };
            if self.fijos.0 & b != 0 || (tercero && self.fijos.1) {
                self.fijos.0 &= !b;
                self.fijos.1 &= !tercero;
            } else if self.puestos.0 & b != 0 || (tercero && self.puestos.1) {
                self.puestos.0 &= !b;
                self.puestos.1 &= !tercero;
                self.fijos.0 |= b;
                self.fijos.1 |= tercero;
            } else {
                self.puestos.0 |= b;
                self.puestos.1 |= tercero;
            }
        }
    }

    fn siguiente(&mut self, i: usize, s: &mut Salida) {
        if let Some(m) = &mut self.metodo {
            let texto = m.cerrar();
            escribir_texto(&texto, s);
        }
        self.poner_modo(i % self.modos.len().max(1));
        s.cambio = Some(String::from(self.activa()));
        s.panel = true;
    }

    /// `true` si la tecla era para cambiar de distribución o de método. Con una
    /// sola no se toca ninguna.
    fn cambiar(&mut self, fisica: u16, codigo: u16, bits: u8, nueva: bool, presionada: bool, s: &mut Salida) -> bool {
        if self.modos.len() < 2 {
            return false;
        }
        let solo = |grupo: u8| bits & grupo != 0 && bits & !grupo == 0;
        let toca = match self.opciones.cambiar_con {
            Atajo::SuperEspacio => codigo == ESPACIO && solo(META),
            Atajo::CtrlEspacio => codigo == ESPACIO && solo(CTRL),
            Atajo::BloqMayus => fisica == BLOQ_MAYUS && bits & MAYUS == 0,
            _ => false,
        };
        // Las teclas de idioma van al primer método y vuelven.
        let idioma = TECLAS_DE_IDIOMA.contains(&codigo)
            && self.modos.iter().any(|m| Metodo::nuevo(m).is_some());
        if nueva && (toca || idioma) {
            let destino = if !idioma {
                self.activo + 1
            } else if self.metodo.is_some() {
                0
            } else {
                self.modos.iter().position(|m| Metodo::nuevo(m).is_some()).unwrap_or(0)
            };
            self.siguiente(destino, s);
            self.tragadas.push(fisica);
            return true;
        }
        let (a, b) = match self.opciones.cambiar_con {
            Atajo::AltMayus => (ALT, MAYUS),
            Atajo::CtrlMayus => (CTRL, MAYUS),
            Atajo::AltGrMayus => (modificador::ALT_DER, MAYUS),
            _ => return false,
        };
        if (0xe0..=0xe7).contains(&codigo) {
            if nueva {
                self.armado = bits & a != 0 && bits & b != 0 && bits & !(a | b) == 0;
            } else if !presionada && self.armado {
                self.armado = false;
                self.siguiente(self.activo + 1, s);
            }
        } else if nueva {
            self.armado = false;
        }
        false
    }

    /// La traducción: nivel, teclas muertas y composición.
    fn escribir(&mut self, e: &EventoUsb, nivel3: bool, nivel5: bool, s: &mut Salida) -> Option<Tecla> {
        let presionada = e.estado != estado_tecla::SOLTADA;
        let nueva = e.estado == estado_tecla::PRESIONADA;
        let m = e.modificadores;
        let con_altgr = match &self.base {
            Base::Latinoamericano | Base::Espanol => true,
            Base::Ingles => false,
            Base::Datos(t) => t.banderas & datos::CON_ALTGR != 0,
        };
        // En las de datos, AltGr ya viene como papel de la tecla.
        let altgr = nivel3 || (self.base.propia() && con_altgr && m & modificador::ALT_DER != 0);
        let mut t = tecla_de(e);
        t.alt = m & modificador::ALT_IZQ != 0 || (!con_altgr && m & modificador::ALT_DER != 0);
        match e.codigo {
            BLOQ_MAYUS => {
                self.mayusculas ^= nueva;
                return Some(t);
            }
            BLOQ_NUM => {
                self.numerico ^= nueva;
                return Some(t);
            }
            // Los modificadores no cortan una composición.
            0xe0..=0xe7 => return Some(t),
            0x54..=0x63 | 0x85 => self.teclado_numerico(&mut t),
            _ => {}
        }
        let atajo = t.ctrl || t.alt || t.superior;
        let valor = self.valor(e.codigo, t.mayus, altgr, nivel5).or_else(|| t.caracter.map(u32::from)).unwrap_or(0);
        // Con un alfabeto que no es el latino, los atajos siguen en las letras
        // del teclado de EE. UU.
        let valor = match char::from_u32(valor) {
            Some(c) if atajo && !self.base.propia() && !c.is_ascii() => fisico(e.codigo, t.mayus).map_or(valor, u32::from),
            _ => valor,
        };
        if !presionada {
            t.caracter = caracter(valor);
            return Some(t);
        }
        if valor & CADENA != 0 {
            let texto = datos::cadena(valor & !CADENA)?;
            if atajo {
                return Some(t);
            }
            self.secuencia.clear();
            // Como texto entero: ningún mapa de teclado sabe escribir varios.
            escribir_texto(texto, s);
            return None;
        }
        // Lo que sale de componer en una de CLDR va como texto: los programas de
        // Linux no tienen sus reglas.
        let cldr = matches!(&self.base, Base::Datos(x) if x.cldr);
        let componiendo = !self.secuencia.is_empty();
        if valor & MUERTA != 0 && valor & FUNCION == 0 {
            if atajo {
                t.caracter = caracter(valor);
                return Some(t);
            }
            let t = self.muerta(t, valor, nueva)?;
            return self.compuesta(t, cldr && componiendo, s);
        }
        match caracter(valor) {
            Some(c) if !atajo => {
                t.caracter = Some(match self.secuencia.first().copied() {
                    None => c,
                    Some(_) if self.base.propia() && self.secuencia[0] != COMPONER_TECLA => {
                        let d = muerta_propia(self.secuencia[0]);
                        self.secuencia.clear();
                        // Lo que no compone descarta el acento y queda la letra.
                        match d {
                            Some(d) if c == ' ' => d.suelta(),
                            Some(d) => d.componer(c).unwrap_or(c),
                            None => c,
                        }
                    }
                    Some(_) => self.componer(u32::from(c))?,
                });
            }
            Some(c) => {
                self.secuencia.clear();
                t.caracter = Some(c);
            }
            None => {
                // Escape y retroceso solo deshacen la composición pendiente.
                let habia = !self.secuencia.is_empty();
                self.secuencia.clear();
                if habia && matches!(t.codigo, tecla::ESCAPE | tecla::RETROCESO) {
                    return None;
                }
            }
        }
        let texto = cldr && componiendo && !atajo;
        self.compuesta(t, texto, s)
    }

    /// Entrega la tecla; con `como_texto`, lo que compuso sale sin código.
    fn compuesta(&mut self, t: Tecla, como_texto: bool, s: &mut Salida) -> Option<Tecla> {
        if como_texto && let Some(c) = t.caracter {
            escribir_texto(c.encode_utf8(&mut [0; 4]), s);
            return None;
        }
        Some(t)
    }

    /// Lo que la distribución pone en esa posición; `None` si no la tiene.
    fn valor(&self, codigo: u16, mayus: bool, altgr: bool, nivel5: bool) -> Option<u32> {
        let propia = match &self.base {
            Base::Latinoamericano => tablas::latinoamericano(codigo),
            Base::Espanol => tablas::espanol(codigo),
            Base::Ingles => tablas::ingles(codigo),
            Base::Datos(tabla) => {
                let Some(p) = tabla.posicion(codigo) else {
                    return (codigo == ESPACIO).then_some(u32::from(' '));
                };
                let mut i = usize::from(mayus) | usize::from(altgr) << 1 | usize::from(nivel5) << 2;
                i &= match p.cuantos {
                    0 | 1 => 0,
                    2 => 1,
                    3 | 4 => 3,
                    _ => 7,
                };
                let grupo = if i & 2 == 0 { datos::CAPS_12 } else { datos::CAPS_34 };
                if self.mayusculas && p.banderas & grupo != 0 {
                    i ^= 1;
                }
                let v = p.niveles.get(i).copied().unwrap_or(0);
                // Las que hacen de otra tecla ya se resolvieron antes.
                return Some(if v & FUNCION != 0 { 0 } else { v });
            }
        }?;
        let v = if altgr {
            propia.altgr
        } else {
            // El bloqueo de mayúsculas solo invierte las letras.
            let letra = matches!((propia.base, propia.mayus), (Valor::Letra(a), Valor::Letra(b)) if a != b && a.to_uppercase().eq(core::iter::once(b)));
            if mayus != (self.mayusculas && letra) { propia.mayus } else { propia.base }
        };
        Some(match v {
            Valor::Nada => 0,
            Valor::Letra(c) => u32::from(c),
            Valor::Muerta(d) => MUERTA | u32::from(d.suelta()),
        })
    }

    fn muerta(&mut self, mut t: Tecla, d: u32, nueva: bool) -> Option<Tecla> {
        let suelta = caracter(d);
        match self.secuencia.first().copied() {
            None => {
                if !nueva {
                    return None;
                }
                self.secuencia.push(d);
            }
            // La repetición de la muerta que se sigue apretando no escribe.
            Some(a) if !nueva && a == d && self.secuencia.len() == 1 => return None,
            Some(a) if a == d && self.secuencia.len() == 1 => {
                self.secuencia.clear();
                t.caracter = suelta;
            }
            Some(COMPONER_TECLA) if nueva => t.caracter = Some(self.componer(d)?),
            Some(_) if nueva => {
                if !self.base.propia() && datos::componer(&[self.secuencia[0], d]) != Composicion::Nada {
                    t.caracter = Some(self.componer(d)?);
                } else {
                    self.secuencia.clear();
                    self.secuencia.push(d);
                }
            }
            _ => {
                self.secuencia.clear();
                return None;
            }
        }
        Some(t)
    }

    /// Alarga la secuencia con `v`. `None` si todavía no da nada.
    fn componer(&mut self, v: u32) -> Option<char> {
        self.secuencia.push(v);
        if let (Base::Datos(tabla), &[a, b]) = (&self.base, self.secuencia.as_slice())
            && let Some(r) = tabla.componer.iter().find(|r| r.0 == a && r.1 == b)
        {
            self.secuencia.clear();
            return char::from_u32(r.2);
        }
        match datos::componer(&self.secuencia) {
            Composicion::Da(c) => {
                self.secuencia.clear();
                Some(c)
            }
            Composicion::Sigue if self.secuencia.len() < MAX_SECUENCIA => None,
            _ => {
                let con_componer = self.secuencia.first() == Some(&COMPONER_TECLA);
                let primera = self.secuencia.first().copied().filter(|_| self.secuencia.len() == 2);
                self.secuencia.clear();
                // Con componer no escribe nada; con una muerta queda la letra.
                match char::from_u32(v) {
                    _ if con_componer => None,
                    Some(' ') => primera.and_then(caracter),
                    c => c,
                }
            }
        }
    }

    /// Con el bloqueo numérico escribe; sin él, las teclas son las de moverse.
    fn teclado_numerico(&self, t: &mut Tecla) {
        let coma = match &self.base {
            Base::Espanol => ',',
            Base::Datos(x) if x.banderas & datos::COMA_DECIMAL != 0 => ',',
            _ => '.',
        };
        let (c, sin_bloqueo) = match t.codigo {
            0x54 => ('/', None),
            0x55 => ('*', None),
            0x56 => ('-', None),
            0x57 => ('+', None),
            0x59 => ('1', Some(tecla::FIN)),
            0x5a => ('2', Some(tecla::ABAJO)),
            0x5b => ('3', Some(tecla::AV_PAG)),
            0x5c => ('4', Some(tecla::IZQUIERDA)),
            0x5d => ('5', Some(0)),
            0x5e => ('6', Some(tecla::DERECHA)),
            0x5f => ('7', Some(tecla::INICIO)),
            0x60 => ('8', Some(tecla::ARRIBA)),
            0x61 => ('9', Some(tecla::RE_PAG)),
            0x62 => ('0', Some(tecla::INSERTAR)),
            0x63 => (coma, Some(tecla::SUPRIMIR)),
            // El punto del teclado numérico brasileño (ABNT).
            0x85 => ('.', None),
            _ => return,
        };
        match sin_bloqueo {
            Some(codigo) if !self.numerico => {
                if codigo != 0 {
                    t.codigo = codigo;
                }
            }
            // Las distribuciones no conocen estas teclas: el carácter viaja en `t`.
            _ => t.caracter = Some(c),
        }
    }
}

/// La tecla de un aviso, sin carácter todavía.
fn tecla_de(e: &EventoUsb) -> Tecla {
    let m = e.modificadores;
    Tecla {
        codigo: e.codigo,
        caracter: None,
        ctrl: m & CTRL != 0,
        alt: m & modificador::ALT_IZQ != 0,
        mayus: m & MAYUS != 0,
        superior: m & META != 0,
        presionada: e.estado != estado_tecla::SOLTADA,
    }
}

/// El carácter de un valor: el suyo o el signo de la muerta.
fn caracter(v: u32) -> Option<char> {
    if v & (FUNCION | CADENA) != 0 {
        return None;
    }
    char::from_u32(v & !MUERTA).filter(|c| *c != '\0')
}

fn muerta_propia(v: u32) -> Option<Muerta> {
    let c = char::from_u32(v & !MUERTA)?;
    [Muerta::Aguda, Muerta::Grave, Muerta::Circunfleja, Muerta::Dieresis, Muerta::Tilde].into_iter().find(|d| d.suelta() == c)
}

/// Lo que daría la tecla en el teclado de EE. UU.
fn fisico(codigo: u16, mayus: bool) -> Option<char> {
    let p = tablas::ingles(codigo)?;
    (if mayus { p.mayus } else { p.base }).caracter()
}

/// Texto que no sale de una tecla: cada carácter como una presionada sin código.
fn escribir_texto(texto: &str, s: &mut Salida) {
    for c in texto.chars() {
        let t = Tecla { caracter: Some(c), presionada: true, ..Tecla::default() };
        s.teclas.push((t, estado_tecla::PRESIONADA));
    }
}
