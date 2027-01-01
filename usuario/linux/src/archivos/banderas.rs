//! `lsattr` y `chattr`: `FS_IOC_{GET,SET}FLAGS` y `FS_IOC_FS{GET,SET}XATTR`.

use crate::archivos::reales::{Manija, errno};
use crate::errno::{Errno, Res};
use crate::hilo::Hilo;
use crate::usuario;

const GETFLAGS: u32 = 0x8008_6601;
const SETFLAGS: u32 = 0x4008_6602;
const GETFLAGS32: u32 = 0x8004_6601;
const SETFLAGS32: u32 = 0x4004_6602;
const FSGETXATTR: u32 = 0x801C_581F;
const FSSETXATTR: u32 = 0x401C_5820;

const CAP_LINUX_IMMUTABLE: u32 = 9;
/// Inmutable y solo agregar.
const PROTEGIDAS: u32 = 0x10 | 0x20;

/// Cada bandera del nodo y su `FS_XFLAG_*`.
const XFLAGS: [(u32, u32); 7] = [
    (0x10, 0x8),           // inmutable
    (0x20, 0x10),          // solo agregar
    (0x08, 0x20),          // sincrónico
    (0x80, 0x40),          // sin tiempo de acceso
    (0x40, 0x80),          // no volcar
    (0x2000_0000, 0x200),  // hereda el proyecto
    (0x0200_0000, 0x8000), // DAX
];

fn en_xflags(banderas: u32) -> u32 {
    XFLAGS.iter().filter(|(b, _)| banderas & b != 0).fold(0, |x, (_, f)| x | f)
}

pub fn control(h: &Hilo, manija: &Manija, orden: u32, argumento: u64) -> Res {
    if !matches!(orden, GETFLAGS | SETFLAGS | GETFLAGS32 | SETFLAGS32 | FSGETXATTR | FSSETXATTR) {
        return Err(Errno::ENOTTY);
    }
    // Con la credencial de quien llama, no la de quien abrió.
    let c = h.credenciales();
    let id = manija.numero_en(&c).ok_or(Errno::EACCES)?;
    let archivo = c.archivos.prestar(id);
    // Un formato sin banderas contesta como en Linux.
    let (banderas, proyecto) = match archivo.banderas().map_err(errno) {
        Err(Errno::EOPNOTSUPP) => return Err(Errno::ENOTTY),
        r => r?,
    };
    let fijar = |nuevas: u32| {
        if (nuevas ^ banderas) & PROTEGIDAS != 0 && !c.puede(CAP_LINUX_IMMUTABLE) {
            return Err(Errno::EPERM);
        }
        archivo.fijar_banderas(nuevas).map_err(errno)
    };
    match orden {
        GETFLAGS | GETFLAGS32 => usuario::escribir(argumento, &(banderas as i32))?,
        SETFLAGS | SETFLAGS32 => fijar(usuario::leer::<i32>(argumento)? as u32)?,
        // `struct fsxattr`: xflags, extsize, nextents, projid, cowextsize y relleno.
        FSGETXATTR => usuario::escribir(argumento, &[en_xflags(banderas), 0, 0, proyecto, 0, 0, 0])?,
        _ => {
            let [xflags, extsize, _, projid, cowextsize, _, _]: [u32; 7] = usuario::leer(argumento)?;
            let pedidas = XFLAGS.iter().fold(banderas, |n, &(b, f)| if xflags & f != 0 { n | b } else { n & !b });
            // Lo que no se guarda no se acepta.
            if extsize != 0 || cowextsize != 0 || projid != proyecto || xflags & !XFLAGS.iter().fold(0, |x, (_, f)| x | f) != 0 {
                return Err(Errno::EOPNOTSUPP);
            }
            fijar(pedidas)?;
        }
    }
    Ok(0)
}
