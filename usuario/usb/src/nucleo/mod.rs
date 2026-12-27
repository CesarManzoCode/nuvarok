//! El núcleo USB: todo lo que no depende del anfitrión. Un `Controlador` es uno
//! (`AnfitrionUsb`) con lo que cuelga de él: enumera, maneja los concentradores,
//! elige configuración, reparte las interfaces entre las clases de dentro y las
//! demás las publica para los controladores de aparato.
//!
//! El anfitrión deja sucesos y el núcleo los junta (`juntar`), que solo anota:
//! se llama muchas veces mientras se espera algo. Lo que hay que hacer con ellos
//! se hace en `servir`, uno por uno.

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, VecDeque};
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::ops::{Deref, DerefMut};

use administrador::Cliente as ClienteAdministrador;
use biblioteca as nv;
use controlador::buses::usb::Velocidad;
use controlador::cargador::Cargado;
use controlador::familias::Reanudacion;
use controlador::familias::usb::{
    AnfitrionUsb, Capacidades, Datos, Fin, Modo, Pedido, PuertoRaiz, PuntoNuevo, Suceso, Terminada, TipoPunto, Tt, Usb, VelocidadEnlace,
    armar_setup,
};
use controlador::{Causa as CausaFallo, Fallo};
use nv::Puerto;
use nv::tiempo::{Duracion, Instante};
use usb::{EventoUsb, velocidad};

use crate::clases::{self, Clase, Completada, InfoDispositivo, Manejador};
use crate::descriptores::{ConfiguracionUsb, DescAparato, SolicitudControl};
use crate::error::{Causa, ErrorUsb, R};

mod ctxclase;
mod enumeracion;
mod funciones;
mod hub;
mod particulares;
mod remoto;

use funciones::Funcion;
use hub::Hub;
use particulares::Particular;
use remoto::ClienteRemoto;

pub use remoto::BASE_CLAVE_REMOTA;

/// Fallos seguidos de una lectura permanente tras los que se deja de armar.
const MAX_ERRORES_PERIODICA: u32 = 5;
/// Lo que espera una transferencia de control.
const PLAZO_CONTROL: Duracion = Duracion::desde_ms(3000);
/// Bytes de las lecturas permanentes de más (`armar_periodicas`) en un
/// controlador: su memoria DMA es para todos.
const MAX_EXTRAS: usize = 1024 * 1024;
/// Veces que se intenta recuperar un controlador que murió, y cada cuánto se
/// vuelve a contar.
const MAX_RECUPERACIONES: u32 = 3;
const VENTANA_RECUPERACIONES: Duracion = Duracion::desde_s(600);

/// De dónde sale el anfitrión.
pub enum Anfitrion {
    /// El xHCI de este servicio.
    Propio(Box<dyn AnfitrionUsb>),
    /// Un módulo del catálogo.
    Modulo(Cargado<Usb>),
}

impl Deref for Anfitrion {
    type Target = dyn AnfitrionUsb;

    fn deref(&self) -> &Self::Target {
        match self {
            Anfitrion::Propio(a) => &**a,
            Anfitrion::Modulo(m) => &***m,
        }
    }
}

impl DerefMut for Anfitrion {
    fn deref_mut(&mut self) -> &mut Self::Target {
        match self {
            Anfitrion::Propio(a) => &mut **a,
            Anfitrion::Modulo(m) => &mut ***m,
        }
    }
}

/// Con qué se arma un `Controlador`.
pub struct Origen {
    pub indice: usize,
    /// Nombre en el administrador de aparatos (`usb0`).
    pub nombre: String,
    /// Fabricante y aparato PCI.
    pub pci: (u16, u16),
    /// `EntradaAparato::direccion`, y su ruta.
    pub direccion: u32,
    pub ruta: String,
}

/// Una lectura que se vuelve a armar sola.
struct Periodica {
    largo: usize,
    cuantas: usize,
    armadas: usize,
}

