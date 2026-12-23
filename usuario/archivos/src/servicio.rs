//! El servicio de archivos: su estado, el bucle de eventos, las conexiones,
//! la escritura diferida, la energía y la presión de memoria.
//!
//! Corre en **un solo hilo** (el que llama a `atender`): un puerto recibe lo
//! que llega por todas las conexiones, los eventos de energía, la señal de
//! presión de memoria del grupo, los paquetes del paginador de los archivos
//! mapeados y el aviso del hilo de escritura diferida. Una petición se
//! atiende entera antes de empezar la siguiente, así que ni los volúmenes ni
//! las cachés necesitan candados, y lo que un formato escribe nunca se
//! adelanta a una barrera (`vaciar`).
//!
//! # Escritura diferida
//! Un hilo propio (`hilo_diferido`) mira, sin tocar nada del estado, el
//! instante en que vence lo sucio más viejo (que el hilo del servicio publica
//! en `Compartido::vence_ns` tras cada evento) y, al llegar, encola en el
//! puerto un aviso para que el hilo del servicio lleve al medio lo vencido.
//! Así el vaciado nunca corre a la vez que una petición.
//!
//! # Energía
//! Como `disco` y `red`: `SUSPENDIENDO` lleva **todo** al medio antes de dar
//! la conformidad (`confirmar`); `REANUDADO` solo se anota.
//!
//! # Presión de memoria
//! Al activarse `PRESION_MEMORIA` (o `MEMORIA_CRITICA`) en el grupo, se
//! sueltan las páginas y los bloques limpios menos usados hasta que la señal
//! se apague o no quede nada limpio; si sigue (o es crítica), se lleva lo
//! sucio al medio y se suelta también. Lo sucio nunca se suelta sin escribirlo.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicI64, Ordering};

use biblioteca as nv;
use nv::canal::Peticion as PeticionCanal;
use nv::energia::{self, Oyente, REANUDADO, SUSPENDIENDO};
use nv::hilo::{self, HiloUnido};
use nv::interfaz::{Paquete, modo_espera, senales};
use nv::tiempo::{Instante, monotonico, pared};
use nv::{Canal, Error, Grupo, Paginador, Puerto, eprintln};
use comun::archivos::{Credencial, ErrorArchivos, Permisos, Tiempo};

use crate::bloques::CacheBloques;
use crate::codec::{Escritor, Lector};
use crate::estado::{
    Candado, Compartido, Conexion, Ctx, Espacio, Fallo, IdEspacio, IdMontaje, Mapeo, Montaje, Salida, Ubicacion, Volumen,
};
use crate::formatos::Formato;
use crate::paginas::{CachePaginas, IdVolumen};
use crate::protocolo::{
    Configuracion, Estadisticas, Peticion, Respuesta, codificar_error, operacion,
};

/// Las claves de conexión van desde aquí.
pub const BASE_CONEXION: u64 = 1 << 32;
/// Las claves de mapeo (paquetes del paginador) van desde aquí.
pub const BASE_PAGINADOR: u64 = 2 << 32;
const CLAVE_ENERGIA: u64 = 1;
const CLAVE_GRUPO: u64 = 2;
const CLAVE_DIFERIDO: u64 = 3;

/// Nombre con que el servicio se anota para los eventos de energía.
const NOMBRE_ENERGIA: &str = "archivos";

/// Valores de la configuración al arrancar.
pub const CONFIGURACION_PREDETERMINADA: Configuracion = Configuracion {
    plazo_ms: 5_000,
    maximo_sucio_paginas: 4_096,
    maximo_paginas: 16_384,
    maximo_bloques_bytes: 16 * 1024 * 1024,
    anticipacion_maxima: 32,
    maximo_abiertos: 65_536,
};

/// Espera tras la que se vuelve a mirar si sigue la presión de memoria.
const ESPERA_PRESION_NS: i64 = 1_000_000_000;
/// Espera tras la que se reintenta cerrar una caché de bloques que falló.
const ESPERA_CIERRE_NS: i64 = 1_000_000_000;

