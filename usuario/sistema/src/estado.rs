//! El hilo principal: la consola de texto, las sesiones, los programas y los
//! pedidos de `sistema`. Todo pasa por un solo puerto.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca as nv;
use comun::medicion::grabador;
use controlador::familias::entrada::luz;
use entorno::Tecla;
use entorno::bloqueo::Aviso as AvisoDeBloqueo;
use entorno::integracion::Mensaje;
use entorno::llamar::{Fallo, borrar};
use entorno::servidor::{Atender, Servidor};
use entorno::sistema::{self, energia};
use entorno::terminal::{Entrada, tecla};
use nv::canal::ManijaRecibida;
use nv::interfaz::{PLAZO_INFINITO, Paquete, senales};
use nv::tiempo::{Duracion, Instante, plazo_en};
use nv::{Canal, Error, Manija, Proceso, print, println};
use politica_energia::protocolo::{accion, aviso};
use teclado::{Accion, Opciones, Teclado};
use usb::EventoUsb;
use usuarios::PasoHuella;

use crate::aplicar::{self, Aplicador, Medicion, PLAZO_MEDICION};
use crate::base::{self, Base};
use crate::bloqueo::{Bloqueo, Lectura};
use crate::levantar::{self, DUENO, Disco, Maquina, Para};
use crate::pantalla::{self, Hecho, LIMPIAR, Renglon, Terminal};
use crate::sesion::{self, Pedido, Sesion};

const CLAVE_TECLADO: u64 = 1;
const CLAVE_APLICADOR: u64 = 2;
const CLAVE_ENERGIA: u64 = 3;
const CLAVE_PLATAFORMA: u64 = 4;
const CLAVE_GRAFICAS: u64 = 5;
const PRIMERA_CLAVE: u64 = 16;

pub const INSTALADOR: &str = "instalador.elf";
pub const INTERPRETE: &str = "interprete.elf";
pub const ESCRITORIO: &str = "escritorio.elf";
const APLICACIONES: &str = "aplicaciones.elf";
/// Los programas del paquete que no se lanzan en una sesión.
const SERVICIOS: &[&str] = &[
    "administrador.elf",
    "anfitrion.elf",
    "ancla.elf",
    "archivos.elf",
    "bluetooth.elf",
    "capas.elf",
    "configuracion.elf",
    "depuracion-red.elf",
    "disco.elf",
    "entrada.elf",
    "hibernar.elf",
    "hora.elf",
    "impresion.elf",
    "inicio.elf",
    "integracion.elf",
    "politica-energia.elf",
    "red.elf",
    "respaldo.elf",
    "sistema.elf",
    "sonido.elf",
    "usb.elf",
    "usuarios.elf",
    "video.elf",
    "wifi.elf",
    "cargador.elf",
    "cargador-dinamico.elf",
    "prueba-dinamica.elf",
    "linux.elf",
    "distribuciones.elf",
];
/// Cuántas veces se vuelve a levantar solo si cae un servicio.
const REINTENTOS: u32 = 3;
/// Lo que se espera a que el instalador termine de decir lo suyo.
const ESPERA_INSTALADOR: Duracion = Duracion::desde_s(10);

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Rol {
    Instalador,
    /// El intérprete que corre `sistema.al_entrar` antes de lo demás.
    AlEntrar,
    Interprete,
    Escritorio,
    /// La personalidad de Linux de una sesión.
    Linux,
    Otro,
}

struct Programa {
    /// También es la clave con la que se observa su proceso.
    clave: u64,
    nombre: String,
    sesion: u32,
    proceso: Proceso,
    ancla: Option<entorno::ancla::Ancla>,
    rol: Rol,
    /// El programa que no es del sistema por cuya cuenta corre, si lo lanzó uno.
    encargado: Option<String>,
}

/// Los que hacen lo que se les pide: lo que un programa consiga lanzándolos se
/// cuenta como suyo.
fn a_la_orden(nombre: &str) -> bool {
    [INTERPRETE, APLICACIONES, entorno::ventanas::NOMBRE_ARCHIVO].iter().any(|n| nombre.eq_ignore_ascii_case(n))
}

/// Qué se le está preguntando a quien está en la consola.
enum Modo {
    /// Nada: manda el programa en primer plano.
    Terminal,
    Nombre(Renglon),
    Clave(String, Renglon),
    /// Sin instalación y sin intérprete: Enter lo vuelve a abrir.
    Reabrir(Renglon),
    /// La partición de sistema no se pudo usar.
    Disco(Renglon),
}

/// Entrar con huella desde la consola: la conexión que lee, cuándo volver a
/// preguntarle y lo último que se dijo.
struct HuellaEntrada {
    usuarios: usuarios::Cliente,
    proxima: Instante,
    dicho: String,
}

enum Pendiente {
    Salir(u32),
    Energia(u32),
    /// Instalar falló cuando los servicios ya se habían vuelto a levantar: las
    /// conexiones del instalador ya no sirven.
    FalloInstalar(String),
}

pub struct Estado {
    pub(crate) base: Base,
    /// Si `camara` ya tiene dónde guardar los permisos.
    camara_con_almacen: bool,
    archivos: archivos::Cliente,
    maquina: Option<Maquina>,
    /// Claves con las que se observan los servicios de la sesión.
    servicios: Vec<(u64, &'static str)>,
    reintentos: u32,
    sesiones: Vec<Sesion>,
    siguiente_sesion: u32,
    programas: Vec<Programa>,
    /// Conexiones con `sistema`: conexión, sesión y programa.
    conexiones: Vec<(u64, u32, u64)>,
    siguiente_clave: u64,
    teclado: Teclado,
    /// Las teclas de ACPI y WMI, y lo que se le puede pedir a `plataforma`.
    teclas_de_plataforma: Option<Canal>,
    plataforma: crate::plataforma_teclas::Compartido,
    /// El vigilante de la placa, que se arma mientras se mide.
    perro: crate::perro::Perro,
    /// Se arma con la primera pregunta por los aparatos.
    aparatos: Option<crate::aparatos::Preguntas>,
    /// Los LED que se pidieron por última vez.
    luces: Option<u32>,
    /// La sesión bloqueada, si la hay.
    bloqueo: Option<Bloqueo>,
    /// Por donde el escritorio sabe del bloqueo y de las teclas de la máquina.
    al_escritorio: Option<Canal>,
    /// El instante de la última tecla procesada.
    instante_tecla: u64,
    proxima_inactividad: Instante,
    /// La tecla de apagar la pantalla la dejó apagada.
    pantalla_apagada: bool,
    /// Hay un renglón nuestro sobre el último de la terminal.
    encimado: bool,
    /// Quien cumple las teclas especiales, y la conexión con que se anota la
    /// distribución puesta con el atajo.
    especiales: Option<(crate::teclas::Teclas, entorno::configuracion::Configuracion)>,
    teclas: Option<usb::Suscripcion>,
    avisos_energia: Option<politica_energia::Suscripcion>,
    aplicador: Option<Canal>,
    ultima_actividad: Instante,
    nombre: String,
    terminal: Option<Terminal>,
    frente: Option<u64>,
    escritorio: Option<u64>,
    modo: Modo,
    confirmar_reinicio: bool,
    pendientes: Vec<Pendiente>,
    /// La sesión de la persona recién instalada, hasta que el instalador
    /// termine; sin plazo mientras descarga una distribución.
    tras_instalar: Option<(Sesion, Option<Instante>)>,
    /// La `linux.elf` de cada sesión: sesión, primera conexión y programa.
    linux: Vec<(u32, Canal, u64)>,
    /// La clave con la que se observa a `distribuciones.elf`.
    clave_distribuciones: Option<u64>,
    /// La de `capas.elf` y cuántas veces se la volvió a levantar.
    clave_capas: Option<u64>,
    reintentos_capas: u32,
    /// Sesiones que ya abrieron su intérprete.
    con_interprete: Vec<u32>,
    cpu_antes: (u64, u64),
    /// La lectura de huella que corre mientras se pide la contraseña.
    huella_entrada: Option<HuellaEntrada>,
    /// La conexión con `ancla` con que la consola prueba el super sudo del
    /// dueño: siempre la misma, para que las claves malas hagan esperar.
    llave_consola: Option<entorno::ancla::Ancla>,
    /// Lo dado que solo vale con el super sudo, y la última marca usada.
    pub(crate) concesiones: Vec<crate::concesiones::Concesion>,
    pub(crate) marca: u32,
    /// Si `impresion` ya sabe dónde guardar lo que recuerda.
    impresion_con_almacen: bool,
    /// Si ya tiene su conexión con `buses` para los puertos paralelo.
    impresion_con_buses: bool,
    /// Los avisos de `video` sobre gráficas, mientras `sonido` no tenga su
    /// puerta: una puede quedar lista después.
    graficas: Option<video::cliente::Suscripcion>,
}

fn fallo(texto: impl Into<String>) -> Fallo {
    Fallo::nuevo(Error::ArgumentoInvalido, texto)
}

fn decir(avisos: &[String]) {
    for a in avisos {
        println!("sistema: {}", a);
    }
}

impl Estado {
    pub fn nuevo(base: Base, archivos: archivos::Cliente) -> Estado {
        Estado {
            camara_con_almacen: false,
            base,
            archivos,
            maquina: None,
            servicios: Vec::new(),
            reintentos: 0,
            sesiones: Vec::new(),
            siguiente_sesion: 1,
            programas: Vec::new(),
            conexiones: Vec::new(),
            siguiente_clave: PRIMERA_CLAVE,
            teclado: Teclado::nueva("latinoamericano"),
            teclas_de_plataforma: None,
            plataforma: Default::default(),
            perro: Default::default(),
            aparatos: None,
            luces: None,
            especiales: None,
            encimado: false,
            bloqueo: None,
            al_escritorio: None,
            instante_tecla: 0,
            proxima_inactividad: Instante::desde_ns(0),
            pantalla_apagada: false,
            teclas: None,
            avisos_energia: None,
            aplicador: None,
            ultima_actividad: Instante::desde_ns(0),
            nombre: String::from("nuvarok"),
            terminal: None,
            frente: None,
            escritorio: None,
            modo: Modo::Terminal,
            confirmar_reinicio: false,
            pendientes: Vec::new(),
            tras_instalar: None,
            linux: Vec::new(),
            clave_distribuciones: None,
            clave_capas: None,
            reintentos_capas: 0,
            con_interprete: Vec::new(),
            cpu_antes: (0, 0),
            llave_consola: None,
            concesiones: Vec::new(),
            marca: 0,
            huella_entrada: None,
            impresion_con_almacen: false,
            impresion_con_buses: false,
            graficas: None,
        }
    }

    pub(crate) fn clave(&mut self) -> u64 {
        self.siguiente_clave += 1;
        self.siguiente_clave
    }

    fn arrancar(&mut self, s: &mut Servidor) {
        print!("{}", LIMPIAR);
        self.escuchar_teclado(s);
        match self.base.energia.as_ref().map(|e| e.suscribir()) {
            Some(Ok(a)) => {
                if s.observar(a.canal(), CLAVE_ENERGIA, senales::LEGIBLE | senales::PAR_CERRADO).is_ok() {
                    self.avisos_energia = Some(a);
                }
            }
            Some(Err(e)) => println!("sistema: sin avisos de energía: {} ({:?})", e.nombre(), e),
            None => {}
        }
        self.levantar(s, Para::Arranque);
        self.entrada(s);
    }

    // ---- Los servicios ------------------------------------------------------

    fn soltar(&mut self, s: &mut Servidor) {
        for (clave, _) in self.servicios.drain(..) {
            let _ = s.puerto.cancelar_espera(clave);
        }
        self.llave_consola = None;
        self.soltar_graficas(s);
        self.revocar_de(s, None);
        // Al soltar los servicios `capas` termina porque se le pide: no es una caída.
        for clave in [self.clave_distribuciones.take(), self.clave_capas.take()].into_iter().flatten() {
            let _ = s.puerto.cancelar_espera(clave);
        }
        if let Some(m) = self.maquina.take() {
            self.guardar_mediciones();
            decir(&levantar::soltar(m, &self.archivos));
        }
    }

