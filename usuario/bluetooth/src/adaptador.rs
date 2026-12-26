//! El chip: se busca entre los aparatos, se arranca su módulo, y se vuelve a
//! tomar si se retira o se cuelga. Se maneja un adaptador.

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use administrador::{Cliente as ClienteAdmin, EntradaAparato, EventoAparato, RESINCRONIZADO, Suscripcion, leer};
use biblioteca as nv;
use controlador::avisos::POR_APARATO;
use controlador::cargador::{Cargado, Modulos, Pedido, arrancar_aparte};
use controlador::catalogo::Cliente as Catalogo;
use controlador::familias::bluetooth::Bluetooth;
use controlador::modulo::Familia;
use controlador::{AparatoModulo, Avisos, Candidato, Fallo};
use nv::interfaz::{modo_espera, senales};
use nv::sinc::Mutex;
use nv::tiempo::monotonico;
use nv::{Canal, Error, Manija, Puerto, eprintln};

pub const CLAVE_LISTO: u64 = 1 << 16;
pub const CLAVE_RETIRO: u64 = 2 << 16;
pub const CLAVE_APARATOS: u64 = 10 << 16;
/// Los avisos del módulo; cada toma del aparato usa su propia tanda para no
/// confundir avisos atrasados.
pub const BASE_CONTROLADOR: u64 = 1 << 40;

const SEGUNDO: i64 = 1_000_000_000;
const ESPERA_REINTENTO: i64 = 2 * SEGUNDO;
/// Reintentos seguidos antes de dejarlo hasta que el aparato vuelva.
const MAX_INTENTOS: u32 = 5;

static MODULOS: Modulos = Modulos::nuevos();

type Listos = Arc<Mutex<Vec<(u64, Result<Cargado<Bluetooth>, Fallo>)>>>;

pub struct Adaptador {
    administrador: Option<ClienteAdmin>,
    aparatos: Option<Suscripcion>,
    catalogo: Option<Arc<Catalogo>>,
    listos: Listos,
    elegido: Option<(String, Candidato)>,
    pub control: Option<Cargado<Bluetooth>>,
    vigia: Option<Manija>,
    pub tanda: u64,
    arrancando: bool,
    reintento: Option<i64>,
    intentos: u32,
    /// El usuario lo quiere encendido.
    encendido: bool,
    /// Por qué no hay chip.
    pub problema: String,
}

/// El aparato como lo recibe el módulo, y una manija para vigilar su retiro.
/// Aquí, y solo aquí, se arma según el bus.
fn tomar_aparato(a: &ClienteAdmin, nombre: &str) -> Result<(AparatoModulo, Option<Manija>), Fallo> {
    let aparato = a.obtener(nombre).map_err(|e| Fallo::sistema("el administrador no entregó el aparato", e))?;
    let vigia = aparato.duplicar_igual().map_err(|e| Fallo::sistema("ManijaDuplicar del aparato", e))?;
    Ok((AparatoModulo::Pci(aparato), Some(vigia)))
}

/// Un chip PCI no se toca si comparte grupo de aislamiento con almacenamiento,
/// pantalla o USB de otro dueño: un DMA suyo podría alcanzarlos.
fn grupo_seguro(lista: &[EntradaAparato], e: &EntradaAparato) -> Result<(), String> {
    let otro = lista.iter().find(|o| {
        e.grupo != 0 && o.direccion != e.direccion && o.grupo == e.grupo && matches!(o.clase, 0x01 | 0x03 | 0x0c)
    });
    match otro {
        Some(o) => Err(format!("no se toca: comparte el grupo de aislamiento {} con «{}»", e.grupo, o.nombre())),
        None => Ok(()),
    }
}

impl Adaptador {
    pub fn nuevo(administrador: Option<Canal>, catalogo: Option<Arc<Catalogo>>) -> Adaptador {
        Adaptador {
            administrador: administrador.map(ClienteAdmin::nuevo),
            aparatos: None,
            catalogo,
            listos: Listos::default(),
            elegido: None,
            control: None,
            vigia: None,
            tanda: 0,
            arrancando: false,
            reintento: None,
            intentos: 0,
            encendido: true,
            problema: String::from("no hay adaptador Bluetooth"),
        }
    }

