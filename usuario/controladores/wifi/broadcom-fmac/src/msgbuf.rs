//! El protocolo msgbuf de los chips PCIe: órdenes, avisos y tramas viajan por
//! anillos en la memoria del equipo. Cinco anillos comunes (órdenes, búferes
//! de recepción y tres de terminados) y un anillo de envío por destino y cola.
//! Lo que el chip escribe se comprueba antes de usarlo.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::vec;
use alloc::vec::Vec;

use controlador::familias::wifi::{ErrorTx, Mac};
use controlador::pci::dma::{publicar, recoger};
use controlador::pci::{Coherente, Dma};
use controlador::{Causa, Fallo, espera};

use crate::eventos;
use crate::transporte::Recogido;

// Tipos de mensaje.
const ERROR_GENERAL: u8 = 0x1;
const ERROR_DE_ANILLO: u8 = 0x2;
const CREAR_FLUJO: u8 = 0x3;
const FLUJO_CREADO: u8 = 0x4;
const BORRAR_FLUJO: u8 = 0x5;
const FLUJO_BORRADO: u8 = 0x6;
const ORDEN: u8 = 0x9;
const PONER_BUF_ORDEN: u8 = 0xB;
const ORDEN_TERMINADA: u8 = 0xC;
const PONER_BUF_EVENTO: u8 = 0xD;
const EVENTO: u8 = 0xE;
const ENVIAR: u8 = 0xF;
const ENVIADA: u8 = 0x10;
const PONER_BUF_RX: u8 = 0x11;
const RECIBIDA: u8 = 0x12;
const BUZON_AL_CHIP: u8 = 0x23;
const BUZON_DEL_CHIP: u8 = 0x24;

/// Identificador de la orden en vuelo (solo hay una).
const ID_ORDEN: u32 = 0xFFFE;
const PLAZO_ORDEN_US: u64 = 2_500_000;
const MAX_ENTRADA: usize = 1518;

const LARGO_DATOS: usize = 2048;
const LARGO_CONTROL: usize = 8192;
/// Búferes del chip para respuestas de órdenes y para avisos.
const DE_ORDEN: usize = 8;
const DE_AVISO: usize = 8;
/// Los identificadores de los búferes de control empiezan aquí.
const ID_CONTROL: u32 = 0x1000;
const MAX_RX: usize = 512;
const HUECOS_TX: usize = 512;
const MAX_FLUJOS: usize = 64;
const MAX_EN_ESPERA: usize = 64;
/// Los anillos de envío se numeran después de los dos comunes del equipo.
const PRIMER_FLUJO: u16 = 2;
const ITEM_FLUJO: usize = 48;
const PROFUNDIDAD_FLUJO: u16 = 512;
/// Cola del chip según la prioridad.
const COLA_DE: [u8; 8] = [0, 1, 1, 0, 2, 2, 3, 3];

/// Cómo se llega a los índices de los anillos y al timbre del chip.
pub trait Enlace {
    fn leer_indice(&self, en: usize) -> u16;
    fn escribir_indice(&self, en: usize, valor: u16);
    fn timbre(&self);
}

/// Un anillo en memoria del equipo.
pub struct Anillo {
    pub memoria: Coherente,
    pub profundidad: u16,
    pub item: usize,
    /// Índice que mueve el equipo (escritura o lectura según el sentido).
    mio: u16,
    /// Dónde están los índices de escritura y de lectura.
    en_w: usize,
    en_r: usize,
}

impl Anillo {
    pub fn nuevo(dma: &Dma, profundidad: u16, item: usize, en_w: usize, en_r: usize) -> Result<Anillo, Fallo> {
        let memoria = dma.coherente(usize::from(profundidad) * item)?;
        memoria.poner_cero(0, usize::from(profundidad) * item);
        Ok(Anillo { memoria, profundidad, item, mio: 0, en_w, en_r })
    }

