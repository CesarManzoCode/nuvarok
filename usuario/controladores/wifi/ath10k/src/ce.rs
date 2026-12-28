//! El motor de copia (*Copy Engine*) de ath10k por PCIe: anillos de origen y de
//! destino de descriptores de 8 bytes, manejados por registros.
//!
//! Cada casilla de cada anillo tiene su trozo propio de memoria DMA: se copia a
//! él al enviar y de él al recibir.

use alloc::format;
use alloc::vec::Vec;

use controlador::fallo::Causa;
use controlador::pci::dma::{publicar, recoger};
use controlador::pci::{Coherente, Dma, Registros};
use controlador::{Fallo, espera};

// Registros de cada motor, desde su base.
const ORIGEN_BASE: usize = 0x00;
const ORIGEN_TAMANO: usize = 0x04;
const DESTINO_BASE: usize = 0x08;
const DESTINO_TAMANO: usize = 0x0c;
const CONTROL: usize = 0x10;
const ORDEN: usize = 0x18;
const INT_HABILITADAS: usize = 0x2c;
const INT_ESTADO: usize = 0x30;
const ERROR_HABILITADAS: usize = 0x34;
const ERROR_ESTADO: usize = 0x38;
const ORIGEN_ESCRITURA: usize = 0x3c;
const DESTINO_ESCRITURA: usize = 0x40;
const ORIGEN_LECTURA: usize = 0x44;
const DESTINO_LECTURA: usize = 0x48;
const MARCA_ORIGEN: usize = 0x4c;
const MARCA_DESTINO: usize = 0x50;

const COPIA_COMPLETA: u32 = 0x1;
const MARCAS: u32 = 0x1e;
const ERRORES: u32 = 0x7e0;
const DETENER: u32 = 0x1;
const DETENIDO: u32 = 0x8;

/// El descriptor va en dos partes: esta marca pide juntarlo con el siguiente.
const JUNTAR: u16 = 1;
const SIN_INTERRUPCION: u16 = 4;

/// Lo que cambia entre familias de chips.
#[derive(Clone, Copy)]
pub struct Formato {
    /// Máscara y desplazamiento del dato propio en las banderas.
    pub meta_mascara: u16,
    pub meta_bits: u32,
}

struct Anillo {
    desc: Coherente,
    memoria: Coherente,
    entradas: usize,
    trozo: usize,
    escritura: usize,
    lectura: usize,
}

impl Anillo {
    fn nuevo(dma: &Dma, entradas: usize, trozo: usize) -> Result<Anillo, Fallo> {
        debug_assert!(entradas.is_power_of_two());
        let desc = dma.coherente(entradas * 8)?;
        desc.poner_cero(0, entradas * 8);
        let memoria = dma.coherente(entradas * trozo)?;
        Ok(Anillo { desc, memoria, entradas, trozo, escritura: 0, lectura: 0 })
    }

    fn siguiente(&self, i: usize) -> usize {
        (i + 1) & (self.entradas - 1)
    }

    fn libres(&self) -> usize {
        (self.lectura.wrapping_sub(self.escritura + 1)) & (self.entradas - 1)
    }

    fn bus_de(&self, i: usize) -> u32 {
        // La memoria se pidió con DMA de 32 bits.
        (self.memoria.bus() + (i * self.trozo) as u64) as u32
    }
}

pub struct Motor {
    base: usize,
    numero: usize,
    formato: Formato,
    origen: Option<Anillo>,
    destino: Option<Anillo>,
    interrumpe: bool,
}

impl Motor {
    #[allow(clippy::too_many_arguments)]
    pub fn nuevo(
        regs: &Registros,
        dma: &Dma,
        base: usize,
        numero: usize,
        formato: Formato,
        origen: (usize, usize),
        destino: (usize, usize),
        interrumpe: bool,
    ) -> Result<Motor, Fallo> {
        let mut m = Motor { base, numero, formato, origen: None, destino: None, interrumpe };
        m.detener_motor(regs)?;
        if origen.0 != 0 {
            let mut a = Anillo::nuevo(dma, origen.0, origen.1)?;
            a.escritura = regs.leer32(base + ORIGEN_ESCRITURA) as usize & (origen.0 - 1);
            a.lectura = a.escritura;
            regs.escribir32(base + ORIGEN_BASE, a.desc.bus() as u32);
            regs.escribir32(base + ORIGEN_TAMANO, origen.0 as u32);
            // El máximo de un envío, sin intercambiar bytes.
            regs.cambiar32(base + CONTROL, 0x3_ffff, origen.1 as u32);
            regs.cambiar32(base + MARCA_ORIGEN, u32::MAX, origen.0 as u32);
            m.origen = Some(a);
        }
        if destino.0 != 0 {
            let mut a = Anillo::nuevo(dma, destino.0, destino.1)?;
            a.escritura = regs.leer32(base + DESTINO_ESCRITURA) as usize & (destino.0 - 1);
            a.lectura = a.escritura;
            regs.escribir32(base + DESTINO_BASE, a.desc.bus() as u32);
            regs.escribir32(base + DESTINO_TAMANO, destino.0 as u32);
            regs.cambiar32(base + MARCA_DESTINO, u32::MAX, destino.0 as u32);
            m.destino = Some(a);
        }
        Ok(m)
    }

