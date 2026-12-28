//! El firmware y los datos de placa de ath10k, y su subida por BMI.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::fallo::Causa;
use controlador::modulo::Diario;
use controlador::pci::{Coherente, Dma};
use controlador::{Fallo, Firmware};
use qualcomm_wifi::archivos::{cuerpo, de_board2, elementos};
use qualcomm_wifi::bmi::{self, CanalBmi};
use qualcomm_wifi::le::{o32, poner32};

/// Versiones del WMI que anuncia el firmware.
pub const WMI_PRINCIPAL: u32 = 1;
pub const WMI_10_1: u32 = 2;
pub const WMI_10_2: u32 = 3;
pub const WMI_TLV: u32 = 4;
pub const WMI_10_2_4: u32 = 5;
pub const WMI_10_4: u32 = 6;

pub const HTT_PRINCIPAL: u32 = 1;
pub const HTT_10_1: u32 = 2;
pub const HTT_TLV: u32 = 3;
pub const HTT_10_4: u32 = 4;

/// Bits de `FEATURES`.
pub mod rasgo {
    pub const GESTION_POR_WMI: u32 = 0;
    pub const WMI_10X: u32 = 1;
    pub const WMI_10_2: u32 = 4;
    pub const IGNORAR_RESULTADO_OTP: u32 = 7;
    pub const SIN_RELLENO_4DIR: u32 = 8;
    pub const OMITIR_RELOJ: u32 = 9;
    pub const GESTION_POR_REFERENCIA: u32 = 18;
}

pub struct Imagen {
    pub archivo: String,
    pub version: String,
    pub rasgos: u64,
    pub wmi: u32,
    pub htt: u32,
    principal: Vec<u8>,
    otp: Vec<u8>,
    intercambio: Vec<u8>,
}

impl Imagen {
    pub fn tiene(&self, rasgo: u32) -> bool {
        self.rasgos & (1 << rasgo) != 0
    }

    /// `bus` es vacío por PCIe, «sdio-» o «usb-» por los demás.
    pub fn cargar(fw: &Firmware, carpeta: &str, bus: &str) -> Result<Imagen, Fallo> {
        for n in (2..=6).rev() {
            let nombre = format!("{}/firmware-{}{}.bin", carpeta, bus, n);
            match fw.leer(&nombre) {
                Ok(d) => return Imagen::leer(&d, nombre),
                Err(f) if f.causa == Causa::FaltaFirmware => {}
                Err(f) => return Err(f),
            }
        }
        Err(Fallo::nuevo(Causa::FaltaFirmware, format!("no está {}/firmware-{}6.bin ni uno anterior", carpeta, bus)))
    }

    fn leer(d: &[u8], archivo: String) -> Result<Imagen, Fallo> {
        let resto = cuerpo(d, "QCA-ATH10K", true, &archivo)?;
        let mut r = Imagen {
            archivo,
            version: String::new(),
            rasgos: 0,
            wmi: 0,
            htt: 0,
            principal: Vec::new(),
            otp: Vec::new(),
            intercambio: Vec::new(),
        };
        for e in elementos(resto, true)? {
            match e.id {
                0 => r.version = String::from_utf8_lossy(e.datos).trim_end_matches('\0').into(),
                2 => {
                    for (i, &b) in e.datos.iter().take(8).enumerate() {
                        r.rasgos |= u64::from(b) << (8 * i);
                    }
                }
                3 => r.principal = e.datos.to_vec(),
                4 => r.otp = e.datos.to_vec(),
                5 => r.wmi = o32(e.datos, 0),
                6 => r.htt = o32(e.datos, 0),
                7 => r.intercambio = e.datos.to_vec(),
                _ => {}
            }
        }
        if r.principal.is_empty() {
            return Err(Fallo::protocolo(format!("«{}» no trae la imagen del firmware", r.archivo)));
        }
        if r.wmi == 0 {
            r.wmi = match (r.tiene(rasgo::WMI_10X), r.tiene(rasgo::WMI_10_2)) {
                (true, true) => WMI_10_2,
                (true, false) => WMI_10_1,
                _ => WMI_PRINCIPAL,
            };
        }
        if r.htt == 0 {
            r.htt = match r.wmi {
                WMI_TLV => HTT_TLV,
                WMI_10_4 => HTT_10_4,
                WMI_PRINCIPAL => HTT_PRINCIPAL,
                _ => HTT_10_1,
            };
        }
        Ok(r)
    }
}

/// De dónde sale el dato de placa: los identificadores para buscarlo en
/// `board-2.bin`.
pub struct Placa {
    pub bus: &'static str,
    pub pci: (u16, u16, u16, u16),
    /// El identificador PCI del chip, que algunos firmware exigen encontrar.
    pub chip: u16,
}

