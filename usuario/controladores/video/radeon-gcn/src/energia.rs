//! La energía: temperatura, ventilador, relojes y voltajes, enlace PCIe y
//! compuertas de reloj.
//!
//! De fábrica no se cambia ningún voltaje ni se toca el ventilador: los relojes
//! y voltajes se gobiernan desde que se pide un perfil o un tope, y el
//! ventilador solo se toma con el perfil de rendimiento o si se fija (`mando`).
//!
//! Quién gobierna los relojes depende del chip: en las integradas, su SMU o
//! SMC; en Fiji, Polaris 10 a 12, Southern Islands y Sea Islands con tarjeta,
//! el SMC con las tablas que se arman aquí; en los dos últimos, sin su
//! firmware o si no arranca, el motor va por las órdenes del BIOS. En Topaz,
//! Tonga y Vega M hacen falta otras tablas del SMC, que este módulo no arma:
//! quedan como los dejó el arranque.

pub mod aspm;
pub mod ci;
pub mod compuertas;
pub mod dpm_kv;
pub mod gddr;
pub mod guardia;
mod mando;
pub mod pcie;
pub mod powerplay;
pub mod pplib;
pub mod relojes;
pub mod si;
pub mod smc;
pub mod smu8;
pub mod ventilador;
pub mod vi;
pub mod voltajes;

use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Aparato;
use controlador::familias::video::Perfil;
use controlador::{Causa, Fallo, Firmware};

use self::dpm_kv::Kv;
use self::vi::{Pcie, RepartoVi, Variante};
use self::relojes::{Escalon, Relojes};
use self::smu8::Smu8;
use crate::ordenes::Ordenes;
use self::ci::RepartoCi;
use self::si::RepartoSi;
use crate::chip::{Chip, Familia};
use crate::mmio::Mmio;

/// Southern Islands: en el BAR de registros.
const CG_THERMAL_STATUS_SI: u32 = 0x1c1;
const CG_MULT_THERMAL_STATUS_SI: u32 = 0x1c5;
/// Sea y Volcanic Islands y Polaris, por el SMC.
const IX_CG_MULT_THERMAL_STATUS: u32 = 0xc030_0014;
const IX_CG_TACH_STATUS: u32 = 0xc030_0074;
const IX_CG_CLKPIN_CNTL: u32 = 0xc050_01a0;
const IX_CG_CLKPIN_CNTL_2: u32 = 0xc050_01a4;
/// Las gráficas integradas.
const IX_TEMPERATURA_KAVERI: u32 = 0xc030_0e0c;
const IX_THM_TCON_CUR_TMP: u32 = 0xd820_0ca4;
const MUX_TCLK_A_XCLK: u32 = 1 << 8;
const XTALIN_DIVIDIDO: u32 = 1 << 1;

/// La temperatura del chip, en milésimas de grado.
pub fn temperatura(mmio: &Mmio, chip: Chip) -> Option<i32> {
    // Los bits 9 a 18: con el bit 9 del campo, fuera de rango por arriba.
    let ctf = |v: u32| {
        let t = v >> 9 & 0x3ff;
        if t & 0x200 != 0 { 255 } else { (t & 0x1ff) as i32 }
    };
    let octavos = |v: u32| (v / 8) as i32;
    let grados = match (chip.familia(), chip.integrada()) {
        (Familia::Si, _) => ctf(mmio.leer(CG_MULT_THERMAL_STATUS_SI)),
        (Familia::Ci, false) | (Familia::Vi, false) => ctf(mmio.leer_smc(IX_CG_MULT_THERMAL_STATUS)),
        (Familia::Ci, true) => {
            let v = mmio.leer_smc(IX_TEMPERATURA_KAVERI);
            if v == 0 || v == u32::MAX {
                return None;
            }
            octavos(v) - 49
        }
        (Familia::Vi, true) => {
            let v = mmio.leer_smc(IX_THM_TCON_CUR_TMP);
            if v == u32::MAX {
                return None;
            }
            // Con el bit 19, la escala empieza en -49 grados.
            octavos(v >> 21) - if v & 1 << 19 != 0 { 49 } else { 0 }
        }
    };
    Some(grados.saturating_mul(1000))
}

