//! Poner el DSP en marcha: las capacidades del controlador HDA que hacen falta,
//! la energía de los núcleos, la ROM y el flujo HDA por el que se le carga el
//! firmware. cAVS (1.5 a 2.5) y ACE (1 a 3) comparten la carga de código y
//! difieren en cómo se enciende.

use alloc::format;
use alloc::string::String;

use biblioteca as nv;
use controlador::fallo::Causa;
use controlador::{Con, Fallo};
use nv::tiempo::{Duracion, Instante};

use crate::controlador_hda::Controlador;
use crate::memoria_dma::Dma;
use crate::plataforma::{Gen, Plataforma};
use crate::puerta::Puerta;
use crate::registros::*;

/// Puntero a la lista de capacidades extendidas del BAR 0.
const LLCH: usize = 0x14;
const CAP_MULTIENLACE: u32 = 0x2;
const CAP_PROCESO: u32 = 0x3;
const CAP_SPIB: u32 = 0x4;

/// Registros de la capacidad de proceso (`PPCTL`).
const PPCTL: usize = 0x04;
const PPCTL_PIE: u32 = 1 << 31;
const PPCTL_GPROCEN: u32 = 1 << 30;
/// De la de SPIB: qué flujos lo usan y el valor de cada uno.
const SPBFCCTL: usize = 0x04;
const SPIB_BASE: usize = 0x08;
const SPIB_PASO: usize = 0x08;

/// Configuración PCI de Intel: reloj dinámico (`CGCTL`).
const PCI_CGCTL: u32 = 0x48;
const CGCTL_MISCBDCGE: u64 = 1 << 6;

/// Registro del guardabanda de LTR, que la carga con ICCMAX toca.
const VS_LTRP: usize = 0x1048;
const VS_D0I3C: usize = 0x104a;
const VS_D0I3C_ACE: usize = 0x1d4a;
const D0I3C_EN_CURSO: u8 = 1 << 0;
const D0I3C_I3: u8 = 1 << 2;

// `ADSPCS` de cAVS: reinicio, parada y energía de cada núcleo.
const ADSPCS: usize = 0x04;
const CSTALL: u32 = 8;
const SPA: u32 = 16;
const CPA: u32 = 24;

// ACE: energía del subsistema, del dominio del DSP y del núcleo primario.
const HFDSSCS: usize = 0x1000;
const HFDSSCS_SPA: u32 = 1 << 16;
const HFDSSCS_CPA: u32 = 1 << 24;
const HFPWRCTL: usize = 0x1d18;
const HFPWRSTS: usize = 0x1d1c;
const HFPWRCTL2_PTL: usize = 0x1d20;
const HFPWRSTS2_PTL: usize = 0x1d24;
const DSP2CXCTL: usize = 0x178d04;
const CXCTL_SPA: u32 = 1 << 0;
const CXCTL_CPA: u32 = 1 << 8;
const CXCTL_OSEL: u32 = 0x3 << 24;
const HFINTIPPTR: usize = 0x1108;
const HFHIPCIE: usize = 0x1140;
const IRQ_IPC: u32 = 1 << 0;
const IRQ_SDW: u32 = 1 << 6;
const HFSNDWIE: usize = 0x114c;

// Orden a la ROM y estados que contesta.
const ROM_IPC_CONTROL: u32 = 0x0100_0000;
const ROM_IPC_PURGE_FW: u32 = 0x0000_4000;
const ESTADO_MASCARA: u32 = 0x00ff_ffff;
const ESTADO_INIT_HECHO: u32 = 0x1;
const ESTADO_FW_DENTRO: u32 = 0x5;
/// Formato del descriptor de flujo con el que se carga código.
const FORMATO_CARGA: u16 = 0x40;
const INTENTOS: u32 = 3;

#[derive(Clone, Copy, Debug, Default)]
pub struct Capacidades {
    pub proceso: usize,
    pub spib: Option<usize>,
    pub multienlace: Option<usize>,
}

