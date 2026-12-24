//! Sistema de archivos Btrfs en modo usuario, sobre cualquier aparato de
//! bloques (`comun::bloques`), con la interfaz general de
//! `comun::archivos` (`SistemaArchivos`).
//!
//! Lee y escribe el formato de Btrfs en uno o varios aparatos (todos los
//! perfiles, con conversión entre ellos, y agregar, quitar y achicar
//! aparatos): árboles B con copia al escribir, chunks, grupos de bloques,
//! árbol de extensiones con sus referencias, sumas de comprobación (crc32c,
//! xxhash64, sha256 y blake2b), subvolúmenes e instantáneas, extensiones en
//! línea, compartidas, dispersas y comprimidas (zlib, lzo y zstd), directorios
//! con sus índices, enlaces duros y simbólicos, atributos extendidos, árbol de
//! espacio libre y caché v1, cuotas (con límites y cuotas simples), registro
//! de árbol, y confirmación de transacciones en el orden que deja la
//! generación anterior completa ante un corte de luz.
//!
//! Lo que no sabe escribir sin riesgo lo monta de solo lectura y lo dice
//! (`Volumen::motivo_solo_lectura`). Cuando encuentra el volumen dañado lo
//! dice completo (`Volumen::ultimo_dano`) y deja de escribir.
//!
//! Detalles del formato y de las decisiones de esta pieza: declaración
//! `btrfs` y la investigación I-034.

#![no_std]

extern crate alloc;

mod arbol;
mod comprobar;
pub mod comprimir;
mod datos;
mod espacio;
pub mod formato;
pub mod lzo;
mod mapa;
mod nodos;
mod paridad;
mod cache_libre;
mod cuotas;
mod registro;
pub mod balance;
mod aparatos;
mod referencias;
mod subvolumenes;
pub mod sumas;
mod transaccion;
pub use ::compresion::{zlib, zstd};

use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

pub use comun::archivos::*;
pub use comun::bloques::{AparatoBloques, DiscoMemoria, ErrorBloques};

pub use comprobar::Revision;
pub use balance::InformeBalance;
pub use aparatos::{AparatoRechazado, FalloBalance, InfoAparato, Perfil};
pub use espacio::InfoGrupo;
pub use subvolumenes::InfoSubvolumen;
pub use sumas::TipoSuma;

use formato::*;
use mapa::Chunk;
use referencias::RefAcumulada;

pub(crate) type R<T> = Result<T, ErrorArchivos>;

/// Bits del número de nodo que llevan el número de nodo de Btrfs; los de
/// arriba llevan el subvolumen (ver `Volumen::nodo_de`).
pub(crate) const BITS_NODO: u32 = 40;
pub(crate) const MASCARA_NODO: u64 = (1 << BITS_NODO) - 1;

/// Bloques limpios que se guardan en memoria.
const CACHE_LIMPIOS: usize = 4096;
/// Bloques sucios a partir de los cuales una operación confirma la
/// transacción al terminar.
pub(crate) const SUCIOS_PARA_CONFIRMAR: usize = 2048;

/// Un árbol conocido: dónde está su raíz y, salvo el árbol raíz y el de
/// chunks (que viven en el superbloque), su ítem en el árbol raíz.
#[derive(Clone, Debug)]
pub(crate) struct Raiz {
    pub id: u64,
    pub bytenr: u64,
    pub nivel: u8,
    /// Clave y bytes del ítem raíz.
    pub clave_item: Clave,
    pub item: Vec<u8>,
    /// El ítem cambió y hay que reescribirlo al confirmar.
    pub sucia: bool,
}

impl Raiz {
    pub fn ultima_instantanea(&self) -> u64 {
        if self.item.len() >= raiz::TAMANO_VIEJO { u64_en(&self.item, raiz::ULTIMA_INSTANTANEA) } else { 0 }
    }
    pub fn banderas(&self) -> u64 {
        if self.item.len() >= raiz::TAMANO_VIEJO { u64_en(&self.item, raiz::BANDERAS) } else { 0 }
    }
    pub fn dir_raiz(&self) -> u64 {
        if self.item.len() >= raiz::TAMANO_VIEJO { u64_en(&self.item, raiz::DIR_RAIZ) } else { 0 }
    }
    pub fn refs(&self) -> u32 {
        if self.item.len() >= raiz::TAMANO_VIEJO { u32_en(&self.item, raiz::REFS) } else { 0 }
    }
}

/// Un grupo de bloques y lo que se sabe de su espacio.
#[derive(Clone, Debug)]
pub(crate) struct Grupo {
    pub inicio: u64,
    pub largo: u64,
    pub banderas: u64,
    pub usado: u64,
    /// Rangos libres `inicio → largo` (sin los fijados ni las copias del
    /// superbloque). Vacío hasta que se cargan los mapas.
    pub libres: BTreeMap<u64, u64>,
    /// `libres` ya tiene el espacio libre del grupo (leído del árbol de
    /// espacio libre o de la caché v1 al montar, o calculado del árbol de
    /// extensiones).
    pub libres_listos: bool,
    /// De dónde salió `libres` (vacío si todavía no se cargó).
    pub origen_libre: &'static str,
    /// El ítem del grupo cambió.
    pub item_sucio: bool,
    /// Su espacio cambió y hay que reescribir el árbol de espacio libre.
    pub libre_sucio: bool,
}

impl Grupo {
    pub fn fin(&self) -> u64 {
        self.inicio + self.largo
    }
}

/// Lo que se le dice a quien intentó montar y no pudo.
pub struct FalloMontaje<B> {
    pub error: ErrorArchivos,
    /// Por qué, completo.
    pub motivo: String,
    /// El aparato, para que quien llamó no lo pierda.
    pub aparato: B,
    /// Los demás aparatos que se dieron (montaje de varios aparatos).
    pub otros: Vec<B>,
}

