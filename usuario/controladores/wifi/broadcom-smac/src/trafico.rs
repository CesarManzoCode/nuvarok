//! Las tramas: cómo salen, cómo vuelven sus estados de envío, cómo llegan las
//! recibidas y la atención de las interrupciones.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::tiempo::monotonico;
use controlador::familias::wifi::*;
use controlador::{Fallo, espera};

use crate::arranque::RESPALDO_CORTO;
use crate::broadcom::Broadcom;
use crate::d11::*;
use crate::dma::{Anillos, COLA_GRUPO, COLAS};
use crate::pio::Pio;
use crate::trama::{self, Estado, Plan, Recibida};

/// Causas de un motor DMA tras las que no se puede seguir con él.
const DMA_FATALES: u32 = 0x0000_DC00;
const DMA_SIN_DESCRIPTORES: u32 = 0x0000_2000;
/// Recibidas que se miran por vuelta antes de ceder.
const POR_VUELTA: usize = 64;
/// La trama 802.11 más larga que se admite (con la cabecera).
const TRAMA_MAS_LARGA: usize = 2346;
/// El microcódigo desde el que la cabecera de recepción dice el número de canal
/// y no su frecuencia.
const MICRO_CON_NUMERO_DE_CANAL: u16 = 508;
const ERRORES_DE_FISICA_MAXIMOS: u32 = 1000;
/// La tasa más baja: con la que salen las de gestión.
const TASA_MINIMA: u16 = 10;

/// Por dónde van y vienen las tramas.
pub enum Transporte {
    Dma(Anillos),
    Pio(Pio),
}

impl Transporte {
    pub fn nombre(&self) -> &'static str {
        match self {
            Transporte::Dma(_) => "por DMA",
            Transporte::Pio(_) => "por puertos",
        }
    }

    fn cabe(&self, cola: usize, largo: usize) -> bool {
        match self {
            Transporte::Dma(a) => a.cabe(cola),
            Transporte::Pio(p) => p.cabe(cola, largo),
        }
    }

    fn enviar(&mut self, d: &D11, cola: usize, cabecera: &[u8], datos: &[u8], cookie: u16) -> bool {
        match self {
            Transporte::Dma(a) => a.enviar(d, cola, cabecera, datos, cookie),
            Transporte::Pio(p) => p.enviar(d, cola, cabecera, datos, cookie),
        }
    }

    fn terminada(&mut self, cola: usize, cookie: u16) {
        match self {
            Transporte::Dma(a) => a.terminada(cola, cookie),
            Transporte::Pio(p) => p.terminada(cola, cookie),
        };
    }

    pub fn suspender_envio(&self, d: &D11, si: bool) {
        match self {
            Transporte::Dma(a) => a.suspender_envio(d, si),
            Transporte::Pio(p) => p.suspender_envio(d, si),
        }
    }

    pub fn detener(&mut self, d: &D11) -> Result<(), Fallo> {
        match self {
            Transporte::Dma(a) => a.detener(d),
            Transporte::Pio(p) => p.detener(d),
        }
    }
}

/// Una trama puesta en una cola, a la espera de su estado.
pub struct Pendiente {
    cookie: u16,
    cola: usize,
    marca: u32,
    estacion: Option<u16>,
    tasa: u16,
    respaldo: u16,
    preambulo_corto: bool,
    pub desde_ns: i64,
}

fn legada(t: Tasa) -> Option<(u16, bool)> {
    match t {
        Tasa::Legado { x100k, preambulo_corto } if TASAS_LEGADAS.contains(&x100k) => Some((x100k, preambulo_corto)),
        _ => None,
    }
}

