//! El juego de instrucciones de las tablas de órdenes: descifra una
//! instrucción sin ejecutarla. Lo usan el intérprete y el verificador.

use crate::interfaz::{Falla, R};

use super::Imagen;

/// Dónde vive un operando.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Espacio {
    Registro,
    Parametros,
    Trabajo,
    Marcador,
    /// Datos dentro de la imagen, desde el bloque de datos elegido.
    Datos,
    Inmediato,
    Pll,
    Mc,
}

const ESPACIOS: [Espacio; 8] = [
    Espacio::Registro,
    Espacio::Parametros,
    Espacio::Trabajo,
    Espacio::Marcador,
    Espacio::Datos,
    Espacio::Inmediato,
    Espacio::Pll,
    Espacio::Mc,
];

/// Los espacios que puede tener un destino, en el orden de los códigos.
const DESTINOS: [Espacio; 6] = [
    Espacio::Registro,
    Espacio::Parametros,
    Espacio::Trabajo,
    Espacio::Marcador,
    Espacio::Pll,
    Espacio::Mc,
];

/// Qué parte de la palabra toma un operando: máscara y desplazamiento. El
/// orden es: entera, los tres medios desde los bits 0, 8 y 16 y los cuatro bytes.
pub(crate) const MASCARAS: [u32; 8] =
    [0xFFFF_FFFF, 0xFFFF, 0x00FF_FF00, 0xFFFF_0000, 0xFF, 0xFF00, 0x00FF_0000, 0xFF00_0000];
pub(crate) const DESPLAZAMIENTOS: [u32; 8] = [0, 0, 8, 16, 0, 8, 16, 24];

/// Alineación del destino según la del origen y el campo de destino.
const ALINEACION_DESTINO: [[u8; 4]; 8] = [
    [0, 0, 0, 0],
    [1, 2, 3, 0],
    [1, 2, 3, 0],
    [1, 2, 3, 0],
    [4, 5, 6, 7],
    [4, 5, 6, 7],
    [4, 5, 6, 7],
    [4, 5, 6, 7],
];
/// Campo de destino que vale cuando la instrucción no tiene origen.
const CAMPO_PROPIO: [u8; 8] = [0, 0, 1, 2, 0, 1, 2, 3];

