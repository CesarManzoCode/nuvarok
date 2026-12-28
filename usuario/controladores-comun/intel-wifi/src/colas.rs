//! Las colas de envío.
//!
//! En la primera generación hay un número fijo, con anillos que se dan al
//! encender y un planificador (SCD) que las reparte entre los canales de radio.
//! En la segunda se piden al firmware de a una. En las dos, un descriptor dice
//! dónde está la orden, la cabecera y los datos de cada trama, y una tabla aparte
//! cuánto va a ocupar en el aire.

use alloc::format;
use alloc::vec::Vec;

use biblioteca::tiempo::monotonico;
use controlador::espera;
use controlador::pci::dma::publicar;
use controlador::pci::{Coherente, Dma, Tramos};
use controlador::{Causa, Fallo};

use crate::chip::{Familia, Mac};
use crate::reg::*;
use crate::transporte::Transporte;

const PAGINA: usize = 4096;
/// Lo que el chip puede reescribir de una orden: va siempre en un buffer aparte.
pub(crate) const PRIMERO: usize = 20;
const HUECO_PRIMERO: usize = 64;
/// Entradas por cola en la tabla de tamaños de la primera generación: 256 y las
/// 64 primeras repetidas.
const TABLA_GEN1: usize = 320;
const PAGINAS_BLOQUE: usize = 64;
const PAGINAS_MAX: usize = 3072;

/// Páginas para las tramas que esperan salir, repartidas entre todas las colas.
#[derive(Default)]
pub(crate) struct Paginas {
    bloques: Vec<Tramos>,
    libres: Vec<usize>,
}

impl Paginas {
    fn tomar(&mut self, dma: &Dma) -> Result<usize, Fallo> {
        if let Some(p) = self.libres.pop() {
            return Ok(p);
        }
        let primera = self.bloques.len() * PAGINAS_BLOQUE;
        if primera >= PAGINAS_MAX {
            return Err(Fallo::nuevo(Causa::Lleno, "todas las páginas de envío están en uso"));
        }
        self.bloques.push(dma.tramos(PAGINAS_BLOQUE * PAGINA)?);
        self.libres.extend((primera + 1..primera + PAGINAS_BLOQUE).rev());
        Ok(primera)
    }

    fn donde(&self, pagina: usize) -> Result<(&Tramos, usize, u64), Fallo> {
        let d = pagina % PAGINAS_BLOQUE * PAGINA;
        self.bloques
            .get(pagina / PAGINAS_BLOQUE)
            .and_then(|b| b.bus_en(d).map(|bus| (b, d, bus)))
            .ok_or_else(|| Fallo::protocolo("página de envío que no existe"))
    }
}

/// Una trama que ya salió de la cola.
#[derive(Clone, Copy, Debug)]
pub struct Ficha {
    /// Lo que puso quien la mandó.
    pub ficha: u64,
    /// Su lugar en el anillo.
    pub indice: usize,
}

/// Páginas de más que puede llevar una trama: un A-MSDU llega a 11454 bytes.
const DE_MAS: usize = 3;
/// Lo que va en cada una; el largo de un trozo no llega a 4096 en los de 12 bits.
const EN_PAGINA: usize = 4092;

struct Puesto {
    ficha: u64,
    pagina: usize,
    mas: [Option<usize>; DE_MAS],
    estacion: u8,
}

pub(crate) struct Cola {
    pub(crate) anillo: Coherente,
    primeros: Coherente,
    bytes: Option<Coherente>,
    /// Entradas; potencia de 2.
    n: usize,
    pub(crate) escribe: u32,
    lee: u32,
    puestos: Vec<Option<Puesto>>,
    usada: bool,
    /// Cuándo avanzó por última vez, estando llena de algo.
    desde: i64,
}

