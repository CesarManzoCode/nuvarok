//! El bucle del servicio: los aparatos (por el gestor), los clientes, los
//! permisos, la energía y el reparto de lo que dicen los controladores.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec::Vec;

use administrador::Cliente as Administrador;
use archivos::Cliente as Archivos;
use biblioteca as nv;
use comun::archivos::ErrorArchivos;
use controlador::cargador::Modulos;
use controlador::catalogo::Cliente as Catalogo;
use controlador::familias::Comun;
use controlador::familias::camara::{Camara, Consulta, Control, Suceso};
use controlador::gestor::{ANCHO, Ajustes, Cambio, Clave, Gestor, Politica};
use controlador::remoto::gpio::PorAdministrador;
use controlador::remoto::isp;
use controlador::remoto::{Escritor, Lector, acpi::FuenteGpio, acpi::SinGpio};
use controlador::smbios::Equipo as Placa;
use nv::canal::{Buzon, ManijaRecibida};
use nv::energia::{self, Oyente, REANUDADO, SUSPENDIENDO};
use nv::interfaz::{Paquete, TipoObjeto, derechos, modo_espera, senales};
use nv::tiempo::monotonico;
use nv::{Canal, Error, Manija, Puerto, Recurso, eprintln};

use crate::camaras::{Aviso, Camaras, Equipo, Negado};
use crate::permisos::{self, Clase, Decision, Permisos};
use crate::protocolo::{self, PETICION, operacion, suceso};
use crate::teclas::{self, Teclas};
use crate::tv::{MARCA_TV, Television};

/// Los módulos de controlador cargados en este proceso.
static MODULOS: Modulos = Modulos::nuevos();

const CLAVE_ENERGIA: u64 = 1;
const CLAVE_SALIDA: u64 = 2;
const CONEXIONES: u64 = 1 << 16;
const BASE_GESTOR: u64 = ANCHO;

const MAX_CONEXIONES: usize = 64;
const MAX_NOTAS: usize = 64;
/// Lo que cabe en una respuesta, dejando lugar a la cabecera.
const MAX_RESPUESTA: usize = 60 * 1024;
const TROZO_INFORME: usize = 30 * 1024;

/// Un suceso: su cabecera y sus datos.
pub fn mensaje(tipo: u32, id: u32, a: u64, b: u64, c: u64, datos: &[u8]) -> Vec<u8> {
    let mut m = Vec::with_capacity(32 + datos.len());
    m.extend_from_slice(&tipo.to_le_bytes());
    m.extend_from_slice(&id.to_le_bytes());
    m.extend_from_slice(&a.to_le_bytes());
    m.extend_from_slice(&b.to_le_bytes());
    m.extend_from_slice(&c.to_le_bytes());
    m.extend_from_slice(datos);
    m
}

struct Conexion {
    clave: u64,
    canal: Canal,
    /// Vacío: el dueño.
    programa: String,
    /// Puede abrir conexiones para programas suyos (`linux` para los de Linux).
    delegada: bool,
    /// Con la que se le quita a quien la recibió (`REVOCAR`); 0: con nada.
    marca: u32,
}

/// Dónde se guardan las reglas.
const DIRECTORIO: &str = "/sistema/camara";
const REGLAS: &str = "/sistema/camara/permisos";
const REGLAS_NUEVAS: &str = "/sistema/camara/permisos.nuevo";
/// Lo que se lee como mucho de ese archivo.
const MAX_ARCHIVO: usize = 128 * 1024;

/// Lo que se contesta a una petición.
#[derive(Default)]
struct Respuesta {
    valor: u64,
    datos: Vec<u8>,
    texto: String,
    manijas: Vec<Manija>,
}

impl Respuesta {
    fn valor(valor: u64) -> Respuesta {
        Respuesta { valor, ..Respuesta::default() }
    }

    fn datos(mut e: Escritor) -> Respuesta {
        Respuesta { datos: e.terminar(), ..Respuesta::default() }
    }

    /// Los de `lista` desde `desde` que quepan.
    fn lista<T>(lista: &[T], desde: u64, escribir: impl Fn(&mut Escritor, &T)) -> Respuesta {
        let desde = usize::try_from(desde).unwrap_or(usize::MAX).min(lista.len());
        let mut cuerpo = Vec::new();
        let mut van = 0u32;
        for x in &lista[desde..] {
            let mut e = Escritor::nuevo();
            escribir(&mut e, x);
            let uno = e.terminar();
            if cuerpo.len() + uno.len() > MAX_RESPUESTA {
                break;
            }
            cuerpo.extend_from_slice(&uno);
            van += 1;
        }
        let mut datos = van.to_le_bytes().to_vec();
        datos.extend_from_slice(&cuerpo);
        Respuesta { valor: lista.len() as u64, datos, ..Respuesta::default() }
    }
}

