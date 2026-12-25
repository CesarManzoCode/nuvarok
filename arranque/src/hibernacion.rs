//! Restaurar una imagen de hibernación (S4) al arrancar.
//!
//! Antes de leer el paquete de arranque, el cargador busca en cada disco
//! entero (Block I/O sin `LogicalPartition`) una tabla GPT con una partición
//! cuyo tipo sea `comun::hibernacion::GUID_PARTICION`, y en ella una imagen
//! con firma válida. Solo lee: nada de los discos se escribe, salvo el
//! encabezado de esa imagen en esa partición (la firma pasa a «usada»).
//!
//! # Qué hace con una imagen
//! 1. La valida (firma, versión, CRC32 del encabezado, cuentas, que quepa en
//!    la partición) y comprueba que la máquina sea la misma: CPU de arranque
//!    (ID de APIC), RSDP, firma de hardware de la FACS (ACPI 6.5, 5.2.10: si
//!    cambió, no se restaura), pantalla, huellas de las regiones de ACPI, de
//!    servicios de ejecución y reservadas del mapa de memoria, y que el
//!    trampolín y cada página de destino sean RAM que el sistema puede usar.
//! 2. Lee el índice (CRC32, números de página estrictamente crecientes).
//! 3. Reserva con `AllocatePages(AllocateAddress)` cada tramo de páginas de
//!    destino (partiendo en mitades lo que no se puede); lo que el firmware o
//!    el propio cargador ocupan queda «pendiente».
//! 4. Reserva páginas seguras (que no son destino de nada) para las copias
//!    pendientes, las tablas de páginas propias, la rutina final y sus datos.
//! 5. Lee los datos por un búfer de 4 MiB, comprueba la suma de cada página y
//!    la deja en su destino o, si está pendiente, en su copia segura.
//! 6. Marca la imagen como usada en el disco (escritura, vaciado y lectura de
//!    comprobación): una imagen se restaura una sola vez.
//! 7. Sale de los servicios de arranque, apaga el bus maestro de cada función
//!    PCI que no es puente, pantalla ni IOMMU (el firmware deja aparatos
//!    haciendo DMA después de salir, E-009), repite `SetVirtualAddressMap` con
//!    el mismo mapa virtual de antes si el núcleo tenía servicios de
//!    ejecución, llena el buzón del núcleo y salta a la rutina final.
//! 8. La rutina final (sin pila, en una página segura) carga tablas de
//!    páginas propias en identidad, copia cada página pendiente a su lugar,
//!    agrega a sus tablas la mitad alta del núcleo restaurado y salta a la
//!    entrada de reanudación del núcleo con `rdi` = contexto y `rsi` = CR3.
//!
//! # Si algo no cuadra
//! - Sin partición o sin imagen: arranque normal.
//! - Imagen inválida o máquina distinta (pasos 1 y 2): se marca usada y se
//!   arranca normal (una imagen vieja nunca se restaura después de un arranque
//!   normal, que podría haber cambiado los discos).
//! - Fallo después de empezar a reservar (pasos 3 a 5): se marca usada y se
//!   reinicia la máquina (lo reservado no se puede devolver con orden).
//! - Si no se puede marcar usada: el cargador se detiene mostrando el fallo
//!   (D-035): ni se restaura ni se arranca normal.

use core::arch::global_asm;
use core::ffi::c_void;
use core::mem::size_of;

use comun::arranque::pat;
use comun::hibernacion::{
    self as formato, Buzon, Encabezado, EntradaIndice, FIRMA_USADA, FIRMA_VALIDA, GUID_PARTICION,
    TramoMapa, bandera, buzon,
};

use crate::cpu;
use crate::fallo::{Causa, Fallo};
use crate::memoria;
use crate::paginas::GIB;
use crate::uefi::*;

const PASO: &str = "Restaurar la imagen de hibernación";
/// Marca de página pendiente en la copia del índice en memoria.
const PENDIENTE: u64 = 1 << 63;
/// Búfer de lectura de los datos (páginas).
const PAGINAS_REBOTE: usize = 1024;
/// Búfer de lectura de la tabla GPT (páginas).
const PAGINAS_GPT: usize = 8;
/// Mayor número de entradas de partición que se aceptan.
const MAX_ENTRADAS_GPT: u32 = 4096;
/// Mayor número de página física admitido en el índice (52 bits de dirección).
const PFN_MAXIMO: u64 = 1 << 40;
/// Tramos de destino que se reservan de una vez, como mucho.
const TRAMO_MAXIMO: u64 = 1 << 18;
/// Intentos de conseguir páginas seguras.
const INTENTOS_SEGURAS: usize = 64;
/// Funciones PCI recorridas como mucho por segmento.
const MAX_ECAM: usize = 8;

// --- Disco --------------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Disco {
    bloques: *mut ProtocoloBloques,
    medio: u32,
    bloque: u64,
    ultimo: u64,
}

impl Disco {
    /// Un disco entero, con medio, bloques de 512 a 4096 bytes y alineación
    /// que cumple una página.
    fn desde(bloques: *mut ProtocoloBloques) -> Option<Disco> {
        if bloques.is_null() {
            return None;
        }
        // SEGURIDAD: el firmware entregó la interfaz; su medio vale mientras
        // duran los servicios de arranque.
        let medio = unsafe { (*bloques).medio };
        if medio.is_null() {
            return None;
        }
        // SEGURIDAD: `medio` no es nulo y lo mantiene el firmware.
        let m = unsafe { &*medio };
        let bloque = u64::from(m.tamano_bloque);
        if m.presente == 0 || m.particion_logica != 0 || !bloque.is_power_of_two() || !(512..=4096).contains(&bloque) {
            return None;
        }
        if m.alineacion > 4096 {
            return None;
        }
        Some(Disco { bloques, medio: m.id, bloque, ultimo: m.ultimo_bloque })
    }

    fn dentro(&self, lba: u64, bytes: usize) -> bool {
        let bloques = bytes as u64 / self.bloque;
        bytes != 0 && bytes as u64 % self.bloque == 0 && lba.checked_add(bloques).is_some_and(|fin| fin <= self.ultimo + 1)
    }

    /// Lee `bytes` (múltiplo del bloque) desde `lba` a `destino` (alineado a página).
    fn leer(&self, lba: u64, destino: u64, bytes: usize) -> Result<(), Estado> {
        if !self.dentro(lba, bytes) {
            return Err(PARAMETRO_INVALIDO);
        }
        // SEGURIDAD: `destino` son `bytes` propios, alineados a página; la
        // interfaz es la del firmware.
        resultado(unsafe { ((*self.bloques).leer)(self.bloques, self.medio, lba, bytes, destino as *mut c_void) })
    }

