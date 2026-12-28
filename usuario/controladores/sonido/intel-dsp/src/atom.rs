//! El DSP de Bay Trail, Cherry Trail y Broadwell: un aparato ACPI con la
//! memoria del DSP (IRAM y DRAM), sus registros SHIM y dos timbres, `IPCX`
//! (del anfitrión) e `IPCD` (del DSP). Habla IPC 3 y todo se mira por tiempo,
//! con sus interrupciones enmascaradas.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::tiempo::{Duracion, Instante};
use controlador::pci::Registros;
use controlador::{Causa, Fallo, espera};
use sof::buzon::{Buzon, Respuesta4};
use sof::firmware::{Imagen3, Ventana};
use sof::ipc3;

/// Qué procesador: cambian las direcciones y los bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Chip {
    /// Bay Trail y Cherry Trail.
    Byt,
    Bdw,
}

impl Chip {
    fn shim(self) -> usize {
        match self {
            Chip::Byt => 0x14_0000,
            Chip::Bdw => 0xf_b000,
        }
    }

    /// Donde empieza el buzón, y desde donde cuentan las ventanas.
    fn buzon(self) -> usize {
        match self {
            Chip::Byt => 0x14_4000,
            Chip::Bdw => 0x9_e000,
        }
    }

    /// Lo que tiene que medir la memoria del DSP.
    pub fn minimo(self) -> usize {
        match self {
            Chip::Byt => 0x14_5000,
            Chip::Bdw => 0xf_f000,
        }
    }
}

// --- SHIM ------------------------------------------------------------------------------------
const CSR: usize = 0x00;
const ISRX: usize = 0x18;
const IMRX: usize = 0x28;
const IMRD: usize = 0x30;
const IPCX: usize = 0x38;
const IPCD: usize = 0x40;
const CLKCTL: usize = 0x78;
const CSR2: usize = 0x80;
const HMDC: usize = 0xe8;

/// Bay Trail y Cherry Trail (registros de 64 bits).
const BYT_RST: u64 = 1 << 0;
const BYT_VECTOR: u64 = 1 << 1;
const BYT_PARADO: u64 = 1 << 2;
const BYT_ESPERANDO: u64 = 1 << 3;
const BYT_HECHO: u64 = 1 << 62;
const BYT_OCUPADO: u64 = 1 << 63;
const IMR_AMBAS: u64 = 0x3;

/// Broadwell (registros de 32 bits).
const BDW_RST: u32 = 1 << 1;
const BDW_PARADO: u32 = 1 << 10;
const BDW_SBCS1: u32 = 1 << 3;
const BDW_DCS: u32 = 0x7 << 4;
const BDW_S1IOCS: u32 = 1 << 23;
const BDW_LPCS: u32 = 1 << 31;
const BDW_HECHO: u32 = 1 << 30;
const BDW_OCUPADO: u32 = 1 << 31;
const BDW_CSR2_SDFD_SSP1: u32 = 1 << 2;
const BDW_CLKCTL: u32 = 0x3 << 24 | 1 << 18 | 1 << 16;
const BDW_HMDC: u32 = 0xf | 0xf << 7;
const BDW_IMRD_DSP: u32 = 0x3 | 1 << 16 | 1 << 21 | 1 << 22;

/// La configuración PCI de Broadwell, que el ACPI da como memoria aparte.
const PMCS: usize = 0x84;
const VDRTCTL0: usize = 0xa0;
const VDRTCTL2: usize = 0xa8;
const D3PGD: u32 = 1 << 0;
const DCLCGE: u32 = 1 << 1;
const DTCGE: u32 = 1 << 10;
const APLLSE: u32 = 1 << 31;

const FIRMA_PANICO: u32 = 0x0dea_d000;
const MASCARA_PANICO: u32 = 0x0fff_f000;
const PM_GUARDAR: u32 = 0x4000_0000 | 0x0001_0000;
const PM_PUERTA: u32 = 0x4000_0000 | 0x0008_0000;
const PLAZO_ARRANQUE_MS: u64 = 3000;
const PLAZO_MENSAJE_MS: u64 = 500;
const LARGO_MENSAJE: usize = 0x1000;

/// Lo que el DSP cuenta sin que se le pregunte.
pub enum Novedad {
    Xrun(u32),
    Caido(String),
}

pub struct Atom {
    regs: Registros,
    /// Broadwell: la configuración PCI.
    config: Option<Registros>,
    chip: Chip,
    /// Hacia el DSP y desde él, desplazamientos en la memoria.
    bajada: usize,
    subida: usize,
    zona_flujos: Option<usize>,
    pub novedades: Vec<Novedad>,
    pub caido: bool,
    pub encendido: bool,
    pub version: String,
}

