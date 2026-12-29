//! El bucle del escritorio: atiende a los programas (contrato
//! `entorno::ventanas`), la entrada del USB y la configuración, y compone y
//! muestra lo que cambió. Nunca espera a un programa que no lee.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use biblioteca as nv;
use dibujo::Rect;
use entorno::codec::{Escritor, Lector};
use entorno::configuracion::Cambios;
use entorno::integracion::Mensaje;
use entorno::linux::{Aplicacion, Linux};
use entorno::llamar::{Fallo, MAX_RESPUESTA, Pendiente, R};
use entorno::servidor::{Atender, Contestacion, Servidor, canal_adjunto};
use entorno::sistema::energia;
use entorno::bloqueo::Aviso as AvisoDeSistema;
use entorno::terminal::{Tecla, tecla};
use entorno::ventanas::{NOMBRE_APLICACIONES, NOMBRE_ARCHIVO, Suceso, cambio, captura, cursor as puntero_de, estado, opcion, orden};
use entorno::{Sesion, sesion};
use nv::canal::ManijaRecibida;
use nv::interfaz::{Instante, Paquete, TipoObjeto, modo_espera, senales};
use nv::tiempo::{Duracion, FechaHora, plazo_en};
use nv::{Canal, Error, Memoria, Proceso};
use teclado::Teclado;
use teclado::Accion as AccionDeTecla;
use entrada::tipo_basico;
use usb::{EventoUsb, boton, estado_tecla, mascara, modificador, pagina, tipo_evento};

use crate::atajos::{Accion, Atajos};
use crate::compositor::{Compositor, Escena};
use crate::consola::Consola;
use crate::cursor::{self, Forma, LADO};
use crate::dano::{Danos, DanosDelPlano};
use crate::estilo::{Estilo, Parte};
use crate::gestor::{Boton, Contenido, Gestor, Item, Medidas, Zona, lado};
use crate::indicador_bluetooth::Indicador as IndicadorBluetooth;
use crate::paneles::{self, Avisos, Barra, Clic, DatosBarra, Entrada, GolpeMenu, Menu, Senal};
use crate::indicador_modem::IndicadorModem;
use crate::indicador_wifi::{Indicador, Novedad};
use crate::pantalla::Pantalla;
use crate::cerrojo::Cerrojo;
use crate::plano;

const CLAVE_USB: u64 = 1;
const CLAVE_CONFIGURACION: u64 = 2;
/// Respuestas que llegan sin que nadie las esté esperando.
const CLAVE_VIDEO: u64 = 3;
const CLAVE_ESTADO: u64 = 4;
const CLAVE_ANCLA: u64 = 5;
/// Lugar en el canal de una ventana con sucesos pendientes: solo despierta.
const CLAVE_SUCESOS: u64 = 6;
const CLAVE_LINUX: u64 = 7;
const CLAVE_WIFI: u64 = 8;
/// Lo que avisa el servicio de video.
const CLAVE_PANTALLAS: u64 = 9;
const CLAVE_MODEM: u64 = 10;
/// El socio de Bluetooth.
const CLAVE_BLUETOOTH: u64 = 11;
/// Lo que dice `sistema` del bloqueo.
const CLAVE_BLOQUEO: u64 = 12;
/// Lo que llega de la máquina anfitriona.
const CLAVE_INTEGRACION: u64 = 13;
const CLAVE_CONSOLA: u64 = 0x1_0000;
/// Lugar en una terminal con algo pendiente: solo despierta.
const CLAVE_ESCRIBIR: u64 = 0x80_0000;
const CLAVE_PROCESO: u64 = 0x100_0000;
/// Ventanas a la vez como mucho.
const MAXIMO_VENTANAS: usize = 64;
/// Lado máximo de lo que presenta un programa, y sus píxeles.
const LADO_MAXIMO: u32 = 4096;
const PIXELES_MAXIMOS: u64 = 4096 * 2304;
/// Cada cuánto se miran los monitores y el estado.
const CADA_VISTAZO: Duracion = Duracion::desde_ms(500);
const CADA_ESTADO_NS: u64 = 2_000_000_000;
/// Lo que hay que mover el ratón para que un clic sea un arrastre.
const UMBRAL: i32 = 4;

/// Lo que `linux` tarda en contestar es lo que tarda el medio; si muere, se sabe
/// porque su canal se cierra.
const ESPERA_LINUX: Duracion = Duracion::desde_s(3600);
const SIN_APLICACIONES: &str = "No se pudieron ver las aplicaciones de Linux";

fn entrada_de_linux(a: Aplicacion) -> Entrada {
    Entrada {
        texto: a.nombre.clone(),
        distribucion: Some(a.distribucion.clone()),
        accion: Accion::Linux { nombre: a.nombre, distribucion: a.distribucion, argumentos: a.argumentos, en_terminal: a.en_terminal },
    }
}

fn ahora() -> u64 {
    nv::tiempo::Instante::ahora().como_ns().max(0) as u64
}

/// Deja que el puerto despierte cuando llegue algo por `canal`, una sola vez.
/// Si no se puede, se recoge en la siguiente vuelta.
fn despertar_con(s: &Servidor, canal: &Canal, clave: u64) {
    let _ = s.puerto.observar(canal, clave, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::UNA_VEZ);
}

/// La ventana de un programa: por dónde se le avisa y la memoria que comparte.
struct Enlace {
    ventana: u32,
    programa: u32,
    /// Por la que se creó: si se cierra (aun sin avisar), la ventana se va.
    conexion: u64,
    sucesos: nv::canal::Buzon,
    memoria: Option<Memoria>,
    avisado: (i32, i32),
    /// Se le pidió cerrarse en ese instante y no ha dicho nada desde entonces.
    cierre: Option<u64>,
    /// `opcion::*` con que se creó.
    opciones: u32,
    /// El último `Suceso::Estado` que se le mandó.
    estado: u32,
}

/// Una ventana hija: menús y listas que un programa pone junto a la suya.
struct Hija {
    id: u32,
    madre: u32,
    /// Desde la esquina del contenido de la madre.
    x: i32,
    y: i32,
    agarre: bool,
    contenido: Contenido,
}

/// El puntero que un programa puso sobre su ventana.
struct Puntero {
    ventana: u32,
    forma: Forma,
    imagen: Vec<u32>,
    punta: (u32, u32),
}

struct Programa {
    id: u32,
    nombre: String,
    proceso: Proceso,
    /// Cuándo se lanzó.
    desde: u64,
}

/// Lo que el ratón está haciendo con un botón apretado.
#[derive(Clone, Copy, PartialEq)]
enum Gesto {
    Nada,
    Mover { id: u32, dx: i32, dy: i32, desde: (i32, i32), empezado: bool },
    Estirar { id: u32, lados: u8, x: i32, y: i32 },
    /// Apretado dentro del contenido: sus sucesos van a esa ventana.
    Dentro(u32),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CualMenu {
    Lanzador,
    Salida,
    /// Salir con otras ventanas abiertas: cuántas.
    Confirmar(usize),
}

struct Escritorio {
    sesion: Sesion,
    /// El servicio que da los avisos: `entrada` o, sin él, `usb`.
    usb: usb::Cliente,
    /// `usb`, por si los de `entrada` se cortan.
    reserva: Option<usb::Cliente>,
    entrada: usb::Suscripcion,
    teclado: Teclado,
    pantalla: Pantalla,
    compositor: Compositor,
    estilo: Estilo,
    atajos: Atajos,
    gestor: Gestor,
    conexiones: Vec<(u64, u32)>,
    programas: Vec<Programa>,
    enlaces: Vec<Enlace>,
    /// De atrás hacia delante.
    hijas: Vec<Hija>,
    punteros: Vec<Puntero>,
    /// Ventanas que pidieron capturar el ratón, con sus `captura::*`.
    capturas: Vec<(u32, u32)>,
    /// La que lo tiene ahora (con el foco y sin menú).
    captada: Option<u32>,
    consolas: Vec<(u32, Consola)>,
    /// Esperas del puerto de lo ya soltado, por cancelar.
    por_cancelar: Vec<u64>,
    siguiente_programa: u32,
    /// Cuándo creó un programa la última ventana. Las de Linux llegan todas por la
    /// conexión de uno solo: no se sabe de cuál es cada una.
    ultima_ventana: u64,
    cambios: Option<Cambios>,
    danos: DanosDelPlano,
    /// El puerto despierta con lo que avisa el servicio de video.
    oye_pantallas: bool,
    /// Hay que mirar las demás pantallas cuando la principal tenga su modo.
    por_revisar: bool,
    items: Vec<Item>,
    barra: Barra,
    /// Con qué se armó la barra, para no rehacerla en cada cuadro.
    barra_de: Option<(usize, u32, String, Option<(u32, u32)>, Option<(u8, u8)>, Rect, bool, Option<Senal>, Option<String>, Option<String>)>,
    wifi: Indicador,
    modem: IndicadorModem,
    menu: Option<(CualMenu, Menu)>,
    bluetooth: IndicadorBluetooth,
    avisos: Avisos,
    puntero: (i32, i32),
    resto: (i32, i32),
    puntero_dibujado: Rect,
    forma: Forma,
    cursor: (Vec<u32>, (u32, u32)),
    botones: u32,
    superior: bool,
    tragadas: Vec<u16>,
    /// Lo compuesto que se le dijo por última vez a la ventana con el foco.
    preedicion: String,
    /// La pantalla bloqueada, si `sistema` dice que lo está.
    cerrojo: Option<Cerrojo>,
    /// Cuándo se abrió: las teclas de antes eran de la contraseña.
    abierta_ns: u64,
    de_sistema: Option<Canal>,
    gesto: Gesto,
    /// Ventana bajo el puntero a la que se le está contando.
    sobre: Option<u32>,
    foco_avisado: Option<u32>,
    portapapeles: String,
    /// El canal con `integracion`; solo dentro de una máquina virtual.
    integracion: Option<Canal>,
    uso: Option<(u32, u32)>,
    proximo_estado: u64,
    levantado: bool,
    proximo_ancla: u64,
    /// `ancla.aviso` de la configuración leída (`None`: se pregunta cada vez).
    avisar_ancla: Option<bool>,
    /// Lo pedido a `sistema` y a `ancla`, por contestar.
    estado_pedido: Option<Pendiente>,
    ancla_pedida: Option<Pendiente>,
    /// Las aplicaciones de Linux pedidas para el menú, y si el puerto ya despierta con
    /// ellas.
    aplicaciones_pedidas: Option<(Pendiente, bool)>,
    /// El cuadro enviado a mostrar: cuándo se empezó y cuánto costó componerlo.
    midiendo: Option<(i64, u64)>,
    animando: bool,
    fallos_al_mostrar: u32,
    /// Si hay que terminar, por qué (`None`: se pidió salir).
    fin: Option<Option<String>>,
}

impl Escritorio {
    fn aviso(&mut self, titulo: &str, cuerpo: &str) {
        nv::eprintln!("escritorio: {}: {}", titulo, cuerpo);
        self.avisos.poner(titulo, cuerpo, ahora());
        self.danos.todo();
    }

    // --- Configuración ---------------------------------------------------------------

    /// Lee la configuración; si no se puede, valores de fábrica y se dice.
    fn leer_configuracion(sesion: &Sesion) -> (Estilo, Atajos, Vec<String>, Option<bool>) {
        match sesion.configuracion.todo() {
            Ok(pares) => {
                let estilo = Estilo::de(|clave| pares.iter().find(|p| p.0 == clave).map(|p| p.1.as_str()));
                let mut hay = pares.iter().filter_map(|p| p.0.strip_prefix("atajos.").map(|k| (k, p.1.as_str()))).peekable();
                let (atajos, problemas) =
                    if hay.peek().is_none() { (Atajos::fabrica(), Vec::new()) } else { Atajos::de(hay) };
                let mut atajos = atajos;
                atajos.1 = estilo.distribucion == "ingles";
                let avisar = pares.iter().find(|p| p.0 == "ancla.aviso").map(|p| p.1 == "si");
                (estilo, atajos, problemas, avisar)
            }
            Err(f) => {
                let problema = format!("la configuración no está disponible; valores de fábrica: {}", f);
                (Estilo::fabrica(), Atajos::fabrica(), alloc::vec![problema], None)
            }
        }
    }

    fn aplicar_configuracion(&mut self) {
        let (estilo, atajos, problemas, avisar) = Self::leer_configuracion(&self.sesion);
        self.avisar_ancla = avisar;
        for p in problemas {
            self.aviso("Configuración", &p);
        }
        self.atajos = atajos;
        if estilo == self.estilo {
            return;
        }
        let antes = core::mem::replace(&mut self.estilo, estilo);
        if antes.teclado != self.estilo.teclado {
            self.teclado.configurar(self.estilo.teclado.clone());
        }
        if antes.modo != self.estilo.modo || antes.pantallas != self.estilo.pantallas {
            match self.pantalla.cambiar_modo(&self.estilo) {
                Ok(true) => self.reajustar(),
                Ok(false) => {}
                Err(e) => self.aviso("Pantalla", &e),
            }
            self.revisar_otras(true);
        }
        self.compositor.vestir(&self.estilo);
        for e in &mut self.pantalla.extras {
            e.compositor.vestir(&self.estilo);
        }
        let (ancho, alto) = self.pantalla.tamano();
        self.gestor.medir(Medidas::de(&self.estilo, ancho, alto), ahora());
        self.poner_forma(self.forma, true);
        self.matizar();
        self.menu = None;
        self.barra_de = None;
        let ventanas: Vec<u32> = self.enlaces.iter().map(|e| e.ventana).collect();
        for v in ventanas {
            self.enviar(v, Suceso::Tema);
        }
        self.repintar_consolas();
        self.danos.todo();
    }

    /// La pantalla mide otra cosa: se rehace lo que depende de eso.
    fn reajustar(&mut self) {
        let (ancho, alto) = self.pantalla.tamano();
        match Compositor::nuevo(ancho, alto, &self.estilo) {
            Some(c) => self.compositor = c,
            None => {
                self.fin = Some(Some(format!("no hay memoria para componer {}×{}", ancho, alto)));
                return;
            }
        }
        self.danos.principal = Danos::nuevos(ancho, alto);
        self.danos.todo();
        self.gestor.medir(Medidas::de(&self.estilo, ancho, alto), ahora());
        self.ajustar_puntero();
        self.menu = None;
        self.barra_de = None;
        self.gesto = Gesto::Nada;
    }

