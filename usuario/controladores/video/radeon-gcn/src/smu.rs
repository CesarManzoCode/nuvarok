//! La carga del microcódigo en Volcanic Islands y Polaris, que hace el SMU
//! (`smu7_smumgr.c` y `smu8_smumgr.c`). En las tarjetas hay que arrancarlo
//! antes con su propio firmware; en las gráficas integradas (Carrizo, Stoney) ya
//! lo dejó andando el firmware de la máquina. En los dos casos se le da un
//! índice de imágenes en memoria y se espera a que diga cuáles puso.
//!
//! No se gobiernan relojes ni voltajes: quedan como los dejó el BIOS.

use alloc::format;
use alloc::vec::Vec;

use controlador::{Causa, Fallo, Firmware, espera, pci::dma};

use crate::chip::{Chip, Familia};
use crate::memoria::{Almacen, Bloque, Gmc};
use crate::microcodigo::Microcodigo;
use crate::mmio::Mmio;

const PAGINA: u32 = 4096;
const PLAZO_US: u64 = 2_000_000;

// Mensajería y memoria del SMU de las tarjetas (SMU 7).
const SMC_IND_ACCESS_CNTL: u32 = 0x92;
const SMC_MESSAGE_0: u32 = 0x94;
const SMC_RESP_0: u32 = 0x95;
const SMC_MSG_ARG_0: u32 = 0xa4;
const SMC_IND_INDEX_0: u32 = 0x80;
const SMC_IND_DATA_0: u32 = 0x81;
const SMC_IND_INDEX_11: u32 = 0x1ac;
const SMC_IND_DATA_11: u32 = 0x1ad;
/// `SMC_IND_ACCESS_CNTL`: que el índice avance solo.
const AVANZA_0: u32 = 1;
const AVANZA_11: u32 = 1 << 11;

// Registros del bus interno del SMC.
const SMC_SYSCON_RESET_CNTL: u32 = 0x8000_0000;
const SMC_SYSCON_CLOCK_CNTL_0: u32 = 0x8000_0004;
const SMC_SYSCON_MISC_CNTL: u32 = 0x8000_0010;
const SMC_PC_C: u32 = 0x8000_0370;
const RCU_UC_EVENTS: u32 = 0xc000_0004;
const SMU_STATUS: u32 = 0xe000_3088;
const SMU_FIRMWARE: u32 = 0xe000_30a4;
const SMU_INPUT_DATA: u32 = 0xe000_30b8;
const BOOT_SEQ_DONE: u32 = 1 << 7;
const INTERRUPTS_ENABLED_RCU: u32 = 1 << 16;
const INTERRUPTS_ENABLED_FW: u32 = 1;
const SMU_DONE: u32 = 1;
const SMU_PASS: u32 = 1 << 1;
const SMU_MODE: u32 = 1 << 16;
const SMU_SEL: u32 = 1 << 17;
const AUTO_START: u32 = 1 << 31;

/// Dónde está el programa en la memoria del SMC y la cabecera que lo describe.
const SMC_PROGRAMA: u32 = 0x2_0000;
const SMC_CABECERA_REGISTROS: u32 = 48;
const SMC_TAMANO: usize = 0x2_0000;

const MSG_PRUEBA: u32 = 0x100;
const MSG_INDICE_ALTO: u32 = 0x250;
const MSG_INDICE_BAJO: u32 = 0x251;
const MSG_TRABAJO_ALTO: u32 = 0x252;
const MSG_TRABAJO_BAJO: u32 = 0x253;
const MSG_CARGAR: u32 = 0x254;

// SMU 8.
const MP0PUB_IND_INDEX: u32 = 0x180;
const MP0PUB_IND_DATA: u32 = 0x181;
const SRBM2P_MSG_0: u32 = 0x1c0;
const SRBM2P_RESP_0: u32 = 0x1d0;
const SRBM2P_ARG_0: u32 = 0x1e0;
/// `UcodeLoadStatus` de la cabecera del SMU 8, en su memoria.
const ESTADO_DE_CARGA_8: u32 = 0x1000_0000 + 0x1_ff80 + 24;
const MSG8_INDICE_ALTO: u32 = 0x33;
const MSG8_INDICE_BAJO: u32 = 0x34;
const MSG8_PREPARAR: u32 = 0x252;
const MSG8_EJECUTAR: u32 = 0x254;
const TAREA_CARGAR: u32 = 1;
const FIN_DE_TAREAS: u32 = 0xffff;
const TRABAJOS: usize = 32;

