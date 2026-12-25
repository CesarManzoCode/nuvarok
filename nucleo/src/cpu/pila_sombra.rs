//! Pila sombra del procesador (CET shadow stack, I-022).
//!
//! Con la pila sombra encendida, cada `call` guarda la dirección de retorno
//! también en una segunda pila que las escrituras normales no pueden tocar, y
//! cada `ret` compara las dos: si no coinciden, el procesador lanza #CP
//! (vector 21) en lugar de saltar. El núcleo la usa en dos niveles:
//!
//! - **Núcleo (supervisor, S_CET):** cada pila del núcleo trae debajo su pila
//!   sombra (`memoria::zona_nucleo::reservar_pila`), con el testigo del
//!   supervisor en su última palabra. `PL0_SSP` apunta al testigo del hilo que
//!   corre (lo pone `tareas` al cambiar de hilo); la tabla `ISST` de cada CPU
//!   apunta a los testigos de las pilas sombra de sus IST. El cambio de hilo
//!   (`contexto::cambiar`) cambia también de pila sombra con
//!   `RSTORSSP`/`SAVEPREVSSP`; la entrada de `syscall` marca ocupado el testigo
//!   con `SETSSBSY` y la salida por `sysret` lo libera con `CLRSSBSY`.
//! - **Usuario (U_CET):** cada hilo de usuario tiene su pila sombra en su
//!   espacio (la crea `tareas` al arrancarlo) y su `U_CET` y `PL3_SSP`, que
//!   `tareas` guarda y restaura con el resto de su estado.
//!
//! Se enciende solo si CPUID declara CET_SS (7.0 ECX bit 7); si no, el núcleo
//! lo dice en el registro y sigue sin ella. La opción de arranque
//! `pila_sombra=no|nucleo|usuario` apaga una parte o las dos.
//!
//! # Cuándo se enciende la del núcleo
//!
//! CR4.CET se pone en `caracteristicas::activar_en_esta_cpu` (con S_CET en 0).
//! S_CET.SH_STK_EN se enciende en cada CPU solo en `contexto::cambiar_primero`,
//! al empezar a planificar, cuando el contexto de arranque se abandona: así
//! nunca se enciende en medio de una cadena de llamadas de Rust que después
//! vuelva por `ret` sin entradas en la pila sombra. El byte por CPU
//! `pila_sombra_encendida` lo dice al ensamblador.
//!
//! # Lo que no puede correr con la pila sombra encendida
//!
//! Los servicios de UEFI (el firmware no promete respetarla), `VMRUN` (el
//! llenado del RSB deja llamadas sin retorno) y la suspensión a S3 (al
//! despertar la CPU viene con S_CET en 0) corren dentro de
//! `sin_pila_sombra`, que la apaga y al volver la reanuda exactamente donde
//! estaba con un testigo de restauración.

use core::arch::asm;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use comun::llamadas::Error;

use super::entradas::MarcoInterrupcion;
use super::percpu::{self, DatosCpu};
use super::registros::{self, msr};
use crate::memoria::{DirVirtual, PAGINA};

/// Bit de S_CET/U_CET que enciende la pila sombra.
pub const SH_STK_EN: u64 = 1 << 0;

/// Bit de ocupado del testigo del supervisor.
const OCUPADO: u64 = 1;

/// Separación entre los dos testigos de la pila sombra de la IST de NMI: la
/// entrada de NMI baja ISST[2] en esta cantidad mientras atiende, igual que
/// baja la pila IST2 (`entradas::MARGEN_NMI`), para que una NMI anidada use
/// el segundo testigo y no encuentre ocupado el primero.
pub const MARGEN_SOMBRA_NMI: u64 = 8192;

/// El procesador declara pila sombra (CPUID).
static CPU_LA_TIENE: AtomicBool = AtomicBool::new(false);
/// Pila sombra del núcleo elegida: las pilas del núcleo se reservan con la
/// suya y cada CPU la enciende al empezar a planificar.
pub(super) static NUCLEO_ELEGIDA: AtomicBool = AtomicBool::new(false);
/// Pila sombra de los hilos de usuario elegida.
static USUARIO: AtomicBool = AtomicBool::new(false);
/// Se apagó (todo o una parte) con la opción de arranque.
static APAGADA_POR_OPCION: AtomicBool = AtomicBool::new(false);
/// Pilas sombra de usuario creadas desde el arranque.
static CREADAS_USUARIO: AtomicU64 = AtomicU64::new(0);

