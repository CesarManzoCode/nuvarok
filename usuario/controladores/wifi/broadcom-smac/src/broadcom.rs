//! El controlador que ve el servicio `wifi`: el estado de lo puesto en el chip y
//! el trait de la familia. El núcleo 802.11 se pone en marcha en `arranque`, las
//! tramas van y vienen en `trafico` y las balizas del punto de acceso en `punto`.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca::tiempo::monotonico;
use controlador::familias::Comun;
use controlador::familias::wifi::*;
use controlador::pci::{Capacidades as CapacidadesPci, Vectores};
use controlador::modulo::Diario;
use controlador::{Avisos, Fallo};

use crate::arranque::Marcha;
use crate::d11::{D11, shm};
use crate::firmware::Imagenes;
use crate::agregacion::{Sesion, VENTANA};
use crate::fisica::Placa;
use crate::trama::{self, Radio};
use crate::placa;
use crate::punto::{CambioDeCanal, Punto};
use crate::sprom::Sprom;

/// Claves de pareja que caben en el chip y, con ellas, estaciones.
const ESTACIONES_MAXIMAS: usize = 50;
/// Reinicios seguidos tras los que se deja de insistir.
const REARRANQUES_MAXIMOS: u32 = 5;
/// Cada cuántos segundos se olvidan los reinicios que hubo.
const SEGUNDOS_DE_CALMA: u32 = 600;
/// Una trama sin estado de envío tras esto: el microcódigo se colgó.
const ENVIO_COLGADO_NS: i64 = 4_000_000_000;
/// Errores de la capa física en 15 s que piden reiniciar.
const ERRORES_DE_FISICA: u32 = 1000;
const CANALES_2G: u8 = 14;

/// Una estación puesta y lo que se sabe de ella.
pub struct Conocida {
    pub estacion: Estacion,
    pub senal: i8,
    pub tasa_tx: Option<Tasa>,
    pub tasa_rx: Option<Tasa>,
    pub reintentos: u64,
    pub fallidas: u64,
    pub visto_ns: i64,
}

pub struct Broadcom {
    pub d: D11,
    pub comun: placa::Comun,
    pub placa_fisica: Placa,
    pub sprom: Sprom,
    pub imagenes: Imagenes,
    pub vectores: Vectores,
    pub avisos: Avisos,
    pub diario: Diario,
    pub nombre_del_chip: String,
    /// El núcleo 802.11 andando.
    pub marcha: Option<Marcha>,

    // Lo que el servicio puso.
    pub interfaces: Vec<Interfaz>,
    contextos: Vec<(u8, Canal)>,
    pub enlaces: Vec<(u8, Enlace)>,
    pub estaciones: Vec<Conocida>,
    region: Region,
    potencia: Option<i8>,
    pub antena: Option<u8>,
    pub filtro: Filtro,
    pub recorriendo: bool,
    pub rts: Option<u16>,
    pub punto: Punto,
    pub cambio: Option<CambioDeCanal>,
    /// Las sesiones de A-MPDU de envío.
    pub sesiones: Vec<Sesion>,
    /// Lo de la capa física que cambia la cabecera de envío y lo que se ofrece.
    pub radio: Radio,

    /// Los motores DMA fallaron: se sigue por los puertos.
    pub usar_pio: bool,
    suspendido: bool,
    /// No volvió de un fallo: queda apagado.
    caido: bool,
    interruptor_apagado: bool,
    pub cuentas: Contadores,
    segundos: u32,
    pub errores_fisica: u32,
    rearranques: u32,
    /// Lo que se juntó fuera de `atender`.
    pub por_entregar: Novedades,
}

impl Broadcom {
    #[allow(clippy::too_many_arguments)]
    pub fn nuevo(
        d: D11,
        comun: placa::Comun,
        placa_fisica: Placa,
        sprom: Sprom,
        imagenes: Imagenes,
        vectores: Vectores,
        avisos: Avisos,
        diario: Diario,
        radio: Radio,
    ) -> Broadcom {
        let nombre_del_chip = format!("Broadcom {}", d.chip.nombre());
        Broadcom {
            d,
            comun,
            placa_fisica,
            sprom,
            imagenes,
            vectores,
            avisos,
            diario,
            nombre_del_chip,
            marcha: None,
            interfaces: Vec::new(),
            contextos: Vec::new(),
            enlaces: Vec::new(),
            estaciones: Vec::new(),
            region: Region::default(),
            potencia: None,
            antena: None,
            filtro: Filtro::default(),
            recorriendo: false,
            rts: None,
            punto: Punto::nuevo(),
            cambio: None,
            sesiones: Vec::new(),
            radio,
            usar_pio: false,
            suspendido: false,
            caido: false,
            interruptor_apagado: false,
            cuentas: Contadores::default(),
            segundos: 0,
            errores_fisica: 0,
            rearranques: 0,
            por_entregar: Novedades::default(),
        }
    }

