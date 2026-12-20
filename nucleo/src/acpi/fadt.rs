//! FADT (tabla "FACP") y direcciones genéricas (GAS).
//!
//! La FADT dice dónde están los registros de energía de la plataforma
//! (PM1, temporizador PM, GPE), cómo reiniciar, cómo pasar a modo ACPI y qué
//! trae el hardware heredado. Las tablas viejas son más cortas: lo que no
//! cabe en la tabla queda en 0 o en `None`. Las versiones `X_` de 64 bits con
//! GAS se prefieren a las de 32 bits cuando existen.

use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{AtomicUsize, Ordering};

use comun::llamadas::{Cache, Error};

use super::tablas::{leer_u8, leer_u16, leer_u32, leer_u64, mapear};
use crate::cpu::registros::{
    entrada_puerto_8, entrada_puerto_16, entrada_puerto_32, salida_puerto_8, salida_puerto_16,
    salida_puerto_32,
};
use crate::sinc::Una;

// --- Banderas de la FADT (campo Flags) ------------------------------------------
pub const BANDERA_WBINVD: u32 = 1 << 0;
pub const BANDERA_WBINVD_FLUSH: u32 = 1 << 1;
pub const BANDERA_PROC_C1: u32 = 1 << 2;
pub const BANDERA_P_LVL2_UP: u32 = 1 << 3;
/// 1 = no hay botón de encendido fijo (lo describe el AML).
pub const BANDERA_SIN_BOTON_ENCENDIDO: u32 = 1 << 4;
/// 1 = no hay botón de suspensión fijo.
pub const BANDERA_SIN_BOTON_SUSPENSION: u32 = 1 << 5;
/// 1 = el RTC no puede despertar por el registro fijo (RTC_EN de PM1).
pub const BANDERA_FIX_RTC: u32 = 1 << 6;
pub const BANDERA_RTC_S4: u32 = 1 << 7;
/// 1 = el temporizador PM es de 32 bits (0 = de 24 bits).
pub const BANDERA_TMR_VAL_EXT: u32 = 1 << 8;
pub const BANDERA_DCK_CAP: u32 = 1 << 9;
pub const BANDERA_RESET_REG_SUP: u32 = 1 << 10;
pub const BANDERA_CAJA_SELLADA: u32 = 1 << 11;
pub const BANDERA_SIN_PANTALLA: u32 = 1 << 12;
pub const BANDERA_CPU_SW_SLP: u32 = 1 << 13;
pub const BANDERA_PCI_EXP_WAK: u32 = 1 << 14;
pub const BANDERA_USAR_RELOJ_PLATAFORMA: u32 = 1 << 15;
pub const BANDERA_S4_RTC_STS_VALID: u32 = 1 << 16;
pub const BANDERA_ENCENDIDO_REMOTO: u32 = 1 << 17;
pub const BANDERA_APIC_RACIMO: u32 = 1 << 18;
pub const BANDERA_APIC_DESTINO_FISICO: u32 = 1 << 19;
pub const BANDERA_HW_REDUCED_ACPI: u32 = 1 << 20;
pub const BANDERA_LOW_POWER_S0_IDLE: u32 = 1 << 21;

// --- Banderas de IAPC_BOOT_ARCH ---------------------------------------------------
pub const ARQ_DISPOSITIVOS_HEREDADOS: u16 = 1 << 0;
pub const ARQ_8042: u16 = 1 << 1;
pub const ARQ_SIN_VGA: u16 = 1 << 2;
pub const ARQ_MSI_NO_SOPORTADO: u16 = 1 << 3;
pub const ARQ_ASPM_CONTROLADO_POR_FIRMWARE: u16 = 1 << 4;
pub const ARQ_SIN_CMOS_RTC: u16 = 1 << 5;

// --- Espacios de dirección de una GAS ---------------------------------------------
pub const ESPACIO_MEMORIA: u8 = 0;
pub const ESPACIO_PUERTOS: u8 = 1;