    fn escribir(&self, lba: u64, origen: u64, bytes: usize) -> Result<(), Estado> {
        if !self.dentro(lba, bytes) {
            return Err(PARAMETRO_INVALIDO);
        }
        // SEGURIDAD: como en `leer`.
        resultado(unsafe { ((*self.bloques).escribir)(self.bloques, self.medio, lba, bytes, origen as *const c_void) })
    }

    fn vaciar(&self) -> Result<(), Estado> {
        // SEGURIDAD: la interfaz es la del firmware.
        resultado(unsafe { ((*self.bloques).vaciar)(self.bloques) })
    }
}

/// La partición de hibernación hallada.
#[derive(Clone, Copy)]
struct Particion {
    disco: Disco,
    primero: u64,
    ultimo: u64,
}

impl Particion {
    fn bytes(&self) -> u64 {
        (self.ultimo - self.primero + 1).saturating_mul(self.disco.bloque)
    }

    /// LBA del byte `desplazamiento` de la partición (múltiplo del bloque).
    fn lba(&self, desplazamiento: u64) -> u64 {
        self.primero + desplazamiento / self.disco.bloque
    }

    /// Bloques que ocupa la página 0 (el encabezado).
    fn bytes_encabezado(&self) -> usize {
        formato::PAGINA_USIZE.max(self.disco.bloque as usize)
    }
}

/// Páginas reservadas al firmware para uso pasajero.
struct Temporal {
    inicio: u64,
    paginas: usize,
}

impl Temporal {
    fn nueva(firmware: &Firmware, paginas: usize) -> Result<Temporal, Estado> {
        let inicio = firmware.reservar_paginas(RESERVA_CUALQUIERA, MEM_CARGADOR_DATOS, paginas, 0)?;
        Ok(Temporal { inicio, paginas })
    }

    fn soltar(self, firmware: &Firmware) {
        let _ = firmware.liberar_paginas(self.inicio, self.paginas);
    }

    fn bytes(&self) -> &[u8] {
        // SEGURIDAD: páginas propias, en identidad mientras duran los servicios de arranque.
        unsafe { core::slice::from_raw_parts(self.inicio as *const u8, self.paginas * PAGINA as usize) }
    }

    fn bytes_mut(&mut self) -> &mut [u8] {
        // SEGURIDAD: como en `bytes`.
        unsafe { core::slice::from_raw_parts_mut(self.inicio as *mut u8, self.paginas * PAGINA as usize) }
    }
}

fn leer_u32(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}

fn leer_u64(b: &[u8], i: usize) -> u64 {
    u64::from(leer_u32(b, i)) | (u64::from(leer_u32(b, i + 4)) << 32)
}

/// Lee la GPT de `disco` y llama a `f(primer_lba, ultimo_lba)` por cada
/// partición de hibernación de Nuvarok. `Err` con el motivo si la GPT no vale.
fn particiones_de(disco: &Disco, temporal: &mut Temporal, mut f: impl FnMut(u64, u64)) -> Result<(), &'static str> {
    let bloque = disco.bloque as usize;
    disco.leer(1, temporal.inicio, bloque).map_err(|_| "no se pudo leer el LBA 1")?;
    let cabecera = &temporal.bytes()[..bloque];
    if &cabecera[..8] != b"EFI PART" {
        return Err("sin GPT");
    }
    let tamano = leer_u32(cabecera, 12) as usize;
    if !(92..=bloque).contains(&tamano) {
        return Err("cabecera GPT de tamaño inválido");
    }
    let crc_guardado = leer_u32(cabecera, 16);
    let mut crc = formato::crc32_iniciar();
    crc = formato::crc32_continuar(crc, &cabecera[..16]);
    crc = formato::crc32_continuar(crc, &[0; 4]);
    crc = formato::crc32_continuar(crc, &cabecera[20..tamano]);
    if formato::crc32_terminar(crc) != crc_guardado {
        return Err("el CRC32 de la cabecera GPT no cuadra");
    }
    let lba_entradas = leer_u64(cabecera, 72);
    let cantidad = leer_u32(cabecera, 80);
    let tam_entrada = leer_u32(cabecera, 84) as usize;
    let crc_entradas = leer_u32(cabecera, 88);
    if cantidad > MAX_ENTRADAS_GPT || !tam_entrada.is_power_of_two() || !(128..=4096).contains(&tam_entrada) {
        return Err("tabla de particiones GPT con medidas inválidas");
    }
    let total = cantidad as usize * tam_entrada;
    let trozo = temporal.paginas * PAGINA as usize;
    let mut crc = formato::crc32_iniciar();
    let mut halladas: [(u64, u64); 8] = [(0, 0); 8];
    let mut cuenta = 0usize;
    let mut hecho = 0usize;
    let guid = GUID_PARTICION.bytes();
    while hecho < total {
        let leer = (total - hecho).min(trozo).div_ceil(bloque) * bloque;
        let lba = lba_entradas + (hecho / bloque) as u64;
        disco.leer(lba, temporal.inicio, leer).map_err(|_| "no se pudo leer la tabla de particiones")?;
        let usados = (total - hecho).min(trozo);
        let datos = &temporal.bytes()[..usados];
        crc = formato::crc32_continuar(crc, datos);
        for entrada in datos.chunks_exact(tam_entrada) {
            if entrada[..16] == guid && cuenta < halladas.len() {
                halladas[cuenta] = (leer_u64(entrada, 32), leer_u64(entrada, 40));
                cuenta += 1;
            }
        }
        hecho += usados;
    }
    if formato::crc32_terminar(crc) != crc_entradas {
        return Err("el CRC32 de la tabla de particiones GPT no cuadra");
    }
    for &(primero, ultimo) in &halladas[..cuenta] {
        if primero != 0 && ultimo >= primero && ultimo <= disco.ultimo {
            f(primero, ultimo);
        }
    }
    Ok(())
}