impl Capacidades {
    pub fn leer(ctl: &Controlador) -> Result<Capacidades, Fallo> {
        let mut c = Capacidades::default();
        let mut proceso = None;
        let mut en = (ctl.r32(LLCH) & 0xffff) as usize;
        for _ in 0..16 {
            if en == 0 || en % 4 != 0 || en + 0x40 > LARGO_REGISTROS.min(ctl.bytes_registros as usize) {
                break;
            }
            let v = ctl.r32(en);
            if v == u32::MAX {
                break;
            }
            match (v >> 16) & 0xfff {
                CAP_MULTIENLACE => c.multienlace = Some(en),
                CAP_PROCESO => proceso = Some(en),
                CAP_SPIB => c.spib = Some(en),
                _ => {}
            }
            en = (v & 0xffff) as usize;
        }
        c.proceso = proceso.ok_or_else(|| Fallo::no_soportado("el controlador no tiene la capacidad de proceso de audio (no hay DSP)"))?;
        Ok(c)
    }

    pub fn encender_proceso(&self, ctl: &Controlador, si: bool) {
        let bits = PPCTL_GPROCEN | PPCTL_PIE;
        let v = ctl.r32(self.proceso + PPCTL) & !bits;
        ctl.w32(self.proceso + PPCTL, v | if si { bits } else { 0 });
    }

    /// Separa (o vuelve a unir) el DMA del anfitrión y el del enlace del
    /// descriptor `sd`, para que el primero lo consuma el DSP.
    pub fn desacoplar(&self, ctl: &Controlador, sd: usize, si: bool) {
        let bit = 1u32.checked_shl(sd as u32).unwrap_or(0) & !(PPCTL_PIE | PPCTL_GPROCEN);
        let v = ctl.r32(self.proceso + PPCTL) & !bit;
        ctl.w32(self.proceso + PPCTL, v | if si { bit } else { 0 });
    }

    fn spib(&self, ctl: &Controlador, sd: usize, valor: Option<u32>) {
        let Some(base) = self.spib else { return };
        let bit = 1u32.checked_shl(sd as u32).unwrap_or(0);
        let registro = base + SPIB_BASE + SPIB_PASO * sd;
        match valor {
            Some(v) => {
                ctl.w32(base + SPBFCCTL, ctl.r32(base + SPBFCCTL) | bit);
                ctl.w32(registro, v);
            }
            None => {
                ctl.w32(registro, 0);
                ctl.w32(base + SPBFCCTL, ctl.r32(base + SPBFCCTL) & !bit);
            }
        }
    }
}

fn esperar(que: &str, ms: u64, mut condicion: impl FnMut() -> bool) -> Result<(), Fallo> {
    let fin = Instante::ahora().mas(Duracion::desde_ms(ms));
    while !condicion() {
        if fin.vencido() {
            return Err(Fallo::plazo(que));
        }
        nv::hilo::dormir(Duracion::desde_us(500));
    }
    Ok(())
}

fn reloj_dinamico(ctl: &Controlador, si: bool) {
    if let Ok(v) = ctl.aparato.config_leer(PCI_CGCTL, 4) {
        let v = v & !CGCTL_MISCBDCGE | if si { CGCTL_MISCBDCGE } else { 0 };
        // Si falla, la carga lo dirá por su plazo.
        let _ = ctl.aparato.config_escribir(PCI_CGCTL, 4, v);
    }
}

/// Entra o sale de D0i3 en el lado del controlador.
pub fn d0i3(ctl: &Controlador, ace: bool, si: bool) -> Result<(), Fallo> {
    let r = if ace { VS_D0I3C_ACE } else { VS_D0I3C };
    esperar("D0I3C ocupado", 100, || ctl.r8(r) & D0I3C_EN_CURSO == 0)?;
    ctl.w8(r, ctl.r8(r) & !D0I3C_I3 | if si { D0I3C_I3 } else { 0 });
    esperar("el cambio de D0i3", 100, || ctl.r8(r) & D0I3C_EN_CURSO == 0)
}

/// Los núcleos que maneja el anfitrión; el resto los maneja el firmware.
fn nucleos_del_anfitrion(plat: &Plataforma) -> u32 {
    match plat.nombre {
        "apl" | "glk" | "jsl" => 0b11,
        "cnl" | "cfl" | "cml" | "icl" => 0b1111,
        _ => 0b1,
    }
}

