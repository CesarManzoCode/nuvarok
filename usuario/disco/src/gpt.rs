//! Tabla de particiones GPT (UEFI, capítulo «GUID Partition Table»).
//!
//! `leer_tabla` solo lee: comprueba el MBR protector, la cabecera primaria
//! (LBA 1) y, si esa no sirve, la de respaldo (último LBA); verifica los CRC-32
//! de la cabecera y de la tabla de entradas; y entrega las particiones en uso.
//! La lectura de sectores se la pide a quien llama (`leer`), así que sirve
//! igual dentro del servicio (leyendo del disco por DMA) que sobre una imagen
//! en memoria.
//!
//! `TablaGpt` es la tabla editable sobre un `AparatoBloques`: se lee o se crea,
//! se agregan y quitan particiones y se escribe con la copia de respaldo en el
//! último sector real del aparato, aunque la que se leyó la tuviera antes (una
//! imagen copiada a un disco más grande).

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use comun::bloques::AparatoBloques;

use crate::{InfoGpt, InfoParticion, estado_gpt, fijar_texto};

/// CRC-32 (el de zlib y de UEFI: polinomio 0xEDB88320 reflejado).
pub fn crc32(datos: &[u8]) -> u32 {
    const TABLA: [u32; 256] = {
        let mut t = [0u32; 256];
        let mut i = 0;
        while i < 256 {
            let mut c = i as u32;
            let mut k = 0;
            while k < 8 {
                c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
                k += 1;
            }
            t[i] = c;
            i += 1;
        }
        t
    };
    let mut c = 0xFFFF_FFFFu32;
    for &b in datos {
        c = TABLA[((c ^ u32::from(b)) & 0xFF) as usize] ^ (c >> 8);
    }
    !c
}

/// Firma de la cabecera.
const FIRMA: &[u8; 8] = b"EFI PART";
/// Bytes mínimos de una cabecera.
const CABECERA_MIN: usize = 92;
/// Entradas como mucho que se aceptan (la norma reserva 128; Linux y Windows
/// aceptan más pero no se usan).
const MAX_ENTRADAS: u32 = 1024;
/// Bytes como mucho de la tabla de entradas.
const MAX_TABLA: u64 = 1 << 20;

fn u32_en(b: &[u8], desde: usize) -> u32 {
    u32::from_le_bytes([b[desde], b[desde + 1], b[desde + 2], b[desde + 3]])
}

fn u64_en(b: &[u8], desde: usize) -> u64 {
    let mut a = [0u8; 8];
    a.copy_from_slice(&b[desde..desde + 8]);
    u64::from_le_bytes(a)
}

/// Cabecera GPT ya validada.
#[derive(Clone, Copy, Debug)]
struct Cabecera {
    lba_propio: u64,
    lba_otra: u64,
    primer_usable: u64,
    ultimo_usable: u64,
    guid: [u8; 16],
    lba_entradas: u64,
    entradas: u32,
    tamano_entrada: u32,
    crc_entradas: u32,
}

/// Valida un sector como cabecera GPT que debe estar en `esperado`.
/// `Err(true)` = tiene la firma pero algo no cuadra; `Err(false)` = ni firma.
fn leer_cabecera(sector: &[u8], esperado: u64, total: u64) -> Result<Cabecera, bool> {
    if sector.len() < CABECERA_MIN || &sector[0..8] != FIRMA {
        return Err(false);
    }
    let largo = u32_en(sector, 12) as usize;
    if largo < CABECERA_MIN || largo > sector.len() {
        return Err(true);
    }
    // La suma se calcula con su propio campo en cero.
    let mut copia: Vec<u8> = sector[..largo].to_vec();
    let crc = u32_en(&copia, 16);
    copia[16..20].fill(0);
    if crc32(&copia) != crc {
        return Err(true);
    }
    let c = Cabecera {
        lba_propio: u64_en(sector, 24),
        lba_otra: u64_en(sector, 32),
        primer_usable: u64_en(sector, 40),
        ultimo_usable: u64_en(sector, 48),
        guid: {
            let mut g = [0u8; 16];
            g.copy_from_slice(&sector[56..72]);
            g
        },
        lba_entradas: u64_en(sector, 72),
        entradas: u32_en(sector, 80),
        tamano_entrada: u32_en(sector, 84),
        crc_entradas: u32_en(sector, 88),
    };
    let tabla = u64::from(c.entradas) * u64::from(c.tamano_entrada);
    let coherente = c.lba_propio == esperado
        && c.entradas > 0
        && c.entradas <= MAX_ENTRADAS
        && c.tamano_entrada >= 128
        && c.tamano_entrada.is_power_of_two()
        && tabla <= MAX_TABLA
        && c.primer_usable <= c.ultimo_usable
        && c.ultimo_usable < total
        && c.lba_entradas < total;
    if coherente { Ok(c) } else { Err(true) }
}

