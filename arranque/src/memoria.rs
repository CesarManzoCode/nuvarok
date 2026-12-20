//! Mapa de memoria: lectura, traducción a las regiones del núcleo y salida de
//! los servicios de arranque.

use crate::fallo::{Causa, Fallo};
use crate::uefi::*;
use comun::arranque::{RegionMemoria, TipoRegion, MAX_PROGRAMAS, MAX_REGIONES, PAGINA as PAGINA_NUCLEO};
use core::cell::UnsafeCell;

/// Descriptores de holgura que se dejan al reservar el búfer del mapa: reservar
/// memoria parte descriptores, y entre la reserva y la salida no hay otra.
const HOLGURA_DESCRIPTORES: usize = 64;
/// Tamaño de descriptor que se supone al dejar holgura (el real es 48 en la práctica).
const DESCRIPTOR_MAXIMO: usize = 64;
/// Intentos de `GetMemoryMap` + `ExitBootServices` antes de rendirse.
const INTENTOS_SALIDA: usize = 16;

/// Máximo de reservas propias que se recuerdan: los archivos (núcleo, programas
/// y opciones) más la imagen, el registro, el trampolín, la pila, la información
/// y las tablas, con holgura.
const MAX_PROPIAS: usize = MAX_PROGRAMAS + 16;

/// Una reserva propia del cargador y el tipo de región que le toca en el mapa
/// que recibe el núcleo.
#[derive(Clone, Copy)]
struct Propia {
    inicio: u64,
    paginas: u64,
    tipo: TipoRegion,
}

impl Propia {
    const VACIA: Propia = Propia { inicio: 0, paginas: 0, tipo: TipoRegion::Reservada };

    fn fin(&self) -> u64 {
        self.inicio + self.paginas * PAGINA
    }
}

struct ListaPropias {
    reservas: [Propia; MAX_PROPIAS],
    cantidad: usize,
}

struct Global(UnsafeCell<ListaPropias>);

// SEGURIDAD: el cargador corre en un solo hilo y no atiende interrupciones que
// toquen esta lista.
unsafe impl Sync for Global {}

/// Reservas propias. Todas se piden al firmware como `LoaderData`, un tipo
/// estándar (E-006); el tipo de región de cada una se aplica al traducir el mapa.
static PROPIAS: Global = Global(UnsafeCell::new(ListaPropias { reservas: [Propia::VACIA; MAX_PROPIAS], cantidad: 0 }));

fn propias() -> &'static mut ListaPropias {
    // SEGURIDAD: un solo hilo (ver `Global`) y ninguna función conserva la
    // referencia mientras llama a otra que la vuelva a pedir.
    unsafe { &mut *PROPIAS.0.get() }
}

/// Reserva páginas propias del cargador como `LoaderData` y recuerda que en el
/// mapa del núcleo son de tipo `tipo`. `direccion` cuenta como en
/// `Firmware::reservar_paginas`.
pub fn reservar_propia(
    firmware: &Firmware,
    tipo_reserva: u32,
    tipo: TipoRegion,
    paginas: usize,
    direccion: u64,
) -> Result<u64, Estado> {
    if propias().cantidad >= MAX_PROPIAS {
        return Err(SIN_RECURSOS);
    }
    let inicio = firmware.reservar_paginas(tipo_reserva, MEM_CARGADOR_DATOS, paginas, direccion)?;
    let lista = propias();
    lista.reservas[lista.cantidad] = Propia { inicio, paginas: paginas as u64, tipo };
    lista.cantidad += 1;
    Ok(inicio)
}

/// Como `reservar_propia` en cualquier dirección, y deja la memoria en cero.
pub fn reservar_propia_en_cero(firmware: &Firmware, tipo: TipoRegion, paginas: usize) -> Result<u64, Estado> {
    let inicio = reservar_propia(firmware, RESERVA_CUALQUIERA, tipo, paginas, 0)?;
    // SEGURIDAD: el firmware acaba de entregar `paginas` páginas en `inicio`,
    // mapeadas en identidad mientras duran los servicios de arranque.
    unsafe { core::ptr::write_bytes(inicio as *mut u8, 0, paginas * PAGINA as usize) };
    Ok(inicio)
}

/// Devuelve al firmware una reserva propia y la olvida.
pub fn liberar_propia(firmware: &Firmware, inicio: u64, paginas: usize) -> Result<(), Estado> {
    firmware.liberar_paginas(inicio, paginas)?;
    let lista = propias();
    if let Some(i) = lista.reservas[..lista.cantidad].iter().position(|p| p.inicio == inicio) {
        lista.reservas.copy_within(i + 1..lista.cantidad, i);
        lista.cantidad -= 1;
    }
    Ok(())
}

