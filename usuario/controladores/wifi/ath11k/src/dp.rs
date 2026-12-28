//! El camino de datos de ath11k: los anillos del MAC, los descriptores de
//! enlace que se le prestan, el envío, la recepción y las colas de
//! reordenamiento de cada par.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::wifi::{Mac, Trama, recibida};
use controlador::modulo::Diario;
use controlador::pci::{Coherente, Dma, dma};
use controlador::{Causa, Fallo};
use qualcomm_wifi::htt::{self, AnilloFw, Clase, Via};
use qualcomm_wifi::le::o32;
use qualcomm_wifi::mac::Suceso;
use qualcomm_wifi::monitor;
use qualcomm_wifi::radio_srng::{Cuentas, Datos, Destino};
use qualcomm_wifi::srng::{Anillo, ENLACES_LIBRES, Pedido, Punteros, Sentido, Ventana};
use qualcomm_wifi::zona::{BUFFER, Zona};

use crate::chip::{Chip, UMAC_REO, UMAC_TCL, UMAC_WBM};

/// Búferes de recepción y de envío que se reparten.
const RECEPCION: usize = 2048;
const ENVIO: usize = 1024;

/// Descriptores de enlace que se le prestan al MAC, en bancos de 1 MiB.
const ENLACES: u32 = 32768;
const LARGO_ENLACE: usize = 128;
const ENLACES_POR_BANCO: usize = 8192;
/// Los del monitor: sus descriptores de enlace y sus búferes.
const ENLACES_MONITOR: usize = 4096;
const RECEPCION_MONITOR: usize = 1024;

/// Quién devuelve cada cosa (`return buffer manager`).
const RBM_ENLACES: u32 = 1;
const RBM_ENVIO: u32 = 3;

/// Colas de reordenamiento: TID 0 a 15 y la de las tramas sin QoS.
pub const TIDS: usize = 17;
const TID_SIN_QOS: u8 = 16;
/// Cada cola ocupa su descriptor y tres de extensión.
const LARGO_COLA: usize = 512;
const LARGO_COLAS: usize = 16 * LARGO_COLA + 128;
/// Pares con colas a la vez.
const MAX_PARES: usize = 128;

const ORDEN_ACTUALIZAR_COLA: u32 = 0x1a3;
const ORDEN_VACIAR_CACHE: u32 = 0x134;
const ORDEN_TRANSMITIR: u32 = 0x144;

struct Colas {
    memoria: Coherente,
    par: Option<(u8, Mac)>,
}

pub struct Dp {
    chip: &'static Chip,
    bancos: Vec<Coherente>,
    _enlaces: Anillo,
    devolver: Anillo,
    tcl: Anillo,
    /// Los pide el hardware aunque el equipo no los use.
    _ociosos: [Anillo; 3],
    hechos: Anillo,
    liberados: Anillo,
    excepcion: Anillo,
    reo_orden: Anillo,
    reo_estado: Anillo,
    rx: Anillo,
    reponer: Anillo,
    mac_propios: Vec<(u8, Anillo)>,
    errores: Vec<(u8, Anillo)>,
    entrada: Zona,
    en_chip: Vec<bool>,
    libres_rx: Vec<u16>,
    /// Se están descartando los trozos de una trama que no cabía en un búfer.
    saltando: bool,
    salida: Zona,
    /// La marca de cada búfer de envío que está en el chip.
    en_vuelo: Vec<Option<u32>>,
    libres_tx: Vec<u16>,
    lleno: bool,
    colas: Vec<Colas>,
    numero_orden: u16,
    cuentas: Cuentas,
    /// Los anillos propios del monitor, en los chips que los tienen.
    monitor: Option<Monitor>,
}

/// Con el monitor el MAC copia lo que oye a búferes aparte y dice cuáles son en
/// descriptores de enlace que también son aparte.
struct Monitor {
    puesto: bool,
    buferes: Anillo,
    destino: Anillo,
    enlaces: Anillo,
    banco: Coherente,
    zona: Zona,
    en_chip: Vec<bool>,
    libres: Vec<u16>,
}

impl Monitor {
    fn nuevo(dma_: &Dma, v: &mut Ventana, p: &Punteros, msi: (u64, u32)) -> Result<Monitor, Fallo> {
        let banco = dma_.coherente(ENLACES_MONITOR * LARGO_ENLACE)?;
        banco.poner_cero(0, ENLACES_MONITOR * LARGO_ENLACE);
        let lmac = |id: u16, sentido: Sentido, palabras: u16, entradas: u32, msi: Option<(u64, u32)>| Pedido {
            id,
            sentido,
            base: 0,
            cabeza: 0,
            palabras,
            entradas,
            msi,
            lote: u32::from(msi.is_some()),
            espera_us: if msi.is_some() { 256 } else { 0 },
            umbral_bajo: 0,
        };
        // Los tres del primer MAC.
        let buferes = Anillo::nuevo(dma_, v, p, &lmac(130, Sentido::Origen, 2, 4096, None))?;
        let destino = Anillo::nuevo(dma_, v, p, &lmac(134, Sentido::Destino, 8, 2048, Some(msi)))?;
        let mut enlaces = Anillo::nuevo(dma_, v, p, &lmac(135, Sentido::Origen, 2, ENLACES_MONITOR as u32, None))?;
        for i in 0..ENLACES_MONITOR - 1 {
            let bus = banco.bus_en(i * LARGO_ENLACE);
            let Some(d) = enlaces.reservar(p) else { break };
            enlaces.escribir(d, 0, bus as u32);
            enlaces.escribir(d, 1, ((bus >> 32) as u32 & 0xff) | RBM_ENLACES << 8);
        }
        enlaces.publicar(v, p);
        Ok(Monitor {
            puesto: false,
            buferes,
            destino,
            enlaces,
            banco,
            zona: Zona::nueva(dma_, RECEPCION_MONITOR)?,
            en_chip: alloc::vec![false; RECEPCION_MONITOR],
            libres: (0..RECEPCION_MONITOR as u16).rev().collect(),
        })
    }