    /// El canal en el que debe estar la radio: el del contexto puesto.
    pub fn canal_deseado(&self) -> u8 {
        self.contextos.last().map_or(1, |(_, c)| c.numero().clamp(1, CANALES_2G))
    }

    fn sintonizar(&mut self, canal: u8) -> Result<(), Fallo> {
        let Some(m) = self.marcha.as_mut() else { return Ok(()) };
        if m.fisica.canal() != canal {
            m.fisica.sintonizar(&self.d, canal)?;
        }
        Ok(())
    }

    /// El canal cambió porque la red se movió.
    pub fn mudar_contextos(&mut self, canal: &Canal) {
        for c in &mut self.contextos {
            c.1 = *canal;
        }
    }

    /// La potencia a pedirle al chip: la menor entre la pedida, la del canal y
    /// la del enlace.
    fn potencia_deseada(&self) -> Option<i8> {
        let canal = self.marcha.as_ref().map(|m| m.fisica.canal())?;
        let mhz = mhz_de(Banda::G2, canal)?;
        let de_region = self.region.canales.iter().find(|c| c.mhz == mhz).map(|c| c.potencia_max);
        let de_enlace = self.enlaces.iter().map(|(_, e)| e.potencia).filter(|p| *p > 0).min();
        [self.potencia, de_region, de_enlace].into_iter().flatten().min()
    }

    fn ajustar_potencia(&mut self) {
        let deseada = self.potencia_deseada();
        let Some(m) = self.marcha.as_mut() else { return };
        if let Err(f) = m.fisica.ajustar_potencia(&self.d, deseada) {
            self.diario.anotar(format!("no se pudo ajustar la potencia: {f}"));
        }
    }

    /// Se olvida todo lo puesto: el chip se apagó o reinició.
    pub fn olvidar(&mut self) {
        self.interfaces.clear();
        self.contextos.clear();
        self.enlaces.clear();
        self.estaciones.clear();
        self.punto = Punto::nuevo();
        self.cambio = None;
        self.sesiones.clear();
        self.filtro = Filtro::default();
        self.recorriendo = false;
    }

    /// Apaga y vuelve a poner en marcha el núcleo tras un fallo.
    pub fn rearrancar(&mut self, n: &mut Novedades, motivo: String) {
        self.rearranques = self.rearranques.saturating_add(1);
        let estado = self.d.estado();
        self.diario.avisar(format!("se reinicia el chip: {motivo}; MACCTL, causas y máscara {estado:x?}"));
        self.parar();
        self.olvidar();
        if self.d.ausente() {
            return;
        }
        if self.rearranques > REARRANQUES_MAXIMOS {
            self.caido = true;
            self.diario.avisar(format!("{} reinicios seguidos: la radio queda apagada", self.rearranques - 1));
            return;
        }
        match self.arrancar() {
            Ok(()) => n.eventos.push(Evento::Rearrancado { motivo }),
            Err(f) => {
                self.caido = true;
                self.diario.avisar(format!("el chip no volvió tras el fallo: {f}"));
            }
        }
    }