    /// Guarda lo último que se midió y suelta el disco, que se va a desmontar.
    fn guardar_mediciones(&self) {
        self.perro.soltar(&self.plataforma);
        let Some(c) = &self.base.medicion else { return };
        if nv::medir::activa() {
            println!("Guardando las mediciones…");
        }
        if let Err(e) = c.llamar(&grabador::CERRAR.to_le_bytes(), plazo_en(PLAZO_MEDICION)) {
            println!("sistema: no se guardó lo último que se midió: {} ({:?})", e.nombre(), e);
        }
    }

    fn levantar(&mut self, s: &mut Servidor, para: Para) {
        self.soltar(s);
        let mut m = levantar::levantar(&self.base, &self.archivos, para);
        decir(&core::mem::take(&mut m.avisos));
        for i in 0..m.procesos.len() {
            let clave = self.clave();
            let (nombre, proceso) = &m.procesos[i];
            match s.observar(proceso, clave, senales::TERMINADO) {
                Ok(()) => self.servicios.push((clave, *nombre)),
                Err(e) => println!("sistema: no se pudo vigilar {}: {} ({:?})", nombre, e.nombre(), e),
            }
        }
        self.maquina = Some(m);
        if para != Para::Prueba {
            self.esperar_graficas(s);
            if let Err(t) = crate::letras::poner(&self.base, &self.archivos) {
                println!("sistema: sin las letras de la partición de arranque: {}", t);
            }
        }
        self.observar_distribuciones(s);
        self.reintentos_capas = 0;
        self.observar_capas(s);
        if let Err(t) = self.lanzar_aplicador(s) {
            println!("sistema: la configuración de la máquina no se aplica: {}", t);
        }
        self.escuchar_plataforma(s);
        self.especiales = self.lanzar_teclas().map_err(|t| println!("sistema: sin teclas especiales: {}", t)).ok();
    }

    /// El canal entre `video` y `sonido`: se da ahora si alguna gráfica lo
    /// necesita, y si no, cuando `video` avise de una que sí.
    fn esperar_graficas(&mut self, s: &mut Servidor) {
        let (Some(video), Some(_)) = (&self.base.video, &self.base.sonido) else { return };
        // Primero la suscripción: la que quede lista entre tanto llega como aviso.
        match video.suscribir(video::protocolo::evento::GRAFICAS) {
            Ok(a) => match s.observar(a.canal(), CLAVE_GRAFICAS, senales::LEGIBLE | senales::PAR_CERRADO) {
                Ok(()) => self.graficas = Some(a),
                Err(e) => println!("sistema: sin los avisos de gráficas: {} ({:?})", e.nombre(), e),
            },
            Err(f) => println!("sistema: sin los avisos de gráficas: {}", f.texto),
        }
        self.dar_puerta_sonido(s);
    }

    fn dar_puerta_sonido(&mut self, s: &mut Servidor) {
        let (Some(v), Some(sonido)) = (&self.base.video, &self.base.sonido) else { return };
        match levantar::dar_puerta_sonido(v, sonido) {
            Ok(false) => return,
            Ok(true) => {}
            Err(t) => println!("sistema: el sonido de la gráfica: {}", t),
        }
        self.soltar_graficas(s);
    }

    fn soltar_graficas(&mut self, s: &mut Servidor) {
        if self.graficas.take().is_some() {
            let _ = s.puerto.cancelar_espera(CLAVE_GRAFICAS);
        }
    }

    fn atender_graficas(&mut self, s: &mut Servidor) {
        let mut hubo = false;
        loop {
            let Some(a) = &self.graficas else { return };
            match a.canal().leer() {
                Ok(_) => hubo = true,
                Err(Error::DebeEsperar) => break,
                Err(_) => return self.soltar_graficas(s),
            }
        }
        if hubo {
            self.dar_puerta_sonido(s);
        }
    }

    /// Una sola vez: su conexión con `buses` se queda en su hilo.
    fn escuchar_plataforma(&mut self, s: &mut Servidor) {
        if self.teclas_de_plataforma.is_some() {
            return;
        }
        let Some(primera) = &self.base.buses else { return };
        let hecho = base::conectar_sin_esperar(primera).and_then(|buses| {
            let (nuestro, suyo) = base::par()?;
            s.observar(&nuestro, CLAVE_PLATAFORMA, senales::LEGIBLE | senales::PAR_CERRADO)
                .map_err(|e| format!("observar: {}", e.nombre()))?;
            crate::plataforma_teclas::lanzar(buses, suyo, self.plataforma.clone())?;
            Ok(nuestro)
        });
        match hecho {
            Ok(c) => self.teclas_de_plataforma = Some(c),
            Err(t) => println!("sistema: sin las teclas de la máquina: {}", t),
        }
    }

    /// Cada tecla de `plataforma` entra pulsada y soltada, como de un teclado.
    fn de_plataforma(&mut self, s: &mut Servidor) {
        for _ in 0..64 {
            let Some(c) = &self.teclas_de_plataforma else { return };
            match c.leer() {
                Ok(m) => {
                    let &[p0, p1, u0, u1] = m.datos.as_slice() else { continue };
                    let mut e = EventoUsb {
                        tipo: usb::tipo_evento::TECLA,
                        pagina: u16::from_le_bytes([p0, p1]),
                        codigo: u16::from_le_bytes([u0, u1]),
                        estado: usb::estado_tecla::PRESIONADA,
                        ..EventoUsb::default()
                    };
                    self.evento(s, &e);
                    e.estado = usb::estado_tecla::SOLTADA;
                    self.evento(s, &e);
                    self.al_escritorio_de_plataforma(e.pagina, e.codigo);
                }
                Err(Error::DebeEsperar) => return,
                Err(_) => {
                    let _ = s.puerto.cancelar_espera(CLAVE_PLATAFORMA);
                    self.teclas_de_plataforma = None;
                }
            }
        }
    }

    /// El escritorio lee el teclado por su cuenta y no ve estas teclas: lo que
    /// le toca a él se le pide.
    fn al_escritorio_de_plataforma(&mut self, pagina: u16, uso: u16) {
        if self.bloqueo.is_some() || self.escritorio.is_none() {
            return;
        }
        let Some(nombre) = teclado::especiales::nombre(pagina, uso) else { return };
        let texto = self.configuracion("teclado.especiales").unwrap_or_default();
        let (cambios, _) = teclado::especiales::cambios(&texto);
        let accion = cambios
            .into_iter()
            .find(|c| c.0 == nombre)
            .map(|c| c.1)
            .or_else(|| teclado::especiales::TECLAS.iter().find(|t| t.0 == nombre).and_then(|t| Accion::leer(t.1)));
        let pedido = match accion {
            Some(Accion::Lanzador) => String::from("lanzador"),
            Some(Accion::Abrir(n)) => format!("abrir {n}"),
            _ => return,
        };
        if let Some(c) = &self.al_escritorio {
            drop(c.escribir(&AvisoDeBloqueo::Accion(pedido).bytes()));
        }
    }

    fn lanzar_aplicador(&mut self, s: &mut Servidor) -> Result<(), String> {
        if self.aplicador.take().is_some() {
            let _ = s.puerto.cancelar_espera(CLAVE_APLICADOR);
        }
        let m = self.maquina.as_ref().ok_or_else(|| String::from("no hay servicios"))?;
        let c = m.configuracion.as_ref().ok_or_else(|| String::from("el servicio de configuración no corre"))?;
        let c = c.conectar().map_err(|f| format!("otra conexión con configuracion: {}", f))?;
        let usuarios = match m.usuarios.as_ref().map(|u| levantar::sesion_dueno(u, &self.archivos)) {
            Some(Ok((u, _))) => Some(u),
            Some(Err(t)) => {
                println!("sistema: {}", t);
                None
            }
            None => None,
        };
        let (nuestro, suyo) = base::par()?;
        s.observar(&nuestro, CLAVE_APLICADOR, senales::LEGIBLE | senales::PAR_CERRADO)
            .map_err(|e| format!("observar: {}", e.nombre()))?;
        let disco = match m.disco {
            levantar::Disco::Montado => Some(levantar::conexion_archivos(&self.archivos)?),
            _ => None,
        };
        let archivos = archivos::Cliente::nuevo(levantar::conexion_archivos(&self.archivos)?);
        let medicion = Medicion::nueva(&self.base, archivos, disco, self.perro.clone(), self.plataforma.clone());
        let aplicador = Aplicador::nuevo(&self.base, c, usuarios, medicion, suyo);
        nv::hilo::lanzar("aplicador", move || aplicador.correr()).map_err(|e| format!("crear el hilo: {}", e.nombre()))?;
        self.aplicador = Some(nuestro);
        Ok(())
    }

    fn lanzar_teclas(&self) -> Result<(crate::teclas::Teclas, entorno::configuracion::Configuracion), String> {
        let m = self.maquina.as_ref().ok_or_else(|| String::from("no hay servicios"))?;
        let c = m.configuracion.as_ref().ok_or_else(|| String::from("el servicio de configuración no corre"))?;
        let conectar = || c.conectar().map_err(|f| format!("otra conexión con configuracion: {}", f));
        Ok((crate::teclas::Teclas::lanzar(&self.base, conectar()?, self.plataforma.clone())?, conectar()?))
    }

    fn avisos_del_aplicador(&mut self, s: &mut Servidor) {
        loop {
            let Some(c) = &self.aplicador else { return };
            let m = match c.leer() {
                Ok(m) => m,
                Err(Error::DebeEsperar) => return,
                Err(_) => {
                    let _ = s.puerto.cancelar_espera(CLAVE_APLICADOR);
                    self.aplicador = None;
                    return;
                }
            };
            let mut l = entorno::codec::Lector(&m.datos);
            let (Ok(que), Ok(valor)) = (l.texto(), l.texto()) else { continue };
            match que.as_str() {
                aplicar::NOMBRE => self.nombre = valor,
                aplicar::TECLADO => self.teclado.configurar(Opciones::de(valor.lines().filter_map(|l| l.split_once('=')))),
                _ => {
                    println!("\nsistema: {}", valor);
                    self.repintar();
                }
            }
        }
    }

    fn servicio_caido(&mut self, s: &mut Servidor, clave: u64) {
        let Some(i) = self.servicios.iter().position(|x| x.0 == clave) else { return };
        let (_, nombre) = self.servicios.remove(i);
        let _ = s.puerto.cancelar_espera(clave);
        let codigo = self
            .maquina
            .as_ref()
            .and_then(|m| m.procesos.iter().find(|p| p.0 == nombre))
            .map(|p| p.1.codigo_salida());
        match codigo {
            Some(Ok(c)) => println!("\nsistema: {} terminó con el código {}", nombre, c),
            _ => println!("\nsistema: {} terminó", nombre),
        }
        if self.reintentos >= REINTENTOS {
            println!("sistema: ya se volvió a levantar {} veces; se queda así. Reinicie para recuperarlo.", REINTENTOS);
            self.repintar();
            return;
        }
        self.reintentos += 1;
        println!("sistema: se cierra la sesión y se vuelven a levantar los servicios");
        self.cerrar_todo(s);
        self.levantar(s, Para::Arranque);
        self.entrada(s);
    }

    fn observar_capas(&mut self, s: &mut Servidor) {
        let clave = self.clave();
        let Some((_, proceso, _)) = self.maquina.as_ref().and_then(|m| m.capas.as_ref()) else { return };
        match s.observar(proceso, clave, senales::TERMINADO) {
            Ok(()) => self.clave_capas = Some(clave),
            Err(e) => println!("sistema: no se pudo vigilar capas.elf: {} ({:?})", e.nombre(), e),
        }
    }

