//! Del aparato en la lista del administrador al controlador en marcha: lo que
//! hace igual todo servicio de una familia.
//!
//! El servicio tiene un puerto y un `Gestor<F>` por familia. El gestor mira la
//! lista y sus avisos, le pregunta al catálogo, toma el aparato (del bus que
//! sea), carga su módulo en otro hilo, vigila que siga ahí y vuelve a intentar.
//! El controlador en marcha es del servicio, que lo usa por su trait.
//!
//! # Cómo se usa
//! 1. `Gestor::nuevo` y `descubrir`.
//! 2. A cada `Cambio`: a un `Nuevo`, `adoptar` con el nombre que le dé (o
//!    `descartar`); `Arrancado` trae el controlador; en `Soltar`, soltar el
//!    controlador y llamar a `soltado`, que empieza los reintentos.
//! 3. En el bucle, por cada paquete del puerto: `clave(p.clave)` dice si es del
//!    gestor. `Clave::Aviso` es para el controlador; `Clave::Propia` va a
//!    `atender`. El plazo de la espera es como mucho `proximo_plazo`, y tras
//!    cada vuelta se llama a `vencer`.
//! 4. Al dormir, `dormir`, `Comun::suspender` de los que estén en marcha y
//!    `dormidos`; al despertar, `despertar` y `Comun::reanudar`. El que falle, o
//!    diga `ausente`, se suelta como en `Soltar`.
//!
//! Los avisos usan las claves `base..base + ANCHO` del puerto.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use administrador::publicado::codigo_bus;
use administrador::{
    Cliente as Administrador, EntradaAparato, EventoAparato, Obtenido, PUBLICADO, RESINCRONIZADO, Suscripcion, leer,
};
use biblioteca as nv;
use nv::acpi::recursos::{Recurso as RecursoAcpi, recursos};
use nv::interfaz::{evento_aparato, modo_espera, senales};
use nv::sinc::Mutex;
use nv::tiempo::monotonico;
use nv::{Canal, Error, Manija, Puerto, eprintln};

use crate::avisos::{Avisos, POR_APARATO};
use crate::cargador::{Cargado, Modulos, Pedido, arrancar_aparte_con};
use crate::catalogo::Cliente as Catalogo;
use crate::fallo::{Causa, Con, Fallo};
use crate::familias::Comun;
use crate::modulo::{AparatoModulo, Familia};
use crate::reglas::Identidad;
use crate::remoto::{self, acpi::FuenteGpio};
use crate::Candidato;

/// Claves del puerto que usa un gestor, desde su base.
pub const ANCHO: u64 = 1 << 33;
/// Desde aquí, una por aparato: su retiro.
const RETIROS: u64 = 1 << 32;
/// Las del número 0, que no es de ningún aparato.
const LISTO: u32 = 0;
const APARATOS: u32 = 1;
/// Los identificadores no llegan aquí: sus claves no pisan las de los retiros.
const MAX_ID: u32 = 1 << 24;

const MS: i64 = 1_000_000;
/// Cada cuánto se vuelve a preguntar al catálogo cuando no contesta.
const REVISION_MS: i64 = 5_000;

/// Dice si una función del mismo grupo de aislamiento la maneja este mismo
/// proceso: entonces el dueño del grupo es uno solo y un DMA entre ellas no
/// cruza a un dueño distinto.
pub type VecinoPropio = Box<dyn Fn(&EntradaAparato) -> bool + Send>;

/// Cuándo se vuelve a intentar con un aparato que falló.
#[derive(Clone, Copy, Debug)]
pub struct Politica {
    /// La primera espera; cada fallo seguido la dobla, hasta `maxima_ms`.
    pub primera_ms: u32,
    pub maxima_ms: u32,
    /// Después de tantos se deja, hasta que el aparato vuelva a aparecer.
    pub intentos: u32,
    /// También si falla la primera vez que se toma, no solo tras un retiro.
    pub desde_el_inicio: bool,
}

impl Politica {
    /// De medio segundo a un minuto: unos diez minutos en total.
    pub const CRECIENTE: Politica = Politica { primera_ms: 500, maxima_ms: 60_000, intentos: 16, desde_el_inicio: true };

    fn espera(&self, intentos: u32) -> i64 {
        let ms = u64::from(self.primera_ms) << intentos.min(16);
        (ms.min(u64::from(self.maxima_ms.max(self.primera_ms))) as i64).saturating_mul(MS)
    }

    fn fija(&self) -> bool {
        self.maxima_ms <= self.primera_ms
    }
}

