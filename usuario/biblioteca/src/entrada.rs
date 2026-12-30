//! Punto de entrada de los programas.
//!
//! ```ignore
//! #![no_std]
//! #![no_main]
//!
//! use biblioteca as nv;
//!
//! fn principal(inicio: nv::entrada::Inicio) -> i64 {
//!     nv::println!("hola");
//!     0
//! }
//!
//! nv::programa!(principal);
//! ```
//!
//! `programa!` define `_start(canal: u64, base: u64, entorno: u64) -> !`, que
//! el núcleo arranca con `rdi` = manija de un canal, `rsi` = base de carga del
//! programa y `rdx = 0`; el cargador dinámico, igual pero con `rdx` = su
//! `EntornoDinamico` (ver `dinamico`).
//! Si esos dos valores corresponden a un arranque con mensaje inicial (la base
//! es una dirección alineada a página que contiene a `_start`), `_start` lee
//! del canal el `MensajeInicial` y sus `ManijaInicial`, deja la manija del
//! espacio propio al asignador, instala el bloque del hilo principal y arma el
//! `Inicio`. Después llama a la función principal y termina el proceso con su
//! código (`ProcesoSalir`).
//!
//! Un programa que arranca otro puede seguir la misma convención (canal con un
//! `MensajeInicial` en `rdi`, base de carga en `rsi`): entonces su hijo recibe
//! también un `Inicio` con las manijas que le mande, por papel. Si no lo hace,
//! el hijo recibe un `Inicio` sin manijas, con los dos argumentos en
//! `argumentos()`, y debe entregar su espacio con `memoria::fijar_espacio`
//! antes de reservar memoria.

use alloc::string::String;
use alloc::vec::Vec;
use core::mem;
use core::ptr;

use comun::llamadas::{
    DatosArranque, MAX_MANIJAS_MENSAJE, ManijaEnMensaje, ManijaInicial, MensajeInicial, PaginaTiempo, TipoObjeto,
    VERSION_INTERFAZ, datos_arranque, derechos, papel,
};

use crate::consola;
use crate::dinamico;
use crate::hilo;
use crate::llamada::{self, Bruta};
use crate::manija::{Espacio, Grupo, Hilo, Manija, Memoria, Proceso, Recurso, tipo_desde_u32};
use crate::memoria;
use crate::tiempo;

/// Tamaño del búfer donde se lee el mensaje inicial: cabe el máximo de manijas.
const BYTES_MENSAJE_INICIAL: usize =
    mem::size_of::<MensajeInicial>() + MAX_MANIJAS_MENSAJE * mem::size_of::<ManijaInicial>();

/// Un programa del paquete de arranque (`papel::PROGRAMA`).
#[derive(Debug)]
pub struct ProgramaInicial {
    pub nombre: String,
    /// Índice del archivo en el paquete de arranque.
    pub indice: u32,
    /// Memoria de solo lectura con el contenido del archivo.
    pub memoria: Memoria,
}

/// Una manija inicial que no corresponde a ningún papel conocido (o que llegó
/// repetida o con otro tipo de objeto).
#[derive(Debug)]
pub struct ManijaSuelta {
    pub papel: u32,
    pub indice: u32,
    pub nombre: String,
    /// Tipo con el que llegó, `None` si el núcleo mandó uno desconocido.
    pub tipo: Option<TipoObjeto>,
    pub manija: Manija,
}

/// Lo que recibe un programa al arrancar: sus manijas iniciales por papel.
#[derive(Debug)]
pub struct Inicio {
    argumentos: (u64, u64),
    mensaje: Option<MensajeInicial>,
    proceso: Option<Proceso>,
    hilo: Option<Hilo>,
    espacio: Option<Espacio>,
    grupo_raiz: Option<Grupo>,
    recurso_raiz: Option<Recurso>,
    programas: Vec<ProgramaInicial>,
    registro_previo: Option<Memoria>,
    volcado_previo: Option<Memoria>,
    caja_previa: Option<Memoria>,
    arranque: DatosArranque,
    otras: Vec<ManijaSuelta>,
}

impl Inicio {
    fn vacio(argumentos: (u64, u64), mensaje: Option<MensajeInicial>) -> Inicio {
        Inicio {
            argumentos,
            mensaje,
            proceso: None,
            hilo: None,
            espacio: None,
            grupo_raiz: None,
            recurso_raiz: None,
            programas: Vec::new(),
            registro_previo: None,
            volcado_previo: None,
            caja_previa: None,
            arranque: DatosArranque::default(),
            otras: Vec::new(),
        }
    }

