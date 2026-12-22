//! virtio-gpu en 2D: recursos en la memoria del anfitrión que el invitado
//! llena desde la suya, salidas que muestran un recurso y un cursor. Un
//! cliente lee la superficie de cada salida para mostrarla donde quiera. Las
//! peticiones se hacen en el acto, así que una cerca (`fence`) está cumplida
//! al responder.

use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;

use crate::interfaz::MemoriaInvitado;

use super::cola::{Cadena, Tramo};
use super::transporte::{Colas, Modelo, Transporte};
use super::Falla;

pub const PEDIR_SALIDAS: u32 = 0x100;
pub const CREAR_2D: u32 = 0x101;
pub const SOLTAR: u32 = 0x102;
pub const PONER_SALIDA: u32 = 0x103;
pub const MOSTRAR: u32 = 0x104;
pub const TRANSFERIR_2D: u32 = 0x105;
pub const DAR_RESPALDO: u32 = 0x106;
pub const QUITAR_RESPALDO: u32 = 0x107;
pub const CURSOR_PONER: u32 = 0x300;
pub const CURSOR_MOVER: u32 = 0x301;

pub const BIEN: u32 = 0x1100;
pub const BIEN_SALIDAS: u32 = 0x1101;
pub const ERROR: u32 = 0x1200;
pub const SIN_MEMORIA: u32 = 0x1201;
pub const SALIDA_INVALIDA: u32 = 0x1202;
pub const RECURSO_INVALIDO: u32 = 0x1203;
pub const PARAMETRO_INVALIDO: u32 = 0x1205;

const BANDERA_CERCA: u32 = 1;
const EVENTO_SALIDAS: u32 = 1;
const LARGO_CABECERA: u64 = 24;
pub const MAXIMO_SALIDAS: usize = 16;
const MAXIMO_LADO: u32 = 8192;
const MAXIMO_BYTES: usize = 256 << 20;
const MAXIMO_RECURSOS: usize = 4096;
const MAXIMO_TRAMOS: u32 = 16384;

/// Los formatos de 32 bits de la especificación.
const FORMATOS: [u32; 8] = [1, 2, 3, 4, 67, 68, 121, 134];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rectangulo {
    pub x: u32,
    pub y: u32,
    pub ancho: u32,
    pub alto: u32,
}

impl Rectangulo {
    fn dentro_de(&self, ancho: u32, alto: u32) -> bool {
        self.x.checked_add(self.ancho).is_some_and(|f| f <= ancho) && self.y.checked_add(self.alto).is_some_and(|f| f <= alto)
    }
}

struct Recurso {
    formato: u32,
    ancho: u32,
    alto: u32,
    pixeles: Vec<u8>,
    respaldo: Vec<Tramo>,
}

#[derive(Clone, Copy, Default)]
struct Salida {
    /// Tamaño que se le anuncia al invitado; 0 es desconectada.
    ancho: u32,
    alto: u32,
    recurso: u32,
    zona: Rectangulo,
    version: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cursor {
    pub salida: u32,
    pub x: u32,
    pub y: u32,
    pub recurso: u32,
    pub punto_x: u32,
    pub punto_y: u32,
}

/// La imagen que muestra una salida: píxeles de 4 bytes, fila por fila, en el
/// formato del recurso.
#[derive(Clone, Debug)]
pub struct Superficie {
    pub ancho: u32,
    pub alto: u32,
    pub formato: u32,
    pub pixeles: Vec<u8>,
    /// Sube cada vez que el invitado muestra algo nuevo.
    pub version: u64,
}

pub struct Video {
    salidas: Vec<Salida>,
    recursos: BTreeMap<u32, Recurso>,
    bytes: usize,
    cursor: Cursor,
    eventos: u32,
}

fn u32_de(b: &[u8], p: usize) -> u32 {
    u32::from_le_bytes([b[p], b[p + 1], b[p + 2], b[p + 3]])
}

impl Video {
    /// Con el tamaño de cada salida (de 1 a 16).
    pub fn nuevo(modos: &[(u32, u32)]) -> Video {
        let salidas = modos
            .iter()
            .take(MAXIMO_SALIDAS)
            .map(|&(ancho, alto)| Salida { ancho, alto, ..Salida::default() })
            .collect();
        Video { salidas, recursos: BTreeMap::new(), bytes: 0, cursor: Cursor::default(), eventos: 0 }
    }

