//! La puerta trasera de VMware: un `IN` a un puerto fijo que el anfitrión
//! intercepta, con los argumentos y el resultado en los registros. Solo pasan
//! las órdenes que usan los servicios de `ctl-buses-vmware`; el protocolo es de
//! ese módulo.

use comun::llamadas::Error;

use super::Tipo;

const MAGIA: u32 = 0x564D_5868;
const PUERTO: u32 = 0x5658;
const MAGIA_GLOBO: u32 = 0x456C_6D6F;
const PUERTO_GLOBO: u32 = 0x5670;
/// GETSELLENGTH, GETNEXTPIECE, SETSELLENGTH y SETNEXTPIECE (el portapapeles),
/// GETVERSION, MESSAGE (GuestRPC), ABSPOINTER_DATA, _STATUS y _COMMAND, GETHZ,
/// GETTIMEFULL y GETTIMEFULL_WITH_LAG. Ninguna toma memoria del huésped.
const ORDENES: [u32; 12] = [6, 7, 8, 9, 10, 30, 39, 40, 41, 45, 46, 55];
/// Las del globo: START, GET_TARGET, LOCK, UNLOCK y GUEST_ID.
const ORDEN_GLOBO_MAXIMA: u32 = 4;

/// `registros` es EAX, EBX, ECX, EDX, ESI, EDI; entran y salen. El número de
/// puerto, en DX, lo pone esta función según EAX.
pub fn puerta(registros: &mut [u32; 6]) -> Result<(), Error> {
    if super::tipo() != Tipo::Vmware {
        return Err(Error::NoSoportado);
    }
    let [mut a, b, mut c, d, mut si, mut di] = *registros;
    let orden = c & 0xFFFF;
    let puerto = match a {
        MAGIA if ORDENES.contains(&orden) => PUERTO,
        MAGIA_GLOBO if c <= ORDEN_GLOBO_MAXIMA => PUERTO_GLOBO,
        _ => return Err(Error::NoSoportado),
    };
    let mut d = (d & 0xFFFF_0000) | puerto;
    let mut b = u64::from(b);
    // SEGURIDAD: en VMware este `IN` lo atiende el anfitrión y solo cambia los
    // registros; ninguna de las órdenes permitidas toma memoria del huésped.
    // RBX está reservado por el compilador: se intercambia y se devuelve.
    unsafe {
        core::arch::asm!(
            "xchg rbx, {b}",
            "in eax, dx",
            "xchg rbx, {b}",
            b = inout(reg) b,
            inout("eax") a,
            inout("ecx") c,
            inout("edx") d,
            inout("esi") si,
            inout("edi") di,
            options(nostack, preserves_flags),
        );
    }
    *registros = [a, b as u32, c, d, si, di];
    Ok(())
}
