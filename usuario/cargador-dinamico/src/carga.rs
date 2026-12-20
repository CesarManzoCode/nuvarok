//! Búsqueda de los módulos (el programa y sus bibliotecas) y su mapeo en el
//! espacio propio con las regiones y protecciones que ofrece el núcleo.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use cargador_dinamico::elf_dinamico::{Imagen, Rechazo};
use cargador_dinamico::lanzar::leer_archivo;
use nv::interfaz::{derechos, mapeo};
use nv::{Error, Memoria, memoria};

/// Página.
const PAGINA: u64 = 4096;

/// Un problema que detiene la carga: el error del núcleo con que termina el
/// cargador y el detalle completo para la consola.
pub struct Problema {
    pub error: Error,
    pub detalle: String,
}

impl From<Rechazo> for Problema {
    fn from(r: Rechazo) -> Problema {
        Problema { error: Error::FormatoInvalido, detalle: r.0 }
    }
}

pub fn problema(error: Error, detalle: String) -> Problema {
    Problema { error, detalle }
}

/// Un archivo disponible para el cargador (llegó en el mensaje inicial).
pub struct Disponible {
    pub nombre: String,
    pub memoria: Memoria,
}

/// Un módulo leído: su archivo y sus dependencias.
pub struct Archivo {
    pub nombre: String,
    pub soname: Option<String>,
    pub datos: Vec<u8>,
    /// Índices (en la lista de módulos) de sus `DT_NEEDED`, en orden.
    pub dependencias: Vec<usize>,
}

/// Lee el programa y, a lo ancho, cada biblioteca que piden (`DT_NEEDED`),
/// buscándolas por nombre entre `bibliotecas`. El programa queda primero y
/// cada biblioteca una sola vez, en el orden en que se la pidió por primera
/// vez: ese es el orden de búsqueda de símbolos.
pub fn descubrir(programa: &Disponible, bibliotecas: &[(Disponible, u32)]) -> Result<Vec<Archivo>, Problema> {
    let mut archivos: Vec<Archivo> = Vec::new();
    let mut pendientes: VecDeque<usize> = VecDeque::new();
    let datos = leer_archivo(&programa.memoria)
        .map_err(|e| problema(e, format!("no se pudo leer «{}» (MemoriaLeer)", programa.nombre)))?;
    archivos.push(Archivo { nombre: programa.nombre.clone(), soname: None, datos, dependencias: Vec::new() });
    pendientes.push_back(0);
    while let Some(i) = pendientes.pop_front() {
        let (necesarias, soname) = {
            let imagen = Imagen::leer(&archivos[i].datos, &archivos[i].nombre)?;
            let dinamica = imagen.dinamica.as_ref();
            let necesarias: Vec<String> =
                dinamica.map(|d| d.necesarias.iter().map(|n| String::from(*n)).collect()).unwrap_or_default();
            (necesarias, dinamica.and_then(|d| d.soname).map(String::from))
        };
        archivos[i].soname = soname;
        for necesaria in necesarias {
            let ya = archivos
                .iter()
                .position(|a| a.nombre == necesaria || a.soname.as_deref() == Some(necesaria.as_str()));
            let indice = match ya {
                Some(j) => j,
                None => {
                    let disponible = bibliotecas.iter().map(|(b, _)| b).find(|b| b.nombre == necesaria).ok_or_else(|| {
                        let lista: Vec<&str> = bibliotecas.iter().map(|(b, _)| b.nombre.as_str()).collect();
                        problema(
                            Error::NoEncontrado,
                            format!(
                                "«{}» necesita la biblioteca «{necesaria}», que no llegó (bibliotecas recibidas: {})",
                                archivos[i].nombre,
                                if lista.is_empty() { String::from("ninguna") } else { lista.join(", ") }
                            ),
                        )
                    })?;
                    let datos = leer_archivo(&disponible.memoria)
                        .map_err(|e| problema(e, format!("no se pudo leer «{necesaria}» (MemoriaLeer)")))?;
                    archivos.push(Archivo {
                        nombre: necesaria.clone(),
                        soname: None,
                        datos,
                        dependencias: Vec::new(),
                    });
                    pendientes.push_back(archivos.len() - 1);
                    archivos.len() - 1
                }
            };
            if !archivos[i].dependencias.contains(&indice) {
                archivos[i].dependencias.push(indice);
            }
        }
    }
    Ok(archivos)
}

/// Un segmento mapeado (direcciones absolutas, páginas enteras).
pub struct Segmento {
    pub inicio: u64,
    pub fin: u64,
    pub escribible: bool,
}

/// Dónde quedó un módulo.
pub struct Mapeado {
    /// Lo que se suma a las direcciones del archivo (0 para `ET_EXEC`).
    pub base: u64,
    /// Primera dirección de la imagen.
    pub inicio: u64,
    pub segmentos: Vec<Segmento>,
}

impl Mapeado {
    /// ¿`[direccion, direccion + largo)` cae entero en un segmento escribible?
    pub fn escribible(&self, direccion: u64, largo: u64) -> bool {
        let Some(fin) = direccion.checked_add(largo) else { return false };
        self.segmentos.iter().any(|s| s.escribible && direccion >= s.inicio && fin <= s.fin)
    }

