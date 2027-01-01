//! El protocolo del servicio `archivos`: lo que viaja por los canales entre el
//! servicio y sus clientes. La forma en bytes de todo está aquí; la comparten
//! el servicio y el cliente (zona protegida de la declaración).
//!
//! # Conexiones
//! Cada canal con el servicio es una **conexión** (`CanalLlamar`: la
//! biblioteca pone el identificador de transacción). Una conexión tiene una
//! `Credencial` (con quién se comprueban los permisos de cada operación), un
//! **espacio de nombres** (el árbol de nombres y los montajes que ve) y sus
//! propios archivos abiertos. La conexión que recibe quien arranca el servicio
//! es la del dueño de la máquina (todos los permisos); `CREAR_CONEXION` da
//! otras (ver su comentario).
//!
//! # Formato de una petición y de su respuesta
//! Cada petición empieza con [`Peticion`] (40 bytes) y sigue el cuerpo de la
//! operación (rutas y demás con su largo delante, ver `codec`). Cada respuesta
//! empieza con [`Respuesta`] (40 bytes) y sigue lo que devuelve la operación;
//! si `Respuesta::error` no es 0, lo que sigue es el texto completo del error
//! (D-035). `estado` es 0, o `-(Error)` del núcleo cuando la petición misma
//! estaba mal (manija desconocida, mensaje truncado, operación inexistente).
//!
//! Los datos van de dos maneras: **en el mensaje** (`LEER`, `ESCRIBIR`, hasta
//! [`MAX_DATOS`] bytes por mensaje) o **por memoria compartida**
//! (`LEER_MEMORIA`, `ESCRIBIR_MEMORIA`: el cliente adjunta un objeto de
//! memoria y el servicio copia directamente entre él y la caché de páginas, sin
//! límite de largo por mensaje).
//!
//! # Archivos abiertos
//! `ABRIR` devuelve un número de archivo abierto (`manija`, distinto de 0)
//! propio de la conexión; las operaciones sobre un archivo lo llevan en
//! `Peticion::manija`. En las operaciones por ruta, `Peticion::manija` es el
//! directorio base de las rutas relativas (un archivo abierto que es
//! directorio), o 0 para la raíz del espacio de nombres de la conexión.

use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Error;
use comun::archivos::{
    Aparato, Atributos, Cambios, Credencial, ErrorArchivos, Etiqueta, InfoVolumen, MAX_GRUPOS, Permisos, Tiempo,
    TipoNodo,
};
use comun::bloques::ErrorBloques;

use crate::codec::{Escritor, Lector};

/// Nombre del canal del servicio en el mensaje inicial (`papel::CANAL`).
pub const NOMBRE_CANAL: &str = "archivos";

/// Bytes de datos como mucho en un mensaje de `LEER` o `ESCRIBIR`.
pub const MAX_DATOS: usize = 32 * 1024;

/// Bytes de entradas de directorio como mucho en una respuesta de
/// `LEER_DIRECTORIO`.
pub const MAX_BYTES_DIRECTORIO: usize = 32 * 1024;

/// `Peticion::a` de `LEER` y `ESCRIBIR`: usar (y avanzar) la posición del
/// archivo abierto.
pub const POSICION_ACTUAL: u64 = u64::MAX;

/// `Peticion::a` de `ESCRIBIR` y `ESCRIBIR_MEMORIA`: al final del archivo, sin
/// que nada se meta entre medias. `Respuesta::b` dice dónde quedó el final.
pub const POSICION_FIN: u64 = u64::MAX - 1;

