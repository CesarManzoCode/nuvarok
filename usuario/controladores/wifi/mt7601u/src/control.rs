//! Lo que el servicio de Wi-Fi le pide al MT7601U: estación y monitor.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::familias::wifi::{
    Ahorro,
    AccionBa, Acceso, Banda, Buscar, Canal, Capacidades, Cifrado, Clave, Contadores, ControladorWifi, Enlace, Envio, ErrorTx, Estacion,
    EstadoEstacion, Evento, Filtro, Formato, Interfaz, Mac, MedidasEstacion, Modo, Novedades, Region, TASAS_LEGADAS, Tasa, UsoClave, cambio,
};
use controlador::familias::{Comun, Reanudacion};
use controlador::{Causa, Fallo};
use mediatek_wifi::junta;
use mediatek_wifi::recorrido::Recorrido;
use mediatek_wifi::registros::Bus;
use mediatek_wifi::tablas::{ClaveChip, MEDIATEK, bssid, codigo_de_cifrado, direccion, edca, proteccion, ranura_y_preambulo, umbral_rts};
use mediatek_wifi::{tasas, trama};

use crate::bus::{INFO_80211, INFO_EDCA, INFO_SIN_IV};
use crate::chip::{Chip, ESTACIONES, FILA_DE_GRUPO, FILTRO, Par, Vif, ahora};
use crate::mac;
use crate::regs as r;

/// Lo más que se deja juntar en un A-MSDU: lo que cabe en un envío.
const JUNTA: u16 = 3839;

fn sin_interfaz(id: u8) -> Fallo {
    Fallo::nuevo(Causa::Argumento, format!("la interfaz {} no está puesta", id))
}

fn sin_estacion() -> Fallo {
    Fallo::nuevo(Causa::Argumento, "la estación no está puesta")
}

impl Chip {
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

    fn filtrar_con(&mut self, v: u32) {
        self.filtro = v;
        self.m.escribir(r::RX_FILTR_CFG, v);
    }

    fn pasar_al_canal(&mut self, n: usize) -> Result<(), Fallo> {
        let Some(c) = self.vifs.get(n).and_then(|v| v.contexto) else { return Ok(()) };
        let Some(canal) = self.contextos.iter().find(|(i, _)| *i == c).map(|(_, c)| *c) else { return Ok(()) };
        if self.canal != Some(canal) && self.recorrido.is_none() {
            self.sintonizar(&canal, false)?;
        }
        Ok(())
    }

    fn quitar_par(&mut self, n: usize) {
        if n >= self.pares.len() {
            return;
        }
        let p = self.pares.remove(n);
        MEDIATEK.clave_de_fila(&mut self.m, p.fila, None);
        MEDIATEK.poner_fila(&mut self.m, p.fila, 0, &[0; 6]);
        self.ajustar_largo_de_ampdu();
    }

    fn quitar_vif(&mut self, n: usize) {
        if n >= self.vifs.len() {
            return;
        }
        let v = self.vifs.remove(n);
        while let Some(p) = self.pares.iter().position(|p| p.datos.interfaz == v.id) {
            self.quitar_par(p);
        }
        if v.modo == Modo::Monitor {
            self.filtrar_con(FILTRO);
        } else {
            for k in 0..4 {
                MEDIATEK.clave_compartida(&mut self.m, 0, k, 0, &[0; 32]);
            }
            MEDIATEK.clave_de_fila(&mut self.m, FILA_DE_GRUPO, None);
            self.m.quitar(r::BEACON_TIME_CFG, 0x000f_0000);
        }
        if self.recorrido.as_ref().is_some_and(|x| x.que.interfaz == v.id) {
            self.recorrido = None;
        }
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
        let fila = match par.and_then(|p| self.pares.get(p)) {
            _ if matches!(envio.clave, Some((_, false))) => FILA_DE_GRUPO,
            Some(p) => p.fila,
            None => 0xff,
        };
        let pedida = envio.tasas.first().map(|i| i.tasa).unwrap_or_else(|| {
            let baja = self.vifs.get(n).map(|v| tasas::mas_baja(v.enlace.tasas_basicas, false)).unwrap_or(0);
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
        let numero = self.marcar(envio.marca, envio.estacion);
        let e = mac::Envio { fila, tasa: mac::tasa_de_envio(&pedida), acuse: !envio.sin_acuse && !grupo, agregacion: ventana, numero };
        let p = mac::armar(&e, envio.datos).ok_or(ErrorTx::Medida)?;
        let mut info = INFO_80211 | INFO_EDCA;
        if envio.clave.is_none() {
            info |= INFO_SIN_IV;
        }
        self.m.transmitir(&p, info, envio.acceso)?;
        if let Some(t) = tid
            && let Some(p) = par.and_then(|p| self.pares.get_mut(p))
        {
            p.secuencia[usize::from(t & 7)] = secuencia >> 4;
        }
        self.cuentas.tx_tramas = self.cuentas.tx_tramas.saturating_add(1);
        self.cuentas.tx_bytes = self.cuentas.tx_bytes.saturating_add(envio.datos.len() as u64);
        Ok(())
    }
}

impl Comun for Chip {
    fn describir(&self) -> String {
        String::from("MediaTek MT7601U (USB)")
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
        self.parar();
        self.suspendida = true;
        Vec::new()
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.olvidar();
        self.eventos.clear();
        self.arrancar()?;
        self.suspendida = false;
        self.perdido = None;
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: alloc::vec![String::from("firmware cargado de nuevo")] })
    }
}

