//! DPMAIF: el camino de datos del T7xx. Bajada: un anillo de búferes (BAT) y
//! otro de trozos (FRG) que el equipo ofrece, y dos colas de avisos (PIT) que
//! dicen qué paquete cayó dónde. Subida: un anillo de descriptores (DRB); cada
//! paquete es un descriptor de mensaje (canal y largo) y uno de datos.

use alloc::vec;
use alloc::vec::Vec;

use controlador::pci::dma::{self, Coherente, Dma};
use controlador::{Fallo, espera};

use crate::chip::Chip;

const BATS: usize = 512;
const BUFER: usize = 128 * 28;
const FRGS: usize = 512;
const TROZO: usize = 128;
const PITS: usize = 2048;
const COLAS_BAJADA: usize = 2;
const DRBS: usize = 512;
const BUFER_SUBIDA: usize = 2048;
/// Búferes por reserva contigua.
const POR_BLOQUE: usize = 16;
/// El número de secuencia de los avisos da la vuelta aquí.
const SECUENCIA: u32 = 251;

// Registros (direcciones del chip).
const PD: u32 = 0x1022_d000;
const AO: u32 = 0x1001_4000;
const UL: u32 = PD;
const DL: u32 = PD + 0x100;
const MISC: u32 = PD + 0x400;
const HPC: u32 = PD + 0x600;
const DLQ: u32 = PD + 0x900;
const SRAM_DL: u32 = PD + 0xc00;
const SRAM_UL: u32 = PD + 0xd00;
const AO_UL: u32 = AO;
const AO_DL: u32 = AO + 0x400;

const UL_AGREGAR: u32 = UL + 0xb0;
const UL_OCUPADO: u32 = UL + 0x88;
const UL_RESERVA: u32 = UL + 0xac;
const BAT_INIT: u32 = DL;
const BAT_AGREGAR: u32 = DL + 0x04;
const BAT_CON0: u32 = DL + 0x08;
const BAT_CON1: u32 = DL + 0x0c;
const BAT_CON3: u32 = DL + 0x50;
const DL_OCUPADO: u32 = DL + 0xb4;
const L2TISAR0: u32 = MISC;
const APDL_L2TISAR0: u32 = MISC + 0x50;
const IP_OCUPADO: u32 = MISC + 0x60;
const CG_EN: u32 = MISC + 0x68;
const CFG_FINAL: u32 = MISC + 0x90;
const LIMPIAR_MEM: u32 = MISC + 0x94;
const UL_INIT_LISTO: u32 = AO_UL;
const UL_ARBITRO: u32 = AO_UL + 0x1c;
const UL_L2TIMR: u32 = AO_UL + 0x80;
const UL_L2TIMCR: u32 = AO_UL + 0x84;
const UL_L2TIMSR: u32 = AO_UL + 0x88;
const L1TIMR: u32 = AO_UL + 0x8c;
const APDL_L2TIMR: u32 = AO_UL + 0x90;
const APDL_L2TIMCR: u32 = AO_UL + 0x94;
const APDL_L2TIMSR: u32 = AO_UL + 0x98;
const IP_OCUPADO_MASCARA: u32 = AO_UL + 0x9c;
const DL_INIT_LISTO: u32 = AO_DL;
const DLQ_CON5_AO: u32 = AO_DL + 0x28;
const DLQ_DISPARO: u32 = AO_DL + 0x34;
const PKT_CON0: u32 = SRAM_DL;
const PKT_CON1: u32 = SRAM_DL + 0x04;
const PKT_CON2: u32 = SRAM_DL + 0x08;
const UMBRALES: u32 = SRAM_DL + 0x0c;
const UMBRALES_FRG: u32 = SRAM_DL + 0x10;
const AGREGADO: u32 = SRAM_DL + 0x20;
const DLQ_PLAZO0: u32 = SRAM_DL + 0x24;
const DLQ_PLAZO1: u32 = SRAM_DL + 0x28;
const HPC_CNTL: u32 = SRAM_DL + 0x38;
const PIT_SEQ_FIN: u32 = SRAM_DL + 0x40;
const DLQ_ESCRITO: u32 = SRAM_DL + 0xa4;
const HPC_MASCARA: u32 = HPC + 0xf4;
const PIT_INIT: u32 = DLQ;
const PIT_AGREGAR: u32 = DLQ + 0x10;
const PIT_CON0: u32 = DLQ + 0x14;
const PIT_CON1: u32 = DLQ + 0x18;
const PIT_CON2: u32 = DLQ + 0x1c;
const PIT_CON3: u32 = DLQ + 0x20;
const PIT_CON4: u32 = DLQ + 0x24;
const PIT_CON5: u32 = DLQ + 0x28;
const PIT_CON6: u32 = DLQ + 0x2c;
const UL_BASE: u32 = SRAM_UL + 0x10;
const UL_ESTADO: u32 = SRAM_UL + 0x70;