/// Qué microcódigo se carga. El orden es el del índice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Motor {
    Sdma0,
    Sdma1,
    Ce,
    Pfp,
    Me,
    /// El MEC: su programa y sus dos tablas de saltos.
    Mec,
    MecJt1,
    MecJt2,
    Rlc,
}

impl Motor {
    /// Su identificador y su bit en el índice del SMU 7 (`smu_ucode_xfer_vi.h`).
    fn en_smu7(self) -> u16 {
        match self {
            Motor::Sdma0 => 1,
            Motor::Sdma1 => 2,
            Motor::Ce => 3,
            Motor::Pfp => 4,
            Motor::Me => 5,
            Motor::Mec => 6,
            Motor::MecJt1 => 7,
            Motor::MecJt2 => 8,
            Motor::Rlc => 10,
        }
    }

    /// El del SMU 8 (`smu_ucode_xfer_cz.h`). El programa del MEC no lo carga
    /// él: lo lee el MEC de memoria.
    fn en_smu8(self) -> Option<u32> {
        match self {
            Motor::Sdma0 => Some(0),
            Motor::Sdma1 => Some(1),
            Motor::Ce => Some(2),
            Motor::Pfp => Some(3),
            Motor::Me => Some(4),
            Motor::Mec => None,
            Motor::MecJt1 => Some(5),
            Motor::MecJt2 => Some(6),
            Motor::Rlc => Some(8),
        }
    }

    fn archivo(self) -> &'static str {
        match self {
            Motor::Sdma0 => "sdma",
            Motor::Sdma1 => "sdma1",
            Motor::Ce => "ce",
            Motor::Pfp => "pfp",
            Motor::Me => "me",
            Motor::Mec | Motor::MecJt1 | Motor::MecJt2 => "mec",
            Motor::Rlc => "rlc",
        }
    }

    /// Polaris tiene una segunda versión del microcódigo del procesador de
    /// órdenes, que se prefiere.
    fn leer(self, firmware: &Firmware, chip: Chip) -> Result<Microcodigo, Fallo> {
        let polaris = matches!(chip, Chip::Polaris10 | Chip::Polaris11 | Chip::Polaris12);
        if polaris && !matches!(self, Motor::Sdma0 | Motor::Sdma1 | Motor::Rlc) {
            if let Ok(m) = Microcodigo::leer(firmware, chip, &format!("{}_2", self.archivo())) {
                return Ok(m);
            }
        }
        Microcodigo::leer(firmware, chip, self.archivo())
    }

    /// Qué bytes de su archivo se cargan. El MEC trae detrás de su programa una
    /// tabla de saltos, que va aparte (`jt_offset` y `jt_size`, en palabras, en
    /// los bytes 36 y 40 de la cabecera).
    fn imagen(self, chip: Chip, ucode: &Microcodigo) -> Result<Vec<u32>, Fallo> {
        let bytes = |en: usize| -> Result<usize, Fallo> { Ok((ucode.u32_en(en)? as usize).saturating_mul(4)) };
        let palabras: Vec<u32> = match self {
            // En las gráficas integradas el MEC lee su archivo entero.
            Motor::Mec if !chip.integrada() => ucode.palabras().take(bytes(36)? / 4).collect(),
            Motor::MecJt1 | Motor::MecJt2 => ucode.palabras().skip(bytes(36)? / 4).take(bytes(40)? / 4).collect(),
            _ => ucode.palabras().collect(),
        };
        if palabras.is_empty() || palabras.len() > 1 << 18 {
            return Err(Fallo::protocolo(format!("{}: tamaño imposible", ucode.nombre)));
        }
        Ok(palabras)
    }
}

