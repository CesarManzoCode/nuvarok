//! El punto de acceso propio: elegir su canal, oír si hay radares, dejar entrar a
//! las estaciones con WPA2 o WPA3, guardarles lo que llegue mientras duermen y
//! cambiar de canal si hace falta.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::wifi::{
    Acceso, Akm, Ancho, Banda, Canal, Cifrado, Edca, Enlace, Envio, ErrorTx, Estacion, EstadoEstacion, Formato, Interfaz, Mac, Modo, PuntoFirmware, Region,
    Seguridad, Trama, cambio, descarga, limite, sabe,
};
use wifi_80211::accion::{self, Accion as DeAccion};
use wifi_80211::asociar::{self, algoritmo, estado, leer_autenticacion, leer_sonda, motivo, motivo_de, texto_motivo};
use wifi_80211::capacidades::{Propias, aplicar_modo, cruzar, leer_tasas};
use wifi_80211::dfs::Paso as Radar;
use wifi_80211::elementos::{elemento, id as elem, poner_elemento};
use wifi_80211::punto::{Red, leer_peticion};
use wifi_80211::tasa::Control;
use wifi_80211::trama::{Cabecera, DATOS, DESDE_DS, DIFUSION, es_grupo, gestion, nula, numerar};
use wifi_80211::{canales, region, wmm};
use wifi_seguridad::autenticador::{Autenticador, ESPERA_MS, Fin};
use wifi_seguridad::derivar::psk;
use wifi_seguridad::llave::ClaveGrupo;
use wifi_seguridad::pmksa::{Memoria, Pmksa, VIDA_NS};
use wifi_seguridad::rsn::{Rsn, capacidad, escribir_rsnxe, extendida};
use wifi_seguridad::sae::{self, Compromiso, Fichas, Sae};
use wifi_seguridad::suplicante::Accion;
use wifi_seguridad::{Elementos, azar};

use crate::conexion::de_hexadecimal;
use crate::datos::Entrega;
use crate::protocolo::{EstacionUnida, EstadoPunto, PuntoAcceso, ancho_de, aviso, banda_de};
use crate::radio::{CONTEXTO_PUNTO, ESTACION, MS, Otra, PUNTO, Radio, SEGUNDO};

/// Sin oír a una estación este tiempo se le pregunta si sigue; al doble se quita.
const INACTIVA: i64 = 150 * SEGUNDO;
const RENOVAR_GRUPO: i64 = 3600 * SEGUNDO;
/// Balizas con el anuncio antes de cambiar de canal.
const CUENTA: u8 = 5;
/// Saludos SAE a la vez: desde los primeros se piden fichas, y nunca más de estos.
const CON_FICHA: usize = 5;
const MAX_SAES: usize = 32;
const VIDA_SAE: i64 = 10 * SEGUNDO;

struct Saludo {
    mac: Mac,
    sae: Sae,
    hasta: i64,
}

pub struct Punto {
    pub pedido: PuntoAcceso,
    pub red: Red,
    /// Ya manda balizas.
    pub activo: bool,
    /// Hasta cuándo se oye si hay radares (0: no hace falta).
    oyendo: i64,
    grupo: Vec<ClaveGrupo>,
    proximo_grupo: i64,
    psk: Vec<u8>,
    fichas: Option<Fichas>,
    saes: Vec<Saludo>,
    pmksa: Memoria,
    /// Las que pasaron la autenticación y todavía no se asocian: `true` por SAE.
    autenticadas: Vec<(Mac, bool, i64)>,
    /// Consultas (SA Query) sin contestar: estación, número y cuándo se mandó.
    consultas: Vec<(u16, [u8; 2], i64)>,
    /// El canal al que se va, y cuándo a más tardar.
    yendo: Option<(Canal, i64)>,
}

impl Drop for Punto {
    fn drop(&mut self) {
        cripto::borrar(&mut self.psk);
        cripto::borrar(&mut self.pedido.contrasena);
    }
}

fn entero(elementos: &[u8], id: u8) -> Vec<u8> {
    Elementos(elementos).find(|e| e.0 == id).map(|e| e.2.to_vec()).unwrap_or_default()
}

/// Los elementos de seguridad de la red que se ofrece.
fn seguridad_de(p: &PuntoAcceso) -> Vec<u8> {
    if p.contrasena.is_empty() {
        return Vec::new();
    }
    let akms = match p.seguridad {
        1 => alloc::vec![Akm::Psk],
        2 => alloc::vec![Akm::Sae],
        _ => alloc::vec![Akm::Psk, Akm::Sae],
    };
    let con_sae = akms.contains(&Akm::Sae);
    let exigida = if akms.len() == 1 && con_sae { capacidad::GESTION_EXIGIDA } else { 0 };
    let r = Rsn {
        wpa1: false,
        grupo: Some(Cifrado::Ccmp128),
        parejas: alloc::vec![Cifrado::Ccmp128],
        akms,
        capacidades: capacidad::GESTION_PROTEGIDA | exigida,
        pmkids: Vec::new(),
        gestion_grupo: Some(Cifrado::BipCmac128),
    };
    let mut e = r.escribir();
    if con_sae {
        e.extend_from_slice(&escribir_rsnxe(extendida::SAE_H2E));
    }
    e
}

/// Claves de grupo nuevas; `otras` alterna los índices para que las viejas sigan
/// valiendo mientras se reparten.
fn claves_de_grupo(otras: bool) -> Option<Vec<ClaveGrupo>> {
    let n = u8::from(otras);
    let una = |indice: u8| -> Option<ClaveGrupo> { Some(ClaveGrupo { enlace: 0, indice, clave: azar::<16>()?.to_vec(), rsc: 0, transmite: true }) };
    Some(alloc::vec![una(1 + n)?, una(4 + n)?])
}

impl Radio {
    // --- Poner y quitar -------------------------------------------------------------------------------