/// Operaciones.
pub mod operacion {
    /// `manija` = base, `opciones` = `abrir::*`, `permisos` = permisos al
    /// crear; cuerpo: ruta. Respuesta: `a` = archivo abierto; cuerpo:
    /// atributos.
    pub const ABRIR: u32 = 1;
    /// `manija` = archivo abierto.
    pub const CERRAR: u32 = 2;
    /// `manija`; `a` = posición o `POSICION_ACTUAL`; `b` = largo (hasta
    /// `MAX_DATOS`). Respuesta: `a` = bytes leídos; cuerpo: los bytes.
    pub const LEER: u32 = 3;
    /// `manija`; `a` = posición o `POSICION_ACTUAL`; cuerpo: los bytes (hasta
    /// `MAX_DATOS`). Con `abrir::AGREGAR` abierto, siempre al final.
    /// Respuesta: `a` = bytes escritos.
    pub const ESCRIBIR: u32 = 4;
    /// Como `LEER`, pero los datos van a un objeto de memoria adjunto:
    /// `c` = desplazamiento en la memoria; `b` = largo (sin límite de
    /// mensaje).
    pub const LEER_MEMORIA: u32 = 5;
    /// Como `ESCRIBIR`, pero los datos salen de un objeto de memoria adjunto.
    pub const ESCRIBIR_MEMORIA: u32 = 6;
    /// `manija`; `a` = desplazamiento (con signo); `opciones` = `desde::*`.
    /// Respuesta: `a` = posición nueva.
    pub const POSICION: u32 = 7;
    /// `manija` = archivo abierto. Cuerpo de la respuesta: atributos.
    pub const ATRIBUTOS: u32 = 8;
    /// `manija` = base; `opciones` = `abrir::NO_SEGUIR`; cuerpo: ruta.
    pub const ATRIBUTOS_RUTA: u32 = 9;
    /// `manija` = archivo abierto; `opciones` = `cambiar::*`; cuerpo: cambios.
    pub const CAMBIAR: u32 = 10;
    /// Como `CAMBIAR` por ruta: `manija` = base; cuerpo: ruta y cambios.
    pub const CAMBIAR_RUTA: u32 = 11;
    /// `manija` = directorio abierto; `a` = posición (0 al comenzar); `b` =
    /// bytes como mucho de respuesta. Respuesta: `cantidad` entradas, `a` =
    /// posición siguiente, `b` = 1 si terminó; cuerpo: las entradas.
    pub const LEER_DIRECTORIO: u32 = 12;
    /// `manija` = base; `permisos`; cuerpo: ruta.
    pub const CREAR_DIRECTORIO: u32 = 13;
    /// `manija` = base; cuerpo: ruta y destino del enlace.
    pub const CREAR_SIMBOLICO: u32 = 14;
    /// `manija` = base; cuerpo: ruta. Respuesta: el destino.
    pub const LEER_ENLACE: u32 = 15;
    /// Enlace duro: `manija` = base de la ruta existente, `a` = base de la
    /// ruta nueva; cuerpo: ruta existente y ruta nueva.
    pub const ENLAZAR: u32 = 16;
    /// `manija` = base de la ruta de origen, `a` = base de la de destino;
    /// cuerpo: origen y destino.
    pub const RENOMBRAR: u32 = 17;
    /// Quita un nombre que no es directorio. `manija` = base; cuerpo: ruta.
    pub const BORRAR: u32 = 18;
    /// Quita un directorio vacío. `manija` = base; cuerpo: ruta.
    pub const QUITAR_DIRECTORIO: u32 = 19;
    /// Lleva lo sucio al medio. `manija` != 0: ese archivo; `opciones` =
    /// `vaciar::MONTAJE` con `a` = montaje: todo ese montaje; si no, todo.
    pub const VACIAR: u32 = 20;
    /// Monta un volumen. Ver `montar` y `origen`. Respuesta: `a` = montaje.
    pub const MONTAR: u32 = 21;
    /// Desmonta. `opciones` = `desmontar::*`; cuerpo: ruta del punto de
    /// montaje (o `a` = montaje con `desmontar::POR_ID`).
    pub const DESMONTAR: u32 = 22;
    /// Lista los montajes del espacio de nombres de la conexión.
    pub const MONTAJES: u32 = 23;
    /// `manija` = base; cuerpo: ruta de algo dentro del volumen (vacía = el
    /// propio archivo abierto).
    pub const INFO_VOLUMEN: u32 = 24;
    /// Otra conexión, con otra credencial (y, si se pide, otro espacio de
    /// nombres). Adjunta el extremo del canal que quedará como conexión.
    pub const CREAR_CONEXION: u32 = 25;
    /// La credencial de la conexión.
    pub const CREDENCIAL: u32 = 26;
    /// `manija` = archivo abierto; `opciones` = `mapear::*`. Respuesta: `a`
    /// = tamaño de la memoria, `b` = clave del mapeo; adjunta un objeto de
    /// memoria que el servicio paginará con la caché de páginas del archivo.
    pub const MAPEAR: u32 = 27;
    /// `a` = clave del mapeo (la que dio `MAPEAR`).
    pub const DESMAPEAR: u32 = 28;
    /// Contadores del servicio.
    pub const ESTADISTICAS: u32 = 29;
    /// Los 40 bytes de `biblioteca::energia::InformeEnergia` tras la
    /// `Respuesta`.
    pub const ENERGIA: u32 = 30;
    /// Ajusta la configuración (solo con todos los permisos); cuerpo:
    /// `Configuracion` (lo que está en 0 no cambia). Respuesta: la
    /// configuración que quedó.
    pub const CONFIGURAR: u32 = 31;
    /// `manija` = base; `permisos` = `Acceso`; cuerpo: ruta. Dice si la
    /// credencial de la conexión tiene ese acceso.
    pub const ACCESO: u32 = 32;
    /// Revoca una conexión creada con `CREAR_CONEXION`: `a` = su clave (la
    /// que devolvió `CREAR_CONEXION`). Solo la revoca quien la creó o un
    /// ascendiente suyo. Desde ese momento, toda operación por esa conexión y
    /// por las que se crearon desde ella responde `Revocada`; sus archivos
    /// abiertos y mapeos se cierran. Respuesta: `a` = cuántas conexiones
    /// quedaron revocadas (la pedida y sus descendientes).
    pub const REVOCAR: u32 = 33;
    /// Para quien arma su propio árbol de nombres: recorre la ruta **sin
    /// seguir ningún enlace simbólico**. `manija` = base (con la ruta vacía,
    /// cualquier archivo abierto: él mismo); `opciones` = `abrir::*` y
    /// `resolver::ABRIR`; `permisos` = los de un archivo que se crea; cuerpo:
    /// ruta. Respuesta: `cantidad` = `resolver::{LLEGO, ENLACE, FALTA}`, `a` =
    /// componentes recorridos (con el del enlace), `b` = volumen; cuerpo:
    /// atributos (del nodo, del enlace o del directorio donde falta), archivo
    /// abierto (u32, 0 si no se abrió) y destino del enlace (vacío si no es).
    /// Con `ABRIR` abre lo que sea archivo o directorio y, con `abrir::CREAR`,
    /// crea el último componente si falta. Con `resolver::PUNTO`, también lo
    /// demás.
    pub const RESOLVER: u32 = 34;
    /// Nodo especial. `manija` = base; `opciones` = tipo (`tipo_a_u8`);
    /// `permisos`; `a` y `b` = mayor y menor (aparatos); cuerpo: ruta.
    pub const CREAR_NODO: u32 = 35;
    /// `manija` y ruta (vacía = el propio archivo abierto); cuerpo: ruta y
    /// nombre. Respuesta: `a` = 1 si lo tiene; cuerpo: el valor.
    pub const LEER_EXTENDIDO: u32 = 36;
    /// Como `LEER_EXTENDIDO`; cuerpo: ruta, nombre, y si hay valor (u8) y el
    /// valor (sin él, se quita). `opciones` = `extendido::*`. Respuesta: `a` =
    /// 1 si lo tenía.
    pub const FIJAR_EXTENDIDO: u32 = 37;
    /// Como `LEER_EXTENDIDO`; cuerpo: ruta. Respuesta: `cantidad` nombres;
    /// cuerpo: cada uno con su largo.
    pub const LISTAR_EXTENDIDOS: u32 = 38;
    /// Candados de tramos de un archivo, del que los pide (su conexión y ese
    /// archivo abierto). `opciones` = clase (`candado::TRAMOS` o `ENTERO`) y
    /// `candado::PROBAR`; cuerpo: cantidad (u32) y cada tramo (desde u64,
    /// hasta u64 incluido, exclusivo u8). **Reemplazan** a los que ya tenía de
    /// esa clase; si alguno choca con los de otro, `Ocupado` y no cambia nada.
    /// Se sueltan al cerrar el archivo. No obligan a leer ni a escribir.
    pub const BLOQUEAR: u32 = 39;
    /// Un archivo sin nombre en un directorio (`manija` = base; `permisos`;
    /// cuerpo: ruta del directorio), abierto para leer y escribir. `ENLAZAR`
    /// con `enlazar::ABIERTO` le da nombre. Respuesta como `ABRIR`.
    /// `NoSoportado` si el formato no puede dar nombre a lo que no lo tiene.
    pub const CREAR_SIN_NOMBRE: u32 = 40;
    /// Dónde está ahora algo abierto (`manija`), aunque lo hayan movido: `a` = base y cuerpo: ruta (sin enlaces; vacía = la propia base)
    /// de un directorio que lo contiene. Cuerpo de la respuesta: la ruta desde
    /// ese directorio (vacía si son el mismo). `NoExiste` si no está debajo, o si
    /// no es un directorio y no se sabe con qué nombre está (tiene varios).
    /// Tampoco pide permiso para recorrer la ruta.
    pub const UBICAR: u32 = 41;
    /// Cede lo que esta conexión tiene abierto (`manija`) a quien ella le pase la
    /// manija del núcleo que viene en la respuesta. Vale una sola vez, y mientras
    /// siga abierto. Sigue abierto aquí.
    pub const CEDER: u32 = 42;
    /// Recibe lo cedido: se adjunta la manija que dio `CEDER`. Queda abierto en
    /// esta conexión solo como punto de partida, sin leer ni escribir, y lo que
    /// se haga desde él es con los permisos de esta. Respuesta: `a` = su número,
    /// que se cierra aparte. `NoExiste` si en su espacio de nombres no hay ningún
    /// montaje que lo muestre.
    pub const RECIBIR: u32 = 43;
    /// La memoria de `versiones`, para leerla: con ella se sabe si lo que ya se leyó
    /// sigue igual. Adjunta el objeto de memoria.
    pub const VERSIONES: u32 = 44;
    /// `manija` = archivo abierto; `a` = posición; `opciones` = 1 para buscar
    /// un hueco, 0 para datos. Respuesta: `b` = 1 si lo hay y `a` = dónde (el
    /// final del archivo es hueco); no mueve la posición.
    pub const BUSCAR_DATOS: u32 = 45;
    /// `manija` = archivo abierto para escribir; `opciones` = 0 perforar,
    /// 1 quitar, 2 insertar; `a` = desde; `b` = largo.
    pub const CAMBIAR_TRAMO: u32 = 46;
    /// `manija` = archivo o directorio abierto; `opciones` = 1 para ponerlas
    /// (`a` = banderas). Respuesta: `a` = banderas y `b` = proyecto.
    pub const BANDERAS: u32 = 47;
}

