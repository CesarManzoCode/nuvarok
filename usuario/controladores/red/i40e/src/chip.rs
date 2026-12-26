//! El chip de la serie 700: reinicio, colas, interrupciones, filtros y
//! contadores. Registros cotejados con los encabezados de datos de Intel
//! (I-077).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::red::{Capacidades, Contadores, Despertar, EstadoEnlace, Negociar, velocidades};
use controlador::modulo::Diario;
use controlador::pci::{Dma, Registros};
use controlador::{Fallo, espera};
use intel_ethernet::adminq::parametros;
use intel_ethernet::azar;
use intel_ethernet::colas::BUFER;
use intel_ethernet::contadores::Corrido;
use intel_ethernet::formatos::{Cuarenta, Cuarenta16};
use intel_ethernet::tarjeta::{Anillos, Chip, Config, MAX_COLAS, MTU_MAXIMO, Nivel, Sucesos};

use crate::admin::{AVISO_ENLACE, Admin, Enlace, Recursos, Vsi, leer_enlace};
use crate::hmc::{CTX_RX, CTX_TX, Hmc, poner_bits};

// Despertar, por función.
const PFPM_APM: usize = 0xb8080;
const PFPM_WUFC: usize = 0x6b400;
const PFGEN_CTRL: usize = 0x92400;
const GLGEN_RSTCTL: usize = 0xb8180;
const GLGEN_RSTAT: usize = 0xb8188;
const GLGEN_RTRIG: usize = 0xb8190;
const GLNVM_ULD: usize = 0xb6008;
const PF_FUNC_RID: usize = 0x9c000;
const PFGEN_PORTNUM: usize = 0x1c0480;
const DYN_CTL0: usize = 0x38480;
const ICR0: usize = 0x38780;
const ICR0_ENA: usize = 0x38800;
const LNKLST0: usize = 0x38500;
const ITR0: usize = 0x38000;
const PF_MDET_RX: usize = 0x12a400;
const PF_MDET_TX: usize = 0xe6400;
const PFQF_CTL_0: usize = 0x1c0ac0;

// Causas de ICR0.
const CAUSA_MALICIOSO: u32 = 1 << 19;
const CAUSA_GLOBAL: u32 = 1 << 20;
const CAUSA_PCI: u32 = 1 << 21;
const CAUSA_HMC: u32 = 1 << 26;
const CAUSA_ADMIN: u32 = 1 << 30;

/// Activar, limpiar la pendiente y no tocar la moderación.
const HABILITAR: u32 = 1 | 1 << 1 | 3 << 3;
const SIN_COLA: u32 = 0x7ff;
/// Moderación, en pasos de 2 µs.
const ITR: u32 = 25;

fn dyn_ctln(vector: u32) -> usize {
    0x34800 + (vector as usize - 1) * 4
}

fn qtx_ena(q: u16) -> usize {
    0x100000 + usize::from(q) * 4
}

fn qrx_ena(q: u16) -> usize {
    0x120000 + usize::from(q) * 4
}

pub struct Serie700 {
    regs: Registros,
    id: u16,
    admin: Admin,
    hmc: Hmc,
    pf: u32,
    mac: [u8; 6],
    puerto: usize,
    recursos: Recursos,
    vsi: Vsi,
    /// Versión del firmware y de su interfaz.
    version: ((u16, u16), (u16, u16)),
    colas: u16,
    vectores: u32,
    enlace: Option<Enlace>,
    /// Velocidades del puerto, en bits del firmware.
    velocidades: u8,
    /// Filtros de dirección puestos.
    filtros: Vec<([u8; 6], Option<u16>)>,
    quita_vlan: bool,
    crc: Corrido,
    ilegales: Corrido,
    largo: Corrido,
    cortas: Corrido,
    largas: Corrido,
    perdidas: Corrido,
}

