//! Procesos hijos de prueba: se crean vacíos, se les carga un programa
//! pequeño de código de máquina y una pila, se les mapea memoria compartida y
//! se arrancan. El padre los termina al soltarlos.

use alloc::format;
use core::mem::size_of;
use core::ptr;
use core::sync::atomic::{AtomicU32, AtomicU8, AtomicU64, Ordering};

use biblioteca as nv;
use nv::interfaz::{ArgumentosProceso, EstadoHuesped, mapeo, senales};
use nv::llamada;
use nv::{Espacio, Grupo, Hilo, Memoria, Proceso};

use crate::apoyo::{Mapeo, esperar_senal, paginas};
use crate::ensamblador::Codigo;
use crate::informe::{Con, Falla};

/// Dónde se carga el código del hijo en su espacio.
pub const BASE_CODIGO: u64 = 0x0000_5000_0000_0000;
/// Pila del hijo.
pub const BASE_PILA: u64 = 0x0000_5000_0010_0000;
pub const TAM_PILA: u64 = 64 * 1024;
/// Página compartida con el padre.
pub const BASE_COMPARTIDA: u64 = 0x0000_5000_0020_0000;
/// Página de copia al escribir.
pub const BASE_COW: u64 = 0x0000_5000_0030_0000;
/// Código y datos del huésped (zona huésped, mitad baja).
pub const BASE_CODIGO_HUESPED: u64 = 0x0000_0000_0010_0000;
pub const BASE_DATOS_HUESPED: u64 = 0x0000_0000_0020_0000;

/// Palabras de 64 bits que ocupa un `EstadoHuesped`.
pub const PALABRAS_ESTADO: usize = size_of::<EstadoHuesped>() / 8;
const _: () = assert!(size_of::<EstadoHuesped>() % 8 == 0);

/// Disposición de la página que comparten padre e hijo. Toda ella son
/// atómicos porque la escriben los dos lados (y el núcleo) a la vez.
#[repr(C)]
pub struct Pagina {
    /// El padre pone 1 para que la ronda `i` del anfitrión huésped arranque.
    pub ir: [AtomicU32; 8],
    /// El hijo pone 1 cuando termina la ronda `i`.
    pub hecho: [AtomicU32; 8],
    /// Lo que devolvió `HuespedEntrar` en la ronda `i`.
    pub salida: [AtomicU64; 8],
    /// `EstadoHuesped` en palabras.
    pub estado: [AtomicU64; PALABRAS_ESTADO],
    pub orden: AtomicU32,
    pub respuesta: AtomicU32,
    pub listo: AtomicU32,
    pub dato: [AtomicU64; 8],
    pub texto: [AtomicU8; 64],
}

const _: () = assert!(size_of::<Pagina>() <= 4096);

impl Pagina {
    /// Deja el estado del huésped que el hijo pasará a `HuespedEntrar`.
    pub fn guardar_estado(&self, estado: &EstadoHuesped) {
        let mut palabras = [0u64; PALABRAS_ESTADO];
        // SEGURIDAD: `EstadoHuesped` es `repr(C)`, solo tiene enteros, no
        // tiene relleno (su tamaño es múltiplo de 8 y lo comprueba una
        // constante) y `palabras` tiene exactamente su tamaño.
        unsafe {
            ptr::copy_nonoverlapping(
                estado as *const EstadoHuesped as *const u8,
                palabras.as_mut_ptr() as *mut u8,
                size_of::<EstadoHuesped>(),
            );
        }
        for (destino, valor) in self.estado.iter().zip(palabras) {
            destino.store(valor, Ordering::Release);
        }
    }

    /// Lee el estado del huésped tal como lo dejó el núcleo.
    pub fn cargar_estado(&self) -> EstadoHuesped {
        let mut palabras = [0u64; PALABRAS_ESTADO];
        for (destino, origen) in palabras.iter_mut().zip(self.estado.iter()) {
            *destino = origen.load(Ordering::Acquire);
        }
        let mut estado = EstadoHuesped::default();
        // SEGURIDAD: ver `guardar_estado`; cualquier patrón de bytes es un
        // `EstadoHuesped` válido.
        unsafe {
            ptr::copy_nonoverlapping(
                palabras.as_ptr() as *const u8,
                &mut estado as *mut EstadoHuesped as *mut u8,
                size_of::<EstadoHuesped>(),
            );
        }
        estado
    }
}

/// Una página de memoria compartida, mapeada en este proceso.
pub struct Compartida {
    memoria: Memoria,
    mapeo: Mapeo,
}

