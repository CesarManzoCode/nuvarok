//! Una tarjeta Wi-Fi: su chip, su región, las redes que oye, las estaciones con que
//! habla y sus claves. La conexión está en `conexion.rs`, las búsquedas en
//! `buscar.rs`, los datos en `datos.rs` y el punto de acceso en `propio.rs`.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use biblioteca as nv;
use controlador::Causa;
use controlador::cargador::Cargado;
use controlador::familias::wifi::{
    Acceso, Capacidades, CapacidadesBanda, Banda, Canal, Cifrado, Clave, ClaveDormida, Combinacion, Despertar, Enlace, Envio, ErrorTx, Estacion, EstadoEstacion, Evento,
    Formato, Interfaz, Mac, Modo, Novedades, Region, Reparto, Tasa, Trama, UsoClave, Wifi, descarga, sabe,
};
use nv::interfaz::Paquete;
use nv::{Canal as Tuberia, eprintln};
use red::InterfazOfrecida;
use wifi_80211::accion::{self, sin_proteccion};
use wifi_80211::agregacion::Sesion;
use wifi_80211::dfs::Radares;
use wifi_80211::punto::Guardadas as EnEspera;
use wifi_80211::red::Tabla;
use wifi_80211::region;
use wifi_80211::reorden::{Fragmentos, Reorden, Repetidas};
use wifi_80211::tasa::Control;
use wifi_80211::trama::{Cabecera, es_grupo, gestion, numerar};
use wifi_seguridad::autenticador::Autenticador;
use wifi_seguridad::llave::ClaveGrupo;
use wifi_seguridad::pmksa::Memoria;
use wifi_seguridad::proteccion::{Llave, LlaveGestion};

use crate::buscar::Busqueda;
use crate::conexion::{Meta, Union};
use crate::guardadas::Guardadas;
use crate::llavero::{DeGrupo, Puesta, con_hueco, vestir};
use crate::propio::Punto;
use crate::protocolo::aviso;

pub const SEGUNDO: i64 = 1_000_000_000;
pub const MS: i64 = 1_000_000;

/// Los números de las interfaces del chip.
pub const ESTACION: u8 = 0;
pub const PUNTO: u8 = 1;
pub const MONITOR: u8 = 2;
/// El contexto del canal del punto propio, tras los de los enlaces de la conexión.
pub const CONTEXTO_PUNTO: u8 = 15;

const MAX_DIARIO: usize = 128;

/// Una trama recibida, con las demás partes si el chip separó un A-MSDU.
pub struct Llegada {
    pub t: Trama,
    pub mas: Vec<Trama>,
}

/// Lo que se lleva de más de una estación del punto propio.
#[derive(Default)]
pub struct Cliente {
    pub autenticador: Option<Autenticador>,
    /// Cuándo repetir el mensaje de claves (0: no se espera nada).
    pub repetir: i64,
    pub guardadas: EnEspera,
    pub duerme: bool,
    /// Se le mandó una nula para ver si sigue ahí.
    pub preguntada: bool,
}

/// Otra estación: el punto al que se está unido o una del punto propio.
pub struct Otra {
    pub e: Estacion,
    pub estado: EstadoEstacion,
    pub clave: Option<Puesta>,
    pub secuencias: [u16; 16],
    pub sesiones: [Sesion; 8],
    pub reorden: BTreeMap<u8, Reorden<Llegada>>,
    pub repetidas: Repetidas,
    pub fragmentos: Fragmentos,
    pub partes: Vec<Trama>,
    pub control: Option<Control>,
    pub senal: i8,
    pub ruido: i8,
    pub tasa_rx: Option<Tasa>,
    pub tasa_tx: Option<Tasa>,
    pub bytes_rx: u64,
    pub bytes_tx: u64,
    pub desde: i64,
    pub ultima: i64,
    pub cliente: Cliente,
    /// Los TID y los bytes que dijo el chip que se junten (`Evento::JuntaHasta`).
    pub junta: Option<(u8, u16)>,
}

impl Otra {
    pub fn nueva(e: Estacion, ahora: i64) -> Otra {
        Otra {
            e,
            estado: EstadoEstacion::Nueva,
            clave: None,
            secuencias: [0; 16],
            sesiones: Default::default(),
            reorden: BTreeMap::new(),
            repetidas: Repetidas::default(),
            fragmentos: Fragmentos::default(),
            partes: Vec::new(),
            control: None,
            senal: 0,
            ruido: 0,
            tasa_rx: None,
            tasa_tx: None,
            bytes_rx: 0,
            bytes_tx: 0,
            desde: ahora,
            ultima: ahora,
            cliente: Cliente::default(),
            junta: None,
        }
    }

    pub fn autorizada(&self) -> bool {
        self.estado == EstadoEstacion::Autorizada
    }

    pub fn es_suya(&self, mac: &Mac) -> bool {
        self.e.mac == *mac || self.e.enlaces.iter().any(|x| x.mac == *mac)
    }
}

/// Una interfaz de `red` por la que entran y salen los datos.
#[derive(Default)]
pub struct Boca {
    /// Se quiere ofrecer: su nombre, su dirección y su MTU.
    pub quiere: Option<(String, Mac, u16)>,
    pub ofrecida: Option<InterfazOfrecida>,
    /// Enlace arriba y Mbit/s.
    pub enlace: (bool, u32),
    pub perdidas_rx: u32,
    pub perdidas_tx: u32,
}

impl Boca {
    pub fn poner_enlace(&mut self, arriba: bool, mbps: u32) {
        self.enlace = (arriba, mbps);
        if let Some(o) = &mut self.ofrecida {
            o.informar_enlace(arriba, mbps, if arriba { 2 } else { 0 });
        }
    }