impl Serie700 {
    pub fn nueva(regs: Registros, dma: &Dma, id: u16) -> Result<Serie700, Fallo> {
        Ok(Serie700 {
            regs,
            id,
            admin: Admin::nueva(dma)?,
            hmc: Hmc::nueva(dma)?,
            pf: 0,
            mac: [0; 6],
            puerto: 0,
            recursos: Recursos::default(),
            vsi: Vsi::default(),
            version: ((0, 0), (0, 0)),
            colas: 1,
            vectores: 1,
            enlace: None,
            velocidades: 0,
            filtros: Vec::new(),
            quita_vlan: false,
            crc: Corrido::default(),
            ilegales: Corrido::default(),
            largo: Corrido::default(),
            cortas: Corrido::default(),
            largas: Corrido::default(),
            perdidas: Corrido::default(),
        })
    }

    pub fn apagar_admin(&mut self) {
        self.admin.apagar(&self.regs);
    }

    fn x722(&self) -> bool {
        matches!(self.id, 0x37ce..=0x37d3 | 0x0dda)
    }

    /// Espera a que termine un reinicio global y el firmware cargue.
    fn esperar_firmware(&self) -> Result<(), Fallo> {
        let r = &self.regs;
        // El plazo lo dice el chip, en décimas de segundo, con margen.
        let decimas = (u64::from(r.leer32(GLGEN_RSTCTL) & 0x3f) * 20).clamp(50, 160);
        if !espera::hasta(decimas * 100_000, || r.leer32(GLGEN_RSTAT) & 3 == 0) {
            return Err(Fallo::plazo("que termine el reinicio global del chip"));
        }
        espera::bits("que el firmware termine de cargar", 2_000_000, 0x18, 0x18, || r.leer32(GLNVM_ULD))?;
        Ok(())
    }

    /// Reinicia la función y deja la cola de administración en marcha.
    fn reiniciar(&mut self, global: bool) -> Result<(), Fallo> {
        if global {
            self.regs.escribir32(GLGEN_RTRIG, 1);
            self.regs.asentar(GLGEN_RSTAT);
            espera::pausa_ms(100);
        }
        self.esperar_firmware()?;
        let r = &self.regs;
        r.cambiar32(PFGEN_CTRL, 0, 1);
        if !espera::hasta(2_000_000, || r.leer32(PFGEN_CTRL) & 1 == 0 || r.leer32(GLGEN_RSTAT) & 3 != 0) {
            return Err(Fallo::plazo("el reinicio de la función"));
        }
        if r.leer32(GLGEN_RSTAT) & 3 != 0 {
            self.esperar_firmware()?;
        }
        self.filtros.clear();
        self.enlace = None;
        self.admin.encender(&self.regs)?;
        self.version = self.admin.version(&self.regs)?;
        self.admin.salir_de_pxe(&self.regs);
        self.recursos = self.admin.recursos(&self.regs)?;
        Ok(())
    }

    pub fn identificar(&mut self, diario: &mut Diario) -> Result<[u8; 6], Fallo> {
        if self.regs.ausente(GLGEN_RSTAT) {
            return Err(Fallo::ausente("al leer el estado del chip"));
        }
        let rid = self.regs.leer32(PF_FUNC_RID);
        self.pf = rid & 7;
        self.puerto = (self.regs.leer32(PFGEN_PORTNUM) & 3) as usize;
        self.reiniciar(false)?;
        let ((a, b), (c, d)) = self.version;
        diario.anotar(format!("firmware {a}.{b}, interfaz {c}.{d}, función {}, puerto {}", self.pf, self.puerto));
        if c != 1 {
            return Err(Fallo::no_soportado(&format!("la interfaz de firmware {c}.{d}: se conoce la 1.x")));
        }
        let mac = self.admin.mac(&self.regs)?;
        match self.admin.velocidades(&self.regs) {
            Ok(v) => self.velocidades = v,
            Err(f) => diario.avisar(format!("no se supieron las velocidades del puerto: {}", f.texto)),
        }
        self.admin.apagar(&self.regs);
        Ok(mac)
    }

