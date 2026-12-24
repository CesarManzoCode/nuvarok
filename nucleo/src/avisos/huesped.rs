//! Modo huésped: un hilo corre código de usuario con otra vista de memoria.
//!
//! Zona protegida: aquí se cambia la raíz de tablas de páginas, el estado
//! vectorial, las bases de FS y GS y los registros de depuración de un hilo;
//! un error deja al huésped ver la memoria del anfitrión o al anfitrión
//! correr con el estado del huésped.
//!
//! Es el modo restringido de Zircon llevado a dos raíces (I-011, sección 5):
//! el espacio de un proceso con huésped tiene una raíz unificada (anfitrión +
//! zona huésped) y una raíz huésped (solo la zona huésped). `HuespedEntrar`
//! guarda el marco del anfitrión, carga los registros del huésped y activa la
//! raíz huésped; cualquier `syscall`, excepción no resuelta, aviso o
//! expulsión sale al anfitrión con `rax = SalidaHuesped` y el estado del
//! huésped escrito en su `EstadoHuesped`.
//!
//! Reglas de esta pieza:
//! - Al salir se activa la raíz unificada ANTES de escribir el estado del
//!   huésped en memoria del anfitrión (con la raíz huésped esa memoria no existe).
//! - Los registros de depuración del huésped solo están cargados mientras
//!   corre su código: se limpian al salir antes de tocar memoria de usuario, y
//!   `tareas` llama a `al_sacar_de_cpu` / `al_poner_en_cpu` al cambiar de hilo.
//! - Sin `HUESPED_VECTORIAL_PROPIO`, anfitrión y huésped comparten el estado
//!   vectorial; con ella, cada uno tiene el suyo y se cambian aquí.
//! - El tiempo del huésped se cuenta aparte: `tareas` mira `en_huesped()` en
//!   cada transición a modo usuario.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::arch::asm;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering, fence};

use comun::arranque::disposicion::USUARIO_FIN;
use comun::llamadas::{
    Error, EstadoHuesped, HUESPED_DEPURACION, HUESPED_VECTORIAL_PROPIO, RegistrosDepuracion, SalidaHuesped,
    estado_hilo,
};

use super::{Excepcion, bases_actuales, cambiar_bases, validar_bases};
use crate::cpu::MarcoInterrupcion;
use crate::cpu::caracteristicas::caracteristicas;
use crate::cpu::fpu::{self, AreaVectorial};
use crate::cpu::registros::sin_interrupciones;
use crate::llamadas::usuario::{self, Plano};
use crate::llamadas::{Resultado, Salida};
use crate::sinc::Candado;
use crate::tareas::{self, Hilo};

/// Bits de DR7 que un huésped puede pedir: habilitaciones locales y globales
/// (0..=7) y tipo y largo de cada punto (16..=31).
const DR7_PERMITIDOS: u64 = 0xFFFF_00FF;
/// Bit 10 de DR7: reservado, siempre 1.
const DR7_RESERVADO: u64 = 1 << 10;
/// Valor de DR6 sin ningún evento.
const DR6_LIMPIO: u64 = 0xFFFF_0FF0;

/// `EstadoHuesped` como valor que se copia de y a usuario.
#[repr(transparent)]
#[derive(Clone, Copy)]
struct EstadoPlano(EstadoHuesped);

// SEGURIDAD: `EstadoHuesped` es `repr(C)` formado solo por enteros
// (`RegistrosGenerales`, `RegistrosDepuracion`, u32 y u64), sin relleno
// implícito (160 + 4 + 4 + 8 + 8 + 48 + 8 + 8 = 248 bytes).
unsafe impl Plano for EstadoPlano {}

const _: () = assert!(core::mem::size_of::<EstadoHuesped>() == 248);

/// Lo que se guarda del anfitrión al entrar.
struct Guardado {
    anfitrion: MarcoInterrupcion,
    fs_anfitrion: u64,
    gs_anfitrion: u64,
    /// Dirección del `EstadoHuesped` en memoria del anfitrión.
    direccion_estado: u64,
    opciones: u32,
    area_vectorial: u64,
    tamano_area_vectorial: u64,
    /// Registros de depuración pedidos (con `HUESPED_DEPURACION`).
    depuracion: RegistrosDepuracion,
    /// PKRU del anfitrión (0 sin PKU o con el estado vectorial propio, que ya lo lleva).
    pkru_anfitrion: u32,
}

