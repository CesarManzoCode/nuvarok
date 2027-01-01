//! El bucle del escritorio: atiende a los programas (contrato
//! `entorno::ventanas`), la entrada del USB y la configuración, y compone y
//! muestra lo que cambió. Nunca espera a un programa que no lee.

mod acciones;
mod ajustes;
mod barra;
mod control;
mod cuadros;
mod efectos;
mod entrada;
mod mando;
mod menus;
mod ordenes;
mod programas;
mod sistema;
mod ventanas;
mod widgets;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use biblioteca as nv;
use aspecto::Recursos;
use dibujo::Rect;
use entorno::ajustes::Ajustes;
use entorno::codec::{Escritor, Lector};
use entorno::configuracion::Cambios;
use entorno::integracion::Mensaje;
use entorno::llamar::{Fallo, MAX_RESPUESTA, Pendiente, R};
use entorno::servidor::{Atender, Contestacion, Servidor};
use entorno::ventanas::{Suceso, captura, orden};
use entorno::Sesion;
use nv::canal::ManijaRecibida;
use nv::interfaz::{Instante, Paquete, modo_espera, senales};
use nv::medir::vuelta;
use nv::tiempo::{Duracion, plazo_en};
use nv::{Canal, Error, Memoria, Proceso};
use teclado::Teclado;
use usb::mascara;
use crate::atajos::Atajos;
use crate::capas::Capas;
use crate::compositor::Compositor;
use crate::consola::Consola;
use crate::cursor::Forma;
use crate::dano::DanosDelPlano;
use crate::estilo::Estilo;
use crate::gestor::{Contenido, Gestor, Item, Medidas};
use crate::medida::{EnVuelo, Medida, Vuelta};
use crate::indicador_bluetooth::Indicador as IndicadorBluetooth;
use crate::paneles::{Avisos, Menu};
use crate::indicador_modem::IndicadorModem;
use crate::indicador_wifi::Indicador;
use crate::pantalla::Pantalla;
use crate::cerrojo::Cerrojo;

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
/// Lo que avisa el hilo de las barras.
const CLAVE_DATOS: u64 = 14;
/// Los gestos del panel táctil.
const CLAVE_GESTOS: u64 = 40;
/// Lugar en el canal de quien oye los sucesos: solo despierta.
const CLAVE_SUSCRITOS: u64 = 41;
/// Lo que avisa el hilo de los fondos.
const CLAVE_FONDO: u64 = 60;
/// Las órdenes sin ventana, a partir de esta.
const CLAVE_ORDEN: u64 = 0x40_0000;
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

/// Lo que `linux` tarda en contestar es lo que tarda el medio; si muere, se sabe
/// porque su canal se cierra.
const ESPERA_LINUX: Duracion = Duracion::desde_s(3600);
const SIN_APLICACIONES: &str = "No se pudieron ver las aplicaciones de Linux";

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

/// Los archivos de configuración que deciden lo que cuesta un cuadro.
const A_LA_VISTA: [&str; 10] = [
    "animaciones.txt",
    "aspecto.txt",
    "barra.txt",
    "efectos.txt",
    "escritorio.txt",
    "fondo.txt",
    "paneles.txt",
    "pantalla.txt",
    "ventanas.txt",
    "widgets.txt",
];

/// Lo que el ratón hace en una barra o en un panel; los botones, `usb::boton::*`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SucesoDeCapa {
    Mover,
    Apretar(u32),
    Soltar(u32),
    Rueda(i32),
    Salir,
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
    /// Todo lo que rige, tal como lo da el servicio.
    ajustes: Ajustes,
    /// Las letras, imágenes, curvas y fotogramas con que se pinta.
    recursos: Recursos,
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
    /// Todo lo que no es una ventana: barras, paneles, avisos, widgets y bloqueo.
    capas: Capas,
    efectos: efectos::DeEfectos,
    barras: barra::Barras,
    paneles: menus::Paneles,
    ordenes: ordenes::Ordenes,
    mando: mando::Mando,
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
    proximo_estado: u64,
    proximo_ancla: u64,
    /// `ancla.aviso` de la configuración leída (`None`: se pregunta cada vez).
    avisar_ancla: Option<bool>,
    /// Lo pedido a `sistema` y a `ancla`, por contestar.
    estado_pedido: Option<Pendiente>,
    ancla_pedida: Option<Pendiente>,
    /// Las aplicaciones de Linux pedidas para el menú, y si el puerto ya despierta con
    /// ellas.
    aplicaciones_pedidas: Option<(Pendiente, bool)>,
    /// El cuadro enviado a mostrar, si se mide, y cuándo quedó a la vista el anterior.
    midiendo: Option<EnVuelo>,
    ultimo_a_la_vista: i64,
    medida: Medida,
    animando: bool,
    fallos_al_mostrar: u32,
    /// Si hay que terminar, por qué (`None`: se pidió salir).
    fin: Option<Option<String>>,
}