    pub fn poner_mac(&mut self, mac: Mac) {
        if let Some(q) = &mut self.quiere
            && q.1 != mac
        {
            q.1 = mac;
            if let Some(o) = &mut self.ofrecida {
                o.cambiar_mac(mac);
            }
        }
    }

    pub fn entregar(&mut self, eth: &[u8]) {
        if let Some(o) = &mut self.ofrecida
            && o.entregar(eth).is_err()
        {
            self.perdidas_rx = self.perdidas_rx.wrapping_add(1);
        }
    }

    pub fn id(&self) -> u32 {
        self.ofrecida.as_ref().map_or(0, |o| o.id())
    }
}

/// Quien pidió el monitor.
pub struct Monitor {
    pub canal: Tuberia,
    /// Se quitó la conexión para dejarle la tarjeta.
    pub solo: bool,
}

pub struct Radio {
    pub chip: Cargado<Wifi>,
    pub nombre: String,
    pub caps: Capacidades,
    /// La de fábrica.
    pub mac: Mac,
    pub guardadas: Rc<RefCell<Guardadas>>,
    pub diario: Vec<String>,
    /// Tipo y valor de los avisos por mandar a los clientes.
    pub avisos: Vec<(u32, u32)>,
    pub encendida: bool,
    pub interruptor: bool,
    pub region: Region,
    /// El país que rige sin contar lo que ponga la persona.
    pub pais: [u8; 2],
    pub tabla: Tabla,
    pub otras: Vec<Otra>,
    /// Las claves de grupo, por interfaz.
    pub grupos: Vec<(u8, DeGrupo)>,
    /// Las interfaces que tiene el chip.
    pub interfaces: Vec<Interfaz>,
    secuencia: u16,
    dialogo: u8,
    pub pmksa: Memoria,
    pub meta: Meta,
    pub union: Option<Union>,
    /// Puntos con los que falló hace poco: hasta cuándo y cuántas veces.
    pub vedados: Vec<(Mac, i64, u32)>,
    pub proximo_intento: i64,
    /// El último fallo de conexión, completo.
    pub fallo: String,
    pub busqueda: Option<Busqueda>,
    /// Por cuál de las redes ocultas va el turno, si no caben todas.
    pub turno_ocultas: usize,
    pub proxima_busqueda: i64,
    pub espera_busqueda: i64,
    /// El último canal en que se avisó la señal.
    pub calidad_avisada: u32,
    /// El chip dice qué clientes del punto duermen: sus tramas ya no se miran.
    pub avisa_sueno: bool,
    pub bocas: [Boca; 2],
    pub colas: [alloc::collections::VecDeque<crate::datos::Pendiente>; 4],
    pub punto: Option<Punto>,
    pub radares: Radares,
    pub monitor: Option<Monitor>,
    pub proxima_revision: i64,
    /// Fallos de Michael de hace menos de un minuto.
    pub michael: Vec<i64>,
}

/// Lo que sabe el chip. Un firmware que lleva la conexión hace todo lo del aire.
fn leer_capacidades(chip: &Cargado<Wifi>) -> Capacidades {
    let mut c = chip.capacidades();
    if c.reparto == Reparto::Firmware {
        c.descarga |= descarga::BUSQUEDA
            | descarga::TASA
            | descarga::REORDENA
            | descarga::NEGOCIA_BA
            | descarga::AMSDU_TX
            | descarga::AHORRO
            | descarga::BALIZA
            | descarga::VIGILA_BALIZAS
            | descarga::ETHERNET_TX
            | descarga::ETHERNET_RX
            | descarga::NUMERA
            | descarga::REPETIDAS
            | descarga::DUPLICADAS;
    }
    c
}

impl Radio {
    pub fn nueva(chip: Cargado<Wifi>, nombre: String, guardadas: Rc<RefCell<Guardadas>>) -> Radio {
        let caps = leer_capacidades(&chip);
        let mac = chip.mac();
        let mut r = Radio {
            chip,
            nombre,
            mac,
            guardadas,
            diario: Vec::new(),
            avisos: Vec::new(),
            encendida: false,
            interruptor: false,
            region: Region::default(),
            pais: caps.pais.filter(|p| region::conocido(*p)).unwrap_or(region::MUNDO),
            caps,
            tabla: Tabla::nueva(),
            otras: Vec::new(),
            grupos: Vec::new(),
            interfaces: Vec::new(),
            secuencia: 0,
            dialogo: 0,
            pmksa: Memoria::nueva(),
            meta: Meta::Sola,
            union: None,
            vedados: Vec::new(),
            proximo_intento: 0,
            fallo: String::new(),
            busqueda: None,
            turno_ocultas: 0,
            proxima_busqueda: 0,
            espera_busqueda: 0,
            calidad_avisada: 0,
            avisa_sueno: false,
            bocas: Default::default(),
            colas: Default::default(),
            punto: None,
            radares: Radares::nuevos(),
            monitor: None,
            proxima_revision: 0,
            michael: Vec::new(),
        };
        for linea in r.chip.diario() {
            r.anotar(linea);
        }
        r.interruptor = r.chip.interruptor().apagada;
        let mtu = r.caps.mtu_maximo.clamp(1280, 1500);
        r.bocas[0].quiere = Some((r.nombre.clone(), mac, mtu));
        r.poner_region();
        r
    }

    pub fn anotar(&mut self, linea: String) {
        if self.diario.len() >= MAX_DIARIO {
            self.diario.remove(0);
        }
        self.diario.push(linea);
    }

    /// Un fallo del chip: al diario y a la pantalla.
    pub fn quejarse(&mut self, que: &str, f: impl core::fmt::Display) {
        let t = format!("{}: {}", que, f);
        eprintln!("wifi: {}: {}", self.nombre, t);
        self.anotar(t);
    }

    pub fn avisar(&mut self, tipo: u32, valor: u32) {
        if !self.avisos.contains(&(tipo, valor)) {
            self.avisos.push((tipo, valor));
        }
    }

