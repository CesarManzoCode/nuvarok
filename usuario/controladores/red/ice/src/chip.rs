//! El chip de la serie 800: reinicio, paquete DDP, colas, interrupciones,
//! filtros y contadores. Registros cotejados con los encabezados de datos de
//! Intel (I-077).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::red::{Capacidades, Contadores, Despertar, EstadoEnlace, Negociar, velocidades};
use controlador::modulo::Diario;
use controlador::pci::{Dma, Registros};
use controlador::{Causa, Fallo, espera};
use intel_ethernet::colas::BUFER;
use intel_ethernet::contadores::Corrido;
use intel_ethernet::formatos::{Cuarenta, Flexible};
use intel_ethernet::tarjeta::{Anillos, Chip, Config, MTU_MAXIMO, Nivel, Sucesos};

use crate::admin::{AVISO_ENLACE, Admin, Enlace, Puerto, Recursos, leer_enlace, u32_de};
use crate::ddp;
use crate::reparto::{self, Reparto};

const PFGEN_CTRL: usize = 0x91000;
const GLGEN_RSTCTL: usize = 0xb8180;
const GLGEN_RSTAT: usize = 0xb8188;
const GLGEN_RTRIG: usize = 0xb8190;
const GLNVM_ULD: usize = 0xb6008;
/// Todo lo que tiene que haber terminado tras un reinicio.
const ULD_HECHO: u32 = 0x33b;
const PF_FUNC_RID: usize = 0x9e880;
const OICR: usize = 0x16ca00;
const OICR_ENA: usize = 0x16c900;
const OICR_CTL: usize = 0x16ca80;
const FW_CTL: usize = 0x16c800;
const PF_MDET_RX: usize = 0x294280;
const PF_MDET_TX: [usize; 3] = [0x2d2c80, 0xfc000, 0x40800];

// Causas de OICR.
const CAUSA_MALICIOSO: u32 = 1 << 19;
const CAUSA_GLOBAL: u32 = 1 << 20;
const CAUSA_PCI: u32 = 1 << 21;
const CAUSA_HMC: u32 = 1 << 26;

/// Activar, limpiar la pendiente y no tocar la moderación.
const HABILITAR: u32 = 1 | 1 << 1 | 3 << 3;
const CAUSA_ACTIVA: u32 = 1 << 30;
/// Espera entre interrupciones de un vector, en µs.
const MODERACION_US: u32 = 50;
/// Los bits 30 y 31 dicen el ancho de banda con que arrancó el chip; con 25G el
/// ITR cuenta en pasos de 4 µs, y con 50G o más, de 2 µs.
const GL_PWR_MODE_CTL: usize = 0xb820c;
const ANCHO_25G: u32 = 3;

// Tiempo de pausa y umbral de repetición del control de flujo de enlace.
const E800_PAUSA: usize = 0x1e36e0 + 8 * 32;
const E800_UMBRAL: usize = 0x1e3800 + 8 * 32;
const E830_PAUSA: usize = 0x1e32a0;
const E830_UMBRAL: usize = 0x1e3320;
// Despertar.
const PFPM_APM: usize = 0xb8080;
const PFPM_WUFC: usize = 0x9dc00;

/// Los tipos de PHY (parte baja y alta) de cada velocidad.
const TIPOS_PHY: [(u32, u64, u64); 10] = [
    (velocidades::M100, 0x3, 0),
    (velocidades::G1, 0x7c, 0),
    (velocidades::G2_5, 0x380, 0),
    (velocidades::G5, 0xc00, 0),
    (velocidades::G10, 0x7f000, 0),
    (velocidades::G25, 0x3ff8_0000, 0),
    (velocidades::G40, 0x0000_000f_c000_0000, 0),
    (velocidades::G50, 0x0007_fff0_0000_0000, 0),
    (velocidades::G100, 0xfff8_0000_0000_0000, 0x1f),
    (velocidades::G200, 0, 0x7fe0),
];

