//! Los programas que usan la gráfica: cada uno con su espacio de direcciones y
//! sus canales, y los trabajos que mandan. Lo que uno cuelgue se le quita a él.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use biblioteca::tiempo::Instante;
use controlador::familias::video::cuadro::Cuadro;
use controlador::familias::video::{EstadoTrabajo, FIN_CLIENTE, INICIO_CLIENTE, Motor};
use controlador::pci::dma::{Fijada, Tramos};
use controlador::{Causa, Fallo};

use crate::codec::{Codec, Salida};
use crate::cola::{Canal, Compartido, Motores, PLAZO_US, Pedido, Tanda, Tipo};
use crate::dibujo::{LIENZO, Lienzo, Mapas};
use crate::graficos::{COPIA, Contexto, FIN_ESTADO, Graficos};
use crate::memoria::{BuferVideo, Video};
use crate::mmu::{Clase, Espacio, Permisos};
use crate::rm::Rm;

/// Los anillos de un cliente, debajo de lo que puede usar él.
const ANILLO_GRAFICOS: u64 = 0x20_0000;
const ANILLO_COPIAS: u64 = 0x40_0000;

/// Los trabajos terminados que se recuerdan.
const RECORDADOS: usize = 4096;

/// La memoria de un búfer.
#[derive(Clone)]
pub enum Almacen {
    Video(Rc<BuferVideo>),
    Sistema(Rc<Tramos>),
    /// De otra gráfica o de otro programa.
    Ajena(Rc<Fijada>),
}

impl Almacen {
    pub fn largo(&self) -> u64 {
        match self {
            Almacen::Video(b) => b.largo(),
            Almacen::Sistema(t) => t.largo() as u64,
            Almacen::Ajena(f) => f.tramos().iter().map(|t| t.largo as u64).sum(),
        }
    }

    pub fn mapear(&self, e: &mut Espacio, va: u64, escribir: bool) -> Result<(), Fallo> {
        let p = Permisos { escribir, privado: false };
        match self {
            Almacen::Video(b) => e.mapear_video(va, b, p),
            Almacen::Sistema(t) => e.mapear(va, t.tramos(), Clase::Sistema, p),
            Almacen::Ajena(f) => e.mapear(va, f.tramos(), Clase::Sistema, p),
        }
    }
}

/// Lo que hace falta para armar canales.
pub struct Equipo<'a> {
    pub rm: &'a Rc<Rm>,
    pub video: &'a Rc<Video>,
    pub motores: &'a Rc<Motores>,
    pub graficos: Option<&'a mut Graficos>,
}

/// En qué canal de un cliente va un trabajo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Donde {
    Graficos,
    Copias,
    Codec(u32),
}

struct Trabajo {
    cliente: u32,
    donde: Donde,
    marca: u64,
    /// Cómo terminó, si ya se sabe.
    fin: Option<Result<(), Fallo>>,
}

pub struct Programa {
    pub espacio: Compartido,
    graficos: Option<Contexto>,
    copias: Option<Canal>,
    pub codecs: BTreeMap<u32, Codec>,
    /// Lo que usa el dibujo; se suelta después de los canales.
    dibujo: Option<Lienzo>,
    mapas: Mapas,
}

impl Programa {
    fn canal(&self, donde: Donde) -> Option<&Canal> {
        match donde {
            Donde::Graficos => self.graficos.as_ref().map(|c| &c.canal),
            Donde::Copias => self.copias.as_ref(),
            // Un cuadro está cuando terminó su copia.
            Donde::Codec(n) => self.codecs.get(&n).map(|c| &c.copia),
        }
    }

    fn canales(&self) -> impl Iterator<Item = (Donde, &Canal)> {
        let g = self.graficos.as_ref().map(|c| (Donde::Graficos, &c.canal));
        let c = self.copias.as_ref().map(|c| (Donde::Copias, c));
        let v = self.codecs.iter().flat_map(|(n, c)| c.canales().map(|c| (Donde::Codec(*n), c)));
        g.into_iter().chain(c).chain(v)
    }

    /// Si `va` cae en algo mapeado, cuánto queda desde ahí.
    pub fn mapeado(&self, va: u64) -> u64 {
        self.mapas.range(..=va).next_back().map_or(0, |(desde, (largo, ..))| (desde + largo).saturating_sub(va))
    }
}