/// Las que cargan con un flujo de entrada de relleno para subir la corriente.
fn con_iccmax(plat: &Plataforma) -> bool {
    matches!(plat.nombre, "icl" | "tgl" | "tgl-h" | "ehl" | "adl" | "adl-s" | "adl-n" | "rpl" | "rpl-s")
}

fn nucleos_arrancar(p: &Puerta, m: u32) -> Result<(), Fallo> {
    let v = &p.ventana;
    v.cambiar(ADSPCS, 0, m << SPA);
    esperar("la energía del núcleo del DSP (CPA)", 50, || v.leer(ADSPCS) & (m << CPA) == m << CPA)
}

fn nucleo_correr(p: &Puerta, m: u32) -> Result<(), Fallo> {
    let v = &p.ventana;
    v.cambiar(ADSPCS, m, 0);
    esperar("la salida del reinicio del núcleo (CRST)", 50, || v.leer(ADSPCS) & m == 0)?;
    v.cambiar(ADSPCS, m << CSTALL, 0);
    if v.leer(ADSPCS) & (m << CPA) != m << CPA {
        return Err(Fallo::protocolo(format!("el núcleo del DSP no arrancó (ADSPCS {:#010x})", v.leer(ADSPCS))));
    }
    Ok(())
}

fn nucleos_apagar(p: &Puerta, m: u32) -> Result<(), Fallo> {
    if m == 0 {
        return Ok(());
    }
    let v = &p.ventana;
    v.cambiar(ADSPCS, 0, m << CSTALL);
    v.cambiar(ADSPCS, 0, m);
    esperar("la entrada en reinicio de los núcleos", 50, || v.leer(ADSPCS) & m == m)?;
    v.cambiar(ADSPCS, m << SPA, 0);
    esperar("el apagado de los núcleos", 50, || v.leer(ADSPCS) & (m << CPA) == 0)
}

fn ace_apagar(p: &Puerta) -> Result<(), Fallo> {
    let v = &p.ventana;
    if v.leer(DSP2CXCTL) & CXCTL_CPA != 0 {
        v.cambiar(DSP2CXCTL, CXCTL_SPA, 0);
        esperar("el apagado del núcleo primario", 50, || v.leer(DSP2CXCTL) & CXCTL_CPA == 0)?;
    }
    v.cambiar(HFDSSCS, HFDSSCS_SPA, 0);
    esperar("el apagado del subsistema del DSP", 50, || v.leer(HFDSSCS) & HFDSSCS_CPA == 0)
}

fn ace_encender(p: &Puerta, plat: &Plataforma, con_sdw: bool) -> Result<(), Fallo> {
    let v = &p.ventana;
    if v.leer(HFDSSCS) & HFDSSCS_CPA != 0 {
        ace_apagar(p)?;
    }
    v.cambiar(HFDSSCS, 0, HFDSSCS_SPA);
    esperar("la energía del subsistema del DSP", 50, || v.leer(HFDSSCS) & HFDSSCS_CPA != 0)?;
    let (ctl, sts) = if matches!(plat.nombre, "ptl" | "wcl") { (HFPWRCTL2_PTL, HFPWRSTS2_PTL) } else { (HFPWRCTL, HFPWRSTS) };
    v.cambiar(ctl, 0, 1);
    esperar("el dominio de energía del DSP", 50, || v.leer(sts) & 1 != 0)?;
    if con_sdw {
        v.cambiar(HFPWRCTL, 0, 1 << 9);
    }
    Ok(())
}

/// Interrupciones de IPC y SoundWire del DSP hacia el anfitrión (ACE).
pub fn ace_interrupciones(p: &Puerta, si: bool) {
    let v = &p.ventana;
    let en = (v.leer(HFINTIPPTR) & 0x001f_ffff) as usize;
    let m = IRQ_IPC | IRQ_SDW;
    if en != 0 {
        v.cambiar(en, m, if si { m } else { 0 });
    }
    v.cambiar(HFHIPCIE, 1, u32::from(si));
    v.cambiar(HFSNDWIE, 0xf, if si { 0xf } else { 0 });
}