impl Escritorio {
    /// En cada medición nueva, dice las ventanas que ya había y con qué configuración se
    /// ve todo.
    fn decir_lo_que_hay(&mut self) {
        let sesion = nv::medir::sesion();
        if core::mem::replace(&mut self.medida.sesion, sesion) == sesion || sesion == 0 {
            return;
        }
        for v in self.gestor.ventanas() {
            nv::medir::anotar(nv::medir::nota::VENTANA, u64::from(v.id), v.titulo.as_bytes());
        }
        self.decir_configuracion();
    }

    /// Lo configurado de lo que se ve, si se mide.
    fn decir_configuracion(&self) {
        if !nv::medir::activa() {
            return;
        }
        let fabrica = configuracion::esquema::fabrica();
        for (clave, valor) in self.ajustes.todas() {
            if configuracion::esquema::archivo_de(clave).is_some_and(|a| A_LA_VISTA.contains(&a)) {
                let cambiada = fabrica.get(clave).is_none_or(|f| f != valor);
                let texto = format!("{} = {}", clave, valor);
                nv::medir::anotar(nv::medir::nota::CONFIGURACION, u64::from(cambiada), texto.as_bytes());
            }
        }
    }

    fn poner_portapapeles(&mut self, texto: String) {
        if let Some(c) = &self.integracion
            && let Err(e) = c.escribir(&Mensaje::Copiar(texto.clone()).escribir())
        {
            nv::eprintln!("escritorio: el anfitrión no recibió lo copiado: {}", e.nombre());
        }
        self.portapapeles = texto;
    }

    fn aviso(&mut self, titulo: &str, cuerpo: &str) {
        nv::eprintln!("escritorio: {}: {}", titulo, cuerpo);
        self.avisos.poner(titulo, cuerpo, ahora());
    }
}

impl Atender for Escritorio {
    fn peticion(
        &mut self,
        s: &mut Servidor,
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
            orden::PRESENTAR => {
                let desde = nv::medir::ahora();
                let ventana = Lector(cuerpo.0).u32()?;
                let r = self.presentar_ventana(programa, cuerpo, manijas);
                self.medida.presento(ventana, desde);
                r
            }
            orden::TITULO => {
                let ventana = cuerpo.u32()?;
                let titulo: String = cuerpo.texto()?.chars().take(200).collect();
                self.suya(programa, ventana)?;
                self.gestor.poner_titulo(ventana, titulo);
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
                self.poner_portapapeles(texto);
                Ok(Contestacion::default())
            }
            orden::PEGAR => {
                let mut r = Escritor::default();
                r.texto(&self.portapapeles);
                Ok(r.into())
            }
            orden::AVISAR => self.atender_avisar(programa, cuerpo, manijas),
            orden::QUITAR_AVISO => {
                self.avisos.quitar(cuerpo.u32()?, programa);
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
                self.pedir_cambio(ventana, que);
                Ok(Contestacion::default())
            }
            orden::ARRASTRAR => {
                let ventana = cuerpo.u32()?;
                let lados = (cuerpo.u32()? & 15) as u8;
                self.suya(programa, ventana)?;
                let apretado = matches!(self.gesto, Gesto::Dentro(v) if self.raiz_de(v) == ventana);
                if apretado {
                    self.mando.con_proporcion = false;
                    self.agarrar(ventana, (lados != 0).then_some(lados));
                }
                Ok(Contestacion::default())
            }
            orden::IDENTIFICAR..=orden::PEDIR_ATAJOS => self.orden_de_control(s, programa, conexion, operacion, cuerpo, manijas),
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
        self.mando.respuestas.retain(|r| r.0 != conexion);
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
        if p.clave == CLAVE_USB {
            self.actividad();
        }
        // Lo demás (entrada, configuración y terminales) se lee en `vuelta`.
    }

    fn plazo(&self) -> Instante {
        // Mostrando, despierta la respuesta: no hay nada que hacer antes.
        let apagada = self.pantalla.apagada();
        if !apagada
            && !self.pantalla.mostrando()
            && (self.animando || !self.danos.principal.vacio() || self.barras_en_marcha())
        {
            return plazo_en(Duracion::CERO);
        }
        // El teclado puede pedir antes (teclas lentas, repetición propia).
        let teclado = self.teclado.proximo_plazo();
        let paneles = self.plazo_de_paneles().map(|t| plazo_en(Duracion::desde_ns(t.saturating_sub(ahora()))));
        // Con un cuadro en camino y una sola pantalla, los efectos esperan a que entre.
        let dibuja = !apagada && !(self.pantalla.mostrando() && self.pantalla.extras.is_empty());
        let efectos = dibuja.then(|| self.efectos.plazo(ahora())).flatten().map(|t| plazo_en(Duracion::desde_ns(t.saturating_sub(ahora()))));
        let mando = self.plazo_de_mando().map(|t| plazo_en(Duracion::desde_ns(t.saturating_sub(ahora()))));
        let antes = |plazo: Instante| {
            let plazo = [paneles, efectos, mando].into_iter().flatten().fold(plazo, |a, t| a.min(t));
            teclado.map_or(plazo, |t| plazo.min(t.plazo()))
        };
        let sin_aviso = !self.pantalla.con_aviso() || !self.pantalla.mostrando();
        if apagada || (self.pantalla.extras.is_empty() && sin_aviso) || self.pantalla.ocupado() {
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
            if self.animando || self.efectos.sigue || !d.vacio() {
                plazo = plazo.min(resta(e.hasta()));
            }
        }
        antes(plazo_en(plazo))
    }

