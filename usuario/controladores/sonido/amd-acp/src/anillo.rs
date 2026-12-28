//! Un flujo: su anillo en memoria del sistema, la tabla con que el ACP lo
//! alcanza, el DMA que lo recorre y la posición.
//!
//! Cada arranque programa el anillo de nuevo y el DMA empieza en su principio:
//! `realinear` pone ahí lo que falta por sonar, sin mover los contadores que ve
//! el servicio.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::tiempo::{Duracion, Instante};
use controlador::familias::sonido::{Formato, Sentido};
use controlador::pci::{Coherente, Dma};
use controlador::{Causa, Fallo, espera};

use crate::acp::Acp;
use crate::enlace::{self, Instancia};
use crate::registros::*;
use crate::sdw;

/// Bytes junto a la posición del DMA que no se tocan (su FIFO).
const GUARDA: u64 = 512;
/// Un DMA en marcha que no avanza en este tiempo está atascado.
const ATASCO_MS: u64 = 500;
/// El anillo de un enlace I²S y el de los micrófonos.
const ANILLO_I2S: usize = 0x1_0000;
const ANILLO_PDM: usize = 0x8000;
/// Cada cuántos bytes marca el DMA (múltiplo de la ráfaga de 64).
const MARCA: u32 = 0x2000;
const RAFAGA: u32 = 0x40;
const FIFO: u32 = 0x100;
const PLAZO_PDM_US: u64 = 100_000;
const PLAZO_DMA_US: u64 = 10_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Camino {
    Pdm,
    I2s(Instancia),
    /// Un puerto de datos de un maestro SoundWire.
    Sdw { instancia: u8, puerto: u8 },
}

impl Camino {
    /// El bloque de registros de su DMA. Dos caminos con el mismo no pueden
    /// andar a la vez.
    pub fn bloque(self, chip: &crate::chip::Chip, sentido: Sentido) -> Option<usize> {
        match self {
            Camino::Pdm => None,
            Camino::I2s(i) => Some(i.dma(chip, sentido)),
            Camino::Sdw { instancia, puerto } => Some(sdw::dma(chip, instancia, puerto)),
        }
    }

    /// La tabla de cada uno, sin que se pisen entre sí ni con las FIFO.
    fn ranura(self, sentido: Sentido) -> usize {
        let entrada = usize::from(sentido == Sentido::Entrada);
        match self {
            Camino::Pdm => 0,
            Camino::I2s(Instancia::Sp) => 1 + entrada,
            Camino::I2s(Instancia::Bt) => 3 + entrada,
            Camino::I2s(Instancia::Hs) => 5 + entrada,
            // SoundWire tiene su propio grupo (`sdw::tabla`).
            Camino::Sdw { .. } => 0,
        }
    }
}

pub struct Anillo {
    pub camino: Camino,
    pub sentido: Sentido,
    pub formato: Formato,
    memoria: Coherente,
    largo: usize,
    cuadro: usize,
    escritos: u64,
    pub reproducidos: u64,
    leidos: u64,
    limpiado: u64,
    desfase: u64,
    /// El contador del DMA la última vez que se miró.
    contador: u64,
    avance: Instante,
    pub corriendo: bool,
    pub vacios: u64,
    pub averia: Option<Fallo>,
    /// Corría al dormir.
    pub corria: bool,
}

impl Anillo {
    pub fn nuevo(acp: &Acp, dma: &Dma, camino: Camino, sentido: Sentido, formato: Formato) -> Result<Anillo, Fallo> {
        let largo = if camino == Camino::Pdm { ANILLO_PDM } else { ANILLO_I2S };
        let memoria = dma.coherente(largo)?;
        memoria.poner_cero(0, largo);
        memoria.vaciar_cache(0, largo);
        let cuadro = formato.bytes_cuadro().max(1);
        Ok(Anillo {
            camino,
            sentido,
            formato,
            memoria,
            // En cuadros enteros: el DMA da la vuelta donde acaba uno.
            largo: largo / cuadro * cuadro,
            cuadro,
            escritos: 0,
            reproducidos: 0,
            leidos: 0,
            limpiado: 0,
            desfase: 0,
            contador: 0,
            avance: Instante::ahora(),
            corriendo: false,
            vacios: 0,
            averia: None,
            corria: false,
        })
    }

