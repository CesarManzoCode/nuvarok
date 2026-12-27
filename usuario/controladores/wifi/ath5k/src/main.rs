//! Módulo de los Atheros con la MAC llevada por el equipo anteriores al
//! 802.11n: AR5210, AR5211, AR5212 y sus sucesores (AR5213, AR2413, AR2417,
//! AR2425, AR5413, AR5424), por PCI y PCIe. Fuentes: I-096.

#![no_std]
#![no_main]

extern crate alloc;

mod ani;
mod baliza;
mod chip;
mod claves;
mod desc;
mod eeprom;
mod envio;
mod pcu;
mod phy;
mod potencia;
mod qcu;
mod recepcion;
mod regs;
mod reset;
mod tablas;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use atheros_hal::acceso::{Pci, Regs};
use atheros_hal::ath9::comun::mascara_de;
use atheros_hal::regulacion;
use atheros_hal::trama as ieee;
use biblioteca::Aparato;
use biblioteca::interfaz::{ModoInterrupcion, Paquete, modo_espera, senales};
use biblioteca::manija::Temporizador;
use biblioteca::tiempo::{Duracion, Instante};
use controlador::familias::wifi::{
    Baliza, Banda, Canal, CanalChip, Capacidades, CapacidadesBanda, Cifrado, Clave, Combinacion, Contadores,
    ControladorWifi, Enlace, Enviada, Envio, ErrorTx, Estacion, EstadoEstacion, Evento, Filtro, Formato, Interfaz,
    Interruptor, Mac, MedidasEstacion, Modo, Novedades, Region, Reparto, Tasa, Trama, UsoClave, Wifi, cambio, recibida,
    sabe,
};
use controlador::familias::{Comun, Reanudacion};
use controlador::modulo::Diario;
use controlador::pci::capacidades::id;
use controlador::pci::{Dma, Registros, Vectores};
use controlador::{Avisos, Causa, Con, Contexto, Fallo, Regla, espera};

use ani::Ani;
use baliza::Balizas;
use chip::{Chip, Gen, Radio};
use claves::Llaves;
use desc::EstadoRx;
use envio::{Envios, Resultado};
use pcu::{CODIGOS, PREAMBULO_CORTO};
use phy::Antena;
use qcu::causa;
use recepcion::Recepcion;
use regs as r;

const ATHEROS: u16 = 0x168c;
const TRESCOM: u16 = 0x10b7;
const TRESCOM_2: u16 = 0xa727;

controlador::modulo! {
    nombre: "ctl-wifi-ath5k",
    familia: Wifi,
    reglas: &[
        Regla::pci(ATHEROS, 0x0207), // AR5210 temprano
        Regla::pci(ATHEROS, 0x0007), // AR5210
        Regla::pci(ATHEROS, 0x0011), // AR5311
        Regla::pci(ATHEROS, 0x0012), // AR5211
        Regla::pci(ATHEROS, 0x0013), // AR5212
        Regla::pci(TRESCOM_2, 0x0013), // 3Com con AR5212
        Regla::pci(TRESCOM, 0x0013), // 3Com 3CRDAG675
        Regla::pci(ATHEROS, 0x1014), // IBM mini PCI
        Regla::pci(ATHEROS, 0x0014),
        Regla::pci(ATHEROS, 0x0015),
        Regla::pci(ATHEROS, 0x0016),
        Regla::pci(ATHEROS, 0x0017),
        Regla::pci(ATHEROS, 0x0018),
        Regla::pci(ATHEROS, 0x0019),
        Regla::pci(ATHEROS, 0x001a), // AR2413
        Regla::pci(ATHEROS, 0x001b), // AR5413
        Regla::pci(ATHEROS, 0x001c), // PCIe (AR5424, AR2425)
        Regla::pci(ATHEROS, 0x001d), // AR2417
        Regla::pci(ATHEROS, 0xff1b), // AR5BXB63
    ],
    firmware: &[],
    iniciar: iniciar,
}

const AVISO_IRQ: u32 = 0;
const AVISO_RELOJ: u32 = 1;
const PASO_MS: u64 = 100;
const VUELTAS: u32 = 8;
const ANI_MS: u64 = 1_000;
const CALIBRAR_MS: u64 = 10_000;
const CALIBRAR_COMPLETA_MS: u64 = 60_000;
/// Los códigos de reinicio de la banda base se tratan como un CRC malo.
const FISICO_REINICIO_OFDM: u8 = 23;
const FISICO_REINICIO_CCK: u8 = 31;

const CANALES_2G: [u16; 14] =
    [2412, 2417, 2422, 2427, 2432, 2437, 2442, 2447, 2452, 2457, 2462, 2467, 2472, 2484];
const CANALES_5G: [u16; 25] = [
    5180, 5200, 5220, 5240, 5260, 5280, 5300, 5320, 5500, 5520, 5540, 5560, 5580, 5600, 5620, 5640, 5660, 5680, 5700,
    5720, 5745, 5765, 5785, 5805, 5825,
];

struct DeEstacion {
    id: u16,
    interfaz: u8,
    mac: Mac,
    senal: i8,
    tasa_tx: Option<Tasa>,
    tasa_rx: Option<Tasa>,
    reintentos: u64,
    fallidas: u64,
    oida: Instante,
}

struct Modulo {
    chip: Chip,
    aparato: Aparato,
    irq: Vectores,
    avisos: Avisos,
    reloj: Temporizador,
    diario: Diario,
    caps: Capacidades,

    tx: Envios,
    rx: Recepcion,
    balizas: Balizas,
    llaves: Llaves,
    ani: Ani,

    interfaces: Vec<Interfaz>,
    /// (contexto, frecuencia).
    contextos: Vec<(u8, u16)>,
    /// (interfaz, contexto) que está usando.
    ligadas: Vec<(u8, u8)>,
    estaciones: Vec<DeEstacion>,
    bssid: Mac,
    aid: u16,
    filtro: Filtro,
    buscando: bool,
    region: Option<Region>,
    potencia_pedida: Option<i8>,
    rts: Option<u16>,
    /// Media de la señal de las balizas del punto, sobre el ruido.
    senal_punto: Option<u8>,
    eventos: Vec<Evento>,
    /// Envíos terminados fuera de una atención.
    atrasadas: Resultado,
    contadores: Contadores,
    /// Los de la MAC, que se borran al leerlos.
    de_mac: [u64; 4],
    ultimo_ani: Instante,
    ultima_calibracion: Instante,
    ultima_completa: Instante,
    encendida: bool,
    ausente: bool,
    /// El canal en que estaba al suspender.
    dormida_en: Option<u16>,
    ultimo_problema: Option<String>,
}

