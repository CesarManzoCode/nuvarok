//! Controlador xHCI (USB 2 y USB 3) en modo usuario: el `AnfitrionUsb` que el
//! servicio trae dentro, porque de él depende arrancar desde una USB.
//!
//! Arma por DMA (con la IOMMU) el DCBAA, los scratchpads, el anillo de órdenes y
//! el anillo de eventos del interruptor 0 (interrupción MSI-X, MSI o INTx; sin
//! ninguna, se sondea). Los puntos isócronos usan el interruptor 1, si hay
//! vectores: así su caudal no retrasa a los demás.
//!
//! Aquí solo está el chip: ranuras, puntos, transferencias y puertos raíz. Qué
//! hay enchufado y quién lo atiende es de `crate::nucleo`.
//!
//! Las órdenes esperan su resultado sondeando el anillo de eventos
//! (`procesar_eventos`), que solo anota: lo que pasó sale por `tomar`.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{Ordering, fence};

use biblioteca as nv;
use controlador::familias::usb::{Suceso, Velocidad, VelocidadEnlace};
use controlador::pci::Dma;
use controlador::{Avisos, Firmware};
use nv::interfaz::{ModoInterrupcion, mapeo};
use nv::manija::Interrupcion;
use nv::tiempo::{Duracion, Instante};
use nv::{Aparato, Memoria};

use crate::dma::{Bloque, PAGINA, PoolDma};
use crate::error::{Causa, ConLugar, ErrorUsb, R};

pub mod anfitrion;
pub mod anillo;
mod aparatos;
pub mod chip;
mod puertos;
mod rarezas;
mod reanudar;
pub mod regs;
mod transferencias;

use anillo::{Anillo, AnilloEventos, Trb};
use aparatos::AparatoXhci;
use rarezas::{Rareza, Rarezas};
use regs::{cmd, crcr, hcc1, iman, portsc, sts, trb};

/// TRB de cada anillo de órdenes y de eventos.
const TRB_ANILLO_GRANDE: usize = 256;
/// Los del anillo de eventos de los puntos isócronos.
const TRB_EVENTOS_ISOCRONOS: usize = 1024;
/// Los avisos de sus dos interrupciones.
const AVISO_CERO: u32 = 0;
const AVISO_UNO: u32 = 1;
/// Cada cuánto se leen los registros de estado aunque no haya eventos ni
/// interrupción: así se nota un controlador que dejó de responder.
const REVISION_ESTADO: Duracion = Duracion::desde_ms(10);

/// Acceso a los registros mapeados del controlador.
pub struct Mmio {
    base: usize,
    largo: usize,
}

impl Mmio {
    pub fn leer32(&self, desplazamiento: usize) -> u32 {
        if desplazamiento + 4 > self.largo {
            return u32::MAX;
        }
        // SEGURIDAD: la dirección está dentro del BAR mapeado de este proceso y
        // alineada a 4 (los desplazamientos son múltiplos de 4); el acceso a
        // registros va siempre volátil.
        unsafe { core::ptr::read_volatile((self.base + desplazamiento) as *const u32) }
    }

    pub fn escribir32(&self, desplazamiento: usize, valor: u32) {
        if desplazamiento + 4 > self.largo {
            return;
        }
        // SEGURIDAD: igual que `leer32`.
        unsafe { core::ptr::write_volatile((self.base + desplazamiento) as *mut u32, valor) };
    }

    pub fn leer8(&self, desplazamiento: usize) -> u8 {
        if desplazamiento + 1 > self.largo {
            return u8::MAX;
        }
        // SEGURIDAD: igual que `leer32`, de un byte.
        unsafe { core::ptr::read_volatile((self.base + desplazamiento) as *const u8) }
    }

    pub fn leer16(&self, desplazamiento: usize) -> u16 {
        if desplazamiento + 2 > self.largo {
            return u16::MAX;
        }
        // SEGURIDAD: igual que `leer32`, alineada a 2.
        unsafe { core::ptr::read_volatile((self.base + desplazamiento) as *const u16) }
    }

    pub fn leer64(&self, desplazamiento: usize) -> u64 {
        u64::from(self.leer32(desplazamiento)) | (u64::from(self.leer32(desplazamiento + 4)) << 32)
    }

    /// Los registros de 64 bits se escriben en dos mitades, la baja primero.
    pub fn escribir64(&self, desplazamiento: usize, valor: u64) {
        self.escribir32(desplazamiento, valor as u32);
        self.escribir32(desplazamiento + 4, (valor >> 32) as u32);
    }
}

/// Un grupo de puertos de un protocolo (capacidad «Supported Protocol»).
#[derive(Clone, Debug, Default)]
pub struct Protocolo {
    pub mayor: u8,
    pub menor: u8,
    /// Primer puerto (se numeran desde 1) y cuántos.
    pub primer_puerto: u8,
    pub cantidad: u8,
    pub tipo_ranura: u8,
    /// Los bits 16..=27 que cada protocolo define a su manera.
    pub propios: u32,
    /// Velocidades definidas: (identificador, bits por segundo).
    pub velocidades: Vec<(u8, u64)>,
}