fn u64_de(b: &[u8], d: usize) -> u64 {
    u64::from(u32_de(b, d)) | u64::from(u32_de(b, d + 4)) << 32
}

/// Los Mbit/s de cada entrada de [`TIPOS_PHY`].
const MBPS_DE_TIPOS: [u32; 10] = [100, 1000, 2500, 5000, 10_000, 25_000, 40_000, 50_000, 100_000, 200_000];

/// Las velocidades que hay en unos tipos de PHY.
fn velocidades_de(bajo: u64, alto: u64) -> u32 {
    TIPOS_PHY.iter().filter(|t| bajo & t.1 != 0 || alto & t.2 != 0).fold(0u32, |a, t| a | t.0)
}

fn dyn_ctl(vector: u32) -> usize {
    0x160000 + vector as usize * 4
}

/// Pone `ancho` bits de `valor` desde el bit `desde` de `b`.
fn poner_bits(b: &mut [u8], desde: usize, ancho: usize, valor: u64) {
    for i in 0..ancho.min(64) {
        let bit = desde + i;
        let Some(byte) = b.get_mut(bit / 8) else { return };
        if valor >> i & 1 != 0 {
            *byte |= 1 << (bit % 8);
        }
    }
}

/// Lo que filtra una regla del conmutador.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Regla {
    /// Tramas para esta dirección.
    Mac([u8; 6]),
    /// Admite esta VLAN (solo cuenta con la poda encendida).
    Vlan(u16),
    /// Todo lo que llega al puerto, de una sola estación o de grupo.
    Promiscua { grupos: bool },
}

pub struct Serie800 {
    regs: Registros,
    id: u16,
    admin: Admin,
    paquete: Vec<u8>,
    pf: u32,
    puerto: Puerto,
    recursos: Recursos,
    version: [u32; 4],
    vsi: u16,
    /// El nodo del planificador del que cuelga la cola de envío.
    rama: u32,
    colas: u16,
    /// Pares de colas de la interfaz virtual.
    colas_vsi: u16,
    reparto: Reparto,
    vectores: u32,
    enlace: Enlace,
    reglas: Vec<(Regla, u16)>,
    quita_vlan: bool,
    crc: Corrido,
    ilegales: Corrido,
    largo: Corrido,
    cortas: Corrido,
    largas: Corrido,
    perdidas: Corrido,
    /// Las velocidades que admite el PHY con su cable o módulo.
    velocidades: u32,
    mac: [u8; 6],
}

impl Serie800 {
    pub fn nueva(regs: Registros, dma: &Dma, id: u16, paquete: Vec<u8>) -> Result<Serie800, Fallo> {
        Ok(Serie800 {
            regs,
            id,
            admin: Admin::nueva(dma)?,
            paquete,
            pf: 0,
            puerto: Puerto::default(),
            recursos: Recursos::default(),
            version: [0; 4],
            vsi: 0,
            rama: 0,
            colas: 0,
            colas_vsi: 1,
            reparto: Reparto::default(),
            vectores: 1,
            enlace: Enlace::default(),
            reglas: Vec::new(),
            quita_vlan: false,
            crc: Corrido::default(),
            ilegales: Corrido::default(),
            largo: Corrido::default(),
            cortas: Corrido::default(),
            largas: Corrido::default(),
            perdidas: Corrido::default(),
            velocidades: 0,
            mac: [0; 6],
        })
    }

    pub fn apagar_admin(&mut self) {
        self.admin.apagar(&self.regs);
    }

    fn e830(&self) -> bool {
        matches!(self.id, 0x12d1..=0x12de)
    }

