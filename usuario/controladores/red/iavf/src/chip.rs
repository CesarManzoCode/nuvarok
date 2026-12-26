//! La función virtual: reinicio, colas, filtros y enlace, pedidos a la física.
//! Registros y mensajes cotejados con los encabezados de datos de Intel
//! (I-077).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::red::{Capacidades, Contadores, EstadoEnlace};
use controlador::modulo::Diario;
use controlador::pci::{Dma, Registros};
use controlador::{Causa, Fallo, espera};
use intel_ethernet::azar;
use intel_ethernet::colas::BUFER;
use intel_ethernet::formatos::{Cuarenta, Cuarenta32};
use intel_ethernet::tarjeta::{Anillos, Chip, Config, MAX_COLAS, MTU_MAXIMO, Nivel, Sucesos};

use crate::buzon::{self, Buzon, Mensaje};

const RSTAT: usize = 0x8800;
const DYN_CTL01: usize = 0x5c00;
const ICR0_ENA1: usize = 0x5000;
const ICR01: usize = 0x4800;
const CAUSA_ADMIN: u32 = 1 << 30;
/// Activar, limpiar la pendiente y no tocar la moderación.
const HABILITAR: u32 = 1 | 1 << 1 | 3 << 3;
/// Moderación, en pasos de 2 µs.
const ITR: u32 = 25;

// Capacidades que se piden a la física.
const CAP_L2: u32 = 1 << 0;
const CAP_VELOCIDAD_MBPS: u32 = 1 << 7;
const CAP_VLAN: u32 = 1 << 16;
const CAP_REPARTO: u32 = 1 << 19;

/// El tipo de la interfaz virtual de red.
const VSI_SRIOV: u32 = 6;

fn dyn_ctln(vector: u32) -> usize {
    0x3800 + (vector as usize - 1) * 4
}

fn u16_de(b: &[u8], d: usize) -> u16 {
    b.get(d..d + 2).map_or(0, |s| u16::from_le_bytes([s[0], s[1]]))
}

