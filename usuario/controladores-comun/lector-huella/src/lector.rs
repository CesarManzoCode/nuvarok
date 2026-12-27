//! El controlador de un lector de huella: una parte de clase `Huella` sobre lo
//! que sabe hacer su `Sensor`.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::future::Future;
use core::pin::Pin;
use core::task::{Context, Poll, Waker};

use biblioteca::interfaz::Paquete;
use biblioteca::tiempo::monotonico;
use controlador::familias::plataforma::{
    Clase, ControladorPlataforma, IdParte, InfoHuella, Lectura, Novedad, Orden, OrdenHuella, Parte, Plantilla, Respuesta, Suceso,
    SucesoHuella,
};
use controlador::familias::{Comun, Reanudacion};
use controlador::modulo::Diario;
use controlador::{Causa, Contexto, Fallo, espera};

use crate::enlace::{AVISO_USB, Enlace, ya};

/// Bytes de un nombre de dedo.
const LARGO_NOMBRE: usize = 64;
/// Sin usarlo durante esto, el puerto USB del lector se suspende.
const OCIO_NS: i64 = 5_000_000_000;

/// Dónde se comparan las huellas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Donde {
    /// En el lector: las guarda él.
    Chip,
    /// En el lector, que no tiene cómo decir lo que guarda: se conocen las que
    /// se inscriben o se importan mientras corre el controlador.
    ChipSinLista,
    /// En el equipo: viven en memoria mientras corre el controlador; guardarlas
    /// es de quien las exporta.
    Equipo,
}

/// Lo que dice de sí el lector al prepararse.
#[derive(Clone, Debug, Default)]
pub struct Ficha {
    pub nombre: String,
    /// Huellas que guarda (0 = no dice).
    pub capacidad: u16,
    /// Versión del firmware y lo que más haga falta mostrar.
    pub detalle: String,
}

/// Una huella guardada. `datos` es lo que la identifica en el lector, o su
/// plantilla entera si se compara en el equipo.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Guardada {
    pub nombre: String,
    pub datos: Vec<u8>,
}

/// El byte que dice, en una huella exportada, de qué clase de lector salió.
fn clase_de(donde: Donde) -> u8 {
    match donde {
        Donde::Chip | Donde::ChipSinLista => 1,
        Donde::Equipo => 2,
    }
}

/// El número de una huella: sale de sus datos, así no cambia entre arranques.
pub fn id_de(datos: &[u8]) -> u32 {
    let mut h = 0x811c_9dc5u32;
    for &b in datos {
        h = (h ^ u32::from(b)).wrapping_mul(0x0100_0193);
    }
    h.max(1)
}

/// Lo que sabe hacer un lector. `inscribir` e `identificar` avisan los pasos con
/// `Enlace::suceso` y esperan el dedo sin plazo.
pub trait Sensor: Send + 'static {
    const DONDE: Donde;

    /// Deja al lector listo: al tomarlo y al despertar.
    fn preparar(&mut self, e: &Enlace) -> impl Future<Output = Result<Ficha, Fallo>> + Send;

    /// Lo que tiene guardado; solo los que comparan en el lector.
    fn listar(&mut self, _e: &Enlace) -> impl Future<Output = Result<Vec<Guardada>, Fallo>> + Send {
        async { Ok(Vec::new()) }
    }

    fn inscribir(&mut self, e: &Enlace, nombre: &str) -> impl Future<Output = Result<Guardada, Fallo>> + Send;

    /// Espera un dedo y dice cuál de `candidatas` es.
    fn identificar(&mut self, e: &Enlace, candidatas: &[Guardada]) -> impl Future<Output = Result<Option<usize>, Fallo>> + Send;

    fn borrar(&mut self, _e: &Enlace, _g: &Guardada) -> impl Future<Output = Result<(), Fallo>> + Send {
        async { Ok(()) }
    }

    /// Borra cuanto guarda. `hay` es lo último que se listó: por omisión, una a
    /// una; quien tiene una orden para todas la usa.
    fn borrar_todas(&mut self, e: &Enlace, hay: &[Guardada]) -> impl Future<Output = Result<(), Fallo>> + Send {
        async move {
            for g in hay {
                self.borrar(e, g).await?;
            }
            Ok(())
        }
    }

    /// Corta en el lector lo que se canceló, o lo deja quieto para dormir.
    fn reposar(&mut self, _e: &Enlace) -> impl Future<Output = Result<(), Fallo>> + Send {
        async { Ok(()) }
    }
}