    pub fn hace(&self, que: u64) -> bool {
        self.caps.descarga & que != 0
    }

    pub fn sabe(&self, que: u64) -> bool {
        self.caps.sabe & que != 0
    }

    pub fn firmware(&self) -> bool {
        self.caps.reparto == Reparto::Firmware
    }

    pub fn banda(&self, b: Banda) -> Option<&CapacidadesBanda> {
        self.caps.bandas.iter().find(|c| c.banda == b)
    }

    /// Un número de diálogo, nunca 0.
    pub fn dialogo(&mut self) -> u8 {
        self.dialogo = self.dialogo.wrapping_add(1).max(1);
        self.dialogo
    }

    // --- Encender y región ------------------------------------------------------------------------

    pub fn encender(&mut self) -> Result<(), String> {
        if self.encendida {
            return Ok(());
        }
        if self.interruptor {
            return Err(String::from("la radio está apagada con su interruptor o su tecla"));
        }
        self.chip.encender().map_err(|f| format!("encender la radio: {}", f))?;
        self.encendida = true;
        self.proxima_busqueda = 0;
        self.espera_busqueda = 0;
        self.poner_region();
        self.avisar(aviso::TARJETA, 1);
        Ok(())
    }

    /// Lo deja todo caído y apaga la radio.
    pub fn apagar(&mut self) {
        if !self.encendida {
            return;
        }
        self.quitar_punto();
        self.monitor = None;
        self.soltar_conexion(Some(wifi_80211::asociar::motivo::SE_VA), "se apagó la radio");
        self.busqueda = None;
        if let Err(f) = self.chip.apagar() {
            self.quejarse("apagar la radio", f);
        }
        self.olvidar_puesto();
        self.encendida = false;
        self.tabla = Tabla::nueva();
        self.avisar(aviso::TARJETA, 0);
        self.avisar(aviso::REDES, 0);
    }

    /// El chip perdió todo lo que se le puso (o ya no lo tiene).
    pub fn olvidar_puesto(&mut self) {
        self.interfaces.clear();
        self.grupos.clear();
        self.otras.clear();
        for c in &mut self.colas {
            c.clear();
        }
    }

    /// Calcula la región con el país puesto, el del chip o el que dicen las redes.
    pub fn poner_region(&mut self) {
        let puesto = <[u8; 2]>::try_from(self.guardadas.borrow().pais.as_bytes()).ok().filter(|p| region::conocido(*p));
        let pais = match puesto {
            Some(p) => p,
            None if self.pais != region::MUNDO => self.pais,
            None => self.tabla.pais().filter(|p| region::conocido(*p)).unwrap_or(region::MUNDO),
        };
        let chip: Vec<_> = self.caps.bandas.iter().flat_map(|b| b.canales.iter().copied()).collect();
        let nueva = region::cruzar(&region::region(pais), &chip, self.caps.region_propia);
        if nueva == self.region {
            return;
        }
        self.region = nueva;
        self.anotar(format!("región {}: {} canales", String::from_utf8_lossy(&pais), self.region.canales.len()));
        if self.encendida
            && let Err(f) = self.chip.fijar_region(&self.region)
            && f.causa != Causa::NoSoportado
        {
            self.quejarse("fijar la región", f);
        }
    }

    /// Si el chip admite estas interfaces a la vez. Contesta en cuántos canales.
    pub fn combinacion(&self, estaciones: u8, puntos: u8) -> Option<u8> {
        let cabe = |c: &&Combinacion| c.estaciones >= estaciones && c.puntos >= puntos && c.total >= estaciones + puntos;
        self.caps.combinaciones.iter().filter(cabe).map(|c| c.canales.max(1)).max()
    }

    pub fn poner_interfaz(&mut self, i: Interfaz) -> Result<(), String> {
        if let Some(v) = self.interfaces.iter().find(|v| v.id == i.id) {
            if *v == i {
                return Ok(());
            }
            self.quitar_interfaz(i.id);
        }
        self.chip.poner_interfaz(&i).map_err(|f| format!("poner la interfaz {}: {}", i.id, f))?;
        self.interfaces.push(i);
        Ok(())
    }

    pub fn quitar_interfaz(&mut self, id: u8) {
        if let Some(n) = self.interfaces.iter().position(|v| v.id == id) {
            self.interfaces.remove(n);
            if let Err(f) = self.chip.quitar_interfaz(id) {
                self.quejarse("quitar una interfaz", f);
            }
        }
    }

    pub fn mac_de(&self, interfaz: u8) -> Mac {
        self.interfaces.iter().find(|i| i.id == interfaz).map_or(self.mac, |i| i.mac)
    }

    /// La interfaz de estación, que hace falta también para buscar.
    pub fn asegurar_estacion(&mut self) -> Result<(), String> {
        if self.interfaces.iter().any(|i| i.id == ESTACION) {
            return Ok(());
        }
        let mac = self.mac;
        self.poner_interfaz(Interfaz { id: ESTACION, modo: Modo::Estacion, mac, multienlace: false })
    }

    pub fn configurar_enlace(&mut self, interfaz: u8, e: &Enlace, cambios: u32) -> Result<(), String> {
        self.chip.configurar_enlace(interfaz, e, cambios).map_err(|f| format!("configurar el enlace: {}", f))
    }

    // --- Estaciones ---------------------------------------------------------------------------------

    pub fn indice_de(&self, id: u16) -> Option<usize> {
        self.otras.iter().position(|o| o.e.id == id)
    }

    pub fn libre(&self) -> u16 {
        (0..=u16::MAX).find(|n| self.indice_de(*n).is_none()).unwrap_or(u16::MAX)
    }

    pub fn estado_de(&mut self, k: usize, estado: EstadoEstacion) -> Result<(), String> {
        let o = &mut self.otras[k];
        self.chip.estacion(&o.e, estado).map_err(|f| format!("poner la estación como {:?}: {}", estado, f))?;
        o.estado = estado;
        Ok(())
    }

