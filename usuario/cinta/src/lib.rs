//! Cintas sobre órdenes SCSI (SSC): posición, bloques fijos y variables, marcas,
//! compresión, cifrado, cambiadores y alertas. Sirve con cualquier unidad que
//! se alcance por un `Ejecutor`. Ver I-104.
//!
//! - `cifrado`: el cifrado de la unidad (LTO-4 en adelante).
//! - `particiones`: en cuántas partes está cortada la cinta, y cortarla.
//! - `cambiador`: el brazo de una biblioteca o cargador (SMC).
//! - `alertas`: TapeAlert y la limpieza.

#![no_std]

extern crate alloc;

mod alertas;
mod cambiador;
mod cifrado;
mod particiones;

use alloc::format;
use alloc::vec;
use alloc::vec::Vec;

use controlador::espera;
use controlador::familias::almacenamiento::{ClaseFallo, FalloOrden};
use scsi::sentido::{Sentido, clave};
use scsi::ssc::{self, LimitesCinta, Posicion, Salto};
use scsi::unidad::{PLAZO_CORTO_MS, fallo_de};
use scsi::{Ejecutor, Resultado, Traslado, cdb, estado};

pub use alertas::{Alerta, Alertas, Gravedad};
pub use cambiador::{Cambiador, Elemento, TipoElemento};
pub use cifrado::{Algoritmo, Descifrado, EstadoCifrado, Modo as ModoCifrado};
pub use particiones::Particiones;
pub use scsi::ssc::Salto as Saltar;

/// Rebobinar o ir al final de una cinta llena puede tardar minutos; borrarla
/// entera, horas.
const PLAZO_MOVER_MS: u32 = 30 * 60 * 1000;
const PLAZO_DATOS_MS: u32 = 15 * 60 * 1000;
const PLAZO_BORRAR_MS: u32 = 12 * 3600 * 1000;
/// Lo más que cabe en la cuenta de 24 bits.
const MAX_CUENTA: usize = 0xff_ffff;

/// Lo que salió de una lectura.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lectura {
    Datos(usize),
    /// Se cruzó una marca de archivo; los bytes son los leídos antes.
    Marca(usize),
    /// No hay más grabado.
    FinDatos(usize),
    /// Bloques variables: el bloque mide `largo` y no cabía en el búfer. La
    /// cinta quedó después de él.
    BloqueLargo { largo: usize },
}

/// Cómo quedó una escritura.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Escritura {
    pub bytes: usize,
    /// Queda poca cinta: conviene terminar el volumen.
    pub aviso_de_fin: bool,
}

pub struct Cinta<E: Ejecutor> {
    ej: E,
    /// Bytes de cada bloque; 0 = variables.
    bloque: u32,
}

/// Una orden sin datos que tiene que salir bien. Una «atención» se repite.
pub(crate) fn ordenar(ej: &mut dyn Ejecutor, que: &str, c: &[u8], plazo_ms: u32) -> Result<(), FalloOrden> {
    for intento in 0..3 {
        let r = ej.ejecutar(c, Traslado::Ninguno, plazo_ms)?;
        if r.estado == estado::BIEN {
            return Ok(());
        }
        let atencion = Sentido::leer(&r.sentido).is_some_and(|s| s.clave == clave::ATENCION);
        if !atencion || intento == 2 {
            return Err(fallo_de(que, &r));
        }
    }
    Ok(())
}

/// Lee la respuesta de una orden; devuelve lo que llegó.
pub(crate) fn preguntar(ej: &mut dyn Ejecutor, que: &str, c: &[u8], largo: usize) -> Result<Vec<u8>, FalloOrden> {
    let mut b = vec![0u8; largo];
    for intento in 0..3 {
        let r = ej.ejecutar(c, Traslado::Leer(&mut b), PLAZO_CORTO_MS)?;
        if r.estado == estado::BIEN {
            b.truncate(largo.saturating_sub(r.resto as usize));
            break;
        }
        let atencion = Sentido::leer(&r.sentido).is_some_and(|s| s.clave == clave::ATENCION);
        if !atencion || intento == 2 {
            return Err(fallo_de(que, &r));
        }
    }
    Ok(b)
}

