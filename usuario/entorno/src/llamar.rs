//! El lado del cliente: una petición es la operación (`u32`) y su cuerpo; la
//! respuesta, el estado (`i32`: 0 o `-(Error)`) y su cuerpo, o el texto
//! completo del fallo (D-035).

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;
use core::sync::atomic::{AtomicU32, Ordering};

use biblioteca as nv;
use nv::canal::{ManijaRecibida, Mensaje};
use nv::interfaz::{Instante, MANIJA_DUPLICAR, ManijaEnMensaje, TipoObjeto, derechos};
use nv::manija::tipo_desde_u32;
use nv::sinc::Mutex;
use nv::tiempo::{Duracion, plazo_en};
use nv::{Canal, Error, Manija, llamada};

use crate::codec::{Escritor, Lector};

/// Operación que atiende `servidor` por su cuenta en todos los servicios:
/// abre otra conexión, con la identidad de esta, por el canal adjunto.
pub const CONECTAR: u32 = 0xffff_0001;
/// Bytes que caben en una respuesta.
pub const MAX_RESPUESTA: usize = 60 * 1024;

/// Por qué falló una operación: el error y todo lo que dijo el servicio.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fallo {
    pub error: Error,
    pub texto: String,
}

impl Fallo {
    pub fn nuevo(error: Error, texto: impl Into<String>) -> Fallo {
        Fallo { error, texto: texto.into() }
    }
}

impl From<Error> for Fallo {
    fn from(error: Error) -> Fallo {
        Fallo { error, texto: String::new() }
    }
}

impl fmt::Display for Fallo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.texto.is_empty() {
            f.write_str(self.error.nombre())
        } else {
            f.write_str(&self.texto)
        }
    }
}

pub type R<T> = Result<T, Fallo>;

/// Deja en cero un búfer que llevó una clave, también su parte sin usar, y lo
/// vacía.
pub fn borrar(datos: &mut Vec<u8>) {
    datos.clear();
    for b in datos.spare_capacity_mut() {
        // SEGURIDAD: `b` es una posición reservada del búfer, válida para
        // escribir; volátil para que el compilador no la quite.
        unsafe { core::ptr::write_volatile(b, core::mem::MaybeUninit::new(0)) };
    }
}

/// Lo que devuelve un servicio.
#[derive(Debug, Default)]
pub struct Vuelta {
    pub cuerpo: Vec<u8>,
    pub manijas: Vec<ManijaRecibida>,
}

impl Vuelta {
    pub fn lector(&self) -> Lector<'_> {
        Lector(&self.cuerpo)
    }

    /// La primera manija, si es un canal.
    pub fn canal(self) -> R<Canal> {
        match self.manijas.into_iter().next() {
            Some(m) if m.tipo == Some(TipoObjeto::Canal) => Ok(Canal::desde_manija(m.manija)),
            _ => Err(Fallo::nuevo(Error::FormatoInvalido, "la respuesta no trae el canal prometido")),
        }
    }
}

/// Una petición mandada sin esperar su respuesta.
#[derive(Clone, Copy, Debug)]
pub struct Pendiente {
    txid: u32,
    plazo: Instante,
}

/// Una conexión con un servicio.
pub struct Conexion {
    canal: Canal,
    pub espera: Duracion,
    /// El búfer de las respuestas, que se reutiliza: uno de `MAX_RESPUESTA` es
    /// un mapeo de memoria aparte en cada petición.
    recibo: Mutex<Vec<u8>>,
    /// Número de la última petición sin espera. Sin el bit 31, que es de los
    /// que pone el núcleo: así su respuesta queda en la cola del canal.
    numero: AtomicU32,
}

impl fmt::Debug for Conexion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Conexion").field("canal", &self.canal).field("espera", &self.espera).finish_non_exhaustive()
    }
}

/// El cuerpo de una respuesta (estado y lo que sigue) como resultado.
fn contestado(mut datos: Vec<u8>, manijas: Vec<ManijaRecibida>) -> R<Vuelta> {
    let estado = Lector(&datos).i32()?;
    datos.drain(..4);
    if estado == 0 {
        return Ok(Vuelta { cuerpo: datos, manijas });
    }
    Err(Fallo {
        error: Error::desde_codigo(i64::from(estado)).unwrap_or(Error::FormatoInvalido),
        texto: String::from_utf8_lossy(&datos).into_owned(),
    })
}

impl Conexion {
    pub fn nueva(canal: Canal) -> Conexion {
        Conexion { canal, espera: Duracion::desde_s(60), recibo: Mutex::new(Vec::new()), numero: AtomicU32::new(0) }
    }

    pub fn canal(&self) -> &Canal {
        &self.canal
    }

    pub fn en_canal(self) -> Canal {
        self.canal
    }

