//! El reparto del SMC de Sea Islands con tarjeta (Bonaire y Hawaii: R7 260,
//! R9 290 y 390): el controlador arranca el SMC con su firmware y le arma la
//! tabla de reparto con lo que trae el BIOS de video (PowerPlay, voltajes,
//! tiempos y registros de la memoria). La secuencia es la de `ci_dpm.c`; datos
//! en `I-130`.
//!
//! Ningún nivel pasa de la tabla PowerPlay ni baja del voltaje de arranque, y
//! nada se enciende hasta que se pide un perfil. El estado de muy poco consumo
//! (ULV) no se activa: bajaría el voltaje por debajo del de arranque.

pub mod potencia;
pub mod tabla;

use alloc::format;
use alloc::vec::Vec;

use controlador::{Causa, Fallo, Firmware, espera};

use self::tabla::{Armada, Placa};
use crate::chip::Chip;
use crate::energia::gddr::{self, Registros, TablaMc};
use crate::energia::pplib::{self, CAP_EVV, CAP_MVDD, CAP_REGULADOR_CALIENTE, CAP_VDDCI};
use crate::energia::vi::{self, Pcie, bios::pata};
use crate::energia::smc;
use crate::energia::voltajes::{self, Riel};
use crate::microcodigo::Microcodigo;
use crate::mmio::Mmio;
use crate::ordenes::Ordenes;

const SMC_IND_INDEX_0: u32 = 0x80;
const SMC_IND_DATA_0: u32 = 0x81;
const SMC_IND_ACCESS_CNTL: u32 = 0x90;
const AVANZA_0: u32 = 1;
const BIF_LNCNT_RESET: u32 = 0x1488;
const MC_SEQ_MISC0: u32 = 0x0a80;
const MC_SEQ_CNTL_3: u32 = 0x0d80;

const SMC_SYSCON_RESET_CNTL: u32 = 0x8000_0000;
const SMC_SYSCON_CLOCK_CNTL_0: u32 = 0x8000_0004;
const SMC_SYSCON_MISC_CNTL: u32 = 0x8000_0010;
const SMC_PC_C: u32 = 0x8000_0370;
const RCU_UC_EVENTS: u32 = 0xc000_0004;
const FIRMWARE_FLAGS: u32 = 0x3f800;
const RELOJ_APAGADO: u32 = 1;
const EN_REINICIO: u32 = 1;
const ARRANQUE_HECHO: u32 = 1 << 7;
const INTERRUPCIONES: u32 = 1;
/// Desde aquí el programa del SMC está corriendo.
const PROGRAMA_EN_MARCHA: u32 = 0x2_0100;
/// La instrucción de salto que se deja al principio de su memoria.
const SALTO_DE_ARRANQUE: [u8; 4] = [0xe0, 0x00, 0x80, 0x40];

const GENERAL_PWRMGT: u32 = 0xc020_0000;
const SCLK_PWRMGT_CNTL: u32 = 0xc020_0008;
const CG_SSP: u32 = 0xc020_0044;
const CG_DISPLAY_GAP_CNTL: u32 = 0xc020_0060;
const CG_FTV_0: u32 = 0xc020_01a8;
const LCAC_MC0_CNTL: u32 = 0xc040_0d30;
const LCAC_MC1_CNTL: u32 = 0xc040_0d3c;
const LCAC_CPL_CNTL: u32 = 0xc040_0d80;
const VENTANAS_DE_VOTO: [u32; 8] =
    [0x3fff_c000, 0x400, 0x00c0_0080, 0x00c0_0200, 0x00c0_1680, 0x00c0_0033, 0x00c0_0033, 0x3fff_c000];

// Cabecera del firmware y registros del programa.
const CAB_REGISTROS: u32 = 48;
const CAB_DPM: u32 = 52;
const CAB_MC: u32 = 68;
const CAB_ARBITRO: u32 = 72;
const CAB_FUSIBLES: u32 = 76;
const REG_CAMBIO_DE_VOLTAJE: u32 = 44;

