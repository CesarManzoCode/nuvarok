//! MHI por PCIe: el arranque del firmware de los ath11k y ath12k (SBL por
//! BHI, el resto por BHIe) y los dos canales «IPCR» por los que va el QMI.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::pci::{Coherente, Dma, dma};
use controlador::{Causa, Fallo, espera};

use crate::srng::Ventana;

const BHIOFF: u32 = 0x28;
const BHIEOFF: u32 = 0x2c;
const CHDBOFF: u32 = 0x18;
const ERDBOFF: u32 = 0x20;
const MHICFG: u32 = 0x10;
const MHICTRL: u32 = 0x38;
const MHISTATUS: u32 = 0x48;
const CCABAP: u32 = 0x58;
const ECABAP: u32 = 0x60;
const CRCBAP: u32 = 0x68;
const CRDB: u32 = 0x70;
const MHICTRLBASE: u32 = 0x80;
const MHICTRLLIMIT: u32 = 0x88;
const MHIDATABASE: u32 = 0x98;
const MHIDATALIMIT: u32 = 0xa0;

const BHI_IMGADDR_LOW: u32 = 0x08;
const BHI_IMGADDR_HIGH: u32 = 0x0c;
const BHI_IMGSIZE: u32 = 0x10;
const BHI_IMGTXDB: u32 = 0x18;
const BHI_INTVEC: u32 = 0x20;
const BHI_EXECENV: u32 = 0x28;
const BHI_STATUS: u32 = 0x2c;
const BHI_ERRCODE: u32 = 0x30;
const BHI_ERRDBG1: u32 = 0x34;
const BHI_ERRDBG2: u32 = 0x38;
const BHI_ERRDBG3: u32 = 0x3c;

const BHIE_TXVECADDR_LOW: u32 = 0x2c;
const BHIE_TXVECADDR_HIGH: u32 = 0x30;
const BHIE_TXVECSIZE: u32 = 0x34;
const BHIE_TXVECDB: u32 = 0x3c;
const BHIE_TXVECSTATUS: u32 = 0x44;

const ESTADO_RESET: u32 = 0x0;
const ESTADO_M0: u32 = 0x2;
const ESTADO_SYS_ERR: u32 = 0xff;

const EE_PBL: u32 = 0;
const EE_SBL: u32 = 1;
const EE_AMSS: u32 = 2;
const EE_RDDM: u32 = 3;
const EE_WFW: u32 = 4;
const EE_PTHRU: u32 = 5;
const EE_EDL: u32 = 6;

const TIPO_TRANSFERENCIA: u32 = 0x2;
const TIPO_START: u32 = 0x12;
const TIPO_EV_ESTADO: u32 = 0x20;
const TIPO_EV_ORDEN: u32 = 0x21;
const TIPO_EV_TRANSFERENCIA: u32 = 0x22;
const TIPO_EV_EE: u32 = 0x40;
const CC_EXITO: u32 = 1;

const CANAL_SALE: u32 = 20;
const CANAL_ENTRA: u32 = 21;
const DB_DESPIERTO: u32 = 127;

const ELEMENTO: usize = 16;
const CONTEXTO: usize = 44;
const ORDENES: usize = 128;
const BUFFER: usize = 8192;
/// Lo que cabe del SBL y de cada segmento del resto de la imagen.
const SEGMENTO: usize = 512 * 1024;

#[derive(Clone, Copy)]
pub struct Forma {
    pub canales_max: u32,
    /// Elementos de cada anillo de los canales IPCR.
    pub elementos: usize,
    pub espera_ms: u32,
}

struct Anillo {
    memoria: Coherente,
    n: usize,
    /// Índice del equipo: donde escribe (órdenes y datos) o lee (eventos).
    propio: usize,
    /// En eventos, hasta dónde se ofreció.
    escrito: usize,
}

