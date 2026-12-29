//! La conexión de estación: a cuál red y por cuál punto, la autenticación, la
//! asociación y las claves. Lo que pasa ya conectada está en `estancia.rs`.

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use controlador::Causa;
use controlador::familias::wifi::{
    Acceso, Akm, Ancho, Banda, Canal, Cifrado, Conectar, Enlace, EstadoEstacion, Estacion, Interfaz, Mac, Modo, Seguridad, cambio, descarga, sabe,
};
use paquetes::tls::{Confianza, Identidad};
use paquetes::x509::Raices;
use wifi_80211::accion::CambioCanal;
use wifi_80211::ahorro::{Siesta, bit_uapsd};
use wifi_80211::asociar::{self, Peticion, algoritmo, estado, leer_autenticacion, leer_respuesta, motivo, texto_estado, volver_en};
use wifi_80211::capacidades::{Propias, SOLO_H2E, cruzar, exige, leer_tasas, no_tolera_40};
use wifi_80211::elementos::{capacidad, elemento, elemento_extendido, ext, id as elem};
use wifi_80211::red::Red;
use wifi_80211::tasa::Control;
use wifi_80211::trama::gestion;
use wifi_80211::{canales, mlo, region, wmm};
use wifi_seguridad::derivar::{Forma, pmk_de_msk, pmkid, psk};
use wifi_seguridad::eap::{self, Interno, Metodo, Par, Paso as PasoEap};
use wifi_seguridad::ft::{Cambio, Fte, Jerarquia};
use wifi_seguridad::llave::{EnlaceMlo, cifrado_de};
use wifi_seguridad::owe::{self, Owe};
use wifi_seguridad::pmksa::{Pmksa, VIDA_NS};
use wifi_seguridad::proteccion::Llave;
use wifi_seguridad::rsn::{self, Credencial, NoSePuede, Rsn, extendida};
use wifi_seguridad::sae::{self, Sae};
use wifi_seguridad::suplicante::{Accion, Config, Suplicante};
use wifi_seguridad::{Elementos, azar};

use crate::buscar::Motivo;
use crate::protocolo::{Clase, Perfil, aviso};
use crate::radio::{ESTACION, MS, Otra, Radio, SEGUNDO};

/// Lo que quiere la persona de esta tarjeta.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Meta {
    /// Nada: se desconectó a propósito.
    Nada,
    /// Que se conecte sola a la mejor de las guardadas.
    Sola,
    /// Esta red. `id`: el de guardada, o 0.
    Una { perfil: Perfil, id: u32 },
}

/// Un enlace de la conexión; sin 802.11be hay uno.
pub struct EnlaceUnido {
    pub id: u8,
    /// Su canal, como lo numera el chip.
    pub contexto: u8,
    pub red: Red,
    pub canal: Canal,
    pub propias: Propias,
    pub propia: Mac,
}

/// De dónde se viene al cambiar de punto dentro de la misma red.
pub struct Anterior {
    pub punto: Mac,
    pub jerarquia: Option<Jerarquia>,
    /// Con FT solo importa su largo: dice qué resumen se usa.
    pub pmk: Vec<u8>,
    pub itinerancias: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Paso {
    /// Esperando que el chip llegue al canal.
    Canal,
    Autenticando,
    Asociando,
    /// El punto pidió volver a intentarlo más tarde.
    Esperando,
    /// La lleva el firmware.
    Firmware,
    Claves,
    Conectada,
}

/// De quién es la culpa de un fallo, que decide qué se intenta después.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Culpa {
    /// De este punto: otro de la red puede servir.
    Punto,
    /// El secreto no es: no se insiste hasta que lo cambien.
    Secreto,
    /// Puede ser el secreto o que se oye mal: se insiste un poco.
    Sospecha,
}

pub struct Union {
    pub perfil: Perfil,
    pub id: u32,
    /// Con OWE de transición no es el del perfil.
    pub ssid: Vec<u8>,
    pub seg: Seguridad,
    pub enlaces: Vec<EnlaceUnido>,
    /// La dirección del MLD del punto, con varios enlaces.
    pub mld: Option<Mac>,
    pub estacion: u16,
    pub anterior: Option<Mac>,
    pub paso: Paso,
    pub plazo: i64,
    pub intentos: u8,
    /// Lo último que se mandó, por si hay que repetirlo.
    trama: Vec<u8>,
    rsne: Vec<u8>,
    rsnxe: Vec<u8>,
    pub pmk: Vec<u8>,
    pub pmk_anterior: Vec<u8>,
    pub pmkid: Option<[u8; 16]>,
    de_pmksa: bool,
    sae: Option<Sae>,
    rechazados: Vec<u16>,
    owe: Option<Owe>,
    grupo_owe: usize,
    compartida: bool,
    cambio: Option<Cambio>,
    pub jerarquia: Option<Jerarquia>,
    pub sup: Option<Suplicante>,
    par: Option<Par>,
    /// Ya se contestó algún mensaje de claves.
    contestado: bool,
    pub aid: u16,
    pub wmm: Option<wmm::Parametros>,
    pub siesta: Siesta,
    pub proxima_siesta: i64,
    /// Lo último que se oyó del punto y cuántas veces se le preguntó si sigue.
    pub oida: i64,
    pub sondas: u8,
    pub desde: i64,
    /// Una consulta de asociación (SA Query) en marcha: su número y las mandadas.
    pub consulta: Option<([u8; 2], u8)>,
    pub proxima_mudanza: i64,
    pub proxima_medida: i64,
    /// Los canales de los vecinos que dijo el punto (802.11k).
    pub vecinos: Vec<u16>,
    /// Un cambio de canal anunciado y cuándo toca.
    pub corte: Option<(CambioCanal, i64)>,
    pub itinerancias: u32,
    /// Lo que dicen las balizas de proteger a las estaciones viejas (ERP y HT).
    pub proteccion: (Option<u8>, Option<u8>),
}

impl Drop for Union {
    fn drop(&mut self) {
        cripto::borrar(&mut self.pmk);
        cripto::borrar(&mut self.pmk_anterior);
        crate::guardadas::limpiar(&mut self.perfil);
    }
}

impl Union {
    pub fn conectada(&self) -> bool {
        self.paso == Paso::Conectada
    }

    pub fn bssid(&self) -> Mac {
        self.enlaces[0].red.bssid
    }

    /// La dirección con que se derivan las claves: la del MLD si la hay.
    pub fn punto(&self) -> Mac {
        self.mld.unwrap_or(self.bssid())
    }

    fn dot1x(&self) -> bool {
        self.seg.akm.is_some_and(|a| a.es_dot1x())
    }

    pub fn describir(&self, ahora: i64) -> String {
        let e = &self.enlaces[0];
        format!(
            "conexión con «{}» por {} ({:?}{}): {}, {:?}, {} enlaces, AID {}, gestión {}, {} cambios de punto",
            String::from_utf8_lossy(&self.ssid),
            red::cliente::texto_mac(&e.red.bssid),
            self.paso,
            if self.conectada() { format!(" desde hace {} s", (ahora - self.desde) / SEGUNDO) } else { String::new() },
            e.canal.texto(),
            self.seg.akm,
            self.enlaces.len(),
            self.aid,
            if self.seg.gestion_protegida { "protegida" } else { "sin proteger" },
            self.itinerancias
        )
    }

    /// Lo que se le dice al chip de un enlace.
    pub fn enlace(&self, n: usize, region: &controlador::familias::wifi::Region) -> Enlace {
        let e = &self.enlaces[n];
        let r = &e.red;
        let erp = r.elemento(elem::ERP).and_then(|b| b.first().copied()).unwrap_or(0);
        let he = elemento_extendido(&r.elementos, ext::OPERACION_HE).unwrap_or(&[]).to_vec();
        let p = he.first_chunk::<4>().map_or(0x8000_0000, |b| u32::from_le_bytes(*b));
        let (transmisor, indice, total) = r.transmisor.unwrap_or(([0; 6], 0, 0));
        Enlace {
            id: e.id,
            mac: e.propia,
            bssid: r.bssid,
            ssid: self.ssid.clone(),
            ssid_oculto: r.oculta(),
            asociado: self.aid != 0,
            aid: self.aid,
            intervalo: r.intervalo.max(1),
            dtim: r.dtim().max(1),
            tsf_baliza: r.tsf,
            dtim_en: r.elemento(elem::TIM).and_then(|t| t.first().copied()).unwrap_or(0),
            tasas_basicas: leer_tasas(&r.elementos).1,
            // Es algo que se acuerda al asociarse: antes, todo va con el largo.
            preambulo_corto: self.aid != 0 && r.capacidad & capacidad::PREAMBULO_CORTO != 0 && erp & 4 == 0,
            ranura_corta: e.canal.banda != Banda::G2 || r.capacidad & capacidad::RANURA_CORTA != 0,
            proteger_erp: erp & 2 != 0,
            modo_ht: r.elemento(elem::OPERACION_HT).and_then(|h| h.get(2..4)).map_or(0, |b| u16::from_le_bytes([b[0], b[1]])),
            wmm: self.wmm.is_some(),
            edca: self.wmm.map_or(controlador::familias::wifi::Edca::POR_OMISION, |w| w.edca),
            // El bit 31 dice que el color no se use; los bits 4 a 13, el RTS por TXOP.
            color: if p & 0x8000_0000 != 0 { 0 } else { (p >> 24 & 0x3f) as u8 },
            rts_he: if he.is_empty() { 0 } else { (p >> 4 & 0x3ff) as u16 },
            operacion_he: he,
            operacion_eht: elemento_extendido(&r.elementos, ext::OPERACION_EHT).unwrap_or(&[]).to_vec(),
            bssid_indice: indice,
            bssid_total: total,
            bssid_transmisor: transmisor,
            potencia: region::potencia(region, &e.canal),
        }
    }
}

