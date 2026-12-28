//! El estado del servicio de sonido y su arranque; los puntos de cada tarjeta
//! (salidas y entradas) con los números que ve un cliente; cuál salida es la
//! predeterminada y lo que se le avisa a quien está suscrito.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use administrador::publicado::codigo_bus;
use administrador::{Cliente as ClienteAparatos, EntradaAparato, Obtenido, bytes_de};
use biblioteca as nv;
use controlador::catalogo;
use controlador::fallo::{Causa, Fallo as FalloControlador};
use controlador::familias::sonido::{Presencia, Punto, Sentido, Sonido, TipoPunto, VOLUMEN_INICIAL};
use controlador::AparatoModulo;
use controlador::gestor::{Ajustes, Entrega, Gestor, VecinoPropio};
use controlador::remoto::acpi::{FuenteGpio, SinGpio};
use controlador::remoto::gpio::PorAdministrador;
use nv::energia::Oyente;
use nv::interfaz::Paquete;
use nv::{Canal, Error, Puerto, eprintln};
use sonido::{EventoSalida, conexion, poner_texto, tipo_entrada, tipo_salida};

use crate::captura::{LectorSrv, MotorCaptura};
use crate::fallo::Fallo;
use crate::mezcla::{FlujoSrv, Mezcla};
use crate::midi::{AbiertoMidi, PuertoSrv};
use crate::puerta_grafica::PuertaGrafica;
use crate::tarjetas::{BASE_GESTOR, Carga, Conocido, Listos, MODULOS, Quien, REINTENTOS, Suelto, TarjetaSrv};

/// Clase y subclase PCI de un controlador de audio (multimedia, HD Audio).
pub const CLASE_MULTIMEDIA: u8 = 0x04;
pub const SUBCLASE_HDA: u8 = 0x03;
/// Lo que recibe el módulo de cada aparato: lo de su bus, y de uno que publica
/// el servicio de Bluetooth, el canal tal cual (no hay cliente de ese bus).
fn entregar(_: u32, e: &EntradaAparato, que: Obtenido) -> Result<Entrega, FalloControlador> {
    Ok(match que {
        Obtenido::Remoto(canal) if e.bus == codigo_bus::BLUETOOTH => {
            Entrega::Modulo(AparatoModulo::Otro { bus: String::from("bluetooth"), conexion: Box::new(canal) })
        }
        que => Entrega::Igual(que),
    })
}

/// `true` si el aparato es un controlador HD Audio que el administrador conoce.
/// La usa el `anfitrion` para saber qué grupos de aislamiento toca el servicio.
pub fn usa(e: &EntradaAparato) -> bool {
    e.clase == CLASE_MULTIMEDIA && e.subclase == SUBCLASE_HDA && !e.desconocido()
}

/// Las conexiones con clientes usan claves desde aquí.
pub const PRIMERA_CLAVE_CONEXION: u64 = 16;
/// Lugar en el canal de un suscriptor con avisos pendientes: solo despierta.
pub const CLAVE_SALIDA: u64 = 1 << 30;
/// Terminó de cargarse el módulo de un códec del bus de una tarjeta.
pub const CLAVE_LISTO: u64 = 1 << 31;
/// Los avisos de cada uno de esos códecs: base + su número × `POR_APARATO`.
/// Las del gestor van aparte, desde `tarjetas::BASE_GESTOR`.
pub const CLAVE_COMPONENTES: u64 = 1 << 40;
/// La clave del evento de energía en el puerto (la 0 no la usa nada más).
pub const CLAVE_ENERGIA: u64 = 0;
/// El nombre con que el servicio se registra como oyente de energía.
const NOMBRE_ENERGIA: &str = "sonido";

