//! La entrada a Nuvarok: encendidos los servicios, lanza `sistema.elf` con
//! conexiones a los servicios que quedaron corriendo y, si cae, lo vuelve a
//! lanzar. Mientras `sistema` vive, `inicio` no escribe en la consola y
//! conserva vivos los servicios.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use entorno::sistema::{NOMBRE_ARCHIVO, recibe};
use nv::consola::color;
use nv::interfaz::{PLAZO_INFINITO, TipoRecurso, papel, senales};
use nv::lanzar::{Archivo, Entrega, lanzar};
use nv::tiempo::{Duracion, plazo_en};
use nv::{Canal, Error, Grupo, Inicio, Manija, Proceso, println};

use crate::ctx::Ctx;
use crate::medir::Grabador;
use crate::pruebas;

/// Lo que se espera con el resumen de las pruebas a la vista antes de entrar, y
/// antes de volver a lanzar, para leer por qué cayó.
pub const ESPERA_SEGUNDOS: u64 = 15;
/// La primera vez y tres más.
const VECES: u32 = 4;

/// Las conexiones de las secciones cuyos servicios quedaron corriendo.
pub struct Vivos<'a> {
    pub usb: Option<&'a pruebas::usb::Prueba>,
    pub wifi: Option<&'a pruebas::wifi::Prueba>,
    pub video: Option<&'a pruebas::video::Prueba>,
    pub red: Option<&'a pruebas::red::Prueba>,
    pub energia: Option<&'a politica_energia::Cliente>,
    pub disco: Option<&'a pruebas::disco::Servicio>,
    pub sonido: Option<&'a sonido::Cliente>,
    pub bluetooth: Option<&'a bluetooth::Cliente>,
    pub entrada: Option<&'a ::entrada::Cliente>,
    pub impresion: Option<&'a Canal>,
    pub buses: Option<&'a Canal>,
    pub camara: Option<&'a Canal>,
    /// Solo dentro de una máquina virtual.
    pub integracion: Option<&'a Canal>,
}

fn canal(c: Canal, nombre: &str) -> Entrega {
    Entrega { manija: c.en_manija(), papel: papel::CANAL, indice: 0, nombre: String::from(nombre) }
}

fn copia(m: &Manija) -> Result<Manija, String> {
    m.duplicar_igual().map_err(|e| format!("duplicar la manija: {} ({:?})", e.nombre(), e))
}

/// Los archivos del paquete de arranque que `sistema` no usa: los controladores,
/// que los reparte el catálogo, y lo que solo usan las pruebas.
fn ajeno_a_sistema(nombre: &str) -> bool {
    let n = nombre.to_ascii_lowercase();
    n == ::controlador::catalogo::ARCHIVO
        || n.eq_ignore_ascii_case(::controlador::indice::ARRANQUE)
        || n.starts_with("prueba-")
        || n.starts_with("libprueba.")
        || n.ends_with(".img")
}