/// Las particiones en uso de una tabla de entradas.
fn entradas_en_uso(tabla: &[u8], c: &Cabecera) -> Vec<InfoParticion> {
    let mut salida = Vec::new();
    for i in 0..c.entradas as usize {
        let e = &tabla[i * c.tamano_entrada as usize..(i + 1) * c.tamano_entrada as usize];
        if e[0..16].iter().all(|&b| b == 0) {
            continue; // tipo en cero: entrada sin usar
        }
        let mut p = InfoParticion::default();
        p.indice = i as u32;
        p.tipo.copy_from_slice(&e[0..16]);
        p.unica.copy_from_slice(&e[16..32]);
        p.primer_lba = u64_en(e, 32);
        p.ultimo_lba = u64_en(e, 40);
        p.atributos = u64_en(e, 48);
        let unidades = (0..36).map(|k| u16::from_le_bytes([e[56 + 2 * k], e[57 + 2 * k]])).take_while(|&u| u != 0);
        let nombre: alloc::string::String = char::decode_utf16(unidades)
            .map(|r| r.unwrap_or(char::REPLACEMENT_CHARACTER))
            .collect();
        fijar_texto(&mut p.nombre, &nombre);
        salida.push(p);
    }
    salida
}

/// Resultado de leer la tabla: lo que se sabe de ella y sus particiones.
#[derive(Clone, Debug)]
pub struct Tabla {
    pub info: InfoGpt,
    pub particiones: Vec<InfoParticion>,
}

impl Tabla {
    /// Si esos sectores están enteros donde van las particiones: escribir ahí no cambia
    /// la tabla. Sin una GPT buena no se sabe.
    pub fn entre_particiones(&self, lba: u64, sectores: u64) -> bool {
        self.info.estado == estado_gpt::VALIDA
            && lba >= self.info.primer_usable
            && lba.checked_add(sectores).is_some_and(|fin| fin <= self.info.ultimo_usable + 1)
    }
}