    /// Las demás pantallas: cuáles hay y dónde está cada una. Va después de todo cambio
    /// de la principal.
    fn revisar_otras(&mut self, de_nuevo: bool) {
        // Hasta el primer cuadro no se sabe qué monitor queda para la principal.
        self.por_revisar = !self.pantalla.fijado();
        if self.por_revisar {
            return;
        }
        let lugares = self.pantalla.revisar_otras(&self.estilo, de_nuevo);
        let rects: Vec<Rect> = lugares.iter().map(|l| l.1).collect();
        if rects.is_empty() && self.danos.otras.is_empty() {
            return;
        }
        self.gestor.poner_otras(&lugares, ahora());
        self.danos.poner_otras(&rects);
        self.pantalla.extras.iter_mut().for_each(|e| e.repintar());
        // Lo que se dibujaba en una que se fue no puede quedar fuera de la vista.
        self.puntero_dibujado = Rect::default();
        self.gesto = Gesto::Nada;
        self.menu = None;
        self.barra_de = None;
        self.ajustar_puntero();
        self.danos.todo();
    }

    fn ajustar_puntero(&mut self) {
        self.puntero = plano::llevar(&self.lugares(), self.puntero.0, self.puntero.1);
    }

    /// Dónde está cada pantalla, la principal primero.
    fn lugares(&self) -> Vec<Rect> {
        (0..self.gestor.vistas()).map(|i| self.gestor.pantalla_de(i)).collect()
    }

    /// Pone el brillo y la gama en todas.
    fn matizar(&mut self) {
        let (brillo, gama) = (self.estilo.brillo, self.estilo.gama);
        if self.pantalla.gama(brillo, gama) {
            self.danos.principal.todo();
        }
        for (e, (_, danos)) in self.pantalla.extras.iter_mut().zip(&mut self.danos.otras) {
            if e.matizar(brillo, gama) {
                danos.todo();
            }
        }
    }

    // --- Programas -------------------------------------------------------------------

    fn abrir(&mut self, s: &mut Servidor, nombre: &str) {
        if let Err(f) = self.lanzar(s, nombre) {
            self.aviso(&format!("No se pudo abrir «{}»", nombre), &f.to_string());
        }
    }

    fn lanzar(&mut self, s: &mut Servidor, nombre: &str) -> R<()> {
        let de_ventana = matches!(nombre, "terminal" | "archivos" | "editor" | "monitor" | "pantallas" | "distribuciones" | "wifi" | "camara" | "modem" | "impresoras" | "bluetooth" | "huellas" | "raid");
        let con_punto = format!("{}.elf", nombre);
        let (archivo, argumentos): (&str, &[&str]) = if de_ventana {
            (NOMBRE_APLICACIONES, &[nombre])
        } else if nombre.ends_with(".elf") {
            (nombre, &[])
        } else {
            (&con_punto, &[])
        };
        self.lanzar_programa(s, nombre, archivo, argumentos, !de_ventana)
    }

    /// `nombre` es el de su ventana de terminal y el de sus avisos.
    fn lanzar_programa(&mut self, s: &mut Servidor, nombre: &str, archivo: &str, argumentos: &[&str], con_terminal: bool) -> R<()> {
        nv::medir::anotar(nv::medir::nota::LANZAR, 0, nombre.as_bytes());
        let desde = ahora();
        let (nuestro, suyo) = Canal::crear()?;
        let terminal = if con_terminal { Some(Canal::crear()?) } else { None };
        let mut canales = alloc::vec![(sesion::ESCRITORIO, &suyo)];
        if let Some((_, suya)) = &terminal {
            canales.push((sesion::TERMINAL, suya));
        }
        let proceso = self.sesion.sistema.lanzar(archivo, argumentos, &canales)?;
        let id = self.siguiente_programa;
        self.siguiente_programa += 1;
        let conexion = s.agregar(nuestro)?;
        self.conexiones.push((conexion, id));
        // Sin esto solo se pierde el aviso de con qué código terminó.
        let _ = s.puerto.observar(&proceso, CLAVE_PROCESO + u64::from(id), senales::TERMINADO, modo_espera::UNA_VEZ);
        if let Some((nuestra, _)) = terminal {
            let aparte = archivo == NOMBRE_APLICACIONES && argumentos.first() == Some(&"linux");
            let consola = Consola::nueva(nuestra, String::from(nombre), aparte);
            s.observar(&consola.canal, CLAVE_CONSOLA + u64::from(id), senales::LEGIBLE | senales::PAR_CERRADO)?;
            self.consolas.push((id, consola));
        }
        self.programas.push(Programa { id, nombre: String::from(nombre), proceso, desde });
        Ok(())
    }

    /// Las de terminal van en la ventana de terminal; las demás abren sus
    /// ventanas, y lo que escriban va a una terminal aparte (`Consola::aparte`).
    fn abrir_de_linux(&mut self, s: &mut Servidor, nombre: &str, distribucion: &str, orden: &[String], en_terminal: bool) {
        let mut argumentos = alloc::vec![if en_terminal { "terminal" } else { "linux" }, distribucion];
        argumentos.extend(orden.iter().map(String::as_str));
        if let Err(f) = self.lanzar_programa(s, nombre, NOMBRE_APLICACIONES, &argumentos, !en_terminal) {
            self.aviso(&format!("No se pudo abrir «{}»", nombre), &f.to_string());
        }
    }

    /// Pide las aplicaciones de las distribuciones instaladas: el menú no las espera,
    /// porque leerlas puede tardar lo que tarde el medio (E-307).
    fn pedir_aplicaciones(&mut self) -> R<()> {
        if self.aplicaciones_pedidas.is_some() {
            return Ok(());
        }
        let pedidas = match self.sesion.linux.as_ref().map(|l| l.pedir_aplicaciones()) {
            Some(Err(f)) if f.error == Error::ParCerrado => None,
            r => r,
        };
        let p = match pedidas {
            Some(r) => r?,
            // La primera vez o si murió: `sistema` da la que la reemplaza.
            None => {
                let mut nueva = Linux::nuevo(self.sesion.sistema.canal(sesion::LINUX)?);
                nueva.0.espera = ESPERA_LINUX;
                self.sesion.linux.insert(nueva).pedir_aplicaciones()?
            }
        };
        self.aplicaciones_pedidas = Some((p, false));
        Ok(())
    }

    /// Si ya llegaron, las agrega al menú que las pidió, si sigue abierto.
    fn recibir_aplicaciones(&mut self, s: &mut Servidor) {
        let Some((p, observadas)) = self.aplicaciones_pedidas else { return };
        let Some(l) = &self.sesion.linux else {
            self.aplicaciones_pedidas = None;
            return;
        };
        let Some(llegaron) = l.mirar_aplicaciones(&p) else {
            if !observadas {
                despertar_con(s, l.0.canal(), CLAVE_LINUX);
                self.aplicaciones_pedidas = Some((p, true));
            }
            return;
        };
        self.aplicaciones_pedidas = None;
        let _ = s.puerto.cancelar_espera(CLAVE_LINUX);
        let abierto = matches!(self.menu, Some((CualMenu::Lanzador, _)));
        match llegaron {
            Ok(aplicaciones) => {
                let nuevas: Vec<Entrada> = aplicaciones.into_iter().map(entrada_de_linux).collect();
                let pantalla = self.pantalla_del_menu();
                if let Some((CualMenu::Lanzador, m)) = &mut self.menu
                    && !nuevas.is_empty()
                {
                    m.agregar(&self.estilo, pantalla, nuevas);
                    self.danos.todo();
                }
            }
            // Murió antes de contestar: se le piden a la que la reemplaza.
            Err(f) if f.error == Error::ParCerrado && abierto => {
                self.sesion.linux = None;
                if let Err(f) = self.pedir_aplicaciones() {
                    self.aviso(SIN_APLICACIONES, &f.to_string());
                }
            }
            Err(f) if abierto => self.aviso(SIN_APLICACIONES, &f.to_string()),
            Err(_) => {}
        }
    }

    fn termino(&mut self, id: u32) {
        let Some(i) = self.programas.iter().position(|p| p.id == id) else { return };
        let p = self.programas.remove(i);
        let codigo = p.proceso.codigo_salida();
        if let Some(i) = self.consolas.iter().position(|c| c.0 == id && c.1.ventana.is_none()) {
            let consola = &mut self.consolas[i].1;
            if codigo != Ok(0) && self.ultima_ventana < p.desde {
                // Falló al abrir: lo que dijo, o lo que llegue a decir, se muestra.
                (consola.aparte, consola.por_mostrar) = (false, true);
            } else if consola.cerrada {
                self.consolas.remove(i);
            }
        }
        match codigo {
            Ok(0) => {}
            Ok(codigo) => self.aviso(&p.nombre, &format!("terminó con el código {}", codigo)),
            Err(e) => self.aviso(&p.nombre, &format!("terminó y no se sabe cómo: {}", e.nombre())),
        }
    }

    fn atender_consolas(&mut self, s: &mut Servidor) {
        for i in (0..self.consolas.len()).rev() {
            let (programa, consola) = &mut self.consolas[i];
            let programa = *programa;
            let (cambio, cerrada) = consola.leer();
            if let (Some(id), Some(titulo)) = (consola.ventana, consola.rejilla.titulo_nuevo())
                && let Some(v) = self.gestor.ventana_mut(id)
            {
                v.titulo = String::from(titulo);
                self.danos.todo();
            }
            let mostrar = consola.escrita
                && (consola.por_mostrar || cambio && (!consola.aparte || self.estilo.mostrar_terminal));
            let nueva = mostrar && consola.ventana.is_none() && self.gestor.cuantas() < MAXIMO_VENTANAS;
            if nueva {
                let e = self.estilo.escala;
                let id = self.gestor.crear(&consola.nombre, (80 * 8 * e, 25 * 16 * e), false, ahora());
                consola.ventana = Some(id);
                consola.por_mostrar = false;
                self.danos.todo();
            }
            if cerrada {
                let _ = s.puerto.cancelar_espera(CLAVE_CONSOLA + u64::from(programa));
                let _ = s.puerto.cancelar_espera(CLAVE_ESCRIBIR + u64::from(programa));
                // La del intérprete se cierra con él, como toda terminal.
                if consola.nombre == "interprete"
                    && let Some(id) = consola.ventana
                {
                    self.quitar_ventana(id, false);
                    continue;
                }
                if consola.escrita {
                    consola.rejilla.escribir("\n[el programa terminó]\n");
                }
            }
            if (cambio || cerrada || nueva) && consola.ventana.is_some() {
                self.pintar_consola(i);
            }
            // La que se quedó sin programa y sin ventana ya no hace nada; si falta
            // saber cómo terminó el suyo, lo decide `termino`.
            let c = &self.consolas[i].1;
            if c.cerrada && c.ventana.is_none() && !(c.por_mostrar && c.escrita) && !self.programas.iter().any(|p| p.id == programa) {
                self.consolas.remove(i);
            }
        }
    }

    /// Manda lo que no cupo en las terminales y pide despertar cuando haya lugar.
    fn vaciar_consolas(&mut self, s: &mut Servidor) {
        for (programa, consola) in &mut self.consolas {
            if consola.vaciar() {
                let clave = CLAVE_ESCRIBIR + u64::from(*programa);
                // Una sola espera por terminal.
                let _ = s.puerto.cancelar_espera(clave);
                let senales = senales::ESCRIBIBLE | senales::PAR_CERRADO;
                let _ = s.puerto.observar(&consola.canal, clave, senales, modo_espera::UNA_VEZ);
            }
        }
    }

    fn pintar_consola(&mut self, i: usize) {
        let consola = &mut self.consolas[i].1;
        let Some(id) = consola.ventana else { return };
        let Some((ancho, alto)) = self.gestor.tamano_cliente(id) else { return };
        let (e, texto, fondo) = (self.estilo.escala, self.estilo.texto(), self.estilo.fondo());
        consola.medir(ancho, alto, e);
        let Some(v) = self.gestor.ventana_mut(id) else { return };
        consola.pintar(&mut v.contenido, ancho, alto, e, texto, fondo);
        self.ensuciar_ventana(id);
    }

    fn repintar_consolas(&mut self) {
        for i in 0..self.consolas.len() {
            self.pintar_consola(i);
        }
    }

    fn ensuciar_ventana(&mut self, id: u32) {
        if self.animando {
            return self.danos.todo();
        }
        if self.gestor.a_la_vista(id)
            && let Some(v) = self.gestor.ventana(id)
        {
            self.danos.agregar(v.visto);
        }
    }

    fn consola_de(&self, ventana: u32) -> Option<usize> {
        self.consolas.iter().position(|c| c.1.ventana == Some(ventana))
    }

    // --- Sucesos hacia las ventanas ----------------------------------------------------

    /// Manda un suceso sin esperar; con el canal lleno queda guardado. `false`
    /// si no salió ya (canal lleno o cerrado).
    fn enviar(&mut self, ventana: u32, s: Suceso) -> bool {
        if let Some(i) = self.consola_de(ventana) {
            let consola = &mut self.consolas[i].1;
            match s {
                Suceso::Tecla(t) => consola.tecla(t),
                Suceso::Rueda { x, y, pasos } => {
                    consola.rueda(x, y, pasos);
                    self.pintar_consola(i);
                }
                Suceso::Raton { x, y, botones, cambiados } => consola.raton(x, y, botones, cambiados),
                Suceso::Foco(tiene) => consola.foco(tiene),
                _ => {}
            }
            return true;
        }
        let Some(e) = self.enlaces.iter_mut().find(|e| e.ventana == ventana) else { return false };
        e.sucesos.enviar(&s.bytes()).is_ok() && !e.sucesos.pendiente()
    }