/// Un punto abierto.
struct PuntoAbierto {
    nuevo: PuntoNuevo,
    periodica: Option<Periodica>,
    errores: u32,
}

/// Quien atiende una o varias interfaces dentro del servicio.
pub struct ManejadorActivo {
    pub nombre: String,
    /// Sale de aquí mientras corre.
    pub objeto: Option<Box<dyn Manejador>>,
    /// `bEndpointAddress`.
    pub endpoints: Vec<u8>,
    pub interfaces: Vec<u8>,
}

/// Un aparato conectado.
pub struct Dispositivo {
    pub ranura: u8,
    pub info: InfoDispositivo,
    desc: DescAparato,
    /// Los 18 bytes de su descriptor.
    crudo: Vec<u8>,
    configuraciones: Vec<ConfiguracionUsb>,
    enlace: VelocidadEnlace,
    pub ruta: u32,
    pub puerto_raiz: u8,
    pub nivel: u8,
    pub padre: Option<u8>,
    pub puerto_padre: u8,
    tt: Option<Tt>,
    particular: Particular,
    idioma: Option<u16>,
    serie: Option<String>,
    puntos: BTreeMap<u8, PuntoAbierto>,
    /// La configuración puesta.
    pub config: Option<ConfiguracionUsb>,
    /// Las alternativas distintas de la 0: interfaz y alternativa.
    alternas: BTreeMap<u8, u8>,
    pub direccionado: bool,
    pub configurado: bool,
    pub manejadores: Vec<ManejadorActivo>,
    funciones: Vec<Funcion>,
    pub hub: Option<Hub>,
    /// Su puerto está suspendido.
    dormido: bool,
    /// Con ahorro de energía del enlace puesto.
    con_ahorro: bool,
}

/// Un puerto raíz y lo que tiene.
struct PuertoNucleo {
    info: PuertoRaiz,
    dispositivo: Option<u8>,
}

/// A quién le toca lo que termine.
#[derive(Clone, Copy, Debug)]
enum Destino {
    /// La de control que se está esperando.
    Espera,
    Clase { ranura: u8, punto: u8, id: u64 },
    Periodica { ranura: u8, punto: u8 },
    Remota { cliente: u32, id: u64, ranura: u8, punto: u8 },
}

/// Algo que hay que hacer en `servir`.
enum Tarea {
    Puerto(u8),
    /// Un punto que se detuvo por un error.
    Recuperar { ranura: u8, punto: u8, fin: Fin },
    Entregar { ranura: u8, completada: Completada },
    Despertar { ranura: u8 },
}

pub struct Controlador {
    pub indice: usize,
    pub nombre: String,
    pci: (u16, u16),
    direccion_pci: u32,
    ruta_pci: String,
    anfitrion: Anfitrion,
    capacidades: Capacidades,
    puertos: Vec<PuertoNucleo>,
    ranuras: Vec<Option<Dispositivo>>,
    clases: Vec<Box<dyn Clase>>,
    puerto_servicio: Puerto,
    administrador: Arc<ClienteAdministrador>,
    /// Sube con cada conexión o desconexión.
    pub generacion: u64,
    /// Eventos para los suscriptores.
    pub salida: Vec<EventoUsb>,
    /// Con qué murió.
    muerto: Option<String>,
    recuperaciones: u32,
    recuperaciones_desde: Instante,
    siguiente_id: u64,
    pendientes: BTreeMap<u64, Destino>,
    tareas: VecDeque<Tarea>,
    /// La de control que se espera, y cómo terminó.
    esperada: u64,
    respuesta: Option<Terminada>,
    /// Direcciones en uso, si las reparte el servicio.
    direcciones: u128,
    extras: usize,
    clientes: BTreeMap<u32, ClienteRemoto>,
    siguiente_remoto: u32,
}

pub(crate) fn pausa_ms(ms: u64) {
    nv::hilo::dormir(Duracion::desde_ms(ms));
}

fn pausa_us(us: u64) {
    nv::hilo::dormir_ns(us * 1_000);
}