    fn alimentar(&mut self, v: &mut Ventana, p: &Punteros, rbm: u32) {
        let mut puso = false;
        while let Some(&i) = self.libres.last() {
            let Some(d) = self.buferes.reservar(p) else { break };
            self.libres.pop();
            let bus = self.zona.bus(usize::from(i));
            self.buferes.escribir(d, 0, bus as u32);
            self.buferes.escribir(d, 1, ((bus >> 32) as u32 & 0xff) | rbm << 8 | u32::from(i) << 11);
            if let Some(x) = self.en_chip.get_mut(usize::from(i)) {
                *x = true;
            }
            puso = true;
        }
        if puso {
            self.buferes.publicar(v, p);
        }
    }

    /// Los búferes que nombra el descriptor de enlace (`bajo`, `alto`), que
    /// vuelve al chip, y la dirección del que sigue.
    fn recorrer(&mut self, v: &mut Ventana, p: &Punteros, bajo: u32, alto: u32, de: &mut Vec<(usize, u32)>) -> Option<(u32, u32)> {
        let bus = u64::from(bajo) | u64::from(alto & 0xff) << 32;
        let d = bus.checked_sub(self.banco.bus())? as usize;
        if d % LARGO_ENLACE != 0 || d >= ENLACES_MONITOR * LARGO_ENLACE {
            return None;
        }
        dma::recoger();
        let e = monitor::leer_enlace(&self.banco, d);
        for (k, &info) in e.infos.iter().enumerate() {
            let i = (self.banco.leer32(d + 32 + k * 16 + 4) >> 11 & 0x3_ffff) as usize;
            let x = self.en_chip.get_mut(i)?;
            if !core::mem::replace(x, false) {
                return None;
            }
            self.libres.push(i as u16);
            de.push((i, info));
        }
        if let Some(x) = self.enlaces.reservar(p) {
            self.enlaces.escribir(x, 0, bajo);
            self.enlaces.escribir(x, 1, alto);
            self.enlaces.publicar(v, p);
        }
        Some(e.siguiente)
    }
}

fn fallo_de_banco() -> Fallo {
    Fallo::nuevo(Causa::Sistema(biblioteca::Error::SinMemoria), "no hay memoria para los descriptores de enlace")
}

impl Dp {
    pub fn nuevo(dma: &Dma, v: &mut Ventana, p: &Punteros, chip: &'static Chip, msi: (u64, u32)) -> Result<Dp, Fallo> {
        let r = &chip.anillos;
        // Los descriptores de enlace y el anillo que los ofrece.
        let n_bancos = (ENLACES as usize).div_ceil(ENLACES_POR_BANCO);
        let mut bancos = Vec::new();
        for _ in 0..n_bancos {
            let m = dma.coherente(ENLACES_POR_BANCO * LARGO_ENLACE)?;
            m.poner_cero(0, ENLACES_POR_BANCO * LARGO_ENLACE);
            bancos.push(m);
        }

        let origen = |id: u16, base: u32, reg: (u32, u32), palabras: u16, entradas: u32| Pedido {
            id,
            sentido: Sentido::Origen,
            base: base + reg.0,
            cabeza: base + reg.1,
            palabras,
            entradas,
            msi: None,
            lote: 0,
            espera_us: 0,
            umbral_bajo: 0,
        };
        let destino = |id: u16, base: u32, reg: (u32, u32), palabras: u16, entradas: u32, lote: u32, espera_us: u32| Pedido {
            id,
            sentido: Sentido::Destino,
            base: base + reg.0,
            cabeza: base + reg.1,
            palabras,
            entradas,
            msi: Some(msi),
            lote,
            espera_us,
            umbral_bajo: 0,
        };

        let mut enlaces = Anillo::nuevo(dma, v, p, &origen(ENLACES_LIBRES, UMAC_WBM, r.enlaces, 2, ENLACES))?;
        for i in 0..ENLACES as usize - 1 {
            let banco = i / ENLACES_POR_BANCO;
            let m = bancos.get(banco).ok_or_else(fallo_de_banco)?;
            let bus = m.bus_en((i % ENLACES_POR_BANCO) * LARGO_ENLACE);
            let Some(d) = enlaces.reservar(p) else { break };
            enlaces.escribir(d, 0, bus as u32);
            enlaces.escribir(d, 1, ((bus >> 32) as u32 & 0xff) | RBM_ENLACES << 8 | (banco as u32) << 11);
        }
        enlaces.publicar(v, p);

        let devolver = Anillo::nuevo(dma, v, p, &origen(0x69, UMAC_WBM, r.devolver, 8, 64))?;
        let tcl = Anillo::nuevo(dma, v, p, &origen(0x10, UMAC_TCL, r.tcl, 8, 512))?;
        let ociosos = [
            Anillo::nuevo(dma, v, p, &origen(0x18, UMAC_TCL, r.tcl_orden, 8, 32))?,
            Anillo::nuevo(dma, v, p, &destino(0x19, UMAC_TCL, r.tcl_estado, 9, 32, 1, 256))?,
            Anillo::nuevo(dma, v, p, &origen(5, UMAC_REO, r.reinyectar, 8, 32))?,
        ];
        let hechos = Anillo::nuevo(dma, v, p, &destino(0x6a, UMAC_WBM, r.hechos, 8, 2048, 256, 1000))?;
        let liberados = Anillo::nuevo(dma, v, p, &destino(0x6d, UMAC_WBM, r.liberados, 8, 1024, 128, 500))?;
        let excepcion = Anillo::nuevo(dma, v, p, &destino(4, UMAC_REO, r.excepcion, 16, 128, 1, 256))?;
        let reo_orden = Anillo::nuevo(dma, v, p, &origen(8, UMAC_REO, r.reo_orden, 10, 256))?;
        let reo_estado = Anillo::nuevo(dma, v, p, &destino(9, UMAC_REO, r.reo_estado, 26, 2048, 1, 256))?;
        let rx = Anillo::nuevo(dma, v, p, &destino(0, UMAC_REO, r.reo, 16, 2048, 128, 500))?;

        // Los del firmware: el equipo pone la memoria y los cuenta por HTT.
        let lmac = |id: u16, sentido: Sentido, palabras: u16, entradas: u32| Pedido {
            id,
            sentido,
            base: 0,
            cabeza: 0,
            palabras,
            entradas,
            msi: None,
            lote: 0,
            espera_us: 0,
            umbral_bajo: 0,
        };
        let reponer = Anillo::nuevo(dma, v, p, &lmac(128, Sentido::Origen, 2, 4096))?;
        let macs: u8 = if chip.mac_propios { 2 } else { 1 };
        let mut mac_propios = Vec::new();
        let mut errores = Vec::new();
        for mac in 0..macs {
            let salto = u16::from(mac) * 15;
            if chip.mac_propios {
                mac_propios.push((mac, Anillo::nuevo(dma, v, p, &lmac(129 + salto, Sentido::Origen, 2, 1024))?));
            }
            errores.push((mac, Anillo::nuevo(dma, v, p, &lmac(133 + salto, Sentido::Destino, 8, 1024))?));
        }

        let monitor = match chip.equipo.monitor {
            true => Some(Monitor::nuevo(dma, v, p, msi)?),
            false => None,
        };

        preparar_reordenador(v, chip);

        let mut dp = Dp {
            bancos,
            _enlaces: enlaces,
            devolver,
            tcl,
            _ociosos: ociosos,
            hechos,
            liberados,
            excepcion,
            reo_orden,
            reo_estado,
            rx,
            reponer,
            mac_propios,
            errores,
            entrada: Zona::nueva(dma, RECEPCION)?,
            en_chip: alloc::vec![false; RECEPCION],
            libres_rx: (0..RECEPCION as u16).rev().collect(),
            saltando: false,
            salida: Zona::nueva(dma, ENVIO)?,
            en_vuelo: alloc::vec![None; ENVIO],
            libres_tx: (0..ENVIO as u16).rev().collect(),
            lleno: false,
            chip,
            colas: Vec::new(),
            numero_orden: 0,
            cuentas: Cuentas::default(),
            monitor,
        };
        dp.alimentar(v, p, chip.rbm_rx);
        Ok(dp)
    }

