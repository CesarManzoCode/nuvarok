//! Entregar señales: marcos en la pila del programa, `sigreturn`, acciones
//! predeterminadas, llamadas que se repiten y excepciones.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::arch::asm;
use core::sync::atomic::Ordering;

use biblioteca as nv;
use nv::interfaz::{RegistrosGenerales, motivo_fallo};
use nv::sinc::Una;

use super::{
    Accion, Conjunto, Info, PilaAlterna, accion, codigo, estacionar, forzar, grupo_huerfano, mascara, num, parar_proceso,
    poner_mascara, sa, sacar,
};
use crate::errno::{Errno, Res};
use crate::hilo::Hilo;
use crate::proceso::Situacion;
use crate::procesos::ptrace;
use crate::usuario;

/// Primera dirección que no es de usuario: nada del programa llega a ella.
pub const FIN_CANONICO: u64 = 1 << 47;

/// Selectores de 64 bits de Linux.
pub const CS: u64 = 0x33;
pub const SS: u64 = 0x2b;

/// Las banderas que el programa puede cambiar (`FIX_EFLAGS`).
pub const BANDERAS_PROPIAS: u64 = 0x50DD5;

pub const SS_EN_PILA: u32 = 1;
pub const SS_APAGADA: u32 = 2;
pub const SS_DESARMAR: u32 = 1 << 31;

/// `struct ucontext` en palabras, y el marco entero en bytes (`pretcode`,
/// `ucontext` y `siginfo`).
const PALABRAS_CONTEXTO: usize = 38;
const BYTES_CONTEXTO: u64 = 8 * PALABRAS_CONTEXTO as u64;
const BYTES_MARCO: u64 = 8 + BYTES_CONTEXTO + 128;

const MARCA_1: u32 = 0x4650_5853;
const MARCA_2: u32 = 0x4650_5845;

// ---------------------------------------------------------------------------
// Estado vectorial
// ---------------------------------------------------------------------------

struct Rasgos {
    /// Bytes del área XSAVE (o de `fxsave`).
    tamano: usize,
    /// Componentes activos; 0 = sin XSAVE.
    xcr0: u64,
    mascara_mxcsr: u32,
}

/// PKRU vive en el estado vectorial, que programa y personalidad comparten: un
/// marco no lo cambia, o dejaría a la personalidad sin su memoria.
const PKRU: u64 = 1 << 9;

static RASGOS: Una<Rasgos> = Una::new();

#[repr(C, align(64))]
#[derive(Clone, Copy, Debug)]
struct Trozo([u8; 64]);

fn cpuid(hoja: u32, sub: u32) -> (u32, u32) {
    let (b, c): (u64, u32);
    // SEGURIDAD: `cpuid` solo lee; `rbx`, que usa el compilador, se guarda y repone.
    unsafe {
        asm!(
            "mov {t}, rbx",
            "cpuid",
            "xchg {t}, rbx",
            t = out(reg) b,
            inout("eax") hoja => _,
            inout("ecx") sub => c,
            out("edx") _,
            options(nostack, preserves_flags),
        );
    }
    (b as u32, c)
}

fn rasgos() -> &'static Rasgos {
    RASGOS.obtener_o_iniciar(|| {
        let mut tamano = 512;
        let mut xcr0 = 0;
        // OSXSAVE: el núcleo activó XSAVE y se puede leer XCR0.
        if cpuid(1, 0).1 & 1 << 27 != 0 {
            let (bajo, alto): (u32, u32);
            // SEGURIDAD: con OSXSAVE, `xgetbv` de XCR0 vale en modo usuario.
            unsafe { asm!("xgetbv", in("ecx") 0, out("eax") bajo, out("edx") alto, options(nostack, nomem, preserves_flags)) };
            let n = cpuid(0xD, 0).0 as usize;
            if n >= 576 {
                xcr0 = (alto as u64) << 32 | bajo as u64;
                tamano = n;
            }
        }
        let mut t = [Trozo([0; 64]); 8];
        // SEGURIDAD: `fxsave64` escribe 512 bytes alineados a 16; el búfer los tiene.
        unsafe { asm!("fxsave64 [{p}]", p = in(reg) t.as_mut_ptr(), options(nostack, preserves_flags)) };
        let m = u32::from_le_bytes([t[0].0[28], t[0].0[29], t[0].0[30], t[0].0[31]]);
        Rasgos { tamano, xcr0, mascara_mxcsr: if m == 0 { 0xffbf } else { m } }
    })
}

