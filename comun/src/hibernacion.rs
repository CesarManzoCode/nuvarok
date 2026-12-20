//! Formato de la imagen de hibernación (S4) y de la partición que la guarda.
//!
//! Lo comparten el núcleo (que toma la instantánea y la entrega por
//! `HibernacionLeer`), el programa de modo usuario que la escribe en el disco
//! y el cargador UEFI (que la busca, la valida, la carga y salta al núcleo
//! restaurado). Nada aquí reserva memoria ni depende de nada del núcleo.
//!
//! # La partición
//! Una partición GPT cuyo tipo es `GUID_PARTICION`. Nada más en el disco se
//! lee ni se escribe: el programa que escribe la imagen y el cargador buscan
//! esa partición por su tipo y, si no la hay, no hay hibernación. La imagen
//! empieza en el primer byte de la partición; lo que sigue a `bytes_totales`
//! no se usa.
//!
//! # La imagen (un flujo de páginas de 4 KiB)
//! | Páginas | Qué |
//! |---|---|
//! | 0 | `Encabezado` (el resto de la página en cero) |
//! | 1 .. 1 + `paginas_indice` | índice: `paginas_datos` `EntradaIndice`, 256 por página, ordenadas por `pfn` estrictamente creciente; el final de la última página en cero |
//! | 1 + `paginas_indice` .. | los datos: una página por entrada del índice, en el mismo orden |
//!
//! `bytes_totales = PAGINA * (1 + paginas_indice + paginas_datos)`.
//!
//! # Validez
//! Una imagen es válida si `firma == FIRMA_VALIDA`, la versión y el tamaño del
//! encabezado coinciden, el CRC32 del encabezado y el del índice cuadran y
//! cada página de datos tiene su `suma_pagina`. Quien escribe la imagen
//! escribe primero las páginas 1 en adelante, vacía la caché del disco y solo
//! al final escribe la página 0: una imagen a medias nunca tiene la firma.
//! El cargador, antes de saltar al núcleo restaurado, reemplaza la firma por
//! `FIRMA_USADA` en el disco: una imagen se restaura una sola vez.

use crate::arranque::{RegionMemoria, TipoRegion};

/// Tamaño de página de la imagen.
pub const PAGINA: u64 = 4096;
/// Tamaño de página como `usize`.
pub const PAGINA_USIZE: usize = PAGINA as usize;

/// GUID de tipo de partición GPT de la hibernación de Nuvarok
/// (`944A6696-5FF2-49A1-98E2-418D2834A387`), con la disposición de
/// `EFI_GUID`: los tres primeros campos en little endian.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GuidParticion {
    pub datos1: u32,
    pub datos2: u16,
    pub datos3: u16,
    pub datos4: [u8; 8],
}

impl GuidParticion {
    /// Los 16 bytes tal como están en una entrada de la tabla GPT.
    pub const fn bytes(&self) -> [u8; 16] {
        let a = self.datos1.to_le_bytes();
        let b = self.datos2.to_le_bytes();
        let c = self.datos3.to_le_bytes();
        let d = self.datos4;
        [a[0], a[1], a[2], a[3], b[0], b[1], c[0], c[1], d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7]]
    }
}

/// Tipo de la partición de hibernación de Nuvarok.
pub const GUID_PARTICION: GuidParticion = GuidParticion {
    datos1: 0x944A_6696,
    datos2: 0x5FF2,
    datos3: 0x49A1,
    datos4: [0x98, 0xE2, 0x41, 0x8D, 0x28, 0x34, 0xA3, 0x87],
};
/// El mismo GUID en texto, para herramientas de particiones.
pub const GUID_PARTICION_TEXTO: &str = "944A6696-5FF2-49A1-98E2-418D2834A387";

/// Firma de una imagen completa y sin usar: "NVKHIBER".
pub const FIRMA_VALIDA: u64 = u64::from_le_bytes(*b"NVKHIBER");
/// Firma que deja el cargador al restaurarla: "NVKUSADA".
pub const FIRMA_USADA: u64 = u64::from_le_bytes(*b"NVKUSADA");
/// Versión del formato. Cambia con cualquier cambio de campos o de disposición.
pub const VERSION: u32 = 1;

/// Entradas del índice por página.
pub const ENTRADAS_POR_PAGINA: u64 = PAGINA / core::mem::size_of::<EntradaIndice>() as u64;

