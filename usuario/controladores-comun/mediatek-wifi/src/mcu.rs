//! Las órdenes al MCU de los chips «connac» y la carga de su firmware.
//!
//! Una orden lleva un descriptor de envío (32 bytes), una cabecera propia y el
//! cuerpo; el MCU contesta con un evento que repite el número de secuencia. Lo
//! que llegue sin haberse pedido se guarda para atenderlo después.

use alloc::string::String;
use alloc::vec::Vec;

use controlador::{Causa, Fallo};

use crate::bytes::{self, Escritor};

/// Órdenes sin extensión.
pub mod cmd {
    pub const TARGET_ADDRESS_LEN_REQ: u8 = 0x01;
    pub const FW_START_REQ: u8 = 0x02;
    pub const PATCH_START_REQ: u8 = 0x05;
    pub const PATCH_FINISH_REQ: u8 = 0x07;
    pub const PATCH_SEM_CONTROL: u8 = 0x10;
    /// Parámetros del procesador de datos (WA).
    pub const WA_PARAM: u8 = 0xc4;
    pub const EXT_CID: u8 = 0xed;
    pub const FW_SCATTER: u8 = 0xee;
}

/// La cabecera de un evento de connac1: 16 bytes de descriptor y 12 propios.
pub const CABECERA_EVENTO_1: usize = 28;
/// La cabecera de un evento de connac2: 24 bytes de descriptor y 12 propios.
pub const CABECERA_EVENTO: usize = 36;
/// La dirección de parche con la que se usa `PATCH_START_REQ` (además de 0x900000).
const DIRECCION_PARCHE: u32 = 0x20_0000;

/// Plazo de una orden normal.
pub const PLAZO: u64 = 3_000_000;
/// Plazo de las de arranque, que hacen calibrar al chip.
pub const PLAZO_ARRANQUE: u64 = 20_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Orden {
    Simple(u8),
    /// Extendida (por `EXT_CID`).
    Ext(u8),
    /// Extendida que solo consulta.
    ExtConsulta(u8),
    /// «Offload» (CE) que fija.
    Ce(u8),
    CeConsulta(u8),
    /// Unificada.
    Uni(u16),
    UniConsulta(u16),
    /// Unificada para otro destino del chip (`destino::*`), en connac3.
    UniA(u16, u8),
    /// Un parámetro que se le fija al procesador de datos (WA) del MT7996.
    Wa(u8),
}

/// Quién atiende una orden dentro del chip (`s2d_index`).
pub mod destino {
    /// El procesador de la radio (WM).
    pub const RADIO: u8 = 0;
    /// El de datos (WA).
    pub const DATOS: u8 = 2;
    /// Los dos.
    pub const AMBOS: u8 = 3;
}

/// En qué difiere la cabecera de la orden según la generación.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Generacion {
    /// MT7615, MT7663 y MT7611.
    Connac1,
    Connac2,
    Connac3,
}

impl Generacion {
    /// Los bytes de un evento antes de su cuerpo: el descriptor (16, 24 o 32) y
    /// los 12 propios.
    pub fn cabecera_evento(self) -> usize {
        match self {
            Generacion::Connac1 => CABECERA_EVENTO_1,
            Generacion::Connac2 => CABECERA_EVENTO,
            Generacion::Connac3 => CABECERA_EVENTO + 8,
        }
    }
}