/// Una copia del estado vectorial, con la forma que escribe `xsave`.
#[derive(Debug)]
pub struct Vectorial(Vec<Trozo>);

impl Vectorial {
    fn vacio() -> Vectorial {
        Vectorial(alloc::vec![Trozo([0; 64]); rasgos().tamano.div_ceil(64).max(9)])
    }

    /// El de recién arrancado: el que ve un manejador.
    fn inicial() -> Vectorial {
        let mut v = Vectorial::vacio();
        let b = v.bytes_mut();
        b[0..2].copy_from_slice(&0x037fu16.to_le_bytes());
        b[24..28].copy_from_slice(&0x1f80u32.to_le_bytes());
        v
    }

    /// El que hay ahora en el procesador: el del programa de este hilo, porque
    /// la personalidad no usa registros vectoriales.
    pub fn guardar() -> Vectorial {
        let r = rasgos();
        let mut v = Vectorial::vacio();
        let p = v.0.as_mut_ptr();
        // SEGURIDAD: el área está alineada a 64, en cero y mide lo que CPUID
        // dice para XCR0 (o 512 bytes para `fxsave64`).
        unsafe {
            if r.xcr0 != 0 {
                asm!("xsave64 [{p}]", p = in(reg) p, in("eax") r.xcr0 as u32, in("edx") (r.xcr0 >> 32) as u32,
                    options(nostack, preserves_flags));
            } else {
                asm!("fxsave64 [{p}]", p = in(reg) p, options(nostack, preserves_flags));
            }
        }
        v
    }

    /// Lo pone en el procesador, tras quitarle lo que haría fallar la instrucción.
    pub fn cargar(&mut self) {
        let r = rasgos();
        let mascara = r.mascara_mxcsr;
        let b = self.bytes_mut();
        let mxcsr = u32::from_le_bytes([b[24], b[25], b[26], b[27]]) & mascara;
        b[24..28].copy_from_slice(&mxcsr.to_le_bytes());
        if r.xcr0 != 0 {
            let bv = self.componentes() & r.xcr0;
            self.fijar_componentes(bv);
            self.bytes_mut()[520..576].fill(0);
        }
        let p = self.0.as_ptr();
        // SEGURIDAD: cabecera y MXCSR saneados arriba; área alineada y del
        // tamaño de XCR0. Los registros que cambia no los usa la personalidad,
        // compilada sin ellos.
        unsafe {
            if r.xcr0 != 0 {
                let m = r.xcr0 & !PKRU;
                asm!("xrstor64 [{p}]", p = in(reg) p, in("eax") m as u32, in("edx") (m >> 32) as u32,
                    options(nostack, preserves_flags));
            } else {
                asm!("fxrstor64 [{p}]", p = in(reg) p, options(nostack, preserves_flags));
            }
        }
    }

    pub fn bytes(&self) -> &[u8] {
        // SEGURIDAD: `Trozo` son 64 bytes sin relleno, seguidos en el vector.
        unsafe { core::slice::from_raw_parts(self.0.as_ptr().cast(), rasgos().tamano) }
    }

    pub fn bytes_mut(&mut self) -> &mut [u8] {
        // SEGURIDAD: igual que en `bytes`, con la referencia exclusiva.
        unsafe { core::slice::from_raw_parts_mut(self.0.as_mut_ptr().cast(), rasgos().tamano) }
    }

    /// `XSTATE_BV`: qué componentes traen datos.
    pub fn componentes(&self) -> u64 {
        if rasgos().xcr0 == 0 {
            return 3;
        }
        let mut n = [0; 8];
        n.copy_from_slice(&self.bytes()[512..520]);
        u64::from_le_bytes(n)
    }

    pub fn fijar_componentes(&mut self, v: u64) {
        if rasgos().xcr0 != 0 {
            self.bytes_mut()[512..520].copy_from_slice(&v.to_le_bytes());
        }
    }

    /// Los componentes que este procesador guarda (0 = solo `fxsave`).
    pub fn xcr0() -> u64 {
        rasgos().xcr0
    }
}

/// Lo que ocupa en la pila, como mucho, el marco de una señal (`AT_MINSIGSTKSZ`).
pub fn tamano_marco() -> usize {
    (BYTES_MARCO as usize + rasgos().tamano + 4 + 128).next_multiple_of(64)
}