impl Broadcom {
    pub fn enviar_trama(&mut self, e: &Envio<'_>) -> Result<(), ErrorTx> {
        let hay_punto = self.interfaces.iter().any(|i| i.modo == Modo::PuntoAcceso);
        let umbral_rts = self.rts;
        let Some(m) = self.marcha.as_mut() else { return Err(ErrorTx::Ausente) };
        if self.d.ausente() {
            return Err(ErrorTx::Ausente);
        }
        if e.formato != Formato::Dot11 {
            return Err(ErrorTx::NoSoportado);
        }
        if e.fuera_de_canal.is_some_and(|mhz| mhz_de(Banda::G2, m.fisica.canal) != Some(mhz)) {
            return Err(ErrorTx::NoSoportado);
        }
        if e.datos.len() < 10 || e.datos.len() > TRAMA_MAS_LARGA {
            return Err(ErrorTx::Medida);
        }
        // Las de grupo con alguien dormido esperan en su cola a la baliza DTIM.
        let de_grupo = e.tras_dtim && hay_punto;
        let cola = if de_grupo { COLA_GRUPO } else { e.acceso as usize };
        let clave = match e.clave {
            Some((indice, de_pareja)) => Some(m.claves.para_envio(e.interfaz, e.estacion, indice, de_pareja).ok_or(ErrorTx::Desconocida)?),
            None => None,
        };
        let (tasa, preambulo_corto, rts, cts) = match e.tasas.first() {
            Some(i) => {
                let (tasa, corto) = legada(i.tasa).ok_or(ErrorTx::NoSoportado)?;
                (tasa, corto, i.rts, i.cts)
            }
            None => (TASA_MINIMA, false, false, false),
        };
        let respaldo = e.tasas.get(1).and_then(|i| legada(i.tasa)).map_or_else(|| trama::respaldo(tasa), |x| x.0);
        let unicast = e.datos.get(4).is_some_and(|b| b & 1 == 0);
        let rts = rts || (unicast && umbral_rts.is_some_and(|u| e.datos.len() > usize::from(u)));

        m.cookie = m.cookie.wrapping_add(1);
        // Los cuatro bits altos dicen la cola; así nunca sale una cookie 0.
        let cookie = (m.cookie & 0x0FFF) | ((cola as u16 + 1) << 12);
        let mut datos = e.datos.to_vec();
        if de_grupo {
            // «Hay más»: el microcódigo lo quita de la última.
            datos[1] |= 0x20;
        }
        let plan = Plan {
            tasa,
            respaldo,
            preambulo_corto,
            rts,
            cts,
            acuse: !e.sin_acuse,
            cookie,
            canal: m.fisica.canal,
            clave,
        };
        let cabecera = trama::cabecera(m.formato, &plan, &mut datos).ok_or(ErrorTx::Medida)?;
        if !m.transporte.cabe(cola, cabecera.len() + datos.len()) {
            m.llenas |= 1 << cola;
            return Err(ErrorTx::ColaLlena);
        }
        if !m.transporte.enviar(&self.d, cola, &cabecera, &datos, cookie) {
            return Err(ErrorTx::Medida);
        }
        if de_grupo {
            self.d.escribir_compartida(shm::COOKIE_GRUPO, cookie);
        }
        m.pendientes.push(Pendiente {
            cookie,
            cola,
            marca: e.marca,
            estacion: e.estacion,
            tasa,
            respaldo,
            preambulo_corto,
            desde_ns: monotonico(),
        });
        self.cuentas.tx_tramas = self.cuentas.tx_tramas.wrapping_add(1);
        self.cuentas.tx_bytes = self.cuentas.tx_bytes.wrapping_add(datos.len() as u64);
        if de_grupo && self.punto.grupo_pendiente(true) {
            self.manejar_baliza();
        }
        Ok(())
    }

    /// Recoge los estados de envío que haya.
    pub fn leer_estados(&mut self, n: &mut Novedades) {
        let Some(m) = self.marcha.as_mut() else { return };
        let d = &self.d;
        for _ in 0..256 {
            let v0 = d.r32(ESTADO_ENVIO_0);
            if v0 & 1 == 0 || v0 == u32::MAX {
                break;
            }
            // Leer la segunda saca el estado de la fila.
            let _ = d.r32(ESTADO_ENVIO_1);
            let s = Estado::de(v0);
            if s.intermedio || s.de_agregacion {
                continue;
            }
            let Some(i) = m.pendientes.iter().position(|p| p.cookie == s.cookie) else { continue };
            // Las anteriores de su cola ya salieron y su estado se perdió.
            let cola = m.pendientes[i].cola;
            let mut salidas = Vec::new();
            let mut k = 0;
            let mut fin = i;
            while k < fin {
                if m.pendientes[k].cola == cola {
                    salidas.push((m.pendientes.remove(k), false, false, 0));
                    fin -= 1;
                } else {
                    k += 1;
                }
            }
            let p = m.pendientes.remove(fin);
            salidas.push((p, s.acusada, s.dormia, s.intentos));
            for (p, acusada, dormia, intentos) in salidas {
                m.transporte.terminada(cola, p.cookie);
                let tasa = if u16::from(intentos) > RESPALDO_CORTO { p.respaldo } else { p.tasa };
                let tasa = Tasa::Legado { x100k: tasa, preambulo_corto: p.preambulo_corto };
                if !acusada {
                    self.cuentas.tx_errores = self.cuentas.tx_errores.wrapping_add(1);
                }
                if let Some(id) = p.estacion
                    && let Some(c) = self.estaciones.iter_mut().find(|c| c.estacion.id == id)
                {
                    c.tasa_tx = Some(tasa);
                    c.reintentos = c.reintentos.wrapping_add(u64::from(intentos.saturating_sub(1)));
                    if !acusada {
                        c.fallidas = c.fallidas.wrapping_add(1);
                    }
                }
                n.enviadas.push(Enviada {
                    marca: p.marca,
                    estacion: p.estacion,
                    acusada,
                    dormia,
                    tasa: Some(tasa),
                    intentos: intentos.max(1),
                    tramas: 0,
                    acusadas: 0,
                });
            }
        }
        // Colas que habían rechazado y ya tienen lugar.
        for cola in 0..COLAS {
            if m.llenas & (1 << cola) != 0 && m.transporte.cabe(cola, TRAMA_MAS_LARGA / 2) {
                m.llenas &= !(1 << cola);
                let acceso = if cola == COLA_GRUPO { Acceso::Normal as u8 } else { cola as u8 };
                n.hay_lugar |= 1 << acceso;
            }
        }
        let quedan_de_grupo = m.pendientes.iter().any(|p| p.cola == COLA_GRUPO);
        if !quedan_de_grupo && self.punto.grupo_pendiente(false) {
            self.manejar_baliza();
        }
    }

