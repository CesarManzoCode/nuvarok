//! La personalidad de Linux (`usuario/linux`) con programas de Linux de verdad
//! (`usuario/prueba-linux`). Lanza sus propios `archivos` y `usuarios`, monta
//! en su memoria una distribución mínima (`/linux/prueba`), lanza `linux.elf`
//! como lo hace `sistema` y le pide cada prueba por `entorno::linux`, con una
//! terminal que recoge lo que escribe. Todo tiene plazo; nada toca un disco.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use archivos::Cliente as ClienteArchivos;
use biblioteca as nv;
use comun::archivos::Credencial;
use entorno::codec::Lector;
use entorno::linux::{Final, Linux, Trabajo};
use entorno::llamar::{Fallo, R as Respuesta};
use entorno::servidor::{Atender, Contestacion, Servidor};
use entorno::sesion;
use nv::canal::ManijaRecibida;
use nv::hilo;
use nv::interfaz::{TipoRecurso, papel, senales};
use nv::lanzar::{Archivo, Entrega, Lanzado, Opciones, lanzar_con};
use nv::tiempo::{Duracion, Instante, plazo_en};
use nv::{Canal, Error, Grupo, Inicio};
use usuarios::cliente::Cliente as ClienteUsuarios;

use crate::apoyo;
use crate::ctx::Ctx;
use crate::entrar::final_de;
use crate::informe::{Con, Falla, Informe, R, dice, exigir};

const DISTRIBUCION: &str = "prueba";
/// Lo que se le da a cada prueba. Dentro, cada espera tiene su plazo, más corto.
const PLAZO_S: u64 = 40;
/// Lo que se guarda de la salida de una prueba (lo último).
const SALIDA_MAXIMA: usize = 8 * 1024;

/// Nombre de la prueba y lo que se le pide correr.
const PRUEBAS: [(&str, &[&str]); 18] = [
    ("write, uname, getpid, clock_gettime y errores", &["prueba-linux", "basicas"]),
    ("argv, envp y vector auxiliar", &["prueba-linux", "arranque", "uno", "dos tres"]),
    ("argv, envp y vector auxiliar (independiente de su posición)", &["prueba-linux-pie", "arranque", "uno", "dos tres"]),
    ("carga del ELF: datos, bss y permisos", &["prueba-linux", "carga"]),
    ("carga del ELF independiente: base al azar y reubicado", &["prueba-linux-pie", "carga"]),
    ("guion con #!", &["/bin/guion", "alfa", "beta gama"]),
    ("brk, mmap, mprotect, munmap, MAP_FIXED y SIGSEGV", &["prueba-linux", "memoria"]),
    ("señales: sigaltstack, máscara, EINTR y SA_RESTART", &["prueba-linux", "senales"]),
    ("fork, wait4, waitid, vfork y execve", &["prueba-linux", "procesos"]),
    ("grupos y sesiones", &["prueba-linux", "grupos"]),
    ("hilos con clone y futex", &["prueba-linux", "hilos"]),
    ("pipe, poll, epoll, eventfd, timerfd y signalfd", &["prueba-linux", "eventos"]),
    ("pty con control de trabajos", &["prueba-linux", "pty"]),
    ("socketpair, AF_UNIX y SCM_RIGHTS", &["prueba-linux", "sockets"]),
    ("archivos, enlaces, permisos y mmap compartido", &["prueba-linux", "archivos"]),
    ("/proc/self: maps, exe, fd, cmdline y status", &["prueba-linux", "proc"]),
    ("prctl y seccomp", &["prueba-linux", "seguridad"]),
    ("un ELF independiente pasa las llamadas básicas", &["prueba-linux-pie", "basicas"]),
];

fn ok<T, E: core::fmt::Display>(r: Result<T, E>, que: &str) -> Result<T, Falla> {
    r.map_err(|e| Falla::texto(format!("{}: {}", que, e)))
}

/// Una configuración que no tiene nada: cada clave queda en lo de fábrica.
struct SinConfiguracion;

impl Atender for SinConfiguracion {
    fn peticion(&mut self, _s: &mut Servidor, _c: u64, _o: u32, _b: &mut Lector<'_>, _m: Vec<ManijaRecibida>) -> Respuesta<Contestacion> {
        Err(Fallo::nuevo(Error::NoEncontrado, "la configuración de la prueba está vacía"))
    }
}

