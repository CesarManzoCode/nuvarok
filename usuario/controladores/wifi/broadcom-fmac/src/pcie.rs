//! El chip por PCIe: se llega a su plano de fondo por una ventana del BAR 0 y
//! a su memoria por el BAR 2. Aquí se arranca (firmware, NVRAM y semilla),
//! se leen sus estructuras compartidas, se atienden sus interrupciones y su
//! buzón, y se suspende. Los mensajes van por `msgbuf`.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::Cell;

use biblioteca::llamada::azar_obtener;
use biblioteca::Aparato;

use broadcom_bus::{Chip, Placa, comun, nucleo, nvram};
use controlador::familias::wifi::ErrorTx;
use controlador::modulo::Diario;
use controlador::pci::dma::{publicar, recoger};
use controlador::pci::{Coherente, Dma, Registros, Vectores};
use controlador::{Avisos, Causa, Fallo, espera};

use crate::firmware::{self, Archivos};
use crate::msgbuf::{Enlace, Forma, Lugares, Msgbuf};
use crate::transporte::{AVISO_PENDIENTE, Recogido, Transporte};

// Configuración PCI.
const CFG_ORDEN: u32 = 0x04;
const CFG_SUBSISTEMA: u32 = 0x2C;
const CFG_VENTANA: u32 = 0x80;
const CFG_TIMBRE: u32 = 0x98;
const CFG_INTMASK: u32 = 0x94;
const CFG_ENLACE: u32 = 0xBC;
const ASPM: u32 = 0x3;

/// Registros del núcleo PCIe2 que se vuelven a escribir tras reiniciar el chip.
const REESCRIBIR: [u32; 11] = [CFG_ORDEN, 0x4C, 0x58, 0x5C, 0x60, 0x64, 0xDC, 0x228, 0x248, 0x4E0, 0x4F4];
const CONFIG_DIRECCION: u32 = 0x120;
const CONFIG_DATO: u32 = 0x124;

/// Dónde están las interrupciones y los timbres según la revisión del núcleo.
struct Mapa {
    mascara_int: u32,
    buzon: u32,
    mascara_buzon: u32,
    timbre: u32,
    listo: u32,
    del_chip: u32,
}

const VIEJOS: Mapa = Mapa { mascara_int: 0x24, buzon: 0x48, mascara_buzon: 0x4C, timbre: 0x140, listo: 0x144, del_chip: 0x00FF_0300 };
const NUEVOS: Mapa = Mapa { mascara_int: 0xC14, buzon: 0xC30, mascara_buzon: 0xC34, timbre: 0xA20, listo: 0xA24, del_chip: 0x0000_FFFF };

// Palabra de la memoria compartida y sus campos.
const VERSION: u32 = 0xFF;
const INDICES_DMA: u32 = 0x1_0000;
const INDICES_DE_2: u32 = 0x10_0000;
const BUZON_POR_REGISTRO: u32 = 0x200_0000;
const AVISAR_LISTO: u32 = 0x1000_0000;
const CON_DAR: u32 = 0x8000_0000;

// Buzones.
const D3_CONFIRMADO: u32 = 0x1;
const PIDE_DORMIR: u32 = 0x2;
const FIRMWARE_DETENIDO: u32 = 0x1000_0000;
const INFORMAR_D3: u32 = 0x1;
const CONCEDER_DORMIR: u32 = 0x2;
const INFORMAR_D0: u32 = 0x10;

const MARCA_RAM: u32 = 0x534D_4152;
const MARCA_SEMILLA: u32 = 0xFEED_C0DE;
const LARGO_SEMILLA: usize = 256;

/// Lo que se toca del chip: sus registros, su memoria y los índices.
struct Chapa {
    aparato: Aparato,
    regs: Registros,
    memoria: Registros,
    ventana: Cell<u32>,
    /// Cuando el chip quiere los índices en memoria del equipo.
    indices: Option<Coherente>,
    mapa: &'static Mapa,
    /// Base del núcleo PCIe2 y si tiene la ventana fija de 8 KiB.
    pcie2: u32,
    fija: bool,
    /// Los timbres van al alias de acceso directo.
    dar: bool,
}