    /// `capas` no sostiene la sesión: se levanta otra y se le da al ancla, sin
    /// tocar los demás servicios. Lo que tuviera armado se pierde y se dice.
    fn capas_caido(&mut self, s: &mut Servidor) {
        if let Some(clave) = self.clave_capas.take() {
            let _ = s.puerto.cancelar_espera(clave);
        }
        let Some(m) = self.maquina.as_mut() else { return };
        let Some((_, p, _)) = m.capas.take() else { return };
        println!("\nsistema: capas.elf terminó con el código {}", p.codigo_salida().unwrap_or(-1));
        if self.reintentos_capas >= REINTENTOS {
            println!("sistema: ya se volvió a levantar {} veces; se queda así: no se podrán armar volúmenes hasta reiniciar.", REINTENTOS);
        } else {
            self.reintentos_capas += 1;
            match levantar::lanzar_capas(&self.base) {
                Ok(c) => m.capas = Some(c),
                Err(t) => println!("sistema: capas no se volvió a levantar: {}", t),
            }
        }
        let canal = m.capas.as_ref().and_then(|c| {
            c.0.conectar_canal(false).map_err(|e| println!("sistema: otra conexión con capas: {}", e)).ok()
        });
        if let Some(a) = &m.ancla {
            match a.capas(canal.as_ref()) {
                Ok(perdido) => perdido.iter().for_each(|t| println!("sistema: {}", t)),
                Err(f) => println!("sistema: el ancla no cambió de capas: {}", f),
            }
        }
        self.observar_capas(s);
        self.repintar();
    }

    // ---- Linux --------------------------------------------------------------

    fn observar_distribuciones(&mut self, s: &mut Servidor) {
        let clave = self.clave();
        let Some((_, proceso)) = self.maquina.as_ref().and_then(|m| m.distribuciones.as_ref()) else { return };
        match s.observar(proceso, clave, senales::TERMINADO) {
            Ok(()) => self.clave_distribuciones = Some(clave),
            Err(e) => println!("sistema: no se pudo vigilar distribuciones.elf: {} ({:?})", e.nombre(), e),
        }
    }

    fn distribuciones_caido(&mut self, s: &mut Servidor) {
        if let Some(clave) = self.clave_distribuciones.take() {
            let _ = s.puerto.cancelar_espera(clave);
        }
        let Some((_, p)) = self.maquina.as_mut().and_then(|m| m.distribuciones.take()) else { return };
        println!(
            "\nsistema: distribuciones.elf terminó con el código {}; se vuelve a levantar para lo siguiente",
            p.codigo_salida().unwrap_or(-1)
        );
        self.repintar();
    }

    /// El usuario eligió la personalidad de Linux (P-13).
    fn con_linux(&self) -> bool {
        self.configuracion(entorno::linux::CLAVE_PERSONALIDAD).is_none_or(|p| p == entorno::linux::PERSONALIDAD)
    }

    /// Hay alguna distribución en el disco: sin ninguna, `linux.elf` no tiene
    /// nada que correr y solo se lanza si alguien la pide.
    fn hay_distribucion(&self) -> bool {
        self.archivos.directorio(entorno::linux::RUTA).is_ok_and(|v| v.iter().any(|e| e.nombre.ends_with(b".conf")))
    }

    /// Otra conexión con `distribuciones`, levantándolo si hace falta.
    fn canal_distribuciones(&mut self, s: &mut Servidor) -> Option<Canal> {
        let termino = |p: &Proceso| p.esperar(senales::TERMINADO, Instante::ahora().plazo()).is_ok();
        if self.maquina.as_ref().and_then(|m| m.distribuciones.as_ref()).is_some_and(|d| termino(&d.1)) {
            self.distribuciones_caido(s);
        }
        let falta = self.maquina.as_ref().is_some_and(|m| m.distribuciones.is_none());
        if falta && self.base.programa(entorno::distribuciones::NOMBRE_ARCHIVO).is_some() {
            let m = self.maquina.as_ref()?;
            match levantar::lanzar_distribuciones(&self.base, m, &self.archivos) {
                Ok(d) => {
                    if let Some(m) = &mut self.maquina {
                        m.distribuciones = Some(d);
                    }
                    self.observar_distribuciones(s);
                }
                Err(t) => println!("sistema: {}", t),
            }
        }
        let (primera, _) = self.maquina.as_ref()?.distribuciones.as_ref()?;
        base::conectar_sin_esperar(primera).map_err(|t| println!("sistema: otra conexión con distribuciones: {}", t)).ok()
    }

    /// Otra conexión con la `linux.elf` de la sesión, lanzándola la primera
    /// vez o si murió. No espera a que arranque.
    fn canal_linux(&mut self, s: &mut Servidor, sesion: u32) -> Option<Canal> {
        if let Some(clave) = self.linux.iter().find(|l| l.0 == sesion).map(|l| l.2) {
            let termino = self
                .programas
                .iter()
                .find(|p| p.clave == clave)
                .is_none_or(|p| p.proceso.esperar(senales::TERMINADO, Instante::ahora().plazo()).is_ok());
            if termino {
                self.programa_terminado(s, clave);
                self.linux.retain(|l| l.0 != sesion);
            }
        }
        if !self.linux.iter().any(|l| l.0 == sesion) {
            self.base.programa(entorno::linux::NOMBRE_ARCHIVO)?;
            match self.lanzar_linux(s, sesion) {
                Ok(l) => self.linux.push(l),
                Err(t) => println!("sistema: {}", t),
            }
        }
        let (_, primera, _) = self.linux.iter().find(|l| l.0 == sesion)?;
        base::conectar_sin_esperar(primera).map_err(|t| println!("sistema: otra conexión con linux: {}", t)).ok()
    }

    fn lanzar_linux(&mut self, s: &mut Servidor, sesion: u32) -> Result<(u32, Canal, u64), String> {
        let (nuestro, suyo) = base::par()?;
        let red = match self.base.red.as_ref().map(|r| r.conectar_canal()) {
            Some(Ok(c)) => c,
            _ => base::muerto()?,
        };
        let sonido = match self.base.sonido.as_ref().map(|x| x.conectar()) {
            Some(Ok(c)) => c.en_canal(),
            _ => base::muerto()?,
        };
        let adjuntos = vec![
            (String::from(entorno::linux::NOMBRE_CANAL), suyo.en_manija()),
            (String::from(entorno::sesion::RED), red.en_manija()),
            (String::from(entorno::sesion::SONIDO), sonido.en_manija()),
        ];
        let clave = self.lanzar(s, sesion, entorno::linux::NOMBRE_ARCHIVO, &[], adjuntos, 0, Rol::Linux)?;
        Ok((sesion, nuestro, clave))
    }

    /// Otra conexión con `buses` para los periféricos, limitada a abrir y usar
    /// (lo que se negó lo niega el propio servicio). La entera la da
    /// `canal_concedido`.
    fn canal_buses(&mut self) -> Option<Canal> {
        let primera = self.base.buses.as_ref()?;
        let (nuestro, suyo) = base::par().map_err(|t| println!("sistema: {}", t)).ok()?;
        let operacion = buses::protocolo::operacion::CONECTAR;
        crate::concesiones::a_buses(primera, operacion, "serie paralelo tarjetas nfc fido otro", Some(suyo))
            .map_err(|t| println!("sistema: otra conexión con buses: {}", t))
            .ok()?;
        Some(nuestro)
    }

    /// La primera conexión con `camara`, la del dueño.
    pub(crate) fn camara_primera(&mut self) -> Option<camara::Cliente> {
        let primera = camara::Cliente::nuevo(Canal::desde_manija(self.base.camara.as_ref()?.duplicar_igual().ok()?));
        // Donde guarda las reglas se le da antes que la primera conexión.
        if !self.camara_con_almacen {
            match levantar::conexion_archivos(&self.archivos) {
                Ok(c) => match primera.encargar_almacen(c) {
                    Ok(()) => self.camara_con_almacen = true,
                    Err(f) => println!("sistema: darle a camara dónde guardar los permisos: {}", f.texto),
                },
                Err(t) => println!("sistema: darle a camara dónde guardar los permisos: {}", t),
            }
        }
        Some(primera)
    }

    /// Una conexión con `camara` para quien la pide, a su nombre: el derecho no
    /// sale de cómo se llame (E-420). La del dueño la da `canal_concedido`.
    fn canal_camara(&mut self, programa: u64) -> Option<Canal> {
        let p = self.programas.iter().find(|p| p.clave == programa)?;
        let nombre = p.nombre.to_ascii_lowercase();
        let encargado = p.encargado.as_ref().map(|e| e.to_ascii_lowercase());
        let primera = self.camara_primera()?;
        let sin_elf = |n: &str| String::from(n.strip_suffix(".elf").unwrap_or(n));
        let canal = if nombre.eq_ignore_ascii_case(entorno::linux::NOMBRE_ARCHIVO) {
            primera.encargar_delegada("linux")
        } else {
            let quien = encargado.filter(|_| a_la_orden(&nombre)).unwrap_or(nombre);
            primera.encargar_conexion(&sin_elf(&quien))
        };
        canal.map_err(|f| println!("sistema: otra conexión con camara: {}", f.texto)).ok()
    }

    /// La conexión que pide un programa: la suya o, si es el instalador que ya
    /// terminó de instalar, la de la sesión recién creada.
    fn canal_pedido(&mut self, s: &mut Servidor, sesion: u32, programa: u64, nombre: &str) -> Result<Canal, Fallo> {
        let instalado = self.tras_instalar.is_some()
            && self.programas.iter().any(|p| p.clave == programa && p.rol == Rol::Instalador);
        if [entorno::sesion::LINUX, entorno::sesion::DISTRIBUCIONES].contains(&nombre) && !instalado && !self.con_linux() {
            return Err(Fallo::nuevo(
                Error::NoEncontrado,
                "la personalidad elegida no es la de Linux: «configuracion fijar sistema.personalidad linux» la pone",
            ));
        }
        let canal = match nombre {
            entorno::sesion::LINUX => {
                let nueva = self.tras_instalar.as_ref().filter(|_| instalado).map(|x| x.0.id);
                self.canal_linux(s, nueva.unwrap_or(sesion))
            }
            entorno::sesion::DISTRIBUCIONES => self.canal_distribuciones(s),
            entorno::sesion::BLUETOOTH => {
                self.base.bluetooth.as_ref().and_then(|b| b.conectar_otro().ok()).map(|c| c.en_canal())
            }
            entorno::sesion::WIFI => self.base.wifi.as_ref().and_then(|w| w.conectar_canal().ok()),
            entorno::sesion::BUSES => self.canal_buses(),
            entorno::sesion::BUSES_ENTERO
            | entorno::sesion::MODEM_ENTERO
            | entorno::sesion::CAMARA_ENTERO
            | entorno::sesion::RED => {
                return self.canal_concedido(s, sesion, nombre);
            }
            entorno::sesion::CAMARA => self.canal_camara(programa),
            entorno::sesion::VIDEO => self.base.video.as_ref().and_then(|v| v.conectar().ok()).map(|c| c.en_canal()),
            entorno::sesion::SONIDO => {
                self.base.sonido.as_ref().and_then(|x| x.conectar_para_tocar().ok()).map(|c| c.en_canal())
            }
            entorno::sesion::SONIDO_MANDO if self.programas.iter().any(|p| p.clave == programa && p.rol == Rol::Escritorio) => {
                self.base.sonido.as_ref().and_then(|x| x.conectar().ok()).map(|c| c.en_canal())
            }
            entorno::sesion::ENTRADA => self.base.entrada.as_ref().and_then(|e| e.conectar_canal().ok()),
            entorno::sesion::MODEM => self.base.buses.as_ref().and_then(|b| {
                modem::mando::desde_buses(b, None)
                    .map_err(|e| println!("sistema: otra conexión con los módems: {} ({:?})", e.nombre(), e))
                    .ok()
            }),
            entorno::sesion::IMPRESION => self.base.impresion.as_ref().and_then(|c| {
                // Para los puertos paralelo, una conexión limitada a ellos.
                if !self.impresion_con_buses && let Some(b) = &self.base.buses {
                    match levantar::dar_buses_impresion(c, b) {
                        Ok(()) => self.impresion_con_buses = true,
                        Err(t) => println!("sistema: la impresión no tendrá los puertos paralelo: {}", t),
                    }
                }
                if !self.impresion_con_almacen {
                    match levantar::dar_almacen_impresion(c, &self.archivos) {
                        Ok(()) => self.impresion_con_almacen = true,
                        Err(t) => println!("sistema: la impresión no recordará nada: {}", t),
                    }
                }
                base::conectar_sin_esperar(c).map_err(|t| println!("sistema: otra conexión con impresion: {}", t)).ok()
            }),
            entorno::sesion::ANCLA if instalado => {
                let ancla = self.tras_instalar.as_ref().and_then(|x| x.0.ancla.as_ref());
                Some(ancla.ok_or_else(|| fallo("la sesión nueva quedó sin ancla"))?.conectar()?.0.en_canal())
            }
            _ => return Err(fallo(format!("«{}» no es una conexión que se pida así", nombre))),
        };
        let canal = canal.ok_or_else(|| Fallo::nuevo(Error::NoEncontrado, format!("«{}» no corre", nombre)))?;
        if instalado && let Some(x) = &mut self.tras_instalar {
            x.1 = None;
        }
        Ok(canal)
    }