// --- Dirección genérica (GAS) -------------------------------------------------------

/// Dirección genérica de ACPI (Generic Address Structure).
///
/// Admite leer y escribir en espacio de memoria (registros mapeados) y de
/// puertos de E/S. El mapeo de memoria se hace la primera vez que se usa y se
/// conserva; por eso los métodos reciben `&self`.
#[derive(Debug)]
pub struct DireccionGenerica {
    /// 0 = memoria, 1 = puertos de E/S (los demás espacios no se soportan).
    pub espacio: u8,
    /// Ancho del registro en bits (0 = el que indica `acceso`).
    pub ancho_bits: u8,
    /// Desplazamiento del campo dentro del registro, en bits.
    pub desplazamiento_bits: u8,
    /// Tamaño de acceso: 0 sin definir, 1 byte, 2 palabra, 3 doble, 4 cuádruple.
    pub acceso: u8,
    pub direccion: u64,
    /// Dirección virtual del registro una vez mapeado (0 = todavía no).
    mapeo: AtomicUsize,
}

impl Clone for DireccionGenerica {
    fn clone(&self) -> Self {
        DireccionGenerica {
            espacio: self.espacio,
            ancho_bits: self.ancho_bits,
            desplazamiento_bits: self.desplazamiento_bits,
            acceso: self.acceso,
            direccion: self.direccion,
            mapeo: AtomicUsize::new(self.mapeo.load(Ordering::Relaxed)),
        }
    }
}

impl DireccionGenerica {
    pub const fn nueva(espacio: u8, ancho_bits: u8, desplazamiento_bits: u8, acceso: u8, direccion: u64) -> Self {
        DireccionGenerica {
            espacio,
            ancho_bits,
            desplazamiento_bits,
            acceso,
            direccion,
            mapeo: AtomicUsize::new(0),
        }
    }

    /// Registro de puertos de E/S de `ancho_bits` bits en `puerto`.
    pub const fn puertos(puerto: u64, ancho_bits: u8) -> Self {
        Self::nueva(ESPACIO_PUERTOS, ancho_bits, 0, 0, puerto)
    }

    /// Interpreta los 12 bytes de una GAS. Devuelve `None` si no caben o si la
    /// dirección es 0 (campo no usado).
    pub fn desde_bytes(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < 12 {
            return None;
        }
        let direccion = leer_u64(bytes, 4);
        if direccion == 0 {
            return None;
        }
        Some(Self::nueva(bytes[0], bytes[1], bytes[2], bytes[3], direccion))
    }

    /// Otra dirección `bytes` más allá de esta, con otro ancho (para llegar al
    /// registro de habilitación de un par estado/habilitación de PM1 o GPE).
    pub fn con_desplazamiento(&self, bytes: u64, ancho_bits: u8) -> DireccionGenerica {
        DireccionGenerica::nueva(
            self.espacio,
            ancho_bits,
            0,
            0,
            self.direccion.wrapping_add(bytes),
        )
    }

    /// Ancho de acceso real en bits: 8, 16, 32 o 64.
    fn ancho_acceso(&self) -> Result<u8, Error> {
        let bits = if self.ancho_bits != 0 {
            u16::from(self.ancho_bits) + u16::from(self.desplazamiento_bits)
        } else {
            match self.acceso {
                1 => 8,
                2 => 16,
                3 => 32,
                4 => 64,
                _ => return Err(Error::ArgumentoInvalido),
            }
        };
        match bits {
            1..=8 => Ok(8),
            9..=16 => Ok(16),
            17..=32 => Ok(32),
            33..=64 => Ok(64),
            _ => Err(Error::ArgumentoInvalido),
        }
    }

