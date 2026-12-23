//! El portapapeles (unido al de Nuvarok), la selección primaria y el arrastrar
//! y soltar dentro de un programa. Los datos viajan por los descriptores que
//! dan los clientes; el servidor solo pone el suyo cuando el texto va o viene
//! de Nuvarok.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::Ordering;

use biblioteca as nv;
use nv::tiempo::Instante;
use nv::eprintln;

use super::cable::{Args, Fallo, Mensaje, error};
use super::servidor::{Cliente, Que, Servidor};
use super::superficie::{self, Papel};
use super::tubos::{Escritura, Recibido};
use crate::archivo::{Abierto, o};
use crate::errno::Errno;
use crate::usuario::Origen;

pub const TEXTOS: [&str; 5] = ["text/plain;charset=utf-8", "text/plain", "UTF8_STRING", "STRING", "TEXT"];
const MAXIMO_TIPOS: usize = 128;
/// El «cliente» dueño de una selección que tiene un programa de X.
const DE_X: u64 = u64::MAX;

/// Un cliente de Wayland que quiere leer la selección de un programa de X.
pub struct PedidoX {
    pub primaria: bool,
    pub tipo: String,
    pub cliente: u64,
    pub destino: Arc<Abierto>,
}

#[derive(Default)]
pub struct Fuente {
    tipos: Vec<String>,
    acciones: u32,
}

/// Lo que ofrece una selección o un arrastre.
pub struct Oferta {
    primaria: bool,
    /// Cliente y `wl_data_source`; `None` = el texto de Nuvarok.
    fuente: Option<(u64, u32)>,
    /// Es la de un arrastre: acciones que admite el destino.
    arrastre: bool,
    acciones: u32,
}

/// Texto que se le está escribiendo a un cliente.
struct Envio {
    cliente: u64,
    datos: Arc<Vec<u8>>,
    hecho: usize,
    destino: Arc<Abierto>,
    inscripciones: Vec<u64>,
}

struct Arrastre {
    cliente: u64,
    fuente: u32,
    icono: u32,
    /// La superficie sobre la que está.
    sobre: Option<u32>,
}

#[derive(Default)]
pub struct Datos {
    /// El último texto que se sabe que está en el portapapeles de Nuvarok.
    texto: Arc<Vec<u8>>,
    /// Quién tiene cada selección; el portapapeles sin dueño es el de Nuvarok.
    dueno: Option<(u64, u32)>,
    primaria: Option<(u64, u32)>,
    envios: Vec<Envio>,
    /// Lo que un cliente está escribiendo para el portapapeles de Nuvarok.
    llegando: Option<Arc<Recibido>>,
    arrastre: Option<Arrastre>,
    /// Cuántas veces ha cambiado el portapapeles y la primaria.
    cambios: [u32; 2],
    /// Los tipos que ofrece el programa de X que tiene cada una.
    de_x: [Vec<String>; 2],
    pedidos_x: Vec<PedidoX>,
}

impl Datos {
    fn cambiar(&mut self, primaria: bool) {
        let n = &mut self.cambios[usize::from(primaria)];
        *n = n.wrapping_add(1);
    }
}

fn es_texto(t: &str) -> bool {
    TEXTOS.contains(&t)
}

fn tipos_de(c: &Cliente, fuente: u32) -> Vec<String> {
    match c.objetos.get(&fuente) {
        Some((_, Que::Fuente(f))) => f.tipos.clone(),
        _ => Vec::new(),
    }
}

impl Servidor {
    /// `wl_data_device_manager`.
    pub fn de_gestor_datos(&mut self, c: &mut Cliente, version: u32, id: u32, op: u16, a: &mut Args<'_>) -> Result<(), Fallo> {
        match op {
            0 => {
                let nuevo = a.u32()?;
                c.nuevo(nuevo, version, Que::Fuente(Fuente::default()))
            }
            1 => {
                let (nuevo, _asiento) = (a.u32()?, a.u32()?);
                c.nuevo(nuevo, version, Que::Dispositivo(false))?;
                if self.asiento.teclado.is_some_and(|t| t.0 == c.id) {
                    self.ofrecer_seleccion(c);
                }
                Ok(())
            }
            _ => Err(Fallo { objeto: id, codigo: error::METODO, texto: "el objeto no tiene esa operación" }),
        }
    }