    pub fn cursor(&self) -> Cursor {
        self.cursor
    }

    /// Los píxeles del recurso del cursor (64×64).
    pub fn imagen_cursor(&self) -> Option<&[u8]> {
        self.recursos.get(&self.cursor.recurso).map(|r| r.pixeles.as_slice())
    }

    pub fn version(&self, salida: usize) -> u64 {
        self.salidas.get(salida).map_or(0, |s| s.version)
    }

    /// Copia de lo que muestra una salida.
    pub fn superficie(&self, salida: usize) -> Option<Superficie> {
        let s = self.salidas.get(salida)?;
        let r = self.recursos.get(&s.recurso)?;
        let ancho = s.zona.ancho as usize * 4;
        let mut pixeles = Vec::new();
        pixeles.try_reserve_exact(ancho * s.zona.alto as usize).ok()?;
        for fila in 0..s.zona.alto {
            let desde = ((s.zona.y + fila) as usize * r.ancho as usize + s.zona.x as usize) * 4;
            pixeles.extend_from_slice(&r.pixeles[desde..desde + ancho]);
        }
        Some(Superficie { ancho: s.zona.ancho, alto: s.zona.alto, formato: r.formato, pixeles, version: s.version })
    }

    fn crear(&mut self, d: &[u8]) -> u32 {
        let (id, formato, ancho, alto) = (u32_de(d, 0), u32_de(d, 4), u32_de(d, 8), u32_de(d, 12));
        if id == 0 || self.recursos.contains_key(&id) {
            return RECURSO_INVALIDO;
        }
        if !FORMATOS.contains(&formato) || ancho == 0 || alto == 0 || ancho > MAXIMO_LADO || alto > MAXIMO_LADO {
            return PARAMETRO_INVALIDO;
        }
        let largo = ancho as usize * alto as usize * 4;
        let mut pixeles = Vec::new();
        if self.recursos.len() >= MAXIMO_RECURSOS || self.bytes + largo > MAXIMO_BYTES || pixeles.try_reserve_exact(largo).is_err() {
            return SIN_MEMORIA;
        }
        pixeles.resize(largo, 0);
        self.bytes += largo;
        self.recursos.insert(id, Recurso { formato, ancho, alto, pixeles, respaldo: Vec::new() });
        BIEN
    }

    fn soltar(&mut self, id: u32) -> u32 {
        let Some(r) = self.recursos.remove(&id) else { return RECURSO_INVALIDO };
        self.bytes -= r.pixeles.len();
        for s in self.salidas.iter_mut().filter(|s| s.recurso == id) {
            s.recurso = 0;
            s.version += 1;
        }
        if self.cursor.recurso == id {
            self.cursor.recurso = 0;
        }
        BIEN
    }

    fn rectangulo(d: &[u8]) -> Rectangulo {
        Rectangulo { x: u32_de(d, 0), y: u32_de(d, 4), ancho: u32_de(d, 8), alto: u32_de(d, 12) }
    }

    fn poner_salida(&mut self, d: &[u8]) -> u32 {
        let (zona, n, id) = (Self::rectangulo(d), u32_de(d, 16) as usize, u32_de(d, 20));
        let Some(s) = self.salidas.get_mut(n) else { return SALIDA_INVALIDA };
        if id == 0 {
            s.recurso = 0;
        } else {
            let Some(r) = self.recursos.get(&id) else { return RECURSO_INVALIDO };
            if zona.ancho == 0 || zona.alto == 0 || !zona.dentro_de(r.ancho, r.alto) {
                return PARAMETRO_INVALIDO;
            }
            (s.recurso, s.zona) = (id, zona);
        }
        s.version += 1;
        BIEN
    }

    fn mostrar(&mut self, d: &[u8]) -> u32 {
        let (zona, id) = (Self::rectangulo(d), u32_de(d, 16));
        let Some(r) = self.recursos.get(&id) else { return RECURSO_INVALIDO };
        if !zona.dentro_de(r.ancho, r.alto) {
            return PARAMETRO_INVALIDO;
        }
        for s in self.salidas.iter_mut().filter(|s| s.recurso == id) {
            s.version += 1;
        }
        BIEN
    }