    /// La quita con sus claves y con lo que tuviera en cola.
    pub fn quitar_estacion(&mut self, id: u16) {
        let Some(k) = self.indice_de(id) else { return };
        let o = &self.otras[k];
        let (interfaz, en_chip) = (o.e.interfaz, o.clave.as_ref().is_some_and(|p| p.uso.is_some()));
        if en_chip && let Err(f) = self.chip.quitar_clave(interfaz, Some(id), 0, 0) {
            self.quejarse("quitar una clave", f);
        }
        if let Err(f) = self.chip.quitar_estacion(id)
            && f.causa != Causa::NoSoportado
        {
            self.quejarse("quitar una estación", f);
        }
        self.otras.remove(k);
        for c in &mut self.colas {
            c.retain(|p| p.estacion != id);
        }
    }

    // --- Claves ---------------------------------------------------------------------------------------

    fn dar_al_chip(&mut self, c: &Clave) -> Result<Option<UsoClave>, String> {
        if !self.firmware() && !self.caps.cifrados.contains(&c.cifrado) {
            return Ok(None);
        }
        match self.chip.poner_clave(c) {
            Ok(u) => Ok(Some(u)),
            Err(f) if f.causa == Causa::NoSoportado && !self.firmware() => Ok(None),
            Err(f) => Err(format!("poner una clave de {:?}: {}", c.cifrado, f)),
        }
    }

    pub fn poner_pareja(&mut self, k: usize, cifrado: Cifrado, clave: &[u8]) -> Result<(), String> {
        let (interfaz, id) = (self.otras[k].e.interfaz, self.otras[k].e.id);
        let c = Clave { interfaz, estacion: Some(id), enlace: 0, cifrado, indice: 0, clave: clave.to_vec(), rsc: 0, para_enviar: true };
        let uso = self.dar_al_chip(&c)?;
        if uso.is_none() && self.otras[k].e.multienlace {
            return Err(String::from("con varios enlaces solo puede cifrar el chip, y no admite esta clave"));
        }
        let llave = Llave::nueva(cifrado, 0, clave, 0, interfaz == PUNTO).map_err(|e| format!("una clave de pareja no vale: {:?}", e))?;
        let o = &mut self.otras[k];
        o.clave = Some(Puesta { llave, uso });
        // Nada de la clave anterior se junta con lo que llegue.
        o.fragmentos.vaciar();
        Ok(())
    }

    /// Las de grupo de un enlace de una interfaz.
    pub fn grupo(&mut self, interfaz: u8, enlace: u8) -> &mut DeGrupo {
        let n = match self.grupos.iter().position(|g| g.0 == interfaz && g.1.enlace == enlace) {
            Some(n) => n,
            None => {
                self.grupos.push((interfaz, DeGrupo { enlace, ..DeGrupo::default() }));
                self.grupos.len() - 1
            }
        };
        &mut self.grupos[n].1
    }

    pub fn poner_grupo(&mut self, interfaz: u8, cifrado: Cifrado, g: &ClaveGrupo) -> Result<(), String> {
        let c = Clave {
            interfaz,
            estacion: None,
            enlace: g.enlace,
            cifrado,
            indice: g.indice,
            clave: g.clave.clone(),
            rsc: g.rsc,
            para_enviar: g.transmite,
        };
        let uso = self.dar_al_chip(&c)?;
        let mal = |e| format!("una clave de grupo no vale: {:?}", e);
        if cifrado.es_de_integridad() {
            let l = LlaveGestion::nueva(cifrado, g.indice, &g.clave, g.rsc).map_err(mal)?;
            if let Some(lugar) = g.indice.checked_sub(4).and_then(|n| self.grupo(interfaz, g.enlace).integridad.get_mut(usize::from(n))) {
                *lugar = Some(l);
            }
            return Ok(());
        }
        let llave = Llave::nueva(cifrado, g.indice, &g.clave, g.rsc, interfaz == PUNTO).map_err(mal)?;
        let d = self.grupo(interfaz, g.enlace);
        let n = usize::from(g.indice & 3);
        d.datos[n] = Some(Puesta { llave, uso });
        if g.transmite {
            d.manda = n;
        }
        Ok(())
    }

    pub fn quitar_grupos(&mut self, interfaz: u8) {
        let quitar: Vec<(u8, u8)> = self
            .grupos
            .iter()
            .filter(|g| g.0 == interfaz)
            .flat_map(|g| {
                let enlace = g.1.enlace;
                g.1.datos.iter().flatten().filter(|p| p.uso.is_some()).map(move |p| (enlace, p.llave.indice()))
            })
            .collect();
        for (enlace, indice) in quitar {
            if let Err(f) = self.chip.quitar_clave(interfaz, None, enlace, indice) {
                self.quejarse("quitar una clave de grupo", f);
            }
        }
        self.grupos.retain(|g| g.0 != interfaz);
    }

    // --- Mandar ---------------------------------------------------------------------------------------

    pub fn numero(&mut self) -> u16 {
        self.secuencia = (self.secuencia + 1) & 0xfff;
        self.secuencia
    }

    pub fn no_salio(&mut self, que: &str, e: ErrorTx) {
        if e != ErrorTx::ColaLlena {
            self.anotar(format!("no salió {}: {}", que, e.texto()));
        }
    }