    fn vuelta(&mut self, s: &mut Servidor) {
        let mut medida = Vuelta::empezar();
        if let Some(hecho) = self.pantalla.mostrado(false) {
            self.a_la_vista(hecho);
        }
        self.decir_lo_que_hay();
        medida.parte(vuelta::PANTALLAS);
        self.atender_entrada(s);
        if self.teclado.proximo_plazo().is_some_and(|t| t.vencido()) {
            let salida = self.teclado.vencer();
            self.de_teclado(s, salida);
        }
        medida.parte(vuelta::ENTRADA);
        self.oir_a_sistema(s);
        self.mirar_bloqueo(s);
        medida.parte(vuelta::MANDO);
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
            self.rehacer(s);
        }
        for clave in self.por_cancelar.drain(..) {
            let _ = s.puerto.cancelar_espera(clave);
        }
        medida.parte(vuelta::CONFIGURACION);
        // Lo de `[terminal]` en las consolas, nuevas o con la configuración cambiada.
        for i in 0..self.consolas.len() {
            if self.consolas[i].1.vestir(&self.ajustes) {
                self.pintar_consola(i);
            }
        }
        self.atender_consolas(s);
        medida.parte(vuelta::CONSOLAS);
        self.mirar_integracion(s);
        self.mirar_pantalla();
        self.oir_pantallas(s);
        medida.parte(vuelta::PANTALLAS);
        let momento = ahora();
        self.mando_al_dia(s);
        self.contar_cambios();
        self.recibir_aplicaciones(s);
        self.atender_ordenes(s);
        medida.parte(vuelta::MANDO);
        let antes = self.danos.principal.desde();
        self.barras_al_dia(s, momento);
        self.medida.barras |= antes == 0 && self.danos.principal.desde() != 0;
        medida.parte(vuelta::BARRAS);
        self.efectos_al_dia(s, momento);
        self.llevar_puntero(momento);
        medida.parte(vuelta::EFECTOS);
        self.paneles_al_dia(s);
        medida.parte(vuelta::PANELES);
        if self.fin.is_none() {
            let esperaba = self.pantalla.mostrando();
            if !esperaba && !self.pantalla.apagada() {
                self.adornos_al_dia();
            }
            medida.parte(vuelta::ADORNOS);
            self.cuadro();
            medida.parte(vuelta::CUADRO);
            if !esperaba
                && self.pantalla.mostrando()
                && let Some(c) = self.pantalla.respuestas()
            {
                despertar_con(s, c, CLAVE_VIDEO);
            }
        }
        // Al final: todo lo de la vuelta puede haber dejado algo sin mandar.
        self.vaciar_consolas(s);
        self.vaciar_suscritos(s);
        nv::canal::vaciar_buzones(&s.puerto, CLAVE_SUCESOS, self.enlaces.iter_mut().map(|e| &mut e.sucesos));
        medida.parte(vuelta::AVISOS);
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
    let (ajustes, estilo, atajos, mut problemas, avisar_ancla) = Escritorio::leer_configuracion(&sesion);
    let mut recursos = aspecto::abrir_recursos(&sesion).map_err(|e| format!("sin acceso a los archivos: {}", e.nombre()))?;
    recursos.cargar(&ajustes);
    problemas.extend(recursos.problemas());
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
        ajustes,
        recursos,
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
        capas: Capas::default(),
        efectos: Default::default(),
        barras: Default::default(),
        paneles: Default::default(),
        ordenes: Default::default(),
        mando: Default::default(),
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
        proximo_estado: 0,
        proximo_ancla: 0,
        avisar_ancla,
        estado_pedido: None,
        ancla_pedida: None,
        aplicaciones_pedidas: None,
        midiendo: None,
        ultimo_a_la_vista: 0,
        medida: Medida::default(),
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
    e.configurar_ventanas();
    e.configurar_barras();
    e.barras_al_dia(&mut s, ahora());
    e.paneles_vestir();
    e.configurar_mando(&mut s);
    e.cuadro();
    e.vestir_puntero();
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