    /// Cuenta a cada ventana su tamaño y el foco cuando cambian.
    fn contar_cambios(&mut self) {
        for i in 0..self.enlaces.len() {
            let ventana = self.enlaces[i].ventana;
            let Some(medida) = self.gestor.tamano_cliente(ventana) else { continue };
            if medida != self.enlaces[i].avisado {
                let suceso = Suceso::Tamano { ancho: medida.0 as u32, alto: medida.1 as u32 };
                // Con algo pendiente se cuenta después, ya con la medida de entonces.
                if !self.enlaces[i].sucesos.pendiente() && self.enlaces[i].sucesos.enviar(&suceso.bytes()) != Err(Error::DebeEsperar) {
                    self.enlaces[i].avisado = medida;
                }
            }
        }
        for i in 0..self.consolas.len() {
            let consola = &self.consolas[i].1;
            let Some(medida) = consola.ventana.and_then(|v| self.gestor.tamano_cliente(v)) else { continue };
            let e = self.estilo.escala;
            let rejilla = ((medida.0 / (8 * e)).max(1) as u32, (medida.1 / (16 * e)).max(1) as u32);
            if rejilla != consola.rejilla.tamano() {
                self.pintar_consola(i);
            }
        }
        for i in 0..self.enlaces.len() {
            let Some(v) = self.gestor.ventana(self.enlaces[i].ventana) else { continue };
            let bits = u32::from(v.completa) * estado::COMPLETA
                | u32::from(v.minimizada) * estado::MINIMIZADA
                | u32::from(!v.flotante && !v.completa) * estado::TESELADA;
            if bits != self.enlaces[i].estado
                && !self.enlaces[i].sucesos.pendiente()
                && self.enlaces[i].sucesos.enviar(&Suceso::Estado(bits).bytes()) != Err(Error::DebeEsperar)
            {
                self.enlaces[i].estado = bits;
            }
        }
        self.contar_captura();
        let foco = self.gestor.foco();
        if foco != self.foco_avisado {
            if let Some(v) = self.foco_avisado {
                self.enviar(v, Suceso::Foco(false));
            }
            if let Some(v) = foco {
                self.enviar(v, Suceso::Foco(true));
            }
            self.foco_avisado = foco;
            self.danos.todo();
        }
    }

    /// Quita una ventana y sus hijas; con `terminar`, su programa si no le
    /// queda otra.
    fn quitar_ventana(&mut self, id: u32, terminar: bool) {
        // Las hijas se crean después que su madre: no hay ciclos.
        while let Some(h) = self.hijas.iter().find(|h| h.madre == id).map(|h| h.id) {
            self.quitar_ventana(h, false);
        }
        self.punteros.retain(|p| p.ventana != id);
        self.capturas.retain(|c| c.0 != id);
        if self.captada == Some(id) {
            self.captada = None;
        }
        let es_hija = self.hijas.iter().any(|h| h.id == id);
        self.hijas.retain(|h| h.id != id);
        if !es_hija {
            self.gestor.quitar(id, ahora());
        }
        let programa = if let Some(i) = self.consola_de(id) {
            // Al soltar el canal el programa ve su terminal cerrada.
            let programa = self.consolas.remove(i).0;
            self.por_cancelar.push(CLAVE_CONSOLA + u64::from(programa));
            self.por_cancelar.push(CLAVE_ESCRIBIR + u64::from(programa));
            Some(programa)
        } else {
            let i = self.enlaces.iter().position(|e| e.ventana == id);
            let e = i.map(|i| self.enlaces.remove(i));
            e.filter(|e| e.opciones & opcion::SIN_TERMINAR == 0 && !es_hija).map(|e| e.programa)
        };
        if let Some(programa) = programa
            && terminar
            && !self.enlaces.iter().any(|e| e.programa == programa)
            && let Some(i) = self.programas.iter().position(|p| p.id == programa)
        {
            // Lo cierra la persona: no se avisa del código con que termine.
            let p = self.programas.remove(i);
            match p.proceso.terminar(-1) {
                Ok(()) | Err(Error::EstadoIncorrecto) => {}
                Err(e) => self.aviso(&p.nombre, &format!("no se pudo terminar: {}", e.nombre())),
            }
        }
        if self.sobre == Some(id) {
            self.sobre = None;
        }
        // Cerrar un menú no suelta lo que se estaba haciendo en otra ventana.
        if matches!(self.gesto, Gesto::Dentro(v) | Gesto::Mover { id: v, .. } | Gesto::Estirar { id: v, .. } if v == id) {
            self.gesto = Gesto::Nada;
        }
        self.danos.todo();
    }

    // --- Ventanas hijas, punteros y captura ------------------------------------------

    /// Dónde se ve una hija; `None` si su madre no está a la vista.
    fn rect_hija(&self, id: u32) -> Option<Rect> {
        let h = self.hijas.iter().find(|h| h.id == id)?;
        let base = if self.hijas.iter().any(|m| m.id == h.madre) {
            self.rect_hija(h.madre)?
        } else {
            let v = self.gestor.ventana(h.madre).filter(|_| self.gestor.a_la_vista(h.madre))?;
            self.gestor.cliente(v, v.visto)
        };
        Some(Rect::nuevo(base.x.saturating_add(h.x), base.y.saturating_add(h.y), h.contenido.ancho, h.contenido.alto))
    }

    /// La ventana del mosaico de la que cuelga una hija.
    fn raiz_de(&self, mut id: u32) -> u32 {
        while let Some(h) = self.hijas.iter().find(|h| h.id == id) {
            id = h.madre;
        }
        id
    }

    fn golpe_hija(&self, x: i32, y: i32) -> Option<u32> {
        self.hijas.iter().rev().map(|h| h.id).find(|id| self.rect_hija(*id).is_some_and(|r| r.contiene(x, y)))
    }

    fn ensuciar_hija(&mut self, id: u32) {
        if let Some(r) = self.rect_hija(id) {
            self.danos.agregar(r);
        }
    }

    /// El puntero que toca sobre el contenido de `id`.
    fn puntero_sobre(&mut self, id: u32) {
        match self.punteros.iter().find(|p| p.ventana == id) {
            Some(p) if p.forma == Forma::Propia => {
                if self.forma != Forma::Propia || self.cursor.0 != p.imagen || self.cursor.1 != p.punta {
                    self.cursor = (p.imagen.clone(), p.punta);
                    self.forma = Forma::Propia;
                    self.pantalla.forma(&self.cursor.0, self.cursor.1);
                    self.danos.agregar(self.puntero_dibujado);
                }
            }
            Some(p) => {
                let forma = p.forma;
                self.poner_forma(forma, false);
            }
            None => self.poner_forma(Forma::Flecha, false),
        }
    }

    /// Activa o suelta la captura según quién tiene el foco.
    fn contar_captura(&mut self) {
        let debe = self
            .gestor
            .foco()
            .filter(|f| self.menu.is_none() && self.capturas.iter().any(|c| c.0 == *f && c.1 != captura::NINGUNA));
        if debe == self.captada {
            return;
        }
        if let Some(v) = self.captada {
            self.enviar(v, Suceso::Captura(false));
            self.poner_forma(Forma::Flecha, false);
        }
        self.captada = debe;
        if let Some(v) = debe {
            self.enviar(v, Suceso::Captura(true));
            if self.modo_de_captura(v) & 3 == captura::FIJAR {
                self.poner_forma(Forma::Oculto, false);
            }
        }
    }

    fn modo_de_captura(&self, ventana: u32) -> u32 {
        self.capturas.iter().find(|c| c.0 == ventana).map_or(captura::NINGUNA, |c| c.1)
    }

    fn pedir_cerrar(&mut self, id: u32) {
        if self.consola_de(id).is_some() {
            return self.quitar_ventana(id, true);
        }
        let momento = ahora();
        let Some(e) = self.enlaces.iter_mut().find(|e| e.ventana == id) else { return };
        // Pedido otra vez sin que haya dicho nada en dos segundos: no responde.
        let sordo = e.cierre.is_some_and(|c| momento.saturating_sub(c) > 2_000_000_000);
        e.cierre = e.cierre.or(Some(momento));
        if sordo || !self.enviar(id, Suceso::Cerrar) {
            self.quitar_ventana(id, true);
        }
    }

    // --- Menús y acciones ------------------------------------------------------------

    fn cerrar_menu(&mut self) {
        if self.menu.take().is_some() {
            // La sombra pasa del marco: es más simple repintar todo.
            self.danos.todo();
        }
    }

    /// La pantalla donde está el menú; sin él, donde se abriría: la del foco.
    fn pantalla_del_menu(&self) -> Rect {
        let suya = self.menu.as_ref().and_then(|(_, m)| self.gestor.vista_en(m.rect.x + m.rect.ancho / 2, m.rect.y + m.rect.alto / 2));
        self.gestor.pantalla_de(suya.unwrap_or(self.gestor.vista_activa()))
    }

    fn abrir_menu(&mut self, cual: CualMenu) {
        let entrada = |texto: &str, accion| Entrada { texto: String::from(texto), accion, distribucion: None };
        let (titulo, entradas, filtrable) = match cual {
            CualMenu::Lanzador => {
                let mut lista: Vec<Entrada> = [("Terminal", "terminal"), ("Archivos", "archivos"), ("Editor", "editor"), ("Monitor del sistema", "monitor"), ("Redes Wi-Fi", "wifi"), ("Datos móviles", "modem"), ("Cámara y TV", "camara"), ("Pantallas", "pantallas"), ("Impresoras y escáneres", "impresoras"), ("Bluetooth", "bluetooth"), ("Huellas", "huellas"), ("Discos en RAID", "raid")]
                    .iter()
                    .map(|(t, n)| entrada(t, Accion::Abrir(String::from(*n))))
                    .collect();
                match self.sesion.sistema.programas() {
                    Ok(programas) => {
                        for p in programas {
                            let nombre = p.strip_suffix(".elf").unwrap_or(&p);
                            if p != NOMBRE_ARCHIVO && p != NOMBRE_APLICACIONES && !lista.iter().any(|e| e.accion == Accion::Abrir(String::from(nombre))) {
                                lista.push(entrada(nombre, Accion::Abrir(String::from(nombre))));
                            }
                        }
                    }
                    Err(f) => self.aviso("No se pudo pedir la lista de programas", &f.to_string()),
                }
                let personalidad = self.sesion.configuracion.leer(entorno::linux::CLAVE_PERSONALIDAD);
                let con_linux = personalidad.map_or(true, |p| p == entorno::linux::PERSONALIDAD);
                if con_linux {
                    if let Err(f) = self.pedir_aplicaciones() {
                        self.aviso(SIN_APLICACIONES, &f.to_string());
                    }
                    lista.push(entrada("Distribuciones de Linux…", Accion::Abrir(String::from("distribuciones"))));
                }
                for (id, titulo) in self.gestor.minimizadas() {
                    lista.push(entrada(&format!("Restaurar: {}", titulo), Accion::Restaurar(id)));
                }
                lista.push(entrada("Salir, apagar, reiniciar…", Accion::Menu));
                ("Programas", lista, true)
            }
            CualMenu::Salida => {
                let lista = alloc::vec![
                    entrada("Salir del escritorio", Accion::SalirDelEscritorio),
                    entrada("Bloquear", Accion::Bloquear),
                    entrada("Suspender", Accion::Suspender),
                    entrada("Reiniciar", Accion::Reiniciar),
                    entrada("Apagar", Accion::Apagar),
                    entrada("Cancelar", Accion::Nada),
                ];
                ("Salir", lista, false)
            }
            CualMenu::Confirmar(otras) => {
                let cuantas = if otras == 1 { String::from("otra ventana") } else { format!("otras {} ventanas", otras) };
                let lista = alloc::vec![
                    entrada("Cancelar", Accion::Nada),
                    entrada(&format!("Salir y cerrar {}", cuantas), Accion::SalirDelEscritorio),
                ];
                ("¿Salir del escritorio?", lista, false)
            }
        };
        let menu = Menu::nuevo(&self.estilo, self.pantalla_del_menu(), titulo, entradas, filtrable);
        self.menu = Some((cual, menu));
        self.gesto = Gesto::Nada;
        self.danos.todo();
    }

    fn alternar_menu(&mut self, cual: CualMenu) {
        let era = self.menu.as_ref().map(|m| m.0);
        self.cerrar_menu();
        if era != Some(cual) {
            self.abrir_menu(cual);
        }
    }

    fn elegir(&mut self, s: &mut Servidor, i: usize) {
        let Some(accion) = self.menu.as_ref().and_then(|m| m.1.accion(i)) else { return };
        self.cerrar_menu();
        match accion {
            // Desde el lanzador, «Salir…» abre el otro menú.
            Accion::Menu => self.abrir_menu(CualMenu::Salida),
            otra => self.ejecutar(s, otra),
        }
    }

    fn ejecutar(&mut self, s: &mut Servidor, accion: Accion) {
        let momento = ahora();
        let foco = self.gestor.foco();
        match accion {
            Accion::Abrir(nombre) => {
                self.cerrar_menu();
                self.abrir(s, &nombre);
            }
            Accion::Linux { nombre, distribucion, argumentos, en_terminal } => {
                self.cerrar_menu();
                self.abrir_de_linux(s, &nombre, &distribucion, &argumentos, en_terminal);
            }
            Accion::Lanzador => return self.alternar_menu(CualMenu::Lanzador),
            Accion::Menu => return self.alternar_menu(CualMenu::Salida),
            Accion::Cerrar => {
                if let Some(f) = foco {
                    self.pedir_cerrar(f);
                }
            }
            Accion::PantallaCompleta => {
                if let Some(f) = foco {
                    self.gestor.alternar_completa(f, momento);
                }
            }
            Accion::Flotante => {
                if let Some(f) = foco {
                    self.gestor.alternar_flotante(f, momento);
                }
            }
            Accion::Minimizar => {
                if let Some(f) = foco {
                    self.gestor.minimizar(f, momento);
                }
            }
            Accion::Restaurar(id) => self.gestor.restaurar(id, momento),
            Accion::Foco(d) => self.gestor.foco_hacia(d, momento),
            Accion::Mover(d) => self.gestor.mover_hacia(d, momento),
            Accion::Espacio(n) => self.gestor.ir_a(n, momento),
            Accion::Llevar(n) => {
                if let Some(f) = foco {
                    self.gestor.llevar(f, n, momento);
                }
            }
            Accion::Siguiente => self.gestor.siguiente(momento),
            Accion::OtraPantalla => self.gestor.otra_pantalla(false, momento),
            Accion::LlevarAOtraPantalla => self.gestor.otra_pantalla(true, momento),
            Accion::SalirDelEscritorio => self.fin = Some(None),
            Accion::Apagar => self.energia(energia::APAGAR),
            Accion::Reiniciar => self.energia(energia::REINICIAR),
            Accion::Bloquear => {
                if let Err(f) = self.sesion.sistema.bloquear() {
                    self.aviso("Bloquear", &format!("{}", f));
                }
            }
            Accion::Suspender => self.energia(energia::SUSPENDER),
            Accion::Nada => {}
        }
        self.danos.todo();
    }