/// `usb::velocidad::*` de una velocidad.
fn codigo_velocidad(v: Velocidad) -> u8 {
    match v {
        Velocidad::Baja => velocidad::BAJA,
        Velocidad::Completa => velocidad::PLENA,
        Velocidad::Alta => velocidad::ALTA,
        Velocidad::Super => velocidad::SUPER,
        Velocidad::SuperPlus => velocidad::SUPER_PLUS,
    }
}

pub(crate) fn nombre_velocidad(v: Velocidad) -> &'static str {
    usb::nombre_velocidad(codigo_velocidad(v))
}

fn desconectado(ranura: u8) -> ErrorUsb {
    ErrorUsb::nuevo(format!("la ranura {}", ranura), Causa::Desconectado)
}

impl Controlador {
    pub fn nuevo(o: Origen, anfitrion: Anfitrion, puerto: &Puerto, administrador: Arc<ClienteAdministrador>) -> R<Controlador> {
        use crate::error::ConLugar;
        let puerto_servicio = Puerto::desde_manija(puerto.duplicar_igual().en("ObjetoDuplicar (puerto del servicio)")?);
        let capacidades = anfitrion.capacidades();
        let puertos = anfitrion.puertos().into_iter().map(|info| PuertoNucleo { info, dispositivo: None }).collect();
        Ok(Controlador {
            indice: o.indice,
            nombre: o.nombre,
            pci: o.pci,
            direccion_pci: o.direccion,
            ruta_pci: o.ruta,
            anfitrion,
            capacidades,
            puertos,
            ranuras: (0..=255).map(|_| None).collect(),
            clases: clases::registro(),
            puerto_servicio,
            administrador,
            generacion: 0,
            salida: Vec::new(),
            muerto: None,
            recuperaciones: 0,
            recuperaciones_desde: Instante::ahora(),
            siguiente_id: 1,
            pendientes: BTreeMap::new(),
            tareas: VecDeque::new(),
            esperada: 0,
            respuesta: None,
            // La 0 es la de los que todavía no tienen.
            direcciones: 1,
            extras: 0,
            clientes: BTreeMap::new(),
            siguiente_remoto: 0,
        })
    }

    pub fn id_de(&self, ranura: u8) -> u32 {
        (self.indice as u32) << 8 | u32::from(ranura)
    }

    pub fn id_controlador(&self) -> u32 {
        0x8000_0000 | self.indice as u32
    }

    fn en_ranura(&self, ranura: u8) -> R<&Dispositivo> {
        self.ranuras.get(usize::from(ranura)).and_then(|d| d.as_ref()).ok_or_else(|| desconectado(ranura))
    }

    fn en_ranura_mut(&mut self, ranura: u8) -> R<&mut Dispositivo> {
        self.ranuras.get_mut(usize::from(ranura)).and_then(|d| d.as_mut()).ok_or_else(|| desconectado(ranura))
    }

    fn vivo(&self, que: &str) -> R<()> {
        match &self.muerto {
            None => Ok(()),
            Some(_) => Err(ErrorUsb::nuevo(que, Causa::Muerto)),
        }
    }

    /// Lo que contestó el anfitrión, como error del servicio.
    fn de(&self, donde: &str, f: Fallo) -> ErrorUsb {
        if self.muerto.is_some() { ErrorUsb::nuevo(format!("{}: {}", donde, f), Causa::Muerto) } else { ErrorUsb::de_fallo(donde, f) }
    }

    // --- Sucesos -----------------------------------------------------------------------

    /// Un aviso del anfitrión (`Avisos`).
    pub fn aviso(&mut self, numero: u32, paquete: &nv::interfaz::Paquete) {
        self.anfitrion.atender(numero, paquete);
    }