fn u32_de(b: &[u8], d: usize) -> u32 {
    b.get(d..d + 4).map_or(0, |s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn u64_de(b: &[u8], d: usize) -> u64 {
    u64::from(u32_de(b, d)) | u64::from(u32_de(b, d + 4)) << 32
}

/// Lo que la física le dio.
#[derive(Clone, Copy, Debug, Default)]
struct Recursos {
    vsi: u16,
    colas: u16,
    vectores: u16,
    trama_maxima: u16,
    capacidades: u32,
    largo_clave: u32,
    largo_tabla: u32,
    mac: [u8; 6],
}

pub struct Virtual {
    regs: Registros,
    id: u16,
    buzon: Buzon,
    recursos: Recursos,
    colas: u16,
    vectores: u32,
    enlace: EstadoEnlace,
    macs: Vec<[u8; 6]>,
    vlans: Vec<u16>,
    contadores: [u64; 12],
}

impl Virtual {
    pub fn nueva(regs: Registros, dma: &Dma, id: u16) -> Result<Virtual, Fallo> {
        Ok(Virtual {
            regs,
            id,
            buzon: Buzon::nuevo(dma)?,
            recursos: Recursos::default(),
            colas: 1,
            vectores: 1,
            enlace: EstadoEnlace::default(),
            macs: Vec::new(),
            vlans: Vec::new(),
            contadores: [0; 12],
        })
    }

    pub fn apagar_buzon(&mut self) {
        self.buzon.apagar(&self.regs);
    }

    fn esperar_reinicio(&self) -> Result<(), Fallo> {
        // 1: reinicio terminado; 2: función activa.
        if !espera::hasta(5_000_000, || matches!(self.regs.leer32(RSTAT) & 3, 1 | 2)) {
            return Err(Fallo::plazo("que la función física termine de reiniciar la virtual"));
        }
        Ok(())
    }

    /// Enciende el buzón, acuerda la versión y pregunta qué hay.
    fn saludar(&mut self) -> Result<(), Fallo> {
        self.esperar_reinicio()?;
        self.buzon.encender(&self.regs)?;
        let mut v = [0u8; 8];
        v[0] = 1;
        v[4] = 1;
        let r = self.buzon.pedir(&self.regs, buzon::VERSION, &v)?;
        let (mayor, menor) = (u32_de(&r, 0), u32_de(&r, 4));
        if mayor != 1 || menor == 0 {
            return Err(Fallo::no_soportado(&format!("la versión {mayor}.{menor} de los mensajes: se habla la 1.1")));
        }
        let pido = CAP_L2 | CAP_VELOCIDAD_MBPS | CAP_VLAN | CAP_REPARTO;
        let r = self.buzon.pedir(&self.regs, buzon::RECURSOS, &pido.to_le_bytes())?;
        // 20 bytes de cabecera y 16 por interfaz virtual.
        let cuantas = usize::from(u16_de(&r, 0));
        let vsi = r
            .get(20..)
            .and_then(|b| b.chunks_exact(16).take(cuantas).find(|v| u32_de(v, 4) == VSI_SRIOV))
            .ok_or_else(|| Fallo::protocolo("la función física no dio una interfaz virtual"))?;
        let mut mac = [0u8; 6];
        mac.copy_from_slice(&vsi[10..16]);
        self.recursos = Recursos {
            vsi: u16_de(vsi, 0),
            colas: u16_de(vsi, 2).clamp(1, 16),
            vectores: u16_de(&r, 4),
            trama_maxima: u16_de(&r, 6),
            capacidades: u32_de(&r, 8),
            largo_clave: u32_de(&r, 12),
            largo_tabla: u32_de(&r, 16),
            mac,
        };
        Ok(())
    }

    /// Pide a la física que reinicie la función y vuelve a saludarla.
    fn reiniciar(&mut self) -> Result<(), Fallo> {
        if self.buzon.encendido() {
            let _ = self.buzon.mandar(&self.regs, buzon::REINICIAR, &[]);
            // El reinicio apaga las colas de administración al empezar.
            espera::hasta(1_000_000, || self.regs.leer32(buzon::ARQ_LARGO) & 1 << 31 == 0);
            self.buzon.apagar(&self.regs);
        }
        espera::pausa_ms(100);
        self.macs.clear();
        self.vlans.clear();
        self.enlace = EstadoEnlace::default();
        self.saludar()
    }

    pub fn identificar(&mut self, diario: &mut Diario) -> Result<[u8; 6], Fallo> {
        if self.regs.ausente(RSTAT) {
            return Err(Fallo::ausente("al leer el estado de la función"));
        }
        self.saludar()?;
        let c = self.recursos;
        diario.anotar(format!(
            "interfaz virtual {}: {} colas, {} vectores, trama de hasta {}, capacidades {:#010x}",
            c.vsi, c.colas, c.vectores, c.trama_maxima, c.capacidades
        ));
        Ok(c.mac)
    }

    fn con(&self, capacidad: u32) -> bool {
        self.recursos.capacidades & capacidad != 0
    }

    fn pedir_colas(&mut self, anillos: &Anillos, config: &Config) -> Result<(), Fallo> {
        let n = anillos.colas();
        let vsi = self.recursos.vsi.to_le_bytes();
        // Cabecera de 8 bytes, 64 por par y 64 más que la física cuenta siempre.
        let mut m = alloc::vec![0u8; 72 + usize::from(n) * 64];
        m[0..2].copy_from_slice(&vsi);
        m[2..4].copy_from_slice(&n.to_le_bytes());
        for (q, (&tx, &rx)) in anillos.tx.iter().zip(&anillos.rx).enumerate() {
            let p = &mut m[8 + q * 64..8 + (q + 1) * 64];
            let cola = (q as u16).to_le_bytes();
            // Envío: 24 bytes.
            p[0..2].copy_from_slice(&vsi);
            p[2..4].copy_from_slice(&cola);
            p[4..6].copy_from_slice(&(anillos.entradas() as u16).to_le_bytes());
            p[8..16].copy_from_slice(&tx.to_le_bytes());
            // Recepción: 40 bytes.
            p[24..26].copy_from_slice(&vsi);
            p[26..28].copy_from_slice(&cola);
            p[28..32].copy_from_slice(&anillos.entradas().to_le_bytes());
            p[36..40].copy_from_slice(&(BUFER as u32).to_le_bytes());
            p[40..44].copy_from_slice(&config.trama_maxima().to_le_bytes());
            p[48..56].copy_from_slice(&rx.to_le_bytes());
        }
        self.buzon.pedir(&self.regs, buzon::COLAS, &m)?;
        Ok(())
    }

    fn pedir_interrupciones(&mut self, anillos: &Anillos) -> Result<(), Fallo> {
        let mut mapas = Vec::new();
        for vector in 0..self.vectores {
            let bits = (0..anillos.colas()).filter(|&q| anillos.vector(q) == vector).fold(0u16, |a, q| a | 1 << q);
            if bits != 0 {
                let mut e = [0u8; 12];
                e[0..2].copy_from_slice(&self.recursos.vsi.to_le_bytes());
                e[2..4].copy_from_slice(&(vector as u16).to_le_bytes());
                e[4..6].copy_from_slice(&bits.to_le_bytes());
                e[6..8].copy_from_slice(&bits.to_le_bytes());
                mapas.push(e);
            }
        }
        // 14 bytes (la cuenta y un mapa) más 12 por cada mapa.
        let mut m = alloc::vec![0u8; 14 + mapas.len() * 12];
        m[0..2].copy_from_slice(&(mapas.len() as u16).to_le_bytes());
        for (i, e) in mapas.iter().enumerate() {
            m[2 + i * 12..14 + i * 12].copy_from_slice(e);
        }
        self.buzon.pedir(&self.regs, buzon::INTERRUPCIONES, &m)?;
        Ok(())
    }

    fn selector(&self) -> [u8; 12] {
        let colas = (1u32 << self.colas) - 1;
        let mut m = [0u8; 12];
        m[0..2].copy_from_slice(&self.recursos.vsi.to_le_bytes());
        m[4..8].copy_from_slice(&colas.to_le_bytes());
        m[8..12].copy_from_slice(&colas.to_le_bytes());
        m
    }

    fn repartir(&mut self) -> Result<(), Fallo> {
        let clave = self.recursos.largo_clave.min(128) as u16;
        let tabla = self.recursos.largo_tabla.min(2048) as u16;
        if clave == 0 || tabla == 0 {
            return Ok(());
        }
        let vsi = self.recursos.vsi.to_le_bytes();
        let mut m = alloc::vec![0u8; 5 + usize::from(clave)];
        m[0..2].copy_from_slice(&vsi);
        m[2..4].copy_from_slice(&clave.to_le_bytes());
        azar(&mut m[4..4 + usize::from(clave)]);
        self.buzon.pedir(&self.regs, buzon::CLAVE_REPARTO, &m)?;
        let mut m = alloc::vec![0u8; 5 + usize::from(tabla)];
        m[0..2].copy_from_slice(&vsi);
        m[2..4].copy_from_slice(&tabla.to_le_bytes());
        for i in 0..usize::from(tabla) {
            m[4 + i] = (i % usize::from(self.colas.max(1))) as u8;
        }
        self.buzon.pedir(&self.regs, buzon::TABLA_REPARTO, &m)?;
        Ok(())
    }

    /// Lista de direcciones: 12 bytes (cabecera y una) más 8 por cada una.
    fn cambiar_macs(&mut self, codigo: u32, macs: &[[u8; 6]], primaria: [u8; 6]) -> Result<(), Fallo> {
        for tanda in macs.chunks(64) {
            let mut m = alloc::vec![0u8; 12 + tanda.len() * 8];
            m[0..2].copy_from_slice(&self.recursos.vsi.to_le_bytes());
            m[2..4].copy_from_slice(&(tanda.len() as u16).to_le_bytes());
            for (i, mac) in tanda.iter().enumerate() {
                let d = 4 + i * 8;
                m[d..d + 6].copy_from_slice(mac);
                m[d + 6] = if *mac == primaria { 1 } else { 2 };
            }
            self.buzon.pedir(&self.regs, codigo, &m)?;
        }
        Ok(())
    }

    fn cambiar_vlans(&mut self, codigo: u32, vlans: &[u16]) -> Result<(), Fallo> {
        for tanda in vlans.chunks(64) {
            let mut m = alloc::vec![0u8; 6 + tanda.len() * 2];
            m[0..2].copy_from_slice(&self.recursos.vsi.to_le_bytes());
            m[2..4].copy_from_slice(&(tanda.len() as u16).to_le_bytes());
            for (i, v) in tanda.iter().enumerate() {
                m[4 + i * 2..6 + i * 2].copy_from_slice(&v.to_le_bytes());
            }
            self.buzon.pedir(&self.regs, codigo, &m)?;
        }
        Ok(())
    }

    fn poner_filtros(&mut self, config: &Config, diario: &mut Diario) -> Result<(), Fallo> {
        let mut macs = alloc::vec![config.mac];
        macs.extend(config.filtro.direcciones.iter().take(16));
        macs.extend(config.filtro.grupos.iter().take(64));
        macs.sort_unstable();
        macs.dedup();
        let viejas: Vec<_> = self.macs.iter().filter(|m| !macs.contains(m)).copied().collect();
        let faltan: Vec<_> = macs.iter().filter(|m| !self.macs.contains(m)).copied().collect();
        if let Err(e) = self.cambiar_macs(buzon::QUITAR_MAC, &viejas, config.mac) {
            diario.anotar(e.texto);
        }
        self.cambiar_macs(buzon::PONER_MAC, &faltan, config.mac)?;
        self.macs = macs;

        let grupos = config.filtro.todos_los_grupos || config.filtro.grupos.len() > 64;
        let banderas = u16::from(config.filtro.promiscuo) | u16::from(grupos || config.filtro.promiscuo) << 1;
        let mut m = [0u8; 4];
        m[0..2].copy_from_slice(&self.recursos.vsi.to_le_bytes());
        m[2..4].copy_from_slice(&banderas.to_le_bytes());
        // Solo una función de confianza puede: que no lo sea no es un fallo.
        if let Err(e) = self.buzon.pedir(&self.regs, buzon::PROMISCUO, &m) {
            diario.anotar(format!("sin modo promiscuo ni todos los grupos: {}", e.texto));
        }

        if self.con(CAP_VLAN) {
            let etiquetas = if config.vlans.is_some() { buzon::QUITAR_ETIQUETAS } else { buzon::DEJAR_ETIQUETAS };
            if let Err(e) = self.buzon.pedir(&self.regs, etiquetas, &[]) {
                diario.anotar(e.texto);
            }
            let quiere: Vec<u16> = config.vlans.as_deref().unwrap_or(&[]).iter().copied().filter(|&v| v != 0).take(64).collect();
            let viejas: Vec<_> = self.vlans.iter().filter(|v| !quiere.contains(v)).copied().collect();
            let faltan: Vec<_> = quiere.iter().filter(|v| !self.vlans.contains(v)).copied().collect();
            if let Err(e) = self.cambiar_vlans(buzon::QUITAR_VLAN, &viejas) {
                diario.anotar(e.texto);
            }
            self.cambiar_vlans(buzon::PONER_VLAN, &faltan)?;
            self.vlans = quiere;
        }
        Ok(())
    }

    /// Lo que la física mandó por su cuenta o quedó pendiente.
    fn atender_mensaje(&mut self, m: Mensaje, s: &mut Sucesos, diario: &mut Diario) {
        match m.codigo {
            buzon::AVISO => match u32_de(&m.datos, 0) {
                // Cambió el enlace.
                1 => {
                    let velocidad = u32_de(&m.datos, 4);
                    let arriba = m.datos.get(8).is_some_and(|&b| b != 0);
                    let mbps = if self.con(CAP_VELOCIDAD_MBPS) {
                        velocidad
                    } else {
                        // Un bit por velocidad.
                        [2500, 100, 1000, 10_000, 40_000, 20_000, 25_000, 5000]
                            .iter()
                            .enumerate()
                            .find(|(i, _)| velocidad & 1 << *i != 0)
                            .map_or(0, |(_, &v)| v)
                    };
                    self.enlace = EstadoEnlace {
                        arriba,
                        velocidad: if arriba { mbps } else { 0 },
                        duplex: if arriba { 2 } else { 0 },
                    };
                    s.enlace = true;
                }
                // La física va a reiniciar.
                2 => s.reiniciar = Some((Nivel::Funcion, String::from("la función física avisa de un reinicio"))),
                3 => diario.avisar("el controlador de la función física se cierra"),
                otro => diario.anotar(format!("aviso {otro} de la función física")),
            },
            buzon::CONTADORES if m.resultado == 0 => {
                for (i, c) in self.contadores.iter_mut().enumerate() {
                    *c = u64_de(&m.datos, i * 8);
                }
            }
            _ if m.resultado != 0 => diario.anotar(format!("el mensaje {} falló con {}", m.codigo, m.resultado)),
            _ => {}
        }
    }

    fn recibir(&mut self, diario: &mut Diario) -> Sucesos {
        let mut s = Sucesos::default();
        for _ in 0..32 {
            let Some(m) = self.buzon.recibido(&self.regs) else { break };
            self.atender_mensaje(m, &mut s, diario);
        }
        s
    }
}

impl Chip for Virtual {
    type Tx = Cuarenta<true>;
    type Rx = Cuarenta32;

    fn nombre(&self) -> String {
        let n = match self.id {
            0x37cd | 0x374d => "X722",
            0x154c | 0x1571 => "serie 700",
            _ => "adaptativa",
        };
        format!("Intel función virtual {n} ({:#06x})", self.id)
    }

    fn capacidades(&self) -> Capacidades {
        let trama = self.recursos.trama_maxima;
        Capacidades {
            mtu_maximo: if trama > 26 { (trama - 26).min(MTU_MAXIMO) } else { 1500 },
            suma_envio: true,
            suma_recepcion: true,
            segmentacion: 65_535,
            vlan: self.con(CAP_VLAN),
            filtro: true,
            promiscuo: true,
            ..Capacidades::default()
        }
    }

    fn colas_maximas(&self) -> u16 {
        self.recursos.colas.min(self.recursos.vectores.saturating_sub(1)).clamp(1, MAX_COLAS)
    }

    fn arrancar(&mut self, anillos: &Anillos, config: &Config, _nivel: Nivel, diario: &mut Diario) -> Result<(), Fallo> {
        // Una función virtual solo tiene un nivel de reinicio: el suyo entero.
        self.reiniciar()?;
        self.colas = anillos.colas();
        self.vectores = anillos.vectores;
        self.pedir_colas(anillos, config)?;
        self.pedir_interrupciones(anillos)?;
        self.poner_filtros(config, diario)?;
        if self.con(CAP_REPARTO) {
            self.repartir()?;
        }
        let selector = self.selector();
        self.buzon.pedir(&self.regs, buzon::ENCENDER, &selector)?;
        for vector in 1..self.vectores {
            self.regs.escribir32(0x2800 + (vector as usize - 1) * 4, ITR);
        }
        let _ = self.regs.leer32(ICR01);
        self.regs.escribir32(ICR0_ENA1, CAUSA_ADMIN);
        for vector in 0..self.vectores {
            self.habilitar(vector);
        }
        Ok(())
    }

    fn parar(&mut self, diario: &mut Diario) {
        if self.ausente() {
            return;
        }
        self.regs.escribir32(ICR0_ENA1, 0);
        self.regs.escribir32(DYN_CTL01, 3 << 3);
        for vector in 1..self.vectores {
            self.regs.escribir32(dyn_ctln(vector), 3 << 3);
        }
        if self.buzon.encendido() {
            let selector = self.selector();
            if let Err(f) = self.buzon.pedir(&self.regs, buzon::APAGAR, &selector) {
                // Sin confirmación, el reinicio de la función las apaga.
                diario.avisar(format!("las colas no confirmaron apagarse: {}", f.texto));
                let _ = self.buzon.mandar(&self.regs, buzon::REINICIAR, &[]);
                espera::pausa_ms(100);
            }
        }
        self.buzon.apagar(&self.regs);
    }

    fn ausente(&self) -> bool {
        self.regs.ausente(RSTAT)
    }

    fn cola_tx(&self, cola: u16, cabeza: u32) {
        self.regs.escribir32(usize::from(cola) * 4, cabeza);
    }

    fn cola_rx(&self, cola: u16, ultimo: u32) {
        self.regs.escribir32(0x2000 + usize::from(cola) * 4, ultimo);
    }

    fn sucesos(&mut self, diario: &mut Diario) -> Sucesos {
        let _ = self.regs.leer32(ICR01);
        self.recibir(diario)
    }

    fn habilitar(&mut self, vector: u32) {
        self.regs.escribir32(if vector == 0 { DYN_CTL01 } else { dyn_ctln(vector) }, HABILITAR);
    }

    fn enlace(&mut self, _diario: &mut Diario) -> EstadoEnlace {
        self.enlace
    }

    fn periodico(&mut self, diario: &mut Diario) -> Sucesos {
        // La física reinició la función sin avisar: sus colas de
        // administración quedaron apagadas.
        if self.buzon.encendido() && self.regs.leer32(buzon::ARQ_LARGO) & 1 << 31 == 0 {
            let mut s = Sucesos::default();
            s.reiniciar = Some((Nivel::Funcion, String::from("la función física reinició la virtual")));
            return s;
        }
        self.recibir(diario)
    }

    fn filtrar(&mut self, config: &Config, diario: &mut Diario) -> Result<(), Fallo> {
        if !self.buzon.encendido() {
            return Err(Fallo::nuevo(Causa::Suspendido, "la función virtual está quieta"));
        }
        self.poner_filtros(config, diario)
    }

    fn contar(&mut self, c: &mut Contadores) {
        // Se pide ahora y la respuesta se recoge con los demás mensajes.
        if self.buzon.encendido() {
            let selector = self.selector();
            let _ = self.buzon.mandar(&self.regs, buzon::CONTADORES, &selector);
        }
        // Orden de la estructura: recepción (bytes, uni, multi, difusión,
        // descartes, protocolo desconocido) y envío (bytes, uni, multi,
        // difusión, descartes, errores).
        c.rx_perdidas = self.contadores[4];
        c.otros = alloc::vec![
            (String::from("descartes de envío"), self.contadores[10]),
            (String::from("errores de envío de la física"), self.contadores[11]),
        ];
    }

    fn soltar(&mut self) {
        self.apagar_buzon();
    }

    fn describir(&self) -> String {
        format!(
            "interfaz virtual {} de la función física, {} colas asignadas, capacidades {:#010x}\n",
            self.recursos.vsi, self.recursos.colas, self.recursos.capacidades
        )
    }
}