/// Banderas de `Encabezado::banderas`.
pub mod bandera {
    /// La máquina tenía FACS y `firma_facs` es su firma de hardware.
    pub const CON_FACS: u32 = 1 << 0;
    /// El núcleo tenía servicios de ejecución de UEFI (`tabla_sistema_efi`).
    pub const CON_SERVICIOS_EJECUCION: u32 = 1 << 1;
    /// El núcleo usa páginas de 1 GiB en su mapa directo (informativo).
    pub const PAGINAS_1_GIB: u32 = 1 << 2;
}

/// Lo que el núcleo sabía de la pantalla del firmware.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PantallaImagen {
    pub fisica: u64,
    pub tamano: u64,
    pub ancho: u32,
    pub alto: u32,
    pub pixeles_por_linea: u32,
    pub formato: u32,
}

/// Encabezado de la imagen (página 0).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Encabezado {
    pub firma: u64,
    pub version: u32,
    /// `size_of::<Encabezado>()`.
    pub bytes_encabezado: u32,
    /// Número aleatorio de esta imagen; el buzón lo repite.
    pub identificador: u64,
    pub paginas_datos: u64,
    pub paginas_indice: u64,
    pub bytes_totales: u64,
    /// CRC32 de las `paginas_indice` páginas del índice, completas.
    pub crc_indice: u32,
    /// CRC32 de este encabezado con este campo en 0.
    pub crc_encabezado: u32,

    /// Dirección virtual de la entrada de 64 bits del núcleo al reanudar
    /// (contrato del trampolín: `rdi` = `contexto`, `rsi` = `cr3`).
    pub entrada: u64,
    /// Dirección virtual del contexto de la CPU de arranque.
    pub contexto: u64,
    /// Raíz física de las tablas de páginas con que se reanuda (sin PCID).
    pub cr3: u64,
    /// ID de APIC de la CPU de arranque: el cargador debe correr en la misma.
    pub apic_arranque: u32,
    /// Firma de hardware de la FACS (ACPI 6.5, 5.2.10) al hibernar.
    pub firma_facs: u32,
    /// `bandera::*`.
    pub banderas: u32,
    pub _relleno: u32,
    /// RSDP con que arrancó el núcleo.
    pub rsdp: u64,
    /// Tabla del sistema de UEFI en la zona EFI (virtual), 0 si no había.
    pub tabla_sistema_efi: u64,
    /// `huella_acpi` del mapa de memoria con que arrancó el núcleo.
    pub huella_acpi: u64,
    /// `huella_ejecucion` del mismo mapa.
    pub huella_ejecucion: u64,
    /// `huella_reservada` del mismo mapa (sin la pantalla).
    pub huella_reservada: u64,
    /// Página física del trampolín (bajo 1 MiB): tiene que ser RAM utilizable.
    pub trampolin: u64,
    /// Página física del buzón (`Buzon`), una de las páginas de la imagen.
    pub buzon: u64,
    pub pantalla: PantallaImagen,
    /// Hora de pared al tomar la instantánea (ns desde 1970).
    pub hora_pared_ns: i64,
    /// RAM que administraba el núcleo, en páginas (informativo).
    pub paginas_ram: u64,
}

const _: () = assert!(core::mem::size_of::<Encabezado>() <= PAGINA_USIZE);
const _: () = assert!(core::mem::size_of::<EntradaIndice>() == 16);
const _: () = assert!(core::mem::size_of::<Buzon>() <= PAGINA_USIZE);

/// Una entrada del índice: la página física donde va cada página de datos.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EntradaIndice {
    /// Número de página física de destino.
    pub pfn: u64,
    /// `suma_pagina` de sus datos.
    pub suma: u64,
}

/// Por qué una imagen no sirve.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FalloImagen {
    /// No hay imagen: la firma no es `FIRMA_VALIDA` (vacía, usada o ajena).
    SinFirma(u64),
    /// Otra versión del formato.
    Version(u32),
    /// Otro tamaño de encabezado.
    TamanoEncabezado(u32),
    /// El CRC32 del encabezado no cuadra (guardado, calculado).
    CrcEncabezado(u32, u32),
    /// Las cuentas de páginas no son coherentes entre sí.
    Cuentas,
    /// No cabe en la partición (bytes de la imagen, bytes de la partición).
    NoCabe(u64, u64),
}

impl FalloImagen {
    pub const fn descripcion(&self) -> &'static str {
        match self {
            FalloImagen::SinFirma(_) => "no hay imagen (firma ausente, usada o ajena)",
            FalloImagen::Version(_) => "la imagen es de otra versión del formato",
            FalloImagen::TamanoEncabezado(_) => "el encabezado tiene otro tamaño",
            FalloImagen::CrcEncabezado(_, _) => "el CRC32 del encabezado no cuadra",
            FalloImagen::Cuentas => "las cuentas de páginas del encabezado no son coherentes",
            FalloImagen::NoCabe(_, _) => "la imagen no cabe en la partición",
        }
    }
}