    pub fn poner_punto(&mut self, pedido: PuntoAcceso, ahora: i64) -> Result<(), String> {
        if !self.sabe(sabe::PUNTO_ACCESO) {
            return Err(String::from("esta tarjeta no sabe ser punto de acceso"));
        }
        if !self.encendida {
            return Err(String::from("la radio está apagada"));
        }
        if self.monitor.is_some() {
            return Err(String::from("la tarjeta está en modo monitor"));
        }
        if pedido.ssid.is_empty() || pedido.ssid.len() > 32 {
            return Err(String::from("el nombre de la red tiene que medir de 1 a 32 bytes"));
        }
        let clave = match (pedido.contrasena.len(), pedido.seguridad) {
            (0, _) => Vec::new(),
            (1..=128, 2) => Vec::new(),
            (64, _) => de_hexadecimal(&pedido.contrasena).ok_or("la clave de 64 letras tiene que ser hexadecimal")?,
            _ => psk(&pedido.contrasena, &pedido.ssid).ok_or("la contraseña tiene que medir de 8 a 63 letras")?.to_vec(),
        };
        let juntas = self.combinacion(1, 1);
        if juntas.is_none() && self.union.is_some() {
            return Err(String::from("esta tarjeta no puede ser punto de acceso y estar conectada a la vez: hay que desconectarla primero"));
        }
        if self.union.as_ref().is_some_and(|u| !u.conectada()) {
            return Err(String::from("se está conectando; se puede poner el punto de acceso al terminar"));
        }
        self.quitar_punto();
        // Una búsqueda por software cambia de canal, y el punto no puede.
        if !self.hace(descarga::BUSQUEDA) && self.busqueda.is_some() {
            self.fin_busqueda(true, ahora);
        }
        let atado = self.union.as_ref().filter(|_| juntas.is_none_or(|c| c < 2)).map(|u| u.enlaces[0].canal);
        let canal = self.canal_del_punto(&pedido, atado, ahora)?;
        let mut mac = self.mac;
        if juntas.is_some() {
            // La de fábrica es de la conexión.
            mac[0] |= 2;
            mac[5] ^= 0x40;
        } else {
            self.quitar_interfaz(ESTACION);
        }
        self.poner_interfaz(Interfaz { id: PUNTO, modo: Modo::PuntoAcceso, mac, multienlace: false })?;
        let red = Red {
            interfaz: PUNTO,
            ssid: pedido.ssid.clone(),
            oculto: pedido.oculta,
            bssid: mac,
            canal,
            region: self.region.clone(),
            intervalo: 100,
            dtim: 2,
            propias: self.banda(canal.banda).map(|b| Propias::de(b, &canal, true)).unwrap_or_default(),
            seguridad: seguridad_de(&pedido),
            uapsd: !self.firmware(),
            con_b: false,
            sin_ht: false,
            color: azar::<1>().map_or(1, |b| 1 + b[0] % 63),
        };
        self.punto = Some(Punto {
            pedido,
            red,
            activo: false,
            oyendo: 0,
            grupo: Vec::new(),
            proximo_grupo: 0,
            psk: clave,
            fichas: Fichas::nuevas(),
            saes: Vec::new(),
            pmksa: Memoria::nueva(),
            autenticadas: Vec::new(),
            consultas: Vec::new(),
            yendo: None,
        });
        if let Err(e) = self.abrir_punto(ahora) {
            self.quitar_punto();
            return Err(e);
        }
        Ok(())
    }

    /// El canal pedido, el de la conexión si solo cabe uno, o el más libre.
    fn canal_del_punto(&mut self, p: &PuntoAcceso, atado: Option<Canal>, ahora: i64) -> Result<Canal, String> {
        let vigila = self.hace(descarga::RADAR);
        let ancho_radar = self.caps.radar_ancho_max;
        let sirve = |region: &Region, c: &Canal| {
            region::admite(region, c, true) && (!region::con_radar(region, c) || (vigila && ancho_radar.is_none_or(|a| c.ancho.mhz() <= a.mhz())))
        };
        let negado = |region: &Region, c: &Canal| {
            if !vigila && region::admite(region, c, true) && region::con_radar(region, c) {
                format!("el {} lo usan radares: para ofrecer una red ahí hay que vigilarlos, y esta tarjeta no sabe", c.texto())
            } else {
                format!("la región o la tarjeta no dejan ofrecer una red en el {}", c.texto())
            }
        };
        if let Some(c) = atado {
            if p.mhz != 0 && p.mhz != u32::from(c.primario) {
                return Err(format!("con la conexión en marcha esta tarjeta solo puede usar su canal, el {}", c.texto()));
            }
            return if sirve(&self.region, &c) { Ok(c) } else { Err(negado(&self.region, &c)) };
        }
        if p.mhz != 0 {
            let primario = u16::try_from(p.mhz).map_err(|_| "ese canal no existe")?;
            let ancho = ancho_de(if p.ancho == 0 { 20 } else { p.ancho }).ok_or("el ancho tiene que ser 20, 40, 80, 160 o 320 MHz")?;
            let c = canales::propio(primario, ancho).ok_or("ese canal no existe con ese ancho")?;
            if self.banda(c.banda).is_none() || !sirve(&self.region, &c) {
                return Err(negado(&self.region, &c));
            }
            return match self.radares.puede(&self.region, &c, ahora) {
                Radar::Vedado(h) => Err(format!("en el {} se vio un radar: no se puede usar en {} min", c.texto(), (h - ahora) / (60 * SEGUNDO) + 1)),
                _ => Ok(c),
            };
        }
        let pedida = banda_de(p.banda);
        let mut mejor: Option<(i32, Canal)> = None;
        for permitido in self.region.canales.clone() {
            let Some(banda) = Banda::de_mhz(permitido.mhz) else { continue };
            // En 2.4 GHz, solo los tres que no se pisan. En 6, si se pide.
            let vale = match banda {
                Banda::G2 => matches!(permitido.mhz, 2412 | 2437 | 2462),
                Banda::G5 => true,
                Banda::G6 => pedida == Some(Banda::G6),
            };
            if !vale || self.banda(banda).is_none() || pedida.is_some_and(|b| b != banda) || permitido.limites & limite::APAGADO != 0 {
                continue;
            }
            let anchos: &[Ancho] = if banda == Banda::G2 { &[Ancho::M20] } else { &[Ancho::M80, Ancho::M40, Ancho::M20] };
            let Some(c) = anchos.iter().filter_map(|a| canales::propio(permitido.mhz, *a)).find(|c| sirve(&self.region, c)) else { continue };
            let espera = match self.radares.puede(&self.region, &c, ahora) {
                Radar::Libre => 0,
                Radar::Oir(_) => 300,
                Radar::Vedado(_) => continue,
            };
            let trozos = c.de_20_mhz();
            let estorbo: i32 = self
                .tabla
                .redes
                .iter()
                .filter(|r| r.canal.de_20_mhz().iter().any(|m| trozos.iter().any(|t| t.abs_diff(*m) < 20)))
                .map(|r| (i32::from(r.senal) + 100).clamp(1, 100))
                .sum();
            let puntos = i32::from(c.ancho.mhz()) + if banda == Banda::G2 { 0 } else { 200 } - estorbo - espera;
            if mejor.is_none_or(|m| puntos > m.0) {
                mejor = Some((puntos, c));
            }
        }
        mejor.map(|m| m.1).ok_or_else(|| String::from("la región no deja ofrecer una red en ningún canal de esa banda: puede faltar decir el país"))
    }

    /// Pone el canal y empieza, u oye antes si puede haber radares.
    fn abrir_punto(&mut self, ahora: i64) -> Result<(), String> {
        let Some(p) = &mut self.punto else { return Ok(()) };
        let canal = p.red.canal;
        self.chip.poner_contexto(CONTEXTO_PUNTO, &canal).map_err(|f| format!("poner el {}: {}", canal.texto(), f))?;
        self.chip.ligar_contexto(PUNTO, 0, Some(CONTEXTO_PUNTO)).map_err(|f| format!("usar el {}: {}", canal.texto(), f))?;
        match self.radares.puede(&self.region, &canal, ahora) {
            Radar::Libre => self.empezar_punto(ahora),
            Radar::Oir(ms) => {
                p.oyendo = ahora + i64::from(ms) * MS + 5 * SEGUNDO;
                self.chip.buscar_radar(PUNTO, &canal, ms).map_err(|f| format!("oír si hay radares: {}", f))?;
                self.anotar(format!("oyendo {} s si hay radares en el {} antes de ofrecer la red", ms / 1000, canal.texto()));
                self.avisar(aviso::PUNTO, 0);
                Ok(())
            }
            Radar::Vedado(_) => Err(format!("en el {} se vio un radar hace menos de media hora", canal.texto())),
        }
    }

