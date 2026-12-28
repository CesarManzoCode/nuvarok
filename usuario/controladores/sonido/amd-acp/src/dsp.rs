//! El DSP del ACP 7.B y 7.F (firmware SOF con IPC 3): encender el bloque,
//! cargar el firmware y hablarle por los registros de trabajo.
//!
//! El código lo lleva a la memoria de instrucciones el DMA del SHA, que solo
//! deja arrancar el DSP si el PSP valida lo cargado; los datos van por el DMA
//! del ACP. Todo se mira por tiempo, sin interrupciones.

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::Aparato;
use biblioteca::tiempo::{Duracion, Instante};
use controlador::pci::{Capacidades, Coherente, Dma, Registros};
use controlador::{Causa, Con, Fallo, espera};
use sof::buzon::{Buzon, Respuesta4};
use sof::firmware::{BLOQUE_DRAM, BLOQUE_IRAM, BLOQUE_SRAM, Imagen3, Ventana};
use sof::ipc3;

use crate::registros::{ATU_CTRL, ATU_PAGINAS_4K, ATU_VALIDA, CONTROL, SCRATCH_0, SOFT_RESET, SOFT_RESET_HECHO, VENTANA_DMA, ZSC_DSP_CTRL};

// --- Encendido -------------------------------------------------------------------------------
const PGFSM_CONTROL: usize = 0x1024;
const PGFSM_ESTADO: usize = 0x1028;
const PGFSM_ENCENDER: u32 = 0x7f;
const PGFSM_MASCARA: u32 = 0xfff;
const INTR_EXTERNA_HABILITAR: usize = 0x1a00;
/// Interrupciones entre el anfitrión y el DSP: control, estado y disparo.
const INTR_DSP_CONTROL: usize = 0x1860;
const INTR_DSP_ESTADO: usize = 0x1864;
const INTR_DSP_DISPARO: usize = 0x1890;
const INTR_DSP_HACIA_ANFITRION: u32 = 0x04;
/// El semáforo por hardware de los buzones: leer 0 lo toma.
const SEMAFORO: usize = 0x18f4;
const SEMAFORO_INTENTOS: u32 = 10_000;

// --- Memoria del DSP -------------------------------------------------------------------------
const PARADA_DSP: usize = 0x0414;
const CACHE_DESDE: usize = 0x0420;
const CACHE_LARGO: usize = 0x0424;
const CACHE_TAMANO: u32 = 0x28_0000;
const IRAM: u32 = 0;
const DRAM: u32 = 0x0100_0000;
const SRAM: u32 = 0x0380_c000;
/// Donde ve el ACP sus registros de trabajo.
pub const SRAM_REGISTROS: u32 = 0x0380_0000;
/// Lo que cabe en cada memoria de datos.
const DATOS_MAXIMO: usize = 0x8_0000;
/// Las páginas de la tabla de carga que se reservan para los datos.
const DATOS_PAGINAS: usize = 128;
/// El código y sus tablas tienen que caber antes de los descriptores de DMA.
const CODIGO_MAXIMO: usize = 0x18_0000;
const PAGINA: usize = 4096;

// --- DMA del ACP (canal 0) -------------------------------------------------------------------
const DMA_CONTROL: usize = 0x000;
const DMA_PRIMERO: usize = 0x028;
const DMA_CUANTOS: usize = 0x050;
const DMA_PRIORIDAD: usize = 0x078;
const DMA_ERROR: usize = 0x0f0;
const DMA_DESCRIPTORES: usize = 0x118;
const DMA_MAXIMO: usize = 0x11c;
const DMA_ESTADO: usize = 0x120;
const DMA_REINICIADO: usize = 0x128;
const DMA_REINICIAR: u32 = 0x1 | 0x10;
const DMA_ANDAR: u32 = 0x2;
/// Lo que se escribe en `DMA_MAXIMO`.
const DMA_MAXIMO_DESCRIPTORES: u32 = 2;
/// Descriptores que caben en su zona de los registros de trabajo.
const DESCRIPTORES: usize = 64;

