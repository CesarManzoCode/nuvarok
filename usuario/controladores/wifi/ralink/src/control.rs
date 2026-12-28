//! Lo que el servicio de Wi-Fi le pide al RT2800.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::familias::wifi::{
    Ahorro,
    AccionBa, Banda, Baliza, Buscar, Canal, Capacidades, Cifrado, Clave, Contadores, ControladorWifi, Enlace, Envio, ErrorTx, Estacion,
    EstadoEstacion, Evento, Filtro, Formato, Interfaz, Mac, MedidasEstacion, Modo, Novedades, Region, TASAS_LEGADAS, Tasa, UsoClave, cambio,
};
use controlador::familias::{Comun, Reanudacion};
use controlador::{Causa, Fallo};
use mediatek_wifi::junta;
use mediatek_wifi::recorrido::Recorrido;
use mediatek_wifi::registros::Bus;
use mediatek_wifi::tablas::{
    ClaveChip, RALINK, codigo_de_cifrado, edca, escribir_bytes, proteccion, ranura_y_preambulo, umbral_rts,
};
use mediatek_wifi::{tasas, trama};

use crate::estado::{ESTACIONES, PRIMERA_FILA, Par, Ralink, SIN_FILA, Vif, ahora};
use crate::mac;
use crate::regs as r;

/// Lo más que se deja juntar en un A-MSDU: lo que cabe en un envío.
const JUNTA: u16 = 3839;

/// No entregar FCS mala, errores de PHY ni versiones desconocidas.
const FILTRO_MONITOR: u32 = 1 | 2 | 0x10;

fn sin_interfaz(id: u8) -> Fallo {
    Fallo::nuevo(Causa::Argumento, format!("la interfaz {} no está puesta", id))
}

fn sin_estacion() -> Fallo {
    Fallo::nuevo(Causa::Argumento, "la estación no está puesta")
}

impl Ralink {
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

    /// Los registros del MAC solo se tocan con la radio encendida.
    fn prendido(&mut self) -> Result<(), Fallo> {
        self.listo()?;
        self.despabilar();
        if !self.encendida {
            return Err(Fallo::nuevo(Causa::Suspendido, "la radio está apagada"));
        }
        Ok(())
    }

    fn contexto_de(&self, n: usize) -> Option<Canal> {
        let c = self.vifs.get(n)?.contexto?;
        self.contextos.iter().find(|(i, _)| *i == c).map(|(_, c)| *c)
    }

    fn pasar_al_canal(&mut self, n: usize) -> Result<(), Fallo> {
        let Some(canal) = self.contexto_de(n) else { return Ok(()) };
        if self.encendida && self.recorrido.is_none() && self.canal.is_none_or(|(c, _)| c != canal) {
            self.sintonizar(&canal)?;
        }
        Ok(())
    }

    /// La dirección que el MAC reconoce como propia.
    fn poner_direccion(&mut self, m: &Mac) {
        let d = [m[0], m[1], m[2], m[3], m[4], m[5], 0xff, 0];
        escribir_bytes(&mut *self.chip.m, r::MAC_ADDR_DW0, &d);
    }

    /// Los parámetros de la baliza según se la mande o se la escuche.
    fn ajustar_tbtt(&mut self, punto: bool) {
        // Ajuste (7:0), ventana (15:8), AIFSN (19:16) y CWmin (23:20).
        let v = if punto { 32 << 8 | 1 << 16 } else { 16 | 32 << 8 | 2 << 16 | 4 << 20 };
        self.chip.m.cambiar(r::TBTT_SYNC_CFG, 0x00ff_ffff, v);
    }

    fn quitar_par(&mut self, n: usize) {
        if n >= self.pares.len() {
            return;
        }
        let p = self.pares.remove(n);
        if self.encendida {
            RALINK.clave_de_fila(&mut *self.chip.m, p.fila, None);
            RALINK.poner_fila(&mut *self.chip.m, p.fila, 0, &[0; 6]);
            self.ajustar_largo_de_ampdu();
        }
    }

    fn quitar_clave_de_grupo(&mut self, indice: u8) {
        RALINK.clave_de_fila(&mut *self.chip.m, indice & 3, None);
        RALINK.clave_compartida(&mut *self.chip.m, 0, indice & 3, 0, &[0; 32]);
    }

