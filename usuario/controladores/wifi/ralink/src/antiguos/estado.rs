//! Lo que el servicio de Wi-Fi le pide a cualquiera de los chips anteriores: las
//! interfaces, los canales, las estaciones y las balizas. El chip no cifra, no
//! agrega ni elige la tasa; todo eso es del servicio.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::familias::wifi::{
    Ahorro,
    Acceso, Banda, Baliza, Canal, Capacidades, Combinacion, Contadores, ControladorWifi, Enlace, Envio, ErrorTx, Estacion,
    EstadoEstacion, Evento, Filtro, Formato, Interfaz, Mac, MedidasEstacion, Modo, Novedades, Region, Reparto, TASAS_LEGADAS, Tasa,
    Trama, cambio, limite, sabe,
};
use controlador::familias::{Comun, Reanudacion};
use controlador::modulo::Diario;
use controlador::{Avisos, Causa, Fallo};
use mediatek_wifi::recorrido::baliza_con_tim;
use mediatek_wifi::reloj::Reloj;
use mediatek_wifi::{tasas, trama};

use super::{Circuito, Erp, Filtrado, Salida, Sincronia};
use crate::siesta::{AVISO_SIESTA, Siesta, Toca};

/// Aviso propio: hay eventos que entregar.
const AVISO_SEGUIR: u32 = 3;
/// Las que se llevan a la vez como punto de acceso.
const ESTACIONES: u16 = 32;
/// Cada cuánto se mira que el aparato siga ahí.
const VIGILAR: i64 = 1_000_000_000;

fn ahora() -> i64 {
    biblioteca::tiempo::monotonico()
}

fn sin_interfaz(id: u8) -> Fallo {
    Fallo::nuevo(Causa::Argumento, format!("la interfaz {} no está puesta", id))
}

struct Vif {
    id: u8,
    modo: Modo,
    mac: Mac,
    enlace: Enlace,
    contexto: Option<u8>,
    baliza: Option<Baliza>,
    tim: [u8; 251],
}

struct Par {
    id: u16,
    interfaz: u8,
    mac: Mac,
    senal: i8,
    tasa_tx: Option<Tasa>,
    tasa_rx: Option<Tasa>,
    ultima: i64,
    fallidas: u64,
}

pub struct Antiguo {
    c: Box<dyn Circuito>,
    avisos: Avisos,
    diario: Diario,
    mac: Mac,
    vifs: Vec<Vif>,
    pares: Vec<Par>,
    contextos: Vec<(u8, Canal)>,
    canal: Option<Canal>,
    region: Option<Region>,
    permanencia: Option<(u8, i64)>,
    eventos: Vec<Evento>,
    cuentas: Contadores,
    /// Lo que pidió `filtrar`.
    ajenas: bool,
    fcs_mal: bool,
    control: bool,
    encendida: bool,
    suspendida: bool,
    al_despertar: bool,
    perdido: Option<String>,
    proxima_vigilancia: i64,
    siesta: Siesta,
    /// Lo que dijo la última baliza del punto, por aplicar.
    toca: Toca,
    reloj: Reloj,
}

impl Antiguo {
    pub fn nuevo(c: Box<dyn Circuito>, avisos: Avisos, mut diario: Diario) -> Result<Antiguo, Fallo> {
        let mac = c.mac();
        diario.anotar(c.nombre());
        let siesta = Siesta::nueva(&avisos)?;
        Ok(Antiguo {
            siesta,
            toca: Toca::Nada,
            reloj: Reloj::nuevo(),
            c,
            avisos,
            diario,
            mac,
            vifs: Vec::new(),
            pares: Vec::new(),
            contextos: Vec::new(),
            canal: None,
            region: None,
            permanencia: None,
            eventos: Vec::new(),
            cuentas: Contadores::default(),
            ajenas: false,
            fcs_mal: false,
            control: false,
            encendida: false,
            suspendida: false,
            al_despertar: false,
            perdido: None,
            proxima_vigilancia: 0,
        })
    }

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