/// Búfer donde se pide el mapa de memoria.
pub struct BufferMapa {
    pub inicio: u64,
    pub capacidad: usize,
    pub paginas: usize,
}

/// Mapa de memoria ya leído.
#[derive(Clone, Copy)]
pub struct Mapa {
    base: *const u8,
    pub info: InfoMapa,
}

impl Mapa {
    pub fn cantidad(&self) -> usize {
        self.info.tamano / self.info.tam_descriptor
    }

    pub fn descriptor(&self, indice: usize) -> Descriptor {
        assert!(indice < self.cantidad(), "descriptor del mapa de memoria fuera de rango");
        // SEGURIDAD: `base` apunta a `info.tamano` bytes escritos por el firmware, el
        // índice está dentro y cada descriptor mide `tam_descriptor >= 40` bytes;
        // la lectura no exige alineación.
        unsafe { (self.base.add(indice * self.info.tam_descriptor) as *const Descriptor).read_unaligned() }
    }

    /// Deja en el búfer solo los descriptores con `EFI_MEMORY_RUNTIME` (y al
    /// menos una página), cada uno con `VirtualStart = virtual_de(PhysicalStart)`,
    /// y recorta el tamaño del mapa a ellos. Es el mapa que se entrega a
    /// `SetVirtualAddressMap`; después ya no describe toda la memoria.
    /// Devuelve cuántos descriptores quedaron.
    pub fn quedarse_con_ejecucion(&mut self, virtual_de: impl Fn(u64) -> u64) -> usize {
        let tam = self.info.tam_descriptor;
        let base = self.base as *mut u8;
        let mut quedan = 0usize;
        for i in 0..self.cantidad() {
            let d = self.descriptor(i);
            if d.atributos & ATRIBUTO_EJECUCION == 0 || d.paginas == 0 {
                continue;
            }
            // SEGURIDAD: el búfer es propio (páginas reservadas por el cargador) y
            // mide al menos `info.tamano` bytes; `quedan <= i`, así que origen y
            // destino están dentro de él, y `copy` admite que se solapen. El
            // campo `VirtualStart` está en el desplazamiento 16 de cada descriptor
            // (comprobado al compilar) y la escritura no exige alineación.
            unsafe {
                let destino = base.add(quedan * tam);
                if quedan != i {
                    core::ptr::copy(base.add(i * tam), destino, tam);
                }
                let campo_virtual = destino.add(core::mem::offset_of!(Descriptor, virtual_)) as *mut u64;
                campo_virtual.write_unaligned(virtual_de(d.fisica));
            }
            quedan += 1;
        }
        self.info.tamano = quedan * tam;
        quedan
    }

    /// Primer descriptor del búfer, para entregarlo al firmware.
    pub fn puntero(&self) -> *mut Descriptor {
        self.base as *mut Descriptor
    }
}

/// Reserva un búfer para el mapa con holgura. `minimo` es el tamaño que ya se
/// sabe necesario (0 para averiguarlo).
pub fn reservar_buffer(firmware: &Firmware, minimo: usize, paso: &'static str) -> Result<BufferMapa, Fallo> {
    let mut necesario = minimo;
    if necesario == 0 {
        // Con tamaño 0 el firmware contesta BUFFER_CORTO y dice cuánto necesita.
        // SEGURIDAD: con capacidad 0 el firmware no escribe en el búfer.
        match unsafe { firmware.obtener_mapa(core::ptr::null_mut(), 0) } {
            Err((BUFFER_CORTO, tamano)) => necesario = tamano,
            Err((e, _)) => return Err(Fallo::nuevo(paso, Causa::UefiEn("medir el mapa de memoria", e))),
            Ok(info) => necesario = info.tamano,
        }
    }
    let bytes = necesario + HOLGURA_DESCRIPTORES * DESCRIPTOR_MAXIMO;
    let paginas = bytes.div_ceil(PAGINA as usize);
    let inicio = firmware
        .reservar_paginas(RESERVA_CUALQUIERA, MEM_CARGADOR_DATOS, paginas, 0)
        .map_err(|e| Fallo::nuevo(paso, Causa::UefiEn("reservar el búfer del mapa de memoria", e)))?;
    Ok(BufferMapa { inicio, capacidad: paginas * PAGINA as usize, paginas })
}