const MSG_SIN_PANTALLA_NO: u32 = 0x5e;
const MSG_ENCENDER_CAC: u32 = 0x53;
const MSG_APAGAR_CAC: u32 = 0x54;
const MSG_VUELTA_A_FABRICA: u32 = 0x84;
const MSG_ENCENDER_DTE: u32 = 0x87;
const MSG_APAGAR_DTE: u32 = 0x88;
const MSG_ENCENDER_VOLTAJE: u32 = 0x109;
const MSG_APAGAR_VOLTAJE: u32 = 0x135;
const MSG_APAGAR_PCIE: u32 = 0x13d;
const MSG_MASCARA_MOTOR: u32 = 0x145;
const MSG_MASCARA_MEMORIA: u32 = 0x146;
const MSG_AVISO_DE_REGULADOR: u32 = 0x14a;
const MSG_ENCENDER_DPM: u32 = 0x14e;
const MSG_APAGAR_DPM: u32 = 0x14f;
const MSG_ENCENDER_MCLK: u32 = 0x150;
const MSG_APAGAR_MCLK: u32 = 0x151;
const MSG_ENCENDER_TOPE_A: u32 = 0x169;
const MSG_APAGAR_TOPE_A: u32 = 0x16a;
const MSG_ENCENDER_TOPE_W: u32 = 0x185;
const MSG_APAGAR_TOPE_W: u32 = 0x186;
const MSG_FIJAR_TOPE_W: u32 = 0x187;
const MSG_FIJAR_TDP: u32 = 0x188;
const MSG_ENCENDER_SUENO: u32 = 0x18f;
const MSG_APAGAR_SUENO: u32 = 0x190;

/// Lo que se guarda al abrir: al volver de dormir el disco puede no estar.
pub struct Datos {
    programa: Microcodigo,
    identificador: u16,
}

/// El firmware del SMC: algunas placas piden uno propio.
fn archivo(chip: Chip, identificador: u16, revision: u8) -> Result<&'static str, Fallo> {
    Ok(match chip {
        Chip::Bonaire if matches!(revision, 0x80 | 0x81) || identificador == 0x665f => "amdgpu/bonaire_k_smc.bin",
        Chip::Bonaire => "amdgpu/bonaire_smc.bin",
        Chip::Hawaii if revision == 0x80 => "amdgpu/hawaii_k_smc.bin",
        Chip::Hawaii => "amdgpu/hawaii_smc.bin",
        _ => return Err(Fallo::no_soportado(&format!("el SMC de {}", chip.nombre()))),
    })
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
    mmio.leer_smc(SMC_SYSCON_CLOCK_CNTL_0) & RELOJ_APAGADO == 0 && mmio.leer_smc(SMC_PC_C) >= PROGRAMA_EN_MARCHA
}

fn parar(mmio: &Mmio) {
    cambiar_smc(mmio, SMC_SYSCON_RESET_CNTL, 0, EN_REINICIO);
    cambiar_smc(mmio, SMC_SYSCON_CLOCK_CNTL_0, 0, RELOJ_APAGADO);
}