enum Fin {
    Inscrita(Result<Guardada, Fallo>),
    Identificada(Result<Option<u32>, Fallo>),
}

type Tarea<S> = Pin<Box<dyn Future<Output = (S, Fin)> + Send>>;

struct Lector<S: Sensor> {
    nombre: String,
    enlace: Arc<Enlace>,
    ficha: Ficha,
    /// `None` mientras una tarea lo usa.
    sensor: Option<S>,
    tarea: Option<Tarea<S>>,
    guardadas: Vec<(u32, Guardada)>,
    diario: Diario,
    dormido: bool,
    /// Se le puede suspender el puerto cuando está ocioso.
    ahorra: bool,
    en_ahorro: bool,
    ocioso_desde: i64,
}

/// Toma el aparato USB del contexto y arranca el lector que arma `crear`.
pub fn iniciar<S: Sensor>(
    contexto: Contexto,
    crear: impl FnOnce(&Enlace, u64) -> Result<S, Fallo>,
) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    let Contexto { nombre, aparato, avisos, dato, mut diario, .. } = contexto;
    let enlace = Arc::new(if aparato.bus() == "Spi" {
        Enlace::de_spi(aparato.spi()?, avisos)
    } else {
        Enlace::nuevo(aparato.usb()?, avisos)
    });
    enlace.avisar_retiro();
    enlace.directo(true);
    let mut sensor = crear(&enlace, dato)?;
    let ficha = ya(sensor.preparar(&enlace))?;
    diario.anotar(format!(
        "{} ({:04x}:{:04x}): {}",
        ficha.nombre,
        enlace.fabricante(),
        enlace.producto(),
        ficha.detalle
    ));
    // El TouchStrip de UPEK no está entre los que la fuente deja suspender (I-118).
    let ahorra = enlace.fabricante() != 0 && (enlace.fabricante(), enlace.producto()) != (0x0483, 0x2016);
    let mut lector = Lector {
        nombre,
        enlace,
        ficha,
        sensor: Some(sensor),
        tarea: None,
        guardadas: Vec::new(),
        diario,
        dormido: false,
        ahorra,
        en_ahorro: false,
        ocioso_desde: monotonico(),
    };
    if let Err(f) = lector.refrescar() {
        lector.diario.avisar(format!("no se pudo listar lo que tiene guardado: {}", f));
    }
    Ok(Box::new(lector))
}

impl<S: Sensor> Lector<S> {
    /// El sensor, si no hay una tarea con él.
    fn libre(&mut self) -> Result<&mut S, Fallo> {
        if self.dormido {
            return Err(Fallo::nuevo(Causa::Suspendido, "el lector está suspendido"));
        }
        if self.sensor.is_some() {
            self.activar()?;
        }
        self.sensor.as_mut().ok_or_else(|| Fallo::nuevo(Causa::Lleno, "hay una inscripción o una comparación en curso"))
    }

    /// Saca al puerto del ahorro antes de usar el lector.
    fn activar(&mut self) -> Result<(), Fallo> {
        if self.en_ahorro {
            self.enlace.reanudar()?;
            self.en_ahorro = false;
        }
        self.ocioso_desde = monotonico();
        Ok(())
    }

    /// Cuándo toca suspender el puerto por ocio (`i64::MAX` si no toca).
    fn plazo_de_ahorro(&self) -> i64 {
        if self.ahorra && !self.en_ahorro && !self.dormido && self.tarea.is_none() {
            self.ocioso_desde.saturating_add(OCIO_NS)
        } else {
            i64::MAX
        }
    }