    /// Máscara del campo (ya sin desplazar) dentro de un acceso de `ancho` bits.
    fn mascara_campo(&self, ancho: u8) -> u64 {
        let bits = if self.ancho_bits == 0 { ancho } else { self.ancho_bits.min(ancho) };
        if bits >= 64 { u64::MAX } else { (1u64 << bits) - 1 }
    }

    /// Dirección virtual del registro, mapeándolo la primera vez (sin caché).
    fn direccion_virtual(&self, bytes: usize) -> Result<usize, Error> {
        let actual = self.mapeo.load(Ordering::Acquire);
        if actual != 0 {
            return Ok(actual);
        }
        let virtual_ = mapear(self.direccion, bytes, Cache::SinCache)?;
        // Si otra CPU mapeó a la vez, gana la primera; el mapeo sobrante queda
        // sin uso (es un caso de una sola vez en la vida del equipo).
        match self.mapeo.compare_exchange(0, virtual_, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => Ok(virtual_),
            Err(ya) => Ok(ya),
        }
    }

    fn crudo_leer(&self, ancho: u8) -> Result<u64, Error> {
        let bytes = usize::from(ancho / 8);
        match self.espacio {
            ESPACIO_PUERTOS => {
                let puerto = self.puerto(bytes)?;
                // SEGURIDAD: el puerto es un registro de la plataforma descrito
                // por la FADT (un bloque ACPI), con su ancho comprobado.
                Ok(unsafe {
                    match ancho {
                        8 => u64::from(entrada_puerto_8(puerto)),
                        16 => u64::from(entrada_puerto_16(puerto)),
                        _ => u64::from(entrada_puerto_32(puerto)),
                    }
                })
            }
            ESPACIO_MEMORIA => {
                self.comprobar_alineacion(bytes)?;
                let v = self.direccion_virtual(bytes)?;
                // SEGURIDAD: `v` es la dirección virtual de un registro mapeado
                // sin caché con al menos `bytes` bytes, alineada a su ancho.
                Ok(unsafe {
                    match ancho {
                        8 => u64::from(read_volatile(v as *const u8)),
                        16 => u64::from(read_volatile(v as *const u16)),
                        32 => u64::from(read_volatile(v as *const u32)),
                        _ => read_volatile(v as *const u64),
                    }
                })
            }
            _ => Err(Error::NoSoportado),
        }
    }

    fn crudo_escribir(&self, ancho: u8, valor: u64) -> Result<(), Error> {
        let bytes = usize::from(ancho / 8);
        match self.espacio {
            ESPACIO_PUERTOS => {
                let puerto = self.puerto(bytes)?;
                // SEGURIDAD: como en `crudo_leer`; escribir en un registro ACPI
                // es lo que pide quien llama.
                unsafe {
                    match ancho {
                        8 => salida_puerto_8(puerto, valor as u8),
                        16 => salida_puerto_16(puerto, valor as u16),
                        _ => salida_puerto_32(puerto, valor as u32),
                    }
                }
                Ok(())
            }
            ESPACIO_MEMORIA => {
                self.comprobar_alineacion(bytes)?;
                let v = self.direccion_virtual(bytes)?;
                // SEGURIDAD: igual que en `crudo_leer`; la escritura va a un
                // registro de aparato mapeado sin caché.
                unsafe {
                    match ancho {
                        8 => write_volatile(v as *mut u8, valor as u8),
                        16 => write_volatile(v as *mut u16, valor as u16),
                        32 => write_volatile(v as *mut u32, valor as u32),
                        _ => write_volatile(v as *mut u64, valor),
                    }
                }
                Ok(())
            }
            _ => Err(Error::NoSoportado),
        }
    }

    fn puerto(&self, bytes: usize) -> Result<u16, Error> {
        if bytes > 4 {
            return Err(Error::ArgumentoInvalido);
        }
        match u16::try_from(self.direccion) {
            Ok(p) if usize::from(p) + bytes <= 0x1_0000 => Ok(p),
            _ => Err(Error::FueraDeRango),
        }
    }

