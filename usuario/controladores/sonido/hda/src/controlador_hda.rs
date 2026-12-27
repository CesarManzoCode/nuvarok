//! Un controlador Intel HD Audio: reinicio, CORB y RIRB por DMA, interrupción
//! y envío de verbos a los códecs.
//!
//! Todo el DMA del controlador va por el dominio DMA que el núcleo arma con la
//! IOMMU para este aparato. Los comandos (CORB) y las respuestas (RIRB) usan
//! una página propia; el audio de cada flujo, su propia memoria (ver `flujo`).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use codec_hda::hardware;
use codec_hda::verbos::{P_VENDEDOR, V_PARAMETRO};
use controlador::{Avisos, Con, Fallo};
use nv::interfaz::{ModoInterrupcion, mapeo};
use nv::manija::Interrupcion;
use nv::tiempo::{Duracion, Instante};
use nv::{Aparato, DominioDma};

use crate::memoria_dma::{Dma, Mapa};
use crate::rarezas::{self, Rarezas};
use crate::registros::*;

/// Desplazamientos de CORB y RIRB en la página general.
const CORB_EN_PAGINA: usize = 0;
const RIRB_EN_PAGINA: usize = 1024;
/// Cuánto se espera la respuesta a un verbo.
const PLAZO_VERBO_US: u64 = 5_000;
/// Cuánto se espera a que aparezca algún códec tras el reinicio.
const PLAZO_CODECS_MS: u64 = 150;

/// El aviso de su interrupción.
pub const AVISO_IRQ: u32 = 0;

/// La interrupción de un controlador y cómo se consiguió.
pub struct Irq {
    pub interrupcion: Interrupcion,
    pub modo: ModoInterrupcion,
    pub disparos: u64,
}

/// Lo que dejó una atención de interrupción.
#[derive(Debug, Default)]
pub struct Atencion {
    pub intsts: u32,
    /// Bit n = el flujo n pidió atención (fragmento completo, error).
    pub flujos: u32,
    /// Bit n = el flujo n tuvo un error de FIFO o de descriptor.
    pub flujos_con_error: u32,
    /// Códecs que aparecieron o cambiaron (STATESTS).
    pub codecs: u16,
    pub errores: Vec<String>,
}

pub struct Controlador {
    /// Nombre estable del administrador (`multimedia0`…).
    pub nombre: String,
    pub fabricante: u16,
    pub dispositivo: u16,
    rarezas: Rarezas,
    avisos: Avisos,
    pub aparato: Aparato,
    pub(crate) regs: Mapa,
    pub(crate) dominio: DominioDma,
    general: Dma,
    pub gcap: u16,
    pub version: (u8, u8),
    pub iss: usize,
    pub oss: usize,
    pub bss: usize,
    pub dma64: bool,
    pub bytes_registros: u64,
    corb_entradas: usize,
    rirb_entradas: usize,
    rirb_ultimo: usize,
    /// Los verbos van por los registros de comando inmediato (el CORB no respondió).
    pub inmediato: bool,
    /// Códecs presentes tras el reinicio (STATESTS).
    pub codecs: u16,
    /// A quién se le entregan las respuestas no solicitadas de cada códec:
    /// (dirección, avisos, número del aviso).
    oyentes: Vec<(u8, Avisos, u32)>,
    pub irq: Option<Irq>,
    /// Qué se intentó con la interrupción y qué dijo cada intento.
    pub notas: Vec<String>,
    pub(crate) mascara_flujos: u32,
    pub interrupciones: u64,
    pub verbos: u64,
    pub verbos_sin_respuesta: u64,
    /// El servicio oye los eventos de energía: si el controlador pierde su
    /// configuración (dormir, hibernar) sabe que `REANUDADO` va a llegar y lo
    /// espera en lugar de dar el flujo por averiado.
    pub oye_energia: bool,
}