/// El servicio.
pub struct Servicio {
    pub(crate) puerto: Arc<Puerto>,
    pub(crate) energia: Option<Oyente>,
    pub(crate) paginador: Option<Paginador>,
    pub(crate) grupo: Option<Grupo>,
    pub(crate) formatos: Vec<Formato>,
    pub(crate) conexiones: BTreeMap<u64, Conexion>,
    pub(crate) siguiente_conexion: u64,
    pub(crate) espacios: BTreeMap<IdEspacio, Espacio>,
    pub(crate) siguiente_espacio: IdEspacio,
    pub(crate) espacio_principal: IdEspacio,
    pub(crate) montajes: BTreeMap<IdMontaje, Montaje>,
    pub(crate) siguiente_montaje: IdMontaje,
    pub(crate) montado_en: BTreeMap<Ubicacion, IdMontaje>,
    pub(crate) volumenes: BTreeMap<IdVolumen, Volumen>,
    pub(crate) siguiente_volumen: IdVolumen,
    pub(crate) paginas: CachePaginas,
    pub(crate) mapeos: BTreeMap<u64, Mapeo>,
    pub(crate) siguiente_mapeo: u64,
    /// Candados de tramos de cada nodo de cada volumen.
    pub(crate) candados: BTreeMap<(IdVolumen, u64), Vec<Candado>>,
    /// Para los nombres de paso (sin nombre, intercambiar).
    pub(crate) siguiente_paso: u64,
    /// Paquetes que se sacaron del puerto mientras se esperaba otra cosa.
    pub(crate) pendientes: VecDeque<Paquete>,
    pub(crate) config: Configuracion,
    pub(crate) est: Estadisticas,
    pub(crate) compartido: Arc<Compartido>,
    pub(crate) hilo: Option<HiloUnido>,
    pub(crate) cierres_fallidos: Vec<(String, CacheBloques)>,
    pub(crate) rearmar_presion: Option<i64>,
    /// La hora de la petición que se atiende (reloj de pared).
    pub(crate) hora: Tiempo,
    /// El instante de la petición que se atiende (reloj monotónico, ns).
    pub(crate) ahora_ns: i64,
    /// Qué se estaba haciendo (la ruta), para el texto de un fallo.
    pub(crate) contexto: String,
    /// Lo que un formato dijo de por qué no pudo montar (D-035): se agrega al
    /// texto del fallo que recibe quien montó.
    pub(crate) motivo_montaje: String,
}

fn nombre_de_operacion(op: u32) -> &'static str {
    match op {
        operacion::ABRIR => "abrir",
        operacion::CERRAR => "cerrar",
        operacion::LEER => "leer",
        operacion::ESCRIBIR => "escribir",
        operacion::LEER_MEMORIA => "leer a memoria",
        operacion::ESCRIBIR_MEMORIA => "escribir desde memoria",
        operacion::POSICION => "posición",
        operacion::ATRIBUTOS => "atributos",
        operacion::ATRIBUTOS_RUTA => "atributos de la ruta",
        operacion::CAMBIAR => "cambiar atributos",
        operacion::CAMBIAR_RUTA => "cambiar atributos de la ruta",
        operacion::LEER_DIRECTORIO => "leer directorio",
        operacion::CREAR_DIRECTORIO => "crear directorio",
        operacion::CREAR_SIMBOLICO => "crear enlace simbólico",
        operacion::LEER_ENLACE => "leer enlace simbólico",
        operacion::ENLAZAR => "enlazar",
        operacion::RENOMBRAR => "renombrar",
        operacion::BORRAR => "borrar",
        operacion::QUITAR_DIRECTORIO => "quitar directorio",
        operacion::VACIAR => "vaciar",
        operacion::MONTAR => "montar",
        operacion::DESMONTAR => "desmontar",
        operacion::MONTAJES => "montajes",
        operacion::INFO_VOLUMEN => "información del volumen",
        operacion::CREAR_CONEXION => "crear conexión",
        operacion::CREDENCIAL => "credencial",
        operacion::MAPEAR => "mapear",
        operacion::DESMAPEAR => "desmapear",
        operacion::ESTADISTICAS => "estadísticas",
        operacion::ENERGIA => "energía",
        operacion::CONFIGURAR => "configurar",
        operacion::ACCESO => "acceso",
        operacion::REVOCAR => "revocar conexión",
        operacion::RESOLVER => "resolver",
        operacion::CREAR_NODO => "crear nodo especial",
        operacion::LEER_EXTENDIDO => "leer atributo extendido",
        operacion::FIJAR_EXTENDIDO => "fijar atributo extendido",
        operacion::LISTAR_EXTENDIDOS => "listar atributos extendidos",
        operacion::BLOQUEAR => "bloquear",
        operacion::CREAR_SIN_NOMBRE => "crear sin nombre",
        _ => "operación desconocida",
    }
}

