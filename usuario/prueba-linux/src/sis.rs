//! Las llamadas al sistema de Linux (x86_64) por su número, los errores y la
//! salida. Nada de biblioteca de C: cada prueba habla con el núcleo a mano.

use core::arch::asm;
use core::fmt::{self, Write};

pub mod n {
    pub const LEER: u64 = 0;
    pub const ESCRIBIR: u64 = 1;
    pub const ABRIR: u64 = 2;
    pub const CERRAR: u64 = 3;
    pub const STAT: u64 = 4;
    pub const FSTAT: u64 = 5;
    pub const LSTAT: u64 = 6;
    pub const POLL: u64 = 7;
    pub const LSEEK: u64 = 8;
    pub const MMAP: u64 = 9;
    pub const MPROTECT: u64 = 10;
    pub const MUNMAP: u64 = 11;
    pub const BRK: u64 = 12;
    pub const SIGACTION: u64 = 13;
    pub const SIGPROCMASK: u64 = 14;
    pub const IOCTL: u64 = 16;
    pub const MREMAP: u64 = 25;
    pub const MADVISE: u64 = 28;
    pub const NANOSLEEP: u64 = 35;
    pub const SETITIMER: u64 = 38;
    pub const GETPID: u64 = 39;
    pub const SOCKET: u64 = 41;
    pub const CONNECT: u64 = 42;
    pub const ACCEPT: u64 = 43;
    pub const SENDTO: u64 = 44;
    pub const RECVFROM: u64 = 45;
    pub const SENDMSG: u64 = 46;
    pub const RECVMSG: u64 = 47;
    pub const SHUTDOWN: u64 = 48;
    pub const BIND: u64 = 49;
    pub const LISTEN: u64 = 50;
    pub const SOCKETPAIR: u64 = 53;
    pub const GETSOCKOPT: u64 = 55;
    pub const FORK: u64 = 57;
    pub const EXECVE: u64 = 59;
    pub const WAIT4: u64 = 61;
    pub const KILL: u64 = 62;
    pub const UNAME: u64 = 63;
    pub const FCNTL: u64 = 72;
    pub const FTRUNCATE: u64 = 77;
    pub const RENAME: u64 = 82;
    pub const MKDIR: u64 = 83;
    pub const RMDIR: u64 = 84;
    pub const LINK: u64 = 86;
    pub const UNLINK: u64 = 87;
    pub const SYMLINK: u64 = 88;
    pub const READLINK: u64 = 89;
    pub const CHMOD: u64 = 90;
    pub const CHOWN: u64 = 92;
    pub const GETUID: u64 = 102;
    pub const GETEUID: u64 = 107;
    pub const SETPGID: u64 = 109;
    pub const GETPPID: u64 = 110;
    pub const GETPGRP: u64 = 111;
    pub const SETSID: u64 = 112;
    pub const GETPGID: u64 = 121;
    pub const GETSID: u64 = 124;
    pub const SIGPENDING: u64 = 127;
    pub const SIGALTSTACK: u64 = 131;
    pub const PRCTL: u64 = 157;
    pub const GETTID: u64 = 186;
    pub const FUTEX: u64 = 202;
    pub const GETDENTS64: u64 = 217;
    pub const CLOCK_GETTIME: u64 = 228;
    pub const EXIT_GROUP: u64 = 231;
    pub const EPOLL_WAIT: u64 = 232;
    pub const EPOLL_CTL: u64 = 233;
    pub const TGKILL: u64 = 234;
    pub const WAITID: u64 = 247;
    pub const TIMERFD_CREATE: u64 = 283;
    pub const TIMERFD_SETTIME: u64 = 286;
    pub const SIGNALFD4: u64 = 289;
    pub const EVENTFD2: u64 = 290;
    pub const EPOLL_CREATE1: u64 = 291;
    pub const PIPE2: u64 = 293;
    pub const SECCOMP: u64 = 317;
}