/// El ciclo de trabajo del ventilador de una tarjeta Southern Islands, de 0 a 100.
pub fn ciclo_del_ventilador(mmio: &Mmio, chip: Chip) -> Option<u32> {
    const CG_FDO_CTRL1_SI: u32 = 0x1d6;
    if chip.familia() != Familia::Si || chip.integrada() {
        return None;
    }
    let maximo = mmio.leer(CG_FDO_CTRL1_SI) & 0xff;
    let ciclo = mmio.leer(CG_THERMAL_STATUS_SI) >> 9 & 0xff;
    (maximo != 0).then(|| ciclo * 100 / maximo)
}

/// Las vueltas por minuto del ventilador de una tarjeta Sea o Volcanic Islands
/// o Polaris; `referencia_khz` es el cristal que declara el BIOS.
pub fn ventilador(mmio: &Mmio, chip: Chip, referencia_khz: u32) -> Option<u32> {
    if chip.familia() == Familia::Si || chip.integrada() {
        return None;
    }
    let periodo = mmio.leer_smc(IX_CG_TACH_STATUS);
    // Sin tacómetro o detenido, el período no avanza.
    if periodo == 0 || periodo == u32::MAX {
        return None;
    }
    let cristal_hz = if chip.familia() == Familia::Vi && mmio.leer_smc(IX_CG_CLKPIN_CNTL_2) & MUX_TCLK_A_XCLK != 0 {
        10_000_000
    } else if mmio.leer_smc(IX_CG_CLKPIN_CNTL) & XTALIN_DIVIDIDO != 0 {
        u64::from(referencia_khz) * 1000 / 4
    } else {
        u64::from(referencia_khz) * 1000
    };
    u32::try_from(60 * cristal_hz / u64::from(periodo)).ok()
}

/// Pasadas de la vigilancia sin trabajo antes de bajar el reloj.
const PASADAS_DE_OCIO: u32 = 4;
/// Cuánto tiene que enfriarse, en milésimas, para dejar de frenar.
const ENFRIADO_MC: i32 = 10_000;
/// Si la placa no declara su límite.
const TEMPERATURA_MAX: u16 = 90;

/// Los chips cuyo SMU o SMC reparte el reloj por niveles.
#[derive(Clone, Copy)]
enum Clase {
    /// Carrizo y Stoney.
    Smu8,
    /// Kaveri, Kabini y Mullins.
    Kv,
    /// Bonaire y Hawaii.
    Ci,
    /// Southern Islands.
    Si,
    /// Fiji y Polaris 10, 11 y 12.
    Vi(Variante),
}

enum Reparto {
    Smu8(Smu8),
    Kv(Kv),
    Vi(RepartoVi),
    Ci(RepartoCi),
    Si(RepartoSi),
}

impl Reparto {
    fn maximo(&self) -> u32 {
        match self {
            Reparto::Smu8(s) => s.maximo,
            Reparto::Kv(k) => k.maximo,
            Reparto::Vi(p) => p.maximo,
            Reparto::Ci(c) => c.maximo,
            Reparto::Si(s) => s.maximo,
        }
    }

    fn limitar(&self, mmio: &Mmio, desde: u32, hasta: u32) -> Result<(), Fallo> {
        match self {
            Reparto::Smu8(s) => s.limitar(mmio, desde, hasta),
            Reparto::Kv(k) => k.limitar(mmio, desde, hasta),
            Reparto::Vi(p) => p.limitar(mmio, desde, hasta),
            Reparto::Ci(c) => c.limitar(mmio, desde, hasta),
            Reparto::Si(s) => s.limitar(mmio, desde, hasta),
        }
    }

    fn apagar(&self, mmio: &Mmio) -> Result<(), Fallo> {
        match self {
            Reparto::Smu8(s) => s.apagar(mmio),
            Reparto::Kv(k) => k.apagar(mmio),
            Reparto::Vi(p) => p.apagar(mmio),
            Reparto::Ci(c) => c.apagar(mmio),
            Reparto::Si(s) => s.apagar(mmio),
        }
    }

    fn reparte_memoria(&self) -> bool {
        match self {
            Reparto::Vi(p) => p.reparte_memoria(),
            Reparto::Ci(c) => c.reparte_memoria(),
            Reparto::Si(s) => s.reparte_memoria(),
            _ => false,
        }
    }

