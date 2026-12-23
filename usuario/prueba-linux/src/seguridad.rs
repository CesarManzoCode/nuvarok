//! `prctl` y `seccomp`.

use crate::sis::{self, Espera, R, n};
use crate::{decir, exigir, hijos, senal};

const PR_SET_PDEATHSIG: u64 = 1;
const PR_GET_PDEATHSIG: u64 = 2;
const PR_GET_DUMPABLE: u64 = 3;
const PR_SET_DUMPABLE: u64 = 4;
const PR_SET_NAME: u64 = 15;
const PR_GET_NAME: u64 = 16;
const PR_GET_SECCOMP: u64 = 21;
const PR_SET_NO_NEW_PRIVS: u64 = 38;
const PR_GET_NO_NEW_PRIVS: u64 = 39;

#[repr(C)]
#[derive(Clone, Copy)]
struct Instruccion {
    codigo: u16,
    si: u8,
    no: u8,
    k: u32,
}

#[repr(C)]
struct Filtro {
    largo: u16,
    instrucciones: *const Instruccion,
}

const CARGAR: u16 = 0x20;
const SI_IGUAL: u16 = 0x15;
const DEVOLVER: u16 = 0x06;
const PERMITIR: u32 = 0x7fff_0000;
const CON_ERRNO: u32 = 0x0005_0000;
const MATAR: u32 = 0x8000_0000;
const ARQUITECTURA: u32 = 0xc000_003e;

const fn i(codigo: u16, si: u8, no: u8, k: u32) -> Instruccion {
    Instruccion { codigo, si, no, k }
}

/// `getppid` da `EACCES`, `getpgrp` mata el proceso, lo demás pasa.
static PROGRAMA: [Instruccion; 9] = [
    i(CARGAR, 0, 0, 4),
    i(SI_IGUAL, 1, 0, ARQUITECTURA),
    i(DEVOLVER, 0, 0, MATAR),
    i(CARGAR, 0, 0, 0),
    i(SI_IGUAL, 0, 1, 110),
    i(DEVOLVER, 0, 0, CON_ERRNO | 13),
    i(SI_IGUAL, 0, 1, 111),
    i(DEVOLVER, 0, 0, MATAR),
    i(DEVOLVER, 0, 0, PERMITIR),
];

fn prctl(opcion: u64, a: u64) -> sis::S {
    sis::ll2(n::PRCTL, opcion, a)
}

fn instalar() -> sis::S {
    let f = Filtro { largo: PROGRAMA.len() as u16, instrucciones: PROGRAMA.as_ptr() };
    sis::ll3(n::SECCOMP, 1, 0, &f as *const Filtro as u64)
}

pub fn seguridad() -> R {
    decir!("paso: prctl");
    prctl(PR_SET_NAME, c"nombre-largo-de-mas-de-quince".as_ptr() as u64).en("PR_SET_NAME")?;
    let mut nombre = [0u8; 16];
    prctl(PR_GET_NAME, nombre.as_mut_ptr() as u64).en("PR_GET_NAME")?;
    exigir!(&nombre == b"nombre-largo-de\0", "PR_GET_NAME: se esperaban 15 letras y es «{}»", sis::texto(&nombre));
    prctl(PR_SET_PDEATHSIG, senal::TERM as u64).en("PR_SET_PDEATHSIG")?;
    let mut s = 0i32;
    prctl(PR_GET_PDEATHSIG, &mut s as *mut i32 as u64).en("PR_GET_PDEATHSIG")?;
    exigir!(s == senal::TERM, "PR_GET_PDEATHSIG: {}", s);
    prctl(PR_SET_PDEATHSIG, 0).en("quitar PDEATHSIG")?;
    prctl(PR_SET_DUMPABLE, 0).en("PR_SET_DUMPABLE")?;
    let d = prctl(PR_GET_DUMPABLE, 0).en("PR_GET_DUMPABLE")?;
    exigir!(d == 0, "PR_GET_DUMPABLE: se esperaba 0 y da {}", d);
    prctl(PR_SET_DUMPABLE, 1).en("PR_SET_DUMPABLE")?;
    prctl(0x7fff, 0).da(sis::EINVAL, "una opción de prctl que no hay")?;

    decir!("paso: seccomp");
    let hijo = hijos::bifurcar(|| {
        if sis::ll0(n::GETEUID).en("geteuid")? != 0 && prctl(PR_GET_NO_NEW_PRIVS, 0) == Ok(0) {
            instalar().da(sis::EACCES, "seccomp sin no_new_privs")?;
        }
        sis::ll(n::PRCTL, [PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0, 0]).en("PR_SET_NO_NEW_PRIVS")?;
        let v = prctl(PR_GET_NO_NEW_PRIVS, 0).en("PR_GET_NO_NEW_PRIVS")?;
        exigir!(v == 1, "PR_GET_NO_NEW_PRIVS: {}", v);
        instalar().en("seccomp(SECCOMP_SET_MODE_FILTER)")?;
        let modo = prctl(PR_GET_SECCOMP, 0).en("PR_GET_SECCOMP")?;
        exigir!(modo == 2, "PR_GET_SECCOMP: se esperaba 2 y da {}", modo);
        sis::ll0(n::GETPPID).da(sis::EACCES, "getppid filtrada con SECCOMP_RET_ERRNO")?;
        let nieto = hijos::bifurcar(|| sis::ll0(n::GETPPID).da(sis::EACCES, "el filtro heredado por fork"))?;
        hijos::esperar_que(nieto, 0, hijos::SALIO_BIEN, "el nieto filtrado")?;
        let muere = hijos::bifurcar(|| {
            let r = sis::ll0(n::GETPGRP);
            decir!("getpgrp filtrada con KILL_PROCESS volvió (bien: {})", r.is_ok());
            Err(sis::Mal)
        })?;
        hijos::esperar_que(muere, 0, hijos::matado(senal::SYS), "SECCOMP_RET_KILL_PROCESS")
    })?;
    hijos::esperar_que(hijo, 0, hijos::SALIO_BIEN, "el hijo filtrado")?;
    sis::ll0(n::GETPPID).en("getppid en el padre, que no tiene filtro")?;
    Ok(())
}