/// Páginas de índice para `paginas_datos` páginas de datos.
pub const fn paginas_de_indice(paginas_datos: u64) -> u64 {
    paginas_datos.div_ceil(ENTRADAS_POR_PAGINA)
}

/// Bytes de una imagen con `paginas_datos` páginas de datos.
pub const fn bytes_de_imagen(paginas_datos: u64) -> u64 {
    PAGINA * (1 + paginas_de_indice(paginas_datos) + paginas_datos)
}

impl Encabezado {
    /// Los bytes del encabezado.
    pub fn como_bytes(&self) -> &[u8] {
        // SEGURIDAD: `Encabezado` es `repr(C)` de enteros sin relleno
        // implícito (los campos están alineados y `_relleno` es explícito),
        // así que todos sus bytes están iniciados.
        unsafe { core::slice::from_raw_parts((self as *const Encabezado).cast::<u8>(), core::mem::size_of::<Encabezado>()) }
    }

    /// Lee un encabezado del comienzo de `bytes` (sin validar).
    pub fn leer(bytes: &[u8]) -> Option<Encabezado> {
        if bytes.len() < core::mem::size_of::<Encabezado>() {
            return None;
        }
        // SEGURIDAD: hay al menos `size_of::<Encabezado>()` bytes y cualquier
        // contenido es un `Encabezado` válido (solo enteros); la lectura no
        // exige alineación.
        Some(unsafe { bytes.as_ptr().cast::<Encabezado>().read_unaligned() })
    }

    /// CRC32 del encabezado con `crc_encabezado` en 0.
    pub fn crc_calculado(&self) -> u32 {
        let mut copia = *self;
        copia.crc_encabezado = 0;
        crc32(copia.como_bytes())
    }

    /// Pone `crc_encabezado`.
    pub fn sellar(&mut self) {
        self.crc_encabezado = self.crc_calculado();
    }

    /// Comprueba firma, versión, tamaño, CRC32 y cuentas. `capacidad` son
    /// los bytes de la partición (o `u64::MAX` si no importa).
    pub fn validar(&self, capacidad: u64) -> Result<(), FalloImagen> {
        if self.firma != FIRMA_VALIDA {
            return Err(FalloImagen::SinFirma(self.firma));
        }
        if self.version != VERSION {
            return Err(FalloImagen::Version(self.version));
        }
        if self.bytes_encabezado as usize != core::mem::size_of::<Encabezado>() {
            return Err(FalloImagen::TamanoEncabezado(self.bytes_encabezado));
        }
        let calculado = self.crc_calculado();
        if calculado != self.crc_encabezado {
            return Err(FalloImagen::CrcEncabezado(self.crc_encabezado, calculado));
        }
        if self.paginas_datos == 0
            || self.paginas_indice != paginas_de_indice(self.paginas_datos)
            || self.paginas_datos > (u64::MAX / PAGINA) / 2
            || self.bytes_totales != bytes_de_imagen(self.paginas_datos)
        {
            return Err(FalloImagen::Cuentas);
        }
        if self.bytes_totales > capacidad {
            return Err(FalloImagen::NoCabe(self.bytes_totales, capacidad));
        }
        Ok(())
    }
}

/// Firma del buzón tal como lo deja el núcleo al tomar la instantánea: "NVKBUZON".
pub const FIRMA_BUZON_NUCLEO: u64 = u64::from_le_bytes(*b"NVKBUZON");
/// Firma del buzón después de que el cargador lo llenó: "NVKCARGO".
pub const FIRMA_BUZON_CARGADOR: u64 = u64::from_le_bytes(*b"NVKCARGO");

/// Banderas de `Buzon::banderas`.
pub mod buzon {
    /// `SetVirtualAddressMap` aceptó el mismo mapa virtual de antes: los
    /// servicios de ejecución siguen valiendo.
    pub const SERVICIOS_EJECUCION_LISTOS: u32 = 1 << 0;
    /// El núcleo tenía servicios de ejecución y ya no valen (el mapa de las
    /// regiones de ejecución cambió o el firmware rechazó el mapa virtual).
    pub const SERVICIOS_EJECUCION_PERDIDOS: u32 = 1 << 1;
    /// La firma de hardware de la FACS cambió (no se restaura en ese caso;
    /// queda por si el cargador lo admite algún día).
    pub const FACS_DISTINTA: u32 = 1 << 2;
}

