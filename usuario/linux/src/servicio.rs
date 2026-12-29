//! El servicio: recibe los trabajos de la sesión (`entorno::linux`).

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::any::Any;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use biblioteca as nv;
use entorno::ancla::{Ancla, proteccion};
use entorno::codec::{Escritor, Lector};
use entorno::distribuciones::Avance;
use entorno::linux::{Final, Trabajo, orden};
use entorno::llamar::{Fallo, MAX_RESPUESTA, R};
use entorno::servidor::{Atender, Contestacion, Servidor};
use entorno::{Sesion, sesion};
use nv::canal::ManijaRecibida;
use nv::interfaz::{TipoObjeto, senales};
use nv::sinc::Mutex;
use nv::tiempo::{Duracion, Instante, plazo_en};
use nv::{Canal, Error};

use crate::aplicaciones::{self, a_linux, unir};
use crate::archivo::{Abierto, Archivo, Estado, modo, numero_aparato, o};
use crate::contexto::{CONTEXTO, Contexto, Persona, contexto};
use crate::descriptores::Tabla;
use crate::errno::{Errno, Res};
use crate::espera::{Avisable, ev};
use crate::hilo::{Hilo, Timbre};
use crate::mundo::{self, Mundo};
use crate::proceso::{Proceso, Situacion, TABLA};
use crate::procesos::nacer::{self, Primero};
use crate::senales::{Info, num};
use crate::sistema::{Credenciales, Limites, identidad, limite};
use crate::terminal::{Terminal, consola, nuvarok};
use crate::usuario::{Destino, Origen};

pub fn correr(mut inicio: nv::Inicio) -> i64 {
    if let Err(e) = crate::reactor::arrancar() {
        nv::eprintln!("linux: no arrancó el reactor: {} ({:?})", e.nombre(), e);
        return -(e as i64);
    }
    if let Err(t) = teclado::cargar(inicio.programas_con_indice()) {
        nv::eprintln!("linux: {}", t);
    }
    // Antes que la sesión: el canal de quien atiende se llama como el que
    // ella tomaría como cliente.
    let Some(primera) = sesion::tomar_canal(&mut inicio, entorno::linux::NOMBRE_CANAL) else {
        return sesion::falta("linux", entorno::linux::NOMBRE_CANAL);
    };
    if let Err(texto) = armar_contexto(&mut inicio) {
        nv::eprintln!("linux: {}", texto);
        return -(Error::NoEncontrado as i64);
    }
    crate::archivos::virtuales::tomar_recursos(&mut inicio);
    crate::terminal::pty::arrancar();
    crate::terminal::nuvarok::arrancar();
    crate::sistema::energia::arrancar();
    crate::sonido::arrancar();
    crate::camara::arrancar();
    let mut servidor = match Servidor::nuevo("linux") {
        Ok(s) => s,
        Err(e) => {
            nv::eprintln!("linux: no se pudo crear el puerto: {} ({:?})", e.nombre(), e);
            return -(e as i64);
        }
    };
    let fin = servidor.atender(primera, &mut Trabajos);
    terminar_todo();
    fin
}

fn armar_contexto(inicio: &mut nv::Inicio) -> Result<(), String> {
    let red = sesion::tomar_canal(inicio, sesion::RED);
    let sonido = sesion::tomar_canal(inicio, sesion::SONIDO);
    let grupo = inicio.tomar_grupo_raiz().ok_or("el mensaje inicial no trae el grupo de la sesión (papel::GRUPO_RAIZ)")?;
    // Uno propio, dentro del de la sesión: un pánico termina con él todos los
    // programas de una vez.
    let grupo = grupo.crear_hijo(0).map_err(|e| format!("no se pudo crear el grupo de los programas: {}", e.nombre()))?;
    let yo_mismo = nv::llamada::proceso_actual().map_err(|e| format!("no se supo cuál es el proceso propio: {}", e.nombre()))?;
    PRIMERO.store(yo_mismo, Ordering::Release);
    let sesion = Sesion::tomar(inicio).map_err(|c| format!("el mensaje inicial no trae el canal «{}»", c))?;

    let duplicar = |c: &Canal| c.manija().duplicar_igual().map(Canal::desde_manija).map_err(|e| format!("no se pudo duplicar un canal: {}", e.nombre()));
    let usuarios = usuarios::Cliente::nuevo(duplicar(&sesion.usuarios)?);
    let yo = usuarios.yo().map_err(|e| format!("no se supo quién abrió la sesión: {}", e))?;
    let carpeta = match usuarios.info_usuario(&yo.nombre) {
        Ok(i) => i.inicio,
        Err(e) => {
            nv::eprintln!("linux: no se supo la carpeta de «{}»: {}", yo.nombre, e);
            format!("/personas/{}", yo.nombre)
        }
    };
    let persona = Persona { nombre: yo.nombre, uid: yo.uid, gid: yo.gid, grupos: yo.grupos, inicio: carpeta };
    let archivos = Arc::new(archivos::Cliente::nuevo(duplicar(&sesion.archivos)?));
    let configuracion = sesion.configuracion.conectar().map_err(|f| format!("no se pudo conectar con configuracion: {}", f))?;
    if mundo::CONFIGURACION.iniciar(configuracion).is_err()
        || CONTEXTO
            .iniciar(Contexto {
                sesion: Mutex::new(sesion),
                persona,
                archivos,
                red,
                sonido,
                grupo,
                mundos: Mutex::new(Vec::new()),
            })
            .is_err()
    {
        return Err(String::from("el contexto ya estaba iniciado"));
    }
    if !nv::panico::al_morir(al_morir) {
        return Err(String::from("no quedan lugares para lo que corre ante un pánico"));
    }
    Ok(())
}