    fn esperar_firmware(&self) -> Result<(), Fallo> {
        let r = &self.regs;
        // El plazo lo dice el chip, en décimas de segundo, con margen.
        let decimas = u64::from(r.leer32(GLGEN_RSTCTL) & 0x3f) + 10;
        if !espera::hasta(decimas * 100_000, || r.leer32(GLGEN_RSTAT) & 3 == 0) {
            return Err(Fallo::plazo("que termine el reinicio global del chip"));
        }
        espera::bits("que el firmware termine de cargar", 3_000_000, ULD_HECHO, ULD_HECHO, || r.leer32(GLNVM_ULD))?;
        Ok(())
    }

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
        self.reglas.clear();
        self.enlace = Enlace::default();
        self.colas = 0;
        self.reparto = Reparto::default();
        self.admin.encender(&self.regs)?;
        self.version = self.admin.version(&self.regs)?;
        self.admin.salir_de_pxe(&self.regs);
        self.recursos = self.admin.recursos(&self.regs)?;
        self.puerto = self.admin.puerto(&self.regs)?;
        Ok(())
    }

    /// Carga el paquete DDP (queda en el chip hasta un reinicio global).
    fn segmento_y_firma(&self) -> (u32, u32) {
        if self.e830() { (0x17, 3) } else { (0x10, 1) }
    }

    fn cargar_paquete(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        // Segmento de configuración y firma de cada familia.
        let (tipo, firma) = self.segmento_y_firma();
        let pasos = ddp::pasos(&self.paquete, tipo, firma)?;
        if self.admin.cargar(&self.regs, &pasos)? {
            diario.anotar(format!("paquete DDP cargado, {} búferes", pasos.len()));
        } else {
            diario.anotar("el paquete DDP ya estaba cargado");
        }
        Ok(())
    }

    pub fn identificar(&mut self, diario: &mut Diario) -> Result<[u8; 6], Fallo> {
        if self.regs.ausente(GLGEN_RSTAT) {
            return Err(Fallo::ausente("al leer el estado del chip"));
        }
        self.pf = self.regs.leer32(PF_FUNC_RID) & 7;
        self.reiniciar(false)?;
        let [_, _, fw, api] = self.version;
        diario.anotar(format!(
            "firmware {}.{}, interfaz {}.{}, puerto {}",
            fw & 0xffff,
            fw >> 16,
            api & 0xffff,
            api >> 16,
            self.puerto.lport
        ));
        let mac = self.admin.mac(&self.regs)?;
        self.leer_phy(diario);
        self.cargar_paquete(diario)?;
        self.admin.apagar(&self.regs);
        Ok(mac)
    }

    fn leer_phy(&mut self, diario: &mut Diario) {
        match self.admin.capacidades_phy(&self.regs, self.puerto.lport) {
            Ok(c) => self.velocidades = velocidades_de(u64_de(&c, 0), u64_de(&c, 8)),
            Err(f) => diario.anotar(format!("no se leyó lo que admite el PHY: {}", f.texto)),
        }
    }

    /// Configura el PHY para autonegociar solo `pedidas`, con la corrección de
    /// errores (FEC) que el cable o el módulo admitan, elegida en automático.
    fn anunciar(&mut self, pedidas: u32) -> Result<(), Fallo> {
        let c = self.admin.capacidades_phy(&self.regs, self.puerto.lport)?;
        let (mut bajo, mut alto) = (0u64, 0u64);
        for t in TIPOS_PHY.iter().filter(|t| pedidas & t.0 != 0) {
            bajo |= u64_de(&c, 0) & t.1;
            alto |= u64_de(&c, 8) & t.2;
        }
        if bajo == 0 && alto == 0 {
            return Err(Fallo::nuevo(Causa::Argumento, "el puerto no admite ninguna de las velocidades pedidas"));
        }
        let mut d = [0u8; 24];
        d[0..8].copy_from_slice(&bajo.to_le_bytes());
        d[8..16].copy_from_slice(&alto.to_le_bytes());
        // Las capacidades leídas, con el enlace encendido y que se aplique solo.
        d[16] = (c[16] | 0x08 | 0x20) & 0xef;
        // Bajo consumo y EEE, como estaban.
        d[17..22].copy_from_slice(&c[17..22]);
        // Opciones de FEC y exigencia de módulo, como las da el PHY.
        d[22] = c[36];
        d[23] = c[37];
        self.admin.configurar_phy(&self.regs, self.puerto.lport, &mut d)
    }

    fn propiedades(&self) -> [u8; 128] {
        let mut b = [0u8; 128];
        // Conmutación, seguridad, VLAN, tablas de prioridad y reparto de colas.
        b[0..2].copy_from_slice(&0x0177u16.to_le_bytes());
        b[2] = self.puerto.conmutador as u8;
        // Red encendida; con VLAN pedidas, además se podan las que no estén.
        b[4] = 0x10 | u8::from(self.quita_vlan);
        // Admite con y sin etiqueta; quitarla a la llegada o no tocarla.
        b[12] = 0x03 | if self.quita_vlan { 0x00 } else { 0x18 };
        for d in [16, 20, 84] {
            b[d..d + 4].copy_from_slice(&0x00fa_c688u32.to_le_bytes());
        }
        // Colas contiguas desde la 0: en la única clase van la primera y el
        // exponente de la cuenta, redondeada a potencia de dos.
        b[32..34].copy_from_slice(&self.colas_vsi.to_le_bytes());
        let exponente = self.colas_vsi.next_power_of_two().trailing_zeros() as u16;
        b[62..64].copy_from_slice(&(exponente << 11).to_le_bytes());
        // Tabla de reparto de la función física.
        b[78] = 0x02;
        b
    }

    /// La regla como la quiere el firmware: cabecera, a dónde va y una trama de
    /// muestra con lo que ha de coincidir.
    fn escribir_regla(&self, regla: Regla) -> [u8; 32] {
        let mut b = [0u8; 32];
        let vsi = u32::from(self.vsi) << 4;
        let mut muestra = [2, 0, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0x81, 0, 0, 0];
        // Tipo (0 recepción, 1 envío), receta, origen y acción.
        let (tipo, receta, origen, accion) = match regla {
            Regla::Mac(mac) => {
                muestra[..6].copy_from_slice(&mac);
                // Las de grupo salen además por el puerto.
                let fuera = if mac[0] & 1 != 0 { 1 << 3 } else { 0 };
                (1u16, 1u16, self.vsi, vsi | 1 << 17 | 1 << 2 | fuera)
            }
            Regla::Vlan(v) => {
                muestra[14..16].copy_from_slice(&v.to_be_bytes());
                (1, 4, self.vsi, vsi | 0x2 | 1 << 15 | 1 << 16 | 1 << 3)
            }
            Regla::Promiscua { grupos } => {
                muestra[0] |= u8::from(grupos);
                (0, 3, u16::from(self.puerto.lport), vsi | 1 << 17)
            }
        };
        b[0..2].copy_from_slice(&tipo.to_le_bytes());
        b[4..6].copy_from_slice(&receta.to_le_bytes());
        b[6..8].copy_from_slice(&origen.to_le_bytes());
        b[8..12].copy_from_slice(&accion.to_le_bytes());
        b[14..16].copy_from_slice(&16u16.to_le_bytes());
        b[16..32].copy_from_slice(&muestra);
        b
    }

    fn poner_reglas(&mut self, config: &Config, diario: &mut Diario) -> Result<(), Fallo> {
        let f = &config.filtro;
        let grupos = f.todos_los_grupos || f.grupos.len() > 64 || f.promiscuo;
        let mut quiere = alloc::vec![Regla::Mac(config.mac), Regla::Mac([0xff; 6])];
        quiere.extend(f.direcciones.iter().take(16).map(|&m| Regla::Mac(m)));
        if grupos {
            quiere.push(Regla::Promiscua { grupos: true });
        } else {
            quiere.extend(f.grupos.iter().map(|&m| Regla::Mac(m)));
        }
        if f.promiscuo {
            quiere.push(Regla::Promiscua { grupos: false });
        }
        if let Some(v) = &config.vlans {
            // La 0: las tramas sin etiqueta.
            quiere.push(Regla::Vlan(0));
            quiere.extend(v.iter().filter(|&&v| v != 0).take(64).map(|&v| Regla::Vlan(v)));
        }
        let mut sobran = Vec::new();
        self.reglas.retain(|&(r, i)| {
            let queda = quiere.contains(&r);
            if !queda {
                sobran.push(i);
            }
            queda
        });
        for i in sobran {
            if let Err(e) = self.admin.quitar_regla(&self.regs, i) {
                diario.anotar(format!("no se quitó una regla: {}", e.texto));
            }
        }
        for regla in quiere {
            if self.reglas.iter().any(|x| x.0 == regla) {
                continue;
            }
            let mut b = self.escribir_regla(regla);
            match self.admin.poner_regla(&self.regs, &mut b) {
                Ok(i) => self.reglas.push((regla, i)),
                Err(e) if matches!(regla, Regla::Promiscua { .. }) => {
                    diario.anotar(format!("sin modo promiscuo o sin todos los grupos: {}", e.texto));
                }
                Err(e) => return Err(e.en(&format!("al poner la regla {regla:?}"))),
            }
        }
        Ok(())
    }

    fn cambiar_rx(&self, cola: u16, encender: bool) -> Result<(), Fallo> {
        let r = &self.regs;
        let reg = 0x120000 + usize::from(cola) * 4;
        r.cambiar32(reg, if encender { 0 } else { 1 }, if encender { 1 } else { 0 });
        let quiere = if encender { 5 } else { 0 };
        if !espera::hasta(1_000_000, || r.leer32(reg) & 5 == quiere) {
            return Err(Fallo::plazo(if encender { "que se encienda la recepción" } else { "que se apague la recepción" }));
        }
        Ok(())
    }

    fn cola_de_recepcion(&mut self, q: u16, dir: u64, entradas: u32, trama: u32) -> Result<(), Fallo> {
        let mut c = [0u8; 32];
        poner_bits(&mut c, 32, 57, dir / 128);
        poner_bits(&mut c, 89, 13, u64::from(entradas));
        poner_bits(&mut c, 102, 7, BUFER as u64 >> 7);
        // Descriptores de 32 bytes, sin CRC, con la etiqueta y con lectura
        // adelantada.
        poner_bits(&mut c, 116, 1, 1);
        poner_bits(&mut c, 117, 1, 1);
        poner_bits(&mut c, 119, 1, 1);
        poner_bits(&mut c, 174, 14, u64::from(trama));
        poner_bits(&mut c, 198, 3, 2);
        poner_bits(&mut c, 201, 1, 1);
        let r = &self.regs;
        // El formato flexible de la tarjeta de red (número 2).
        r.escribir32(0x480000 + usize::from(q) * 4, 2 | 3 << 8);
        for (i, p) in c.chunks_exact(4).enumerate() {
            r.escribir32(0x280000 + i * 8192 + usize::from(q) * 4, u32::from_le_bytes([p[0], p[1], p[2], p[3]]));
        }
        r.escribir32(0x290000 + usize::from(q) * 4, 0);
        self.cambiar_rx(q, true)
    }

    fn cola_de_envio(&mut self, q: u16, dir: u64, entradas: u32) -> Result<(), Fallo> {
        let mut c = [0u8; 22];
        poner_bits(&mut c, 0, 57, dir / 128);
        poner_bits(&mut c, 57, 3, u64::from(self.puerto.lport));
        poner_bits(&mut c, 65, 3, u64::from(self.pf));
        // Cola de la función física.
        poner_bits(&mut c, 78, 2, 2);
        poner_bits(&mut c, 80, 10, u64::from(self.vsi));
        poner_bits(&mut c, 135, 13, u64::from(entradas));
        // Con segmentación TCP.
        poner_bits(&mut c, 152, 1, 1);
        poner_bits(&mut c, 153, 11, u64::from(q));
        poner_bits(&mut c, 164, 1, 1);
        self.regs.escribir32(0x2c0000 + usize::from(q) * 4, 0);
        self.admin.anadir_cola_tx(&self.regs, self.rama, q, &c)
    }

    fn repartir(&mut self) -> Result<(), Fallo> {
        self.admin.repartir(&self.regs, self.vsi, self.colas, self.recursos.tabla_de_reparto)?;
        let (segmento, _) = self.segmento_y_firma();
        reparto::programar(&mut self.admin, &self.regs, &self.paquete, segmento, self.pf, self.vsi, &mut self.reparto)
    }

    fn avisos_del_firmware(&mut self, diario: &mut Diario) -> bool {
        let mut enlace = false;
        for _ in 0..64 {
            let Some((codigo, datos)) = self.admin.evento(&self.regs) else { break };
            if codigo == AVISO_ENLACE {
                self.enlace = leer_enlace(&datos);
                if !self.enlace.modulo && !self.enlace.arriba {
                    diario.anotar("el puerto no tiene módulo o cable");
                }
                enlace = true;
            } else {
                diario.anotar(format!("aviso del firmware {codigo:#06x}"));
            }
        }
        enlace
    }
}