    fn quitar_vif(&mut self, n: usize) {
        if n >= self.vifs.len() {
            return;
        }
        let v = self.vifs.remove(n);
        while let Some(p) = self.pares.iter().position(|p| p.datos.interfaz == v.id) {
            self.quitar_par(p);
        }
        if self.encendida {
            if v.modo == Modo::Monitor {
                self.filtrar_con(r::FILTRO_NORMAL);
            } else {
                for k in 0..4 {
                    self.quitar_clave_de_grupo(k);
                }
                self.parar_balizas();
                self.poner_bssid(&[0; 6]);
            }
        }
        if self.recorrido.as_ref().is_some_and(|x| x.que.interfaz == v.id) {
            self.recorrido = None;
        }
    }

    fn filtrar_con(&mut self, v: u32) {
        self.filtro = v;
        self.chip.m.escribir(r::RX_FILTER_CFG, v);
    }

    fn configurar(&mut self, n: usize, enlace: &Enlace, cambios: u32) {
        let estacion = self.vifs.get(n).is_some_and(|v| v.modo == Modo::Estacion);
        if cambios & cambio::BSSID != 0 {
            self.poner_bssid(&enlace.bssid);
        }
        if cambios & (cambio::ERP | cambio::ASOCIADO) != 0 {
            ranura_y_preambulo(&mut *self.chip.m, enlace.ranura_corta, enlace.preambulo_corto);
        }
        if cambios & (cambio::ERP | cambio::HT | cambio::ASOCIADO) != 0 {
            proteccion(&mut *self.chip.m, enlace.proteger_erp, enlace.modo_ht);
        }
        if cambios & cambio::TASAS != 0 {
            // En 5 GHz el primer bit es el de 6 Mb/s.
            let cinco = self.canal.is_some_and(|(c, _)| c.banda != Banda::G2);
            let basicas = u32::from(if cinco { enlace.tasas_basicas >> 4 } else { enlace.tasas_basicas });
            self.chip.m.escribir(r::LEGACY_BASIC_RATE, 0xff0 | basicas);
            self.chip.m.escribir(r::HT_BASIC_RATE, 0x8003);
        }
        if cambios & (cambio::EDCA | cambio::ASOCIADO) != 0 {
            for acceso in controlador::familias::wifi::Acceso::TODOS {
                edca(&mut *self.chip.m, crate::medio::cola_de(acceso) as u32, &enlace.edca[acceso as usize]);
            }
        }
        if estacion && !enlace.asociado && cambios & cambio::ASOCIADO != 0 {
            self.siesta.olvidar();
        }
        if estacion && cambios & cambio::ASOCIADO != 0 {
            if enlace.asociado {
                // El reloj sigue las balizas del punto: intervalo en 1/16 de TU,
                // TSF de estación y TBTT.
                let v = u32::from(enlace.intervalo) << 4 | 1 << 16 | 1 << 17 | 1 << 19;
                self.chip.m.cambiar(r::BCN_TIME_CFG, 0x001f_ffff, v);
            } else {
                self.parar_balizas();
            }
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
        self.siesta.envia(envio.datos);
        self.despabilar();
        let (grupo, secuencia, tid) = (trama::es_grupo(&c.direccion1()), c.secuencia(), envio.tid.or_else(|| c.tid()));
        let par = match envio.estacion {
            Some(id) => Some(self.pares.iter().position(|p| p.datos.id == id).ok_or(ErrorTx::Desconocida)?),
            None => None,
        };
        // La clave de grupo ocupa la fila de su índice.
        let fila = match envio.clave {
            Some((indice, false)) => indice & 3,
            _ => par.and_then(|p| self.pares.get(p)).map(|p| p.fila).unwrap_or(SIN_FILA),
        };
        let banda = self.canal.map(|(c, _)| c.banda).unwrap_or(Banda::G2);
        let pedida = envio.tasas.first().map(|i| i.tasa).unwrap_or_else(|| {
            let baja = tasas::mas_baja(self.vifs[n].enlace.tasas_basicas, banda != Banda::G2);
            Tasa::Legado { x100k: TASAS_LEGADAS.get(baja).copied().unwrap_or(10), preambulo_corto: false }
        });
        let agregacion = match (par.and_then(|p| self.pares.get(p)), tid) {
            (Some(p), Some(t)) if envio.agregable && c.es_datos() && !grupo => {
                let v = p.ventanas[usize::from(t & 7)];
                let densidad = p.datos.enlaces.first().and_then(|e| e.ht).map(|h| h[2] >> 2 & 7).unwrap_or(0);
                (v > 0).then_some((v.saturating_sub(1), densidad))
            }
            _ => None,
        };
        let numero = self.marcar(envio.marca, envio.estacion);
        let e = mac::Envio {
            fila,
            tasa: mac::tasa_de_envio(&pedida, self.chip.tx),
            acuse: !envio.sin_acuse && !grupo,
            agregacion,
            numero,
            txop: if c.es_gestion() { mac::TXOP_ESPERAR } else { mac::TXOP_HT },
            // Las respuestas a sondas llevan la hora del punto.
            marca_de_tiempo: c.es_gestion() && c.subtipo() == trama::gestion::RESPUESTA_SONDA,
            numerar: false,
        };
        let (txwi, _) = self.descriptores();
        let p = mac::armar(&e, envio.datos, txwi).ok_or(ErrorTx::Medida)?;
        self.chip.m.transmitir(&p, envio.acceso, envio.clave.is_some())?;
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

impl Comun for Ralink {
    fn describir(&self) -> String {
        format!(
            "Ralink RT{:04x} rev. {:04x}, radio {:04x}, {}T{}R, {}",
            self.chip.rt,
            self.chip.rev,
            self.chip.rf,
            self.chip.tx,
            self.chip.rx,
            if self.chip.m.es_usb() { "USB" } else { "PCI" }
        )
    }

    fn diario(&self) -> Vec<String> {
        let mut v = self.diario.lineas().to_vec();
        if let Some(p) = &self.perdido {
            v.push(format!("apagado: {}", p));
        }
        v
    }

    fn ausente(&self) -> bool {
        Bus::ausente(&*self.chip.m)
    }

    fn suspender(&mut self) -> Vec<String> {
        self.al_despertar = self.encendida;
        self.apagar_radio();
        self.suspendida = true;
        Vec::new()
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.chip.m.despertar_bus()?;
        self.olvidar();
        self.eventos.clear();
        self.suspendida = false;
        self.perdido = None;
        if self.al_despertar {
            self.encender_radio()?;
        }
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: alloc::vec![String::from("firmware cargado de nuevo")] })
    }
}

impl ControladorWifi for Ralink {
    fn chip(&self) -> String {
        format!("RT{:04x}", self.chip.rt)
    }

