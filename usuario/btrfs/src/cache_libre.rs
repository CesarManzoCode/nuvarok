//! Caché de espacio libre v1: un archivo por grupo de bloques, guardado en
//! el árbol raíz, con la lista de rangos libres del grupo.
//!
//! Se usa cuando el volumen no tiene árbol de espacio libre y la caché está
//! en uso (la generación de la caché del superbloque no es 0 ni «ninguna»),
//! o cuando se la activa con `activar_cache_espacio_v1` (lo que en Linux es
//! la opción de montaje `space_cache=v1`).
//!
//! Formato (I-034):
//! - Ítem cabecera en el árbol raíz, clave `(-11, 0, inicio del grupo)`:
//!   clave del nodo del archivo (17 bytes), generación, cantidad de entradas
//!   y cantidad de mapas de bits (41 bytes).
//! - El nodo vive en el árbol raíz (número de objeto del mismo contador que
//!   los subvolúmenes), con banderas sin suma, sin copia al escribir, sin
//!   compresión y preasignado, y una extensión de datos propia. Mide 16
//!   páginas de 4 KiB por cada 256 MiB del grupo (al menos 16).
//! - Contenido: al comienzo de la página 0, una suma CRC-32C por página; la
//!   de la página 0 cubre desde el final de esa lista. Después la generación
//!   (u64) y luego entradas de 17 bytes `{inicio, largo, tipo}` (tipo 1,
//!   extensión; 2, mapa de bits) que nunca cruzan de página. Los mapas de
//!   bits van después, una página entera cada uno, un bit por sector.
//! - Vale si la generación de la cabecera, la del nodo y la del contenido
//!   coinciden, y la del superbloque para la caché es la del volumen. Como
//!   el archivo se reescribe en su lugar, si la confirmación no termina la
//!   generación del contenido ya no coincide con la de la cabecera
//!   confirmada y la caché vieja no se cree.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::espacio::agregar_rango;
use crate::formato::*;
use crate::referencias::Backref;
use crate::sumas::crc32c;
use crate::{AparatoBloques, ErrorArchivos, Volumen};

type R<T> = Result<T, ErrorArchivos>;

const PAGINA: u64 = 4096;
const ENTRADA: usize = 17;
const CABECERA: usize = 41;
const TIPO_EXTENSION: u8 = 1;
const TIPO_MAPA: u8 = 2;
const MIB: u64 = 1024 * 1024;

/// Lo que dice la caché v1 de un grupo.
pub(crate) enum CacheGrupo {
    /// No hay caché, o está invalidada a propósito (sin entradas).
    Ninguna,
    /// La caché vale y estos son sus rangos libres.
    Rangos(BTreeMap<u64, u64>),
    /// La caché está mal: por qué.
    Mal(String),
}

impl<B: AparatoBloques> Volumen<B> {
    /// Si se lleva la caché v1 al confirmar.
    pub(crate) fn cache_v1_activa(&self) -> bool {
        if self.arbol_libre {
            return false;
        }
        if self.cache_v1 {
            return true;
        }
        let g = u64_en(&self.sb.bytes, sb::GEN_CACHE);
        g != 0 && g != u64::MAX
    }

    /// Empieza a llevar la caché de espacio libre v1 (lo que en Linux hace
    /// montar con `space_cache=v1`): en la próxima confirmación se escribe
    /// la de todos los grupos. Un volumen con árbol de espacio libre no la
    /// usa.
    pub fn activar_cache_espacio_v1(&mut self) -> Result<(), ErrorArchivos> {
        self.comprobar_escritura()?;
        if self.arbol_libre {
            return Err(ErrorArchivos::NoSoportado);
        }
        self.cache_v1 = true;
        self.operacion(&mut |v| {
            v.empezar()?;
            for g in v.grupos.values_mut() {
                g.libre_sucio = true;
            }
            Ok(())
        })
    }

    fn clave_cabecera(inicio: u64) -> Clave {
        Clave::nueva(objeto::ESPACIO_LIBRE, 0, inicio)
    }