    /// Los anillos que hay que presentarle al firmware.
    fn anillos_fw(&self, p: &Punteros, msi: (u64, u32)) -> Vec<AnilloFw> {
        let chip = self.chip;
        let uno = |a: &Anillo, mac: u8, clase: Clase, via: Via, aviso: bool| {
            let (cabeza, cola) = a.direcciones_lmac(p);
            AnilloFw {
                mac,
                clase,
                via,
                base: a.bus(),
                palabras: a.palabras() as u16,
                entradas: a.entradas,
                cabeza,
                cola,
                msi: aviso.then_some(msi),
                lote: u32::from(aviso),
                espera_us: if aviso { 256 } else { 0 },
                umbral_bajo: 0,
            }
        };
        let mut v = Vec::new();
        let (clase, via) = if chip.mac_propios { (Clase::BufReparto, Via::SwASw) } else { (Clase::BufEquipo, Via::SwAHw) };
        v.push(uno(&self.reponer, 0, clase, via, false));
        for (mac, a) in &self.mac_propios {
            v.push(uno(a, *mac, Clase::BufEquipo, Via::SwAHw, false));
        }
        for (mac, a) in &self.errores {
            v.push(uno(a, *mac, Clase::Errores, Via::HwASw, true));
        }
        if let Some(m) = &self.monitor {
            v.push(uno(&m.buferes, 0, Clase::BufMonitor, Via::SwAHw, false));
            v.push(uno(&m.destino, 0, Clase::DestinoMonitor, Via::HwASw, true));
            v.push(uno(&m.enlaces, 0, Clase::DescMonitor, Via::SwAHw, false));
        }
        v
    }

    /// Ofrece al MAC todos los búferes libres.
    fn alimentar(&mut self, v: &mut Ventana, p: &Punteros, rbm: u32) {
        let mut puso = false;
        while let Some(&i) = self.libres_rx.last() {
            let Some(d) = self.reponer.reservar(p) else { break };
            self.libres_rx.pop();
            let n = usize::from(i);
            let bus = self.entrada.bus(n);
            self.reponer.escribir(d, 0, bus as u32);
            self.reponer.escribir(d, 1, ((bus >> 32) as u32 & 0xff) | rbm << 8 | u32::from(i) << 11);
            if let Some(x) = self.en_chip.get_mut(n) {
                *x = true;
            }
            puso = true;
        }
        if puso {
            self.reponer.publicar(v, p);
        }
    }

    /// El chip devolvió el búfer `galleta`; `None` si no lo tenía.
    fn devuelto(&mut self, galleta: u32) -> Option<usize> {
        let i = (galleta & 0x3_ffff) as usize;
        let x = self.en_chip.get_mut(i)?;
        if !*x {
            return None;
        }
        *x = false;
        self.libres_rx.push(i as u16);
        Some(i)
    }