    fn ahorrar(&mut self) {
        if monotonico() < self.plazo_de_ahorro() {
            return;
        }
        match self.enlace.suspender() {
            Ok(()) => self.en_ahorro = true,
            Err(f) => {
                self.ahorra = false;
                self.diario.avisar(format!("el puerto del lector no se deja suspender: {}", f));
            }
        }
    }

    /// Vuelve a preguntar al lector qué tiene guardado.
    fn refrescar(&mut self) -> Result<(), Fallo> {
        if S::DONDE != Donde::Chip {
            return Ok(());
        }
        let enlace = Arc::clone(&self.enlace);
        enlace.directo(true);
        let lista = ya(self.libre()?.listar(&enlace))?;
        self.guardadas = lista.into_iter().map(|g| (id_de(&g.datos), g)).collect();
        Ok(())
    }

    fn posicion(&self, id: u32) -> Result<usize, Fallo> {
        self.guardadas
            .iter()
            .position(|g| g.0 == id)
            .ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("no hay una huella {}", id)))
    }

    fn guardar(&mut self, g: Guardada) -> u32 {
        let id = id_de(&g.datos);
        self.guardadas.retain(|x| x.0 != id);
        self.guardadas.push((id, g));
        id
    }

    /// Avanza la tarea hasta donde se pueda sin esperar.
    fn avanzar(&mut self) {
        let Some(tarea) = self.tarea.as_mut() else { return };
        self.enlace.directo(false);
        let Poll::Ready((sensor, fin)) = tarea.as_mut().poll(&mut Context::from_waker(Waker::noop())) else { return };
        self.tarea = None;
        self.sensor = Some(sensor);
        self.ocioso_desde = monotonico();
        if self.enlace.cancelado() {
            return;
        }
        let fallo = match fin {
            Fin::Inscrita(Ok(g)) => {
                let id = self.guardar(g);
                self.enlace.suceso(SucesoHuella::Inscrita { id });
                None
            }
            Fin::Identificada(Ok(Some(id))) => {
                self.enlace.suceso(SucesoHuella::Coincide { id });
                None
            }
            Fin::Identificada(Ok(None)) => {
                self.enlace.suceso(SucesoHuella::NoCoincide);
                None
            }
            Fin::Inscrita(Err(f)) | Fin::Identificada(Err(f)) => Some(f),
        };
        if let Some(f) = fallo {
            let texto = format!("{}: {}", self.nombre, f);
            self.diario.avisar(texto.clone());
            self.enlace.suceso(SucesoHuella::Fallo(texto));
            self.reposar();
        }
    }

    fn reposar(&mut self) {
        let enlace = Arc::clone(&self.enlace);
        enlace.directo(true);
        if let Some(s) = self.sensor.as_mut()
            && let Err(f) = ya(s.reposar(&enlace))
        {
            self.diario.avisar(format!("no se pudo dejar quieto al lector: {}", f));
        }
    }

    /// Corta la tarea en curso; devuelve si había una.
    fn cancelar(&mut self) -> bool {
        if self.tarea.is_none() {
            return false;
        }
        self.enlace.cancelar(true);
        let acabo = espera::hasta(2_000_000, || {
            self.avanzar();
            self.tarea.is_none()
        });
        if !acabo {
            // El sensor se queda en la tarea: el controlador ya no sirve.
            self.diario.avisar("la operación del lector no se dejó cancelar");
        }
        self.enlace.cancelar(false);
        self.reposar();
        true
    }

    fn inscribir(&mut self, nombre: String) -> Result<(), Fallo> {
        self.libre()?;
        if self.ficha.capacidad != 0 && self.guardadas.len() >= usize::from(self.ficha.capacidad) {
            return Err(Fallo::nuevo(Causa::Lleno, format!("el lector ya tiene sus {} huellas", self.ficha.capacidad)));
        }
        let mut corto = nombre;
        while corto.len() > LARGO_NOMBRE {
            corto.pop();
        }
        let Some(mut s) = self.sensor.take() else { return Ok(()) };
        let e = Arc::clone(&self.enlace);
        self.tarea = Some(Box::pin(async move {
            let r = s.inscribir(&e, &corto).await;
            (s, Fin::Inscrita(r))
        }));
        self.avanzar();
        Ok(())
    }

    fn identificar(&mut self, solo: Option<u32>) -> Result<(), Fallo> {
        self.libre()?;
        self.refrescar()?;
        let candidatas: Vec<(u32, Guardada)> = match solo {
            Some(id) => vec![self.guardadas[self.posicion(id)?].clone()],
            None => self.guardadas.clone(),
        };
        if candidatas.is_empty() {
            return Err(Fallo::nuevo(Causa::Rechazado, "no hay huellas guardadas"));
        }
        let (ids, datos): (Vec<u32>, Vec<Guardada>) = candidatas.into_iter().unzip();
        let Some(mut s) = self.sensor.take() else { return Ok(()) };
        let e = Arc::clone(&self.enlace);
        self.tarea = Some(Box::pin(async move {
            let r = s.identificar(&e, &datos).await.map(|i| i.and_then(|i| ids.get(i).copied()));
            (s, Fin::Identificada(r))
        }));
        self.avanzar();
        Ok(())
    }

    fn borrar(&mut self, id: u32) -> Result<(), Fallo> {
        self.libre()?;
        self.refrescar()?;
        let i = self.posicion(id)?;
        let g = self.guardadas[i].1.clone();
        let enlace = Arc::clone(&self.enlace);
        enlace.directo(true);
        ya(self.libre()?.borrar(&enlace, &g))?;
        self.guardadas.remove(i);
        Ok(())
    }

    fn borrar_todas(&mut self) -> Result<(), Fallo> {
        self.libre()?;
        // Con el almacén del lector dañado no se puede listar y sí borrar todo.
        if let Err(f) = self.refrescar() {
            self.diario.avisar(format!("no se pudo listar antes de borrar: {}", f));
        }
        let hay: Vec<Guardada> = self.guardadas.iter().map(|g| g.1.clone()).collect();
        let enlace = Arc::clone(&self.enlace);
        enlace.directo(true);
        ya(self.libre()?.borrar_todas(&enlace, &hay))?;
        self.guardadas.clear();
        self.refrescar()
    }

    /// `[versión, dónde, largo del nombre, nombre, datos]`.
    fn exportar(&mut self, id: u32) -> Result<Vec<u8>, Fallo> {
        if self.guardadas.iter().all(|g| g.0 != id) {
            self.refrescar()?;
        }
        let g = &self.guardadas[self.posicion(id)?].1;
        let nombre = g.nombre.as_bytes();
        let nombre = &nombre[..nombre.len().min(255)];
        let mut v = vec![1, clase_de(S::DONDE), nombre.len() as u8];
        v.extend_from_slice(nombre);
        v.extend_from_slice(&g.datos);
        Ok(v)
    }

    fn importar(&mut self, nombre: String, v: &[u8]) -> Result<u32, Fallo> {
        let malo = || Fallo::nuevo(Causa::Argumento, "esos bytes no son una huella de este lector");
        let [1, donde, largo, resto @ ..] = v else { return Err(malo()) };
        if *donde != clase_de(S::DONDE) {
            return Err(malo());
        }
        let (antes, datos) = resto.split_at_checked(usize::from(*largo)).ok_or_else(malo)?;
        let nombre = if nombre.is_empty() { String::from_utf8_lossy(antes).into_owned() } else { nombre };
        match S::DONDE {
            Donde::Chip => {
                self.refrescar()?;
                let g = self.guardadas.iter().find(|g| g.1.datos == datos);
                g.map(|g| g.0).ok_or_else(|| Fallo::nuevo(Causa::Rechazado, "esa huella ya no está guardada en el lector"))
            }
            Donde::Equipo if huella::Dedo::leer(datos).is_none() => Err(malo()),
            Donde::ChipSinLista | Donde::Equipo => Ok(self.guardar(Guardada { nombre, datos: datos.to_vec() })),
        }
    }

    fn salida(&mut self) -> Vec<Suceso> {
        self.enlace.sacar_sucesos().into_iter().map(|s| Suceso { parte: 0, que: Novedad::Huella(s) }).collect()
    }
}