/// Lo que el servicio le da a su gestor.
pub struct Ajustes {
    /// El nombre del servicio, para lo que se escribe en la consola.
    pub servicio: &'static str,
    /// Qué son sus aparatos, para los textos: «Ethernet».
    pub que: &'static str,
    /// La primera de sus claves en el puerto.
    pub base: u64,
    pub politica: Politica,
    /// De dónde salen las líneas GPIO de los aparatos del ACPI.
    pub gpio: Arc<dyn FuenteGpio>,
    pub vecino_propio: Option<VecinoPropio>,
    /// Lo que el servicio hace con lo entregado antes de dárselo al módulo.
    pub entregar: Option<Entregar>,
}

/// Con qué sigue la entrega de un aparato.
pub enum Entrega {
    /// Como en cualquier servicio (`para_el_modulo`).
    Igual(Obtenido),
    /// El servicio ya armó lo que recibe el módulo.
    Modulo(AparatoModulo),
}

/// Corre en el hilo donde arranca el módulo, con el identificador del aparato: ahí
/// el servicio se queda con una copia de su manija o le agrega algo.
pub type Entregar = Arc<dyn Fn(u32, &EntradaAparato, Obtenido) -> Result<Entrega, Fallo> + Send + Sync>;

/// Los avisos con que arranca el controlador de cada aparato, por su identificador.
pub type FuenteAvisos = Arc<dyn Fn(u32) -> Result<Avisos, Fallo> + Send + Sync>;

/// Un aparato de la familia que apareció.
pub struct Nuevo {
    pub id: u32,
    pub entrada: EntradaAparato,
    pub identidad: Identidad,
    pub candidato: Candidato,
}

pub enum Cambio<F: Familia> {
    Nuevo(Box<Nuevo>),
    /// Terminó de arrancar. `notas`: lo que se hizo si el sistema durmió mientras.
    Arrancado { id: u32, controlador: Cargado<F>, notas: Vec<String> },
    /// El aparato en marcha se retiró: soltar su controlador y llamar a `soltado`.
    Soltar { id: u32 },
    /// Un aparato publicado que ya no existe: soltar su controlador, si está en
    /// marcha, y olvidarlo. El gestor ya lo olvidó; si vuelve, es otro `Nuevo`.
    Quitado { id: u32 },
    /// Algo que anotar en el diario del aparato, o en el del servicio. `escrita`: el
    /// gestor ya lo puso en la consola.
    Nota { id: Option<u32>, texto: String, escrita: bool },
}

/// De quién es una clave del puerto.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clave {
    /// El aviso `numero` del controlador de `id`.
    Aviso { id: u32, numero: u32 },
    /// Del gestor: `atender`.
    Propia,
    /// De otro.
    Ajena,
}

/// Otra manija de lo entregado, para ver cuándo se retira.
enum Vigia {
    Aparato(Manija),
    /// Lo que cuelga de un bus: el canal con quien lo maneja.
    Canal(Canal),
}

struct Gestionado {
    id: u32,
    /// Su nombre en el administrador.
    aparato: String,
    direccion: u32,
    /// Con qué nombre lo conoce el servicio.
    nombre: String,
    candidato: Candidato,
    /// `true` desde `adoptar`, si se puede tomar.
    adoptado: bool,
    vigia: Option<Vigia>,
    en_marcha: bool,
    /// Desde cuándo está en marcha.
    desde: i64,
    arrancando: bool,
    /// El sistema se durmió mientras arrancaba.
    durmio_arrancando: bool,
    reintentar: bool,
    proximo: i64,
    intentos: u32,
    /// El servicio lo soltó a pedido y no lo toma hasta que se lo devuelvan.
    cedido: bool,
}

type Listos<F> = Arc<Mutex<Vec<(u32, Result<Cargado<F>, Fallo>)>>>;

pub struct Gestor<F: Familia> {
    ajustes: Ajustes,
    puerto: Puerto,
    administrador: Option<Administrador>,
    catalogo: Option<Arc<Catalogo>>,
    modulos: &'static Modulos,
    suscripcion: Option<Suscripcion>,
    listos: Listos<F>,
    aparatos: Vec<Gestionado>,
    siguiente: u32,
    /// Cuándo volver a preguntarle al catálogo, si no contestó; 0 si contestó.
    proxima_revision: i64,
    durmiendo: bool,
    fuente: Option<FuenteAvisos>,
}

/// `true` si es un aparato del ACPI que cuelga de un bus: no se toma así, sino
/// como lo publique quien maneja el bus.
pub fn cuelga(administrador: &Administrador, e: &EntradaAparato) -> bool {
    if e.bus != codigo_bus::ACPI {
        return false;
    }
    e.en_bus()
        || administrador
            .plantilla(e)
            .is_ok_and(|p| recursos(&p).filter_map(Result::ok).any(|r| matches!(r, RecursoAcpi::Serie { .. })))
}