    /// ¿`[direccion, direccion + largo)` cae entero en algún segmento?
    pub fn contiene(&self, direccion: u64, largo: u64) -> bool {
        let Some(fin) = direccion.checked_add(largo) else { return false };
        self.segmentos.iter().any(|s| direccion >= s.inicio && fin <= s.fin)
    }
}

/// Elige la base de una imagen independiente: el núcleo elige al azar un
/// hueco del tamaño de la imagen (más lo que pida la alineación) al mapear
/// una reserva sin `FIJA`; la reserva se quita y los segmentos se mapean
/// fijos ahí. El cargador tiene un solo hilo, así que nadie toma el hueco
/// en el medio.
fn elegir_base(tamano: u64, alineacion: u64) -> Result<u64, Error> {
    let extra = alineacion.saturating_sub(PAGINA);
    let largo = usize::try_from(tamano.checked_add(extra).ok_or(Error::FueraDeRango)?).map_err(|_| Error::FueraDeRango)?;
    let reserva = memoria::mapear_anonima(largo, mapeo::LEER)?;
    let (direccion, largo) = reserva.into_raw();
    // SEGURIDAD: la reserva es una región recién mapeada que nadie usa.
    unsafe { memoria::desmapear(direccion, largo)? };
    let direccion = direccion as u64;
    Ok(direccion.checked_add(alineacion - 1).ok_or(Error::FueraDeRango)? & !(alineacion - 1))
}

/// Mapea los segmentos de `imagen`: un objeto de memoria anónimo por
/// segmento con el contenido del archivo (el resto queda en cero), mapeado
/// con sus permisos y con una manija cuyos derechos son esos permisos como
/// máximo (el programa no puede volver escribible su texto). Los segmentos
/// escribibles quedan escribibles hasta terminar de reubicar.
pub fn mapear(imagen: &Imagen<'_>, nombre: &str) -> Result<Mapeado, Problema> {
    let base_imagen = if imagen.independiente {
        elegir_base(imagen.tamano(), imagen.alineacion)
            .map_err(|e| problema(e, format!("no hay lugar para «{nombre}» ({} bytes)", imagen.tamano())))?
    } else {
        imagen.inicio
    };
    let base = base_imagen.wrapping_sub(imagen.inicio);
    let mut segmentos = Vec::new();
    for p in &imagen.cargables {
        let inicio = p.direccion_virtual & !(PAGINA - 1);
        let fin = (p.direccion_virtual + p.tamano_memoria).div_ceil(PAGINA) * PAGINA;
        let largo = fin - inicio;
        let que = || format!("segmento {:#x}..{:#x} de «{nombre}»", p.direccion_virtual, p.direccion_virtual + p.tamano_memoria);
        let objeto = Memoria::crear(largo).map_err(|e| problema(e, format!("MemoriaCrear del {}", que())))?;
        let contenido = imagen.contenido(p).unwrap_or(&[]);
        if !contenido.is_empty() {
            objeto
                .escribir(p.direccion_virtual - inicio, contenido)
                .map_err(|e| problema(e, format!("MemoriaEscribir del {}", que())))?;
        }
        let mut permisos = mapeo::LEER;
        let mut maximos = derechos::LEER | derechos::MAPEAR;
        if p.es_escribible() {
            permisos |= mapeo::ESCRIBIR;
            maximos |= derechos::ESCRIBIR;
        }
        if p.es_ejecutable() {
            permisos |= mapeo::EJECUTAR;
            maximos |= derechos::EJECUTAR;
        }
        let reducida = objeto
            .duplicar(maximos)
            .map_err(|e| problema(e, format!("ManijaDuplicar del {}", que())))?;
        let reducida = Memoria::desde_manija(reducida);
        let direccion = base.wrapping_add(inicio);
        memoria::mapear_en(direccion as usize, &reducida, 0, largo as usize, permisos)
            .map_err(|e| problema(e, format!("EspacioMapear del {} en {direccion:#x}", que())))?;
        // El mapeo mantiene vivo el objeto; las manijas ya no hacen falta.
        segmentos.push(Segmento { inicio: direccion, fin: direccion + largo, escribible: p.es_escribible() });
    }
    Ok(Mapeado { base, inicio: base_imagen, segmentos })
}

/// Deja de solo lectura las páginas de `PT_GNU_RELRO` (ya reubicadas).
pub fn proteger_relro(imagen: &Imagen<'_>, mapeado: &Mapeado, nombre: &str) -> Result<(), Problema> {
    let Some(relro) = imagen.relro else { return Ok(()) };
    if relro.largo == 0 {
        return Ok(());
    }
    let direccion = mapeado.base.wrapping_add(relro.direccion);
    // SEGURIDAD: el rango es parte de la imagen de este módulo, ya reubicada;
    // nadie escribe ahí después de reubicar (es lo que promete PT_GNU_RELRO).
    unsafe { memoria::proteger(direccion as usize, relro.largo as usize, mapeo::LEER) }.map_err(|e| {
        problema(e, format!("EspacioProteger de RELRO de «{nombre}» ({direccion:#x}, {} bytes)", relro.largo))
    })
}
