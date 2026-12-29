//! Núcleo de Nuvarok: entrada desde el cargador y orden de arranque.
//!
//! El cargador UEFI salta a `entrada_nucleo` con la imagen ya reubicada, el
//! bss en cero, la tabla de páginas propia cargada, las interrupciones
//! apagadas, `rdi` = `InfoArranque` (en el mapa directo) y una pila de
//! `DatosArranque` (ver la declaración `arranque`). Este archivo solo ordena:
//! cada pieza hace su trabajo en su módulo.
//!
//! Todo fallo del arranque que deja al núcleo sin poder seguir termina en
//! `panic!` con la pieza y el error: la pantalla de fallos lo muestra completo
//! (D-035). Lo que el núcleo puede seguir sin tener (intérprete AML, energía,
//! recuperación de páginas) se registra con su error y el arranque sigue, como
//! lo haría un Linux normal.

#![no_std]
#![no_main]

extern crate alloc;

pub mod acpi;
pub mod anfitriones;
pub mod aparatos;
pub mod avisos;
pub mod azar;
pub mod consola;
pub mod cpu;
pub mod depurador;
pub mod efi;
pub mod energia;
pub mod estadisticas;
pub mod errores;
pub mod fallos;
pub mod llamadas;
pub mod medicion;
pub mod memoria;
pub mod objetos;
pub mod opciones;
pub mod programas;
pub mod registro;
pub mod reloj;
pub mod seguridad;
pub mod sinc;
pub mod smbios;
pub mod tareas;
pub mod virtualizacion;

use core::sync::atomic::{AtomicUsize, Ordering};

use comun::arranque::InfoArranque;
use comun::llamadas::Error;

use crate::cpu::registros;
use crate::memoria::DirFisica;

/// CPU secundarias que terminaron su parte del arranque (reloj sincronizado,
/// cola del planificador lista) y están por entrar al planificador.
static SECUNDARIAS_LISTAS: AtomicUsize = AtomicUsize::new(0);

/// Devuelve el valor o detiene el arranque mostrando qué pieza falló y por qué.
#[track_caller]
fn exigir<T>(pieza: &str, resultado: Result<T, Error>) -> T {
    match resultado {
        Ok(valor) => valor,
        Err(error) => panic!("arranque: {} falló con {} ({:?})", pieza, error.nombre(), error),
    }
}

/// Registra el error de una pieza que el núcleo puede no tener, y sigue.
fn tolerar(pieza: &str, resultado: Result<(), Error>) {
    if let Err(error) = resultado {
        crate::error!("arranque: {} falló con {}; el núcleo sigue sin ella", pieza, error.nombre());
    }
}

/// Entrada del núcleo en la CPU de arranque: lo primero de todo es elegir al
/// azar el canario del protector de pila (`seguridad::canario`), antes de
/// que corra ninguna función protegida, mezclando la semilla del cargador,
/// RDRAND (si CPUID lo declara; hasta 32 intentos) y el TSC. El byte bajo
/// queda en 0; si todo da 0 se usa un valor fijo distinto de 0. Después
/// salta a `arrancar_nucleo` con `rdi` (el `InfoArranque`) intacto y la
/// pila como la dejó el cargador.
#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.entrada")]
#[unsafe(naked)]
pub extern "C" fn entrada_nucleo(_info: &'static InfoArranque) -> ! {
    core::arch::naked_asm!(
        "mov r8, qword ptr [rdi + {semilla}]",
        "xor r8, qword ptr [rdi + {semilla} + 8]",
        "rdtsc",
        "shl rdx, 32",
        "or rax, rdx",
        "xor r8, rax",
        "mov r9, rdi",
        "mov eax, 1",
        "xor ecx, ecx",
        "cpuid",
        "bt ecx, 30",
        "jnc 3f",
        "mov ecx, 32",
        "2:",
        "rdrand rax",
        "jc 4f",
        "dec ecx",
        "jnz 2b",
        "jmp 3f",
        "4:",
        "xor r8, rax",
        "or byte ptr [rip + {fuentes}], {con_rdrand}",
        "3:",
        "mov rdi, r9",
        "mov rax, r8",
        "mov rcx, 0x9E3779B97F4A7C15",
        "imul rax, rcx",
        "mov rdx, rax",
        "shr rdx, 29",
        "xor rax, rdx",
        "and rax, -256",
        "jnz 5f",
        "mov rax, 0x5A17C3E9D2B48600",
        "5:",
        "mov qword ptr [rip + {guarda}], rax",
        "or byte ptr [rip + {fuentes}], {elegido}",
        "jmp {arrancar}",
        semilla = const seguridad::canario::DESPLAZAMIENTO_SEMILLA,
        fuentes = sym seguridad::canario::FUENTES,
        guarda = sym seguridad::canario::__stack_chk_guard,
        con_rdrand = const seguridad::canario::FUENTE_RDRAND,
        elegido = const seguridad::canario::FUENTE_ELEGIDO,
        arrancar = sym arrancar_nucleo,
    )
}