    fn mac(&self) -> Mac {
        self.mac
    }

    fn capacidades(&self) -> Capacidades {
        Ralink::capacidades(self)
    }

    fn encender(&mut self) -> Result<(), Fallo> {
        self.listo()?;
        if !self.encendida {
            self.encender_radio()?;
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
        self.apagar_radio();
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
        self.prendido()?;
        if let Some(n) = self.vifs.iter().position(|v| v.id == i.id) {
            self.quitar_vif(n);
        }
        // El MAC tiene una sola dirección y un solo punto que seguir.
        if i.modo != Modo::Monitor && self.vifs.iter().any(|v| v.modo != Modo::Monitor) {
            return Err(Fallo::no_soportado("dos interfaces a la vez en este chip"));
        }
        let mut enlace = Enlace { mac: i.mac, ..Enlace::default() };
        match i.modo {
            Modo::Monitor => self.filtrar_con(FILTRO_MONITOR),
            Modo::Estacion => {
                self.poner_direccion(&i.mac);
                self.ajustar_tbtt(false);
            }
            Modo::PuntoAcceso => {
                enlace.bssid = i.mac;
                self.poner_direccion(&i.mac);
                self.poner_bssid(&i.mac);
                self.ajustar_tbtt(true);
                // Las consultas de las estaciones que duermen.
                self.filtrar_con(r::FILTRO_NORMAL & !0x2000);
            }
        }
        self.vifs.push(Vif { id: i.id, modo: i.modo, mac: i.mac, enlace, contexto: None, baliza: None, tim: [0; 251] });
        Ok(())
    }

    fn quitar_interfaz(&mut self, id: u8) -> Result<(), Fallo> {
        self.listo()?;
        let n = self.vif(id)?;
        self.quitar_vif(n);
        Ok(())
    }

    fn poner_contexto(&mut self, id: u8, canal: &Canal) -> Result<(), Fallo> {
        if canal.ancho.mhz() > 40 || canal.banda == Banda::G6 {
            return Err(Fallo::no_soportado("canales de más de 40 MHz o de 6 GHz"));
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
        self.prendido()?;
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
        let propio = self.contexto_de(n);
        let canal = match mhz {
            Some(mhz) => propio
                .filter(|c| c.primario == mhz)
                .or_else(|| Canal::de_20(mhz))
                .ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("{} MHz no es un canal", mhz)))?,
            None => propio.ok_or_else(|| Fallo::no_soportado("retener un canal sin haberlo elegido"))?,
        };
        if self.canal.is_none_or(|(c, _)| c != canal) {
            self.sintonizar(&canal)?;
        }
        self.permanencia = Some((interfaz, ahora().saturating_add(i64::from(ms) * 1_000_000)));
        self.programar_reloj();
        // La radio ya está en el canal.
        self.eventos.push(Evento::Protegido { interfaz });
        self.avisarse();
        Ok(())
    }