    /// Pide a una cola que se encienda o se apague y espera a que lo haga.
    fn cambiar_cola(&self, registro: usize, encender: bool) -> Result<(), Fallo> {
        let r = &self.regs;
        // La petición anterior tiene que haber terminado (pedido = hecho).
        if !espera::hasta(1_000_000, || {
            let v = r.leer32(registro);
            v & 1 == v >> 2 & 1
        }) {
            return Err(Fallo::plazo("que la cola termine el cambio anterior"));
        }
        let v = r.leer32(registro);
        if (v & 4 != 0) == encender {
            return Ok(());
        }
        r.escribir32(registro, if encender { v | 1 } else { v & !1 });
        let quiere = if encender { 5 } else { 0 };
        if !espera::hasta(1_000_000, || r.leer32(registro) & 5 == quiere) {
            return Err(Fallo::plazo(if encender { "que se encienda una cola" } else { "que se apague una cola" }));
        }
        Ok(())
    }

    /// Las colas de envío tienen un aviso previo, con su número en el chip.
    fn avisar_envio(&self, cola: u16, encender: bool) {
        let absoluta = self.recursos.primera_cola + u32::from(cola);
        let reg = 0xe6500 + (absoluta / 128).min(11) as usize * 4;
        let v = self.regs.leer32(reg) & !(0x7ff | 3 << 30);
        self.regs.escribir32(reg, v | absoluta % 128 | if encender { 1 << 31 } else { 1 << 30 });
        espera::pausa_us(10);
    }

    fn contexto_colas(&self, anillos: &Anillos, config: &Config) {
        for (q, (&tx, &rx)) in anillos.tx.iter().zip(&anillos.rx).enumerate() {
            let q = q as u16;
            let mut t = [0u8; CTX_TX];
            poner_bits(&mut t, 30, 1, 1);
            poner_bits(&mut t, 32, 57, tx / 128);
            poner_bits(&mut t, 128 + 33, 13, u64::from(anillos.entradas()));
            poner_bits(&mut t, 7 * 128 + 84, 10, u64::from(self.vsi.planificador));
            self.hmc.contexto_tx(q, &t);
            let mut c = [0u8; CTX_RX];
            poner_bits(&mut c, 32, 57, rx / 128);
            poner_bits(&mut c, 89, 13, u64::from(anillos.entradas()));
            poner_bits(&mut c, 102, 7, BUFER as u64 >> 7);
            // Descriptores de 16 bytes, sin CRC y con la etiqueta en el primero.
            poner_bits(&mut c, 117, 1, 1);
            poner_bits(&mut c, 119, 1, 1);
            poner_bits(&mut c, 174, 14, u64::from(config.trama_maxima()));
            poner_bits(&mut c, 198, 3, 2);
            poner_bits(&mut c, 201, 1, 1);
            self.hmc.contexto_rx(anillos.colas(), q, &c);
        }
    }

    /// Cada vector lleva una lista enlazada de causas: la recepción de cada uno
    /// de sus pares y luego su envío.
    fn interrupciones(&self, anillos: &Anillos) {
        let r = &self.regs;
        let colas = anillos.colas();
        for vector in 0..self.vectores {
            let suyas: Vec<u16> = (0..colas).filter(|&q| anillos.vector(q) == vector).collect();
            let primera = suyas.first().map_or(SIN_COLA, |&q| u32::from(q));
            for (i, &q) in suyas.iter().enumerate() {
                let siguiente = suyas.get(i + 1).map_or(SIN_COLA, |&s| u32::from(s));
                let n = usize::from(q) * 4;
                // Vector, siguiente causa y su tipo (0 recepción, 1 envío).
                r.escribir32(0x3a000 + n, vector | u32::from(q) << 16 | 1 << 27 | 1 << 30);
                r.escribir32(0x3c000 + n, vector | siguiente << 16 | 1 << 30);
            }
            if vector == 0 {
                r.escribir32(LNKLST0, primera);
                r.escribir32(ITR0, ITR);
            } else {
                r.escribir32(0x35000 + (vector as usize - 1) * 4, primera);
                r.escribir32(0x30000 + (vector as usize - 1) * 4, ITR);
            }
        }
        let _ = r.leer32(ICR0);
        r.escribir32(ICR0_ENA, CAUSA_MALICIOSO | CAUSA_GLOBAL | CAUSA_PCI | CAUSA_HMC | CAUSA_ADMIN);
        for vector in 0..self.vectores {
            r.escribir32(if vector == 0 { DYN_CTL0 } else { dyn_ctln(vector) }, HABILITAR);
        }
    }