    fn detener_motor(&mut self, regs: &Registros) -> Result<(), Fallo> {
        regs.escribir32(self.base + INT_HABILITADAS, 0);
        regs.escribir32(self.base + ERROR_HABILITADAS, 0);
        regs.cambiar32(self.base + ORDEN, 0, DETENER);
        let base = self.base;
        if !espera::hasta(1000, || regs.leer32(base + ORDEN) & DETENIDO != 0) {
            // Sin transferencias en curso el estado puede no aparecer.
            if regs.ausente(base + ORDEN) {
                return Err(Fallo::ausente("un motor de copia"));
            }
        }
        regs.cambiar32(self.base + ORDEN, DETENER, 0);
        Ok(())
    }

    /// Deja el motor sin anillos (antes de soltar su memoria).
    pub fn soltar(&mut self, regs: &Registros) {
        regs.escribir32(self.base + INT_HABILITADAS, 0);
        regs.escribir32(self.base + ERROR_HABILITADAS, 0);
        regs.cambiar32(self.base + ORDEN, 0, DETENER);
        regs.escribir32(self.base + ORIGEN_BASE, 0);
        regs.escribir32(self.base + ORIGEN_TAMANO, 0);
        regs.escribir32(self.base + DESTINO_BASE, 0);
        regs.escribir32(self.base + DESTINO_TAMANO, 0);
    }

    pub fn habilitar_interrupciones(&self, regs: &Registros) {
        if self.interrumpe {
            regs.escribir32(self.base + INT_HABILITADAS, COPIA_COMPLETA);
            regs.escribir32(self.base + ERROR_HABILITADAS, ERRORES);
        }
    }

    /// Limpia las causas; devuelve los errores que hubiera.
    pub fn limpiar(&self, regs: &Registros) -> u32 {
        let estado = regs.leer32(self.base + INT_ESTADO);
        if estado & (COPIA_COMPLETA | MARCAS) != 0 {
            regs.escribir32(self.base + INT_ESTADO, estado & (COPIA_COMPLETA | MARCAS));
        }
        let errores = regs.leer32(self.base + ERROR_ESTADO) & ERRORES;
        if errores != 0 {
            regs.escribir32(self.base + ERROR_ESTADO, errores);
        }
        errores
    }

    /// Recoge las casillas de origen que el chip ya leyó.
    fn recoger_origen(&mut self, regs: &Registros) {
        if let Some(a) = &mut self.origen {
            let leido = regs.leer32(self.base + ORIGEN_LECTURA);
            if leido != u32::MAX {
                a.lectura = leido as usize & (a.entradas - 1);
            }
        }
    }

    pub fn lugar(&mut self, regs: &Registros) -> usize {
        self.recoger_origen(regs);
        self.origen.as_ref().map_or(0, Anillo::libres)
    }

    fn poner(&mut self, datos: &[u8], meta: u16, juntar: bool) -> Result<(), Fallo> {
        let formato = self.formato;
        let numero = self.numero;
        let Some(a) = &mut self.origen else {
            return Err(Fallo::nuevo(Causa::Argumento, format!("el motor {} no envía", numero)));
        };
        if datos.len() > a.trozo {
            return Err(Fallo::nuevo(Causa::Argumento, format!("motor {}: {} bytes en casillas de {}", numero, datos.len(), a.trozo)));
        }
        let i = a.escritura;
        a.memoria.copiar_a(i * a.trozo, datos);
        let mut banderas = meta << formato.meta_bits & formato.meta_mascara;
        if juntar {
            banderas |= JUNTAR;
        }
        if !self.interrumpe {
            banderas |= SIN_INTERRUPCION;
        }
        a.desc.escribir(i * 8, a.bus_de(i));
        a.desc.escribir(i * 8 + 4, datos.len() as u32 | u32::from(banderas) << 16);
        a.escritura = a.siguiente(i);
        Ok(())
    }

    fn entregar(&self, regs: &Registros) {
        if let Some(a) = &self.origen {
            publicar();
            regs.escribir32(self.base + ORIGEN_ESCRITURA, a.escritura as u32);
        }
    }

    /// Envía `partes` como una sola transferencia.
    pub fn enviar(&mut self, regs: &Registros, partes: &[&[u8]], meta: u16) -> Result<(), Fallo> {
        if self.lugar(regs) < partes.len() {
            return Err(Fallo::nuevo(Causa::Lleno, format!("el motor {} no tiene lugar", self.numero)));
        }
        for (n, p) in partes.iter().enumerate() {
            self.poner(p, meta, n + 1 < partes.len())?;
        }
        self.entregar(regs);
        Ok(())
    }