    fn transferir(&mut self, m: &dyn MemoriaInvitado, d: &[u8]) -> Result<u32, Falla> {
        let zona = Self::rectangulo(d);
        let desde = u64::from(u32_de(d, 16)) | u64::from(u32_de(d, 20)) << 32;
        let Some(r) = self.recursos.get_mut(&u32_de(d, 24)) else { return Ok(RECURSO_INVALIDO) };
        if !zona.dentro_de(r.ancho, r.alto) {
            return Ok(PARAMETRO_INVALIDO);
        }
        if r.respaldo.is_empty() {
            return Ok(ERROR);
        }
        let total: u64 = r.respaldo.iter().map(|t| u64::from(t.largo)).sum();
        let paso = u64::from(r.ancho) * 4;
        let fila = u64::from(zona.ancho) * 4;
        for n in 0..u64::from(zona.alto) {
            let origen = desde.checked_add(n * paso).filter(|o| o.checked_add(fila).is_some_and(|f| f <= total));
            let Some(mut origen) = origen else { return Ok(PARAMETRO_INVALIDO) };
            let mut destino = ((u64::from(zona.y) + n) * paso + u64::from(zona.x) * 4) as usize;
            let mut resto = fila;
            for t in &r.respaldo {
                if resto == 0 {
                    break;
                }
                if origen >= u64::from(t.largo) {
                    origen -= u64::from(t.largo);
                    continue;
                }
                let k = (u64::from(t.largo) - origen).min(resto);
                let direccion = t.direccion.checked_add(origen).ok_or_else(|| Falla::nueva("el respaldo de un recurso pasa del final"))?;
                m.leer(direccion, &mut r.pixeles[destino..destino + k as usize])?;
                destino += k as usize;
                resto -= k;
                origen = 0;
            }
        }
        Ok(BIEN)
    }

    fn dar_respaldo(&mut self, m: &dyn MemoriaInvitado, c: &Cadena, d: &[u8]) -> Result<u32, Falla> {
        let (id, n) = (u32_de(d, 0), u32_de(d, 4));
        let Some(r) = self.recursos.get_mut(&id) else { return Ok(RECURSO_INVALIDO) };
        if n == 0 || n > MAXIMO_TRAMOS || !r.respaldo.is_empty() {
            return Ok(PARAMETRO_INVALIDO);
        }
        let mut lista = vec![0u8; n as usize * 16];
        c.leer_exacto(m, LARGO_CABECERA + 8, &mut lista)?;
        r.respaldo = lista
            .chunks_exact(16)
            .map(|e| Tramo { direccion: u64::from(u32_de(e, 0)) | u64::from(u32_de(e, 4)) << 32, largo: u32_de(e, 8) })
            .collect();
        Ok(BIEN)
    }

    fn salidas(&self) -> Vec<u8> {
        let mut r = Vec::with_capacity(MAXIMO_SALIDAS * 24);
        for n in 0..MAXIMO_SALIDAS {
            let s = self.salidas.get(n).copied().unwrap_or_default();
            let activa = u32::from(s.ancho != 0 && s.alto != 0);
            for v in [0, 0, s.ancho, s.alto, activa, 0] {
                r.extend_from_slice(&v.to_le_bytes());
            }
        }
        r
    }