/// Escribe el estado vectorial actual en `fp`, con las marcas que leen los
/// programas (`_fpx_sw_bytes`).
fn escribir_vectorial(fp: u64) -> Res<()> {
    let r = rasgos();
    let mut v = Vectorial::guardar();
    if r.xcr0 == 0 {
        return usuario::escribir_bytes(fp, v.bytes());
    }
    let tamano = r.tamano as u32;
    let xcr0 = r.xcr0;
    // x87 y SSE constan siempre: quien los cambie en el marco los ve repuestos.
    let bv = v.componentes() | 3;
    v.fijar_componentes(bv);
    let b = v.bytes_mut();
    b[464..512].fill(0);
    b[464..468].copy_from_slice(&MARCA_1.to_le_bytes());
    b[468..472].copy_from_slice(&(tamano + 4).to_le_bytes());
    b[472..480].copy_from_slice(&xcr0.to_le_bytes());
    b[480..484].copy_from_slice(&tamano.to_le_bytes());
    usuario::escribir_bytes(fp, v.bytes())?;
    usuario::escribir(fp + tamano as u64, &MARCA_2)
}

/// Lee de `fp` el estado vectorial de un marco y lo deja listo para cargar.
fn leer_vectorial(fp: u64) -> Res<Vectorial> {
    if fp == 0 {
        return Ok(Vectorial::inicial());
    }
    let r = rasgos();
    let mut v = Vectorial::vacio();
    usuario::leer_bytes(fp, &mut v.bytes_mut()[..512])?;
    if r.xcr0 == 0 {
        return Ok(v);
    }
    let b = v.bytes();
    let marca = u32::from_le_bytes([b[464], b[465], b[466], b[467]]);
    let mut n = [0; 8];
    n.copy_from_slice(&b[472..480]);
    let componentes = u64::from_le_bytes(n);
    let tamano = u32::from_le_bytes([b[480], b[481], b[482], b[483]]) as usize;
    let completo = marca == MARCA_1
        && (576..=r.tamano).contains(&tamano)
        && usuario::leer::<u32>(fp.checked_add(tamano as u64).ok_or(Errno::EFAULT)?)? == MARCA_2;
    if completo {
        usuario::leer_bytes(fp, &mut v.bytes_mut()[..tamano])?;
        if v.bytes()[520..576].iter().any(|x| *x != 0) {
            return Err(Errno::EINVAL);
        }
        let bv = v.componentes() & componentes & r.xcr0;
        v.fijar_componentes(bv);
    } else {
        // Sin las marcas es un área de `fxsave`.
        v.fijar_componentes(3);
    }
    Ok(v)
}

// ---------------------------------------------------------------------------
// Antes de volver
// ---------------------------------------------------------------------------

fn registros(h: &Hilo) -> RegistrosGenerales {
    // SEGURIDAD: en el propio hilo; la referencia no sale de aquí.
    unsafe { h.propio() }.huesped.registros
}

/// Resuelve la llamada que cortó una señal: se repite o da `EINTR`, según si
/// va a correr un manejador y cuál.
fn reiniciar(h: &Hilo, manejador: Option<&Accion>) {
    // SEGURIDAD: en el propio hilo, sin otra referencia viva.
    let p = unsafe { h.propio() };
    let n = p.llamada;
    if n < 0 {
        return;
    }
    let e = Errno((p.huesped.registros.rax as i64).checked_neg().and_then(|v| i32::try_from(v).ok()).unwrap_or(0));
    let repetir = match (e, manejador) {
        (Errno::REINICIAR, Some(a)) => a.banderas & sa::RESTART != 0,
        (Errno::REINICIAR_SIEMPRE, _) => true,
        (Errno::REINICIAR_SIN_MANEJADOR | Errno::REINICIAR_BLOQUE, Some(_)) => false,
        (Errno::REINICIAR | Errno::REINICIAR_SIN_MANEJADOR | Errno::REINICIAR_BLOQUE, None) => true,
        _ => return,
    };
    let r = &mut p.huesped.registros;
    if repetir {
        r.rax = if e == Errno::REINICIAR_BLOQUE { 219 } else { n as u64 };
        r.rip = r.rip.wrapping_sub(2);
    } else {
        r.rax = -(Errno::EINTR.0 as i64) as u64;
    }
    p.llamada = -1;
    if e == Errno::REINICIAR_BLOQUE && !repetir {
        let resto = h.reinicio.tomar().take();
        drop(resto);
    }
}