    /// El nodo y la extensión del archivo de caché de un grupo, si están y
    /// sirven: `(nodo, inicio en disco, largo)`.
    fn archivo_cache(&mut self, inicio: u64) -> R<Option<(u64, u64, u64)>> {
        let cab = match self.item(objeto::ARBOL_RAIZ, Self::clave_cabecera(inicio))? {
            Some(c) if c.len() >= CABECERA => c,
            _ => return Ok(None),
        };
        let ino = u64_en(&cab, 0);
        if self.item(objeto::ARBOL_RAIZ, Clave::nueva(ino, tipo::INODO, 0))?.is_none() {
            return Ok(None);
        }
        let ext = match self.item(objeto::ARBOL_RAIZ, Clave::nueva(ino, tipo::DATOS, 0))? {
            Some(d) => match ExtensionArchivo::leer(&d) {
                Some(e) if e.tiene_disco() && e.compresion == 0 && e.desplazamiento == 0 => e,
                _ => return Ok(None),
            },
            None => return Ok(None),
        };
        Ok(Some((ino, ext.disco, ext.bytes_disco)))
    }

    /// Quita la caché de un grupo: cabecera, nodo, extensión y su
    /// referencia.
    pub(crate) fn quitar_cache_v1(&mut self, inicio: u64) -> R<()> {
        let cab = match self.item(objeto::ARBOL_RAIZ, Self::clave_cabecera(inicio))? {
            Some(c) => c,
            None => return Ok(()),
        };
        self.borrar_item(objeto::ARBOL_RAIZ, &Self::clave_cabecera(inicio))?;
        if cab.len() < CABECERA {
            return Ok(());
        }
        let ino = u64_en(&cab, 0);
        if let Some(d) = self.item(objeto::ARBOL_RAIZ, Clave::nueva(ino, tipo::DATOS, 0))? {
            if let Some(e) = ExtensionArchivo::leer(&d) {
                if e.tiene_disco() {
                    self.ref_cambiar(e.disco, e.bytes_disco, false, 0, Backref::Datos(objeto::ARBOL_RAIZ, ino, 0), -1, false);
                }
            }
            self.borrar_item(objeto::ARBOL_RAIZ, &Clave::nueva(ino, tipo::DATOS, 0))?;
        }
        self.borrar_item(objeto::ARBOL_RAIZ, &Clave::nueva(ino, tipo::INODO, 0))?;
        Ok(())
    }

