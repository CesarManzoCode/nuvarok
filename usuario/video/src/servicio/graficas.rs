//! Qué gráficas hay y quién las maneja: el módulo de cada una se pide y se
//! arranca en un hilo aparte; una es la principal, la de la pantalla que sigue el
//! núcleo, y las demás se usan por su número (`varias`).
//!
//! Las que son funciones PCI las lleva este archivo, porque reciben el firmware
//! entregado y la memoria física. Las de cualquier otro bus (una pantalla por
//! USB) las lleva el gestor común de aparatos.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use administrador::{EntradaAparato, EventoAparato, RESINCRONIZADO, leer};
use biblioteca as nv;
use controlador::cargador::{Cargado, Modulos};
use controlador::gestor::{Cambio, Nuevo};
use controlador::catalogo::Cliente as Catalogo;
use controlador::familias::video::{ControladorVideo, Video};
use controlador::modulo::{Diario, Familia};
use controlador::remoto::gpio::PorAdministrador;
use controlador::{AparatoModulo, Avisos, Candidato, Causa, Con, Contexto, Fallo, Firmware, FuenteFirmware, Identidad};
use nv::interfaz::{Paquete, evento_aparato, modo_espera, senales};
use nv::tiempo::{Duracion, Instante};
use nv::{Aparato, Error, Manija, Memoria, Recurso, eprintln};

use super::alimentacion::{self, Corte};
use super::heredada::Heredada;
use super::{BASE_CONTROLADOR, BASE_RETIRO, CLAVE_APARATOS, CLAVE_LISTOS, POR_APARATO, Servicio};
use crate::protocolo::evento;
use crate::protocolo::varias::{HEREDADA, estado_grafica};
use crate::{PREFIJO_MICROCODIGO, PUERTOS_DEL_MODULO, RECURSO_MEMORIA_FISICA, SUFIJO_MICROCODIGO};

/// Los módulos cargados en este proceso.
pub static MODULOS: Modulos = Modulos::nuevos();
/// Pila del hilo que arranca una gráfica: la de un programa.
const PILA_ARRANQUE: usize = 1 << 20;
/// Cuánto se espera a las gráficas antes de atender con lo que haya: menos de
/// lo que un cliente espera su primera respuesta.
const ESPERA_ARRANQUE: Duracion = Duracion::desde_s(10);
/// Tras perder una gráfica, cuándo se vuelve a pedir y cuántas veces.
const REINTENTO: Duracion = Duracion::desde_s(2);
const REINTENTOS: u32 = 5;
/// Avisos que se guardan de gráficas que todavía están arrancando.
const MAX_PENDIENTES: usize = 64;
/// Cómo se llaman, para el módulo, los archivos que llegan como `gpu-*.bin`.
const FIRMWARE_ENTREGADO: &str = "amdgpu/green_sardine_";

/// Espacio de configuración de PCI: estado, la lista de capacidades y la de
/// energía con su registro de control (PCI Local Bus 3.0, 6.7, y PCI Power
/// Management 1.2, 3.2).
mod pci {
    pub const ESTADO: u32 = 0x06;
    pub const CON_LISTA: u64 = 1 << 4;
    pub const LISTA: u32 = 0x34;
    pub const ID_ENERGIA: u64 = 0x01;
    pub const CONTROL_ENERGIA: u32 = 0x04;
    pub const NIVEL: u64 = 0b11;
    pub const D0: u64 = 0;
    pub const D3: u64 = 3;
    /// Capacidades que caben en los 256 bytes.
    pub const MAX_CAPACIDADES: usize = 48;
}
/// La clase PCI de las gráficas.
const CLASE_PANTALLA: u8 = 0x03;
/// Cuánto se espera a que una función soltada figure libre.
const ESPERA_LIBRE: Duracion = Duracion::desde_s(1);
/// Lo que tarda una función en contestar tras pasar de D3 a D0.
const ESPERA_D0: Duracion = Duracion::desde_ms(10);

/// Dónde está el registro de energía de una función PCI.
fn control_de_energia(a: &Aparato) -> Result<u32, Fallo> {
    let leer = |d: u32, ancho: u32| a.config_leer(d, ancho).con("AparatoConfigLeer");
    if leer(pci::ESTADO, 2)? & pci::CON_LISTA != 0 {
        let mut en = (leer(pci::LISTA, 1)? & 0xfc) as u32;
        for _ in 0..pci::MAX_CAPACIDADES {
            if en == 0 {
                break;
            }
            if leer(en, 1)? == pci::ID_ENERGIA {
                return Ok(en + pci::CONTROL_ENERGIA);
            }
            en = (leer(en + 1, 1)? & 0xfc) as u32;
        }
    }
    Err(Fallo::no_soportado("bajar la corriente: la gráfica no tiene la capacidad de energía de PCI"))
}

/// Lleva una función a D0 o a D3 sin quitarle la alimentación. Al volver, el
/// núcleo le repone su configuración.
fn fijar_nivel(a: &Aparato, nivel: u64) -> Result<(), Fallo> {
    let control = control_de_energia(a)?;
    let antes = a.config_leer(control, 2).con("AparatoConfigLeer del control de energía")?;
    a.config_escribir(control, 2, (antes & !pci::NIVEL) | nivel).con("AparatoConfigEscribir del control de energía")?;
    nv::hilo::dormir(ESPERA_D0);
    let quedo = a.config_leer(control, 2).con("AparatoConfigLeer del control de energía")? & pci::NIVEL;
    if quedo != nivel {
        return Err(Fallo::protocolo(format!("se pidió el estado de energía D{} y quedó en D{}", nivel, quedo)));
    }
    Ok(())
}

/// Una función PCI compatible con VGA (clase 03, subclase 00).
fn es_vga(e: &EntradaAparato) -> bool {
    e.es_pci() && (e.clase, e.subclase) == (0x03, 0x00)
}

/// El firmware: primero lo que vino con el mensaje inicial, que no espera a
/// ningún disco, y lo demás del catálogo.
struct Fuente {
    archivos: Arc<Vec<(String, Memoria)>>,
    catalogo: Arc<Catalogo>,
}

