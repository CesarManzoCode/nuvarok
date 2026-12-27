//! Los registros de gVNIC, su cola de órdenes y lo que el aparato dice de sí.
//! Registros, órdenes y descriptores GQI van en big endian.

use alloc::format;
use alloc::vec;
use alloc::vec::Vec;

use controlador::pci::{Coherente, Dma, Registros, dma};
use controlador::{Causa, Fallo, espera};

pub const ESTADO_APARATO: usize = 0;
pub const MAX_COLAS_TX: usize = 8;
pub const MAX_COLAS_RX: usize = 12;
const ORDENES_PFN: usize = 16;
const ORDENES_TIMBRE: usize = 20;
const ORDENES_HECHAS: usize = 24;
pub const VERSION_CONTROLADOR: usize = 31;
/// Bits del estado del aparato.
pub const PIDE_REINICIO: u32 = 1 << 1;
pub const ENLACE: u32 = 1 << 2;
pub const LARGO_REGISTROS: usize = 44;

/// Códigos de las órdenes.
pub mod op {
    pub const DESCRIBIR: u32 = 0x1;
    pub const CONFIGURAR_RECURSOS: u32 = 0x2;
    pub const REGISTRAR_PAGINAS: u32 = 0x3;
    pub const SOLTAR_PAGINAS: u32 = 0x4;
    pub const CREAR_TX: u32 = 0x5;
    pub const CREAR_RX: u32 = 0x6;
    pub const DESTRUIR_TX: u32 = 0x7;
    pub const DESTRUIR_RX: u32 = 0x8;
    pub const SOLTAR_RECURSOS: u32 = 0x9;
    pub const CONFIGURAR_RSS: u32 = 0xa;
    pub const FIJAR_PARAMETRO: u32 = 0xb;
    pub const VELOCIDAD: u32 = 0xd;
    pub const MAPA_DE_TIPOS: u32 = 0xe;
    pub const COMPATIBILIDAD: u32 = 0xf;
}

const PAGINA: usize = 4096;
const CASILLA: usize = 64;
const CASILLAS: u32 = (PAGINA / CASILLA) as u32;

pub fn leer(regs: &Registros, r: usize) -> u32 {
    u32::from_be(regs.leer32(r))
}

pub fn escribir(regs: &Registros, r: usize, v: u32) {
    regs.escribir32(r, v.to_be());
}

/// Una orden: código, estado (lo escribe el aparato) y 56 bytes de argumentos.
pub struct Orden([u8; CASILLA]);

impl Orden {
    pub fn nueva(codigo: u32) -> Orden {
        let mut o = [0u8; CASILLA];
        o[..4].copy_from_slice(&codigo.to_be_bytes());
        Orden(o)
    }

    /// `d`: desplazamiento dentro de los argumentos.
    fn poner(mut self, d: usize, bytes: &[u8]) -> Orden {
        if let Some(lugar) = self.0.get_mut(8 + d..8 + d + bytes.len()) {
            lugar.copy_from_slice(bytes);
        }
        self
    }

    pub fn u8(self, d: usize, v: u8) -> Orden {
        self.poner(d, &[v])
    }

    pub fn u16(self, d: usize, v: u16) -> Orden {
        self.poner(d, &v.to_be_bytes())
    }

    pub fn u32(self, d: usize, v: u32) -> Orden {
        self.poner(d, &v.to_be_bytes())
    }

    pub fn u64(self, d: usize, v: u64) -> Orden {
        self.poner(d, &v.to_be_bytes())
    }
}

fn nombre_estado(e: u32) -> &'static str {
    match e {
        0 => "sin contestar",
        0xffff_fff0 => "abortada",
        0xffff_fff1 => "ya existe",
        0xffff_fff2 => "cancelada",
        0xffff_fff3 => "pérdida de datos",
        0xffff_fff4 => "plazo vencido",
        0xffff_fff5 => "condición previa no cumplida",
        0xffff_fff6 => "error interno",
        0xffff_fff7 => "argumento inválido",
        0xffff_fff8 => "no encontrado",
        0xffff_fff9 => "fuera de rango",
        0xffff_fffa => "permiso denegado",
        0xffff_fffb => "sin autenticar",
        0xffff_fffc => "recursos agotados",
        0xffff_fffd => "no disponible",
        0xffff_fffe => "no implementada",
        _ => "error desconocido",
    }
}

/// Reinicia el aparato: suelta todo lo que se le dio, incluida la cola de
/// órdenes. Termina cuando el registro se lee en cero.
pub fn reiniciar(regs: &Registros) -> Result<(), Fallo> {
    escribir(regs, ORDENES_PFN, 0);
    espera::exigir("que gVNIC suelte la cola de órdenes (ADMINQ_PFN en 0)", 5_000_000, || leer(regs, ORDENES_PFN) == 0)
}