    fn enlace_del_punto(&self) -> Option<Enlace> {
        let r = &self.punto.as_ref()?.red;
        Some(Enlace {
            id: 0,
            mac: r.bssid,
            bssid: r.bssid,
            ssid: r.ssid.clone(),
            ssid_oculto: r.oculto,
            intervalo: r.intervalo,
            dtim: r.dtim,
            tasas_basicas: r.basicas(),
            preambulo_corto: !r.con_b,
            ranura_corta: true,
            proteger_erp: r.con_b,
            modo_ht: r.modo_ht(),
            wmm: true,
            edca: Edca::POR_OMISION,
            color: r.color,
            operacion_he: if r.propias.he.is_some() { r.operacion_he() } else { Vec::new() },
            operacion_eht: if r.propias.eht.is_some() { r.operacion_eht() } else { Vec::new() },
            potencia: region::potencia(&self.region, &r.canal),
            ..Enlace::default()
        })
    }

    fn empezar_punto(&mut self, ahora: i64) -> Result<(), String> {
        let Some(e) = self.enlace_del_punto() else { return Ok(()) };
        let nombre = format!("{}-ap", self.nombre);
        let mtu = self.caps.mtu_maximo.clamp(1280, 1500);
        let firmware = self.firmware();
        let Some(p) = &mut self.punto else { return Ok(()) };
        p.oyendo = 0;
        let (mac, canal, cifra) = (p.red.bssid, p.red.canal, !p.red.seguridad.is_empty());
        let baliza = p.red.baliza(None);
        if firmware {
            let seguridad = if cifra {
                let akm = if p.pedido.seguridad == 2 { Akm::Sae } else { Akm::Psk };
                Seguridad {
                    akm: Some(akm),
                    pareja: Some(Cifrado::Ccmp128),
                    grupo: Some(Cifrado::Ccmp128),
                    gestion_grupo: Some(Cifrado::BipCmac128),
                    wpa1: false,
                    gestion_protegida: true,
                    gestion_exigida: akm == Akm::Sae,
                }
            } else {
                Seguridad::default()
            };
            let que = PuntoFirmware {
                baliza,
                ssid: p.red.ssid.clone(),
                oculto: p.red.oculto,
                canal,
                seguridad,
                pmk: p.psk.clone(),
                contrasena: p.pedido.contrasena.clone(),
            };
            self.chip.punto_firmware(PUNTO, Some(&que)).map_err(|f| format!("empezar el punto de acceso: {}", f))?;
        } else {
            self.configurar_enlace(PUNTO, &e, cambio::TODO)?;
            self.chip.fijar_baliza(PUNTO, 0, Some(&baliza)).map_err(|f| format!("poner la baliza: {}", f))?;
        }
        if let Some(p) = &mut self.punto {
            p.activo = true;
        }
        if cifra && !(firmware && self.hace(descarga::CUATRO_VIAS)) {
            self.renovar_grupo(ahora)?;
        }
        if self.bocas[1].quiere.is_none() {
            self.bocas[1].quiere = Some((nombre, mac, mtu));
        }
        self.bocas[1].poner_enlace(true, 0);
        self.anotar(format!("punto de acceso en marcha en el {}", canal.texto()));
        self.avisar(aviso::PUNTO, 1);
        Ok(())
    }

    pub fn quitar_punto(&mut self) {
        if self.punto.is_none() {
            return;
        }
        let activo = self.punto.as_ref().is_some_and(|p| p.activo);
        let suyas: Vec<u16> = self.otras.iter().filter(|o| o.e.interfaz == PUNTO).map(|o| o.e.id).collect();
        if activo && !suyas.is_empty() && !self.firmware() {
            let b = self.mac_de(PUNTO);
            self.mandar_gestion(PUNTO, asociar::despedida(gestion::DESAUTENTICACION, &DIFUSION, &b, &b, motivo::SE_VA), None, None);
            self.chip.vaciar(PUNTO, false);
        }
        for id in suyas {
            self.quitar_estacion(id);
        }
        self.quitar_grupos(PUNTO);
        let r = if !activo {
            Ok(())
        } else if self.firmware() {
            self.chip.punto_firmware(PUNTO, None)
        } else {
            self.chip.fijar_baliza(PUNTO, 0, None)
        };
        if let Err(f) = r {
            self.quejarse("quitar el punto de acceso", f);
        }
        let _ = self.chip.ligar_contexto(PUNTO, 0, None);
        let _ = self.chip.quitar_contexto(CONTEXTO_PUNTO);
        self.quitar_interfaz(PUNTO);
        self.punto = None;
        // Soltarla la quita de `red`.
        self.bocas[1] = Default::default();
        self.proximo_intento = 0;
        self.anotar(String::from("punto de acceso quitado"));
        self.avisar(aviso::PUNTO, 0);
    }

    fn renovar_grupo(&mut self, ahora: i64) -> Result<(), String> {
        let Some(p) = &mut self.punto else { return Ok(()) };
        let otras = p.grupo.first().is_some_and(|g| g.indice == 1);
        let nuevas = claves_de_grupo(otras).ok_or("el sistema no da azar para las claves del grupo")?;
        p.grupo = nuevas.clone();
        p.proximo_grupo = ahora + RENOVAR_GRUPO;
        for g in &nuevas {
            let c = if g.indice < 4 { Cifrado::Ccmp128 } else { Cifrado::BipCmac128 };
            self.poner_grupo(PUNTO, c, g)?;
        }
        for k in 0..self.otras.len() {
            if let Some(a) = &mut self.otras[k].cliente.autenticador
                && let Some(t) = a.cambiar_grupo(nuevas.clone())
            {
                self.otras[k].cliente.repetir = ahora + ESPERA_MS as i64 * MS;
                self.mandar_eapol(k, &t, ahora);
            }
        }
        Ok(())
    }

    /// Vuelve a poner la baliza si cambió la protección que hace falta.
    fn revisar_proteccion(&mut self) {
        let firmware = self.firmware();
        let Some(p) = &mut self.punto else { return };
        let suyas = || self.otras.iter().filter(|o| o.e.interfaz == PUNTO).filter_map(|o| o.e.enlaces.first());
        // Solo las cuatro de 802.11b: no oyen las OFDM.
        let con_b = p.red.canal.banda == Banda::G2 && suyas().any(|e| e.tasas & !0x000f == 0);
        let sin_ht = suyas().any(|e| e.ht.is_none() && e.he.is_none());
        if (con_b, sin_ht) == (p.red.con_b, p.red.sin_ht) || !p.activo {
            return;
        }
        (p.red.con_b, p.red.sin_ht) = (con_b, sin_ht);
        if firmware || p.yendo.is_some() {
            return;
        }
        let baliza = p.red.baliza(None);
        if let Err(f) = self.chip.fijar_baliza(PUNTO, 0, Some(&baliza)) {
            self.quejarse("cambiar la baliza", f);
        }
        if let Some(e) = self.enlace_del_punto()
            && let Err(e) = self.configurar_enlace(PUNTO, &e, cambio::ERP | cambio::HT)
        {
            self.quejarse("cambiar la protección del punto de acceso", e);
        }
    }

    // --- Tiempo ------------------------------------------------------------------------------------------