struct Mundo {
    archivos: Lanzado,
    usuarios: Lanzado,
    personalidad: Lanzado,
    /// Donde nacen los procesos de Linux: al terminarlo no queda ninguno.
    grupo: Grupo,
    linux: Linux,
    hilo_configuracion: hilo::HiloUnido,
    /// `linux.elf` dejó de contestar: lo demás no se intenta.
    muda: bool,
}

fn canal(c: Canal, nombre: &str) -> Entrega {
    Entrega { manija: c.en_manija(), papel: papel::CANAL, indice: 0, nombre: String::from(nombre) }
}

fn programa(
    inicio: &Inicio,
    grupo: &Grupo,
    archivo: &str,
    nombre: &str,
    entregas: Vec<Entrega>,
    opciones: &Opciones,
) -> Result<Lanzado, Falla> {
    let p = inicio
        .programas_con_indice()
        .iter()
        .find(|p| p.nombre == archivo)
        .ok_or_else(|| Falla::con_error(format!("el paquete de arranque no trae «{}»", archivo), Error::NoEncontrado))?;
    let a = Archivo::entero(archivo, &p.memoria).en("medir el programa")?;
    lanzar_con(grupo, nombre, &a, &[], entregas, opciones)
        .map_err(|f| Falla::con_error(format!("lanzar {}: {}: {}", archivo, f.paso, f.detalle), f.error))
}

fn del_paquete(inicio: &Inicio, archivo: &str) -> Result<Vec<u8>, Falla> {
    let p = inicio
        .programas_con_indice()
        .iter()
        .find(|p| p.nombre == archivo)
        .ok_or_else(|| Falla::con_error(format!("el paquete de arranque no trae «{}»", archivo), Error::NoEncontrado))?;
    let mut v = vec![0u8; p.memoria.tamano().en("MemoriaTamano")? as usize];
    p.memoria.leer(0, &mut v).en("MemoriaLeer")?;
    Ok(v)
}

/// Escribe la distribución mínima con la conexión del dueño de la máquina.
fn montar(inicio: &Inicio, dueno: &ClienteArchivos) -> Result<usize, Falla> {
    ok(dueno.crear_directorio("/linux", 0o755), "crear /linux")?;
    ok(dueno.crear_directorio("/linux/prueba", 0o755), "crear /linux/prueba")?;
    for d in ["bin", "etc", "proc", "sys", "dev", "run", "tmp", "home", "nuvarok"] {
        ok(dueno.crear_directorio(&format!("/linux/prueba/{}", d), 0o755), d)?;
    }
    let mut roto = Vec::from(*b"\x7fELF\x02\x01\x01");
    roto.resize(96, 0xff);
    let fijo = del_paquete(inicio, "prueba-linux.elf")?;
    let independiente = del_paquete(inicio, "prueba-linux-pie.elf")?;
    let archivos: [(&str, &[u8]); 5] = [
        ("/linux/prueba/bin/prueba-linux", &fijo),
        ("/linux/prueba/bin/prueba-linux-pie", &independiente),
        ("/linux/prueba/bin/roto", &roto),
        ("/linux/prueba/bin/guion", b"#!/bin/prueba-linux guion\n"),
        ("/linux/prueba/bin/guion-huerfano", b"#!/no/existe\n"),
    ];
    for (ruta, datos) in archivos {
        ok(dueno.escribir_archivo(ruta, datos, 0o755), ruta)?;
        let largo = ok(dueno.atributos(ruta), ruta)?.tamano;
        exigir(largo == datos.len() as u64, || format!("{}: quedaron {} de {} bytes", ruta, largo, datos.len()))?;
    }
    ok(dueno.escribir_archivo("/linux/prueba.conf", b"nombre = Prueba\nestado = lista\npath = /bin\n", 0o644), "escribir /linux/prueba.conf")?;
    Ok(fijo.len() + independiente.len())
}