struct Servicio {
    puerto: Puerto,
    energia: Option<Oyente>,
    gestor: Gestor<Camara>,
    equipos: Vec<Equipo>,
    camaras: Camaras,
    tv: Television,
    conexiones: Vec<Conexion>,
    /// Los que pidieron saber lo que cambia, por su conexión.
    suscriptores: Vec<(u64, Buzon)>,
    siguiente: u64,
    permisos: Permisos,
    /// Por donde se guardan; sin él, lo decidido dura lo que el servicio.
    almacen: Option<Archivos>,
    /// Lo que ya se le preguntó al dueño y no contestó.
    preguntado: Vec<(String, Clase)>,
    notas: VecDeque<String>,
    /// Las capturas y los frontales parados al dormir.
    dormido: (Vec<u32>, Vec<u32>),
    /// La puerta al ISP de la gráfica, para las cámaras que van detrás de ella.
    puerta_isp: Option<isp::Cliente>,
    /// Los mandos a distancia de los sintonizadores.
    teclas: Teclas,
}

/// Corre el servicio en el hilo que lo llama. `canal` es la conexión del dueño.
/// Solo vuelve si no puede seguir.
/// La placa según SMBIOS; el recurso se suelta al leerla.
fn leer_placa(recurso: Option<Recurso>) -> Placa {
    let Some(recurso) = recurso else { return Placa::default() };
    match recurso.smbios() {
        Ok(tabla) => controlador::smbios::leer(&tabla),
        // Sin SMBIOS 3 en este equipo.
        Err(Error::NoEncontrado) => Placa::default(),
        Err(e) => {
            eprintln!("camara: no se pudo leer el SMBIOS: {} ({:?}); el cableado que depende de la placa no se aplica", e.nombre(), e);
            Placa::default()
        }
    }
}

pub fn servir(canal: Canal, administrador: Canal, catalogo: Arc<Catalogo>, equipo: Option<Recurso>) -> i64 {
    let puerto = match Puerto::crear() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("camara: PuertoCrear: {} ({:?})", e.nombre(), e);
            return -(e as i64);
        }
    };
    let energia = oyente(&puerto);
    let administrador = Administrador::nuevo(administrador);
    // Las líneas de un sensor son de quien maneja los pines.
    let gpio: Arc<dyn FuenteGpio> = match administrador.conectar() {
        Ok(a) => Arc::new(PorAdministrador::nuevo(a)),
        Err(e) => {
            eprintln!("camara: sin conexión propia para las líneas GPIO: {} ({:?}); las cámaras de portátil no encenderán", e.nombre(), e);
            Arc::new(SinGpio)
        }
    };
    let publicador = administrador
        .conectar()
        .inspect_err(|e| eprintln!("camara: sin conexión para publicar los mandos a distancia: {} ({:?})", e.nombre(), e))
        .ok();
    let ajustes = Ajustes {
        servicio: "camara",
        que: "cámara",
        base: BASE_GESTOR,
        politica: Politica::CRECIENTE,
        gpio,
        vecino_propio: None,
        entregar: None,
    };
    let gestor = match Gestor::nuevo(ajustes, &puerto, Some(administrador), Some(catalogo), &MODULOS) {
        Ok(g) => g,
        Err(e) => {
            eprintln!("camara: ManijaDuplicar del puerto: {} ({:?})", e.nombre(), e);
            return -(e as i64);
        }
    };
    let mut s = Servicio {
        puerto,
        energia,
        gestor,
        equipos: Vec::new(),
        camaras: {
            let mut c = Camaras::default();
            c.placa = leer_placa(equipo);
            c
        },
        tv: Television::default(),
        conexiones: Vec::new(),
        suscriptores: Vec::new(),
        siguiente: CONEXIONES,
        permisos: Permisos::default(),
        almacen: None,
        preguntado: Vec::new(),
        notas: VecDeque::new(),
        dormido: (Vec::new(), Vec::new()),
        puerta_isp: None,
        teclas: Teclas::nuevo(publicador),
    };
    if let Err(e) = s.conectar(canal, String::new(), false, 0) {
        eprintln!("camara: no se pudo observar su canal: {} ({:?})", e.nombre(), e);
        return -(e as i64);
    }
    let cambios = s.gestor.descubrir();
    s.aplicar(cambios);
    s.bucle()
}

fn oyente(puerto: &Puerto) -> Option<Oyente> {
    let o = energia::oyente("camara").and_then(|o| {
        puerto.observar(o.evento(), CLAVE_ENERGIA, senales::SENALADO, modo_espera::NIVEL)?;
        Ok(o)
    });
    o.inspect_err(|e| eprintln!("camara: sin los eventos de energía: {} ({:?}); no sabrá cuándo dormir ni reanudar", e.nombre(), e)).ok()
}

impl Servicio {
    fn conectar(&mut self, canal: Canal, programa: String, delegada: bool, marca: u32) -> Result<(), Error> {
        if self.conexiones.len() >= MAX_CONEXIONES {
            return Err(Error::SinRecursos);
        }
        let clave = self.siguiente;
        self.puerto.observar(&canal, clave, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL)?;
        // Nunca llegan a las claves del gestor.
        self.siguiente = self.siguiente.wrapping_add(1).clamp(CONEXIONES, BASE_GESTOR - 1);
        self.conexiones.push(Conexion { clave, canal, programa, delegada, marca });
        Ok(())
    }