    fn energia(&mut self, que: u32) {
        if let Err(f) = self.sesion.sistema.energia(que) {
            self.aviso("No se pudo", &f.to_string());
        }
    }

    // --- Teclado ---------------------------------------------------------------------

    fn tecla(&mut self, s: &mut Servidor, t: Tecla, estado: u8) {
        // Bloqueada, las teclas las lee `sistema`.
        if self.cerrojo.is_some() {
            return;
        }
        if !t.presionada {
            if let Some(i) = self.tragadas.iter().position(|c| *c == t.codigo) {
                self.tragadas.swap_remove(i);
            } else if self.menu.is_none()
                && let Some(f) = self.gestor.foco()
            {
                self.enviar(f, Suceso::Tecla(t));
            }
            return;
        }
        let atajo = self.atajos.buscar(&t).cloned();
        if let Some(accion) = atajo {
            self.tragar(t.codigo);
            // Una tecla sostenida no cierra ni abre una cosa tras otra.
            let repetible = matches!(accion, Accion::Foco(_) | Accion::Mover(_));
            if estado != estado_tecla::REPETIDA || repetible {
                self.ejecutar(s, accion);
            }
            return;
        }
        if let Some((_, menu)) = &mut self.menu {
            let antes = menu.rect;
            let mut elegida = None;
            match t.codigo {
                tecla::ESCAPE => return {
                    self.tragar(t.codigo);
                    self.cerrar_menu();
                },
                tecla::ARRIBA => menu.mover(-1),
                tecla::ABAJO => menu.mover(1),
                tecla::TABULADOR if !menu.filtrable => menu.mover(1),
                tecla::IZQUIERDA => menu.otra_seccion(-1),
                tecla::DERECHA | tecla::TABULADOR => menu.otra_seccion(1),
                tecla::RETROCESO => menu.borrar(),
                _ if t.es_entrar() => elegida = Some(menu.elegida),
                _ => {
                    if let (Some(c), false, false) = (t.caracter, t.ctrl, t.alt)
                        && !c.is_control()
                    {
                        menu.escribir(c);
                    }
                }
            }
            self.danos.agregar(antes);
            self.tragar(t.codigo);
            if let Some(i) = elegida {
                self.elegir(s, i);
            }
            return;
        }
        if let Some(f) = self.gestor.foco() {
            self.enviar(f, Suceso::Tecla(t));
        }
    }

    fn de_teclado(&mut self, s: &mut Servidor, salida: teclado::Salida) {
        // Las de la máquina (volumen, brillo, energía) las cumple `sistema`.
        for a in salida.acciones {
            match a {
                // Bloqueada, ninguna acción hace nada.
                _ if self.cerrojo.is_some() => {}
                AccionDeTecla::Multimedia(codigo) => self.reproduccion(codigo),
                AccionDeTecla::Lanzador => self.ejecutar(s, Accion::Lanzador),
                AccionDeTecla::Abrir(n) => self.ejecutar(s, Accion::Abrir(n)),
                _ => {}
            }
        }
        if let Some(nombre) = &salida.cambio {
            // Se anota para que `sistema` y `linux` sigan con la misma.
            if let Err(f) = self.sesion.configuracion.fijar("teclado.activa", nombre, None) {
                self.aviso("Teclado", &format!("no se anotó la distribución puesta: {}", f));
            }
            self.aviso("Teclado", nombre);
        }
        if salida.panel {
            self.danos.todo();
        }
        let escrito = salida.teclas.iter().any(|(t, _)| t.codigo == 0);
        for (t, estado) in salida.teclas {
            self.tecla(s, t, estado);
        }
        // Lo escrito borra en el programa lo compuesto: se le vuelve a decir.
        if escrito {
            self.preedicion.clear();
        }
        self.decir_preedicion();
    }

    /// Le cuenta a la ventana con el foco lo que el método lleva compuesto.
    fn decir_preedicion(&mut self) {
        let texto = self.teclado.panel().map(|p| p.preedicion).unwrap_or_default();
        if texto == self.preedicion {
            return;
        }
        let Some(f) = self.gestor.foco() else { return };
        self.preedicion = texto.clone();
        if self.consola_de(f).is_none() {
            self.enviar(f, Suceso::Preedicion(texto));
        }
    }

    /// Lo que dice `sistema`: el bloqueo y las teclas de la máquina que le tocan.
    fn oir_a_sistema(&mut self, s: &mut Servidor) {
        for _ in 0..64 {
            let Some(c) = &self.de_sistema else { return };
            let m = match c.leer() {
                Ok(m) => m,
                Err(Error::DebeEsperar) => return,
                Err(_) => {
                    // Sin `sistema` no hay quien abra: la pantalla queda como esté.
                    let _ = s.puerto.cancelar_espera(CLAVE_BLOQUEO);
                    self.de_sistema = None;
                    return;
                }
            };
            match AvisoDeSistema::leer(&m.datos) {
                Ok(AvisoDeSistema::Bloqueada { persona, puntos, mensaje }) => {
                    self.cerrojo = Some(Cerrojo { persona, puntos, mensaje });
                    self.teclado.sin_metodo(true);
                    self.cerrar_menu();
                    self.danos.todo();
                }
                Ok(AvisoDeSistema::Abierta { instante_ns }) => {
                    self.cerrojo = None;
                    self.abierta_ns = instante_ns;
                    self.teclado.sin_metodo(false);
                    self.danos.todo();
                }
                Ok(AvisoDeSistema::Accion(a)) => match teclado::Accion::leer(&a) {
                    Some(AccionDeTecla::Lanzador) if self.cerrojo.is_none() => self.ejecutar(s, Accion::Lanzador),
                    Some(AccionDeTecla::Abrir(n)) if self.cerrojo.is_none() => self.ejecutar(s, Accion::Abrir(n)),
                    _ => {}
                },
                Err(e) => nv::eprintln!("escritorio: aviso de sistema: {}", e.nombre()),
            }
        }
    }

    /// Las teclas de reproducción van a la ventana con el foco, como una tecla más.
    fn reproduccion(&mut self, codigo: u16) {
        let Some(f) = self.gestor.foco() else { return };
        for presionada in [true, false] {
            let t = Tecla { codigo, caracter: None, ctrl: false, alt: false, mayus: false, superior: false, presionada };
            self.enviar(f, Suceso::Tecla(t));
        }
    }

    fn tragar(&mut self, codigo: u16) {
        if !self.tragadas.contains(&codigo) && self.tragadas.len() < 16 {
            self.tragadas.push(codigo);
        }
    }

    // --- Ratón -----------------------------------------------------------------------

    fn barra_visible(&self) -> bool {
        !self.barra.rect.vacio()
    }

    /// Coordenadas del puntero dentro del contenido de una ventana.
    fn dentro_de(&self, id: u32) -> Option<(i32, i32)> {
        let c = if let Some(r) = self.rect_hija(id) {
            r
        } else {
            let v = self.gestor.ventana(id)?;
            self.gestor.cliente(v, v.marco)
        };
        Some((self.puntero.0 - c.x, self.puntero.1 - c.y))
    }

    fn raton_a(&mut self, id: u32, cambiados: u32) {
        let botones = self.botones;
        if let Some((x, y)) = self.dentro_de(id) {
            self.enviar(id, Suceso::Raton { x, y, botones, cambiados });
        }
    }

    fn raton(&mut self, s: &mut Servidor, e: &EventoUsb) {
        let v = self.estilo.raton_velocidad;
        // Con la tecla del logotipo el ratón vuelve a ser del escritorio.
        let captada = self.captada.filter(|_| !self.superior);
        let modo = captada.map_or(captura::NINGUNA, |c| self.modo_de_captura(c));
        if let Some(id) = captada
            && (e.dx != 0 || e.dy != 0)
            && (modo & 3 == captura::FIJAR || modo & captura::RELATIVO != 0)
        {
            let escalar = |d: i32| d.clamp(-4096, 4096) * v / 100;
            self.enviar(id, Suceso::Movimiento { dx: escalar(e.dx), dy: escalar(e.dy) });
        }
        if let Some(id) = captada
            && modo & 3 == captura::FIJAR
        {
            let cambiados = e.botones ^ self.botones;
            self.botones = e.botones;
            if cambiados != 0 {
                self.raton_a(id, cambiados);
            }
            if e.rueda != 0 {
                let sentido = if self.estilo.raton_invertir { -1 } else { 1 };
                let pasos = e.rueda.clamp(-32, 32) * sentido * self.estilo.raton_rueda;
                let (x, y) = self.dentro_de(id).unwrap_or_default();
                self.enviar(id, Suceso::Rueda { x, y, pasos });
            }
            return;
        }
        let mover = |p: i32, resto: i32, d: i32| {
            let total = resto.saturating_add(d.clamp(-4096, 4096) * v);
            (p + total / 100, total % 100)
        };
        let antes = self.puntero;
        (self.puntero.0, self.resto.0) = mover(self.puntero.0, self.resto.0, e.dx);
        (self.puntero.1, self.resto.1) = mover(self.puntero.1, self.resto.1, e.dy);
        self.ajustar_puntero();
        if let Some(id) = captada
            && modo & 3 == captura::CONFINAR
            && let Some(w) = self.gestor.ventana(id)
        {
            let r = self.gestor.cliente(w, w.visto);
            self.puntero.0 = self.puntero.0.min(r.derecha() - 1).max(r.x);
            self.puntero.1 = self.puntero.1.min(r.abajo() - 1).max(r.y);
        }
        let apretados = e.botones & !self.botones;
        let soltados = self.botones & !e.botones;
        self.botones = e.botones;
        if antes != self.puntero {
            self.movido();
        }
        for b in [boton::IZQUIERDO, boton::DERECHO, boton::MEDIO] {
            if apretados & b != 0 {
                self.apretar(s, b);
            }
            if soltados & b != 0 {
                self.soltar(b);
            }
        }
        if e.rueda != 0 {
            let sentido = if self.estilo.raton_invertir { -1 } else { 1 };
            self.rueda(e.rueda.clamp(-32, 32) * sentido);
        }
    }

    /// Un puntero absoluto (pantalla táctil, lápiz, ratón de máquina
    /// virtual): el puntero va al punto y los botones siguen como en el ratón.
    fn raton_absoluto(&mut self, s: &mut Servidor, e: &EventoUsb) {
        let (ancho, alto) = self.pantalla.tamano();
        let llevar = |v: i32, tope: i32| {
            let v = i64::from(v.clamp(0, tipo_basico::MAXIMO_ABSOLUTO));
            (v * i64::from(tope.max(1) - 1) / i64::from(tipo_basico::MAXIMO_ABSOLUTO)) as i32
        };
        let antes = self.puntero;
        self.puntero = (llevar(e.dx, ancho), llevar(e.dy, alto));
        self.resto = (0, 0);
        if antes != self.puntero {
            self.movido();
        }
        let mut botones = *e;
        (botones.tipo, botones.dx, botones.dy, botones.rueda, botones.rueda_h) = (tipo_evento::RATON, 0, 0, 0, 0);
        self.raton(s, &botones);
    }

    fn movido(&mut self) {
        let (x, y) = self.puntero;
        let momento = ahora();
        let mut forma = Forma::Flecha;
        // Sobre el contenido de una ventana manda el puntero que ella puso.
        let mut de_ventana = None;
        match self.gesto {
            Gesto::Mover { id, dx, dy, desde, mut empezado } => {
                forma = Forma::Mover;
                empezado |= (x - desde.0).abs() + (y - desde.1).abs() > UMBRAL;
                self.gesto = Gesto::Mover { id, dx, dy, desde, empezado };
                if empezado && let Some(v) = self.gestor.ventana(id) {
                    let marco = Rect::nuevo(x - dx, y - dy, v.marco.ancho, v.marco.alto);
                    self.gestor.arrastrar(id, marco, momento);
                    self.danos.todo();
                }
            }
            Gesto::Estirar { id, lados, x: ux, y: uy } => {
                forma = forma_de(lados);
                self.gestor.redimensionar(id, lados, x - ux, y - uy, momento);
                self.gesto = Gesto::Estirar { id, lados, x, y };
                self.danos.todo();
            }
            Gesto::Dentro(id) => {
                de_ventana = Some(id);
                self.raton_a(id, 0);
            }
            Gesto::Nada => {
                if let Some((_, menu)) = &mut self.menu {
                    if let GolpeMenu::Entrada(i) = menu.golpe(x, y)
                        && menu.elegida != i
                    {
                        menu.elegida = i;
                        self.danos.agregar(menu.rect);
                    }
                } else {
                    let hija = self.golpe_hija(x, y);
                    let golpe = if hija.is_some() || self.barra_visible() && self.barra.rect.contiene(x, y) {
                        None
                    } else {
                        self.gestor.golpe(x, y)
                    };
                    let contenido = hija.or(match golpe {
                        Some((id, Zona::Contenido(..))) => Some(id),
                        _ => None,
                    });
                    de_ventana = contenido;
                    if let Some(v) = self.sobre.filter(|v| Some(*v) != contenido) {
                        self.enviar(v, Suceso::Fuera);
                    }
                    self.sobre = contenido;
                    if let Some(id) = contenido {
                        self.raton_a(id, 0);
                    }
                    if let Some((id, zona)) = golpe {
                        if let Zona::Borde(l) = zona {
                            forma = forma_de(l);
                        }
                        if self.estilo.foco_sigue && self.gestor.foco() != Some(id) {
                            self.gestor.enfocar(id, momento);
                            self.danos.todo();
                        }
                    }
                }
            }
        }
        match de_ventana {
            Some(id) => self.puntero_sobre(id),
            None => self.poner_forma(forma, false),
        }
    }