/// El primer proceso de la personalidad.
static PRIMERO: AtomicU32 = AtomicU32::new(0);

/// Un pánico: los programas comparten la memoria que quedó a medias, así que
/// ninguno sigue. Sin candados ni memoria nueva.
fn al_morir() {
    let Some(c) = CONTEXTO.obtener() else { return };
    // El hilo muere con lo suyo: el proceso propio va al final.
    if crate::procesos::copia::es_de_programa() {
        let _ = nv::llamada::proceso_terminar(PRIMERO.load(Ordering::Acquire), nv::panico::CODIGO_PANICO);
    }
    let _ = nv::llamada::grupo_terminar(c.grupo.en_bruto(), nv::panico::CODIGO_PANICO);
}

/// La sesión se acaba: ningún programa queda corriendo.
fn terminar_todo() {
    for p in TABLA.todos() {
        // Si ya terminó, no hay a quién mandarla.
        let _ = crate::senales::a_proceso(&p, Info::del_sistema(num::KILL));
    }
    let plazo = Instante::ahora() + Duracion::desde_s(2);
    let timbre = Timbre::nuevo();
    while !plazo.vencido() && TABLA.todos().iter().any(|p| !p.es_zombi()) {
        timbre.dormir(Some(Instante::ahora() + Duracion::desde_ms(10)));
    }
}

struct Trabajos;

impl Atender for Trabajos {
    fn peticion(
        &mut self,
        _s: &mut Servidor,
        _conexion: u64,
        operacion: u32,
        cuerpo: &mut Lector<'_>,
        manijas: Vec<ManijaRecibida>,
    ) -> R<Contestacion> {
        let mut e = Escritor::default();
        match operacion {
            orden::EJECUTAR => return ejecutar(Trabajo::leer(cuerpo)?, manijas),
            orden::ESTRENAR => return estrenar_nueva(cuerpo.texto()?, manijas),
            orden::BUSCAR => {
                let (distribucion, nombre) = (cuerpo.texto()?, cuerpo.texto()?);
                let (d, ruta) = aplicaciones::buscar(&distribucion, &nombre).ok_or_else(|| no_esta(&distribucion, &nombre))?;
                e.texto(&d).texto(&ruta);
            }
            orden::APLICACIONES => {
                let mut lista = Escritor::default();
                let mut cuantas = 0u32;
                let todas = aplicaciones::todas();
                for a in &todas {
                    let mut una = Escritor::default();
                    a.escribir(&mut una);
                    if lista.0.len() + una.0.len() > MAX_RESPUESTA - 16 {
                        nv::eprintln!("linux: solo caben {} de {} aplicaciones en la respuesta", cuantas, todas.len());
                        break;
                    }
                    lista.0.extend_from_slice(&una.0);
                    cuantas += 1;
                }
                e.u32(cuantas);
                e.0.extend_from_slice(&lista.0);
            }
            orden::COMPLETAR => {
                let prefijo = cuerpo.texto()?;
                let mut lista = aplicaciones::completar(&prefijo);
                let mut largo = 16;
                let caben = lista.iter().take_while(|n| {
                    largo += n.len() + 8;
                    largo < MAX_RESPUESTA
                });
                let caben = caben.count();
                lista.truncate(caben);
                e.textos(&lista);
            }
            orden::RELEER => {
                aplicaciones::olvidar();
                mundo::releer();
            }
            _ => return Err(Fallo::nuevo(Error::ArgumentoInvalido, format!("linux no conoce la orden {}", operacion))),
        }
        Ok(e.into())
    }
}

