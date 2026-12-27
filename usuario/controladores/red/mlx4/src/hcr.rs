//! La cola de órdenes al firmware. La función física usa los registros HCR del
//! BAR 0; una virtual no tiene HCR: deja la orden en una página propia (VHCR)
//! y la anuncia por el canal de comunicación del BAR 2, que atiende la física.
//! Se espera cada respuesta mirando, sin interrupciones.

use alloc::format;
use alloc::vec::Vec;

use controlador::pci::dma::{publicar, recoger};
use controlador::pci::{Coherente, Dma, Registros};
use controlador::{Fallo, espera};

/// Códigos de operación.
pub mod op {
    pub const QUERY_DEV_CAP: u16 = 0x3;
    pub const QUERY_FW: u16 = 0x4;
    pub const INIT_HCA: u16 = 0x7;
    pub const CLOSE_HCA: u16 = 0x8;
    pub const INIT_PORT: u16 = 0x9;
    pub const CLOSE_PORT: u16 = 0xa;
    pub const QUERY_HCA: u16 = 0xb;
    pub const SET_PORT: u16 = 0xc;
    pub const SW2HW_MPT: u16 = 0xd;
    pub const HW2SW_MPT: u16 = 0xf;
    pub const WRITE_MTT: u16 = 0x11;
    pub const MAP_EQ: u16 = 0x12;
    pub const SW2HW_EQ: u16 = 0x13;
    pub const HW2SW_EQ: u16 = 0x14;
    pub const SW2HW_CQ: u16 = 0x16;
    pub const HW2SW_CQ: u16 = 0x17;
    pub const RST2INIT_QP: u16 = 0x19;
    pub const INIT2RTR_QP: u16 = 0x1a;
    pub const RTR2RTS_QP: u16 = 0x1b;
    pub const TO_RST_QP: u16 = 0x21;
    pub const CONF_SPECIAL_QP: u16 = 0x23;
    pub const READ_MCG: u16 = 0x25;
    pub const WRITE_MCG: u16 = 0x26;
    pub const MGID_HASH: u16 = 0x27;
    pub const MODIFY_CQ: u16 = 0x2c;
    pub const QUERY_PORT: u16 = 0x43;
    pub const SET_VLAN_FLTR: u16 = 0x47;
    pub const SET_MCAST_FLTR: u16 = 0x48;
    pub const DUMP_ETH_STATS: u16 = 0x49;
    pub const MOD_STAT_CFG: u16 = 0x34;
    pub const QUERY_FUNC: u16 = 0x56;
    pub const FLOW_STEERING_ATTACH: u16 = 0x65;
    pub const FLOW_STEERING_DETACH: u16 = 0x66;
    pub const ALLOC_RES: u16 = 0xf00;
    pub const FREE_RES: u16 = 0xf01;
    pub const PROMISC: u16 = 0xf08;
    pub const QUERY_FUNC_CAP: u16 = 0xf0a;
    pub const QP_ATTACH: u16 = 0xf0b;
    pub const RUN_FW: u16 = 0xff6;
    pub const UNMAP_ICM: u16 = 0xff9;
    pub const MAP_ICM: u16 = 0xffa;
    pub const UNMAP_ICM_AUX: u16 = 0xffb;
    pub const MAP_ICM_AUX: u16 = 0xffc;
    pub const SET_ICM_SIZE: u16 = 0xffd;
    pub const UNMAP_FA: u16 = 0xffe;
    pub const MAP_FA: u16 = 0xfff;
}

/// Lo que mide un buzón.
pub const BUZON: usize = 4096;

const HCR: usize = 0x80680;
const HCR_ESTADO: usize = HCR + 0x18;
const GO: u32 = 1 << 23;
const BIT_T: u32 = 21;
const TESTIGO_SONDEO: u32 = 0xffff;
const PLAZO_LIBRE_US: u64 = 10_000_000;
const PLAZO_ORDEN_US: u64 = 60_000_000;

// Canal de comunicación de una función virtual.
const CANAL_ESCRIBE: usize = 0x0;
const CANAL_LEE: usize = 0x4;
const CANAL_BANDERAS: usize = 0xc;
const CANAL_APAGADO: u32 = 1 << 9;
const CANAL_ERROR_INTERNO: u32 = 1 << 17;
const PLAZO_CANAL_US: u64 = 10_000_000;
const VERSION_CANAL: u8 = 1;
const COM_RESET: u8 = 0;
const COM_VHCR0: u8 = 1;
const COM_VHCR1: u8 = 2;
const COM_VHCR2: u8 = 3;
const COM_VHCR_EN: u8 = 4;
const COM_VHCR_POST: u8 = 5;