/// Lee el mapa de memoria en el búfer.
pub fn leer_mapa(firmware: &Firmware, buffer: &BufferMapa) -> Result<Mapa, (Estado, usize)> {
    // SEGURIDAD: el búfer es una región propia de `capacidad` bytes, alineada a página.
    let info = unsafe { firmware.obtener_mapa(buffer.inicio as *mut u8, buffer.capacidad)? };
    if info.tam_descriptor < core::mem::size_of::<Descriptor>() {
        return Err((PARAMETRO_INVALIDO, 0));
    }
    Ok(Mapa { base: buffer.inicio as *const u8, info })
}

/// Traduce el tipo de memoria de UEFI al del núcleo.
pub fn tipo_de_region(tipo_efi: u32) -> TipoRegion {
    match tipo_efi {
        MEM_CONVENCIONAL => TipoRegion::Libre,
        MEM_CARGADOR_CODIGO | MEM_CARGADOR_DATOS | MEM_SERVICIOS_CODIGO | MEM_SERVICIOS_DATOS => {
            TipoRegion::Recuperable
        }
        MEM_ACPI_RECUPERABLE => TipoRegion::AcpiRecuperable,
        MEM_ACPI_NVS => TipoRegion::AcpiNvs,
        MEM_EJECUCION_CODIGO | MEM_EJECUCION_DATOS => TipoRegion::ServiciosEjecucion,
        MEM_MMIO | MEM_MMIO_PUERTOS => TipoRegion::Mmio,
        MEM_INUTILIZABLE => TipoRegion::Defectuosa,
        MEM_PERSISTENTE => TipoRegion::Persistente,
        _ => TipoRegion::Reservada,
    }
}

/// ¿Es memoria que va en el mapa directo? Todo menos MMIO, pantalla y reservada.
pub fn es_memoria_directa(tipo: TipoRegion) -> bool {
    !matches!(tipo, TipoRegion::Mmio | TipoRegion::Pantalla | TipoRegion::Reservada)
}

/// EFI_MEMORY_RUNTIME dentro de `RegionMemoria::atributos_efi`.
const ATRIBUTO_EJECUCION_32: u32 = 1 << 31;

/// Atributos de UEFI en 32 bits: los 32 bajos tal cual y EFI_MEMORY_RUNTIME
/// (bit 63) en el bit 31.
fn comprimir_atributos(atributos: u64) -> u32 {
    let mut valor = atributos as u32 & 0x7fff_ffff;
    if atributos & ATRIBUTO_EJECUCION != 0 {
        valor |= ATRIBUTO_EJECUCION_32;
    }
    valor
}

/// Cuántas regiones contiguas de memoria directa tendría el mapa (cota para
/// reservar tablas de páginas): grupos de descriptores adyacentes.
pub fn contar_tramos_directos(mapa: &Mapa) -> usize {
    let mut tramos = 0usize;
    let mut fin_anterior: Option<u64> = None;
    // El mapa de UEFI suele venir ordenado; si no, el conteo solo sobrestima.
    for i in 0..mapa.cantidad() {
        let d = mapa.descriptor(i);
        if d.paginas == 0 || !es_memoria_directa(tipo_de_region(d.tipo)) {
            fin_anterior = None;
            continue;
        }
        if fin_anterior != Some(d.fisica) {
            tramos += 1;
        }
        fin_anterior = Some(d.fisica + d.paginas * PAGINA);
    }
    tramos
}

/// Mayor dirección física que cubre un descriptor de memoria directa.
pub fn fin_de_memoria_directa(mapa: &Mapa) -> u64 {
    let mut fin = 0u64;
    for i in 0..mapa.cantidad() {
        let d = mapa.descriptor(i);
        if d.paginas != 0 && es_memoria_directa(tipo_de_region(d.tipo)) {
            fin = fin.max(d.fisica + d.paginas * PAGINA);
        }
    }
    fin
}

/// Lista ordenada de regiones del núcleo, sobre el arreglo de `InfoArranque`.
pub struct Regiones<'a> {
    regiones: &'a mut [RegionMemoria; MAX_REGIONES],
    cantidad: usize,
}

