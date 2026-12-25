//! Reposo de las CPU: elección y entrada a los estados C.
//!
//! En los Intel que `reposo_intel` conoce, los estados y sus tiempos son los
//! nativos del modelo ([I-062](../../../docs/investigacion/externa/I-062.md),
//! sección 1). En los demás salen del `_CST` de cada procesador (intérprete
//! AML) y, si no lo hay, de su `_LPI`: C1 por
//! MWAIT con su pista (registro de hardware fijo, clase 2) o por HLT (clase
//! 1), y los más hondos por lectura del puerto que da `_CST`. Sin nada de eso
//! queda un solo C1 (MWAIT 0 si la CPU tiene MONITOR/MWAIT, si no HLT).
//! [I-013](../../../docs/investigacion/externa/I-013.md), sección 2.
//!
//! # Elección
//! Cada estado tiene latencia de salida (la del firmware) y residencia
//! objetivo (diez veces la latencia): si se va a dormir menos que eso, lo que
//! tarda en salir pesa más de un 10 % en lo que espera quien duerme (un
//! servicio que aguarda 0,7 ms a la USB no puede pagar 350 µs en cada vuelta).
//! El candidato es el estado más hondo cuya residencia cabe en el tiempo
//! esperado hasta el próximo temporizador, que da `tareas` exacto (no hay tic). Después se corrige con lo que pasó de verdad: cada despertar
//! suma su duración real al cubo del estado que le correspondía, en un
//! historial que decae (cada muestra pesa 1024 y todo se reduce un octavo por
//! muestra). Si más de la mitad de los despertares recientes cayó en cubos
//! más someros que el candidato (despertares antes de lo esperado:
//! «intercepciones»), se elige el cubo de la mediana de esos despertares.
//!
//! # Sin perder interrupciones
//! Se entra con las interrupciones apagadas y se vuelve con ellas
//! habilitadas:
//! - MWAIT con «interrupción despierta» (CPUID 5 ECX bit 1): MONITOR sobre la
//!   marca de reprogramar de la CPU, se revisa la marca y MWAIT con ECX = 1,
//!   que sale ante una interrupción aunque IF = 0; después `sti`, que la atiende.
//! - MWAIT sin esa extensión y HLT: `sti; mwait` o `sti; hlt`: `sti` deja
//!   pasar una instrucción antes de aceptar interrupciones.
//! - Puerto de E/S: la lectura con IF = 0, como lo pide ACPI: la salida la
//!   dan los eventos de la plataforma, no IF. Le sigue una lectura del
//!   temporizador PM para que el procesador ya esté detenido antes de seguir.
//!
//! # C3
//! En AMD de la familia 17h en adelante las cachés se comparten y C3 no pide
//! vaciarlas ni ARB_DIS; sí se mira BM_STS: si un aparato usó el bus desde la
//! última vez, se baja al estado más hondo que no sea C3. En Intel desde Core,
//! igual, pero en los estados por MWAIT solo si `_CST` lo pide (bit 1 del
//! tamaño de acceso). En otros procesadores se vacía la caché (`wbinvd`) antes
//! de C3 por puerto.
//!
//! # El temporizador que se detiene
//! Sin ARAT (CPUID 6 EAX bit 2) el temporizador del APIC se para en C2 y más
//! hondo: su plazo lo cuida el HPET (`reloj::relevo`) y, si no puede, no se
//! pasa de C1. En AMD anteriores a Zen, además, el C1E que entra solo al
//! detenerse todos los núcleos también lo para: se apaga.

use alloc::vec::Vec;
use core::arch::asm;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use super::{registros_acpi, reposo_intel};
use crate::acpi::aml;
use crate::acpi::fadt::ESPACIO_PUERTOS;
use crate::cpu::caracteristicas::{self, Caracteristicas};
use crate::cpu::percpu::{self, MAX_CPUS, PorCpu};
use crate::cpu::{msr, registros};
use crate::reloj::relevo;
use crate::sinc::Una;

