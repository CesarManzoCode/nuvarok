//! El camino de datos de ath12k: los anillos del MAC, los descriptores de
//! enlace que se le prestan, el envío, la recepción y las colas de
//! reordenamiento de cada par, contadas por WMI (WCN7850) o puestas en una
//! tabla que lee el chip (QCN9274).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::wifi::{Mac, Modo, Trama, recibida};
use controlador::modulo::Diario;
use controlador::pci::{Coherente, Dma, dma};
use controlador::{Causa, Fallo};
use qualcomm_wifi::htt::{self, AnilloFw, Clase, Seleccion, Via};
use qualcomm_wifi::le::{o16, o32};
use qualcomm_wifi::mac::Suceso;
use qualcomm_wifi::monitor;
use qualcomm_wifi::radio_srng::{Cuentas, Datos, Destino};
use qualcomm_wifi::srng::{Anillo, ENLACES_LIBRES_BE, Pedido, Punteros, Sentido, Ventana};
use qualcomm_wifi::zona::{BUFFER, Zona};

use crate::chip::{Chip, UMAC_REO, UMAC_TCL, UMAC_WBM};
use crate::monitor::Monitor;

/// Búferes de recepción y de envío que se reparten.
const RECEPCION: usize = 2048;
const ENVIO: usize = 1024;

/// Descriptores de enlace que se le prestan al MAC, en bancos de 1 MiB.
const ENLACES: u32 = 32768;
const LARGO_ENLACE: usize = 128;
const ENLACES_POR_BANCO: usize = 8192;

/// Quién devuelve cada cosa (`return buffer manager`).
const RBM_ENLACES: u32 = 1;
const RBM_ENVIO: u32 = 5;

/// Configuración de cada banco de envío; cada vdev usa el de su número.
const BANCOS_DE_ENVIO: u32 = UMAC_TCL + 0x8c;
const MAX_BANCOS: u8 = 24;

/// Colas de reordenamiento: TID 0 a 15 y la de las tramas sin QoS.
pub const TIDS: usize = 17;
const TID_SIN_QOS: u8 = 16;
/// Cada cola ocupa su descriptor y tres de extensión.
const LARGO_COLA: usize = 512;
const LARGO_COLAS: usize = 16 * LARGO_COLA + 128;
/// Pares con colas a la vez.
const MAX_PARES: usize = 128;
/// La tabla de colas tiene sitio para 2048 pares de 17 TID, 8 bytes cada uno.
const LARGO_TABLA: usize = 2048 * TIDS * 8;
const MAYOR_PAR: u16 = 2047;

const ORDEN_ACTUALIZAR_COLA: u32 = 339;
const ORDEN_VACIAR_CACHE: u32 = 283;
/// Palabras de cada orden del reordenador, contando las dos de su cabecera.
const PALABRAS_ORDEN: u16 = 12;

struct Colas {
    memoria: Coherente,
    par: Option<(u8, Mac)>,
    /// Los pares de los otros enlaces del mismo aparato, que las comparten.
    enlazados: Vec<(u8, Mac)>,
    /// El número que le dio el firmware, para la tabla.
    numero: u16,
}

pub struct Dp {
    chip: &'static Chip,
    bancos: Vec<Coherente>,
    _enlaces: Anillo,
    devolver: Anillo,
    tcl: Anillo,
    /// Lo pide el hardware aunque el equipo no lo use.
    _reinyectar: Anillo,
    hechos: Anillo,
    liberados: Anillo,
    excepcion: Anillo,
    reo_orden: Anillo,
    reo_estado: Anillo,
    rx: Anillo,
    reponer: Anillo,
    mac_propios: Vec<(u8, Anillo)>,
    errores: Option<Anillo>,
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
    /// Las tablas de colas (de pares y de pares multienlace) que lee el chip.
    tablas: Option<(Coherente, Coherente)>,
    numero_orden: u16,
    cuentas: Cuentas,
    /// Se entrega todo lo que se oye.
    monitor: bool,
    /// Los anillos propios del monitor, en los chips que los tienen.
    propio: Option<Monitor>,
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