    // ---- Entrar -------------------------------------------------------------

    fn instalada(&self) -> bool {
        self.maquina.as_ref().is_some_and(|m| m.instalada)
    }

    /// El comienzo: según haya instalación, disco dañado o nada.
    fn entrada(&mut self, s: &mut Servidor) {
        if let Some(Maquina { disco: Disco::Fallo(texto), .. }) = &self.maquina {
            println!("\nLa instalación no se puede usar:\n  {}", texto);
            println!("\n  1) seguir con todo en memoria\n  2) reinstalar\n  3) reiniciar la máquina");
            self.modo = Modo::Disco(Renglon::pedir(String::from("Elija 1, 2 o 3: "), false));
            return;
        }
        if !self.instalada() {
            self.abrir_dueno(s, true);
            return;
        }
        let sola = self.configuracion("sistema.entrada_automatica").unwrap_or_default();
        if !sola.is_empty() {
            match self.entrar_sola(s, &sola) {
                Ok(()) => return,
                Err(t) => println!("sistema: no se pudo entrar sin preguntar como «{}»: {}", sola, t),
            }
        }
        self.pedir_nombre();
    }

    fn pedir_nombre(&mut self) {
        nv::medir::hito("pide el nombre");
        self.modo = Modo::Nombre(Renglon::pedir(format!("\n{} · nombre: ", self.nombre), false));
    }

    /// Lo que toca cuando se cierra una sesión.
    fn volver(&mut self) {
        if self.frente.is_some() || self.escritorio.is_some() || self.tras_instalar.is_some() {
            return;
        }
        if self.instalada() {
            self.pedir_nombre();
        } else {
            self.modo = Modo::Reabrir(Renglon::pedir(String::from("\nPulse Enter para abrir el intérprete. "), true));
        }
    }

    fn configuracion(&self, clave: &str) -> Option<String> {
        let c = self.maquina.as_ref()?.configuracion.as_ref()?;
        match c.leer(clave) {
            Ok(v) => Some(v),
            Err(f) => {
                println!("sistema: leer {}: {}", clave, f);
                None
            }
        }
    }

    fn numero_de_sesion(&mut self) -> u32 {
        self.siguiente_sesion += 1;
        self.siguiente_sesion
    }

    fn armar_sesion(&mut self, usuarios: usuarios::Cliente, entrada: usuarios::cliente::Entrada) -> Result<Sesion, String> {
        let id = self.numero_de_sesion();
        let m = self.maquina.as_ref().ok_or_else(|| String::from("no hay servicios"))?;
        let mut avisos = Vec::new();
        let sesion = Sesion::abrir(id, &self.base, m, usuarios, &entrada.info, entrada.archivos, &mut avisos);
        decir(&avisos);
        sesion
    }

    /// La sesión del dueño de la máquina; sin `usuarios`, una de emergencia.
    fn sesion_del_dueno(&mut self) -> Result<Sesion, String> {
        match self.maquina.as_ref().and_then(|m| m.usuarios.as_ref()).map(|u| levantar::sesion_dueno(u, &self.archivos)) {
            Some(Ok((u, e))) => return self.armar_sesion(u, e),
            Some(Err(t)) => println!("sistema: {}", t),
            None => println!("sistema: usuarios no corre"),
        }
        println!("sistema: se abre una sesión de emergencia con la conexión del dueño a los archivos");
        let id = self.numero_de_sesion();
        Sesion::emergencia(id, &self.base, &self.archivos)
    }

    /// Sin contraseña (no hay instalación). Con `instalador`, primero él.
    fn abrir_dueno(&mut self, s: &mut Servidor, instalador: bool) {
        let sesion = match self.sesion_del_dueno() {
            Ok(x) => x,
            Err(t) => {
                println!("sistema: no se pudo abrir la sesión: {}", t);
                self.modo = Modo::Reabrir(Renglon::pedir(String::from("Pulse Enter para reintentar. "), true));
                return;
            }
        };
        let id = sesion.id;
        self.sesiones.push(sesion);
        if instalador && self.base.programa(INSTALADOR).is_some() {
            if self.lanzar_en_consola(s, id, INSTALADOR, &[], Rol::Instalador).is_ok() {
                return;
            }
        } else if instalador {
            println!("sistema: el paquete de arranque no trae {}", INSTALADOR);
        }
        self.abrir_interprete(s, id);
    }

    fn entrar_sola(&mut self, s: &mut Servidor, nombre: &str) -> Result<(), String> {
        let primera = self.maquina.as_ref().and_then(|m| m.usuarios.as_ref()).ok_or_else(|| String::from("usuarios no corre"))?;
        let (dueno, _) = levantar::sesion_dueno(primera, &self.archivos)?;
        let otra = dueno.cambiar_de_usuario(nombre, None).map_err(|e| format!("{}", e))?;
        let sesion = self.armar_sesion(otra.usuarios, usuarios::cliente::Entrada { info: otra.info, archivos: otra.archivos })?;
        self.iniciar(s, sesion, true);
        Ok(())
    }

    /// Si la cuenta activó entrar con huella, empieza a leer; la contraseña
    /// sigue valiendo.
    fn ofrecer_huella(&mut self, nombre: &str) -> bool {
        let Some(primera) = self.maquina.as_ref().and_then(|m| m.usuarios.as_ref()) else { return false };
        let empezada = primera.abrir_conexion().and_then(|c| {
            let c = c.con_origen("consola");
            c.huella_entrar(nombre).map(|()| c)
        });
        match empezada {
            Ok(usuarios) => {
                let proxima = Instante::ahora();
                self.huella_entrada = Some(HuellaEntrada { usuarios, proxima, dicho: String::new() });
                true
            }
            Err(e) => {
                // Sin haberla activado no hay nada que decir.
                if !e.es(usuarios::ErrorUsuarios::NoExiste) {
                    println!("sin huella: {}", e);
                }
                false
            }
        }
    }

    fn soltar_huella(&mut self) {
        if let Some(h) = self.huella_entrada.take() {
            // Si ya terminó, no hay nada que cancelar.
            let _ = h.usuarios.huella_cancelar();
        }
    }

    fn mirar_huella(&mut self, s: &mut Servidor) {
        let Some(mut h) = self.huella_entrada.take() else { return };
        let (estado, entrada) = match h.usuarios.huella_estado() {
            Ok(x) => x,
            Err(e) => {
                println!("\nsin huella: {}", e);
                self.repintar();
                return;
            }
        };
        if let Some(entrada) = entrada {
            println!();
            self.modo = Modo::Terminal;
            match self.armar_sesion(h.usuarios, entrada) {
                Ok(sesion) => {
                    self.reintentos = 0;
                    self.iniciar(s, sesion, true);
                }
                Err(t) => {
                    println!("no se pudo entrar: {}", t);
                    self.pedir_nombre();
                }
            }
            return;
        }
        let (texto, sigue) = match estado.paso {
            PasoHuella::Repetir => (estado.texto, true),
            PasoHuella::NoCoincide => (String::from("el dedo no coincide: escriba la contraseña"), false),
            PasoHuella::Fallo => (format!("sin huella: {}", estado.texto), false),
            _ => (String::new(), true),
        };
        if !texto.is_empty() && texto != h.dicho {
            println!("\n{}", texto);
            self.repintar();
            h.dicho = texto;
        }
        if sigue {
            h.proxima = Instante::ahora().mas(Duracion::desde_ms(200));
            self.huella_entrada = Some(h);
        }
    }

    fn intentar(&mut self, s: &mut Servidor, nombre: &str, clave: &[u8]) {
        match self.autenticar(nombre, clave) {
            Ok(sesion) => {
                self.reintentos = 0;
                self.iniciar(s, sesion, true);
            }
            Err(t) => {
                println!("no se pudo entrar: {}", t);
                self.pedir_nombre();
            }
        }
    }

    fn autenticar(&mut self, nombre: &str, clave: &[u8]) -> Result<Sesion, String> {
        let (usuarios, entrada) = self.identificar(nombre, clave)?;
        self.armar_sesion(usuarios, entrada)
    }

    /// Comprueba quién es: la conexión con la sesión que se abrió para ello.
    fn identificar(&mut self, nombre: &str, clave: &[u8]) -> Result<(usuarios::Cliente, usuarios::cliente::Entrada), String> {
        let m = self.maquina.as_ref().ok_or_else(|| String::from("no hay servicios"))?;
        let primera = m.usuarios.as_ref().ok_or_else(|| String::from("usuarios no corre"))?;
        let c = primera.abrir_conexion().map_err(|e| format!("{}", e))?.con_origen("consola");
        let (usuarios, entrada) = match c.entrar(nombre, clave) {
            Ok(e) => (c, e),
            Err(e) if nombre == DUENO => {
                // El dueño entra con la llave: `ancla` dice si es esa.
                let (dueno, entrada) = levantar::sesion_dueno(primera, &self.archivos)?;
                if self.llave_consola.is_none() {
                    let ancla = m.ancla.as_ref().ok_or_else(|| format!("{} (y ancla no corre para probar el super sudo)", e))?;
                    let nueva = ancla.conectar().map_err(|f| format!("{} ({})", e, f))?;
                    let testigo = dueno.testigo().map_err(|x| format!("{}", x))?;
                    nueva.identificar(testigo.canal()).map_err(|f| format!("{}", f))?;
                    self.llave_consola = Some(nueva);
                }
                let prueba = self.llave_consola.as_ref().ok_or_else(|| String::from("sin conexión con ancla"))?;
                prueba
                    .levantar(entorno::ancla::proteccion::TODAS, 1, clave)
                    .map_err(|f| format!("ni es la contraseña del dueño ({}) ni el super sudo ({})", e, f))?;
                let _ = prueba.bajar();
                (dueno, entrada)
            }
            Err(e) => return Err(format!("{}", e)),
        };
        Ok((usuarios, entrada))
    }

    /// Lo que ve quien acaba de entrar: primero `sistema.al_entrar`.
    fn iniciar(&mut self, s: &mut Servidor, sesion: Sesion, limpiar: bool) {
        nv::medir::hito("entra una persona");
        let id = sesion.id;
        self.sesiones.push(sesion);
        self.ultima_actividad = Instante::ahora();
        if limpiar {
            print!("{}", LIMPIAR);
        }
        self.modo = Modo::Terminal;
        if let Some(ordenes) = self.configuracion("sistema.al_entrar").filter(|o| !o.trim().is_empty()) {
            let argumentos = [String::from("-c"), ordenes];
            if self.lanzar_en_consola(s, id, INTERPRETE, &argumentos, Rol::AlEntrar).is_ok() {
                return;
            }
        }
        self.tras_al_entrar(s, id);
    }