/// Un puerto raíz.
#[derive(Clone, Copy, Debug)]
pub struct Puerto {
    pub numero: u8,
    pub usb3: bool,
    pub protocolo: usize,
}

/// El interruptor de los puntos isócronos.
struct Segundo {
    eventos: AnilloEventos,
    /// `None` si no se pudo volver a pedir: se revisa con el otro.
    interrupcion: Option<Interrupcion>,
}

/// Resultado de una orden.
#[derive(Clone, Copy, Debug)]
pub struct ResultadoCmd {
    pub codigo: u8,
    pub ranura: u8,
    pub parametro: u32,
}

/// Un controlador xHCI.
pub struct Xhci {
    /// Nombre en el administrador de aparatos (`usb0`).
    nombre: String,
    aparato: Aparato,
    firmware: Firmware,
    avisos: Avisos,
    rarezas: Rarezas,
    mmio: Mmio,
    mapa_bar: (usize, usize),
    _bar: Memoria,
    pool: PoolDma,
    /// El mismo dominio, para la memoria que fija quien encola.
    dma: Dma,
    op: usize,
    rt: usize,
    db: usize,
    max_ranuras: u8,
    max_puertos: u8,
    max_interruptores: u32,
    hcc1: u32,
    hcc2: u32,
    ctx64: bool,
    version: u16,
    protocolos: Vec<Protocolo>,
    puertos: Vec<Puerto>,
    dcbaa: Bloque,
    scratch: Vec<Bloque>,
    cmd: Anillo,
    eventos: AnilloEventos,
    interrupcion: Option<Interrupcion>,
    modo_interrupcion: &'static str,
    segundo: Option<Segundo>,
    ranuras: Vec<Option<AparatoXhci>>,
    cmd_bus: u64,
    resultado_cmd: Option<ResultadoCmd>,
    sucesos: VecDeque<Suceso>,
    muerto: bool,
    en_marcha: bool,
    /// Una interrupción llegó desde la última vez que se atendió.
    interrupcion_pendiente: bool,
    /// Cuándo toca leer los registros de estado (`REVISION_ESTADO`).
    revisar_en: Instante,
}

/// Duerme `us` microsegundos.
pub fn pausa_us(us: u64) {
    nv::hilo::dormir_ns(us * 1_000);
}

/// Duerme `ms` milisegundos.
pub fn pausa_ms(ms: u64) {
    nv::hilo::dormir(Duracion::desde_ms(ms));
}

