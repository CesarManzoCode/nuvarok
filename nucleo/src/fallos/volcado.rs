//! Volcado de memoria de un fallo del núcleo (formato en `comun::volcado`).
//!
//! Cuando el núcleo cae a la pantalla de fallos, el bloque «volcado» guarda
//! en la región persistente (desde el MiB 1 de la región que reserva el
//! cargador; el primer MiB es del registro) el estado de todas las CPU, sus
//! pilas, las páginas involucradas en el fallo y la caminata de sus tablas,
//! las últimas líneas del registro, la lista de hilos, los últimos eventos de
//! seguridad y la memoria de datos del núcleo que quepa. La cabecera se
//! escribe al final y se vacía la caché (`wbinvd`): un volcado cortado no valida.
//!
//! En el arranque siguiente `iniciar` lo valida; `programas` se lo entrega a
//! `inicio` como memoria de solo lectura con el papel `VOLCADO_PREVIO` y lo
//! invalida (`entregado`), para no entregarlo dos veces.
//!
//! Todo lo que corre en el fallo es sin memoria dinámica y sin esperar
//! candados (las demás CPU están detenidas): copias con `region::leer_nucleo`
//! y la lista de hilos con `try_lock`.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::arch::asm;
use core::fmt::{self, Write};
use core::sync::atomic::{AtomicU64, Ordering};

use comun::medicion::caja;
use comun::arranque::InfoArranque;
use comun::llamadas::{Error, EventoSeguridad};
use comun::volcado::{
    self as formato, CadenaTablas, Cabecera, CpuVolcado, Escritor, HiloVolcado, Volcado, causa, origen_cpu, reg, seccion,
};

use super::{Contexto, Datos, INSTANTANEAS, Origen, Tipo, region};
use crate::cpu::percpu;
use crate::cpu::registros::{self, msr};
use crate::memoria::{DirFisica, ObjetoMemoria, PAGINA};

/// Bytes de pila que se guardan por CPU, desde su rsp hacia arriba.
const PILA_POR_CPU: usize = 16 * 1024;
/// Líneas del registro que se guardan.
const LINEAS_REGISTRO: usize = 400;
/// Bytes como mucho para el texto del registro.
const BYTES_REGISTRO: usize = 128 * 1024;
/// Eventos de seguridad que se guardan (los más nuevos).
const EVENTOS: usize = 256;
/// Tamaño del volcado de prueba (`SeguridadProbar`).
const TAMANO_PRUEBA: usize = 512 * 1024;

/// Dirección física y tamaño de la región del volcado (0 = no hay).
static REGION: AtomicU64 = AtomicU64::new(0);
static TAMANO: AtomicU64 = AtomicU64::new(0);
/// Tamaño del volcado del arranque anterior todavía sin entregar (0 = no hay).
static PREVIO: AtomicU64 = AtomicU64::new(0);
/// Tamaño del volcado previo que se entregó a `inicio`.
static ENTREGADO: AtomicU64 = AtomicU64::new(0);

/// Dónde va, al final de la región persistente, la caja de `medicion::traza`; `None` si
/// la región no alcanza para las tres cosas.
pub fn fin_de_region(info: &InfoArranque) -> Option<u64> {
    let total = info.registro_previo_tamano;
    let cabe = info.registro_previo != 0 && total >= formato::DESPLAZAMIENTO_EN_REGION + 4 * caja::BYTES as u64;
    cabe.then(|| info.registro_previo + total - caja::BYTES as u64)
}

