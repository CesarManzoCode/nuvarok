//! `fork`, `vfork`, `execve`, la espera de los hijos, grupos y sesiones.

use core::arch::global_asm;
use core::hint::black_box;
use core::sync::atomic::{AtomicU64, Ordering};

use crate::sis::{self, Espera, R, n};
use crate::{Arranque, decir, exigir, hijos, mal, ruta, senal};

static MARCA: AtomicU64 = AtomicU64::new(1);

// En el hijo de `vfork` no se puede volver a Rust: escribe la marca y sale.
global_asm!(
    ".globl __vfork_marcar",
    "__vfork_marcar:",
    "mov r8, rdi",
    "mov eax, 58",
    "syscall",
    "test rax, rax",
    "jnz 2f",
    "mov qword ptr [r8], 2",
    "mov edi, 3",
    "mov eax, 60",
    "syscall",
    "ud2",
    "2:",
    "ret",
);

unsafe extern "C" {
    fn __vfork_marcar(marca: *const AtomicU64) -> i64;
}

/// `execve` de `ruta` con esos argumentos y variables; vuelve solo si falló.
fn ejecutar(ruta: &sis::Ruta, argumentos: &[&sis::Ruta], variables: &[&sis::Ruta]) -> sis::S {
    let mut a = [0u64; 8];
    let mut v = [0u64; 4];
    for (d, o) in a.iter_mut().zip(argumentos) {
        *d = o.p();
    }
    for (d, o) in v.iter_mut().zip(variables) {
        *d = o.p();
    }
    sis::ll3(n::EXECVE, ruta.p(), a.as_ptr() as u64, v.as_ptr() as u64)
}

/// El programa nuevo de la prueba de `exec`: comprueba lo que recibió.
pub fn eco(a: &Arranque) -> R {
    let arg = |i| a.argumento(i).unwrap_or(b"");
    exigir!(arg(2) == b"uno dos", "exec: argv[2] se esperaba «uno dos» y es «{}»", sis::texto(arg(2)));
    exigir!(a.variables().any(|v| v == b"ECO=si"), "exec: envp no trae ECO=si");
    exigir!(!a.variables().any(|v| v.starts_with(b"HOME=")), "exec: el entorno viejo pasó aunque se dio otro");
    let numero = |i| sis::texto(arg(i)).parse::<u64>().unwrap_or(u64::MAX);
    sis::ll2(n::FCNTL, numero(3), 1).da(sis::EBADF, "el descriptor con O_CLOEXEC tras exec")?;
    sis::ll2(n::FCNTL, numero(4), 1).en("el descriptor sin O_CLOEXEC tras exec")?;
    sis::salir(42)
}

fn exec_de_si_mismo() -> R {
    let cierra = sis::abrir(&ruta!("/proc/self/exe"), sis::LECTURA | sis::CERRAR_AL_EXEC, 0).en("abrir /proc/self/exe")?;
    let queda = sis::abrir(&ruta!("/proc/self/exe"), sis::LECTURA, 0).en("abrir /proc/self/exe otra vez")?;
    let hijo = hijos::bifurcar(|| {
        ejecutar(
            &ruta!("/proc/self/exe"),
            &[&ruta!("prueba-linux"), &ruta!("eco"), &ruta!("uno dos"), &ruta!("{}", cierra), &ruta!("{}", queda)],
            &[&ruta!("ECO=si")],
        )
        .en("execve de /proc/self/exe")?;
        Err(sis::Mal)
    })?;
    hijos::esperar_que(hijo, 0, hijos::salio(42), "el programa lanzado con execve")?;
    sis::cerrar(cierra, "cerrar")?;
    sis::cerrar(queda, "cerrar")
}