/// El arranque del núcleo en la CPU de arranque, después de elegir el canario.
extern "C" fn arrancar_nucleo(info: &'static InfoArranque) -> ! {
    // Lo primero: traducir direcciones físicas (lo usan la consola y el registro).
    memoria::fijar_mapa_directo(info);
    // Pantalla y registro desde el primer instante: desde aquí todo fallo se ve.
    opciones::iniciar(info);
    consola::iniciar(info);
    registro::iniciar(info);
    crate::info!("nuvarok: núcleo en {:#x}, comenzando el arranque", info.nucleo_virtual);

    // Microcódigo antes de leer CPUID: puede cambiar lo que el procesador anuncia.
    cpu::microcodigo::iniciar(info);
    // Procesador: tablas propias, excepciones, protecciones y `syscall`.
    exigir("cpu (temprano)", cpu::iniciar_bsp_temprano());
    azar::iniciar(&info.semilla);

    // Memoria: física, tabla maestra, zona del núcleo y montón; desde aquí hay `alloc`.
    exigir("memoria", memoria::iniciar(info));
    memoria::por_cpu_listo();
    // El ELF del núcleo se queda para siempre: de él salen los símbolos de las
    // cadenas de llamadas de la pantalla de fallos.
    exigir(
        "memoria (retener el ELF del núcleo)",
        memoria::retener_rango(DirFisica(info.nucleo_elf_fisica), info.nucleo_elf_tamano),
    );
    cpu::microcodigo::retener();
    // Sin símbolos la pantalla de fallos muestra direcciones; `fallos` ya lo registró.
    let _ = fallos::iniciar(info);
    // Servicios de ejecución de UEFI (respaldo del reinicio y del apagado):
    // leen la zona EFI de la tabla maestra y `InfoArranque`.
    tolerar("efi", efi::iniciar(info));
    // Lo del arranque que debe ser igual al restaurar una imagen de hibernación.
    energia::hibernacion::anotar_arranque(info);

    // Tablas ACPI, APIC local, pilas IST con guarda y relojes.
    exigir("acpi", acpi::iniciar(info.rsdp));
    // Los datos con que el firmware describe el equipo (marca y modelo).
    tolerar("smbios", smbios::iniciar(info.smbios));
    exigir("cpu", cpu::iniciar_bsp());
    // Antes de que otra CPU reserve: la memoria libre pasa a su nodo.
    memoria::nodos::iniciar();
    exigir("reloj", reloj::iniciar());
    exigir("reloj (CPU de arranque)", reloj::iniciar_cpu());
    medicion::iniciar(info);
    medicion::iniciar_cpu();
    fallos::vigilante::iniciar_cpu();
    // Depurador del núcleo, solo si la opción `depurador` lo pide.
    depurador::iniciar(info);
    match cpu::ioapic::iniciar() {
        // Los aparatos con MSI funcionan igual; los de línea fallan uno por uno.
        Err(comun::llamadas::Error::NoEncontrado) => {
            error!("ioapic: la máquina no tiene ninguno que responda; quedan sin interrupción los aparatos que no usan MSI")
        }
        resultado => exigir("ioapic", resultado),
    }

    // Intérprete AML: apagado, suspensión, rutas de interrupción PCI y estados
    // del procesador. Las tablas ACPI quedan mapeadas donde las dejó el
    // firmware (el intérprete y las demás piezas las leen ahí), así que
    // `AcpiRecuperable` no se libera.
    match acpi::aml::iniciar() {
        Ok(()) => {
            if let Err(error) = acpi::aml::modo_interrupciones_apic() {
                crate::error!("arranque: \\_PIC(1) falló: {}", error);
            }
        }
        Err(error) => crate::error!("arranque: el intérprete AML no arrancó: {}; sin apagado ni suspensión por ACPI", error),
    }

    // Tareas en la CPU de arranque; virtualización en esta CPU.
    exigir("tareas", tareas::iniciar());
    exigir("tareas (CPU de arranque)", tareas::iniciar_cpu());
    virtualizacion::iniciar_cpu();

    // Las demás CPU. Cada una mide el desfase de su TSC contra esta, que
    // atiende esas mediciones hasta que todas terminan su parte.
    let resumen = exigir("smp", cpu::smp::arrancar_secundarias(info.trampolin_fisica));
    let secundarias = resumen.en_linea.saturating_sub(1);
    while SECUNDARIAS_LISTAS.load(Ordering::Acquire) < secundarias {
        if !reloj::atender_sincronizacion_tsc() {
            registros::pausa();
        }
    }
    crate::info!(
        "smp: {} CPU en línea ({} no arrancaron, {} omitidas)",
        resumen.en_linea,
        resumen.fallidas,
        resumen.omitidas
    );

    // Aparatos: PCIe, IOMMU y reasignación de interrupciones.
    exigir("aparatos", aparatos::iniciar());

    // El resto necesita hilos (esperas, llamadas a todas las CPU) y salir de
    // la pila de arranque antes de liberar los datos del cargador: lo hace un
    // hilo del núcleo.
    exigir(
        "arranque (hilo final)",
        tareas::hilo_del_nucleo_con_pila(
            "arranque",
            arranque_final,
            info as *const InfoArranque as usize,
            tareas::PAGINAS_PILA_INICIO,
        ),
    );
    tareas::comenzar()
}