    fn apretar(&mut self, s: &mut Servidor, b: u32) {
        let (x, y) = self.puntero;
        let momento = ahora();
        let izquierdo = b == boton::IZQUIERDO;
        if let Some((_, menu)) = &mut self.menu {
            match menu.golpe(x, y) {
                GolpeMenu::Fuera => self.cerrar_menu(),
                GolpeMenu::Entrada(i) if izquierdo => self.elegir(s, i),
                GolpeMenu::Seccion(cual) if izquierdo => {
                    menu.ir(cual);
                    self.danos.agregar(menu.rect);
                }
                _ => {}
            }
            return;
        }
        if let Some(h) = self.golpe_hija(x, y)
            && !self.superior
        {
            let raiz = self.raiz_de(h);
            if self.gestor.foco() != Some(raiz) {
                self.gestor.enfocar(raiz, momento);
                self.danos.todo();
            }
            self.gesto = Gesto::Dentro(h);
            self.raton_a(h, b);
            return;
        }
        // Un clic fuera de los menús abiertos y de sus ventanas los cierra.
        let agarran: Vec<u32> = self.hijas.iter().filter(|h| h.agarre).map(|h| h.id).collect();
        if !agarran.is_empty() {
            let en_la_madre = matches!(self.gestor.golpe(x, y), Some((id, Zona::Contenido(..))) if agarran.iter().any(|h| self.raiz_de(*h) == id));
            if !en_la_madre {
                for h in agarran.into_iter().rev() {
                    self.enviar(h, Suceso::Cerrar);
                }
                return;
            }
        }
        let avisos = self.avisos.rects(&self.estilo, self.gestor.medidas.area());
        if let Some(i) = avisos.iter().position(|r| r.contiene(x, y)) {
            self.avisos.lista.remove(i);
            self.danos.todo();
            return;
        }
        if self.barra_visible() && self.barra.rect.contiene(x, y) {
            match self.barra.golpe(x, y) {
                Some(Clic::Espacio(n)) => self.ejecutar(s, Accion::Espacio(n)),
                Some(Clic::Lanzador) => self.abrir_menu(CualMenu::Lanzador),
                Some(Clic::Menu) => self.abrir_menu(CualMenu::Salida),
                Some(Clic::Bluetooth) => self.ejecutar(s, Accion::Abrir(String::from("bluetooth"))),
                Some(Clic::Wifi) => self.abrir(s, "wifi"),
                Some(Clic::Movil) => self.abrir(s, "modem"),
                None => {}
            }
            return;
        }
        if matches!(self.gesto, Gesto::Mover { .. } | Gesto::Estirar { .. }) {
            return;
        }
        let Some((id, zona)) = self.gestor.golpe(x, y) else {
            // El fondo: para quien no sabe atajos, ahí están los programas.
            if b == boton::DERECHO {
                self.abrir_menu(CualMenu::Lanzador);
            }
            return;
        };
        if self.gestor.foco() != Some(id) || self.gestor.ventana(id).is_some_and(|v| v.flotante) {
            self.gestor.enfocar(id, momento);
            self.danos.todo();
        }
        let Some(v) = self.gestor.ventana(id) else { return };
        let (marco, completa) = (v.marco, v.completa);
        let mover = Gesto::Mover { id, dx: x - marco.x, dy: y - marco.y, desde: (x, y), empezado: false };
        let cuadrante = (if x < marco.x + marco.ancho / 2 { lado::IZQUIERDA } else { lado::DERECHA })
            | (if y < marco.y + marco.alto / 2 { lado::ARRIBA } else { lado::ABAJO });
        if self.superior && !completa {
            if izquierdo {
                self.gesto = mover;
            } else if b == boton::DERECHO {
                self.gesto = Gesto::Estirar { id, lados: cuadrante, x, y };
            }
            return;
        }
        match zona {
            Zona::Titulo if izquierdo => self.gesto = mover,
            Zona::Titulo if b == boton::MEDIO => {
                self.gestor.minimizar(id, momento);
                self.danos.todo();
            }
            Zona::Boton(que) if izquierdo => match que {
                Boton::Cerrar => self.pedir_cerrar(id),
                Boton::Completa => self.ejecutar(s, Accion::PantallaCompleta),
                Boton::Flotar => self.ejecutar(s, Accion::Flotante),
            },
            Zona::Borde(l) if izquierdo => {
                self.gesto = if l == 0 { mover } else { Gesto::Estirar { id, lados: l, x, y } };
            }
            Zona::Contenido(..) => {
                self.gesto = Gesto::Dentro(id);
                self.raton_a(id, b);
            }
            _ => {}
        }
    }

    fn soltar(&mut self, b: u32) {
        match self.gesto {
            Gesto::Nada => {}
            Gesto::Dentro(id) => {
                self.raton_a(id, b);
                if self.botones == 0 {
                    self.gesto = Gesto::Nada;
                }
            }
            Gesto::Mover { .. } | Gesto::Estirar { .. } => {
                if self.botones & (boton::IZQUIERDO | boton::DERECHO) == 0 {
                    let (x, y) = self.puntero;
                    self.gestor.soltar(x, y, ahora());
                    self.gesto = Gesto::Nada;
                    self.danos.todo();
                }
            }
        }
    }

    fn rueda(&mut self, muescas: i32) {
        let (x, y) = self.puntero;
        let momento = ahora();
        if let Some((_, menu)) = &mut self.menu {
            menu.mover(-muescas);
            self.danos.agregar(menu.rect);
            return;
        }
        if !self.superior
            && let Some(h) = self.golpe_hija(x, y)
        {
            let (cx, cy) = self.dentro_de(h).unwrap_or_default();
            let pasos = muescas * self.estilo.raton_rueda;
            self.enviar(h, Suceso::Rueda { x: cx, y: cy, pasos });
            return;
        }
        let cambiar_espacio = |g: &mut Gestor| {
            let n = g.actual as i32 - muescas.signum();
            if n >= 0 {
                g.ir_a(n as usize, momento);
            }
        };
        if self.superior || (self.barra_visible() && self.barra.rect.contiene(x, y)) {
            cambiar_espacio(&mut self.gestor);
            self.danos.todo();
            return;
        }
        match self.gestor.golpe(x, y) {
            Some((id, Zona::Contenido(cx, cy))) => {
                let pasos = muescas * self.estilo.raton_rueda;
                self.enviar(id, Suceso::Rueda { x: cx, y: cy, pasos });
            }
            _ => {}
        }
    }

    fn poner_forma(&mut self, forma: Forma, aunque: bool) {
        if forma == self.forma && !aunque {
            return;
        }
        self.forma = forma;
        self.cursor = cursor::imagen(forma, self.estilo.escala);
        self.pantalla.forma(&self.cursor.0, self.cursor.1);
        self.danos.agregar(self.puntero_dibujado);
    }

    // --- Entrada del USB -------------------------------------------------------------

    fn atender_entrada(&mut self, s: &mut Servidor) {
        // Con tope por vuelta: lo que quede vuelve a despertar.
        for _ in 0..512 {
            match self.entrada.canal().leer() {
                Ok(m) => {
                    let Ok(e) = usb::leer::<EventoUsb>(&m.datos) else { continue };
                    match e.tipo {
                        tipo_evento::TECLA if e.instante_ns != 0 && e.instante_ns <= self.abierta_ns => {}
                        tipo_evento::TECLA => {
                            if e.pagina == pagina::TECLADO {
                                self.superior = e.modificadores & (modificador::META_IZQ | modificador::META_DER) != 0;
                            }
                            let salida = self.teclado.procesar(&e);
                            self.de_teclado(s, salida);
                        }
                        tipo_evento::RATON if self.cerrojo.is_none() => self.raton(s, &e),
                        tipo_basico::ABSOLUTO if self.cerrojo.is_none() => self.raton_absoluto(s, &e),
                        // Se perdieron avisos: el teclado olvida el acento a medias.
                        tipo_evento::RESINCRONIZADO => drop(self.teclado.procesar(&e)),
                        _ => {}
                    }
                }
                Err(Error::DebeEsperar) => return,
                Err(_) => {
                    // El servicio suelta al que se le llena el canal.
                    let _ = s.puerto.cancelar_espera(CLAVE_USB);
                    let pedir = |de: &usb::Cliente, s: &mut Servidor| {
                        de.suscribir(mascara::ENTRADA).and_then(|e| {
                            s.observar(e.canal(), CLAVE_USB, senales::LEGIBLE | senales::PAR_CERRADO)?;
                            Ok(e)
                        })
                    };
                    let mut de_nuevo = pedir(&self.usb, s);
                    if de_nuevo.is_err()
                        && let Some(reserva) = self.reserva.take()
                    {
                        self.usb = reserva;
                        de_nuevo = pedir(&self.usb, s);
                    }
                    match de_nuevo {
                        Ok(e) => self.entrada = e,
                        Err(e) => self.fin = Some(Some(format!("se perdió el teclado y el ratón: usb: {}", e.nombre()))),
                    }
                    return;
                }
            }
        }
    }

    // --- Cada vuelta -----------------------------------------------------------------

    fn mirar_pantalla(&mut self) {
        let sucesos = self.pantalla.sucesos();
        if sucesos.recuperado {
            self.pantalla.recuperar();
            self.poner_forma(self.forma, true);
            self.matizar();
            self.danos.todo();
        }
        if sucesos.conexion {
            self.volver_a_elegir_modo();
        }
        if sucesos.conexion || sucesos.otras {
            self.revisar_otras(true);
        }
    }

    fn volver_a_elegir_modo(&mut self) {
        match self.pantalla.cambiar_modo(&self.estilo) {
            Ok(true) => self.reajustar(),
            Ok(false) => {
                self.pantalla.repintar();
                self.danos.todo();
            }
            // Sin ningún monitor se sigue como está hasta que haya otro.
            Err(e) => nv::eprintln!("escritorio: {}", e),
        }
    }

    /// Lo que llegó de la máquina anfitriona: su portapapeles, el tamaño de su
    /// ventana y lo que haya que contar.
    fn mirar_integracion(&mut self, s: &mut Servidor) {
        let mut medida = None;
        loop {
            let Some(canal) = &self.integracion else { break };
            let m = match canal.leer() {
                Ok(m) => m,
                Err(Error::DebeEsperar) => break,
                Err(_) => {
                    let _ = s.puerto.cancelar_espera(CLAVE_INTEGRACION);
                    self.integracion = None;
                    break;
                }
            };
            match Mensaje::leer(&m.datos) {
                Some(Mensaje::Texto(t)) if t.len() <= MAX_RESPUESTA - 64 => self.portapapeles = t,
                // Las demás pantallas quedan como están.
                Some(Mensaje::Medida { pantalla: 0, ancho, alto }) => medida = Some((ancho, alto)),
                Some(Mensaje::Aviso { titulo, texto }) => self.aviso(&titulo, &texto),
                _ => {}
            }
        }
        // Al arrastrar el borde de la ventana llegan muchas seguidas: vale la última.
        if let Some((ancho, alto)) = medida {
            self.pantalla.pedir_medida(ancho, alto);
            self.volver_a_elegir_modo();
            self.revisar_otras(true);
        }
    }

    /// Con otras pantallas, el puerto despierta cuando entra un cuadro.
    fn oir_pantallas(&mut self, s: &mut Servidor) {
        let canal = self.pantalla.avisa_por().filter(|_| !self.pantalla.extras.is_empty());
        match canal {
            Some(c) if !self.oye_pantallas => {
                self.oye_pantallas = s.observar(c, CLAVE_PANTALLAS, senales::LEGIBLE | senales::PAR_CERRADO).is_ok();
            }
            None if self.oye_pantallas => {
                let _ = s.puerto.cancelar_espera(CLAVE_PANTALLAS);
                self.oye_pantallas = false;
            }
            _ => {}
        }
    }

    fn rehacer_barra(&mut self) {
        let medidas = self.gestor.medidas;
        let completa = if self.gestor.vistas() > 1 {
            self.gestor.completa_en(0)
        } else {
            self.gestor.foco().and_then(|f| self.gestor.ventana(f)).is_some_and(|v| v.completa)
        };
        let rect = if completa { Rect::default() } else { medidas.barra_rect() };
        let ocupados = (0..self.estilo.espacios).filter(|n| self.gestor.ocupado(*n)).fold(0u32, |a, n| a | 1 << n);
        let titulo = self.gestor.foco().and_then(|f| self.gestor.ventana(f)).map_or("", |v| v.titulo.as_str());
        let uso = self.uso.filter(|_| self.estilo.partes.contains(&Parte::Estado));
        let pared = nv::tiempo::pared();
        let hora = (self.estilo.partes.contains(&Parte::Reloj) && pared > 0).then(|| {
            let f = FechaHora::desde_ns(pared + i64::from(self.estilo.zona) * 60_000_000_000);
            (f.hora, f.minuto)
        });
        let actual = self.gestor.actual;
        if self
            .barra_de
            .as_ref()
            .is_some_and(|b| {
                (b.0, b.1, b.3, b.4, b.5, b.6, b.7) == (actual, ocupados, uso, hora, rect, self.levantado, self.wifi.senal()) && b.2 == titulo && b.8.as_deref() == self.modem.texto() && b.9 == self.bluetooth.texto()
            })
        {
            return;
        }
        let wifi = self.wifi.senal();
        let bluetooth = self.bluetooth.texto();
        let datos = DatosBarra { actual, ocupados, titulo, uso, hora, levantado: self.levantado, wifi, movil: self.modem.texto(), bluetooth: bluetooth.as_deref() };
        let nueva = paneles::armar_barra(&self.estilo, rect, &datos);
        self.barra_de = Some((actual, ocupados, String::from(titulo), uso, hora, rect, self.levantado, wifi, self.modem.texto().map(String::from), bluetooth));
        if nueva != self.barra {
            self.danos.agregar(self.barra.rect);
            self.danos.agregar(nueva.rect);
            self.barra = nueva;
        }
    }