    fn prendido(&mut self) -> Result<(), Fallo> {
        self.listo()?;
        self.despabilar();
        if !self.encendida {
            return Err(Fallo::nuevo(Causa::Suspendido, "la radio está apagada"));
        }
        Ok(())
    }

    /// El primer fallo del bus, como resultado de una operación que solo escribe.
    fn comprobar(&self) -> Result<(), Fallo> {
        if self.c.ausente() {
            let f = self.c.fallo().unwrap_or_else(|| String::from("el adaptador ya no está"));
            return Err(Fallo::nuevo(Causa::Ausente, f));
        }
        Ok(())
    }

    fn avisarse(&self) {
        // Si no se puede, lo pendiente sale en la próxima revisión.
        let _ = self.avisos.avisar(AVISO_SEGUIR, [0; 4]);
    }

    fn contexto_de(&self, n: usize) -> Option<Canal> {
        let c = self.vifs.get(n)?.contexto?;
        self.contextos.iter().find(|(i, _)| *i == c).map(|(_, c)| *c)
    }

    fn cinco(&self) -> bool {
        self.canal.is_some_and(|c| c.banda != Banda::G2)
    }

    fn sintonizar(&mut self, canal: &Canal) -> Result<(), Fallo> {
        if canal.ancho.mhz() > 20 || canal.banda == Banda::G6 {
            return Err(Fallo::no_soportado("canales de más de 20 MHz o de 6 GHz"));
        }
        let numero = controlador::familias::wifi::numero_de(canal.primario)
            .ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("{} MHz no es un canal", canal.primario)))?;
        let dbm = match &self.region {
            Some(r) => match r.canales.iter().find(|c| c.mhz == canal.primario) {
                Some(c) if c.limites & limite::APAGADO == 0 => c.potencia_max,
                _ => return Err(Fallo::no_soportado(&format!("{} MHz en este país", canal.primario))),
            },
            None => 20,
        };
        self.c.sintonizar(canal.banda, numero, dbm)?;
        self.canal = Some(*canal);
        self.comprobar()
    }

    fn pasar_al_canal(&mut self, n: usize) -> Result<(), Fallo> {
        let Some(canal) = self.contexto_de(n) else { return Ok(()) };
        if self.encendida && self.permanencia.is_none() && self.canal != Some(canal) {
            self.sintonizar(&canal)?;
            // La banda cambia qué tasa es el primer bit de las obligatorias.
            self.aplicar_erp(n);
        }
        Ok(())
    }

    fn volver_al_canal(&mut self) {
        let canal = (0..self.vifs.len()).find_map(|n| self.contexto_de(n));
        if let Some(c) = canal
            && let Err(f) = self.sintonizar(&c)
        {
            self.diario.avisar(format!("volver al canal: {}", f));
        }
    }

    fn aplicar_erp(&mut self, n: usize) {
        let Some(v) = self.vifs.get(n) else { return };
        if v.modo == Modo::Monitor {
            return;
        }
        let e = &v.enlace;
        let basicas = if self.cinco() { e.tasas_basicas >> 4 } else { e.tasas_basicas };
        let erp = Erp {
            ranura_corta: e.ranura_corta || self.cinco(),
            preambulo_corto: e.preambulo_corto,
            basicas: u32::from(basicas),
            intervalo: if e.intervalo == 0 { 100 } else { e.intervalo },
        };
        self.c.erp(&erp);
    }

    fn aplicar_filtro(&mut self) {
        let monitor = self.vifs.iter().any(|v| v.modo == Modo::Monitor);
        let f = Filtrado {
            monitor: monitor || self.ajenas,
            punto: self.vifs.iter().any(|v| v.modo == Modo::PuntoAcceso),
            fcs_mal: self.fcs_mal,
            control: self.control,
        };
        self.c.filtrar(&f);
    }

    /// La tasa obligatoria más baja de la interfaz, como posición en `TASAS_LEGADAS`.
    fn tasa_baja(&self, n: usize) -> usize {
        let basicas = self.vifs.get(n).map_or(0, |v| v.enlace.tasas_basicas);
        tasas::mas_baja(basicas, self.cinco()).min(TASAS_LEGADAS.len() - 1)
    }

    fn mandar_baliza(&mut self, n: usize) -> Result<(), Fallo> {
        let Some(v) = self.vifs.get(n) else { return Ok(()) };
        let Some(b) = &v.baliza else { return self.c.baliza(None) };
        let t = baliza_con_tim(b, &v.tim);
        let s = Salida {
            trama: &t,
            tasa: self.tasa_baja(n),
            preambulo_corto: false,
            acuse: false,
            hora: true,
            acceso: Acceso::Voz,
            edca: v.enlace.edca[Acceso::Voz as usize],
            marca: 0,
            estacion: None,
        };
        self.c.baliza(Some(&s))?;
        self.comprobar()
    }

    fn quitar_vif(&mut self, n: usize) {
        if n >= self.vifs.len() {
            return;
        }
        let v = self.vifs.remove(n);
        self.pares.retain(|p| p.interfaz != v.id);
        if self.permanencia.is_some_and(|(i, _)| i == v.id) {
            self.permanencia = None;
        }
        if self.encendida {
            if v.modo != Modo::Monitor {
                if let Err(f) = self.c.baliza(None) {
                    self.diario.avisar(format!("quitar la baliza: {}", f));
                }
                self.c.sincronizar(Sincronia::Ninguna);
                self.c.bssid(&[0; 6]);
            }
            self.aplicar_filtro();
        }
    }

    fn encender_radio(&mut self) -> Result<(), Fallo> {
        self.c.encender()?;
        self.encendida = true;
        self.canal = None;
        self.proxima_vigilancia = ahora().saturating_add(VIGILAR);
        self.aplicar_filtro();
        self.comprobar()
    }

    /// Levanta el chip si dormía entre balizas.
    fn despabilar(&mut self) {
        if self.siesta.despertar()
            && self.encendida
            && let Err(f) = self.c.despertar()
        {
            self.diario.avisar(format!("{}", f));
        }
    }

    /// Duerme o despierta el chip según la última baliza del punto.
    fn hacer_siesta(&mut self) {
        match core::mem::replace(&mut self.toca, Toca::Nada) {
            Toca::Nada => {}
            Toca::Despertar => self.despabilar(),
            Toca::Dormir(n) => {
                if self.permanencia.is_some() || self.vifs.iter().any(|v| v.modo == Modo::Monitor) {
                    return;
                }
                let intervalo = self.vifs.iter().find(|v| v.modo == Modo::Estacion).map_or(100, |v| v.enlace.intervalo);
                match self.c.dormir(n, intervalo) {
                    Ok(()) => self.siesta.duerme(n, intervalo, self.c.despierta_solo()),
                    Err(f) => self.diario.avisar(format!("el chip no se durmió: {}", f)),
                }
            }
        }
    }

    fn apagar_radio(&mut self) {
        self.despabilar();
        self.siesta.olvidar();
        if self.encendida {
            self.c.apagar();
        }
        self.encendida = false;
        self.canal = None;
    }

    fn olvidar(&mut self) {
        self.siesta.olvidar();
        self.toca = Toca::Nada;
        self.vifs.clear();
        self.pares.clear();
        self.contextos.clear();
        self.canal = None;
        self.permanencia = None;
        self.eventos.clear();
        (self.ajenas, self.fcs_mal, self.control) = (false, false, false);
    }

    /// Pide el aviso para el fin del canal retenido, si hay uno.
    fn programar_reloj(&mut self) {
        if let Some((_, t)) = self.permanencia
            && !self.reloj.armar(&self.avisos, t)
        {
            self.diario.avisar("el temporizador no se pudo armar: los plazos van al paso de la vigilancia");
        }
    }

    fn recoger(&mut self, numero: u32) -> Novedades {
        let mut n = Novedades::default();
        if self.suspendida || self.perdido.is_some() {
            return n;
        }
        if self.siesta.vencida(numero == AVISO_SIESTA) {
            self.despabilar();
        }
        if self.encendida {
            self.cuentas.interrupciones = self.cuentas.interrupciones.saturating_add(1);
            let l = self.c.recoger(numero);
            self.cuentas.rx_errores = self.cuentas.rx_errores.saturating_add(u64::from(l.errores));
            for mut t in l.tramas {
                self.cuentas.rx_tramas = self.cuentas.rx_tramas.saturating_add(1);
                self.cuentas.rx_bytes = self.cuentas.rx_bytes.saturating_add(t.datos.len() as u64);
                self.anotar_llegada(&mut t);
                n.tramas.push(t);
            }
            for e in &l.enviadas {
                if let Some(p) = self.pares.iter_mut().find(|p| Some(p.id) == e.estacion) {
                    p.tasa_tx = e.tasa;
                    if !e.acusada {
                        p.fallidas = p.fallidas.saturating_add(1);
                    }
                }
            }
            n.enviadas = l.enviadas;
            n.hay_lugar = l.hay_lugar;
            self.hacer_siesta();
        }
        self.vigilar();
        self.programar_reloj();
        n.eventos = core::mem::take(&mut self.eventos);
        n
    }

    /// A qué interfaz y de qué estación es una recibida.
    fn anotar_llegada(&mut self, t: &mut Trama) {
        if let Some(c) = self.canal {
            t.mhz = c.primario;
        }
        if let Some(v) = self.vifs.iter().find(|v| v.modo == Modo::Monitor) {
            t.interfaz = Some(v.id);
            return;
        }
        if t.datos.first() == Some(&0x80)
            && let Some(v) = self.vifs.iter().find(|v| v.modo == Modo::Estacion && v.enlace.asociado)
            && t.datos.get(16..22) == Some(&v.enlace.bssid[..])
        {
            self.toca = self.siesta.baliza(&t.datos, v.enlace.aid);
        }
        let Some(c) = trama::Cabecera::de(&t.datos) else { return };
        let (a, de) = (c.direccion1(), c.direccion2());
        match self.pares.iter_mut().find(|p| p.mac == de) {
            Some(p) => {
                t.estacion = Some(p.id);
                t.interfaz = Some(p.interfaz);
                p.ultima = ahora();
                p.senal = if p.senal == 0 { t.senal } else { ((i16::from(p.senal) * 7 + i16::from(t.senal)) / 8) as i8 };
                p.tasa_rx = t.tasa;
            }
            None => t.interfaz = self.vifs.iter().find(|v| v.mac == a).map(|v| v.id),
        }
    }

    fn vigilar(&mut self) {
        if !self.encendida {
            return;
        }
        let t = ahora();
        if let Some((interfaz, hasta)) = self.permanencia
            && t >= hasta
        {
            self.permanencia = None;
            self.volver_al_canal();
            self.eventos.push(Evento::FinProteccion { interfaz });
        }
        // Dormido no se le pregunta nada.
        if t >= self.proxima_vigilancia && !self.siesta.dormido() {
            self.proxima_vigilancia = t.saturating_add(VIGILAR);
            if let Err(f) = self.comprobar() {
                self.diario.avisar(format!("{}", f));
                self.perdido = Some(format!("{}", f));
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
        // Las claves las pone el servicio en la trama: aquí no hay dónde guardarlas.
        if envio.clave.is_some() {
            return Err(ErrorTx::NoSoportado);
        }
        let n = self.vifs.iter().position(|v| v.id == envio.interfaz).ok_or(ErrorTx::Desconocida)?;
        let c = trama::Cabecera::de(envio.datos).ok_or(ErrorTx::Medida)?;
        let grupo = trama::es_grupo(&c.direccion1());
        let (tasa, preambulo_corto) = match envio.tasas.first().map(|i| i.tasa) {
            Some(Tasa::Legado { x100k, preambulo_corto }) => {
                let cual = TASAS_LEGADAS.iter().position(|&t| t == x100k).ok_or(ErrorTx::NoSoportado)?;
                (cual, preambulo_corto)
            }
            Some(_) => return Err(ErrorTx::NoSoportado),
            None => (self.tasa_baja(n), false),
        };
        // En 5 GHz no hay CCK.
        let tasa = if self.cinco() && tasa < 4 { 4 } else { tasa };
        let edca = self.vifs.get(n).map(|v| v.enlace.edca[envio.acceso as usize]).ok_or(ErrorTx::Desconocida)?;
        let s = Salida {
            trama: envio.datos,
            tasa,
            preambulo_corto,
            acuse: !envio.sin_acuse && !grupo,
            // Las respuestas a sondas llevan la hora del punto.
            hora: c.es_gestion() && c.subtipo() == trama::gestion::RESPUESTA_SONDA,
            acceso: envio.acceso,
            edca,
            marca: envio.marca,
            estacion: envio.estacion,
        };
        self.siesta.envia(envio.datos);
        if self.siesta.despertar()
            && let Err(f) = self.c.despertar()
        {
            self.diario.avisar(format!("{}", f));
        }
        self.c.transmitir(&s)?;
        self.cuentas.tx_tramas = self.cuentas.tx_tramas.saturating_add(1);
        self.cuentas.tx_bytes = self.cuentas.tx_bytes.saturating_add(envio.datos.len() as u64);
        Ok(())
    }
}

impl Comun for Antiguo {
    fn describir(&self) -> String {
        format!("Ralink {}", self.c.nombre())
    }

    fn diario(&self) -> Vec<String> {
        let mut v = self.diario.lineas().to_vec();
        if let Some(p) = &self.perdido {
            v.push(format!("apagado: {}", p));
        }
        if let Some(f) = self.c.fallo() {
            v.push(format!("último fallo del bus: {}", f));
        }
        v
    }

    fn ausente(&self) -> bool {
        self.c.ausente()
    }

    fn suspender(&mut self) -> Vec<String> {
        self.al_despertar = self.encendida;
        self.apagar_radio();
        self.suspendida = true;
        Vec::new()
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.c.despertar_bus()?;
        self.olvidar();
        self.suspendida = false;
        self.perdido = None;
        if self.al_despertar {
            self.encender_radio()?;
        }
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: vec![String::from("chip arrancado de nuevo")] })
    }
}