/// Estados C que se guardan por CPU.
pub const MAX_ESTADOS_C: usize = 8;

/// Espacio de dirección «hardware fijo» (FFixedHW) de un registro de `_CST`.
const ESPACIO_FFH: u8 = 0x7F;
/// Clases de FFixedHW (campo de desplazamiento de bits): 1 = C1 por HLT,
/// 2 = instrucción nativa (MWAIT con la pista en la dirección).
const CLASE_FFH_HLT: u8 = 1;
const CLASE_FFH_MWAIT: u8 = 2;
/// Residencia objetivo = latencia × este factor.
const FACTOR_RESIDENCIA: u64 = 10;
/// Peso de una muestra del historial y cuánto decae (un octavo por muestra).
const PESO_MUESTRA: u32 = 1024;
const DECAIMIENTO: u32 = 3;
/// MWAIT: salir ante una interrupción aunque IF = 0.
const MWAIT_ROMPER_CON_INTERRUPCION: u32 = 1;
/// Latencia de C1 cuando no hay `_CST` (µs).
const LATENCIA_C1_SIN_CST_US: u64 = 1;
/// Lo que se declara por `_PDC` en Intel: C1 a C3 y estados P y T por
/// instrucción o MSR, en varios procesadores, coordinados por software o por
/// hardware.
const CAPACIDADES_PDC: u32 = 0x0BFF;
/// AMD K8 y 10h: con cualquiera de estos bits, el conjunto entra a C1E cuando
/// todos sus núcleos se detienen.
const INTERRUPCION_PENDIENTE: u32 = 0xC001_0055;
const C1E_AL_DETENERSE: u64 = 0b11 << 27;

/// Cómo se entra a un estado.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Entrada {
    Hlt,
    /// MWAIT con la pista (EAX).
    Mwait(u32),
    /// Leer este puerto de 8 bits entra al estado.
    Puerto(u16),
}

/// Un estado C de una CPU.
#[derive(Clone, Copy, Debug)]
pub struct EstadoC {
    /// 1 = C1, 2 = C2, 3 = C3.
    pub tipo: u8,
    pub entrada: Entrada,
    pub latencia_ns: u64,
    pub residencia_ns: u64,
    pub potencia_mw: u32,
    /// No entrar si un aparato usó el bus hace poco (BM_STS).
    mirar_bus: bool,
    /// Detiene el temporizador del APIC: lo cuida `reloj::relevo`.
    detiene_apic: bool,
}

impl EstadoC {
    const VACIO: EstadoC = EstadoC {
        tipo: 0,
        entrada: Entrada::Hlt,
        latencia_ns: 0,
        residencia_ns: 0,
        potencia_mw: 0,
        mirar_bus: false,
        detiene_apic: false,
    };
}

/// Estados de una CPU, del más somero al más hondo.
struct Tabla {
    estados: [EstadoC; MAX_ESTADOS_C],
    cantidad: usize,
    /// Vaciar la caché antes de C3 por puerto.
    vaciar_cache_c3: bool,
    /// MWAIT sale con IF = 0.
    mwait_con_if_apagado: bool,
}

/// Cuentas de una CPU. Solo las escribe su CPU; las demás las leen.
#[repr(align(64))]
struct Cuentas {
    entradas: [AtomicU64; MAX_ESTADOS_C],
    tiempo_ns: [AtomicU64; MAX_ESTADOS_C],
    intercepciones: [AtomicU64; MAX_ESTADOS_C],
    historial: [AtomicU32; MAX_ESTADOS_C],
    /// Tipo del estado en que está ahora (0 = trabajando).
    actual: AtomicU32,
}

impl Cuentas {
    const NUEVAS: Cuentas = Cuentas {
        entradas: [const { AtomicU64::new(0) }; MAX_ESTADOS_C],
        tiempo_ns: [const { AtomicU64::new(0) }; MAX_ESTADOS_C],
        intercepciones: [const { AtomicU64::new(0) }; MAX_ESTADOS_C],
        historial: [const { AtomicU32::new(0) }; MAX_ESTADOS_C],
        actual: AtomicU32::new(0),
    };
}

