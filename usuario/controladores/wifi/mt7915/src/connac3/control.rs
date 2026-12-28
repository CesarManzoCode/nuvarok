//! Lo que el servicio de Wi-Fi le pide al MT7996 y parientes, traducido a sus
//! órdenes unificadas.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::familias::wifi::{
    Acceso, AccionBa, Ahorro, Baliza, Banda, Buscar, Canal, Capacidades, Cifrado, Clave, Contadores, ControladorWifi, Enlace, Envio, ErrorTx,
    Estacion, EstadoEstacion, Filtro, Formato, Interfaz, Mac, MedidasEstacion, Modo, Novedades, Region, UsoClave, cambio,
};
use controlador::familias::{Comun, Reanudacion};
use controlador::{Causa, Fallo};
use mediatek_wifi::aire;
use mediatek_wifi::connac::{self, COLA_BALIZA, COLA_GESTION};
use mediatek_wifi::recorrido::{Recorrido, baliza_con_tim};
use mediatek_wifi::registros::Bus;
use mediatek_wifi::trama;

use super::chip::{Chip, Descriptor, ESTACIONES, Par, RADIOS, Vif, ahora};
use super::ordenes::{self, id};
use super::tarjeta::Salida;

/// Largo máximo de la baliza, con su descriptor, que acepta el firmware.
const BALIZA_MAXIMA: usize = 1520;

fn ausente_de_interfaz(id: u8) -> Fallo {
    Fallo::nuevo(Causa::Argumento, format!("la interfaz {} no está puesta", id))
}