impl Xhci {
    /// Arma el controlador y lo deja corriendo, con un `Suceso::Puerto` por cada
    /// puerto conectado. `pci`: fabricante y aparato.
    pub fn iniciar(nombre: String, pci: (u16, u16), aparato: Aparato, avisos: Avisos, firmware: Firmware) -> R<Xhci> {
        // Antes que nada: un Renesas sin firmware ni siquiera contesta sus registros.
        let rarezas = Rarezas::de(pci.0, pci.1, 0x100);
        preparar_chip(&nombre, &aparato, &rarezas, &firmware)?;
        let (bar, tamano) = aparato.bar(0).en("AparatoBar(0)")?;
        let bar = bar.ok_or_else(|| ErrorUsb::nuevo("el BAR 0 no es de memoria", Causa::NoSoportado))?;
        let largo = (tamano as usize).next_multiple_of(PAGINA).clamp(PAGINA, 16 << 20);
        let base = nv::memoria::mapear(&bar, 0, largo, mapeo::LEER | mapeo::ESCRIBIR).en("EspacioMapear(BAR 0)")?;
        let mmio = Mmio { base, largo };

        let longitud = usize::from(mmio.leer8(regs::CAP_LONGITUD));
        let version = mmio.leer16(regs::CAP_VERSION);
        let hcs1 = mmio.leer32(regs::CAP_HCS1);
        let hcs2 = mmio.leer32(regs::CAP_HCS2);
        let hcc = mmio.leer32(regs::CAP_HCC1);
        let hcc2 = if longitud > regs::CAP_HCC2 { mmio.leer32(regs::CAP_HCC2) } else { 0 };
        if longitud < 0x10 || version == 0xffff || hcs1 == u32::MAX {
            return Err(ErrorUsb::nuevo(
                format!("registros de capacidad ilegibles (largo {:#x}, versión {:#06x}, HCSPARAMS1 {:#x})", longitud, version, hcs1),
                Causa::Muerto,
            ));
        }
        let rarezas = Rarezas::de(pci.0, pci.1, version);
        for causa in &rarezas.causas {
            crate::nota!("{}: particularidad: {}", nombre, causa);
        }
        let max_ranuras = (hcs1 & 0xff) as u8;
        let max_interruptores = (hcs1 >> 8) & 0x7ff;
        let max_puertos = (hcs1 >> 24) as u8;
        let scratchpads = (((hcs2 >> 21) & 0x1f) << 5 | ((hcs2 >> 27) & 0x1f)) as usize;
        let ctx64 = hcc & hcc1::CSZ != 0;
        let op = longitud;
        let db = (mmio.leer32(regs::CAP_DBOFF) & !3) as usize;
        let rt = (mmio.leer32(regs::CAP_RTSOFF) & !0x1f) as usize;
        let paginas = mmio.leer32(op + regs::OP_PAGINA);
        let tam_pagina = if paginas == 0 { PAGINA } else { 1usize << (12 + paginas.trailing_zeros()) };
        let protocolos = leer_protocolos(&mmio, ((hcc >> hcc1::XECP_DESPLAZAMIENTO) & 0xffff) as usize);
        let mut puertos = Vec::new();
        for (p, proto) in protocolos.iter().enumerate() {
            for k in 0..proto.cantidad {
                let numero = proto.primer_puerto.saturating_add(k);
                if numero >= 1 && numero <= max_puertos {
                    puertos.push(Puerto { numero, usb3: proto.mayor >= 3, protocolo: p });
                }
            }
        }
        if puertos.is_empty() {
            for numero in 1..=max_puertos {
                puertos.push(Puerto { numero, usb3: false, protocolo: usize::MAX });
            }
        }
        puertos.sort_by_key(|p| p.numero);
        crate::nota!(
            "{}: xHCI {:x}.{:02x} en {:04x}:{:04x}; {} puertos, {} ranuras, {} scratchpads, contextos de {} bytes, página de {} bytes, {} protocolos",
            nombre,
            version >> 8,
            version & 0xff,
            pci.0,
            pci.1,
            max_puertos,
            max_ranuras,
            scratchpads,
            if ctx64 { 64 } else { 32 },
            tam_pagina,
            protocolos.len()
        );
        for p in &protocolos {
            crate::nota!(
                "{}: protocolo USB {}.{:x} en los puertos {}..{} (tipo de ranura {}, {} velocidades propias)",
                nombre,
                p.mayor,
                p.menor,
                p.primer_puerto,
                u16::from(p.primer_puerto) + u16::from(p.cantidad).saturating_sub(1),
                p.tipo_ranura,
                p.velocidades.len()
            );
        }

        let dominio = aparato.dominio_dma().en("AparatoDominioDma")?;
        let bits = rarezas.bits_dma(if hcc & hcc1::AC64 != 0 { 64 } else { 32 });
        let mut pool = PoolDma::nuevo(dominio, bits)?;
        if rarezas.tiene(Rareza::LeeDeMas) {
            pool.apartar_final();
        }
        let dma = Dma::nuevo(&aparato, bits).map_err(|f| ErrorUsb::nuevo("dominio DMA", Causa::Anfitrion(f)))?;
        let dcbaa = pool.reservar(PAGINA, PAGINA).map_err(|e| e.en("DCBAA"))?;
        let mut scratch = Vec::new();
        if scratchpads > 0 {
            let tabla = pool.reservar(scratchpads * 8, PAGINA).map_err(|e| e.en("tabla de scratchpads"))?;
            for i in 0..scratchpads {
                let pagina = pool.reservar(tam_pagina, tam_pagina).map_err(|e| e.en(&format!("scratchpad {}", i)))?;
                tabla.escribir64(i * 8, pagina.bus);
                scratch.push(pagina);
            }
            dcbaa.escribir64(0, tabla.bus);
            scratch.push(tabla);
        }
        let cmd_anillo = Anillo::nuevo(&mut pool, TRB_ANILLO_GRANDE).map_err(|e| e.en("anillo de órdenes"))?;
        let eventos = AnilloEventos::nuevo(&mut pool, TRB_ANILLO_GRANDE).map_err(|e| e.en("anillo de eventos"))?;

        let mut c = Xhci {
            nombre,
            aparato,
            firmware,
            avisos,
            rarezas,
            mmio,
            mapa_bar: (base, largo),
            _bar: bar,
            pool,
            dma,
            op,
            rt,
            db,
            max_ranuras,
            max_puertos,
            max_interruptores,
            hcc1: hcc,
            hcc2,
            ctx64,
            version,
            protocolos,
            puertos,
            dcbaa,
            scratch,
            cmd: cmd_anillo,
            eventos,
            interrupcion: None,
            modo_interrupcion: "sin interrupciones (se sondea)",
            segundo: None,
            ranuras: (0..=usize::from(max_ranuras)).map(|_| None).collect(),
            cmd_bus: 0,
            resultado_cmd: None,
            sucesos: VecDeque::new(),
            muerto: false,
            en_marcha: false,
            interrupcion_pendiente: false,
            revisar_en: Instante::desde_ns(0),
        };
        c.reiniciar()?;
        c.programar();
        c.arrancar()?;
        Ok(c)
    }

    // --- Acceso a registros ------------------------------------------------------------

    fn leer_op(&self, registro: usize) -> u32 {
        self.mmio.leer32(self.op + registro)
    }