/// `Peticion::opciones` de `RESOLVER` (además de `abrir::*`) y lo que dice su
/// respuesta en `cantidad`.
pub mod resolver {
    pub const ABRIR: u32 = 1 << 16;
    pub const LLEGO: u32 = 0;
    pub const ENLACE: u32 = 1;
    /// Existe todo menos el último componente.
    pub const FALTA: u32 = 2;
    /// Faltaba, y se creó y abrió.
    pub const CREADO: u32 = 3;
    /// Antes de nada comprueba que unos directorios abiertos sigan donde se
    /// cree. Tras la ruta van la cantidad (u32) y de cada uno: el archivo
    /// abierto (u32), y la base (u32) y la ruta (vacía = la propia base) donde
    /// debe estar. Uno sin ningún nombre ya no está en ninguna parte: vale. No
    /// pide permiso para recorrer esas rutas.
    pub const COMPROBAR: u32 = 1 << 17;
    /// Con `COMPROBAR`: alguno ya no está ahí, y no se hizo nada. Los atributos
    /// son los suyos.
    pub const MOVIDO: u32 = 4;
    /// Con `ABRIR` y sin leer ni escribir: abre como punto de partida también lo
    /// que no es archivo ni directorio (tuberías, enchufes, aparatos, sin tocar el
    /// aparato), y con `abrir::NO_SEGUIR` el enlace que esté al final de la ruta
    /// (el código sigue siendo `ENLACE`).
    pub const PUNTO: u32 = 1 << 18;
}

/// `Peticion::opciones` de `ENLAZAR`.
pub mod enlazar {
    /// `manija` es el archivo abierto al que se le da el nombre; la ruta
    /// existente va vacía.
    pub const ABIERTO: u32 = 1 << 0;
}

/// `Peticion::opciones` de `RENOMBRAR`.
pub mod renombrar {
    /// Si el destino existe, `YaExiste`.
    pub const SIN_REEMPLAZAR: u32 = 1 << 0;
    /// Los dos deben existir y cambian de lugar.
    pub const INTERCAMBIAR: u32 = 1 << 1;
}

/// `Peticion::opciones` de `FIJAR_EXTENDIDO`.
pub mod extendido {
    /// Falla con `YaExiste` si ya está.
    pub const CREAR: u32 = 1 << 0;
    /// Falla (`a` = 0) si no está.
    pub const REEMPLAZAR: u32 = 1 << 1;
}

/// `Peticion::opciones` de `BLOQUEAR`.
pub mod candado {
    pub const TRAMOS: u32 = 0;
    pub const ENTERO: u32 = 1;
    pub const CLASE: u32 = 0xff;
    /// Solo dice si se podría; no cambia nada.
    pub const PROBAR: u32 = 1 << 8;
    /// Tramos como mucho en una petición.
    pub const MAXIMO: usize = 1024;
}

/// Bits de `Peticion::opciones` en `ABRIR`.
pub mod abrir {
    pub const LEER: u32 = 1 << 0;
    pub const ESCRIBIR: u32 = 1 << 1;
    /// Crea el archivo si no existe.
    pub const CREAR: u32 = 1 << 2;
    /// Con `CREAR`: falla con `YaExiste` si existe.
    pub const EXCLUSIVO: u32 = 1 << 3;
    /// Deja el archivo en 0 bytes (pide escribir).
    pub const TRUNCAR: u32 = 1 << 4;
    /// Toda escritura va al final.
    pub const AGREGAR: u32 = 1 << 5;
    /// Falla con `NoEsDirectorio` si no es un directorio.
    pub const DIRECTORIO: u32 = 1 << 6;
    /// No sigue el enlace simbólico del último componente.
    pub const NO_SEGUIR: u32 = 1 << 7;
}

/// `Peticion::opciones` de `POSICION`.
pub mod desde {
    pub const INICIO: u32 = 0;
    pub const ACTUAL: u32 = 1;
    pub const FINAL: u32 = 2;
}

/// `Peticion::opciones` de `VACIAR`.
pub mod vaciar {
    /// `a` es un montaje: se vacía todo lo suyo.
    pub const MONTAJE: u32 = 1 << 0;
}

/// `Peticion::opciones` de `MONTAR`.
pub mod montar {
    pub const SOLO_LECTURA: u32 = 1 << 0;
    /// No actualizar el tiempo de acceso al leer.
    pub const SIN_ACCESO: u32 = 1 << 1;
}

/// Qué se monta (`Peticion::permisos` de `MONTAR`).
///
/// Cuerpo de `MONTAR`: punto de montaje (ruta), formato (texto; vacío =
/// reconocerlo), ruta de origen (solo `ENLAZADO`). `a` = para `MEMORIA` el
/// tamaño de bloque del aparato (0 = 512), para `TEMPORAL` el máximo de bytes
/// (0 = el predeterminado). `b` = dueño (bajos 32 bits) y grupo (altos 32)
/// para los formatos que no los guardan. `c` = permisos de los archivos
/// (bajos 16 bits) y de los directorios (bits 16 a 31) para los formatos que
/// no los guardan; para `TEMPORAL`, `c` fija los permisos de la raíz
/// (bits 16 a 31, 0 = 0o755) y el dueño y el grupo de `b` son los de la raíz.
/// `DISCO` adjunta un canal con el servicio que atiende el disco y su cuerpo
/// sigue con el origen (`discos::Origen::numeros`: clase y número, u32 cada
/// uno), el tamaño de bloque (u32), el primer bloque (u64) y la cantidad de
/// bloques (u64); `a` = primer bloque de la última sesión de un disco óptico.
pub mod origen {
    /// Una imagen de volumen: se adjunta un objeto de memoria con los bytes
    /// del aparato; el servicio reconoce el formato y lo monta. Todo lo que
    /// se escriba queda en ese objeto de memoria.
    pub const MEMORIA: u32 = 1;
    /// Un directorio del mismo espacio de nombres visto en otro lugar
    /// (montaje enlazado).
    pub const ENLAZADO: u32 = 2;
    /// Un sistema de archivos en memoria nuevo, propio del servicio.
    pub const TEMPORAL: u32 = 3;
    /// Un tramo de un disco, USB o interno, leído y escrito por el propio
    /// servicio con una conexión suya con `usb` o con `disco`.
    pub const DISCO: u32 = 4;
    /// Un sistema de archivos que atiende otro proceso: se adjunta el canal
    /// con él (`archivos_remotos::servir`). Es como se montan las carpetas que
    /// comparte la máquina anfitriona.
    pub const REMOTO: u32 = 5;
}