/// Los bits de velocidad del firmware (del 0 en adelante) en Mbit/s.
const VELOCIDADES: [u32; 12] = [10, 100, 1000, 2500, 5000, 10_000, 20_000, 25_000, 40_000, 50_000, 100_000, 200_000];

impl Chip for Serie800 {
    type Tx = Cuarenta<false>;
    type Rx = Flexible;

    fn nombre(&self) -> String {
        let n = match self.id {
            0x1591..=0x159b => "E810",
            0x124c..=0x124f | 0x151d | 0x188a..=0x188e => "E823",
            0x12d1..=0x12de => "E830",
            _ => "E822",
        };
        format!("Intel {n} ({:#06x})", self.id)
    }

    fn capacidades(&self) -> Capacidades {
        let trama = self.recursos.trama_maxima;
        Capacidades {
            mtu_maximo: if trama > 26 { (trama - 26).min(u32::from(MTU_MAXIMO)) as u16 } else { 9000 },
            suma_envio: true,
            suma_recepcion: true,
            segmentacion: 65_535,
            vlan: true,
            filtro: true,
            promiscuo: true,
            velocidades: self.velocidades,
            despierta_magico: true,
            despierta_enlace: true,
            ..Capacidades::default()
        }
    }

    fn colas_maximas(&self) -> u16 {
        4
    }

