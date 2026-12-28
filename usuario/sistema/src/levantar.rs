//! `levantar()`: monta la instalación (si la hay) y arranca `usuarios`, `ancla`
//! y `configuracion`. Es el mismo camino al arrancar, al terminar de instalar y
//! cuando uno de esos servicios cae. Nada de lo que falle detiene lo demás: se
//! anota completo y se sigue con lo que quede.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use archivos::discos;
use biblioteca as nv;
use comun::archivos::{ErrorArchivos, TipoNodo};
use comun::bloques::AparatoBloques;
use entorno::ancla::{self, Ancla};
use entorno::codec::Escritor;
use entorno::configuracion::{self, Configuracion};
use entorno::{distribuciones, sesion, sistema};
use nv::interfaz::{TipoRecurso, senales};
use nv::tiempo::{Duracion, plazo_en};
use nv::{Canal, Grupo, Proceso};

use crate::base::{self, Base};

/// La contraseña de la cuenta del dueño: al azar y guardada donde solo él
/// lee. Quien escribe el super sudo entra como dueño con ella. Existe si y solo
/// si la instalación terminó.
pub const CLAVE_DUENO: &str = "/sistema/dueno.clave";
pub const DUENO: &str = "dueno";

const ESPERA: Duracion = Duracion::desde_s(30);

/// Para qué se levanta.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Para {
    /// El arranque, o la caída de un servicio: una instalación sin terminar no
    /// se usa.
    Arranque,
    /// El instalador acaba de preparar la partición con ese GUID único y
    /// todavía no hay cuentas.
    Instalar([u8; 16]),
    /// La prueba de `inicio`: todo en memoria, sin leer ningún aparato.
    Prueba,
}

pub enum Disco {
    /// No hay partición de sistema: todo vive en memoria.
    Memoria,
    Montado,
    /// La hay (o no se pudo saber) y no se pudo usar; se sigue en memoria.
    Fallo(String),
}