impl Servicio {
    /// Prepara el servicio: su puerto, la suscripción a energía y presión,
    /// el espacio de nombres principal (con una raíz en memoria), la primera
    /// conexión (la del dueño de la máquina) y el hilo de escritura diferida.
    pub fn nuevo(
        canal: Canal,
        grupo: Option<Grupo>,
        formatos: Vec<Formato>,
    ) -> Result<Servicio, (&'static str, Error)> {
        let puerto = Arc::new(Puerto::crear().map_err(|e| ("PuertoCrear", e))?);
        let energia = Self::oyente_de_energia(&puerto);
        let paginador = match Paginador::crear(0) {
            Ok(p) => Some(p),
            Err(e) => {
                eprintln!("archivos: no hay paginador de usuario ({}): no se podrán mapear archivos", e.nombre());
                None
            }
        };
        let compartido = Arc::new(Compartido {
            vence_ns: AtomicI64::new(i64::MAX),
            pedido: AtomicBool::new(false),
            parar: AtomicBool::new(false),
        });
        let config = CONFIGURACION_PREDETERMINADA;
        let mut s = Servicio {
            puerto,
            energia,
            paginador,
            grupo,
            formatos,
            conexiones: BTreeMap::new(),
            siguiente_conexion: 1,
            espacios: BTreeMap::new(),
            siguiente_espacio: 1,
            espacio_principal: 0,
            montajes: BTreeMap::new(),
            siguiente_montaje: 1,
            montado_en: BTreeMap::new(),
            volumenes: BTreeMap::new(),
            siguiente_volumen: 1,
            paginas: CachePaginas::nueva(
                config.maximo_paginas as usize,
                config.maximo_sucio_paginas as usize,
                config.anticipacion_maxima as u32,
            ),
            mapeos: BTreeMap::new(),
            siguiente_mapeo: 1,
            candados: BTreeMap::new(),
            siguiente_paso: 1,
            pendientes: VecDeque::new(),
            config,
            est: Estadisticas::default(),
            compartido,
            hilo: None,
            cierres_fallidos: Vec::new(),
            rearmar_presion: None,
            hora: Tiempo::ORIGEN,
            ahora_ns: 0,
            contexto: String::new(),
            motivo_montaje: String::new(),
        };
        s.actualizar_hora();
        if let Some(g) = &s.grupo {
            s.puerto
                .observar(
                    g.manija(),
                    CLAVE_GRUPO,
                    senales::PRESION_MEMORIA | senales::MEMORIA_CRITICA,
                    modo_espera::UNA_VEZ,
                )
                .map_err(|e| ("ObjetoEsperarAsincrono (grupo)", e))?;
        }
        let espacio = s
            .crear_espacio_nuevo(0, 0, Permisos::desde_bits(0o755), true)
            .map_err(|_| ("crear el espacio de nombres", Error::SinMemoria))?;
        s.espacio_principal = espacio;
        s.agregar_conexion(canal, Credencial::dueno_de_la_maquina(0, 0), espacio, false, None)
            .map_err(|e| ("ObjetoEsperarAsincrono", e))?;
        let puerto = s.puerto.clone();
        let compartido = s.compartido.clone();
        let unido = hilo::lanzar("archivos-diferido", move || hilo_diferido(puerto, compartido))
            .map_err(|e| ("HiloCrear", e))?;
        s.hilo = Some(unido);
        Ok(s)
    }

    fn oyente_de_energia(puerto: &Puerto) -> Option<Oyente> {
        match energia::oyente(NOMBRE_ENERGIA) {
            Ok(o) => match puerto.observar(o.evento(), CLAVE_ENERGIA, senales::SENALADO, modo_espera::NIVEL) {
                Ok(()) => Some(o),
                Err(e) => {
                    eprintln!(
                        "archivos: no se pudo observar los eventos de energía: {} ({:?}); no llevará todo al medio antes de dormir",
                        e.nombre(),
                        e
                    );
                    None
                }
            },
            Err(Error::NoEncontrado) => {
                eprintln!(
                    "archivos: el proceso no tiene el recurso de energía: no recibe SUSPENDIENDO ni REANUDADO y no llevará todo al medio antes de dormir"
                );
                None
            }
            Err(e) => {
                eprintln!("archivos: no se pudo crear su oyente de energía: {} ({:?})", e.nombre(), e);
                None
            }
        }
    }