    fn comprobar_alineacion(&self, bytes: usize) -> Result<(), Error> {
        if self.direccion % bytes as u64 != 0 {
            return Err(Error::ArgumentoInvalido);
        }
        Ok(())
    }

    /// Lee el valor del registro (ya sin el desplazamiento de bits y recortado
    /// a `ancho_bits`).
    pub fn leer(&self) -> Result<u64, Error> {
        let ancho = self.ancho_acceso()?;
        let crudo = self.crudo_leer(ancho)?;
        let desplazamiento = u32::from(self.desplazamiento_bits);
        if desplazamiento >= 64 {
            return Err(Error::ArgumentoInvalido);
        }
        Ok((crudo >> desplazamiento) & self.mascara_campo(ancho))
    }

    /// Escribe el valor en el registro. Si el campo no ocupa todo el acceso, se
    /// conservan los demás bits (leer-modificar-escribir).
    pub fn escribir(&self, valor: u64) -> Result<(), Error> {
        let ancho = self.ancho_acceso()?;
        let desplazamiento = u32::from(self.desplazamiento_bits);
        if desplazamiento >= 64 {
            return Err(Error::ArgumentoInvalido);
        }
        let mascara = self.mascara_campo(ancho);
        let mascara_acceso = if ancho >= 64 { u64::MAX } else { (1u64 << ancho) - 1 };
        let campo_completo = desplazamiento == 0 && mascara == mascara_acceso;
        if campo_completo {
            return self.crudo_escribir(ancho, valor);
        }
        let actual = self.crudo_leer(ancho)?;
        let nuevo = (actual & !(mascara << desplazamiento)) | ((valor & mascara) << desplazamiento);
        self.crudo_escribir(ancho, nuevo)
    }
}

// --- FADT -------------------------------------------------------------------------------

/// Contenido útil de la FADT, ya resuelto (X_ antes que las de 32 bits).
#[derive(Debug)]
pub struct Fadt {
    pub revision: u8,
    pub version_menor: u8,
    /// Línea de la interrupción del SCI, expresada como GSI.
    pub sci_int: u16,
    /// Puerto de órdenes del SMI (0 = ya está en modo ACPI / hardware reducido).
    pub smi_cmd: u32,
    pub acpi_enable: u8,
    pub acpi_disable: u8,
    pub s4bios_req: u8,
    pub pstate_cnt: u8,

    pub pm1a_evt_blk: Option<DireccionGenerica>,
    pub pm1b_evt_blk: Option<DireccionGenerica>,
    pub pm1a_cnt_blk: Option<DireccionGenerica>,
    pub pm1b_cnt_blk: Option<DireccionGenerica>,
    pub pm2_cnt_blk: Option<DireccionGenerica>,
    pub pm_tmr_blk: Option<DireccionGenerica>,
    pub gpe0_blk: Option<DireccionGenerica>,
    pub gpe1_blk: Option<DireccionGenerica>,
    /// Largos en bytes de los bloques de arriba.
    pub pm1_evt_len: u8,
    pub pm1_cnt_len: u8,
    pub pm2_cnt_len: u8,
    pub pm_tmr_len: u8,
    pub gpe0_blk_len: u8,
    pub gpe1_blk_len: u8,
    /// Primer número de evento GPE del bloque GPE1.
    pub gpe1_base: u8,

    /// Registro del CMOS con la alarma del día del mes (0 = no hay).
    pub dia_alarma: u8,
    /// Registro del CMOS con la alarma del mes (0 = no hay).
    pub mes_alarma: u8,
    /// Registro del CMOS con el siglo (0 = no hay).
    pub siglo: u8,

    /// Campo `IAPC_BOOT_ARCH` (ver las constantes `ARQ_*`).
    pub iapc_boot_arch: u16,
    /// Campo `Flags` (ver las constantes `BANDERA_*`).
    pub banderas: u32,

