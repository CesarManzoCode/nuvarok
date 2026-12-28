//! El bucle del servidor de Wayland: un hilo que atiende a los clientes de un
//! `Mundo` y los sucesos de sus ventanas en el escritorio. Todo su estado es
//! suyo: no lo toca nadie más y no lleva candados.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use biblioteca as nv;
use biblioteca::sinc::Mutex;
use entorno::ventanas::{Escritorio, Monitor};
use nv::tiempo::{Duracion, Instante};
use nv::{Error, eprintln};

use super::asiento::{Asiento, Restriccion};
use super::cable::{Args, Fallo, MAXIMO_MENSAJE, Mensaje, error};
use super::datos::{Datos, Fuente, Oferta};
use super::superficie::{self, Almacen, Bufer, Caja, Papel, Pendiente, Region, Sub, Superficie, Superficies};
use super::ventanas::{Popup, Posicionador, Toplevel, Ventana};
use crate::archivo::{Abierto, Mapeable};
use crate::errno::Errno;
use crate::espera::{Avisable, ev};
use crate::hilo::{Hilo, Timbre};
use crate::proceso::TABLA;
use crate::reactor::Observador;
use crate::red::{ConexionInterna, Escucha};

const MAXIMO_CLIENTES: usize = 128;
const MAXIMO_OBJETOS: usize = 65_536;
/// Lo que se guarda sin poder escribir antes de dar por perdido a un cliente.
const MAXIMO_SALIDA: usize = 8 << 20;
/// Objetos que crea el servidor.
const PRIMER_PROPIO: u32 = 0xff00_0000;

/// Un `zwp_text_input_v3`.
#[derive(Clone, Copy, Default)]
pub struct CampoDeTexto {
    /// Los `commit` que lleva, que es la serie de `done`.
    pub serie: u32,
    /// Lo último que pidió (`enable` o `disable`) y lo que ya rige.
    pub pedido: bool,
    pub activo: bool,
}

/// Las interfaces que se anuncian, en el orden de sus nombres.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Global {
    Compositor,
    Subcompositor,
    Shm,
    Asiento,
    Salida,
    Datos,
    WmBase,
    Decoracion,
    Viewporter,
    Escala,
    SalidasXdg,
    Primaria,
    FormasDeCursor,
    Relativo,
    Restricciones,
    Texto,
    Activacion,
    Inhibicion,
    Presentacion,
    PixelUnico,
    Xwayland,
}

const GLOBALES: [(&str, u32, Global); 21] = [
    ("wl_compositor", 6, Global::Compositor),
    ("wl_subcompositor", 1, Global::Subcompositor),
    ("wl_shm", 1, Global::Shm),
    ("wl_seat", 8, Global::Asiento),
    ("wl_output", 4, Global::Salida),
    ("wl_data_device_manager", 3, Global::Datos),
    ("xdg_wm_base", 6, Global::WmBase),
    ("zxdg_decoration_manager_v1", 1, Global::Decoracion),
    ("wp_viewporter", 1, Global::Viewporter),
    ("wp_fractional_scale_manager_v1", 1, Global::Escala),
    ("zxdg_output_manager_v1", 3, Global::SalidasXdg),
    ("zwp_primary_selection_device_manager_v1", 1, Global::Primaria),
    ("wp_cursor_shape_manager_v1", 1, Global::FormasDeCursor),
    ("zwp_relative_pointer_manager_v1", 1, Global::Relativo),
    ("zwp_pointer_constraints_v1", 1, Global::Restricciones),
    ("zwp_text_input_manager_v3", 1, Global::Texto),
    ("xdg_activation_v1", 1, Global::Activacion),
    ("zwp_idle_inhibit_manager_v1", 1, Global::Inhibicion),
    ("wp_presentation", 1, Global::Presentacion),
    ("wp_single_pixel_buffer_manager_v1", 1, Global::PixelUnico),
    ("xwayland_shell_v1", 1, Global::Xwayland),
];

/// Qué es cada objeto de un cliente.
pub enum Que {
    Pantalla,
    Registro,
    Retorno,
    Global(Global),
    Almacen(Arc<Almacen>),
    Bufer(Arc<Bufer>),
    Region(Region),
    Superficie,
    Subsuperficie(u32),
    Puntero,
    Teclado,
    Toque,
    Fuente(Fuente),
    /// `true` = la selección primaria.
    Dispositivo(bool),
    Oferta(Oferta),
    Posicionador(Posicionador),
    Xdg(u32),
    Toplevel(u32),
    Popup(u32),
    Decoracion(u32),
    Viewport(u32),
    Escala,
    SalidaXdg,
    FormaDeCursor,
    Relativo,
    Restriccion(Restriccion),
    /// Cuántos `commit` van.
    Texto(CampoDeTexto),
    /// Ya se usó.
    Ficha(bool),
    Inhibidor,
    Respuesta,
    Xwayland(u32),
}

#[derive(Clone, Copy)]
pub struct Objeto {
    pub version: u32,
}

pub struct Cliente {
    pub id: u64,
    pub extremo: ConexionInterna,
    pub pid: i32,
    entrada: Vec<u8>,
    pub descriptores: VecDeque<Arc<Abierto>>,
    salida: VecDeque<(Vec<u8>, Vec<Arc<Abierto>>)>,
    pendiente: usize,
    pub objetos: BTreeMap<u32, (Objeto, Que)>,
    pub superficies: Superficies,
    pub toplevels: BTreeMap<u32, Toplevel>,
    pub popups: BTreeMap<u32, Popup>,
    siguiente_propio: u32,
    pub muerto: bool,
    inscripcion: u64,
}

impl Cliente {
    pub fn enviar(&mut self, m: Mensaje) {
        self.enviar_con(m, Vec::new());
    }

    pub fn enviar_con(&mut self, m: Mensaje, descriptores: Vec<Arc<Abierto>>) {
        let bytes = m.cerrar();
        self.pendiente += bytes.len();
        if self.pendiente > MAXIMO_SALIDA {
            self.muerto = true;
            return;
        }
        // Los mensajes sin descriptores se juntan en una escritura.
        if descriptores.is_empty()
            && let Some((b, d)) = self.salida.back_mut()
            && d.is_empty()
            && b.len() < 32 * 1024
        {
            b.extend_from_slice(&bytes);
            return;
        }
        self.salida.push_back((bytes, descriptores));
    }