impl Anillo {
    fn nuevo(dma: &Dma, n: usize) -> Result<Anillo, Fallo> {
        let memoria = dma.coherente(n * ELEMENTO)?;
        memoria.poner_cero(0, n * ELEMENTO);
        Ok(Anillo { memoria, n, propio: 0, escrito: 0 })
    }

    fn base(&self) -> u64 {
        self.memoria.bus()
    }

    fn direccion(&self, i: usize) -> u64 {
        self.base() + (i * ELEMENTO) as u64
    }

    /// El índice de una dirección que dice el chip, si cae en el anillo.
    fn indice_de(&self, direccion: u64) -> Option<usize> {
        let d = direccion.checked_sub(self.base())?;
        (d < (self.n * ELEMENTO) as u64).then(|| d as usize / ELEMENTO)
    }

    fn poner(&self, i: usize, puntero: u64, d0: u32, d1: u32) {
        let d = i * ELEMENTO;
        self.memoria.escribir::<u64>(d, puntero);
        self.memoria.escribir::<u32>(d + 8, d0);
        self.memoria.escribir::<u32>(d + 12, d1);
    }

    fn leer(&self, i: usize) -> (u64, u32, u32) {
        let d = i * ELEMENTO;
        (self.memoria.leer64(d), self.memoria.leer32(d + 8), self.memoria.leer32(d + 12))
    }
}

struct Imagen {
    segmentos: Vec<Coherente>,
    vector: Coherente,
    largo_vector: u32,
}

pub struct Mhi {
    forma: Forma,
    bhi: u32,
    bhie: u32,
    canales: Coherente,
    eventos_ctx: Coherente,
    orden_ctx: Coherente,
    /// Control y datos.
    eventos: [Anillo; 2],
    ordenes: Anillo,
    sale: Anillo,
    entra: Anillo,
    bufers_sale: Coherente,
    bufers_entra: Coherente,
    db_canal: u32,
    db_evento: u32,
    /// Elementos de salida todavía sin completar.
    pendientes: usize,
    ee: u32,
    estado: u32,
    orden_hecha: Option<u32>,
    recibidos: Vec<Vec<u8>>,
    caido: bool,
    abierto: bool,
    sbl: Option<Coherente>,
    imagen: Option<Imagen>,
}

/// La ventana MHI está al principio del BAR.
fn esperar(v: &mut Ventana, ms: u32, reg: u32, mascara: u32, valor: u32, que: &str) -> Result<(), Fallo> {
    if espera::hasta(u64::from(ms) * 1000, || v.leer32(reg) & mascara == valor) {
        Ok(())
    } else {
        Err(Fallo::plazo(&format!("{} (registro {:#x} = {:#010x})", que, reg, v.leer32(reg))))
    }
}

impl Mhi {
    pub fn nuevo(dma: &Dma, forma: Forma) -> Result<Mhi, Fallo> {
        let canales = dma.coherente(forma.canales_max as usize * CONTEXTO)?;
        let eventos_ctx = dma.coherente(2 * CONTEXTO)?;
        let orden_ctx = dma.coherente(CONTEXTO)?;
        let bufers_sale = dma.coherente(forma.elementos * BUFFER)?;
        let bufers_entra = dma.coherente(forma.elementos * BUFFER)?;
        Ok(Mhi {
            forma,
            bhi: 0,
            bhie: 0,
            canales,
            eventos_ctx,
            orden_ctx,
            eventos: [Anillo::nuevo(dma, 32)?, Anillo::nuevo(dma, 256)?],
            ordenes: Anillo::nuevo(dma, ORDENES)?,
            sale: Anillo::nuevo(dma, forma.elementos)?,
            entra: Anillo::nuevo(dma, forma.elementos)?,
            bufers_sale,
            bufers_entra,
            db_canal: 0,
            db_evento: 0,
            pendientes: 0,
            ee: EE_PBL,
            estado: ESTADO_RESET,
            orden_hecha: None,
            recibidos: Vec::new(),
            caido: false,
            abierto: false,
            sbl: None,
            imagen: None,
        })
    }