/// Lo que el cargador le cuenta al núcleo restaurado. Vive al comienzo de
/// la página `Encabezado::buzon`, que es una página de la imagen: el núcleo
/// la deja con `FIRMA_BUZON_NUCLEO` antes de la instantánea y el cargador la
/// llena en la copia que va a poner en su lugar.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Buzon {
    pub firma: u64,
    /// `Encabezado::identificador` de la imagen restaurada.
    pub identificador: u64,
    /// `buzon::*`.
    pub banderas: u32,
    /// Firma de hardware de la FACS en este arranque.
    pub firma_facs: u32,
    /// Estado de UEFI de `SetVirtualAddressMap` (0 si no se llamó o salió bien).
    pub estado_mapa_virtual: u64,
    /// Páginas que el cargador leyó directo a su lugar y páginas que tuvo que
    /// pasar por una copia intermedia.
    pub paginas_directas: u64,
    pub paginas_copiadas: u64,
    /// Funciones PCI a las que el cargador apagó el bus maestro.
    pub aparatos_sin_bus_maestro: u32,
    /// ID de APIC de la CPU en que corrió el cargador.
    pub apic: u32,
    /// TSC al empezar el cargador y al saltar al núcleo.
    pub tsc_inicio: u64,
    pub tsc_salto: u64,
    /// TSC al terminar de leer la imagen del disco.
    pub tsc_leida: u64,
}

// --- Sumas ---------------------------------------------------------------------------------

const fn tabla_crc32() -> [u32; 256] {
    let mut tabla = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            k += 1;
        }
        tabla[i] = c;
        i += 1;
    }
    tabla
}

static TABLA_CRC32: [u32; 256] = tabla_crc32();

/// Sigue un CRC32 (IEEE 802.3, el de UEFI y GPT) con más bytes. Se empieza
/// con `crc32_iniciar()` y se termina con `crc32_terminar`.
pub fn crc32_continuar(mut crc: u32, bytes: &[u8]) -> u32 {
    for &b in bytes {
        crc = TABLA_CRC32[((crc ^ u32::from(b)) & 0xFF) as usize] ^ (crc >> 8);
    }
    crc
}

pub const fn crc32_iniciar() -> u32 {
    !0
}

pub const fn crc32_terminar(crc: u32) -> u32 {
    !crc
}

/// CRC32 de `bytes`.
pub fn crc32(bytes: &[u8]) -> u32 {
    crc32_terminar(crc32_continuar(crc32_iniciar(), bytes))
}

/// Suma de una página de datos: mezcla cada palabra de 64 bits con su
/// posición (multiplicación y rotación), de modo que detecta palabras
/// cambiadas, perdidas o movidas. No es criptográfica: protege contra un
/// disco o una lectura que fallan, no contra quien escribe la partición.
pub fn suma_pagina(pagina: &[u8]) -> u64 {
    const K1: u64 = 0x9E37_79B9_7F4A_7C15;
    const K2: u64 = 0xC2B2_AE3D_27D4_EB4F;
    let mut h = K2 ^ pagina.len() as u64;
    for (i, trozo) in pagina.chunks_exact(8).enumerate() {
        let mut w = [0u8; 8];
        w.copy_from_slice(trozo);
        let palabra = u64::from_le_bytes(w) ^ (i as u64).wrapping_mul(K1);
        h = (h ^ palabra.wrapping_mul(K2)).rotate_left(29).wrapping_mul(K1);
    }
    h ^ (h >> 32)
}

// --- Huellas del mapa de memoria del firmware ----------------------------------------------

const FNV_BASE: u64 = 0xCBF2_9CE4_8422_2325;
const FNV_PRIMO: u64 = 0x0000_0100_0000_01B3;

fn fnv(mut h: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(FNV_PRIMO);
    }
    h
}

/// Un tramo del mapa de memoria para las huellas: inicio, páginas, tipo
/// (traducido a `TipoRegion` como lo traduce el cargador) y si tiene
/// EFI_MEMORY_RUNTIME.
#[derive(Clone, Copy, Debug)]
pub struct TramoMapa {
    pub inicio: u64,
    pub paginas: u64,
    pub tipo: TipoRegion,
    pub ejecucion: bool,
}