/// Estados vectoriales separados (con `HUESPED_VECTORIAL_PROPIO`).
struct AreasHuesped {
    anfitrion: AreaVectorial,
    huesped: AreaVectorial,
    /// Copia del estado del huésped para escribirla en usuario sin candado.
    bufer: Vec<u8>,
}

/// Estado de modo huésped de un hilo. Lo guarda `tareas::Hilo` y lo expone con `huesped()`.
pub struct EstadoHuespedHilo {
    en_huesped: AtomicBool,
    guardado: Candado<Option<Guardado>>,
    /// Registros de depuración cargados mientras corre el huésped.
    depuracion: Candado<Option<RegistrosDepuracion>>,
    areas: Candado<Option<AreasHuesped>>,
    /// PKRU del huésped mientras corre el anfitrión. El huésped lo cambia con
    /// `wrpkru`, sin permiso de nadie: si siguiera puesto al salir, negaría al
    /// anfitrión su propia memoria (E-249).
    pkru: AtomicU32,
}

impl EstadoHuespedHilo {
    pub const fn nuevo() -> EstadoHuespedHilo {
        EstadoHuespedHilo {
            en_huesped: AtomicBool::new(false),
            guardado: Candado::new(None),
            depuracion: Candado::new(None),
            areas: Candado::new(None),
            pkru: AtomicU32::new(0),
        }
    }

    /// El hilo está corriendo (o va a correr) código huésped.
    #[inline]
    pub fn en_huesped(&self) -> bool {
        self.en_huesped.load(Ordering::Acquire)
    }

    /// Lo llama `tareas` al sacar el hilo de la CPU (con interrupciones
    /// apagadas): descarga los registros de depuración del huésped.
    pub fn al_sacar_de_cpu(&self) {
        if self.en_huesped() && self.depuracion.lock().is_some() {
            limpiar_depuracion();
        }
    }

    /// Lo llama `tareas` al poner el hilo en la CPU (con interrupciones
    /// apagadas): vuelve a cargar los registros de depuración del huésped.
    pub fn al_poner_en_cpu(&self) {
        if self.en_huesped()
            && let Some(registros) = *self.depuracion.lock()
        {
            cargar_depuracion(&registros);
        }
    }
}

impl Default for EstadoHuespedHilo {
    fn default() -> EstadoHuespedHilo {
        EstadoHuespedHilo::nuevo()
    }
}

/// Carga DR0..DR3, DR6 y DR7. Los registros de depuración son del núcleo
/// (sus puntos de parada) y el huésped los toma prestados mientras corre.
fn cargar_depuracion(registros: &RegistrosDepuracion) {
    crate::depurador::prestar_registros();
    // SEGURIDAD: escribir registros de depuración en anillo 0 no toca
    // memoria. DR7 se apaga primero para no armar un punto a medias, y los
    // valores se validaron en `validar_depuracion` (direcciones de usuario
    // alineadas, sin puntos de E/S, sin bits reservados).
    unsafe {
        asm!("mov dr7, {}", in(reg) DR7_RESERVADO, options(nomem, nostack, preserves_flags));
        asm!("mov dr0, {}", in(reg) registros.dr0, options(nomem, nostack, preserves_flags));
        asm!("mov dr1, {}", in(reg) registros.dr1, options(nomem, nostack, preserves_flags));
        asm!("mov dr2, {}", in(reg) registros.dr2, options(nomem, nostack, preserves_flags));
        asm!("mov dr3, {}", in(reg) registros.dr3, options(nomem, nostack, preserves_flags));
        asm!("mov dr6, {}", in(reg) DR6_LIMPIO, options(nomem, nostack, preserves_flags));
        asm!("mov dr7, {}", in(reg) registros.dr7, options(nomem, nostack, preserves_flags));
    }
}

/// Apaga todos los puntos de depuración del huésped, limpia DR6 y devuelve los
/// registros al núcleo.
fn limpiar_depuracion() {
    // SEGURIDAD: escribir DR7 con solo el bit reservado apaga todos los
    // puntos; DR6 vuelve a su valor sin eventos. No toca memoria.
    unsafe {
        asm!("mov dr7, {}", in(reg) DR7_RESERVADO, options(nomem, nostack, preserves_flags));
        asm!("mov dr6, {}", in(reg) DR6_LIMPIO, options(nomem, nostack, preserves_flags));
    }
    // Vuelven a cargarse los puntos de parada del núcleo, si hay.
    crate::depurador::devolver_registros();
}

