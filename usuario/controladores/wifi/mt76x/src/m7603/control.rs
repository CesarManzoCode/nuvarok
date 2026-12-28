//! Lo que el servicio de Wi-Fi le pide al MT7603.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::familias::wifi::{
    AccionBa, Acceso, Baliza, Banda, Buscar, Canal, Capacidades, CapacidadesBanda, Cifrado, Clave, Combinacion, Contadores, ControladorWifi,
    Enlace, Envio, ErrorTx, Estacion, EstadoEstacion, Evento, Filtro, Formato, Interfaz, Mac, MedidasEstacion, Modo, Novedades, Region, Reparto,
    TASAS_LEGADAS, Tasa, UsoClave, cambio, sabe,
};
use controlador::familias::{Comun, Reanudacion};
use controlador::{Causa, Fallo};
use mediatek_wifi::junta;
use mediatek_wifi::recorrido::Recorrido;
use mediatek_wifi::registros::{Bus, hubo};
use mediatek_wifi::{aire, tasas, trama};

use super::bus::{COLA_GESTION, COLA_CAB};
use super::hw;
use super::regs as r;
use super::tramas;
use super::{Anotada, Chip, ESTACIONES, MAX_GRUPO, Par, Vif};
use crate::chip::ahora;

/// Lo más que se deja juntar en un A-MSDU: lo que cabe en un envío.
const JUNTA: u16 = 3839;

/// Los bits de RFCR que dependen del filtro.
const FILTRADOS: u32 = r::RFCR_OTRO_BSS
    | r::RFCR_OTRA_BALIZA
    | r::RFCR_REPORTE
    | r::RFCR_PROBEREQ
    | r::RFCR_MCAST_FILTRADAS
    | r::RFCR_MCAST
    | r::RFCR_BCAST
    | r::RFCR_DUPLICADA
    | r::RFCR_A2_BSSID
    | r::RFCR_CTL_NO_PEDIDO
    | r::RFCR_STBC_MULTI
    | r::RFCR_OTRO_TIM
    | r::RFCR_A3_MAC
    | r::RFCR_A3_BSSID
    | r::RFCR_FCSFAIL
    | r::RFCR_CTS
    | r::RFCR_RTS
    | r::RFCR_CTL_RSV
    | r::RFCR_NDPA
    | r::RFCR_OTRA_UC;

fn sin_interfaz(id: u8) -> Fallo {
    Fallo::nuevo(Causa::Argumento, format!("la interfaz {} no está puesta", id))
}

