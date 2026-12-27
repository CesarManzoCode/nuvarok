//! Módulo de los Atheros AR9170 por USB (802.11a/b/g/n con firmware
//! `carl9170-1.fw`). El firmware lleva las colas, la CAM de claves y las tramas
//! tras la baliza; el equipo programa los registros del MAC y la radio por
//! órdenes. Fuentes: I-096.

#![no_std]
#![no_main]

extern crate alloc;

mod ahorro;
mod claves;
mod eeprom;
mod enlace;
mod envio;
mod firmware;
mod mac;
mod phy;
mod recepcion;
mod tablas;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use atheros_hal::baliza::Armado;
use atheros_hal::canal::CanalAth;
use atheros_hal::regulacion;
use biblioteca::interfaz::{Paquete, modo_espera, senales};
use biblioteca::manija::Temporizador;
use biblioteca::tiempo::{Duracion, Instante};
use controlador::familias::wifi::{
    AccionBa, Ahorro, Baliza, Banda, Canal, CanalChip, Capacidades, CapacidadesBanda, Cifrado, Clave, Combinacion, Contadores,
    ControladorWifi, Edca, Enlace, Envio, ErrorTx, Estacion, EstadoEstacion, Evento, Filtro, Formato, Interfaz,
    Interruptor, Mac, MedidasEstacion, Modo, Novedades, Region, Reparto, Tasa, Trama, UsoClave, Wifi, cambio, sabe,
};
use controlador::familias::{Comun, Reanudacion};
use controlador::firmware::Firmware;
use controlador::modulo::Diario;
use controlador::{Avisos, Causa, Contexto, Fallo, Regla, espera};

use claves::Claves;
use eeprom::Eeprom;
use enlace::{AVISO_CHIP, AVISO_RX, AVISO_TX, Transporte, orden, suceso};
use envio::{Agregado, Cuadro, Envios, Modulacion};
use firmware::{Ficha, puede};
use phy::Potencias;
use recepcion::{Admite, Oido, Recepcion};

const AVISO_RETIRO: u32 = 4;
const AVISO_RELOJ: u32 = 5;
const PASO_MS: u64 = 100;
/// Cada cuántos pasos se vuelve a medir el ruido.
const PASOS_RUIDO: u32 = 30;
const FIRMWARE: &str = "carl9170-1.fw";
/// Lo que el chip tarda en volver a su cargador.
const REARRANQUE_MS: u64 = 1_100;
/// Lo más que mide una baliza en la memoria del chip.
const BALIZA_MAXIMA: usize = 512 - 32;

const CANALES_2G: [u16; 14] =
    [2412, 2417, 2422, 2427, 2432, 2437, 2442, 2447, 2452, 2457, 2462, 2467, 2472, 2484];
const CANALES_5G: [u16; 25] = [
    5180, 5200, 5220, 5240, 5260, 5280, 5300, 5320, 5500, 5520, 5540, 5560, 5580, 5600, 5620, 5640, 5660, 5680, 5700,
    5745, 5765, 5785, 5805, 5825, 5170,
];

const fn r(v: u16, p: u16) -> Regla {
    Regla::usb(v, p)
}

controlador::modulo! {
    nombre: "ctl-wifi-carl9170",
    familia: Wifi,
    reglas: &[
        r(0x0cf3, 0x9170), // Atheros
        r(0x0cf3, 0x1001), // TG121N
        r(0x0cf3, 0x1002), // TP-Link TL-WN821N v2
        r(0x0cf3, 0x1010), // 3Com
        r(0x0cf3, 0x1011), // H3C
        r(0xcace, 0x0300), // Cace AirPcap NX
        r(0x07d1, 0x3c10), // D-Link DWA-160 A1
        r(0x07d1, 0x3a09), // D-Link DWA-160 A2
        r(0x07d1, 0x3a0f), // D-Link DWA-130 D
        r(0x0846, 0x9040), // Netgear WNA1000
        r(0x0846, 0x9010), // Netgear WNDA3100
        r(0x0846, 0x9001), // Netgear WN111 v2
        r(0x0ace, 0x1221), // ZyDAS
        r(0x1435, 0x0804), // Proxim
        r(0x1435, 0x0326), // WNC
        r(0x0586, 0x3417), // ZyXEL NWD271N
        r(0x0cde, 0x0023), // Z-Com UB81
        r(0x0cde, 0x0026), // Z-Com UB82
        r(0x0cde, 0x0027), // Sphairon
        r(0x083a, 0xf522), // Arcadyan
        r(0x2019, 0x5304), // Planex
        r(0x04bb, 0x093f), // I-O Data
        r(0x0409, 0x0249), // NEC
        r(0x0409, 0x02b4), // NEC
        r(0x057c, 0x8401), // AVM FRITZ!WLAN
        r(0x057c, 0x8402), // AVM FRITZ!WLAN 2,4 GHz
        r(0x1668, 0x1200), // Actiontec
        r(0x1b75, 0x9170), // AirLive
    ],
    firmware: &["carl9170-1.fw"],
    iniciar: iniciar,
}

struct Puesta {
    interfaz: Interfaz,
    /// El número de interfaz del firmware: 0 es la principal.
    vif: u8,
}

struct Conocida {
    id: u16,
    interfaz: u8,
    mac: Mac,
    densidad: u8,
    factor: u8,
    /// TID que se envían agregados.
    agrega: u8,
    senal: i8,
    tasa_tx: Option<Tasa>,
    tasa_rx: Option<Tasa>,
    fallidas: u64,
    oida: Instante,
}

struct Modulo {
    t: Transporte,
    firmware: Firmware,
    ficha: Ficha,
    eeprom: Eeprom,
    diario: Diario,
    avisos: Avisos,
    reloj: Temporizador,
    pasos: u32,

    envios: Envios,
    claves: Claves,
    balizas: Armado,
    recepcion: Recepcion,
    siesta: ahorro::Siesta,