/// Decide qué partes de la pila sombra se usan, según CPUID y la opción de
/// arranque `pila_sombra`, y lo dice en el registro. La llama
/// `iniciar_bsp_temprano` antes de `activar_en_esta_cpu`.
pub(super) fn decidir() {
    let c = super::caracteristicas::caracteristicas();
    CPU_LA_TIENE.store(c.pila_sombra, Ordering::Relaxed);
    if !c.pila_sombra {
        crate::info!("cpu: el procesador no declara pila sombra (CPUID 7.0 ECX bit 7, CET_SS): el núcleo sigue sin ella");
        return;
    }
    let opcion = crate::opciones::opcion("pila_sombra");
    let (nucleo, usuario) = match opcion {
        Some("no") => (false, false),
        Some("nucleo") => (true, false),
        Some("usuario") => (false, true),
        None | Some("si") | Some("sí") => (true, true),
        Some(otra) => {
            crate::aviso!("cpu: opción pila_sombra={} desconocida (vale no, nucleo o usuario): se usan las dos", otra);
            (true, true)
        }
    };
    APAGADA_POR_OPCION.store(!(nucleo && usuario), Ordering::Relaxed);
    // Con las tablas separadas el procesador no vería la pila sombra del hilo
    // al entrar. Ningún procesador vulnerable a Meltdown trae CET.
    let nucleo = nucleo && !super::mitigaciones::plan().aislar;
    NUCLEO_ELEGIDA.store(nucleo, Ordering::Relaxed);
    USUARIO.store(usuario, Ordering::Relaxed);
    crate::info!(
        "cpu: pila sombra (CET_SS) declarada por el procesador: del núcleo {}, de usuario {}{}",
        if nucleo { "sí" } else { "no" },
        if usuario { "sí" } else { "no" },
        if opcion.is_some() { " (por la opción pila_sombra)" } else { "" }
    );
}

/// El procesador declara pila sombra.
pub fn cpu_la_tiene() -> bool {
    CPU_LA_TIENE.load(Ordering::Relaxed)
}

/// La pila sombra del núcleo está elegida (las pilas del núcleo la traen).
pub fn nucleo_elegida() -> bool {
    NUCLEO_ELEGIDA.load(Ordering::Relaxed)
}

/// Los hilos de usuario corren con pila sombra.
pub fn usuario_activa() -> bool {
    USUARIO.load(Ordering::Relaxed)
}

/// Alguna de las dos partes está elegida (CR4.CET hace falta).
pub fn alguna_elegida() -> bool {
    nucleo_elegida() || usuario_activa()
}

/// La opción de arranque apagó alguna parte.
pub fn apagada_por_opcion() -> bool {
    APAGADA_POR_OPCION.load(Ordering::Relaxed)
}

/// La pila sombra del núcleo está encendida en la CPU que ejecuta.
pub fn encendida_aqui() -> bool {
    percpu::gs_listo() && percpu::actual().pila_sombra_encendida.load(Ordering::Relaxed)
}

/// Pilas sombra de usuario creadas desde el arranque.
pub fn creadas_usuario() -> u64 {
    CREADAS_USUARIO.load(Ordering::Relaxed)
}

pub(crate) fn contar_creada_usuario() {
    CREADAS_USUARIO.fetch_add(1, Ordering::Relaxed);
}

/// Puntero de la pila sombra de la CPU (0 si está apagada: `RDSSP` no hace
/// nada sin CET, y el registro se pone en 0 antes).
#[inline(always)]
pub fn leer_ssp() -> u64 {
    let mut ssp: u64 = 0;
    // SEGURIDAD: `rdsspq` solo lee el puntero de la pila sombra; sin CET es
    // una instrucción del espacio de NOP y deja el registro como estaba.
    unsafe { asm!("rdsspq {}", inout(reg) ssp, options(nomem, nostack, preserves_flags)) };
    ssp
}

/// Dirección en el mapa directo de la palabra `virt` de la mitad alta (para
/// escribir en una pila sombra del núcleo, que es de solo lectura para las
/// escrituras normales).
fn alias(virt: u64) -> Option<*mut u64> {
    let (fisica, _, _) = crate::memoria::paginas::traducir_en(crate::memoria::paginas::raiz_nucleo(), DirVirtual(virt))?;
    Some(crate::memoria::fisica_a_virtual(fisica).cast::<u64>())
}