    fn escribir_op(&self, registro: usize, valor: u32) {
        self.mmio.escribir32(self.op + registro, valor);
    }

    /// Dónde están los registros de un puerto (desde 1).
    fn registros_puerto(&self, numero: u8) -> usize {
        self.op + regs::OP_PUERTOS + usize::from(numero.saturating_sub(1)) * regs::PUERTO_TAMANO
    }

    fn leer_puerto(&self, numero: u8) -> u32 {
        self.mmio.leer32(self.registros_puerto(numero))
    }

    fn escribir_puerto(&self, numero: u8, valor: u32) {
        self.mmio.escribir32(self.registros_puerto(numero), valor);
    }

    /// Toca el timbre de la ranura (0 = órdenes) con el destino.
    fn timbre(&self, ranura: u8, destino: u32) {
        fence(Ordering::SeqCst);
        self.mmio.escribir32(self.db + 4 * usize::from(ranura), destino);
    }

    /// Espera a que `(registro & mascara) == valor`, hasta `ms` milisegundos.
    fn esperar_bits(&self, registro: usize, mascara: u32, valor: u32, ms: u64, que: &str) -> R<()> {
        let limite = Instante::ahora().mas(Duracion::desde_ms(ms));
        loop {
            let v = self.leer_op(registro);
            if v == u32::MAX {
                return Err(ErrorUsb::nuevo(format!("{}: el registro lee todo unos", que), Causa::Muerto));
            }
            if v & mascara == valor {
                return Ok(());
            }
            if limite.vencido() {
                return Err(ErrorUsb::plazo(format!("{} (registro {:#x} = {:#x}, se esperaba {:#x} en {:#x})", que, registro, v, valor, mascara)));
            }
            pausa_us(200);
        }
    }

    // --- Arranque ----------------------------------------------------------------------

    /// Detiene y reinicia el controlador.
    fn reiniciar(&mut self) -> R<()> {
        self.esperar_bits(regs::OP_STS, sts::NO_LISTO, 0, 1000, "esperar que el controlador esté listo").map_err(|e| e.en("antes de detenerlo"))?;
        let orden = self.leer_op(regs::OP_CMD);
        if orden & cmd::EJECUTAR != 0 {
            self.escribir_op(regs::OP_CMD, orden & !(cmd::EJECUTAR | cmd::INTE | cmd::HSEE));
        }
        self.esperar_bits(regs::OP_STS, sts::DETENIDO, sts::DETENIDO, 500, "esperar que se detenga")?;
        if self.rarezas.tiene(Rareza::BorrarDirecciones) {
            self.borrar_direcciones();
        }
        self.escribir_op(regs::OP_CMD, cmd::REINICIO);
        if self.rarezas.tiene(Rareza::PausaTrasReinicio) {
            pausa_ms(1);
        }
        self.esperar_bits(regs::OP_CMD, cmd::REINICIO, 0, 2000, "reinicio del controlador (HCRST)")?;
        self.esperar_bits(regs::OP_STS, sts::NO_LISTO, 0, 2000, "esperar que esté listo tras el reinicio")?;
        Ok(())
    }

    /// Pone en cero las direcciones que dejó el firmware en la mitad alta. El chip
    /// las usa aunque esté detenido: se espera su error, que el reinicio borra.
    fn borrar_direcciones(&self) {
        let orden = self.leer_op(regs::OP_CMD);
        self.escribir_op(regs::OP_CMD, orden & !cmd::HSEE);
        self.escribir_op(regs::OP_STS, sts::ERROR_SISTEMA);
        let mut registros = Vec::from([self.op + regs::OP_DCBAAP, self.op + regs::OP_CRCR]);
        for n in 0..self.max_interruptores.min(1024) as usize {
            let i = self.rt + regs::interruptor(n);
            registros.extend([i + regs::INT_ERSTBA, i + regs::INT_ERDP]);
        }
        let mut borrados = 0;
        for r in registros {
            if self.mmio.leer64(r) >> 32 != 0 {
                self.mmio.escribir64(r, 0);
                borrados += 1;
            }
        }
        if borrados > 0 {
            let fallo = self.esperar_bits(regs::OP_STS, sts::ERROR_SISTEMA, sts::ERROR_SISTEMA, 32, "el error que provoca borrar las direcciones");
            crate::nota!("{}: {} direcciones del firmware borradas ({})", self.nombre, borrados, if fallo.is_ok() { "con el error esperado" } else { "sin error" });
        }
    }

    /// Escribe los registros con lo que se armó.
    fn programar(&mut self) {
        let ranuras = u32::from(self.max_ranuras.min(255));
        self.escribir_op(regs::OP_CONFIG, ranuras);
        self.mmio.escribir64(self.op + regs::OP_DCBAAP, self.dcbaa.bus);
        self.mmio.escribir64(self.op + regs::OP_CRCR, self.cmd.bus_de(0) | crcr::CICLO);
        let i = self.rt + regs::interruptor(0);
        self.mmio.escribir32(i + regs::INT_IMOD, 0);
        self.mmio.escribir32(i + regs::INT_ERSTSZ, 1);
        self.mmio.escribir64(i + regs::INT_ERDP, self.eventos.segmento.bus);
        self.mmio.escribir64(i + regs::INT_ERSTBA, self.eventos.tabla.bus);

        self.pedir_interrupcion();
    }