    fn anotar(&mut self, texto: String) {
        if self.notas.len() >= MAX_NOTAS {
            self.notas.pop_front();
        }
        self.notas.push_back(texto);
    }

    fn bucle(&mut self) -> i64 {
        loop {
            let plazo = self.proximo_plazo();
            let suscritos = self.suscriptores.iter_mut().map(|(_, b)| b);
            let salida = self.camaras.vaciar_buzones().chain(self.tv.vaciar_buzones()).chain(suscritos);
            let salida = salida.chain(self.teclas.vaciar_buzones());
            nv::canal::vaciar_buzones(&self.puerto, CLAVE_SALIDA, salida);
            let paquetes = match self.puerto.esperar_varios(64, plazo) {
                Ok(p) => p,
                Err(Error::PlazoVencido | Error::Interrumpido) => Vec::new(),
                Err(e) => {
                    eprintln!("camara: PuertoEsperar falló: {} ({:?}); el servicio termina", e.nombre(), e);
                    return -(e as i64);
                }
            };
            for p in &paquetes {
                self.atender(p);
            }
            self.vencer();
        }
    }

    fn proximo_plazo(&self) -> i64 {
        let equipos = self.equipos.iter().filter_map(|e| e.controlador.proximo_plazo()).min();
        [equipos, self.tv.proximo_plazo()].into_iter().flatten().fold(self.gestor.proximo_plazo(), i64::min)
    }

    fn vencer(&mut self) {
        let cambios = self.gestor.vencer();
        self.aplicar(cambios);
        let ahora = monotonico();
        let vencidos: Vec<u32> =
            self.equipos.iter().filter(|e| e.controlador.proximo_plazo().is_some_and(|p| p <= ahora)).map(|e| e.id).collect();
        for id in vencidos {
            let Some(e) = self.equipos.iter_mut().find(|e| e.id == id) else { continue };
            let sucesos = e.controlador.vencer();
            self.repartir(id, sucesos);
        }
        self.tv.vencer(&mut self.equipos);
    }

    fn atender(&mut self, p: &Paquete) {
        match self.gestor.clave(p.clave) {
            Clave::Aviso { id, numero } => {
                let Some(e) = self.equipos.iter_mut().find(|e| e.id == id) else { return };
                let sucesos = e.controlador.atender(numero, p);
                self.repartir(id, sucesos);
            }
            Clave::Propia => {
                let cambios = self.gestor.atender(p.clave);
                self.aplicar(cambios);
            }
            Clave::Ajena => match p.clave {
                CLAVE_ENERGIA => self.atender_energia(),
                CLAVE_SALIDA => {}
                teclas::CLAVE_PROVEEDOR => self.teclas.atender_proveedor(&self.puerto),
                teclas::CLAVE_CLIENTE => self.teclas.atender_cliente(&self.puerto),
                c => self.atender_conexion(c),
            },
        }
    }

    // --- Aparatos -------------------------------------------------------------------------------

    fn aplicar(&mut self, cambios: Vec<Cambio<Camara>>) {
        for c in cambios {
            match c {
                Cambio::Nuevo(n) => {
                    let nombre = format!("camara{}", n.id);
                    let cambios = self.gestor.adoptar(&n, &nombre);
                    self.aplicar(cambios);
                }
                Cambio::Arrancado { id, mut controlador, notas } => {
                    let nombre = format!("camara{}", id);
                    if let Some(p) = controlador.como_energia() {
                        p.equipo(&self.camaras.placa);
                    }
                    if controlador.quiere_puerta_isp()
                        && let Some(p) = &self.puerta_isp
                    {
                        controlador.dar_puerta_isp(Box::new(p.clone()));
                    }
                    if !notas.is_empty() {
                        self.anotar(format!("{} arrancó mientras el sistema dormía: {}", nombre, notas.join("; ")));
                    }
                    self.equipos.retain(|e| e.id != id);
                    self.equipos.push(Equipo { id, nombre, controlador });
                    self.recomponer();
                }
                Cambio::Soltar { id } => self.soltar(id),
                Cambio::Quitado { id } => self.quitar(id),
                Cambio::Nota { id, texto, .. } => match id {
                    Some(id) => self.anotar(format!("camara{}: {}", id, texto)),
                    None => self.anotar(texto),
                },
            }
        }
    }

    /// Saca un equipo, parando antes lo que lo usa.
    fn quitar(&mut self, id: u32) {
        let Some(i) = self.equipos.iter().position(|e| e.id == id) else { return };
        let e = self.equipos.remove(i);
        if e.controlador.tiene_teclas() {
            self.teclas.soltar_apretadas();
        }
        self.recomponer();
        drop(e);
    }

    /// El aparato dejó de responder: se suelta y el gestor lo reintenta.
    fn soltar(&mut self, id: u32) {
        self.quitar(id);
        let nota = self.gestor.soltado(id);
        self.aplicar(nota.into_iter().collect());
    }

    fn recomponer(&mut self) {
        let mut avisos = Vec::new();
        let camaras = self.camaras.recomponer(&mut self.equipos, &mut avisos);
        let tv = self.tv.recomponer(&mut self.equipos);
        let hay_mando = self.equipos.iter().any(|e| e.controlador.tiene_teclas());
        self.teclas.ajustar(&self.puerto, hay_mando);
        self.avisar(avisos);
        if camaras || tv {
            self.publicar(&mensaje(suceso::CAMBIO, 0, 0, 0, 0, &[]), false);
        }
    }

