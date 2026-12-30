//! El servicio: el bucle de conexiones, los avisos de las gráficas, la energía
//! y los eventos. Las gráficas y sus módulos se llevan en `graficas`; las
//! peticiones se atienden en `peticiones`, la pantalla en `salida` y lo demás en
//! `trabajos`. `varias` son las pantallas y gráficas además de la principal, y
//! `codecs` el video comprimido. `heredada` es la pantalla del firmware, para cuando no hay
//! ninguna gráfica.
//!
//! Todo corre en un hilo, salvo el arranque de cada gráfica, que tiene el suyo.

mod ajustes;
mod codecs;
mod alimentacion;
mod graficas;
mod heredada;
mod peticiones;
mod puerta_isp;
mod puerta_sonido;
mod salida;
mod trabajos;
mod varias;

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use administrador::{Cliente as ClienteAparatos, Suscripcion, bytes_de};
use biblioteca as nv;
use controlador::avisos::POR_APARATO;
use controlador::catalogo::Cliente as Catalogo;
use controlador::familias::video::{Suceso, Video};
use controlador::gestor::{Ajustes, Clave, Gestor, Politica};
use controlador::remoto::acpi::SinGpio;
use nv::energia::{InformeEnergia, Oyente};
use nv::interfaz::{PLAZO_INFINITO, Paquete, modo_espera, senales};
use nv::sinc::Mutex;
use nv::tiempo::{Duracion, Instante};
use nv::{Canal, Error, Memoria, Puerto, Recurso, eprintln};

use self::graficas::{Activo, Grafica, Listos, MODULOS};
use self::codecs::Codec;
use self::salida::{Salida, Superficie};
use self::varias::Puesta;
use crate::protocolo::varias::{AjustesGrafica, EventoPantalla, HEREDADA};
use crate::protocolo::{EventoVideo, evento};
use crate::{Entregas, RECURSO_ACPI, RECURSO_MEMORIA_FISICA, RECURSO_PANTALLA, RECURSO_PUERTOS};

const CLAVE_ENERGIA: u64 = 0;
/// Una gráfica terminó de arrancar.
const CLAVE_LISTOS: u64 = 1;
/// Avisos del administrador de aparatos.
const CLAVE_APARATOS: u64 = 2;
/// Las conexiones usan claves desde aquí.
const PRIMERA_CLAVE: u64 = 16;
/// Lugar en el canal de un suscriptor con avisos pendientes: solo despierta.
const CLAVE_SALIDA: u64 = 1 << 30;
/// Más el número de la gráfica: su aparato se retiró.
const BASE_RETIRO: u64 = 1 << 32;
/// Los avisos de cada gráfica: `POR_APARATO` claves por su número.
const BASE_CONTROLADOR: u64 = 1 << 40;
/// Las del gestor de las que no son funciones PCI.
const BASE_GESTOR: u64 = 1 << 50;
const NOMBRE_ENERGIA: &str = "video";
/// Cada cuánto se mira si se conectó o desconectó un monitor.
const PERIODO_CONEXION: Duracion = Duracion::desde_ms(500);
/// Con la interrupción de vsync pedida, cuánto puede tardar en llegar antes de
/// pasar a sondear.
const PLAZO_AVISO_VSYNC: Duracion = Duracion::desde_ms(200);
const PERIODO_VIGILIA_VSYNC: Duracion = Duracion::desde_ms(50);
/// Cuántas líneas de avisos se guardan para el informe.
const MAX_DIARIO: usize = 64;

/// Cómo se sabe que empezó un cuadro mientras alguien lo pida.
#[derive(Clone, Copy)]
enum Vsync {
    Quieto,
    /// Por la interrupción de pantalla; `ultimo` es cuándo llegó la anterior.
    Aviso { conector: u32, ultimo: Instante },
    /// Sin interrupción: se espera cada cuadro mirando el contador.
    Sondeo,
}