/// Dónde la orden de envío guarda la dirección de su propio «rasguño», el campo
/// que el chip reescribe al reintentar. Desplazamientos dentro de la orden.
#[derive(Clone, Copy, Debug)]
pub struct Rasguno {
    pub puntero: usize,
    pub campo: usize,
}

/// Una trama para mandar.
pub struct Salida<'a> {
    pub cola: usize,
    /// La orden de envío, sin la cabecera de orden.
    pub orden: &'a [u8],
    /// La cabecera 802.11 (con la del cifrado, si la trama la trae).
    pub cabecera: &'a [u8],
    pub datos: &'a [u8],
    /// Bytes que va a ocupar: con lo que el chip agregue, en la primera
    /// generación; los de la trama, en la segunda.
    pub en_el_aire: usize,
    pub estacion: u8,
    pub rasguno: Option<Rasguno>,
    /// Lleva varias tramas dentro: no se rellena hasta una palabra.
    pub amsdu: bool,
    pub ficha: u64,
}

/// Cómo se configura una cola de la primera generación por registros.
#[derive(Clone, Copy, Debug)]
pub struct Reparto {
    pub fifo: u8,
    pub estacion: u8,
    pub tid: u8,
    pub agregada: bool,
    /// Tramas en el aire a la vez.
    pub limite: u8,
}

/// Una cola nueva de la segunda generación, para pedírsela al firmware.
#[derive(Clone, Copy, Debug)]
pub struct Pedida {
    pub anillo: u64,
    pub tabla: u64,
    /// El tamaño como lo quiere la orden: log2 menos 3.
    pub tamano: u8,
}

/// Una cola pedida que todavía no tiene número.
pub struct EnTramite(Cola);

impl Cola {
    fn nueva(dma: &Dma, mac: &Mac, n: usize) -> Result<Cola, Fallo> {
        let tabla = match mac.familia {
            f if !mac.gen2() || f < Familia::S22000 => 0,
            Familia::S22000 => TABLA_GEN1,
            Familia::Ax210 => 1024,
            _ => 4096,
        };
        let mut puestos = Vec::new();
        puestos.resize_with(n, || None);
        Ok(Cola {
            anillo: dma.coherente(n * descriptor(mac))?,
            primeros: dma.coherente(n * HUECO_PRIMERO)?,
            bytes: if tabla == 0 { None } else { Some(dma.coherente(tabla * 2)?) },
            n,
            escribe: 0,
            lee: 0,
            puestos,
            usada: false,
            desde: 0,
        })
    }

    /// La cola de órdenes de la segunda generación.
    pub(crate) fn de_ordenes(dma: &Dma, mac: &Mac) -> Result<Cola, Fallo> {
        // En la primera, todos los anillos son de 256 aunque se usen menos.
        Cola::nueva(dma, mac, if mac.gen2() { mac.ordenes() } else { 256 })
    }

    fn enteros(&self, mac: &Mac) -> u32 {
        // Hasta la serie 22000 los índices dan la vuelta en 256.
        if mac.familia >= Familia::Ax210 { 0x1_0000 } else { 256 }
    }

    pub(crate) fn avanzar(&mut self, mac: &Mac) {
        self.escribe = (self.escribe + 1) % self.enteros(mac);
    }

    pub(crate) fn puesto(&self) -> usize {
        self.escribe as usize % self.n
    }

    fn ocupados(&self, mac: &Mac) -> usize {
        let vuelta = self.enteros(mac);
        ((self.escribe + vuelta - self.lee) % vuelta) as usize
    }

    pub(crate) fn reiniciar(&mut self) {
        self.anillo.poner_cero(0, self.anillo.largo());
        self.escribe = 0;
        self.lee = 0;
        self.usada = false;
    }