/// Sube el programa a la memoria del SMC, parado.
fn subir(mmio: &Mmio, programa: &Microcodigo) -> Result<(), Fallo> {
    let inicio = programa.u32_en(32)?;
    let largo = u32::try_from(programa.cantidad().saturating_mul(4)).unwrap_or(u32::MAX);
    if inicio % 4 != 0 || inicio.checked_add(largo).is_none_or(|fin| fin > smc::FIN_DE_MEMORIA) {
        return Err(Fallo::protocolo(format!("{}: {largo} bytes en {inicio:#x} no caben en el SMC", programa.nombre)));
    }
    if !espera::hasta(1_000_000, || mmio.leer_smc(RCU_UC_EVENTS) & ARRANQUE_HECHO != 0) {
        return Err(Fallo::nuevo(Causa::PlazoVencido, "el SMC no termina su arranque"));
    }
    mmio.escribir_smc(SMC_SYSCON_MISC_CNTL, 1);
    cambiar_smc(mmio, SMC_SYSCON_CLOCK_CNTL_0, 0, RELOJ_APAGADO);
    cambiar_smc(mmio, SMC_SYSCON_RESET_CNTL, 0, EN_REINICIO);
    mmio.escribir(SMC_IND_INDEX_0, inicio);
    mmio.cambiar(SMC_IND_ACCESS_CNTL, 0, AVANZA_0);
    // El SMC guarda el primer byte en lo alto de cada palabra.
    for palabra in programa.palabras() {
        mmio.escribir(SMC_IND_DATA_0, palabra.swap_bytes());
    }
    mmio.cambiar(SMC_IND_ACCESS_CNTL, AVANZA_0, 0);
    Ok(())
}

fn arrancar(mmio: &Mmio) -> Result<(), Fallo> {
    smc::escribir(mmio, 0, &SALTO_DE_ARRANQUE)?;
    cambiar_smc(mmio, SMC_SYSCON_CLOCK_CNTL_0, RELOJ_APAGADO, 0);
    cambiar_smc(mmio, SMC_SYSCON_RESET_CNTL, EN_REINICIO, 0);
    if !espera::hasta(1_000_000, || mmio.leer_smc(FIRMWARE_FLAGS) & INTERRUPCIONES != 0) {
        return Err(Fallo::nuevo(Causa::PlazoVencido, "el firmware del SMC no arranca"));
    }
    Ok(())
}

/// Cambia los identificadores de fuga por sus milivoltios y comprueba todo.
fn resolver(t: &mut pplib::Extendida, mmio: &Mmio, ordenes: &mut Ordenes) -> Result<(), Fallo> {
    let evv = t.capacidades & CAP_EVV != 0;
    let mut conocidos: Vec<(u16, u16)> = Vec::new();
    for p in &t.motor {
        if p.mv >= 0xff00 {
            let mv = if evv {
                u16::try_from(ordenes.voltaje_de_fuga_en_mv(mmio, p.mv, p.khz10)?).unwrap_or(0)
            } else {
                ordenes.voltaje_de_fuga(mmio, p.mv)?
            };
            conocidos.push((p.mv, mv));
        }
    }
    let mut fuga = |mv: &mut u16, maximo: u16| -> Result<(), Fallo> {
        if *mv >= 0xff00 {
            *mv = match conocidos.iter().find(|c| c.0 == *mv) {
                Some(c) => c.1,
                None => ordenes.voltaje_de_fuga(mmio, *mv)?,
            };
        }
        if !(500..=maximo).contains(mv) {
            return Err(Fallo::protocolo(format!("PowerPlay: {mv} mV, fuera de 500 a {maximo}")));
        }
        Ok(())
    };
    for p in t.motor.iter_mut().chain(t.memoria.iter_mut()).chain(t.vddci.iter_mut()) {
        fuga(&mut p.mv, 1400)?;
    }
    for p in &mut t.mvdd {
        fuga(&mut p.mv, 1700)?;
    }
    for v in t.uvd.iter_mut().chain(t.vce.iter_mut()) {
        fuga(&mut v.mv, 1400)?;
    }
    for f in &mut t.fugas {
        // Sin EVV, lo que sigue al primer voltaje es una corriente de fuga.
        let voltajes = if evv { 3 } else { 1 };
        for mv in [&mut f.0, &mut f.1, &mut f.2].into_iter().take(voltajes) {
            if *mv >= 0xff00 {
                fuga(mv, 1400)?;
            }
        }
    }
    Ok(())
}