impl Controlador {
    /// Toma el controlador: registros, dominio DMA, reinicio, CORB y RIRB, y
    /// la mejor interrupción que haya (MSI, línea o, si ninguna, sondeo).
    pub fn abrir(aparato: Aparato, nombre: &str, ids: (u16, u16), avisos: Avisos) -> Result<Controlador, Fallo> {
        let (memoria, tamano) = aparato.bar(0).con("AparatoBar(0)")?;
        let memoria = memoria.ok_or_else(|| hardware("el BAR 0 del controlador es de puertos de E/S, no de memoria"))?;
        if tamano < 0x440 {
            return Err(hardware(format!("el BAR 0 mide {:#x} bytes y los descriptores de flujo llegan a 0x440", tamano)));
        }
        let largo = (tamano as usize).min(LARGO_REGISTROS);
        let regs = Mapa::nuevo(memoria, largo, mapeo::LEER | mapeo::ESCRIBIR).con("EspacioMapear(BAR 0)")?;
        let dominio = aparato.dominio_dma().con("AparatoDominioDma")?;
        let general = Dma::nueva(&dominio, 4096, "CORB y RIRB")?;
        aparato.bus_maestro(true).con("AparatoBusMaestro(true)")?;

        let gcap = regs.leer16(GCAP);
        let rarezas = rarezas::de(ids.0, ids.1);
        let mut c = Controlador {
            nombre: String::from(nombre),
            fabricante: ids.0,
            dispositivo: ids.1,
            rarezas,
            avisos,
            aparato,
            regs,
            dominio,
            general,
            gcap,
            version: (0, 0),
            iss: ((gcap >> 8) & 0xf) as usize,
            oss: ((gcap >> 12) & 0xf) as usize,
            bss: ((gcap >> 3) & 0x1f) as usize,
            dma64: gcap & 1 != 0 && !rarezas.sin_dma64,
            bytes_registros: tamano,
            corb_entradas: 0,
            rirb_entradas: 0,
            rirb_ultimo: 0,
            inmediato: false,
            codecs: 0,
            oyentes: Vec::new(),
            irq: None,
            notas: Vec::new(),
            mascara_flujos: 0,
            interrupciones: 0,
            verbos: 0,
            verbos_sin_respuesta: 0,
            oye_energia: false,
        };
        if c.oss == 0 && c.bss == 0 {
            return Err(hardware(format!("GCAP = {:#06x}: el controlador no tiene flujos de salida ni bidireccionales", gcap)));
        }
        if rarezas.sin_dma64 {
            c.notas.push(String::from("rareza de este controlador: no hace DMA de 64 bits aunque GCAP lo diga"));
        }
        c.clase_de_trafico();
        c.reiniciar().map_err(|f| f.en("reinicio (CRST)"))?;
        c.version = (c.regs.leer8(VMAJ), c.regs.leer8(VMIN));
        c.armar_corb_rirb().map_err(|f| f.en("CORB y RIRB"))?;
        c.armar_interrupcion();
        Ok(c)
    }

    /// En Intel el audio va por la clase de tráfico 0. Es configuración PCI: se
    /// repite al volver a tomarlo.
    fn clase_de_trafico(&mut self) {
        if !self.rarezas.tc0 {
            return;
        }
        let r = self
            .aparato
            .config_leer(PCI_TCSEL, 1)
            .and_then(|v| if v & 0x07 == 0 { Ok(()) } else { self.aparato.config_escribir(PCI_TCSEL, 1, v & 0xf8) });
        if let Err(e) = r {
            self.notas.push(format!("no se pudo dejar TCSEL en la clase de tráfico 0: {:?} ({})", e, e.nombre()));
        }
    }

    // --- Registros ----------------------------------------------------------------------------

