//! GDT y TSS por CPU.
//!
//! Orden de la GDT, fijado por lo que exigen SYSCALL y SYSRET (I-008, sección 5):
//!
//! | Selector | Descriptor |
//! |---|---|
//! | 0x00 | nulo |
//! | 0x08 | código del núcleo, 64 bits (STAR[47:32]; SYSCALL carga SS = 0x10) |
//! | 0x10 | datos del núcleo |
//! | 0x18 | datos de usuario (SYSRET carga SS = STAR[63:48] + 8 = 0x18, RPL 3) |
//! | 0x20 | código de usuario, 64 bits (SYSRET carga CS = STAR[63:48] + 16 = 0x20, RPL 3) |
//! | 0x28 | TSS (16 bytes, ocupa dos entradas) |
//! | 0x38 | datos cuyo límite es el índice de la CPU (se lee con LSL) |
//!
//! STAR[63:48] vale 0x10: la entrada que estaría en 0x10 + 0 para SYSRET de 32
//! bits es la de datos del núcleo, que nunca se usa como código porque Nuvarok
//! no tiene modo de compatibilidad.
//!
//! El TSS de cada CPU tiene RSP0 (pila del núcleo al entrar desde usuario), las
//! cuatro pilas IST y un mapa de bits de puertos de E/S de 8 KiB más el byte
//! final 0xFF que exige el procesador. Para dar puertos a un proceso se copia
//! su mapa (`fijar_mapa_puertos`); para quitarlos (`puertos_cerrados`) se pone
//! la base del mapa más allá del límite del TSS: sin mapa, toda instrucción de
//! E/S en usuario produce #GP. Es lo mismo que acortar el límite del TSS, pero
//! sin reescribir la GDT ni volver a cargar TR.

use core::arch::asm;
use core::cell::UnsafeCell;
use core::mem::offset_of;
use core::ptr;
use core::sync::atomic::Ordering;

use super::percpu::{self, CANTIDAD_IST};
use super::registros;

pub const SELECTOR_CODIGO_NUCLEO: u16 = 0x08;
pub const SELECTOR_DATOS_NUCLEO: u16 = 0x10;
pub const SELECTOR_DATOS_USUARIO: u16 = 0x18 | 3;
pub const SELECTOR_CODIGO_USUARIO: u16 = 0x20 | 3;
pub const SELECTOR_TSS: u16 = 0x28;
/// Su límite es el índice de la CPU: las entradas paranoicas de
/// `entradas_blindadas` lo leen con LSL, que no depende de GS ni de RDTSCP.
pub const SELECTOR_INDICE: u16 = 0x38;

/// Base de los selectores de SYSRET en STAR[63:48].
pub const BASE_SYSRET: u16 = 0x10;
const _: () = {
    assert!(BASE_SYSRET + 8 == SELECTOR_DATOS_USUARIO & !3);
    assert!(BASE_SYSRET + 16 == SELECTOR_CODIGO_USUARIO & !3);
    assert!(SELECTOR_CODIGO_NUCLEO + 8 == SELECTOR_DATOS_NUCLEO);
};

const CODIGO_NUCLEO_64: u64 = 0x00AF_9B00_0000_FFFF;
const DATOS_NUCLEO: u64 = 0x00CF_9300_0000_FFFF;
const DATOS_USUARIO: u64 = 0x00CF_F300_0000_FFFF;
const CODIGO_USUARIO_64: u64 = 0x00AF_FB00_0000_FFFF;
/// Datos de solo lectura, presente, accedido, DPL 0, límite en bytes.
const DATOS_INDICE: u64 = 0x0040_9100_0000_0000;
/// Presente, DPL 0, tipo 0x9 (TSS de 64 bits disponible).
const TIPO_TSS_DISPONIBLE: u64 = 0x89;

/// Entradas de 8 bytes de la GDT.
const ENTRADAS_GDT: usize = 8;

/// Parte fija del TSS de 64 bits.
const TSS_BASICO: usize = 104;
/// Tamaño del mapa de bits de puertos (65536 puertos).
pub const TAMANO_MAPA_PUERTOS: usize = 8192;
/// TSS completo: parte fija, mapa y byte final 0xFF.
pub const TAMANO_TSS: usize = TSS_BASICO + TAMANO_MAPA_PUERTOS + 1;

const DESPL_RSP0: usize = 0x04;
const DESPL_IST1: usize = 0x24;
const DESPL_BASE_MAPA: usize = 0x66;
/// Base del mapa que queda fuera del límite: no hay mapa.
const MAPA_CERRADO: u16 = 0xFFFF;
const _: () = assert!(MAPA_CERRADO as usize > TAMANO_TSS - 1);

/// Desplazamiento de IST`n` (1..=7) dentro del TSS.
pub(super) const fn despl_ist(n: usize) -> usize {
    DESPL_IST1 + (n - 1) * 8
}