    pub fn de_gestor_primaria(&mut self, c: &mut Cliente, version: u32, id: u32, op: u16, a: &mut Args<'_>) -> Result<(), Fallo> {
        match op {
            0 => {
                let nuevo = a.u32()?;
                c.nuevo(nuevo, version, Que::Fuente(Fuente::default()))
            }
            1 => {
                let (nuevo, _asiento) = (a.u32()?, a.u32()?);
                c.nuevo(nuevo, version, Que::Dispositivo(true))?;
                if self.asiento.teclado.is_some_and(|t| t.0 == c.id) {
                    self.ofrecer_seleccion(c);
                }
                Ok(())
            }
            2 => {
                c.borrar(id);
                Ok(())
            }
            _ => Err(Fallo { objeto: id, codigo: error::METODO, texto: "el objeto no tiene esa operación" }),
        }
    }

    pub fn de_fuente(&mut self, c: &mut Cliente, id: u32, op: u16, a: &mut Args<'_>) -> Result<(), Fallo> {
        match op {
            0 => {
                let tipo = a.texto()?;
                if let Some((_, Que::Fuente(f))) = c.objetos.get_mut(&id)
                    && f.tipos.len() < MAXIMO_TIPOS
                {
                    f.tipos.push(tipo);
                }
            }
            1 => {
                if self.datos.dueno == Some((c.id, id)) {
                    self.datos.dueno = None;
                    self.datos.cambiar(false);
                    // Lo último que se leyó de él sigue en Nuvarok.
                }
                if self.datos.primaria == Some((c.id, id)) {
                    self.datos.primaria = None;
                    self.datos.cambiar(true);
                }
                if self.datos.arrastre.as_ref().is_some_and(|x| x.cliente == c.id && x.fuente == id) {
                    self.terminar_arrastre(c);
                }
                c.borrar(id);
            }
            2 => {
                let acciones = a.u32()?;
                if let Some((_, Que::Fuente(f))) = c.objetos.get_mut(&id) {
                    f.acciones = acciones & 7;
                }
            }
            _ => return Err(Fallo { objeto: id, codigo: error::METODO, texto: "el objeto no tiene esa operación" }),
        }
        Ok(())
    }

    pub fn de_dispositivo(&mut self, c: &mut Cliente, id: u32, primaria: bool, op: u16, a: &mut Args<'_>) -> Result<(), Fallo> {
        // La primaria numera distinto: set_selection 0 y destroy 1.
        let op = match (primaria, op) {
            (false, n) => n,
            (true, 0) => 1,
            (true, 1) => 2,
            _ => u16::MAX,
        };
        match op {
            0 => {
                let (fuente, _origen, icono, _serie) = (a.u32()?, a.u32()?, a.u32()?, a.u32()?);
                // Sin fuente no sale nada de la ventana: el cliente lo sigue solo.
                if fuente != 0 && self.asiento.puntero.is_some_and(|p| p.0 == c.id) {
                    if let Some(s) = c.superficies.get_mut(&icono) {
                        s.papel = Papel::Icono;
                    }
                    self.datos.arrastre = Some(Arrastre { cliente: c.id, fuente, icono, sobre: None });
                }
            }
            1 => {
                let (fuente, _serie) = (a.u32()?, a.u32()?);
                self.seleccionar(c, primaria, (fuente != 0).then_some(fuente));
            }
            2 => c.borrar(id),
            _ => return Err(Fallo { objeto: id, codigo: error::METODO, texto: "el objeto no tiene esa operación" }),
        }
        Ok(())
    }

