//! El registro de sesiones: qué conexión es de quién y qué tiene levantado.
//! La identidad y lo levantado son de la sesión, no de la conexión: bajar o
//! vencer lo quita a todas a la vez.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::{Canal, Proceso};
use biblioteca::tiempo::{Duracion, Instante};
use comun::archivos::Credencial;

/// La sesión de la primera conexión y de las que salen de ella sin identificarse.
pub const SISTEMA: u64 = 0;
/// Sin claves malas en este tiempo, se empieza a contar de nuevo.
const OLVIDO_DE_FALLOS: Duracion = Duracion::desde_s(3600);
const ESPERA_MAXIMA_S: u64 = 900;

/// Lo entregado con una protección abierta, para retirarlo.
#[derive(Default)]
pub struct Dado {
    /// Claves de las conexiones con `archivos`.
    pub archivos: Vec<u64>,
    /// La conexión con `usuarios` (una copia de la entregada) y la de `archivos`
    /// de esa sesión, que vive hasta salir.
    pub usuarios: Vec<(usuarios::Cliente, archivos::Cliente)>,
    /// Procesos con protecciones de la base levantadas, por su identificador.
    pub procesos: Vec<(u64, Proceso)>,
    /// Lo que mantiene viva cada conexión con una unidad, con las protecciones que
    /// pidió. Al soltarlo, `disco` la quita en cuanto acabe lo que tenga a medias:
    /// cortar una grabación arruina el disco.
    pub unidades: Vec<(u32, Canal)>,
    /// Los avisos de `VIGIA`: las protecciones de cada uno y el extremo que se
    /// cierra cuando dejen de estar abiertas.
    pub vigias: Vec<(u32, Canal)>,
}

pub struct Sesion {
    pub persona: String,
    pub dueno: bool,
    /// La sesión de entrada en `usuarios` y su número de usuario.
    entrada: Option<(u64, u32)>,
    /// Con qué permisos ve los archivos la persona.
    pub credencial: Option<Credencial>,
    conexiones: usize,
    pub levantadas: u32,
    /// `INFINITO` si no vence.
    pub vence: Instante,
    fallos: u32,
    espera_hasta: Instante,
    ultimo_fallo: Instante,
    pub dado: Dado,
}

impl Sesion {
    fn nueva(persona: &str, dueno: bool, entrada: Option<(u64, u32)>) -> Sesion {
        Sesion {
            persona: String::from(persona),
            dueno,
            entrada,
            credencial: None,
            conexiones: 0,
            levantadas: 0,
            vence: Instante::INFINITO,
            fallos: 0,
            espera_hasta: Instante::desde_ns(0),
            ultimo_fallo: Instante::desde_ns(0),
            dado: Dado::default(),
        }
    }

    /// Lo que falta para que se acepte otra clave.
    pub fn espera_restante(&self) -> Option<Duracion> {
        let ahora = Instante::ahora();
        (self.espera_hasta > ahora).then(|| self.espera_hasta.duracion_desde(ahora))
    }

    /// Anota una clave mala. Desde `intentos` fallos pone la espera, que se
    /// duplica con cada uno de más (el criterio de `usuarios`).
    pub fn clave_mala(&mut self, intentos: u32, espera_s: u64) {
        let ahora = Instante::ahora();
        if self.fallos != 0 && ahora.duracion_desde(self.ultimo_fallo) > OLVIDO_DE_FALLOS {
            self.fallos = 0;
        }
        self.fallos = self.fallos.saturating_add(1);
        self.ultimo_fallo = ahora;
        if self.fallos >= intentos {
            let exceso = (self.fallos - intentos).min(20);
            let segundos = espera_s.saturating_mul(1 << exceso).min(ESPERA_MAXIMA_S);
            self.espera_hasta = ahora.mas(Duracion::desde_s(segundos));
        }
    }

    pub fn clave_buena(&mut self) {
        self.fallos = 0;
        self.espera_hasta = Instante::desde_ns(0);
    }
}

pub struct Sesiones {
    /// Conexión → (sesión, identificador del extremo que tiene el ancla).
    conexiones: BTreeMap<u64, (u64, u64)>,
    sesiones: BTreeMap<u64, Sesion>,
    siguiente: u64,
}

impl Sesiones {
    pub fn nuevas() -> Sesiones {
        let mut sesiones = BTreeMap::new();
        sesiones.insert(SISTEMA, Sesion::nueva("sistema", false, None));
        Sesiones { conexiones: BTreeMap::new(), sesiones, siguiente: SISTEMA + 1 }
    }

    /// Una conexión nueva, en la sesión de la que salió.
    pub fn abrir(&mut self, conexion: u64, extremo: u64, de: Option<u64>) {
        let sesion = de.map_or(SISTEMA, |d| self.de(d));
        if let Some(s) = self.sesiones.get_mut(&sesion) {
            s.conexiones += 1;
        }
        self.conexiones.insert(conexion, (sesion, extremo));
    }

    pub fn de(&self, conexion: u64) -> u64 {
        self.conexiones.get(&conexion).map_or(SISTEMA, |c| c.0)
    }

    pub fn por_extremo(&self, extremo: u64) -> Option<u64> {
        self.conexiones.iter().find(|(_, c)| c.1 == extremo).map(|(k, _)| *k)
    }

    pub fn sesion(&mut self, id: u64) -> &mut Sesion {
        self.sesiones.entry(id).or_insert_with(|| Sesion::nueva("desconocido", false, None))
    }

    pub fn ids(&self) -> Vec<u64> {
        self.sesiones.keys().copied().collect()
    }

    /// Quita a `sesion` una conexión; devuelve la sesión si era la última.
    fn soltar(&mut self, sesion: u64) -> Option<Sesion> {
        let s = self.sesiones.get_mut(&sesion)?;
        s.conexiones = s.conexiones.saturating_sub(1);
        if s.conexiones == 0 && sesion != SISTEMA {
            return self.sesiones.remove(&sesion);
        }
        None
    }

    /// Pasa la conexión a la sesión de esa entrada en `usuarios`: la que ya
    /// haya de ella o una nueva.
    pub fn identificar(&mut self, conexion: u64, persona: &str, dueno: bool, entrada: (u64, u32)) -> Option<Sesion> {
        let ya = self.sesiones.iter().find(|(_, s)| s.entrada == Some(entrada) && s.persona == persona).map(|(k, _)| *k);
        let id = ya.unwrap_or_else(|| {
            let id = self.siguiente;
            self.siguiente += 1;
            self.sesiones.insert(id, Sesion::nueva(persona, dueno, Some(entrada)));
            id
        });
        let c = self.conexiones.get_mut(&conexion)?;
        let anterior = core::mem::replace(&mut c.0, id);
        self.sesion(id).conexiones += 1;
        self.soltar(anterior)
    }

    pub fn cerrar(&mut self, conexion: u64) -> Option<Sesion> {
        let (sesion, _) = self.conexiones.remove(&conexion)?;
        self.soltar(sesion)
    }

    /// Cuándo vence lo primero que hay levantado.
    pub fn proximo_vencimiento(&self) -> Instante {
        self.sesiones.values().filter(|s| s.levantadas != 0).map(|s| s.vence).min().unwrap_or(Instante::INFINITO)
    }

    pub fn vencidas(&self) -> Vec<u64> {
        self.sesiones.iter().filter(|(_, s)| s.levantadas != 0 && s.vence.vencido()).map(|(k, _)| *k).collect()
    }
}