fn lanzar_todo(ctx: &Ctx, inicio: &Inicio, salida: &mut Option<Mundo>) -> R {
    let t = Instante::ahora();
    let nada = Opciones::default();
    let (nuestro, suyo) = Canal::crear().en("CanalCrear")?;
    let energia = ctx.raiz()?.derivar(TipoRecurso::Energia).en("RecursoDerivar(Energia)")?;
    let del_grupo = ctx.grupo()?.duplicar_igual().en("ManijaDuplicar(grupo)")?;
    let archivos = programa(inicio, ctx.grupo()?, "archivos.elf", "archivos", vec![
        canal(suyo, archivos::NOMBRE_CANAL),
        Entrega { manija: energia.en_manija(), papel: papel::RECURSO, indice: TipoRecurso::Energia as u32, nombre: String::from(nv::energia::NOMBRE_ENTREGA) },
        Entrega { manija: del_grupo, papel: papel::GRUPO_RAIZ, indice: 0, nombre: String::new() },
    ], &nada)?;
    let arch = ClienteArchivos::nuevo(nuestro);
    let del_dueno = || ok(arch.crear_conexion(&Credencial::dueno_de_la_maquina(0, 0), 0), "conexión del dueño con archivos");
    let bytes = montar(inicio, &del_dueno()?)?;

    let (nuestro, suyo) = Canal::crear().en("CanalCrear")?;
    let usuarios = programa(inicio, ctx.grupo()?, "usuarios.elf", "usuarios", vec![
        canal(suyo, usuarios::NOMBRE_CANAL),
        canal(del_dueno()?.en_canal(), usuarios::NOMBRE_ARCHIVOS),
    ], &nada)?;
    let anonima = ClienteUsuarios::nuevo(nuestro);
    let persona = ok(anonima.abrir_conexion(), "conexión con usuarios")?;
    let entrada = ok(persona.entrar("dueno", b""), "entrar como el dueño")?;

    let (nuestra_configuracion, suyo) = Canal::crear().en("CanalCrear")?;
    let hilo_configuracion = hilo::lanzar("configuracion-vacia", move || match Servidor::nuevo("configuracion-vacia") {
        Ok(mut s) => s.atender(suyo, &mut SinConfiguracion),
        Err(e) => -(e as i64),
    })
    .en("HiloCrear")?;

    // Lo que `sistema` le da: su conexión, las de la sesión, red y sonido (aquí
    // sin nadie al otro lado), el grupo donde nacen sus programas y las cuentas
    // de la máquina.
    let muerto = || Canal::crear().map(|p| p.0).en("CanalCrear");
    let (mio, suyo) = Canal::crear().en("CanalCrear")?;
    let grupo = ctx.grupo()?.crear_hijo(0).en("GrupoCrear")?;
    let mut entregas = vec![canal(suyo, entorno::linux::NOMBRE_CANAL)];
    entregas.push(canal(entrada.archivos.en_canal(), sesion::ARCHIVOS));
    entregas.push(canal(persona.en_canal(), sesion::USUARIOS));
    entregas.push(canal(nuestra_configuracion, sesion::CONFIGURACION));
    for nombre in [sesion::ANCLA, sesion::SISTEMA, sesion::RED, sesion::SONIDO] {
        entregas.push(canal(muerto()?, nombre));
    }
    entregas.push(Entrega { manija: grupo.duplicar_igual().en("ManijaDuplicar(grupo)")?, papel: papel::GRUPO_RAIZ, indice: 0, nombre: String::new() });
    let cuentas = ctx.raiz()?.derivar(TipoRecurso::Estadisticas).en("RecursoDerivar(Estadisticas)")?;
    entregas.push(Entrega { manija: cuentas.en_manija(), papel: papel::RECURSO, indice: TipoRecurso::Estadisticas as u32, nombre: String::from("estadisticas") });
    let huesped = Opciones { huesped: Some(entorno::linux::RANURAS) };
    let personalidad = programa(inicio, &grupo, entorno::linux::NOMBRE_ARCHIVO, "linux", entregas, &huesped)?;
    let mut linux = Linux::nuevo(mio);
    linux.0.espera = Duracion::desde_s(10);
    *salida = Some(Mundo { archivos, usuarios, personalidad, grupo, linux, hilo_configuracion, muda: false });
    Ok(dice(
        "montó /linux/prueba y lanzó archivos, usuarios y linux.elf",
        format!("{} KiB de programas de Linux en {}", bytes / 1024, t.transcurrido()),
    ))
}