    fn vaciar(&mut self) {
        while let Some((bytes, descriptores)) = self.salida.front_mut() {
            match self.extremo.escribir(bytes, descriptores.clone()) {
                Ok(0) | Err(Errno::EAGAIN) => return,
                Ok(n) => {
                    let n = n.min(bytes.len());
                    bytes.drain(..n);
                    descriptores.clear();
                    self.pendiente -= n;
                    if bytes.is_empty() {
                        self.salida.pop_front();
                    }
                }
                Err(_) => {
                    self.muerto = true;
                    return;
                }
            }
        }
    }

    /// Un hilo del cliente, con el que se llega a sus descriptores.
    pub fn hilo(&self) -> Option<Arc<Hilo>> {
        TABLA.proceso(self.pid).and_then(|p| p.hilo_principal())
    }

    pub fn nuevo(&mut self, id: u32, version: u32, que: Que) -> Result<(), Fallo> {
        if !(2..PRIMER_PROPIO).contains(&id) || self.objetos.contains_key(&id) {
            return Err(Fallo { objeto: 1, codigo: error::OBJETO, texto: "número de objeto en uso o fuera de rango" });
        }
        if self.objetos.len() >= MAXIMO_OBJETOS {
            return Err(Fallo { objeto: 1, codigo: error::MEMORIA, texto: "demasiados objetos" });
        }
        self.objetos.insert(id, (Objeto { version }, que));
        Ok(())
    }

    /// Un objeto que crea el servidor (ofertas del portapapeles).
    pub fn propio(&mut self, version: u32, que: Que) -> u32 {
        let id = self.siguiente_propio;
        self.siguiente_propio = self.siguiente_propio.checked_add(1).unwrap_or(PRIMER_PROPIO);
        self.objetos.insert(id, (Objeto { version }, que));
        id
    }

    /// Quita el objeto y avisa que su número queda libre.
    pub fn borrar(&mut self, id: u32) {
        if self.objetos.remove(&id).is_some() && id < PRIMER_PROPIO {
            self.enviar(Mensaje::nuevo(1, 1).u32(id));
        }
    }

    /// Los objetos que cumplen `cual`, con su versión.
    pub fn los_que(&self, cual: impl Fn(&Que) -> bool) -> Vec<(u32, u32)> {
        self.objetos.iter().filter(|o| cual(&o.1.1)).map(|o| (*o.0, o.1.0.version)).collect()
    }

    pub fn version(&self, id: u32) -> u32 {
        self.objetos.get(&id).map_or(1, |o| o.0.version)
    }
}

/// Lo que se manda en el próximo cuadro.
struct Cuadro {
    cliente: u64,
    superficie: u32,
    objeto: u32,
    presentacion: bool,
    /// El refresco en que se da: el primero después de su `commit`.
    turno: Instante,
}

struct Campana(Arc<Timbre>);

impl Observador for Campana {
    fn paso(&self, _senales: u32) {
        self.0.tocar();
    }
}

pub struct Servidor {
    pub escritorio: Escritorio,
    escucha: Escucha,
    pub timbre: Arc<Timbre>,
    pub campana: Arc<dyn Observador>,
    pub monitor: Monitor,
    pub clientes: BTreeMap<u64, Cliente>,
    pub ventanas: Vec<Ventana>,
    pub asiento: Asiento,
    pub datos: Datos,
    pub x11: Option<super::x11::X11>,
    /// Los sockets de X11, cuando `preparar` los abre.
    pub llegada_x11: Arc<Mutex<Option<super::x11::Escuchas>>>,
    cuadros: Vec<Cuadro>,
    /// De aquí salen los refrescos, uno cada `periodo`: los programas ajustan
    /// su paso a estas horas y tienen que caer siempre parejas.
    primer_refresco: Instante,
    siguiente_cliente: u64,
    serie: u32,
}

impl Servidor {
    pub fn nuevo(
        escritorio: Escritorio,
        escucha: Escucha,
        monitor: Monitor,
        timbre: Arc<Timbre>,
        llegada_x11: Arc<Mutex<Option<super::x11::Escuchas>>>,
    ) -> Servidor {
        let campana: Arc<dyn Observador> = Arc::new(Campana(timbre.clone()));
        Servidor {
            escritorio,
            escucha,
            timbre,
            campana,
            monitor,
            clientes: BTreeMap::new(),
            ventanas: Vec::new(),
            asiento: Asiento::default(),
            datos: Datos::default(),
            x11: None,
            llegada_x11,
            cuadros: Vec::new(),
            primer_refresco: Instante::ahora(),
            siguiente_cliente: 1,
            serie: 1,
        }
    }

    pub fn serie(&mut self) -> u32 {
        self.serie = self.serie.wrapping_add(1).max(1);
        self.serie
    }

    pub fn avisable(&self) -> Weak<dyn Avisable> {
        let fuerte: Arc<dyn Avisable> = self.timbre.clone();
        Arc::downgrade(&fuerte)
    }

    /// Cuánto dura un cuadro del monitor.
    fn periodo(&self) -> Duracion {
        Duracion::desde_ns(1_000_000_000_000 / u64::from(self.monitor.refresco_mhz.clamp(24_000, 500_000)))
    }

    /// El primer refresco después de ahora.
    fn proximo_refresco(&self) -> Instante {
        let periodo = self.periodo().como_ns().max(1);
        let van = Instante::ahora().duracion_desde(self.primer_refresco).como_ns() / periodo;
        self.primer_refresco.mas(Duracion::desde_ns((van + 1).saturating_mul(periodo)))
    }

    /// Atiende hasta que se vaya el escritorio.
    pub fn correr(mut self, vivo: Arc<AtomicBool>) {
        let Ok(_escritorio) =
            crate::reactor::observar(self.escritorio.0.canal(), nv::interfaz::senales::PAR_CERRADO, &self.campana)
        else {
            vivo.store(false, Ordering::SeqCst);
            return;
        };
        let escucha_inscrita = self.escucha.cola().anotar(ev::LECTURA, self.avisable());
        loop {
            // Se limpia antes de mirar: lo que llegue después vuelve a tocarlo.
            self.timbre.limpiar();
            if matches!(self.escritorio.0.canal().leer(), Err(Error::ParCerrado)) {
                break;
            }
            self.aceptar();
            let mut queda = false;
            let ids: Vec<u64> = self.clientes.keys().copied().collect();
            for id in ids {
                queda |= self.con_cliente(id, |s, c| s.atender(c)).unwrap_or(false);
            }
            self.atender_ventanas();
            self.atender_datos();
            queda |= self.atender_x11();
            self.componer();
            if self.cuadros.iter().any(|x| x.turno.vencido()) {
                self.dar_cuadros();
            }
            self.soltar_muertos();
            self.publicar();
            if !queda {
                let plazo = self.cuadros.iter().map(|x| x.turno).min();
                self.timbre.dormir(plazo);
            }
        }
        vivo.store(false, Ordering::SeqCst);
        let yo = Arc::as_ptr(&self.timbre) as usize;
        super::VISTAS.tomar().retain(|x| x.0 != yo);
        self.escucha.cola().quitar(escucha_inscrita);
        for c in self.clientes.values() {
            c.extremo.cola().quitar(c.inscripcion);
        }
    }