    fn contador_hw(&self, acp: &Acp) -> u64 {
        match self.camino {
            Camino::Pdm => acp.posicion(PDM_POS_ALTA, PDM_POS_BAJA),
            Camino::I2s(i) => {
                let base = i.dma(&acp.chip, self.sentido);
                acp.posicion(base + DMA_POS_ALTA, base + DMA_POS_BAJA)
            }
            Camino::Sdw { instancia, puerto } => {
                let base = sdw::dma(&acp.chip, instancia, puerto);
                acp.posicion(base + DMA_POS_ALTA, base + DMA_POS_BAJA)
            }
        }
    }

    /// La tabla de páginas, el anillo y el enlace. No echa a andar nada.
    fn programar(&self, acp: &Acp) -> Result<(), Fallo> {
        let r = &acp.regs;
        let (tabla, ventana) = if let Camino::Sdw { instancia, puerto } = self.camino {
            r.escribir32(ATU_BASE_GRUPO_2, (acp.chip.sram + SDW_TABLA as u32) | ATU_VALIDA);
            r.escribir32(ATU_PAGINA_GRUPO_2, ATU_PAGINAS_4K);
            sdw::tabla(instancia, puerto)
        } else {
            r.escribir32(ATU_BASE_GRUPO_1, acp.chip.sram | ATU_VALIDA);
            r.escribir32(ATU_PAGINA_GRUPO_1, ATU_PAGINAS_4K);
            acp.chip.tabla(self.camino.ranura(self.sentido))
        };
        for pagina in 0..self.memoria.largo() / 4096 {
            let bus = self.memoria.bus_en(pagina * 4096);
            r.escribir32(tabla + pagina * 8, bus as u32);
            r.escribir32(tabla + pagina * 8 + 4, (bus >> 32) as u32 | ATU_VALIDA);
        }
        r.escribir32(ATU_CTRL, 1);
        match self.camino {
            Camino::Pdm => {
                r.escribir32(PDM_CANALES, (self.formato.canales / 2).saturating_sub(1));
                r.escribir32(PDM_DIEZMADO, PDM_DIEZMADO_64);
                r.escribir32(PDM_RING_ADDR, ventana);
                r.escribir32(PDM_RING_SIZE, self.largo as u32);
                r.escribir32(PDM_WATERMARK, MARCA);
            }
            Camino::I2s(i) => {
                let base = i.dma(&acp.chip, self.sentido);
                r.escribir32(base + DMA_ANILLO_DIR, ventana);
                r.escribir32(base + DMA_ANILLO_LARGO, self.largo as u32);
                r.escribir32(base + DMA_FIFO_DIR, i.fifo(&acp.chip, self.sentido));
                r.escribir32(base + DMA_FIFO_LARGO, FIFO);
                r.escribir32(base + DMA_RAFAGA, RAFAGA);
                r.escribir32(base + DMA_MARCA, MARCA);
                let ancho = if self.formato.bits == 16 { TDM_ANCHO_16 } else { TDM_ANCHO_32 };
                r.cambiar32(i.marcha(self.sentido), TDM_ANCHO | TDM_MODO, ancho);
                if acp.chip.acp_amo() {
                    let reloj = enlace::reloj(&acp.chip, self.formato.frecuencia, if self.formato.bits == 16 { 16 } else { 32 }).ok_or_else(|| {
                        Fallo::nuevo(Causa::NoSoportado, format!("no hay divisor para {} Hz de {} bits", self.formato.frecuencia, self.formato.bits))
                    })?;
                    r.escribir32(i.mstrclkgen(), reloj);
                }
            }
            Camino::Sdw { instancia, puerto } => {
                let base = sdw::dma(&acp.chip, instancia, puerto);
                r.escribir32(base + DMA_ANILLO_LARGO, self.largo as u32);
                r.escribir32(base + DMA_ANILLO_DIR, ventana);
                r.escribir32(base + DMA_FIFO_DIR, sdw::fifo(instancia, puerto));
                r.escribir32(base + DMA_RAFAGA, RAFAGA);
                r.escribir32(base + DMA_FIFO_LARGO, FIFO);
                r.escribir32(base + DMA_MARCA, MARCA);
            }
        }
        Ok(())
    }