/// Mientras una función PCI comparta grupo de aislamiento con almacenamiento,
/// pantalla o USB que maneja otro dueño, un DMA suyo podría alcanzarlos sin pasar
/// por la IOMMU: no se toca. Lo que maneja este mismo proceso no cuenta: el
/// grupo tiene un solo dueño.
fn grupo_seguro(lista: &[EntradaAparato], e: &EntradaAparato, propio: Option<&VecinoPropio>) -> Result<(), String> {
    if !e.es_pci() || e.grupo == 0 {
        return Ok(());
    }
    for otro in lista {
        if otro.direccion != e.direccion
            && otro.grupo == e.grupo
            && matches!(otro.clase, 0x01 | 0x03 | 0x0c)
            && !propio.is_some_and(|p| p(otro))
        {
            return Err(format!(
                "no se toca: comparte el grupo de aislamiento {} con «{}» (clase {:02x}, {}); un DMA suyo podría alcanzarlo sin pasar por la IOMMU",
                e.grupo,
                otro.nombre(),
                otro.clase,
                otro.ruta()
            ));
        }
    }
    Ok(())
}

/// Lo entregado, como lo recibe el módulo. Con uno de un bus, habla con quien lo
/// maneja: puede esperar.
pub fn para_el_modulo(e: &EntradaAparato, identidad: &Identidad, que: Obtenido, gpio: Arc<dyn FuenteGpio>) -> Result<AparatoModulo, Fallo> {
    let canal = match que {
        Obtenido::Pci(a) => return Ok(AparatoModulo::Pci(a)),
        Obtenido::Acpi(a, testigo) => return Ok(AparatoModulo::Acpi(Box::new(remoto::acpi::Local::nuevo(a, Some(testigo), gpio)))),
        Obtenido::Remoto(c) => c,
    };
    Ok(match e.bus {
        codigo_bus::I2C => AparatoModulo::I2c(Box::new(remoto::i2c::Cliente::nuevo(canal, gpio)?)),
        codigo_bus::SPI => AparatoModulo::Spi(Box::new(remoto::spi::Cliente::nuevo(canal, gpio)?)),
        codigo_bus::SERIE => AparatoModulo::Serie(Box::new(remoto::serie::Cliente::nuevo(canal, gpio)?)),
        codigo_bus::SDIO => AparatoModulo::Sdio(Box::new(remoto::sdio::Cliente::nuevo(canal)?)),
        codigo_bus::USB => AparatoModulo::Usb(Box::new(remoto::usb::Cliente::nuevo(canal)?)),
        codigo_bus::VIRTIO => AparatoModulo::Virtio(Box::new(remoto::virtio::Cliente::nuevo(canal)?)),
        codigo_bus::VMBUS => AparatoModulo::Vmbus(Box::new(remoto::vmbus::Cliente::nuevo(canal)?)),
        // El módulo habla con el protocolo que ese bus tenga.
        codigo_bus::OTRO => {
            // `bus/aparato`.
            let bus = identidad.textos.first().and_then(|t| t.split('/').next()).map(String::from).unwrap_or_default();
            AparatoModulo::Otro { bus, conexion: Box::new(canal) }
        }
        // Cada bus que gane su cliente en `remoto` agrega aquí su línea.
        otro => return Err(Fallo::no_soportado(&format!("tomar un aparato del bus {} por un canal", otro))),
    })
}