    /// Ubica una manija según su papel; si el papel es desconocido, está
    /// repetido o el tipo no corresponde, queda en `otras`.
    fn colocar(&mut self, descriptor: &ManijaInicial, tipo: u32, manija: Manija) {
        let tipo_conocido = tipo_desde_u32(tipo);
        let nombre = nombre_de(&descriptor.nombre);
        match (descriptor.papel, tipo_conocido) {
            (papel::PROCESO_PROPIO, Some(TipoObjeto::Proceso)) if self.proceso.is_none() => {
                self.proceso = Some(Proceso::desde_manija(manija));
            }
            (papel::HILO_PROPIO, Some(TipoObjeto::Hilo)) if self.hilo.is_none() => {
                self.hilo = Some(Hilo::desde_manija(manija));
            }
            (papel::ESPACIO_PROPIO, Some(TipoObjeto::Espacio)) if self.espacio.is_none() => {
                self.espacio = Some(Espacio::desde_manija(manija));
            }
            (papel::GRUPO_RAIZ, Some(TipoObjeto::Grupo)) if self.grupo_raiz.is_none() => {
                self.grupo_raiz = Some(Grupo::desde_manija(manija));
            }
            (papel::RECURSO_RAIZ, Some(TipoObjeto::Recurso)) if self.recurso_raiz.is_none() => {
                self.recurso_raiz = Some(Recurso::desde_manija(manija));
            }
            (papel::PROGRAMA, Some(TipoObjeto::Memoria)) => {
                self.programas.push(ProgramaInicial {
                    nombre,
                    indice: descriptor.indice,
                    memoria: Memoria::desde_manija(manija),
                });
            }
            (papel::REGISTRO_PREVIO, Some(TipoObjeto::Memoria))
                if self.registro_previo.is_none() =>
            {
                self.registro_previo = Some(Memoria::desde_manija(manija));
            }
            (papel::VOLCADO_PREVIO, Some(TipoObjeto::Memoria))
                if self.volcado_previo.is_none() =>
            {
                self.volcado_previo = Some(Memoria::desde_manija(manija));
            }
            (papel::CAJA_PREVIA, Some(TipoObjeto::Memoria)) if self.caja_previa.is_none() => {
                self.caja_previa = Some(Memoria::desde_manija(manija));
            }
            (papel::ARRANQUE, Some(TipoObjeto::Memoria)) => {
                let mut b = [0u8; DatosArranque::BYTES];
                if Memoria::desde_manija(manija).leer(0, &mut b).is_ok() {
                    self.arranque = DatosArranque::desde_bytes(&b);
                }
            }
            _ => self.otras.push(ManijaSuelta {
                papel: descriptor.papel,
                indice: descriptor.indice,
                nombre,
                tipo: tipo_conocido,
                manija,
            }),
        }
    }

    /// `rdi` y `rsi` con los que el núcleo (o quien lo arrancó) entró a `_start`.
    pub fn argumentos(&self) -> (u64, u64) {
        self.argumentos
    }

    /// `true` si el programa recibió el mensaje inicial.
    pub fn tiene_mensaje(&self) -> bool {
        self.mensaje.is_some()
    }

    /// El mensaje inicial, si llegó.
    pub fn mensaje(&self) -> Option<&MensajeInicial> {
        self.mensaje.as_ref()
    }

    /// Base donde quedó cargado el programa (la de `_start` si no hubo mensaje).
    pub fn base_programa(&self) -> u64 {
        match &self.mensaje {
            Some(mensaje) => mensaje.base_programa,
            None => self.argumentos.1,
        }
    }

