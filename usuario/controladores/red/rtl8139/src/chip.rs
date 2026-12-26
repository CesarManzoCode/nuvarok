//! El 8139 como controlador: arranque, enlace, envío, recepción, filtros,
//! despertar, suspensión y recuperación.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca as nv;
use biblioteca::Aparato;
use biblioteca::interfaz::{ModoInterrupcion, Paquete};
use controlador::avisos::Avisos;
use controlador::espera;
use controlador::familias::Comun;
use controlador::familias::Reanudacion;
use controlador::familias::red::velocidades::{M10, M100};
use controlador::familias::red::{
    Capacidades, Contadores, ControladorRed, Despertar, Envio, ErrorTx, EstadoEnlace, Filtro, Negociar, Novedades,
};
use controlador::fallo::{Causa, Con, Fallo};
use controlador::modulo::Diario;
use controlador::pci::capacidades::id;
use controlador::pci::{Capacidades as ConfigPci, Coherente, Dma, Registros, Vectores};
use controlador::Contexto;
use realtek::tramas::{crc_ethernet, sumar_aqui};

use crate::plus::Plus;
use crate::regs::*;
use crate::viejo::{TRAMA_MAXIMA, Viejo, Vuelta};

const AVISO_SEGUIR: u32 = 40;
const TANDA: usize = 64;
const PLAZO_COLGADO: u32 = 5;
const MTU_PLUS: u16 = 4096 - 18;
const GRANDE_MAXIMO: u32 = 32_000;

const INT_RX: u16 = 0x0001 | 0x0002;
const INT_TX: u16 = 0x0004 | 0x0008;
const INT_RX_DESBORDE: u16 = 0x0010;
/// En el modo viejo, además, cambio de enlace.
const INT_ENLACE: u16 = 0x0020;
const INT_FIFO: u16 = 0x0040;
const INT_PCI: u16 = 0x8000;
const INT_TODAS: u16 = INT_RX | INT_TX | INT_RX_DESBORDE | INT_ENLACE | INT_FIFO | INT_PCI;

/// (bits de `TxConfig`, nombre, pide encender el reloj, tiene `LWAKE`).
const VERSIONES: &[(u32, &str, bool, bool)] = &[
    (0x4000_0000, "RTL8139", true, false),
    (0x6000_0000, "RTL8139 rev K", true, false),
    (0x7000_0000, "RTL8139A", true, false),
    (0x7080_0000, "RTL8139A rev G", true, false),
    (0x7800_0000, "RTL8139B", false, true),
    (0x7c00_0000, "RTL8130", false, true),
    (0x7400_0000, "RTL8139C", false, true),
    (0x7880_0000, "RTL8100", false, true),
    (0x7440_0000, "RTL8100B/8139D", true, true),
    (0x74c0_0000, "RTL8101", false, true),
];
const BITS_VERSION: u32 = 0x7cc0_0000;

enum Modo {
    Viejo(Viejo),
    Plus(Plus),
}

#[derive(Default)]
struct Cuenta {
    interrupciones: u64,
    tx_tramas: u64,
    tx_bytes: u64,
    tx_errores: u64,
    rx_tramas: u64,
    rx_bytes: u64,
    rx_errores: u64,
    rx_desbordes: u64,
    reinicios: u64,
}

pub struct Chip {
    r: Registros,
    aparato: Aparato,
    avisos: Avisos,
    vectores: Option<Vectores>,
    diario: Diario,
    modo: Modo,
    conteo: Coherente,
    nombre: &'static str,
    reloj: bool,
    lwake: bool,
    mac: [u8; 6],
    enlace: EstadoEnlace,
    mtu: u16,
    filtro: Filtro,
    vlans: Option<Vec<u16>>,
    negociar: Negociar,
    despertar: Despertar,
    ausente: bool,
    suspendido: bool,
    cuenta: Cuenta,
    parado: (u32, u64),
}

fn pedir_irq(aparato: &Aparato, avisos: &Avisos) -> Result<Vectores, Fallo> {
    Vectores::pedir_de(aparato, avisos, 0, 1, 1, &[ModoInterrupcion::Linea, ModoInterrupcion::Msi])
}

fn mac_valida(mac: [u8; 6]) -> bool {
    mac != [0; 6] && mac[0] & 1 == 0
}