pub const EPERM: i32 = 1;
pub const ENOENT: i32 = 2;
pub const ESRCH: i32 = 3;
pub const EINTR: i32 = 4;
pub const ENOEXEC: i32 = 8;
pub const EBADF: i32 = 9;
pub const ECHILD: i32 = 10;
pub const EAGAIN: i32 = 11;
pub const EACCES: i32 = 13;
pub const EFAULT: i32 = 14;
pub const EEXIST: i32 = 17;
pub const EINVAL: i32 = 22;
pub const EPIPE: i32 = 32;
pub const ENOSYS: i32 = 38;
pub const ENOTEMPTY: i32 = 39;
pub const EADDRINUSE: i32 = 98;
pub const ETIMEDOUT: i32 = 110;
pub const ECONNREFUSED: i32 = 111;

pub const LECTURA: u64 = 0;
pub const ESCRITURA: u64 = 1;
pub const LEER_ESCRIBIR: u64 = 2;
pub const CREAR: u64 = 0x40;
pub const EXCLUSIVO: u64 = 0x80;
pub const SIN_CONTROL: u64 = 0x100;
pub const AGREGAR: u64 = 0x400;
pub const SIN_ESPERAR: u64 = 0x800;
pub const DIRECTORIO: u64 = 0x10000;
pub const CERRAR_AL_EXEC: u64 = 0x80000;

/// Un error de Linux (su `errno`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Errno(pub i32);

impl fmt::Display for Errno {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let nombre = match self.0 {
            EPERM => "EPERM",
            ENOENT => "ENOENT",
            ESRCH => "ESRCH",
            EINTR => "EINTR",
            5 => "EIO",
            6 => "ENXIO",
            7 => "E2BIG",
            ENOEXEC => "ENOEXEC",
            EBADF => "EBADF",
            ECHILD => "ECHILD",
            EAGAIN => "EAGAIN",
            12 => "ENOMEM",
            EACCES => "EACCES",
            EFAULT => "EFAULT",
            EEXIST => "EEXIST",
            19 => "ENODEV",
            20 => "ENOTDIR",
            21 => "EISDIR",
            EINVAL => "EINVAL",
            25 => "ENOTTY",
            28 => "ENOSPC",
            30 => "EROFS",
            EPIPE => "EPIPE",
            ENOSYS => "ENOSYS",
            ENOTEMPTY => "ENOTEMPTY",
            40 => "ELOOP",
            95 => "EOPNOTSUPP",
            EADDRINUSE => "EADDRINUSE",
            ETIMEDOUT => "ETIMEDOUT",
            ECONNREFUSED => "ECONNREFUSED",
            _ => "errno",
        };
        write!(f, "{} ({})", nombre, self.0)
    }
}

pub type S = Result<u64, Errno>;

/// La llamada `numero`. Los argumentos que sobran van en cero.
pub fn ll(numero: u64, a: [u64; 6]) -> S {
    let r: i64;
    // SEGURIDAD: es la llamada al sistema de Linux; quien la pide da punteros
    // válidos para ella (o quiere ver `EFAULT`, que no toca nada).
    unsafe {
        asm!(
            "syscall",
            inlateout("rax") numero => r,
            in("rdi") a[0], in("rsi") a[1], in("rdx") a[2],
            in("r10") a[3], in("r8") a[4], in("r9") a[5],
            lateout("rcx") _, lateout("r11") _,
            options(nostack),
        );
    }
    if (-4095..0).contains(&r) { Err(Errno(-r as i32)) } else { Ok(r as u64) }
}

pub fn ll0(n: u64) -> S {
    ll(n, [0; 6])
}
pub fn ll1(n: u64, a: u64) -> S {
    ll(n, [a, 0, 0, 0, 0, 0])
}
pub fn ll2(n: u64, a: u64, b: u64) -> S {
    ll(n, [a, b, 0, 0, 0, 0])
}
pub fn ll3(n: u64, a: u64, b: u64, c: u64) -> S {
    ll(n, [a, b, c, 0, 0, 0])
}
pub fn ll4(n: u64, a: u64, b: u64, c: u64, d: u64) -> S {
    ll(n, [a, b, c, d, 0, 0])
}

/// Termina el proceso entero.
pub fn salir(codigo: i32) -> ! {
    loop {
        // `exit_group` no vuelve.
        let _ = ll1(n::EXIT_GROUP, codigo as u64);
    }
}

// ---- Salida ----------------------------------------------------------------

