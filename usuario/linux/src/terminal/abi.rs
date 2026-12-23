//! Números y formas de `termios` y de las `ioctl` de terminal en x86_64.

/// `c_iflag`.
pub mod i {
    pub const PARMRK: u32 = 0o10;
    pub const ISTRIP: u32 = 0o40;
    pub const INLCR: u32 = 0o100;
    pub const IGNCR: u32 = 0o200;
    pub const ICRNL: u32 = 0o400;
    pub const IUCLC: u32 = 0o1000;
    pub const IXON: u32 = 0o2000;
    pub const IXANY: u32 = 0o4000;
    pub const IMAXBEL: u32 = 0o20000;
    pub const IUTF8: u32 = 0o40000;
}

/// `c_oflag`.
pub mod ob {
    pub const OPOST: u32 = 0o1;
    pub const OLCUC: u32 = 0o2;
    pub const ONLCR: u32 = 0o4;
    pub const OCRNL: u32 = 0o10;
    pub const ONOCR: u32 = 0o20;
    pub const ONLRET: u32 = 0o40;
    pub const TABDLY: u32 = 0o14000;
    pub const XTABS: u32 = 0o14000;
}

/// `c_cflag`.
pub mod c {
    pub const CBAUD: u32 = 0o10017;
    pub const BOTHER: u32 = 0o10000;
    pub const B38400: u32 = 0o17;
    pub const CS8: u32 = 0o60;
    pub const CREAD: u32 = 0o200;
}

/// `c_lflag`.
pub mod l {
    pub const ISIG: u32 = 0o1;
    pub const ICANON: u32 = 0o2;
    pub const ECHO: u32 = 0o10;
    pub const ECHOE: u32 = 0o20;
    pub const ECHOK: u32 = 0o40;
    pub const ECHONL: u32 = 0o100;
    pub const NOFLSH: u32 = 0o200;
    pub const TOSTOP: u32 = 0o400;
    pub const ECHOCTL: u32 = 0o1000;
    pub const ECHOPRT: u32 = 0o2000;
    pub const ECHOKE: u32 = 0o4000;
    pub const IEXTEN: u32 = 0o100000;
    pub const EXTPROC: u32 = 0o200000;
}

/// Posiciones de `c_cc`.
pub mod cc {
    pub const INTR: usize = 0;
    pub const QUIT: usize = 1;
    pub const ERASE: usize = 2;
    pub const KILL: usize = 3;
    pub const EOF: usize = 4;
    pub const TIME: usize = 5;
    pub const MIN: usize = 6;
    pub const START: usize = 8;
    pub const STOP: usize = 9;
    pub const SUSP: usize = 10;
    pub const EOL: usize = 11;
    pub const REPRINT: usize = 12;
    pub const WERASE: usize = 14;
    pub const LNEXT: usize = 15;
    pub const EOL2: usize = 16;
}

/// Números de `ioctl`.
pub mod orden {
    macro_rules! ordenes { ($($n:ident = $v:expr;)*) => { $(pub const $n: u32 = $v;)* } }
    ordenes! {
        TCGETS = 0x5401; TCSETS = 0x5402; TCSETSW = 0x5403; TCSETSF = 0x5404; TCGETA = 0x5405; TCSETA = 0x5406;
        TCSETAW = 0x5407; TCSETAF = 0x5408; TCSBRK = 0x5409; TCXONC = 0x540a; TCFLSH = 0x540b; TIOCEXCL = 0x540c;
        TIOCNXCL = 0x540d; TIOCSCTTY = 0x540e; TIOCGPGRP = 0x540f; TIOCSPGRP = 0x5410; TIOCOUTQ = 0x5411;
        TIOCSTI = 0x5412; TIOCGWINSZ = 0x5413; TIOCSWINSZ = 0x5414; FIONREAD = 0x541b; TIOCCONS = 0x541d;
        TIOCPKT = 0x5420; TIOCNOTTY = 0x5422; TIOCSETD = 0x5423; TIOCGETD = 0x5424; TCSBRKP = 0x5425;
        TIOCSBRK = 0x5427; TIOCCBRK = 0x5428; TIOCGSID = 0x5429; TIOCVHANGUP = 0x5437; TIOCGPTPEER = 0x5441;
        TCGETS2 = 0x802c_542a; TCSETS2 = 0x402c_542b; TCSETSW2 = 0x402c_542c; TCSETSF2 = 0x402c_542d;
        TIOCGPTN = 0x8004_5430; TIOCSPTLCK = 0x4004_5431; TIOCGDEV = 0x8004_5432; TIOCSIG = 0x4004_5436;
        TIOCGPKT = 0x8004_5438; TIOCGPTLCK = 0x8004_5439; TIOCGEXCL = 0x8004_5440;
    }
}

/// Bits del primer byte en modo paquete.
pub const PAQUETE_LECTURA: u8 = 1;
pub const PAQUETE_ESCRITURA: u8 = 2;
pub const PAQUETE_PARADA: u8 = 4;
pub const PAQUETE_SIGUE: u8 = 8;
pub const PAQUETE_SIN_PARADA: u8 = 16;
pub const PAQUETE_CON_PARADA: u8 = 32;
pub const PAQUETE_AJUSTES: u8 = 64;

