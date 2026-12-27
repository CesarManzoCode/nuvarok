//! El receptor CSI-2 del IPU3 (CIO2): registros, la tabla de cuadros que lee su
//! DMA y el arranque y la parada de un puerto. Solo un puerto captura a la vez:
//! todos comparten el canal de DMA.
//!
//! La tabla (FBPT) tiene 32 lugares de 8 entradas de 16 bytes. Cada entrada
//! apunta a una lista (LOP) de 1024 páginas; el DMA recorre los lugares en
//! círculo y baja el bit de válido al llenar uno.

use alloc::format;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::interfaz::mapeo;
use controlador::familias::camara::{Bufer, ModoSensor};
use controlador::pci::dma::{Fijada, publicar, recoger};
use controlador::pci::{Coherente, Dma, Registros};
use controlador::{Causa, Fallo, espera};

pub const PUERTOS: u8 = 4;
pub const ANCHO_MAXIMO: u32 = 4224;
pub const ALTO_MAXIMO: u32 = 3136;

const PAGINA: usize = 4096;
/// Lugares de la tabla y entradas por lugar.
pub const LUGARES: usize = 32;
const ENTRADAS: usize = 8;
const ENTRADA: usize = 16;
const LOP: usize = PAGINA / 4;

// Por puerto: base `puerto * 0x400`.
const PASO_PUERTO: usize = 0x400;
const CSIRX_ENCENDIDO: usize = 0x00;
const CSIRX_CARRILES: usize = 0x04;
const CSIRX_ESTADO_HS: usize = 0x1c;
const CSIRX_ESTADO_LP: usize = 0x20;
/// Terminación y asentamiento, carril −1 (reloj) a 3.
const CSIRX_TERMINACION_RELOJ: usize = 0x24;
const CSIRX_ASENTAMIENTO_RELOJ: usize = 0x28;
const MIPIBE_ENCENDIDO: usize = 0x100;
const MIPIBE_COMPRESION: usize = 0x108;
const MIPIBE_RAW8: usize = 0x120;
const MIPIBE_LUT_IGNORAR: usize = 0x168;
const MIPIBE_LUT_CORTO: usize = 0x174;
const MIPIBE_LUT_LARGO: usize = 0x184;
const IRQ_FLANCO: usize = 0x300;
const IRQ_MASCARA: usize = 0x304;
const IRQ_ESTADO: usize = 0x308;
const IRQ_BORRAR: usize = 0x30c;
const IRQ_ENCENDER: usize = 0x310;
const IRQ_NIVEL: usize = 0x314;

// Comunes.
const HPLL: usize = 0x1008;
const ISCLK: usize = 0x100c;
const CGC: usize = 0x1400;
const D0I3C: usize = 0x1408;
const INT_STS: usize = 0x1414;
const INT_STS_OE: usize = 0x1418;
const INT_EN: usize = 0x1420;
const INT_EN_OE: usize = 0x1424;
const PBM_ARB: usize = 0x1460;
const PBM_WM1: usize = 0x1464;
const PBM_WM2: usize = 0x1468;
const PBM_ABORTAR: usize = 0x1474;
const LTRCTRL: usize = 0x1480;
const LTRVAL23: usize = 0x1484;
const LTRVAL01: usize = 0x1488;
const CDMA: usize = 0x1500;
const CANALES: usize = 20;
const PXF_FORMATO: usize = 0x1700;
const PXM_CUADRO: usize = 0x1720;
const PXM_FLUJO: usize = 0x1724;
const INT_STS_IE: usize = 0x17e4;
const INT_EN_IE: usize = 0x17e8;
const BAR_MINIMO: usize = 0x1800;

const D0I3_DORMIR: u32 = 1 << 2;
const D0I3_RESTAURAR: u32 = 1 << 3;
const CDMAC0_DETENIDO: u32 = 1 << 31;
const INT_IOC0: u32 = 1;
const INT_IOS0: u32 = 1 << 12;
const INT_IOIE: u32 = 1 << 22;
const INT_IOOE: u32 = 1 << 23;
const INT_IRQ: u32 = 1 << 24;
const CUADRO_ABORTAR: u32 = 1 << 2;
const ENTRADA_VALIDA: u32 = 0b111;
/// Longitud 32 lugares, 2 unidades de 4 entradas, avisos al empezar y terminar.
const CDMAC0_ARRANQUE: u32 = (LUGARES as u32 - 1) | 2 << 8 | 1 << 26 | 1 << 27 | 1 << 28 | 1 << 30 | 1 << 31;