/// Escribe `valor` en la palabra `virt` de una pila sombra del núcleo.
///
/// # Seguridad
/// `virt` es una palabra de una pila sombra del núcleo que nadie usa: debajo
/// del puntero de la pila sombra que corre o en una pila que no corre.
pub unsafe fn escribir_en_pila_sombra(virt: u64, valor: u64) -> Result<(), Error> {
    let destino = alias(virt).ok_or(Error::NoEncontrado)?;
    // SEGURIDAD: alias en el mapa directo del marco de esa palabra (lo exige la función).
    unsafe { destino.write_volatile(valor) };
    Ok(())
}

/// Prepara la pila sombra de un hilo nuevo del núcleo para que el primer
/// `cambiar` hacia él vuelva a `retorno`: deja `retorno` debajo del testigo
/// del supervisor y debajo un testigo de restauración. Devuelve el puntero
/// que va en `ContextoNucleo::ssp`.
///
/// # Seguridad
/// `token` es el testigo de la pila sombra de una pila que no usa nadie.
pub unsafe fn preparar_hilo(token: u64, retorno: u64) -> u64 {
    // SEGURIDAD: las dos palabras están dentro de la pila sombra, debajo del
    // testigo, y la pila no la usa nadie (lo exige la función).
    let hecho = unsafe {
        escribir_en_pila_sombra(token - 8, retorno)
            .and_then(|()| escribir_en_pila_sombra(token - 16, (token - 8) | 1))
    };
    if hecho.is_err() {
        panic!("pila sombra: la pila sombra de un hilo nuevo ({token:#x}) no está mapeada");
    }
    token - 16
}

// --- Tabla de las IST y MSR por CPU ---------------------------------------------------------

/// Testigo de la pila sombra de la pila IST que termina en `tope` (de
/// `paginas` páginas), si tiene.
fn token_de_pila(tope: u64, paginas: usize) -> Option<u64> {
    if !nucleo_elegida() || tope == 0 {
        return None;
    }
    let base = tope - paginas as u64 * PAGINA;
    if !(crate::memoria::zona_nucleo::ZONA_PILAS_INICIO..crate::memoria::zona_nucleo::ZONA_PILAS_FIN).contains(&base) {
        return None;
    }
    Some(base - PAGINA - 8)
}

/// Llena la tabla de pilas sombra de las IST de `datos` con los testigos de
/// las pilas IST de topes `topes` (de `paginas` páginas cada una), y deja el
/// segundo testigo de la de NMI.
pub(super) fn preparar_isst(datos: &DatosCpu, topes: &[u64], paginas: usize) {
    for (n, &tope) in topes.iter().enumerate() {
        let Some(token) = token_de_pila(tope, paginas) else {
            continue;
        };
        if n + 1 == 2 {
            // SEGURIDAD: palabra de la pila sombra de la IST de NMI, que nadie
            // usa todavía (o que no corre: se prepara antes de cargarla).
            if unsafe { escribir_en_pila_sombra(token - MARGEN_SOMBRA_NMI, token - MARGEN_SOMBRA_NMI) }.is_err() {
                panic!("pila sombra: la pila sombra de la IST de NMI no está mapeada");
            }
        }
        datos.isst.0[n + 1].store(token, Ordering::Relaxed);
    }
}

/// Carga en esta CPU la tabla de las IST y deja apagada la pila sombra de
/// usuario hasta que corra un hilo. La llaman `iniciar_bsp` y
/// `reanudar_esta_cpu`.
///
/// # Seguridad
/// Interrupciones apagadas; `datos` es el de esta CPU, con la tabla llena.
pub(super) unsafe fn activar_en_esta_cpu(datos: &DatosCpu) {
    if nucleo_elegida() {
        let tabla = core::ptr::from_ref(&datos.isst) as u64;
        // SEGURIDAD: CR4.CET está puesto (`alguna_elegida`); la tabla es de
        // esta CPU, vive para siempre y está alineada.
        unsafe { registros::escribir_msr(msr::ISST_ADDR, tabla) };
    }
    if usuario_activa() {
        // SEGURIDAD: CR4.CET está puesto; 0 apaga la pila sombra de usuario.
        unsafe { registros::escribir_msr(msr::U_CET, 0) };
    }
}