    /// Página de tiempo de este proceso (ver `tiempo`).
    pub fn pagina_tiempo(&self) -> Option<&'static PaginaTiempo> {
        tiempo::pagina()
    }

    /// El proceso propio (`papel::PROCESO_PROPIO`).
    pub fn proceso(&self) -> Option<&Proceso> {
        self.proceso.as_ref()
    }

    /// El hilo principal (`papel::HILO_PROPIO`).
    pub fn hilo(&self) -> Option<&Hilo> {
        self.hilo.as_ref()
    }

    /// El espacio de direcciones propio (`papel::ESPACIO_PROPIO`). Ausente si
    /// la biblioteca se quedó con la manija para el asignador.
    pub fn espacio(&self) -> Option<&Espacio> {
        self.espacio.as_ref()
    }

    /// El grupo raíz (`papel::GRUPO_RAIZ`).
    pub fn grupo_raiz(&self) -> Option<&Grupo> {
        self.grupo_raiz.as_ref()
    }

    /// El recurso raíz (`papel::RECURSO_RAIZ`).
    pub fn recurso_raiz(&self) -> Option<&Recurso> {
        self.recurso_raiz.as_ref()
    }

    /// Los archivos del paquete de arranque: nombre y memoria de solo lectura.
    pub fn programas(&self) -> impl Iterator<Item = (&str, &Memoria)> + '_ {
        self.programas
            .iter()
            .map(|programa| (programa.nombre.as_str(), &programa.memoria))
    }

    /// Un archivo del paquete de arranque por su nombre.
    pub fn programa(&self, nombre: &str) -> Option<&Memoria> {
        self.programas()
            .find(|(nombre_programa, _)| *nombre_programa == nombre)
            .map(|(_, memoria)| memoria)
    }

    /// Los archivos del paquete de arranque con su índice.
    pub fn programas_con_indice(&self) -> &[ProgramaInicial] {
        &self.programas
    }

    /// La memoria con el registro persistente del arranque anterior.
    pub fn registro_previo(&self) -> Option<&Memoria> {
        self.registro_previo.as_ref()
    }

    /// La memoria con el volcado del fallo del núcleo en que terminó el
    /// arranque anterior (formato `comun::volcado`), si lo hubo.
    pub fn volcado_previo(&self) -> Option<&Memoria> {
        self.volcado_previo.as_ref()
    }

    /// Lo último que hizo cada CPU en el arranque anterior, si se paró de golpe
    /// (`comun::medicion::caja`).
    pub fn caja_previa(&self) -> Option<&Memoria> {
        self.caja_previa.as_ref()
    }

    /// Si se arrancó con la opción `pruebas`.
    pub fn con_pruebas(&self) -> bool {
        self.arranque.banderas & datos_arranque::PRUEBAS != 0
    }

    /// Si se arrancó con la opción `depuracion_red`.
    pub fn con_depuracion_red(&self) -> bool {
        self.arranque.banderas & datos_arranque::DEPURACION_RED != 0
    }

    /// Si se arrancó con la opción `medir`, que deja la medición encendida.
    pub fn con_medicion(&self) -> bool {
        self.arranque.banderas & datos_arranque::MEDIR != 0
    }

    /// GUID único de la partición de la que se arrancó (los 16 bytes de la
    /// tabla GPT), si el firmware lo dijo.
    pub fn particion_de_arranque(&self) -> Option<[u8; 16]> {
        (self.arranque.particion != [0; 16]).then_some(self.arranque.particion)
    }

    /// Manijas iniciales sin papel conocido.
    pub fn otras(&self) -> &[ManijaSuelta] {
        &self.otras
    }

    /// Toma el proceso propio (queda de quien lo tome).
    pub fn tomar_proceso(&mut self) -> Option<Proceso> {
        self.proceso.take()
    }

    /// Toma el hilo principal.
    pub fn tomar_hilo(&mut self) -> Option<Hilo> {
        self.hilo.take()
    }

    /// Toma el espacio propio.
    pub fn tomar_espacio(&mut self) -> Option<Espacio> {
        self.espacio.take()
    }

    /// Toma el grupo raíz.
    pub fn tomar_grupo_raiz(&mut self) -> Option<Grupo> {
        self.grupo_raiz.take()
    }

    /// Toma el recurso raíz.
    pub fn tomar_recurso_raiz(&mut self) -> Option<Recurso> {
        self.recurso_raiz.take()
    }

    /// Toma los archivos del paquete de arranque.
    pub fn tomar_programas(&mut self) -> Vec<ProgramaInicial> {
        mem::take(&mut self.programas)
    }

    /// Toma el registro previo.
    pub fn tomar_registro_previo(&mut self) -> Option<Memoria> {
        self.registro_previo.take()
    }

    /// Toma el volcado previo.
    pub fn tomar_volcado_previo(&mut self) -> Option<Memoria> {
        self.volcado_previo.take()
    }

    /// Saca de `otras` la primera manija con ese papel (y ese nombre, si se da).
    pub fn tomar_papel(&mut self, papel: u32, nombre: Option<&str>) -> Option<ManijaSuelta> {
        let posicion = self
            .otras
            .iter()
            .position(|m| m.papel == papel && nombre.is_none_or(|n| m.nombre == n))?;
        Some(self.otras.remove(posicion))
    }

    /// Toma las manijas sin papel conocido.
    pub fn tomar_otras(&mut self) -> Vec<ManijaSuelta> {
        mem::take(&mut self.otras)
    }
}

