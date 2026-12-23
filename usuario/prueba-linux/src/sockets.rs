//! `socketpair` y `AF_UNIX`: con nombre, en el espacio abstracto y pasando
//! descriptores.

use crate::sis::{self, Espera, POLLIN, R, Ruta, n};
use crate::{decir, exigir, hijos, ruta};

const UNIX: u64 = 1;
const FLUJO: u64 = 1;
const DATAGRAMA: u64 = 2;
const SOL_SOCKET: i32 = 1;
const SCM_RIGHTS: i32 = 1;
const SO_PEERCRED: u64 = 17;

#[repr(C)]
struct Trozo {
    base: u64,
    largo: u64,
}

#[repr(C)]
struct Mensaje {
    nombre: u64,
    largo_nombre: u64,
    trozos: u64,
    cuantos: u64,
    control: u64,
    largo_control: u64,
    banderas: u64,
}

/// Un `cmsg` con un descriptor: cabecera de 16 bytes y 4 de datos, en 24.
#[repr(C, align(8))]
struct Control {
    largo: u64,
    nivel: i32,
    tipo: i32,
    fd: i32,
    relleno: i32,
}

fn par(tipo: u64) -> R<(u64, u64)> {
    let mut fds = [0i32; 2];
    sis::ll4(n::SOCKETPAIR, UNIX, tipo, 0, fds.as_mut_ptr() as u64).en("socketpair")?;
    Ok((fds[0] as u64, fds[1] as u64))
}

fn mandar_descriptor(por: u64, fd: u64) -> R {
    let dato = b"f";
    let trozo = Trozo { base: dato.as_ptr() as u64, largo: 1 };
    let control = Control { largo: 20, nivel: SOL_SOCKET, tipo: SCM_RIGHTS, fd: fd as i32, relleno: 0 };
    let m = Mensaje {
        nombre: 0,
        largo_nombre: 0,
        trozos: &trozo as *const Trozo as u64,
        cuantos: 1,
        control: &control as *const Control as u64,
        largo_control: 24,
        banderas: 0,
    };
    sis::ll3(n::SENDMSG, por, &m as *const Mensaje as u64, 0).en("sendmsg con SCM_RIGHTS").map(drop)
}

fn recibir_descriptor(por: u64) -> R<u64> {
    let p = sis::sondear(por, POLLIN, 5000)?;
    exigir!(p != 0, "no llegó el descriptor en 5 s");
    let mut dato = [0u8; 1];
    let trozo = Trozo { base: dato.as_mut_ptr() as u64, largo: 1 };
    let mut control = Control { largo: 0, nivel: 0, tipo: 0, fd: -1, relleno: 0 };
    let mut m = Mensaje {
        nombre: 0,
        largo_nombre: 0,
        trozos: &trozo as *const Trozo as u64,
        cuantos: 1,
        control: &mut control as *mut Control as u64,
        largo_control: 24,
        banderas: 0,
    };
    let k = sis::ll3(n::RECVMSG, por, &mut m as *mut Mensaje as u64, 0).en("recvmsg")?;
    exigir!(
        k == 1 && control.nivel == SOL_SOCKET && control.tipo == SCM_RIGHTS && control.largo == 20 && control.fd >= 0,
        "recvmsg: {} bytes, control nivel {} tipo {} largo {}",
        k,
        control.nivel,
        control.tipo,
        control.largo
    );
    Ok(control.fd as u64)
}

/// `sockaddr_un` de una ruta; con un `@` delante, del espacio abstracto.
struct Direccion {
    b: [u8; 112],
    largo: u64,
}

fn direccion(nombre: &Ruta) -> Direccion {
    let mut d = Direccion { b: [0; 112], largo: 0 };
    d.b[0] = UNIX as u8;
    let t = nombre.bytes();
    let k = t.len().min(100);
    d.b[2..2 + k].copy_from_slice(&t[..k]);
    if t.first() == Some(&b'@') {
        d.b[2] = 0;
        d.largo = 2 + k as u64;
    } else {
        d.largo = 2 + k as u64 + 1;
    }
    d
}

fn enchufe(tipo: u64) -> R<u64> {
    sis::ll3(n::SOCKET, UNIX, tipo, 0).en("socket(AF_UNIX)")
}

fn atar(s: u64, d: &Direccion) -> sis::S {
    sis::ll3(n::BIND, s, d.b.as_ptr() as u64, d.largo)
}

fn conectar(s: u64, d: &Direccion) -> sis::S {
    sis::ll3(n::CONNECT, s, d.b.as_ptr() as u64, d.largo)
}

