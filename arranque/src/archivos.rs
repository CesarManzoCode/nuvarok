//! Lectura de archivos del volumen desde el que arrancó el cargador
//! (Simple File System sobre el dispositivo de la imagen cargada).

use crate::fallo::{Causa, Fallo};
use crate::uefi::*;
use comun::arranque::{TipoRegion, LARGO_NOMBRE, MAX_PROGRAMAS};
use core::ffi::c_void;
use core::ptr::null_mut;

/// Lecturas de a lo sumo este tamaño: algunos firmware fallan con lecturas grandes de USB.
const BLOQUE: usize = 1 << 20;

/// Búfer alineado para la información de un archivo o de una entrada de directorio.
#[repr(C, align(8))]
struct BufferInfo([u8; 512]);

/// Un archivo o directorio abierto. Se cierra al soltarlo, así que debe soltarse
/// antes de salir de los servicios de arranque.
pub struct Archivo {
    protocolo: *mut ProtocoloArchivo,
}

/// GUID único de la partición GPT desde la que arrancó la imagen, tal como está
/// en la tabla. Sale de la ruta de aparato del firmware: una lista de nodos
/// (tipo, subtipo, largo de 16 bits y datos) que termina en el de tipo 0x7F; el
/// de partición (4, 1) lleva su firma y de qué clase es (2 = GUID). `None` si
/// el firmware no la da o la partición no es de una GPT.
pub fn particion_de_arranque(firmware: &Firmware) -> Option<[u8; 16]> {
    const LARGO_MAXIMO: usize = 4096;
    const LARGO_PARTICION: usize = 42;
    let imagen = firmware.manejar_protocolo(firmware.imagen, &GUID_IMAGEN_CARGADA).ok()? as *mut ImagenCargada;
    // SEGURIDAD: el firmware entregó la interfaz de la imagen cargada, válida
    // mientras duran los servicios de arranque.
    let dispositivo = unsafe { (*imagen).dispositivo };
    let ruta = firmware.manejar_protocolo(dispositivo, &GUID_RUTA_APARATO).ok()? as *const u8;
    let mut desde = 0usize;
    while desde < LARGO_MAXIMO {
        // SEGURIDAD: la ruta es una lista de nodos seguidos del firmware; cada
        // uno tiene al menos los 4 bytes de su cabecera y se avanza lo que él
        // dice medir. No se pide alineación: son bytes.
        let cabecera = unsafe { (ruta.add(desde) as *const [u8; 4]).read() };
        let largo = usize::from(u16::from_le_bytes([cabecera[2], cabecera[3]]));
        if cabecera[0] == 0x7F || largo < 4 {
            return None;
        }
        if cabecera[0] == 4 && cabecera[1] == 1 && largo >= LARGO_PARTICION {
            // SEGURIDAD: el nodo mide `largo` bytes, que alcanzan.
            let nodo = unsafe { (ruta.add(desde) as *const [u8; LARGO_PARTICION]).read() };
            let mut guid = [0u8; 16];
            guid.copy_from_slice(&nodo[24..40]);
            return (nodo[41] == 2 && guid != [0; 16]).then_some(guid);
        }
        desde += largo;
    }
    None
}

impl Archivo {
    /// Raíz del volumen desde el que arrancó la imagen.
    pub fn raiz(firmware: &Firmware) -> Result<Archivo, Estado> {
        let imagen = firmware.manejar_protocolo(firmware.imagen, &GUID_IMAGEN_CARGADA)? as *mut ImagenCargada;
        // SEGURIDAD: el firmware entregó la interfaz de la imagen cargada, válida
        // mientras duran los servicios de arranque.
        let dispositivo = unsafe { (*imagen).dispositivo };
        let volumen = firmware.manejar_protocolo(dispositivo, &GUID_SISTEMA_ARCHIVOS)? as *mut SistemaArchivosSimple;
        let mut raiz: *mut ProtocoloArchivo = null_mut();
        // SEGURIDAD: `volumen` es la interfaz del firmware y `raiz` una variable local válida.
        let e = unsafe { ((*volumen).abrir_volumen)(volumen, &mut raiz) };
        resultado(e)?;
        if raiz.is_null() {
            return Err(NO_ENCONTRADO);
        }
        Ok(Archivo { protocolo: raiz })
    }

    /// Abre un archivo o directorio de solo lectura; `ruta` está en UTF-16 y termina en 0.
    pub fn abrir(&self, ruta: &[u16]) -> Result<Archivo, Estado> {
        let mut nuevo: *mut ProtocoloArchivo = null_mut();
        // SEGURIDAD: `protocolo` sigue abierto mientras viva `self`, `ruta`
        // termina en 0 (lo comprueba `termina_en_cero`) y `nuevo` es local.
        if !termina_en_cero(ruta) {
            return Err(PARAMETRO_INVALIDO);
        }
        let e = unsafe {
            ((*self.protocolo).abrir)(self.protocolo, &mut nuevo, ruta.as_ptr(), ARCHIVO_MODO_LECTURA, 0)
        };
        resultado(e)?;
        if nuevo.is_null() {
            return Err(NO_ENCONTRADO);
        }
        Ok(Archivo { protocolo: nuevo })
    }