struct Conexion {
    clave: u64,
    canal: Canal,
    /// Es de `sistema`: puede fijar la energía de las gráficas y ofrecer el ISP
    /// de cámara.
    mando: bool,
    /// Con qué gráfica trabaja (`TRABAJAR_EN`); `None`: con la principal.
    grafica: Option<u32>,
    /// Su espacio en ella, si ya lo abrió: la gráfica y el cliente.
    dibujo: Option<(u32, u32)>,
    /// Los trabajos que mandó.
    trabajos: Vec<u64>,
    /// Canal de eventos y máscara.
    suscripcion: Option<(nv::canal::Buzon, u32)>,
}

pub(crate) struct Servicio {
    puerto: Puerto,
    conexiones: Vec<Conexion>,
    siguiente_clave: u64,
    aparatos: ClienteAparatos,
    avisos_aparatos: Option<Suscripcion>,
    catalogo: Option<Arc<Catalogo>>,
    memoria_fisica: Option<Recurso>,
    /// Los puertos de E/S, para las VGA.
    puertos: Option<Recurso>,
    /// El ACPI (`alimentacion`).
    acpi: Option<Recurso>,
    archivos: Arc<Vec<(String, Memoria)>>,
    principal: Option<Activo>,
    graficas: Vec<Grafica>,
    siguiente_grafica: u32,
    /// La principal que eligió la persona.
    preferida: Option<u32>,
    /// Lo fijado de la energía: se repone tras despertar o reiniciarse.
    ajustes: AjustesGrafica,
    /// Las que llegan por otros buses.
    gestor: Option<Gestor<Video>>,
    /// Lo fijado en cada pantalla por `CAMBIAR`: gráfica y conector.
    puestas: BTreeMap<(u32, u32), Puesta>,
    /// Lo que dijo cada monitor, por gráfica y conector: volver a leerlo por su cable
    /// detiene la imagen unos 50 ms. Se olvida cuando algo cambia (`avisar`).
    edids: BTreeMap<(u32, u32), Vec<u8>>,
    codecs: BTreeMap<u32, Codec>,
    siguiente_codec: u32,
    /// El canal por el que `camara` usa el ISP de una gráfica.
    puerta_isp: Option<puerta_isp::PuertaCamara>,
    /// El canal por el que `sonido` pide el audio de las gráficas.
    puerta_sonido: Option<puerta_sonido::PuertaSonido>,
    listos: Arc<Mutex<Listos>>,
    /// Avisos de gráficas que todavía arrancan: gráfica, número y paquete.
    avisos_guardados: Vec<(u32, u32, Paquete)>,
    /// Ya se eligió la primera gráfica.
    arrancado: bool,
    /// Cuándo volver a preguntarle al catálogo, si no contestó.
    revisar_lista: Option<Instante>,
    recurso_pantalla: Option<Recurso>,
    salida: Salida,
    superficies: BTreeMap<u32, Superficie>,
    siguiente_superficie: u32,
    energia: Option<Oyente>,
    cuenta_energia: InformeEnergia,
    dormido: bool,
    vsync: Vsync,
    diario: Vec<String>,
    /// El informe y las pruebas que se están entregando a trozos.
    informe: String,
    pruebas: String,
    proxima_revision: Instante,
}

/// Corre el manejador de video en el hilo que lo llama: arranca las gráficas
/// que le dé `aparatos` (conexión con el administrador) con los módulos del
/// catálogo y atiende por `canal`. Solo vuelve si el puerto del servicio falla.
/// Lo que no arranque queda dicho en el informe; cada petición que lo necesite
/// lo dice.
pub fn servir(canal: Canal, aparatos: Canal, catalogo: Option<Arc<Catalogo>>, entregas: Entregas) -> i64 {
    match Servicio::iniciar(canal, aparatos, catalogo, entregas) {
        Ok(mut s) => s.atender(),
        Err(e) => {
            eprintln!("video: no se pudo crear el puerto del servicio: {} ({:?})", e.nombre(), e);
            -(e as i64)
        }
    }
}

