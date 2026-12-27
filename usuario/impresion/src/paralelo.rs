//! Las impresoras de puerto paralelo. El puerto es de la familia `periferico` y lo
//! presta el servicio `buses`: se toma solo mientras se imprime o se pregunta, para
//! no quitárselo a los demás programas.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use core::sync::atomic::{AtomicBool, Ordering};

use biblioteca as nv;
use buses::periferico::Cliente as Perifericos;
use controlador::familias::periferico::{Clase, EstadoParalelo, ModoParalelo, PuertoParalelo};
use nv::sinc::Mutex;
use nv::tiempo::{Duracion, Instante};

use crate::documento::Salida;
use crate::flujo::Flujo;

/// Lo que se le da a cada escritura antes de mirar por qué no avanza.
const PASO_MS: u32 = 2000;
/// Sin que la impresora tome ni un byte durante esto, el trabajo se da por perdido.
const SIN_AVANCE: Duracion = Duracion::desde_s(1800);
const PLAZO_ID_MS: u32 = 2000;
/// Lo que se escribe de una vez.
const TROZO: usize = 4096;

/// Un puerto con una impresora detrás.
pub struct Puerto {
    pub nombre: String,
    perifericos: Arc<Mutex<Perifericos>>,
}

/// Lo que dice el puerto de lo que hay enchufado.
pub struct Hallada {
    /// La identificación IEEE 1284; vacía si es una impresora que no la da.
    pub identificacion: String,
}

fn problema_de(e: &EstadoParalelo) -> Option<&'static str> {
    if e.sin_papel {
        Some("sin papel")
    } else if e.error {
        Some("con un error (mire la impresora)")
    } else if !e.seleccionado {
        Some("fuera de línea")
    } else {
        None
    }
}

impl Puerto {
    pub fn nuevo(nombre: String, perifericos: Arc<Mutex<Perifericos>>) -> Puerto {
        Puerto { nombre, perifericos }
    }

    /// Lo toma; se suelta al tirar lo devuelto.
    pub fn abrir(&self) -> Result<Abierto, String> {
        let puerto = self
            .perifericos
            .tomar()
            .paralelo(&self.nombre)
            .map_err(|f| format!("no se pudo abrir el puerto {}: {}", self.nombre, f))?;
        Ok(Abierto { puerto: Box::new(puerto), espera: Duracion::desde_s(5) })
    }

    /// Si hay una impresora: la que se identifica o, si no, la que está en línea.
    pub fn mirar(&self) -> Result<Option<Hallada>, String> {
        let a = self.abrir()?;
        match a.puerto.identificacion(PLAZO_ID_MS) {
            Ok(id) if !id.trim().is_empty() => Ok(Some(Hallada { identificacion: id })),
            _ => {
                let e = a.puerto.estado().map_err(|f| format!("el puerto {}: {}", self.nombre, f))?;
                Ok((problema_de(&e).is_none()).then(|| Hallada { identificacion: String::new() }))
            }
        }
    }

    /// Las líneas de estado en palabras.
    pub fn describir(abierto: &Abierto) -> String {
        match abierto.puerto.estado() {
            Ok(e) => format!(
                "papel: {}\nseleccionada: {}\nerror: {}\n",
                if e.sin_papel { "falta" } else { "hay" },
                if e.seleccionado { "sí" } else { "no" },
                if e.error { "sí" } else { "no" }
            ),
            Err(f) => format!("estado del puerto: {}\n", f),
        }
    }
}

pub struct Abierto {
    puerto: Box<dyn PuertoParalelo>,
    espera: Duracion,
}

impl Abierto {
    /// Manda `datos` enteros. `avisar` recibe por qué está parada, si lo está.
    pub fn mandar(&self, datos: &[u8], cancelado: &AtomicBool, avisar: &mut dyn FnMut(&str)) -> Result<(), String> {
        let mut hecho = 0usize;
        let mut limite = Instante::ahora().mas(SIN_AVANCE);
        while hecho < datos.len() {
            if cancelado.load(Ordering::Acquire) {
                let _ = self.puerto.reiniciar();
                return Err(String::from("cancelado"));
            }
            let trozo = datos.get(hecho..datos.len().min(hecho.saturating_add(TROZO))).unwrap_or(&[]);
            let n = self.puerto.escribir(trozo, PASO_MS).map_err(|f| format!("al escribir en el puerto: {}", f))?;
            if n > 0 {
                hecho = hecho.saturating_add(n.min(trozo.len()));
                limite = Instante::ahora().mas(SIN_AVANCE);
                continue;
            }
            if let Some(p) = self.puerto.estado().ok().as_ref().and_then(problema_de) {
                avisar(p);
            }
            if limite.vencido() {
                return Err(String::from("la impresora no aceptó datos en media hora"));
            }
            nv::hilo::dormir(Duracion::desde_ms(100));
        }
        Ok(())
    }