    pub fn caido(&self) -> bool {
        self.caido
    }

    /// Lo que dicen los registros del arranque, para los errores.
    pub fn estado_texto(&self, v: &mut Ventana) -> String {
        format!(
            "EE {} estado {:#010x} BHI estado {:#010x} error {:#010x} {:#010x} {:#010x} {:#010x}",
            v.leer32(self.bhi + BHI_EXECENV),
            v.leer32(MHISTATUS),
            v.leer32(self.bhi + BHI_STATUS),
            v.leer32(self.bhi + BHI_ERRCODE),
            v.leer32(self.bhi + BHI_ERRDBG1),
            v.leer32(self.bhi + BHI_ERRDBG2),
            v.leer32(self.bhi + BHI_ERRDBG3)
        )
    }

    fn poner_estado(&self, v: &mut Ventana, estado: u32) {
        let c = v.leer32(MHICTRL);
        v.escribir32(MHICTRL, (c & !0xff00) | estado << 8);
    }

    /// Arranca el chip con `amss` hasta tener los canales IPCR abiertos.
    pub fn encender(&mut self, v: &mut Ventana, dma: &Dma, amss: &[u8]) -> Result<(), Fallo> {
        if amss.len() < 4 {
            return Err(Fallo::nuevo(Causa::FaltaFirmware, "la imagen principal está vacía"));
        }
        let ms = self.forma.espera_ms;
        self.bhi = v.leer32(BHIOFF);
        self.bhie = v.leer32(BHIEOFF);
        if self.bhi == 0 || self.bhi >= 0x7_0000 || self.bhie >= 0x7_0000 {
            return Err(Fallo::protocolo(format!("MHI: BHIOFF {:#x}, BHIEOFF {:#x}", self.bhi, self.bhie)));
        }
        self.caido = false;
        self.abierto = false;
        self.recibidos.clear();
        self.pendientes = 0;
        self.orden_hecha = None;
        v.escribir32(self.bhi + BHI_INTVEC, 0);
        self.ee = v.leer32(self.bhi + BHI_EXECENV);
        if !matches!(self.ee, EE_PBL | EE_PTHRU | EE_EDL) {
            return Err(Fallo::protocolo(format!("MHI: el chip está en el entorno {} y no en el cargador", self.ee)));
        }
        if (v.leer32(MHISTATUS) >> 8) & 0xff == ESTADO_SYS_ERR {
            v.escribir32(MHICTRL, 0x2);
            esperar(v, ms, MHICTRL, 0x2, 0, "salir del error del sistema")?;
            v.escribir32(self.bhi + BHI_INTVEC, 0);
        }
        self.cargar_sbl(v, dma, amss)?;
        // El resto de la imagen queda lista mientras el SBL arranca; algunos
        // archivos traen el SBL y el firmware como dos ELF seguidos.
        let resto = match amss.get(SEGMENTO..) {
            Some(r) if r.starts_with(b"\x7fELF") => r,
            _ => amss,
        };
        self.imagen = Some(preparar_imagen(dma, resto)?);
        self.preparar_estado(v)?;
        self.esperar_evento(v, "el SBL", |m| m.ee == EE_SBL || m.ee == EE_AMSS || m.ee == EE_WFW)?;
        if self.ee == EE_SBL {
            self.cargar_bhie(v)?;
            self.esperar_evento(v, "el firmware en marcha", |m| m.ee == EE_AMSS || m.ee == EE_WFW)?;
        }
        self.abrir_canal(v, CANAL_SALE)?;
        self.abrir_canal(v, CANAL_ENTRA)?;
        self.abierto = true;
        self.alimentar(v);
        Ok(())
    }