/// La cola de órdenes: una página de 64 casillas y dos contadores.
pub struct Ordenes {
    mem: Coherente,
    producidas: u32,
}

impl Ordenes {
    pub fn nueva(regs: &Registros, dma: &Dma) -> Result<Ordenes, Fallo> {
        let mem = dma.coherente(PAGINA)?;
        let pfn = u32::try_from(mem.bus() / PAGINA as u64)
            .map_err(|_| Fallo::protocolo(format!("la cola de órdenes quedó en {:#x}, fuera de lo que admite el registro", mem.bus())))?;
        escribir(regs, ORDENES_PFN, pfn);
        Ok(Ordenes { mem, producidas: 0 })
    }

    /// Entrega una orden y espera su respuesta.
    pub fn ejecutar(&mut self, regs: &Registros, orden: Orden, que: &str) -> Result<(), Fallo> {
        let casilla = (self.producidas % CASILLAS) as usize * CASILLA;
        self.mem.copiar_a(casilla, &orden.0);
        dma::publicar();
        self.producidas = self.producidas.wrapping_add(1);
        escribir(regs, ORDENES_TIMBRE, self.producidas);
        let hasta = self.producidas;
        if !espera::hasta(2_000_000, || leer(regs, ORDENES_HECHAS) == hasta) {
            return Err(Fallo::plazo(&format!(
                "la orden «{}» de gVNIC (contador en {}, se esperaba {})",
                que,
                leer(regs, ORDENES_HECHAS),
                hasta
            )));
        }
        dma::recoger();
        match u32::from_be(self.mem.leer32(casilla + 4)) {
            1 => Ok(()),
            e => {
                let causa = if e == 0xffff_fffe { Causa::NoSoportado } else { Causa::Rechazado };
                Err(Fallo::nuevo(causa, format!("la orden «{}» de gVNIC falló: {} ({:#010x})", que, nombre_estado(e), e)))
            }
        }
    }
}

/// Cómo son las colas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Formato {
    GqiRda,
    GqiQpl,
    DqoRda,
}

impl Formato {
    /// El número que se le dice al aparato.
    pub fn codigo(self) -> u8 {
        match self {
            Formato::GqiRda => 1,
            Formato::GqiQpl => 2,
            Formato::DqoRda => 3,
        }
    }

    pub fn nombre(self) -> &'static str {
        match self {
            Formato::GqiRda => "GQI-RDA",
            Formato::GqiQpl => "GQI-QPL",
            Formato::DqoRda => "DQO-RDA",
        }
    }
}

/// El descriptor del aparato y sus opciones.
#[derive(Clone, Copy, Debug)]
pub struct Descripcion {
    pub formato: Formato,
    pub max_paginas: u64,
    pub entradas_tx: u16,
    pub entradas_rx: u16,
    pub colas_por_defecto: u16,
    pub mtu_maximo: u16,
    pub contadores: u16,
    /// En GQI-QPL, las casillas de datos de cada cola de recepción.
    pub paginas_rx: u16,
    pub mac: [u8; 6],
    /// Tamaño de la clave y de la tabla RSS; 0 si no se configura.
    pub rss_clave: u16,
    pub rss_tabla: u16,
}

fn be16(d: &[u8], en: usize) -> u16 {
    d.get(en..en + 2).map_or(0, |b| u16::from_be_bytes([b[0], b[1]]))
}

