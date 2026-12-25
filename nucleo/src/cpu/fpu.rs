//! Estado vectorial de los programas (x87, SSE, AVX y PKRU) con XSAVE.
//!
//! Guardado ansioso (I-008, sección 7): `tareas` guarda el estado del hilo que
//! sale y restaura el del que entra en cada cambio de hilo. El núcleo no usa
//! registros vectoriales (se compila sin SSE), así que el estado de la CPU es
//! siempre el del hilo de usuario actual.
//!
//! XCR0 = x87 | SSE | AVX | AVX-512 (también el de AVX10) | PKRU | APX, cada uno
//! si la CPU lo tiene. AMX queda apagado: su estado son 8 KiB más por hilo, y los
//! programas ven en XCR0 que no lo tienen. El tamaño del área sale de CPUID 0xD con ese XCR0 activo.
//! Formato estándar (no compacto): `XSAVEOPT` si existe, si no `XSAVE`; sin
//! XSAVE se cae a `FXSAVE` (512 bytes, solo x87 y SSE).

use core::alloc::Layout;
use core::arch::asm;
use core::cell::UnsafeCell;
use core::ptr::{self, NonNull};

use super::caracteristicas::caracteristicas;
use super::registros::{self, cpuid};
use crate::sinc::Una;
use comun::llamadas::Error;

pub const XCR0_X87: u64 = 1 << 0;
pub const XCR0_SSE: u64 = 1 << 1;
pub const XCR0_AVX: u64 = 1 << 2;
/// Máscaras, mitad alta de ZMM0-15 y ZMM16-31: van las tres o ninguna.
pub const XCR0_AVX512: u64 = 0b111 << 5;
pub const XCR0_PKRU: u64 = 1 << 9;
/// Los 16 registros generales nuevos de APX. En el formato estándar ocupan el
/// lugar que dejó MPX.
pub const XCR0_APX: u64 = 1 << 19;

/// Alineación del área (exigida por XSAVE).
pub const ALINEACION_AREA: usize = 64;

/// Tope del área inicial estática; con todo lo que se activa ocupa 2696 bytes.
const MAXIMO_AREA: usize = 4096;

const DESPL_FCW: usize = 0;
const DESPL_MXCSR: usize = 24;
const DESPL_MXCSR_MASCARA: usize = 28;
const DESPL_CABECERA: usize = 512;
const TAMANO_LEGADO: usize = 512;
const TAMANO_CABECERA: usize = 64;
const FCW_INICIAL: u16 = 0x037F;
const MXCSR_INICIAL: u32 = 0x1F80;
/// Máscara de MXCSR cuando FXSAVE informa 0 (CPU sin DAZ).
const MXCSR_MASCARA_DEFECTO: u32 = 0xFFBF;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Instruccion {
    Xsaveopt,
    Xsave,
    Fxsave,
}

struct Estado {
    xcr0: u64,
    tamano: usize,
    instruccion: Instruccion,
    mascara_mxcsr: u32,
}

static ESTADO: Una<Estado> = Una::new();

#[repr(C, align(64))]
struct AreaInicial(UnsafeCell<[u8; MAXIMO_AREA]>);

// SEGURIDAD: se escribe una sola vez dentro de la iniciación de `ESTADO`
// (exclusiva por `Una`) y después solo se lee.
unsafe impl Sync for AreaInicial {}

static AREA_INICIAL: AreaInicial = AreaInicial(UnsafeCell::new([0; MAXIMO_AREA]));

/// XCR0 que usa el núcleo para los programas.
fn xcr0_deseado() -> u64 {
    let c = caracteristicas();
    let mut xcr0 = XCR0_X87 | XCR0_SSE;
    if c.avx {
        xcr0 |= XCR0_AVX;
        if c.xcr0_admitido & XCR0_AVX512 == XCR0_AVX512 {
            xcr0 |= XCR0_AVX512;
        }
    }
    xcr0 |= XCR0_APX;
    if c.pku {
        xcr0 |= XCR0_PKRU;
    }
    (xcr0 & c.xcr0_admitido) | XCR0_X87
}

/// Pone XCR0 en esta CPU y, la primera vez (CPU de arranque), calcula el
/// tamaño del área y arma el estado inicial.
///
/// # Seguridad
/// CR4.OSFXSR ya activo, y CR4.OSXSAVE si hay XSAVE; ningún hilo tiene estado
/// vectorial vivo en esta CPU.
pub(super) unsafe fn activar_en_esta_cpu() {
    if caracteristicas().xsave {
        // SEGURIDAD: OSXSAVE activo y solo componentes admitidos, con x87.
        unsafe { registros::escribir_xcr0(xcr0_deseado()) };
    }
    ESTADO.obtener_o_iniciar(calcular);
}

