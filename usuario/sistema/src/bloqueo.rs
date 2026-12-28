//! La sesión bloqueada. La guarda `sistema`: mientras dure no da programas ni
//! conexiones de esa sesión y la consola no muestra lo suyo, esté o no el
//! escritorio. El escritorio solo pinta lo que se le dice (`entorno::bloqueo`).

use alloc::string::String;
use alloc::vec::Vec;

use entorno::Tecla;
use entorno::bloqueo::Aviso;
use entorno::terminal::tecla;
use nv::print;

use biblioteca as nv;
use nv::tiempo::Instante;

use crate::pantalla::LIMPIAR;

/// Caracteres de contraseña como mucho; con ese sitio de entrada no se copia al
/// crecer.
const MAXIMO: usize = 256;

/// La lectura de huella que corre junto a la contraseña, por su propia conexión
/// con `usuarios`: al soltarse el bloqueo se cierra y el servicio la abandona.
pub struct Lectura {
    pub usuarios: usuarios::Cliente,
    /// Cuándo volver a preguntar cómo va.
    pub proxima: Instante,
}

pub struct Bloqueo {
    /// La huella que se está leyendo, si la hay.
    pub huella: Option<Lectura>,
    /// La cuenta no entra con huella o el lector no sirve: no se vuelve a
    /// preguntar al teclear.
    pub sin_huella: bool,
    /// Cuándo pedir la lectura que quedó aplazada.
    pub huella_en: Option<Instante>,
    pub sesion: u32,
    pub persona: String,
    clave: Vec<char>,
    pub mensaje: String,
    /// Los programas suyos que terminaron mientras: se atienden al abrir.
    pub aplazados: Vec<u64>,
}

impl Bloqueo {
    pub fn nuevo(sesion: u32, persona: String) -> Bloqueo {
        Bloqueo {
            huella: None,
            sin_huella: false,
            huella_en: None,
            sesion,
            persona,
            clave: Vec::with_capacity(MAXIMO),
            mensaje: String::new(),
            aplazados: Vec::new(),
        }
    }

    /// Cancela la lectura en curso y la aplazada.
    pub fn soltar_huella(&mut self) {
        self.huella_en = None;
        if let Some(h) = self.huella.take() {
            // Si ya terminó, no hay nada que cancelar.
            let _ = h.usuarios.huella_cancelar();
        }
    }

    /// Cuándo hay que volver a atender la huella.
    pub fn plazo_huella(&self) -> Option<Instante> {
        self.huella.as_ref().map(|h| h.proxima).into_iter().chain(self.huella_en).min_by_key(|i| i.plazo())
    }

    /// Con Enter entrega lo escrito, para comprobarlo.
    pub fn tecla(&mut self, t: &Tecla) -> Option<Vec<u8>> {
        if t.es_entrar() {
            let mut texto = String::with_capacity(self.clave.iter().map(|c| c.len_utf8()).sum());
            texto.extend(self.clave.iter());
            self.olvidar();
            return Some(texto.into_bytes());
        }
        if t.codigo == tecla::ESCAPE || t.es_ctrl('c') {
            self.olvidar();
            self.mensaje.clear();
        } else if t.codigo == tecla::RETROCESO {
            self.clave.pop();
        } else if let (Some(c), false, false) = (t.caracter, t.ctrl, t.alt)
            && !c.is_control()
            && self.clave.len() < MAXIMO
        {
            self.clave.push(c);
        }
        None
    }

    fn olvidar(&mut self) {
        for c in &mut self.clave {
            // SEGURIDAD: referencia válida y exclusiva; volátil para que no se
            // omita por no leerse después.
            unsafe { core::ptr::write_volatile(c, '\0') };
        }
        self.clave.clear();
    }

    pub fn aviso(&self) -> Aviso {
        Aviso::Bloqueada { persona: self.persona.clone(), puntos: self.clave.len() as u32, mensaje: self.mensaje.clone() }
    }

    /// En la consola, en lugar de todo lo demás.
    pub fn pintar(&self) {
        print!("{}Bloqueado: {}\n{}\nContraseña: ", LIMPIAR, self.persona, self.mensaje);
        for _ in &self.clave {
            print!("*");
        }
    }
}