impl TramoMapa {
    /// Desde una región de `InfoArranque` (EFI_MEMORY_RUNTIME en el bit 31).
    pub fn desde_region(r: &RegionMemoria) -> TramoMapa {
        TramoMapa { inicio: r.inicio, paginas: r.paginas, tipo: r.tipo, ejecucion: r.atributos_efi & (1 << 31) != 0 }
    }
}

/// Une tramos contiguos que cumplen `clase` con el mismo valor y mezcla en la
/// huella (inicio, páginas, clase) de cada tramo unido. Los tramos deben venir
/// ordenados por inicio. Lo que cae en `hueco` (páginas `[inicio, fin)` en
/// bytes) no cuenta.
fn huella(tramos: impl Iterator<Item = TramoMapa>, hueco: (u64, u64), clase: impl Fn(&TramoMapa) -> Option<u32>) -> u64 {
    let mut h = FNV_BASE;
    let mut actual: Option<(u64, u64, u32)> = None;
    let cerrar = |h: &mut u64, t: (u64, u64, u32)| {
        *h = fnv(fnv(fnv(*h, &t.0.to_le_bytes()), &t.1.to_le_bytes()), &t.2.to_le_bytes());
    };
    let mut agregar = |h: &mut u64, inicio: u64, paginas: u64, c: u32| {
        if paginas == 0 {
            return;
        }
        actual = match actual {
            Some((i, p, k)) if k == c && i + p * PAGINA == inicio => Some((i, p + paginas, k)),
            Some(previo) => {
                cerrar(h, previo);
                Some((inicio, paginas, c))
            }
            None => Some((inicio, paginas, c)),
        };
    };
    for t in tramos.filter(|t| t.paginas != 0) {
        let Some(c) = clase(&t) else { continue };
        let fin = t.inicio.saturating_add(t.paginas.saturating_mul(PAGINA));
        let (hi, hf) = hueco;
        if hf <= t.inicio || hi >= fin || hi >= hf {
            agregar(&mut h, t.inicio, t.paginas, c);
        } else {
            if hi > t.inicio {
                agregar(&mut h, t.inicio, (hi - t.inicio) / PAGINA, c);
            }
            if hf < fin {
                agregar(&mut h, hf, (fin - hf) / PAGINA, c);
            }
        }
    }
    if let Some(previo) = actual {
        cerrar(&mut h, previo);
    }
    h
}

/// Huella de las regiones de ACPI (tablas recuperables y NVS): cada tramo
/// contiguo del mismo tipo con su inicio, páginas y tipo. Si cambia entre el
/// arranque que hibernó y el que restaura, el firmware movió algo que el
/// núcleo usa: no se restaura.
pub fn huella_acpi(tramos: impl Iterator<Item = TramoMapa>) -> u64 {
    huella(tramos, (0, 0), |t| matches!(t.tipo, TipoRegion::AcpiRecuperable | TipoRegion::AcpiNvs).then_some(t.tipo as u32))
}

/// Huella de las regiones de los servicios de ejecución de UEFI (las que
/// tienen EFI_MEMORY_RUNTIME), unidas si son contiguas. Si cambia, el mapa
/// virtual de antes ya no sirve y el núcleo restaurado sigue sin servicios
/// de ejecución.
pub fn huella_ejecucion(tramos: impl Iterator<Item = TramoMapa>) -> u64 {
    huella(tramos, (0, 0), |t| t.ejecucion.then_some(1))
}

/// Huella de lo que nunca es RAM del núcleo (NVS de ACPI, servicios de
/// ejecución, memoria defectuosa, persistente y reservada), unido si es
/// contiguo, sin lo que cae en `pantalla` (páginas del framebuffer, en bytes
/// `[inicio, fin)`). Si cambia, el firmware reservó memoria que el núcleo de
/// la imagen cree suya (o al revés): no se restaura.
pub fn huella_reservada(tramos: impl Iterator<Item = TramoMapa>, pantalla: (u64, u64)) -> u64 {
    huella(tramos, pantalla, |t| {
        matches!(
            t.tipo,
            TipoRegion::AcpiNvs | TipoRegion::ServiciosEjecucion | TipoRegion::Defectuosa | TipoRegion::Persistente | TipoRegion::Reservada
        )
        .then_some(1)
    })
}

/// Páginas del framebuffer `[fisica, fisica + tamano)` redondeadas a página,
/// en bytes: el `hueco` de `huella_reservada`.
pub const fn paginas_de_pantalla(fisica: u64, tamano: u64) -> (u64, u64) {
    (fisica & !(PAGINA - 1), (fisica + tamano + PAGINA - 1) & !(PAGINA - 1))
}