/// Busca la partición de hibernación con una imagen de firma válida.
fn buscar(firmware: &Firmware) -> Result<Option<(Particion, Encabezado)>, Fallo> {
    let (manijas, cantidad) = match firmware.localizar_manijas(&GUID_BLOQUES) {
        Ok(r) => r,
        Err(NO_ENCONTRADO) => {
            hecho!("no hay aparatos de bloques");
            return Ok(None);
        }
        Err(e) => {
            aviso!("no se pudieron listar los aparatos de bloques ({}); arranque normal", nombre_estado(e));
            return Ok(None);
        }
    };
    let mut temporal = Temporal::nueva(firmware, PAGINAS_GPT)
        .map_err(|e| Fallo::nuevo(PASO, Causa::UefiEn("reservar el búfer de la GPT", e)))?;
    let mut discos = 0usize;
    let mut particiones = 0usize;
    let mut hallada: Option<(Particion, Encabezado)> = None;
    let mut otras_validas = 0usize;
    for i in 0..cantidad {
        // SEGURIDAD: el firmware devolvió `cantidad` manijas en `manijas`.
        let manija = unsafe { *manijas.add(i) };
        let Ok(interfaz) = firmware.manejar_protocolo(manija, &GUID_BLOQUES) else { continue };
        let Some(disco) = Disco::desde(interfaz.cast()) else { continue };
        discos += 1;
        let mut candidatas: [(u64, u64); 8] = [(0, 0); 8];
        let mut n = 0usize;
        if particiones_de(&disco, &mut temporal, |a, b| {
            if n < candidatas.len() {
                candidatas[n] = (a, b);
                n += 1;
            }
        })
        .is_err()
        {
            continue;
        }
        for &(primero, ultimo) in &candidatas[..n] {
            particiones += 1;
            let p = Particion { disco, primero, ultimo };
            let bytes = p.bytes_encabezado();
            if bytes > temporal.paginas * PAGINA as usize || p.disco.leer(primero, temporal.inicio, bytes).is_err() {
                aviso!("no se pudo leer el comienzo de una partición de hibernación");
                continue;
            }
            let Some(e) = Encabezado::leer(temporal.bytes()) else { continue };
            if e.firma != FIRMA_VALIDA {
                continue;
            }
            if hallada.is_none() {
                hallada = Some((p, e));
            } else {
                otras_validas += 1;
            }
        }
    }
    // SEGURIDAD: el arreglo lo reservó el firmware en `localizar_manijas` y no se usa más.
    unsafe { firmware.liberar_pool(manijas.cast()) };
    temporal.soltar(firmware);
    match &hallada {
        None if particiones == 0 => hecho!("{} discos, sin partición de hibernación de Nuvarok", discos),
        None => hecho!("{} particiones de hibernación, ninguna con imagen", particiones),
        Some((p, e)) => {
            hecho!(
                "imagen de {} MiB ({} páginas) en una partición de {} MiB",
                e.bytes_totales >> 20,
                e.paginas_datos,
                p.bytes() >> 20
            );
            if otras_validas != 0 {
                aviso!("hay {} imágenes válidas más en otras particiones; se usa la primera", otras_validas);
            }
        }
    }
    Ok(hallada)
}

/// Marca la imagen como usada: firma `FIRMA_USADA` en el disco, vaciado y lectura de comprobación.
fn invalidar(firmware: &Firmware, p: &Particion, identificador: u64) -> Result<(), Fallo> {
    const QUE: &str = "Marcar la imagen de hibernación como usada";
    let bytes = p.bytes_encabezado();
    let mut t = Temporal::new_o_fallo(firmware, bytes.div_ceil(PAGINA as usize), QUE)?;
    let r = (|| {
        p.disco.leer(p.primero, t.inicio, bytes).map_err(|e| Fallo::nuevo(QUE, Causa::UefiEn("leer el encabezado", e)))?;
        let mut e = Encabezado::leer(t.bytes()).ok_or(Fallo::mensaje(QUE, "encabezado ilegible"))?;
        if e.identificador != identificador {
            return Err(Fallo::mensaje(QUE, "el encabezado cambió en el disco mientras se restauraba"));
        }
        e.firma = FIRMA_USADA;
        let n = size_of::<Encabezado>();
        t.bytes_mut()[..n].copy_from_slice(e.como_bytes());
        p.disco.escribir(p.primero, t.inicio, bytes).map_err(|e| Fallo::nuevo(QUE, Causa::UefiEn("escribir el encabezado", e)))?;
        p.disco.vaciar().map_err(|e| Fallo::nuevo(QUE, Causa::UefiEn("vaciar la caché del disco", e)))?;
        t.bytes_mut()[..8].fill(0);
        p.disco.leer(p.primero, t.inicio, bytes).map_err(|e| Fallo::nuevo(QUE, Causa::UefiEn("volver a leer el encabezado", e)))?;
        if leer_u64(t.bytes(), 0) != FIRMA_USADA {
            return Err(Fallo::mensaje(QUE, "el disco no guardó la marca de imagen usada"));
        }
        Ok(())
    })();
    t.soltar(firmware);
    r
}

impl Temporal {
    fn new_o_fallo(firmware: &Firmware, paginas: usize, que: &'static str) -> Result<Temporal, Fallo> {
        Temporal::nueva(firmware, paginas).map_err(|e| Fallo::nuevo(que, Causa::UefiEn("reservar memoria", e)))
    }
}

// --- La máquina ---------------------------------------------------------------------------

/// ID de APIC de esta CPU (x2APIC si la hoja 0xB lo da).
fn id_apic() -> u32 {
    if cpu::cpuid(0, 0).eax >= 0xB && cpu::cpuid(0xB, 0).ebx & 0xFFFF != 0 {
        cpu::cpuid(0xB, 0).edx
    } else {
        cpu::cpuid(1, 0).ebx >> 24
    }
}

/// RSDP de la tabla de configuración (2.0 o, si no, 1.0).
fn rsdp(firmware: &Firmware) -> u64 {
    // SEGURIDAD: la tabla del sistema y su configuración valen mientras
    // duran los servicios de arranque; se leen `cantidad` entradas.
    let (cantidad, entradas) = unsafe {
        let t = &*firmware.tabla_sistema();
        (t.cantidad_configuracion, t.configuracion)
    };
    let mut uno = 0;
    if entradas.is_null() {
        return 0;
    }
    for i in 0..cantidad {
        // SEGURIDAD: `i < cantidad`.
        let e = unsafe { &*entradas.add(i) };
        if e.guid == GUID_ACPI_2 {
            return e.tabla as u64;
        }
        if e.guid == GUID_ACPI_1 {
            uno = e.tabla as u64;
        }
    }
    uno
}

/// # Seguridad
/// `direccion` es memoria legible mapeada en identidad.
unsafe fn leer_fisica<T: Copy>(direccion: u64) -> T {
    // SEGURIDAD: lo garantiza quien llama; sin exigir alineación.
    unsafe { (direccion as *const T).read_unaligned() }
}

/// Recorre las tablas de la XSDT (o RSDT): `f(firma, dirección)`.
fn tablas_acpi(rsdp: u64, mut f: impl FnMut([u8; 4], u64)) {
    if rsdp == 0 {
        return;
    }
    // SEGURIDAD: el RSDP y las tablas que nombra son memoria del firmware
    // (ACPI) en identidad; se leen solo dentro de su largo declarado.
    unsafe {
        let revision: u8 = leer_fisica(rsdp + 15);
        let (raiz, ancho) = if revision >= 2 && leer_fisica::<u64>(rsdp + 24) != 0 {
            (leer_fisica::<u64>(rsdp + 24), 8u64)
        } else {
            (u64::from(leer_fisica::<u32>(rsdp + 16)), 4u64)
        };
        if raiz == 0 {
            return;
        }
        let largo = u64::from(leer_fisica::<u32>(raiz + 4));
        if !(36..=1 << 20).contains(&largo) {
            return;
        }
        let mut i = raiz + 36;
        while i + ancho <= raiz + largo {
            let t = if ancho == 8 { leer_fisica::<u64>(i) } else { u64::from(leer_fisica::<u32>(i)) };
            if t != 0 {
                f(leer_fisica::<[u8; 4]>(t), t);
            }
            i += ancho;
        }
    }
}