    /// Para `ancla.aviso`: si la sesión tiene el super sudo levantado. Se
    /// pregunta sin esperar: el escritorio no se para por `ancla`.
    fn mirar_ancla(&mut self, s: &mut Servidor, momento: u64) {
        if let Some(p) = self.ancla_pedida {
            let Some(hecho) = self.sesion.ancla.mirar_estado(&p) else { return };
            self.ancla_pedida = None;
            match hecho {
                Ok(e) => self.levantado = e.levantadas != 0,
                Err(f) => self.sin_ancla(f),
            }
            return;
        }
        if momento < self.proximo_ancla || self.barra.rect.vacio() {
            return;
        }
        self.proximo_ancla = momento + CADA_ESTADO_NS;
        let avisar = match self.avisar_ancla {
            // Sin los cambios, lo leído puede haber quedado viejo.
            Some(a) if self.cambios.is_some() => Ok(a),
            _ => self.sesion.configuracion.si("ancla.aviso"),
        };
        match avisar {
            Ok(false) => self.levantado = false,
            Ok(true) => match self.sesion.ancla.pedir_estado() {
                Ok(p) => {
                    self.ancla_pedida = Some(p);
                    despertar_con(s, self.sesion.ancla.0.canal(), CLAVE_ANCLA);
                }
                Err(f) => self.sin_ancla(f),
            },
            Err(f) => self.sin_ancla(f),
        }
    }

    fn sin_ancla(&mut self, f: Fallo) {
        nv::eprintln!("escritorio: no se sabrá si el super sudo está levantado: {}", f);
        self.proximo_ancla = u64::MAX;
        self.levantado = false;
    }

    fn pedir_estado(&mut self, s: &mut Servidor, momento: u64) {
        let hecho = if let Some(p) = self.estado_pedido {
            let Some(hecho) = self.sesion.sistema.mirar_estado(&p) else { return };
            self.estado_pedido = None;
            hecho
        } else {
            if momento < self.proximo_estado || self.barra.rect.vacio() || !self.estilo.partes.contains(&Parte::Estado) {
                return;
            }
            self.proximo_estado = momento + CADA_ESTADO_NS;
            match self.sesion.sistema.pedir_estado() {
                Ok(p) => {
                    self.estado_pedido = Some(p);
                    despertar_con(s, self.sesion.sistema.0.canal(), CLAVE_ESTADO);
                    return;
                }
                Err(f) => Err(f),
            }
        };
        match hecho {
            Ok(e) => {
                let usada = e.memoria_total.saturating_sub(e.memoria_libre);
                let memoria = (usada.saturating_mul(100) / e.memoria_total.max(1)) as u32;
                self.uso = Some((memoria, (e.uso_milesimas / 10).min(100)));
            }
            Err(f) => {
                nv::eprintln!("escritorio: ESTADO: {}", f);
                self.uso = None;
                self.proximo_estado = u64::MAX;
            }
        }
    }

    fn mirar_wifi(&mut self, s: &mut Servidor, momento: u64) {
        if self.barra.rect.vacio() {
            return;
        }
        match self.wifi.mirar(&self.sesion, momento) {
            Novedad::Nada => {}
            Novedad::Esperar => {
                if let Some(c) = self.wifi.canal() {
                    despertar_con(s, c, CLAVE_WIFI);
                }
            }
            Novedad::Avisar(texto) => self.aviso("Wi-Fi", &texto),
        }
    }

    fn mirar_modem(&mut self, s: &mut Servidor, momento: u64) {
        if self.barra.rect.vacio() {
            return;
        }
        match self.modem.mirar(&self.sesion, momento) {
            Novedad::Nada => {}
            Novedad::Esperar => {
                if let Some(c) = self.modem.canal() {
                    despertar_con(s, c, CLAVE_MODEM);
                }
            }
            Novedad::Avisar(texto) => self.aviso("Datos móviles", &texto),
        }
    }

    /// El puntero dibujado por programa ensucia donde estaba y donde está.
    fn mover_puntero(&mut self) {
        // El de la gráfica solo sale en la principal.
        let en_la_principal = self.gestor.pantalla_de(0).contiene(self.puntero.0, self.puntero.1);
        if en_la_principal {
            self.pantalla.mover_cursor(self.puntero.0, self.puntero.1);
        } else {
            self.pantalla.esconder_cursor();
        }
        let punta = self.cursor.1;
        let nuevo = if en_la_principal && self.pantalla.puntero_de_la_grafica() {
            Rect::default()
        } else {
            Rect::nuevo(self.puntero.0 - punta.0 as i32, self.puntero.1 - punta.1 as i32, LADO as i32, LADO as i32)
        };
        if nuevo != self.puntero_dibujado {
            self.danos.agregar(self.puntero_dibujado);
            self.danos.agregar(nuevo);
            self.puntero_dibujado = nuevo;
        }
    }

    fn cuadro(&mut self) {
        // Con un cuadro por mostrarse no se compone otro: lo que cambie se
        // junta mientras tanto y el escritorio sigue atendiendo.
        let mostrando = self.pantalla.mostrando();
        if mostrando && (self.pantalla.ocupado() || self.pantalla.extras.is_empty()) {
            return;
        }
        let momento = ahora();
        let sigue = self.gestor.animar(momento);
        if sigue || self.animando {
            self.danos.todo();
        }
        self.animando = sigue;
        if self.danos.vacio() {
            return;
        }
        // Antes que la principal: si esa espera el vsync, el servicio no las atendería.
        self.otros_cuadros(momento);
        if !mostrando && !self.danos.principal.vacio() {
            self.cuadro_principal(momento);
            if self.por_revisar && self.pantalla.fijado() {
                self.revisar_otras(true);
            }
        }
        for a in core::mem::take(&mut self.pantalla.avisos) {
            self.aviso("Pantalla", &a);
        }
    }

    /// Compone y muestra lo que cambió en las demás pantallas que ya pueden con otro
    /// cuadro: cada una lleva su ritmo.
    fn otros_cuadros(&mut self, momento: u64) {
        if !self.pantalla.fijado() {
            return;
        }
        let mut se_fue = false;
        // Del último al primero: la que falla se quita de la lista.
        for i in (0..self.pantalla.extras.len().min(self.danos.otras.len())).rev() {
            if self.danos.otras[i].1.vacio() || !self.pantalla.extras[i].libre() {
                continue;
            }
            let lugar = self.danos.otras[i].0;
            let aqui = |r: Rect| Rect::nuevo(r.x - lugar.x, r.y - lugar.y, r.ancho, r.alto);
            self.gestor.escena_de(i + 1, momento, &mut self.items);
            self.items.iter_mut().for_each(|x| x.rect = aqui(x.rect));
            let hijas: Vec<(Rect, &Contenido)> = self
                .hijas
                .iter()
                .filter_map(|h| self.rect_hija(h.id).filter(|r| !r.cruzar(&lugar).vacio()).map(|r| (aqui(r), &h.contenido)))
                .collect();
            let menu = self.menu.as_ref().filter(|m| !m.1.rect.cruzar(&lugar).vacio()).map(|m| {
                let mut copia = m.1.clone();
                copia.rect = aqui(copia.rect);
                copia
            });
            let puntero = aqui(self.puntero_dibujado);
            let sin_avisos = Avisos::default();
            let escena = Escena {
                cerrojo: self.cerrojo.as_ref(),
                candidatas: None,
                hijas: &hijas,
                estilo: &self.estilo,
                gestor: &self.gestor,
                items: &self.items,
                barra: None,
                menu: menu.as_ref(),
                avisos: &sin_avisos,
                puntero: (!self.puntero_dibujado.vacio()).then(|| (puntero.x, puntero.y, self.cursor.0.as_slice())),
            };
            let danos = &mut self.danos.otras[i].1;
            let compositor = &mut self.pantalla.extras[i].compositor;
            compositor.preparar(&escena, danos);
            compositor.pintar(&escena, danos);
            let hecho = self.pantalla.presentar_en(i, danos);
            danos.limpiar();
            if let Err((causa, quitada)) = hecho {
                nv::eprintln!("escritorio: {}", causa);
                if quitada {
                    self.pantalla.avisos.push(format!("{}; se deja de usar", causa));
                    self.danos.otras.remove(i);
                    se_fue = true;
                } else {
                    danos.todo();
                }
            }
        }
        if se_fue {
            self.revisar_otras(false);
        }
    }

    fn cuadro_principal(&mut self, momento: u64) {
        self.gestor.escena(momento, &mut self.items);
        let lugares: Vec<(Rect, usize)> =
            self.hijas.iter().enumerate().filter_map(|(i, h)| self.rect_hija(h.id).map(|r| (r, i))).collect();
        let hijas: Vec<(Rect, &Contenido)> = lugares.into_iter().map(|(r, i)| (r, &self.hijas[i].contenido)).collect();
        let candidatas = self.teclado.panel();
        let escena = Escena {
            cerrojo: self.cerrojo.as_ref(),
            candidatas: candidatas.as_ref(),
            hijas: &hijas,
            estilo: &self.estilo,
            gestor: &self.gestor,
            items: &self.items,
            barra: (!self.barra.rect.vacio()).then_some(&self.barra),
            menu: self.menu.as_ref().map(|m| &m.1),
            avisos: &self.avisos,
            puntero: (!self.puntero_dibujado.vacio())
                .then(|| (self.puntero_dibujado.x, self.puntero_dibujado.y, self.cursor.0.as_slice())),
        };
        let desde = nv::medir::ahora();
        self.compositor.preparar(&escena, &mut self.danos.principal);
        self.compositor.pintar(&escena, &self.danos.principal);
        let compuesto = nv::medir::desde(desde);
        let presentado = self.pantalla.presentar(self.compositor.pixeles(), &self.danos.principal);
        self.midiendo = compuesto.map(|c| (desde, c));
        self.danos.principal.limpiar();
        match presentado {
            Ok(a_la_vista) => {
                // El cursor y la gama se pueden poner desde que hay modo fijado.
                self.matizar();
                if a_la_vista {
                    self.a_la_vista(Ok(()));
                }
            }
            Err(e) => self.a_la_vista(Err(e)),
        }
    }

    /// El último cuadro quedó a la vista, o no se pudo.
    fn a_la_vista(&mut self, hecho: Result<(), String>) {
        if let Some((desde, componer)) = self.midiendo.take()
            && let Some(total) = nv::medir::desde(desde)
        {
            let corto = |ns: u64| u32::try_from(ns).unwrap_or(u32::MAX).to_le_bytes();
            let partes = [corto(componer), corto(total.saturating_sub(componer))].concat();
            nv::medir::anotar(nv::medir::nota::CUADRO, total, &partes);
        }
        match hecho {
            Ok(()) => self.fallos_al_mostrar = 0,
            Err(e) => {
                self.fallos_al_mostrar += 1;
                nv::eprintln!("escritorio: {}", e);
                if self.fallos_al_mostrar >= 3 {
                    self.fin = Some(Some(e));
                } else {
                    // Si fue un modo que no entró, la pantalla volvió a otro.
                    let (ancho, alto) = self.pantalla.tamano();
                    if (ancho, alto) != (self.compositor.ancho, self.compositor.alto) {
                        self.reajustar();
                        self.revisar_otras(true);
                    }
                    self.pantalla.repintar();
                    self.danos.todo();
                    self.aviso("Pantalla", &e);
                }
            }
        }
    }

    // --- Órdenes de los programas ------------------------------------------------------

    fn programa_de(&self, conexion: u64) -> Option<u32> {
        self.conexiones.iter().find(|c| c.0 == conexion).map(|c| c.1)
    }

    /// El enlace de una ventana de ese programa.
    fn suya(&self, programa: u32, ventana: u32) -> R<usize> {
        self.enlaces
            .iter()
            .position(|e| e.ventana == ventana && e.programa == programa)
            .ok_or_else(|| Fallo::nuevo(Error::NoEncontrado, format!("no hay una ventana {} de este programa", ventana)))
    }

    fn crear_ventana(&mut self, programa: u32, conexion: u64, cuerpo: &mut Lector<'_>, manijas: Vec<ManijaRecibida>) -> R<Contestacion> {
        let titulo: String = cuerpo.texto()?.chars().take(200).collect();
        let (ancho, alto, opciones) = (cuerpo.u32()?, cuerpo.u32()?, cuerpo.u32()?);
        let sucesos = canal_adjunto(manijas)?;
        if self.gestor.cuantas() >= MAXIMO_VENTANAS {
            return Err(Fallo::nuevo(Error::Ocupado, format!("ya hay {} ventanas", MAXIMO_VENTANAS)));
        }
        let pedido = (ancho.clamp(1, LADO_MAXIMO) as i32, alto.clamp(1, LADO_MAXIMO) as i32);
        self.cerrar_menu();
        let id = self.gestor.crear(&titulo, pedido, opciones & opcion::DIALOGO != 0, ahora());
        if opciones & opcion::SIN_MARCO != 0 {
            self.gestor.quitar_marco(id, ahora());
        }
        nv::medir::anotar(nv::medir::nota::VENTANA, u64::from(id), titulo.as_bytes());
        self.ultima_ventana = ahora();
        let (w, h) = self.gestor.tamano_cliente(id).unwrap_or(pedido);
        self.enlaces.push(Enlace {
            ventana: id,
            programa,
            conexion,
            sucesos: nv::canal::Buzon::nuevo(sucesos),
            memoria: None,
            avisado: (w, h),
            cierre: None,
            opciones,
            estado: 0,
        });
        self.danos.todo();
        let mut r = Escritor::default();
        r.u32(id).u32(w as u32).u32(h as u32);
        Ok(r.into())
    }