/// Arma el mensaje completo de una orden.
pub fn armar(generacion: Generacion, orden: Orden, secuencia: u8, cuerpo: &[u8]) -> Vec<u8> {
    // Los trozos de firmware van crudos, salvo en connac1.
    let descarga = orden == Orden::Simple(cmd::FW_SCATTER);
    if descarga && generacion != Generacion::Connac1 {
        return cuerpo.to_vec();
    }
    let uni = matches!(orden, Orden::Uni(_) | Orden::UniConsulta(_) | Orden::UniA(..));
    let cabecera = if uni { 48 } else { 64 };
    let total = cabecera + cuerpo.len();
    let mut e = Escritor::nuevo();
    // La cola de recepción del MCU; en connac1 la de descarga es otra.
    let cola: u32 = match generacion {
        Generacion::Connac1 if descarga => 0x1e,
        Generacion::Connac1 => 0,
        _ => 0x20,
    };
    // TXD: largo, tipo «orden» y cola.
    e.le32(match generacion {
        Generacion::Connac1 => (total as u32 & 0xffff) | 1 << 31 | cola << 26,
        _ => (total as u32 & 0xffff) | 2 << 23 | cola << 25,
    });
    e.le32(match generacion {
        // Formato largo, cabecera «orden» y el tipo de paquete (orden o firmware).
        Generacion::Connac1 => 1 << 15 | 1 << 13 | if descarga { 3 } else { 2 } << 24,
        // Formato largo y cabecera «orden».
        Generacion::Connac2 => 1 << 31 | 1 << 16,
        Generacion::Connac3 => 1 << 14,
    });
    e.ceros(24);
    e.le16((total - 32) as u16);
    match orden {
        Orden::Uni(id) | Orden::UniConsulta(id) | Orden::UniA(id, _) => {
            let consulta = matches!(orden, Orden::UniConsulta(_));
            // Acuse | unificada | fijar.
            let mut opcion: u8 = if consulta { 0x03 } else { 0x07 };
            // En connac3, HIF_CTRL y CHIP_CONFIG no piden acuse.
            if generacion == Generacion::Connac3 && !consulta && (id == 0x07 || id == 0x0e) {
                opcion &= !1;
            }
            let a = match orden {
                Orden::UniA(_, a) => a,
                _ => destino::RADIO,
            };
            e.le16(id).u8(0).u8(0xa0).u8(0).u8(secuencia).le16(0).u8(a).u8(opcion).ceros(4);
        }
        _ => {
            let (cid, ext, consulta, con_marca) = match orden {
                Orden::Simple(c) => (c, 0, false, false),
                Orden::Ext(x) => (cmd::EXT_CID, x, false, true),
                Orden::ExtConsulta(x) => (cmd::EXT_CID, x, true, true),
                Orden::Ce(c) => (c, 0, false, true),
                Orden::CeConsulta(c) => (c, 0, true, true),
                Orden::Wa(p) => (cmd::WA_PARAM, p, false, true),
                Orden::Uni(_) | Orden::UniConsulta(_) | Orden::UniA(..) => (0, 0, false, false),
            };
            let fijar = if !con_marca { 3 } else if consulta { 0 } else { 1 };
            // pq_id: puerto del MCU y cola.
            e.le16(1 << 15 | (cola as u16) << 10);
            e.u8(cid).u8(0xa0).u8(fijar).u8(secuencia);
            let a = if matches!(orden, Orden::Wa(_)) { destino::DATOS } else { destino::RADIO };
            e.u8(0).u8(ext).u8(a).u8(u8::from(ext != 0));
            e.ceros(20);
        }
    }
    e.bytes(cuerpo);
    e.fin()
}

/// Por dónde viajan las órdenes y los eventos: lo pone cada bus.
pub trait Mensajero {
    /// A la cola de órdenes, o a la de descarga de firmware. Espera lugar.
    fn mandar_mcu(&mut self, mensaje: Vec<u8>, descarga: bool) -> Result<(), Fallo>;
    /// El siguiente evento del MCU, esperando hasta `plazo_us`. Los paquetes de
    /// otra clase que lleguen mientras se guardan para después.
    fn evento_mcu(&mut self, plazo_us: u64) -> Result<Option<Vec<u8>>, Fallo>;
}

/// Lo que se saca de un evento.
#[derive(Clone, Copy, Debug)]
pub struct Evento {
    pub eid: u8,
    pub secuencia: u8,
    /// Bit 2: no se pidió (unificado).
    pub opcion: u8,
    pub ext: u8,
}