/// Todo lo que `sistema` recibe menos el grupo. Lo que falte se anota en
/// `faltan` y no impide lo demás.
pub fn conexiones(
    ctx: &Ctx,
    inicio: &Inicio,
    vivos: &Vivos<'_>,
    hora: Option<&hora::Cliente>,
    faltan: &mut Vec<String>,
) -> Vec<Entrega> {
    let mut entregas = Vec::new();
    let mut dar = |nombre: &str, c: Option<Result<Canal, String>>| match c {
        Some(Ok(c)) => entregas.push(canal(c, nombre)),
        Some(Err(t)) => faltan.push(format!("{}: {}", nombre, t)),
        None => faltan.push(format!("{}: su servicio no corre", nombre)),
    };
    let error = |e: Error| format!("{} ({:?})", e.nombre(), e);
    dar(recibe::USB, vivos.usb.map(|p| p.cliente().conectar_canal().map_err(error)));
    dar(recibe::ENTRADA, vivos.entrada.map(|c| c.conectar_canal().map_err(error)));
    dar(recibe::VIDEO, vivos.video.map(|p| p.conectar_canal_con_mando().map_err(|f| format!("{}", f))));
    dar(recibe::RED, vivos.red.map(|p| p.conectar_canal().map_err(|f| format!("{}", f))));
    dar(recibe::WIFI, vivos.wifi.map(|p| p.cliente().conectar_canal().map_err(|f| format!("{}", f))));
    dar(recibe::HORA, hora.map(|c| c.conectar_canal().map_err(error)));
    dar(recibe::SONIDO, vivos.sonido.map(|c| c.conectar_con_mando().map(|c| c.en_canal()).map_err(|e| e.texto)));
    dar(recibe::BLUETOOTH, vivos.bluetooth.map(|c| c.conectar_otro().map(|c| c.en_canal()).map_err(|f| f.texto)));
    dar(recibe::IMPRESION, vivos.impresion.map(|c| c.manija().duplicar_igual().map(Canal::desde_manija).map_err(error)));
    dar(recibe::BUSES, vivos.buses.map(|c| c.manija().duplicar_igual().map(Canal::desde_manija).map_err(error)));
    dar(recibe::CAMARA, vivos.camara.map(|c| c.manija().duplicar_igual().map(Canal::desde_manija).map_err(error)));
    // Fuera de una máquina virtual no hay nada que dar ni nada que echar en falta.
    if let Some(c) = vivos.integracion {
        dar(recibe::INTEGRACION, Some(c.manija().duplicar_igual().map(Canal::desde_manija).map_err(error)));
    }
    dar(recibe::ENERGIA, vivos.energia.map(|c| {
        c.conectar().and_then(|otra| otra.canal().duplicar_igual()).map(Canal::desde_manija).map_err(error)
    }));
    // `sistema` se la da al ancla, que decide quién escribe.
    dar(recibe::DISCO, vivos.disco.map(|s| s.completa.conectar_canal(false).map_err(error)));
    let arranque = crate::guardar::disco_de_arranque(inicio, vivos.usb, vivos.disco).and_then(|origen| {
        let (clase, numero) = origen.numeros();
        let (lectura, escritura) = Canal::crear().map_err(error)?;
        escritura.escribir(&[clase.to_le_bytes(), numero.to_le_bytes()].concat()).map_err(error)?;
        Ok(lectura)
    });
    dar(recibe::ARRANQUE, Some(arranque));
    match ctx.raiz().map_err(|f| format!("{}", f)).and_then(|r| copia(r)) {
        Ok(manija) => entregas.push(Entrega { manija, papel: papel::RECURSO_RAIZ, indice: 0, nombre: String::new() }),
        Err(t) => faltan.push(format!("recurso raíz: {}", t)),
    }
    // Un mensaje lleva 64 manijas: lo que `sistema` no usa no va.
    for p in inicio.programas_con_indice().iter().filter(|p| !ajeno_a_sistema(&p.nombre)) {
        match copia(&p.memoria) {
            Ok(manija) => entregas.push(Entrega { manija, papel: papel::PROGRAMA, indice: p.indice, nombre: p.nombre.clone() }),
            Err(t) => faltan.push(format!("{}: {}", p.nombre, t)),
        }
    }
    entregas
}

/// Lanza `sistema.elf` en un grupo propio, que es el que recibe como raíz: al
/// terminarlo no queda nada de lo que haya lanzado.
pub fn lanzar_sistema(ctx: &Ctx, inicio: &Inicio, mut entregas: Vec<Entrega>) -> Result<(Grupo, Proceso), String> {
    let raiz = ctx.grupo().map_err(|f| format!("{}", f))?;
    let grupo = raiz.crear_hijo(0).map_err(|e| format!("GrupoCrear: {} ({:?})", e.nombre(), e))?;
    entregas.push(Entrega { manija: copia(&grupo)?, papel: papel::GRUPO_RAIZ, indice: 0, nombre: String::new() });
    let programa = inicio
        .programas_con_indice()
        .iter()
        .find(|p| p.nombre.eq_ignore_ascii_case(NOMBRE_ARCHIVO))
        .ok_or_else(|| format!("el paquete de arranque no trae «{}»", NOMBRE_ARCHIVO))?;
    let archivo = Archivo::entero(NOMBRE_ARCHIVO, &programa.memoria).map_err(|e| format!("medir sistema.elf: {}", e.nombre()))?;
    let lanzado = lanzar(&grupo, "sistema", &archivo, &[], entregas).map_err(|f| format!("lanzar sistema.elf: {}", f))?;
    Ok((grupo, lanzado.proceso))
}