/// El conjunto de colas de una interfaz: el primero como punto de acceso y el
/// último como estación.
fn conjunto(punto: bool) -> u8 {
    if punto { 0 } else { 3 }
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

    /// Lo de la interfaz que entra en los registros de sus estaciones.
    fn propia_de(&self, indice: usize) -> Result<ordenes::Propia, Fallo> {
        let banda = self.canal_de(indice).map(|c| c.banda).or_else(|| self.canal_de_fabrica().map(|c| c.banda)).unwrap_or(Banda::G2);
        let v = self.vifs.get(indice).and_then(Option::as_ref).ok_or_else(|| Fallo::nuevo(Causa::Argumento, "no hay esa interfaz"))?;
        Ok(ordenes::Propia {
            indice: indice as u8,
            omac: v.omac,
            punto: v.modo == Modo::PuntoAcceso,
            bssid: v.enlace.bssid,
            aid: v.enlace.aid,
            banda,
        })
    }

    /// La posición libre para la MAC de una interfaz nueva. Las estaciones
    /// caben en las tres primeras; los puntos, en la 0 o en las de puntos
    /// adicionales.
    fn elegir_omac(&self, indice: usize, modo: Modo) -> u8 {
        let libre = |o: u8| self.vifs.iter().flatten().all(|v| v.omac != o);
        match modo {
            Modo::Estacion => (1..=3).find(|o| libre(*o)).unwrap_or(0),
            _ if libre(0) => 0,
            _ => 0x11 + indice as u8,
        }
    }

    /// Registra la MAC propia en cada radio, o la quita.
    fn poner_aparato(&mut self, omac: u8, mac: &Mac, activo: bool) -> Result<(), Fallo> {
        for n in 0..RADIOS as u8 {
            if self.radio(n).is_some() {
                self.a_ambos(id::APARATO, &ordenes::aparato(omac, n, activo, mac))?;
            }
        }
        Ok(())
    }

    /// Pone (o actualiza) o quita el BSS de la interfaz, con su fila de grupo.
    fn poner_bss(&mut self, indice: usize, activo: bool) -> Result<(), Fallo> {
        let Some(canal) = self.canal_de(indice).or_else(|| self.canal_de_fabrica()) else { return Ok(()) };
        let Some(radio) = self.radio_de(canal.banda) else { return Ok(()) };
        let Some(v) = self.vifs.get(indice).and_then(Option::as_ref) else { return Ok(()) };
        // Cambiar de radio: primero se quita de donde estaba.
        if v.bss && activo && v.radio != radio {
            self.poner_bss(indice, false)?;
        }
        let flujos = self.radio(radio).map(|r| r.flujos).unwrap_or(1);
        let propia_fila = self.fila_propia(indice);
        let Some(v) = self.vifs.get(indice).and_then(Option::as_ref) else { return Ok(()) };
        let (punto, era, id_servicio, wmm) = (v.modo == Modo::PuntoAcceso, v.bss, v.id, v.enlace.wmm);
        let fila_par = if v.modo == Modo::Estacion {
            self.pares.iter().find(|p| p.puesta && p.datos.interfaz == id_servicio).map(|p| p.fila).unwrap_or(propia_fila)
        } else {
            propia_fila
        };
        let cuerpo = ordenes::bss(&ordenes::Bss {
            indice: indice as u8,
            omac: v.omac,
            banda_chip: if activo { radio } else { v.radio },
            activo,
            punto: v.modo != Modo::Estacion,
            bssid: v.enlace.bssid,
            fila_grupo: propia_fila,
            fila_par,
            intervalo: if v.enlace.intervalo == 0 { 100 } else { v.enlace.intervalo },
            dtim: v.enlace.dtim.max(1),
            wmm: conjunto(punto),
            cifrado: v.cifrado,
            canal,
            flujos,
            ranura_corta: v.enlace.ranura_corta,
            mapa_he: aire::mapa_he(flujos),
        });
        let edca = v.enlace.edca;
        self.a_ambos(id::BSS, &cuerpo).map_err(|f| f.en(if activo { "poner el BSS" } else { "quitar el BSS" }))?;
        if let Some(v) = self.vifs.get_mut(indice).and_then(Option::as_mut) {
            v.bss = activo;
            v.radio = radio;
        }
        let propia = self.propia_de(indice)?;
        if activo {
            let cuerpo = ordenes::estacion(&propia, propia_fila, None, ordenes::AUTORIZADA, !era);
            self.a_ambos(id::ESTACION, &cuerpo).map_err(|f| f.en("registrar la fila de grupo"))?;
            // Sin parámetros del punto se quedan los del chip.
            if wmm || edca.iter().any(|e| e.aifsn != 0) {
                self.uni(id::EDCA, &ordenes::edca(indice as u8, &edca))?;
            }
        } else if era {
            let cuerpo = ordenes::estacion(&propia, propia_fila, None, ordenes::DESCONECTADA, false);
            self.a_ambos(id::ESTACION, &cuerpo)?;
        }
        Ok(())
    }

    /// El canal con que se arma un BSS antes de que haya contexto.
    fn canal_de_fabrica(&self) -> Option<Canal> {
        let mhz = match self.radios.iter().flatten().next()?.banda {
            Banda::G2 => 2412,
            Banda::G5 => 5180,
            Banda::G6 => 5955,
        };
        Canal::de_20(mhz)
    }

    fn poner_edca(&mut self, indice: usize) -> Result<(), Fallo> {
        let Some(v) = self.vifs.get(indice).and_then(Option::as_ref) else { return Ok(()) };
        let cuerpo = ordenes::edca(indice as u8, &v.enlace.edca);
        self.uni(id::EDCA, &cuerpo)
    }

    /// Lleva al chip lo que se sabe de una estación: entra en la tabla al
    /// asociarse.
    fn mandar_estacion(&mut self, n: usize) -> Result<(), Fallo> {
        let Some(par) = self.pares.get(n) else { return Ok(()) };
        let indice = self.vif(par.datos.interfaz)?;
        let propia = self.propia_de(indice)?;
        let radio = self.vifs.get(indice).and_then(Option::as_ref).map(|v| v.radio).unwrap_or(0);
        let flujos = self.radio(radio).map(|r| r.flujos).unwrap_or(1);
        let canal = self.canal_de(indice).or_else(|| self.canal_de_fabrica());
        let Some(par) = self.pares.get(n) else { return Ok(()) };
        let asociada = par.estado >= EstadoEstacion::Asociada;
        if !asociada && !par.puesta {
            return Ok(());
        }
        let Some(enlace) = par.datos.enlaces.first() else {
            return Err(Fallo::nuevo(Causa::Argumento, "una estación sin ningún enlace"));
        };
        let (fila, puesta, autorizada) = (par.fila, par.puesta, par.estado == EstadoEstacion::Autorizada);
        let otra = ordenes::Otra { mac: enlace.mac, aid: par.datos.aid, wmm: par.datos.wmm, enlace };
        let mut ordenes_de_estacion: Vec<Vec<u8>> = Vec::new();
        if !asociada {
            ordenes_de_estacion.push(ordenes::estacion(&propia, fila, Some(&otra), ordenes::DESCONECTADA, false));
        } else {
            if !puesta {
                ordenes_de_estacion.push(ordenes::estacion(&propia, fila, Some(&otra), ordenes::CONECTADA, true));
            }
            if let Some(canal) = canal {
                ordenes_de_estacion.push(ordenes::tasas(&propia, fila, &otra, &canal, flujos));
            }
            if autorizada {
                ordenes_de_estacion.push(ordenes::estacion(&propia, fila, Some(&otra), ordenes::AUTORIZADA, false));
            }
        }
        for cuerpo in &ordenes_de_estacion {
            self.a_ambos(id::ESTACION, cuerpo).map_err(|f| f.en("registrar la estación"))?;
        }
        if let Some(p) = self.pares.get_mut(n) {
            p.puesta = asociada;
        }
        // Como estación, el BSS nombra la fila del punto.
        if !propia.punto && puesta != asociada {
            self.poner_bss(indice, true)?;
        }
        Ok(())
    }

    /// Quita una estación del chip.
    fn soltar_estacion(&mut self, n: usize) -> Result<(), Fallo> {
        if n >= self.pares.len() {
            return Ok(());
        }
        let par = self.pares.remove(n);
        if !par.puesta {
            return Ok(());
        }
        let indice = self.vif(par.datos.interfaz)?;
        let propia = self.propia_de(indice)?;
        let mac = par.datos.enlaces.first().map(|e| e.mac).unwrap_or(par.datos.mac);
        let r = self.a_ambos(id::ESTACION, &ordenes::baja(&propia, par.fila, mac));
        self.actualizar_fila(par.fila);
        r
    }

    fn quitar_vif(&mut self, indice: usize) -> Result<(), Fallo> {
        let Some(v) = self.vifs.get(indice).and_then(Option::as_ref) else { return Ok(()) };
        let (id_servicio, mac, bss, omac) = (v.id, v.mac, v.bss, v.omac);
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
        self.poner_aparato(omac, &mac, false)?;
        self.vifs[indice] = None;
        self.aplicar_filtro();
        Ok(())
    }

    /// Reprograma lo que depende del canal de una interfaz.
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

    /// La baliza del punto de acceso, con su TIM, al firmware.
    fn mandar_baliza(&mut self, indice: usize) -> Result<(), Fallo> {
        let banda = self.canal_de(indice).map(|c| c.banda).unwrap_or(Banda::G2);
        let Some(v) = self.vifs.get(indice).and_then(Option::as_ref) else { return Ok(()) };
        let Some(b) = &v.baliza else { return Ok(()) };
        let posicion_tim = b.cabeza.len();
        let trama = baliza_con_tim(b, &v.tim);
        let antenas = self.radio(v.radio).map(|r| r.mascara()).unwrap_or(1);
        // Las balizas van con la fila común, la 0.
        let envio = connac::Envio {
            wcid: 0,
            omac: v.omac,
            banda: v.radio,
            cola: COLA_BALIZA,
            usb: false,
            protegida: false,
            bip: false,
            sin_acuse: true,
            tasa: Some(Self::tasa_fija(banda, v.enlace.tasas_basicas, None)),
            antenas,
            marca: 0,
            numerada: false,
        };
        let d = self
            .descriptor(&Descriptor { envio, trama: &trama })
            .ok_or_else(|| Fallo::protocolo("la baliza no es una trama 802.11"))?;
        let mut paquete = Vec::with_capacity(32 + trama.len());
        for palabra in d.iter().take(8) {
            paquete.extend_from_slice(&palabra.to_le_bytes());
        }
        paquete.extend_from_slice(&trama);
        if paquete.len() > BALIZA_MAXIMA {
            return Err(Fallo::no_soportado("una baliza tan larga"));
        }
        let cuerpo = ordenes::baliza(indice as u8, Some((&paquete, posicion_tim as u16)));
        self.a_ambos(id::BSS, &cuerpo).map_err(|f| f.en("poner la baliza"))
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
        let (omac, punto, propio, basicas) = (v.omac, v.modo == Modo::PuntoAcceso, v.radio, v.enlace.tasas_basicas);
        // Fuera del canal propio, la radio y la banda son las de ese canal.
        let banda = envio
            .fuera_de_canal
            .and_then(Banda::de_mhz)
            .or_else(|| self.canal_de(indice).map(|c| c.banda))
            .or_else(|| self.canal_de_fabrica().map(|c| c.banda))
            .unwrap_or(Banda::G2);
        let radio = self.radio_de(banda).unwrap_or(propio);
        let c = trama::Cabecera::de(envio.datos).ok_or(ErrorTx::Medida)?;
        let (gestion, grupo, secuencia) = (c.es_gestion(), trama::es_grupo(&c.direccion1()), c.secuencia());
        let tid = envio.tid.or_else(|| c.tid());
        let agrega = if gestion { c.pide_agregar() } else { None };
        let par = match envio.estacion {
            Some(n) => Some(self.pares.iter().position(|p| p.datos.id == n).ok_or(ErrorTx::Desconocida)?),
            None => None,
        };
        // Con la clave de grupo, o antes de estar en la tabla, va por la fila de
        // la interfaz.
        let de_grupo = matches!(envio.clave, Some((_, false)));
        let de_estacion = match par.and_then(|n| self.pares.get(n)) {
            Some(p) if !de_grupo && p.puesta => Some(p.fila),
            _ => None,
        };
        let pedida = envio.tasas.first().map(|i| &i.tasa);
        let tasa = (gestion || grupo || !c.es_datos()).then(|| Self::tasa_fija(banda, basicas, pedida));
        let marca = self.marcar(envio.marca, envio.estacion);
        let antenas = self.radio(radio).map(|r| r.mascara()).unwrap_or(1);
        let acceso = if gestion { Acceso::Voz } else { envio.acceso };
        let conexion = connac::Envio {
            wcid: de_estacion.unwrap_or_else(|| self.fila_propia(indice)),
            omac,
            banda: radio,
            cola: if gestion { COLA_GESTION } else { conjunto(punto) * 4 + envio.acceso as u8 },
            usb: false,
            protegida: envio.clave.is_some(),
            bip: false,
            sin_acuse: envio.sin_acuse,
            tasa,
            antenas,
            marca,
            numerada: true,
        };
        let d = self.descriptor(&Descriptor { envio: conexion, trama: envio.datos }).ok_or(ErrorTx::Medida)?;
        self.t.transmitir(&Salida {
            banda: radio,
            txd: &d,
            trama: envio.datos,
            acceso,
            bss: indice as u8,
            cifrada: envio.clave.is_some(),
            gestion,
            estacion: de_estacion,
            agrega,
        })?;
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

/// El número con que el MCU conoce el cifrado.
fn cifrado_mcu(c: Cifrado) -> Option<u8> {
    match c {
        Cifrado::Tkip => Some(4),
        Cifrado::Ccmp128 => Some(5),
        Cifrado::Ccmp256 => Some(6),
        Cifrado::Gcmp128 => Some(7),
        Cifrado::Gcmp256 => Some(8),
        _ => None,
    }
}

impl Comun for Chip {
    fn describir(&self) -> String {
        format!("{} (PCIe)", self.nombre())
    }

    fn diario(&self) -> Vec<String> {
        let mut v = self.diario.lineas().to_vec();
        v.push(self.t.resumen());
        v.push(self.describir_radios());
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
        // Se arranca de cero: el servicio vuelve a poner lo suyo.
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

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Novedades {
        self.recoger(numero)
    }

    fn revisar(&mut self) -> Novedades {
        // Un número que no es de ningún aviso: recoge sin más.
        self.recoger(u32::MAX)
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
        let Some(indice) = self.vifs.iter().position(Option::is_none) else {
            return Err(Fallo::nuevo(Causa::Lleno, "no quedan interfaces en el chip"));
        };
        let omac = self.elegir_omac(indice, i.modo);
        self.poner_aparato(omac, &i.mac, true).map_err(|f| f.en("registrar la interfaz"))?;
        let fila = self.fila_propia(indice);
        self.actualizar_fila(fila);
        let mut enlace = Enlace { mac: i.mac, ..Enlace::default() };
        if i.modo == Modo::PuntoAcceso {
            enlace.bssid = i.mac;
        }
        let radio = self.canal_de_fabrica().and_then(|c| self.radio_de(c.banda)).unwrap_or(0);
        self.vifs[indice] = Some(Vif {
            id: i.id,
            modo: i.modo,
            mac: i.mac,
            enlace,
            contexto: None,
            radio,
            omac,
            cifrado: 0,
            bss: false,
            baliza: None,
            tim: [0; 251],
        });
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
        if self.radio_de(canal.banda).is_none() {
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
            None => self.canal_de(n).or_else(|| self.canal_de_fabrica()).ok_or_else(|| Fallo::no_soportado("retener un canal"))?,
        };
        self.sintonizar(&canal, ordenes::CAMBIO_NORMAL)?;
        let hasta = ahora().saturating_add(i64::from(ms) * 1_000_000);
        self.permanencia = Some((interfaz, hasta));
        self.eventos.push(controlador::familias::wifi::Evento::Protegido { interfaz });
        self.armar_reloj(hasta);
        self.avisarse();
        Ok(())
    }

    fn fijar_region(&mut self, region: &Region) -> Result<(), Fallo> {
        self.region = Some(region.clone());
        if self.encendida {
            for n in 0..RADIOS as u8 {
                if let Some(canal) = self.radio(n).and_then(|r| r.canal) {
                    self.limitar_potencia(n, &canal)?;
                }
            }
        }
        Ok(())
    }

    fn fijar_umbrales(&mut self, rts: Option<u16>, fragmentar: Option<u16>) -> Result<(), Fallo> {
        self.listo()?;
        if fragmentar.is_some() {
            return Err(Fallo::no_soportado("fragmentar en el chip"));
        }
        // Sin umbral: uno que ninguna trama alcanza.
        self.rts = rts.map(u32::from).unwrap_or(0xfffff);
        if self.encendida {
            for n in 0..RADIOS as u8 {
                if self.radio(n).is_some() {
                    self.uni(id::BANDA, &ordenes::umbral_rts(n, self.rts))?;
                }
            }
        }
        Ok(())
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
                // La fila 0 no se usa.
                let Some(fila) = (1..=ESTACIONES).find(|f| self.pares.iter().all(|p| p.fila != *f)) else {
                    return Err(Fallo::nuevo(Causa::Lleno, "la tabla de estaciones del chip está llena"));
                };
                self.actualizar_fila(fila);
                self.pares.push(Par {
                    fila,
                    datos: e.clone(),
                    estado,
                    puesta: false,
                    senal: 0,
                    tasa_rx: None,
                    tasa_tx: None,
                    ultima: ahora(),
                    fallidas: 0,
                    secuencia: [0; 8],
                });
                self.pares.len() - 1
            }
        };
        let Some(p) = self.pares.get_mut(n) else { return Ok(()) };
        p.datos = e.clone();
        p.estado = estado;
        let r = self.mandar_estacion(n);
        // Ya no hace falta retener el canal de la unión.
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
        let Some(codigo) = cifrado_mcu(c.cifrado).filter(|_| c.indice <= 3) else {
            return Err(Fallo::no_soportado("un cifrado que hace el servicio"));
        };
        let n = self.vif(c.interfaz)?;
        let punto = self.vifs[n].as_ref().is_some_and(|v| v.modo == Modo::PuntoAcceso);
        let omac = self.vifs[n].as_ref().map(|v| v.omac).unwrap_or(0);
        let (fila, muar) = match c.estacion {
            Some(e) => {
                let p = self
                    .pares
                    .iter()
                    .find(|p| p.datos.id == e && p.puesta)
                    .ok_or_else(|| Fallo::nuevo(Causa::Argumento, "la estación no está asociada"))?;
                (p.fila, omac)
            }
            None => (self.fila_propia(n), 0xe),
        };
        let mut material = [0u8; 32];
        let largo = c.clave.len().min(32);
        material[..largo].copy_from_slice(&c.clave[..largo]);
        // En TKIP el chip quiere primero el MIC de lo que recibe: la estación
        // recibe con el del autenticador, que ya va primero.
        if c.cifrado == Cifrado::Tkip && punto {
            material[16..32].rotate_left(8);
        }
        let mut cuerpo = ordenes::clave(n as u8, fila, muar, codigo, c.indice, &material[..largo]);
        material.fill(0);
        let r = self.a_ambos(id::ESTACION, &cuerpo).map_err(|f| f.en("instalar la clave"));
        cuerpo.fill(0);
        r?;
        // El BSS dice con qué cifra las tramas de grupo.
        if c.estacion.is_none()
            && let Some(v) = self.vifs[n].as_mut()
        {
            v.cifrado = codigo;
            if v.bss {
                self.poner_bss(n, true)?;
            }
        }
        Ok(UsoClave::default())
    }

    fn quitar_clave(&mut self, interfaz: u8, estacion: Option<u16>, _enlace: u8, _indice: u8) -> Result<(), Fallo> {
        self.listo()?;
        let n = self.vif(interfaz)?;
        // El firmware no tiene cómo quitar estas claves: se van con la estación
        // o las pisa la siguiente.
        if estacion.is_none()
            && let Some(v) = self.vifs[n].as_mut()
        {
            v.cifrado = 0;
        }
        Ok(())
    }

    fn agregacion(&mut self, estacion: u16, tid: u8, accion: AccionBa) -> Result<u16, Fallo> {
        self.listo()?;
        let tid = tid & 7;
        let p = self
            .pares
            .iter()
            .find(|p| p.datos.id == estacion && p.puesta)
            .ok_or_else(|| Fallo::nuevo(Causa::Argumento, "la estación no está asociada"))?;
        let siguiente = p.secuencia[usize::from(tid)].wrapping_add(1) & 0xfff;
        let fila = p.fila;
        let indice = self.vif(p.datos.interfaz)?;
        let propia = self.propia_de(indice)?;
        // (hacia dónde, poner, secuencia, ventana, A-MSDU)
        let (envio, poner, secuencia, ventana, amsdu) = match accion {
            AccionBa::PrepararEnvio => return Ok(siguiente),
            AccionBa::RecibirDesde { secuencia, ventana, amsdu } => (false, true, secuencia, ventana.min(64), amsdu),
            AccionBa::DejarDeRecibir => (false, false, 0, 0, false),
            AccionBa::Enviar { ventana, amsdu } => (true, true, siguiente, ventana.min(64), amsdu),
            AccionBa::DejarDeEnviar => (true, false, 0, 0, false),
        };
        let cuerpo = ordenes::agregacion(&propia, fila, tid, envio, poner, secuencia, ventana, amsdu);
        self.a_ambos(id::ESTACION, &cuerpo).map_err(|f| f.en("cambiar la agregación"))?;
        Ok(ventana)
    }

    fn ahorro(&mut self, interfaz: u8, a: &Ahorro) -> Result<(), Fallo> {
        self.listo()?;
        self.vif(interfaz)?;
        if a.activo { Err(Fallo::no_soportado("el ahorro de energía en estos chips de punto de acceso")) } else { Ok(()) }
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
                self.a_ambos(id::BSS, &ordenes::baliza(n as u8, None))?;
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