pub struct RepartoCi {
    /// El nivel más alto del motor.
    pub maximo: u32,
    motor_arranque: u32,
    memoria_maxima: u32,
    memoria_arranque: u32,
    /// Sin la tabla de registros de la memoria, su reloj no se cambia.
    reparte_memoria: bool,
}

impl RepartoCi {
    pub fn encender(
        datos: &Datos,
        chip: Chip,
        mmio: &Mmio,
        ordenes: &mut Ordenes,
        enlace: Pcie,
    ) -> Result<(RepartoCi, Option<Fallo>), Fallo> {
        if en_marcha(mmio) {
            return Err(Fallo::nuevo(Causa::Protocolo, "el SMC ya está en marcha y no se le cambia la tabla"));
        }
        cambiar_smc(mmio, GENERAL_PWRMGT, 0, 1 << 10);
        let mut tablas = pplib::leer(ordenes.atom())?;
        resolver(&mut tablas, mmio, ordenes)?;
        let riel = |ordenes: &Ordenes, tipo: u8, pedido: bool| {
            if pedido { voltajes::riel(ordenes.atom(), tipo) } else { Ok(Riel::Fijo) }
        };
        let vddc = riel(ordenes, voltajes::VDDC, true)?;
        let vddci = riel(ordenes, voltajes::VDDCI, tablas.capacidades & CAP_VDDCI != 0)?;
        let mvdd = riel(ordenes, voltajes::MVDD, tablas.capacidades & CAP_MVDD != 0)?;
        let arranque = voltajes::arranque(ordenes.atom())?;
        let gddr5 = gddr::es_gddr5(mmio);
        let hawaii = chip == Chip::Hawaii;
        let hynix = matches!(datos.identificador, 0x67b0 | 0x67b1) && mmio.leer(MC_SEQ_MISC0) & 0xf00 == 0x300;
        let (memoria_mc, sin_mc) = match TablaMc::leer(ordenes.atom(), mmio, gddr5, hynix) {
            Ok(t) => (Some(t), None),
            Err(f) => (None, Some(f)),
        };
        let caliente = tablas.capacidades & CAP_REGULADOR_CALIENTE != 0;
        let placa = Placa {
            tablas,
            vddc,
            vddci,
            mvdd,
            referencia_khz10: arranque.referencia_khz10,
            arranque,
            gddr5,
            memoria_mc,
            registros: Registros::leer(mmio),
            pata_vrhot: caliente.then(|| pata(ordenes.atom(), 61)).flatten(),
            pata_ca_cc: pata(ordenes.atom(), 60),
            temperatura: if hawaii { (95_000, 94_500) } else { (100_000, 99_500) },
            enlace: (u32::from(enlace.generacion), u32::from(enlace.lineas)),
            hawaii_con_hynix: hynix,
            hawaii,
        };
        // Protección térmica, muestreo y ventanas de voto.
        cambiar_smc(mmio, GENERAL_PWRMGT, 1 << 2, 0);
        mmio.escribir_smc(CG_SSP, 0x00c8);
        cambiar_smc(mmio, CG_DISPLAY_GAP_CNTL, 3 | 3 << 24, 3 | 1 << 24);
        cambiar_smc(mmio, SCLK_PWRMGT_CNTL, 3 << 4, 0);
        for (n, v) in (0u32..).zip(VENTANAS_DE_VOTO) {
            mmio.escribir_smc(CG_FTV_0 + n * 4, v);
        }
        subir(mmio, &datos.programa)?;
        vi::pasar_de_juego(mmio, true);
        let modelo = potencia::modelo(datos.identificador, hawaii);
        let armado = RepartoCi::subir_tablas(&placa, &modelo, mmio, ordenes);
        let armada = match armado {
            Ok(a) => a,
            Err(f) => {
                vi::pasar_de_juego(mmio, false);
                return Err(f);
            }
        };
        let este = RepartoCi {
            maximo: u32::try_from(armada.motor.len().saturating_sub(1)).unwrap_or(0),
            motor_arranque: u32::try_from(armada.motor_arranque).unwrap_or(0),
            memoria_maxima: u32::try_from(armada.memoria.len().saturating_sub(1)).unwrap_or(0),
            memoria_arranque: u32::try_from(armada.memoria_arranque).unwrap_or(0),
            reparte_memoria: armada.mc.is_some(),
        };
        match este.pasos(&placa, &modelo, mmio) {
            Ok(()) => Ok((este, sin_mc)),
            Err(f) => {
                // Lo que se llegó a encender se apaga; el fallo que vale es el primero.
                let _ = este.apagar(mmio);
                Err(f)
            }
        }
    }