    /// Deja a la vista lo que tiene cada cliente.
    fn publicar(&self) {
        let yo = Arc::as_ptr(&self.timbre) as usize;
        let mut v = super::VISTAS.tomar();
        v.retain(|x| x.0 != yo);
        v.extend(self.clientes.values().map(|c| {
            let abiertas = self.ventanas.iter().filter(|x| x.cliente == c.id).count();
            (yo, c.pid, super::Vista { superficies: c.superficies.len(), pedidas: c.toplevels.len(), abiertas })
        }));
    }

    /// Trabaja con un cliente fuera de la tabla, para tocar el resto a la vez.
    pub fn con_cliente<T>(&mut self, id: u64, f: impl FnOnce(&mut Servidor, &mut Cliente) -> T) -> Option<T> {
        let mut c = self.clientes.remove(&id)?;
        let r = f(self, &mut c);
        c.vaciar();
        self.clientes.insert(id, c);
        Some(r)
    }

    fn aceptar(&mut self) {
        loop {
            let Some(extremo) = self.escucha.aceptar() else { return };
            if self.clientes.len() >= MAXIMO_CLIENTES {
                continue;
            }
            let pid = extremo.credenciales().0;
            self.adoptar(extremo, pid);
        }
    }

    /// Da de alta un cliente por un extremo ya unido.
    pub fn adoptar(&mut self, extremo: ConexionInterna, pid: i32) -> u64 {
        let id = self.siguiente_cliente;
        self.siguiente_cliente += 1;
        let inscripcion = extremo.cola().anotar(ev::LECTURA | ev::ESCRITURA, self.avisable());
        let mut objetos = BTreeMap::new();
        objetos.insert(1, (Objeto { version: 1 }, Que::Pantalla));
        self.clientes.insert(
            id,
            Cliente {
                id,
                extremo,
                pid,
                entrada: Vec::new(),
                descriptores: VecDeque::new(),
                salida: VecDeque::new(),
                pendiente: 0,
                objetos,
                superficies: BTreeMap::new(),
                toplevels: BTreeMap::new(),
                popups: BTreeMap::new(),
                siguiente_propio: PRIMER_PROPIO,
                muerto: false,
                inscripcion,
            },
        );
        // Puede haber escrito antes de anotarse en su cola.
        self.timbre.tocar();
        id
    }

    /// Lee y atiende lo que mandó; `true` si quedó más por leer.
    fn atender(&mut self, c: &mut Cliente) -> bool {
        // Con tope por vuelta, para que uno que no calla no pare a los demás.
        let mut bytes = alloc::vec![0u8; 16 * 1024];
        for vuelta in 0.. {
            if c.muerto {
                return false;
            }
            if vuelta == 32 {
                return true;
            }
            match c.extremo.leer(&mut bytes) {
                Ok((0, _)) => c.muerto = true,
                Ok((n, descriptores)) => {
                    c.entrada.extend_from_slice(&bytes[..n]);
                    c.descriptores.extend(descriptores);
                    self.procesar(c);
                }
                Err(Errno::EAGAIN) => return false,
                Err(_) => c.muerto = true,
            }
            if c.descriptores.len() > 256 {
                c.muerto = true;
            }
        }
        false
    }

    fn procesar(&mut self, c: &mut Cliente) {
        let entrada = core::mem::take(&mut c.entrada);
        let mut resto = &entrada[..];
        while !c.muerto {
            let Some((cabecera, cuerpo)) = resto.split_first_chunk::<8>() else { break };
            let objeto = u32::from_le_bytes([cabecera[0], cabecera[1], cabecera[2], cabecera[3]]);
            let palabra = u32::from_le_bytes([cabecera[4], cabecera[5], cabecera[6], cabecera[7]]);
            let (largo, operacion) = ((palabra >> 16) as usize, (palabra & 0xffff) as u16);
            if !(8..=MAXIMO_MENSAJE).contains(&largo) || largo % 4 != 0 {
                self.fallar(c, Fallo { objeto: 1, codigo: error::METODO, texto: "largo de mensaje imposible" });
                break;
            }
            let Some(argumentos) = cuerpo.get(..largo - 8) else { break };
            resto = &cuerpo[largo - 8..];
            if let Err(f) = self.peticion(c, objeto, operacion, &mut Args::nuevos(objeto, argumentos)) {
                self.fallar(c, f);
            }
        }
        c.entrada = resto.to_vec();
    }

    fn fallar(&mut self, c: &mut Cliente, f: Fallo) {
        eprintln!("linux: wayland: el proceso {} rompió el protocolo en el objeto {}: {}", c.pid, f.objeto, f.texto);
        c.enviar(Mensaje::nuevo(1, 0).u32(f.objeto).u32(f.codigo).texto(f.texto));
        c.vaciar();
        c.muerto = true;
    }

    fn soltar_muertos(&mut self) {
        let muertos: Vec<u64> = self.clientes.values().filter(|c| c.muerto).map(|c| c.id).collect();
        for id in muertos {
            let Some(c) = self.clientes.remove(&id) else { continue };
            c.extremo.cola().quitar(c.inscripcion);
            while let Some(i) = self.ventanas.iter().position(|v| v.cliente == id) {
                self.cerrar_ventana(i);
            }
            self.cuadros.retain(|x| x.cliente != id);
            self.olvidar_en_asiento(id);
            self.olvidar_datos(id);
        }
    }