/// Nombre UTF-8 de una manija inicial: hasta el primer byte 0.
fn nombre_de(bytes: &[u8; 48]) -> String {
    let fin = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..fin]).into_owned()
}

/// `true` si `canal` y `base` tienen la forma de un arranque con mensaje
/// inicial: una manija de 32 bits y una base alineada a página que contiene a
/// `_start` en una imagen de a lo más 1 GiB.
fn parece_arranque_con_mensaje(canal: u64, base: u64, direccion_start: usize) -> bool {
    let start = direccion_start as u64;
    canal != 0
        && canal <= u64::from(u32::MAX)
        && base != 0
        && base % memoria::TAMANO_PAGINA as u64 == 0
        && start >= base
        && start - base < (1 << 30)
}

/// Lee el descriptor número `indice` del mensaje inicial.
fn descriptor(bytes: &[u8; BYTES_MENSAJE_INICIAL], indice: usize) -> ManijaInicial {
    let desplazamiento =
        mem::size_of::<MensajeInicial>() + indice * mem::size_of::<ManijaInicial>();
    // SEGURIDAD: `recibir` comprobó que el mensaje tiene exactamente la
    // cabecera y `cantidad_manijas` descriptores, y `indice` es menor que esa
    // cantidad; `ManijaInicial` es `repr(C)` y solo tiene enteros, así que
    // cualquier contenido es válido; la lectura no exige alineación.
    unsafe { ptr::read_unaligned(bytes.as_ptr().add(desplazamiento) as *const ManijaInicial) }
}

/// Lee y valida el mensaje inicial. Devuelve la cabecera y la cantidad de
/// manijas. Cualquier incoherencia termina el programa con un pánico que dice
/// qué se esperaba y qué llegó.
fn recibir(
    canal: Bruta,
    bytes: &mut [u8; BYTES_MENSAJE_INICIAL],
    manijas: &mut [ManijaEnMensaje; MAX_MANIJAS_MENSAJE],
) -> (MensajeInicial, usize) {
    let (n_bytes, n_manijas) = match llamada::canal_leer(canal, bytes, manijas) {
        Ok(recibido) => recibido,
        Err(e) => panic!(
            "no se pudo leer el mensaje inicial del canal {}: {} ({:?}, necesarios: {} bytes y {} manijas)",
            canal,
            e.error.nombre(),
            e.error,
            e.bytes_canal(),
            e.manijas_canal()
        ),
    };
    if n_bytes < mem::size_of::<MensajeInicial>() {
        panic!(
            "el mensaje inicial trae {} bytes y la cabecera necesita {}",
            n_bytes,
            mem::size_of::<MensajeInicial>()
        );
    }
    // SEGURIDAD: se comprobó que hay bytes para la cabecera; `MensajeInicial`
    // es `repr(C)` y solo tiene enteros; la lectura no exige alineación.
    let mensaje = unsafe { ptr::read_unaligned(bytes.as_ptr() as *const MensajeInicial) };
    if mensaje.version != VERSION_INTERFAZ {
        panic!(
            "versión de la interfaz distinta: el núcleo entregó la {} y la biblioteca habla la {}",
            mensaje.version, VERSION_INTERFAZ
        );
    }
    let cantidad = mensaje.cantidad_manijas as usize;
    let esperados = mem::size_of::<MensajeInicial>() + cantidad * mem::size_of::<ManijaInicial>();
    if cantidad != n_manijas || n_bytes != esperados {
        panic!(
            "mensaje inicial incoherente: anuncia {} manijas y {} bytes, llegaron {} manijas y {} bytes",
            cantidad, esperados, n_manijas, n_bytes
        );
    }
    (mensaje, cantidad)
}

