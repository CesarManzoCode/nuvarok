//! Une `usbc::ServicioUsbc` con el resto del servicio: le da los aparatos del ACPI
//! y de I²C que el catálogo asigna a su familia, y los vuelve a dar si fallan.
//!
//! Los toma del administrador como cualquier otro servicio, también los que publicó
//! `hijos`: por eso corre en su propio hilo, que puede esperar a que le contesten.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use administrador::{Cliente as Administrador, EntradaAparato, EventoAparato, Obtenido, PUBLICADO, RESINCRONIZADO, Suscripcion, leer};
use biblioteca as nv;
use controlador::catalogo::Cliente as Catalogo;
use controlador::familias::usbc::Aviso;
use controlador::gestor::{Politica, cuelga, para_el_modulo};
use controlador::remoto::acpi::FuenteGpio;
use controlador::remoto::avisar_quieto;
use controlador::{Candidato, Con, Fallo, Identidad};
use nv::interfaz::{Paquete, evento_aparato, modo_espera, senales};
use nv::sinc::Mutex;
use nv::tiempo::monotonico;
use nv::{Canal, Error, Puerto, eprintln};

use crate::familias::{AlDespertar, Entorno, Hospedada, Responder};
use crate::lineas::Lineas;
use crate::usbc::ServicioUsbc;

const PILA: usize = 512 * 1024;
const APARATOS: u64 = 1;
const SUCESOS: u64 = 2;
/// Hay algo en `Comun::pedidos`, o cambió si se duerme.
const DESPERTAR: u64 = 3;
const MAX_NOTAS: usize = 128;
const MS: i64 = 1_000_000;
/// Cada cuánto se le vuelve a preguntar al catálogo si no contestó.
const REVISION: i64 = 5_000 * MS;
const POLITICA: Politica = Politica::CRECIENTE;

/// Lo que comparten el hilo y el servicio.
struct Compartido {
    usbc: ServicioUsbc,
    /// Los canales con los buses de los aparatos entregados, para decirles que están quietos.
    canales: Mutex<Vec<(String, Canal)>>,
    notas: Mutex<VecDeque<String>>,
    durmiendo: Mutex<bool>,
    /// Los que no se pudieron reanudar.
    perdidos: Mutex<Vec<String>>,
}

impl Compartido {
    fn anotar(&self, texto: String) {
        let mut n = self.notas.tomar();
        if n.len() >= MAX_NOTAS {
            n.pop_front();
        }
        n.push_back(texto);
    }
}

struct Uno {
    nombre: String,
    direccion: u32,
    candidato: Candidato,
    identidad: Identidad,
    puesto: bool,
    intentos: u32,
    /// Cuándo volver a intentar; `i64::MAX` si no hace falta.
    proximo: i64,
}

struct Hilo {
    puerto: Puerto,
    administrador: Administrador,
    suscripcion: Option<Suscripcion>,
    lineas: Arc<Lineas>,
    comun: Arc<Compartido>,
    aparatos: Vec<Uno>,
    /// Los que ya se miraron y no son de esta familia.
    ajenos: Vec<(String, u32)>,
    revisar: i64,
}

struct Enlace {
    comun: Arc<Compartido>,
    puerto: Puerto,
}

pub(crate) fn crear(e: &mut Entorno<'_>) -> Result<Box<dyn Hospedada>, Fallo> {
    let catalogo: Arc<Catalogo> = Arc::clone(&e.catalogo);
    let puerto = Puerto::crear().con("PuertoCrear")?;
    let copia = Puerto::desde_manija(puerto.duplicar_igual().con("ManijaDuplicar del puerto")?);
    let comun = Arc::new(Compartido {
        usbc: ServicioUsbc::iniciar(catalogo, Some((&puerto, SUCESOS)))?,
        canales: Mutex::new(Vec::new()),
        notas: Mutex::new(VecDeque::new()),
        durmiendo: Mutex::new(false),
        perdidos: Mutex::new(Vec::new()),
    });
    let administrador = e.conectar()?;
    // Antes de la primera lista: lo que aparezca entretanto llega como aviso.
    let suscripcion = administrador.suscribir().con("administrador: SUSCRIBIR")?;
    puerto
        .observar(suscripcion.canal(), APARATOS, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL)
        .con("ObjetoEsperarAsincrono")?;
    let mut hilo = Hilo {
        puerto,
        administrador,
        suscripcion: Some(suscripcion),
        lineas: Arc::clone(&e.lineas),
        comun: Arc::clone(&comun),
        aparatos: Vec::new(),
        ajenos: Vec::new(),
        revisar: 0,
    };
    nv::hilo::crear("buses usbc", PILA, Box::new(move || hilo.correr()))
        .map(nv::hilo::HiloUnido::desprender)
        .con("HiloCrear para los aparatos USB-C")?;
    Ok(Box::new(Enlace { comun, puerto: copia }))
}