impl FuenteFirmware for Fuente {
    fn leer(&self, nombre: &str, esperar: bool) -> Result<Vec<u8>, Fallo> {
        let entregado = nombre.strip_prefix(FIRMWARE_ENTREGADO).and_then(|resto| {
            self.archivos.iter().find(|(archivo, _)| {
                archivo.strip_prefix(PREFIJO_MICROCODIGO).and_then(|n| n.strip_suffix(SUFIJO_MICROCODIGO))
                    == resto.strip_suffix(SUFIJO_MICROCODIGO)
            })
        });
        let Some((archivo, memoria)) = entregado else { return FuenteFirmware::leer(&*self.catalogo, nombre, esperar) };
        let tamano = memoria.tamano().con(&format!("MemoriaTamano de {}", archivo))?;
        let mut datos = alloc::vec![0u8; tamano as usize];
        memoria.leer(0, &mut datos).con(&format!("MemoriaLeer de {}", archivo))?;
        Ok(datos)
    }
}

/// Quién maneja la pantalla.
pub enum Activo {
    Modulo { id: u32, controlador: Cargado<Video> },
    /// Ninguna gráfica: lo que dejó el firmware.
    Heredada(Heredada),
}

impl Activo {
    pub fn ver(&self) -> &(dyn ControladorVideo + 'static) {
        match self {
            Activo::Modulo { controlador, .. } => &***controlador,
            Activo::Heredada(h) => h,
        }
    }

    pub fn usar(&mut self) -> &mut (dyn ControladorVideo + 'static) {
        match self {
            Activo::Modulo { controlador, .. } => &mut ***controlador,
            Activo::Heredada(h) => h,
        }
    }
}

enum Lugar {
    /// Sin controlador: no arrancó o se perdió.
    Quieta,
    Arrancando,
    /// Es la principal: su controlador está en `Servicio::principal`.
    Principal,
    /// En marcha, sin ser la principal.
    Lista(Cargado<Video>),
    /// Sin controlador y en D3; con `Corte`, además sin alimentación. La manija
    /// la conserva para poder encenderla.
    Apagada(Aparato, Option<Corte>),
}

/// Una gráfica de la lista del administrador con módulo de esta familia.
pub struct Grafica {
    pub id: u32,
    pub aparato: String,
    pub candidato: Candidato,
    lugar: Lugar,
    /// Su número en el gestor común, si no es una función PCI.
    gestion: Option<u32>,
    /// Los conectores y si tenían monitor la última vez (los de la principal
    /// están en `Salida`).
    pub conectados: Vec<(u32, bool)>,
    /// Otra manija del aparato, para enterarse de que se fue.
    vigia: Option<Manija>,
    /// El sistema se durmió mientras arrancaba.
    durmio: bool,
    /// Se le devolvió la alimentación para dormir: al despertar se le quita.
    recortar: bool,
    /// Las funciones de sonido suyas que `sonido` soltó para apagarla.
    pub sonidos: Vec<u32>,
    intentos: u32,
    pub proximo: Option<Instante>,
}

/// Lo que dejan los hilos que arrancan gráficas.
pub type Listos = Vec<(u32, Result<Cargado<Video>, Fallo>)>;

/// Cuánto conviene una gráfica como principal: la que ya muestra algo, y si no
/// la que tiene un monitor. Con 0 no puede serlo: no tiene dónde mostrar, y la
/// imagen del firmware, que sale por otra, dejaría de verse.
fn conviene(c: &mut dyn ControladorVideo) -> u32 {
    if !c.encendidas().is_empty() {
        2
    } else {
        u32::from(c.conectores().is_ok_and(|l| l.iter().any(|x| x.conectado)))
    }
}

impl Servicio {
    /// La gráfica con que se trabaja.
    pub fn controlador(&mut self) -> Result<&mut (dyn ControladorVideo + 'static), super::peticiones::Fallo> {
        match &mut self.principal {
            Some(p) => Ok(p.usar()),
            None => Err(super::peticiones::Fallo::nuevo(
                Error::Hardware,
                String::from("la gráfica no está en marcha (ver el informe)"),
            )),
        }
    }

    pub fn id_principal(&self) -> Option<u32> {
        match &self.principal {
            Some(Activo::Modulo { id, .. }) => Some(*id),
            Some(Activo::Heredada(_)) => Some(HEREDADA),
            None => None,
        }
    }

    pub fn es_principal(&self, id: u32) -> bool {
        self.id_principal() == Some(id)
    }

    /// Una gráfica en marcha, sea o no la principal.
    pub fn controlador_de(&mut self, id: u32) -> Result<&mut (dyn ControladorVideo + 'static), super::peticiones::Fallo> {
        use super::peticiones::Fallo as F;
        if self.es_principal(id) {
            return self.controlador();
        }
        let Some(g) = self.graficas.iter_mut().find(|g| g.id == id) else {
            return Err(F::argumento(format!("no hay ninguna gráfica {}", id)));
        };
        match &mut g.lugar {
            Lugar::Lista(c) => Ok(&mut ***c),
            Lugar::Arrancando => Err(F::nuevo(Error::DebeEsperar, format!("la gráfica «{}» todavía arranca", g.aparato))),
            Lugar::Apagada(..) => Err(F::nuevo(Error::EstadoIncorrecto, format!("la gráfica «{}» está apagada (CORRIENTE)", g.aparato))),
            _ => Err(F::nuevo(Error::Hardware, format!("la gráfica «{}» no está en marcha (ver el informe)", g.aparato))),
        }
    }

    /// Los números de las que están en marcha, la principal primero.
    pub fn en_marcha(&self) -> Vec<u32> {
        let otras = self.graficas.iter().filter(|g| matches!(g.lugar, Lugar::Lista(_))).map(|g| g.id);
        self.id_principal().into_iter().chain(otras).collect()
    }

