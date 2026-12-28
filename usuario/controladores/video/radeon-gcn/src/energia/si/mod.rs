//! El reparto del SMC de Southern Islands (HD 7000 y las R5/R7/R9 de esa
//! generación): el controlador arranca el SMC con su firmware, le arma las
//! tablas con el estado de máximo rendimiento del BIOS de video y le dice
//! entre qué niveles repartir. La secuencia es la de `si_dpm.c`; datos en
//! `I-130`.
//!
//! Ningún nivel pasa de la tabla PowerPlay ni baja del voltaje de arranque, y
//! nada se enciende hasta que se pide un perfil. No se encienden el estado de
//! muy poco consumo (ULV) ni los topes de consumo por el SMC (contención de
//! potencia, CAC y DTE).

pub mod estados;
pub mod tabla;

use alloc::format;
use alloc::vec::Vec;
use core::cell::Cell;

use controlador::{Causa, Fallo, Firmware, espera};

use self::tabla::{Armada, Placa, Tension};
use crate::chip::Chip;
use crate::energia::gddr::{self, Registros, TablaMc};
use crate::energia::pplib::{self, CAP_MVDD, CAP_VDDCI};
use crate::energia::vi::{self, Pcie};
use crate::energia::smc;
use crate::energia::voltajes::{self, Riel};
use crate::microcodigo::Microcodigo;
use crate::mmio::Mmio;
use crate::ordenes::Ordenes;

const SMC_IND_INDEX_0: u32 = 0x80;
const SMC_IND_DATA_0: u32 = 0x81;
const SMC_IND_ACCESS_CNTL: u32 = 0x8a;
const SMC_MESSAGE_0: u32 = 0x8b;
const SMC_RESP_0: u32 = 0x8c;
const SMC_SCRATCH0: u32 = 0x221;
const AVANZA_0: u32 = 1;
const CG_SPLL_FUNC_CNTL: u32 = 0x180;
const CG_SPLL_SPREAD_SPECTRUM: u32 = 0x188;
const CG_SPLL_AUTOSCALE_CNTL: u32 = 0x18b;
const CG_CLKPIN_CNTL: u32 = 0x198;
const CG_CLKPIN_CNTL_2: u32 = 0x199;
const MISC_CLK_CNTL: u32 = 0x19c;
const CG_THERMAL_CTRL: u32 = 0x1c0;
const GENERAL_PWRMGT: u32 = 0x1e0;
const CG_TPC: u32 = 0x1e1;
const SCLK_PWRMGT_CNTL: u32 = 0x1e2;
const CG_FTV: u32 = 0x1ef;
const CG_FFCT_0: u32 = 0x1f0;
const CG_BSP: u32 = 0x1ff;
const CG_GIT: u32 = 0x201;
const CG_SSP: u32 = 0x203;
const CG_DISPLAY_GAP_CNTL: u32 = 0x20a;
const CB_CGTT_SCLK_CTRL: u32 = 0x2698;

const SMC_SYSCON_RESET_CNTL: u32 = 0x8000_0000;
const SMC_SYSCON_CLOCK_CNTL_0: u32 = 0x8000_0004;
const EN_REINICIO: u32 = 1;
const RELOJ_APAGADO: u32 = 1;
const RELOJ_ANDANDO: u32 = 1 << 24;
const SALTO_DE_ARRANQUE: [u8; 4] = [0x0e, 0x00, 0x40, 0x40];
const FIN_DE_MEMORIA: u32 = 0x2_0000;
const PLAZO_US: u64 = 500_000;