    fn peticion(&mut self, m: &dyn MemoriaInvitado, c: &Cadena, cursor: bool) -> Result<u32, Falla> {
        let mut cabecera = [0u8; LARGO_CABECERA as usize];
        c.leer_exacto(m, 0, &mut cabecera)?;
        let tipo = u32_de(&cabecera, 0);
        let largo: usize = match tipo {
            CREAR_2D => 16,
            SOLTAR | DAR_RESPALDO | QUITAR_RESPALDO => 8,
            PONER_SALIDA | MOSTRAR => 24,
            TRANSFERIR_2D | CURSOR_PONER | CURSOR_MOVER => 32,
            _ => 0,
        };
        let mut d = [0u8; 32];
        c.leer_exacto(m, LARGO_CABECERA, &mut d[..largo])?;
        let mut cuerpo = Vec::new();
        let respuesta = match (cursor, tipo) {
            (true, CURSOR_PONER | CURSOR_MOVER) => {
                (self.cursor.salida, self.cursor.x, self.cursor.y) = (u32_de(&d, 0), u32_de(&d, 4), u32_de(&d, 8));
                if tipo == CURSOR_PONER {
                    let id = u32_de(&d, 16);
                    self.cursor.recurso = if self.recursos.contains_key(&id) { id } else { 0 };
                    (self.cursor.punto_x, self.cursor.punto_y) = (u32_de(&d, 20), u32_de(&d, 24));
                }
                BIEN
            }
            (false, PEDIR_SALIDAS) => {
                cuerpo = self.salidas();
                BIEN_SALIDAS
            }
            (false, CREAR_2D) => self.crear(&d),
            (false, SOLTAR) => self.soltar(u32_de(&d, 0)),
            (false, PONER_SALIDA) => self.poner_salida(&d),
            (false, MOSTRAR) => self.mostrar(&d),
            (false, TRANSFERIR_2D) => self.transferir(m, &d)?,
            (false, DAR_RESPALDO) => self.dar_respaldo(m, c, &d)?,
            (false, QUITAR_RESPALDO) => match self.recursos.get_mut(&u32_de(&d, 0)) {
                Some(r) => {
                    r.respaldo.clear();
                    BIEN
                }
                None => RECURSO_INVALIDO,
            },
            _ => ERROR,
        };
        // Las órdenes de cursor pueden venir sin lugar para respuesta.
        if c.largo_escritura() == 0 {
            return Ok(0);
        }
        let mut salida = vec![0u8; LARGO_CABECERA as usize];
        salida[0..4].copy_from_slice(&respuesta.to_le_bytes());
        if u32_de(&cabecera, 4) & BANDERA_CERCA != 0 {
            salida[4..8].copy_from_slice(&BANDERA_CERCA.to_le_bytes());
            salida[8..20].copy_from_slice(&cabecera[8..20]);
        }
        salida.extend_from_slice(&cuerpo);
        Ok(c.escribir(m, 0, &salida)? as u32)
    }
}

impl Transporte<Video> {
    /// Cambia el tamaño de una salida (0×0 la desconecta) y avisa.
    pub fn cambiar_modo(&self, salida: usize, ancho: u32, alto: u32) {
        self.intervenir(|v, colas| {
            if let Some(s) = v.salidas.get_mut(salida) {
                (s.ancho, s.alto) = (ancho, alto);
                v.eventos |= EVENTO_SALIDAS;
                colas.avisar_configuracion();
            }
            Ok(())
        });
    }
}

impl Modelo for Video {
    fn tipo(&self) -> u16 {
        16
    }

    fn nombre(&self) -> &'static str {
        "virtio-gpu"
    }

    fn clase(&self) -> u32 {
        0x03_80_00
    }

    fn caracteristicas(&self) -> u64 {
        0
    }

    fn numero_colas(&self) -> u16 {
        2
    }

    fn tamano_cola(&self, cola: u16) -> u16 {
        if cola == 0 { 256 } else { 16 }
    }

    fn configuracion(&self) -> Vec<u8> {
        let mut c = Vec::with_capacity(16);
        for v in [self.eventos, 0, self.salidas.len() as u32, 0] {
            c.extend_from_slice(&v.to_le_bytes());
        }
        c
    }

    fn escribir_configuracion(&mut self, desde: usize, datos: &[u8]) {
        if desde == 4 {
            if let Ok(b) = <[u8; 4]>::try_from(datos) {
                self.eventos &= !u32::from_le_bytes(b);
            }
        }
    }

    fn reiniciar(&mut self) {
        self.recursos.clear();
        self.bytes = 0;
        self.cursor = Cursor::default();
        self.eventos = 0;
        for s in self.salidas.iter_mut().filter(|s| s.recurso != 0) {
            (s.recurso, s.zona) = (0, Rectangulo::default());
            s.version += 1;
        }
    }

    fn atender(&mut self, cola: u16, colas: &mut Colas<'_>) -> Result<(), Falla> {
        colas.vaciar_cola(cola, |m, c| self.peticion(m, c, cola == 1))
    }
}