    // --- Envío ------------------------------------------------------------------------------------

    fn hay_sitio(&self, p: &Punteros) -> bool {
        !self.libres_tx.is_empty() && self.tcl.libres(p) > 0
    }

    /// Manda una trama «native wifi»; `false` si no hay lugar.
    fn mandar(&mut self, v: &mut Ventana, p: &Punteros, trama: &[u8], tid: u8, d_: &Destino, marca: u32) -> bool {
        // Metadatos del vdev: su número y el de la radio.
        let metadatos = 1 | u16::from(d_.vdev) << 2 | ((d_.radio & 3) as u16) << 10;
        // Cómo busca el chip al destinatario: (dirección, tipo de búsqueda).
        let (direccion, tipo_busqueda): (u32, u32) = match (d_.estacion, self.chip.busqueda_por_indice) {
            (false, _) => (1, 0),
            (true, true) => (1, 1),
            (true, false) => (2, 0),
        };
        if trama.len() > BUFFER {
            return false;
        }
        let Some(&i) = self.libres_tx.last() else {
            self.lleno = true;
            return false;
        };
        let Some(d) = self.tcl.reservar(p) else {
            self.lleno = true;
            return false;
        };
        self.libres_tx.pop();
        let n = usize::from(i);
        self.salida.escribir(n, trama);
        if let Some(x) = self.en_vuelo.get_mut(n) {
            *x = Some(marca);
        }
        let bus = self.salida.bus(n);
        // Identificador: MAC en los bits 0-1 y número de búfer en los 2-18.
        let galleta = u32::from(i) << 2;
        self.tcl.escribir(d, 0, ORDEN_TRANSMITIR << 1 | 28 << 10);
        self.tcl.escribir(d, 1, bus as u32);
        self.tcl.escribir(d, 2, ((bus >> 32) as u32 & 0xff) | RBM_ENVIO << 8 | galleta << 11);
        // Encapsulado «native wifi».
        let info0 = 1 << 2
            | tipo_busqueda << 12
            | direccion << 14
            | u32::from(metadatos) << 16;
        self.tcl.escribir(d, 3, info0);
        self.tcl.escribir(d, 4, trama.len() as u32);
        self.tcl.escribir(d, 5, 1 << 21 | u32::from(tid & 0xf) << 22);
        self.tcl.escribir(d, 6, u32::from(d_.indice) << 6 | u32::from(d_.marca & 0xf) << 26);
        self.tcl.publicar(v, p);
        self.cuentas.tx_tramas += 1;
        self.cuentas.tx_bytes += trama.len() as u64;
        true
    }

    fn atender_envios(&mut self, v: &mut Ventana, p: &Punteros, a: &mut Vec<Suceso>) {
        let mut hubo = false;
        while let Some(d) = self.hechos.siguiente(p) {
            hubo = true;
            dma::recoger();
            let galleta = self.hechos.leer(d, 1) >> 11;
            let info = self.hechos.leer(d, 2);
            let i = ((galleta >> 2) & 0x1_ffff) as usize;
            let Some(marca) = self.en_vuelo.get_mut(i).and_then(Option::take) else { continue };
            self.libres_tx.push(i as u16);
            // Lo devuelve el planificador (motivo) o el firmware (estado).
            let acusada = match info & 0x7 {
                0 => (info >> 13) & 0xf == 0,
                3 => (info >> 9) & 0xf == 0,
                _ => false,
            };
            if !acusada {
                self.cuentas.tx_sin_acuse += 1;
            }
            if marca != 0 {
                a.push(Suceso::Enviada { marca, acusada });
            }
        }
        if hubo {
            self.hechos.publicar(v, p);
            if self.lleno && self.hay_sitio(p) {
                self.lleno = false;
                a.push(Suceso::HayLugar);
            }
        }
    }

    // --- Recepción --------------------------------------------------------------------------------

    fn atender_recepcion(&mut self, v: &mut Ventana, p: &Punteros, chip: &Chip, mhz: u16, a: &mut Vec<Suceso>) {
        let mut hubo = false;
        for _ in 0..1024 {
            let Some(d) = self.rx.siguiente(p) else { break };
            hubo = true;
            dma::recoger();
            let galleta = self.rx.leer(d, 1) >> 11;
            let info_msdu = self.rx.leer(d, 4);
            let motivo = (self.rx.leer(d, 7) >> 9) & 0x3;
            let Some(i) = self.devuelto(galleta) else {
                self.cuentas.rx_errores += 1;
                continue;
            };
            // Sigue en el búfer siguiente: tramas mayores que un búfer no se juntan.
            let sigue = info_msdu & (1 << 2) != 0;
            if sigue || self.saltando {
                self.saltando = sigue;
                self.cuentas.rx_errores += 1;
                continue;
            }
            if motivo != 1 {
                self.cuentas.rx_errores += 1;
                continue;
            }
            match self.leer_trama(&self.entrada, i, &[], chip, mhz) {
                Some(t) => {
                    self.cuentas.rx_tramas += 1;
                    self.cuentas.rx_bytes += t.datos.len() as u64;
                    a.push(Suceso::Trama(t));
                }
                None => self.cuentas.rx_errores += 1,
            }
        }
        if hubo {
            self.rx.publicar(v, p);
        }
    }

    /// Interpreta el descriptor que precede a la trama en el búfer `i`.
    /// `resto`: los búferes de `zona` en que sigue la trama.
    fn leer_trama(&self, zona: &Zona, i: usize, resto: &[usize], chip: &Chip, mhz_actual: u16) -> Option<Trama> {
        self.interpretar(zona, i, resto, chip, mhz_actual, 24)
    }