    /// `estado_grafica::*`.
    pub fn estado_de(&self, id: u32) -> u32 {
        if self.es_principal(id) {
            return estado_grafica::EN_MARCHA;
        }
        match self.graficas.iter().find(|g| g.id == id).map(|g| &g.lugar) {
            Some(Lugar::Lista(_) | Lugar::Principal) => estado_grafica::EN_MARCHA,
            Some(Lugar::Arrancando) => estado_grafica::ARRANCANDO,
            Some(Lugar::Apagada(..)) => estado_grafica::APAGADA,
            _ => estado_grafica::SIN_CONTROLADOR,
        }
    }

    // --- Las del gestor común ------------------------------------------------------------

    /// Empieza a buscar las que no son funciones PCI.
    pub fn descubrir_otros_buses(&mut self) {
        let Some(g) = &mut self.gestor else { return };
        let cambios = g.descubrir();
        self.aplicar_gestor(cambios);
    }

    fn de_gestion(&self, gestion: u32) -> Option<usize> {
        self.graficas.iter().position(|g| g.gestion == Some(gestion))
    }

    /// La gráfica del aparato que el gestor llama `gestion`.
    pub fn id_de_gestion(&self, gestion: u32) -> Option<u32> {
        self.de_gestion(gestion).map(|i| self.graficas[i].id)
    }

    pub fn aplicar_gestor(&mut self, cambios: Vec<Cambio<Video>>) {
        for c in cambios {
            match c {
                Cambio::Nuevo(n) => self.agregar_de_gestor(&n),
                Cambio::Arrancado { id, controlador, notas } => {
                    let Some(i) = self.de_gestion(id) else { continue };
                    notas.into_iter().for_each(|n| self.guardar(n));
                    self.poner_grafica(i, controlador);
                    if self.arrancado {
                        self.adoptar();
                    }
                }
                Cambio::Soltar { id } => {
                    if let Some(g) = self.id_de_gestion(id) {
                        self.atender_retiro(g);
                    }
                }
                Cambio::Quitado { id } => {
                    let Some(g) = self.id_de_gestion(id) else { continue };
                    if self.es_principal(g) {
                        self.perder_principal("el aparato se quitó");
                    } else {
                        self.olvidar_grafica(g);
                    }
                    self.graficas.retain(|x| x.id != g);
                    self.avisar_grafica(g);
                }
                Cambio::Nota { id, texto, .. } => {
                    let aparato = id.and_then(|id| self.de_gestion(id)).map(|i| self.graficas[i].aparato.clone());
                    self.guardar(match aparato {
                        Some(a) => format!("«{}»: {}", a, texto),
                        None => texto,
                    });
                }
            }
        }
    }

    fn agregar_de_gestor(&mut self, n: &Nuevo) {
        let Some(gestor) = &mut self.gestor else { return };
        // Las PCI ya las toma `revisar_graficas`.
        if n.entrada.es_pci() {
            gestor.descartar(n.id);
            return;
        }
        let id = self.siguiente_grafica;
        self.siguiente_grafica = id.wrapping_add(1);
        self.graficas.push(Grafica {
            id,
            aparato: String::from(n.entrada.nombre()),
            candidato: n.candidato.clone(),
            lugar: Lugar::Quieta,
            gestion: Some(n.id),
            conectados: Vec::new(),
            vigia: None,
            durmio: false,
            recortar: false,
            sonidos: Vec::new(),
            intentos: 0,
            proximo: None,
        });
        let cambios = gestor.adoptar(n, n.entrada.nombre());
        if gestor.arrancando(n.id) && let Some(g) = self.graficas.last_mut() {
            g.lugar = Lugar::Arrancando;
        }
        self.aplicar_gestor(cambios);
        self.avisar_grafica(id);
    }

    // --- Corriente -----------------------------------------------------------------------

    /// Apaga una gráfica que nadie usa: suelta su controlador y la deja en D3.
    pub fn apagar_grafica(&mut self, id: u32) -> Result<(), super::peticiones::Fallo> {
        use super::peticiones::Fallo as F;
        if self.es_principal(id) {
            return Err(F::nuevo(Error::Ocupado, String::from("es la gráfica principal")));
        }
        if let Some(motivo) = self.uso_de(id) {
            return Err(F::nuevo(Error::Ocupado, format!("la gráfica {} se está usando: {}", id, motivo)));
        }
        let Some(i) = self.graficas.iter().position(|g| g.id == id) else {
            return Err(F::argumento(format!("no hay ninguna gráfica {}", id)));
        };
        let g = &mut self.graficas[i];
        match &g.lugar {
            Lugar::Apagada(..) => return Ok(()),
            Lugar::Lista(_) if g.gestion.is_none() => {}
            Lugar::Lista(_) => return Err(F::nuevo(Error::NoSoportado, String::from("solo se apagan las gráficas PCI"))),
            _ => return Err(F::nuevo(Error::EstadoIncorrecto, format!("la gráfica «{}» no está en marcha", g.aparato))),
        }
        let Some(manija) = g.vigia.take() else {
            return Err(F::nuevo(Error::EstadoIncorrecto, format!("la gráfica «{}» no tiene manija de su aparato", g.aparato)));
        };
        let aparato = Aparato::desde_manija(manija);
        // Que se pueda, antes de soltar nada.
        if let Err(f) = control_de_energia(&aparato) {
            g.vigia = Some(aparato.en_manija());
            return Err(f.into());
        }
        let _ = self.puerto.cancelar_espera(BASE_RETIRO + u64::from(id));
        g.conectados.clear();
        g.proximo = None;
        // Soltar el controlador la detiene; la otra manija la conserva entregada.
        g.lugar = Lugar::Quieta;
        let _ = aparato.bus_maestro(false);
        match fijar_nivel(&aparato, pci::D3) {
            Ok(()) => {
                let nombre = g.aparato.clone();
                let (corte, linea) = self.cortar_alimentacion(i, &aparato, &nombre);
                self.graficas[i].lugar = Lugar::Apagada(aparato, corte);
                self.guardar(linea);
                self.avisar_grafica(id);
                Ok(())
            }
            Err(f) => {
                drop(aparato);
                self.soltar_grafica(id);
                Err(f.en("la gráfica no se apagó y se vuelve a arrancar").into())
            }
        }
    }

