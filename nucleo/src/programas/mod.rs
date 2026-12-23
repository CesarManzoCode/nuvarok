//! Carga de programas: el primero (`inicio`) desde el paquete de arranque, y
//! cualquier otro en el espacio de un proceso que pide un programa con
//! `ProcesoCargar` (`cargar_en`). Declaración: `docs/declaraciones/programas.md`.
//!
//! `iniciar` toma el primer archivo del paquete (`inicio.elf`, que el cargador
//! pone siempre primero), valida su ELF (`imagen`), arma su proceso en el
//! grupo raíz con la imagen en una base aleatoria, sus reubicaciones
//! aplicadas, su pila y sus símbolos (`carga`), le escribe el mensaje inicial
//! con todas sus manijas (`mensaje`) y arranca su hilo principal según la
//! convención «Arranque de hilos y programas» de `comun::llamadas`.
//!
//! # Memoria del paquete de arranque
//! Los archivos del paquete viven en páginas físicas `DatosArranque` que el
//! cargador reservó (una tira contigua por archivo, de
//! `max(1, ⌈tamano / 4096⌉)` páginas). `iniciar` las retiene todas con
//! `memoria::retener_rango` antes de leerlas (si el integrador ya las había
//! retenido, retenerlas otra vez no cambia nada), copia en objetos de memoria
//! anónimos todo lo que hace falta después (segmentos, ELF para los símbolos,
//! cada archivo entregado a `inicio`) y, haya salido bien o no, las devuelve
//! todas al asignador con `memoria::liberar_rango_retenido`. Ninguna página del
//! paquete pasa a un objeto de memoria: al volver de `iniciar` no queda nada
//! del paquete retenido.
//!
//! # Otros programas (`ProcesoCargar`)
//! `cargar_en` pone un static-pie en el espacio de un proceso ya creado con
//! las mismas reglas (misma validación, base aleatoria, reubicaciones, pila,
//! página de tiempo y símbolos), con la memoria cargada al grupo de ese
//! proceso. No crea hilos, canales ni manijas: quien carga arma el mensaje
//! inicial, se lo da con `ProcesoDarManija` y arranca el hilo con
//! `ProcesoIniciar` (en la biblioteca de usuario, `lanzar`).
//!
//! # Orden en el arranque
//! Después de `tareas::iniciar()` y de `tareas::iniciar_cpu()` en la CPU de
//! arranque (crea procesos e hilos y pone el hilo en una cola), con el reloj,
//! el registro y el azar listos; y antes de `memoria::liberar_datos_arranque()`
//! (lee `InfoArranque` y el paquete, que viven en memoria de arranque) y de
//! `tareas::comenzar()`.

mod carga;
mod imagen;
mod mensaje;

use alloc::sync::Arc;
use core::sync::atomic::{AtomicBool, Ordering};

use comun::arranque::{InfoArranque, LARGO_NOMBRE, MAX_PROGRAMAS, Programa};
use comun::elf::Elf;
use comun::llamadas::{Error, MAX_BYTES_PROGRAMA};

use crate::memoria::zona_nucleo::Seguida;
use crate::memoria::{self, DirFisica, ObjetoMemoria, PAGINA};
use crate::tareas::Proceso;

pub(crate) use carga::Imagen;

/// Nombre que el cargador da al primer programa del paquete.
pub const NOMBRE_INICIO: &str = "inicio.elf";

/// Se enciende en la primera llamada a `iniciar`: el recurso raíz se entrega
/// una sola vez, a un solo programa.
static INICIADO: AtomicBool = AtomicBool::new(false);