    interfaces: Vec<Puesta>,
    estaciones: Vec<Conocida>,
    contextos: Vec<(u8, CanalAth)>,
    ligadas: Vec<(u8, u8)>,
    canal: Option<CanalAth>,
    potencias: Potencias,
    ruido: [i8; 3],
    bssid: Mac,
    ranura_corta: bool,
    basicas: u16,
    edca: [Edca; 4],
    filtro: Filtro,
    buscando: bool,
    region: Option<Region>,
    potencia_pedida: Option<i8>,
    antenas_tx: u8,
    rts: Option<u16>,
    /// Alguna clave quedó en el equipo: el chip no descifra.
    descifra_equipo: bool,
    eventos: Vec<Evento>,
    diferidas: Novedades,
    contadores: Contadores,
    encendida: bool,
    dormida_en: Option<CanalAth>,
    ultimo_problema: Option<String>,
}

/// El elemento `HT Capabilities`: 20 y 40 MHz, intervalo corto en 40 y las
/// cadenas que tenga.
fn elemento_ht(cadenas_rx: u8, cadenas_tx: u8) -> [u8; 26] {
    let mut e = [0u8; 26];
    // A-MSDU larga, 40 MHz, intervalo corto, CCK en 40 y sin ahorro SM.
    let capacidades: u16 = 0x0800 | 0x0002 | 0x0040 | 0x1000 | 0x000c;
    e[..2].copy_from_slice(&capacidades.to_le_bytes());
    // Agregados de hasta 64K y 8 µs entre MPDU.
    e[2] = 3 | 6 << 2;
    e[3] = 0xff;
    if cadenas_rx.count_ones() > 1 {
        e[4] = 0xff;
    }
    // MCS 32 (40 MHz duplicado).
    e[7] = 0x01;
    e[13..15].copy_from_slice(&300u16.to_le_bytes());
    e[15] = 0x01;
    if cadenas_rx.count_ones() != cadenas_tx.count_ones() {
        e[15] |= 0x02 | (cadenas_tx.count_ones().saturating_sub(1) as u8) << 2;
    }
    e
}

