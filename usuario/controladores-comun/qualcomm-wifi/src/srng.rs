//! Los anillos SRNG de los 802.11ax y 802.11be: el acceso a sus registros por
//! la ventana del BAR, y los anillos de origen (llena el equipo) y de destino
//! (llena el chip).

use biblioteca::Aparato;
use controlador::Fallo;
use controlador::pci::{Coherente, Dma, Registros, dma};

/// Los registros del chip pasan de 512 KiB: lo que no cabe se ve por ventanas.
const INICIO_VENTANA: u32 = 0x8_0000;
const MASCARA_VENTANA: u32 = 0x7_ffff;
const REGISTRO_VENTANA: usize = 0x310c;
const VENTANA_ACTIVA: u32 = 0x4000_0000;

/// Regiones fijas de QCN9074: el camino de datos y los motores de copia.
const REGION_UMAC: u32 = 0x00a0_0000;
const REGION_CE: u32 = 0x01b8_0000;

pub struct Ventana {
    pub regs: Registros,
    actual: u32,
    /// Las ventanas 2 y 3 quedan puestas en los motores y los datos.
    fija: bool,
}

impl Ventana {
    pub fn nueva(aparato: &Aparato) -> Result<Ventana, Fallo> {
        let regs = Registros::bar(aparato, 0, 2 * INICIO_VENTANA as usize)?;
        Ok(Ventana { regs, actual: 0, fija: false })
    }

    pub fn con_ventanas_fijas(&mut self) {
        let umac = (REGION_UMAC >> 19) & 0x3f;
        let ce = (REGION_CE >> 19) & 0x3f;
        self.regs.escribir32(REGISTRO_VENTANA, VENTANA_ACTIVA | umac << 12 | ce << 6);
        self.fija = true;
        self.actual = u32::MAX;
    }

    /// Después de un reinicio global el chip olvida la ventana puesta.
    pub fn olvidar(&mut self) {
        self.actual = u32::MAX;
        self.fija = false;
    }

    fn lugar(&mut self, reg: u32) -> usize {
        if reg < INICIO_VENTANA {
            return reg as usize;
        }
        let dentro = reg & MASCARA_VENTANA;
        if self.fija {
            let numero = if (reg ^ REGION_UMAC) < MASCARA_VENTANA {
                3
            } else if (reg ^ REGION_CE) < MASCARA_VENTANA {
                2
            } else {
                1
            };
            if numero != 1 {
                return (numero * INICIO_VENTANA + dentro) as usize;
            }
        }
        let ventana = (reg >> 19) & 0x3f;
        if ventana != self.actual {
            let resto = if self.fija { self.regs.leer32(REGISTRO_VENTANA) & 0x3_ffc0 } else { 0 };
            self.regs.escribir32(REGISTRO_VENTANA, VENTANA_ACTIVA | resto | ventana);
            let _ = self.regs.leer32(REGISTRO_VENTANA);
            self.actual = ventana;
        }
        (INICIO_VENTANA + dentro) as usize
    }

    pub fn leer32(&mut self, reg: u32) -> u32 {
        let d = self.lugar(reg);
        self.regs.leer32(d)
    }

    pub fn escribir32(&mut self, reg: u32, v: u32) {
        let d = self.lugar(reg);
        self.regs.escribir32(d, v);
    }

    /// Escribe y lee hasta que quede lo pedido en los bits de `mascara`.
    pub fn fijar(&mut self, reg: u32, valor: u32, mascara: u32) -> bool {
        for _ in 0..10 {
            let v = self.leer32(reg);
            if v & mascara == valor {
                return true;
            }
            self.escribir32(reg, (v & !mascara) | valor);
            controlador::espera::pausa_ms(2);
        }
        self.leer32(reg) & mascara == valor
    }
}

/// Dónde están los punteros que el chip y el equipo se comparten por memoria.
pub struct Punteros {
    /// Los que escribe el chip, por número de anillo.
    lectura: Coherente,
    /// Las cabezas de los anillos que lleva el firmware (LMAC).
    escritura: Coherente,
    /// El primer número de los anillos que lleva el firmware.
    primer_lmac: u16,
    /// El número del anillo de enlaces libres en este chip.
    enlaces: u16,
}

/// El anillo de los descriptores de enlace libres (WBM) en los 802.11ax y en
/// los 802.11be.
pub const ENLACES_LIBRES: u16 = 0x68;
pub const ENLACES_LIBRES_BE: u16 = 120;
const ANILLOS: usize = 256;