/// Un descriptor de flujo preparado para que la ROM (o el que caliente la
/// corriente) lo consuma.
fn preparar_flujo(ctl: &mut Controlador, caps: &Capacidades, sd: usize, etiqueta: u8, dma: &Dma, largo: usize) -> Result<(), Fallo> {
    let r = ctl.sd(sd);
    caps.desacoplar(ctl, sd, true);
    ctl.w8(r + SD_CTL, sdctl::SRST);
    if !ctl.esperar(2_000, |c| c.r8(r + SD_CTL) & sdctl::SRST != 0) {
        return Err(Fallo::plazo("el reinicio del flujo de carga"));
    }
    ctl.w8(r + SD_CTL, 0);
    if !ctl.esperar(2_000, |c| c.r8(r + SD_CTL) & sdctl::SRST == 0) {
        return Err(Fallo::plazo("el reinicio del flujo de carga"));
    }
    // La lista de búferes va al principio y los datos a continuación, en dos
    // mitades: se exigen al menos dos entradas.
    let mitad = (largo / 2 + 127) & !127;
    for (i, (desde, n)) in [(0, mitad.min(largo)), (mitad.min(largo), largo - mitad.min(largo))].into_iter().enumerate() {
        let mut e = [0u8; 16];
        e[..8].copy_from_slice(&(dma.bus() + 4096 + desde as u64).to_le_bytes());
        e[8..12].copy_from_slice(&(n as u32).to_le_bytes());
        dma.escribir(i * 16, &e);
    }
    ctl.w8(r + SD_CTL_FLUJO, etiqueta << 4);
    ctl.w8(r + SD_STS, sdsts::BCIS | sdsts::FIFOE | sdsts::DESE);
    ctl.w32(r + SD_CBL, largo as u32);
    ctl.w16(r + SD_LVI, 1);
    ctl.w16(r + SD_FMT, FORMATO_CARGA);
    ctl.w32(r + SD_BDPL, dma.bus() as u32);
    ctl.w32(r + SD_BDPU, (dma.bus() >> 32) as u32);
    Ok(())
}

fn soltar_flujo(ctl: &mut Controlador, caps: &Capacidades, sd: usize) {
    let r = ctl.sd(sd);
    ctl.w8(r + SD_CTL, 0);
    ctl.esperar(2_000, |c| c.r8(r + SD_CTL) & sdctl::RUN == 0);
    caps.spib(ctl, sd, None);
    ctl.w8(r + SD_CTL, sdctl::SRST);
    ctl.esperar(2_000, |c| c.r8(r + SD_CTL) & sdctl::SRST != 0);
    ctl.w8(r + SD_CTL, 0);
    ctl.w32(r + SD_BDPL, 0);
    ctl.w32(r + SD_BDPU, 0);
    caps.desacoplar(ctl, sd, false);
}

/// Enciende el DSP hasta que la ROM esté lista para recibir por el flujo
/// `etiqueta`.
fn encender_rom(p: &Puerta, plat: &Plataforma, etiqueta: u8, con_sdw: bool) -> Result<(), Fallo> {
    let (orden, ocupado, acuse, hecho) = p.registros_rom();
    let mascara = nucleos_del_anfitrion(plat);
    let mensaje = ocupado | ROM_IPC_CONTROL | ROM_IPC_PURGE_FW | (u32::from(etiqueta.saturating_sub(1)) << 9);
    if plat.gen_.es_ace() {
        ace_encender(p, plat, con_sdw)?;
        p.ventana.escribir(orden, mensaje);
        p.ventana.cambiar(DSP2CXCTL, CXCTL_OSEL, 0x2 << 24);
        p.ventana.cambiar(DSP2CXCTL, 0, CXCTL_SPA);
        esperar("la energía del núcleo primario", 50, || p.ventana.leer(DSP2CXCTL) & CXCTL_CPA != 0)?;
    } else {
        nucleos_arrancar(p, mascara)?;
        p.ventana.escribir(orden, mensaje);
        nucleo_correr(p, 1)?;
    }
    esperar("el acuse de la ROM", 500, || p.ventana.leer(acuse) & hecho != 0)?;
    p.ventana.escribir(acuse, p.ventana.leer(acuse) | hecho);
    if plat.gen_.es_ace() {
        ace_interrupciones(p, true);
    } else {
        nucleos_apagar(p, mascara & !1)?;
    }
    p.habilitar(true);
    let plazo = if plat.gen_ == Gen::Cavs15 { 150 } else { 300 };
    esperar("que la ROM termine de arrancar", plazo, || p.estado_rom().0 & ESTADO_MASCARA == ESTADO_INIT_HECHO)
}