    pub fn revisar_punto(&mut self, ahora: i64) {
        let Some(p) = &mut self.punto else { return };
        p.saes.retain(|s| s.hasta > ahora);
        p.autenticadas.retain(|a| a.2 > ahora);
        let oyo = p.oyendo != 0 && ahora >= p.oyendo;
        let llego = p.yendo.is_some_and(|y| ahora >= y.1);
        let renovar = p.activo && !p.grupo.is_empty() && ahora >= p.proximo_grupo;
        if oyo {
            self.anotar(String::from("el chip no dijo si hay radares: no se puede ofrecer la red en ese canal"));
            return self.quitar_punto();
        }
        if llego {
            self.canal_cambiado(ahora);
        }
        if renovar && let Err(e) = self.renovar_grupo(ahora) {
            self.quejarse("renovar las claves del grupo", e);
        }
        let ids: Vec<u16> = self.otras.iter().filter(|o| o.e.interfaz == PUNTO).map(|o| o.e.id).collect();
        for id in ids {
            if let Some(k) = self.indice_de(id) {
                self.revisar_cliente(k, ahora);
            }
        }
    }

    fn revisar_cliente(&mut self, k: usize, ahora: i64) {
        let firmware = self.firmware();
        let o = &mut self.otras[k];
        let id = o.e.id;
        let aid = o.e.aid;
        if o.cliente.repetir != 0 && ahora >= o.cliente.repetir {
            o.cliente.repetir = 0;
            let mala = o.cliente.autenticador.as_ref().is_some_and(|a| a.clave_mala());
            match o.cliente.autenticador.as_mut().map(|a| a.vencer()) {
                Some(Ok(Some(t))) => {
                    o.cliente.repetir = ahora + ESPERA_MS as i64 * MS;
                    self.mandar_eapol(k, &t, ahora);
                }
                Some(Err(_)) => {
                    let porque = if mala { "su contraseña no es la de la red" } else { "no contestó el saludo de claves" };
                    return self.echar(id, motivo::CUATRO_VIAS, porque);
                }
                _ => {}
            }
        }
        let o = &mut self.otras[k];
        if o.cliente.guardadas.vencer(ahora) {
            self.poner_tim(aid, false);
        }
        // Las inactivas de un punto del firmware las cuenta él.
        if firmware {
            return;
        }
        let o = &mut self.otras[k];
        let callada = ahora.saturating_sub(o.ultima);
        if callada > 2 * INACTIVA {
            self.echar(id, motivo::INACTIVA, "dejó de contestar");
        } else if callada > INACTIVA && !o.cliente.preguntada {
            o.cliente.preguntada = true;
            self.mandar_nula(k, false);
        }
    }

    // --- Dormidas ----------------------------------------------------------------------------------------

    pub fn poner_tim(&mut self, aid: u16, hay: bool) {
        if let Err(f) = self.chip.fijar_tim(PUNTO, aid, hay) {
            self.quejarse("avisar que hay tramas guardadas", f);
        }
    }

    /// Una nula del punto; `fin` cierra un periodo de U-APSD o de `PS-Poll`.
    fn mandar_nula(&mut self, k: usize, fin: bool) {
        let b = self.mac_de(PUNTO);
        let e = &self.otras[k].e;
        let (mac, id) = (e.mac, e.id);
        let mut t = nula(&mac, &b, false, (fin && e.wmm).then_some(6));
        t[1] = DESDE_DS;
        t[16..22].copy_from_slice(&b);
        if fin && let Some(q) = t.get_mut(24) {
            // Fin del periodo de servicio (EOSP).
            *q |= 0x10;
        }
        if !self.hace(descarga::NUMERA) {
            let n = self.numero();
            numerar(&mut t, n, 0);
        }
        let datos = crate::llavero::con_hueco(&[&t], usize::from(self.caps.hueco));
        let mut e = Envio::nuevo(&datos, Formato::Dot11, PUNTO);
        e.estacion = Some(id);
        e.acceso = Acceso::Voz;
        e.a_dormida = fin;
        e.fin_de_servicio = fin;
        match self.chip.transmitir(&e) {
            Ok(()) => {}
            // Hay chips que no toman nulas: el fin del periodo lo pone su firmware, y
            // para ver si alguien sigue ahí sirve cualquier trama que tenga que acusar.
            Err(ErrorTx::NoSoportado) if fin => {}
            Err(ErrorTx::NoSoportado) => {
                let n = self.dialogo();
                self.mandar_accion(k, &accion::consulta(true, [n, 0]));
            }
            Err(x) => self.no_salio("una trama nula del punto de acceso", x),
        }
    }

    pub fn se_durmio(&mut self, k: usize, dormida: bool, ahora: i64) {
        let o = &mut self.otras[k];
        if o.cliente.duerme == dormida || o.e.interfaz != PUNTO {
            return;
        }
        o.cliente.duerme = dormida;
        let (id, aid) = (o.e.id, o.e.aid);
        if dormida {
            // Lo que esperaba lugar pasa a esperar a que despierte.
            let mut hay = false;
            for c in self.colas.iter_mut().rev() {
                for p in core::mem::take(c) {
                    if p.estacion == id {
                        hay |= self.otras[k].cliente.guardadas.poner(p.eth, ahora);
                    } else {
                        c.push_back(p);
                    }
                }
            }
            if hay {
                self.poner_tim(aid, true);
            }
            return;
        }
        let mut hubo = false;
        while let Some(eth) = self.otras[k].cliente.guardadas.sacar() {
            hubo = true;
            self.encolar(k, eth, ahora);
        }
        if hubo {
            self.poner_tim(aid, false);
            self.vaciar_colas(ahora);
        }
    }

    /// Mira en cada trama de una estación si se duerme o si pide lo guardado.
    pub fn mirar_sueno(&mut self, k: usize, c: &Cabecera, ahora: i64) {
        if self.avisa_sueno {
            return;
        }
        self.se_durmio(k, c.duerme(), ahora);
        let dispara = c.duerme() && c.tipo == DATOS && c.tid().is_some_and(|t| self.otras[k].e.uapsd & wifi_80211::ahorro::bit_uapsd(Acceso::de_tid(t)) != 0);
        if dispara {
            self.dar_guardadas(k, true, ahora);
        }
    }

    /// Le da lo guardado: una trama por `PS-Poll`, o un periodo de U-APSD.
    pub fn dar_guardadas(&mut self, k: usize, uapsd: bool, ahora: i64) {
        let o = &mut self.otras[k];
        if !o.autorizada() {
            return;
        }
        let aid = o.e.aid;
        let cuantas = match (uapsd, o.e.por_servicio) {
            (false, _) => 1,
            (true, 0) => usize::MAX,
            (true, n) => usize::from(n),
        };
        let mut lote = Vec::new();
        while lote.len() < cuantas
            && let Some(t) = o.cliente.guardadas.sacar()
        {
            lote.push(t);
        }
        let vacia = o.cliente.guardadas.vacia();
        if lote.is_empty() {
            return self.mandar_nula(k, true);
        }
        let ultima = lote.len() - 1;
        for (n, eth) in lote.into_iter().enumerate() {
            let tid = wifi_80211::trama::prioridad(&eth);
            let como = Entrega { a_dormida: true, quedan: !vacia || n < ultima, fin: uapsd && n == ultima };
            if let Err(e) = self.mandar_datos(k, &[eth], tid, como, ahora) {
                self.no_salio("una trama guardada", e);
            }
        }
        if vacia {
            self.poner_tim(aid, false);
        }
    }

