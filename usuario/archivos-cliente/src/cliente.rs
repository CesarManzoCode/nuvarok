//! El cliente del servicio `archivos`: una conexión (un canal) con su
//! credencial y su espacio de nombres, y los archivos abiertos por ella.
//!
//! ```ignore
//! let cliente = Cliente::nuevo(canal);
//! let a = cliente.crear("/tmp/nota.txt", 0o644)?;
//! a.escribir(b"hola")?;
//! a.vaciar()?;
//! let texto = cliente.leer_todo("/tmp/nota.txt")?;
//! ```
//!
//! Los errores son [`ErrorServicio`]: del servicio, con el texto completo que
//! escribió (D-035), o del sistema (el canal falló, el servicio rechazó la
//! petición).

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca::canal::{Adjunto, ManijaRecibida};
use biblioteca::energia::InformeEnergia;
use biblioteca::interfaz::MAX_BYTES_MENSAJE;
use biblioteca::tiempo::{Duracion, plazo_en};
use biblioteca::{Canal, Error, Manija, Memoria};
use comun::archivos::{CambioTramo, Acceso, Atributos, Cambios, Credencial, ErrorArchivos, Etiqueta, Permisos, Tiempo, TipoNodo};

use crate::codec::{Escritor, Lector};
use crate::versiones::{self, Version, Versiones};
use crate::protocolo::{
    Configuracion, EntradaDir, ErrorServicio, Estadisticas, InfoMontaje, InfoVolumenCliente, MAX_BYTES_DIRECTORIO,
    MAX_DATOS, POSICION_ACTUAL, POSICION_FIN, Peticion, Respuesta, ResultadoMontaje, abrir, cambiar, candado, conexion,
    decodificar_error, desmontar, desde, tipo_a_u8,
    escribir_cambios, escribir_credencial, leer_atributos, leer_credencial, leer_info_montaje, leer_info_volumen,
    leer_resultado_montaje, mapear, montar, operacion, origen, resolver, tipo_desde_u8, vaciar,
};

/// Sitio para una respuesta sin contenido: atributos, el destino de un enlace
/// y el texto de un error con su ruta.
const CAPACIDAD_CORTA: usize = 8 * 1024;

/// Plazo predeterminado de cada petición: el que haga falta. Que el medio sea
/// lento no es un fallo (E-276); si el servicio muere, el canal lo dice
/// (`ParCerrado`), y si el aparato no contesta, vence el plazo de su manejador.
pub const PLAZO_PREDETERMINADO: Duracion = Duracion::MAXIMA;

type R<T> = Result<T, ErrorServicio>;

/// Lo que devuelve el servicio a una petición.
struct Resultado {
    respuesta: Respuesta,
    cuerpo: Vec<u8>,
    manijas: Vec<ManijaRecibida>,
}

/// Opciones de un montaje de imagen o temporal.
#[derive(Clone, Copy, Debug, Default)]
pub struct OpcionesMontar {
    pub solo_lectura: bool,
    /// No actualizar el tiempo de acceso al leer.
    pub sin_acceso: bool,
    /// Tamaño de bloque del aparato (0 = 512).
    pub tamano_bloque: u32,
    /// Dueño y grupo que muestran los formatos que no los guardan.
    pub dueno: u32,
    pub grupo: u32,
    /// Permisos que muestran los formatos que no los guardan (0 = 0o644 y
    /// 0o755). En un montaje temporal, `permisos_directorios` son los de la
    /// raíz.
    pub permisos_archivos: u16,
    pub permisos_directorios: u16,
    /// `montar_disco` de un disco óptico: el primer bloque de su última sesión.
    pub sesion: u32,
}

impl OpcionesMontar {
    pub fn solo_lectura() -> OpcionesMontar {
        OpcionesMontar { solo_lectura: true, ..OpcionesMontar::default() }
    }
}

/// Una conexión con el servicio.
pub struct Cliente {
    canal: Canal,
    plazo: Duracion,
    /// La clave que el servicio dio a esta conexión al crearla con
    /// `crear_conexion` (0 si no la creó este cliente): es lo que pide
    /// `revocar`.
    clave: u64,
}

/// Lo que dice `Cliente::resolver`.
#[derive(Clone, Debug)]
pub struct Resuelto {
    /// `resolver::{LLEGO, ENLACE, FALTA, CREADO, MOVIDO}`.
    pub codigo: u32,
    /// Componentes recorridos (con el del enlace).
    pub recorridos: u64,
    /// El volumen del nodo.
    pub volumen: u64,
    /// Del nodo, del enlace o del directorio donde falta.
    pub atributos: Atributos,
    /// El archivo abierto (0 si no se abrió).
    pub manija: u32,
    /// El destino, si es un enlace.
    pub destino: Vec<u8>,
    /// Mientras el nodo siga en ella, los atributos valen. `None` si no se pueden guardar.
    pub version: Option<Version>,
}

/// Dónde debe seguir un directorio abierto (`Cliente::resolver_si`).
pub struct Sitio<'a> {
    pub abierto: u32,
    pub base: u32,
    /// Vacía = la propia base.
    pub ruta: &'a [u8],
}

/// Un montaje hecho, con lo que el servicio dice de él (`montar_memoria_explicado`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MontajeExplicado {
    /// El número de montaje.
    pub id: u32,
    /// Si quedó de solo lectura, por qué (si se pidió con escritura) y lo que
    /// el formato hizo al montar.
    pub resultado: ResultadoMontaje,
}

/// Un mapeo de un archivo en memoria.
pub struct ArchivoMapeado {
    /// El objeto de memoria: se mapea con `biblioteca::memoria::mapear`.
    pub memoria: Memoria,
    /// Bytes que cubre.
    pub tamano: u64,
    /// La clave del mapeo, para `Archivo::desmapear`.
    pub clave: u64,
}

impl Cliente {
    /// Una conexión sobre un canal con el servicio.
    pub fn nuevo(canal: Canal) -> Cliente {
        Cliente { canal, plazo: PLAZO_PREDETERMINADO, clave: 0 }
    }

    /// Cambia cuánto espera cada petición.
    pub fn con_plazo(mut self, plazo: Duracion) -> Cliente {
        self.plazo = plazo;
        self
    }

    pub fn canal(&self) -> &Canal {
        &self.canal
    }

    pub fn en_canal(self) -> Canal {
        self.canal
    }