    /// El tope de vatios, donde el SMC lo vigila.
    fn fijar_potencia(&self, mmio: &Mmio, vatios: u16) -> Result<(), Fallo> {
        match self {
            Reparto::Vi(p) => p.fijar_potencia(mmio, vatios),
            Reparto::Ci(c) => c.fijar_potencia(mmio, vatios),
            _ => Err(Fallo::no_soportado("el límite de consumo en este chip")),
        }
    }

    /// La memoria, donde la reparte este módulo: alta salvo en ahorro.
    fn memoria(&self, mmio: &Mmio, alta: bool) -> Result<(), Fallo> {
        match self {
            Reparto::Vi(p) => p.memoria(mmio, alta),
            Reparto::Ci(c) => c.memoria(mmio, alta),
            Reparto::Si(s) => s.memoria(mmio, alta),
            _ => Ok(()),
        }
    }
}

enum Gobierno {
    Bios(Relojes),
    /// El reparto se enciende la primera vez que se pide un perfil.
    Smc { clase: Clase, activo: Option<Reparto> },
    /// Por qué no hay quien cambie los relojes.
    Ninguno(String),
}

pub struct Energia {
    chip: Chip,
    tablas: powerplay::Tablas,
    gobierno: Gobierno,
    /// El reloj de arranque del motor, en kHz.
    motor_khz: u32,
    ventilador: Option<ventilador::Ventilador>,
    /// Los niveles de video y el puente norte de Kaveri, Kabini y Mullins.
    kv: Option<dpm_kv::Datos>,
    /// El firmware del SMC de Sea Islands con tarjeta.
    ci: Option<ci::Datos>,
    /// El de Southern Islands, y la revisión de la placa.
    si: Option<(si::Datos, u8)>,
    enlace: Option<pcie::Enlace>,
    aspm: Option<aspm::Aspm>,
    /// Si el ahorro de los bloques de dibujo está puesto.
    ahorro_de_dibujo: bool,
    /// El enlace como estaba al abrir, para las tablas del SMC.
    enlace_al_abrir: Pcie,
    /// Los registros, para la guardia del ventilador.
    mmio: Rc<Mmio>,
    perfil: Perfil,
    /// `false` mientras nadie pidió un perfil.
    pedido: bool,
    /// Pasadas seguidas sin trabajo.
    ocio: u32,
    /// Los niveles del motor que se le dejan, si se le pusieron topes.
    tope_motor: Option<(u32, u32)>,
    /// Si se le deja la memoria baja y la alta.
    tope_memoria: Option<(bool, bool)>,
    /// El tope de consumo fijado, en W.
    limite: Option<u16>,
    caliente: bool,
    /// Lo que no se pudo al abrir o el último fallo, para el informe.
    nota: Option<String>,
}

fn gobierno(
    chip: Chip,
    tablas: &powerplay::Tablas,
    motor_khz: u32,
    mmio: &Mmio,
    ordenes: &mut Ordenes,
    placa: (u16, u8),
    con_smc: bool,
) -> (Gobierno, Option<String>) {
    let por_niveles = |clase| Ok((Gobierno::Smc { clase, activo: None }, None));
    let resultado = match (chip.familia(), chip.integrada()) {
        (Familia::Vi, true) => por_niveles(Clase::Smu8),
        (Familia::Ci, true) => por_niveles(Clase::Kv),
        (Familia::Ci, false) if con_smc => por_niveles(Clase::Ci),
        (Familia::Si, false) if con_smc => por_niveles(Clase::Si),
        _ if chip == Chip::Topaz => por_niveles(Clase::Vi(Variante::Topaz { identificador: placa.0 })),
        _ if chip == Chip::Tonga => por_niveles(Clase::Vi(Variante::Tonga)),
        _ if chip == Chip::Fiji => por_niveles(Clase::Vi(Variante::Fiji)),
        _ if matches!(chip, Chip::Polaris10 | Chip::Polaris11 | Chip::Polaris12) => {
            por_niveles(Clase::Vi(Variante::polaris(chip, placa.0, placa.1)))
        }
        (Familia::Si, false) | (Familia::Ci, false) => Relojes::nuevos(chip, tablas, motor_khz, mmio, ordenes)
            .map(|(r, motivo)| (Gobierno::Bios(r), motivo.map(|m| format!("no sube del reloj de arranque: {m}")))),
        _ => Err(Fallo::nuevo(
            Causa::NoSoportado,
            format!("los relojes de {} se gobiernan con las tablas del SMC, que este módulo no arma", chip.nombre()),
        )),
    };
    resultado.unwrap_or_else(|f: Fallo| (Gobierno::Ninguno(f.texto.clone()), Some(f.texto)))
}