fn calcular() -> Estado {
    let c = caracteristicas();
    let (xcr0, tamano, instruccion) = if c.xsave {
        let tamano = cpuid(0xD, 0).ebx as usize;
        let instruccion = if c.xsaveopt { Instruccion::Xsaveopt } else { Instruccion::Xsave };
        (xcr0_deseado(), tamano, instruccion)
    } else {
        (XCR0_X87 | XCR0_SSE, TAMANO_LEGADO, Instruccion::Fxsave)
    };
    assert!(
        (TAMANO_LEGADO..=MAXIMO_AREA).contains(&tamano),
        "fpu: tamaño del área vectorial fuera de lo previsto"
    );

    // Máscara de MXCSR: la que informa FXSAVE en su campo 28.
    #[repr(C, align(16))]
    struct Legado([u8; TAMANO_LEGADO]);
    let mut legado = Legado([0; TAMANO_LEGADO]);
    // SEGURIDAD: búfer de 512 bytes alineado a 16, como exige FXSAVE; OSFXSR
    // está activo.
    unsafe { asm!("fxsave64 [{}]", in(reg) legado.0.as_mut_ptr(), options(nostack, preserves_flags)) };
    let mascara = u32::from_le_bytes([
        legado.0[DESPL_MXCSR_MASCARA],
        legado.0[DESPL_MXCSR_MASCARA + 1],
        legado.0[DESPL_MXCSR_MASCARA + 2],
        legado.0[DESPL_MXCSR_MASCARA + 3],
    ]);
    let mascara_mxcsr = if mascara == 0 { MXCSR_MASCARA_DEFECTO } else { mascara };

    // Área inicial: todo en cero (XSTATE_BV = 0: cada componente en su estado
    // inicial al restaurar) salvo FCW y MXCSR, que también valen para FXRSTOR.
    // SEGURIDAD: esto corre dentro de la iniciación única de `ESTADO`, la
    // única escritura de `AREA_INICIAL`; nadie la lee antes de `LISTA`.
    let area = unsafe { &mut *AREA_INICIAL.0.get() };
    area[DESPL_FCW..DESPL_FCW + 2].copy_from_slice(&FCW_INICIAL.to_le_bytes());
    area[DESPL_MXCSR..DESPL_MXCSR + 4].copy_from_slice(&MXCSR_INICIAL.to_le_bytes());

    crate::info!(
        "fpu: XCR0 {:#x}, área de {} bytes, guardado con {:?}",
        xcr0,
        tamano,
        instruccion
    );
    Estado { xcr0, tamano, instruccion, mascara_mxcsr }
}

/// Tamaño en bytes del área de estado vectorial de un hilo.
pub fn tamano_area() -> usize {
    ESTADO.obtener().tamano
}

/// XCR0 activo en todas las CPU.
pub fn xcr0() -> u64 {
    ESTADO.obtener().xcr0
}

/// Estado vectorial limpio (FCW 0x37F, MXCSR 0x1F80, todo lo demás en su
/// estado inicial), de `tamano_area()` bytes.
pub fn area_inicial() -> &'static [u8] {
    let tamano = tamano_area();
    // SEGURIDAD: `ESTADO` ya está iniciado (lo exige `tamano_area`), así que
    // el área inicial ya no cambia.
    let area = unsafe { &*AREA_INICIAL.0.get() };
    &area[..tamano]
}

/// Guarda el estado vectorial de esta CPU en `area`.
///
/// # Seguridad
/// `area` apunta a `tamano_area()` bytes escribibles, alineados a 64.
#[inline]
pub unsafe fn guardar(area: *mut u8) {
    let estado = ESTADO.obtener();
    // SEGURIDAD: área válida por contrato; la máscara EDX:EAX en unos guarda
    // todo lo activo en XCR0.
    unsafe {
        match estado.instruccion {
            Instruccion::Xsaveopt => asm!(
                "xsaveopt64 [{}]",
                in(reg) area,
                in("eax") u32::MAX,
                in("edx") u32::MAX,
                options(nostack, preserves_flags)
            ),
            Instruccion::Xsave => asm!(
                "xsave64 [{}]",
                in(reg) area,
                in("eax") u32::MAX,
                in("edx") u32::MAX,
                options(nostack, preserves_flags)
            ),
            Instruccion::Fxsave => asm!("fxsave64 [{}]", in(reg) area, options(nostack, preserves_flags)),
        }
    }
}

/// Restaura el estado vectorial de esta CPU desde `area`.
///
/// # Seguridad
/// `area` apunta a `tamano_area()` bytes alineados a 64 con un estado válido:
/// guardado por `guardar`, copiado de `area_inicial` o aceptado por `validar`.
/// Un estado inválido produce #GP en el núcleo.
#[inline]
pub unsafe fn restaurar(area: *const u8) {
    let estado = ESTADO.obtener();
    // SEGURIDAD: área válida por contrato.
    unsafe {
        match estado.instruccion {
            Instruccion::Xsaveopt | Instruccion::Xsave => asm!(
                "xrstor64 [{}]",
                in(reg) area,
                in("eax") u32::MAX,
                in("edx") u32::MAX,
                options(readonly, nostack, preserves_flags)
            ),
            Instruccion::Fxsave => asm!("fxrstor64 [{}]", in(reg) area, options(readonly, nostack, preserves_flags)),
        }
    }
}

