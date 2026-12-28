//! Los datos: lo que entra del aire hasta `red` y lo que `red` manda al aire.

use alloc::format;
use alloc::vec::Vec;

use controlador::familias::wifi::{
    AccionBa, Acceso, Cifrado, Edca, Envio, ErrorTx, Formato, Intento, Mac, TASAS_LEGADAS, Tasa, Trama, descarga, recibida,
};
use wifi_80211::accion;
use wifi_80211::ahorro::Avisar;
use wifi_80211::asociar::motivo;
use wifi_80211::capacidades::Topes;
use wifi_80211::reorden::{Fragmento, Reorden};
use wifi_80211::trama::{
    self, CONTROL, Cabecera, DATOS, DIFUSION, GESTION, HACIA_DS, MAS_DATOS, MAS_FRAGMENTOS, REINTENTO, Sentido, a_ethernet, de_ethernet, es_grupo,
    gestion, juntar_amsdu, leer_peticion_bloque, leer_ps_poll, numerar, prioridad, separar_amsdu, tipo_de,
};
use wifi_80211::wmm;
use wifi_seguridad::proteccion::{ErrorTrama, LlaveGestion};

use crate::llavero::{con_hueco, desvestir, indice_de, vestir};
use crate::radio::{ESTACION, Llegada, PUNTO, Radio, SEGUNDO};

/// Una Ethernet que espera lugar en el chip.
pub struct Pendiente {
    pub estacion: u16,
    pub tid: u8,
    pub eth: Vec<u8>,
}

/// Lo más que espera en cada cola; lo que no cabe se pierde, y TCP baja el paso.
const MAX_COLA: usize = 1024;
/// La marca de la nula con que se avisa que se duerme.
pub const MARCA_DUERMO: u32 = 1;
const EAPOL: &[u8] = &[0x88, 0x8e];

/// Lo que se le agrega a una trama para una estación dormida.
#[derive(Clone, Copy, Default)]
pub struct Entrega {
    pub a_dormida: bool,
    pub quedan: bool,
    pub fin: bool,
}

fn eapol(destino: &Mac, origen: &Mac, cuerpo: &[u8]) -> Vec<u8> {
    [&destino[..], origen, EAPOL, cuerpo].concat()
}

impl Radio {
    // --- Mandar ---------------------------------------------------------------------------------------

    fn edca(&self, interfaz: u8) -> [Edca; 4] {
        match &self.union {
            Some(u) if interfaz == ESTACION => u.wmm.map_or(Edca::POR_OMISION, |w| w.edca),
            _ => Edca::POR_OMISION,
        }
    }

    /// Una Ethernet de `red` para el aire.
    pub fn salir(&mut self, interfaz: u8, eth: Vec<u8>, ahora: i64) {
        let Some(destino) = eth.first_chunk::<6>().copied() else { return };
        if interfaz == PUNTO && es_grupo(&destino) {
            return self.mandar_grupo(eth);
        }
        let k = self.otras.iter().position(|o| o.e.interfaz == interfaz && o.autorizada() && (interfaz == ESTACION || o.e.mac == destino));
        match k {
            Some(k) => self.encolar(k, eth, ahora),
            None => self.bocas[usize::from(interfaz)].perdidas_tx = self.bocas[usize::from(interfaz)].perdidas_tx.wrapping_add(1),
        }
    }

    pub fn encolar(&mut self, k: usize, eth: Vec<u8>, ahora: i64) {
        let o = &mut self.otras[k];
        if o.cliente.duerme {
            let aid = o.e.aid;
            if o.cliente.guardadas.poner(eth, ahora) {
                self.poner_tim(aid, true);
            }
            return;
        }
        let tid = prioridad(&eth);
        let (estacion, interfaz) = (o.e.id, o.e.interfaz);
        let cola = &mut self.colas[Acceso::de_tid(tid) as usize];
        if cola.len() >= MAX_COLA {
            self.bocas[usize::from(interfaz)].perdidas_tx = self.bocas[usize::from(interfaz)].perdidas_tx.wrapping_add(1);
            return;
        }
        cola.push_back(Pendiente { estacion, tid, eth });
    }