    fn decir(&mut self, texto: String) {
        eprintln!("bluetooth: {texto}");
        self.problema = texto;
    }

    /// Se suscribe a los aparatos que aparecen y toma el que ya haya.
    pub fn empezar(&mut self, puerto: &Puerto) {
        let Some(a) = &self.administrador else { return };
        let suscrito = a.suscribir().and_then(|s| {
            puerto.observar(s.canal(), CLAVE_APARATOS, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL)?;
            Ok(s)
        });
        match suscrito {
            Ok(s) => self.aparatos = Some(s),
            Err(e) => self.decir(format!("no se verán adaptadores que aparezcan: {} ({:?})", e.nombre(), e)),
        }
        self.buscar(puerto);
    }

    /// Busca en la lista el primer aparato con módulo de esta familia.
    fn buscar(&mut self, puerto: &Puerto) {
        if self.elegido.is_some() {
            return;
        }
        let (Some(a), Some(catalogo)) = (&self.administrador, &self.catalogo) else { return };
        let lista = match a.listar() {
            Ok((l, _)) => l,
            Err(e) => return self.decir(format!("no hay lista de aparatos: {} ({:?})", e.nombre(), e)),
        };
        let mut hallado = None;
        let mut fallo = None;
        for e in lista.iter().filter(|e| !e.desconocido() && !e.retirado()) {
            match catalogo.candidatos(&e.identidad()) {
                Ok(c) => {
                    if let Some(c) = c.into_iter().find(|c| c.familia == Bluetooth::NOMBRE) {
                        match grupo_seguro(&lista, e) {
                            Ok(()) => {
                                hallado = Some((String::from(e.nombre()), c));
                                break;
                            }
                            Err(t) => fallo = Some(format!("«{}»: {t}", e.nombre())),
                        }
                    }
                }
                Err(f) => {
                    // Sin contestación se pregunta otra vez más tarde.
                    self.reintento = Some(monotonico().saturating_add(5 * SEGUNDO));
                    fallo = Some(format!("el catálogo no contesta: {f}"));
                    break;
                }
            }
        }
        if let Some(t) = fallo {
            self.decir(t);
        }
        if hallado.is_some() {
            self.elegido = hallado;
            self.intentos = 0;
            self.tomar(puerto);
        }
    }

    /// Pide el aparato y arranca su módulo en otro hilo.
    fn tomar(&mut self, puerto: &Puerto) {
        if self.arrancando || self.control.is_some() || !self.encendido {
            return;
        }
        let (Some((nombre, candidato)), Some(a), Some(catalogo)) =
            (self.elegido.clone(), &self.administrador, self.catalogo.clone())
        else {
            return;
        };
        self.tanda = self.tanda.wrapping_add(1) & 0xffff;
        let tanda = self.tanda;
        let pedido = (|| {
            let (lista, _) = a.listar().map_err(|e| Fallo::sistema("la lista de aparatos", e))?;
            let entrada = lista.iter().find(|e| e.nombre() == nombre).ok_or_else(|| Fallo::ausente(&nombre))?;
            let identidad = entrada.identidad();
            let (aparato, vigia) = tomar_aparato(a, &nombre)?;
            let avisos = Avisos::nuevos(puerto, BASE_CONTROLADOR + tanda * u64::from(POR_APARATO))?;
            let listo = Avisos::nuevos(puerto, CLAVE_LISTO)?;
            let pedido = Pedido { nombre: String::from("bluetooth"), candidato, identidad, aparato, avisos };
            let listos = Arc::clone(&self.listos);
            arrancar_aparte::<Bluetooth>(catalogo, &MODULOS, pedido, move |r| {
                listos.tomar().push((tanda, r));
                if let Err(f) = listo.avisar(0, [0; 4]) {
                    eprintln!("bluetooth: no se pudo avisar que arrancó el controlador: {f}");
                }
            })?;
            Ok::<_, Fallo>(vigia)
        })();
        match pedido {
            Ok(vigia) => {
                self.vigia = vigia;
                self.arrancando = true;
                self.problema = format!("arrancando «{nombre}»");
            }
            Err(f) => self.fallido(format!("«{nombre}»: {f}")),
        }
    }