impl ControladorWifi for Antiguo {
    fn chip(&self) -> String {
        self.c.nombre()
    }

    fn mac(&self) -> Mac {
        self.mac
    }

    fn capacidades(&self) -> Capacidades {
        Capacidades {
            reparto: Reparto::Equipo,
            descarga: 0,
            sabe: sabe::PUNTO_ACCESO | sabe::MONITOR | sabe::FUERA_DE_CANAL,
            bandas: self.c.bandas(),
            cifrados: Vec::new(),
            combinaciones: vec![Combinacion { estaciones: 1, puntos: 1, total: 1, canales: 1 }],
            antenas_tx: 1,
            antenas_rx: 1,
            intentos_tasa: 1,
            mtu_maximo: 2304,
            max_estaciones: ESTACIONES,
            ..Capacidades::default()
        }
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
            Modo::Monitor => {}
            Modo::Estacion => self.c.direccion(&i.mac),
            Modo::PuntoAcceso => {
                enlace.bssid = i.mac;
                self.c.direccion(&i.mac);
                self.c.bssid(&i.mac);
                self.c.sincronizar(Sincronia::Punto);
            }
        }
        self.vifs.push(Vif { id: i.id, modo: i.modo, mac: i.mac, enlace, contexto: None, baliza: None, tim: [0; 251] });
        self.aplicar_filtro();
        self.comprobar()
    }

    fn quitar_interfaz(&mut self, id: u8) -> Result<(), Fallo> {
        self.listo()?;
        let n = self.vif(id)?;
        self.quitar_vif(n);
        Ok(())
    }

    fn poner_contexto(&mut self, id: u8, canal: &Canal) -> Result<(), Fallo> {
        if canal.ancho.mhz() > 20 || canal.banda == Banda::G6 {
            return Err(Fallo::no_soportado("canales de más de 20 MHz o de 6 GHz"));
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
        if let Some(v) = self.vifs.get_mut(n) {
            v.contexto = contexto;
        }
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
        if self.encendida
            && let Some(c) = self.canal
        {
            self.sintonizar(&c)?;
        }
        Ok(())
    }

    fn configurar_enlace(&mut self, interfaz: u8, enlace: &Enlace, cambios: u32) -> Result<(), Fallo> {
        self.prendido()?;
        let n = self.vif(interfaz)?;
        let Some(v) = self.vifs.get_mut(n) else { return Err(sin_interfaz(interfaz)) };
        v.enlace = enlace.clone();
        let modo = v.modo;
        if cambios & cambio::BSSID != 0 {
            self.c.bssid(&enlace.bssid);
        }
        if cambios & (cambio::ERP | cambio::TASAS | cambio::ASOCIADO | cambio::BALIZA) != 0 {
            self.aplicar_erp(n);
        }
        if cambios & (cambio::EDCA | cambio::ASOCIADO) != 0 {
            self.c.edca(&enlace.edca);
        }
        if modo == Modo::Estacion && !enlace.asociado && cambios & cambio::ASOCIADO != 0 {
            self.siesta.olvidar();
        }
        if modo == Modo::Estacion && cambios & cambio::ASOCIADO != 0 {
            self.c.sincronizar(if enlace.asociado { Sincronia::Estacion } else { Sincronia::Ninguna });
        }
        self.comprobar()
    }

    /// El servicio avisa al punto; aquí se duerme el chip entre balizas.
    fn ahorro(&mut self, interfaz: u8, a: &Ahorro) -> Result<(), Fallo> {
        self.prendido()?;
        let n = self.vif(interfaz)?;
        if self.vifs.get(n).is_none_or(|v| v.modo != Modo::Estacion) {
            return Err(Fallo::no_soportado("el ahorro de energía fuera del modo estación"));
        }
        self.siesta.configurar(a);
        Ok(())
    }

    fn estacion(&mut self, e: &Estacion, _estado: EstadoEstacion) -> Result<(), Fallo> {
        self.prendido()?;
        self.vif(e.interfaz)?;
        let mac = e.enlaces.first().map_or(e.mac, |x| x.mac);
        if let Some(p) = self.pares.iter_mut().find(|p| p.id == e.id) {
            (p.interfaz, p.mac) = (e.interfaz, mac);
            return Ok(());
        }
        if self.pares.len() >= usize::from(ESTACIONES) {
            return Err(Fallo::nuevo(Causa::Lleno, "la tabla de estaciones está llena"));
        }
        self.pares.push(Par { id: e.id, interfaz: e.interfaz, mac, senal: 0, tasa_tx: None, tasa_rx: None, ultima: ahora(), fallidas: 0 });
        Ok(())
    }

    fn quitar_estacion(&mut self, id: u16) -> Result<(), Fallo> {
        self.listo()?;
        self.despabilar();
        self.pares.retain(|p| p.id != id);
        Ok(())
    }

    fn medidas(&mut self, estacion: u16) -> Option<MedidasEstacion> {
        let p = self.pares.iter().find(|p| p.id == estacion)?;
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
        self.prendido()?;
        let n = self.vif(interfaz)?;
        let Some(v) = self.vifs.get_mut(n).filter(|v| v.modo == Modo::PuntoAcceso) else {
            return Err(Fallo::no_soportado("balizas fuera del modo punto de acceso"));
        };
        v.baliza = baliza.cloned();
        self.mandar_baliza(n)
    }

    fn fijar_tim(&mut self, interfaz: u8, aid: u16, hay: bool) -> Result<(), Fallo> {
        self.prendido()?;
        let n = self.vif(interfaz)?;
        let Some(byte) = self.vifs.get_mut(n).and_then(|v| v.tim.get_mut(usize::from(aid / 8))) else {
            return Err(Fallo::nuevo(Causa::Argumento, "un AID fuera del mapa TIM"));
        };
        let antes = *byte;
        let bit = 1u8 << (aid % 8);
        *byte = if hay { antes | bit } else { antes & !bit };
        if *byte != antes { self.mandar_baliza(n) } else { Ok(()) }
    }

    fn filtrar(&mut self, f: &Filtro) -> Result<(), Fallo> {
        self.prendido()?;
        (self.ajenas, self.fcs_mal, self.control) = (f.ajenas, f.fcs_mal, f.control);
        self.aplicar_filtro();
        self.comprobar()
    }

    fn contadores(&self) -> Contadores {
        self.cuentas.clone()
    }
}