    /// Pide la mejor interrupción que dé el aparato (MSI-X, MSI o INTx) y la
    /// ata a su aviso 0; sin ninguna, el controlador se sondea. Suelta antes la
    /// que tuviera (el aparato la pierde al dormir o hibernar).
    fn pedir_interrupcion(&mut self) {
        self.interrupcion = None;
        self.modo_interrupcion = "sin interrupciones (se sondea)";
        let mut errores: Vec<String> = Vec::new();
        for (modo, nombre) in [(ModoInterrupcion::MsiX, "MSI-X"), (ModoInterrupcion::Msi, "MSI"), (ModoInterrupcion::Linea, "INTx")] {
            if modo != ModoInterrupcion::Linea && self.rarezas.tiene(Rareza::SinMensajes) {
                continue;
            }
            let vectores = match self.aparato.capacidad_interrupciones(modo) {
                Ok(n) => n,
                Err(e) => {
                    errores.push(format!("{}: capacidad {} ({:?})", nombre, e.nombre(), e));
                    continue;
                }
            };
            if vectores == 0 {
                continue;
            }
            match self.aparato.interrupcion(modo, 0) {
                Ok(interrupcion) => match self.avisos.vincular(AVISO_CERO, &interrupcion) {
                    Ok(()) => {
                        self.interrupcion = Some(interrupcion);
                        self.modo_interrupcion = nombre;
                        break;
                    }
                    Err(e) => errores.push(format!("{}: {}", nombre, e)),
                },
                Err(e) => errores.push(format!("{}: AparatoInterrupcion {} ({:?})", nombre, e.nombre(), e)),
            }
        }
        for e in &errores {
            crate::nota!("{}: interrupción no disponible: {}", self.nombre, e);
        }
        crate::nota!("{}: interrupciones por {}", self.nombre, self.modo_interrupcion);
    }

    /// El segundo vector MSI-X, atado a su aviso.
    fn segunda_interrupcion(&self) -> Option<Interrupcion> {
        let modo = ModoInterrupcion::MsiX;
        if self.modo_interrupcion != "MSI-X" || self.aparato.capacidad_interrupciones(modo).unwrap_or(0) < 2 {
            return None;
        }
        let interrupcion = match self.aparato.interrupcion(modo, 1) {
            Ok(i) => i,
            Err(e) => {
                crate::nota!("{}: sin segunda interrupción: {} ({:?})", self.nombre, e.nombre(), e);
                return None;
            }
        };
        match self.avisos.vincular(AVISO_UNO, &interrupcion) {
            Ok(()) => Some(interrupcion),
            Err(f) => {
                crate::nota!("{}: sin segunda interrupción: {}", self.nombre, f);
                None
            }
        }
    }

    /// El interruptor de los puntos isócronos, si se puede; si no, 0.
    fn interruptor_isocrono(&mut self) -> u32 {
        if self.segundo.is_some() {
            return 1;
        }
        if self.max_interruptores < 2 {
            return 0;
        }
        let Some(interrupcion) = self.segunda_interrupcion() else { return 0 };
        let eventos = match AnilloEventos::nuevo(&mut self.pool, TRB_EVENTOS_ISOCRONOS) {
            Ok(e) => e,
            Err(e) => {
                crate::nota!("{}: sin segundo anillo de eventos: {}", self.nombre, e);
                return 0;
            }
        };
        let i = self.rt + regs::interruptor(1);
        self.mmio.escribir32(i + regs::INT_IMOD, 0);
        self.mmio.escribir32(i + regs::INT_ERSTSZ, 1);
        self.mmio.escribir64(i + regs::INT_ERDP, eventos.segmento.bus);
        self.mmio.escribir64(i + regs::INT_ERSTBA, eventos.tabla.bus);
        self.mmio.escribir32(i + regs::INT_IMAN, iman::PENDIENTE | iman::HABILITADA);
        self.segundo = Some(Segundo { eventos, interrupcion: Some(interrupcion) });
        1
    }