    fn cada_segundo(&mut self, n: &mut Novedades) {
        self.segundos = self.segundos.wrapping_add(1);
        if self.segundos.is_multiple_of(SEGUNDOS_DE_CALMA) {
            self.rearranques = 0;
        }
        if self.segundos.is_multiple_of(15) {
            self.errores_fisica = 0;
        }
        if self.d.radio_apagada_por_interruptor() {
            self.interruptor_apagado = true;
            n.eventos.push(Evento::Interruptor(Interruptor { apagada: true }));
            return;
        }
        let ahora = monotonico();
        let colgada = self.marcha.as_ref().is_some_and(|m| m.pendientes.iter().any(|p| ahora.saturating_sub(p.desde_ns) > ENVIO_COLGADO_NS));
        if colgada {
            self.leer_estados(n);
            let sigue = self.marcha.as_ref().is_some_and(|m| m.pendientes.iter().any(|p| ahora.saturating_sub(p.desde_ns) > ENVIO_COLGADO_NS));
            if sigue {
                self.rearrancar(n, String::from("una trama no terminó de salir en 4 s"));
                return;
            }
        }
        if self.cambio.as_ref().is_some_and(|c| ahora >= c.plazo_ns) {
            self.cumplir_cambio(n);
        }
        if let Some(m) = self.marcha.as_mut()
            && let Err(f) = m.fisica.segundo(&self.d)
        {
            self.rearrancar(n, format!("falló la calibración: {f}"));
            return;
        }
        if self.segundos.is_multiple_of(2) {
            self.ajustar_potencia();
        }
    }

    fn describir_estado(&self) -> String {
        if let Some(m) = &self.marcha {
            format!(
                "encendida en el canal {}, microcódigo {}.{}, {}, {}",
                m.fisica.canal(),
                m.version[0],
                m.version[1],
                m.fisica.describir(),
                m.transporte.nombre()
            )
        } else if self.caido {
            String::from("caída tras un fallo")
        } else if self.suspendido {
            String::from("suspendida")
        } else {
            String::from("apagada")
        }
    }
}

impl Comun for Broadcom {
    fn describir(&self) -> String {
        format!("{} (núcleo 802.11 rev {}), {}", self.nombre_del_chip, self.d.rev(), self.describir_estado())
    }

    fn diario(&self) -> Vec<String> {
        let mut lineas = self.diario.lineas().to_vec();
        if self.marcha.is_some() {
            lineas.push(format!("MACCTL, causas y máscara: {:x?}", self.d.estado()));
        }
        lineas
    }

    fn ausente(&self) -> bool {
        self.d.perdido.get()
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        if self.marcha.is_some() {
            self.abandonar_retenidas();
            self.parar();
            self.olvidar();
            notas.push(String::from("núcleo 802.11 y cristal apagados"));
        }
        self.suspendido = true;
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        CapacidadesPci::de(&self.d.t.aparato).despertar()?;
        self.d.t.olvidar_ventana()?;
        if self.d.ausente() {
            return Err(Fallo::ausente("la tarjeta Broadcom tras dormir"));
        }
        self.d.t.cristal(true)?;
        placa::iniciar_pmu(&self.d.t, &self.d.chip)?;
        self.comun = placa::Comun::nuevo(&self.d.t, &self.d.chip)?;
        self.d.t.cristal(false)?;
        self.suspendido = false;
        self.caido = false;
        self.rearranques = 0;
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: Vec::new() })
    }
}

impl ControladorWifi for Broadcom {
    fn chip(&self) -> String {
        self.nombre_del_chip.clone()
    }

    fn mac(&self) -> Mac {
        self.sprom.mac
    }

    fn capacidades(&self) -> Capacidades {
        let potencia_max = i8::try_from(self.sprom.potencia_maxima / 4).unwrap_or(20).clamp(1, 30);
        let canales = (1..=CANALES_2G)
            .filter_map(|n| mhz_de(Banda::G2, n))
            .map(|mhz| CanalChip { mhz, potencia_max, limites: 0 })
            .collect();
        let ht = self.con_ht().then(|| capacidad_ht(self.radio.cadenas));
        let banda = CapacidadesBanda { banda: Banda::G2, canales, tasas: 0x0FFF, ht, ..CapacidadesBanda::default() };
        Capacidades {
            reparto: Reparto::Equipo,
            descarga: descarga::BALIZA,
            sabe: sabe::PUNTO_ACCESO | sabe::MONITOR | sabe::INYECTAR | sabe::CAMBIO_CANAL | sabe::GESTION_PROTEGIDA,
            bandas: vec![banda],
            cifrados: vec![Cifrado::Ccmp128, Cifrado::Wep40, Cifrado::Wep104],
            combinaciones: vec![
                Combinacion { estaciones: 1, puntos: 0, total: 1, canales: 1 },
                Combinacion { estaciones: 0, puntos: 1, total: 1, canales: 1 },
            ],
            antenas_tx: self.radio.cadenas.count_ones() as u8,
            antenas_rx: self.radio.cadenas.count_ones() as u8,
            ventana_rx: if self.con_ht() { VENTANA } else { 0 },
            ventana_tx: if self.con_ht() { VENTANA } else { 0 },
            hueco: 0,
            intentos_tasa: 2,
            mtu_maximo: 1500,
            max_estaciones: ESTACIONES_MAXIMAS as u16,
            ..Capacidades::default()
        }
    }