    /// Pasa al chip lo que quepa, de la categoría más urgente a la menos.
    pub fn vaciar_colas(&mut self, ahora: i64) {
        // Con una búsqueda que cambia de canal, los datos esperan.
        if self.busqueda.as_ref().is_some_and(|b| b.fuera) {
            return;
        }
        for n in (0..4).rev() {
            while let Some(primera) = self.colas[n].pop_front() {
                let Some(k) = self.indice_de(primera.estacion) else { continue };
                if !self.otras[k].autorizada() && primera.eth.get(12..14) != Some(EAPOL) {
                    continue;
                }
                let tid = primera.tid;
                let mut lote = alloc::vec![primera.eth];
                self.juntar(k, n, tid, &mut lote);
                match self.mandar_datos(k, &lote, tid, Entrega::default(), ahora) {
                    Ok(()) => {}
                    Err(ErrorTx::ColaLlena) => {
                        let estacion = self.otras[k].e.id;
                        for eth in lote.into_iter().rev() {
                            self.colas[n].push_front(Pendiente { estacion, tid, eth });
                        }
                        break;
                    }
                    Err(e) => {
                        let b = &mut self.bocas[usize::from(self.otras[k].e.interfaz)];
                        b.perdidas_tx = b.perdidas_tx.wrapping_add(lote.len() as u32);
                        self.no_salio("una trama de datos", e);
                    }
                }
            }
        }
    }

    /// Suma al lote las siguientes de la cola que puedan ir en el mismo A-MSDU.
    fn juntar(&mut self, k: usize, n: usize, tid: u8, lote: &mut Vec<Vec<u8>>) {
        if self.hace(descarga::AMSDU_TX | descarga::ETHERNET_TX) {
            return;
        }
        let o = &self.otras[k];
        let tkip = o.clave.as_ref().is_some_and(|p| p.llave.cifrado() == Cifrado::Tkip);
        let Some(e) = o.e.enlaces.first() else { return };
        let acordado = o.sesiones.get(usize::from(tid)).is_some_and(|s| s.activa() && s.amsdu());
        let (si, tope) = o.junta.map_or((acordado, usize::MAX), |(tids, largo)| (tids >> (tid & 7) & 1 != 0, usize::from(largo)));
        if tkip || !si {
            return;
        }
        let mut cabe = Topes(e).amsdu().min(tope);
        if e.vht.is_none() && e.he.is_none() {
            // Con HT, dentro de un A-MPDU la trama no pasa de 4095 bytes.
            cabe = cabe.min(3839);
        }
        let mut usado = lote[0].len() + 8;
        while let Some(s) = self.colas[n].front() {
            usado += s.eth.len() + 11;
            if s.estacion != o.e.id || s.tid != tid || usado > cabe || lote.len() >= 16 {
                return;
            }
            if let Some(s) = self.colas[n].pop_front() {
                lote.push(s.eth);
            }
        }
    }