impl Hilo {
    fn correr(&mut self) -> i64 {
        loop {
            if !*self.comun.durmiendo.tomar() {
                self.vencer();
            }
            let plazo = if *self.comun.durmiendo.tomar() {
                i64::MAX
            } else {
                self.aparatos.iter().map(|a| a.proximo).chain([self.revisar]).min().unwrap_or(i64::MAX)
            };
            let paquetes = match self.puerto.esperar_varios(32, plazo) {
                Ok(p) => p,
                Err(Error::Interrumpido | Error::PlazoVencido) => continue,
                Err(e) => {
                    eprintln!("buses: USB-C: PuertoEsperar falló: {} ({:?}); no se verán más aparatos", e.nombre(), e);
                    return -(e as i64);
                }
            };
            for p in &paquetes {
                match p.clave {
                    APARATOS => self.avisos(),
                    SUCESOS => self.sucesos(),
                    _ => self.perdidos(),
                }
            }
        }
    }

    fn vencer(&mut self) {
        let ahora = monotonico();
        if self.revisar <= ahora {
            self.revisar = i64::MAX;
            self.mirar();
        }
        for i in 0..self.aparatos.len() {
            if self.aparatos[i].proximo <= ahora {
                self.poner(i);
            }
        }
    }

    /// Lo que avisó el administrador.
    fn avisos(&mut self) {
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
                Err(Error::DebeEsperar) => return,
                Err(e) => {
                    let _ = self.puerto.cancelar_espera(APARATOS);
                    self.suscripcion = None;
                    self.comun.anotar(format!("se perdieron los avisos de aparatos: {} ({:?})", e.nombre(), e));
                    return;
                }
            };
            if e.evento == RESINCRONIZADO || e.evento == PUBLICADO {
                self.revisar = 0;
            } else if e.evento == evento_aparato::RETIRADO && !e.aparato.es_pci() {
                self.quitar(&e.aparato);
            }
        }
    }

    fn quitar(&mut self, e: &EntradaAparato) {
        self.ajenos.retain(|(_, d)| *d != e.direccion);
        let Some(i) = self.aparatos.iter().position(|a| a.direccion == e.direccion) else { return };
        let a = self.aparatos.remove(i);
        if a.puesto {
            self.soltar(&a.nombre);
        }
    }

    fn soltar(&self, nombre: &str) {
        if let Err(f) = self.comun.usbc.retirar(nombre) {
            self.comun.anotar(format!("{}: al retirarlo: {}", nombre, f));
        }
        self.comun.canales.tomar().retain(|(n, _)| n != nombre);
    }

    /// Busca en la lista los que le tocan a esta familia.
    fn mirar(&mut self) {
        let lista = match self.administrador.listar() {
            Ok((l, _)) => l,
            Err(e) => {
                self.comun.anotar(format!("no se pudo pedir la lista de aparatos: {} ({:?})", e.nombre(), e));
                self.revisar = monotonico().saturating_add(REVISION);
                return;
            }
        };
        for e in lista.iter().filter(|e| !e.es_pci() && !e.retirado()) {
            let visto = self.aparatos.iter().any(|a| a.direccion == e.direccion) || self.ajenos.iter().any(|(_, d)| *d == e.direccion);
            if visto {
                continue;
            }
            // Uno publicado puede haberse ido desde que se leyó la lista.
            let Ok(identidad) = self.administrador.identidad(e) else { continue };
            match self.comun.usbc.candidato(&identidad) {
                // El que cuelga de un bus se toma como lo publica `hijos`.
                Ok(Some(candidato)) if !cuelga(&self.administrador, e) => self.aparatos.push(Uno {
                    nombre: String::from(e.nombre()),
                    direccion: e.direccion,
                    candidato,
                    identidad,
                    puesto: false,
                    intentos: 0,
                    proximo: 0,
                }),
                Ok(_) => self.ajenos.push((String::from(e.nombre()), e.direccion)),
                Err(f) => {
                    self.comun.anotar(format!("no se sabe qué controlador le toca a «{}»: {}", e.nombre(), f));
                    self.revisar = monotonico().saturating_add(REVISION);
                    return;
                }
            }
        }
    }

    fn poner(&mut self, i: usize) {
        let a = &self.aparatos[i];
        let nombre = a.nombre.clone();
        match self.entregar(a) {
            Ok(()) => {
                let a = &mut self.aparatos[i];
                a.puesto = true;
                a.proximo = i64::MAX;
            }
            Err(f) => {
                self.comun.anotar(format!("{}: no se pudo poner en marcha: {}", nombre, f));
                self.otra_vez(i);
            }
        }
    }

    fn entregar(&self, a: &Uno) -> Result<(), Fallo> {
        let (lista, _) = self.administrador.listar().con("administrador: LISTAR")?;
        let e = lista.iter().find(|e| e.direccion == a.direccion).ok_or_else(|| Fallo::ausente(&a.nombre))?;
        let que = self.administrador.tomar(&a.nombre).con("administrador: OBTENER")?;
        let canal = match &que {
            Obtenido::Remoto(c) => Some(Canal::desde_manija(c.duplicar_igual().con("ManijaDuplicar del canal del aparato")?)),
            _ => None,
        };
        let gpio: Arc<dyn FuenteGpio> = Arc::clone(&self.lineas) as Arc<dyn FuenteGpio>;
        let aparato = para_el_modulo(e, &a.identidad, que, gpio)?;
        self.comun.usbc.agregar(&a.nombre, a.candidato.clone(), a.identidad.clone(), aparato)?;
        if let Some(c) = canal {
            let mut canales = self.comun.canales.tomar();
            canales.retain(|(n, _)| *n != a.nombre);
            canales.push((a.nombre.clone(), c));
        }
        Ok(())
    }

    /// Lo deja para más tarde, con espera creciente.
    fn otra_vez(&mut self, i: usize) {
        let a = &mut self.aparatos[i];
        a.puesto = false;
        a.intentos = a.intentos.saturating_add(1);
        if a.intentos > POLITICA.intentos {
            a.proximo = i64::MAX;
            let texto = format!("{}: se dejó de intentar ({} intentos)", a.nombre, POLITICA.intentos);
            self.comun.anotar(texto);
            return;
        }
        let ms = u64::from(POLITICA.primera_ms) << a.intentos.min(16);
        a.proximo = monotonico().saturating_add(ms.min(u64::from(POLITICA.maxima_ms)) as i64 * MS);
    }

    fn fallo(&mut self, nombre: &str) {
        self.soltar(nombre);
        if let Some(i) = self.aparatos.iter().position(|a| a.nombre == nombre) {
            self.otra_vez(i);
        }
    }

    fn sucesos(&mut self) {
        for s in self.comun.usbc.novedades() {
            let donde = s.puerto.map_or_else(|| s.aparato.clone(), |p| format!("{} puerto {}", s.aparato, p));
            self.comun.anotar(format!("{}: {:?}", donde, s.aviso));
            // De un aparato entero: no arrancó o dejó de responder.
            if s.puerto.is_none() && matches!(s.aviso, Aviso::Fallo(_)) {
                self.fallo(&s.aparato);
            }
        }
    }

    fn perdidos(&mut self) {
        let perdidos = core::mem::take(&mut *self.comun.perdidos.tomar());
        for nombre in perdidos {
            self.fallo(&nombre);
        }
    }
}