/// Firma de hardware de la FACS, si se halla.
fn firma_facs(rsdp: u64) -> Option<u32> {
    let mut facs = 0u64;
    tablas_acpi(rsdp, |firma, t| {
        if &firma == b"FACP" {
            // SEGURIDAD: la FADT es una tabla ACPI en identidad; se lee dentro de su largo.
            unsafe {
                let largo: u32 = leer_fisica(t + 4);
                let x = if largo >= 140 { leer_fisica::<u64>(t + 132) } else { 0 };
                facs = if x != 0 { x } else { u64::from(leer_fisica::<u32>(t + 36)) };
            }
        }
    });
    if facs == 0 {
        return None;
    }
    // SEGURIDAD: la FACS está en memoria NVS de ACPI, en identidad.
    unsafe { (&leer_fisica::<[u8; 4]>(facs) == b"FACS").then(|| leer_fisica::<u32>(facs + 8)) }
}

/// Regiones ECAM de la MCFG: (base, segmento, bus inicial, bus final).
fn ecam(rsdp: u64) -> ([(u64, u16, u8, u8); MAX_ECAM], usize) {
    let mut regiones = [(0u64, 0u16, 0u8, 0u8); MAX_ECAM];
    let mut n = 0;
    tablas_acpi(rsdp, |firma, t| {
        if &firma != b"MCFG" {
            return;
        }
        // SEGURIDAD: la MCFG es una tabla ACPI en identidad; se lee dentro de su largo.
        unsafe {
            let largo = u64::from(leer_fisica::<u32>(t + 4));
            let mut i = t + 44;
            while i + 16 <= t + largo && n < MAX_ECAM {
                regiones[n] = (leer_fisica(i), leer_fisica(i + 8), leer_fisica(i + 10), leer_fisica(i + 11));
                n += 1;
                i += 16;
            }
        }
    });
    (regiones, n)
}

/// Apaga el bus maestro de cada función PCI de tipo 0 que no sea pantalla,
/// puente ni IOMMU. Después de `ExitBootServices`, con la identidad del
/// firmware. Devuelve cuántas tocó.
fn apagar_bus_maestro(regiones: &[(u64, u16, u8, u8)]) -> u32 {
    let mut cuenta = 0;
    for &(base, _, inicio, fin) in regiones {
        for bus in inicio..=fin {
            for disp in 0..32u64 {
                for func in 0..8u64 {
                    let d = base + (u64::from(bus) << 20) + (disp << 15) + (func << 12);
                    // SEGURIDAD: el espacio ECAM que declara la MCFG está mapeado
                    // en identidad por el firmware; lecturas y escrituras de 16
                    // bits alineadas a registros de configuración.
                    unsafe {
                        let fabricante = core::ptr::read_volatile(d as *const u16);
                        if fabricante == 0xFFFF {
                            if func == 0 {
                                break;
                            }
                            continue;
                        }
                        let cabecera = core::ptr::read_volatile((d + 0x0E) as *const u8);
                        let clase = core::ptr::read_volatile((d + 0x0B) as *const u8);
                        let subclase = core::ptr::read_volatile((d + 0x0A) as *const u8);
                        let es_iommu = clase == 0x08 && subclase == 0x06;
                        if cabecera & 0x7F == 0 && clase != 0x06 && clase != 0x03 && !es_iommu {
                            let comando = core::ptr::read_volatile((d + 0x04) as *const u16);
                            if comando & (1 << 2) != 0 {
                                core::ptr::write_volatile((d + 0x04) as *mut u16, comando & !(1 << 2));
                                cuenta += 1;
                            }
                        }
                        if func == 0 && cabecera & 0x80 == 0 {
                            break;
                        }
                    }
                }
            }
        }
    }
    cuenta
}

/// Tipo de memoria de UEFI donde puede ir una página de la imagen.
fn usable(tipo: u32) -> bool {
    matches!(
        tipo,
        MEM_CONVENCIONAL | MEM_CARGADOR_CODIGO | MEM_CARGADOR_DATOS | MEM_SERVICIOS_CODIGO | MEM_SERVICIOS_DATOS | MEM_ACPI_RECUPERABLE
    )
}

/// Lo que se saca del mapa de memoria actual.
struct DelMapa {
    huella_acpi: u64,
    huella_ejecucion: u64,
    huella_reservada: u64,
    /// Tramos usables `[inicio, fin)` ordenados y unidos, en `tramos`.
    tramos: Temporal,
    cantidad: usize,
    fin_ram: u64,
}

impl DelMapa {
    fn lista(&self) -> &[(u64, u64)] {
        // SEGURIDAD: `tramos` tiene al menos `cantidad` pares escritos.
        unsafe { core::slice::from_raw_parts(self.tramos.inicio as *const (u64, u64), self.cantidad) }
    }

    /// ¿Está `[inicio, fin)` dentro de un tramo usable?
    fn usable(&self, inicio: u64, fin: u64) -> bool {
        let l = self.lista();
        let i = l.partition_point(|&(a, _)| a <= inicio);
        i > 0 && fin <= l[i - 1].1
    }
}