    fn subir_tablas(
        placa: &Placa,
        modelo: &potencia::Modelo,
        mmio: &Mmio,
        ordenes: &mut Ordenes,
    ) -> Result<Armada, Fallo> {
        mmio.cambiar(SMC_IND_ACCESS_CNTL, AVANZA_0, 0);
        let dpm = smc::puntero(mmio, CAB_DPM)?;
        let arbitro = smc::puntero(mmio, CAB_ARBITRO)?;
        let fusibles = smc::puntero(mmio, CAB_FUSIBLES)?;
        let mut armada = tabla::armar(placa, mmio, ordenes)?;
        potencia::en_la_tabla(modelo, placa, &mut armada.dpm)?;
        let tabla_de_fusibles = potencia::fusibles(modelo, placa, &armada.vddc)?;
        smc::escribir(mmio, dpm + tabla::DESDE as u32, armada.dpm.get(tabla::DESDE..).unwrap_or(&[]))?;
        smc::escribir(mmio, arbitro, &armada.arbitro)?;
        // El primer byte de la tabla de tiempos dice qué juego está en uso.
        let primera = smc::leer(mmio, arbitro)? & 0x00ff_ffff | 0x0b << 24;
        smc::escribir(mmio, arbitro, &primera.to_be_bytes())?;
        if let Some(mc) = &armada.mc {
            smc::escribir(mmio, smc::puntero(mmio, CAB_MC)?, mc)?;
        }
        smc::escribir(mmio, fusibles, &tabla_de_fusibles)?;
        Ok(armada)
    }

    fn pasos(&self, placa: &Placa, modelo: &potencia::Modelo, mmio: &Mmio) -> Result<(), Fallo> {
        arrancar(mmio)?;
        let registros = smc::puntero(mmio, CAB_REGISTROS)?;
        if placa.pata_vrhot.is_some() {
            smc::mensaje(mmio, MSG_AVISO_DE_REGULADOR, 0)?;
        }
        smc::mensaje(mmio, MSG_SIN_PANTALLA_NO, 0)?;
        cambiar_smc(mmio, SCLK_PWRMGT_CNTL, 1, 0);
        smc::mensaje(mmio, MSG_ENCENDER_SUENO, 0)?;
        cambiar_smc(mmio, GENERAL_PWRMGT, 0, 1);
        cambiar_smc(mmio, SCLK_PWRMGT_CNTL, 0, 1 << 21);
        smc::escribir(mmio, registros + REG_CAMBIO_DE_VOLTAJE, &0x1000u32.to_be_bytes())?;
        mmio.cambiar(BIF_LNCNT_RESET, 1, 0);
        smc::mensaje(mmio, MSG_ENCENDER_VOLTAJE, 0)?;
        smc::mensaje(mmio, MSG_ENCENDER_DPM, 0)?;
        self.limitar(mmio, self.motor_arranque, self.motor_arranque)?;
        if self.reparte_memoria {
            smc::mensaje(mmio, MSG_ENCENDER_MCLK, 0)?;
            self.memoria(mmio, false)?;
            mmio.cambiar(MC_SEQ_CNTL_3, 0, 1 << 31);
            mmio.escribir_smc(LCAC_MC0_CNTL, 0x05);
            mmio.escribir_smc(LCAC_MC1_CNTL, 0x05);
            mmio.escribir_smc(LCAC_CPL_CNTL, 0x10_0005);
            espera::pausa_us(10);
            mmio.escribir_smc(LCAC_MC0_CNTL, 0x40_0005);
            mmio.escribir_smc(LCAC_MC1_CNTL, 0x40_0005);
            mmio.escribir_smc(LCAC_CPL_CNTL, 0x50_0005);
        }
        // El enlace lo gobierna el controlador, no el SMC.
        smc::mensaje(mmio, MSG_APAGAR_PCIE, 0)?;
        // Los topes de consumo y corriente de la placa.
        smc::mensaje(mmio, MSG_ENCENDER_CAC, 0)?;
        if modelo.con_modelo_termico {
            smc::mensaje(mmio, MSG_ENCENDER_DTE, 0)?;
        }
        smc::mensaje(mmio, MSG_ENCENDER_TOPE_A, 0)?;
        smc::mensaje(mmio, MSG_ENCENDER_TOPE_W, 0)?;
        let potencia = placa.tablas.potencia.ok_or_else(|| Fallo::no_soportado("una placa sin tabla de PowerTune"))?;
        smc::mensaje(mmio, MSG_FIJAR_TOPE_W, u32::from(potencia.maximo_w) * 256)?;
        smc::mensaje(mmio, MSG_FIJAR_TDP, u32::from(potencia.configurable_w))?;
        Ok(())
    }