// La cabecera del firmware y los registros de su programa.
const CABECERA: u32 = 0x1_0000;
const CAB_REGISTROS: u32 = 0x0c;
const CAB_ESTADOS: u32 = 0x10;
const CAB_MC: u32 = 0x24;
const CAB_TIEMPOS: u32 = 0x30;
const CAB_MOTOR: u32 = 0x38;
const REG_PLAZO_DE_MEMORIA: u32 = 0x0;
const REG_ESPERA_DE_VOLTAJE: u32 = 0x0c;
const REG_ESPERA_DE_ACPI: u32 = 0x28;
const REG_POSICION: u32 = 0x5c;
const REG_CAMBIO_DE_MVDD: u32 = 0x60;
const REG_UMBRAL: u32 = 0x78;
const REG_BLOQUEO_DE_MC: u32 = 0x98;
const REG_TIPO_DE_PLACA: u32 = 0x118;
const REG_PATA_SVD: u32 = 0x11c;
const REG_PATA_SVC: u32 = 0x120;
/// Las líneas PCIe con que va el enlace (`non_ulv_pcie_link_width`).
const REG_LINEAS_PCIE: u32 = 0xf4;

const MSG_DETENER: u32 = 0x10;
const MSG_SEGUIR: u32 = 0x11;
const MSG_PONER_ESTADO: u32 = 0x20;
const MSG_ESTADO_INICIAL: u32 = 0x40;
const MSG_SIN_NIVEL_FORZADO: u32 = 0x41;
const MSG_HAY_PANTALLA: u32 = 0x5e;
const MSG_VACIAR_CACHE: u32 = 0x80;
const MSG_NIVELES_ABIERTOS: u32 = 0x82;
const MSG_NIVELES_FORZADOS: u32 = 0x83;
const MSG_VUELTA_A_FABRICA: u32 = 0x84;

/// Lo que se guarda al abrir: al volver de dormir el disco puede no estar.
pub struct Datos {
    programa: Microcodigo,
    identificador: u16,
}

/// El firmware del SMC: algunas placas piden uno propio.
fn archivo(chip: Chip, id: u16, rev: u8) -> Result<&'static str, Fallo> {
    Ok(match chip {
        Chip::Tahiti => "amdgpu/tahiti_smc.bin",
        Chip::Pitcairn if rev == 0x81 && matches!(id, 0x6810 | 0x6811) => "amdgpu/pitcairn_k_smc.bin",
        Chip::Pitcairn => "amdgpu/pitcairn_smc.bin",
        Chip::Verde
            if matches!(
                (id, rev),
                (0x6820, 0x81 | 0x83) | (0x6821, 0x83 | 0x87) | (0x6823 | 0x682b, 0x87)
            ) =>
        {
            "amdgpu/verde_k_smc.bin"
        }
        Chip::Verde => "amdgpu/verde_smc.bin",
        Chip::Oland if matches!((id, rev), (0x6600 | 0x6604 | 0x6605 | 0x6610, 0x81) | (0x6610, 0x83)) => {
            "amdgpu/oland_k_smc.bin"
        }
        Chip::Oland => "amdgpu/oland_smc.bin",
        Chip::Hainan if matches!((id, rev), (0x6660, 0x81) | (0x6660 | 0x6663 | 0x6665 | 0x6667, 0x83)) => {
            "amdgpu/hainan_k_smc.bin"
        }
        Chip::Hainan if rev == 0xc3 && id == 0x6665 => "amdgpu/banks_k_2_smc.bin",
        Chip::Hainan => "amdgpu/hainan_smc.bin",
        _ => return Err(Fallo::no_soportado(&format!("el SMC de {}", chip.nombre()))),
    })
}

/// Los topes de reloj de las placas que no aguantan los de su tabla, en
/// decenas de kHz (motor y memoria).
fn topes(chip: Chip, id: u16, rev: u8) -> (u32, u32) {
    let libre = u32::MAX;
    match chip {
        Chip::Hainan if rev == 0xc3 || id == 0x6665 => (60_000, 80_000),
        Chip::Hainan if rev == 0x81 || matches!(id, 0x6664 | 0x6667) => (75_000, libre),
        Chip::Oland if matches!(rev, 0xc7 | 0x80 | 0x81 | 0x83 | 0x87) || matches!(id, 0x6604 | 0x6605) => {
            (75_000, libre)
        }
        _ => (libre, libre),
    }
}