    /// Manda una Ethernet (o varias juntas en un A-MSDU) a una estación.
    pub fn mandar_datos(&mut self, k: usize, lote: &[Vec<u8>], tid: u8, como: Entrega, ahora: i64) -> Result<(), ErrorTx> {
        let interfaz = self.otras[k].e.interfaz;
        let edca = self.edca(interfaz);
        let mut acceso = Acceso::de_tid(tid);
        let mut tid = tid & 7;
        let permitida = wmm::permitida(&edca, acceso);
        if permitida != acceso {
            acceso = permitida;
            tid = [1, 0, 5, 6][acceso as usize];
        }
        let hueco = usize::from(self.caps.hueco);
        let numera = self.hace(descarga::NUMERA);
        let propia = self.mac_de(interfaz);
        let negocia = self.hace(descarga::NEGOCIA_BA);
        let directa = self.hace(descarga::ETHERNET_TX);
        let sin_tasa = !self.hace(descarga::TASA);
        let intentos = self.caps.intentos_tasa.max(1);
        let suelta = if numera { 0 } else { self.numero() };
        let wep = self.otras[k].clave.is_none() && self.grupos.iter().any(|g| g.0 == interfaz && interfaz == ESTACION && g.1.wep());
        let grupo = if wep { self.grupos.iter_mut().find(|g| g.0 == interfaz).map(|g| &mut g.1) } else { None };
        let o = &mut self.otras[k];
        let qos = o.e.wmm.then_some(tid);
        let bytes: usize = lote.iter().map(|e| e.len()).sum();
        let (indice, de_pareja) = grupo.as_ref().map_or((0, true), |g| (g.manda as u8, false));
        let clave = match grupo {
            Some(g) => {
                let n = g.manda;
                g.datos[n].as_mut()
            }
            None => o.clave.as_mut(),
        };
        let en_chip = clave.as_ref().is_none_or(|p| p.uso.is_some());
        let datos;
        let por_chip;
        let mut formato = Formato::Dot11;
        if directa && en_chip && lote.len() == 1 {
            formato = Formato::Ethernet;
            por_chip = clave.is_some();
            datos = con_hueco(&[&lote[0]], hueco);
        } else {
            let sentido = if interfaz == PUNTO { Sentido::DelPunto } else { Sentido::AlPunto };
            let bssid = if interfaz == PUNTO { propia } else { o.e.mac };
            let mut t = match lote {
                [una] => de_ethernet(una, sentido, &bssid, &propia, qos, 0),
                varias => {
                    let partes: Vec<&[u8]> = varias.iter().map(|v| &v[..]).collect();
                    // Las direcciones de un A-MSDU van en cada parte.
                    let cabeza = eapol(if interfaz == PUNTO { &o.e.mac } else { &bssid }, &propia, &[]);
                    juntar_amsdu(&partes, usize::MAX).and_then(|cuerpo| {
                        let mut t = de_ethernet(&cabeza, sentido, &bssid, &propia, qos, 0)?;
                        // Sin el LLC de la trama vacía.
                        t.truncate(Cabecera::leer(&t)?.largo);
                        t[24] |= 0x80;
                        t.extend_from_slice(&cuerpo);
                        Some(t)
                    })
                }
            }
            .ok_or(ErrorTx::Medida)?;
            if como.quedan {
                t[1] |= MAS_DATOS;
            }
            if como.fin && qos.is_some() {
                t[24] |= 0x10;
            }
            if !numera {
                let s = match qos {
                    Some(_) => o.secuencias[usize::from(tid)],
                    None => suelta,
                };
                numerar(&mut t, s, 0);
            }
            (datos, por_chip) = vestir(clave, t, hueco, false).map_err(|e| match e {
                ErrorTrama::Agotada => ErrorTx::Desconocida,
                _ => ErrorTx::Medida,
            })?;
        }
        let tasas = match &mut o.control {
            Some(c) if sin_tasa => c.elegir(intentos, datos.len()),
            _ => Vec::new(),
        };
        let mut e = Envio::nuevo(&datos, formato, interfaz);
        e.enlace = if o.e.multienlace { None } else { o.e.enlaces.first().map(|x| x.enlace) };
        e.estacion = Some(o.e.id);
        e.acceso = acceso;
        e.tid = qos;
        e.clave = por_chip.then_some((indice, de_pareja));
        let sesion = o.sesiones[usize::from(tid)];
        e.agregable = qos.is_some() && (sesion.activa() || negocia);
        e.tasas = &tasas;
        e.a_dormida = como.a_dormida;
        e.fin_de_servicio = como.fin;
        self.chip.transmitir(&e)?;
        if qos.is_some() && !numera {
            o.secuencias[usize::from(tid)] = (o.secuencias[usize::from(tid)] + 1) & 0xfff;
        }
        o.bytes_tx = o.bytes_tx.wrapping_add(bytes as u64);
        let agrega = qos.is_some() && o.autorizada() && o.e.enlaces.iter().any(|x| x.ht.is_some() || x.he.is_some());
        // La voz no espera a que se junten otras.
        let pedir = agrega && acceso != Acceso::Voz && o.sesiones[usize::from(tid)].trama(ahora);
        if pedir {
            self.pedir_bloque(k, tid, ahora);
        }
        if interfaz == ESTACION {
            let que = self.union.as_mut().and_then(|u| u.siesta.trafico(ahora, Some(acceso)));
            self.hacer_siesta(que);
        }
        Ok(())
    }

    /// Una 802.1X para una estación, con la clave que haya puesta.
    pub fn mandar_eapol(&mut self, k: usize, cuerpo: &[u8], ahora: i64) {
        let interfaz = self.otras[k].e.interfaz;
        let eth = eapol(&self.otras[k].e.mac, &self.mac_de(interfaz), cuerpo);
        let lote = [eth];
        match self.mandar_datos(k, &lote, 6, Entrega { a_dormida: true, ..Entrega::default() }, ahora) {
            Ok(()) => {}
            Err(ErrorTx::ColaLlena) => {
                let [eth] = lote;
                self.colas[Acceso::Voz as usize].push_front(Pendiente { estacion: self.otras[k].e.id, tid: 6, eth });
            }
            Err(e) => self.no_salio("una trama del saludo de claves", e),
        }
    }