/// Última parte del arranque, en un hilo del núcleo de la CPU de arranque.
fn arranque_final(dato: usize) {
    // SEGURIDAD: `dato` es el `InfoArranque` que el cargador dejó en datos del
    // arranque; sigue mapeado y sin cambios hasta `liberar_datos_arranque`,
    // que se llama al final de esta función y después no se lee más.
    let info: &InfoArranque = unsafe { &*(dato as *const InfoArranque) };

    tolerar("seguridad", seguridad::iniciar());
    tolerar("energia", energia::iniciar());
    tolerar("memoria (recuperación de páginas)", memoria::presion::iniciar());
    // Errores de hardware: machine check en todas las CPU (llamadas remotas)
    // y AER de PCIe (pide control por `_OSC`); antes del primer programa.
    tolerar("errores de memoria y machine check", errores::iniciar());
    tolerar("errores de PCIe (AER)", aparatos::errores_pcie::iniciar());

    // Meltdown: la tabla de páginas reducida, antes del primer espacio de usuario.
    exigir("cpu (tablas separadas)", cpu::entradas_blindadas::aislar_ya());

    // El primer programa: lee el paquete de arranque, así que va antes de
    // liberar los datos del cargador.
    exigir("programas", programas::iniciar(info));

    memoria::liberar_datos_arranque();
    medicion::marcar_nucleo_listo();
    crate::info!("nuvarok: arranque terminado");
    registro::arranque_terminado();
}

/// Entrada de cada CPU secundaria, con su `DatosCpu`, sus tablas y su APIC
/// local listos (`cpu::smp`). No vuelve.
pub fn entrada_secundaria(indice: usize) -> ! {
    memoria::iniciar_cpu();
    exigir("reloj (CPU secundaria)", reloj::iniciar_cpu());
    medicion::iniciar_cpu();
    fallos::vigilante::iniciar_cpu();
    depurador::iniciar_cpu();
    exigir("tareas (CPU secundaria)", tareas::iniciar_cpu());
    virtualizacion::iniciar_cpu();
    crate::depurar!("smp: CPU {} lista para planificar", indice);
    SECUNDARIAS_LISTAS.fetch_add(1, Ordering::Release);
    tareas::comenzar()
}