/// Ubica la región del volcado en la región persistente y valida el volcado
/// del arranque anterior, si lo hay. La llama `fallos::iniciar`.
pub(super) fn iniciar(info: &InfoArranque) {
    let total = info.registro_previo_tamano;
    if info.registro_previo == 0 || total <= formato::DESPLAZAMIENTO_EN_REGION + formato::INICIO_DATOS as u64 + PAGINA {
        crate::aviso!(
            "fallos: la región persistente no tiene lugar para el volcado de fallos ({} bytes): un fallo del núcleo no dejará volcado",
            total
        );
        return;
    }
    let fisica = info.registro_previo + formato::DESPLAZAMIENTO_EN_REGION;
    let tamano = total - formato::DESPLAZAMIENTO_EN_REGION - if fin_de_region(info).is_some() { caja::BYTES as u64 } else { 0 };
    REGION.store(fisica, Ordering::Relaxed);
    TAMANO.store(tamano, Ordering::Release);
    let Some(bytes) = region_bytes() else { return };
    match Volcado::analizar(bytes) {
        Ok(v) => {
            let c = v.cabecera();
            PREVIO.store(c.tamano, Ordering::Release);
            crate::aviso!(
                "fallos: el arranque anterior terminó en un fallo del núcleo: volcado de {} bytes ({} secciones), causa {}, CPU {}, rip {:#x}; se entrega a inicio",
                c.tamano,
                c.cantidad_secciones,
                causa::nombre(c.causa),
                c.cpu_duena,
                c.rip
            );
        }
        Err(formato::Invalido::SinFirma) => {
            crate::info!("fallos: región del volcado de fallos de {} KiB en {:#x}; sin volcado del arranque anterior", tamano / 1024, fisica);
        }
        Err(motivo) => {
            crate::aviso!("fallos: hay un volcado del arranque anterior pero no valida ({:?}): no se entrega", motivo);
            invalidar();
        }
    }
}

/// Bytes de la región del volcado en el mapa directo.
fn region_bytes() -> Option<&'static mut [u8]> {
    let tamano = TAMANO.load(Ordering::Acquire) as usize;
    let fisica = REGION.load(Ordering::Relaxed);
    if tamano == 0 {
        return None;
    }
    let virt = crate::memoria::fisica_a_virtual(DirFisica(fisica));
    // SEGURIDAD: la región la reservó el cargador como registro persistente
    // (no la usa la memoria física general), está en el mapa directo y solo
    // la tocan este archivo (un fallo a la vez, o en el arranque antes de
    // cualquier fallo) y `previo` (solo lectura hasta `entregado`).
    Some(unsafe { core::slice::from_raw_parts_mut(virt, tamano) })
}

/// Borra la firma del volcado de la región.
fn invalidar() {
    if let Some(bytes) = region_bytes() {
        bytes[..8].fill(0);
        vaciar_cache();
    }
}

/// El volcado del arranque anterior (válido), si queda sin entregar.
pub fn previo() -> Option<&'static [u8]> {
    let tamano = PREVIO.load(Ordering::Acquire) as usize;
    if tamano == 0 {
        return None;
    }
    region_bytes().map(|b| &b[..tamano.min(b.len())])
}

/// El volcado previo ya se copió para `inicio`: se invalida en la región.
pub fn entregado() {
    let tamano = PREVIO.swap(0, Ordering::AcqRel);
    if tamano != 0 {
        ENTREGADO.store(tamano, Ordering::Release);
        invalidar();
    }
}

/// Capacidad de la región del volcado (0 si no hay).
pub fn capacidad() -> u64 {
    TAMANO.load(Ordering::Acquire)
}

/// Tamaño del volcado del arranque anterior (entregado o por entregar; 0 si no hubo).
pub fn tamano_previo() -> u64 {
    PREVIO.load(Ordering::Acquire).max(ENTREGADO.load(Ordering::Acquire))
}

fn vaciar_cache() {
    // SEGURIDAD: `wbinvd` escribe a memoria y vacía toda la caché; no toca
    // registros ni la pila. Así la región sobrevive a un reinicio en caliente.
    unsafe { asm!("wbinvd", options(nostack, preserves_flags)) };
}

// --- Escritura en el fallo -------------------------------------------------------------------