const BIT31: u32 = 1 << 31;

/// Búferes del mismo tamaño en reservas pequeñas.
struct Reserva {
    bloques: Vec<Coherente>,
    medida: usize,
}

impl Reserva {
    fn nueva(dma: &Dma, cuantos: usize, medida: usize) -> Result<Reserva, Fallo> {
        let mut bloques = Vec::new();
        for _ in 0..cuantos.div_ceil(POR_BLOQUE) {
            bloques.push(dma.coherente(POR_BLOQUE * medida)?);
        }
        Ok(Reserva { bloques, medida })
    }

    fn direccion(&self, i: usize) -> u64 {
        self.bloques.get(i / POR_BLOQUE).map_or(0, |b| b.bus() + (i % POR_BLOQUE * self.medida) as u64)
    }

    fn copiar_de(&self, i: usize, desde: usize, d: &mut [u8]) {
        if let Some(b) = self.bloques.get(i / POR_BLOQUE) {
            b.copiar_de(i % POR_BLOQUE * self.medida + desde, d);
        }
    }

    fn copiar_a(&self, i: usize, d: &[u8]) {
        if let Some(b) = self.bloques.get(i / POR_BLOQUE) {
            b.copiar_a(i % POR_BLOQUE * self.medida, d);
        }
    }
}

/// Un anillo de búferes ofrecidos al equipo (BAT o FRG).
struct Ofrecidos {
    anillo: Coherente,
    bufers: Reserva,
    usados: Vec<bool>,
    libera: usize,
}

impl Ofrecidos {
    fn nuevo(dma: &Dma, cuantos: usize, medida: usize) -> Result<Ofrecidos, Fallo> {
        Ok(Ofrecidos {
            anillo: dma.coherente(cuantos * 8)?,
            bufers: Reserva::nueva(dma, cuantos, medida)?,
            usados: vec![false; cuantos],
            libera: 0,
        })
    }

    fn armar(&mut self) {
        for i in 0..self.usados.len() {
            let d = self.bufers.direccion(i);
            self.anillo.escribir::<u32>(i * 8, d as u32);
            self.anillo.escribir::<u32>(i * 8 + 4, (d >> 32) as u32);
        }
        self.usados.fill(false);
        self.libera = 0;
    }

    /// Copia lo que el equipo dejó en el búfer `id`, a partir de `direccion`.
    fn tomar(&mut self, id: usize, direccion: u64, largo: usize, a: &mut Vec<u8>) -> bool {
        let base = self.bufers.direccion(id);
        let Some(usado) = self.usados.get_mut(id) else { return false };
        *usado = true;
        let Some(desde) = direccion.checked_sub(base).map(|d| d as usize) else { return false };
        if desde.saturating_add(largo) > self.bufers.medida || a.len().saturating_add(largo) > 0x1_0000 {
            return false;
        }
        let antes = a.len();
        a.resize(antes + largo, 0);
        if let Some(d) = a.get_mut(antes..) {
            self.bufers.copiar_de(id, desde, d);
        }
        true
    }