#[derive(Default)]
pub struct Clientes {
    pub todos: BTreeMap<u32, Programa>,
    siguiente: u32,
    siguiente_codec: u32,
    trabajos: BTreeMap<u64, Trabajo>,
    ultimo: u64,
    /// Por canal, hasta dónde iba y desde cuándo no avanza.
    avance: BTreeMap<(u32, u64), (u64, i64)>,
}

fn argumento(t: String) -> Fallo {
    Fallo::nuevo(Causa::Argumento, t)
}

impl Clientes {
    pub fn abrir(&mut self, e: &Equipo) -> Result<u32, Fallo> {
        let espacio = Rc::new(RefCell::new(Espacio::nuevo(e.rm, e.video)?));
        self.siguiente = self.siguiente.checked_add(1).ok_or_else(|| Fallo::nuevo(Causa::Lleno, "se acabaron los números de cliente"))?;
        let p = Programa { espacio, graficos: None, copias: None, codecs: BTreeMap::new(), dibujo: None, mapas: BTreeMap::new() };
        self.todos.insert(self.siguiente, p);
        Ok(self.siguiente)
    }

    pub fn programa(&mut self, cliente: u32) -> Result<&mut Programa, Fallo> {
        self.todos.get_mut(&cliente).ok_or_else(|| argumento(format!("no existe el cliente {}", cliente)))
    }

    pub fn cerrar(&mut self, cliente: u32) {
        self.anotar_terminados();
        self.terminar_todos(|t| t.cliente == cliente, &Fallo::nuevo(Causa::Ausente, "el cliente se cerró"));
        self.avance.retain(|k, _| k.0 != cliente);
        self.todos.remove(&cliente);
    }

    pub fn mapear(&mut self, cliente: u32, almacen: Almacen, va: u64, escribir: bool) -> Result<(), Fallo> {
        let p = self.programa(cliente)?;
        let largo = almacen.largo();
        let fin = va.checked_add(largo).filter(|f| va >= INICIO_CLIENTE && *f <= FIN_CLIENTE);
        let Some(fin) = fin else {
            return Err(argumento(format!("{:#x} bytes en {:#x}: fuera de lo que puede usar un cliente", largo, va)));
        };
        if va < FIN_ESTADO && fin > LIENZO {
            return Err(argumento(format!("de {:#x} a {:#x} va lo que usa el motor de gráficos", LIENZO, FIN_ESTADO)));
        }
        if p.mapas.range(..fin).next_back().is_some_and(|(desde, (n, ..))| desde + n > va) {
            return Err(argumento(format!("ya hay algo mapeado entre {:#x} y {:#x}", va, fin)));
        }
        almacen.mapear(&mut p.espacio.borrow_mut(), va, escribir)?;
        p.mapas.insert(va, (largo, almacen, escribir));
        Ok(())
    }

    pub fn desmapear(&mut self, cliente: u32, va: u64) -> Result<(), Fallo> {
        // Lo mandado puede estar usándolo.
        let p = self.programa(cliente)?;
        let Some((largo, almacen)) = p.mapas.get(&va).map(|m| (m.0, m.1.clone())) else { return Err(argumento(format!("no hay nada mapeado en {:#x}", va))) };
        let mut mal = None;
        for (_, c) in p.canales() {
            if let Err(f) = c.esperar(c.ultima(), PLAZO_US) {
                mal.get_or_insert(f);
            }
        }
        if mal.is_some() {
            self.recuperar_colgados(cliente);
        }
        let p = self.programa(cliente)?;
        if let Some(d) = &mut p.dibujo {
            d.olvidar(&almacen)?;
        }
        p.espacio.borrow_mut().desmapear(va, largo)?;
        p.mapas.remove(&va);
        Ok(())
    }