fn texto_estado(e: u8) -> &'static str {
    match e {
        0x01 => "error interno",
        0x02 => "operación desconocida",
        0x03 => "parámetro inválido",
        0x04 => "estado del sistema inválido",
        0x05 => "recurso inválido",
        0x06 => "recurso ocupado",
        0x08 => "se pasó de un límite",
        0x09 => "estado del recurso inválido",
        0x0a => "índice inválido",
        0x0b => "memoria no volátil inválida",
        0x0c => "error de la memoria de contexto",
        0x10 => "estado de QP inválido",
        0x20 => "parámetro de segmento inválido",
        0x21 => "hay una ventana de memoria atada",
        0x22 => "dirección no presente",
        0x30 => "paquete mal formado",
        0x40 => "tamaño inválido",
        0x50 => "la función física no lo permite",
        _ => "estado desconocido",
    }
}

enum Via {
    Fisica {
        bar0: Registros,
        conmutador: u32,
    },
    Virtual {
        bar2: Registros,
        vhcr: Coherente,
        conmutador: u32,
    },
}

pub struct Ordenes {
    via: Via,
    entrada: Coherente,
    salida: Coherente,
    /// Una orden quedó sin respuesta: ya no se puede usar.
    pub rota: bool,
}

fn leer_be(r: &Registros, d: usize) -> u32 {
    u32::from_be(r.leer32(d))
}

impl Ordenes {
    /// La de una función física.
    pub fn fisica(bar0: Registros, dma: &Dma) -> Result<Ordenes, Fallo> {
        if bar0.largo() < HCR + 0x1c {
            return Err(Fallo::protocolo("el BAR 0 es más chico que los registros de órdenes"));
        }
        Ok(Ordenes {
            via: Via::Fisica { bar0, conmutador: 1 },
            entrada: dma.coherente(BUZON)?,
            salida: dma.coherente(BUZON)?,
            rota: false,
        })
    }

    /// La de una función virtual: saluda a la física por el canal y le da la
    /// dirección de la página VHCR.
    pub fn virtual_(bar2: Registros, dma: &Dma) -> Result<Ordenes, Fallo> {
        if bar2.largo() < 0x1000 {
            return Err(Fallo::protocolo("el BAR 2 es más chico que el canal de comunicación"));
        }
        let vhcr = dma.coherente(BUZON)?;
        let bus = vhcr.bus();
        let mut o = Ordenes {
            via: Via::Virtual { bar2, vhcr, conmutador: 0 },
            entrada: dma.coherente(BUZON)?,
            salida: dma.coherente(BUZON)?,
            rota: false,
        };
        o.sincronizar()?;
        o.canal(COM_RESET, 0, PLAZO_CANAL_US)?;
        let Via::Virtual { bar2, .. } = &o.via else { unreachable!() };
        let version = (leer_be(bar2, CANAL_LEE) >> 8) as u8;
        if version != VERSION_CANAL {
            return Err(Fallo::no_soportado(&format!(
                "la versión {} del canal de la función física (se habla la {})",
                version, VERSION_CANAL
            )));
        }
        o.canal(COM_VHCR0, (bus >> 48) as u16, PLAZO_CANAL_US)?;
        o.canal(COM_VHCR1, (bus >> 32) as u16, PLAZO_CANAL_US)?;
        o.canal(COM_VHCR2, (bus >> 16) as u16, PLAZO_CANAL_US)?;
        o.canal(COM_VHCR_EN, bus as u16, PLAZO_CANAL_US)?;
        Ok(o)
    }

    /// Espera a que el canal esté encendido y toma el bit de turno en que quedó.
    fn sincronizar(&mut self) -> Result<(), Fallo> {
        let Via::Virtual { bar2, conmutador, .. } = &mut self.via else { return Ok(()) };
        if !espera::hasta(30_000_000, || leer_be(bar2, CANAL_BANDERAS) & CANAL_APAGADO == 0) {
            return Err(Fallo::plazo("que la función física encienda el canal"));
        }
        let igual = espera::hasta(5_000_000, || {
            let (e, l) = (leer_be(bar2, CANAL_ESCRIBE), leer_be(bar2, CANAL_LEE));
            e != u32::MAX && l != u32::MAX && e >> 31 == l >> 31
        });
        if igual {
            *conmutador = leer_be(bar2, CANAL_LEE) >> 31;
        } else {
            // Quien la usó antes la dejó a medias.
            bar2.escribir32(CANAL_LEE, 0);
            bar2.escribir32(CANAL_ESCRIBE, 0);
            *conmutador = 0;
        }
        Ok(())
    }