/// Lo que se carga en cada chip. Stoney tiene un solo motor SDMA y un solo
/// MEC.
fn motores(chip: Chip) -> &'static [Motor] {
    use Motor::{Ce, Me, Mec, MecJt1, MecJt2, Pfp, Rlc, Sdma0, Sdma1};
    if chip == Chip::Stoney {
        &[Sdma0, Ce, Pfp, Me, Mec, MecJt1, Rlc]
    } else {
        &[Sdma0, Sdma1, Ce, Pfp, Me, Mec, MecJt1, MecJt2, Rlc]
    }
}

struct Parte {
    motor: Motor,
    version: u32,
    palabras: Vec<u32>,
    /// Dónde queda su imagen dentro del búfer de imágenes.
    en: u32,
}

/// Los registros que cambian de un SMU 7 a otro.
#[derive(Clone, Copy)]
struct Siete {
    banderas: u32,
    /// `UcodeLoadStatus` dentro de los registros del firmware del SMC.
    estado: u32,
}

fn siete(chip: Chip) -> Siete {
    match chip {
        // SMU 7.1.1.
        Chip::Topaz => Siete { banderas: 0x33000, estado: 104 },
        // SMU 7.1.2.
        Chip::Tonga => Siete { banderas: 0x3f800, estado: 108 },
        // SMU 7.1.3.
        _ => Siete { banderas: 0x3f000, estado: 108 },
    }
}

/// El nombre del firmware del SMC: algunas placas piden uno propio.
fn archivo_del_smc(chip: Chip, identificador: u32, revision: u32, firmado: bool) -> Result<&'static str, Fallo> {
    let d = identificador;
    let r = revision;
    Ok(match chip {
        Chip::Topaz => {
            let propio = (d == 0x6900 && matches!(r, 0x81 | 0x83 | 0xd1 | 0xd3)) || (d == 0x6907 && r == 0x87);
            if propio { "amdgpu/topaz_k_smc.bin" } else { "amdgpu/topaz_smc.bin" }
        }
        Chip::Tonga => {
            if matches!(d, 0x6938 | 0x6939) && r == 0xf1 { "amdgpu/tonga_k_smc.bin" } else { "amdgpu/tonga_smc.bin" }
        }
        Chip::Fiji => "amdgpu/fiji_smc.bin",
        Chip::Polaris10 => {
            if !firmado {
                "amdgpu/polaris10_smc_sk.bin"
            } else if (d == 0x67df && matches!(r, 0xe3 | 0xe4 | 0xe5 | 0xe7 | 0xef)) || (d == 0x6fdf && matches!(r, 0xe7 | 0xef | 0xff)) {
                "amdgpu/polaris10_k_smc.bin"
            } else if d == 0x67df && matches!(r, 0xe1 | 0xf7) {
                "amdgpu/polaris10_k2_smc.bin"
            } else {
                "amdgpu/polaris10_smc.bin"
            }
        }
        Chip::Polaris11 => {
            if !firmado {
                "amdgpu/polaris11_smc_sk.bin"
            } else if (d == 0x67ef && matches!(r, 0xe0 | 0xe5)) || (d == 0x67ff && matches!(r, 0xcf | 0xef | 0xff)) {
                "amdgpu/polaris11_k_smc.bin"
            } else if d == 0x67ef && r == 0xe2 {
                "amdgpu/polaris11_k2_smc.bin"
            } else {
                "amdgpu/polaris11_smc.bin"
            }
        }
        Chip::Polaris12 => {
            let propio = (d == 0x6987 && matches!(r, 0xc0 | 0xc1 | 0xc3 | 0xc7)) || (d == 0x6981 && matches!(r, 0x00 | 0x01 | 0x10));
            if propio { "amdgpu/polaris12_k_smc.bin" } else { "amdgpu/polaris12_smc.bin" }
        }
        Chip::VegaM => "amdgpu/vegam_smc.bin",
        _ => return Err(Fallo::no_soportado(&format!("el SMU de {}", chip.nombre()))),
    })
}