impl Chip {
    pub fn iniciar(contexto: Contexto) -> Result<Chip, Fallo> {
        let Contexto { aparato, avisos, mut diario, .. } = contexto;
        let aparato = aparato.pci()?;
        // El BAR 0 es de puertos; los registros en memoria están en el 1.
        let (bar, r) = Registros::primero(&aparato, 0x100)?;
        let tx_config = r.leer32(TX_CONFIG);
        if tx_config == u32::MAX {
            // Un chip viejo dormido: encender su reloj.
            r.escribir8(HLT_CLK, b'R');
        }
        let tx_config = r.leer32(TX_CONFIG);
        if tx_config == u32::MAX {
            return Err(Fallo::ausente("el 8139 (TxConfig se lee todo en unos)"));
        }
        let config = ConfigPci::de(&aparato);
        let revision = config.leer8(0x08)?;
        // El C+ se delata por la revisión en el 10ec:8139; el de TTTech siempre lo es.
        let plus = match (config.leer16(0)?, config.leer16(2)?) {
            (0x10ec, 0x8139) => revision >= 0x20,
            (0x0357, 0x000a) => true,
            _ => false,
        };
        let (nombre, reloj, lwake) = if plus {
            ("RTL8139C+", false, true)
        } else {
            let id = tx_config & BITS_VERSION;
            let Some(&(_, n, h, l)) = VERSIONES.iter().find(|v| v.0 == id) else {
                return Err(Fallo::nuevo(
                    Causa::NoSoportado,
                    format!("versión de 8139 que no está en la tabla (TxConfig {:#010x}, revisión {:#04x})", tx_config, revision),
                ));
            };
            (n, h, l)
        };
        diario.anotar(format!("{} en el BAR {}, revisión {:#04x}", nombre, bar, revision));
        aparato.bus_maestro(false).con("apagar el bus maestro")?;
        // Todo el 8139 direcciona 32 bits.
        let dma = Dma::nuevo(&aparato, 32)?;
        let modo = if plus { Modo::Plus(Plus::nuevo(&dma)?) } else { Modo::Viejo(Viejo::nuevo(&dma)?) };
        let conteo = dma.coherente(64)?;
        let vectores = pedir_irq(&aparato, &avisos)?;
        diario.anotar(format!("interrupción por {}", vectores.nombre()));
        let mut c = Chip {
            r,
            aparato,
            avisos,
            vectores: Some(vectores),
            diario,
            modo,
            conteo,
            nombre,
            reloj,
            lwake,
            mac: [0; 6],
            enlace: EstadoEnlace::default(),
            mtu: 1500,
            filtro: Filtro { todos_los_grupos: true, ..Filtro::default() },
            vlans: None,
            negociar: Negociar::Todo,
            despertar: Despertar::default(),
            ausente: false,
            suspendido: false,
            cuenta: Cuenta::default(),
            parado: (0, 0),
        };
        c.despertar_de_reposo();
        c.reiniciar_chip_solo()?;
        for (i, b) in c.mac.iter_mut().enumerate() {
            *b = c.r.leer8(IDR0 + i);
        }
        if !mac_valida(c.mac) {
            let mut mac = [0u8; 6];
            nv::llamada::azar_obtener(&mut mac).map_err(|e| Fallo::sistema("una dirección MAC al azar", e))?;
            mac[0] = (mac[0] & 0xfc) | 0x02;
            c.diario.avisar("el chip no trae una dirección MAC válida: se usa una local al azar");
            c.mac = mac;
        }
        c.aparato.bus_maestro(true).con("encender el bus maestro")?;
        c.marcha();
        c.aplicar_negociacion();
        Ok(c)
    }

    fn abrir_config(&self) {
        self.r.escribir8(CFG9346, 0xc0);
    }

    fn cerrar_config(&self) {
        self.r.escribir8(CFG9346, 0x00);
    }

    fn si(&self, reg: usize, bit: u8, poner: bool) {
        let v = self.r.leer8(reg);
        let nuevo = if poner { v | bit } else { v & !bit };
        if nuevo != v {
            self.r.escribir8(reg, nuevo);
        }
    }