    fn arrancar(&mut self, anillos: &Anillos, config: &Config, nivel: Nivel, diario: &mut Diario) -> Result<(), Fallo> {
        self.reiniciar(nivel == Nivel::Global)?;
        self.cargar_paquete(diario)?;
        self.vectores = anillos.vectores;
        self.quita_vlan = config.vlans.is_some();
        let (pausa, umbral) = if self.e830() { (E830_PAUSA, E830_UMBRAL) } else { (E800_PAUSA, E800_UMBRAL) };
        let (pausa, umbral) = (self.regs.leer32(pausa) as u16, self.regs.leer32(umbral) as u16);
        self.admin.trama_maxima(&self.regs, config.trama_maxima() as u16, pausa, umbral)?;
        if let Err(f) = self.admin.vlan_sencilla(&self.regs) {
            diario.avisar(format!("no se fijó el modo de una VLAN: {}", f.texto));
        }
        self.mac = config.mac;
        self.colas_vsi = anillos.colas().max(1);
        let mut p = self.propiedades();
        self.vsi = self.admin.crear_vsi(&self.regs, &mut p).map_err(|f| f.en("al crear la interfaz virtual"))?;
        self.poner_reglas(config, diario)?;
        self.rama = self.admin.rama_de_envio(&self.regs, self.puerto.lport).map_err(|f| f.en("al armar el planificador de envío"))?;
        for (q, (&tx, &rx)) in anillos.tx.iter().zip(&anillos.rx).enumerate() {
            let q = q as u16;
            self.cola_de_envio(q, tx, anillos.entradas())?;
            self.cola_de_recepcion(q, rx, anillos.entradas(), config.trama_maxima())?;
            self.colas = q + 1;
        }
        if self.colas > 1
            && let Err(f) = self.repartir()
        {
            diario.avisar(format!("sin reparto entre colas, todo llega a la primera: {}", f.texto));
        }
        let r = &self.regs;
        for q in 0..self.colas {
            let vector = anillos.vector(q);
            r.escribir32(0x150000 + usize::from(q) * 4, vector | CAUSA_ACTIVA);
            r.escribir32(0x140000 + usize::from(q) * 4, vector | CAUSA_ACTIVA);
        }
        let paso = if r.leer32(GL_PWR_MODE_CTL) >> 30 == ANCHO_25G { 4 } else { 2 };
        for q in 0..self.colas {
            r.escribir32(0x154000 + anillos.vector(q) as usize * 4, MODERACION_US / paso);
        }
        r.escribir32(OICR_ENA, 0);
        let _ = r.leer32(OICR);
        r.escribir32(OICR_ENA, CAUSA_MALICIOSO | CAUSA_GLOBAL | CAUSA_PCI | CAUSA_HMC);
        // Las causas varias y la cola de administración, al vector 0.
        r.escribir32(OICR_CTL, CAUSA_ACTIVA);
        r.escribir32(FW_CTL, CAUSA_ACTIVA);
        for v in 0..self.vectores {
            r.escribir32(dyn_ctl(v), HABILITAR);
        }
        self.enlace = self.admin.enlace(&self.regs, self.puerto.lport)?;
        self.leer_phy(diario);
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
        r.escribir32(OICR_ENA, 0);
        r.escribir32(FW_CTL, 0);
        r.escribir32(OICR_CTL, 0);
        for v in 0..self.vectores {
            r.escribir32(dyn_ctl(v), 3 << 3);
        }
        for q in 0..self.colas {
            r.escribir32(0x150000 + usize::from(q) * 4, 0);
            r.escribir32(0x140000 + usize::from(q) * 4, 0);
        }
        if let Err(f) = reparto::deshacer(&mut self.admin, &self.regs, &mut self.reparto) {
            diario.avisar(format!("no se deshizo el reparto entre colas: {}", f.texto));
        }
        for q in 0..self.colas {
            if let Err(f) = self.admin.quitar_cola_tx(&self.regs, self.rama, q) {
                diario.avisar(format!("la cola de envío {q} no se quitó: {}", f.texto));
            }
            if let Err(f) = self.cambiar_rx(q, false) {
                diario.avisar(f.texto);
            }
        }
        self.colas = 0;
        self.admin.apagar(&self.regs);
        self.reglas.clear();
        // Lo que no se haya podido apagar lo apaga el reinicio de la función.
        self.regs.cambiar32(PFGEN_CTRL, 0, 1);
        espera::hasta(1_000_000, || self.regs.leer32(PFGEN_CTRL) & 1 == 0);
    }