    fn encender(&mut self) -> Result<(), Fallo> {
        if self.marcha.is_some() {
            return Ok(());
        }
        if self.suspendido {
            return Err(Fallo::protocolo("encender la radio con el equipo suspendido"));
        }
        self.caido = false;
        self.rearranques = 0;
        self.arrancar()?;
        self.interruptor_apagado = self.d.radio_apagada_por_interruptor();
        if self.interruptor_apagado {
            self.parar();
            return Err(Fallo::protocolo("la radio está apagada con su interruptor o su tecla"));
        }
        Ok(())
    }

    fn apagar(&mut self) -> Result<(), Fallo> {
        if self.marcha.is_some() {
            self.parar();
        }
        self.olvidar();
        Ok(())
    }

    fn atender(&mut self, _numero: u32, _paquete: &biblioteca::interfaz::Paquete) -> Novedades {
        self.atender_chip()
    }

    fn revisar(&mut self) -> Novedades {
        let mut n = core::mem::take(&mut self.por_entregar);
        if self.marcha.is_some() && !self.d.ausente() {
            self.cada_segundo(&mut n);
        }
        n
    }

    fn transmitir(&mut self, envio: &Envio<'_>) -> Result<(), ErrorTx> {
        self.enviar_trama(envio)
    }

    fn poner_interfaz(&mut self, i: &Interfaz) -> Result<(), Fallo> {
        if i.modo != Modo::Monitor && self.interfaces.iter().any(|x| x.modo != Modo::Monitor && x.id != i.id) {
            return Err(Fallo::no_soportado("dos interfaces a la vez: el chip lleva una sola dirección"));
        }
        self.interfaces.retain(|x| x.id != i.id);
        self.interfaces.push(*i);
        self.aplicar_interfaz();
        Ok(())
    }

    fn quitar_interfaz(&mut self, id: u8) -> Result<(), Fallo> {
        self.interfaces.retain(|x| x.id != id);
        self.enlaces.retain(|x| x.0 != id);
        self.estaciones.retain(|x| x.estacion.interfaz != id);
        if let Some(m) = self.marcha.as_mut() {
            m.claves.quitar_de_interfaz(&self.d, id);
        }
        if self.punto.de_interfaz(id) {
            self.quitar_baliza();
        }
        if self.marcha.is_some() {
            self.ajustar_modo();
        }
        Ok(())
    }

    fn poner_contexto(&mut self, id: u8, canal: &Canal) -> Result<(), Fallo> {
        if canal.banda != Banda::G2 || !(1..=CANALES_2G).contains(&canal.numero()) {
            return Err(Fallo::no_soportado(&format!("el {}: el chip solo maneja 2,4 GHz", canal.texto())));
        }
        if !matches!(canal.ancho, Ancho::M20 | Ancho::M20SinHt) {
            return Err(Fallo::no_soportado("anchos de más de 20 MHz"));
        }
        if self.contextos.iter().any(|(otro, c)| *otro != id && c.primario != canal.primario) {
            return Err(Fallo::no_soportado("dos canales a la vez"));
        }
        self.contextos.retain(|x| x.0 != id);
        self.contextos.push((id, *canal));
        self.sintonizar(canal.numero())
    }

    fn quitar_contexto(&mut self, id: u8) -> Result<(), Fallo> {
        self.contextos.retain(|x| x.0 != id);
        Ok(())
    }

    fn ligar_contexto(&mut self, _interfaz: u8, _enlace: u8, contexto: Option<u8>) -> Result<(), Fallo> {
        let Some(id) = contexto else { return Ok(()) };
        let Some(canal) = self.contextos.iter().find(|x| x.0 == id).map(|x| x.1) else {
            return Err(Fallo::protocolo(format!("el contexto de canal {id} no está puesto")));
        };
        self.sintonizar(canal.numero())
    }