impl Energia {
    /// Nunca falla: lo que no se pueda queda en los avisos y en el informe.
    pub fn abrir(
        chip: Chip,
        mmio: &Rc<Mmio>,
        ordenes: &mut Ordenes,
        aparato: &Aparato,
        motor_khz: u32,
        firmware: &Firmware,
    ) -> (Energia, Vec<String>) {
        let mut avisos = Vec::new();
        let tablas = powerplay::leer(ordenes.atom(), chip).unwrap_or_else(|f| {
            avisos.push(format!("energía: {f}"));
            powerplay::Tablas::default()
        });
        // El identificador y la revisión distinguen placas de Polaris.
        let identificador = aparato.config_leer(2, 2).ok().and_then(|v| u16::try_from(v).ok()).unwrap_or(0);
        let revision = aparato.config_leer(8, 1).ok().and_then(|v| u8::try_from(v).ok()).unwrap_or(0);
        let ci = if chip.familia() == Familia::Ci && !chip.integrada() {
            ci::Datos::leer(firmware, chip, identificador, revision)
                .map_err(|f| avisos.push(format!("energía: sin el SMC, los relojes van por el BIOS: {f}")))
                .ok()
        } else {
            None
        };
        let kv = if chip.familia() == Familia::Ci && chip.integrada() {
            let fabricante = aparato.config_leer(0x2c, 2).ok().and_then(|v| u16::try_from(v).ok()).unwrap_or(0);
            dpm_kv::Datos::leer(ordenes.atom(), chip, fabricante)
                .map_err(|f| avisos.push(format!("energía: sin niveles de video ni reparto del puente norte: {f}")))
                .ok()
        } else {
            None
        };
        let si = if chip.familia() == Familia::Si {
            si::Datos::leer(firmware, chip, identificador, revision)
                .map_err(|f| avisos.push(format!("energía: sin el SMC, los relojes van por el BIOS: {f}")))
                .ok()
                .map(|d| (d, revision))
        } else {
            None
        };
        let con_smc = ci.is_some() || si.is_some();
        let (gobierno, nota) = gobierno(chip, &tablas, motor_khz, mmio, ordenes, (identificador, revision), con_smc);
        if let Some(n) = &nota {
            avisos.push(format!("energía: {n}"));
        }
        let mut ventilador = (!tablas.sin_ventilador)
            .then(|| ventilador::Ventilador::nuevo(chip, tablas.curva, tablas.ventilador_propio()))
            .flatten();
        if ventilador.as_mut().is_some_and(|v| v.en_ciclo_fijo(mmio)) {
            avisos.push(String::from("energía: el ventilador ya estaba en ciclo fijo al abrir; se deja así"));
        }
        let enlace = pcie::Enlace::abrir(chip, mmio, aparato).unwrap_or_else(|f| {
            avisos.push(format!("energía: enlace PCIe: {f}"));
            None
        });
        let aspm = aspm::Aspm::abrir(chip, aparato, identificador, revision).unwrap_or_else(|f| {
            avisos.push(format!("energía: ASPM: {f}"));
            None
        });
        compuertas::encender(chip, mmio);
        let estado = pcie::estado(aparato).unwrap_or_else(|f| {
            avisos.push(format!("energía: estado del enlace PCIe: {f}"));
            None
        });
        let (generacion, lineas) = estado.unwrap_or((0, 16));
        let energia = Energia {
            chip,
            tablas,
            gobierno,
            motor_khz,
            ventilador,
            ci,
            si,
            kv,
            enlace,
            aspm,
            ahorro_de_dibujo: false,
            enlace_al_abrir: Pcie { generacion, lineas },
            mmio: Rc::clone(mmio),
            perfil: Perfil::Automatico,
            pedido: false,
            ocio: 0,
            tope_motor: None,
            tope_memoria: None,
            limite: None,
            caliente: false,
            nota,
        };
        (energia, avisos)
    }

