//! Lo que el servicio de Wi-Fi le pide al chip connac1.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::familias::wifi::{
    Intento,
    Acceso, AccionBa, Ahorro, Baliza, Banda, Buscar, Canal, Capacidades, Cifrado, Clave, Contadores, ControladorWifi, Enlace, Envio, ErrorTx,
    Estacion, EstadoEstacion, Evento, Filtro, Formato, Interfaz, Mac, MedidasEstacion, Modo, Novedades, Region, UsoClave, cambio, descarga,
};
use controlador::familias::{Comun, Reanudacion};
use controlador::{Causa, Fallo};
use mediatek_wifi::junta;
use mediatek_wifi::recorrido::Recorrido;
use mediatek_wifi::registros::Bus;
use mediatek_wifi::trama;

use super::chip::{self, Chip, Par, Vif, ahora};
use super::mac::{self, COLA_BALIZA, COLA_GESTION};
use super::ordenes::{self, id};
use super::tarjeta::DatosEnvio;
use crate::ordenes as comunes;
use crate::radar::{self, Vigilante};

/// Lo más que se deja juntar en un A-MSDU: lo que cabe en un envío.
const JUNTA: u16 = 7935;

/// El mapa del TIM y la cabecera de la baliza caben en la orden.
const BALIZA_MAXIMA: usize = 512;

fn ausente_de_interfaz(id: u8) -> Fallo {
    Fallo::nuevo(Causa::Argumento, format!("la interfaz {} no está puesta", id))
}

/// El código del chip para cada cifrado.
fn cifrado_chip(c: Cifrado) -> Option<u8> {
    match c {
        Cifrado::Wep40 => Some(1),
        Cifrado::Wep104 => Some(5),
        Cifrado::Tkip => Some(2),
        Cifrado::Ccmp128 => Some(4),
        Cifrado::Ccmp256 => Some(10),
        Cifrado::Gcmp128 => Some(11),
        Cifrado::Gcmp256 => Some(12),
        _ => None,
    }
}