    /// El canal donde va un motor, que se arma la primera vez.
    pub fn canal(&mut self, e: &mut Equipo, cliente: u32, motor: Motor) -> Result<Donde, Fallo> {
        let p = self.programa(cliente)?;
        match motor {
            Motor::Graficos | Motor::Computo => {
                if p.graficos.is_none() {
                    let g = e.graficos.as_mut().ok_or_else(|| Fallo::no_soportado("el motor de gráficos no está"))?;
                    p.graficos = Some(g.abrir(&p.espacio, ANILLO_GRAFICOS, false)?);
                }
                Ok(Donde::Graficos)
            }
            Motor::Copias => {
                if p.copias.is_none() {
                    let motor = e.motores.copia_suelta().ok_or_else(|| Fallo::no_soportado("no hay un motor de copia aparte"))?;
                    let c = Canal::nuevo(e.rm, e.video, e.motores, &p.espacio, &Pedido { motor, va: Some(ANILLO_COPIAS), privado: false })?;
                    let clase = e.rm.b.chip.clases.copia;
                    c.crear(clase, &Canal::de_copia(&motor))?;
                    let mut t = Tanda::nueva();
                    t.poner(COPIA, 0, &[clase]);
                    c.mandar(&t.palabras)?;
                    p.copias = Some(c);
                }
                Ok(Donde::Copias)
            }
        }
    }

    /// Manda órdenes ya revisadas y da el número del trabajo.
    pub fn mandar(&mut self, cliente: u32, donde: Donde, palabras: &[u32]) -> Result<u64, Fallo> {
        let c = self.programa(cliente)?.canal(donde).ok_or_else(|| argumento(format!("el cliente {} no tiene ese canal", cliente)))?;
        let marca = c.mandar(palabras)?;
        Ok(self.anotar(cliente, donde, marca))
    }

    /// Le pone número a lo que termina con `marca`.
    fn anotar(&mut self, cliente: u32, donde: Donde, marca: u64) -> u64 {
        self.ultimo += 1;
        self.trabajos.insert(self.ultimo, Trabajo { cliente, donde, marca, fin: None });
        self.olvidar_viejos();
        self.ultimo
    }

    pub fn dibujar(&mut self, e: &mut Equipo, cliente: u32, cuadro: &Cuadro) -> Result<u64, Fallo> {
        let donde = self.canal(e, cliente, Motor::Graficos)?;
        let p = self.programa(cliente)?;
        if p.dibujo.is_none() {
            p.dibujo = Some(Lienzo::nuevo(&p.espacio, e.video, e.rm.b.chip.generacion)?);
        }
        let (Some(g), Some(d)) = (&p.graficos, &mut p.dibujo) else { return Err(Fallo::no_soportado("el motor de gráficos no está")) };
        let marca = d.dibujar(&g.canal, g.con_copia(), &p.mapas, cuadro)?;
        Ok(self.anotar(cliente, donde, marca))
    }

    /// Abre un lector de video; se reparten entre los motores que haya.
    pub fn abrir_codec(&mut self, e: &Equipo, cliente: u32) -> Result<u32, Fallo> {
        self.programa(cliente)?;
        let id = self.siguiente_codec.checked_add(1).ok_or_else(|| Fallo::nuevo(Causa::Lleno, "se acabaron los números de códec"))?;
        let motor = e.motores.por_turno(Tipo::Decodificador, id).ok_or_else(|| Fallo::no_soportado("esta gráfica no tiene un decodificador de video"))?;
        let c = Codec::nuevo(e, motor)?;
        self.siguiente_codec = id;
        self.programa(cliente)?.codecs.insert(id, c);
        Ok(id)
    }

    fn de_quien(&self, codec: u32) -> Result<u32, Fallo> {
        let suyo = self.todos.iter().find(|(_, p)| p.codecs.contains_key(&codec)).map(|(n, _)| *n);
        suyo.ok_or_else(|| argumento(format!("no existe el códec {}", codec)))
    }

    pub fn cerrar_codec(&mut self, codec: u32) -> Result<(), Fallo> {
        let cliente = self.de_quien(codec)?;
        self.anotar_terminados();
        let f = Fallo::nuevo(Causa::Ausente, "el códec se cerró");
        self.terminar_todos(|t| t.cliente == cliente && t.donde == Donde::Codec(codec), &f);
        self.programa(cliente)?.codecs.remove(&codec);
        Ok(())
    }

    pub fn decodificar(&mut self, codec: u32, datos: &[u8], salida: Salida) -> Result<u64, Fallo> {
        let cliente = self.de_quien(codec)?;
        let c = self.programa(cliente)?.codecs.get_mut(&codec).ok_or_else(|| argumento(format!("no existe el códec {}", codec)))?;
        let marca = c.decodificar(datos, salida)?;
        Ok(self.anotar(cliente, Donde::Codec(codec), marca))
    }