    /// Junta lo que haya pasado, sin actuar todavía.
    fn juntar(&mut self) {
        if self.muerto.is_some() {
            return;
        }
        self.anfitrion.revisar();
        while let Some(s) = self.anfitrion.tomar() {
            match s {
                Suceso::Terminada(t) => self.termino(t),
                Suceso::Puerto(n) => self.anotar_puerto(n),
                Suceso::Despertar { ranura, interfaz } => {
                    crate::nota!("{} ranura {}: la interfaz {} pidió despertar", self.nombre, ranura, interfaz);
                    self.tareas.push_back(Tarea::Despertar { ranura });
                }
                Suceso::Muerto(motivo) => {
                    crate::error!("{}: el controlador dejó de servir: {}", self.nombre, motivo);
                    self.muerto = Some(motivo);
                    return;
                }
            }
        }
    }

    fn anotar_puerto(&mut self, n: u8) {
        if !self.tareas.iter().any(|t| matches!(t, Tarea::Puerto(p) if *p == n)) {
            self.tareas.push_back(Tarea::Puerto(n));
        }
    }

    fn termino(&mut self, t: Terminada) {
        // Una que se dejó de esperar no es de nadie.
        let Some(destino) = self.pendientes.remove(&t.id) else { return };
        let detenido = t.fin.detiene() && t.paquetes.is_empty();
        match destino {
            // Quien la espera recupera el punto.
            Destino::Espera => {
                self.respuesta = Some(t);
                return;
            }
            Destino::Clase { ranura, punto, id } => {
                if detenido {
                    self.tareas.push_back(Tarea::Recuperar { ranura, punto, fin: t.fin });
                }
                let completada = Completada { endpoint: punto, id, fin: t.fin, codigo: t.codigo, transferidos: t.largo, datos: t.datos };
                self.tareas.push_back(Tarea::Entregar { ranura, completada });
            }
            Destino::Periodica { ranura, punto } => {
                self.termino_periodica(ranura, punto, t.fin);
                let completada = Completada { endpoint: punto, id: 0, fin: t.fin, codigo: t.codigo, transferidos: t.largo, datos: t.datos };
                self.tareas.push_back(Tarea::Entregar { ranura, completada });
            }
            Destino::Remota { cliente, id, ranura, punto } => {
                if detenido {
                    self.tareas.push_back(Tarea::Recuperar { ranura, punto, fin: t.fin });
                }
                self.termino_remota(cliente, id, t);
            }
        }
    }

    /// Una lectura permanente terminó: si fue bien, se vuelve a armar ya.
    fn termino_periodica(&mut self, ranura: u8, punto: u8, fin: Fin) {
        let Some(p) = self.punto_mut(ranura, punto) else { return };
        if let Some(q) = p.periodica.as_mut() {
            q.armadas = q.armadas.saturating_sub(1);
        }
        if fin.bien() {
            p.errores = 0;
            // Si ahora no se puede, lo reintenta `tics`.
            let _ = self.completar_periodica(ranura, punto);
        } else {
            p.errores += 1;
            self.tareas.push_back(Tarea::Recuperar { ranura, punto, fin });
        }
    }

    fn punto_mut(&mut self, ranura: u8, punto: u8) -> Option<&mut PuntoAbierto> {
        self.ranuras.get_mut(usize::from(ranura))?.as_mut()?.puntos.get_mut(&punto)
    }

    // --- Transferencias ----------------------------------------------------------------

    fn encolar(&mut self, ranura: u8, punto: u8, modo: Modo<'_>, datos: Datos<'_>, destino: Destino) -> Result<u64, Fallo> {
        let id = self.siguiente_id;
        self.siguiente_id += 1;
        self.anfitrion.encolar(ranura, &Pedido { id, punto, modo, datos })?;
        self.pendientes.insert(id, destino);
        Ok(id)
    }