impl Chip {
    fn vif(&self, interfaz: u8) -> Result<usize, Fallo> {
        self.indice(interfaz).ok_or_else(|| ausente_de_interfaz(interfaz))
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

    fn quitar_vif(&mut self, indice: usize) -> Result<(), Fallo> {
        let Some(v) = self.vifs.get(indice).and_then(Option::as_ref) else { return Ok(()) };
        let (id_servicio, mac, bss) = (v.id, v.mac, v.bss);
        if self.recorrido.as_ref().is_some_and(|r| r.que.interfaz == id_servicio) {
            self.detener_busqueda(true);
        }
        if self.permanencia.is_some_and(|(i, _)| i == id_servicio) {
            self.dejar_de_permanecer();
        }
        while let Some(n) = self.pares.iter().position(|p| p.datos.interfaz == id_servicio) {
            if let Err(f) = self.soltar_estacion(n) {
                self.diario.avisar(format!("quitar una estación: {}", f));
            }
        }
        if bss {
            self.poner_bss(indice, false)?;
        }
        self.poner_aparato(indice, &mac, false)?;
        self.vifs[indice] = None;
        self.aplicar_filtro();
        Ok(())
    }

    fn aplicar_canal(&mut self, indice: usize) -> Result<(), Fallo> {
        let Some(canal) = self.canal_de(indice) else { return Ok(()) };
        if !self.encendida {
            return Ok(());
        }
        self.sintonizar(&canal, ordenes::CAMBIO_NORMAL)?;
        if self.vifs.get(indice).and_then(Option::as_ref).is_some_and(|v| v.bss) {
            self.poner_bss(indice, true)?;
        }
        Ok(())
    }

    /// Deja en la fila del par `n` la cadena pedida. `false`: el par aún no está
    /// en la tabla.
    fn encadenar(&mut self, n: usize, banda: Banda, basicas: u16, intentos: &[Intento]) -> Result<bool, Fallo> {
        let Some(p) = self.pares.get(n).filter(|p| p.puesta) else { return Ok(false) };
        let (fila, antes) = (p.fila, p.cadena);
        let mut cadena = [(0u16, 0u8); 4];
        for (i, puesto) in cadena.iter_mut().enumerate() {
            // Faltando, se repite la última.
            let cual = intentos.get(i).or_else(|| intentos.last());
            *puesto = mac::tasa(banda, basicas, cual.map(|c| &c.tasa)).en_tabla();
        }
        if antes != Some(cadena) {
            self.poner_tasas(fila, &cadena)?;
            if let Some(p) = self.pares.get_mut(n) {
                p.cadena = Some(cadena);
            }
        }
        Ok(true)
    }

    /// La baliza del punto de acceso, con su TIM, al firmware.
    fn mandar_baliza(&mut self, indice: usize) -> Result<(), Fallo> {
        let banda = self.canal_de(indice).map(|c| c.banda).unwrap_or(Banda::G2);
        let Some(v) = self.vifs.get(indice).and_then(Option::as_ref) else { return Ok(()) };
        let Some(b) = &v.baliza else { return Ok(()) };
        let posicion_tim = b.cabeza.len();
        let trama = mediatek_wifi::recorrido::baliza_con_tim(b, &v.tim);
        let tasa = mac::tasa(banda, v.enlace.tasas_basicas, None);
        let envio = mac::Envio {
            wcid: 0,
            omac: indice as u8,
            cola: COLA_BALIZA,
            paquete: mac::PAQUETE_FW,
            protegida: false,
            bip: false,
            sin_acuse: true,
            agregable: false,
            tasa: Some((&tasa, 1)),
            cadena: 0,
            rts: false,
            ldpc: false,
            marca: 0,
        };
        let d = mac::txd(&envio, &trama).ok_or_else(|| Fallo::protocolo("la baliza no es una trama 802.11"))?;
        let mut paquete = Vec::with_capacity(32 + trama.len());
        for palabra in d {
            paquete.extend_from_slice(&palabra.to_le_bytes());
        }
        paquete.extend_from_slice(&trama);
        if paquete.len() > BALIZA_MAXIMA {
            return Err(Fallo::no_soportado("una baliza tan larga"));
        }
        let cuerpo = ordenes::baliza(indice as u8, 0, Some((&paquete, (32 + posicion_tim) as u16)));
        self.ext(id::DESCARGA_BALIZA, &cuerpo).map_err(|f| f.en("poner la baliza"))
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
        let indice = self.indice(envio.interfaz).ok_or(ErrorTx::Desconocida)?;
        let v = self.vifs.get(indice).and_then(Option::as_ref).ok_or(ErrorTx::Desconocida)?;
        let banda = envio
            .fuera_de_canal
            .and_then(Banda::de_mhz)
            .or_else(|| self.canal_de(indice).map(|c| c.banda))
            .unwrap_or(Banda::G2);
        let basicas = v.enlace.tasas_basicas;
        let wmm = v.wmm();
        let c = trama::Cabecera::de(envio.datos).ok_or(ErrorTx::Medida)?;
        let (gestion, secuencia) = (c.es_gestion(), c.secuencia());
        let tid = envio.tid.or_else(|| c.tid());
        let par = match envio.estacion {
            Some(n) => Some(self.pares.iter().position(|p| p.datos.id == n).ok_or(ErrorTx::Desconocida)?),
            None => None,
        };
        // Con la clave de grupo, o antes de estar en la tabla, va por la fila de
        // la interfaz.
        let de_grupo = matches!(envio.clave, Some((_, false)));
        // Con WEP la clave «de grupo» también es la de las tramas para el punto.
        let fila = match par.and_then(|n| self.pares.get(n)) {
            Some(p) if (!de_grupo || v.wep) && p.puesta => p.fila,
            _ => self.fila_propia(indice),
        };
        let pedida = envio.tasas.first();
        let tasa = mac::tasa(banda, basicas, pedida.map(|i| &i.tasa));
        let veces = if pedida.is_some() { mac::veces(envio.tasas) } else { 15 };
        // Con varias tasas, los datos a una estación bajan por la tabla de su
        // fila; lo demás sale a una tasa fija.
        let en_tabla = match par.filter(|_| !gestion && !de_grupo && envio.tasas.len() > 1) {
            Some(n) => self.encadenar(n, banda, basicas, envio.tasas).map_err(|_| ErrorTx::Ausente)?,
            None => false,
        };
        let marca = self.marcar(envio.marca, envio.estacion);
        let conexion = mac::Envio {
            wcid: fila,
            omac: indice as u8,
            cola: if gestion { COLA_GESTION } else { wmm * 4 + envio.acceso as u8 },
            paquete: mac::PAQUETE_CT,
            protegida: envio.clave.is_some(),
            bip: false,
            sin_acuse: envio.sin_acuse,
            agregable: envio.agregable,
            tasa: (!en_tabla).then_some((&tasa, veces)),
            cadena: if en_tabla { veces } else { 0 },
            rts: pedida.is_some_and(|i| i.rts),
            ldpc: false,
            marca,
        };
        let d = mac::txd(&conexion, envio.datos).ok_or(ErrorTx::Medida)?;
        let acceso = if gestion { Acceso::Voz } else { envio.acceso };
        self.t.transmitir(&d, envio.datos, &DatosEnvio { acceso, vif: indice as u8, gestion, cifrada: envio.clave.is_some() })?;
        if !gestion
            && let (Some(n), Some(t)) = (par, tid)
            && let Some(p) = self.pares.get_mut(n)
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
        format!("{} ({})", self.nombre(), self.t.bus())
    }

    fn diario(&self) -> Vec<String> {
        let mut v = self.diario.lineas().to_vec();
        v.push(self.t.resumen());
        if let Some(p) = &self.perdido {
            v.push(format!("apagado: {}", p));
        }
        v
    }

    fn ausente(&self) -> bool {
        Bus::ausente(&self.t)
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        self.detener_busqueda(false);
        self.dejar_de_permanecer();
        if self.encendida
            && let Err(f) = self.apagar_radio()
        {
            notas.push(format!("apagar el MAC: {}", f));
        }
        notas.extend(self.t.dormir());
        self.suspendida = true;
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.t.despertar()?;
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
        String::from(self.nombre())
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
            self.encender_radio()?;
        }
        self.avisarse();
        Ok(())
    }