    fn repartir(&mut self, id: u32, sucesos: Vec<Suceso>) {
        let mut avisos = Vec::new();
        for s in sucesos {
            match s {
                Suceso::Cuadro { camara, indice, largo, marca_ns, secuencia, defectuoso } => self.camaras.cuadro(
                    &mut self.equipos,
                    id,
                    camara,
                    indice,
                    largo,
                    marca_ns,
                    secuencia,
                    defectuoso,
                    &mut avisos,
                ),
                Suceso::Foto { camara, datos, abierto } => {
                    self.camaras.foto_del_aparato(id, camara, &datos, &abierto, &mut avisos);
                }
                Suceso::Control { camara, control, valor } => {
                    self.camaras.contar(id, camara, suceso::CONTROL, u64::from(control.numero()), valor as u64);
                }
                Suceso::Obturador { camara, cerrado } => {
                    self.camaras.contar(id, camara, suceso::OBTURADOR, u64::from(cerrado), 0);
                }
                Suceso::Disparador { camara, apretado } => {
                    self.camaras.contar(id, camara, suceso::DISPARADOR, u64::from(apretado), 0);
                }
                Suceso::Fallo { camara, texto } => {
                    self.anotar(format!("camara{}: {}", id, texto));
                    self.camaras.fallo_de(&mut self.equipos, id, camara, &texto, &mut avisos);
                    self.tv.fallo_de(&mut self.equipos, id, camara, &texto);
                }
                Suceso::Ts { frontal, datos } => self.tv.ts(&mut self.equipos, id, frontal, &datos),
                Suceso::Cambio => self.recomponer(),
                Suceso::Tecla { pagina, uso, presionada } => self.teclas.tecla(pagina, uso, presionada),
            }
        }
        self.avisar(avisos);
        if self.equipos.iter().any(|e| e.id == id && e.controlador.ausente()) {
            self.soltar(id);
        }
    }

    // --- Avisos ---------------------------------------------------------------------------------

    /// A los suscritos; con `solo_dueno`, solo a las conexiones del dueño.
    /// `true` si alguien lo recibe.
    fn publicar(&mut self, m: &[u8], solo_dueno: bool) -> bool {
        let conexiones = &self.conexiones;
        let mut alguien = false;
        self.suscriptores.retain_mut(|(c, b)| {
            if solo_dueno && !conexiones.iter().any(|x| x.clave == *c && x.programa.is_empty()) {
                return true;
            }
            match b.enviar(m) {
                Err(Error::ParCerrado) => false,
                otro => {
                    alguien |= otro.is_ok();
                    true
                }
            }
        });
        alguien
    }

    fn avisar(&mut self, avisos: Vec<Aviso>) {
        for a in avisos {
            match a {
                Aviso::EnUso { camara, en_uso, programa } => {
                    self.publicar(&mensaje(suceso::EN_USO, camara, u64::from(en_uso), 0, 0, programa.as_bytes()), true);
                }
                Aviso::Nota(t) => {
                    // Un fallo repetido en cada cuadro no llena las notas.
                    if self.notas.back() != Some(&t) {
                        self.anotar(t);
                    }
                }
            }
        }
    }

    // --- Permisos -------------------------------------------------------------------------------

    fn permitir(&mut self, programa: &str, clase: Clase) -> Result<(), Negado> {
        match self.permisos.decidir(programa, clase) {
            Decision::Permitir => Ok(()),
            Decision::Negar => {
                Err(Negado::nuevo(Error::SinDerechos, format!("el dueño no deja que «{}» use {}", programa, clase.nombre())))
            }
            Decision::Preguntar => {
                if !self.preguntado.iter().any(|(p, c)| p == programa && *c == clase) && self.preguntado.len() < MAX_NOTAS {
                    self.preguntado.push((String::from(programa), clase));
                }
                let m = mensaje(suceso::PEDIDO_PERMISO, 0, u64::from(clase.numero()), 0, 0, programa.as_bytes());
                // Con quién lo conteste mirando, se puede esperar la respuesta.
                let error = if self.publicar(&m, true) { Error::DebeEsperar } else { Error::SinDerechos };
                Err(Negado::nuevo(
                    error,
                    format!(
                        "{}{programa}» puede usar {}: «super-sudo camara permitir {programa} {}» lo deja dicho",
                        permisos::PREGUNTA,
                        clase.nombre(),
                        clase.palabra()
                    ),
                ))
            }
        }
    }