fn capacidades(chip: &Chip) -> Capacidades {
    let es_5210 = chip.ver == Gen::Ar5210;
    let banda = |b: Banda, canales: Vec<u16>, tasas: u16| CapacidadesBanda {
        banda: b,
        canales: canales.into_iter().map(|mhz| CanalChip { mhz, potencia_max: 30, limites: 0 }).collect(),
        tasas,
        ht: None,
        vht: None,
        he: None,
        he_6ghz: None,
        eht: None,
    };
    let mut bandas = Vec::new();
    if chip.caps.dos_ghz {
        let tasas = if chip.caps.modo_g { 0x0fff } else { 0x000f };
        bandas.push(banda(Banda::G2, CANALES_2G.to_vec(), tasas));
    }
    let (desde, hasta) = chip.caps.cinco;
    let cinco: Vec<u16> = CANALES_5G.iter().copied().filter(|&m| m >= desde && m <= hasta).collect();
    if !cinco.is_empty() {
        bandas.push(banda(Banda::G5, cinco, 0x0ff0));
    }
    let mut cifrados = Vec::new();
    if !es_5210 {
        cifrados.extend([Cifrado::Wep40, Cifrado::Wep104, Cifrado::Tkip]);
        if chip.caps.aes {
            cifrados.push(Cifrado::Ccmp128);
        }
    }
    let antenas = if es_5210 { 1 } else { 3 };
    let pais = regulacion::pais(chip.ee.dominio);
    Capacidades {
        reparto: Reparto::Equipo,
        sabe: sabe::PUNTO_ACCESO | sabe::MONITOR | sabe::INYECTAR | sabe::FUERA_DE_CANAL | sabe::CAMBIO_CANAL,
        bandas,
        cifrados,
        combinaciones: alloc::vec![
            Combinacion { estaciones: 1, puntos: 0, total: 1, canales: 1 },
            Combinacion { estaciones: 1, puntos: 1, total: 2, canales: 1 },
        ],
        antenas_tx: antenas,
        antenas_rx: antenas,
        intentos_tasa: if chip.ver == Gen::Ar5212 { 4 } else { 1 },
        mtu_maximo: 2304,
        max_estaciones: 64,
        pais: (pais != *b"00").then_some(pais),
        ..Capacidades::default()
    }
}

/// El interruptor de la radio, un GPIO que dice la EEPROM: se deja la salida
/// en reposo y, si hay interruptor, se lee la pata.
fn preparar_interruptor(chip: &mut Chip) {
    let pata = u32::from(chip.ee.rfkill_pata);
    let salida = 3u32 << (2 * pata);
    let dato = 1u32 << pata;
    chip.r.poner(r::GPIOCR, salida);
    if chip.ee.rfkill_alto {
        chip.r.quitar(r::GPIODO, dato);
    } else {
        chip.r.poner(r::GPIODO, dato);
    }
    if chip.ee.con_rfkill() {
        chip.r.quitar(r::GPIOCR, salida);
    }
}