    /// Le quita la alimentación a la gráfica `i`, que acaba de quedar en D3, si
    /// se puede. Devuelve lo que queda en el informe.
    fn cortar_alimentacion(&mut self, i: usize, aparato: &Aparato, nombre: &str) -> (Option<Corte>, String) {
        let apagada = format!("la gráfica «{}» quedó apagada", nombre);
        match self.intentar_corte(i, aparato, nombre) {
            Ok(Some(corte)) => (Some(corte), format!("{} y sin alimentación", apagada)),
            Ok(None) => {
                self.devolver_sonidos(i);
                (None, apagada)
            }
            Err(t) => {
                self.devolver_sonidos(i);
                (None, format!("{}, en D3 con alimentación: {}", apagada, t))
            }
        }
    }

    fn intentar_corte(&mut self, i: usize, aparato: &Aparato, nombre: &str) -> Result<Option<Corte>, String> {
        let listar = |e: Error| format!("LISTAR del administrador: {} ({:?})", e.nombre(), e);
        let Some(acpi) = &self.acpi else { return Ok(None) };
        let (lista, _) = self.aparatos.listar().map_err(listar)?;
        let Some((puerto, sonidos)) = alimentacion::preparar(acpi, &lista, nombre)? else { return Ok(None) };
        for &d in &sonidos {
            self.ceder_sonido(d)?;
            if let Some(g) = self.graficas.get_mut(i)
                && !g.sonidos.contains(&d)
            {
                g.sonidos.push(d);
            }
        }
        // El núcleo avisa que quedaron libres: se le da un momento.
        let limite = Instante::ahora().mas(ESPERA_LIBRE);
        while !sonidos.is_empty() {
            let (lista, _) = self.aparatos.listar().map_err(listar)?;
            if !lista.iter().any(|e| sonidos.contains(&e.direccion) && e.entregado()) {
                break;
            }
            if limite.vencido() {
                return Err(String::from("`sonido` dijo que soltó el sonido de la gráfica y sigue tomado"));
            }
            nv::hilo::dormir(ESPERA_D0);
        }
        let Some(acpi) = &self.acpi else { return Ok(None) };
        alimentacion::cortar(acpi, puerto, aparato).map(Some)
    }

    /// Le devuelve a `sonido` lo que soltó de la gráfica `i`.
    fn devolver_sonidos(&mut self, i: usize) {
        let sonidos = self.graficas.get_mut(i).map(|g| core::mem::take(&mut g.sonidos)).unwrap_or_default();
        for d in sonidos {
            self.devolver_sonido(d);
        }
    }

    /// Enciende una apagada y pide su controlador de nuevo: arranca en su hilo, y
    /// `evento::GRAFICAS` dice cuándo está.
    pub fn encender_grafica(&mut self, id: u32) -> Result<(), super::peticiones::Fallo> {
        let Some(i) = self.graficas.iter().position(|g| g.id == id) else {
            return Err(super::peticiones::Fallo::argumento(format!("no hay ninguna gráfica {}", id)));
        };
        let g = &mut self.graficas[i];
        if !matches!(g.lugar, Lugar::Apagada(..)) {
            return Ok(());
        }
        let hecho = match core::mem::replace(&mut g.lugar, Lugar::Quieta) {
            Lugar::Apagada(a, corte) => {
                if let Some(c) = &corte
                    && let Err(t) = alimentacion::devolver(&a, c)
                {
                    let texto = format!("la gráfica «{}» sigue apagada: {}", g.aparato, t);
                    // Sin alimentación no se puede tomar: queda para pedirlo otra vez.
                    g.lugar = Lugar::Apagada(a, corte);
                    return Err(super::peticiones::Fallo::nuevo(Error::Hardware, texto));
                }
                fijar_nivel(&a, pci::D0)
            }
            _ => Ok(()),
        };
        // El aparato ya se soltó: aunque haya fallado, tomarlo otra vez lo reinicia.
        g.intentos = 1;
        g.proximo = Some(Instante::ahora());
        // Con la alimentación puesta, `sonido` vuelve a tomar su función.
        self.devolver_sonidos(i);
        self.avisar_grafica(id);
        Ok(hecho?)
    }

    // --- Arranque -------------------------------------------------------------------------

    /// Busca las gráficas, espera un tiempo a que arranquen y elige una. Lo que
    /// llega mientras tanto se atiende al terminar.
    pub fn arrancar_graficas(&mut self) {
        match self.aparatos.suscribir() {
            Ok(s) => match self.puerto.observar(s.canal(), CLAVE_APARATOS, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL) {
                Ok(()) => self.avisos_aparatos = Some(s),
                Err(e) => self.anotar(format!("no se verán las gráficas que aparezcan: ObjetoEsperarAsincrono: {} ({:?})", e.nombre(), e)),
            },
            Err(e) => self.anotar(format!("no se verán las gráficas que aparezcan: SUSCRIBIR del administrador: {} ({:?})", e.nombre(), e)),
        }
        if self.catalogo.is_none() {
            self.anotar(String::from("FALLO sin conexión con el catálogo de controladores no se puede usar ninguna gráfica"));
        }
        self.revisar_graficas();
        let limite = Instante::ahora().mas(ESPERA_ARRANQUE);
        while self.graficas.iter().any(|g| matches!(g.lugar, Lugar::Arrancando)) && !limite.vencido() {
            match self.puerto.esperar_varios(64, limite.plazo()) {
                Ok(paquetes) => paquetes.iter().for_each(|p| self.atender_paquete(p)),
                Err(Error::PlazoVencido) | Err(Error::Interrumpido) => {}
                Err(e) => {
                    self.anotar(format!("FALLO PuertoEsperar mientras arrancaban las gráficas: {} ({:?})", e.nombre(), e));
                    break;
                }
            }
        }
        self.elegir_principal();
        self.arrancado = true;
    }