impl Chapa {
    fn elegir_ventana(&self, base: u32) -> Result<(), Fallo> {
        if self.ventana.get() == base {
            return Ok(());
        }
        for _ in 0..2 {
            self.aparato
                .config_escribir(CFG_VENTANA, 4, u64::from(base))
                .map_err(|e| Fallo::sistema("escribir la ventana del BAR 0", e))?;
            if self.aparato.config_leer(CFG_VENTANA, 4).is_ok_and(|v| v as u32 == base) {
                self.ventana.set(base);
                return Ok(());
            }
        }
        Err(Fallo::protocolo(format!("la ventana del BAR 0 no toma {base:#010x}")))
    }

    fn donde(&self, registro: u32) -> Option<usize> {
        if self.fija {
            Some(0x2000 + registro as usize)
        } else {
            self.elegir_ventana(self.pcie2).ok()?;
            Some(registro as usize)
        }
    }

    fn pcie(&self, registro: u32) -> u32 {
        self.donde(registro).map_or(u32::MAX, |d| self.regs.leer32(d))
    }

    fn escribir_pcie(&self, registro: u32, valor: u32) {
        if let Some(d) = self.donde(registro) {
            self.regs.escribir32(d, valor);
        }
    }

    fn cabe(&self, en: u32, bytes: usize) -> bool {
        en as usize % bytes == 0 && (en as usize).saturating_add(bytes) <= self.memoria.largo()
    }

    fn leer16(&self, en: u32) -> u16 {
        if self.cabe(en, 2) { self.memoria.leer16(en as usize) } else { 0 }
    }

    fn leer(&self, en: u32) -> u32 {
        if self.cabe(en, 4) { self.memoria.leer32(en as usize) } else { 0 }
    }

    fn escribir(&self, en: u32, valor: u32) {
        if self.cabe(en, 4) {
            self.memoria.escribir32(en as usize, valor);
        }
    }

    fn escribir_direccion(&self, en: u32, bus: u64) {
        self.escribir(en, bus as u32);
        self.escribir(en.wrapping_add(4), (bus >> 32) as u32);
    }
}

impl Placa for Chapa {
    fn leer32(&self, direccion: u32) -> Result<u32, Fallo> {
        if direccion & 3 != 0 {
            return Err(Fallo::protocolo(format!("dirección del chip sin alinear: {direccion:#x}")));
        }
        self.elegir_ventana(direccion & !0xFFF)?;
        Ok(self.regs.leer32((direccion & 0xFFF) as usize))
    }

    fn escribir32(&self, direccion: u32, valor: u32) -> Result<(), Fallo> {
        if direccion & 3 != 0 {
            return Err(Fallo::protocolo(format!("dirección del chip sin alinear: {direccion:#x}")));
        }
        self.elegir_ventana(direccion & !0xFFF)?;
        self.regs.escribir32((direccion & 0xFFF) as usize, valor);
        Ok(())
    }

    fn activar(&self, vector: u32) -> Result<(), Fallo> {
        if vector != 0 {
            self.memoria.escribir32(0, vector);
        }
        Ok(())
    }
}

impl Enlace for Chapa {
    fn leer_indice(&self, en: usize) -> u16 {
        match &self.indices {
            Some(m) if en + 2 <= m.largo() => {
                recoger();
                // SEGURIDAD: dentro del bloque; el chip escribe enteros de 16 bits.
                u16::from_le(unsafe { m.leer::<u16>(en) })
            }
            Some(_) => 0,
            None => u32::try_from(en).map_or(0, |en| self.leer16(en)),
        }
    }

    fn escribir_indice(&self, en: usize, valor: u16) {
        match &self.indices {
            Some(m) if en + 2 <= m.largo() => {
                m.escribir::<u16>(en, valor.to_le());
                publicar();
            }
            Some(_) => {}
            None => {
                if en % 2 == 0 && en + 2 <= self.memoria.largo() {
                    self.memoria.escribir16(en, valor);
                }
            }
        }
    }