    pub fn iniciar(&mut self, acp: &Acp) -> Result<(), Fallo> {
        if self.corriendo {
            return Ok(());
        }
        if let Some(a) = &self.averia {
            return Err(a.clone());
        }
        self.realinear();
        self.programar(acp)?;
        self.contador = self.contador_hw(acp);
        let r = &acp.regs;
        match self.camino {
            Camino::Pdm => {
                r.escribir32(PDM_RELOJ, PDM_RELOJ_NORMAL);
                r.cambiar32(PDM_MISC, PDM_GANANCIA, PDM_GANANCIA);
                r.escribir32(PDM_ENABLE, 1);
                r.escribir32(PDM_DMA_ENABLE, 1);
                espera::bits("arrancar el DMA de PDM (ACP_WOV_PDM_DMA_ENABLE)", PLAZO_PDM_US, PDM_DMA_ANDANDO, PDM_DMA_ANDANDO, || {
                    r.leer32(PDM_DMA_ENABLE)
                })?;
            }
            Camino::I2s(i) => {
                r.cambiar32(i.marcha(self.sentido), 0, TDM_ANDA);
                r.escribir32(i.ier(), 1);
            }
            Camino::Sdw { instancia, puerto } => {
                let en = sdw::habilitar(&acp.chip, instancia, puerto);
                r.escribir32(en, 1);
                espera::bits("arrancar el DMA de SoundWire", PLAZO_DMA_US, u32::MAX, 1, || r.leer32(en + 4))?;
            }
        }
        self.corriendo = true;
        self.avance = Instante::ahora();
        Ok(())
    }

    pub fn detener(&mut self, acp: &Acp) {
        if !self.corriendo {
            return;
        }
        self.contar(acp);
        self.corriendo = false;
        let r = &acp.regs;
        match self.camino {
            Camino::Pdm => {
                if r.leer32(PDM_DMA_ENABLE) & 1 != 0 {
                    r.escribir32(PDM_DMA_ENABLE, PDM_DMA_ANDANDO);
                    if !espera::hasta(PLAZO_PDM_US, || r.leer32(PDM_DMA_ENABLE) & PDM_DMA_ANDANDO == 0) {
                        self.averia = Some(Fallo::plazo(&format!(
                            "parar el DMA de PDM (ACP_WOV_PDM_DMA_ENABLE = {:#x})",
                            r.leer32(PDM_DMA_ENABLE)
                        )));
                    }
                }
                r.escribir32(PDM_ENABLE, 0);
                r.escribir32(PDM_FIFO_FLUSH, 1);
            }
            Camino::I2s(i) => {
                r.cambiar32(i.marcha(self.sentido), TDM_ANDA, 0);
                let otro = if self.sentido == Sentido::Salida { Sentido::Entrada } else { Sentido::Salida };
                if r.leer32(i.marcha(otro)) & TDM_ANDA == 0 {
                    r.escribir32(i.ier(), 0);
                }
            }
            Camino::Sdw { instancia, puerto } => {
                let en = sdw::habilitar(&acp.chip, instancia, puerto);
                r.escribir32(en, 0);
                if !espera::hasta(PLAZO_DMA_US, || r.leer32(en + 4) == 0) {
                    self.averia = Some(Fallo::plazo(&format!("parar el DMA de SoundWire (estado {:#x})", r.leer32(en + 4))));
                }
            }
        }
    }

    /// Avanza los contadores con lo que movió el DMA.
    fn contar(&mut self, acp: &Acp) {
        let ahora = self.contador_hw(acp);
        // Si el contador volvió a empezar, lo que marca es lo movido desde ahí.
        let movido = if ahora >= self.contador { ahora - self.contador } else { ahora };
        self.contador = ahora;
        if movido != 0 {
            self.reproducidos = self.reproducidos.saturating_add(movido);
            self.avance = Instante::ahora();
        }
    }