    /// Reparte la recepción entre las colas según las direcciones y puertos.
    fn repartir(&mut self) -> Result<(), Fallo> {
        let mut clave = [0u8; 52];
        azar(&mut clave);
        let entradas = if self.recursos.reparto >= 512 { 512 } else { 128 };
        let tabla: Vec<u8> = (0..entradas).map(|i| (i % usize::from(self.colas.max(1))) as u8).collect();
        // Los tipos de paquete (PCTYPE) que entran en el reparto: IPv4 e IPv6,
        // sus fragmentos, TCP, UDP, SCTP y otros. El X722 distingue además
        // unidifusión, multidifusión y SYN.
        let mut tipos = 0u64;
        for t in [31, 33, 34, 35, 36, 41, 43, 44, 45, 46] {
            tipos |= 1 << t;
        }
        if self.x722() {
            for t in [29, 30, 32, 39, 40, 42] {
                tipos |= 1 << t;
            }
            self.admin.reparto(&self.regs, self.vsi.numero, &clave, &tabla)?;
        } else {
            let r = &self.regs;
            r.cambiar32(PFQF_CTL_0, 1 << 16, if entradas == 512 { 1 << 16 } else { 0 });
            for (i, p) in clave.chunks_exact(4).enumerate() {
                r.escribir32(0x244800 + i * 128, u32::from_le_bytes([p[0], p[1], p[2], p[3]]));
            }
            for (i, p) in tabla.chunks_exact(4).enumerate() {
                r.escribir32(0x240000 + i * 128, u32::from_le_bytes([p[0], p[1], p[2], p[3]]));
            }
        }
        self.regs.escribir32(0x245900, tipos as u32);
        self.regs.escribir32(0x245900 + 128, (tipos >> 32) as u32);
        Ok(())
    }

    /// Las direcciones que hay que filtrar, una por cada VLAN admitida.
    fn direcciones(config: &Config, grupos_uno_a_uno: bool) -> Vec<([u8; 6], Option<u16>)> {
        let mut macs = alloc::vec![config.mac];
        macs.extend(config.filtro.direcciones.iter().take(16));
        if grupos_uno_a_uno {
            macs.extend(config.filtro.grupos.iter());
        }
        macs.sort_unstable();
        macs.dedup();
        match &config.vlans {
            None => macs.into_iter().map(|m| (m, None)).collect(),
            Some(v) => {
                let mut vlans: Vec<u16> = v.iter().copied().take(16).collect();
                // La 0: las tramas sin etiqueta.
                vlans.push(0);
                vlans.sort_unstable();
                vlans.dedup();
                macs.into_iter().flat_map(|m| vlans.iter().map(move |&v| (m, Some(v)))).collect()
            }
        }
    }

    fn poner_filtros(&mut self, config: &Config, diario: &mut Diario) -> Result<(), Fallo> {
        let f = &config.filtro;
        // Más de 64 grupos ocupan demasiados filtros: se aceptan todos.
        let todos = f.todos_los_grupos || f.grupos.len() > 64;
        let nuevos = Serie700::direcciones(config, !todos);
        let viejos: Vec<_> = self.filtros.iter().filter(|x| !nuevos.contains(x)).copied().collect();
        let faltan: Vec<_> = nuevos.iter().filter(|x| !self.filtros.contains(x)).copied().collect();
        if let Err(e) = self.admin.filtro_mac(&self.regs, self.vsi.seid, false, &viejos) {
            diario.anotar(format!("no se quitaron filtros anteriores: {}", e.texto));
        }
        self.admin.filtro_mac(&self.regs, self.vsi.seid, true, &faltan)?;
        self.filtros = nuevos;
        self.admin.promiscuo(&self.regs, self.vsi.seid, f.promiscuo, todos || f.promiscuo)
    }

