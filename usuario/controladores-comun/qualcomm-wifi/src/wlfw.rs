//! El servicio QMI «WLFW» del firmware de los ath11k y ath12k: la memoria que
//! pide al equipo, los datos de placa, el M3 y el arranque del modo WLAN.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::modulo::Diario;
use controlador::pci::{Coherente, Dma, dma};
use controlador::{Causa, Fallo, espera};

use crate::le::{Armado, o32};
use crate::mhi::Mhi;
use crate::qmi::{self, Campos};
use crate::qrtr;
use crate::srng::Ventana;

const SERVICIO: u32 = 69;
const PLAZO_US: u64 = 10_000_000;
const MAX_TROZO: usize = 6144;
/// Lo que se le presta al firmware como mucho.
const MAX_MEMORIA: usize = 96 << 20;

const REGISTRAR: u16 = 0x20;
const MODO: u16 = 0x22;
const CONFIGURACION: u16 = 0x23;
const CAPACIDADES: u16 = 0x24;
const PLACA: u16 = 0x25;
const INI: u16 = 0x2f;
const HOST: u16 = 0x34;
const PIDE_MEMORIA: u16 = 0x35;
const DA_MEMORIA: u16 = 0x36;
const MEMORIA_LISTA: u16 = 0x37;
const M3: u16 = 0x3c;
/// Avisos de que el firmware arrancó (ath11k manda uno u otro).
pub const FW_LISTO: u16 = 0x21;
pub const FW_INICIADO: u16 = 0x38;
const PHY: u16 = 0x57;

const REGION_BDF: u32 = 0x2;
const REGION_CALDB: u32 = 0x4;

pub const BDF_BINARIO: u8 = 0;
pub const BDF_ELF: u8 = 1;
pub const BDF_REGDB: u8 = 4;

/// Lo que distingue a un chip.
pub struct Forma<'a> {
    /// Número de instancia del servicio.
    pub instancia: u32,
    /// Los avisos «listo» que cuentan (cambian entre ath11k y ath12k).
    pub aviso_listo: &'a [u16],
    pub modo_memoria: u8,
    pub con_m3: bool,
    /// Bits de `nm_modem`; 0 para no mandarlo.
    pub plataforma: u8,
    /// Capacidades anunciadas (ath12k).
    pub funciones: u64,
    pub direccion_bdf: u64,
    /// La región de la base de calibración se le presta de la memoria (si no,
    /// se le da vacía).
    pub presta_caldb: bool,
    pub largo_placa: usize,
    pub ini: bool,
    /// `(motor, sentido, entradas, bytes, banderas)`.
    pub motores: &'a [[u32; 5]],
    /// `(servicio, sentido, motor)`.
    pub servicios: &'a [[u32; 3]],
    /// Preguntar cuántos PHY hay (ath12k).
    pub preguntar_phy: bool,
    /// Pares multienlace que admite el equipo; 0 si no usa varios enlaces.
    pub pares_mlo: u16,
}

/// Lo que dice el firmware del chip.
#[derive(Default, Clone)]
pub struct Objetivo {
    pub chip_id: u32,
    pub familia: u32,
    pub placa_id: u32,
    pub soc_id: u32,
    pub fw_version: u32,
    pub fw_texto: String,
    pub phys: u32,
    /// El chip solo sabe de conexiones de varios enlaces.
    pub mlo: bool,
    /// La calibración está en la EEPROM del equipo.
    pub eeprom: bool,
}

pub struct Wlfw {
    nodo: u32,
    puerto: u32,
    numero: u16,
    pendientes: Vec<Vec<u8>>,
    /// Memoria del firmware: vive mientras el chip corre.
    pub memoria: Vec<Coherente>,
    m3: Option<Coherente>,
    pub objetivo: Objetivo,
}

impl Default for Wlfw {
    fn default() -> Self {
        Wlfw { nodo: 0, puerto: 0, numero: 0, pendientes: Vec::new(), memoria: Vec::new(), m3: None, objetivo: Objetivo::default() }
    }
}

struct Canal<'a> {
    mhi: &'a mut Mhi,
    v: &'a mut Ventana,
}