    fn fijar_region(&mut self, region: &Region) -> Result<(), Fallo> {
        self.region = region.clone();
        self.ajustar_potencia();
        Ok(())
    }

    fn fijar_potencia(&mut self, _interfaz: u8, dbm: i8) -> Result<(), Fallo> {
        self.potencia = Some(dbm);
        self.ajustar_potencia();
        Ok(())
    }

    fn fijar_antenas(&mut self, tx: u8, rx: u8) -> Result<(), Fallo> {
        // La de envío, solo en las capas anteriores a N: en las demás esos bits
        // dicen con qué cadenas se envía.
        if !self.radio.n {
            self.radio.antena = match tx & 3 {
                1 => 0x0000,
                2 => 0x0040,
                _ => trama::FISICA_ANTENA_AUTO,
            };
            if self.marcha.is_some() {
                for donde in [shm::FISICA_BALIZA, shm::FISICA_ACK, shm::FISICA_SONDA] {
                    let v = self.d.leer_compartida(donde);
                    self.d.escribir_compartida(donde, v & !trama::FISICA_ANTENA | self.radio.antena);
                }
            }
        }
        self.antena = match rx & 3 {
            1 => Some(0),
            2 => Some(1),
            _ => None,
        };
        if let Some(m) = self.marcha.as_mut() {
            m.fisica.antena_de_recepcion(&self.d, self.antena);
        }
        Ok(())
    }

    fn fijar_umbrales(&mut self, rts: Option<u16>, fragmentar: Option<u16>) -> Result<(), Fallo> {
        self.rts = rts;
        match fragmentar {
            Some(_) => Err(Fallo::no_soportado("fragmentar al enviar")),
            None => Ok(()),
        }
    }

    fn tsf(&mut self, _interfaz: u8) -> Option<u64> {
        self.marcha.as_ref().map(|_| self.d.tsf())
    }

    fn recorriendo(&mut self, _interfaz: u8, si: bool) {
        self.recorriendo = si;
        if self.marcha.is_some() {
            self.ajustar_modo();
        }
    }

    fn configurar_enlace(&mut self, interfaz: u8, enlace: &Enlace, cambios: u32) -> Result<(), Fallo> {
        self.enlaces.retain(|x| x.0 != interfaz || x.1.id != enlace.id);
        self.enlaces.push((interfaz, enlace.clone()));
        self.aplicar_enlace(enlace, cambios)?;
        self.ajustar_potencia();
        Ok(())
    }

    fn estacion(&mut self, e: &Estacion, _estado: EstadoEstacion) -> Result<(), Fallo> {
        if let Some(c) = self.estaciones.iter_mut().find(|c| c.estacion.id == e.id) {
            c.estacion = e.clone();
            return Ok(());
        }
        if self.estaciones.len() >= ESTACIONES_MAXIMAS {
            return Err(Fallo::no_soportado("más estaciones: en el chip caben 50"));
        }
        self.estaciones.push(Conocida {
            estacion: e.clone(),
            senal: 0,
            tasa_tx: None,
            tasa_rx: None,
            reintentos: 0,
            fallidas: 0,
            visto_ns: monotonico(),
        });
        Ok(())
    }

    fn quitar_estacion(&mut self, id: u16) -> Result<(), Fallo> {
        let Some(k) = self.estaciones.iter().position(|c| c.estacion.id == id) else { return Ok(()) };
        let c = self.estaciones.remove(k);
        self.sesiones.retain(|s| s.estacion != id);
        if let Some(m) = self.marcha.as_mut() {
            for indice in 0..4 {
                m.claves.quitar(&self.d, c.estacion.interfaz, Some(id), indice);
            }
        }
        Ok(())
    }

    fn poner_clave(&mut self, clave: &Clave) -> Result<UsoClave, Fallo> {
        let mac = clave.estacion.and_then(|id| self.estaciones.iter().find(|c| c.estacion.id == id)).map(|c| c.estacion.mac);
        let Some(m) = self.marcha.as_mut() else {
            return Err(Fallo::protocolo("poner una clave con la radio apagada"));
        };
        m.claves.poner(&self.d, clave, mac)
    }