    fn timbre(&self) {
        let registro = if self.dar { NUEVOS.timbre } else { self.mapa.timbre };
        self.escribir_pcie(registro, 1);
    }
}

/// Lo que dice la memoria compartida del firmware en marcha.
#[derive(Default, Clone, Copy)]
struct Compartida {
    en: u32,
    marcas: u32,
    al_chip: u32,
    del_chip: u32,
}

pub struct Pcie {
    chapa: Chapa,
    chip: Chip,
    dma: Dma,
    anillos: Option<Msgbuf>,
    irq: Vectores,
    avisos: Avisos,
    firmware: Archivos,
    base: &'static str,
    con_semilla: bool,
    compartida: Compartida,
    /// Memoria que el firmware usa para sí.
    rasguno: Option<(Coherente, Coherente)>,
    pendiente: Recogido,
    d3_confirmado: bool,
    detenido: bool,
}

fn le32(d: &[u8], en: usize) -> Option<u32> {
    Some(u32::from_le_bytes(d.get(en..en + 4)?.try_into().ok()?))
}

impl Pcie {
    pub fn nuevo(
        aparato: Aparato,
        con_semilla: bool,
        avisos: Avisos,
        firmware: Archivos,
        diario: &mut Diario,
    ) -> Result<Pcie, Fallo> {
        let regs = Registros::bar(&aparato, 0, 0x8000)?;
        let memoria = Registros::bar(&aparato, 2, 0x10_0000)?;
        let dma = Dma::nuevo(&aparato, 64)?;
        aparato.bus_maestro(true).map_err(|e| Fallo::sistema("activar el bus maestro", e))?;
        // El aviso 0 es el propio; las interrupciones empiezan en el 1.
        let irq = Vectores::pedir(&aparato, &avisos, 1, 1, 1)?;
        let chapa = Chapa {
            aparato,
            regs,
            memoria,
            ventana: Cell::new(u32::MAX),
            indices: None,
            mapa: &VIEJOS,
            pcie2: 0,
            fija: false,
            dar: false,
        };
        let chip = Chip::reconocer(&chapa)?;
        let base = firmware::base(firmware::PCIE, chip.id, u32::from(chip.rev))?;
        let mut p = Pcie {
            chapa,
            chip,
            dma,
            anillos: None,
            irq,
            avisos,
            firmware,
            base,
            con_semilla,
            compartida: Compartida::default(),
            rasguno: None,
            pendiente: Recogido::default(),
            d3_confirmado: false,
            detenido: false,
        };
        let nucleo_pcie = p.chip.nucleo(nucleo::PCIE2).ok_or_else(|| Fallo::protocolo("el chip no tiene núcleo PCIe2"))?;
        p.chapa.pcie2 = nucleo_pcie.base;
        p.chapa.fija = nucleo_pcie.rev >= 64;
        p.chapa.mapa = if nucleo_pcie.rev >= 64 { &NUEVOS } else { &VIEJOS };
        diario.anotar(format!("{} rev {}, PCIe2 rev {}, firmware {base}", p.chip.nombre(), p.chip.rev, nucleo_pcie.rev));
        p.cargar(diario)?;
        Ok(p)
    }

    fn rev_pcie(&self) -> u8 {
        self.chip.nucleo(nucleo::PCIE2).map_or(0, |n| n.rev)
    }