/// Lo que se ve mal en un perfil antes de usarlo.
pub fn validar(p: &Perfil, con_secreto: bool) -> Result<(), String> {
    if p.ssid.is_empty() || p.ssid.len() > 32 {
        return Err(String::from("el nombre de la red tiene que medir de 1 a 32 bytes"));
    }
    if !con_secreto && p.contrasena.is_empty() {
        return Ok(());
    }
    let largo = p.contrasena.len();
    match p.clase {
        Clase::Personal if largo == 64 && de_hexadecimal(&p.contrasena).is_none() => Err(String::from("la clave de 64 letras tiene que ser hexadecimal")),
        // Con WPA3 vale cualquier largo; con WPA y WPA2, de 8 a 63.
        Clase::Personal if largo == 0 || largo > 128 => Err(String::from("la contraseña tiene que medir de 1 a 128 letras")),
        Clase::Wep if clave_wep(&p.contrasena).is_none() => Err(String::from("la clave WEP tiene que medir 5 o 13 letras, o 10 o 26 cifras hexadecimales")),
        Clase::Empresa if p.empresa.usuario.is_empty() => Err(String::from("falta el usuario")),
        Clase::Empresa => de_empresa(p).map(drop),
        _ => Ok(()),
    }
}

/// La clave WEP de 5 o 13 bytes, escrita con letras o en hexadecimal.
fn clave_wep(c: &[u8]) -> Option<(Cifrado, Vec<u8>)> {
    let bytes = match c.len() {
        5 | 13 => c.to_vec(),
        10 | 26 => de_hexadecimal(c)?,
        _ => return None,
    };
    Some((if bytes.len() == 5 { Cifrado::Wep40 } else { Cifrado::Wep104 }, bytes))
}

pub fn de_hexadecimal(c: &[u8]) -> Option<Vec<u8>> {
    let uno = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
    if c.len() % 2 != 0 {
        return None;
    }
    c.chunks_exact(2).map(|p| Some(uno(p[0])? << 4 | uno(p[1])?)).collect()
}

/// Un elemento entero, con su id y su largo; vacío si no está.
fn entero(elementos: &[u8], id: u8) -> Vec<u8> {
    Elementos(elementos).find(|e| e.0 == id).map(|e| e.2.to_vec()).unwrap_or_default()
}

/// La credencial de empresa de un perfil.
fn de_empresa(p: &Perfil) -> Result<eap::Credencial, String> {
    let e = &p.empresa;
    let mut raices = Raices::nuevas();
    let cuantas = raices.agregar_pem(&e.raices);
    if !e.raices.is_empty() && cuantas == 0 {
        return Err(String::from("no se pudo leer ningún certificado de raíz del perfil"));
    }
    let confianza = match (<[u8; 32]>::try_from(&e.huella[..]), cuantas) {
        (Ok(h), _) => Confianza::Huella(h),
        (_, 0) => Confianza::Huella([0; 32]),
        _ if e.servidor.is_empty() => Confianza::Raiz,
        _ => Confianza::Nombre,
    };
    let certificado = if e.certificado.is_empty() {
        None
    } else {
        Some(Identidad::de_pem(&e.certificado).map_err(|x| format!("el certificado propio no se entiende: {:?}", x))?)
    };
    Ok(eap::Credencial {
        metodo: [Metodo::Cualquiera, Metodo::Tls, Metodo::Ttls, Metodo::Peap][e.metodo.min(3) as usize],
        interno: [Interno::Mschapv2, Interno::Pap, Interno::Gtc, Interno::Md5][e.interno.min(3) as usize],
        usuario: e.usuario.clone().into_bytes(),
        contrasena: p.contrasena.clone(),
        anonima: e.anonima.clone().into_bytes(),
        certificado,
        raices,
        servidor: e.servidor.clone(),
        confianza,
    })
}

/// Las letras con que se dice una huella.
fn hexadecimal(b: &[u8]) -> String {
    b.iter().map(|x| format!("{:02x}", x)).collect()
}

const AUTENTICAR: i64 = 300 * MS;
/// El punto calcula al contestar SAE.
const AUTENTICAR_SAE: i64 = 1500 * MS;
const ASOCIAR: i64 = 500 * MS;
const CLAVES: i64 = 10 * SEGUNDO;
const IDENTIFICAR: i64 = 30 * SEGUNDO;

impl Radio {
    // --- Elegir -----------------------------------------------------------------------------------------

    /// La seguridad con que se entraría a esa red con ese perfil.
    pub fn seguridad_para(&self, p: &Perfil, r: &Red) -> Result<Seguridad, String> {
        let con = match p.clase {
            Clase::Abierta => Credencial::Ninguna,
            Clase::Wep => Credencial::ClaveWep,
            Clase::Personal if p.contrasena.len() == 64 => Credencial::Psk,
            Clase::Personal => Credencial::Contrasena,
            Clase::Empresa => Credencial::Empresa,
        };
        let mut a = r.seguridad.clone();
        for o in [&mut a.rsn, &mut a.wpa].into_iter().flatten() {
            // Lo que cifra el chip, antes que lo que cifraría el servicio.
            if self.firmware() || o.parejas.iter().any(|c| self.caps.cifrados.contains(c)) {
                o.parejas.retain(|c| self.caps.cifrados.contains(c));
            }
            if self.firmware() && !self.hace(descarga::SAE) && !self.sabe(sabe::SAE_EXTERNA) {
                o.akms.retain(|k| !k.es_sae());
            }
            if self.firmware() && !self.sabe(sabe::OWE) {
                o.akms.retain(|k| *k != Akm::Owe);
            }
        }
        // El firmware que se cambia solo de punto lleva su propio FT; con el que
        // deja autenticar al equipo, lo lleva el servicio.
        let ft = (!self.firmware() || self.sabe(sabe::AUTENTICA_FT)) && r.movilidad().is_some();
        let mut s = rsn::elegir(&a, con, ft, self.sabe(sabe::GESTION_PROTEGIDA) || !self.firmware()).map_err(|e| match e {
            NoSePuede::OtraCredencial(t) => String::from(t),
            NoSePuede::SinComunes => String::from("la red no ofrece ningún método o cifrado que este equipo tenga"),
        })?;
        if p.clase != Clase::Abierta && s.pareja.is_none() {
            // Otra con el mismo nombre y sin cifrar: puede ser una trampa.
            return Err(String::from("la red dejó de pedir contraseña: puede ser otra con el mismo nombre"));
        }
        if p.clase == Clase::Wep {
            let (c, _) = clave_wep(&p.contrasena).ok_or("la clave WEP tiene que medir 5 o 13 letras, o 10 o 26 cifras hexadecimales")?;
            (s.pareja, s.grupo) = (Some(c), Some(c));
        }
        Ok(s)
    }

