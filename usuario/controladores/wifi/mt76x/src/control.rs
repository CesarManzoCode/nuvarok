//! Lo que el servicio de Wi-Fi le pide al MT76x2.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::familias::wifi::{
    Ahorro,
    AccionBa, Acceso, Baliza, Banda, Buscar, Canal, Capacidades, Cifrado, Clave, Contadores, ControladorWifi, Enlace, Envio, ErrorTx, Estacion,
    EstadoEstacion, Evento, Filtro, Formato, Interfaz, Mac, MedidasEstacion, Modo, Novedades, Region, TASAS_LEGADAS, Tasa, UsoClave, cambio,
};
use controlador::familias::{Comun, Reanudacion};
use controlador::{Causa, Fallo};
use mediatek_wifi::junta;
use mediatek_wifi::recorrido::{Recorrido, baliza_con_tim};
use mediatek_wifi::registros::Bus;
use mediatek_wifi::tablas::{MEDIATEK, bssid, edca, proteccion, ranura_y_preambulo, umbral_rts};
use mediatek_wifi::{tasas, trama};

use crate::chip::{Chip, ESTACIONES, FILTRO, Par, Vif, ahora};
use crate::eeprom::LeerEeprom;
use crate::mac;
use crate::medio::{INFO_80211, INFO_EDCA, INFO_SIN_IV, Medio, cola_de};
use crate::regs as r;

/// Lo más que se deja juntar en un A-MSDU: lo que cabe en un envío.
const JUNTA: u16 = 3839;

/// El máximo de una baliza con su TXWI.
const BALIZA_MAXIMA: usize = 1024;

fn sin_interfaz(id: u8) -> Fallo {
    Fallo::nuevo(Causa::Argumento, format!("la interfaz {} no está puesta", id))
}

impl<M: Medio + LeerEeprom> Chip<M> {
    fn vif(&self, interfaz: u8) -> Result<usize, Fallo> {
        self.vifs.iter().position(|v| v.id == interfaz).ok_or_else(|| sin_interfaz(interfaz))
    }

    fn listo(&self) -> Result<(), Fallo> {
        if let Some(p) = &self.perdido {
            return Err(Fallo::nuevo(Causa::Ausente, p.clone()));
        }
        if self.suspendida {
            return Err(Fallo::nuevo(Causa::Suspendido, "el chip está dormido"));
        }
        Ok(())
    }

    fn pasar_al_canal(&mut self, n: usize) -> Result<(), Fallo> {
        let Some(c) = self.vifs.get(n).and_then(|v| v.contexto) else { return Ok(()) };
        let Some(canal) = self.contextos.iter().find(|(i, _)| *i == c).map(|(_, c)| *c) else { return Ok(()) };
        if self.canal != Some(canal) && self.recorrido.is_none() {
            self.sintonizar(&canal, false)?;
        }
        Ok(())
    }

    fn poner_edca(&mut self, enlace: &Enlace) {
        for acceso in Acceso::TODOS {
            edca(&mut self.m, cola_de(acceso) as u32, &enlace.edca[acceso as usize]);
        }
    }

    fn quitar_par(&mut self, n: usize) {
        if n >= self.pares.len() {
            return;
        }
        let p = self.pares.remove(n);
        mac::clave_de_fila(&mut self.m, p.fila, None);
        mac::poner_fila(&mut self.m, p.fila, 0, &[0; 6]);
    }

    fn quitar_vif(&mut self, n: usize) {
        if n >= self.vifs.len() {
            return;
        }
        let v = self.vifs.remove(n);
        while let Some(p) = self.pares.iter().position(|p| p.datos.interfaz == v.id) {
            self.quitar_par(p);
        }
        for k in 0..4 {
            mac::clave_compartida(&mut self.m, v.bss, k, 0, &[0; 32]);
        }
        mac::clave_de_fila(&mut self.m, mac::fila_de_grupo(v.bss), None);
        if v.modo == Modo::PuntoAcceso {
            self.balizar(false, 0);
        }
        if v.modo == Modo::Monitor {
            self.filtrar_con(FILTRO);
        }
        if self.recorrido.as_ref().is_some_and(|x| x.que.interfaz == v.id) {
            self.recorrido = None;
        }
    }