impl<S: Sensor> Comun for Lector<S> {
    fn describir(&self) -> String {
        format!(
            "{}: {}\ncompara {}; {} guardadas{}{}",
            self.ficha.nombre,
            self.ficha.detalle,
            if S::DONDE == Donde::Equipo { "el equipo" } else { "el lector" },
            self.guardadas.len(),
            if self.tarea.is_some() { "; ocupado" } else { "" },
            if self.dormido { "; suspendido" } else { "" },
        )
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.enlace.ausente()
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        if self.cancelar() {
            notas.push(String::from("se canceló la lectura de huella en curso"));
        }
        if !self.en_ahorro {
            self.reposar();
            if let Err(f) = self.enlace.suspender() {
                notas.push(format!("el puerto del lector no se suspendió: {}", f));
            }
        }
        self.dormido = true;
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.enlace.reanudar()?;
        self.dormido = false;
        self.en_ahorro = false;
        let enlace = Arc::clone(&self.enlace);
        enlace.directo(true);
        self.ficha = ya(self.libre()?.preparar(&enlace))?;
        self.refrescar()?;
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: vec![String::from("lector preparado de nuevo")] })
    }
}

impl<S: Sensor> Drop for Lector<S> {
    fn drop(&mut self) {
        if !self.enlace.ausente() {
            self.cancelar();
        }
    }
}

