//! La fuerza de los G920 y G923 de Xbox: la función 0x8123 de HID++. Los
//! efectos viven en el volante; cada descarga contesta en qué ranura quedó.

use alloc::collections::VecDeque;
use alloc::format;

use controlador::Fallo;
use controlador::familias::entrada::Cambios;
use hid::{TipoInforme, Transporte};

const LARGO: u8 = 0x11;
const MUY_LARGO: u8 = 0x12;
const EQUIPO: u8 = 0xff;
const PROGRAMA: u8 = 0x0a;
const FUNCION_FUERZA: [u8; 2] = [0x81, 0x23];

const REINICIAR: u8 = 1;
const DESCARGAR: u8 = 2;
const ESTADO: u8 = 3;
const DESTRUIR: u8 = 4;
const PONER_GIRO: u8 = 6;
/// En el tipo de efecto: que suene al descargarse.
const SOLO: u8 = 0x80;

/// La ranura propia de la fuerza constante; las cuatro primeras son las
/// condiciones.
pub const CONSTANTE: usize = 4;
/// Una descarga cuya ranura no interesa.
const DE_PASO: usize = 5;

pub const TIPO_CONSTANTE: u8 = 0x00;
/// Los tipos de condición, en el orden de `condiciones`.
pub const TIPOS: [u8; 4] = [0x06, 0x07, 0x09, 0x08];

pub struct Hidpp {
    /// Dónde está la función; `None` hasta que el volante lo diga.
    indice: Option<u8>,
    ranuras: [u8; 5],
    /// Para quién es cada descarga sin contestar.
    pendientes: VecDeque<usize>,
    /// Bytes del informe muy largo, con su número.
    largo: usize,
}

impl Hidpp {
    pub fn nuevo(largo: usize) -> Hidpp {
        Hidpp { indice: None, ranuras: [0; 5], pendientes: VecDeque::new(), largo: largo.clamp(20, 64) }
    }

    pub fn listo(&self) -> bool {
        self.indice.is_some()
    }

    fn mandar(&self, t: &mut dyn Transporte, indice: u8, funcion: u8, p: &[u8]) -> Result<(), Fallo> {
        let mut r = [0u8; 64];
        let (numero, largo) = if p.len() <= 16 { (LARGO, 20) } else { (MUY_LARGO, self.largo) };
        r[..4].copy_from_slice(&[numero, EQUIPO, indice, funcion << 4 | PROGRAMA]);
        for (d, o) in r[4..].iter_mut().zip(p) {
            *d = *o;
        }
        t.poner(TipoInforme::Salida, numero, &r[..largo])
    }

    /// Pregunta dónde está la función de fuerza.
    pub fn empezar(&mut self, t: &mut dyn Transporte) -> Result<(), Fallo> {
        self.indice = None;
        self.ranuras = [0; 5];
        self.pendientes.clear();
        self.mandar(t, 0, 0, &FUNCION_FUERZA)
    }

    /// Guarda un efecto en `cual`. `resto` va desde el byte 6 de la orden.
    /// Devuelve falso si hay que repetirlo porque aún no se sabe su ranura.
    pub fn descargar(&mut self, t: &mut dyn Transporte, cual: usize, tipo: u8, resto: &[u8]) -> Result<bool, Fallo> {
        let Some(indice) = self.indice else { return Ok(false) };
        let ranura = self.ranuras.get(cual).copied().unwrap_or(0);
        if ranura == 0 && self.pendientes.contains(&cual) {
            return Ok(false);
        }
        let mut p = [0u8; 18];
        p[0] = ranura;
        p[1] = tipo | SOLO;
        for (d, o) in p[6..].iter_mut().zip(resto) {
            *d = *o;
        }
        let largo = (6 + resto.len()).min(p.len());
        self.mandar(t, indice, DESCARGAR, &p[..largo])?;
        self.pendientes.push_back(cual);
        Ok(true)
    }

    /// Para y borra el efecto de `cual`. Falso si su ranura aún no se sabe.
    pub fn quitar(&mut self, t: &mut dyn Transporte, cual: usize) -> Result<bool, Fallo> {
        let Some(indice) = self.indice else { return Ok(true) };
        if self.pendientes.contains(&cual) {
            return Ok(false);
        }
        let Some(ranura) = self.ranuras.get_mut(cual).filter(|r| **r != 0).map(core::mem::take) else {
            return Ok(true);
        };
        // Parar y destruir.
        self.mandar(t, indice, ESTADO, &[ranura, 1])?;
        self.mandar(t, indice, DESTRUIR, &[ranura])?;
        Ok(true)
    }

    pub fn giro(&self, t: &mut dyn Transporte, grados: u16) -> Result<(), Fallo> {
        match self.indice {
            Some(indice) => self.mandar(t, indice, PONER_GIRO, &grados.to_be_bytes()),
            None => Ok(()),
        }
    }

    /// Atiende un informe HID++. Devuelve verdadero cuando hay que volver a
    /// poner la fuerza.
    pub fn informe(
        &mut self,
        t: &mut dyn Transporte,
        d: &[u8],
        grados: u16,
        cambios: &mut Cambios,
    ) -> Result<bool, Fallo> {
        let byte = |n: usize| d.get(n).copied().unwrap_or(0);
        if byte(1) != EQUIPO {
            return Ok(false);
        }
        // Un error: índice 0xff y después el índice y la función que fallaron.
        if byte(2) == 0xff {
            if Some(byte(3)) == self.indice && byte(4) >> 4 == DESCARGAR {
                self.pendientes.pop_front();
            }
            cambios.notas.push(format!("el volante contestó el error {:#04x} a la orden {:#04x}", byte(5), byte(4)));
            return Ok(false);
        }
        if byte(3) & 0x0f != PROGRAMA {
            return Ok(false);
        }
        let funcion = byte(3) >> 4;
        match self.indice {
            None if byte(2) == 0 && funcion == 0 => {
                let indice = byte(4);
                if indice == 0 {
                    cambios.notas.push(format!("el volante no tiene la función de fuerza de HID++"));
                    return Ok(false);
                }
                self.indice = Some(indice);
                self.mandar(t, indice, REINICIAR, &[])?;
                // Un resorte nulo de arranque, que deja libre el volante.
                let mut nulo = [0u8; 18];
                nulo[1] = TIPOS[0] | SOLO;
                self.mandar(t, indice, DESCARGAR, &nulo)?;
                self.pendientes.push_back(DE_PASO);
                self.giro(t, grados)?;
                Ok(true)
            }
            Some(indice) if byte(2) == indice && funcion == DESCARGAR => {
                let cual = self.pendientes.pop_front();
                if let Some(r) = cual.and_then(|c| self.ranuras.get_mut(c)) {
                    *r = byte(4);
                }
                Ok(true)
            }
            _ => Ok(false),
        }
    }
}