fn buscar_placa(fw: &Firmware, carpeta: &str, nombres: &[String], tipo: u32, sueltos: &str) -> Result<(String, Vec<u8>), Fallo> {
    let dos = format!("{}/board-2.bin", carpeta);
    let mut motivo = match fw.leer(&dos) {
        Ok(d) => match de_board2(&d, "QCA-ATH10K-BOARD", tipo, nombres) {
            Ok((nombre, datos)) => return Ok((format!("{} «{}»", dos, nombre), datos.to_vec())),
            Err(f) => f,
        },
        Err(f) => f,
    };
    let uno = format!("{}/{}", carpeta, sueltos);
    match fw.leer(&uno) {
        Ok(d) => Ok((uno, d)),
        Err(f) => {
            motivo.texto = format!("sin dato de placa para {:?}: {}; {}", nombres, motivo, f);
            Err(motivo)
        }
    }
}

const HI_HOST_INTEREST: u32 = 0x00;
const HI_OPCIONES: u32 = 0x10;
const HI_BIG_ENDIAN: u32 = 0x44;
const HI_PLACA: u32 = 0x54;
const HI_PLACA_LISTA: u32 = 0x58;
const HI_PATA_UART: u32 = 0x80;
const HI_PARAMS_UART_HCI: u32 = 0xbc;
const HI_SERIE: u32 = 0x14;
const HI_INTERCAMBIO: u32 = 0x104;
const DESPLAZAMIENTO_PLACA_EXT: u32 = 0x3000;

/// Lo que hace falta saber del chip para arrancarlo.
pub struct Chip {
    pub carga: u32,
    pub pata_uart: u32,
    pub parametro_otp: u32,
    pub largo_placa: usize,
    pub largo_placa_ext: usize,
}

struct Arranque<'a> {
    c: &'a mut dyn CanalBmi,
    hi: u32,
}

impl Arranque<'_> {
    fn escribir_hi(&mut self, campo: u32, v: u32) -> Result<(), Fallo> {
        bmi::escribir32(self.c, self.hi + campo, v).map_err(|e| e.en(&format!("campo {:#x} de «host interest»", campo)))
    }

    fn leer_hi(&mut self, campo: u32) -> Result<u32, Fallo> {
        bmi::leer32(self.c, self.hi + campo).map_err(|e| e.en(&format!("campo {:#x} de «host interest»", campo)))
    }

    /// Sube el OTP y lo ejecuta con `parametro`.
    fn otp(&mut self, carga: u32, otp: &[u8], parametro: u32) -> Result<u32, Fallo> {
        bmi::subir_comprimido(self.c, carga, otp).map_err(|e| e.en("al subir el OTP"))?;
        bmi::ejecutar(self.c, carga, parametro).map_err(|e| e.en("al ejecutar el OTP"))
    }
}

/// El código que el firmware carga y descarga sobre la marcha: se copia a
/// memoria del equipo y se le dice dónde está. Vive mientras el firmware corra.
fn intercambio(c: &mut dyn CanalBmi, dma: &Dma, datos: &[u8]) -> Result<Coherente, Fallo> {
    let total = datos.len().next_multiple_of(2);
    if total > 512 * 1024 {
        return Err(Fallo::protocolo(format!("el código intercambiable mide {} bytes", total)));
    }
    let memoria = dma.coherente(total)?;
    let mut i = 0;
    let mut escrito = 0;
    // Cada trozo es {dirección, largo, datos}; el último, de 16 bytes, tiene
    // largo 0 (dentro de su firma de ceros) y dónde escribir la descripción.
    let destino = loop {
        if datos.len().saturating_sub(i) < 16 {
            return Err(Fallo::protocolo("el código intercambiable no tiene cola"));
        }
        let largo = o32(datos, i + 4) as usize;
        if largo == 0 {
            if datos.len() - i != 16 || datos[i..i + 12].iter().any(|&b| b != 0) {
                return Err(Fallo::protocolo("la cola del código intercambiable no es la esperada"));
            }
            break o32(datos, i + 12);
        }
        let Some(trozo) = datos.get(i + 8..(i + 8).saturating_add(largo)) else {
            return Err(Fallo::protocolo("un trozo del código intercambiable se sale del archivo"));
        };
        memoria.copiar_a(escrito, trozo);
        escrito += largo;
        i += 8 + largo;
    };
    // {tamaño intercambiado, segmentos, tamaño, log2, direcciones[16], 16 × u64}
    let mut info = [0u8; 208];
    poner32(&mut info, 0, escrito as u32);
    poner32(&mut info, 4, 1);
    poner32(&mut info, 8, total as u32);
    poner32(&mut info, 12, total.ilog2());
    poner32(&mut info, 16, memoria.bus() as u32);
    bmi::escribir_memoria(c, destino, &info).map_err(|e| e.en("al describir el código intercambiable"))?;
    Ok(memoria)
}