/// Bytes del TSS, alineados.
#[repr(C, align(64))]
struct BytesTss([u8; TAMANO_TSS]);

/// GDT y TSS de una CPU. Vive dentro de su `DatosCpu`.
#[repr(C, align(64))]
pub struct TablasCpu {
    tss: UnsafeCell<BytesTss>,
    gdt: UnsafeCell<[u64; ENTRADAS_GDT]>,
}

#[repr(C, packed)]
struct DescriptorTabla {
    limite: u16,
    base: u64,
}

impl TablasCpu {
    pub(super) const VACIAS: TablasCpu = TablasCpu {
        tss: UnsafeCell::new(BytesTss([0; TAMANO_TSS])),
        gdt: UnsafeCell::new([0; ENTRADAS_GDT]),
    };

    pub(super) const DESPL_TSS: usize = offset_of!(TablasCpu, tss);

    fn tss(&self) -> *mut u8 {
        self.tss.get().cast::<u8>()
    }

    /// Escribe un valor en el TSS sin exigir alineación.
    ///
    /// # Seguridad
    /// `desplazamiento + size_of::<T>() <= TAMANO_TSS`, y nadie más escribe el
    /// TSS al mismo tiempo (solo lo escribe su CPU o, antes de publicarlo, la
    /// CPU que lo prepara).
    unsafe fn escribir_tss<T>(&self, desplazamiento: usize, valor: T) {
        debug_assert!(desplazamiento + size_of::<T>() <= TAMANO_TSS);
        // SEGURIDAD: dentro del TSS por lo que exige la función.
        unsafe { ptr::write_unaligned(self.tss().add(desplazamiento).cast::<T>(), valor) };
    }

    /// Arma la GDT y el TSS: IST con los topes dados, RSP0 en 0 (lo fija
    /// `tareas` antes de entrar a usuario), sin mapa de puertos.
    ///
    /// # Seguridad
    /// El `DatosCpu` que contiene estas tablas todavía no está cargado en
    /// ninguna CPU, o lo está solo en la que llama y con interrupciones
    /// apagadas.
    pub(super) unsafe fn preparar(&self, topes_ist: [u64; CANTIDAD_IST], indice: usize) {
        // SEGURIDAD: todos los desplazamientos están dentro del TSS, y lo exige
        // la función sobre los demás accesos.
        unsafe {
            self.escribir_tss::<u64>(DESPL_RSP0, 0);
            for (i, tope) in topes_ist.into_iter().enumerate() {
                self.escribir_tss::<u64>(despl_ist(i + 1), tope);
            }
            self.escribir_tss::<u16>(DESPL_BASE_MAPA, MAPA_CERRADO);
            self.escribir_tss::<u8>(TAMANO_TSS - 1, 0xFF);
            let gdt = &mut *self.gdt.get();
            gdt[0] = 0;
            gdt[1] = CODIGO_NUCLEO_64;
            gdt[2] = DATOS_NUCLEO;
            gdt[3] = DATOS_USUARIO;
            gdt[4] = CODIGO_USUARIO_64;
            // El índice es menor que `MAX_CPUS`: cabe en los 16 bits bajos.
            gdt[7] = DATOS_INDICE | (indice as u64 & 0xFFFF);
        }
        // SEGURIDAD: igual que arriba.
        unsafe { self.escribir_descriptor_tss() };
    }

    /// Escribe el descriptor del TSS como "disponible" (LTR falla si está
    /// marcado ocupado, que es como queda después de cargarlo).
    ///
    /// # Seguridad
    /// Como `preparar`.
    unsafe fn escribir_descriptor_tss(&self) {
        let base = self.tss() as u64;
        let limite = (TAMANO_TSS - 1) as u64;
        let bajo = (limite & 0xFFFF)
            | ((base & 0xFF_FFFF) << 16)
            | (TIPO_TSS_DISPONIBLE << 40)
            | (((limite >> 16) & 0xF) << 48)
            | (((base >> 24) & 0xFF) << 56);
        let alto = base >> 32;
        // SEGURIDAD: las entradas 5 y 6 son del TSS; exclusividad por contrato.
        unsafe {
            let gdt = &mut *self.gdt.get();
            gdt[5] = bajo;
            gdt[6] = alto;
        }
    }