    /// Una de grupo del punto propio: con la clave de grupo y a la tasa que oyen todas.
    pub fn mandar_grupo(&mut self, eth: Vec<u8>) {
        let Some(p) = &self.punto else { return };
        if !p.activo {
            return;
        }
        let basicas = p.red.basicas();
        let duerme = self.otras.iter().any(|o| o.e.interfaz == PUNTO && o.cliente.duerme);
        let propia = p.red.bssid;
        let hueco = usize::from(self.caps.hueco);
        let secuencia = if self.hace(descarga::NUMERA) { None } else { Some(self.numero()) };
        let sin_tasa = !self.hace(descarga::TASA);
        let directa = self.hace(descarga::ETHERNET_TX);
        let g = self.grupo(PUNTO, 0);
        let manda = g.manda;
        let clave = g.datos[manda].as_mut();
        let en_chip = clave.as_ref().is_none_or(|p| p.uso.is_some());
        let (datos, por_chip, formato) = if directa && en_chip {
            (con_hueco(&[&eth], hueco), clave.is_some(), Formato::Ethernet)
        } else {
            let Some(mut t) = de_ethernet(&eth, Sentido::DelPunto, &propia, &propia, None, 0) else { return };
            if let Some(s) = secuencia {
                numerar(&mut t, s, 0);
            }
            match vestir(clave, t, hueco, false) {
                Ok((d, c)) => (d, c, Formato::Dot11),
                Err(e) => return self.anotar(format!("no se pudo cifrar una trama de grupo: {:?}", e)),
            }
        };
        let x100k = (0..12).find(|n| basicas & (1 << n) != 0).map_or(60, |n| TASAS_LEGADAS[n]);
        let tasas = [Intento { tasa: Tasa::Legado { x100k, preambulo_corto: false }, veces: 1, rts: false, cts: false }];
        let mut e = Envio::nuevo(&datos, formato, PUNTO);
        e.clave = por_chip.then_some((manda as u8, false));
        e.tras_dtim = duerme;
        e.sin_acuse = true;
        if sin_tasa {
            e.tasas = &tasas;
        }
        if let Err(e) = self.chip.transmitir(&e) {
            self.bocas[1].perdidas_tx = self.bocas[1].perdidas_tx.wrapping_add(1);
            self.no_salio("una trama de grupo", e);
        }
    }

    // --- Bloques de acuse -----------------------------------------------------------------------------

    fn ventana_tx(&self) -> u16 {
        // El campo del ADDBA llega a 1023: la de 1024 de EHT se queda en 512.
        match self.caps.ventana_tx {
            0 => 64,
            v => v.min(512),
        }
    }

    pub fn pedir_bloque(&mut self, k: usize, tid: u8, ahora: i64) {
        let id = self.otras[k].e.id;
        if self.hace(descarga::NEGOCIA_BA) || tid > 7 || self.otras[k].sesiones[usize::from(tid)].empezada() {
            return;
        }
        let del_chip = match self.chip.agregacion(id, tid, AccionBa::PrepararEnvio) {
            Ok(s) => s,
            // El chip no agrega: no se vuelve a proponer en un rato.
            Err(_) => return self.otras[k].sesiones[usize::from(tid)].fallo(ahora),
        };
        let desde = if self.hace(descarga::NUMERA) { del_chip } else { self.otras[k].secuencias[usize::from(tid)] };
        let dialogo = self.dialogo();
        self.otras[k].sesiones[usize::from(tid)].pedir(dialogo, ahora);
        let ventana = self.ventana_tx();
        self.mandar_accion(k, &accion::pedir_bloque(dialogo, tid, ventana, true, desde));
    }

    pub fn terminar_bloque(&mut self, k: usize, tid: u8) {
        let Some(s) = self.otras[k].sesiones.get_mut(usize::from(tid)).filter(|s| s.empezada()) else { return };
        s.terminar();
        let id = self.otras[k].e.id;
        let _ = self.chip.agregacion(id, tid, AccionBa::DejarDeEnviar);
        self.mandar_accion(k, &accion::terminar_bloque(tid, true, 1));
    }

    /// Lo de las tramas de acción que negocia los bloques. `true` si era suya.
    pub fn accion_de_bloque(&mut self, k: usize, a: &accion::Accion, ahora: i64) -> bool {
        let id = self.otras[k].e.id;
        match *a {
            _ if self.hace(descarga::NEGOCIA_BA) => matches!(
                a,
                accion::Accion::PideBloque { .. } | accion::Accion::ContestaBloque { .. } | accion::Accion::TerminaBloque { .. }
            ),
            accion::Accion::PideBloque { dialogo, tid, ventana, amsdu, inmediato, secuencia, plazo } => {
                let mia = if self.caps.ventana_rx == 0 { 64 } else { self.caps.ventana_rx.min(1023) };
                let v = if ventana == 0 { mia } else { ventana.min(mia) };
                let amsdu = amsdu && self.sabe(controlador::familias::wifi::sabe::AMSDU_EN_AMPDU);
                let puesta = inmediato
                    && tid < 8
                    && self.chip.agregacion(id, tid, AccionBa::RecibirDesde { secuencia, ventana: v, amsdu }).is_ok();
                if puesta && !self.hace(descarga::REORDENA) {
                    let vieja = self.otras[k].reorden.insert(tid, Reorden::nuevo(secuencia, v));
                    for l in vieja.map(Reorden::terminar).unwrap_or_default() {
                        self.en_orden(id, l, ahora);
                    }
                }
                let Some(k) = self.indice_de(id) else { return true };
                // 37: declinada.
                self.mandar_accion(k, &accion::contestar_bloque(dialogo, if puesta { 0 } else { 37 }, tid, v, amsdu, plazo));
                true
            }
            accion::Accion::ContestaBloque { dialogo, estado, tid, ventana, amsdu } => {
                let mia = self.ventana_tx();
                let Some(s) = self.otras[k].sesiones.get_mut(usize::from(tid)) else { return true };
                let que = match s.respuesta(dialogo, estado, ventana, amsdu, mia, ahora) {
                    Some((ventana, amsdu)) => AccionBa::Enviar { ventana, amsdu },
                    None if s.activa() => return true,
                    None => AccionBa::DejarDeEnviar,
                };
                if self.chip.agregacion(id, tid, que).is_err() && self.otras[k].sesiones[usize::from(tid)].activa() {
                    self.terminar_bloque(k, tid);
                }
                true
            }
            accion::Accion::TerminaBloque { tid, iniciador: true, .. } => {
                let _ = self.chip.agregacion(id, tid, AccionBa::DejarDeRecibir);
                for l in self.otras[k].reorden.remove(&tid).map(Reorden::terminar).unwrap_or_default() {
                    self.en_orden(id, l, ahora);
                }
                true
            }
            accion::Accion::TerminaBloque { tid, .. } => {
                if let Some(s) = self.otras[k].sesiones.get_mut(usize::from(tid)) {
                    s.terminar();
                    let _ = self.chip.agregacion(id, tid, AccionBa::DejarDeEnviar);
                }
                true
            }
            _ => false,
        }
    }