impl ControladorWifi for Chip {
    fn chip(&self) -> String {
        String::from("MT7601U")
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
        self.contextos.clear();
        self.canal = None;
        if self.encendida {
            self.apagar_mac();
        }
        Ok(())
    }

    fn atender(&mut self, _numero: u32, _paquete: &Paquete) -> Novedades {
        self.recoger()
    }

    fn revisar(&mut self) -> Novedades {
        self.recoger()
    }

    fn transmitir(&mut self, envio: &Envio<'_>) -> Result<(), ErrorTx> {
        self.transmitir_trama(envio)
    }

    fn poner_interfaz(&mut self, i: &Interfaz) -> Result<(), Fallo> {
        self.listo()?;
        if let Some(n) = self.vifs.iter().position(|v| v.id == i.id) {
            self.quitar_vif(n);
        }
        match i.modo {
            Modo::Monitor => self.filtrar_con(0),
            Modo::Estacion => {
                if self.vifs.iter().any(|v| v.modo == Modo::Estacion) {
                    return Err(Fallo::no_soportado("una segunda interfaz de estación"));
                }
                direccion(&mut self.m, &i.mac);
                MEDIATEK.poner_fila(&mut self.m, FILA_DE_GRUPO, 0, &[0; 6]);
            }
            Modo::PuntoAcceso => return Err(Fallo::no_soportado("el modo punto de acceso en el MT7601U")),
        }
        let enlace = Enlace { mac: i.mac, ..Enlace::default() };
        self.vifs.push(Vif { id: i.id, modo: i.modo, enlace, contexto: None });
        Ok(())
    }

    fn quitar_interfaz(&mut self, id: u8) -> Result<(), Fallo> {
        self.listo()?;
        let n = self.vif(id)?;
        self.quitar_vif(n);
        Ok(())
    }