/// Manda datos con una orden que tiene que salir bien.
pub(crate) fn enviar(ej: &mut dyn Ejecutor, que: &str, c: &[u8], datos: &[u8]) -> Result<(), FalloOrden> {
    enviar_con_plazo(ej, que, c, datos, PLAZO_CORTO_MS)
}

pub(crate) fn enviar_con_plazo(ej: &mut dyn Ejecutor, que: &str, c: &[u8], datos: &[u8], plazo_ms: u32) -> Result<(), FalloOrden> {
    let r = ej.ejecutar(c, Traslado::Escribir(datos), plazo_ms)?;
    if r.estado == estado::BIEN { Ok(()) } else { Err(fallo_de(que, &r)) }
}

impl<E: Ejecutor> Cinta<E> {
    pub fn nueva(ej: E) -> Cinta<E> {
        Cinta { ej, bloque: 0 }
    }

    pub fn ejecutor(&mut self) -> &mut E {
        &mut self.ej
    }

    pub fn limites(&mut self) -> Result<LimitesCinta, FalloOrden> {
        let b = preguntar(&mut self.ej, "READ BLOCK LIMITS", &ssc::limites_bloque(), 6)?;
        ssc::leer_limites(&b).ok_or_else(|| FalloOrden::nuevo(ClaseFallo::Aparato, "los límites de bloque vinieron cortos"))
    }

    /// Está lista y con cinta.
    pub fn lista(&mut self) -> Result<(), FalloOrden> {
        ordenar(&mut self.ej, "la unidad de cinta", &cdb::prueba_lista(), PLAZO_CORTO_MS)
    }

    /// Espera a que la unidad termine de cargar o mover la cinta.
    pub fn esperar_lista(&mut self, plazo_s: u32) -> Result<(), FalloOrden> {
        let mut pasado = 0;
        loop {
            match self.lista() {
                Ok(()) => return Ok(()),
                Err(f) if f.clase == ClaseFallo::NoLista && pasado < plazo_s => {
                    espera::pausa_ms(1000);
                    pasado += 1;
                }
                Err(f) => return Err(f),
            }
        }
    }

    /// MODE SENSE(6): la cabecera y el descriptor de bloque.
    fn modo_cabecera(&mut self) -> Result<Vec<u8>, FalloOrden> {
        let b = preguntar(&mut self.ej, "MODE SENSE", &cdb::modo6(0, 0, cdb::Valores::Actuales, false, 12), 12)?;
        if b.len() < 4 {
            return Err(FalloOrden::nuevo(ClaseFallo::Aparato, "MODE SENSE vino corto"));
        }
        Ok(b)
    }

    /// La cinta está protegida contra escritura.
    pub fn protegida(&mut self) -> Result<bool, FalloOrden> {
        Ok(self.modo_cabecera()?[2] & 0x80 != 0)
    }

    /// Bloques de `bytes` cada uno, o variables con 0.
    pub fn fijar_bloque(&mut self, bytes: u32) -> Result<(), FalloOrden> {
        if bytes as usize > MAX_CUENTA {
            return Err(FalloOrden::nuevo(ClaseFallo::Argumento, format!("un bloque de {} bytes no cabe", bytes)));
        }
        let actual = self.modo_cabecera()?;
        // Se conserva la densidad; la memoria intermedia queda encendida.
        let densidad = actual.get(4).copied().unwrap_or(0);
        let mut lista = [0u8; 12];
        lista[2] = (actual[2] & 0x0f) | 0x10;
        lista[3] = 8;
        lista[4] = densidad;
        lista[9..12].copy_from_slice(&bytes.to_be_bytes()[1..]);
        enviar(&mut self.ej, "fijando el tamaño de bloque", &cdb::fijar_modo6(false, 12), &lista)?;
        self.bloque = bytes;
        Ok(())
    }

    /// La compresión de la unidad (página de modo 0x0F): `None` si no tiene.
    pub fn compresion(&mut self) -> Result<Option<bool>, FalloOrden> {
        let p = self.pagina_compresion()?;
        // DCC (0x40): sabe comprimir; DCE (0x80): está comprimiendo.
        Ok((p[2] & 0x40 != 0).then(|| p[2] & 0x80 != 0))
    }