    /// Lee hasta `destino.len()` bytes; devuelve cuántos leyó (0 al final).
    pub fn leer(&self, destino: &mut [u8]) -> Result<usize, Estado> {
        let mut tamano = destino.len();
        // SEGURIDAD: `destino` es una rebanada válida de `tamano` bytes.
        let e = unsafe { ((*self.protocolo).leer)(self.protocolo, &mut tamano, destino.as_mut_ptr() as *mut c_void) };
        resultado(e)?;
        Ok(tamano.min(destino.len()))
    }

    /// Información del archivo (`EFI_FILE_INFO`) en `buffer`.
    fn informacion(&self, buffer: &mut BufferInfo) -> Result<(), Estado> {
        let mut tamano = buffer.0.len();
        // SEGURIDAD: `buffer` tiene `tamano` bytes alineados a 8.
        let e = unsafe {
            ((*self.protocolo).obtener_informacion)(
                self.protocolo,
                &GUID_INFO_ARCHIVO,
                &mut tamano,
                buffer.0.as_mut_ptr() as *mut c_void,
            )
        };
        resultado(e)
    }

    /// Tamaño en bytes del archivo.
    pub fn tamano(&self) -> Result<u64, Estado> {
        let mut buffer = BufferInfo([0; 512]);
        self.informacion(&mut buffer)?;
        Ok(leer_u64(&buffer.0, INFO_ARCHIVO_TAMANO))
    }
}

impl Drop for Archivo {
    fn drop(&mut self) {
        // SEGURIDAD: `protocolo` se abrió con el firmware y todavía no se cerró;
        // los `Archivo` se sueltan antes de salir de los servicios de arranque.
        unsafe {
            let _ = ((*self.protocolo).cerrar)(self.protocolo);
        }
    }
}

fn termina_en_cero(ruta: &[u16]) -> bool {
    ruta.last() == Some(&0)
}

fn leer_u64(bytes: &[u8], desplazamiento: usize) -> u64 {
    let mut valor = [0u8; 8];
    valor.copy_from_slice(&bytes[desplazamiento..desplazamiento + 8]);
    u64::from_le_bytes(valor)
}

/// Un archivo leído completo a páginas propias.
#[derive(Clone, Copy)]
pub struct Leido {
    pub fisica: u64,
    pub tamano: u64,
}

impl Leido {
    pub const VACIO: Leido = Leido { fisica: 0, tamano: 0 };

    /// Los bytes del archivo.
    pub fn bytes(&self) -> &'static [u8] {
        // SEGURIDAD: `fisica` apunta a `tamano` bytes inicializados que reservó y
        // llenó `leer_completo`; la memoria queda reservada hasta el núcleo.
        unsafe { core::slice::from_raw_parts(self.fisica as *const u8, self.tamano as usize) }
    }
}

/// Lee un archivo abierto completo a páginas propias de tipo `DatosArranque`.
pub fn leer_completo(firmware: &Firmware, archivo: &Archivo, paso: &'static str) -> Result<Leido, Fallo> {
    let tamano = archivo.tamano().map_err(|e| Fallo::nuevo(paso, Causa::UefiEn("tamaño del archivo", e)))?;
    let tamano_usize = usize::try_from(tamano).map_err(|_| Fallo::mensaje(paso, "archivo demasiado grande"))?;
    let paginas = tamano_usize.div_ceil(PAGINA as usize).max(1);
    let fisica = crate::memoria::reservar_propia_en_cero(firmware, TipoRegion::DatosArranque, paginas)
        .map_err(|e| Fallo::nuevo(paso, Causa::UefiEn("reservar memoria para el archivo", e)))?;
    let mut leido = 0usize;
    while leido < tamano_usize {
        let cantidad = (tamano_usize - leido).min(BLOQUE);
        // SEGURIDAD: la región [fisica, fisica + paginas * 4096) es propia, está en
        // cero (inicializada) y `leido + cantidad <= tamano_usize` cabe en ella.
        let destino = unsafe { core::slice::from_raw_parts_mut((fisica as *mut u8).add(leido), cantidad) };
        let n = archivo.leer(destino).map_err(|e| Fallo::nuevo(paso, Causa::UefiEn("leer el archivo", e)))?;
        if n == 0 {
            return Err(Fallo::nuevo(
                paso,
                Causa::MensajeNumero("el archivo terminó antes de lo que dice su tamaño; bytes leídos", leido as u64),
            ));
        }
        leido += n;
    }
    Ok(Leido { fisica, tamano })
}