    pub fn r8(&self, d: usize) -> u8 {
        self.regs.leer8(d)
    }
    pub fn r16(&self, d: usize) -> u16 {
        self.regs.leer16(d)
    }
    pub fn r32(&self, d: usize) -> u32 {
        self.regs.leer32(d)
    }
    pub fn w8(&self, d: usize, v: u8) {
        self.regs.escribir8(d, v)
    }
    pub fn w16(&self, d: usize, v: u16) {
        self.regs.escribir16(d, v)
    }
    pub fn w32(&self, d: usize, v: u32) {
        self.regs.escribir32(d, v)
    }

    /// Descriptor del flujo `n` (los de entrada primero, después los de salida).
    pub fn sd(&self, n: usize) -> usize {
        SD_BASE + n * SD_TAMANO
    }

    /// Espera a que `condicion` sea cierta, hasta `limite_us` microsegundos.
    pub fn esperar(&self, limite_us: u64, mut condicion: impl FnMut(&Controlador) -> bool) -> bool {
        let fin = Instante::ahora().mas(Duracion::desde_us(limite_us));
        loop {
            if condicion(self) {
                return true;
            }
            if fin.vencido() {
                return false;
            }
            nv::hilo::dormir(Duracion::desde_us(20));
        }
    }

    // --- Reinicio --------------------------------------------------------------------------------

    fn reiniciar(&mut self) -> Result<(), Fallo> {
        self.w8(CORBCTL, 0);
        self.w8(RIRBCTL, 0);
        self.w32(INTCTL, 0);
        self.w32(GCTL, 0);
        if !self.esperar(20_000, |c| c.r32(GCTL) & gctl::CRST == 0) {
            return Err(hardware(format!("GCTL = {:#x} después de escribir CRST = 0: no entra en reinicio en 20 ms", self.r32(GCTL))));
        }
        nv::hilo::dormir(Duracion::desde_us(300));
        self.w32(GCTL, gctl::CRST);
        if !self.esperar(20_000, |c| c.r32(GCTL) & gctl::CRST != 0) {
            return Err(hardware(format!("GCTL = {:#x} después de escribir CRST = 1: no sale del reinicio en 20 ms", self.r32(GCTL))));
        }
        // Los códecs avisan en STATESTS pasados 521 µs; algunos tardan mucho más.
        nv::hilo::dormir(Duracion::desde_us(1000));
        let fin = Instante::ahora().mas(Duracion::desde_ms(PLAZO_CODECS_MS));
        loop {
            self.codecs = self.r16(STATESTS) & 0x7fff;
            if self.codecs != 0 || fin.vencido() {
                break;
            }
            nv::hilo::dormir(Duracion::desde_ms(1));
        }
        self.w16(STATESTS, 0x7fff);
        self.w32(GCTL, gctl::CRST | gctl::UNSOL);
        Ok(())
    }

    // --- CORB y RIRB -----------------------------------------------------------------------------

    fn elegir_tamano(capacidad: u8) -> Option<(u8, usize)> {
        // Bits 7:4 del registro de tamaño: 4 = 2 entradas, 5 = 16, 6 = 256.
        if capacidad & 0x40 != 0 {
            Some((2, 256))
        } else if capacidad & 0x20 != 0 {
            Some((1, 16))
        } else if capacidad & 0x10 != 0 {
            Some((0, 2))
        } else {
            None
        }
    }