impl Compartida {
    pub fn nueva() -> Result<Compartida, Falla> {
        let memoria = Memoria::crear(4096).en("MemoriaCrear")?;
        let mapeo = Mapeo::de(&memoria, 4096, mapeo::LEER | mapeo::ESCRIBIR)?;
        Ok(Compartida { memoria, mapeo })
    }

    pub fn pagina(&self) -> &Pagina {
        // SEGURIDAD: el mapeo mide una página, la dirección está alineada a
        // página, `Pagina` cabe en una (lo comprueba una constante) y todo su
        // contenido son atómicos, válidos con cualquier patrón de bytes.
        unsafe { &*(self.mapeo.direccion() as *const Pagina) }
    }

    pub fn memoria(&self) -> &Memoria {
        &self.memoria
    }

    /// Registra como compartidas entre procesos las palabras de futex.
    pub fn registrar_futex(&self) -> Result<(), Falla> {
        let pagina = self.pagina();
        for palabra in pagina.ir.iter().chain(pagina.hecho.iter()) {
            llamada::futex_compartido(palabra).en("FutexCompartido")?;
        }
        for palabra in [&pagina.orden, &pagina.respuesta, &pagina.listo] {
            llamada::futex_compartido(palabra).en("FutexCompartido")?;
        }
        Ok(())
    }
}

/// Un proceso hijo con su espacio y su hilo principal (sin arrancar hasta
/// `iniciar`).
pub struct Hijo {
    pub proceso: Proceso,
    pub espacio: Espacio,
    pub hilo: Hilo,
}

impl Hijo {
    /// Crea el proceso en `grupo`, le carga `programa` en `BASE_CODIGO` (lectura
    /// y ejecución) y una pila.
    pub fn crear(
        grupo: &Grupo,
        nombre: &str,
        opciones: u32,
        programa: &Codigo,
    ) -> Result<Hijo, Falla> {
        let argumentos = ArgumentosProceso {
            nombre: nombre.as_ptr() as u64,
            largo_nombre: nombre.len() as u64,
            opciones,
            ..Default::default()
        };
        let (proceso, espacio) = Proceso::crear(grupo, &argumentos).en("ProcesoCrear")?;
        let hilo = proceso.crear_hilo("principal").en("HiloCrear")?;
        let hijo = Hijo {
            proceso,
            espacio,
            hilo,
        };
        let largo = paginas(programa.bytes().len() as u64).max(4096);
        let codigo = Memoria::crear(largo).en("MemoriaCrear(código)")?;
        codigo
            .escribir(0, programa.bytes())
            .en("MemoriaEscribir(código)")?;
        hijo.mapear(&codigo, BASE_CODIGO, largo, mapeo::LEER | mapeo::EJECUTAR)?;
        let pila = Memoria::crear(TAM_PILA).en("MemoriaCrear(pila)")?;
        hijo.mapear(&pila, BASE_PILA, TAM_PILA, mapeo::LEER | mapeo::ESCRIBIR)?;
        Ok(hijo)
    }

    /// Mapea `memoria` en el espacio del hijo en una dirección exacta.
    pub fn mapear(
        &self,
        memoria: &Memoria,
        direccion: u64,
        largo: u64,
        opciones: u32,
    ) -> Result<(), Falla> {
        // SEGURIDAD: se mapea en el espacio de otro proceso; no cambia ningún
        // mapeo de este proceso, así que no invalida referencias propias.
        unsafe {
            self.espacio
                .mapear(opciones | mapeo::FIJA, direccion, memoria, 0, largo)
        }
        .map(|_| ())
        .en("EspacioMapear(hijo)")
    }

    /// Arranca el hilo principal en `BASE_CODIGO`.
    pub fn iniciar(&self) -> Result<(), Falla> {
        self.proceso
            .iniciar(&self.hilo, BASE_CODIGO, BASE_PILA + TAM_PILA, 0, 0)
            .en("ProcesoIniciar")
    }

    /// Espera a que termine y devuelve su código de salida.
    pub fn esperar_fin(&self, ms: u64) -> Result<i64, Falla> {
        esperar_senal(&self.proceso, senales::TERMINADO, ms)
            .map_err(|e| Falla::con_error(format!("el hijo no terminó en {} ms", ms), e))?;
        self.proceso
            .codigo_salida()
            .en("ObjetoLeerPropiedad(CODIGO_SALIDA)")
    }

    /// Termina al hijo si sigue vivo; se usa al soltarlo.
    fn terminar_al_soltar(&self) {
        // Si ya terminó, el núcleo responde con un error que no importa.
        let _ = self.proceso.terminar(-1000);
    }
}

impl Drop for Hijo {
    fn drop(&mut self) {
        self.terminar_al_soltar();
    }
}