/// Una salida: un punto de salida de una tarjeta o de uno de sus códecs.
pub struct SalidaSrv {
    pub id: u32,
    pub tarjeta: usize,
    /// El códec de la tarjeta; `None`: un punto propio de ella.
    pub codec: Option<usize>,
    /// Lo último que dijo su componente.
    pub punto: Punto,
    /// Con el nombre de la tarjeta delante.
    pub nombre: String,
    pub volumen: u32,
    pub silencio: bool,
    /// Volumen efectivo en décimas de decibelio, si lo hay.
    pub decimas_db: Option<i32>,
    /// Su componente ya no la tiene. El número no se vuelve a usar.
    pub retirada: bool,
}

pub struct EntradaSrv {
    pub id: u32,
    pub tarjeta: usize,
    pub codec: Option<usize>,
    pub punto: Punto,
    pub nombre: String,
    pub volumen: u32,
    pub retirada: bool,
}

pub struct Conexion {
    pub clave: u64,
    pub canal: Canal,
    /// Para un programa cualquiera: toca, y no graba ni mueve lo de los demás.
    pub solo_tocar: bool,
    /// Puede abrir la puerta de la gráfica: la primera y las que ella marque.
    pub mando: bool,
}

/// Un `REVISAR` que espera a que terminen las cargas en curso.
pub struct Revision {
    /// La conexión y la petición a las que se contesta.
    pub clave: u64,
    pub id: u32,
    /// A más tardar.
    pub hasta: nv::tiempo::Instante,
}

pub struct Servicio {
    pub puerto: Puerto,
    /// Toma los aparatos y arranca sus módulos.
    pub gestor: Gestor<Sonido>,
    pub catalogo: Option<Arc<catalogo::Cliente>>,
    pub tarjetas: Vec<TarjetaSrv>,
    pub salidas: Vec<SalidaSrv>,
    pub entradas: Vec<EntradaSrv>,
    /// Los flujos de salida de los clientes.
    pub flujos: Vec<FlujoSrv>,
    /// Un flujo de tarjeta por salida que está mezclando.
    pub mezclas: Vec<Mezcla>,
    /// Los flujos de captura de los clientes.
    pub lectores: Vec<LectorSrv>,
    /// Un flujo de tarjeta por entrada que está capturando.
    pub capturas: Vec<MotorCaptura>,
    pub puertos_midi: Vec<PuertoSrv>,
    pub abiertos_midi: Vec<AbiertoMidi>,
    /// La salida a la que van los flujos de `PREDETERMINADA`.
    pub predeterminada: Option<usize>,
    pub conexiones: Vec<Conexion>,
    pub suscriptores: Vec<nv::canal::Buzon>,
    pub siguiente_flujo: u32,
    pub siguiente_clave: u64,
    /// El número del próximo componente (no se reutilizan).
    pub siguiente_componente: u32,
    /// Los aparatos que el gestor dio por nuevos.
    pub conocidos: Vec<Conocido>,
    /// Los códecs que ninguna tarjeta tiene todavía.
    pub sueltos: Vec<Suelto>,
    /// Los módulos de códecs que se están cargando.
    pub cargas: Vec<Carga>,
    pub listos: Listos,
    /// Avisos de componentes que todavía se están cargando.
    pub diferidos: Vec<(Quien, u32, Paquete)>,
    pub revisiones: Vec<Revision>,
    /// Todo lo que no salió bien, completo.
    pub fallos: Vec<String>,
    /// Controladores que el administrador listó y qué pasó con cada uno.
    pub candidatos: Vec<String>,
    /// Los eventos de energía de este proceso (`biblioteca::energia`); `None`
    /// si el proceso no recibió el recurso de energía.
    pub energia: Option<Oyente>,
    /// El canal con `video` para el audio de sus gráficas, si alguna lo necesita.
    pub puerta_grafica: Option<PuertaGrafica>,
    /// Entre `SUSPENDIENDO` y `REANUDADO`: el servicio no toca el hardware.
    pub en_reposo: bool,
    /// Lo que pasó con la energía (SUSPENDIENDO y REANUDADO), del más viejo al más nuevo.
    pub registro_energia: Vec<String>,
}