/// La llamada de la que se vuelve se cortó: la máscara de `sigsuspend` y
/// compañía sigue puesta hasta entregar.
fn cortada(h: &Hilo) -> bool {
    // SEGURIDAD: en el propio hilo; la referencia no sale de aquí.
    let p = unsafe { h.propio() };
    let v = (p.huesped.registros.rax as i64).checked_neg().unwrap_or(0);
    p.llamada >= 0 && [Errno::EINTR, Errno::REINICIAR, Errno::REINICIAR_SIEMPRE, Errno::REINICIAR_SIN_MANEJADOR, Errno::REINICIAR_BLOQUE]
        .iter()
        .any(|e| v == e.0 as i64)
}

fn reponer_mascara(h: &Hilo) -> bool {
    // SEGURIDAD: en el propio hilo; la referencia no sale de aquí.
    let guardada = unsafe { h.propio() }.mascara_guardada.take();
    if let Some(m) = guardada {
        poner_mascara(h, m);
    }
    guardada.is_some()
}

/// Lo último antes de volver al programa, en el propio hilo: entrega las
/// señales que toque, para el hilo si el proceso está parado, y resuelve las
/// llamadas que se repiten (`Errno::REINICIAR*` en `rax`, negado, con
/// `EstadoPropio::llamada` ≥ 0). Tras ella, el hilo muere si `debe_morir`.
pub fn antes_de_volver(h: &Arc<Hilo>) {
    let vuelta = h.senales_internas.tomar().vuelta.take();
    {
        // SEGURIDAD: en el propio hilo, sin otra referencia viva.
        let p = unsafe { h.propio() };
        let r = &mut p.huesped.registros;
        if let Some((rax, rcx, r11)) = vuelta {
            (r.rax, r.rcx, r.r11) = (rax, rcx, r11);
        }
        // Tras `syscall`, `rcx` es `rip`: si no, el número es de una llamada
        // vieja y `rax` es del programa.
        if r.rcx != r.rip {
            p.llamada = -1;
        }
    }
    ptrace::al_volver(h);
    if h.debe_morir() {
        return;
    }
    if !cortada(h) {
        reponer_mascara(h);
    }
    loop {
        h.mirar.store(false, Ordering::SeqCst);
        if h.debe_morir() {
            return;
        }
        if ptrace::parar_si_toca(h) {
            continue;
        }
        let situacion = *h.proceso.situacion.tomar();
        if let Situacion::Parado(senal) = situacion {
            let (seguido, _, visto) = ptrace::situacion(h);
            if !seguido {
                estacionar(h);
                continue;
            }
            if !visto {
                ptrace::parada_de_grupo(h, senal);
                continue;
            }
        }
        match sacar(h, mascara(h).resto()) {
            Some(i) => {
                if !procesar(h, i) {
                    return;
                }
            }
            // Con la de antes puesta otra vez puede quedar algo por entregar.
            None => {
                if !reponer_mascara(h) {
                    break;
                }
            }
        }
    }
    reiniciar(h, None);
    // SEGURIDAD: en el propio hilo; la referencia no sale de aquí.
    unsafe { h.propio() }.llamada = -1;
}

/// Entrega una señal ya sacada. `false`: el proceso termina.
fn procesar(h: &Hilo, i: Info) -> bool {
    let i = match ptrace::parada_por_senal(h, i) {
        Some(i) => i,
        None => return true,
    };
    let s = i.senal;
    if !(1..=num::MAXIMA).contains(&s) {
        return true;
    }
    // El depurador puso una tapada: vuelve a esperar.
    if mascara(h).tiene(s) {
        let mut hilo = h.senales.tomar();
        hilo.pendientes.cola.push_back(i);
        return true;
    }
    let a = accion(&h.proceso, s);
    match a.manejador {
        1 => true,
        // Llegó tapada al primero de un espacio de procesos; un fallo suyo sí lo mata.
        0 if i.codigo <= 0 && s != num::STOP && crate::procesos::espacios::protege(&h.proceso, s, i.emisor) => true,
        0 => predeterminada(h, s),
        _ => {
            manejar(h, &a, &i);
            true
        }
    }
}

