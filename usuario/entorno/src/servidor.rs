//! El lado del servicio: un puerto, sus conexiones y un solo hilo que atiende
//! una petición entera antes de la siguiente.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::canal::ManijaRecibida;
use nv::interfaz::{Instante, PLAZO_INFINITO, Paquete, modo_espera, senales};
use nv::{Canal, Error, Manija, Puerto, eprintln};

use crate::codec::{Escritor, Lector};
use crate::llamar::{CONECTAR, Fallo, R, borrar};

/// Las claves desde aquí son de las conexiones; las menores, de quien atiende.
pub const BASE_CONEXION: u64 = 1 << 32;
/// Desde aquí vuelven a ser de quien atiende: caben las de un `controlador::gestor`.
pub const BASE_APARTE: u64 = 1 << 40;

/// Lo que se contesta: el cuerpo y las manijas que se entregan.
#[derive(Debug, Default)]
pub struct Contestacion {
    pub cuerpo: Escritor,
    pub manijas: Vec<Manija>,
}

impl From<Escritor> for Contestacion {
    fn from(cuerpo: Escritor) -> Contestacion {
        Contestacion { cuerpo, manijas: Vec::new() }
    }
}

impl From<Canal> for Contestacion {
    fn from(c: Canal) -> Contestacion {
        Contestacion { cuerpo: Escritor::default(), manijas: alloc::vec![c.en_manija()] }
    }
}

/// Un servicio. `conexion` es el número que `Servidor` le dio a cada una.
pub trait Atender {
    fn peticion(
        &mut self,
        s: &mut Servidor,
        conexion: u64,
        operacion: u32,
        cuerpo: &mut Lector<'_>,
        manijas: Vec<ManijaRecibida>,
    ) -> R<Contestacion>;
    /// Nació una conexión; `de` es aquella de la que salió (`None` la primera).
    fn abierta(&mut self, _s: &mut Servidor, _conexion: u64, _de: Option<u64>) {}
    fn cerrada(&mut self, _s: &mut Servidor, _conexion: u64) {}
    /// Un paquete con una clave propia (menor que `BASE_CONEXION`, o desde
    /// `BASE_APARTE`).
    fn paquete(&mut self, _s: &mut Servidor, _p: &Paquete) {}
    /// Hasta cuándo se puede dormir.
    fn plazo(&self) -> Instante {
        PLAZO_INFINITO
    }
    /// Se llama tras cada vuelta, haya llegado algo o vencido el plazo.
    fn vuelta(&mut self, _s: &mut Servidor) {}
}

pub struct Servidor {
    pub nombre: &'static str,
    pub puerto: Puerto,
    conexiones: Vec<(u64, Canal)>,
    siguiente: u64,
    /// Con `true`, `atender` termina al acabar la vuelta.
    pub terminar: bool,
    /// Lo deja `Atender::peticion` para que su contestación salga más tarde:
    /// recibe el envío y lo llama cuando toque, desde el hilo que sea. No vale
    /// para una contestación con manijas.
    pub aplazar: Option<Aplazar>,
}

pub type Aplazar = Box<dyn FnOnce(Box<dyn FnOnce(Result<(), Fallo>) + Send>)>;

impl Servidor {
    pub fn nuevo(nombre: &'static str) -> Result<Servidor, Error> {
        Ok(Servidor { nombre, puerto: Puerto::crear()?, conexiones: Vec::new(), siguiente: BASE_CONEXION, terminar: false, aplazar: None })
    }

    /// Atiende `canal` como una conexión más y devuelve su número.
    pub fn agregar(&mut self, canal: Canal) -> Result<u64, Error> {
        let clave = self.siguiente;
        self.puerto.observar(&canal, clave, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL)?;
        self.siguiente += 1;
        self.conexiones.push((clave, canal));
        Ok(clave)
    }

    /// Observa algo propio con una clave que no sea de las conexiones.
    pub fn observar(&self, objeto: &Manija, clave: u64, senales: u32) -> Result<(), Error> {
        self.puerto.observar(objeto, clave, senales, modo_espera::NIVEL)
    }

    pub fn canal(&self, conexion: u64) -> Option<&Canal> {
        self.conexiones.iter().find(|c| c.0 == conexion).map(|c| &c.1)
    }

    pub fn cuantas(&self) -> usize {
        self.conexiones.len()
    }

    pub fn cerrar(&mut self, conexion: u64) {
        let _ = self.puerto.cancelar_espera(conexion);
        self.conexiones.retain(|c| c.0 != conexion);
    }