    /// Una entrada por cada aparato al que el catálogo le da un módulo de esta
    /// familia y que todavía no la tiene.
    fn revisar_graficas(&mut self) {
        let Some(catalogo) = self.catalogo.clone() else { return };
        let primera = self.revisar_lista.take().is_none();
        let lista = match self.aparatos.listar() {
            Ok((l, _)) => l,
            Err(e) => {
                self.anotar(format!("FALLO LISTAR del administrador: {} ({:?})", e.nombre(), e));
                return;
            }
        };
        let conocida = |s: &Servicio, e: &EntradaAparato| s.graficas.iter().any(|g| g.aparato == e.nombre());
        // Solo con más de una gráfica puede haber quedado una sin alimentación.
        let varias = lista.iter().filter(|e| e.es_pci() && e.clase == CLASE_PANTALLA).count() > 1;
        for e in lista.iter().filter(|e| e.es_pci() && !e.desconocido() && !e.retirado()) {
            if conocida(self, e) {
                continue;
            }
            match catalogo.candidatos(&e.identidad()) {
                Ok(c) => {
                    let Some(candidato) = c.into_iter().next().filter(|c| c.familia == Video::NOMBRE) else { continue };
                    if varias && let Some(acpi) = &self.acpi {
                        match alimentacion::recuperar(acpi, &lista, e.nombre()) {
                            Ok(false) => {}
                            Ok(true) => self.guardar(format!("«{}» estaba sin alimentación: se le devolvió", e.nombre())),
                            Err(t) => self.anotar(format!("FALLO «{}» pudo quedar sin alimentación: {}", e.nombre(), t)),
                        }
                    }
                    let id = self.siguiente_grafica;
                    self.siguiente_grafica = id.wrapping_add(1);
                    self.graficas.push(Grafica {
                        id,
                        aparato: String::from(e.nombre()),
                        candidato,
                        lugar: Lugar::Quieta,
                        gestion: None,
                        conectados: Vec::new(),
                        vigia: None,
                        durmio: false,
                        recortar: false,
                        sonidos: Vec::new(),
                        intentos: 0,
                        proximo: None,
                    });
                    self.tomar_grafica(self.graficas.len() - 1, e.identidad(), es_vga(e));
                }
                // Sin contestación no se sabe de ninguna: se vuelve a preguntar.
                Err(f) => {
                    if primera {
                        self.anotar(format!("no se sabe qué módulo le toca a «{}» ni a los que siguen: {}; se vuelve a preguntar", e.nombre(), f));
                    }
                    self.revisar_lista = Some(Instante::ahora().mas(REINTENTO));
                    return;
                }
            }
        }
    }

    /// Pide el aparato y arranca su módulo en otro hilo.
    fn tomar_grafica(&mut self, i: usize, identidad: Identidad, vga: bool) {
        let Some(catalogo) = self.catalogo.clone() else { return };
        let g = &self.graficas[i];
        let (id, nombre, candidato) = (g.id, g.aparato.clone(), g.candidato.clone());
        let hecho = (|| {
            let aparato = self.aparatos.obtener(&nombre).con(&format!("OBTENER «{}»", nombre))?;
            let vigia = aparato.duplicar_igual().con("ManijaDuplicar del aparato")?;
            let avisos = Avisos::nuevos(&self.puerto, BASE_CONTROLADOR + u64::from(id) * u64::from(POR_APARATO))?;
            let listo = Avisos::nuevos(&self.puerto, CLAVE_LISTOS)?;
            let mut recursos = Vec::new();
            if let Some(r) = &self.memoria_fisica {
                let copia = r.duplicar_igual().con("ManijaDuplicar de la memoria física")?;
                recursos.push((String::from(RECURSO_MEMORIA_FISICA), Recurso::desde_manija(copia)));
            }
            // Los puertos fijos son de las compatibles con VGA: solo ellas los atienden.
            if let Some(r) = self.puertos.as_ref().filter(|_| vga) {
                let copia = r.duplicar_igual().con("ManijaDuplicar de los puertos de E/S")?;
                recursos.push((String::from(PUERTOS_DEL_MODULO), Recurso::desde_manija(copia)));
            }
            let fuente = Fuente { archivos: self.archivos.clone(), catalogo: catalogo.clone() };
            let listos = Arc::clone(&self.listos);
            let hilo = format!("carga {}", nombre);
            let cuerpo = move || {
                let arrancar = || {
                    let modulo = MODULOS.tomar(&candidato.modulo, || catalogo.modulo(&candidato.modulo, true))?;
                    let diario = Diario::nuevo(&format!("video: {}", nombre));
                    let contexto = Contexto {
                        nombre,
                        aparato: AparatoModulo::Pci(aparato),
                        identidad,
                        dato: candidato.dato,
                        avisos,
                        firmware: Firmware::de(Arc::new(fuente)),
                        diario,
                        recursos,
                        datos: Vec::new(),
                        memorias: Vec::new(),
                    };
                    modulo.iniciar::<Video>(contexto).map_err(|f| f.en(&candidato.modulo))
                };
                let resultado = arrancar();
                listos.tomar().push((id, resultado));
                if let Err(f) = listo.avisar(0, [0; 4]) {
                    eprintln!("video: no se pudo avisar que arrancó una gráfica: {}", f);
                }
                0
            };
            nv::hilo::crear(&hilo, PILA_ARRANQUE, Box::new(cuerpo)).map(drop).con("crear el hilo que arranca la gráfica")?;
            Ok::<Manija, Fallo>(vigia)
        })();
        let g = &mut self.graficas[i];
        g.proximo = None;
        match hecho {
            Ok(vigia) => {
                g.vigia = Some(vigia);
                g.lugar = Lugar::Arrancando;
                g.durmio = self.dormido;
            }
            Err(f) => self.no_arranco(i, f),
        }
    }