fn predeterminada(h: &Hilo, s: i32) -> bool {
    match s {
        num::CHLD | num::URG | num::WINCH | num::CONT => true,
        num::STOP | num::TSTP | num::TTIN | num::TTOU => {
            if s == num::STOP || !grupo_huerfano(h.proceso.grupo.load(Ordering::SeqCst)) {
                parar_proceso(h, s);
            }
            true
        }
        _ => {
            crate::procesos::fin::terminar_proceso(h, s);
            for o in h.proceso.hilos() {
                o.despertar();
            }
            false
        }
    }
}

fn manejar(h: &Hilo, a: &Accion, i: &Info) {
    reiniciar(h, Some(a));
    let actual = mascara(h);
    // SEGURIDAD: en el propio hilo; la referencia no sale de aquí.
    let guardada = unsafe { h.propio() }.mascara_guardada.take().unwrap_or(actual);
    if a.banderas & sa::RESETHAND != 0 {
        let tabla = h.proceso.acciones.tomar().clone();
        tabla.tomar().0[i.senal as usize].manejador = 0;
    }
    if poner_marco(h, a, i, guardada).is_ok() {
        let propia = if a.banderas & sa::NODEFER != 0 { Conjunto(0) } else { Conjunto::de(i.senal) };
        poner_mascara(h, actual.con(a.mascara).con(propia));
        // SEGURIDAD: en el propio hilo; la referencia no sale de aquí.
        unsafe { h.propio() }.llamada = -1;
        ptrace::tras_marco(h, a.manejador);
    } else {
        // La pila no sirve: `SIGSEGV`, y si era suyo el manejador, mortal.
        poner_mascara(h, guardada);
        if i.senal == num::SEGV {
            let tabla = h.proceso.acciones.tomar().clone();
            tabla.tomar().0[num::SEGV as usize].manejador = 0;
        }
        forzar(h, Info::del_sistema(num::SEGV));
    }
}

fn en_pila(pila: &PilaAlterna, sp: u64) -> bool {
    pila.banderas & SS_DESARMAR == 0 && sp > pila.base && sp - pila.base <= pila.largo
}

/// Las `ss_flags` que ve el programa con la pila en `sp`.
pub fn banderas_de_pila(pila: &PilaAlterna, sp: u64) -> u32 {
    let estado = if pila.largo == 0 {
        SS_APAGADA
    } else if en_pila(pila, sp) {
        SS_EN_PILA
    } else {
        0
    };
    estado | pila.banderas & SS_DESARMAR
}

/// El marco `rt_sigframe` en la pila del programa y los registros con que
/// empieza el manejador.
fn poner_marco(h: &Hilo, a: &Accion, i: &Info, guardada: Conjunto) -> Res<()> {
    if a.banderas & sa::RESTORER == 0 || a.manejador >= FIN_CANONICO {
        return Err(Errno::EFAULT);
    }
    let pila = h.senales.tomar().pila;
    let (cr2, error, vector) = {
        let x = h.senales_internas.tomar();
        (x.cr2, x.error, x.vector)
    };
    let r = registros(h);
    let mut en_alterna = en_pila(&pila, r.rsp);
    // La zona roja de 128 bytes bajo la pila es del programa.
    let mut sp = r.rsp.checked_sub(128).ok_or(Errno::EFAULT)?;
    if a.banderas & sa::ONSTACK != 0 && pila.largo != 0 && !en_alterna {
        sp = pila.base.checked_add(pila.largo).ok_or(Errno::EFAULT)?;
        en_alterna = true;
    }
    let fp = sp.checked_sub(rasgos().tamano as u64 + 4).ok_or(Errno::EFAULT)? & !63;
    // Alineado como si un `call` acabara de dejar la dirección de vuelta.
    let marco = (fp.checked_sub(BYTES_MARCO).ok_or(Errno::EFAULT)? & !15).checked_sub(8).ok_or(Errno::EFAULT)?;
    if en_alterna && !(marco > pila.base && marco - pila.base <= pila.largo) {
        return Err(Errno::EFAULT);
    }
    let mut uc = [0u64; PALABRAS_CONTEXTO];
    // UC_SIGCONTEXT_SS, UC_STRICT_RESTORE_SS y, con XSAVE, UC_FP_XSTATE.
    uc[0] = 6 | u64::from(rasgos().xcr0 != 0);
    let banderas = if pila.largo == 0 { SS_APAGADA } else { pila.banderas };
    uc[2..5].copy_from_slice(&[pila.base, banderas as u64, pila.largo]);
    uc[5..23].copy_from_slice(&[
        r.r8, r.r9, r.r10, r.r11, r.r12, r.r13, r.r14, r.r15, r.rdi, r.rsi, r.rbp, r.rbx, r.rdx, r.rax, r.rcx, r.rsp, r.rip, r.rflags,
    ]);
    uc[22] = ptrace::sin_paso(h, r.rflags);
    uc[23] = CS | SS << 48;
    uc[24..29].copy_from_slice(&[error, vector, guardada.0, cr2, fp]);
    uc[37] = guardada.0;
    escribir_vectorial(fp)?;
    usuario::escribir(marco, &a.restaurador)?;
    usuario::escribir(marco + 8, &uc)?;
    usuario::escribir(marco + 8 + BYTES_CONTEXTO, &i.a_siginfo())?;
    if pila.banderas & SS_DESARMAR != 0 {
        h.senales.tomar().pila = PilaAlterna::default();
    }
    // SEGURIDAD: en el propio hilo, sin otra referencia viva.
    let x = &mut unsafe { h.propio() }.huesped.registros;
    x.rsp = marco;
    x.rip = a.manejador;
    x.rdi = i.senal as u64;
    x.rsi = marco + 8 + BYTES_CONTEXTO;
    x.rdx = marco + 8;
    x.rax = 0;
    // Sin TF, DF ni RF.
    x.rflags &= !0x10500;
    Vectorial::inicial().cargar();
    Ok(())
}