fn leer_del_mapa(firmware: &Firmware, pantalla: (u64, u64)) -> Result<DelMapa, Fallo> {
    const QUE: &str = "Mapa de memoria para la hibernación";
    let buffer = memoria::reservar_buffer(firmware, 0, QUE)?;
    let mapa = memoria::leer_mapa(firmware, &buffer).map_err(|(e, _)| Fallo::nuevo(QUE, Causa::UefiEn("GetMemoryMap", e)))?;
    let n = mapa.cantidad();
    let paginas = (n * size_of::<TramoMapa>().max(16)).div_ceil(PAGINA as usize).max(1);
    let todos = Temporal::new_o_fallo(firmware, paginas, QUE)?;
    let mut tramos = Temporal::new_o_fallo(firmware, paginas, QUE)?;
    // SEGURIDAD: `todos` mide al menos `n` `TramoMapa`; páginas propias.
    let lista = unsafe { core::slice::from_raw_parts_mut(todos.inicio as *mut TramoMapa, n) };
    let mut fin_ram = 0u64;
    for (i, t) in lista.iter_mut().enumerate() {
        let d = mapa.descriptor(i);
        *t = TramoMapa {
            inicio: d.fisica,
            paginas: d.paginas,
            tipo: memoria::tipo_de_region(d.tipo),
            ejecucion: d.atributos & ATRIBUTO_EJECUCION != 0,
        };
        if usable(d.tipo) {
            fin_ram = fin_ram.max(d.fisica + d.paginas * PAGINA);
        }
    }
    lista.sort_unstable_by_key(|t| t.inicio);
    let huella_acpi = formato::huella_acpi(lista.iter().copied());
    let huella_ejecucion = formato::huella_ejecucion(lista.iter().copied());
    let huella_reservada = formato::huella_reservada(lista.iter().copied(), pantalla);
    // Tramos usables, por el tipo de UEFI (se vuelve a recorrer el mapa).
    // SEGURIDAD: `tramos` mide al menos `n` pares; páginas propias.
    let usables = unsafe { core::slice::from_raw_parts_mut(tramos.bytes_mut().as_mut_ptr().cast::<(u64, u64)>(), n) };
    let mut m = 0usize;
    for i in 0..n {
        let d = mapa.descriptor(i);
        if usable(d.tipo) && d.paginas != 0 {
            usables[m] = (d.fisica, d.fisica + d.paginas * PAGINA);
            m += 1;
        }
    }
    usables[..m].sort_unstable();
    let mut unidos = 0usize;
    for i in 0..m {
        let (a, b) = usables[i];
        if unidos > 0 && usables[unidos - 1].1 >= a {
            usables[unidos - 1].1 = usables[unidos - 1].1.max(b);
        } else {
            usables[unidos] = (a, b);
            unidos += 1;
        }
    }
    todos.soltar(firmware);
    let _ = firmware.liberar_paginas(buffer.inicio, buffer.paginas);
    Ok(DelMapa { huella_acpi, huella_ejecucion, huella_reservada, tramos, cantidad: unidos, fin_ram })
}

// --- El índice ----------------------------------------------------------------------------

struct Indice {
    inicio: u64,
    paginas: usize,
    cantidad: u64,
}

impl Indice {
    fn entradas(&self) -> &mut [EntradaIndice] {
        // SEGURIDAD: `paginas` propias con al menos `cantidad` entradas.
        unsafe { core::slice::from_raw_parts_mut(self.inicio as *mut EntradaIndice, self.cantidad as usize) }
    }

    fn pfn(&self, k: u64) -> u64 {
        self.entradas()[k as usize].pfn & !PENDIENTE
    }

    fn pendiente(&self, k: u64) -> bool {
        self.entradas()[k as usize].pfn & PENDIENTE != 0
    }

    /// Primera entrada con pfn >= `pfn`.
    fn desde(&self, pfn: u64) -> u64 {
        self.entradas().partition_point(|e| e.pfn & !PENDIENTE < pfn) as u64
    }

    /// ¿Alguna página de `[inicio, inicio + paginas)` es destino?
    fn toca(&self, inicio: u64, paginas: u64) -> bool {
        let k = self.desde(inicio / PAGINA);
        k < self.cantidad && self.pfn(k) < inicio / PAGINA + paginas
    }
}

/// Reserva en su lugar las páginas `k0..k0 + n` del índice (de pfn
/// consecutivos); lo que no se puede queda pendiente. Devuelve las directas.
fn reservar_tramo(firmware: &Firmware, indice: &Indice, k0: u64, n: u64) -> u64 {
    if firmware.reservar_paginas(RESERVA_EXACTA, MEM_CARGADOR_DATOS, n as usize, indice.pfn(k0) * PAGINA).is_ok() {
        return n;
    }
    if n == 1 {
        indice.entradas()[k0 as usize].pfn |= PENDIENTE;
        return 0;
    }
    let mitad = n / 2;
    reservar_tramo(firmware, indice, k0, mitad) + reservar_tramo(firmware, indice, k0 + mitad, n - mitad)
}

/// Páginas contiguas que no son destino de ninguna página de la imagen.
/// Las que lo son quedan reservadas (para que el firmware no las vuelva a dar)
/// y se intenta otra vez.
fn reservar_seguras(firmware: &Firmware, indice: &Indice, paginas: usize) -> Result<u64, Estado> {
    for _ in 0..INTENTOS_SEGURAS {
        let inicio = firmware.reservar_paginas(RESERVA_CUALQUIERA, MEM_CARGADOR_DATOS, paginas, 0)?;
        if !indice.toca(inicio, paginas as u64) {
            return Ok(inicio);
        }
    }
    Err(SIN_RECURSOS)
}

// --- Rutina final ---------------------------------------------------------------------------

/// Datos de la rutina final (en una página segura).
#[repr(C)]
struct DatosFinales {
    /// Raíz de las tablas propias (identidad).
    cr3_propio: u64,
    /// Pares (origen, destino) de páginas pendientes.
    pares: u64,
    cantidad: u64,
    /// CR3 del núcleo restaurado (sin PCID).
    cr3_nucleo: u64,
    entrada: u64,
    contexto: u64,
}

const _: () = assert!(core::mem::offset_of!(DatosFinales, contexto) == 40);

global_asm!(
    r#"
    .p2align 4
    .globl nuvarok_hibernacion_final_inicio
nuvarok_hibernacion_final_inicio:
    cli
    cld
    movq %rdi, %r10
    movq 0(%r10), %rax
    movq %rax, %cr3
    movq 8(%r10), %r8
    movq 16(%r10), %r9
1:
    testq %r9, %r9
    jz 2f
    movq 0(%r8), %rsi
    movq 8(%r8), %rdi
    movl $512, %ecx
    rep movsq
    addq $16, %r8
    decq %r9
    jmp 1b
2:
    movq 24(%r10), %rsi
    addq $2048, %rsi
    movq 0(%r10), %rdi
    addq $2048, %rdi
    movl $256, %ecx
    rep movsq
    movq 0(%r10), %rax
    movq %rax, %cr3
    movq 32(%r10), %rax
    movq 40(%r10), %rdi
    movq 24(%r10), %rsi
    jmpq *%rax
    .globl nuvarok_hibernacion_final_fin
nuvarok_hibernacion_final_fin:
    "#,
    options(att_syntax)
);

unsafe extern "C" {
    static nuvarok_hibernacion_final_inicio: u8;
    static nuvarok_hibernacion_final_fin: u8;
}