fn capacidades(e: &Eeprom, ficha: &Ficha) -> Capacidades {
    let ht = Some(elemento_ht(e.cadenas_rx(), e.cadenas_tx()));
    let banda = |b: Banda, canales: &[u16], tasas: u16| CapacidadesBanda {
        banda: b,
        canales: canales.iter().map(|&mhz| CanalChip { mhz, potencia_max: 30, limites: 0 }).collect(),
        tasas,
        ht,
        vht: None,
        he: None,
        he_6ghz: None,
        eht: None,
    };
    let mut bandas = Vec::new();
    if e.tiene_2g() {
        bandas.push(banda(Banda::G2, &CANALES_2G, 0x0fff));
    }
    if e.tiene_5g() {
        bandas.push(banda(Banda::G5, &CANALES_5G[..24], 0x0ff0));
    }
    let pais = regulacion::pais(e.dominio());
    // Punto de acceso solo si el firmware guarda los grupos hasta la baliza.
    let punto = ficha.capacidades & puede::GRUPOS_TRAS_BALIZA != 0;
    let mut combinaciones = vec![Combinacion { estaciones: 1, puntos: 0, total: 1, canales: 1 }];
    let mut sabe_hacer = sabe::MONITOR | sabe::INYECTAR | sabe::FUERA_DE_CANAL;
    if punto {
        sabe_hacer |= sabe::PUNTO_ACCESO | sabe::CAMBIO_CANAL;
        if ficha.interfaces >= 2 {
            combinaciones.push(Combinacion { estaciones: 1, puntos: 1, total: 2, canales: 1 });
        }
    }
    let cifrados = if ficha.capacidades & puede::CLAVES != 0 {
        vec![Cifrado::Wep40, Cifrado::Wep104, Cifrado::Tkip, Cifrado::Ccmp128]
    } else {
        Vec::new()
    };
    Capacidades {
        reparto: Reparto::Equipo,
        sabe: sabe_hacer,
        bandas,
        cifrados,
        combinaciones,
        antenas_tx: e.cadenas_tx(),
        antenas_rx: e.cadenas_rx(),
        ventana_rx: 64,
        ventana_tx: 64,
        mtu_maximo: 2304,
        max_estaciones: 63,
        pais: (pais != *b"00").then_some(pais),
        ..Capacidades::default()
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorWifi>, Fallo> {
    let Contexto { aparato, avisos, mut diario, firmware, .. } = contexto;
    let usb = aparato.usb()?;
    if let Err(f) = usb.avisar_retiro(&avisos, AVISO_RETIRO) {
        diario.avisar(format!("no se sabrá enseguida si se desenchufa: {}", f));
    }
    let mut t = Transporte::nuevo(usb, avisos.duplicar()?)?;
    let imagen = firmware.leer(FIRMWARE)?;
    let ficha = firmware::leer(&imagen)?;
    t.subir(&imagen, &ficha)?;
    let eeprom = Eeprom::leer(&mut t)?;
    diario.anotar(format!(
        "AR9170, {} antenas de envío y {} de recepción, MAC {:02x?}",
        eeprom.cadenas_tx().count_ones(),
        eeprom.cadenas_rx().count_ones(),
        eeprom.mac()
    ));
    let reloj = Temporizador::crear().map_err(|e| Fallo::sistema("crear el temporizador", e))?;
    let envios = Envios::nuevos(ficha.bloques, ficha.largo_bloque);
    let antenas_tx = eeprom.cadenas_tx();
    Ok(Box::new(Modulo {
        t,
        firmware,
        ficha,
        eeprom,
        diario,
        avisos,
        reloj,
        pasos: 0,
        envios,
        claves: Claves::default(),
        balizas: Armado::default(),
        recepcion: Recepcion::default(),
        siesta: ahorro::Siesta::default(),
        interfaces: Vec::new(),
        estaciones: Vec::new(),
        contextos: Vec::new(),
        ligadas: Vec::new(),
        canal: None,
        potencias: Potencias::default(),
        ruido: [-95; 3],
        bssid: [0; 6],
        ranura_corta: true,
        basicas: 0,
        edca: Edca::POR_OMISION,
        filtro: Filtro::default(),
        buscando: false,
        region: None,
        potencia_pedida: None,
        antenas_tx,
        rts: None,
        descifra_equipo: false,
        eventos: Vec::new(),
        diferidas: Novedades::default(),
        contadores: Contadores::default(),
        encendida: false,
        dormida_en: None,
        ultimo_problema: None,
    }))
}

impl Modulo {
    fn problema(&mut self, que: &str, f: Fallo) {
        let texto = format!("{}: {}", que, f.texto);
        if self.ultimo_problema.as_ref() != Some(&texto) {
            self.diario.avisar(texto.clone());
            self.ultimo_problema = Some(texto);
        }
    }

    fn anotar_si_falla(&mut self, que: &str, r: Result<(), Fallo>) {
        if let Err(f) = r {
            self.problema(que, f);
        }
    }

    fn punto(&self) -> Option<&Puesta> {
        self.interfaces.iter().find(|p| p.interfaz.modo == Modo::PuntoAcceso)
    }

    fn monitor(&self) -> bool {
        self.interfaces.iter().any(|p| p.interfaz.modo == Modo::Monitor)
    }

    /// El límite de potencia del canal puesto, en medios dBm.
    fn limite(&self) -> u8 {
        let mhz = self.canal.map_or(0, |c| c.mhz);
        regulacion::limite_de_canal(self.region.as_ref(), mhz, self.potencia_pedida)
    }

    fn dos_cadenas(&self) -> bool {
        self.antenas_tx.count_ones() > 1
    }

    fn modulacion(&self) -> Modulacion {
        Modulacion {
            es_5g: self.canal.is_some_and(|c| c.es_5g()),
            potencias: self.potencias,
            limite: self.limite(),
            dos_cadenas: self.dos_cadenas(),
        }
    }

    /// La potencia de los acuses y demás tramas que el chip arma solo.
    fn aplicar_potencia(&mut self) -> Result<(), Fallo> {
        let Some(c) = self.canal else { return Ok(()) };
        let base = if c.es_5g() { self.potencias.ofdm_5g[0] } else { self.potencias.ofdm[0] };
        let dos = self.dos_cadenas();
        let potencia = base.min(self.limite());
        mac::potencia(&mut self.t, potencia, dos)
    }

    /// Reparte los números de interfaz del firmware (0 la principal) y le dice
    /// al MAC el modo y las direcciones.
    fn aplicar_modo(&mut self) -> Result<(), Fallo> {
        let principal = self
            .interfaces
            .iter()
            .position(|p| p.interfaz.modo == Modo::PuntoAcceso)
            .or_else(|| self.interfaces.iter().position(|p| p.interfaz.modo == Modo::Estacion));
        let mut siguiente = 1;
        for (i, p) in self.interfaces.iter_mut().enumerate() {
            if Some(i) == principal {
                p.vif = 0;
            } else if p.interfaz.modo != Modo::Monitor {
                p.vif = siguiente;
                siguiente += 1;
            }
        }
        if !self.encendida {
            return Ok(());
        }
        let punto = self.punto().is_some();
        let propia = principal.and_then(|i| self.interfaces.get(i)).map_or_else(|| self.eeprom.mac(), |p| p.interfaz.mac);
        let bssid = if punto { propia } else { self.bssid };
        let escucha = self.monitor() || self.filtro.ajenas;
        let modo = mac::Modo { punto, mac: propia, bssid, descifrado_equipo: self.descifra_equipo, escucha };
        mac::modo(&mut self.t, &modo)?;
        let otras: Vec<(u8, Mac)> = self
            .interfaces
            .iter()
            .filter(|p| p.vif != 0 && p.interfaz.modo != Modo::Monitor)
            .map(|p| (p.vif, p.interfaz.mac))
            .collect();
        for (vif, mac) in otras {
            mac::otra_direccion(&mut self.t, vif, &mac)?;
        }
        self.aplicar_filtro()
    }

    fn aplicar_filtro(&mut self) -> Result<(), Fallo> {
        if !self.encendida || self.ficha.capacidades & puede::FILTRO == 0 {
            return Ok(());
        }
        // Cada bit puesto descarta: mal, de otro, sin descifrar, control, PS-Poll.
        let mut f = 0u32;
        if !self.filtro.fcs_mal {
            f |= 0x01;
        }
        if !self.filtro.ajenas && !self.monitor() {
            f |= 0x02 | 0x04;
        }
        if !self.filtro.control && !self.monitor() {
            f |= 0x08;
        }
        if self.punto().is_none() && !self.monitor() {
            f |= 0x10;
        }
        self.t.ordenar(orden::FILTRO, &f.to_le_bytes(), 0).map(|_| ())
    }

    fn leer_ruido(&mut self) {
        match phy::ruido(&mut self.t) {
            Ok(r) => self.ruido = [r; 3],
            Err(f) => self.problema("medir el ruido", f),
        }
    }

    /// Pone la radio en `canal`; si no calibra, lo intenta otras dos veces.
    fn sintonizar(&mut self, canal: CanalAth) -> Result<(), Fallo> {
        let radar = self.region.as_ref().map_or(0, |r| r.radar);
        self.potencias = phy::potencias(&self.eeprom, canal, radar);
        mac::ranura(&mut self.t, self.ranura_corta, canal.es_5g())?;
        let mut bien = false;
        for _ in 0..3 {
            if phy::sintonizar(&mut self.t, &self.eeprom, &self.ficha, canal, &self.potencias)? {
                bien = true;
                break;
            }
        }
        if !bien {
            return Err(Fallo::protocolo(format!("la radio no calibró en {} MHz", canal.mhz)));
        }
        self.canal = Some(canal);
        mac::tasas_de_control(&mut self.t, canal.es_5g(), canal.ht, canal.es_40())?;
        mac::tasas_basicas(&mut self.t, self.basicas, canal.es_5g())?;
        self.aplicar_potencia()?;
        self.leer_ruido();
        Ok(())
    }

    /// El MAC, la CAM y la recepción desde cero, con lo que hubiera puesto.
    fn prender(&mut self, canal: CanalAth) -> Result<(), Fallo> {
        let r = self.prender_pasos(canal);
        if r.is_err() {
            self.encendida = false;
        }
        r
    }

    fn prender_pasos(&mut self, canal: CanalAth) -> Result<(), Fallo> {
        self.t.llenar()?;
        mac::iniciar(&mut self.t)?;
        mac::colas(&mut self.t, &self.edca)?;
        claves::limpiar(&mut self.t)?;
        self.claves.reponer(&mut self.t)?;
        self.encendida = true;
        mac::grupos_todos(&mut self.t)?;
        self.sintonizar(canal)?;
        self.aplicar_modo()?;
        self.t.escribir(&[(mac::DMA_TRIGGER, mac::DMA_RX)])?;
        self.programar_balizas()?;
        self.programar_reloj();
        Ok(())
    }

    fn apagar_radio(&mut self) {
        if !self.encendida {
            return;
        }
        self.radio_despierta();
        self.encendida = false;
        self.siesta.olvidar();
        let _ = self.reloj.cancelar();
        self.avisos.cancelar(AVISO_RELOJ);
        if !self.t.ausente {
            let r = mac::balizas(&mut self.t, None);
            self.anotar_si_falla("apagar las balizas", r);
            let r = self.t.escribir(&[(mac::DMA_TRIGGER, 0)]);
            self.anotar_si_falla("parar la recepción", r);
        }
        self.envios.tirar();
    }

    fn programar_reloj(&mut self) {
        let plazo = Instante::ahora().mas(Duracion::desde_ms(PASO_MS)).plazo();
        if self.reloj.armar(plazo, 5_000_000).is_ok()
            && let Err(f) = self.avisos.observar(AVISO_RELOJ, self.reloj.manija(), senales::VENCIDO, modo_espera::UNA_VEZ)
        {
            self.problema("observar el temporizador", f);
        }
    }

    /// Devuelve el chip a su cargador y sube el firmware otra vez.
    fn arrancar_chip(&mut self) -> Result<(), Fallo> {
        self.t.rearrancar_chip();
        self.t.parar();
        espera::pausa_ms(REARRANQUE_MS);
        let imagen = self.firmware.leer(FIRMWARE)?;
        self.ficha = firmware::leer(&imagen)?;
        self.t.subir(&imagen, &self.ficha)
    }

    fn rearrancar(&mut self, motivo: &str) {
        self.diario.avisar(format!("reinicio del chip: {}", motivo));
        let canal = self.canal.filter(|_| self.encendida);
        self.envios.tirar();
        self.encendida = false;
        self.siesta.olvidar();
        let r = self.arrancar_chip().and_then(|()| match canal {
            Some(c) => self.prender(c),
            None => Ok(()),
        });
        match r {
            Ok(()) => self.eventos.push(Evento::Rearrancado { motivo: String::from(motivo) }),
            Err(f) => self.problema("volver a arrancar el chip", f),
        }
    }

    fn canal_pedido(&self) -> Option<CanalAth> {
        let es_punto = |l: &&(u8, u8)| self.punto().is_some_and(|p| p.interfaz.id == l.0);
        let ligada = self.ligadas.iter().find(es_punto).or_else(|| self.ligadas.last())?;
        self.contextos.iter().find(|c| c.0 == ligada.1).map(|c| c.1)
    }

    fn seguir_contexto(&mut self) -> Result<(), Fallo> {
        match self.canal_pedido() {
            Some(c) if self.encendida && self.canal != Some(c) => {
                // Lo pendiente sale en el canal viejo o no sale.
                self.envios.tirar();
                self.radio_despierta();
                self.sintonizar(c)
            }
            _ => Ok(()),
        }
    }

    fn programar_balizas(&mut self) -> Result<(), Fallo> {
        let puesta = self.balizas.activa().map(|b| (b.intervalo, b.dtim));
        if !self.encendida {
            return Ok(());
        }
        mac::balizas(&mut self.t, puesta)?;
        // La primera tiene que estar en la memoria antes del primer TBTT.
        if puesta.is_some() {
            self.mandar_baliza()?;
        }
        // Sin punto de acceso, los relojes pueden ser los de una estación.
        self.relojes_de_sueno()
    }

    /// Escribe la baliza de este TBTT en la memoria del chip y la entrega.
    fn mandar_baliza(&mut self) -> Result<(), Fallo> {
        let Some(interfaz) = self.balizas.activa().map(|b| b.interfaz) else { return Ok(()) };
        let Some(vif) = self.interfaces.iter().find(|p| p.interfaz.id == interfaz).map(|p| p.vif) else { return Ok(()) };
        let grupos = self.envios.hay_grupos();
        let Some(lista) = self.balizas.siguiente(grupos) else { return Ok(()) };
        let desplazamiento = usize::from(vif) * BALIZA_MAXIMA;
        let largo = (lista.trama.len() + 4).next_multiple_of(4);
        if largo > BALIZA_MAXIMA || desplazamiento + largo > self.ficha.baliza_largo {
            return Err(Fallo::no_soportado("una baliza tan larga"));
        }
        let direccion = self.ficha.baliza_direccion.saturating_add(desplazamiento as u32);
        let es_5g = self.canal.is_some_and(|c| c.es_5g());
        let base = if es_5g { self.potencias.ofdm_5g[0] } else { self.potencias.cck[0] };
        let potencia = base.min(self.limite());
        let mut pares = Vec::from(mac::modulacion_de_baliza(es_5g, potencia, self.dos_cadenas(), lista.trama.len() + 4));
        for (i, trozo) in lista.trama.chunks(4).enumerate() {
            let mut p = [0u8; 4];
            p[..trozo.len()].copy_from_slice(trozo);
            pares.push((direccion.saturating_add(4 * i as u32), u32::from_le_bytes(p)));
        }
        self.t.escribir(&pares)?;
        // Modo 1: entrega también los grupos guardados.
        self.baliza_al_firmware(vif, 1, direccion, lista.trama.len() + 4)?;
        if lista.cambiar {
            self.eventos.push(Evento::CuentaCumplida { interfaz, enlace: 0 });
        }
        Ok(())
    }

    fn baliza_al_firmware(&mut self, vif: u8, modo: u32, direccion: u32, largo: usize) -> Result<(), Fallo> {
        let mut d = Vec::with_capacity(16);
        for v in [u32::from(vif), modo, direccion, largo as u32] {
            d.extend_from_slice(&v.to_le_bytes());
        }
        self.t.ordenar(orden::BALIZA, &d, 0).map(|_| ())
    }

    fn recibir(&mut self, d: &[u8], n: &mut Novedades) {
        let Some(canal) = self.canal else { return };
        let monitor = self.monitor();
        let admite = Admite { fcs_mal: self.filtro.fcs_mal, ajenas: monitor || self.filtro.ajenas };
        let oido = Oido { mhz: canal.mhz, ruido: self.ruido, buscando: self.buscando };
        let Some(mut t) = self.recepcion.abrir(d, admite, &oido) else {
            self.contadores.rx_errores = self.contadores.rx_errores.wrapping_add(1);
            return;
        };
        self.envios.ver_ba(&t.datos);
        self.destinar(&mut t);
        self.ver_baliza(&t.datos);
        self.contadores.rx_tramas = self.contadores.rx_tramas.wrapping_add(1);
        self.contadores.rx_bytes = self.contadores.rx_bytes.wrapping_add(t.datos.len() as u64);
        n.tramas.push(t);
    }

    /// De qué estación viene y para qué interfaz es.
    fn destinar(&mut self, t: &mut Trama) {
        let direccion = |desde: usize| -> Option<Mac> { t.datos.get(desde..desde + 6)?.try_into().ok() };
        let (a1, a2) = (direccion(4), direccion(10));
        if let Some(e) = a2.and_then(|a| self.estaciones.iter_mut().find(|e| e.mac == a)) {
            (t.estacion, t.interfaz) = (Some(e.id), Some(e.interfaz));
            e.oida = Instante::ahora();
            e.tasa_rx = t.tasa.or(e.tasa_rx);
            if t.senal != 0 {
                e.senal = if e.senal == 0 { t.senal } else { ((i16::from(e.senal) * 7 + i16::from(t.senal)) / 8) as i8 };
            }
        }
        if t.interfaz.is_none() {
            t.interfaz = self
                .interfaces
                .iter()
                .find(|p| Some(p.interfaz.mac) == a1 && p.interfaz.modo != Modo::Monitor)
                .map(|p| p.interfaz.id);
        }
        if self.monitor() && self.interfaces.iter().all(|p| p.interfaz.modo == Modo::Monitor) {
            t.interfaz = self.interfaces.first().map(|p| p.interfaz.id);
        }
    }

    /// Atiende los avisos del chip y las tramas que hayan llegado.
    fn procesar(&mut self, n: &mut Novedades) {
        // Lo que se ordena al atender un aviso puede dejar llegar más.
        for _ in 0..256 {
            if let Some(s) = self.t.sucesos.pop_front() {
                match s.codigo {
                    suceso::PRETBTT => {
                        if self.encendida {
                            self.siesta.estado_del_firmware(&s.datos);
                            let r = self.mandar_baliza();
                            self.anotar_si_falla("mandar la baliza", r);
                        }
                    }
                    suceso::ENVIOS => {
                        let largo = 2 * usize::from(s.extra);
                        let pares = s.datos.get(..largo.min(s.datos.len())).unwrap_or(&[]);
                        let antes = n.enviadas.len();
                        let r = self.envios.estados(&mut self.t, pares, n);
                        self.anotar_si_falla("seguir enviando", r);
                        self.seguir_estaciones(n.enviadas.get(antes..).unwrap_or(&[]));
                        self.tras_los_envios();
                    }
                    suceso::PERRO => self.rearrancar("el perro guardián del firmware saltó"),
                    // Un arranque que nadie pidió: el firmware se reinició solo.
                    suceso::ARRANCADO => self.rearrancar("el firmware volvió a empezar"),
                    suceso::TEXTO => {
                        let texto = String::from_utf8_lossy(&s.datos).into_owned();
                        self.diario.anotar(format!("firmware: {}", texto));
                    }
                    suceso::RADAR => self.diario.avisar(String::from("el firmware dice haber oído un radar")),
                    _ => {}
                }
            } else if let Some(d) = self.t.tramas.pop_front() {
                if self.encendida {
                    self.recibir(&d, n);
                }
            } else {
                break;
            }
        }
    }

    fn seguir_estaciones(&mut self, enviadas: &[controlador::familias::wifi::Enviada]) {
        for e in enviadas {
            if let Some(c) = e.estacion.and_then(|id| self.estaciones.iter_mut().find(|c| c.id == id)) {
                c.tasa_tx = e.tasa.or(c.tasa_tx);
                if !e.acusada {
                    c.fallidas = c.fallidas.wrapping_add(1);
                }
            }
        }
    }

    fn tic(&mut self, n: &mut Novedades) {
        // Por si un aviso de transferencia se perdió.
        self.t.atender_rx();
        self.t.atender_chip();
        self.t.atender_tx();
        match self.envios.vencer(&mut self.t, n) {
            Ok(false) => {}
            Ok(true) => self.rearrancar("una cola de envío se atascó"),
            Err(f) => self.problema("seguir enviando", f),
        }
        self.pasos = self.pasos.wrapping_add(1);
        if self.pasos % PASOS_RUIDO == 0 && self.encendida {
            self.leer_ruido();
        }
        self.procesar(n);
        if self.encendida {
            self.programar_reloj();
        }
    }

    /// Guarda lo que salió mientras no se le podía contestar al servicio.
    fn diferir(&mut self, mut n: Novedades) {
        self.diferidas.tramas.append(&mut n.tramas);
        self.diferidas.enviadas.append(&mut n.enviadas);
        self.diferidas.eventos.append(&mut n.eventos);
        self.diferidas.hay_lugar |= n.hay_lugar;
    }

    fn entregar(&mut self, ahora: Novedades) -> Novedades {
        self.diferir(ahora);
        let mut n = core::mem::take(&mut self.diferidas);
        n.enviadas.append(&mut self.envios.informes());
        n.eventos.append(&mut self.eventos);
        n
    }

    fn canal_inicial(&self) -> Result<CanalAth, Fallo> {
        let mhz = if self.eeprom.tiene_2g() { 2412 } else { 5180 };
        let canal = Canal::de_20(mhz).ok_or_else(|| Fallo::no_soportado("el primer canal de la tarjeta"))?;
        CanalAth::de(&canal)
    }

    fn sacar_estacion(&mut self, id: u16) {
        self.envios.tirar_de(id);
        let r = self.claves.quitar_de_estacion(&mut self.t, id);
        self.anotar_si_falla("quitar las claves", r);
        self.estaciones.retain(|e| e.id != id);
    }
}

impl Comun for Modulo {
    fn describir(&self) -> String {
        let canal = self.canal.filter(|_| self.encendida).map_or_else(|| String::from("apagada"), |c| format!("{} MHz", c.mhz));
        format!("Atheros AR9170 por USB, {}", canal)
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.t.ausente
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        let estaba = self.canal.filter(|_| self.encendida);
        if estaba.is_some() {
            self.apagar_radio();
            self.dormida_en = estaba;
            notas.push(String::from("radio apagada"));
        }
        self.t.parar();
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        // Al despertar, el firmware se deja morir y vuelve el cargador.
        espera::pausa_ms(REARRANQUE_MS);
        let imagen = self.firmware.leer(FIRMWARE)?;
        self.t.subir(&imagen, &self.ficha)?;
        let mut notas = Vec::from([String::from("firmware subido otra vez")]);
        if let Some(c) = self.dormida_en.take() {
            let canal = self.canal_pedido().unwrap_or(c);
            self.prender(canal)?;
            notas.push(format!("radio encendida otra vez en {} MHz", canal.mhz));
        }
        Ok(Reanudacion { retomado: true, perdidas: 0, notas })
    }
}

impl Drop for Modulo {
    fn drop(&mut self) {
        self.apagar_radio();
        // Sin rearrancar, el firmware sigue y no se puede volver a tomar.
        self.t.rearrancar_chip();
        self.t.parar();
    }
}

impl ControladorWifi for Modulo {
    fn chip(&self) -> String {
        String::from("AR9170, firmware carl9170")
    }

    fn mac(&self) -> Mac {
        self.eeprom.mac()
    }

    fn capacidades(&self) -> Capacidades {
        capacidades(&self.eeprom, &self.ficha)
    }

    fn encender(&mut self) -> Result<(), Fallo> {
        if self.encendida {
            return Ok(());
        }
        let canal = self.canal_inicial()?;
        self.prender(canal)
    }

    fn apagar(&mut self) -> Result<(), Fallo> {
        for id in self.estaciones.iter().map(|e| e.id).collect::<Vec<_>>() {
            self.sacar_estacion(id);
        }
        for id in self.interfaces.iter().map(|p| p.interfaz.id).collect::<Vec<_>>() {
            let r = self.quitar_interfaz(id);
            self.anotar_si_falla("quitar una interfaz", r);
        }
        self.apagar_radio();
        self.contextos.clear();
        self.ligadas.clear();
        self.bssid = [0; 6];
        self.descifra_equipo = false;
        Ok(())
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Novedades {
        let mut n = Novedades::default();
        match numero {
            AVISO_RX => {
                self.t.atender_rx();
                self.procesar(&mut n);
            }
            AVISO_CHIP => {
                self.t.atender_chip();
                self.procesar(&mut n);
            }
            AVISO_TX => {
                self.t.atender_tx();
                self.procesar(&mut n);
            }
            AVISO_RELOJ => {
                if self.encendida && !self.t.ausente {
                    self.tic(&mut n);
                }
            }
            AVISO_RETIRO => {
                let desenchufado = self.t.usb.ausente();
                self.t.ausente |= desenchufado;
            }
            _ => {}
        }
        self.entregar(n)
    }

    fn revisar(&mut self) -> Novedades {
        let mut n = Novedades::default();
        if self.t.ausente {
            self.encendida = false;
        } else {
            self.procesar(&mut n);
        }
        self.entregar(n)
    }

    fn transmitir(&mut self, envio: &Envio<'_>) -> Result<(), ErrorTx> {
        if self.t.ausente {
            return Err(ErrorTx::Ausente);
        }
        if !self.encendida {
            return Err(ErrorTx::Suspendido);
        }
        if envio.formato != Formato::Dot11 {
            return Err(ErrorTx::NoSoportado);
        }
        let p = self.interfaces.iter().find(|p| p.interfaz.id == envio.interfaz).ok_or(ErrorTx::Desconocida)?;
        let vif = p.vif;
        let cifrado = match envio.clave {
            Some((indice, pareja)) => Some(
                self.claves.para_enviar(envio.interfaz, envio.estacion, indice, pareja).ok_or(ErrorTx::Desconocida)?,
            ),
            None => None,
        };
        let agregado = envio.tid.filter(|_| envio.agregable).and_then(|tid| {
            let e = self.estaciones.iter().find(|e| Some(e.id) == envio.estacion)?;
            (tid < 8 && e.agrega & 1 << tid != 0).then_some(Agregado { densidad: e.densidad, factor: e.factor })
        });
        let rts = self.rts.is_some_and(|u| envio.datos.len() > usize::from(u));
        let cuadro = Cuadro { envio, vif, cifrado, agregado, rts, cts: false };
        let m = self.modulacion();
        self.despertar_para_enviar();
        self.envios.mandar(&mut self.t, &cuadro, &m)
    }

    fn poner_interfaz(&mut self, interfaz: &Interfaz) -> Result<(), Fallo> {
        if interfaz.multienlace {
            return Err(Fallo::no_soportado("varios enlaces"));
        }
        self.interfaces.retain(|p| p.interfaz.id != interfaz.id);
        let con_direccion = self.interfaces.iter().filter(|p| p.interfaz.modo != Modo::Monitor).count();
        if interfaz.modo != Modo::Monitor && con_direccion >= usize::from(self.ficha.interfaces).min(2) {
            return Err(Fallo::nuevo(Causa::Lleno, "el chip no admite otra interfaz"));
        }
        if interfaz.modo == Modo::PuntoAcceso && self.ficha.capacidades & puede::GRUPOS_TRAS_BALIZA == 0 {
            return Err(Fallo::no_soportado("el punto de acceso con este firmware"));
        }
        self.radio_despierta();
        self.interfaces.push(Puesta { interfaz: *interfaz, vif: 0 });
        self.aplicar_modo()?;
        self.relojes_de_sueno()
    }

    fn quitar_interfaz(&mut self, id: u8) -> Result<(), Fallo> {
        let suyas: Vec<u16> = self.estaciones.iter().filter(|e| e.interfaz == id).map(|e| e.id).collect();
        for e in suyas {
            self.sacar_estacion(e);
        }
        self.radio_despierta();
        let r = self.claves.quitar_de_interfaz(&mut self.t, id);
        self.anotar_si_falla("quitar las claves", r);
        if self.balizas.activa().is_some_and(|b| b.interfaz == id) {
            self.balizas.fijar(None);
            if self.encendida {
                let vif = self.interfaces.iter().find(|p| p.interfaz.id == id).map_or(0, |p| p.vif);
                // Modo 0: descarta los grupos que esperaban.
                let r = mac::balizas(&mut self.t, None).and_then(|()| self.baliza_al_firmware(vif, 0, 0, 0));
                self.anotar_si_falla("apagar las balizas", r);
            }
        }
        self.interfaces.retain(|p| p.interfaz.id != id);
        self.ligadas.retain(|l| l.0 != id);
        if self.interfaces.iter().all(|p| p.interfaz.modo != Modo::Estacion) {
            self.bssid = [0; 6];
            self.siesta.enlace(false, 0, 0, 0);
        }
        self.aplicar_modo()?;
        self.relojes_de_sueno()
    }

    fn poner_contexto(&mut self, id: u8, canal: &Canal) -> Result<(), Fallo> {
        let c = CanalAth::de(canal)?;
        match self.contextos.iter_mut().find(|x| x.0 == id) {
            Some(x) => x.1 = c,
            None => self.contextos.push((id, c)),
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
        self.region = Some(region.clone());
        if let Some(c) = self.canal {
            self.potencias = phy::potencias(&self.eeprom, c, region.radar);
        }
        if self.encendida { self.aplicar_potencia() } else { Ok(()) }
    }

    fn fijar_potencia(&mut self, _interfaz: u8, dbm: i8) -> Result<(), Fallo> {
        self.potencia_pedida = Some(dbm);
        if self.encendida { self.aplicar_potencia() } else { Ok(()) }
    }

    fn fijar_antenas(&mut self, tx: u8, rx: u8) -> Result<(), Fallo> {
        let tx = tx & self.eeprom.cadenas_tx();
        if tx == 0 {
            return Err(Fallo::nuevo(Causa::Argumento, "la tarjeta no tiene esas antenas"));
        }
        if rx & self.eeprom.cadenas_rx() != self.eeprom.cadenas_rx() {
            return Err(Fallo::no_soportado("apagar antenas de recepción"));
        }
        self.antenas_tx = tx;
        if self.encendida { self.aplicar_potencia() } else { Ok(()) }
    }

    fn fijar_umbrales(&mut self, rts: Option<u16>, fragmentar: Option<u16>) -> Result<(), Fallo> {
        if fragmentar.is_some() {
            return Err(Fallo::no_soportado("fragmentar al enviar"));
        }
        self.rts = rts;
        Ok(())
    }

    fn tsf(&mut self, _interfaz: u8) -> Option<u64> {
        if !self.encendida {
            return None;
        }
        let v = self.t.ordenar(orden::TSF, &[], 8).ok()?;
        Some(u64::from_le_bytes(v.try_into().ok()?))
    }

    fn recorriendo(&mut self, _interfaz: u8, si: bool) {
        self.buscando = si;
        self.radio_fuera(si);
    }

    fn ahorro(&mut self, _interfaz: u8, como: &Ahorro) -> Result<(), Fallo> {
        self.configurar_ahorro(como)
    }

    fn configurar_enlace(&mut self, interfaz: u8, enlace: &Enlace, cambios: u32) -> Result<(), Fallo> {
        let es_estacion = self.interfaces.iter().any(|p| p.interfaz.id == interfaz && p.interfaz.modo == Modo::Estacion);
        if es_estacion {
            self.siesta.enlace(enlace.asociado, enlace.aid, enlace.intervalo, enlace.dtim);
        }
        if es_estacion && cambios & (cambio::BSSID | cambio::ASOCIADO) != 0 {
            self.radio_despierta();
            self.bssid = enlace.bssid;
            self.aplicar_modo()?;
            self.relojes_de_sueno()?;
        }
        if cambios & cambio::ERP != 0 {
            self.ranura_corta = enlace.ranura_corta;
        }
        if cambios & cambio::TASAS != 0 {
            self.basicas = enlace.tasas_basicas;
        }
        if cambios & cambio::EDCA != 0 {
            self.edca = enlace.edca;
        }
        if cambios & cambio::POTENCIA != 0 && enlace.potencia > 0 {
            self.potencia_pedida = Some(enlace.potencia);
        }
        if !self.encendida {
            return Ok(());
        }
        let es_5g = self.canal.is_some_and(|c| c.es_5g());
        if cambios & cambio::ERP != 0 {
            mac::ranura(&mut self.t, self.ranura_corta, es_5g)?;
        }
        if cambios & cambio::TASAS != 0 {
            mac::tasas_basicas(&mut self.t, self.basicas, es_5g)?;
        }
        if cambios & cambio::EDCA != 0 {
            mac::colas(&mut self.t, &self.edca)?;
        }
        if cambios & cambio::POTENCIA != 0 {
            self.aplicar_potencia()?;
        }
        Ok(())
    }

    fn estacion(&mut self, estacion: &Estacion, _estado: EstadoEstacion) -> Result<(), Fallo> {
        if !self.interfaces.iter().any(|p| p.interfaz.id == estacion.interfaz) {
            return Err(Fallo::nuevo(Causa::Argumento, "la estación es de una interfaz que no está"));
        }
        let enlace = estacion.enlaces.first();
        let mac = enlace.map_or(estacion.mac, |e| e.mac);
        let (densidad, factor) = enlace.and_then(|e| e.ht).map_or((0, 0), |h| (h[2] >> 2 & 7, h[2] & 3));
        match self.estaciones.iter_mut().find(|e| e.id == estacion.id) {
            Some(e) => {
                (e.interfaz, e.mac, e.densidad, e.factor) = (estacion.interfaz, mac, densidad, factor);
            }
            None => self.estaciones.push(Conocida {
                id: estacion.id,
                interfaz: estacion.interfaz,
                mac,
                densidad,
                factor,
                agrega: 0,
                senal: 0,
                tasa_tx: None,
                tasa_rx: None,
                fallidas: 0,
                oida: Instante::ahora(),
            }),
        }
        Ok(())
    }

    fn quitar_estacion(&mut self, id: u16) -> Result<(), Fallo> {
        self.sacar_estacion(id);
        Ok(())
    }

    fn poner_clave(&mut self, clave: &Clave) -> Result<UsoClave, Fallo> {
        if !self.encendida {
            return Err(Fallo::nuevo(Causa::Suspendido, "la radio está apagada"));
        }
        if self.ficha.capacidades & puede::CLAVES == 0 {
            return Err(Fallo::no_soportado("claves con este firmware"));
        }
        let p = self
            .interfaces
            .iter()
            .find(|p| p.interfaz.id == clave.interfaz)
            .ok_or_else(|| Fallo::nuevo(Causa::Argumento, "la clave es de una interfaz que no está"))?;
        let (vif, modo) = (p.vif, p.interfaz.modo);
        // El chip solo busca bien las claves de la interfaz principal; en las
        // demás, todo el descifrado pasa al servicio.
        if vif != 0 {
            if !self.descifra_equipo {
                self.descifra_equipo = true;
                self.aplicar_modo()?;
            }
            return Err(Fallo::no_soportado("claves de una segunda interfaz en el chip"));
        }
        // Las de grupo del punto de acceso no se sabe cómo las elige.
        if clave.estacion.is_none() && modo == Modo::PuntoAcceso {
            return Err(Fallo::no_soportado("la clave de grupo del punto de acceso en el chip"));
        }
        let mac = match clave.estacion {
            Some(id) => Some(
                self.estaciones
                    .iter()
                    .find(|e| e.id == id)
                    .map(|e| e.mac)
                    .ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("no hay una estación {}", id)))?,
            ),
            None => None,
        };
        self.claves.poner(&mut self.t, clave, mac)
    }

    fn quitar_clave(&mut self, interfaz: u8, estacion: Option<u16>, _enlace: u8, indice: u8) -> Result<(), Fallo> {
        self.claves.quitar(&mut self.t, interfaz, estacion, indice)
    }

    fn agregacion(&mut self, estacion: u16, tid: u8, que: AccionBa) -> Result<u16, Fallo> {
        if tid >= 8 {
            return Err(Fallo::nuevo(Causa::Argumento, "ese TID no se agrega"));
        }
        let e = self
            .estaciones
            .iter_mut()
            .find(|e| e.id == estacion)
            .ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("no hay una estación {}", estacion)))?;
        match que {
            // El chip no separa los MPDU 16 µs.
            AccionBa::PrepararEnvio | AccionBa::Enviar { .. } if e.densidad > 6 => {
                return Err(Fallo::no_soportado("agregar hacia una estación que pide 16 µs"));
            }
            AccionBa::Enviar { .. } => e.agrega |= 1 << tid,
            AccionBa::DejarDeEnviar => e.agrega &= !(1 << tid),
            _ => {}
        }
        Ok(0)
    }

    fn medidas(&mut self, estacion: u16) -> Option<MedidasEstacion> {
        let e = self.estaciones.iter().find(|e| e.id == estacion)?;
        Some(MedidasEstacion {
            senal: e.senal,
            tasa_tx: e.tasa_tx,
            tasa_rx: e.tasa_rx,
            tx_reintentos: 0,
            tx_fallidas: e.fallidas,
            sin_actividad_ms: e.oida.transcurrido().como_ms().min(u64::from(u32::MAX)) as u32,
        })
    }

    fn vaciar(&mut self, _interfaz: u8, tirar: bool) {
        if !self.encendida {
            return;
        }
        if tirar {
            self.envios.tirar();
            return;
        }
        let desde = Instante::ahora();
        let mut n = Novedades::default();
        while !self.envios.quieto() && desde.transcurrido().como_ms() < 200 && !self.t.ausente {
            self.t.atender_rx();
            self.t.atender_chip();
            self.t.atender_tx();
            self.procesar(&mut n);
            espera::pausa_us(200);
        }
        // Lo llegado mientras tanto sale con el próximo aviso.
        self.diferir(n);
    }

    fn fijar_baliza(&mut self, _interfaz: u8, _enlace: u8, baliza: Option<&Baliza>) -> Result<(), Fallo> {
        if !self.balizas.fijar(baliza) {
            return Ok(());
        }
        self.programar_balizas()
    }

    fn fijar_tim(&mut self, _interfaz: u8, aid: u16, hay: bool) -> Result<(), Fallo> {
        self.balizas.tim(aid, hay);
        Ok(())
    }

    fn cambiar_canal(&mut self, interfaz: u8, _enlace: u8, _canal: &Canal, cuenta: u8, _callar: bool) -> Result<(), Fallo> {
        if self.balizas.activa().is_some_and(|b| b.interfaz == interfaz) {
            self.balizas.contar_cambio(cuenta);
            return Ok(());
        }
        Err(Fallo::no_soportado("seguir por su cuenta un cambio de canal"))
    }

    fn filtrar(&mut self, filtro: &Filtro) -> Result<(), Fallo> {
        self.filtro = *filtro;
        self.aplicar_modo()
    }

    fn contadores(&self) -> Contadores {
        Contadores {
            tx_tramas: self.envios.tramas,
            tx_bytes: self.envios.bytes,
            tx_errores: self.envios.errores,
            otros: vec![
                (String::from("errores de USB"), self.t.errores_usb),
                (String::from("envíos sin respuesta"), self.envios.sin_respuesta),
                (String::from("recibidas descartadas"), self.recepcion.descartadas),
            ],
            ..self.contadores.clone()
        }
    }

    fn interruptor(&mut self) -> Interruptor {
        Interruptor::default()
    }
}