fn radio_cortada(chip: &mut Chip) -> bool {
    if !chip.ee.con_rfkill() {
        return false;
    }
    let alto = chip.r.leer(r::GPIODI) >> u32::from(chip.ee.rfkill_pata) & 1 != 0;
    alto == chip.ee.rfkill_alto
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorWifi>, Fallo> {
    let Contexto { aparato, avisos, mut diario, .. } = contexto;
    let aparato = aparato.pci()?;
    let registros = Registros::bar(&aparato, 0, 0x1_0000)?;
    let pcie = controlador::pci::Capacidades::de(&aparato).buscar(id::PCIE)?.is_some();
    // El reintento del bus estorba al estado C3 del procesador (registro 0x41).
    if let Ok(v) = aparato.config_leer(0x40, 4)
        && v & 0xff00 != 0
    {
        aparato.config_escribir(0x40, 4, v & !0xff00).con("apagar el reintento del bus")?;
    }
    aparato.bus_maestro(true).con("ConfigBusMaestro")?;
    let mut chip = Chip::atar(Regs::nuevo(Box::new(Pci(registros))), pcie)?;
    chip.banda_base.iniciar(chip.radio);
    chip.pot.grupo_ctl = [
        regulacion::grupo(chip.ee.dominio, 0, false),
        regulacion::grupo(chip.ee.dominio, 0, true),
    ];
    let dma = Dma::nuevo(&aparato, 32)?;
    let tx = Envios::nuevo(&dma)?;
    let rx = Recepcion::nueva(&dma)?;
    let balizas = Balizas::nuevas(&dma)?;
    let irq = Vectores::pedir_de(&aparato, &avisos, AVISO_IRQ, 1, 1, &[ModoInterrupcion::Linea])?;
    let reloj = Temporizador::crear().map_err(|e| Fallo::sistema("crear el temporizador", e))?;
    let caps = capacidades(&chip);
    diario.anotar(format!(
        "Atheros, MAC {:#04x}, radio {}, EEPROM {:#06x}, dirección {:02x?}",
        chip.srev,
        chip.radio.nombre(),
        chip.ee.version,
        chip.mac
    ));
    if chip.ver == Gen::Ar5210 {
        diario.avisar("el AR5210 no cifra en el chip: se cifra en el equipo");
    }
    // La radio queda apagada hasta que el servicio la encienda.
    chip.dormir();
    Ok(Box::new(Modulo {
        chip,
        aparato,
        irq,
        avisos,
        reloj,
        diario,
        caps,
        tx,
        rx,
        balizas,
        llaves: Llaves::default(),
        ani: Ani::default(),
        interfaces: Vec::new(),
        contextos: Vec::new(),
        ligadas: Vec::new(),
        estaciones: Vec::new(),
        bssid: [0; 6],
        aid: 0,
        filtro: Filtro::default(),
        buscando: false,
        region: None,
        potencia_pedida: None,
        rts: None,
        senal_punto: None,
        eventos: Vec::new(),
        atrasadas: Resultado::default(),
        contadores: Contadores::default(),
        de_mac: [0; 4],
        ultimo_ani: Instante::ahora(),
        ultima_calibracion: Instante::ahora(),
        ultima_completa: Instante::ahora(),
        encendida: false,
        ausente: false,
        dormida_en: None,
        ultimo_problema: None,
    }))
}

impl Modulo {
    fn problema(&mut self, que: &str, f: Fallo) {
        let texto = format!("{}: {}", que, f.texto);
        // Un fallo que se repite cada vez no debe llenar el diario.
        if self.ultimo_problema.as_ref() != Some(&texto) {
            self.diario.avisar(texto.clone());
            self.ultimo_problema = Some(texto);
        }
    }

    fn es_5g(&self) -> bool {
        self.chip.banda_base.canal >= 4000
    }

    fn modo_mac(&self) -> Modo {
        if self.interfaces.iter().any(|i| i.modo == Modo::PuntoAcceso) {
            Modo::PuntoAcceso
        } else if !self.interfaces.is_empty() && self.interfaces.iter().all(|i| i.modo == Modo::Monitor) {
            Modo::Monitor
        } else {
            Modo::Estacion
        }
    }

    /// Modo, direcciones, BSSID y filtro según las interfaces puestas.
    fn aplicar_modo(&mut self) {
        let mut propias: Vec<Mac> =
            self.interfaces.iter().filter(|i| i.modo != Modo::Monitor).map(|i| i.mac).collect();
        let principal = self
            .interfaces
            .iter()
            .find(|i| i.modo == Modo::Estacion)
            .map(|i| i.mac)
            .or_else(|| propias.first().copied())
            .unwrap_or(self.chip.mac);
        if propias.is_empty() {
            propias.push(principal);
        }
        let modo = self.modo_mac();
        self.chip.pcu.modo = Some(modo);
        self.chip.pcu.mac = principal;
        self.chip.pcu.mascara_bssid = mascara_de(&propias);
        self.chip.pcu.bssid = if modo == Modo::PuntoAcceso && self.bssid == [0; 6] { principal } else { self.bssid };
        self.chip.pcu.aid = self.aid;
        if !self.encendida {
            return;
        }
        self.chip.escribir_modo();
        self.chip.escribir_bssid();
        self.aplicar_filtro();
    }

    fn aplicar_filtro(&mut self) {
        if !self.encendida {
            return;
        }
        let modo = self.modo_mac();
        let mut bits = r::RX_FILTER_UCAST | r::RX_FILTER_MCAST | r::RX_FILTER_BCAST;
        match modo {
            Modo::PuntoAcceso => bits |= r::RX_FILTER_PROBEREQ | r::RX_FILTER_BEACON,
            Modo::Monitor => {
                bits |= r::RX_FILTER_PROM | r::RX_FILTER_CONTROL | r::RX_FILTER_BEACON | r::RX_FILTER_PROBEREQ;
            }
            _ => {
                if self.buscando || self.bssid != [0; 6] {
                    bits |= r::RX_FILTER_BEACON;
                }
            }
        }
        if self.filtro.control {
            bits |= r::RX_FILTER_CONTROL;
        }
        if self.filtro.ajenas {
            bits |= r::RX_FILTER_PROM;
        }
        if self.filtro.otras_balizas {
            bits |= r::RX_FILTER_BEACON;
        }
        if self.filtro.sondas {
            bits |= r::RX_FILTER_PROBEREQ;
        }
        let errores = self.ani.necesita_errores();
        self.chip.escribir_filtro(bits, errores, false);
        self.chip.abrir_grupos();
    }

    fn fijar_tope(&mut self, mhz: u16) {
        self.chip.pot.limite = regulacion::limite_de_canal(self.region.as_ref(), mhz, self.potencia_pedida);
    }

    fn aplicar_potencia(&mut self) {
        let (mhz, modo) = (self.chip.banda_base.canal, self.chip.banda_base.modo);
        if !self.encendida {
            return;
        }
        self.fijar_tope(mhz);
        if let Err(f) = self.chip.potencia_iniciar(mhz, modo) {
            self.problema("poner la potencia", f);
        }
    }

    fn mascara(&self) -> u32 {
        let base = causa::RX_OK
            | causa::RX_ERROR
            | causa::RX_FIN
            | causa::RX_DESBORDE
            | causa::TX_DESCRIPTOR
            | causa::TX_FIN
            | causa::TX_CORTO
            | causa::MIB
            | causa::FALLO;
        if self.balizas.armado.activa().is_some() { base | causa::BALIZA } else { base }
    }

    fn recoger_envios(&mut self) {
        let mut r = core::mem::take(&mut self.atrasadas);
        if self.tx.atender(&self.chip, &mut r) {
            self.chip.subir_umbral_de_envio();
        }
        self.atrasadas = r;
    }

    fn lanzar(&mut self) {
        let es_5g = self.es_5g();
        if let Err(f) = self.tx.lanzar(&mut self.chip, es_5g) {
            self.problema("arrancar el envío", f);
        }
    }

    /// Para el DMA y pone el canal, sin reiniciar la MAC si la radio lo permite.
    fn sintonizar(&mut self, mhz: u16) -> Result<(), Fallo> {
        self.chip.interrupciones(0);
        self.recoger_envios();
        if let Err(f) = self.chip.dma_parar() {
            self.problema("parar el DMA", f);
        }
        self.tx.recoger_tandas();
        // La potencia se calcula al sintonizar: el tope va antes.
        self.fijar_tope(mhz);
        let rapido = matches!(self.chip.radio, Radio::Rf2413 | Radio::Rf5413)
            && self.chip.banda_base.canal != 0
            && self.chip.modo_de(mhz) == self.chip.banda_base.modo;
        if rapido {
            match self.chip.cambio_rapido(mhz) {
                Ok(()) => {
                    self.reanudar_trafico();
                    return Ok(());
                }
                Err(f) => self.problema("cambiar de canal sin reinicio", f),
            }
        }
        self.chip.reiniciar(mhz)?;
        self.despues_de_reiniciar();
        Ok(())
    }

    /// Vuelve a poner en marcha recepción, avisos y envío.
    fn reanudar_trafico(&mut self) {
        self.rx.arrancar(&mut self.chip);
        self.chip.fijar_recepcion_pcu(true);
        self.aplicar_modo();
        if let Some(b) = self.balizas.armado.activa() {
            let intervalo = u32::from(b.intervalo);
            self.chip.colas.para_punto(intervalo);
            self.chip.aplicar_cola(qcu::COLA_GRUPO);
            self.chip.aplicar_cola(qcu::COLA_BALIZA);
            self.chip.temporizadores_de_baliza(intervalo, intervalo);
        }
        let mascara = self.mascara();
        self.chip.interrupciones(mascara);
        self.lanzar();
    }

    fn despues_de_reiniciar(&mut self) {
        self.llaves.reponer(&mut self.chip);
        preparar_interruptor(&mut self.chip);
        self.ani.iniciar(&mut self.chip);
        self.ultima_calibracion = Instante::ahora();
        self.ultimo_ani = Instante::ahora();
        self.reanudar_trafico();
    }

    fn rearrancar(&mut self, motivo: String) {
        self.diario.avisar(format!("reinicio del chip: {}", motivo));
        let mhz = self.chip.banda_base.canal;
        self.chip.interrupciones(0);
        self.recoger_envios();
        if let Err(f) = self.chip.dma_parar() {
            self.problema("parar el DMA", f);
        }
        self.tx.recoger_tandas();
        match self.chip.reiniciar(mhz) {
            Ok(()) => {
                self.despues_de_reiniciar();
                self.eventos.push(Evento::Rearrancado { motivo });
            }
            Err(f) => self.problema("reiniciar el chip", f),
        }
    }

    /// El canal del contexto que usa alguna interfaz; el del punto de acceso
    /// manda.
    fn canal_pedido(&self) -> Option<u16> {
        let es_punto =
            |l: &&(u8, u8)| self.interfaces.iter().any(|i| i.id == l.0 && i.modo == Modo::PuntoAcceso);
        let ligada = self.ligadas.iter().find(es_punto).or_else(|| self.ligadas.last())?;
        self.contextos.iter().find(|c| c.0 == ligada.1).map(|c| c.1)
    }

    fn seguir_contexto(&mut self) -> Result<(), Fallo> {
        match self.canal_pedido() {
            Some(c) if self.encendida && self.chip.banda_base.canal != c => self.sintonizar(c),
            _ => Ok(()),
        }
    }

    fn canal_valido(&self, canal: &Canal) -> Result<u16, Fallo> {
        let mhz = canal.primario;
        if !self.caps.bandas.iter().any(|b| b.canales.iter().any(|c| c.mhz == mhz)) {
            return Err(Fallo::no_soportado(&format!("el canal de {} MHz", mhz)));
        }
        Ok(mhz)
    }

    fn programar_reloj(&mut self) {
        let plazo = Instante::ahora().mas(Duracion::desde_ms(PASO_MS)).plazo();
        if self.reloj.armar(plazo, 5_000_000).is_ok()
            && let Err(f) = self.avisos.observar(AVISO_RELOJ, self.reloj.manija(), senales::VENCIDO, modo_espera::UNA_VEZ)
        {
            self.problema("observar el temporizador", f);
        }
    }

    fn informar(&mut self, enviadas: Vec<Enviada>, n: &mut Novedades) {
        for e in &enviadas {
            if let Some(d) = self.estaciones.iter_mut().find(|d| Some(d.id) == e.estacion) {
                d.tasa_tx = e.tasa.or(d.tasa_tx);
                d.reintentos = d.reintentos.wrapping_add(u64::from(e.intentos.saturating_sub(1)));
                if !e.acusada {
                    d.fallidas = d.fallidas.wrapping_add(1);
                }
            }
        }
        n.enviadas.extend(enviadas);
    }

    fn entregar(&mut self, mut n: Novedades) -> Novedades {
        let r = core::mem::take(&mut self.atrasadas);
        n.hay_lugar |= r.hay_lugar;
        self.informar(r.enviadas, &mut n);
        n.eventos.append(&mut self.eventos);
        n
    }

    fn error_de_recepcion(&mut self) {
        self.contadores.rx_errores = self.contadores.rx_errores.wrapping_add(1);
    }

    /// Las que el chip dejó en los buffers, como las quiere el servicio.
    fn recibir(&mut self, n: &mut Novedades) {
        let llegadas = self.rx.recoger(&mut self.chip);
        if llegadas.is_empty() {
            return;
        }
        let tsf = self.chip.tsf();
        for (datos, e) in llegadas {
            let mut crc = e.crc;
            if let Some(codigo) = e.fisico {
                self.ani.error_fisico(codigo);
                if codigo != FISICO_REINICIO_OFDM && codigo != FISICO_REINICIO_CCK {
                    self.error_de_recepcion();
                    continue;
                }
                crc = true;
            }
            let monitor = self.modo_mac() == Modo::Monitor;
            if e.desborde || crc && !self.filtro.fcs_mal || e.sin_descifrar && e.llave.is_some() && !monitor {
                self.error_de_recepcion();
                continue;
            }
            // Los bits altos del reloj son los de ahora, salvo vuelta.
            let mut ahora = tsf;
            if ahora & 0x7fff < u64::from(e.tsf) {
                ahora = ahora.saturating_sub(0x8000);
            }
            let llegada = ahora & !0x7fff | u64::from(e.tsf);
            if let Some(t) = self.trama(datos, &e, crc, llegada) {
                self.contadores.rx_tramas = self.contadores.rx_tramas.wrapping_add(1);
                self.contadores.rx_bytes = self.contadores.rx_bytes.wrapping_add(t.datos.len() as u64);
                n.tramas.push(t);
            }
        }
    }

    fn trama(&mut self, mut d: Vec<u8>, e: &EstadoRx, crc: bool, tsf: u64) -> Option<Trama> {
        if d.len() < 14 {
            return None;
        }
        d.truncate(d.len() - 4);
        ieee::desacolchar(&mut d);
        let cabecera = ieee::largo_cabecera(&d)?;
        let direccion = |desde: usize| -> Option<Mac> { d.get(desde..desde + 6).and_then(|m| m.try_into().ok()) };
        let (a1, a2) = (direccion(4)?, direccion(10));
        let ruido = self.chip.banda_base.ruido;
        let senal = i16::from(e.senal).saturating_add(ruido).clamp(-127, 0) as i8;
        let tasa = tasa_de(e.codigo);
        let (mut estacion, mut interfaz) = (None, None);
        if let Some(s) = a2.and_then(|a| self.estaciones.iter_mut().find(|s| s.mac == a)) {
            (estacion, interfaz) = (Some(s.id), Some(s.interfaz));
            s.oida = Instante::ahora();
            s.tasa_rx = tasa.or(s.tasa_rx);
            s.senal = if s.senal == 0 { senal } else { ((i16::from(s.senal) * 7 + i16::from(senal)) / 8) as i8 };
        }
        if interfaz.is_none() {
            interfaz = self.interfaces.iter().find(|i| i.mac == a1 && i.modo != Modo::Monitor).map(|i| i.id);
        }
        if self.modo_mac() == Modo::Monitor {
            interfaz = self.interfaces.first().map(|i| i.id);
        }
        let es_baliza = ieee::tipo(&d) == ieee::TIPO_GESTION && ieee::subtipo(&d) == 8;
        if es_baliza && !crc && self.bssid != [0; 6] && a2 == Some(self.bssid) {
            let antes = self.senal_punto.unwrap_or(e.senal);
            self.senal_punto = Some(((u16::from(antes) * 7 + u16::from(e.senal)) / 8) as u8);
        }
        let protegida = d.get(1).is_some_and(|b| b & 0x40 != 0);
        let grupo = d.get(4).is_some_and(|b| b & 1 != 0);
        let mut marcas = 0;
        if protegida && !e.sin_descifrar {
            // Las de grupo pueden venir sin entrada: vale el índice que traen.
            let de_grupo = grupo
                && d.get(cabecera + 3).zip(interfaz).is_some_and(|(o, i)| {
                    self.llaves.para_enviar(i, None, o >> 6, false).is_some()
                });
            if e.llave.and_then(|k| self.llaves.duenio(k)).is_some() || de_grupo {
                marcas |= recibida::DESCIFRADA;
            }
        }
        if e.michael {
            marcas |= recibida::MICHAEL_MAL;
        }
        if crc {
            marcas |= recibida::FCS_MAL;
        }
        if self.buscando {
            marcas |= recibida::EN_BUSQUEDA;
        }
        Some(Trama {
            datos: d,
            formato: Formato::Dot11,
            interfaz,
            enlace: None,
            estacion,
            mhz: self.chip.banda_base.canal,
            senal,
            senal_antena: [0; 4],
            ruido: ruido.clamp(-127, 0) as i8,
            tasa,
            marcas,
            pn: None,
            indice_clave: e.llave.and_then(|k| self.llaves.duenio(k)).map(|q| q.indice),
            tid: None,
            tsf,
            ampdu: 0,
        })
    }

    fn mandar_baliza(&mut self) {
        let grupos = self.tx.hay_de_grupo();
        let hecha = self.balizas.mandar(&mut self.chip, grupos);
        if hecha.atascada {
            return self.rearrancar(String::from("las balizas no salen"));
        }
        if hecha.dtim {
            let es_5g = self.es_5g();
            if let Err(f) = self.tx.lanzar_grupo(&mut self.chip, es_5g) {
                self.problema("mandar lo de grupo", f);
            }
        }
        if hecha.cambiar {
            let interfaz = self.balizas.armado.activa().map_or(1, |b| b.interfaz);
            self.eventos.push(Evento::CuentaCumplida { interfaz, enlace: 0 });
        }
    }

    fn sumar_contadores_de_mac(&mut self) {
        let v = self.chip.contadores_mac();
        for (total, v) in self.de_mac.iter_mut().zip(v) {
            *total = total.wrapping_add(u64::from(v));
        }
    }

    fn se_fue(&mut self) {
        self.ausente = true;
        self.encendida = false;
        let _ = self.reloj.cancelar();
        self.avisos.cancelar(AVISO_RELOJ);
        self.diario.avisar("la tarjeta ya no contesta");
    }

    fn interrupcion(&mut self, n: &mut Novedades) {
        let mut reiniciar = None;
        for _ in 0..VUELTAS {
            if !self.chip.hay_interrupcion() {
                break;
            }
            let Some(c) = self.chip.leer_interrupciones() else {
                return self.se_fue();
            };
            self.contadores.interrupciones = self.contadores.interrupciones.wrapping_add(1);
            if c & causa::FALLO != 0 {
                reiniciar = Some("error del bus");
                break;
            }
            // Antes del AR5212 un desborde deja la recepción trabada.
            if c & causa::RX_DESBORDE != 0 && self.chip.srev < chip::SREV_5212 {
                reiniciar = Some("desborde de la recepción");
                break;
            }
            if c & causa::BALIZA != 0 {
                self.mandar_baliza();
            }
            if c & (causa::RX_OK | causa::RX_ERROR | causa::RX_FIN | causa::RX_DESBORDE) != 0 {
                self.recibir(n);
                if c & causa::RX_FIN != 0 {
                    self.chip.seguir_rx_dma();
                }
            }
            if c & causa::TX_CORTO != 0 {
                self.chip.subir_umbral_de_envio();
            }
            if c & causa::DE_TX != 0 {
                self.recoger_envios();
            }
            if c & causa::MIB != 0 {
                self.sumar_contadores_de_mac();
                let punto = self.modo_mac() == Modo::PuntoAcceso;
                self.ani.aviso_mib(&mut self.chip, self.senal_punto, punto);
            }
        }
        match reiniciar {
            Some(motivo) => self.rearrancar(String::from(motivo)),
            None => self.lanzar(),
        }
    }

    /// Lo periódico: inmunidad al ruido y calibraciones.
    fn mantener(&mut self) -> Option<&'static str> {
        if self.ultimo_ani.transcurrido().como_ms() >= ANI_MS {
            self.ultimo_ani = Instante::ahora();
            let punto = self.modo_mac() == Modo::PuntoAcceso;
            self.ani.sondear(&mut self.chip, self.senal_punto, punto);
            self.sumar_contadores_de_mac();
        }
        if self.ultima_calibracion.transcurrido().como_ms() >= CALIBRAR_MS {
            self.ultima_calibracion = Instante::ahora();
            let completa = self.ultima_completa.transcurrido().como_ms() >= CALIBRAR_COMPLETA_MS;
            if completa {
                self.ultima_completa = Instante::ahora();
                // Otra ganancia pide rehacer el banco de la radio.
                if self.chip.calibrar_ganancia() {
                    return Some("cambió el paso de ganancia de la radio");
                }
            }
            if let Err(f) = self.chip.calibrar(completa) {
                self.problema("calibrar", f);
            }
        }
        None
    }

    fn tic(&mut self, n: &mut Novedades) {
        // Por si una causa se perdió.
        self.recoger_envios();
        self.recibir(n);
        let motivo = self.mantener().map(String::from).or_else(|| self.tx.atascado());
        match motivo {
            Some(m) => self.rearrancar(m),
            None => self.lanzar(),
        }
        self.programar_reloj();
    }

    fn apagar_radio(&mut self) {
        if !self.encendida {
            return;
        }
        self.encendida = false;
        let _ = self.reloj.cancelar();
        self.avisos.cancelar(AVISO_RELOJ);
        self.chip.interrupciones(0);
        self.chip.parar_balizas();
        self.chip.escribir_filtro(0, false, false);
        self.chip.fijar_recepcion_pcu(false);
        if let Err(f) = self.chip.dma_parar() {
            self.problema("parar el DMA", f);
        }
        self.tx.tirar();
        self.chip.apagar_banda_base();
        if let Err(f) = self.chip.despertar(None) {
            self.problema("reiniciar el chip al apagar", f);
        }
        self.chip.dormir();
    }

    fn prender_radio(&mut self, mhz: u16) -> Result<(), Fallo> {
        self.chip.despertar(None)?;
        preparar_interruptor(&mut self.chip);
        if radio_cortada(&mut self.chip) {
            self.chip.dormir();
            return Err(Fallo::nuevo(Causa::Rechazado, "el interruptor de la radio está apagado"));
        }
        self.fijar_tope(mhz);
        self.chip.reiniciar(mhz)?;
        // La caché de claves arranca con basura.
        self.llaves.limpiar(&mut self.chip);
        self.encendida = true;
        self.ultima_completa = Instante::ahora();
        self.despues_de_reiniciar();
        self.programar_reloj();
        Ok(())
    }

    fn soltar_estaciones(&mut self, interfaz: u8) {
        let suyas: Vec<u16> = self.estaciones.iter().filter(|e| e.interfaz == interfaz).map(|e| e.id).collect();
        for id in suyas {
            self.llaves.quitar_de_estacion(&mut self.chip, id);
            self.tx.tirar_de(id);
        }
        self.estaciones.retain(|e| e.interfaz != interfaz);
    }
}