    /// Reinicia el chip entero con el perro guardián y repone lo que el
    /// reinicio borra del núcleo PCIe.
    fn reiniciar_chip(&mut self) -> Result<(), Fallo> {
        let c = &self.chapa;
        let enlace = c.aparato.config_leer(CFG_ENLACE, 4).map_err(|e| Fallo::sistema("leer el estado del enlace", e))?;
        c.aparato
            .config_escribir(CFG_ENLACE, 4, enlace & !u64::from(ASPM))
            .map_err(|e| Fallo::sistema("quitar ASPM", e))?;
        let cc = self.chip.nucleo(nucleo::COMUN).ok_or_else(|| Fallo::protocolo("el chip no tiene ChipCommon"))?;
        let perro = cc.base + comun::PERRO;
        if cc.rev >= 65 {
            let mut mascara = 0x1000_0000u32;
            if self.rev_pcie() < 66 {
                mascara |= 0x8000_0000;
            }
            let valor = c.leer32(perro)? & !0xF000_0000 | mascara;
            c.escribir32(perro, valor)?;
            c.escribir32(perro, valor & !0x0FFF_FFFF | 4)?;
            espera::pausa_ms(10);
            // Las causas del reinicio, en `intstatus`.
            let causas = c.leer32(cc.base + 0x20)? | mascara;
            c.escribir32(cc.base + 0x20, causas)?;
        } else {
            c.escribir32(perro, 4)?;
            espera::pausa_ms(100);
        }
        c.ventana.set(u32::MAX);
        c.aparato.config_escribir(CFG_ENLACE, 4, enlace).map_err(|e| Fallo::sistema("devolver ASPM", e))?;
        if self.rev_pcie() <= 13 {
            for registro in REESCRIBIR {
                c.escribir_pcie(CONFIG_DIRECCION, registro);
                let valor = c.pcie(CONFIG_DATO);
                c.escribir_pcie(CONFIG_DATO, valor);
            }
        }
        let causas = c.pcie(c.mapa.buzon);
        if causas != u32::MAX {
            c.escribir_pcie(c.mapa.buzon, causas);
        }
        Ok(())
    }

    /// Pasos propios del 43602 antes de escribir su memoria.
    fn preparar_43602(&mut self) -> Result<(), Fallo> {
        let apple = self.chapa.aparato.config_leer(CFG_SUBSISTEMA, 4).is_ok_and(|v| {
            v as u32 & 0xFFFF == 0x106B && matches!((v >> 16) as u16, 0x0157 | 0x015A | 0x0173)
        });
        if apple && let Some(cc) = self.chip.nucleo(nucleo::COMUN) {
            // Las Apple llevan las antenas con conmutador aparte.
            let control = self.chapa.leer32(cc.base + comun::CHIPCONTROL_DIR)?;
            self.chapa.escribir32(cc.base + comun::CHIPCONTROL_DIR, control | 1 << 4)?;
        }
        if let Some(arm) = self.chip.nucleo(nucleo::ARM_CR4) {
            for banco in [5, 7] {
                self.chapa.escribir32(arm.base + 0x40, banco)?;
                self.chapa.escribir32(arm.base + 0x4C, 0)?;
            }
        }
        Ok(())
    }

    /// Carga el firmware, lo arranca y prepara los anillos.
    fn cargar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        self.chapa.indices = None;
        self.chapa.dar = false;
        self.detenido = false;
        self.reiniciar_chip().map_err(|f| f.en("reiniciar el chip"))?;
        self.chip.preparar_carga(&self.chapa).map_err(|f| f.en("parar el procesador"))?;
        self.chip.medir_ram(&self.chapa).map_err(|f| f.en("medir la memoria"))?;
        self.chapa.escribir_pcie(CONFIG_DIRECCION, 0x4E0);
        let config = self.chapa.pcie(CONFIG_DATO);
        self.chapa.escribir_pcie(CONFIG_DATO, config);