    /// Enciende el bus maestro y pone a correr el controlador.
    fn arrancar(&mut self) -> R<()> {
        self.aparato.bus_maestro(true).en("AparatoBusMaestro(true)")?;
        let i = self.rt + regs::interruptor(0);
        let con_interrupcion = self.interrupcion.is_some();
        self.mmio.escribir32(i + regs::INT_IMAN, iman::PENDIENTE | if con_interrupcion { iman::HABILITADA } else { 0 });
        let mut orden = cmd::EJECUTAR | cmd::HSEE;
        if con_interrupcion {
            orden |= cmd::INTE;
        }
        self.escribir_op(regs::OP_CMD, orden);
        self.esperar_bits(regs::OP_STS, sts::DETENIDO, 0, 500, "esperar que corra")?;
        self.en_marcha = true;
        // Energía de los puertos y anotación de los que ya tienen algo.
        let mut encendidos = false;
        for k in 0..self.puertos.len() {
            let numero = self.puertos[k].numero;
            let valor = self.leer_puerto(numero);
            if valor & portsc::ENERGIA == 0 {
                self.escribir_puerto(numero, (valor & portsc::NEUTRO) | portsc::ENERGIA);
                encendidos = true;
            }
        }
        if encendidos {
            pausa_ms(100);
        }
        // Un cambio de conexión que el controlador no avise: se barren todos.
        for k in 0..self.puertos.len() {
            let numero = self.puertos[k].numero;
            let valor = self.leer_puerto(numero);
            if valor & (portsc::CONECTADO | portsc::CAMBIO_CONEXION) != 0 {
                self.avisar_puerto(numero);
            }
        }
        self.procesar_eventos();
        Ok(())
    }

    // --- Eventos -----------------------------------------------------------------------

    fn avisar_puerto(&mut self, numero: u8) {
        if !self.sucesos.iter().any(|s| matches!(s, Suceso::Puerto(n) if *n == numero)) {
            self.sucesos.push_back(Suceso::Puerto(numero));
        }
    }

    /// Se da por perdido, y se avisa una vez.
    fn morir(&mut self, motivo: String) {
        if !self.muerto {
            self.muerto = true;
            self.sucesos.push_back(Suceso::Muerto(motivo));
        }
    }

    /// El controlador dejó de responder o avisó un error del sistema.
    fn revisar_estado(&mut self, estado: u32) {
        // Un controlador que se detuvo sin que se le pidiera (`en_marcha` sigue
        // en alto) es uno que se reinició: lo que está en vuelo no vale. Si el
        // servicio recibe `REANUDADO`, `reanudar` lo vuelve a tomar.
        let detenido = estado != u32::MAX && estado & sts::DETENIDO != 0;
        if estado == u32::MAX || detenido || estado & (sts::ERROR_SISTEMA | sts::ERROR_CONTROLADOR) != 0 {
            self.morir(format!(
                "USBSTS {:#010x}: {}{}{}{}",
                estado,
                if estado == u32::MAX { "lee todo unos, ya no está " } else { "" },
                if detenido { "detenido sin que se le pidiera (¿se reinició al dormir o hibernar?) " } else { "" },
                if estado & sts::ERROR_SISTEMA != 0 { "error del sistema " } else { "" },
                if estado & sts::ERROR_CONTROLADOR != 0 { "error del controlador" } else { "" }
            ));
        }
    }

    /// Saca todos los eventos del anillo y anota lo que dicen. Devuelve cuántos.
    /// Los eventos se ven en memoria: los registros, que cuestan cerca de un
    /// microsegundo cada uno, solo se tocan si hay alguno, si llegó una
    /// interrupción o cada `REVISION_ESTADO`.
    fn procesar_eventos(&mut self) -> usize {
        if !self.en_marcha || self.muerto {
            return 0;
        }
        let ahora = Instante::ahora();
        let hay = self.eventos.hay() || self.segundo.as_ref().is_some_and(|s| s.eventos.hay());
        if !self.interrupcion_pendiente && ahora < self.revisar_en && !hay {
            return 0;
        }
        self.revisar_en = ahora.mas(REVISION_ESTADO);
        let estado = self.leer_op(regs::OP_STS);
        self.revisar_estado(estado);
        if self.muerto {
            return 0;
        }
        if estado & sts::EINT != 0 {
            self.escribir_op(regs::OP_STS, sts::EINT);
        }
        let mut cuantos = self.sacar_eventos(0);
        if self.segundo.is_some() {
            cuantos += self.sacar_eventos(1);
        }
        cuantos
    }

    /// Saca los eventos del interruptor `n` (0 o 1).
    fn sacar_eventos(&mut self, n: usize) -> usize {
        let base = self.rt + regs::interruptor(n);
        let valor = self.mmio.leer32(base + regs::INT_IMAN);
        if valor & iman::PENDIENTE != 0 {
            self.mmio.escribir32(base + regs::INT_IMAN, valor);
        }
        let mut cuantos = 0;
        while let Some(t) = self.siguiente_evento(n) {
            cuantos += 1;
            self.evento(t);
            if cuantos > 4096 {
                break;
            }
        }
        if cuantos > 0 {
            let deq = match (n, &self.segundo) {
                (1, Some(s)) => s.eventos.deq_bus(),
                _ => self.eventos.deq_bus(),
            };
            self.mmio.escribir64(base + regs::INT_ERDP, deq | regs::ERDP_EHB);
        }
        cuantos
    }

    fn siguiente_evento(&mut self, n: usize) -> Option<Trb> {
        match n {
            0 => self.eventos.siguiente(),
            _ => self.segundo.as_mut()?.eventos.siguiente(),
        }
    }

