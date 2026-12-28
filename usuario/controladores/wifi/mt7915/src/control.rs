//! Lo que el servicio de Wi-Fi le pide al chip, traducido a sus órdenes.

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
use mediatek_wifi::junta;
use mediatek_wifi::connac::{self, COLA_BALIZA, COLA_GESTION};
use mediatek_wifi::recorrido::Recorrido;
use mediatek_wifi::registros::Bus;
use mediatek_wifi::trama;

use crate::radar::{self, Vigilante};
use crate::chip::{Chip, ESTACIONES, Par, Vif, ahora};
use crate::ordenes::{self, id};
use crate::tarjeta::Salida;

/// Lo más que se deja juntar en un A-MSDU: lo que cabe en un envío.
const JUNTA: u16 = 7935;

/// Largo máximo de la baliza que acepta el firmware.
const BALIZA_MAXIMA: usize = 1308;

fn ausente_de_interfaz(id: u8) -> Fallo {
    Fallo::nuevo(Causa::Argumento, format!("la interfaz {} no está puesta", id))
}

/// La cola del chip de una categoría: cuatro por interfaz.
fn cola(indice: usize, acceso: Acceso) -> u8 {
    (indice as u8 % 4) * 4 + acceso as u8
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
        let banda = self.canal_de(indice).map(|c| c.banda).unwrap_or(Banda::G2);
        let v = self.vifs.get(indice).and_then(Option::as_ref).ok_or_else(|| Fallo::nuevo(Causa::Argumento, "no hay esa interfaz"))?;
        Ok(ordenes::Propia {
            indice: indice as u8,
            radio: v.radio,
            punto: v.modo == Modo::PuntoAcceso,
            bssid: v.enlace.bssid,
            aid: v.enlace.aid,
            banda,
        })
    }

    /// Registra la MAC propia en cada radio, o la quita.
    fn poner_aparato(&mut self, indice: usize, mac: &Mac, activo: bool) -> Result<(), Fallo> {
        for n in 0..2u8 {
            if self.radios[usize::from(n)].is_some() {
                self.ext(id::APARATO, &ordenes::aparato(indice as u8, n, activo, mac))?;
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
        let (flujos, flujos160) = self.radios[usize::from(radio & 1)].map(|r| (r.flujos, r.flujos160)).unwrap_or((1, 0));
        let propia_fila = self.fila_propia(indice);
        let Some(v) = self.vifs.get(indice).and_then(Option::as_ref) else { return Ok(()) };
        let (punto, era, id_servicio, wmm) = (v.modo == Modo::PuntoAcceso, v.bss, v.id, v.enlace.wmm);
        let fila = if punto {
            propia_fila
        } else {
            self.pares.iter().find(|p| p.puesta && p.datos.interfaz == id_servicio).map(|p| p.fila).unwrap_or(propia_fila)
        };
        // Con un punto que no es Wi-Fi 6 el BSS se queda sin HE.
        let he = punto || self.pares.iter().any(|p| p.datos.interfaz == id_servicio && p.datos.enlaces.first().is_some_and(|e| e.he.is_some()));
        let (color, rts_he) = (v.enlace.color, v.enlace.rts_he);
        let cuerpo = ordenes::bss(&ordenes::Bss {
            indice: indice as u8,
            radio: if activo { radio } else { v.radio },
            activo,
            punto,
            bssid: v.enlace.bssid,
            fila,
            intervalo: if v.enlace.intervalo == 0 { 100 } else { v.enlace.intervalo },
            dtim: v.enlace.dtim.max(1),
            cifrado: v.cifrado,
            canal,
            flujos,
            flujos160,
            ht: canal.banda != Banda::G6,
            vht: canal.banda == Banda::G5,
            he,
            color,
            rts_he,
        });
        let edca = v.enlace.edca;
        self.ext(id::BSS, &cuerpo).map_err(|f| f.en(if activo { "poner el BSS" } else { "quitar el BSS" }))?;
        if let Some(v) = self.vifs.get_mut(indice).and_then(Option::as_mut) {
            v.bss = activo;
            v.radio = radio;
        }
        let propia = self.propia_de(indice)?;
        if activo {
            let cuerpo = ordenes::estacion(&propia, propia_fila, None, ordenes::AUTORIZADA, !era);
            self.ext(id::ESTACION, &cuerpo).map_err(|f| f.en("registrar la fila de grupo"))?;
            if !era {
                let grupo = self.grupo_de(indice, radio);
                self.ext(id::GRUPO, &ordenes::grupo(propia_fila, grupo))?;
            }
            // Sin parámetros del punto se quedan los del chip.
            if wmm || edca.iter().any(|e| e.aifsn != 0) {
                self.ext(id::EDCA, &ordenes::edca(indice as u8, &edca))?;
            }
        } else if era {
            let cuerpo = ordenes::estacion(&propia, propia_fila, None, ordenes::DESCONECTADA, false);
            self.ext(id::ESTACION, &cuerpo)?;
        }
        Ok(())
    }

    /// El canal con que se arma un BSS antes de que haya contexto.
    fn canal_de_fabrica(&self) -> Option<Canal> {
        let mhz = if self.radio_de(Banda::G2).is_some() {
            2412
        } else if self.radio_de(Banda::G5).is_some() {
            5180
        } else {
            5955
        };
        Canal::de_20(mhz)
    }

    fn poner_edca(&mut self, indice: usize) -> Result<(), Fallo> {
        let Some(v) = self.vifs.get(indice).and_then(Option::as_ref) else { return Ok(()) };
        let cuerpo = ordenes::edca(indice as u8, &v.enlace.edca);
        self.ext(id::EDCA, &cuerpo)
    }

    /// Lleva al chip lo que se sabe de una estación: entra en la tabla al
    /// asociarse.
    fn mandar_estacion(&mut self, n: usize) -> Result<(), Fallo> {
        let Some(par) = self.pares.get(n) else { return Ok(()) };
        let indice = self.vif(par.datos.interfaz)?;
        let propia = self.propia_de(indice)?;
        let flujos = self.radios[usize::from(propia.radio & 1)].map(|r| r.flujos).unwrap_or(1);
        let canal = self.canal_de(indice).or_else(|| self.canal_de_fabrica());
        let grupo = self.grupo_de(indice, propia.radio);
        let Some(par) = self.pares.get(n) else { return Ok(()) };
        let asociada = par.estado >= EstadoEstacion::Asociada;
        if !asociada && !par.puesta {
            return Ok(());
        }
        let Some(enlace) = par.datos.enlaces.first() else {
            return Err(Fallo::nuevo(Causa::Argumento, "una estación sin ningún enlace"));
        };
        let (fila, puesta, autorizada) = (par.fila, par.puesta, par.estado == EstadoEstacion::Autorizada);
        let otra = ordenes::Otra { fila, mac: enlace.mac, aid: par.datos.aid, wmm: par.datos.wmm, enlace };
        let mut ordenes_de_estacion: Vec<(u8, Vec<u8>)> = Vec::new();
        if !asociada {
            ordenes_de_estacion.push((id::ESTACION, ordenes::estacion(&propia, fila, Some(&otra), ordenes::DESCONECTADA, false)));
        } else {
            if !puesta {
                ordenes_de_estacion.push((id::ESTACION, ordenes::estacion(&propia, fila, Some(&otra), ordenes::CONECTADA, true)));
                ordenes_de_estacion.push((id::GRUPO, ordenes::grupo(fila, grupo)));
            }
            if let Some(canal) = canal {
                ordenes_de_estacion.push((id::ESTACION, ordenes::tasas(&propia, fila, &otra, &canal, flujos)));
            }
            if autorizada {
                ordenes_de_estacion.push((id::ESTACION, ordenes::estacion(&propia, fila, Some(&otra), ordenes::AUTORIZADA, false)));
            }
        }
        for (orden, cuerpo) in &ordenes_de_estacion {
            self.ext(*orden, cuerpo).map_err(|f| f.en("registrar la estación"))?;
        }
        if let Some(p) = self.pares.get_mut(n) {
            p.puesta = asociada;
        }
        // Como estación, la fila del punto es la de las tramas de grupo del BSS.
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
        let r = self.ext(id::ESTACION, &ordenes::baja(&propia, par.fila, mac));
        self.actualizar_fila(par.fila);
        r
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
        let fila = self.fila_propia(indice);
        let banda = self.canal_de(indice).map(|c| c.banda).unwrap_or(Banda::G2);
        let Some(v) = self.vifs.get(indice).and_then(Option::as_ref) else { return Ok(()) };
        let Some(b) = &v.baliza else { return Ok(()) };
        let mut trama = b.cabeza.clone();
        let posicion_tim = trama.len();
        // Elemento TIM: cuenta y periodo de DTIM, y el mapa de quién tiene tramas.
        let primero = v.tim.iter().position(|x| *x != 0).map(|p| p & !1).unwrap_or(0);
        let ultimo = v.tim.iter().rposition(|x| *x != 0).unwrap_or(primero).max(primero);
        let mapa = v.tim.get(primero..=ultimo).unwrap_or(&[0]);
        trama.extend_from_slice(&[5, (mapa.len() + 3) as u8, 0, b.dtim.max(1), primero as u8]);
        trama.extend_from_slice(mapa);
        trama.extend_from_slice(&b.cola);
        let antenas = self.radios[usize::from(v.radio & 1)].map(|r| r.mascara()).unwrap_or(1);
        let envio = connac::Envio {
            wcid: fila,
            omac: indice as u8,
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
        let d = connac::txd(&envio, &trama).ok_or_else(|| Fallo::protocolo("la baliza no es una trama 802.11"))?;
        let mut paquete = Vec::with_capacity(32 + trama.len());
        for (i, palabra) in d.iter().take(8).enumerate() {
            // Formato de paquete «para el firmware».
            let p = if i == 0 { *palabra | 3 << 23 } else { *palabra };
            paquete.extend_from_slice(&p.to_le_bytes());
        }
        paquete.extend_from_slice(&trama);
        if paquete.len() > BALIZA_MAXIMA {
            return Err(Fallo::no_soportado("una baliza tan larga"));
        }
        let cuerpo = ordenes::baliza(indice as u8, Some((&paquete, posicion_tim as u16)));
        self.ext(id::BSS, &cuerpo).map_err(|f| f.en("poner la baliza"))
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
        // Fuera del canal propio, la radio y la banda son las de ese canal.
        let banda = envio
            .fuera_de_canal
            .and_then(Banda::de_mhz)
            .or_else(|| self.canal_de(indice).map(|c| c.banda))
            .unwrap_or(Banda::G2);
        let basicas = v.enlace.tasas_basicas;
        let radio = self.radio_de(banda).unwrap_or(v.radio);
        let c = trama::Cabecera::de(envio.datos).ok_or(ErrorTx::Medida)?;
        let (gestion, grupo, secuencia) = (c.es_gestion(), trama::es_grupo(&c.direccion1()), c.secuencia());
        let tid = envio.tid.or_else(|| c.tid());
        let par = match envio.estacion {
            Some(n) => Some(self.pares.iter().position(|p| p.datos.id == n).ok_or(ErrorTx::Desconocida)?),
            None => None,
        };
        // Con la clave de grupo, o antes de estar en la tabla, va por la fila de
        // la interfaz.
        let de_grupo = matches!(envio.clave, Some((_, false)));
        let fila = match par.and_then(|n| self.pares.get(n)) {
            Some(p) if !de_grupo && p.puesta => p.fila,
            _ => self.fila_propia(indice),
        };
        let pedida = envio.tasas.first().map(|i| &i.tasa);
        let tasa = (gestion || grupo || !c.es_datos()).then(|| Self::tasa_fija(banda, basicas, pedida));
        let marca = self.marcar(envio.marca, envio.estacion);
        let antenas = self.radios[usize::from(radio & 1)].map(|r| r.mascara()).unwrap_or(1);
        let acceso = if gestion { Acceso::Voz } else { envio.acceso };
        let conexion = connac::Envio {
            wcid: fila,
            omac: indice as u8,
            banda: radio,
            cola: if gestion { COLA_GESTION } else { cola(indice, envio.acceso) },
            usb: false,
            protegida: envio.clave.is_some(),
            bip: false,
            sin_acuse: envio.sin_acuse,
            tasa,
            antenas,
            marca,
            numerada: true,
        };
        let d = connac::txd(&conexion, envio.datos).ok_or(ErrorTx::Medida)?;
        self.t.transmitir(&Salida {
            banda: radio,
            txd: &d,
            trama: envio.datos,
            acceso,
            bss: indice as u8,
            cifrada: envio.clave.is_some(),
            gestion,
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
        self.poner_aparato(indice, &i.mac, true).map_err(|f| f.en("registrar la interfaz"))?;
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
            for n in 0..2u8 {
                if let Some(canal) = self.radios[usize::from(n)].and_then(|r| r.canal) {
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
            for n in 0..2u8 {
                if self.radios[usize::from(n)].is_some() {
                    self.ext(id::PROTECCION, &ordenes::umbral_rts(n, self.rts))?;
                }
            }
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
        self.detener_busqueda(false);
        let n = self.sintonizar(canal, radar::CAMBIO_RADAR)?;
        self.empezar_a_vigilar(n, *canal, Some(ahora().saturating_add(i64::from(ms) * 1_000_000)))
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
        let (fila, muar) = match c.estacion {
            Some(e) => {
                let p = self
                    .pares
                    .iter()
                    .find(|p| p.datos.id == e && p.puesta)
                    .ok_or_else(|| Fallo::nuevo(Causa::Argumento, "la estación no está asociada"))?;
                (p.fila, n as u8)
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
        let cuerpo = ordenes::clave(n as u8, fila, muar, Some((codigo, c.indice, &material[..largo])));
        material.fill(0);
        self.ext(id::ESTACION, &cuerpo).map_err(|f| f.en("instalar la clave"))?;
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
        let (fila, muar) = match estacion {
            Some(e) => match self.pares.iter().find(|p| p.datos.id == e && p.puesta) {
                Some(p) => (p.fila, n as u8),
                None => return Ok(()),
            },
            None => {
                if let Some(v) = self.vifs[n].as_mut() {
                    v.cifrado = 0;
                }
                (self.fila_propia(n), 0xe)
            }
        };
        self.ext(id::ESTACION, &ordenes::clave(n as u8, fila, muar, None))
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
        let (fila, mac) = (p.fila, p.datos.enlaces.first().map(|e| e.mac).unwrap_or(p.datos.mac));
        let indice = self.vif(p.datos.interfaz)?;
        let propia = self.propia_de(indice)?;
        let (a, respuesta) = match accion {
            AccionBa::PrepararEnvio => return Ok(siguiente),
            AccionBa::RecibirDesde { secuencia, ventana, amsdu } => {
                let ventana = ventana.min(64);
                (ordenes::Acuerdo { tid, envio: false, poner: true, secuencia, ventana, amsdu }, ventana)
            }
            AccionBa::DejarDeRecibir => (ordenes::Acuerdo { tid, envio: false, poner: false, secuencia: 0, ventana: 0, amsdu: false }, 0),
            AccionBa::Enviar { ventana, amsdu } => {
                let ventana = ventana.min(64);
                (ordenes::Acuerdo { tid, envio: true, poner: true, secuencia: siguiente, ventana, amsdu }, ventana)
            }
            AccionBa::DejarDeEnviar => (ordenes::Acuerdo { tid, envio: true, poner: false, secuencia: 0, ventana: 0, amsdu: false }, 0),
        };
        for cuerpo in ordenes::agregacion(&propia, fila, mac, &a) {
            self.ext(id::ESTACION, &cuerpo).map_err(|f| f.en("cambiar la agregación"))?;
        }
        Ok(respuesta)
    }

    /// El ahorro lo lleva el servicio, avisando al punto con nulas. El chip sigue
    /// escuchando: su firmware no sabe dormirlo como estación.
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
                self.ext(id::BSS, &ordenes::baliza(n as u8, None))?;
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
