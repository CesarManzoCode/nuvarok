//! Archivos en memoria (`/tmp`) y lo que `/proc/self` cuenta del programa.

use crate::memoria::{self, MAP_COMPARTIDO};
use crate::sis::{self, Espera, R, Ruta, n};
use crate::{Arranque, decir, exigir, hijos, mal, ruta};

#[repr(C)]
#[derive(Default)]
struct Estado {
    aparato: u64,
    nodo: u64,
    enlaces: u64,
    modo: u32,
    uid: u32,
    gid: u32,
    relleno: u32,
    aparato_propio: u64,
    tamano: i64,
    tamano_bloque: i64,
    bloques: i64,
    tiempos: [i64; 6],
    reserva: [i64; 3],
}

fn estado(numero: u64, a: u64, que: &str) -> R<Estado> {
    let mut e = Estado::default();
    sis::ll2(numero, a, &mut e as *mut Estado as u64).en(que)?;
    Ok(e)
}

/// Si el directorio `ruta` lista una entrada `nombre`.
fn lista(ruta: &Ruta, nombre: &[u8]) -> R<bool> {
    let fd = sis::abrir(ruta, sis::LECTURA | sis::DIRECTORIO, 0).en("abrir la carpeta")?;
    let mut b = [0u8; 1024];
    let mut hay = false;
    loop {
        let k = sis::ll3(n::GETDENTS64, fd, b.as_mut_ptr() as u64, b.len() as u64).en("getdents64")? as usize;
        if k == 0 {
            break;
        }
        let mut i = 0;
        // Cada entrada: nodo, desplazamiento, largo (u16), tipo y nombre.
        while i + 19 < k {
            let largo = usize::from(u16::from_le_bytes([b[i + 16], b[i + 17]]));
            exigir!(largo >= 20 && i + largo <= k, "getdents64: una entrada de largo {}", largo);
            let n_ = &b[i + 19..i + largo];
            let fin = n_.iter().position(|c| *c == 0).unwrap_or(n_.len());
            hay |= &n_[..fin] == nombre;
            i += largo;
        }
    }
    sis::cerrar(fd, "cerrar la carpeta")?;
    Ok(hay)
}

fn contiene(ruta: &Ruta, esperado: &[u8]) -> R {
    let mut b = [0u8; 256];
    let hay = sis::leer_archivo(ruta, &mut b)?;
    exigir!(hay == esperado, "{}: se esperaba «{}» y tiene «{}»", sis::texto(ruta.bytes()), sis::texto(esperado), sis::texto(hay));
    Ok(())
}