    fn pagina_compresion(&mut self) -> Result<Vec<u8>, FalloOrden> {
        let b = preguntar(&mut self.ej, "página de compresión", &cdb::modo6(0x0f, 0, cdb::Valores::Actuales, true, 64), 64)?;
        let desde = 4 + b.get(3).map_or(0, |d| usize::from(*d));
        b.get(desde..desde + 16)
            .filter(|p| p[0] & 0x3f == 0x0f)
            .map(<[u8]>::to_vec)
            .ok_or_else(|| FalloOrden::no_soportado("la compresión"))
    }

    pub fn comprimir(&mut self, si: bool) -> Result<(), FalloOrden> {
        let p = self.pagina_compresion()?;
        if p[2] & 0x40 == 0 {
            return Err(FalloOrden::no_soportado("la compresión"));
        }
        let cabecera = self.modo_cabecera()?;
        let mut lista = vec![0, 0, (cabecera[2] & 0x0f) | 0x10, 0];
        lista.extend_from_slice(&p);
        lista[4] &= 0x3f;
        lista[6] = if si { p[2] | 0x80 } else { p[2] & !0x80 };
        enviar(&mut self.ej, "fijando la compresión", &cdb::fijar_modo6(false, lista.len() as u8), &lista)
    }

    pub fn rebobinar(&mut self) -> Result<(), FalloOrden> {
        ordenar(&mut self.ej, "rebobinando", &ssc::rebobinar(false), PLAZO_MOVER_MS)
    }

    /// Carga la cinta que está en la boca; `tensar` la recorre entera antes.
    pub fn cargar(&mut self, tensar: bool) -> Result<(), FalloOrden> {
        ordenar(&mut self.ej, "cargando la cinta", &ssc::cargar(false, true, tensar), PLAZO_MOVER_MS)
    }

    pub fn expulsar(&mut self) -> Result<(), FalloOrden> {
        ordenar(&mut self.ej, "permitiendo sacar la cinta", &cdb::bloquear_medio(false), PLAZO_CORTO_MS)?;
        ordenar(&mut self.ej, "expulsando la cinta", &ssc::cargar(false, false, false), PLAZO_MOVER_MS)
    }

    pub fn bloquear(&mut self, si: bool) -> Result<(), FalloOrden> {
        ordenar(&mut self.ej, "bloqueando la cinta", &cdb::bloquear_medio(si), PLAZO_CORTO_MS)
    }

    /// La posición larga y, si la unidad no la da, la corta.
    pub fn posicion(&mut self) -> Result<Posicion, FalloOrden> {
        let larga = preguntar(&mut self.ej, "READ POSITION", &ssc::posicion_larga(), ssc::LARGO_POSICION_LARGA);
        if let Some(p) = larga.ok().and_then(|b| ssc::leer_posicion_larga(&b)) {
            return Ok(p);
        }
        let b = preguntar(&mut self.ej, "READ POSITION", &ssc::posicion(), ssc::LARGO_POSICION)?;
        ssc::leer_posicion(&b).ok_or_else(|| FalloOrden::nuevo(ClaseFallo::Aparato, "la posición vino corta"))
    }

    /// Va a un bloque lógico (contando marcas), opcionalmente de otra partición.
    pub fn ir(&mut self, bloque: u64, particion: Option<u8>) -> Result<(), FalloOrden> {
        match u32::try_from(bloque) {
            Ok(b) => ordenar(&mut self.ej, "posicionando", &ssc::ir(false, b, particion), PLAZO_MOVER_MS),
            Err(_) => ordenar(&mut self.ej, "posicionando", &ssc::ir16(false, bloque, particion), PLAZO_MOVER_MS),
        }
    }

    /// Salta bloques o marcas, hacia atrás con `cuenta` negativa, o va al final.
    pub fn saltar(&mut self, que: Salto, cuenta: i32) -> Result<(), FalloOrden> {
        let c = ssc::saltar(que, cuenta).ok_or_else(|| FalloOrden::nuevo(ClaseFallo::Argumento, "la cuenta no cabe en 24 bits"))?;
        ordenar(&mut self.ej, "saltando", &c, PLAZO_MOVER_MS)
    }

    /// Marcas de archivo; con 0, baja a la cinta lo que la unidad tenga guardado.
    pub fn marcas(&mut self, cuantas: u32) -> Result<(), FalloOrden> {
        ordenar(&mut self.ej, "escribiendo marcas", &ssc::marcas(false, cuantas), PLAZO_DATOS_MS)
    }