    fn armar_corb_rirb(&mut self) -> Result<(), Fallo> {
        let base_corb = self.general.bus() + CORB_EN_PAGINA as u64;
        let base_rirb = self.general.bus() + RIRB_EN_PAGINA as u64;
        if !self.dma64 && (base_corb >> 32 != 0 || base_rirb >> 32 != 0) {
            return Err(hardware(format!(
                "GCAP dice que el controlador no hace DMA de 64 bits y la memoria quedó en la dirección de bus {:#x}",
                base_corb
            )));
        }
        // CORB
        self.w8(CORBCTL, 0);
        self.esperar(10_000, |c| c.r8(CORBCTL) & corbctl::RUN == 0);
        let (codigo, entradas) = Self::elegir_tamano(self.r8(CORBSIZE))
            .ok_or_else(|| hardware(format!("CORBSIZE = {:#04x}: no declara ningún tamaño", self.r8(CORBSIZE))))?;
        self.w8(CORBSIZE, (self.r8(CORBSIZE) & 0xfc) | codigo);
        self.corb_entradas = entradas;
        self.w32(CORBLBASE, base_corb as u32);
        self.w32(CORBUBASE, (base_corb >> 32) as u32);
        self.w16(CORBRP, CORBRP_RESET);
        if !self.esperar(10_000, |c| c.r16(CORBRP) & CORBRP_RESET != 0) {
            self.notas.push(format!("CORBRP no mostró el bit de reinicio (valor {:#06x}); se sigue", self.r16(CORBRP)));
        }
        self.w16(CORBRP, 0);
        if !self.esperar(10_000, |c| c.r16(CORBRP) & CORBRP_RESET == 0) {
            return Err(hardware(format!("CORBRP = {:#06x}: el bit de reinicio no se apaga en 10 ms", self.r16(CORBRP))));
        }
        self.w16(CORBWP, 0);
        self.general.poner_cero(CORB_EN_PAGINA, entradas * 4);
        // RIRB
        let (codigo, entradas) = Self::elegir_tamano(self.r8(RIRBSIZE))
            .ok_or_else(|| hardware(format!("RIRBSIZE = {:#04x}: no declara ningún tamaño", self.r8(RIRBSIZE))))?;
        self.w8(RIRBSIZE, (self.r8(RIRBSIZE) & 0xfc) | codigo);
        self.rirb_entradas = entradas;
        self.general.poner_cero(RIRB_EN_PAGINA, entradas * 8);
        self.w32(RIRBLBASE, base_rirb as u32);
        self.w32(RIRBUBASE, (base_rirb >> 32) as u32);
        self.w16(RIRBWP, RIRBWP_RESET);
        self.w16(RINTCNT, 1);
        self.rirb_ultimo = 0;
        self.w8(RIRBSTS, rirbsts::RINTFL | rirbsts::OIS);
        self.w8(CORBSTS, 1);
        self.w8(RIRBCTL, rirbctl::DMA | rirbctl::OIC);
        self.w8(CORBCTL, corbctl::RUN);
        if !self.esperar(10_000, |c| c.r8(CORBCTL) & corbctl::RUN != 0) {
            return Err(hardware(format!("CORBCTL = {:#04x}: CORBRUN no queda encendido", self.r8(CORBCTL))));
        }
        Ok(())
    }

    /// Prueba que los verbos lleguen y vuelvan; si por el CORB no, prueba los
    /// registros de comando inmediato y deja anotado cuál sirve.
    pub fn probar_comandos(&mut self) {
        let Some(codec) = (0..15u8).find(|c| self.codecs & (1 << c) != 0) else { return };
        let por_corb = self.verbo(codec, 0, V_PARAMETRO << 8 | P_VENDEDOR);
        match por_corb {
            Ok(v) if v != 0 => return,
            Ok(v) => self.notas.push(format!("el CORB devolvió 0 al pedir el vendedor del códec {} ({:#x}); se prueba el comando inmediato", codec, v)),
            Err(f) => self.notas.push(format!("el CORB no respondió: {}; se prueba el comando inmediato", f)),
        }
        self.inmediato = true;
        match self.verbo(codec, 0, V_PARAMETRO << 8 | P_VENDEDOR) {
            Ok(v) if v != 0 => self.notas.push(format!("el comando inmediato sí responde (vendedor {:#010x}): los verbos van por ICOI/ICII", v)),
            otro => {
                self.inmediato = false;
                self.notas.push(format!("el comando inmediato tampoco responde ({:?}); se vuelve al CORB", otro.map_err(|f| f.texto)));
            }
        }
    }