    /// Como `leer_trama`, con las de control, más cortas.
    fn leer_trama_vista(&self, zona: &Zona, i: usize, resto: &[usize], chip: &Chip, mhz_actual: u16) -> Option<Trama> {
        self.interpretar(zona, i, resto, chip, mhz_actual, 10)
    }

    fn interpretar(&self, zona: &Zona, i: usize, resto: &[usize], chip: &Chip, mhz_actual: u16, minimo: usize) -> Option<Trama> {
        let f = &chip.descriptor;
        let mut desc = alloc::vec![0u8; f.largo];
        zona.leer(i, 0, &mut desc);
        let atencion = o32(&desc, f.atencion);
        let estado = o32(&desc, f.atencion + 4);
        // Largo del MSDU mal.
        if atencion & 0x2_0000 != 0 {
            return None;
        }
        let fin = o32(&desc, f.fin);
        let relleno = ((fin & f.relleno) >> f.relleno.trailing_zeros()) as usize;
        let largo = (o32(&desc, f.inicio) & 0x3fff) as usize;
        let decapsulado = (o32(&desc, f.inicio + 4) >> 8) & 0x3;
        let desde = f.largo.checked_add(relleno)?;
        if largo < minimo {
            return None;
        }
        let mut datos = zona.juntar(i, desde, resto, f.largo, largo)?;
        match decapsulado {
            // «raw»: viene con el FCS.
            0 => datos.truncate(largo.saturating_sub(4)),
            1 => {}
            _ => return None,
        }

        let tipo = if o32(&desc, f.cifrado_vale.0) & f.cifrado_vale.1 != 0 {
            (o32(&desc, f.cifrado.0) & f.cifrado.1) >> 2
        } else {
            7
        };
        let mut marcas = recibida::ORDENADA;
        let mut pn = None;
        let mut indice_clave = None;
        // FCS y error de Michael.
        if atencion & 0x8000_0000 != 0 {
            return None;
        }
        if atencion & 0x1000_0000 != 0 {
            marcas |= recibida::MICHAEL_MAL;
        }
        // Descifrada: el estado dice que salió bien y había cifrado (7 = ninguno).
        let mal = atencion & (0x2000_0000 | 0x4000_0000 | 0x0080_0000) != 0;
        let descifrada = !mal && (estado >> 10) & 0x7 == 0 && tipo != 7;
        // Las «raw» (los fragmentos) conservan la cabecera y la cola del
        // cifrado: las quita la pila.
        if descifrada && decapsulado == 0 {
            marcas |= recibida::DESCIFRADA;
        } else if descifrada {
            marcas |= recibida::DESCIFRADA | recibida::SIN_CABECERA | recibida::SIN_FINAL;
            indice_clave = Some((o32(&desc, f.clave) & 3) as u8);
            if tipo == 4 {
                marcas |= recibida::MICHAEL_BIEN;
            }
            // A las de grupo se les mira el número en el equipo: está en la
            // cabecera original que el chip copia al final del descriptor.
            if atencion & (1 << 2) != 0 {
                pn = numero_de_paquete(&desc[f.largo - 120..], tipo);
            }
            datos[1] &= !0x40;
        }

        // Canal en los 16 bits bajos; en 6 GHz, la frecuencia en los altos.
        let meta = o32(&desc, f.inicio + 24);
        let (numero, frecuencia) = ((meta & 0xff) as u8, (meta >> 16) as u16);
        let mhz = match numero {
            _ if (5925..=7125).contains(&frecuencia) => frecuencia,
            1..=13 => 2407 + 5 * u16::from(numero),
            14 => 2484,
            36..=177 => 5000 + 5 * u16::from(numero),
            _ => mhz_actual,
        };
        Some(Trama { datos, mhz, ruido: -95, marcas, pn, indice_clave, ..Trama::default() })
    }

    /// Recupera los búferes de un descriptor de enlace y lo devuelve al chip.
    fn devolver_enlace(&mut self, v: &mut Ventana, p: &Punteros, bajo: u32, alto: u32) -> Vec<usize> {
        let mut recuperados = Vec::new();
        let banco = (alto >> 11) as usize;
        let bus = u64::from(bajo) | u64::from(alto & 0xff) << 32;
        let Some(m) = self.bancos.get(banco) else { return recuperados };
        let Some(d) = bus.checked_sub(m.bus()).map(|d| d as usize) else { return recuperados };
        if d % LARGO_ENLACE != 0 || d >= ENLACES_POR_BANCO * LARGO_ENLACE {
            return recuperados;
        }
        dma::recoger();
        let mut galletas = [0u32; 6];
        let mut n = 0;
        for k in 0..6 {
            // Cabecera de 32 bytes y seis entradas de 16.
            let e = d + 32 + k * 16;
            if m.leer32(e) == 0 {
                break;
            }
            galletas[n] = m.leer32(e + 4) >> 11;
            n += 1;
        }
        for &g in galletas.iter().take(n) {
            recuperados.extend(self.devuelto(g));
        }
        if let Some(e) = self.devolver.reservar(p) {
            self.devolver.escribir(e, 0, bajo);
            self.devolver.escribir(e, 1, alto);
            // Origen: el equipo; tipo: descriptor de enlace de MSDU.
            self.devolver.escribir(e, 2, 4 | 1 << 6);
            self.devolver.publicar(v, p);
        }
        recuperados
    }