    /// Una orden del canal (no del firmware).
    fn canal(&mut self, orden: u8, parametro: u16, plazo_us: u64) -> Result<(), Fallo> {
        let Via::Virtual { bar2, conmutador, .. } = &mut self.via else { return Ok(()) };
        *conmutador ^= 1;
        let valor = u32::from(parametro) | u32::from(orden) << 16 | *conmutador << 31;
        publicar();
        bar2.escribir32(CANAL_ESCRIBE, valor.to_be());
        let turno = *conmutador;
        let mut ultimo = 0;
        let bien = espera::hasta(plazo_us, || {
            ultimo = leer_be(bar2, CANAL_LEE);
            ultimo != u32::MAX && ultimo >> 31 == turno
        });
        if !bien {
            self.rota = true;
            return Err(Fallo::plazo(&format!(
                "la función física (orden {} del canal, quedó en {:#010x})",
                orden, ultimo
            )));
        }
        Ok(())
    }

    /// El canal avisa que la función física cayó en un error interno.
    pub fn canal_con_error(&self) -> bool {
        match &self.via {
            Via::Virtual { bar2, .. } => leer_be(bar2, CANAL_LEE) & CANAL_ERROR_INTERNO != 0,
            Via::Fisica { .. } => false,
        }
    }

    /// Devuelve a la función física todo lo que tenía la virtual.
    pub fn soltar_virtual(&mut self) -> Result<(), Fallo> {
        self.rota = false;
        self.canal(COM_RESET, 0, PLAZO_CANAL_US)
    }

    fn ejecutar(&mut self, codigo: u16, op_mod: u8, in_mod: u32, in_param: u64, out_param: u64) -> Result<u64, Fallo> {
        if self.rota {
            return Err(Fallo::protocolo("la cola de órdenes quedó rota"));
        }
        let (estado, salida) = match &mut self.via {
            Via::Fisica { bar0, conmutador } => {
                let libre = |turno: u32| {
                    let e = leer_be(bar0, HCR_ESTADO);
                    e & GO == 0 && turno != (e >> BIT_T & 1)
                };
                let turno = *conmutador;
                if !espera::hasta(PLAZO_LIBRE_US, || libre(turno)) {
                    self.rota = true;
                    return Err(Fallo::plazo(&format!("el HCR libre para la orden {:#x}", codigo)));
                }
                let palabras = [
                    (in_param >> 32) as u32,
                    in_param as u32,
                    in_mod,
                    (out_param >> 32) as u32,
                    out_param as u32,
                    TESTIGO_SONDEO << 16,
                ];
                publicar();
                for (i, p) in palabras.iter().enumerate() {
                    bar0.escribir32(HCR + i * 4, p.to_be());
                }
                publicar();
                let ultima = GO | turno << BIT_T | u32::from(op_mod) << 12 | u32::from(codigo);
                bar0.escribir32(HCR_ESTADO, ultima.to_be());
                *conmutador ^= 1;
                let nuevo = *conmutador;
                if !espera::hasta(PLAZO_ORDEN_US, || libre(nuevo) || leer_be(bar0, HCR_ESTADO) == u32::MAX) {
                    self.rota = true;
                    return Err(Fallo::plazo(&format!("la respuesta a la orden {:#x}", codigo)));
                }
                let estado = leer_be(bar0, HCR_ESTADO);
                if estado == u32::MAX {
                    self.rota = true;
                    return Err(Fallo::ausente("hablar con el firmware"));
                }
                let salida = u64::from(leer_be(bar0, HCR + 0x0c)) << 32 | u64::from(leer_be(bar0, HCR + 0x10));
                ((estado >> 24) as u8, salida)
            }
            Via::Virtual { vhcr, .. } => {
                vhcr.escribir::<u64>(0, in_param.to_be());
                vhcr.escribir::<u32>(8, in_mod.to_be());
                vhcr.escribir::<u32>(12, 0);
                vhcr.escribir::<u64>(16, out_param.to_be());
                vhcr.escribir::<u32>(24, (TESTIGO_SONDEO << 16).to_be());
                vhcr.escribir::<u16>(28, 0);
                vhcr.escribir::<u16>(30, (u16::from(op_mod) << 12 | codigo & 0x0fff).to_be());
                self.canal(COM_VHCR_POST, 0, PLAZO_CANAL_US + PLAZO_ORDEN_US)?;
                let Via::Virtual { vhcr, .. } = &self.via else { unreachable!() };
                recoger();
                let estado = (u32::from_be(vhcr.leer32(28)) >> 24) as u8;
                (estado, u64::from_be(vhcr.leer64(16)))
            }
        };
        if estado != 0 {
            return Err(Fallo::protocolo(format!(
                "la orden {:#x} (mod {:#x}, op_mod {}) falló: {:#04x}, {}",
                codigo,
                in_mod,
                op_mod,
                estado,
                texto_estado(estado)
            )));
        }
        recoger();
        Ok(salida)
    }