/// Bytes de una línea: 64 por cada 50 píxeles de 10 bits.
pub fn linea(ancho: u32) -> u32 {
    ancho.div_ceil(50).saturating_mul(64)
}

/// El valor de un temporizador del receptor: `a` ns más `b` intervalos del bit,
/// en pasos de 0,0625 ns.
fn temporizador(a: i64, b: i64, enlace_hz: u64) -> u32 {
    let f = i64::try_from(enlace_hz >> 8).unwrap_or(i64::MAX).max(1);
    let r = 16 * b * (500_000_000 >> 8) / f + 16 * a;
    r.clamp(0, i64::from(u32::MAX)) as u32
}

/// Un búfer con sus listas de páginas.
struct Marco {
    /// Las listas, una página cada una.
    listas: Coherente,
    cuantas: usize,
    paginas: usize,
    largo: usize,
    _fijada: Fijada,
    _bufer: Arc<Bufer>,
}

#[derive(Default)]
pub struct Errores {
    pub cabecera_o_suma: u32,
    pub receptor: u32,
    pub dma: u32,
    pub sin_bufer: u32,
    pub ultimo: u32,
}

pub struct Llenado {
    pub indice: u32,
    pub largo: usize,
    pub secuencia: u32,
}

struct Captura {
    puerto: u8,
    marcos: Vec<Marco>,
    lugares: [Option<usize>; LUGARES],
    primero: usize,
    siguiente: usize,
    encolados: usize,
    secuencia: u32,
}

pub struct Cio2 {
    regs: Registros,
    dma: Dma,
    tabla: Coherente,
    /// Página y lista de descarte: el DMA lee por adelantado más allá del final.
    descarte: Coherente,
    lista_descarte: Coherente,
    captura: Option<Captura>,
    pub errores: Errores,
}

impl Cio2 {
    pub fn nuevo(regs: Registros, dma: Dma) -> Result<Cio2, Fallo> {
        if regs.largo() < BAR_MINIMO {
            return Err(Fallo::protocolo(format!("el BAR del CIO2 mide {:#x}", regs.largo())));
        }
        let descarte = dma.coherente(PAGINA)?;
        let lista_descarte = dma.coherente(PAGINA)?;
        let pagina = (descarte.bus() >> 12) as u32;
        for i in 0..LOP {
            lista_descarte.escribir(i * 4, pagina);
        }
        let tabla = dma.coherente(LUGARES * ENTRADAS * ENTRADA)?;
        let mut c = Cio2 { regs, dma, tabla, descarte, lista_descarte, captura: None, errores: Errores::default() };
        c.despertar();
        if c.regs.ausente(CGC) {
            return Err(Fallo::ausente("el receptor CSI-2"));
        }
        c.parar_hardware(0)?;
        c.dormir();
        Ok(c)
    }

    pub fn ausente(&self) -> bool {
        self.regs.ausente(CGC)
    }

    pub fn despertar(&mut self) {
        self.regs.escribir32(D0I3C, D0I3_RESTAURAR);
        self.regs.asentar(D0I3C);
    }

    pub fn dormir(&mut self) {
        self.regs.escribir32(D0I3C, D0I3_DORMIR);
    }

    pub fn puerto(&self) -> Option<u8> {
        self.captura.as_ref().map(|c| c.puerto)
    }

    /// Todos los lugares a la página de descarte.
    fn descartar(&self, lugar: usize) {
        let base = lugar * ENTRADAS * ENTRADA;
        let lista = (self.lista_descarte.bus() >> 12) as u32;
        self.tabla.escribir(base + 8, 0u32);
        self.tabla.escribir(base + ENTRADA + 8, (PAGINA - 1) as u16);
        self.tabla.escribir(base + ENTRADA + 10, (LOP * ENTRADAS) as u16);
        for i in 0..ENTRADAS {
            self.tabla.escribir(base + i * ENTRADA + 12, lista);
        }
        publicar();
        self.tabla.escribir(base, ENTRADA_VALIDA);
    }

    fn ocupar(&self, lugar: usize, marco: &Marco) {
        let base = lugar * ENTRADAS * ENTRADA;
        let resto = match marco.largo % PAGINA {
            0 => PAGINA,
            r => r,
        };
        self.tabla.escribir(base + 8, 0u32);
        self.tabla.escribir(base + ENTRADA + 8, (resto - 1) as u16);
        self.tabla.escribir(base + ENTRADA + 10, marco.paginas as u16);
        for i in 0..marco.cuantas {
            self.tabla.escribir(base + i * ENTRADA + 12, (marco.listas.bus_en(i * PAGINA) >> 12) as u32);
        }
        if marco.cuantas < ENTRADAS {
            self.tabla.escribir(base + marco.cuantas * ENTRADA + 12, (self.lista_descarte.bus() >> 12) as u32);
        }
        publicar();
        self.tabla.escribir(base, ENTRADA_VALIDA);
    }