    /// Cuántos seguidos quedaron libres para volver a ofrecer.
    fn recuperar(&mut self) -> u32 {
        let n = self.usados.len();
        let mut k = 0;
        while k < n && self.usados.get(self.libera) == Some(&true) {
            if let Some(u) = self.usados.get_mut(self.libera) {
                *u = false;
            }
            self.libera = (self.libera + 1) % n;
            k += 1;
        }
        k as u32
    }
}

struct ColaBajada {
    pit: Coherente,
    lee: usize,
    secuencia: u32,
    /// El paquete a medio armar.
    canal: u8,
    descartar: bool,
    paquete: Vec<u8>,
}

pub struct Dpmaif {
    bat: Ofrecidos,
    frg: Ofrecidos,
    bajada: Vec<ColaBajada>,
    drb: Coherente,
    subida: Reserva,
    escribe: usize,
    pub errores: u64,
}

fn esperar(chip: &Chip, que: &'static str, registro: u32, ocupado: u32) -> Result<(), Fallo> {
    espera::exigir(que, 100_000, || chip.leer(registro) & ocupado == 0)
}

fn poner(chip: &Chip, registro: u32, quitar: u32, bits: u32) {
    let v = chip.leer(registro);
    chip.escribir(registro, v & !quitar | bits);
}

impl Dpmaif {
    pub fn nuevo(dma: &Dma) -> Result<Dpmaif, Fallo> {
        let mut bajada = Vec::new();
        for _ in 0..COLAS_BAJADA {
            bajada.push(ColaBajada {
                pit: dma.coherente(PITS * 16)?,
                lee: 0,
                secuencia: 0,
                canal: 0,
                descartar: false,
                paquete: Vec::new(),
            });
        }
        Ok(Dpmaif {
            bat: Ofrecidos::nuevo(dma, BATS, BUFER)?,
            frg: Ofrecidos::nuevo(dma, FRGS, TROZO)?,
            bajada,
            drb: dma.coherente(DRBS * 16)?,
            subida: Reserva::nueva(dma, DRBS, BUFER_SUBIDA)?,
            escribe: 0,
            errores: 0,
        })
    }

    fn reiniciar(chip: &Chip) -> Result<(), Fallo> {
        for (registro, bit) in [(0x1000_1140, 1 << 6), (0x1000_1150, 1 << 2), (0x1000_1144, 1 << 6), (0x1000_1154, 1 << 2)] {
            chip.escribir(registro, bit);
            espera::pausa_us(2);
        }
        poner(chip, LIMPIAR_MEM, 0, 1);
        esperar(chip, "la memoria del camino de datos", LIMPIAR_MEM, 1)?;
        poner(chip, UMBRALES, 0, 1 << 30);
        chip.escribir(CG_EN, 0x7f);
        Ok(())
    }

    fn interrupciones(chip: &Chip) -> Result<(), Fallo> {
        // Subida: colas terminadas (4:0) y errores (24:20).
        let ul = 0x1f | 0x1f << 20;
        chip.escribir(L2TISAR0, u32::MAX);
        chip.escribir(UL_L2TIMCR, ul);
        chip.escribir(UL_L2TIMSR, !ul);
        espera::exigir("las interrupciones de subida", 100_000, || chip.leer(UL_L2TIMR) & ul != ul)?;
        // Bajada: las dos colas, terminadas o sin sitio.
        let dl = 0xf << 8;
        chip.escribir(APDL_L2TISAR0, u32::MAX);
        chip.escribir(APDL_L2TIMSR, !dl);
        espera::exigir("las interrupciones de bajada", 100_000, || chip.leer(APDL_L2TIMR) & dl != dl)?;
        chip.escribir(IP_OCUPADO, u32::MAX);
        chip.escribir(IP_OCUPADO_MASCARA, 1);
        poner(chip, L1TIMR, 0, 1 << 24 | 1 << 25);
        chip.escribir(HPC_MASCARA, 0xffff);
        Ok(())
    }

