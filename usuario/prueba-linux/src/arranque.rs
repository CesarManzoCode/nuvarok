//! Lo primero: llamadas sencillas, la pila inicial y cómo se cargó el programa.

use core::hint::black_box;

use crate::sis::{self, Errno, Espera, R, n};
use crate::{Arranque, decir, exigir, mal, memoria};

#[repr(C)]
struct Uname {
    campos: [[u8; 65]; 6],
}

fn campo(c: &[u8; 65]) -> &str {
    let fin = c.iter().position(|b| *b == 0).unwrap_or(c.len());
    sis::texto(&c[..fin])
}

pub fn basicas() -> R {
    decir!("paso: write");
    let escritos = sis::escribir(1, b"hola desde Linux\n").en("write a la salida")?;
    exigir!(escritos == 17, "write de 17 bytes: se esperaban 17 y devolvió {}", escritos);
    sis::escribir(999, b"x").da(sis::EBADF, "write a un descriptor que no está")?;
    sis::ll3(n::ESCRIBIR, 1, 1, 1).da(sis::EFAULT, "write desde la dirección 1")?;
    sis::ll0(1000).da(sis::ENOSYS, "la llamada 1000")?;

    decir!("paso: uname y getpid");
    let mut u = Uname { campos: [[0; 65]; 6] };
    sis::ll1(n::UNAME, &mut u as *mut Uname as u64).en("uname")?;
    let [sistema, equipo, version, _, maquina, _] = &u.campos;
    exigir!(campo(sistema) == "Linux", "uname: se esperaba el sistema «Linux» y dio «{}»", campo(sistema));
    exigir!(campo(maquina) == "x86_64", "uname: se esperaba la máquina «x86_64» y dio «{}»", campo(maquina));
    exigir!(!campo(equipo).is_empty(), "uname: el nombre del equipo vino vacío");
    let mayor = campo(version).split('.').next().and_then(|v| v.parse::<u32>().ok()).unwrap_or(0);
    exigir!(mayor >= 5, "uname: se esperaba una versión 5 o mayor y dio «{}»", campo(version));
    let pid = sis::ll0(n::GETPID).en("getpid")?;
    let tid = sis::ll0(n::GETTID).en("gettid")?;
    exigir!(pid > 0 && pid == tid, "getpid y gettid del primer hilo: se esperaban iguales y dieron {} y {}", pid, tid);

    decir!("paso: clock_gettime");
    let antes = sis::ahora_ms();
    sis::dormir(30);
    let tardo = sis::ahora_ms() - antes;
    exigir!((30..2000).contains(&tardo), "dormir 30 ms: se esperaba de 30 a 2000 ms y pasaron {}", tardo);
    let mut pared = sis::Tiempo::default();
    sis::ll2(n::CLOCK_GETTIME, 0, &mut pared as *mut sis::Tiempo as u64).en("clock_gettime(REALTIME)")?;
    exigir!(pared.segundos > 1_700_000_000, "reloj de pared: se esperaba después de 2023 y dio {}", pared.segundos);
    sis::ll2(n::CLOCK_GETTIME, 999, &mut pared as *mut sis::Tiempo as u64).da(sis::EINVAL, "clock_gettime de un reloj que no hay")?;
    Ok(())
}

pub const AT_PHDR: u64 = 3;
const AT_PHENT: u64 = 4;
const AT_PHNUM: u64 = 5;
const AT_PAGESZ: u64 = 6;
const AT_ENTRY: u64 = 9;
const AT_UID: u64 = 11;
const AT_CLKTCK: u64 = 17;
const AT_SECURE: u64 = 23;
const AT_RANDOM: u64 = 25;
const AT_EXECFN: u64 = 31;

fn aux(a: &Arranque, clave: u64, que: &str) -> R<u64> {
    match a.auxiliar(clave) {
        Some(v) => Ok(v),
        None => mal!("el vector auxiliar no trae {}", que),
    }
}

fn entrada() -> u64 {
    crate::_start as *const () as u64
}

/// `argv`, `envp` y el vector auxiliar, con lo que manda `inicio`.
pub fn arranque(a: &Arranque) -> R {
    exigir!(a.pila() % 16 == 0, "la pila al arrancar: se esperaba alineada a 16 y es {:#x}", a.pila());
    exigir!(a.cuantos() == 4, "argc: se esperaba 4 y es {}", a.cuantos());
    let nombre = a.argumento(0).unwrap_or(b"");
    exigir!(nombre.windows(12).any(|v| v == b"prueba-linux"), "argv[0]: se esperaba prueba-linux y es «{}»", sis::texto(nombre));
    exigir!(a.argumento(2) == Some(b"uno"), "argv[2]: se esperaba «uno» y es «{}»", sis::texto(a.argumento(2).unwrap_or(b"")));
    exigir!(a.argumento(3) == Some(b"dos tres"), "argv[3]: se esperaba «dos tres» y es «{}»", sis::texto(a.argumento(3).unwrap_or(b"")));
    for (variable, valor) in [("NUVAROK_PRUEBA", Some("si")), ("PATH", Some("/bin")), ("HOME", None), ("USER", None), ("TERM", None)] {
        let hallada = a.variables().find_map(|v| v.strip_prefix(variable.as_bytes())?.strip_prefix(b"="));
        let Some(hallada) = hallada else { mal!("envp no trae {}", variable) };
        if let Some(valor) = valor {
            exigir!(hallada == valor.as_bytes(), "{}: se esperaba «{}» y vale «{}»", variable, valor, sis::texto(hallada));
        }
    }

    let pagina = aux(a, AT_PAGESZ, "AT_PAGESZ")?;
    exigir!(pagina == 4096, "AT_PAGESZ: se esperaba 4096 y es {}", pagina);
    exigir!(aux(a, AT_CLKTCK, "AT_CLKTCK")? == 100, "AT_CLKTCK: se esperaba 100");
    exigir!(aux(a, AT_SECURE, "AT_SECURE")? == 0, "AT_SECURE: se esperaba 0");
    let uid = sis::ll0(n::GETUID).en("getuid")?;
    let en_aux = aux(a, AT_UID, "AT_UID")?;
    exigir!(uid == en_aux, "AT_UID es {} y getuid da {}", en_aux, uid);
    let e = aux(a, AT_ENTRY, "AT_ENTRY")?;
    exigir!(e == entrada(), "AT_ENTRY: se esperaba {:#x} (_start) y es {:#x}", entrada(), e);
    let azar = aux(a, AT_RANDOM, "AT_RANDOM")?;
    // SEGURIDAD: el núcleo pone ahí 16 bytes.
    let azar = unsafe { core::ptr::read_unaligned(azar as *const [u8; 16]) };
    exigir!(azar != [0; 16], "AT_RANDOM: se esperaban 16 bytes al azar y son ceros");
    let execfn = crate::cadena(aux(a, AT_EXECFN, "AT_EXECFN")?);
    exigir!(execfn.ends_with(b"prueba-linux") || execfn.ends_with(b"prueba-linux-pie"), "AT_EXECFN es «{}»", sis::texto(execfn));
    cabeceras(a)?;
    Ok(())
}

