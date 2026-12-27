//! La imagen del firmware (cabecera de 4 KiB, versión de 4 KiB y código) y la
//! página de parámetros con que arranca. Formato de la interfaz de arranque de
//! Intel, versión 3.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::Fallo;
use controlador::pci::dma::Tramos;

use crate::equipo::Gen;
use crate::memoria::{PAGINA, Rangos};

/// El código empieza después de la cabecera y del texto de versión.
const IMAGEN: usize = 8192;
/// Parámetros y versión ocupan una página cada uno al principio de la región.
pub const PARAMETROS: u64 = 4096;
const MAXIMO_SHAVE: u32 = 2 << 20;
const MARCA: u32 = 0x10000;
/// Versiones mínimas de las interfaces de arranque y de mensajes.
const ARRANQUE_MINIMO: (u32, u32) = (3, 17);
const MENSAJES_MINIMO: (u32, u32) = (3, 24);

/// Qué archivos sirven a cada generación, el preferido primero.
pub fn nombres(generacion: Gen) -> [&'static str; 2] {
    match generacion {
        Gen::V37 => ["intel/vpu/vpu_37xx_v1.bin", "intel/vpu/vpu_37xx_v0.0.bin"],
        Gen::V40 => ["intel/vpu/vpu_40xx_v1.bin", "intel/vpu/vpu_40xx_v0.0.bin"],
        Gen::V50 => ["intel/vpu/vpu_50xx_v1.bin", "intel/vpu/vpu_50xx_v0.0.bin"],
    }
}

pub struct Imagen {
    archivo: Vec<u8>,
    pub version: String,
    /// Dónde va la página de parámetros y la de versión (direcciones NPU).
    pub parametros: u64,
    pub texto_version: u64,
    /// La región donde corre.
    pub region: u64,
    pub region_bytes: u64,
    pub codigo_bytes: usize,
    pub entrada: u64,
    pub shave_bytes: u64,
    /// Sección que el firmware no debe poder escribir: (dirección, bytes).
    pub solo_lectura: Option<(u64, u64)>,
    /// Búferes para interrumpir un trabajo a medias: (primario, secundario).
    pub desalojo: (u64, u64),
}