    /// Atiende hasta que se cierre la primera conexión o se pida terminar.
    pub fn atender(&mut self, primera: Canal, quien: &mut dyn Atender) -> i64 {
        let primera = match self.agregar(primera) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("{}: no se pudo observar la primera conexión: {} ({:?})", self.nombre, e.nombre(), e);
                return -(e as i64);
            }
        };
        quien.abierta(self, primera, None);
        loop {
            let paquetes = match self.puerto.esperar_varios(32, quien.plazo()) {
                Ok(p) => p,
                Err(Error::PlazoVencido | Error::Interrumpido) => Vec::new(),
                Err(e) => {
                    eprintln!("{}: PuertoEsperar falló: {} ({:?}); el servicio termina", self.nombre, e.nombre(), e);
                    return -(e as i64);
                }
            };
            for p in &paquetes {
                if p.clave < BASE_CONEXION || p.clave >= BASE_APARTE {
                    quien.paquete(self, p);
                } else {
                    self.leer(p.clave, quien);
                }
            }
            quien.vuelta(self);
            if self.terminar || self.canal(primera).is_none() {
                return 0;
            }
        }
    }

    fn leer(&mut self, clave: u64, quien: &mut dyn Atender) {
        loop {
            let Some(canal) = self.canal(clave) else { return };
            let mut p = match canal.leer_peticion() {
                Ok(p) => p,
                Err(Error::DebeEsperar) => return,
                Err(_) => {
                    self.cerrar(clave);
                    quien.cerrada(self, clave);
                    return;
                }
            };
            let mut cuerpo = Lector(&p.datos);
            let hecho = match cuerpo.u32() {
                Ok(CONECTAR) => self.conectar(clave, p.manijas, quien),
                Ok(op) => quien.peticion(self, clave, op, &mut cuerpo, p.manijas),
                Err(e) => Err(e.into()),
            };
            // Puede haber traído una clave: no se queda en la memoria del servicio.
            borrar(&mut p.datos);
            let aplazar = self.aplazar.take();
            let Some(canal) = self.canal(clave) else { return };
            let mut bytes = Vec::new();
            if let Some(aplazar) = aplazar
                && hecho.as_ref().map_or(true, |c| c.manijas.is_empty())
                && let Ok(copia) = canal.duplicar_igual()
            {
                let (copia, id) = (Canal::desde_manija(copia), p.id);
                let (bien, bytes) = match hecho {
                    Ok(c) => (true, [&0i32.to_le_bytes()[..], &c.cuerpo.0].concat()),
                    Err(f) => (false, de_fallo(f)),
                };
                // Lo que falle después cambia un éxito por su fallo. Si ya
                // cerró, la próxima lectura lo dice.
                aplazar(Box::new(move |despues| {
                    let bytes = match despues {
                        Err(f) if bien => de_fallo(f),
                        _ => bytes,
                    };
                    let _ = copia.responder(id, &bytes);
                }));
                continue;
            }
            let enviado = match hecho {
                Ok(c) => {
                    bytes.extend_from_slice(&0i32.to_le_bytes());
                    bytes.extend_from_slice(&c.cuerpo.0);
                    canal.responder_con_manijas(p.id, &bytes, c.manijas).map_err(|e| e.error)
                }
                Err(f) => {
                    bytes = de_fallo(f);
                    canal.responder(p.id, &bytes)
                }
            };
            if let Err(e) = enviado
                && e != Error::ParCerrado
            {
                eprintln!("{}: no se pudo contestar: {} ({:?})", self.nombre, e.nombre(), e);
            }
        }
    }

    fn conectar(&mut self, de: u64, manijas: Vec<ManijaRecibida>, quien: &mut dyn Atender) -> R<Contestacion> {
        let canal = canal_adjunto(manijas)?;
        let nueva = self.agregar(canal)?;
        quien.abierta(self, nueva, Some(de));
        Ok(Contestacion::default())
    }
}

/// Cómo viaja un fallo en la contestación.
fn de_fallo(f: Fallo) -> Vec<u8> {
    let texto = if f.texto.is_empty() { String::from(f.error.nombre()) } else { f.texto };
    [&(-(f.error as i64) as i32).to_le_bytes()[..], texto.as_bytes()].concat()
}

/// La primera manija de una petición, que tiene que ser un canal.
pub fn canal_adjunto(manijas: Vec<ManijaRecibida>) -> R<Canal> {
    match manijas.into_iter().next() {
        Some(m) if m.tipo == Some(nv::interfaz::TipoObjeto::Canal) => Ok(Canal::desde_manija(m.manija)),
        _ => Err(Fallo::nuevo(Error::ArgumentoInvalido, "la petición no trae el canal que necesita")),
    }
}