/// La tabla de segmentos que dice el vector auxiliar describe este programa.
fn cabeceras(a: &Arranque) -> R {
    let tabla = aux(a, AT_PHDR, "AT_PHDR")?;
    let cuantas = aux(a, AT_PHNUM, "AT_PHNUM")?;
    exigir!(aux(a, AT_PHENT, "AT_PHENT")? == 56, "AT_PHENT: se esperaba 56");
    exigir!((2..64).contains(&cuantas), "AT_PHNUM: {} segmentos", cuantas);
    let pie = entrada() >= 0x1000_0000;
    for i in 0..cuantas {
        // SEGURIDAD: la tabla tiene `AT_PHNUM` entradas de 56 bytes.
        let p = unsafe { core::ptr::read_unaligned((tabla + i * 56) as *const [u64; 7]) };
        let (tipo, banderas, direccion, largo) = (p[0] as u32, (p[0] >> 32) as u32, p[2], p[5]);
        // El código: un `PT_LOAD` ejecutable que contiene `_start`.
        let salto = if pie { (tabla - 64) & !0xfff } else { 0 };
        if tipo == 1 && banderas & 1 != 0 && (salto + direccion..salto + direccion + largo).contains(&entrada()) {
            return Ok(());
        }
    }
    mal!("ningún segmento ejecutable de AT_PHDR contiene _start ({:#x})", entrada())
}

static CON_VALOR: [u64; 4] = [1, 2, 3, 0x1122_3344_5566_7788];
/// Punteros que el programa independiente solo tiene bien si se reubicó.
static NOMBRES: [&str; 3] = ["uno", "dos", "tres"];
static mut CEROS: [u8; 200_000] = [0; 200_000];

/// El ELF quedó como se enlazó: datos, ceros, reubicaciones y permisos.
pub fn carga(a: &Arranque) -> R {
    let pie = a.argumento(0).is_some_and(|n| n.ends_with(b"-pie"));
    let e = entrada();
    if pie {
        exigir!(e >= 0x1000_0000, "programa independiente: se esperaba cargado en una base al azar y _start está en {:#x}", e);
    } else {
        exigir!((0x40_0000..0x50_0000).contains(&e), "programa fijo: se esperaba en 0x400000 y _start está en {:#x}", e);
    }
    exigir!(black_box(&CON_VALOR)[3] == 0x1122_3344_5566_7788, "los datos con valor no llegaron");
    let nombres = black_box(&NOMBRES);
    exigir!(nombres.iter().map(|n| n.len()).sum::<usize>() == 10 && nombres[2] == "tres", "las cadenas apuntadas no son las que se enlazaron");
    // SEGURIDAD: solo este hilo toca `CEROS`.
    let ceros = unsafe { &mut *(&raw mut CEROS) };
    let sucios = black_box(&*ceros).iter().filter(|b| **b != 0).count();
    exigir!(sucios == 0, "bss: se esperaban 200000 ceros y {} bytes no lo son", sucios);
    ceros[199_999] = 7;
    exigir!(black_box(&*ceros)[199_999] == 7, "bss no se pudo escribir");

    memoria::atender_fallos()?;
    for (que, direccion) in [("el código", e), ("los datos de solo lectura", NOMBRES[0].as_ptr() as u64)] {
        memoria::debe_fallar_al_escribir(direccion, memoria::SEGV_ACCESO, que)?;
    }
    Ok(())
}

/// Corre como intérprete de `/bin/guion`: `argv` es intérprete, argumento del
/// `#!`, ruta del guion y sus argumentos.
pub fn guion(a: &Arranque) -> R {
    exigir!(a.cuantos() == 5, "guion: se esperaban 5 argumentos y son {}", a.cuantos());
    for (i, esperado) in [(0, "/bin/prueba-linux"), (2, "/bin/guion"), (3, "alfa"), (4, "beta gama")] {
        let hay = a.argumento(i).unwrap_or(b"");
        exigir!(hay == esperado.as_bytes(), "guion: argv[{}] se esperaba «{}» y es «{}»", i, esperado, sis::texto(hay));
    }
    match sis::abrir(&crate::ruta!("/bin/guion"), sis::LECTURA, 0) {
        Ok(fd) => sis::cerrar(fd, "cerrar el guion"),
        Err(Errno(e)) => mal!("el guion no se puede abrir: {}", Errno(e)),
    }
}