/// Lee la tabla de un disco de `total` sectores lógicos de `tamano_sector`
/// bytes. `leer(lba, sectores)` devuelve exactamente `sectores` sectores; un
/// error suyo corta la lectura y se devuelve tal cual.
pub fn leer_tabla<E>(
    tamano_sector: u32,
    total: u64,
    leer: &mut dyn FnMut(u64, u32) -> Result<Vec<u8>, E>,
) -> Result<Tabla, E> {
    let mut info = InfoGpt::default();
    info.estado = estado_gpt::SIN_GPT;
    if total < 3 {
        return Ok(Tabla { info, particiones: Vec::new() });
    }
    // MBR protector: firma 0x55AA y primera entrada de tipo 0xEE.
    let mbr = leer(0, 1)?;
    if mbr.len() >= 512 && mbr[510] == 0x55 && mbr[511] == 0xAA {
        if mbr[450] == 0xEE {
            info.mbr = 1;
        } else if mbr[446..510].iter().any(|&b| b != 0) {
            info.mbr = 2;
        }
    }
    let mut vio_firma = false;
    let mut elegida: Option<(Cabecera, bool, Vec<u8>)> = None;
    let mut respaldo_valido = false;
    for (esperado, es_respaldo) in [(1u64, false), (total - 1, true)] {
        let sector = leer(esperado, 1)?;
        match leer_cabecera(&sector, esperado, total) {
            Ok(c) => {
                if es_respaldo && elegida.is_some() {
                    respaldo_valido = true;
                    continue;
                }
                // La tabla de entradas tiene que coincidir con su CRC.
                let bytes = u64::from(c.entradas) * u64::from(c.tamano_entrada);
                let sectores = bytes.div_ceil(u64::from(tamano_sector)) as u32;
                let tabla = leer(c.lba_entradas, sectores)?;
                if tabla.len() as u64 >= bytes && crc32(&tabla[..bytes as usize]) == c.crc_entradas {
                    if elegida.is_none() {
                        elegida = Some((c, es_respaldo, tabla));
                    }
                } else {
                    vio_firma = true;
                }
            }
            Err(con_firma) => vio_firma |= con_firma,
        }
    }
    let Some((c, es_respaldo, tabla)) = elegida else {
        if vio_firma {
            info.estado = estado_gpt::INVALIDA;
        }
        return Ok(Tabla { info, particiones: Vec::new() });
    };
    let bytes = (u64::from(c.entradas) * u64::from(c.tamano_entrada)) as usize;
    let particiones = entradas_en_uso(&tabla[..bytes], &c);
    info.estado = if es_respaldo { estado_gpt::SOLO_RESPALDO } else { estado_gpt::VALIDA };
    info.banderas = u32::from(respaldo_valido);
    info.lba_cabecera = c.lba_propio;
    info.lba_respaldo = c.lba_otra;
    info.primer_usable = c.primer_usable;
    info.ultimo_usable = c.ultimo_usable;
    info.disco_guid = c.guid;
    info.entradas = c.entradas;
    info.tamano_entrada = c.tamano_entrada;
    info.cantidad = particiones.len() as u32;
    Ok(Tabla { info, particiones })
}

/// GUID en su forma de texto (`8-4-4-4-12`, mayúsculas): los tres primeros
/// grupos están en orden de bytes invertido (little endian).
pub fn guid_a_texto(g: &[u8; 16]) -> alloc::string::String {
    format!(
        "{:02X}{:02X}{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}",
        g[3], g[2], g[1], g[0], g[5], g[4], g[7], g[6], g[8], g[9], g[10], g[11], g[12], g[13], g[14], g[15]
    )
}

/// Nombre de los tipos de partición más comunes, o `None`.
pub fn nombre_de_tipo(g: &[u8; 16]) -> Option<&'static str> {
    let texto = guid_a_texto(g);
    Some(match texto.as_str() {
        "C12A7328-F81F-11D2-BA4B-00A0C93EC93B" => "sistema EFI",
        "21686148-6449-6E6F-744E-656564454649" => "BIOS boot",
        "EBD0A0A2-B9E5-4433-87C0-68B6B72699C7" => "datos básicos (Microsoft)",
        "E3C9E316-0B5C-4DB8-817D-F92DF00215AE" => "reservada (Microsoft)",
        "DE94BBA4-06D1-4D40-A16A-BFD50179D6AC" => "recuperación (Windows)",
        "0FC63DAF-8483-4772-8E79-3D69D8477DE4" => "datos de Linux",
        "4F68BCE3-E8CD-4DB1-96E7-FBCAF984B709" => "raíz de Linux x86-64",
        "933AC7E1-2EB4-4F13-B844-0E14E2AEF915" => "/home de Linux",
        "BC13C2FF-59E6-4262-A352-B275FD6F7172" => "arranque extendido (XBOOTLDR)",
        "0657FD6D-A4AB-43C4-84E5-0933C84B4F4F" => "intercambio de Linux",
        "E6D6D379-F507-44C2-A23C-238F2A3DF928" => "LVM de Linux",
        "A19D880F-05FC-4D3B-A006-743F0F84911E" => "RAID de Linux",
        _ => return None,
    })
}

