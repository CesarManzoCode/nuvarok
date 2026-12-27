//! XenStore: las claves compartidas con el anfitrión, por una página con dos
//! anillos de 1024 bytes y un canal de sucesos. Todo lo que llega se comprueba.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering, fence};

use biblioteca as nv;
use controlador::{Causa, Con, Fallo, espera};

const ANILLO: u32 = 1024;
const PEDIDOS: usize = 0;
const RESPUESTAS: usize = 1024;
const PEDIDOS_LEIDOS: usize = 2048;
const PEDIDOS_ESCRITOS: usize = 2052;
const RESPUESTAS_LEIDAS: usize = 2056;
const RESPUESTAS_ESCRITAS: usize = 2060;
const CABECERA: usize = 16;
const MAX_CARGA: usize = 4096;
const PLAZO_US: u64 = 5_000_000;
const MAX_SUCESOS: usize = 256;

pub const DIRECTORIO: u32 = 1;
pub const LEER: u32 = 2;
const VIGILAR: u32 = 4;
const DEJAR_DE_VIGILAR: u32 = 5;
const EMPEZAR: u32 = 6;
const TERMINAR: u32 = 7;
pub const ESCRIBIR: u32 = 11;
const SUCESO: u32 = 15;
const ERROR: u32 = 16;

pub struct Almacen {
    pagina: usize,
    puerto: u32,
    pedido: u32,
    /// Las vigilancias que dispararon: ruta y marca.
    pub sucesos: Vec<(String, String)>,
}

/// Cadenas separadas y terminadas en cero.
pub fn textos(d: &[u8]) -> impl Iterator<Item = String> + '_ {
    d.split(|&b| b == 0).filter(|t| !t.is_empty()).map(|t| String::from_utf8_lossy(t).into_owned())
}

fn juntar(partes: &[&str]) -> Vec<u8> {
    let mut d = Vec::new();
    for p in partes {
        d.extend_from_slice(p.as_bytes());
        d.push(0);
    }
    d
}

impl Almacen {
    /// `pagina` es la de XenStore mapeada y `puerto` el suyo.
    ///
    /// # Seguridad
    /// `pagina` son 4096 bytes mapeados para leer y escribir mientras exista.
    pub unsafe fn nuevo(pagina: usize, puerto: u32) -> Almacen {
        Almacen { pagina, puerto, pedido: 0, sucesos: Vec::new() }
    }

    fn indice(&self, d: usize) -> &AtomicU32 {
        // SEGURIDAD: dentro de la página y alineado; la comparte el anfitrión.
        unsafe { AtomicU32::from_ptr((self.pagina + d) as *mut u32) }
    }

    fn avisar(&self) -> Result<(), Fallo> {
        nv::anfitrion::xen_notificar(self.puerto).con("Anfitrion (avisar a XenStore)")
    }

    fn escribir_bytes(&mut self, datos: &[u8]) -> Result<(), Fallo> {
        let mut falta = datos;
        while !falta.is_empty() {
            let mut libre = 0;
            espera::exigir("lugar en el anillo de XenStore", PLAZO_US, || {
                let usado = self
                    .indice(PEDIDOS_ESCRITOS)
                    .load(Ordering::Relaxed)
                    .wrapping_sub(self.indice(PEDIDOS_LEIDOS).load(Ordering::Acquire));
                libre = ANILLO.saturating_sub(usado);
                libre > 0
            })?;
            let escritos = self.indice(PEDIDOS_ESCRITOS).load(Ordering::Relaxed);
            let cuanto = falta.len().min(libre as usize);
            for (i, &b) in falta.iter().take(cuanto).enumerate() {
                let en = (escritos.wrapping_add(i as u32) % ANILLO) as usize;
                // SEGURIDAD: dentro del anillo de pedidos.
                unsafe { ((self.pagina + PEDIDOS + en) as *mut u8).write_volatile(b) };
            }
            fence(Ordering::SeqCst);
            self.indice(PEDIDOS_ESCRITOS).store(escritos.wrapping_add(cuanto as u32), Ordering::Release);
            self.avisar()?;
            falta = &falta[cuanto..];
        }
        Ok(())
    }

    fn disponible(&self) -> u32 {
        self.indice(RESPUESTAS_ESCRITAS)
            .load(Ordering::Acquire)
            .wrapping_sub(self.indice(RESPUESTAS_LEIDAS).load(Ordering::Relaxed))
    }

    fn leer_bytes(&mut self, destino: &mut [u8]) -> Result<(), Fallo> {
        let mut hechos = 0;
        while hechos < destino.len() {
            espera::exigir("una respuesta de XenStore", PLAZO_US, || self.disponible() > 0)?;
            let hay = self.disponible();
            if hay > ANILLO {
                return Err(Fallo::protocolo("el anillo de XenStore dice tener más de lo que cabe"));
            }
            let leidos = self.indice(RESPUESTAS_LEIDAS).load(Ordering::Relaxed);
            let cuanto = (destino.len() - hechos).min(hay as usize);
            for (i, b) in destino.iter_mut().skip(hechos).take(cuanto).enumerate() {
                let en = (leidos.wrapping_add(i as u32) % ANILLO) as usize;
                // SEGURIDAD: dentro del anillo de respuestas.
                *b = unsafe { ((self.pagina + RESPUESTAS + en) as *const u8).read_volatile() };
            }
            fence(Ordering::SeqCst);
            self.indice(RESPUESTAS_LEIDAS).store(leidos.wrapping_add(cuanto as u32), Ordering::Release);
            self.avisar()?;
            hechos += cuanto;
        }
        Ok(())
    }

