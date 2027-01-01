//! Sistema de archivos ext2, ext3 y ext4 en modo usuario, sobre cualquier
//! aparato de bloques (`comun::bloques`). Implementa `comun::archivos::
//! SistemaArchivos`.
//!
//! Lee y escribe el formato completo tal como lo deja `mkfs.ext4` hoy:
//! superbloque y descriptores de grupo (con `flex_bg`, `meta_bg` y 64 bits),
//! mapas de bits, tabla de nodos con nodos grandes, extents de varios niveles
//! y el mapa de bloques clásico, directorios lineales y con índice por hash
//! (htree) —también al escribir—, sumas `metadata_csum` (crc32c) en todo lo
//! que las lleva, enlaces simbólicos rápidos y lentos, datos en línea (lectura,
//! y expansión a bloques al modificar), atributos extendidos (en el nodo y en
//! bloque), archivos con huecos, nodos huérfanos (lista y archivo de huérfanos)
//! y el diario jbd2 (reproducción al montar y escritura por transacciones).
//!
//! La explicación de cada decisión está en `docs/declaraciones/ext4.md`.
//!
//! # Uso
//!
//! ```ignore
//! if ext4::reconocer(&mut aparato) {
//!     let mut vol = ext4::montar(aparato, OpcionesMontaje::LECTURA_ESCRITURA)?;
//!     // … SistemaArchivos …
//!     let aparato = vol.en_aparato();   // vacía y devuelve el aparato
//! }
//! ```
//!
//! `formatear` crea un volumen nuevo y vacío.
//!
//! # Escritura
//!
//! Los metadatos van por transacciones (por el diario si el volumen lo tiene);
//! los datos se escriben directo antes de confirmar. La pieza no guarda datos
//! en memoria intermedia más allá de la transacción en curso: la caché y la
//! escritura diferida son del servicio `archivos`. `vaciar` es una barrera:
//! confirma y pide al aparato que vacíe; lo que falte poner en su lugar lo tiene
//! el diario, que se deja vacío al llenarse y al desmontar.

#![no_std]

extern crate alloc;

mod asignacion;
mod comprobar;
mod atributos;
mod crc;
mod diario;
mod directorio;
mod enlinea;
mod extents;
mod formatear;
mod formato;
mod hash;
mod huerfanos;
mod indice;
mod indirectos;
mod mapa;
mod montaje;
mod nodos;
mod operaciones;
mod rapido;
mod tramos;
mod volumen;

pub use atributos::{separar_nombre, Atributo};
pub use comprobar::Comprobacion;
pub use formatear::{formatear, ErrorFormato, OpcionesFormato, MINIMO_FORMATO};
pub use montaje::{montar, montar_con_diario, montar_explicado, reconocer, FalloMontaje};
pub use volumen::Volumen;

use comun::archivos::{
    Atributos, CambioTramo, Cambios, Capacidades, Credencial, Desenlace, EntradaDirectorio, ErrorArchivos, Etiqueta, InfoVolumen,
    LecturaDirectorio, Nodo, NodoNuevo, SistemaArchivos, Tiempo,
};
use comun::bloques::AparatoBloques;

use formato::*;

/// Lo que se ve de un nodo por dentro, para diagnóstico y pruebas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiagnosticoNodo {
    /// Si mapea con extents (si no, con el mapa de bloques clásico).
    pub extents: bool,
    /// Profundidad del árbol de extents (0 si cabe en el propio nodo).
    pub profundidad: u16,
    /// Cantidad de tramos contiguos.
    pub tramos: u32,
    /// Si es un directorio con índice por hash.
    pub indexado: bool,
    /// Si sus datos están dentro del nodo.
    pub en_linea: bool,
    /// Si es un enlace simbólico que cabe en el propio nodo.
    pub simbolico_rapido: bool,
    /// Bloques del volumen que ocupa (datos y mapa).
    pub bloques: u64,
    /// Bloque del volumen que guarda el primer bloque del contenido (0 si no
    /// tiene o está en el propio nodo).
    pub primer_bloque: u64,
}