/// El GUID de su forma de texto, en el orden de bytes del disco.
pub fn guid_de_texto(texto: &str) -> Option<[u8; 16]> {
    let b = texto.as_bytes();
    if b.len() != 36 {
        return None;
    }
    let mut derecho = [0u8; 16];
    let mut n = 0;
    let mut i = 0;
    while i < 36 {
        if matches!(i, 8 | 13 | 18 | 23) {
            if b[i] != b'-' {
                return None;
            }
            i += 1;
            continue;
        }
        let alto = char::from(b[i]).to_digit(16)?;
        let bajo = char::from(*b.get(i + 1)?).to_digit(16)?;
        *derecho.get_mut(n)? = (alto << 4 | bajo) as u8;
        n += 1;
        i += 2;
    }
    let mut g = derecho;
    g[0..4].reverse();
    g[4..6].reverse();
    g[6..8].reverse();
    (n == 16).then_some(g)
}

/// Entradas y bytes por entrada de una tabla nueva.
const ENTRADAS_NUEVA: u32 = 128;
const TAM_ENTRADA_NUEVA: u32 = 128;
/// Unidades UTF-16 del nombre de una entrada.
const LARGO_NOMBRE: usize = 36;

/// Una tabla GPT que se puede cambiar y volver a escribir.
#[derive(Clone, Debug)]
pub struct TablaGpt {
    tamano_bloque: u32,
    bloques: u64,
    guid: [u8; 16],
    primer_usable: u64,
    lba_entradas: u64,
    entradas: u32,
    tamano_entrada: u32,
    /// Las entradas como se leyeron: lo que no se cambia se conserva byte a byte.
    crudas: Vec<u8>,
    pub particiones: Vec<InfoParticion>,
}

fn leer_sectores(aparato: &mut dyn AparatoBloques, lba: u64, n: u64) -> Result<Vec<u8>, String> {
    let mut v = vec![0u8; n as usize * aparato.tamano_bloque()];
    aparato.leer(lba, &mut v).map_err(|e| format!("leer {} sectores desde el {}: {:?}", n, lba, e))?;
    Ok(v)
}

fn escribir_sectores(aparato: &mut dyn AparatoBloques, lba: u64, datos: &[u8]) -> Result<(), String> {
    aparato.escribir(lba, datos).map_err(|e| format!("escribir en el sector {}: {:?}", lba, e))
}

fn vaciar(aparato: &mut dyn AparatoBloques) -> Result<(), String> {
    aparato.vaciar().map_err(|e| format!("vaciar el aparato: {:?}", e))
}

impl TablaGpt {
    fn bytes_tabla(&self) -> u64 {
        u64::from(self.entradas) * u64::from(self.tamano_entrada)
    }

    fn sectores_tabla(&self) -> u64 {
        self.bytes_tabla().div_ceil(u64::from(self.tamano_bloque))
    }

    /// El último sector que puede usar una partición, con la copia de respaldo
    /// al final real del aparato.
    fn ultimo_usable(&self) -> u64 {
        self.bloques.saturating_sub(self.sectores_tabla() + 2)
    }

    /// Lee la tabla del aparato (la de respaldo si la primaria no sirve).
    pub fn leer(aparato: &mut dyn AparatoBloques) -> Result<TablaGpt, String> {
        let tamano_bloque = aparato.tamano_bloque() as u32;
        let bloques = aparato.cantidad_bloques();
        let t = leer_tabla(tamano_bloque, bloques, &mut |lba, n| leer_sectores(aparato, lba, u64::from(n)))?;
        match t.info.estado {
            estado_gpt::VALIDA | estado_gpt::SOLO_RESPALDO => {}
            estado_gpt::SIN_GPT => return Err(String::from("el aparato no tiene tabla GPT")),
            _ => return Err(String::from("las dos copias de la tabla GPT están dañadas")),
        }
        let sector = leer_sectores(aparato, t.info.lba_cabecera, 1)?;
        let c = leer_cabecera(&sector, t.info.lba_cabecera, bloques)
            .map_err(|_| String::from("la cabecera GPT cambió mientras se leía"))?;
        let mut tabla = TablaGpt {
            tamano_bloque,
            bloques,
            guid: c.guid,
            primer_usable: c.primer_usable,
            lba_entradas: 2,
            entradas: c.entradas,
            tamano_entrada: c.tamano_entrada,
            crudas: Vec::new(),
            particiones: t.particiones,
        };
        let largo = tabla.bytes_tabla() as usize;
        let mut crudas = leer_sectores(aparato, c.lba_entradas, tabla.sectores_tabla())?;
        crudas.truncate(largo);
        tabla.crudas = crudas;
        // La primaria puede no estar en el sector 2: se deja donde estaba.
        if t.info.estado == estado_gpt::VALIDA && c.lba_entradas >= 2 && c.lba_entradas + tabla.sectores_tabla() <= c.primer_usable
        {
            tabla.lba_entradas = c.lba_entradas;
        }
        Ok(tabla)
    }