/// El servicio de hora para la máquina ya en uso (el de la prueba terminó).
fn lanzar_hora(ctx: &Ctx, inicio: &Inicio, red: Option<&pruebas::red::Prueba>) -> Result<hora::Cliente, String> {
    let programa = inicio
        .programas_con_indice()
        .iter()
        .find(|p| p.nombre.eq_ignore_ascii_case(hora::NOMBRE_ARCHIVO))
        .ok_or_else(|| format!("el paquete de arranque no trae «{}»", hora::NOMBRE_ARCHIVO))?;
    let red = red.ok_or_else(|| String::from("la red no corre"))?;
    let canal_red = red.conectar_canal().map_err(|f| format!("{}", f))?;
    let raiz = ctx.raiz().map_err(|f| format!("{}", f))?;
    let (propio, del_servicio) = Canal::crear().map_err(|e| format!("CanalCrear: {}", e.nombre()))?;
    let mut entregas = alloc::vec![canal(del_servicio, hora::NOMBRE_CANAL), canal(canal_red, hora::NOMBRE_RED)];
    for (tipo, nombre) in [(TipoRecurso::Reloj, hora::NOMBRE_RELOJ), (TipoRecurso::Energia, nv::energia::NOMBRE_ENTREGA)] {
        let r = raiz.derivar(tipo).map_err(|e| format!("derivar {:?}: {}", tipo, e.nombre()))?;
        entregas.push(Entrega { manija: r.en_manija(), papel: papel::RECURSO, indice: tipo as u32, nombre: String::from(nombre) });
    }
    let archivo = Archivo::entero(hora::NOMBRE_ARCHIVO, &programa.memoria).map_err(|e| format!("medir hora.elf: {}", e.nombre()))?;
    let grupo = ctx.grupo().map_err(|f| format!("{}", f))?;
    lanzar(grupo, hora::NOMBRE_PROCESO, &archivo, &[], entregas).map_err(|f| format!("lanzar hora.elf: {}", f))?;
    Ok(hora::Cliente::nuevo(propio))
}

fn decir(texto: &str) {
    println!("{}{}{}", color::ROJO_VIVO, texto, color::REINICIAR);
}

/// Cómo terminó el proceso, completo.
pub fn final_de(proceso: &Proceso) -> String {
    match proceso.codigo_salida() {
        Ok(c) => match Error::desde_codigo(-c) {
            Some(e) if c < 0 => format!("código {} ({})", c, e.nombre()),
            _ => format!("código {}", c),
        },
        Err(e) => format!("sin código de salida: {} ({:?})", e.nombre(), e),
    }
}

pub fn esperar() {
    let _ = nv::llamada::dormir(plazo_en(Duracion::desde_s(ESPERA_SEGUNDOS)));
}

/// Entra a Nuvarok. Vuelve solo si `sistema` no se sostuvo.
pub fn entrar(ctx: &Ctx, inicio: &Inicio, vivos: &Vivos<'_>, grabador: Option<&Grabador>) {
    nv::medir::hito("servicios encendidos");
    if let Some(g) = grabador {
        g.guardar_en(inicio, vivos.usb);
    }
    let hora = match lanzar_hora(ctx, inicio, vivos.red) {
        Ok(c) => Some(c),
        Err(t) => {
            decir(&format!("no hay servicio de hora: {}", t));
            None
        }
    };
    for vez in 1..=VECES {
        let mut faltan = Vec::new();
        let mut entregas = conexiones(ctx, inicio, vivos, hora.as_ref(), &mut faltan);
        match grabador.map(Grabador::canal) {
            Some(Ok(c)) => entregas.push(canal(c, recibe::MEDICION)),
            Some(Err(t)) => faltan.push(format!("{}: {}", recibe::MEDICION, t)),
            None => {}
        }
        for f in &faltan {
            decir(&format!("sistema se lanza sin {}", f));
        }
        match lanzar_sistema(ctx, inicio, entregas) {
            Ok((grupo, proceso)) => {
                let espera = proceso.esperar(senales::TERMINADO, PLAZO_INFINITO);
                let como = match espera {
                    Ok(_) => final_de(&proceso),
                    Err(e) => format!("no se pudo esperar: {} ({:?})", e.nombre(), e),
                };
                if let Err(e) = grupo.terminar(0) {
                    decir(&format!("no se pudo terminar lo que sistema lanzó: {} ({:?})", e.nombre(), e));
                }
                decir(&format!("\nsistema terminó: {}", como));
            }
            Err(t) => decir(&t),
        }
        if vez < VECES {
            println!("se vuelve a lanzar en {} segundos ({} de {})", ESPERA_SEGUNDOS, vez, VECES - 1);
            esperar();
        }
    }
    decir("sistema no se sostiene; no se vuelve a lanzar");
}