        let mut enlaces = Anillo::nuevo(dma, v, p, &origen(ENLACES_LIBRES_BE, UMAC_WBM, r.enlaces, 2, ENLACES))?;
        for i in 0..ENLACES as usize - 1 {
            let banco = i / ENLACES_POR_BANCO;
            let m = bancos.get(banco).ok_or_else(fallo_de_banco)?;
            let bus = m.bus_en((i % ENLACES_POR_BANCO) * LARGO_ENLACE);
            let Some(d) = enlaces.reservar(p) else { break };
            enlaces.escribir(d, 0, bus as u32);
            enlaces.escribir(d, 1, ((bus >> 32) as u32 & 0xff) | RBM_ENLACES << 8 | (banco as u32) << 12);
        }
        enlaces.publicar(v, p);

        let devolver = Anillo::nuevo(dma, v, p, &origen(121, UMAC_WBM, r.devolver, 8, 64))?;
        let tcl = Anillo::nuevo(dma, v, p, &origen(24, UMAC_TCL, r.tcl, 8, 512))?;
        let reinyectar = Anillo::nuevo(dma, v, p, &origen(16, UMAC_REO, r.reinyectar, 8, 32))?;
        let hechos = Anillo::nuevo(dma, v, p, &destino(128, UMAC_WBM, r.hechos, 8, 2048, 256, 1000))?;
        // Los anillos de devolución van seguidos; el de los errores es el 3.
        let liberados_reg = (r.hechos.0 + 3 * r.salto_hechos, r.hechos.1 + 3 * 8);
        let liberados = Anillo::nuevo(dma, v, p, &destino(131, UMAC_WBM, liberados_reg, 8, 1024, 128, 500))?;
        let excepcion = Anillo::nuevo(dma, v, p, &destino(0, UMAC_REO, r.excepcion, 8, 128, 1, 256))?;
        let reo_orden = Anillo::nuevo(dma, v, p, &origen(20, UMAC_REO, r.reo_orden, PALABRAS_ORDEN, 256))?;
        let reo_estado = Anillo::nuevo(dma, v, p, &destino(21, UMAC_REO, r.reo_estado, 28, 2048, 1, 256))?;
        let rx = Anillo::nuevo(dma, v, p, &destino(1, UMAC_REO, r.reo, 8, 2048, 128, 500))?;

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
        let reponer = Anillo::nuevo(dma, v, p, &lmac(160, Sentido::Origen, 2, 2048))?;
        let mut mac_propios = Vec::new();
        for mac in 0..chip.macs {
            mac_propios.push((mac, Anillo::nuevo(dma, v, p, &lmac(161 + u16::from(mac) * 8, Sentido::Origen, 2, 4096))?));
        }
        let errores = if chip.macs > 0 {
            Some(Anillo::nuevo(dma, v, p, &lmac(186, Sentido::Destino, 8, 1024))?)
        } else {
            None
        };

        // Los chips sin reparto entre MAC tienen monitor con anillos propios.
        let propio = match chip.equipo.monitor && chip.macs == 0 {
            true => Some(Monitor::nuevo(dma, v, p, msi)?),
            false => None,
        };

        preparar_reordenador(v, chip);
        let tablas = if chip.tabla_de_colas { Some(poner_tablas(dma, v)?) } else { None };