/// La tasa de un código del chip.
fn tasa_de(codigo: u8) -> Option<Tasa> {
    let exacto = CODIGOS.iter().position(|&c| c == codigo).map(|i| (i, false));
    let (i, preambulo_corto) =
        exacto.or_else(|| (1..4).find(|&i| CODIGOS[i] | PREAMBULO_CORTO == codigo).map(|i| (i, true)))?;
    let x100k = *controlador::familias::wifi::TASAS_LEGADAS.get(i)?;
    Some(Tasa::Legado { x100k, preambulo_corto })
}

impl Comun for Modulo {
    fn describir(&self) -> String {
        let canal = if self.encendida {
            format!("{} MHz, {} dBm", self.chip.banda_base.canal, self.chip.potencia_actual())
        } else {
            String::from("apagada")
        };
        format!("Atheros {}, {}", self.chip.radio.nombre(), canal)
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.ausente
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        if self.encendida && !self.ausente {
            let perdidas = self.tx.tirar();
            let estaba = self.chip.banda_base.canal;
            self.apagar_radio();
            self.dormida_en = Some(estaba);
            notas.push(format!("radio apagada; {} tramas sin mandar descartadas", perdidas));
        }
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        let mut notas = Vec::new();
        self.aparato.bus_maestro(true).con("ConfigBusMaestro")?;
        if let Some(c) = self.dormida_en.take() {
            let mhz = self.canal_pedido().unwrap_or(c);
            self.chip.despertar(None)?;
            self.fijar_tope(mhz);
            self.chip.reiniciar(mhz)?;
            self.llaves.limpiar(&mut self.chip);
            self.encendida = true;
            self.despues_de_reiniciar();
            self.programar_reloj();
            notas.push(format!("radio encendida otra vez en {} MHz", mhz));
        }
        Ok(Reanudacion { retomado: true, perdidas: 0, notas })
    }
}