    /// Deja al SMC repartir entre los niveles `desde` y `hasta` del motor.
    pub fn limitar(&self, mmio: &Mmio, desde: u32, hasta: u32) -> Result<(), Fallo> {
        let mascara = (desde.min(self.maximo)..=hasta.min(self.maximo)).fold(0u32, |m, n| m | 1 << n.min(31));
        smc::mensaje(mmio, MSG_MASCARA_MOTOR, mascara).map(|_| ())
    }

    /// La memoria en su reloj más alto o en el de arranque: un solo nivel, para
    /// que no cambie con las pantallas encendidas.
    pub fn memoria(&self, mmio: &Mmio, alta: bool) -> Result<(), Fallo> {
        if !self.reparte_memoria {
            return Ok(());
        }
        let nivel = if alta { self.memoria_maxima } else { self.memoria_arranque };
        smc::mensaje(mmio, MSG_MASCARA_MEMORIA, 1 << nivel.min(31)).map(|_| ())
    }

    /// Vuelve a los niveles de arranque y para el SMC.
    pub fn apagar(&self, mmio: &Mmio) -> Result<(), Fallo> {
        if !en_marcha(mmio) {
            vi::pasar_de_juego(mmio, false);
            return Ok(());
        }
        let mut resultado = self
            .limitar(mmio, self.motor_arranque, self.motor_arranque)
            .and_then(|()| self.memoria(mmio, false));
        let mut pedir = |msg: u32| {
            let r = smc::mensaje(mmio, msg, 0).map(|_| ());
            if resultado.is_ok() {
                resultado = r;
            }
        };
        pedir(MSG_APAGAR_TOPE_W);
        pedir(MSG_APAGAR_TOPE_A);
        pedir(MSG_APAGAR_DTE);
        pedir(MSG_APAGAR_CAC);
        cambiar_smc(mmio, GENERAL_PWRMGT, 1, 0);
        cambiar_smc(mmio, SCLK_PWRMGT_CNTL, 1 << 21, 0);
        pedir(MSG_APAGAR_DPM);
        if self.reparte_memoria {
            pedir(MSG_APAGAR_MCLK);
        }
        pedir(MSG_APAGAR_VOLTAJE);
        pedir(MSG_APAGAR_SUENO);
        pedir(MSG_VUELTA_A_FABRICA);
        parar(mmio);
        vi::pasar_de_juego(mmio, false);
        resultado
    }
}