    fn peticion(&mut self, c: &mut Cliente, id: u32, op: u16, a: &mut Args<'_>) -> Result<(), Fallo> {
        let Some((o, que)) = c.objetos.get(&id) else {
            return Err(Fallo { objeto: 1, codigo: error::OBJETO, texto: "el objeto no existe" });
        };
        let version = o.version;
        let metodo = Fallo { objeto: id, codigo: error::METODO, texto: "el objeto no tiene esa operación" };
        match que {
            Que::Pantalla => match op {
                0 => {
                    let nuevo = a.u32()?;
                    c.nuevo(nuevo, 1, Que::Retorno)?;
                    let serie = self.serie();
                    c.enviar(Mensaje::nuevo(nuevo, 0).u32(serie));
                    c.borrar(nuevo);
                }
                1 => {
                    let nuevo = a.u32()?;
                    c.nuevo(nuevo, 1, Que::Registro)?;
                    let xwayland = self.es_xwayland(c.id);
                    for (i, (nombre, v, g)) in GLOBALES.iter().enumerate() {
                        if *g != Global::Xwayland || xwayland {
                            c.enviar(Mensaje::nuevo(nuevo, 0).u32(i as u32 + 1).texto(nombre).u32(*v));
                        }
                    }
                }
                _ => return Err(metodo),
            },
            Que::Registro => {
                if op != 0 {
                    return Err(metodo);
                }
                let (nombre, interfaz, v, nuevo) = (a.u32()?, a.texto()?, a.u32()?, a.u32()?);
                let global = GLOBALES
                    .get((nombre as usize).wrapping_sub(1))
                    .filter(|g| g.0 == interfaz && v >= 1 && v <= g.1)
                    .ok_or(Fallo { objeto: id, codigo: error::OBJETO, texto: "no existe ese global o esa versión" })?
                    .2;
                c.nuevo(nuevo, v, Que::Global(global))?;
                self.presentar_global(c, nuevo, v, global);
            }
            Que::Retorno | Que::Toque => {
                // `wl_touch` solo se puede soltar; no hay pantalla táctil.
                if !matches!(que, Que::Toque) || op != 0 {
                    return Err(metodo);
                }
                c.borrar(id);
            }
            &Que::Global(g) => self.de_global(c, id, version, g, op, a)?,
            Que::Almacen(almacen) => {
                let almacen = almacen.clone();
                match op {
                    0 => {
                        let nuevo = a.u32()?;
                        let (desplazamiento, ancho, alto, paso) = (a.i32()?, a.i32()?, a.i32()?, a.i32()?);
                        let formato = a.u32()?;
                        let bpp = superficie::bytes_por_punto(formato)
                            .ok_or(Fallo { objeto: id, codigo: 0, texto: "formato que no se admite" })?;
                        let cabe = desplazamiento >= 0
                            && ancho > 0
                            && alto > 0
                            && ancho <= superficie::LADO_MAXIMO
                            && alto <= superficie::LADO_MAXIMO
                            && i64::from(ancho) * i64::from(alto) <= superficie::PIXELES_MAXIMOS
                            && i64::from(paso) >= i64::from(ancho) * i64::from(bpp)
                            && desplazamiento as u64 + paso as u64 * alto as u64 <= almacen.tamano.load(Ordering::Relaxed);
                        if !cabe {
                            return Err(Fallo { objeto: id, codigo: 1, texto: "el búfer no cabe en la memoria" });
                        }
                        let b = Bufer::Compartido {
                            almacen,
                            desplazamiento: desplazamiento as u64,
                            ancho,
                            alto,
                            paso: paso as u32,
                            formato,
                        };
                        c.nuevo(nuevo, version, Que::Bufer(Arc::new(b)))?;
                    }
                    1 => c.borrar(id),
                    2 => {
                        let n = a.i32()?;
                        superficie::crecer(&almacen, n.max(0) as u64);
                    }
                    _ => return Err(metodo),
                }
            }
            Que::Bufer(_) | Que::Inhibidor | Que::Escala | Que::SalidaXdg => {
                if op != 0 {
                    return Err(metodo);
                }
                c.borrar(id);
            }
            Que::Region(_) => {
                if op == 0 {
                    c.borrar(id);
                    return Ok(());
                }
                if op > 2 {
                    return Err(metodo);
                }
                let caja = Caja::nueva(a.medida()?, a.medida()?, a.medida()?, a.medida()?);
                if let Some((_, Que::Region(r))) = c.objetos.get_mut(&id)
                    && r.0.len() < Region::MAXIMO
                {
                    r.0.push((op == 1, caja));
                }
            }
            Que::Superficie => self.de_superficie(c, id, version, op, a)?,
            &Que::Subsuperficie(s) => self.de_subsuperficie(c, id, s, op, a)?,
            Que::Viewport(s) => {
                let s = *s;
                let Some(sup) = c.superficies.get_mut(&s) else {
                    if op == 0 {
                        c.borrar(id);
                        return Ok(());
                    }
                    return Err(Fallo { objeto: id, codigo: 3, texto: "la superficie ya no existe" });
                };
                match op {
                    0 => {
                        sup.pendiente.origen = Some(None);
                        sup.pendiente.destino = Some(None);
                        c.borrar(id);
                    }
                    1 => {
                        let v = [a.i32()?, a.i32()?, a.i32()?, a.i32()?];
                        sup.pendiente.origen = Some(if v == [-256; 4] {
                            None
                        } else if v[0] >= 0 && v[1] >= 0 && v[2] > 0 && v[3] > 0 {
                            Some(v)
                        } else {
                            return Err(Fallo { objeto: id, codigo: 0, texto: "recorte imposible" });
                        });
                    }
                    2 => {
                        let (w, h) = (a.i32()?, a.i32()?);
                        sup.pendiente.destino = Some(match (w, h) {
                            (-1, -1) => None,
                            (1..=superficie::LADO_MAXIMO, 1..=superficie::LADO_MAXIMO) => Some((w, h)),
                            _ => return Err(Fallo { objeto: id, codigo: 0, texto: "destino imposible" }),
                        });
                    }
                    _ => return Err(metodo),
                }
            }
            Que::Puntero => self.de_puntero(c, id, op, a)?,
            Que::Teclado => {
                if op != 0 {
                    return Err(metodo);
                }
                c.borrar(id);
            }
            Que::Fuente(_) => self.de_fuente(c, id, op, a)?,
            Que::Dispositivo(primaria) => {
                let primaria = *primaria;
                self.de_dispositivo(c, id, primaria, op, a)?;
            }
            Que::Oferta(_) => self.de_oferta(c, id, op, a)?,
            Que::Posicionador(_) | Que::Xdg(_) | Que::Toplevel(_) | Que::Popup(_) | Que::Decoracion(_) => {
                self.de_xdg(c, id, version, op, a)?
            }
            Que::FormaDeCursor => match op {
                0 => c.borrar(id),
                1 => {
                    let (_serie, forma) = (a.u32()?, a.u32()?);
                    self.forma_de_cursor(c, forma);
                }
                _ => return Err(metodo),
            },
            Que::Relativo => match op {
                0 => c.borrar(id),
                _ => return Err(metodo),
            },
            Que::Restriccion(_) => self.de_restriccion(c, id, op, a)?,
            Que::Texto(_) => match op {
                0 => c.borrar(id),
                // Abrir o cerrar un campo vale al confirmar (`commit`).
                1 | 2 => {
                    if let Some((_, Que::Texto(x))) = c.objetos.get_mut(&id) {
                        x.pedido = op == 1;
                    }
                }
                // La ventana de candidatas la pone el escritorio: el resto de
                // lo que dice el programa no se usa.
                3..=6 => {}
                7 => {
                    if let Some((_, Que::Texto(x))) = c.objetos.get_mut(&id) {
                        x.serie = x.serie.wrapping_add(1);
                        x.activo = x.pedido;
                        let n = x.serie;
                        c.enviar(Mensaje::nuevo(id, 5).u32(n));
                    }
                }
                _ => return Err(metodo),
            },
            Que::Ficha(usada) => {
                let usada = *usada;
                match op {
                    0..=2 => {}
                    3 => {
                        if usada {
                            return Err(Fallo { objeto: id, codigo: 0, texto: "la ficha ya se usó" });
                        }
                        if let Some((_, Que::Ficha(u))) = c.objetos.get_mut(&id) {
                            *u = true;
                        }
                        let ficha = self.ficha();
                        c.enviar(Mensaje::nuevo(id, 0).texto(&ficha));
                    }
                    4 => c.borrar(id),
                    _ => return Err(metodo),
                }
            }
            Que::Respuesta => return Err(metodo),
            &Que::Xwayland(s) => match op {
                0 => {
                    let (baja, alta) = (a.u32()?, a.u32()?);
                    if let Some(sup) = c.superficies.get_mut(&s) {
                        sup.papel = Papel::Xwayland { serie: u64::from(baja) | u64::from(alta) << 32 };
                    }
                }
                1 => c.borrar(id),
                _ => return Err(metodo),
            },
        }
        Ok(())
    }