    pub fn ordenar(&mut self, e: &mut Equipo, cliente: u32, motor: Motor, palabras: &[u32]) -> Result<u64, Fallo> {
        revisar(palabras)?;
        let donde = self.canal(e, cliente, motor)?;
        self.mandar(cliente, donde, palabras)
    }

    fn olvidar_viejos(&mut self) {
        if self.trabajos.len() <= RECORDADOS {
            return;
        }
        self.anotar_terminados();
        while self.trabajos.len() > RECORDADOS {
            let Some(n) = self.trabajos.iter().find(|(_, t)| t.fin.is_some()).map(|(n, _)| *n) else { break };
            self.trabajos.remove(&n);
        }
    }

    /// Guarda cómo terminó lo que ya terminó.
    fn anotar_terminados(&mut self) {
        for t in self.trabajos.values_mut().filter(|t| t.fin.is_none()) {
            let canal = self.todos.get(&t.cliente).and_then(|p| p.canal(t.donde));
            t.fin = match canal {
                None => Some(Err(Fallo::nuevo(Causa::Ausente, "el canal del trabajo ya no está"))),
                Some(c) if c.hecho() >= t.marca => Some(Ok(())),
                Some(c) => c.caido().map(Err),
            };
        }
    }

    fn terminar_todos(&mut self, cuales: impl Fn(&Trabajo) -> bool, f: &Fallo) {
        for t in self.trabajos.values_mut().filter(|t| t.fin.is_none() && cuales(t)) {
            t.fin = Some(Err(f.clone()));
        }
    }

    pub fn estado(&mut self, trabajo: u64) -> Result<EstadoTrabajo, Fallo> {
        self.anotar_terminados();
        let t = self.trabajos.get(&trabajo).ok_or_else(|| argumento(format!("no existe el trabajo {}", trabajo)))?;
        Ok(match &t.fin {
            None => EstadoTrabajo::EnCurso,
            Some(Ok(())) => EstadoTrabajo::Terminado,
            Some(Err(f)) => EstadoTrabajo::Fallido(f.clone()),
        })
    }

    pub fn esperar(&mut self, trabajo: u64) -> Result<(), Fallo> {
        let t = self.trabajos.get(&trabajo).ok_or_else(|| argumento(format!("no existe el trabajo {}", trabajo)))?;
        let (cliente, donde, marca) = (t.cliente, t.donde, t.marca);
        if let Some(fin) = &t.fin {
            return fin.clone();
        }
        let Some(c) = self.todos.get(&cliente).and_then(|p| p.canal(donde)) else {
            return Err(Fallo::nuevo(Causa::Ausente, "el canal del trabajo ya no está"));
        };
        let r = c.esperar(marca, PLAZO_US);
        if let Err(f) = &r {
            self.quitar(cliente, donde, f);
        }
        self.anotar_terminados();
        r
    }

    /// Suelta un canal que no contesta; el próximo trabajo arma otro.
    fn quitar(&mut self, cliente: u32, donde: Donde, f: &Fallo) {
        self.anotar_terminados();
        self.terminar_todos(|t| t.cliente == cliente && t.donde == donde, f);
        let Some(p) = self.todos.get_mut(&cliente) else { return };
        match donde {
            Donde::Graficos => {
                p.graficos = None;
                p.dibujo = None;
            }
            Donde::Copias => p.copias = None,
            // El códec sigue abierto: lo próximo que se le mande dirá qué pasó.
            Donde::Codec(n) => {
                if let Some(c) = p.codecs.get(&n) {
                    c.canales().into_iter().for_each(|c| c.caer(f.clone()));
                }
            }
        }
    }

    fn recuperar_colgados(&mut self, cliente: u32) -> Vec<String> {
        let Some(p) = self.todos.get(&cliente) else { return Vec::new() };
        let colgados: Vec<(Donde, Fallo)> = p
            .canales()
            .filter(|(_, c)| c.ocupado() || c.caido().is_some())
            .map(|(d, c)| (d, c.caido().unwrap_or_else(|| Fallo::plazo(&c.describir()))))
            .collect();
        let mut notas = Vec::new();
        for (donde, f) in colgados {
            self.quitar(cliente, donde, &f);
            notas.push(format!("el cliente {} perdió su canal de {:?}: {}", cliente, donde, f));
        }
        notas
    }