    /// Deja un mensaje en un anillo hacia el chip y lo anuncia. `false`: lleno.
    fn meter(&mut self, e: &dyn Enlace, mensaje: &[u8]) -> bool {
        let leido = e.leer_indice(self.en_r);
        if leido >= self.profundidad {
            return false;
        }
        let libres = if leido <= self.mio { self.profundidad - self.mio + leido } else { leido - self.mio };
        if libres <= 1 {
            return false;
        }
        let en = usize::from(self.mio) * self.item;
        self.memoria.poner_cero(en, self.item);
        let n = mensaje.len().min(self.item);
        self.memoria.copiar_a(en, mensaje.get(..n).unwrap_or(&[]));
        self.mio = (self.mio + 1) % self.profundidad;
        publicar();
        e.escribir_indice(self.en_w, self.mio);
        e.timbre();
        true
    }

    /// Los mensajes que el chip dejó, desde `salto` bytes de cada entrada.
    fn sacar(&mut self, e: &dyn Enlace, salto: usize, destino: &mut Vec<[u8; 48]>) -> Result<(), Fallo> {
        let escrito = e.leer_indice(self.en_w);
        if escrito >= self.profundidad {
            return Err(Fallo::protocolo(format!("índice de anillo imposible: {escrito} de {}", self.profundidad)));
        }
        recoger();
        while self.mio != escrito {
            let en = usize::from(self.mio) * self.item + salto.min(self.item);
            let n = self.item.saturating_sub(salto).min(48);
            let mut m = [0u8; 48];
            self.memoria.copiar_de(en, m.get_mut(..n).unwrap_or(&mut []));
            destino.push(m);
            self.mio = (self.mio + 1) % self.profundidad;
        }
        publicar();
        e.escribir_indice(self.en_r, self.mio);
        Ok(())
    }
}

/// Búferes de un mismo tamaño repartidos en bloques de 64 KiB.
struct Almacen {
    bloques: Vec<Coherente>,
    largo: usize,
}

impl Almacen {
    fn nuevo(dma: &Dma, cuantos: usize, largo: usize) -> Result<Almacen, Fallo> {
        let por_bloque = 0x1_0000 / largo;
        let mut bloques = Vec::new();
        for _ in 0..cuantos.div_ceil(por_bloque) {
            bloques.push(dma.coherente(por_bloque * largo)?);
        }
        Ok(Almacen { bloques, largo })
    }

    fn lugar(&self, n: usize) -> Option<(&Coherente, usize)> {
        let por_bloque = 0x1_0000 / self.largo;
        Some((self.bloques.get(n / por_bloque)?, (n % por_bloque) * self.largo))
    }

    fn bus(&self, n: usize) -> u64 {
        self.lugar(n).map_or(0, |(b, en)| b.bus_en(en))
    }

    fn leer(&self, n: usize, desde: usize, largo: usize) -> Option<Vec<u8>> {
        if desde.checked_add(largo)? > self.largo {
            return None;
        }
        let (bloque, en) = self.lugar(n)?;
        let mut d = vec![0u8; largo];
        recoger();
        bloque.copiar_de(en + desde, &mut d);
        Some(d)
    }