/// Prepara el programa: lee el mensaje inicial si lo hay, deja el espacio al
/// asignador, instala el bloque del hilo principal y arma el `Inicio`.
fn preparar(canal: u64, base: u64, direccion_start: usize) -> Inicio {
    if !parece_arranque_con_mensaje(canal, base, direccion_start) {
        iniciar_hilo_principal();
        return Inicio::vacio((canal, base), None);
    }
    let mut bytes = [0u8; BYTES_MENSAJE_INICIAL];
    let mut manijas = [ManijaEnMensaje {
        manija: 0,
        operacion: 0,
        derechos: 0,
        tipo: 0,
    }; MAX_MANIJAS_MENSAJE];
    // `parece_arranque_con_mensaje` garantiza que `canal` cabe en 32 bits.
    let (mensaje, cantidad) = recibir(canal as Bruta, &mut bytes, &mut manijas);

    // Primera fase, sin reservar memoria: el asignador necesita el espacio propio.
    let mut espacio_cedido = false;
    let mut hay_espacio = false;
    for (indice, recibida) in manijas.iter().take(cantidad).enumerate() {
        if descriptor(&bytes, indice).papel != papel::ESPACIO_PROPIO
            || recibida.tipo != TipoObjeto::Espacio as u32
        {
            continue;
        }
        hay_espacio = true;
        // El asignador usa su propia copia, para que el programa pueda cerrar o
        // entregar la suya; si no se puede copiar, el asignador se queda con la original.
        match llamada::manija_duplicar(recibida.manija, derechos::MISMOS) {
            Ok(copia) => memoria::iniciar(copia),
            Err(_) => {
                memoria::iniciar(recibida.manija);
                espacio_cedido = true;
            }
        }
        break;
    }
    if !hay_espacio {
        panic!(
            "el mensaje inicial no trae el espacio de direcciones propio (papel::ESPACIO_PROPIO)"
        );
    }
    tiempo::fijar_pagina(mensaje.pagina_tiempo as usize);
    iniciar_hilo_principal();

    // Segunda fase: ya se puede reservar memoria.
    let mut inicio = Inicio::vacio((canal, base), Some(mensaje));
    for (indice, recibida) in manijas.iter().take(cantidad).enumerate() {
        let descriptor = descriptor(&bytes, indice);
        // SEGURIDAD: el núcleo creó esta manija para este proceso con el mensaje
        // y nadie más la conoce.
        let manija = unsafe { Manija::desde_bruto(recibida.manija) };
        if espacio_cedido && descriptor.papel == papel::ESPACIO_PROPIO {
            // La manija pasó a ser del asignador: no se cierra.
            let _ = manija.soltar_sin_cerrar();
            continue;
        }
        inicio.colocar(&descriptor, recibida.tipo, manija);
    }
    inicio
}

/// Instala el bloque del hilo principal; si falla lo dice en la consola (los
/// `Mutex` siguen funcionando, sin herencia de prioridad, y `hilo::crear`
/// volverá a intentarlo y devolverá el error).
fn iniciar_hilo_principal() {
    if let Err(e) = hilo::iniciar_principal() {
        consola::imprimir_error(format_args!(
            "biblioteca: no se pudo preparar el hilo principal: {} ({:?})\n",
            e.nombre(),
            e
        ));
    }
}

/// Arranque de un programa; lo llama `_start` (ver `programa!`). `entorno`
/// es el `rdx` de la entrada: 0 en un programa static-pie, la dirección del
/// `EntornoDinamico` en uno que arrancó el cargador dinámico.
#[doc(hidden)]
pub fn arrancar(
    canal: u64,
    base: u64,
    entorno: u64,
    direccion_start: usize,
    principal: fn(Inicio) -> i64,
) -> ! {
    // Antes que nada: el bloque del hilo principal depende del entorno.
    dinamico::fijar(entorno);
    let inicio = preparar(canal, base, direccion_start);
    let codigo = principal(inicio);
    dinamico::finalizar();
    llamada::proceso_salir(codigo)
}

/// Define el punto de entrada del programa.
///
/// `programa!(principal)` define `_start(canal: u64, base: u64, entorno: u64) -> !`,
/// que prepara la biblioteca y llama a `principal(inicio: Inicio) -> i64`; el
/// valor que devuelve es el código de salida del proceso (antes de salir
/// corren los finalizadores, si el programa lo cargó el cargador dinámico).
/// El programa debe ser `#![no_std]` y `#![no_main]`.
#[macro_export]
macro_rules! programa {
    ($principal:path) => {
        #[unsafe(no_mangle)]
        pub extern "C" fn _start(canal: u64, base: u64, entorno: u64) -> ! {
            $crate::entrada::arrancar(canal, base, entorno, _start as usize, $principal)
        }
    };
}
