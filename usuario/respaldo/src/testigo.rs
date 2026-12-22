//! El testigo de las pruebas: un proceso aparte con memoria de contenido
//! conocido, para expulsarla y comprobar que vuelve. Tiene que ser otro
//! proceso porque el que atiende un paginador o un respaldo queda excluido, y
//! también toda la memoria que crea (`inicio` es uno). Es el mismo programa
//! `respaldo.elf`, lanzado con un canal «testigo» en vez del de servicio.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::interfaz::mapeo;
use nv::{Canal, Error, Memoria};

/// Nombre del canal del testigo en su mensaje inicial.
pub const NOMBRE_CANAL: &str = "testigo";
/// Primera palabra de la página que se daña a propósito.
pub const MARCA: u64 = 0x4D41_5243_4146_414C;
/// Texto que llena las páginas que comprimen (no debe verse en el aparato).
pub const TEXTO: &[u8] = b"NUVAROK-RESPALDO-CLARO ";
const PAGINA: usize = 4096;

mod orden {
    /// `a` = páginas: crea el bloque y lo llena.
    pub const CREAR: u64 = 1;
    /// `a`, `b` = rango, `c` = 1 por `MemoriaLeer`, 0 tocándolo.
    pub const COMPROBAR: u64 = 2;
    /// Crea un bloque de ruido cuya primera página empieza con `MARCA`.
    pub const CREAR_MARCADA: u64 = 3;
    /// Lee la página marcada solo por `MemoriaLeer` (tocarla mataría).
    pub const LEER_MARCADA: u64 = 4;
}

