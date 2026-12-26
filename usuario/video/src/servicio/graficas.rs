//! Qué gráficas hay y quién las maneja: el módulo de cada una se pide y se
//! arranca en un hilo aparte; una es la principal, con la que trabaja el resto
//! del servicio, y las demás solo se cuentan en el informe.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use administrador::{EntradaAparato, EventoAparato, Obtenido, RESINCRONIZADO, leer};
use biblioteca as nv;
use controlador::cargador::{Cargado, Modulos};
use controlador::catalogo::Cliente as Catalogo;
use controlador::familias::video::{ControladorVideo, Video};
use controlador::modulo::{Diario, Familia};
use controlador::gestor::para_el_modulo;
use controlador::remoto::acpi::SinGpio;
use controlador::{Avisos, Candidato, Causa, Con, Contexto, Fallo, Firmware, FuenteFirmware};
use nv::interfaz::{Paquete, evento_aparato, modo_espera, senales};
use nv::tiempo::{Duracion, Instante};
use nv::{Error, Manija, Memoria, Recurso, eprintln};

use super::heredada::Heredada;
use super::{BASE_CONTROLADOR, BASE_RETIRO, CLAVE_APARATOS, CLAVE_LISTOS, POR_APARATO, Servicio};
use crate::protocolo::evento;
use crate::{PREFIJO_MICROCODIGO, RECURSO_MEMORIA_FISICA, SUFIJO_MICROCODIGO};

/// Los módulos cargados en este proceso.
static MODULOS: Modulos = Modulos::nuevos();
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
    /// En marcha, sin usar.
    Lista(Cargado<Video>),
}

/// Una gráfica de la lista del administrador con módulo de esta familia.
pub struct Grafica {
    id: u32,
    aparato: String,
    candidato: Candidato,
    lugar: Lugar,
    /// Otra manija del aparato (o de su canal) y la señal con que se va.
    vigia: Option<(Manija, u32)>,
    /// El sistema se durmió mientras arrancaba.
    durmio: bool,
    intentos: u32,
    pub proximo: Option<Instante>,
}

/// Lo que dejan los hilos que arrancan gráficas.
pub type Listos = Vec<(u32, Result<Cargado<Video>, Fallo>)>;