    fn seleccionar(&mut self, c: &mut Cliente, primaria: bool, fuente: Option<u32>) {
        // Solo quien tiene el teclado puede poner el portapapeles.
        if self.asiento.teclado.is_none_or(|t| t.0 != c.id) {
            if let Some(f) = fuente {
                c.enviar(Mensaje::nuevo(f, if primaria { 1 } else { 2 }));
            }
            return;
        }
        // Lo ya copiado en Nuvarok queda visto: no le gana a esta selección.
        self.sincronizar();
        let nuevo = fuente.map(|f| (c.id, f));
        let lugar = if primaria { &mut self.datos.primaria } else { &mut self.datos.dueno };
        let antes = core::mem::replace(lugar, nuevo);
        self.datos.cambiar(primaria);
        // A un programa de X se le quita tomando su selección en X.
        if let Some((cliente, vieja)) = antes.filter(|a| Some(*a) != nuevo && a.0 != DE_X) {
            let cancelar = Mensaje::nuevo(vieja, if primaria { 1 } else { 2 });
            if cliente == c.id {
                c.enviar(cancelar);
            } else {
                self.con_cliente(cliente, |_, d| d.enviar(cancelar));
            }
        }
        if let Some(f) = fuente
            && !primaria
        {
            self.llevar_a_nuvarok(c, f);
        }
        self.ofrecer_seleccion(c);
    }

    /// Pide a la fuente su texto para el portapapeles de Nuvarok.
    fn llevar_a_nuvarok(&mut self, c: &mut Cliente, fuente: u32) {
        let tipos = tipos_de(c, fuente);
        let Some(tipo) = TEXTOS.iter().find(|t| tipos.iter().any(|x| x == *t)) else { return };
        let recibido = Recibido::nuevo(self.timbre.clone());
        let abierto = Abierto::nuevo(Arc::new(Escritura(recibido.clone())), o::SOLO_ESCRIBIR, None);
        c.enviar_con(Mensaje::nuevo(fuente, 1).texto(tipo), alloc::vec![abierto]);
        self.datos.llegando = Some(recibido);
    }

    /// Si en Nuvarok se copió otra cosa, el portapapeles pasa a ser ese.
    pub fn sincronizar(&mut self) {
        if self.datos.llegando.is_some() {
            return;
        }
        match self.escritorio.pegar() {
            Ok(t) if t.as_bytes() != &self.datos.texto[..] => {
                self.datos.texto = Arc::new(t.into_bytes());
                self.datos.dueno = None;
                self.datos.cambiar(false);
            }
            Ok(_) => {}
            Err(f) => eprintln!("linux: wayland: no se pudo leer el portapapeles: {}", f),
        }
    }

    /// Le dice al cliente qué hay en las dos selecciones.
    pub fn ofrecer_seleccion(&mut self, c: &mut Cliente) {
        self.sincronizar();
        for primaria in [false, true] {
            let fuente = if primaria { self.datos.primaria } else { self.datos.dueno };
            let tipos: Vec<String> = match fuente {
                Some((DE_X, _)) => self.datos.de_x[usize::from(primaria)].clone(),
                Some((cliente, f)) if cliente == c.id => tipos_de(c, f),
                Some((cliente, f)) => self.clientes.get(&cliente).map_or_else(Vec::new, |d| tipos_de(d, f)),
                None if !primaria && !self.datos.texto.is_empty() => TEXTOS.iter().map(|t| String::from(*t)).collect(),
                None => Vec::new(),
            };
            for (dispositivo, version) in c.los_que(|q| matches!(q, Que::Dispositivo(p) if *p == primaria)) {
                let oferta = (!tipos.is_empty()).then(|| {
                    let id = c.propio(version, Que::Oferta(Oferta { primaria, fuente, arrastre: false, acciones: 0 }));
                    c.enviar(Mensaje::nuevo(dispositivo, 0).u32(id));
                    tipos.iter().for_each(|t| c.enviar(Mensaje::nuevo(id, 0).texto(t)));
                    id
                });
                c.enviar(Mensaje::nuevo(dispositivo, if primaria { 1 } else { 5 }).u32(oferta.unwrap_or(0)));
            }
        }
    }