/// Carga `firmware` en el DSP. Devuelve cuando la ROM lo da por recibido; que
/// esté listo lo dice después él mismo por IPC.
pub fn cargar(ctl: &mut Controlador, caps: &Capacidades, p: &Puerta, plat: &Plataforma, firmware: &[u8], con_sdw: bool) -> Result<(), Fallo> {
    if firmware.is_empty() || firmware.len() > 16 << 20 {
        return Err(Fallo::protocolo(format!("un firmware de {} bytes", firmware.len())));
    }
    if ctl.oss == 0 {
        return Err(Fallo::no_soportado("cargar código sin flujos de salida"));
    }
    let largo = (firmware.len() + 3) & !3;
    let dma = Dma::nueva(&ctl.dominio, 4096 + largo, "la carga del firmware del DSP")?;
    dma.escribir(4096, firmware);
    // La carga con ICCMAX lleva además un flujo de entrada de una página.
    let relleno = if con_iccmax(plat) && ctl.iss > 0 { Some(Dma::nueva(&ctl.dominio, 8192, "el flujo de ICCMAX")?) } else { None };
    let sd = ctl.iss;
    let etiqueta = 1u8;
    reloj_dinamico(ctl, false);
    caps.encender_proceso(ctl, true);
    let guarda = ctl.r8(VS_LTRP);
    let resultado = (|| -> Result<(), Fallo> {
        if let Some(r) = &relleno {
            preparar_flujo(ctl, caps, 0, 1, r, 4096)?;
            ctl.w8(ctl.sd(0) + SD_CTL, sdctl::RUN);
        }
        preparar_flujo(ctl, caps, sd, etiqueta, &dma, largo)?;
        caps.spib(ctl, sd, Some(largo as u32));
        let mut ultimo: Option<Fallo> = None;
        for _ in 0..INTENTOS {
            match encender_rom(p, plat, etiqueta, con_sdw) {
                Ok(()) => {
                    ultimo = None;
                    break;
                }
                Err(f) => {
                    let (estado, error) = p.estado_rom();
                    ultimo = Some(Fallo::nuevo(f.causa, format!("{} (estado {estado:#010x}, error {error:#010x})", f.texto)));
                    apagar(p, plat);
                }
            }
        }
        if let Some(f) = ultimo {
            return Err(f.en("arrancar la ROM del DSP"));
        }
        ctl.w8(ctl.sd(sd) + SD_CTL, sdctl::RUN);
        let entro = esperar("que la ROM reciba el firmware", 3000, || p.estado_rom().0 & ESTADO_MASCARA == ESTADO_FW_DENTRO);
        entro.map_err(|f| {
            let (estado, error) = p.estado_rom();
            Fallo::nuevo(Causa::Protocolo, format!("{} (estado {estado:#010x}, error {error:#010x})", f.texto))
        })
    })();
    soltar_flujo(ctl, caps, sd);
    if relleno.is_some() {
        soltar_flujo(ctl, caps, 0);
        ctl.w8(VS_LTRP, ctl.r8(VS_LTRP) & !0x3f | guarda & 0x3f);
    }
    reloj_dinamico(ctl, true);
    if resultado.is_err() {
        apagar(p, plat);
    }
    resultado
}

/// Deja el DSP sin energía.
pub fn apagar(p: &Puerta, plat: &Plataforma) {
    p.habilitar(false);
    let r = if plat.gen_.es_ace() {
        ace_interrupciones(p, false);
        ace_apagar(p)
    } else {
        nucleos_apagar(p, nucleos_del_anfitrion(plat))
    };
    if let Err(f) = r {
        nv::eprintln!("intel-dsp: apagar el DSP: {}", String::from(f.texto));
    }
}