    /// Fija la hora de lo que se va a atender.
    pub(crate) fn actualizar_hora(&mut self) {
        let ns = pared();
        self.hora = Tiempo::nuevo(ns.div_euclid(1_000_000_000), ns.rem_euclid(1_000_000_000) as u32);
        self.ahora_ns = monotonico();
    }

    // ---- Bucle -----------------------------------------------------------

    /// Atiende para siempre. Si el puerto falla, lo escribe completo y
    /// devuelve `-(Error)`.
    pub fn atender(&mut self) -> i64 {
        loop {
            let mut paquetes: Vec<Paquete> = self.pendientes.drain(..).collect();
            if paquetes.is_empty() {
                let plazo = match self.rearmar_presion {
                    Some(t) => Instante::desde_ns(t).plazo(),
                    None => Instante::INFINITO.plazo(),
                };
                match self.puerto.esperar_varios(64, plazo) {
                    Ok(p) => paquetes = p,
                    Err(Error::PlazoVencido) | Err(Error::Interrumpido) => {}
                    Err(e) => {
                        eprintln!("archivos: PuertoEsperar falló: {} ({:?}); el servicio termina", e.nombre(), e);
                        self.compartido.parar.store(true, Ordering::Release);
                        return -(e as i64);
                    }
                }
            }
            self.actualizar_hora();
            for p in paquetes {
                self.atender_paquete(p);
            }
            self.mantenimiento();
        }
    }

    fn atender_paquete(&mut self, p: Paquete) {
        if p.clave >= BASE_PAGINADOR {
            self.atender_paginador(p);
        } else if p.clave >= BASE_CONEXION {
            self.atender_conexion(p.clave);
        } else {
            match p.clave {
                CLAVE_ENERGIA => self.atender_energia(),
                CLAVE_GRUPO => self.atender_presion(),
                CLAVE_DIFERIDO => self.atender_diferido(),
                _ => {}
            }
        }
    }

    // ---- Conexiones y peticiones ----------------------------------------

    fn atender_conexion(&mut self, clave: u64) {
        loop {
            let Some(conexion) = self.conexiones.get(&clave) else { return };
            match conexion.canal.leer_peticion() {
                Ok(p) => self.atender_peticion(clave, p),
                Err(Error::DebeEsperar) => return,
                Err(Error::FormatoInvalido) => continue,
                Err(Error::ParCerrado) => {
                    self.cerrar_conexion(clave);
                    return;
                }
                Err(e) => {
                    eprintln!("archivos: no se pudo leer una petición: {} ({:?})", e.nombre(), e);
                    return;
                }
            }
        }
    }

    fn atender_peticion(&mut self, clave: u64, mut peticion: PeticionCanal) {
        self.actualizar_hora();
        self.est.peticiones += 1;
        let id = peticion.id;
        let mut manijas = core::mem::take(&mut peticion.manijas);
        let Some(conexion) = self.conexiones.get(&clave) else { return };
        // Una conexión revocada ya no hace nada: ni siquiera preguntar quién
        // es. La operación que pidió se nombra en el texto del error (D-035).
        if conexion.revocada {
            let nombre = match Peticion::leer(&mut Lector::nuevo(&peticion.datos)) {
                Ok(h) => nombre_de_operacion(h.operacion),
                Err(_) => "petición",
            };
            self.est.rechazadas_por_revocada += 1;
            self.responder_fallo(clave, id, nombre, Fallo::Archivos(ErrorArchivos::Revocada));
            drop(manijas);
            return;
        }
        let c = Ctx {
            clave,
            credencial: conexion.credencial,
            espacio: conexion.espacio,
            delegar: conexion.delegar,
        };
        self.contexto.clear();
        self.motivo_montaje.clear();
        let mut l = Lector::nuevo(&peticion.datos);
        let cabecera = match Peticion::leer(&mut l) {
            Ok(h) => h,
            Err(e) => {
                self.responder_fallo(clave, id, "petición", Fallo::Sistema(e));
                return;
            }
        };
        let resultado = self.ejecutar(&c, &cabecera, &mut l, &mut manijas);
        match resultado {
            Ok(salida) => self.responder(clave, id, salida),
            Err(f) => self.responder_fallo(clave, id, nombre_de_operacion(cabecera.operacion), f),
        }
        // Las manijas que la operación no usó se cierran al soltarlas.
        drop(manijas);
    }