    fn tras_al_entrar(&mut self, s: &mut Servidor, sesion: u32) {
        // `al_entrar` pudo abrir el escritorio: al salir de él viene la consola.
        if self.escritorio.is_some() || !self.sesiones.iter().any(|x| x.id == sesion) {
            return;
        }
        if self.base.video.is_some() && self.configuracion("sistema.escritorio_al_entrar").as_deref() == Some("si") {
            match self.lanzar_escritorio(s, sesion) {
                Ok(()) => return,
                Err(t) => println!("sistema: {}", t),
            }
        }
        self.abrir_interprete(s, sesion);
    }

    fn abrir_interprete(&mut self, s: &mut Servidor, sesion: u32) {
        if self.lanzar_en_consola(s, sesion, INTERPRETE, &[], Rol::Interprete).is_err() {
            self.cerrar_sesion(s, sesion);
            self.modo = Modo::Reabrir(Renglon::pedir(String::from("\nPulse Enter para reintentar. "), true));
            return;
        }
        if !self.con_interprete.contains(&sesion) {
            self.con_interprete.push(sesion);
        }
    }

    // ---- Programas ----------------------------------------------------------

    #[allow(clippy::too_many_arguments)]
    fn lanzar(
        &mut self,
        s: &mut Servidor,
        sesion: u32,
        nombre: &str,
        argumentos: &[String],
        mut adjuntos: Vec<(String, Manija)>,
        padre: u64,
        rol: Rol,
    ) -> Result<u64, String> {
        // Con la personalidad de Linux, cada programa de la sesión recibe sus dos
        // conexiones. El instalador las pide él, ya elegida la personalidad.
        let con_linux = self.con_linux();
        let trae = |a: &[(String, Manija)], n: &str| a.iter().any(|x| x.0 == n);
        if con_linux
            && !matches!(rol, Rol::Linux | Rol::Instalador)
            && !trae(&adjuntos, entorno::sesion::LINUX)
            && self.hay_distribucion()
            && let Some(c) = self.canal_linux(s, sesion)
        {
            adjuntos.push((String::from(entorno::sesion::LINUX), c.en_manija()));
        }
        if con_linux
            && rol != Rol::Instalador
            && !trae(&adjuntos, entorno::sesion::DISTRIBUCIONES)
            && let Some(c) = self.canal_distribuciones(s)
        {
            adjuntos.push((String::from(entorno::sesion::DISTRIBUCIONES), c.en_manija()));
        }
        let (nuestro, suyo) = base::par()?;
        let conexion = s.agregar(nuestro).map_err(|e| format!("observar el canal del programa: {}", e.nombre()))?;
        let lanzado = (|| {
            let ses = self.sesion(sesion).ok_or_else(|| String::from("la sesión ya no está"))?;
            let ancla_de = self.programas.iter().find(|p| p.clave == padre).and_then(|p| p.ancla.as_ref());
            sesion::lanzar(&self.base, ses, Pedido { programa: nombre, argumentos, adjuntos, ancla_de }, suyo)
        })();
        let (proceso, ancla) = match lanzado {
            Ok(x) => x,
            Err(t) => {
                s.cerrar(conexion);
                return Err(t);
            }
        };
        let clave = self.clave();
        if let Err(e) = s.observar(&proceso, clave, senales::TERMINADO) {
            println!("sistema: no se pudo vigilar {}: {} ({:?})", nombre, e.nombre(), e);
        }
        let encargado = self.programas.iter().find(|p| p.clave == padre).and_then(|p| {
            p.encargado.clone().or_else(|| (!a_la_orden(&p.nombre)).then(|| p.nombre.clone()))
        });
        self.programas.push(Programa { clave, nombre: String::from(nombre), sesion, proceso, ancla, rol, encargado });
        self.conexiones.push((conexion, sesion, clave));
        Ok(clave)
    }

    /// Un programa con la consola por terminal.
    fn lanzar_en_consola(
        &mut self,
        s: &mut Servidor,
        sesion: u32,
        nombre: &str,
        argumentos: &[String],
        rol: Rol,
    ) -> Result<(), ()> {
        let hecho = (|| {
            let (nuestro, suyo) = base::par()?;
            let clave_terminal = self.clave();
            s.observar(&nuestro, clave_terminal, senales::LEGIBLE | senales::PAR_CERRADO)
                .map_err(|e| format!("observar la terminal: {}", e.nombre()))?;
            let adjuntos = vec![(String::from(entorno::sesion::TERMINAL), suyo.en_manija())];
            match self.lanzar(s, sesion, nombre, argumentos, adjuntos, 0, rol) {
                Ok(clave) => Ok((Terminal::nueva(nuestro, clave_terminal), clave)),
                Err(t) => {
                    let _ = s.puerto.cancelar_espera(clave_terminal);
                    Err(t)
                }
            }
        })();
        match hecho {
            Ok((terminal, clave)) => {
                self.cerrar_terminal(s);
                self.terminal = Some(terminal);
                self.frente = Some(clave);
                self.modo = Modo::Terminal;
                Ok(())
            }
            Err(t) => {
                println!("sistema: {}", t);
                Err(())
            }
        }
    }

    fn cerrar_terminal(&mut self, s: &mut Servidor) {
        if let Some(mut t) = self.terminal.take() {
            t.mostrar(self.bloqueo.is_none());
            let _ = s.puerto.cancelar_espera(t.clave);
        }
    }

    fn lanzar_escritorio(&mut self, s: &mut Servidor, sesion: u32) -> Result<(), String> {
        if self.escritorio.is_some() {
            return Err(String::from("el escritorio ya está a la vista"));
        }
        nv::medir::hito("se lanza el escritorio");
        let video = self.base.video.as_ref().ok_or_else(|| String::from("no hay video: el servicio de pantalla no corre, no se puede abrir el escritorio"))?;
        let video = video.conectar().map_err(|e| format!("no hay video: {}", e.texto))?.en_canal();
        let usb = self.base.usb.as_ref().ok_or_else(|| String::from("no hay servicio usb para el escritorio"))?;
        let usb = usb.conectar_canal().map_err(|e| format!("otra conexión con usb: {}", e.nombre()))?;
        let mut adjuntos = vec![
            (String::from(entorno::sesion::VIDEO), video.en_manija()),
            (String::from(entorno::sesion::USB), usb.en_manija()),
        ];
        if let Some(entrada) = &self.base.entrada {
            match entrada.conectar_canal() {
                Ok(c) => adjuntos.push((String::from(entorno::sesion::ENTRADA), c.en_manija())),
                Err(e) => println!("sistema: el escritorio va sin entrada, con usb: {} ({:?})", e.nombre(), e),
            }
        }
        let (nuestro, suyo) = base::par()?;
        adjuntos.push((String::from(entorno::sesion::BLOQUEO), suyo.en_manija()));
        match self.integrar(sesion) {
            Ok(Some(c)) => adjuntos.push((String::from(entorno::sesion::INTEGRACION), c.en_manija())),
            Ok(None) => {}
            Err(e) => println!("sistema: el escritorio va sin integración con el anfitrión: {}", e),
        }
        self.escritorio = Some(self.lanzar(s, sesion, ESCRITORIO, &[], adjuntos, 0, Rol::Escritorio)?);
        self.al_escritorio = Some(nuestro);
        Ok(())
    }

    /// Dentro de una máquina virtual, le dice a `integracion` quién entra al
    /// escritorio y devuelve el canal que es para él.
    fn integrar(&self, sesion: u32) -> Result<Option<Canal>, String> {
        let Some(servicio) = &self.base.integracion else { return Ok(None) };
        let Some(entra) = self.sesiones.iter().find(|x| x.id == sesion) else { return Ok(None) };
        let dueno = levantar::conexion_archivos(&self.archivos)?;
        let suya = levantar::conexion_archivos(&entra.archivos)?;
        let (escritorio, del_servicio) = base::par()?;
        let mandar = |m: Mensaje, manijas: Vec<Manija>| {
            servicio
                .escribir_moviendo(&m.escribir(), manijas)
                .map_err(|e| format!("CanalEscribir: {} ({:?})", e.error.nombre(), e.error))
        };
        mandar(Mensaje::Archivos, vec![dueno.en_manija()])?;
        mandar(Mensaje::Sesion { persona: entra.persona.clone() }, vec![suya.en_manija(), del_servicio.en_manija()])?;
        Ok(Some(escritorio))
    }

    fn programa_terminado(&mut self, s: &mut Servidor, clave: u64) {
        // Bloqueada no se vuelve a la consola ni se abre nada: se atiende al abrir.
        let a_la_vista = self.escritorio == Some(clave) || self.frente == Some(clave);
        if a_la_vista && let Some(b) = &mut self.bloqueo {
            let suyo = self.programas.iter().any(|p| p.clave == clave && p.sesion == b.sesion);
            if suyo && !b.aplazados.contains(&clave) {
                let _ = s.puerto.cancelar_espera(clave);
                b.aplazados.push(clave);
                self.mostrar_bloqueo();
                return;
            }
        }
        let Some(i) = self.programas.iter().position(|p| p.clave == clave) else { return };
        let p = self.programas.remove(i);
        let _ = s.puerto.cancelar_espera(clave);
        let codigo = p.proceso.codigo_salida().unwrap_or(-1);
        let motivo = if codigo >= 0 {
            format!("código {}", codigo)
        } else {
            match Error::desde_codigo(-codigo) {
                Some(e) => format!("código {}: {}", codigo, e.nombre()),
                None => format!("código {}", codigo),
            }
        };
        if self.escritorio == Some(clave) {
            self.escritorio = None;
            print!("{}", LIMPIAR);
            if codigo != 0 {
                println!("sistema: el escritorio terminó con {}", motivo);
            }
            if self.frente.is_some() {
                if let Some(t) = &mut self.terminal {
                    t.enviar(pantalla::tamano());
                    t.mostrar(true);
                }
            } else if self.con_interprete.contains(&p.sesion) {
                self.cerrar_sesion(s, p.sesion);
                self.volver();
            } else if self.sesiones.iter().any(|x| x.id == p.sesion) {
                self.abrir_interprete(s, p.sesion);
            }
            return;
        }
        if p.rol == Rol::Linux {
            self.linux.retain(|l| l.2 != clave);
            println!("\nsistema: linux.elf terminó con {}; se vuelve a levantar para lo siguiente", motivo);
            self.repintar();
            return;
        }
        if self.frente != Some(clave) {
            return;
        }
        self.cerrar_terminal(s);
        self.frente = None;
        if codigo != 0 {
            println!("sistema: {} terminó con {}", p.nombre, motivo);
        }
        match p.rol {
            Rol::AlEntrar => self.tras_al_entrar(s, p.sesion),
            Rol::Instalador => {
                if self.tras_instalar.is_some() {
                    self.entrar_instalado(s);
                } else if self.sesiones.iter().any(|x| x.id == p.sesion) {
                    self.abrir_interprete(s, p.sesion);
                }
            }
            Rol::Interprete if self.escritorio.is_none() => {
                self.cerrar_sesion(s, p.sesion);
                self.volver();
            }
            _ => {}
        }
    }

    /// Termina la sesión y olvida sus programas.
    fn cerrar_sesion(&mut self, s: &mut Servidor, sesion: u32) {
        let Some(i) = self.sesiones.iter().position(|x| x.id == sesion) else { return };
        self.revocar_de(s, Some(sesion));
        let ses = self.sesiones.remove(i);
        let frente = self.frente;
        let mut era_frente = false;
        let mut era_escritorio = false;
        for p in self.programas.iter().filter(|p| p.sesion == sesion) {
            let _ = s.puerto.cancelar_espera(p.clave);
            era_frente |= frente == Some(p.clave);
            era_escritorio |= self.escritorio == Some(p.clave);
        }
        ses.cerrar();
        // Sin la sesión no queda nada que proteger.
        if self.bloqueo.as_ref().is_some_and(|b| b.sesion == sesion) {
            self.bloqueo = None;
        }
        self.programas.retain(|p| p.sesion != sesion);
        self.linux.retain(|l| l.0 != sesion);
        self.con_interprete.retain(|x| *x != sesion);
        if era_frente {
            self.cerrar_terminal(s);
            self.frente = None;
        }
        if era_escritorio {
            self.escritorio = None;
            print!("{}", LIMPIAR);
        }
    }