    fn filtrar_con(&mut self, v: u32) {
        self.filtro = v;
        self.m.escribir(r::RX_FILTR_CFG, v);
    }

    fn balizar(&mut self, si: bool, intervalo: u16) {
        let bits = 1 << 16 | 1 << 19 | 1 << 20;
        if si {
            // El intervalo va en 1/16 de TU.
            self.m.cambiar(r::BEACON_TIME_CFG, 0xffff, u32::from(intervalo) << 4);
            self.m.poner(r::BEACON_TIME_CFG, bits | 3 << 17);
        } else {
            self.m.quitar(r::BEACON_TIME_CFG, bits);
            self.m.escribir(r::BCN_BYPASS_MASK, 0xffff);
        }
    }

    /// Escribe la baliza, con su TIM, en la memoria de balizas del chip.
    fn mandar_baliza(&mut self, n: usize) -> Result<(), Fallo> {
        let Some(v) = self.vifs.get(n) else { return Ok(()) };
        let Some(b) = &v.baliza else { return Ok(()) };
        let t = baliza_con_tim(b, &v.tim);
        let cinco = self.canal.is_some_and(|c| c.banda != Banda::G2);
        let baja = tasas::mas_baja(v.enlace.tasas_basicas, cinco);
        let tasa = Tasa::Legado { x100k: TASAS_LEGADAS.get(baja).copied().unwrap_or(10), preambulo_corto: false };
        let banda = self.canal.map(|c| c.banda).unwrap_or(Banda::G2);
        let e = mac::Envio {
            fila: mac::SIN_FILA,
            tasa: mac::tasa_de_envio(&tasa, banda),
            acuse: false,
            agregacion: None,
            marca: 0,
            baliza: true,
            ldpc: false,
            cadenas: self.cadenas(),
        };
        let p = mac::armar(&e, &t).ok_or_else(|| Fallo::protocolo("la baliza no es una trama 802.11"))?;
        if p.len() > BALIZA_MAXIMA {
            return Err(Fallo::no_soportado("una baliza de más de 1000 bytes"));
        }
        // Que no salga a medio escribir.
        self.m.escribir(r::BCN_BYPASS_MASK, 0xffff);
        self.m.escribir(r::BCN_OFFSET_BASE, 0);
        for (i, c) in p.chunks(4).enumerate() {
            let mut w = [0u8; 4];
            w[..c.len()].copy_from_slice(c);
            self.m.escribir(mac::BALIZAS + (i * 4) as u32, u32::from_le_bytes(w));
        }
        // Con una sola baliza, el primer espacio es el bit 7.
        self.m.escribir(r::BCN_BYPASS_MASK, 0xff7f);
        Ok(())
    }