/// Lo que queda al arrancar: hay que conservar `intercambio` mientras el
/// firmware corra.
pub struct Arrancado {
    pub intercambio: Option<Coherente>,
    pub placa: String,
}

/// La fase BMI entera: calibración y placa, firmware y `BMI_DONE`.
#[allow(clippy::too_many_arguments)]
pub fn arrancar(
    c: &mut dyn CanalBmi,
    dma: Option<&Dma>,
    fw: &Firmware,
    carpeta: &str,
    imagen: &Imagen,
    chip: &Chip,
    placa: &Placa,
    hi: u32,
    diario: &mut Diario,
) -> Result<Arrancado, Fallo> {
    let mut a = Arranque { c, hi };
    a.escribir_hi(HI_HOST_INTEREST, 2)?;
    let mut op = a.leer_hi(HI_OPCIONES)?;
    // Un aparato, modo punto de acceso (así lo pide el firmware) y la dirección
    // la pone el equipo.
    op |= 1 << 9 | 2 << 0x0c | 1 << 3;
    a.escribir_hi(HI_OPCIONES, op)?;
    a.escribir_hi(HI_BIG_ENDIAN, 0)?;
    a.escribir_hi(HI_INTERCAMBIO, 0)?;
    // Algunos chips exigen encontrar aquí su identificador PCI.
    a.escribir_hi(HI_PARAMS_UART_HCI, u32::from(placa.chip))?;

    let vendedor = format!(
        "bus={},vendor={:04x},device={:04x},subsystem-vendor={:04x},subsystem-device={:04x}",
        placa.bus, placa.pci.0, placa.pci.1, placa.pci.2, placa.pci.3
    );
    // La identidad de placa que guarda el OTP, si la tiene.
    let mut nombres = alloc::vec![vendedor];
    let mut chip_bmi = 0;
    let mut extendida = false;
    if !imagen.otp.is_empty() {
        let r = a.otp(chip.carga, &imagen.otp, 0x10)?;
        let placa_id = (r & 0x7c00) >> 10;
        chip_bmi = (r & 0x1_8000) >> 15;
        extendida = r & 0x4_0000 != 0;
        if r & 0xff == 0 && placa_id != 0 {
            nombres = alloc::vec![format!("bus={},bmi-chip-id={},bmi-board-id={}", placa.bus, chip_bmi, placa_id)];
        } else {
            diario.anotar(format!("el OTP no tiene identificador de placa (contestó {:#010x})", r));
        }
    }
    let (origen, datos) = buscar_placa(fw, carpeta, &nombres, 0, "board.bin")?;
    diario.anotar(format!("placa: {} ({} bytes)", origen, datos.len()));
    let direccion = a.leer_hi(HI_PLACA)?;
    let largo = datos.len().min(chip.largo_placa);
    bmi::escribir_memoria(a.c, direccion, &datos[..largo]).map_err(|e| e.en("al subir el dato de placa"))?;
    a.escribir_hi(HI_PLACA_LISTA, 1)?;
    if extendida && chip.largo_placa_ext != 0 {
        let r = a.otp(chip.carga, &imagen.otp, 0x4_0000)?;
        if r != 0 {
            let nombre = [format!("bus={},bmi-chip-id={},bmi-eboard-id={}", placa.bus, chip_bmi, r & 0xff)];
            let (origen, ext) = buscar_placa(fw, carpeta, &nombre, 1, "eboard.bin")?;
            diario.anotar(format!("placa extendida: {}", origen));
            let largo = ext.len().min(chip.largo_placa_ext);
            bmi::escribir_memoria(a.c, direccion + DESPLAZAMIENTO_PLACA_EXT, &ext[..largo])?;
        }
    }
    // Con la placa puesta, el OTP la calibra con la EEPROM.
    if !imagen.otp.is_empty() {
        let r = a.otp(chip.carga, &imagen.otp, chip.parametro_otp)?;
        if r != 0 && !imagen.tiene(rasgo::IGNORAR_RESULTADO_OTP) {
            return Err(Fallo::protocolo(format!("el OTP rechazó la calibración ({:#010x})", r)));
        }
    }

    let memoria = if imagen.intercambio.is_empty() {
        None
    } else {
        let Some(dma) = dma else {
            return Err(Fallo::no_soportado("el código intercambiable fuera de PCIe"));
        };
        Some(intercambio(a.c, dma, &imagen.intercambio)?)
    };
    bmi::subir_comprimido(a.c, chip.carga, &imagen.principal).map_err(|e| e.en("al subir el firmware"))?;
    a.escribir_hi(HI_SERIE, 0)?;
    a.escribir_hi(HI_PATA_UART, chip.pata_uart)?;
    bmi::terminar(a.c).map_err(|e| e.en("al arrancar el firmware"))?;
    Ok(Arrancado { intercambio: memoria, placa: origen })
}