        let imagen = firmware::leer(&self.firmware, self.base, ".bin")?;
        if le32(&imagen, 0x6C) == Some(MARCA_RAM)
            && let Some(medida) = le32(&imagen, 0x70).filter(|&m| m > 0 && m <= 16 << 20)
        {
            self.chip.ramsize = medida;
        }
        let ajustes = match firmware::si_esta(&self.firmware, self.base, ".txt") {
            Some((nombre, texto)) => {
                diario.anotar(format!("NVRAM de {nombre}"));
                Some(nvram::preparar(&texto, None).ok_or_else(|| Fallo::protocolo(format!("{nombre}: NVRAM sin valores")))?)
            }
            None => {
                diario.anotar(format!("sin archivo brcm/{}.txt: el chip usa su propia NVRAM si la tiene", self.base));
                None
            }
        };
        if self.chip.id == 43602 {
            self.preparar_43602()?;
        }
        if self.chapa.fija {
            let c = &self.chapa;
            c.escribir_pcie(c.mapa.mascara_buzon, 0);
            c.escribir_pcie(c.mapa.buzon, u32::MAX);
            let _ = c.aparato.config_escribir(CFG_INTMASK, 4, 0);
            c.escribir_pcie(CONFIG_DIRECCION, 0x814);
            c.escribir_pcie(CONFIG_DATO, u32::MAX);
        }
        let inicio = self.chip.rambase;
        let fin = inicio.checked_add(self.chip.ramsize).filter(|&f| f as usize <= self.chapa.memoria.largo() && f & 3 == 0);
        let fin = fin.ok_or_else(|| {
            Fallo::protocolo(format!("la memoria del chip ({:#x}+{:#x}) no cabe en el BAR 2", inicio, self.chip.ramsize))
        })?;
        let tope = inicio as usize + imagen.len();
        let necesita = ajustes.as_ref().map_or(0, |a| a.len()) + LARGO_SEMILLA + 8;
        if tope.saturating_add(necesita) > fin as usize || imagen.len() < 4 {
            return Err(Fallo::protocolo(format!("el firmware de {} bytes no cabe en el chip", imagen.len())));
        }
        self.chapa.memoria.copiar_a(inicio as usize, &imagen);
        let vector = le32(&imagen, 0).unwrap_or(0);
        self.chapa.escribir(fin - 4, 0);
        if let Some(a) = &ajustes {
            let mut en = fin as usize - a.len();
            self.chapa.memoria.copiar_a(en, a);
            if self.con_semilla {
                let mut semilla = [0u8; LARGO_SEMILLA];
                azar_obtener(&mut semilla).map_err(|e| Fallo::sistema("azar para el firmware", e))?;
                self.chapa.escribir(en as u32 - 8, LARGO_SEMILLA as u32);
                self.chapa.escribir(en as u32 - 4, MARCA_SEMILLA);
                en -= 8 + LARGO_SEMILLA;
                self.chapa.memoria.copiar_a(en, &semilla);
                for d in (tope.next_multiple_of(4)..en).step_by(4) {
                    self.chapa.memoria.escribir32(d, 0);
                }
            }
        }
        let antes = self.chapa.leer(fin - 4);
        if self.chip.id == 43602
            && let Some(memoria) = self.chip.nucleo(nucleo::MEMORIA)
        {
            self.chip.reiniciar(&self.chapa, memoria, 0, 0, 0)?;
        }
        self.chip.arrancar(&self.chapa, vector).map_err(|f| f.en("soltar el procesador"))?;
        let mut aqui = antes;
        espera::hasta(5_000_000, || {
            aqui = self.chapa.leer(fin - 4);
            aqui != antes
        });
        if aqui == antes {
            return Err(Fallo::plazo("el firmware en arrancar"));
        }
        if aqui < inicio || aqui >= fin {
            return Err(Fallo::protocolo(format!("el firmware da una dirección compartida imposible: {aqui:#x}")));
        }
        self.preparar_anillos(aqui)
    }

    /// Lee la memoria compartida y monta los anillos como diga el firmware.
    fn preparar_anillos(&mut self, en: u32) -> Result<(), Fallo> {
        let marcas = self.chapa.leer(en);
        let version = marcas & VERSION;
        if !(5..=7).contains(&version) {
            return Err(Fallo::no_soportado(&format!("la versión {version} del protocolo del firmware")));
        }
        let rx_publicar = match self.chapa.leer16(en + 34) {
            0 => 255,
            n => n,
        };
        let rx_salto = self.chapa.leer(en + 36);
        self.compartida = Compartida { en, marcas, al_chip: self.chapa.leer(en + 40), del_chip: self.chapa.leer(en + 44) };
        let info = self.chapa.leer(en + 48);
        if version >= 6 {
            let mut capacidades = version | 0x1000;
            if marcas & AVISAR_LISTO != 0 {
                capacidades |= 0x400;
            }
            if marcas & CON_DAR != 0 {
                capacidades |= 0x1_0000;
            }
            self.chapa.escribir(en + 84, capacidades);
            self.chapa.escribir(en + 112, 0);
        }
        let max_flujos = self.chapa.leer16(info.wrapping_add(52));
        let max_subida = self.chapa.leer16(info.wrapping_add(54));
        let max_fin = self.chapa.leer16(info.wrapping_add(56));
        let (subida, flujos, terminados) = if version >= 6 {
            (max_subida, max_flujos, max_fin)
        } else {
            (max_flujos, max_flujos.saturating_sub(2), 3)
        };
        if flujos > 512 || flujos == 0 || subida > 1024 || subida < 2 || !(3..=64).contains(&terminados) {
            return Err(Fallo::protocolo(format!("anillos imposibles: {subida} hacia el chip, {flujos} de envío, {terminados} de vuelta")));
        }
        let lugares = if marcas & INDICES_DMA != 0 {
            let paso = if marcas & INDICES_DE_2 != 0 { 2 } else { 4 };
            let (s, t) = (usize::from(subida) * paso, usize::from(terminados) * paso);
            let bloque = self.dma.coherente(2 * (s + t))?;
            bloque.poner_cero(0, 2 * (s + t));
            let lugares = Lugares { h2d_w: 0, h2d_r: s, d2h_w: 2 * s, d2h_r: 2 * s + t, paso };
            for (campo, desde) in [(20, 0), (28, s), (36, 2 * s), (44, 2 * s + t)] {
                self.chapa.escribir_direccion(info.wrapping_add(campo), bloque.bus_en(desde));
            }
            self.chapa.indices = Some(bloque);
            lugares
        } else {
            let en_memoria = |campo: u32| self.chapa.leer(info.wrapping_add(campo)) as usize;
            Lugares { h2d_w: en_memoria(4), h2d_r: en_memoria(8), d2h_w: en_memoria(12), d2h_r: en_memoria(16), paso: 4 }
        };
        let forma = Forma { max_flujos: flujos, rx_publicar, rx_salto, largas: version >= 7 };
        let anillos = Msgbuf::nuevo(self.dma.clone(), lugares, &forma)?;
        let tabla = self.chapa.leer(info);
        let comunes = [&anillos.control, &anillos.bufs_rx, &anillos.fin_control, &anillos.fin_tx, &anillos.fin_rx];
        for (i, anillo) in comunes.into_iter().enumerate() {
            let entrada = tabla.wrapping_add(16 * i as u32);
            // Cuántas entradas y de qué largo, en una palabra.
            self.chapa.escribir(entrada.wrapping_add(4), u32::from(anillo.profundidad) | (anillo.item as u32) << 16);
            self.chapa.escribir_direccion(entrada.wrapping_add(8), anillo.memoria.bus());
        }

        let rasguno = self.dma.coherente(8)?;
        let actualiza = self.dma.coherente(1024)?;
        self.chapa.escribir_direccion(en + 56, rasguno.bus());
        self.chapa.escribir(en + 52, 8);
        self.chapa.escribir_direccion(en + 68, actualiza.bus());
        self.chapa.escribir(en + 64, 1024);
        self.rasguno = Some((rasguno, actualiza));

        self.chapa.dar = marcas & CON_DAR != 0;
        self.anillos = Some(anillos);
        self.habilitar();
        self.listo();
        if let Some(a) = &mut self.anillos {
            a.reponer(&self.chapa);
        }
        Ok(())
    }

    fn habilitar(&self) {
        let c = &self.chapa;
        c.escribir_pcie(c.mapa.mascara_buzon, c.mapa.del_chip);
    }

    fn callar(&self) {
        let c = &self.chapa;
        c.escribir_pcie(c.mapa.mascara_buzon, 0);
    }

    /// Le dice al firmware que el equipo ya puso sus búferes.
    fn listo(&self) {
        if self.compartida.marcas & AVISAR_LISTO != 0 {
            let registro = if self.chapa.dar { NUEVOS.listo } else { self.chapa.mapa.listo };
            self.chapa.escribir_pcie(registro, 1);
        }
    }

    /// Lo último que escribió el firmware en su consola.
    fn consola(&self) -> String {
        let consola = self.chapa.leer(self.compartida.en.wrapping_add(20));
        let base = self.chapa.leer(consola.wrapping_add(8));
        let medida = self.chapa.leer(consola.wrapping_add(12));
        if consola == 0 || medida == 0 || medida > 0x1_0000 {
            return String::new();
        }
        let escrito = self.chapa.leer(consola.wrapping_add(16)) % medida;
        let cuantos = medida.min(1024);
        let mut texto = Vec::new();
        for i in 0..cuantos {
            let en = base.wrapping_add((escrito + medida - cuantos + i) % medida) as usize;
            if en >= self.chapa.memoria.largo() {
                return String::new();
            }
            let b = self.chapa.memoria.leer8(en);
            if b != 0 && b != b'\r' {
                texto.push(b);
            }
        }
        String::from_utf8_lossy(&texto).to_string()
    }

    fn al_chip(&mut self, datos: u32) -> Result<(), Fallo> {
        if self.compartida.marcas & VERSION >= 6 && self.compartida.marcas & BUZON_POR_REGISTRO == 0 {
            let anillos = self.anillos.as_mut().ok_or_else(|| Fallo::nuevo(Causa::Ausente, "el firmware no está cargado"))?;
            return anillos.buzon_al_chip(&self.chapa, datos);
        }
        let en = self.compartida.al_chip;
        if !espera::hasta(1_000_000, || self.chapa.leer(en) == 0) {
            return Err(Fallo::plazo("el buzón hacia el chip en vaciarse"));
        }
        self.chapa.escribir(en, datos);
        let veces = if self.rev_pcie() <= 13 { 2 } else { 1 };
        for _ in 0..veces {
            self.chapa.aparato.config_escribir(CFG_TIMBRE, 4, 1).map_err(|e| Fallo::sistema("tocar el buzón del chip", e))?;
        }
        Ok(())
    }

    fn atender_buzon(&mut self, salida: &mut Recogido) {
        let en = self.compartida.del_chip;
        let mut datos = if en != 0 { self.chapa.leer(en) } else { 0 };
        if datos != 0 {
            self.chapa.escribir(en, 0);
        }
        if let Some(a) = &mut self.anillos {
            datos |= core::mem::take(&mut a.buzon);
        }
        if datos & PIDE_DORMIR != 0
            && let Err(f) = self.al_chip(CONCEDER_DORMIR)
        {
            salida.notas.push(f.texto);
        }
        if datos & D3_CONFIRMADO != 0 {
            self.d3_confirmado = true;
        }
        if datos & FIRMWARE_DETENIDO != 0 && !self.detenido {
            self.detenido = true;
            salida.caido = Some(format!("el firmware se detuvo\n{}", self.consola()));
        }
    }

    /// Recoge de los anillos y del buzón.
    fn recorrer(&mut self, salida: &mut Recogido) {
        if let Some(a) = &mut self.anillos
            && !self.detenido
            && let Err(f) = a.atender(&self.chapa, salida)
        {
            self.detenido = true;
            salida.caido = Some(format!("{}\n{}", f.texto, self.consola()));
        }
        self.atender_buzon(salida);
    }

    fn soltar(&mut self) {
        self.callar();
        // Sin bus maestro el chip no puede escribir en lo que se va a liberar.
        let _ = self.chapa.aparato.bus_maestro(false);
        self.anillos = None;
        self.rasguno = None;
        self.chapa.indices = None;
        self.pendiente = Recogido::default();
    }
}