impl Drop for Atom {
    /// Antes de que se suelte la memoria que el DSP usa por DMA.
    fn drop(&mut self) {
        self.apagar();
    }
}

fn u32_en(b: &[u8], en: usize) -> u32 {
    b.get(en..en + 4).map_or(0, |t| u32::from_le_bytes([t[0], t[1], t[2], t[3]]))
}

impl Atom {
    pub fn nuevo(chip: Chip, regs: Registros, config: Option<Registros>) -> Atom {
        Atom {
            regs,
            config,
            chip,
            bajada: chip.buzon(),
            subida: chip.buzon(),
            zona_flujos: None,
            novedades: Vec::new(),
            caido: false,
            encendido: false,
            version: String::new(),
        }
    }

    fn shim(&self, r: usize) -> usize {
        self.chip.shim() + r
    }

    fn csr32(&self, r: usize, quitar: u32, poner: u32) {
        self.regs.cambiar32(self.shim(r), quitar, poner);
    }

    fn csr64(&self, r: usize, quitar: u64, poner: u64) {
        self.regs.cambiar64(self.shim(r), quitar, poner);
    }

    pub fn ausente(&self) -> bool {
        self.regs.ausente(self.shim(CSR))
    }

    /// Deja el DSP en reinicio y parado, listo para cargarle el firmware.
    fn reiniciar(&self) {
        match self.chip {
            Chip::Byt => {
                let todo = BYT_RST | BYT_VECTOR | BYT_PARADO;
                self.csr64(CSR, todo, todo);
                biblioteca::hilo::dormir(Duracion::desde_us(15));
                self.csr64(CSR, BYT_RST, 0);
            }
            Chip::Bdw => {
                self.csr32(CSR, BDW_RST | BDW_PARADO, BDW_RST | BDW_PARADO);
                biblioteca::hilo::dormir(Duracion::desde_ms(10));
                self.csr32(CSR, BDW_RST | BDW_PARADO, BDW_PARADO);
            }
        }
    }

    /// Broadwell: saca el bloque de D3, pone sus relojes y lo deja parado.
    fn despertar_bdw(&self) -> Result<(), Fallo> {
        let config = self.config.as_ref().ok_or_else(|| Fallo::protocolo("el ACPI no da la configuración PCI del DSP"))?;
        config.cambiar32(VDRTCTL2, DCLCGE | DTCGE, 0);
        config.cambiar32(VDRTCTL0, D3PGD, D3PGD);
        config.cambiar32(PMCS, 0x3, 0);
        espera::bits("pasar el DSP de Broadwell a D0 (PMCS)", 200_000, 0x3, 0, || config.leer32(PMCS))?;
        // Reloj de 19,2 MHz para SSP1, sin el reloj de bajo consumo.
        self.csr32(CSR, BDW_S1IOCS | BDW_SBCS1 | BDW_LPCS, 0);
        self.csr32(CSR, BDW_PARADO | BDW_DCS, BDW_PARADO | 4 << 4);
        // MCLK de 24 MHz y reloj de SSP0.
        self.csr32(CLKCTL, BDW_CLKCTL, BDW_CLKCTL);
        self.reiniciar();
        config.cambiar32(VDRTCTL2, DCLCGE | DTCGE, DCLCGE | DTCGE);
        biblioteca::hilo::dormir(Duracion::desde_us(50));
        config.cambiar32(VDRTCTL2, APLLSE, 0);
        config.cambiar32(VDRTCTL0, 0xffff_fffc, 0);
        self.csr32(CSR2, BDW_CSR2_SDFD_SSP1, BDW_CSR2_SDFD_SSP1);
        self.csr32(HMDC, BDW_HMDC, BDW_HMDC);
        // Sin interrupciones: aquí se pregunta.
        self.csr32(IMRX, 0x3, 0x3);
        self.csr32(IMRD, BDW_IMRD_DSP, 0);
        self.regs.escribir32(self.shim(IPCX), 0);
        self.regs.escribir32(self.shim(IPCD), 0);
        // Desde el principio de la memoria del DSP, no desde SHIM: así lo hace
        // la secuencia de encendido documentada por el controlador de Linux.
        self.regs.escribir32(0x80, 0x6);
        self.regs.escribir32(0xe0, 0x300a);
        Ok(())
    }