    // --- Recibir ----------------------------------------------------------------------------------------

    pub fn recibir(&mut self, mut t: Trama, ahora: i64) {
        self.oir_en_monitor(&t);
        if t.marcas & recibida::FCS_MAL != 0 {
            return;
        }
        if t.formato == Formato::Ethernet {
            let Some(origen) = t.datos.get(6..12).and_then(|m| Mac::try_from(m).ok()) else { return };
            let k = t.estacion.and_then(|id| self.indice_de(id)).or_else(|| {
                self.otras.iter().position(|o| if o.e.interfaz == ESTACION { t.interfaz != Some(PUNTO) } else { o.e.mac == origen })
            });
            if let Some(k) = k {
                self.oida(k, &t, ahora);
                self.entregar(k, t.datos, ahora);
            }
            return;
        }
        let Some((tipo, _)) = tipo_de(&t.datos) else { return };
        if tipo == CONTROL {
            return self.de_control(&t, ahora);
        }
        let Some(c) = Cabecera::leer(&t.datos) else { return };
        if t.marcas & recibida::CON_RELLENO != 0 && c.largo % 4 != 0 && t.datos.len() >= c.largo + 2 {
            t.datos.drain(c.largo..c.largo + 2);
        }
        let k = t.estacion.and_then(|id| self.indice_de(id)).or_else(|| {
            self.otras.iter().position(|o| o.es_suya(&c.a2) && t.interfaz.is_none_or(|i| i == o.e.interfaz) && self.es_para(o.e.interfaz, &c))
        });
        match (tipo, k) {
            (GESTION, k) => {
                if let Some(k) = k {
                    self.oida(k, &t, ahora);
                    if !self.hace(descarga::DUPLICADAS)
                        && self.otras[k].repetidas.ya_vista(None, true, c.banderas & REINTENTO != 0, c.secuencia, c.fragmento)
                    {
                        return;
                    }
                }
                self.de_gestion(k, t, &c, ahora);
            }
            (DATOS, Some(k)) => self.de_datos(k, t, &c, ahora),
            // Alguien cree que está en la red propia.
            (DATOS, None) if c.banderas & HACIA_DS != 0 => self.desconocida(&c),
            _ => {}
        }
    }

    /// Si una trama es para esa interfaz: su dirección o la de un enlace, o de grupo.
    fn es_para(&self, interfaz: u8, c: &Cabecera) -> bool {
        es_grupo(&c.a1)
            || c.a1 == self.mac_de(interfaz)
            || (interfaz == ESTACION && self.union.as_ref().is_some_and(|u| u.enlaces.iter().any(|e| e.propia == c.a1)))
    }

    fn oida(&mut self, k: usize, t: &Trama, ahora: i64) {
        let o = &mut self.otras[k];
        o.ultima = ahora;
        o.cliente.preguntada = false;
        o.bytes_rx = o.bytes_rx.wrapping_add(t.datos.len() as u64);
        if t.senal != 0 {
            o.senal = if o.senal == 0 { t.senal } else { ((i32::from(o.senal) * 7 + i32::from(t.senal)) / 8) as i8 };
        }
        if t.ruido != 0 {
            o.ruido = t.ruido;
        }
        if tipo_de(&t.datos).is_none_or(|x| x.0 == DATOS) {
            o.tasa_rx = t.tasa.or(o.tasa_rx);
        }
        if o.e.interfaz == ESTACION
            && let Some(u) = &mut self.union
        {
            u.oida = ahora;
            u.sondas = 0;
        }
    }