static TABLAS: PorCpu<Una<Tabla>> = PorCpu([const { Una::new() }; MAX_CPUS]);
static CUENTAS: PorCpu<Cuentas> = PorCpu([const { Cuentas::NUEVAS }; MAX_CPUS]);

/// Lo que se publica de un estado para las mediciones.
#[derive(Clone, Copy, Debug, Default)]
pub struct EstadisticaEstadoC {
    /// 1 = C1, 2 = C2, 3 = C3.
    pub tipo: u8,
    pub latencia_ns: u64,
    /// Veces que se entró.
    pub entradas: u64,
    /// Tiempo total dentro, medido con el TSC.
    pub tiempo_ns: u64,
    /// Veces que se despertó antes de la residencia del estado.
    pub intercepciones: u64,
}

/// Convierte un elemento de `_CST` en un estado utilizable.
fn convertir(e: &aml::EstadoC, c: &Caracteristicas, uid: u32) -> Option<EstadoC> {
    let entrada = match e.registro.espacio {
        ESPACIO_FFH => match e.registro.desplazamiento_bits {
            CLASE_FFH_MWAIT if c.mwait => Entrada::Mwait(e.registro.direccion as u32),
            CLASE_FFH_MWAIT => {
                crate::aviso!("energía: _CST del procesador {} pide MWAIT y la CPU no lo tiene; se omite C{}", uid, e.tipo);
                return None;
            }
            CLASE_FFH_HLT => Entrada::Hlt,
            clase => {
                crate::aviso!("energía: _CST del procesador {}: clase de hardware fijo {} desconocida; se omite C{}", uid, clase, e.tipo);
                return None;
            }
        },
        ESPACIO_PUERTOS => match u16::try_from(e.registro.direccion) {
            Ok(puerto) => Entrada::Puerto(puerto),
            Err(_) => {
                crate::aviso!("energía: _CST del procesador {}: puerto {:#x} fuera de rango; se omite", uid, e.registro.direccion);
                return None;
            }
        },
        espacio => {
            crate::aviso!("energía: _CST del procesador {}: espacio {} no soportado; se omite C{}", uid, espacio, e.tipo);
            return None;
        }
    };
    if !(1..=3).contains(&e.tipo) {
        crate::aviso!("energía: _CST del procesador {}: tipo C{} inválido; se omite", uid, e.tipo);
        return None;
    }
    let latencia_ns = u64::from(e.latencia_us).max(1) * 1000;
    let pide_mirar = es_zen(c) || matches!(entrada, Entrada::Puerto(_)) || e.registro.acceso & 0b10 != 0;
    Some(EstadoC {
        tipo: e.tipo,
        entrada,
        latencia_ns,
        residencia_ns: latencia_ns * FACTOR_RESIDENCIA,
        potencia_mw: e.potencia_mw,
        mirar_bus: e.tipo >= 3 && cache_coherente_en_c3(c) && pide_mirar,
        detiene_apic: e.tipo > 1 && !c.arat,
    })
}

fn es_zen(c: &Caracteristicas) -> bool {
    c.es_amd() && c.familia >= 0x17
}

/// La caché sigue atendiendo a los aparatos en C3, así que basta mirar BM_STS.
fn cache_coherente_en_c3(c: &Caracteristicas) -> bool {
    let intel = &c.fabricante == b"GenuineIntel";
    es_zen(c) || intel && (c.familia > 0xF || c.familia == 6 && c.modelo >= 0x0F)
}