impl Servicio {
    fn iniciar(canal: Canal, aparatos: Canal, catalogo: Option<Arc<Catalogo>>, entregas: Entregas) -> Result<Servicio, Error> {
        let puerto = Puerto::crear()?;
        let mut recurso_pantalla = None;
        let mut memoria_fisica = None;
        let mut puertos = None;
        let mut acpi = None;
        for (nombre, recurso) in entregas.recursos {
            match nombre.as_str() {
                RECURSO_PANTALLA => recurso_pantalla = Some(recurso),
                RECURSO_MEMORIA_FISICA => memoria_fisica = Some(recurso),
                RECURSO_PUERTOS => puertos = Some(recurso),
                RECURSO_ACPI => acpi = Some(recurso),
                _ => eprintln!("video: recurso inicial desconocido «{}»", nombre),
            }
        }
        let mut s = Servicio {
            puerto,
            conexiones: Vec::new(),
            siguiente_clave: PRIMERA_CLAVE,
            aparatos: ClienteAparatos::nuevo(aparatos),
            avisos_aparatos: None,
            catalogo,
            memoria_fisica,
            puertos,
            acpi,
            archivos: Arc::new(entregas.archivos),
            principal: None,
            graficas: Vec::new(),
            siguiente_grafica: 0,
            preferida: None,
            ajustes: AjustesGrafica::default(),
            gestor: None,
            puestas: BTreeMap::new(),
            edids: BTreeMap::new(),
            codecs: BTreeMap::new(),
            siguiente_codec: 1,
            puerta_isp: None,
            puerta_sonido: None,
            listos: Arc::new(Mutex::new(Vec::new())),
            avisos_guardados: Vec::new(),
            arrancado: false,
            revisar_lista: None,
            recurso_pantalla,
            salida: Salida::default(),
            superficies: BTreeMap::new(),
            siguiente_superficie: 1,
            energia: None,
            cuenta_energia: InformeEnergia::default(),
            dormido: false,
            vsync: Vsync::Quieto,
            diario: Vec::new(),
            informe: String::new(),
            pruebas: String::new(),
            proxima_revision: Instante::ahora(),
        };
        s.preparar_gestor();
        s.arrancar_graficas();
        s.descubrir_otros_buses();
        s.oir_energia();
        s.mirar_conectores();
        // El firmware deja la imagen sin audio: se enciende en la salida que
        // ya está a la vista.
        s.encender_audio();
        // La primera es la de quien levantó el servicio.
        s.agregar_conexion(canal, true)?;
        Ok(s)
    }

    /// El gestor de las gráficas que llegan por otros buses. Sin él las PCI
    /// siguen igual.
    fn preparar_gestor(&mut self) {
        let Some(catalogo) = self.catalogo.clone() else { return };
        let administrador = match self.aparatos.conectar() {
            Ok(a) => a,
            Err(e) => {
                self.anotar(format!("no se verán las pantallas por USB: CONECTAR del administrador: {} ({:?})", e.nombre(), e));
                return;
            }
        };
        let ajustes = Ajustes {
            servicio: "video",
            que: "pantalla",
            base: BASE_GESTOR,
            politica: Politica::CRECIENTE,
            gpio: Arc::new(SinGpio),
            vecino_propio: None,
            entregar: None,
        };
        match Gestor::nuevo(ajustes, &self.puerto, Some(administrador), Some(catalogo), &MODULOS) {
            Ok(g) => self.gestor = Some(g),
            Err(e) => self.anotar(format!("no se verán las pantallas por USB: ManijaDuplicar del puerto: {} ({:?})", e.nombre(), e)),
        }
    }

    fn anotar(&mut self, linea: String) {
        eprintln!("video: {}", linea);
        self.guardar(linea);
    }

    /// Queda en el informe sin salir por la consola.
    fn guardar(&mut self, linea: String) {
        if self.diario.len() >= MAX_DIARIO {
            self.diario.remove(0);
        }
        self.diario.push(linea);
    }

    /// Lo que contó un controlador: solo un fallo sale por la consola.
    fn anotar_nota(&mut self, nota: String) {
        if nota.starts_with("FALLO") { self.anotar(nota) } else { self.guardar(nota) }
    }

    fn oir_energia(&mut self) {
        match nv::energia::oyente(NOMBRE_ENERGIA) {
            Ok(o) => match self.puerto.observar(o.evento(), CLAVE_ENERGIA, senales::SENALADO, modo_espera::NIVEL) {
                Ok(()) => {
                    self.cuenta_energia.suscrito = 1;
                    self.energia = Some(o);
                }
                Err(e) => self.anotar(format!("FALLO energía: no se pueden observar sus eventos: {:?} ({})", e, e.nombre())),
            },
            Err(e) => self.anotar(format!("FALLO energía: sin oyente: {:?} ({}); no sabrá cuándo reanudar", e, e.nombre())),
        }
    }