    /// Junta lo que haya y confirma la interrupción. Confirmar solo reabre una
    /// INTx, que se cierra con cada disparo: se hace con cada una que llegó y,
    /// por si su aviso se perdió, con cada revisión de los registros.
    fn juntar(&mut self) {
        let confirmar = self.interrupcion_pendiente || self.revisar_en.vencido();
        self.procesar_eventos();
        if confirmar {
            if let Some(i) = &self.interrupcion {
                let _ = i.confirmar();
            }
            if let Some(i) = self.segundo.as_ref().and_then(|s| s.interrupcion.as_ref()) {
                let _ = i.confirmar();
            }
        }
        self.interrupcion_pendiente = false;
    }

    fn evento(&mut self, t: Trb) {
        match t.tipo() {
            regs::trb::EVENTO_COMANDO => {
                if t.parametro == self.cmd_bus {
                    self.resultado_cmd = Some(ResultadoCmd {
                        codigo: t.codigo(),
                        ranura: t.ranura(),
                        parametro: t.estado & 0xff_ffff,
                    });
                } else {
                    crate::nota!(
                        "{}: evento de orden que no es la última ({:#x}, código {})",
                        self.nombre,
                        t.parametro,
                        t.codigo()
                    );
                }
            }
            regs::trb::EVENTO_PUERTO => {
                let numero = (t.parametro >> 24) as u8;
                if numero >= 1 && numero <= self.max_puertos {
                    self.avisar_puerto(numero);
                }
            }
            regs::trb::EVENTO_TRANSFERENCIA => self.evento_transferencia(t),
            regs::trb::EVENTO_ANFITRION => {
                crate::nota!("{}: evento del anfitrión, código {} ({})", self.nombre, t.codigo(), regs::nombre_codigo(t.codigo()));
            }
            // El aparato pidió despertar una función: su interfaz va en los bits 8..=15.
            regs::trb::EVENTO_NOTIFICACION if (t.parametro >> 4) & 0xf == 1 => {
                self.sucesos.push_back(Suceso::Despertar { ranura: t.ranura(), interfaz: (t.parametro >> 8) as u8 });
            }
            _ => {}
        }
    }

    // --- Órdenes -----------------------------------------------------------------------

    /// Manda una orden y espera su resultado (3 s como mucho).
    fn comando(&mut self, que: &str, tipo: u32, parametro: u64, estado: u32, extra: u32) -> R<ResultadoCmd> {
        if self.muerto {
            return Err(ErrorUsb::nuevo(que, Causa::Muerto));
        }
        let t = Trb { parametro, estado, control: trb::tipo(tipo) | extra };
        let indice = self.cmd.encolar(&[t]);
        self.cmd_bus = self.cmd.bus_de(indice);
        self.resultado_cmd = None;
        self.timbre(0, 0);
        let limite = Instante::ahora().mas(Duracion::desde_ms(3000));
        loop {
            self.procesar_eventos();
            if let Some(r) = self.resultado_cmd.take() {
                return Ok(r);
            }
            if self.muerto {
                return Err(ErrorUsb::nuevo(que, Causa::Muerto));
            }
            if limite.vencido() {
                self.abortar_comando();
                return Err(ErrorUsb::plazo(format!("{} (la orden no terminó en 3 s)", que)));
            }
            pausa_us(100);
        }
    }

    /// Como `comando`, y un código que no sea éxito es un error.
    fn comando_ok(&mut self, que: &str, tipo: u32, parametro: u64, estado: u32, extra: u32) -> R<ResultadoCmd> {
        let r = self.comando(que, tipo, parametro, estado, extra)?;
        if r.codigo != regs::codigo::EXITO {
            return Err(ErrorUsb::codigo(que, r.codigo));
        }
        Ok(r)
    }

    /// Aborta la orden en curso y deja el anillo de órdenes listo otra vez.
    fn abortar_comando(&mut self) {
        let registro = self.op + regs::OP_CRCR;
        self.mmio.escribir64(registro, crcr::ABORTAR);
        let limite = Instante::ahora().mas(Duracion::desde_ms(500));
        while self.mmio.leer64(registro) & crcr::CORRIENDO != 0 && !limite.vencido() {
            pausa_us(200);
        }
        self.procesar_eventos();
        self.resultado_cmd = None;
        if self.mmio.leer64(registro) & crcr::CORRIENDO == 0 {
            self.mmio.escribir64(registro, self.cmd.deq_actual());
        } else {
            self.morir(String::from("el anillo de órdenes no se detuvo tras abortar una"));
        }
    }

    // --- Utilidades --------------------------------------------------------------------

