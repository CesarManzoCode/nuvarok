//! El superbloque md de versión 1: campos en su imagen de 4096 bytes, suma de
//! comprobación y dónde está. Lo que esta pieza no entiende se conserva tal
//! cual al reescribir.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use comun::bloques::{AparatoBloques, ErrorBloques};

use crate::{ErrorRaid, InfoMiembro, Nivel, Version};

pub const MAGIA_MD: u32 = 0xa92b_4efc;
/// Bytes que se leen y escriben de una vez: 8 sectores.
pub const LARGO: usize = 4096;
/// Miembros que caben en la tabla de papeles.
pub const MAX_NUMEROS: u32 = ((LARGO - 256) / 2) as u32;

pub const MAGIA: usize = 0;
pub const MAYOR: usize = 4;
pub const RASGOS: usize = 8;
pub const UUID: usize = 16;
pub const NOMBRE: usize = 32;
pub const CREADO: usize = 64;
pub const NIVEL: usize = 72;
pub const DISPOSICION: usize = 76;
pub const TAMANO: usize = 80;
pub const TROZO: usize = 88;
pub const LUGARES: usize = 92;
pub const MAPA: usize = 96;
pub const DATOS_DESDE: usize = 128;
pub const DATOS_SECTORES: usize = 136;
pub const SUPER_SECTOR: usize = 144;
pub const RECUPERADO: usize = 152;
pub const NUMERO: usize = 160;
pub const CORREGIDAS: usize = 164;
pub const UUID_MIEMBRO: usize = 168;
/// devflags (bit 0: preferir no leer de él).
pub const BANDERAS: usize = 184;
pub const MALOS_CORRIMIENTO: usize = 185;
pub const MALOS_SECTORES: usize = 186;
pub const MALOS_DESDE: usize = 188;
pub const ACTUALIZADO: usize = 192;
pub const EVENTOS: usize = 200;
pub const SINCRONIZADO: usize = 208;
pub const SUMA: usize = 216;
pub const NUMEROS: usize = 220;
const PAPELES: usize = 256;

pub const RASGO_MAPA: u32 = 1;
pub const RASGO_RECUPERANDO: u32 = 2;
pub const RASGO_REMODELANDO: u32 = 4;
pub const RASGO_MALOS: u32 = 8;
pub const RASGO_REEMPLAZO: u32 = 16;
pub const RASGO_DESPLAZAMIENTO_NUEVO: u32 = 64;
pub const RASGO_RECUPERA_POR_MAPA: u32 = 128;
pub const RASGO_DIARIO: u32 = 512;
pub const RASGO_PPL: u32 = 1024 | 2048;
pub const RASGO_AGRUPADO: u32 = 256;
pub const RASGO_DISPOSICION_RAID0: u32 = 4096;
const RASGOS_CONOCIDOS: u32 = 1 | 2 | 4 | 8 | 16 | 32 | 64 | 128 | 256 | 512 | 1024 | 2048 | 4096;

pub const PAPEL_REPUESTO: u16 = 0xffff;
pub const PAPEL_FALLIDO: u16 = 0xfffe;

/// Imagen de un superbloque.
#[derive(Clone)]
pub struct Super(pub Vec<u8>);

impl Super {
    pub fn vacio() -> Super {
        Super(vec![0u8; LARGO])
    }

    pub fn u16(&self, en: usize) -> u16 {
        u16::from_le_bytes([self.0[en], self.0[en + 1]])
    }

    pub fn u32(&self, en: usize) -> u32 {
        let mut b = [0u8; 4];
        b.copy_from_slice(&self.0[en..en + 4]);
        u32::from_le_bytes(b)
    }

    pub fn u64(&self, en: usize) -> u64 {
        let mut b = [0u8; 8];
        b.copy_from_slice(&self.0[en..en + 8]);
        u64::from_le_bytes(b)
    }

    pub fn poner16(&mut self, en: usize, v: u16) {
        self.0[en..en + 2].copy_from_slice(&v.to_le_bytes());
    }

    pub fn poner32(&mut self, en: usize, v: u32) {
        self.0[en..en + 4].copy_from_slice(&v.to_le_bytes());
    }