/// Velocidades de los códigos `B*`: `0..=15` y, con `CBAUDEX`, `0o10001..`.
const VELOCIDADES: [u32; 16] = [0, 50, 75, 110, 134, 150, 200, 300, 600, 1200, 1800, 2400, 4800, 9600, 19200, 38400];
const RAPIDAS: [u32; 15] = [
    57600, 115200, 230400, 460800, 500000, 576000, 921600, 1000000, 1152000, 1500000, 2000000, 2500000, 3000000,
    3500000, 4000000,
];

#[derive(Clone, Copy)]
pub struct Termios {
    pub entrada: u32,
    pub salida: u32,
    pub control: u32,
    pub local: u32,
    pub disciplina: u8,
    pub cc: [u8; 19],
    pub velocidades: [u32; 2],
}

fn palabra(b: &[u8], n: usize) -> u32 {
    u32::from_le_bytes([b[n * 4], b[n * 4 + 1], b[n * 4 + 2], b[n * 4 + 3]])
}

impl Termios {
    pub fn de_fabrica() -> Termios {
        let mut v = [0u8; 19];
        for (k, b) in [
            (cc::INTR, 3),
            (cc::QUIT, 28),
            (cc::ERASE, 127),
            (cc::KILL, 21),
            (cc::EOF, 4),
            (cc::MIN, 1),
            (cc::START, 17),
            (cc::STOP, 19),
            (cc::SUSP, 26),
            (cc::REPRINT, 18),
            (13, 15),
            (cc::WERASE, 23),
            (cc::LNEXT, 22),
        ] {
            v[k] = b;
        }
        Termios {
            entrada: i::ICRNL | i::IXON | i::IUTF8,
            salida: ob::OPOST | ob::ONLCR,
            control: c::B38400 | c::CS8 | c::CREAD,
            local: l::ISIG | l::ICANON | l::ECHO | l::ECHOE | l::ECHOK | l::ECHOCTL | l::ECHOKE | l::IEXTEN,
            disciplina: 0,
            cc: v,
            velocidades: [38400, 38400],
        }
    }

    /// `struct termios` del núcleo: 36 bytes.
    pub fn a_termios(&self) -> [u8; 36] {
        let mut b = [0u8; 36];
        for (n, v) in [self.entrada, self.salida, self.control, self.local].into_iter().enumerate() {
            b[n * 4..n * 4 + 4].copy_from_slice(&v.to_le_bytes());
        }
        b[16] = self.disciplina;
        b[17..].copy_from_slice(&self.cc);
        b
    }

    pub fn a_termios2(&self) -> [u8; 44] {
        let mut b = [0u8; 44];
        b[..36].copy_from_slice(&self.a_termios());
        b[36..40].copy_from_slice(&self.velocidades[0].to_le_bytes());
        b[40..].copy_from_slice(&self.velocidades[1].to_le_bytes());
        b
    }

    /// `struct termio`: los 16 bits bajos de cada bandera y 8 de `c_cc`.
    pub fn a_termio(&self) -> [u8; 18] {
        let mut b = [0u8; 18];
        for (n, v) in [self.entrada, self.salida, self.control, self.local].into_iter().enumerate() {
            b[n * 2..n * 2 + 2].copy_from_slice(&(v as u16).to_le_bytes());
        }
        b[8] = self.disciplina;
        b[9..17].copy_from_slice(&self.cc[..8]);
        b
    }

    fn velocidad(control: u32) -> Option<u32> {
        let codigo = (control & c::CBAUD) as usize;
        if codigo < 16 {
            VELOCIDADES.get(codigo).copied()
        } else {
            RAPIDAS.get((codigo & 0o17).checked_sub(1)?).copied()
        }
    }

    pub fn con_termios(&self, b: &[u8; 36]) -> Termios {
        let mut v = [0u8; 19];
        v.copy_from_slice(&b[17..]);
        let control = palabra(b, 2);
        let velocidad = Termios::velocidad(control).unwrap_or(self.velocidades[1]);
        Termios {
            entrada: palabra(b, 0),
            salida: palabra(b, 1),
            control,
            local: palabra(b, 3),
            disciplina: b[16],
            cc: v,
            velocidades: [velocidad; 2],
        }
    }

    pub fn con_termios2(&self, b: &[u8; 44]) -> Termios {
        let mut base = [0u8; 36];
        base.copy_from_slice(&b[..36]);
        let mut t = self.con_termios(&base);
        if t.control & c::CBAUD == c::BOTHER {
            t.velocidades = [palabra(b, 9), palabra(b, 10)];
        }
        t
    }

    pub fn con_termio(&self, b: &[u8; 18]) -> Termios {
        let mut t = *self;
        let corta = |n: usize, antes: u32| antes & !0xffff | u32::from(u16::from_le_bytes([b[n * 2], b[n * 2 + 1]]));
        (t.entrada, t.salida) = (corta(0, t.entrada), corta(1, t.salida));
        (t.control, t.local) = (corta(2, t.control), corta(3, t.local));
        t.disciplina = b[8];
        t.cc[..8].copy_from_slice(&b[9..17]);
        t
    }
}