pub fn procesos() -> R {
    decir!("paso: fork y wait4");
    let yo = sis::ll0(n::GETPID).en("getpid")?;
    let mut estado = 0;
    hijos::wait4(-1, 0, &mut estado).da(sis::ECHILD, "wait4 sin hijos")?;
    let (lee, escribe) = sis::tubo(0)?;
    let hijo = hijos::bifurcar(|| {
        MARCA.store(100, Ordering::SeqCst);
        let padre = sis::ll0(n::GETPPID).en("getppid")?;
        exigir!(padre == yo, "getppid en el hijo: se esperaba {} y da {}", yo, padre);
        let mut b = [0u8; 1];
        sis::leer_con_plazo(lee, &mut b, "el permiso del padre para salir")?;
        sis::salir(7)
    })?;
    exigir!(hijo != yo, "fork devolvió el pid del padre");
    let n0 = hijos::wait4(hijo as i64, hijos::SIN_COLGAR, &mut estado).en("wait4 con WNOHANG")?;
    exigir!(n0 == 0, "wait4 con WNOHANG de un hijo vivo: se esperaba 0 y dio {}", n0);
    sis::escribir(escribe, b"x").en("soltar al hijo")?;
    hijos::esperar_que(hijo, 0, hijos::salio(7), "el hijo que sale con 7")?;
    exigir!(MARCA.load(Ordering::SeqCst) == 1, "lo que escribió el hijo de fork se vio en el padre");

    let dormido = hijos::bifurcar(|| {
        sis::dormir(20_000);
        Ok(())
    })?;
    sis::ll2(n::KILL, dormido, senal::KILL as u64).en("kill del hijo")?;
    hijos::esperar_que(dormido, 0, hijos::matado(senal::KILL), "el hijo matado con SIGKILL")?;

    decir!("paso: waitid");
    let hijo = hijos::bifurcar(|| sis::salir(5))?;
    let mut info = [0i32; 32];
    let limite = sis::ahora_ms() + 5000;
    while info[4] == 0 {
        // P_PID, WEXITED | WNOHANG.
        sis::ll4(n::WAITID, 1, hijo, info.as_mut_ptr() as u64, 4 | 1).en("waitid")?;
        exigir!(sis::ahora_ms() < limite, "waitid: el hijo no salió en 5 s");
        sis::dormir(5);
    }
    let (senal_info, codigo, pid, valor) = (info[0], info[2], info[4] as u64, info[6]);
    exigir!(senal_info == senal::CHLD && codigo == 1 && pid == hijo && valor == 5, "waitid: señal {}, código {}, pid {}, estado {}", senal_info, codigo, pid, valor);

    decir!("paso: vfork");
    let marca = AtomicU64::new(1);
    // SEGURIDAD: el hijo solo escribe la marca y sale; el padre espera a eso.
    let r = unsafe { __vfork_marcar(&marca) };
    exigir!(r > 0, "vfork: se esperaba el pid del hijo y dio {}", r);
    let vista = black_box(&marca).load(Ordering::SeqCst);
    exigir!(vista == 2, "vfork: al volver el padre se esperaba la marca del hijo y vale {}", vista);
    hijos::esperar_que(r as u64, 0, hijos::salio(3), "el hijo de vfork")?;

    decir!("paso: execve");
    exec_de_si_mismo()?;
    ejecutar(&ruta!("/bin/no-existe"), &[&ruta!("x")], &[]).da(sis::ENOENT, "execve de lo que no existe")?;
    ejecutar(&ruta!("/bin/roto"), &[&ruta!("x")], &[]).da(sis::ENOEXEC, "execve de un ELF roto")?;
    ejecutar(&ruta!("/bin"), &[&ruta!("x")], &[]).da(sis::EACCES, "execve de una carpeta")?;
    let hijo = hijos::bifurcar(|| {
        ejecutar(&ruta!("/bin/guion"), &[&ruta!("guion"), &ruta!("alfa"), &ruta!("beta gama")], &[]).en("execve del guion")?;
        Err(sis::Mal)
    })?;
    hijos::esperar_que(hijo, 0, hijos::SALIO_BIEN, "el guion con #!")
}

fn pid_de(n_: u64, a: u64, que: &str) -> R<u64> {
    sis::ll1(n_, a).en(que)
}

pub fn grupos() -> R {
    let yo = sis::ll0(n::GETPID).en("getpid")?;
    let grupo = sis::ll0(n::GETPGRP).en("getpgrp")?;
    let sesion = pid_de(n::GETSID, 0, "getsid")?;
    decir!("paso: setpgid y setsid en un hijo");
    let hijo = hijos::bifurcar(|| {
        let mio = sis::ll0(n::GETPID).en("getpid")?;
        let g = sis::ll0(n::GETPGRP).en("getpgrp")?;
        exigir!(g == grupo, "el hijo nace en el grupo {} y se esperaba {}", g, grupo);
        sis::ll2(n::SETPGID, 0, 0).en("setpgid(0, 0)")?;
        let g = sis::ll0(n::GETPGRP).en("getpgrp")?;
        exigir!(g == mio, "tras setpgid el grupo es {} y se esperaba {}", g, mio);
        sis::ll0(n::SETSID).da(sis::EPERM, "setsid siendo líder de grupo")?;
        let nieto = hijos::bifurcar(|| {
            let suyo = sis::ll0(n::GETPID).en("getpid")?;
            let s = sis::ll0(n::SETSID).en("setsid")?;
            let (de, g) = (pid_de(n::GETSID, 0, "getsid")?, sis::ll0(n::GETPGRP).en("getpgrp")?);
            exigir!(s == suyo && de == suyo && g == suyo, "setsid: se esperaba sesión y grupo {} y son {} y {}", suyo, de, g);
            Ok(())
        })?;
        hijos::esperar_que(nieto, 0, hijos::SALIO_BIEN, "el nieto que abre sesión")?;
        let s = pid_de(n::GETSID, 0, "getsid")?;
        exigir!(s == sesion, "setpgid cambió la sesión de {} a {}", sesion, s);
        Ok(())
    })?;
    hijos::esperar_que(hijo, 0, hijos::SALIO_BIEN, "el hijo de grupos")?;

    decir!("paso: señal a un grupo");
    let dormir = || -> R {
        sis::dormir(20_000);
        Ok(())
    };
    let uno = hijos::bifurcar(dormir)?;
    let dos = hijos::bifurcar(dormir)?;
    sis::ll2(n::SETPGID, uno, uno).en("setpgid de un hijo")?;
    sis::ll2(n::SETPGID, dos, uno).en("setpgid de otro hijo al mismo grupo")?;
    let g = pid_de(n::GETPGID, dos, "getpgid")?;
    exigir!(g == uno, "getpgid: se esperaba {} y es {}", uno, g);
    sis::ll2(n::KILL, -(uno as i64) as u64, senal::TERM as u64).en("kill a un grupo")?;
    for p in [uno, dos] {
        hijos::esperar_que(p, 0, hijos::matado(senal::TERM), "cada hijo del grupo")?;
    }
    sis::ll2(n::SETPGID, 0x3fff_ffff, 0).da(sis::ESRCH, "setpgid de un proceso que no está")?;
    sis::ll2(n::KILL, -(uno as i64) as u64, 0).da(sis::ESRCH, "kill a un grupo vacío")?;
    if sis::ll0(n::GETPID) != Ok(yo) {
        mal!("el pid cambió");
    }
    Ok(())
}