    // --- Reanudar -----------------------------------------------------------------------------

    /// Dice qué falta si el controlador ya no tiene lo que se le programó para
    /// los verbos: fuera de reinicio (`GCTL.CRST`) y con el CORB y el RIRB en
    /// la memoria de DMA propia. Solo lee. Un reinicio del firmware (dormir,
    /// hibernar) o del propio controlador lo borra.
    pub fn config_perdida(&self) -> Option<String> {
        let g = self.r32(GCTL);
        if g == u32::MAX {
            return Some(String::from("el BAR 0 no responde (GCTL = 0xffffffff)"));
        }
        if g & gctl::CRST == 0 {
            return Some(format!("GCTL.CRST apagado (GCTL = {:#010x}): el controlador está en reinicio", g));
        }
        let corb = (u64::from(self.r32(CORBUBASE)) << 32) | u64::from(self.r32(CORBLBASE));
        let rirb = (u64::from(self.r32(RIRBUBASE)) << 32) | u64::from(self.r32(RIRBLBASE));
        let (corb_mio, rirb_mio) = (self.general.bus() + CORB_EN_PAGINA as u64, self.general.bus() + RIRB_EN_PAGINA as u64);
        if corb != corb_mio || rirb != rirb_mio {
            return Some(format!(
                "CORB en {:#x} (era {:#x}), RIRB en {:#x} (era {:#x})",
                corb, corb_mio, rirb, rirb_mio
            ));
        }
        None
    }

    /// Lo de `config_perdida` y, además, que sigan encendidos el CORB, el RIRB
    /// y las interrupciones. `None` si el controlador conserva todo lo que se
    /// le programó.
    pub fn razon_para_retomar(&self) -> Option<String> {
        if let Some(r) = self.config_perdida() {
            return Some(r);
        }
        let (corb, rirb, int) = (self.r8(CORBCTL), self.r8(RIRBCTL), self.r32(INTCTL));
        if corb & corbctl::RUN == 0 || rirb & rirbctl::DMA == 0 || int & intctl::GIE == 0 {
            return Some(format!("CORBCTL = {:#04x}, RIRBCTL = {:#04x}, INTCTL = {:#010x}: el CORB, el RIRB o las interrupciones están apagados", corb, rirb, int));
        }
        None
    }

    /// Vuelve a tomar el controlador tras perder su configuración: bus
    /// maestro, reinicio (CRST), CORB y RIRB en la memoria de DMA que ya tenía
    /// fijada, interrupción nueva y prueba de los verbos. Los códecs que
    /// había deben volver a responder. No enciende las interrupciones del
    /// controlador (`habilitar_interrupciones`): quien lo llama lo hace
    /// cuando repuso lo demás.
    pub fn retomar(&mut self) -> Result<(), Fallo> {
        self.acotar_notas();
        self.aparato.bus_maestro(true).con("AparatoBusMaestro(true)")?;
        self.irq = None;
        let antes = self.codecs;
        self.clase_de_trafico();
        self.reiniciar().map_err(|f| f.en("reinicio (CRST)"))?;
        self.mascara_flujos = 0;
        self.armar_corb_rirb().map_err(|f| f.en("CORB y RIRB"))?;
        self.armar_interrupcion();
        let perdidos = antes & !self.codecs;
        if perdidos != 0 {
            return Err(hardware(format!(
                "tras reiniciar, los códecs {:#06x} ya no aparecen en STATESTS ({:#06x}; antes {:#06x})",
                perdidos, self.codecs, antes
            )));
        }
        self.probar_comandos();
        Ok(())
    }

    /// Pide otra interrupción (la del aparato se perdió con el reinicio de su
    /// configuración PCI) sin tocar lo demás.
    pub fn renovar_interrupcion(&mut self) {
        self.acotar_notas();
        self.irq = None;
        self.armar_interrupcion();
    }