impl Transporte for Pcie {
    fn orden(&mut self, interfaz: u8, orden: u32, _escribir: bool, datos: &[u8], respuesta: usize) -> Result<Vec<u8>, Fallo> {
        if self.detenido {
            return Err(Fallo::nuevo(Causa::Ausente, "el firmware está detenido"));
        }
        let anillos = self.anillos.as_mut().ok_or_else(|| Fallo::nuevo(Causa::Ausente, "el firmware no está cargado"))?;
        let r = anillos.orden(&self.chapa, interfaz, orden, datos, respuesta, &mut self.pendiente);
        if !self.pendiente.vacio() {
            let _ = self.avisos.avisar(AVISO_PENDIENTE, [0; 4]);
        }
        r
    }

    fn transmitir(&mut self, interfaz: u8, trama: &[u8], prioridad: u8, marca: u32) -> Result<(), ErrorTx> {
        match &mut self.anillos {
            Some(a) if !self.detenido => a.transmitir(&self.chapa, interfaz, trama, prioridad, marca),
            _ => Err(ErrorTx::Ausente),
        }
    }

    fn atender(&mut self, numero: u32, _id: u64, salida: &mut Recogido) {
        salida.juntar(core::mem::take(&mut self.pendiente));
        if numero == AVISO_PENDIENTE {
            self.recorrer(salida);
            return;
        }
        self.callar();
        let causas = self.chapa.pcie(self.chapa.mapa.buzon);
        if causas != 0 && causas != u32::MAX {
            self.chapa.escribir_pcie(self.chapa.mapa.buzon, causas);
        }
        self.recorrer(salida);
        self.habilitar();
        if let Err(f) = self.irq.confirmar(0) {
            salida.notas.push(f.texto);
        }
    }