impl<'a> Regiones<'a> {
    pub fn nuevas(regiones: &'a mut [RegionMemoria; MAX_REGIONES]) -> Regiones<'a> {
        Regiones { regiones, cantidad: 0 }
    }

    pub fn cantidad(&self) -> usize {
        self.cantidad
    }

    pub fn como_rebanada(&self) -> &[RegionMemoria] {
        &self.regiones[..self.cantidad]
    }

    fn fusionables(a: &RegionMemoria, b: &RegionMemoria) -> bool {
        if a.tipo != b.tipo || a.fin() != b.inicio {
            return false;
        }
        a.atributos_efi == b.atributos_efi
            || (!matches!(a.tipo, TipoRegion::ServiciosEjecucion | TipoRegion::Mmio | TipoRegion::Pantalla)
                && (a.atributos_efi | b.atributos_efi) & ATRIBUTO_EJECUCION_32 == 0)
    }

    fn insertar_en(&mut self, posicion: usize, region: RegionMemoria) -> Result<(), Fallo> {
        if self.cantidad >= MAX_REGIONES {
            return Err(Fallo::nuevo(
                "Mapa de memoria",
                Causa::MensajeNumero("hay más regiones que las que caben en InfoArranque", MAX_REGIONES as u64),
            ));
        }
        self.regiones.copy_within(posicion..self.cantidad, posicion + 1);
        self.regiones[posicion] = region;
        self.cantidad += 1;
        Ok(())
    }

    fn quitar(&mut self, posicion: usize) {
        self.regiones.copy_within(posicion + 1..self.cantidad, posicion);
        self.cantidad -= 1;
    }

    /// Agrega una región que no se solapa con las que ya están, en su sitio
    /// ordenado y fusionándola con sus vecinas del mismo tipo.
    pub fn agregar(&mut self, nueva: RegionMemoria) -> Result<(), Fallo> {
        if nueva.paginas == 0 {
            return Ok(());
        }
        let mut posicion = 0;
        while posicion < self.cantidad && self.regiones[posicion].inicio < nueva.inicio {
            posicion += 1;
        }
        let solapa_antes = posicion > 0 && self.regiones[posicion - 1].fin() > nueva.inicio;
        let solapa_despues = posicion < self.cantidad && nueva.fin() > self.regiones[posicion].inicio;
        if solapa_antes || solapa_despues {
            return Err(Fallo::nuevo(
                "Mapa de memoria",
                Causa::MensajeNumero("el firmware entregó regiones de memoria solapadas en", nueva.inicio),
            ));
        }
        let con_anterior = posicion > 0 && Self::fusionables(&self.regiones[posicion - 1], &nueva);
        let con_siguiente = posicion < self.cantidad && Self::fusionables(&nueva, &self.regiones[posicion]);
        match (con_anterior, con_siguiente) {
            (true, true) => {
                let siguiente = self.regiones[posicion];
                let anterior = &mut self.regiones[posicion - 1];
                anterior.paginas += nueva.paginas + siguiente.paginas;
                anterior.atributos_efi &= nueva.atributos_efi & siguiente.atributos_efi;
                self.quitar(posicion);
            }
            (true, false) => {
                let anterior = &mut self.regiones[posicion - 1];
                anterior.paginas += nueva.paginas;
                anterior.atributos_efi &= nueva.atributos_efi;
            }
            (false, true) => {
                let siguiente = &mut self.regiones[posicion];
                siguiente.inicio = nueva.inicio;
                siguiente.paginas += nueva.paginas;
                siguiente.atributos_efi &= nueva.atributos_efi;
            }
            (false, false) => self.insertar_en(posicion, nueva)?,
        }
        Ok(())
    }

    /// Pone una región encima de lo que haya: lo que se solapa deja de pertenecer
    /// a su región anterior (que se recorta o se parte).
    pub fn superponer(&mut self, nueva: RegionMemoria) -> Result<(), Fallo> {
        let inicio = nueva.inicio;
        let fin = nueva.fin();
        let mut i = 0;
        while i < self.cantidad {
            let r = self.regiones[i];
            if r.fin() <= inicio || r.inicio >= fin {
                i += 1;
                continue;
            }
            self.quitar(i);
            if r.inicio < inicio {
                let izquierda = RegionMemoria { paginas: (inicio - r.inicio) / PAGINA_NUCLEO, ..r };
                self.insertar_en(i, izquierda)?;
                i += 1;
            }
            if r.fin() > fin {
                let derecha = RegionMemoria { inicio: fin, paginas: (r.fin() - fin) / PAGINA_NUCLEO, ..r };
                self.insertar_en(i, derecha)?;
                i += 1;
            }
        }
        self.agregar(nueva)
    }

    /// Pone `virtual_efi = virtual_de(inicio)` en cada región con
    /// EFI_MEMORY_RUNTIME. `virtual_de` debe ser un desplazamiento fijo, para
    /// que valga también en las regiones fusionadas.
    pub fn asignar_virtual_efi(&mut self, virtual_de: impl Fn(u64) -> u64) {
        for region in self.regiones[..self.cantidad].iter_mut() {
            if region.atributos_efi & ATRIBUTO_EJECUCION_32 != 0 {
                region.virtual_efi = virtual_de(region.inicio);
            }
        }
    }

    /// Traduce el mapa de UEFI a regiones ordenadas y fusionadas. Los tramos de
    /// los descriptores `LoaderData` que son reservas propias toman el tipo de su
    /// reserva; el resto de cada descriptor conserva el suyo. Los atributos son
    /// los del descriptor.
    pub fn traducir(&mut self, mapa: &Mapa) -> Result<(), Fallo> {
        // Reservas propias ordenadas por inicio (no se solapan: las entregó el firmware).
        let lista = propias();
        let mut ordenadas = [Propia::VACIA; MAX_PROPIAS];
        let cantidad = lista.cantidad;
        ordenadas[..cantidad].copy_from_slice(&lista.reservas[..cantidad]);
        ordenadas[..cantidad].sort_unstable_by_key(|p| p.inicio);
        let ordenadas = &ordenadas[..cantidad];

        for i in 0..mapa.cantidad() {
            let d = mapa.descriptor(i);
            let atributos_efi = comprimir_atributos(d.atributos);
            let tipo_base = tipo_de_region(d.tipo);
            let region = |inicio: u64, fin: u64, tipo: TipoRegion| RegionMemoria {
                inicio,
                paginas: (fin - inicio) / PAGINA_NUCLEO,
                tipo,
                atributos_efi,
                virtual_efi: 0,
            };
            let fin = d.fisica + d.paginas * PAGINA;
            if d.tipo != MEM_CARGADOR_DATOS {
                self.agregar(region(d.fisica, fin, tipo_base))?;
                continue;
            }
            let mut cursor = d.fisica;
            for p in ordenadas.iter().filter(|p| p.inicio < fin && p.fin() > d.fisica) {
                let desde = p.inicio.max(cursor);
                let hasta = p.fin().min(fin);
                if desde > cursor {
                    self.agregar(region(cursor, desde, tipo_base))?;
                }
                if hasta > desde {
                    self.agregar(region(desde, hasta, p.tipo))?;
                    cursor = hasta;
                }
            }
            if cursor < fin {
                self.agregar(region(cursor, fin, tipo_base))?;
            }
        }
        Ok(())
    }
}

/// Sale de los servicios de arranque. Pide el mapa y sale en la misma pasada,
/// sin nada entremedio; si la llave quedó vieja, repite. Devuelve el mapa del
/// ÚLTIMO `GetMemoryMap`, que es el que vale.
pub fn salir_de_servicios(firmware: Firmware, mut buffer: BufferMapa) -> Result<Mapa, Fallo> {
    const PASO: &str = "Salir de los servicios de arranque";
    let mut firmware = firmware;
    // Cada llamada al firmware se anuncia antes y su resultado se muestra después
    // (D-035, E-006): si la máquina se detiene, la última línea dice dónde. La
    // consola escribe solo en el framebuffer, así que imprimir entre
    // `GetMemoryMap` y `ExitBootServices` no cambia el mapa ni la llave.
    for intento in 1..=INTENTOS_SALIDA {
        imprimir!("  - intento {}: GetMemoryMap ... ", intento);
        let mapa = match leer_mapa(&firmware, &buffer) {
            Ok(mapa) => mapa,
            Err((BUFFER_CORTO, necesario)) => {
                imprimirln!("búfer corto (necesita {} bytes)", necesario);
                // El mapa creció: se reserva un búfer mayor y se vuelve a empezar.
                buffer = reservar_buffer(&firmware, necesario, PASO)?;
                continue;
            }
            Err((e, _)) => return Err(Fallo::nuevo(PASO, Causa::UefiEn("pedir el mapa de memoria", e))),
        };
        imprimirln!(
            "listo ({} descriptores de {} bytes, llave {:#x})",
            mapa.cantidad(),
            mapa.info.tam_descriptor,
            mapa.info.llave
        );
        imprimir!("  - intento {}: ExitBootServices ... ", intento);
        match firmware.salir_de_servicios(mapa.info.llave) {
            Ok(()) => {
                imprimirln!("volvió con éxito");
                return Ok(mapa);
            }
            Err((devuelto, PARAMETRO_INVALIDO)) => {
                imprimirln!("rechazó la llave (parámetro inválido); se repite");
                firmware = devuelto;
            }
            Err((_, e)) => return Err(Fallo::nuevo(PASO, Causa::UefiEn("ExitBootServices", e))),
        }
    }
    Err(Fallo::nuevo(
        PASO,
        Causa::Mensaje("ExitBootServices siguió rechazando la llave del mapa después de varios intentos"),
    ))
}
