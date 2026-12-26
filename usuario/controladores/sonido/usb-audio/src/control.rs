//! Los pedidos de clase de USB Audio a las entidades de la interfaz
//! AudioControl y a los puntos, y los relojes de 2.0 y 3.0.

use alloc::format;
use alloc::vec::Vec;

use controlador::buses::usb::{AparatoUsb, Pedido, tipo};
use controlador::{Causa, Con, Fallo};

use crate::modelo::{Clase, Control, Version};
use crate::rarezas::{self, Rarezas};

/// `bRequest`: en 1.0, el atributo actual, mínimo, máximo y paso; desde 2.0, el
/// actual y el rango.
const FIJAR: u8 = 0x01;
const ACTUAL_1: u8 = 0x81;
const MINIMO_1: u8 = 0x82;
const MAXIMO_1: u8 = 0x83;
const PASO_1: u8 = 0x84;
const ACTUAL: u8 = 0x01;
const RANGO: u8 = 0x02;
/// `HIGH_CAPABILITY_DESCRIPTOR` (3.0, 5.2.2).
const DESCRIPTOR_LARGO: u8 = 0x06;

/// En 4.0 todo va en el bloque de datos (5.3.1): `PUSH` manda dirección y
/// valor; `PULL` manda la dirección y después lee.
const PUSH: u8 = 0x01;
const PULL: u8 = 0x02;
/// `wAttribute` (A.22).
const CUR_4: u16 = 0x0001;
const RANGE_4: u16 = 0x0003;
const CAP_4: u16 = 0x0004;
const DESCRIPTOR_4: u16 = 0x0006;
/// `bmControlCaps`: se escribe; el rango es una lista de valores.
const CAP_ESCRIBE: u8 = 0x01;
const CAP_LISTA: u8 = 0x04;
/// El mayor descriptor extendido que se lee.
const MAX_DESCRIPTOR: usize = 2048;

/// Mandos de una fuente y de un selector de reloj (2.0, A.17).
const FRECUENCIA: u8 = 0x01;
const RELOJ_VALIDO: u8 = 0x02;
const ELEGIR_RELOJ: u8 = 0x01;
/// Frecuencia de un punto en 1.0.
const FRECUENCIA_PUNTO: u16 = 0x0100;

pub const PLAZO_MS: u32 = 1000;

/// Con qué se le habla a las entidades.
#[derive(Clone, Copy)]
pub struct Canal<'a> {
    pub aparato: &'a dyn AparatoUsb,
    pub version: Version,
    /// El número de la interfaz AudioControl.
    pub interfaz: u8,
    pub rarezas: &'a Rarezas,
    /// El pin de entrada de la dirección de 4.0: 1 en una unidad de funciones.
    pub pin: u16,
}

/// El rango de un mando en sus unidades.
#[derive(Clone, Copy, Debug)]
pub struct Rango {
    pub minimo: i16,
    pub maximo: i16,
    pub paso: i16,
}