    /// Lo que se le cuenta a quien acaba de tomar un global.
    fn presentar_global(&mut self, c: &mut Cliente, id: u32, version: u32, g: Global) {
        match g {
            Global::Shm => superficie::FORMATOS.iter().for_each(|f| c.enviar(Mensaje::nuevo(id, 0).u32(*f))),
            Global::Asiento => {
                // Puntero y teclado.
                c.enviar(Mensaje::nuevo(id, 0).u32(3));
                if version >= 2 {
                    c.enviar(Mensaje::nuevo(id, 1).texto("seat0"));
                }
            }
            Global::Salida => {
                let m = self.monitor;
                let (ancho, alto) = (m.ancho.min(65_535) as i32, m.alto.min(65_535) as i32);
                // Sin medidas físicas conocidas: las de 96 puntos por pulgada.
                c.enviar(
                    Mensaje::nuevo(id, 0).i32(0).i32(0).i32(ancho * 254 / 960).i32(alto * 254 / 960).i32(0).texto("Nuvarok").texto("monitor").i32(0),
                );
                c.enviar(Mensaje::nuevo(id, 1).u32(3).i32(ancho).i32(alto).i32(m.refresco_mhz as i32));
                if version >= 2 {
                    c.enviar(Mensaje::nuevo(id, 3).i32(1));
                }
                if version >= 4 {
                    c.enviar(Mensaje::nuevo(id, 4).texto("Nuvarok-1"));
                    c.enviar(Mensaje::nuevo(id, 5).texto("Monitor de Nuvarok"));
                }
                if version >= 2 {
                    c.enviar(Mensaje::nuevo(id, 2));
                }
            }
            Global::Presentacion => {
                // `CLOCK_MONOTONIC`.
                c.enviar(Mensaje::nuevo(id, 0).u32(1));
            }
            _ => {}
        }
    }