pub fn archivos() -> R {
    let pid = sis::ll0(n::GETPID).en("getpid")?;
    let carpeta = ruta!("/tmp/pl-{}", pid);
    let (a, b, duro, blando) =
        (ruta!("/tmp/pl-{}/a", pid), ruta!("/tmp/pl-{}/b", pid), ruta!("/tmp/pl-{}/duro", pid), ruta!("/tmp/pl-{}/blando", pid));
    decir!("paso: crear, escribir y leer");
    sis::ll2(n::MKDIR, carpeta.p(), 0o755).en("mkdir")?;
    sis::ll2(n::MKDIR, carpeta.p(), 0o755).da(sis::EEXIST, "mkdir de lo que ya está")?;
    let fd = sis::abrir(&a, sis::LEER_ESCRIBIR | sis::CREAR | sis::EXCLUSIVO, 0o644).en("crear")?;
    sis::abrir(&a, sis::LEER_ESCRIBIR | sis::CREAR | sis::EXCLUSIVO, 0o644).da(sis::EEXIST, "O_EXCL sobre lo que ya está")?;
    sis::escribir(fd, b"hola mundo").en("escribir")?;
    sis::ll3(n::LSEEK, fd, 5, 0).en("lseek")?;
    let mut t = [0u8; 16];
    let k = sis::leer(fd, &mut t).en("leer")? as usize;
    exigir!(&t[..k] == b"mundo", "desde 5: se esperaba «mundo» y salió «{}»", sis::texto(&t[..k]));
    let e = estado(n::FSTAT, fd, "fstat")?;
    exigir!(e.tamano == 10 && e.modo & 0o170000 == 0o100000, "fstat: tamaño {} y modo {:o}", e.tamano, e.modo);
    let ag = sis::abrir(&a, sis::ESCRITURA | sis::AGREGAR, 0).en("abrir para agregar")?;
    sis::escribir(ag, b"!").en("agregar")?;
    sis::cerrar(ag, "cerrar")?;
    contiene(&a, b"hola mundo!")?;

    decir!("paso: renombrar y enlaces");
    sis::ll2(n::RENAME, a.p(), b.p()).en("rename")?;
    sis::abrir(&a, sis::LECTURA, 0).da(sis::ENOENT, "abrir el nombre viejo")?;
    contiene(&b, b"hola mundo!")?;
    sis::ll2(n::LINK, b.p(), duro.p()).en("link")?;
    let e = estado(n::STAT, duro.p(), "stat del enlace duro")?;
    let original = estado(n::STAT, b.p(), "stat")?;
    exigir!(e.enlaces == 2 && e.nodo == original.nodo, "enlace duro: {} enlaces, nodos {} y {}", e.enlaces, e.nodo, original.nodo);
    sis::ll2(n::SYMLINK, ruta!("b").p(), blando.p()).en("symlink")?;
    let mut destino = [0u8; 64];
    let k = sis::ll3(n::READLINK, blando.p(), destino.as_mut_ptr() as u64, 64).en("readlink")? as usize;
    exigir!(&destino[..k] == b"b", "readlink: se esperaba «b» y da «{}»", sis::texto(&destino[..k]));
    contiene(&blando, b"hola mundo!")?;
    // `ln -s algo carpeta/` depende de que lo que ya está gane a la barra final.
    let con_barra = ruta!("/tmp/pl-{}/", pid);
    let falta = ruta!("/tmp/pl-{}/falta/", pid);
    sis::ll2(n::SYMLINK, ruta!("b").p(), con_barra.p()).da(sis::EEXIST, "symlink sobre «carpeta/»")?;
    sis::ll2(n::LINK, b.p(), con_barra.p()).da(sis::EEXIST, "link sobre «carpeta/»")?;
    sis::ll2(n::SYMLINK, ruta!("b").p(), falta.p()).da(sis::ENOENT, "symlink sobre «falta/»")?;
    let l = estado(n::LSTAT, blando.p(), "lstat")?;
    exigir!(l.modo & 0o170000 == 0o120000, "lstat del simbólico: modo {:o}", l.modo);
    for nombre in [&b"b"[..], b"duro", b"blando", b".", b".."] {
        exigir!(lista(&carpeta, nombre)?, "getdents64 no lista «{}»", sis::texto(nombre));
    }
    sis::ll1(n::RMDIR, carpeta.p()).da(sis::ENOTEMPTY, "rmdir de una carpeta con cosas")?;

    decir!("paso: permisos");
    sis::ll2(n::CHMOD, b.p(), 0).en("chmod 000")?;
    let e = estado(n::STAT, b.p(), "stat")?;
    exigir!(e.modo & 0o7777 == 0, "chmod 000: el modo quedó {:o}", e.modo);
    if sis::ll0(n::GETEUID).en("geteuid")? != 0 {
        sis::abrir(&b, sis::LECTURA, 0).da(sis::EACCES, "abrir sin permiso de leer")?;
        // `fakeroot` solo pasa por alto `EPERM`.
        sis::ll3(n::CHOWN, b.p(), 0, 0).da(sis::EPERM, "regalar un archivo")?;
    }
    sis::ll2(n::CHMOD, b.p(), 0o600).en("chmod 600")?;

    decir!("paso: mmap compartido");
    sis::ll2(n::FTRUNCATE, fd, 8192).en("ftruncate")?;
    let p = memoria::mapear(0, 8192, 3, MAP_COMPARTIDO, fd as i64).en("mmap compartido")?;
    memoria::atender_fallos()?;
    exigir!(memoria::byte(p)? == b'h', "mmap: no se ve el contenido del archivo");
    memoria::poner(p, b'H')?;
    contiene_al_principio(&b, b"Hola mundo!")?;
    sis::ll3(n::LSEEK, fd, 5000, 0).en("lseek")?;
    sis::escribir(fd, b"Z").en("escribir en la segunda página")?;
    exigir!(memoria::byte(p + 5000)? == b'Z', "lo escrito por el descriptor no se ve en el mapeo");
    let hijo = hijos::bifurcar(|| memoria::poner(p + 6000, b'h'))?;
    hijos::esperar_que(hijo, 0, hijos::SALIO_BIEN, "el hijo que escribe en el mapeo")?;
    exigir!(memoria::byte(p + 6000)? == b'h', "lo que escribió el hijo en el mapeo compartido no se ve");
    sis::ll2(n::MUNMAP, p, 8192).en("munmap")?;
    sis::cerrar(fd, "cerrar")?;

    decir!("paso: borrar");
    for r in [&b, &duro, &blando] {
        sis::ll1(n::UNLINK, r.p()).en("unlink")?;
    }
    sis::ll1(n::UNLINK, b.p()).da(sis::ENOENT, "unlink de lo borrado")?;
    sis::ll1(n::RMDIR, carpeta.p()).en("rmdir")?;
    Ok(())
}