    fn ausente(&self) -> bool {
        self.regs.ausente(GLGEN_RSTAT)
    }

    fn cola_tx(&self, cola: u16, cabeza: u32) {
        self.regs.escribir32(0x2c0000 + usize::from(cola) * 4, cabeza);
    }

    fn cola_rx(&self, cola: u16, ultimo: u32) {
        self.regs.escribir32(0x290000 + usize::from(cola) * 4, ultimo);
    }

    fn sucesos(&mut self, diario: &mut Diario) -> Sucesos {
        let causas = self.regs.leer32(OICR);
        let mut s = Sucesos::default();
        if causas == u32::MAX {
            return s;
        }
        if causas & CAUSA_MALICIOSO != 0 {
            let mut mio = false;
            for reg in PF_MDET_TX.into_iter().chain([PF_MDET_RX]) {
                if self.regs.leer32(reg) & 1 != 0 {
                    mio = true;
                    self.regs.escribir32(reg, 0xffff);
                }
            }
            if mio {
                s.reiniciar = Some((Nivel::Funcion, String::from("el chip detectó una cola mal programada")));
            }
        }
        if causas & CAUSA_GLOBAL != 0 {
            s.reiniciar = Some((Nivel::Funcion, String::from("alguien pidió un reinicio global del chip")));
        }
        if causas & (CAUSA_HMC | CAUSA_PCI) != 0 {
            s.reiniciar = Some((Nivel::Funcion, format!("error de memoria o de PCIe (OICR {causas:#010x})")));
        }
        s.enlace = self.avisos_del_firmware(diario);
        s
    }