    /// El nombre y el punto a los que de verdad hay que ir para entrar a `r`: con OWE
    /// de transición, la gemela cifrada.
    pub fn verdadera<'a>(&'a self, p: &Perfil, r: &'a Red) -> (&'a Red, Vec<u8>) {
        if p.clase == Clase::Abierta
            && let Some((bssid, ssid)) = &r.seguridad.owe_gemela
            && let Some(g) = self.tabla.de(bssid)
            && self.seguridad_para(p, g).is_ok_and(|s| s.akm == Some(Akm::Owe))
        {
            return (g, ssid.clone());
        }
        (r, r.ssid.clone())
    }

    /// Los puntos por los que se puede entrar, el mejor primero.
    pub fn candidatos(&self, p: &Perfil, ahora: i64) -> Vec<(u32, Mac)> {
        // Con un solo canal para todo, el punto propio manda en cuál.
        let atado = self.punto.as_ref().filter(|_| self.combinacion(1, 1).is_none_or(|c| c < 2)).map(|x| x.red.canal.primario);
        let mut v: Vec<(u32, Mac)> = self
            .tabla
            .redes
            .iter()
            .filter(|r| r.ssid == p.ssid && p.bssid.is_none_or(|b| b == r.bssid))
            .filter(|r| crate::protocolo::banda_de(p.banda).is_none_or(|b| b == r.canal.banda))
            .filter(|r| atado.is_none_or(|m| m == r.canal.primario))
            .filter(|r| self.banda(r.canal.banda).is_some_and(|b| r.admisible(b.tasas, &self.region)))
            .filter(|r| !self.vedados.iter().any(|x| x.0 == r.bssid && x.1 > ahora))
            .filter(|r| self.seguridad_para(p, r).is_ok())
            .map(|r| (r.puntos(&self.region), r.bssid))
            .collect();
        v.sort_by(|a, b| b.0.cmp(&a.0));
        v
    }

    /// Sin conexión: a dónde ir ahora.
    fn decidir(&mut self, ahora: i64) {
        self.proximo_intento = ahora + SEGUNDO;
        if !self.encendida || self.busqueda.is_some() || self.monitor.as_ref().is_some_and(|m| m.solo) {
            return;
        }
        if self.punto.is_some() && self.combinacion(1, 1).is_none() {
            return;
        }
        let elegida = match &self.meta {
            Meta::Nada => return,
            Meta::Una { perfil, id } => self.candidatos(perfil, ahora).first().map(|c| (perfil.clone(), *id, c.1)),
            Meta::Sola => {
                let g = self.guardadas.borrow();
                g.redes
                    .iter()
                    .filter(|g| g.perfil.automatica && g.fallo.is_empty())
                    .filter_map(|g| self.candidatos(&g.perfil, ahora).first().map(|c| (g.perfil.prioridad, c.0, g, c.1)))
                    .max_by_key(|c| (c.0, c.1))
                    .map(|(_, _, g, bssid)| (g.perfil.clone(), g.id, bssid))
            }
        };
        if let Some((perfil, id, bssid)) = elegida {
            let mut copia = perfil;
            let r = self.empezar(copia.clone(), id, bssid, None, ahora);
            crate::guardadas::limpiar(&mut copia);
            if let Err(e) = r {
                self.fallar(&e, Culpa::Punto, ahora);
            }
            return;
        }
        let hay = match &self.meta {
            Meta::Una { .. } => true,
            _ => self.guardadas.borrow().redes.iter().any(|g| g.perfil.automatica && g.fallo.is_empty()),
        };
        if !hay {
            // Nada que buscar: se despierta cuando guarden una o se pida.
            self.proximo_intento = i64::MAX;
        } else if ahora >= self.proxima_busqueda {
            if let Meta::Una { perfil, .. } = &self.meta
                && self.espera_busqueda > 0
                && self.fallo.is_empty()
            {
                self.fallo = format!("«{}» no está a la vista; se sigue buscando", String::from_utf8_lossy(&perfil.ssid));
                self.avisar(aviso::ESTADO, 0);
            }
            if let Err(e) = self.buscar(Motivo::Sola, None, ahora) {
                self.anotar(format!("no se pudo buscar: {}", e));
                self.proximo_intento = ahora + 10 * SEGUNDO;
            }
        } else {
            self.proximo_intento = self.proxima_busqueda;
        }
    }

    /// Alguien pidió esta red: se deja la que haya.
    pub fn pedir_conexion(&mut self, perfil: Perfil, id: u32) -> Result<(), String> {
        if !self.encendida {
            return Err(String::from(if self.interruptor { "la radio está apagada con su interruptor o su tecla" } else { "la radio está apagada" }));
        }
        if self.monitor.as_ref().is_some_and(|m| m.solo) {
            return Err(String::from("la tarjeta está en modo monitor"));
        }
        if self.punto.is_some() && self.combinacion(1, 1).is_none() {
            return Err(String::from("esta tarjeta no puede conectarse mientras es punto de acceso"));
        }
        self.soltar_conexion(Some(motivo::SE_VA), "se pidió otra red");
        self.meta = Meta::Una { perfil, id };
        self.apurar();
        Ok(())
    }

    /// Que se decida enseguida: cambió lo que hay para conectarse.
    pub fn apurar(&mut self) {
        self.vedados.clear();
        self.fallo.clear();
        self.proximo_intento = 0;
        self.proxima_busqueda = 0;
        self.espera_busqueda = 0;
    }

    // --- Empezar ----------------------------------------------------------------------------------------

    /// El canal y las capacidades con que se usaría una red.
    fn canal_para(&self, r: &Red, moderno: bool) -> Result<(Canal, Propias), String> {
        let b = self.banda(r.canal.banda).ok_or("la tarjeta no tiene la banda de la red")?;
        let todas = Propias::de(b, &r.canal, moderno);
        let mut maximo = todas.ancho(r.canal.banda);
        if r.canal.banda == Banda::G2 && no_tolera_40(&r.elementos) && maximo.mhz() > 20 {
            maximo = Ancho::M20;
        }
        let canal = canales::mas_ancho(&r.canal, maximo, |c| region::admite(&self.region, c, false))
            .ok_or_else(|| format!("la región no deja usar el {}", r.canal.texto()))?;
        let propias = Propias::de(b, &canal, moderno);
        Ok((canal, propias))
    }

    /// Los enlaces que se usarían con un punto de varios, empezando por `r`.
    fn enlaces_para(&self, r: &Red, seg: &Seguridad, mac: Mac, moderno: bool) -> Result<(Vec<EnlaceUnido>, Option<Mac>), String> {
        let (canal, propias) = self.canal_para(r, moderno)?;
        let varios = r.mld.as_ref().filter(|_| {
            self.caps.enlaces >= 2
                && !self.firmware()
                && self.sabe(sabe::MULTIENLACE)
                && propias.eht.is_some()
                && seg.gestion_protegida
                && seg.pareja.is_some_and(|c| self.caps.cifrados.contains(&c))
        });
        let Some(m) = varios else {
            return Ok((alloc::vec![EnlaceUnido { id: 0, contexto: 0, red: r.clone(), canal, propias, propia: mac }], None));
        };
        // Cada enlace tiene su dirección, distinta de la del MLD.
        let de = |id: u8| {
            let mut x = mac;
            x[0] |= 2;
            x[5] ^= id + 1;
            x
        };
        let mut v = alloc::vec![EnlaceUnido { id: m.enlace, contexto: 0, red: r.clone(), canal, propias, propia: de(m.enlace) }];
        for o in &m.otros {
            let Some(otra) = self.tabla.de(&o.bssid) else { continue };
            // Dos en la misma banda se estorban con casi cualquier radio.
            if v.len() >= usize::from(self.caps.enlaces) || o.enlace > 14 || v.iter().any(|e| e.canal.banda == otra.canal.banda || e.id == o.enlace) {
                continue;
            }
            if let Ok((canal, propias)) = self.canal_para(otra, moderno) {
                v.push(EnlaceUnido { id: o.enlace, contexto: v.len() as u8, red: otra.clone(), canal, propias, propia: de(o.enlace) });
            }
        }
        Ok((v, Some(m.mld)))
    }

    /// Empieza a unirse a un punto.
    pub fn empezar(&mut self, perfil: Perfil, id: u32, bssid: Mac, anterior: Option<Anterior>, ahora: i64) -> Result<(), String> {
        let vista = self.tabla.de(&bssid).ok_or("el punto ya no está a la vista")?;
        let (r, ssid) = self.verdadera(&perfil, vista);
        let r = r.clone();
        let seg = self.seguridad_para(&perfil, &r)?;
        let moderno = !matches!(seg.pareja, Some(Cifrado::Wep40 | Cifrado::Wep104 | Cifrado::Tkip));
        let mac = match (&anterior, perfil.mac_propia) {
            // Al cambiar de punto se sigue siendo la misma estación.
            (Some(_), _) => self.mac_de(ESTACION),
            (None, true) => self.guardadas.borrow().mac_para(&perfil.ssid, &self.mac),
            (None, false) => self.mac,
        };
        let (enlaces, mld) = self.enlaces_para(&r, &seg, mac, moderno)?;
        self.poner_interfaz(Interfaz { id: ESTACION, modo: Modo::Estacion, mac, multienlace: mld.is_some() })?;
        self.bocas[0].poner_mac(mac);
        let estacion = self.libre();
        let (viejo, jerarquia, pmk_anterior, itinerancias) = match anterior {
            Some(a) => (Some(a.punto), a.jerarquia, a.pmk, a.itinerancias),
            None => (None, None, Vec::new(), 0),
        };
        let u = Union {
            perfil,
            id,
            ssid,
            seg,
            enlaces,
            mld,
            estacion,
            anterior: viejo,
            paso: Paso::Canal,
            plazo: ahora + 300 * MS,
            intentos: 0,
            trama: Vec::new(),
            rsne: Vec::new(),
            rsnxe: Vec::new(),
            pmk: Vec::new(),
            pmk_anterior,
            pmkid: None,
            de_pmksa: false,
            sae: None,
            rechazados: Vec::new(),
            owe: None,
            grupo_owe: 0,
            compartida: false,
            cambio: None,
            jerarquia,
            sup: None,
            par: None,
            contestado: false,
            aid: 0,
            wmm: wmm::leer(&r.elementos).filter(|_| moderno),
            siesta: Siesta::default(),
            proxima_siesta: 0,
            oida: ahora,
            sondas: 0,
            desde: 0,
            consulta: None,
            proxima_mudanza: 0,
            proxima_medida: 0,
            vecinos: Vec::new(),
            corte: None,
            itinerancias,
            proteccion: Default::default(),
        };
        self.anotar(format!(
            "conectando a «{}» por {} en el {}, {:?} con {:?}{}",
            String::from_utf8_lossy(&u.ssid),
            red::cliente::texto_mac(&r.bssid),
            u.enlaces[0].canal.texto(),
            seg.akm,
            seg.pareja,
            if u.mld.is_some() { format!(", {} enlaces", u.enlaces.len()) } else { String::new() }
        ));
        let punto = u.punto();
        let e = Estacion {
            id: estacion,
            interfaz: ESTACION,
            mac: punto,
            multienlace: u.mld.is_some(),
            aid: 0,
            wmm: u.wmm.is_some(),
            gestion_protegida: seg.gestion_protegida,
            uapsd: 0,
            por_servicio: 0,
            escucha: 10,
            enlaces: u.enlaces.iter().map(|x| cruzar(&x.red.elementos, x.red.bssid, x.id, &x.propias, &x.canal)).collect(),
        };
        let mut o = Otra::nueva(e, ahora);
        o.senal = r.senal;
        self.otras.push(o);
        self.union = Some(u);
        self.preparar_claves(ahora)?;
        self.avisar(aviso::ESTADO, 1);
        if self.firmware() {
            return self.conectar_con_firmware(ahora);
        }
        // El orden es el de `familias::wifi`.
        let k = self.indice_de(estacion).ok_or("la estación desapareció")?;
        let n = self.union.as_ref().map_or(0, |u| u.enlaces.len());
        for i in 0..n {
            let Some(u) = &self.union else { break };
            let (canal, contexto, enlace) = (u.enlaces[i].canal, u.enlaces[i].contexto, u.enlace(i, &self.region));
            let numero = enlace.id;
            self.chip.poner_contexto(contexto, &canal).map_err(|f| format!("poner el {}: {}", canal.texto(), f))?;
            self.chip.ligar_contexto(ESTACION, numero, Some(contexto)).map_err(|f| format!("usar el {}: {}", canal.texto(), f))?;
            self.configurar_enlace(ESTACION, &enlace, cambio::TODO)?;
        }
        self.estado_de(k, EstadoEstacion::Nueva)?;
        let primero = self.union.as_ref().map_or(0, |u| u.enlaces[0].id);
        match self.chip.proteger(ESTACION, primero, None, 1500) {
            Ok(()) => Ok(()),
            Err(f) if f.causa == Causa::NoSoportado => {
                self.canal_listo(ahora);
                Ok(())
            }
            Err(f) => Err(format!("reservar el canal para conectarse: {}", f)),
        }
    }

    /// Lo que se sabe de la clave antes de hablar con el punto: la PSK, o una PMKSA
    /// de otra vez.
    fn preparar_claves(&mut self, ahora: i64) -> Result<(), String> {
        let propia = self.mac_de(ESTACION);
        let Some(u) = &mut self.union else { return Ok(()) };
        let Some(akm) = u.seg.akm else { return Ok(()) };
        if akm.es_sae() || akm.es_dot1x() || akm == Akm::Owe {
            if akm.es_sae() && u.perfil.contrasena.is_empty() {
                return Err(String::from("falta la contraseña"));
            }
            if let Some((nombre, pmk)) = self.pmksa.para(&u.ssid, &u.punto(), &propia, akm, ahora) {
                u.pmk = pmk;
                u.pmkid = Some(nombre);
                u.de_pmksa = true;
            }
        } else {
            u.pmk = if u.perfil.contrasena.len() == 64 {
                de_hexadecimal(&u.perfil.contrasena).ok_or("la clave de 64 letras tiene que ser hexadecimal")?
            } else {
                psk(&u.perfil.contrasena, &u.ssid).ok_or("la contraseña tiene que medir de 8 a 63 letras")?.to_vec()
            };
        }
        // Con la clave de una vez anterior y FT, basta derivar.
        if !u.de_pmksa && u.jerarquia.is_some() && !akm.es_ft() {
            u.jerarquia = None;
        }
        Ok(())
    }

    /// Los elementos de seguridad de la petición, y los guarda para el saludo.
    fn elementos_de_seguridad(&mut self) -> Result<Vec<u8>, String> {
        let Some(u) = &mut self.union else { return Ok(Vec::new()) };
        let Some(akm) = u.seg.akm else { return Ok(Vec::new()) };
        let nombres: Vec<[u8; 16]> = u.pmkid.filter(|_| u.de_pmksa).into_iter().collect();
        u.rsne = Rsn::de_seguridad(&u.seg, &nombres).ok_or("la seguridad elegida no se puede escribir")?.escribir();
        u.rsnxe = if akm.es_sae() && !u.enlaces[0].red.seguridad.rsnxe_crudo.is_empty() { rsn::escribir_rsnxe(extendida::SAE_H2E) } else { Vec::new() };
        let mut e = [&u.rsne[..], &u.rsnxe].concat();
        if akm.es_ft() {
            e.extend_from_slice(&entero(&u.enlaces[0].red.elementos, elem::DOMINIO));
        }
        if akm == Akm::Owe && !u.de_pmksa {
            let grupo = *owe::GRUPOS.get(u.grupo_owe).ok_or("el punto no admite ningún grupo de OWE de este equipo")?;
            let o = Owe::nuevo(grupo).ok_or("no se pudo crear la clave de OWE")?;
            e.extend_from_slice(&o.elemento());
            u.owe = Some(o);
        }
        Ok(e)
    }

    // --- Con el firmware ----------------------------------------------------------------------------------

    fn conectar_con_firmware(&mut self, ahora: i64) -> Result<(), String> {
        // Con la jerarquía de la conexión anterior, el cambio rápido: primero
        // autentica el servicio.
        if self.sabe(sabe::AUTENTICA_FT)
            && self.union.as_ref().is_some_and(|u| u.jerarquia.is_some() && !u.de_pmksa && u.seg.akm.is_some_and(|a| a.es_ft()))
        {
            return self.autenticar(ahora);
        }
        let elementos = self.elementos_de_seguridad()?;
        self.pedir_al_firmware(elementos, ahora)
    }

    fn pedir_al_firmware(&mut self, elementos: Vec<u8>, ahora: i64) -> Result<(), String> {
        let cuatro = self.hace(descarga::CUATRO_VIAS);
        let sae = self.hace(descarga::SAE);
        let Some(u) = &mut self.union else { return Ok(()) };
        let es_sae = u.seg.akm.is_some_and(|a| a.es_sae());
        let c = Conectar {
            interfaz: ESTACION,
            ssid: u.ssid.clone(),
            bssid: u.bssid(),
            mhz: u.enlaces[0].canal.primario,
            anterior: u.anterior,
            seguridad: u.seg,
            clave_compartida: u.compartida,
            elementos,
            wep: if u.perfil.clase == Clase::Wep { clave_wep(&u.perfil.contrasena).map(|c| (0, c.1)) } else { None },
            pmk: if cuatro { u.pmk.clone() } else { Vec::new() },
            contrasena: if sae && es_sae { u.perfil.contrasena.clone() } else { Vec::new() },
            pmkid: u.pmkid,
        };
        u.paso = Paso::Firmware;
        u.plazo = ahora + 15 * SEGUNDO;
        self.chip.conectar(&c).map_err(|f| format!("pedirle la conexión al chip: {}", f))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn firmware_conecto(&mut self, estado: u16, bssid: Mac, mhz: u16, pedidos: &[u8], respuesta: &[u8], autorizada: bool, itinerancia: bool, ahora: i64) {
        let cuatro = self.hace(descarga::CUATRO_VIAS);
        let Some(u) = &mut self.union else { return };
        if estado == owe::GRUPO_NO_ADMITIDO && u.owe.is_some() {
            u.grupo_owe += 1;
            if let Err(e) = self.conectar_con_firmware(ahora) {
                self.fallar(&e, Culpa::Punto, ahora);
            }
            return;
        }
        if estado != 0 {
            let culpa = if estado == estado::RETO { Culpa::Secreto } else { Culpa::Punto };
            return self.fallar(&texto_estado(estado), culpa, ahora);
        }
        if let Some(r) = self.tabla.de(&bssid) {
            u.enlaces[0].red = r.clone();
            u.enlaces[0].canal = r.canal;
        } else {
            u.enlaces[0].red.bssid = bssid;
            if let Some(c) = Canal::de_20(mhz) {
                u.enlaces[0].canal = c;
            }
        }
        // El firmware pudo cambiar los elementos: valen los que mandó.
        for (id, lugar) in [(elem::RSN, &mut u.rsne), (elem::RSNX, &mut u.rsnxe)] {
            let suyo = entero(pedidos, id);
            if !suyo.is_empty() {
                *lugar = suyo;
            }
        }
        if itinerancia {
            u.itinerancias += 1;
        }
        u.aid = 1;
        let Some(k) = self.otras.iter().position(|o| o.e.id == u.estacion) else { return };
        self.otras[k].e.mac = bssid;
        self.otras[k].estado = EstadoEstacion::Asociada;
        if let Some(x) = self.otras[k].e.enlaces.first_mut() {
            x.mac = bssid;
        }
        // Tras el cambio rápido las claves vienen en la respuesta.
        if let Some(c) = u.cambio.take() {
            if let Err(e) = self.terminar_cambio(k, c, respuesta, ahora) {
                self.fallar(&e, Culpa::Punto, ahora);
            }
            return;
        }
        if autorizada || (cuatro && !u.dot1x()) || u.seg.akm.is_none() {
            return self.lista(k, ahora);
        }
        if let Err(e) = self.terminar_owe(respuesta) {
            return self.fallar(&e, Culpa::Punto, ahora);
        }
        self.empezar_claves(respuesta, ahora);
    }

    pub fn firmware_solto(&mut self, m: u16, del_punto: bool, ahora: i64) {
        let Some(u) = &self.union else { return };
        let (conectada, contestado) = (u.conectada(), u.contestado);
        let texto = format!("{}: {}", if del_punto { "el punto cerró la conexión" } else { "el chip soltó la conexión" }, asociar::texto_motivo(m));
        if conectada {
            self.perder(&texto, ahora);
        } else {
            self.fallar(&texto, if m == motivo::CUATRO_VIAS || contestado { Culpa::Sospecha } else { Culpa::Punto }, ahora);
        }
    }

    pub fn firmware_pide_sae(&mut self, bssid: Mac, ssid: &[u8], akm: Akm, ahora: i64) {
        let Some(u) = &mut self.union else { return };
        if u.ssid != ssid || !akm.es_sae() {
            return;
        }
        if let Some(r) = self.tabla.de(&bssid) {
            u.enlaces[0].red = r.clone();
        }
        u.enlaces[0].red.bssid = bssid;
        u.seg.akm = Some(akm);
        u.sae = None;
        u.rechazados.clear();
        if let Err(e) = self.empezar_sae(ahora) {
            let _ = self.chip.autenticada(ESTACION, bssid, estado::FALLO, None, &[]);
            self.fallar(&e, Culpa::Punto, ahora);
        }
    }

    // --- Autenticar ---------------------------------------------------------------------------------------

    /// El chip ya está en el canal.
    pub fn canal_listo(&mut self, ahora: i64) {
        if self.union.as_ref().is_some_and(|u| u.paso == Paso::Canal)
            && let Err(e) = self.autenticar(ahora)
        {
            self.fallar(&e, Culpa::Punto, ahora);
        }
    }

    /// Una trama de autenticación hacia el punto.
    fn trama_auth(&self, alg: u16, paso: u16, est: u16, cuerpo: &[u8]) -> Vec<u8> {
        let Some(u) = &self.union else { return Vec::new() };
        let mut c = cuerpo.to_vec();
        if u.mld.is_some() {
            c.extend_from_slice(&mlo::de_autenticacion(&self.mac_de(ESTACION)));
        }
        let b = u.bssid();
        asociar::autenticacion(&b, &u.enlaces[0].propia, &b, alg, paso, est, &c)
    }

    /// Manda y queda esperando contestación.
    fn mandar_y_esperar(&mut self, t: Vec<u8>, paso: Paso, espera: i64, ahora: i64) {
        let Some(u) = &mut self.union else { return };
        u.trama = t.clone();
        u.paso = paso;
        u.intentos = 1;
        u.plazo = ahora + espera;
        self.mandar_a_la_union(t);
    }

    fn mandar_a_la_union(&mut self, t: Vec<u8>) {
        let k = self.union.as_ref().and_then(|u| self.indice_de(u.estacion));
        self.mandar_gestion(ESTACION, t, k, None);
    }

    fn autenticar(&mut self, ahora: i64) -> Result<(), String> {
        let propia = self.mac_de(ESTACION);
        let Some(u) = &mut self.union else { return Ok(()) };
        let akm = u.seg.akm;
        // Cambio rápido: mismo dominio y con jerarquía de la conexión anterior.
        if let (Some(akm), Some(pareja), Some(j)) = (akm.filter(|a| a.es_ft()), u.seg.pareja, u.jerarquia.take()) {
            let mde = entero(&u.enlaces[0].red.elementos, elem::DOMINIO);
            let rsn = Rsn::de_seguridad(&u.seg, &[]).ok_or("la seguridad elegida no se puede escribir")?;
            let rsnxe = if akm.es_sae() && !u.enlaces[0].red.seguridad.rsnxe_crudo.is_empty() { rsn::escribir_rsnxe(extendida::SAE_H2E) } else { Vec::new() };
            u.rsnxe = rsnxe.clone();
            let snonce = azar().ok_or("el sistema no da azar")?;
            let c = Cambio::nuevo(akm, pareja, j, propia, u.punto(), mde, rsn, rsnxe, snonce);
            let peticion = c.peticion();
            u.cambio = Some(c);
            let t = self.trama_auth(algoritmo::TRANSICION, 1, 0, &peticion);
            self.mandar_y_esperar(t, Paso::Autenticando, AUTENTICAR, ahora);
            return Ok(());
        }
        if akm.is_some_and(|a| a.es_sae()) && !u.de_pmksa {
            return self.empezar_sae(ahora);
        }
        let alg = if u.compartida { algoritmo::CLAVE_COMPARTIDA } else { algoritmo::ABIERTA };
        let t = self.trama_auth(alg, 1, 0, &[]);
        self.mandar_y_esperar(t, Paso::Autenticando, AUTENTICAR, ahora);
        Ok(())
    }

    fn empezar_sae(&mut self, ahora: i64) -> Result<(), String> {
        let propia = self.mac_de(ESTACION);
        let Some(u) = &mut self.union else { return Ok(()) };
        let Some(akm) = u.seg.akm else { return Ok(()) };
        let r = &u.enlaces[0].red;
        let h2e = r.seguridad.rsnxe & extendida::SAE_H2E != 0 || exige(&r.elementos, SOLO_H2E) || u.mld.is_some() || matches!(akm, Akm::SaeExt | Akm::FtSaeExt);
        let grupo = *sae::GRUPOS.iter().find(|g| !u.rechazados.contains(g)).ok_or("el punto rechazó todos los grupos de SAE de este equipo")?;
        let identificador = Some(u.perfil.identificador.as_bytes()).filter(|i| !i.is_empty());
        if identificador.is_some() && !h2e {
            return Err(String::from("la red no admite identificadores de contraseña"));
        }
        let s = Sae::nuevo(&sae::Datos {
            akm,
            propia,
            otra: u.punto(),
            grupo,
            ssid: &u.ssid,
            contrasena: &u.perfil.contrasena,
            identificador,
            h2e,
            rechazados: u.rechazados.clone(),
        })
        .map_err(|e| String::from(e.texto()))?;
        let (est, cuerpo) = (s.estado(), s.comprometer());
        u.sae = Some(s);
        let paso = if u.paso == Paso::Firmware { Paso::Firmware } else { Paso::Autenticando };
        let t = self.trama_auth(algoritmo::SAE, 1, est, &cuerpo);
        self.mandar_y_esperar(t, paso, AUTENTICAR_SAE, ahora);
        Ok(())
    }

    /// Lo que contestó el punto a la autenticación.
    pub fn respuesta_auth(&mut self, cuerpo: &[u8], ahora: i64) {
        let Some(a) = leer_autenticacion(cuerpo) else { return };
        let Some(u) = &mut self.union else { return };
        if !(u.paso == Paso::Autenticando || (u.paso == Paso::Firmware && u.sae.is_some())) {
            return;
        }
        match a.algoritmo {
            algoritmo::SAE if u.sae.is_some() => self.respuesta_sae(a.paso, a.estado, a.resto, ahora),
            algoritmo::TRANSICION if a.paso == 2 && u.cambio.is_some() => {
                if a.estado != 0 {
                    // El punto no tiene la clave: se entra como a uno nuevo.
                    u.cambio = None;
                    self.anotar(format!("el punto no aceptó el cambio rápido: {}; se entra completo", texto_estado(a.estado)));
                    let entrar = if self.firmware() { Radio::conectar_con_firmware } else { Radio::autenticar };
                    if let Err(e) = self.preparar_claves(ahora).and_then(|()| entrar(self, ahora)) {
                        self.fallar(&e, Culpa::Punto, ahora);
                    }
                    return;
                }
                let elementos = match u.cambio.as_mut().map(|c| c.respuesta(a.resto)) {
                    Some(Ok(e)) => e,
                    Some(Err(e)) => return self.fallar(&format!("la respuesta del cambio rápido no cuadra: {:?}", e), Culpa::Punto, ahora),
                    None => return,
                };
                u.rsne = entero(&elementos, elem::RSN);
                self.autenticada_bien(Some(elementos), ahora);
            }
            algoritmo::CLAVE_COMPARTIDA if a.paso == 2 && a.estado == 0 => {
                let Some(reto) = elemento(a.resto, elem::RETO) else { return };
                let mut e = Vec::new();
                wifi_seguridad::poner_elemento(&mut e, elem::RETO, reto);
                let Some((cifrado, clave)) = clave_wep(&u.perfil.contrasena) else { return };
                let t = self.trama_auth(algoritmo::CLAVE_COMPARTIDA, 3, 0, &e);
                match Llave::nueva(cifrado, 0, &clave, 0, false).and_then(|mut l| l.cifrar(&t)) {
                    Ok(t) => self.mandar_y_esperar(t, Paso::Autenticando, AUTENTICAR, ahora),
                    Err(e) => self.fallar(&format!("cifrar el reto de WEP: {:?}", e), Culpa::Punto, ahora),
                }
            }
            algoritmo::ABIERTA | algoritmo::CLAVE_COMPARTIDA if a.paso == 2 || a.paso == 4 => {
                if a.estado == 0 {
                    self.autenticada_bien(None, ahora);
                } else if a.estado == estado::ALGORITMO && u.perfil.clase == Clase::Wep && !u.compartida {
                    // Algunas redes WEP solo entran con clave compartida.
                    u.compartida = true;
                    if let Err(e) = self.autenticar(ahora) {
                        self.fallar(&e, Culpa::Punto, ahora);
                    }
                } else {
                    let culpa = if a.estado == estado::RETO { Culpa::Secreto } else { Culpa::Punto };
                    self.fallar(&texto_estado(a.estado), culpa, ahora);
                }
            }
            _ => {}
        }
    }

    fn respuesta_sae(&mut self, paso: u16, est: u16, resto: &[u8], ahora: i64) {
        let Some(u) = &mut self.union else { return };
        let Some(s) = &mut u.sae else { return };
        match (paso, est) {
            (1, sae::estado::PIDE_FICHA) => {
                if s.poner_ficha(resto).is_ok() {
                    let (e, c) = (s.estado(), s.comprometer());
                    let p = u.paso;
                    let t = self.trama_auth(algoritmo::SAE, 1, e, &c);
                    self.mandar_y_esperar(t, p, AUTENTICAR_SAE, ahora);
                }
            }
            (1, sae::estado::GRUPO_NO_ADMITIDO) => {
                let g = s.grupo();
                u.rechazados.push(g);
                if let Err(e) = self.empezar_sae(ahora) {
                    self.fallar(&e, Culpa::Punto, ahora);
                }
            }
            (1, sae::estado::IDENTIFICADOR_DESCONOCIDO) => self.fallar(&texto_estado(est), Culpa::Secreto, ahora),
            (1, sae::estado::BIEN | sae::estado::HASH_A_ELEMENTO) => {
                if let Err(e) = s.recibir_compromiso(resto) {
                    return self.fallar(e.texto(), Culpa::Punto, ahora);
                }
                let Some(c) = s.confirmar() else { return };
                let p = u.paso;
                let t = self.trama_auth(algoritmo::SAE, 2, 0, &c);
                self.mandar_y_esperar(t, p, AUTENTICAR_SAE, ahora);
            }
            (2, sae::estado::BIEN) => {
                if s.recibir_confirmacion(resto).is_err() {
                    return self.fallar("la contraseña no es correcta", Culpa::Secreto, ahora);
                }
                let Some((pmk, nombre)) = s.resultado() else { return };
                u.sae = None;
                u.pmk = pmk;
                u.pmkid = Some(nombre);
                if u.paso == Paso::Firmware {
                    let (bssid, pmk) = (u.bssid(), u.pmk.clone());
                    u.plazo = ahora + 15 * SEGUNDO;
                    if let Err(f) = self.chip.autenticada(ESTACION, bssid, 0, Some(nombre), &pmk) {
                        self.fallar(&format!("decirle al chip que SAE terminó: {}", f), Culpa::Punto, ahora);
                    }
                    return;
                }
                self.autenticada_bien(None, ahora);
            }
            // El punto comprueba primero: si la contraseña no es, lo dice aquí.
            (2, _) => self.fallar(&format!("la contraseña no es correcta: {}", texto_estado(est)), Culpa::Secreto, ahora),
            _ => self.fallar(&texto_estado(est), Culpa::Punto, ahora),
        }
    }

    fn autenticada_bien(&mut self, de_ft: Option<Vec<u8>>, ahora: i64) {
        // Con el firmware, solo se llega con el cambio rápido: reasocia él.
        if self.firmware() {
            let r = match de_ft {
                Some(e) => self.pedir_al_firmware(e, ahora),
                None => self.conectar_con_firmware(ahora),
            };
            if let Err(e) = r {
                self.fallar(&e, Culpa::Punto, ahora);
            }
            return;
        }
        let r = self.union.as_ref().and_then(|u| self.indice_de(u.estacion)).ok_or(String::from("la estación desapareció"));
        let r = r.and_then(|k| self.estado_de(k, EstadoEstacion::Autenticada)).and_then(|()| self.asociar(de_ft, ahora));
        if let Err(e) = r {
            self.fallar(&e, Culpa::Punto, ahora);
        }
    }

    // --- Asociar ------------------------------------------------------------------------------------------

    fn asociar(&mut self, de_ft: Option<Vec<u8>>, ahora: i64) -> Result<(), String> {
        let seguridad = match de_ft {
            Some(e) => e,
            None => self.elementos_de_seguridad()?,
        };
        let propia = self.mac_de(ESTACION);
        let twt = self.sabe(sabe::TWT);
        let uapsd = if self.sabe(sabe::UAPSD) { bit_uapsd(Acceso::Voz) | bit_uapsd(Acceso::Video) } else { 0 };
        let (eml, mld_caps) = (self.caps.eml, self.caps.mld);
        let Some(u) = &self.union else { return Ok(()) };
        let canales_de = |b: Banda| -> Vec<u16> { self.region.canales.iter().map(|c| c.mhz).filter(|m| Banda::de_mhz(*m) == Some(b)).collect() };
        let peticion = |e: &EnlaceUnido, seguridad: &[u8]| -> (u16, Vec<u8>, Vec<u8>, Vec<u8>) {
            let p = Peticion {
                propia: e.propia,
                bssid: e.red.bssid,
                ssid: &u.ssid,
                anterior: u.anterior,
                canal: e.canal,
                propias: &e.propias,
                tasas_red: leer_tasas(&e.red.elementos).0,
                escucha: 10,
                wmm: u.wmm.is_some(),
                uapsd: if u.wmm.is_some_and(|w| w.uapsd) { uapsd } else { 0 },
                por_servicio: 0,
                potencia: region::potencia(&self.region, &e.canal),
                canales: canales_de(e.canal.banda),
                espectro: e.red.capacidad & capacidad::ESPECTRO != 0,
                twt,
                seguridad,
            };
            let privada = u.seg.pareja.is_some();
            let elementos = p.elementos();
            let mut radio = Vec::new();
            p.de_radio(&mut radio, true);
            (p.capacidad(privada), elementos, radio, p.trama(privada, &[]))
        };
        let (_, mut elementos, _, cabeza) = peticion(&u.enlaces[0], &seguridad);
        if u.mld.is_some() {
            let pedidos: Vec<mlo::Pedido> = u.enlaces[1..]
                .iter()
                .map(|e| {
                    let (capacidad, _, radio, _) = peticion(e, &[]);
                    mlo::Pedido { enlace: e.id, mac: e.propia, capacidad, elementos: radio }
                })
                .collect();
            let m = mlo::de_peticion(&propia, eml, mld_caps, &elementos, &pedidos);
            elementos.extend_from_slice(&m);
        }
        let t = [cabeza, elementos].concat();
        self.mandar_y_esperar(t, Paso::Asociando, ASOCIAR, ahora);
        Ok(())
    }

    pub fn respuesta_asociacion(&mut self, cuerpo: &[u8], ahora: i64) {
        let Some(r) = leer_respuesta(cuerpo) else { return };
        let Some(u) = &mut self.union else { return };
        if u.paso != Paso::Asociando {
            return;
        }
        match r.estado {
            estado::BIEN => {}
            estado::VUELVA => {
                let tu = volver_en(r.elementos).unwrap_or(1000).min(20_000);
                u.paso = Paso::Esperando;
                u.plazo = ahora + i64::from(tu) * 1_024_000;
                return;
            }
            estado::PMKID if u.de_pmksa => {
                // La olvidó: se entra completo.
                if let Some(n) = u.pmkid.take() {
                    self.pmksa.olvidar(&n);
                }
                u.de_pmksa = false;
                u.pmk.clear();
                if let Err(e) = self.autenticar(ahora) {
                    self.fallar(&e, Culpa::Punto, ahora);
                }
                return;
            }
            owe::GRUPO_NO_ADMITIDO if u.owe.is_some() => {
                u.grupo_owe += 1;
                if let Err(e) = self.asociar(None, ahora) {
                    self.fallar(&e, Culpa::Punto, ahora);
                }
                return;
            }
            e => return self.fallar(&texto_estado(e), Culpa::Punto, ahora),
        }
        if let Err((e, culpa)) = self.asociada(r.aid, r.elementos, ahora) {
            self.fallar(&e, culpa, ahora);
        }
    }

    /// El punto aceptó: el chip aprende lo que sabe hacer y siguen las claves.
    fn asociada(&mut self, aid: u16, elementos: &[u8], ahora: i64) -> Result<(), (String, Culpa)> {
        let mal = |e: String| (e, Culpa::Punto);
        let Some(u) = &mut self.union else { return Ok(()) };
        if aid == 0 || aid > 2007 {
            return Err(mal(format!("el punto dio el AID {}, que no vale", aid)));
        }
        u.aid = aid;
        u.oida = ahora;
        // Con varios enlaces, los que el punto no aceptó se quitan.
        let mut de_enlace: Vec<(u8, Vec<u8>)> = alloc::vec![(u.enlaces[0].id, elementos.to_vec())];
        let mut quitados = Vec::new();
        if u.mld.is_some() {
            for p in mlo::perfiles(elementos, true) {
                if p.estado == 0 {
                    de_enlace.push((p.enlace, p.elementos));
                }
            }
            for i in (1..u.enlaces.len()).rev() {
                if !de_enlace.iter().any(|d| d.0 == u.enlaces[i].id) {
                    let e = u.enlaces.remove(i);
                    quitados.push((e.contexto, e.id));
                }
            }
        }
        if let Some(w) = wmm::leer(elementos).filter(|_| u.wmm.is_some()) {
            u.wmm = Some(w);
        }
        let uapsd = if self.caps.sabe & sabe::UAPSD != 0 && u.wmm.is_some_and(|w| w.uapsd) { bit_uapsd(Acceso::Voz) | bit_uapsd(Acceso::Video) } else { 0 };
        let enlaces: Vec<_> = u
            .enlaces
            .iter()
            .filter_map(|e| de_enlace.iter().find(|d| d.0 == e.id).map(|d| cruzar(&d.1, e.red.bssid, e.id, &e.propias, &e.canal)))
            .collect();
        let configuraciones: Vec<Enlace> = (0..u.enlaces.len()).map(|n| u.enlace(n, &self.region)).collect();
        let (estacion, varios) = (u.estacion, u.mld.is_some());
        let quedan = u.enlaces.iter().fold(0u16, |m, e| m | 1 << e.id);
        for (contexto, enlace) in quitados {
            let _ = self.chip.ligar_contexto(ESTACION, enlace, None);
            let _ = self.chip.quitar_contexto(contexto);
        }
        let k = self.indice_de(estacion).ok_or_else(|| mal(String::from("la estación desapareció")))?;
        let sin_tasa = !self.hace(descarga::TASA);
        let o = &mut self.otras[k];
        o.e.aid = aid;
        o.e.uapsd = uapsd;
        o.control = enlaces.first().filter(|_| sin_tasa).map(|e| Control::nuevo(e, o.senal));
        o.e.enlaces = enlaces;
        self.estado_de(k, EstadoEstacion::Asociada).map_err(mal)?;
        for e in &configuraciones {
            self.configurar_enlace(ESTACION, e, cambio::TODO).map_err(mal)?;
        }
        if varios {
            self.chip.activar_enlaces(ESTACION, quedan).map_err(|f| mal(format!("activar los enlaces: {}", f)))?;
        }
        self.terminar_owe(elementos).map_err(mal)?;
        let Some(u) = &mut self.union else { return Ok(()) };
        if let Some(c) = u.cambio.take() {
            return self.terminar_cambio(k, c, elementos, ahora).map_err(mal);
        }
        if u.seg.akm.is_none() {
            if let Some((cifrado, clave)) = clave_wep(&u.perfil.contrasena).filter(|_| u.perfil.clase == Clase::Wep) {
                let g = wifi_seguridad::llave::ClaveGrupo { enlace: 0, indice: 0, clave, rsc: 0, transmite: true };
                self.poner_grupo(ESTACION, cifrado, &g).map_err(mal)?;
            }
            self.lista(k, ahora);
            return Ok(());
        }
        self.empezar_claves(elementos, ahora);
        Ok(())
    }

    // --- Claves -------------------------------------------------------------------------------------------

    /// Con OWE, la PMK sale de la clave que el punto mandó en la respuesta.
    fn terminar_owe(&mut self, elementos: &[u8]) -> Result<(), String> {
        let Some(u) = &mut self.union else { return Ok(()) };
        let Some(o) = u.owe.take() else { return Ok(()) };
        let suyo = elemento_extendido(elementos, owe::ELEMENTO).ok_or_else(|| String::from("el punto no mandó su clave de OWE"))?;
        let (pmk, nombre) = o.terminar(suyo, true).ok_or_else(|| String::from("la clave de OWE del punto no vale"))?;
        u.pmk = pmk;
        u.pmkid = Some(nombre);
        Ok(())
    }

    /// Con el cambio rápido las claves ya están: se ponen con lo que trae la
    /// respuesta de la reasociación.
    fn terminar_cambio(&mut self, k: usize, c: Cambio, elementos: &[u8], ahora: i64) -> Result<(), String> {
        let fin = c.terminar(elementos).map_err(|e| format!("la respuesta del cambio rápido no cuadra: {:?}", e))?;
        let seg = self.union.as_ref().ok_or_else(|| String::from("la conexión desapareció"))?.seg;
        let mut config = self.config(&fin.jerarquia, elementos).ok_or_else(|| String::from("la conexión desapareció"))?;
        config.fte = fin.fte;
        if config.pmk.is_empty()
            && let Some(u) = &self.union
        {
            config.pmk = u.pmk_anterior.clone();
        }
        let pareja = seg.pareja.ok_or_else(|| String::from("la red no tiene cifrado"))?;
        self.poner_pareja(k, pareja, &fin.ptk.tk)?;
        for g in &fin.grupo {
            if let Some(c) = cifrado_de(g.indice, seg.grupo, seg.gestion_grupo) {
                self.poner_grupo(ESTACION, c, g)?;
            }
        }
        if let Some(u) = &mut self.union {
            u.sup = Suplicante::nuevo(config).map(|s| s.con_clave(fin.ptk, fin.grupo));
            u.jerarquia = Some(fin.jerarquia);
        }
        self.lista(k, ahora);
        Ok(())
    }

    /// Lo que necesita el saludo de 4 vías, con los elementos de la respuesta.
    fn config(&self, jerarquia: &Jerarquia, elementos: &[u8]) -> Option<Config> {
        let mut c = self.config_sin_ft()?;
        c.ft = Some(jerarquia.clone());
        c.mde = entero(elementos, elem::DOMINIO);
        c.fte = entero(elementos, elem::TRANSICION);
        Some(c)
    }

    fn config_sin_ft(&self) -> Option<Config> {
        let u = self.union.as_ref()?;
        let s = &u.enlaces[0].red.seguridad;
        let (propios, del_punto) = if u.mld.is_some() {
            (
                u.enlaces.iter().map(|e| EnlaceMlo { id: e.id, mac: e.propia, rsne: Vec::new(), rsnxe: Vec::new() }).collect(),
                u.enlaces
                    .iter()
                    .map(|e| EnlaceMlo {
                        id: e.id,
                        mac: e.red.bssid,
                        rsne: e.red.seguridad.rsne_crudo.clone(),
                        rsnxe: e.red.seguridad.rsnxe_crudo.clone(),
                    })
                    .collect(),
            )
        } else {
            (Vec::new(), Vec::new())
        };
        Some(Config {
            propia: self.mac_de(ESTACION),
            punto: u.punto(),
            seguridad: u.seg,
            pmk: u.pmk.clone(),
            rsne_propio: u.rsne.clone(),
            rsnxe_propio: u.rsnxe.clone(),
            rsne_punto: if u.seg.wpa1 { s.wpa_crudo.clone() } else { s.rsne_crudo.clone() },
            rsnxe_punto: s.rsnxe_crudo.clone(),
            ft: None,
            mde: Vec::new(),
            fte: Vec::new(),
            enlaces_propios: propios,
            enlaces_punto: del_punto,
        })
    }

    /// Prepara el saludo con la PMK que haya. Con FT deriva su jerarquía.
    fn hacer_suplicante(&mut self, elementos: &[u8]) -> Result<(), String> {
        let propia = self.mac_de(ESTACION);
        let u = self.union.as_ref().ok_or("la conexión desapareció")?;
        let (akm, pareja) = u.seg.akm.zip(u.seg.pareja).ok_or("la red no lleva claves")?;
        let mut config = self.config_sin_ft().ok_or("la conexión desapareció")?;
        let mut jerarquia = None;
        if akm.es_ft() {
            let mic = Forma::de(akm, pareja, u.pmk.len()).mic;
            let f = Fte::leer(elementos, mic).ok_or("el punto no mandó su elemento de cambio rápido")?;
            let (mdid, _) = u.enlaces[0].red.movilidad().ok_or("la red dejó de anunciar su dominio")?;
            let r1kh = f.r1kh.ok_or("el punto no dijo quién guarda la clave del cambio rápido")?;
            let j = Jerarquia::nueva(akm, &u.pmk, &u.ssid, mdid, &f.r0kh, &r1kh, &propia).ok_or("no se pudo derivar la clave del cambio rápido")?;
            config = self.config(&j, elementos).ok_or("la conexión desapareció")?;
            jerarquia = Some(j);
        }
        let s = Suplicante::nuevo(config).ok_or("la red no lleva saludo de claves")?;
        if let Some(u) = &mut self.union {
            u.sup = Some(s);
            u.jerarquia = jerarquia;
        }
        Ok(())
    }

    fn empezar_claves(&mut self, elementos: &[u8], ahora: i64) {
        let Some(u) = &mut self.union else { return };
        u.paso = Paso::Claves;
        u.intentos = 0;
        // Lo que venga en la asociación hace falta también si antes hay que
        // identificarse.
        u.trama = elementos.to_vec();
        let falta = u.dot1x() && u.pmk.is_empty();
        u.plazo = ahora + if falta { 3 * SEGUNDO } else { CLAVES };
        self.avisar(aviso::ESTADO, 2);
        if !falta
            && let Err(e) = self.hacer_suplicante(elementos)
        {
            self.fallar(&e, Culpa::Punto, ahora);
        }
    }

    /// Llegó una trama 802.1X del punto.
    pub fn eapol_del_punto(&mut self, cuerpo: &[u8], ahora: i64) {
        let Some(u) = &mut self.union else { return };
        let Some(k) = self.otras.iter().position(|o| o.e.id == u.estacion) else { return };
        if self.otras[k].estado < EstadoEstacion::Asociada {
            return;
        }
        let Some(paquete) = eap::desenvolver(cuerpo) else {
            let acciones = u.sup.as_mut().map(|s| s.recibir(cuerpo)).unwrap_or_default();
            return self.hacer_acciones(k, acciones, ahora);
        };
        if !u.dot1x() {
            return;
        }
        if u.par.is_none() {
            // El punto no reconoció la clave guardada, o quiere identificar otra vez.
            if u.de_pmksa && !u.conectada() {
                if let Some(n) = u.pmkid.take() {
                    self.pmksa.olvidar(&n);
                }
                u.de_pmksa = false;
                u.pmk.clear();
                u.sup = None;
            }
            match de_empresa(&u.perfil) {
                Ok(c) => u.par = Some(Par::nuevo(Arc::new(c))),
                Err(e) => return self.fallar(&e, Culpa::Secreto, ahora),
            }
            if !u.conectada() {
                u.plazo = ahora + IDENTIFICAR;
            }
        }
        let Some(par) = &mut u.par else { return };
        match par.recibir(paquete) {
            PasoEap::Nada => {}
            PasoEap::Responder(r) => self.mandar_eapol(k, &eap::envolver(&r), ahora),
            PasoEap::Bien(msk) => {
                u.par = None;
                let Some(akm) = u.seg.akm else { return };
                let Some(pmk) = pmk_de_msk(akm, &msk) else {
                    return self.fallar("la identificación no dio la clave que hace falta", Culpa::Punto, ahora);
                };
                u.pmk = pmk;
                u.pmkid = None;
                if !u.conectada() {
                    u.plazo = ahora + CLAVES;
                }
                let elementos = u.trama.clone();
                if let Err(e) = self.hacer_suplicante(&elementos) {
                    self.fallar(&e, Culpa::Punto, ahora);
                }
            }
            PasoEap::Fallo(t) => {
                let t = match par.huella() {
                    Some(h) if u.perfil.empresa.raices.is_empty() && u.perfil.empresa.huella.is_empty() => {
                        format!("no se dijo cómo comprobar al servidor: el que contestó tiene un certificado con la huella {}; si es el de la red, hay que ponerla en el perfil ({})", hexadecimal(&h), t)
                    }
                    Some(h) => format!("{} (certificado del servidor {})", t, hexadecimal(&h)),
                    None => t,
                };
                self.fallar(&t, Culpa::Secreto, ahora);
            }
        }
    }

    fn hacer_acciones(&mut self, k: usize, acciones: Vec<Accion>, ahora: i64) {
        let Some(id) = self.otras.get(k).map(|o| o.e.id) else { return };
        for a in acciones {
            let r = match a {
                Accion::Enviar(t) => {
                    if let Some(u) = &mut self.union {
                        u.contestado = true;
                    }
                    self.mandar_eapol(k, &t, ahora);
                    Ok(())
                }
                Accion::PonerPareja { cifrado, clave } => self.poner_pareja(k, cifrado, &clave),
                Accion::PonerGrupo { cifrado, clave } => self.poner_grupo(ESTACION, cifrado, &clave),
                Accion::Lista => {
                    self.lista(k, ahora);
                    Ok(())
                }
                Accion::Fallo(f) => {
                    let texto = f.texto();
                    let _ = self.mandar_despedida(gestion::DESAUTENTICACION, f.motivo());
                    Err(String::from(texto))
                }
            };
            if let Err(e) = r {
                return self.fallar(&e, Culpa::Punto, ahora);
            }
            if self.indice_de(id) != Some(k) {
                return;
            }
        }
    }

    /// Ya hay claves (o no hacen falta): pasan los datos.
    fn lista(&mut self, k: usize, ahora: i64) {
        if self.union.as_ref().is_none_or(|u| u.conectada()) {
            return;
        }
        let r = if self.firmware() {
            let mac = self.otras[k].e.mac;
            self.otras[k].estado = EstadoEstacion::Autorizada;
            match self.chip.autorizar(ESTACION, mac, true) {
                Err(f) if f.causa != Causa::NoSoportado => Err(format!("abrir el paso de los datos: {}", f)),
                _ => Ok(()),
            }
        } else {
            self.estado_de(k, EstadoEstacion::Autorizada)
        };
        if let Err(e) = r {
            return self.fallar(&e, Culpa::Punto, ahora);
        }
        self.guardar_pmksa(ahora);
        self.ya_conectada(k, ahora);
    }

    fn guardar_pmksa(&mut self, ahora: i64) {
        let propia = self.mac_de(ESTACION);
        let Some(u) = &self.union else { return };
        let Some(akm) = u.seg.akm.filter(|a| a.es_sae() || a.es_dot1x() || *a == Akm::Owe) else { return };
        let nombre = u.sup.as_ref().and_then(|s| s.pmkid_192()).or(u.pmkid).or_else(|| pmkid(akm, &u.pmk, &u.punto(), &propia));
        let Some(nombre) = nombre.filter(|_| !u.pmk.is_empty()) else { return };
        let p = Pmksa { ssid: u.ssid.clone(), punto: u.punto(), propia, akm, pmkid: nombre, pmk: u.pmk.clone(), hasta: ahora + VIDA_NS };
        self.pmksa.guardar(p);
        if self.firmware() {
            let (punto, pmk) = (u.punto(), u.pmk.clone());
            let _ = self.chip.pmksa(ESTACION, punto, nombre, Some(&pmk));
        }
    }

    // --- El tiempo de la conexión ---------------------------------------------------------------------------

    pub fn revisar_conexion(&mut self, ahora: i64) {
        let Some(u) = &mut self.union else {
            if ahora >= self.proximo_intento {
                self.decidir(ahora);
            }
            return;
        };
        if u.conectada() {
            return self.revisar_estancia(ahora);
        }
        if u.plazo == 0 || ahora < u.plazo {
            return;
        }
        match u.paso {
            Paso::Canal => self.canal_listo(ahora),
            Paso::Autenticando | Paso::Asociando => {
                if u.intentos < 3 {
                    u.intentos += 1;
                    let espera = match u.paso {
                        Paso::Asociando => ASOCIAR,
                        _ if u.sae.is_some() => AUTENTICAR_SAE,
                        _ => AUTENTICAR,
                    };
                    u.plazo = ahora + espera;
                    let t = u.trama.clone();
                    return self.mandar_a_la_union(t);
                }
                let que = if u.paso == Paso::Asociando { "el punto no contestó a la asociación" } else { "el punto no contestó a la autenticación" };
                self.fallar(que, Culpa::Punto, ahora);
            }
            Paso::Esperando => {
                let t = u.trama.clone();
                self.mandar_y_esperar(t, Paso::Asociando, ASOCIAR, ahora);
            }
            Paso::Firmware => {
                if u.sae.is_some() && u.intentos < 3 {
                    u.intentos += 1;
                    u.plazo = ahora + AUTENTICAR_SAE;
                    let t = u.trama.clone();
                    return self.mandar_a_la_union(t);
                }
                self.fallar("el chip no terminó de conectarse", Culpa::Punto, ahora);
            }
            Paso::Claves => {
                if u.dot1x() && u.pmk.is_empty() && u.par.is_none() && u.intentos < 3 {
                    // El punto no preguntó quién es: se le pide que empiece.
                    u.intentos += 1;
                    u.plazo = ahora + 3 * SEGUNDO;
                    if let Some(k) = self.indice_de(self.union.as_ref().map_or(0, |u| u.estacion)) {
                        self.mandar_eapol(k, &eap::EMPEZAR, ahora);
                    }
                    return;
                }
                let (contestado, personal, en_eap) = (u.contestado, u.perfil.clase == Clase::Personal, u.par.is_some());
                if en_eap {
                    self.fallar("el servidor de identificación dejó de contestar", Culpa::Punto, ahora);
                } else if contestado && personal {
                    self.fallar("el punto no siguió con el saludo de claves: la contraseña no es correcta", Culpa::Sospecha, ahora);
                } else {
                    self.fallar("el punto no terminó el saludo de claves", Culpa::Punto, ahora);
                }
            }
            Paso::Conectada => {}
        }
    }

    // --- Terminar -------------------------------------------------------------------------------------------

    fn mandar_despedida(&mut self, subtipo: u8, m: u16) -> bool {
        let Some(u) = &self.union else { return false };
        let b = u.bssid();
        let t = asociar::despedida(subtipo, &b, &u.enlaces[0].propia, &b, m);
        let k = self.indice_de(u.estacion);
        self.mandar_gestion(ESTACION, t, k, None)
    }

    /// Quita del chip todo lo de la conexión y contesta lo que era.
    pub fn desarmar(&mut self, despedida: Option<u16>) -> Option<Union> {
        self.union.as_ref()?;
        if let Some(m) = despedida {
            if self.firmware() {
                let _ = self.chip.desconectar(ESTACION, m);
            } else if self.union.as_ref().is_some_and(|u| u.paso != Paso::Canal) {
                self.mandar_despedida(gestion::DESAUTENTICACION, m);
                self.chip.vaciar(ESTACION, false);
            }
        }
        if self.busqueda.as_ref().is_some_and(|b| b.fuera) {
            self.busqueda = None;
            self.chip.recorriendo(ESTACION, false);
        }
        let u = self.union.take()?;
        self.quitar_estacion(u.estacion);
        self.quitar_grupos(ESTACION);
        if !self.firmware() {
            for e in &u.enlaces {
                let _ = self.chip.configurar_enlace(ESTACION, &Enlace { id: e.id, mac: e.propia, ..Enlace::default() }, cambio::BSSID | cambio::ASOCIADO);
                let _ = self.chip.ligar_contexto(ESTACION, e.id, None);
                let _ = self.chip.quitar_contexto(e.contexto);
            }
        }
        Some(u)
    }

    /// No se pudo entrar.
    pub fn fallar(&mut self, texto: &str, culpa: Culpa, ahora: i64) {
        let (ssid, id, bssid, conectada) = match &self.union {
            Some(u) => (u.ssid.clone(), u.id, u.bssid(), u.conectada()),
            None => {
                // No llegó ni a empezar.
                self.fallo = String::from(texto);
                self.proximo_intento = ahora + 5 * SEGUNDO;
                if self.bocas[0].enlace.0 {
                    self.bocas[0].poner_enlace(false, 0);
                }
                self.anotar(format!("no se pudo conectar: {}", texto));
                return self.avisar(aviso::ESTADO, 0);
            }
        };
        self.desarmar(Some(motivo::SE_VA));
        let t = format!("«{}» por {}: {}", String::from_utf8_lossy(&ssid), red::cliente::texto_mac(&bssid), texto);
        self.anotar(format!("no se pudo conectar: {}", t));
        self.fallo = t.clone();
        if self.bocas[0].enlace.0 || conectada {
            self.bocas[0].poner_enlace(false, 0);
        }
        let veces = match self.vedados.iter_mut().find(|v| v.0 == bssid) {
            Some(v) => {
                v.2 = v.2.saturating_add(1);
                v.2
            }
            None => {
                self.vedados.push((bssid, 0, 1));
                1
            }
        };
        let hasta = ahora + (10 * SEGUNDO << veces.saturating_sub(1).min(5));
        if let Some(v) = self.vedados.iter_mut().find(|v| v.0 == bssid) {
            v.1 = hasta;
        }
        let secreto = culpa == Culpa::Secreto || (culpa == Culpa::Sospecha && (veces >= 3 || matches!(self.meta, Meta::Una { .. })));
        if secreto {
            // No se insiste con un secreto malo: hay puntos que bloquean por eso.
            let mut g = self.guardadas.borrow_mut();
            if let Some(g) = g.de_mut(id) {
                g.fallo = t;
            }
            let r = g.escribir();
            drop(g);
            if let Err(e) = r {
                self.quejarse("guardar que la red falló", e);
            }
            self.vedados.retain(|v| v.0 != bssid);
            if matches!(self.meta, Meta::Una { .. }) {
                self.meta = Meta::Sola;
            }
            self.avisar(aviso::GUARDADAS, id);
        }
        self.proximo_intento = ahora + SEGUNDO;
        self.avisar(aviso::ESTADO, 0);
    }

    /// Se perdió una conexión que funcionaba: se busca volver enseguida.
    pub fn perder(&mut self, texto: &str, ahora: i64) {
        let Some(u) = self.desarmar(None) else { return };
        let t = format!("se perdió «{}»: {}", String::from_utf8_lossy(&u.ssid), texto);
        self.vedados.retain(|v| v.0 != u.bssid());
        self.vedados.push((u.bssid(), ahora + 2 * SEGUNDO, 0));
        self.anotar(t.clone());
        self.fallo = t;
        self.bocas[0].poner_enlace(false, 0);
        self.espera_busqueda = 0;
        self.proxima_busqueda = 0;
        self.proximo_intento = ahora;
        self.avisar(aviso::ESTADO, 0);
    }

    /// Se suelta a propósito.
    pub fn soltar_conexion(&mut self, despedida: Option<u16>, porque: &str) {
        let Some(u) = self.desarmar(despedida) else { return };
        self.anotar(format!("se soltó «{}»: {}", String::from_utf8_lossy(&u.ssid), porque));
        self.bocas[0].poner_enlace(false, 0);
        self.fallo.clear();
        self.avisar(aviso::ESTADO, 0);
    }
}