impl Datos {
    pub fn leer(firmware: &Firmware, chip: Chip, identificador: u16, revision: u8) -> Result<Datos, Fallo> {
        let programa = Microcodigo::leer_archivo(firmware, archivo(chip, identificador, revision)?)?;
        Ok(Datos { programa, identificador })
    }
}

fn cambiar_smc(mmio: &Mmio, registro: u32, quitar: u32, poner: u32) {
    mmio.escribir_smc(registro, mmio.leer_smc(registro) & !quitar | poner);
}

fn en_marcha(mmio: &Mmio) -> bool {
    mmio.leer_smc(SMC_SYSCON_RESET_CNTL) & EN_REINICIO == 0
        && mmio.leer_smc(SMC_SYSCON_CLOCK_CNTL_0) & RELOJ_APAGADO == 0
}

fn parar(mmio: &Mmio) {
    for _ in 0..4 {
        mmio.leer(CB_CGTT_SCLK_CTRL);
    }
    cambiar_smc(mmio, SMC_SYSCON_RESET_CNTL, 0, EN_REINICIO);
    cambiar_smc(mmio, SMC_SYSCON_CLOCK_CNTL_0, 0, RELOJ_APAGADO);
}

fn mensaje(mmio: &Mmio, numero: u32) -> Result<(), Fallo> {
    if !en_marcha(mmio) {
        return Err(Fallo::protocolo(format!("el SMC está parado y no toma el mensaje {numero:#x}")));
    }
    mmio.escribir(SMC_RESP_0, 0);
    mmio.escribir(SMC_MESSAGE_0, numero);
    if !espera::hasta(PLAZO_US, || mmio.leer(SMC_RESP_0) != 0) {
        return Err(Fallo::nuevo(Causa::PlazoVencido, format!("el SMC no contesta el mensaje {numero:#x}")));
    }
    match mmio.leer(SMC_RESP_0) & 0xff {
        1 => Ok(()),
        otra => Err(Fallo::nuevo(Causa::Protocolo, format!("el SMC contestó {otra:#x} al mensaje {numero:#x}"))),
    }
}

fn mensaje_con(mmio: &Mmio, numero: u32, parametro: u32) -> Result<(), Fallo> {
    mmio.escribir(SMC_SCRATCH0, parametro);
    mensaje(mmio, numero)
}

fn subir(mmio: &Mmio, programa: &Microcodigo) -> Result<(), Fallo> {
    let inicio = programa.u32_en(32)?;
    let largo = u32::try_from(programa.cantidad().saturating_mul(4)).unwrap_or(u32::MAX);
    if inicio % 4 != 0 || inicio.checked_add(largo).is_none_or(|fin| fin > FIN_DE_MEMORIA) {
        return Err(Fallo::protocolo(format!("{}: {largo} bytes en {inicio:#x} no caben en el SMC", programa.nombre)));
    }
    parar(mmio);
    mmio.escribir(SMC_IND_INDEX_0, inicio);
    mmio.cambiar(SMC_IND_ACCESS_CNTL, 0, AVANZA_0);
    // El SMC guarda el primer byte en lo alto de cada palabra.
    for palabra in programa.palabras() {
        mmio.escribir(SMC_IND_DATA_0, palabra.swap_bytes());
    }
    mmio.cambiar(SMC_IND_ACCESS_CNTL, AVANZA_0, 0);
    Ok(())
}

fn puntero(mmio: &Mmio, en: u32) -> Result<u32, Fallo> {
    let direccion = mmio.leer_smc(CABECERA + en);
    if direccion == 0 || direccion % 4 != 0 || direccion >= FIN_DE_MEMORIA {
        return Err(Fallo::protocolo(format!("el firmware del SMC declara una tabla en {direccion:#x}")));
    }
    Ok(direccion)
}

/// El reloj con que se cuentan los muestreos, en decenas de kHz.
fn xclk(mmio: &Mmio, referencia: u32) -> u32 {
    if mmio.leer(CG_CLKPIN_CNTL_2) & 1 << 8 != 0 {
        1_000
    } else if mmio.leer(CG_CLKPIN_CNTL) & 2 != 0 {
        referencia / 4
    } else {
        referencia
    }
}