    fn pedir(&self, p: Peticion, cuerpo: &[u8], adjuntas: &[Adjunto<'_>]) -> R<Resultado> {
        let mut e = Escritor::con_capacidad(crate::protocolo::BYTES_PETICION + cuerpo.len());
        p.escribir(&mut e);
        e.crudo(cuerpo);
        let bytes = e.en_bytes();
        // El sitio de la respuesta se pide según la operación: reservar siempre
        // el máximo cuesta memoria nueva en cada petición.
        let capacidad = match p.operacion {
            operacion::LEER => (p.b as usize).saturating_add(CAPACIDAD_CORTA).min(MAX_BYTES_MENSAJE),
            operacion::LEER_DIRECTORIO
            | operacion::LEER_EXTENDIDO
            | operacion::LISTAR_EXTENDIDOS
            | operacion::MONTAR
            | operacion::MONTAJES
            | operacion::ESTADISTICAS
            | operacion::ENERGIA => MAX_BYTES_MENSAJE,
            _ => CAPACIDAD_CORTA,
        };
        let mensaje = self.canal.llamar_con_capacidad(&bytes, adjuntas, capacidad, 4, plazo_en(self.plazo))?;
        let mut l = Lector::nuevo(&mensaje.datos);
        let respuesta = Respuesta::leer(&mut l)?;
        let cuerpo = l.resto().to_vec();
        if respuesta.estado != 0 {
            let texto = Lector::nuevo(&cuerpo).cadena().unwrap_or_default();
            let e = Error::desde_codigo(-(i64::from(respuesta.estado))).unwrap_or(Error::Interno);
            if !texto.is_empty() {
                biblioteca::eprintln!("archivos (cliente): {}", texto);
            }
            return Err(ErrorServicio::Sistema(e));
        }
        if respuesta.error != 0 {
            let texto = Lector::nuevo(&cuerpo).cadena().unwrap_or_default();
            let error = decodificar_error(respuesta.error, respuesta.detalle).ok_or(Error::FormatoInvalido)?;
            return Err(ErrorServicio::Archivos { error, texto });
        }
        Ok(Resultado { respuesta, cuerpo, manijas: mensaje.manijas })
    }

    fn simple(&self, operacion: u32, manija: u32, opciones: u32, permisos: u32, a: u64, cuerpo: &[u8]) -> R<Resultado> {
        self.pedir(Peticion { operacion, manija, opciones, permisos, a, b: 0, c: 0 }, cuerpo, &[])
    }

    fn con_ruta(ruta: &str) -> Vec<u8> {
        let mut e = Escritor::nuevo();
        e.trozo(ruta.as_bytes());
        e.en_bytes()
    }

    // ---- Abrir -----------------------------------------------------------

    /// Abre un archivo o directorio (`abrir::*`). `permisos` son los de un
    /// archivo que se crea.
    pub fn abrir(&self, ruta: &str, opciones: u32, permisos: u32) -> R<Archivo<'_>> {
        self.abrir_en_base(0, ruta, opciones, permisos)
    }