fn tipo_de_salida(t: TipoPunto) -> u8 {
    match t {
        TipoPunto::Linea => tipo_salida::LINEA,
        TipoPunto::Altavoz => tipo_salida::ALTAVOZ,
        TipoPunto::Auriculares => tipo_salida::AUDIFONOS,
        TipoPunto::Spdif => tipo_salida::SPDIF,
        TipoPunto::Hdmi => tipo_salida::HDMI,
        TipoPunto::DisplayPort => tipo_salida::DISPLAYPORT,
        _ => tipo_salida::OTRA,
    }
}

fn tipo_de_entrada(t: TipoPunto) -> u8 {
    match t {
        TipoPunto::Microfono => tipo_entrada::MICROFONO,
        TipoPunto::EntradaLinea => tipo_entrada::LINEA,
        TipoPunto::Digital => tipo_entrada::DIGITAL,
        _ => tipo_entrada::OTRA,
    }
}

pub fn conexion_de(p: Presencia) -> u8 {
    match p {
        Presencia::Desconectado => conexion::DESCONECTADA,
        Presencia::Conectado => conexion::CONECTADA,
        Presencia::Fijo => conexion::FIJA,
        Presencia::NoDetectable => conexion::NO_DETECTABLE,
    }
}

impl SalidaSrv {
    pub fn tipo(&self) -> u8 {
        tipo_de_salida(self.punto.tipo)
    }

    /// Canales, frecuencias y profundidades de todos sus modos juntos.
    pub fn capacidades(&self) -> (u32, u32, u32) {
        self.punto.modos.iter().fold((0, 0, 0), |(c, f, p), m| (c.max(m.canales), f | m.frecuencias, p | m.profundidades))
    }
}

impl EntradaSrv {
    pub fn tipo(&self) -> u8 {
        tipo_de_entrada(self.punto.tipo)
    }
}

impl Servicio {
    /// Arranca: atiende a su primer cliente desde ya y empieza a cargar lo que
    /// haya; cada tarjeta aparece cuando su módulo termina de cargar.
    /// `vecino_propio` dice qué aparatos de la lista maneja este proceso.
    pub fn iniciar(
        admin: ClienteAparatos,
        catalogo: Option<Arc<catalogo::Cliente>>,
        canal: Canal,
        vecino_propio: Option<VecinoPropio>,
    ) -> Result<Servicio, (&'static str, Error)> {
        let puerto = Puerto::crear().map_err(|e| ("PuertoCrear", e))?;
        // Las líneas GPIO que use un códec son de quien maneja los pines.
        let gpio: Arc<dyn FuenteGpio> = match admin.conectar() {
            Ok(a) => Arc::new(PorAdministrador::nuevo(a)),
            Err(_) => Arc::new(SinGpio),
        };
        let ajustes = Ajustes {
            servicio: "sonido",
            que: "sonido",
            base: BASE_GESTOR,
            politica: REINTENTOS,
            gpio,
            vecino_propio,
            entregar: Some(Arc::new(entregar)),
        };
        let gestor = Gestor::nuevo(ajustes, &puerto, Some(admin), catalogo.clone(), &MODULOS)
            .map_err(|e| ("ManijaDuplicar del puerto", e))?;
        let mut s = Servicio {
            puerto,
            gestor,
            catalogo,
            tarjetas: Vec::new(),
            salidas: Vec::new(),
            entradas: Vec::new(),
            flujos: Vec::new(),
            mezclas: Vec::new(),
            lectores: Vec::new(),
            capturas: Vec::new(),
            puertos_midi: Vec::new(),
            abiertos_midi: Vec::new(),
            predeterminada: None,
            conexiones: Vec::new(),
            suscriptores: Vec::new(),
            siguiente_flujo: 1,
            siguiente_clave: PRIMERA_CLAVE_CONEXION,
            siguiente_componente: 0,
            conocidos: Vec::new(),
            sueltos: Vec::new(),
            cargas: Vec::new(),
            listos: Listos::default(),
            diferidos: Vec::new(),
            revisiones: Vec::new(),
            fallos: Vec::new(),
            candidatos: Vec::new(),
            energia: None,
            puerta_grafica: None,
            en_reposo: false,
            registro_energia: Vec::new(),
        };
        s.energia = s.oyente_de_energia();
        s.agregar_conexion(canal, false, true).map_err(|e| ("PuertoObservar", e))?;
        s.descubrir();
        Ok(s)
    }