/// `r600_calculate_u_and_p` con 16 bits: la cuenta y la unidad de un muestreo.
fn muestreo(periodo: u32, reloj: u32) -> (u32, u32) {
    let cuentas = u64::from(periodo) * u64::from(reloj) / 100;
    let bits = 64 - (cuentas >> 16).leading_zeros();
    let unidad = (bits + 1) / 2;
    let cuenta = (cuentas >> (2 * unidad).min(63)).min(0xffff) as u32;
    (cuenta, unidad)
}

/// El voltaje que corresponde a un identificador de fuga.
fn resolver(mv: &mut u16, mmio: &Mmio, ordenes: &mut Ordenes) -> Result<(), Fallo> {
    if *mv >= 0xff00 {
        *mv = ordenes.voltaje_de_fuga(mmio, *mv)?;
    }
    if *mv != 0 && !(500..=1400).contains(mv) {
        return Err(Fallo::protocolo(format!("PowerPlay: {mv} mV en un estado")));
    }
    Ok(())
}

fn tension(ordenes: &Ordenes, tipo: u8, tabla: &[pplib::Par]) -> Result<Tension, Fallo> {
    Ok(match voltajes::riel(ordenes.atom(), tipo)? {
        Riel::Gpio(patrones) => Tension::Patas { patrones, mascara: voltajes::mascara(ordenes.atom(), tipo)? },
        Riel::Svi2 => {
            let mut valores: Vec<u16> = tabla.iter().map(|p| p.mv).collect();
            valores.sort_unstable();
            valores.dedup();
            Tension::Svi2(valores)
        }
        Riel::Fijo => Tension::Fija,
    })
}

struct Direcciones {
    registros: u32,
    estados: u32,
    mc: u32,
    tiempos: u32,
    motor: u32,
}

pub struct RepartoSi {
    /// El nivel más alto del motor.
    pub maximo: u32,
    direcciones: Direcciones,
    bajo: Vec<u8>,
    alto: Vec<u8>,
    /// El reloj de motor de cada nivel, en decenas de kHz.
    pub motor: Vec<u32>,
    /// Con qué memoria está el estado puesto.
    alta: Cell<bool>,
    limites: Cell<(u32, u32)>,
    /// Sin la tabla de registros de la memoria, su reloj no se cambia.
    reparte_memoria: bool,
}