    /// Una transferencia de control en el endpoint 0, esperando su fin (3 s como
    /// mucho).
    pub fn control(&mut self, ranura: u8, s: SolicitudControl, salida: &[u8], max_entrada: usize) -> R<Vec<u8>> {
        self.vivo("transferencia de control")?;
        self.en_ranura(ranura)?;
        self.esperar_control_remoto(ranura);
        let largo = if s.es_entrada() { max_entrada } else { salida.len() };
        let Ok(largo16) = u16::try_from(largo) else {
            return Err(ErrorUsb::nuevo(format!("transferencia de control de {} bytes", largo), Causa::NoSoportado));
        };
        let que = |fin: &str| {
            format!(
                "transferencia de control (tipo {:#04x}, solicitud {:#04x}, valor {:#06x}, índice {:#06x}, largo {}){}",
                s.tipo, s.solicitud, s.valor, s.indice, largo, fin
            )
        };
        let datos = match (largo, s.es_entrada()) {
            (0, _) => Datos::Nada,
            (_, true) => Datos::Entran(largo),
            (_, false) => Datos::Salen(salida),
        };
        let setup = armar_setup(s.tipo, s.solicitud, s.valor, s.indice, largo16);
        let id = self.encolar(ranura, 0, Modo::Control(setup), datos, Destino::Espera).map_err(|f| self.de(&que(""), f))?;
        self.esperada = id;
        self.respuesta = None;
        let limite = Instante::ahora().mas(PLAZO_CONTROL);
        let t = loop {
            self.juntar();
            if let Some(t) = self.respuesta.take_if(|t| t.id == id) {
                break t;
            }
            self.vivo("transferencia de control")?;
            if limite.vencido() {
                // Sigue en el anillo: sin sacarla, el endpoint 0 no atendería ninguna otra (E-170).
                self.vaciar_control(ranura, Fin::Transaccion);
                return Err(ErrorUsb::plazo(que(" sin respuesta en 3 s")));
            }
            pausa_us(100);
        };
        if self.en_ranura(ranura).is_ok_and(|d| d.particular.control_lento) {
            pausa_ms(20);
        }
        if t.fin.bien() {
            return Ok(t.datos);
        }
        self.vaciar_control(ranura, t.fin);
        Err(ErrorUsb::nuevo(que(""), Causa::Transferencia(t.fin, t.codigo)))
    }

    /// Deja listo el endpoint 0 tras un error.
    fn vaciar_control(&mut self, ranura: u8, fin: Fin) {
        if let Err(e) = self.vaciar(ranura, 0, fin) {
            crate::nota!("{}: no se pudo recuperar el endpoint 0 de la ranura {}: {}", self.nombre, ranura, e);
        }
    }

    /// Vacía un punto en el anfitrión y lo deja listo. Lo que tenía encolado de
    /// un cliente de fuera le termina con un fallo; lo demás se descarta.
    fn vaciar(&mut self, ranura: u8, punto: u8, fin: Fin) -> R<()> {
        let ids = self.anfitrion.cancelar(ranura, punto).map_err(|f| self.de(&format!("vaciar el endpoint {:#04x}", punto), f))?;
        for id in ids {
            match self.pendientes.remove(&id) {
                Some(Destino::Periodica { ranura, punto }) => {
                    if let Some(q) = self.punto_mut(ranura, punto).and_then(|p| p.periodica.as_mut()) {
                        q.armadas = q.armadas.saturating_sub(1);
                    }
                }
                Some(Destino::Remota { cliente, id, .. }) => self.cancelada_remota(cliente, id),
                _ => {}
            }
        }
        self.limpiar_tt(ranura, punto, fin);
        Ok(())
    }