    fn de_global(&mut self, c: &mut Cliente, id: u32, version: u32, g: Global, op: u16, a: &mut Args<'_>) -> Result<(), Fallo> {
        let metodo = Fallo { objeto: id, codigo: error::METODO, texto: "el objeto no tiene esa operación" };
        let sin_superficie = Fallo { objeto: id, codigo: error::OBJETO, texto: "la superficie no existe" };
        match g {
            Global::Compositor => {
                let nuevo = a.u32()?;
                match op {
                    0 => {
                        if c.superficies.len() >= 4096 {
                            return Err(Fallo { objeto: 1, codigo: error::MEMORIA, texto: "demasiadas superficies" });
                        }
                        c.nuevo(nuevo, version, Que::Superficie)?;
                        c.superficies.insert(nuevo, Superficie::default());
                    }
                    1 => c.nuevo(nuevo, version, Que::Region(Region::default()))?,
                    _ => return Err(metodo),
                }
            }
            Global::Subcompositor => match op {
                0 => c.borrar(id),
                1 => {
                    let (nuevo, s, madre) = (a.u32()?, a.u32()?, a.u32()?);
                    let libre = c.superficies.get(&s).is_some_and(|x| matches!(x.papel, Papel::Ninguno) && x.xdg.is_none());
                    // Ni ella misma ni una descendiente suya puede ser la madre.
                    let (mut arriba, mut ciclo) = (madre, false);
                    for _ in 0..32 {
                        ciclo |= arriba == s;
                        match c.superficies.get(&arriba).map(|x| &x.papel) {
                            Some(Papel::Sub(sub)) => arriba = sub.madre,
                            _ => break,
                        }
                    }
                    if !libre || ciclo || !c.superficies.contains_key(&madre) {
                        return Err(Fallo { objeto: id, codigo: 0, texto: "esa superficie no puede ser una subsuperficie ahí" });
                    }
                    c.nuevo(nuevo, version, Que::Subsuperficie(s))?;
                    if let Some(x) = c.superficies.get_mut(&s) {
                        x.papel = Papel::Sub(Sub { madre, x: 0, y: 0, posicion: None, sincrona: true, guardado: None });
                    }
                    if let Some(x) = c.superficies.get_mut(&madre) {
                        x.orden.push(s);
                    }
                }
                _ => return Err(metodo),
            },
            Global::Shm => match op {
                0 => {
                    let (nuevo, tamano) = (a.u32()?, a.i32()?);
                    let mala = Fallo { objeto: id, codigo: 2, texto: "el descriptor no se puede mapear" };
                    let abierto = c.descriptores.pop_front().ok_or(mala)?;
                    let h = c.hilo().ok_or(mala)?;
                    if tamano <= 0 {
                        return Err(Fallo { objeto: id, codigo: 1, texto: "tamaño imposible" });
                    }
                    let Ok(Mapeable::Memoria { memoria, .. }) = abierto.archivo.mapear(&h, false) else { return Err(mala) };
                    let almacen = Almacen { memoria, tamano: (tamano as u64).into() };
                    c.nuevo(nuevo, version, Que::Almacen(Arc::new(almacen)))?;
                }
                1 => c.borrar(id),
                _ => return Err(metodo),
            },
            Global::Asiento => match op {
                0 => {
                    let nuevo = a.u32()?;
                    c.nuevo(nuevo, version, Que::Puntero)?;
                }
                1 => {
                    let nuevo = a.u32()?;
                    c.nuevo(nuevo, version, Que::Teclado)?;
                    self.presentar_teclado(c, nuevo, version);
                }
                2 => {
                    let nuevo = a.u32()?;
                    c.nuevo(nuevo, version, Que::Toque)?;
                }
                3 => c.borrar(id),
                _ => return Err(metodo),
            },
            Global::Salida => match op {
                0 => c.borrar(id),
                _ => return Err(metodo),
            },
            Global::Datos => self.de_gestor_datos(c, version, id, op, a)?,
            Global::Primaria => self.de_gestor_primaria(c, version, id, op, a)?,
            Global::WmBase => match op {
                0 => c.borrar(id),
                1 => {
                    let nuevo = a.u32()?;
                    c.nuevo(nuevo, version, Que::Posicionador(Posicionador::default()))?;
                }
                2 => {
                    let (nuevo, s) = (a.u32()?, a.u32()?);
                    self.nueva_superficie_xdg(c, id, nuevo, version, s)?;
                }
                // `pong`: no se manda `ping`.
                3 => {}
                _ => return Err(metodo),
            },
            Global::Decoracion => match op {
                0 => c.borrar(id),
                1 => {
                    let (nuevo, toplevel) = (a.u32()?, a.u32()?);
                    self.nueva_decoracion(c, id, nuevo, version, toplevel)?;
                }
                _ => return Err(metodo),
            },
            Global::Viewporter | Global::Escala => match op {
                0 => c.borrar(id),
                1 => {
                    let (nuevo, s) = (a.u32()?, a.u32()?);
                    if !c.superficies.contains_key(&s) {
                        return Err(sin_superficie);
                    }
                    if g == Global::Viewporter {
                        c.nuevo(nuevo, version, Que::Viewport(s))?;
                    } else {
                        c.nuevo(nuevo, version, Que::Escala)?;
                        // El escritorio no escala: 120/120.
                        c.enviar(Mensaje::nuevo(nuevo, 0).u32(120));
                    }
                }
                _ => return Err(metodo),
            },
            Global::SalidasXdg => match op {
                0 => c.borrar(id),
                1 => {
                    let (nuevo, salida) = (a.u32()?, a.u32()?);
                    c.nuevo(nuevo, version, Que::SalidaXdg)?;
                    let m = self.monitor;
                    c.enviar(Mensaje::nuevo(nuevo, 0).i32(0).i32(0));
                    c.enviar(Mensaje::nuevo(nuevo, 1).i32(m.ancho as i32).i32(m.alto as i32));
                    if version >= 2 {
                        c.enviar(Mensaje::nuevo(nuevo, 3).texto("Nuvarok-1"));
                        c.enviar(Mensaje::nuevo(nuevo, 4).texto("Monitor de Nuvarok"));
                    }
                    if version < 3 {
                        c.enviar(Mensaje::nuevo(nuevo, 2));
                    } else if c.version(salida) >= 2 {
                        c.enviar(Mensaje::nuevo(salida, 2));
                    }
                }
                _ => return Err(metodo),
            },
            Global::FormasDeCursor => match op {
                0 => c.borrar(id),
                1 | 2 => {
                    let nuevo = a.u32()?;
                    c.nuevo(nuevo, version, Que::FormaDeCursor)?;
                }
                _ => return Err(metodo),
            },
            Global::Relativo => match op {
                0 => c.borrar(id),
                1 => {
                    let nuevo = a.u32()?;
                    c.nuevo(nuevo, version, Que::Relativo)?;
                    self.pedir_relativo(c);
                }
                _ => return Err(metodo),
            },
            Global::Restricciones => match op {
                0 => c.borrar(id),
                1 | 2 => {
                    let (nuevo, s, _puntero, _region, vida) = (a.u32()?, a.u32()?, a.u32()?, a.u32()?, a.u32()?);
                    if !c.superficies.contains_key(&s) {
                        return Err(sin_superficie);
                    }
                    self.nueva_restriccion(c, nuevo, version, s, op == 1, vida == 1)?;
                }
                _ => return Err(metodo),
            },
            Global::Texto => match op {
                0 => c.borrar(id),
                1 => {
                    let nuevo = a.u32()?;
                    c.nuevo(nuevo, version, Que::Texto(CampoDeTexto::default()))?;
                }
                _ => return Err(metodo),
            },
            Global::Activacion => match op {
                0 => c.borrar(id),
                1 => {
                    let nuevo = a.u32()?;
                    c.nuevo(nuevo, version, Que::Ficha(false))?;
                }
                2 => {
                    let (ficha, s) = (a.texto()?, a.u32()?);
                    self.activar(c, &ficha, s);
                }
                _ => return Err(metodo),
            },
            // El escritorio no apaga la pantalla por inactividad: no hay qué
            // inhibir.
            Global::Inhibicion => match op {
                0 => c.borrar(id),
                1 => {
                    let nuevo = a.u32()?;
                    c.nuevo(nuevo, version, Que::Inhibidor)?;
                }
                _ => return Err(metodo),
            },
            Global::Presentacion => match op {
                0 => c.borrar(id),
                1 => {
                    let (s, nuevo) = (a.u32()?, a.u32()?);
                    c.nuevo(nuevo, version, Que::Respuesta)?;
                    let sup = c.superficies.get_mut(&s).ok_or(sin_superficie)?;
                    sup.pendiente.presentaciones.push(nuevo);
                }
                _ => return Err(metodo),
            },
            Global::PixelUnico => match op {
                0 => c.borrar(id),
                1 => {
                    let nuevo = a.u32()?;
                    let (r, v, az, al) = (a.u32()?, a.u32()?, a.u32()?, a.u32()?);
                    let color = (al >> 24) << 24 | (r >> 24) << 16 | (v >> 24) << 8 | az >> 24;
                    c.nuevo(nuevo, version, Que::Bufer(Arc::new(Bufer::Color(color))))?;
                }
                _ => return Err(metodo),
            },
            Global::Xwayland => match op {
                0 => c.borrar(id),
                1 => {
                    let (nuevo, s) = (a.u32()?, a.u32()?);
                    let sup = c.superficies.get_mut(&s).ok_or(sin_superficie)?;
                    if !matches!(sup.papel, Papel::Ninguno) || sup.xdg.is_some() {
                        return Err(Fallo { objeto: id, codigo: 0, texto: "la superficie ya tiene otro papel" });
                    }
                    sup.papel = Papel::Xwayland { serie: 0 };
                    c.nuevo(nuevo, version, Que::Xwayland(s))?;
                }
                _ => return Err(metodo),
            },
        }
        Ok(())
    }