fn leer_dr6() -> u64 {
    let valor: u64;
    // SEGURIDAD: leer DR6 en anillo 0 no tiene efectos.
    unsafe { asm!("mov {}, dr6", out(reg) valor, options(nomem, nostack, preserves_flags)) };
    valor
}

/// Valida los registros de depuración que pide un huésped.
fn validar_depuracion(pedidos: &RegistrosDepuracion) -> Result<RegistrosDepuracion, Error> {
    let dr7 = pedidos.dr7 & !DR7_RESERVADO;
    if dr7 & !DR7_PERMITIDOS != 0 {
        return Err(Error::ArgumentoInvalido);
    }
    let mut direcciones = [pedidos.dr0, pedidos.dr1, pedidos.dr2, pedidos.dr3];
    for (i, direccion) in direcciones.iter_mut().enumerate() {
        let habilitado = (dr7 >> (2 * i)) & 0b11 != 0;
        let tipo = (dr7 >> (16 + 4 * i)) & 0b11;
        let largo = (dr7 >> (18 + 4 * i)) & 0b11;
        if !habilitado {
            *direccion = 0;
            continue;
        }
        // Tipo 0b10 son puertos de E/S: no se permiten.
        if tipo == 0b10 || (tipo == 0b00 && largo != 0b00) {
            return Err(Error::ArgumentoInvalido);
        }
        let tamano: u64 = match largo {
            0b00 => 1,
            0b01 => 2,
            0b11 => 4,
            _ => 8,
        };
        if *direccion >= USUARIO_FIN || *direccion % tamano != 0 {
            return Err(Error::ArgumentoInvalido);
        }
    }
    Ok(RegistrosDepuracion {
        dr0: direcciones[0],
        dr1: direcciones[1],
        dr2: direcciones[2],
        dr3: direcciones[3],
        dr6: 0,
        dr7: dr7 | DR7_RESERVADO,
    })
}

/// `HuespedEntrar`: entra al modo huésped con el estado de `direccion`.
/// Si hay una expulsión o un aviso no enmascarado pendientes, vuelve al
/// instante con ese motivo sin correr el huésped.
pub fn entrar(marco: &mut MarcoInterrupcion, direccion: u64, opciones: u32) -> Resultado {
    let hilo = tareas::hilo_actual();
    let estado_hilo_huesped = hilo.huesped();
    if estado_hilo_huesped.en_huesped() {
        return Err(Error::EstadoIncorrecto);
    }
    if opciones & !(HUESPED_VECTORIAL_PROPIO | HUESPED_DEPURACION) != 0 {
        return Err(Error::ArgumentoInvalido);
    }
    let proceso = hilo.proceso();
    let espacio = proceso.espacio();
    if !espacio.tiene_huesped() {
        return Err(Error::EstadoIncorrecto);
    }
    let EstadoPlano(estado) = usuario::leer::<EstadoPlano>(direccion)?;

    let avisos = hilo.avisos();
    if avisos.consumir_expulsion() {
        return Ok(Salida::uno(SalidaHuesped::Expulsado as u64));
    }
    if avisos.hay_pendiente_no_enmascarado() {
        return Ok(Salida::uno(SalidaHuesped::Aviso as u64));
    }

    let registros = estado.registros;
    validar_bases(registros.fs_base, registros.gs_base)?;
    let depuracion = if opciones & HUESPED_DEPURACION != 0 {
        Some(validar_depuracion(&estado.depuracion)?)
    } else {
        None
    };
    let vectorial = opciones & HUESPED_VECTORIAL_PROPIO != 0;
    if vectorial {
        let tamano = fpu::tamano_area();
        if estado.area_vectorial % fpu::ALINEACION_AREA as u64 != 0 || estado.tamano_area_vectorial < tamano as u64 {
            return Err(Error::ArgumentoInvalido);
        }
        let bytes = usuario::leer_bytes(estado.area_vectorial, tamano)?;
        preparar_areas(estado_hilo_huesped, tamano)?;
        let mut areas = estado_hilo_huesped.areas.lock();
        match areas.as_mut() {
            Some(areas) => areas.huesped.cargar(&bytes)?,
            None => panic!("huesped: áreas vectoriales recién preparadas no están"),
        }
    }

    let (fs_anfitrion, gs_anfitrion) = bases_actuales();

    let guardado = Guardado {
        anfitrion: *marco,
        fs_anfitrion,
        gs_anfitrion,
        direccion_estado: direccion,
        opciones,
        area_vectorial: estado.area_vectorial,
        tamano_area_vectorial: estado.tamano_area_vectorial,
        depuracion: estado.depuracion,
        pkru_anfitrion: if vectorial { 0 } else { leer_pkru() },
    };
    sin_interrupciones(|| {
        if vectorial {
            let mut areas = estado_hilo_huesped.areas.lock();
            if let Some(areas) = areas.as_mut() {
                areas.anfitrion.guardar();
                areas.huesped.restaurar();
            }
        }
        *estado_hilo_huesped.guardado.lock() = Some(guardado);
        *estado_hilo_huesped.depuracion.lock() = depuracion;
        if let Some(registros_depuracion) = &depuracion {
            cargar_depuracion(registros_depuracion);
        }
        marco.desde_registros(&registros);
        // El huésped corre sin pila sombra de usuario: su código no promete
        // respetarla. La del anfitrión se aparta y vuelve al salir (I-022).
        hilo.cet().entrar_huesped();
        estado_hilo_huesped.en_huesped.store(true, Ordering::Release);
        // Pareja de `EstadoAvisos::pedir_expulsion`: `al_volver_a_usuario`
        // mira la expulsión después de esta barrera.
        fence(Ordering::SeqCst);
        espacio.activar_en_esta_cpu(true);
        if !vectorial {
            escribir_pkru(estado_hilo_huesped.pkru.load(Ordering::Relaxed));
        }
        // Validadas arriba con `validar_bases`: no pueden fallar.
        if cambiar_bases((fs_anfitrion, gs_anfitrion), (registros.fs_base, registros.gs_base)).is_err() {
            panic!("huesped: bases de FS y GS del huésped validadas y rechazadas");
        }
    });
    Ok(Salida::MarcoCambiado)
}