/// Fija `PL0_SSP` (el testigo del hilo que va a correr). La llama `tareas`
/// en cada cambio de hilo, con interrupciones apagadas.
pub fn fijar_pl0(token: Option<u64>) {
    if let Some(token) = token
        && nucleo_elegida()
    {
        // SEGURIDAD: CR4.CET está puesto; el testigo es la última palabra de
        // la pila sombra del hilo, alineada a 8.
        unsafe { registros::escribir_msr(msr::PL0_SSP, token) };
    }
}

// --- Usuario -------------------------------------------------------------------------------

/// Lee `PL3_SSP` (el puntero de la pila sombra de usuario del hilo que está
/// en el núcleo). 0 si la pila sombra de usuario no está elegida.
pub fn leer_pl3() -> u64 {
    if usuario_activa() { registros::leer_msr(msr::PL3_SSP) } else { 0 }
}

/// Carga en la CPU el estado CET de usuario de un hilo.
///
/// # Seguridad
/// Interrupciones apagadas; el hilo es el que va a correr en esta CPU.
pub unsafe fn cargar_usuario(u_cet: u64, ssp: u64) {
    if !usuario_activa() {
        return;
    }
    // SEGURIDAD: CR4.CET está puesto; `ssp` está alineado a 8 y es canónico
    // (lo armó el núcleo o lo dejó el procesador).
    unsafe {
        registros::escribir_msr(msr::PL3_SSP, ssp & !7);
        registros::escribir_msr(msr::U_CET, u_cet & SH_STK_EN);
    }
}

/// Fija `PL3_SSP` del hilo que está en el núcleo (vale al volver a usuario).
///
/// # Seguridad
/// Interrupciones apagadas o el valor es el del hilo actual.
pub unsafe fn fijar_pl3(ssp: u64) {
    if usuario_activa() {
        // SEGURIDAD: valor alineado a 8 de la pila sombra del hilo actual.
        unsafe { registros::escribir_msr(msr::PL3_SSP, ssp & !7) };
    }
}

/// Escribe `valor` en la palabra `direccion` de la pila sombra de usuario del
/// hilo actual (`WRUSS`). `DireccionInvalida` si no es una página de pila
/// sombra de usuario.
pub fn escribir_usuario(direccion: u64, valor: u64) -> Result<(), Error> {
    if !usuario_activa() || direccion % 8 != 0 || !super::usuario::rango_de_usuario(direccion, 8) {
        return Err(Error::DireccionInvalida);
    }
    super::usuario::escribir_pila_sombra_usuario(direccion, valor)
}

// --- Cambiar el rip de un marco del núcleo ------------------------------------------------------

/// Cambia el `rip` al que vuelve `marco`. Si el marco es de una interrupción
/// tomada en el núcleo con la pila sombra encendida, el procesador guardó en
/// la pila sombra el cs, el rip y el puntero de la pila sombra del momento, y
/// `iretq` los compara con los del marco: se cambia también el rip guardado
/// allí (por el mapa directo; sin `WRSS`, que queda apagado). Lo usan la
/// recuperación de las copias de usuario y el depurador del núcleo.
pub fn cambiar_rip_de_marco(marco: &mut MarcoInterrupcion, nueva: u64) {
    if !marco.es_usuario() && encendida_aqui() {
        let ssp = leer_ssp();
        if ssp != 0 && !parchar_retorno_de_marco(ssp, marco.rip, marco.cs, nueva) {
            crate::error!(
                "pila sombra: no se encontró en la pila sombra el marco de la interrupción (rip {:#x}); su iretq dará #CP",
                marco.rip
            );
        }
    }
    marco.rip = nueva;
}