impl RepartoSi {
    pub fn encender(
        datos: &Datos,
        chip: Chip,
        revision: u8,
        mmio: &Mmio,
        ordenes: &mut Ordenes,
        enlace: Pcie,
    ) -> Result<(RepartoSi, Option<Fallo>), Fallo> {
        if en_marcha(mmio) {
            return Err(Fallo::nuevo(Causa::Protocolo, "el SMC ya está en marcha y no se le cambia la tabla"));
        }
        // Control de voltaje y gestión estática.
        mmio.cambiar(GENERAL_PWRMGT, 0, 1 << 10 | 1 << 1);
        let mut tablas = pplib::leer(ordenes.atom())?;
        pplib::resolver(&mut tablas, mmio, ordenes)?;
        let mut estados = estados::leer(ordenes.atom())?;
        let (tope_motor, tope_memoria) = topes(chip, datos.identificador, revision);
        for n in estados.trabajo.iter_mut().chain(estados.acpi.iter_mut()) {
            resolver(&mut n.vddc, mmio, ordenes)?;
            resolver(&mut n.vddci, mmio, ordenes)?;
            n.motor = n.motor.min(tope_motor);
            n.memoria = n.memoria.min(tope_memoria);
        }
        let arranque = voltajes::arranque(ordenes.atom())?;
        let vddc = tension(ordenes, voltajes::VDDC, &tablas.memoria)?;
        if matches!(vddc, Tension::Fija) {
            return Err(Fallo::no_soportado("una placa sin control del voltaje del motor"));
        }
        let patas = match vddc {
            Tension::Svi2(_) => Some(voltajes::patas_de_svi2(ordenes.atom(), voltajes::VDDC)?),
            _ => None,
        };
        let vddci = if tablas.capacidades & CAP_VDDCI != 0 {
            tension(ordenes, voltajes::VDDCI, &tablas.vddci)?
        } else {
            Tension::Fija
        };
        // MVDD solo se mueve por patas.
        let mvdd = if tablas.capacidades & CAP_MVDD != 0 {
            match tension(ordenes, voltajes::MVDD, &tablas.mvdd)? {
                t @ Tension::Patas { .. } => t,
                _ => Tension::Fija,
            }
        } else {
            Tension::Fija
        };
        let gddr5 = gddr::es_gddr5(mmio);
        let (mc, sin_mc) = match TablaMc::leer(ordenes.atom(), mmio, gddr5, false, true) {
            Ok(t) => (Some(t), None),
            Err(f) => (None, Some(f)),
        };
        let reloj = xclk(mmio, arranque.referencia_khz10);
        let (corto, largo) = (muestreo(1_000, reloj), muestreo(400_000, reloj));
        let mut spll = [0u32; 6];
        for (n, v) in (0u32..).zip(spll.iter_mut()) {
            *v = mmio.leer(if n < 4 { CG_SPLL_FUNC_CNTL + n } else { CG_SPLL_SPREAD_SPECTRUM + n - 4 });
        }
        let respuesta = if tablas.respuesta_us == 0 { 1_000 } else { u32::from(tablas.respuesta_us) };
        let placa = Placa {
            tablas,
            estados,
            vddc,
            vddci,
            mvdd,
            arranque,
            gddr5,
            registros: Registros::leer(mmio),
            spll,
            enlace: enlace.generacion.min(2),
            cuentas: (corto.0, largo.0),
            muestreo: (corto.0 | corto.1 << 16, largo.0 | largo.1 << 16),
            sin_regulador_caliente: matches!(datos.identificador, 0x6818 | 0x6819),
        };
        preparar(&placa, mmio);
        subir(mmio, &datos.programa)?;
        let direcciones = Direcciones {
            registros: puntero(mmio, CAB_REGISTROS)?,
            estados: puntero(mmio, CAB_ESTADOS)?,
            mc: puntero(mmio, CAB_MC)?,
            tiempos: puntero(mmio, CAB_TIEMPOS)?,
            motor: puntero(mmio, CAB_MOTOR)?,
        };
        vi::pasar_de_juego(mmio, true);
        let armada = tabla::armar(&placa, mc.as_ref(), mmio, ordenes).and_then(|a| {
            let tabla_del_motor = placa.tabla_del_motor(mmio, ordenes)?;
            cargar(&direcciones, &a, &tabla_del_motor, mmio)?;
            Ok(a)
        });
        let armada = match armada {
            Ok(a) => a,
            Err(f) => {
                vi::pasar_de_juego(mmio, false);
                return Err(f);
            }
        };
        let este = RepartoSi {
            maximo: u32::try_from(armada.niveles.saturating_sub(1)).unwrap_or(0),
            direcciones,
            reparte_memoria: armada.mc.is_some(),
            motor: armada.motor,
            bajo: armada.bajo,
            alto: armada.alto,
            alta: Cell::new(false),
            limites: Cell::new((0, 0)),
        };
        match este.arrancar(armada.umbral, patas, reloj, respuesta, mmio) {
            Ok(()) => Ok((este, sin_mc)),
            Err(f) => {
                // Lo que se llegó a encender se apaga; el fallo que vale es el primero.
                let _ = este.apagar(mmio);
                Err(f)
            }
        }
    }