    pub fn actualizar(&mut self, acp: &Acp) {
        if !self.corriendo {
            return;
        }
        self.contar(acp);
        if Instante::ahora().duracion_desde(self.avance) >= Duracion::desde_ms(ATASCO_MS) && self.averia.is_none() {
            let texto = format!(
                "el DMA del flujo no avanza desde hace {} ms: {}; contador {}, escritos {}",
                ATASCO_MS,
                self.registros(acp),
                self.contador,
                self.escritos
            );
            self.detener(acp);
            self.averia = Some(Fallo::nuevo(Causa::PlazoVencido, texto));
            return;
        }
        if self.sentido == Sentido::Entrada {
            return;
        }
        if self.reproducidos > self.escritos {
            self.vacios = self.vacios.saturating_add(1);
            let cuadro = self.cuadro as u64;
            self.escritos = (self.reproducidos + GUARDA).div_ceil(cuadro) * cuadro;
        }
        // Lo sonado vuelve a cero: una mezcla atrasada da silencio y no un eco.
        let objetivo = self.reproducidos.saturating_sub(GUARDA);
        if objetivo > self.limpiado {
            let desde = self.limpiado.max(objetivo.saturating_sub(self.largo as u64));
            self.en_anillo(desde, (objetivo - desde) as usize, |memoria, pos, n, _| {
                memoria.poner_cero(pos, n);
                memoria.vaciar_cache(pos, n);
            });
            self.limpiado = objetivo;
        }
    }

    /// Los registros que dicen por qué no anda.
    fn registros(&self, acp: &Acp) -> String {
        let r = &acp.regs;
        match self.camino {
            Camino::Pdm => format!(
                "PDM_ENABLE = {:#x}, PDM_DMA_ENABLE = {:#x}, anillo {:#x}+{:#x}, ATU_CTRL = {:#x}",
                r.leer32(PDM_ENABLE),
                r.leer32(PDM_DMA_ENABLE),
                r.leer32(PDM_RING_ADDR),
                r.leer32(PDM_RING_SIZE),
                r.leer32(ATU_CTRL)
            ),
            Camino::I2s(i) => {
                let base = i.dma(&acp.chip, self.sentido);
                format!(
                    "I2S {}: IER = {:#x}, {} = {:#x}, anillo {:#x}+{:#x}, MSTRCLKGEN = {:#x}{}",
                    i.nombre(),
                    r.leer32(i.ier()),
                    if self.sentido == Sentido::Salida { "ITER" } else { "IRER" },
                    r.leer32(i.marcha(self.sentido)),
                    r.leer32(base + DMA_ANILLO_DIR),
                    r.leer32(base + DMA_ANILLO_LARGO),
                    r.leer32(i.mstrclkgen()),
                    if acp.chip.acp_amo() { "" } else { " (los relojes los pone el códec)" }
                )
            }
            Camino::Sdw { instancia, puerto } => {
                let base = sdw::dma(&acp.chip, instancia, puerto);
                let en = sdw::habilitar(&acp.chip, instancia, puerto);
                format!(
                    "SoundWire {} puerto {}: EN = {:#x}, estado {:#x}, anillo {:#x}+{:#x}, ATU_CTRL = {:#x}",
                    instancia,
                    puerto,
                    r.leer32(en),
                    r.leer32(en + 4),
                    r.leer32(base + DMA_ANILLO_DIR),
                    r.leer32(base + DMA_ANILLO_LARGO),
                    r.leer32(ATU_CTRL)
                )
            }
        }
    }

    /// Recorre `largo` bytes del anillo desde el byte absoluto `desde`, en uno o
    /// dos tramos: `(memoria, posición, bytes, cuántos van antes)`.
    fn en_anillo(&self, desde: u64, largo: usize, mut hacer: impl FnMut(&Coherente, usize, usize, usize)) {
        let mut falta = largo.min(self.largo);
        let mut pos = (desde.wrapping_add(self.desfase) % self.largo as u64) as usize;
        let mut hechos = 0;
        while falta > 0 {
            let n = falta.min(self.largo - pos);
            hacer(&self.memoria, pos, n, hechos);
            hechos += n;
            falta -= n;
            pos = 0;
        }
    }