impl Drop for Modulo {
    fn drop(&mut self) {
        if !self.ausente {
            self.apagar_radio();
            let _ = self.aparato.bus_maestro(false);
        }
    }
}

impl ControladorWifi for Modulo {
    fn chip(&self) -> String {
        format!("Atheros AR5xxx (MAC {:#04x}, radio {})", self.chip.srev, self.chip.radio.nombre())
    }

    fn mac(&self) -> Mac {
        self.chip.mac
    }

    fn capacidades(&self) -> Capacidades {
        self.caps.clone()
    }

    fn encender(&mut self) -> Result<(), Fallo> {
        if self.encendida {
            return Ok(());
        }
        let mhz = self
            .canal_pedido()
            .or_else(|| self.caps.bandas.first().and_then(|b| b.canales.first()).map(|c| c.mhz))
            .ok_or_else(|| Fallo::no_soportado("una tarjeta sin canales"))?;
        self.prender_radio(mhz)
    }

    fn apagar(&mut self) -> Result<(), Fallo> {
        self.apagar_radio();
        self.llaves.olvidar();
        self.interfaces.clear();
        self.contextos.clear();
        self.ligadas.clear();
        self.estaciones.clear();
        self.balizas.armado.fijar(None);
        self.bssid = [0; 6];
        self.aid = 0;
        self.senal_punto = None;
        Ok(())
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Novedades {
        let mut n = Novedades::default();
        match numero {
            AVISO_IRQ => {
                if self.encendida && !self.ausente {
                    self.interrupcion(&mut n);
                }
                if let Err(f) = self.irq.confirmar(0) {
                    self.problema("confirmar la interrupción", f);
                }
            }
            AVISO_RELOJ => {
                if self.encendida && !self.ausente {
                    self.tic(&mut n);
                }
            }
            _ => {}
        }
        self.entregar(n)
    }

    fn revisar(&mut self) -> Novedades {
        let n = Novedades::default();
        if !self.encendida || self.ausente {
            return self.entregar(n);
        }
        if self.chip.r.leer(r::SREV) == u32::MAX {
            self.se_fue();
            return self.entregar(n);
        }
        if radio_cortada(&mut self.chip) {
            self.apagar_radio();
            self.eventos.push(Evento::Interruptor(Interruptor { apagada: true }));
        }
        self.entregar(n)
    }

    fn transmitir(&mut self, envio: &Envio<'_>) -> Result<(), ErrorTx> {
        if self.ausente {
            return Err(ErrorTx::Ausente);
        }
        if !self.encendida {
            return Err(ErrorTx::Suspendido);
        }
        if envio.formato != Formato::Dot11 {
            return Err(ErrorTx::NoSoportado);
        }
        let llave = match envio.clave {
            Some((indice, de_pareja)) => Some(
                self.llaves
                    .para_enviar(envio.interfaz, envio.estacion, indice, de_pareja)
                    .ok_or(ErrorTx::Desconocida)?,
            ),
            None => None,
        };
        // Por encima del umbral va con RTS.
        let mut envio = *envio;
        let mut tasas = [controlador::familias::wifi::Intento::default(); 4];
        for (t, i) in tasas.iter_mut().zip(envio.tasas) {
            *t = *i;
            t.rts |= self.rts.is_some_and(|u| envio.datos.len() > usize::from(u));
        }
        let n = envio.tasas.len().min(tasas.len());
        envio.tasas = &tasas[..n];
        self.tx.transmitir(self.chip.ver, &envio, llave)?;
        self.lanzar();
        Ok(())
    }

    fn poner_interfaz(&mut self, interfaz: &Interfaz) -> Result<(), Fallo> {
        if interfaz.multienlace {
            return Err(Fallo::no_soportado("varios enlaces"));
        }
        self.interfaces.retain(|i| i.id != interfaz.id);
        self.interfaces.push(*interfaz);
        self.aplicar_modo();
        Ok(())
    }

    fn quitar_interfaz(&mut self, id: u8) -> Result<(), Fallo> {
        self.soltar_estaciones(id);
        self.llaves.quitar_de_interfaz(&mut self.chip, id);
        if self.balizas.armado.activa().is_some_and(|b| b.interfaz == id) {
            self.balizas.armado.fijar(None);
            self.chip.parar_balizas();
        }
        self.interfaces.retain(|i| i.id != id);
        self.ligadas.retain(|l| l.0 != id);
        if self.interfaces.iter().all(|i| i.modo != Modo::Estacion) {
            self.bssid = [0; 6];
            self.aid = 0;
            self.senal_punto = None;
        }
        self.aplicar_modo();
        Ok(())
    }

    fn poner_contexto(&mut self, id: u8, canal: &Canal) -> Result<(), Fallo> {
        let mhz = self.canal_valido(canal)?;
        match self.contextos.iter_mut().find(|x| x.0 == id) {
            Some(x) => x.1 = mhz,
            None => self.contextos.push((id, mhz)),
        }
        self.seguir_contexto()
    }

    fn quitar_contexto(&mut self, id: u8) -> Result<(), Fallo> {
        self.contextos.retain(|x| x.0 != id);
        self.ligadas.retain(|l| l.1 != id);
        Ok(())
    }

    fn ligar_contexto(&mut self, interfaz: u8, _enlace: u8, contexto: Option<u8>) -> Result<(), Fallo> {
        self.ligadas.retain(|l| l.0 != interfaz);
        if let Some(c) = contexto {
            if !self.contextos.iter().any(|x| x.0 == c) {
                return Err(Fallo::nuevo(Causa::Argumento, format!("no hay un contexto {}", c)));
            }
            self.ligadas.push((interfaz, c));
        }
        self.seguir_contexto()
    }

    fn fijar_region(&mut self, region: &Region) -> Result<(), Fallo> {
        self.chip.pot.grupo_ctl = [
            regulacion::grupo(self.chip.ee.dominio, region.radar, false),
            regulacion::grupo(self.chip.ee.dominio, region.radar, true),
        ];
        self.region = Some(region.clone());
        self.aplicar_potencia();
        Ok(())
    }

    fn fijar_potencia(&mut self, _interfaz: u8, dbm: i8) -> Result<(), Fallo> {
        self.potencia_pedida = Some(dbm);
        self.aplicar_potencia();
        Ok(())
    }

    fn fijar_antenas(&mut self, tx: u8, rx: u8) -> Result<(), Fallo> {
        if self.chip.ver == Gen::Ar5210 {
            return Err(Fallo::no_soportado("elegir la antena del AR5210"));
        }
        // El conmutador elige la misma para enviar y recibir.
        self.chip.banda_base.antena = match tx & rx & 3 {
            1 => Antena::A,
            2 => Antena::B,
            3 => Antena::Diversidad,
            _ => return Err(Fallo::nuevo(Causa::Argumento, "la tarjeta no tiene esa combinación de antenas")),
        };
        if self.encendida {
            self.chip.aplicar_antena();
        }
        Ok(())
    }

    fn fijar_umbrales(&mut self, rts: Option<u16>, fragmentar: Option<u16>) -> Result<(), Fallo> {
        if fragmentar.is_some() {
            return Err(Fallo::no_soportado("fragmentar al enviar"));
        }
        self.rts = rts;
        Ok(())
    }

    fn tsf(&mut self, _interfaz: u8) -> Option<u64> {
        self.encendida.then(|| self.chip.tsf())
    }

    fn recorriendo(&mut self, _interfaz: u8, si: bool) {
        self.buscando = si;
        self.aplicar_filtro();
    }

    fn configurar_enlace(&mut self, interfaz: u8, enlace: &Enlace, cambios: u32) -> Result<(), Fallo> {
        let es_estacion = self.interfaces.iter().any(|i| i.id == interfaz && i.modo == Modo::Estacion);
        if es_estacion && cambios & (cambio::BSSID | cambio::ASOCIADO) != 0 {
            if self.bssid != enlace.bssid {
                self.senal_punto = None;
            }
            self.bssid = enlace.bssid;
            self.aid = if enlace.asociado { enlace.aid } else { 0 };
            self.aplicar_modo();
        }
        if cambios & cambio::ERP != 0 {
            self.chip.pcu.ranura_corta = enlace.ranura_corta;
            if self.encendida {
                self.chip.espacios_entre_tramas();
            }
        }
        if cambios & cambio::EDCA != 0 {
            for (q, e) in enlace.edca.iter().enumerate() {
                self.chip.colas.poner_edca(q, e);
                if self.encendida {
                    self.chip.aplicar_cola(q);
                }
            }
        }
        if cambios & cambio::POTENCIA != 0 && enlace.potencia > 0 {
            self.potencia_pedida = Some(enlace.potencia);
            self.aplicar_potencia();
        }
        Ok(())
    }

    fn estacion(&mut self, estacion: &Estacion, _estado: EstadoEstacion) -> Result<(), Fallo> {
        let direccion = estacion.enlaces.first().map_or(estacion.mac, |e| e.mac);
        match self.estaciones.iter_mut().find(|e| e.id == estacion.id) {
            Some(e) => {
                e.mac = direccion;
                e.interfaz = estacion.interfaz;
            }
            None => self.estaciones.push(DeEstacion {
                id: estacion.id,
                interfaz: estacion.interfaz,
                mac: direccion,
                senal: 0,
                tasa_tx: None,
                tasa_rx: None,
                reintentos: 0,
                fallidas: 0,
                oida: Instante::ahora(),
            }),
        }
        Ok(())
    }

    fn quitar_estacion(&mut self, id: u16) -> Result<(), Fallo> {
        self.llaves.quitar_de_estacion(&mut self.chip, id);
        self.tx.tirar_de(id);
        self.estaciones.retain(|e| e.id != id);
        Ok(())
    }

    fn poner_clave(&mut self, clave: &Clave) -> Result<UsoClave, Fallo> {
        if !self.encendida {
            return Err(Fallo::nuevo(Causa::Suspendido, "la radio está apagada"));
        }
        let interfaz = self
            .interfaces
            .iter()
            .find(|i| i.id == clave.interfaz)
            .ok_or_else(|| Fallo::nuevo(Causa::Argumento, "la clave es de una interfaz que no está"))?;
        let (modo, propia) = (interfaz.modo, interfaz.mac);
        let otra = clave.estacion.and_then(|id| self.estaciones.iter().find(|e| e.id == id).map(|e| e.mac));
        self.llaves.poner(&mut self.chip, clave, modo, propia, otra)
    }

    fn quitar_clave(&mut self, interfaz: u8, estacion: Option<u16>, _enlace: u8, indice: u8) -> Result<(), Fallo> {
        self.llaves.quitar(&mut self.chip, interfaz, estacion, indice);
        Ok(())
    }

    fn medidas(&mut self, estacion: u16) -> Option<MedidasEstacion> {
        let e = self.estaciones.iter().find(|e| e.id == estacion)?;
        Some(MedidasEstacion {
            senal: e.senal,
            tasa_tx: e.tasa_tx,
            tasa_rx: e.tasa_rx,
            tx_reintentos: e.reintentos,
            tx_fallidas: e.fallidas,
            sin_actividad_ms: e.oida.transcurrido().como_ms().min(u64::from(u32::MAX)) as u32,
        })
    }

    fn vaciar(&mut self, _interfaz: u8, tirar: bool) {
        if !self.encendida {
            return;
        }
        if tirar {
            if let Err(f) = self.chip.dma_parar() {
                self.problema("parar el DMA", f);
            }
            self.tx.tirar();
            self.reanudar_trafico();
            return;
        }
        let desde = Instante::ahora();
        while !self.tx.quieto() && desde.transcurrido().como_ms() < 200 {
            self.recoger_envios();
            self.lanzar();
            espera::pausa_us(200);
        }
    }

    fn fijar_baliza(&mut self, _interfaz: u8, _enlace: u8, baliza: Option<&Baliza>) -> Result<(), Fallo> {
        let relojes = self.balizas.armado.fijar(baliza);
        if !self.encendida || !relojes {
            return Ok(());
        }
        if baliza.is_none() {
            self.chip.parar_balizas();
        }
        // Los relojes y la causa del aviso se ponen con el canal.
        let mhz = self.chip.banda_base.canal;
        self.sintonizar(mhz)
    }

    fn fijar_tim(&mut self, _interfaz: u8, aid: u16, hay: bool) -> Result<(), Fallo> {
        self.balizas.armado.tim(aid, hay);
        Ok(())
    }

    fn cambiar_canal(&mut self, interfaz: u8, _enlace: u8, _canal: &Canal, cuenta: u8, _callar: bool) -> Result<(), Fallo> {
        if self.balizas.armado.activa().is_some_and(|b| b.interfaz == interfaz) {
            self.balizas.armado.contar_cambio(cuenta);
            return Ok(());
        }
        // Como estación, el servicio cambia el contexto cuando toca.
        Err(Fallo::no_soportado("seguir por su cuenta un cambio de canal"))
    }

    fn filtrar(&mut self, filtro: &Filtro) -> Result<(), Fallo> {
        self.filtro = *filtro;
        self.aplicar_filtro();
        Ok(())
    }

    fn contadores(&self) -> Contadores {
        let t = &self.tx.cuentas;
        Contadores {
            tx_tramas: t.tramas,
            tx_bytes: t.bytes,
            tx_errores: t.errores,
            rx_perdidas: self.rx.desbordes,
            otros: alloc::vec![
                (String::from("tx reintentos"), t.reintentos),
                (String::from("sin acuse"), self.de_mac[0]),
                (String::from("RTS sin contestar"), self.de_mac[1]),
                (String::from("RTS contestados"), self.de_mac[2]),
                (String::from("FCS malos"), self.de_mac[3]),
                (String::from("balizas perdidas"), self.balizas.perdidas),
            ],
            ..self.contadores.clone()
        }
    }

    fn interruptor(&mut self) -> Interruptor {
        if self.ausente {
            return Interruptor::default();
        }
        if !self.encendida && self.chip.despertar_del_sueno().is_err() {
            return Interruptor::default();
        }
        let apagada = radio_cortada(&mut self.chip);
        if !self.encendida {
            self.chip.dormir();
        }
        Interruptor { apagada }
    }
}