/// Un volumen Btrfs montado.
pub struct Volumen<B: AparatoBloques> {
    /// El aparato cuyo superbloque se usa.
    pub(crate) aparato: B,
    /// Los demás aparatos del volumen que están, por número de aparato.
    pub(crate) otros: BTreeMap<u64, B>,
    /// Aparatos que se dieron y no son de este volumen o están atrasados.
    pub(crate) sobrantes: Vec<B>,
    /// El uuid de cada aparato que está, según su propio superbloque.
    pub(crate) uuid_presentes: BTreeMap<u64, [u8; 16]>,
    /// Ítem de cada aparato del volumen (del árbol de chunks), con sus bytes
    /// usados al día.
    pub(crate) items_aparato: BTreeMap<u64, Vec<u8>>,
    /// El último superbloque confirmado.
    pub(crate) sb: Superbloque,
    pub(crate) nodo: usize,
    pub(crate) sector: u64,
    pub(crate) suma: TipoSuma,
    pub(crate) fsid_bloques: [u8; 16],
    pub(crate) uuid_chunks: [u8; 16],
    pub(crate) aparato_id: u64,
    pub(crate) chunks: BTreeMap<u64, Chunk>,
    pub(crate) solo_lectura: bool,
    pub(crate) motivo_solo_lectura: Option<String>,
    pub(crate) no_acceso: bool,
    pub(crate) ahora: Tiempo,
    pub(crate) raices: BTreeMap<u64, Raiz>,
    pub(crate) cache: BTreeMap<u64, Rc<Vec<u8>>>,
    pub(crate) orden_cache: VecDeque<u64>,
    pub(crate) sucios: BTreeSet<u64>,
    /// Generación de la transacción abierta; 0 si no hay.
    pub(crate) trans: u64,
    pub(crate) refs: BTreeMap<u64, RefAcumulada>,
    pub(crate) grupos: BTreeMap<u64, Grupo>,
    pub(crate) mapas_listos: bool,
    /// Rangos liberados en esta transacción: no se reusan hasta confirmar.
    pub(crate) fijados: BTreeMap<u64, u64>,
    pub(crate) cursor: [u64; 3],
    /// El arreglo de chunks del sistema nuevo, si cambió en la transacción.
    pub(crate) arreglo_nuevo: Option<Vec<u8>>,
    /// Se está confirmando: puede usarse la reserva de metadatos.
    pub(crate) en_confirmacion: bool,
    /// Se está creando un chunk (para no anidar la creación).
    pub(crate) creando_chunk: bool,
    pub(crate) chunks_cambiados: bool,
    pub(crate) bytes_usados: u64,
    /// Rangos físicos usados por extensiones de aparato, por aparato
    /// (cargados al necesitar un chunk nuevo).
    pub(crate) fisicos_usados: Option<BTreeMap<u64, BTreeMap<u64, u64>>>,
    /// Subvolúmenes con número asignado: índice → id del árbol.
    pub(crate) subvols: Vec<u64>,
    pub(crate) indice_subvol: BTreeMap<u64, u64>,
    pub(crate) raiz_montaje: (u64, u64),
    pub(crate) subdirs: BTreeMap<(u64, u64), u32>,
    pub(crate) proximo_nodo: BTreeMap<u64, u64>,
    pub(crate) proximo_indice: BTreeMap<(u64, u64), u64>,
    pub(crate) dano: Option<String>,
    pub(crate) descomprimida: Option<(u64, u8, Rc<Vec<u8>>)>,
    pub(crate) cambio_en_operacion: bool,
    pub(crate) uuid_al_dia: bool,
    /// Si las cuotas por grupos están activas, si hay que contarlas de
    /// cero en la próxima confirmación, y lo que la transacción tocó.
    pub(crate) cuotas_activas: bool,
    pub(crate) cuotas_recontar: bool,
    pub(crate) cuotas_tocadas: BTreeMap<u64, cuotas::Tocada>,
    /// Cuotas simples (squota): la generación desde la que cuentan.
    pub(crate) cuotas_simples: Option<u64>,
    /// Cuotas simples: lo que cada subvolumen dueño gana o pierde en la
    /// transacción.
    pub(crate) cuotas_deltas: BTreeMap<u64, i64>,
    /// Bytes reservados en la transacción por grupo de cuota (para los
    /// límites).
    pub(crate) cuotas_reservadas: BTreeMap<u64, u64>,
    pub(crate) arbol_libre: bool,
    /// Si se pidió llevar la caché de espacio libre v1.
    pub(crate) cache_v1: bool,
    /// Grupos en los que no se asigna nada (se están reubicando).
    pub(crate) cerrados: BTreeSet<u64>,
    /// Nodos sincronizados con registro de árbol en esta transacción.
    pub(crate) registrados: BTreeSet<(u64, u64)>,
    pub(crate) subvols_borrados: BTreeSet<u64>,
    pub(crate) contador_uuid: u64,
    /// Transacciones confirmadas desde que se montó.
    pub(crate) confirmaciones: u64,
    /// Avisos de lo que se encontró mal y se pudo salvar (una copia dañada
    /// leída de la otra, por ejemplo).
    pub(crate) avisos: Vec<String>,
    /// Directorios vacíos que están en lugar de un subvolumen que no se
    /// copió en una instantánea. Cada uno es un subvolumen «virtual» propio
    /// (id con el bit 63 encendido) para que su `..` sea exacto aunque el
    /// mismo subvolumen falte en varias copias: id virtual → (subvolumen que
    /// falta, subvolumen y directorio donde está la entrada).
    pub(crate) vacios: BTreeMap<u64, (u64, u64, u64)>,
    pub(crate) vacio_de: BTreeMap<(u64, u64, u64), u64>,
    /// Algoritmo con que se comprime lo que se escribe en todo el volumen
    /// (como la opción de montaje `compress`), si se comprime.
    pub(crate) compresion: Option<u8>,
    /// Características incompatibles que lo escrito agrega (LZO, ZSTD).
    pub(crate) incompat_nuevas: u64,
    /// Características incompatibles que dejan de usarse (RAID5/6 o
    /// RAID1C3/4 cuando ya no queda ningún chunk con ese perfil).
    pub(crate) incompat_quitadas: u64,
    /// Perfil con que se crean los chunks nuevos de cada tipo mientras se
    /// convierte (tipo → bits del perfil).
    pub(crate) perfil_destino: BTreeMap<u64, u64>,
    /// Hasta dónde se puede usar cada aparato al crear chunks (al achicarlo
    /// o quitarlo).
    pub(crate) limite_aparato: BTreeMap<u64, u64>,
    /// Bytes del volumen y cantidad de aparatos que van al superbloque.
    pub(crate) total_bytes: u64,
    pub(crate) num_aparatos: u64,
}

/// Algoritmo de compresión al escribir.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Compresion {
    Zlib,
    Lzo,
    Zstd,
}

impl Compresion {
    pub(crate) fn codigo(self) -> u8 {
        match self {
            Compresion::Zlib => compresion::ZLIB,
            Compresion::Lzo => compresion::LZO,
            Compresion::Zstd => compresion::ZSTD,
        }
    }
}

// ---------------------------------------------------------------------------
// Reconocer y montar
// ---------------------------------------------------------------------------

/// Lee bytes del aparato desde una posición cualquiera (a bloques enteros
/// por debajo).
fn leer_aparato<B: AparatoBloques>(aparato: &mut B, pos: u64, destino: &mut [u8]) -> Result<(), ErrorBloques> {
    let tb = aparato.tamano_bloque() as u64;
    let primero = pos / tb;
    let ultimo = (pos + destino.len() as u64 + tb - 1) / tb;
    if pos % tb == 0 && destino.len() as u64 % tb == 0 {
        return aparato.leer(primero, destino);
    }
    let mut tmp = vec![0u8; ((ultimo - primero) * tb) as usize];
    aparato.leer(primero, &mut tmp)?;
    let o = (pos - primero * tb) as usize;
    destino.copy_from_slice(&tmp[o..o + destino.len()]);
    Ok(())
}

/// Si un superbloque leído es coherente; `Err` con el motivo si no.
fn validar_superbloque(s: &Superbloque, pos: u64) -> Result<TipoSuma, String> {
    if s.firma() != FIRMA {
        return Err(format!("superbloque en {:#x}: falta la firma «_BHRfS_M»", pos));
    }
    let suma = TipoSuma::desde_codigo(s.tipo_suma())
        .ok_or_else(|| format!("superbloque en {:#x}: tipo de suma {} desconocido", pos, s.tipo_suma()))?;
    let calculada = suma.calcular(&s.bytes[32..TAMANO_SUPER]);
    let n = suma.tamano();
    if calculada[..n] != s.bytes[..n] {
        return Err(format!(
            "superbloque en {:#x}: la suma {} no coincide (guardada {:02x?}, calculada {:02x?})",
            pos,
            suma.nombre(),
            &s.bytes[..n],
            &calculada[..n]
        ));
    }
    if s.bytenr() != pos {
        return Err(format!("superbloque en {:#x}: dice estar en {:#x}", pos, s.bytenr()));
    }
    let sector = s.sector();
    let nodo = s.nodo();
    if !sector.is_power_of_two() || !(4096..=65536).contains(&sector) {
        return Err(format!("superbloque en {:#x}: tamaño de sector {} inválido", pos, sector));
    }
    if !nodo.is_power_of_two() || nodo < sector || nodo > 65536 {
        return Err(format!("superbloque en {:#x}: tamaño de nodo {} inválido (sector {})", pos, nodo, sector));
    }
    if s.largo_arreglo() as usize > ARREGLO_SISTEMA {
        return Err(format!("superbloque en {:#x}: arreglo de chunks del sistema de {} bytes", pos, s.largo_arreglo()));
    }
    if s.raiz() % sector as u64 != 0 || s.raiz_chunks() % sector as u64 != 0 {
        return Err(format!("superbloque en {:#x}: raíces que no están alineadas al sector", pos));
    }
    if s.nivel_raiz() >= NIVELES_MAXIMOS || s.nivel_chunks() >= NIVELES_MAXIMOS {
        return Err(format!("superbloque en {:#x}: nivel de raíz imposible", pos));
    }
    Ok(suma)
}

