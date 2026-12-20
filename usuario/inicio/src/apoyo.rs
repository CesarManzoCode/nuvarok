//! Utilidades comunes de las pruebas: plazos, hilos con límite de espera,
//! mapeos con dueño y formato de datos.

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use core::fmt::Write;
use core::ptr;

use biblioteca as nv;
use nv::hilo::{self, HiloUnido};
use nv::interfaz::senales;
use nv::sinc::Mutex;
use nv::tiempo::{self, Duracion};
use nv::{Error, Manija, Memoria};

use crate::informe::{Con, Falla};

/// Instante monotónico absoluto en nanosegundos.
pub type Plazo = i64;

/// Plazo que vence dentro de `ms` milisegundos.
pub fn plazo_ms(ms: u64) -> Plazo {
    tiempo::plazo_en(Duracion::desde_ms(ms))
}

/// Nanosegundos (posiblemente negativos) como duración no negativa.
pub fn duracion_ns(ns: i64) -> Duracion {
    Duracion::desde_ns(ns.max(0) as u64)
}

/// Espera señales de un objeto reintentando si un aviso interrumpe la espera.
pub fn esperar_senal(manija: &Manija, mascara: u32, ms: u64) -> Result<u32, Error> {
    let plazo = plazo_ms(ms);
    loop {
        match manija.esperar(mascara, plazo) {
            Err(Error::Interrumpido) => continue,
            otro => return otro,
        }
    }
}

/// Une un hilo esperando a lo más `ms` milisegundos; si no termina lo
/// desprende y devuelve la falla.
pub fn unir(hilo: HiloUnido, ms: u64) -> Result<i64, Falla> {
    match esperar_senal(hilo.hilo(), senales::TERMINADO, ms) {
        Ok(_) => hilo.unir().en("HiloUnido::unir"),
        Err(Error::PlazoVencido) => {
            hilo.desprender();
            Err(Falla::texto(format!("el hilo no terminó en {} ms", ms)))
        }
        Err(e) => {
            hilo.desprender();
            Err(Falla::con_error("esperando el fin de un hilo", e))
        }
    }
}

/// Un hilo que sigue corriendo mientras la prueba hace otra cosa; su
/// resultado se recoge con `esperar`.
pub struct EnSegundoPlano<T> {
    hilo: HiloUnido,
    caja: Arc<Mutex<Option<T>>>,
}

impl<T> EnSegundoPlano<T> {
    /// Espera a lo más `ms` milisegundos a que el hilo termine y devuelve lo
    /// que dejó.
    pub fn esperar(self, ms: u64) -> Result<T, Falla> {
        unir(self.hilo, ms)?;
        let valor = self.caja.tomar().take();
        valor.ok_or_else(|| Falla::texto("el hilo terminó sin dejar resultado"))
    }
}

/// Lanza `f` en un hilo y vuelve enseguida.
pub fn en_segundo_plano<T: Send + 'static>(
    nombre: &str,
    f: impl FnOnce() -> T + Send + 'static,
) -> Result<EnSegundoPlano<T>, Falla> {
    let caja: Arc<Mutex<Option<T>>> = Arc::new(Mutex::new(None));
    let destino = Arc::clone(&caja);
    let hilo = hilo::lanzar(nombre, move || {
        let valor = f();
        *destino.tomar() = Some(valor);
        0
    })
    .en("HiloCrear")?;
    Ok(EnSegundoPlano { hilo, caja })
}

/// Corre `f` en un hilo y devuelve su resultado, esperando a lo más `ms`.
pub fn en_hilo<T: Send + 'static>(
    nombre: &str,
    ms: u64,
    f: impl FnOnce() -> T + Send + 'static,
) -> Result<T, Falla> {
    en_segundo_plano(nombre, f)?.esperar(ms)
}

/// Mapeo de un objeto de memoria en este proceso; se desmapea al soltarlo.
pub struct Mapeo {
    direccion: usize,
    largo: usize,
}

impl Mapeo {
    pub fn de(memoria: &Memoria, largo: usize, permisos: u32) -> Result<Mapeo, Falla> {
        let direccion = nv::memoria::mapear(memoria, 0, largo, permisos).en("EspacioMapear")?;
        Ok(Mapeo { direccion, largo })
    }

    pub fn direccion(&self) -> usize {
        self.direccion
    }

    pub fn largo(&self) -> usize {
        self.largo
    }

    fn comprobar(&self, desplazamiento: usize) -> Result<usize, Falla> {
        if desplazamiento < self.largo {
            Ok(self.direccion + desplazamiento)
        } else {
            Err(Falla::texto(format!(
                "desplazamiento {} fuera de un mapeo de {} bytes",
                desplazamiento, self.largo
            )))
        }
    }

    /// Lee un byte (el mapeo debe permitir leer).
    pub fn leer_u8(&self, desplazamiento: usize) -> Result<u8, Falla> {
        let direccion = self.comprobar(desplazamiento)?;
        // SEGURIDAD: la dirección está dentro de un mapeo de este proceso
        // que vive mientras viva `self` y que permite leer.
        Ok(unsafe { ptr::read_volatile(direccion as *const u8) })
    }

    /// Escribe un byte (el mapeo debe permitir escribir).
    pub fn escribir_u8(&self, desplazamiento: usize, valor: u8) -> Result<(), Falla> {
        let direccion = self.comprobar(desplazamiento)?;
        // SEGURIDAD: la dirección está dentro de un mapeo de este proceso
        // que vive mientras viva `self` y que permite escribir.
        unsafe { ptr::write_volatile(direccion as *mut u8, valor) };
        Ok(())
    }

    /// Llena todo el mapeo con un valor.
    pub fn llenar(&self, valor: u8) {
        for i in 0..self.largo {
            // SEGURIDAD: `i < largo`, dentro del mapeo escribible propio.
            unsafe { ptr::write_volatile((self.direccion + i) as *mut u8, valor) };
        }
    }

    /// Cuántos bytes del mapeo valen `valor`.
    pub fn contar(&self, valor: u8) -> usize {
        let mut cuenta = 0;
        for i in 0..self.largo {
            // SEGURIDAD: `i < largo`, dentro del mapeo legible propio.
            if unsafe { ptr::read_volatile((self.direccion + i) as *const u8) } == valor {
                cuenta += 1;
            }
        }
        cuenta
    }
}

impl Drop for Mapeo {
    fn drop(&mut self) {
        // SEGURIDAD: el mapeo es de este valor; nadie conserva punteros a él
        // más allá de su vida. Si falla, el mapeo simplemente queda.
        let _ = unsafe { nv::memoria::desmapear(self.direccion, self.largo) };
    }
}

/// Bytes en hexadecimal separados por espacios.
pub fn hex(bytes: &[u8]) -> String {
    let mut texto = String::with_capacity(bytes.len() * 3);
    for (i, b) in bytes.iter().enumerate() {
        if i > 0 {
            texto.push(' ');
        }
        let _ = write!(texto, "{:02x}", b);
    }
    texto
}

/// Bytes como MiB con un decimal.
pub fn mib(bytes: u64) -> String {
    format!("{}.{} MiB", bytes >> 20, ((bytes & 0xf_ffff) * 10) >> 20)
}

/// Redondea hacia arriba a páginas de 4 KiB.
pub fn paginas(bytes: u64) -> u64 {
    bytes.saturating_add(4095) & !4095
}