pub struct Smu {
    chip: Chip,
    partes: Vec<Parte>,
    /// El firmware del SMC, en las tarjetas.
    smc: Option<Microcodigo>,
    /// Las imágenes de los microcódigos, en memoria del sistema.
    imagenes: Bloque,
    /// El índice que lee el SMU, en memoria de video.
    indice: Bloque,
    /// Memoria de trabajo del SMU (de Tonga en adelante).
    trabajo: Option<Bloque>,
}

impl Smu {
    /// Lee los archivos (una vez: al volver de dormir el disco puede no estar) y
    /// aparta la memoria.
    pub fn nuevo(gmc: &mut Gmc, firmware: &Firmware, chip: Chip, identificador: u32, revision: u32) -> Result<Smu, Fallo> {
        if chip.familia() != Familia::Vi {
            return Err(Fallo::no_soportado(&format!("cargar microcódigo por el SMU en {}", chip.nombre())));
        }
        let smc = if chip.integrada() {
            None
        } else {
            // `SMU_SEL` dice si la placa pide el firmware firmado.
            let firmado = gmc.mmio.leer_smc(SMU_FIRMWARE) & SMU_SEL != 0;
            Some(Microcodigo::leer_archivo(firmware, archivo_del_smc(chip, identificador, revision, firmado)?)?)
        };
        let mut partes = Vec::new();
        let mut total = 0u32;
        for &motor in motores(chip) {
            let ucode = motor.leer(firmware, chip)?;
            let palabras = motor.imagen(chip, &ucode)?;
            let largo = palabras.len() as u32 * 4;
            partes.push(Parte { motor, version: ucode.version, palabras, en: total });
            total = total.saturating_add(largo.next_multiple_of(PAGINA));
        }
        let imagenes = gmc.reservar_sistema(u64::from(total.max(PAGINA)))?;
        let indice = gmc.reservar_video(u64::from(PAGINA), u64::from(PAGINA))?;
        let trabajo = if chip.integrada() || chip == Chip::Topaz {
            None
        } else {
            Some(gmc.reservar_video(200 * u64::from(PAGINA), u64::from(PAGINA))?)
        };
        Ok(Smu { chip, partes, smc, imagenes, indice, trabajo })
    }

    fn escribir_imagenes(&self) -> Result<(), Fallo> {
        let Some(t) = self.imagenes.tramos() else {
            return Err(Fallo::protocolo("las imágenes del microcódigo no están en memoria del sistema"));
        };
        for parte in &self.partes {
            for (n, &palabra) in parte.palabras.iter().enumerate() {
                t.escribir::<u32>(parte.en as usize + n * 4, palabra);
            }
        }
        dma::publicar();
        Ok(())
    }

    fn direccion_de(&self, parte: &Parte) -> u64 {
        self.imagenes.direccion + u64::from(parte.en)
    }

    /// Dónde quedó el programa del MEC.
    pub fn imagen_del_mec(&self) -> Option<u64> {
        self.partes.iter().find(|p| p.motor == Motor::Mec).map(|p| self.direccion_de(p))
    }

    fn escribir_indice(&self, gmc: &Gmc, palabras: &[u32]) -> Result<(), Fallo> {
        let Almacen::Video { desde } = self.indice.almacen else {
            return Err(Fallo::protocolo("el índice del SMU no está en memoria de video"));
        };
        gmc.poner_cero(desde, u64::from(PAGINA));
        for (n, &palabra) in palabras.iter().enumerate() {
            gmc.escribir32(desde + n as u64 * 4, palabra);
        }
        gmc.vaciar_hdp();
        Ok(())
    }

    /// Carga todos los microcódigos. Los motores tienen que estar detenidos.
    pub fn cargar(&mut self, gmc: &Gmc) -> Result<(), Fallo> {
        self.escribir_imagenes()?;
        if self.chip.integrada() { self.cargar_8(gmc) } else { self.cargar_7(gmc) }
    }

    // --- SMU 7 ----------------------------------------------------------------------------