fn leer_superbloque<B: AparatoBloques>(aparato: &mut B, pos: u64) -> Result<Superbloque, String> {
    let tb = aparato.tamano_bloque() as u64;
    let total = aparato.cantidad_bloques() * tb;
    if pos + TAMANO_SUPER as u64 > total {
        return Err(format!("el aparato ({} bytes) no llega al superbloque en {:#x}", total, pos));
    }
    let mut b = vec![0u8; TAMANO_SUPER];
    leer_aparato(aparato, pos, &mut b).map_err(|e| format!("no se pudo leer el superbloque en {:#x}: {:?}", pos, e))?;
    Ok(Superbloque::nuevo(b))
}

/// Si el aparato tiene un volumen Btrfs: firma, suma y campos básicos del
/// superbloque principal. Solo lee.
pub fn reconocer<B: AparatoBloques>(aparato: &mut B) -> bool {
    let tb = aparato.tamano_bloque();
    if tb == 0 || tb > 65536 || !tb.is_power_of_two() {
        return false;
    }
    match leer_superbloque(aparato, SUPER_PRINCIPAL) {
        Ok(s) => validar_superbloque(&s, SUPER_PRINCIPAL).is_ok(),
        Err(_) => false,
    }
}

/// Monta el volumen (contrato de `comun::archivos`).
pub fn montar<B: AparatoBloques>(aparato: B, opciones: OpcionesMontaje) -> Result<Volumen<B>, ErrorArchivos> {
    montar_explicado(aparato, opciones).map_err(|f| f.error)
}

/// Como `montar`, y si no puede devuelve también el motivo completo y el
/// aparato.
pub fn montar_explicado<B: AparatoBloques>(aparato: B, opciones: OpcionesMontaje) -> Result<Volumen<B>, FalloMontaje<B>> {
    montar_interno(aparato, Vec::new(), opciones)
}

/// Monta un volumen de varios aparatos. Se usa el superbloque del aparato de
/// generación más alta; los que no son del volumen o están atrasados quedan
/// aparte (`Volumen::avisos` lo dice) y se devuelven con `en_aparatos`. Si
/// falta algún aparato del volumen pero todo se puede leer (copias o
/// paridad), se monta de solo lectura diciendo cuál falta.
pub fn montar_aparatos<B: AparatoBloques>(
    principal: B,
    otros: Vec<B>,
    opciones: OpcionesMontaje,
) -> Result<Volumen<B>, FalloMontaje<B>> {
    let mut todos: Vec<B> = Vec::with_capacity(otros.len() + 1);
    todos.push(principal);
    todos.extend(otros);
    // El de generación más alta manda.
    let mut mejor = 0usize;
    let mut gen_mejor = 0u64;
    for (i, a) in todos.iter_mut().enumerate() {
        if let Ok(s) = leer_superbloque(a, SUPER_PRINCIPAL) {
            if validar_superbloque(&s, SUPER_PRINCIPAL).is_ok() && s.generacion() > gen_mejor {
                gen_mejor = s.generacion();
                mejor = i;
            }
        }
    }
    let principal = todos.remove(mejor);
    montar_interno(principal, todos, opciones)
}