pub fn leer_evento(generacion: Generacion, paquete: &[u8]) -> Option<Evento> {
    let cuerpo = generacion.cabecera_evento();
    // En connac1 no hay byte de opción.
    let opcion = if generacion == Generacion::Connac1 { 0 } else { bytes::byte(paquete, cuerpo - 6)? };
    Some(Evento {
        eid: bytes::byte(paquete, cuerpo - 8)?,
        secuencia: bytes::byte(paquete, cuerpo - 7)?,
        opcion,
        ext: bytes::byte(paquete, cuerpo - 4).unwrap_or(0),
    })
}

/// Los eventos que el firmware manda por su cuenta aunque traigan secuencia.
fn es_suelto(e: &Evento) -> bool {
    e.opcion & 4 != 0 || e.secuencia == 0 || matches!(e.eid, 0x07 | 0x0d | 0x0f | 0x13 | 0x23 | 0x27 | 0x96 | 0xf0)
}

pub struct Mcu {
    generacion: Generacion,
    secuencia: u8,
    /// Eventos sin pedir, pendientes de atender.
    pub sueltos: Vec<Vec<u8>>,
    /// Órdenes que no contestaron a tiempo desde el último arranque.
    pub sin_respuesta: u32,
    /// El MT7996 y parientes dicen la clave de cifrado de su parche de otra
    /// manera.
    pub parche_7996: bool,
}

impl Mcu {
    pub fn nuevo(generacion: Generacion) -> Mcu {
        Mcu { generacion, secuencia: 0, sueltos: Vec::new(), sin_respuesta: 0, parche_7996: false }
    }

    pub fn reiniciar(&mut self) {
        self.sueltos.clear();
        self.sin_respuesta = 0;
    }

    fn siguiente(&mut self) -> u8 {
        self.secuencia = self.secuencia.wrapping_add(1) & 0xf;
        if self.secuencia == 0 {
            self.secuencia = 1;
        }
        self.secuencia
    }

    /// Guarda un evento que llegó fuera de una espera.
    pub fn guardar(&mut self, paquete: Vec<u8>) {
        // Sin límite un firmware en bucle llenaría la memoria.
        if self.sueltos.len() < 256 {
            self.sueltos.push(paquete);
        }
    }

    /// Manda sin esperar respuesta.
    pub fn mandar(&mut self, t: &mut dyn Mensajero, orden: Orden, cuerpo: &[u8]) -> Result<(), Fallo> {
        let s = self.siguiente();
        t.mandar_mcu(armar(self.generacion, orden, s, cuerpo), false)
    }

    /// Un trozo de firmware, por la cola de descarga.
    pub fn trozo(&mut self, t: &mut dyn Mensajero, datos: &[u8]) -> Result<(), Fallo> {
        let s = self.siguiente();
        t.mandar_mcu(armar(self.generacion, Orden::Simple(cmd::FW_SCATTER), s, datos), true)
    }

    /// Manda y devuelve el evento que contesta, entero.
    pub fn pedir(&mut self, t: &mut dyn Mensajero, orden: Orden, cuerpo: &[u8], plazo_us: u64) -> Result<Vec<u8>, Fallo> {
        let s = self.siguiente();
        t.mandar_mcu(armar(self.generacion, orden, s, cuerpo), false).map_err(|f| f.en(&alloc::format!("mandar la orden {:?}", orden)))?;
        let inicio = biblioteca::tiempo::monotonico();
        loop {
            let pasado = u64::try_from(biblioteca::tiempo::monotonico().saturating_sub(inicio)).unwrap_or(u64::MAX) / 1000;
            if pasado >= plazo_us {
                break;
            }
            let Some(paquete) = t.evento_mcu(plazo_us - pasado)? else { break };
            match leer_evento(self.generacion, &paquete) {
                Some(e) if e.secuencia == s && !es_suelto(&e) => return Ok(paquete),
                Some(e) if es_suelto(&e) => self.guardar(paquete),
                // Una respuesta atrasada de otra orden se descarta.
                _ => {}
            }
        }
        self.sin_respuesta = self.sin_respuesta.saturating_add(1);
        Err(Fallo::plazo(&alloc::format!("el MCU no contestó la orden {:?} (secuencia {}) en {} ms", orden, s, plazo_us / 1000)))
    }