    pub fn de_oferta(&mut self, c: &mut Cliente, id: u32, op: u16, a: &mut Args<'_>) -> Result<(), Fallo> {
        let Some((_, Que::Oferta(o))) = c.objetos.get(&id) else { return Ok(()) };
        let (primaria, fuente, arrastre) = (o.primaria, o.fuente, o.arrastre);
        // La primaria solo tiene receive (0) y destroy (1).
        let op = match (primaria, op) {
            (false, n) => n,
            (true, 0) => 1,
            (true, 1) => 2,
            _ => u16::MAX,
        };
        match op {
            0 => {
                let (_serie, tipo) = (a.u32()?, a.texto_opcional()?);
                if let Some((cliente, f)) = fuente.filter(|_| arrastre) {
                    let mut m = Mensaje::nuevo(f, 0);
                    m = match &tipo {
                        Some(t) => m.texto(t),
                        None => m.u32(0),
                    };
                    self.al_cliente(c, cliente, m, Vec::new());
                }
            }
            1 => {
                let tipo = a.texto()?;
                let destino = c.descriptores.pop_front().ok_or_else(|| a.mal())?;
                match fuente {
                    Some((DE_X, _)) => {
                        if self.datos.pedidos_x.len() < MAXIMO_TIPOS {
                            self.datos.pedidos_x.push(PedidoX { primaria, tipo, cliente: c.id, destino });
                        }
                    }
                    Some((cliente, f)) => {
                        let operacion = u16::from(!primaria);
                        self.al_cliente(c, cliente, Mensaje::nuevo(f, operacion).texto(&tipo), alloc::vec![destino]);
                    }
                    None if es_texto(&tipo) => {
                        let datos = self.datos.texto.clone();
                        self.enviar_datos(c.id, datos, destino);
                    }
                    None => {}
                }
            }
            2 => c.borrar(id),
            3 => {
                // `finish` de un arrastre aceptado.
                if let Some((cliente, f)) = fuente.filter(|_| arrastre) {
                    let version = c.version(id);
                    if version >= 3 {
                        self.al_cliente(c, cliente, Mensaje::nuevo(f, 4), Vec::new());
                    }
                }
            }
            4 => {
                let (acciones, preferida) = (a.u32()?, a.u32()?);
                if let Some((cliente, f)) = fuente.filter(|_| arrastre) {
                    let de_la_fuente = match c.objetos.get(&f) {
                        Some((_, Que::Fuente(x))) if cliente == c.id => x.acciones,
                        _ => 7,
                    };
                    let comunes = acciones & de_la_fuente;
                    let elegida = if comunes & preferida != 0 { preferida } else { comunes & comunes.wrapping_neg() };
                    if let Some((_, Que::Oferta(o))) = c.objetos.get_mut(&id) {
                        o.acciones = elegida;
                    }
                    c.enviar(Mensaje::nuevo(id, 2).u32(elegida));
                    self.al_cliente(c, cliente, Mensaje::nuevo(f, 5).u32(elegida), Vec::new());
                }
            }
            _ => return Err(Fallo { objeto: id, codigo: error::METODO, texto: "el objeto no tiene esa operación" }),
        }
        Ok(())
    }

    /// Manda un mensaje a `cliente`, que puede ser el que se está atendiendo.
    fn al_cliente(&mut self, c: &mut Cliente, cliente: u64, m: Mensaje, descriptores: Vec<Arc<Abierto>>) {
        if cliente == c.id {
            c.enviar_con(m, descriptores);
        } else {
            self.con_cliente(cliente, |_, d| d.enviar_con(m, descriptores));
        }
    }

    /// Le escribe `datos` a `cliente` por la tubería que dio.
    pub fn enviar_datos(&mut self, cliente: u64, datos: Arc<Vec<u8>>, destino: Arc<Abierto>) {
        let inscripciones =
            destino.archivo.colas().into_iter().map(|cola| cola.anotar(crate::espera::ev::ESCRITURA, self.avisable())).collect();
        self.datos.envios.push(Envio { cliente, datos, hecho: 0, destino, inscripciones });
        self.timbre.tocar();
    }