    /// Tras un error a medias, el concentrador que traduce puede quedar con la
    /// transacción en su búfer (USB 2.0, 11.17.5): se le pide que lo suelte.
    fn limpiar_tt(&mut self, ranura: u8, punto: u8, fin: Fin) {
        if fin.bien() || fin == Fin::Rechazo {
            return;
        }
        let Ok(d) = self.en_ranura(ranura) else { return };
        let Some(tt) = d.tt else { return };
        let tipo = match d.puntos.get(&punto).map(|p| p.nuevo.punto.tipo) {
            None if punto == 0 => 0u16,
            Some(TipoPunto::Bulk) => 2,
            _ => return,
        };
        let direccion = u16::from(self.anfitrion.direccion(ranura) & 0x7f);
        let sentidos: &[u16] = if punto == 0 { &[0, 1 << 15] } else { &[(punto as u16 & 0x80) << 8] };
        for sentido in sentidos {
            let valor = u16::from(punto & 0x0f) | direccion << 4 | tipo << 11 | sentido;
            let puerto = if tt.multiple { u16::from(tt.puerto) } else { 1 };
            if let Err(e) = self.control(tt.concentrador, SolicitudControl::nueva(0x23, hub::LIMPIAR_BUFER_TT, valor, puerto), &[], 0) {
                crate::nota!("{} ranura {}: CLEAR_TT_BUFFER: {}", self.nombre, tt.concentrador, e);
                return;
            }
        }
    }

    /// Deja armadas hasta `cuantas` lecturas que se rearman solas; de la segunda
    /// en adelante, solo mientras no pasen de `MAX_EXTRAS` en total.
    pub fn armar_periodica(&mut self, ranura: u8, direccion: u8, largo: usize, cuantas: usize) -> R<()> {
        let extras = MAX_EXTRAS.saturating_sub(self.extras).checked_div(largo).unwrap_or(0).min(cuantas.saturating_sub(1));
        match self.punto_mut(ranura, direccion) {
            // Quien la arma empieza de nuevo: los errores de antes no cuentan (E-171).
            Some(p) if p.periodica.is_none() && p.nuevo.punto.es_entrada() => {
                p.periodica = Some(Periodica { largo, cuantas: extras + 1, armadas: 0 });
                p.errores = 0;
            }
            _ => {
                return Err(ErrorUsb::nuevo(
                    format!("el endpoint {:#04x} no está abierto, no es de entrada o ya tiene una transferencia periódica", direccion),
                    Causa::NoSoportado,
                ));
            }
        }
        self.extras += extras * largo;
        let r = self.completar_periodica(ranura, direccion);
        // Con una basta; las demás las reintenta `tics`.
        let armadas = self.punto_mut(ranura, direccion).and_then(|p| p.periodica.as_ref()).map_or(0, |q| q.armadas);
        if armadas > 0 {
            return Ok(());
        }
        if r.is_err() {
            self.soltar_periodica(ranura, direccion);
        }
        r
    }

    /// Arma las que falten de una lectura permanente.
    fn completar_periodica(&mut self, ranura: u8, punto: u8) -> R<()> {
        loop {
            let Some(q) = self.punto_mut(ranura, punto).and_then(|p| p.periodica.as_ref()) else { return Ok(()) };
            if q.armadas >= q.cuantas {
                return Ok(());
            }
            let largo = q.largo;
            self.encolar(ranura, punto, Modo::Normal { vacio: false, corriente: 0 }, Datos::Entran(largo), Destino::Periodica { ranura, punto })
                .map_err(|f| self.de(&format!("armar la lectura del endpoint {:#04x}", punto), f))?;
            if let Some(q) = self.punto_mut(ranura, punto).and_then(|p| p.periodica.as_mut()) {
                q.armadas += 1;
            }
        }
    }

    /// Deja de rearmar una lectura permanente.
    fn soltar_periodica(&mut self, ranura: u8, punto: u8) {
        if let Some(q) = self.punto_mut(ranura, punto).and_then(|p| p.periodica.take()) {
            self.extras = self.extras.saturating_sub((q.cuantas - 1) * q.largo);
        }
    }

    /// Arma una transferencia de salida.
    pub fn enviar(&mut self, ranura: u8, direccion: u8, datos: &[u8], id: u64) -> R<()> {
        let que = if datos.is_empty() { Datos::Nada } else { Datos::Salen(datos) };
        self.una_vez(ranura, direccion, que, id)
    }

    /// Arma una transferencia de entrada, una vez.
    pub fn recibir(&mut self, ranura: u8, direccion: u8, largo: usize, id: u64) -> R<()> {
        self.una_vez(ranura, direccion, Datos::Entran(largo), id)
    }