    fn marco(&self, bufer: Arc<Bufer>, largo: usize) -> Result<Marco, Fallo> {
        if bufer.largo() < largo {
            return Err(Fallo::nuevo(Causa::Argumento, format!("un búfer de {} bytes para cuadros de {}", bufer.largo(), largo)));
        }
        let paginas = largo.div_ceil(PAGINA);
        // Una entrada de más para la página de descarte del final.
        let cuantas = (paginas + 1).div_ceil(LOP);
        if paginas == 0 || cuantas > ENTRADAS {
            return Err(Fallo::nuevo(Causa::Argumento, format!("un cuadro de {} bytes no cabe en la tabla", largo)));
        }
        let fijada = self.dma.fijar(bufer.memoria(), 0, largo, mapeo::ESCRIBIR)?;
        let listas = self.dma.coherente(cuantas * PAGINA)?;
        let mut n = 0;
        for t in fijada.tramos() {
            let mut d = 0;
            while d < t.largo && n < paginas {
                let bus = t.bus.saturating_add(d as u64);
                listas.escribir(n * 4, (bus >> 12) as u32);
                n += 1;
                d += PAGINA;
            }
        }
        if n != paginas {
            return Err(Fallo::protocolo("el búfer fijado tiene menos páginas que el cuadro"));
        }
        listas.escribir(n * 4, (self.descarte.bus() >> 12) as u32);
        Ok(Marco { listas, cuantas, paginas, largo, _fijada: fijada, _bufer: bufer })
    }

    /// Pone el marco `indice` en el primer lugar libre por delante del DMA.
    fn encolar(&mut self, indice: usize) {
        let leido = (self.regs.leer32(CDMA + 4) & 0xff) as usize;
        let Some(mut c) = self.captura.take() else { return };
        let adelante = (leido + 1) % LUGARES;
        let mut lugar = c.siguiente;
        if c.encolados == 0 || adelante == lugar {
            lugar = (adelante + 1) % LUGARES;
        }
        for _ in 0..LUGARES {
            if c.lugares.get(lugar).copied() == Some(None)
                && let Some(m) = c.marcos.get(indice)
            {
                c.lugares[lugar] = Some(indice);
                c.encolados += 1;
                c.siguiente = (lugar + 1) % LUGARES;
                self.ocupar(lugar, m);
                break;
            }
            lugar = (lugar + 1) % LUGARES;
        }
        self.captura = Some(c);
    }

    pub fn iniciar(&mut self, puerto: u8, modo: &ModoSensor, buferes: Vec<Arc<Bufer>>) -> Result<(), Fallo> {
        if puerto >= PUERTOS {
            return Err(Fallo::nuevo(Causa::Argumento, format!("no hay un puerto CSI-2 {}", puerto)));
        }
        if let Some(c) = &self.captura {
            return Err(Fallo::nuevo(Causa::Lleno, format!("el receptor ya captura del puerto {}", c.puerto)));
        }
        let largo = (linea(modo.ancho) as usize).saturating_mul(modo.alto as usize);
        if buferes.is_empty() || buferes.len() >= LUGARES {
            return Err(Fallo::nuevo(Causa::Argumento, format!("{} búferes", buferes.len())));
        }
        self.despertar();
        let mut marcos = Vec::with_capacity(buferes.len());
        for b in buferes {
            marcos.push(self.marco(b, largo)?);
        }
        for lugar in 0..LUGARES {
            self.descartar(lugar);
        }
        let n = marcos.len();
        self.errores = Errores::default();
        self.captura = Some(Captura {
            puerto,
            marcos,
            lugares: [None; LUGARES],
            primero: 0,
            siguiente: 0,
            encolados: 0,
            secuencia: 0,
        });
        for i in 0..n {
            self.encolar(i);
        }
        self.arrancar_hardware(puerto, modo);
        Ok(())
    }