    fn apagar(&mut self) -> Result<(), Fallo> {
        self.listo()?;
        self.detener_busqueda(false);
        self.dejar_de_permanecer();
        for i in 0..self.vifs.len() {
            if let Err(f) = self.quitar_vif(i) {
                self.diario.avisar(format!("quitar la interfaz al apagar: {}", f));
                self.vifs[i] = None;
            }
        }
        self.contextos.clear();
        self.eventos.clear();
        if self.encendida {
            self.apagar_radio()?;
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
        let r = self.transmitir_trama(envio);
        if r == Err(ErrorTx::ColaLlena) {
            self.avisarse();
        }
        r
    }

    fn poner_interfaz(&mut self, i: &Interfaz) -> Result<(), Fallo> {
        self.listo()?;
        if let Some(n) = self.indice(i.id) {
            self.quitar_vif(n)?;
        }
        // La primera MAC propia es la del punto y el monitor; las demás, de
        // estaciones.
        let libre = match i.modo {
            Modo::Estacion => (1..chip::INTERFACES).find(|n| self.vifs[*n].is_none()),
            _ => self.vifs[0].is_none().then_some(0),
        };
        let Some(indice) = libre else {
            return Err(Fallo::nuevo(Causa::Lleno, "no quedan interfaces de ese modo en el chip"));
        };
        self.poner_aparato(indice, &i.mac, true).map_err(|f| f.en("registrar la interfaz"))?;
        let fila = self.fila_propia(indice);
        self.actualizar_fila(fila);
        let mut enlace = Enlace { mac: i.mac, ..Enlace::default() };
        if i.modo == Modo::PuntoAcceso {
            enlace.bssid = i.mac;
        }
        self.vifs[indice] =
            Some(Vif { id: i.id, modo: i.modo, mac: i.mac, enlace, contexto: None, bss: false, baliza: None, tim: [0; 251], wep: false });
        self.aplicar_filtro();
        self.avisarse();
        Ok(())
    }

    fn quitar_interfaz(&mut self, id_interfaz: u8) -> Result<(), Fallo> {
        self.listo()?;
        let n = self.vif(id_interfaz)?;
        self.quitar_vif(n)
    }

    fn poner_contexto(&mut self, contexto: u8, canal: &Canal) -> Result<(), Fallo> {
        if !self.sirve(canal.banda) {
            return Err(Fallo::no_soportado(&format!("el canal de {} MHz", canal.primario)));
        }
        match self.contextos.iter_mut().find(|(i, _)| *i == contexto) {
            Some((_, c)) => *c = *canal,
            None => self.contextos.push((contexto, *canal)),
        }
        for n in 0..self.vifs.len() {
            if self.vifs[n].as_ref().is_some_and(|v| v.contexto == Some(contexto)) {
                self.aplicar_canal(n)?;
            }
        }
        Ok(())
    }

    fn quitar_contexto(&mut self, contexto: u8) -> Result<(), Fallo> {
        self.contextos.retain(|(i, _)| *i != contexto);
        for v in self.vifs.iter_mut().flatten() {
            if v.contexto == Some(contexto) {
                v.contexto = None;
            }
        }
        Ok(())
    }

    fn ligar_contexto(&mut self, interfaz: u8, _enlace: u8, contexto: Option<u8>) -> Result<(), Fallo> {
        let n = self.vif(interfaz)?;
        if let Some(v) = self.vifs[n].as_mut() {
            v.contexto = contexto;
        }
        self.aplicar_canal(n)
    }

    fn proteger(&mut self, interfaz: u8, _enlace: u8, mhz: Option<u16>, ms: u16) -> Result<(), Fallo> {
        self.listo()?;
        let n = self.vif(interfaz)?;
        if ms == 0 {
            self.dejar_de_permanecer();
            self.avisarse();
            return Ok(());
        }
        let canal = match mhz {
            Some(mhz) => self
                .canal_de(n)
                .filter(|c| c.primario == mhz)
                .or_else(|| Canal::de_20(mhz))
                .ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("{} MHz no es un canal", mhz)))?,
            None => self
                .canal_de(n)
                .or_else(|| Canal::de_20(if self.g2 { 2412 } else { 5180 }))
                .ok_or_else(|| Fallo::no_soportado("retener un canal"))?,
        };
        self.sintonizar(&canal, ordenes::CAMBIO_NORMAL)?;
        let hasta = ahora().saturating_add(i64::from(ms) * 1_000_000);
        self.permanencia = Some((interfaz, hasta));
        self.eventos.push(Evento::Protegido { interfaz });
        self.armar_reloj(hasta);
        self.avisarse();
        Ok(())
    }

    fn fijar_region(&mut self, region: &Region) -> Result<(), Fallo> {
        self.region = Some(region.clone());
        Ok(())
    }

    fn fijar_umbrales(&mut self, rts: Option<u16>, fragmentar: Option<u16>) -> Result<(), Fallo> {
        self.listo()?;
        if fragmentar.is_some() {
            return Err(Fallo::no_soportado("fragmentar en el chip"));
        }
        self.rts = rts.map(u32::from).unwrap_or(0xfffff);
        if self.encendida {
            self.ext(chip::PROTECCION, &comunes::umbral_rts(0, self.rts))?;
        }
        Ok(())
    }

    fn buscar_radar(&mut self, _interfaz: u8, canal: &Canal, ms: u32) -> Result<(), Fallo> {
        self.listo()?;
        if !self.encendida {
            return Err(Fallo::nuevo(Causa::Suspendido, "la radio está apagada"));
        }
        if !radar::hay_region(self.region.as_ref()) {
            return Err(Fallo::no_soportado("buscar radares sin saber la región"));
        }
        if self.capacidades().descarga & descarga::RADAR == 0 {
            return Err(Fallo::no_soportado("buscar radares con este chip"));
        }
        self.detener_busqueda(true);
        self.sintonizar(canal, radar::CAMBIO_RADAR)?;
        self.empezar_a_vigilar(0, *canal, Some(ahora().saturating_add(i64::from(ms) * 1_000_000)))
    }

    fn buscar(&mut self, que: &Buscar) -> Result<(), Fallo> {
        self.listo()?;
        if !self.encendida {
            return Err(Fallo::nuevo(Causa::Suspendido, "la radio está apagada"));
        }
        let n = self.vif(que.interfaz)?;
        self.detener_busqueda(false);
        self.busca = n;
        self.recorrido = Some(Recorrido::nuevo(que));
        self.aplicar_filtro();
        self.seguir_recorrido();
        self.avisarse();
        Ok(())
    }

    fn cancelar_busqueda(&mut self, _interfaz: u8) -> Result<(), Fallo> {
        self.detener_busqueda(true);
        self.avisarse();
        Ok(())
    }

    fn configurar_enlace(&mut self, interfaz: u8, enlace: &Enlace, cambios: u32) -> Result<(), Fallo> {
        self.listo()?;
        let n = self.vif(interfaz)?;
        let Some(v) = self.vifs[n].as_mut() else { return Err(ausente_de_interfaz(interfaz)) };
        v.enlace = enlace.clone();
        let (modo, bss) = (v.modo, v.bss);
        let del_bss = cambio::BSSID | cambio::ASOCIADO | cambio::TASAS | cambio::HT | cambio::BALIZA;
        match modo {
            Modo::Monitor => Ok(()),
            Modo::Estacion if enlace.bssid == [0; 6] => {
                if bss { self.poner_bss(n, false) } else { Ok(()) }
            }
            Modo::Estacion if !bss || cambios & del_bss != 0 => {
                self.poner_bss(n, true)?;
                // Con el AID ya dado, la estación del punto se repite.
                let punto = self.pares.iter().position(|p| p.puesta && p.datos.interfaz == interfaz);
                match punto {
                    Some(p) if cambios & cambio::ASOCIADO != 0 && enlace.asociado => self.mandar_estacion(p),
                    _ => Ok(()),
                }
            }
            Modo::PuntoAcceso if bss && cambios & del_bss != 0 => self.poner_bss(n, true),
            _ if bss && cambios & cambio::EDCA != 0 => self.poner_edca(n),
            _ => Ok(()),
        }
    }

    fn estacion(&mut self, e: &Estacion, estado: EstadoEstacion) -> Result<(), Fallo> {
        self.listo()?;
        let indice = self.vif(e.interfaz)?;
        let punto = self.vifs[indice].as_ref().is_some_and(|v| v.modo == Modo::PuntoAcceso);
        let n = match self.pares.iter().position(|p| p.datos.id == e.id) {
            Some(n) => n,
            None => {
                // La fila 0 es la de gestión.
                let Some(fila) = (1..=self.estaciones()).find(|f| self.pares.iter().all(|p| p.fila != *f)) else {
                    return Err(Fallo::nuevo(Causa::Lleno, "la tabla de estaciones del chip está llena"));
                };
                self.actualizar_fila(fila);
                self.eventos.push(junta::inicial(e.id, JUNTA));
                self.avisarse();
                self.pares.push(Par {
                    junta: 0,
                    fila,
                    datos: e.clone(),
                    estado,
                    puesta: false,
                    senal: 0,
                    tasa_rx: None,
                    tasa_tx: None,
                    ultima: ahora(),
                    fallidas: 0,
                    reintentos: 0,
                    cadena: None,
                    secuencia: [0; 8],
                });
                self.pares.len() - 1
            }
        };
        let Some(p) = self.pares.get_mut(n) else { return Ok(()) };
        p.datos = e.clone();
        p.estado = estado;
        // El registro puede haber reescrito la fila: las tasas se ponen de nuevo.
        p.cadena = None;
        let r = self.mandar_estacion(n);
        if estado == EstadoEstacion::Autorizada && !punto && self.permanencia.is_some_and(|(i, _)| i == e.interfaz) {
            self.dejar_de_permanecer();
            self.avisarse();
        }
        r
    }

    fn quitar_estacion(&mut self, estacion: u16) -> Result<(), Fallo> {
        self.listo()?;
        let Some(n) = self.pares.iter().position(|p| p.datos.id == estacion) else { return Ok(()) };
        self.soltar_estacion(n)
    }

    fn poner_clave(&mut self, c: &Clave) -> Result<UsoClave, Fallo> {
        self.listo()?;
        let Some(codigo) = cifrado_chip(c.cifrado).filter(|_| c.indice <= 3) else {
            return Err(Fallo::no_soportado("un cifrado que hace el servicio"));
        };
        let n = self.vif(c.interfaz)?;
        let punto = self.vifs[n].as_ref().is_some_and(|v| v.modo == Modo::PuntoAcceso);
        let wep = matches!(c.cifrado, Cifrado::Wep40 | Cifrado::Wep104);
        // Cada fila guarda una clave: las WEP que no son la de envío las hace el
        // servicio.
        if wep && !c.para_enviar {
            return Err(Fallo::no_soportado("una clave WEP que no es la de envío"));
        }
        let fila = match c.estacion {
            Some(e) => {
                self.pares
                    .iter()
                    .find(|p| p.datos.id == e && p.puesta)
                    .ok_or_else(|| Fallo::nuevo(Causa::Argumento, "la estación no está asociada"))?
                    .fila
            }
            None => self.fila_propia(n),
        };
        let mut material = [0u8; 32];
        let largo = c.clave.len().min(32);
        material[..largo].copy_from_slice(&c.clave[..largo]);
        // En TKIP el chip quiere primero el MIC de lo que recibe.
        if c.cifrado == Cifrado::Tkip && punto {
            material[16..32].rotate_left(8);
        }
        let mut r = self.clave_en_fila(fila, Some((codigo, c.indice, &material)));
        if wep && !punto {
            let filas: Vec<u16> = self.pares.iter().filter(|p| p.datos.interfaz == c.interfaz && p.puesta).map(|p| p.fila).collect();
            for f in filas {
                r = r.and(self.clave_en_fila(f, Some((codigo, c.indice, &material))));
            }
        }
        if let Some(v) = self.vifs[n].as_mut() {
            v.wep = wep && !punto;
        }
        material.fill(0);
        r.map_err(|f| f.en("instalar la clave"))?;
        Ok(UsoClave::default())
    }

    fn quitar_clave(&mut self, interfaz: u8, estacion: Option<u16>, _enlace: u8, _indice: u8) -> Result<(), Fallo> {
        self.listo()?;
        let n = self.vif(interfaz)?;
        let fila = match estacion {
            Some(e) => match self.pares.iter().find(|p| p.datos.id == e && p.puesta) {
                Some(p) => p.fila,
                None => return Ok(()),
            },
            None => self.fila_propia(n),
        };
        if estacion.is_none() && self.vifs[n].as_mut().is_some_and(|v| core::mem::take(&mut v.wep)) {
            let filas: Vec<u16> = self.pares.iter().filter(|p| p.datos.interfaz == interfaz && p.puesta).map(|p| p.fila).collect();
            for f in filas {
                self.clave_en_fila(f, None)?;
            }
        }
        self.clave_en_fila(fila, None)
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
        let p = self
            .pares
            .iter()
            .find(|p| p.datos.id == estacion && p.puesta)
            .ok_or_else(|| Fallo::nuevo(Causa::Argumento, "la estación no está asociada"))?;
        let siguiente = p.secuencia[usize::from(tid)].wrapping_add(1) & 0xfff;
        let (fila, mac_par) = (p.fila, p.datos.enlaces.first().map(|e| e.mac).unwrap_or(p.datos.mac));
        let indice = self.vif(p.datos.interfaz)?;
        let propia = self.propia_de(indice)?;
        let nada = |envio| ordenes::Acuerdo { tid, envio, poner: false, secuencia: 0, ventana: 0, amsdu: false };
        let (a, respuesta) = match accion {
            AccionBa::PrepararEnvio => return Ok(siguiente),
            AccionBa::RecibirDesde { secuencia, ventana, amsdu } => {
                let ventana = ventana.min(64);
                (ordenes::Acuerdo { tid, envio: false, poner: true, secuencia, ventana, amsdu }, ventana)
            }
            AccionBa::DejarDeRecibir => (nada(false), 0),
            AccionBa::Enviar { ventana, amsdu } => {
                let ventana = ventana.min(64);
                (ordenes::Acuerdo { tid, envio: true, poner: true, secuencia: siguiente, ventana, amsdu }, ventana)
            }
            AccionBa::DejarDeEnviar => (nada(true), 0),
        };
        let tabla = ordenes::agregacion_tabla(fila, mac_par, &a);
        let r = if self.t.mapa().es_7663 {
            self.ext(chip::ESTACION, &ordenes::agregacion_estacion(&propia, fila, &a, Some(&tabla)))
        } else {
            let registro = ordenes::agregacion_estacion(&propia, fila, &a, None);
            // Al enviar, primero la tabla; al recibir, primero el registro.
            if a.envio {
                self.ext(id::WTBL, &tabla).and_then(|()| self.ext(chip::ESTACION, &registro))
            } else {
                self.ext(chip::ESTACION, &registro).and_then(|()| self.ext(id::WTBL, &tabla))
            }
        };
        r.map_err(|f| f.en("cambiar la agregación"))?;
        Ok(respuesta)
    }

    /// El ahorro lo lleva el servicio, avisando al punto con nulas. El chip sigue
    /// escuchando: el firmware que se carga no trae el ahorro (el de descarga,
    /// `mt7663_n9_v3.bin`, sí, y habla otras órdenes).
    fn ahorro(&mut self, interfaz: u8, _como: &Ahorro) -> Result<(), Fallo> {
        self.listo()?;
        let n = self.vif(interfaz)?;
        if self.vifs.get(n).and_then(Option::as_ref).is_none_or(|v| v.modo != Modo::Estacion) {
            return Err(Fallo::no_soportado("el ahorro de energía fuera del modo estación"));
        }
        Ok(())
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

    fn fijar_baliza(&mut self, interfaz: u8, _enlace: u8, baliza: Option<&Baliza>) -> Result<(), Fallo> {
        self.listo()?;
        let n = self.vif(interfaz)?;
        let Some(v) = self.vifs[n].as_mut() else { return Err(ausente_de_interfaz(interfaz)) };
        if v.modo != Modo::PuntoAcceso {
            return Err(Fallo::no_soportado("balizas fuera del modo punto de acceso"));
        }
        let puesto = v.bss;
        v.baliza = baliza.cloned();
        if let Some(b) = baliza {
            v.enlace.intervalo = b.intervalo;
            v.enlace.dtim = b.dtim;
        }
        match baliza {
            Some(_) => {
                if !puesto {
                    self.poner_bss(n, true)?;
                }
                self.mandar_baliza(n)
            }
            None if puesto => {
                self.ext(id::DESCARGA_BALIZA, &ordenes::baliza(n as u8, 0, None))?;
                self.poner_bss(n, false)
            }
            None => Ok(()),
        }
    }

    fn fijar_tim(&mut self, interfaz: u8, aid: u16, hay: bool) -> Result<(), Fallo> {
        let n = self.vif(interfaz)?;
        let Some(v) = self.vifs[n].as_mut() else { return Err(ausente_de_interfaz(interfaz)) };
        let Some(byte) = v.tim.get_mut(usize::from(aid / 8)) else {
            return Err(Fallo::nuevo(Causa::Argumento, "un AID fuera del mapa TIM"));
        };
        let antes = *byte;
        let bit = 1u8 << (aid % 8);
        *byte = if hay { antes | bit } else { antes & !bit };
        if *byte != antes { self.mandar_baliza(n) } else { Ok(()) }
    }

    fn filtrar(&mut self, f: &Filtro) -> Result<(), Fallo> {
        self.listo()?;
        self.filtro = *f;
        if self.encendida {
            self.aplicar_filtro();
        }
        Ok(())
    }

    fn contadores(&self) -> Contadores {
        let mut c = self.cuentas.clone();
        c.otros.push((String::from("órdenes sin respuesta"), u64::from(self.mcu.sin_respuesta)));
        c
    }
}