    fn ejecutar(
        &mut self,
        c: &Ctx,
        p: &Peticion,
        l: &mut Lector<'_>,
        manijas: &mut Vec<nv::canal::ManijaRecibida>,
    ) -> Result<Salida, Fallo> {
        match p.operacion {
            operacion::ABRIR => self.op_abrir(c, p, l),
            operacion::CERRAR => self.op_cerrar(c, p),
            operacion::LEER => self.op_leer(c, p),
            operacion::ESCRIBIR => self.op_escribir(c, p, l),
            operacion::LEER_MEMORIA => self.op_leer_memoria(c, p, manijas),
            operacion::ESCRIBIR_MEMORIA => self.op_escribir_memoria(c, p, manijas),
            operacion::POSICION => self.op_posicion(c, p),
            operacion::ATRIBUTOS => self.op_atributos(c, p),
            operacion::ATRIBUTOS_RUTA => self.op_atributos_ruta(c, p, l),
            operacion::CAMBIAR => self.op_cambiar(c, p, l),
            operacion::CAMBIAR_RUTA => self.op_cambiar_ruta(c, p, l),
            operacion::LEER_DIRECTORIO => self.op_leer_directorio(c, p),
            operacion::CREAR_DIRECTORIO => self.op_crear_directorio(c, p, l),
            operacion::CREAR_SIMBOLICO => self.op_crear_simbolico(c, p, l),
            operacion::LEER_ENLACE => self.op_leer_enlace(c, p, l),
            operacion::ENLAZAR => self.op_enlazar(c, p, l),
            operacion::RENOMBRAR => self.op_renombrar(c, p, l),
            operacion::BORRAR => self.op_borrar(c, p, l),
            operacion::QUITAR_DIRECTORIO => self.op_quitar_directorio(c, p, l),
            operacion::VACIAR => self.op_vaciar(c, p),
            operacion::MONTAR => self.op_montar(c, p, l, manijas),
            operacion::DESMONTAR => self.op_desmontar(c, p, l),
            operacion::MONTAJES => self.op_montajes(c),
            operacion::INFO_VOLUMEN => self.op_info_volumen(c, p, l),
            operacion::CREAR_CONEXION => self.op_crear_conexion(c, p, l, manijas),
            operacion::CREDENCIAL => self.op_credencial(c),
            operacion::MAPEAR => self.op_mapear(c, p),
            operacion::DESMAPEAR => self.op_desmapear(c, p),
            operacion::ESTADISTICAS => self.op_estadisticas(),
            operacion::ENERGIA => self.op_energia(),
            operacion::CONFIGURAR => self.op_configurar(c, l),
            operacion::ACCESO => self.op_acceso(c, p, l),
            operacion::REVOCAR => self.op_revocar(c, p),
            operacion::RESOLVER => self.op_resolver(c, p, l),
            operacion::CREAR_NODO => self.op_crear_nodo(c, p, l),
            operacion::LEER_EXTENDIDO => self.op_leer_extendido(c, p, l),
            operacion::FIJAR_EXTENDIDO => self.op_fijar_extendido(c, p, l),
            operacion::LISTAR_EXTENDIDOS => self.op_listar_extendidos(c, p, l),
            operacion::BLOQUEAR => self.op_bloquear(c, p, l),
            operacion::CREAR_SIN_NOMBRE => self.op_crear_sin_nombre(c, p, l),
            _ => Err(Fallo::Sistema(Error::NoSoportado)),
        }
    }