/// Busca hacia arriba desde `ssp` el trío (ssp, rip, cs) que dejó una
/// interrupción tomada en el núcleo, y cambia su rip. Se detiene en el
/// testigo del supervisor de la pila sombra (la palabra que vale su propia
/// dirección), que es la última palabra de toda pila sombra del núcleo.
fn parchar_retorno_de_marco(ssp: u64, rip: u64, cs: u64, nueva: u64) -> bool {
    const MAX_PALABRAS: u64 = 4096;
    let leer = |dir: u64| -> Option<u64> {
        let mut b = [0u8; 8];
        (crate::fallos::leer_memoria_nucleo(dir, &mut b) == 8).then(|| u64::from_le_bytes(b))
    };
    let es_testigo = |dir: u64, v: u64| v & !OCUPADO == dir;
    let mut x = ssp & !7;
    for _ in 0..MAX_PALABRAS {
        let Some(v0) = leer(x) else { return false };
        if es_testigo(x, v0) {
            return false;
        }
        let Some(v1) = leer(x + 8) else { return false };
        if es_testigo(x + 8, v1) {
            return false;
        }
        let Some(v2) = leer(x + 16) else { return false };
        if v1 == rip && v2 == cs && v0 & 3 == 0 && v0 > x {
            // SEGURIDAD: palabra de la pila sombra en uso, pero de un marco que
            // solo lee el `iretq` de esta misma interrupción, que todavía no corrió.
            return unsafe { escribir_en_pila_sombra(x + 8, nueva) }.is_ok();
        }
        x += 8;
    }
    false
}

// --- Correr sin pila sombra -----------------------------------------------------------------

/// Corre `f` con la pila sombra del núcleo apagada en esta CPU y la vuelve a
/// encender después, en el mismo punto donde estaba (testigo de restauración
/// debajo del puntero actual y `RSTORSSP`). Para lo que no puede correr con
/// ella: servicios de UEFI, `VMRUN`, suspensión a S3.
///
/// Exige interrupciones apagadas durante todo `f` (un cambio de hilo con la
/// pila sombra apagada dejaría el estado de la CPU mal anotado). Si `f`
/// vuelve de una suspensión, la CPU ya tiene CR4.CET y los MSR repuestos.
#[inline(never)]
pub fn sin_pila_sombra<R>(f: impl FnOnce() -> R) -> R {
    if !encendida_aqui() {
        return f();
    }
    assert!(
        registros::leer_rflags() & registros::rflags::IF == 0,
        "pila sombra: sin_pila_sombra con interrupciones habilitadas"
    );
    let ssp = leer_ssp();
    let token = ssp - 8;
    let Some(destino) = alias(token) else {
        panic!("pila sombra: la pila sombra actual ({ssp:#x}) no está mapeada");
    };
    let datos = percpu::actual();
    // SEGURIDAD: `token` está debajo del puntero de la pila sombra (libre).
    // Entre la escritura y el apagado no hay llamadas que la pisen. Con
    // S_CET en 0 los `call` de `f` no tocan la pila sombra.
    unsafe {
        asm!(
            "mov qword ptr [{destino}], {valor}",
            "wrmsr",
            destino = in(reg) destino,
            valor = in(reg) ssp | 1,
            in("ecx") msr::S_CET,
            in("eax") 0u32,
            in("edx") 0u32,
            options(nostack, preserves_flags),
        );
    }
    datos.pila_sombra_encendida.store(false, Ordering::Relaxed);
    let resultado = f();
    datos.pila_sombra_encendida.store(true, Ordering::Relaxed);
    // SEGURIDAD: CR4.CET está puesto (también al volver de S3: lo repone
    // `reanudar_esta_cpu`); `token` tiene un testigo de restauración válido
    // que apunta a `ssp`; `incsspq` saca el testigo de «SSP anterior» que
    // deja `rstorssp`, y la pila sombra queda donde estaba al entrar.
    unsafe {
        asm!(
            "wrmsr",
            "rstorssp [{token}]",
            "mov {uno}, 1",
            "incsspq {uno}",
            token = in(reg) token,
            uno = out(reg) _,
            in("ecx") msr::S_CET,
            in("eax") SH_STK_EN as u32,
            in("edx") 0u32,
            options(nostack),
        );
    }
    resultado
}

/// Información de la pila sombra del núcleo de la CPU que ejecuta, para la
/// pantalla de fallos: (encendida, puntero, S_CET, PL0_SSP).
pub fn estado_cpu() -> (bool, u64, u64, u64) {
    if !nucleo_elegida() {
        return (false, 0, 0, 0);
    }
    (encendida_aqui(), leer_ssp(), registros::leer_msr(msr::S_CET), registros::leer_msr(msr::PL0_SSP))
}