    fn no_arranco(&mut self, i: usize, f: Fallo) {
        let g = &mut self.graficas[i];
        g.lugar = Lugar::Quieta;
        g.vigia = None;
        // Solo se insiste con la que anduvo y se perdió.
        g.proximo = (g.intentos != 0 && g.intentos < REINTENTOS).then(|| Instante::ahora().mas(REINTENTO));
        g.intentos = g.intentos.saturating_add(u32::from(g.intentos != 0));
        let texto = if f.causa == Causa::NoSoportado {
            format!("«{}» no se puede usar: {}", g.aparato, f)
        } else {
            format!("FALLO al arrancar la gráfica «{}»: {}", g.aparato, f)
        };
        let id = g.id;
        self.anotar(texto);
        self.avisar_grafica(id);
    }

    /// Las gráficas que terminaron de arrancar, o por qué no pudieron.
    pub fn atender_listos(&mut self) {
        let listos = core::mem::take(&mut *self.listos.tomar());
        for (id, resultado) in listos {
            let Some(i) = self.graficas.iter().position(|g| g.id == id) else { continue };
            match resultado {
                Ok(c) => self.poner_grafica(i, c),
                Err(f) => {
                    self.avisos_guardados.retain(|(de, _, _)| *de != id);
                    self.no_arranco(i, f);
                }
            }
        }
        if self.arrancado {
            self.adoptar();
        }
    }

    fn poner_grafica(&mut self, i: usize, mut c: Cargado<Video>) {
        let g = &mut self.graficas[i];
        let id = g.id;
        g.intentos = 0;
        let mut notas = c.diario();
        if core::mem::take(&mut g.durmio) {
            notas.extend(c.suspender());
            if !self.dormido {
                match c.reanudar() {
                    Ok(r) => notas.extend(r.notas),
                    Err(f) => return self.no_arranco(i, f.en("arrancó mientras el sistema dormía y no se pudo reanudar")),
                }
            }
        }
        if let Some(v) = &g.vigia {
            if let Err(e) = self.puerto.observar(v, BASE_RETIRO + u64::from(id), senales::RETIRADO, modo_espera::NIVEL) {
                notas.push(format!("no se pudo vigilar el retiro de la gráfica: {} ({:?})", e.nombre(), e));
            }
        }
        if c.quiere_gpio() {
            match self.aparatos.conectar() {
                Ok(a) => c.dar_gpio(Arc::new(PorAdministrador::nuevo(a))),
                Err(e) => notas.push(format!("sin líneas GPIO: CONECTAR del administrador: {} ({:?})", e.nombre(), e)),
            }
        }
        g.lugar = Lugar::Lista(c);
        notas.into_iter().for_each(|n| self.guardar(n));
        self.reponer_ajustes(id);
        self.dar_corriente_a(id);
        // Lo que avisó mientras arrancaba: sin atenderlo no vuelve a avisar.
        let (suyos, otros) = core::mem::take(&mut self.avisos_guardados).into_iter().partition(|(de, _, _)| *de == id);
        self.avisos_guardados = otros;
        let suyos: Vec<(u32, u32, Paquete)> = suyos;
        for (_, numero, paquete) in suyos {
            self.atender_controlador(id, numero, &paquete);
        }
        self.avisar_grafica(id);
        self.revisar_otras();
    }

    // --- La principal ---------------------------------------------------------------------

    /// Pone de principal la que más convenga de las que están listas. Dice si
    /// hubo alguna que pudiera mostrar.
    fn elegir_modulo(&mut self) -> bool {
        let mut mejor: Option<(usize, u32)> = None;
        for (i, g) in self.graficas.iter_mut().enumerate() {
            let Lugar::Lista(c) = &mut g.lugar else { continue };
            let vale = if self.preferida == Some(g.id) { u32::MAX } else { conviene(&mut ***c) };
            if vale == 0 {
                continue;
            }
            if mejor.is_none_or(|(_, m)| vale > m) {
                mejor = Some((i, vale));
            }
        }
        if let Some((i, _)) = mejor {
            let g = &mut self.graficas[i];
            if let Lugar::Lista(controlador) = core::mem::replace(&mut g.lugar, Lugar::Principal) {
                self.principal = Some(Activo::Modulo { id: g.id, controlador });
                return true;
            }
        }
        false
    }

    /// La que más convenga; sin ninguna, la pantalla del firmware.
    fn elegir_principal(&mut self) {
        if self.elegir_modulo() || matches!(self.principal, Some(Activo::Heredada(_))) {
            return;
        }
        self.principal = match self.recurso_pantalla.as_ref().map(Heredada::nueva) {
            Some(Ok(h)) => {
                self.anotar(String::from("ninguna gráfica en marcha tiene un monitor: se sigue con la pantalla del firmware"));
                Some(Activo::Heredada(h))
            }
            Some(Err(f)) => {
                self.anotar(format!("ni gráfica ni pantalla del firmware: {}", f));
                None
            }
            None => None,
        };
    }

    /// La persona elige la principal (`None`: la que más convenga).
    pub fn preferir(&mut self, id: Option<u32>) -> Result<(), super::peticiones::Fallo> {
        use super::peticiones::Fallo as F;
        if let Some(id) = id
            && !self.es_principal(id)
        {
            let c = self.controlador_de(id)?;
            if !c.conectores()?.iter().any(|x| x.conectado) {
                return Err(F::nuevo(Error::EstadoIncorrecto, format!("la gráfica {} no tiene ningún monitor", id)));
            }
        }
        let cambia = id.is_some_and(|id| !self.es_principal(id)) || (id.is_none() && self.preferida.is_some());
        if !cambia {
            self.preferida = id;
            return Ok(());
        }
        if self.salida.duena.is_some() || !self.superficies.is_empty() || self.conexiones.iter().any(|c| c.dibujo.is_some()) {
            return Err(F::nuevo(Error::Ocupado, String::from("la gráfica principal se está usando")));
        }
        self.preferida = id;
        self.apagar_audio();
        self.rearmar_vsync();
        let conectados = self.salida.olvidar_conectores();
        if let Some(Activo::Modulo { id, controlador }) = self.principal.take()
            && let Some(g) = self.graficas.iter_mut().find(|g| g.id == id)
        {
            g.lugar = Lugar::Lista(controlador);
            g.conectados = conectados;
        }
        self.elegir_principal();
        self.principal_nueva();
        Ok(())
    }