    pub fn poner64(&mut self, en: usize, v: u64) {
        self.0[en..en + 8].copy_from_slice(&v.to_le_bytes());
    }

    pub fn uuid(&self, en: usize) -> [u8; 16] {
        let mut u = [0u8; 16];
        u.copy_from_slice(&self.0[en..en + 16]);
        u
    }

    pub fn nombre(&self) -> String {
        let n = &self.0[NOMBRE..NOMBRE + 32];
        let fin = n.iter().position(|b| *b == 0).unwrap_or(n.len());
        String::from_utf8_lossy(&n[..fin]).into_owned()
    }

    /// El papel del miembro número `n` según este superbloque.
    pub fn papel(&self, n: u32) -> u16 {
        if n >= self.u32(NUMEROS).min(MAX_NUMEROS) {
            return PAPEL_REPUESTO;
        }
        self.u16(PAPELES + 2 * n as usize)
    }

    pub fn poner_papel(&mut self, n: u32, papel: u16) {
        self.poner16(PAPELES + 2 * n as usize, papel);
    }

    /// Suma de las palabras de 32 bits de la cabecera y la tabla de papeles,
    /// con el campo de la suma en cero.
    fn suma(&self) -> u32 {
        let largo = PAPELES + 2 * self.u32(NUMEROS).min(MAX_NUMEROS) as usize;
        let mut total = 0u64;
        let mut en = 0;
        while en + 4 <= largo {
            if en != SUMA {
                total += u64::from(self.u32(en));
            }
            en += 4;
        }
        if largo - en == 2 {
            total += u64::from(self.u16(en));
        }
        (total as u32).wrapping_add((total >> 32) as u32)
    }

    pub fn sellar(&mut self) {
        let s = self.suma();
        self.poner32(SUMA, s);
    }

    pub fn info(&self, version: Version) -> InfoMiembro {
        let numero = self.u32(NUMERO);
        let papel = self.papel(numero);
        InfoMiembro {
            uuid: self.uuid(UUID),
            uuid_miembro: self.uuid(UUID_MIEMBRO),
            nombre: self.nombre(),
            // `buscar` ya rechazó los niveles que no existen aquí.
            nivel: Nivel::de_codigo(self.u32(NIVEL)).unwrap_or(Nivel::Lineal),
            version,
            lugares: self.u32(LUGARES),
            lugar: (u32::from(papel) < self.u32(LUGARES)).then_some(u32::from(papel)),
            repuesto: papel == PAPEL_REPUESTO,
            numero,
            eventos: self.u64(EVENTOS),
            bytes_por_miembro: self.u64(TAMANO).saturating_mul(512),
            datos_desde: self.u64(DATOS_DESDE).saturating_mul(512),
            bytes_datos: self.u64(DATOS_SECTORES).saturating_mul(512),
            trozo: self.u32(TROZO).saturating_mul(512),
            creado: self.u64(CREADO) & 0xff_ffff_ffff,
            limpio: self.u64(SINCRONIZADO) == u64::MAX,
            mapa_de_bits: self.u32(RASGOS) & RASGO_MAPA != 0,
        }
    }
}

/// Sectores de 512 bytes de un aparato.
pub fn sectores(ap: &(impl AparatoBloques + ?Sized)) -> u64 {
    ap.cantidad_bloques().saturating_mul(ap.tamano_bloque() as u64 / 512)
}

/// Lee desde el sector `sector`; el largo y la posición van alineados al
/// bloque del aparato.
pub fn leer_sectores(ap: &mut (impl AparatoBloques + ?Sized), sector: u64, destino: &mut [u8]) -> Result<(), ErrorBloques> {
    let por_bloque = ap.tamano_bloque() as u64 / 512;
    ap.leer(sector / por_bloque, destino)
}

pub fn escribir_sectores(ap: &mut (impl AparatoBloques + ?Sized), sector: u64, origen: &[u8]) -> Result<(), ErrorBloques> {
    let por_bloque = ap.tamano_bloque() as u64 / 512;
    ap.escribir(sector / por_bloque, origen)
}