    fn agregar_conexion(&mut self, canal: Canal, mando: bool) -> Result<(), Error> {
        let clave = self.siguiente_clave;
        self.puerto.observar(&canal, clave, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL)?;
        self.siguiente_clave += 1;
        self.conexiones.push(Conexion { clave, canal, mando, grafica: None, dibujo: None, trabajos: Vec::new(), suscripcion: None });
        Ok(())
    }

    /// Suelta todo lo de una conexión cerrada.
    fn cerrar_conexion(&mut self, clave: u64) {
        let Some(i) = self.conexiones.iter().position(|c| c.clave == clave) else { return };
        if self.salida.es_de(clave) {
            self.liberar_pantalla();
        }
        let conexion = self.conexiones.remove(i);
        let _ = self.puerto.cancelar_espera(clave);
        if let Some((grafica, id)) = conexion.dibujo {
            self.cerrar_dibujo(grafica, id);
        }
        self.cerrar_codecs(clave);
        self.terminar_aceleracion();
        // La memoria que la pantalla todavía lea no se devuelve.
        let otras: Vec<u32> = self.en_marcha();
        let quieto = self.terminar_cambio().and_then(|()| otras.into_iter().try_for_each(|g| self.terminar_en(g)));
        match quieto {
            Ok(()) => {
                let suyas: Vec<u32> = self.superficies.iter().filter(|(_, s)| s.duena == clave).map(|(id, _)| *id).collect();
                for id in suyas {
                    if let Err(f) = self.quitar_superficie(id) {
                        self.anotar(format!("FALLO al soltar la superficie {}: {}", id, f.texto));
                    }
                }
            }
            Err(f) => self.anotar(format!("FALLO al cerrar una conexión, sus superficies se conservan: {}", f.texto)),
        }
        self.adoptar();
    }

    fn atender(&mut self) -> i64 {
        loop {
            self.ajustar_vsync();
            let plazo = if matches!(self.vsync, Vsync::Sondeo) {
                Instante::ahora().plazo()
            } else if matches!(self.vsync, Vsync::Aviso { .. }) {
                Instante::ahora().mas(PERIODO_VIGILIA_VSYNC).plazo()
            } else if self.suscritos(evento::CONEXION | evento::PANTALLAS) || self.salida.duena.is_some() {
                self.proxima_revision.plazo()
            } else {
                PLAZO_INFINITO
            };
            let pendientes = self.graficas.iter().filter_map(|g| g.proximo).chain(self.revisar_lista).map(Instante::plazo).min();
            let gestor = self.gestor.as_ref().map(Gestor::proximo_plazo).filter(|p| *p != i64::MAX).map(|p| Instante::desde_ns(p).plazo());
            let pendientes = pendientes.into_iter().chain(gestor).min();
            let plazo = match pendientes {
                Some(p) if !self.dormido => plazo.min(p),
                _ => plazo,
            };
            let de_sonido = self.puerta_sonido.as_mut().and_then(|p| p.avisos.as_mut());
            let buzones = self.conexiones.iter_mut().filter_map(|c| c.suscripcion.as_mut().map(|s| &mut s.0)).chain(de_sonido);
            nv::canal::vaciar_buzones(&self.puerto, CLAVE_SALIDA, buzones);
            match self.puerto.esperar_varios(64, plazo) {
                Ok(paquetes) => {
                    for p in &paquetes {
                        self.atender_paquete(p);
                    }
                }
                Err(Error::PlazoVencido) | Err(Error::Interrumpido) => {}
                Err(e) => {
                    eprintln!("video: PuertoEsperar falló: {} ({:?}); el servicio termina", e.nombre(), e);
                    return -(e as i64);
                }
            }
            if matches!(self.vsync, Vsync::Sondeo) {
                self.sondear_vsync();
            }
            self.reintentar_graficas();
            if let Some(g) = &mut self.gestor {
                let cambios = g.vencer();
                self.aplicar_gestor(cambios);
            }
            if Instante::ahora() >= self.proxima_revision {
                self.proxima_revision = Instante::ahora().mas(PERIODO_CONEXION);
                if !self.dormido {
                    self.revisar_conectores();
                    self.revisar_otras();
                    self.vigilar_motores();
                    self.vigilar_otras();
                    // Al conectar un monitor no todas avisan.
                    self.adoptar();
                }
            }
            if !self.dormido {
                self.avisar_sonido();
            }
        }
    }