    fn responder(&mut self, clave: u64, id: u32, salida: Salida) {
        if !self.conexiones.contains_key(&clave) {
            return;
        }
        let mut e = Escritor::con_capacidad(crate::protocolo::BYTES_RESPUESTA + salida.cuerpo.len());
        salida.respuesta.escribir(&mut e);
        e.crudo(&salida.cuerpo);
        let bytes = e.en_bytes();
        if bytes.len() + 4 > nv::interfaz::MAX_BYTES_MENSAJE {
            self.responder_fallo(clave, id, "respuesta", Fallo::Sistema(Error::BuferChico));
            return;
        }
        let canal = &self.conexiones[&clave].canal;
        if salida.manijas.is_empty() {
            let _ = canal.responder(id, &bytes);
        } else if let Err(e) = canal.responder_con_manijas(id, &bytes, salida.manijas) {
            // Las manijas vuelven en el error y se cierran al soltarlas.
            eprintln!("archivos: no se pudo responder con manijas: {} ({:?})", e.error.nombre(), e.error);
        }
    }

    fn responder_fallo(&mut self, clave: u64, id: u32, operacion: &str, f: Fallo) {
        let contexto = core::mem::take(&mut self.contexto);
        let motivo = core::mem::take(&mut self.motivo_montaje);
        let detalle_ruta = if contexto.is_empty() { String::new() } else { format!(" «{}»", contexto) };
        let mut r = Respuesta::default();
        let texto = match &f {
            Fallo::Archivos(e) => {
                let (codigo, detalle) = codificar_error(e);
                r.error = codigo;
                r.detalle = detalle;
                if motivo.is_empty() {
                    format!("{}{}: {}", operacion, detalle_ruta, e)
                } else {
                    format!("{}{}: {}; motivo: {}", operacion, detalle_ruta, e, motivo)
                }
            }
            Fallo::Sistema(e) => {
                r.estado = -(*e as i32);
                format!("{}{}: {} ({:?})", operacion, detalle_ruta, e.nombre(), e)
            }
        };
        let mut cuerpo = Escritor::nuevo();
        cuerpo.texto(&texto);
        self.responder(clave, id, Salida { respuesta: r, cuerpo: cuerpo.en_bytes(), manijas: Vec::new() });
    }

    // ---- Escritura al medio ---------------------------------------------

    /// Lleva al formato todo lo sucio del archivo.
    pub(crate) fn vaciar_nodo_completo(&mut self, vid: IdVolumen, nodo: u64) -> Result<(), ErrorArchivos> {
        self.sincronizar_mapeos_de(vid, nodo);
        let (h, ns) = (self.hora, self.ahora_ns);
        let vol = self.volumenes.get_mut(&vid).ok_or(ErrorArchivos::NodoInvalido)?;
        self.paginas.vaciar_nodo(vid, vol.volumen.como_sistema(), nodo, h, ns)
    }

    /// Todo lo sucio del volumen al medio: páginas, formato y bloques.
    pub(crate) fn vaciar_volumen_completo(&mut self, vid: IdVolumen) -> Result<(), ErrorArchivos> {
        let ids: Vec<u64> = self.mapeos.values().filter(|m| m.volumen == vid).map(|m| m.id).collect();
        for id in ids {
            self.sincronizar_mapeo(id);
        }
        let (h, ns) = (self.hora, self.ahora_ns);
        let vol = self.volumenes.get_mut(&vid).ok_or(ErrorArchivos::NodoInvalido)?;
        let fs = vol.volumen.como_sistema();
        let paginas = self.paginas.vaciar_volumen(vid, fs, h, ns);
        let barrera = fs.vaciar();
        paginas.and(barrera)
    }