impl Wlfw {
    /// Recoge lo llegado: responde a QRTR y guarda los mensajes QMI.
    fn bombear(&mut self, c: &mut Canal<'_>) {
        for bruto in c.mhi.recibir(c.v) {
            let Some(p) = qrtr::leer(&bruto) else { continue };
            if p.confirmar {
                let _ = c.mhi.enviar(c.v, &qrtr::seguir(p.nodo, p.puerto));
            }
            match p.tipo {
                qrtr::SERVIDOR_NUEVO => {
                    if let Some((servicio, _, nodo, puerto)) = qrtr::servidor(&p.datos)
                        && servicio == SERVICIO
                    {
                        self.nodo = nodo;
                        self.puerto = puerto;
                    }
                }
                qrtr::DATOS if p.destino == qrtr::PUERTO => self.pendientes.push(p.datos),
                _ => {}
            }
        }
    }

    /// Espera el primer mensaje de `clase` y alguno de los `ids`.
    fn esperar(&mut self, c: &mut Canal<'_>, clase: u8, ids: &[u16], numero: u16, que: &str) -> Result<Vec<u8>, Fallo> {
        let mut hallado = None;
        espera::hasta(PLAZO_US, || {
            self.bombear(c);
            hallado = self.pendientes.iter().position(|m| {
                qmi::leer(m).is_some_and(|m| m.clase == clase && ids.contains(&m.id) && (clase != qmi::RESPUESTA || m.numero == numero))
            });
            hallado.is_some() || c.mhi.caido()
        });
        match hallado {
            Some(i) => Ok(self.pendientes.remove(i)),
            None => Err(Fallo::plazo(&format!("QMI: {}", que))),
        }
    }

    fn pedir(&mut self, c: &mut Canal<'_>, id: u16, campos: &Campos, que: &str) -> Result<Vec<u8>, Fallo> {
        self.numero = self.numero.wrapping_add(1);
        let m = qrtr::datos(self.nodo, self.puerto, &campos.mensaje(self.numero, id));
        c.mhi.enviar(c.v, &m)?;
        self.esperar(c, qmi::RESPUESTA, &[id], self.numero, que)
    }

    /// Como `pedir`, y además exige que el firmware diga que sí.
    fn exigir(&mut self, c: &mut Canal<'_>, id: u16, campos: &Campos, que: &str) -> Result<Vec<u8>, Fallo> {
        let r = self.pedir(c, id, campos, que)?;
        match qmi::leer(&r).and_then(|m| m.resultado()) {
            Some((0, _)) => Ok(r),
            x => Err(Fallo::nuevo(Causa::Rechazado, format!("QMI: el firmware rechazó {} ({:?})", que, x))),
        }
    }