fn montar_interno<B: AparatoBloques>(
    mut aparato: B,
    otros: Vec<B>,
    opciones: OpcionesMontaje,
) -> Result<Volumen<B>, FalloMontaje<B>> {
    let tb = aparato.tamano_bloque();
    if tb == 0 || tb > 4096 || !tb.is_power_of_two() {
        return Err(FalloMontaje {
            error: ErrorArchivos::NoSoportado,
            motivo: format!("bloques del aparato de {} bytes: Btrfs necesita bloques de a lo sumo 4096", tb),
            aparato,
            otros,
        });
    }
    let mut motivo_ro: Option<String> = None;
    let sb = match leer_superbloque(&mut aparato, SUPER_PRINCIPAL).and_then(|s| validar_superbloque(&s, SUPER_PRINCIPAL).map(|_| s)) {
        Ok(s) => s,
        Err(m) => {
            // El principal está mal: se busca una copia buena, y si la hay se
            // monta de solo lectura (nunca se escribe sobre lo dañado).
            let mut elegido = None;
            for &pos in &SUPER_COPIAS[1..] {
                if let Ok(s) = leer_superbloque(&mut aparato, pos) {
                    if validar_superbloque(&s, pos).is_ok() {
                        let mejor = match &elegido {
                            Some((_, e)) => {
                                let e: &Superbloque = e;
                                s.generacion() > e.generacion()
                            }
                            None => true,
                        };
                        if mejor {
                            elegido = Some((pos, s));
                        }
                    }
                }
            }
            match elegido {
                Some((pos, s)) => {
                    motivo_ro = Some(format!("{}; se usa la copia del superbloque en {:#x}", m, pos));
                    s
                }
                None => {
                    return Err(FalloMontaje {
                        error: ErrorArchivos::Corrupto { texto: "superbloque de Btrfs dañado o ausente", numero: SUPER_PRINCIPAL },
                        motivo: m,
                        aparato,
                        otros,
                    });
                }
            }
        }
    };
    let incompat = sb.incompat();
    let desconocidas = incompat & !incompatible::CONOCIDAS_LECTURA;
    if desconocidas != 0 {
        return Err(FalloMontaje {
            error: ErrorArchivos::NoSoportado,
            motivo: format!("características incompatibles que esta pieza no sabe leer: {:#x}", desconocidas),
            aparato,
            otros,
        });
    }
    if incompat & (incompatible::ARBOL_EXTENSIONES_V2 | incompatible::ARBOL_FRANJAS_RAID) != 0 {
        return Err(FalloMontaje {
            error: ErrorArchivos::NoSoportado,
            motivo: "el volumen usa el árbol de extensiones v2 o el árbol de franjas RAID".into(),
            aparato,
            otros,
        });
    }
    // Los demás aparatos: del mismo volumen y de la misma generación.
    let mut avisos = Vec::new();
    let mut mapa_otros: BTreeMap<u64, B> = BTreeMap::new();
    let mut uuid_presentes: BTreeMap<u64, [u8; 16]> = BTreeMap::new();
    uuid_presentes.insert(sb.aparato_id(), sb.aparato_uuid());
    let mut sobrantes = Vec::new();
    for mut a in otros {
        let tb_a = a.tamano_bloque();
        let s = if tb_a == 0 || tb_a > 4096 || !tb_a.is_power_of_two() {
            Err(format!("bloques de {} bytes", tb_a))
        } else {
            leer_superbloque(&mut a, SUPER_PRINCIPAL).and_then(|s| validar_superbloque(&s, SUPER_PRINCIPAL).map(|_| s))
        };
        match s {
            Ok(s) if s.fsid() != sb.fsid() => {
                avisos.push(format!("un aparato dado es de otro volumen (fsid {:02x?}); no se usa", s.fsid()));
                sobrantes.push(a);
            }
            Ok(s) if s.generacion() != sb.generacion() => {
                avisos.push(format!(
                    "el aparato {} tiene la generación {} y el volumen la {}; está atrasado y no se usa",
                    s.aparato_id(),
                    s.generacion(),
                    sb.generacion()
                ));
                sobrantes.push(a);
            }
            Ok(s) if s.aparato_id() == sb.aparato_id() || mapa_otros.contains_key(&s.aparato_id()) => {
                avisos.push(format!("el aparato {} se dio dos veces; se usa una", s.aparato_id()));
                sobrantes.push(a);
            }
            Ok(s) => {
                uuid_presentes.insert(s.aparato_id(), s.aparato_uuid());
                mapa_otros.insert(s.aparato_id(), a);
            }
            Err(m) => {
                avisos.push(format!("un aparato dado no tiene un superbloque de Btrfs bueno ({}); no se usa", m));
                sobrantes.push(a);
            }
        }
    }
    let suma = TipoSuma::desde_codigo(sb.tipo_suma()).unwrap_or(TipoSuma::Crc32c);
    let mut v = Volumen {
        aparato,
        otros: mapa_otros,
        sobrantes,
        uuid_presentes,
        items_aparato: BTreeMap::new(),
        nodo: sb.nodo() as usize,
        sector: sb.sector() as u64,
        suma,
        fsid_bloques: sb.fsid_bloques(),
        uuid_chunks: [0; 16],
        aparato_id: sb.aparato_id(),
        chunks: BTreeMap::new(),
        solo_lectura: opciones.solo_lectura,
        motivo_solo_lectura: None,
        no_acceso: opciones.no_actualizar_acceso,
        ahora: Tiempo::ORIGEN,
        raices: BTreeMap::new(),
        cache: BTreeMap::new(),
        orden_cache: VecDeque::new(),
        sucios: BTreeSet::new(),
        trans: 0,
        refs: BTreeMap::new(),
        grupos: BTreeMap::new(),
        mapas_listos: false,
        fijados: BTreeMap::new(),
        cursor: [0; 3],
        arreglo_nuevo: None,
        en_confirmacion: false,
        creando_chunk: false,
        chunks_cambiados: false,
        bytes_usados: sb.usados(),
        fisicos_usados: None,
        subvols: vec![0],
        indice_subvol: BTreeMap::new(),
        raiz_montaje: (objeto::ARBOL_FS, 256),
        subdirs: BTreeMap::new(),
        proximo_nodo: BTreeMap::new(),
        proximo_indice: BTreeMap::new(),
        dano: None,
        descomprimida: None,
        cambio_en_operacion: false,
        uuid_al_dia: false,
        cuotas_activas: false,
        cuotas_recontar: false,
        cuotas_tocadas: BTreeMap::new(),
        cuotas_simples: None,
        cuotas_deltas: BTreeMap::new(),
        cuotas_reservadas: BTreeMap::new(),
        arbol_libre: false,
        cache_v1: false,
        cerrados: BTreeSet::new(),
        registrados: BTreeSet::new(),
        subvols_borrados: BTreeSet::new(),
        contador_uuid: 0,
        confirmaciones: 0,
        avisos,
        vacios: BTreeMap::new(),
        vacio_de: BTreeMap::new(),
        compresion: None,
        incompat_nuevas: 0,
        incompat_quitadas: 0,
        perfil_destino: BTreeMap::new(),
        limite_aparato: BTreeMap::new(),
        total_bytes: sb.total(),
        num_aparatos: sb.aparatos(),
        sb,
    };
    if let Some(m) = motivo_ro {
        v.pasar_a_solo_lectura(m);
    }
    let algun_ro = v.aparato.solo_lectura() || v.otros.values().any(|a| a.solo_lectura());
    if algun_ro && !v.solo_lectura {
        v.pasar_a_solo_lectura("el aparato no admite escritura".into());
    }
    if let Err(e) = v.cargar_estado() {
        let motivo = v.dano.clone().unwrap_or_else(|| format!("{}", e));
        return Err(v.fallo(e, motivo));
    }
    if v.sb.raiz_log() != 0 {
        if v.solo_lectura {
            v.avisos.push("hay un registro de árbol (log) sin reproducir: en solo lectura no se reproduce y se lee lo último confirmado".into());
        } else if let Err(e) = v.reproducir_registro() {
            let motivo = v.dano.clone().unwrap_or_else(|| format!("al reproducir el registro de árbol: {}", e));
            return Err(v.fallo(e, motivo));
        }
    }
    if !v.solo_lectura {
        if let Err(e) = v.recoger_huerfanos_al_montar() {
            let motivo = v.dano.clone().unwrap_or_else(|| format!("al recoger los nodos huérfanos: {}", e));
            return Err(v.fallo(e, motivo));
        }
    }
    Ok(v)
}