// --- DMA del SHA -----------------------------------------------------------------------------
const SHA_PERMISO: usize = 0x1c70;
const SHA_PERMISO_PSP: usize = 0x1c74;
const SHA_ORDEN: usize = 0x1cb0;
const SHA_LARGO: usize = 0x1cb4;
const SHA_ORIGEN: usize = 0x1cb8;
const SHA_DESTINO: usize = 0x1cbc;
const SHA_ORDEN_ESTADO: usize = 0x1cc0;
const SHA_ERROR: usize = 0x1cc4;
const SHA_COPIADOS: usize = 0x1cc8;
const SHA_ANDAR: u32 = 0x1;
const SHA_REINICIAR: u32 = 0x2;
/// El PSP permite ejecutar lo cargado.
const SHA_EJECUTABLE: u32 = 0x1;

// --- Buzones, en los registros de trabajo ----------------------------------------------------
/// Donde quedan antes de que el firmware diga otra cosa.
const SUBIDA_INICIAL: usize = 0;
const BAJADA_INICIAL: usize = 0x200;
const DEPURACION_INICIAL: usize = 0x400;
/// Banderas de mensaje y respuesta, desde la zona de depuración.
const BANDERA_ANFITRION: usize = 0x1000;
const BANDERA_ANFITRION_HECHO: usize = 0x1004;
const BANDERA_DSP: usize = 0x1008;
const BANDERA_DSP_HECHO: usize = 0x100c;
/// Las ocho tablas de páginas de los flujos, desde la zona de depuración.
const TABLAS_FLUJOS: usize = 0x1010;
const TABLA_FLUJO: usize = 0x80;
/// Los descriptores de DMA, y por flujo dónde empieza y cuánto mide su búfer.
const ZONA_DESCRIPTORES: usize = 0x1410;
const FLUJO_DESDE: usize = 0x1810;
const FLUJO_LARGO: usize = 0x1830;
/// Cuántos flujos de anfitrión hay.
pub const FLUJOS: usize = 8;
/// Páginas que admite la tabla de cada flujo.
pub const PAGINAS_FLUJO: usize = 16;
/// Cada flujo ve su búfer en su propia ventana.
const VENTANA_FLUJO: u32 = 0x0080_0000;

const FIRMA_PANICO: u32 = 0x0dea_d000;
const MASCARA_PANICO: u32 = 0x0fff_f000;
const PM_GUARDAR: u32 = 0x4000_0000 | 0x0001_0000;
const PM_PUERTA: u32 = 0x4000_0000 | 0x0008_0000;

const BAR_MINIMO: usize = 0x1_2000;
const PLAZO_US: u64 = 20_000;
const PLAZO_CARGA_US: u64 = 200_000;
const PLAZO_ARRANQUE_MS: u64 = 3000;
const PLAZO_MENSAJE_MS: u64 = 500;
const LARGO_MENSAJE: usize = 0x1000;

/// Lo que el DSP cuenta sin que se le pregunte.
pub enum Novedad {
    Xrun(u32),
    Caido(String),
}

pub struct Dsp {
    regs: Arc<Registros>,
    aparato: Aparato,
    pub dma: Dma,
    /// Los buzones, desplazamientos dentro de los registros de trabajo.
    bajada: usize,
    subida: usize,
    depuracion: usize,
    /// Donde escribe la posición de cada flujo, si el firmware lo dijo.
    pub zona_flujos: Option<usize>,
    pub novedades: Vec<Novedad>,
    pub caido: bool,
    pub encendido: bool,
    pub version: String,
}

fn u32_en(b: &[u8], en: usize) -> u32 {
    b.get(en..en + 4).map_or(0, |t| u32::from_le_bytes([t[0], t[1], t[2], t[3]]))
}