    fn cargar_sbl(&mut self, v: &mut Ventana, dma: &Dma, amss: &[u8]) -> Result<(), Fallo> {
        let largo = amss.len().min(SEGMENTO);
        let memoria = dma.coherente(largo)?;
        memoria.copiar_a(0, &amss[..largo]);
        dma::publicar();
        let bus = memoria.bus();
        let bhi = self.bhi;
        v.escribir32(bhi + BHI_STATUS, 0);
        v.escribir32(bhi + BHI_IMGADDR_HIGH, (bus >> 32) as u32);
        v.escribir32(bhi + BHI_IMGADDR_LOW, bus as u32);
        v.escribir32(bhi + BHI_IMGSIZE, largo as u32);
        v.escribir32(bhi + BHI_IMGTXDB, 1);
        self.sbl = Some(memoria);
        if !espera::hasta(u64::from(self.forma.espera_ms) * 1000, || v.leer32(bhi + BHI_STATUS) >> 30 != 0) {
            return Err(Fallo::plazo(&format!("la carga del SBL: {}", self.estado_texto(v))));
        }
        if v.leer32(bhi + BHI_STATUS) >> 30 != 2 {
            return Err(Fallo::protocolo(format!("el chip rechazó el SBL: {}", self.estado_texto(v))));
        }
        Ok(())
    }

    fn cargar_bhie(&mut self, v: &mut Ventana) -> Result<(), Fallo> {
        let Some(imagen) = &self.imagen else { return Err(Fallo::protocolo("MHI: sin imagen preparada")) };
        let bus = imagen.vector.bus();
        let bhie = self.bhie;
        v.escribir32(bhie + BHIE_TXVECADDR_HIGH, (bus >> 32) as u32);
        v.escribir32(bhie + BHIE_TXVECADDR_LOW, bus as u32);
        v.escribir32(bhie + BHIE_TXVECSIZE, imagen.largo_vector);
        let db = v.leer32(bhie + BHIE_TXVECDB);
        v.escribir32(bhie + BHIE_TXVECDB, (db & !0x3fff_ffff) | 2);
        if !espera::hasta(u64::from(self.forma.espera_ms) * 1000, || v.leer32(bhie + BHIE_TXVECSTATUS) >> 30 != 0) {
            return Err(Fallo::plazo(&format!("la carga del firmware por BHIe: {}", self.estado_texto(v))));
        }
        if v.leer32(bhie + BHIE_TXVECSTATUS) >> 30 != 2 {
            return Err(Fallo::protocolo(format!("el chip rechazó el firmware: {}", self.estado_texto(v))));
        }
        Ok(())
    }

    fn contexto_anillo(m: &Coherente, d: usize, a: &Anillo) {
        m.escribir::<u32>(d + 12, a.base() as u32);
        m.escribir::<u32>(d + 16, (a.base() >> 32) as u32);
        m.escribir::<u32>(d + 20, (a.n * ELEMENTO) as u32);
        m.escribir::<u32>(d + 24, 0);
        m.escribir::<u32>(d + 28, a.base() as u32);
        m.escribir::<u32>(d + 32, (a.base() >> 32) as u32);
        Self::puntero_de_escritura(m, d, a.base());
    }

    fn puntero_de_escritura(m: &Coherente, d: usize, valor: u64) {
        m.escribir::<u32>(d + 36, valor as u32);
        m.escribir::<u32>(d + 40, (valor >> 32) as u32);
    }