    fn atender_errores(&mut self, v: &mut Ventana, p: &Punteros, chip: &Chip, mhz: u16, a: &mut Vec<Suceso>) {
        // Excepciones del reordenador: fragmentos y tramas fuera de ventana.
        let mut hubo = false;
        while let Some(d) = self.excepcion.siguiente(p) {
            hubo = true;
            dma::recoger();
            let (bajo, alto) = (self.excepcion.leer(d, 0), self.excepcion.leer(d, 1));
            // Un fragmento va solo en su descriptor de enlace.
            let info = self.excepcion.leer(d, 2);
            let fragmento = info & (1 << 20) != 0 && info & 0xff == 1;
            let buferes = self.devolver_enlace(v, p, bajo, alto);
            let trama = match buferes.as_slice() {
                &[i] if fragmento => self.leer_trama(&self.entrada, i, &[], chip, mhz),
                _ => None,
            };
            match trama {
                // La pila los junta y mira su número de paquete.
                Some(t) => {
                    self.cuentas.rx_fragmentos += 1;
                    a.push(Suceso::Trama(t));
                }
                None => self.cuentas.rx_errores += 1,
            }
        }
        if hubo {
            self.excepcion.publicar(v, p);
        }

        let mut hubo = false;
        while let Some(d) = self.liberados.siguiente(p) {
            hubo = true;
            dma::recoger();
            let galleta = self.liberados.leer(d, 1) >> 11;
            let _ = self.devuelto(galleta);
            self.cuentas.rx_errores += 1;
        }
        if hubo {
            self.liberados.publicar(v, p);
        }

        for k in 0..self.errores.len() {
            let mut hubo = false;
            loop {
                let a = &mut self.errores[k].1;
                let Some(d) = a.siguiente(p) else { break };
                dma::recoger();
                let (bajo, alto) = (a.leer(d, 0), a.leer(d, 1));
                hubo = true;
                self.cuentas.rx_errores += 1;
                let _ = self.devolver_enlace(v, p, bajo, alto);
            }
            if hubo {
                self.errores[k].1.publicar(v, p);
            }
        }

        let mut hubo = false;
        while self.reo_estado.siguiente(p).is_some() {
            hubo = true;
        }
        if hubo {
            self.reo_estado.publicar(v, p);
        }
    }

    /// Lo que el MAC copió para el monitor: una entrada por MPDU.
    fn atender_monitor(&mut self, v: &mut Ventana, p: &Punteros, chip: &Chip, mhz: u16, a: &mut Vec<Suceso>) {
        let Some(mut m) = self.monitor.take() else { return };
        let mut hubo = false;
        for _ in 0..1024 {
            let Some(d) = m.destino.siguiente(p) else { break };
            hubo = true;
            dma::recoger();
            let mut enlace = (m.destino.leer(d, 0), m.destino.leer(d, 1));
            let (cuantos, como) = ((m.destino.leer(d, 2) & 0xff) as usize, m.destino.leer(d, 6));
            let mut buferes = Vec::new();
            // Seis por descriptor: con 64 hay de sobra para un MPDU.
            let mut entero = false;
            for _ in 0..64 {
                let Some(siguiente) = m.recorrer(v, p, enlace.0, enlace.1, &mut buferes) else { break };
                enlace = siguiente;
                if enlace.0 == 0 || buferes.len() >= cuantos {
                    entero = true;
                    break;
                }
            }
            if !entero || monitor::perdido(como) || !m.puesto {
                self.cuentas.rx_errores += 1;
                continue;
            }
            for msdu in monitor::msdus(&buferes) {
                let Some((&i, resto)) = msdu.split_first() else { continue };
                // Con el monitor puesto las cortas valen.
                match self.leer_trama_vista(&m.zona, i, resto, chip, mhz) {
                    Some(t) => {
                        self.cuentas.rx_tramas += 1;
                        self.cuentas.rx_bytes += t.datos.len() as u64;
                        a.push(Suceso::Trama(t));
                    }
                    None => self.cuentas.rx_errores += 1,
                }
            }
        }
        if hubo {
            m.destino.publicar(v, p);
        }
        // Se le vuelven a ofrecer una vez leídos.
        m.alimentar(v, p, chip.rbm_rx);
        self.monitor = Some(m);
    }

    /// Vacía todos los anillos de llegada. `mhz` es el canal actual.
    fn vaciar_llegadas(&mut self, v: &mut Ventana, p: &Punteros, mhz: u16, a: &mut Vec<Suceso>) {
        let chip = self.chip;
        self.atender_envios(v, p, a);
        self.atender_recepcion(v, p, chip, mhz, a);
        self.atender_errores(v, p, chip, mhz, a);
        self.atender_monitor(v, p, chip, mhz, a);
        self.alimentar(v, p, chip.rbm_rx);
    }

    // --- Colas de reordenamiento ------------------------------------------------------------------

    fn cola_de(&self, vdev: u8, mac: Mac) -> Option<usize> {
        self.colas.iter().position(|c| c.par == Some((vdev, mac)))
    }

    /// Pone las colas de un par nuevo, con ventana de una trama, y devuelve la
    /// dirección de cada TID para contársela al firmware.
    fn poner_colas(&mut self, dma_: &Dma, vdev: u8, mac: Mac, diario: &mut Diario) -> Result<Vec<(u8, u64)>, Fallo> {
        let k = match self.cola_de(vdev, mac).or_else(|| self.colas.iter().position(|c| c.par.is_none())) {
            Some(k) => k,
            None => {
                if self.colas.len() >= MAX_PARES {
                    diario.avisar(format!("no caben más de {} pares", MAX_PARES));
                    return Err(Fallo::nuevo(Causa::Lleno, "no quedan colas de recepción para otro par"));
                }
                self.colas.push(Colas { memoria: dma_.coherente(LARGO_COLAS)?, par: None });
                self.colas.len() - 1
            }
        };
        let c = &mut self.colas[k];
        c.par = Some((vdev, mac));
        c.memoria.poner_cero(0, LARGO_COLAS);
        let mut direcciones = Vec::with_capacity(TIDS);
        for tid in 0..TIDS as u8 {
            let d = usize::from(tid) * LARGO_COLA;
            armar_cola(&c.memoria, d, tid);
            direcciones.push((tid, c.memoria.bus_en(d)));
        }
        dma::publicar();
        Ok(direcciones)
    }