    fn abrir_en_base(&self, base: u32, ruta: &str, opciones: u32, permisos: u32) -> R<Archivo<'_>> {
        let r = self.simple(operacion::ABRIR, base, opciones, permisos, 0, &Cliente::con_ruta(ruta))?;
        let atributos = leer_atributos(&mut Lector::nuevo(&r.cuerpo))?;
        Ok(Archivo { cliente: self, id: r.respuesta.a as u32, atributos })
    }

    pub fn abrir_lectura(&self, ruta: &str) -> R<Archivo<'_>> {
        self.abrir(ruta, abrir::LEER, 0)
    }

    pub fn abrir_escritura(&self, ruta: &str) -> R<Archivo<'_>> {
        self.abrir(ruta, abrir::ESCRIBIR, 0)
    }

    /// Crea el archivo (o lo deja en 0 bytes si existe) para escribir.
    pub fn crear(&self, ruta: &str, permisos: u32) -> R<Archivo<'_>> {
        self.abrir(ruta, abrir::LEER | abrir::ESCRIBIR | abrir::CREAR | abrir::TRUNCAR, permisos)
    }

    /// Crea el archivo y falla si ya existe.
    pub fn crear_nuevo(&self, ruta: &str, permisos: u32) -> R<Archivo<'_>> {
        self.abrir(ruta, abrir::LEER | abrir::ESCRIBIR | abrir::CREAR | abrir::EXCLUSIVO, permisos)
    }

    /// Abre un directorio para leer sus entradas o usarlo como base.
    pub fn abrir_directorio(&self, ruta: &str) -> R<Archivo<'_>> {
        self.abrir(ruta, abrir::LEER | abrir::DIRECTORIO, 0)
    }

    /// Todo el contenido de un archivo.
    pub fn leer_todo(&self, ruta: &str) -> R<Vec<u8>> {
        self.abrir_lectura(ruta)?.leer_todo()
    }

    /// Escribe un archivo entero (lo crea o lo deja en 0 bytes antes).
    pub fn escribir_archivo(&self, ruta: &str, datos: &[u8], permisos: u32) -> R<()> {
        let a = self.crear(ruta, permisos)?;
        a.escribir(datos)?;
        Ok(())
    }

    /// Las entradas de un directorio (sin `.` y `..`).
    pub fn directorio(&self, ruta: &str) -> R<Vec<EntradaDir>> {
        let d = self.abrir_directorio(ruta)?;
        let todas = d.entradas()?;
        Ok(todas.into_iter().filter(|e| e.nombre != b"." && e.nombre != b"..").collect())
    }

    // ---- Atributos -------------------------------------------------------

    pub fn atributos(&self, ruta: &str) -> R<Atributos> {
        let r = self.simple(operacion::ATRIBUTOS_RUTA, 0, 0, 0, 0, &Cliente::con_ruta(ruta))?;
        Ok(leer_atributos(&mut Lector::nuevo(&r.cuerpo))?)
    }

    /// Como `atributos`, sin seguir un enlace simbólico en el último componente.
    pub fn atributos_sin_seguir(&self, ruta: &str) -> R<Atributos> {
        let r = self.simple(operacion::ATRIBUTOS_RUTA, 0, abrir::NO_SEGUIR, 0, 0, &Cliente::con_ruta(ruta))?;
        Ok(leer_atributos(&mut Lector::nuevo(&r.cuerpo))?)
    }

    /// Cambia atributos de una ruta; con `tiempos_ahora` los tiempos pedidos
    /// son «ahora» (como tocar un archivo).
    pub fn cambiar(&self, ruta: &str, cambios: &Cambios, tiempos_ahora: bool) -> R<Atributos> {
        let mut e = Escritor::nuevo();
        e.trozo(ruta.as_bytes());
        escribir_cambios(&mut e, cambios);
        let opciones = if tiempos_ahora { cambiar::TIEMPOS_AHORA } else { 0 };
        let r = self.simple(operacion::CAMBIAR_RUTA, 0, opciones, 0, 0, &e.en_bytes())?;
        Ok(leer_atributos(&mut Lector::nuevo(&r.cuerpo))?)
    }

    /// Si la credencial de esta conexión tiene ese acceso a la ruta.
    pub fn acceso(&self, ruta: &str, acceso: Acceso) -> R<bool> {
        let r = self.simple(operacion::ACCESO, 0, 0, u32::from(acceso.0), 0, &Cliente::con_ruta(ruta))?;
        Ok(r.respuesta.a != 0)
    }

    // ---- Para quien arma su propio árbol de nombres ----------------------
    //
    // Los nombres van en bytes (no todos son texto) y los archivos abiertos se
    // manejan por su número. `base` 0 es la raíz.

    fn cuerpo(partes: &[&[u8]]) -> Vec<u8> {
        let mut e = Escritor::con_capacidad(partes.iter().map(|p| p.len() + 4).sum());
        for p in partes {
            e.trozo(p);
        }
        e.en_bytes()
    }

    /// Recorre una ruta sin seguir enlaces y, si se pide, abre o crea lo que
    /// hay al final (ver `protocolo::operacion::RESOLVER`).
    pub fn resolver(&self, base: u32, ruta: &[u8], opciones: u32, permisos: u32) -> R<Resuelto> {
        self.resolver_si(&[], base, ruta, opciones, permisos)
    }

    /// Como `resolver`, si todos esos directorios abiertos siguen en su sitio;
    /// si no, `resolver::MOVIDO` y no hace nada.
    pub fn resolver_si(&self, sitios: &[Sitio<'_>], base: u32, ruta: &[u8], opciones: u32, permisos: u32) -> R<Resuelto> {
        let mut opciones = opciones;
        let mut cuerpo = Cliente::cuerpo(&[ruta]);
        if !sitios.is_empty() {
            opciones |= resolver::COMPROBAR;
            let mut e = Escritor::nuevo();
            e.u32(sitios.len() as u32);
            for s in sitios {
                e.u32(s.abierto);
                e.u32(s.base);
                e.trozo(s.ruta);
            }
            cuerpo.extend_from_slice(&e.en_bytes());
        }
        // Antes de preguntar: lo que cambie desde aquí ya la deja vieja.
        let general = versiones::puestas().map(|v| v.general());
        let r = self.simple(operacion::RESOLVER, base, opciones, permisos, 0, &cuerpo)?;
        let mut l = Lector::nuevo(&r.cuerpo);
        let atributos = leer_atributos(&mut l)?;
        let manija = l.u32()?;
        let destino = l.trozo()?.to_vec();
        Ok(Resuelto {
            codigo: r.respuesta.cantidad,
            recorridos: r.respuesta.a,
            volumen: r.respuesta.b,
            atributos,
            manija,
            destino,
            version: general.filter(|_| r.respuesta.detalle != 0).map(|general| Version { general, suya: r.respuesta.detalle }),
        })
    }

    /// La ruta de algo abierto desde un directorio que lo contiene, tal como
    /// está ahora (ver `protocolo::operacion::UBICAR`).
    pub fn ubicar(&self, abierto: u32, base: u32, ruta: &[u8]) -> R<Vec<u8>> {
        let r = self.simple(operacion::UBICAR, abierto, 0, 0, u64::from(base), &Cliente::cuerpo(&[ruta]))?;
        Ok(Lector::nuevo(&r.cuerpo).trozo()?.to_vec())
    }

    /// Cede lo abierto a quien reciba la manija que devuelve, una sola vez (ver
    /// `protocolo::operacion::CEDER`).
    pub fn ceder(&self, abierto: u32) -> R<Manija> {
        let mut r = self.simple(operacion::CEDER, abierto, 0, 0, 0, &[])?;
        Ok(r.manijas.pop().ok_or(Error::FormatoInvalido)?.manija)
    }

    /// Recibe lo que otra conexión cedió, como punto de partida; devuelve su
    /// número en esta, que lo cierra aparte (ver `protocolo::operacion::RECIBIR`).
    pub fn recibir(&self, cedido: &Manija) -> R<u32> {
        let p = Peticion { operacion: operacion::RECIBIR, ..Peticion::default() };
        Ok(self.pedir(p, &[], &[Adjunto::igual(cedido)])?.respuesta.a as u32)
    }

    /// Un archivo abierto que se tiene por su número: se usa sin cerrarlo al
    /// soltarlo. Quien lo tiene lo cierra con `cerrar`.
    /// Sus `atributos` van en blanco: se piden con `Archivo::atributos`.
    pub fn prestar(&self, manija: u32) -> core::mem::ManuallyDrop<Archivo<'_>> {
        let cero = Tiempo::ORIGEN;
        let atributos = Atributos {
            nodo: 0,
            tipo: TipoNodo::Archivo,
            permisos: Permisos(0),
            dueno: 0,
            grupo: 0,
            tamano: 0,
            enlaces: 0,
            bloques: 0,
            aparato: None,
            acceso: cero,
            modificacion: cero,
            cambio: cero,
            creacion: cero,
        };
        core::mem::ManuallyDrop::new(Archivo { cliente: self, id: manija, atributos })
    }

    /// Las versiones de lo que hay en el servicio (`versiones`). Las pide la primera vez;
    /// `None` si no las da.
    pub fn versiones(&self) -> Option<Versiones> {
        versiones::poner(|| {
            let mut r = self.simple(operacion::VERSIONES, 0, 0, 0, 0, &[]).ok()?;
            r.manijas.pop().map(|m| Memoria::desde_manija(m.manija))
        })
    }

    /// Cierra sin esperar a que esté hecho: lo que se pida después por esta conexión se
    /// atiende después.
    pub fn cerrar(&self, manija: u32) -> R<()> {
        let mut e = Escritor::con_capacidad(crate::protocolo::BYTES_PETICION);
        Peticion { manija, ..Peticion::con(operacion::CERRAR) }.escribir(&mut e);
        if self.canal.pedir_sin_respuesta(&e.en_bytes()).is_ok() {
            return Ok(());
        }
        self.simple(operacion::CERRAR, manija, 0, 0, 0, &[])?;
        Ok(())
    }

    pub fn desmapear(&self, clave: u64) -> R<()> {
        self.simple(operacion::DESMAPEAR, 0, 0, 0, clave, &[])?;
        Ok(())
    }

    pub fn crear_directorio_en(&self, base: u32, ruta: &[u8], permisos: u32) -> R<()> {
        self.simple(operacion::CREAR_DIRECTORIO, base, 0, permisos, 0, &Cliente::cuerpo(&[ruta]))?;
        Ok(())
    }

    pub fn crear_simbolico_en(&self, base: u32, ruta: &[u8], destino: &[u8]) -> R<()> {
        self.simple(operacion::CREAR_SIMBOLICO, base, 0, 0, 0, &Cliente::cuerpo(&[ruta, destino]))?;
        Ok(())
    }

    /// Una tubería, un enchufe o un aparato (`tipo`); `aparato` = mayor y menor.
    pub fn crear_nodo(&self, base: u32, ruta: &[u8], tipo: TipoNodo, permisos: u32, aparato: (u32, u32)) -> R<()> {
        let p = Peticion {
            operacion: operacion::CREAR_NODO,
            manija: base,
            opciones: u32::from(tipo_a_u8(tipo)),
            permisos,
            a: u64::from(aparato.0),
            b: u64::from(aparato.1),
            c: 0,
        };
        self.pedir(p, &Cliente::cuerpo(&[ruta]), &[])?;
        Ok(())
    }

    /// Un archivo sin nombre en el directorio `ruta`, abierto para leer y
    /// escribir: su número y sus atributos.
    pub fn crear_sin_nombre(&self, base: u32, ruta: &[u8], permisos: u32) -> R<(u32, Atributos)> {
        let r = self.simple(operacion::CREAR_SIN_NOMBRE, base, 0, permisos, 0, &Cliente::cuerpo(&[ruta]))?;
        let atributos = leer_atributos(&mut Lector::nuevo(&r.cuerpo))?;
        Ok((r.respuesta.a as u32, atributos))
    }

    /// Enlace duro. Con `enlazar::ABIERTO`, `base_existente` es el archivo
    /// abierto y `existente` va vacío.
    pub fn enlazar_en(&self, base_existente: u32, existente: &[u8], base_nueva: u32, nueva: &[u8], opciones: u32) -> R<()> {
        let cuerpo = Cliente::cuerpo(&[existente, nueva]);
        self.simple(operacion::ENLAZAR, base_existente, opciones, 0, u64::from(base_nueva), &cuerpo)?;
        Ok(())
    }

    /// Renombra (`renombrar::*`).
    pub fn renombrar_en(&self, base_origen: u32, origen: &[u8], base_destino: u32, destino: &[u8], opciones: u32) -> R<()> {
        let cuerpo = Cliente::cuerpo(&[origen, destino]);
        self.simple(operacion::RENOMBRAR, base_origen, opciones, 0, u64::from(base_destino), &cuerpo)?;
        Ok(())
    }

    pub fn borrar_en(&self, base: u32, ruta: &[u8], directorio: bool) -> R<()> {
        let op = if directorio { operacion::QUITAR_DIRECTORIO } else { operacion::BORRAR };
        self.simple(op, base, 0, 0, 0, &Cliente::cuerpo(&[ruta]))?;
        Ok(())
    }

    pub fn cambiar_ruta_en(&self, base: u32, ruta: &[u8], cambios: &Cambios, opciones: u32) -> R<Atributos> {
        let mut e = Escritor::nuevo();
        e.trozo(ruta);
        escribir_cambios(&mut e, cambios);
        let r = self.simple(operacion::CAMBIAR_RUTA, base, opciones, 0, 0, &e.en_bytes())?;
        Ok(leer_atributos(&mut Lector::nuevo(&r.cuerpo))?)
    }

    pub fn info_volumen_en(&self, base: u32, ruta: &[u8]) -> R<InfoVolumenCliente> {
        let r = self.simple(operacion::INFO_VOLUMEN, base, 0, 0, 0, &Cliente::cuerpo(&[ruta]))?;
        Ok(leer_info_volumen(&mut Lector::nuevo(&r.cuerpo))?)
    }

    /// El valor de un atributo extendido (ruta vacía: el archivo abierto
    /// `base`); `None` si no lo tiene.
    pub fn leer_extendido(&self, base: u32, ruta: &[u8], nombre: &[u8], opciones: u32) -> R<Option<Vec<u8>>> {
        let r = self.simple(operacion::LEER_EXTENDIDO, base, opciones, 0, 0, &Cliente::cuerpo(&[ruta, nombre]))?;
        Ok((r.respuesta.a != 0).then_some(r.cuerpo))
    }

    /// Lo pone (o lo quita, sin valor). Dice si ya lo tenía.
    pub fn fijar_extendido(&self, base: u32, ruta: &[u8], nombre: &[u8], valor: Option<&[u8]>, opciones: u32) -> R<bool> {
        let mut e = Escritor::nuevo();
        e.trozo(ruta);
        e.trozo(nombre);
        e.u8(u8::from(valor.is_some()));
        if let Some(v) = valor {
            e.trozo(v);
        }
        let r = self.simple(operacion::FIJAR_EXTENDIDO, base, opciones, 0, 0, &e.en_bytes())?;
        Ok(r.respuesta.a != 0)
    }

    pub fn listar_extendidos(&self, base: u32, ruta: &[u8], opciones: u32) -> R<Vec<Vec<u8>>> {
        let r = self.simple(operacion::LISTAR_EXTENDIDOS, base, opciones, 0, 0, &Cliente::cuerpo(&[ruta]))?;
        let mut l = Lector::nuevo(&r.cuerpo);
        let mut v = Vec::new();
        for _ in 0..r.respuesta.cantidad {
            v.push(l.trozo()?.to_vec());
        }
        Ok(v)
    }

    fn cuerpo_candados(tramos: &[(u64, u64, bool)]) -> Vec<u8> {
        let mut e = Escritor::con_capacidad(4 + tramos.len() * 17);
        e.u32(tramos.len() as u32);
        for (desde, hasta, exclusivo) in tramos {
            e.u64(*desde);
            e.u64(*hasta);
            e.u8(u8::from(*exclusivo));
        }
        e.en_bytes()
    }

    /// Reemplaza los candados de esa clase (`candado::*`) que tiene este
    /// archivo abierto; `Ocupado` si chocan con los de otro. Cada tramo: desde,
    /// hasta (incluido) y si es exclusivo.
    pub fn bloquear(&self, manija: u32, clase: u32, tramos: &[(u64, u64, bool)]) -> R<()> {
        self.simple(operacion::BLOQUEAR, manija, clase, 0, 0, &Cliente::cuerpo_candados(tramos))?;
        Ok(())
    }

    /// El candado de otro que impediría esos, si lo hay.
    pub fn probar_candado(&self, manija: u32, clase: u32, tramos: &[(u64, u64, bool)]) -> R<Option<(u64, u64, bool)>> {
        let opciones = clase | candado::PROBAR;
        let r = self.simple(operacion::BLOQUEAR, manija, opciones, 0, 0, &Cliente::cuerpo_candados(tramos))?;
        Ok((r.respuesta.cantidad != 0).then_some((r.respuesta.a, r.respuesta.b, r.respuesta.cantidad == 2)))
    }

    // ---- Nombres ---------------------------------------------------------

    pub fn crear_directorio(&self, ruta: &str, permisos: u32) -> R<()> {
        self.simple(operacion::CREAR_DIRECTORIO, 0, 0, permisos, 0, &Cliente::con_ruta(ruta))?;
        Ok(())
    }

    pub fn crear_simbolico(&self, ruta: &str, destino: &str) -> R<()> {
        let mut e = Escritor::nuevo();
        e.trozo(ruta.as_bytes());
        e.trozo(destino.as_bytes());
        self.simple(operacion::CREAR_SIMBOLICO, 0, 0, 0, 0, &e.en_bytes())?;
        Ok(())
    }

    pub fn leer_enlace(&self, ruta: &str) -> R<Vec<u8>> {
        let r = self.simple(operacion::LEER_ENLACE, 0, 0, 0, 0, &Cliente::con_ruta(ruta))?;
        Ok(Lector::nuevo(&r.cuerpo).trozo()?.to_vec())
    }

    /// Enlace duro: da a `existente` el nombre `nueva`.
    pub fn enlazar(&self, existente: &str, nueva: &str) -> R<()> {
        let mut e = Escritor::nuevo();
        e.trozo(existente.as_bytes());
        e.trozo(nueva.as_bytes());
        self.simple(operacion::ENLAZAR, 0, 0, 0, 0, &e.en_bytes())?;
        Ok(())
    }

    pub fn renombrar(&self, origen: &str, destino: &str) -> R<()> {
        let mut e = Escritor::nuevo();
        e.trozo(origen.as_bytes());
        e.trozo(destino.as_bytes());
        self.simple(operacion::RENOMBRAR, 0, 0, 0, 0, &e.en_bytes())?;
        Ok(())
    }

    /// Quita un nombre que no es un directorio.
    pub fn borrar(&self, ruta: &str) -> R<()> {
        self.simple(operacion::BORRAR, 0, 0, 0, 0, &Cliente::con_ruta(ruta))?;
        Ok(())
    }

    pub fn quitar_directorio(&self, ruta: &str) -> R<()> {
        self.simple(operacion::QUITAR_DIRECTORIO, 0, 0, 0, 0, &Cliente::con_ruta(ruta))?;
        Ok(())
    }

    // ---- Vaciar y volúmenes ----------------------------------------------

    /// Lleva todo lo sucio de todos los montajes al medio.
    pub fn vaciar_todo(&self) -> R<()> {
        self.simple(operacion::VACIAR, 0, 0, 0, 0, &[])?;
        Ok(())
    }

    /// Lleva todo lo sucio de un montaje al medio.
    pub fn vaciar_montaje(&self, montaje: u32) -> R<()> {
        self.simple(operacion::VACIAR, 0, vaciar::MONTAJE, 0, u64::from(montaje), &[])?;
        Ok(())
    }

    pub fn info_volumen(&self, ruta: &str) -> R<InfoVolumenCliente> {
        let r = self.simple(operacion::INFO_VOLUMEN, 0, 0, 0, 0, &Cliente::con_ruta(ruta))?;
        Ok(leer_info_volumen(&mut Lector::nuevo(&r.cuerpo))?)
    }

    fn cuerpo_montar(punto: &str, formato: &str, ruta_origen: &str) -> Vec<u8> {
        let mut e = Escritor::nuevo();
        e.trozo(punto.as_bytes());
        e.texto(formato);
        e.trozo(ruta_origen.as_bytes());
        e.en_bytes()
    }

    fn peticion_montar(tipo: u32, o: &OpcionesMontar, a: u64) -> Peticion {
        let mut opciones = 0;
        if o.solo_lectura {
            opciones |= montar::SOLO_LECTURA;
        }
        if o.sin_acceso {
            opciones |= montar::SIN_ACCESO;
        }
        Peticion {
            operacion: operacion::MONTAR,
            manija: 0,
            opciones,
            permisos: tipo,
            a,
            b: u64::from(o.dueno) | (u64::from(o.grupo) << 32),
            c: u64::from(o.permisos_archivos) | (u64::from(o.permisos_directorios) << 16),
        }
    }

    /// Monta una imagen de volumen que está en un objeto de memoria. Con
    /// `formato` vacío el servicio lo reconoce. Devuelve el número de montaje.
    pub fn montar_memoria(&self, punto: &str, imagen: &Memoria, formato: &str, opciones: &OpcionesMontar) -> R<u32> {
        let p = Cliente::peticion_montar(origen::MEMORIA, opciones, u64::from(opciones.tamano_bloque));
        let r = self.pedir(p, &Cliente::cuerpo_montar(punto, formato, ""), &[Adjunto::igual(imagen.manija())])?;
        Ok(r.respuesta.a as u32)
    }

    /// Como `montar_memoria`, y devuelve también lo que el servicio dice del
    /// montaje (D-035): si quedó de solo lectura y por qué —con el texto
    /// completo que dio el formato— y lo que el formato hizo al montar (un
    /// diario reproducido, huérfanos recogidos…).
    pub fn montar_memoria_explicado(
        &self,
        punto: &str,
        imagen: &Memoria,
        formato: &str,
        opciones: &OpcionesMontar,
    ) -> R<MontajeExplicado> {
        let p = Cliente::peticion_montar(origen::MEMORIA, opciones, u64::from(opciones.tamano_bloque));
        let r = self.pedir(p, &Cliente::cuerpo_montar(punto, formato, ""), &[Adjunto::igual(imagen.manija())])?;
        let resultado = leer_resultado_montaje(&mut Lector::nuevo(&r.cuerpo)).map_err(ErrorServicio::Sistema)?;
        Ok(MontajeExplicado { id: r.respuesta.a as u32, resultado })
    }

    /// Monta un tramo de un disco (`cantidad` bloques de `tamano_bloque` bytes
    /// desde `primero`). `servicio` es un canal con el servicio que lo atiende
    /// (`usb` o `disco`, según el origen), por el que `archivos` abre su propia
    /// conexión. Con `formato` vacío el servicio lo reconoce.
    /// `opciones.tamano_bloque` no se usa: manda el del disco.
    #[allow(clippy::too_many_arguments)]
    pub fn montar_disco(
        &self,
        punto: &str,
        servicio: &Canal,
        origen_disco: crate::discos::Origen,
        tamano_bloque: u32,
        primero: u64,
        cantidad: u64,
        formato: &str,
        opciones: &OpcionesMontar,
    ) -> R<(u32, ResultadoMontaje)> {
        let p = Cliente::peticion_montar(origen::DISCO, opciones, u64::from(opciones.sesion));
        let mut cuerpo = Escritor::nuevo();
        cuerpo.trozo(punto.as_bytes());
        cuerpo.texto(formato);
        cuerpo.trozo(b"");
        let (clase, numero) = origen_disco.numeros();
        cuerpo.u32(clase);
        cuerpo.u32(numero);
        cuerpo.u32(tamano_bloque);
        cuerpo.u64(primero);
        cuerpo.u64(cantidad);
        let r = self.pedir(p, &cuerpo.en_bytes(), &[Adjunto::igual(servicio.manija())])?;
        let resultado = leer_resultado_montaje(&mut Lector::nuevo(&r.cuerpo)).map_err(ErrorServicio::Sistema)?;
        Ok((r.respuesta.a as u32, resultado))
    }

    /// Monta un sistema de archivos en memoria nuevo de hasta `maximo_bytes`
    /// (0 = el predeterminado).
    pub fn montar_temporal(&self, punto: &str, maximo_bytes: u64, opciones: &OpcionesMontar) -> R<u32> {
        let p = Cliente::peticion_montar(origen::TEMPORAL, opciones, maximo_bytes);
        let r = self.pedir(p, &Cliente::cuerpo_montar(punto, "", ""), &[])?;
        Ok(r.respuesta.a as u32)
    }

    /// Monta en `punto` lo que atiende el otro extremo de `canal`
    /// (`archivos_remotos::servir`). Un sistema compartido no suele guardar
    /// permisos: los de sus archivos y carpetas los dicen `opciones`.
    pub fn montar_remoto(&self, punto: &str, canal: &Canal, opciones: &OpcionesMontar) -> R<u32> {
        let p = Cliente::peticion_montar(origen::REMOTO, opciones, 0);
        let r = self.pedir(p, &Cliente::cuerpo_montar(punto, "", ""), &[Adjunto::igual(canal.manija())])?;
        Ok(r.respuesta.a as u32)
    }

    /// Monta el directorio `fuente` (del mismo espacio de nombres) en `punto`.
    pub fn montar_enlazado(&self, punto: &str, fuente: &str, solo_lectura: bool) -> R<u32> {
        let opciones = OpcionesMontar { solo_lectura, ..OpcionesMontar::default() };
        let p = Cliente::peticion_montar(origen::ENLAZADO, &opciones, 0);
        let r = self.pedir(p, &Cliente::cuerpo_montar(punto, "", fuente), &[])?;
        Ok(r.respuesta.a as u32)
    }

    /// Desmonta lo que está montado en `punto`. Con `diferido`, si está
    /// ocupado se suelta del árbol y se termina al cerrarse lo último.
    pub fn desmontar(&self, punto: &str, diferido: bool) -> R<()> {
        let opciones = if diferido { desmontar::DIFERIDO } else { 0 };
        self.simple(operacion::DESMONTAR, 0, opciones, 0, 0, &Cliente::con_ruta(punto))?;
        Ok(())
    }

    pub fn desmontar_id(&self, montaje: u32, diferido: bool) -> R<()> {
        let opciones = desmontar::POR_ID | if diferido { desmontar::DIFERIDO } else { 0 };
        self.simple(operacion::DESMONTAR, 0, opciones, 0, u64::from(montaje), &[])?;
        Ok(())
    }

    /// Suelta un montaje cuyo disco desapareció para siempre, esté como esté. Lo
    /// que no había llegado al medio se pierde.
    pub fn desmontar_perdido(&self, montaje: u32) -> R<()> {
        self.simple(operacion::DESMONTAR, 0, desmontar::POR_ID | desmontar::PERDIDO, 0, u64::from(montaje), &[])?;
        Ok(())
    }

    /// Los montajes del espacio de nombres de esta conexión.
    pub fn montajes(&self) -> R<Vec<InfoMontaje>> {
        let r = self.simple(operacion::MONTAJES, 0, 0, 0, 0, &[])?;
        let mut l = Lector::nuevo(&r.cuerpo);
        let mut v = Vec::new();
        for _ in 0..r.respuesta.cantidad {
            v.push(leer_info_montaje(&mut l)?);
        }
        Ok(v)
    }

    // ---- Conexiones ------------------------------------------------------

    /// Crea otra conexión con la credencial dada (ver `protocolo::operacion::CREAR_CONEXION`
    /// para quién puede). `opciones` combina `conexion::*`.
    pub fn crear_conexion(&self, credencial: &Credencial, opciones: u32) -> R<Cliente> {
        let (mio, del_servicio) = Canal::crear()?;
        let mut e = Escritor::nuevo();
        escribir_credencial(&mut e, credencial);
        let p = Peticion { operacion: operacion::CREAR_CONEXION, opciones, ..Peticion::default() };
        let r = self.pedir(p, &e.en_bytes(), &[Adjunto::igual(del_servicio.manija())])?;
        Ok(Cliente { canal: mio, plazo: self.plazo, clave: r.respuesta.a })
    }

    /// Otra conexión con la credencial `dentro` solo en el árbol `arbol`, y
    /// con `fuera` (sin todos los permisos) en lo demás (`conexion::LIMITADA`).
    pub fn crear_limitada(&self, dentro: &Credencial, fuera: &Credencial, arbol: &str) -> R<Cliente> {
        let (mio, del_servicio) = Canal::crear()?;
        let mut e = Escritor::nuevo();
        escribir_credencial(&mut e, dentro);
        escribir_credencial(&mut e, fuera);
        e.trozo(arbol.as_bytes());
        let p = Peticion { operacion: operacion::CREAR_CONEXION, opciones: conexion::LIMITADA, ..Peticion::default() };
        let r = self.pedir(p, &e.en_bytes(), &[Adjunto::igual(del_servicio.manija())])?;
        Ok(Cliente { canal: mio, plazo: self.plazo, clave: r.respuesta.a })
    }

    /// La clave que el servicio dio a esta conexión (0 si no se creó con
    /// `crear_conexion`). Quien guarda el canal de la conexión sin el `Cliente`
    /// (por ejemplo, porque se lo entregó a otro programa) guarda esta clave
    /// para poder revocarla después con `revocar_clave`.
    pub fn clave(&self) -> u64 {
        self.clave
    }

    /// Revoca una conexión creada desde esta (o desde una que esta creó):
    /// desde ya toda operación por ella falla con `ErrorArchivos::Revocada`, y
    /// sus archivos abiertos y mapeos se cierran. Devuelve cuántas conexiones
    /// quedaron revocadas (la pedida y las que se crearon desde ella).
    pub fn revocar(&self, conexion: &Cliente) -> R<u64> {
        self.revocar_clave(conexion.clave)
    }

    /// Lo mismo que `revocar`, con la clave que dio `clave()`.
    pub fn revocar_clave(&self, clave: u64) -> R<u64> {
        if clave == 0 {
            return Err(ErrorServicio::Archivos {
                error: ErrorArchivos::ArgumentoInvalido,
                texto: String::from("revocar: la conexión no se creó con crear_conexion y no tiene clave"),
            });
        }
        Ok(self.simple(operacion::REVOCAR, 0, 0, 0, clave, &[])?.respuesta.a)
    }

    /// Para quien da conexiones a otros (el servicio de usuarios): una
    /// conexión con credencial de un usuario y, si se pide, un espacio de
    /// nombres propio.
    pub const DELEGAR: u32 = conexion::DELEGAR;
    pub const ESPACIO_COPIA: u32 = conexion::ESPACIO_COPIA;
    pub const ESPACIO_NUEVO: u32 = conexion::ESPACIO_NUEVO;

    /// La credencial de esta conexión y si puede delegar.
    pub fn credencial(&self) -> R<(Credencial, bool)> {
        let r = self.simple(operacion::CREDENCIAL, 0, 0, 0, 0, &[])?;
        Ok((leer_credencial(&mut Lector::nuevo(&r.cuerpo))?, r.respuesta.a != 0))
    }

    // ---- Servicio --------------------------------------------------------

    pub fn estadisticas(&self) -> R<Estadisticas> {
        let r = self.simple(operacion::ESTADISTICAS, 0, 0, 0, 0, &[])?;
        Ok(Estadisticas::leer(&mut Lector::nuevo(&r.cuerpo))?)
    }

    pub fn energia(&self) -> R<InformeEnergia> {
        let r = self.simple(operacion::ENERGIA, 0, 0, 0, 0, &[])?;
        InformeEnergia::desde_bytes(&r.cuerpo).ok_or(ErrorServicio::Sistema(Error::FormatoInvalido))
    }

    /// Ajusta la configuración (lo que está en 0 no cambia); devuelve la que
    /// quedó. Solo con todos los permisos.
    pub fn configurar(&self, c: &Configuracion) -> R<Configuracion> {
        let mut e = Escritor::nuevo();
        c.escribir(&mut e);
        let r = self.simple(operacion::CONFIGURAR, 0, 0, 0, 0, &e.en_bytes())?;
        Ok(Configuracion::leer(&mut Lector::nuevo(&r.cuerpo))?)
    }
}