/// Texto de la terminal sin secuencias de escape ni otros controles.
fn limpiar(bytes: &[u8]) -> String {
    let mut limpio = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while let Some(&c) = bytes.get(i) {
        i += 1;
        if c == 0x1b {
            if bytes.get(i) == Some(&b'[') {
                i += 1;
                while bytes.get(i).is_some_and(|c| !(0x40..=0x7e).contains(c)) {
                    i += 1;
                }
            }
            i += 1;
        } else if c >= 0x20 || c == b'\n' {
            limpio.push(c);
        }
    }
    String::from_utf8_lossy(&limpio).into_owned()
}

fn vaciar(terminal: &Canal, salida: &mut Vec<u8>) {
    // Lo que escriba sin parar no detiene al que mira el plazo.
    for _ in 0..256 {
        let Ok(m) = terminal.leer() else { return };
        salida.extend_from_slice(&m.datos);
        if salida.len() > 2 * SALIDA_MAXIMA {
            salida.drain(..salida.len() - SALIDA_MAXIMA);
        }
    }
}

/// Cómo está `linux.elf`, para decirlo cuando algo no sale.
fn como_esta(m: &Mundo) -> String {
    match m.personalidad.proceso.esperar(senales::TERMINADO, plazo_en(Duracion::desde_ms(0))) {
        Ok(_) => format!("linux.elf terminó con {}", final_de(&m.personalidad.proceso)),
        Err(_) => String::from("linux.elf sigue corriendo"),
    }
}

/// Manda un trabajo y devuelve cómo acabó y lo que escribió. Si no acaba,
/// `detalle` se queda con lo que alcanzó a escribir.
fn correr(m: &mut Mundo, argumentos: &[&str], detalle: &mut Vec<String>) -> Result<(Final, String), Falla> {
    exigir(!m.muda, || String::from("linux.elf dejó de contestar (arriba)"))?;
    let (terminal, suya) = Canal::crear().en("CanalCrear")?;
    let trabajo = Trabajo {
        distribucion: String::from(DISTRIBUCION),
        argumentos: argumentos.iter().map(|a| String::from(*a)).collect(),
        entorno: vec![String::from("NUVAROK_PRUEBA=si")],
        terminal: Some((100, 30)),
        ..Trabajo::default()
    };
    let en_marcha = match m.linux.ejecutar(&trabajo, Some(&suya), None, None) {
        Ok(e) => e,
        Err(f) => {
            m.muda = f.error == Error::PlazoVencido || f.error == Error::ParCerrado;
            return Err(Falla::con_error(format!("EJECUTAR: {} ({})", f, como_esta(m)), f.error));
        }
    };
    drop(suya);
    let limite = Instante::ahora().mas(Duracion::desde_s(PLAZO_S));
    let mut salida = Vec::new();
    let fin = loop {
        vaciar(&terminal, &mut salida);
        match en_marcha.esperar_hasta(plazo_en(Duracion::desde_ms(10))) {
            Ok(fin) => break Ok(fin),
            Err(Error::PlazoVencido) if !limite.vencido() => {}
            Err(Error::PlazoVencido) => break Err(Falla::texto(format!("no terminó en {} s ({})", PLAZO_S, como_esta(m)))),
            Err(e) => break Err(Falla::con_error(format!("esperando el final ({})", como_esta(m)), e)),
        }
    };
    vaciar(&terminal, &mut salida);
    let texto = limpiar(&salida);
    match fin {
        Ok(fin) => Ok((fin, texto)),
        Err(f) => {
            detalle.extend(texto.lines().map(String::from));
            // Al cerrar el canal del trabajo recibe SIGHUP.
            Err(f)
        }
    }
}

fn acabo(fin: Final) -> String {
    match fin {
        Final::Codigo(c) => format!("salió con {}", c),
        Final::Senal(s) => format!("lo mató la señal {}", s),
    }
}