/// Todo se lee y se comprueba antes de cambiar nada.
fn reponer_marco(h: &Hilo) -> Res<u64> {
    let sp = registros(h).rsp;
    let uc: [u64; PALABRAS_CONTEXTO] = usuario::leer(sp)?;
    let (cs, ss) = (uc[23] & 0xffff, uc[23] >> 48);
    if cs | 3 != CS || ss != 0 && ss | 3 != SS || uc[20] >= FIN_CANONICO || uc[21] >= FIN_CANONICO {
        return Err(Errno::EFAULT);
    }
    let mut vectorial = leer_vectorial(uc[28])?;
    {
        // SEGURIDAD: en el propio hilo, sin otra referencia viva.
        let p = unsafe { h.propio() };
        let r = &mut p.huesped.registros;
        (r.r8, r.r9, r.r10, r.r11) = (uc[5], uc[6], uc[7], uc[8]);
        (r.r12, r.r13, r.r14, r.r15) = (uc[9], uc[10], uc[11], uc[12]);
        (r.rdi, r.rsi, r.rbp, r.rbx) = (uc[13], uc[14], uc[15], uc[16]);
        (r.rdx, r.rax, r.rcx, r.rsp, r.rip) = (uc[17], uc[18], uc[19], uc[20], uc[21]);
        r.rflags = r.rflags & !BANDERAS_PROPIAS | uc[22] & BANDERAS_PROPIAS;
        p.llamada = -1;
    }
    h.senales_internas.tomar().vuelta = Some((uc[18], uc[19], uc[8]));
    poner_mascara(h, Conjunto(uc[37]));
    // Como `sigaltstack`; lo que no valga se deja como está.
    let _ = fijar_pila(h, uc[2], uc[3] as u32, uc[4], uc[20]);
    vectorial.cargar();
    Ok(uc[18])
}

/// `rt_sigreturn`: un marco falso da `SIGSEGV`.
pub(super) fn sigreturn(h: &Hilo) -> Res {
    match reponer_marco(h) {
        Ok(rax) => Ok(rax as i64),
        Err(_) => {
            forzar(h, Info::del_sistema(num::SEGV));
            Ok(0)
        }
    }
}

/// Lo que hace `sigaltstack` con la pila nueva, con la del programa en `sp`.
pub(super) fn fijar_pila(h: &Hilo, base: u64, banderas: u32, largo: u64, sp: u64) -> Res<()> {
    let mut s = h.senales.tomar();
    if en_pila(&s.pila, sp) {
        return Err(Errno::EPERM);
    }
    let modo = banderas & !SS_DESARMAR;
    s.pila = match modo {
        SS_APAGADA => PilaAlterna { base: 0, banderas, largo: 0 },
        0 | SS_EN_PILA => {
            // MINSIGSTKSZ.
            if largo < 2048 {
                return Err(Errno::ENOMEM);
            }
            PilaAlterna { base, banderas: banderas & SS_DESARMAR, largo }
        }
        _ => return Err(Errno::EINVAL),
    };
    Ok(())
}