impl<B: AparatoBloques> Volumen<B> {
    /// Diagnóstico de un nodo.
    pub fn diagnosticar(&mut self, nodo: u64) -> Result<DiagnosticoNodo, ErrorArchivos> {
        let n = self.numero_de(nodo)?;
        let ino = self.nodo_vivo(n)?;
        let con_mapa = self.tiene_mapa(&ino);
        let extents = con_mapa && self.con_extents(&ino);
        let profundidad = if extents { self.ext_profundidad(&ino)? } else { 0 };
        let tramos = if con_mapa {
            let bloques = ino.tamano(self.r.dir_grande).div_ceil(self.tb as u64);
            self.tramos_de_archivo(&ino, bloques)?.len() as u32
        } else {
            0
        };
        let primer_bloque = if con_mapa {
            match self.mapear(&ino, 0, 1)? {
                extents::Mapeo::Mapeado { fisico, .. } => fisico,
                extents::Mapeo::Hueco { .. } => 0,
            }
        } else {
            0
        };
        Ok(DiagnosticoNodo {
            extents,
            profundidad,
            tramos,
            indexado: ino.es_directorio() && ino.tiene_bandera(FLAG_INDICE),
            en_linea: self.es_en_linea(&ino),
            simbolico_rapido: self.simbolico_rapido(&ino),
            bloques: self.bloques_del_nodo(&ino),
            primer_bloque,
        })
    }

    /// Dónde está el nodo en la tabla de nodos: (bloque del volumen, desplazamiento).
    pub fn ubicacion_del_nodo(&mut self, nodo: u64) -> Result<(u64, usize), ErrorArchivos> {
        let n = self.numero_de(nodo)?;
        self.nodo_vivo(n)?;
        self.ubicacion_de_inodo(n)
    }

    /// El bloque del volumen donde está el bloque lógico `lb` del nodo `nodo`
    /// (cualquier nodo de la tabla, también los reservados como el del diario);
    /// `None` si no tiene mapa o ese bloque no está asignado.
    pub fn bloque_fisico(&mut self, nodo: u64, lb: u64) -> Result<Option<u64>, ErrorArchivos> {
        let n = self.numero_de(nodo)?;
        let ino = self.leer_inodo_crudo(n)?;
        if !self.tiene_mapa(&ino) {
            return Ok(None);
        }
        Ok(match self.mapear(&ino, lb, 1)? {
            extents::Mapeo::Mapeado { fisico, .. } => Some(fisico),
            extents::Mapeo::Hueco { .. } => None,
        })
    }

    /// Los bloques reservados al dueño de la máquina y al usuario o grupo reservado.
    pub fn bloques_reservados(&self) -> u64 {
        self.reservados_sb()
    }

    /// El aparato de bloques que hay debajo (para pruebas y diagnóstico).
    pub fn aparato(&self) -> &B {
        &self.disp
    }

    /// Si el volumen escribe por un diario.
    pub fn tiene_diario(&self) -> bool {
        self.diario.is_some()
    }

    /// Si el volumen declara metadata_csum.
    pub fn tiene_sumas(&self) -> bool {
        self.r.csum
    }

    /// Tamaño de bloque del formato, en bytes.
    pub fn tamano_bloque_formato(&self) -> usize {
        self.tb
    }

    /// Cantidad de transacciones confirmadas por el diario desde que se montó.
    pub fn transacciones_confirmadas(&self) -> u64 {
        self.contador_diario
    }
}

impl<B: AparatoBloques> SistemaArchivos for Volumen<B> {
    fn raiz(&self) -> Nodo {
        INODO_RAIZ as Nodo
    }

    /// Quién pide las operaciones que siguen. Decide si pueden usar los bloques
    /// reservados del volumen (`r_blocks_count`): solo la credencial del dueño de
    /// la máquina, el usuario `s_def_resuid` o un miembro del grupo
    /// `s_def_resgid`. Sin credencial (`None`, como queda al montar) la reserva
    /// se respeta. Lo llama el árbol de nombres antes de cada operación que
    /// modifica (ver `SistemaArchivos::poner_credencial`).
    fn poner_credencial(&mut self, credencial: Option<Credencial>) {
        self.credencial = credencial;
    }