/// Comprueba que `datos` (venidos de un programa) sean un estado que se puede
/// restaurar sin #GP: MXCSR sin bits reservados y, con XSAVE, cabecera en
/// formato estándar con solo componentes activos.
pub fn validar(datos: &[u8]) -> Result<(), Error> {
    let estado = ESTADO.obtener();
    if datos.len() < estado.tamano {
        return Err(Error::BuferChico);
    }
    let leer_u32 = |d: usize| u32::from_le_bytes([datos[d], datos[d + 1], datos[d + 2], datos[d + 3]]);
    let leer_u64 = |d: usize| u64::from(leer_u32(d)) | (u64::from(leer_u32(d + 4)) << 32);
    if leer_u32(DESPL_MXCSR) & !estado.mascara_mxcsr != 0 {
        return Err(Error::ArgumentoInvalido);
    }
    if estado.instruccion != Instruccion::Fxsave {
        let xstate_bv = leer_u64(DESPL_CABECERA);
        let xcomp_bv = leer_u64(DESPL_CABECERA + 8);
        let reservado = &datos[DESPL_CABECERA + 16..DESPL_CABECERA + TAMANO_CABECERA];
        if xstate_bv & !estado.xcr0 != 0 || xcomp_bv != 0 || reservado.iter().any(|&b| b != 0) {
            return Err(Error::ArgumentoInvalido);
        }
    }
    Ok(())
}

/// Área de estado vectorial de un hilo: memoria del montón alineada a 64 de
/// `tamano_area()` bytes, siempre con un estado válido para restaurar.
pub struct AreaVectorial {
    puntero: NonNull<u8>,
}

// SEGURIDAD: el área es memoria propia sin referencias compartidas; mover o
// compartir `AreaVectorial` entre CPU no comparte nada más.
unsafe impl Send for AreaVectorial {}
// SEGURIDAD: `&AreaVectorial` solo permite leer.
unsafe impl Sync for AreaVectorial {}

impl AreaVectorial {
    /// Disposición de memoria de un área.
    pub fn disposicion() -> Layout {
        match Layout::from_size_align(tamano_area(), ALINEACION_AREA) {
            Ok(disposicion) => disposicion,
            Err(_) => panic!("fpu: el tamaño del área vectorial no forma una disposición válida"),
        }
    }

    /// Área nueva con el estado inicial limpio.
    pub fn nueva() -> Result<AreaVectorial, Error> {
        let disposicion = Self::disposicion();
        // SEGURIDAD: la disposición tiene tamaño distinto de cero.
        let puntero = unsafe { alloc::alloc::alloc(disposicion) };
        let puntero = NonNull::new(puntero).ok_or(Error::SinMemoria)?;
        let inicial = area_inicial();
        // SEGURIDAD: el área recién reservada tiene `inicial.len()` bytes.
        unsafe { ptr::copy_nonoverlapping(inicial.as_ptr(), puntero.as_ptr(), inicial.len()) };
        Ok(AreaVectorial { puntero })
    }

    /// Guarda aquí el estado vectorial de esta CPU.
    #[inline]
    pub fn guardar(&mut self) {
        // SEGURIDAD: el área tiene el tamaño y la alineación exigidos.
        unsafe { guardar(self.puntero.as_ptr()) };
    }

    /// Carga en esta CPU el estado guardado aquí.
    #[inline]
    pub fn restaurar(&self) {
        // SEGURIDAD: el área siempre tiene un estado válido (inicial, guardado
        // por la CPU o validado al cargarlo).
        unsafe { restaurar(self.puntero.as_ptr()) };
    }

    /// Vuelve al estado inicial limpio.
    pub fn reiniciar(&mut self) {
        let inicial = area_inicial();
        // SEGURIDAD: mismo tamaño, memoria propia.
        unsafe { ptr::copy_nonoverlapping(inicial.as_ptr(), self.puntero.as_ptr(), inicial.len()) };
    }

    /// Los bytes del área (para copiarlos a un marco de aviso).
    pub fn bytes(&self) -> &[u8] {
        // SEGURIDAD: memoria propia de `tamano_area()` bytes iniciada.
        unsafe { core::slice::from_raw_parts(self.puntero.as_ptr(), tamano_area()) }
    }

    /// Reemplaza el estado por `datos` (venidos de un programa) si `validar`
    /// los acepta.
    pub fn cargar(&mut self, datos: &[u8]) -> Result<(), Error> {
        validar(datos)?;
        let tamano = tamano_area();
        // SEGURIDAD: `validar` comprobó que `datos` tiene al menos `tamano` bytes.
        unsafe { ptr::copy_nonoverlapping(datos.as_ptr(), self.puntero.as_ptr(), tamano) };
        Ok(())
    }
}

impl Drop for AreaVectorial {
    fn drop(&mut self) {
        // SEGURIDAD: se reservó con esta misma disposición en `nueva`.
        unsafe { alloc::alloc::dealloc(self.puntero.as_ptr(), Self::disposicion()) };
    }
}