    /// Saca al chip del ahorro en que lo haya dejado el firmware de la placa.
    fn despertar_de_reposo(&self) {
        if self.reloj {
            self.r.escribir8(HLT_CLK, b'R');
        }
        self.abrir_config();
        if self.lwake {
            self.si(CONFIG1, 0x10, false);
            self.si(CONFIG4, 0x04, false);
            // Desde el 8139B el bit 0 habilita la gestión de energía.
            self.si(CONFIG1, 0x01, true);
        } else {
            // En los primeros los bits 0 y 1 son PWRDN y SLEEP: apagados.
            self.si(CONFIG1, 0x03, false);
        }
        self.cerrar_config();
    }

    fn reiniciar_chip_solo(&self) -> Result<(), Fallo> {
        self.r.escribir8(CHIP_CMD, CMD_REINICIO);
        espera::exigir("reinicio del 8139", 100_000, || self.r.leer8(CHIP_CMD) & CMD_REINICIO == 0)
    }

    fn apagar_irq(&self) {
        self.r.escribir16(INTR_MASK, 0);
        let v = self.r.leer16(INTR_STATUS);
        self.r.escribir16(INTR_STATUS, v);
    }

    fn encender_irq(&self) {
        let m = match self.modo {
            Modo::Viejo(_) => INT_TODAS,
            Modo::Plus(_) => INT_TODAS | 0x0080,
        };
        self.r.escribir16(INTR_MASK, m);
    }

    fn detener(&mut self) {
        self.apagar_irq();
        self.r.escribir8(CHIP_CMD, 0);
        if matches!(self.modo, Modo::Plus(_)) {
            self.r.escribir16(CP_CMD, 0);
        }
        if let Err(e) = self.reiniciar_chip_solo() {
            self.diario.avisar(format!("{}", e));
        }
    }

    fn escribir_mac(&self) {
        let m = self.mac;
        self.abrir_config();
        self.r.escribir32(IDR0, u32::from_le_bytes([m[0], m[1], m[2], m[3]]));
        self.r.escribir32(IDR0 + 4, u32::from(u16::from_le_bytes([m[4], m[5]])));
        self.cerrar_config();
    }

    /// Programa el chip (recién reiniciado) y lo enciende.
    fn marcha(&mut self) {
        self.escribir_mac();
        self.abrir_config();
        match &mut self.modo {
            Modo::Viejo(v) => v.arrancar(&self.r),
            Modo::Plus(p) => p.arrancar(&self.r, self.vlans.is_some()),
        }
        // Manejador cargado y PME habilitado; sin paquete mágico hasta que se pida.
        self.si(CONFIG1, 0x20, true);
        if self.lwake {
            self.si(CONFIG1, 0x01, true);
        }
        self.si(CONFIG3, 0x20, false);
        self.cerrar_config();
        self.parado = (0, self.cuenta.tx_tramas);
        self.aplicar_filtro();
        self.encender_irq();
    }

    fn reiniciar_chip(&mut self) {
        self.cuenta.reinicios = self.cuenta.reinicios.wrapping_add(1);
        self.detener();
        self.marcha();
        self.aplicar_negociacion();
    }

    fn aplicar_filtro(&self) {
        let f = &self.filtro;
        // Propia y difusión.
        let mut acepta = 0x02u32 | 0x08;
        let mut mc = [0u32; 2];
        if f.promiscuo || !f.direcciones.is_empty() {
            acepta |= 0x01 | 0x04;
            mc = [u32::MAX; 2];
        } else if f.todos_los_grupos {
            acepta |= 0x04;
            mc = [u32::MAX; 2];
        } else if !f.grupos.is_empty() {
            acepta |= 0x04;
            for g in &f.grupos {
                let bit = crc_ethernet(g) >> 26;
                mc[(bit >> 5) as usize & 1] |= 1 << (bit & 31);
            }
        }
        self.r.escribir32(MAR0, mc[0]);
        self.r.escribir32(MAR0 + 4, mc[1]);
        self.r.cambiar32(RX_CONFIG, 0x3f, acepta);
    }

    fn aplicar_negociacion(&self) {
        let (anunciar, fijo) = match self.negociar {
            Negociar::Todo => (M10 | M100, None),
            Negociar::Solo(v) => (v & (M10 | M100), None),
            Negociar::Fijo(mbit, completo) => (0, Some((mbit, completo))),
        };
        self.abrir_config();
        if let Some((mbit, completo)) = fijo {
            let v = if mbit == 100 { 1 << 13 } else { 0 } | if completo { 1 << 8 } else { 0 };
            self.r.escribir16(BMCR, v);
        } else {
            let mut anar = 0x0001 | 0x0400;
            if anunciar & M10 != 0 {
                anar |= 0x0060;
            }
            if anunciar & M100 != 0 {
                anar |= 0x0180;
            }
            self.r.escribir16(ANAR, anar);
            self.r.escribir16(BMCR, 1 << 12 | 1 << 9);
        }
        self.cerrar_config();
    }