/// PKRU de esta CPU (0 = todo permitido, también si no hay PKU).
fn leer_pkru() -> u32 {
    if !caracteristicas().pku {
        return 0;
    }
    let valor: u32;
    // SEGURIDAD: con PKU, `cpu` puso CR4.PKE en todas las CPU; ECX = 0 como
    // exige la instrucción, que solo escribe EAX y EDX.
    unsafe { asm!("rdpkru", in("ecx") 0, out("eax") valor, out("edx") _, options(nomem, nostack, preserves_flags)) };
    valor
}

/// Pone PKRU en esta CPU; sin PKU no hace nada.
fn escribir_pkru(valor: u32) {
    if caracteristicas().pku {
        // SEGURIDAD: CR4.PKE puesto (ver `leer_pkru`) y ECX = EDX = 0. Solo
        // quita o da acceso a páginas de usuario, que el núcleo toca siempre
        // con recuperación.
        unsafe { asm!("wrpkru", in("ecx") 0, in("edx") 0, in("eax") valor, options(nostack, preserves_flags)) };
    }
}

/// Reserva las áreas vectoriales del hilo la primera vez.
fn preparar_areas(estado: &EstadoHuespedHilo, tamano: usize) -> Result<(), Error> {
    if estado.areas.lock().is_some() {
        return Ok(());
    }
    let anfitrion = AreaVectorial::nueva()?;
    let huesped = AreaVectorial::nueva()?;
    let mut bufer = Vec::new();
    bufer.try_reserve_exact(tamano).map_err(|_| Error::SinMemoria)?;
    bufer.resize(tamano, 0);
    let mut areas = estado.areas.lock();
    if areas.is_none() {
        *areas = Some(AreasHuesped { anfitrion, huesped, bufer });
    }
    Ok(())
}

/// Sale del modo huésped por `motivo` (llamada, aviso o expulsión). El
/// marco pasa a ser el del anfitrión con `rax = motivo`.
pub fn salir(marco: &mut MarcoInterrupcion, motivo: SalidaHuesped) {
    salir_interno(marco, motivo, None);
}

/// Sale del modo huésped por una excepción que el núcleo no resolvió.
pub fn salir_por_excepcion(marco: &mut MarcoInterrupcion, excepcion: &Excepcion) {
    salir_interno(marco, SalidaHuesped::Excepcion, Some(excepcion));
}