/// Un archivo o directorio abierto. Se cierra al soltarlo.
pub struct Archivo<'a> {
    cliente: &'a Cliente,
    id: u32,
    /// Los atributos al abrir.
    pub atributos: Atributos,
}

impl Drop for Archivo<'_> {
    fn drop(&mut self) {
        let _ = self.cliente.simple(operacion::CERRAR, self.id, 0, 0, 0, &[]);
    }
}

impl<'a> Archivo<'a> {
    /// El número del archivo abierto (el de las peticiones).
    pub fn numero(&self) -> u32 {
        self.id
    }

    /// Abre `ruta` relativa a este directorio.
    pub fn abrir(&self, ruta: &str, opciones: u32, permisos: u32) -> R<Archivo<'a>> {
        self.cliente.abrir_en_base(self.id, ruta, opciones, permisos)
    }

    /// Lee desde la posición actual; devuelve cuántos bytes (menos que
    /// `destino.len()` solo si el archivo termina antes).
    pub fn leer(&self, destino: &mut [u8]) -> R<usize> {
        self.leer_desde(POSICION_ACTUAL, destino)
    }

    /// Lee desde `posicion` sin tocar la posición actual.
    pub fn leer_en(&self, posicion: u64, destino: &mut [u8]) -> R<usize> {
        self.leer_desde(posicion, destino)
    }

    /// Hasta `MAX_DATOS` bytes desde `posicion` (menos solo si el archivo termina antes), y
    /// la versión en que valen; `None` si no se pueden guardar.
    pub fn leer_con_version(&self, posicion: u64, largo: usize) -> R<(Vec<u8>, Option<Version>)> {
        let general = versiones::puestas().map(|v| v.general());
        let b = largo.min(MAX_DATOS) as u64;
        let r = self.cliente.pedir(Peticion { operacion: operacion::LEER, manija: self.id, a: posicion, b, ..Peticion::default() }, &[], &[])?;
        let suya = r.respuesta.detalle;
        Ok((r.cuerpo, general.filter(|_| suya != 0).map(|general| Version { general, suya })))
    }

    fn leer_desde(&self, posicion: u64, destino: &mut [u8]) -> R<usize> {
        let mut hecho = 0usize;
        while hecho < destino.len() {
            let pedir = (destino.len() - hecho).min(MAX_DATOS);
            let pos = if posicion == POSICION_ACTUAL { POSICION_ACTUAL } else { posicion + hecho as u64 };
            let p = Peticion { operacion: operacion::LEER, manija: self.id, a: pos, b: pedir as u64, ..Peticion::default() };
            let r = self.cliente.pedir(p, &[], &[])?;
            let n = r.cuerpo.len().min(destino.len() - hecho);
            destino[hecho..hecho + n].copy_from_slice(&r.cuerpo[..n]);
            hecho += n;
            if n < pedir {
                break;
            }
        }
        Ok(hecho)
    }

    /// Todo lo que queda del archivo desde la posición actual.
    pub fn leer_todo(&self) -> R<Vec<u8>> {
        let mut todo = Vec::new();
        let mut buf = vec![0u8; MAX_DATOS];
        loop {
            let n = self.leer(&mut buf)?;
            todo.extend_from_slice(&buf[..n]);
            if n < buf.len() {
                return Ok(todo);
            }
        }
    }

    /// Escribe en la posición actual (al final si se abrió para agregar).
    pub fn escribir(&self, datos: &[u8]) -> R<usize> {
        self.escribir_desde(POSICION_ACTUAL, datos)
    }

    /// Escribe desde `posicion` sin tocar la posición actual.
    pub fn escribir_en(&self, posicion: u64, datos: &[u8]) -> R<usize> {
        self.escribir_desde(posicion, datos)
    }

    fn escribir_desde(&self, posicion: u64, datos: &[u8]) -> R<usize> {
        let mut hecho = 0usize;
        while hecho < datos.len() {
            let n = (datos.len() - hecho).min(MAX_DATOS);
            let pos = if posicion == POSICION_ACTUAL { POSICION_ACTUAL } else { posicion + hecho as u64 };
            let p = Peticion { operacion: operacion::ESCRIBIR, manija: self.id, a: pos, ..Peticion::default() };
            let r = self.cliente.pedir(p, &datos[hecho..hecho + n], &[])?;
            let escritos = r.respuesta.a as usize;
            hecho += escritos;
            if escritos < n {
                break;
            }
        }
        Ok(hecho)
    }

    /// Lee `largo` bytes desde `posicion` (o la actual con `POSICION_ACTUAL`)
    /// directamente a `memoria`, a partir de `desplazamiento`. Sin límite de
    /// largo por mensaje. No se debe usar con un mapeo de este mismo servicio.
    pub fn leer_a_memoria(&self, posicion: u64, memoria: &Memoria, desplazamiento: u64, largo: u64) -> R<u64> {
        let p = Peticion {
            operacion: operacion::LEER_MEMORIA,
            manija: self.id,
            a: posicion,
            b: largo,
            c: desplazamiento,
            ..Peticion::default()
        };
        let r = self.cliente.pedir(p, &[], &[Adjunto::igual(memoria.manija())])?;
        Ok(r.respuesta.a)
    }

    /// Escribe `largo` bytes de `memoria` (desde `desplazamiento`) en el
    /// archivo, desde `posicion`.
    pub fn escribir_desde_memoria(&self, posicion: u64, memoria: &Memoria, desplazamiento: u64, largo: u64) -> R<u64> {
        let p = Peticion {
            operacion: operacion::ESCRIBIR_MEMORIA,
            manija: self.id,
            a: posicion,
            b: largo,
            c: desplazamiento,
            ..Peticion::default()
        };
        let r = self.cliente.pedir(p, &[], &[Adjunto::igual(memoria.manija())])?;
        Ok(r.respuesta.a)
    }

    /// Escribe al final sin que nada se meta entre medias: cuántos bytes y
    /// dónde quedó el final. Como mucho `MAX_DATOS` de una vez.
    pub fn agregar(&self, datos: &[u8]) -> R<(usize, u64)> {
        let n = datos.len().min(MAX_DATOS);
        let p = Peticion { operacion: operacion::ESCRIBIR, manija: self.id, a: POSICION_FIN, ..Peticion::default() };
        let r = self.cliente.pedir(p, &datos[..n], &[])?;
        Ok((r.respuesta.a as usize, r.respuesta.b))
    }

    /// Como `agregar`, desde una memoria compartida y sin límite de largo.
    pub fn agregar_desde_memoria(&self, memoria: &Memoria, desplazamiento: u64, largo: u64) -> R<(u64, u64)> {
        let p = Peticion {
            operacion: operacion::ESCRIBIR_MEMORIA,
            manija: self.id,
            a: POSICION_FIN,
            b: largo,
            c: desplazamiento,
            ..Peticion::default()
        };
        let r = self.cliente.pedir(p, &[], &[Adjunto::igual(memoria.manija())])?;
        Ok((r.respuesta.a, r.respuesta.b))
    }

    /// Mueve la posición actual y devuelve la nueva (`desde::*`).
    pub fn posicion(&self, desplazamiento: i64, desde_donde: u32) -> R<u64> {
        let r = self.cliente.simple(operacion::POSICION, self.id, desde_donde, 0, desplazamiento as u64, &[])?;
        Ok(r.respuesta.a)
    }

    /// La primera posición desde `pos` que son datos, o hueco con `hueco`.
    /// `None` si `pos` pasa del final o no quedan datos.
    pub fn buscar_datos(&self, pos: u64, hueco: bool) -> R<Option<u64>> {
        let r = self.cliente.simple(operacion::BUSCAR_DATOS, self.id, u32::from(hueco), 0, pos, &[])?;
        Ok((r.respuesta.b != 0).then_some(r.respuesta.a))
    }

    /// `fallocate` sobre un tramo (ver `CambioTramo`).
    pub fn cambiar_tramo(&self, cambio: CambioTramo, desde: u64, largo: u64) -> R<()> {
        let peticion = Peticion {
            operacion: operacion::CAMBIAR_TRAMO,
            manija: self.id,
            opciones: cambio as u32,
            permisos: 0,
            a: desde,
            b: largo,
            c: 0,
        };
        self.cliente.pedir(peticion, &[], &[])?;
        Ok(())
    }

    /// Las banderas del nodo y su proyecto.
    pub fn banderas(&self) -> R<(u32, u32)> {
        let r = self.cliente.simple(operacion::BANDERAS, self.id, 0, 0, 0, &[])?;
        Ok((r.respuesta.a as u32, r.respuesta.b as u32))
    }

    pub fn fijar_banderas(&self, banderas: u32) -> R<()> {
        self.cliente.simple(operacion::BANDERAS, self.id, 1, 0, u64::from(banderas), &[])?;
        Ok(())
    }

    pub fn ir_al_inicio(&self) -> R<u64> {
        self.posicion(0, desde::INICIO)
    }

    pub fn al_final(&self) -> R<u64> {
        self.posicion(0, desde::FINAL)
    }

    /// Los atributos de ahora (tamaño y horas con lo que está en la caché).
    pub fn atributos(&self) -> R<Atributos> {
        let r = self.cliente.simple(operacion::ATRIBUTOS, self.id, 0, 0, 0, &[])?;
        Ok(leer_atributos(&mut Lector::nuevo(&r.cuerpo))?)
    }

    pub fn cambiar(&self, cambios: &Cambios, tiempos_ahora: bool) -> R<Atributos> {
        let mut e = Escritor::nuevo();
        escribir_cambios(&mut e, cambios);
        let opciones = if tiempos_ahora { cambiar::TIEMPOS_AHORA } else { 0 };
        let r = self.cliente.simple(operacion::CAMBIAR, self.id, opciones, 0, 0, &e.en_bytes())?;
        Ok(leer_atributos(&mut Lector::nuevo(&r.cuerpo))?)
    }

    pub fn truncar(&self, tamano: u64) -> R<Atributos> {
        self.cambiar(&Cambios { tamano: Some(tamano), ..Cambios::NINGUNO }, false)
    }

    /// Lleva al medio todo lo sucio de este archivo (y la barrera del
    /// formato).
    pub fn vaciar(&self) -> R<()> {
        self.cliente.simple(operacion::VACIAR, self.id, 0, 0, 0, &[])?;
        Ok(())
    }

    /// Un tramo de entradas de un directorio abierto desde `posicion`.
    /// Devuelve las entradas, la posición siguiente y si terminó.
    pub fn leer_directorio(&self, posicion: u64) -> R<(Vec<EntradaDir>, u64, bool)> {
        let p = Peticion {
            operacion: operacion::LEER_DIRECTORIO,
            manija: self.id,
            a: posicion,
            b: MAX_BYTES_DIRECTORIO as u64,
            ..Peticion::default()
        };
        let r = self.cliente.pedir(p, &[], &[])?;
        let mut l = Lector::nuevo(&r.cuerpo);
        let mut v = Vec::new();
        for _ in 0..r.respuesta.cantidad {
            let nodo = l.u64()?;
            let tipo = tipo_desde_u8(l.u8()?)?;
            let nombre = l.trozo()?.to_vec();
            v.push(EntradaDir { nodo, tipo, nombre });
        }
        Ok((v, r.respuesta.a, r.respuesta.b != 0))
    }

    /// Todas las entradas del directorio, `.` y `..` incluidos.
    pub fn entradas(&self) -> R<Vec<EntradaDir>> {
        let mut todas = Vec::new();
        let mut pos = 0u64;
        loop {
            let (tramo, siguiente, termino) = self.leer_directorio(pos)?;
            todas.extend(tramo);
            if termino {
                return Ok(todas);
            }
            pos = siguiente;
        }
    }

    /// Mapea el archivo: el servicio provee sus páginas desde la caché.
    pub fn mapear(&self, escribible: bool) -> R<ArchivoMapeado> {
        let opciones = if escribible { mapear::ESCRIBIR } else { 0 };
        let mut r = self.cliente.simple(operacion::MAPEAR, self.id, opciones, 0, 0, &[])?;
        let m = r.manijas.pop().ok_or(Error::FormatoInvalido)?;
        Ok(ArchivoMapeado { memoria: Memoria::desde_manija(m.manija), tamano: r.respuesta.a, clave: r.respuesta.b })
    }

    /// Suelta un mapeo: lo que se escribió en él pasa a la caché del archivo.
    pub fn desmapear(&self, clave: u64) -> R<()> {
        self.cliente.simple(operacion::DESMAPEAR, 0, 0, 0, clave, &[])?;
        Ok(())
    }
}

/// Un texto con la etiqueta de un volumen, si la tiene.
pub fn etiqueta_texto(e: &Option<Etiqueta>) -> String {
    match e {
        Some(e) => String::from_utf8_lossy(e.como_bytes()).into_owned(),
        None => String::new(),
    }
}