    /// Escribe la caché de un grupo con su espacio libre al confirmar.
    pub(crate) fn escribir_cache_v1(&mut self, inicio: u64) -> R<()> {
        let t = self.trans;
        let largo = self.grupos[&inicio].largo;
        let paginas = (largo / (256 * MIB)).max(1) * 16;
        let tam = paginas * PAGINA;
        // El archivo: el que hay si sirve, si no uno nuevo.
        let (ino, disco) = match self.archivo_cache(inicio)? {
            Some((ino, disco, l)) if l == tam => (ino, disco),
            _ => {
                self.quitar_cache_v1(inicio)?;
                let ino = self.nuevo_id_subvol()?;
                let (disco, _) = self.asignar(grupo::DATOS, tam, self.sector, tam)?;
                let ext = ExtensionArchivo {
                    generacion: t,
                    bytes_ram: tam,
                    compresion: 0,
                    cifrado: 0,
                    otra_codificacion: 0,
                    tipo: tipo_extension::NORMAL,
                    disco,
                    bytes_disco: tam,
                    desplazamiento: 0,
                    bytes: tam,
                };
                self.insertar_item(objeto::ARBOL_RAIZ, Clave::nueva(ino, tipo::DATOS, 0), &ext.a_bytes())?;
                self.ref_cambiar(disco, tam, false, 0, Backref::Datos(objeto::ARBOL_RAIZ, ino, 0), 1, true);
                let nodo = Inodo {
                    generacion: t,
                    transid: t,
                    tamano: tam,
                    nbytes: tam,
                    grupo_bloques: 0,
                    enlaces: 1,
                    uid: 0,
                    gid: 0,
                    modo: modo::ARCHIVO | 0o600,
                    rdev: 0,
                    banderas: bandera_nodo::SIN_SUMA | bandera_nodo::SIN_COW | bandera_nodo::SIN_COMPRIMIR | bandera_nodo::PREASIGNADO,
                    secuencia: 0,
                    acceso: (0, 0),
                    cambio: (0, 0),
                    modificacion: (0, 0),
                    creacion: (0, 0),
                };
                self.insertar_item(objeto::ARBOL_RAIZ, Clave::nueva(ino, tipo::INODO, 0), &nodo.a_bytes())?;
                let mut cab = vec![0u8; CABECERA];
                Clave::nueva(ino, tipo::INODO, 0).escribir(&mut cab, 0);
                self.insertar_item(objeto::ARBOL_RAIZ, Self::clave_cabecera(inicio), &cab)?;
                (ino, disco)
            }
        };
        // El contenido.
        let libre = self.libre_para_escribir(inicio);
        let mut buf = vec![0u8; tam as usize];
        let inicio_datos = 4 * paginas as usize;
        poner_u64(&mut buf, inicio_datos, t);
        let mut pos = inicio_datos + 8;
        let mut entradas = 0u64;
        let mut cabe = true;
        for (&a, &l) in &libre {
            if pos % PAGINA as usize + ENTRADA > PAGINA as usize {
                pos = (pos / PAGINA as usize + 1) * PAGINA as usize;
            }
            if pos + ENTRADA > buf.len() {
                cabe = false;
                break;
            }
            poner_u64(&mut buf, pos, a);
            poner_u64(&mut buf, pos + 8, l);
            buf[pos + 16] = TIPO_EXTENSION;
            pos += ENTRADA;
            entradas += 1;
        }
        if !cabe {
            // No cabe: se deja sin entradas, que es «sin caché» y hace que
            // el espacio libre se vuelva a calcular del árbol de
            // extensiones.
            buf[inicio_datos + 8..].fill(0);
            entradas = 0;
            self.avisos.push(format!(
                "la caché de espacio libre del grupo en {:#x} no alcanza para sus {} rangos libres; queda sin entradas",
                inicio,
                libre.len()
            ));
        }
        for p in 0..paginas as usize {
            let desde = if p == 0 { inicio_datos } else { p * PAGINA as usize };
            let crc = crc32c(&buf[desde..(p + 1) * PAGINA as usize]);
            poner_u32(&mut buf, 4 * p, crc);
        }
        self.escribir_logico(disco, &buf)?;
        // El nodo y la cabecera con la generación nueva.
        self.modificar_item(objeto::ARBOL_RAIZ, Clave::nueva(ino, tipo::INODO, 0), &mut |d| {
            if d.len() >= 16 {
                poner_u64(d, 0, t);
                poner_u64(d, 8, t);
            }
        })?;
        self.modificar_item(objeto::ARBOL_RAIZ, Self::clave_cabecera(inicio), &mut |d| {
            if d.len() >= CABECERA {
                poner_u64(d, 17, t);
                poner_u64(d, 25, entradas);
                poner_u64(d, 33, 0);
            }
        })?;
        Ok(())
    }