    /// No arrancó: se reintenta unas veces.
    fn fallido(&mut self, texto: String) {
        self.decir(texto);
        self.intentos = self.intentos.saturating_add(1);
        self.reintento = (self.intentos < MAX_INTENTOS).then(|| monotonico().saturating_add(ESPERA_REINTENTO));
    }

    /// El controlador que terminó de arrancar, si es de la toma vigente.
    pub fn atender_listos(&mut self, puerto: &Puerto) -> bool {
        let listos = core::mem::take(&mut *self.listos.tomar());
        let mut hay = false;
        for (tanda, r) in listos {
            if tanda != self.tanda {
                continue;
            }
            self.arrancando = false;
            match r {
                // Se apagó mientras arrancaba: soltarlo detiene el chip.
                Ok(_) if !self.encendido => {}
                Ok(c) => {
                    if let Some(v) = &self.vigia
                        && let Err(e) = puerto.observar(v, CLAVE_RETIRO, senales::RETIRADO, modo_espera::NIVEL)
                    {
                        eprintln!("bluetooth: no se vigila el retiro del aparato: {} ({:?})", e.nombre(), e);
                    }
                    self.control = Some(c);
                    self.problema.clear();
                    self.intentos = 0;
                    hay = true;
                }
                Err(f) => self.fallido(format!("el controlador no arrancó:\n{f}")),
            }
        }
        hay
    }

    /// Suelta el chip; `volver` lo pide otra vez en un rato.
    pub fn soltar(&mut self, puerto: &Puerto, volver: bool, motivo: &str) {
        let _ = puerto.cancelar_espera(CLAVE_RETIRO);
        self.control = None;
        self.vigia = None;
        self.problema = String::from(motivo);
        self.reintento = volver.then(|| monotonico().saturating_add(ESPERA_REINTENTO));
    }

    /// El aparato se retiró: se busca el que haya.
    pub fn retirado(&mut self, puerto: &Puerto) {
        self.soltar(puerto, true, "el adaptador se retiró");
        self.elegido = None;
        self.intentos = 0;
    }

    pub fn encendido(&self) -> bool {
        self.encendido
    }

    pub fn encender(&mut self, puerto: &Puerto, si: bool) {
        self.encendido = si;
        if si {
            self.intentos = 0;
            if self.elegido.is_some() { self.tomar(puerto) } else { self.buscar(puerto) }
        } else {
            self.soltar(puerto, false, "apagado");
        }
    }

    pub fn atender_aparatos(&mut self, puerto: &Puerto) {
        let mut cambio = false;
        loop {
            let Some(s) = &self.aparatos else { break };
            match s.canal().leer() {
                Ok(m) => {
                    if let Ok(e) = leer::<EventoAparato>(&m.datos)
                        && (e.evento == RESINCRONIZADO || !e.aparato.retirado())
                    {
                        cambio = true;
                    }
                }
                Err(Error::DebeEsperar) => break,
                Err(e) => {
                    let _ = puerto.cancelar_espera(CLAVE_APARATOS);
                    self.aparatos = None;
                    self.decir(format!("se perdieron los avisos de aparatos: {} ({:?})", e.nombre(), e));
                }
            }
        }
        if cambio && self.control.is_none() && !self.arrancando {
            self.intentos = 0;
            if self.elegido.is_some() { self.tomar(puerto) } else { self.buscar(puerto) }
        }
    }

    pub fn plazo(&self) -> Option<i64> {
        self.reintento
    }

    pub fn tic(&mut self, puerto: &Puerto, ahora: i64) {
        if self.reintento.is_some_and(|t| ahora >= t) {
            self.reintento = None;
            if self.elegido.is_some() { self.tomar(puerto) } else { self.buscar(puerto) }
        }
    }
}