    /// Registro de reinicio y el valor que se le escribe.
    pub reset_reg: Option<DireccionGenerica>,
    pub reset_valor: u8,

    /// Registros de control y estado de suspensión de hardware reducido.
    pub sleep_control: Option<DireccionGenerica>,
    pub sleep_status: Option<DireccionGenerica>,

    /// Dirección física del FACS (`X_FIRMWARE_CTRL` si no es 0; si no, `FIRMWARE_CTRL`).
    pub firmware_ctrl: u64,
    /// Dirección física de la DSDT (`X_DSDT` si no es 0; si no, `DSDT`).
    pub dsdt: u64,
}

/// Convierte un bloque de la FADT: prefiere la GAS de 64 bits, si no la
/// dirección de 32 bits como puertos de E/S.
fn bloque(
    tabla: &[u8],
    desplazamiento_x: usize,
    legado: u32,
    largo: u8,
    nombre: &str,
) -> Option<DireccionGenerica> {
    let x = tabla
        .get(desplazamiento_x..desplazamiento_x + 12)
        .and_then(DireccionGenerica::desde_bytes);
    let ancho_legado = (u16::from(largo) * 8).min(255) as u8;
    match x {
        Some(mut g) => {
            if legado != 0 && u64::from(legado) != g.direccion && g.espacio == ESPACIO_PUERTOS {
                crate::aviso!(
                    "ACPI: FADT {}: la dirección X_ ({:#x}) difiere de la de 32 bits ({:#x}); se usa la X_",
                    nombre,
                    g.direccion,
                    legado
                );
            }
            if g.ancho_bits == 0 && g.acceso == 0 {
                g.ancho_bits = ancho_legado;
            }
            Some(g)
        }
        None if legado != 0 => Some(DireccionGenerica::puertos(u64::from(legado), ancho_legado)),
        None => None,
    }
}

impl Fadt {
    /// Interpreta una FADT completa (con cabecera). Devuelve `None` si es más
    /// corta que la versión 1 (116 bytes).
    pub fn desde_tabla(tabla: &[u8]) -> Option<Fadt> {
        if tabla.len() < 116 {
            return None;
        }
        let pm1_evt_len = leer_u8(tabla, 88);
        let pm1_cnt_len = leer_u8(tabla, 89);
        let pm2_cnt_len = leer_u8(tabla, 90);
        let pm_tmr_len = leer_u8(tabla, 91);
        let gpe0_blk_len = leer_u8(tabla, 92);
        let gpe1_blk_len = leer_u8(tabla, 93);

        let x_firmware = leer_u64(tabla, 132);
        let x_dsdt = leer_u64(tabla, 140);

        let mut pm_tmr_blk = bloque(tabla, 208, leer_u32(tabla, 76), pm_tmr_len, "PM_TMR_BLK");
        if let Some(g) = pm_tmr_blk.as_mut() {
            // El temporizador PM se lee siempre completo (24 o 32 bits).
            if g.ancho_bits == 0 {
                g.ancho_bits = 32;
            }
        }

        Some(Fadt {
            revision: leer_u8(tabla, 8),
            version_menor: leer_u8(tabla, 131),
            sci_int: leer_u16(tabla, 46),
            smi_cmd: leer_u32(tabla, 48),
            acpi_enable: leer_u8(tabla, 52),
            acpi_disable: leer_u8(tabla, 53),
            s4bios_req: leer_u8(tabla, 54),
            pstate_cnt: leer_u8(tabla, 55),
            pm1a_evt_blk: bloque(tabla, 148, leer_u32(tabla, 56), pm1_evt_len, "PM1a_EVT_BLK"),
            pm1b_evt_blk: bloque(tabla, 160, leer_u32(tabla, 60), pm1_evt_len, "PM1b_EVT_BLK"),
            pm1a_cnt_blk: bloque(tabla, 172, leer_u32(tabla, 64), pm1_cnt_len, "PM1a_CNT_BLK"),
            pm1b_cnt_blk: bloque(tabla, 184, leer_u32(tabla, 68), pm1_cnt_len, "PM1b_CNT_BLK"),
            pm2_cnt_blk: bloque(tabla, 196, leer_u32(tabla, 72), pm2_cnt_len, "PM2_CNT_BLK"),
            pm_tmr_blk,
            gpe0_blk: bloque(tabla, 220, leer_u32(tabla, 80), gpe0_blk_len, "GPE0_BLK"),
            gpe1_blk: bloque(tabla, 232, leer_u32(tabla, 84), gpe1_blk_len, "GPE1_BLK"),
            pm1_evt_len,
            pm1_cnt_len,
            pm2_cnt_len,
            pm_tmr_len,
            gpe0_blk_len,
            gpe1_blk_len,
            gpe1_base: leer_u8(tabla, 94),
            dia_alarma: leer_u8(tabla, 106),
            mes_alarma: leer_u8(tabla, 107),
            siglo: leer_u8(tabla, 108),
            iapc_boot_arch: leer_u16(tabla, 109),
            banderas: leer_u32(tabla, 112),
            reset_reg: tabla.get(116..128).and_then(DireccionGenerica::desde_bytes),
            reset_valor: leer_u8(tabla, 128),
            sleep_control: tabla.get(244..256).and_then(DireccionGenerica::desde_bytes),
            sleep_status: tabla.get(256..268).and_then(DireccionGenerica::desde_bytes),
            firmware_ctrl: if x_firmware != 0 { x_firmware } else { u64::from(leer_u32(tabla, 36)) },
            dsdt: if x_dsdt != 0 { x_dsdt } else { u64::from(leer_u32(tabla, 40)) },
        })
    }