/// `Peticion::opciones` de `DESMONTAR`.
pub mod desmontar {
    /// Si está ocupado, lo suelta del árbol de nombres ya y lo termina de
    /// desmontar cuando se cierre lo último que lo usa.
    pub const DIFERIDO: u32 = 1 << 0;
    /// `a` es el número de montaje y no hay ruta.
    pub const POR_ID: u32 = 1 << 1;
    /// El disco de debajo ya no existe ni va a volver: se suelta aunque esté
    /// ocupado, sin escribir. Lo que no había llegado al medio se pierde.
    pub const PERDIDO: u32 = 1 << 2;
}

/// `Peticion::opciones` de `CREAR_CONEXION`. La respuesta trae en `a` la
/// **clave** de la conexión nueva (para `REVOCAR`).
pub mod conexion {
    /// La conexión nueva puede crear conexiones con credenciales de otros
    /// usuarios (nunca con todos los permisos): es la que usa el servicio de
    /// usuarios para dar una conexión a cada sesión. Solo la da una conexión
    /// con todos los permisos.
    pub const DELEGAR: u32 = 1 << 0;
    /// El espacio de nombres de la nueva conexión es una copia del de quien
    /// la crea (los mismos montajes, que después evolucionan por separado).
    pub const ESPACIO_COPIA: u32 = 1 << 1;
    /// El espacio de nombres es nuevo y vacío: solo una raíz en memoria.
    pub const ESPACIO_NUEVO: u32 = 1 << 2;
    /// La credencial vale solo dentro de un árbol; fuera de él, la conexión
    /// tiene otra, sin todos los permisos. Tras la credencial van la de fuera y
    /// la ruta del árbol. Solo la da una conexión con todos los permisos en
    /// todas partes; lo que se cree desde la limitada queda igual de limitado.
    pub const LIMITADA: u32 = 1 << 3;
}

/// `Peticion::opciones` de `CAMBIAR` y `CAMBIAR_RUTA`.
pub mod cambiar {
    /// Los tiempos pedidos son «ahora» (quien puede escribir el archivo
    /// puede tocarlo).
    pub const TIEMPOS_AHORA: u32 = 1 << 0;
    /// No sigue el enlace simbólico del último componente (por ruta).
    pub const NO_SEGUIR: u32 = 1 << 1;
}

/// `Peticion::opciones` de `MAPEAR`.
pub mod mapear {
    /// El mapeo puede escribirse (el archivo debe estar abierto para
    /// escribir).
    pub const ESCRIBIR: u32 = 1 << 0;
}

/// Bits de `InfoMontaje::banderas`.
pub mod bandera_montaje {
    pub const SOLO_LECTURA: u32 = 1 << 0;
    pub const ENLAZADO: u32 = 1 << 1;
    /// Soltado del árbol de nombres a la espera del último cierre.
    pub const DESMONTANDO: u32 = 1 << 2;
    /// La raíz del espacio de nombres.
    pub const RAIZ: u32 = 1 << 3;
}

/// Cabecera de una petición.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Peticion {
    pub operacion: u32,
    pub manija: u32,
    pub opciones: u32,
    pub permisos: u32,
    pub a: u64,
    pub b: u64,
    pub c: u64,
}

/// Bytes de [`Peticion`].
pub const BYTES_PETICION: usize = 40;

impl Peticion {
    pub fn con(operacion: u32) -> Peticion {
        Peticion { operacion, ..Peticion::default() }
    }

    pub fn escribir(&self, e: &mut Escritor) {
        e.u32(self.operacion);
        e.u32(self.manija);
        e.u32(self.opciones);
        e.u32(self.permisos);
        e.u64(self.a);
        e.u64(self.b);
        e.u64(self.c);
    }

    pub fn leer(l: &mut Lector<'_>) -> Result<Peticion, Error> {
        Ok(Peticion {
            operacion: l.u32()?,
            manija: l.u32()?,
            opciones: l.u32()?,
            permisos: l.u32()?,
            a: l.u64()?,
            b: l.u64()?,
            c: l.u64()?,
        })
    }
}

/// Cabecera de una respuesta.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Respuesta {
    /// 0 bien; `-(Error)` si la petición misma estaba mal.
    pub estado: i32,
    /// `codigo_error::*`; 0 si no hubo error de archivos.
    pub error: u32,
    /// Entradas que trae el cuerpo, según la operación.
    pub cantidad: u32,
    pub _relleno: u32,
    /// El número que acompaña al error (`Corrupto::numero`, el bloque, el
    /// código del aparato). Sin error, en `LEER` y `RESOLVER`: la versión de la casilla del
    /// nodo cuando se leyó, o 0 si lo leído no se puede guardar (ver `versiones`).
    pub detalle: u64,
    pub a: u64,
    pub b: u64,
}

/// Bytes de [`Respuesta`].
pub const BYTES_RESPUESTA: usize = 40;

impl Respuesta {
    pub fn escribir(&self, e: &mut Escritor) {
        e.i32(self.estado);
        e.u32(self.error);
        e.u32(self.cantidad);
        e.u32(self._relleno);
        e.u64(self.detalle);
        e.u64(self.a);
        e.u64(self.b);
    }

    pub fn leer(l: &mut Lector<'_>) -> Result<Respuesta, Error> {
        Ok(Respuesta {
            estado: l.i32()?,
            error: l.u32()?,
            cantidad: l.u32()?,
            _relleno: l.u32()?,
            detalle: l.u64()?,
            a: l.u64()?,
            b: l.u64()?,
        })
    }
}