    /// Lee la caché v1 de un grupo y la valida.
    pub(crate) fn leer_cache_v1(&mut self, inicio: u64) -> R<CacheGrupo> {
        let cab = match self.item(objeto::ARBOL_RAIZ, Self::clave_cabecera(inicio))? {
            Some(c) => c,
            None => return Ok(CacheGrupo::Ninguna),
        };
        if cab.len() < CABECERA {
            return Ok(CacheGrupo::Mal(format!("la cabecera mide {} bytes", cab.len())));
        }
        let generacion_cab = u64_en(&cab, 17);
        let entradas = u64_en(&cab, 25);
        let mapas = u64_en(&cab, 33);
        if entradas == 0 && mapas == 0 {
            return Ok(CacheGrupo::Ninguna);
        }
        let (ino, disco, tam) = match self.archivo_cache(inicio)? {
            Some(x) => x,
            None => return Ok(CacheGrupo::Mal("la cabecera apunta a un nodo sin archivo".into())),
        };
        let nodo = match self.item(objeto::ARBOL_RAIZ, Clave::nueva(ino, tipo::INODO, 0))? {
            Some(d) if d.len() >= TAMANO_INODO => Inodo::leer(&d),
            _ => return Ok(CacheGrupo::Mal(format!("el nodo {} del archivo está mal", ino))),
        };
        if nodo.generacion != generacion_cab {
            return Ok(CacheGrupo::Mal(format!("el nodo tiene la generación {} y la cabecera la {}", nodo.generacion, generacion_cab)));
        }
        let paginas = (nodo.tamano.min(tam) / PAGINA) as usize;
        if paginas == 0 || 4 * paginas + 8 > PAGINA as usize {
            return Ok(CacheGrupo::Mal(format!("el archivo mide {} bytes", nodo.tamano)));
        }
        let mut buf = vec![0u8; paginas * PAGINA as usize];
        self.leer_logico_copia(disco, &mut buf, 0)?;
        for p in 0..paginas {
            let desde = if p == 0 { 4 * paginas } else { p * PAGINA as usize };
            let crc = crc32c(&buf[desde..(p + 1) * PAGINA as usize]);
            if crc != u32_en(&buf, 4 * p) {
                return Ok(CacheGrupo::Mal(format!("la suma de la página {} no coincide", p)));
            }
        }
        let gen_archivo = u64_en(&buf, 4 * paginas);
        if gen_archivo != generacion_cab {
            return Ok(CacheGrupo::Mal(format!("el contenido tiene la generación {} y la cabecera la {}", gen_archivo, generacion_cab)));
        }
        let mut rangos = BTreeMap::new();
        let mut pos = 4 * paginas + 8;
        let mut con_mapa: Vec<u64> = Vec::new();
        for _ in 0..entradas {
            if pos % PAGINA as usize + ENTRADA > PAGINA as usize {
                pos = (pos / PAGINA as usize + 1) * PAGINA as usize;
            }
            if pos + ENTRADA > buf.len() {
                return Ok(CacheGrupo::Mal(format!("{} entradas no caben en el archivo", entradas)));
            }
            let a = u64_en(&buf, pos);
            let l = u64_en(&buf, pos + 8);
            match buf[pos + 16] {
                TIPO_EXTENSION => agregar_rango(&mut rangos, a, l),
                TIPO_MAPA => con_mapa.push(a),
                x => return Ok(CacheGrupo::Mal(format!("entrada de tipo {}", x))),
            }
            pos += ENTRADA;
        }
        if con_mapa.len() as u64 != mapas {
            return Ok(CacheGrupo::Mal(format!("la cabecera dice {} mapas y las entradas {}", mapas, con_mapa.len())));
        }
        // Los mapas de bits: una página entera cada uno, después de las
        // entradas.
        let mut pagina = pos.div_ceil(PAGINA as usize);
        let sector = self.sector;
        for a in con_mapa {
            if pagina >= paginas {
                return Ok(CacheGrupo::Mal("los mapas de bits no caben en el archivo".into()));
            }
            let m = &buf[pagina * PAGINA as usize..(pagina + 1) * PAGINA as usize];
            for (i, &b) in m.iter().enumerate() {
                if b == 0 {
                    continue;
                }
                for bit in 0..8 {
                    if b & (1 << bit) != 0 {
                        agregar_rango(&mut rangos, a + (i as u64 * 8 + bit) * sector, sector);
                    }
                }
            }
            pagina += 1;
        }
        Ok(CacheGrupo::Rangos(rangos))
    }
}