    fn quitar_clave(&mut self, interfaz: u8, estacion: Option<u16>, _enlace: u8, indice: u8) -> Result<(), Fallo> {
        if let Some(m) = self.marcha.as_mut() {
            m.claves.quitar(&self.d, interfaz, estacion, indice);
        }
        Ok(())
    }

    fn medidas(&mut self, estacion: u16) -> Option<MedidasEstacion> {
        let c = self.estaciones.iter().find(|c| c.estacion.id == estacion)?;
        Some(MedidasEstacion {
            senal: c.senal,
            tasa_tx: c.tasa_tx,
            tasa_rx: c.tasa_rx,
            tx_reintentos: c.reintentos,
            tx_fallidas: c.fallidas,
            sin_actividad_ms: u32::try_from(monotonico().saturating_sub(c.visto_ns) / 1_000_000).unwrap_or(u32::MAX),
        })
    }

    fn agregacion(&mut self, estacion: u16, tid: u8, que: AccionBa) -> Result<u16, Fallo> {
        self.acuses_por_bloques(estacion, tid, que)
    }

    fn vaciar(&mut self, _interfaz: u8, tirar: bool) {
        if tirar {
            self.abandonar_retenidas();
        } else {
            self.soltar_retenidas();
        }
        // Lo que ya está en las colas del chip no se puede retirar de a una: se
        // espera a que salga o a que agote sus reintentos.
        self.esperar_envios();
    }

    fn fijar_baliza(&mut self, interfaz: u8, _enlace: u8, baliza: Option<&Baliza>) -> Result<(), Fallo> {
        match baliza {
            Some(b) => self.poner_baliza(interfaz, b),
            None => {
                self.quitar_baliza();
                Ok(())
            }
        }
    }

    fn fijar_tim(&mut self, _interfaz: u8, aid: u16, hay: bool) -> Result<(), Fallo> {
        self.punto.marcar(aid, hay)?;
        self.manejar_baliza();
        Ok(())
    }

    fn cambiar_canal(&mut self, interfaz: u8, enlace: u8, canal: &Canal, cuenta: u8, callar: bool) -> Result<(), Fallo> {
        if canal.banda != Banda::G2 || !(1..=CANALES_2G).contains(&canal.numero()) {
            return Err(Fallo::no_soportado(&format!("cambiar al {}", canal.texto())));
        }
        self.preparar_cambio(interfaz, enlace, canal, cuenta, callar);
        Ok(())
    }

    fn filtrar(&mut self, filtro: &Filtro) -> Result<(), Fallo> {
        self.filtro = *filtro;
        if self.marcha.is_some() {
            self.ajustar_modo();
        }
        Ok(())
    }

    fn contadores(&self) -> Contadores {
        let mut c = self.cuentas.clone();
        c.otros.push((String::from("reinicios del chip"), u64::from(self.rearranques)));
        c.otros.push((String::from("errores de la capa física (15 s)"), u64::from(self.errores_fisica)));
        c
    }

    fn interruptor(&mut self) -> Interruptor {
        if self.marcha.is_some() {
            self.interruptor_apagado = self.d.radio_apagada_por_interruptor();
        } else if !self.suspendido && !self.caido && !self.d.ausente() {
            match self.mirar_interruptor() {
                Ok(v) => self.interruptor_apagado = v,
                Err(f) => self.diario.anotar(format!("no se pudo mirar el interruptor de radio: {f}")),
            }
        }
        Interruptor { apagada: self.interruptor_apagado }
    }
}

impl Drop for Broadcom {
    fn drop(&mut self) {
        // Los motores DMA no pueden quedar escribiendo en memoria que se suelta.
        if self.marcha.is_some() {
            self.parar();
        }
    }
}

/// El elemento de capacidades de HT: 20 MHz, guarda corta solo al recibir, sin
/// ahorro por antenas, A-MPDU de hasta 64 KiB y los MCS de las cadenas que hay.
fn capacidad_ht(cadenas: u8) -> [u8; 26] {
    let mut e = [0u8; 26];
    e[0..2].copy_from_slice(&0x002Cu16.to_le_bytes());
    // Exponente 3 y separación mínima 6.
    e[2] = 3 | 6 << 2;
    for flujo in 0..cadenas.count_ones().min(2) as usize {
        e[3 + flujo] = 0xFF;
    }
    // El juego de envío es el mismo que el de recepción.
    e[15] = 0x01;
    e
}