    fn cerrar_todo(&mut self, s: &mut Servidor) {
        while let Some(id) = self.sesiones.first().map(|x| x.id) {
            self.cerrar_sesion(s, id);
        }
        if let Some((sesion, _)) = self.tras_instalar.take() {
            // Se cierra como las demás, con lo que ya corra en ella.
            let id = sesion.id;
            self.sesiones.push(sesion);
            self.cerrar_sesion(s, id);
        }
    }

    fn entrar_instalado(&mut self, s: &mut Servidor) {
        let Some((sesion, _)) = self.tras_instalar.take() else { return };
        while let Some(id) = self.sesiones.first().map(|x| x.id) {
            self.cerrar_sesion(s, id);
        }
        // Sin limpiar: lo último que dijo el instalador queda a la vista.
        self.iniciar(s, sesion, false);
    }

    // ---- Energía ------------------------------------------------------------

    fn vaciar(&self) {
        if let Err(e) = self.archivos.vaciar_todo() {
            println!("sistema: no se pudo llevar al disco lo pendiente: {}", e);
        }
    }

    fn apagar(&mut self, s: &mut Servidor, que: u32) {
        let reiniciar = que == energia::REINICIAR;
        self.escritorio = None;
        println!("\n{}…", if reiniciar { "Reiniciando" } else { "Apagando" });
        self.cerrar_todo(s);
        self.soltar(s);
        let a = if reiniciar { accion::REINICIAR } else { accion::APAGAR };
        match self.base.energia.as_ref().map(|e| e.accion(a, true)) {
            Some(Ok(())) => {
                let _ = nv::llamada::dormir(plazo_en(Duracion::desde_s(20)));
                println!("sistema: la política de energía aceptó y la máquina sigue encendida");
            }
            Some(Err(e)) => println!("sistema: la política de energía no pudo: {} ({:?})", e.nombre(), e),
            None => println!("sistema: no hay servicio de política de energía"),
        }
        match &self.base.raiz {
            Some(r) => {
                let e = if reiniciar { r.reiniciar() } else { r.apagar() };
                println!("sistema: el núcleo no pudo: {} ({:?})", e.nombre(), e);
            }
            None => println!("sistema: no hay recurso raíz"),
        }
        self.levantar(s, Para::Arranque);
        self.entrada(s);
    }

    // ---- Bloqueo ------------------------------------------------------------

    /// La sesión de lo que se ve: el escritorio o el programa de la consola.
    fn sesion_a_la_vista(&self) -> Option<u32> {
        let clave = self.escritorio.or(self.frente)?;
        self.programas.iter().find(|p| p.clave == clave).map(|p| p.sesion)
    }

    fn bloquear(&mut self) -> Result<(), String> {
        if self.bloqueo.is_some() {
            return Ok(());
        }
        if !self.instalada() || self.maquina.as_ref().is_none_or(|m| m.usuarios.is_none()) {
            return Err(String::from("sin instalación o sin usuarios no hay contraseña con que abrir"));
        }
        if self.tras_instalar.is_some() {
            return Err(String::from("mientras se termina de instalar no se bloquea"));
        }
        let sesion = self.sesion_a_la_vista().ok_or_else(|| String::from("no hay ninguna sesión a la vista"))?;
        let persona = self.sesion(sesion).map(|x| x.persona.clone()).ok_or_else(|| String::from("la sesión ya no está"))?;
        self.bloqueo = Some(Bloqueo::nuevo(sesion, persona));
        self.confirmar_reinicio = false;
        self.pedir_huella_de_bloqueo();
        self.mostrar_bloqueo();
        Ok(())
    }

    /// Lee el dedo si la cuenta bloqueada activó entrar con huella. Es la misma
    /// operación que entrar: cuenta los mismos intentos y respeta sus esperas.
    fn pedir_huella_de_bloqueo(&mut self) {
        let Some(b) = &mut self.bloqueo else { return };
        if b.sin_huella || b.huella.is_some() {
            return;
        }
        b.huella_en = None;
        let Some(primera) = self.maquina.as_ref().and_then(|m| m.usuarios.as_ref()) else { return };
        let empezada = primera.abrir_conexion().and_then(|c| {
            let c = c.con_origen("consola");
            c.huella_entrar(&b.persona).map(|()| c)
        });
        match empezada {
            Ok(usuarios) => {
                b.huella = Some(Lectura { usuarios, proxima: Instante::ahora() });
                if b.mensaje.is_empty() {
                    b.mensaje = String::from("ponga el dedo o escriba la contraseña");
                }
            }
            // Sin haberla activado no hay nada que decir.
            Err(e) if e.es(usuarios::ErrorUsuarios::NoExiste) => b.sin_huella = true,
            // La espera la dice la contraseña con la que se probó.
            Err(e) if matches!(e.usuarios(), Some(usuarios::ErrorUsuarios::Esperar(_))) => {}
            // Se dice una vez; vuelve a probarse con Esc o al despertar.
            Err(e) => {
                b.sin_huella = true;
                let texto = format!("sin huella: {e}");
                if !b.mensaje.contains(&texto) {
                    let antes = if b.mensaje.is_empty() { String::new() } else { format!("{} · ", b.mensaje) };
                    b.mensaje = antes + &texto;
                }
            }
        }
    }

    fn mirar_huella_de_bloqueo(&mut self, s: &mut Servidor) {
        let Some(b) = &mut self.bloqueo else { return };
        if b.huella_en.is_some_and(Instante::vencido) {
            self.pedir_huella_de_bloqueo();
            self.mostrar_bloqueo();
            return;
        }
        if !b.huella.as_ref().is_some_and(|h| h.proxima.vencido()) {
            return;
        }
        let Some(mut h) = b.huella.take() else { return };
        let (texto, sigue) = match h.usuarios.huella_estado() {
            Ok((_, Some(_))) => {
                // Esa sesión solo sirvió para comprobar.
                let _ = h.usuarios.salir();
                self.desbloquear(s);
                return;
            }
            Ok((estado, None)) => match estado.paso {
                PasoHuella::Repetir => (estado.texto, true),
                PasoHuella::NoCoincide => (format!("{}: escriba la contraseña", estado.texto), false),
                PasoHuella::Fallo => (format!("sin huella: {}", estado.texto), false),
                _ => (String::new(), true),
            },
            Err(e) => (format!("sin huella: {}", e), false),
        };
        if sigue {
            h.proxima = Instante::ahora().mas(Duracion::desde_ms(200));
            b.huella = Some(h);
        }
        if !texto.is_empty() && texto != b.mensaje {
            b.mensaje = texto;
            self.mostrar_bloqueo();
        }
    }

    /// Antes de dormir se suelta el lector: al despertar se vuelve a pedir.
    fn soltar_huella_al_dormir(&mut self) {
        if let Some(b) = &mut self.bloqueo {
            b.soltar_huella();
        }
    }

    /// Lo pinta quien esté a la vista: el escritorio o, sin él, la consola.
    fn mostrar_bloqueo(&mut self) {
        let Some(b) = &self.bloqueo else { return };
        let con_escritorio = self.escritorio.is_some_and(|c| !b.aplazados.contains(&c));
        match (&self.al_escritorio, con_escritorio) {
            // Si no lee, ya está sin atender a nadie.
            (Some(c), true) => drop(c.escribir(&b.aviso().bytes())),
            _ => b.pintar(),
        }
    }

    fn tecla_bloqueada(&mut self, s: &mut Servidor, t: Tecla) {
        let Some(b) = &mut self.bloqueo else { return };
        // Esc vuelve a probar el lector aunque antes no se pudiera.
        if t.codigo == tecla::ESCAPE {
            b.sin_huella = false;
        }
        let Some(mut clave) = b.tecla(&t) else {
            // Una lectura que venció o no sirvió se vuelve a pedir al teclear.
            if b.huella.is_none() && b.huella_en.is_none() {
                self.pedir_huella_de_bloqueo();
            }
            self.mostrar_bloqueo();
            return;
        };
        b.soltar_huella();
        let persona = b.persona.clone();
        let hecho = self.identificar(&persona, &clave);
        borrar(&mut clave);
        match hecho {
            Ok((usuarios, _)) => {
                // Esa sesión solo sirvió para comprobar.
                let _ = usuarios.salir();
                self.desbloquear(s);
            }
            Err(t) => {
                if let Some(b) = &mut self.bloqueo {
                    b.mensaje = t;
                }
                self.pedir_huella_de_bloqueo();
                self.mostrar_bloqueo();
            }
        }
    }

    fn desbloquear(&mut self, s: &mut Servidor) {
        let Some(mut b) = self.bloqueo.take() else { return };
        b.soltar_huella();
        self.ultima_actividad = Instante::ahora();
        if let Some(c) = &self.al_escritorio {
            drop(c.escribir(&AvisoDeBloqueo::Abierta { instante_ns: self.instante_tecla }.bytes()));
        }
        if self.escritorio.is_none_or(|c| b.aplazados.contains(&c)) {
            print!("{}", LIMPIAR);
            if let Some(t) = &self.terminal {
                t.repintar();
            }
        }
        for clave in b.aplazados {
            self.programa_terminado(s, clave);
        }
    }

    /// Bloquea si pasaron los minutos de `sistema.bloquear_tras` sin usarla.
    fn revisar_inactividad(&mut self) {
        self.proxima_inactividad = Instante::ahora().mas(Duracion::desde_s(15));
        if self.bloqueo.is_some() || self.sesion_a_la_vista().is_none() {
            return;
        }
        let minutos = self.configuracion("sistema.bloquear_tras").and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
        if minutos > 0
            && self.ultima_actividad.mas(Duracion::desde_s(minutos.saturating_mul(60))).vencido()
            && let Err(t) = self.bloquear()
        {
            println!("sistema: no se bloqueó: {}", t);
        }
    }

    fn bloquear_al_suspender(&mut self) {
        if self.configuracion("sistema.bloquear_al_suspender").as_deref() != Some("no")
            && self.sesion_a_la_vista().is_some()
            && let Err(t) = self.bloquear()
        {
            println!("sistema: no se bloqueó: {}", t);
        }
    }

    fn suspender(&mut self) -> Result<(), Fallo> {
        self.bloquear_al_suspender();
        self.soltar_huella_al_dormir();
        self.vaciar();
        let hecho = self
            .base
            .energia
            .as_ref()
            .ok_or_else(|| fallo("no hay servicio de política de energía"))
            .and_then(|e| {
                e.accion(accion::SUSPENDER, false).map_err(|x| Fallo::nuevo(x, format!("suspender: {}", x.nombre())))
            });
        if hecho.is_err() {
            self.pedir_huella_de_bloqueo();
        }
        hecho
    }

    // ---- Teclado ------------------------------------------------------------

    /// Se suscribe en `entrada` y, si no está o no los da, en `usb`.
    fn escuchar_teclado(&mut self, s: &mut Servidor) {
        if let Some(entrada) = &self.base.entrada {
            match entrada.suscribir(usb::mascara::ENTRADA) {
                Ok(t) => match s.observar(t.canal(), CLAVE_TECLADO, senales::LEGIBLE | senales::PAR_CERRADO) {
                    Ok(()) => {
                        self.teclas = Some(t);
                        return;
                    }
                    Err(e) => println!("sistema: no se pudo observar a entrada: {} ({:?}); se usa usb", e.nombre(), e),
                },
                Err(e) => println!("sistema: entrada no dio los avisos: {} ({:?}); se usa usb", e.nombre(), e),
            }
            self.base.entrada = None;
        }
        match self.base.usb.as_ref().map(|u| u.suscribir(usb::mascara::ENTRADA)) {
            Some(Ok(t)) => match s.observar(t.canal(), CLAVE_TECLADO, senales::LEGIBLE | senales::PAR_CERRADO) {
                Ok(()) => self.teclas = Some(t),
                Err(e) => println!("sistema: no se pudo observar el teclado: {} ({:?})", e.nombre(), e),
            },
            Some(Err(e)) => println!("sistema: no hay teclado, usb no dio los avisos: {} ({:?})", e.nombre(), e),
            None => println!("sistema: no hay teclado: inicio no dio la conexión con usb"),
        }
    }