    fn capacidades(&self) -> Capacidades {
        let mut c = Capacidades::ENLACES_DUROS
            .con(Capacidades::ENLACES_SIMBOLICOS)
            .con(Capacidades::PERMISOS)
            .con(Capacidades::DUENOS)
            .con(Capacidades::MAYUSCULAS)
            .con(Capacidades::TIEMPO_ACCESO)
            .con(Capacidades::APARATOS)
            .con(Capacidades::TUBERIAS)
            .con(Capacidades::ENCHUFES)
            .con(Capacidades::BORRAR_ABIERTOS)
            .con(Capacidades::REVIVIR_HUERFANOS)
            .con(Capacidades::HUECOS)
            .con(Capacidades::PRESERVA_MAYUSCULAS)
            .con(Capacidades::BITS_ESPECIALES);
        if self.g.tam_inodo >= 160 {
            c = c.con(Capacidades::TIEMPO_CREACION).con(Capacidades::TIEMPOS_FINOS);
        }
        if self.diario.is_some() {
            c = c.con(Capacidades::REGISTRO).con(Capacidades::RENOMBRAR_ATOMICO);
        }
        c
    }

    fn info_volumen(&mut self) -> Result<InfoVolumen, ErrorArchivos> {
        let formato = if self.r.extents || self.r.es64 || self.r.flex_bg || self.r.csum || self.r.csum_gdt
            || self.r.enlaces_dir || self.r.enorme
        {
            "ext4"
        } else if self.r.diario {
            "ext3"
        } else {
            "ext2"
        };
        let reservados = self.reservados_sb();
        let mut identificador = [0u8; 16];
        identificador.copy_from_slice(&self.sb[sb::UUID..sb::UUID + 16]);
        let et = &self.sb[sb::ETIQUETA..sb::ETIQUETA + 16];
        let largo = et.iter().position(|&b| b == 0).unwrap_or(16);
        let etiqueta = if largo == 0 { None } else { Some(Etiqueta::nueva(&et[..largo])) };
        Ok(InfoVolumen {
            formato,
            tamano_bloque: self.tb as u32,
            bloques_totales: self.g.bloques,
            bloques_libres: self.libres_bloques,
            bloques_disponibles: if self.puede_usar_reservados() {
                self.libres_bloques
            } else {
                self.libres_bloques.saturating_sub(reservados)
            },
            nodos_totales: self.g.inodos as u64,
            nodos_libres: self.libres_inodos,
            nombre_maximo: MAX_NOMBRE_EXT4 as u32,
            tamano_maximo_archivo: self.tamano_maximo(),
            solo_lectura: self.solo_lectura,
            identificador: Some(identificador),
            etiqueta,
        })
    }

    fn solo_lectura(&self) -> bool {
        self.solo_lectura
    }

    fn poner_hora(&mut self, ahora: Tiempo) {
        self.hora = ahora;
    }

    fn vaciar(&mut self) -> Result<(), ErrorArchivos> {
        if self.solo_lectura {
            return Ok(());
        }
        self.barrera()
    }

    fn asegurar(&mut self, nodo: Nodo) -> Result<(), ErrorArchivos> {
        self.asegurar_nodo(nodo)
    }

    fn buscar(&mut self, directorio: Nodo, nombre: &[u8]) -> Result<Nodo, ErrorArchivos> {
        self.op_buscar(directorio, nombre)
    }

    fn atributos(&mut self, nodo: Nodo) -> Result<Atributos, ErrorArchivos> {
        self.op_atributos(nodo)
    }

    fn leer_simbolico(&mut self, nodo: Nodo, destino: &mut [u8]) -> Result<usize, ErrorArchivos> {
        self.op_leer_simbolico(nodo, destino)
    }