    // --- Entrar y salir -----------------------------------------------------------------------------------

    pub fn echar(&mut self, id: u16, m: u16, porque: &str) {
        let Some(k) = self.indice_de(id) else { return };
        let mac = self.otras[k].e.mac;
        if self.firmware() {
            if let Err(f) = self.chip.expulsar(PUNTO, mac, m) {
                self.quejarse("expulsar a una estación", f);
            }
        } else {
            let b = self.mac_de(PUNTO);
            self.mandar_gestion(PUNTO, asociar::despedida(gestion::DESAUTENTICACION, &mac, &b, &b, m), Some(k), None);
        }
        self.salio(id, porque);
    }

    fn salio(&mut self, id: u16, porque: &str) {
        let Some(k) = self.indice_de(id) else { return };
        let (mac, aid) = (self.otras[k].e.mac, self.otras[k].e.aid);
        let guardaba = !self.otras[k].cliente.guardadas.vacia();
        self.quitar_estacion(id);
        if guardaba {
            self.poner_tim(aid, false);
        }
        if let Some(p) = &mut self.punto {
            p.consultas.retain(|c| c.0 != id);
        }
        self.anotar(format!("salió la estación {}: {}", red::cliente::texto_mac(&mac), porque));
        self.revisar_proteccion();
        self.avisar(aviso::PUNTO, 0);
    }

    /// Mandó datos sin estar asociada: se le dice, para que vuelva a entrar.
    pub fn desconocida(&mut self, c: &Cabecera) {
        let b = self.mac_de(PUNTO);
        if self.punto.as_ref().is_some_and(|p| p.activo) && c.a1 == b && !es_grupo(&c.a2) && !self.firmware() {
            self.mandar_gestion(PUNTO, asociar::despedida(gestion::DESAUTENTICACION, &c.a2, &b, &b, motivo::SIN_ASOCIAR), None, None);
        }
    }

    pub fn gestion_de_cliente(&mut self, k: Option<usize>, t: &Trama, c: &Cabecera, cuerpo: &[u8], probada: bool, ahora: i64) {
        let k = k.filter(|k| self.otras[*k].e.interfaz == PUNTO);
        let Some(p) = self.punto.as_ref().filter(|p| p.activo) else { return };
        if es_grupo(&c.a2) {
            return;
        }
        let exige = k.is_some_and(|k| self.otras[k].e.gestion_protegida && self.otras[k].clave.is_some());
        match c.subtipo {
            gestion::PETICION_SONDA => {
                let Some((ssid, _)) = leer_sonda(c, cuerpo) else { return };
                if ssid == p.red.ssid || (ssid.is_empty() && !p.red.oculto) {
                    let r = p.red.respuesta_sonda(&c.a2);
                    self.mandar_gestion(PUNTO, r, None, None);
                }
            }
            gestion::AUTENTICACION => self.quiere_autenticarse(&c.a2, cuerpo, ahora),
            gestion::PETICION_ASOCIACION | gestion::PETICION_REASOCIACION => {
                if let Some(k) = k
                    && exige
                    && !probada
                    && self.sigue_ahi(k, c, ahora)
                {
                    return;
                }
                self.quiere_entrar(c, cuerpo, t.senal, ahora);
            }
            gestion::DESAUTENTICACION | gestion::DISOCIACION => {
                if let Some(k) = k
                    && (!exige || probada)
                {
                    let id = self.otras[k].e.id;
                    self.salio(id, &texto_motivo(motivo_de(cuerpo)));
                }
            }
            gestion::ACCION | gestion::ACCION_SIN_ACUSE => {
                let Some(k) = k else { return };
                if exige && !probada && cuerpo.first().is_none_or(|b| !accion::sin_proteccion(*b)) {
                    return;
                }
                let canal = p.red.canal;
                if let Some(a) = accion::leer(cuerpo, &canal) {
                    self.accion_de_cliente(k, a, ahora);
                }
            }
            _ => {}
        }
    }

    /// Con la gestión protegida, una petición sin proteger puede ser de otro que se
    /// hace pasar por ella: se le pide volver y se le pregunta a la de verdad. `true`
    /// si todavía no hay que atenderla.
    fn sigue_ahi(&mut self, k: usize, c: &Cabecera, ahora: i64) -> bool {
        let id = self.otras[k].e.id;
        let Some(p) = &mut self.punto else { return true };
        if let Some(n) = p.consultas.iter().position(|q| q.0 == id) {
            if ahora - p.consultas[n].2 >= SEGUNDO {
                // No contestó: de verdad perdió la conexión.
                p.consultas.remove(n);
                return false;
            }
        } else if let Some(n) = azar::<2>() {
            p.consultas.push((id, n, ahora));
            self.mandar_accion(k, &accion::consulta(true, n));
        }
        let mut e = Vec::new();
        // Tipo 3: cuánto esperar para volver, en unidades de 1024 µs.
        let mut plazo = alloc::vec![3u8];
        plazo.extend_from_slice(&1000u32.to_le_bytes());
        poner_elemento(&mut e, elem::PLAZO, &plazo);
        self.contestar(&c.a2, c.subtipo == gestion::PETICION_REASOCIACION, estado::VUELVA, 0, &e);
        true
    }

    fn contestar(&mut self, a: &Mac, reasociacion: bool, est: u16, aid: u16, extra: &[u8]) {
        if let Some(t) = self.punto.as_ref().map(|p| p.red.respuesta(a, reasociacion, est, aid, extra)) {
            self.mandar_gestion(PUNTO, t, None, None);
        }
    }

    fn contestar_auth(&mut self, a: &Mac, alg: u16, paso: u16, est: u16, cuerpo: &[u8]) {
        let b = self.mac_de(PUNTO);
        self.mandar_gestion(PUNTO, asociar::autenticacion(a, &b, &b, alg, paso, est, cuerpo), None, None);
    }

    fn quiere_autenticarse(&mut self, mac: &Mac, cuerpo: &[u8], ahora: i64) {
        let Some(a) = leer_autenticacion(cuerpo) else { return };
        let Some(p) = &mut self.punto else { return };
        match (a.algoritmo, a.paso) {
            (algoritmo::ABIERTA, 1) => {
                // Con WPA3 también se entra así, si ya se tiene la clave de antes.
                p.autenticadas.retain(|x| x.0 != *mac);
                p.autenticadas.push((*mac, false, ahora + 10 * SEGUNDO));
                self.contestar_auth(mac, algoritmo::ABIERTA, 2, estado::BIEN, &[]);
            }
            (algoritmo::SAE, 1) if !p.pedido.contrasena.is_empty() && p.pedido.seguridad != 1 => {
                if matches!(a.estado, sae::estado::BIEN | sae::estado::HASH_A_ELEMENTO) {
                    self.compromiso_de(mac, a.estado == sae::estado::HASH_A_ELEMENTO, a.resto, ahora);
                }
            }
            (algoritmo::SAE, 2) => {
                let Some(n) = p.saes.iter().position(|s| s.mac == *mac) else { return };
                if a.estado != 0 || p.saes[n].sae.recibir_confirmacion(a.resto).is_err() {
                    p.saes.remove(n);
                    self.contestar_auth(mac, algoritmo::SAE, 2, sae::estado::FALLO, &[]);
                    return self.anotar(format!("{} no sabe la contraseña del punto de acceso", red::cliente::texto_mac(mac)));
                }
                let mut s = p.saes.remove(n);
                let (Some(mio), Some((pmk, pmkid))) = (s.sae.confirmar(), s.sae.resultado()) else { return };
                p.pmksa.guardar(Pmksa { ssid: p.red.ssid.clone(), punto: *mac, propia: p.red.bssid, akm: Akm::Sae, pmkid, pmk, hasta: ahora + VIDA_NS });
                p.autenticadas.retain(|x| x.0 != *mac);
                p.autenticadas.push((*mac, true, ahora + 10 * SEGUNDO));
                self.contestar_auth(mac, algoritmo::SAE, 2, 0, &mio);
            }
            _ => self.contestar_auth(mac, a.algoritmo, a.paso.wrapping_add(1), estado::ALGORITMO, &[]),
        }
    }