impl<F: Familia + 'static> Gestor<F>
where
    F::Controlador: Comun,
{
    pub fn nuevo(
        ajustes: Ajustes,
        puerto: &Puerto,
        administrador: Option<Administrador>,
        catalogo: Option<Arc<Catalogo>>,
        modulos: &'static Modulos,
    ) -> Result<Gestor<F>, Error> {
        Ok(Gestor {
            ajustes,
            puerto: Puerto::desde_manija(puerto.duplicar_igual()?),
            administrador,
            catalogo,
            modulos,
            suscripcion: None,
            listos: Arc::new(Mutex::new(Vec::new())),
            aparatos: Vec::new(),
            siguiente: 1,
            proxima_revision: 0,
            durmiendo: false,
            fuente: None,
        })
    }

    /// Los controladores reciben los avisos que da `fuente`, para un servicio que
    /// atiende cada uno en su hilo: ninguno llega como `Clave::Aviso`. Va antes de
    /// `descubrir`.
    pub fn con_avisos(mut self, fuente: FuenteAvisos) -> Gestor<F> {
        self.fuente = Some(fuente);
        self
    }

    pub fn administrador(&self) -> Option<&Administrador> {
        self.administrador.as_ref()
    }

    fn avisos(&self, id: u32) -> Result<Avisos, Fallo> {
        Avisos::nuevos(&self.puerto, self.ajustes.base + u64::from(id) * u64::from(POR_APARATO))
    }

    fn clave_propia(&self, numero: u32) -> u64 {
        self.ajustes.base + u64::from(numero)
    }

    fn clave_retiro(&self, id: u32) -> u64 {
        self.ajustes.base + RETIROS + u64::from(id)
    }

    fn indice(&self, id: u32) -> Option<usize> {
        self.aparatos.iter().position(|a| a.id == id)
    }

    /// De quién es una clave. No cuesta nada: va en el camino de cada interrupción.
    pub fn clave(&self, clave: u64) -> Clave {
        let Some(n) = clave.checked_sub(self.ajustes.base).filter(|n| *n < ANCHO) else { return Clave::Ajena };
        let id = n / u64::from(POR_APARATO);
        if id == 0 || n >= RETIROS {
            return Clave::Propia;
        }
        Clave::Aviso { id: id as u32, numero: (n % u64::from(POR_APARATO)) as u32 }
    }

    /// Escribe en la consola y devuelve la nota.
    fn mostrar(&self, id: Option<u32>, texto: String) -> Cambio<F> {
        match id.and_then(|id| self.indice(id)) {
            Some(i) => eprintln!("{}: {}: {}", self.ajustes.servicio, self.aparatos[i].nombre, texto),
            None => eprintln!("{}: {}", self.ajustes.servicio, texto),
        }
        Cambio::Nota { id, texto, escrita: true }
    }

    // --- Descubrir ----------------------------------------------------------------------------

    /// Se suscribe a los avisos del administrador y mira su lista. Una sola vez.
    pub fn descubrir(&mut self) -> Vec<Cambio<F>> {
        let que = self.ajustes.que;
        let mut cambios = Vec::new();
        let falta = |de: &str| Cambio::Nota { id: None, texto: format!("el mensaje inicial no trajo la conexión con {}: sin {} de la máquina", de, que), escrita: false };
        let Some(a) = &self.administrador else {
            cambios.push(falta("el administrador de aparatos"));
            return cambios;
        };
        if self.catalogo.is_none() {
            cambios.push(falta("el catálogo de controladores"));
            return cambios;
        }
        // Primero la suscripción: lo que aparezca mientras se lee la lista llega como aviso.
        let suscrito = a.suscribir().and_then(|s| {
            self.puerto.observar(s.canal(), self.clave_propia(APARATOS), senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL)?;
            Ok(s)
        });
        match suscrito {
            Ok(s) => self.suscripcion = Some(s),
            Err(e) => {
                let texto = format!("no se pudo suscribir a los avisos de aparatos: {} ({:?}); no se verán los de {} que aparezcan", e.nombre(), e, que);
                cambios.push(self.mostrar(None, texto));
            }
        }
        self.revisar(&mut cambios);
        if self.proxima_revision == 0 && self.aparatos.is_empty() {
            let texto = format!("el catálogo de controladores no tiene ninguno de {} para los aparatos de la lista del administrador", que);
            cambios.push(Cambio::Nota { id: None, texto, escrita: false });
        }
        cambios
    }

    /// Un `Nuevo` por cada aparato de la lista al que el catálogo le da un módulo
    /// de esta familia y que todavía no se conoce.
    fn revisar(&mut self, cambios: &mut Vec<Cambio<F>>) {
        let (Some(administrador), Some(catalogo)) = (&self.administrador, self.catalogo.clone()) else { return };
        let lista = match administrador.listar() {
            Ok((l, _)) => l,
            Err(e) => {
                let texto = format!("no se pudo pedir la lista de aparatos al administrador: {} ({:?})", e.nombre(), e);
                cambios.push(self.mostrar(None, texto));
                return;
            }
        };
        let mut nuevos: Vec<Nuevo> = Vec::new();
        let mut sin_respuesta = None;
        for e in lista.iter().filter(|e| !e.desconocido()) {
            if self.aparatos.iter().any(|a| a.aparato == e.nombre()) {
                continue;
            }
            // Uno publicado puede haberse ido desde que se leyó la lista.
            let Ok(identidad) = administrador.identidad(e) else { continue };
            match catalogo.candidatos(&identidad) {
                Ok(c) => {
                    if let Some(candidato) = c.into_iter().next().filter(|c| c.familia == F::NOMBRE)
                        && !cuelga(administrador, e)
                    {
                        nuevos.push(Nuevo { id: 0, entrada: *e, identidad, candidato });
                    }
                }
                // Sin contestación no se sabe de ninguno: se vuelve a preguntar.
                Err(f) => {
                    sin_respuesta = Some(format!(
                        "no se sabe qué controlador le toca a «{}» ni a los que siguen: {}; se vuelve a preguntar cada 5 s",
                        e.nombre(),
                        f
                    ));
                    break;
                }
            }
        }
        for mut n in nuevos {
            if self.siguiente >= MAX_ID {
                cambios.push(self.mostrar(None, format!("«{}» queda sin controlador: no quedan identificadores", n.entrada.nombre())));
                break;
            }
            n.id = self.siguiente;
            self.siguiente += 1;
            self.aparatos.push(Gestionado {
                id: n.id,
                aparato: String::from(n.entrada.nombre()),
                direccion: n.entrada.direccion,
                nombre: String::from(n.entrada.nombre()),
                candidato: n.candidato.clone(),
                adoptado: false,
                vigia: None,
                en_marcha: false,
                desde: 0,
                arrancando: false,
                durmio_arrancando: false,
                reintentar: false,
                proximo: 0,
                intentos: 0,
                cedido: false,
            });
            cambios.push(Cambio::Nuevo(Box::new(n)));
        }
        match sin_respuesta {
            Some(texto) => {
                if self.proxima_revision == 0 {
                    cambios.push(self.mostrar(None, texto));
                }
                self.proxima_revision = monotonico().saturating_add(REVISION_MS * MS);
            }
            None => self.proxima_revision = 0,
        }
    }

    /// El servicio se queda con uno nuevo, con ese nombre: se toma y se arranca.
    /// Devuelve lo que anotar en su diario.
    pub fn adoptar(&mut self, nuevo: &Nuevo, nombre: &str) -> Vec<Cambio<F>> {
        let mut cambios = Vec::new();
        let Some(i) = self.indice(nuevo.id) else { return cambios };
        self.aparatos[i].nombre = String::from(nombre);
        let lista = match &self.administrador {
            Some(a) if nuevo.entrada.es_pci() && nuevo.entrada.grupo != 0 => a.listar().map(|(l, _)| l),
            _ => Ok(Vec::new()),
        };
        let seguro = match lista {
            Ok(l) => grupo_seguro(&l, &nuevo.entrada, self.ajustes.vecino_propio.as_ref()),
            Err(e) => Err(format!("no se toca: no se sabe con quién comparte su grupo de aislamiento: {} ({:?})", e.nombre(), e)),
        };
        match seguro {
            Ok(()) => {
                self.aparatos[i].adoptado = true;
                self.tomar(i, &mut cambios);
            }
            Err(motivo) => cambios.push(self.mostrar(Some(nuevo.id), motivo)),
        }
        cambios
    }

    /// El servicio no quiere uno: no se toma, y no vuelve a salir como nuevo.
    pub fn descartar(&mut self, id: u32) {
        if let Some(i) = self.indice(id) {
            self.aparatos[i].adoptado = false;
            self.aparatos[i].reintentar = false;
        }
    }

    /// El servicio, que ya soltó su controlador (`soltado`), deja de tomarlo
    /// hasta `recuperar`. `false` si no se puede: está arrancando o en marcha.
    pub fn ceder(&mut self, id: u32) -> bool {
        let Some(i) = self.indice(id) else { return false };
        let a = &mut self.aparatos[i];
        if a.arrancando || a.en_marcha || !(a.adoptado || a.cedido) {
            return false;
        }
        a.adoptado = false;
        a.reintentar = false;
        a.cedido = true;
        true
    }

    /// Vuelve a tomar enseguida los cedidos: el de `id`, o todos.
    pub fn recuperar(&mut self, id: Option<u32>) {
        let ahora = monotonico();
        for a in self.aparatos.iter_mut().filter(|a| a.cedido && id.is_none_or(|i| a.id == i)) {
            a.cedido = false;
            a.adoptado = true;
            a.reintentar = true;
            a.intentos = 0;
            a.proximo = ahora;
        }
    }

    // --- Tomar ----------------------------------------------------------------------------------

    /// Algo falló con un aparato que no está en marcha: cuándo se vuelve a intentar.
    fn fallo(&mut self, i: usize) {
        let p = self.ajustes.politica;
        let a = &mut self.aparatos[i];
        if p.desde_el_inicio {
            a.reintentar = true;
            a.proximo = monotonico().saturating_add(p.espera(a.intentos));
        }
    }

    /// Pide el aparato al administrador y arranca su controlador en otro hilo:
    /// el módulo o su firmware pueden estar en un disco que todavía no arranca.
    fn tomar(&mut self, i: usize, cambios: &mut Vec<Cambio<F>>) {
        let (Some(administrador), Some(catalogo)) = (&self.administrador, self.catalogo.clone()) else { return };
        let a = &self.aparatos[i];
        if a.arrancando || a.en_marcha || !a.adoptado {
            return;
        }
        let (id, aparato, primero) = (a.id, a.aparato.clone(), a.intentos == 0);
        let obtenido = match administrador.tomar(&aparato) {
            Ok(o) => o,
            Err(e) => {
                let texto = format!("el administrador no entregó «{}»: {} ({:?})", aparato, e.nombre(), e);
                self.fallo(i);
                // Un aparato retirado vuelve solo: se reintenta sin escándalo.
                let nota = if e != Error::NoEncontrado && primero {
                    self.mostrar(Some(id), texto)
                } else {
                    Cambio::Nota { id: Some(id), texto, escrita: false }
                };
                cambios.push(nota);
                return;
            }
        };
        let modulo = a.candidato.modulo.clone();
        match self.arrancar(i, catalogo, obtenido) {
            Ok(vigia) => {
                let durmiendo = self.durmiendo;
                let a = &mut self.aparatos[i];
                a.vigia = vigia;
                a.arrancando = true;
                a.durmio_arrancando = durmiendo;
                let texto = format!("arrancando con el módulo «{}» (espera si todavía no se puede leer)", modulo);
                cambios.push(Cambio::Nota { id: Some(id), texto, escrita: false });
            }
            Err(f) => {
                self.fallo(i);
                cambios.push(self.mostrar(Some(id), format!("no se pudo empezar a arrancar su controlador: {}", f)));
            }
        }
    }

    fn arrancar(&self, i: usize, catalogo: Arc<Catalogo>, obtenido: Obtenido) -> Result<Option<Vigia>, Fallo> {
        let a = &self.aparatos[i];
        let administrador = self.administrador.as_ref().ok_or_else(|| Fallo::ausente("el administrador de aparatos"))?;
        let (lista, _) = administrador.listar().con("administrador: LISTAR")?;
        let entrada = *lista.iter().find(|e| e.nombre() == a.aparato).ok_or_else(|| Fallo::ausente(&a.aparato))?;
        let identidad = administrador.identidad(&entrada).con("administrador: IDENTIDAD")?;
        let vigia = match &obtenido {
            Obtenido::Pci(x) => Some(Vigia::Aparato(x.duplicar_igual().con("ManijaDuplicar del aparato")?)),
            Obtenido::Remoto(c) => {
                Some(Vigia::Canal(Canal::desde_manija(c.duplicar_igual().con("ManijaDuplicar del canal del aparato")?)))
            }
            Obtenido::Acpi(..) => None,
        };
        let avisos = match &self.fuente {
            Some(f) => f(a.id)?,
            None => self.avisos(a.id)?,
        };
        let listo = self.avisos(0)?;
        let (id, nombre, candidato) = (a.id, a.nombre.clone(), a.candidato.clone());
        let (listos, gpio, servicio) = (Arc::clone(&self.listos), Arc::clone(&self.ajustes.gpio), self.ajustes.servicio);
        let entregar = self.ajustes.entregar.clone();
        let preparar = move || -> Result<Pedido, Fallo> {
            let entrega = match entregar {
                Some(f) => f(id, &entrada, obtenido)?,
                None => Entrega::Igual(obtenido),
            };
            let aparato = match entrega {
                Entrega::Igual(o) => para_el_modulo(&entrada, &identidad, o, gpio)?,
                Entrega::Modulo(a) => a,
            };
            Ok(Pedido { nombre, candidato, identidad, aparato, avisos })
        };
        arrancar_aparte_con::<F>(catalogo, self.modulos, &a.nombre, preparar, move |resultado| {
            listos.tomar().push((id, resultado));
            if let Err(f) = listo.avisar(LISTO, [0; 4]) {
                eprintln!("{}: no se pudo avisar que arrancó un controlador: {}", servicio, f);
            }
        })?;
        Ok(vigia)
    }

    /// Los controladores que terminaron de arrancar, o por qué no pudieron.
    fn atender_listos(&mut self, cambios: &mut Vec<Cambio<F>>) {
        let listos = core::mem::take(&mut *self.listos.tomar());
        for (id, resultado) in listos {
            // El de un aparato que se quitó mientras arrancaba se suelta aquí.
            let Some(i) = self.indice(id) else { continue };
            self.aparatos[i].arrancando = false;
            match resultado {
                Ok(c) => self.poner(i, c, cambios),
                Err(f) => {
                    // Que no sea de su clase es una respuesta, no una avería.
                    let primero = self.aparatos[i].intentos == 0 && f.causa != Causa::NoEsSuyo;
                    self.aparatos[i].vigia = None;
                    self.fallo(i);
                    let texto = format!("el controlador no arrancó:\n{}", f);
                    cambios.push(if primero { self.mostrar(Some(id), texto) } else { Cambio::Nota { id: Some(id), texto, escrita: false } });
                }
            }
        }
    }

    fn poner(&mut self, i: usize, mut c: Cargado<F>, cambios: &mut Vec<Cambio<F>>) {
        let id = self.aparatos[i].id;
        let mut notas = Vec::new();
        // El sistema se durmió mientras arrancaba: pasa por lo mismo que los demás.
        if core::mem::take(&mut self.aparatos[i].durmio_arrancando) {
            notas = c.suspender();
            if !self.durmiendo {
                match c.reanudar() {
                    Ok(r) => notas.extend(r.notas),
                    Err(f) => {
                        cambios.push(self.mostrar(Some(id), format!("arrancó mientras el sistema dormía y no se pudo reanudar:\n{}", f)));
                        drop(c);
                        cambios.extend(self.soltado(id));
                        return;
                    }
                }
            }
        }
        let clave = self.clave_retiro(id);
        let vigilado = match &self.aparatos[i].vigia {
            Some(Vigia::Aparato(m)) => self.puerto.observar(m, clave, senales::RETIRADO, modo_espera::NIVEL),
            Some(Vigia::Canal(c)) => self.puerto.observar(c, clave, senales::PAR_CERRADO, modo_espera::NIVEL),
            None => Ok(()),
        };
        if let Err(e) = vigilado {
            eprintln!("{}: no se pudo vigilar el retiro del aparato: {} ({:?})", self.ajustes.servicio, e.nombre(), e);
        }
        let a = &mut self.aparatos[i];
        a.en_marcha = true;
        a.desde = monotonico();
        a.reintentar = false;
        cambios.push(Cambio::Arrancado { id, controlador: c, notas });
    }

    // --- Soltar ---------------------------------------------------------------------------------

    /// El servicio soltó el controlador de un aparato (se retiró, quedó ausente
    /// o no se pudo reanudar): se vuelve a pedir.
    pub fn soltado(&mut self, id: u32) -> Option<Cambio<F>> {
        let i = self.indice(id)?;
        let _ = self.puerto.cancelar_espera(self.clave_retiro(id));
        let p = self.ajustes.politica;
        let ahora = monotonico();
        let a = &mut self.aparatos[i];
        a.vigia = None;
        a.en_marcha = false;
        a.reintentar = true;
        // Uno que cae en cuanto arranca sigue contando: si no, la espera nunca crece.
        if p.fija() || ahora.saturating_sub(a.desde) > i64::from(p.maxima_ms).saturating_mul(MS) {
            a.intentos = 0;
        }
        let espera = p.espera(a.intentos);
        a.proximo = ahora.saturating_add(espera);
        let cada = if p.fija() { format!("cada {} s", espera / (1000 * MS)) } else { String::from("con espera creciente") };
        let texto = format!("el aparato dejó de responder: se soltó el manejador; se vuelve a pedir {}", cada);
        Some(Cambio::Nota { id: Some(id), texto, escrita: false })
    }

    /// Lo que avisó el administrador: aparatos nuevos, los que volvieron y los
    /// publicados que se fueron.
    fn atender_aparatos(&mut self, cambios: &mut Vec<Cambio<F>>) {
        let mut revisar = false;
        loop {
            let leido = match &self.suscripcion {
                Some(s) => s.canal().leer(),
                None => return,
            };
            let e = match leido {
                Ok(m) => match leer::<EventoAparato>(&m.datos) {
                    Ok(e) => e,
                    Err(_) => continue,
                },
                Err(Error::DebeEsperar) => break,
                Err(e) => {
                    let texto = format!("se perdieron los avisos de aparatos: {} ({:?}); no se verán los de {} que aparezcan", e.nombre(), e, self.ajustes.que);
                    let _ = self.puerto.cancelar_espera(self.clave_propia(APARATOS));
                    self.suscripcion = None;
                    cambios.push(self.mostrar(None, texto));
                    break;
                }
            };
            if e.evento == RESINCRONIZADO {
                revisar = true;
                continue;
            }
            if e.aparato.nombre().is_empty() {
                continue;
            }
            let conocido = self.aparatos.iter().position(|a| a.aparato == e.aparato.nombre());
            if e.aparato.retirado() {
                // Una función PCI retirada sigue en la lista y puede regresar.
                if !e.aparato.es_pci()
                    && let Some(i) = conocido
                    && self.aparatos[i].direccion == e.aparato.direccion
                {
                    self.quitar(i, cambios);
                }
                continue;
            }
            if e.aparato.desconocido() {
                continue;
            }
            match conocido {
                None => revisar = true,
                // Volvió uno que se había dejado de intentar.
                Some(i) if e.evento == evento_aparato::REGRESO => self.otra_vez(i),
                // El mismo nombre con otra dirección: se publicó de nuevo y no se
                // vio el retiro.
                Some(i) if e.evento == PUBLICADO && self.aparatos[i].direccion != e.aparato.direccion => {
                    self.quitar(i, cambios);
                    revisar = true;
                }
                Some(_) => {}
            }
        }
        if revisar {
            self.revisar(cambios);
        }
    }

    fn quitar(&mut self, i: usize, cambios: &mut Vec<Cambio<F>>) {
        let a = self.aparatos.remove(i);
        let _ = self.puerto.cancelar_espera(self.clave_retiro(a.id));
        cambios.push(Cambio::Quitado { id: a.id });
    }

    fn otra_vez(&mut self, i: usize) {
        let a = &mut self.aparatos[i];
        if a.adoptado && !a.en_marcha && !a.arrancando && !a.reintentar {
            a.intentos = 0;
            a.reintentar = true;
            a.proximo = monotonico();
        }
    }

    // --- El bucle del servicio --------------------------------------------------------------------

    /// Un paquete con `Clave::Propia`.
    pub fn atender(&mut self, clave: u64) -> Vec<Cambio<F>> {
        let mut cambios = Vec::new();
        let n = clave.wrapping_sub(self.ajustes.base);
        if n == u64::from(LISTO) {
            self.atender_listos(&mut cambios);
        } else if n == u64::from(APARATOS) {
            self.atender_aparatos(&mut cambios);
        } else if n >= RETIROS {
            let id = (n - RETIROS) as u32;
            if self.indice(id).is_some_and(|i| self.aparatos[i].en_marcha) {
                cambios.push(Cambio::Soltar { id });
            }
        }
        cambios
    }

    /// Cuándo hay que llamar a `vencer`; `i64::MAX` si no hace falta. Mientras el
    /// sistema duerme no se intenta nada.
    pub fn proximo_plazo(&self) -> i64 {
        if self.durmiendo {
            return i64::MAX;
        }
        let intentos = self.aparatos.iter().filter(|a| a.reintentar).map(|a| a.proximo);
        let revision = Some(self.proxima_revision).filter(|p| *p != 0);
        intentos.chain(revision).min().unwrap_or(i64::MAX)
    }

    /// Los reintentos y la pregunta al catálogo a los que ya les tocó.
    pub fn vencer(&mut self) -> Vec<Cambio<F>> {
        let mut cambios = Vec::new();
        let ahora = monotonico();
        if self.proximo_plazo() > ahora {
            return cambios;
        }
        let p = self.ajustes.politica;
        for i in 0..self.aparatos.len() {
            let a = &mut self.aparatos[i];
            if !a.reintentar || ahora < a.proximo {
                continue;
            }
            if a.arrancando {
                // El módulo o su firmware todavía no se pueden leer: no es un intento fallido.
                a.proximo = ahora.saturating_add(p.espera(a.intentos));
                continue;
            }
            a.intentos = a.intentos.saturating_add(1);
            if a.intentos > p.intentos {
                a.reintentar = false;
                let texto = format!("se dejó de intentar tomar el aparato ({} intentos)", p.intentos);
                cambios.push(Cambio::Nota { id: Some(a.id), texto, escrita: false });
                continue;
            }
            a.proximo = ahora.saturating_add(p.espera(a.intentos));
            self.tomar(i, &mut cambios);
        }
        if self.proxima_revision != 0 && ahora >= self.proxima_revision {
            self.revisar(&mut cambios);
        }
        cambios
    }

    /// Vuelve a intentar enseguida con los que esperan: apareció algo que les
    /// faltaba.
    pub fn apurar(&mut self) {
        let ahora = monotonico();
        for a in self.aparatos.iter_mut().filter(|a| a.reintentar) {
            a.proximo = ahora;
        }
    }

    /// El sistema va a dormir. Lo que esté arrancando se suspende al terminar.
    pub fn dormir(&mut self) {
        self.durmiendo = true;
        for a in self.aparatos.iter_mut().filter(|a| a.arrancando) {
            a.durmio_arrancando = true;
        }
    }

    /// Los que estaban en marcha ya se suspendieron: se lo dice a quien maneja
    /// el bus de cada uno, que espera eso para dormirlo.
    pub fn dormidos(&self) {
        for a in self.aparatos.iter().filter(|a| a.en_marcha) {
            if let Some(Vigia::Canal(c)) = &a.vigia
                && let Err(e) = remoto::avisar_quieto(c)
                && e != Error::ParCerrado
            {
                eprintln!("{}: {}: no se pudo avisar a su bus que está quieto: {} ({:?})", self.ajustes.servicio, a.nombre, e.nombre(), e);
            }
        }
    }

    /// Despertó, o se canceló la suspensión.
    pub fn despertar(&mut self) {
        self.durmiendo = false;
    }

    /// Si su controlador está arrancando en su hilo.
    pub fn arrancando(&self, id: u32) -> bool {
        self.indice(id).is_some_and(|i| self.aparatos[i].arrancando)
    }

    /// Si un aparato está en marcha, arrancando o por reintentarse.
    pub fn pendiente(&self, id: u32) -> bool {
        self.indice(id).is_some_and(|i| {
            let a = &self.aparatos[i];
            a.en_marcha || a.arrancando || a.reintentar
        })
    }
}