impl<S: Sensor> ControladorPlataforma for Lector<S> {
    fn partes(&self) -> Vec<Parte> {
        vec![Parte { id: 0, clase: Clase::Huella, nombre: self.ficha.nombre.clone(), ruta: String::new() }]
    }

    fn leer(&mut self, parte: IdParte) -> Result<Lectura, Fallo> {
        if parte != 0 {
            return Err(Fallo::nuevo(Causa::Argumento, format!("el lector no tiene la parte {}", parte)));
        }
        Ok(Lectura::Huella(InfoHuella {
            nombre: self.ficha.nombre.clone(),
            guardadas: u16::try_from(self.guardadas.len()).unwrap_or(u16::MAX),
            capacidad: self.ficha.capacidad,
            ocupado: self.tarea.is_some(),
        }))
    }

    fn ordenar(&mut self, parte: IdParte, orden: Orden) -> Result<Respuesta, Fallo> {
        let Orden::Huella(o) = orden else { return Err(Fallo::no_soportado("esa orden en un lector de huella")) };
        if parte != 0 {
            return Err(Fallo::nuevo(Causa::Argumento, format!("el lector no tiene la parte {}", parte)));
        }
        match o {
            OrdenHuella::Listar => {
                if self.tarea.is_none() {
                    self.refrescar()?;
                }
                let lista = self.guardadas.iter().map(|g| Plantilla { id: g.0, nombre: g.1.nombre.clone() }).collect();
                return Ok(Respuesta::Plantillas(lista));
            }
            OrdenHuella::Inscribir { nombre } => self.inscribir(nombre)?,
            OrdenHuella::Verificar { id } => self.identificar(Some(id))?,
            OrdenHuella::Identificar => self.identificar(None)?,
            OrdenHuella::Cancelar => {
                self.cancelar();
            }
            OrdenHuella::Borrar { id } => self.borrar(id)?,
            OrdenHuella::BorrarTodas => self.borrar_todas()?,
            OrdenHuella::Exportar { id } => return Ok(Respuesta::Bytes(self.exportar(id)?)),
            OrdenHuella::Importar { nombre, datos } => return Ok(Respuesta::Id(self.importar(nombre, &datos)?)),
        }
        Ok(Respuesta::Hecho)
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Vec<Suceso> {
        if numero == AVISO_USB {
            self.avanzar();
        }
        self.salida()
    }

    fn proximo_plazo(&self) -> i64 {
        self.enlace.proximo_plazo().min(self.plazo_de_ahorro())
    }

    fn vencer(&mut self) -> Vec<Suceso> {
        self.avanzar();
        self.ahorrar();
        self.salida()
    }
}