    fn teclas(&mut self, s: &mut Servidor) {
        for _ in 0..256 {
            let Some(t) = &self.teclas else { return };
            match t.canal().leer() {
                Ok(m) => {
                    if let Ok(e) = usb::leer::<EventoUsb>(&m.datos) {
                        self.evento(s, &e);
                    }
                }
                Err(Error::DebeEsperar) => return,
                Err(e) => {
                    println!("sistema: se cortaron los avisos del teclado: {} ({:?})", e.nombre(), e);
                    let _ = s.puerto.cancelar_espera(CLAVE_TECLADO);
                    self.teclas = None;
                    // Si eran los de `entrada`, quedan los de `usb`.
                    if self.base.entrada.take().is_some() {
                        self.escuchar_teclado(s);
                    }
                    return;
                }
            }
        }
    }

    fn evento(&mut self, s: &mut Servidor, e: &EventoUsb) {
        if self.ultima_actividad.mas(Duracion::desde_s(1)).vencido() {
            self.ultima_actividad = Instante::ahora();
            if let Some(x) = &self.base.energia {
                // Sin ella solo se pierde el aviso de que alguien está.
                let _ = x.actividad();
            }
        }
        // Los nombres de cuenta y las contraseñas se escriben sin método.
        self.teclado.sin_metodo(self.bloqueo.is_some() || !matches!(self.modo, Modo::Terminal));
        self.instante_tecla = e.instante_ns;
        // La pantalla apagada vuelve con cualquier pulsación.
        if self.pantalla_apagada
            && e.tipo == usb::tipo_evento::TECLA
            && e.estado == usb::estado_tecla::PRESIONADA
            && e.pagina != teclado::especiales::PLACA
            && let Some((t, _)) = &self.especiales
        {
            t.hacer(&Accion::ApagarPantalla);
            self.pantalla_apagada = false;
        }
        let salida = self.teclado.procesar(e);
        let luces = u32::from(self.teclado.bloqueo_mayusculas()) * luz::BLOQ_MAYUS
            + u32::from(self.teclado.bloqueo_numerico()) * luz::BLOQ_NUM;
        if self.luces != Some(luces)
            && let Some((t, _)) = &self.especiales
        {
            t.luces(luces);
            self.luces = Some(luces);
        }
        self.de_teclado(s, salida);
    }

    fn de_teclado(&mut self, s: &mut Servidor, salida: teclado::Salida) {
        // Las teclas de la máquina valen también con el escritorio abierto; lo
        // de abrir programas es suyo.
        for a in &salida.acciones {
            match a {
                Accion::Suspender => {
                    if let Err(f) = self.suspender() {
                        println!("\nsistema: {}", f);
                        self.repintar();
                    }
                }
                Accion::Apagar => self.apagar(s, energia::APAGAR),
                Accion::Bloquear => {
                    if let Err(f) = self.bloquear() {
                        println!("\nsistema: {}", f);
                        self.repintar();
                    }
                }
                a if !a.del_escritorio() => {
                    if let Some((t, _)) = &self.especiales {
                        if *a == Accion::ApagarPantalla {
                            self.pantalla_apagada = !self.pantalla_apagada;
                        }
                        t.hacer(a);
                    }
                }
                _ => {}
            }
        }
        if self.bloqueo.is_some() {
            for (t, _) in &salida.teclas {
                if t.presionada {
                    self.tecla(s, *t);
                }
            }
            return;
        }
        if self.escritorio.is_some() {
            return;
        }
        if let Some(nombre) = &salida.cambio {
            if let Some((_, c)) = &self.especiales
                && let Err(f) = c.fijar("teclado.activa", nombre, None)
            {
                println!("\nsistema: no se anotó la distribución puesta: {}", f);
                self.repintar();
            }
            match &self.terminal {
                Some(t) if matches!(self.modo, Modo::Terminal) => {
                    t.candidatas(Some(&format!("teclado: {}", nombre)));
                    self.encimado = true;
                }
                _ => {
                    println!("\nteclado: {}", nombre);
                    self.repintar();
                }
            }
        } else if (salida.panel || (self.encimado && !salida.teclas.is_empty()))
            && matches!(self.modo, Modo::Terminal)
            && let Some(t) = &self.terminal
        {
            let panel = self.teclado.panel().map(|p| p.renglon());
            t.candidatas(panel.as_deref());
            self.encimado = panel.is_some();
        }
        for (t, _) in &salida.teclas {
            let t = *t;
            if t.presionada {
                self.tecla(s, t);
            }
        }
    }

    fn repintar(&self) {
        match &self.modo {
            Modo::Nombre(r) | Modo::Clave(_, r) | Modo::Reabrir(r) | Modo::Disco(r) => r.pintar(),
            Modo::Terminal => {}
        }
    }

    fn tecla(&mut self, s: &mut Servidor, t: Tecla) {
        if self.confirmar_reinicio {
            self.confirmar_reinicio = false;
            if t.caracter.is_some_and(|c| c.eq_ignore_ascii_case(&'s')) {
                println!("s");
                self.apagar(s, energia::REINICIAR);
            } else {
                println!("no");
                self.repintar();
            }
            return;
        }
        if self.bloqueo.is_some() && !(t.ctrl && t.alt && t.codigo == tecla::SUPRIMIR) {
            self.tecla_bloqueada(s, t);
            return;
        }
        if t.ctrl && t.alt && t.codigo == tecla::SUPRIMIR {
            self.confirmar_reinicio = true;
            print!("\n¿Reiniciar la máquina? (s/n) ");
            return;
        }
        let hecho = match &mut self.modo {
            Modo::Terminal => {
                if let Some(x) = &mut self.terminal
                    && !t.es_modificador()
                {
                    x.enviar(Entrada::Tecla(t));
                }
                return;
            }
            Modo::Nombre(r) | Modo::Clave(_, r) | Modo::Reabrir(r) | Modo::Disco(r) => r.tecla(&t),
        };
        let texto = match hecho {
            Hecho::Sigue => return,
            Hecho::Listo(texto) => Some(texto),
            Hecho::Cancelado => None,
        };
        match (core::mem::replace(&mut self.modo, Modo::Terminal), texto) {
            (Modo::Nombre(_), Some(nombre)) if !nombre.trim().is_empty() => {
                let nombre = String::from(nombre.trim());
                let pregunta = if self.ofrecer_huella(&nombre) { "contraseña (o ponga el dedo): " } else { "contraseña: " };
                self.modo = Modo::Clave(nombre, Renglon::pedir(String::from(pregunta), true));
            }
            (Modo::Clave(nombre, _), Some(clave)) => {
                self.soltar_huella();
                let mut clave = clave.into_bytes();
                self.intentar(s, &nombre, &clave);
                borrar(&mut clave);
            }
            (Modo::Nombre(_) | Modo::Clave(..), _) => {
                self.soltar_huella();
                self.pedir_nombre();
            }
            (Modo::Reabrir(_), _) => {
                if self.instalada() {
                    self.pedir_nombre();
                } else {
                    self.abrir_dueno(s, false);
                }
            }
            (Modo::Disco(r), eleccion) => match eleccion.as_deref().map(str::trim) {
                Some("1") => self.abrir_dueno(s, false),
                Some("2") => self.abrir_dueno(s, true),
                Some("3") => self.apagar(s, energia::REINICIAR),
                _ => {
                    r.pintar();
                    self.modo = Modo::Disco(r);
                }
            },
            (Modo::Terminal, _) => {}
        }
    }

    // ---- Pedidos ------------------------------------------------------------

    /// Una sesión abierta, o la de la persona recién instalada que espera a que
    /// el instalador termine: ya tiene su `linux.elf`, que estrena la
    /// distribución (D-057).
    pub(crate) fn sesion(&self, id: u32) -> Option<&Sesion> {
        self.sesiones.iter().chain(self.tras_instalar.as_ref().map(|x| &x.0)).find(|x| x.id == id)
    }

    fn quien(&self, conexion: u64) -> Result<(u32, u64), Fallo> {
        let (_, sesion, programa) =
            *self.conexiones.iter().find(|c| c.0 == conexion).ok_or_else(|| fallo("la conexión no es de ninguna sesión"))?;
        if self.sesion(sesion).is_none() {
            return Err(Fallo::nuevo(Error::ParCerrado, "la sesión ya terminó"));
        }
        Ok((sesion, programa))
    }

    fn lanzables(&self) -> Vec<&str> {
        self.base
            .paquete
            .iter()
            .map(|p| p.nombre.as_str())
            .filter(|n| n.ends_with(".elf") && !SERVICIOS.iter().any(|s| n.eq_ignore_ascii_case(s)))
            .collect()
    }

    fn estado(&mut self, sesion: u32) -> sistema::Estado {
        let mut e = sistema::Estado {
            persona: self.sesiones.iter().find(|x| x.id == sesion).map(|x| x.persona.clone()).unwrap_or_default(),
            maquina: self.nombre.clone(),
            instalado: self.instalada(),
            hay_video: self.base.video.is_some(),
            ..Default::default()
        };
        let Some(r) = &self.base.raiz else { return e };
        if let Ok(m) = r.mediciones_sistema() {
            e.encendido_ns = m.tiempo_encendido_ns as u64;
            e.memoria_total = m.memoria_total;
            e.memoria_libre = m.memoria_libre;
            e.cpus = m.cpus;
            e.procesos = m.procesos as u32;
            e.hilos = m.hilos as u32;
        }
        let (mut ocupado, mut total) = (0u64, 0u64);
        for cpu in 0..e.cpus {
            if let Ok(m) = r.mediciones_cpu(cpu) {
                let o = (m.tiempo_usuario_ns + m.tiempo_nucleo_ns + m.tiempo_interrupciones_ns) as u64;
                ocupado += o;
                total += o + m.tiempo_inactivo_ns as u64;
            }
        }
        let (o, t) = (ocupado.saturating_sub(self.cpu_antes.0), total.saturating_sub(self.cpu_antes.1));
        self.cpu_antes = (ocupado, total);
        e.uso_milesimas = (o.saturating_mul(1000) / t.max(1)).min(1000) as u32;
        e
    }

    fn pedir_instalado(&mut self, s: &mut Servidor, conexion: u64, datos: &mut sistema::Basico) -> Result<(), Fallo> {
        let (sesion, programa) = self.quien(conexion)?;
        let dueno = self.sesiones.iter().any(|x| x.id == sesion && x.dueno);
        if self.instalada() && !dueno {
            return Err(Fallo::nuevo(Error::SinDerechos, "solo el dueño de la máquina puede volver a instalar"));
        }
        if self.tras_instalar.is_some() {
            return Err(Fallo::nuevo(Error::Ocupado, "ya se terminó de instalar"));
        }
        if !usuarios::modelo::nombre_valido(&datos.persona) || datos.persona == DUENO {
            return Err(fallo(format!("«{}» no sirve como nombre de persona", datos.persona)));
        }
        if datos.contrasena.is_empty() || datos.super_sudo.is_empty() {
            return Err(fallo("faltan la contraseña o el super sudo"));
        }
        // Todo lo demás de las sesiones se termina antes de cambiar de disco.
        for p in self.programas.iter().filter(|p| p.clave != programa) {
            let _ = p.proceso.terminar(0);
        }
        // Las `linux.elf` se olvidan aquí: que terminen no es una caída.
        for (_, _, clave) in core::mem::take(&mut self.linux) {
            let _ = s.puerto.cancelar_espera(clave);
            self.programas.retain(|p| p.clave != clave);
        }
        self.levantar(s, Para::Instalar(datos.particion));
        let sesion = self.completar_instalacion(datos);
        match sesion {
            Ok(sesion) => {
                self.tras_instalar = Some((sesion, Some(Instante::ahora().mas(ESPERA_INSTALADOR))));
                Ok(())
            }
            Err(f) => {
                self.pendientes.push(Pendiente::FalloInstalar(format!("{}", f)));
                Err(f)
            }
        }
    }