    /// Se suscribe a los eventos de energía y los observa en el puerto. Sin
    /// recurso de energía (el proceso no lo recibió) o sin poder observarlo, el
    /// servicio corre igual y lo dice: no sabrá cuándo reanudar.
    fn oyente_de_energia(&mut self) -> Option<Oyente> {
        use nv::interfaz::{modo_espera, senales};
        match nv::energia::oyente(NOMBRE_ENERGIA) {
            Ok(o) => match self.puerto.observar(o.evento(), CLAVE_ENERGIA, senales::SENALADO, modo_espera::NIVEL) {
                Ok(()) => Some(o),
                Err(e) => {
                    self.anotar_fallo(format!("no se pudo observar los eventos de energía: {} ({:?}); no sabrá cuándo reanudar", e.nombre(), e));
                    None
                }
            },
            Err(Error::NoEncontrado) => {
                self.anotar_fallo(String::from("el proceso no tiene el recurso de energía: no recibe SUSPENDIENDO ni REANUDADO y no volverá a tomar los controladores tras dormir o hibernar"));
                None
            }
            Err(e) => {
                self.anotar_fallo(format!("no se pudo crear su oyente de energía: {} ({:?}); no sabrá cuándo reanudar", e.nombre(), e));
                None
            }
        }
    }

    pub fn agregar_conexion(&mut self, canal: Canal, solo_tocar: bool, mando: bool) -> Result<(), Error> {
        use nv::interfaz::{modo_espera, senales};
        let clave = self.siguiente_clave;
        self.puerto.observar(&canal, clave, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL)?;
        self.siguiente_clave += 1;
        self.conexiones.push(Conexion { clave, canal, solo_tocar, mando });
        Ok(())
    }

    pub fn anotar_fallo(&mut self, texto: String) {
        eprintln!("sonido: {}", texto);
        self.fallos.push(texto);
        if self.fallos.len() > 256 {
            // Los del arranque son los que explican lo demás.
            self.fallos.remove(128);
        }
    }

    // --- Puntos -------------------------------------------------------------------------------

    pub fn punto_de_salida(&self, tarjeta: usize, codec: Option<usize>, punto: u32) -> Option<usize> {
        self.salidas.iter().position(|s| !s.retirada && s.tarjeta == tarjeta && s.codec == codec && s.punto.id == punto)
    }

    fn punto_de_entrada(&self, tarjeta: usize, codec: Option<usize>, punto: u32) -> Option<usize> {
        self.entradas.iter().position(|e| !e.retirada && e.tarjeta == tarjeta && e.codec == codec && e.punto.id == punto)
    }