    /// Lee los avisos del firmware. `true` si alguno fue del enlace.
    fn avisos_del_firmware(&mut self, diario: &mut Diario) -> bool {
        let mut enlace = false;
        for _ in 0..64 {
            let Some((codigo, p)) = self.admin.evento(&self.regs) else { break };
            if codigo == AVISO_ENLACE {
                let e = leer_enlace(&p);
                if !e.modulo && !e.arriba {
                    diario.anotar("el puerto no tiene módulo o cable");
                }
                self.enlace = Some(e);
                enlace = true;
            } else {
                diario.anotar(format!("aviso del firmware {codigo:#06x}: {:?}", parametros(&p)));
            }
        }
        enlace
    }

    fn contador48(&self, base: usize) -> u64 {
        let reg = base + self.puerto * 8;
        u64::from(self.regs.leer32(reg)) | u64::from(self.regs.leer32(reg + 4) & 0xffff) << 32
    }
}

/// De los bits de velocidad del firmware a los de la familia.
const VELOCIDADES: [(u8, u32, u32); 8] = [
    (0x02, velocidades::M100, 100),
    (0x04, velocidades::G1, 1000),
    (0x01, velocidades::G2_5, 2500),
    (0x80, velocidades::G5, 5000),
    (0x08, velocidades::G10, 10_000),
    (0x20, velocidades::G20, 20_000),
    (0x40, velocidades::G25, 25_000),
    (0x10, velocidades::G40, 40_000),
];

impl Chip for Serie700 {
    type Tx = Cuarenta<true>;
    type Rx = Cuarenta16;

    fn nombre(&self) -> String {
        let n = match self.id {
            0x1586 | 0x1589 | 0x15ff | 0x101f | 0x0dd2 => "X710 de cobre",
            0x1572 | 0x1580 | 0x1581 | 0x104e | 0x104f => "X710/XL710 10G",
            0x1583..=0x1585 => "XL710 40G",
            0x1587 | 0x1588 => "XL710 20G",
            0x158a | 0x158b | 0x0d58 => "XXV710",
            0x0cf8 => "X710 N3000",
            _ => "X722",
        };
        format!("Intel {n} ({:#06x})", self.id)
    }

    fn capacidades(&self) -> Capacidades {
        let v = VELOCIDADES.iter().filter(|(b, _, _)| self.velocidades & b != 0).fold(0u32, |a, (_, f, _)| a | *f);
        Capacidades {
            mtu_maximo: MTU_MAXIMO,
            suma_envio: true,
            suma_recepcion: true,
            segmentacion: 65_535,
            vlan: true,
            filtro: true,
            promiscuo: true,
            velocidades: v,
            despierta_magico: true,
            despierta_enlace: true,
            ..Capacidades::default()
        }
    }

    fn colas_maximas(&self) -> u16 {
        // Una potencia de dos, que es como se reparten en la VSI.
        let c = (self.recursos.colas.min(u32::from(MAX_COLAS))).max(1);
        1 << c.ilog2()
    }

    fn arrancar(&mut self, anillos: &Anillos, config: &Config, nivel: Nivel, diario: &mut Diario) -> Result<(), Fallo> {
        self.reiniciar(nivel == Nivel::Global)?;
        self.colas = anillos.colas();
        self.vectores = anillos.vectores;
        self.quita_vlan = config.vlans.is_some();
        self.mac = config.mac;
        self.hmc.programar(&self.regs, self.pf, self.colas).map_err(|f| f.en("al dar la memoria de contextos"))?;
        let seid = self.admin.vsi(&self.regs)?;
        let exponente = self.colas.max(1).next_power_of_two().ilog2();
        self.vsi = self.admin.configurar_vsi(&self.regs, seid, exponente, self.quita_vlan)?;
        self.admin.trama_maxima(&self.regs, config.trama_maxima() as u16)?;
        // El firmware deja un filtro de fábrica para la MAC propia: se quita
        // para que manden los nuestros.
        if let Err(f) = self.admin.filtro_mac(&self.regs, seid, false, &[(config.mac, None)]) {
            diario.anotar(format!("no había filtro de fábrica que quitar: {}", f.texto));
        }
        self.poner_filtros(config, diario)?;
        self.repartir()?;
        self.contexto_colas(anillos, config);
        for q in 0..self.colas {
            // Cola de la función física `pf`.
            self.regs.escribir32(0x104000 + usize::from(q) * 4, 2 | self.pf << 2);
            self.avisar_envio(q, true);
            self.regs.escribir32(0xe4000 + usize::from(q) * 4, 0);
            self.cambiar_cola(qtx_ena(q), true)?;
            self.regs.escribir32(0x128000 + usize::from(q) * 4, 0);
            self.cambiar_cola(qrx_ena(q), true)?;
        }
        self.interrupciones(anillos);
        self.enlace = Some(self.admin.enlace(&self.regs)?);
        if config.negociar != Negociar::Todo {
            self.negociar(config.negociar, diario)?;
        }
        for c in [&mut self.crc, &mut self.ilegales, &mut self.largo, &mut self.cortas, &mut self.largas, &mut self.perdidas] {
            c.reiniciado();
        }
        Ok(())
    }