    /// Espera READY, programa los contextos y pide M0.
    fn preparar_estado(&mut self, v: &mut Ventana) -> Result<(), Fallo> {
        let ms = self.forma.espera_ms;
        esperar(v, ms, MHICTRL, 0x2, 0, "que el MHI salga del reinicio")?;
        esperar(v, ms, MHISTATUS, 0x1, 1, "el MHI listo")?;
        let canales = self.forma.canales_max as usize;
        self.canales.poner_cero(0, canales * CONTEXTO);
        self.eventos_ctx.poner_cero(0, 2 * CONTEXTO);
        self.orden_ctx.poner_cero(0, CONTEXTO);
        for (i, a) in self.eventos.iter_mut().enumerate() {
            a.propio = 0;
            a.escrito = a.n - 1;
            a.memoria.poner_cero(0, a.n * ELEMENTO);
            let d = i * CONTEXTO;
            // Moderación de 1 ms en el anillo de datos.
            self.eventos_ctx.escribir::<u32>(d, (i as u32) << 16);
            self.eventos_ctx.escribir::<u32>(d + 4, 1);
            self.eventos_ctx.escribir::<u32>(d + 8, i as u32 + 1);
            Self::contexto_anillo(&self.eventos_ctx, d, a);
        }
        self.ordenes.propio = 0;
        Self::contexto_anillo(&self.orden_ctx, 0, &self.ordenes);
        dma::publicar();

        self.db_canal = v.leer32(CHDBOFF);
        self.db_evento = v.leer32(ERDBOFF);
        if self.db_canal >= 0x7_0000 || self.db_evento >= 0x7_0000 {
            return Err(Fallo::protocolo(format!("MHI: timbres en {:#x} y {:#x}", self.db_canal, self.db_evento)));
        }
        let bases = [(CCABAP, self.canales.bus()), (ECABAP, self.eventos_ctx.bus()), (CRCBAP, self.orden_ctx.bus())];
        for (reg, bus) in bases {
            v.escribir32(reg + 4, (bus >> 32) as u32);
            v.escribir32(reg, bus as u32);
        }
        // El chip puede usar todo el espacio de 32 bits que se le dio.
        for (reg, valor) in [(MHICTRLBASE, 0u32), (MHIDATABASE, 0), (MHICTRLLIMIT, u32::MAX), (MHIDATALIMIT, u32::MAX)] {
            v.escribir32(reg + 4, 0);
            v.escribir32(reg, valor);
        }
        let cfg = v.leer32(MHICFG);
        v.escribir32(MHICFG, (cfg & !0xffff_0000) | 2 << 16);
        for i in 0..2 {
            let a = &self.eventos[i];
            let wp = a.direccion(a.n - 1);
            Self::puntero_de_escritura(&self.eventos_ctx, i * CONTEXTO, wp);
            dma::publicar();
            self.timbre_evento(v, i, wp);
        }
        self.poner_estado(v, ESTADO_M0);
        Ok(())
    }

    fn timbre(v: &mut Ventana, reg: u32, valor: u64) {
        v.escribir32(reg + 4, (valor >> 32) as u32);
        v.escribir32(reg, valor as u32);
    }

    fn timbre_evento(&self, v: &mut Ventana, i: usize, wp: u64) {
        Self::timbre(v, self.db_evento + 8 * i as u32, wp);
    }

    fn timbre_canal(&self, v: &mut Ventana, canal: u32, wp: u64) {
        Self::timbre(v, self.db_canal + 8 * canal, wp);
    }

    /// Mantiene al chip fuera de M1/M2.
    pub fn despertar(&self, v: &mut Ventana) {
        if self.db_canal != 0 {
            Self::timbre(v, self.db_canal + 8 * DB_DESPIERTO, 1);
        }
    }

    fn esperar_evento(&mut self, v: &mut Ventana, que: &str, listo: impl Fn(&Mhi) -> bool) -> Result<(), Fallo> {
        let ms = u64::from(self.forma.espera_ms);
        if espera::hasta(ms * 1000, || {
            self.atender(v);
            self.caido || listo(self)
        }) && !self.caido
        {
            return Ok(());
        }
        Err(Fallo::plazo(&format!("{}: {}", que, self.estado_texto(v))))
    }