impl<B: AparatoBloques> Volumen<B> {
    /// Carga todo lo que se lee al montar a partir del superbloque
    /// confirmado (`self.sb`). También sirve para volver atrás una
    /// transacción.
    pub(crate) fn cargar_estado(&mut self) -> R<()> {
        self.cache.clear();
        self.orden_cache.clear();
        self.sucios.clear();
        self.trans = 0;
        self.refs.clear();
        self.grupos.clear();
        self.mapas_listos = false;
        self.fijados.clear();
        self.raices.clear();
        self.subdirs.clear();
        self.proximo_nodo.clear();
        self.proximo_indice.clear();
        self.descomprimida = None;
        self.fisicos_usados = None;
        self.arreglo_nuevo = None;
        self.en_confirmacion = false;
        self.creando_chunk = false;
        self.chunks_cambiados = false;
        self.registrados.clear();
        self.bytes_usados = self.sb.usados();
        self.total_bytes = self.sb.total();
        self.num_aparatos = self.sb.aparatos();
        self.incompat_quitadas = 0;
        let sb = self.sb.clone();

        // Chunks del sistema, del superbloque.
        let arreglo = mapa::chunks_del_arreglo(sb.arreglo_sistema()).ok_or_else(|| {
            self.danado(
                "arreglo de chunks del sistema mal formado",
                0,
                format!("el arreglo de chunks del sistema del superbloque ({} bytes) no se puede leer", sb.largo_arreglo()),
            )
        })?;
        self.chunks.clear();
        for c in arreglo {
            self.chunks.insert(c.logico, c);
        }
        // Árbol de chunks.
        self.raices.insert(
            objeto::ARBOL_CHUNKS,
            Raiz {
                id: objeto::ARBOL_CHUNKS,
                bytenr: sb.raiz_chunks(),
                nivel: sb.nivel_chunks(),
                clave_item: Clave::MINIMA,
                item: Vec::new(),
                sucia: false,
            },
        );
        let raiz_chunks = self.bloque(sb.raiz_chunks(), Some(sb.nivel_chunks()), Some(sb.gen_chunks()))?;
        self.uuid_chunks = uuid_en(&raiz_chunks, cab::UUID_CHUNKS);
        drop(raiz_chunks);
        let mut chunks = Vec::new();
        let mut aparatos = Vec::new();
        self.recorrer(objeto::ARBOL_CHUNKS, Clave::MINIMA, &mut |k, d| {
            if k.tipo == tipo::CHUNK {
                chunks.push((k.desp, d.to_vec()));
            } else if k.tipo == tipo::APARATO {
                aparatos.push((k.desp, d.to_vec()));
            }
            true
        })?;
        for (logico, d) in chunks {
            let (c, _) = Chunk::leer(logico, &d).ok_or_else(|| {
                self.danado("chunk mal formado en el árbol de chunks", logico, format!("el chunk en {:#x} no se puede leer ({} bytes)", logico, d.len()))
            })?;
            self.chunks.insert(logico, c);
        }
        // Aparatos: cada uno de los que están debe ser el que dice el árbol
        // de chunks; los que faltan se dicen.
        self.items_aparato.clear();
        for (id, d) in aparatos {
            if d.len() < aparato::TAMANO {
                return Err(self.danado("ítem de aparato mal formado", id, format!("el ítem del aparato {} mide {} bytes", id, d.len())));
            }
            self.items_aparato.insert(id, d);
        }
        let presentes: Vec<(u64, [u8; 16])> = self.uuid_presentes.iter().map(|(&a, &u)| (a, u)).collect();
        for (id, uuid) in presentes {
            let item_uuid = match self.items_aparato.get(&id) {
                Some(d) => uuid_en(d, aparato::UUID),
                None => {
                    return Err(self.danado(
                        "el árbol de chunks no tiene un aparato dado",
                        id,
                        format!("no hay ítem (1, DEV_ITEM, {}) en el árbol de chunks", id),
                    ));
                }
            };
            if item_uuid != uuid {
                return Err(self.danado(
                    "un aparato no es el que dice el árbol de chunks",
                    id,
                    format!("el uuid del aparato {} en el árbol de chunks no coincide con el de su superbloque", id),
                ));
            }
            let total = u64_en(&self.items_aparato[&id], aparato::TOTAL);
            let mide = self.tamano_de(id);
            if total > mide {
                return Err(self.danado(
                    "un aparato es más chico que su parte del volumen",
                    id,
                    format!("el ítem del aparato {} dice {} bytes y el aparato mide {}", id, total, mide),
                ));
            }
        }
        let faltan: Vec<u64> = self.items_aparato.keys().copied().filter(|id| !self.presente(*id)).collect();
        // Cada chunk debe poder leerse con los aparatos que están.
        let mut problema: Option<(u64, String)> = None;
        for c in self.chunks.values() {
            let ausentes = c.franjas.iter().filter(|f| !self.presente(f.aparato)).count();
            if c.es_paridad() {
                if ausentes > c.franjas_paridad() {
                    problema = Some((
                        c.logico,
                        format!(
                            "el chunk en {:#x} ({}) tiene {} franjas en aparatos que faltan y su paridad cubre {}",
                            c.logico,
                            mapa::nombre_perfil(c.tipo),
                            ausentes,
                            c.franjas_paridad()
                        ),
                    ));
                    break;
                }
                continue;
            }
            for p in c.pedazos(c.logico, c.largo.min(c.largo_franja.max(1) * c.franjas.len() as u64)) {
                if !p.copias.iter().any(|(a, _)| self.presente(*a)) {
                    let falta = p.copias.first().map(|(a, _)| *a).unwrap_or(0);
                    problema = Some((
                        c.logico,
                        format!(
                            "el chunk en {:#x} ({}) solo vive en el aparato {}, que falta",
                            c.logico,
                            mapa::nombre_perfil(c.tipo),
                            falta
                        ),
                    ));
                    break;
                }
            }
            if problema.is_some() {
                break;
            }
        }
        if let Some((numero, detalle)) = problema {
            return Err(self.danado(
                "faltan aparatos del volumen",
                numero,
                format!("el volumen tiene {} aparatos y faltan {:?}: {}", sb.aparatos(), faltan, detalle),
            ));
        }
        if !faltan.is_empty() || (sb.aparatos() as usize) > self.items_aparato.len() {
            self.pasar_a_solo_lectura(format!(
                "volumen de {} aparatos al que le faltan {:?}: se lee con las copias y la paridad que hay y no se escribe",
                sb.aparatos(),
                faltan
            ));
        }

        // Árbol raíz y los árboles de siempre.
        self.raices.insert(
            objeto::ARBOL_RAIZ,
            Raiz { id: objeto::ARBOL_RAIZ, bytenr: sb.raiz(), nivel: sb.nivel_raiz(), clave_item: Clave::MINIMA, item: Vec::new(), sucia: false },
        );
        self.bloque(sb.raiz(), Some(sb.nivel_raiz()), Some(sb.generacion()))?;
        for id in [
            objeto::ARBOL_EXTENSIONES,
            objeto::ARBOL_APARATOS,
            objeto::ARBOL_FS,
            objeto::ARBOL_SUMAS,
            objeto::ARBOL_CUOTAS,
            objeto::ARBOL_UUID,
            objeto::ARBOL_LIBRE,
            objeto::ARBOL_GRUPOS,
        ] {
            self.cargar_raiz(id)?;
        }
        for id in [objeto::ARBOL_EXTENSIONES, objeto::ARBOL_APARATOS, objeto::ARBOL_FS] {
            if !self.raices.contains_key(&id) {
                return Err(self.danado("falta un árbol obligatorio en el árbol raíz", id, format!("no hay ítem raíz para el árbol {}", id)));
            }
        }
        let compat_ro = sb.compat_ro();
        if compat_ro & solo_lectura::ARBOL_GRUPOS != 0 && !self.raices.contains_key(&objeto::ARBOL_GRUPOS) {
            return Err(self.danado("falta el árbol de grupos de bloques", objeto::ARBOL_GRUPOS, "el superbloque dice que hay árbol de grupos y el árbol raíz no lo tiene".into()));
        }
        self.arbol_libre = compat_ro & solo_lectura::ARBOL_LIBRE != 0
            && compat_ro & solo_lectura::ARBOL_LIBRE_VALIDO != 0
            && self.raices.contains_key(&objeto::ARBOL_LIBRE);

        // Lo que no se sabe escribir sin riesgo.
        let incompat = sb.incompat();
        if !self.solo_lectura {
            let mut motivo: Option<String> = None;
            if incompat & !incompatible::CONOCIDAS_ESCRITURA != 0 {
                motivo = Some(format!(
                    "características incompatibles que esta pieza no sabe escribir: {:#x}",
                    incompat & !incompatible::CONOCIDAS_ESCRITURA
                ));
            } else if compat_ro & !solo_lectura::CONOCIDAS != 0 {
                motivo = Some(format!(
                    "características de solo lectura desconocidas: {:#x}",
                    compat_ro & !solo_lectura::CONOCIDAS
                ));
            } else if incompat & incompatible::REFS_MIXTAS == 0 {
                motivo = Some("referencias inversas del formato viejo (sin MIXED_BACKREF)".into());
            } else if compat_ro & solo_lectura::ARBOL_GRUPOS != 0 && compat_ro & solo_lectura::ARBOL_LIBRE == 0 {
                motivo = Some("árbol de grupos sin árbol de espacio libre: combinación que no se escribe".into());
            }
            if let Some(m) = motivo {
                self.pasar_a_solo_lectura(m);
            }
        }

        // Cuotas.
        self.cargar_cuotas()?;

        // Grupos de bloques, y su espacio libre guardado si se va a escribir.
        self.cargar_grupos()?;
        if !self.solo_lectura {
            self.cargar_libres_guardados()?;
        }

        // Subvolumen predeterminado.
        let mut predeterminado = objeto::ARBOL_FS;
        let hash = sumas::hash_nombre(b"default");
        if let Some(item) = self.item(objeto::ARBOL_RAIZ, Clave::nueva(objeto::DIR_ARBOL_RAIZ, tipo::DIR, hash))? {
            if let Some(es) = entradas(&item) {
                for e in es {
                    if e.nombre == b"default" {
                        predeterminado = e.ubicacion.objeto;
                    }
                }
            }
        }
        self.cargar_raiz(predeterminado)?;
        let dir = match self.raices.get(&predeterminado) {
            Some(r) => r.dir_raiz(),
            None => {
                return Err(self.danado("falta el subvolumen predeterminado", predeterminado, format!("el subvolumen predeterminado {} no tiene ítem raíz", predeterminado)));
            }
        };
        self.raiz_montaje = (predeterminado, if dir == 0 { 256 } else { dir });
        self.uuid_al_dia = self.raices.contains_key(&objeto::ARBOL_UUID) && sb.gen_uuid() == sb.generacion();
        // La raíz del montaje recibe su índice de subvolumen (el 1) y lo
        // conserva aunque el estado se vuelva a cargar.
        let (s, d) = self.raiz_montaje;
        self.nodo_de(s, d)?;
        Ok(())
    }