    /// Envía y espera a que el chip lo lea (arranque: BMI y diagnóstico).
    pub fn enviar_y_esperar(&mut self, regs: &Registros, datos: &[u8], plazo_us: u64) -> Result<(), Fallo> {
        self.enviar(regs, &[datos], 0)?;
        let numero = self.numero;
        let base = self.base;
        let Some(a) = &self.origen else { return Ok(()) };
        let meta = a.escritura;
        let mascara = a.entradas - 1;
        if !espera::hasta(plazo_us, || regs.leer32(base + ORIGEN_LECTURA) as usize & mascara == meta) {
            return Err(Fallo::plazo(&format!(
                "envío por el motor {} (lectura {:#x}, escritura {:#x})",
                numero,
                regs.leer32(base + ORIGEN_LECTURA),
                meta
            )));
        }
        Ok(())
    }

    /// Envía una dirección de bus ajena (ventana de diagnóstico) y espera.
    pub fn enviar_bus(&mut self, regs: &Registros, bus: u32, largo: usize, plazo_us: u64) -> Result<(), Fallo> {
        let numero = self.numero;
        let Some(a) = &mut self.origen else {
            return Err(Fallo::nuevo(Causa::Argumento, format!("el motor {} no envía", numero)));
        };
        let i = a.escritura;
        a.desc.escribir(i * 8, bus);
        a.desc.escribir(i * 8 + 4, largo as u32);
        a.escritura = a.siguiente(i);
        let meta = a.escritura;
        let mascara = a.entradas - 1;
        self.entregar(regs);
        let base = self.base;
        if !espera::hasta(plazo_us, || regs.leer32(base + ORIGEN_LECTURA) as usize & mascara == meta) {
            return Err(Fallo::plazo(&format!("envío de diagnóstico por el motor {}", numero)));
        }
        Ok(())
    }

    /// Ofrece al chip todas las casillas de destino libres.
    pub fn alimentar(&mut self, regs: &Registros) {
        let Some(a) = &mut self.destino else { return };
        let mut alguna = false;
        while a.libres() > 0 {
            let i = a.escritura;
            a.desc.escribir(i * 8, a.bus_de(i));
            a.desc.escribir(i * 8 + 4, 0u32);
            a.escritura = a.siguiente(i);
            alguna = true;
        }
        if alguna {
            publicar();
            regs.escribir32(self.base + DESTINO_ESCRITURA, a.escritura as u32);
        }
    }

    /// Ofrece una dirección de bus ajena como destino (diagnóstico).
    pub fn ofrecer_bus(&mut self, regs: &Registros, bus: u32) {
        let Some(a) = &mut self.destino else { return };
        let i = a.escritura;
        a.desc.escribir(i * 8, bus);
        a.desc.escribir(i * 8 + 4, 0u32);
        a.escritura = a.siguiente(i);
        publicar();
        regs.escribir32(self.base + DESTINO_ESCRITURA, a.escritura as u32);
    }

    /// El largo escrito en la siguiente casilla de destino, si ya llegó.
    fn completado(&mut self) -> Option<usize> {
        let a = self.destino.as_mut()?;
        if a.lectura == a.escritura {
            return None;
        }
        let n = a.desc.leer32(a.lectura * 8 + 4) as usize & 0xffff;
        if n == 0 {
            return None;
        }
        recoger();
        Some(n)
    }

    /// Espera una transferencia en una casilla de diagnóstico.
    pub fn esperar_bus(&mut self, regs: &Registros, plazo_us: u64) -> Result<usize, Fallo> {
        let _ = regs;
        let mut n = None;
        espera::hasta(plazo_us, || {
            n = self.completado();
            n.is_some()
        });
        let numero = self.numero;
        let Some(n) = n else { return Err(Fallo::plazo(&format!("recibir por el motor {}", numero))) };
        if let Some(a) = &mut self.destino {
            a.desc.escribir(a.lectura * 8 + 4, 0u32);
            a.lectura = a.siguiente(a.lectura);
        }
        Ok(n)
    }

    /// Lo recibido, copiado. Vuelve a ofrecer las casillas.
    pub fn recibir(&mut self, regs: &Registros, maximo: usize) -> Vec<Vec<u8>> {
        let mut r = Vec::new();
        while r.len() < maximo {
            let Some(n) = self.completado() else { break };
            let Some(a) = &mut self.destino else { break };
            let mut m = alloc::vec![0u8; n.min(a.trozo)];
            a.memoria.copiar_de(a.lectura * a.trozo, &mut m);
            a.desc.escribir(a.lectura * 8 + 4, 0u32);
            a.lectura = a.siguiente(a.lectura);
            r.push(m);
        }
        if !r.is_empty() {
            self.alimentar(regs);
        }
        r
    }
}
