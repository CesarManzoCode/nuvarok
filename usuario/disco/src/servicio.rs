//! El servicio: conexiones, peticiones y la lista de discos.
//!
//! Un solo hilo atiende todo y es el único que habla con los discos, una orden
//! a la vez. Lo único que puede esperar a otro, fijar la memoria de un cliente,
//! lo hacen los hilos de `fijacion`. Un pedido que se pisa con otro anterior de
//! su conexión que aún no se hizo espera detrás de él. El servicio no escribe
//! en ningún disco por su cuenta: la única forma de que se mande una orden de
//! escritura es `ESCRIBIR` o `ESCRIBIR_MEMORIA` por una conexión que no sea de
//! solo lectura (zona protegida `servicio.rs#escribir_sectores`).

use alloc::format;
use alloc::sync::Arc;
use alloc::string::String;
use alloc::vec::Vec;
use core::mem::size_of;

use administrador::Cliente as Administrador;
use biblioteca as nv;
use disco::{MAX_BYTES_DATOS, Peticion, Respuesta, SIN_PARTICION, bytes_de, gpt, leer, opciones, operacion, tipo_disco};
use nv::canal::{ManijaRecibida, Peticion as PeticionCanal};
use nv::energia::{self, Oyente, REANUDADO, SUSPENDIENDO};
use nv::interfaz::{PLAZO_INFINITO, TipoObjeto, mapeo, modo_espera, paquete, senales};
use nv::{Canal, DominioDma, Error, Fijacion, Memoria, Puerto, eprintln};

use crate::ahci::{Controlador, Fallo, PuertoSata, Tramo};
use crate::fijacion::{Fijadores, Listo, Trabajo};

/// La clave del evento de energía en el puerto (las de las conexiones empiezan
/// en `PRIMERA_CLAVE`).
const CLAVE_ENERGIA: u64 = 1;
/// La clave con que los hilos de fijación avisan en el puerto.
const CLAVE_FIJACION: u64 = 2;
/// Pedidos sin hacer que se guardan por conexión; el siguiente da `Ocupado`.
const MAX_PENDIENTES: usize = 16;
/// Las conexiones usan claves desde aquí.
const PRIMERA_CLAVE: u64 = 16;
/// El nombre con que el servicio se registra como oyente de energía.
const NOMBRE_ENERGIA: &str = "disco";
/// Clase y subclase PCI de un controlador SATA y su interfaz AHCI.
const CLASE_ALMACENAMIENTO: u8 = 0x01;
const SUBCLASE_SATA: u8 = 0x06;
const INTERFAZ_AHCI: u8 = 0x01;
/// Tamaño de página: lo que pide el núcleo para fijar memoria.
pub(crate) const PAGINA: u64 = 4096;

/// `true` si este servicio maneja el aparato: un controlador SATA con
/// interfaz AHCI que el administrador conoce. La usa el `anfitrion` para saber
/// qué grupos de aislamiento toca el servicio.
pub fn usa(e: &administrador::EntradaAparato) -> bool {
    e.clase == CLASE_ALMACENAMIENTO && e.subclase == SUBCLASE_SATA && e.interfaz == INTERFAZ_AHCI && !e.desconocido()
}

/// Una conexión con un cliente.
struct Conexion {
    clave: u64,
    canal: Canal,
    solo_lectura: bool,
    /// Los pedidos aún sin hacer, en orden de llegada.
    pendientes: Vec<Pendiente>,
}

/// Un pedido que no se pudo hacer al llegar.
struct Pendiente {
    numero: u64,
    /// Con qué se responde.
    id: u32,
    cabecera: Peticion,
    acceso: Acceso,
    trabajo: Diferido,
}

/// Lo que le falta a un pedido pendiente.
enum Diferido {
    /// Su memoria la está fijando un hilo.
    Fijando,
    /// Ya está fijada: falta transferir. La fijación va antes que la memoria
    /// para soltarse primero.
    Fijada { fijacion: Fijacion, direcciones: Vec<u64>, _memoria: Memoria },
    /// Esperan a un pedido anterior con el que se pisan.
    Leer,
    Escribir(Vec<u8>),
    Vaciar,
}

/// Qué parte del disco toca un pedido, para saber con cuáles se pisa.
#[derive(Clone, Copy)]
struct Acceso {
    disco: u32,
    /// Sectores absolutos `[desde, hasta)`.
    desde: u64,
    hasta: u64,
    escribe: bool,
    vaciar: bool,
    /// Pedido relativo a una partición.
    relativo: bool,
}