pub struct Maquina {
    grupo: Option<Grupo>,
    /// Los tres servicios, en el orden en que arrancaron.
    pub procesos: Vec<(&'static str, Proceso)>,
    /// La primera conexión con `usuarios`, sin sesión.
    pub usuarios: Option<usuarios::Cliente>,
    pub ancla: Option<Ancla>,
    /// El servicio que arma volúmenes con varios discos. Va en su propio grupo:
    /// termina después de que se desmonte lo suyo.
    pub capas: Option<(capas::Cliente, Proceso, Grupo)>,
    pub configuracion: Option<Configuracion>,
    /// La primera conexión con `distribuciones` y su proceso. No es de los tres
    /// de arriba: si cae, no se cierra nada y se vuelve a levantar al usarla.
    pub distribuciones: Option<(Canal, Proceso)>,
    pub disco: Disco,
    pub instalada: bool,
    pub avisos: Vec<String>,
}

/// Si algo montado está en `punto`.
fn montado_en(archivos: &archivos::Cliente, punto: &str) -> bool {
    archivos.montajes().is_ok_and(|m| m.iter().any(|x| x.punto == punto))
}

/// Una partición de sistema que hay en algún disco.
struct Candidata {
    disco: discos::Disco,
    arranque: bool,
    unica: [u8; 16],
    primero: u64,
    cantidad: u64,
}

fn montar_disco(base: &Base, archivos: &archivos::Cliente, para: Para, avisos: &mut Vec<String>) -> Disco {
    // Si al soltar no se pudo desmontar, sigue siendo el mismo montaje: montar
    // otro encima daría dos volúmenes sobre la misma partición.
    if montado_en(archivos, sistema::PUNTO_DISCO) {
        return Disco::Montado;
    }
    let discos = match conexiones_de_discos(base) {
        Ok(d) => d,
        Err(texto) => return Disco::Fallo(texto),
    };
    let mut fallos = Vec::new();
    let mut candidatas = buscar(&discos, base.arranque, &mut fallos, avisos);
    if let Para::Instalar(unica) = para {
        candidatas.retain(|c| c.unica == unica);
    }
    for c in &candidatas {
        match usar(&discos, c, archivos, para, avisos) {
            Ok(()) => {
                avisos.append(&mut fallos);
                return Disco::Montado;
            }
            Err(texto) => fallos.push(format!("disco «{}»: {}", c.disco.nombre, texto)),
        }
    }
    if fallos.is_empty() { Disco::Memoria } else { Disco::Fallo(fallos.join("; ")) }
}

fn conexiones_de_discos(base: &Base) -> Result<discos::Discos, String> {
    if base.usb.is_none() && base.disco.is_none() {
        return Err(String::from("inicio no dio la conexión con ningún servicio de discos"));
    }
    let otra = |que: &str, e: nv::Error| format!("otra conexión con {}: {} ({:?})", que, e.nombre(), e);
    Ok(discos::Discos {
        usb: base.usb.as_ref().map(|c| c.conectar()).transpose().map_err(|e| otra("usb", e))?,
        internos: base.disco.as_ref().map(|c| c.conectar(false)).transpose().map_err(|e| otra("disco", e))?,
        armados: None,
    })
}

/// Las particiones de sistema de todos los discos; primero las del disco desde
/// el que arrancó Nuvarok. En `fallos` queda lo que impide saber si ese disco
/// tiene una; lo que pase con los demás solo se avisa.
fn buscar(discos: &discos::Discos, arranque: Option<discos::Origen>, fallos: &mut Vec<String>, avisos: &mut Vec<String>) -> Vec<Candidata> {
    let mut lista = discos.listar();
    if arranque.is_some_and(|o| lista.discos.iter().all(|d| d.origen != o)) {
        fallos.push(format!("no está el disco desde el que arrancó Nuvarok: {}", lista.fallos.join("; ")));
    } else if (discos.usb.is_some() && !lista.usb) || (discos.internos.is_some() && !lista.internos) {
        avisos.append(&mut lista.fallos);
    }
    lista.discos.sort_by_key(|d| arranque != Some(d.origen));
    let mut candidatas = Vec::new();
    for d in lista.discos {
        let es_arranque = arranque == Some(d.origen);
        let tamano = d.tamano_bloque;
        let mut entero = discos.bloques(&d, 0, d.bloques, true);
        let tabla = disco::gpt::leer_tabla(tamano, d.bloques, &mut |lba, n| {
            let mut v = vec![0u8; n as usize * tamano as usize];
            match entero.leer(lba, &mut v) {
                Ok(()) => Ok(v),
                Err(e) => {
                    let detalle = entero.ultimo_error().map(|u| u.1.clone()).unwrap_or_default();
                    Err(format!("leer la GPT del disco «{}», {} bloques desde el {}: {:?} {}", d.nombre, n, lba, e, detalle))
                }
            }
        });
        let tabla = match tabla {
            Ok(t) => t,
            Err(texto) => {
                if es_arranque { fallos.push(texto) } else { avisos.push(texto) }
                continue;
            }
        };
        let antes = candidatas.len();
        for p in &tabla.particiones {
            if disco::gpt::guid_a_texto(&p.tipo).eq_ignore_ascii_case(sistema::TIPO_SISTEMA) {
                candidatas.push(Candidata {
                    disco: d.clone(),
                    arranque: es_arranque,
                    unica: p.unica,
                    primero: p.primer_lba,
                    cantidad: p.sectores(),
                });
            }
        }
        if es_arranque && candidatas.len() == antes && tabla.info.estado != disco::estado_gpt::VALIDA {
            avisos.push(format!("la GPT del disco de arranque no está entera (estado {}) y no se ve partición de sistema", tabla.info.estado));
        }
    }
    candidatas
}

/// Monta la partición y comprueba que sirva para lo que se levanta.
fn usar(
    discos: &discos::Discos,
    c: &Candidata,
    archivos: &archivos::Cliente,
    para: Para,
    avisos: &mut Vec<String>,
) -> Result<(), String> {
    match archivos.crear_directorio(sistema::PUNTO_DISCO, 0o755) {
        Err(e) if e.archivos() != Some(ErrorArchivos::YaExiste) => return Err(format!("crear {}: {}", sistema::PUNTO_DISCO, e)),
        _ => {}
    }
    // Montar puede tardar segundos (un diario pendiente en un medio lento) y la
    // pantalla está recién limpiada: que diga qué se espera (E-282).
    nv::println!("\nAbriendo la instalación del disco «{}»...", c.disco.nombre);
    let (_, r) = discos
        .montar(archivos, sistema::PUNTO_DISCO, &c.disco, c.primero, c.cantidad, "", &Default::default())
        .map_err(|e| format!("montar la partición de sistema ({} bloques desde el {}): {}", c.cantidad, c.primero, e))?;
    if para == Para::Arranque {
        let ruta = format!("{}{}", sistema::PUNTO_DISCO, CLAVE_DUENO);
        let motivo = match archivos.atributos(&ruta) {
            Ok(_) => None,
            Err(e) if e.archivos() == Some(ErrorArchivos::NoExiste) => {
                Some(format!("la partición de sistema está sin terminar de instalar (no tiene {})", ruta))
            }
            Err(e) => Some(format!("leer {}: {}", ruta, e)),
        };
        if let Some(motivo) = motivo {
            if let Err(e) = archivos.desmontar(sistema::PUNTO_DISCO, false) {
                avisos.push(format!("desmontar {}: {}", sistema::PUNTO_DISCO, e));
            }
            return Err(motivo);
        }
    }
    if !c.arranque {
        avisos.push(format!("la instalación está en el disco «{}»", c.disco.nombre));
    }
    if r.solo_lectura {
        avisos.push(format!("la partición de sistema quedó de solo lectura: {}", r.motivo_solo_lectura));
    }
    avisos.extend(r.avisos);
    Ok(())
}

/// Crea un directorio; que ya exista no es un fallo.
fn directorio(archivos: &archivos::Cliente, ruta: &str, avisos: &mut Vec<String>) {
    if let Err(e) = archivos.crear_directorio(ruta, 0o755)
        && e.archivos() != Some(ErrorArchivos::YaExiste)
    {
        avisos.push(format!("crear {}: {}", ruta, e));
    }
}

/// `/sistema`, `/personas` y `/linux`: enlaces a la partición o directorios en memoria.
fn preparar_directorios(archivos: &archivos::Cliente, montado: bool, avisos: &mut Vec<String>) {
    let enlaces = [("/sistema", "/disco/sistema"), ("/personas", "/disco/personas"), (entorno::linux::RUTA, "/disco/linux")];
    for (ruta, destino) in enlaces {
        let actual = archivos.atributos_sin_seguir(ruta).ok().map(|a| a.tipo);
        let es_enlace = actual == Some(TipoNodo::EnlaceSimbolico);
        if !montado {
            if es_enlace && let Err(e) = archivos.borrar(ruta) {
                avisos.push(format!("quitar el enlace {}: {}", ruta, e));
            }
            directorio(archivos, ruta, avisos);
            continue;
        }
        directorio(archivos, destino, avisos);
        if es_enlace {
            continue;
        }
        if actual.is_some() {
            // Lo que había en memoria no se borra: queda a un lado.
            let hecho = (1..100u32).any(|n| {
                let otro = format!("{}.memoria-{}", ruta, n);
                archivos.atributos_sin_seguir(&otro).is_err() && archivos.renombrar(ruta, &otro).is_ok()
            });
            if !hecho {
                avisos.push(format!("no se pudo apartar el {} que estaba en memoria", ruta));
            }
        }
        if let Err(e) = archivos.crear_simbolico(ruta, destino) {
            avisos.push(format!("enlazar {} → {}: {}", ruta, destino, e));
        }
    }
}

/// Un hilo que lee del firmware lo que pida el wifi, que no tiene ese recurso. Sin
/// una tarjeta que lo necesite no se pide nada. Termina cuando el servicio lo suelta.
fn leer_para_wifi(base: &Base, w: &wifi::Cliente) -> Result<(), String> {
    let mal = |que: &str, e: nv::Error| format!("{}: {} ({:?})", que, e.nombre(), e);
    let raiz = base.raiz.as_ref().ok_or_else(|| String::from("el mensaje inicial no trajo el recurso raíz"))?;
    let raiz = nv::Recurso::desde_manija(raiz.duplicar_igual().map_err(|e| mal("duplicar el recurso raíz", e))?);
    let (nuestro, suyo) = base::par()?;
    nv::hilo::lanzar("equipo-wifi", move || {
        wifi::del_equipo::atender(&nuestro, &raiz);
        0
    })
    .map_err(|e| mal("crear el hilo", e))?;
    w.lector_del_equipo(&suyo).map_err(|f| f.texto)
}

/// Otra conexión con `archivos` con la credencial de esta.
pub fn conexion_archivos(archivos: &archivos::Cliente) -> Result<Canal, String> {
    let (credencial, _) = archivos.credencial().map_err(|e| format!("credencial de archivos: {}", e))?;
    Ok(archivos.crear_conexion(&credencial, 0).map_err(|e| format!("otra conexión con archivos: {}", e))?.en_canal())
}

/// Una sesión nueva del dueño de la máquina.
pub fn sesion_dueno(
    primera: &usuarios::Cliente,
    archivos: &archivos::Cliente,
) -> Result<(usuarios::Cliente, usuarios::cliente::Entrada), String> {
    let clave = archivos.leer_todo(CLAVE_DUENO).ok();
    let c = primera.abrir_conexion().map_err(|e| format!("otra conexión con usuarios: {}", e))?.con_origen("sistema");
    let entrada = c.entrar(DUENO, clave.as_deref().unwrap_or(b"")).map_err(|e| format!("entrar como dueño: {}", e))?;
    Ok((c, entrada))
}

fn lanzar_usuarios(base: &Base, grupo: &Grupo, archivos: &archivos::Cliente) -> Result<(usuarios::Cliente, Proceso), String> {
    let (nuestro, suyo) = base::par()?;
    let mut entregas = vec![
        base::entrega(suyo, usuarios::NOMBRE_CANAL),
        base::entrega(conexion_archivos(archivos)?, usuarios::NOMBRE_ARCHIVOS),
    ];
    // Sin ella `usuarios` corre igual, sin huella.
    if let Some(b) = &base.buses {
        match base::conectar_huellas(b) {
            Ok(c) => entregas.push(base::entrega(c, usuarios::NOMBRE_PLATAFORMA)),
            Err(t) => nv::println!("sistema: usuarios corre sin huella: {}", t),
        }
    }
    let l = base.lanzar(grupo, "usuarios.elf", entregas)?;
    Ok((usuarios::Cliente::nuevo(nuestro).con_plazo(ESPERA), l.proceso))
}

pub fn lanzar_capas(base: &Base) -> Result<(capas::Cliente, Proceso, Grupo), String> {
    let grupo = base.grupo_hijo()?;
    let (nuestro, suyo) = base::par()?;
    let entregas = vec![base::entrega(suyo, capas::NOMBRE_CANAL), base.entrega_recurso(TipoRecurso::Energia, nv::energia::NOMBRE_ENTREGA)?];
    let l = base.lanzar(&grupo, "capas.elf", entregas)?;
    Ok((capas::Cliente::nuevo(nuestro), l.proceso, grupo))
}

fn lanzar_ancla(
    base: &Base,
    grupo: &Grupo,
    archivos: &archivos::Cliente,
    usuarios: &usuarios::Cliente,
    capas: Option<&capas::Cliente>,
) -> Result<(Ancla, Proceso), String> {
    let (nuestro, suyo) = base::par()?;
    let mut entregas = vec![
        base::entrega(suyo, ancla::NOMBRE_CANAL),
        base::entrega(conexion_archivos(archivos)?, sesion::ARCHIVOS),
        base::entrega(sesion_dueno(usuarios, archivos)?.0.en_canal(), sesion::USUARIOS),
        base.entrega_raiz()?,
    ];
    if let Some(usb) = &base.usb {
        let c = usb.conectar_canal().map_err(|e| format!("otra conexión con usb: {} ({:?})", e.nombre(), e))?;
        entregas.push(base::entrega(c, sesion::USB));
    }
    if let Some(d) = &base.disco {
        let c = d.conectar_canal(false).map_err(|e| format!("otra conexión con disco: {} ({:?})", e.nombre(), e))?;
        entregas.push(base::entrega(c, sistema::recibe::DISCO));
    }
    if let Some(c) = capas {
        let c = c.conectar_canal(false).map_err(|e| format!("otra conexión con capas: {}", e))?;
        entregas.push(base::entrega(c, sistema::recibe::CAPAS));
    }
    if let Some(origen) = base.arranque {
        let (clase, numero) = origen.numeros();
        let mut e = Escritor::default();
        e.u32(clase).u32(numero);
        entregas.push(base::entrega(base::mensaje(&e.0)?, sistema::recibe::ARRANQUE));
    }
    let l = base.lanzar(grupo, ancla::NOMBRE_ARCHIVO, entregas)?;
    let mut a = Ancla::nueva(nuestro);
    a.0.espera = ESPERA;
    Ok((a, l.proceso))
}

fn lanzar_configuracion(
    base: &Base,
    grupo: &Grupo,
    archivos: &archivos::Cliente,
    usuarios: &usuarios::Cliente,
    ancla: Option<&Ancla>,
) -> Result<(Configuracion, Proceso), String> {
    let (nuestro, suyo) = base::par()?;
    let del_ancla = match ancla {
        Some(a) => a.conectar().map_err(|f| format!("otra conexión con ancla: {}", f))?.0.en_canal(),
        None => base::muerto()?,
    };
    let entregas = vec![
        base::entrega(suyo, configuracion::NOMBRE_CANAL),
        base::entrega(conexion_archivos(archivos)?, sesion::ARCHIVOS),
        base::entrega(sesion_dueno(usuarios, archivos)?.0.en_canal(), sesion::USUARIOS),
        base::entrega(del_ancla, sesion::ANCLA),
    ];
    let l = base.lanzar(grupo, configuracion::NOMBRE_ARCHIVO, entregas)?;
    let mut c = Configuracion::nueva(nuestro);
    c.0.espera = ESPERA;
    Ok((c, l.proceso))
}

pub fn levantar(base: &Base, archivos: &archivos::Cliente, para: Para) -> Maquina {
    let mut avisos = Vec::new();
    let disco = if para == Para::Prueba { Disco::Memoria } else { montar_disco(base, archivos, para, &mut avisos) };
    let montado = matches!(disco, Disco::Montado);
    preparar_directorios(archivos, montado, &mut avisos);
    // Los vínculos de Bluetooth se guardan en el disco del sistema.
    if montado
        && para != Para::Prueba
        && let Some(b) = &base.bluetooth
        && let Err(t) = dar_almacen_bluetooth(b, archivos)
    {
        avisos.push(format!("bluetooth: {}", t));
    }
    // `red` guarda ahí lo emparejado con los teléfonos que anclan por USB.
    if montado
        && para != Para::Prueba
        && let Some(r) = &base.red
        && let Err(t) = conexion_archivos(archivos).and_then(|c| r.almacen(&c).map_err(|e| String::from(e.nombre())))
    {
        avisos.push(format!("darle a red dónde guardar los emparejamientos: {}", t));
    }
    // Lo que mande un teléfono por Bluetooth suena por `sonido`.
    if para != Para::Prueba
        && let (Some(b), Some(s)) = (&base.bluetooth, &base.sonido)
        && let Err(t) = s.conectar().map_err(|e| e.texto).and_then(|c| b.sonido(&c.en_canal()).map_err(|f| f.texto))
    {
        avisos.push(format!("bluetooth: sin audio de un teléfono: {}", t));
    }
    // La red personal de Bluetooth es una interfaz más de `red`.
    if para != Para::Prueba
        && let (Some(b), Some(r)) = (&base.bluetooth, &base.red)
        && let Err(t) = r.conectar_canal().map_err(|e| format!("{}", e)).and_then(|c| b.red(&c).map_err(|f| f.texto))
    {
        avisos.push(format!("bluetooth: sin red personal: {}", t));
    }
    // El audio por el cable de las gráficas que hay que avisarse con el sonido.
    if para != Para::Prueba
        && let (Some(v), Some(s)) = (&base.video, &base.sonido)
        && let Err(t) = dar_puerta_sonido(v, s)
    {
        avisos.push(format!("el sonido por el cable de la gráfica: {}", t));
    }
    // La cámara que va detrás de la gráfica (ISP4).
    if para != Para::Prueba
        && let (Some(v), Some(c)) = (&base.video, &base.camara)
        && let Err(t) = dar_puerta_isp(v, c)
    {
        avisos.push(format!("la cámara detrás de la gráfica: {}", t));
    }
    // Ya se sabe dónde está `/sistema`: ahí van las redes guardadas.
    if para != Para::Prueba
        && let Some(w) = &base.wifi
        && let Err(t) = conexion_archivos(archivos).and_then(|c| w.almacen(&c).map_err(|f| format!("{}", f)))
    {
        avisos.push(format!("darle al wifi dónde guardar sus redes: {}", t));
    }
    if para != Para::Prueba
        && let Some(w) = &base.wifi
        && let Err(t) = leer_para_wifi(base, w)
    {
        avisos.push(format!("wifi: una tarjeta conectada en marcha no sabrá los límites del equipo: {}", t));
    }
    // La impresión se arranca aquí solo si tiene algo que recordar (equipos o
    // trabajos sin imprimir); si no, cuando un programa la pida.
    if para != Para::Prueba
        && let Some(i) = &base.impresion
        && archivos.atributos(impresion::ARCHIVO_GUARDADO).is_ok()
        && let Err(t) = dar_almacen_impresion(i, archivos)
    {
        avisos.push(format!("darle a la impresión lo que tenía guardado: {}", t));
    }
    // Y los APN y PIN de los módems celulares.
    if montado
        && para != Para::Prueba
        && let Some(b) = &base.buses
        && let Err(t) = conexion_archivos(archivos)
            .and_then(|c| modem::mando::dar_almacen(b, &c).map_err(|e| format!("{} ({:?})", e.nombre(), e)))
    {
        avisos.push(format!("darle a los módems dónde guardar lo suyo: {}", t));
    }
    // Y lo que se negó de los periféricos.
    if montado
        && para != Para::Prueba
        && let Some(b) = &base.buses
        && let Err(t) = dar_almacen_buses(b, "periferico", archivos)
    {
        avisos.push(format!("darle a los periféricos dónde guardar lo negado: {}", t));
    }
    if montado
        && para != Para::Prueba
        && let Some(b) = &base.buses
        && let Err(t) = dar_almacen_buses(b, "thunderbolt", archivos)
    {
        avisos.push(format!("darle a Thunderbolt dónde guardar lo aprobado: {}", t));
    }
    // Y lo que se fijó de teclados, ratones y demás.
    if montado
        && para != Para::Prueba
        && let Some(e) = &base.entrada
        && let Err(t) = dar_almacen_entrada(e, archivos)
    {
        avisos.push(format!("darle a la entrada dónde guardar sus ajustes: {}", t));
    }
    let mut m = Maquina {
        grupo: None,
        procesos: Vec::new(),
        usuarios: None,
        ancla: None,
        capas: None,
        configuracion: None,
        distribuciones: None,
        instalada: montado && archivos.atributos(CLAVE_DUENO).is_ok(),
        disco,
        avisos,
    };
    let grupo = match base.grupo_hijo() {
        Ok(g) => g,
        Err(t) => {
            m.avisos.push(t);
            return m;
        }
    };
    match lanzar_usuarios(base, &grupo, archivos) {
        Ok((c, p)) => {
            m.usuarios = Some(c);
            m.procesos.push(("usuarios", p));
        }
        Err(t) => m.avisos.push(t),
    }
    // Solo sirve para lo que se arme con discos internos.
    if para != Para::Prueba && base.disco.is_some() {
        match lanzar_capas(base) {
            Ok(c) => m.capas = Some(c),
            Err(t) => m.avisos.push(t),
        }
    }
    if let Some(u) = &m.usuarios {
        match lanzar_ancla(base, &grupo, archivos, u, m.capas.as_ref().map(|c| &c.0)) {
            Ok((c, p)) => {
                m.ancla = Some(c);
                m.procesos.push(("ancla", p));
            }
            Err(t) => m.avisos.push(t),
        }
        match lanzar_configuracion(base, &grupo, archivos, u, m.ancla.as_ref()) {
            Ok((c, p)) => {
                m.configuracion = Some(c);
                m.procesos.push(("configuracion", p));
            }
            Err(t) => m.avisos.push(t),
        }
        // Una instalación que se cortó a medias deja la cuenta sin contraseña:
        // se termina de poner.
        if m.instalada
            && let Err(t) = asegurar_clave_dueno(u, archivos)
        {
            m.avisos.push(t);
        }
    }
    if let (Some(a), Some(c)) = (&m.ancla, &m.configuracion) {
        let hecho = c.conectar().and_then(|otra| a.configuracion(otra.0.canal()));
        if let Err(f) = hecho {
            m.avisos.push(format!("darle la configuración a ancla: {}", f));
        }
    }
    m.grupo = Some(grupo);
    m
}

pub fn dar_almacen_impresion(primera: &Canal, archivos: &archivos::Cliente) -> Result<(), String> {
    impresion::dar_almacen(primera, conexion_archivos(archivos)?)
}

/// Si el códec de sonido de alguna gráfica necesita que ella lo alimente, le da
/// a `sonido` el canal con `video`. En otro caso a `sonido` no se le habla.
fn dar_puerta_sonido(video: &video::cliente::Cliente, sonido: &sonido::Cliente) -> Result<(), String> {
    let (de_video, de_sonido) = Canal::crear().map_err(|e| format!("CanalCrear: {} ({:?})", e.nombre(), e))?;
    match video.puerta_sonido(&de_video) {
        Ok(()) => {}
        // Lo corriente: ninguna gráfica lo necesita.
        Err(e) if e.error == nv::Error::NoSoportado => return Ok(()),
        Err(e) => return Err(format!("video: {}", e.texto)),
    }
    sonido.puerta_grafica(&de_sonido).map_err(|e| format!("sonido: {}", e.texto))
}

/// Si `video` ofrece el ISP de cámara de su gráfica, le da a `camara`, y solo a
/// ella, el canal para usarlo. A `camara` se le habla solo en ese caso: hacerlo
/// la arranca.
fn dar_puerta_isp(video: &video::cliente::Cliente, camara: &Canal) -> Result<(), String> {
    let (de_video, de_camara) = Canal::crear().map_err(|e| format!("CanalCrear: {} ({:?})", e.nombre(), e))?;
    match video.puerta_isp(&de_video) {
        Ok(()) => {}
        // Lo corriente: ninguna gráfica tiene ISP.
        Err(e) if e.error == nv::Error::NoSoportado => return Ok(()),
        Err(e) => return Err(format!("video: {}", e.texto)),
    }
    let camara = camara.duplicar_igual().map_err(|e| format!("ManijaDuplicar: {} ({:?})", e.nombre(), e))?;
    camara::Cliente::nuevo(Canal::desde_manija(camara)).encargar_puerta_isp(de_camara).map_err(|f| format!("camara: {}", f.texto))
}

/// Le da a `entrada` dónde guardar lo que se fije. Solo acepta la primera vez.
fn dar_almacen_entrada(entrada: &usb::Cliente, archivos: &archivos::Cliente) -> Result<(), String> {
    let canal = entrada.conectar_canal().map_err(|e| format!("otra conexión: {} ({:?})", e.nombre(), e))?;
    ::entrada::Cliente::nuevo(canal)
        .almacen(&conexion_archivos(archivos)?)
        .map_err(|e| format!("{} ({:?})", e.nombre(), e))
}

/// Le dice a una familia de `buses` dónde guardar lo suyo, sin esperar
/// respuesta.
fn dar_almacen_buses(buses: &Canal, familia: &str, archivos: &archivos::Cliente) -> Result<(), String> {
    // Las respuestas de las veces anteriores.
    while buses.leer().is_ok() {}
    let pedido = buses::protocolo::sin_esperar(buses::protocolo::operacion::ALMACEN, familia);
    buses
        .escribir_moviendo(&pedido, alloc::vec![conexion_archivos(archivos)?.en_manija()])
        .map_err(|e| format!("CanalEscribir: {} ({:?})", e.error.nombre(), e.error))
}

/// Una conexión con `buses` que solo lista y abre puertos paralelo, para la
/// impresión.
pub fn dar_buses_impresion(primera: &Canal, buses: &Canal) -> Result<(), String> {
    // Las respuestas de las veces anteriores.
    while buses.leer().is_ok() {}
    let (nuestro, suyo) = base::par()?;
    let mut pedido = alloc::vec![0u8; 4];
    pedido.extend_from_slice(&entorno::llamar::CONECTAR.to_le_bytes());
    pedido.extend_from_slice(b"paralelo");
    buses
        .escribir_moviendo(&pedido, alloc::vec![suyo.en_manija()])
        .map_err(|e| format!("CanalEscribir: {} ({:?})", e.error.nombre(), e.error))?;
    impresion::dar_buses(primera, nuestro)
}

fn dar_almacen_bluetooth(b: &bluetooth::Cliente, archivos: &archivos::Cliente) -> Result<(), String> {
    b.almacen(&conexion_archivos(archivos)?).map_err(|f| f.texto)
}

/// El servicio de distribuciones, con los archivos del dueño y la red. Lo que
/// no corre le llega como canal muerto.
pub fn lanzar_distribuciones(base: &Base, m: &Maquina, archivos: &archivos::Cliente) -> Result<(Canal, Proceso), String> {
    let grupo = m.grupo.as_ref().ok_or_else(|| String::from("no hay grupo de servicios"))?;
    let (nuestro, suyo) = base::par()?;
    let red = match base.red.as_ref().map(|r| r.conectar_canal()) {
        Some(Ok(c)) => c,
        _ => base::muerto()?,
    };
    let del_ancla = match m.ancla.as_ref().map(Ancla::conectar) {
        Some(Ok(a)) => a.0.en_canal(),
        _ => base::muerto()?,
    };
    let de_configuracion = match m.configuracion.as_ref().map(Configuracion::conectar) {
        Some(Ok(c)) => c.0.en_canal(),
        _ => base::muerto()?,
    };
    let entregas = vec![
        base::entrega(suyo, distribuciones::NOMBRE_CANAL),
        base::entrega(conexion_archivos(archivos)?, sesion::ARCHIVOS),
        base::entrega(red, sesion::RED),
        base::entrega(del_ancla, sesion::ANCLA),
        base::entrega(de_configuracion, sesion::CONFIGURACION),
    ];
    let l = base.lanzar(grupo, distribuciones::NOMBRE_ARCHIVO, entregas)?;
    Ok((nuestro, l.proceso))
}

fn asegurar_clave_dueno(primera: &usuarios::Cliente, archivos: &archivos::Cliente) -> Result<(), String> {
    let clave = archivos.leer_todo(CLAVE_DUENO).map_err(|e| format!("leer {}: {}", CLAVE_DUENO, e))?;
    let (c, _) = sesion_dueno(primera, archivos)?;
    let info = c.info_usuario(DUENO).map_err(|e| format!("mirar la cuenta del dueño: {}", e))?;
    if info.contrasena != 2 {
        c.fijar_contrasena(DUENO, &clave).map_err(|e| format!("poner la contraseña del dueño: {}", e))?;
    }
    Ok(())
}

/// Lleva lo sucio al medio y suelta los servicios en orden inverso al que
/// arrancaron. Los clientes que queden de ellos dejan de servir.
pub fn soltar(m: Maquina, archivos: &archivos::Cliente) -> Vec<String> {
    let mut avisos = Vec::new();
    if let Some(a) = &m.ancla {
        match a.discos() {
            Ok(discos) => {
                for d in &discos {
                    if let Err(f) = a.0.pedir(ancla::orden::VACIAR, Escritor::default().u32(d.id), &[]) {
                        avisos.push(format!("vaciar el disco {}: {}", d.nombre, f));
                    }
                }
            }
            Err(f) => avisos.push(format!("pedir a ancla los discos para vaciarlos: {}", f)),
        }
    }
    // Todos a la vez: se necesitan entre sí, y el que quedara vivo se quejaría de
    // haber perdido a los demás (E-275).
    if let Some(g) = &m.grupo {
        let _ = g.terminar(0);
    }
    let distribuciones = m.distribuciones.as_ref().map(|d| ("distribuciones", &d.1));
    for (nombre, p) in distribuciones.into_iter().chain(m.procesos.iter().rev().map(|x| (x.0, &x.1))) {
        let _ = p.terminar(0);
        if let Err(e) = p.esperar(senales::TERMINADO, plazo_en(Duracion::desde_s(3))) {
            avisos.push(format!("{} no terminó: {} ({:?})", nombre, e.nombre(), e));
        }
    }
    if let Err(e) = archivos.vaciar_todo() {
        avisos.push(format!("llevar al disco lo pendiente: {}", e));
    }
    desmontar_discos(archivos, &mut avisos);
    if let Some((c, p, _grupo)) = &m.capas {
        // Deja anotado en los discos que sus volúmenes quedaron bien cerrados.
        if let Err(e) = c.apagar() {
            avisos.push(format!("cerrar los volúmenes armados: {}", e));
        }
        if let Err(e) = p.esperar(senales::TERMINADO, plazo_en(Duracion::desde_s(3))) {
            avisos.push(format!("capas no terminó: {} ({:?})", e.nombre(), e));
            let _ = p.terminar(0);
        }
    }
    avisos
}

/// Desmonta todo lo que esté sobre un disco, también lo que montó alguien
/// por `ancla`: el `ancla` que venga no lo conocería y dejaría escribir encima.
fn desmontar_discos(archivos: &archivos::Cliente, avisos: &mut Vec<String>) {
    let mut montajes = match archivos.montajes() {
        Ok(m) => m,
        Err(e) => {
            avisos.push(format!("listar lo montado: {}", e));
            return;
        }
    };
    montajes.retain(|m| m.disco.is_some());
    // Lo último montado puede estar dentro de lo anterior.
    montajes.sort_by_key(|m| core::cmp::Reverse(m.id));
    for m in montajes {
        // Los programas que acaban de terminar tardan en soltar sus archivos.
        let mut hecho = archivos.desmontar(&m.punto, false);
        for _ in 0..20 {
            if hecho.is_ok() {
                break;
            }
            let _ = nv::llamada::dormir(plazo_en(Duracion::desde_ms(100)));
            hecho = archivos.desmontar(&m.punto, false);
        }
        if let Err(e) = hecho {
            avisos.push(format!("desmontar {}: {}", m.punto, e));
        }
    }
}