    fn parar(&mut self, diario: &mut Diario) {
        if self.ausente() {
            return;
        }
        let r = &self.regs;
        r.escribir32(ICR0_ENA, 0);
        r.escribir32(DYN_CTL0, 3 << 3);
        for vector in 1..self.vectores {
            r.escribir32(dyn_ctln(vector), 3 << 3);
        }
        for q in 0..self.colas {
            r.cambiar32(0x3a000 + usize::from(q) * 4, 1 << 30, 0);
            r.cambiar32(0x3c000 + usize::from(q) * 4, 1 << 30, 0);
        }
        for q in 0..self.colas {
            self.avisar_envio(q, false);
            for (registro, que) in [(qtx_ena(q), "envío"), (qrx_ena(q), "recepción")] {
                if let Err(f) = self.cambiar_cola(registro, false) {
                    diario.avisar(format!("cola de {que} {q}: {}", f.texto));
                }
            }
        }
        // La especificación pide esperar antes de soltar la memoria.
        espera::pausa_ms(50);
        self.hmc.retirar(&self.regs);
        self.admin.apagar(&self.regs);
        self.filtros.clear();
    }

    fn ausente(&self) -> bool {
        self.regs.ausente(GLGEN_RSTAT)
    }

    fn cola_tx(&self, cola: u16, cabeza: u32) {
        self.regs.escribir32(0x108000 + usize::from(cola) * 4, cabeza);
    }

    fn cola_rx(&self, cola: u16, ultimo: u32) {
        self.regs.escribir32(0x128000 + usize::from(cola) * 4, ultimo);
    }

    fn sucesos(&mut self, diario: &mut Diario) -> Sucesos {
        let causas = self.regs.leer32(ICR0);
        let mut s = Sucesos::default();
        if causas == u32::MAX {
            return s;
        }
        if causas & CAUSA_MALICIOSO != 0 {
            let (tx, rx) = (self.regs.leer32(PF_MDET_TX), self.regs.leer32(PF_MDET_RX));
            self.regs.escribir32(PF_MDET_TX, 0xffff);
            self.regs.escribir32(PF_MDET_RX, 0xffff);
            if (tx | rx) & 1 != 0 {
                s.reiniciar = Some((Nivel::Funcion, String::from("el chip detectó una cola mal programada")));
            }
        }
        if causas & CAUSA_GLOBAL != 0 {
            s.reiniciar = Some((Nivel::Funcion, String::from("alguien pidió un reinicio global del chip")));
        }
        if causas & (CAUSA_HMC | CAUSA_PCI) != 0 {
            s.reiniciar = Some((Nivel::Funcion, format!("error de memoria o de PCIe (ICR0 {causas:#010x})")));
        }
        s.enlace = self.avisos_del_firmware(diario);
        s
    }

    fn habilitar(&mut self, vector: u32) {
        self.regs.escribir32(if vector == 0 { DYN_CTL0 } else { dyn_ctln(vector) }, HABILITAR);
    }