/// Arma tablas de identidad de `[0, fin)` en páginas seguras; devuelve la raíz.
fn armar_identidad(firmware: &Firmware, indice: &Indice, fin: u64, usa_gib: bool) -> Result<u64, Estado> {
    let gibs = fin.div_ceil(GIB).max(1);
    let pdpts = gibs.div_ceil(512);
    let pds = if usa_gib { 0 } else { gibs };
    let paginas = (1 + pdpts + pds) as usize;
    let base = reservar_seguras(firmware, indice, paginas)?;
    // SEGURIDAD: páginas propias seguras en identidad.
    unsafe { core::ptr::write_bytes(base as *mut u8, 0, paginas * PAGINA as usize) };
    let escribir = |tabla: u64, i: u64, valor: u64| {
        // SEGURIDAD: `tabla` es una de las páginas de arriba; `i < 512`.
        unsafe { ((tabla + i * 8) as *mut u64).write(valor) }
    };
    let raiz = base;
    const PRESENTE_ESCRIBIBLE: u64 = 0x3;
    const GRANDE: u64 = 0x80;
    for p in 0..pdpts {
        escribir(raiz, p, (base + (1 + p) * PAGINA) | PRESENTE_ESCRIBIBLE);
    }
    for g in 0..gibs {
        let pdpt = base + (1 + g / 512) * PAGINA;
        if usa_gib {
            escribir(pdpt, g % 512, (g * GIB) | PRESENTE_ESCRIBIBLE | GRANDE);
        } else {
            let pd = base + (1 + pdpts + g) * PAGINA;
            escribir(pdpt, g % 512, pd | PRESENTE_ESCRIBIBLE);
            for m in 0..512 {
                escribir(pd, m, (g * GIB + m * (2 << 20)) | PRESENTE_ESCRIBIBLE | GRANDE);
            }
        }
    }
    Ok(raiz)
}

/// Reinicia la máquina por los servicios de ejecución (antes de salir de los
/// de arranque). Si vuelve, se detiene.
fn reiniciar(firmware: &Firmware) -> ! {
    imprimirln!("\x1b[93mSe reinicia la máquina en 10 s para arrancar desde cero.\x1b[0m");
    let _ = firmware.esperar(10_000_000);
    // SEGURIDAD: la tabla del sistema y la de servicios de ejecución son las
    // del firmware; `ResetSystem` está en el desplazamiento 104 y no vuelve.
    unsafe {
        let servicios = (*firmware.tabla_sistema()).servicios_ejecucion as u64;
        if servicios != 0 {
            let f: ReiniciarSistema = core::mem::transmute::<u64, ReiniciarSistema>(leer_fisica::<u64>(servicios + SERVICIOS_EJECUCION_REINICIAR as u64));
            f(0, EXITO, 0, core::ptr::null());
        }
    }
    cpu::detener()
}

// --- Entrada --------------------------------------------------------------------------------

/// Busca una imagen y, si la hay y vale, restaura el sistema (no vuelve).
/// Devuelve el firmware para arrancar normal si no hay imagen o no se puede
/// restaurar; `Err` solo si no se pudo marcar la imagen como usada.
pub fn intentar(firmware: Firmware, sistema: *mut TablaSistema, tsc_inicio: u64) -> Result<Firmware, Fallo> {
    paso!("Buscando una imagen de hibernación");
    let Some((particion, e)) = buscar(&firmware)? else {
        return Ok(firmware);
    };

    // 1. Encabezado y máquina.
    paso!("Comprobando la imagen y la máquina");
    if let Err(f) = e.validar(particion.bytes()) {
        aviso!("{}; no se restaura", f.descripcion());
        return descartar(firmware, &particion, e.identificador);
    }
    let pantalla = crate::pantalla::datos_pantalla();
    let tramo_pantalla = pantalla.map_or((0, 0), |p| formato::paginas_de_pantalla(p.fisica, p.tamano));
    let del_mapa = match leer_del_mapa(&firmware, tramo_pantalla) {
        Ok(m) => m,
        Err(f) => {
            aviso!("{}; no se restaura", f.causa);
            return descartar(firmware, &particion, e.identificador);
        }
    };
    let raiz_acpi = rsdp(&firmware);
    let facs = firma_facs(raiz_acpi);
    let apic = id_apic();
    let misma_pantalla = pantalla.is_some_and(|p| {
        p.fisica == e.pantalla.fisica
            && p.tamano == e.pantalla.tamano
            && p.ancho == e.pantalla.ancho
            && p.alto == e.pantalla.alto
            && p.pixeles_por_linea == e.pantalla.pixeles_por_linea
            && p.formato as u32 == e.pantalla.formato
    });
    let motivo = if apic != e.apic_arranque {
        Some(("la CPU de arranque es otra (ID de APIC)", u64::from(apic)))
    } else if raiz_acpi != e.rsdp {
        Some(("el RSDP de ACPI cambió de lugar", raiz_acpi))
    } else if e.banderas & bandera::CON_FACS != 0 && facs != Some(e.firma_facs) {
        Some(("la firma de hardware de la FACS cambió (otro hardware o configuración)", u64::from(facs.unwrap_or(0))))
    } else if !misma_pantalla {
        Some(("la pantalla del firmware es otra", pantalla.map_or(0, |p| p.fisica)))
    } else if del_mapa.huella_acpi != e.huella_acpi {
        Some(("las regiones de ACPI del mapa de memoria cambiaron", del_mapa.huella_acpi))
    } else if del_mapa.huella_reservada != e.huella_reservada {
        Some(("la memoria reservada del mapa de memoria cambió", del_mapa.huella_reservada))
    } else if e.trampolin >= 0x10_0000 || !del_mapa.usable(e.trampolin, e.trampolin + PAGINA) {
        Some(("la página del trampolín no es memoria usable", e.trampolin))
    } else {
        None
    };
    let servicios_iguales = del_mapa.huella_ejecucion == e.huella_ejecucion;
    if let Some((texto, numero)) = motivo {
        aviso!("{} ({:#x}); no se restaura", texto, numero);
        del_mapa.tramos.soltar(&firmware);
        return descartar(firmware, &particion, e.identificador);
    }
    hecho!(
        "misma máquina; servicios de ejecución {}",
        if e.banderas & bandera::CON_SERVICIOS_EJECUCION == 0 {
            "no usados"
        } else if servicios_iguales {
            "en el mismo lugar"
        } else {
            "movidos (el núcleo seguirá sin ellos)"
        }
    );

    // 2. Índice.
    paso!("Leyendo el índice de la imagen");
    let paginas_indice = e.paginas_indice as usize;
    let indice = match firmware.reservar_paginas(RESERVA_CUALQUIERA, MEM_CARGADOR_DATOS, paginas_indice, 0) {
        Ok(inicio) => Indice { inicio, paginas: paginas_indice, cantidad: e.paginas_datos },
        Err(estado) => {
            aviso!("sin memoria para el índice ({}); no se restaura", nombre_estado(estado));
            del_mapa.tramos.soltar(&firmware);
            return descartar(firmware, &particion, e.identificador);
        }
    };
    if let Err(texto) = leer_indice(&particion, &indice, &e, &del_mapa) {
        aviso!("{}; no se restaura", texto);
        let _ = firmware.liberar_paginas(indice.inicio, indice.paginas);
        del_mapa.tramos.soltar(&firmware);
        return descartar(firmware, &particion, e.identificador);
    }
    hecho!("{} páginas, todas con destino en memoria usable", e.paginas_datos);

    // Desde aquí lo reservado no se devuelve: un fallo marca la imagen y reinicia.
    match restaurar(firmware, sistema, tsc_inicio, particion, e, indice, del_mapa, servicios_iguales) {
        Ok(nunca) => match nunca {},
        Err((firmware, fallo)) => {
            imprimirln!("\x1b[91mNo se pudo restaurar la imagen: {}: {}\x1b[0m", fallo.paso, fallo.causa);
            invalidar(&firmware, &particion, e.identificador)?;
            imprimirln!("La imagen quedó marcada como usada.");
            reiniciar(&firmware)
        }
    }
}