    fn una_vez(&mut self, ranura: u8, punto: u8, datos: Datos<'_>, id: u64) -> R<()> {
        self.vivo("encolar una transferencia")?;
        self.recuperar_si_toca(ranura, punto);
        self.encolar(ranura, punto, Modo::Normal { vacio: false, corriente: 0 }, datos, Destino::Clase { ranura, punto, id })
            .map(drop)
            .map_err(|f| self.de(&format!("encolar en el endpoint {:#04x}", punto), f))
    }

    /// Si el punto está detenido por un error que todavía no se atendió, lo
    /// atiende ahora.
    fn recuperar_si_toca(&mut self, ranura: u8, punto: u8) {
        let toca = |t: &Tarea| matches!(t, Tarea::Recuperar { ranura: r, punto: p, .. } if (*r, *p) == (ranura, punto));
        if let Some(i) = self.tareas.iter().position(toca)
            && let Some(Tarea::Recuperar { fin, .. }) = self.tareas.remove(i)
        {
            self.recuperar(ranura, punto, fin);
        }
    }

    /// Cancela lo armado en un endpoint, sin que nadie reciba su fin, y deja de
    /// rearmar su lectura permanente.
    pub fn cancelar(&mut self, ranura: u8, direccion: u8) -> R<()> {
        self.vivo("cancelar")?;
        self.soltar_periodica(ranura, direccion);
        self.vaciar(ranura, direccion, Fin::Otro)?;
        // Lo que alcanzó a terminar mientras tanto tampoco se entrega.
        self.juntar();
        self.tareas.retain(|t| match t {
            Tarea::Entregar { ranura: r, completada } => (*r, completada.endpoint) != (ranura, direccion),
            Tarea::Recuperar { ranura: r, punto, .. } => (*r, *punto) != (ranura, direccion),
            _ => true,
        });
        Ok(())
    }

    pub fn reiniciar_secuencia(&mut self, ranura: u8, direccion: u8) -> R<()> {
        self.anfitrion
            .reiniciar_secuencia(ranura, direccion)
            .map_err(|f| self.de(&format!("volver a cero la secuencia del endpoint {:#04x}", direccion), f))
    }

    /// Saca a un punto de su detención y, si tenía una lectura permanente, la
    /// vuelve a armar, salvo que ya haya fallado demasiadas veces seguidas.
    fn recuperar(&mut self, ranura: u8, punto: u8, fin: Fin) {
        if self.en_ranura(ranura).is_err() {
            return;
        }
        if let Err(e) = self.vaciar(ranura, punto, fin) {
            crate::error!("{}: ranura {} endpoint {:#04x}: {}", self.nombre, ranura, punto, e);
            return;
        }
        let Some(p) = self.punto_mut(ranura, punto) else { return };
        if p.periodica.is_none() {
            return;
        }
        let errores = p.errores;
        if errores >= MAX_ERRORES_PERIODICA {
            // Sigue anotada, sin armar: quien la quiera de vuelta la cancela y la arma.
            crate::error!("{}: el endpoint {:#04x} de la ranura {} falló {} veces seguidas; se deja de leer", self.nombre, punto, ranura, errores);
        } else if let Err(e) = self.completar_periodica(ranura, punto) {
            crate::nota!("{}: no se pudo rearmar el endpoint {:#04x} de la ranura {}: {}", self.nombre, punto, ranura, e);
        }
    }

    /// Cierra unos puntos y abre otros con una sola orden.
    fn abrir(&mut self, ranura: u8, cerrar: &[u8], abrir: &[PuntoNuevo]) -> R<()> {
        self.vivo("abrir los endpoints")?;
        if cerrar.is_empty() && abrir.is_empty() {
            return Ok(());
        }
        for &p in cerrar {
            self.cancelar(ranura, p)?;
        }
        self.anfitrion.abrir(ranura, cerrar, abrir).map_err(|f| self.de("abrir los endpoints", f))?;
        let d = self.en_ranura_mut(ranura)?;
        for p in cerrar {
            d.puntos.remove(p);
        }
        for n in abrir {
            d.puntos.insert(n.punto.direccion, PuntoAbierto { nuevo: *n, periodica: None, errores: 0 });
        }
        Ok(())
    }