    /// Carga la GDT, recarga los segmentos (CS por retorno lejano) y TR.
    ///
    /// # Seguridad
    /// Interrupciones apagadas; tablas preparadas; propias de esta CPU.
    pub(super) unsafe fn cargar(&self) {
        // SEGURIDAD: por contrato de la función.
        unsafe { self.escribir_descriptor_tss() };
        let descriptor = DescriptorTabla {
            limite: (ENTRADAS_GDT * 8 - 1) as u16,
            base: self.gdt.get() as u64,
        };
        // SEGURIDAD: la GDT tiene los descriptores de arriba y vive para
        // siempre; el retorno lejano recarga CS con el código del núcleo y
        // vuelve a la instrucción siguiente; los demás selectores son válidos;
        // TR apunta a un TSS disponible.
        unsafe {
            asm!(
                "lgdt [{descriptor}]",
                "push {codigo}",
                "lea {temporal}, [rip + 2f]",
                "push {temporal}",
                "retfq",
                "2:",
                "mov ds, {datos:x}",
                "mov es, {datos:x}",
                "mov ss, {datos:x}",
                "mov fs, {nulo:x}",
                "mov gs, {nulo:x}",
                "ltr {tss:x}",
                descriptor = in(reg) ptr::from_ref(&descriptor),
                codigo = in(reg) u64::from(SELECTOR_CODIGO_NUCLEO),
                temporal = out(reg) _,
                datos = in(reg) u64::from(SELECTOR_DATOS_NUCLEO),
                nulo = in(reg) 0u64,
                tss = in(reg) u64::from(SELECTOR_TSS),
                options(preserves_flags)
            );
        }
    }

    /// Fija RSP0. Solo la CPU dueña, con interrupciones apagadas.
    pub(super) fn fijar_rsp0(&self, tope: u64) {
        // SEGURIDAD: RSP0 está dentro del TSS; solo la CPU dueña lo escribe
        // (se llama con `percpu::actual()`), y el procesador lo lee solo al
        // entrar desde usuario, lo que no puede pasar en medio de esta escritura.
        unsafe { self.escribir_tss::<u64>(DESPL_RSP0, tope) };
    }

    /// Cambia el tope de la pila IST`n`.
    ///
    /// # Seguridad
    /// Solo la CPU dueña, con interrupciones apagadas, fuera del manejador que
    /// usa esa pila.
    pub(super) unsafe fn fijar_ist(&self, n: usize, tope: u64) {
        assert!((1..=CANTIDAD_IST).contains(&n), "gdt: número de IST fuera de rango");
        // SEGURIDAD: por contrato de la función.
        unsafe { self.escribir_tss::<u64>(despl_ist(n), tope) };
    }

    fn abrir_mapa(&self, mapa: &[u8; TAMANO_MAPA_PUERTOS]) {
        // SEGURIDAD: el mapa ocupa `TSS_BASICO..TSS_BASICO + 8192` dentro del
        // TSS; solo la CPU dueña lo escribe y el procesador lo lee solo en
        // instrucciones de E/S de usuario, que no corren en este momento.
        unsafe {
            ptr::copy_nonoverlapping(mapa.as_ptr(), self.tss().add(TSS_BASICO), TAMANO_MAPA_PUERTOS);
            self.escribir_tss::<u16>(DESPL_BASE_MAPA, TSS_BASICO as u16);
        }
    }

    fn cerrar_mapa(&self) {
        // SEGURIDAD: como en `abrir_mapa`.
        unsafe { self.escribir_tss::<u16>(DESPL_BASE_MAPA, MAPA_CERRADO) };
    }
}

/// Base del TSS de esta CPU, para el estado del anfitrión de VT-x.
pub fn base_tss() -> u64 {
    percpu::actual().tablas.tss() as u64
}

/// Vuelve a cargar TR de esta CPU: una salida de VT-x lo deja con límite 0x67,
/// sin el mapa de puertos.
///
/// # Seguridad
/// Interrupciones apagadas y la GDT de esta CPU cargada.
pub unsafe fn recargar_tr() {
    // SEGURIDAD: por contrato; el descriptor se marca disponible, como exige
    // `ltr`, y apunta al TSS de esta CPU, que vive para siempre.
    unsafe {
        percpu::actual().tablas.escribir_descriptor_tss();
        asm!("ltr {tss:x}", tss = in(reg) u64::from(SELECTOR_TSS), options(nostack, preserves_flags));
    }
}

/// Da al proceso que va a correr en esta CPU los puertos marcados con 0 en
/// `mapa` (bit en 1 = puerto prohibido, como lo lee el procesador). `tareas`
/// lo llama al cambiar a un proceso con permiso de puertos.
pub fn fijar_mapa_puertos(mapa: &[u8; TAMANO_MAPA_PUERTOS]) {
    registros::sin_interrupciones(|| {
        let datos = percpu::actual();
        datos.tablas.abrir_mapa(mapa);
        datos.mapa_puertos_abierto.store(true, Ordering::Relaxed);
    });
}

/// Quita todo permiso de puertos en esta CPU. `tareas` lo llama al cambiar a un
/// proceso sin puertos; si el mapa ya estaba cerrado no hace nada.
pub fn puertos_cerrados() {
    registros::sin_interrupciones(|| {
        let datos = percpu::actual();
        if datos.mapa_puertos_abierto.swap(false, Ordering::Relaxed) {
            datos.tablas.cerrar_mapa();
        }
    });
}