impl Punteros {
    pub fn nuevos(dma: &Dma, primer_lmac: u16, enlaces: u16) -> Result<Punteros, Fallo> {
        let lectura = dma.coherente(ANILLOS * 4)?;
        let escritura = dma.coherente(ANILLOS * 4)?;
        lectura.poner_cero(0, ANILLOS * 4);
        escritura.poner_cero(0, ANILLOS * 4);
        Ok(Punteros { lectura, escritura, primer_lmac, enlaces })
    }

    pub fn poner_cero(&self) {
        self.lectura.poner_cero(0, ANILLOS * 4);
        self.escritura.poner_cero(0, ANILLOS * 4);
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Sentido {
    /// El equipo pone, el chip consume.
    Origen,
    /// El chip pone, el equipo consume.
    Destino,
}

/// Lo que se pide de un anillo.
#[derive(Clone, Copy)]
pub struct Pedido {
    pub id: u16,
    pub sentido: Sentido,
    /// Registro de la base (grupo R0).
    pub base: u32,
    /// Registro de la cabeza (grupo R2); la cola está 4 más allá.
    pub cabeza: u32,
    /// Palabras de 32 bits de cada entrada.
    pub palabras: u16,
    pub entradas: u32,
    /// Dirección y dato del aviso MSI.
    pub msi: Option<(u64, u32)>,
    pub lote: u32,
    pub espera_us: u32,
    /// Avisar cuando queden menos entradas que estas (solo origen).
    pub umbral_bajo: u32,
}

pub struct Anillo {
    pub id: u16,
    pub sentido: Sentido,
    memoria: Coherente,
    cabeza_reg: u32,
    /// El lugar de su puntero entre los que lleva el firmware.
    lmac: Option<u16>,
    palabras: u32,
    pub entradas: u32,
    /// Lo que mueve el equipo, en palabras.
    propio: u32,
}

const MISC_SIN_VUELTAS: u32 = 1 << 1;
const MISC_HABILITADO: u32 = 1 << 6;
const MSI_HABILITADO: u32 = 1 << 8;

impl Anillo {
    pub fn nuevo(dma: &Dma, ventana: &mut Ventana, punteros: &Punteros, p: &Pedido) -> Result<Anillo, Fallo> {
        let palabras = u32::from(p.palabras);
        let total = p.entradas.saturating_mul(palabras);
        if p.entradas == 0 || total >= 1 << 20 || usize::from(p.id) >= ANILLOS {
            return Err(Fallo::nuevo(controlador::Causa::Argumento, alloc::format!("anillo {} de {} entradas", p.id, p.entradas)));
        }
        let largo = total as usize * 4;
        let memoria = dma.coherente(largo)?;
        memoria.poner_cero(0, largo);
        let lmac = p.id.checked_sub(punteros.primer_lmac);
        let anillo = Anillo { id: p.id, sentido: p.sentido, memoria, cabeza_reg: p.cabeza, lmac, palabras, entradas: p.entradas, propio: 0 };
        let propio = usize::from(p.id) * 4;
        punteros.lectura.escribir::<u32>(propio, 0);
        punteros.escritura.escribir::<u32>(propio, 0);
        // Los anillos LMAC los programa el firmware con lo que se le dice por HTT.
        if lmac.is_none() {
            anillo.programar(ventana, punteros, p);
        }
        Ok(anillo)
    }

    fn programar(&self, ventana: &mut Ventana, punteros: &Punteros, p: &Pedido) {
        let bus = self.memoria.bus();
        let total = self.entradas * self.palabras;
        let compartido = punteros.lectura.bus() + u64::from(self.id) * 4;
        let lote = p.lote.saturating_mul(self.palabras).min(0x7fff);
        let r0 = p.base;
        // El desplazamiento de MSI es el mismo para origen y destino.
        if let Some((direccion, dato)) = p.msi {
            ventana.escribir32(r0 + 0x48, direccion as u32);
            ventana.escribir32(r0 + 0x4c, ((direccion >> 32) as u32 & 0xff) | MSI_HABILITADO);
            ventana.escribir32(r0 + 0x50, dato);
        }
        ventana.escribir32(r0, bus as u32);
        ventana.escribir32(r0 + 0x04, ((bus >> 32) as u32 & 0xff) | total << 8);
        match self.sentido {
            Sentido::Origen => {
                ventana.escribir32(r0 + 0x08, self.palabras);
                ventana.escribir32(r0 + 0x30, (p.espera_us.min(0xffff) << 16) | lote);
                ventana.escribir32(r0 + 0x34, p.umbral_bajo.saturating_mul(self.palabras) & 0xffff);
                // El de enlaces libres no informa de su cola.
                if self.id != punteros.enlaces {
                    ventana.escribir32(r0 + 0x1c, compartido as u32);
                    ventana.escribir32(r0 + 0x20, (compartido >> 32) as u32);
                }
            }
            Sentido::Destino => {
                ventana.escribir32(r0 + 0x08, u32::from(self.id) << 8 | self.palabras);
                ventana.escribir32(r0 + 0x24, ((p.espera_us >> 3).min(0xffff) << 16) | lote);
                ventana.escribir32(r0 + 0x14, compartido as u32);
                ventana.escribir32(r0 + 0x18, (compartido >> 32) as u32);
            }
        }
        ventana.escribir32(p.cabeza, 0);
        ventana.escribir32(p.cabeza + 4, 0);
        let mut misc = MISC_HABILITADO;
        if self.sentido == Sentido::Origen {
            misc |= MISC_SIN_VUELTAS;
        }
        // En los 802.11be, además, sin el número de anillo en sus avisos.
        if self.id == punteros.enlaces && punteros.enlaces == ENLACES_LIBRES_BE {
            misc |= 1;
        }
        ventana.escribir32(r0 + 0x10, misc);
    }

    pub fn bus(&self) -> u64 {
        self.memoria.bus()
    }

    pub fn palabras(&self) -> u32 {
        self.palabras
    }

    /// El número de la entrada que empieza en el byte `d`.
    pub fn indice(&self, d: usize) -> u32 {
        (d / 4) as u32 / self.palabras
    }

    /// La posición que el otro lado lleva, en palabras y dentro del anillo.
    fn ajena(&self, punteros: &Punteros) -> u32 {
        let v = punteros.lectura.leer32(usize::from(self.id) * 4);
        dma::recoger();
        v % (self.entradas * self.palabras)
    }

    fn avanzar(&self, x: u32) -> u32 {
        (x + self.palabras) % (self.entradas * self.palabras)
    }

    /// Entradas libres de un anillo de origen.
    pub fn libres(&self, punteros: &Punteros) -> u32 {
        let total = self.entradas * self.palabras;
        let cola = self.ajena(punteros);
        let usadas = (self.propio + total - cola) % total / self.palabras;
        (self.entradas - 1).saturating_sub(usadas)
    }

    /// Reserva la siguiente entrada de un anillo de origen y devuelve su byte,
    /// ya puesta en cero.
    pub fn reservar(&mut self, punteros: &Punteros) -> Option<usize> {
        let siguiente = self.avanzar(self.propio);
        if siguiente == self.ajena(punteros) {
            return None;
        }
        let d = self.propio as usize * 4;
        self.propio = siguiente;
        self.memoria.poner_cero(d, self.palabras as usize * 4);
        Some(d)
    }

    /// El byte de la siguiente entrada ya escrita de un anillo de destino.
    pub fn siguiente(&mut self, punteros: &Punteros) -> Option<usize> {
        let cabeza = self.ajena(punteros);
        if cabeza == self.propio {
            return None;
        }
        let d = self.propio as usize * 4;
        self.propio = self.avanzar(self.propio);
        Some(d)
    }

    pub fn escribir(&self, d: usize, palabra: usize, v: u32) {
        self.memoria.escribir::<u32>(d + palabra * 4, v);
    }

    pub fn leer(&self, d: usize, palabra: usize) -> u32 {
        self.memoria.leer32(d + palabra * 4)
    }

    pub fn copiar_a(&self, d: usize, datos: &[u8]) {
        self.memoria.copiar_a(d, datos);
    }

    pub fn copiar_de(&self, d: usize, destino: &mut [u8]) {
        self.memoria.copiar_de(d, destino);
    }

    /// Avisa al otro lado de lo que se puso (origen) o se consumió (destino).
    pub fn publicar(&self, ventana: &mut Ventana, punteros: &Punteros) {
        dma::publicar();
        if let Some(n) = self.lmac {
            let i = usize::from(n) * 4;
            punteros.escritura.escribir::<u32>(i, self.propio);
            dma::publicar();
            return;
        }
        match self.sentido {
            Sentido::Origen => ventana.escribir32(self.cabeza_reg, self.propio),
            Sentido::Destino => ventana.escribir32(self.cabeza_reg + 4, self.propio),
        }
    }

    /// Para el HTT: dónde lee el firmware la cabeza y la cola de un anillo LMAC.
    pub fn direcciones_lmac(&self, punteros: &Punteros) -> (u64, u64) {
        let compartido = punteros.lectura.bus() + u64::from(self.id) * 4;
        let propio = punteros.escritura.bus() + u64::from(self.lmac.unwrap_or(0)) * 4;
        match self.sentido {
            // (cabeza, cola)
            Sentido::Origen => (propio, compartido),
            Sentido::Destino => (compartido, propio),
        }
    }

    /// Registros de un anillo del UMAC, para los anillos que se le cuentan al
    /// firmware por HTT.
    pub fn cabeza_reg(&self) -> u32 {
        self.cabeza_reg
    }
}