    /// Reserva una orden del reordenador y escribe su cabecera.
    fn orden(&mut self, p: &Punteros, clase: u32) -> Option<usize> {
        let d = self.reo_orden.reservar(p)?;
        self.numero_orden = self.numero_orden.wrapping_add(1);
        self.reo_orden.escribir(d, 0, clase << 1 | 36 << 10);
        self.reo_orden.escribir(d, 1, u32::from(self.numero_orden));
        Some(d)
    }

    fn actualizar_cola(&mut self, v: &mut Ventana, p: &Punteros, bus: u64, cambia: u32, info1: u32, info2: u32) -> Result<(), Fallo> {
        let d = self.orden(p, ORDEN_ACTUALIZAR_COLA).ok_or_else(|| Fallo::nuevo(Causa::Lleno, "el anillo de órdenes del reordenador está lleno"))?;
        self.reo_orden.escribir(d, 2, bus as u32);
        self.reo_orden.escribir(d, 3, ((bus >> 32) as u32 & 0xff) | cambia);
        self.reo_orden.escribir(d, 4, info1);
        self.reo_orden.escribir(d, 5, info2);
        self.reo_orden.publicar(v, p);
        Ok(())
    }

    /// Cambia la ventana de un TID (bloques de acuse) y devuelve la dirección de
    /// su cola. `secuencia` es la primera que se espera.
    #[allow(clippy::too_many_arguments)]
    fn cambiar_ventana(&mut self, v: &mut Ventana, p: &Punteros, vdev: u8, mac: Mac, tid: u8, ventana: u16, secuencia: Option<u16>) -> Result<u64, Fallo> {
        let k = self.cola_de(vdev, mac).filter(|_| usize::from(tid) < 16);
        let k = k.ok_or_else(|| Fallo::nuevo(Causa::Argumento, "ese par no tiene colas de recepción"))?;
        let bus = self.colas[k].memoria.bus_en(usize::from(tid) * LARGO_COLA);
        let tam = u32::from(ventana.clamp(2, 256));
        // Ventana y, si se da, secuencia.
        let mut cambia = 1 << 18;
        let mut info2 = tam - 1;
        if let Some(s) = secuencia {
            cambia |= 1 << 26;
            info2 |= u32::from(s & 0xfff) << 11;
        }
        self.actualizar_cola(v, p, bus, cambia, 0, info2)?;
        Ok(bus)
    }

    /// Comprobación del número de paquete de las tramas dirigidas, que hace el
    /// reordenador desde que se instala la clave.
    fn comprobar_numeros(&mut self, v: &mut Ventana, p: &Punteros, vdev: u8, mac: Mac, si: bool) -> Result<(), Fallo> {
        let Some(k) = self.cola_de(vdev, mac) else { return Ok(()) };
        // PN, su tamaño, que vale, si se comprueba y SVLD.
        let cambia = 1 << 30 | 1 << 23 | 1 << 29 | 1 << 19 | 1 << 25;
        for tid in 0..TIDS {
            let bus = self.colas[k].memoria.bus_en(tid * LARGO_COLA);
            let info1 = if si { 1 << 27 } else { 0 };
            let info2 = if si { 1 << 8 } else { 0 };
            self.actualizar_cola(v, p, bus, cambia, info1, info2)?;
        }
        Ok(())
    }

    /// Invalida las colas de un par y las saca de la memoria del chip.
    fn quitar_colas(&mut self, v: &mut Ventana, p: &Punteros, vdev: u8, mac: Mac) {
        let Some(k) = self.cola_de(vdev, mac) else { return };
        for tid in 0..TIDS {
            let bus = self.colas[k].memoria.bus_en(tid * LARGO_COLA);
            // Solo cambia «válida», a 0.
            if self.actualizar_cola(v, p, bus, 1 << 9, 0, 0).is_err() {
                break;
            }
            let trozos = if tid == usize::from(TID_SIN_QOS) { 1 } else { 4 };
            for t in 0..trozos {
                let Some(d) = self.orden(p, ORDEN_VACIAR_CACHE) else { break };
                let b = bus + t * 128;
                self.reo_orden.escribir(d, 2, b as u32);
                self.reo_orden.escribir(d, 3, (b >> 32) as u32 & 0xff);
                self.reo_orden.publicar(v, p);
            }
        }
        // La memoria queda para el próximo par: nunca vuelve al sistema.
        self.colas[k].par = None;
    }

    /// Los descriptores de enlace que el chip tiene sin usar, para el volcado.
    fn resumen(&self, p: &Punteros) -> String {
        format!(
            "envíos en vuelo {}, sitio para enviar {}, búferes de recepción fuera del chip {}",
            self.en_vuelo.iter().filter(|x| x.is_some()).count(),
            self.tcl.libres(p),
            self.libres_rx.len()
        )
    }
}

impl Datos for Dp {
    fn monitor(&mut self, si: bool) -> Vec<Vec<u8>> {
        let Some(m) = &mut self.monitor else { return Vec::new() };
        m.puesto = si;
        // Todo lo que se oiga, con sus TLV de `mpdu_start` a `attention`; o nada.
        let (tramas, tlv) = if si { (monitor::TODAS, 0xff) } else { ([0; 4], 0) };
        alloc::vec![htt::filtro(0, Clase::BufMonitor, BUFFER as u16, tramas, tlv)]
    }