    // --- Banderas -----------------------------------------------------------------
    pub fn reset_soportado(&self) -> bool {
        self.banderas & BANDERA_RESET_REG_SUP != 0
    }
    pub fn hw_reducido(&self) -> bool {
        self.banderas & BANDERA_HW_REDUCED_ACPI != 0
    }
    pub fn s4_rtc_sts_valido(&self) -> bool {
        self.banderas & BANDERA_S4_RTC_STS_VALID != 0
    }
    /// 1 si el temporizador PM cuenta con 32 bits, 0 si lo hace con 24.
    pub fn temporizador_pm_32_bits(&self) -> bool {
        self.banderas & BANDERA_TMR_VAL_EXT != 0
    }
    /// 1 si el RTC no puede despertar por el registro fijo de PM1.
    pub fn rtc_fijo_no_despierta(&self) -> bool {
        self.banderas & BANDERA_FIX_RTC != 0
    }
    pub fn bajo_consumo_s0(&self) -> bool {
        self.banderas & BANDERA_LOW_POWER_S0_IDLE != 0
    }

    // --- IAPC_BOOT_ARCH -------------------------------------------------------------
    pub fn tiene_8042(&self) -> bool {
        self.iapc_boot_arch & ARQ_8042 != 0
    }
    pub fn sin_vga(&self) -> bool {
        self.iapc_boot_arch & ARQ_SIN_VGA != 0
    }
    pub fn msi_no_soportado(&self) -> bool {
        self.iapc_boot_arch & ARQ_MSI_NO_SOPORTADO != 0
    }
    /// 1 si el firmware dice que no hay RTC CMOS.
    pub fn sin_cmos_rtc(&self) -> bool {
        self.iapc_boot_arch & ARQ_SIN_CMOS_RTC != 0
    }
}

static FADT: Una<Fadt> = Una::new();

/// Guarda la FADT interpretada (la llama `tablas::iniciar`).
pub(crate) fn registrar(fadt: Fadt) {
    let _ = FADT.iniciar(fadt);
}

/// La FADT, si el firmware la entregó y es válida.
pub fn fadt() -> Option<&'static Fadt> {
    FADT.intentar_obtener()
}