/// Códigos de `Respuesta::error`.
pub mod codigo_error {
    pub const NINGUNO: u32 = 0;
    pub const NO_EXISTE: u32 = 1;
    pub const YA_EXISTE: u32 = 2;
    pub const NO_ES_DIRECTORIO: u32 = 3;
    pub const ES_DIRECTORIO: u32 = 4;
    pub const DIRECTORIO_NO_VACIO: u32 = 5;
    pub const SIN_PERMISO: u32 = 6;
    pub const SOLO_LECTURA: u32 = 7;
    pub const SIN_ESPACIO: u32 = 8;
    pub const SIN_NODOS: u32 = 9;
    pub const NOMBRE_LARGO: u32 = 10;
    pub const NOMBRE_INVALIDO: u32 = 11;
    pub const DEMASIADOS_ENLACES: u32 = 12;
    pub const ARCHIVO_GRANDE: u32 = 13;
    pub const OCUPADO: u32 = 14;
    pub const CRUCE_DE_VOLUMENES: u32 = 15;
    pub const NO_SOPORTADO: u32 = 16;
    pub const NODO_INVALIDO: u32 = 17;
    pub const ARGUMENTO_INVALIDO: u32 = 18;
    pub const ENLACE_LARGO: u32 = 19;
    pub const DEMASIADOS_SIMBOLICOS: u32 = 20;
    pub const SIN_MEMORIA: u32 = 21;
    pub const CORRUPTO: u32 = 22;
    /// `ErrorBloques::FueraDeRango` (`detalle` = bloque).
    pub const BLOQUES_FUERA_DE_RANGO: u32 = 23;
    /// `ErrorBloques::LargoInvalido` (`detalle` = largo).
    pub const BLOQUES_LARGO: u32 = 24;
    pub const BLOQUES_SOLO_LECTURA: u32 = 25;
    /// `ErrorBloques::Aparato` (`detalle` = código del aparato).
    pub const BLOQUES_APARATO: u32 = 26;
    /// `ErrorArchivos::Revocada`.
    pub const REVOCADA: u32 = 27;
    /// `ErrorArchivos::CuotaExcedida` (`detalle` = el grupo de cuota).
    pub const CUOTA_EXCEDIDA: u32 = 28;
    /// `ErrorArchivos::NoPermitido`.
    pub const NO_PERMITIDO: u32 = 29;
}

/// El código y el detalle con que viaja un error de archivos.
pub fn codificar_error(e: &ErrorArchivos) -> (u32, u64) {
    use codigo_error as c;
    match e {
        ErrorArchivos::NoExiste => (c::NO_EXISTE, 0),
        ErrorArchivos::YaExiste => (c::YA_EXISTE, 0),
        ErrorArchivos::NoEsDirectorio => (c::NO_ES_DIRECTORIO, 0),
        ErrorArchivos::EsDirectorio => (c::ES_DIRECTORIO, 0),
        ErrorArchivos::DirectorioNoVacio => (c::DIRECTORIO_NO_VACIO, 0),
        ErrorArchivos::SinPermiso => (c::SIN_PERMISO, 0),
        ErrorArchivos::NoPermitido => (c::NO_PERMITIDO, 0),
        ErrorArchivos::SoloLectura => (c::SOLO_LECTURA, 0),
        ErrorArchivos::SinEspacio => (c::SIN_ESPACIO, 0),
        ErrorArchivos::SinNodos => (c::SIN_NODOS, 0),
        ErrorArchivos::NombreLargo => (c::NOMBRE_LARGO, 0),
        ErrorArchivos::NombreInvalido => (c::NOMBRE_INVALIDO, 0),
        ErrorArchivos::DemasiadosEnlaces => (c::DEMASIADOS_ENLACES, 0),
        ErrorArchivos::ArchivoGrande => (c::ARCHIVO_GRANDE, 0),
        ErrorArchivos::Ocupado => (c::OCUPADO, 0),
        ErrorArchivos::CruceDeVolumenes => (c::CRUCE_DE_VOLUMENES, 0),
        ErrorArchivos::NoSoportado => (c::NO_SOPORTADO, 0),
        ErrorArchivos::NodoInvalido => (c::NODO_INVALIDO, 0),
        ErrorArchivos::ArgumentoInvalido => (c::ARGUMENTO_INVALIDO, 0),
        ErrorArchivos::EnlaceLargo => (c::ENLACE_LARGO, 0),
        ErrorArchivos::DemasiadosSimbolicos => (c::DEMASIADOS_SIMBOLICOS, 0),
        ErrorArchivos::SinMemoria => (c::SIN_MEMORIA, 0),
        ErrorArchivos::Corrupto { numero, .. } => (c::CORRUPTO, *numero),
        ErrorArchivos::Bloques(ErrorBloques::FueraDeRango { bloque, .. }) => (c::BLOQUES_FUERA_DE_RANGO, *bloque),
        ErrorArchivos::Bloques(ErrorBloques::LargoInvalido { largo, .. }) => (c::BLOQUES_LARGO, *largo as u64),
        ErrorArchivos::Bloques(ErrorBloques::SoloLectura) => (c::BLOQUES_SOLO_LECTURA, 0),
        ErrorArchivos::Bloques(ErrorBloques::Aparato(codigo)) => (c::BLOQUES_APARATO, *codigo),
        // No sale del servicio: la petición se repite.
        ErrorArchivos::Bloques(ErrorBloques::Pendiente) => (c::BLOQUES_APARATO, biblioteca::Error::DebeEsperar as u64),
        ErrorArchivos::Revocada => (c::REVOCADA, 0),
        ErrorArchivos::CuotaExcedida { grupo } => (c::CUOTA_EXCEDIDA, *grupo),
    }
}

/// Reconstruye un error de archivos desde su código. Lo que no viaja entero
/// (el texto de `Corrupto`, los demás números de `ErrorBloques`) vive en el
/// texto de la respuesta; aquí queda una forma fiel al tipo de error.
pub fn decodificar_error(codigo: u32, detalle: u64) -> Option<ErrorArchivos> {
    use codigo_error as c;
    Some(match codigo {
        c::NO_EXISTE => ErrorArchivos::NoExiste,
        c::YA_EXISTE => ErrorArchivos::YaExiste,
        c::NO_ES_DIRECTORIO => ErrorArchivos::NoEsDirectorio,
        c::ES_DIRECTORIO => ErrorArchivos::EsDirectorio,
        c::DIRECTORIO_NO_VACIO => ErrorArchivos::DirectorioNoVacio,
        c::SIN_PERMISO => ErrorArchivos::SinPermiso,
        c::NO_PERMITIDO => ErrorArchivos::NoPermitido,
        c::SOLO_LECTURA => ErrorArchivos::SoloLectura,
        c::SIN_ESPACIO => ErrorArchivos::SinEspacio,
        c::SIN_NODOS => ErrorArchivos::SinNodos,
        c::NOMBRE_LARGO => ErrorArchivos::NombreLargo,
        c::NOMBRE_INVALIDO => ErrorArchivos::NombreInvalido,
        c::DEMASIADOS_ENLACES => ErrorArchivos::DemasiadosEnlaces,
        c::ARCHIVO_GRANDE => ErrorArchivos::ArchivoGrande,
        c::OCUPADO => ErrorArchivos::Ocupado,
        c::CRUCE_DE_VOLUMENES => ErrorArchivos::CruceDeVolumenes,
        c::NO_SOPORTADO => ErrorArchivos::NoSoportado,
        c::NODO_INVALIDO => ErrorArchivos::NodoInvalido,
        c::ARGUMENTO_INVALIDO => ErrorArchivos::ArgumentoInvalido,
        c::ENLACE_LARGO => ErrorArchivos::EnlaceLargo,
        c::DEMASIADOS_SIMBOLICOS => ErrorArchivos::DemasiadosSimbolicos,
        c::SIN_MEMORIA => ErrorArchivos::SinMemoria,
        c::CORRUPTO => ErrorArchivos::Corrupto { texto: "volumen dañado (el texto del servicio dice qué)", numero: detalle },
        c::BLOQUES_FUERA_DE_RANGO => {
            ErrorArchivos::Bloques(ErrorBloques::FueraDeRango { bloque: detalle, pedidos: 0, total: 0 })
        }
        c::BLOQUES_LARGO => {
            ErrorArchivos::Bloques(ErrorBloques::LargoInvalido { largo: detalle as usize, tamano_bloque: 0 })
        }
        c::BLOQUES_SOLO_LECTURA => ErrorArchivos::Bloques(ErrorBloques::SoloLectura),
        c::BLOQUES_APARATO => ErrorArchivos::Bloques(ErrorBloques::Aparato(detalle)),
        c::REVOCADA => ErrorArchivos::Revocada,
        c::CUOTA_EXCEDIDA => ErrorArchivos::CuotaExcedida { grupo: detalle },
        _ => return None,
    })
}