    /// Hasta antes de los datos de placa: conexión, registro y memoria.
    pub fn conectar(&mut self, mhi: &mut Mhi, v: &mut Ventana, dma: &Dma, f: &Forma<'_>, diario: &mut Diario) -> Result<(), Fallo> {
        self.pendientes.clear();
        self.puerto = 0;
        let mut c = Canal { mhi, v };
        c.mhi.enviar(c.v, &qrtr::hola())?;
        if !espera::hasta(PLAZO_US, || {
            self.bombear(&mut c);
            self.puerto != 0
        }) {
            return Err(Fallo::plazo("que el firmware anuncie su servicio WLFW"));
        }

        let mut r = Campos::default();
        r.u8(0x10, 1).u32(0x15, 0x4b4e_454c).u8(0x16, 1).u8(0x17, 1).u8(0x18, 1).u8(0x1b, 1);
        // Antes que nada: de lo que conteste depende lo que se le anuncia.
        if f.preguntar_phy {
            let r = self.pedir(&mut c, PHY, &Campos::default(), "cuántos PHY tiene")?;
            let m = qmi::leer(&r);
            let uno = |tipo: u8| m.as_ref().and_then(|m| m.campo(tipo)).and_then(|v| v.first().copied());
            self.objetivo.phys = uno(0x10).map_or(1, u32::from);
            self.objetivo.mlo = uno(0x13).is_some_and(|v| v != 0);
        }

        self.exigir(&mut c, REGISTRAR, &r, "el registro de avisos")?;

        let mut h = Campos::default();
        h.u32(0x10, 1);
        if f.plataforma != 0 {
            h.u8(0x13, f.plataforma);
        }
        h.u8(0x14, 1);
        if f.con_m3 {
            h.u8(0x16, 1).u8(0x17, 1);
        }
        h.u8(0x1a, 0).u8(0x1c, f.modo_memoria);
        // Un solo chip: su número y el del grupo son 0.
        let enlaces = self.objetivo.phys.min(2) as u8;
        if f.pares_mlo != 0 && self.objetivo.mlo && enlaces != 0 {
            h.u8(0x21, 1).bytes(0x22, &0u16.to_le_bytes()).u8(0x23, 0).bytes(0x24, &f.pares_mlo.to_le_bytes()).u8(0x25, 1);
            // Tres chips de {número, enlaces, sus números ×2, cuáles valen ×2}.
            let mut chips = [0u8; 18];
            chips[1] = enlaces;
            chips[3] = enlaces - 1;
            chips[4] = 1;
            chips[5] = u8::from(enlaces > 1);
            h.bytes(0x26, &chips);
        }
        if f.funciones != 0 {
            h.u64(0x27, f.funciones);
        }
        self.exigir(&mut c, HOST, &h, "las capacidades del equipo")?;

        // La memoria que pide; si no se le puede dar de una pieza, se contesta
        // vacío y la vuelve a pedir en trozos.
        loop {
            let m = self.esperar(&mut c, qmi::AVISO, &[PIDE_MEMORIA], 0, "la petición de memoria")?;
            let pedido = leer_memoria(&m)?;
            match self.prestar(dma, &pedido, f, diario) {
                Some(r) => {
                    self.exigir(&mut c, DA_MEMORIA, &r, "la memoria prestada")?;
                    break;
                }
                None if pedido.len() <= 5 => {
                    let mut r = Campos::default();
                    r.bytes(0x01, &[0]);
                    self.pedir(&mut c, DA_MEMORIA, &r, "que pida la memoria en trozos")?;
                }
                None => return Err(Fallo::nuevo(Causa::Sistema(biblioteca::Error::SinMemoria), "no hay memoria contigua para el firmware")),
            }
        }
        self.esperar(&mut c, qmi::AVISO, &[MEMORIA_LISTA], 0, "que la memoria esté lista")?;

        let r = self.exigir(&mut c, CAPACIDADES, &Campos::default(), "las capacidades del chip")?;
        let Some(m) = qmi::leer(&r) else { return Err(Fallo::protocolo("QMI: respuesta rota")) };
        let chip = m.campo(0x10).filter(|v| v.len() >= 8);
        self.objetivo.chip_id = chip.map_or(0, |v| o32(v, 0));
        self.objetivo.familia = chip.map_or(0, |v| o32(v, 4));
        self.objetivo.placa_id = m.u32(0x11).unwrap_or(0xff);
        self.objetivo.soc_id = m.u32(0x12).unwrap_or(0);
        self.objetivo.eeprom = m.u32(0x19).unwrap_or(0) != 0;
        if let Some(v) = m.campo(0x13).filter(|v| v.len() >= 4) {
            self.objetivo.fw_version = o32(v, 0);
        }
        if let Some(v) = m.campo(0x14) {
            self.objetivo.fw_texto = String::from_utf8_lossy(v).trim_end_matches('\0').into();
        }
        diario.anotar(format!(
            "chip {:#x} familia {:#x} placa {:#x} soc {:#x} firmware {:#x} {}",
            self.objetivo.chip_id,
            self.objetivo.familia,
            self.objetivo.placa_id,
            self.objetivo.soc_id,
            self.objetivo.fw_version,
            self.objetivo.fw_texto
        ));
        Ok(())
    }

    /// Manda un archivo de placa o regulatorio en trozos.
    pub fn bajar_placa(&mut self, mhi: &mut Mhi, v: &mut Ventana, datos: &[u8], tipo: u8) -> Result<(), Fallo> {
        let mut c = Canal { mhi, v };
        let mut resto = datos;
        let mut segmento = 0u32;
        while !resto.is_empty() {
            let n = resto.len().min(MAX_TROZO);
            let mut largo_datos = Armado::default();
            largo_datos.u16(n as u16).bytes(&resto[..n]);
            let mut r = Campos::default();
            r.u8(0x01, 1)
                .u32(0x10, self.objetivo.placa_id)
                .u32(0x11, resto.len() as u32)
                .u32(0x12, segmento)
                .bytes(0x13, &largo_datos.0)
                .u8(0x14, u8::from(n == resto.len()))
                .u8(0x15, tipo);
            self.exigir(&mut c, PLACA, &r, "los datos de placa")?;
            resto = &resto[n..];
            segmento += 1;
        }
        Ok(())
    }