    /// Por los registros MII del PHY interno.
    fn enlace_actual(&self) -> EstadoEnlace {
        // El bit de enlace se queda caído hasta leerlo: se lee dos veces.
        let _ = self.r.leer16(BMSR);
        let estado = self.r.leer16(BMSR);
        if estado == u16::MAX || estado & (1 << 2) == 0 {
            return EstadoEnlace::default();
        }
        let bmcr = self.r.leer16(BMCR);
        let (velocidad, completo) = if bmcr & (1 << 12) != 0 {
            let comun = self.r.leer16(ANAR) & self.r.leer16(ANLPAR);
            if comun & 0x0180 != 0 { (100, comun & 0x0100 != 0) } else { (10, comun & 0x0040 != 0) }
        } else {
            (if bmcr & (1 << 13) != 0 { 100 } else { 10 }, bmcr & (1 << 8) != 0)
        };
        EstadoEnlace { arriba: true, velocidad, duplex: if completo { 2 } else { 1 } }
    }

    fn leer_enlace(&mut self) -> Option<EstadoEnlace> {
        let e = self.enlace_actual();
        if e == self.enlace {
            return None;
        }
        self.enlace = e;
        self.diario.anotar(e.texto());
        Some(e)
    }

    fn anotar_envios(&mut self, v: Vuelta) {
        self.cuenta.tx_tramas = self.cuenta.tx_tramas.wrapping_add(v.tramas);
        self.cuenta.tx_bytes = self.cuenta.tx_bytes.wrapping_add(v.bytes);
        self.cuenta.tx_errores = self.cuenta.tx_errores.wrapping_add(v.errores);
    }

    fn recoger_envios(&mut self) {
        let v = match &mut self.modo {
            Modo::Viejo(a) => a.recoger_envios(&self.r),
            Modo::Plus(a) => a.recoger_envios(),
        };
        self.anotar_envios(v);
    }

    fn en_vuelo(&self) -> usize {
        match &self.modo {
            Modo::Viejo(a) => a.en_vuelo(),
            Modo::Plus(a) => a.en_vuelo(),
        }
    }

    fn recibir(&mut self, novedades: &mut Novedades) {
        let quitar = self.vlans.is_some();
        let (v, queda) = match &mut self.modo {
            Modo::Viejo(a) => {
                let v = a.recibir(&self.r, TANDA, &mut novedades.tramas);
                if v.perdida {
                    a.reiniciar_rx(&self.r);
                }
                (v, self.r.leer8(CHIP_CMD) & CMD_VACIO == 0)
            }
            Modo::Plus(a) => {
                let v = a.recibir(TANDA, quitar, &mut novedades.tramas);
                (v, a.pendiente())
            }
        };
        self.cuenta.rx_errores = self.cuenta.rx_errores.wrapping_add(v.errores);
        if let Some(vlans) = &self.vlans {
            novedades.tramas.retain(|t| t.vlan.is_none_or(|e| vlans.contains(&(e & 0x0fff))));
        }
        for t in &novedades.tramas {
            self.cuenta.rx_tramas = self.cuenta.rx_tramas.wrapping_add(1);
            self.cuenta.rx_bytes = self.cuenta.rx_bytes.wrapping_add(t.datos.len() as u64);
        }
        if queda && self.avisos.avisar(AVISO_SEGUIR, [0; 4]).is_err() {
            self.diario.anotar("no se pudo avisar para seguir recibiendo");
        }
    }