    fn abrir_canal(&mut self, v: &mut Ventana, canal: u32) -> Result<(), Fallo> {
        if canal >= self.forma.canales_max {
            return Err(Fallo::protocolo(format!("MHI: canal {} fuera de la tabla", canal)));
        }
        let anillo = if canal == CANAL_SALE { &mut self.sale } else { &mut self.entra };
        anillo.propio = 0;
        anillo.escrito = 0;
        anillo.memoria.poner_cero(0, anillo.n * ELEMENTO);
        let d = canal as usize * CONTEXTO;
        // Habilitado, sin modo ráfaga; el tipo es el sentido.
        self.canales.escribir::<u32>(d, 1 | 2 << 8);
        self.canales.escribir::<u32>(d + 4, if canal == CANAL_SALE { 1 } else { 2 });
        self.canales.escribir::<u32>(d + 8, 1);
        Self::contexto_anillo(&self.canales, d, anillo);
        dma::publicar();

        let i = self.ordenes.propio;
        self.ordenes.poner(i, 0, 0, canal << 24 | TIPO_START << 16);
        self.ordenes.propio = (i + 1) % self.ordenes.n;
        let wp = self.ordenes.direccion(self.ordenes.propio);
        Self::puntero_de_escritura(&self.orden_ctx, 0, wp);
        dma::publicar();
        self.orden_hecha = None;
        Self::timbre(v, CRDB, wp);
        self.esperar_evento(v, "que se abra un canal IPCR", |m| m.orden_hecha.is_some())?;
        match self.orden_hecha.take() {
            Some(CC_EXITO) => Ok(()),
            c => Err(Fallo::protocolo(format!("MHI: el chip no abrió el canal {} (código {:?})", canal, c))),
        }
    }

    /// Pone búferes en el canal de entrada.
    fn alimentar(&mut self, v: &mut Ventana) {
        let n = self.entra.n;
        let mut puso = false;
        // `escrito` cuenta los búferes ofrecidos y no devueltos.
        while self.entra.escrito < n - 1 {
            let i = self.entra.propio;
            let bus = self.bufers_entra.bus_en(i * BUFFER);
            self.entra.poner(i, bus, BUFFER as u32, TIPO_TRANSFERENCIA << 16 | 1 << 9);
            self.entra.propio = (i + 1) % n;
            self.entra.escrito += 1;
            puso = true;
        }
        if puso {
            let wp = self.entra.direccion(self.entra.propio);
            Self::puntero_de_escritura(&self.canales, CANAL_ENTRA as usize * CONTEXTO, wp);
            dma::publicar();
            self.timbre_canal(v, CANAL_ENTRA, wp);
        }
    }

    /// Manda un paquete QRTR.
    pub fn enviar(&mut self, v: &mut Ventana, datos: &[u8]) -> Result<(), Fallo> {
        if datos.len() > BUFFER {
            return Err(Fallo::nuevo(Causa::Argumento, "mensaje demasiado grande para el canal IPCR"));
        }
        let n = self.sale.n;
        if !espera::hasta(u64::from(self.forma.espera_ms) * 1000, || {
            self.atender(v);
            self.pendientes < n - 1
        }) {
            return Err(Fallo::plazo("lugar en el canal IPCR de salida"));
        }
        let i = self.sale.propio;
        self.bufers_sale.copiar_a(i * BUFFER, datos);
        let bus = self.bufers_sale.bus_en(i * BUFFER);
        self.sale.poner(i, bus, datos.len() as u32, TIPO_TRANSFERENCIA << 16 | 1 << 9);
        self.sale.propio = (i + 1) % n;
        self.pendientes += 1;
        let wp = self.sale.direccion(self.sale.propio);
        Self::puntero_de_escritura(&self.canales, CANAL_SALE as usize * CONTEXTO, wp);
        dma::publicar();
        self.timbre_canal(v, CANAL_SALE, wp);
        Ok(())
    }