    fn transmitir_trama(&mut self, envio: &Envio<'_>) -> Result<(), ErrorTx> {
        if self.perdido.is_some() {
            return Err(ErrorTx::Ausente);
        }
        if self.suspendida || !self.encendida {
            return Err(ErrorTx::Suspendido);
        }
        if envio.formato != Formato::Dot11 || (envio.fuera_de_canal.is_some() && self.permanencia.is_none()) {
            return Err(ErrorTx::NoSoportado);
        }
        let n = self.vifs.iter().position(|v| v.id == envio.interfaz).ok_or(ErrorTx::Desconocida)?;
        let c = trama::Cabecera::de(envio.datos).ok_or(ErrorTx::Medida)?;
        let (grupo, secuencia, tid) = (trama::es_grupo(&c.direccion1()), c.secuencia(), envio.tid.or_else(|| c.tid()));
        let par = match envio.estacion {
            Some(id) => Some(self.pares.iter().position(|p| p.datos.id == id).ok_or(ErrorTx::Desconocida)?),
            None => None,
        };
        let bss = self.vifs[n].bss;
        let de_grupo = matches!(envio.clave, Some((_, false)));
        let fila = match par.and_then(|p| self.pares.get(p)) {
            Some(p) if !de_grupo => p.fila,
            _ if de_grupo => mac::fila_de_grupo(bss),
            _ => mac::SIN_FILA,
        };
        let banda = self.canal.map(|c| c.banda).unwrap_or(Banda::G2);
        let pedida = envio.tasas.first().map(|i| i.tasa).unwrap_or_else(|| {
            let baja = tasas::mas_baja(self.vifs[n].enlace.tasas_basicas, banda != Banda::G2);
            Tasa::Legado { x100k: TASAS_LEGADAS.get(baja).copied().unwrap_or(10), preambulo_corto: false }
        });
        let ventana = match (par.and_then(|p| self.pares.get(p)), tid) {
            (Some(p), Some(t)) if envio.agregable && c.es_datos() && !grupo => {
                let v = p.ventanas[usize::from(t & 7)];
                let densidad = p.datos.enlaces.first().and_then(|e| e.ht).map(|h| h[2] >> 2 & 7).unwrap_or(0);
                (v > 0).then_some((v.saturating_sub(1), densidad))
            }
            _ => None,
        };
        let marca = self.marcar(envio.marca, envio.estacion);
        let e = mac::Envio {
            fila,
            tasa: mac::tasa_de_envio(&pedida, banda),
            acuse: !envio.sin_acuse && !grupo,
            agregacion: ventana,
            marca,
            baliza: false,
            ldpc: par.and_then(|p| self.pares.get(p)).is_some_and(|p| p.datos.enlaces.first().and_then(|e| e.ht).is_some_and(|h| h[0] & 1 != 0)) && self.rev >= 0x22,
            cadenas: if self.cero { 0 } else if self.rev >= 0x33 { 0x13 } else { 0x93 },
        };
        let p = mac::armar(&e, envio.datos).ok_or(ErrorTx::Medida)?;
        let mut info = INFO_80211 | INFO_EDCA;
        if envio.clave.is_none() {
            info |= INFO_SIN_IV;
        }
        self.m.transmitir(&p, info, envio.acceso)?;
        if let (Some(p), Some(t)) = (par, tid)
            && let Some(p) = self.pares.get_mut(p)
        {
            p.secuencia[usize::from(t & 7)] = secuencia >> 4;
        }
        self.cuentas.tx_tramas = self.cuentas.tx_tramas.saturating_add(1);
        self.cuentas.tx_bytes = self.cuentas.tx_bytes.saturating_add(envio.datos.len() as u64);
        Ok(())
    }
}

impl<M: Medio + LeerEeprom> Comun for Chip<M> {
    fn describir(&self) -> String {
        format!("MediaTek MT{:04x} ({})", self.chip, if self.m.es_usb() { "USB" } else { "PCIe" })
    }

    fn diario(&self) -> Vec<String> {
        let mut v = self.diario.lineas().to_vec();
        if let Some(p) = &self.perdido {
            v.push(format!("apagado: {}", p));
        }
        v
    }

    fn ausente(&self) -> bool {
        Bus::ausente(&self.m)
    }

    fn suspender(&mut self) -> Vec<String> {
        self.dejar_de_vigilar();
        if self.encendida {
            self.apagar_mac();
        }
        // Radio apagada en el MCU.
        let mut e = mediatek_wifi::bytes::Escritor::nuevo();
        e.le32(0x30).le32(0);
        // El MT76x0 se apaga cortando su dominio; el MT76x2, con una orden.
        let r = if self.cero {
            self.energia0(false, false)
        } else {
            self.m.orden(20, &e.fin(), false)
        };
        let notas = match r {
            Ok(()) => Vec::new(),
            Err(f) => alloc::vec![format!("apagar la radio: {}", f)],
        };
        self.m.detener();
        self.suspendida = true;
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.m.despertar_bus()?;
        self.olvidar();
        self.eventos.clear();
        self.arrancar()?;
        self.suspendida = false;
        self.perdido = None;
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: alloc::vec![String::from("firmware cargado de nuevo")] })
    }
}

impl<M: Medio + LeerEeprom> ControladorWifi for Chip<M> {
    fn chip(&self) -> String {
        format!("MT{:04x}", self.chip)
    }

    fn mac(&self) -> Mac {
        self.mac
    }