    /// Vuelve a leer los puntos de la tarjeta `ci` y de sus códecs: agrega los
    /// nuevos, pone al día los que siguen y retira los que ya no están.
    /// Devuelve los eventos de salida (salida, conexión anterior) y cuántos
    /// cambios vio.
    pub fn actualizar_puntos(&mut self, ci: usize) -> (Vec<(usize, u8)>, u32) {
        let mut vistos: Vec<(Option<usize>, Punto)> = Vec::new();
        let Some(t) = self.tarjetas.get(ci) else { return (Vec::new(), 0) };
        let nombre = t.nombre.clone();
        if let Some(m) = t.mando() {
            vistos.extend(m.puntos().into_iter().map(|p| (None, p)));
        }
        for (k, c) in t.codecs.iter().enumerate() {
            if let Some(c) = c
                && !c.amplificador
            {
                vistos.extend(c.ver().map(|m| m.puntos()).unwrap_or_default().into_iter().map(|p| (Some(k), p)));
            }
        }

        let mut eventos = Vec::new();
        let mut cambios = 0;
        let mut salidas_vivas = Vec::new();
        let mut entradas_vivas = Vec::new();
        for (codec, p) in vistos {
            let nombre_punto = format!("{}: {}", nombre, p.nombre);
            if p.sentido == Sentido::Salida {
                match self.punto_de_salida(ci, codec, p.id) {
                    Some(i) => {
                        let s = &mut self.salidas[i];
                        let anterior = conexion_de(s.punto.presencia);
                        if s.punto.presencia != p.presencia || s.punto.utilizable != p.utilizable {
                            eventos.push((i, anterior));
                            cambios += 1;
                        }
                        s.decimas_db = p.decimas_db.or(s.decimas_db);
                        s.nombre = nombre_punto;
                        s.punto = p;
                        salidas_vivas.push(i);
                    }
                    None => {
                        let i = self.salidas.len();
                        self.salidas.push(SalidaSrv {
                            id: i as u32,
                            tarjeta: ci,
                            codec,
                            volumen: p.volumen_inicial.unwrap_or(VOLUMEN_INICIAL),
                            silencio: false,
                            decimas_db: p.decimas_db,
                            nombre: nombre_punto,
                            punto: p,
                            retirada: false,
                        });
                        eventos.push((i, conexion::DESCONECTADA));
                        cambios += 1;
                        salidas_vivas.push(i);
                    }
                }
            } else {
                match self.punto_de_entrada(ci, codec, p.id) {
                    Some(i) => {
                        let e = &mut self.entradas[i];
                        cambios += u32::from(e.punto.presencia != p.presencia);
                        e.nombre = nombre_punto;
                        e.punto = p;
                        entradas_vivas.push(i);
                    }
                    None => {
                        let i = self.entradas.len();
                        self.entradas.push(EntradaSrv {
                            id: i as u32,
                            tarjeta: ci,
                            codec,
                            volumen: p.volumen_inicial.unwrap_or(100),
                            nombre: nombre_punto,
                            punto: p,
                            retirada: false,
                        });
                        entradas_vivas.push(i);
                    }
                }
            }
        }
        for i in 0..self.salidas.len() {
            if self.salidas[i].tarjeta == ci && !self.salidas[i].retirada && !salidas_vivas.contains(&i) {
                eventos.push((i, conexion_de(self.salidas[i].punto.presencia)));
                cambios += 1;
                self.retirar_salida(i);
            }
        }
        for i in 0..self.entradas.len() {
            if self.entradas[i].tarjeta == ci && !self.entradas[i].retirada && !entradas_vivas.contains(&i) {
                cambios += 1;
                self.retirar_entrada(i);
            }
        }
        (eventos, cambios)
    }

    fn retirar_salida(&mut self, i: usize) {
        if let Some(mi) = self.mezcla_de(i) {
            let f = Fallo::nuevo(Error::NoEncontrado, format!("la salida «{}» ya no está", self.salidas[i].nombre));
            self.averiar_mezcla(mi, f);
        }
        let s = &mut self.salidas[i];
        s.retirada = true;
        s.punto.presencia = Presencia::Desconectado;
        s.punto.utilizable = false;
    }

    fn retirar_entrada(&mut self, i: usize) {
        if let Some(c) = self.captura_de(i) {
            let f = Fallo::nuevo(Error::NoEncontrado, format!("la entrada «{}» ya no está", self.entradas[i].nombre));
            self.averiar_captura(c, f);
        }
        let e = &mut self.entradas[i];
        e.retirada = true;
        e.punto.presencia = Presencia::Desconectado;
        e.punto.utilizable = false;
    }

    /// Lee los puntos de una tarjeta y avisa lo que haya cambiado.
    pub fn refrescar(&mut self, ci: usize) -> u32 {
        let (eventos, cambios) = self.actualizar_puntos(ci);
        self.avisar_cambios(eventos);
        cambios
    }