    /// Carga la raíz de un árbol desde su ítem en el árbol raíz, si existe.
    pub(crate) fn cargar_raiz(&mut self, id: u64) -> R<bool> {
        if self.raices.contains_key(&id) {
            return Ok(true);
        }
        let mut hallado: Option<(Clave, Vec<u8>)> = None;
        self.recorrer(objeto::ARBOL_RAIZ, Clave::nueva(id, tipo::RAIZ, 0), &mut |k, d| {
            if k.objeto == id && k.tipo == tipo::RAIZ {
                hallado = Some((*k, d.to_vec()));
            }
            false
        })?;
        let (clave, item) = match hallado {
            Some(x) => x,
            None => return Ok(false),
        };
        if item.len() < raiz::TAMANO_VIEJO {
            return Err(self.danado("ítem raíz demasiado corto", id, format!("el ítem raíz del árbol {} mide {} bytes", id, item.len())));
        }
        let bytenr = u64_en(&item, raiz::BYTENR);
        let nivel = item[raiz::NIVEL];
        if nivel >= NIVELES_MAXIMOS {
            return Err(self.danado("nivel de raíz imposible", id, format!("el árbol {} dice tener nivel {}", id, nivel)));
        }
        self.raices.insert(id, Raiz { id, bytenr, nivel, clave_item: clave, item, sucia: false });
        Ok(true)
    }

    // -----------------------------------------------------------------------
    // Daños y solo lectura
    // -----------------------------------------------------------------------

    /// Registra un daño con todos sus detalles y devuelve el error que lo
    /// representa. Un volumen dañado deja de escribirse.
    pub(crate) fn danado(&mut self, texto: &'static str, numero: u64, detalle: String) -> ErrorArchivos {
        let d = format!("{} ({} = {:#x}): {}", texto, numero, numero, detalle);
        if !self.solo_lectura {
            self.pasar_a_solo_lectura(format!("volumen dañado: {}", d));
        }
        self.dano = Some(d);
        ErrorArchivos::Corrupto { texto, numero }
    }

    pub(crate) fn pasar_a_solo_lectura(&mut self, motivo: String) {
        self.solo_lectura = true;
        if self.motivo_solo_lectura.is_none() {
            self.motivo_solo_lectura = Some(motivo);
        }
    }