fn no_esta(distribucion: &str, nombre: &str) -> Fallo {
    let instaladas = mundo::instaladas();
    let texto = if instaladas.is_empty() {
        String::from("no hay ninguna distribución de Linux instalada: instala una con «distribuciones instalar arch»")
    } else if distribucion.is_empty() {
        format!("no se encontró «{}» en ninguna distribución instalada ({})", nombre, instaladas.join(", "))
    } else if !instaladas.iter().any(|d| d == distribucion) {
        format!("la distribución «{}» no está instalada (hay: {})", distribucion, instaladas.join(", "))
    } else {
        format!("no se encontró «{}» en {}", nombre, distribucion)
    };
    Fallo::nuevo(Error::NoEncontrado, texto)
}

/// Lo que se le manda al hilo de un trabajo.
struct Pedido {
    trabajo: Trabajo,
    mundo: Arc<Mundo>,
    programa: String,
    credenciales: Arc<Credenciales>,
    /// Conexión de root, si el trabajo va como root.
    root: Option<archivos::Cliente>,
    /// Viva hasta que el trabajo acabe: al cerrarla, `ancla` retira el sudo.
    _ancla: Option<Ancla>,
    terminal: Option<Canal>,
    escritorio: Option<Canal>,
    avisos: Canal,
}

fn adjunta(si: bool, que: &str, manijas: &mut impl Iterator<Item = ManijaRecibida>) -> R<Option<Canal>> {
    if !si {
        return Ok(None);
    }
    match manijas.next() {
        Some(m) if m.tipo == Some(TipoObjeto::Canal) => Ok(Some(Canal::desde_manija(m.manija))),
        _ => Err(Fallo::nuevo(Error::ArgumentoInvalido, format!("la petición no trae el canal de {}", que))),
    }
}

/// Carpeta de trabajo como la ve la distribución; la de la persona si la
/// pedida no se puede abrir.
fn directorio(trabajo: &Trabajo, mundo_raiz: &str) -> String {
    let inicio = &contexto().persona.inicio;
    let pedido = if trabajo.directorio.is_empty() { inicio } else { &trabajo.directorio };
    let sirve = contexto().archivos.atributos(pedido).is_ok_and(|a| a.tipo == comun::archivos::TipoNodo::Directorio);
    a_linux(mundo_raiz, if sirve { pedido } else { inicio })
}

fn de_root(conexion: &archivos::Cliente) -> R<Arc<Credenciales>> {
    identidad::de_raiz(conexion)
        .map_err(|e| Fallo::nuevo(Error::SinDerechos, format!("no se pudo correr como root: {}", e.nombre())))
}