impl Canal<'_> {
    /// El mismo canal, dirigido a los mandos de una unidad de funciones.
    pub fn de_unidad(self) -> Self {
        Canal { pin: 1, ..self }
    }

    /// Los doce bytes de la dirección de un mando en 4.0.
    fn direccion(&self, entidad: u16, mando: u16, atributo: u16, canal: u16) -> [u8; 12] {
        let mut d = [0u8; 12];
        for (k, v) in [entidad, mando, atributo, canal, canal, self.pin].into_iter().enumerate() {
            d[2 * k..2 * k + 2].copy_from_slice(&v.to_le_bytes());
        }
        d
    }

    fn pedido_4(&self, pedido: u8) -> Pedido {
        Pedido { tipo: tipo::CLASE | tipo::INTERFAZ, pedido, valor: 0, indice: u16::from(self.interfaz) }
    }

    fn traer(&self, direccion: &[u8; 12], destino: &mut [u8]) -> Result<usize, Fallo> {
        self.sacar(self.pedido_4(PULL), direccion)?;
        self.entrar(self.pedido_4(PULL), destino)
    }

    /// Un descriptor extendido de 4.0 entero.
    pub fn descriptor(&self, numero: u16) -> Result<Vec<u8>, Fallo> {
        let mut d = [0u8; 12];
        d[..2].copy_from_slice(&numero.to_le_bytes());
        d[4..6].copy_from_slice(&DESCRIPTOR_4.to_le_bytes());
        let mut b = alloc::vec![0u8; MAX_DESCRIPTOR];
        let n = self.traer(&d, &mut b)?;
        let largo = usize::from(u16::from_le_bytes([b[0], b[1]])).min(n);
        if largo < 10 {
            return Err(Fallo::protocolo(format!("el descriptor {} llegó corto", numero)));
        }
        b.truncate(largo);
        Ok(b)
    }

    /// `bmControlCaps` de un mando de 4.0.
    fn capacidades(&self, mando: u8, canal: u8, entidad: u16) -> Result<u8, Fallo> {
        let mut b = [0u8; 1];
        let d = self.direccion(entidad, u16::from(mando), CAP_4, u16::from(canal));
        if self.traer(&d, &mut b)? < 1 {
            return Err(Fallo::protocolo(format!("el mando {:#04x} de la entidad {} no dijo sus capacidades", mando, entidad)));
        }
        Ok(b[0])
    }

    /// Si un mando admite escritura; antes de 4.0 ya lo dicen los descriptores.
    pub fn escribible(&self, mando: u8, canal: u8, entidad: u16) -> bool {
        self.version != Version::V4 || self.capacidades(mando, canal, entidad).is_ok_and(|c| c & CAP_ESCRIBE != 0)
    }

    /// El rango de un mando de 4.0 como tramos `(mínimo, máximo, paso)` de
    /// `ANCHO` bytes.
    fn tramos<const ANCHO: usize>(&self, mando: u8, canal: u8, entidad: u16) -> Result<Vec<[[u8; ANCHO]; 3]>, Fallo> {
        let lista = self.capacidades(mando, canal, entidad)? & CAP_LISTA != 0;
        let mut b = alloc::vec![0u8; 512];
        let d = self.direccion(entidad, u16::from(mando), RANGE_4, u16::from(canal));
        let n = self.traer(&d, &mut b)?.min(b.len());
        let cuantos = usize::from(u16::from_le_bytes([b[0], b[1]]));
        let en = |k: usize| {
            let mut v = [0u8; ANCHO];
            v.copy_from_slice(&b[2 + k * ANCHO..2 + (k + 1) * ANCHO]);
            v
        };
        let caben = n.saturating_sub(2) / ANCHO;
        Ok(if lista {
            (0..cuantos.min(caben)).map(|k| [en(k), en(k), [0u8; ANCHO]]).collect()
        } else {
            (0..cuantos.min(caben / 3)).map(|k| [en(3 * k), en(3 * k + 1), en(3 * k + 2)]).collect()
        })
    }

    /// Elige el pin de un selector (de audio o de reloj).
    pub fn elegir(&self, mando: u8, entidad: u16, pin: u8) -> Result<(), Fallo> {
        if self.version == Version::V4 {
            self.fijar(mando, 0, entidad, &[pin, 0])
        } else {
            self.fijar(mando, 0, entidad, &[pin])
        }
    }

    fn pedido(&self, pedido: u8, mando: u8, canal: u8, entidad: u16) -> Pedido {
        Pedido {
            tipo: tipo::CLASE | tipo::INTERFAZ,
            pedido,
            valor: u16::from(mando) << 8 | u16::from(canal),
            indice: entidad << 8 | u16::from(self.interfaz),
        }
    }

    fn entrar(&self, pedido: Pedido, destino: &mut [u8]) -> Result<usize, Fallo> {
        let r = self.aparato.control_entrada(pedido, destino, PLAZO_MS);
        self.rarezas.tras_control();
        r
    }

    fn sacar(&self, pedido: Pedido, datos: &[u8]) -> Result<(), Fallo> {
        let r = self.aparato.control_salida(pedido, datos, PLAZO_MS);
        self.rarezas.tras_control();
        match r {
            Err(f) if f.causa != Causa::Ausente && self.rarezas.tiene(rarezas::IGNORAR_ERRORES) => Ok(()),
            r => r,
        }
    }

    /// El valor actual de un mando, de `N` bytes.
    pub fn actual<const N: usize>(&self, mando: u8, canal: u8, entidad: u16) -> Result<[u8; N], Fallo> {
        let mut b = [0u8; N];
        let n = match self.version {
            Version::V4 => self.traer(&self.direccion(entidad, u16::from(mando), CUR_4, u16::from(canal)), &mut b)?,
            Version::V1 => self.entrar(self.pedido(ACTUAL_1, mando, canal, entidad), &mut b)?,
            _ => self.entrar(self.pedido(ACTUAL, mando, canal, entidad), &mut b)?,
        };
        if n < N {
            return Err(Fallo::protocolo(format!("el mando {:#04x} de la entidad {} contestó {} bytes de {}", mando, entidad, n, N)));
        }
        Ok(b)
    }

    pub fn fijar(&self, mando: u8, canal: u8, entidad: u16, datos: &[u8]) -> Result<(), Fallo> {
        if self.version == Version::V4 {
            let mut b = Vec::from(self.direccion(entidad, u16::from(mando), CUR_4, u16::from(canal)));
            b.extend_from_slice(datos);
            return self.sacar(self.pedido_4(PUSH), &b);
        }
        self.sacar(self.pedido(FIJAR, mando, canal, entidad), datos)
    }

    /// El rango de un mando de 16 bits con signo.
    pub fn rango(&self, mando: u8, canal: u8, entidad: u16) -> Result<Rango, Fallo> {
        if self.version == Version::V1 {
            let pedir = |que: u8| -> Result<i16, Fallo> {
                let mut b = [0u8; 2];
                let n = self.entrar(self.pedido(que, mando, canal, entidad), &mut b)?;
                if n < 2 {
                    return Err(Fallo::protocolo(format!("el rango del mando {:#04x} llegó corto", mando)));
                }
                Ok(i16::from_le_bytes(b))
            };
            return Ok(Rango { minimo: pedir(MINIMO_1)?, maximo: pedir(MAXIMO_1)?, paso: pedir(PASO_1).unwrap_or(1) });
        }
        if self.version == Version::V4 {
            // -32768 es el silencio, no un extremo.
            let t: Vec<[i16; 3]> = self
                .tramos::<2>(mando, canal, entidad)?
                .iter()
                .map(|t| t.map(i16::from_le_bytes))
                .filter(|t| t[1] != i16::MIN)
                .collect();
            let (Some(primero), Some(ultimo)) = (t.first(), t.last()) else {
                return Err(Fallo::protocolo(format!("el mando {:#04x} de la entidad {} no dio ningún rango", mando, entidad)));
            };
            return Ok(Rango { minimo: primero[0], maximo: ultimo[1], paso: primero[2] });
        }
        // `wNumSubRanges` y por cada uno mínimo, máximo y paso: del primero el
        // mínimo y el paso, del último el máximo.
        let mut b = [0u8; 2 + 6 * 8];
        let n = self.entrar(self.pedido(RANGO, mando, canal, entidad), &mut b)?;
        let cuantos = usize::from(u16::from_le_bytes([b[0], b[1]])).min(n.saturating_sub(2) / 6);
        if cuantos == 0 {
            return Err(Fallo::protocolo(format!("el mando {:#04x} de la entidad {} no dio ningún rango", mando, entidad)));
        }
        let en = |d: usize| i16::from_le_bytes([b[d], b[d + 1]]);
        let ultimo = 2 + 6 * (cuantos - 1);
        Ok(Rango { minimo: en(2), maximo: en(ultimo + 2), paso: en(6) })
    }

    // --- Relojes (2.0 y 3.0) ---

    /// La fuente de reloj que alimenta a `reloj`, pasando por selectores y
    /// multiplicadores, con `(numerador, denominador)` acumulados.
    pub fn fuente_de_reloj(&self, control: &Control, reloj: u16) -> Result<(u16, u32, u32), Fallo> {
        let (mut id, mut num, mut den) = (reloj, 1u32, 1u32);
        for _ in 0..16 {
            match control.entidad(id).map(|e| &e.clase) {
                Some(Clase::RelojFuente { .. }) => return Ok((id, num, den)),
                Some(Clase::RelojSelector { fuentes }) => {
                    let pin = if fuentes.len() > 1 && !self.rarezas.tiene(rarezas::SIN_SELECTOR_RELOJ) {
                        if self.version == Version::V4 {
                            self.actual::<2>(ELEGIR_RELOJ, 0, id).map_or(1, |b| b[0])
                        } else {
                            self.actual::<1>(ELEGIR_RELOJ, 0, id).map_or(1, |b| b[0])
                        }
                    } else {
                        1
                    };
                    let elegido = fuentes.get(usize::from(pin.max(1) - 1)).or_else(|| fuentes.first());
                    id = *elegido.ok_or_else(|| Fallo::protocolo(format!("el selector de reloj {} no tiene entradas", id)))?;
                }
                Some(Clase::RelojMultiplicador { fuente }) => {
                    // Numerador y denominador, de 16 bits.
                    if let (Ok(a), Ok(b)) = (self.actual::<2>(0x01, 0, id), self.actual::<2>(0x02, 0, id)) {
                        num = num.saturating_mul(u32::from(u16::from_le_bytes(a)).max(1));
                        den = den.saturating_mul(u32::from(u16::from_le_bytes(b)).max(1));
                    }
                    id = *fuente;
                }
                _ => return Err(Fallo::protocolo(format!("la entidad de reloj {} no existe", id))),
            }
        }
        Err(Fallo::protocolo("los relojes del aparato forman un lazo"))
    }

    /// Si el reloj elegido no está en hora, prueba las demás entradas de su
    /// selector.
    pub fn elegir_reloj_valido(&self, control: &Control, reloj: u16) {
        let Some(Clase::RelojSelector { fuentes }) = control.entidad(reloj).map(|e| &e.clase) else { return };
        if fuentes.len() < 2 || self.rarezas.tiene(rarezas::SIN_SELECTOR_RELOJ) {
            return;
        }
        if self.fuente_de_reloj(control, reloj).is_ok_and(|(f, ..)| self.reloj_valido(control, f)) {
            return;
        }
        for (k, &f) in fuentes.iter().enumerate() {
            if self.reloj_valido(control, f) && self.elegir(ELEGIR_RELOJ, reloj, k as u8 + 1).is_ok() {
                return;
            }
        }
    }

    pub fn reloj_valido(&self, control: &Control, fuente: u16) -> bool {
        match control.entidad(fuente).map(|e| &e.clase) {
            // Sin el mando, se da por bueno.
            Some(Clase::RelojFuente { controles, .. }) if controles >> 2 & 3 != 0 => {
                self.actual::<1>(RELOJ_VALIDO, 0, fuente).map_or(true, |b| b[0] != 0)
            }
            _ => true,
        }
    }

    /// Las frecuencias de una fuente de reloj: tríos mínimo, máximo y paso.
    pub fn frecuencias_de_reloj(&self, fuente: u16) -> Result<Vec<(u32, u32, u32)>, Fallo> {
        if self.version == Version::V4 {
            let t = self.tramos::<4>(FRECUENCIA, 0, fuente).con("las frecuencias del reloj")?;
            return Ok(t.iter().map(|t| (u32::from_le_bytes(t[0]), u32::from_le_bytes(t[1]), u32::from_le_bytes(t[2]))).collect());
        }
        let mut b = [0u8; 2 + 12 * 32];
        let n = self.entrar(self.pedido(RANGO, FRECUENCIA, 0, fuente), &mut b).con("las frecuencias del reloj")?;
        let cuantos = usize::from(u16::from_le_bytes([b[0], b[1]])).min(n.saturating_sub(2) / 12);
        let en = |d: usize| u32::from_le_bytes([b[d], b[d + 1], b[d + 2], b[d + 3]]);
        Ok((0..cuantos).map(|k| (en(2 + 12 * k), en(6 + 12 * k), en(10 + 12 * k))).collect())
    }

    pub fn frecuencia_de_reloj(&self, fuente: u16) -> Result<u32, Fallo> {
        self.actual::<4>(FRECUENCIA, 0, fuente).map(u32::from_le_bytes)
    }

    /// Pone la frecuencia de una fuente, si se puede escribir, y comprueba cuál
    /// quedó.
    pub fn poner_reloj(&self, control: &Control, fuente: u16, hz: u32) -> Result<(), Fallo> {
        let Some(Clase::RelojFuente { controles, .. }) = control.entidad(fuente).map(|e| &e.clase) else {
            return Err(Fallo::protocolo(format!("la entidad {} no es una fuente de reloj", fuente)));
        };
        let actual = self.frecuencia_de_reloj(fuente);
        if actual.as_ref().is_ok_and(|&a| a == hz) && !self.rarezas.tiene(rarezas::FRECUENCIA_SIEMPRE) {
            return Ok(());
        }
        if controles & 2 == 0 {
            return match actual {
                Ok(a) if a == hz => Ok(()),
                Ok(a) => Err(Fallo::no_soportado(&format!("cambiar la frecuencia: el reloj {} está fijo en {} Hz", fuente, a))),
                Err(f) => Err(f.en("leer el reloj fijo")),
            };
        }
        self.fijar(FRECUENCIA, 0, fuente, &hz.to_le_bytes()).con("fijar la frecuencia del reloj")?;
        match self.frecuencia_de_reloj(fuente) {
            Ok(a) if a != hz => Err(Fallo::protocolo(format!("se pidieron {} Hz al reloj {} y quedó en {}", hz, fuente, a))),
            _ => Ok(()),
        }
    }

    // --- El punto (1.0) ---

    /// Fija la frecuencia en el punto y comprueba la que quedó.
    pub fn poner_frecuencia_punto(&self, punto: u8, hz: u32) -> Result<(), Fallo> {
        let fijar = Pedido { tipo: tipo::CLASE | tipo::PUNTO, pedido: FIJAR, valor: FRECUENCIA_PUNTO, indice: u16::from(punto) };
        let b = hz.to_le_bytes();
        self.sacar(fijar, &b[..3]).con("fijar la frecuencia del punto")?;
        if self.rarezas.tiene(rarezas::SIN_LEER_FRECUENCIA) {
            return Ok(());
        }
        let mut r = [0u8; 4];
        let leer = Pedido { pedido: ACTUAL_1, ..fijar };
        // Muchos no contestan a la lectura: entonces se da por puesta.
        if self.entrar(leer, &mut r[..3]).is_ok_and(|n| n >= 3) {
            let quedo = u32::from_le_bytes(r);
            if quedo != 0 && quedo.abs_diff(hz) > hz / 100 {
                return Err(Fallo::protocolo(format!("se pidieron {} Hz al punto {:#04x} y quedó en {}", hz, punto, quedo)));
            }
        }
        Ok(())
    }

    // --- 3.0 ---

    /// Cuántos canales describe un descriptor de grupo de canales.
    pub fn canales_del_grupo(&self, grupo: u16) -> Result<u8, Fallo> {
        let pedido = Pedido { tipo: tipo::CLASE | tipo::INTERFAZ, pedido: DESCRIPTOR_LARGO, valor: grupo, indice: u16::from(self.interfaz) };
        // Cabecera: largo, tipo, subtipo, número y `bNrChannels`.
        let mut b = [0u8; 7];
        let n = self.entrar(pedido, &mut b).con("el descriptor del grupo de canales")?;
        if n < 7 {
            return Err(Fallo::protocolo(format!("el grupo de canales {} llegó corto", grupo)));
        }
        Ok(b[6])
    }
}