    /// Manda un mensaje y da la respuesta (1: hecho).
    fn mensaje_7(mmio: &Mmio, numero: u32, argumento: u32) -> u32 {
        espera::hasta(100_000, || mmio.leer(SMC_RESP_0) & 0xffff != 0);
        mmio.escribir(SMC_MSG_ARG_0, argumento);
        mmio.escribir(SMC_RESP_0, 0);
        mmio.escribir(SMC_MESSAGE_0, numero);
        espera::hasta(PLAZO_US, || mmio.leer(SMC_RESP_0) & 0xffff != 0);
        mmio.leer(SMC_RESP_0) & 0xffff
    }

    fn mensaje_bien(mmio: &Mmio, numero: u32, argumento: u32) -> Result<(), Fallo> {
        match Smu::mensaje_7(mmio, numero, argumento) {
            1 => Ok(()),
            otra => Err(Fallo::nuevo(Causa::Protocolo, format!("el SMU contestó {otra:#x} al mensaje {numero:#x}"))),
        }
    }

    fn en_marcha(mmio: &Mmio) -> bool {
        mmio.leer_smc(SMC_SYSCON_CLOCK_CNTL_0) & 1 == 0 && mmio.leer_smc(SMC_PC_C) >= 0x20100
    }

    fn cambiar_smc(mmio: &Mmio, registro: u32, quitar: u32, poner: u32) {
        let valor = mmio.leer_smc(registro) & !quitar | poner;
        mmio.escribir_smc(registro, valor);
    }

    fn esperar_smc(mmio: &Mmio, que: &str, registro: u32, mascara: u32) -> Result<(), Fallo> {
        if espera::hasta(PLAZO_US, || mmio.leer_smc(registro) & mascara != 0) {
            Ok(())
        } else {
            Err(Fallo::nuevo(
                Causa::PlazoVencido,
                format!("SMU: {que} (registro {registro:#010x} = {:#010x})", mmio.leer_smc(registro)),
            ))
        }
    }

    fn retener(mmio: &Mmio, si: bool) {
        Smu::cambiar_smc(mmio, SMC_SYSCON_RESET_CNTL, 1, u32::from(si));
    }

    fn reloj(mmio: &Mmio, si: bool) {
        // El bit apaga el reloj.
        Smu::cambiar_smc(mmio, SMC_SYSCON_CLOCK_CNTL_0, 1, u32::from(!si));
    }

    /// El salto del vector de arranque al programa.
    fn saltar_al_arrancar(mmio: &Mmio) {
        mmio.cambiar(SMC_IND_ACCESS_CNTL, AVANZA_11, 0);
        mmio.escribir(SMC_IND_INDEX_11, 0);
        mmio.escribir(SMC_IND_DATA_11, 0xe000_8040);
    }

    /// Sube el firmware del SMC. El de Topaz va con sus bytes al revés y donde
    /// dice su cabecera.
    fn subir_smc(&self, mmio: &Mmio) -> Result<(), Fallo> {
        let smc = self.smc.as_ref().ok_or_else(|| Fallo::protocolo("sin firmware del SMC"))?;
        if smc.cantidad() * 4 > SMC_TAMANO {
            return Err(Fallo::protocolo(format!("{}: {} palabras no caben en el SMC", smc.nombre, smc.cantidad())));
        }
        let topaz = self.chip == Chip::Topaz;
        let (indice, dato, avanza) = if topaz {
            (SMC_IND_INDEX_0, SMC_IND_DATA_0, AVANZA_0)
        } else {
            (SMC_IND_INDEX_11, SMC_IND_DATA_11, AVANZA_11)
        };
        let desde = if topaz { smc.u32_en(32)? } else { SMC_PROGRAMA };
        mmio.escribir(indice, desde);
        mmio.cambiar(SMC_IND_ACCESS_CNTL, 0, avanza);
        for palabra in smc.palabras() {
            mmio.escribir(dato, if topaz { palabra.swap_bytes() } else { palabra });
        }
        mmio.cambiar(SMC_IND_ACCESS_CNTL, avanza, 0);
        Ok(())
    }