fn be32(d: &[u8], en: usize) -> u32 {
    d.get(en..en + 4).map_or(0, |b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

const SUP_JUMBO: u32 = 1 << 2;
const SUP_RSS: u32 = 1 << 7;

/// Lee el descriptor de 40 bytes y la lista de opciones que le sigue.
fn interpretar(d: &[u8]) -> Result<Descripcion, Fallo> {
    let total = usize::from(be16(d, 32)).min(d.len());
    let opciones = be16(d, 30);
    if total < 40 {
        return Err(Fallo::protocolo(format!("el descriptor de gVNIC dice medir {} bytes", total)));
    }
    // Por formato: (presente, máscara de lo que admite).
    let (mut gqi_rda, mut gqi_qpl, mut dqo_rda, mut solo_dqo_qpl) = (None, None, None, false);
    let (mut jumbo, mut rss) = (None, None);
    let mut en = 40;
    for _ in 0..opciones {
        if en + 8 > total {
            return Err(Fallo::protocolo("las opciones del aparato se salen de su descriptor"));
        }
        let (id, largo) = (be16(d, en), usize::from(be16(d, en + 2)));
        let exige = be32(d, en + 4);
        let cuerpo = en + 8;
        if cuerpo + largo > total {
            return Err(Fallo::protocolo(format!("la opción {:#x} del aparato se sale de su descriptor", id)));
        }
        // Una opción que exige algo que no se conoce no se usa.
        if exige == 0 {
            let admite = if largo >= 4 { be32(d, cuerpo) } else { 0 };
            match id {
                0x1 => gqi_rda = gqi_rda.or(Some(0)),
                0x2 if largo >= 4 => gqi_rda = Some(admite),
                0x3 if largo >= 4 => gqi_qpl = Some(admite),
                0x4 if largo >= 8 => dqo_rda = Some(admite),
                0x7 => solo_dqo_qpl = true,
                0x8 if largo >= 8 => jumbo = Some((admite, be16(d, cuerpo + 4))),
                0xe if largo >= 8 => rss = Some((admite, be16(d, cuerpo + 4), be16(d, cuerpo + 6))),
                _ => {}
            }
        }
        en = cuerpo + largo;
    }
    let (formato, admite) = if let Some(m) = dqo_rda {
        (Formato::DqoRda, m)
    } else if let Some(m) = gqi_rda {
        (Formato::GqiRda, m)
    } else if let Some(m) = gqi_qpl {
        (Formato::GqiQpl, m)
    } else {
        return Err(Fallo::no_soportado(if solo_dqo_qpl {
            "gVNIC solo ofrece colas DQO-QPL, que este controlador no tiene"
        } else {
            "gVNIC no ofrece ningún formato de cola conocido"
        }));
    };
    let mut mac = [0u8; 6];
    mac.copy_from_slice(&d[24..30]);
    let mut desc = Descripcion {
        formato,
        max_paginas: u64::from(be32(d, 0)) << 32 | u64::from(be32(d, 4)),
        entradas_tx: be16(d, 10),
        entradas_rx: be16(d, 12),
        colas_por_defecto: be16(d, 14),
        mtu_maximo: be16(d, 16),
        contadores: be16(d, 18),
        paginas_rx: be16(d, 22),
        mac,
        rss_clave: 0,
        rss_tabla: 0,
    };
    if let Some((mascara, maximo)) = jumbo
        && (mascara | admite) & SUP_JUMBO != 0
    {
        desc.mtu_maximo = maximo;
    }
    if let Some((mascara, clave, tabla)) = rss
        && (mascara | admite) & SUP_RSS != 0
    {
        (desc.rss_clave, desc.rss_tabla) = (clave, tabla);
    }
    for (que, n) in [("envío", desc.entradas_tx), ("recepción", desc.entradas_rx)] {
        if !n.is_power_of_two() || !(64..=8192).contains(&n) {
            return Err(Fallo::protocolo(format!("el aparato pide colas de {} de {} entradas", que, n)));
        }
    }
    if desc.contadores == 0 || desc.contadores > 4096 {
        return Err(Fallo::protocolo(format!("el aparato dice tener {} contadores de sucesos", desc.contadores)));
    }
    Ok(desc)
}

pub fn describir(ordenes: &mut Ordenes, regs: &Registros, dma: &Dma) -> Result<Descripcion, Fallo> {
    let mem = dma.coherente(PAGINA)?;
    let orden = Orden::nueva(op::DESCRIBIR).u64(0, mem.bus()).u32(8, 1).u32(12, PAGINA as u32);
    ordenes.ejecutar(regs, orden, "describir el aparato")?;
    let mut copia: Vec<u8> = vec![0; PAGINA];
    mem.copiar_de(0, &mut copia);
    interpretar(&copia)
}

/// Le dice al aparato qué formatos sabe usar este controlador. El tipo de
/// sistema va en 0: no es ninguno de los que la interfaz nombra.
pub fn compatibilidad(ordenes: &mut Ordenes, regs: &Registros, dma: &Dma) -> Result<(), Fallo> {
    const LARGO: usize = 4 + 12 + 4 * 8 + 2 * 128;
    let mem = dma.coherente(PAGINA)?;
    // Bits de capacidad: GQI-QPL (0), GQI-RDA (1) y DQO-RDA (3).
    let capacidades: u64 = 1 << 0 | 1 << 1 | 1 << 3;
    mem.copiar_a(16, &capacidades.to_be_bytes());
    mem.copiar_a(48, b"Nuvarok");
    let orden = Orden::nueva(op::COMPATIBILIDAD).u64(0, LARGO as u64).u64(8, mem.bus());
    ordenes.ejecutar(regs, orden, "declarar la compatibilidad")
}

/// La velocidad del enlace en Mbit/s.
pub fn velocidad(ordenes: &mut Ordenes, regs: &Registros, dma: &Dma) -> Result<u32, Fallo> {
    let mem = dma.coherente(PAGINA)?;
    ordenes.ejecutar(regs, Orden::nueva(op::VELOCIDAD).u64(0, mem.bus()), "leer la velocidad del enlace")?;
    Ok(u32::try_from(u64::from_be(mem.leer64(0))).unwrap_or(u32::MAX))
}