    fn atender_paquete(&mut self, p: &Paquete) {
        match self.gestor.as_ref().map_or(Clave::Ajena, |g| g.clave(p.clave)) {
            Clave::Aviso { id, numero } => {
                if let Some(id) = self.id_de_gestion(id) {
                    self.atender_controlador(id, numero, p);
                }
                return;
            }
            Clave::Propia => {
                let cambios = self.gestor.as_mut().map(|g| g.atender(p.clave)).unwrap_or_default();
                self.aplicar_gestor(cambios);
                return;
            }
            Clave::Ajena => {}
        }
        match p.clave {
            CLAVE_ENERGIA => self.atender_energia(),
            CLAVE_LISTOS => self.atender_listos(),
            CLAVE_APARATOS => self.atender_aparatos(),
            BASE_CONTROLADOR.. => {
                let desde = p.clave - BASE_CONTROLADOR;
                let por = u64::from(POR_APARATO);
                self.atender_controlador((desde / por) as u32, (desde % por) as u32, p);
            }
            BASE_RETIRO.. => self.atender_retiro((p.clave - BASE_RETIRO) as u32),
            // Hay lugar en el canal de un suscriptor: lo usa `vaciar_buzones`.
            CLAVE_SALIDA.. => {}
            clave if self.puerta_isp.as_ref().is_some_and(|p| p.clave == clave) => self.atender_puerta_isp(),
            clave if self.puerta_sonido.as_ref().is_some_and(|p| p.clave == clave) => self.atender_puerta_sonido(),
            clave => self.atender_conexion(clave),
        }
    }

    /// Lo que pasó en la gráfica principal.
    fn atender_sucesos(&mut self, sucesos: Vec<Suceso>) {
        let principal = self.id_principal().unwrap_or(HEREDADA);
        for suceso in sucesos {
            match suceso {
                Suceso::Conectores => self.revisar_conectores(),
                Suceso::Vsync { conector, instante } => {
                    if matches!(self.vsync, Vsync::Aviso { conector: c, .. } if c == conector) {
                        self.vsync = Vsync::Aviso { conector, ultimo: Instante::desde_ns(instante) };
                        self.avisar(evento::VSYNC, 0, instante as u64);
                    }
                    self.avisar_cuadro(principal, conector, instante);
                }
                Suceso::Recuperado { perdio_memoria } => {
                    self.reponer_ajustes(principal);
                    if perdio_memoria {
                        self.olvidar_espacios(principal);
                        self.reponer_pantalla();
                        self.reponer_puestas(principal);
                        self.avisar(evento::RECUPERADO, 1, 0);
                    }
                    self.avisar_pantalla(evento::RECUPERADA, principal, u32::MAX, u64::from(perdio_memoria), 0);
                }
                Suceso::Entro { conector, marca, instante } => {
                    self.avisar_pantalla(evento::ENTRO, principal, conector, marca, instante);
                }
                Suceso::Aviso(texto) => self.anotar(texto),
            }
        }
    }

    /// Lo que pasó en otra gráfica.
    fn atender_sucesos_de(&mut self, id: u32, sucesos: Vec<Suceso>) {
        for suceso in sucesos {
            match suceso {
                Suceso::Conectores => {
                    self.revisar_otras();
                    // Puede ser la primera con un monitor.
                    self.adoptar();
                }
                Suceso::Vsync { conector, instante } => self.avisar_cuadro(id, conector, instante),
                Suceso::Entro { conector, marca, instante } => self.avisar_pantalla(evento::ENTRO, id, conector, marca, instante),
                Suceso::Recuperado { perdio_memoria } => {
                    self.reponer_ajustes(id);
                    if perdio_memoria {
                        self.olvidar_espacios(id);
                        self.reponer_puestas(id);
                    }
                    self.avisar_pantalla(evento::RECUPERADA, id, u32::MAX, u64::from(perdio_memoria), 0);
                }
                Suceso::Aviso(texto) => self.anotar(texto),
            }
        }
    }