    /// Una tabla vacía para un aparato de `bloques` sectores; `azar` es el
    /// identificador del disco.
    pub fn nueva(tamano_bloque: u32, bloques: u64, azar: [u8; 16]) -> TablaGpt {
        let mut guid = azar;
        // Versión 4 y variante de la norma.
        guid[7] = guid[7] & 0x0F | 0x40;
        guid[8] = guid[8] & 0x3F | 0x80;
        let bytes = u64::from(ENTRADAS_NUEVA) * u64::from(TAM_ENTRADA_NUEVA);
        TablaGpt {
            tamano_bloque,
            bloques,
            guid,
            primer_usable: 2 + bytes.div_ceil(u64::from(tamano_bloque.max(1))),
            lba_entradas: 2,
            entradas: ENTRADAS_NUEVA,
            tamano_entrada: TAM_ENTRADA_NUEVA,
            crudas: vec![0u8; bytes as usize],
            particiones: Vec::new(),
        }
    }

    /// Los espacios libres: (primer sector, sectores), alineados a 1 MiB.
    pub fn libres(&self) -> Vec<(u64, u64)> {
        let por_mib = ((1u64 << 20) / u64::from(self.tamano_bloque.max(1))).max(1);
        let fin = self.ultimo_usable() + 1;
        let mut usados: Vec<(u64, u64)> =
            self.particiones.iter().map(|p| (p.primer_lba, p.ultimo_lba.saturating_add(1))).collect();
        usados.sort_unstable();
        usados.push((fin, fin));
        let mut salida = Vec::new();
        let mut desde = self.primer_usable;
        for (a, z) in usados {
            let primero = desde.next_multiple_of(por_mib);
            let cantidad = a.min(fin).saturating_sub(primero) / por_mib * por_mib;
            if cantidad > 0 {
                salida.push((primero, cantidad));
            }
            desde = desde.max(z);
        }
        salida
    }

    /// Agrega una partición y devuelve su índice en la tabla.
    pub fn agregar(&mut self, tipo: [u8; 16], nombre: &str, primero: u64, cantidad: u64, unica: [u8; 16]) -> Result<u32, String> {
        if tipo == [0; 16] || unica == [0; 16] {
            return Err(String::from("el tipo y el identificador de una partición no pueden ser ceros"));
        }
        if self.particiones.iter().any(|p| p.unica == unica) {
            return Err(String::from("ya hay una partición con ese identificador"));
        }
        if nombre.encode_utf16().count() > LARGO_NOMBRE || nombre.len() > 72 {
            return Err(format!("el nombre «{}» no cabe en una entrada", nombre));
        }
        let ultimo = match primero.checked_add(cantidad) {
            Some(f) if cantidad > 0 => f - 1,
            _ => return Err(format!("{} sectores desde el {} no son una partición", cantidad, primero)),
        };
        if primero < self.primer_usable || ultimo > self.ultimo_usable() {
            return Err(format!(
                "los sectores {} a {} salen de lo usable ({} a {})",
                primero,
                ultimo,
                self.primer_usable,
                self.ultimo_usable()
            ));
        }
        if let Some(p) = self.particiones.iter().find(|p| primero <= p.ultimo_lba && ultimo >= p.primer_lba) {
            return Err(format!("los sectores {} a {} pisan la partición {}", primero, ultimo, p.indice));
        }
        let indice = (0..self.entradas)
            .find(|i| self.particiones.iter().all(|p| p.indice != *i))
            .ok_or_else(|| format!("la tabla ya tiene sus {} entradas en uso", self.entradas))?;
        let mut p = InfoParticion::default();
        p.indice = indice;
        p.tipo = tipo;
        p.unica = unica;
        p.primer_lba = primero;
        p.ultimo_lba = ultimo;
        fijar_texto(&mut p.nombre, nombre);
        self.particiones.push(p);
        self.particiones.sort_unstable_by_key(|p| p.indice);
        Ok(indice)
    }