    fn crear_hija(&mut self, programa: u32, conexion: u64, cuerpo: &mut Lector<'_>, manijas: Vec<ManijaRecibida>) -> R<Contestacion> {
        let madre = cuerpo.u32()?;
        let (x, y) = (cuerpo.i32()?.clamp(-16384, 16384), cuerpo.i32()?.clamp(-16384, 16384));
        let (_, _, opciones) = (cuerpo.u32()?, cuerpo.u32()?, cuerpo.u32()?);
        let sucesos = canal_adjunto(manijas)?;
        self.suya(programa, madre)?;
        if self.gestor.cuantas() + self.hijas.len() >= MAXIMO_VENTANAS {
            return Err(Fallo::nuevo(Error::Ocupado, format!("ya hay {} ventanas", MAXIMO_VENTANAS)));
        }
        let id = self.gestor.numero_nuevo();
        self.hijas.push(Hija { id, madre, x, y, agarre: opciones & opcion::AGARRE != 0, contenido: Contenido::default() });
        self.enlaces.push(Enlace {
            ventana: id,
            programa,
            conexion,
            sucesos: nv::canal::Buzon::nuevo(sucesos),
            memoria: None,
            avisado: (0, 0),
            cierre: None,
            opciones,
            estado: 0,
        });
        let mut r = Escritor::default();
        r.u32(id);
        Ok(r.into())
    }

    fn fijar_puntero(&mut self, programa: u32, cuerpo: &mut Lector<'_>, manijas: Vec<ManijaRecibida>) -> R<Contestacion> {
        let ventana = cuerpo.u32()?;
        let que = cuerpo.u32()?;
        self.suya(programa, ventana)?;
        let (mut imagen, mut punta) = (Vec::new(), (0, 0));
        let forma = match que {
            puntero_de::OCULTO => Forma::Oculto,
            puntero_de::TEXTO => Forma::Texto,
            puntero_de::MANO => Forma::Mano,
            puntero_de::ESPERA => Forma::Espera,
            puntero_de::PROHIBIDO => Forma::Prohibido,
            puntero_de::CRUZ => Forma::Cruz,
            puntero_de::MOVER => Forma::Mover,
            puntero_de::HORIZONTAL => Forma::Horizontal,
            puntero_de::VERTICAL => Forma::Vertical,
            puntero_de::DIAGONAL_PRINCIPAL => Forma::DiagonalPrincipal,
            puntero_de::DIAGONAL_CONTRARIA => Forma::DiagonalContraria,
            puntero_de::IMAGEN => {
                let (x, y) = (cuerpo.i32()?, cuerpo.i32()?);
                let (ancho, alto) = (cuerpo.u32()? as usize, cuerpo.u32()? as usize);
                if ancho == 0 || alto == 0 || ancho > LADO || alto > LADO {
                    return Err(Fallo::nuevo(Error::ArgumentoInvalido, "el puntero mide de 1 a 64 puntos de lado"));
                }
                let Some(m) = manijas.into_iter().next().filter(|m| m.tipo == Some(TipoObjeto::Memoria)) else {
                    return Err(Fallo::nuevo(Error::TipoIncorrecto, "falta la memoria del puntero"));
                };
                let mut crudo = alloc::vec![0u8; ancho * alto * 4];
                Memoria::desde_manija(m.manija)
                    .leer(0, &mut crudo)
                    .map_err(|e| Fallo::nuevo(e, "no se pudo leer la memoria del puntero"))?;
                let pixeles: Vec<u32> = crudo.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
                imagen = cursor::propia(&pixeles, ancho);
                punta = (x.clamp(0, LADO as i32 - 1) as u32, y.clamp(0, LADO as i32 - 1) as u32);
                Forma::Propia
            }
            _ => Forma::Flecha,
        };
        self.punteros.retain(|p| p.ventana != ventana);
        self.punteros.push(Puntero { ventana, forma, imagen, punta });
        let (x, y) = self.puntero;
        let debajo = self.golpe_hija(x, y).or_else(|| match self.gestor.golpe(x, y) {
            Some((id, Zona::Contenido(..))) => Some(id),
            _ => None,
        });
        if debajo == Some(ventana) && self.menu.is_none() && self.captada != Some(ventana) {
            self.puntero_sobre(ventana);
        }
        Ok(Contestacion::default())
    }

    fn presentar_ventana(&mut self, programa: u32, cuerpo: &mut Lector<'_>, manijas: Vec<ManijaRecibida>) -> R<Contestacion> {
        let ventana = cuerpo.u32()?;
        let (ancho, alto) = (cuerpo.u32()?, cuerpo.u32()?);
        let mut cambio = [0i32; 4];
        for c in &mut cambio {
            *c = cuerpo.u32()?.min(LADO_MAXIMO) as i32;
        }
        let i = self.suya(programa, ventana)?;
        let nueva = match manijas.into_iter().next() {
            Some(m) if m.tipo == Some(TipoObjeto::Memoria) => {
                self.enlaces[i].memoria = Some(Memoria::desde_manija(m.manija));
                true
            }
            Some(_) => return Err(Fallo::nuevo(Error::TipoIncorrecto, "lo adjunto no es memoria")),
            None => false,
        };
        if ancho == 0 || alto == 0 || ancho > LADO_MAXIMO || alto > LADO_MAXIMO || u64::from(ancho) * u64::from(alto) > PIXELES_MAXIMOS {
            return Err(Fallo::nuevo(Error::ArgumentoInvalido, format!("contenido de {}×{}: demasiado grande o vacío", ancho, alto)));
        }
        let Some(memoria) = &self.enlaces[i].memoria else {
            return Err(Fallo::nuevo(Error::EstadoIncorrecto, "todavía no se adjuntó la memoria de esta ventana"));
        };
        let cambiado = Rect::nuevo(cambio[0], cambio[1], cambio[2], cambio[3]);
        if let Some(h) = self.hijas.iter().position(|h| h.id == ventana) {
            self.ensuciar_hija(ventana);
            let Some(memoria) = &self.enlaces[i].memoria else { return Ok(Contestacion::default()) };
            copiar(memoria, &mut self.hijas[h].contenido, ancho as i32, alto as i32, nueva, cambiado)?;
            self.ensuciar_hija(ventana);
            return Ok(Contestacion::default());
        }
        let Some(v) = self.gestor.ventana_mut(ventana) else {
            return Err(Fallo::nuevo(Error::NoEncontrado, "la ventana ya no existe"));
        };
        let antes = v.contenido.translucido;
        if v.contenido.pixeles.is_empty() {
            nv::medir::anotar(nv::medir::nota::PRIMER_CUADRO, u64::from(ventana), &[]);
        }
        let zona = copiar(memoria, &mut v.contenido, ancho as i32, alto as i32, nueva, cambiado)?;
        let entera = antes != v.contenido.translucido;
        if self.animando {
            self.danos.todo();
        } else if self.gestor.a_la_vista(ventana)
            && let Some(v) = self.gestor.ventana(ventana)
        {
            let c = self.gestor.cliente(v, v.visto);
            if entera {
                self.danos.agregar(v.visto);
            } else {
                self.danos.agregar(Rect::nuevo(c.x + zona.x, c.y + zona.y, zona.ancho, zona.alto).cruzar(&c));
            }
        }
        Ok(Contestacion::default())
    }
}

/// Copia de la memoria del programa lo que cambió; devuelve la zona copiada.
fn copiar(memoria: &Memoria, c: &mut Contenido, ancho: i32, alto: i32, toda: bool, cambio: Rect) -> R<Rect> {
    let completa = Rect::nuevo(0, 0, ancho, alto);
    let otra_medida = (c.ancho, c.alto) != (ancho, alto) || c.pixeles.len() != ancho as usize * alto as usize;
    let zona = if otra_medida || toda { completa } else { cambio.cruzar(&completa) };
    if otra_medida {
        let n = ancho as usize * alto as usize;
        let mut pixeles = Vec::new();
        pixeles.try_reserve_exact(n).map_err(|_| Fallo::nuevo(Error::SinMemoria, "no hay memoria para la ventana"))?;
        pixeles.resize(n, 0);
        *c = Contenido { pixeles, ancho, alto, translucido: false };
    }
    if zona.vacio() {
        return Ok(zona);
    }
    // Las zonas de todo el ancho se leen de una vez.
    let (renglones, largo) = if zona.ancho == ancho { (1, ancho as usize * zona.alto as usize) } else { (zona.alto, zona.ancho as usize) };
    for n in 0..renglones {
        let inicio = (zona.y + n) as usize * ancho as usize + zona.x as usize;
        let destino = &mut c.pixeles[inicio..inicio + largo];
        // SEGURIDAD: son los mismos bytes del tramo de `u32`, que no tiene
        // patrones inválidos y está más alineado de lo que pide `u8`.
        let bytes = unsafe { core::slice::from_raw_parts_mut(destino.as_mut_ptr().cast::<u8>(), largo * 4) };
        memoria
            .leer(inicio as u64 * 4, bytes)
            .map_err(|e| Fallo::nuevo(e, format!("no se pudo leer la memoria de la ventana: {}", e.nombre())))?;
    }
    let mut translucido = false;
    for y in zona.y..zona.abajo() {
        let i = y as usize * ancho as usize + zona.x as usize;
        translucido = translucido || !dibujo::opaco(&c.pixeles[i..i + zona.ancho as usize]);
    }
    c.translucido = if zona == completa { translucido } else { c.translucido || translucido };
    Ok(zona)
}

fn forma_de(lados: u8) -> Forma {
    let horizontal = lados & (lado::IZQUIERDA | lado::DERECHA) != 0;
    let vertical = lados & (lado::ARRIBA | lado::ABAJO) != 0;
    match (horizontal, vertical) {
        (true, true) => {
            let principal = (lados & lado::IZQUIERDA != 0) == (lados & lado::ARRIBA != 0);
            if principal { Forma::DiagonalPrincipal } else { Forma::DiagonalContraria }
        }
        (true, false) => Forma::Horizontal,
        (false, true) => Forma::Vertical,
        (false, false) => Forma::Mover,
    }
}

impl Atender for Escritorio {
    fn peticion(
        &mut self,
        _s: &mut Servidor,
        conexion: u64,
        operacion: u32,
        cuerpo: &mut Lector<'_>,
        manijas: Vec<ManijaRecibida>,
    ) -> R<Contestacion> {
        let programa = self.programa_de(conexion).ok_or_else(|| Fallo::nuevo(Error::SinDerechos, "conexión desconocida"))?;
        // Quien pide algo está vivo: se le vuelve a dejar decidir si cierra.
        self.enlaces.iter_mut().filter(|e| e.programa == programa).for_each(|e| e.cierre = None);
        match operacion {
            orden::CREAR => self.crear_ventana(programa, conexion, cuerpo, manijas),
            orden::PRESENTAR => self.presentar_ventana(programa, cuerpo, manijas),
            orden::TITULO => {
                let ventana = cuerpo.u32()?;
                let titulo: String = cuerpo.texto()?.chars().take(200).collect();
                self.suya(programa, ventana)?;
                if let Some(v) = self.gestor.ventana_mut(ventana) {
                    v.titulo = titulo;
                }
                self.ensuciar_ventana(ventana);
                Ok(Contestacion::default())
            }
            orden::CERRAR => {
                let ventana = cuerpo.u32()?;
                self.suya(programa, ventana)?;
                self.quitar_ventana(ventana, false);
                Ok(Contestacion::default())
            }
            orden::TEMA => {
                let mut r = Escritor::default();
                self.estilo.tema().escribir(&mut r);
                Ok(r.into())
            }
            orden::COPIAR => {
                let texto = cuerpo.texto()?;
                if texto.len() > MAX_RESPUESTA - 64 {
                    return Err(Fallo::nuevo(Error::ArgumentoInvalido, "el texto no cabe en el portapapeles"));
                }
                if let Some(c) = &self.integracion
                    && let Err(e) = c.escribir(&Mensaje::Copiar(texto.clone()).escribir())
                {
                    nv::eprintln!("escritorio: el anfitrión no recibió lo copiado: {}", e.nombre());
                }
                self.portapapeles = texto;
                Ok(Contestacion::default())
            }
            orden::PEGAR => {
                let mut r = Escritor::default();
                r.texto(&self.portapapeles);
                Ok(r.into())
            }
            orden::AVISAR => {
                let (titulo, texto) = (cuerpo.texto()?, cuerpo.texto()?);
                self.avisos.poner(&titulo, &texto, ahora());
                self.danos.todo();
                Ok(Contestacion::default())
            }
            orden::SALIR => {
                if self.cerrojo.is_some() {
                    return Err(Fallo::nuevo(Error::SinDerechos, "la sesión está bloqueada"));
                }
                // De las suyas solo se descuenta una: lo abierto desde una terminal
                // de Linux cuenta como del mismo programa.
                let tiene = self.enlaces.iter().any(|e| e.programa == programa && !self.hijas.iter().any(|h| h.id == e.ventana))
                    || self.consolas.iter().any(|c| c.0 == programa && c.1.ventana.is_some());
                match self.gestor.cuantas().saturating_sub(usize::from(tiene)) {
                    0 => self.fin = Some(None),
                    otras => self.abrir_menu(CualMenu::Confirmar(otras)),
                }
                Ok(Contestacion::default())
            }
            orden::CREAR_HIJA => self.crear_hija(programa, conexion, cuerpo, manijas),
            orden::COLOCAR => {
                let ventana = cuerpo.u32()?;
                let (x, y) = (cuerpo.i32()?, cuerpo.i32()?);
                self.suya(programa, ventana)?;
                self.ensuciar_hija(ventana);
                if let Some(h) = self.hijas.iter_mut().find(|h| h.id == ventana) {
                    (h.x, h.y) = (x.clamp(-16384, 16384), y.clamp(-16384, 16384));
                }
                self.ensuciar_hija(ventana);
                Ok(Contestacion::default())
            }
            orden::PANTALLA => {
                let m = self.pantalla.modo();
                let mut r = Escritor::default();
                let (ancho, alto) = self.pantalla.tamano();
                r.u32(ancho as u32).u32(alto as u32).u32(u32::try_from(m.milihertz()).unwrap_or(60_000));
                Ok(r.into())
            }
            orden::LUGAR => {
                let ventana = cuerpo.u32()?;
                self.suya(programa, ventana)?;
                let lugar = self.rect_hija(ventana).or_else(|| {
                    let v = self.gestor.ventana(ventana)?;
                    Some(self.gestor.cliente(v, v.marco))
                });
                let r = lugar.unwrap_or_default();
                let mut e = Escritor::default();
                e.i32(r.x).i32(r.y).u32(r.ancho.max(0) as u32).u32(r.alto.max(0) as u32);
                Ok(e.into())
            }
            orden::CURSOR => self.fijar_puntero(programa, cuerpo, manijas),
            orden::CAPTURAR => {
                let ventana = cuerpo.u32()?;
                let modo = cuerpo.u32()?;
                self.suya(programa, ventana)?;
                self.capturas.retain(|c| c.0 != ventana);
                if modo != captura::NINGUNA {
                    self.capturas.push((ventana, modo));
                }
                // Al soltarla y volverla a pedir se avisa de nuevo.
                if self.captada == Some(ventana) {
                    self.captada = None;
                    self.poner_forma(Forma::Flecha, false);
                }
                Ok(Contestacion::default())
            }
            orden::CAMBIAR => {
                let ventana = cuerpo.u32()?;
                let que = cuerpo.u32()?;
                self.suya(programa, ventana)?;
                let completa = self.gestor.ventana(ventana).is_some_and(|v| v.completa);
                match que {
                    cambio::COMPLETA if !completa => self.gestor.alternar_completa(ventana, ahora()),
                    cambio::NO_COMPLETA if completa => self.gestor.alternar_completa(ventana, ahora()),
                    cambio::MINIMIZAR => self.gestor.minimizar(ventana, ahora()),
                    cambio::ENFOCAR => self.gestor.enfocar(ventana, ahora()),
                    _ => {}
                }
                self.danos.todo();
                Ok(Contestacion::default())
            }
            orden::ARRASTRAR => {
                let ventana = cuerpo.u32()?;
                let lados = (cuerpo.u32()? & 15) as u8;
                self.suya(programa, ventana)?;
                let apretado = matches!(self.gesto, Gesto::Dentro(v) if self.raiz_de(v) == ventana);
                if apretado && let Some(v) = self.gestor.ventana(ventana) {
                    let (x, y) = self.puntero;
                    let marco = v.marco;
                    self.gesto = if lados == 0 {
                        Gesto::Mover { id: ventana, dx: x - marco.x, dy: y - marco.y, desde: (x, y), empezado: false }
                    } else {
                        Gesto::Estirar { id: ventana, lados, x, y }
                    };
                }
                Ok(Contestacion::default())
            }
            otra => Err(Fallo::nuevo(Error::NoSoportado, format!("el escritorio no tiene la orden {}", otra))),
        }
    }