    fn capacidades(&self) -> Capacidades {
        Chip::capacidades(self)
    }

    fn encender(&mut self) -> Result<(), Fallo> {
        self.listo()?;
        if !self.encendida {
            self.encender_mac()?;
        }
        Ok(())
    }

    fn apagar(&mut self) -> Result<(), Fallo> {
        self.listo()?;
        while !self.vifs.is_empty() {
            self.quitar_vif(0);
        }
        self.recorrido = None;
        self.permanencia = None;
        self.dejar_de_vigilar();
        self.contextos.clear();
        self.canal = None;
        if self.encendida {
            self.apagar_mac();
        }
        Ok(())
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Novedades {
        self.recoger(numero)
    }

    fn revisar(&mut self) -> Novedades {
        self.recoger(u32::MAX)
    }

    fn transmitir(&mut self, envio: &Envio<'_>) -> Result<(), ErrorTx> {
        self.transmitir_trama(envio)
    }

    fn poner_interfaz(&mut self, i: &Interfaz) -> Result<(), Fallo> {
        self.listo()?;
        if let Some(n) = self.vifs.iter().position(|v| v.id == i.id) {
            self.quitar_vif(n);
        }
        let base = if self.vifs.is_empty() {
            if i.modo != Modo::Monitor {
                self.poner_direccion(i.mac);
            }
            i.mac
        } else {
            self.vifs[0].mac
        };
        // El índice sale de cómo se diferencia su MAC de la primera.
        let mut indice = if i.mac == base { 0 } else { 1 + (((base[0] ^ i.mac[0]) >> 2) & 7) };
        if i.modo == Modo::Estacion {
            indice += 8;
        }
        if (i.modo == Modo::PuntoAcceso && indice > 7) || self.vifs.iter().any(|v| v.bss == indice && v.modo != Modo::Monitor) {
            return Err(Fallo::no_soportado("esa combinación de interfaces y direcciones"));
        }
        let mut enlace = Enlace { mac: i.mac, ..Enlace::default() };
        if i.modo == Modo::PuntoAcceso {
            enlace.bssid = i.mac;
        }
        if i.modo == Modo::Monitor {
            self.filtrar_con(0);
        } else {
            mac::poner_fila(&mut self.m, mac::fila_de_grupo(indice), indice, &[0; 6]);
        }
        self.vifs.push(Vif { id: i.id, modo: i.modo, mac: i.mac, bss: indice, enlace, contexto: None, baliza: None, tim: [0; 251] });
        Ok(())
    }

    fn quitar_interfaz(&mut self, id: u8) -> Result<(), Fallo> {
        self.listo()?;
        let n = self.vif(id)?;
        self.quitar_vif(n);
        Ok(())
    }

    fn poner_contexto(&mut self, id: u8, canal: &Canal) -> Result<(), Fallo> {
        if canal.ancho.mhz() > 80 {
            return Err(Fallo::no_soportado("canales de más de 80 MHz"));
        }
        match self.contextos.iter_mut().find(|(i, _)| *i == id) {
            Some((_, c)) => *c = *canal,
            None => self.contextos.push((id, *canal)),
        }
        if let Some(n) = self.vifs.iter().position(|v| v.contexto == Some(id)) {
            self.pasar_al_canal(n)?;
        }
        Ok(())
    }

    fn quitar_contexto(&mut self, id: u8) -> Result<(), Fallo> {
        self.contextos.retain(|(i, _)| *i != id);
        for v in &mut self.vifs {
            if v.contexto == Some(id) {
                v.contexto = None;
            }
        }
        Ok(())
    }

    fn ligar_contexto(&mut self, interfaz: u8, _enlace: u8, contexto: Option<u8>) -> Result<(), Fallo> {
        let n = self.vif(interfaz)?;
        self.vifs[n].contexto = contexto;
        self.pasar_al_canal(n)
    }

    fn proteger(&mut self, interfaz: u8, _enlace: u8, mhz: Option<u16>, ms: u16) -> Result<(), Fallo> {
        self.listo()?;
        let n = self.vif(interfaz)?;
        if ms == 0 {
            if self.permanencia.take().is_some() {
                self.volver_al_canal();
                self.eventos.push(Evento::FinProteccion { interfaz });
                self.avisarse();
            }
            return Ok(());
        }
        // Sin frecuencia, es el canal del enlace.
        let propio = self.vifs[n].contexto.and_then(|c| self.contextos.iter().find(|(i, _)| *i == c).map(|(_, c)| *c));
        let canal = match mhz {
            Some(mhz) => propio
                .filter(|c| c.primario == mhz)
                .or_else(|| Canal::de_20(mhz))
                .ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("{} MHz no es un canal", mhz)))?,
            None => propio.ok_or_else(|| Fallo::no_soportado("retener un canal sin haberlo elegido"))?,
        };
        if self.canal != Some(canal) {
            self.sintonizar(&canal, false)?;
        }
        self.permanencia = Some((interfaz, ahora().saturating_add(i64::from(ms) * 1_000_000)));
        // La radio ya está en el canal.
        self.eventos.push(Evento::Protegido { interfaz });
        self.avisarse();
        Ok(())
    }

    fn fijar_region(&mut self, region: &Region) -> Result<(), Fallo> {
        self.region = Some(region.clone());
        if let Some(c) = self.canal {
            self.poner_potencia(&c);
        }
        Ok(())
    }

    fn buscar_radar(&mut self, _interfaz: u8, canal: &Canal, ms: u32) -> Result<(), Fallo> {
        self.listo()?;
        if !self.encendida {
            return Err(Fallo::nuevo(Causa::Suspendido, "la radio está apagada"));
        }
        if let Some(x) = self.recorrido.take() {
            self.eventos.push(Evento::FinBusqueda { interfaz: x.que.interfaz, cancelada: true });
        }
        self.oir_radar(canal, ms)?;
        self.programar_reloj();
        Ok(())
    }

    fn buscar(&mut self, que: &Buscar) -> Result<(), Fallo> {
        self.listo()?;
        if !self.encendida {
            return Err(Fallo::nuevo(Causa::Suspendido, "la radio está apagada"));
        }
        self.vif(que.interfaz)?;
        self.permanencia = None;
        self.recorrido = Some(Recorrido::nuevo(que));
        self.seguir_recorrido();
        self.avisarse();
        Ok(())
    }

    fn cancelar_busqueda(&mut self, interfaz: u8) -> Result<(), Fallo> {
        if self.recorrido.take().is_some() {
            self.volver_al_canal();
            self.eventos.push(Evento::FinBusqueda { interfaz, cancelada: true });
            self.avisarse();
        }
        Ok(())
    }

    fn configurar_enlace(&mut self, interfaz: u8, enlace: &Enlace, cambios: u32) -> Result<(), Fallo> {
        self.listo()?;
        let n = self.vif(interfaz)?;
        self.vifs[n].enlace = enlace.clone();
        if cambios & cambio::BSSID != 0 {
            bssid(&mut self.m, self.vifs[n].bss, &enlace.bssid);
        }
        if cambios & (cambio::ERP | cambio::ASOCIADO) != 0 {
            ranura_y_preambulo(&mut self.m, enlace.ranura_corta, enlace.preambulo_corto);
        }
        if cambios & (cambio::ERP | cambio::HT | cambio::ASOCIADO) != 0 {
            proteccion(&mut self.m, enlace.proteger_erp, enlace.modo_ht);
        }
        if cambios & (cambio::EDCA | cambio::ASOCIADO) != 0 {
            let copia = enlace.clone();
            self.poner_edca(&copia);
        }
        Ok(())
    }

    /// El ahorro lo lleva el servicio, avisando al punto con nulas. El chip sigue
    /// escuchando: no hay con qué dormirlo entre balizas.
    fn ahorro(&mut self, interfaz: u8, _como: &Ahorro) -> Result<(), Fallo> {
        self.listo()?;
        let n = self.vif(interfaz)?;
        if self.vifs.get(n).is_none_or(|v| v.modo != Modo::Estacion) {
            return Err(Fallo::no_soportado("el ahorro de energía fuera del modo estación"));
        }
        Ok(())
    }

    fn estacion(&mut self, e: &Estacion, estado: EstadoEstacion) -> Result<(), Fallo> {
        let _ = estado;
        self.listo()?;
        let n = self.vif(e.interfaz)?;
        let bss = self.vifs[n].bss;
        if let Some(p) = self.pares.iter_mut().find(|p| p.datos.id == e.id) {
            p.datos = e.clone();
            return Ok(());
        }
        let Some(fila) = (0..ESTACIONES as u8).find(|f| self.pares.iter().all(|p| p.fila != *f)) else {
            return Err(Fallo::nuevo(Causa::Lleno, "la tabla de estaciones está llena"));
        };
        let dir = e.enlaces.first().map(|x| x.mac).unwrap_or(e.mac);
        mac::clave_de_fila(&mut self.m, fila, None);
        mac::poner_fila(&mut self.m, fila, bss, &dir);
        mac::retener_fila(&mut self.m, fila, false);
        self.eventos.push(junta::inicial(e.id, JUNTA));
        self.avisarse();
        self.pares.push(Par {
            junta: 0,
            fila,
            datos: e.clone(),
            senal: 0,
            tasa_rx: None,
            tasa_tx: None,
            ultima: ahora(),
            reintentos: 0,
            fallidas: 0,
            secuencia: [0; 8],
            ventanas: [0; 8],
        });
        Ok(())
    }

    fn quitar_estacion(&mut self, id: u16) -> Result<(), Fallo> {
        self.listo()?;
        if let Some(n) = self.pares.iter().position(|p| p.datos.id == id) {
            self.quitar_par(n);
        }
        Ok(())
    }

    fn poner_clave(&mut self, c: &Clave) -> Result<UsoClave, Fallo> {
        self.listo()?;
        let n = self.vif(c.interfaz)?;
        let (bss, punto) = (self.vifs[n].bss, self.vifs[n].modo == Modo::PuntoAcceso);
        let codigo = mac::codigo_de_cifrado(c.cifrado).ok_or_else(|| Fallo::no_soportado("un cifrado que hace el servicio"))?;
        // La difusión cifrada de un punto de acceso la prepara el servicio.
        if c.indice > 3 || (punto && c.estacion.is_none()) {
            return Err(Fallo::no_soportado("esa clave en el chip"));
        }
        let mut material = [0u8; 32];
        let largo = c.clave.len().min(32);
        material[..largo].copy_from_slice(&c.clave[..largo]);
        // En TKIP el chip quiere primero el MIC de lo que envía.
        if c.cifrado == Cifrado::Tkip && !punto {
            material[16..32].rotate_left(8);
        }
        let de_pareja = c.estacion.is_some();
        let k = mac::ClaveChip { codigo, indice: c.indice, de_pareja, material: &material, pn: 1 };
        match c.estacion {
            Some(id) => {
                let p = self.pares.iter().find(|p| p.datos.id == id).ok_or_else(|| Fallo::nuevo(Causa::Argumento, "la estación no está puesta"))?;
                mac::clave_de_fila(&mut self.m, p.fila, Some(&k));
            }
            None => {
                mac::clave_de_fila(&mut self.m, mac::fila_de_grupo(bss), Some(&k));
                mac::clave_compartida(&mut self.m, bss, c.indice, codigo, &material);
            }
        }
        material.fill(0);
        Ok(UsoClave::default())
    }

    fn quitar_clave(&mut self, interfaz: u8, estacion: Option<u16>, _enlace: u8, indice: u8) -> Result<(), Fallo> {
        self.listo()?;
        let n = self.vif(interfaz)?;
        let bss = self.vifs[n].bss;
        match estacion {
            Some(id) => {
                if let Some(p) = self.pares.iter().find(|p| p.datos.id == id) {
                    mac::clave_de_fila(&mut self.m, p.fila, None);
                }
            }
            None => mac::clave_compartida(&mut self.m, bss, indice & 3, 0, &[0; 32]),
        }
        Ok(())
    }

    fn agregacion(&mut self, estacion: u16, tid: u8, accion: AccionBa) -> Result<u16, Fallo> {
        self.listo()?;
        if let Some(p) = self.pares.iter_mut().find(|p| p.datos.id == estacion)
            && let Some(aviso) = junta::aviso(estacion, &mut p.junta, tid, &accion, JUNTA)
        {
            self.eventos.push(aviso);
            self.avisarse();
        }
        let tid = usize::from(tid & 7);
        let p = self.pares.iter_mut().find(|p| p.datos.id == estacion).ok_or_else(|| Fallo::nuevo(Causa::Argumento, "la estación no está puesta"))?;
        let siguiente = (p.secuencia[tid] + 1) & 0xfff;
        Ok(match accion {
            AccionBa::PrepararEnvio => siguiente,
            AccionBa::RecibirDesde { ventana, .. } => {
                MEDIATEK.agregar_al_recibir(&mut self.m, p.fila, tid as u8, true);
                ventana.min(64)
            }
            AccionBa::DejarDeRecibir => {
                MEDIATEK.agregar_al_recibir(&mut self.m, p.fila, tid as u8, false);
                0
            }
            AccionBa::Enviar { ventana, .. } => {
                p.ventanas[tid] = ventana.min(63) as u8;
                u16::from(p.ventanas[tid])
            }
            AccionBa::DejarDeEnviar => {
                p.ventanas[tid] = 0;
                0
            }
        })
    }

    fn medidas(&mut self, estacion: u16) -> Option<MedidasEstacion> {
        let p = self.pares.iter().find(|p| p.datos.id == estacion)?;
        Some(MedidasEstacion {
            senal: p.senal,
            tasa_tx: p.tasa_tx,
            tasa_rx: p.tasa_rx,
            tx_reintentos: p.reintentos,
            tx_fallidas: p.fallidas,
            sin_actividad_ms: u32::try_from(ahora().saturating_sub(p.ultima) / 1_000_000).unwrap_or(u32::MAX),
        })
    }

    fn fijar_umbrales(&mut self, rts: Option<u16>, fragmentar: Option<u16>) -> Result<(), Fallo> {
        if fragmentar.is_some() {
            return Err(Fallo::no_soportado("fragmentar en el chip"));
        }
        umbral_rts(&mut self.m, rts);
        Ok(())
    }

    fn fijar_baliza(&mut self, interfaz: u8, _enlace: u8, baliza: Option<&Baliza>) -> Result<(), Fallo> {
        self.listo()?;
        let n = self.vif(interfaz)?;
        if self.vifs[n].modo != Modo::PuntoAcceso {
            return Err(Fallo::no_soportado("balizas fuera del modo punto de acceso"));
        }
        self.vifs[n].baliza = baliza.cloned();
        match baliza {
            Some(b) => {
                self.mandar_baliza(n)?;
                self.balizar(true, b.intervalo);
            }
            None => self.balizar(false, 0),
        }
        Ok(())
    }

    fn fijar_tim(&mut self, interfaz: u8, aid: u16, hay: bool) -> Result<(), Fallo> {
        let n = self.vif(interfaz)?;
        let Some(byte) = self.vifs[n].tim.get_mut(usize::from(aid / 8)) else {
            return Err(Fallo::nuevo(Causa::Argumento, "un AID fuera del mapa TIM"));
        };
        let antes = *byte;
        let bit = 1u8 << (aid % 8);
        *byte = if hay { antes | bit } else { antes & !bit };
        if *byte != antes { self.mandar_baliza(n) } else { Ok(()) }
    }

    fn filtrar(&mut self, f: &Filtro) -> Result<(), Fallo> {
        self.listo()?;
        // Cada bit puesto descarta: FCS mala, ajenas, otros BSS y control.
        let mut v = FILTRO;
        if f.fcs_mal {
            v &= !1;
        }
        if f.ajenas {
            v &= !(1 << 2);
        }
        if f.otras_balizas || f.ajenas {
            v &= !(1 << 3);
        }
        if f.control {
            v &= !(0x1ff << 8);
        }
        self.filtrar_con(v);
        Ok(())
    }

    fn contadores(&self) -> Contadores {
        self.cuentas.clone()
    }
}