    fn milisegundos(&self) -> u32 {
        u32::try_from(self.espera.como_ms()).unwrap_or(u32::MAX)
    }
}

/// Para preguntarle el estado: se escribe en modo compatible y se lee en nibble.
impl Flujo for Abierto {
    fn leer(&mut self, destino: &mut [u8]) -> Result<usize, String> {
        let limite = Instante::ahora().mas(self.espera);
        self.puerto.fijar_modo(ModoParalelo::Nibble).map_err(|f| format!("no contesta por el puerto: {}", f))?;
        let leido = loop {
            match self.puerto.leer(destino, self.milisegundos()) {
                Ok(0) if !limite.vencido() => nv::hilo::dormir(Duracion::desde_ms(50)),
                Ok(0) => break Err(String::from("la impresora no contestó a tiempo")),
                Ok(n) => break Ok(n),
                Err(f) => break Err(format!("al leer del puerto: {}", f)),
            }
        };
        self.puerto.fijar_modo(ModoParalelo::Compatible).map_err(|f| format!("al volver al modo compatible: {}", f))?;
        leido
    }

    fn escribir(&mut self, datos: &[u8]) -> Result<(), String> {
        let ms = self.milisegundos();
        let n = self.puerto.escribir(datos, ms).map_err(|f| format!("al escribir en el puerto: {}", f))?;
        if n < datos.len() {
            return Err(String::from("la impresora no tomó la pregunta"));
        }
        Ok(())
    }

    fn plazo(&mut self, espera: Duracion) {
        self.espera = espera;
    }
}

/// La salida de un trabajo.
pub struct Envio<'a> {
    pub abierto: &'a Abierto,
    pub cancelado: &'a AtomicBool,
    pub avisar: &'a mut dyn FnMut(&str),
}

impl Salida for Envio<'_> {
    fn poner(&mut self, datos: &[u8]) -> Result<(), String> {
        self.abierto.mandar(datos, self.cancelado, self.avisar)
    }
}

/// Vigila los puertos que haya: `puesto` recibe cada uno con impresora y `quitado`,
/// los que se van. Vuelve cuando `buses` cierra.
pub fn vigilar(
    canal: nv::Canal,
    mut puesto: impl FnMut(Puerto, Hallada),
    mut quitado: impl FnMut(&str),
) -> Result<(), String> {
    let perifericos = Arc::new(Mutex::new(Perifericos::nuevo(canal)));
    let cambios = perifericos.tomar().cambios().map_err(|f| format!("sin avisos de puertos: {}", f))?;
    let mut probar = |nombre: &str| {
        let puerto = Puerto::nuevo(String::from(nombre), perifericos.clone());
        match puerto.mirar() {
            Ok(Some(h)) => puesto(puerto, h),
            Ok(None) => {}
            Err(e) => nv::eprintln!("impresion: {}", e),
        }
    };
    let hay = perifericos.tomar().listar().map_err(|f| format!("no se pudieron listar los puertos: {}", f))?;
    for e in hay.iter().filter(|e| e.clase == Clase::Paralelo && !e.ocupada && !e.negada) {
        probar(&e.nombre);
    }
    loop {
        let m = match cambios.esperar_mensaje(Instante::ahora().mas(Duracion::desde_s(3600)).plazo()) {
            Ok(m) => m,
            Err(nv::Error::PlazoVencido) => continue,
            Err(e) => return Err(format!("se perdió el aviso de puertos: {}", e.nombre())),
        };
        let texto = String::from_utf8_lossy(&m.datos);
        let mut campos = texto.split_whitespace();
        if let (Some(signo), Some(nombre), Some("paralelo")) = (campos.next(), campos.next(), campos.next()) {
            match signo {
                "+" => probar(nombre),
                "-" => quitado(nombre),
                _ => {}
            }
        }
    }
}