/// Marca la imagen como usada y deja seguir con el arranque normal.
fn descartar(firmware: Firmware, p: &Particion, identificador: u64) -> Result<Firmware, Fallo> {
    paso!("Marcando la imagen como usada");
    invalidar(&firmware, p, identificador)?;
    hecho!("se arranca normal; lo que estaba en memoria al hibernar se perdió");
    Ok(firmware)
}

fn leer_indice(p: &Particion, indice: &Indice, e: &Encabezado, del_mapa: &DelMapa) -> Result<(), &'static str> {
    let bytes = indice.paginas * PAGINA as usize;
    let mut hecho = 0usize;
    while hecho < bytes {
        let trozo = (bytes - hecho).min(PAGINAS_REBOTE * PAGINA as usize);
        p.disco
            .leer(p.lba(PAGINA + hecho as u64), indice.inicio + hecho as u64, trozo)
            .map_err(|_| "no se pudo leer el índice")?;
        hecho += trozo;
    }
    // SEGURIDAD: las páginas del índice son propias y están leídas.
    let todo = unsafe { core::slice::from_raw_parts(indice.inicio as *const u8, bytes) };
    if formato::crc32(todo) != e.crc_indice {
        return Err("el CRC32 del índice no cuadra");
    }
    let mut anterior: Option<u64> = None;
    let mut con_buzon = false;
    let mut k = 0u64;
    while k < indice.cantidad {
        let pfn = indice.pfn(k);
        if pfn >= PFN_MAXIMO || anterior.is_some_and(|a| pfn <= a) {
            return Err("el índice no está en orden estricto o nombra páginas imposibles");
        }
        // Tramo de pfn consecutivos: se comprueba de una vez.
        let mut n = 1u64;
        while k + n < indice.cantidad && indice.pfn(k + n) == pfn + n {
            n += 1;
        }
        if !del_mapa.usable(pfn * PAGINA, (pfn + n) * PAGINA) {
            return Err("una página de la imagen va a memoria que hoy no es usable");
        }
        if (pfn..pfn + n).contains(&(e.buzon / PAGINA)) {
            con_buzon = true;
        }
        anterior = Some(pfn + n - 1);
        k += n;
    }
    if !con_buzon {
        return Err("el buzón del núcleo no está entre las páginas de la imagen");
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn restaurar(
    firmware: Firmware,
    sistema: *mut TablaSistema,
    tsc_inicio: u64,
    p: Particion,
    e: Encabezado,
    indice: Indice,
    del_mapa: DelMapa,
    servicios_iguales: bool,
) -> Result<core::convert::Infallible, (Firmware, Fallo)> {
    macro_rules! probar {
        ($expr:expr, $que:expr) => {
            match $expr {
                Ok(v) => v,
                Err(estado) => return Err((firmware, Fallo::nuevo(PASO, Causa::UefiEn($que, estado)))),
            }
        };
    }

    // 3. Destinos en su lugar.
    paso!("Reservando las páginas en su lugar");
    let mut directas = 0u64;
    let mut k = 0u64;
    while k < indice.cantidad {
        let pfn = indice.pfn(k);
        let mut n = 1u64;
        while k + n < indice.cantidad && n < TRAMO_MAXIMO && indice.pfn(k + n) == pfn + n {
            n += 1;
        }
        directas += reservar_tramo(&firmware, &indice, k, n);
        k += n;
    }
    let pendientes = indice.cantidad - directas;
    hecho!("{} en su lugar, {} pasan por una copia intermedia", directas, pendientes);

    // 4. Páginas seguras.
    paso!("Reservando las copias intermedias y la rutina final");
    let paginas_pares = ((pendientes as usize) * 16).div_ceil(PAGINA as usize).max(1);
    let pares = probar!(reservar_seguras(&firmware, &indice, paginas_pares), "pares de copia");
    let rutina = probar!(reservar_seguras(&firmware, &indice, 2), "rutina final");
    let datos_finales = rutina + PAGINA;
    let mut fin = del_mapa.fin_ram.max(rutina + 2 * PAGINA);
    // Copias: en bloques de hasta 512 páginas.
    let mut asignadas = 0u64;
    let mut bloque_inicio = 0u64;
    let mut bloque_libres = 0u64;
    let mut k = 0u64;
    while k < indice.cantidad {
        if indice.pendiente(k) {
            if bloque_libres == 0 {
                let n = (pendientes - asignadas).min(512);
                bloque_inicio = probar!(reservar_seguras(&firmware, &indice, n as usize), "copias intermedias");
                bloque_libres = n;
                fin = fin.max(bloque_inicio + n * PAGINA);
            }
            // La copia `asignadas` va en la página que le toca del bloque actual
            // (los bloques se piden de 512 en 512 y se llenan en orden).
            let usada = bloque_inicio + (asignadas % 512) * PAGINA;
            // SEGURIDAD: `pares` mide `pendientes` pares; `asignadas < pendientes`.
            unsafe {
                ((pares + asignadas * 16) as *mut u64).write(usada);
                ((pares + asignadas * 16 + 8) as *mut u64).write(indice.pfn(k) * PAGINA);
            }
            bloque_libres -= 1;
            asignadas += 1;
        }
        k += 1;
    }
    let usa_gib = cpu::tiene_paginas_de_1_gib();
    let cr3_propio = probar!(armar_identidad(&firmware, &indice, fin, usa_gib), "tablas de páginas propias");
    // SEGURIDAD: la rutina mide menos de una página (comprobado abajo); se
    // copia a una página segura propia.
    unsafe {
        let desde = &raw const nuvarok_hibernacion_final_inicio;
        let largo = (&raw const nuvarok_hibernacion_final_fin as usize) - (desde as usize);
        assert!(largo <= PAGINA as usize, "la rutina final no cabe en una página");
        core::ptr::copy_nonoverlapping(desde, rutina as *mut u8, largo);
    }
    hecho!("{} páginas de copias, rutina en {:#x}", pendientes, rutina);

    // 5. Datos.
    paso!("Leyendo la imagen");
    imprimirln!();
    let rebote = probar!(
        firmware.reservar_paginas(RESERVA_CUALQUIERA, MEM_CARGADOR_DATOS, PAGINAS_REBOTE, 0),
        "búfer de lectura"
    );
    let primera_dato = 1 + e.paginas_indice;
    let mut buzon_en = 0u64;
    let mut par = 0u64;
    let mut k = 0u64;
    let mut decimo = 0u64;
    while k < indice.cantidad {
        let n = (indice.cantidad - k).min(PAGINAS_REBOTE as u64);
        let bytes = (n * PAGINA) as usize;
        probar!(p.disco.leer(p.lba((primera_dato + k) * PAGINA), rebote, bytes), "leer los datos de la imagen");
        for j in 0..n {
            let origen = rebote + j * PAGINA;
            // SEGURIDAD: página del búfer propio, recién leída.
            let pagina = unsafe { core::slice::from_raw_parts(origen as *const u8, PAGINA as usize) };
            let entrada = indice.entradas()[(k + j) as usize];
            if formato::suma_pagina(pagina) != entrada.suma {
                imprimirln!("  página {} (física {:#x}): la suma no cuadra", k + j, indice.pfn(k + j) * PAGINA);
                return Err((firmware, Fallo::nuevo(PASO, Causa::MensajeNumero("una página de la imagen está dañada; número", k + j))));
            }
            let destino = if indice.pendiente(k + j) {
                // SEGURIDAD: el par `par` está escrito arriba (en orden de `k`).
                let d = unsafe { ((pares + par * 16) as *const u64).read() };
                par += 1;
                d
            } else {
                indice.pfn(k + j) * PAGINA
            };
            // SEGURIDAD: `destino` es una página propia (reservada en su lugar
            // o copia intermedia segura) y no se superpone con el búfer.
            unsafe { core::ptr::copy_nonoverlapping(origen as *const u8, destino as *mut u8, PAGINA as usize) };
            if indice.pfn(k + j) == e.buzon / PAGINA {
                buzon_en = destino;
            }
        }
        k += n;
        if k * 10 / indice.cantidad > decimo {
            decimo = k * 10 / indice.cantidad;
            imprimir!("{}% ", decimo * 10);
        }
    }
    imprimirln!();
    let tsc_leida = cpu::leer_tsc();
    hecho!("{} MiB leídos y comprobados", (indice.cantidad * PAGINA) >> 20);

    // 6. La imagen queda usada.
    paso!("Marcando la imagen como usada");
    if let Err(f) = invalidar(&firmware, &p, e.identificador) {
        // No se restaura (se repetiría) ni se arranca normal (se restauraría después).
        return Err((firmware, f));
    }
    hecho!();

    // 7. Salida del firmware.
    let (regiones_ecam, cantidad_ecam) = ecam(rsdp(&firmware));
    let firma_facs_actual = firma_facs(rsdp(&firmware)).unwrap_or(0);
    let buffer = match memoria::reservar_buffer(&firmware, 0, PASO) {
        Ok(b) => b,
        Err(f) => return Err((firmware, f)),
    };
    imprimirln!("Saliendo de los servicios de arranque de UEFI para restaurar...");
    let mut mapa = match memoria::salir_de_servicios(firmware, buffer) {
        Ok(m) => m,
        // Sin firmware no hay a quién devolver nada: se muestra y se detiene.
        Err(f) => crate::pantalla::mostrar_fallo(&f),
    };
    cpu::sin_interrupciones();
    crate::pantalla::firmware_terminado();
    let sin_bus_maestro = apagar_bus_maestro(&regiones_ecam[..cantidad_ecam]);
    imprimirln!("  - bus maestro apagado en {} funciones PCI", sin_bus_maestro);

    let mut banderas = 0u32;
    let mut estado_mapa = 0u64;
    if e.banderas & bandera::CON_SERVICIOS_EJECUCION != 0 {
        if servicios_iguales {
            // SEGURIDAD: después de ExitBootServices, interrupciones apagadas,
            // identidad del firmware en CR3, `sistema` el de `efi_main` y `mapa`
            // el del último GetMemoryMap.
            match unsafe { crate::ejecucion::fijar_mismo_mapa(sistema, &mut mapa) } {
                Ok(virtual_) if virtual_ == e.tabla_sistema_efi => banderas |= buzon::SERVICIOS_EJECUCION_LISTOS,
                Ok(virtual_) => {
                    imprimirln!("  - la tabla del sistema quedó en {:#x} y el núcleo la tenía en {:#x}", virtual_, e.tabla_sistema_efi);
                    banderas |= buzon::SERVICIOS_EJECUCION_PERDIDOS;
                }
                Err(Ok(estado)) => {
                    imprimirln!("  - SetVirtualAddressMap: {}", nombre_estado(estado));
                    estado_mapa = estado as u64;
                    banderas |= buzon::SERVICIOS_EJECUCION_PERDIDOS;
                }
                Err(Err(f)) => {
                    imprimirln!("  - servicios de ejecución: {}", f.causa);
                    banderas |= buzon::SERVICIOS_EJECUCION_PERDIDOS;
                }
            }
        } else {
            banderas |= buzon::SERVICIOS_EJECUCION_PERDIDOS;
        }
    }
    let tsc_salto = cpu::leer_tsc();
    // SEGURIDAD: `buzon_en` es la página (propia) donde quedó el buzón; el
    // núcleo lo lee al volver.
    unsafe {
        (buzon_en as *mut Buzon).write(Buzon {
            firma: formato::FIRMA_BUZON_CARGADOR,
            identificador: e.identificador,
            banderas,
            firma_facs: firma_facs_actual,
            estado_mapa_virtual: estado_mapa,
            paginas_directas: directas,
            paginas_copiadas: pendientes,
            aparatos_sin_bus_maestro: sin_bus_maestro,
            apic: id_apic(),
            tsc_inicio,
            tsc_salto,
            tsc_leida,
        });
        (datos_finales as *mut DatosFinales).write(DatosFinales {
            cr3_propio,
            pares,
            cantidad: pendientes,
            cr3_nucleo: e.cr3,
            entrada: e.entrada,
            contexto: e.contexto,
        });
    }
    imprimirln!(
        "Saltando al núcleo restaurado: entrada {:#x}, contexto {:#x}, CR3 {:#x}",
        e.entrada,
        e.contexto,
        e.cr3
    );
    // SEGURIDAD: EFER.NXE (las tablas del núcleo usan NX) y CR0.WP antes de
    // cargar tablas; el PAT como en el arranque normal, con cachés vaciados.
    // La rutina está en una página segura mapeada en identidad por las
    // tablas propias, que cubren toda la RAM; no vuelve.
    unsafe {
        let efer = cpu::leer_msr(cpu::MSR_EFER);
        cpu::escribir_msr(cpu::MSR_EFER, efer | cpu::EFER_NXE);
        cpu::escribir_cr0(cpu::leer_cr0() | cpu::CR0_WP);
        cpu::soltar_paginas_globales();
        cpu::vaciar_caches();
        cpu::escribir_msr(cpu::MSR_PAT, pat::VALOR_MSR);
        cpu::vaciar_caches();
        let f = core::mem::transmute::<u64, extern "sysv64" fn(u64) -> !>(rutina);
        f(datos_finales)
    }
}