fn u32_en(d: &[u8], en: usize) -> u32 {
    d.get(en..en + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn u64_en(d: &[u8], en: usize) -> u64 {
    u64::from(u32_en(d, en)) | u64::from(u32_en(d, en + 4)) << 32
}

impl Imagen {
    pub fn leer(archivo: Vec<u8>, rangos: &Rangos) -> Result<Imagen, Fallo> {
        let mal = |t: String| Err(Fallo::protocolo(t));
        if archivo.len() <= IMAGEN {
            return mal(format!("el firmware mide {} bytes: no llega a su cabecera", archivo.len()));
        }
        let d = &archivo[..];
        if u32_en(d, 0) != 1 {
            return mal(format!("versión de cabecera {} y se entiende la 1", u32_en(d, 0)));
        }
        let parametros = u64_en(d, 76);
        let texto_version = u64_en(d, 64);
        if !rangos.firmware.contiene(parametros, PARAMETROS) || !rangos.firmware.contiene(texto_version, PARAMETROS) {
            return mal(format!("parámetros en {:#x} o versión en {:#x}, fuera de la región del firmware", parametros, texto_version));
        }
        if u64::from(u32_en(d, 72)).div_ceil(PAGINA) != 1 {
            return mal(format!("el texto de versión mide {} bytes", u32_en(d, 72)));
        }
        let region = u64_en(d, 8);
        let codigo = u64::from(u32_en(d, 16));
        let region_bytes = u64::from(u32_en(d, 148)).saturating_sub(2 * PARAMETROS);
        if region % PAGINA != 0 || region_bytes % PAGINA != 0 || !rangos.firmware.contiene(region, region_bytes) {
            return mal(format!("región de ejecución {:#x} de {:#x} bytes, mal puesta", region, region_bytes));
        }
        if codigo == 0 || codigo > region_bytes || (archivo.len() - IMAGEN) < codigo as usize {
            return mal(format!("el código mide {} bytes, más que el archivo o la región", codigo));
        }
        let entrada = u64_en(d, 20);
        if entrada < region || entrada.saturating_add(PAGINA) > region.saturating_add(codigo.next_multiple_of(PAGINA)) {
            return mal(format!("la entrada {:#x} cae fuera del código", entrada));
        }
        let shave = u32_en(d, 152);
        if shave > MAXIMO_SHAVE {
            return mal(format!("el firmware SHAVE mide {} bytes", shave));
        }
        for (que, indice, minimo) in [("de arranque", 0, ARRANQUE_MINIMO), ("de mensajes", 4, MENSAJES_MINIMO)] {
            let v = u32_en(d, 84 + 4 * indice);
            let tiene = (v >> 16, v & 0xffff);
            if tiene < minimo {
                return mal(format!(
                    "la interfaz {} del firmware es la {}.{} y hace falta la {}.{} o posterior: hay que actualizarlo",
                    que, tiene.0, tiene.1, minimo.0, minimo.1
                ));
            }
        }
        let (ro, ro_bytes) = (u64_en(d, 188), u64::from(u32_en(d, 196)));
        let solo_lectura = if ro == 0 {
            None
        } else if ro < region || ro.saturating_add(ro_bytes) > region.saturating_add(codigo.next_multiple_of(PAGINA)) {
            return mal(format!("la sección de solo lectura {:#x}+{:#x} cae fuera del código", ro, ro_bytes));
        } else {
            Some((ro, ro_bytes))
        };
        // Se usan los tamaños máximos si vienen; fuera de 4 KiB..32 MiB, ninguno.
        let (mut a, mut b) = (u64::from(u32_en(d, 164)), u64::from(u32_en(d, 168)));
        if a == 0 {
            (a, b) = (u64::from(u32_en(d, 156)), u64::from(u32_en(d, 160)));
        }
        let cabe = |n: u64| (PAGINA..=32 << 20).contains(&n);
        let desalojo = if cabe(a) && cabe(b) { (a.next_multiple_of(PAGINA), b.next_multiple_of(PAGINA)) } else { (0, 0) };
        let texto = &d[4096..4096 + 256];
        let fin = texto.iter().position(|&c| c == 0).unwrap_or(texto.len());
        let version = String::from_utf8_lossy(&texto[..fin]).into_owned();
        Ok(Imagen {
            version,
            parametros,
            texto_version,
            region,
            region_bytes,
            codigo_bytes: codigo as usize,
            entrada,
            shave_bytes: u64::from(shave).next_multiple_of(PAGINA),
            solo_lectura,
            desalojo,
            archivo,
        })
    }

    /// Copia el código al principio de `region` (arranque en frío). El resto
    /// queda en cero: lo que el firmware dejó antes no sirve de nada.
    pub fn cargar(&self, region: &Tramos) {
        region.poner_cero(0, region.largo());
        region.copiar_a(0, &self.archivo[IMAGEN..IMAGEN + self.codigo_bytes]);
        region.vaciar_cache(0, region.largo());
    }
}

fn poner32(p: &Tramos, en: usize, v: u32) {
    p.escribir(en, v);
}

/// Las posiciones de 64 bits no siempre están alineadas a 8.
fn poner64(p: &Tramos, en: usize, v: u64) {
    p.escribir(en, v as u32);
    p.escribir(en + 4, (v >> 32) as u32);
}

/// Lo que el host le cuenta al firmware en un arranque en frío.
pub struct Parametros {
    pub bus: u32,
    pub reloj_de_medida: u32,
    pub rangos: Rangos,
    pub generacion: Gen,
    /// El área de IPC de entrada (dirección NPU y bytes): cabeceras y mensajes.
    pub ipc: (u64, u64),
    pub shave: u64,
    pub revision: u32,
    pub dispositivo: u32,
    pub tejas: u32,
    pub sku: u64,
    pub relaciones: (u32, u32, u32),
    /// (dirección, bytes) del registro de fallos y del detallado.
    pub registro_critico: (u64, u64),
    pub registro_detallado: (u64, u64),
    pub telemetria: (u32, u32, u32),
    /// Microsegundos desde 1970.
    pub ahora_us: u64,
}

pub fn parametros_en_frio(p: &Tramos, x: &Parametros) {
    p.poner_cero(0, PARAMETROS as usize);
    poner32(p, 0x000, MARCA);
    poner32(p, 0x004, x.bus);
    poner32(p, 0x054, x.reloj_de_medida);
    let (ipc, ipc_bytes) = x.ipc;
    let mitad = ipc_bytes / 2;
    poner64(p, 0x100, ipc);
    poner32(p, 0x108, mitad as u32);
    poner64(p, 0x10c, x.rangos.global.desde);
    poner32(p, 0x114, x.rangos.global.bytes as u32);
    poner64(p, 0x118, ipc + mitad);
    poner32(p, 0x120, mitad as u32);
    if x.generacion == Gen::V37 {
        poner64(p, 0x124, x.rangos.general.desde);
        poner32(p, 0x12c, x.rangos.general.bytes as u32);
    }
    poner32(p, 0x130, 1);
    // Caché L2 para los primeros 2 GiB de la memoria alta (entrada de los NN).
    p.escribir(0x136usize, 1u8);
    p.escribir(0x137usize, (x.rangos.baja.desde >> 31) as u8);
    poner64(p, 0x144, x.shave);
    poner32(p, 0x200, 32);
    poner32(p, 0x204, 33);
    poner32(p, 0x304, x.revision);
    poner64(p, 0x308, u64::from(x.dispositivo));
    poner64(p, 0x310, u64::from(x.tejas));
    poner64(p, 0x318, x.sku);
    poner32(p, 0x320, x.relaciones.0);
    poner32(p, 0x324, x.relaciones.2);
    // Nivel de registro: errores; arranque en frío.
    poner32(p, 0x328, 4);
    poner32(p, 0x32c, 0);
    poner64(p, 0x330, u64::from(x.telemetria.0));
    poner64(p, 0x338, u64::from(x.telemetria.1));
    poner32(p, 0x340, x.telemetria.2);
    poner64(p, 0x344, x.registro_critico.0);
    poner32(p, 0x34c, x.registro_critico.1 as u32);
    poner64(p, 0x350, x.registro_detallado.0);
    poner32(p, 0x358, x.registro_detallado.1 as u32);
    // Destino del detallado, componentes y formato de texto.
    poner32(p, 0x364, 0x2);
    poner64(p, 0x368, u64::MAX);
    poner64(p, 0x370, 1);
    poner32(p, 0x38c, x.relaciones.1);
    poner32(p, 0x39c, 1);
    poner64(p, 0x3b0, x.ahora_us);
    // Planifica el hardware; con su temporizador de foco.
    poner32(p, 0x470, 1);
    poner32(p, 0x474, 1000);
    p.vaciar_cache(0, PARAMETROS as usize);
}

/// Adónde volver tras D0i3: lo deja el firmware al entrar (0 = no puede).
pub fn entrada_en_tibio(p: &Tramos) -> u64 {
    p.vaciar_cache(0, PARAMETROS as usize);
    u64::from(p.leer32(0x14c)) | u64::from(p.leer32(0x150)) << 32
}

/// En un arranque tibio solo cambian los tiempos.
pub fn parametros_en_tibio(p: &Tramos, dormido_us: u64, contador: u64, ahora_us: u64) {
    poner64(p, 0x3a0, dormido_us);
    poner64(p, 0x3a8, contador);
    poner64(p, 0x3b0, ahora_us);
    poner64(p, 0x14c, 0);
    poner32(p, 0x32c, 1);
    p.vaciar_cache(0, PARAMETROS as usize);
}

/// El tamaño que el firmware pide para desalojar, si lo dice al arrancar.
pub fn desalojo_al_arrancar(p: &Tramos) -> u32 {
    p.vaciar_cache(0, PARAMETROS as usize);
    p.leer32(0x154)
}

/// Lo último que el firmware apuntó en su registro de fallos.
pub fn registro(p: &Tramos) -> Vec<String> {
    p.vaciar_cache(0, p.largo());
    // Cabecera: escritura del firmware en 68, tamaño en 80 y largo en 86.
    let total = p.largo() as u32;
    let tamano = p.leer32(80).min(total);
    let cabecera = (p.leer32(84) >> 16).max(128);
    if tamano <= cabecera || cabecera >= total {
        return Vec::new();
    }
    let cuerpo = (tamano - cabecera) as usize;
    let fin = (p.leer32(68) as usize).min(cuerpo);
    let desde = fin.saturating_sub(2048);
    let mut texto = alloc::vec![0u8; fin - desde];
    p.copiar_de(cabecera as usize + desde, &mut texto);
    String::from_utf8_lossy(&texto)
        .split(['\n', '\0'])
        .map(|l| l.chars().filter(|c| !c.is_control()).collect::<String>())
        .filter(|l| l.len() > 3)
        .collect()
}