    /// Borra desde aquí; con `todo`, hasta el final de la cinta.
    pub fn borrar(&mut self, todo: bool) -> Result<(), FalloOrden> {
        ordenar(&mut self.ej, "borrando", &ssc::borrar(false, todo), PLAZO_BORRAR_MS)
    }

    /// La cuenta de la orden y los bytes que mide una unidad de esa cuenta.
    fn cuenta(&self, largo: usize) -> Result<(u32, usize), FalloOrden> {
        let unidad = (self.bloque as usize).max(1);
        if largo == 0 || largo % unidad != 0 || largo / unidad > MAX_CUENTA {
            let texto = format!("un búfer de {} bytes no sirve con bloques de {}", largo, self.bloque);
            return Err(FalloOrden::nuevo(ClaseFallo::Argumento, texto));
        }
        Ok(((largo / unidad) as u32, unidad))
    }

    /// Lee un bloque (variables) o los que quepan (fijos).
    pub fn leer(&mut self, destino: &mut [u8]) -> Result<Lectura, FalloOrden> {
        let fijo = self.bloque != 0;
        let (cuenta, unidad) = self.cuenta(destino.len())?;
        let largo = destino.len();
        let r = self.ej.ejecutar(&ssc::leer(fijo, false, cuenta), Traslado::Leer(destino), PLAZO_DATOS_MS)?;
        if r.estado == estado::BIEN {
            return Ok(Lectura::Datos(largo.saturating_sub(r.resto as usize)));
        }
        let Some(s) = Sentido::leer(&r.sentido) else { return Err(fallo_de("leyendo la cinta", &r)) };
        // La información: lo que faltó de la cuenta, con signo en 32 bits.
        let falto = s.informacion.map(|i| i64::from(i as u32 as i32));
        let leidos = match falto {
            Some(f) => usize::try_from(i64::from(cuenta) - f).ok().map_or(0, |n| n.saturating_mul(unidad).min(largo)),
            None => largo.saturating_sub(r.resto as usize),
        };
        if s.marca {
            return Ok(Lectura::Marca(leidos));
        }
        if s.clave == clave::EN_BLANCO {
            return Ok(Lectura::FinDatos(leidos));
        }
        if s.largo_distinto && !fijo {
            return Ok(match falto {
                Some(f) if f < 0 => Lectura::BloqueLargo { largo: largo.saturating_add(f.unsigned_abs() as usize) },
                _ => Lectura::Datos(leidos),
            });
        }
        if s.clave <= clave::RECUPERADO {
            return Ok(Lectura::Datos(leidos));
        }
        Err(fallo_de("leyendo la cinta", &r))
    }

    /// Escribe un bloque (variables) o varios (fijos).
    pub fn escribir(&mut self, origen: &[u8]) -> Result<Escritura, FalloOrden> {
        let fijo = self.bloque != 0;
        let (cuenta, unidad) = self.cuenta(origen.len())?;
        let r = self.ej.ejecutar(&ssc::escribir(fijo, cuenta), Traslado::Escribir(origen), PLAZO_DATOS_MS)?;
        self.fin_de_escritura(&r, origen.len(), cuenta, unidad)
    }

    fn fin_de_escritura(&mut self, r: &Resultado, largo: usize, cuenta: u32, unidad: usize) -> Result<Escritura, FalloOrden> {
        if r.estado == estado::BIEN {
            return Ok(Escritura { bytes: largo, aviso_de_fin: false });
        }
        let Some(s) = Sentido::leer(&r.sentido) else { return Err(fallo_de("escribiendo la cinta", r)) };
        // El aviso de fin del medio llega con la escritura hecha.
        if s.fin_medio && s.clave <= clave::RECUPERADO {
            let falto = s.informacion.map_or(0, |i| i64::from(i as u32 as i32));
            let escritos = usize::try_from(i64::from(cuenta) - falto).ok().map_or(0, |n| n.saturating_mul(unidad).min(largo));
            return Ok(Escritura { bytes: escritos, aviso_de_fin: true });
        }
        if s.clave == clave::RECUPERADO {
            return Ok(Escritura { bytes: largo, aviso_de_fin: false });
        }
        Err(fallo_de("escribiendo la cinta", r))
    }
}