#[derive(Clone, Copy, Debug)]
pub(crate) struct Operando {
    pub espacio: Espacio,
    /// Índice (o el valor, si es inmediato).
    pub indice: u32,
    /// Índice en `MASCARAS`.
    pub alineacion: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Operacion {
    Mover,
    Y,
    O,
    OExclusivo,
    Sumar,
    Restar,
    /// Desplazamiento por un byte inmediato sobre la parte elegida.
    CorrerIzquierda,
    CorrerDerecha,
    /// Desplazamiento de la palabra entera, del que se toma la parte elegida.
    CorrerPalabraIzquierda,
    CorrerPalabraDerecha,
    Multiplicar,
    Dividir,
    Multiplicar64,
    Dividir64,
    Borrar,
    Mascara,
    Comparar,
    Probar,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Condicion {
    Siempre,
    Igual,
    Menor,
    Mayor,
    MenorOIgual,
    MayorOIgual,
    Distinto,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Instruccion {
    /// Con destino y, salvo `Borrar` y los corrimientos por byte, origen.
    Calculo { op: Operacion, destino: Operando, origen: Option<Operando>, extra: u32 },
    Puerto(u16),
    PuertoNoSoportado(u8),
    BloqueRegistros(u16),
    BaseMarcador(Operando),
    /// Los casos empiezan en `casos`; cada uno es marca, valor y destino.
    Selector { origen: Operando, casos: usize },
    Saltar(Condicion, u16),
    EsperarMs(u8),
    EsperarUs(u8),
    Llamar(u8),
    BloqueDatos(u8),
    Nada,
    Fin,
}

/// Marca de cada caso de un selector y palabra que cierra la lista.
pub(crate) const CASO: u8 = 0x63;
pub(crate) const FIN_DE_CASOS: u16 = 0x5A5A;

pub(crate) struct Lector<'a> {
    pub imagen: Imagen<'a>,
    pub en: usize,
}

impl Lector<'_> {
    pub fn u8(&mut self) -> R<u8> {
        let v = self.imagen.u8(self.en)?;
        self.en += 1;
        Ok(v)
    }

    pub fn u16(&mut self) -> R<u16> {
        let v = self.imagen.u16(self.en)?;
        self.en += 2;
        Ok(v)
    }

    pub fn u32(&mut self) -> R<u32> {
        let v = self.imagen.u32(self.en)?;
        self.en += 4;
        Ok(v)
    }

    pub fn inmediato(&mut self, alineacion: u8) -> R<u32> {
        match alineacion {
            0 => self.u32(),
            1..=3 => self.u16().map(u32::from),
            _ => self.u8().map(u32::from),
        }
    }

    fn operando(&mut self, espacio: Espacio, alineacion: u8) -> R<Operando> {
        let indice = match espacio {
            Espacio::Registro | Espacio::Datos => u32::from(self.u16()?),
            Espacio::Inmediato => self.inmediato(alineacion)?,
            _ => u32::from(self.u8()?),
        };
        Ok(Operando { espacio, indice, alineacion })
    }

    fn origen(&mut self, atributo: u8) -> R<Operando> {
        self.operando(ESPACIOS[usize::from(atributo & 7)], (atributo >> 3) & 7)
    }

    fn destino(&mut self, espacio: Espacio, atributo: u8) -> R<Operando> {
        let alineacion =
            ALINEACION_DESTINO[usize::from((atributo >> 3) & 7)][usize::from((atributo >> 6) & 3)];
        self.operando(espacio, alineacion)
    }

    /// Cálculo con destino y origen.
    fn binaria(&mut self, op: Operacion, espacio: Espacio) -> R<Instruccion> {
        let atributo = self.u8()?;
        let destino = self.destino(espacio, atributo)?;
        let extra = if op == Operacion::Mascara { self.inmediato((atributo >> 3) & 7)? } else { 0 };
        let origen = Some(self.origen(atributo)?);
        Ok(Instruccion::Calculo { op, destino, origen, extra })
    }

    /// Cálculo sin origen: borrar o correr por un byte.
    fn unaria(&mut self, op: Operacion, espacio: Espacio) -> R<Instruccion> {
        let atributo = self.u8()? & 0x38;
        let atributo = atributo | (CAMPO_PROPIO[usize::from(atributo >> 3)] << 6);
        let destino = self.destino(espacio, atributo)?;
        let extra = if op == Operacion::Borrar { 0 } else { u32::from(self.u8()?) };
        Ok(Instruccion::Calculo { op, destino, origen: None, extra })
    }

    /// Descifra la instrucción que empieza en `en` y avanza hasta la siguiente
    /// (en un selector, hasta después de la lista de casos).
    pub fn instruccion(&mut self) -> R<Instruccion> {
        use Operacion::*;
        let donde = self.en;
        let codigo = self.u8()?;
        let de_seis = |base: u8| DESTINOS[usize::from((codigo - base) % 6)];
        Ok(match codigo {
            1..=54 => {
                let op = [Mover, Y, O, CorrerIzquierda, CorrerDerecha, Multiplicar, Dividir, Sumar, Restar]
                    [usize::from((codigo - 1) / 6)];
                match op {
                    CorrerIzquierda | CorrerDerecha => self.unaria(op, de_seis(1))?,
                    _ => self.binaria(op, de_seis(1))?,
                }
            }
            55 => Instruccion::Puerto(self.u16()?),
            56 | 57 => {
                self.u8()?;
                Instruccion::PuertoNoSoportado(codigo)
            }
            58 => Instruccion::BloqueRegistros(self.u16()?),
            59 => {
                let atributo = self.u8()?;
                Instruccion::BaseMarcador(self.origen(atributo)?)
            }
            60..=65 => self.binaria(Comparar, de_seis(60))?,
            66 => {
                let atributo = self.u8()?;
                let origen = self.origen(atributo)?;
                let casos = self.en;
                while self.imagen.u16(self.en)? != FIN_DE_CASOS {
                    let marca = self.u8()?;
                    if marca != CASO {
                        return Err(Falla::nueva(alloc::format!(
                            "selector en {:#x}: caso sin marca ({:#04x} en {:#x})",
                            donde,
                            marca,
                            self.en - 1
                        )));
                    }
                    self.inmediato(origen.alineacion)?;
                    self.u16()?;
                }
                self.en += 2;
                Instruccion::Selector { origen, casos }
            }
            67..=73 => {
                use Condicion as C;
                let condicion = [C::Siempre, C::Igual, C::Menor, C::Mayor, C::MenorOIgual, C::MayorOIgual, C::Distinto]
                    [usize::from(codigo - 67)];
                Instruccion::Saltar(condicion, self.u16()?)
            }
            74..=79 => self.binaria(Probar, de_seis(74))?,
            80 => Instruccion::EsperarMs(self.u8()?),
            81 => Instruccion::EsperarUs(self.u8()?),
            82 => Instruccion::Llamar(self.u8()?),
            84..=89 => self.unaria(Borrar, de_seis(84))?,
            90 => Instruccion::Nada,
            91 => Instruccion::Fin,
            92..=97 => self.binaria(Mascara, de_seis(92))?,
            // Código de arranque (postal) y marca de depuración: no hacen nada.
            98 | 121 => {
                self.u8()?;
                Instruccion::Nada
            }
            // Pitido.
            99 => Instruccion::Nada,
            102 => Instruccion::BloqueDatos(self.u8()?),
            103..=108 => self.binaria(OExclusivo, de_seis(103))?,
            109..=114 => self.binaria(CorrerPalabraIzquierda, de_seis(109))?,
            115..=120 => self.binaria(CorrerPalabraDerecha, de_seis(115))?,
            // Bloque de datos en línea: se salta.
            122 => {
                let largo = usize::from(self.u16()?);
                self.en += largo;
                Instruccion::Nada
            }
            123 => self.binaria(Multiplicar64, Espacio::Parametros)?,
            124 => self.binaria(Multiplicar64, Espacio::Trabajo)?,
            125 => self.binaria(Dividir64, Espacio::Parametros)?,
            126 => self.binaria(Dividir64, Espacio::Trabajo)?,
            // 83 (repetir), 100 y 101 (guardar y reponer registro) no tienen
            // formato conocido: seguir sería ejecutar bytes mal alineados.
            _ => {
                return Err(Falla::nueva(alloc::format!(
                    "código de operación {} en {:#x} sin definición conocida",
                    codigo, donde
                )));
            }
        })
    }
}