/// Guarda el volcado del fallo `d` en la región. Devuelve los bytes escritos,
/// o `None` si no hay región. Solo la CPU dueña del fallo, con las demás detenidas.
pub(super) fn guardar_en_fallo(d: &Datos, texto_causa: &str) -> Option<usize> {
    let bytes = region_bytes()?;
    // El volcado previo que no se entregó se pierde: el fallo nuevo manda.
    PREVIO.store(0, Ordering::Release);
    let mut e = Escritor::nuevo(bytes)?;
    let c = &d.contexto;
    agregar_texto(&mut e, seccion::CAUSA, texto_causa.as_bytes());

    // La CPU dueña: marco, pila, páginas y tablas.
    let duena = cpu_de_contexto(c);
    e.agregar_valor(seccion::CPU, c.cpu as u32, 0, &duena);
    agregar_pila(&mut e, c.cpu as u32, c.marco.rsp);
    for (i, direccion) in [c.cr2, c.marco.rip, c.marco.rsp].into_iter().enumerate() {
        agregar_pagina(&mut e, i as u32, direccion);
        e.agregar_valor(seccion::TABLAS, i as u32, direccion, &caminar_tablas(direccion));
    }

    agregar_registro(&mut e);
    agregar_hilos(&mut e);
    agregar_eventos(&mut e);

    // Las demás CPU detenidas.
    for cpu in 0..percpu::cantidad() {
        if cpu == c.cpu {
            continue;
        }
        let Some(i) = INSTANTANEAS.de(cpu) else { continue };
        let valida = i.valida.load(Ordering::Acquire);
        let mut v = CpuVolcado::VACIA;
        v.indice = cpu as u32;
        v.origen = origen_cpu::DETENIDA;
        v.razon = u32::from(i.razon.load(Ordering::Relaxed));
        v.valida = u32::from(valida);
        v.registros[reg::RIP] = i.rip.load(Ordering::Relaxed);
        v.registros[reg::RSP] = i.rsp.load(Ordering::Relaxed);
        v.registros[reg::RBP] = i.rbp.load(Ordering::Relaxed);
        v.registros[reg::CS] = i.cs.load(Ordering::Relaxed);
        v.registros[reg::RFLAGS] = i.rflags.load(Ordering::Relaxed);
        e.agregar_valor(seccion::CPU, cpu as u32, 0, &v);
        if valida {
            agregar_pila(&mut e, cpu as u32, v.registros[reg::RSP]);
        }
    }

    // La memoria de datos del núcleo, la que quepa.
    let (datos_inicio, datos_fin) = region::datos_nucleo();
    let mut direccion = datos_inicio;
    while direccion < datos_fin && e.libre() > 64 {
        let largo = ((datos_fin - direccion) as usize).min(e.libre() - 32);
        let copiados = e.agregar(seccion::MEMORIA_NUCLEO, 0, direccion, largo, |destino| region::leer_nucleo(direccion, destino));
        if copiados == 0 {
            // Página sin mapear: se salta.
            direccion = (direccion & !(PAGINA - 1)) + PAGINA;
            continue;
        }
        direccion += copiados as u64;
    }

    let cabecera = Cabecera {
        instante_ns: c.instante_ns,
        tsc: c.tsc,
        cpu_duena: c.cpu as u32,
        causa: causa_de(d.tipo),
        vector: c.marco.vector as u32,
        codigo_error: c.marco.codigo_error,
        rip: c.marco.rip,
        cr2: c.cr2,
        rsp: c.marco.rsp,
        cpus: percpu::cantidad() as u32,
        ..Cabecera::default()
    };
    let tamano = e.terminar(cabecera);
    vaciar_cache();
    Some(tamano)
}

fn causa_de(tipo: Tipo) -> u32 {
    match tipo {
        Tipo::Marco => causa::EXCEPCION,
        Tipo::Panico => causa::PANICO,
        Tipo::Bloqueo { .. } => causa::BLOQUEO,
        Tipo::Vigilante { .. } => causa::VIGILANTE,
        Tipo::MachineCheck => causa::MACHINE_CHECK,
        Tipo::Proteccion => causa::PROTECCION,
    }
}

fn cpu_de_contexto(c: &Contexto) -> CpuVolcado {
    let m = &c.marco;
    let mut v = CpuVolcado::VACIA;
    v.indice = c.cpu as u32;
    v.origen = if c.origen == Origen::Excepcion { origen_cpu::MARCO } else { origen_cpu::CAPTURA };
    v.valida = 1;
    v.registros = [
        m.rax,
        m.rbx,
        m.rcx,
        m.rdx,
        m.rsi,
        m.rdi,
        m.rbp,
        m.rsp,
        m.r8,
        m.r9,
        m.r10,
        m.r11,
        m.r12,
        m.r13,
        m.r14,
        m.r15,
        m.rip,
        m.rflags,
        m.cs,
        m.ss,
        m.vector,
        m.codigo_error,
    ];
    llenar_control(&mut v, c.cr2);
    v
}