/// Un renglón que se escribe de una vez, para que no se mezclen los de varios
/// procesos.
pub struct Renglon {
    pub b: [u8; 512],
    pub largo: usize,
}

impl Renglon {
    pub fn nuevo() -> Renglon {
        Renglon { b: [0; 512], largo: 0 }
    }

    pub fn como_bytes(&self) -> &[u8] {
        &self.b[..self.largo]
    }
}

impl Write for Renglon {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for &c in s.as_bytes() {
            // Lo que no cabe se corta: se deja sitio para el fin de renglón.
            if self.largo + 1 < self.b.len() {
                self.b[self.largo] = c;
                self.largo += 1;
            }
        }
        Ok(())
    }
}

pub fn decir_args(a: fmt::Arguments<'_>) {
    let mut r = Renglon::nuevo();
    // Escribir en un `Renglon` no falla.
    let _ = r.write_fmt(a);
    r.b[r.largo] = b'\n';
    // Si la salida no se puede escribir no hay dónde decirlo: queda el código.
    let _ = ll3(n::ESCRIBIR, 1, r.b.as_ptr() as u64, r.largo as u64 + 1);
}

/// La prueba falló y ya dijo por qué.
#[derive(Debug)]
pub struct Mal;

pub type R<T = ()> = Result<T, Mal>;

#[macro_export]
macro_rules! decir {
    ($($a:tt)*) => { $crate::sis::decir_args(format_args!($($a)*)) };
}

#[macro_export]
macro_rules! mal {
    ($($a:tt)*) => {{
        $crate::decir!($($a)*);
        return Err($crate::sis::Mal);
    }};
}

#[macro_export]
macro_rules! exigir {
    ($c:expr, $($a:tt)*) => {
        if !$c {
            $crate::mal!($($a)*);
        }
    };
}

pub trait Espera {
    /// Tiene que salir bien.
    fn en(self, que: &str) -> R<u64>;
    /// Tiene que dar ese error.
    fn da(self, esperado: i32, que: &str) -> R;
}

impl Espera for S {
    fn en(self, que: &str) -> R<u64> {
        self.map_err(|e| {
            decir!("{}: se esperaba que saliera bien y dio {}", que, e);
            Mal
        })
    }

    fn da(self, esperado: i32, que: &str) -> R {
        match self {
            Err(e) if e.0 == esperado => Ok(()),
            Err(e) => mal!("{}: se esperaba {} y dio {}", que, Errno(esperado), e),
            Ok(v) => mal!("{}: se esperaba {} y salió bien con {}", que, Errno(esperado), v),
        }
    }
}

// ---- Rutas y archivos ------------------------------------------------------

/// Una ruta terminada en cero.
pub struct Ruta {
    r: Renglon,
}

impl Ruta {
    pub fn de(a: fmt::Arguments<'_>) -> Ruta {
        let mut r = Renglon::nuevo();
        // Escribir en un `Renglon` no falla.
        let _ = r.write_fmt(a);
        r.b[r.largo] = 0;
        Ruta { r }
    }

    pub fn p(&self) -> u64 {
        self.r.b.as_ptr() as u64
    }

    pub fn bytes(&self) -> &[u8] {
        self.r.como_bytes()
    }
}

#[macro_export]
macro_rules! ruta {
    ($($a:tt)*) => { $crate::sis::Ruta::de(format_args!($($a)*)) };
}

pub fn abrir(ruta: &Ruta, banderas: u64, modo: u64) -> S {
    ll3(n::ABRIR, ruta.p(), banderas, modo)
}

pub fn cerrar(fd: u64, que: &str) -> R {
    ll1(n::CERRAR, fd).en(que).map(drop)
}

pub fn escribir(fd: u64, datos: &[u8]) -> S {
    ll3(n::ESCRIBIR, fd, datos.as_ptr() as u64, datos.len() as u64)
}

pub fn leer(fd: u64, destino: &mut [u8]) -> S {
    ll3(n::LEER, fd, destino.as_mut_ptr() as u64, destino.len() as u64)
}