/// Carga `inicio`, el primer programa del paquete de arranque, y arranca su
/// hilo principal.
///
/// Cualquier error (paquete incoherente, ELF inválido, falta de memoria) queda
/// en el registro con su detalle y se devuelve para que el integrador lo
/// muestre con la pantalla de fallo. Pase lo que pase, al volver el paquete de
/// arranque ya no está retenido.
pub fn iniciar(info: &InfoArranque) -> Result<(), Error> {
    if INICIADO.swap(true, Ordering::AcqRel) {
        crate::error!("programas: iniciar se llamó dos veces; el primer programa ya se cargó una vez");
        return Err(Error::EstadoIncorrecto);
    }
    let paquete = Paquete::retener(info)?;
    let preparado = carga::preparar(&paquete);
    let devuelto = paquete.soltar();
    let preparado = match preparado {
        Ok(preparado) => preparado,
        Err(error) => {
            crate::error!("programas: no se pudo cargar «{NOMBRE_INICIO}»: {}", error.nombre());
            return Err(error);
        }
    };
    match devuelto {
        Ok(bytes) => crate::info!("programas: se devolvieron {} KiB del paquete de arranque", bytes >> 10),
        Err(error) => {
            preparado.descartar(error);
            return Err(error);
        }
    }
    preparado.arrancar()
}

/// Carga en el espacio de `proceso` el ELF static-pie que ocupa
/// `[desplazamiento, desplazamiento + largo)` de `memoria` (`ProcesoCargar`),
/// con las mismas reglas y la misma carga que `inicio` (`imagen::validar`,
/// `carga::cargar_imagen`): base aleatoria, reubicaciones, W^X, RELRO, pila,
/// página de tiempo y símbolos. La memoria que ocupa la paga el grupo del
/// proceso cargado. No crea hilos. `largo` 0 es `ArgumentoInvalido`; un rango
/// fuera de la memoria o más largo que `MAX_BYTES_PROGRAMA`, `FueraDeRango`.
/// Si falla, lo ya mapeado queda en el espacio del proceso (quien llama decide
/// si lo termina) y el motivo queda en el registro.
pub(crate) fn cargar_en(
    proceso: &Arc<Proceso>,
    memoria: &ObjetoMemoria,
    desplazamiento: u64,
    largo: u64,
) -> Result<Imagen, Error> {
    let nombre = proceso.nombre();
    let fin = desplazamiento.checked_add(largo);
    if largo == 0 || largo > MAX_BYTES_PROGRAMA || fin.is_none_or(|fin| fin > memoria.tamano()) {
        crate::error!(
            "programas: ProcesoCargar para «{nombre}» con {largo} bytes desde {desplazamiento} (la memoria tiene {}, el máximo es {MAX_BYTES_PROGRAMA})",
            memoria.tamano()
        );
        return Err(if largo == 0 { Error::ArgumentoInvalido } else { Error::FueraDeRango });
    }
    // Páginas sueltas: el montón no da más de 4 MiB seguidos (E-266).
    // `largo <= MAX_BYTES_PROGRAMA`, que cabe en `usize`.
    let mut datos = Seguida::nueva(largo as usize).inspect_err(|e| {
        crate::error!("programas: no hay memoria para leer los {largo} bytes de «{nombre}»: {}", e.nombre());
    })?;
    memoria.leer(desplazamiento, &mut datos)?;
    let elf = Elf::leer(&datos).map_err(|e| imagen::invalido(nombre, format_args!("no es un ELF válido: {e}")))?;
    let plan = imagen::validar(&elf, nombre)?;
    let cargada = carga::cargar_imagen(&plan, proceso, proceso.espacio(), Some(proceso.grupo().clone()))?;
    crate::info!(
        "programas: ProcesoCargar puso «{nombre}» en {:#x}: imagen de {} KiB en {} segmentos, {} reubicaciones, entrada {:#x}, pila {:#x}..{:#x}",
        cargada.base,
        cargada.tamano_imagen >> 10,
        plan.segmentos.len(),
        plan.reubicaciones,
        cargada.entrada,
        cargada.pila,
        cargada.tope_pila
    );
    Ok(cargada)
}

/// Bytes que el cargador reservó para un archivo del paquete: páginas
/// enteras, al menos una. `None` si no cabe en `u64`.
fn largo_reservado(programa: &Programa) -> Option<u64> {
    programa.tamano.div_ceil(PAGINA).max(1).checked_mul(PAGINA)
}