/// Sector donde va el superbloque de una versión en un aparato de `total`
/// sectores; `None` si no cabe.
pub fn lugar(version: Version, total: u64) -> Option<u64> {
    match version {
        Version::V1_1 => (total >= 8).then_some(0),
        Version::V1_2 => (total >= 16).then_some(8),
        // Entre 8 y 12 KiB antes del final, en múltiplo de 4 KiB.
        Version::V1_0 => total.checked_sub(16).map(|s| s & !7),
    }
}

/// Comprueba que el aparato sirva para guardar un conjunto.
pub fn comprobar_aparato(ap: &(impl AparatoBloques + ?Sized), miembro: usize) -> Result<(), ErrorRaid> {
    let bs = ap.tamano_bloque();
    if !(512..=LARGO).contains(&bs) || !bs.is_power_of_two() {
        return Err(ErrorRaid::Superbloque { miembro, causa: format!("tamaño de bloque {} fuera de 512..4096", bs) });
    }
    Ok(())
}

/// Busca el superbloque en sus tres lugares; si hay varios, gana el creado
/// más tarde (lo que queda de conjuntos viejos es más antiguo).
pub fn buscar(ap: &mut (impl AparatoBloques + ?Sized), miembro: usize) -> Result<Option<(Version, Super)>, ErrorRaid> {
    comprobar_aparato(ap, miembro)?;
    let total = sectores(ap);
    let mut mejor: Option<(Version, Super)> = None;
    let mut fallo = None;
    for version in [Version::V1_2, Version::V1_1, Version::V1_0] {
        let Some(en) = lugar(version, total) else { continue };
        if en + 8 > total {
            continue;
        }
        let mut sb = Super::vacio();
        if let Err(causa) = leer_sectores(ap, en, &mut sb.0) {
            fallo = Some(ErrorRaid::Miembro { miembro, sector: en, operacion: "leer el superbloque", causa });
            continue;
        }
        if sb.u32(MAGIA) != MAGIA_MD || sb.u32(MAYOR) != 1 || sb.u64(SUPER_SECTOR) != en {
            continue;
        }
        if let Err(causa) = validar(&sb, version, total) {
            fallo = Some(ErrorRaid::Superbloque { miembro, causa });
            continue;
        }
        if mejor.as_ref().is_none_or(|(_, m)| sb.u64(CREADO) & 0xff_ffff_ffff > m.u64(CREADO) & 0xff_ffff_ffff) {
            mejor = Some((version, sb));
        }
    }
    match (mejor, fallo) {
        (Some(m), _) => Ok(Some(m)),
        (None, Some(e)) => Err(e),
        (None, None) => Ok(None),
    }
}

fn validar(sb: &Super, version: Version, total: u64) -> Result<(), String> {
    let numeros = sb.u32(NUMEROS);
    if numeros > MAX_NUMEROS {
        return Err(format!("dice tener {} números de miembro y caben {}", numeros, MAX_NUMEROS));
    }
    let suma = sb.suma();
    if suma != sb.u32(SUMA) {
        return Err(format!("la suma no cuadra: guarda {:#010x} y da {:#010x}", sb.u32(SUMA), suma));
    }
    let rasgos = sb.u32(RASGOS);
    if rasgos & !RASGOS_CONOCIDOS != 0 {
        return Err(format!("usa rasgos que no se conocen: {:#x}", rasgos & !RASGOS_CONOCIDOS));
    }
    if Nivel::de_codigo(sb.u32(NIVEL)).is_none() {
        return Err(format!("nivel {} desconocido", sb.u32(NIVEL) as i32));
    }
    if sb.u32(NUMERO) >= MAX_NUMEROS {
        return Err(format!("número de miembro {} fuera de la tabla", sb.u32(NUMERO)));
    }
    let (desde, cuantos) = (sb.u64(DATOS_DESDE), sb.u64(DATOS_SECTORES));
    let limite = match version {
        Version::V1_0 => sb.u64(SUPER_SECTOR),
        _ => total,
    };
    let fin = desde.checked_add(cuantos);
    if fin.is_none_or(|f| f > limite) {
        return Err(format!("el área de datos ({} sectores desde el {}) no cabe en el aparato ({})", cuantos, desde, limite));
    }
    if version != Version::V1_0 && desde < sb.u64(SUPER_SECTOR) + 8 {
        return Err(format!("el área de datos empieza en el sector {}, encima del superbloque", desde));
    }
    Ok(())
}