fn ejecutar(mut trabajo: Trabajo, manijas: Vec<ManijaRecibida>) -> R<Contestacion> {
    let mut shell = false;
    let mut manijas = manijas.into_iter();
    let terminal = adjunta(trabajo.terminal.is_some(), "la terminal", &mut manijas)?;
    let ancla = adjunta(trabajo.ancla, "ancla", &mut manijas)?.map(Ancla::nueva);
    let escritorio = adjunta(trabajo.escritorio, "el escritorio", &mut manijas)?;
    let instaladas = mundo::instaladas();
    if trabajo.argumentos.is_empty() {
        // La terminal de la persona, en la distribución predeterminada.
        let d = if trabajo.distribucion.is_empty() { instaladas.first() } else { Some(&trabajo.distribucion) };
        let d = d.cloned().ok_or_else(|| Fallo::nuevo(Error::NoEncontrado, "no hay ninguna distribución de Linux instalada"))?;
        let mundo = mundo::obtener(&d).map_err(|e| {
            Fallo::nuevo(Error::NoEncontrado, format!("no se pudo preparar la distribución «{}»: {}", d, e.nombre()))
        })?;
        trabajo.argumentos.push(mundo::shell_de_la_persona(&mundo));
        trabajo.distribucion = d;
        shell = true;
    }
    let Some(nombre) = trabajo.argumentos.first().filter(|n| !n.is_empty()) else {
        return Err(Fallo::nuevo(Error::ArgumentoInvalido, "no se dijo qué orden correr"));
    };

    let candidatas: Vec<&String> =
        instaladas.iter().filter(|d| trabajo.distribucion.is_empty() || **d == trabajo.distribucion).collect();
    let hallada = candidatas.iter().find_map(|d| {
        let cwd = directorio(&trabajo, &format!("{}/{}", entorno::linux::RUTA, d));
        aplicaciones::localizar(d, nombre, &cwd).map(|r| (*d, r))
    });
    let (distribucion, programa) = match hallada {
        Some(h) => h,
        // Una ruta puede estar donde solo la ven los programas (`/tmp`).
        None => match candidatas.first() {
            Some(d) if nombre.contains('/') => {
                let cwd = directorio(&trabajo, &format!("{}/{}", entorno::linux::RUTA, d));
                (*d, unir(&cwd, nombre))
            }
            _ => return Err(no_esta(&trabajo.distribucion, nombre)),
        },
    };
    let mundo = mundo::obtener(distribucion).map_err(|e| {
        Fallo::nuevo(Error::NoEncontrado, format!("no se pudo preparar la distribución «{}»: {}", distribucion, e.nombre()))
    })?;

    let mut credenciales = identidad::de_la_persona();
    let mut root = None;
    if let Some(a) = &ancla {
        let e = a.estado()?;
        // Con el super sudo, root de toda la máquina; con el sudo, solo de su
        // distribución, y en lo demás la persona (D-058).
        let conexion = if e.abiertas() & proteccion::SISTEMA != 0 {
            Some(a.archivos()?)
        } else if e.sudo {
            Some(a.distribucion(distribucion)?)
        } else {
            None
        };
        if let Some(c) = conexion {
            let c = archivos::Cliente::nuevo(c);
            credenciales = de_root(&c)?;
            root = Some(c);
        }
    }

    if shell {
        // El nombre con que Linux la llama: el guion es que es la de entrada, la
        // que lee `/etc/profile`; una ventana abre una corriente.
        let corto = programa.rsplit('/').next().unwrap_or(&programa);
        trabajo.argumentos[0] = if escritorio.is_some() { String::from(corto) } else { format!("-{}", corto) };
    }
    let (avisos, suyo) = Canal::crear()?;
    let pedido = Pedido { trabajo, mundo, programa, credenciales, root, _ancla: ancla, terminal, escritorio, avisos };
    let hilo = nv::hilo::crear(
        "trabajo",
        512 * 1024,
        Box::new(move || {
            atender_trabajo(pedido);
            0
        }),
    )?;
    hilo.desprender();
    Ok(Contestacion::from(suyo))
}

/// Dónde se le habla a quien pidió el trabajo mientras la personalidad todavía
/// no corre su programa.
enum Voz {
    Terminal(Canal),
    Registro,
    /// A quien espera el estreno, como un paso más.
    Avance(Canal),
}

impl Voz {
    fn decir(&self, texto: &str) {
        match self {
            // Si la terminal se cerró, ya no hay a quién decirlo.
            // En la terminal de Linux `\n` solo baja; con `\r` vale en los
            // dos modos (E-278).
            Voz::Terminal(c) => drop(c.escribir_esperando(format!("{}\r\n", texto).as_bytes(), plazo_en(Duracion::desde_s(30)))),
            Voz::Registro => nv::println!("linux: {}", texto),
            Voz::Avance(c) => drop(c.escribir(&Avance::Paso { texto: String::from(texto), hecho: 0, total: 0 }.bytes())),
        }
    }
}

/// Las variables con que arranca un programa.
fn entorno_normal(mundo: &Mundo, credenciales: &Credenciales, cwd: &str) -> Vec<(String, String)> {
    let persona = &contexto().persona;
    let root = credenciales.euid == 0;
    let usuario = if root { String::from("root") } else { mundo::campo(&persona.nombre) };
    let casa = if root { String::from("/root") } else { a_linux(&mundo.raiz, &persona.inicio) };
    let shell = mundo::shell_de_la_persona(mundo);
    let path = mundo::ficha(&mundo.nombre).map(|f| f.path).unwrap_or_default();
    let mut v: Vec<(String, String)> = [
        ("PATH", path.as_str()),
        ("HOME", &casa),
        ("USER", &usuario),
        ("LOGNAME", &usuario),
        ("SHELL", shell.as_str()),
        ("LANG", mundo.idioma),
        ("TERM", "xterm-256color"),
        ("COLORTERM", "truecolor"),
        ("PWD", cwd),
    ]
    .map(|(n, v)| (String::from(n), String::from(v)))
    .into();
    v.push((String::from("XDG_RUNTIME_DIR"), format!("/run/user/{}", persona.uid)));
    if let Some(tz) = zona(&mundo::configurado("hora.zona")) {
        v.push((String::from("TZ"), tz));
    }
    v
}