    fn de_control(&mut self, t: &Trama, ahora: i64) {
        if let Some((de, tid, desde)) = leer_peticion_bloque(&t.datos) {
            let Some(k) = self.otras.iter().position(|o| o.es_suya(&de)) else { return };
            let id = self.otras[k].e.id;
            for l in self.otras[k].reorden.get_mut(&tid).map(|r| r.mover(desde)).unwrap_or_default() {
                self.en_orden(id, l, ahora);
            }
        } else if let Some((de, aid)) = leer_ps_poll(&t.datos) {
            let k = self.otras.iter().position(|o| o.e.interfaz == PUNTO && o.e.mac == de && o.e.aid == aid);
            if let Some(k) = k {
                self.dar_guardadas(k, false, ahora);
            }
        }
    }

    fn de_datos(&mut self, k: usize, t: Trama, c: &Cabecera, ahora: i64) {
        self.oida(k, &t, ahora);
        let interfaz = self.otras[k].e.interfaz;
        if interfaz == PUNTO {
            self.mirar_sueno(k, c, ahora);
        }
        if !c.con_datos() {
            return;
        }
        if interfaz == ESTACION && c.banderas & MAS_DATOS != 0 && !es_grupo(&c.a1) {
            let que = self.union.as_ref().and_then(|u| u.siesta.quedan_mas());
            self.hacer_siesta(que);
        }
        let o = &mut self.otras[k];
        if t.marcas & recibida::PARTE_AMSDU != 0 {
            if o.partes.len() < 64 {
                o.partes.push(t);
            }
            return;
        }
        let mut l = if o.partes.is_empty() {
            Llegada { t, mas: Vec::new() }
        } else {
            let mut partes = core::mem::take(&mut o.partes);
            partes.push(t);
            let primera = partes.remove(0);
            Llegada { t: primera, mas: partes }
        };
        l.t.marcas &= !recibida::PARTE_AMSDU;
        let casilla = c.tid();
        if self.caps.descarga & descarga::DUPLICADAS == 0
            && !es_grupo(&c.a1)
            && o.repetidas.ya_vista(casilla, false, c.banderas & REINTENTO != 0, c.secuencia, c.fragmento)
        {
            return;
        }
        let id = o.e.id;
        let ordenada = l.t.marcas & recibida::ORDENADA != 0 || es_grupo(&c.a1) || c.fragmento != 0 || c.banderas & MAS_FRAGMENTOS != 0;
        let sesion = match casilla {
            Some(tid) if !ordenada => o.reorden.get_mut(&tid),
            _ => None,
        };
        match sesion {
            Some(r) => {
                for l in r.entrar(c.secuencia, l, ahora) {
                    self.en_orden(id, l, ahora);
                }
            }
            None => self.en_orden(id, l, ahora),
        }
    }