    fn poner_contexto(&mut self, id: u8, canal: &Canal) -> Result<(), Fallo> {
        if canal.banda != Banda::G2 || canal.ancho.mhz() > 40 {
            return Err(Fallo::no_soportado("un canal fuera de 2,4 GHz o de más de 40 MHz"));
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
        self.programar_reloj();
        self.eventos.push(Evento::Protegido { interfaz });
        self.avisarse();
        Ok(())
    }

    fn fijar_region(&mut self, region: &Region) -> Result<(), Fallo> {
        self.region = Some(region.clone());
        if let Some(c) = self.canal {
            // El canal se vuelve a poner con el máximo nuevo.
            self.sintonizar(&c, false)?;
        }
        Ok(())
    }

    fn buscar(&mut self, que: &Buscar) -> Result<(), Fallo> {
        self.listo()?;
        if !self.encendida {
            return Err(Fallo::nuevo(Causa::Suspendido, "la radio está apagada"));
        }
        self.vif(que.interfaz)?;
        if self.recorrido.is_none() {
            self.guardar_agc()?;
        }
        self.permanencia = None;
        self.recorrido = Some(Recorrido::nuevo(que));
        self.seguir_recorrido();
        self.avisarse();
        Ok(())
    }

    fn cancelar_busqueda(&mut self, interfaz: u8) -> Result<(), Fallo> {
        if self.recorrido.is_some() {
            self.terminar_recorrido(interfaz, true);
            self.avisarse();
        }
        Ok(())
    }

    fn configurar_enlace(&mut self, interfaz: u8, enlace: &Enlace, cambios: u32) -> Result<(), Fallo> {
        self.listo()?;
        let n = self.vif(interfaz)?;
        let estaba = self.vifs[n].enlace.asociado;
        self.vifs[n].enlace = enlace.clone();
        if cambios & cambio::BSSID != 0 {
            bssid(&mut self.m, 0, &enlace.bssid);
        }
        if cambios & (cambio::ERP | cambio::ASOCIADO) != 0 {
            ranura_y_preambulo(&mut self.m, enlace.ranura_corta, enlace.preambulo_corto);
        }
        if cambios & (cambio::ERP | cambio::HT | cambio::ASOCIADO) != 0 {
            proteccion(&mut self.m, enlace.proteger_erp, enlace.modo_ht);
        }
        if cambios & (cambio::EDCA | cambio::ASOCIADO) != 0 {
            for acceso in Acceso::TODOS {
                edca(&mut self.m, acceso as u32, &enlace.edca[acceso as usize]);
            }
        }
        if cambios & cambio::ASOCIADO != 0 {
            if enlace.asociado && !estaba {
                // El reloj TSF sigue al punto de acceso.
                let v = u32::from(enlace.intervalo) << 4 | 1 << 16 | 3 << 17 | 1 << 19;
                self.m.cambiar(r::BEACON_TIME_CFG, 0x000f_ffff, v);
                self.recalibrar_al_asociar()?;
            } else if !enlace.asociado {
                self.m.quitar(r::BEACON_TIME_CFG, 0x000f_0000);
            }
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

    fn estacion(&mut self, e: &Estacion, _estado: EstadoEstacion) -> Result<(), Fallo> {
        self.listo()?;
        self.vif(e.interfaz)?;
        if let Some(p) = self.pares.iter_mut().find(|p| p.datos.id == e.id) {
            p.datos = e.clone();
        } else {
            // La fila 0 queda para la difusión.
            let Some(fila) = (1..=ESTACIONES as u8).find(|f| self.pares.iter().all(|p| p.fila != *f)) else {
                return Err(Fallo::nuevo(Causa::Lleno, "la tabla de estaciones está llena"));
            };
            let dir = e.enlaces.first().map(|x| x.mac).unwrap_or(e.mac);
            MEDIATEK.clave_de_fila(&mut self.m, fila, None);
            MEDIATEK.poner_fila(&mut self.m, fila, 0, &dir);
            MEDIATEK.retener_fila(&mut self.m, fila, false);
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
                fallidas: 0,
                secuencia: [0; 8],
                ventanas: [0; 8],
            });
        }
        self.ajustar_largo_de_ampdu();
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
        self.vif(c.interfaz)?;
        let codigo = codigo_de_cifrado(c.cifrado).ok_or_else(|| Fallo::no_soportado("un cifrado que hace el servicio"))?;
        if c.indice > 3 {
            return Err(Fallo::no_soportado("esa clave en el chip"));
        }
        let mut material = [0u8; 32];
        let largo = c.clave.len().min(32);
        material[..largo].copy_from_slice(&c.clave[..largo]);
        // En TKIP el chip quiere primero el MIC de lo que envía.
        if c.cifrado == Cifrado::Tkip {
            material[16..32].rotate_left(8);
        }
        let k = ClaveChip { codigo, indice: c.indice, de_pareja: c.estacion.is_some(), material: &material, pn: 1 };
        match c.estacion {
            Some(id) => {
                let p = self.pares.iter().find(|p| p.datos.id == id).ok_or_else(sin_estacion)?;
                MEDIATEK.clave_de_fila(&mut self.m, p.fila, Some(&k));
            }
            None => {
                MEDIATEK.clave_de_fila(&mut self.m, FILA_DE_GRUPO, Some(&k));
                MEDIATEK.clave_compartida(&mut self.m, 0, c.indice, codigo, &material);
            }
        }
        material.fill(0);
        Ok(UsoClave::default())
    }

    fn quitar_clave(&mut self, interfaz: u8, estacion: Option<u16>, _enlace: u8, indice: u8) -> Result<(), Fallo> {
        self.listo()?;
        self.vif(interfaz)?;
        match estacion {
            Some(id) => {
                if let Some(p) = self.pares.iter().find(|p| p.datos.id == id) {
                    MEDIATEK.clave_de_fila(&mut self.m, p.fila, None);
                }
            }
            None => MEDIATEK.clave_compartida(&mut self.m, 0, indice & 3, 0, &[0; 32]),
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
        let tid = tid & 7;
        let t = usize::from(tid);
        let p = self.pares.iter_mut().find(|p| p.datos.id == estacion).ok_or_else(sin_estacion)?;
        Ok(match accion {
            AccionBa::PrepararEnvio => (p.secuencia[t] + 1) & 0xfff,
            AccionBa::RecibirDesde { ventana, .. } => {
                MEDIATEK.agregar_al_recibir(&mut self.m, p.fila, tid, true);
                ventana.min(64)
            }
            AccionBa::DejarDeRecibir => {
                MEDIATEK.agregar_al_recibir(&mut self.m, p.fila, tid, false);
                0
            }
            AccionBa::Enviar { ventana, .. } => {
                p.ventanas[t] = ventana.min(63) as u8;
                u16::from(p.ventanas[t])
            }
            AccionBa::DejarDeEnviar => {
                p.ventanas[t] = 0;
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
            tx_reintentos: 0,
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