    fn realinear(&mut self) {
        let largo = self.largo as u64;
        let pendientes = if self.sentido == Sentido::Salida {
            self.escritos.saturating_sub(self.reproducidos).min(largo) as usize
        } else {
            0
        };
        let mut copia = alloc::vec![0u8; pendientes];
        self.en_anillo(self.reproducidos, pendientes, |memoria, pos, n, antes| {
            memoria.copiar_de(pos, &mut copia[antes..antes + n]);
        });
        self.memoria.poner_cero(0, self.largo);
        self.desfase = (largo - self.reproducidos % largo) % largo;
        self.en_anillo(self.reproducidos, pendientes, |memoria, pos, n, antes| {
            memoria.copiar_a(pos, &copia[antes..antes + n]);
        });
        self.memoria.vaciar_cache(0, self.largo);
        self.limpiado = self.reproducidos;
        if self.sentido == Sentido::Entrada {
            self.leidos = self.reproducidos;
        }
    }

    pub fn escritos(&self) -> u64 {
        self.escritos
    }

    pub fn libres(&self) -> usize {
        let ocupados = self.escritos.saturating_sub(self.reproducidos);
        let guarda = if self.corriendo { GUARDA } else { 0 };
        let libre = (self.largo as u64).saturating_sub(ocupados).saturating_sub(guarda) as usize;
        libre / self.cuadro * self.cuadro
    }

    pub fn escribir(&mut self, datos: &[u8]) -> usize {
        if self.sentido != Sentido::Salida {
            return 0;
        }
        let n = datos.len().min(self.libres()) / self.cuadro * self.cuadro;
        self.en_anillo(self.escritos, n, |memoria, pos, bytes, antes| {
            memoria.copiar_a(pos, &datos[antes..antes + bytes]);
            memoria.vaciar_cache(pos, bytes);
        });
        self.escritos = self.escritos.saturating_add(n as u64);
        self.limpiado = self.limpiado.max(self.escritos.saturating_sub(self.largo as u64));
        n
    }

    /// Agrega lo capturado; devuelve los bytes que ya se habían pisado.
    pub fn leer(&mut self, destino: &mut Vec<u8>) -> u64 {
        if self.sentido != Sentido::Entrada {
            return 0;
        }
        let cuadro = self.cuadro as u64;
        let hasta = self.reproducidos.saturating_sub(GUARDA) / cuadro * cuadro;
        let tope = (self.largo as u64).saturating_sub(GUARDA) / cuadro * cuadro;
        let mut perdidos = 0;
        if hasta.saturating_sub(self.leidos) > tope {
            perdidos = hasta - self.leidos - tope;
            self.leidos = hasta - tope;
        }
        let n = hasta.saturating_sub(self.leidos) as usize;
        let inicio = destino.len();
        destino.resize(inicio + n, 0);
        self.en_anillo(self.leidos, n, |memoria, pos, bytes, antes| {
            memoria.vaciar_cache(pos, bytes);
            memoria.copiar_de(pos, &mut destino[inicio + antes..inicio + antes + bytes]);
        });
        self.leidos += n as u64;
        perdidos
    }

    pub fn descripcion(&self) -> String {
        let camino = match self.camino {
            Camino::Pdm => String::from("micrófonos PDM"),
            Camino::I2s(i) => format!("I2S {}", i.nombre()),
            Camino::Sdw { instancia, puerto } => format!("SoundWire {} puerto {}", instancia, puerto),
        };
        format!(
            "{} ({}): anillo de {} bytes en la dirección de bus {:#x}, {} vacíos",
            camino,
            if self.sentido == Sentido::Salida { "salida" } else { "entrada" },
            self.largo,
            self.memoria.bus(),
            self.vacios
        )
    }
}