    fn parametros(chip: &Chip) {
        // Reparto entre las dos colas y agrupado de paquetes.
        chip.escribir(HPC_CNTL, 3 | 13 << 4 | 8 << 8);
        chip.escribir(AGREGADO, 65535 | 50 << 16);
        chip.escribir(DLQ_CON5_AO, 0);
        chip.escribir(DLQ_PLAZO0, 100);
        for i in 0..4 {
            chip.escribir(DLQ_PLAZO1 + 4 * i, 100 | 100 << 16);
        }
        chip.escribir(DLQ_DISPARO, 10);
        // Lo que queda mínimo en un búfer (64 en unidades de 16).
        poner(chip, PKT_CON0, 0xff00, (64 / 16) << 8);
        poner(chip, PKT_CON2, 0x1_ff00, ((BUFER / 128) as u32) << 8);
        poner(chip, UMBRALES_FRG, 0x1_ff00, ((TROZO / 128) as u32) << 8);
        poner(chip, PKT_CON2, 0xff, 64);
        poner(chip, PKT_CON0, 0xffff_0000, 1 << 16);
        poner(chip, UMBRALES, 0x00c0_0000, 1 << 23);
        poner(chip, PIT_SEQ_FIN, 0xff, SECUENCIA);
        chip.escribir(PKT_CON1, 3 * 1024 + 8);
        poner(chip, PKT_CON2, 0xff00_0000, 124 << 24);
        poner(chip, UMBRALES, 0x003f_0000, 62 << 16);
        poner(chip, UMBRALES_FRG, 0xff, 3);
        poner(chip, UMBRALES_FRG, 0, 1 << 28);
    }

    fn iniciar_bat(chip: &Chip, anillo: u64, cuantos: usize, frg: bool) -> Result<(), Fallo> {
        chip.escribir(BAT_CON0, anillo as u32);
        chip.escribir(BAT_CON3, (anillo >> 32) as u32);
        poner(chip, BAT_CON1, 0xffff, cuantos as u32);
        if frg {
            poner(chip, BAT_CON1, 0, 1 << 16);
        } else {
            poner(chip, BAT_CON1, 1 << 16, 0);
        }
        esperar(chip, "el anillo de búferes", BAT_INIT, BIT31)?;
        chip.escribir(BAT_INIT, BIT31 | 1 | if frg { 1 << 16 } else { 0 });
        esperar(chip, "el anillo de búferes", BAT_INIT, BIT31)
    }

    fn bajada_activa(chip: &Chip, activa: bool) -> Result<(), Fallo> {
        if activa {
            poner(chip, BAT_CON1, 0, 1 << 16);
        } else {
            poner(chip, BAT_CON1, 1 << 16, 0);
        }
        esperar(chip, "activar la bajada", BAT_INIT, BIT31)?;
        chip.escribir(BAT_INIT, BIT31);
        esperar(chip, "activar la bajada", BAT_INIT, BIT31)
    }

    fn agregar(chip: &Chip, cuantos: u32, frg: bool) -> Result<(), Fallo> {
        esperar(chip, "ofrecer búferes", BAT_AGREGAR, BIT31)?;
        chip.escribir(BAT_AGREGAR, BIT31 | cuantos & 0xffff | if frg { 1 << 16 } else { 0 });
        esperar(chip, "ofrecer búferes", BAT_AGREGAR, BIT31)
    }

    fn avisos_libres(chip: &Chip, cola: usize, cuantos: u32) -> Result<(), Fallo> {
        esperar(chip, "devolver avisos", PIT_AGREGAR, BIT31)?;
        chip.escribir(PIT_AGREGAR, BIT31 | (cola as u32) << 20 | cuantos & 0x3_ffff);
        esperar(chip, "devolver avisos", PIT_AGREGAR, BIT31)
    }