    fn arrancar_7(&self, mmio: &Mmio) -> Result<(), Fallo> {
        let chip = siete(self.chip);
        let protegido = self.chip != Chip::Topaz && mmio.leer_smc(SMU_FIRMWARE) & SMU_MODE != 0;
        if self.chip == Chip::Topaz {
            Smu::esperar_smc(mmio, "no terminó su arranque interno", RCU_UC_EVENTS, BOOT_SEQ_DONE)?;
            Smu::cambiar_smc(mmio, SMC_SYSCON_MISC_CNTL, 0, 1);
            Smu::reloj(mmio, false);
            Smu::retener(mmio, true);
            self.subir_smc(mmio)?;
            Smu::saltar_al_arrancar(mmio);
            Smu::reloj(mmio, true);
            Smu::retener(mmio, false);
        } else if !protegido {
            Smu::esperar_smc(mmio, "no terminó su arranque interno", RCU_UC_EVENTS, BOOT_SEQ_DONE)?;
            mmio.escribir_smc(chip.banderas, 0);
            Smu::retener(mmio, true);
            self.subir_smc(mmio)?;
            Smu::saltar_al_arrancar(mmio);
            Smu::reloj(mmio, true);
            Smu::retener(mmio, false);
        } else {
            // Su ROM comprueba la firma y arranca al pedírselo.
            Smu::retener(mmio, true);
            self.subir_smc(mmio)?;
            mmio.escribir_smc(SMU_STATUS, 0);
            Smu::reloj(mmio, true);
            Smu::retener(mmio, false);
            let de_antes = matches!(self.chip, Chip::Tonga | Chip::Fiji);
            if de_antes {
                Smu::cambiar_smc(mmio, SMU_INPUT_DATA, 0, AUTO_START);
                mmio.escribir_smc(chip.banderas, 0);
            }
            Smu::esperar_smc(mmio, "su ROM no quedó lista", RCU_UC_EVENTS, INTERRUPTS_ENABLED_RCU)?;
            let _ = Smu::mensaje_7(mmio, MSG_PRUEBA, SMC_PROGRAMA);
            Smu::esperar_smc(mmio, "no terminó de comprobar su firmware", SMU_STATUS, SMU_DONE)?;
            if mmio.leer_smc(SMU_STATUS) & SMU_PASS == 0 {
                return Err(Fallo::protocolo("el SMU rechazó su firmware"));
            }
            if !de_antes {
                mmio.escribir_smc(chip.banderas, 0);
                Smu::retener(mmio, true);
                Smu::retener(mmio, false);
            }
        }
        Smu::esperar_smc(mmio, "su firmware no arrancó", chip.banderas, INTERRUPTS_ENABLED_FW)
    }

    fn cargar_7(&mut self, gmc: &Gmc) -> Result<(), Fallo> {
        let mmio = &gmc.mmio;
        if !Smu::en_marcha(mmio) {
            self.arrancar_7(mmio)?;
        }
        // Índice: versión, cantidad y una entrada de 7 palabras por imagen.
        let mut indice = alloc::vec![1u32, self.partes.len() as u32];
        let mut mascara = 0u32;
        for parte in &self.partes {
            let direccion = self.direccion_de(parte);
            let id = parte.motor.en_smu7();
            // Las tablas de saltos van en el índice, pero solo Topaz las pide
            // aparte.
            if self.chip == Chip::Topaz || !matches!(parte.motor, Motor::MecJt1 | Motor::MecJt2) {
                mascara |= 1 << id;
            }
            indice.extend_from_slice(&[
                u32::from(id) | (parte.version & 0xffff) << 16,
                (direccion >> 32) as u32,
                direccion as u32,
                0,
                0,
                parte.palabras.len() as u32 * 4,
                u32::from(matches!(parte.motor, Motor::Rlc | Motor::Mec)),
            ]);
        }
        self.escribir_indice(gmc, &indice)?;

        mmio.cambiar(SMC_IND_ACCESS_CNTL, AVANZA_11, 0);
        let cabecera = SMC_PROGRAMA + SMC_CABECERA_REGISTROS;
        let registros = mmio.leer_smc(cabecera);
        if registros == 0 || registros % 4 != 0 || registros >= 0x4_0000 {
            return Err(Fallo::protocolo(format!("el SMU dice tener sus registros en {registros:#x}")));
        }
        let estado = registros + siete(self.chip).estado;
        mmio.escribir_smc(estado, 0);

        if let Some(trabajo) = &self.trabajo {
            let _ = Smu::mensaje_7(mmio, MSG_TRABAJO_ALTO, (trabajo.direccion >> 32) as u32);
            let _ = Smu::mensaje_7(mmio, MSG_TRABAJO_BAJO, trabajo.direccion as u32);
        }
        Smu::mensaje_bien(mmio, MSG_INDICE_ALTO, (self.indice.direccion >> 32) as u32)?;
        Smu::mensaje_bien(mmio, MSG_INDICE_BAJO, self.indice.direccion as u32)?;
        Smu::mensaje_bien(mmio, MSG_CARGAR, mascara)?;
        if !espera::hasta(PLAZO_US, || mmio.leer_smc(estado) & mascara == mascara) {
            return Err(Fallo::nuevo(
                Causa::PlazoVencido,
                format!("el SMU no cargó los microcódigos: estado {:#x} de {mascara:#x}", mmio.leer_smc(estado)),
            ));
        }
        Ok(())
    }