    /// Espera hasta 200 ms a que salga lo que está en las colas.
    pub fn esperar_envios(&mut self) {
        let mut n = core::mem::take(&mut self.por_entregar);
        for _ in 0..200 {
            self.leer_estados(&mut n);
            if self.marcha.as_ref().is_none_or(|m| m.pendientes.is_empty()) {
                break;
            }
            espera::pausa_ms(1);
        }
        self.por_entregar = n;
    }

    /// Entrega lo recibido. Contesta `false` si quedó sin mirar.
    fn recibir_todo(&mut self, n: &mut Novedades) -> bool {
        let Some(m) = self.marcha.as_mut() else { return true };
        let d = &self.d;
        let formato = m.formato;
        let largo_cabecera = formato.cabecera_recepcion();
        let inicio = formato.inicio_recepcion();
        let mut crudas: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
        // Por DMA el chip pone él los dos bytes de relleno; por puertos no.
        let (todo, con_relleno) = match &mut m.transporte {
            Transporte::Dma(a) => (
                a.recibir(d, POR_VUELTA, |b| {
                    if let (Some(c), Some(x)) = (b.get(..largo_cabecera), b.get(inicio..)) {
                        crudas.push((c.to_vec(), x.to_vec()));
                    }
                }),
                true,
            ),
            Transporte::Pio(p) => (
                p.recibir(d, largo_cabecera, POR_VUELTA, |c, x| crudas.push((c.to_vec(), x.to_vec()))),
                false,
            ),
        };
        let canal = m.fisica.canal;
        let version = m.version[0];
        let ahora = if crudas.is_empty() { 0 } else { d.tsf() };
        for (cabecera, datos) in &crudas {
            let Some(r) = trama::recibida(formato, cabecera, datos, con_relleno) else {
                self.cuentas.rx_errores = self.cuentas.rx_errores.wrapping_add(1);
                continue;
            };
            if r.fcs_mal {
                self.cuentas.rx_errores = self.cuentas.rx_errores.wrapping_add(1);
                if !self.filtro.fcs_mal {
                    continue;
                }
            }
            let Some(m) = self.marcha.as_ref() else { break };
            let senal = m.fisica.senal(r.rssi, r.ofdm, r.tr);
            let t = armar(&r, senal, ahora, canal, version);
            self.anotar_oida(&t);
            self.cuentas.rx_tramas = self.cuentas.rx_tramas.wrapping_add(1);
            self.cuentas.rx_bytes = self.cuentas.rx_bytes.wrapping_add(t.datos.len() as u64);
            n.tramas.push(t);
        }
        todo
    }

    /// Las medidas de la estación que la mandó, si está puesta.
    fn anotar_oida(&mut self, t: &Trama) {
        if t.marcas & recibida::FCS_MAL != 0 {
            return;
        }
        let Some(origen) = t.datos.get(10..16) else { return };
        if let Some(c) = self.estaciones.iter_mut().find(|c| c.estacion.mac[..] == *origen) {
            c.senal = t.senal;
            c.tasa_rx = t.tasa;
            c.visto_ns = monotonico();
        }
    }