fn contiene_al_principio(ruta: &Ruta, esperado: &[u8]) -> R {
    let mut b = [0u8; 64];
    let hay = sis::leer_archivo(ruta, &mut b)?;
    exigir!(hay.starts_with(esperado), "escrito por el mapeo: se esperaba «{}» y el archivo empieza «{}»", sis::texto(esperado), sis::texto(hay));
    Ok(())
}

/// Lee un número en base 16 del principio de `t`.
fn hexadecimal(t: &[u8]) -> (u64, &[u8]) {
    let mut v = 0;
    let mut i = 0;
    while let Some(d) = t.get(i).and_then(|c| char::from(*c).to_digit(16)) {
        v = v << 4 | u64::from(d);
        i += 1;
    }
    (v, &t[i..])
}

fn mapas() -> R {
    static mut TEXTO: [u8; 64 * 1024] = [0; 64 * 1024];
    // SEGURIDAD: solo este hilo la toca.
    let destino = unsafe { &mut *(&raw mut TEXTO) };
    let t = sis::leer_archivo(&ruta!("/proc/self/maps"), destino)?;
    let local = 0u8;
    let codigo = mapas as *const () as u64;
    let pila = &local as *const u8 as u64;
    let (mut ve_codigo, mut ve_pila) = (false, false);
    for renglon in t.split(|c| *c == b'\n') {
        let (desde, resto) = hexadecimal(renglon);
        let Some(resto) = resto.strip_prefix(b"-") else { continue };
        let (hasta, resto) = hexadecimal(resto);
        let permisos = resto.get(1..5).unwrap_or(b"");
        if (desde..hasta).contains(&codigo) {
            exigir!(permisos == b"r-xp", "maps: el código tiene permisos «{}»", sis::texto(permisos));
            exigir!(renglon.windows(12).any(|v| v == b"prueba-linux"), "maps: el código no dice de qué archivo es: «{}»", sis::texto(renglon));
            ve_codigo = true;
        }
        if (desde..hasta).contains(&pila) {
            exigir!(permisos == b"rw-p" && renglon.ends_with(b"[stack]"), "maps: la pila sale «{}»", sis::texto(renglon));
            ve_pila = true;
        }
    }
    exigir!(ve_codigo && ve_pila, "maps: falta el código ({}) o la pila ({})", ve_codigo, ve_pila);
    Ok(())
}

pub fn proc(a: &Arranque) -> R {
    decir!("paso: /proc/self/maps");
    mapas()?;
    decir!("paso: /proc/self/exe");
    let mut b = [0u8; 256];
    let k = sis::ll3(n::READLINK, ruta!("/proc/self/exe").p(), b.as_mut_ptr() as u64, 256).en("readlink exe")? as usize;
    exigir!(&b[..k] == b"/bin/prueba-linux", "exe: se esperaba /bin/prueba-linux y es «{}»", sis::texto(&b[..k]));
    decir!("paso: /proc/self/fd");
    let pid = sis::ll0(n::GETPID).en("getpid")?;
    let archivo = ruta!("/tmp/pl-proc-{}", pid);
    let fd = sis::abrir(&archivo, sis::LEER_ESCRIBIR | sis::CREAR, 0o600).en("crear")?;
    let enlace = ruta!("/proc/self/fd/{}", fd);
    let k = sis::ll3(n::READLINK, enlace.p(), b.as_mut_ptr() as u64, 256).en("readlink de un descriptor")? as usize;
    exigir!(&b[..k] == archivo.bytes(), "fd/{}: se esperaba «{}» y es «{}»", fd, sis::texto(archivo.bytes()), sis::texto(&b[..k]));
    let numero = ruta!("{}", fd);
    exigir!(lista(&ruta!("/proc/self/fd"), numero.bytes())?, "/proc/self/fd no lista el {}", fd);
    sis::escribir(fd, b"por proc").en("escribir")?;
    contiene(&enlace, b"por proc")?;
    sis::ll1(n::UNLINK, archivo.p()).en("borrar")?;
    decir!("paso: /proc/self/cmdline y status");
    let hay = sis::leer_archivo(&ruta!("/proc/self/cmdline"), &mut b)?;
    let mut resto = hay;
    for i in 0..a.cuantos() {
        let arg = a.argumento(i).unwrap_or(b"");
        match resto.strip_prefix(arg).and_then(|r| r.strip_prefix(b"\0")) {
            Some(r) => resto = r,
            None => mal!("cmdline no trae argv[{}] «{}»", i, sis::texto(arg)),
        }
    }
    let mut estado_ = [0u8; 2048];
    let hay = sis::leer_archivo(&ruta!("/proc/self/status"), &mut estado_)?;
    let linea = ruta!("\nPid:\t{}\n", pid);
    exigir!(hay.windows(linea.bytes().len()).any(|v| v == linea.bytes()), "status no trae «Pid: {}»", pid);
    Ok(())
}