impl Acceso {
    /// `true` si `posterior` no puede hacerse antes que este pedido.
    fn detiene(&self, posterior: &Acceso) -> bool {
        if self.disco != posterior.disco || self.vaciar {
            // Un `VACIAR` no promete nada sobre lo que llega después.
            return false;
        }
        if posterior.vaciar {
            return self.escribe;
        }
        // Una escritura al disco entero puede cambiar la tabla de particiones.
        let tabla = self.escribe && !self.relativo && posterior.relativo;
        tabla || ((self.escribe || posterior.escribe) && self.desde < posterior.hasta && posterior.desde < self.hasta)
    }
}

/// Un disco: el controlador y el puerto donde está, y su tabla GPT.
struct Disco {
    controlador: usize,
    puerto: usize,
    tabla: Option<gpt::Tabla>,
}

pub struct Servicio {
    puerto: Arc<Puerto>,
    fijadores: Fijadores,
    siguiente_pendiente: u64,
    /// Los eventos de energía de este proceso (`biblioteca::energia`); `None`
    /// si el proceso no recibió el recurso de energía.
    energia: Option<Oyente>,
    conexiones: Vec<Conexion>,
    siguiente_clave: u64,
    controladores: Vec<Controlador>,
    discos: Vec<Disco>,
}

/// Lo que cuesta un pedido de lectura o escritura ya comprobado.
struct Rango {
    /// Primer sector absoluto.
    lba: u64,
    sectores: u64,
}

impl Servicio {
    /// Pide al administrador los controladores SATA, los abre y lee las
    /// tablas de particiones. Un controlador que falla se muestra completo y
    /// no detiene a los demás.
    pub fn iniciar(canal: Canal, administrador: Canal) -> Result<Servicio, (&'static str, Error)> {
        let puerto = Puerto::crear().map_err(|e| ("PuertoCrear", e))?;
        let energia = Self::oyente_de_energia(&puerto);
        let puerto = Arc::new(puerto);
        let mut servicio = Servicio {
            fijadores: Fijadores::nuevos(puerto.clone(), CLAVE_FIJACION),
            siguiente_pendiente: 0,
            puerto,
            energia,
            conexiones: Vec::new(),
            siguiente_clave: PRIMERA_CLAVE,
            controladores: Vec::new(),
            discos: Vec::new(),
        };
        servicio.agregar_conexion(canal, false).map_err(|e| ("ObjetoEsperarAsincrono", e))?;
        servicio.abrir_controladores(&Administrador::nuevo(administrador));
        Ok(servicio)
    }

    /// Se suscribe a los eventos de energía y los observa en el puerto. Sin
    /// recurso de energía (el proceso no lo recibió) o sin poder observarlo, el
    /// servicio corre igual y lo dice: no sabrá cuándo reanudar.
    fn oyente_de_energia(puerto: &Puerto) -> Option<Oyente> {
        match energia::oyente(NOMBRE_ENERGIA) {
            Ok(o) => match puerto.observar(o.evento(), CLAVE_ENERGIA, senales::SENALADO, modo_espera::NIVEL) {
                Ok(()) => Some(o),
                Err(e) => {
                    eprintln!("disco: no se pudo observar los eventos de energía: {} ({:?}); no sabrá cuándo reanudar", e.nombre(), e);
                    None
                }
            },
            Err(Error::NoEncontrado) => {
                eprintln!("disco: el proceso no tiene el recurso de energía: no recibe SUSPENDIENDO ni REANUDADO y no volverá a tomar los controladores tras dormir o hibernar");
                None
            }
            Err(e) => {
                eprintln!("disco: no se pudo crear su oyente de energía: {} ({:?}); no sabrá cuándo reanudar", e.nombre(), e);
                None
            }
        }
    }

    fn abrir_controladores(&mut self, administrador: &Administrador) {
        let lista = match administrador.listar() {
            Ok((lista, _)) => lista,
            Err(e) => {
                eprintln!("disco: no se pudo pedir la lista de aparatos al administrador: {} ({:?})", e.nombre(), e);
                return;
            }
        };
        for e in &lista {
            if e.clase != CLASE_ALMACENAMIENTO || e.subclase != SUBCLASE_SATA || e.desconocido() || e.retirado() {
                continue;
            }
            if e.interfaz != INTERFAZ_AHCI {
                eprintln!(
                    "disco: {} ({:04x}:{:04x}) es SATA con interfaz {:#04x}, no AHCI (0x01): no se maneja",
                    e.nombre(),
                    e.fabricante,
                    e.aparato,
                    e.interfaz
                );
                continue;
            }
            let aparato = match administrador.obtener(e.nombre()) {
                Ok(a) => a,
                Err(err) => {
                    eprintln!(
                        "disco: el administrador no entregó {} ({:04x}:{:04x}): {} ({:?})",
                        e.nombre(),
                        e.fabricante,
                        e.aparato,
                        err.nombre(),
                        err
                    );
                    continue;
                }
            };
            match Controlador::abrir(aparato, e.direccion, e.nombre()) {
                Ok(c) => {
                    let indice_controlador = self.controladores.len();
                    for (k, _) in c.puertos.iter().enumerate() {
                        self.discos.push(Disco { controlador: indice_controlador, puerto: k, tabla: None });
                    }
                    self.controladores.push(c);
                }
                Err(f) => eprintln!("disco: no se pudo abrir {}: {}", e.nombre(), f),
            }
        }
        for d in 0..self.discos.len() {
            self.leer_tabla(d);
        }
    }