pub fn tubo(banderas: u64) -> R<(u64, u64)> {
    let mut fds = [0i32; 2];
    ll2(n::PIPE2, fds.as_mut_ptr() as u64, banderas).en("pipe2")?;
    Ok((fds[0] as u64, fds[1] as u64))
}

// ---- Tiempo y espera -------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Tiempo {
    pub segundos: i64,
    pub nanosegundos: i64,
}

impl Tiempo {
    pub fn de_ms(ms: u64) -> Tiempo {
        Tiempo { segundos: (ms / 1000) as i64, nanosegundos: ((ms % 1000) * 1_000_000) as i64 }
    }
}

/// Milisegundos del reloj monotónico.
pub fn ahora_ms() -> u64 {
    let mut t = Tiempo::default();
    // Si fallara, la prueba de `clock_gettime` lo dice.
    let _ = ll2(n::CLOCK_GETTIME, 1, &mut t as *mut Tiempo as u64);
    (t.segundos as u64).wrapping_mul(1000).wrapping_add(t.nanosegundos as u64 / 1_000_000)
}

pub fn dormir(ms: u64) {
    let t = Tiempo::de_ms(ms);
    // Una señal solo la acorta.
    let _ = ll2(n::NANOSLEEP, &t as *const Tiempo as u64, 0);
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Sondeo {
    pub fd: i32,
    pub pide: i16,
    pub da: i16,
}

pub const POLLIN: i16 = 1;
pub const POLLOUT: i16 = 4;
pub const POLLHUP: i16 = 0x10;

/// `poll` de un descriptor: lo que pasó (0 si venció el plazo).
pub fn sondear(fd: u64, pide: i16, ms: u64) -> R<i16> {
    let mut s = Sondeo { fd: fd as i32, pide, da: 0 };
    let fin = ahora_ms() + ms;
    loop {
        let queda = fin.saturating_sub(ahora_ms());
        match ll3(n::POLL, &mut s as *mut Sondeo as u64, 1, queda) {
            Ok(_) => return Ok(s.da),
            Err(Errno(EINTR)) => {}
            Err(e) => mal!("poll del descriptor {}: se esperaba que saliera bien y dio {}", fd, e),
        }
    }
}

/// Lee lo que llegue antes de 5 s: ninguna lectura deja colgada la prueba.
pub fn leer_con_plazo(fd: u64, destino: &mut [u8], que: &str) -> R<usize> {
    let paso = sondear(fd, POLLIN, 5000)?;
    exigir!(paso != 0, "{}: se esperaban datos en 5 s y no llegó nada", que);
    Ok(leer(fd, destino).en(que)? as usize)
}

/// Lee hasta que aparezca `esperado` (a lo más 5 s por trozo).
pub fn esperar_texto(fd: u64, esperado: &[u8], que: &str) -> R {
    let mut junto = [0u8; 512];
    let mut n = 0;
    loop {
        if junto[..n].windows(esperado.len()).any(|v| v == esperado) {
            return Ok(());
        }
        if n == junto.len() {
            n = 0;
        }
        let paso = sondear(fd, POLLIN, 5000)?;
        if paso == 0 {
            mal!("{}: se esperaba «{}» en 5 s y llegó «{}»", que, texto(esperado), texto(&junto[..n]));
        }
        let leidos = leer(fd, &mut junto[n..]).en(que)? as usize;
        exigir!(leidos > 0, "{}: se esperaba «{}» y se cerró tras «{}»", que, texto(esperado), texto(&junto[..n]));
        n += leidos;
    }
}

/// Para escribir bytes en un mensaje.
pub fn texto(b: &[u8]) -> &str {
    core::str::from_utf8(b).unwrap_or("(no es UTF-8)")
}

/// El contenido de un archivo, hasta llenar `destino`.
pub fn leer_archivo<'a>(ruta: &Ruta, destino: &'a mut [u8]) -> R<&'a [u8]> {
    let fd = abrir(ruta, LECTURA, 0).en("abrir para leer")?;
    let mut n = 0;
    while n < destino.len() {
        let leidos = leer(fd, &mut destino[n..]).en("leer el archivo")? as usize;
        if leidos == 0 {
            break;
        }
        n += leidos;
    }
    cerrar(fd, "cerrar lo leído")?;
    Ok(&destino[..n])
}