    /// Las notas de arranque no crecen sin límite con cada reanudación.
    fn acotar_notas(&mut self) {
        if self.notas.len() > 64 {
            let sobran = self.notas.len() - 48;
            self.notas.drain(..sobran);
        }
    }

    // --- Interrupción -----------------------------------------------------------------------------

    fn armar_interrupcion(&mut self) {
        for (modo, nombre) in [(ModoInterrupcion::Msi, "MSI"), (ModoInterrupcion::Linea, "INTx")] {
            if modo == ModoInterrupcion::Msi && self.rarezas.sin_msi {
                self.notas.push(String::from("MSI: este controlador no las entrega; no se pide"));
                continue;
            }
            let capacidad = match self.aparato.capacidad_interrupciones(modo) {
                Ok(n) => n,
                Err(e) => {
                    self.notas.push(format!("{}: AparatoCapacidadInterrupciones falló: {:?} ({})", nombre, e, e.nombre()));
                    continue;
                }
            };
            if capacidad == 0 {
                self.notas.push(format!("{}: el aparato no ofrece vectores", nombre));
                continue;
            }
            match self.aparato.interrupcion(modo, 0) {
                Ok(i) => match self.avisos.vincular(AVISO_IRQ, &i) {
                    Ok(()) => {
                        self.notas.push(format!("{}: vector 0 de {} vinculado al puerto del servicio", nombre, capacidad));
                        self.irq = Some(Irq { interrupcion: i, modo, disparos: 0 });
                        return;
                    }
                    Err(f) => self.notas.push(format!("{}: {}", nombre, f)),
                },
                Err(e) => self.notas.push(format!("{}: AparatoInterrupcion falló: {:?} ({})", nombre, e, e.nombre())),
            }
        }
        self.notas.push(String::from("sin interrupción: el servicio sondea INTSTS cada 100 ms mientras haya algo que atender"));
    }

    /// Apaga el bus maestro: el aparato ya no puede escribir en memoria.
    pub fn apagar_bus(&mut self) {
        if let Err(e) = self.aparato.bus_maestro(false) {
            nv::eprintln!("{}: AparatoBusMaestro(false): {:?} ({})", self.nombre, e, e.nombre());
        }
    }