    /// Una orden unificada cuyo acuse trae `{cid, estado}`: falla si el estado
    /// no es 0. Las que contestan otra cosa se dan por buenas.
    pub fn uni(&mut self, t: &mut dyn Mensajero, id: u16, cuerpo: &[u8]) -> Result<(), Fallo> {
        self.uni_a(t, id, destino::RADIO, cuerpo)
    }

    /// Como `uni`, para otro destino del chip.
    pub fn uni_a(&mut self, t: &mut dyn Mensajero, id: u16, a: u8, cuerpo: &[u8]) -> Result<(), Fallo> {
        let r = self.pedir(t, Orden::UniA(id, a), cuerpo, PLAZO)?;
        let cuerpo = self.generacion.cabecera_evento();
        let (cid, estado) = (bytes::byte(&r, cuerpo), bytes::le32(&r, cuerpo + 4));
        match (cid, estado) {
            (Some(c), Some(e)) if u16::from(c) == id && e != 0 => Err(Fallo::nuevo(
                Causa::Rechazado,
                alloc::format!("el MCU rechazó la orden unificada {:#04x} con el estado {:#010x}", id, e),
            )),
            _ => Ok(()),
        }
    }

    /// En las respuestas del semáforo y del fin del parche, el byte de estado.
    fn estado_parche(&self, respuesta: &[u8]) -> Option<u8> {
        bytes::byte(respuesta, self.generacion.cabecera_evento() - 4)
    }

    // --- Firmware ---

    fn semaforo(&mut self, t: &mut dyn Mensajero, tomar: bool) -> Result<u8, Fallo> {
        let r = self.pedir(t, Orden::Simple(cmd::PATCH_SEM_CONTROL), &u32::from(tomar).to_le_bytes(), PLAZO_ARRANQUE)?;
        self.estado_parche(&r).ok_or_else(|| Fallo::protocolo("respuesta corta del semáforo del parche"))
    }

    fn preparar(&mut self, t: &mut dyn Mensajero, direccion: u32, largo: u32, modo: u32) -> Result<(), Fallo> {
        let mut e = Escritor::nuevo();
        e.le32(direccion).le32(largo).le32(modo);
        let parche = direccion == DIRECCION_PARCHE
            || direccion == 0x90_0000
            || (self.generacion == Generacion::Connac3 && direccion == 0xe000_2800);
        let c = if parche { cmd::PATCH_START_REQ } else { cmd::TARGET_ADDRESS_LEN_REQ };
        self.pedir(t, Orden::Simple(c), &e.fin(), PLAZO_ARRANQUE)?;
        Ok(())
    }

    fn repartir(&mut self, t: &mut dyn Mensajero, datos: &[u8], trozo: usize) -> Result<(), Fallo> {
        for parte in datos.chunks(trozo.max(4)) {
            self.trozo(t, parte)?;
        }
        Ok(())
    }

    /// Carga el parche de ROM (`*_patch_mcu_*.bin`), salvo que ya esté puesto.
    pub fn cargar_parche(&mut self, t: &mut dyn Mensajero, nombre: &str, imagen: &[u8], trozo: usize) -> Result<String, Fallo> {
        match self.semaforo(t, true)? {
            1 => return Ok(alloc::format!("{}: el parche ya estaba cargado", nombre)),
            2 => {}
            otro => return Err(Fallo::protocolo(alloc::format!("{}: el semáforo del parche contestó {}", nombre, otro))),
        }
        let r = self.parche_tomado(t, nombre, imagen, trozo);
        // El semáforo se suelta haya ido bien o mal.
        let suelta = self.semaforo(t, false);
        let texto = r?;
        match suelta? {
            3 => Ok(texto),
            otro => Err(Fallo::protocolo(alloc::format!("{}: soltar el semáforo del parche contestó {}", nombre, otro))),
        }
    }