    /// Lee las reglas guardadas y desde ahora las escribe ahí.
    fn usar_almacen(&mut self, a: Archivos) -> Result<(), Negado> {
        let mal = |que: &str, e: archivos::ErrorServicio| Negado::nuevo(Error::NoEncontrado, format!("{}: {}", que, e));
        for d in ["/sistema", DIRECTORIO] {
            match a.crear_directorio(d, 0o700) {
                Err(e) if !e.es(ErrorArchivos::YaExiste) => return Err(mal(d, e)),
                _ => {}
            }
        }
        match a.leer_todo(REGLAS) {
            Ok(b) => {
                let texto = String::from_utf8_lossy(&b[..b.len().min(MAX_ARCHIVO)]);
                let malas = self.permisos.leer(&texto);
                if malas > 0 {
                    self.anotar(format!("{}: {} líneas que no se entienden", REGLAS, malas));
                }
            }
            Err(e) if e.es(ErrorArchivos::NoExiste) => {}
            // Sin poder leerlas no se pisan.
            Err(e) => return Err(mal(REGLAS, e)),
        }
        self.almacen = Some(a);
        Ok(())
    }

    fn guardar_reglas(&mut self) -> Result<(), Negado> {
        let Some(a) = &self.almacen else { return Ok(()) };
        let texto = self.permisos.escribir();
        // Primero el nuevo entero y luego el cambio de nombre.
        a.escribir_archivo(REGLAS_NUEVAS, texto.as_bytes(), 0o600)
            .and_then(|()| a.vaciar_todo())
            .and_then(|()| a.renombrar(REGLAS_NUEVAS, REGLAS))
            .map_err(|e| Negado::nuevo(Error::NoEncontrado, format!("la regla vale, pero no se pudo guardar en {}: {}", REGLAS, e)))
    }

    /// Lo que ya no se permite se corta.
    fn cortar(&mut self, clase: Clase) {
        let permisos = &self.permisos;
        let negado = |_, p: &str| permisos.decidir(p, clase) == Decision::Negar;
        let motivo = "el dueño quitó el permiso";
        match clase {
            Clase::Camara => {
                let mut avisos = Vec::new();
                self.camaras.cerrar_de(&mut self.equipos, negado, Some(motivo), &mut avisos);
                self.avisar(avisos);
            }
            Clase::Television => self.tv.cerrar_de(&mut self.equipos, negado, Some(motivo)),
        }
    }

    /// La puerta al ISP, para las cámaras que la esperan, las de ahora y las que
    /// aparezcan.
    fn dar_puerta_isp(&mut self, canal: Canal) {
        let puerta = isp::Cliente::nuevo(canal);
        for e in &mut self.equipos {
            if e.controlador.quiere_puerta_isp() {
                e.controlador.dar_puerta_isp(Box::new(puerta.clone()));
            }
        }
        self.puerta_isp = Some(puerta);
    }

    fn fijar_permiso(&mut self, programa: &str, clase: Clase, decision: Option<Decision>) -> Result<(), Negado> {
        if !self.permisos.fijar(programa, clase, decision) {
            return Err(Negado::nuevo(Error::SinRecursos, "no caben más reglas, o ese nombre no vale"));
        }
        self.preguntado.retain(|(p, c)| !(*c == clase && (programa.is_empty() || p == programa)));
        self.cortar(clase);
        self.guardar_reglas()
    }

    // --- Clientes -------------------------------------------------------------------------------

    fn marca_de(&self, clave: u64) -> u32 {
        self.conexiones.iter().find(|c| c.clave == clave).map_or(0, |c| c.marca)
    }

    fn cerrar_conexion(&mut self, clave: u64) {
        let _ = self.puerto.cancelar_espera(clave);
        self.conexiones.retain(|c| c.clave != clave);
        self.suscriptores.retain(|(c, _)| *c != clave);
        let mut avisos = Vec::new();
        self.camaras.cerrar_de(&mut self.equipos, |c, _| c == clave, None, &mut avisos);
        self.tv.cerrar_de(&mut self.equipos, |c, _| c == clave, None);
        self.avisar(avisos);
    }

    fn atender_conexion(&mut self, clave: u64) {
        loop {
            let Some(c) = self.conexiones.iter().find(|c| c.clave == clave) else { return };
            let p = match c.canal.leer_peticion() {
                Ok(p) => p,
                Err(Error::DebeEsperar) => return,
                Err(Error::FormatoInvalido | Error::Interrumpido) => continue,
                Err(e) => {
                    if e != Error::ParCerrado {
                        eprintln!("camara: no se pudo leer una petición: {} ({:?}); se cierra esa conexión", e.nombre(), e);
                    }
                    self.cerrar_conexion(clave);
                    return;
                }
            };
            let (programa, delegada) = (c.programa.clone(), c.delegada);
            let resultado = self.pedido(clave, &programa, delegada, &p.datos, p.manijas);
            let (estado, r) = match resultado {
                Ok(r) => (0, r),
                Err(n) => (-(n.error as i64) as i32, Respuesta { texto: n.texto, ..Respuesta::default() }),
            };
            let mut m = Vec::with_capacity(16 + r.texto.len() + r.datos.len());
            m.extend_from_slice(&estado.to_le_bytes());
            m.extend_from_slice(&(r.texto.len() as u32).to_le_bytes());
            m.extend_from_slice(&r.valor.to_le_bytes());
            m.extend_from_slice(r.texto.as_bytes());
            m.extend_from_slice(&r.datos);
            // Si ya cerró, la próxima lectura lo dice.
            if let Some(c) = self.conexiones.iter().find(|c| c.clave == clave) {
                let _ = c.canal.responder_con_manijas(p.id, &m, r.manijas);
            }
        }
    }