    fn arrancar_hardware(&mut self, puerto: u8, modo: &ModoSensor) {
        let r = &self.regs;
        let base = usize::from(puerto) * PASO_PUERTO;
        let hz = modo.enlace_hz;
        r.escribir32(base + CSIRX_TERMINACION_RELOJ, temporizador(0, 0, hz));
        r.escribir32(base + CSIRX_ASENTAMIENTO_RELOJ, temporizador(95, -8, hz));
        for carril in 0..usize::from(modo.carriles.min(4)) {
            r.escribir32(base + 0x2c + 8 * carril, temporizador(0, 0, hz));
            r.escribir32(base + 0x30 + 8 * carril, temporizador(85, -2, hz));
        }
        r.escribir32(PBM_WM1, 4 | 16 << 8 | 21 << 16);
        r.escribir32(PBM_WM2, 40 | 22 << 8 | 2 << 16 | 1 << 24 | 1 << 29);
        r.escribir32(PBM_ARB, 1 << 7 | 2 << 8 | 480 << 16);
        r.escribir32(base + CSIRX_ESTADO_HS, 0xff);
        r.escribir32(base + CSIRX_ESTADO_LP, 0x00ff_ffff);
        r.escribir32(HPLL, 0x2);
        r.escribir32(ISCLK, 0xc);
        for vc in 0..4 {
            r.escribir32(base + MIPIBE_LUT_CORTO + 4 * vc, 1);
        }
        for i in 0..16 {
            r.escribir32(base + MIPIBE_LUT_LARGO + 4 * i, 1);
        }
        r.escribir32(base + MIPIBE_LUT_IGNORAR, 1);
        r.escribir32(INT_EN_IE, u32::MAX);
        r.escribir32(base + IRQ_MASCARA, 0x3_ffff);
        r.escribir32(base + IRQ_ENCENDER, 0x3_ffff);
        r.escribir32(base + IRQ_FLANCO, 0);
        r.escribir32(base + IRQ_NIVEL, 0);
        r.escribir32(INT_EN_OE, 0x8f0f_ffff);
        r.escribir32(INT_EN, INT_IRQ | INT_IOC0 | INT_IOS0);
        // 10 bits en palabras de 64 bytes.
        r.escribir32(PXF_FORMATO + 0x30 * usize::from(puerto), 1 << 2);
        // Canal virtual 0, tipo de dato RAW10 (0x2b).
        r.escribir32(base + MIPIBE_LUT_LARGO, 0x2b << 7);
        r.escribir32(base + MIPIBE_COMPRESION, 0);
        r.escribir32(base + MIPIBE_RAW8, 0);
        r.escribir32(PXM_FLUJO + 0x30 * usize::from(puerto), 0);
        r.escribir32(base + CSIRX_CARRILES, u32::from(modo.carriles));
        // Compuertas de reloj: las mismas que pide el bloque para capturar.
        r.escribir32(
            CGC,
            1 << 1 | 1 << 2 | 1 << 3 | 1 << 5 | 1 << 6 | 1 << 8 | 1 << 10 | 1 << 11 | 1 << 12 | 1 << 13 | 3 << 20 | 5 << 24,
        );
        r.escribir32(LTRCTRL, 1 << 16);
        r.escribir32(LTRVAL01, 175 | 2 << 10 | 90 << 16 | 2 << 26);
        r.escribir32(LTRVAL23, 90 | 2 << 10 | 90 << 16 | 2 << 26);
        for canal in 0..CANALES {
            r.escribir32(CDMA + 0x10 * canal, 0);
            r.escribir32(CDMA + 0x10 * canal + 8, 0);
            r.escribir32(CDMA + 0x10 * canal + 12, 0);
        }
        publicar();
        r.escribir32(CDMA, (self.tabla.bus() >> 12) as u32);
        r.escribir32(CDMA + 8, CDMAC0_ARRANQUE);
        r.escribir32(CDMA + 12, 1 << 16);
        r.escribir32(PBM_ABORTAR, 0);
        r.escribir32(PXM_CUADRO + 0x30 * usize::from(puerto), 16 << 3 | 1 << 8 | 1 << 9 | 1 << 10);
        r.escribir32(base + IRQ_BORRAR, 0x3_ffff);
        r.escribir32(INT_STS_OE, u32::MAX);
        r.escribir32(INT_STS_IE, u32::MAX);
        r.escribir32(INT_STS, u32::MAX);
        r.escribir32(base + MIPIBE_ENCENDIDO, 1);
        r.escribir32(base + CSIRX_ENCENDIDO, 1);
    }