    /// Con la pantalla del firmware y sin nadie usándola, se pasa a una gráfica
    /// que ya esté lista y tenga dónde mostrar.
    pub fn adoptar(&mut self) {
        let ocupada = self.salida.duena.is_some() || !self.superficies.is_empty();
        if self.dormido || ocupada || matches!(self.principal, Some(Activo::Modulo { .. })) {
            return;
        }
        if !self.graficas.iter().any(|g| matches!(g.lugar, Lugar::Lista(_))) {
            return;
        }
        if self.elegir_modulo() {
            self.principal_nueva();
        }
    }

    /// Hay otra principal: los clientes vuelven a mirar los monitores.
    fn principal_nueva(&mut self) {
        self.rearmar_vsync();
        for (conector, conectado) in self.salida.olvidar_conectores() {
            if conectado {
                self.avisar(evento::CONEXION, conector, 0);
            }
        }
        self.mirar_conectores();
        for conector in self.salida.con_monitor() {
            self.avisar(evento::CONEXION, conector, 1);
        }
        self.encender_audio();
        if let Some(id) = self.id_principal() {
            self.avisar_grafica(id);
        }
    }

    /// La principal ya no está o no volvió de dormir: se suelta con todo lo que
    /// había en ella y se sigue con otra o con la pantalla del firmware. Los
    /// clientes toman la pantalla y crean sus superficies de nuevo.
    pub fn perder_principal(&mut self, motivo: &str) {
        let id = match &self.principal {
            Some(Activo::Modulo { id, .. }) => *id,
            _ => return,
        };
        self.anotar(format!("FALLO se perdió la gráfica: {}", motivo));
        // El núcleo deja de dibujar en su memoria antes de soltarla.
        if let Some(Err(e)) = self.recurso_pantalla.as_ref().map(|r| r.cambiar_pantalla(None)) {
            self.anotar(format!("FALLO PantallaCambiar(0): {:?} ({})", e, e.nombre()));
        }
        // Las demás pantallas se quedan sin dueña.
        self.soltar_puestas();
        self.salida.vaciar();
        self.principal = None;
        self.soltar_grafica(id);
        self.elegir_principal();
        self.principal_nueva();
        self.avisar(evento::RECUPERADO, 1, 0);
    }

    /// Una que no es la principal queda sin controlador, con todo lo que había
    /// en ella.
    fn olvidar_grafica(&mut self, id: u32) {
        self.olvidar_puestas(id);
        self.superficies.retain(|_, s| s.grafica != id);
        self.olvidar_espacios(id);
        let mut idos = Vec::new();
        if let Some(g) = self.graficas.iter_mut().find(|g| g.id == id) {
            idos = core::mem::take(&mut g.conectados);
            g.lugar = Lugar::Quieta;
            g.vigia = None;
        }
        for (conector, _) in idos.into_iter().filter(|c| c.1) {
            self.avisar_conexion(Some(id), conector, false);
        }
    }

    /// Queda sin controlador, y se vuelve a pedir en un rato.
    fn soltar_grafica(&mut self, id: u32) {
        self.olvidar_grafica(id);
        if let Some(gestion) = self.graficas.iter().find(|g| g.id == id).and_then(|g| g.gestion) {
            let nota = self.gestor.as_mut().and_then(|g| g.soltado(gestion));
            self.aplicar_gestor(nota.into_iter().collect());
            self.avisar_grafica(id);
            return;
        }
        let _ = self.puerto.cancelar_espera(BASE_RETIRO + u64::from(id));
        if let Some(g) = self.graficas.iter_mut().find(|g| g.id == id) {
            g.lugar = Lugar::Quieta;
            g.vigia = None;
            g.intentos = 1;
            g.proximo = Some(Instante::ahora().mas(REINTENTO));
        }
        self.avisar_grafica(id);
    }

    // --- Avisos ---------------------------------------------------------------------------

    /// Llegó el aviso `numero` de una gráfica.
    pub fn atender_controlador(&mut self, id: u32, numero: u32, paquete: &Paquete) {
        if let Some(Activo::Modulo { id: principal, controlador }) = &mut self.principal {
            if *principal == id {
                let sucesos = controlador.atender(numero, paquete);
                self.atender_sucesos(sucesos);
                self.revisar_ausencia();
                return;
            }
        }
        let Some(g) = self.graficas.iter_mut().find(|g| g.id == id) else { return };
        match &mut g.lugar {
            Lugar::Lista(c) => {
                let sucesos = c.atender(numero, paquete);
                let ausente = c.ausente();
                self.atender_sucesos_de(id, sucesos);
                if ausente {
                    self.soltar_grafica(id);
                }
            }
            Lugar::Arrancando if self.avisos_guardados.len() < MAX_PENDIENTES => {
                self.avisos_guardados.push((id, numero, *paquete));
            }
            _ => {}
        }
    }

    pub fn atender_retiro(&mut self, id: u32) {
        if matches!(&self.principal, Some(Activo::Modulo { id: principal, .. }) if *principal == id) {
            self.perder_principal("el aparato se retiró");
        } else {
            self.soltar_grafica(id);
        }
    }

    /// Las que se usan sin ser la principal también se vigilan.
    pub fn vigilar_otras(&mut self) {
        let otras: Vec<u32> = self.graficas.iter().filter(|g| matches!(g.lugar, Lugar::Lista(_))).map(|g| g.id).collect();
        for id in otras {
            if self.uso_de(id).is_none() {
                continue;
            }
            let Ok(c) = self.controlador_de(id) else { continue };
            let sucesos = c.vigilar();
            let ausente = c.ausente();
            self.atender_sucesos_de(id, sucesos);
            if ausente {
                self.soltar_grafica(id);
            }
        }
    }

    pub fn revisar_ausencia(&mut self) {
        if self.principal.as_ref().is_some_and(|p| p.ver().ausente()) {
            self.perder_principal("el aparato dejó de responder");
        }
    }