    fn arrancar(
        &self,
        umbral: u32,
        patas: Option<(u8, u8)>,
        reloj: u32,
        respuesta_us: u32,
        mmio: &Mmio,
    ) -> Result<(), Fallo> {
        let poner = |registro: u32, valor: u32| -> Result<(), Fallo> {
            smc::escribir(mmio, self.direcciones.registros.saturating_add(registro), &valor.to_be_bytes())
        };
        // Las esperas, en ciclos del reloj de cuentas.
        let ciclos = |us: u32| (u64::from(us) * u64::from(reloj) / 100).min(u64::from(u32::MAX)) as u32;
        poner(REG_CAMBIO_DE_MVDD, 1)?;
        poner(REG_ESPERA_DE_VOLTAJE, ciclos(respuesta_us))?;
        poner(REG_ESPERA_DE_ACPI, ciclos(15_000))?;
        poner(REG_PLAZO_DE_MEMORIA, ciclos(100_000))?;
        poner(REG_BLOQUEO_DE_MC, 0xaa)?;
        poner(REG_UMBRAL, umbral)?;
        if let Some((svd, svc)) = patas {
            poner(REG_PATA_SVC, u32::from(svc))?;
            poner(REG_PATA_SVD, u32::from(svd))?;
            poner(REG_TIPO_DE_PLACA, 2)?;
        }
        // Sueño a fondo del motor.
        mmio.cambiar(MISC_CLK_CNTL, 0xff, 1);
        mmio.cambiar(CG_SPLL_AUTOSCALE_CNTL, 0, 1 << 9);
        smc::escribir(mmio, 0, &SALTO_DE_ARRANQUE)?;
        cambiar_smc(mmio, SMC_SYSCON_RESET_CNTL, EN_REINICIO, 0);
        cambiar_smc(mmio, SMC_SYSCON_CLOCK_CNTL_0, RELOJ_APAGADO, 0);
        mensaje(mmio, MSG_HAY_PANTALLA)?;
        // Las pantallas, atendidas en su intervalo vertical.
        mmio.cambiar(CG_DISPLAY_GAP_CNTL, 0xf, 0);
        mmio.cambiar(SCLK_PWRMGT_CNTL, 1, 0);
        mmio.cambiar(GENERAL_PWRMGT, 0, 1);
        self.poner_estado(false, mmio)
    }

    pub fn reparte_memoria(&self) -> bool {
        self.reparte_memoria
    }

    /// Le dice al SMC que el enlace quedó con otra anchura.
    pub fn avisar_anchura(&self, lineas: u8, mmio: &Mmio) -> Result<(), Fallo> {
        let en = self.direcciones.registros.saturating_add(REG_LINEAS_PCIE);
        smc::escribir(mmio, en, &u32::from(lineas).to_be_bytes())
    }

    /// Cambia el estado del controlador con el SMC detenido.
    fn poner_estado(&self, alta: bool, mmio: &Mmio) -> Result<(), Fallo> {
        let estado = if alta { &self.alto } else { &self.bajo };
        mensaje(mmio, MSG_SIN_NIVEL_FORZADO)?;
        mensaje_con(mmio, MSG_NIVELES_ABIERTOS, 1)?;
        mensaje(mmio, MSG_DETENER)?;
        if !espera::hasta(PLAZO_US, || mmio.leer_smc(SMC_SYSCON_CLOCK_CNTL_0) & RELOJ_ANDANDO == 0) {
            return Err(Fallo::nuevo(Causa::PlazoVencido, "el SMC no se detiene"));
        }
        let puesto = smc::escribir(mmio, self.direcciones.estados + tabla::EN_DEL_CONTROLADOR as u32, estado);
        // Se sigue aunque la copia falle: no queda detenido.
        mensaje(mmio, MSG_VACIAR_CACHE)?;
        mensaje(mmio, MSG_SEGUIR)?;
        puesto?;
        mensaje(mmio, MSG_PONER_ESTADO)?;
        self.alta.set(alta);
        let (desde, hasta) = self.limites.get();
        self.limitar(mmio, desde, hasta)
    }