/// Nombre UTF-8 de un archivo del paquete: los bytes antes del primer 0. El
/// cargador siempre deja el 0; si falta, o el nombre está vacío o no es
/// UTF-8, el paquete es incoherente.
fn nombre_de(programa: &Programa) -> Option<&str> {
    let largo = programa.nombre.iter().position(|&b| b == 0)?;
    if largo == 0 {
        return None;
    }
    core::str::from_utf8(&programa.nombre[..largo]).ok()
}

/// El paquete de arranque mientras se lee: valida la lista de archivos y
/// mantiene retenidas sus páginas. Los trozos que entrega (`contenido`) viven
/// a lo sumo lo que vive el `Paquete`, y soltarlo devuelve las páginas al
/// asignador.
pub(crate) struct Paquete<'a> {
    programas: &'a [Programa],
    nombres: [&'a str; MAX_PROGRAMAS],
    largos: [u64; MAX_PROGRAMAS],
    /// Archivos retenidos, desde el primero.
    retenidos: usize,
    /// GUID único de la partición de la que se arrancó (cero si no se sabe).
    particion: [u8; 16],
}

impl<'a> Paquete<'a> {
    /// Valida la lista de archivos del paquete y retiene sus páginas.
    fn retener(info: &'a InfoArranque) -> Result<Paquete<'a>, Error> {
        let cantidad = info.cantidad_programas as usize;
        if cantidad == 0 || cantidad > MAX_PROGRAMAS {
            crate::error!(
                "programas: el cargador declaró {cantidad} archivos en el paquete de arranque (se espera de 1 a {MAX_PROGRAMAS})"
            );
            return Err(Error::FormatoInvalido);
        }
        let programas = &info.programas[..cantidad];
        let mut nombres = [""; MAX_PROGRAMAS];
        let mut largos = [0u64; MAX_PROGRAMAS];
        for (i, programa) in programas.iter().enumerate() {
            let Some(nombre) = nombre_de(programa) else {
                crate::error!(
                    "programas: el archivo {i} del paquete de arranque tiene un nombre vacío, sin terminar en 0 dentro de {LARGO_NOMBRE} bytes o que no es UTF-8"
                );
                return Err(Error::FormatoInvalido);
            };
            let Some(largo) = Self::validar_rango(i, nombre, programa) else {
                return Err(Error::FormatoInvalido);
            };
            // Rangos ya validados: sus fines no desbordan.
            let anteriores = programas[..i].iter().zip(&largos[..i]).zip(&nombres[..i]);
            for ((otro, &otro_largo), &otro_nombre) in anteriores {
                if programa.fisica < otro.fisica + otro_largo && otro.fisica < programa.fisica + largo {
                    crate::error!(
                        "programas: los archivos «{nombre}» ({:#x}, {largo} bytes) y «{otro_nombre}» ({:#x}, {otro_largo} bytes) del paquete de arranque se solapan",
                        programa.fisica,
                        otro.fisica
                    );
                    return Err(Error::FormatoInvalido);
                }
            }
            nombres[i] = nombre;
            largos[i] = largo;
        }
        if nombres[0] != NOMBRE_INICIO {
            crate::error!(
                "programas: el primer archivo del paquete de arranque es «{}» y debe ser «{NOMBRE_INICIO}»",
                nombres[0]
            );
            return Err(Error::FormatoInvalido);
        }

        // Desde aquí, si algo falla, soltar el paquete devuelve lo retenido.
        let mut paquete = Paquete { programas, nombres, largos, retenidos: 0, particion: info.particion };
        for (i, programa) in programas.iter().enumerate() {
            if let Err(error) = memoria::retener_rango(DirFisica(programa.fisica), largos[i]) {
                crate::error!(
                    "programas: no se pudo retener «{}» ({:#x}, {} bytes): {}; programas::iniciar debe llamarse antes de memoria::liberar_datos_arranque, mientras el paquete sigue en memoria de arranque",
                    nombres[i],
                    programa.fisica,
                    largos[i],
                    error.nombre()
                );
                return Err(error);
            }
            paquete.retenidos = i + 1;
        }
        Ok(paquete)
    }

    /// Comprueba que un archivo del paquete ocupa páginas propias de RAM
    /// visibles en el mapa directo. Devuelve los bytes reservados o, si no es
    /// así, lo registra y devuelve `None`.
    fn validar_rango(i: usize, nombre: &str, programa: &Programa) -> Option<u64> {
        let largo = largo_reservado(programa);
        let fin = largo.and_then(|largo| programa.fisica.checked_add(largo));
        let cabe_en_memoria = usize::try_from(programa.tamano).is_ok_and(|t| t <= isize::MAX as usize);
        let valido = programa.tamano > 0
            && cabe_en_memoria
            && programa.fisica % PAGINA == 0
            && fin.is_some()
            && largo.is_some_and(|largo| memoria::esta_en_mapa_directo(DirFisica(programa.fisica), largo));
        if !valido {
            crate::error!(
                "programas: el archivo {i} del paquete de arranque («{nombre}», {:#x}, {} bytes) no está en páginas propias de RAM del mapa directo o está vacío",
                programa.fisica,
                programa.tamano
            );
            return None;
        }
        largo
    }

    /// Cantidad de archivos del paquete (el primero es `inicio.elf`).
    pub(crate) fn cantidad(&self) -> usize {
        self.programas.len()
    }

    /// GUID único de la partición de la que se arrancó.
    pub(crate) fn particion(&self) -> [u8; 16] {
        self.particion
    }

    /// Nombre del archivo `i`.
    pub(crate) fn nombre(&self, i: usize) -> &'a str {
        self.nombres[i]
    }