/// Un estado por MWAIT cuyos tiempos se conocen.
fn por_mwait(pista: u32, latencia_us: u32, residencia_us: u32, c: &Caracteristicas) -> EstadoC {
    // La clase de la pista es el estado C del procesador menos uno; de C3 en
    // adelante todos son «C3» para ACPI.
    let tipo = ((pista >> 4) & 0xF).min(2) as u8 + 1;
    EstadoC {
        tipo,
        entrada: Entrada::Mwait(pista),
        latencia_ns: u64::from(latencia_us).max(1) * 1000,
        residencia_ns: u64::from(residencia_us) * 1000,
        detiene_apic: tipo > 1 && !c.arat,
        ..EstadoC::VACIO
    }
}

/// Estados de `_LPI` que se entran por MWAIT.
fn de_lpi(uid: u32, c: &Caracteristicas) -> impl Iterator<Item = EstadoC> {
    aml::procesador::estados_lpi(uid).into_iter().filter_map(move |e| {
        let por_instruccion = e.registro.espacio == ESPACIO_FFH && e.registro.desplazamiento_bits == CLASE_FFH_MWAIT;
        if !por_instruccion || !c.mwait {
            crate::aviso!(
                "energía: _LPI del procesador {uid}: entrada por espacio {:#x}, clase {}, no soportada; se omite",
                e.registro.espacio,
                e.registro.desplazamiento_bits
            );
            return None;
        }
        Some(por_mwait(e.registro.direccion as u32, e.latencia_us, e.residencia_us.max(e.latencia_us), c))
    })
}

/// Arma la tabla de estados de un procesador: nativa, de `_CST` o de `_LPI`.
fn construir(uid: u32, c: &Caracteristicas) -> Tabla {
    let mut tabla = Tabla {
        estados: [EstadoC::VACIO; MAX_ESTADOS_C],
        cantidad: 0,
        vaciar_cache_c3: !cache_coherente_en_c3(c),
        mwait_con_if_apagado: c.mwait_interrupcion_despierta,
    };
    let del_firmware = aml::estados_c(uid);
    let mut nativos = [(0u8, 0u32, 0u32); reposo_intel::MAX_NATIVOS];
    let publica = |pista: u32, solo_clase: bool| {
        let mascara = if solo_clase { 0xF0 } else { 0xFF };
        del_firmware.iter().any(|e| {
            e.registro.espacio == ESPACIO_FFH
                && e.registro.desplazamiento_bits == CLASE_FFH_MWAIT
                && e.registro.direccion as u32 & mascara == pista & mascara
        })
    };
    let cuantos = reposo_intel::estados(c, crate::tareas::topologia::paquetes(), publica, &mut nativos);
    let mut estados: Vec<EstadoC> = if cuantos != 0 {
        nativos[..cuantos].iter().map(|&(pista, l, r)| por_mwait(u32::from(pista), l, r, c)).collect()
    } else {
        del_firmware.iter().filter_map(|e| convertir(e, c, uid)).collect()
    };
    if estados.is_empty() {
        estados.extend(de_lpi(uid, c));
    }
    for estado in estados {
        if estado.detiene_apic && !relevo::disponible() {
            continue;
        }
        if tabla.cantidad == MAX_ESTADOS_C {
            crate::aviso!("energía: el procesador {} declara más de {} estados C; se ignoran los demás", uid, MAX_ESTADOS_C);
            break;
        }
        tabla.estados[tabla.cantidad] = estado;
        tabla.cantidad += 1;
    }
    // Del más somero al más hondo por residencia (y tipo, si empatan).
    tabla.estados[..tabla.cantidad].sort_unstable_by_key(|e| (e.residencia_ns, e.tipo));
    if tabla.cantidad == 0 || tabla.estados[0].tipo != 1 {
        // Sin C1 propio: se agrega el de siempre al principio.
        let latencia_ns = LATENCIA_C1_SIN_CST_US * 1000;
        let c1 = EstadoC {
            tipo: 1,
            entrada: if c.mwait { Entrada::Mwait(0) } else { Entrada::Hlt },
            latencia_ns,
            residencia_ns: latencia_ns * FACTOR_RESIDENCIA,
            ..EstadoC::VACIO
        };
        let fin = tabla.cantidad.min(MAX_ESTADOS_C - 1);
        tabla.estados.copy_within(0..fin, 1);
        tabla.estados[0] = c1;
        tabla.cantidad = fin + 1;
    }
    tabla
}