    /// Los espacios y los códecs de los clientes en una gráfica ya no están.
    fn olvidar_espacios(&mut self, grafica: u32) {
        for c in self.conexiones.iter_mut().filter(|c| c.dibujo.is_some_and(|d| d.0 == grafica)) {
            c.dibujo = None;
            c.trabajos.clear();
        }
        self.codecs.retain(|_, c| c.grafica != grafica);
    }

    /// Pide o quita la interrupción de vsync según quién la espere; si no
    /// llega, se pasa a sondear.
    fn ajustar_vsync(&mut self) {
        let quiere = self.suscritos(evento::VSYNC) && !self.dormido && !self.salida_apagada();
        let conector = if quiere { self.salida_actual().map(|e| e.conector) } else { None };
        let antes = self.vsync;
        let Ok(c) = self.controlador() else { return };
        let mut fallo = None;
        let nuevo = match (conector, antes) {
            (None, Vsync::Aviso { conector, .. }) => {
                // Si la salida ya no está, no queda nada que quitar.
                let _ = c.avisar_vsync(conector, false);
                Vsync::Quieto
            }
            (None, _) => Vsync::Quieto,
            (Some(n), Vsync::Aviso { conector, ultimo }) if n == conector => {
                if ultimo.transcurrido() > PLAZO_AVISO_VSYNC {
                    let _ = c.avisar_vsync(conector, false);
                    fallo = Some(String::from("la interrupción de vsync no llega: se sondea cada cuadro"));
                    Vsync::Sondeo
                } else {
                    return;
                }
            }
            (Some(_), Vsync::Sondeo) => return,
            (Some(conector), _) => match c.avisar_vsync(conector, true) {
                Ok(true) => Vsync::Aviso { conector, ultimo: Instante::ahora() },
                Ok(false) => Vsync::Sondeo,
                Err(f) => {
                    fallo = Some(format!("al pedir la interrupción de vsync: {}", f));
                    Vsync::Sondeo
                }
            },
        };
        self.vsync = nuevo;
        if let Some(f) = fallo {
            self.anotar(f);
        }
    }

    /// La programación de la pantalla cambió: la interrupción se pide de nuevo.
    fn rearmar_vsync(&mut self) {
        self.vsync = Vsync::Quieto;
    }

    /// Que la gráfica recupere los motores que dejaron de avanzar.
    fn vigilar_motores(&mut self) {
        let Ok(c) = self.controlador() else { return };
        let sucesos = c.vigilar();
        self.atender_sucesos(sucesos);
        self.revisar_ausencia();
    }

    fn suscritos(&self, tipo: u32) -> bool {
        self.conexiones.iter().any(|c| c.suscripcion.as_ref().is_some_and(|s| s.1 & tipo != 0))
    }

    /// Manda un evento a quien lo pidió; a quien va lento se le guarda, salvo el
    /// vsync, que lo repone el siguiente.
    fn avisar(&mut self, tipo: u32, a: u32, b: u64) {
        if tipo == evento::CONEXION {
            self.edids.clear();
        }
        let e = EventoVideo { tipo, a, b };
        for c in &mut self.conexiones {
            let Some((buzon, mascara)) = &mut c.suscripcion else { continue };
            if *mascara & tipo == 0 {
                continue;
            }
            let enviado = if tipo == evento::VSYNC {
                if buzon.pendiente() { Ok(()) } else { buzon.canal.escribir(bytes_de(&e)) }
            } else {
                buzon.enviar(bytes_de(&e))
            };
            if enviado == Err(Error::ParCerrado) {
                c.suscripcion = None;
            }
        }
    }