    /// Escribe el descriptor del lugar `i` con esos trozos y devuelve cuántos
    /// bytes de él se usan.
    pub(crate) fn describir(&self, mac: &Mac, i: usize, trozos: &[(u64, usize)]) -> usize {
        let base = i * descriptor(mac);
        let mut d = [0u8; 256];
        let usados;
        if mac.gen2() {
            d[..2].copy_from_slice(&(trozos.len() as u16).to_le_bytes());
            for (n, (bus, largo)) in trozos.iter().enumerate() {
                let en = 2 + 10 * n;
                d[en..en + 2].copy_from_slice(&(*largo as u16).to_le_bytes());
                d[en + 2..en + 10].copy_from_slice(&bus.to_le_bytes());
            }
            usados = 2 + 10 * trozos.len();
        } else {
            d[3] = trozos.len() as u8;
            for (n, (bus, largo)) in trozos.iter().enumerate() {
                let en = 4 + 6 * n;
                let alto = (*largo as u16) << 4 | (bus >> 32 & 0xf) as u16;
                d[en..en + 4].copy_from_slice(&(*bus as u32).to_le_bytes());
                d[en + 4..en + 6].copy_from_slice(&alto.to_le_bytes());
            }
            usados = 4 + 6 * trozos.len();
        }
        self.anillo.copiar_a(base, &d[..descriptor(mac)]);
        usados
    }

    /// Copia el comienzo de la orden a su buffer aparte y da su dirección.
    pub(crate) fn poner_primero(&self, i: usize, datos: &[u8]) -> u64 {
        self.primeros.copiar_a(i * HUECO_PRIMERO, datos);
        self.primeros.bus_en(i * HUECO_PRIMERO)
    }
}

pub(crate) fn descriptor(mac: &Mac) -> usize {
    if mac.gen2() { 256 } else { 128 }
}

/// El tamaño de un anillo como se le dice al firmware.
pub(crate) fn tamano(n: usize) -> u8 {
    n.trailing_zeros().saturating_sub(3) as u8
}

impl Transporte {
    /// Apunta en `HBUS_WRPTR` hasta dónde está llena la cola.
    pub(crate) fn publicar_indice(&mut self, cola: usize, indice: u32) {
        publicar();
        if self.mac.gen2() {
            self.r.escribir32(HBUS_WRPTR, indice | (cola as u32) << 16);
        } else if self.mac.sombra || self.tomas > 0 {
            self.r.escribir32(HBUS_WRPTR, indice | (cola as u32) << 8);
        } else {
            // Sin registros sombra, la escritura se pierde con el chip dormido.
            let _ = self.con_nic(|t| t.r.escribir32(HBUS_WRPTR, indice | (cola as u32) << 8));
        }
    }

    /// El chip despertó: pudo perderse algún índice.
    pub(crate) fn repetir_indices(&mut self) {
        if self.mac.gen2() || self.mac.sombra {
            return;
        }
        self.reponer_rx();
        let indices: Vec<(usize, u32)> = self.colas.iter().filter(|(_, c)| c.usada).map(|(n, c)| (*n, c.escribe)).collect();
        for (n, i) in indices {
            self.publicar_indice(n, i);
        }
        if let Some(i) = self.ordenes.as_ref().map(|o| o.cola.escribe) {
            self.publicar_indice(self.trato.cola_ordenes, i);
        }
    }