    fn compromiso_de(&mut self, mac: &Mac, h2e: bool, cuerpo: &[u8], ahora: i64) {
        let Some(p) = &mut self.punto else { return };
        let est = if h2e { sae::estado::HASH_A_ELEMENTO } else { sae::estado::BIEN };
        let c = match Compromiso::leer(cuerpo, h2e) {
            Ok(c) => c,
            Err(sae::ErrorSae::GrupoDesconocido) => {
                let grupo = cuerpo.get(..2).unwrap_or(&[0, 0]).to_vec();
                return self.contestar_auth(mac, algoritmo::SAE, 1, sae::estado::GRUPO_NO_ADMITIDO, &grupo);
            }
            Err(_) => return,
        };
        // Decir que se rechazó un grupo que sí se admite es querer bajarlo.
        if c.rechazados.iter().any(|g| sae::GRUPOS.contains(g)) {
            return self.contestar_auth(mac, algoritmo::SAE, 1, sae::estado::FALLO, &[]);
        }
        if c.identificador.is_some() {
            return self.contestar_auth(mac, algoritmo::SAE, 1, sae::estado::IDENTIFICADOR_DESCONOCIDO, &[]);
        }
        p.saes.retain(|s| s.mac != *mac);
        if p.saes.len() >= CON_FICHA
            && let Some(f) = &p.fichas
            && !f.vale(mac, c.ficha)
        {
            let pide = f.pedir(mac, c.grupo, h2e);
            return self.contestar_auth(mac, algoritmo::SAE, 1, sae::estado::PIDE_FICHA, &pide);
        }
        if p.saes.len() >= MAX_SAES {
            return;
        }
        let hecho = Sae::nuevo(&sae::Datos {
            akm: Akm::Sae,
            propia: p.red.bssid,
            otra: *mac,
            grupo: c.grupo,
            ssid: &p.red.ssid,
            contrasena: &p.pedido.contrasena,
            identificador: None,
            h2e,
            rechazados: Vec::new(),
        })
        .and_then(|mut s| s.recibir_compromiso(cuerpo).map(|()| s));
        match hecho {
            Ok(s) => {
                let mio = s.comprometer();
                p.saes.push(Saludo { mac: *mac, sae: s, hasta: ahora + VIDA_SAE });
                self.contestar_auth(mac, algoritmo::SAE, 1, est, &mio);
            }
            Err(e) => {
                self.anotar(format!("SAE con {}: {}", red::cliente::texto_mac(mac), e.texto()));
                self.contestar_auth(mac, algoritmo::SAE, 1, sae::estado::FALLO, &[]);
            }
        }
    }

    /// La seguridad que pide una estación y la clave con que entra.
    fn credencial_de(&mut self, mac: &Mac, elementos: &[u8], por_sae: bool, ahora: i64) -> Result<Option<(Seguridad, Vec<u8>, Option<[u8; 16]>)>, u16> {
        let Some(p) = &mut self.punto else { return Err(estado::FALLO) };
        if p.red.seguridad.is_empty() {
            return Ok(None);
        }
        let r = elemento(elementos, elem::RSN).and_then(Rsn::leer).ok_or(estado::ELEMENTO)?;
        let (Some(&akm), Some(&pareja)) = (r.akms.first(), r.parejas.first()) else { return Err(estado::ELEMENTO) };
        let admite = match akm {
            Akm::Psk => p.pedido.seguridad != 2,
            Akm::Sae => p.pedido.seguridad != 1,
            _ => false,
        };
        // Los números son los de 802.11: grupo 41, pareja 42, AKM 43 y
        // política de gestión 31.
        if r.grupo != Some(Cifrado::Ccmp128) {
            return Err(41);
        }
        if pareja != Cifrado::Ccmp128 {
            return Err(42);
        }
        if !admite {
            return Err(43);
        }
        let protege = r.capacidades & capacidad::GESTION_PROTEGIDA != 0;
        if (akm == Akm::Sae && !protege) || r.gestion_grupo.is_some_and(|g| g != Cifrado::BipCmac128) {
            return Err(31);
        }
        let s = Seguridad {
            akm: Some(akm),
            pareja: Some(pareja),
            grupo: Some(Cifrado::Ccmp128),
            gestion_grupo: protege.then_some(Cifrado::BipCmac128),
            wpa1: false,
            gestion_protegida: protege,
            gestion_exigida: akm == Akm::Sae,
        };
        if akm == Akm::Psk {
            return Ok(Some((s, p.psk.clone(), None)));
        }
        match p.pmksa.para(&p.red.ssid, mac, &p.red.bssid, Akm::Sae, ahora) {
            Some((nombre, pmk)) if por_sae || r.pmkids.contains(&nombre) => Ok(Some((s, pmk, Some(nombre)))),
            _ => Err(estado::PMKID),
        }
    }