    fn de_superficie(&mut self, c: &mut Cliente, id: u32, version: u32, op: u16, a: &mut Args<'_>) -> Result<(), Fallo> {
        let sin = Fallo { objeto: id, codigo: error::INTERNO, texto: "la superficie no existe" };
        if op == 0 {
            self.destruir_superficie(c, id);
            return Ok(());
        }
        match op {
            1 => {
                let (b, x, y) = (a.u32()?, a.medida()?, a.medida()?);
                if version >= 5 && (x, y) != (0, 0) {
                    return Err(Fallo { objeto: id, codigo: 3, texto: "attach con desplazamiento" });
                }
                let bufer = match b {
                    0 => None,
                    _ => match c.objetos.get(&b) {
                        Some((_, Que::Bufer(x))) => Some((b, x.clone())),
                        _ => return Err(Fallo { objeto: id, codigo: error::OBJETO, texto: "eso no es un wl_buffer" }),
                    },
                };
                c.superficies.get_mut(&id).ok_or(sin)?.pendiente.bufer = Some(bufer);
            }
            2 | 9 => {
                let caja = Caja::nueva(a.medida()?, a.medida()?, a.medida()?, a.medida()?);
                let p = &mut c.superficies.get_mut(&id).ok_or(sin)?.pendiente;
                if op == 2 {
                    p.dano = p.dano.unir(&caja);
                } else {
                    p.dano_bufer = p.dano_bufer.unir(&caja);
                }
            }
            3 => {
                let nuevo = a.u32()?;
                c.nuevo(nuevo, 1, Que::Retorno)?;
                let p = &mut c.superficies.get_mut(&id).ok_or(sin)?.pendiente;
                if p.marcos.len() >= 1024 {
                    return Err(Fallo { objeto: id, codigo: error::MEMORIA, texto: "demasiados frame sin commit" });
                }
                p.marcos.push(nuevo);
            }
            4 => {
                // La región opaca solo ahorra trabajo: se comprueba y se deja.
                a.u32()?;
            }
            5 => {
                let r = a.u32()?;
                let region = match r {
                    0 => None,
                    _ => match c.objetos.get(&r) {
                        Some((_, Que::Region(x))) => Some(x.clone()),
                        _ => return Err(Fallo { objeto: id, codigo: error::OBJETO, texto: "eso no es una wl_region" }),
                    },
                };
                c.superficies.get_mut(&id).ok_or(sin)?.pendiente.entrada = Some(region);
            }
            6 => self.confirmar(c, id)?,
            7 => {
                let t = a.i32()?;
                if !(0..=7).contains(&t) {
                    return Err(Fallo { objeto: id, codigo: 1, texto: "transformación que no existe" });
                }
                c.superficies.get_mut(&id).ok_or(sin)?.pendiente.transformacion = Some(t as u32);
            }
            8 => {
                let e = a.i32()?;
                if !(1..=16).contains(&e) {
                    return Err(Fallo { objeto: id, codigo: 0, texto: "escala imposible" });
                }
                c.superficies.get_mut(&id).ok_or(sin)?.pendiente.escala = Some(e);
            }
            10 => {
                // Solo mueve el punto de un cursor.
                let (x, y) = (a.medida()?, a.medida()?);
                if let Some(Papel::Cursor { punta }) = c.superficies.get_mut(&id).map(|s| &mut s.papel) {
                    *punta = (punta.0.saturating_sub(x), punta.1.saturating_sub(y));
                }
            }
            _ => return Err(Fallo { objeto: id, codigo: error::METODO, texto: "el objeto no tiene esa operación" }),
        }
        Ok(())
    }

    fn destruir_superficie(&mut self, c: &mut Cliente, id: u32) {
        if let Some(i) = self.ventanas.iter().position(|v| v.cliente == c.id && v.superficie == id) {
            self.cerrar_ventana(i);
        }
        let (raiz, _, _) = superficie::raiz_de(&c.superficies, id);
        self.ensuciar(c.id, raiz, None);
        c.superficies.remove(&id);
        for s in c.superficies.values_mut() {
            s.orden.retain(|h| *h != id);
        }
        c.toplevels.remove(&id);
        c.popups.remove(&id);
        self.cuadros.retain(|x| x.cliente != c.id || x.superficie != id);
        self.olvidar_superficie(c.id, id);
        c.borrar(id);
    }

    fn de_subsuperficie(&mut self, c: &mut Cliente, id: u32, s: u32, op: u16, a: &mut Args<'_>) -> Result<(), Fallo> {
        let madre = c.superficies.get(&s).and_then(|x| match &x.papel {
            Papel::Sub(sub) => Some(sub.madre),
            _ => None,
        });
        if op == 0 {
            if let Some(m) = madre.and_then(|m| c.superficies.get_mut(&m)) {
                m.orden.retain(|h| *h != s);
            }
            if let Some(x) = c.superficies.get_mut(&s)
                && matches!(x.papel, Papel::Sub(_))
            {
                x.papel = Papel::Ninguno;
            }
            if let Some(m) = madre {
                let (raiz, _, _) = superficie::raiz_de(&c.superficies, m);
                self.ensuciar(c.id, raiz, None);
            }
            c.borrar(id);
            return Ok(());
        }
        let Some(madre) = madre else { return Ok(()) };
        match op {
            1 => {
                let p = (a.medida()?, a.medida()?);
                if let Some(Papel::Sub(sub)) = c.superficies.get_mut(&s).map(|x| &mut x.papel) {
                    sub.posicion = Some(p);
                }
            }
            2 | 3 => {
                let otra = a.u32()?;
                let referencia = if otra == madre { 0 } else { otra };
                let Some(m) = c.superficies.get_mut(&madre) else { return Ok(()) };
                m.orden.retain(|h| *h != s);
                let i = m.orden.iter().position(|h| *h == referencia).ok_or(Fallo {
                    objeto: id,
                    codigo: 0,
                    texto: "la referencia no es hermana ni madre",
                })?;
                m.orden.insert(if op == 2 { i + 1 } else { i }, s);
            }
            4 | 5 => {
                if let Some(Papel::Sub(sub)) = c.superficies.get_mut(&s).map(|x| &mut x.papel) {
                    sub.sincrona = op == 4;
                    if op == 5
                        && let Some(p) = sub.guardado.take()
                    {
                        self.aplicar(c, s, *p, 0)?;
                    }
                }
            }
            _ => return Err(Fallo { objeto: id, codigo: error::METODO, texto: "el objeto no tiene esa operación" }),
        }
        Ok(())
    }