    /// El escalón que toca ahora, con los relojes por el BIOS.
    fn objetivo(&self, puede_subir: bool) -> Escalon {
        let alto = if puede_subir { Escalon::Alto } else { Escalon::Arranque };
        match self.perfil {
            _ if self.caliente => Escalon::Bajo,
            _ if !self.pedido => Escalon::Arranque,
            Perfil::Ahorro => Escalon::Bajo,
            Perfil::Rendimiento => alto,
            Perfil::Automatico if self.ocio < PASADAS_DE_OCIO => alto,
            Perfil::Automatico => Escalon::Bajo,
        }
    }

    /// Pone lo que toque. Con las órdenes del BIOS, solo sin trabajo en la
    /// gráfica; si no, queda para la siguiente vigilancia.
    fn aplicar(&mut self, mmio: &Mmio, ordenes: &mut Ordenes, ocupada: bool) -> Result<(), Fallo> {
        match &mut self.gobierno {
            Gobierno::Bios(_) if ocupada => Ok(()),
            Gobierno::Bios(r) => {
                let puede = r.puede_subir();
                let escalon = self.objetivo(puede);
                self.poner(escalon, mmio, ordenes)
            }
            Gobierno::Smc { .. } if !self.pedido => Ok(()),
            Gobierno::Smc { clase, activo } => {
                if activo.is_none() {
                    let clase = *clase;
                    let mut sin_memoria = None;
                    let encendido = match clase {
                        Clase::Smu8 => Smu8::encender(mmio, self.tablas.dependencia.len()).map(Reparto::Smu8),
                        Clase::Kv => {
                            Kv::encender(&self.tablas, self.kv.as_ref(), self.motor_khz, mmio, ordenes).map(Reparto::Kv)
                        }
                        Clase::Vi(variante) => RepartoVi::encender(variante, mmio, ordenes, self.enlace_al_abrir).map(
                            |mut r| {
                                sin_memoria = r.sin_memoria.take();
                                Reparto::Vi(r)
                            },
                        ),
                        Clase::Ci => match &self.ci {
                            Some(d) => RepartoCi::encender(d, self.chip, mmio, ordenes, self.enlace_al_abrir).map(
                                |(r, aviso)| {
                                    sin_memoria = aviso;
                                    Reparto::Ci(r)
                                },
                            ),
                            None => Err(Fallo::protocolo("falta el firmware del SMC")),
                        },
                        Clase::Si => match &self.si {
                            Some((d, revision)) => {
                                RepartoSi::encender(d, self.chip, *revision, mmio, ordenes, self.enlace_al_abrir).map(
                                    |(r, aviso)| {
                                        sin_memoria = aviso;
                                        Reparto::Si(r)
                                    },
                                )
                            }
                            None => Err(Fallo::protocolo("falta el firmware del SMC")),
                        },
                    };
                    match encendido {
                        Ok(r) => *activo = Some(r),
                        Err(f) => {
                            // No se reintenta a cada pasada. En Southern y Sea
                            // Islands queda el motor por las órdenes del BIOS.
                            self.gobierno = Gobierno::Ninguno(f.texto.clone());
                            if matches!(clase, Clase::Ci | Clase::Si) {
                                if let Ok((r, _)) = Relojes::nuevos(self.chip, &self.tablas, self.motor_khz, mmio, ordenes)
                                {
                                    self.gobierno = Gobierno::Bios(r);
                                    self.nota = Some(format!("los relojes van por el BIOS: {f}"));
                                }
                            }
                            return Err(f);
                        }
                    }
                    if let Some(f) = sin_memoria {
                        self.nota = Some(format!("la memoria queda en su reloj de arranque: {f}"));
                    }
                    // Tras un reinicio, el tope de consumo que se había fijado.
                    if let (Some(w), Some(r)) = (self.limite, activo.as_ref()) {
                        r.fijar_potencia(mmio, w)?;
                    }
                }
                let Gobierno::Smc { activo, .. } = &self.gobierno else { return Ok(()) };
                let Some(r) = activo else { return Ok(()) };
                let (bajo, alto) = self.tope_motor.unwrap_or((0, r.maximo()));
                let (desde, hasta) = match self.perfil {
                    _ if self.caliente => (0, 0),
                    Perfil::Ahorro => (bajo, bajo),
                    Perfil::Automatico => (bajo, alto),
                    Perfil::Rendimiento => (alto, alto),
                };
                r.limitar(mmio, desde, hasta)?;
                let memoria_alta = match self.tope_memoria {
                    Some((false, true)) => true,
                    Some((true, false)) => false,
                    _ => self.perfil != Perfil::Ahorro,
                };
                r.memoria(mmio, memoria_alta)
            }
            Gobierno::Ninguno(_) => Ok(()),
        }
    }