    fn pedido(
        &mut self,
        conexion: u64,
        programa: &str,
        delegada: bool,
        datos: &[u8],
        manijas: Vec<ManijaRecibida>,
    ) -> Result<Respuesta, Negado> {
        let mal = || Negado::nuevo(Error::FormatoInvalido, "una petición mal formada");
        // `inicio` une así las conexiones que repartió antes de lanzar el servicio.
        if datos.len() < PETICION && datos.first_chunk::<4>() == Some(&operacion::UNIR.to_le_bytes()) {
            let canal = manijas.into_iter().find(|m| m.tipo == Some(TipoObjeto::Canal));
            let canal = canal.ok_or_else(|| Negado::nuevo(Error::TipoIncorrecto, "falta el canal de la conexión"))?;
            // La conexión nueva tiene la identidad de la que la pide.
            let marca = self.marca_de(conexion);
            self.conectar(Canal::desde_manija(canal.manija), String::from(programa), delegada, marca)
                .map_err(|e| Negado::nuevo(e, "no se pudo abrir la conexión"))?;
            return Ok(Respuesta::default());
        }
        if datos.len() < PETICION {
            return Err(mal());
        }
        let mut l = Lector::nuevo(datos);
        let (op, id, a, b) = (l.u32()?, l.u32()?, l.u64()?, l.u64()?);
        let cuerpo = &datos[PETICION..];
        let mut l = Lector::nuevo(cuerpo);
        let mut canal = manijas.into_iter().find(|m| m.tipo == Some(TipoObjeto::Canal)).map(|m| Canal::desde_manija(m.manija));
        let mut canal = move || canal.take().ok_or_else(|| Negado::nuevo(Error::TipoIncorrecto, "falta el canal de los sucesos"));
        let dueno = || {
            if programa.is_empty() { Ok(()) } else { Err(Negado::nuevo(Error::SinDerechos, "eso es del dueño")) }
        };
        let control = || Control::de_numero(u32::try_from(a).unwrap_or(u32::MAX)).ok_or_else(mal);
        let extension = || ((a >> 8) as u8, a as u8);
        let pequeno = || u32::try_from(a).map_err(|_| mal());
        let avisos = &mut Vec::new();
        let r = match op {
            operacion::INFORME => {
                let texto = self.informe();
                let desde = usize::try_from(a).unwrap_or(usize::MAX).min(texto.len());
                let trozo = &texto.as_bytes()[desde..texto.len().min(desde.saturating_add(TROZO_INFORME))];
                // El trozo puede cortar un carácter: viaja como datos.
                Respuesta { valor: texto.len() as u64, datos: trozo.to_vec(), ..Respuesta::default() }
            }
            operacion::CAMARAS => {
                Respuesta::lista(&self.camaras.informes(), a, |e, (n, i)| protocolo::escribir_camara(e, *n, i))
            }
            operacion::CONTROLES => {
                Respuesta::lista(&self.camaras.controles(&mut self.equipos, id)?, a, protocolo::escribir_control)
            }
            operacion::LEER_CONTROL => Respuesta::valor(self.camaras.leer_control(&mut self.equipos, id, control()?)? as u64),
            operacion::FIJAR_CONTROL => {
                self.permitir(programa, Clase::Camara)?;
                self.camaras.fijar_control(&mut self.equipos, id, control()?, b as i64)?;
                Respuesta::default()
            }
            operacion::EXTENSIONES => {
                Respuesta::lista(&self.camaras.extensiones(&mut self.equipos, id)?, a, protocolo::escribir_extension)
            }
            operacion::CONSULTAR_EXTENSION => {
                self.permitir(programa, Clase::Camara)?;
                let (unidad, selector) = extension();
                let consulta = match b {
                    0 => Consulta::Actual,
                    1 => Consulta::Minimo,
                    2 => Consulta::Maximo,
                    3 => Consulta::Paso,
                    4 => Consulta::Defecto,
                    5 => Consulta::Largo,
                    6 => Consulta::Capacidades,
                    _ => return Err(mal()),
                };
                let datos = self.camaras.consultar_extension(&mut self.equipos, id, unidad, selector, consulta)?;
                Respuesta { datos, ..Respuesta::default() }
            }
            operacion::FIJAR_EXTENSION => {
                self.permitir(programa, Clase::Camara)?;
                let (unidad, selector) = extension();
                self.camaras.fijar_extension(&mut self.equipos, id, unidad, selector, cuerpo)?;
                Respuesta::default()
            }
            operacion::ABRIR => {
                self.permitir(programa, Clase::Camara)?;
                let pedido = protocolo::leer_pedido(&mut l)?;
                let (flujo, abierto, buferes) =
                    self.camaras.abrir(&mut self.equipos, conexion, programa, id, &pedido, pequeno()?, canal()?)?;
                let mut e = Escritor::nuevo();
                protocolo::escribir_abierto(&mut e, &abierto);
                let mut r = Respuesta::datos(e);
                r.valor = u64::from(flujo);
                for bufer in &buferes {
                    // El programa solo lee: el servicio sigue siendo quien escribe.
                    let copia = bufer
                        .memoria()
                        .duplicar(derechos::LEER | derechos::MAPEAR | derechos::TRANSFERIR | derechos::LEER_PROPIEDADES)
                        .map_err(|e| Negado::nuevo(e, "no se pudo compartir un búfer"))?;
                    r.manijas.push(copia);
                }
                r
            }
            operacion::EMPEZAR => {
                self.camaras.empezar(&mut self.equipos, conexion, id, avisos)?;
                Respuesta::default()
            }
            operacion::DEVOLVER => {
                self.camaras.devolver(conexion, id, pequeno()?)?;
                Respuesta::default()
            }
            operacion::CERRAR => {
                if id & MARCA_TV != 0 {
                    self.tv.cerrar(&mut self.equipos, conexion, id)?;
                } else {
                    self.camaras.cerrar(&mut self.equipos, conexion, id, avisos)?;
                }
                Respuesta::default()
            }
            operacion::FOTO => {
                self.permitir(programa, Clase::Camara)?;
                let pedido = protocolo::leer_pedido(&mut l)?;
                self.camaras.foto(&mut self.equipos, conexion, programa, id, &pedido, canal()?, avisos)?;
                Respuesta::default()
            }
            operacion::FRONTALES => {
                Respuesta::lista(&self.tv.informes(), a, |e, (n, i)| protocolo::escribir_frontal(e, *n, i))
            }
            operacion::SINTONIZAR => {
                self.permitir(programa, Clase::Television)?;
                let parametros = protocolo::leer_parametros(&mut l)?;
                self.tv.sintonizar(&mut self.equipos, conexion, id, parametros)?;
                Respuesta::default()
            }
            operacion::SENAL => {
                let mut e = Escritor::nuevo();
                protocolo::escribir_senal(&mut e, &self.tv.senal(&mut self.equipos, id)?);
                Respuesta::datos(e)
            }
            operacion::PROGRAMAS => {
                self.permitir(programa, Clase::Television)?;
                Respuesta::lista(&self.tv.programas(&mut self.equipos, id)?, a, protocolo::escribir_programa)
            }
            operacion::ABRIR_TS => {
                self.permitir(programa, Clase::Television)?;
                let programa_tv = u16::try_from(a).map_err(|_| mal())?;
                let pids: Vec<u16> = cuerpo.chunks_exact(2).take(256).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
                let escucha = self.tv.abrir(&mut self.equipos, conexion, programa, id, programa_tv, &pids, canal()?)?;
                Respuesta::valor(u64::from(escucha))
            }
            operacion::SUSCRIBIR => {
                let canal = canal()?;
                self.suscriptores.retain(|(c, _)| *c != conexion);
                self.suscriptores.push((conexion, Buzon::nuevo(canal)));
                Respuesta::default()
            }
            operacion::PERMISOS => {
                dueno()?;
                Respuesta::lista(&self.permisos.lista(), a, |e, (p, c, d)| {
                    e.u32(c.numero()).u32(d.numero()).texto(p);
                })
            }
            operacion::FIJAR_PERMISO => {
                dueno()?;
                let clase = Clase::de_numero(pequeno()?).ok_or_else(mal)?;
                let decision = match b {
                    3 => None,
                    n => Some(u32::try_from(n).ok().and_then(Decision::de_numero).ok_or_else(mal)?),
                };
                self.fijar_permiso(&protocolo::texto_de(cuerpo), clase, decision)?;
                Respuesta::default()
            }
            operacion::CONECTAR => {
                if !delegada {
                    dueno()?;
                }
                if cuerpo.len() > permisos::MAX_NOMBRE || !permisos::nombre_valido(&protocolo::texto_de(cuerpo)) {
                    return Err(mal());
                }
                let pedido = protocolo::texto_de(cuerpo);
                // Lo que abre un delegado lleva siempre su nombre delante: no
                // puede hacerse pasar por el dueño ni por otro.
                let nombre = if delegada { format!("{}:{}", programa, pedido) } else { pedido };
                let canal = canal()?;
                // La marca de quien la pide no se puede soltar.
                let marca = match self.marca_de(conexion) {
                    0 => pequeno()?,
                    m => m,
                };
                self.conectar(canal, nombre, false, marca).map_err(|e| Negado::nuevo(e, "no se pudo abrir la conexión"))?;
                Respuesta::default()
            }
            operacion::PUERTA_ISP => {
                dueno()?;
                if self.marca_de(conexion) != 0 {
                    return Err(Negado::nuevo(Error::SinDerechos, "eso es del sistema"));
                }
                self.dar_puerta_isp(canal()?);
                Respuesta::default()
            }
            operacion::REVOCAR => {
                dueno()?;
                let marca = pequeno()?;
                if self.marca_de(conexion) != 0 || marca == 0 {
                    return Err(Negado::nuevo(Error::SinDerechos, "eso es del sistema"));
                }
                let suyas: Vec<u64> = self.conexiones.iter().filter(|c| c.marca == marca).map(|c| c.clave).collect();
                for clave in suyas {
                    self.cerrar_conexion(clave);
                }
                Respuesta::default()
            }
            operacion::DELEGAR => {
                dueno()?;
                if self.marca_de(conexion) != 0 {
                    return Err(Negado::nuevo(Error::SinDerechos, "eso es del sistema"));
                }
                let nombre = protocolo::texto_de(cuerpo);
                if nombre.is_empty() || !permisos::nombre_valido(&nombre) {
                    return Err(mal());
                }
                let canal = canal()?;
                self.conectar(canal, nombre, true, 0).map_err(|e| Negado::nuevo(e, "no se pudo abrir la conexión"))?;
                Respuesta::default()
            }
            operacion::ALMACEN => {
                dueno()?;
                if self.marca_de(conexion) != 0 {
                    return Err(Negado::nuevo(Error::SinDerechos, "eso es del sistema"));
                }
                let canal = canal()?;
                self.usar_almacen(Archivos::nuevo(canal))?;
                Respuesta::default()
            }
            operacion::CONFIGURAR => {
                dueno()?;
                if self.marca_de(conexion) != 0 {
                    return Err(Negado::nuevo(Error::SinDerechos, "eso es del sistema"));
                }
                let mut reglas = Vec::new();
                for linea in protocolo::texto_de(cuerpo).lines() {
                    let mut partes = linea.splitn(3, '\t');
                    let regla =
                        (partes.next().and_then(Clase::de_palabra), partes.next().and_then(Decision::de_palabra), partes.next());
                    let (Some(c), Some(d), Some(p)) = regla else { return Err(mal()) };
                    reglas.push((String::from(p), c, d));
                }
                self.permisos.configurar(reglas);
                self.preguntado.clear();
                self.cortar(Clase::Camara);
                self.cortar(Clase::Television);
                Respuesta::default()
            }
            operacion::PEDIDOS => {
                dueno()?;
                Respuesta::lista(&self.preguntado, a, |e, (p, c)| {
                    e.u32(c.numero()).u32(Decision::Preguntar.numero()).texto(p);
                })
            }
            _ => return Err(Negado::nuevo(Error::NoSoportado, format!("la operación {} no existe", op))),
        };
        let avisos = core::mem::take(avisos);
        self.avisar(avisos);
        Ok(r)
    }