    /// El mensaje de una petición: el identificador, la operación y el cuerpo.
    fn mensaje(txid: u32, operacion: u32, cuerpo: &Escritor) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(8 + cuerpo.0.len());
        bytes.extend_from_slice(&txid.to_le_bytes());
        bytes.extend_from_slice(&operacion.to_le_bytes());
        bytes.extend_from_slice(&cuerpo.0);
        bytes
    }

    pub fn pedir(&self, operacion: u32, cuerpo: &Escritor, adjuntas: &[&Manija]) -> R<Vuelta> {
        // El identificador lo pone el núcleo.
        let envio = Self::mensaje(0, operacion, cuerpo);
        let entradas: Vec<ManijaEnMensaje> = adjuntas
            .iter()
            .map(|m| ManijaEnMensaje { manija: m.en_bruto(), operacion: MANIJA_DUPLICAR, derechos: derechos::MISMOS, tipo: 0 })
            .collect();
        // Con otro hilo usándolo, esta petición lleva uno suyo.
        let mut recibo = self.recibo.intentar_tomar().map(|mut b| core::mem::take(&mut *b)).unwrap_or_default();
        recibo.resize(MAX_RESPUESTA + 4, 0);
        let mut manijas = [ManijaEnMensaje::default(); 16];
        let hecho = llamada::canal_llamar(self.canal.en_bruto(), &envio, &entradas, &mut recibo, &mut manijas, plazo_en(self.espera));
        let mut largo = 0;
        let respuesta = match hecho {
            Err(e) => Err(Fallo::from(e.error)),
            Ok((n, m)) => {
                largo = n.min(recibo.len());
                let recibidas: Vec<ManijaRecibida> = manijas
                    .iter()
                    .take(m)
                    .map(|m| ManijaRecibida {
                        // SEGURIDAD: el núcleo acaba de crear esta manija en
                        // este proceso para este mensaje y nadie más la conoce.
                        manija: unsafe { Manija::desde_bruto(m.manija) },
                        tipo: tipo_desde_u32(m.tipo),
                        derechos: m.derechos,
                    })
                    .collect();
                recibo
                    .get(4..largo)
                    .ok_or_else(|| Fallo::from(Error::FormatoInvalido))
                    .and_then(|d| contestado(d.to_vec(), recibidas))
            }
        };
        // Lo recibido no se queda en el búfer que se guarda.
        recibo[..largo].fill(0);
        if let Some(mut b) = self.recibo.intentar_tomar() {
            *b = recibo;
        }
        respuesta
    }

    /// Manda una petición sin manijas y sigue; la respuesta se recoge con
    /// `mirar` cuando el canal tenga algo que leer.
    pub fn enviar(&self, operacion: u32, cuerpo: &Escritor) -> R<Pendiente> {
        let txid = self.numero.fetch_add(1, Ordering::Relaxed).wrapping_add(1) & 0x7fff_ffff;
        self.canal.escribir(&Self::mensaje(txid, operacion, cuerpo))?;
        Ok(Pendiente { txid, plazo: plazo_en(self.espera) })
    }

    /// La respuesta de `p` sin su identificador; `None` si todavía no llegó.
    /// Con `esperar`, duerme hasta que llegue o venza su plazo.
    pub fn mirar_mensaje(&self, p: &Pendiente, esperar: bool) -> Option<R<Mensaje>> {
        loop {
            let leido = if esperar { self.canal.esperar_mensaje(p.plazo) } else { self.canal.leer() };
            match leido {
                Ok(mut m) if m.datos.get(..4) == Some(&p.txid.to_le_bytes()[..]) => {
                    m.datos.drain(..4);
                    return Some(Ok(m));
                }
                // La de una petición que ya se dio por perdida.
                Ok(_) => {}
                Err(Error::DebeEsperar) => {
                    return (plazo_en(Duracion::CERO) >= p.plazo).then(|| Err(Error::PlazoVencido.into()));
                }
                Err(e) => return Some(Err(e.into())),
            }
        }
    }

    /// Como `mirar_mensaje`, ya entendida como la de `pedir`; sin esperar.
    pub fn mirar(&self, p: &Pendiente) -> Option<R<Vuelta>> {
        Some(self.mirar_mensaje(p, false)?.and_then(|m| contestado(m.datos, m.manijas)))
    }

    /// Como `pedir`, sin manijas ni respuesta, para cuerpos con claves: las
    /// copias que se hacen para enviarlos quedan en cero.
    pub fn pedir_secreto(&self, operacion: u32, mut cuerpo: Escritor) -> R<()> {
        // Los primeros 4 bytes son el identificador de transacción del núcleo.
        let mut envio = Vec::with_capacity(8 + cuerpo.0.len());
        envio.extend_from_slice(&[0; 4]);
        envio.extend_from_slice(&operacion.to_le_bytes());
        envio.extend_from_slice(&cuerpo.0);
        borrar(&mut cuerpo.0);
        let mut recibo = alloc::vec![0u8; MAX_RESPUESTA + 4];
        let r = llamada::canal_llamar(self.canal.en_bruto(), &envio, &[], &mut recibo, &mut [], plazo_en(self.espera));
        borrar(&mut envio);
        let (n, _) = r.map_err(|e| Fallo::from(e.error))?;
        let datos = recibo.get(4..n).ok_or(Error::FormatoInvalido)?;
        let estado = Lector(datos).i32()?;
        if estado == 0 {
            return Ok(());
        }
        Err(Fallo {
            error: Error::desde_codigo(i64::from(estado)).unwrap_or(Error::FormatoInvalido),
            texto: String::from_utf8_lossy(&datos[4..]).into_owned(),
        })
    }

    /// Sin cuerpo ni manijas.
    pub fn orden(&self, operacion: u32) -> R<Vuelta> {
        self.pedir(operacion, &Escritor::default(), &[])
    }

    /// Otra conexión con el mismo servicio y la identidad de esta.
    pub fn conectar_canal(&self) -> R<Canal> {
        let (nuestro, suyo) = Canal::crear()?;
        self.pedir(CONECTAR, &Escritor::default(), &[&suyo])?;
        Ok(nuestro)
    }
}