    /// Da al chip todos los anillos de la primera generación, con el
    /// planificador quieto.
    pub(crate) fn preparar_tx(&mut self) -> Result<(), Fallo> {
        let mac = self.mac;
        if self.tabla_bytes.is_none() {
            self.tabla_bytes = Some(self.dma.coherente(mac.colas * TABLA_GEN1 * 2)?);
            self.tibio = Some(self.dma.coherente(PAGINA)?);
        }
        for n in 0..mac.colas {
            if n != self.trato.cola_ordenes && !self.colas.contains_key(&n) {
                self.colas.insert(n, Cola::nueva(&self.dma, &mac, 256)?);
            }
        }
        self.preparar_ordenes()?;
        let mut anillos: Vec<(usize, u64)> = Vec::new();
        for (n, c) in self.colas.iter_mut() {
            c.reiniciar();
            anillos.push((*n, c.anillo.bus()));
        }
        if let Some(o) = &self.ordenes {
            anillos.push((self.trato.cola_ordenes, o.cola.anillo.bus()));
        }
        if let Some(t) = &self.tabla_bytes {
            t.poner_cero(0, t.largo());
        }
        let tibio = self.tibio.as_ref().map_or(0, |t| t.bus());
        self.con_nic(|t| {
            t.poner_prph(SCD_TXFACT, 0);
            t.r.escribir32(FH_KW_ADDR, (tibio >> 4) as u32);
            for (n, bus) in anillos {
                t.r.escribir32(fh_cbbc(n), (bus >> 8) as u32);
            }
            let mas = if mac.colas > 20 { SCD_GP_31_COLAS } else { 0 };
            t.cambiar_prph(SCD_GP_CTRL, 0, SCD_GP_AUTO_ACTIVE | mas);
        })
    }

    /// El firmware ya vive: arranca el planificador y los canales de envío.
    pub(crate) fn empezar_tx(&mut self) -> Result<(), Fallo> {
        let mac = self.mac;
        self.scd = self.leer_prph(SCD_SRAM_BASE)?;
        let fin = traduce(mac.colas);
        let mut ceros = Vec::new();
        ceros.resize((fin.saturating_sub(SCD_MEM_CONTEXTO) / 4) as usize, 0u32);
        self.escribir_memoria(self.scd.wrapping_add(SCD_MEM_CONTEXTO), &ceros)?;
        let tabla = self.tabla_bytes.as_ref().map_or(0, |t| t.bus());
        self.con_nic(|t| {
            t.poner_prph(SCD_DRAM_BASE, (tabla >> 10) as u32);
            if mac.sin_cadena_extendida {
                t.poner_prph(SCD_CHAINEXT_EN, 0);
            }
        })?;
        let (cola, fifo) = (self.trato.cola_ordenes, self.trato.fifo_ordenes);
        self.repartir(cola, 0, Reparto { fifo, estacion: 0xff, tid: 8, agregada: false, limite: 64 })?;
        self.con_nic(|t| {
            t.poner_prph(SCD_TXFACT, 0xff);
            for canal in 0..FH_TX_CANALES {
                t.r.escribir32(fh_tx_config(canal), FH_TX_ENABLE | FH_TX_CREDIT);
            }
            t.r.cambiar32(FH_TX_CHICKEN, 0, FH_CHICKEN_AUTO_RETRY);
            if mac.familia < Familia::S8000 {
                t.cambiar_prph(APMG_PCIDEV_STT, APMG_L1_ACT_DIS, 0);
            }
        })
    }

    pub(crate) fn parar_tx(&mut self) {
        let quieto = self.con_nic(|t| {
            t.poner_prph(SCD_TXFACT, 0);
            for canal in 0..FH_TX_CANALES {
                t.r.escribir32(fh_tx_config(canal), 0);
            }
            // Un bit por canal, desde el 16.
            espera::hasta(5000, || t.r.leer32(FH_TSSR_TX_STATUS) & 0x00ff_0000 == 0x00ff_0000)
        });
        if let Ok(false) = quieto {
            let v = self.r.leer32(FH_TSSR_TX_STATUS);
            self.nota(format!("los canales de envío no se detuvieron en 5 ms ({:#010x})", v));
        }
    }