    /// Una de datos que ya va en su orden: se descifra, se junta y se entrega.
    pub fn en_orden(&mut self, id: u16, mut l: Llegada, ahora: i64) {
        let Some(k) = self.indice_de(id) else { return };
        let Some(c) = Cabecera::leer(&l.t.datos) else { return };
        let interfaz = self.otras[k].e.interfaz;
        let de_grupo = es_grupo(&c.a1);
        // Lo que un punto recibe va siempre a él; a una estación no le habla otra.
        if interfaz == PUNTO && de_grupo {
            return;
        }
        let mirar = !self.hace(descarga::REPETIDAS);
        let enlace = l.t.enlace.unwrap_or_else(|| self.otras[k].e.enlaces.iter().find(|e| e.mac == c.a2).map_or(0, |e| e.enlace));
        let protegida = c.protegida() || l.t.marcas & recibida::DESCIFRADA != 0;
        let mut pn = None;
        let mut clave = None;
        let mut tkip = false;
        if protegida {
            let indice = indice_de(&l.t, &c);
            let pareja = self.otras[k].clave.as_mut().filter(|_| !de_grupo);
            let puesta = match pareja {
                Some(p) => Some(p),
                None => self.grupos.iter_mut().find(|g| g.0 == interfaz && g.1.enlace == enlace).and_then(|g| g.1.datos[indice].as_mut()),
            };
            let Some(p) = puesta else { return };
            tkip = p.llave.cifrado() == Cifrado::Tkip;
            for (n, t) in core::iter::once(&mut l.t).chain(&mut l.mas).enumerate() {
                // Las partes de un A-MSDU comparten número: se mira una vez.
                match desvestir(p, t, mirar && n == 0) {
                    Ok(x) if n == 0 => pn = x,
                    Ok(_) => {}
                    Err(ErrorTrama::Repetida | ErrorTrama::Autenticidad | ErrorTrama::Corta) => return,
                    Err(e) => return self.anotar(format!("no se pudo descifrar una trama: {:?}", e)),
                }
            }
            clave = Some(indice as u32 | u32::from(de_grupo) << 8);
        }
        let Some(cuerpo) = l.t.datos.get(c.largo..) else { return };
        let mas = c.banderas & MAS_FRAGMENTOS != 0;
        let o = &mut self.otras[k];
        let junta;
        let mut cuerpo = if c.fragmento == 0 && !mas {
            cuerpo
        } else {
            // Las de grupo no se parten.
            if de_grupo {
                return;
            }
            let f = Fragmento { casilla: c.tid().unwrap_or(16), secuencia: c.secuencia, numero: c.fragmento, mas, cuerpo, pn, clave };
            match o.fragmentos.entrar(&f, !tkip && pn.is_some(), ahora) {
                Some(d) => {
                    junta = d;
                    &junta[..]
                }
                None => return,
            }
        };
        let (destino, origen) = c.extremos();
        if tkip && l.t.marcas & recibida::MICHAEL_BIEN == 0 {
            let bien = l.t.marcas & recibida::MICHAEL_MAL == 0 && {
                let Some((d, mic)) = cuerpo.split_last_chunk::<8>() else { return };
                cuerpo = d;
                let p = match o.clave.as_ref().filter(|_| !de_grupo) {
                    Some(p) => Some(p),
                    None => self.grupos.iter().find(|g| g.0 == interfaz).and_then(|g| g.1.datos[(clave.unwrap_or(0) & 3) as usize].as_ref()),
                };
                p.and_then(|p| p.llave.michael(false, &destino, &origen, c.tid().unwrap_or(0) & 7, d)) == Some(*mic)
            };
            if !bien {
                return self.fallo_michael(&c.a2, de_grupo, ahora);
            }
        }
        let mut eths = Vec::new();
        if c.amsdu() && l.mas.is_empty() {
            match separar_amsdu(cuerpo) {
                Some(v) => eths = v,
                None => return,
            }
        } else {
            eths.push(a_ethernet(&destino, &origen, cuerpo));
            for t in &l.mas {
                let Some(c) = Cabecera::leer(&t.datos) else { continue };
                let (d, o) = c.extremos();
                eths.push(a_ethernet(&d, &o, &t.datos[c.largo..]));
            }
        }
        for eth in eths {
            // Sin cifrar solo pasa el saludo de claves.
            if !protegida && self.lleva_cifrado(interfaz) && eth.get(12..14) != Some(EAPOL) {
                continue;
            }
            // Un eco de lo propio que repitió el punto.
            if interfaz == ESTACION && eth.get(6..12) == Some(&self.mac_de(ESTACION)[..]) {
                continue;
            }
            let Some(k) = self.indice_de(id) else { return };
            self.entregar(k, eth, ahora);
        }
    }

    fn lleva_cifrado(&self, interfaz: u8) -> bool {
        match interfaz {
            PUNTO => self.punto.as_ref().is_some_and(|p| !p.red.seguridad.is_empty()),
            _ => self.union.as_ref().is_some_and(|u| u.seg.pareja.is_some()),
        }
    }

    /// Una Ethernet en claro, de `red`, de otra estación o del saludo de claves.
    fn entregar(&mut self, k: usize, eth: Vec<u8>, ahora: i64) {
        let Some((destino, resto)) = eth.split_first_chunk::<6>() else { return };
        let interfaz = self.otras[k].e.interfaz;
        if resto.get(6..8) == Some(EAPOL) {
            if *destino == self.mac_de(interfaz) {
                let cuerpo = eth[14..].to_vec();
                if interfaz == PUNTO { self.eapol_de_cliente(k, &cuerpo, ahora) } else { self.eapol_del_punto(&cuerpo, ahora) }
            }
            return;
        }
        if !self.otras[k].autorizada() {
            return;
        }
        if interfaz == ESTACION {
            if let Some(que) = self.union.as_mut().and_then(|u| u.siesta.trafico(ahora, None)) {
                self.hacer_siesta(Some(que));
            }
            return self.bocas[0].entregar(&eth);
        }
        // Una estación no puede hablar con la dirección de otra.
        if resto.get(..6) != Some(&self.otras[k].e.mac[..]) {
            return;
        }
        let aislar = self.punto.as_ref().is_none_or(|p| p.pedido.aislar);
        if es_grupo(destino) {
            self.bocas[1].entregar(&eth);
            if !aislar {
                self.mandar_grupo(eth);
            }
            return;
        }
        match self.otras.iter().position(|o| o.e.interfaz == PUNTO && o.e.mac == *destino && o.autorizada()) {
            Some(otra) if !aislar => self.encolar(otra, eth, ahora),
            Some(_) => {}
            None => self.bocas[1].entregar(&eth),
        }
    }