fn salir_interno(marco: &mut MarcoInterrupcion, motivo: SalidaHuesped, excepcion: Option<&Excepcion>) {
    let hilo = tareas::hilo_actual();
    let estado_hilo_huesped = hilo.huesped();
    let espacio = hilo.proceso().espacio();
    let (fs_huesped, gs_huesped) = bases_actuales();
    let mut estado = EstadoHuesped {
        registros: marco.a_registros(fs_huesped, gs_huesped),
        ..EstadoHuesped::default()
    };
    if let Some(excepcion) = excepcion {
        estado.vector = u32::from(excepcion.vector);
        estado.motivo_fallo = excepcion.motivo_fallo;
        estado.codigo_error = excepcion.codigo;
        estado.direccion_fallo = excepcion.direccion;
    }

    let mut bufer_vectorial: Option<Vec<u8>> = None;
    let guardado = sin_interrupciones(|| {
        let guardado = match estado_hilo_huesped.guardado.lock().take() {
            Some(guardado) => guardado,
            None => panic!("huesped: salida del modo huésped sin entrada guardada"),
        };
        if estado_hilo_huesped.depuracion.lock().take().is_some() {
            estado.depuracion = guardado.depuracion;
            estado.depuracion.dr6 = leer_dr6();
            limpiar_depuracion();
        }
        if guardado.opciones & HUESPED_VECTORIAL_PROPIO != 0 {
            let mut areas = estado_hilo_huesped.areas.lock();
            match areas.as_mut() {
                Some(areas) => {
                    areas.huesped.guardar();
                    areas.anfitrion.restaurar();
                    let mut bufer = core::mem::take(&mut areas.bufer);
                    let bytes = areas.huesped.bytes();
                    bufer[..bytes.len()].copy_from_slice(bytes);
                    bufer_vectorial = Some(bufer);
                }
                None => panic!("huesped: huésped con estado vectorial propio sin áreas"),
            }
        }
        if guardado.opciones & HUESPED_VECTORIAL_PROPIO == 0 {
            // Antes de tocar memoria de usuario: PKRU también rige al núcleo.
            estado_hilo_huesped.pkru.store(leer_pkru(), Ordering::Relaxed);
            escribir_pkru(guardado.pkru_anfitrion);
        }
        estado_hilo_huesped.en_huesped.store(false, Ordering::Release);
        hilo.cet().salir_huesped();
        // La raíz unificada va antes de cualquier escritura en el anfitrión.
        espacio.activar_en_esta_cpu(false);
        // Las bases del anfitrión eran las de la CPU al entrar: ya válidas.
        if cambiar_bases((fs_huesped, gs_huesped), (guardado.fs_anfitrion, guardado.gs_anfitrion)).is_err() {
            panic!("huesped: bases de FS y GS del anfitrión guardadas inválidas");
        }
        guardado
    });

    estado.area_vectorial = guardado.area_vectorial;
    estado.tamano_area_vectorial = guardado.tamano_area_vectorial;
    *marco = guardado.anfitrion;
    marco.rax = motivo as u64;

    let mut escrito = usuario::escribir(guardado.direccion_estado, &EstadoPlano(estado));
    if let Some(bufer) = bufer_vectorial {
        if escrito.is_ok() {
            escrito = usuario::escribir_bytes(guardado.area_vectorial, &bufer);
        }
        if let Some(areas) = estado_hilo_huesped.areas.lock().as_mut() {
            areas.bufer = bufer;
        }
    }
    if let Err(error) = escrito {
        marco.rax = (-(error as i64)) as u64;
    }
}

/// `HuespedExpulsar`: obliga a `hilo` (de cualquier proceso) a salir del modo
/// huésped, también si duerme en un fallo de página del huésped. Si no está
/// en modo huésped, la expulsión queda pendiente para su próxima entrada y no
/// lo despierta de lo que espere.
pub fn expulsar(hilo: &Arc<Hilo>) -> Result<(), Error> {
    if hilo.estado() == estado_hilo::TERMINADO {
        return Err(Error::EstadoIncorrecto);
    }
    hilo.avisos().pedir_expulsion();
    if hilo.huesped().en_huesped() {
        super::revisar(hilo);
    }
    Ok(())
}