    /// Actualiza la predeterminada, mueve los flujos que la siguen y avisa a
    /// los suscriptores.
    pub fn avisar_cambios(&mut self, mut eventos: Vec<(usize, u8)>) {
        let nueva = self.elegir_predeterminada();
        if nueva != self.predeterminada {
            self.predeterminada = nueva;
            self.seguir_predeterminada();
            if let Some(si) = nueva
                && !eventos.iter().any(|e| e.0 == si)
            {
                eventos.push((si, conexion_de(self.salidas[si].punto.presencia)));
            }
        }
        for (si, anterior) in eventos {
            let aviso = self.evento(&self.salidas[si], anterior);
            self.suscriptores.retain_mut(|c| c.enviar(bytes_de(&aviso)).is_ok());
        }
    }

    /// La salida preferida: audífonos conectados, altavoz fijo, salida de
    /// línea conectada, HDMI/DP, S/PDIF, otra conectada y, si no hay nada
    /// conectado, la primera que se pueda usar.
    fn elegir_predeterminada(&self) -> Option<usize> {
        self.salidas
            .iter()
            .enumerate()
            .filter(|(_, s)| !s.retirada && s.punto.utilizable)
            .min_by_key(|(_, s)| {
                if !matches!(s.punto.presencia, Presencia::Conectado | Presencia::Fijo) {
                    return 6;
                }
                match s.punto.tipo {
                    TipoPunto::Auriculares => 0,
                    TipoPunto::Altavoz => 1,
                    TipoPunto::Linea => 2,
                    TipoPunto::Hdmi | TipoPunto::DisplayPort => 3,
                    TipoPunto::Spdif => 4,
                    _ => 5,
                }
            })
            .map(|(i, _)| i)
    }

    /// `REVISAR`: cada componente vuelve a preguntar qué hay. Devuelve cuántos
    /// cambios se vieron.
    pub fn revisar(&mut self) -> Result<u32, Fallo> {
        // Lo que esperaba para reintentarse, ahora.
        self.gestor.apurar();
        let tocados = self.gestor.vencer();
        self.aplicar(tocados);
        let mut cambios = 0;
        for ci in 0..self.tarjetas.len() {
            let mut hijos = false;
            let mut errores = Vec::new();
            if let Some(m) = self.tarjetas[ci].mando_mut() {
                match m.revisar() {
                    Ok(n) => hijos = n.contains(&controlador::familias::sonido::Novedad::Hijos),
                    Err(f) => errores.push(f),
                }
            }
            if hijos {
                self.tomar_hijos(ci);
            }
            for c in self.tarjetas[ci].codecs.iter_mut().flatten() {
                if let Some(Err(f)) = c.mando().map(|m| m.revisar()) {
                    errores.push(f);
                }
            }
            self.recoger_fallos(ci);
            cambios += self.refrescar(ci);
            if let Some(f) = errores.into_iter().next() {
                return Err(f.into());
            }
        }
        Ok(cambios)
    }

    // --- Operaciones sobre un punto -----------------------------------------------------------

    fn sin_componente() -> FalloControlador {
        FalloControlador::nuevo(Causa::Ausente, "el controlador de ese punto ya no está")
    }

    /// Enciende la ruta del punto, en su códec o en su tarjeta.
    pub fn preparar_punto(
        &mut self,
        ci: usize,
        codec: Option<usize>,
        punto: u32,
        volumen: u32,
        silencio: bool,
    ) -> Result<Option<i32>, FalloControlador> {
        let t = self.tarjetas.get_mut(ci).ok_or_else(Self::sin_componente)?;
        match codec {
            Some(k) => t.codec(k).ok_or_else(Self::sin_componente)?.preparar(punto, volumen, silencio),
            None => t.mando_mut().ok_or_else(Self::sin_componente)?.preparar(punto, volumen, silencio),
        }
    }

    pub fn volumen_punto(
        &mut self,
        ci: usize,
        codec: Option<usize>,
        punto: u32,
        volumen: u32,
        silencio: bool,
    ) -> Result<Option<i32>, FalloControlador> {
        let t = self.tarjetas.get_mut(ci).ok_or_else(Self::sin_componente)?;
        match codec {
            Some(k) => t.codec(k).ok_or_else(Self::sin_componente)?.fijar_volumen(punto, volumen, silencio),
            None => t.mando_mut().ok_or_else(Self::sin_componente)?.fijar_volumen(punto, volumen, silencio),
        }
    }