    fn poner(&mut self, escalon: Escalon, mmio: &Mmio, ordenes: &mut Ordenes) -> Result<(), Fallo> {
        match &mut self.gobierno {
            Gobierno::Bios(r) => r.poner(escalon, mmio, ordenes),
            _ => Ok(()),
        }
    }

    /// Lo que pide el usuario: desde aquí se gobiernan relojes y voltajes, y
    /// con el perfil de rendimiento, además, la curva del ventilador.
    pub fn fijar(
        &mut self,
        perfil: Perfil,
        mmio: &Mmio,
        ordenes: &mut Ordenes,
        aparato: &Aparato,
        ocupada: bool,
    ) -> Result<(), Fallo> {
        if perfil != Perfil::Automatico {
            match &self.gobierno {
                Gobierno::Ninguno(motivo) => {
                    return Err(Fallo::nuevo(Causa::NoSoportado, motivo.clone()));
                }
                Gobierno::Bios(r) if perfil == Perfil::Rendimiento && !r.puede_subir() => {
                    let motivo = self.nota.clone().unwrap_or_default();
                    return Err(Fallo::nuevo(Causa::NoSoportado, motivo));
                }
                _ => {}
            }
        }
        self.perfil = perfil;
        self.pedido = true;
        self.ocio = PASADAS_DE_OCIO;
        if let Some(v) = self.ventilador.as_mut() {
            if perfil == Perfil::Rendimiento {
                v.pedir(&self.mmio)?;
            } else {
                v.dejar();
            }
        }
        let puesto = self.poner_perfil(mmio, ordenes, aparato, ocupada);
        if puesto.is_err() {
            self.soltar_ventilador();
        }
        puesto
    }

    fn poner_perfil(
        &mut self,
        mmio: &Mmio,
        ordenes: &mut Ordenes,
        aparato: &Aparato,
        ocupada: bool,
    ) -> Result<(), Fallo> {
        self.aplicar(mmio, ordenes, ocupada)?;
        self.poner_enlace(mmio, aparato)?;
        self.poner_anchura(mmio)?;
        // El sueño del enlace va al final: cambiarlo de velocidad o de anchura
        // lo despierta.
        if let Some(a) = &self.aspm {
            a.poner(self.perfil != Perfil::Rendimiento, mmio);
        }
        if !ocupada {
            self.poner_ahorro_de_dibujo(mmio)?;
        }
        Ok(())
    }

    /// Con un perfil pedido, ahorro y automático cortan el reloj de los bloques
    /// de dibujo parados; rendimiento no. Se cambia con el motor sin trabajo.
    fn poner_ahorro_de_dibujo(&mut self, mmio: &Mmio) -> Result<(), Fallo> {
        let quiere = self.perfil != Perfil::Rendimiento;
        if quiere != self.ahorro_de_dibujo && compuertas::graficos(self.chip, mmio, quiere)? {
            self.ahorro_de_dibujo = quiere;
        }
        Ok(())
    }

    fn poner_enlace(&self, mmio: &Mmio, aparato: &Aparato) -> Result<(), Fallo> {
        match &self.enlace {
            Some(e) => {
                let generacion = match self.perfil {
                    Perfil::Ahorro => 1,
                    Perfil::Automatico => e.inicial,
                    Perfil::Rendimiento => e.maxima,
                };
                e.poner(generacion, mmio, aparato)
            }
            None => Ok(()),
        }
    }