/// Un error visto desde el cliente.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ErrorServicio {
    /// El servicio contestó con un error de archivos; `texto` es el mensaje
    /// completo que escribió el servicio (con los detalles de un volumen
    /// dañado, el bloque que falló, etc.).
    Archivos { error: ErrorArchivos, texto: String },
    /// Falló la comunicación, o el servicio rechazó la petición misma.
    Sistema(Error),
}

impl ErrorServicio {
    /// El error de archivos, si lo es.
    pub fn archivos(&self) -> Option<ErrorArchivos> {
        match self {
            ErrorServicio::Archivos { error, .. } => Some(*error),
            ErrorServicio::Sistema(_) => None,
        }
    }

    /// Si es exactamente ese error de archivos.
    pub fn es(&self, esperado: ErrorArchivos) -> bool {
        self.archivos() == Some(esperado)
    }
}

impl From<Error> for ErrorServicio {
    fn from(e: Error) -> ErrorServicio {
        ErrorServicio::Sistema(e)
    }
}

impl core::fmt::Display for ErrorServicio {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            ErrorServicio::Archivos { error, texto } => {
                if texto.is_empty() {
                    write!(f, "{}", error)
                } else {
                    write!(f, "{}", texto)
                }
            }
            ErrorServicio::Sistema(e) => write!(f, "{} ({:?})", e.nombre(), e),
        }
    }
}

// ---------------------------------------------------------------------------
// Tipos que viajan
// ---------------------------------------------------------------------------

pub fn tipo_a_u8(t: TipoNodo) -> u8 {
    match t {
        TipoNodo::Archivo => 1,
        TipoNodo::Directorio => 2,
        TipoNodo::EnlaceSimbolico => 3,
        TipoNodo::AparatoBloques => 4,
        TipoNodo::AparatoCaracteres => 5,
        TipoNodo::Tuberia => 6,
        TipoNodo::Enchufe => 7,
    }
}

pub fn tipo_desde_u8(b: u8) -> Result<TipoNodo, Error> {
    Ok(match b {
        1 => TipoNodo::Archivo,
        2 => TipoNodo::Directorio,
        3 => TipoNodo::EnlaceSimbolico,
        4 => TipoNodo::AparatoBloques,
        5 => TipoNodo::AparatoCaracteres,
        6 => TipoNodo::Tuberia,
        7 => TipoNodo::Enchufe,
        _ => return Err(Error::FormatoInvalido),
    })
}

fn escribir_tiempo(e: &mut Escritor, t: Tiempo) {
    e.i64(t.segundos);
    e.u32(t.nanosegundos);
}

fn leer_tiempo(l: &mut Lector<'_>) -> Result<Tiempo, Error> {
    let segundos = l.i64()?;
    let nanosegundos = l.u32()?;
    let t = Tiempo { segundos, nanosegundos };
    if !t.es_valido() {
        return Err(Error::FormatoInvalido);
    }
    Ok(t)
}

pub fn escribir_atributos(e: &mut Escritor, a: &Atributos) {
    e.u64(a.nodo);
    e.u8(tipo_a_u8(a.tipo));
    e.u16(a.permisos.bits());
    e.u32(a.dueno);
    e.u32(a.grupo);
    e.u64(a.tamano);
    e.u32(a.enlaces);
    e.u64(a.bloques);
    match a.aparato {
        Some(ap) => {
            e.u8(1);
            e.u32(ap.mayor);
            e.u32(ap.menor);
        }
        None => {
            e.u8(0);
            e.u32(0);
            e.u32(0);
        }
    }
    escribir_tiempo(e, a.acceso);
    escribir_tiempo(e, a.modificacion);
    escribir_tiempo(e, a.cambio);
    escribir_tiempo(e, a.creacion);
}

pub fn leer_atributos(l: &mut Lector<'_>) -> Result<Atributos, Error> {
    let nodo = l.u64()?;
    let tipo = tipo_desde_u8(l.u8()?)?;
    let permisos = Permisos::desde_bits(l.u16()?);
    let dueno = l.u32()?;
    let grupo = l.u32()?;
    let tamano = l.u64()?;
    let enlaces = l.u32()?;
    let bloques = l.u64()?;
    let hay_aparato = l.u8()?;
    let mayor = l.u32()?;
    let menor = l.u32()?;
    let aparato = if hay_aparato != 0 { Some(Aparato { mayor, menor }) } else { None };
    Ok(Atributos {
        nodo,
        tipo,
        permisos,
        dueno,
        grupo,
        tamano,
        enlaces,
        bloques,
        aparato,
        acceso: leer_tiempo(l)?,
        modificacion: leer_tiempo(l)?,
        cambio: leer_tiempo(l)?,
        creacion: leer_tiempo(l)?,
    })
}

fn escribir_opcion_u32(e: &mut Escritor, v: Option<u32>) {
    e.booleano(v.is_some());
    e.u32(v.unwrap_or(0));
}

fn leer_opcion_u32(l: &mut Lector<'_>) -> Result<Option<u32>, Error> {
    let hay = l.booleano()?;
    let v = l.u32()?;
    Ok(if hay { Some(v) } else { None })
}

fn escribir_opcion_tiempo(e: &mut Escritor, v: Option<Tiempo>) {
    e.booleano(v.is_some());
    escribir_tiempo(e, v.unwrap_or_default());
}

fn leer_opcion_tiempo(l: &mut Lector<'_>) -> Result<Option<Tiempo>, Error> {
    let hay = l.booleano()?;
    let v = leer_tiempo(l)?;
    Ok(if hay { Some(v) } else { None })
}

pub fn escribir_cambios(e: &mut Escritor, c: &Cambios) {
    e.booleano(c.permisos.is_some());
    e.u16(c.permisos.map(|p| p.bits()).unwrap_or(0));
    escribir_opcion_u32(e, c.dueno);
    escribir_opcion_u32(e, c.grupo);
    e.booleano(c.tamano.is_some());
    e.u64(c.tamano.unwrap_or(0));
    escribir_opcion_tiempo(e, c.acceso);
    escribir_opcion_tiempo(e, c.modificacion);
    escribir_opcion_tiempo(e, c.cambio);
    escribir_opcion_tiempo(e, c.creacion);
}