    /// Deja al SMC repartir hasta el nivel `hasta`; con `desde` igual al más
    /// alto, lo fija en él.
    pub fn limitar(&self, mmio: &Mmio, desde: u32, hasta: u32) -> Result<(), Fallo> {
        self.limites.set((desde, hasta));
        let abiertos = hasta.min(self.maximo) + 1;
        if desde >= self.maximo && self.maximo > 0 {
            mensaje_con(mmio, MSG_NIVELES_ABIERTOS, abiertos)?;
            mensaje_con(mmio, MSG_NIVELES_FORZADOS, 1)
        } else {
            mensaje_con(mmio, MSG_NIVELES_FORZADOS, 0)?;
            mensaje_con(mmio, MSG_NIVELES_ABIERTOS, abiertos)
        }
    }

    /// La memoria en su reloj más alto o en el del nivel más bajo.
    pub fn memoria(&self, mmio: &Mmio, alta: bool) -> Result<(), Fallo> {
        if !self.reparte_memoria || alta == self.alta.get() {
            return Ok(());
        }
        self.poner_estado(alta, mmio)
    }

    /// Vuelve a los relojes de arranque y para el SMC.
    pub fn apagar(&self, mmio: &Mmio) -> Result<(), Fallo> {
        if !en_marcha(mmio) {
            vi::pasar_de_juego(mmio, false);
            return Ok(());
        }
        let mut resultado = mensaje(mmio, MSG_SIN_NIVEL_FORZADO)
            .and_then(|()| mensaje_con(mmio, MSG_NIVELES_ABIERTOS, 1))
            .and_then(|()| mensaje(mmio, MSG_ESTADO_INICIAL));
        // Sin fuentes de freno ni reparto.
        mmio.cambiar(GENERAL_PWRMGT, 0, 1 << 2);
        mmio.escribir(CG_FTV, 0);
        mmio.cambiar(GENERAL_PWRMGT, 1, 0);
        let fabrica = mensaje(mmio, MSG_VUELTA_A_FABRICA);
        if resultado.is_ok() {
            resultado = fabrica;
        }
        parar(mmio);
        vi::pasar_de_juego(mmio, false);
        resultado
    }
}

/// Protección térmica, muestreos y ventanas antes de arrancar el SMC.
fn preparar(placa: &Placa, mmio: &Mmio) {
    // Freno por el sensor interno.
    mmio.cambiar(CG_THERMAL_CTRL, 7, 2);
    mmio.cambiar(GENERAL_PWRMGT, 1 << 2, 0);
    mmio.escribir(CG_BSP, placa.muestreo.0);
    mmio.cambiar(CG_GIT, 0xffff, 0x200);
    for n in 0..15u32 {
        let v = if n == 0 { 0x24 } else { 0x22 };
        mmio.escribir(CG_FFCT_0 + n, v | v << 10);
    }
    mmio.cambiar(SCLK_PWRMGT_CNTL, 1 << 5, 0);
    mmio.escribir(CG_TPC, 0x200);
    mmio.escribir(CG_SSP, 0x00c8);
    mmio.cambiar(CG_DISPLAY_GAP_CNTL, 0xf | 0xf << 24, 0xf | 1 << 24 | 3 << 26);
    mmio.escribir(CG_FTV, 0x00c0_00b3);
}

fn cargar(d: &Direcciones, a: &Armada, motor: &[u8], mmio: &Mmio) -> Result<(), Fallo> {
    smc::escribir(mmio, d.estados, &a.estados)?;
    smc::escribir(mmio, d.motor, motor)?;
    smc::escribir(mmio, d.tiempos.saturating_add(4), a.tiempos.get(4..).unwrap_or(&[]))?;
    // El primer byte de la tabla de tiempos dice qué juego está en uso.
    let primera = mmio.leer_smc(d.tiempos) & 0x00ff_ffff | 0x0b << 24;
    mmio.escribir_smc(d.tiempos, primera);
    if let Some(mc) = &a.mc {
        smc::escribir(mmio, d.registros.saturating_add(REG_POSICION), &1u32.to_be_bytes())?;
        smc::escribir(mmio, d.mc, mc)?;
    }
    Ok(())
}