    // --- Servicio ----------------------------------------------------------------------

    /// Atiende todo lo pendiente hasta que no quede nada.
    pub fn servir(&mut self) {
        self.juntar();
        for _ in 0..10_000 {
            if self.muerto.is_some() {
                self.resucitar();
                if self.muerto.is_some() {
                    return;
                }
            }
            match self.tareas.pop_front() {
                Some(Tarea::Puerto(p)) => self.atender_puerto_raiz(p),
                Some(Tarea::Recuperar { ranura, punto, fin }) => self.recuperar(ranura, punto, fin),
                Some(Tarea::Entregar { ranura, completada }) => self.entregar(ranura, completada),
                Some(Tarea::Despertar { ranura }) => self.despertar_aparato(ranura),
                None => {
                    // Los clientes se miran al final: con la cola vacía, avisan
                    // ellos si vuelven a pedir algo.
                    if !self.servir_remotos() {
                        break;
                    }
                }
            }
            self.juntar();
        }
        self.tics();
    }

    /// Un controlador que murió se reinicia y sus aparatos se enumeran otra vez;
    /// si vuelve a morir muy seguido, se deja.
    fn resucitar(&mut self) {
        if self.recuperaciones_desde.mas(VENTANA_RECUPERACIONES).vencido() {
            self.recuperaciones = 0;
            self.recuperaciones_desde = Instante::ahora();
        }
        self.quitar_todos();
        if self.recuperaciones >= MAX_RECUPERACIONES {
            return;
        }
        self.recuperaciones += 1;
        match self.anfitrion.recuperar() {
            Ok(r) => {
                self.muerto = None;
                crate::error!("{}: recuperado, sus aparatos se enumeran otra vez: {}", self.nombre, r.notas.join("; "));
            }
            Err(f) => {
                self.recuperaciones = MAX_RECUPERACIONES;
                crate::error!("{}: no se pudo recuperar: {}", self.nombre, f);
            }
        }
    }

    /// El anfitrión ya no conoce ninguna ranura: se quitan los aparatos sin
    /// hablar con ellos.
    fn quitar_todos(&mut self) {
        let vivo = self.muerto.is_none();
        if vivo {
            self.muerto = Some(String::from("se está volviendo a tomar"));
        }
        for k in 0..self.puertos.len() {
            if let Some(r) = self.puertos[k].dispositivo.take() {
                self.quitar_dispositivo(r, true);
            }
        }
        self.pendientes.clear();
        self.tareas.clear();
        self.direcciones = 1;
        self.extras = 0;
        if vivo {
            self.muerto = None;
        }
    }

    /// Antes de dormir: lo que ya llegó queda atendido.
    pub fn suspender(&mut self) {
        for t in self.anfitrion.suspender() {
            crate::nota!("{}: al suspender: {}", self.nombre, t);
        }
    }

    /// Tras despertar: si el anfitrión perdió lo suyo, sus aparatos se quitan y
    /// se enumeran otra vez.
    pub fn reanudar(&mut self) -> R<Reanudacion> {
        let r = match self.anfitrion.reanudar() {
            Ok(r) => r,
            Err(f) => {
                let e = self.de("reanudar", f);
                self.muerto = Some(format!("{}", e));
                // Ya se intentó: hasta la próxima reanudación no se insiste.
                self.recuperaciones = MAX_RECUPERACIONES;
                self.recuperaciones_desde = Instante::ahora();
                self.quitar_todos();
                return Err(e);
            }
        };
        if r.retomado || self.muerto.is_some() {
            self.quitar_todos();
            self.muerto = None;
        }
        self.recuperaciones = 0;
        Ok(r)
    }
}