    /// Manda una de gestión, protegida si le toca. `k`: la estación a la que va.
    pub fn mandar_gestion(&mut self, interfaz: u8, mut t: Vec<u8>, k: Option<usize>, fuera: Option<u16>) -> bool {
        let Some(c) = Cabecera::leer(&t) else { return false };
        let robusta = match c.subtipo {
            gestion::DESAUTENTICACION | gestion::DISOCIACION => true,
            gestion::ACCION => t.get(c.largo).is_some_and(|b| !sin_proteccion(*b)),
            _ => false,
        };
        if !self.hace(descarga::NUMERA) {
            let n = self.numero();
            numerar(&mut t, n, 0);
        }
        let hueco = usize::from(self.caps.hueco);
        let protege = k.filter(|k| robusta && self.otras[*k].e.gestion_protegida && self.otras[*k].clave.is_some());
        let (datos, por_chip) = if let Some(k) = protege {
            match vestir(self.otras[k].clave.as_mut(), t, hueco, true) {
                Ok(v) => v,
                Err(e) => {
                    self.anotar(format!("no se pudo proteger una trama de gestión: {:?}", e));
                    return false;
                }
            }
        } else {
            if robusta && es_grupo(&c.a1) {
                for n in [4u8, 5] {
                    if let Some(l) = self.grupo(interfaz, 0).de_integridad(n)
                        && l.firmar(&mut t).is_ok()
                    {
                        break;
                    }
                }
            }
            (con_hueco(&[&t], hueco), false)
        };
        let mut e = Envio::nuevo(&datos, Formato::Dot11, interfaz);
        e.acceso = Acceso::Voz;
        e.clave = por_chip.then_some((0, true));
        e.fuera_de_canal = fuera;
        if let Some(k) = k {
            let o = &self.otras[k];
            e.estacion = Some(o.e.id);
            e.enlace = if o.e.multienlace { None } else { o.e.enlaces.first().map(|x| x.enlace) };
        }
        match self.chip.transmitir(&e) {
            Ok(()) => true,
            Err(e) => {
                self.no_salio("una trama de gestión", e);
                false
            }
        }
    }

    /// Una de acción para una estación; `cuerpo` empieza en la categoría.
    pub fn mandar_accion(&mut self, k: usize, cuerpo: &[u8]) -> bool {
        let e = &self.otras[k].e;
        let (interfaz, suya) = (e.interfaz, e.mac);
        let propia = self.mac_de(interfaz);
        let bssid = if interfaz == PUNTO { propia } else { suya };
        self.mandar_gestion(interfaz, accion::trama(&suya, &propia, &bssid, cuerpo), Some(k), None)
    }

    // --- Lo que cuenta el chip ------------------------------------------------------------------------

    pub fn atender(&mut self, numero: u32, paquete: &Paquete, ahora: i64) {
        let n = self.chip.atender(numero, paquete);
        self.novedades(n, ahora);
    }

    pub fn novedades(&mut self, n: Novedades, ahora: i64) {
        for t in n.tramas {
            self.recibir(t, ahora);
        }
        for e in &n.enviadas {
            let Some(k) = e.estacion.and_then(|id| self.indice_de(id)) else { continue };
            let o = &mut self.otras[k];
            if let Some(c) = &mut o.control {
                c.informar(e.tasa, e.intentos, e.tramas.max(1), if e.tramas == 0 { u16::from(e.acusada) } else { e.acusadas });
            }
            o.tasa_tx = e.tasa.or(o.tasa_tx);
            if e.acusada || e.acusadas > 0 {
                o.ultima = ahora;
                o.cliente.preguntada = false;
            }
            if e.marca == crate::datos::MARCA_DUERMO && !e.acusada && let Some(u) = &mut self.union {
                u.siesta.no_llego(ahora);
            }
        }
        for e in n.eventos {
            self.evento(e, ahora);
        }
        if n.hay_lugar != 0 {
            self.vaciar_colas(ahora);
        }
    }

    fn evento(&mut self, e: Evento, ahora: i64) {
        match e {
            Evento::FinBusqueda { cancelada, .. } => self.fin_busqueda(cancelada, ahora),
            Evento::Protegido { .. } => self.canal_listo(ahora),
            Evento::FinProteccion { .. } => {}
            Evento::SinBalizas { .. } => self.sin_balizas(ahora),
            Evento::EstacionPerdida { estacion } => match self.indice_de(estacion).map(|k| self.otras[k].e.interfaz) {
                Some(PUNTO) => self.echar(estacion, wifi_80211::asociar::motivo::INACTIVA, "dejó de contestar"),
                Some(_) => self.sin_balizas(ahora),
                None => {}
            },
            Evento::FalloMichael { grupo, mac, .. } => self.fallo_michael(&mac, grupo, ahora),
            Evento::PideAgregar { estacion, tid, empezar } => {
                if let Some(k) = self.indice_de(estacion) {
                    if empezar { self.pedir_bloque(k, tid, ahora) } else { self.terminar_bloque(k, tid) }
                }
            }
            Evento::Agrega { estacion, tid, ventana } => {
                if let Some(k) = self.indice_de(estacion)
                    && let Some(s) = self.otras[k].sesiones.get_mut(usize::from(tid))
                {
                    s.abierta(ventana);
                }
            }
            Evento::JuntaHasta { estacion, tids, largo } => {
                if let Some(k) = self.indice_de(estacion) {
                    self.otras[k].junta = Some((tids, largo));
                }
            }
            Evento::Durmio { estacion, dormida } => {
                self.avisa_sueno = true;
                if let Some(k) = self.indice_de(estacion) {
                    self.se_durmio(k, dormida, ahora);
                }
            }
            Evento::PideGuardadas { estacion, uapsd, .. } => {
                if let Some(k) = self.indice_de(estacion) {
                    self.dar_guardadas(k, uapsd, ahora);
                }
            }
            Evento::CuentaCumplida { interfaz: PUNTO, .. } => self.canal_cambiado(ahora),
            Evento::CuentaCumplida { .. } => {}
            Evento::Radar { mhz } => self.hay_radar(mhz, ahora),
            Evento::CanalLibre { .. } => self.sin_radar(ahora),
            Evento::Interruptor(i) => self.poner_interruptor(i.apagada),
            Evento::Region { pais } => {
                if region::conocido(pais) {
                    self.pais = pais;
                }
                self.caps = leer_capacidades(&self.chip);
                self.poner_region();
            }
            Evento::Rearrancado { motivo } => self.rearrancado(&motivo),
            Evento::Conectada { estado, bssid, mhz, pedidos, respuesta, autorizada, itinerancia, .. } => {
                self.firmware_conecto(estado, bssid, mhz, &pedidos, &respuesta, autorizada, itinerancia, ahora);
            }
            Evento::Desconectada { motivo, del_punto, .. } => self.firmware_solto(motivo, del_punto, ahora),
            Evento::PideAutenticar { bssid, ssid, akm, .. } => self.firmware_pide_sae(bssid, &ssid, akm, ahora),
            Evento::EstacionEntra { mac, elementos, .. } => self.firmware_entra(mac, &elementos, ahora),
            Evento::EstacionSale { mac, motivo, .. } => {
                if let Some(o) = self.otras.iter().find(|o| o.e.interfaz == PUNTO && o.e.mac == mac) {
                    let id = o.e.id;
                    self.anotar(format!("salió la estación {}: {}", red::cliente::texto_mac(&mac), wifi_80211::asociar::texto_motivo(motivo)));
                    self.quitar_estacion(id);
                    self.avisar(aviso::PUNTO, 0);
                }
            }
        }
    }