    /// Todo lo sucio de todos los volúmenes al medio. Sigue con los demás si
    /// uno falla y devuelve el primer error.
    pub(crate) fn vaciar_todo(&mut self) -> Result<(), ErrorArchivos> {
        let ids: Vec<IdVolumen> = self.volumenes.keys().copied().collect();
        let mut primero = None;
        for v in ids {
            if let Err(e) = self.vaciar_volumen_completo(v) {
                eprintln!("archivos: no se pudo llevar todo al medio en el volumen {}: {}", v, e);
                self.est.fallos_de_vaciado += 1;
                primero.get_or_insert(e);
            }
        }
        match primero {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    /// Lo vencido va al medio (aviso del hilo de escritura diferida).
    fn atender_diferido(&mut self) {
        self.compartido.pedido.store(false, Ordering::Release);
        let plazo_ns = (self.config.plazo_ms as i64).saturating_mul(1_000_000);
        let ahora = self.ahora_ns;
        let limite = ahora.saturating_sub(plazo_ns);
        let nodos = self.paginas.sucios_hasta(limite, ahora);
        let mut tocados: Vec<IdVolumen> = Vec::new();
        if !nodos.is_empty() {
            self.est.vaciados_por_plazo += 1;
        }
        for (v, n) in nodos {
            match self.vaciar_nodo_completo(v, n) {
                Ok(()) => {
                    if !tocados.contains(&v) {
                        tocados.push(v);
                    }
                }
                Err(e) => {
                    self.est.fallos_de_vaciado += 1;
                    eprintln!("archivos: la escritura diferida del nodo {} del volumen {} falló: {}", n, v, e);
                }
            }
        }
        for v in tocados {
            if let Some(vol) = self.volumenes.get_mut(&v) {
                if let Err(e) = vol.volumen.como_sistema().vaciar() {
                    self.est.fallos_de_vaciado += 1;
                    eprintln!("archivos: la barrera del volumen {} tras la escritura diferida falló: {}", v, e);
                }
            }
        }
        for vol in self.volumenes.values() {
            if let Some(c) = &vol.cache {
                if let Err(e) = c.escribir_viejos(ahora, plazo_ns) {
                    eprintln!("archivos: no se pudo escribir bloques viejos de «{}»: {:?}", vol.origen, e);
                }
            }
        }
        self.reintentar_cierres();
    }

    fn reintentar_cierres(&mut self) {
        let pendientes = core::mem::take(&mut self.cierres_fallidos);
        for (nombre, cache) in pendientes {
            match cache.cerrar() {
                Ok(_) => {}
                Err(e) => {
                    eprintln!("archivos: la caché de bloques de «{}» sigue sin poder cerrarse: {:?}", nombre, e);
                    self.cierres_fallidos.push((nombre, cache));
                }
            }
        }
    }

    /// Lo que se hace tras cada tanda de eventos: contener la caché, llevar
    /// al medio el exceso de lo sucio y decirle al hilo cuándo vence lo
    /// siguiente.
    fn mantenimiento(&mut self) {
        self.paginas.desalojar_exceso();
        if self.paginas.sucias() > self.paginas.maximo_sucias {
            self.vaciar_por_exceso();
        }
        if let Some(t) = self.rearmar_presion {
            if self.ahora_ns >= t {
                self.rearmar_presion = None;
                self.rearmar_grupo();
            }
        }
        self.publicar_vencimiento();
    }

    fn vaciar_por_exceso(&mut self) {
        self.est.vaciados_por_exceso += 1;
        let objetivo = self.paginas.maximo_sucias / 2;
        let mut tocados: Vec<IdVolumen> = Vec::new();
        while self.paginas.sucias() > objetivo {
            let Some((v, n)) = self.paginas.sucios_hasta(i64::MAX, self.ahora_ns).into_iter().next() else { break };
            match self.vaciar_nodo_completo(v, n) {
                Ok(()) => {
                    if !tocados.contains(&v) {
                        tocados.push(v);
                    }
                }
                Err(e) => {
                    self.est.fallos_de_vaciado += 1;
                    eprintln!("archivos: no se pudo llevar al medio el nodo {} del volumen {} por exceso de sucio: {}", n, v, e);
                    break;
                }
            }
        }
        for v in tocados {
            if let Some(vol) = self.volumenes.get_mut(&v) {
                if let Err(e) = vol.volumen.como_sistema().vaciar() {
                    self.est.fallos_de_vaciado += 1;
                    eprintln!("archivos: la barrera del volumen {} falló: {}", v, e);
                }
            }
        }
    }

    fn publicar_vencimiento(&mut self) {
        let plazo_ns = (self.config.plazo_ms as i64).saturating_mul(1_000_000);
        let mut v = self.paginas.proximo_vencimiento(plazo_ns).unwrap_or(i64::MAX);
        for vol in self.volumenes.values() {
            if let Some(c) = &vol.cache {
                if let Some(d) = c.sucio_mas_viejo() {
                    v = v.min(d.saturating_add(plazo_ns));
                }
            }
        }
        if !self.cierres_fallidos.is_empty() {
            v = v.min(self.ahora_ns.saturating_add(ESPERA_CIERRE_NS));
        }
        if self.paginas.sucias() > self.paginas.maximo_sucias {
            v = self.ahora_ns;
        }
        self.compartido.vence_ns.store(v, Ordering::Release);
    }

    // ---- Energía ---------------------------------------------------------

    fn atender_energia(&mut self) {
        let mascara = match &self.energia {
            Some(o) => o.leer(),
            None => return,
        };
        if mascara & SUSPENDIENDO != 0 {
            self.est.suspensiones += 1;
            // Todo al medio antes de dormir; la conformidad se da aunque
            // falle (el núcleo no espera para siempre) y el fallo se
            // muestra completo.
            if let Err(e) = self.vaciar_todo() {
                eprintln!("archivos: antes de dormir no todo llegó al medio: {}", e);
            }
            if let Some(o) = &self.energia {
                o.confirmar();
            }
        }
        if mascara & REANUDADO != 0 {
            self.est.reanudaciones += 1;
            if let Some(o) = &self.energia {
                o.anotar_reanudado(false, false);
            }
        }
    }

    // ---- Presión de memoria ---------------------------------------------

    fn presion_activa(&self) -> bool {
        match &self.grupo {
            Some(g) => g
                .manija()
                .esperar(senales::PRESION_MEMORIA | senales::MEMORIA_CRITICA, Instante::ahora().plazo())
                .is_ok(),
            None => false,
        }
    }

    fn rearmar_grupo(&mut self) {
        if let Some(g) = &self.grupo {
            if let Err(e) = self.puerto.observar(
                g.manija(),
                CLAVE_GRUPO,
                senales::PRESION_MEMORIA | senales::MEMORIA_CRITICA,
                modo_espera::UNA_VEZ,
            ) {
                eprintln!("archivos: no se pudo volver a observar la presión de memoria: {} ({:?})", e.nombre(), e);
            }
        }
    }

    /// Suelta lo limpio menos usado; devuelve cuánto soltó (páginas y bloques).
    fn soltar_limpio(&mut self) -> usize {
        let lote = (self.paginas.cantidad() / 4).max(256);
        let mut total = self.paginas.liberar_limpias(lote);
        for vol in self.volumenes.values() {
            if let Some(c) = &vol.cache {
                total += c.liberar_limpios((c.en_cache() / 4).max(64));
            }
        }
        total
    }

    fn atender_presion(&mut self) {
        self.est.presiones += 1;
        let mut rondas = 0;
        while self.presion_activa() && rondas < 64 {
            rondas += 1;
            if self.soltar_limpio() == 0 {
                break;
            }
        }
        if self.presion_activa() {
            // Lo sucio al medio para poder soltarlo también.
            let _ = self.vaciar_todo();
            let mut rondas = 0;
            while self.presion_activa() && rondas < 64 {
                rondas += 1;
                if self.soltar_limpio() == 0 {
                    break;
                }
            }
        }
        if self.presion_activa() {
            // Sigue y no queda qué soltar: se vuelve a mirar en un rato.
            self.rearmar_presion = Some(self.ahora_ns.saturating_add(ESPERA_PRESION_NS));
        } else {
            self.rearmar_grupo();
        }
    }
}

/// El hilo de escritura diferida (ver el comentario del módulo).
fn hilo_diferido(puerto: Arc<Puerto>, compartido: Arc<Compartido>) -> i64 {
    loop {
        if compartido.parar.load(Ordering::Acquire) {
            return 0;
        }
        let vence = compartido.vence_ns.load(Ordering::Acquire);
        let ahora = monotonico();
        let mut espera: i64 = 100_000_000;
        if vence <= ahora {
            if !compartido.pedido.swap(true, Ordering::AcqRel) {
                if puerto.encolar_usuario(CLAVE_DIFERIDO, [0; 4]).is_err() {
                    compartido.pedido.store(false, Ordering::Release);
                }
            }
            espera = 20_000_000;
        } else if vence != i64::MAX {
            espera = (vence - ahora).clamp(5_000_000, 100_000_000);
        }
        hilo::dormir_ns(espera as u64);
    }
}

impl Drop for Servicio {
    fn drop(&mut self) {
        self.compartido.parar.store(true, Ordering::Release);
    }
}