    fn parche_tomado(&mut self, t: &mut dyn Mensajero, nombre: &str, imagen: &[u8], trozo: usize) -> Result<String, Fallo> {
        // Cabecera de 96 bytes (todo big-endian) y 64 por sección.
        const CABECERA: usize = 96;
        const SECCION: usize = 64;
        let mal = |que: &str| Fallo::protocolo(alloc::format!("{}: {}", nombre, que));
        let regiones = bytes::be32(imagen, 44).ok_or_else(|| mal("más corto que su cabecera"))? as usize;
        if regiones > imagen.len().saturating_sub(CABECERA) / SECCION {
            return Err(mal("dice más secciones de las que caben"));
        }
        for i in 0..regiones {
            let s = CABECERA + i * SECCION;
            let campo = |o: usize| bytes::be32(imagen, s + o).ok_or_else(|| mal("sección cortada"));
            let (tipo, desde) = (campo(0)?, campo(4)? as usize);
            let (direccion, largo, cifrado) = (campo(12)?, campo(16)?, campo(20)?);
            if tipo & 0xffff != 2 {
                return Err(mal("una sección de un tipo desconocido"));
            }
            let datos = desde.checked_add(largo as usize).and_then(|fin| imagen.get(desde..fin)).ok_or_else(|| mal("una sección que se sale del archivo"))?;
            // Pedir respuesta, y si la sección va cifrada, cómo.
            let mut modo: u32 = 1 << 31;
            if cifrado != u32::MAX && self.parche_7996 {
                let clave = match cifrado >> 24 {
                    0 => None,
                    1 => Some(cifrado),
                    2 => Some(cifrado >> 8),
                    otro => return Err(mal(&alloc::format!("cifrado de sección {} desconocido", otro))),
                };
                if let Some(k) = clave {
                    modo |= 1 | (k & 3) << 1 | 1 << 3;
                }
            } else if cifrado != u32::MAX {
                match cifrado >> 24 {
                    0 => {}
                    1 => modo |= 1 | (cifrado & 3) << 1 | 1 << 3,
                    2 => modo |= 1 | 1 << 6 | 1 << 3,
                    otro => return Err(mal(&alloc::format!("cifrado de sección {} desconocido", otro))),
                }
            }
            self.preparar(t, direccion, largo, modo)?;
            self.repartir(t, datos, trozo)?;
        }
        let r = self.pedir(t, Orden::Simple(cmd::PATCH_FINISH_REQ), &[0; 4], PLAZO_ARRANQUE)?;
        match self.estado_parche(&r) {
            Some(0) => {}
            otro => return Err(mal(&alloc::format!("el fin del parche contestó {:?}", otro))),
        }
        let fecha = imagen.get(..16).map(texto).unwrap_or_default();
        Ok(alloc::format!("{}: parche de {} ({} secciones)", nombre, fecha, regiones))
    }

    /// Carga una imagen de RAM (con su cola de regiones) y la arranca. `wa`: es
    /// la del procesador de datos (MT7915).
    pub fn cargar_ram(&mut self, t: &mut dyn Mensajero, nombre: &str, imagen: &[u8], trozo: usize, wa: bool) -> Result<String, Fallo> {
        // Modo de descarga y opción de arranque del procesador de datos.
        let (modo, opcion) = if wa { (1 << 4, 1 << 2) } else { (0, 0) };
        self.cargar_imagen(t, nombre, imagen, trozo, modo, opcion)
    }

    /// El firmware del procesador de señal del MT7996.
    pub fn cargar_dsp(&mut self, t: &mut dyn Mensajero, nombre: &str, imagen: &[u8], trozo: usize) -> Result<String, Fallo> {
        self.cargar_imagen(t, nombre, imagen, trozo, 1 << 4, 1 << 3)
    }