    pub fn poner_interruptor(&mut self, apagada: bool) {
        if self.interruptor == apagada {
            return;
        }
        self.interruptor = apagada;
        if apagada {
            self.apagar();
        } else if !self.guardadas.borrow().apagadas.contains(&self.mac)
            && let Err(e) = self.encender()
        {
            self.quejarse("encender tras el interruptor", e);
        }
        self.avisar(aviso::TARJETA, u32::from(!apagada));
    }

    /// El firmware se cayó y volvió: se perdió lo puesto y se empieza de nuevo.
    fn rearrancado(&mut self, motivo: &str) {
        self.quejarse("el firmware del chip se cayó y volvió a arrancar", motivo);
        let punto = self.punto.take().map(|p| p.pedido.clone());
        self.olvidar_puesto();
        self.busqueda = None;
        self.proximo_intento = 0;
        self.poner_region_otra_vez();
        if self.union.take().is_some() {
            self.bocas[0].poner_enlace(false, 0);
            self.avisar(aviso::ESTADO, 0);
        }
        if let Some(p) = punto
            && let Err(e) = self.poner_punto(p, nv::tiempo::monotonico())
        {
            self.quejarse("volver a poner el punto de acceso", e);
        }
    }

    fn poner_region_otra_vez(&mut self) {
        self.region = Region::default();
        self.poner_region();
    }

    // --- Tiempo -----------------------------------------------------------------------------------------

    /// Hasta cuándo se puede dormir.
    pub fn plazo(&self) -> i64 {
        let mut p = self.proxima_revision;
        let mut antes = |t: i64| {
            if t != 0 {
                p = p.min(t);
            }
        };
        if let Some(u) = &self.union {
            antes(u.plazo);
            antes(u.proxima_siesta);
        }
        if let Some(b) = &self.busqueda {
            antes(b.hasta);
        }
        for o in &self.otras {
            antes(o.cliente.repetir);
            for r in o.reorden.values() {
                antes(r.plazo().unwrap_or(0));
            }
        }
        if self.encendida && self.union.is_none() && self.meta != Meta::Nada {
            antes(self.proximo_intento);
        }
        p
    }

    /// Se llama en cada vuelta del servicio.
    pub fn revisar(&mut self, ahora: i64) {
        for k in 0..self.otras.len() {
            let tids: Vec<u8> = self.otras[k].reorden.iter().filter(|r| r.1.plazo().is_some_and(|p| p <= ahora)).map(|r| *r.0).collect();
            for tid in tids {
                let id = self.otras[k].e.id;
                let listas = self.otras[k].reorden.get_mut(&tid).map(|r| r.vencer(ahora)).unwrap_or_default();
                for l in listas {
                    self.en_orden(id, l, ahora);
                }
                if self.indice_de(id) != Some(k) {
                    // La trama hizo que se quitara.
                    return;
                }
            }
        }
        self.revisar_busqueda(ahora);
        self.revisar_conexion(ahora);
        self.revisar_punto(ahora);
        self.revisar_monitor(ahora);
        if ahora < self.proxima_revision {
            return;
        }
        self.proxima_revision = ahora + SEGUNDO;
        if self.encendida {
            let n = self.chip.revisar();
            self.novedades(n, ahora);
            self.revisar_estaciones(ahora);
        } else {
            let i = self.chip.interruptor();
            self.poner_interruptor(i.apagada);
        }
        self.poner_region();
    }

    /// Cada segundo: tasas, sesiones de agregación y medidas.
    fn revisar_estaciones(&mut self, ahora: i64) {
        for k in 0..self.otras.len() {
            let id = self.otras[k].e.id;
            let m = self.chip.medidas(id);
            let mut vencidas = Vec::new();
            let o = &mut self.otras[k];
            if let Some(m) = m {
                if m.senal != 0 {
                    o.senal = m.senal;
                }
                o.tasa_tx = m.tasa_tx.or(o.tasa_tx);
                o.tasa_rx = m.tasa_rx.or(o.tasa_rx);
            }
            if let Some(c) = &mut o.control {
                c.revisar(ahora);
            }
            for (tid, s) in o.sesiones.iter_mut().enumerate() {
                if s.vencer(ahora) {
                    vencidas.push(tid as u8);
                }
            }
            for tid in vencidas {
                let _ = self.chip.agregacion(id, tid, controlador::familias::wifi::AccionBa::DejarDeEnviar);
            }
        }
    }

    // --- Dormir ------------------------------------------------------------------------------------------