    /// En las tarjetas de Southern Islands, ahorro estrecha el enlace a las
    /// líneas del estado de batería; los demás perfiles lo dejan como estaba.
    fn poner_anchura(&self, mmio: &Mmio) -> Result<(), Fallo> {
        if self.chip.familia() != Familia::Si {
            return Ok(());
        }
        let de_arranque = self.enlace_al_abrir.lineas;
        let (Some(ahorro), Some(actuales)) = (self.tablas.lineas_de_ahorro(), pcie::anchura(mmio)) else {
            return Ok(());
        };
        let pedidas = if self.perfil == Perfil::Ahorro { ahorro.min(de_arranque) } else { de_arranque };
        if pedidas == actuales || !matches!(pedidas, 1 | 2 | 4 | 8 | 16) {
            return Ok(());
        }
        let quedaron = pcie::poner_anchura(pedidas, mmio)?;
        match &self.gobierno {
            Gobierno::Smc { activo: Some(Reparto::Si(r)), .. } => r.avisar_anchura(quedaron, mmio),
            _ => Ok(()),
        }
    }

    /// Ante cualquier fallo, el ventilador vuelve al chip.
    pub fn soltar_ventilador(&mut self) {
        if let Some(v) = self.ventilador.as_mut() {
            v.soltar();
        }
    }

    /// Antes de entregar trabajo de un programa: en automático pedido, subir ya.
    pub fn antes_de_trabajar(&mut self, mmio: &Mmio, ordenes: &mut Ordenes, ocupada: bool) {
        self.ocio = 0;
        if self.pedido && self.perfil == Perfil::Automatico && matches!(self.gobierno, Gobierno::Bios(_)) {
            if let Err(f) = self.aplicar(mmio, ordenes, ocupada) {
                self.soltar_ventilador();
                self.nota = Some(f.texto);
            }
        }
    }

    /// La pasada periódica: frenar si hace calor, bajar el reloj sin trabajo y,
    /// si se pidió, la curva del ventilador.
    pub fn vigilar(&mut self, mmio: &Mmio, ordenes: &mut Ordenes, ocupada: bool) -> Vec<String> {
        let mut avisos = Vec::new();
        self.ocio = if ocupada { 0 } else { self.ocio.saturating_add(1) };
        let temperatura = temperatura(mmio, self.chip);
        let limite = i32::from(self.tablas.limites.temperatura_max.unwrap_or(TEMPERATURA_MAX)) * 1000;
        let antes = self.caliente;
        if let Some(t) = temperatura {
            self.caliente = t >= limite || (antes && t > limite - ENFRIADO_MC);
            if self.caliente != antes {
                avisos.push(if self.caliente {
                    format!("la gráfica llegó a {} °C: se frena el reloj", t / 1000)
                } else {
                    format!("la gráfica bajó a {} °C: se quita el freno", t / 1000)
                });
            }
        }
        // El SMU de las integradas reparte solo: basta con los cambios de freno.
        let toca = matches!(self.gobierno, Gobierno::Bios(_)) || antes != self.caliente;
        let mut fallo = false;
        if toca {
            if let Err(f) = self.aplicar(mmio, ordenes, ocupada) {
                fallo = true;
                if self.nota.as_ref() != Some(&f.texto) {
                    avisos.push(format!("FALLO relojes: {f}"));
                    self.nota = Some(f.texto);
                }
            }
        }
        match temperatura {
            Some(t) if !fallo => {
                if let Some(v) = self.ventilador.as_mut() {
                    match v.ajustar(t, self.caliente) {
                        Ok(aviso) => avisos.extend(aviso),
                        Err(f) => {
                            avisos.push(format!("FALLO ventilador: {f}; queda el del chip"));
                            self.ventilador = None;
                        }
                    }
                }
            }
            // Sin temperatura, o con los relojes fallando, lo lleva el chip.
            _ => self.soltar_ventilador(),
        }
        // Lo que quedó pendiente por haber trabajo al poner el perfil.
        if self.pedido && !ocupada {
            if let Err(f) = self.poner_ahorro_de_dibujo(mmio) {
                avisos.push(format!("FALLO compuertas de dibujo: {f}"));
                self.ahorro_de_dibujo = self.perfil != Perfil::Rendimiento;
            }
        }
        avisos
    }

    /// Antes de suspender o de soltar la gráfica: todo como estaba.
    pub fn suspender(&mut self, mmio: &Mmio, ordenes: &mut Ordenes) -> Vec<String> {
        let mut notas = Vec::new();
        self.soltar_ventilador();
        self.olvidar_lo_fijado();
        let resultado = match &mut self.gobierno {
            Gobierno::Bios(r) => r.poner(Escalon::Arranque, mmio, ordenes),
            Gobierno::Smc { activo, .. } => activo.take().map_or(Ok(()), |r| r.apagar(mmio)),
            Gobierno::Ninguno(_) => Ok(()),
        };
        if let Err(f) = resultado {
            notas.push(format!("FALLO: energía: {f}"));
        }
        notas
    }