    fn informe(&self) -> String {
        let mut t = String::new();
        for e in &self.equipos {
            t.push_str(&format!("{} (módulo «{}»):\n", e.nombre, e.controlador.modulo().nombre()));
            for linea in e.controlador.describir().lines().chain(e.controlador.diario().iter().map(String::as_str)) {
                t.push_str("  ");
                t.push_str(linea);
                t.push('\n');
            }
        }
        if self.equipos.is_empty() {
            t.push_str("ninguna cámara ni sintonizador en marcha\n");
        }
        t.push_str(&self.camaras.describir());
        t.push_str(&self.tv.describir());
        for n in &self.notas {
            t.push_str(n);
            t.push('\n');
        }
        t
    }

    // --- Energía --------------------------------------------------------------------------------

    fn atender_energia(&mut self) {
        let Some(mascara) = self.energia.as_ref().map(Oyente::leer) else { return };
        if mascara & SUSPENDIENDO != 0 {
            self.suspender();
            if let Some(o) = &self.energia {
                o.confirmar();
            }
        }
        if mascara & REANUDADO != 0 {
            self.reanudar();
        }
    }

    /// Primero las capturas (que apagan los sensores) y después los equipos.
    fn suspender(&mut self) {
        self.dormido = (self.camaras.suspender(&mut self.equipos), self.tv.suspender(&mut self.equipos));
        self.gestor.dormir();
        let mut notas = Vec::new();
        for e in &mut self.equipos {
            let hecho = e.controlador.suspender();
            notas.push(format!("{} antes de dormir: {}", e.nombre, hecho.join("; ")));
        }
        for n in notas {
            self.anotar(n);
        }
        self.gestor.dormidos();
    }

    fn reanudar(&mut self) {
        self.gestor.despertar();
        let mut resultados = Vec::new();
        for e in &mut self.equipos {
            resultados.push((e.id, e.nombre.clone(), e.controlador.reanudar()));
        }
        let (mut retomados, mut fallidos) = (0u32, 0u32);
        for (id, nombre, r) in resultados {
            match r {
                Ok(r) => {
                    retomados = retomados.saturating_add(u32::from(r.retomado));
                    self.anotar(format!("{} reanudado: {}", nombre, r.notas.join("; ")));
                }
                Err(f) => {
                    fallidos = fallidos.saturating_add(1);
                    self.anotar(format!("{} no volvió tras dormir: {}", nombre, f));
                    self.soltar(id);
                }
            }
        }
        if let Some(o) = &self.energia {
            for _ in 0..retomados {
                o.anotar_reanudado(true, false);
            }
            for _ in 0..fallidos {
                o.anotar_reanudado(false, true);
            }
        }
        let (camaras, frontales) = core::mem::take(&mut self.dormido);
        let mut avisos = Vec::new();
        self.camaras.reanudar(&mut self.equipos, &camaras, &mut avisos);
        self.tv.reanudar(&mut self.equipos, &frontales);
        self.avisar(avisos);
    }
}