    fn habilitar(&mut self, vector: u32) {
        self.regs.escribir32(dyn_ctl(vector), HABILITAR);
    }

    fn enlace(&mut self, _diario: &mut Diario) -> EstadoEnlace {
        if !self.enlace.arriba {
            return EstadoEnlace::default();
        }
        let velocidad = (0..VELOCIDADES.len()).find(|&i| self.enlace.velocidad >> i & 1 != 0).map_or(0, |i| VELOCIDADES[i]);
        EstadoEnlace { arriba: true, velocidad, duplex: 2 }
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
            let mut p = self.propiedades();
            self.admin.cambiar_vsi(&self.regs, self.vsi, &mut p)?;
        }
        self.poner_reglas(config, diario)
    }

    fn negociar(&mut self, como: Negociar, diario: &mut Diario) -> Result<(), Fallo> {
        let pedidas = match como {
            Negociar::Todo => u32::MAX,
            Negociar::Solo(v) => v,
            // El firmware no apaga la autonegociación: se deja un solo tipo de
            // velocidad, que es como queda fijada.
            Negociar::Fijo(mbps, true) => {
                diario.anotar(format!("velocidad limitada a {mbps} Mbit/s"));
                MBPS_DE_TIPOS.iter().zip(&TIPOS_PHY).find(|(m, _)| **m == mbps).map_or(0, |(_, t)| t.0)
            }
            Negociar::Fijo(_, false) => return Err(Fallo::no_soportado("medio dúplex")),
        };
        self.anunciar(pedidas)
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
        r.cambiar32(PFPM_APM, 1, u32::from(que.magico));
        r.escribir32(PFPM_WUFC, u32::from(que.enlace) | u32::from(que.magico) << 1);
        Ok(())
    }

    fn contar(&mut self, c: &mut Contadores) {
        let p = usize::from(self.puerto.lport & 7) * 8;
        for (cuenta, reg) in [
            (&mut self.crc, 0x380100 + p),
            (&mut self.ilegales, 0x3801c0 + p),
            (&mut self.largo, 0x380140 + p),
            (&mut self.cortas, 0x380200 + p),
            (&mut self.largas, 0x380240 + p),
            (&mut self.perdidas, 0x294c04 + usize::from(self.vsi.min(767)) * 4),
        ] {
            cuenta.leer(u64::from(self.regs.leer32(reg)), 32);
        }
        c.rx_perdidas = self.perdidas.total;
        c.otros = alloc::vec![
            (String::from("errores de CRC"), self.crc.total),
            (String::from("símbolos ilegales"), self.ilegales.total),
            (String::from("largo incoherente"), self.largo.total),
            (String::from("tramas cortas"), self.cortas.total),
            (String::from("tramas demasiado largas"), self.largas.total),
        ];
    }

    fn soltar(&mut self) {
        self.admin.apagar(&self.regs);
    }

    fn describir(&self) -> String {
        let [_, _, fw, api] = self.version;
        format!(
            "firmware {}.{}, interfaz {}.{}; VSI {}, puerto {}, conmutador {}, {} vectores de la función\n",
            fw & 0xffff,
            fw >> 16,
            api & 0xffff,
            api >> 16,
            self.vsi,
            self.puerto.lport,
            self.puerto.conmutador,
            self.recursos.vectores
        )
    }
}