    fn fijar_region(&mut self, region: &Region) -> Result<(), Fallo> {
        self.region = Some(region.clone());
        if self.encendida
            && let Some((c, _)) = self.canal
        {
            self.sintonizar(&c)?;
        }
        Ok(())
    }

    fn buscar(&mut self, que: &Buscar) -> Result<(), Fallo> {
        self.prendido()?;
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
        self.prendido()?;
        let n = self.vif(interfaz)?;
        self.vifs[n].enlace = enlace.clone();
        self.configurar(n, enlace, cambios);
        Ok(())
    }

    /// El servicio avisa al punto; aquí se duerme el chip entre balizas.
    fn ahorro(&mut self, interfaz: u8, a: &Ahorro) -> Result<(), Fallo> {
        self.prendido()?;
        let n = self.vif(interfaz)?;
        if self.vifs[n].modo != Modo::Estacion {
            return Err(Fallo::no_soportado("el ahorro de energía fuera del modo estación"));
        }
        self.siesta.configurar(a);
        Ok(())
    }

    fn estacion(&mut self, e: &Estacion, _estado: EstadoEstacion) -> Result<(), Fallo> {
        self.prendido()?;
        self.vif(e.interfaz)?;
        if let Some(p) = self.pares.iter_mut().find(|p| p.datos.id == e.id) {
            p.datos = e.clone();
            self.ajustar_largo_de_ampdu();
            return Ok(());
        }
        let Some(fila) = (PRIMERA_FILA..PRIMERA_FILA + ESTACIONES as u8).find(|f| self.pares.iter().all(|p| p.fila != *f)) else {
            return Err(Fallo::nuevo(Causa::Lleno, "la tabla de estaciones está llena"));
        };
        let dir = e.enlaces.first().map(|x| x.mac).unwrap_or(e.mac);
        RALINK.clave_de_fila(&mut *self.chip.m, fila, None);
        RALINK.poner_fila(&mut *self.chip.m, fila, 0, &dir);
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
        self.ajustar_largo_de_ampdu();
        Ok(())
    }

    fn quitar_estacion(&mut self, id: u16) -> Result<(), Fallo> {
        self.listo()?;
        self.despabilar();
        if let Some(n) = self.pares.iter().position(|p| p.datos.id == id) {
            self.quitar_par(n);
        }
        Ok(())
    }

    fn poner_clave(&mut self, c: &Clave) -> Result<UsoClave, Fallo> {
        self.prendido()?;
        let n = self.vif(c.interfaz)?;
        let punto = self.vifs[n].modo == Modo::PuntoAcceso;
        let codigo = codigo_de_cifrado(c.cifrado).ok_or_else(|| Fallo::no_soportado("un cifrado que hace el servicio"))?;
        if c.indice > 3 {
            return Err(Fallo::no_soportado("esa clave en el chip"));
        }
        let fila = match c.estacion {
            Some(id) => self.pares.iter().find(|p| p.datos.id == id).ok_or_else(sin_estacion)?.fila,
            None => c.indice,
        };
        let mut material = [0u8; 32];
        let largo = c.clave.len().min(32);
        material[..largo].copy_from_slice(&c.clave[..largo]);
        // En TKIP el chip quiere primero el MIC de lo que envía.
        if c.cifrado == Cifrado::Tkip && !punto {
            material[16..32].rotate_left(8);
        }
        let k = ClaveChip { codigo, indice: c.indice, de_pareja: c.estacion.is_some(), material: &material, pn: 1 };
        if c.estacion.is_none() {
            RALINK.poner_fila(&mut *self.chip.m, fila, 0, &[0xff; 6]);
            RALINK.clave_compartida(&mut *self.chip.m, 0, c.indice, codigo, &material);
        }
        RALINK.clave_de_fila(&mut *self.chip.m, fila, Some(&k));
        material.fill(0);
        Ok(UsoClave::default())
    }