fn nombre_entrada(entrada: Entrada) -> (&'static str, u32) {
    match entrada {
        Entrada::Hlt => ("HLT", 0),
        Entrada::Mwait(pista) => ("MWAIT", pista),
        Entrada::Puerto(puerto) => ("puerto", u32::from(puerto)),
    }
}

/// Arma las tablas de cada CPU en línea. En la CPU de arranque, con el
/// intérprete AML listo (lo llama `energia::iniciar`).
pub fn iniciar() {
    let c = caracteristicas::caracteristicas();
    if !c.arat && let Err(e) = relevo::iniciar() {
        crate::aviso!("energía: el temporizador del APIC se detiene en reposo hondo y el HPET no lo releva ({e:?}); solo C1");
    }
    for datos in percpu::todas() {
        let indice = datos.indice();
        let Some(una) = TABLAS.de(indice) else { continue };
        if una.esta_iniciada() {
            continue;
        }
        if &c.fabricante == b"GenuineIntel" {
            aml::procesador::declarar_capacidades(datos.uid_acpi(), CAPACIDADES_PDC);
        }
        let tabla = construir(datos.uid_acpi(), c);
        if indice == 0 {
            for e in &tabla.estados[..tabla.cantidad] {
                let (nombre, valor) = nombre_entrada(e.entrada);
                crate::info!(
                    "energía: C{} por {} {:#x}, salida {} µs, residencia {} µs, {} mW",
                    e.tipo,
                    nombre,
                    valor,
                    e.latencia_ns / 1000,
                    e.residencia_ns / 1000,
                    e.potencia_mw
                );
            }
        }
        let _ = una.iniciar(tabla);
    }
}

/// Ajusta los registros de reposo de esta CPU: que el procesador no cambie por
/// su cuenta el estado que se le pide. Al iniciar y tras S3, con las
/// interrupciones apagadas.
pub(super) fn preparar_esta_cpu() {
    let c = caracteristicas::caracteristicas();
    reposo_intel::preparar_esta_cpu(c);
    if c.es_amd() && !c.arat && matches!(c.familia, 0x0F..=0x11)
        && let Some(actual) = msr::leer_aqui(INTERRUPCION_PENDIENTE)
        && actual & C1E_AL_DETENERSE != 0
    {
        // SEGURIDAD: solo apaga la entrada automática a C1E, que en estas
        // familias define este registro; un #GP se repara.
        if !unsafe { msr::escribir_aqui(INTERRUPCION_PENDIENTE, actual & !C1E_AL_DETENERSE) } {
            crate::aviso!("energía: no se pudo apagar C1E (MSR {INTERRUPCION_PENDIENTE:#x} = {actual:#x})");
        }
    }
}

/// Residencias que cuenta el propio procesador `cpu`, en ns: (nombre, tiempo).
/// Solo Intel; lee los MSR en esa CPU, así que espera: no se llama con candados.
pub fn residencias(cpu: usize) -> Vec<(&'static str, u64)> {
    if &caracteristicas::caracteristicas().fabricante != b"GenuineIntel" {
        return Vec::new();
    }
    reposo_intel::RESIDENCIAS
        .iter()
        .filter_map(|&(nombre, registro)| Some((nombre, crate::reloj::tsc_a_ns(msr::leer(cpu, registro).ok()?))))
        .collect()
}

/// Cantidad de estados C de la CPU `cpu` (0 si todavía no hay tabla).
pub fn cantidad_estados(cpu: usize) -> usize {
    TABLAS.de(cpu).and_then(Una::intentar_obtener).map_or(0, |t| t.cantidad)
}

/// En el reposo activo se va siempre al estado más hondo que quepa: el
/// historial es de cuando la máquina trabajaba.
static HONDO: AtomicBool = AtomicBool::new(false);