    pub fn quitar(&mut self, indice: u32) -> Result<(), String> {
        let k = self
            .particiones
            .iter()
            .position(|p| p.indice == indice)
            .ok_or_else(|| format!("no hay partición en la entrada {}", indice))?;
        self.particiones.remove(k);
        Ok(())
    }

    /// La tabla de entradas como va al disco.
    fn serializar(&self) -> Result<Vec<u8>, String> {
        let t = self.tamano_entrada as usize;
        let mut tabla = vec![0u8; (self.sectores_tabla() * u64::from(self.tamano_bloque)) as usize];
        let mut vistas = Vec::new();
        for p in &self.particiones {
            if p.indice >= self.entradas
                || vistas.contains(&p.indice)
                || p.primer_lba < self.primer_usable
                || p.ultimo_lba > self.ultimo_usable()
                || p.primer_lba > p.ultimo_lba
            {
                return Err(format!(
                    "la partición de la entrada {} (sectores {} a {}) no cabe en la tabla o en lo usable ({} a {})",
                    p.indice,
                    p.primer_lba,
                    p.ultimo_lba,
                    self.primer_usable,
                    self.ultimo_usable()
                ));
            }
            vistas.push(p.indice);
            let o = p.indice as usize * t;
            let e = &mut tabla[o..o + t];
            // Si la entrada es la misma que se leyó, se parte de sus bytes.
            let vieja = self.crudas.get(o..o + t).filter(|v| v[16..32] == p.unica);
            if let Some(v) = vieja {
                e.copy_from_slice(v);
            }
            e[0..16].copy_from_slice(&p.tipo);
            e[16..32].copy_from_slice(&p.unica);
            e[32..40].copy_from_slice(&p.primer_lba.to_le_bytes());
            e[40..48].copy_from_slice(&p.ultimo_lba.to_le_bytes());
            e[48..56].copy_from_slice(&p.atributos.to_le_bytes());
            // El nombre leído puede no caber entero en `InfoParticion`: solo
            // se reescribe si cambió.
            let mismo = vieja.is_some_and(|v| {
                let mut n = [0u8; 72];
                let unidades = (0..LARGO_NOMBRE).map(|k| u16::from_le_bytes([v[56 + 2 * k], v[57 + 2 * k]]));
                let texto: String = char::decode_utf16(unidades.take_while(|&u| u != 0))
                    .map(|r| r.unwrap_or(char::REPLACEMENT_CHARACTER))
                    .collect();
                fijar_texto(&mut n, &texto);
                n == p.nombre
            });
            if !mismo {
                e[56..128].fill(0);
                for (k, u) in p.nombre().encode_utf16().take(LARGO_NOMBRE).enumerate() {
                    e[56 + 2 * k..58 + 2 * k].copy_from_slice(&u.to_le_bytes());
                }
            }
        }
        Ok(tabla)
    }