impl Enlace {
    fn despertar(&self) {
        if let Err(e) = self.puerto.encolar_usuario(DESPERTAR, [0; 4]) {
            eprintln!("buses: USB-C: no se pudo avisar a su hilo: {} ({:?})", e.nombre(), e);
        }
    }
}

impl Hospedada for Enlace {
    /// Todo le llega al puerto de su hilo.
    fn atender(&mut self, _paquete: &Paquete) {}

    fn suspender(&mut self) {
        *self.comun.durmiendo.tomar() = true;
        for n in self.comun.usbc.suspender() {
            self.comun.anotar(format!("antes de dormir: {}", n));
        }
        for (nombre, c) in self.comun.canales.tomar().iter() {
            if let Err(e) = avisar_quieto(c)
                && e != Error::ParCerrado
            {
                self.comun.anotar(format!("{}: no se pudo avisar a su bus que está quieto: {} ({:?})", nombre, e.nombre(), e));
            }
        }
    }

    fn reanudar(&mut self) -> AlDespertar {
        let mut r = AlDespertar::default();
        for (nombre, f) in self.comun.usbc.reanudar() {
            self.comun.anotar(format!("{}: no se pudo reanudar: {}", nombre, f));
            self.comun.perdidos.tomar().push(nombre);
            r.fallidos = r.fallidos.saturating_add(1);
        }
        *self.comun.durmiendo.tomar() = false;
        self.despertar();
        r
    }

    fn describir(&self) -> String {
        let mut t = self.comun.usbc.orden_texto("lista");
        for n in self.comun.notas.tomar().iter() {
            t.push('\n');
            t.push_str(n);
        }
        t
    }

    /// Espera al aparato: va en un hilo aparte.
    fn orden(&mut self, linea: &str, responder: Responder) {
        let (comun, linea) = (Arc::clone(&self.comun), String::from(linea));
        let hacer = move || -> i64 {
            responder.dar(&comun.usbc.orden_texto(&linea));
            0
        };
        // Si no se pudo crear, quien preguntó ve vencer su plazo.
        if let Err(e) = nv::hilo::crear("orden usbc", PILA, Box::new(hacer)).map(nv::hilo::HiloUnido::desprender) {
            eprintln!("buses: USB-C: HiloCrear para una orden: {} ({:?})", e.nombre(), e);
        }
    }
}