    pub fn arrancar(&mut self, chip: &Chip) -> Result<(), Fallo> {
        self.bat.armar();
        self.frg.armar();
        self.drb.poner_cero(0, DRBS * 16);
        self.escribe = 0;
        for c in &mut self.bajada {
            c.pit.poner_cero(0, PITS * 16);
            c.lee = 0;
            c.secuencia = 0;
            c.descartar = false;
            c.paquete = Vec::new();
        }
        dma::publicar();

        Self::reiniciar(chip)?;
        Self::interrupciones(chip)?;
        chip.escribir(UL_RESERVA, 0x55);
        poner(chip, BAT_CON1, 0, 1 << 22);
        poner(chip, UMBRALES, 0, 1 << 13);
        Self::parametros(chip);
        Self::iniciar_bat(chip, self.frg.anillo.bus(), FRGS, true)?;
        Self::iniciar_bat(chip, self.bat.anillo.bus(), BATS, false)?;
        for (i, c) in self.bajada.iter().enumerate() {
            let d = c.pit.bus();
            chip.escribir(PIT_CON0, d as u32);
            chip.escribir(PIT_CON4, (d >> 32) as u32);
            poner(chip, PIT_CON1, 0x3_ffff, PITS as u32);
            for r in [PIT_CON2, PIT_CON3, PIT_CON5, PIT_CON6] {
                chip.escribir(r, 0);
            }
            poner(chip, PIT_CON3, 0, 1 << 20);
            esperar(chip, "la cola de avisos", PIT_INIT, BIT31)?;
            chip.escribir(PIT_INIT, BIT31 | (i as u32) << 16 | 1);
            esperar(chip, "la cola de avisos", PIT_INIT, BIT31)?;
        }
        Self::bajada_activa(chip, true)?;
        poner(chip, UMBRALES, 0, BIT31);

        // Subida: solo la cola 0.
        let d = self.drb.bus();
        chip.escribir(UL_BASE, d as u32);
        poner(chip, UL_BASE + 4, 0xffff, (DRBS * 4) as u32);
        chip.escribir(UL_BASE + 8, (d >> 32) as u32);
        poner(chip, UL_ARBITRO, 0x1f << 8, 1 | 1 << 8);

        poner(chip, CFG_FINAL, 0, 1);
        esperar(chip, "el camino de datos", CFG_FINAL, 1)?;
        chip.escribir(UL_INIT_LISTO, 1);
        chip.escribir(DL_INIT_LISTO, 1);
        Self::agregar(chip, (BATS - 1) as u32, false)?;
        Self::agregar(chip, (FRGS - 1) as u32, true)?;
        chip.escribir(L2TISAR0, u32::MAX);
        chip.escribir(APDL_L2TISAR0, u32::MAX);
        chip.escribir(APDL_L2TIMCR, 0xf << 8);
        Ok(())
    }

    pub fn detener(&self, chip: &Chip) -> bool {
        poner(chip, UL_ARBITRO, 0xf << 8, 0);
        let subida = espera::hasta(1_000_000, || chip.leer(UL_OCUPADO) & 1 << 11 == 0);
        let _ = Self::bajada_activa(chip, false);
        let bajada = espera::hasta(1_000_000, || chip.leer(DL_OCUPADO) & 1 << 23 == 0);
        chip.escribir(APDL_L2TIMSR, u32::MAX);
        chip.escribir(UL_L2TIMSR, u32::MAX);
        (subida && bajada) || chip.ausente()
    }