    fn cabecera(&self, propio: u64, otra: u64, entradas: u64, crc_entradas: u32) -> Vec<u8> {
        let mut s = vec![0u8; self.tamano_bloque as usize];
        s[0..8].copy_from_slice(FIRMA);
        s[8..12].copy_from_slice(&0x0001_0000u32.to_le_bytes());
        s[12..16].copy_from_slice(&(CABECERA_MIN as u32).to_le_bytes());
        s[24..32].copy_from_slice(&propio.to_le_bytes());
        s[32..40].copy_from_slice(&otra.to_le_bytes());
        s[40..48].copy_from_slice(&self.primer_usable.to_le_bytes());
        s[48..56].copy_from_slice(&self.ultimo_usable().to_le_bytes());
        s[56..72].copy_from_slice(&self.guid);
        s[72..80].copy_from_slice(&entradas.to_le_bytes());
        s[80..84].copy_from_slice(&self.entradas.to_le_bytes());
        s[84..88].copy_from_slice(&self.tamano_entrada.to_le_bytes());
        s[88..92].copy_from_slice(&crc_entradas.to_le_bytes());
        let crc = crc32(&s[..CABECERA_MIN]);
        s[16..20].copy_from_slice(&crc.to_le_bytes());
        s
    }

    /// El sector 0 con el MBR protector puesto al tamaño del aparato. El código
    /// de arranque se conserva; un MBR híbrido (con otras entradas) no se toca.
    fn mbr(&self, mut s: Vec<u8>) -> Vec<u8> {
        let firmado = s[510] == 0x55 && s[511] == 0xAA;
        if firmado && s[450] == 0xEE && s[462..510].iter().any(|&b| b != 0) {
            return s;
        }
        s[446..510].fill(0);
        s[446 + 1..446 + 4].copy_from_slice(&[0x00, 0x02, 0x00]);
        s[450] = 0xEE;
        s[451..454].copy_from_slice(&[0xFF, 0xFF, 0xFF]);
        s[454..458].copy_from_slice(&1u32.to_le_bytes());
        let sectores = u32::try_from(self.bloques - 1).unwrap_or(u32::MAX);
        s[458..462].copy_from_slice(&sectores.to_le_bytes());
        s[510] = 0x55;
        s[511] = 0xAA;
        s
    }

    /// Escribe la tabla: primero la copia de respaldo al final del aparato,
    /// después la primaria, con una barrera entre las dos, y la relee.
    pub fn escribir(&self, aparato: &mut dyn AparatoBloques) -> Result<(), String> {
        if aparato.tamano_bloque() != self.tamano_bloque as usize || aparato.cantidad_bloques() != self.bloques {
            return Err(String::from("la tabla no es de un aparato de este tamaño"));
        }
        if self.tamano_bloque < 512
            || self.lba_entradas + self.sectores_tabla() > self.primer_usable
            || self.primer_usable > self.ultimo_usable()
        {
            return Err(format!("en un aparato de {} sectores no cabe esta GPT", self.bloques));
        }
        let tabla = self.serializar()?;
        let crc = crc32(&tabla[..self.bytes_tabla() as usize]);
        let ultimo = self.bloques - 1;
        let respaldo_entradas = ultimo - self.sectores_tabla();
        let respaldo = self.cabecera(ultimo, 1, respaldo_entradas, crc);
        let primaria = self.cabecera(1, ultimo, self.lba_entradas, crc);
        let mbr = self.mbr(leer_sectores(aparato, 0, 1)?);

        escribir_sectores(aparato, respaldo_entradas, &tabla)?;
        escribir_sectores(aparato, ultimo, &respaldo)?;
        vaciar(aparato)?;
        escribir_sectores(aparato, 0, &mbr)?;
        escribir_sectores(aparato, self.lba_entradas, &tabla)?;
        escribir_sectores(aparato, 1, &primaria)?;
        vaciar(aparato)?;

        for (lba, datos) in
            [(respaldo_entradas, &tabla), (ultimo, &respaldo), (0, &mbr), (self.lba_entradas, &tabla), (1, &primaria)]
        {
            let leido = leer_sectores(aparato, lba, (datos.len() / self.tamano_bloque as usize) as u64)?;
            if &leido != datos {
                return Err(format!("lo releído desde el sector {} no es lo escrito", lba));
            }
        }
        Ok(())
    }
}