    fn abierta(&mut self, _s: &mut Servidor, conexion: u64, de: Option<u64>) {
        if let Some(programa) = de.and_then(|d| self.programa_de(d)) {
            self.conexiones.push((conexion, programa));
        }
    }

    fn cerrada(&mut self, _s: &mut Servidor, conexion: u64) {
        let Some(programa) = self.programa_de(conexion) else { return };
        self.conexiones.retain(|c| c.0 != conexion);
        // Otras conexiones del mismo programa pueden ser de sus hijos, que
        // siguen vivos aunque él termine: se van solo las de esta, o todas si
        // era la última.
        let quedan = self.conexiones.iter().any(|c| c.1 == programa);
        let suyas: Vec<u32> = self
            .enlaces
            .iter()
            .filter(|e| e.conexion == conexion || (!quedan && e.programa == programa))
            .map(|e| e.ventana)
            .collect();
        for v in suyas {
            self.quitar_ventana(v, false);
        }
    }

    fn paquete(&mut self, _s: &mut Servidor, p: &Paquete) {
        if p.clave >= CLAVE_PROCESO {
            self.termino((p.clave - CLAVE_PROCESO) as u32);
        }
        // Lo demás (entrada, configuración y terminales) se lee en `vuelta`.
    }

    fn plazo(&self) -> Instante {
        // Mostrando, despierta la respuesta: no hay nada que hacer antes.
        if !self.pantalla.mostrando() && (self.animando || !self.danos.principal.vacio()) {
            return plazo_en(Duracion::CERO);
        }
        // El teclado puede pedir antes (teclas lentas, repetición propia).
        let teclado = self.teclado.proximo_plazo();
        let antes = |plazo: Instante| teclado.map_or(plazo, |t| plazo.min(t.plazo()));
        if self.pantalla.extras.is_empty() || self.pantalla.ocupado() {
            return antes(plazo_en(CADA_VISTAZO));
        }
        // Con algo por dibujar se espera a que la pantalla quede libre: si nadie avisa que
        // entró el cuadro, hasta su plazo.
        let momento = ahora();
        let resta = |h: Option<nv::tiempo::Instante>| {
            h.map_or(Duracion::CERO, |h| Duracion::desde_ns((h.como_ns().max(0) as u64).saturating_sub(momento)))
        };
        let mut plazo = CADA_VISTAZO;
        if self.pantalla.mostrando() {
            plazo = plazo.min(resta(self.pantalla.hasta()));
        }
        for (e, (_, d)) in self.pantalla.extras.iter().zip(&self.danos.otras) {
            if self.animando || !d.vacio() {
                plazo = plazo.min(resta(e.hasta()));
            }
        }
        antes(plazo_en(plazo))
    }

    fn vuelta(&mut self, s: &mut Servidor) {
        if let Some(hecho) = self.pantalla.mostrado(false) {
            self.a_la_vista(hecho);
        }
        self.atender_entrada(s);
        if self.teclado.proximo_plazo().is_some_and(|t| t.vencido()) {
            let salida = self.teclado.vencer();
            self.de_teclado(s, salida);
        }
        self.oir_a_sistema(s);
        let mut cambio = false;
        while let Some(c) = &self.cambios {
            match c.leer() {
                Ok(_) => cambio = true,
                Err(Error::DebeEsperar) => break,
                Err(e) => {
                    let _ = s.puerto.cancelar_espera(CLAVE_CONFIGURACION);
                    self.cambios = None;
                    self.aviso("Configuración", &format!("dejaron de llegar los cambios: {}", e.nombre()));
                }
            }
        }
        if cambio {
            self.aplicar_configuracion();
        }
        for clave in self.por_cancelar.drain(..) {
            let _ = s.puerto.cancelar_espera(clave);
        }
        self.atender_consolas(s);
        self.mirar_integracion(s);
        self.mirar_pantalla();
        self.oir_pantallas(s);
        let momento = ahora();
        if self.avisos.caducar(momento) {
            self.danos.todo();
        }
        self.contar_cambios();
        self.pedir_estado(s, momento);
        self.mirar_ancla(s, momento);
        self.mirar_wifi(s, momento);
        self.mirar_modem(s, momento);
        self.recibir_aplicaciones(s);
        let (cambio_bt, perdido_bt) = self.bluetooth.atender();
        if perdido_bt {
            let _ = s.puerto.cancelar_espera(CLAVE_BLUETOOTH);
        }
        if cambio_bt {
            // La barra se vuelve a armar aunque lo demás no cambie.
            self.barra_de = None;
        }
        self.rehacer_barra();
        self.mover_puntero();
        if self.fin.is_none() {
            let esperaba = self.pantalla.mostrando();
            self.cuadro();
            if !esperaba
                && self.pantalla.mostrando()
                && let Some(c) = self.pantalla.respuestas()
            {
                despertar_con(s, c, CLAVE_VIDEO);
            }
        }
        // Al final: todo lo de la vuelta puede haber dejado algo sin mandar.
        self.vaciar_consolas(s);
        nv::canal::vaciar_buzones(&s.puerto, CLAVE_SUCESOS, self.enlaces.iter_mut().map(|e| &mut e.sucesos));
        if self.fin.is_some() {
            s.terminar = true;
        }
    }
}

/// Toma la pantalla, atiende hasta que se pida salir y la devuelve. `Err` dice
/// completo por qué no se pudo o por qué se cortó.
pub fn correr(
    sesion: Sesion,
    video: Canal,
    usb: Canal,
    unida: Option<Canal>,
    bloqueo: Option<Canal>,
    integracion: Option<Canal>,
) -> Result<(), String> {
    let (estilo, atajos, problemas, avisar_ancla) = Escritorio::leer_configuracion(&sesion);
    let mut s = Servidor::nuevo("escritorio").map_err(|e| format!("no se pudo crear el puerto: {}", e.nombre()))?;
    let mut usb = usb::Cliente::nuevo(usb);
    let mut reserva = None;
    // Con `entrada`, todo teclado y puntero llega en un solo flujo.
    let de_entrada = unida.map(usb::Cliente::nuevo).and_then(|c| match c.suscribir(mascara::ENTRADA) {
        Ok(suscripcion) => Some((c, suscripcion)),
        Err(e) => {
            nv::eprintln!("escritorio: entrada no dio los avisos: {}; se usa usb", e.nombre());
            None
        }
    });
    let entrada = match de_entrada {
        Some((c, suscripcion)) => {
            reserva = Some(core::mem::replace(&mut usb, c));
            suscripcion
        }
        None => usb.suscribir(mascara::ENTRADA).map_err(|e| format!("sin teclado ni ratón: usb: SUSCRIBIR: {}", e.nombre()))?,
    };
    s.observar(entrada.canal(), CLAVE_USB, senales::LEGIBLE | senales::PAR_CERRADO)
        .map_err(|e| format!("no se pudo observar la entrada: {}", e.nombre()))?;

    let pantalla = Pantalla::tomar(video, &estilo)?;
    let (ancho, alto) = pantalla.tamano();
    let compositor =
        Compositor::nuevo(ancho, alto, &estilo).ok_or_else(|| format!("no hay memoria para componer {}×{}", ancho, alto))?;

    let cambios = sesion.configuracion.suscribir();
    let medidas = Medidas::de(&estilo, ancho, alto);
    let mut danos = DanosDelPlano::nuevos(ancho, alto);
    danos.todo();
    let mut e = Escritorio {
        sesion,
        usb,
        reserva,
        entrada,
        teclado: Teclado::con(estilo.teclado.clone()),
        pantalla,
        compositor,
        atajos,
        gestor: Gestor::nuevo(medidas),
        estilo,
        conexiones: Vec::new(),
        programas: Vec::new(),
        enlaces: Vec::new(),
        hijas: Vec::new(),
        punteros: Vec::new(),
        capturas: Vec::new(),
        captada: None,
        consolas: Vec::new(),
        por_cancelar: Vec::new(),
        siguiente_programa: 1,
        ultima_ventana: 0,
        cambios: None,
        danos,
        oye_pantallas: false,
        por_revisar: false,
        items: Vec::with_capacity(MAXIMO_VENTANAS),
        barra: Barra::default(),
        barra_de: None,
        wifi: Indicador::default(),
        modem: IndicadorModem::default(),
        menu: None,
        bluetooth: IndicadorBluetooth::default(),
        avisos: Avisos::default(),
        puntero: (ancho / 2, alto / 2),
        resto: (0, 0),
        puntero_dibujado: Rect::default(),
        forma: Forma::Flecha,
        cursor: (Vec::new(), (0, 0)),
        botones: 0,
        superior: false,
        tragadas: Vec::new(),
        preedicion: String::new(),
        cerrojo: None,
        abierta_ns: 0,
        de_sistema: None,
        gesto: Gesto::Nada,
        sobre: None,
        foco_avisado: None,
        portapapeles: String::new(),
        integracion: None,
        uso: None,
        proximo_estado: 0,
        levantado: false,
        proximo_ancla: 0,
        avisar_ancla,
        estado_pedido: None,
        ancla_pedida: None,
        aplicaciones_pedidas: None,
        midiendo: None,
        animando: false,
        fallos_al_mostrar: 0,
        fin: None,
    };
    e.sesion.sistema.0.espera = Duracion::desde_s(10);
    if let Some(l) = &mut e.sesion.linux {
        l.0.espera = ESPERA_LINUX;
    }
    for p in problemas {
        e.aviso("Configuración", &p);
    }
    match cambios {
        Ok(c) => match s.observar(&c.0, CLAVE_CONFIGURACION, senales::LEGIBLE | senales::PAR_CERRADO) {
            Ok(()) => e.cambios = Some(c),
            Err(f) => e.aviso("Configuración", &format!("los cambios no se aplicarán solos: {}", f.nombre())),
        },
        Err(f) => e.aviso("Configuración", &format!("los cambios no se aplicarán solos: {}", f)),
    }
    e.bluetooth = IndicadorBluetooth::nuevo(&e.sesion.sistema);
    if let Some(c) = e.bluetooth.canal()
        && let Err(f) = s.observar(c, CLAVE_BLUETOOTH, senales::LEGIBLE | senales::PAR_CERRADO)
    {
        e.aviso("Bluetooth", &format!("la barra no seguirá sus cambios: {}", f.nombre()));
    }
    if let Some(c) = bloqueo {
        match s.observar(&c, CLAVE_BLOQUEO, senales::LEGIBLE | senales::PAR_CERRADO) {
            Ok(()) => e.de_sistema = Some(c),
            Err(f) => e.aviso("Bloqueo", &format!("no se podrá mostrar: {}", f.nombre())),
        }
    }
    if let Some(c) = integracion {
        match s.observar(&c, CLAVE_INTEGRACION, senales::LEGIBLE | senales::PAR_CERRADO) {
            Ok(()) => e.integracion = Some(c),
            Err(f) => e.aviso("Anfitrión", &format!("sin portapapeles ni ajuste de la ventana: {}", f.nombre())),
        }
    }
    // El primer cuadro fija el modo; después ya se puede poner el cursor.
    e.rehacer_barra();
    e.cuadro();
    e.poner_forma(Forma::Flecha, true);
    e.revisar_otras(true);
    for nombre in e.estilo.al_iniciar.clone() {
        e.abrir(&mut s, &nombre);
    }

    // `atender` pide una primera conexión: una propia que nadie usa.
    let (primera, _callada) = Canal::crear().map_err(|f| format!("no se pudo crear un canal: {}", f.nombre()))?;
    let codigo = s.atender(primera, &mut e);

    for enlace in &e.enlaces {
        // Al salir ya no hay vueltas que esperen lugar.
        let _ = enlace.sucesos.canal.escribir(&Suceso::Cerrar.bytes());
    }
    let soltada = e.pantalla.soltar();
    match (e.fin.take(), soltada) {
        (Some(Some(causa)), _) => Err(causa),
        (_, Err(f)) => Err(f),
        _ if codigo != 0 => Err(format!("el bucle del escritorio terminó con {}", codigo)),
        _ => Ok(()),
    }
}