    /// Volumen y silencio de la salida `si`, también en los amplificadores que
    /// la sigan.
    pub fn aplicar_volumen_salida(&mut self, si: usize) -> Result<Option<i32>, FalloControlador> {
        let s = &self.salidas[si];
        let (ci, codec, punto, volumen, silencio, altavoz) =
            (s.tarjeta, s.codec, s.punto.id, s.volumen, s.silencio, s.punto.tipo == TipoPunto::Altavoz);
        let db = self.volumen_punto(ci, codec, punto, volumen, silencio)?;
        self.salidas[si].decimas_db = db;
        if altavoz && let Some(t) = self.tarjetas.get_mut(ci) {
            for a in t.amplificadores() {
                a.fijar_volumen(0, volumen, silencio)?;
            }
        }
        Ok(db)
    }

    // --- Lo que ve un cliente -----------------------------------------------------------------

    pub fn salida_info(&self, s: &SalidaSrv) -> sonido::Salida {
        let (canales, frecuencias, profundidades) = s.capacidades();
        let mut info = sonido::Salida {
            id: s.id,
            controlador: s.tarjeta as u8,
            codec: s.punto.codec,
            nid: s.punto.nodo,
            tipo: s.tipo(),
            conexion: conexion_de(s.punto.presencia),
            utilizable: u8::from(s.punto.utilizable),
            canales_max: canales.min(255) as u8,
            frecuencias,
            profundidades,
            volumen: s.volumen as u8,
            silencio: u8::from(s.silencio),
            en_uso: u8::from(self.flujos.iter().any(|f| f.salida == s.id as usize)),
            predeterminada: u8::from(self.predeterminada == Some(s.id as usize)),
            ..sonido::Salida::default()
        };
        poner_texto(&mut info.nombre, &s.nombre);
        poner_texto(&mut info.aviso, &s.punto.aviso);
        info
    }

    pub fn entrada_info(&self, e: &EntradaSrv) -> sonido::Entrada {
        let mut info = sonido::Entrada {
            id: e.id,
            controlador: e.tarjeta as u8,
            codec: e.punto.codec,
            nid: e.punto.nodo,
            tipo: e.tipo(),
            conexion: conexion_de(e.punto.presencia),
            utilizable: u8::from(e.punto.utilizable),
            volumen: e.volumen as u8,
            en_uso: u8::from(self.lectores.iter().any(|l| l.entrada == e.id as usize)),
            ..sonido::Entrada::default()
        };
        if let Some(m) = e.punto.modos.first() {
            info.canales_max = m.canales.min(255) as u8;
            info.frecuencias = m.frecuencias;
            info.profundidades = m.profundidades;
        }
        poner_texto(&mut info.nombre, &e.nombre);
        info
    }

    pub fn evento(&self, s: &SalidaSrv, anterior: u8) -> EventoSalida {
        let mut e = EventoSalida {
            salida: s.id,
            conexion_anterior: anterior,
            conexion: conexion_de(s.punto.presencia),
            predeterminada: u16::from(self.predeterminada == Some(s.id as usize)),
            ..EventoSalida::default()
        };
        poner_texto(&mut e.nombre, &s.nombre);
        e
    }

    /// Cierra todo lo de una conexión que se fue.
    pub fn cerrar_flujos_de(&mut self, clave: u64) {
        self.flujos.retain(|f| f.dueno != clave);
        self.lectores.retain(|l| l.dueno != clave);
        self.cerrar_midi_de(clave);
        if !self.en_reposo
            && let Err(e) = self.soltar_mezclas_vacias().and(self.soltar_capturas_vacias())
        {
            self.anotar_fallo(format!("al cerrar los flujos de un cliente que se fue: {}", e));
        }
    }
}