    /// Lo que avisó el administrador: aparatos nuevos y los que volvieron.
    pub fn atender_aparatos(&mut self) {
        let mut revisar = false;
        while let Some(s) = &self.avisos_aparatos {
            let e = match s.canal().leer() {
                Ok(m) => match leer::<EventoAparato>(&m.datos) {
                    Ok(e) => e,
                    Err(_) => continue,
                },
                Err(Error::DebeEsperar) => break,
                Err(e) => {
                    let _ = self.puerto.cancelar_espera(CLAVE_APARATOS);
                    self.avisos_aparatos = None;
                    self.anotar(format!("se perdieron los avisos de aparatos: {} ({:?}); no se verán las gráficas que aparezcan", e.nombre(), e));
                    break;
                }
            };
            if e.evento == RESINCRONIZADO {
                revisar = true;
                continue;
            }
            if e.aparato.retirado() || e.aparato.desconocido() || e.aparato.nombre().is_empty() {
                continue;
            }
            match self.graficas.iter_mut().find(|g| g.aparato == e.aparato.nombre()) {
                None => revisar = true,
                Some(g) if e.evento == evento_aparato::REGRESO && matches!(g.lugar, Lugar::Quieta) => {
                    g.intentos = 1;
                    g.proximo = Some(Instante::ahora());
                }
                Some(_) => {}
            }
        }
        if revisar {
            self.revisar_graficas();
        }
    }

    /// Vuelve a pedir las que toca.
    pub fn reintentar_graficas(&mut self) {
        if self.dormido {
            return;
        }
        if self.revisar_lista.is_some_and(Instante::vencido) {
            self.revisar_graficas();
        }
        for i in 0..self.graficas.len() {
            if !self.graficas[i].proximo.is_some_and(Instante::vencido) {
                continue;
            }
            self.graficas[i].proximo = None;
            let nombre = self.graficas[i].aparato.clone();
            let entrada = match self.aparatos.listar() {
                Ok((lista, _)) => lista.into_iter().find(|e| e.nombre() == nombre && !e.retirado()),
                Err(e) => {
                    self.no_arranco(i, Fallo::sistema("LISTAR del administrador", e));
                    continue;
                }
            };
            // Si no está, `REGRESO` dirá cuándo vuelve.
            if let Some(e) = entrada {
                self.tomar_grafica(i, e.identidad(), es_vga(&e));
            }
        }
    }

    // --- Energía --------------------------------------------------------------------------

    /// Duerme las que no son la principal.
    pub fn suspender_otras(&mut self) {
        let mut notas = Vec::new();
        for g in &mut self.graficas {
            match &mut g.lugar {
                // Se duerme con alimentación: al despertar el firmware la da y
                // el núcleo seguiría creyendo que no la tiene.
                Lugar::Apagada(a, corte) => {
                    if let Some(c) = corte {
                        match alimentacion::devolver(a, c) {
                            Ok(()) => {
                                *corte = None;
                                g.recortar = true;
                            }
                            Err(t) => notas.push(format!("FALLO la gráfica «{}» se duerme sin alimentación: {}", g.aparato, t)),
                        }
                    }
                }
                Lugar::Lista(c) => notas.extend(c.suspender()),
                // De las suyas se encarga el gestor.
                Lugar::Arrancando => g.durmio = g.gestion.is_none(),
                _ => {}
            }
        }
        notas.into_iter().for_each(|n| self.anotar_nota(n));
    }

    pub fn reanudar_otras(&mut self) {
        let (mut notas, mut perdidas, mut olvidadas) = (Vec::new(), Vec::new(), Vec::new());
        for g in &mut self.graficas {
            let Lugar::Lista(c) = &mut g.lugar else { continue };
            match c.reanudar() {
                Ok(r) => {
                    if r.retomado {
                        olvidadas.push(g.id);
                    }
                    notas.extend(r.notas);
                }
                Err(f) => {
                    notas.push(format!("FALLO al reanudar la gráfica «{}»: {}", g.aparato, f));
                    perdidas.push(g.id);
                }
            }
        }
        let mut recortar = Vec::new();
        for (i, g) in self.graficas.iter_mut().enumerate() {
            // Al dormir pudo quedar sin alimentación, y despierta encendida.
            if let Lugar::Apagada(a, None) = &g.lugar
                && let Err(f) = fijar_nivel(a, pci::D3)
            {
                notas.push(format!("la gráfica «{}» no volvió a quedar apagada: {}", g.aparato, f));
            }
            if core::mem::take(&mut g.recortar) {
                recortar.push(i);
            }
        }
        for i in recortar {
            let Some(g) = self.graficas.get_mut(i) else { continue };
            let nombre = g.aparato.clone();
            match core::mem::replace(&mut g.lugar, Lugar::Quieta) {
                Lugar::Apagada(a, _) => {
                    let (corte, linea) = self.cortar_alimentacion(i, &a, &nombre);
                    notas.push(linea);
                    if let Some(g) = self.graficas.get_mut(i) {
                        g.lugar = Lugar::Apagada(a, corte);
                    }
                }
                otro => g.lugar = otro,
            }
        }
        notas.into_iter().for_each(|n| self.anotar_nota(n));
        perdidas.into_iter().for_each(|id| self.soltar_grafica(id));
        for id in olvidadas {
            self.olvidar_espacios(id);
        }
    }

    // --- Informe --------------------------------------------------------------------------

    /// Las gráficas que no son la principal y el módulo de la que sí.
    pub fn informe_graficas(&self) -> String {
        let mut s = String::new();
        for g in &self.graficas {
            let (que, detalle) = match &g.lugar {
                Lugar::Quieta => ("sin controlador", String::new()),
                Lugar::Arrancando => ("arrancando", String::new()),
                Lugar::Principal => ("en uso", String::new()),
                Lugar::Lista(c) => ("en marcha", c.describir()),
                Lugar::Apagada(_, None) => ("apagada", String::new()),
                Lugar::Apagada(_, Some(_)) => ("apagada y sin alimentación", String::new()),
            };
            s.push_str(&format!("gráfica «{}», módulo «{}»: {}\n{}", g.aparato, g.candidato.modulo, que, detalle));
        }
        s
    }
}