    /// El RM dice que un canal cayó. `true` si es de un cliente.
    pub fn cayo(&mut self, numero: u32, f: &Fallo) -> bool {
        let suyo = |(n, p): (&u32, &Programa)| p.canales().find(|(_, c)| c.numero() == numero).map(|(d, _)| (*n, d));
        let Some((cliente, donde)) = self.todos.iter().find_map(suyo) else { return false };
        self.quitar(cliente, donde, f);
        true
    }

    /// Nota los canales que dejaron de avanzar y los suelta.
    pub fn vigilar(&mut self) -> Vec<String> {
        let ahora = Instante::ahora().como_ns();
        let mut trabados = Vec::new();
        for (n, p) in &self.todos {
            for (donde, c) in p.canales() {
                let clave = (*n, u64::from(c.numero()));
                let hecho = c.hecho();
                if hecho >= c.ultima() || c.caido().is_some() {
                    self.avance.remove(&clave);
                    continue;
                }
                let a = self.avance.entry(clave).or_insert((hecho, ahora));
                if a.0 != hecho {
                    *a = (hecho, ahora);
                } else if ahora - a.1 > PLAZO_US as i64 * 1000 {
                    trabados.push((*n, donde, Fallo::plazo(&c.describir())));
                }
            }
        }
        let mut notas = Vec::new();
        for (n, c) in self.todos.values_mut().flat_map(|p| p.codecs.iter_mut()) {
            notas.extend(c.repasar().into_iter().map(|x| format!("el códec {}: {}", n, x)));
        }
        for (cliente, donde, f) in trabados {
            self.avance.retain(|k, _| k.0 != cliente);
            self.quitar(cliente, donde, &f);
            notas.push(format!("el cliente {} colgó su canal de {:?} y se le quitó: {}", cliente, donde, f));
        }
        notas
    }

    /// La gráfica se reinició: no queda ningún espacio ni trabajo.
    pub fn perder(&mut self, f: &Fallo) {
        self.anotar_terminados();
        self.terminar_todos(|_| true, f);
        self.avance.clear();
        self.todos.clear();
    }

    pub fn ocupados(&self) -> bool {
        self.todos.values().any(|p| p.canales().any(|(_, c)| c.ocupado() && c.caido().is_none()))
    }
}

/// Revisa que las órdenes de un programa estén bien formadas y que las que
/// atiende el planificador no toquen nada de todos. A las direcciones las
/// limita su espacio, y a las físicas su canal, que no las admite.
fn revisar(palabras: &[u32]) -> Result<(), Fallo> {
    let mal = |n: usize, que: &str| Err(argumento(format!("la orden de la palabra {} ({:#010x}): {}", n, palabras.get(n).copied().unwrap_or(0), que)));
    if palabras.is_empty() {
        return Err(argumento(String::from("no hay órdenes")));
    }
    let mut n = 0;
    while let Some(&p) = palabras.get(n) {
        if p == 0 {
            n += 1;
            continue;
        }
        let (metodo, cuenta) = ((p & 0xfff) << 2, (p >> 16 & 0x1fff) as usize);
        // Cuánto avanza el método con cada dato.
        let (inmediata, sube) = match p >> 29 {
            1 => (false, usize::MAX),
            3 => (false, 0),
            4 => (true, 0),
            5 => (false, 1),
            _ => return mal(n, "un encabezado que no se admite"),
        };
        let datos = if inmediata { 1 } else { cuenta };
        for k in 0..datos {
            let dato = if inmediata { Some(cuenta as u32) } else { palabras.get(n + 1 + k).copied() };
            let Some(dato) = dato else { return mal(n, "le faltan datos") };
            let en = metodo as usize + k.min(sube) * 4;
            match en {
                0x00 | 0x08 | 0x10..=0x1c | 0x50 | 0x5c..=0x6c | 0x78 | 0x80 => {}
                0x28..=0x30 => {}
                // Solo la barrera: olvidar traducciones o vaciar cachés es de todos.
                0x34 if dato >> 27 == 5 => {}
                0..0x100 => return mal(n, "un método del planificador que no es de los programas"),
                _ => {}
            }
        }
        n += if inmediata { 1 } else { 1 + cuenta };
    }
    Ok(())
}