    pub fn reanudar(&mut self, mmio: &Mmio, ordenes: &mut Ordenes, aparato: &Aparato) -> Vec<String> {
        let mut notas = Vec::new();
        compuertas::encender(self.chip, mmio);
        self.ahorro_de_dibujo = false;
        if let Some(v) = self.ventilador.as_mut() {
            v.olvidar();
        }
        match &mut self.gobierno {
            Gobierno::Bios(r) => r.olvidar(),
            // Se vuelve a encender al poner el perfil.
            Gobierno::Smc { activo, .. } => *activo = None,
            Gobierno::Ninguno(_) => {}
        }
        if self.pedido {
            if let Err(f) = self.poner_perfil(mmio, ordenes, aparato, false) {
                self.soltar_ventilador();
                notas.push(format!("FALLO: energía: {f}"));
            }
        }
        notas
    }

    /// El reloj del motor más bajo que se puede llegar a poner, en kHz, para
    /// que las marcas de agua de la pantalla no queden cortas.
    pub fn reloj_minimo_del_motor(&self) -> Option<u32> {
        let khz10 = match &self.gobierno {
            Gobierno::Bios(r) => Some(r.reloj(Escalon::Bajo)),
            Gobierno::Smc { .. } => {
                let estados = self.tablas.niveles();
                self.tablas.dependencia.iter().chain(&estados).map(|n| n.khz10).filter(|&k| k != 0).min()
            }
            Gobierno::Ninguno(_) => None,
        };
        khz10.map(|k| k.saturating_mul(10))
    }

    /// El reloj del motor que se puso, en kHz, si lo gobiernan las órdenes del BIOS.
    pub fn reloj_del_motor(&self) -> Option<u32> {
        match &self.gobierno {
            Gobierno::Bios(r) => Some(r.reloj(r.actual).saturating_mul(10)),
            _ => None,
        }
    }

    pub fn describir(&self) -> String {
        let mut t = format!(
            "energía: perfil {}",
            match self.perfil {
                Perfil::Ahorro => "de ahorro",
                Perfil::Automatico => "automático",
                Perfil::Rendimiento => "de rendimiento",
            }
        );
        match &self.gobierno {
            Gobierno::Bios(r) => t.push_str(&format!(
                ", motor a {} MHz por las órdenes del BIOS ({} a {})",
                r.reloj(r.actual) / 100,
                r.reloj(Escalon::Bajo) / 100,
                r.reloj(Escalon::Alto) / 100
            )),
            Gobierno::Smc { activo: Some(r), .. } => {
                t.push_str(&format!(", {} niveles del motor repartidos por el SMU", r.maximo() + 1))
            }
            Gobierno::Smc { activo: None, .. } => t.push_str(", relojes de arranque hasta que se pida un perfil"),
            Gobierno::Ninguno(motivo) => t.push_str(&format!(", relojes de arranque ({motivo})")),
        }
        if let Some(e) = &self.enlace {
            t.push_str(&format!(", PCIe hasta la generación {}", e.maxima));
        }
        if let Some(a) = &self.aspm {
            t.push_str(&format!(", enlace en reposo a {}", a.describir()));
        }
        if let Some(ciclo) = self.ventilador.as_ref().and_then(ventilador::Ventilador::puesto) {
            t.push_str(&format!(", ventilador tomado al {ciclo} %"));
        }
        if self.caliente {
            t.push_str(", frenada por temperatura");
        }
        let limites = self.tablas.limites;
        if let Some(w) = limites.potencia_w {
            t.push_str(&format!("; placa de {w} W"));
        }
        if let Some(a) = limites.corriente_a {
            t.push_str(&format!(" y {a} A"));
        }
        if let Some(c) = limites.temperatura_max {
            t.push_str(&format!(", límite {c} °C"));
        }
        if let Some(c) = limites.apagado {
            t.push_str(&format!(", apagado a {c} °C"));
        }
        t.push('\n');
        t
    }
}