fn rfcr(base: u32, f: &Filtro, monitor: bool) -> u32 {
    let mut v = base & !FILTRADOS;
    if !f.ajenas {
        v |= r::RFCR_OTRO_TIM | r::RFCR_A3_MAC | r::RFCR_A3_BSSID;
    }
    if !f.fcs_mal {
        v |= r::RFCR_FCSFAIL;
    }
    if !f.control {
        v |= r::RFCR_CTS | r::RFCR_RTS | r::RFCR_CTL_RSV | r::RFCR_NDPA;
    }
    if !monitor && !f.ajenas {
        v |= r::RFCR_OTRA_UC;
    }
    v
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

    pub(super) fn banda(&self) -> CapacidadesBanda {
        let flujos = self.antenas.count_ones() as u8;
        let ht = aire::Ht { flujos, ancho40: true, ldpc: false, stbc_tx: flujos > 1, amsdu_larga: false, densidad: 5 }.armar();
        CapacidadesBanda {
            banda: Banda::G2,
            canales: aire::canales(Banda::G2, 20),
            tasas: 0x0fff,
            ht: Some(ht),
            vht: None,
            he: None,
            he_6ghz: None,
            eht: None,
        }
    }

    fn pasar_al_canal(&mut self, n: usize) -> Result<(), Fallo> {
        let Some(c) = self.vifs.get(n).and_then(|v| v.contexto) else { return Ok(()) };
        let Some(canal) = self.contextos.iter().find(|(i, _)| *i == c).map(|(_, c)| *c) else { return Ok(()) };
        if self.canal != Some(canal) && self.recorrido.is_none() {
            self.sintonizar(&canal)?;
        }
        Ok(())
    }

    fn poner_bssid(&mut self, propia: u8, bssid: &Mac) {
        let registro = r::BSSID0 + u32::from(propia) * 8;
        if *bssid == [0; 6] {
            self.m.pcie.escribir(registro, 0);
            self.m.pcie.escribir(registro + 4, 0);
        } else {
            self.m.pcie.escribir(registro, u32::from_le_bytes([bssid[0], bssid[1], bssid[2], bssid[3]]));
            self.m.pcie.escribir(registro + 4, u32::from(u16::from_le_bytes([bssid[4], bssid[5]])) | r::VALIDA);
        }
    }

    fn balizar(&mut self, propia: u8, intervalo: u16) {
        if intervalo == 0 {
            self.balizan &= !(1 << propia);
        } else {
            self.balizan |= 1 << propia;
            self.intervalo = intervalo;
        }
        let (mascara, intervalo) = (self.balizan, self.intervalo);
        hw::reloj_de_balizas(&mut self.m.pcie, mascara, intervalo);
    }

    fn quitar_par(&mut self, n: usize) {
        if n >= self.pares.len() {
            return;
        }
        let p = self.pares.remove(n);
        let propia = self.vifs.iter().find(|v| v.id == p.datos.interfaz).map(|v| v.propia).unwrap_or(0);
        hw::tirar_envios(&mut self.m.pcie, propia, p.fila);
        hw::limpiar_fila(&mut self.m.pcie, p.fila);
        self.claves.retain(|c| c.fila != p.fila);
    }

    fn quitar_vif(&mut self, n: usize) {
        if n >= self.vifs.len() {
            return;
        }
        let id = self.vifs[n].id;
        while let Some(p) = self.pares.iter().position(|p| p.datos.interfaz == id) {
            self.quitar_par(p);
        }
        let v = self.vifs.remove(n);
        if self.balizan & 1 << v.propia != 0 {
            self.balizar(v.propia, 0);
        }
        if v.modo != Modo::Monitor {
            let registro = r::MAC_ADDR0 + u32::from(v.propia) * 8;
            self.m.pcie.escribir(registro, 0);
            self.m.pcie.escribir(registro + 4, 0);
            self.poner_bssid(v.propia, &[0; 6]);
            let fila = hw::fila_de_interfaz(v.propia);
            hw::limpiar_fila(&mut self.m.pcie, fila);
            self.claves.retain(|c| c.fila != fila);
            self.grupo.retain(|(p, _)| *p != v.propia);
        } else {
            let v = rfcr(self.rfcr, &Filtro::default(), false);
            self.rfcr = v;
            self.m.pcie.escribir(r::RFCR, v);
        }
        if self.recorrido.as_ref().is_some_and(|x| x.que.interfaz == v.id) {
            self.recorrido = None;
        }
    }

    /// La estación deja de tener retenido lo que va a ella.
    fn soltar_fila(&mut self, fila: u8) {
        self.m.pcie.escribir(r::PSE_RTA, u32::from(fila) << 8 | 1 | r::PSE_RTA_ESCRIBIR | r::PSE_RTA_OCUPADO);
        let _ = hubo(&mut self.m.pcie, 5000, r::PSE_RTA, r::PSE_RTA_OCUPADO, 0);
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
        let grupo = trama::es_grupo(&c.direccion1());
        let (gestion, datos, secuencia) = (c.es_gestion(), c.es_datos(), c.secuencia());
        let tid = envio.tid.or_else(|| c.tid());
        let par = match envio.estacion {
            Some(id) => Some(self.pares.iter().position(|p| p.datos.id == id).ok_or(ErrorTx::Desconocida)?),
            None => None,
        };
        let propia = self.vifs[n].propia;
        let fila = match par.and_then(|p| self.pares.get(p)) {
            Some(p) => p.fila,
            None => hw::fila_de_interfaz(propia),
        };
        let pn = match envio.clave {
            Some((indice, de_pareja)) => {
                let de = if de_pareja { fila } else { hw::fila_de_interfaz(propia) };
                let k = self.claves.iter_mut().find(|k| k.fila == de && k.indice == indice).ok_or(ErrorTx::Desconocida)?;
                k.pn = k.pn.saturating_add(1);
                Some(k.pn)
            }
            None => None,
        };
        // Lo de grupo de un punto de acceso con dormidas sale tras la baliza.
        let tras_dtim = envio.tras_dtim && self.balizan & 1 << propia != 0;
        let cola = if tras_dtim {
            if self.grupo.len() >= MAX_GRUPO {
                return Err(ErrorTx::ColaLlena);
            }
            COLA_CAB
        } else if gestion {
            COLA_GESTION
        } else {
            envio.acceso as usize
        };
        let banda_baja = tasas::mas_baja(self.vifs[n].enlace.tasas_basicas, false);
        let pedida = envio.tasas.first().map(|i| i.tasa).unwrap_or(Tasa::Legado {
            x100k: TASAS_LEGADAS.get(banda_baja).copied().unwrap_or(10),
            preambulo_corto: false,
        });
        let agregar = datos
            && !grupo
            && envio.agregable
            && par.and_then(|p| self.pares.get(p)).zip(tid).is_some_and(|(p, t)| p.ventanas[usize::from(t & 7)] > 0);
        let marca = self.marcar(envio.marca, envio.estacion);
        let sin_acuse = envio.sin_acuse || grupo;
        let e = tramas::Envio {
            cola: cola as u8,
            propia: if tras_dtim && propia != 0 { propia | 0x10 } else { propia },
            fila,
            tid: tid.unwrap_or(0),
            protegida: pn.is_some(),
            sin_acuse,
            agregar,
            intentos: if sin_acuse { 1 } else { 8 },
            tasa: tramas::valor_de_tasa(&pedida),
            pn,
            marca,
        };
        let p = tramas::armar(&e, envio.datos).ok_or(ErrorTx::Medida)?;
        if p.len() > 4096 {
            return Err(ErrorTx::Medida);
        }
        if tras_dtim {
            self.grupo.push_back((propia, p));
        } else if !self.encolar(cola, &p) {
            return Err(ErrorTx::ColaLlena);
        }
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

impl Comun for Chip {
    fn describir(&self) -> String {
        String::from("MediaTek MT7603 (PCIe)")
    }

    fn diario(&self) -> Vec<String> {
        let mut v = self.diario.lineas().to_vec();
        if let Some(p) = &self.perdido {
            v.push(format!("apagado: {}", p));
        }
        v
    }

    fn ausente(&self) -> bool {
        Bus::ausente(&self.m.pcie)
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        hw::reloj_de_balizas(&mut self.m.pcie, 0, 0);
        hw::parar_mac(&mut self.m.pcie);
        if let Err(f) = self.parar_firmware() {
            notas.push(format!("parar el firmware: {}", f));
        }
        self.detener();
        self.encendida = false;
        self.suspendida = true;
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.m.pcie.despertar()?;
        self.olvidar();
        self.eventos.clear();
        self.m.en_marcha = false;
        self.arrancar()?;
        self.suspendida = false;
        self.perdido = None;
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: alloc::vec![String::from("firmware cargado de nuevo")] })
    }
}