/// Cuánto conviene una gráfica como principal: la que ya muestra algo, y si no
/// la que tiene un monitor.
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
        for e in lista.iter().filter(|e| !e.desconocido() && !e.retirado()) {
            if conocida(self, e) {
                continue;
            }
            // Los que no son PCI (la gráfica de una máquina virtual por su
            // bus) solo se conocen preguntándole al administrador.
            let identidad = match self.aparatos.identidad(e) {
                Ok(i) => i,
                Err(f) => {
                    if primera {
                        self.anotar(format!("IDENTIDAD de «{}»: {} ({:?})", e.nombre(), f.nombre(), f));
                    }
                    continue;
                }
            };
            match catalogo.candidatos(&identidad) {
                Ok(c) => {
                    let Some(candidato) = c.into_iter().next().filter(|c| c.familia == Video::NOMBRE) else { continue };
                    let id = self.siguiente_grafica;
                    self.siguiente_grafica = id.wrapping_add(1);
                    self.graficas.push(Grafica {
                        id,
                        aparato: String::from(e.nombre()),
                        candidato,
                        lugar: Lugar::Quieta,
                        vigia: None,
                        durmio: false,
                        intentos: 0,
                        proximo: None,
                    });
                    self.tomar_grafica(self.graficas.len() - 1, *e);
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
    fn tomar_grafica(&mut self, i: usize, entrada: EntradaAparato) {
        let Some(catalogo) = self.catalogo.clone() else { return };
        let g = &self.graficas[i];
        let (id, nombre, candidato) = (g.id, g.aparato.clone(), g.candidato.clone());
        let hecho = (|| {
            let identidad = self.aparatos.identidad(&entrada).con(&format!("IDENTIDAD de «{}»", nombre))?;
            let obtenido = self.aparatos.tomar(&nombre).con(&format!("OBTENER «{}»", nombre))?;
            let vigia = match &obtenido {
                Obtenido::Pci(a) => Some((a.duplicar_igual().con("ManijaDuplicar del aparato")?, senales::RETIRADO)),
                Obtenido::Remoto(c) => Some((c.duplicar_igual().con("ManijaDuplicar del canal del aparato")?, senales::PAR_CERRADO)),
                Obtenido::Acpi(..) => None,
            };
            let avisos = Avisos::nuevos(&self.puerto, BASE_CONTROLADOR + u64::from(id) * u64::from(POR_APARATO))?;
            let listo = Avisos::nuevos(&self.puerto, CLAVE_LISTOS)?;
            let mut recursos = Vec::new();
            if let Some(r) = &self.memoria_fisica {
                let copia = r.duplicar_igual().con("ManijaDuplicar de la memoria física")?;
                recursos.push((String::from(RECURSO_MEMORIA_FISICA), Recurso::desde_manija(copia)));
            }
            let fuente = Fuente { archivos: self.archivos.clone(), catalogo: catalogo.clone() };
            let listos = Arc::clone(&self.listos);
            let hilo = format!("carga {}", nombre);
            let cuerpo = move || {
                let arrancar = || {
                    let modulo = MODULOS.tomar(&candidato.modulo, || catalogo.modulo(&candidato.modulo, true))?;
                    let diario = Diario::nuevo(&format!("video: {}", nombre));
                    let aparato = para_el_modulo(&entrada, &identidad, obtenido, Arc::new(SinGpio))?;
                    let contexto = Contexto {
                        nombre,
                        aparato,
                        identidad,
                        dato: candidato.dato,
                        avisos,
                        firmware: Firmware::de(Arc::new(fuente)),
                        diario,
                        recursos,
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
            Ok::<Option<(Manija, u32)>, Fallo>(vigia)
        })();
        let g = &mut self.graficas[i];
        g.proximo = None;
        match hecho {
            Ok(vigia) => {
                g.vigia = vigia;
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
        self.anotar(texto);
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
        if let Some((v, senal)) = &g.vigia {
            if let Err(e) = self.puerto.observar(v, BASE_RETIRO + u64::from(id), *senal, modo_espera::NIVEL) {
                notas.push(format!("no se pudo vigilar el retiro de la gráfica: {} ({:?})", e.nombre(), e));
            }
        }
        g.lugar = Lugar::Lista(c);
        notas.into_iter().for_each(|n| self.guardar(n));
        // Lo que avisó mientras arrancaba: sin atenderlo no vuelve a avisar.
        let (suyos, otros) = core::mem::take(&mut self.avisos_guardados).into_iter().partition(|(de, _, _)| *de == id);
        self.avisos_guardados = otros;
        let suyos: Vec<(u32, u32, Paquete)> = suyos;
        for (_, numero, paquete) in suyos {
            self.atender_controlador(id, numero, &paquete);
        }
    }

    // --- La principal ---------------------------------------------------------------------

    /// Pone de principal la que más convenga de las que están listas; sin
    /// ninguna, la pantalla del firmware.
    fn elegir_principal(&mut self) {
        let mut mejor: Option<(usize, u32)> = None;
        for (i, g) in self.graficas.iter_mut().enumerate() {
            let Lugar::Lista(c) = &mut g.lugar else { continue };
            let vale = conviene(&mut ***c);
            if mejor.is_none_or(|(_, m)| vale > m) {
                mejor = Some((i, vale));
            }
        }
        if let Some((i, _)) = mejor {
            let g = &mut self.graficas[i];
            if let Lugar::Lista(controlador) = core::mem::replace(&mut g.lugar, Lugar::Principal) {
                self.principal = Some(Activo::Modulo { id: g.id, controlador });
                return;
            }
        }
        if matches!(self.principal, Some(Activo::Heredada(_))) {
            return;
        }
        self.principal = match self.recurso_pantalla.as_ref().map(Heredada::nueva) {
            Some(Ok(h)) => {
                self.anotar(String::from("ninguna gráfica en marcha: se sigue con la pantalla del firmware"));
                Some(Activo::Heredada(h))
            }
            Some(Err(f)) => {
                self.anotar(format!("ni gráfica ni pantalla del firmware: {}", f));
                None
            }
            None => None,
        };
    }

    /// Con la pantalla del firmware y sin nadie usándola, se pasa a una gráfica
    /// que ya esté lista.
    pub fn adoptar(&mut self) {
        let ocupada = self.salida.duena.is_some() || !self.superficies.is_empty();
        if self.dormido || ocupada || matches!(self.principal, Some(Activo::Modulo { .. })) {
            return;
        }
        if !self.graficas.iter().any(|g| matches!(g.lugar, Lugar::Lista(_))) {
            return;
        }
        self.elegir_principal();
        self.principal_nueva();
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
        self.salida.vaciar();
        self.superficies.clear();
        self.olvidar_espacios();
        self.principal = None;
        self.soltar_grafica(id);
        self.elegir_principal();
        self.principal_nueva();
        self.avisar(evento::RECUPERADO, 1, 0);
    }

    /// Queda sin controlador, y se vuelve a pedir en un rato.
    fn soltar_grafica(&mut self, id: u32) {
        let _ = self.puerto.cancelar_espera(BASE_RETIRO + u64::from(id));
        if let Some(g) = self.graficas.iter_mut().find(|g| g.id == id) {
            g.lugar = Lugar::Quieta;
            g.vigia = None;
            g.intentos = 1;
            g.proximo = Some(Instante::ahora().mas(REINTENTO));
        }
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
                self.contar_avisos(sucesos);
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
                self.tomar_grafica(i, e);
            }
        }
    }

    // --- Energía --------------------------------------------------------------------------

    /// Duerme las que no son la principal.
    pub fn suspender_otras(&mut self) {
        let mut notas = Vec::new();
        for g in &mut self.graficas {
            match &mut g.lugar {
                Lugar::Lista(c) => notas.extend(c.suspender()),
                Lugar::Arrancando => g.durmio = true,
                _ => {}
            }
        }
        notas.into_iter().for_each(|n| self.anotar_nota(n));
    }

    pub fn reanudar_otras(&mut self) {
        let (mut notas, mut perdidas) = (Vec::new(), Vec::new());
        for g in &mut self.graficas {
            let Lugar::Lista(c) = &mut g.lugar else { continue };
            match c.reanudar() {
                Ok(r) => notas.extend(r.notas),
                Err(f) => {
                    notas.push(format!("FALLO al reanudar la gráfica «{}»: {}", g.aparato, f));
                    perdidas.push(g.id);
                }
            }
        }
        notas.into_iter().for_each(|n| self.anotar_nota(n));
        perdidas.into_iter().for_each(|id| self.soltar_grafica(id));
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
                Lugar::Lista(c) => ("en marcha, sin usar", c.describir()),
            };
            s.push_str(&format!("gráfica «{}», módulo «{}»: {}\n{}", g.aparato, g.candidato.modulo, que, detalle));
        }
        s
    }
}