    /// Activa una cola por registros: la de órdenes, y todas en los DVM.
    fn repartir(&mut self, cola: usize, ssn: u16, c: Reparto) -> Result<(), Fallo> {
        let ordenes = cola == self.trato.cola_ordenes;
        let activa = ordenes && self.trato.activa_planificador;
        let ssn = if c.agregada { u32::from(ssn) } else { 0 };
        let scd = self.scd;
        self.con_nic(|t| {
            if activa {
                t.poner_prph(SCD_EN_CTRL, 0);
            }
            t.poner_prph(scd_estado(cola), 1 << 19);
            if !ordenes {
                t.cambiar_prph(SCD_CHAIN_SEL, 0, 1u32.checked_shl(cola as u32).unwrap_or(0));
            }
            let bit = 1u32.checked_shl(cola as u32).unwrap_or(0);
            if c.agregada {
                t.cambiar_prph(SCD_AGGR_SEL, 0, bit);
            } else {
                t.cambiar_prph(SCD_AGGR_SEL, bit, 0);
            }
        })?;
        if c.agregada {
            let en = scd.wrapping_add(traduce(cola));
            let par = self.leer_memoria(en, 1)?.first().copied().unwrap_or(0);
            let quien = u32::from(c.estacion) << 4 | u32::from(c.tid);
            let quien = quien & 0x1ff;
            let nuevo = if cola & 1 == 1 { quien << 16 | par & 0xffff } else { quien | par & 0xffff_0000 };
            self.escribir_memoria(en, &[nuevo])?;
        }
        self.con_nic(|t| {
            t.r.escribir32(HBUS_WRPTR, ssn & 0xff | (cola as u32) << 8);
            t.poner_prph(scd_lee(cola), ssn);
        })?;
        let limite = u32::from(c.limite) & 0x7f;
        self.escribir_memoria(scd.wrapping_add(SCD_MEM_CONTEXTO + 8 * cola as u32), &[0, limite | limite << 16])?;
        self.con_nic(|t| {
            t.poner_prph(scd_estado(cola), 1 << 3 | u32::from(c.fifo) | 1 << 4 | 0x017f_0000);
            if activa {
                t.poner_prph(SCD_EN_CTRL, 1u32.checked_shl(cola as u32).unwrap_or(0));
            }
        })
    }