    // --- SMU 8 ----------------------------------------------------------------------------

    fn mensaje_8(mmio: &Mmio, numero: u32, argumento: u32) -> Result<(), Fallo> {
        let listo = || mmio.leer(SRBM2P_RESP_0) != 0;
        if !espera::hasta(PLAZO_US, listo) {
            return Err(Fallo::nuevo(Causa::PlazoVencido, format!("el SMU está ocupado y no toma el mensaje {numero:#x}")));
        }
        mmio.escribir(SRBM2P_ARG_0, argumento);
        mmio.escribir(SRBM2P_RESP_0, 0);
        mmio.escribir(SRBM2P_MSG_0, numero);
        if !espera::hasta(PLAZO_US, listo) {
            return Err(Fallo::nuevo(Causa::PlazoVencido, format!("el SMU no contesta el mensaje {numero:#x}")));
        }
        Ok(())
    }

    fn cargar_8(&mut self, gmc: &Gmc) -> Result<(), Fallo> {
        let mmio = &gmc.mmio;
        // Índice: 32 trabajos sin usar (bytes en 0xff) y la lista de tareas.
        let mut indice = alloc::vec![u32::MAX; TRABAJOS / 4];
        let mut mascara = 0u32;
        let tareas: Vec<(u32, &Parte)> = self.partes.iter().filter_map(|p| Some((p.motor.en_smu8()?, p))).collect();
        let cuantas = tareas.len();
        for (n, &(argumento, parte)) in tareas.iter().enumerate() {
            let direccion = self.direccion_de(parte);
            mascara |= 1 << argumento;
            let siguiente = if n + 1 == cuantas { FIN_DE_TAREAS } else { n as u32 + 1 };
            indice.extend_from_slice(&[
                TAREA_CARGAR | argumento << 8 | siguiente << 16,
                (direccion >> 32) as u32,
                direccion as u32,
                parte.palabras.len() as u32 * 4,
            ]);
        }
        self.escribir_indice(gmc, &indice)?;
        mmio.escribir(MP0PUB_IND_INDEX, ESTADO_DE_CARGA_8);
        mmio.escribir(MP0PUB_IND_DATA, 0);
        Smu::mensaje_8(mmio, MSG8_INDICE_ALTO, (self.indice.direccion >> 32) as u32)?;
        Smu::mensaje_8(mmio, MSG8_INDICE_BAJO, self.indice.direccion as u32)?;
        Smu::mensaje_8(mmio, MSG8_PREPARAR, 0)?;
        Smu::mensaje_8(mmio, MSG8_EJECUTAR, 0)?;
        mmio.escribir(MP0PUB_IND_INDEX, ESTADO_DE_CARGA_8);
        if !espera::hasta(PLAZO_US, || mmio.leer(MP0PUB_IND_DATA) & mascara == mascara) {
            return Err(Fallo::nuevo(
                Causa::PlazoVencido,
                format!("el SMU no cargó los microcódigos: estado {:#x} de {mascara:#x}", mmio.leer(MP0PUB_IND_DATA)),
            ));
        }
        Ok(())
    }
}