impl ControladorWifi for Chip {
    fn chip(&self) -> String {
        String::from("MT7603")
    }

    fn mac(&self) -> Mac {
        self.mac
    }

    fn capacidades(&self) -> Capacidades {
        let antenas = self.antenas;
        Capacidades {
            reparto: Reparto::Equipo,
            descarga: 0,
            sabe: sabe::PUNTO_ACCESO | sabe::MONITOR,
            bandas: alloc::vec![self.banda()],
            cifrados: alloc::vec![Cifrado::Tkip, Cifrado::Ccmp128],
            combinaciones: alloc::vec![Combinacion { estaciones: 1, puntos: 2, total: 2, canales: 1 }],
            antenas_tx: antenas,
            antenas_rx: antenas,
            ventana_rx: 64,
            ventana_tx: 32,
            intentos_tasa: 1,
            nombres_por_busqueda: 4,
            extra_busqueda: 300,
            mtu_maximo: 2304,
            max_estaciones: ESTACIONES as u16,
            ..Capacidades::default()
        }
    }

    fn encender(&mut self) -> Result<(), Fallo> {
        self.listo()?;
        if !self.encendida {
            self.rfcr = rfcr(self.rfcr, &Filtro::default(), false);
            self.encender_mac();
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
            hw::parar_mac(&mut self.m.pcie);
            self.encendida = false;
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
        let mut enlace = Enlace { mac: i.mac, ..Enlace::default() };
        let propia = if i.modo == Modo::Monitor {
            self.rfcr = self.rfcr & !FILTRADOS;
            let v = self.rfcr;
            self.m.pcie.escribir(r::RFCR, v);
            0
        } else {
            let libre = (0..hw::INTERFACES).find(|n| self.vifs.iter().all(|v| v.modo == Modo::Monitor || v.propia != *n));
            let propia = libre.ok_or_else(|| Fallo::nuevo(Causa::Lleno, "no quedan interfaces en el MAC"))?;
            let registro = r::MAC_ADDR0 + u32::from(propia) * 8;
            self.m.pcie.escribir(registro, u32::from_le_bytes([i.mac[0], i.mac[1], i.mac[2], i.mac[3]]));
            self.m.pcie.escribir(registro + 4, u32::from(u16::from_le_bytes([i.mac[4], i.mac[5]])) | r::VALIDA);
            if i.modo == Modo::PuntoAcceso {
                enlace.bssid = i.mac;
                self.poner_bssid(propia, &i.mac);
            }
            let fila = hw::fila_de_interfaz(propia);
            hw::limpiar_fila(&mut self.m.pcie, fila);
            hw::poner_fila(&mut self.m.pcie, fila, Some(propia), &[0xff; 6]);
            propia
        };
        self.vifs.push(Vif { id: i.id, modo: i.modo, mac: i.mac, propia, enlace, contexto: None, baliza: None, tim: [0; 251] });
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
            return Err(Fallo::no_soportado("fuera de 2,4 GHz o de más de 40 MHz"));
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
                .or_else(|| Canal::de_20(mhz).filter(|c| c.banda == Banda::G2))
                .ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("{} MHz no es un canal de 2,4 GHz", mhz)))?,
            None => propio.ok_or_else(|| Fallo::no_soportado("retener un canal sin haberlo elegido"))?,
        };
        if self.canal != Some(canal) {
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
        if let Some(c) = self.canal {
            self.sintonizar(&c)?;
        }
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
        let (modo, propia) = (self.vifs[n].modo, self.vifs[n].propia);
        if cambios & (cambio::BSSID | cambio::ASOCIADO) != 0 && modo == Modo::Estacion {
            self.poner_bssid(propia, &enlace.bssid);
        }
        if cambios & (cambio::ERP | cambio::ASOCIADO) != 0 {
            let ranura = if enlace.ranura_corta { 9 } else { 20 };
            if ranura != self.ranura {
                self.ranura = ranura;
                hw::tiempos(&mut self.m.pcie, ranura);
            }
        }
        if cambios & (cambio::EDCA | cambio::ASOCIADO) != 0 {
            hw::parar_mac(&mut self.m.pcie);
            for acceso in Acceso::TODOS {
                hw::edca(&mut self.m.pcie, acceso as u32, &enlace.edca[acceso as usize]);
            }
            if self.encendida {
                hw::andar_mac(&mut self.m.pcie);
            }
        }
        Ok(())
    }

    fn estacion(&mut self, e: &Estacion, _estado: EstadoEstacion) -> Result<(), Fallo> {
        self.listo()?;
        let n = self.vif(e.interfaz)?;
        let propia = self.vifs[n].propia;
        let ht = e.enlaces.first().and_then(|x| x.ht);
        if let Some(p) = self.pares.iter_mut().find(|p| p.datos.id == e.id) {
            p.datos = e.clone();
            let fila = p.fila;
            hw::capacidades_de_fila(&mut self.m.pcie, fila, ht);
            return Ok(());
        }
        let Some(fila) = (0..ESTACIONES as u8).find(|f| self.pares.iter().all(|p| p.fila != *f)) else {
            return Err(Fallo::nuevo(Causa::Lleno, "la tabla de estaciones está llena"));
        };
        let dir = e.enlaces.first().map(|x| x.mac).unwrap_or(e.mac);
        hw::limpiar_fila(&mut self.m.pcie, fila);
        hw::poner_fila(&mut self.m.pcie, fila, Some(propia), &dir);
        self.soltar_fila(fila);
        hw::capacidades_de_fila(&mut self.m.pcie, fila, ht);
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
        let (propia, punto) = (self.vifs[n].propia, self.vifs[n].modo == Modo::PuntoAcceso);
        let codigo = match c.cifrado {
            Cifrado::Tkip => 2,
            Cifrado::Ccmp128 => 4,
            _ => return Err(Fallo::no_soportado("un cifrado que hace el servicio")),
        };
        if c.indice > 3 {
            return Err(Fallo::no_soportado("esa clave en el chip"));
        }
        let mut material = [0u8; 32];
        let largo = c.clave.len().min(32);
        material[..largo].copy_from_slice(&c.clave[..largo]);
        // En TKIP el chip quiere primero el MIC de lo que recibe.
        if c.cifrado == Cifrado::Tkip && punto {
            material[16..32].rotate_left(8);
        }
        let fila = match c.estacion {
            Some(id) => self.pares.iter().find(|p| p.datos.id == id).ok_or_else(|| Fallo::nuevo(Causa::Argumento, "la estación no está puesta"))?.fila,
            None => hw::fila_de_interfaz(propia),
        };
        hw::clave_de_fila(&mut self.m.pcie, fila, codigo, c.indice, &material);
        material.fill(0);
        self.claves.retain(|k| !(k.fila == fila && k.indice == c.indice));
        self.claves.push(Anotada { fila, indice: c.indice, pn: 0 });
        Ok(UsoClave::default())
    }

    fn quitar_clave(&mut self, interfaz: u8, estacion: Option<u16>, _enlace: u8, indice: u8) -> Result<(), Fallo> {
        self.listo()?;
        let n = self.vif(interfaz)?;
        let fila = match estacion {
            Some(id) => match self.pares.iter().find(|p| p.datos.id == id) {
                Some(p) => p.fila,
                None => return Ok(()),
            },
            None => hw::fila_de_interfaz(self.vifs[n].propia),
        };
        let antes = self.claves.len();
        self.claves.retain(|k| !(k.fila == fila && k.indice == indice));
        // Cada fila guarda una clave: si queda otra, ya reemplazó a esta.
        if antes != self.claves.len() && self.claves.iter().all(|k| k.fila != fila) {
            hw::clave_de_fila(&mut self.m.pcie, fila, 0, indice, &[0; 32]);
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
        let p = self.pares.iter_mut().find(|p| p.datos.id == estacion).ok_or_else(|| Fallo::nuevo(Causa::Argumento, "la estación no está puesta"))?;
        let i = usize::from(tid);
        Ok(match accion {
            AccionBa::PrepararEnvio => (p.secuencia[i] + 1) & 0xfff,
            AccionBa::RecibirDesde { ventana, .. } => {
                let mac = p.datos.enlaces.first().map(|x| x.mac).unwrap_or(p.datos.mac);
                hw::reiniciar_recepcion_ba(&mut self.m.pcie, &mac, tid);
                ventana.min(64)
            }
            AccionBa::DejarDeRecibir => 0,
            AccionBa::Enviar { ventana, .. } => {
                let puesta = hw::envio_ba(&mut self.m.pcie, p.fila, tid, ventana);
                p.ventanas[i] = puesta;
                puesta
            }
            AccionBa::DejarDeEnviar => {
                p.ventanas[i] = 0;
                hw::envio_ba(&mut self.m.pcie, p.fila, tid, 0)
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
        let umbral = rts.map(u32::from).unwrap_or(0xf_ffff);
        self.m.pcie.cambiar(r::AGG_PCR_RTS, 0xf_ffff, umbral);
        Ok(())
    }

    fn fijar_baliza(&mut self, interfaz: u8, _enlace: u8, baliza: Option<&Baliza>) -> Result<(), Fallo> {
        self.listo()?;
        let n = self.vif(interfaz)?;
        if self.vifs[n].modo != Modo::PuntoAcceso {
            return Err(Fallo::no_soportado("balizas fuera del modo punto de acceso"));
        }
        self.vifs[n].baliza = baliza.cloned();
        let propia = self.vifs[n].propia;
        self.balizar(propia, baliza.map(|b| b.intervalo).unwrap_or(0));
        Ok(())
    }

    fn fijar_tim(&mut self, interfaz: u8, aid: u16, hay: bool) -> Result<(), Fallo> {
        let n = self.vif(interfaz)?;
        let Some(byte) = self.vifs[n].tim.get_mut(usize::from(aid / 8)) else {
            return Err(Fallo::nuevo(Causa::Argumento, "un AID fuera del mapa TIM"));
        };
        let bit = 1u8 << (aid % 8);
        *byte = if hay { *byte | bit } else { *byte & !bit };
        Ok(())
    }

    fn filtrar(&mut self, f: &Filtro) -> Result<(), Fallo> {
        self.listo()?;
        let monitor = self.vifs.iter().any(|v| v.modo == Modo::Monitor);
        self.rfcr = rfcr(self.rfcr, f, monitor);
        let v = self.rfcr;
        self.m.pcie.escribir(r::RFCR, v);
        Ok(())
    }

    fn contadores(&self) -> Contadores {
        self.cuentas.clone()
    }
}