    fn puerto_de(&mut self, disco: usize) -> &mut PuertoSata {
        let d = &self.discos[disco];
        &mut self.controladores[d.controlador].puertos[d.puerto]
    }

    /// Lee la tabla GPT del disco `disco` y la guarda. Un fallo se muestra y
    /// deja la tabla vacía.
    fn leer_tabla(&mut self, disco: usize) {
        let puerto = self.puerto_de(disco);
        if !puerto.usable() {
            return;
        }
        let tam = puerto.tamano_sector();
        let total = puerto.sectores();
        let resultado = gpt::leer_tabla(tam, total, &mut |lba, n| leer_sectores(puerto, lba, u64::from(n)));
        match resultado {
            Ok(t) => self.discos[disco].tabla = Some(t),
            Err(f) => {
                eprintln!("disco: no se pudo leer la tabla de particiones del disco {}: {}", disco, f);
                self.discos[disco].tabla = None;
            }
        }
    }

    fn agregar_conexion(&mut self, canal: Canal, solo_lectura: bool) -> Result<(), Error> {
        let clave = self.siguiente_clave;
        self.puerto.observar(&canal, clave, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL)?;
        self.siguiente_clave += 1;
        self.conexiones.push(Conexion { clave, canal, solo_lectura, pendientes: Vec::new() });
        Ok(())
    }

    /// El bucle del servicio. No vuelve salvo que el puerto falle.
    pub fn atender(&mut self) -> i64 {
        loop {
            let paquetes = match self.puerto.esperar_varios(64, PLAZO_INFINITO) {
                Ok(p) => p,
                Err(Error::Interrumpido) => continue,
                Err(e) => {
                    eprintln!("disco: PuertoEsperar falló: {} ({:?}); el servicio termina", e.nombre(), e);
                    return -(e as i64);
                }
            };
            for p in paquetes {
                if p.tipo == paquete::SENAL {
                    if p.clave == CLAVE_ENERGIA {
                        self.atender_energia();
                    } else {
                        self.atender_conexion(p.clave);
                    }
                } else if p.tipo == paquete::USUARIO && p.clave == CLAVE_FIJACION {
                    self.atender_fijaciones();
                }
            }
        }
    }

    // --- Energía --------------------------------------------------------------------------

    /// Lo que llegó de los eventos de energía: `SUSPENDIENDO` (llevar al medio
    /// lo escrito y dar la conformidad) y `REANUDADO` (volver a tomar los
    /// controladores que no conservan lo que se les programó).
    fn atender_energia(&mut self) {
        let mascara = match &self.energia {
            Some(o) => o.leer(),
            None => return,
        };
        if mascara & SUSPENDIENDO != 0 {
            self.preparar_suspension();
            if let Some(o) = &self.energia {
                o.confirmar();
            }
        }
        if mascara & REANUDADO != 0 {
            self.reanudar();
        }
    }

    /// El sistema va a dormir: la caché de escritura de cada disco al que se
    /// escribió desde el último vaciado se lleva al medio (FLUSH CACHE EXT),
    /// porque dormir puede cortarle la corriente. Las órdenes las manda este
    /// hilo de a una, así que a esta altura no hay ninguna a medias; los
    /// pedidos pendientes aún no llegaron al disco. Un fallo se
    /// muestra completo; no impide la conformidad (el vaciado no se puede
    /// repetir con el sistema dormido) pero queda en el registro del disco.
    fn preparar_suspension(&mut self) {
        for d in 0..self.discos.len() {
            let puerto = self.puerto_de(d);
            if !puerto.usable() || !puerto.sucio {
                continue;
            }
            match puerto.vaciar() {
                Ok(()) => puerto.anotar_externo(String::from("antes de dormir: caché de escritura llevada al medio (FLUSH CACHE EXT)")),
                Err(f) => {
                    eprintln!("disco: {}: no se pudo vaciar la caché antes de dormir: {}", puerto.nombre(), f);
                    puerto.anotar_externo(format!("antes de dormir: el vaciado de la caché falló: {}", f));
                }
            }
        }
    }