/// `-06:00` como `TZ` de POSIX, que cuenta al revés: `<-06>6`.
fn zona(diferencia: &str) -> Option<String> {
    let (signo, resto) = diferencia.split_at_checked(1)?;
    let contrario = match signo {
        "+" => "-",
        "-" => "",
        _ => return None,
    };
    let (horas, minutos) = resto.split_once(':')?;
    let (h, m): (u32, u32) = (horas.parse().ok()?, minutos.parse().ok()?);
    Some(if m == 0 {
        format!("<{}{:02}>{}{}", signo, h, contrario, h)
    } else {
        format!("<{}{:02}{:02}>{}{}:{:02}", signo, h, m, contrario, h, m)
    })
}

/// Pone o cambia una variable de `NOMBRE=valor`.
fn poner(entorno: &mut Vec<(String, String)>, variable: &str) {
    let Some((nombre, valor)) = variable.split_once('=') else { return };
    match entorno.iter_mut().find(|v| v.0 == nombre) {
        Some(v) => v.1 = String::from(valor),
        None => entorno.push((String::from(nombre), String::from(valor))),
    }
}

/// Los descriptores 0, 1 y 2 de un trabajo.
pub fn descriptores(terminal: Option<&Arc<dyn Archivo>>) -> Res<Arc<Tabla>> {
    let tabla = Tabla::nueva();
    let tope = Limites::default().0[limite::DESCRIPTORES].0;
    let abrir = |a: Arc<dyn Archivo>| Abierto::nuevo(a, o::LEER_ESCRIBIR, None);
    let tres = match terminal {
        Some(t) => {
            let uno = abrir(t.clone());
            [uno.clone(), uno.clone(), uno]
        }
        None => {
            let registro = abrir(Arc::new(SinTerminal::nuevo(Salida::Registro)));
            [abrir(Arc::new(SinTerminal::nuevo(Salida::Nada))), registro.clone(), registro]
        }
    };
    for a in tres {
        tabla.poner(a, false, 0, tope)?;
    }
    Ok(tabla)
}

fn atender_trabajo(p: Pedido) {
    let copia = p.terminal.as_ref().and_then(|c| c.manija().duplicar_igual().ok()).map(Canal::desde_manija);
    let voz = copia.map_or(Voz::Registro, Voz::Terminal);
    let (columnas, filas) = p.trabajo.terminal.unwrap_or((80, 25));
    let mut terminal = None;
    let mut archivo = None;
    if let Some(canal) = p.terminal {
        match consola::nueva(canal, columnas, filas) {
            Ok((t, a)) => (terminal, archivo) = (Some(t), Some(a)),
            Err(e) => {
                voz.decir(&format!("linux: no se pudo usar la terminal: {}", e.nombre()));
                avisar(&p.avisos, Final::Codigo(126));
                return;
            }
        }
    }

    let atendida = match (&terminal, p.avisos.manija().duplicar_igual()) {
        (Some(t), Ok(m)) if p.trabajo.nuvarok => Some(nuvarok::atender(t, Canal::desde_manija(m))),
        _ => None,
    };
    let vigia = Vigia::nuevo(&p.avisos);
    let cwd = directorio(&p.trabajo, &p.mundo.raiz);
    let mut entorno = entorno_normal(&p.mundo, &p.credenciales, &cwd);
    let arranque = Arranque { mundo: &p.mundo, credenciales: &p.credenciales, terminal: terminal.as_ref(), archivo: archivo.as_ref() };

    let mut seguir = true;
    if let Some(root) = &p.root {
        match estrenar(&arranque, root, &entorno, &vigia, &voz) {
            Ok(()) => {}
            Err(Corte::Pedido) => seguir = false,
            // Lo que falte se intenta la próxima vez; la orden pedida corre
            // igual, que puede ser la que lo arregle.
            Err(Corte::Fallo(texto)) => voz.decir(&format!("linux: {}", texto)),
        }
    }
    if seguir {
        for texto in crate::esqueleto::copiar(&p.mundo) {
            voz.decir(&format!("linux: {}", texto));
        }
    }

    let fin = if !seguir {
        Final::Senal(num::INT)
    } else {
        if let Some(escritorio) = p.escritorio {
            match crate::pantalla::preparar(&p.mundo, escritorio) {
                Ok(v) => v.iter().for_each(|v| poner(&mut entorno, v)),
                Err(e) => voz.decir(&format!("linux: no habrá ventanas, no se preparó la pantalla: {}", e.nombre())),
            }
        }
        // El bus de la sesión es de la persona: root, como con `sudo`, no lo usa.
        if p.credenciales.euid != 0
            && let Some(v) = crate::buses::preparar(&p.mundo, &entorno)
        {
            poner(&mut entorno, &v);
        }
        p.trabajo.entorno.iter().for_each(|v| poner(&mut entorno, v));
        let argumentos = p.trabajo.argumentos.iter().map(|a| a.clone().into_bytes()).collect();
        match arranque.correr(&p.programa, &cwd, argumentos, &entorno, &vigia) {
            Ok(fin) => fin,
            Err((errno, texto)) => {
                voz.decir(&format!("linux: no se pudo correr «{}»: {} ({})", p.programa, texto, errno.nombre()));
                Final::Codigo(if errno == Errno::ENOENT { 127 } else { 126 })
            }
        }
    };
    if let Some(t) = &terminal {
        consola::soltar(t);
    }
    drop((atendida, terminal, archivo));
    crate::sistema::sudo::recoger();
    avisar(&p.avisos, fin);
}