/// Abre y lee un archivo por su ruta desde la raíz.
pub fn leer_ruta(
    firmware: &Firmware,
    raiz: &Archivo,
    ruta: &[u16],
    paso: &'static str,
) -> Result<Leido, Fallo> {
    let archivo = raiz.abrir(ruta).map_err(|e| Fallo::nuevo(paso, Causa::UefiEn("abrir el archivo", e)))?;
    leer_completo(firmware, &archivo, paso)
}

/// Abre y lee un archivo que puede no existir.
pub fn leer_ruta_opcional(
    firmware: &Firmware,
    raiz: &Archivo,
    ruta: &[u16],
    paso: &'static str,
) -> Result<Option<Leido>, Fallo> {
    match raiz.abrir(ruta) {
        Ok(archivo) => leer_completo(firmware, &archivo, paso).map(Some),
        Err(NO_ENCONTRADO) => Ok(None),
        Err(e) => Err(Fallo::nuevo(paso, Causa::UefiEn("abrir el archivo", e))),
    }
}

/// Un archivo de un directorio, con su nombre tal como está en el volumen
/// (para abrirlo) y en minúsculas ASCII (para entregarlo).
#[derive(Clone, Copy)]
pub struct Entrada {
    pub original: [u16; LARGO_NOMBRE],
    pub minusculas: [u8; LARGO_NOMBRE],
    pub largo: usize,
}

impl Entrada {
    pub const VACIA: Entrada = Entrada { original: [0; LARGO_NOMBRE], minusculas: [0; LARGO_NOMBRE], largo: 0 };

    pub fn nombre(&self) -> &[u8] {
        &self.minusculas[..self.largo]
    }

    /// Orden de arranque: `inicio.elf` primero y el resto por nombre.
    fn clave(&self) -> (bool, &[u8]) {
        (self.nombre() != b"inicio.elf", self.nombre())
    }
}

/// Lista los archivos de un directorio (sin subdirectorios), ordenados con
/// `inicio.elf` primero y luego alfabéticamente. Devuelve la cantidad. `previos`
/// son los archivos que el paquete ya lleva de otro directorio.
pub fn listar(
    directorio: &Archivo,
    entradas: &mut [Entrada; MAX_PROGRAMAS],
    previos: usize,
    paso: &'static str,
) -> Result<usize, Fallo> {
    let mut cantidad = 0usize;
    loop {
        let mut buffer = BufferInfo([0; 512]);
        let mut tamano = buffer.0.len();
        directorio_leer(directorio, &mut buffer, &mut tamano)
            .map_err(|e| Fallo::nuevo(paso, Causa::UefiEn("leer el directorio", e)))?;
        if tamano == 0 {
            break;
        }
        let atributos = leer_u64(&buffer.0, INFO_ARCHIVO_ATRIBUTOS);
        if atributos & ARCHIVO_ATRIBUTO_DIRECTORIO != 0 {
            continue;
        }
        // Nombre UTF-16 terminado en 0 a partir del byte 80.
        let mut entrada = Entrada::VACIA;
        let mut largo = 0usize;
        let mut posicion = INFO_ARCHIVO_NOMBRE;
        loop {
            if posicion + 2 > buffer.0.len() {
                return Err(Fallo::mensaje(paso, "nombre de archivo sin terminar en el directorio"));
            }
            let unidad = u16::from_le_bytes([buffer.0[posicion], buffer.0[posicion + 1]]);
            posicion += 2;
            if unidad == 0 {
                break;
            }
            if largo + 1 >= LARGO_NOMBRE {
                return Err(Fallo::mensaje(paso, "nombre de archivo demasiado largo en el directorio"));
            }
            if unidad >= 0x80 {
                return Err(Fallo::mensaje(paso, "nombre de archivo con caracteres que no son ASCII"));
            }
            entrada.original[largo] = unidad;
            entrada.minusculas[largo] = (unidad as u8).to_ascii_lowercase();
            largo += 1;
        }
        entrada.largo = largo;
        if previos + cantidad >= MAX_PROGRAMAS {
            return Err(Fallo::mensaje(paso, "hay más programas de los que caben en el paquete de arranque"));
        }
        entradas[cantidad] = entrada;
        cantidad += 1;
    }
    // Ordenación por inserción: son a lo sumo `MAX_PROGRAMAS` entradas.
    for i in 1..cantidad {
        let mut j = i;
        while j > 0 && entradas[j].clave() < entradas[j - 1].clave() {
            entradas.swap(j, j - 1);
            j -= 1;
        }
    }
    Ok(cantidad)
}

/// Lee la siguiente entrada de un directorio abierto.
fn directorio_leer(directorio: &Archivo, buffer: &mut BufferInfo, tamano: &mut usize) -> Result<(), Estado> {
    // SEGURIDAD: `buffer` tiene `tamano` bytes válidos y alineados a 8.
    let e = unsafe {
        ((*directorio.protocolo).leer)(directorio.protocolo, tamano, buffer.0.as_mut_ptr() as *mut c_void)
    };
    resultado(e)
}