/// Una prueba de `prueba-linux`: sale con 0 y dice «bien».
fn una(m: &mut Mundo, argumentos: &[&str], detalle: &mut Vec<String>) -> R {
    let (fin, texto) = correr(m, argumentos, detalle)?;
    let bien = fin == Final::Codigo(0) && texto.lines().last() == Some("bien");
    if !bien {
        detalle.extend(texto.lines().map(String::from));
        return Err(Falla::texto(format!("se esperaba que dijera «bien» y saliera con 0; {} ({})", acabo(fin), como_esta(m))));
    }
    Ok(dice(argumentos.join(" "), "bien"))
}

/// Un trabajo que no puede correr: acaba con ese código y dice por qué.
fn no_corre(m: &mut Mundo, orden: &str, codigo: i32, detalle: &mut Vec<String>) -> R {
    let (fin, texto) = correr(m, &[orden], detalle)?;
    detalle.extend(texto.lines().map(String::from));
    exigir(fin == Final::Codigo(codigo), || format!("se esperaba el código {} y {}", codigo, acabo(fin)))?;
    exigir(texto.contains("no se pudo correr"), || String::from("no dijo en la terminal que no se pudo correr"))?;
    Ok(dice(format!("pidió {}", orden), format!("código {} y su razón", codigo)))
}

fn buscar(m: &mut Mundo) -> R {
    let (d, ruta) = ok(m.linux.buscar("", "prueba-linux"), "BUSCAR prueba-linux")?;
    exigir(d == DISTRIBUCION && ruta == "/bin/prueba-linux", || format!("BUSCAR dio «{}» en «{}»", ruta, d))?;
    let completadas = ok(m.linux.completar("prueba-l"), "COMPLETAR")?;
    exigir(completadas == ["prueba-linux", "prueba-linux-pie"], || format!("COMPLETAR «prueba-l» dio {:?}", completadas))?;
    Ok(dice("BUSCAR y COMPLETAR en la distribución de prueba", format!("{} en {}", ruta, d)))
}

fn no_existe(m: &mut Mundo) -> R {
    let trabajo = Trabajo { argumentos: vec![String::from("no-existe")], ..Trabajo::default() };
    match m.linux.ejecutar(&trabajo, None, None, None) {
        Err(f) if f.error == Error::NoEncontrado && f.texto.contains("no-existe") => Ok(dice("pidió una orden que no está", f)),
        Err(f) => Err(Falla::texto(format!("se esperaba NoEncontrado con el nombre y llegó «{}» ({})", f, f.error.nombre()))),
        Ok(_) => Err(Falla::texto("aceptó una orden que no existe")),
    }
}

pub fn ejecutar(informe: &mut Informe, ctx: &Ctx, inicio: &Inicio) {
    informe.seccion("linux (la personalidad, con programas de Linux de verdad)");
    let mut mundo: Option<Mundo> = None;
    informe.probar("Montar la distribución de prueba y lanzar linux.elf", || lanzar_todo(ctx, inicio, &mut mundo));
    let Some(mut m) = mundo else { return };
    informe.probar("Buscar y completar órdenes", || buscar(&mut m));
    for (nombre, argumentos) in PRUEBAS {
        informe.probar_con(nombre, |d| una(&mut m, argumentos, d));
    }
    informe.probar("Una orden que no existe", || no_existe(&mut m));
    informe.probar_con("Un ELF roto", |d| no_corre(&mut m, "/bin/roto", 126, d));
    informe.probar_con("Un guion cuyo intérprete no está", |d| no_corre(&mut m, "/bin/guion-huerfano", 127, d));

    let Mundo { archivos, usuarios, personalidad, grupo, linux, hilo_configuracion, .. } = m;
    informe.probar("Cerrar la sesión de prueba", || {
        // Sin su primera conexión termina sus programas y después él.
        drop(linux);
        let solo = personalidad.proceso.esperar(senales::TERMINADO, plazo_en(Duracion::desde_s(5)));
        let como = final_de(&personalidad.proceso);
        grupo.terminar(0).en("GrupoTerminar")?;
        usuarios.proceso.terminar(0).en("terminar usuarios")?;
        archivos.proceso.terminar(0).en("terminar archivos")?;
        // Sin `linux.elf` la configuración de prueba pierde su conexión.
        apoyo::unir(hilo_configuracion, 2000)?;
        solo.en("linux.elf no terminó al cerrarse su primera conexión")?;
        Ok(dice("cerró la conexión de linux.elf", como))
    });
}