    /// Un mensaje entero: tipo, número de pedido y carga.
    fn mensaje(&mut self) -> Result<(u32, u32, Vec<u8>), Fallo> {
        let mut c = [0u8; CABECERA];
        self.leer_bytes(&mut c)?;
        let palabra = |i: usize| u32::from_le_bytes([c[i], c[i + 1], c[i + 2], c[i + 3]]);
        let (tipo, pedido, largo) = (palabra(0), palabra(4), palabra(12) as usize);
        if largo > MAX_CARGA {
            return Err(Fallo::protocolo(format!("un mensaje de XenStore de {} bytes", largo)));
        }
        let mut carga = alloc::vec![0u8; largo];
        self.leer_bytes(&mut carga)?;
        Ok((tipo, pedido, carga))
    }

    fn guardar_suceso(&mut self, carga: &[u8]) {
        let mut t = textos(carga);
        if let (Some(ruta), Some(marca)) = (t.next(), t.next())
            && self.sucesos.len() < MAX_SUCESOS
        {
            self.sucesos.push((ruta, marca));
        }
    }

    /// Recoge los sucesos que hayan llegado solos.
    pub fn recoger(&mut self) -> Result<(), Fallo> {
        while self.disponible() > 0 {
            let (tipo, _, carga) = self.mensaje()?;
            if tipo == SUCESO {
                self.guardar_suceso(&carga);
            }
        }
        Ok(())
    }

    /// Un pedido y su respuesta. El texto de un fallo de XenStore (`ENOENT`…)
    /// queda al final del mensaje del error.
    pub fn pedir(&mut self, tipo: u32, transaccion: u32, carga: &[u8]) -> Result<Vec<u8>, Fallo> {
        if carga.len() > MAX_CARGA {
            return Err(Fallo::nuevo(Causa::Argumento, "un pedido a XenStore de más de 4096 bytes"));
        }
        self.pedido = self.pedido.wrapping_add(1);
        let pedido = self.pedido;
        let mut m = Vec::with_capacity(CABECERA + carga.len());
        for v in [tipo, pedido, transaccion, carga.len() as u32] {
            m.extend_from_slice(&v.to_le_bytes());
        }
        m.extend_from_slice(carga);
        self.escribir_bytes(&m)?;
        for _ in 0..MAX_SUCESOS {
            let (llegado, numero, respuesta) = self.mensaje()?;
            if llegado == SUCESO {
                self.guardar_suceso(&respuesta);
            } else if numero != pedido {
                // Una respuesta vieja, de un pedido que venció.
                continue;
            } else if llegado == ERROR {
                let error = textos(&respuesta).next().unwrap_or_default();
                return Err(Fallo::nuevo(Causa::Rechazado, format!("XenStore: {}", error)));
            } else {
                return Ok(respuesta);
            }
        }
        Err(Fallo::protocolo("XenStore no contestó el pedido"))
    }

    /// El valor de una clave; `None` si no está.
    pub fn leer(&mut self, ruta: &str) -> Result<Option<String>, Fallo> {
        match self.pedir(LEER, 0, &juntar(&[ruta])) {
            Ok(v) => Ok(Some(String::from_utf8_lossy(&v).trim_end_matches('\0').into())),
            Err(f) if f.causa == Causa::Rechazado && f.texto.ends_with("ENOENT") => Ok(None),
            Err(f) => Err(f),
        }
    }

    pub fn listar(&mut self, ruta: &str) -> Result<Vec<String>, Fallo> {
        match self.pedir(DIRECTORIO, 0, &juntar(&[ruta])) {
            Ok(v) => Ok(textos(&v).collect()),
            Err(f) if f.causa == Causa::Rechazado && f.texto.ends_with("ENOENT") => Ok(Vec::new()),
            Err(f) => Err(f),
        }
    }

    /// Escribe varias claves en una transacción, repitiéndola si otro escribió.
    pub fn escribir(&mut self, pares: &[(String, &str)]) -> Result<(), Fallo> {
        for _ in 0..8 {
            let id = self.pedir(EMPEZAR, 0, &[0])?;
            let id = textos(&id).next().and_then(|t| t.parse::<u32>().ok());
            let id = id.ok_or_else(|| Fallo::protocolo("XenStore no dio el número de la transacción"))?;
            let mut escrito = Ok(());
            for (ruta, valor) in pares {
                let mut carga = juntar(&[ruta]);
                carga.extend_from_slice(valor.as_bytes());
                escrito = self.pedir(ESCRIBIR, id, &carga).map(drop);
                if escrito.is_err() {
                    break;
                }
            }
            let fin = if escrito.is_ok() { "T" } else { "F" };
            let terminado = self.pedir(TERMINAR, id, &juntar(&[fin]));
            escrito?;
            match terminado {
                Ok(_) => return Ok(()),
                Err(f) if f.texto.ends_with("EAGAIN") => continue,
                Err(f) => return Err(f),
            }
        }
        Err(Fallo::nuevo(Causa::Rechazado, "XenStore no dejó terminar la transacción"))
    }

    pub fn vigilar(&mut self, ruta: &str, marca: &str) -> Result<(), Fallo> {
        self.pedir(VIGILAR, 0, &juntar(&[ruta, marca])).map(drop)
    }

    pub fn dejar_de_vigilar(&mut self, ruta: &str, marca: &str) -> Result<(), Fallo> {
        self.pedir(DEJAR_DE_VIGILAR, 0, &juntar(&[ruta, marca])).map(drop)
    }
}