    fn enlace(&mut self, _diario: &mut Diario) -> EstadoEnlace {
        match self.enlace {
            Some(e) if e.arriba => EstadoEnlace {
                arriba: true,
                velocidad: VELOCIDADES.iter().find(|(b, _, _)| e.velocidad == *b).map_or(0, |v| v.2),
                duplex: 2,
            },
            _ => EstadoEnlace::default(),
        }
    }

    fn periodico(&mut self, diario: &mut Diario) -> Sucesos {
        let mut s = Sucesos::default();
        if self.regs.leer32(GLGEN_RSTAT) & 3 != 0 {
            s.reiniciar = Some((Nivel::Funcion, String::from("el chip se está reiniciando")));
            return s;
        }
        s.enlace = self.avisos_del_firmware(diario);
        s
    }

    fn filtrar(&mut self, config: &Config, diario: &mut Diario) -> Result<(), Fallo> {
        if self.quita_vlan != config.vlans.is_some() {
            self.quita_vlan = config.vlans.is_some();
            let exponente = self.colas.max(1).next_power_of_two().ilog2();
            self.vsi = self.admin.configurar_vsi(&self.regs, self.vsi.seid, exponente, self.quita_vlan)?;
        }
        self.poner_filtros(config, diario)
    }

    fn preparar_despertar(&mut self, que: Despertar) -> Result<(), Fallo> {
        // `parar` apagó la cola de administración: se enciende para esto.
        if que.magico {
            self.admin.encender(&self.regs)?;
            let hecho = self.admin.mac_de_despertar(&self.regs, self.mac);
            self.admin.apagar(&self.regs);
            hecho?;
        }
        let r = &self.regs;
        let pf = self.pf as usize * 4;
        r.cambiar32(PFPM_APM + pf, 1, u32::from(que.magico));
        r.escribir32(PFPM_WUFC + pf, u32::from(que.enlace) | u32::from(que.magico) << 1);
        Ok(())
    }

    fn negociar(&mut self, como: Negociar, _diario: &mut Diario) -> Result<(), Fallo> {
        let mut autonegociar = true;
        let bits = match como {
            Negociar::Todo => 0xff,
            Negociar::Solo(v) => VELOCIDADES.iter().filter(|(_, f, _)| v & f != 0).fold(0u8, |a, (b, _, _)| a | *b),
            Negociar::Fijo(mbps, true) => {
                autonegociar = false;
                VELOCIDADES.iter().find(|v| v.2 == mbps).map_or(0, |v| v.0)
            }
            Negociar::Fijo(_, false) => return Err(Fallo::no_soportado("medio dúplex")),
        };
        self.admin.negociar(&self.regs, bits, autonegociar)
    }

    fn contar(&mut self, c: &mut Contadores) {
        let p = self.puerto * 8;
        for (cuenta, base) in [
            (&mut self.crc, 0x300080),
            (&mut self.ilegales, 0x3000e0),
            (&mut self.largo, 0x3000a0),
            (&mut self.cortas, 0x300100),
            (&mut self.largas, 0x300120),
            (&mut self.perdidas, 0x300600),
        ] {
            cuenta.leer(u64::from(self.regs.leer32(base + p)), 32);
        }
        c.rx_perdidas = self.perdidas.total;
        c.otros = alloc::vec![
            (String::from("errores de CRC"), self.crc.total),
            (String::from("símbolos ilegales"), self.ilegales.total),
            (String::from("largo incoherente"), self.largo.total),
            (String::from("tramas cortas"), self.cortas.total),
            (String::from("tramas demasiado largas"), self.largas.total),
            (String::from("bytes recibidos por el puerto"), self.contador48(0x300000)),
            (String::from("bytes enviados por el puerto"), self.contador48(0x300680)),
        ];
    }

    fn soltar(&mut self) {
        self.admin.apagar(&self.regs);
    }

    fn describir(&self) -> String {
        let ((a, b), (c, d)) = self.version;
        format!(
            "firmware {a}.{b}, interfaz {c}.{d}; VSI {} (número {}), puerto {}, {} colas propias desde la {}\n",
            self.vsi.seid, self.vsi.numero, self.puerto, self.recursos.colas, self.recursos.primera_cola
        )
    }
}