pub fn leer_cambios(l: &mut Lector<'_>) -> Result<Cambios, Error> {
    let hay_permisos = l.booleano()?;
    let permisos = Permisos::desde_bits(l.u16()?);
    let dueno = leer_opcion_u32(l)?;
    let grupo = leer_opcion_u32(l)?;
    let hay_tamano = l.booleano()?;
    let tamano = l.u64()?;
    Ok(Cambios {
        permisos: if hay_permisos { Some(permisos) } else { None },
        dueno,
        grupo,
        tamano: if hay_tamano { Some(tamano) } else { None },
        acceso: leer_opcion_tiempo(l)?,
        modificacion: leer_opcion_tiempo(l)?,
        cambio: leer_opcion_tiempo(l)?,
        creacion: leer_opcion_tiempo(l)?,
    })
}

pub fn escribir_credencial(e: &mut Escritor, c: &Credencial) {
    e.u32(c.usuario);
    e.u32(c.grupo);
    e.booleano(c.todos_los_permisos);
    let grupos = c.grupos_adicionales();
    e.u32(grupos.len() as u32);
    for g in grupos {
        e.u32(*g);
    }
}

pub fn leer_credencial(l: &mut Lector<'_>) -> Result<Credencial, Error> {
    let usuario = l.u32()?;
    let grupo = l.u32()?;
    let todos = l.booleano()?;
    let n = l.u32()? as usize;
    if n > MAX_GRUPOS {
        return Err(Error::FormatoInvalido);
    }
    let mut c = if todos { Credencial::dueno_de_la_maquina(usuario, grupo) } else { Credencial::nueva(usuario, grupo) };
    for _ in 0..n {
        let g = l.u32()?;
        c.agregar_grupo(g);
    }
    Ok(c)
}

pub fn escribir_info_volumen(e: &mut Escritor, v: &InfoVolumen) {
    e.texto(v.formato);
    e.u32(v.tamano_bloque);
    e.u64(v.bloques_totales);
    e.u64(v.bloques_libres);
    e.u64(v.bloques_disponibles);
    e.u64(v.nodos_totales);
    e.u64(v.nodos_libres);
    e.u32(v.nombre_maximo);
    e.u64(v.tamano_maximo_archivo);
    e.booleano(v.solo_lectura);
    match v.identificador {
        Some(id) => {
            e.u8(1);
            e.crudo(&id);
        }
        None => {
            e.u8(0);
            e.crudo(&[0u8; 16]);
        }
    }
    match &v.etiqueta {
        Some(et) => {
            e.u8(1);
            e.trozo(et.como_bytes());
        }
        None => {
            e.u8(0);
            e.trozo(&[]);
        }
    }
}

/// La información de un volumen vista desde el cliente (el nombre del formato
/// es un texto propio, no un `&'static str`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InfoVolumenCliente {
    pub formato: String,
    pub tamano_bloque: u32,
    pub bloques_totales: u64,
    pub bloques_libres: u64,
    pub bloques_disponibles: u64,
    pub nodos_totales: u64,
    pub nodos_libres: u64,
    pub nombre_maximo: u32,
    pub tamano_maximo_archivo: u64,
    pub solo_lectura: bool,
    pub identificador: Option<[u8; 16]>,
    pub etiqueta: Option<Etiqueta>,
}

pub fn leer_info_volumen(l: &mut Lector<'_>) -> Result<InfoVolumenCliente, Error> {
    let formato = l.cadena()?;
    let tamano_bloque = l.u32()?;
    let bloques_totales = l.u64()?;
    let bloques_libres = l.u64()?;
    let bloques_disponibles = l.u64()?;
    let nodos_totales = l.u64()?;
    let nodos_libres = l.u64()?;
    let nombre_maximo = l.u32()?;
    let tamano_maximo_archivo = l.u64()?;
    let solo_lectura = l.booleano()?;
    let hay_id = l.u8()?;
    let id: [u8; 16] = l.tomar(16)?.try_into().map_err(|_| Error::FormatoInvalido)?;
    let hay_etiqueta = l.u8()?;
    let et = l.trozo()?;
    Ok(InfoVolumenCliente {
        formato,
        tamano_bloque,
        bloques_totales,
        bloques_libres,
        bloques_disponibles,
        nodos_totales,
        nodos_libres,
        nombre_maximo,
        tamano_maximo_archivo,
        solo_lectura,
        identificador: if hay_id != 0 { Some(id) } else { None },
        etiqueta: if hay_etiqueta != 0 { Some(Etiqueta::nueva(et)) } else { None },
    })
}

/// Una entrada de directorio vista desde el cliente.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EntradaDir {
    pub nodo: u64,
    pub tipo: TipoNodo,
    pub nombre: Vec<u8>,
}

impl EntradaDir {
    pub fn nombre_texto(&self) -> String {
        String::from_utf8_lossy(&self.nombre).into_owned()
    }
}

/// Un montaje del espacio de nombres de una conexión.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InfoMontaje {
    pub id: u32,
    /// Montaje en cuyo directorio está montado este (0 si es la raíz).
    pub padre: u32,
    pub volumen: u32,
    /// `bandera_montaje::*`.
    pub banderas: u32,
    /// Archivos abiertos por este montaje.
    pub abiertos: u32,
    /// Montajes de la raíz de otros montajes que cuelgan de este.
    pub hijos: u32,
    pub formato: String,
    /// El punto de montaje tal como se pidió.
    pub punto: String,
    /// De dónde viene (descripción del origen).
    pub origen: String,
    /// El tramo de disco que ocupa, si está en uno.
    pub disco: Option<crate::discos::Tramo>,
}

pub fn escribir_info_montaje(e: &mut Escritor, m: &InfoMontaje) {
    e.u32(m.id);
    e.u32(m.padre);
    e.u32(m.volumen);
    e.u32(m.banderas);
    e.u32(m.abiertos);
    e.u32(m.hijos);
    e.texto(&m.formato);
    e.texto(&m.punto);
    e.texto(&m.origen);
    let (clase, numero) = m.disco.map_or((0, 0), |t| t.origen.numeros());
    e.u32(clase);
    e.u32(numero);
    e.u64(m.disco.map_or(0, |t| t.primero));
    e.u64(m.disco.map_or(0, |t| t.cantidad));
}

fn leer_tramo(l: &mut Lector<'_>) -> Result<Option<crate::discos::Tramo>, Error> {
    let (clase, numero, primero, cantidad) = (l.u32()?, l.u32()?, l.u64()?, l.u64()?);
    Ok(crate::discos::Origen::de_numeros(clase, numero).map(|origen| crate::discos::Tramo { origen, primero, cantidad }))
}

pub fn leer_info_montaje(l: &mut Lector<'_>) -> Result<InfoMontaje, Error> {
    Ok(InfoMontaje {
        id: l.u32()?,
        padre: l.u32()?,
        volumen: l.u32()?,
        banderas: l.u32()?,
        abiertos: l.u32()?,
        hijos: l.u32()?,
        formato: l.cadena()?,
        punto: l.cadena()?,
        origen: l.cadena()?,
        disco: leer_tramo(l)?,
    })
}