    fn revisar(&mut self, salida: &mut Recogido) {
        salida.juntar(core::mem::take(&mut self.pendiente));
        if !self.ausente() {
            self.recorrer(salida);
        }
    }

    fn sondear(&mut self, salida: &mut Recogido) {
        self.revisar(salida);
    }

    fn modo_punto(&mut self, interfaz: u8, si: bool) {
        if let Some(a) = &mut self.anillos {
            a.modo_punto(interfaz, si);
        }
    }

    fn soltar_destinos(&mut self, interfaz: Option<u8>) {
        if let Some(a) = &mut self.anillos {
            a.soltar_flujos(&self.chapa, interfaz);
        }
    }

    fn da_monitor(&self) -> bool {
        true
    }

    fn clm(&mut self) -> Option<(String, Vec<u8>)> {
        firmware::si_esta(&self.firmware, self.base, ".clm_blob")
    }

    fn reiniciar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        self.soltar();
        self.chapa.aparato.bus_maestro(true).map_err(|e| Fallo::sistema("activar el bus maestro", e))?;
        self.cargar(diario)
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        self.d3_confirmado = false;
        if let Err(f) = self.al_chip(INFORMAR_D3) {
            notas.push(f.texto);
        } else {
            let mut recogido = Recogido::default();
            let bien = espera::hasta(2_000_000, || {
                self.recorrer(&mut recogido);
                self.d3_confirmado
            });
            if !bien {
                notas.push("el firmware no confirmó que se suspende".to_string());
            }
            self.pendiente.juntar(recogido);
        }
        self.callar();
        notas
    }

    fn reanudar(&mut self, diario: &mut Diario) -> Result<bool, Fallo> {
        self.chapa.ventana.set(u32::MAX);
        let mascara = self.chapa.pcie(self.chapa.mapa.mascara_int);
        if mascara != 0 && mascara != u32::MAX && !self.detenido {
            if let Err(f) = self.al_chip(INFORMAR_D0) {
                diario.anotar(f.texto);
            } else {
                self.habilitar();
                self.listo();
                return Ok(false);
            }
        }
        self.reiniciar(diario)?;
        Ok(true)
    }

    fn ausente(&self) -> bool {
        self.chapa.aparato.config_leer(0, 4).map_or(true, |v| v as u32 == u32::MAX)
    }

    fn describir(&self) -> String {
        let (flujos, en_vuelo) = self.anillos.as_ref().map_or((0, 0), Msgbuf::estado);
        format!(
            "Broadcom PCIe: {} rev {}, {} KiB de memoria, protocolo v{}\ninterrupción {}, {flujos} anillos de envío, {en_vuelo} tramas en el chip",
            self.chip.nombre(),
            self.chip.rev,
            self.chip.ramsize / 1024,
            self.compartida.marcas & VERSION,
            self.irq.nombre(),
        )
    }
}

impl Drop for Pcie {
    fn drop(&mut self) {
        self.soltar();
        // El firmware deja de correr.
        let _ = self.reiniciar_chip();
    }
}