    /// Las causas de interrupción pendientes.
    pub fn atender_chip(&mut self) -> Novedades {
        let mut n = core::mem::take(&mut self.por_entregar);
        let linea = self.vectores.es_linea();
        let Some(mascara) = self.marcha.as_ref().map(|m| m.mascara) else {
            // Una línea compartida puede sonar con el chip apagado.
            if linea {
                let _ = self.vectores.confirmar(0);
            }
            return n;
        };
        if self.d.ausente() {
            return n;
        }
        let todas = self.d.r32(MOTIVO_IRQ);
        if todas == u32::MAX {
            self.d.perdido.set(true);
            return n;
        }
        let causas = todas & mascara;
        if causas != 0 {
            self.d.w32(MASCARA_IRQ, 0);
            let mut dma = [0u32; 5];
            for (i, v) in dma.iter_mut().enumerate() {
                *v = self.d.r32(MOTIVO_DMA[i]) & if i == 0 { 0x1_FC00 } else if i == 3 { 0x1_DC00 } else { 0xDC00 };
            }
            self.d.w32(MOTIVO_IRQ, causas);
            for (i, v) in dma.iter().enumerate() {
                self.d.w32(MOTIVO_DMA[i], *v);
            }
            self.cuentas.interrupciones = self.cuentas.interrupciones.wrapping_add(1);
            if !self.atender_causas(causas, &dma, &mut n) {
                let _ = self.vectores.confirmar(0);
                return n;
            }
        }
        let todo = self.recibir_todo(&mut n);
        if let Some(m) = &self.marcha {
            self.d.w32(MASCARA_IRQ, m.mascara);
        }
        let _ = self.vectores.confirmar(0);
        if !todo && let Err(f) = self.avisos.avisar(0, [0; 4]) {
            self.diario.anotar(format!("no se pudo pedir otra vuelta: {f}"));
        }
        n
    }

    /// `false`: se reinició el chip y no hay más que mirar.
    fn atender_causas(&mut self, causas: u32, dma: &[u32; 5], n: &mut Novedades) -> bool {
        if dma.iter().any(|v| v & DMA_FATALES != 0) {
            // En este equipo los motores no andan: de aquí en más, por puertos.
            let motivo = if self.usar_pio {
                format!("error fatal del DMA {dma:x?}")
            } else {
                self.usar_pio = true;
                format!("error fatal del DMA {dma:x?}; se sigue por puertos")
            };
            self.rearrancar(n, motivo);
            return false;
        }
        if causas & irq::ERROR_MAC != 0 {
            self.cuentas.tx_errores = self.cuentas.tx_errores.wrapping_add(1);
            self.diario.anotar("el chip avisó un error de envío de la MAC");
        }
        if causas & irq::ERROR_FISICA != 0 {
            self.errores_fisica = self.errores_fisica.saturating_add(1);
            if self.errores_fisica > ERRORES_DE_FISICA_MAXIMOS {
                self.errores_fisica = 0;
                self.rearrancar(n, String::from("demasiados errores de la capa física al enviar"));
                return false;
            }
        }
        if causas & irq::TBTT != 0 {
            self.paso_tbtt(n);
        }
        if causas & irq::BALIZA != 0 {
            self.manejar_baliza();
        }
        if dma[0] & DMA_SIN_DESCRIPTORES != 0 {
            self.cuentas.rx_perdidas = self.cuentas.rx_perdidas.wrapping_add(1);
        }
        if causas & irq::ENVIADA != 0 {
            self.leer_estados(n);
        }
        if causas & irq::INTERRUPTOR != 0 && self.d.radio_apagada_por_interruptor() {
            n.eventos.push(Evento::Interruptor(Interruptor { apagada: true }));
        }
        true
    }
}

/// La trama como la entiende el servicio.
fn armar(r: &Recibida<'_>, senal: i8, ahora: u64, canal: u8, version: u16) -> Trama {
    let de_la_cabecera = if version >= MICRO_CON_NUMERO_DE_CANAL {
        mhz_de(Banda::G2, r.canal)
    } else {
        Some(u16::from(r.canal) + 2400).filter(|m| (2412..=2484).contains(m))
    };
    // La cabecera trae los 16 bits bajos del reloj de la red al recibirla.
    let mut tsf = (ahora & !0xFFFF) | u64::from(r.reloj);
    if (ahora & 0xFFFF) < u64::from(r.reloj) {
        tsf = tsf.wrapping_sub(0x1_0000);
    }
    let mut marcas = 0;
    if r.fcs_mal {
        marcas |= recibida::FCS_MAL;
    }
    if r.descifrada {
        marcas |= recibida::DESCIFRADA;
    }
    Trama {
        datos: r.trama.to_vec(),
        formato: Formato::Dot11,
        mhz: de_la_cabecera.or_else(|| mhz_de(Banda::G2, canal)).unwrap_or(0),
        senal,
        tasa: r.tasa.map(|x100k| Tasa::Legado { x100k, preambulo_corto: false }),
        marcas,
        tsf,
        ..Trama::default()
    }
}