/// Entra o sale del modo del reposo activo.
pub fn fijar_hondo(activo: bool) {
    HONDO.store(activo, Ordering::Relaxed);
}

/// Índice del estado más hondo cuya residencia cabe en `ns`.
fn cubo(tabla: &Tabla, ns: u64) -> usize {
    let mut elegido = 0;
    for (i, e) in tabla.estados[..tabla.cantidad].iter().enumerate() {
        if e.residencia_ns <= ns {
            elegido = i;
        }
    }
    elegido
}

/// Elige el estado (ver la documentación del módulo).
fn elegir(tabla: &Tabla, cuentas: &Cuentas, esperado_ns: u64) -> usize {
    let candidato = cubo(tabla, esperado_ns);
    if candidato == 0 {
        return 0;
    }
    let peso = |i: usize| u64::from(cuentas.historial[i].load(Ordering::Relaxed));
    let total: u64 = (0..tabla.cantidad).map(peso).sum();
    let cortos: u64 = (0..candidato).map(peso).sum();
    if total == 0 || cortos * 2 <= total {
        return candidato;
    }
    let mut acumulado = 0u64;
    for i in 0..candidato {
        acumulado += peso(i);
        if acumulado * 2 >= cortos {
            return i;
        }
    }
    candidato
}

/// Anota un despertar: entradas, tiempo, intercepción e historial.
fn anotar(tabla: &Tabla, cuentas: &Cuentas, elegido: usize, dormido_ns: u64) {
    cuentas.entradas[elegido].fetch_add(1, Ordering::Relaxed);
    cuentas.tiempo_ns[elegido].fetch_add(dormido_ns, Ordering::Relaxed);
    let real = cubo(tabla, dormido_ns);
    if real < elegido {
        cuentas.intercepciones[elegido].fetch_add(1, Ordering::Relaxed);
    }
    for (i, h) in cuentas.historial[..tabla.cantidad].iter().enumerate() {
        let viejo = h.load(Ordering::Relaxed);
        let mut nuevo = viejo - (viejo >> DECAIMIENTO);
        if i == real {
            nuevo = nuevo.saturating_add(PESO_MUESTRA);
        }
        h.store(nuevo, Ordering::Relaxed);
    }
}

/// MONITOR sobre `direccion`.
fn monitor(direccion: u64) {
    // SEGURIDAD: MONITOR solo arma la vigilancia de la línea de `direccion`,
    // que es memoria del núcleo mapeada; ECX y EDX en 0 (sin extensiones ni pistas).
    unsafe {
        asm!("monitor", in("rax") direccion, in("ecx") 0u32, in("edx") 0u32, options(nostack, preserves_flags));
    }
}

/// Entra al estado. Devuelve `true` si las interrupciones ya quedaron habilitadas.
fn entrar(tabla: &Tabla, estado: &EstadoC) -> bool {
    match estado.entrada {
        Entrada::Hlt => {
            // SEGURIDAD: es el hilo inactivo, sin candados tomados; `sti; hlt`
            // no pierde la interrupción que llegue entre las dos.
            unsafe { registros::habilitar_y_detener() };
            true
        }
        Entrada::Mwait(pista) => {
            let marca = percpu::actual().reprogramar_pendiente();
            monitor(core::ptr::from_ref(marca) as u64);
            if marca.load(Ordering::Acquire) {
                return false;
            }
            if tabla.mwait_con_if_apagado {
                // SEGURIDAD: MWAIT con ECX = 1 sale ante cualquier
                // interrupción aunque IF = 0 (CPUID 5 ECX bit 1 lo anuncia); la
                // pista es la de `_CST`.
                unsafe {
                    asm!("mwait", in("eax") pista, in("ecx") MWAIT_ROMPER_CON_INTERRUPCION, options(nostack, preserves_flags));
                }
                false
            } else {
                // SEGURIDAD: hilo inactivo sin candados; `sti` deja pasar
                // MWAIT antes de aceptar interrupciones, así que ninguna se pierde.
                unsafe { asm!("sti", "mwait", in("eax") pista, in("ecx") 0u32, options(nostack)) };
                true
            }
        }
        Entrada::Puerto(puerto) => {
            if estado.tipo >= 3 && tabla.vaciar_cache_c3 {
                registros::wbinvd();
            }
            // SEGURIDAD: leer el puerto P_LVLx que da `_CST` es la forma que
            // ACPI define para entrar al estado; no tiene otro efecto.
            let _ = unsafe { registros::entrada_puerto_8(puerto) };
            registros_acpi::leer_temporizador_pm();
            false
        }
    }
}