/// El contenido de la página `i`: un solo valor, texto repetido o ruido.
pub fn llenar(i: usize, p: &mut [u8]) {
    match i % 4 {
        0 => {
            for c in p.chunks_exact_mut(8) {
                c.copy_from_slice(&(i as u64 + 5).to_le_bytes());
            }
        }
        1 | 2 => {
            for (k, b) in p.iter_mut().enumerate() {
                *b = TEXTO[(k + i) % TEXTO.len()];
            }
            p[100..108].copy_from_slice(&(i as u64).to_le_bytes());
        }
        _ => {
            let mut x = (i as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
            for c in p.chunks_exact_mut(8) {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                c.copy_from_slice(&x.to_le_bytes());
            }
        }
    }
}

struct Bloque {
    memoria: Memoria,
    direccion: usize,
    largo: usize,
}

impl Bloque {
    fn nuevo(paginas: usize) -> Result<Bloque, Error> {
        let largo = paginas.checked_mul(PAGINA).ok_or(Error::FueraDeRango)?;
        let memoria = Memoria::crear(largo as u64)?;
        let direccion = nv::memoria::mapear(&memoria, 0, largo, mapeo::LEER | mapeo::ESCRIBIR)?;
        Ok(Bloque { memoria, direccion, largo })
    }

    fn bytes(&mut self) -> &mut [u8] {
        // SEGURIDAD: el mapeo es de este bloque, mide `largo`, es de lectura y
        // escritura y `&mut self` impide otra referencia a la vez.
        unsafe { core::slice::from_raw_parts_mut(self.direccion as *mut u8, self.largo) }
    }

    fn comprobar(&mut self, desde: usize, hasta: usize, por_memoria: bool) -> Result<(), String> {
        let mut esperada = [0u8; PAGINA];
        let mut leida = vec![0u8; PAGINA];
        for i in desde..hasta.min(self.largo / PAGINA) {
            llenar(i, &mut esperada);
            if por_memoria {
                self.memoria
                    .leer((i * PAGINA) as u64, &mut leida)
                    .map_err(|e| format!("MemoriaLeer de la página {}: {} ({:?})", i, e.nombre(), e))?;
            } else {
                leida.copy_from_slice(&self.bytes()[i * PAGINA..(i + 1) * PAGINA]);
            }
            if let Some(k) = leida.iter().zip(&esperada).position(|(a, b)| a != b) {
                return Err(format!(
                    "la página {} volvió distinta en el byte {}: {:#04x} y era {:#04x}",
                    i, k, leida[k], esperada[k]
                ));
            }
        }
        Ok(())
    }
}

impl Drop for Bloque {
    fn drop(&mut self) {
        // SEGURIDAD: nada apunta al rango: las referencias de `bytes` no
        // sobreviven al bloque.
        let _ = unsafe { nv::memoria::desmapear(self.direccion, self.largo) };
    }
}

fn atender(bloques: &mut [Option<Bloque>; 2], datos: &[u8]) -> Result<(), String> {
    let campo = |k: usize| {
        datos.get(8 * k..8 * k + 8).and_then(|d| d.try_into().ok()).map_or(0, u64::from_le_bytes)
    };
    let causa = |e: Error| format!("{} ({:?})", e.nombre(), e);
    match campo(0) {
        orden::CREAR => {
            let mut b = Bloque::nuevo(campo(1) as usize).map_err(causa)?;
            for (i, p) in b.bytes().chunks_exact_mut(PAGINA).enumerate() {
                llenar(i, p);
            }
            bloques[0] = Some(b);
            Ok(())
        }
        orden::COMPROBAR => {
            let b = bloques[0].as_mut().ok_or_else(|| String::from("no hay bloque"))?;
            b.comprobar(campo(1) as usize, campo(2) as usize, campo(3) != 0)
        }
        orden::CREAR_MARCADA => {
            let mut b = Bloque::nuevo(8).map_err(causa)?;
            for (i, p) in b.bytes().chunks_exact_mut(PAGINA).enumerate() {
                llenar(4 * i + 3, p);
            }
            b.bytes()[..8].copy_from_slice(&MARCA.to_le_bytes());
            bloques[1] = Some(b);
            Ok(())
        }
        orden::LEER_MARCADA => {
            let b = bloques[1].as_ref().ok_or_else(|| String::from("no hay página marcada"))?;
            let mut leida = vec![0u8; PAGINA];
            b.memoria.leer(0, &mut leida).map_err(causa)
        }
        _ => Err(String::from("orden desconocida")),
    }
}

/// Atiende al que lo lanzó hasta que cierra el canal. Cada respuesta es un
/// byte (0 bien) y, si no, el texto de la causa.
pub fn servir(canal: Canal) -> i64 {
    let mut bloques = [None, None];
    loop {
        let p = match canal.esperar_peticion(nv::interfaz::PLAZO_INFINITO) {
            Ok(p) => p,
            Err(Error::ParCerrado) => return 0,
            Err(Error::Interrumpido) => continue,
            Err(e) => return -(e as i64),
        };
        let mut respuesta = Vec::new();
        match atender(&mut bloques, &p.datos) {
            Ok(()) => respuesta.push(0),
            Err(texto) => {
                respuesta.push(1);
                respuesta.extend_from_slice(texto.as_bytes());
            }
        }
        if canal.responder(p.id, &respuesta).is_err() {
            return 0;
        }
    }
}

/// El extremo del que lanzó al testigo. Un error es el texto de lo que pasó.
pub struct Testigo {
    canal: Canal,
}

impl Testigo {
    pub fn nuevo(canal: Canal) -> Testigo {
        Testigo { canal }
    }

    fn pedir(&self, campos: [u64; 4]) -> Result<(), String> {
        let mut bytes = Vec::with_capacity(32);
        for c in campos {
            bytes.extend_from_slice(&c.to_le_bytes());
        }
        let plazo = nv::tiempo::plazo_en(nv::tiempo::Duracion::desde_s(20));
        let m = self.canal.llamar(&bytes, plazo).map_err(|e| format!("el testigo no contesta: {} ({:?})", e.nombre(), e))?;
        match m.datos.split_first() {
            Some((0, _)) => Ok(()),
            Some((_, texto)) => Err(String::from_utf8_lossy(texto).into_owned()),
            None => Err(String::from("respuesta vacía del testigo")),
        }
    }

    pub fn crear(&self, paginas: usize) -> Result<(), String> {
        self.pedir([orden::CREAR, paginas as u64, 0, 0])
    }

    pub fn comprobar(&self, desde: usize, hasta: usize, por_memoria: bool) -> Result<(), String> {
        self.pedir([orden::COMPROBAR, desde as u64, hasta as u64, u64::from(por_memoria)])
    }

    pub fn crear_marcada(&self) -> Result<(), String> {
        self.pedir([orden::CREAR_MARCADA, 0, 0, 0])
    }

    /// `Err` con el error que dio el núcleo al leer la página marcada.
    pub fn leer_marcada(&self) -> Result<(), String> {
        self.pedir([orden::LEER_MARCADA, 0, 0, 0])
    }
}