        let mut dp = Dp {
            chip,
            bancos,
            _enlaces: enlaces,
            devolver,
            tcl,
            _reinyectar: reinyectar,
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
            colas: Vec::new(),
            tablas,
            numero_orden: 0,
            cuentas: Cuentas::default(),
            monitor: false,
            propio,
        };
        dp.alimentar(v, p);
        Ok(dp)
    }

    /// Los anillos que hay que presentarle al firmware.
    fn anillos_fw(&self, p: &Punteros, msi: (u64, u32)) -> Vec<AnilloFw> {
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
        let (clase, via) = if self.chip.macs > 0 { (Clase::BufReparto, Via::SwASw) } else { (Clase::BufEquipo, Via::SwAHw) };
        v.push(uno(&self.reponer, 0, clase, via, false));
        for (mac, a) in &self.mac_propios {
            v.push(uno(a, *mac, Clase::BufEquipo, Via::SwAHw, false));
        }
        if let Some(a) = &self.errores {
            v.push(uno(a, 0, Clase::Errores, Via::HwASw, true));
        }
        if let Some(m) = &self.propio {
            v.extend(m.anillos_fw(p, msi));
        }
        v
    }

    /// Qué tiene que poner cada MAC delante de las tramas que recibe.
    fn seleccion_de(&self, mac: u8) -> Seleccion {
        let d = &self.chip.descriptor;
        Seleccion {
            mac,
            clase: Clase::BufEquipo,
            via: Via::SwAHw,
            bufer: BUFFER as u16,
            descriptor: d.largo as u16,
            cabecera: d.cabecera,
            inicio_mpdu: d.inicio_mpdu,
            fin_msdu: 0,
            palabras_mpdu: d.palabras_mpdu,
            palabras_msdu: d.palabras_msdu,
            todo: self.monitor,
        }
    }

    /// Ofrece al MAC todos los búferes libres.
    fn alimentar(&mut self, v: &mut Ventana, p: &Punteros) {
        let mut puso = false;
        while let Some(&i) = self.libres_rx.last() {
            let Some(d) = self.reponer.reservar(p) else { break };
            self.libres_rx.pop();
            let n = usize::from(i);
            let bus = self.entrada.bus(n);
            self.reponer.escribir(d, 0, bus as u32);
            self.reponer.escribir(d, 1, ((bus >> 32) as u32 & 0xff) | self.chip.rbm_rx << 8 | u32::from(i) << 12);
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
        let i = galleta as usize;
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
        if trama.len() > BUFFER || d_.vdev >= MAX_BANCOS {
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
        // Metadatos: tipo «de vdev», su número y el de la radio.
        let metadatos = 1 | u32::from(d_.vdev) << 3 | (d_.radio & 3) << 11;
        // Una estación lleva el índice y el resumen que dio el alta de su punto.
        let busqueda = if d_.estacion { u32::from(d_.indice) | u32::from(d_.marca & 0xf) << 20 } else { 0 };
        self.tcl.escribir(d, 0, bus as u32);
        self.tcl.escribir(d, 1, ((bus >> 32) as u32 & 0xff) | RBM_ENVIO << 8 | u32::from(i) << 12);
        // Una trama en un búfer, con el banco de su vdev.
        self.tcl.escribir(d, 2, u32::from(d_.vdev) << 2);
        self.tcl.escribir(d, 3, metadatos << 16);
        self.tcl.escribir(d, 4, trama.len() as u32);
        // El TID lo pone el equipo.
        self.tcl.escribir(d, 5, 1 | u32::from(tid & 0xf) << 4 | u32::from(d_.vdev) << 24);
        self.tcl.escribir(d, 6, busqueda);
        self.tcl.escribir(d, 7, 0);
        self.tcl.publicar(v, p);
        self.cuentas.tx_tramas = self.cuentas.tx_tramas.wrapping_add(1);
        self.cuentas.tx_bytes = self.cuentas.tx_bytes.wrapping_add(trama.len() as u64);
        true
    }

    fn atender_envios(&mut self, v: &mut Ventana, p: &Punteros, a: &mut Vec<Suceso>) {
        let mut hubo = false;
        while let Some(d) = self.hechos.siguiente(p) {
            hubo = true;
            dma::recoger();
            let i = (self.hechos.leer(d, 1) >> 12) as usize;
            let info = self.hechos.leer(d, 2);
            let Some(marca) = self.en_vuelo.get_mut(i).and_then(Option::take) else { continue };
            self.libres_tx.push(i as u16);
            // Lo devuelve el planificador (0) o el firmware (3); en ambos el
            // estado 0 es «con acuse».
            let acusada = matches!(info & 0x7, 0 | 3) && (info >> 13) & 0xf == 0;
            if !acusada {
                self.cuentas.tx_sin_acuse = self.cuentas.tx_sin_acuse.wrapping_add(1);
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

    fn atender_recepcion(&mut self, v: &mut Ventana, p: &Punteros, mhz: u16, a: &mut Vec<Suceso>) {
        let mut hubo = false;
        for _ in 0..1024 {
            let Some(d) = self.rx.siguiente(p) else { break };
            hubo = true;
            dma::recoger();
            let galleta = self.rx.leer(d, 1) >> 12;
            let info_msdu = self.rx.leer(d, 4);
            let motivo = (self.rx.leer(d, 7) >> 1) & 0x3;
            let Some(i) = self.devuelto(galleta) else {
                self.cuentas.rx_errores = self.cuentas.rx_errores.wrapping_add(1);
                continue;
            };
            // Sigue en el búfer siguiente: tramas mayores que un búfer no se juntan.
            let sigue = info_msdu & (1 << 2) != 0;
            if sigue || self.saltando {
                self.saltando = sigue;
                self.cuentas.rx_errores = self.cuentas.rx_errores.wrapping_add(1);
                continue;
            }
            // 1: llega por las reglas de reparto y no por un error.
            let trama = if motivo == 1 { self.leer_trama(i, &[], mhz) } else { None };
            match trama {
                Some(t) => {
                    self.cuentas.rx_tramas = self.cuentas.rx_tramas.wrapping_add(1);
                    self.cuentas.rx_bytes = self.cuentas.rx_bytes.wrapping_add(t.datos.len() as u64);
                    a.push(Suceso::Trama(t));
                }
                None => self.cuentas.rx_errores = self.cuentas.rx_errores.wrapping_add(1),
            }
        }
        if hubo {
            self.rx.publicar(v, p);
        }
    }

    /// Interpreta el descriptor que precede a la trama en el búfer `i`.
    /// `resto`: los búferes en que sigue la trama.
    fn leer_trama(&self, i: usize, resto: &[usize], mhz_actual: u16) -> Option<Trama> {
        let f = &self.chip.descriptor;
        let mut desc = alloc::vec![0u8; f.largo];
        self.entrada.leer(i, 0, &mut desc);
        let info5 = u32::from(o16(&desc, f.info5));
        let largo = (o32(&desc, f.info10) & 0x3fff) as usize;
        let decapsulado = (o32(&desc, f.info11) >> 8) & 0x3;
        let info13 = o32(&desc, f.info13);
        let info14 = o32(&desc, f.info14);
        // Sin terminar de escribir, FCS mala o largo mal.
        if info14 & (1 << 31) == 0 || info13 & (1 << 31 | 1 << 17) != 0 {
            return None;
        }
        let desde = f.largo.checked_add(((info5 >> 10) & 0x3) as usize)?;
        // Un monitor también ve las de control, más cortas.
        if largo < if self.monitor { 10 } else { 24 } {
            return None;
        }
        let mut datos = self.entrada.juntar(i, desde, resto, f.largo, largo)?;
        match decapsulado {
            // «raw»: viene con el FCS.
            0 => datos.truncate(largo.saturating_sub(4)),
            1 => {}
            _ => return None,
        }

        let tipo = if o32(&desc, f.mpdu + f.info4) & (1 << 9) != 0 {
            (o32(&desc, f.mpdu + f.info2) >> 2) & 0xf
        } else {
            7
        };
        let mut marcas = recibida::ORDENADA;
        let mut pn = None;
        let mut indice_clave = None;
        if info13 & (1 << 28) != 0 {
            marcas |= recibida::MICHAEL_MAL;
        }
        // Descifrada: el estado dice que salió bien y había cifrado (7 = ninguno).
        let mal = info13 & (1 << 29 | 1 << 30) != 0;
        let descifrada = !mal && (info14 >> 10) & 0x7 == 0 && tipo != 7;
        // Las «raw» (los fragmentos) conservan la cabecera y la cola del
        // cifrado: las quita la pila.
        if descifrada && decapsulado == 0 {
            marcas |= recibida::DESCIFRADA;
        } else if descifrada {
            marcas |= recibida::DESCIFRADA | recibida::SIN_CABECERA | recibida::SIN_FINAL;
            // `mpdu_start.info5`, tras `info4`.
            indice_clave = Some((o32(&desc, f.mpdu + f.info4 + 4) & 3) as u8);
            if tipo == 4 {
                marcas |= recibida::MICHAEL_BIEN;
            }
            // A las de grupo se les mira el número en el equipo.
            if info13 & (1 << 2) != 0 && matches!(tipo, 2 | 4 | 6 | 8 | 9 | 10) {
                let base = f.mpdu + f.pn;
                pn = Some(u64::from(o32(&desc, base)) | u64::from(o32(&desc, base + 4) & 0xffff) << 32);
            }
            if let Some(b) = datos.get_mut(1) {
                *b &= !0x40;
            }
        }

        // Canal en los 16 bits bajos; en 6 GHz, la frecuencia en los altos.
        let meta = o32(&desc, f.meta);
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
        let banco = ((alto >> 12) & 0x7) as usize;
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
            galletas[n] = m.leer32(e + 4) >> 12;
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
            for k in 3..8 {
                self.devolver.escribir(e, k, 0);
            }
            self.devolver.publicar(v, p);
        }
        recuperados
    }

    fn atender_errores(&mut self, v: &mut Ventana, p: &Punteros, mhz: u16, sucesos: &mut Vec<Suceso>) {
        // Excepciones del reordenador: fragmentos y tramas fuera de ventana.
        let mut hubo = false;
        while let Some(d) = self.excepcion.siguiente(p) {
            hubo = true;
            dma::recoger();
            let (bajo, alto) = (self.excepcion.leer(d, 0), self.excepcion.leer(d, 1));
            // Un fragmento va solo en su descriptor de enlace.
            let info = self.excepcion.leer(d, 2);
            let fragmento = info & (1 << 8) != 0 && info & 0xff == 1;
            let buferes = self.devolver_enlace(v, p, bajo, alto);
            let trama = match buferes.as_slice() {
                &[i] if fragmento => self.leer_trama(i, &[], mhz),
                _ => None,
            };
            match trama {
                // La pila los junta y mira su número de paquete.
                Some(t) => {
                    self.cuentas.rx_fragmentos = self.cuentas.rx_fragmentos.wrapping_add(1);
                    sucesos.push(Suceso::Trama(t));
                }
                None => self.cuentas.rx_errores = self.cuentas.rx_errores.wrapping_add(1),
            }
        }
        if hubo {
            self.excepcion.publicar(v, p);
        }

        let mut hubo = false;
        while let Some(d) = self.liberados.siguiente(p) {
            hubo = true;
            dma::recoger();
            let galleta = self.liberados.leer(d, 1) >> 12;
            let _ = self.devuelto(galleta);
            self.cuentas.rx_errores = self.cuentas.rx_errores.wrapping_add(1);
        }
        if hubo {
            self.liberados.publicar(v, p);
        }

        let mut hubo = false;
        loop {
            let Some(a) = &mut self.errores else { break };
            let Some(d) = a.siguiente(p) else { break };
            dma::recoger();
            let (bajo, alto) = (a.leer(d, 0), a.leer(d, 1));
            // Cuántos MSDU son y cómo llegó.
            let (cuantos, como) = (a.leer(d, 2) & 0xff, a.leer(d, 6));
            hubo = true;
            if self.monitor && self.propio.is_none() {
                self.ver(v, p, (bajo, alto), cuantos as usize, como, mhz, sucesos);
            } else {
                self.cuentas.rx_errores = self.cuentas.rx_errores.wrapping_add(1);
                let _ = self.devolver_enlace(v, p, bajo, alto);
            }
        }
        if hubo && let Some(a) = &mut self.errores {
            a.publicar(v, p);
        }

        let mut hubo = false;
        while self.reo_estado.siguiente(p).is_some() {
            hubo = true;
        }
        if hubo {
            self.reo_estado.publicar(v, p);
        }
    }

    /// Un MPDU del monitor: recorre sus descriptores de enlace, entrega cada
    /// MSDU y devuelve todo.
    #[allow(clippy::too_many_arguments)]
    fn ver(&mut self, v: &mut Ventana, p: &Punteros, primero: (u32, u32), cuantos: usize, como: u32, mhz: u16, a: &mut Vec<Suceso>) {
        let mut buferes: Vec<(usize, u32)> = Vec::new();
        let mut enlace = primero;
        let mut entero = true;
        // Seis por descriptor: con 64 hay de sobra para un MPDU.
        for _ in 0..64 {
            let Some(e) = self.leer_enlace_msdu(enlace.0, enlace.1) else { break };
            let suyos = self.devolver_enlace(v, p, enlace.0, enlace.1);
            entero &= suyos.len() == e.infos.len();
            buferes.extend(suyos.into_iter().zip(e.infos));
            enlace = e.siguiente;
            if enlace.0 == 0 || buferes.len() >= cuantos {
                break;
            }
        }
        if !entero || monitor::perdido(como) {
            self.cuentas.rx_errores = self.cuentas.rx_errores.wrapping_add(1);
            return;
        }
        for m in monitor::msdus(&buferes) {
            let Some((&i, resto)) = m.split_first() else { continue };
            match self.leer_trama(i, resto, mhz) {
                Some(t) => {
                    self.cuentas.rx_tramas = self.cuentas.rx_tramas.wrapping_add(1);
                    self.cuentas.rx_bytes = self.cuentas.rx_bytes.wrapping_add(t.datos.len() as u64);
                    a.push(Suceso::Trama(t));
                }
                None => self.cuentas.rx_errores = self.cuentas.rx_errores.wrapping_add(1),
            }
        }
    }

    fn leer_enlace_msdu(&self, bajo: u32, alto: u32) -> Option<monitor::Enlace> {
        let m = self.bancos.get(((alto >> 12) & 0x7) as usize)?;
        let d = (u64::from(bajo) | u64::from(alto & 0xff) << 32).checked_sub(m.bus())? as usize;
        if d % LARGO_ENLACE != 0 || d >= ENLACES_POR_BANCO * LARGO_ENLACE {
            return None;
        }
        dma::recoger();
        Some(monitor::leer_enlace(m, d))
    }

    // --- Colas de reordenamiento ------------------------------------------------------------------

    fn cola_de(&self, vdev: u8, mac: Mac) -> Option<usize> {
        self.colas.iter().position(|c| c.par == Some((vdev, mac)) || c.enlazados.contains(&(vdev, mac)))
    }

    /// Pone las colas de un par nuevo, con ventana mínima. Devuelve las que hay
    /// que contarle al firmware.
    fn poner_colas(&mut self, dma_: &Dma, v: &mut Ventana, vdev: u8, mac: Mac, numero: u16, diario: &mut Diario) -> Result<Vec<(u8, u64)>, Fallo> {
        if self.tablas.is_some() && numero > MAYOR_PAR {
            return Err(Fallo::protocolo(&format!("el par {} no cabe en la tabla de colas", numero)));
        }
        let k = match self.cola_de(vdev, mac).or_else(|| self.colas.iter().position(|c| c.par.is_none())) {
            Some(k) => k,
            None => {
                if self.colas.len() >= MAX_PARES {
                    diario.avisar(format!("no caben más de {} pares", MAX_PARES));
                    return Err(Fallo::nuevo(Causa::Lleno, "no quedan colas de recepción para otro par"));
                }
                self.colas.push(Colas { memoria: dma_.coherente(LARGO_COLAS)?, par: None, enlazados: Vec::new(), numero });
                self.colas.len() - 1
            }
        };
        let c = &mut self.colas[k];
        c.par = Some((vdev, mac));
        c.numero = numero;
        c.memoria.poner_cero(0, LARGO_COLAS);
        let mut direcciones = Vec::with_capacity(TIDS);
        for tid in 0..TIDS as u8 {
            let d = usize::from(tid) * LARGO_COLA;
            armar_cola(&c.memoria, d, tid);
            direcciones.push((tid, c.memoria.bus_en(d)));
        }
        dma::publicar();
        if self.tablas.is_none() {
            return Ok(direcciones);
        }
        for &(tid, bus) in &direcciones {
            self.anotar_en_tabla(numero, tid, bus);
        }
        self.releer_tabla(v);
        Ok(Vec::new())
    }

    /// Escribe la entrada de un par y un TID; dirección 0 para quitarla.
    fn anotar_en_tabla(&self, numero: u16, tid: u8, bus: u64) {
        let Some((tabla, _)) = &self.tablas else { return };
        if numero > MAYOR_PAR {
            return;
        }
        let d = (usize::from(numero) * TIDS + usize::from(tid)) * 8;
        let alto = if bus == 0 { 0 } else { ((bus >> 32) as u32 & 0xff) | u32::from(tid) << 16 };
        tabla.escribir::<u32>(d, bus as u32);
        tabla.escribir::<u32>(d + 4, alto);
    }

    /// Que el chip olvide lo que tenía guardado de la tabla.
    fn releer_tabla(&self, v: &mut Ventana) {
        dma::publicar();
        let x = v.leer32(UMAC_REO + QDESC_ADDR);
        v.escribir32(UMAC_REO + QDESC_ADDR, x | 1 << 6);
    }

    /// Reserva una orden del reordenador y escribe sus cabeceras.
    fn orden(&mut self, p: &Punteros, clase: u32) -> Option<usize> {
        let d = self.reo_orden.reservar(p)?;
        self.numero_orden = self.numero_orden.wrapping_add(1);
        // Cabecera de 64 bits: qué orden y cuántos bytes le siguen.
        self.reo_orden.escribir(d, 0, clase << 1 | 36 << 10);
        self.reo_orden.escribir(d, 1, 0);
        self.reo_orden.escribir(d, 2, u32::from(self.numero_orden));
        for k in 3..usize::from(PALABRAS_ORDEN) {
            self.reo_orden.escribir(d, k, 0);
        }
        Some(d)
    }

    fn actualizar_cola(&mut self, v: &mut Ventana, p: &Punteros, bus: u64, cambia: u32, info1: u32, info2: u32) -> Result<(), Fallo> {
        let d = self.orden(p, ORDEN_ACTUALIZAR_COLA).ok_or_else(|| Fallo::nuevo(Causa::Lleno, "el anillo de órdenes del reordenador está lleno"))?;
        self.reo_orden.escribir(d, 3, bus as u32);
        self.reo_orden.escribir(d, 4, ((bus >> 32) as u32 & 0xff) | cambia);
        self.reo_orden.escribir(d, 5, info1);
        self.reo_orden.escribir(d, 6, info2);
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
            info2 |= u32::from(s & 0xfff) << 13;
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
            // Tamaño 1: números de 48 bits.
            let info2 = if si { 1 << 10 } else { 0 };
            self.actualizar_cola(v, p, bus, cambia, info1, info2)?;
        }
        Ok(())
    }

    /// Invalida las colas de un par y las saca de la memoria del chip.
    fn quitar_colas(&mut self, v: &mut Ventana, p: &Punteros, vdev: u8, mac: Mac) {
        let Some(k) = self.cola_de(vdev, mac) else { return };
        for tid in 0..TIDS {
            let bus = self.colas[k].memoria.bus_en(tid * LARGO_COLA);
            // Cambia «válida» y se deja puesta mientras se vacía la caché: con
            // ella quitada el vaciado falla.
            if self.actualizar_cola(v, p, bus, 1 << 9, 1 << 16, 0).is_err() {
                break;
            }
            let trozos = if tid == usize::from(TID_SIN_QOS) { 1 } else { 4 };
            for t in 0..trozos {
                let Some(d) = self.orden(p, ORDEN_VACIAR_CACHE) else { break };
                let b = bus + t * 128;
                self.reo_orden.escribir(d, 3, b as u32);
                self.reo_orden.escribir(d, 4, (b >> 32) as u32 & 0xff);
                self.reo_orden.publicar(v, p);
            }
        }
        if self.tablas.is_some() {
            let numero = self.colas[k].numero;
            for tid in 0..TIDS as u8 {
                self.anotar_en_tabla(numero, tid, 0);
            }
            self.releer_tabla(v);
        }
        // La memoria queda para el próximo par: nunca vuelve al sistema.
        self.colas[k].par = None;
    }

    /// Lo que se cuenta en el volcado.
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
    fn mensajes_htt(&self, p: &Punteros, msi: (u64, u32)) -> Vec<Vec<u8>> {
        let mut m: Vec<Vec<u8>> = self.anillos_fw(p, msi).iter().map(htt::anillo).collect();
        // La elección va al anillo que de verdad llena cada MAC.
        if self.chip.macs == 0 {
            m.push(htt::seleccion(&self.seleccion_de(0)));
        } else {
            m.extend((0..self.chip.macs).map(|mac| htt::seleccion(&self.seleccion_de(mac))));
        }
        m
    }

    fn monitor(&mut self, si: bool) -> Vec<Vec<u8>> {
        self.monitor = si;
        if let Some(m) = &mut self.propio {
            m.puesto = si;
            return alloc::vec![m.filtro(si)];
        }
        // La elección va al anillo que de verdad llena cada MAC.
        (0..self.chip.macs.max(1)).map(|mac| htt::seleccion(&self.seleccion_de(mac))).collect()
    }

    fn vdev(&mut self, v: &mut Ventana, vdev: u8, modo: Option<Modo>) {
        let Some(modo) = modo else { return };
        if vdev >= MAX_BANCOS {
            return;
        }
        // Encapsulado «native wifi» y que se compruebe el número de vdev.
        let comun = 1 << 1 | 1 << 14;
        let banco = match modo {
            // Se busca al punto por su índice (dirección de destino).
            Modo::Estacion => comun | 1 << 9 | 1 << 11,
            // Se busca a cada estación por su dirección.
            Modo::PuntoAcceso => comun | 1 << 10,
            Modo::Monitor => return,
        };
        v.escribir32(BANCOS_DE_ENVIO + u32::from(vdev) * 4, banco);
    }

    fn lugar(&self, p: &Punteros) -> bool {
        self.hay_sitio(p)
    }

    fn enviar(&mut self, v: &mut Ventana, p: &Punteros, trama: &[u8], tid: u8, destino: &Destino, marca: u32) -> bool {
        self.mandar(v, p, trama, tid, destino, marca)
    }

    fn atender(&mut self, v: &mut Ventana, p: &Punteros, mhz: u16, a: &mut Vec<Suceso>) {
        self.atender_envios(v, p, a);
        self.atender_recepcion(v, p, mhz, a);
        self.atender_errores(v, p, mhz, a);
        if let Some(m) = &mut self.propio {
            m.atender(v, p, mhz, &mut self.cuentas, a);
        }
        self.alimentar(v, p);
    }

    fn crear_colas(
        &mut self,
        dma_: &Dma,
        v: &mut Ventana,
        _p: &Punteros,
        vdev: u8,
        mac: Mac,
        par: u16,
        diario: &mut Diario,
    ) -> Result<Vec<(u8, u64)>, Fallo> {
        self.poner_colas(dma_, v, vdev, mac, par, diario)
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
        let bus = self.cambiar_ventana(v, p, vdev, mac, tid, ventana, secuencia)?;
        // Con tabla el chip ya la conoce: no se le cuenta al firmware.
        Ok(if self.tablas.is_none() { Some(bus) } else { None })
    }

    fn numerar(&mut self, v: &mut Ventana, p: &Punteros, vdev: u8, mac: Mac, si: bool) -> Result<(), Fallo> {
        self.comprobar_numeros(v, p, vdev, mac, si)
    }

    fn borrar_colas(&mut self, v: &mut Ventana, p: &Punteros, vdev: u8, mac: Mac) {
        // Mientras otro enlace las use, solo se quita este.
        if let Some(c) = self.cola_de(vdev, mac).and_then(|k| self.colas.get_mut(k)) {
            if c.par == Some((vdev, mac))
                && let Some(otro) = c.enlazados.pop()
            {
                c.par = Some(otro);
                return;
            }
            if let Some(i) = c.enlazados.iter().position(|&e| e == (vdev, mac)) {
                c.enlazados.remove(i);
                return;
            }
        }
        self.quitar_colas(v, p, vdev, mac);
    }

    fn compartir_colas(&mut self, vdev: u8, mac: Mac, con_vdev: u8, con: Mac) -> Option<Vec<(u8, u64)>> {
        // Con tabla por par harían falta las de pares multienlace.
        if self.tablas.is_some() {
            return None;
        }
        let c = self.cola_de(con_vdev, con).and_then(|k| self.colas.get_mut(k))?;
        c.enlazados.push((vdev, mac));
        Some((0..TIDS as u8).map(|tid| (tid, c.memoria.bus_en(usize::from(tid) * LARGO_COLA))).collect())
    }

    fn estado(&self, p: &Punteros) -> String {
        self.resumen(p)
    }

    fn cuentas(&self) -> Cuentas {
        self.cuentas
    }
}

/// Dirección de la tabla de colas y si el chip la usa, desde la base del
/// reordenador.
const QDESC_ADDR: u32 = 0x7c;

/// Las dos tablas de colas que lee el chip, vacías.
fn poner_tablas(dma_: &Dma, v: &mut Ventana) -> Result<(Coherente, Coherente), Fallo> {
    let pares = dma_.coherente(LARGO_TABLA)?;
    let enlaces = dma_.coherente(LARGO_TABLA)?;
    for t in [&pares, &enlaces] {
        t.poner_cero(0, LARGO_TABLA);
    }
    dma::publicar();
    // Las bases van desplazadas 8 bits.
    v.escribir32(UMAC_REO + 0x74, (pares.bus() >> 8) as u32);
    v.escribir32(UMAC_REO + 0x78, (enlaces.bus() >> 8) as u32);
    let x = v.leer32(UMAC_REO + QDESC_ADDR);
    v.escribir32(UMAC_REO + QDESC_ADDR, x | 1 << 7);
    // El mayor número de par.
    v.escribir32(UMAC_REO + 0x88, 8191);
    Ok((pares, enlaces))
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
    let mut info = 1 | 1 << 1 | categoria << 5 | (ventana - 1) << 11 | 1 << 27;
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
    // Lista de edades y su vaciado.
    let general = v.leer32(UMAC_REO);
    v.escribir32(UMAC_REO, general | 1 << 2 | 1 << 3);
    // Los fragmentos y los BAR van al anillo 0, el de las excepciones.
    let reg = UMAC_REO + chip.anillos.varios;
    let x = v.leer32(reg);
    v.escribir32(reg, x & !0x01fe_0000);
    for (i, plazo) in [100_000u32, 100_000, 100_000, 40_000].into_iter().enumerate() {
        v.escribir32(UMAC_REO + chip.anillos.edad + i as u32 * 4, plazo);
    }
    // El reparto por resumen, todo al anillo 1: ocho entradas de 4 bits.
    for r in [0xc, 0x10] {
        v.escribir32(UMAC_REO + r, 0x1111_1111);
    }
}
