//! La familia `wifi` para los chips cuyo firmware se maneja por WMI (ath10k,
//! ath11k y ath12k): lleva interfaces, canales, estaciones y claves, y le pide
//! al módulo (`Radio`) cada operación en el idioma de su firmware.

use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use biblioteca::tiempo::monotonico;
use controlador::{Causa, Fallo};
use controlador::familias::Comun;
use controlador::familias::wifi::{
    AccionBa, Acceso, Ahorro, Baliza, Banda, Buscar, CabeceraClave, Canal, Capacidades, Cifrado, Clave, Contadores, ControladorWifi, Despertar, Edca, Enlace,
    Envio, ErrorTx, EstadoEstacion, Estacion, Evento, Formato, Interfaz, Mac, Modo, Novedades, Ocupacion, Reanudacion, Region, Trama, UsoClave,
    cambio, descarga, recibida,
};

/// Lo que un radio cuenta, ya sin el formato de su firmware.
pub enum Suceso {
    Trama(Trama),
    /// Terminó una trama que pidió aviso.
    Enviada { marca: u32, acusada: bool },
    /// Volvió a haber lugar en las colas.
    HayLugar,
    FinBusqueda { cancelada: bool },
    /// El firmware da por ida a una estación.
    Expulsada { mac: Mac },
    SinBalizas { vdev: u8 },
    Ocupacion(Ocupacion),
    Radar { mhz: u16 },
    /// El firmware cayó y ya se volvió a arrancar: se perdió lo configurado.
    Caido { motivo: String },
    Region { pais: [u8; 2] },
}

/// Lo necesario para describirle al firmware con quién se habla.
pub struct Asociacion<'a> {
    pub vdev: u8,
    pub modo: Modo,
    pub mac: Mac,
    pub aid: u16,
    pub intervalo_escucha: u16,
    pub canal: Canal,
    pub estacion: &'a Estacion,
    pub autorizada: bool,
}

/// Una clave como la instala el firmware. `clave` vacía la borra.
pub struct Instalacion<'a> {
    pub vdev: u8,
    pub par: Mac,
    pub indice: u8,
    pub de_grupo: bool,
    pub para_enviar: bool,
    pub cifrado: Cifrado,
    pub clave: &'a [u8],
    pub rsc: u64,
}

/// Lo que cada módulo sabe hacer con su firmware. Las operaciones que esperan una
/// respuesta lo hacen con plazo y guardan lo que llegue mientras tanto para
/// `sucesos`.
pub trait Radio: Send {
    fn describir(&self) -> String;
    fn chip(&self) -> String;
    fn diario(&self) -> Vec<String>;
    fn ausente(&self) -> bool;
    fn mac(&self) -> Mac;
    fn capacidades(&self) -> Capacidades;
    fn contadores(&self) -> Contadores;

    fn encender(&mut self) -> Result<(), Fallo>;
    fn apagar(&mut self) -> Result<(), Fallo>;
    /// Atiende un aviso (interrupción o llegada).
    fn atender(&mut self, numero: u32, paquete: &Paquete, a: &mut Vec<Suceso>);
    /// Una vez por segundo: lo que quedó pendiente y la salud del firmware.
    fn revisar(&mut self, a: &mut Vec<Suceso>);