    fn poner(&mut self, envio: &Envio<'_>) -> Result<(), ErrorTx> {
        let datos = envio.datos;
        let segmentar = envio.segmentar.filter(|&m| usize::from(m) + 54 < datos.len());
        let plus = matches!(self.modo, Modo::Plus(_));
        if !plus && (envio.vlan.is_some() || segmentar.is_some()) {
            return Err(ErrorTx::NoSoportado);
        }
        let maximo = if segmentar.is_some() {
            if self.mtu > 1500 {
                return Err(ErrorTx::NoSoportado);
            }
            GRANDE_MAXIMO as usize
        } else {
            usize::from(self.mtu) + 14 + if envio.vlan.is_none() { 4 } else { 0 }
        };
        if datos.len() < 14 || datos.len() > maximo || (!plus && datos.len() > TRAMA_MAXIMA) {
            return Err(ErrorTx::Medida);
        }
        let (mut uno, mut dos) = (0u32, 0u32);
        let mut copia: Option<Vec<u8>> = None;
        if let Some(mss) = segmentar {
            let s = envio.suma.ok_or(ErrorTx::NoSoportado)?;
            // El C+ solo parte TCP sobre IPv4.
            if s.ipv6 || s.protocolo != 6 || mss == 0 || mss > 0x7ff {
                return Err(ErrorTx::NoSoportado);
            }
            uno = 1 << 27 | u32::from(mss) << 16;
        } else if let Some(s) = envio.suma {
            if plus && !s.ipv6 && self.mtu <= 1500 && datos.len() >= 60 {
                uno = 1 << 18 | if s.protocolo == 17 { 1 << 17 } else { 1 << 16 };
            } else {
                copia = Some(sumar_aqui(datos, &s).ok_or(ErrorTx::Medida)?);
            }
        }
        if let Some(e) = envio.vlan {
            dos = 1 << 17 | u32::from(e.swap_bytes());
        }
        if datos.len() < 60 {
            let mut c = copia.unwrap_or_else(|| datos.to_vec());
            c.resize(60, 0);
            copia = Some(c);
        }
        let d = copia.as_deref().unwrap_or(datos);
        let puesto = match &mut self.modo {
            Modo::Viejo(a) => a.enviar(&self.r, d),
            Modo::Plus(a) => a.enviar(&self.r, d, uno, dos),
        };
        if puesto { Ok(()) } else { Err(ErrorTx::ColaLlena) }
    }

    fn armar_despertar(&self, magico: bool, enlace: bool) -> Result<(), Fallo> {
        self.abrir_config();
        self.si(CONFIG3, 0x20, magico);
        self.si(CONFIG3, 0x10, enlace);
        self.si(CONFIG3, 0x40, true);
        if self.lwake {
            self.si(CONFIG1, 0x01, true);
        }
        self.si(CONFIG5, 0x02, magico || enlace);
        for bit in [0x10, 0x20, 0x40] {
            self.si(CONFIG5, bit, false);
        }
        self.cerrar_config();
        let caps = ConfigPci::de(&self.aparato);
        if let Some(c) = caps.buscar(id::ENERGIA)? {
            let e = caps.leer16(c + 4)?;
            caps.escribir16(c + 4, (e & !0x0100) | 0x8000 | if magico || enlace { 0x0100 } else { 0 })?;
        }
        Ok(())
    }

    /// Los contadores que vuelca el C+.
    fn volcar(&self) -> bool {
        if !matches!(self.modo, Modo::Plus(_)) || self.suspendido || self.ausente {
            return false;
        }
        let bus = self.conteo.bus();
        self.r.escribir32(CP_CONTADORES + 4, (bus >> 32) as u32);
        self.r.escribir32(CP_CONTADORES, bus as u32 | 0x8);
        espera::hasta(10_000, || self.r.leer32(CP_CONTADORES) & 0x8 == 0)
    }
}

impl Comun for Chip {
    fn describir(&self) -> String {
        let m = self.mac;
        format!(
            "{} en modo {}\nMAC {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}, MTU {}\n{}\n{} envío(s) en vuelo, {} reinicio(s)",
            self.nombre,
            if matches!(self.modo, Modo::Plus(_)) { "C+" } else { "original" },
            m[0],
            m[1],
            m[2],
            m[3],
            m[4],
            m[5],
            self.mtu,
            self.enlace.texto(),
            self.en_vuelo(),
            self.cuenta.reinicios,
        )
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.ausente
    }

