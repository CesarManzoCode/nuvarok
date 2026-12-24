//! Errores que ven los programas de Linux (números de su ABI) y los internos
//! con que una llamada pide repetirse.

use biblioteca::Error;
use comun::archivos::ErrorArchivos;

/// Un número de error de Linux, positivo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Errno(pub i32);

/// Lo que devuelve una llamada atendida.
pub type Res<T = i64> = Result<T, Errno>;

macro_rules! errores {
    ($($n:ident = $v:expr;)*) => {
        impl Errno {
            $(pub const $n: Errno = Errno($v);)*

            /// Nombre, para mostrarlo.
            pub fn nombre(self) -> &'static str {
                match self.0 {
                    $($v => stringify!($n),)*
                    _ => "errno desconocido",
                }
            }
        }
    };
}

errores! {
    EPERM = 1; ENOENT = 2; ESRCH = 3; EINTR = 4; EIO = 5; ENXIO = 6; E2BIG = 7;
    ENOEXEC = 8; EBADF = 9; ECHILD = 10; EAGAIN = 11; ENOMEM = 12; EACCES = 13;
    EFAULT = 14; ENOTBLK = 15; EBUSY = 16; EEXIST = 17; EXDEV = 18; ENODEV = 19;
    ENOTDIR = 20; EISDIR = 21; EINVAL = 22; ENFILE = 23; EMFILE = 24; ENOTTY = 25;
    ETXTBSY = 26; EFBIG = 27; ENOSPC = 28; ESPIPE = 29; EROFS = 30; EMLINK = 31;
    EPIPE = 32; EDOM = 33; ERANGE = 34; EDEADLK = 35; ENAMETOOLONG = 36;
    ENOLCK = 37; ENOSYS = 38; ENOTEMPTY = 39; ELOOP = 40; ENOMSG = 42; EIDRM = 43;
    ENODATA = 61; ETIME = 62; ENOLINK = 67; EPROTO = 71; EBADMSG = 74; EOVERFLOW = 75;
    EBADFD = 77;
    EILSEQ = 84; EUSERS = 87; ENOTSOCK = 88; EDESTADDRREQ = 89; EMSGSIZE = 90;
    EPROTOTYPE = 91; ENOPROTOOPT = 92; EPROTONOSUPPORT = 93; ESOCKTNOSUPPORT = 94;
    EOPNOTSUPP = 95; EPFNOSUPPORT = 96; EAFNOSUPPORT = 97; EADDRINUSE = 98;
    EADDRNOTAVAIL = 99; ENETDOWN = 100; ENETUNREACH = 101; ENETRESET = 102;
    ECONNABORTED = 103; ECONNRESET = 104; ENOBUFS = 105; EISCONN = 106; ENOTCONN = 107;
    ESHUTDOWN = 108; ETOOMANYREFS = 109; ETIMEDOUT = 110; ECONNREFUSED = 111;
    EHOSTDOWN = 112; EHOSTUNREACH = 113; EALREADY = 114; EINPROGRESS = 115; ESTALE = 116;
    EDQUOT = 122; ECANCELED = 125; ENOKEY = 126; EOWNERDEAD = 130; ENOTRECOVERABLE = 131;

    // Internos: nunca llegan al programa. Una señal cortó la llamada.
    // El manejador con SA_RESTART la repite; sin él, EINTR.
    REINICIAR = 512;
    // Se repite aunque haya manejador.
    REINICIAR_SIEMPRE = 513;
    // Se repite solo si no hubo manejador; si lo hubo, EINTR.
    REINICIAR_SIN_MANEJADOR = 514;
    // Como el anterior, con lo que falta guardado en `Hilo::reinicio`
    // (`restart_syscall`).
    REINICIAR_BLOQUE = 516;
}

impl From<Error> for Errno {
    fn from(e: Error) -> Errno {
        match e {
            Error::SinMemoria => Errno::ENOMEM,
            Error::DireccionInvalida => Errno::EFAULT,
            Error::Interrumpido => Errno::EINTR,
            Error::PlazoVencido => Errno::ETIMEDOUT,
            Error::DebeEsperar => Errno::EAGAIN,
            Error::NoEncontrado => Errno::ENOENT,
            Error::ArgumentoInvalido | Error::FueraDeRango | Error::FormatoInvalido => Errno::EINVAL,
            _ => Errno::EIO,
        }
    }
}

impl From<ErrorArchivos> for Errno {
    fn from(e: ErrorArchivos) -> Errno {
        crate::archivos::reales::errno_de(&e)
    }
}