    /// Un evento de `evento::DE_PANTALLA`.
    fn avisar_pantalla(&mut self, tipo: u32, grafica: u32, conector: u32, dato: u64, instante: i64) {
        let e = EventoPantalla { tipo, grafica, conector, _relleno: 0, dato, instante };
        for c in &mut self.conexiones {
            let Some((buzon, mascara)) = &mut c.suscripcion else { continue };
            if *mascara & tipo != 0 && buzon.enviar(bytes_de(&e)) == Err(Error::ParCerrado) {
                c.suscripcion = None;
            }
        }
    }

    fn sondear_vsync(&mut self) {
        match self.esperar_vsync() {
            Ok(instante) => self.avisar(evento::VSYNC, 0, instante as u64),
            Err(e) => {
                self.anotar(format!("FALLO vsync: {}; se dejan de avisar", e.texto));
                for c in &mut self.conexiones {
                    if let Some(s) = c.suscripcion.as_mut() {
                        s.1 &= !evento::VSYNC;
                    }
                }
            }
        }
    }

    fn atender_energia(&mut self) {
        let mascara = match &self.energia {
            Some(o) => o.leer(),
            None => return,
        };
        if mascara & nv::energia::SUSPENDIENDO != 0 {
            self.cuenta_energia.suspensiones += 1;
            self.suspender();
            if let Some(o) = &self.energia {
                o.confirmar();
            }
        }
        if mascara & nv::energia::REANUDADO != 0 {
            self.cuenta_energia.reanudaciones += 1;
            self.reanudar();
            self.despertar_puerta_sonido();
        }
    }

    fn suspender(&mut self) {
        self.dormido = true;
        self.rearmar_vsync();
        self.terminar_aceleracion();
        self.apagar_audio();
        self.dormir_puerta_isp();
        self.dormir_puerta_sonido();
        if let Ok(c) = self.controlador() {
            let notas = c.suspender();
            notas.into_iter().for_each(|n| self.anotar_nota(n));
        }
        self.suspender_otras();
        if let Some(g) = &mut self.gestor {
            g.dormir();
            g.dormidos();
        }
    }

    /// Al volver de dormir la memoria de video se conserva; tras hibernar se
    /// perdió, y con ella los espacios de los clientes y lo que hubiera en las
    /// superficies.
    fn reanudar(&mut self) {
        self.dormido = false;
        // Dormida pudieron cambiarle el monitor.
        self.edids.clear();
        if let Some(g) = &mut self.gestor {
            g.despertar();
        }
        self.reanudar_otras();
        self.reponer_otras();
        let hecho = match self.controlador() {
            Ok(c) => c.reanudar(),
            Err(_) => return,
        };
        let r = match hecho {
            Ok(r) => r,
            Err(f) => {
                self.cuenta_energia.fallidos += 1;
                self.perder_principal(&format!("al reanudar: {}", f));
                return;
            }
        };
        let mut bien = !r.notas.iter().any(|n| n.starts_with("FALLO"));
        r.notas.into_iter().for_each(|n| self.anotar_nota(n));
        let principal = self.id_principal().unwrap_or(HEREDADA);
        if r.retomado {
            self.olvidar_espacios(principal);
        }
        bien &= self.reponer_pantalla();
        self.reponer_puestas(principal);
        for id in self.en_marcha() {
            self.reponer_ajustes(id);
        }
        if bien {
            self.cuenta_energia.retomados += 1;
        } else {
            self.cuenta_energia.fallidos += 1;
        }
        self.avisar(evento::RECUPERADO, u32::from(r.retomado), 0);
        self.adoptar();
    }

    fn atender_conexion(&mut self, clave: u64) {
        loop {
            let Some(i) = self.conexiones.iter().position(|c| c.clave == clave) else { return };
            let peticion = match self.conexiones[i].canal.leer_peticion() {
                Ok(p) => p,
                Err(Error::DebeEsperar) => return,
                Err(Error::FormatoInvalido) => continue,
                Err(Error::ParCerrado) => {
                    self.cerrar_conexion(clave);
                    return;
                }
                Err(e) => {
                    eprintln!("video: no se pudo leer una petición: {} ({:?}); se cierra la conexión", e.nombre(), e);
                    self.cerrar_conexion(clave);
                    return;
                }
            };
            self.atender_peticion(clave, peticion);
        }
    }
}