    /// Dos MIC de Michael malos en un minuto son un ataque: se corta (802.11
    /// 12.5.2.4).
    pub fn fallo_michael(&mut self, mac: &Mac, grupo: bool, ahora: i64) {
        self.michael.retain(|t| ahora.saturating_sub(*t) < 60 * SEGUNDO);
        self.michael.push(ahora);
        self.anotar(format!("falló el MIC de TKIP de una trama de {}", red::cliente::texto_mac(mac)));
        let Some(k) = self.otras.iter().position(|o| o.es_suya(mac)) else { return };
        if self.otras[k].e.interfaz == ESTACION {
            let aviso = self.union.as_ref().and_then(|u| u.sup.as_ref()).and_then(|s| s.avisar_michael(grupo));
            if let Some(a) = aviso {
                self.mandar_eapol(k, &a, ahora);
            }
        }
        if self.michael.len() < 2 {
            return;
        }
        let texto = "dos tramas con el MIC de TKIP malo en un minuto: alguien ataca la red; se corta un minuto";
        if self.otras[k].e.interfaz == ESTACION {
            self.soltar_conexion(Some(motivo::MIC), texto);
            self.proximo_intento = ahora + 60 * SEGUNDO;
        } else {
            let id = self.otras[k].e.id;
            self.echar(id, motivo::MIC, texto);
        }
    }

    // --- Gestión ----------------------------------------------------------------------------------------

    /// Abre y comprueba una de gestión, y la reparte.
    fn de_gestion(&mut self, k: Option<usize>, mut t: Trama, c: &Cabecera, ahora: i64) {
        if matches!(c.subtipo, gestion::BALIZA | gestion::RESPUESTA_SONDA) {
            return self.baliza(k, t, c, ahora);
        }
        let mut probada = false;
        if let Some(k) = k {
            let interfaz = self.otras[k].e.interfaz;
            if es_grupo(&c.a1) {
                let enlace = t.enlace.unwrap_or(0);
                if let Some(n) = LlaveGestion::indice_de(&t.datos)
                    && let Some(l) = self.grupo(interfaz, enlace).de_integridad(n)
                {
                    if l.comprobar(&mut t.datos).is_err() {
                        return;
                    }
                    probada = true;
                }
            } else if c.protegida() || t.marcas & recibida::DESCIFRADA != 0 {
                let mirar = !self.hace(descarga::REPETIDAS);
                match self.otras[k].clave.as_mut().map(|p| desvestir(p, &mut t, mirar)) {
                    Some(Ok(_)) => probada = true,
                    _ => return,
                }
            }
        } else if c.protegida() {
            return;
        }
        let Some(cuerpo) = t.datos.get(c.largo..).map(<[u8]>::to_vec) else { return };
        let interfaz = k.map(|k| self.otras[k].e.interfaz);
        if self.punto.is_some() && interfaz != Some(ESTACION) && (c.a1 == self.mac_de(PUNTO) || c.a1 == DIFUSION) {
            self.gestion_de_cliente(k, &t, c, &cuerpo, probada, ahora);
        } else if self.union.is_some() {
            self.gestion_del_punto(k, c, &cuerpo, probada, ahora);
        }
    }

    /// Manda las tramas nulas que pide el ahorro de energía.
    pub fn hacer_siesta(&mut self, que: Option<Avisar>) {
        let Some(que) = que else { return };
        let Some((bssid, aid, id)) = self.union.as_ref().map(|u| (u.enlaces[0].red.bssid, u.aid, u.estacion)) else { return };
        let Some(k) = self.indice_de(id) else { return };
        let propia = self.mac_de(ESTACION);
        let (mut t, marca) = match que {
            Avisar::Duermo => (trama::nula(&bssid, &propia, true, None), MARCA_DUERMO),
            Avisar::Despierto => (trama::nula(&bssid, &propia, false, None), 0),
            Avisar::Poll => (trama::ps_poll(&bssid, &propia, aid), 0),
            Avisar::Disparo(a) => (trama::nula(&bssid, &propia, true, Some([1, 0, 5, 6][a as usize])), 0),
        };
        if que != Avisar::Poll && !self.hace(descarga::NUMERA) {
            let n = self.numero();
            numerar(&mut t, n, 0);
        }
        let datos = con_hueco(&[&t], usize::from(self.caps.hueco));
        let mut e = Envio::nuevo(&datos, Formato::Dot11, ESTACION);
        e.estacion = Some(self.otras[k].e.id);
        e.acceso = Acceso::Voz;
        e.marca = marca;
        if let Err(x) = self.chip.transmitir(&e) {
            self.no_salio("una trama del ahorro de energía", x);
        }
    }

    /// Mbit/s para informar a `red`: lo último que rindió el envío.
    pub fn velocidad(&self, k: usize) -> u32 {
        let o = &self.otras[k];
        o.control.as_ref().and_then(|c| c.actual()).or(o.tasa_tx).map_or(0, |t| t.mbps())
    }
}