    pub fn nombre_irq(&self) -> &'static str {
        match &self.irq {
            Some(Irq { modo: ModoInterrupcion::Msi, .. }) => "MSI",
            Some(Irq { modo: ModoInterrupcion::MsiX, .. }) => "MSI-X",
            Some(Irq { modo: ModoInterrupcion::Linea, .. }) => "INTx",
            None => "sondeo",
        }
    }

    /// Enciende las interrupciones del controlador (global, de códecs y de los flujos abiertos).
    pub fn habilitar_interrupciones(&mut self) {
        self.w8(RIRBCTL, rirbctl::DMA | rirbctl::OIC | rirbctl::RINTCTL);
        self.w8(CORBCTL, corbctl::RUN | corbctl::CMEIE);
        self.w32(INTCTL, intctl::GIE | intctl::CIE | self.mascara_flujos);
    }

    pub fn fijar_mascara_flujos(&mut self, mascara: u32) {
        self.mascara_flujos = mascara;
        if self.r32(INTCTL) & intctl::GIE != 0 {
            self.w32(INTCTL, intctl::GIE | intctl::CIE | mascara);
        }
    }

    /// Atiende lo que el controlador tenga pendiente. Sirve para una
    /// interrupción y para sondear; no confirma la interrupción del núcleo.
    pub fn atender(&mut self) -> Atencion {
        let mut a = Atencion { intsts: self.r32(INTSTS), ..Atencion::default() };
        if a.intsts & intsts::CIS != 0 || self.r16(STATESTS) & 0x7fff != 0 {
            let st = self.r16(STATESTS) & 0x7fff;
            if st != 0 {
                self.w16(STATESTS, st);
                a.codecs = st;
            }
        }
        let corb = self.r8(CORBSTS);
        if corb & 1 != 0 {
            self.w8(CORBSTS, 1);
            a.errores.push(String::from("CORBSTS.CMEI: error de memoria al leer el CORB"));
        }
        let rirb = self.r8(RIRBSTS);
        if rirb != 0 {
            if rirb & rirbsts::OIS != 0 {
                a.errores.push(String::from("RIRBSTS.RIRBOIS: la cola de respuestas se desbordó"));
            }
            self.w8(RIRBSTS, rirb & (rirbsts::RINTFL | rirbsts::OIS));
            self.recoger_respuestas();
        }
        let flujos = a.intsts & intsts::FLUJOS;
        for n in 0..(self.iss + self.oss + self.bss) {
            if flujos & (1 << n) == 0 {
                continue;
            }
            let estado = self.r8(self.sd(n) + SD_STS);
            self.w8(self.sd(n) + SD_STS, estado & (sdsts::BCIS | sdsts::FIFOE | sdsts::DESE));
            a.flujos |= 1 << n;
            if estado & (sdsts::FIFOE | sdsts::DESE) != 0 {
                a.flujos_con_error |= 1 << n;
                a.errores.push(format!(
                    "flujo {}: SDSTS = {:#04x}{}{}",
                    n,
                    estado,
                    if estado & sdsts::FIFOE != 0 { " (error de FIFO)" } else { "" },
                    if estado & sdsts::DESE != 0 { " (error de descriptor)" } else { "" }
                ));
            }
        }
        a
    }

    // --- Verbos ----------------------------------------------------------------------------------

    /// Lee las respuestas nuevas del RIRB; las no solicitadas van a su cola.
    /// Devuelve la última solicitada que haya visto.
    fn recoger_respuestas(&mut self) -> Option<u32> {
        let mut solicitada = None;
        let escritura = (self.r16(RIRBWP) as usize) & 0xff;
        let mut vueltas = 0;
        while self.rirb_ultimo != escritura % self.rirb_entradas && vueltas < self.rirb_entradas {
            self.rirb_ultimo = (self.rirb_ultimo + 1) % self.rirb_entradas;
            vueltas += 1;
            let mut bytes = [0u8; 8];
            self.general.leer(RIRB_EN_PAGINA + self.rirb_ultimo * 8, &mut bytes);
            let respuesta = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            let extendida = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
            if extendida & 0x10 != 0 {
                self.entregar((extendida & 0xf) as u8, respuesta);
            } else {
                solicitada = Some(respuesta);
            }
        }
        solicitada
    }

    /// Una respuesta no solicitada va a quien oye a ese códec.
    fn entregar(&mut self, codec: u8, respuesta: u32) {
        for (d, avisos, numero) in &self.oyentes {
            if *d == codec
                && let Err(f) = avisos.avisar(*numero, [u64::from(respuesta), 0, 0, 0])
            {
                if self.notas.len() < 64 {
                    self.notas.push(format!("no se pudo entregar el aviso del códec {}: {}", codec, f));
                }
            }
        }
    }

    /// Las respuestas no solicitadas del códec `codec` llegan como el aviso
    /// `numero` de `avisos`, en `datos[0]`.
    pub fn oir(&mut self, codec: u8, avisos: Avisos, numero: u32) {
        self.oyentes.retain(|(d, _, _)| *d != codec);
        self.oyentes.push((codec, avisos, numero));
    }

    /// Envía un verbo (con su dato, 20 bits) al nodo `nid` del códec y espera la respuesta.
    pub fn verbo(&mut self, codec: u8, nid: u16, verbo: u32) -> Result<u32, Fallo> {
        self.verbos += 1;
        let orden = (u32::from(codec) << 28) | (u32::from(nid & 0xff) << 20) | (verbo & 0xf_ffff);
        let resultado = if self.inmediato { self.verbo_inmediato(orden) } else { self.verbo_corb(orden) };
        if resultado.is_err() {
            self.verbos_sin_respuesta += 1;
        }
        resultado.map_err(|f| f.en(&format!("verbo {:#07x} al nodo {:#04x} del códec {}", verbo & 0xf_ffff, nid, codec)))
    }

    /// Verbo de 12 bits con dato de 8.
    pub fn v12(&mut self, codec: u8, nid: u16, id: u32, dato: u32) -> Result<u32, Fallo> {
        self.verbo(codec, nid, (id << 8) | (dato & 0xff))
    }

    /// Verbo de 4 bits con dato de 16.
    pub fn v4(&mut self, codec: u8, nid: u16, id: u32, dato: u32) -> Result<u32, Fallo> {
        self.verbo(codec, nid, (id << 16) | (dato & 0xffff))
    }

    /// Pide un parámetro.
    pub fn parametro(&mut self, codec: u8, nid: u16, parametro: u32) -> Result<u32, Fallo> {
        self.v12(codec, nid, V_PARAMETRO, parametro)
    }

    fn verbo_corb(&mut self, orden: u32) -> Result<u32, Fallo> {
        if let Some(p) = self.config_perdida() {
            return Err(hardware(format!("el controlador perdió su configuración antes del verbo ({}); falta que se vuelva a tomar al reanudar", p)));
        }
        let escritura = ((self.r16(CORBWP) as usize & 0xff) + 1) % self.corb_entradas;
        self.general.escribir(CORB_EN_PAGINA + escritura * 4, &orden.to_le_bytes());
        self.w16(CORBWP, escritura as u16);
        let fin = Instante::ahora().mas(Duracion::desde_us(PLAZO_VERBO_US));
        loop {
            // Un controlador reiniciado deja `RIRBWP` en 0: lo que hubiera en el
            // RIRB no es una respuesta a este verbo.
            if self.r32(GCTL) & gctl::CRST == 0 || self.r32(CORBLBASE) != self.general.bus() as u32 + CORB_EN_PAGINA as u32 {
                return Err(hardware(format!(
                    "el controlador perdió su configuración con el verbo en curso (GCTL = {:#010x}, CORBLBASE = {:#010x}): no se da por respondido",
                    self.r32(GCTL),
                    self.r32(CORBLBASE)
                )));
            }
            if let Some(r) = self.recoger_respuestas() {
                return Ok(r);
            }
            if fin.vencido() {
                return Err(hardware(format!(
                    "sin respuesta en {} µs (CORBWP {:#06x}, CORBRP {:#06x}, RIRBWP {:#06x}, CORBCTL {:#04x}, RIRBCTL {:#04x}, RIRBSTS {:#04x}, INTSTS {:#010x})",
                    PLAZO_VERBO_US,
                    self.r16(CORBWP),
                    self.r16(CORBRP),
                    self.r16(RIRBWP),
                    self.r8(CORBCTL),
                    self.r8(RIRBCTL),
                    self.r8(RIRBSTS),
                    self.r32(INTSTS)
                )));
            }
            core::hint::spin_loop();
        }
    }

    fn verbo_inmediato(&mut self, orden: u32) -> Result<u32, Fallo> {
        if !self.esperar(2_000, |c| c.r16(ICIS) & 1 == 0) {
            return Err(hardware(format!("ICIS = {:#06x}: el comando anterior no terminó", self.r16(ICIS))));
        }
        self.w16(ICIS, 0x2);
        self.w32(ICOI, orden);
        self.w16(ICIS, 0x1);
        if !self.esperar(PLAZO_VERBO_US, |c| c.r16(ICIS) & 0x3 == 0x2) {
            return Err(hardware(format!("ICIS = {:#06x} tras enviar el comando inmediato {:#010x}", self.r16(ICIS), orden)));
        }
        Ok(self.r32(ICII))
    }
}