    // --- Lo que comparte con X11 -----------------------------------------------------

    /// Un programa de X tomó una selección (con estos tipos) o la soltó (sin
    /// ninguno).
    pub fn seleccion_de_x(&mut self, primaria: bool, tipos: Vec<String>) {
        self.sincronizar();
        let lugar = if primaria { &mut self.datos.primaria } else { &mut self.datos.dueno };
        let antes = *lugar;
        if tipos.is_empty() {
            if antes.is_none_or(|a| a.0 != DE_X) {
                return;
            }
            *lugar = None;
        } else {
            *lugar = Some((DE_X, 0));
            if let Some((cliente, vieja)) = antes.filter(|a| a.0 != DE_X) {
                self.con_cliente(cliente, |_, d| d.enviar(Mensaje::nuevo(vieja, if primaria { 1 } else { 2 })));
            }
        }
        self.datos.de_x[usize::from(primaria)] = tipos;
        self.datos.cambiar(primaria);
        if let Some((cliente, _)) = self.asiento.teclado {
            self.con_cliente(cliente, |s, c| s.ofrecer_seleccion(c));
        }
    }

    pub fn olvidar_seleccion_de_x(&mut self) {
        self.datos.pedidos_x.clear();
        self.seleccion_de_x(false, Vec::new());
        self.seleccion_de_x(true, Vec::new());
    }

    pub fn pedidos_de_x(&mut self) -> Vec<PedidoX> {
        core::mem::take(&mut self.datos.pedidos_x)
    }

    /// El número de cambio de una selección, si la tiene un programa de X y los
    /// tipos que ofrece si no.
    pub fn estado_de_seleccion(&self, primaria: bool) -> (u32, bool, Vec<String>) {
        let cambio = self.datos.cambios[usize::from(primaria)];
        let dueno = if primaria { self.datos.primaria } else { self.datos.dueno };
        let tipos = match dueno {
            Some((DE_X, _)) => return (cambio, true, Vec::new()),
            Some((cliente, f)) => self.clientes.get(&cliente).map_or_else(Vec::new, |c| tipos_de(c, f)),
            None if !primaria && !self.datos.texto.is_empty() => TEXTOS.iter().map(|t| String::from(*t)).collect(),
            None => Vec::new(),
        };
        (cambio, false, tipos)
    }

    /// Pide al dueño que no es de X que escriba `tipo` en `destino`. Si es el
    /// texto de Nuvarok, se devuelve.
    pub fn pedir_a_fuente(&mut self, primaria: bool, tipo: &str, destino: Arc<Abierto>) -> Option<Arc<Vec<u8>>> {
        let dueno = if primaria { self.datos.primaria } else { self.datos.dueno };
        match dueno {
            Some((cliente, f)) => {
                let m = Mensaje::nuevo(f, u16::from(!primaria)).texto(tipo);
                self.con_cliente(cliente, |_, d| d.enviar_con(m, alloc::vec![destino]));
                None
            }
            None => Some(self.datos.texto.clone()),
        }
    }

    /// El texto que copió un programa de X va al portapapeles de Nuvarok.
    pub fn copiar_de_x(&mut self, bytes: Vec<u8>) {
        if bytes.is_empty() {
            return;
        }
        let texto = String::from_utf8_lossy(&bytes).into_owned();
        match self.escritorio.copiar(&texto) {
            Ok(()) => self.datos.texto = Arc::new(texto.into_bytes()),
            Err(f) => eprintln!("linux: wayland: no se pudo copiar al portapapeles: {}", f),
        }
    }