    /// Carga el `.ri` en la memoria del DSP, lo suelta y espera el `FW_READY`.
    pub fn arrancar(&mut self, firmware: &[u8]) -> Result<(), Fallo> {
        let bloques = Imagen3::leer(firmware)?.bloques()?;
        self.encendido = false;
        self.caido = false;
        self.novedades.clear();
        self.bajada = self.chip.buzon();
        self.subida = self.chip.buzon();
        self.zona_flujos = None;
        match self.chip {
            Chip::Byt => {
                self.csr64(IMRX, IMR_AMBAS, IMR_AMBAS);
                self.csr64(IMRD, IMR_AMBAS, IMR_AMBAS);
                self.reiniciar();
                self.regs.escribir64(self.shim(IPCX), 0);
                self.regs.escribir64(self.shim(IPCD), 0);
            }
            Chip::Bdw => self.despertar_bdw()?,
        }
        for b in &bloques {
            let desde = b.desplazamiento as usize;
            if desde % 4 != 0 || desde.checked_add(b.datos.len()).is_none_or(|h| h > self.chip.minimo()) {
                return Err(Fallo::protocolo(format!("un bloque de firmware no cabe en la memoria del DSP ({desde:#x})")));
            }
            self.regs.copiar_a(desde, b.datos);
        }
        // Las ventanas que declara el manifiesto; el FW_READY las confirma.
        self.aplicar_ventanas(&sof::firmware::ventanas_manifiesto(firmware));
        match self.chip {
            Chip::Byt => {
                self.csr64(CSR, BYT_PARADO, 0);
                espera::exigir("soltar el DSP (SHIM_CSR sigue en espera)", 1_000_000, || {
                    self.regs.leer64(self.shim(CSR)) & BYT_ESPERANDO == 0
                })?;
            }
            Chip::Bdw => {
                self.csr32(HMDC, BDW_HMDC, 0);
                self.csr32(CSR, BDW_PARADO, 0);
            }
        }
        let fin = Instante::ahora().mas(Duracion::desde_ms(PLAZO_ARRANQUE_MS));
        let m = loop {
            if let Some(timbre) = self.del_dsp() {
                if timbre & MASCARA_PANICO == FIRMA_PANICO {
                    return Err(Fallo::protocolo(format!("el firmware del DSP se cayó al arrancar: {timbre:#010x}")));
                }
                let mut m = alloc::vec![0u8; LARGO_MENSAJE];
                self.regs.copiar_de(self.subida, &mut m);
                self.atendido();
                if u32_en(&m, 4) == ipc3::GLB_FW_LISTO {
                    break m;
                }
            }
            if fin.vencido() {
                return Err(Fallo::plazo(&format!(
                    "FW_READY del DSP (SHIM_CSR {:#x}, IPCD {:#x}, ISRX {:#x})",
                    self.regs.leer32(self.shim(CSR)),
                    self.regs.leer32(self.shim(IPCD)),
                    self.regs.leer32(self.shim(ISRX))
                )));
            }
            biblioteca::hilo::dormir(Duracion::desde_ms(1));
        };
        let listo = ipc3::leer_fw_listo(&m)?;
        let (a, b, c, d) = listo.version;
        self.version = format!("{} {a}.{b}.{c}.{d}, ABI {:#010x}", listo.etiqueta, listo.abi);
        self.aplicar_ventanas(&sof::firmware::ventanas_fw_listo(&m));
        self.encendido = true;
        Ok(())
    }

    /// Deja el DSP en reinicio.
    pub fn apagar(&mut self) {
        if !self.encendido || self.ausente() {
            self.encendido = false;
            return;
        }
        self.encendido = false;
        match self.chip {
            Chip::Byt => {
                self.csr64(IMRX, IMR_AMBAS, IMR_AMBAS);
                self.csr64(IMRD, IMR_AMBAS, IMR_AMBAS);
                self.csr64(CSR, BYT_RST | BYT_VECTOR, BYT_RST | BYT_VECTOR);
            }
            Chip::Bdw => self.reiniciar(),
        }
    }

    fn aplicar_ventanas(&mut self, ventanas: &[Ventana]) {
        for v in ventanas {
            let donde = self.chip.buzon().saturating_add(v.desde as usize);
            if donde.saturating_add(v.largo as usize) > self.chip.minimo() {
                continue;
            }
            match v.region {
                0 => self.bajada = donde,
                1 => self.subida = donde,
                4 => self.zona_flujos = Some(donde),
                _ => {}
            }
        }
    }

    /// El timbre del DSP, si tiene un mensaje sin atender.
    fn del_dsp(&self) -> Option<u32> {
        match self.chip {
            Chip::Byt => {
                let v = self.regs.leer64(self.shim(IPCD));
                (v & BYT_OCUPADO != 0).then_some(v as u32)
            }
            Chip::Bdw => {
                let v = self.regs.leer32(self.shim(IPCD));
                (v & BDW_OCUPADO != 0).then_some(v)
            }
        }
    }