    fn suspender(&mut self) -> Vec<String> {
        if self.suspendido {
            return vec![String::from("ya estaba suspendido")];
        }
        self.suspendido = true;
        let mut hecho = Vec::new();
        if self.ausente || self.r.leer32(TX_CONFIG) == u32::MAX {
            self.ausente = true;
            return hecho;
        }
        espera::hasta(100_000, || {
            self.recoger_envios();
            self.en_vuelo() == 0
        });
        if self.en_vuelo() != 0 {
            hecho.push(format!("{} envío(s) sin salir", self.en_vuelo()));
        }
        self.detener();
        self.vectores = None;
        let d = self.despertar;
        if d.magico || d.enlace {
            // Para despertar, la recepción sigue encendida y sin DMA.
            self.r.escribir8(CHIP_CMD, CMD_RX);
            self.r.cambiar32(RX_CONFIG, 0x3f, 0x0e);
        }
        match self.armar_despertar(d.magico, d.enlace) {
            Ok(()) => hecho.push(format!("despertar por paquete mágico: {}, por enlace: {}", d.magico, d.enlace)),
            Err(e) => hecho.push(format!("no se pudo preparar el despertar: {}", e)),
        }
        if let Err(e) = self.aparato.bus_maestro(false) {
            hecho.push(format!("no se pudo apagar el bus maestro: {}", e.nombre()));
        }
        self.enlace = EstadoEnlace::default();
        hecho
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        if !self.suspendido {
            return Ok(Reanudacion::default());
        }
        self.despertar_de_reposo();
        if self.r.leer32(TX_CONFIG) == u32::MAX {
            self.ausente = true;
            return Err(Fallo::ausente("el 8139 al reanudar"));
        }
        self.armar_despertar(false, false)?;
        self.vectores = Some(pedir_irq(&self.aparato, &self.avisos)?);
        self.aparato.bus_maestro(false).con("apagar el bus maestro")?;
        self.reiniciar_chip_solo()?;
        self.aparato.bus_maestro(true).con("encender el bus maestro")?;
        self.suspendido = false;
        self.marcha();
        self.aplicar_negociacion();
        Ok(Reanudacion { retomado: false, perdidas: 0, notas: vec![String::from("chip reiniciado y programado de nuevo")] })
    }
}

impl ControladorRed for Chip {
    fn mac(&self) -> [u8; 6] {
        self.mac
    }

    fn chip(&self) -> String {
        String::from(self.nombre)
    }

    fn enlace(&self) -> EstadoEnlace {
        self.enlace
    }