    /// Al dormir el equipo, esta tarjeta sigue unida para despertarlo.
    pub fn despertara(&self) -> bool {
        self.guardadas.borrow().despertar != 0 && self.encendida && self.sabe(sabe::DESPERTAR) && self.union.as_ref().is_some_and(|u| u.conectada())
    }

    /// Le dice al chip con qué despertar al equipo y le da las claves de la conexión.
    fn preparar_despertar(&mut self, direccion: Option<[u8; 4]>) -> Result<(), String> {
        let mut que = Despertar { magico: true, direccion, ..Despertar::default() };
        let Some(u) = &self.union else { return Err(String::from("no hay conexión")) };
        que.akm = u.seg.akm.map_or(0, |a| a.selector());
        if self.hace(descarga::GRUPO_DORMIDO) {
            que.grupo = u.sup.as_ref().and_then(|s| s.para_dormir());
        }
        let dormida = |enlace: u8, p: &Puesta| {
            let (enviado, vistos) = p.llave.cuentas();
            ClaveDormida { enlace, cifrado: p.llave.cifrado(), indice: p.llave.indice(), enviado, vistos }
        };
        que.pareja = self.indice_de(u.estacion).and_then(|k| self.otras[k].clave.as_ref()).map(|p| dormida(0, p));
        for (_, g) in self.grupos.iter().filter(|g| g.0 == ESTACION) {
            // La que está en uso, al final.
            let orden = (1..=g.datos.len()).map(|n| (g.manda + n) % g.datos.len());
            que.grupos.extend(orden.filter_map(|n| g.datos[n].as_ref()).map(|p| dormida(g.enlace, p)));
            que.gestion = que.gestion.or(g.integridad[..2].iter().flatten().next().map(|l| l.cifrado()));
            que.balizas = que.balizas.or(g.integridad[2..].iter().flatten().next().map(|l| l.cifrado()));
        }
        self.chip.despertar_con(&que).map_err(|f| format!("{}", f))
    }

    /// El sistema va a dormir. Se suelta la conexión, salvo que tenga que despertar
    /// al equipo: al volver se conecta sola.
    pub fn suspender(&mut self, direccion: Option<[u8; 4]>) {
        if let Some(b) = self.busqueda.take() {
            drop(b);
            let _ = self.chip.cancelar_busqueda(ESTACION);
        }
        let sigue = self.despertara()
            && match self.preparar_despertar(direccion) {
                Ok(()) => true,
                Err(e) => {
                    self.quejarse("dejar la tarjeta esperando para despertar al equipo", e);
                    false
                }
            };
        if self.encendida && !sigue {
            self.soltar_conexion(Some(wifi_80211::asociar::motivo::SE_VA), "el equipo se durmió");
            self.chip.vaciar(ESTACION, false);
        }
        let notas = self.chip.suspender();
        self.anotar(format!("antes de dormir: {}", notas.join("; ")));
    }

    /// `false`: el chip no volvió y hay que tomarlo de nuevo.
    pub fn reanudar(&mut self, ahora: i64) -> Result<bool, String> {
        let r = self.chip.reanudar().map_err(|f| format!("{}", f))?;
        self.anotar(format!("reanudada: {}{}", if r.retomado { "volvió a tomar el chip; " } else { "" }, r.notas.join("; ")));
        if r.retomado {
            let punto = self.punto.take().map(|p| p.pedido.clone());
            self.olvidar_puesto();
            // La que se conservó para despertar al equipo ya no está en el chip.
            self.soltar_conexion(None, "el equipo durmió");
            self.region = Region::default();
            if self.encendida {
                self.encendida = false;
                self.chip.encender().map_err(|f| format!("volver a encender la radio: {}", f))?;
                self.encendida = true;
            }
            self.poner_region();
            if let Some(p) = punto
                && let Err(e) = self.poner_punto(p, ahora)
            {
                self.quejarse("volver a poner el punto de acceso", e);
            }
        }
        // Lo de antes puede estar lejos: se busca de una vez.
        self.vedados.clear();
        self.proximo_intento = 0;
        self.proxima_busqueda = 0;
        self.espera_busqueda = 0;
        self.atender(0, &Paquete::default(), ahora);
        let i = self.chip.interruptor();
        self.poner_interruptor(i.apagada);
        Ok(r.retomado)
    }

    // --- Monitor -------------------------------------------------------------------------------------------

    /// Abre el monitor. Con `canal` vacío oye el de la conexión sin quitarla.
    pub fn poner_monitor(&mut self, canal: Option<Canal>) -> Result<Tuberia, String> {
        if !self.sabe(sabe::MONITOR) {
            return Err(String::from("esta tarjeta no sabe ser monitor"));
        }
        if !self.encendida {
            return Err(String::from("la radio está apagada"));
        }
        if self.monitor.is_some() || self.punto.is_some() {
            return Err(String::from("ya hay un monitor o un punto de acceso en esta tarjeta"));
        }
        if canal.is_none() && !self.union.as_ref().is_some_and(|u| u.conectada()) {
            return Err(String::from("sin conexión hay que decir en qué canal oír"));
        }
        let (mio, suyo) = Tuberia::crear().map_err(|e| format!("crear el canal del monitor: {}", e.nombre()))?;
        if canal.is_some() {
            self.busqueda = None;
            self.soltar_conexion(Some(wifi_80211::asociar::motivo::SE_VA), "se abrió el monitor");
            self.quitar_interfaz(ESTACION);
        }
        let mac = self.mac;
        self.poner_interfaz(Interfaz { id: MONITOR, modo: Modo::Monitor, mac, multienlace: false })?;
        let puesto = canal.is_none_or(|c| {
            let r = self.chip.poner_contexto(0, &c).and_then(|()| self.chip.ligar_contexto(MONITOR, 0, Some(0)));
            r.map_err(|f| self.quejarse("poner el canal del monitor", f)).is_ok()
        });
        if !puesto {
            self.quitar_interfaz(MONITOR);
            return Err(String::from("el chip no aceptó el canal del monitor; el detalle está en el diario de la tarjeta"));
        }
        let filtro = controlador::familias::wifi::Filtro {
            todos_los_grupos: true,
            otras_balizas: true,
            sondas: true,
            control: true,
            ajenas: true,
            fcs_mal: false,
        };
        if let Err(f) = self.chip.filtrar(&filtro) {
            self.quejarse("abrir el filtro del monitor", f);
        }
        self.monitor = Some(Monitor { canal: mio, solo: canal.is_some() });
        self.anotar(String::from("monitor abierto"));
        Ok(suyo)
    }