fn avisar(avisos: &Canal, fin: Final) {
    match avisos.escribir(&fin.bytes()) {
        Ok(()) | Err(Error::ParCerrado) => {}
        Err(e) => nv::eprintln!("linux: no se pudo avisar el final de un trabajo: {} ({:?})", e.nombre(), e),
    }
}

/// Atento a que quien pidió el trabajo cierre su canal.
struct Vigia<'a> {
    canal: &'a Canal,
    aviso: Arc<Aviso>,
    _observacion: Option<crate::reactor::Observacion>,
}

struct Aviso {
    cerrado: AtomicBool,
    timbre: Arc<Timbre>,
}

impl crate::reactor::Observador for Aviso {
    fn paso(&self, pasaron: u32) {
        if pasaron & senales::PAR_CERRADO != 0 {
            self.cerrado.store(true, Ordering::SeqCst);
            self.timbre.tocar();
        }
    }
}

impl<'a> Vigia<'a> {
    fn nuevo(canal: &'a Canal) -> Vigia<'a> {
        let aviso = Arc::new(Aviso { cerrado: AtomicBool::new(false), timbre: Arc::new(Timbre::nuevo()) });
        let observador: Arc<dyn crate::reactor::Observador> = aviso.clone();
        let observacion = match crate::reactor::observar(canal.manija(), senales::PAR_CERRADO, &observador) {
            Ok(o) => Some(o),
            Err(e) => {
                nv::eprintln!("linux: no se pudo vigilar el canal de un trabajo: {} ({:?})", e.nombre(), e);
                None
            }
        };
        Vigia { canal, aviso, _observacion: observacion }
    }

    fn cerrado(&self) -> bool {
        // Pudo cerrarse antes de empezar a observar.
        self.aviso.cerrado.load(Ordering::SeqCst) || matches!(self.canal.leer(), Err(Error::ParCerrado))
    }

    /// Espera a que termine; si se cierra el canal, `SIGHUP` a su grupo.
    fn esperar(&self, p: &Arc<Proceso>) -> Final {
        let timbre = &self.aviso.timbre;
        let fuerte: Arc<dyn Avisable> = timbre.clone();
        let _inscripcion = p.cambio.inscribir(ev::TODOS, Arc::downgrade(&fuerte));
        let mut colgado = false;
        loop {
            timbre.limpiar();
            let situacion = *p.situacion.tomar();
            if let Situacion::Zombi(estado) = situacion {
                if TABLA.proceso(p.pid).is_some_and(|q| Arc::ptr_eq(&q, p)) {
                    TABLA.quitar(p.pid);
                }
                return match estado & 0x7f {
                    0 => Final::Codigo(estado >> 8 & 0xff),
                    s => Final::Senal(s),
                };
            }
            if !colgado && self.cerrado() {
                colgado = true;
                let grupo = p.grupo.load(Ordering::Relaxed);
                for senal in [num::HUP, num::CONT] {
                    // Sin nadie en el grupo no hay a quién colgar.
                    let _ = crate::senales::a_grupo(grupo, Info::del_sistema(senal));
                }
            }
            timbre.dormir(None);
        }
    }
}

/// Lo común a los programas que arranca un trabajo.
struct Arranque<'a> {
    mundo: &'a Arc<Mundo>,
    credenciales: &'a Arc<Credenciales>,
    terminal: Option<&'a Arc<Terminal>>,
    archivo: Option<&'a Arc<dyn Archivo>>,
}

