//! La entrada a Nuvarok sin tomar la consola ni el disco: qué recibirá
//! `sistema`, que levante los servicios de la sesión en memoria y que cada
//! mensaje de `entorno` llegue igual que salió.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use entorno::codec::{Escritor, Lector};
use entorno::sistema::{Basico, Estado, recibe};
use entorno::terminal::{Entrada, Tecla};
use entorno::ventanas::{Suceso, Tema};
use nv::Canal;
use nv::interfaz::{papel, senales};
use nv::lanzar::Entrega;
use nv::tiempo::{Duracion, plazo_en};

use crate::ctx::Ctx;
use crate::entrar::{self, Vivos};
use crate::informe::{Con, Falla, Informe, R, dice, exigir};

pub fn ejecutar(informe: &mut Informe, ctx: &Ctx, inicio: &nv::Inicio, vivos: &Vivos<'_>) {
    informe.seccion("sistema (la entrada a Nuvarok)");
    informe.probar_con("Conexiones que recibirá sistema", |detalle| recibidos(ctx, inicio, vivos, detalle));
    informe.probar_con("levantar() en memoria: usuarios, ancla, configuracion y una sesión del dueño", |detalle| {
        levantar(ctx, inicio, vivos, detalle)
    });
    informe.probar("Cada mensaje de entorno va y vuelve igual", ida_y_vuelta);
}

fn recibidos(ctx: &Ctx, inicio: &nv::Inicio, vivos: &Vivos<'_>, detalle: &mut Vec<String>) -> R {
    let mut faltan = Vec::new();
    let entregas = entrar::conexiones(ctx, inicio, vivos, None, &mut faltan);
    // La de la hora se lanza al entrar: aquí siempre falta.
    faltan.retain(|f| !f.starts_with(recibe::HORA));
    let canales: Vec<&str> = entregas.iter().filter(|e| e.papel == papel::CANAL).map(|e| e.nombre.as_str()).collect();
    let programas = entregas.iter().filter(|e| e.papel == papel::PROGRAMA).count();
    detalle.push(format!("canales: {}", canales.join(", ")));
    exigir(faltan.is_empty(), || format!("faltan: {}", faltan.join("; ")))?;
    Ok(dice("armó las conexiones", format!("{} canales, el recurso raíz y {} programas del paquete", canales.len(), programas)))
}

fn levantar(ctx: &Ctx, inicio: &nv::Inicio, vivos: &Vivos<'_>, detalle: &mut Vec<String>) -> R {
    let mut faltan = Vec::new();
    let mut entregas = entrar::conexiones(ctx, inicio, vivos, None, &mut faltan);
    let (propio, suyo) = Canal::crear().en("CanalCrear")?;
    entregas.push(Entrega { manija: suyo.en_manija(), papel: papel::CANAL, indice: 0, nombre: String::from(recibe::PRUEBA) });
    let (grupo, proceso) = entrar::lanzar_sistema(ctx, inicio, entregas).map_err(Falla::texto)?;
    let respuesta = propio.esperar_mensaje(plazo_en(Duracion::desde_s(45)));
    let termino = proceso.esperar(senales::TERMINADO, plazo_en(Duracion::desde_s(5)));
    let como = entrar::final_de(&proceso);
    grupo.terminar(0).en("GrupoTerminar")?;
    let m = respuesta.map_err(|e| Falla::con_error(format!("sistema no contestó la prueba ({})", como), e))?;
    let lineas = Lector(&m.datos).textos().en("leer lo que contestó sistema")?;
    let fallos = lineas.iter().filter(|l| l.starts_with("FALLO")).count();
    detalle.extend(lineas);
    exigir(fallos == 0, || format!("{} cosas fallaron (arriba)", fallos))?;
    termino.en("esperar a que sistema termine")?;
    Ok(dice("lanzó sistema en modo de prueba", format!("terminó con {}", como)))
}