// ---------------------------------------------------------------------------
// Excepciones
// ---------------------------------------------------------------------------

/// `si_code` de `SIGFPE` por las excepciones sin enmascarar.
fn codigo_coma_flotante(sin_mascara: u32) -> i32 {
    match sin_mascara {
        m if m & 1 != 0 => 7,    // FPE_FLTINV
        m if m & 4 != 0 => 3,    // FPE_FLTDIV
        m if m & 8 != 0 => 4,    // FPE_FLTOVF
        m if m & 0x12 != 0 => 5, // FPE_FLTUND
        m if m & 0x20 != 0 => 6, // FPE_FLTRES
        _ => codigo::NUCLEO,
    }
}

/// Una excepción del programa que la memoria no resolvió: la vuelve la señal
/// que le toca (`SIGSEGV`, `SIGBUS`, `SIGILL`, `SIGFPE`, `SIGTRAP`) y, si la
/// tapa o la ignora, la fuerza.
pub fn excepcion(h: &Arc<Hilo>) {
    let (vector, error, direccion, motivo, rip, dr6) = {
        // SEGURIDAD: en el propio hilo, sin otra referencia viva.
        let p = unsafe { h.propio() };
        p.llamada = -1;
        let e = &p.huesped;
        (e.vector, e.codigo_error, e.direccion_fallo, e.motivo_fallo, e.registros.rip, e.depuracion.dr6)
    };
    {
        let mut x = h.senales_internas.tomar();
        x.vector = vector as u64;
        x.error = error;
        if vector == 14 {
            x.cr2 = direccion;
        }
    }
    let (senal, cod, donde) = match vector {
        0 => (num::FPE, 1, rip), // FPE_INTDIV
        1 => {
            let paso = ptrace::al_depurar(h);
            // TRAP_HWBKPT o TRAP_TRACE (TRAP_BRKPT para `int1`).
            let cod = if dr6 & 0xf != 0 {
                4
            } else if paso || dr6 & 1 << 14 != 0 {
                2
            } else {
                1
            };
            (num::TRAP, cod, rip)
        }
        // `int3`: Linux lo da como del núcleo y sin dirección.
        3 => (num::TRAP, codigo::NUCLEO, 0),
        6 => (num::ILL, 2, rip), // ILL_ILLOPN
        11 | 12 => (num::BUS, codigo::NUCLEO, 0),
        14 => match motivo {
            motivo_fallo::PAGINADOR => (num::BUS, 2, direccion), // BUS_ADRERR
            motivo_fallo::SIN_MEMORIA => {
                nv::eprintln!("linux: sin memoria para un fallo de página del proceso {} en {:#x}", h.proceso.pid, direccion);
                (num::KILL, codigo::NUCLEO, 0)
            }
            motivo_fallo::PERMISO => (num::SEGV, 2, direccion),     // SEGV_ACCERR
            motivo_fallo::NO_MAPEADO => (num::SEGV, 1, direccion), // SEGV_MAPERR
            _ => (num::SEGV, if error & 1 != 0 { 2 } else { 1 }, direccion),
        },
        16 => {
            let v = Vectorial::guardar();
            let b = v.bytes();
            let fcw = u16::from_le_bytes([b[0], b[1]]) as u32;
            let fsw = u16::from_le_bytes([b[2], b[3]]) as u32;
            (num::FPE, codigo_coma_flotante(fsw & !fcw & 0x3f), rip)
        }
        17 => (num::BUS, 1, 0), // BUS_ADRALN
        18 => (num::BUS, 3, 0), // BUS_OBJERR: memoria física dañada
        19 => {
            let v = Vectorial::guardar();
            let b = v.bytes();
            let mxcsr = u32::from_le_bytes([b[24], b[25], b[26], b[27]]);
            (num::FPE, codigo_coma_flotante(mxcsr & !(mxcsr >> 7) & 0x3f), rip)
        }
        21 => (num::SEGV, 10, 0), // SEGV_CPERR
        _ => (num::SEGV, codigo::NUCLEO, 0),
    };
    forzar(h, Info::de_fallo(senal, cod, donde));
}