    fn region(&mut self, region: &Region) -> Result<(), Fallo>;
    fn crear_vdev(&mut self, vdev: u8, modo: Modo, mac: Mac) -> Result<(), Fallo>;
    fn borrar_vdev(&mut self, vdev: u8) -> Result<(), Fallo>;
    /// El vdev de estación de uno de varios enlaces: `mac` es la propia en él,
    /// `mld` la común, y `principal` el enlace por el que se asocia.
    fn crear_vdev_de_enlace(&mut self, _vdev: u8, _mac: Mac, _mld: Mac, _enlace: u8, _principal: bool) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("varios enlaces"))
    }
    /// Que el firmware no tenga todos estos vdevs de un aparato de varios
    /// enlaces activos a la vez, si no puede.
    fn limitar_enlaces(&mut self, _vdevs: &[u8]) -> Result<(), Fallo> {
        Ok(())
    }
    /// Arranca (o reinicia, con `reinicio`) el vdev en un canal.
    fn arrancar_vdev(&mut self, vdev: u8, canal: &Canal, reinicio: bool, enlace: &Enlace) -> Result<(), Fallo>;
    fn parar_vdev(&mut self, vdev: u8) -> Result<(), Fallo>;
    fn subir_vdev(&mut self, vdev: u8, aid: u16, bssid: Mac) -> Result<(), Fallo>;
    fn bajar_vdev(&mut self, vdev: u8) -> Result<(), Fallo>;
    fn edca(&mut self, vdev: u8, edca: &[Edca; 4]) -> Result<(), Fallo>;
    /// Ranura, preámbulo, protección y los demás datos de la red.
    fn ajustar_enlace(&mut self, vdev: u8, enlace: &Enlace) -> Result<(), Fallo>;
    fn crear_par(&mut self, vdev: u8, mac: Mac) -> Result<(), Fallo>;
    fn borrar_par(&mut self, vdev: u8, mac: Mac) -> Result<(), Fallo>;
    fn asociar_par(&mut self, a: &Asociacion<'_>) -> Result<(), Fallo>;
    /// Acuse por bloques de un par y un TID; contesta la secuencia inicial en
    /// `PrepararEnvio`. Los que no lo necesitan (el firmware lo lleva solo) lo
    /// dejan sin hacer.
    fn agregacion(&mut self, _vdev: u8, _mac: Mac, _tid: u8, _que: AccionBa) -> Result<u16, Fallo> {
        Err(Fallo::no_soportado("agregar tramas"))
    }
    fn autorizar_par(&mut self, vdev: u8, mac: Mac, si: bool) -> Result<(), Fallo>;
    fn instalar_clave(&mut self, k: &Instalacion<'_>) -> Result<(), Fallo>;
    fn vaciar(&mut self, vdev: u8, mac: Mac) -> Result<(), Fallo>;

    fn buscar(&mut self, vdev: u8, que: &Buscar) -> Result<(), Fallo>;
    fn cancelar_busqueda(&mut self, vdev: u8) -> Result<(), Fallo>;
    fn ahorro(&mut self, vdev: u8, como: &Ahorro) -> Result<(), Fallo>;
    fn potencia(&mut self, vdev: u8, dbm: i8) -> Result<(), Fallo>;
    fn antenas(&mut self, tx: u8, rx: u8) -> Result<(), Fallo>;
    fn baliza(&mut self, vdev: u8, baliza: Option<&Baliza>) -> Result<(), Fallo>;
    fn tim(&mut self, vdev: u8, aid: u16, hay: bool) -> Result<(), Fallo>;

    /// Una trama de gestión 802.11 entera.
    fn enviar_gestion(&mut self, vdev: u8, mhz: u16, trama: &[u8], marca: u32) -> Result<(), ErrorTx>;
    /// Una de datos en «native wifi» (sin el campo de QoS; el TID va aparte).
    /// `cifrar` es falso si va en claro o ya cifrada.
    fn enviar_datos(&mut self, vdev: u8, trama: &[u8], tid: u8, cifrar: bool, de_grupo: bool, marca: u32) -> Result<(), ErrorTx>;

    fn suspender(&mut self) -> Vec<String>;
    fn reanudar(&mut self) -> Result<Reanudacion, Fallo>;
}

/// Vdevs que se llevan a la vez.
const MAX_VDEVS: usize = 4;

struct Vdev {
    interfaz: Interfaz,
    enlace: Enlace,
    contexto: Option<u8>,
    arrancado: bool,
    arriba: bool,
    baliza: bool,
    /// El de la interfaz, o el del enlace por el que se asocia.
    principal: bool,
}

struct Par {
    estacion: Estacion,
    vdev: u8,
    estado: EstadoEstacion,
    /// La dirección del par en el firmware: con varios enlaces, la de este.
    mac: Mac,
}

/// Una clave puesta, para poder borrarla y para numerar la gestión.
struct Puesta {
    interfaz: u8,
    estacion: Option<u16>,
    enlace: u8,
    indice: u8,
    cifrado: Cifrado,
    pn: u64,
}

pub struct Wifi<R: Radio> {
    radio: R,
    vdevs: [Option<Vdev>; MAX_VDEVS],
    contextos: Vec<(u8, Canal)>,
    pares: Vec<Par>,
    claves: Vec<Puesta>,
    pendientes: Vec<Suceso>,
    ocupaciones: Vec<Ocupacion>,
    encendido: bool,
    /// El canal que se oye antes de usarlo: hasta cuándo y su frecuencia.
    oyendo: Option<(i64, u16)>,
    /// Las interfaces de varios enlaces: sus vdevs nacen con cada enlace.
    varias: Vec<Interfaz>,
    /// El contexto de un enlace que aún no tiene vdev: (interfaz, enlace, contexto).
    esperan: Vec<(u8, u8, u8)>,
}

const TIPO_GESTION: u8 = 0;
const TIPO_DATOS: u8 = 2;
const PROTEGIDA: u8 = 0x40;

/// Mete la cabecera CCMP o GCMP (la numera quien envía) y deja el lugar del MIC:
/// para las tramas de gestión protegidas, que el firmware cifra pero no numera.
fn con_numero(trama: &[u8], pn: u64, indice: u8, mic: usize) -> Option<Vec<u8>> {
    const CABECERA: usize = 24;
    let (cabeza, cuerpo) = trama.split_at_checked(CABECERA)?;
    let b = pn.to_le_bytes();
    let mut t = Vec::with_capacity(trama.len() + 8 + mic);
    t.extend_from_slice(cabeza);
    t.extend_from_slice(&[b[0], b[1], 0, 0x20 | (indice & 3) << 6, b[2], b[3], b[4], b[5]]);
    t.extend_from_slice(cuerpo);
    t.resize(t.len() + mic, 0);
    Some(t)
}

impl<R: Radio> Wifi<R> {
    pub fn nuevo(radio: R) -> Wifi<R> {
        Wifi {
            radio,
            vdevs: [const { None }; MAX_VDEVS],
            contextos: Vec::new(),
            pares: Vec::new(),
            claves: Vec::new(),
            pendientes: Vec::new(),
            ocupaciones: Vec::new(),
            encendido: false,
            oyendo: None,
            varias: Vec::new(),
            esperan: Vec::new(),
        }
    }

    fn numero_de(&self, interfaz: u8) -> Result<u8, Fallo> {
        let de = |principal: bool| {
            self.vdevs.iter().position(|v| v.as_ref().is_some_and(|v| v.interfaz.id == interfaz && (v.principal || !principal)))
        };
        de(true)
            .or_else(|| de(false))
            .map(|i| i as u8)
            .ok_or_else(|| Fallo::nuevo(controlador::Causa::Argumento, alloc::format!("no hay interfaz {}", interfaz)))
    }

    fn de_varios(&self, interfaz: u8) -> Option<Interfaz> {
        self.varias.iter().find(|i| i.id == interfaz).copied()
    }

    /// Los vdevs de una interfaz.
    fn vdevs_de(&self, interfaz: u8) -> Vec<u8> {
        (0..MAX_VDEVS as u8)
            .filter(|&n| self.vdevs.get(usize::from(n)).and_then(Option::as_ref).is_some_and(|v| v.interfaz.id == interfaz))
            .collect()
    }

    /// El vdev de un enlace; con uno solo, el de la interfaz.
    fn numero_de_enlace(&self, interfaz: u8, enlace: u8) -> Result<u8, Fallo> {
        if self.de_varios(interfaz).is_none() {
            return self.numero_de(interfaz);
        }
        self.vdevs_de(interfaz)
            .into_iter()
            .find(|&n| self.vdevs.get(usize::from(n)).and_then(Option::as_ref).is_some_and(|v| v.enlace.id == enlace))
            .ok_or_else(|| Fallo::nuevo(controlador::Causa::Argumento, alloc::format!("no hay enlace {}", enlace)))
    }

    fn vdev_libre(&self) -> Result<u8, Fallo> {
        let libre = self.vdevs.iter().position(Option::is_none).map(|i| i as u8);
        libre.ok_or_else(|| Fallo::nuevo(controlador::Causa::Lleno, "no quedan vdevs"))
    }

    /// Quita un vdev con sus pares.
    fn quitar_vdev(&mut self, n: u8) -> Result<(), Fallo> {
        for i in (0..self.pares.len()).rev() {
            if self.pares.get(i).is_some_and(|p| p.vdev == n) {
                let p = self.pares.remove(i);
                self.radio.borrar_par(n, p.mac)?;
            }
        }
        self.parar(n)?;
        self.radio.borrar_vdev(n)?;
        if let Some(v) = self.vdevs.get_mut(usize::from(n)) {
            *v = None;
        }
        Ok(())
    }

    /// El vdev de un enlace nuevo, con lo que se sabe de él.
    fn nacer_enlace(&mut self, interfaz: Interfaz, enlace: &Enlace) -> Result<(), Fallo> {
        let n = self.vdev_libre()?;
        let principal = self.vdevs_de(interfaz.id).is_empty();
        self.radio.crear_vdev_de_enlace(n, enlace.mac, interfaz.mac, enlace.id, principal)?;
        let contexto = self.esperan.iter().find(|e| e.0 == interfaz.id && e.1 == enlace.id).map(|e| e.2);
        self.esperan.retain(|e| e.0 != interfaz.id || e.1 != enlace.id);
        if let Some(v) = self.vdevs.get_mut(usize::from(n)) {
            // Sin la asociación todavía: la marca `configurar_enlace`.
            let enlace = Enlace { asociado: false, ..enlace.clone() };
            *v = Some(Vdev { interfaz, enlace, contexto, arrancado: false, arriba: false, baliza: false, principal });
        }
        self.arrancar(n)
    }

    /// El par de cada enlace de una estación de varios, con lo de ese enlace.
    fn pares_de_enlaces(&mut self, estacion: &Estacion) -> Result<(), Fallo> {
        for e in &estacion.enlaces {
            let Ok(n) = self.numero_de_enlace(estacion.interfaz, e.enlace) else { continue };
            let suya = Estacion { enlaces: alloc::vec![e.clone()], ..estacion.clone() };
            match self.pares.iter_mut().find(|p| p.estacion.id == estacion.id && p.vdev == n) {
                Some(p) => p.estacion = suya,
                None => {
                    self.radio.crear_par(n, e.mac)?;
                    self.pares.push(Par { estacion: suya, vdev: n, estado: EstadoEstacion::Nueva, mac: e.mac });
                }
            }
        }
        Ok(())
    }

    fn vdev(&mut self, n: u8) -> Result<&mut Vdev, Fallo> {
        self.vdevs.get_mut(usize::from(n)).and_then(Option::as_mut).ok_or_else(|| Fallo::protocolo("el vdev ya no está"))
    }

    fn canal_de(&self, contexto: Option<u8>) -> Option<Canal> {
        self.contextos.iter().find(|c| Some(c.0) == contexto).map(|c| c.1)
    }

    fn arrancar(&mut self, n: u8) -> Result<(), Fallo> {
        let contexto = self.vdev(n)?.contexto;
        let Some(canal) = self.canal_de(contexto) else { return Ok(()) };
        let v = self.vdevs.get(usize::from(n)).and_then(Option::as_ref).ok_or_else(|| Fallo::protocolo("el vdev ya no está"))?;
        let (reinicio, enlace) = (v.arrancado, v.enlace.clone());
        self.radio.arrancar_vdev(n, &canal, reinicio, &enlace)?;
        let v = self.vdev(n)?;
        v.arrancado = true;
        // Un monitor queda arriba en cuanto tiene canal.
        if v.interfaz.modo == Modo::Monitor && !v.arriba {
            let mac = v.interfaz.mac;
            self.radio.subir_vdev(n, 0, mac)?;
            self.vdev(n)?.arriba = true;
        }
        Ok(())
    }

    fn parar(&mut self, n: u8) -> Result<(), Fallo> {
        self.oyendo = None;
        let v = self.vdev(n)?;
        let (arriba, arrancado) = (v.arriba, v.arrancado);
        v.arriba = false;
        v.arrancado = false;
        if arriba {
            self.radio.bajar_vdev(n)?;
        }
        if arrancado {
            self.radio.parar_vdev(n)?;
        }
        Ok(())
    }

    fn asociacion(&mut self, i: usize) -> Result<(), Fallo> {
        let Some(p) = self.pares.get(i) else { return Ok(()) };
        let Some(v) = self.vdevs.get(usize::from(p.vdev)).and_then(Option::as_ref) else { return Ok(()) };
        let canal = self.contextos.iter().find(|c| Some(c.0) == v.contexto).map(|c| c.1).unwrap_or_default();
        let aid = if v.interfaz.modo == Modo::Estacion { v.enlace.aid } else { p.estacion.aid };
        let a = Asociacion {
            vdev: p.vdev,
            modo: v.interfaz.modo,
            mac: p.mac,
            aid,
            intervalo_escucha: p.estacion.escucha,
            canal,
            estacion: &p.estacion,
            autorizada: p.estado == EstadoEstacion::Autorizada,
        };
        self.radio.asociar_par(&a)
    }

    fn olvidar_todo(&mut self) {
        self.vdevs = [const { None }; MAX_VDEVS];
        self.contextos.clear();
        self.pares.clear();
        self.claves.clear();
        self.oyendo = None;
        self.varias.clear();
        self.esperan.clear();
    }

    /// En qué vdev y con qué par va una clave: la de una estación, en cada
    /// enlace; la de grupo, en el suyo.
    fn destinos_de_clave(&mut self, interfaz: u8, estacion: Option<u16>, enlace: u8) -> Result<Vec<(u8, Mac)>, Fallo> {
        if let Some(id) = estacion {
            let suyos: Vec<(u8, Mac)> = self.pares.iter().filter(|p| p.estacion.id == id).map(|p| (p.vdev, p.mac)).collect();
            if suyos.is_empty() {
                return Err(Fallo::protocolo("la clave es de una estación que no está"));
            }
            return Ok(suyos);
        }
        let n = self.numero_de_enlace(interfaz, enlace)?;
        let v = self.vdev(n)?;
        let par = if v.interfaz.modo == Modo::Estacion { v.enlace.bssid } else { v.interfaz.mac };
        Ok(alloc::vec![(n, par)])
    }

    /// Al quitar la cabecera del cifrado, el chip se lleva el índice de la clave.
    /// Sin él, la pila no hallaría la de grupo: es la última instalada.
    fn poner_indice(&self, t: &mut Trama) {
        let de_grupo = t.datos.get(4).is_some_and(|a| a & 1 != 0);
        if t.indice_clave.is_none() && t.marcas & recibida::SIN_CABECERA != 0 && de_grupo {
            t.indice_clave = self.claves.iter().rev().find(|k| k.estacion.is_none()).map(|k| k.indice);
        }
    }

    fn entregar(&mut self) -> Novedades {
        let mut n = Novedades::default();
        for s in core::mem::take(&mut self.pendientes) {
            match s {
                Suceso::Trama(mut t) => {
                    self.poner_indice(&mut t);
                    n.tramas.push(t);
                }
                Suceso::Enviada { marca, acusada } => n.enviadas.push(controlador::familias::wifi::Enviada {
                    marca,
                    estacion: None,
                    acusada,
                    dormia: false,
                    tasa: None,
                    intentos: 1,
                    tramas: 1,
                    acusadas: u16::from(acusada),
                }),
                Suceso::HayLugar => n.hay_lugar = 0x0f,
                Suceso::FinBusqueda { cancelada } => {
                    let interfaz = self.vdevs.iter().flatten().find(|v| v.interfaz.modo == Modo::Estacion).map_or(0, |v| v.interfaz.id);
                    n.eventos.push(Evento::FinBusqueda { interfaz, cancelada });
                }
                Suceso::Expulsada { mac } => {
                    if let Some(p) = self.pares.iter().find(|p| p.mac == mac || p.estacion.mac == mac) {
                        n.eventos.push(Evento::EstacionPerdida { estacion: p.estacion.id });
                    }
                }
                Suceso::SinBalizas { vdev } => {
                    if let Some(v) = self.vdevs.get(usize::from(vdev)).and_then(Option::as_ref) {
                        n.eventos.push(Evento::SinBalizas { interfaz: v.interfaz.id, enlace: v.enlace.id });
                    }
                }
                Suceso::Ocupacion(o) => {
                    self.ocupaciones.retain(|x| x.mhz != o.mhz);
                    self.ocupaciones.push(o);
                }
                Suceso::Radar { mhz } => {
                    self.oyendo = None;
                    n.eventos.push(Evento::Radar { mhz });
                }
                Suceso::Caido { motivo } => {
                    self.olvidar_todo();
                    n.eventos.push(Evento::Rearrancado { motivo });
                }
                Suceso::Region { pais } => n.eventos.push(Evento::Region { pais }),
            }
        }
        n
    }
}

impl<R: Radio> Comun for Wifi<R> {
    fn describir(&self) -> String {
        self.radio.describir()
    }

    fn diario(&self) -> Vec<String> {
        self.radio.diario()
    }

    fn ausente(&self) -> bool {
        self.radio.ausente()
    }

    fn suspender(&mut self) -> Vec<String> {
        self.radio.suspender()
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.olvidar_todo();
        self.radio.reanudar()
    }
}

impl<R: Radio> ControladorWifi for Wifi<R> {
    fn chip(&self) -> String {
        self.radio.chip()
    }

    fn mac(&self) -> Mac {
        self.radio.mac()
    }

    fn capacidades(&self) -> Capacidades {
        self.radio.capacidades()
    }

    fn encender(&mut self) -> Result<(), Fallo> {
        if !self.encendido {
            self.radio.encender()?;
            self.encendido = true;
        }
        Ok(())
    }

    fn apagar(&mut self) -> Result<(), Fallo> {
        self.encendido = false;
        self.olvidar_todo();
        self.radio.apagar()
    }

    fn atender(&mut self, numero: u32, paquete: &Paquete) -> Novedades {
        self.radio.atender(numero, paquete, &mut self.pendientes);
        self.entregar()
    }

    fn revisar(&mut self) -> Novedades {
        if self.encendido {
            self.radio.revisar(&mut self.pendientes);
        }
        let mut n = self.entregar();
        if let Some((plazo, mhz)) = self.oyendo
            && monotonico() >= plazo
        {
            self.oyendo = None;
            n.eventos.push(Evento::CanalLibre { mhz });
        }
        n
    }

    fn transmitir(&mut self, envio: &Envio<'_>) -> Result<(), ErrorTx> {
        // Con varios enlaces y sin decir cuál, por el de la asociación: el
        // firmware reparte los datos.
        let n = match envio.enlace {
            Some(e) => self.numero_de_enlace(envio.interfaz, e),
            None => self.numero_de(envio.interfaz),
        };
        let n = n.map_err(|_| ErrorTx::Desconocida)?;
        let v = self.vdevs.get(usize::from(n)).and_then(Option::as_ref).ok_or(ErrorTx::Desconocida)?;
        let mhz = envio.fuera_de_canal.or_else(|| self.canal_de(v.contexto).map(|c| c.primario)).unwrap_or(0);
        if envio.formato != Formato::Dot11 {
            return Err(ErrorTx::NoSoportado);
        }
        let t = envio.datos;
        let (Some(&fc0), Some(&fc1), Some(&a1)) = (t.first(), t.get(1), t.get(4)) else { return Err(ErrorTx::Medida) };
        if t.len() < 10 {
            return Err(ErrorTx::Medida);
        }
        match (fc0 >> 2) & 3 {
            TIPO_GESTION => {
                if fc1 & PROTEGIDA != 0
                    && let Some((_, de_pareja)) = envio.clave
                {
                    let estacion = de_pareja.then_some(envio.estacion).flatten();
                    let k = self.claves.iter_mut().find(|k| k.interfaz == envio.interfaz && k.estacion == estacion).ok_or(ErrorTx::Desconocida)?;
                    k.pn = k.pn.saturating_add(1);
                    let lista = con_numero(t, k.pn, k.indice, k.cifrado.agregados().1).ok_or(ErrorTx::Medida)?;
                    return self.radio.enviar_gestion(n, mhz, &lista, envio.marca);
                }
                self.radio.enviar_gestion(n, mhz, t, envio.marca)
            }
            TIPO_DATOS => {
                let tid = envio.tid.map(|t| t & 0x0f);
                let cifrar = envio.clave.is_some();
                let de_grupo = a1 & 1 != 0;
                let con_qos = fc0 & 0x80 != 0;
                // 16: sin QoS y de grupo; 0 para las demás sin QoS.
                let tid_htt = tid.unwrap_or(if de_grupo { 16 } else { 0 });
                if con_qos {
                    let largo = if fc1 & 3 == 3 { 30 } else { 24 };
                    let (cabeza, resto) = t.split_at_checked(largo).ok_or(ErrorTx::Medida)?;
                    let cuerpo = resto.get(2..).ok_or(ErrorTx::Medida)?;
                    let mut nativa = Vec::with_capacity(t.len() - 2);
                    nativa.extend_from_slice(cabeza);
                    nativa.extend_from_slice(cuerpo);
                    nativa[0] &= !0x80;
                    self.radio.enviar_datos(n, &nativa, tid_htt, cifrar, de_grupo, envio.marca)
                } else {
                    self.radio.enviar_datos(n, t, tid_htt, cifrar, de_grupo, envio.marca)
                }
            }
            _ => Err(ErrorTx::NoSoportado),
        }
    }

    fn poner_interfaz(&mut self, interfaz: &Interfaz) -> Result<(), Fallo> {
        if self.de_varios(interfaz.id) == Some(*interfaz) {
            return Ok(());
        }
        if let Ok(n) = self.numero_de(interfaz.id) {
            if !interfaz.multienlace && self.vdev(n)?.interfaz == *interfaz {
                return Ok(());
            }
            self.quitar_interfaz(interfaz.id)?;
        }
        self.varias.retain(|i| i.id != interfaz.id);
        if interfaz.multienlace {
            if interfaz.modo != Modo::Estacion || self.radio.capacidades().enlaces < 2 {
                return Err(Fallo::no_soportado("varios enlaces"));
            }
            self.varias.push(*interfaz);
            return Ok(());
        }
        let libre = self.vdev_libre()?;
        self.radio.crear_vdev(libre, interfaz.modo, interfaz.mac)?;
        if let Some(v) = self.vdevs.get_mut(usize::from(libre)) {
            *v = Some(Vdev {
                interfaz: *interfaz,
                enlace: Enlace { mac: interfaz.mac, ..Enlace::default() },
                contexto: None,
                arrancado: false,
                arriba: false,
                baliza: false,
                principal: true,
            });
        }
        Ok(())
    }

    fn quitar_interfaz(&mut self, id: u8) -> Result<(), Fallo> {
        let suyos = self.vdevs_de(id);
        if suyos.is_empty() && self.de_varios(id).is_none() {
            return Err(Fallo::nuevo(controlador::Causa::Argumento, alloc::format!("no hay interfaz {}", id)));
        }
        // El de la asociación, el último.
        for n in suyos.into_iter().rev() {
            self.quitar_vdev(n)?;
        }
        self.varias.retain(|i| i.id != id);
        self.esperan.retain(|e| e.0 != id);
        self.claves.retain(|k| k.interfaz != id);
        Ok(())
    }

    fn poner_contexto(&mut self, id: u8, canal: &Canal) -> Result<(), Fallo> {
        match self.contextos.iter_mut().find(|c| c.0 == id) {
            Some(c) if c.1 == *canal => return Ok(()),
            Some(c) => c.1 = *canal,
            None => self.contextos.push((id, *canal)),
        }
        for n in 0..MAX_VDEVS as u8 {
            if self.vdev(n).is_ok_and(|v| v.contexto == Some(id) && v.arrancado) {
                self.arrancar(n)?;
            }
        }
        Ok(())
    }

    fn quitar_contexto(&mut self, id: u8) -> Result<(), Fallo> {
        self.contextos.retain(|c| c.0 != id);
        for n in 0..MAX_VDEVS as u8 {
            if self.vdev(n).is_ok_and(|v| v.contexto == Some(id)) {
                self.parar(n)?;
                self.vdev(n)?.contexto = None;
            }
        }
        Ok(())
    }

    fn ligar_contexto(&mut self, interfaz: u8, enlace: u8, contexto: Option<u8>) -> Result<(), Fallo> {
        if self.de_varios(interfaz).is_some() {
            self.esperan.retain(|e| e.0 != interfaz || e.1 != enlace);
            match (self.numero_de_enlace(interfaz, enlace), contexto) {
                (Ok(n), None) => return self.quitar_vdev(n),
                (Err(_), Some(c)) => self.esperan.push((interfaz, enlace, c)),
                (Err(_), None) => {}
                (Ok(n), Some(_)) => {
                    let v = self.vdev(n)?;
                    if v.contexto != contexto || !v.arrancado {
                        v.contexto = contexto;
                        return self.arrancar(n);
                    }
                }
            }
            return Ok(());
        }
        let n = self.numero_de(interfaz)?;
        let v = self.vdev(n)?;
        v.enlace.id = enlace;
        if v.contexto == contexto && (v.arrancado || contexto.is_none()) {
            return Ok(());
        }
        v.contexto = contexto;
        match contexto {
            Some(_) => self.arrancar(n),
            None => self.parar(n),
        }
    }

    fn buscar_radar(&mut self, interfaz: u8, canal: &Canal, ms: u32) -> Result<(), Fallo> {
        if self.radio.capacidades().descarga & descarga::RADAR == 0 {
            return Err(Fallo::no_soportado("buscar radares con este chip"));
        }
        // El firmware escucha en el canal del vdev ya arrancado, sin balizas.
        let n = self.numero_de(interfaz)?;
        if !self.vdev(n)?.arrancado {
            self.arrancar(n)?;
        }
        if !self.vdev(n)?.arrancado {
            return Err(Fallo::protocolo("no hay canal en que oír"));
        }
        self.oyendo = Some((monotonico().saturating_add(i64::from(ms) * 1_000_000), canal.primario));
        Ok(())
    }

    fn fijar_region(&mut self, region: &Region) -> Result<(), Fallo> {
        self.radio.region(region)
    }

    fn fijar_potencia(&mut self, interfaz: u8, dbm: i8) -> Result<(), Fallo> {
        let n = self.numero_de(interfaz)?;
        self.radio.potencia(n, dbm)
    }

    fn fijar_antenas(&mut self, tx: u8, rx: u8) -> Result<(), Fallo> {
        self.radio.antenas(tx, rx)
    }

    fn ocupacion(&mut self) -> Vec<Ocupacion> {
        self.ocupaciones.clone()
    }

    fn buscar(&mut self, que: &Buscar) -> Result<(), Fallo> {
        let n = self.numero_de(que.interfaz)?;
        self.radio.buscar(n, que)
    }

    fn cancelar_busqueda(&mut self, interfaz: u8) -> Result<(), Fallo> {
        let n = self.numero_de(interfaz)?;
        self.radio.cancelar_busqueda(n)
    }

    fn configurar_enlace(&mut self, interfaz: u8, enlace: &Enlace, cambios: u32) -> Result<(), Fallo> {
        if let Some(i) = self.de_varios(interfaz)
            && self.numero_de_enlace(interfaz, enlace.id).is_err()
        {
            // Al soltar la conexión el enlace puede haberse ido ya.
            if enlace.bssid == [0; 6] {
                return Ok(());
            }
            self.nacer_enlace(i, enlace)?;
        }
        let n = self.numero_de_enlace(interfaz, enlace.id)?;
        let v = self.vdev(n)?;
        let antes = v.enlace.asociado;
        v.enlace = enlace.clone();
        let (modo, arrancado, arriba) = (v.interfaz.modo, v.arrancado, v.arriba);
        if cambios & cambio::EDCA != 0 {
            self.radio.edca(n, &enlace.edca)?;
        }
        self.radio.ajustar_enlace(n, enlace)?;
        if modo != Modo::Estacion || !arrancado || cambios & cambio::ASOCIADO == 0 {
            return Ok(());
        }
        if enlace.asociado && !arriba {
            if let Some(i) = self.pares.iter().position(|p| p.vdev == n) {
                self.asociacion(i)?;
            }
            self.radio.subir_vdev(n, enlace.aid, enlace.bssid)?;
            self.vdev(n)?.arriba = true;
        } else if !enlace.asociado && antes && arriba {
            self.radio.bajar_vdev(n)?;
            self.vdev(n)?.arriba = false;
        }
        Ok(())
    }

    fn estacion(&mut self, estacion: &Estacion, estado: EstadoEstacion) -> Result<(), Fallo> {
        if estacion.multienlace {
            self.pares_de_enlaces(estacion)?;
        } else if !self.pares.iter().any(|p| p.estacion.id == estacion.id) {
            let n = self.numero_de(estacion.interfaz)?;
            self.radio.crear_par(n, estacion.mac)?;
            self.pares.push(Par { estacion: estacion.clone(), vdev: n, estado: EstadoEstacion::Nueva, mac: estacion.mac });
        }
        let ap = self.numero_de(estacion.interfaz).and_then(|n| Ok(self.vdev(n)?.interfaz.modo == Modo::PuntoAcceso))?;
        for i in 0..self.pares.len() {
            let Some(p) = self.pares.get_mut(i).filter(|p| p.estacion.id == estacion.id) else { continue };
            let antes = p.estado;
            p.estado = estado;
            if !estacion.multienlace {
                p.estacion = estacion.clone();
            }
            let (vdev, mac) = (p.vdev, p.mac);
            // Una estación se asocia al subir su vdev; un punto, en cuanto se la acepta.
            if ap && estado >= EstadoEstacion::Asociada && antes < EstadoEstacion::Asociada {
                self.asociacion(i)?;
            }
            if estado == EstadoEstacion::Autorizada && antes != estado {
                self.radio.autorizar_par(vdev, mac, true)?;
            } else if antes == EstadoEstacion::Autorizada && estado != antes {
                self.radio.autorizar_par(vdev, mac, false)?;
            }
        }
        Ok(())
    }

    fn activar_enlaces(&mut self, interfaz: u8, enlaces: u16) -> Result<(), Fallo> {
        if self.de_varios(interfaz).is_none() {
            return Err(Fallo::no_soportado("varios enlaces"));
        }
        let mut vdevs = Vec::new();
        for e in (0..16u8).filter(|e| enlaces & (1 << e) != 0) {
            vdevs.push(self.numero_de_enlace(interfaz, e)?);
        }
        // Dos en 5 o 6 GHz pueden caer en la misma MAC del chip.
        let altos = vdevs.iter().all(|&n| {
            let v = self.vdevs.get(usize::from(n)).and_then(Option::as_ref);
            v.and_then(|v| self.canal_de(v.contexto)).is_some_and(|c| c.banda != Banda::G2)
        });
        if vdevs.len() == 2 && altos {
            self.radio.limitar_enlaces(&vdevs)?;
        }
        Ok(())
    }

    fn agregacion(&mut self, estacion: u16, tid: u8, que: AccionBa) -> Result<u16, Fallo> {
        // Con varios enlaces, en el par de cada uno.
        let suyos: Vec<(u8, Mac)> = self.pares.iter().filter(|p| p.estacion.id == estacion).map(|p| (p.vdev, p.mac)).collect();
        let mut secuencia = None;
        for (vdev, mac) in suyos {
            let s = self.radio.agregacion(vdev, mac, tid, que)?;
            secuencia.get_or_insert(s);
        }
        secuencia.ok_or_else(|| Fallo::nuevo(Causa::Argumento, "no hay esa estación"))
    }

    fn quitar_estacion(&mut self, id: u16) -> Result<(), Fallo> {
        self.claves.retain(|k| k.estacion != Some(id));
        for i in (0..self.pares.len()).rev() {
            if self.pares.get(i).is_some_and(|p| p.estacion.id == id) {
                let p = self.pares.remove(i);
                self.radio.vaciar(p.vdev, p.mac)?;
                self.radio.borrar_par(p.vdev, p.mac)?;
            }
        }
        Ok(())
    }

    fn poner_clave(&mut self, clave: &Clave) -> Result<UsoClave, Fallo> {
        if clave.cifrado.es_de_integridad() {
            return Err(Fallo::no_soportado("las claves de integridad en el chip"));
        }
        let destinos = self.destinos_de_clave(clave.interfaz, clave.estacion, clave.enlace)?;
        let modo = self.numero_de(clave.interfaz).and_then(|n| Ok(self.vdev(n)?.interfaz.modo))?;
        let mut material = clave.clave.clone();
        // En TKIP el firmware quiere primero el MIC con que envía: en una estación
        // es el segundo.
        if clave.cifrado == Cifrado::Tkip && modo == Modo::Estacion && material.len() == 32 {
            let (a, b) = material.split_at_mut(24);
            if let Some(a) = a.get_mut(16..) {
                a.swap_with_slice(b);
            }
        }
        let mut r = Ok(());
        for (vdev, par) in destinos {
            r = r.and_then(|()| {
                self.radio.instalar_clave(&Instalacion {
                    vdev,
                    par,
                    indice: clave.indice,
                    de_grupo: clave.estacion.is_none(),
                    para_enviar: clave.para_enviar,
                    cifrado: clave.cifrado,
                    clave: &material,
                    rsc: clave.rsc,
                })
            });
        }
        material.fill(0);
        r?;
        let enlace = if self.de_varios(clave.interfaz).is_some() && clave.estacion.is_none() { clave.enlace } else { 0 };
        self.claves.retain(|k| !(k.interfaz == clave.interfaz && k.estacion == clave.estacion && k.indice == clave.indice && k.enlace == enlace));
        self.claves.push(Puesta { interfaz: clave.interfaz, estacion: clave.estacion, enlace, indice: clave.indice, cifrado: clave.cifrado, pn: 0 });
        Ok(UsoClave { cabecera: CabeceraClave::Chip, hueco_final: false, michael_equipo: false, gestion_equipo: false })
    }

    fn quitar_clave(&mut self, interfaz: u8, estacion: Option<u16>, enlace: u8, indice: u8) -> Result<(), Fallo> {
        let enlace = if self.de_varios(interfaz).is_some() && estacion.is_none() { enlace } else { 0 };
        let Some(i) = self.claves.iter().position(|k| k.interfaz == interfaz && k.estacion == estacion && k.indice == indice && k.enlace == enlace)
        else {
            return Ok(());
        };
        let k = self.claves.remove(i);
        // Si la estación o el enlace ya no están, el firmware la tiró con su par.
        let Ok(destinos) = self.destinos_de_clave(interfaz, estacion, enlace) else { return Ok(()) };
        for (vdev, par) in destinos {
            self.radio.instalar_clave(&Instalacion {
                vdev,
                par,
                indice,
                de_grupo: estacion.is_none(),
                para_enviar: false,
                cifrado: k.cifrado,
                clave: &[],
                rsc: 0,
            })?;
        }
        Ok(())
    }

    fn ahorro(&mut self, interfaz: u8, como: &Ahorro) -> Result<(), Fallo> {
        self.numero_de(interfaz)?;
        for n in self.vdevs_de(interfaz) {
            self.radio.ahorro(n, como)?;
        }
        Ok(())
    }

    fn vaciar(&mut self, interfaz: u8, _tirar: bool) {
        let vdevs = self.vdevs_de(interfaz);
        let suyos: Vec<(u8, Mac)> = self.pares.iter().filter(|p| vdevs.contains(&p.vdev)).map(|p| (p.vdev, p.mac)).collect();
        for (n, m) in suyos {
            // Sin respuesta del firmware: si falla, queda en su diario.
            let _ = self.radio.vaciar(n, m);
        }
    }

    fn fijar_baliza(&mut self, interfaz: u8, _enlace: u8, baliza: Option<&Baliza>) -> Result<(), Fallo> {
        let n = self.numero_de(interfaz)?;
        let v = self.vdev(n)?;
        let (arriba, arrancado, mac) = (v.arriba, v.arrancado, v.interfaz.mac);
        self.radio.baliza(n, baliza)?;
        self.vdev(n)?.baliza = baliza.is_some();
        if baliza.is_some() && arrancado && !arriba {
            self.radio.subir_vdev(n, 0, mac)?;
            self.vdev(n)?.arriba = true;
        } else if baliza.is_none() && arriba {
            self.radio.bajar_vdev(n)?;
            self.vdev(n)?.arriba = false;
        }
        Ok(())
    }

    fn fijar_tim(&mut self, interfaz: u8, aid: u16, hay: bool) -> Result<(), Fallo> {
        let n = self.numero_de(interfaz)?;
        self.radio.tim(n, aid, hay)
    }

    fn contadores(&self) -> Contadores {
        self.radio.contadores()
    }

    fn despertar_con(&mut self, _que: &Despertar) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("despertar al equipo"))
    }
}

/// El TID con que se manda lo que no trae uno.
pub fn tid_de(acceso: Acceso) -> u8 {
    match acceso {
        Acceso::Fondo => 1,
        Acceso::Normal => 0,
        Acceso::Video => 5,
        Acceso::Voz => 6,
    }
}