    /// Procesa los dos anillos de eventos.
    pub fn atender(&mut self, v: &mut Ventana) {
        if self.db_canal == 0 {
            return;
        }
        // El evento de cambio de entorno puede llegar después que el registro.
        self.ee = v.leer32(self.bhi + BHI_EXECENV);
        if (v.leer32(MHISTATUS) >> 8) & 0xff == ESTADO_SYS_ERR || self.ee == EE_RDDM {
            self.caido = true;
        }
        for e in 0..2 {
            let ctx = e * CONTEXTO;
            let rp = u64::from(self.eventos_ctx.leer32(ctx + 28)) | u64::from(self.eventos_ctx.leer32(ctx + 32)) << 32;
            let Some(hasta) = self.eventos[e].indice_de(rp) else { continue };
            dma::recoger();
            let mut leidos = 0;
            while self.eventos[e].propio != hasta && leidos < self.eventos[e].n {
                let i = self.eventos[e].propio;
                let (puntero, d0, d1) = self.eventos[e].leer(i);
                self.evento(puntero, d0, d1);
                let a = &mut self.eventos[e];
                a.propio = (i + 1) % a.n;
                a.escrito = (a.escrito + 1) % a.n;
                leidos += 1;
            }
            if leidos > 0 {
                let a = &self.eventos[e];
                let wp = a.direccion(a.escrito);
                Self::puntero_de_escritura(&self.eventos_ctx, ctx, wp);
                dma::publicar();
                self.timbre_evento(v, e, wp);
            }
        }
        if self.abierto && self.entra.escrito < self.entra.n - 1 {
            self.alimentar(v);
        }
    }

    fn evento(&mut self, puntero: u64, d0: u32, d1: u32) {
        match (d1 >> 16) & 0xff {
            TIPO_EV_ESTADO => {
                self.estado = d0 >> 24;
                if self.estado == ESTADO_SYS_ERR {
                    self.caido = true;
                }
            }
            TIPO_EV_EE => {
                self.ee = d0 >> 24;
                if self.ee == EE_RDDM {
                    self.caido = true;
                }
            }
            TIPO_EV_ORDEN => self.orden_hecha = Some(d0 >> 24),
            TIPO_EV_TRANSFERENCIA => {
                let largo = (d0 & 0xffff) as usize;
                match d1 >> 24 {
                    CANAL_SALE => self.pendientes = self.pendientes.saturating_sub(1),
                    CANAL_ENTRA => {
                        let Some(i) = self.entra.indice_de(puntero) else { return };
                        self.entra.escrito = self.entra.escrito.saturating_sub(1);
                        if largo == 0 || largo > BUFFER {
                            return;
                        }
                        let mut m = alloc::vec![0u8; largo];
                        self.bufers_entra.copiar_de(i * BUFFER, &mut m);
                        self.recibidos.push(m);
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    /// Los paquetes QRTR llegados.
    pub fn recibir(&mut self, v: &mut Ventana) -> Vec<Vec<u8>> {
        self.atender(v);
        core::mem::take(&mut self.recibidos)
    }

    /// Deja el MHI en reinicio; después se reinicia el chip.
    pub fn apagar(&mut self, v: &mut Ventana) {
        v.escribir32(MHICTRL, 0x2);
        let _ = espera::hasta(u64::from(self.forma.espera_ms.min(2000)) * 1000, || v.leer32(MHICTRL) & 0x2 == 0);
        self.db_canal = 0;
        self.abierto = false;
        self.caido = false;
        self.sbl = None;
        self.imagen = None;
    }
}

fn preparar_imagen(dma: &Dma, datos: &[u8]) -> Result<Imagen, Fallo> {
    let mut segmentos = Vec::new();
    for trozo in datos.chunks(SEGMENTO) {
        let m = dma.coherente(SEGMENTO)?;
        m.copiar_a(0, trozo);
        segmentos.push((m, trozo.len()));
    }
    // Una entrada de 16 bytes por segmento: dirección y largo.
    let largo = segmentos.len() * 16;
    let vector = dma.coherente(largo)?;
    for (i, (m, n)) in segmentos.iter().enumerate() {
        vector.escribir::<u64>(i * 16, m.bus());
        vector.escribir::<u64>(i * 16 + 8, *n as u64);
    }
    dma::publicar();
    Ok(Imagen { segmentos: segmentos.into_iter().map(|s| s.0).collect(), vector, largo_vector: largo as u32 })
}