    fn escribir(&self, n: usize, datos: &[u8]) {
        if let Some((bloque, en)) = self.lugar(n)
            && datos.len() <= self.largo
        {
            bloque.copiar_a(en, datos);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Estado {
    Creando,
    Abierto,
    /// Se borra en cuanto el chip devuelva lo que tiene.
    Cerrando,
    Borrando,
}

struct Flujo {
    /// Índice de la interfaz en el firmware.
    interfaz: u8,
    destino: Mac,
    cola: u8,
    estado: Estado,
    anillo: Anillo,
    en_vuelo: u16,
    /// Tramas que esperan a que el anillo exista.
    espera: VecDeque<(Vec<u8>, u8, u32)>,
}

#[derive(Clone, Copy, Default)]
struct Envio {
    ocupado: bool,
    flujo: u16,
    marca: u32,
}

/// La respuesta a una orden.
struct Respuesta {
    estado: i16,
    datos: Vec<u8>,
}

/// Lo que dice el chip al pedir los anillos.
pub struct Forma {
    pub max_flujos: u16,
    pub rx_publicar: u16,
    /// Bytes que el chip deja libres al principio de cada entrada y búfer.
    pub rx_salto: u32,
    /// Versión 7 en adelante: entradas de terminado más largas.
    pub largas: bool,
}

/// Dónde están los índices de cada anillo; lo calcula el bus.
pub struct Lugares {
    /// Índices de escritura y de lectura hacia el chip, el primero.
    pub h2d_w: usize,
    pub h2d_r: usize,
    pub d2h_w: usize,
    pub d2h_r: usize,
    /// Lo que ocupa cada índice.
    pub paso: usize,
}

pub struct Msgbuf {
    dma: Dma,
    lugares: Lugares,
    /// Órdenes y búferes de recepción, hacia el chip.
    pub control: Anillo,
    pub bufs_rx: Anillo,
    /// Terminados de órdenes, de envío y de recepción, desde el chip.
    pub fin_control: Anillo,
    pub fin_tx: Anillo,
    pub fin_rx: Anillo,
    salto: usize,
    entrada: Coherente,
    rx: Almacen,
    puestos: Vec<bool>,
    control_rx: Almacen,
    puestos_control: [bool; DE_ORDEN + DE_AVISO],
    tx: Almacen,
    envios: Vec<Envio>,
    flujos: Vec<Option<Flujo>>,
    /// Las interfaces que son punto de acceso: un bit por índice.
    como_punto: u16,
    transaccion: u16,
    respuesta: Option<Respuesta>,
    /// Lo que el chip dijo por su buzón y aún no se atendió.
    pub buzon: u32,
}

fn le16(m: &[u8], en: usize) -> u16 {
    m.get(en..en + 2).and_then(|d| d.try_into().ok()).map_or(0, u16::from_le_bytes)
}

fn le32(m: &[u8], en: usize) -> u32 {
    m.get(en..en + 4).and_then(|d| d.try_into().ok()).map_or(0, u32::from_le_bytes)
}

fn cabecera<const N: usize>(tipo: u8, interfaz: u8, id: u32) -> [u8; N] {
    let mut m = [0u8; N];
    if let Some(c) = m.get_mut(..8) {
        c[0] = tipo;
        c[1] = interfaz;
        c[4..8].copy_from_slice(&id.to_le_bytes());
    }
    m
}

impl Msgbuf {
    pub fn nuevo(dma: Dma, lugares: Lugares, forma: &Forma) -> Result<Msgbuf, Fallo> {
        let (w, r, paso) = (lugares.h2d_w, lugares.h2d_r, lugares.paso);
        let control = Anillo::nuevo(&dma, 64, 40, w, r)?;
        let bufs_rx = Anillo::nuevo(&dma, 2048, 32, w + paso, r + paso)?;
        let (w, r) = (lugares.d2h_w, lugares.d2h_r);
        let (item_tx, item_rx) = if forma.largas { (24, 40) } else { (16, 32) };
        let fin_control = Anillo::nuevo(&dma, 64, 24, w, r)?;
        let fin_tx = Anillo::nuevo(&dma, 1024, item_tx, w + paso, r + paso)?;
        let fin_rx = Anillo::nuevo(&dma, 2048, item_rx, w + 2 * paso, r + 2 * paso)?;
        let salto = usize::try_from(forma.rx_salto).ok().filter(|&s| s <= 64);
        let salto = salto.ok_or_else(|| Fallo::protocolo(format!("desplazamiento de recepción imposible: {}", forma.rx_salto)))?;
        let n = usize::from(forma.rx_publicar).clamp(1, MAX_RX);
        let flujos = usize::from(forma.max_flujos).min(MAX_FLUJOS);
        Ok(Msgbuf {
            entrada: dma.coherente(LARGO_CONTROL)?,
            rx: Almacen::nuevo(&dma, n, LARGO_DATOS)?,
            puestos: vec![false; n],
            control_rx: Almacen::nuevo(&dma, DE_ORDEN + DE_AVISO, LARGO_CONTROL)?,
            puestos_control: [false; DE_ORDEN + DE_AVISO],
            tx: Almacen::nuevo(&dma, HUECOS_TX, LARGO_DATOS)?,
            envios: vec![Envio::default(); HUECOS_TX],
            flujos: (0..flujos).map(|_| None).collect(),
            como_punto: 0,
            transaccion: 0,
            respuesta: None,
            buzon: 0,
            salto,
            control,
            bufs_rx,
            fin_control,
            fin_tx,
            fin_rx,
            lugares,
            dma,
        })
    }

    /// Entrega al chip todos los búferes que no tiene.
    pub fn reponer(&mut self, e: &dyn Enlace) {
        for i in 0..self.puestos.len() {
            if self.puestos.get(i) != Some(&false) {
                continue;
            }
            let mut m: [u8; 32] = cabecera(PONER_BUF_RX, 0, i as u32);
            m[10..12].copy_from_slice(&(LARGO_DATOS as u16).to_le_bytes());
            m[24..32].copy_from_slice(&self.rx.bus(i).to_le_bytes());
            if !self.bufs_rx.meter(e, &m) {
                break;
            }
            if let Some(p) = self.puestos.get_mut(i) {
                *p = true;
            }
        }
        for i in 0..DE_ORDEN + DE_AVISO {
            if self.puestos_control.get(i) != Some(&false) {
                continue;
            }
            let tipo = if i < DE_ORDEN { PONER_BUF_ORDEN } else { PONER_BUF_EVENTO };
            let mut m: [u8; 40] = cabecera(tipo, 0, ID_CONTROL + i as u32);
            m[8..10].copy_from_slice(&(LARGO_CONTROL as u16).to_le_bytes());
            m[16..24].copy_from_slice(&self.control_rx.bus(i).to_le_bytes());
            if !self.control.meter(e, &m) {
                break;
            }
            if let Some(p) = self.puestos_control.get_mut(i) {
                *p = true;
            }
        }
    }

    /// Manda una orden al firmware y espera su respuesta, atendiendo entretanto
    /// todo lo demás.
    #[allow(clippy::too_many_arguments)]
    pub fn orden(&mut self, e: &dyn Enlace, interfaz: u8, orden: u32, datos: &[u8], respuesta: usize, recogido: &mut Recogido) -> Result<Vec<u8>, Fallo> {
        let largo = datos.len().max(respuesta).min(LARGO_CONTROL);
        let manda = largo.min(MAX_ENTRADA);
        if datos.len() > MAX_ENTRADA {
            return Err(Fallo::nuevo(Causa::Argumento, format!("la orden {orden} no cabe: {} bytes", datos.len())));
        }
        self.entrada.poner_cero(0, manda);
        self.entrada.copiar_a(0, datos);
        self.transaccion = self.transaccion.wrapping_add(1);
        let mut m: [u8; 40] = cabecera(ORDEN, interfaz, ID_ORDEN);
        m[8..12].copy_from_slice(&orden.to_le_bytes());
        m[12..14].copy_from_slice(&self.transaccion.to_le_bytes());
        m[14..16].copy_from_slice(&(manda as u16).to_le_bytes());
        m[16..18].copy_from_slice(&(largo as u16).to_le_bytes());
        m[24..32].copy_from_slice(&self.entrada.bus().to_le_bytes());
        self.respuesta = None;
        if !self.control.meter(e, &m) {
            return Err(Fallo::nuevo(Causa::Lleno, "el anillo de órdenes está lleno"));
        }
        let mut roto = None;
        espera::hasta(PLAZO_ORDEN_US, || match self.atender(e, recogido) {
            Ok(()) => self.respuesta.is_some(),
            Err(f) => {
                roto = Some(f);
                true
            }
        });
        if let Some(f) = roto {
            return Err(f);
        }
        let r = self.respuesta.take().ok_or_else(|| Fallo::plazo(&format!("la respuesta a la orden {orden}")))?;
        if r.estado < 0 {
            return Err(Fallo::nuevo(Causa::Rechazado, format!("el firmware rechazó la orden {orden}: error {}", r.estado)));
        }
        let mut d = r.datos;
        d.truncate(respuesta);
        Ok(d)
    }

    /// Recoge todo lo que el chip dejó en sus anillos y repone búferes.
    pub fn atender(&mut self, e: &dyn Enlace, recogido: &mut Recogido) -> Result<(), Fallo> {
        let mut mensajes = Vec::new();
        self.fin_rx.sacar(e, self.salto, &mut mensajes)?;
        self.fin_tx.sacar(e, self.salto, &mut mensajes)?;
        self.fin_control.sacar(e, self.salto, &mut mensajes)?;
        for m in &mensajes {
            self.mensaje(e, m, recogido);
        }
        self.cerrar_vacios(e);
        self.reponer(e);
        Ok(())
    }

    fn mensaje(&mut self, e: &dyn Enlace, m: &[u8; 48], recogido: &mut Recogido) {
        let id = le32(m, 4);
        match m[0] {
            RECIBIDA => {
                let i = id as usize;
                if self.puestos.get(i) != Some(&true) {
                    return;
                }
                if let Some(p) = self.puestos.get_mut(i) {
                    *p = false;
                }
                let (largo, desde, marcas) = (usize::from(le16(m, 14)), usize::from(le16(m, 16)), le16(m, 18));
                let desde = if desde == 0 { self.salto } else { desde };
                // 802.11 solo llega en modo monitor; un aviso no puede venir como
                // dato.
                if let Some(d) = self.rx.leer(i, desde, largo) {
                    if marcas & 7 == 2 {
                        recogido.monitor.push(d);
                    } else if !eventos::es_aviso(&d) {
                        recogido.tramas.push((m[1], d));
                    }
                }
            }
            EVENTO => {
                if let Some(i) = self.soltar_control(id, DE_ORDEN) {
                    let largo = usize::from(le16(m, 12));
                    if let Some(d) = self.control_rx.leer(i, self.salto, largo) {
                        recogido.avisos.push(d);
                    }
                }
            }
            ORDEN_TERMINADA => {
                let estado = le16(m, 8) as i16;
                let largo = usize::from(le16(m, 12));
                let propia = le16(m, 14) == self.transaccion;
                let Some(i) = self.soltar_control(id, 0) else { return };
                if propia {
                    let datos = self.control_rx.leer(i, 0, largo.min(LARGO_CONTROL)).unwrap_or_default();
                    self.respuesta = Some(Respuesta { estado, datos });
                }
            }
            ENVIADA => {
                let Some(i) = (id as usize).checked_sub(1) else { return };
                let Some(envio) = self.envios.get_mut(i).filter(|x| x.ocupado) else { return };
                envio.ocupado = false;
                let (flujo, marca) = (envio.flujo, envio.marca);
                if let Some(Some(f)) = self.flujos.get_mut(usize::from(flujo)) {
                    f.en_vuelo = f.en_vuelo.saturating_sub(1);
                }
                recogido.enviadas.push((marca, le16(m, 8) == 0));
                recogido.hay_lugar = true;
            }
            FLUJO_CREADO => self.creado(e, le16(m, 10), le16(m, 8), recogido),
            FLUJO_BORRADO => {
                if let Some(f) = le16(m, 10).checked_sub(PRIMER_FLUJO).and_then(|i| self.flujos.get_mut(usize::from(i))) {
                    *f = None;
                }
                recogido.hay_lugar = true;
            }
            BUZON_DEL_CHIP => self.buzon |= le32(m, 8),
            ERROR_GENERAL => recogido.notas.push(format!("el firmware informa de un error general {}", le16(m, 8))),
            ERROR_DE_ANILLO => {
                recogido.notas.push(format!("el firmware informa de un error {} en el anillo {}", le16(m, 8), le16(m, 10)));
            }
            _ => {}
        }
    }

    /// El hueco de control `id`, si de verdad lo tenía el chip y es de su clase.
    fn soltar_control(&mut self, id: u32, clase: usize) -> Option<usize> {
        let i = usize::try_from(id.checked_sub(ID_CONTROL)?).ok()?;
        if (i >= DE_ORDEN) != (clase >= DE_ORDEN) {
            return None;
        }
        let p = self.puestos_control.get_mut(i)?;
        core::mem::replace(p, false).then_some(i)
    }

    // --- Envío --------------------------------------------------------------------------------

    pub fn modo_punto(&mut self, interfaz: u8, si: bool) {
        let bit = 1u16.checked_shl(u32::from(interfaz)).unwrap_or(0);
        self.como_punto = if si { self.como_punto | bit } else { self.como_punto & !bit };
    }

    pub fn transmitir(&mut self, e: &dyn Enlace, interfaz: u8, trama: &[u8], prioridad: u8, marca: u32) -> Result<(), ErrorTx> {
        let (Some(da), Some(sa)) = (trama.get(..6), trama.get(6..12)) else { return Err(ErrorTx::Medida) };
        if trama.len() < 14 || trama.len() - 14 > LARGO_DATOS {
            return Err(ErrorTx::Medida);
        }
        let mut destino: Mac = da.try_into().map_err(|_| ErrorTx::Medida)?;
        let origen: Mac = sa.try_into().map_err(|_| ErrorTx::Medida)?;
        let mut cola = COLA_DE[usize::from(prioridad & 7)];
        let como_punto = self.como_punto.checked_shr(u32::from(interfaz)).unwrap_or(0) & 1 != 0;
        if como_punto && destino[0] & 1 != 0 {
            destino = [0xFF; 6];
            cola = 0;
        }
        // Como estación hay un solo destino: el punto.
        let existe = self.flujos.iter().position(|f| {
            f.as_ref().is_some_and(|f| {
                f.interfaz == interfaz
                    && f.cola == cola
                    && (!como_punto || f.destino == destino)
                    && matches!(f.estado, Estado::Creando | Estado::Abierto)
            })
        });
        let n = match existe {
            Some(n) => n,
            None => self.crear(e, interfaz, destino, origen, cola).map_err(|()| ErrorTx::ColaLlena)?,
        };
        let Some(Some(f)) = self.flujos.get_mut(n) else { return Err(ErrorTx::ColaLlena) };
        if f.estado == Estado::Creando {
            if f.espera.len() >= MAX_EN_ESPERA {
                return Err(ErrorTx::ColaLlena);
            }
            f.espera.push_back((trama.to_vec(), prioridad, marca));
            return Ok(());
        }
        self.encolar(e, n, trama, prioridad, marca)
    }

    fn crear(&mut self, e: &dyn Enlace, interfaz: u8, destino: Mac, origen: Mac, cola: u8) -> Result<usize, ()> {
        let n = self.flujos.iter().position(Option::is_none).ok_or(())?;
        let numero = n as u16 + PRIMER_FLUJO;
        let paso = self.lugares.paso;
        let anillo = Anillo::nuevo(
            &self.dma,
            PROFUNDIDAD_FLUJO,
            ITEM_FLUJO,
            self.lugares.h2d_w + usize::from(numero) * paso,
            self.lugares.h2d_r + usize::from(numero) * paso,
        )
        .map_err(|_| ())?;
        // El chip espera los índices del anillo nuevo en cero.
        e.escribir_indice(anillo.en_w, 0);
        e.escribir_indice(anillo.en_r, 0);
        let mut m: [u8; 40] = cabecera(CREAR_FLUJO, interfaz, 0);
        m[8..14].copy_from_slice(&destino);
        m[14..20].copy_from_slice(&origen);
        m[20] = [0, 1, 4, 6][usize::from(cola & 3)];
        m[22..24].copy_from_slice(&numero.to_le_bytes());
        m[28..30].copy_from_slice(&PROFUNDIDAD_FLUJO.to_le_bytes());
        m[30..32].copy_from_slice(&(ITEM_FLUJO as u16).to_le_bytes());
        m[32..40].copy_from_slice(&anillo.memoria.bus().to_le_bytes());
        if !self.control.meter(e, &m) {
            return Err(());
        }
        let flujo = Flujo { interfaz, destino, cola, estado: Estado::Creando, anillo, en_vuelo: 0, espera: VecDeque::new() };
        *self.flujos.get_mut(n).ok_or(())? = Some(flujo);
        Ok(n)
    }

    fn creado(&mut self, e: &dyn Enlace, numero: u16, estado: u16, recogido: &mut Recogido) {
        let Some(n) = numero.checked_sub(PRIMER_FLUJO).map(usize::from) else { return };
        let Some(Some(f)) = self.flujos.get_mut(n) else { return };
        if estado != 0 {
            recogido.notas.push(format!("el firmware no creó el anillo de envío {numero}: estado {estado}"));
            recogido.enviadas.extend(f.espera.iter().map(|x| (x.2, false)));
            if let Some(f) = self.flujos.get_mut(n) {
                *f = None;
            }
            return;
        }
        if f.estado != Estado::Creando {
            return;
        }
        f.estado = Estado::Abierto;
        let espera = core::mem::take(&mut f.espera);
        for (trama, prioridad, marca) in espera {
            if self.encolar(e, n, &trama, prioridad, marca).is_err() {
                recogido.enviadas.push((marca, false));
            }
        }
    }

    fn encolar(&mut self, e: &dyn Enlace, n: usize, trama: &[u8], prioridad: u8, marca: u32) -> Result<(), ErrorTx> {
        let i = self.envios.iter().position(|x| !x.ocupado).ok_or(ErrorTx::ColaLlena)?;
        let datos = trama.get(14..).ok_or(ErrorTx::Medida)?;
        let interfaz = self.flujos.get(n).and_then(Option::as_ref).ok_or(ErrorTx::ColaLlena)?.interfaz;
        self.tx.escribir(i, datos);
        let mut m: [u8; ITEM_FLUJO] = cabecera(ENVIAR, interfaz, i as u32 + 1);
        m[8..22].copy_from_slice(trama.get(..14).ok_or(ErrorTx::Medida)?);
        // Trama 802.3 con su prioridad.
        m[22] = 1 | (prioridad & 7) << 5;
        m[23] = 1;
        m[32..40].copy_from_slice(&self.tx.bus(i).to_le_bytes());
        m[42..44].copy_from_slice(&(datos.len() as u16).to_le_bytes());
        let Some(Some(f)) = self.flujos.get_mut(n) else { return Err(ErrorTx::ColaLlena) };
        if !f.anillo.meter(e, &m) {
            return Err(ErrorTx::ColaLlena);
        }
        f.en_vuelo = f.en_vuelo.saturating_add(1);
        if let Some(x) = self.envios.get_mut(i) {
            *x = Envio { ocupado: true, flujo: n as u16, marca };
        }
        Ok(())
    }

    /// Cierra los anillos de envío: todos, o los de una interfaz.
    pub fn soltar_flujos(&mut self, e: &dyn Enlace, interfaz: Option<u8>) {
        for f in self.flujos.iter_mut().flatten() {
            if interfaz.is_none_or(|i| i == f.interfaz) && matches!(f.estado, Estado::Creando | Estado::Abierto) {
                f.estado = Estado::Cerrando;
                f.espera.clear();
            }
        }
        self.cerrar_vacios(e);
    }

    fn cerrar_vacios(&mut self, e: &dyn Enlace) {
        for (n, f) in self.flujos.iter_mut().enumerate() {
            let Some(f) = f else { continue };
            if f.estado != Estado::Cerrando || f.en_vuelo != 0 {
                continue;
            }
            let mut m: [u8; 40] = cabecera(BORRAR_FLUJO, f.interfaz, 0);
            m[8..10].copy_from_slice(&(n as u16 + PRIMER_FLUJO).to_le_bytes());
            if self.control.meter(e, &m) {
                f.estado = Estado::Borrando;
            }
        }
    }

    /// El buzón hacia el chip cuando va por el anillo de órdenes.
    pub fn buzon_al_chip(&mut self, e: &dyn Enlace, datos: u32) -> Result<(), Fallo> {
        let mut m: [u8; 40] = cabecera(BUZON_AL_CHIP, 0xFF, 0);
        m[8..12].copy_from_slice(&datos.to_le_bytes());
        if self.control.meter(e, &m) { Ok(()) } else { Err(Fallo::nuevo(Causa::Lleno, "el anillo de órdenes está lleno")) }
    }

    /// Anillos abiertos y tramas en el chip, para `describir`.
    pub fn estado(&self) -> (usize, usize) {
        (self.flujos.iter().flatten().count(), self.envios.iter().filter(|x| x.ocupado).count())
    }
}