    fn parar_hardware(&mut self, puerto: u8) -> Result<(), Fallo> {
        let r = &self.regs;
        let base = usize::from(puerto) * PASO_PUERTO;
        r.escribir32(base + IRQ_MASCARA, 0);
        r.escribir32(base + IRQ_ENCENDER, 0);
        r.escribir32(base + CSIRX_ENCENDIDO, 0);
        r.escribir32(base + MIPIBE_ENCENDIDO, 0);
        r.escribir32(CDMA + 8, 0);
        let detenido = espera::hasta(2_000_000, || r.leer32(CDMA + 8) & CDMAC0_DETENIDO != 0);
        for p in 0..usize::from(PUERTOS) {
            r.cambiar32(PXM_CUADRO + 0x30 * p, 0, CUADRO_ABORTAR);
            r.cambiar32(PBM_ABORTAR, 0, 1 << (8 * p));
        }
        r.escribir32(INT_EN, 0);
        r.escribir32(INT_STS, u32::MAX);
        if detenido { Ok(()) } else { Err(Fallo::plazo("detener el DMA del receptor CSI-2")) }
    }

    /// Para y suelta los búferes. Si el DMA no se detiene, se quedan fijados:
    /// soltarlos dejaría al aparato escribiendo en memoria de otro.
    pub fn detener(&mut self) -> Result<(), Fallo> {
        let Some(c) = self.captura.take() else { return Ok(()) };
        let r = self.parar_hardware(c.puerto);
        match r {
            Ok(()) => drop(c),
            Err(_) => core::mem::forget(c),
        }
        self.dormir();
        r
    }

    pub fn devolver(&mut self, indice: u32) {
        let indice = indice as usize;
        let libre = self.captura.as_ref().is_some_and(|c| indice < c.marcos.len() && !c.lugares.contains(&Some(indice)));
        if libre {
            self.encolar(indice);
        }
    }

    /// Atiende las causas pendientes; devuelve los cuadros terminados y si
    /// empezó uno.
    pub fn atender(&mut self, llenos: &mut Vec<Llenado>) -> bool {
        let mut empezo = false;
        for _ in 0..16 {
            let estado = self.regs.leer32(INT_STS);
            if estado == 0 || estado == u32::MAX {
                break;
            }
            self.regs.escribir32(INT_STS, estado);
            if estado & INT_IOOE != 0 {
                let oe = self.regs.leer32(INT_STS_OE);
                self.regs.escribir32(INT_STS_OE, oe);
                self.errores.dma = self.errores.dma.saturating_add(1);
                self.errores.ultimo = oe;
            }
            if estado & (INT_IOIE | INT_IRQ) != 0 {
                let ie = self.regs.leer32(INT_STS_IE);
                for p in 0..usize::from(PUERTOS) {
                    let de_puerto = ie >> (8 * p) & 0xff;
                    if de_puerto & 0x7f != 0 {
                        self.errores.cabecera_o_suma = self.errores.cabecera_o_suma.saturating_add(1);
                        self.errores.ultimo = de_puerto;
                    }
                    if de_puerto & 0x80 != 0 {
                        let base = p * PASO_PUERTO;
                        let csi = self.regs.leer32(base + IRQ_ESTADO);
                        self.regs.escribir32(base + IRQ_BORRAR, csi);
                        self.errores.receptor = self.errores.receptor.saturating_add(1);
                        self.errores.ultimo = csi;
                    }
                }
                self.regs.escribir32(INT_STS_IE, ie);
            }
            empezo |= estado & INT_IOS0 != 0;
            if estado & INT_IOC0 != 0 {
                self.terminados(llenos);
            }
        }
        empezo
    }

    fn terminados(&mut self, llenos: &mut Vec<Llenado>) {
        let Some(mut c) = self.captura.take() else { return };
        for _ in 0..LUGARES {
            let base = c.primero * ENTRADAS * ENTRADA;
            if self.tabla.leer32(base) & 1 != 0 {
                break;
            }
            recoger();
            if let Some(indice) = c.lugares.get_mut(c.primero).and_then(Option::take) {
                let escritos = self.tabla.leer32(base + ENTRADA + 4) as usize;
                let largo = c.marcos.get(indice).map_or(0, |m| m.largo);
                c.encolados = c.encolados.saturating_sub(1);
                llenos.push(Llenado { indice: indice as u32, largo: escritos.min(largo), secuencia: c.secuencia });
            } else {
                self.errores.sin_bufer = self.errores.sin_bufer.saturating_add(1);
            }
            c.secuencia = c.secuencia.wrapping_add(1);
            self.descartar(c.primero);
            c.primero = (c.primero + 1) % LUGARES;
        }
        self.captura = Some(c);
    }
}