    /// La velocidad de un puerto según el identificador que da su registro.
    fn velocidad_de(&self, puerto: u8, identificador: u8) -> Option<VelocidadEnlace> {
        let carriles = if matches!(identificador, 6 | 7) { 2 } else { 1 };
        let propia = self
            .puertos
            .iter()
            .find(|p| p.numero == puerto)
            .and_then(|p| self.protocolos.get(p.protocolo))
            .and_then(|p| p.velocidades.iter().find(|(id, _)| *id == identificador))
            .map(|&(_, bps)| bps);
        if let Some(bps) = propia {
            let velocidad = match bps {
                0..=2_000_000 => Velocidad::Baja,
                2_000_001..=13_000_000 => Velocidad::Completa,
                13_000_001..=500_000_000 => Velocidad::Alta,
                500_000_001..=6_000_000_000 => Velocidad::Super,
                _ => Velocidad::SuperPlus,
            };
            return Some(VelocidadEnlace { velocidad, mbps: (bps / 1_000_000) as u32, carriles, identificador });
        }
        let (velocidad, mbps) = match identificador {
            0 => return None,
            1 => (Velocidad::Completa, 12),
            2 => (Velocidad::Baja, 1),
            3 => (Velocidad::Alta, 480),
            4 => (Velocidad::Super, 5_000),
            7 => (Velocidad::SuperPlus, 20_000),
            _ => (Velocidad::SuperPlus, 10_000),
        };
        Some(VelocidadEnlace { velocidad, mbps, carriles, identificador })
    }

    /// Apaga el controlador: lo detiene y le quita el bus maestro, para que
    /// no siga con DMA cuando se suelte su memoria.
    fn apagar(&mut self) {
        if !self.en_marcha {
            return;
        }
        self.en_marcha = false;
        let orden = self.leer_op(regs::OP_CMD);
        if orden == u32::MAX {
            // Ya no está: no hay a quién detener.
            return;
        }
        self.escribir_op(regs::OP_CMD, orden & !(cmd::EJECUTAR | cmd::INTE | cmd::HSEE));
        let _ = self.esperar_bits(regs::OP_STS, sts::DETENIDO, sts::DETENIDO, 500, "detener el controlador");
        let _ = self.aparato.bus_maestro(false);
    }
}

impl Drop for Xhci {
    fn drop(&mut self) {
        self.apagar();
        // SEGURIDAD: es el mapeo del BAR de este valor; el controlador ya está
        // detenido y nada vivo apunta a sus registros.
        let _ = unsafe { nv::memoria::desmapear(self.mapa_bar.0, self.mapa_bar.1) };
        let _ = (&self.dcbaa, &self.scratch);
    }
}

/// Lo que el chip pide por su espacio de configuración antes de tocarlo.
fn preparar_chip(nombre: &str, aparato: &Aparato, rarezas: &Rarezas, firmware: &Firmware) -> R<()> {
    if rarezas.tiene(Rareza::FirmwareRenesas) {
        let hecho = chip::firmware_renesas(aparato, firmware).map_err(|f| ErrorUsb::nuevo("firmware", Causa::Anfitrion(f)))?;
        crate::nota!("{}: {}", nombre, hecho);
    }
    // Sin esto el controlador anda igual, con menos puertos o más lento.
    for (rareza, arreglar) in [(Rareza::RepartoIntel, chip::reparto_intel as fn(&Aparato) -> _), (Rareza::FlujoAsmedia, chip::flujo_asmedia)] {
        if rarezas.tiene(rareza) {
            match arreglar(aparato) {
                Ok(hecho) => crate::nota!("{}: {}", nombre, hecho),
                Err(f) => crate::error!("{}: {}", nombre, f),
            }
        }
    }
    Ok(())
}

/// Recorre las capacidades extendidas y junta los protocolos soportados.
fn leer_protocolos(mmio: &Mmio, inicio_dwords: usize) -> Vec<Protocolo> {
    let mut protocolos = Vec::new();
    if inicio_dwords == 0 {
        return protocolos;
    }
    let mut posicion = inicio_dwords * 4;
    for _ in 0..64 {
        let cabecera = mmio.leer32(posicion);
        if cabecera == u32::MAX || cabecera == 0 {
            break;
        }
        if cabecera & 0xff == 2 {
            let tercero = mmio.leer32(posicion + 8);
            let cuarto = mmio.leer32(posicion + 12);
            let mut p = Protocolo {
                mayor: (cabecera >> 24) as u8,
                menor: ((cabecera >> 16) & 0xff) as u8,
                primer_puerto: (tercero & 0xff) as u8,
                cantidad: ((tercero >> 8) & 0xff) as u8,
                tipo_ranura: (cuarto & 0x1f) as u8,
                propios: tercero & 0x0fff_0000,
                velocidades: Vec::new(),
            };
            let definiciones = (tercero >> 28) & 0xf;
            for k in 0..definiciones as usize {
                let v = mmio.leer32(posicion + 16 + 4 * k);
                let exponente = (v >> 4) & 3;
                let mantisa = u64::from(v >> 16);
                let bps = mantisa * 1000u64.pow(exponente);
                p.velocidades.push(((v & 0xf) as u8, bps));
            }
            protocolos.push(p);
        }
        let siguiente = ((cabecera >> 8) & 0xff) as usize;
        if siguiente == 0 {
            break;
        }
        posicion += siguiente * 4;
    }
    protocolos
}