    /// Con los servicios ya sobre el disco.
    fn completar_instalacion(&mut self, datos: &sistema::Basico) -> Result<Sesion, Fallo> {
        match self.maquina.as_ref().map(|m| &m.disco) {
            Some(Disco::Montado) => {}
            Some(Disco::Fallo(t)) => return Err(fallo(format!("el disco preparado no se pudo montar: {}", t))),
            _ => return Err(fallo("ningún disco tiene ya la partición que se preparó")),
        }
        let (usuarios, entrada) = crate::instalar::instalar(
            self.maquina.as_ref().ok_or_else(|| fallo("no hay servicios"))?,
            &self.archivos,
            datos,
        )?;
        if let Some(m) = &mut self.maquina {
            m.instalada = true;
        }
        self.armar_sesion(usuarios, entrada).map_err(fallo)
    }
}

impl Atender for Estado {
    fn peticion(
        &mut self,
        s: &mut Servidor,
        conexion: u64,
        operacion: u32,
        cuerpo: &mut entorno::codec::Lector<'_>,
        manijas: Vec<ManijaRecibida>,
    ) -> entorno::llamar::R<entorno::servidor::Contestacion> {
        use entorno::codec::Escritor;
        use sistema::orden;
        let (sesion, programa) = self.quien(conexion)?;
        // Bloqueada, a esa sesión no se le da ningún programa ni conexión.
        if self.bloqueo.as_ref().is_some_and(|b| b.sesion == sesion)
            && [orden::LANZAR, orden::ESCRITORIO, orden::CANAL, orden::INSTALADO].contains(&operacion)
        {
            return Err(Fallo::nuevo(Error::SinDerechos, "la sesión está bloqueada"));
        }
        let mut e = Escritor::default();
        match operacion {
            orden::PROGRAMAS => {
                e.textos(&self.lanzables());
            }
            orden::LANZAR => {
                let mut nombre = cuerpo.texto()?;
                let argumentos = cuerpo.textos()?;
                let canales = cuerpo.textos()?;
                if canales.len() != manijas.len() {
                    return Err(fallo("los nombres de los canales no son tantos como los adjuntos"));
                }
                if !nombre.ends_with(".elf") {
                    nombre.push_str(".elf");
                }
                if !self.lanzables().iter().any(|n| n.eq_ignore_ascii_case(&nombre)) {
                    return Err(Fallo::nuevo(Error::NoEncontrado, format!("no hay ningún programa «{}»", nombre)));
                }
                let adjuntos = canales.into_iter().zip(manijas.into_iter().map(|m| m.manija)).collect();
                let clave = self.lanzar(s, sesion, &nombre, &argumentos, adjuntos, programa, Rol::Otro).map_err(fallo)?;
                let p = self.programas.iter().find(|p| p.clave == clave).ok_or_else(|| fallo("el programa no quedó"))?;
                let copia = p.proceso.duplicar_igual()?;
                return Ok(entorno::servidor::Contestacion { cuerpo: e, manijas: vec![copia] });
            }
            orden::ESTADO => self.estado(sesion).escribir(&mut e),
            orden::PANTALLAS => {
                let video = self.base.video.as_ref().ok_or_else(|| Fallo::nuevo(Error::NoEncontrado, "no hay servicio de video"))?;
                crate::monitores::equipo(video)?.escribir(&mut e);
            }
            orden::APARATOS => {
                let que = cuerpo.u32()?;
                let preguntas =
                    self.aparatos.get_or_insert_with(|| crate::aparatos::Preguntas::nuevas(&self.base, self.plataforma.clone()));
                let canal = preguntas.preguntar(que).map_err(fallo)?;
                return Ok(entorno::servidor::Contestacion { cuerpo: e, manijas: vec![canal.en_manija()] });
            }
            orden::ENERGIA => {
                let que = cuerpo.u32()?;
                if !self.sesiones.iter().any(|x| x.id == sesion && x.puede_apagar()) {
                    return Err(Fallo::nuevo(Error::SinDerechos, "esta persona no tiene el derecho maquina.apagar"));
                }
                match que {
                    energia::APAGAR | energia::REINICIAR => self.pendientes.push(Pendiente::Energia(que)),
                    energia::SUSPENDER => self.suspender()?,
                    _ => return Err(fallo("no hay tal pedido de energía")),
                }
            }
            orden::SALIR => self.pendientes.push(Pendiente::Salir(sesion)),
            orden::PROCESOS => {
                let lista: Vec<&Programa> = self.programas.iter().filter(|p| p.sesion == sesion).collect();
                e.u32(lista.len() as u32);
                for p in lista {
                    let info = p.proceso.info_proceso().ok();
                    e.u64(p.proceso.id().unwrap_or(0))
                        .texto(&p.nombre)
                        .u64(info.as_ref().map_or(0, |i| i.memoria_residente as u64))
                        .u64(info.as_ref().map_or(0, |i| (i.tiempo_usuario_ns + i.tiempo_nucleo_ns) as u64));
                }
            }
            orden::TERMINAR => {
                let id = cuerpo.u64()?;
                let p = self
                    .programas
                    .iter()
                    .find(|p| p.sesion == sesion && p.proceso.id() == Ok(id))
                    .ok_or_else(|| Fallo::nuevo(Error::NoEncontrado, "no hay tal proceso en esta sesión"))?;
                p.proceso.terminar(-(Error::Interrumpido as i64))?;
            }
            orden::INSTALADO => {
                let mut datos = sistema::Basico::leer(cuerpo)?;
                let hecho = self.pedir_instalado(s, conexion, &mut datos);
                borrar(&mut datos.contrasena);
                borrar(&mut datos.super_sudo);
                hecho?;
            }
            orden::ESCRITORIO => self.lanzar_escritorio(s, sesion).map_err(fallo)?,
            orden::BLOQUEAR => self.bloquear().map_err(fallo)?,
            orden::CANAL => {
                let nombre = cuerpo.texto()?;
                let canal = self.canal_pedido(s, sesion, programa, &nombre)?;
                return Ok(entorno::servidor::Contestacion { cuerpo: e, manijas: vec![canal.en_manija()] });
            }
            _ => return Err(Fallo::nuevo(Error::NoSoportado, format!("sistema no tiene la orden {}", operacion))),
        }
        Ok(e.into())
    }

    fn abierta(&mut self, s: &mut Servidor, conexion: u64, de: Option<u64>) {
        match de {
            // La primera no es de nadie: con ella empieza todo.
            None => self.arrancar(s),
            Some(de) => {
                if let Some(&(_, sesion, programa)) = self.conexiones.iter().find(|c| c.0 == de) {
                    self.conexiones.push((conexion, sesion, programa));
                }
            }
        }
    }

    fn cerrada(&mut self, _s: &mut Servidor, conexion: u64) {
        self.conexiones.retain(|c| c.0 != conexion);
    }

    fn paquete(&mut self, s: &mut Servidor, p: &Paquete) {
        match p.clave {
            CLAVE_TECLADO => self.teclas(s),
            CLAVE_APLICADOR => self.avisos_del_aplicador(s),
            CLAVE_PLATAFORMA => self.de_plataforma(s),
            CLAVE_GRAFICAS => self.atender_graficas(s),
            CLAVE_ENERGIA => {
                loop {
                    let Some(leido) = self.avisos_energia.as_ref().map(|a| a.leer()) else { return };
                    match leido {
                        Ok(x) if x.tipo == aviso::ACCION => {
                            if x.dato == accion::SUSPENDER {
                                self.bloquear_al_suspender();
                                self.soltar_huella_al_dormir();
                            }
                            self.vaciar();
                        }
                        Ok(x) if x.tipo == aviso::BLOQUEAR => {
                            if let Err(t) = self.bloquear() {
                                println!("sistema: no se bloqueó: {}", t);
                            }
                        }
                        // Lo que se escribiera en la consola al reanudar tapó el pedido.
                        Ok(x) if x.tipo == aviso::REANUDADO => {
                            // El lector tarda un poco en volver: se pide en un momento.
                            if let Some(b) = &mut self.bloqueo {
                                b.soltar_huella();
                                b.sin_huella = false;
                                b.huella_en = Some(Instante::ahora().mas(Duracion::desde_s(1)));
                            }
                            self.mostrar_bloqueo();
                        }
                        Ok(_) => {}
                        Err(Error::DebeEsperar) => return,
                        Err(_) => break,
                    }
                }
                let _ = s.puerto.cancelar_espera(CLAVE_ENERGIA);
                self.avisos_energia = None;
            }
            clave => {
                if let Some(t) = &mut self.terminal
                    && t.clave == clave
                {
                    if !t.mostrar(self.bloqueo.is_none()) {
                        let _ = s.puerto.cancelar_espera(clave);
                    }
                } else if self.clave_distribuciones == Some(clave) {
                    self.distribuciones_caido(s);
                } else if self.clave_capas == Some(clave) {
                    self.capas_caido(s);
                } else if self.servicios.iter().any(|x| x.0 == clave) {
                    self.servicio_caido(s, clave);
                } else if !self.revocar(s, clave) {
                    self.programa_terminado(s, clave);
                }
            }
        }
    }

    fn plazo(&self) -> nv::interfaz::Instante {
        if self.terminal.as_ref().is_some_and(Terminal::hay_pendiente) {
            return plazo_en(Duracion::desde_ms(20));
        }
        let mut propio = self.tras_instalar.as_ref().and_then(|x| x.1).map_or(PLAZO_INFINITO, Instante::plazo);
        if self.bloqueo.is_none() && !self.sesiones.is_empty() {
            propio = propio.min(self.proxima_inactividad.plazo());
        }
        let propio = self.huella_entrada.as_ref().map_or(propio, |h| propio.min(h.proxima.plazo()));
        let propio = self.bloqueo.as_ref().and_then(Bloqueo::plazo_huella).map_or(propio, |i| propio.min(i.plazo()));
        self.teclado.proximo_plazo().map_or(propio, |t| propio.min(t.plazo()))
    }

    fn vuelta(&mut self, s: &mut Servidor) {
        // Lo que se hace después de haber contestado a quien lo pidió.
        for p in core::mem::take(&mut self.pendientes) {
            match p {
                Pendiente::Salir(sesion) => {
                    print!("{}", LIMPIAR);
                    self.cerrar_sesion(s, sesion);
                    self.volver();
                }
                Pendiente::Energia(que) => self.apagar(s, que),
                Pendiente::FalloInstalar(texto) => {
                    self.cerrar_todo(s);
                    println!("\nsistema: no se terminó de instalar:\n  {}", texto);
                    self.levantar(s, Para::Arranque);
                    self.entrada(s);
                }
            }
        }
        if let Some(t) = &mut self.terminal {
            t.vaciar();
        }
        if !self.sesiones.is_empty() && self.proxima_inactividad.vencido() {
            self.revisar_inactividad();
        }
        if self.teclado.proximo_plazo().is_some_and(Instante::vencido) {
            let salida = self.teclado.vencer();
            self.de_teclado(s, salida);
        }
        if self.tras_instalar.as_ref().and_then(|x| x.1).is_some_and(Instante::vencido) {
            self.entrar_instalado(s);
        }
        if self.huella_entrada.as_ref().is_some_and(|h| h.proxima.vencido()) {
            // Si ya no se está pidiendo la contraseña, sobra.
            if matches!(self.modo, Modo::Clave(..)) {
                self.mirar_huella(s);
            } else {
                self.soltar_huella();
            }
        }
        self.mirar_huella_de_bloqueo(s);
    }
}