    fn cargar_imagen(&mut self, t: &mut dyn Mensajero, nombre: &str, imagen: &[u8], trozo: usize, modo_extra: u32, opcion_extra: u32) -> Result<String, Fallo> {
        const COLA: usize = 36;
        const REGION: usize = 40;
        let mal = |que: &str| Fallo::protocolo(alloc::format!("{}: {}", nombre, que));
        let cola = imagen.len().checked_sub(COLA).ok_or_else(|| mal("más corto que su cola"))?;
        let regiones = usize::from(bytes::byte(imagen, cola + 2).ok_or_else(|| mal("cola cortada"))?);
        let tabla = cola.checked_sub(regiones * REGION).ok_or_else(|| mal("dice más regiones de las que caben"))?;
        let version = imagen.get(cola + 7..cola + 17).map(texto).unwrap_or_default();
        let fecha = imagen.get(cola + 17..cola + 32).map(texto).unwrap_or_default();
        let mut desde = 0usize;
        let mut arranque = 0u32;
        for i in 0..regiones {
            let r = tabla + i * REGION;
            let (Some(direccion), Some(largo), Some(rasgos)) = (bytes::le32(imagen, r + 16), bytes::le32(imagen, r + 20), bytes::byte(imagen, r + 24)) else {
                return Err(mal("región cortada"));
            };
            let fin = desde.checked_add(largo as usize).filter(|f| *f <= tabla).ok_or_else(|| mal("una región que se sale del archivo"))?;
            // Bit 6: la región no se descarga (tablas que lee el controlador).
            if rasgos & 0x40 == 0 {
                if rasgos & 0x20 != 0 {
                    arranque = direccion;
                }
                let mut modo: u32 = 1 << 31 | u32::from((rasgos >> 1) & 3) << 1;
                if rasgos & 1 != 0 {
                    modo |= 1 | 1 << 3;
                }
                if rasgos & 0x10 != 0 {
                    modo |= 1 << 6;
                }
                modo |= modo_extra;
                self.preparar(t, direccion, largo, modo)?;
                self.repartir(t, &imagen[desde..fin], trozo)?;
            }
            desde = fin;
        }
        let mut e = Escritor::nuevo();
        let opcion = u32::from(arranque != 0) | opcion_extra;
        e.le32(opcion).le32(arranque);
        self.pedir(t, Orden::Simple(cmd::FW_START_REQ), &e.fin(), PLAZO_ARRANQUE)?;
        Ok(alloc::format!("{}: versión {} de {}", nombre, version, fecha))
    }
}

/// El cuerpo de la región de tablas que no se descarga, de un tipo dado (las
/// tablas de potencia por país, CLC, van con el tipo 2).
pub fn region_sin_descarga(imagen: &[u8], tipo: u8) -> Option<&[u8]> {
    const COLA: usize = 36;
    const REGION: usize = 40;
    let cola = imagen.len().checked_sub(COLA)?;
    let regiones = usize::from(bytes::byte(imagen, cola + 2)?);
    let tabla = cola.checked_sub(regiones * REGION)?;
    let mut desde = 0usize;
    for i in 0..regiones {
        let r = tabla + i * REGION;
        let largo = bytes::le32(imagen, r + 20)? as usize;
        let fin = desde.checked_add(largo).filter(|f| *f <= tabla)?;
        if bytes::byte(imagen, r + 24)? & 0x40 != 0 && bytes::byte(imagen, r + 25)? == tipo {
            return imagen.get(desde..fin);
        }
        desde = fin;
    }
    None
}

/// Un texto de tamaño fijo del firmware, sin los ceros.
pub fn texto(d: &[u8]) -> String {
    d.iter().take_while(|c| **c != 0).filter(|c| c.is_ascii_graphic() || **c == b' ').map(|c| *c as char).collect()
}