    pub(crate) fn comprobar_escritura(&self) -> R<()> {
        if self.solo_lectura {
            return Err(ErrorArchivos::SoloLectura);
        }
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Lectura y escritura del aparato
    // -----------------------------------------------------------------------

    /// Arma el fallo de montaje devolviendo todos los aparatos.
    fn fallo(self, error: ErrorArchivos, motivo: String) -> FalloMontaje<B> {
        let mut otros: Vec<B> = self.otros.into_values().collect();
        otros.extend(self.sobrantes);
        FalloMontaje { error, motivo, aparato: self.aparato, otros }
    }

    /// Si el aparato `id` del volumen está.
    pub(crate) fn presente(&self, id: u64) -> bool {
        id == self.aparato_id || self.otros.contains_key(&id)
    }

    fn aparato_por_id(&mut self, id: u64) -> Option<&mut B> {
        if id == self.aparato_id {
            Some(&mut self.aparato)
        } else {
            self.otros.get_mut(&id)
        }
    }

    /// Bytes que mide el aparato `id` (0 si no está).
    pub(crate) fn tamano_de(&self, id: u64) -> u64 {
        let a = if id == self.aparato_id { Some(&self.aparato) } else { self.otros.get(&id) };
        a.map(|a| a.cantidad_bloques() * a.tamano_bloque() as u64).unwrap_or(0)
    }

    /// Los aparatos que están, el principal primero.
    pub(crate) fn ids_presentes(&self) -> Vec<u64> {
        let mut v = vec![self.aparato_id];
        v.extend(self.otros.keys().copied());
        v
    }

    /// Lee de un aparato del volumen; `Ok(false)` si ese aparato falta.
    pub(crate) fn leer_en(&mut self, id: u64, pos: u64, destino: &mut [u8]) -> R<bool> {
        match self.aparato_por_id(id) {
            Some(a) => leer_aparato(a, pos, destino).map(|_| true).map_err(ErrorArchivos::Bloques),
            None => Ok(false),
        }
    }

    /// Escribe en un aparato del volumen (que debe estar).
    pub(crate) fn escribir_en(&mut self, id: u64, pos: u64, origen: &[u8]) -> R<()> {
        let a = match self.aparato_por_id(id) {
            Some(a) => a,
            None => {
                return Err(ErrorArchivos::Corrupto { texto: "escritura en un aparato que falta", numero: id });
            }
        };
        let tb = a.tamano_bloque() as u64;
        if pos % tb == 0 && origen.len() as u64 % tb == 0 {
            return a.escribir(pos / tb, origen).map_err(ErrorArchivos::Bloques);
        }
        let primero = pos / tb;
        let ultimo = (pos + origen.len() as u64 + tb - 1) / tb;
        let mut tmp = vec![0u8; ((ultimo - primero) * tb) as usize];
        a.leer(primero, &mut tmp).map_err(ErrorArchivos::Bloques)?;
        let o = (pos - primero * tb) as usize;
        tmp[o..o + origen.len()].copy_from_slice(origen);
        a.escribir(primero, &tmp).map_err(ErrorArchivos::Bloques)
    }

    /// `vaciar` en todos los aparatos que están.
    pub(crate) fn vaciar_aparatos(&mut self) -> R<()> {
        self.aparato.vaciar().map_err(ErrorArchivos::Bloques)?;
        for a in self.otros.values_mut() {
            a.vaciar().map_err(ErrorArchivos::Bloques)?;
        }
        Ok(())
    }

    /// El chunk que contiene la dirección lógica.
    pub(crate) fn chunk_de(&self, logico: u64) -> Option<&Chunk> {
        self.chunks.range(..=logico).next_back().map(|(_, c)| c).filter(|c| logico < c.fin())
    }

    /// Rearma en `destino` el rango de la franja de datos `fila.indice` a
    /// partir de las demás franjas de la fila y su paridad. `tambien_p`
    /// descarta además la paridad P (para usar Q en RAID6).
    fn reconstruir(&mut self, fila: &mapa::Fila, destino: &mut [u8], tambien_p: bool) -> R<Result<(), String>> {
        let n = destino.len();
        let nd = fila.datos.len();
        let mut datos: Vec<Option<Vec<u8>>> = Vec::with_capacity(nd);
        for (k, &(a, f)) in fila.datos.iter().enumerate() {
            if k == fila.indice {
                datos.push(None);
                continue;
            }
            let mut b = vec![0u8; n];
            datos.push(if self.leer_en(a, f, &mut b)? { Some(b) } else { None });
        }
        let mut p = None;
        if !tambien_p {
            let mut b = vec![0u8; n];
            if self.leer_en(fila.p.0, fila.p.1, &mut b)? {
                p = Some(b);
            }
        }
        let mut q = None;
        if let Some((a, f)) = fila.q {
            let mut b = vec![0u8; n];
            if self.leer_en(a, f, &mut b)? {
                q = Some(b);
            }
        }
        let faltan: Vec<usize> = (0..nd).filter(|&k| datos[k].is_none()).collect();
        match paridad::rearmar(&mut datos, p.as_deref(), q.as_deref(), &faltan) {
            Ok(()) => {
                if let Some(d) = &datos[fila.indice] {
                    destino.copy_from_slice(d);
                }
                Ok(Ok(()))
            }
            Err(m) => Ok(Err(m)),
        }
    }

    /// Lee `destino.len()` bytes lógicos usando la copia `copia` de cada
    /// pedazo (si un pedazo tiene menos copias, la última que tenga en los
    /// aparatos que están). En RAID5/6 la copia 0 es la franja de datos (o la
    /// reconstrucción si su aparato falta), la 1 la reconstrucción con P y la
    /// 2 la reconstrucción con Q. Devuelve `false` si `copia` no existe en
    /// ningún pedazo.
    pub(crate) fn leer_logico_copia(&mut self, logico: u64, destino: &mut [u8], copia: usize) -> R<bool> {
        let mut hecho = 0usize;
        let mut alguna = false;
        while hecho < destino.len() {
            let pos = logico + hecho as u64;
            let c = match self.chunk_de(pos) {
                Some(c) => c,
                None => {
                    let total = destino.len() as u64;
                    return Err(self.danado(
                        "dirección lógica fuera de todo chunk",
                        pos,
                        format!("se quiso leer {} bytes desde la dirección lógica {:#x} y ningún chunk la contiene", total, logico),
                    ));
                }
            };
            let n = (c.fin() - pos).min((destino.len() - hecho) as u64);
            let np = c.franjas_paridad();
            let pedazos = c.pedazos(pos, n);
            for p in pedazos {
                let ini = (p.logico - logico) as usize;
                let fin = ini + p.largo as usize;
                if let Some(fila) = &p.paridad {
                    if copia <= np {
                        alguna = true;
                    }
                    let (a, f) = p.copias[0];
                    let directo = copia == 0 && self.leer_en(a, f, &mut destino[ini..fin])?;
                    if !directo {
                        let tambien_p = copia >= 2;
                        if let Err(m) = self.reconstruir(fila, &mut destino[ini..fin], tambien_p)? {
                            return Err(self.danado(
                                "no se puede rearmar una franja de RAID5/6",
                                p.logico,
                                format!("dirección lógica {:#x} ({} bytes): {}", p.logico, p.largo, m),
                            ));
                        }
                    }
                    continue;
                }
                let mias: Vec<(u64, u64)> = p.copias.iter().copied().filter(|(a, _)| self.presente(*a)).collect();
                if mias.is_empty() {
                    return Err(self.danado(
                        "falta un aparato del volumen",
                        p.logico,
                        format!("la dirección lógica {:#x} solo existe en aparatos que faltan", p.logico),
                    ));
                }
                if copia < mias.len() {
                    alguna = true;
                }
                let (a, f) = mias[copia.min(mias.len() - 1)];
                self.leer_en(a, f, &mut destino[ini..fin])?;
            }
            hecho += n as usize;
        }
        Ok(alguna || copia == 0)
    }

    /// Cuántas maneras de leer la dirección lógica hay: copias en los
    /// aparatos que están, o 1 más las paridades en RAID5/6.
    pub(crate) fn copias_de(&self, logico: u64) -> usize {
        match self.chunk_de(logico) {
            Some(c) if c.es_paridad() => 1 + c.franjas_paridad(),
            Some(c) => c
                .pedazos(logico, 1)
                .first()
                .map(|p| p.copias.iter().filter(|(a, _)| self.presente(*a)).count())
                .unwrap_or(1)
                .max(1),
            None => 1,
        }
    }

    /// Escribe bytes lógicos en todas sus copias; en RAID5/6, la franja de
    /// datos y la paridad de su fila (leyendo las demás franjas).
    pub(crate) fn escribir_logico(&mut self, logico: u64, origen: &[u8]) -> R<()> {
        let mut hecho = 0usize;
        while hecho < origen.len() {
            let pos = logico + hecho as u64;
            let c = match self.chunk_de(pos) {
                Some(c) => c,
                None => {
                    return Err(self.danado(
                        "escritura fuera de todo chunk",
                        pos,
                        format!("se quiso escribir en la dirección lógica {:#x} y ningún chunk la contiene", pos),
                    ));
                }
            };
            let n = (c.fin() - pos).min((origen.len() - hecho) as u64);
            let pedazos = c.pedazos(pos, n);
            for p in pedazos {
                let ini = (p.logico - logico) as usize;
                let fin = ini + p.largo as usize;
                if let Some(fila) = &p.paridad {
                    let largo = p.largo as usize;
                    let mut datos: Vec<Option<Vec<u8>>> = Vec::with_capacity(fila.datos.len());
                    for (k, &(a, f)) in fila.datos.iter().enumerate() {
                        if k == fila.indice {
                            datos.push(Some(origen[ini..fin].to_vec()));
                            continue;
                        }
                        let mut b = vec![0u8; largo];
                        if !self.leer_en(a, f, &mut b)? {
                            return Err(ErrorArchivos::Corrupto { texto: "escritura en RAID5/6 con un aparato que falta", numero: a });
                        }
                        datos.push(Some(b));
                    }
                    let (pp, qq) = paridad::calcular(&datos, fila.q.is_some());
                    let (a, f) = fila.datos[fila.indice];
                    self.escribir_en(a, f, &origen[ini..fin])?;
                    self.escribir_en(fila.p.0, fila.p.1, &pp)?;
                    if let (Some((a, f)), Some(q)) = (fila.q, qq) {
                        self.escribir_en(a, f, &q)?;
                    }
                    continue;
                }
                for (a, f) in p.copias.clone() {
                    self.escribir_en(a, f, &origen[ini..fin])?;
                }
            }
            hecho += n as usize;
        }
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Números de nodo
    // -----------------------------------------------------------------------

    /// El número de nodo de la interfaz para el nodo `ino` del subvolumen
    /// `subvol`: el subvolumen lleva un índice propio (asignado al verlo por
    /// primera vez, estable mientras el volumen está montado) en los bits de
    /// arriba y el nodo en los 40 de abajo.
    pub(crate) fn nodo_de(&mut self, subvol: u64, ino: u64) -> R<Nodo> {
        if ino > MASCARA_NODO {
            return Err(ErrorArchivos::NoSoportado);
        }
        let indice = match self.indice_subvol.get(&subvol) {
            Some(&i) => i,
            None => {
                let i = self.subvols.len() as u64;
                if i >= (1 << (64 - BITS_NODO)) {
                    return Err(ErrorArchivos::SinNodos);
                }
                self.subvols.push(subvol);
                self.indice_subvol.insert(subvol, i);
                i
            }
        };
        Ok((indice << BITS_NODO) | ino)
    }

    /// El subvolumen y el nodo de Btrfs de un número de nodo.
    pub(crate) fn de_nodo(&self, nodo: Nodo) -> R<(u64, u64)> {
        let indice = (nodo >> BITS_NODO) as usize;
        let ino = nodo & MASCARA_NODO;
        match self.subvols.get(indice) {
            Some(&s) if indice > 0 => Ok((s, ino)),
            _ => Err(ErrorArchivos::NodoInvalido),
        }
    }
}

// ---------------------------------------------------------------------------
// Lo propio de Btrfs, además de la interfaz general
// ---------------------------------------------------------------------------

impl<B: AparatoBloques> Volumen<B> {
    /// Desmonta: confirma lo acumulado, vacía el aparato y lo devuelve.
    /// En un volumen de varios aparatos devuelve el principal (ver
    /// `en_aparatos`).
    pub fn en_aparato(self) -> B {
        self.en_aparatos().remove(0)
    }

    /// Desmonta y devuelve todos los aparatos que se dieron: el principal,
    /// los demás por número de aparato y al final los que no se usaron.
    pub fn en_aparatos(mut self) -> Vec<B> {
        let _ = SistemaArchivos::vaciar(&mut self);
        let _ = self.vaciar_aparatos();
        let mut v = vec![self.aparato];
        v.extend(self.otros.into_values());
        v.extend(self.sobrantes);
        v
    }

    /// Suelta los aparatos sin confirmar nada: lo que queda en ellos es lo
    /// que quedaría si se cortara la corriente ahora (lo último confirmado,
    /// más el registro de árbol si se sincronizó algo). Mismo orden que
    /// `en_aparatos`.
    pub fn abandonar(self) -> Vec<B> {
        let mut v = vec![self.aparato];
        v.extend(self.otros.into_values());
        v.extend(self.sobrantes);
        v
    }

    /// Los números de los aparatos que están, el principal primero.
    pub fn aparatos_presentes(&self) -> Vec<u64> {
        self.ids_presentes()
    }

    /// Dónde está una dirección lógica en todos los aparatos: `(aparato,
    /// posición física)` por copia (en RAID5/6, la franja de datos).
    pub fn posiciones_en_aparatos(&self, logico: u64) -> Vec<(u64, u64)> {
        match self.chunk_de(logico) {
            Some(c) => c.pedazos(logico, 1).first().map(|p| p.copias.clone()).unwrap_or_default(),
            None => Vec::new(),
        }
    }

    /// El aparato, para mirarlo sin desmontar (por ejemplo, para copiar lo
    /// que hay en el medio en este instante).
    pub fn aparato(&self) -> &B {
        &self.aparato
    }

    /// Por qué el volumen está montado de solo lectura, si lo está por algo
    /// más que haberlo pedido.
    pub fn motivo_solo_lectura(&self) -> Option<&str> {
        self.motivo_solo_lectura.as_deref()
    }

    /// El último daño encontrado, completo: qué estructura, dónde, qué se
    /// esperaba y qué se encontró.
    pub fn ultimo_dano(&self) -> Option<&str> {
        self.dano.as_deref()
    }

    /// Generación del último superbloque confirmado.
    pub fn generacion(&self) -> u64 {
        self.sb.generacion()
    }

    /// Transacciones confirmadas desde que se montó.
    pub fn confirmaciones(&self) -> u64 {
        self.confirmaciones
    }

    /// Avisos de daños que se pudieron salvar (por ejemplo, una copia de un
    /// bloque que estaba mal y se leyó de la otra).
    pub fn avisos(&self) -> &[String] {
        &self.avisos
    }

    /// Tipo de suma de comprobación del volumen.
    pub fn tipo_suma(&self) -> TipoSuma {
        self.suma
    }

    /// Tamaño de los nodos de los árboles.
    pub fn tamano_nodo(&self) -> usize {
        self.nodo
    }

    /// Tamaño de sector (unidad de los datos).
    pub fn tamano_sector(&self) -> u64 {
        self.sector
    }

    /// Banderas incompatibles y de solo lectura del volumen tal como está
    /// ahora, con la transacción abierta: las incompatibles son las que
    /// llevará el próximo superbloque (`incompat_vigentes`).
    pub fn caracteristicas(&self) -> (u64, u64) {
        (self.incompat_vigentes(), self.sb.compat_ro())
    }

    /// Las características incompatibles del volumen en memoria: las del
    /// último superbloque confirmado, más las que agrega lo escrito en la
    /// transacción abierta (LZO, ZSTD, RAID5/6, RAID1C3/4), menos las que
    /// dejó de usar. Es lo que escribe la confirmación y lo que se informa.
    pub(crate) fn incompat_vigentes(&self) -> u64 {
        (self.sb.incompat() | self.incompat_nuevas) & !self.incompat_quitadas
    }

    /// El aparato, para cambiarlo (por ejemplo, un aparato de prueba que
    /// simula cortes).
    pub fn aparato_mut(&mut self) -> &mut B {
        &mut self.aparato
    }

    /// Dónde está la raíz del árbol `id` (dirección lógica y nivel), si el
    /// árbol existe.
    pub fn raiz_arbol(&mut self, id: u64) -> Option<(u64, u8)> {
        if !self.cargar_raiz(id).ok()? {
            return None;
        }
        self.raices.get(&id).map(|r| (r.bytenr, r.nivel))
    }

    /// Las posiciones en el aparato de una dirección lógica, una por copia.
    pub fn posiciones_fisicas(&self, logico: u64) -> Vec<u64> {
        match self.chunk_de(logico) {
            Some(c) => c
                .pedazos(logico, 1)
                .first()
                .map(|p| p.copias.iter().filter(|(a, _)| *a == self.aparato_id).map(|(_, f)| *f).collect())
                .unwrap_or_default(),
            None => Vec::new(),
        }
    }

    /// Comprime con `c` todo lo que se escriba de aquí en adelante (como la
    /// opción de montaje `compress`); `None` deja de comprimir. Un nodo con
    /// su propio algoritmo (atributo `btrfs.compression`) o con la bandera
    /// de no comprimir manda sobre esto.
    pub fn poner_compresion(&mut self, c: Option<Compresion>) {
        self.compresion = c.map(|c| c.codigo());
    }

    /// Registra que se escribió con un algoritmo que pide su característica
    /// incompatible en el superbloque.
    pub(crate) fn marcar_algoritmo(&mut self, alg: u8) {
        match alg {
            compresion::LZO => self.incompat_nuevas |= incompatible::LZO,
            compresion::ZSTD => self.incompat_nuevas |= incompatible::ZSTD,
            _ => {}
        }
    }

    /// El subvolumen (id de su árbol) y el número de nodo de Btrfs de un nodo.
    /// Las extensiones de un archivo: `(posición en el archivo, bytes del
    /// archivo, dirección lógica (0 si es en línea o hueco), bytes en disco,
    /// compresión)`.
    pub fn extensiones_de(&mut self, nodo: Nodo) -> Result<Vec<(u64, u64, u64, u64, u8)>, ErrorArchivos> {
        let (s, ino) = self.ubicar(nodo)?;
        let ts = self.tramos(s, ino, 0, u64::MAX)?;
        Ok(ts.iter().map(|t| (t.desp, t.largo(), t.ext.disco, t.ext.bytes_disco, t.ext.compresion)).collect())
    }

    pub fn ubicacion(&self, nodo: Nodo) -> Result<(u64, u64), ErrorArchivos> {
        let (s, ino) = self.de_nodo(nodo)?;
        match self.vacios.get(&s) {
            Some(&(hijo, _, _)) => Ok((hijo, ino)),
            None => Ok((s, ino)),
        }
    }
}