    fn quiere_entrar(&mut self, c: &Cabecera, cuerpo: &[u8], senal: i8, ahora: i64) {
        let re = c.subtipo == gestion::PETICION_REASOCIACION;
        let mac = c.a2;
        let Some(q) = leer_peticion(cuerpo, re) else { return };
        let Some(p) = &self.punto else { return };
        let Some(por_sae) = p.autenticadas.iter().find(|a| a.0 == mac).map(|a| a.1) else {
            let b = p.red.bssid;
            self.mandar_gestion(PUNTO, asociar::despedida(gestion::DESAUTENTICACION, &mac, &b, &b, motivo::SIN_AUTENTICAR), None, None);
            return;
        };
        if elemento(q.elementos, elem::SSID) != Some(&p.red.ssid[..]) {
            return self.contestar(&mac, re, estado::FALLO, 0, &[]);
        }
        let basicas = p.red.basicas();
        if leer_tasas(q.elementos).0 & basicas != basicas && p.red.canal.banda != Banda::G2 {
            return self.contestar(&mac, re, estado::TASAS, 0, &[]);
        }
        let tope = match self.caps.max_estaciones {
            0 => 2007,
            n => n.min(2007),
        };
        // La que vuelve a entrar deja su lugar anterior.
        let vieja = self.otras.iter().find(|o| o.e.interfaz == PUNTO && o.e.mac == mac).map(|o| o.e.id);
        let con = match self.credencial_de(&mac, q.elementos, por_sae, ahora) {
            Ok(c) => c,
            Err(e) => return self.contestar(&mac, re, e, 0, &[]),
        };
        if let Some(id) = vieja {
            self.salio(id, "vuelve a entrar");
        }
        let usados: Vec<u16> = self.otras.iter().filter(|o| o.e.interfaz == PUNTO).map(|o| o.e.aid).collect();
        let Some(aid) = (1..=tope).find(|a| !usados.contains(a)) else { return self.contestar(&mac, re, estado::LLENO, 0, &[]) };
        let Some(p) = &mut self.punto else { return };
        p.autenticadas.retain(|a| a.0 != mac);
        let informacion = wmm::leer_informacion(q.elementos);
        let enlace = cruzar(q.elementos, mac, 0, &p.red.propias, &p.red.canal);
        let e = Estacion {
            id: self.libre(),
            interfaz: PUNTO,
            mac,
            multienlace: false,
            aid,
            wmm: informacion.is_some(),
            gestion_protegida: con.as_ref().is_some_and(|c| c.0.gestion_protegida),
            uapsd: informacion.map_or(0, |i| i.0),
            por_servicio: informacion.map_or(0, |i| i.1),
            escucha: q.escucha,
            enlaces: alloc::vec![enlace],
        };
        let id = e.id;
        let mut o = Otra::nueva(e, ahora);
        o.senal = senal;
        if !self.hace(descarga::TASA) {
            o.control = o.e.enlaces.first().map(|x| Control::nuevo(x, senal));
        }
        self.otras.push(o);
        let k = self.otras.len() - 1;
        for paso in [EstadoEstacion::Nueva, EstadoEstacion::Autenticada, EstadoEstacion::Asociada] {
            if let Err(e) = self.estado_de(k, paso) {
                self.quejarse("dejar entrar a una estación", e);
                self.quitar_estacion(id);
                return self.contestar(&mac, re, estado::LLENO, 0, &[]);
            }
        }
        self.contestar(&mac, re, estado::BIEN, aid, &[]);
        self.revisar_proteccion();
        self.dar_claves(k, con, q.elementos, ahora);
    }

    /// Empieza el saludo de claves con una que ya se asoció; sin cifrado, ya pasa.
    fn dar_claves(&mut self, k: usize, con: Option<(Seguridad, Vec<u8>, Option<[u8; 16]>)>, elementos: &[u8], ahora: i64) {
        let Some((s, pmk, pmkid)) = con else { return self.entro(k) };
        let mac = self.otras[k].e.mac;
        let Some(p) = &self.punto else { return };
        // La que no protege la gestión no recibe la clave de integridad.
        let grupo: Vec<ClaveGrupo> = p.grupo.iter().filter(|g| g.indice < 4 || s.gestion_protegida).cloned().collect();
        let suyos = [entero(elementos, elem::RSN), entero(elementos, elem::RSNX)].concat();
        let hecho = Autenticador::nuevo(p.red.bssid, mac, s, pmk, pmkid, p.red.seguridad.clone(), suyos, grupo);
        let primero = hecho.and_then(|mut a| a.empezar().map(|t| (a, t)));
        let Some((a, t)) = primero else {
            let id = self.otras[k].e.id;
            return self.echar(id, motivo::CUATRO_VIAS, "el sistema no dio azar para el saludo de claves");
        };
        self.otras[k].cliente.autenticador = Some(a);
        self.otras[k].cliente.repetir = ahora + ESPERA_MS as i64 * MS;
        self.mandar_eapol(k, &t, ahora);
    }

    fn entro(&mut self, k: usize) {
        let mac = self.otras[k].e.mac;
        let r = if self.firmware() {
            self.otras[k].estado = EstadoEstacion::Autorizada;
            self.chip.autorizar(PUNTO, mac, true).or_else(|f| if f.causa == controlador::Causa::NoSoportado { Ok(()) } else { Err(format!("{}", f)) })
        } else {
            self.estado_de(k, EstadoEstacion::Autorizada)
        };
        if let Err(e) = r {
            self.quejarse("abrir el paso a una estación", e);
            let id = self.otras[k].e.id;
            return self.echar(id, motivo::SIN_DETALLE, "el chip no la aceptó");
        }
        self.anotar(format!("entró la estación {}", red::cliente::texto_mac(&mac)));
        self.avisar(aviso::PUNTO, 1);
    }

    pub fn eapol_de_cliente(&mut self, k: usize, cuerpo: &[u8], ahora: i64) {
        let id = self.otras[k].e.id;
        let Some(a) = &mut self.otras[k].cliente.autenticador else { return };
        let acciones = match a.recibir(cuerpo) {
            Ok(v) => v,
            Err(Fin::ElementosDistintos) => return self.echar(id, 17, "sus elementos no son los que mandó al asociarse"),
            Err(Fin::SinRespuesta) => return self.echar(id, motivo::CUATRO_VIAS, "no contestó el saludo de claves"),
        };
        if a.lista() {
            self.otras[k].cliente.repetir = 0;
        }
        for x in acciones {
            match x {
                Accion::Enviar(t) => {
                    self.otras[k].cliente.repetir = ahora + ESPERA_MS as i64 * MS;
                    self.mandar_eapol(k, &t, ahora);
                }
                Accion::PonerPareja { cifrado, clave } => {
                    if let Err(e) = self.poner_pareja(k, cifrado, &clave) {
                        self.quejarse("poner la clave de una estación", e);
                        return self.echar(id, motivo::SIN_DETALLE, "no se pudo poner su clave");
                    }
                }
                Accion::Lista => {
                    self.entro(k);
                    if self.indice_de(id) != Some(k) {
                        return;
                    }
                }
                Accion::PonerGrupo { .. } | Accion::Fallo(_) => {}
            }
        }
    }

    fn accion_de_cliente(&mut self, k: usize, a: DeAccion, ahora: i64) {
        if self.accion_de_bloque(k, &a, ahora) {
            return;
        }
        let id = self.otras[k].e.id;
        match a {
            DeAccion::PideConsulta { id } => {
                self.mandar_accion(k, &accion::consulta(false, id));
            }
            DeAccion::ContestaConsulta { id: n } => {
                if let Some(p) = &mut self.punto {
                    p.consultas.retain(|c| c.0 != id || c.1 != n);
                }
            }
            DeAccion::ModoOperacion(m) => {
                if let Some(e) = self.otras[k].e.enlaces.first_mut() {
                    aplicar_modo(e, m);
                }
                self.volver_a_decir(k);
            }
            DeAccion::AnchoHt(false) => {
                if let Some(e) = self.otras[k].e.enlaces.first_mut() {
                    e.ancho = Ancho::M20;
                }
                self.volver_a_decir(k);
            }
            DeAccion::PideMedidas { dialogo, peticiones } => {
                for p in peticiones {
                    self.mandar_accion(k, &accion::negar_medida(dialogo, p.ficha, p.tipo));
                }
            }
            _ => {}
        }
    }