    pub fn quitar_monitor(&mut self) {
        let Some(m) = self.monitor.take() else { return };
        let _ = self.chip.filtrar(&Default::default());
        self.quitar_interfaz(MONITOR);
        if m.solo {
            let _ = self.chip.quitar_contexto(0);
        }
        self.proximo_intento = 0;
        self.anotar(String::from("monitor cerrado"));
    }

    pub fn oir_en_monitor(&mut self, t: &Trama) {
        let Some(m) = &self.monitor else { return };
        if t.formato == Formato::Dot11 {
            match m.canal.escribir(&wifi_80211::monitor::con_radiotap(t)) {
                // Quien no lee a tiempo pierde tramas, no la conexión.
                Ok(()) | Err(nv::Error::DebeEsperar) => {}
                Err(_) => self.quitar_monitor(),
            }
        }
    }

    /// Lo que quien oye quiere mandar al aire.
    fn revisar_monitor(&mut self, _ahora: i64) {
        for _ in 0..64 {
            let Some(m) = &self.monitor else { return };
            match m.canal.leer() {
                Ok(d) => self.inyectar(&d.datos),
                Err(nv::Error::DebeEsperar) => return,
                Err(_) => return self.quitar_monitor(),
            }
        }
    }

    fn inyectar(&mut self, d: &[u8]) {
        if !self.sabe(sabe::INYECTAR) {
            return;
        }
        let Some(i) = wifi_80211::monitor::leer_radiotap(d) else { return };
        let datos = con_hueco(&[i.trama], usize::from(self.caps.hueco));
        let tasas: Vec<_> = i.tasa.into_iter().collect();
        let mut e = Envio::nuevo(&datos, Formato::Dot11, MONITOR);
        e.tasas = &tasas;
        e.sin_acuse = i.sin_acuse;
        if let Err(e) = self.chip.transmitir(&e) {
            self.no_salio("una trama inyectada", e);
        }
    }

    // --- Decir ----------------------------------------------------------------------------------------------

    pub fn describir(&self, ahora: i64) -> String {
        use core::fmt::Write;
        let mut t = format!("tarjeta {}: {}\n", self.nombre, self.chip.chip());
        let _ = writeln!(
            t,
            "MAC {}, radio {}, región {} ({} canales), {} redes a la vista",
            red::cliente::texto_mac(&self.mac),
            if self.interruptor { "apagada por su interruptor" } else if self.encendida { "encendida" } else { "apagada" },
            String::from_utf8_lossy(&self.region.pais),
            self.region.canales.len(),
            self.tabla.redes.len()
        );
        let _ = writeln!(t, "reparto {:?}, descarga {:#x}, sabe {:#x}, cifrados {:?}", self.caps.reparto, self.caps.descarga, self.caps.sabe, self.caps.cifrados);
        if let Some(u) = &self.union {
            let _ = writeln!(t, "{}", u.describir(ahora));
        }
        if !self.fallo.is_empty() {
            let _ = writeln!(t, "último fallo: {}", self.fallo);
        }
        for o in &self.otras {
            let _ = writeln!(
                t,
                "estación {} {} ({:?}): {} dBm, manda a {}, recibe a {}, bloques de envío {}, de recepción {}, cifra {}",
                o.e.id,
                red::cliente::texto_mac(&o.e.mac),
                o.estado,
                o.senal,
                o.control.as_ref().and_then(|c| c.actual()).or(o.tasa_tx).map_or(String::from("?"), |x| x.texto()),
                o.tasa_rx.map_or(String::from("?"), |x| x.texto()),
                o.sesiones.iter().filter(|s| s.activa()).count(),
                o.reorden.len(),
                match &o.clave {
                    None => "nadie",
                    Some(Puesta { uso: Some(_), .. }) => "el chip",
                    Some(_) => "el servicio",
                }
            );
        }
        for (b, que) in self.bocas.iter().zip(["conexión", "punto propio"]) {
            if b.quiere.is_some() {
                let _ = writeln!(t, "interfaz de red de la {}: id {}, tramas perdidas {} al recibir y {} al enviar", que, b.id(), b.perdidas_rx, b.perdidas_tx);
            }
        }
        for o in self.chip_ocupacion() {
            let _ = writeln!(t, "{}", o);
        }
        t.push_str(&self.chip.describir());
        t.push_str("\ndiario:\n");
        for l in &self.diario {
            for linea in l.lines() {
                let _ = writeln!(t, "  {}", linea);
            }
        }
        t
    }

    fn chip_ocupacion(&self) -> Vec<String> {
        let c = self.chip.contadores();
        let mut v = alloc::vec![format!(
            "chip: recibidas {} ({} bytes, {} con error, {} perdidas), enviadas {} ({} bytes, {} con error), interrupciones {}",
            c.rx_tramas, c.rx_bytes, c.rx_errores, c.rx_perdidas, c.tx_tramas, c.tx_bytes, c.tx_errores, c.interrupciones
        )];
        v.extend(c.otros.iter().map(|(n, x)| format!("chip: {} {}", n, x)));
        v
    }
}