impl Arranque<'_> {
    fn correr(
        &self,
        programa: &str,
        cwd: &str,
        argumentos: Vec<Vec<u8>>,
        entorno: &[(String, String)],
        vigia: &Vigia<'_>,
    ) -> Result<Final, (Errno, String)> {
        let descriptores = descriptores(self.archivo).map_err(|e| (e, String::from("armar sus descriptores")))?;
        let proceso = nacer::primero(Primero {
            mundo: self.mundo.clone(),
            credenciales: self.credenciales.clone(),
            descriptores,
            terminal: self.terminal.cloned(),
            programa: programa.as_bytes().to_vec(),
            directorio: cwd.as_bytes().to_vec(),
            argumentos,
            entorno: entorno.iter().map(|(n, v)| format!("{}={}", n, v).into_bytes()).collect(),
        })?;
        Ok(vigia.esperar(&proceso))
    }

    /// Corre un renglón de `sh` y exige que salga bien.
    fn orden(&self, orden: &str, entorno: &[(String, String)], vigia: &Vigia<'_>) -> Result<(), Corte> {
        if vigia.cerrado() {
            return Err(Corte::Pedido);
        }
        let argumentos = ["sh", "-c", orden].map(|a| a.as_bytes().to_vec()).into();
        match self.correr("/bin/sh", "/", argumentos, entorno, vigia) {
            Ok(Final::Codigo(0)) => Ok(()),
            Ok(Final::Senal(s)) if s == num::INT || s == num::HUP => Err(Corte::Pedido),
            Ok(fin) => Err(Corte::Fallo(format!("«{}» terminó con código {}", orden, fin.como_codigo()))),
            Err((errno, texto)) => Err(Corte::Fallo(format!("«{}»: {} ({})", orden, texto, errno.nombre()))),
        }
    }
}

/// Por qué no se terminó un estreno.
enum Corte {
    /// Lo cortó quien lo pidió.
    Pedido,
    Fallo(String),
}

/// Al instalarla, o la primera vez que alguien llega como root si entonces no
/// se pudo: las cuentas en el disco y las órdenes de `al_estrenar`.
fn estrenar(a: &Arranque<'_>, root: &archivos::Cliente, entorno: &[(String, String)], vigia: &Vigia<'_>, voz: &Voz) -> Result<(), Corte> {
    let _turno = a.mundo.turno_de_estreno();
    let nombre = &a.mundo.nombre;
    if let Err(texto) = mundo::escribir_cuentas(a.mundo, root) {
        voz.decir(&format!("linux: {}", texto));
    }
    let Some(ficha) = mundo::ficha(nombre) else { return Ok(()) };
    let total = ficha.al_estrenar.len();
    for (i, orden) in ficha.al_estrenar.iter().enumerate() {
        voz.decir(&format!("Preparando {} por primera vez ({} de {}): {}", nombre, i + 1, total, orden));
        a.orden(orden, entorno, vigia).map_err(|c| match c {
            Corte::Fallo(t) => Corte::Fallo(format!("no se pudo preparar {}: {}", nombre, t)),
            c => c,
        })?;
        if let Err(texto) = mundo::marcar_estrenada(nombre, orden, root) {
            voz.decir(&format!("linux: {}", texto));
        }
    }
    Ok(())
}

/// Estrena una distribución que se acaba de instalar y prueba que corra (D-057).
fn estrenar_nueva(distribucion: String, manijas: Vec<ManijaRecibida>) -> R<Contestacion> {
    let root = entorno::servidor::canal_adjunto(manijas)?;
    let (avisos, suyo) = Canal::crear()?;
    let hilo = nv::hilo::crear(
        "estreno",
        512 * 1024,
        Box::new(move || {
            let guardada = Arc::new(Mutex::new(Vec::new()));
            let fin = match estreno_con_prueba(&distribucion, archivos::Cliente::nuevo(root), &avisos, &guardada) {
                Ok(()) => Avance::Lista,
                Err(Corte::Pedido) => Avance::Fallo(String::from("se cortó antes de terminar")),
                Err(Corte::Fallo(texto)) => {
                    let dicho = guardada.tomar();
                    let dicho = String::from_utf8_lossy(&dicho);
                    let dicho = dicho.trim();
                    Avance::Fallo(if dicho.is_empty() { texto } else { format!("{}. Lo último que dijo:\n{}", texto, dicho) })
                }
            };
            decir_final(&avisos, &fin);
            0
        }),
    )?;
    hilo.desprender();
    Ok(Contestacion::from(suyo))
}

/// El último mensaje: espera a que haya lugar.
fn decir_final(avisos: &Canal, fin: &Avance) {
    let _ = avisos.escribir_esperando(&fin.bytes(), plazo_en(Duracion::desde_s(30)));
}