    /// Lo que está en camino por tuberías.
    pub fn atender_datos(&mut self) {
        if let Some(r) = self.datos.llegando.clone()
            && r.cerrado.load(Ordering::SeqCst)
        {
            self.datos.llegando = None;
            let bytes = core::mem::take(&mut *r.datos.tomar());
            if !bytes.is_empty() {
                let texto = String::from_utf8_lossy(&bytes).into_owned();
                match self.escritorio.copiar(&texto) {
                    Ok(()) => self.datos.texto = Arc::new(texto.into_bytes()),
                    Err(f) => eprintln!("linux: wayland: no se pudo copiar al portapapeles: {}", f),
                }
            }
        }
        let mut i = 0;
        while i < self.datos.envios.len() {
            let hilo = self.clientes.get(&self.datos.envios[i].cliente).and_then(|c| c.hilo());
            let e = &mut self.datos.envios[i];
            let terminado = match hilo {
                None => true,
                Some(h) => loop {
                    let Some(resto) = e.datos.get(e.hecho..).filter(|r| !r.is_empty()) else { break true };
                    // Solo si cabe algo: el descriptor puede ser de los que esperan.
                    if e.destino.archivo.listo(&h) & (crate::espera::ev::SALIDA | crate::espera::ev::ERROR) == 0 {
                        break false;
                    }
                    let trozo = &resto[..resto.len().min(4096)];
                    match e.destino.archivo.escribir(&h, 0, &mut Origen::propia(trozo), false) {
                        Ok(0) | Err(Errno::EAGAIN) => break false,
                        Ok(n) => e.hecho += n,
                        Err(_) => break true,
                    }
                },
            };
            if terminado {
                let e = self.datos.envios.remove(i);
                for (cola, n) in e.destino.archivo.colas().into_iter().zip(e.inscripciones) {
                    cola.quitar(n);
                }
            } else {
                i += 1;
            }
        }
    }

    // --- Arrastrar y soltar ------------------------------------------------------------

    pub fn arrastrando(&self, cliente: u64) -> bool {
        self.datos.arrastre.as_ref().is_some_and(|a| a.cliente == cliente)
    }

    /// El puntero del arrastre está en `(x, y)` de la ventana de `s`.
    pub fn arrastrar(&mut self, c: &mut Cliente, s: u32, x: i32, y: i32, soltado: bool) {
        let destino = self.bajo_el_arrastre(c, s, x, y);
        let Some(arrastre) = &self.datos.arrastre else { return };
        let (fuente, sobre) = (arrastre.fuente, arrastre.sobre);
        let dispositivos = c.los_que(|q| matches!(q, Que::Dispositivo(false)));
        let nueva = destino.map(|d| d.0);
        if nueva != sobre {
            if sobre.is_some() {
                dispositivos.iter().for_each(|d| c.enviar(Mensaje::nuevo(d.0, 2)));
            }
            if let Some(a) = &mut self.datos.arrastre {
                a.sobre = nueva;
            }
            if let Some((q, lx, ly)) = destino {
                let serie = self.serie();
                let tipos = tipos_de(c, fuente);
                let de_la_fuente = match c.objetos.get(&fuente) {
                    Some((_, Que::Fuente(f))) => f.acciones,
                    _ => 0,
                };
                for &(d, version) in &dispositivos {
                    let oferta = Oferta { primaria: false, fuente: Some((c.id, fuente)), arrastre: true, acciones: 0 };
                    let id = c.propio(version, Que::Oferta(oferta));
                    c.enviar(Mensaje::nuevo(d, 0).u32(id));
                    tipos.iter().for_each(|t| c.enviar(Mensaje::nuevo(id, 0).texto(t)));
                    if version >= 3 {
                        c.enviar(Mensaje::nuevo(id, 1).u32(de_la_fuente));
                    }
                    c.enviar(Mensaje::nuevo(d, 1).u32(serie).u32(q).fijo(lx).fijo(ly).u32(id));
                }
            }
        } else if let Some((_, lx, ly)) = destino {
            let ms = (Instante::ahora().como_ns() / 1_000_000) as u32;
            dispositivos.iter().for_each(|d| c.enviar(Mensaje::nuevo(d.0, 3).u32(ms).fijo(lx).fijo(ly)));
        }
        if soltado {
            if destino.is_some() {
                dispositivos.iter().for_each(|d| c.enviar(Mensaje::nuevo(d.0, 4)));
                if c.version(fuente) >= 3 {
                    c.enviar(Mensaje::nuevo(fuente, 3));
                }
                self.datos.arrastre = None;
            } else {
                // Soltado fuera: se cancela.
                c.enviar(Mensaje::nuevo(fuente, 2));
                self.terminar_arrastre(c);
            }
        }
    }