    /// `wl_surface.commit`.
    fn confirmar(&mut self, c: &mut Cliente, id: u32) -> Result<(), Fallo> {
        // Sincronizada si ella o alguna de sus madres lo está.
        let (mut s, mut sincrona) = (id, false);
        for _ in 0..32 {
            match c.superficies.get(&s).map(|x| &x.papel) {
                Some(Papel::Sub(sub)) => {
                    sincrona |= sub.sincrona;
                    s = sub.madre;
                }
                _ => break,
            }
        }
        let Some(sup) = c.superficies.get_mut(&id) else { return Ok(()) };
        let pendiente = core::mem::take(&mut sup.pendiente);
        if sincrona && let Papel::Sub(sub) = &mut sup.papel {
            let soltado = sub.guardado.get_or_insert_default().absorber(pendiente);
            if let Some(b) = soltado.filter(|b| c.objetos.contains_key(b)) {
                c.enviar(Mensaje::nuevo(b, 0));
            }
            return Ok(());
        }
        self.aplicar(c, id, pendiente, 0)?;
        match c.superficies.get(&id).map(|x| &x.papel) {
            Some(Papel::Toplevel) => self.confirmar_toplevel(c, id),
            Some(Papel::Popup) => self.confirmar_popup(c, id),
            Some(Papel::Cursor { .. }) => self.confirmar_cursor(c, id),
            _ => {}
        }
        Ok(())
    }

    fn aplicar(&mut self, c: &mut Cliente, id: u32, mut p: Pendiente, nivel: u32) -> Result<(), Fallo> {
        let marcos = core::mem::take(&mut p.marcos);
        let presentaciones = core::mem::take(&mut p.presentaciones);
        let libres = superficie::PIXELES_POR_CLIENTE.saturating_sub(superficie::guardados(&c.superficies));
        let Some(sup) = c.superficies.get_mut(&id) else { return Ok(()) };
        let (zona, soltar, otra_medida) = sup.aplicar(&mut p, libres).map_err(|()| Fallo {
            objeto: id,
            codigo: error::MEMORIA,
            texto: "no se pudo leer el búfer o no hay memoria para él",
        })?;
        let con_contenido = sup.con_contenido();
        let entro = con_contenido && !sup.en_salida;
        sup.en_salida |= entro;
        if let Some(b) = soltar.filter(|b| c.objetos.contains_key(b)) {
            c.enviar(Mensaje::nuevo(b, 0));
        }
        if entro {
            let version = c.version(id);
            for (salida, _) in c.los_que(|q| matches!(q, Que::Global(Global::Salida))) {
                c.enviar(Mensaje::nuevo(id, 0).u32(salida));
            }
            if version >= 6 {
                c.enviar(Mensaje::nuevo(id, 2).i32(1));
                c.enviar(Mensaje::nuevo(id, 3).u32(0));
            }
        }
        let turno = self.proximo_refresco();
        for objeto in marcos {
            self.cuadros.push(Cuadro { cliente: c.id, superficie: id, objeto, presentacion: false, turno });
        }
        for objeto in presentaciones {
            self.cuadros.push(Cuadro { cliente: c.id, superficie: id, objeto, presentacion: true, turno });
        }
        // Lo que sus hijas esperaban de este `commit`.
        let hijas: Vec<u32> = c.superficies.get(&id).map(|s| s.orden.iter().copied().filter(|h| *h != 0).collect()).unwrap_or_default();
        let mut movidas = false;
        for h in hijas {
            let guardado = match c.superficies.get_mut(&h).map(|s| &mut s.papel) {
                Some(Papel::Sub(sub)) => {
                    if let Some((x, y)) = sub.posicion.take() {
                        movidas |= (x, y) != (sub.x, sub.y);
                        (sub.x, sub.y) = (x, y);
                    }
                    sub.guardado.take()
                }
                _ => None,
            };
            if let Some(g) = guardado
                && nivel < 16
            {
                self.aplicar(c, h, *g, nivel + 1)?;
            }
        }
        let (raiz, x, y) = superficie::raiz_de(&c.superficies, id);
        if otra_medida || movidas {
            self.ensuciar(c.id, raiz, None);
        } else if !zona.vacia() {
            self.ensuciar(c.id, raiz, Some(zona.mover(x, y)));
        }
        Ok(())
    }

    /// Avisa que ya se puede dibujar el cuadro siguiente.
    fn dar_cuadros(&mut self) {
        let proximo = self.proximo_refresco();
        let periodo = self.periodo().como_ns() as u64;
        let mut siguen = Vec::new();
        for mut x in core::mem::take(&mut self.cuadros) {
            if !x.turno.vencido() {
                siguen.push(x);
                continue;
            }
            let hora = x.turno.como_ns().max(0) as u64;
            // Lo de una ventana minimizada espera a que vuelva a verse.
            let minimizada = self.clientes.get(&x.cliente).is_some_and(|c| {
                let raiz = superficie::raiz_de(&c.superficies, x.superficie).0;
                self.ventanas.iter().any(|v| v.cliente == x.cliente && v.superficie == raiz && v.minimizada())
            });
            if minimizada && !x.presentacion {
                x.turno = proximo;
                siguen.push(x);
                continue;
            }
            let Some(c) = self.clientes.get_mut(&x.cliente) else { continue };
            if !c.objetos.contains_key(&x.objeto) {
                continue;
            }
            if !x.presentacion {
                c.enviar(Mensaje::nuevo(x.objeto, 0).u32((hora / 1_000_000) as u32));
            } else if minimizada {
                c.enviar(Mensaje::nuevo(x.objeto, 2));
            } else {
                let segundos = hora / 1_000_000_000;
                c.enviar(
                    Mensaje::nuevo(x.objeto, 1)
                        .u32((segundos >> 32) as u32)
                        .u32(segundos as u32)
                        .u32((hora % 1_000_000_000) as u32)
                        .u32(periodo.min(u64::from(u32::MAX)) as u32)
                        .u32(0)
                        .u32(0)
                        .u32(0),
                );
            }
            c.borrar(x.objeto);
            c.vaciar();
        }
        self.cuadros = siguen;
    }
}