/// Registros de control de la CPU que ejecuta.
fn llenar_control(v: &mut CpuVolcado, cr2: u64) {
    v.cr0 = registros::leer_cr0();
    v.cr2 = cr2;
    v.cr3 = registros::leer_cr3();
    v.cr4 = registros::leer_cr4();
    v.efer = registros::leer_msr(msr::EFER);
    v.ssp = crate::cpu::pila_sombra::leer_ssp();
    v.gs_base = registros::leer_msr(msr::GS_BASE);
}

fn agregar_texto(e: &mut Escritor<'_>, tipo: u32, texto: &[u8]) {
    e.agregar(tipo, 0, 0, texto.len(), |d| {
        d[..texto.len()].copy_from_slice(texto);
        texto.len()
    });
}

/// La pila desde `rsp` hasta su tope (la extensión mapeada) o `PILA_POR_CPU`.
fn agregar_pila(e: &mut Escritor<'_>, cpu: u32, rsp: u64) {
    let Some((_, fin)) = region::extension_mapeada(rsp) else { return };
    let largo = ((fin - rsp) as usize).min(PILA_POR_CPU);
    e.agregar(seccion::PILA, cpu, rsp, largo, |d| region::leer_nucleo(rsp, d));
}

fn agregar_pagina(e: &mut Escritor<'_>, indice: u32, direccion: u64) {
    let pagina = direccion & !(PAGINA - 1);
    if !region::pagina_legible(pagina) {
        return;
    }
    e.agregar(seccion::PAGINA, indice, pagina, PAGINA as usize, |d| region::leer_nucleo(pagina, d));
}

/// Caminata de las tablas de páginas de `direccion` con la CR3 de la CPU.
fn caminar_tablas(direccion: u64) -> CadenaTablas {
    const DIRECCION: u64 = 0x000F_FFFF_FFFF_F000;
    let mut cadena = CadenaTablas { direccion, ..CadenaTablas::default() };
    let mut tabla = registros::leer_cr3() & DIRECCION;
    for nivel in 0..4u32 {
        let indice = (direccion >> (39 - 9 * nivel)) & 511;
        let fisica = tabla + indice * 8;
        if fisica >= comun::arranque::disposicion::MAPA_DIRECTO_MAX {
            break;
        }
        let virt = crate::memoria::fisica_a_virtual(DirFisica(fisica)) as u64;
        let Some(entrada) = region::leer_u64(virt) else { break };
        cadena.entradas[nivel as usize] = entrada;
        cadena.niveles = nivel + 1;
        if entrada & 1 == 0 {
            break;
        }
        if nivel == 3 || (nivel > 0 && entrada & (1 << 7) != 0) {
            cadena.niveles |= 1 << 8;
            break;
        }
        tabla = entrada & DIRECCION;
    }
    cadena
}

/// Escritor de texto en un búfer que corta al llenarse.
struct Texto<'a> {
    destino: &'a mut [u8],
    usado: usize,
}

impl Write for Texto<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let cabe = (self.destino.len() - self.usado).min(s.len());
        self.destino[self.usado..self.usado + cabe].copy_from_slice(&s.as_bytes()[..cabe]);
        self.usado += cabe;
        Ok(())
    }
}

fn agregar_registro(e: &mut Escritor<'_>) {
    e.agregar(seccion::REGISTRO, 0, 0, BYTES_REGISTRO, |d| {
        let mut t = Texto { destino: d, usado: 0 };
        let _ = crate::registro::ultimas_lineas(LINEAS_REGISTRO, &mut t);
        t.usado
    });
}