    fn quitar_clave(&mut self, interfaz: u8, estacion: Option<u16>, _enlace: u8, indice: u8) -> Result<(), Fallo> {
        self.prendido()?;
        self.vif(interfaz)?;
        match estacion {
            Some(id) => {
                if let Some(p) = self.pares.iter().find(|p| p.datos.id == id) {
                    RALINK.clave_de_fila(&mut *self.chip.m, p.fila, None);
                }
            }
            None => self.quitar_clave_de_grupo(indice),
        }
        Ok(())
    }

    fn agregacion(&mut self, estacion: u16, tid: u8, accion: AccionBa) -> Result<u16, Fallo> {
        self.prendido()?;
        if let Some(p) = self.pares.iter_mut().find(|p| p.datos.id == estacion)
            && let Some(aviso) = junta::aviso(estacion, &mut p.junta, tid, &accion, JUNTA)
        {
            self.eventos.push(aviso);
            self.avisarse();
        }
        let tid = usize::from(tid & 7);
        let p = self.pares.iter_mut().find(|p| p.datos.id == estacion).ok_or_else(sin_estacion)?;
        let siguiente = (p.secuencia[tid] + 1) & 0xfff;
        Ok(match accion {
            AccionBa::PrepararEnvio => siguiente,
            AccionBa::RecibirDesde { ventana, .. } => {
                RALINK.agregar_al_recibir(&mut *self.chip.m, p.fila, tid as u8, true);
                ventana.min(64)
            }
            AccionBa::DejarDeRecibir => {
                RALINK.agregar_al_recibir(&mut *self.chip.m, p.fila, tid as u8, false);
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
            tx_reintentos: 0,
            tx_fallidas: p.fallidas,
            sin_actividad_ms: u32::try_from(ahora().saturating_sub(p.ultima) / 1_000_000).unwrap_or(u32::MAX),
        })
    }

    fn fijar_umbrales(&mut self, rts: Option<u16>, fragmentar: Option<u16>) -> Result<(), Fallo> {
        self.prendido()?;
        if fragmentar.is_some() {
            return Err(Fallo::no_soportado("fragmentar en el chip"));
        }
        umbral_rts(&mut *self.chip.m, rts);
        Ok(())
    }

    fn fijar_baliza(&mut self, interfaz: u8, _enlace: u8, baliza: Option<&Baliza>) -> Result<(), Fallo> {
        self.prendido()?;
        let n = self.vif(interfaz)?;
        if self.vifs[n].modo != Modo::PuntoAcceso {
            return Err(Fallo::no_soportado("balizas fuera del modo punto de acceso"));
        }
        self.vifs[n].baliza = baliza.cloned();
        match baliza {
            Some(_) => self.mandar_baliza(n),
            None => {
                self.parar_balizas();
                Ok(())
            }
        }
    }

    fn fijar_tim(&mut self, interfaz: u8, aid: u16, hay: bool) -> Result<(), Fallo> {
        self.prendido()?;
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
        self.prendido()?;
        if self.vifs.iter().any(|v| v.modo == Modo::Monitor) {
            self.filtrar_con(if f.fcs_mal { FILTRO_MONITOR & !1 } else { FILTRO_MONITOR });
            return Ok(());
        }
        // Cada bit puesto descarta.
        let mut v = r::FILTRO_NORMAL;
        if f.fcs_mal {
            v &= !1;
        }
        if f.ajenas {
            v &= !(1 << 2);
        }
        if f.control {
            v &= !0x0001_ff00;
        }
        if self.vifs.iter().any(|v| v.modo == Modo::PuntoAcceso) {
            v &= !0x2000;
        }
        self.filtrar_con(v);
        Ok(())
    }

    fn contadores(&self) -> Contadores {
        self.cuentas.clone()
    }
}