    /// Acusa las causas y entrega los paquetes llegados, con su canal.
    pub fn recibir(&mut self, chip: &Chip, llegados: &mut Vec<(u8, Vec<u8>)>) -> Result<(), Fallo> {
        for r in [APDL_L2TISAR0, L2TISAR0, IP_OCUPADO] {
            let v = chip.leer(r);
            if v != u32::MAX && v != 0 {
                chip.escribir(r, v);
            }
        }
        for (n, c) in self.bajada.iter_mut().enumerate() {
            let escrito = (chip.leer(DLQ_ESCRITO + 0x20 * n as u32) & 0x3_ffff) as usize;
            if escrito >= PITS {
                continue;
            }
            let hay = (escrito + PITS - c.lee) % PITS;
            let mut leidos = 0u32;
            for _ in 0..hay {
                let en = c.lee * 16;
                // El aviso llega con su número de secuencia al final.
                if !espera::hasta(2000, || c.pit.leer32(en + 12) & 0xff == c.secuencia) {
                    self.errores += 1;
                    break;
                }
                dma::recoger();
                let cabecera = c.pit.leer32(en);
                let pie = c.pit.leer32(en + 12);
                if cabecera & 1 != 0 {
                    // Mensaje: empieza un paquete.
                    c.canal = (cabecera >> 16) as u8 & 0x1f;
                    c.descartar = cabecera & BIT31 != 0;
                    c.paquete.clear();
                } else {
                    let largo = (cabecera >> 16) as usize;
                    let direccion = u64::from(c.pit.leer32(en + 4)) | u64::from(c.pit.leer32(en + 8)) << 32;
                    let id = (cabecera >> 3 & 0x1fff) as usize + (((pie >> 8 & 7) as usize) << 13);
                    let de = if cabecera & 4 != 0 { &mut self.frg } else { &mut self.bat };
                    if !de.tomar(id, direccion, largo, &mut c.paquete) {
                        c.descartar = true;
                        self.errores += 1;
                    }
                    if cabecera & 2 == 0 {
                        let p = core::mem::take(&mut c.paquete);
                        if !c.descartar && !p.is_empty() {
                            llegados.push((c.canal, p));
                        }
                        c.descartar = false;
                    }
                }
                c.secuencia = (c.secuencia + 1) % SECUENCIA;
                c.lee = (c.lee + 1) % PITS;
                leidos += 1;
            }
            if leidos > 0 {
                Self::avisos_libres(chip, n, leidos)?;
            }
        }
        for frg in [false, true] {
            let k = if frg { self.frg.recuperar() } else { self.bat.recuperar() };
            if k > 0 {
                Self::agregar(chip, k, frg)?;
            }
        }
        Ok(())
    }

    /// `false` si no cabe.
    pub fn enviar(&mut self, chip: &Chip, canal: u8, paquete: &[u8]) -> Result<bool, Fallo> {
        if paquete.is_empty() || paquete.len() > BUFER_SUBIDA {
            return Err(Fallo::nuevo(controlador::Causa::Argumento, "paquete IP más largo que su búfer"));
        }
        // Lo que el equipo ya leyó (en palabras de 32 bits).
        let lee = (chip.leer(UL_ESTADO) >> 16) as usize / 4;
        if lee >= DRBS {
            return Err(Fallo::protocolo("índice de lectura de subida fuera del anillo"));
        }
        if (lee + DRBS - self.escribe - 1) % DRBS < 2 {
            return Ok(false);
        }
        let largo = paquete.len() as u32;
        let mensaje = self.escribe;
        let datos = (mensaje + 1) % DRBS;
        // Mensaje: tipo 1 y «sigue».
        self.drb.escribir::<u32>(mensaje * 16, 1 | 1 << 2 | largo << 16);
        self.drb.escribir::<u32>(mensaje * 16 + 4, u32::from(canal) << 16);
        self.subida.copiar_a(datos, paquete);
        let d = self.subida.direccion(datos);
        self.drb.escribir::<u32>(datos * 16, largo << 16);
        self.drb.escribir::<u32>(datos * 16 + 4, d as u32);
        self.drb.escribir::<u32>(datos * 16 + 8, (d >> 32) as u32);
        dma::publicar();
        self.escribe = (datos + 1) % DRBS;
        esperar(chip, "la cola de subida", UL_AGREGAR, BIT31)?;
        chip.escribir(UL_AGREGAR, BIT31 | 2 * 4);
        esperar(chip, "la cola de subida", UL_AGREGAR, BIT31)?;
        Ok(true)
    }
}