fn agregar_hilos(e: &mut Escritor<'_>) {
    let tamano = core::mem::size_of::<HiloVolcado>();
    let cantidad = crate::tareas::cantidad_hilos() as usize + 64;
    e.agregar(seccion::HILOS, 0, 0, cantidad * tamano, |d| {
        let mut usado = 0usize;
        crate::tareas::para_cada_hilo_en_fallo(|h| {
            if usado + tamano > d.len() {
                return;
            }
            let (estado, cpu, rsp, tope) = h.datos_volcado();
            let mut nombre = [0u8; 24];
            let n = h.nombre().as_bytes();
            let largo = n.len().min(nombre.len());
            nombre[..largo].copy_from_slice(&n[..largo]);
            let v = HiloVolcado { id: h.id(), proceso: h.proceso().id(), estado, cpu, rsp_nucleo: rsp, tope_pila: tope, nombre };
            // SEGURIDAD: `HiloVolcado` es `repr(C)` de enteros (64 bytes).
            let crudo = unsafe { core::slice::from_raw_parts((&raw const v).cast::<u8>(), tamano) };
            d[usado..usado + tamano].copy_from_slice(crudo);
            usado += tamano;
        });
        usado
    });
}

fn agregar_eventos(e: &mut Escritor<'_>) {
    let tamano = core::mem::size_of::<EventoSeguridad>();
    e.agregar(seccion::EVENTOS, 0, 0, EVENTOS * tamano, |d| {
        let mut usado = 0usize;
        crate::seguridad::ultimos_eventos(EVENTOS, |ev| {
            if usado + tamano > d.len() {
                return;
            }
            // SEGURIDAD: `EventoSeguridad` es `repr(C)` de enteros (64 bytes).
            let crudo = unsafe { core::slice::from_raw_parts(core::ptr::from_ref(ev).cast::<u8>(), tamano) };
            d[usado..usado + tamano].copy_from_slice(crudo);
            usado += tamano;
        });
        usado
    });
}

// --- Volcado de prueba ---------------------------------------------------------------------

/// Arma un volcado de prueba (causa `PRUEBA`) con el estado de la CPU que
/// llama, el registro, los hilos y los eventos de seguridad, en memoria
/// nueva. Sirve para comprobar el formato y el lector sin fallar.
pub fn armar_prueba() -> Result<Arc<ObjetoMemoria>, Error> {
    let mut bufer: Vec<u8> = Vec::new();
    bufer.try_reserve_exact(TAMANO_PRUEBA).map_err(|_| Error::SinMemoria)?;
    bufer.resize(TAMANO_PRUEBA, 0);
    let tamano = {
        let mut e = Escritor::nuevo(&mut bufer).ok_or(Error::SinMemoria)?;
        agregar_texto(&mut e, seccion::CAUSA, "volcado de prueba pedido con SeguridadProbar".as_bytes());
        let rip: u64;
        let rsp: u64;
        let rbp: u64;
        // SEGURIDAD: solo leen registros.
        unsafe {
            asm!("lea {}, [rip]", out(reg) rip, options(nomem, nostack, preserves_flags));
            asm!("mov {}, rsp", out(reg) rsp, options(nomem, nostack, preserves_flags));
            asm!("mov {}, rbp", out(reg) rbp, options(nomem, nostack, preserves_flags));
        }
        let cpu = percpu::indice() as u32;
        let mut v = CpuVolcado::VACIA;
        v.indice = cpu;
        v.origen = origen_cpu::CAPTURA;
        v.valida = 1;
        v.registros[reg::RIP] = rip;
        v.registros[reg::RSP] = rsp;
        v.registros[reg::RBP] = rbp;
        v.registros[reg::RFLAGS] = registros::leer_rflags();
        llenar_control(&mut v, registros::leer_cr2());
        e.agregar_valor(seccion::CPU, cpu, 0, &v);
        agregar_pila(&mut e, cpu, rsp);
        agregar_pagina(&mut e, 1, rip);
        e.agregar_valor(seccion::TABLAS, 1, rip, &caminar_tablas(rip));
        agregar_registro(&mut e);
        agregar_hilos(&mut e);
        agregar_eventos(&mut e);
        e.terminar(Cabecera {
            instante_ns: crate::reloj::monotonico(),
            tsc: registros::leer_tsc(),
            cpu_duena: cpu,
            causa: causa::PRUEBA,
            rip,
            rsp,
            cpus: percpu::cantidad() as u32,
            ..Cabecera::default()
        })
    };
    let memoria = ObjetoMemoria::nueva_anonima(tamano as u64, false)?;
    memoria.escribir(0, &bufer[..tamano])?;
    Ok(memoria)
}