    /// Contenido del archivo `i`, tal como lo leyó el cargador.
    pub(crate) fn contenido(&self, i: usize) -> &[u8] {
        assert!(i < self.retenidos, "programas: se leyó el archivo {i} del paquete de arranque sin retenerlo");
        let programa = &self.programas[i];
        let puntero = memoria::fisica_a_virtual(DirFisica(programa.fisica)).cast_const();
        // SEGURIDAD: `retener` comprobó que `[fisica, fisica + tamano)` es RAM
        // del mapa directo, en páginas propias del archivo, y la retuvo: el
        // asignador no las entrega mientras viva este `Paquete`, y el trozo
        // no vive más que `&self` (`soltar` consume el paquete). Nadie escribe
        // en el paquete (el cargador terminó; el núcleo solo lo lee), sus
        // bytes están inicializados (el cargador los leyó del disco sobre
        // páginas en cero) y `tamano` cabe en `isize` (comprobado).
        unsafe { core::slice::from_raw_parts(puntero, programa.tamano as usize) }
    }

    /// Devuelve al asignador todo lo retenido. Devuelve los bytes devueltos.
    fn soltar(mut self) -> Result<u64, Error> {
        self.liberar_todo()
    }

    /// Libera cada archivo retenido, aunque alguno falle; registra cada
    /// fallo y devuelve el primero.
    fn liberar_todo(&mut self) -> Result<u64, Error> {
        let mut bytes = 0u64;
        let mut primer_error = None;
        let retenidos = core::mem::take(&mut self.retenidos);
        let archivos = self.programas[..retenidos].iter().zip(&self.largos).zip(&self.nombres);
        for ((programa, &largo), &nombre) in archivos {
            match memoria::liberar_rango_retenido(DirFisica(programa.fisica), largo) {
                Ok(()) => bytes += largo,
                Err(error) => {
                    crate::error!(
                        "programas: no se pudo devolver «{nombre}» ({:#x}, {largo} bytes) del paquete de arranque: {}",
                        programa.fisica,
                        error.nombre()
                    );
                    primer_error.get_or_insert(error);
                }
            }
        }
        match primer_error {
            Some(error) => Err(error),
            None => Ok(bytes),
        }
    }
}

impl Drop for Paquete<'_> {
    fn drop(&mut self) {
        // Solo queda algo retenido si se sale sin `soltar` (un error al
        // retener); cada fallo ya quedó en el registro.
        let _ = self.liberar_todo();
    }
}