/// Junta los bloques de una memoria en la imagen que se copia entera.
fn imagen(bloques: &[sof::firmware::Bloque<'_>], tipo: u32, maximo: usize) -> Result<Vec<u8>, Fallo> {
    let mut v = Vec::new();
    for b in bloques.iter().filter(|b| b.tipo == tipo) {
        let desde = b.desplazamiento as usize;
        let hasta = desde
            .checked_add(b.datos.len())
            .filter(|h| *h <= maximo)
            .ok_or_else(|| Fallo::protocolo(format!("un bloque de firmware no cabe en la memoria del DSP ({desde:#x})")))?;
        if v.len() < hasta {
            v.resize(hasta, 0);
        }
        v[desde..hasta].copy_from_slice(b.datos);
    }
    Ok(v)
}

impl Dsp {
    pub fn abrir(aparato: Aparato) -> Result<Dsp, Fallo> {
        Capacidades::de(&aparato).despertar().con("poner el ACP en D0")?;
        let regs = Arc::new(Registros::bar(&aparato, 0, BAR_MINIMO)?);
        let dma = Dma::nuevo(&aparato, 63)?;
        Ok(Dsp {
            regs,
            aparato,
            dma,
            bajada: BAJADA_INICIAL,
            subida: SUBIDA_INICIAL,
            depuracion: DEPURACION_INICIAL,
            zona_flujos: None,
            novedades: Vec::new(),
            caido: false,
            encendido: false,
            version: String::new(),
        })
    }

    fn leer_trabajo(&self, d: usize) -> u32 {
        self.regs.leer32(SCRATCH_0 + d)
    }

    fn escribir_trabajo(&self, d: usize, v: u32) {
        self.regs.escribir32(SCRATCH_0 + d, v);
    }

    fn leer_bytes(&self, d: usize, largo: usize) -> Vec<u8> {
        let mut v = Vec::with_capacity(largo + 3);
        for k in (0..largo).step_by(4) {
            v.extend_from_slice(&self.leer_trabajo(d + k).to_le_bytes());
        }
        v.truncate(largo);
        v
    }

    fn escribir_bytes(&self, d: usize, datos: &[u8]) {
        for (k, trozo) in datos.chunks(4).enumerate() {
            let mut p = [0u8; 4];
            p[..trozo.len()].copy_from_slice(trozo);
            self.escribir_trabajo(d + k * 4, u32::from_le_bytes(p));
        }
    }

    fn reiniciar_bloque(&self) -> Result<(), Fallo> {
        let r = &self.regs;
        r.escribir32(SOFT_RESET, 1);
        espera::exigir("reinicio del ACP (ACP_SOFT_RESET no marca hecho)", PLAZO_US, || {
            r.leer32(SOFT_RESET) & SOFT_RESET_HECHO != 0
        })?;
        r.escribir32(SOFT_RESET, 0);
        espera::bits("salir del reinicio del ACP", PLAZO_US, u32::MAX, 0, || r.leer32(SOFT_RESET))?;
        Ok(())
    }

    /// `true` cuando el bloque dejó de responder.
    pub fn ausente(&self) -> bool {
        self.regs.ausente(PGFSM_ESTADO)
    }

    fn encender(&mut self) -> Result<(), Fallo> {
        let r = &self.regs;
        if r.ausente(PGFSM_ESTADO) {
            return Err(Fallo::ausente("ACP_PGFSM_STATUS = 0xffffffff"));
        }
        if r.leer32(PGFSM_ESTADO) & PGFSM_MASCARA != 0 {
            r.escribir32(PGFSM_CONTROL, PGFSM_ENCENDER);
            espera::bits("encender el ACP (ACP_PGFSM_STATUS)", PLAZO_US, PGFSM_MASCARA, 0, || r.leer32(PGFSM_ESTADO))?;
        }
        r.escribir32(CONTROL, 1);
        self.reiniciar_bloque()?;
        self.regs.escribir32(INTR_EXTERNA_HABILITAR, 0);
        self.aparato.bus_maestro(true).con("encender el bus maestro del ACP")?;
        self.encendido = true;
        self.bajada = BAJADA_INICIAL;
        self.subida = SUBIDA_INICIAL;
        self.depuracion = DEPURACION_INICIAL;
        self.zona_flujos = None;
        for b in [BANDERA_ANFITRION, BANDERA_ANFITRION_HECHO, BANDERA_DSP, BANDERA_DSP_HECHO] {
            self.escribir_trabajo(self.depuracion + b, 0);
        }
        self.regs.cambiar32(INTR_DSP_CONTROL, 0, 1);
        self.regs.escribir32(DMA_DESCRIPTORES, SRAM_REGISTROS + (self.depuracion + ZONA_DESCRIPTORES) as u32);
        self.regs.escribir32(DMA_MAXIMO, DMA_MAXIMO_DESCRIPTORES);
        Ok(())
    }

    /// Deja el bloque en reinicio y sin DMA.
    pub fn apagar(&mut self) -> Result<(), Fallo> {
        if !self.encendido || self.regs.ausente(PGFSM_ESTADO) {
            self.encendido = false;
            return Ok(());
        }
        self.encendido = false;
        self.regs.escribir32(PARADA_DSP, 1);
        let reinicio = self.reiniciar_bloque();
        self.regs.escribir32(CONTROL, 1);
        self.regs.escribir32(ZSC_DSP_CTRL, 1);
        let bus = self.aparato.bus_maestro(false).con("apagar el bus maestro del ACP");
        reinicio.and(bus)
    }

    /// La tabla con que el ACP alcanza el búfer de carga, desde la página
    /// `desde` de la tabla.
    fn tabla_de_carga(&self, memoria: &Coherente, desde: usize) {
        self.regs.escribir32(crate::registros::ATU_BASE_GRUPO_1, SRAM_REGISTROS | ATU_VALIDA);
        self.regs.escribir32(crate::registros::ATU_PAGINA_GRUPO_1, ATU_PAGINAS_4K);
        for n in 0..memoria.largo() / PAGINA {
            let bus = memoria.bus_en(n * PAGINA);
            self.escribir_trabajo((desde + n) * 8, bus as u32);
            self.escribir_trabajo((desde + n) * 8 + 4, (bus >> 32) as u32 | ATU_VALIDA);
        }
        self.regs.escribir32(ATU_CTRL, 1);
    }

    /// El código: el DMA del SHA lo copia y el PSP lo valida.
    fn copiar_codigo(&self, largo: usize) -> Result<(), Fallo> {
        let r = &self.regs;
        r.escribir32(ATU_CTRL, 1);
        if r.leer32(SHA_ORDEN) & SHA_ANDAR != 0 {
            r.escribir32(SHA_ORDEN, SHA_REINICIAR);
            espera::exigir("reiniciar el DMA del SHA", PLAZO_US, || r.leer32(SHA_ORDEN_ESTADO) & SHA_REINICIAR != 0)?;
        }
        r.escribir32(SHA_ORIGEN, VENTANA_DMA);
        r.escribir32(SHA_DESTINO, IRAM);
        r.escribir32(SHA_LARGO, largo as u32);
        r.escribir32(SHA_ORDEN, SHA_ANDAR);
        if !espera::hasta(PLAZO_CARGA_US, || r.leer32(SHA_COPIADOS) as usize == largo) {
            return Err(Fallo::plazo(&format!(
                "el DMA del SHA copiara el firmware: {} de {} bytes, error {:#x}",
                r.leer32(SHA_COPIADOS),
                largo,
                r.leer32(SHA_ERROR)
            )));
        }
        if !espera::hasta(PLAZO_CARGA_US, || r.leer32(SHA_PERMISO) & SHA_EJECUTABLE != 0) {
            return Err(Fallo::nuevo(
                Causa::Rechazado,
                format!(
                    "el PSP no validó el firmware del DSP (ACP_SHA_DSP_FW_QUALIFIER {:#x}, ACP_SHA_PSP_ACK {:#x}); \
                     los equipos que exigen firmware firmado no están contemplados",
                    r.leer32(SHA_PERMISO),
                    r.leer32(SHA_PERMISO_PSP)
                ),
            ));
        }
        Ok(())
    }

    /// Una copia del DMA del ACP, en tandas que caben en sus descriptores.
    fn copiar_datos(&self, origen: u32, destino: u32, largo: usize) -> Result<(), Fallo> {
        let r = &self.regs;
        let zona = self.depuracion + ZONA_DESCRIPTORES;
        let mut hechos = 0;
        while hechos < largo {
            let mut n = 0;
            while n < DESCRIPTORES && hechos < largo {
                let bytes = (largo - hechos).min(PAGINA);
                self.escribir_trabajo(zona + n * 16, origen + hechos as u32);
                self.escribir_trabajo(zona + n * 16 + 4, destino + hechos as u32);
                self.escribir_trabajo(zona + n * 16 + 8, bytes as u32);
                hechos += bytes;
                n += 1;
            }
            r.escribir32(DMA_CONTROL, DMA_REINICIAR);
            espera::exigir("reiniciar el canal de DMA del ACP", PLAZO_US, || r.leer32(DMA_REINICIADO) & 1 != 0)?;
            r.escribir32(DMA_CONTROL, 0);
            r.escribir32(DMA_CUANTOS, n as u32);
            r.escribir32(DMA_PRIMERO, 0);
            r.escribir32(DMA_PRIORIDAD, 0);
            r.escribir32(DMA_CONTROL, DMA_ANDAR);
            if !espera::hasta(PLAZO_CARGA_US, || r.leer32(DMA_ESTADO) & 1 == 0) {
                return Err(Fallo::plazo(&format!("el DMA del ACP hacia {destino:#x}: error {:#x}", r.leer32(DMA_ERROR))));
            }
        }
        Ok(())
    }

    fn cargar(&mut self, codigo: &[u8], datos: &[u8], sram: &[u8]) -> Result<(), Fallo> {
        let paginas = codigo.len().div_ceil(PAGINA);
        let bufer = |v: &[u8], largo: usize| -> Result<Coherente, Fallo> {
            let m = self.dma.coherente(largo)?;
            m.poner_cero(0, largo);
            m.copiar_a(0, v);
            m.vaciar_cache(0, largo);
            Ok(m)
        };
        // Los tres quedan vivos hasta que todas las copias terminan.
        let en_codigo = bufer(codigo, paginas * PAGINA)?;
        self.tabla_de_carga(&en_codigo, 0);
        self.copiar_codigo(codigo.len())?;
        if !datos.is_empty() {
            let m = bufer(datos, DATOS_MAXIMO)?;
            self.tabla_de_carga(&m, paginas);
            self.copiar_datos(VENTANA_DMA + (paginas * PAGINA) as u32, DRAM, datos.len())?;
        }
        if !sram.is_empty() {
            let m = bufer(sram, DATOS_MAXIMO)?;
            self.tabla_de_carga(&m, paginas + DATOS_PAGINAS);
            self.copiar_datos(VENTANA_DMA + ((paginas + DATOS_PAGINAS) * PAGINA) as u32, SRAM, sram.len())?;
        }
        self.regs.escribir32(CACHE_DESDE, SRAM_REGISTROS);
        self.regs.escribir32(CACHE_LARGO, CACHE_TAMANO | ATU_VALIDA);
        Ok(())
    }

    /// Enciende, carga el `.ri` y espera el `FW_READY`.
    pub fn arrancar(&mut self, firmware: &[u8]) -> Result<(), Fallo> {
        let bloques = Imagen3::leer(firmware)?.bloques()?;
        let codigo = imagen(&bloques, BLOQUE_IRAM, CODIGO_MAXIMO)?;
        let datos = imagen(&bloques, BLOQUE_DRAM, DATOS_MAXIMO)?;
        let sram = imagen(&bloques, BLOQUE_SRAM, DATOS_MAXIMO)?;
        if codigo.is_empty() {
            return Err(Fallo::protocolo("el firmware no trae código para el DSP"));
        }
        self.novedades.clear();
        self.caido = false;
        self.encender()?;
        self.cargar(&codigo, &datos, &sram)?;
        // El buzón de subida estaba ocupado por la tabla de carga.
        for k in (0..0x200).step_by(4) {
            self.escribir_trabajo(SUBIDA_INICIAL + k, 0);
        }
        // Las ventanas que declara el manifiesto; el FW_READY las confirma.
        self.aplicar_ventanas(&sof::firmware::ventanas_manifiesto(firmware));
        self.regs.escribir32(PARADA_DSP, 0);
        let fin = Instante::ahora().mas(Duracion::desde_ms(PLAZO_ARRANQUE_MS));
        loop {
            let primera = self.leer_trabajo(self.subida);
            if primera & MASCARA_PANICO == FIRMA_PANICO {
                return Err(Fallo::protocolo(format!("el firmware del DSP se cayó al arrancar: {primera:#010x}")));
            }
            if self.leer_trabajo(self.subida + 4) == ipc3::GLB_FW_LISTO {
                break;
            }
            if fin.vencido() {
                return Err(Fallo::plazo(&format!(
                    "FW_READY del DSP (buzón {primera:#010x}, ACP_DSP_SW_INTR_STAT {:#x})",
                    self.regs.leer32(INTR_DSP_ESTADO)
                )));
            }
            biblioteca::hilo::dormir(Duracion::desde_ms(1));
        }
        let m = self.leer_bytes(self.subida, LARGO_MENSAJE);
        let listo = ipc3::leer_fw_listo(&m)?;
        let (a, b, c, d) = listo.version;
        self.version = format!("{} {a}.{b}.{c}.{d}, ABI {:#010x}", listo.etiqueta, listo.abi);
        self.aplicar_ventanas(&sof::firmware::ventanas_fw_listo(&m));
        self.escribir_trabajo(self.depuracion + BANDERA_DSP, 0);
        self.regs.escribir32(INTR_DSP_ESTADO, INTR_DSP_HACIA_ANFITRION);
        Ok(())
    }

    fn aplicar_ventanas(&mut self, ventanas: &[Ventana]) {
        for v in ventanas {
            let donde = v.desde as usize;
            // Dentro de los registros de trabajo que se mapearon.
            if donde >= BAR_MINIMO - SCRATCH_0 - LARGO_MENSAJE {
                continue;
            }
            match v.region {
                0 => self.bajada = donde,
                1 => self.subida = donde,
                3 => self.depuracion = donde.min(BAR_MINIMO - SCRATCH_0 - FLUJO_LARGO - FLUJOS * 4),
                4 => self.zona_flujos = Some(donde),
                _ => {}
            }
        }
    }

    /// La tabla de páginas del búfer de un flujo (`flujo` cuenta de 0).
    /// Devuelve la dirección con que se la nombra al DSP.
    pub fn tabla_de_flujo(&self, flujo: usize, memoria: &Coherente, largo: usize) -> u32 {
        let flujo = flujo % FLUJOS;
        let tabla = self.depuracion + TABLAS_FLUJOS + flujo * TABLA_FLUJO;
        let desde = flujo as u32 * VENTANA_FLUJO;
        self.escribir_trabajo(self.depuracion + FLUJO_DESDE + flujo * 4, desde);
        self.escribir_trabajo(self.depuracion + FLUJO_LARGO + flujo * 4, largo as u32);
        // Los grupos van de dos en dos registros: tamaño de página y base.
        let grupo = crate::registros::ATU_PAGINA_GRUPO_1 + flujo * 8;
        self.regs.escribir32(grupo + 4, (SRAM_REGISTROS + tabla as u32) | ATU_VALIDA);
        self.regs.escribir32(grupo, ATU_PAGINAS_4K);
        for n in 0..(largo.div_ceil(PAGINA)).min(PAGINAS_FLUJO) {
            let bus = memoria.bus_en(n * PAGINA);
            self.escribir_trabajo(tabla + n * 8, bus as u32);
            self.escribir_trabajo(tabla + n * 8 + 4, (bus >> 32) as u32 | ATU_VALIDA);
        }
        self.regs.escribir32(ATU_CTRL, 1);
        desde
    }

    fn caer(&mut self, por: String) {
        if !self.caido {
            self.caido = true;
            self.novedades.push(Novedad::Caido(por));
        }
    }

    /// Atiende lo que el DSP haya puesto en su buzón.
    pub fn atender(&mut self) {
        if !self.encendido || self.caido {
            return;
        }
        let panico = self.leer_trabajo(self.depuracion);
        if panico & MASCARA_PANICO == FIRMA_PANICO {
            self.escribir_trabajo(self.depuracion, 0);
            self.caer(format!("pánico del firmware del DSP: {panico:#010x}"));
            return;
        }
        if self.leer_trabajo(self.depuracion + BANDERA_DSP) != 1 {
            return;
        }
        let m = self.leer_bytes(self.subida, 64);
        if let ipc3::Aviso::Xrun { comp_id } = ipc3::leer_aviso(&m) {
            self.novedades.push(Novedad::Xrun(comp_id));
        }
        self.escribir_trabajo(self.depuracion + BANDERA_DSP, 0);
        self.regs.escribir32(INTR_DSP_ESTADO, INTR_DSP_HACIA_ANFITRION);
    }

    /// Borra lo que quedara en la posición de un flujo anterior.
    pub fn borrar_posicion(&self, desplazamiento: u32) {
        let Some(base) = self.zona_flujos.and_then(|z| z.checked_add(desplazamiento as usize)) else { return };
        if base + 36 <= BAR_MINIMO - SCRATCH_0 {
            self.escribir_trabajo(base + 28, 0);
            self.escribir_trabajo(base + 32, 0);
        }
    }

    /// La posición de anfitrión de `struct sof_ipc_stream_posn`.
    pub fn posicion(&self, desplazamiento: u32) -> Option<u64> {
        let base = self.zona_flujos?.checked_add(desplazamiento as usize)?;
        if base + 36 > BAR_MINIMO - SCRATCH_0 {
            return None;
        }
        let mitades = || (self.leer_trabajo(base + 32), self.leer_trabajo(base + 28));
        let mut antes = mitades();
        // Dos registros que el DSP puede estar escribiendo: hasta que coincidan.
        for _ in 0..8 {
            let ahora = mitades();
            if ahora == antes {
                break;
            }
            antes = ahora;
        }
        Some(u64::from(antes.0) << 32 | u64::from(antes.1))
    }

    fn enviar(&mut self, mensaje: &[u8]) -> Result<(), Fallo> {
        let r = &self.regs;
        let mut libre = false;
        for _ in 0..SEMAFORO_INTENTOS {
            if r.leer32(SEMAFORO) == 0 {
                libre = true;
                break;
            }
        }
        if !libre {
            return Err(Fallo::plazo("el semáforo de los buzones del ACP"));
        }
        self.escribir_bytes(self.bajada, mensaje);
        self.escribir_trabajo(self.depuracion + BANDERA_ANFITRION, 1);
        r.cambiar32(INTR_DSP_DISPARO, 0, 1);
        r.escribir32(SEMAFORO, 0);
        Ok(())
    }
}

impl Buzon for Dsp {
    fn pedir3(&mut self, mensaje: &[u8]) -> Result<Vec<u8>, Fallo> {
        if self.caido || !self.encendido {
            return Err(Fallo::nuevo(Causa::Protocolo, "el DSP no está en marcha"));
        }
        self.atender();
        let cmd = u32_en(mensaje, 4);
        self.enviar(mensaje)?;
        let fin = Instante::ahora().mas(Duracion::desde_ms(PLAZO_MENSAJE_MS));
        loop {
            self.atender();
            if self.caido {
                return Err(Fallo::nuevo(Causa::Protocolo, format!("el DSP se cayó al recibir {}", ipc3::nombre(cmd))));
            }
            if self.leer_trabajo(self.depuracion + BANDERA_DSP_HECHO) == 1 {
                // Al guardar el contexto o apagar, el DSP no deja respuesta.
                let r = if cmd & 0xffff_0000 == PM_GUARDAR || cmd & 0xffff_0000 == PM_PUERTA {
                    let mut r = Vec::with_capacity(12);
                    for v in [12u32, cmd, 0] {
                        r.extend_from_slice(&v.to_le_bytes());
                    }
                    r
                } else {
                    let largo = (self.leer_trabajo(self.bajada) as usize).clamp(12, 0x200);
                    self.leer_bytes(self.bajada, largo)
                };
                self.escribir_trabajo(self.depuracion + BANDERA_DSP_HECHO, 0);
                return Ok(r);
            }
            if fin.vencido() {
                self.caer(format!("el DSP no contesta a {}", ipc3::nombre(cmd)));
                return Err(Fallo::plazo(&format!("la respuesta a {}", ipc3::nombre(cmd))));
            }
            biblioteca::hilo::dormir(Duracion::desde_us(50));
        }
    }

    fn pedir4(&mut self, _primario: u32, _extension: u32, _datos: &[u8], _respuesta_max: usize) -> Result<Respuesta4, Fallo> {
        Err(Fallo::no_soportado("el DSP del ACP habla IPC 3"))
    }
}

impl Drop for Dsp {
    fn drop(&mut self) {
        // Sin DMA antes de que se suelte la memoria de los flujos.
        let _ = self.apagar();
    }
}