    fn revisar_enlace(&mut self) -> Option<EstadoEnlace> {
        if self.suspendido || self.ausente {
            return None;
        }
        if self.r.leer32(TX_CONFIG) == u32::MAX {
            self.ausente = true;
            self.enlace = EstadoEnlace::default();
            return Some(self.enlace);
        }
        self.recoger_envios();
        if self.en_vuelo() != 0 && self.enlace.arriba && self.parado.1 == self.cuenta.tx_tramas {
            self.parado.0 += 1;
            if self.parado.0 >= PLAZO_COLGADO {
                self.diario.avisar(format!("el envío no avanza desde hace {} s: se reinicia el chip", PLAZO_COLGADO));
                self.reiniciar_chip();
            }
        } else {
            self.parado = (0, self.cuenta.tx_tramas);
        }
        self.leer_enlace()
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Novedades {
        let mut novedades = Novedades::default();
        if self.suspendido || self.ausente {
            return novedades;
        }
        self.r.escribir16(INTR_MASK, 0);
        let estado = self.r.leer16(INTR_STATUS);
        if estado == u16::MAX {
            self.ausente = true;
            return novedades;
        }
        self.r.escribir16(INTR_STATUS, estado);
        if estado != 0 {
            self.cuenta.interrupciones = self.cuenta.interrupciones.wrapping_add(1);
        }
        self.recoger_envios();
        self.recibir(&mut novedades);
        if estado & (INT_RX_DESBORDE | INT_FIFO) != 0 {
            self.cuenta.rx_desbordes = self.cuenta.rx_desbordes.wrapping_add(1);
        }
        if estado & INT_PCI != 0 {
            self.diario.avisar("error de PCI: se reinicia el chip");
            self.reiniciar_chip();
        }
        if estado & INT_ENLACE != 0 {
            novedades.enlace = self.leer_enlace();
        }
        self.encender_irq();
        if numero == 0
            && let Some(v) = &self.vectores
        {
            let _ = v.confirmar(0);
        }
        novedades
    }

    fn enviar(&mut self, envio: &Envio<'_>) -> Result<(), ErrorTx> {
        if self.ausente {
            return Err(ErrorTx::Ausente);
        }
        if self.suspendido {
            return Err(ErrorTx::Suspendido);
        }
        if envio.cola != 0 {
            return Err(ErrorTx::NoSoportado);
        }
        self.recoger_envios();
        self.poner(envio)
    }

    fn capacidades(&self) -> Capacidades {
        let plus = matches!(self.modo, Modo::Plus(_));
        Capacidades {
            mtu_maximo: if plus { MTU_PLUS } else { 1500 },
            suma_envio: true,
            suma_recepcion: plus,
            segmentacion: if plus && self.mtu <= 1500 { GRANDE_MAXIMO } else { 0 },
            vlan: plus,
            filtro: true,
            promiscuo: true,
            velocidades: M10 | M100,
            despierta_magico: true,
            despierta_enlace: true,
            ..Capacidades::default()
        }
    }

    fn contadores(&self) -> Contadores {
        let c = &self.cuenta;
        let mut s = Contadores {
            rx_tramas: c.rx_tramas,
            rx_bytes: c.rx_bytes,
            rx_errores: c.rx_errores,
            rx_perdidas: c.rx_desbordes,
            tx_tramas: c.tx_tramas,
            tx_bytes: c.tx_bytes,
            tx_errores: c.tx_errores,
            interrupciones: c.interrupciones,
            otros: vec![(String::from("reinicios del chip"), c.reinicios)],
        };
        if self.volcar() {
            controlador::pci::dma::recoger();
            s.otros.extend([
                (String::from("chip: tramas enviadas"), self.conteo.leer64(0)),
                (String::from("chip: tramas recibidas"), self.conteo.leer64(8)),
                (String::from("chip: errores de envío"), self.conteo.leer64(16)),
                (String::from("chip: errores de recepción"), u64::from(self.conteo.leer32(24))),
            ]);
        }
        s
    }

    fn fijar_mac(&mut self, mac: [u8; 6]) -> Result<(), Fallo> {
        if !mac_valida(mac) {
            return Err(Fallo::nuevo(Causa::Argumento, "la dirección MAC es de grupo o ceros"));
        }
        if self.suspendido {
            return Err(Fallo::nuevo(Causa::Suspendido, "el aparato está suspendido"));
        }
        self.mac = mac;
        self.escribir_mac();
        Ok(())
    }

    fn fijar_mtu(&mut self, mtu: u16) -> Result<(), Fallo> {
        let tope = self.capacidades().mtu_maximo;
        if mtu < 68 || mtu > tope {
            return Err(Fallo::nuevo(Causa::Argumento, format!("el MTU {} no cabe entre 68 y {}", mtu, tope)));
        }
        // Los búferes ya son del tamaño mayor: no hay que reprogramar.
        self.mtu = mtu;
        Ok(())
    }

    fn filtrar(&mut self, filtro: &Filtro) -> Result<(), Fallo> {
        self.filtro = filtro.clone();
        if !self.suspendido {
            self.aplicar_filtro();
        }
        Ok(())
    }

    fn filtrar_vlan(&mut self, vlans: Option<&[u16]>) -> Result<(), Fallo> {
        if !matches!(self.modo, Modo::Plus(_)) {
            return Err(Fallo::no_soportado("la etiqueta de VLAN en el 8139 sin modo C+"));
        }
        self.vlans = vlans.map(<[u16]>::to_vec);
        if !self.suspendido {
            self.reiniciar_chip();
        }
        Ok(())
    }

    fn negociar(&mut self, como: Negociar) -> Result<(), Fallo> {
        if let Negociar::Fijo(mbit, _) = como
            && !matches!(mbit, 10 | 100)
        {
            return Err(Fallo::nuevo(Causa::Argumento, format!("{} Mbit/s no es una velocidad del 8139", mbit)));
        }
        self.negociar = como;
        if !self.suspendido {
            self.aplicar_negociacion();
        }
        Ok(())
    }

    fn despertar_con(&mut self, con: Despertar) -> Result<(), Fallo> {
        self.despertar = con;
        Ok(())
    }
}

impl Drop for Chip {
    fn drop(&mut self) {
        if !self.ausente && !self.suspendido && self.r.leer32(TX_CONFIG) != u32::MAX {
            self.detener();
        }
        let _ = self.aparato.bus_maestro(false);
    }
}