/// Lo que dice el servicio de un montaje que acaba de hacer (el cuerpo de la
/// respuesta de `MONTAR`; vacío para los montajes temporales y enlazados, que
/// no tienen nada que explicar). El número de montaje viaja en `a`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ResultadoMontaje {
    /// El montaje quedó de solo lectura (por la opción, por el formato o por
    /// el aparato).
    pub solo_lectura: bool,
    /// Por qué quedó de solo lectura aunque se pidió con escritura; vacío si
    /// no hay nada que explicar. Completo, tal como lo dio el formato (D-035).
    pub motivo_solo_lectura: String,
    /// Lo que el formato hizo al montar: un diario reproducido, huérfanos
    /// recogidos, reemplazos a medias terminados…
    pub avisos: Vec<String>,
}

pub fn escribir_resultado_montaje(e: &mut Escritor, r: &ResultadoMontaje) {
    e.booleano(r.solo_lectura);
    e.texto(&r.motivo_solo_lectura);
    e.u32(r.avisos.len() as u32);
    for a in &r.avisos {
        e.texto(a);
    }
}

/// Lee el resultado de un montaje; un cuerpo vacío es «nada que explicar».
pub fn leer_resultado_montaje(l: &mut Lector<'_>) -> Result<ResultadoMontaje, Error> {
    if l.quedan() == 0 {
        return Ok(ResultadoMontaje::default());
    }
    let solo_lectura = l.booleano()?;
    let motivo_solo_lectura = l.cadena()?;
    let n = l.u32()?;
    let mut avisos = Vec::new();
    for _ in 0..n {
        avisos.push(l.cadena()?);
    }
    Ok(ResultadoMontaje { solo_lectura, motivo_solo_lectura, avisos })
}

/// Contadores del servicio (`ESTADISTICAS`). Los de caché de páginas y de
/// bloques suman todos los volúmenes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Estadisticas {
    // Caché de páginas.
    pub paginas_aciertos: u64,
    pub paginas_fallos: u64,
    pub paginas_anticipadas: u64,
    pub paginas_en_cache: u64,
    pub paginas_sucias: u64,
    pub paginas_desalojadas: u64,
    pub paginas_liberadas_por_presion: u64,
    pub formato_lecturas: u64,
    pub formato_escrituras: u64,
    pub formato_bytes_leidos: u64,
    pub formato_bytes_escritos: u64,
    // Caché de bloques.
    pub bloques_aciertos: u64,
    pub bloques_fallos: u64,
    pub bloques_en_cache: u64,
    pub bloques_sucios: u64,
    pub bloques_desalojados: u64,
    /// Bloques que de verdad se leyeron del aparato.
    pub aparato_bloques_leidos: u64,
    /// Bloques que de verdad se escribieron en el aparato.
    pub aparato_bloques_escritos: u64,
    pub aparato_vaciados: u64,
    // Servicio.
    pub peticiones: u64,
    pub vaciados_por_plazo: u64,
    pub vaciados_por_exceso: u64,
    pub vaciados_pedidos: u64,
    pub suspensiones: u64,
    pub reanudaciones: u64,
    pub presiones: u64,
    pub mapeos: u64,
    pub conexiones: u64,
    pub volumenes: u64,
    pub montajes: u64,
    pub espacios: u64,
    pub fallos_de_vaciado: u64,
    /// Conexiones revocadas con `REVOCAR` (cada conexión cuenta una vez).
    pub conexiones_revocadas: u64,
    /// Peticiones que llegaron por una conexión ya revocada y se rechazaron.
    pub rechazadas_por_revocada: u64,
}

macro_rules! campos_estadisticas {
    ($m:ident) => {
        $m!(
            paginas_aciertos,
            paginas_fallos,
            paginas_anticipadas,
            paginas_en_cache,
            paginas_sucias,
            paginas_desalojadas,
            paginas_liberadas_por_presion,
            formato_lecturas,
            formato_escrituras,
            formato_bytes_leidos,
            formato_bytes_escritos,
            bloques_aciertos,
            bloques_fallos,
            bloques_en_cache,
            bloques_sucios,
            bloques_desalojados,
            aparato_bloques_leidos,
            aparato_bloques_escritos,
            aparato_vaciados,
            peticiones,
            vaciados_por_plazo,
            vaciados_por_exceso,
            vaciados_pedidos,
            suspensiones,
            reanudaciones,
            presiones,
            mapeos,
            conexiones,
            volumenes,
            montajes,
            espacios,
            fallos_de_vaciado,
            conexiones_revocadas,
            rechazadas_por_revocada
        )
    };
}

impl Estadisticas {
    pub fn escribir(&self, e: &mut Escritor) {
        macro_rules! poner {
            ($($c:ident),*) => {{
                let n = [$(stringify!($c)),*].len() as u32;
                e.u32(n);
                $( e.u64(self.$c); )*
            }};
        }
        campos_estadisticas!(poner);
    }

    pub fn leer(l: &mut Lector<'_>) -> Result<Estadisticas, Error> {
        let n = l.u32()? as usize;
        let mut valores: Vec<u64> = Vec::with_capacity(n.min(256));
        for _ in 0..n.min(256) {
            valores.push(l.u64()?);
        }
        let mut s = Estadisticas::default();
        let mut i = 0usize;
        macro_rules! sacar {
            ($($c:ident),*) => {{
                $( s.$c = valores.get(i).copied().unwrap_or(0); i += 1; )*
            }};
        }
        campos_estadisticas!(sacar);
        let _ = i;
        Ok(s)
    }
}

/// Configuración del servicio (`CONFIGURAR`). Un campo en 0 no cambia.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Configuracion {
    /// Plazo de la escritura diferida: lo sucio más viejo que esto se lleva
    /// al medio, en milisegundos.
    pub plazo_ms: u64,
    /// Páginas sucias, en total, a partir de las cuales se lleva lo más viejo
    /// al medio sin esperar el plazo.
    pub maximo_sucio_paginas: u64,
    /// Páginas como mucho en la caché de páginas (de 4096 bytes).
    pub maximo_paginas: u64,
    /// Bytes como mucho en la caché de bloques de cada volumen.
    pub maximo_bloques_bytes: u64,
    /// Páginas como mucho de lectura anticipada.
    pub anticipacion_maxima: u64,
    /// Archivos abiertos como mucho por conexión.
    pub maximo_abiertos: u64,
}

impl Configuracion {
    pub fn escribir(&self, e: &mut Escritor) {
        e.u64(self.plazo_ms);
        e.u64(self.maximo_sucio_paginas);
        e.u64(self.maximo_paginas);
        e.u64(self.maximo_bloques_bytes);
        e.u64(self.anticipacion_maxima);
        e.u64(self.maximo_abiertos);
    }

    pub fn leer(l: &mut Lector<'_>) -> Result<Configuracion, Error> {
        Ok(Configuracion {
            plazo_ms: l.u64()?,
            maximo_sucio_paginas: l.u64()?,
            maximo_paginas: l.u64()?,
            maximo_bloques_bytes: l.u64()?,
            anticipacion_maxima: l.u64()?,
            maximo_abiertos: l.u64()?,
        })
    }
}