/// Duerme esta CPU hasta la próxima interrupción, en el estado C que conviene
/// para dormir `esperado_ns`. La llama el hilo inactivo de cada CPU con las
/// interrupciones apagadas; vuelve con ellas habilitadas.
pub fn reposo(esperado_ns: u64) {
    let cpu = percpu::indice();
    let Some(tabla) = TABLAS.de(cpu).and_then(Una::intentar_obtener) else {
        // Antes de `energia::iniciar`: C1 por HLT.
        // SEGURIDAD: hilo inactivo, sin candados; `sti; hlt` no pierde interrupciones.
        unsafe { registros::habilitar_y_detener() };
        return;
    };
    let cuentas = &CUENTAS.0[cpu];
    let mut elegido =
        if HONDO.load(Ordering::Relaxed) { cubo(tabla, esperado_ns) } else { elegir(tabla, cuentas, esperado_ns) };
    if tabla.estados[elegido].mirar_bus && registros_acpi::actividad_bus_maestro() {
        while elegido > 0 && tabla.estados[elegido].tipo >= 3 {
            elegido -= 1;
        }
    }
    let estado = &tabla.estados[elegido];
    cuentas.actual.store(u32::from(estado.tipo), Ordering::Relaxed);
    crate::medicion::traza::registrar(crate::medicion::traza::categoria::ENERGIA, crate::medicion::traza::tipo::CAMBIO_DE_ESTADO, u64::from(estado.tipo), 0);
    if estado.detiene_apic {
        relevo::entrar();
    }
    let inicio = registros::leer_tsc();
    let habilitadas = entrar(tabla, estado);
    if estado.detiene_apic {
        registros::sin_interrupciones(relevo::salir);
    }
    let fin = registros::leer_tsc();
    cuentas.actual.store(0, Ordering::Relaxed);
    anotar(tabla, cuentas, elegido, crate::reloj::tsc_a_ns(fin.wrapping_sub(inicio)));
    if !habilitadas {
        // SEGURIDAD: el hilo inactivo no tiene candados tomados; el contrato
        // de `reposo` es volver con las interrupciones habilitadas.
        unsafe { registros::habilitar_interrupciones() };
    }
}

/// Estadísticas de los estados C de la CPU `cpu`: los estados, cuántos hay y
/// en cuál está ahora (0 = trabajando).
pub fn estadisticas(cpu: usize) -> Option<([EstadisticaEstadoC; MAX_ESTADOS_C], usize, u8)> {
    let tabla = TABLAS.de(cpu)?.intentar_obtener()?;
    let cuentas = CUENTAS.de(cpu)?;
    let mut salida = [EstadisticaEstadoC::default(); MAX_ESTADOS_C];
    for (i, e) in tabla.estados[..tabla.cantidad].iter().enumerate() {
        salida[i] = EstadisticaEstadoC {
            tipo: e.tipo,
            latencia_ns: e.latencia_ns,
            entradas: cuentas.entradas[i].load(Ordering::Relaxed),
            tiempo_ns: cuentas.tiempo_ns[i].load(Ordering::Relaxed),
            intercepciones: cuentas.intercepciones[i].load(Ordering::Relaxed),
        };
    }
    Some((salida, tabla.cantidad, cuentas.actual.load(Ordering::Relaxed) as u8))
}