    fn mensajes_htt(&self, p: &Punteros, msi: (u64, u32)) -> Vec<Vec<u8>> {
        self.anillos_fw(p, msi).iter().map(htt::anillo).collect()
    }

    fn lugar(&self, p: &Punteros) -> bool {
        self.hay_sitio(p)
    }

    fn enviar(&mut self, v: &mut Ventana, p: &Punteros, trama: &[u8], tid: u8, destino: &Destino, marca: u32) -> bool {
        self.mandar(v, p, trama, tid, destino, marca)
    }

    fn atender(&mut self, v: &mut Ventana, p: &Punteros, mhz: u16, a: &mut Vec<Suceso>) {
        self.vaciar_llegadas(v, p, mhz, a);
    }

    fn crear_colas(
        &mut self,
        dma_: &Dma,
        _v: &mut Ventana,
        _p: &Punteros,
        vdev: u8,
        mac: Mac,
        _par: u16,
        diario: &mut Diario,
    ) -> Result<Vec<(u8, u64)>, Fallo> {
        // El firmware se entera de las colas por WMI.
        self.poner_colas(dma_, vdev, mac, diario)
    }

    fn ventana(
        &mut self,
        v: &mut Ventana,
        p: &Punteros,
        vdev: u8,
        mac: Mac,
        tid: u8,
        ventana: u16,
        secuencia: Option<u16>,
    ) -> Result<Option<u64>, Fallo> {
        self.cambiar_ventana(v, p, vdev, mac, tid, ventana, secuencia).map(Some)
    }

    fn numerar(&mut self, v: &mut Ventana, p: &Punteros, vdev: u8, mac: Mac, si: bool) -> Result<(), Fallo> {
        self.comprobar_numeros(v, p, vdev, mac, si)
    }

    fn borrar_colas(&mut self, v: &mut Ventana, p: &Punteros, vdev: u8, mac: Mac) {
        self.quitar_colas(v, p, vdev, mac);
    }

    fn estado(&self, p: &Punteros) -> String {
        self.resumen(p)
    }

    fn cuentas(&self) -> Cuentas {
        self.cuentas
    }
}

/// El número de paquete de la cabecera de cifrado que sigue a la 802.11.
fn numero_de_paquete(h: &[u8], tipo: u32) -> Option<u64> {
    let control = *h.first()?;
    let direcciones4 = h.get(1)? & 0x03 == 0x03;
    let mut largo = 24;
    if direcciones4 {
        largo += 6;
    }
    if control & 0x8c == 0x88 {
        largo += 2;
        if h.get(1)? & 0x80 != 0 {
            largo += 4;
        }
    }
    let c = h.get(largo..largo + 8)?;
    match tipo {
        // TKIP.
        2 | 4 => Some(u64::from_le_bytes([c[2], c[0], c[4], c[5], c[6], c[7], 0, 0])),
        // CCMP y GCMP.
        6 | 8 | 9 | 10 => Some(u64::from_le_bytes([c[0], c[1], c[4], c[5], c[6], c[7], 0, 0])),
        _ => None,
    }
}

/// El descriptor de la cola de un TID, con ventana mínima.
fn armar_cola(m: &Coherente, d: usize, tid: u8) {
    // Dueño: el reordenador; tipo 8, cola; número mágico.
    m.escribir::<u32>(d, 4 | 8 << 4 | 0xdd_beef << 8);
    m.escribir::<u32>(d + 4, u32::from(tid));
    let categoria: u32 = match tid {
        1 | 2 => 1,
        4 | 5 => 2,
        6 | 7 => 3,
        _ => 0,
    };
    let ventana: u32 = if tid == TID_SIN_QOS { 1 } else { 2 };
    // Válida, un descriptor de enlace asociado, ignora la marca de A-MPDU.
    let mut info = 1 | 1 << 1 | categoria << 5 | (ventana - 1) << 11 | 1 << 25;
    if ventana == 1 {
        info |= 1 << 8;
    }
    m.escribir::<u32>(d + 8, info);
    if tid != TID_SIN_QOS {
        for (i, magico) in [0xad_beefu32, 0xbd_beef, 0xcd_beef].into_iter().enumerate() {
            m.escribir::<u32>(d + (i + 1) * 128, 4 | 9 << 4 | magico << 8);
        }
    }
}

/// Reparte las tramas al anillo 1 y pone los plazos de reordenamiento.
fn preparar_reordenador(v: &mut Ventana, chip: &Chip) {
    const PLAZO_US: u32 = 40_000;
    let wcn = chip.anillos.fragmentos != 0;
    let mut general = v.leer32(UMAC_REO);
    if !wcn {
        // El anillo de los fragmentos es el 1, de número 0.
        general &= !0x0380_0000;
    }
    // Lista de edades y su vaciado.
    v.escribir32(UMAC_REO, general | 1 << 2 | 1 << 3);
    if wcn {
        let reg = UMAC_REO + chip.anillos.fragmentos;
        let x = v.leer32(reg);
        v.escribir32(reg, x & !0x001e_0000);
    }
    for i in 0..4 {
        v.escribir32(UMAC_REO + chip.anillos.edad + i * 4, PLAZO_US);
    }
    // El reparto por resumen, todo al anillo 1: en los WCN6855 son ocho
    // entradas de 4 bits en los dos últimos registros; en los demás, ocho de 3
    // bits desde el bit 8 en los cuatro.
    if wcn {
        for r in [0xc, 0x10] {
            v.escribir32(UMAC_REO + r, 0x1111_1111);
        }
    } else {
        let mapa = (0..8).fold(0u32, |m, i| m | 1 << (i * 3));
        for r in [0x4, 0x8, 0xc, 0x10] {
            v.escribir32(UMAC_REO + r, mapa << 8);
        }
    }
}