    /// Despertó (de S3 o de S4), o se canceló una suspensión o una hibernación:
    /// cada controlador comprueba que conserva lo que se le programó y, si no,
    /// se vuelve a tomar. Lo que pasa queda en el registro de cada disco
    /// (`ERRORES`) y en las notas del controlador; lo que falla, completo en
    /// la consola.
    fn reanudar(&mut self) {
        let mut retomados = 0u32;
        let mut fallidos = 0u32;
        for i in 0..self.controladores.len() {
            let nombre = self.controladores[i].comp.nombre.clone();
            match self.controladores[i].reanudar() {
                Ok(r) => {
                    let resumen = if r.retomado { "reanudado: volvió a tomar el controlador" } else { "reanudado: conserva su configuración" };
                    for n in &r.notas {
                        self.controladores[i].notas.push(format!("al reanudar: {}", n));
                    }
                    for p in &mut self.controladores[i].puertos {
                        p.anotar_externo(String::from(resumen));
                    }
                    if r.retomado {
                        retomados += 1;
                        eprintln!("disco: {}: {}: {}", nombre, resumen, r.notas.join("; "));
                    }
                    for f in &r.fallos {
                        fallidos += 1;
                        eprintln!("disco: {}: un puerto no volvió al reanudar: {}", nombre, f);
                    }
                }
                Err(f) => {
                    fallidos += 1;
                    eprintln!("disco: {}: no se pudo reanudar el controlador: {}", nombre, f);
                    self.controladores[i].notas.push(format!("al reanudar falló: {}", f));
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
            if retomados == 0 && fallidos == 0 {
                o.anotar_reanudado(false, false);
            }
        }
    }

    // --- Conexiones -----------------------------------------------------------------------

    fn atender_conexion(&mut self, clave: u64) {
        loop {
            let Some(posicion) = self.conexiones.iter().position(|c| c.clave == clave) else { return };
            let peticion = match self.conexiones[posicion].canal.leer_peticion() {
                Ok(p) => p,
                Err(Error::DebeEsperar) => return,
                Err(Error::FormatoInvalido) => continue,
                Err(Error::ParCerrado) => {
                    // Lo que tenía pendiente ya no lo espera nadie: no se
                    // hace. Lo que un hilo esté fijando se suelta al volver.
                    let conexion = self.conexiones.remove(posicion);
                    let numeros: Vec<u64> = conexion.pendientes.iter().map(|p| p.numero).collect();
                    self.fijadores.cancelar(&numeros);
                    let _ = self.puerto.cancelar_espera(conexion.clave);
                    return;
                }
                Err(e) => {
                    eprintln!("disco: no se pudo leer una petición: {} ({:?})", e.nombre(), e);
                    return;
                }
            };
            self.atender_peticion(posicion, peticion);
        }
    }

    fn responder(&self, posicion: usize, id: u32, respuesta: &Respuesta, cuerpo: &[u8]) {
        let mut bytes = Vec::with_capacity(size_of::<Respuesta>() + cuerpo.len());
        bytes.extend_from_slice(bytes_de(respuesta));
        bytes.extend_from_slice(cuerpo);
        if let Err(e) = self.conexiones[posicion].canal.responder(id, &bytes) {
            eprintln!("disco: no se pudo responder a una conexión: {} ({:?})", e.nombre(), e);
        }
    }

    fn responder_error(&self, posicion: usize, id: u32, error: Error) {
        let r = Respuesta { estado: -(error as i32), ..Respuesta::default() };
        self.responder(posicion, id, &r, &[]);
    }

    fn atender_peticion(&mut self, posicion: usize, p: PeticionCanal) {
        let id = p.id;
        let cabecera = match leer::<Peticion>(&p.datos) {
            Ok(c) => c,
            Err(e) => return self.responder_error(posicion, id, e),
        };
        let datos = &p.datos[size_of::<Peticion>()..];
        if let Some(acceso) = self.acceso_que_espera(posicion, &cabecera) {
            let trabajo = match cabecera.operacion {
                operacion::LEER => Diferido::Leer,
                operacion::ESCRIBIR => Diferido::Escribir(datos.to_vec()),
                _ => Diferido::Vaciar,
            };
            if let Err(e) = self.apartar(posicion, id, cabecera, acceso, trabajo) {
                self.responder_error(posicion, id, e);
            }
            return;
        }
        let resultado = match cabecera.operacion {
            operacion::LISTAR => self.listar(posicion, id),
            operacion::IDENTIFICAR => self.identificar(posicion, id, cabecera.disco),
            operacion::PARTICIONES => self.particiones(posicion, id, cabecera.disco),
            operacion::LEER => self.leer_mensaje(posicion, id, &cabecera),
            operacion::ESCRIBIR => self.escribir_mensaje(posicion, id, &cabecera, datos),
            operacion::VACIAR => self.vaciar(posicion, id, cabecera.disco),
            operacion::CONECTAR => self.conectar(posicion, id, &cabecera, p.manijas),
            operacion::LEER_MEMORIA => self.por_memoria(posicion, id, &cabecera, p.manijas, false),
            operacion::ESCRIBIR_MEMORIA => self.por_memoria(posicion, id, &cabecera, p.manijas, true),
            operacion::ERRORES => self.errores(posicion, id, cabecera.disco),
            operacion::ENERGIA => self.informe_energia(posicion, id),
            _ => Err(Error::NoSoportado),
        };
        if let Err(e) = resultado {
            self.responder_error(posicion, id, e);
        }
    }

    /// El disco `disco` listo para leer o escribir.
    fn disco_usable(&mut self, disco: u32) -> Result<usize, Error> {
        let d = disco as usize;
        if d >= self.discos.len() {
            return Err(Error::NoEncontrado);
        }
        if !self.puerto_de(d).usable() {
            return Err(Error::NoSoportado);
        }
        Ok(d)
    }

    /// Traduce un pedido (`particion`, `lba` y `largo` en bytes) a sectores
    /// absolutos, comprobando que cabe en el disco o en la partición.
    fn rango(&mut self, d: usize, particion: u32, lba: u64, largo: u64) -> Result<Rango, Error> {
        let puerto = self.puerto_de(d);
        let tam = u64::from(puerto.tamano_sector());
        let total = puerto.sectores();
        if largo == 0 || largo % tam != 0 {
            return Err(Error::ArgumentoInvalido);
        }
        let sectores = largo / tam;
        let (inicio, cantidad) = if particion == SIN_PARTICION {
            (0, total)
        } else {
            let tabla = self.discos[d].tabla.as_ref().ok_or(Error::NoEncontrado)?;
            let p = tabla.particiones.iter().find(|p| p.indice == particion).ok_or(Error::NoEncontrado)?;
            if p.ultimo_lba < p.primer_lba || p.ultimo_lba >= total {
                // Una entrada que se sale del disco no se usa.
                return Err(Error::FormatoInvalido);
            }
            (p.primer_lba, p.sectores())
        };
        match lba.checked_add(sectores) {
            Some(fin) if fin <= cantidad => Ok(Rango { lba: inicio + lba, sectores }),
            _ => Err(Error::FueraDeRango),
        }
    }

    fn ver_fallo(f: Fallo) -> Error {
        // El detalle ya se mostró y quedó en el registro del puerto.
        f.error
    }

    // --- Operaciones -----------------------------------------------------------------------

    fn listar(&mut self, posicion: usize, id: u32) -> Result<(), Error> {
        let mut cuerpo = Vec::new();
        for d in 0..self.discos.len() {
            let info = self.puerto_de(d).info(d as u32);
            cuerpo.extend_from_slice(bytes_de(&info));
        }
        let r = Respuesta { total: self.discos.len() as u32, cantidad: self.discos.len() as u32, ..Respuesta::default() };
        self.responder(posicion, id, &r, &cuerpo);
        Ok(())
    }

    fn identificar(&mut self, posicion: usize, id: u32, disco: u32) -> Result<(), Error> {
        let d = disco as usize;
        if d >= self.discos.len() {
            return Err(Error::NoEncontrado);
        }
        let puerto = self.puerto_de(d);
        let info = puerto.info(disco);
        let mut cuerpo = Vec::new();
        cuerpo.extend_from_slice(bytes_de(&info));
        let mut crudo = puerto.crudo().to_vec();
        crudo.resize(disco::ata::LARGO_IDENTIFICAR, 0);
        cuerpo.extend_from_slice(&crudo);
        self.responder(posicion, id, &Respuesta { cantidad: 1, total: 1, ..Respuesta::default() }, &cuerpo);
        Ok(())
    }

    fn particiones(&mut self, posicion: usize, id: u32, disco: u32) -> Result<(), Error> {
        let d = self.disco_usable(disco)?;
        self.leer_tabla(d);
        let tabla = self.discos[d].tabla.as_ref().ok_or(Error::Hardware)?;
        let mut cuerpo = Vec::new();
        cuerpo.extend_from_slice(bytes_de(&tabla.info));
        for p in &tabla.particiones {
            cuerpo.extend_from_slice(bytes_de(p));
        }
        let r = Respuesta { total: tabla.particiones.len() as u32, cantidad: tabla.particiones.len() as u32, ..Respuesta::default() };
        self.responder(posicion, id, &r, &cuerpo);
        Ok(())
    }

    fn leer_mensaje(&mut self, posicion: usize, id: u32, c: &Peticion) -> Result<(), Error> {
        let d = self.disco_usable(c.disco)?;
        if c.largo as usize > MAX_BYTES_DATOS {
            return Err(Error::ArgumentoInvalido);
        }
        let rango = self.rango(d, c.particion, c.lba, u64::from(c.largo))?;
        let datos = self.puerto_de(d).leer_con_bufer(rango.lba, rango.sectores).map_err(Self::ver_fallo)?;
        let r = Respuesta { valor: datos.len() as u64, ..Respuesta::default() };
        self.responder(posicion, id, &r, &datos);
        Ok(())
    }

    /// ZONA PROTEGIDA: con `transferir_fijada` (cuando `escribir`) son las únicas
    /// funciones del servicio que mandan una orden de escritura al disco.
    /// Antes de tocar nada comprueba que la conexión puede escribir y que el
    /// pedido cabe en el disco o en la partición.
    fn escribir_sectores(&mut self, posicion: usize, d: usize, c: &Peticion, datos: &[u8]) -> Result<(), Error> {
        if self.conexiones[posicion].solo_lectura {
            return Err(Error::SinDerechos);
        }
        let rango = self.rango(d, c.particion, c.lba, datos.len() as u64)?;
        let fua = c.opciones & opciones::FUA != 0;
        self.puerto_de(d).escribir_con_bufer(rango.lba, datos, fua).map_err(Self::ver_fallo)?;
        if c.particion == SIN_PARTICION {
            // Puede haber tocado la tabla de particiones.
            self.leer_tabla(d);
        }
        Ok(())
    }

    fn escribir_mensaje(&mut self, posicion: usize, id: u32, c: &Peticion, datos: &[u8]) -> Result<(), Error> {
        if self.conexiones[posicion].solo_lectura {
            return Err(Error::SinDerechos);
        }
        let d = self.disco_usable(c.disco)?;
        if datos.len() != c.largo as usize || datos.len() > MAX_BYTES_DATOS {
            return Err(Error::ArgumentoInvalido);
        }
        self.escribir_sectores(posicion, d, c, datos)?;
        let r = Respuesta { valor: datos.len() as u64, ..Respuesta::default() };
        self.responder(posicion, id, &r, &[]);
        Ok(())
    }

    fn vaciar(&mut self, posicion: usize, id: u32, disco: u32) -> Result<(), Error> {
        if self.conexiones[posicion].solo_lectura {
            return Err(Error::SinDerechos);
        }
        let d = self.disco_usable(disco)?;
        self.puerto_de(d).vaciar().map_err(Self::ver_fallo)?;
        self.responder(posicion, id, &Respuesta::default(), &[]);
        Ok(())
    }

    fn conectar(&mut self, posicion: usize, id: u32, c: &Peticion, manijas: Vec<ManijaRecibida>) -> Result<(), Error> {
        let recibida = manijas.into_iter().next().ok_or(Error::ArgumentoInvalido)?;
        if recibida.tipo != Some(TipoObjeto::Canal) {
            return Err(Error::TipoIncorrecto);
        }
        let solo_lectura = c.opciones & opciones::SOLO_LECTURA != 0;
        // Una conexión de solo lectura no puede abrir una que escriba.
        if self.conexiones[posicion].solo_lectura && !solo_lectura {
            return Err(Error::SinDerechos);
        }
        self.agregar_conexion(Canal::desde_manija(recibida.manija), solo_lectura)?;
        self.responder(posicion, id, &Respuesta::default(), &[]);
        Ok(())
    }

    // --- Pedidos pendientes ----------------------------------------------------------------

    /// El acceso de un `LEER`, `ESCRIBIR` o `VACIAR` que debe esperar a un
    /// pendiente de su conexión. `None` si se hace ya (o si se rechaza ya: un
    /// pedido mal hecho no toca el disco y se responde al llegar).
    fn acceso_que_espera(&mut self, posicion: usize, c: &Peticion) -> Option<Acceso> {
        if self.conexiones[posicion].pendientes.is_empty() {
            return None;
        }
        let escribe = match c.operacion {
            operacion::LEER => false,
            operacion::ESCRIBIR | operacion::VACIAR if !self.conexiones[posicion].solo_lectura => true,
            _ => return None,
        };
        let d = self.disco_usable(c.disco).ok()?;
        let acceso = if c.operacion == operacion::VACIAR {
            Acceso { disco: c.disco, desde: 0, hasta: 0, escribe: false, vaciar: true, relativo: false }
        } else {
            self.acceso(d, c, u64::from(c.largo), escribe).ok()?
        };
        let pendientes = &self.conexiones[posicion].pendientes;
        pendientes.iter().any(|p| p.acceso.detiene(&acceso)).then_some(acceso)
    }

    fn acceso(&mut self, d: usize, c: &Peticion, largo: u64, escribe: bool) -> Result<Acceso, Error> {
        let r = self.rango(d, c.particion, c.lba, largo)?;
        let relativo = c.particion != SIN_PARTICION;
        Ok(Acceso { disco: c.disco, desde: r.lba, hasta: r.lba + r.sectores, escribe, vaciar: false, relativo })
    }

    /// Guarda un pedido para más tarde y devuelve su número.
    fn apartar(&mut self, posicion: usize, id: u32, cabecera: Peticion, acceso: Acceso, trabajo: Diferido) -> Result<u64, Error> {
        let pendientes = &mut self.conexiones[posicion].pendientes;
        if pendientes.len() >= MAX_PENDIENTES {
            return Err(Error::Ocupado);
        }
        self.siguiente_pendiente += 1;
        let numero = self.siguiente_pendiente;
        pendientes.push(Pendiente { numero, id, cabecera, acceso, trabajo });
        Ok(numero)
    }

    /// Hace, en orden de llegada, los pendientes de una conexión que ya no
    /// esperan ni su fijación ni a otro anterior.
    fn avanzar(&mut self, posicion: usize) {
        loop {
            let pendientes = &self.conexiones[posicion].pendientes;
            let puede = (0..pendientes.len()).find(|&i| {
                !matches!(pendientes[i].trabajo, Diferido::Fijando)
                    && !pendientes[..i].iter().any(|a| a.acceso.detiene(&pendientes[i].acceso))
            });
            let Some(i) = puede else { return };
            let p = self.conexiones[posicion].pendientes.remove(i);
            let c = p.cabecera;
            let resultado = match p.trabajo {
                Diferido::Leer => self.leer_mensaje(posicion, p.id, &c),
                Diferido::Escribir(datos) => self.escribir_mensaje(posicion, p.id, &c, &datos),
                Diferido::Vaciar => self.vaciar(posicion, p.id, c.disco),
                Diferido::Fijada { fijacion, direcciones, _memoria } => {
                    self.transferir_fijada(posicion, p.id, &c, fijacion, &direcciones)
                }
                Diferido::Fijando => Ok(()),
            };
            if let Err(e) = resultado {
                self.responder_error(posicion, p.id, e);
            }
        }
    }

    /// Las fijaciones que terminaron los hilos. Si el pedido ya no está (su
    /// cliente se fue), la fijación y la memoria se sueltan aquí.
    fn atender_fijaciones(&mut self) {
        for Listo { numero, memoria, fijado } in self.fijadores.recoger() {
            let donde = self.conexiones.iter().enumerate().find_map(|(posicion, c)| {
                c.pendientes.iter().position(|p| p.numero == numero).map(|i| (posicion, i))
            });
            let Some((posicion, i)) = donde else { continue };
            match fijado {
                Ok((fijacion, direcciones)) => {
                    self.conexiones[posicion].pendientes[i].trabajo = Diferido::Fijada { fijacion, direcciones, _memoria: memoria };
                }
                Err(e) => {
                    let p = self.conexiones[posicion].pendientes.remove(i);
                    self.responder_error(posicion, p.id, e);
                }
            }
            self.avanzar(posicion);
        }
    }

    /// `LEER_MEMORIA` y `ESCRIBIR_MEMORIA`: el disco hace DMA directamente
    /// sobre las páginas de la memoria del cliente, fijadas en el dominio del
    /// controlador mientras dura el pedido. Aquí se comprueba el pedido y se
    /// manda a fijar; `transferir_fijada` lo termina.
    fn por_memoria(
        &mut self,
        posicion: usize,
        id: u32,
        c: &Peticion,
        manijas: Vec<ManijaRecibida>,
        escribir: bool,
    ) -> Result<(), Error> {
        if escribir && self.conexiones[posicion].solo_lectura {
            return Err(Error::SinDerechos);
        }
        let d = self.disco_usable(c.disco)?;
        let recibida = manijas.into_iter().next().ok_or(Error::ArgumentoInvalido)?;
        if recibida.tipo != Some(TipoObjeto::Memoria) {
            return Err(Error::TipoIncorrecto);
        }
        let memoria = Memoria::desde_manija(recibida.manija);
        let largo = u64::from(c.largo);
        let paginas_largo = largo.checked_next_multiple_of(PAGINA).ok_or(Error::FueraDeRango)?;
        if c.desplazamiento % PAGINA != 0 {
            return Err(Error::ArgumentoInvalido);
        }
        let tamano = memoria.tamano()?;
        match c.desplazamiento.checked_add(paginas_largo) {
            Some(fin) if fin <= tamano => {}
            _ => return Err(Error::FueraDeRango),
        }
        let acceso = self.acceso(d, c, largo, escribir)?;
        let dominio = DominioDma::desde_manija(self.puerto_de(d).dominio().manija().duplicar_igual()?);
        let numero = self.apartar(posicion, id, *c, acceso, Diferido::Fijando)?;
        let permisos = if escribir { mapeo::LEER } else { mapeo::ESCRIBIR };
        let trabajo = Trabajo { numero, dominio, memoria, desplazamiento: c.desplazamiento, largo: paginas_largo, permisos };
        self.fijadores.pedir(trabajo).inspect_err(|_| {
            self.conexiones[posicion].pendientes.retain(|p| p.numero != numero);
        })
    }

    /// La segunda mitad de `por_memoria`, con la memoria ya fijada. El disco y
    /// el rango se vuelven a comprobar: desde que llegó el pedido pudo caer el
    /// puerto o cambiar la tabla.
    fn transferir_fijada(
        &mut self,
        posicion: usize,
        id: u32,
        c: &Peticion,
        fijacion: Fijacion,
        direcciones: &[u64],
    ) -> Result<(), Error> {
        let escribir = c.operacion == operacion::ESCRIBIR_MEMORIA;
        if escribir && self.conexiones[posicion].solo_lectura {
            return Err(Error::SinDerechos);
        }
        let d = self.disco_usable(c.disco)?;
        let largo = u64::from(c.largo);
        let rango = self.rango(d, c.particion, c.lba, largo)?;
        let mut tramos: Vec<Tramo> = Vec::new();
        let mut resto = largo;
        for &bus in direcciones {
            if resto == 0 {
                break;
            }
            let n = resto.min(PAGINA);
            match tramos.last_mut() {
                Some(t) if t.bus + t.largo == bus => t.largo += n,
                _ => tramos.push(Tramo { bus, largo: n }),
            }
            resto -= n;
        }
        let fua = c.opciones & opciones::FUA != 0;
        let resultado = self.puerto_de(d).transferir(escribir, rango.lba, rango.sectores, &tramos, fua);
        // Cerrar la fijación desmapea las páginas de la IOMMU.
        drop(fijacion);
        resultado.map_err(Self::ver_fallo)?;
        if escribir && c.particion == SIN_PARTICION {
            self.leer_tabla(d);
        }
        let r = Respuesta { valor: largo, ..Respuesta::default() };
        self.responder(posicion, id, &r, &[]);
        Ok(())
    }

    /// `ENERGIA`: si el servicio oye los eventos de energía y lo que ha hecho con
    /// ellos (`biblioteca::energia::InformeEnergia`).
    fn informe_energia(&mut self, posicion: usize, id: u32) -> Result<(), Error> {
        let informe = match &self.energia {
            Some(o) => o.informe(),
            None => energia::InformeEnergia::default(),
        };
        self.responder(posicion, id, &Respuesta::default(), &informe.a_bytes());
        Ok(())
    }

    fn errores(&mut self, posicion: usize, id: u32, disco: u32) -> Result<(), Error> {
        let d = disco as usize;
        if d >= self.discos.len() {
            return Err(Error::NoEncontrado);
        }
        let controlador = self.discos[d].controlador;
        let mut texto = String::new();
        texto.push_str(&self.controladores[controlador].descripcion);
        texto.push('\n');
        for n in &self.controladores[controlador].notas {
            texto.push_str(&format!("  controlador: {}\n", n));
        }
        let puerto = self.puerto_de(d);
        texto.push_str(&format!("{}: tipo {}\n", puerto.nombre(), nombre_tipo(puerto.tipo)));
        for r in &puerto.registro {
            texto.push_str(&format!("  {}\n", r));
        }
        let bytes = texto.into_bytes();
        let largo = bytes.len().min(MAX_BYTES_DATOS);
        self.responder(posicion, id, &Respuesta::default(), &bytes[..largo]);
        Ok(())
    }
}

fn nombre_tipo(tipo: u32) -> &'static str {
    match tipo {
        tipo_disco::ATA => "disco ATA",
        tipo_disco::ATAPI => "ATAPI (solo se lista)",
        _ => "otro (solo se lista)",
    }
}

/// Lee `sectores` sectores desde `lba` con el búfer propio, en las tandas que
/// quepan.
fn leer_sectores(puerto: &mut PuertoSata, lba: u64, sectores: u64) -> Result<Vec<u8>, Fallo> {
    let por_vez = (crate::ahci::BYTES_BUFER as u64 / u64::from(puerto.tamano_sector())).max(1);
    let mut salida = Vec::new();
    let mut hecho = 0u64;
    while hecho < sectores {
        let n = (sectores - hecho).min(por_vez);
        salida.extend_from_slice(&puerto.leer_con_bufer(lba + hecho, n)?);
        hecho += n;
    }
    Ok(salida)
}