    /// Una orden sin buzones.
    pub fn simple(&mut self, codigo: u16, op_mod: u8, in_mod: u32, in_param: u64) -> Result<(), Fallo> {
        self.ejecutar(codigo, op_mod, in_mod, in_param, 0).map(|_| ())
    }

    /// Una orden cuya respuesta es un número.
    pub fn inmediata(&mut self, codigo: u16, op_mod: u8, in_mod: u32, in_param: u64) -> Result<u64, Fallo> {
        self.ejecutar(codigo, op_mod, in_mod, in_param, 0)
    }

    fn llenar(&mut self, datos: &[u8]) -> u64 {
        self.entrada.poner_cero(0, BUZON);
        self.entrada.copiar_a(0, &datos[..datos.len().min(BUZON)]);
        self.entrada.bus()
    }

    /// Con buzón de entrada.
    pub fn con_entrada(&mut self, codigo: u16, op_mod: u8, in_mod: u32, datos: &[u8]) -> Result<(), Fallo> {
        let bus = self.llenar(datos);
        self.ejecutar(codigo, op_mod, in_mod, bus, 0).map(|_| ())
    }

    /// Con buzón de entrada y respuesta numérica.
    pub fn entrada_inmediata(&mut self, codigo: u16, op_mod: u8, in_mod: u32, datos: &[u8]) -> Result<u64, Fallo> {
        let bus = self.llenar(datos);
        self.ejecutar(codigo, op_mod, in_mod, bus, 0)
    }

    /// Con buzón de salida: devuelve sus primeros `largo` bytes.
    pub fn con_salida(&mut self, codigo: u16, op_mod: u8, in_mod: u32, largo: usize) -> Result<Vec<u8>, Fallo> {
        self.salida.poner_cero(0, BUZON);
        let bus = self.salida.bus();
        self.ejecutar(codigo, op_mod, in_mod, 0, bus)?;
        let mut d = alloc::vec![0u8; largo.min(BUZON)];
        self.salida.copiar_de(0, &mut d);
        Ok(d)
    }
}

// Lectura y escritura de campos big-endian en un buzón. Fuera de rango: cero,
// o no se escribe.

pub fn b8(d: &[u8], en: usize) -> u8 {
    d.get(en).copied().unwrap_or(0)
}

pub fn b16(d: &[u8], en: usize) -> u16 {
    d.get(en..en.saturating_add(2)).and_then(|t| t.try_into().ok()).map_or(0, u16::from_be_bytes)
}

pub fn b32(d: &[u8], en: usize) -> u32 {
    d.get(en..en.saturating_add(4)).and_then(|t| t.try_into().ok()).map_or(0, u32::from_be_bytes)
}

pub fn b64(d: &[u8], en: usize) -> u64 {
    u64::from(b32(d, en)) << 32 | u64::from(b32(d, en.saturating_add(4)))
}

pub fn p8(d: &mut [u8], en: usize, v: u8) {
    if let Some(x) = d.get_mut(en) {
        *x = v;
    }
}

fn poner(d: &mut [u8], en: usize, v: &[u8]) {
    if let Some(t) = d.get_mut(en..en.saturating_add(v.len())) {
        t.copy_from_slice(v);
    }
}

pub fn p16(d: &mut [u8], en: usize, v: u16) {
    poner(d, en, &v.to_be_bytes());
}

pub fn p32(d: &mut [u8], en: usize, v: u32) {
    poner(d, en, &v.to_be_bytes());
}

pub fn p64(d: &mut [u8], en: usize, v: u64) {
    poner(d, en, &v.to_be_bytes());
}