fn estreno_con_prueba(nombre: &str, root: archivos::Cliente, avisos: &Canal, guardada: &Arc<Mutex<Vec<u8>>>) -> Result<(), Corte> {
    let fallo = |t: String| Corte::Fallo(t);
    aplicaciones::olvidar();
    mundo::releer();
    mundo::olvidar(nombre);
    let mundo = mundo::obtener(nombre).map_err(|e| fallo(format!("no se pudo preparar la distribución «{}»: {}", nombre, e.nombre())))?;
    let copia = avisos.manija().duplicar_igual().map_err(|e| fallo(format!("duplicar el canal del avance: {}", e.nombre())))?;
    let voz = Voz::Avance(Canal::desde_manija(copia));
    let vigia = Vigia::nuevo(avisos);
    let salida: Arc<dyn Archivo> = Arc::new(SinTerminal::nuevo(Salida::Guardada(guardada.clone())));

    let credenciales = de_root(&root).map_err(|f| fallo(format!("{}", f)))?;
    let entorno = entorno_normal(&mundo, &credenciales, "/");
    let como_root = Arranque { mundo: &mundo, credenciales: &credenciales, terminal: None, archivo: Some(&salida) };
    estrenar(&como_root, &root, &entorno, &vigia, &voz)?;

    // La prueba es lo que hará la persona: correr un programa suyo.
    let Some(gestor) = mundo::ficha(nombre).map(|f| f.gestor).filter(|g| !g.is_empty()) else { return Ok(()) };
    guardada.tomar().clear();
    let orden = format!("{} --version", gestor);
    voz.decir(&format!("Probando {}: {}", nombre, orden));
    let credenciales = identidad::de_la_persona();
    let entorno = entorno_normal(&mundo, &credenciales, "/");
    let como_persona = Arranque { credenciales: &credenciales, ..como_root };
    como_persona.orden(&orden, &entorno, &vigia).map_err(|c| match c {
        Corte::Fallo(t) => Corte::Fallo(format!("{} no pasó la prueba: {}", nombre, t)),
        c => c,
    })
}

/// A dónde va lo que escribe un trabajo sin terminal.
enum Salida {
    Nada,
    Registro,
    /// Lo último, para decirlo completo si falla.
    Guardada(Arc<Mutex<Vec<u8>>>),
}

/// Lo que se conserva de una salida guardada.
const MAXIMO_GUARDADO: usize = 8 * 1024;

/// La entrada (`/dev/null`) y la salida de un trabajo sin terminal.
struct SinTerminal {
    salida: Salida,
    renglon: Mutex<Vec<u8>>,
}

impl SinTerminal {
    fn nuevo(salida: Salida) -> SinTerminal {
        SinTerminal { salida, renglon: Mutex::new(Vec::new()) }
    }

    fn anotar(renglon: &[u8]) {
        nv::println!("linux: {}", String::from_utf8_lossy(renglon));
    }
}

impl Archivo for SinTerminal {
    fn leer(&self, _h: &Hilo, _posicion: u64, _d: &mut Destino<'_>, _espera: bool) -> Res<usize> {
        Ok(0)
    }

    fn escribir(&self, _h: &Hilo, _posicion: u64, origen: &mut Origen<'_>, _espera: bool) -> Res<usize> {
        let mut trozo = [0u8; 512];
        let mut total = 0;
        while origen.restante() > 0 {
            let n = origen.sacar(&mut trozo)?;
            total += n;
            match &self.salida {
                Salida::Nada => continue,
                Salida::Guardada(g) => {
                    let mut g = g.tomar();
                    g.extend_from_slice(&trozo[..n]);
                    let sobra = g.len().saturating_sub(MAXIMO_GUARDADO);
                    g.drain(..sobra);
                    continue;
                }
                Salida::Registro => {}
            }
            // Se anota por renglones enteros, fuera del candado.
            let mut enteros = Vec::new();
            {
                let mut r = self.renglon.tomar();
                for &b in &trozo[..n] {
                    if b == b'\n' || r.len() >= 1024 {
                        enteros.push(core::mem::take(&mut *r));
                    }
                    if b != b'\n' {
                        r.push(b);
                    }
                }
            }
            enteros.iter().for_each(|r| SinTerminal::anotar(r));
        }
        Ok(total)
    }

    fn estado(&self, _h: &Hilo) -> Res<Estado> {
        Ok(Estado {
            modo: modo::CARACTERES | 0o666,
            enlaces: 1,
            aparato_propio: numero_aparato(1, 3),
            tamano_bloque: 4096,
            ..Estado::default()
        })
    }

    fn nombre(&self) -> String {
        String::from("/dev/null")
    }

    fn como_cualquiera(&self) -> &dyn Any {
        self
    }
}

impl Drop for SinTerminal {
    fn drop(&mut self) {
        let resto = core::mem::take(&mut *self.renglon.tomar());
        if !resto.is_empty() {
            SinTerminal::anotar(&resto);
        }
    }
}