    fn terminar_arrastre(&mut self, c: &mut Cliente) {
        if let Some(a) = self.datos.arrastre.take()
            && a.sobre.is_some()
        {
            c.los_que(|q| matches!(q, Que::Dispositivo(false))).iter().for_each(|d| c.enviar(Mensaje::nuevo(d.0, 2)));
        }
    }

    /// La superficie del cliente bajo el puntero, también de otra ventana suya.
    fn bajo_el_arrastre(&mut self, c: &Cliente, s: u32, x: i32, y: i32) -> Option<(u32, i32, i32)> {
        let origen = self.ventana_de(c.id, s)?;
        let lugar = |e: &entorno::ventanas::Escritorio, id: u32| e.lugar(id).ok();
        let (ox, oy, ..) = lugar(&self.escritorio, self.ventanas[origen].v.id)?;
        let (px, py) = (ox.saturating_add(x), oy.saturating_add(y));
        // Primero los menús, luego la de origen y después las demás.
        let mut orden: Vec<usize> = (0..self.ventanas.len()).filter(|&i| self.ventanas[i].cliente == c.id).collect();
        orden.sort_by_key(|&i| (!self.ventanas[i].popup, i != origen));
        let icono = self.datos.arrastre.as_ref().map_or(0, |a| a.icono);
        for i in orden {
            let v = &self.ventanas[i];
            if v.minimizada() {
                continue;
            }
            let Some((vx, vy, ancho, alto)) = lugar(&self.escritorio, v.v.id) else { continue };
            let (lx, ly) = (px.saturating_sub(vx), py.saturating_sub(vy));
            if lx < 0 || ly < 0 || lx >= ancho as i32 || ly >= alto as i32 {
                continue;
            }
            let g = super::ventanas::geometria(c, v.superficie);
            let (rx, ry) = (lx.saturating_add(g.x), ly.saturating_add(g.y));
            let mut r = None;
            superficie::recorrer(&c.superficies, v.superficie, &mut |id, sup, sx, sy| {
                let (a, b) = (rx.saturating_sub(sx), ry.saturating_sub(sy));
                if id != icono && sup.acepta(a, b) {
                    r = Some((id, a, b));
                }
            });
            return r;
        }
        None
    }

    pub fn olvidar_icono(&mut self, cliente: u64, s: u32) {
        if let Some(a) = &mut self.datos.arrastre
            && a.cliente == cliente
        {
            if a.icono == s {
                a.icono = 0;
            }
            if a.sobre == Some(s) {
                a.sobre = None;
            }
        }
    }

    pub fn olvidar_datos(&mut self, cliente: u64) {
        if self.datos.dueno.is_some_and(|d| d.0 == cliente) {
            self.datos.dueno = None;
            self.datos.cambiar(false);
        }
        if self.datos.primaria.is_some_and(|d| d.0 == cliente) {
            self.datos.primaria = None;
            self.datos.cambiar(true);
        }
        if self.datos.arrastre.as_ref().is_some_and(|a| a.cliente == cliente) {
            self.datos.arrastre = None;
        }
        let mut i = 0;
        while i < self.datos.envios.len() {
            if self.datos.envios[i].cliente == cliente {
                let e = self.datos.envios.remove(i);
                for (cola, n) in e.destino.archivo.colas().into_iter().zip(e.inscripciones) {
                    cola.quitar(n);
                }
            } else {
                i += 1;
            }
        }
    }
}