    /// Pone en uso una cola de la primera generación desde el número de
    /// secuencia `ssn`. Sin `reparto`, al planificador lo configura el firmware
    /// con una orden que manda quien llama; devuelve el número con que hacerlo,
    /// que en algunos chips se corre en uno.
    pub fn usar_cola(&mut self, cola: usize, ssn: u16, reparto: Option<Reparto>) -> Result<u16, Fallo> {
        let mac = self.mac;
        let mut ssn = ssn;
        match reparto {
            Some(c) => self.repartir(cola, ssn, c)?,
            None => {
                let escribe = self.colas.get(&cola).map_or(0, |c| c.escribe);
                let salto = u32::from(ssn).wrapping_sub(escribe);
                // Un salto justo de 64 deja al planificador creyéndose vacío.
                if !mac.rfh() && salto & 0x3f == 0 && u32::from(ssn) != escribe {
                    ssn = ssn.wrapping_add(1);
                }
                self.publicar_indice(cola, u32::from(ssn) & 0xff);
            }
        }
        let c = self.colas.get_mut(&cola).ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("no hay cola {}", cola)))?;
        let desde = if reparto.is_some_and(|r| !r.agregada) { 0 } else { u32::from(ssn) & 0xff };
        c.escribe = desde;
        c.lee = desde;
        c.usada = true;
        Ok(ssn)
    }

    /// Deja de usar una cola. Devuelve lo que no llegó a salir.
    pub fn dejar_cola(&mut self, cola: usize, por_registros: bool) -> Result<Vec<Ficha>, Fallo> {
        if self.mac.gen2() {
            let fichas = self.vaciar_cola(cola);
            self.colas.remove(&cola);
            return Ok(fichas);
        }
        if por_registros && !self.ausente {
            let scd = self.scd;
            self.escribir_prph(scd_estado(cola), 1 << 19)?;
            self.escribir_memoria(scd.wrapping_add(SCD_MEM_TX_STTS + 16 * cola as u32), &[0; 4])?;
        }
        let fichas = self.vaciar_cola(cola);
        if let Some(c) = self.colas.get_mut(&cola) {
            c.usada = false;
        }
        Ok(fichas)
    }

    /// Prepara una cola de la segunda generación de hasta `n` tramas. Hay que
    /// pedírsela al firmware con los datos que devuelve y después `instalar_cola`.
    pub fn pedir_cola(&mut self, n: usize) -> Result<(EnTramite, Pedida), Fallo> {
        let tope = match self.mac.familia {
            Familia::S22000 => 256,
            Familia::Ax210 => 1024,
            _ => 4096,
        };
        let mut n = n.min(tope).max(16);
        n = if n.is_power_of_two() { n } else { n.next_power_of_two() / 2 };
        // El primer paso de BZ solo sabe con la tabla entera.
        if self.mac.familia == Familia::Bz && self.id.paso == 0 {
            n = 4096;
        }
        loop {
            match Cola::nueva(&self.dma, &self.mac, n) {
                Ok(c) => {
                    let tabla = c.bytes.as_ref().map_or(0, |b| b.bus());
                    let pedida = Pedida { anillo: c.anillo.bus(), tabla, tamano: tamano(n) };
                    return Ok((EnTramite(c), pedida));
                }
                Err(_) if n > 64 => n /= 2,
                Err(f) => return Err(f.en("memoria para una cola de envío")),
            }
        }
    }

    pub fn instalar_cola(&mut self, tramite: EnTramite, numero: usize, escribe: u16) -> Result<(), Fallo> {
        if numero >= 512 || self.colas.contains_key(&numero) || numero == self.trato.cola_ordenes {
            return Err(Fallo::protocolo(format!("el firmware dio la cola {}, que no puede ser", numero)));
        }
        let mut c = tramite.0;
        c.escribe = u32::from(escribe) % c.enteros(&self.mac);
        c.lee = c.escribe;
        c.usada = true;
        self.colas.insert(numero, c);
        Ok(())
    }

    /// Lugares libres; se deja uno para no confundir lleno con vacío.
    pub fn lugares(&self, cola: usize) -> usize {
        self.colas.get(&cola).filter(|c| c.usada).map_or(0, |c| (c.n - 1).saturating_sub(c.ocupados(&self.mac)))
    }

    pub fn ocupados(&self, cola: usize) -> usize {
        self.colas.get(&cola).map_or(0, |c| c.ocupados(&self.mac))
    }

    /// El índice que va a llevar la próxima trama.
    pub fn proximo(&self, cola: usize) -> Option<u32> {
        self.colas.get(&cola).filter(|c| c.usada).map(|c| c.escribe)
    }

    /// Pone una trama en su cola y le avisa al chip.
    pub fn mandar(&mut self, s: &Salida) -> Result<(), Fallo> {
        let mac = self.mac;
        if self.lugares(s.cola) == 0 {
            return match self.colas.get(&s.cola) {
                Some(c) if c.usada => Err(Fallo::nuevo(Causa::Lleno, format!("la cola {} está llena", s.cola))),
                _ => Err(Fallo::nuevo(Causa::Argumento, format!("la cola {} no está en uso", s.cola))),
            };
        }
        // En la página van la cabecera de orden, la orden, la cabecera 802.11
        // hasta una palabra entera, y los datos.
        let cabeza = 4 + s.orden.len() + s.cabecera.len();
        let relleno = if s.amsdu { 0 } else { cabeza.wrapping_neg() & 3 };
        let datos = cabeza + relleno;
        // Lo que no cabe en la primera página sigue en otras.
        let aqui = s.datos.len().min(PAGINA.saturating_sub(datos + 3 & !3));
        let sigue = s.datos.len() - aqui;
        if sigue > DE_MAS * EN_PAGINA || (datos + 3 & !3) > PAGINA || cabeza <= PRIMERO {
            return Err(Fallo::nuevo(Causa::Argumento, format!("una trama de {} bytes no cabe en un envío", s.cabecera.len() + s.datos.len())));
        }
        let en_datos = datos + 3 & !3;

        let pagina = self.paginas.tomar(&self.dma)?;
        let mut mas = [None; DE_MAS];
        for m in mas.iter_mut().take(sigue.div_ceil(EN_PAGINA)) {
            match self.paginas.tomar(&self.dma) {
                Ok(p) => *m = Some(p),
                Err(f) => {
                    self.paginas.libres.push(pagina);
                    self.paginas.libres.extend(mas.iter().flatten());
                    return Err(f);
                }
            }
        }
        let salida = self.poner(s, &mac, pagina, mas, cabeza + relleno, en_datos, aqui);
        match salida {
            Ok(indice) => {
                self.publicar_indice(s.cola, indice);
                Ok(())
            }
            Err(f) => {
                self.paginas.libres.push(pagina);
                self.paginas.libres.extend(mas.iter().flatten());
                Err(f)
            }
        }
    }

    /// `aqui`: los bytes de datos que van en la primera página.
    #[allow(clippy::too_many_arguments)]
    fn poner(&mut self, s: &Salida, mac: &Mac, pagina: usize, mas: [Option<usize>; DE_MAS], primera_parte: usize, en_datos: usize, aqui: usize) -> Result<u32, Fallo> {
        let (bloque, d, bus) = self.paginas.donde(pagina)?;
        let c = self.colas.get_mut(&s.cola).ok_or_else(|| Fallo::nuevo(Causa::Argumento, "cola que no existe"))?;
        let i = c.puesto();
        let mut orden = Vec::with_capacity(primera_parte);
        // TX_CMD; la secuencia dice a qué cola y lugar contesta el firmware.
        let secuencia = ((s.cola & 0x1f) << 8 | i & 0xff) as u16;
        orden.extend_from_slice(&[0x1c, 0]);
        orden.extend_from_slice(&secuencia.to_le_bytes());
        orden.extend_from_slice(s.orden);
        if let Some(r) = s.rasguno {
            let donde = c.primeros.bus_en(i * HUECO_PRIMERO).wrapping_add(4 + r.campo as u64);
            let en = 4 + r.puntero;
            if let Some(p) = orden.get_mut(en..en + 5) {
                p[..4].copy_from_slice(&(donde as u32).to_le_bytes());
                p[4] = (donde >> 32) as u8 & 0xf;
            }
        }
        orden.extend_from_slice(s.cabecera);
        orden.resize(primera_parte, 0);

        bloque.copiar_a(d, &orden);
        let (primeros, resto) = s.datos.split_at(aqui.min(s.datos.len()));
        bloque.copiar_a(d + en_datos, primeros);
        let primero = c.poner_primero(i, &orden[..PRIMERO]);
        let mut trozos = [(0u64, 0usize); 3 + DE_MAS];
        trozos[0] = (primero, PRIMERO);
        trozos[1] = (bus + PRIMERO as u64, primera_parte - PRIMERO);
        trozos[2] = (bus + en_datos as u64, primeros.len());
        let mut cuantos = if primeros.is_empty() { 2 } else { 3 };
        for (p, parte) in mas.iter().flatten().zip(resto.chunks(EN_PAGINA)) {
            let (bloque, d, bus) = self.paginas.donde(*p)?;
            bloque.copiar_a(d, parte);
            trozos[cuantos] = (bus, parte.len());
            cuantos += 1;
        }
        let usados = c.describir(mac, i, &trozos[..cuantos]);

        // La tabla de tamaños.
        let pedazos = (usados.div_ceil(64) - 1) as u16;
        if let Some(b) = &c.bytes {
            let v = if mac.familia >= Familia::Ax210 {
                (s.en_el_aire & 0x3fff) as u16 | pedazos << 14
            } else {
                (s.en_el_aire.div_ceil(4) & 0xfff) as u16 | pedazos << 12
            };
            b.escribir::<u16>(i * 2, v);
        } else {
            let largo = if mac.familia >= Familia::S7000 { s.en_el_aire.div_ceil(4) } else { s.en_el_aire };
            anotar(&self.tabla_bytes, s.cola, i, (largo & 0xfff) as u16 | u16::from(s.estacion) << 12);
        }
        if c.lee == c.escribe {
            c.desde = monotonico();
        }
        c.puestos[i] = Some(Puesto { ficha: s.ficha, pagina, mas, estacion: s.estacion });
        c.avanzar(mac);
        Ok(c.escribe)
    }

    /// Lo que salió de la cola hasta el índice `hasta`, sin incluirlo.
    pub fn reclamar(&mut self, cola: usize, hasta: u32) -> Vec<Ficha> {
        let mac = self.mac;
        let Some(c) = self.colas.get_mut(&cola) else { return Vec::new() };
        let meta = hasta as usize % c.n;
        // El firmware no puede dar por mandado lo que no se le dio.
        let pasos = (meta + c.n - c.lee as usize % c.n) % c.n;
        if pasos > c.ocupados(&mac) {
            let (lee, escribe) = (c.lee, c.escribe);
            self.nota(format!("el firmware dice haber mandado hasta {} de la cola {}, que va de {} a {}", hasta, cola, lee, escribe));
            return Vec::new();
        }
        self.soltar_hechas(cola, pasos)
    }

    /// Da por perdido todo lo que quede en la cola.
    pub fn vaciar_cola(&mut self, cola: usize) -> Vec<Ficha> {
        let n = self.ocupados(cola);
        self.soltar_hechas(cola, n)
    }

    fn soltar_hechas(&mut self, cola: usize, pasos: usize) -> Vec<Ficha> {
        let mac = self.mac;
        let mut fichas = Vec::with_capacity(pasos);
        let Some(c) = self.colas.get_mut(&cola) else { return fichas };
        for _ in 0..pasos {
            let i = c.lee as usize % c.n;
            if let Some(p) = c.puestos[i].take() {
                if !mac.gen2() {
                    anotar(&self.tabla_bytes, cola, i, 1 | u16::from(p.estacion) << 12);
                }
                self.paginas.libres.push(p.pagina);
                self.paginas.libres.extend(p.mas.iter().flatten());
                fichas.push(Ficha { ficha: p.ficha, indice: i });
            }
            c.describir(&mac, i, &[]);
            c.lee = (c.lee + 1) % c.enteros(&mac);
        }
        c.desde = monotonico();
        fichas
    }

    /// La primera cola que lleva más de `plazo_ns` sin avanzar.
    pub fn atascada(&self, plazo_ns: i64) -> Option<usize> {
        let ahora = monotonico();
        self.colas
            .iter()
            .find(|(_, c)| c.usada && c.lee != c.escribe && ahora.saturating_sub(c.desde) > plazo_ns)
            .map(|(n, _)| *n)
    }

    /// Olvida las colas y lo que el firmware leía. Con el chip ya reiniciado.
    pub(crate) fn soltar_memoria(&mut self) {
        let numeros: Vec<usize> = self.colas.keys().copied().collect();
        for n in numeros {
            self.vaciar_cola(n);
        }
        if self.mac.gen2() {
            self.colas.clear();
        }
        self.ordenes = None;
        self.contexto = None;
        self.paginado.clear();
        self.recibidos.clear();
    }
}

fn traduce(cola: usize) -> u32 {
    (SCD_MEM_TRADUCE + 2 * cola as u32) & 0xfffc
}

fn anotar(tabla: &Option<Coherente>, cola: usize, i: usize, valor: u16) {
    let Some(t) = tabla else { return };
    t.escribir::<u16>((cola * TABLA_GEN1 + i) * 2, valor);
    if i < TABLA_GEN1 - 256 {
        t.escribir::<u16>((cola * TABLA_GEN1 + 256 + i) * 2, valor);
    }
}