    /// El mensaje del DSP se leyó: puede mandar otro.
    fn atendido(&self) {
        match self.chip {
            Chip::Byt => self.csr64(IPCD, BYT_OCUPADO | BYT_HECHO, BYT_HECHO),
            Chip::Bdw => self.csr32(IPCD, BDW_OCUPADO | BDW_HECHO, BDW_HECHO),
        }
    }

    /// El DSP contestó al último mensaje; al preguntarlo se le da por recibido.
    fn contestado(&self) -> bool {
        match self.chip {
            Chip::Byt => {
                let si = self.regs.leer64(self.shim(IPCX)) & BYT_HECHO != 0;
                if si {
                    self.csr64(IPCX, BYT_HECHO, 0);
                }
                si
            }
            Chip::Bdw => {
                let si = self.regs.leer32(self.shim(IPCX)) & BDW_HECHO != 0;
                if si {
                    self.csr32(IPCX, BDW_HECHO, 0);
                }
                si
            }
        }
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
        // Una tanda acotada: un DSP que no deja de avisar no detiene al módulo.
        for _ in 0..16 {
            let Some(timbre) = self.del_dsp() else { break };
            if timbre & MASCARA_PANICO == FIRMA_PANICO {
                self.atendido();
                self.caer(format!("pánico del firmware del DSP: {timbre:#010x}"));
                return;
            }
            let mut m = [0u8; 64];
            self.regs.copiar_de(self.subida, &mut m);
            if let ipc3::Aviso::Xrun { comp_id } = ipc3::leer_aviso(&m) {
                self.novedades.push(Novedad::Xrun(comp_id));
            }
            self.atendido();
        }
    }

    /// La posición de anfitrión de `struct sof_ipc_stream_posn`.
    pub fn posicion(&self, desplazamiento: u32) -> Option<u64> {
        let base = self.zona_flujos?.checked_add(desplazamiento as usize)?;
        if base + 36 > self.chip.minimo() {
            return None;
        }
        let mitades = || (self.regs.leer32(base + 32), self.regs.leer32(base + 28));
        let mut antes = mitades();
        // Dos palabras que el DSP puede estar escribiendo: hasta que coincidan.
        for _ in 0..8 {
            let ahora = mitades();
            if ahora == antes {
                break;
            }
            antes = ahora;
        }
        Some(u64::from(antes.0) << 32 | u64::from(antes.1))
    }

    /// Borra lo que quedara en la posición de un flujo anterior.
    pub fn borrar_posicion(&self, desplazamiento: u32) {
        let Some(base) = self.zona_flujos.and_then(|z| z.checked_add(desplazamiento as usize)) else { return };
        if base + 36 <= self.chip.minimo() {
            self.regs.escribir32(base + 28, 0);
            self.regs.escribir32(base + 32, 0);
        }
    }
}

impl Buzon for Atom {
    fn pedir3(&mut self, mensaje: &[u8]) -> Result<Vec<u8>, Fallo> {
        if self.caido || !self.encendido {
            return Err(Fallo::nuevo(Causa::Protocolo, "el DSP no está en marcha"));
        }
        self.atender();
        let cmd = u32_en(mensaje, 4);
        self.regs.copiar_a(self.bajada, mensaje);
        match self.chip {
            Chip::Byt => self.regs.escribir64(self.shim(IPCX), BYT_OCUPADO),
            Chip::Bdw => self.regs.escribir32(self.shim(IPCX), BDW_OCUPADO),
        }
        let fin = Instante::ahora().mas(Duracion::desde_ms(PLAZO_MENSAJE_MS));
        loop {
            self.atender();
            if self.caido {
                return Err(Fallo::nuevo(Causa::Protocolo, format!("el DSP se cayó al recibir {}", ipc3::nombre(cmd))));
            }
            if self.contestado() {
                // Al guardar el contexto o apagar, el DSP no deja respuesta.
                if cmd & 0xffff_0000 == PM_GUARDAR || cmd & 0xffff_0000 == PM_PUERTA {
                    let mut r = Vec::with_capacity(12);
                    for v in [12u32, cmd, 0] {
                        r.extend_from_slice(&v.to_le_bytes());
                    }
                    return Ok(r);
                }
                let mut cabecera = [0u8; 4];
                self.regs.copiar_de(self.bajada, &mut cabecera);
                let mut r = alloc::vec![0u8; (u32::from_le_bytes(cabecera) as usize).clamp(12, 0x200)];
                self.regs.copiar_de(self.bajada, &mut r);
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
        Err(Fallo::no_soportado("este DSP habla IPC 3"))
    }
}