/// Los mensajes de `linux` y de `distribuciones`.
fn linux_y_distribuciones() -> R {
    use entorno::distribuciones::{Avance, Distribucion, Situacion, renglon_de_paso};
    use entorno::linux::{Aplicacion, Final, Trabajo};

    let trabajo = Trabajo {
        distribucion: String::from("arch"),
        argumentos: alloc::vec![String::from("pacman"), String::from("-S"), String::from("htop")],
        entorno: alloc::vec![String::from("LANG=C")],
        directorio: String::from("/personas/ana"),
        terminal: Some((120, 40)),
        ancla: true,
        escritorio: false,
        nuvarok: true,
    };
    let mut e = Escritor::default();
    trabajo.escribir(&mut e);
    let otro = Trabajo::leer(&mut Lector(&e.0)).en("Trabajo")?;
    exigir(otro == trabajo, || format!("Trabajo volvió como {:?}", otro))?;

    let aplicacion = Aplicacion {
        distribucion: String::from("debian"),
        id: String::from("gimp"),
        nombre: String::from("GIMP"),
        comentario: String::from("imágenes"),
        argumentos: alloc::vec![String::from("gimp")],
        en_terminal: true,
    };
    let mut e = Escritor::default();
    aplicacion.escribir(&mut e);
    let otra = Aplicacion::leer(&mut Lector(&e.0)).en("Aplicacion")?;
    exigir(otra == aplicacion, || format!("Aplicacion volvió como {:?}", otra))?;

    for situacion in [Situacion::SinInstalar, Situacion::Lista, Situacion::EnCurso, Situacion::AMedias] {
        let d = Distribucion { id: String::from("arch"), gestor: String::from("pacman"), situacion, ..Distribucion::default() };
        let mut e = Escritor::default();
        d.escribir(&mut e);
        let otra = Distribucion::leer(&mut Lector(&e.0)).en("Distribucion")?;
        exigir(otra == d, || format!("Distribucion volvió como {:?}", otra))?;
    }
    let paso = Avance::Paso { texto: String::from("bajando"), hecho: 3, total: 4 };
    for a in [paso, Avance::Lista, Avance::Fallo(String::from("sin red"))] {
        let otro = Avance::leer(&a.bytes()).en("Avance")?;
        exigir(otro == a, || format!("{:?} volvió como {:?}", a, otro))?;
    }
    for f in [Final::Codigo(3), Final::Senal(2)] {
        let otro = Final::leer(&f.bytes()).en("Final")?;
        exigir(otro == f, || format!("{:?} volvió como {:?}", f, otro))?;
    }
    let renglones = [renglon_de_paso("a", 1, 4), renglon_de_paso("a", 9, 4), renglon_de_paso("a", 9, 0)];
    exigir(renglones == ["a: 25%", "a: 100%", "a"], || format!("avance: {:?}", renglones))?;
    Ok(String::new())
}

fn ida_y_vuelta() -> R {
    let estado = Estado {
        persona: String::from("ana"),
        maquina: String::from("nuvarok"),
        instalado: true,
        hay_video: false,
        encendido_ns: 1,
        memoria_total: 2,
        memoria_libre: 3,
        cpus: 4,
        procesos: 5,
        hilos: 6,
        uso_milesimas: 7,
    };
    let mut e = Escritor::default();
    estado.escribir(&mut e);
    let otro = Estado::leer(&mut Lector(&e.0)).en("Estado")?;
    exigir(format!("{:?}", otro) == format!("{:?}", estado), || format!("Estado volvió como {:?}", otro))?;

    let basico = Basico { persona: String::from("ana"), contrasena: b"contra".to_vec(), super_sudo: "llave ñ".as_bytes().to_vec(), particion: [7; 16] };
    let mut e = Escritor::default();
    basico.escribir(&mut e);
    let otro = Basico::leer(&mut Lector(&e.0)).en("Basico")?;
    exigir(format!("{:?}", otro) == format!("{:?}", basico), || format!("Basico volvió como {:?}", otro))?;

    let tecla = Tecla { codigo: 0x1b, caracter: Some('ñ'), ctrl: true, alt: false, mayus: true, superior: false, presionada: true };
    for entrada in [Entrada::Tecla(tecla), Entrada::Tamano(120, 40)] {
        let otra = Entrada::leer(&entrada.bytes()).en("Entrada")?;
        exigir(otra == entrada, || format!("{:?} volvió como {:?}", entrada, otra))?;
    }

    let sucesos = [
        Suceso::Tecla(tecla),
        Suceso::Raton { x: -3, y: 4, botones: 5, cambiados: 6 },
        Suceso::Rueda { x: 1, y: 2, pasos: -1 },
        Suceso::Fuera,
        Suceso::Tamano { ancho: 800, alto: 600 },
        Suceso::Foco(true),
        Suceso::Cerrar,
        Suceso::Tema,
    ];
    for s in &sucesos {
        let otro = Suceso::leer(&s.bytes()).en("Suceso")?;
        exigir(otro == *s, || format!("{:?} volvió como {:?}", s, otro))?;
    }

    let tema = Tema { fondo: 1, texto: 2, tenue: 3, acento: 4, realce: 5, error: 6, escala: 2, radio: 8 };
    let mut e = Escritor::default();
    tema.escribir(&mut e);
    let otro = Tema::leer(&mut Lector(&e.0)).en("Tema")?;
    exigir(otro == tema, || format!("Tema volvió como {:?}", otro))?;

    let disco = entorno::ancla::Disco {
        id: 1,
        tamano_bloque: 512,
        bloques: 1 << 40,
        nombre: String::from("USB"),
        arranque: true,
        interno: true,
        armado: true,
    };
    let mut e = Escritor::default();
    disco.escribir(&mut e);
    let otro = entorno::ancla::Disco::leer(&mut Lector(&e.0)).en("Disco")?;
    exigir(otro == disco, || format!("Disco volvió como {:?}", otro))?;

    linux_y_distribuciones()?;

    Ok(dice("escribió y leyó Estado, Basico, Entrada, Suceso (los 8), Tema, Disco y lo de Linux", "todos iguales"))
}