    pub fn firmware_entra(&mut self, mac: Mac, elementos: &[u8], ahora: i64) {
        let Some(p) = &self.punto else { return };
        let enlace = cruzar(elementos, mac, 0, &p.red.propias, &p.red.canal);
        let cifra = !p.red.seguridad.is_empty();
        if let Some(id) = self.otras.iter().find(|o| o.e.interfaz == PUNTO && o.e.mac == mac).map(|o| o.e.id) {
            self.quitar_estacion(id);
        }
        let con = if cifra && !self.hace(descarga::CUATRO_VIAS) {
            match self.credencial_de(&mac, elementos, true, ahora) {
                Ok(c) => c,
                Err(e) => {
                    self.anotar(format!("no se dejó entrar a {}: {}", red::cliente::texto_mac(&mac), asociar::texto_estado(e)));
                    let _ = self.chip.expulsar(PUNTO, mac, motivo::SIN_DETALLE);
                    return;
                }
            }
        } else {
            None
        };
        let e = Estacion { id: self.libre(), interfaz: PUNTO, mac, wmm: true, enlaces: alloc::vec![enlace], ..Estacion::default() };
        // El chip ya la tiene: se le dice qué número lleva, para sus claves.
        if let Err(f) = self.chip.estacion(&e, EstadoEstacion::Asociada)
            && f.causa != controlador::Causa::NoSoportado
        {
            self.quejarse("apuntar una estación", f);
        }
        let mut o = Otra::nueva(e, ahora);
        o.estado = EstadoEstacion::Asociada;
        self.otras.push(o);
        let k = self.otras.len() - 1;
        self.dar_claves(k, con, elementos, ahora);
    }

    // --- Radares y cambio de canal ---------------------------------------------------------------------------

    pub fn hay_radar(&mut self, mhz: u16, ahora: i64) {
        let canal = self.punto.as_ref().map(|p| p.red.canal);
        self.radares.radar(mhz, canal.as_ref(), ahora);
        self.anotar(format!("se vio un radar en {} MHz", mhz));
        let Some(p) = &self.punto else { return };
        let activo = p.activo;
        let mut pedido = p.pedido.clone();
        // El pedido ya no se puede usar: que elija otro de la misma banda.
        (pedido.mhz, pedido.banda) = (0, 5);
        let atado = self.union.as_ref().filter(|_| self.combinacion(1, 1).is_none_or(|c| c < 2)).map(|u| u.enlaces[0].canal);
        let nuevo = if atado.is_some() { Err(String::from("es el mismo canal de la conexión")) } else { self.canal_del_punto(&pedido, None, ahora) };
        cripto::borrar(&mut pedido.contrasena);
        let nuevo = match nuevo {
            Ok(c) => c,
            Err(e) => {
                self.anotar(format!("el punto de acceso no tiene a dónde ir: {}", e));
                return self.quitar_punto();
            }
        };
        // Al canal nuevo solo se llega avisando si no hay que oírlo antes.
        let directo = activo && !self.firmware() && self.sabe(sabe::CAMBIO_CANAL) && self.radares.puede(&self.region, &nuevo, ahora) == Radar::Libre;
        if directo && self.anunciar(nuevo, ahora) {
            return;
        }
        self.otra_vez(nuevo, ahora);
    }

    fn anunciar(&mut self, nuevo: Canal, ahora: i64) -> bool {
        let Some(p) = &mut self.punto else { return false };
        let baliza = p.red.baliza(Some(accion::anunciar_cambio(&nuevo, CUENTA, true)));
        let espera = i64::from(p.red.intervalo) * 1_024_000 * i64::from(CUENTA + 2);
        p.yendo = Some((nuevo, ahora + espera));
        let r = self.chip.fijar_baliza(PUNTO, 0, Some(&baliza)).and_then(|()| self.chip.cambiar_canal(PUNTO, 0, &nuevo, CUENTA, true));
        match r {
            Ok(()) => {
                self.anotar(format!("el punto de acceso se cambia al {}", nuevo.texto()));
                true
            }
            Err(f) => {
                self.quejarse("anunciar el cambio de canal", f);
                if let Some(p) = &mut self.punto {
                    p.yendo = None;
                }
                false
            }
        }
    }

    /// Quita el punto y lo pone en otro canal: las estaciones tienen que volver.
    fn otra_vez(&mut self, canal: Canal, ahora: i64) {
        let Some(mut pedido) = self.punto.as_ref().map(|p| p.pedido.clone()) else { return };
        (pedido.mhz, pedido.ancho) = (u32::from(canal.primario), u32::from(canal.ancho.mhz()));
        if let Err(e) = self.poner_punto(pedido, ahora) {
            self.quejarse("mover el punto de acceso", e);
        }
    }

    pub fn sin_radar(&mut self, ahora: i64) {
        let Some(p) = self.punto.as_ref().filter(|p| p.oyendo != 0) else { return };
        let canal = p.red.canal;
        self.radares.libre(&self.region, &canal, ahora);
        if let Err(e) = self.empezar_punto(ahora) {
            self.quejarse("empezar el punto de acceso", e);
            self.quitar_punto();
        }
    }

    /// Se cumplió la cuenta: el punto ya está en el canal nuevo.
    pub fn canal_cambiado(&mut self, ahora: i64) {
        let Some((canal, _)) = self.punto.as_mut().and_then(|p| p.yendo.take()) else { return };
        let propias = self.banda(canal.banda).map(|b| Propias::de(b, &canal, true)).unwrap_or_default();
        let Some(p) = &mut self.punto else { return };
        p.red.canal = canal;
        p.red.propias = propias;
        let baliza = p.red.baliza(None);
        let r = self.chip.poner_contexto(CONTEXTO_PUNTO, &canal).and_then(|()| self.chip.fijar_baliza(PUNTO, 0, Some(&baliza)));
        if let Err(f) = r {
            self.quejarse("seguir en el canal nuevo", f);
            return self.otra_vez(canal, ahora);
        }
        if let Some(e) = self.enlace_del_punto()
            && let Err(e) = self.configurar_enlace(PUNTO, &e, cambio::TODO)
        {
            self.quejarse("configurar el canal nuevo", e);
        }
        self.avisar(aviso::PUNTO, 1);
    }

    // --- Decir --------------------------------------------------------------------------------------------------

    pub fn estado_punto(&self) -> Option<EstadoPunto> {
        let p = self.punto.as_ref()?;
        Some(EstadoPunto {
            ssid: p.red.ssid.clone(),
            mhz: u32::from(p.red.canal.primario),
            ancho: u32::from(p.red.canal.ancho.mhz()),
            estaciones: self.otras.iter().filter(|o| o.e.interfaz == PUNTO && o.autorizada()).count() as u32,
            interfaz: self.bocas[1].id(),
            esperando: !p.activo,
        })
    }

    pub fn estaciones(&self, ahora: i64) -> Vec<EstacionUnida> {
        let suyas = self.otras.iter().filter(|o| o.e.interfaz == PUNTO);
        suyas
            .map(|o| EstacionUnida {
                mac: o.e.mac,
                senal: i32::from(o.senal),
                tasa: o.control.as_ref().and_then(|c| c.actual()).or(o.tasa_tx).map_or(0, |t| t.x100k()),
                desde_s: ((ahora - o.desde).max(0) / SEGUNDO) as u64,
                bytes_rx: o.bytes_rx,
                bytes_tx: o.bytes_tx,
                autorizada: o.autorizada(),
                duerme: o.cliente.duerme,
            })
            .collect()
    }
}