fn con_nombre(nombre: &Ruta) -> R {
    let d = direccion(nombre);
    let cliente = enchufe(FLUJO)?;
    conectar(cliente, &d).da(
        if nombre.bytes().first() == Some(&b'@') { sis::ECONNREFUSED } else { sis::ENOENT },
        "connect a un nombre donde nadie escucha",
    )?;
    let servidor = enchufe(FLUJO)?;
    atar(servidor, &d).en("bind")?;
    let otro = enchufe(FLUJO)?;
    atar(otro, &d).da(sis::EADDRINUSE, "bind del mismo nombre")?;
    conectar(cliente, &d).da(sis::ECONNREFUSED, "connect antes de listen")?;
    sis::ll2(n::LISTEN, servidor, 4).en("listen")?;
    let hijo = hijos::bifurcar(|| {
        let c = enchufe(FLUJO)?;
        conectar(c, &d).en("connect")?;
        sis::escribir(c, b"ping").en("escribir al servidor")?;
        sis::esperar_texto(c, b"pong", "la respuesta del servidor")
    })?;
    let p = sis::sondear(servidor, POLLIN, 5000)?;
    exigir!(p & POLLIN != 0, "el servidor no vio la conexión en 5 s");
    let c = sis::ll3(n::ACCEPT, servidor, 0, 0).en("accept")?;
    let mut credencial = [0u32; 3];
    let mut largo = 12u32;
    sis::ll(n::GETSOCKOPT, [c, SOL_SOCKET as u64, SO_PEERCRED, credencial.as_mut_ptr() as u64, &mut largo as *mut u32 as u64, 0])
        .en("SO_PEERCRED")?;
    exigir!(u64::from(credencial[0]) == hijo, "SO_PEERCRED: pid {} y el que conectó es {}", credencial[0], hijo);
    sis::esperar_texto(c, b"ping", "lo que manda el cliente")?;
    sis::escribir(c, b"pong").en("contestar")?;
    hijos::esperar_que(hijo, 0, hijos::SALIO_BIEN, "el cliente")?;
    for fd in [c, cliente, otro, servidor] {
        sis::cerrar(fd, "cerrar el socket")?;
    }
    Ok(())
}

pub fn sockets() -> R {
    decir!("paso: socketpair de flujo");
    let (a, b) = par(FLUJO)?;
    sis::ll(n::SENDTO, [a, b"uno".as_ptr() as u64, 3, 0, 0, 0]).en("send")?;
    sis::esperar_texto(b, b"uno", "recibir del par")?;
    sis::ll2(n::SHUTDOWN, a, 1).en("shutdown(SHUT_WR)")?;
    let p = sis::sondear(b, POLLIN, 1000)?;
    exigir!(p != 0, "tras shutdown el otro no queda legible");
    let mut t = [0u8; 16];
    let k = sis::leer(b, &mut t).en("leer tras shutdown")?;
    exigir!(k == 0, "tras shutdown: se esperaba el fin y llegaron {} bytes", k);

    decir!("paso: socketpair de datagramas");
    let (c, d) = par(DATAGRAMA)?;
    for m in [&b"primero"[..], b"2"] {
        sis::escribir(c, m).en("mandar un datagrama")?;
    }
    let k = sis::leer_con_plazo(d, &mut t, "el primer datagrama")?;
    let k2 = sis::ll(n::RECVFROM, [d, t.as_mut_ptr() as u64, 16, 0x40, 0, 0]).en("el segundo datagrama")?;
    exigir!(k == 7 && k2 == 1, "los datagramas no conservan su límite: {} y {} bytes", k, k2);

    decir!("paso: SCM_RIGHTS entre procesos");
    let (e, f) = par(FLUJO)?;
    let (lee, escribe) = sis::tubo(0)?;
    let hijo = hijos::bifurcar(|| {
        let fd = recibir_descriptor(f)?;
        sis::escribir(fd, b"por el descriptor pasado").en("escribir por el descriptor recibido")?;
        Ok(())
    })?;
    mandar_descriptor(e, escribe)?;
    sis::esperar_texto(lee, b"por el descriptor pasado", "lo que escribe quien recibió el descriptor")?;
    hijos::esperar_que(hijo, 0, hijos::SALIO_BIEN, "quien recibió el descriptor")?;

    decir!("paso: AF_UNIX con nombre");
    let pid = sis::ll0(n::GETPID).en("getpid")?;
    let en_disco = ruta!("/tmp/pl-{}.sock", pid);
    con_nombre(&en_disco)?;
    sis::ll1(n::UNLINK, en_disco.p()).en("borrar el socket")?;
    decir!("paso: AF_UNIX abstracto");
    con_nombre(&ruta!("@pl-{}", pid))
}