    /// Entrega el firmware del M3 (o ninguno) y espera a que arranque.
    pub fn m3(&mut self, mhi: &mut Mhi, v: &mut Ventana, dma_: &Dma, m3: Option<&[u8]>, f: &Forma<'_>) -> Result<(), Fallo> {
        let mut r = Campos::default();
        match m3 {
            Some(d) => {
                let m = dma_.coherente(d.len())?;
                m.copiar_a(0, d);
                dma::publicar();
                r.u64(0x01, m.bus()).u32(0x02, d.len() as u32);
                self.m3 = Some(m);
            }
            None => {
                r.u64(0x01, 0).u32(0x02, 0);
            }
        }
        let mut c = Canal { mhi, v };
        self.exigir(&mut c, M3, &r, "el firmware del M3")?;
        self.esperar(&mut c, qmi::AVISO, f.aviso_listo, 0, "que el firmware esté listo")?;
        Ok(())
    }

    /// Le da la configuración de los motores y lo pone en modo WLAN.
    pub fn poner_en_marcha(&mut self, mhi: &mut Mhi, v: &mut Ventana, f: &Forma<'_>) -> Result<(), Fallo> {
        let mut c = Canal { mhi, v };
        if f.ini {
            let mut r = Campos::default();
            r.u8(0x10, 1);
            self.exigir(&mut c, INI, &r, "la configuración del registro del firmware")?;
        }
        let mut motores = Armado::default();
        motores.u8(f.motores.len() as u8);
        for m in f.motores {
            for x in m {
                motores.u32(*x);
            }
        }
        let mut servicios = Armado::default();
        servicios.u8(f.servicios.len() as u8);
        for s in f.servicios {
            for x in s {
                servicios.u32(*x);
            }
        }
        let mut r = Campos::default();
        r.bytes(0x10, b"WIN").bytes(0x11, &motores.0).bytes(0x12, &servicios.0);
        self.exigir(&mut c, CONFIGURACION, &r, "la configuración de los motores")?;
        let mut r = Campos::default();
        r.u32(0x01, 0).u8(0x10, 0);
        self.exigir(&mut c, MODO, &r, "el modo WLAN")?;
        Ok(())
    }

    /// Modo apagado, antes de reiniciar el chip.
    pub fn apagar(&mut self, mhi: &mut Mhi, v: &mut Ventana) -> Result<(), Fallo> {
        let mut c = Canal { mhi, v };
        let mut r = Campos::default();
        r.u32(0x01, 4).u8(0x10, 0);
        self.exigir(&mut c, MODO, &r, "el apagado")?;
        Ok(())
    }

    fn prestar(&mut self, dma_: &Dma, pedido: &[(u32, u32)], f: &Forma<'_>, diario: &mut Diario) -> Option<Campos> {
        self.memoria.clear();
        let total: usize = pedido.iter().map(|p| p.0 as usize).fold(0, usize::saturating_add);
        if total > MAX_MEMORIA {
            diario.avisar(format!("el firmware pide {} bytes", total));
            return None;
        }
        let mut r = Armado::default();
        r.u8(pedido.len() as u8);
        for &(largo, tipo) in pedido {
            let bus = match tipo {
                REGION_BDF => f.direccion_bdf,
                REGION_CALDB if !f.presta_caldb => 0,
                _ => {
                    let m = match dma_.coherente(largo.max(1) as usize) {
                        Ok(m) => m,
                        Err(e) => {
                            diario.anotar(format!("memoria de {} bytes para el firmware: {}", largo, e));
                            self.memoria.clear();
                            return None;
                        }
                    };
                    let bus = m.bus();
                    self.memoria.push(m);
                    bus
                }
            };
            r.u64(bus).u32(largo).u32(tipo).u8(0);
        }
        let mut c = Campos::default();
        c.bytes(0x01, &r.0);
        Some(c)
    }
}

/// Los segmentos de memoria que pide: `(largo, tipo)`.
fn leer_memoria(m: &[u8]) -> Result<Vec<(u32, u32)>, Fallo> {
    let corto = || Fallo::protocolo("QMI: petición de memoria cortada");
    let Some(v) = qmi::leer(m).and_then(|m| m.campo(0x01)) else { return Err(corto()) };
    let n = usize::from(*v.first().ok_or_else(corto)?);
    if n > 52 {
        return Err(Fallo::protocolo(format!("QMI: el firmware pide {} segmentos", n)));
    }
    let mut d = 1;
    let mut lista = Vec::with_capacity(n);
    for _ in 0..n {
        let s = v.get(d..d + 9).ok_or_else(corto)?;
        lista.push((o32(s, 0), o32(s, 4)));
        // Cada configuración añade dirección, largo y bandera.
        d += 9 + usize::from(s[8]) * 13;
    }
    Ok(lista)
}