    fn leer_directorio(
        &mut self,
        directorio: Nodo,
        posicion: u64,
        entrega: &mut dyn FnMut(EntradaDirectorio<'_>) -> bool,
    ) -> Result<LecturaDirectorio, ErrorArchivos> {
        let n = self.numero_de(directorio)?;
        let dir = self.nodo_vivo(n)?;
        if !dir.es_directorio() {
            return Err(ErrorArchivos::NoEsDirectorio);
        }
        self.dir_leer_orden(&dir, posicion, entrega)
    }

    fn leer(&mut self, nodo: Nodo, posicion: u64, destino: &mut [u8]) -> Result<usize, ErrorArchivos> {
        self.op_leer(nodo, posicion, destino)
    }

    fn datos_desde(&mut self, nodo: Nodo, desde: u64) -> Result<Option<(u64, u64)>, ErrorArchivos> {
        self.op_datos_desde(nodo, desde)
    }

    fn cambiar_tramo(&mut self, nodo: Nodo, cambio: CambioTramo, desde: u64, largo: u64) -> Result<(), ErrorArchivos> {
        self.op_cambiar_tramo(nodo, cambio, desde, largo)
    }

    fn banderas(&mut self, nodo: Nodo) -> Result<(u32, u32), ErrorArchivos> {
        self.op_banderas(nodo)
    }

    fn fijar_banderas(&mut self, nodo: Nodo, banderas: u32) -> Result<(), ErrorArchivos> {
        self.op_fijar_banderas(nodo, banderas)
    }

    fn escribir(&mut self, nodo: Nodo, posicion: u64, origen: &[u8]) -> Result<usize, ErrorArchivos> {
        self.op_escribir(nodo, posicion, origen)
    }

    fn truncar(&mut self, nodo: Nodo, tamano: u64) -> Result<(), ErrorArchivos> {
        self.op_truncar(nodo, tamano)
    }

    fn cambiar_atributos(&mut self, nodo: Nodo, cambios: &Cambios) -> Result<Atributos, ErrorArchivos> {
        self.op_cambiar_atributos(nodo, cambios)
    }

    fn crear(&mut self, directorio: Nodo, nombre: &[u8], nuevo: &NodoNuevo) -> Result<Nodo, ErrorArchivos> {
        self.op_crear(directorio, nombre, nuevo)
    }

    fn crear_simbolico(
        &mut self,
        directorio: Nodo,
        nombre: &[u8],
        destino: &[u8],
        dueno: u32,
        grupo: u32,
    ) -> Result<Nodo, ErrorArchivos> {
        self.op_crear_simbolico(directorio, nombre, destino, dueno, grupo)
    }

    fn enlazar(&mut self, directorio: Nodo, nombre: &[u8], nodo: Nodo) -> Result<(), ErrorArchivos> {
        self.op_enlazar(directorio, nombre, nodo)
    }

    fn desenlazar(&mut self, directorio: Nodo, nombre: &[u8]) -> Result<Desenlace, ErrorArchivos> {
        self.op_desenlazar(directorio, nombre)
    }

    fn quitar_directorio(&mut self, directorio: Nodo, nombre: &[u8]) -> Result<Desenlace, ErrorArchivos> {
        self.op_quitar_directorio(directorio, nombre)
    }

    fn renombrar(
        &mut self,
        directorio_origen: Nodo,
        nombre_origen: &[u8],
        directorio_destino: Nodo,
        nombre_destino: &[u8],
    ) -> Result<Option<Desenlace>, ErrorArchivos> {
        self.op_renombrar(directorio_origen, nombre_origen, directorio_destino, nombre_destino)
    }

    fn liberar(&mut self, nodo: Nodo) -> Result<(), ErrorArchivos> {
        self.op_liberar(nodo)
    }

    fn listar_extendidos(&mut self, nodo: Nodo, entrega: &mut dyn FnMut(&[u8])) -> Result<(), ErrorArchivos> {
        let n = u32::try_from(nodo).map_err(|_| ErrorArchivos::NodoInvalido)?;
        for nombre in self.listar_atributos_extendidos(n)? {
            entrega(&nombre);
        }
        Ok(())
    }

    fn leer_extendido(&mut self, nodo: Nodo, nombre: &[u8], destino: &mut [u8]) -> Result<Option<usize>, ErrorArchivos> {
        let n = u32::try_from(nodo).map_err(|_| ErrorArchivos::NodoInvalido)?;
        Ok(self.leer_atributo_extendido(n, nombre)?.map(|v| {
            let cabe = v.len().min(destino.len());
            destino[..cabe].copy_from_slice(&v[..cabe]);
            v.len()
        }))
    }

    fn fijar_extendido(&mut self, nodo: Nodo, nombre: &[u8], valor: Option<&[u8]>) -> Result<(), ErrorArchivos> {
        let n = u32::try_from(nodo).map_err(|_| ErrorArchivos::NodoInvalido)?;
        match valor {
            Some(v) => self.poner_atributo_extendido(n, nombre, v),
            None => self.quitar_atributo_extendido(n, nombre),
        }
    }
}
