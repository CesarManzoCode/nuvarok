//! Lectura del código AML: el marco de ejecución con su posición y la
//! decodificación de las piezas básicas de la gramática (ACPI 6.x, 20.2):
//! enteros, largos de paquete, nombres y cadenas.

use alloc::rc::Rc;
use alloc::vec::Vec;

use super::ErrorAml;
use super::espacio::IdNodo;
use super::nombres::{NombreAml, Segmento, es_letra, es_letra_inicial};
use super::objetos::{Celda, Dato};

/// Bytes de código: una tabla del firmware o una cargada con `Load`.
#[derive(Clone)]
pub(super) enum Codigo {
    Firmware(&'static [u8]),
    Cargado(Rc<[u8]>),
}

impl Codigo {
    pub(super) fn bytes(&self) -> &[u8] {
        match self {
            Codigo::Firmware(b) => b,
            Codigo::Cargado(b) => b,
        }
    }

    /// `true` si es exactamente esta tabla del firmware.
    pub(super) fn es_tabla(&self, tabla: &'static [u8]) -> bool {
        match self {
            Codigo::Firmware(b) => core::ptr::eq(b.as_ptr(), tabla.as_ptr()) && b.len() == tabla.len(),
            Codigo::Cargado(_) => false,
        }
    }
}

/// Cómo terminó una lista de términos.
pub(super) enum Flujo {
    /// Llegó al final.
    Seguir,
    /// `Break`.
    Romper,
    /// `Continue`.
    Continuar,
    /// `Return` con su valor.
    Retornar(Dato),
}

/// Prefijos de nombre (ACPI 6.x, 20.2.2).
pub(super) const PREFIJO_RAIZ: u8 = b'\\';
pub(super) const PREFIJO_PADRE: u8 = b'^';
pub(super) const PREFIJO_DOBLE: u8 = 0x2E;
pub(super) const PREFIJO_MULTIPLE: u8 = 0x2F;

/// `true` si el byte empieza un NameString.
pub(super) const fn empieza_nombre(b: u8) -> bool {
    es_letra_inicial(b) || matches!(b, PREFIJO_RAIZ | PREFIJO_PADRE | PREFIJO_DOBLE | PREFIJO_MULTIPLE)
}

/// Estado de la ejecución de un método o de la carga de una tabla.
pub(super) struct Marco {
    pub(super) codigo: Codigo,
    /// Índice de la tabla en `Interprete::tablas`.
    pub(super) tabla: u16,
    /// Posición actual en `codigo`.
    pub(super) pc: usize,
    /// Ámbito donde se buscan y se crean los nombres.
    pub(super) ambito: IdNodo,
    /// Método que se ejecuta (`None` al cargar una tabla).
    pub(super) metodo: Option<IdNodo>,
    pub(super) args: [Celda; 7],
    pub(super) locales: [Celda; 8],
    /// Objetos creados por el método, que se destruyen al terminar.
    pub(super) creados: Vec<IdNodo>,
    /// `true` al cargar una tabla: los objetos son permanentes y un error en
    /// un bloque se registra y se sigue con el siguiente.
    pub(super) carga: bool,
}

impl Marco {
    /// Marco para cargar una tabla desde `inicio`, con `ambito` como raíz de carga.
    pub(super) fn carga(codigo: Codigo, tabla: u16, ambito: IdNodo, inicio: usize) -> Marco {
        Marco {
            codigo,
            tabla,
            pc: inicio,
            ambito,
            metodo: None,
            args: core::array::from_fn(|_| Dato::celda(Dato::Ninguno)),
            locales: core::array::from_fn(|_| Dato::celda(Dato::Ninguno)),
            creados: Vec::new(),
            carga: true,
        }
    }

    /// Marco para ejecutar un método.
    pub(super) fn metodo(codigo: Codigo, tabla: u16, inicio: usize, metodo: IdNodo, argumentos: Vec<Dato>) -> Marco {
        let mut argumentos = argumentos.into_iter();
        Marco {
            codigo,
            tabla,
            pc: inicio,
            ambito: metodo,
            metodo: Some(metodo),
            args: core::array::from_fn(|_| Dato::celda(argumentos.next().unwrap_or(Dato::Ninguno))),
            locales: core::array::from_fn(|_| Dato::celda(Dato::Ninguno)),
            creados: Vec::new(),
            carga: false,
        }
    }

    fn fin_prematuro() -> ErrorAml {
        fallo!(Formato, "el código AML termina en medio de un término")
    }

    /// Largo total del código.
    pub(super) fn largo(&self) -> usize {
        self.codigo.bytes().len()
    }

    /// El byte en la posición actual, sin avanzar.
    pub(super) fn mirar(&self) -> Result<u8, ErrorAml> {
        self.codigo.bytes().get(self.pc).copied().ok_or_else(Self::fin_prematuro)
    }

    /// El byte `n` posiciones más adelante, sin avanzar.
    pub(super) fn mirar_en(&self, n: usize) -> Option<u8> {
        self.codigo.bytes().get(self.pc.checked_add(n)?).copied()
    }

    pub(super) fn byte(&mut self) -> Result<u8, ErrorAml> {
        let b = self.mirar()?;
        self.pc += 1;
        Ok(b)
    }

    fn entero_le(&mut self, bytes: usize) -> Result<u64, ErrorAml> {
        let fin = self.pc.checked_add(bytes).ok_or_else(Self::fin_prematuro)?;
        let trozo = self.codigo.bytes().get(self.pc..fin).ok_or_else(Self::fin_prematuro)?;
        let valor = trozo
            .iter()
            .rev()
            .fold(0u64, |acumulado, &b| (acumulado << 8) | u64::from(b));
        self.pc = fin;
        Ok(valor)
    }

    pub(super) fn palabra(&mut self) -> Result<u16, ErrorAml> {
        Ok(self.entero_le(2)? as u16)
    }

    pub(super) fn doble(&mut self) -> Result<u32, ErrorAml> {
        Ok(self.entero_le(4)? as u32)
    }

    pub(super) fn cuadruple(&mut self) -> Result<u64, ErrorAml> {
        self.entero_le(8)
    }

    /// `n` bytes desde la posición actual.
    pub(super) fn bytes(&mut self, n: usize) -> Result<Vec<u8>, ErrorAml> {
        let fin = self.pc.checked_add(n).ok_or_else(Self::fin_prematuro)?;
        let trozo = self.codigo.bytes().get(self.pc..fin).ok_or_else(Self::fin_prematuro)?;
        let copia = trozo.to_vec();
        self.pc = fin;
        Ok(copia)
    }

    /// Valor crudo de un PkgLength (ACPI 6.x, 20.2.4): bits 7:6 del primer
    /// byte dicen cuántos bytes siguen; con 0 el largo son los bits 5:0, si
    /// no, los bits 3:0 son los bajos y cada byte siguiente aporta 8 bits más.
    pub(super) fn valor_largo_paquete(&mut self) -> Result<u64, ErrorAml> {
        let primero = self.byte()?;
        let siguientes = usize::from(primero >> 6);
        if siguientes == 0 {
            return Ok(u64::from(primero & 0x3F));
        }
        let mut valor = u64::from(primero & 0x0F);
        for i in 0..siguientes {
            valor |= u64::from(self.byte()?) << (4 + 8 * i);
        }
        Ok(valor)
    }

    /// Lee un PkgLength y devuelve la posición donde termina el paquete (el
    /// largo cuenta desde el primer byte del propio PkgLength).
    pub(super) fn largo_paquete(&mut self) -> Result<usize, ErrorAml> {
        let inicio = self.pc;
        let valor = self.valor_largo_paquete()?;
        let fin = usize::try_from(valor)
            .ok()
            .and_then(|v| inicio.checked_add(v))
            .ok_or_else(|| fallo!(Formato, "largo de paquete imposible ({})", valor))?;
        if fin < self.pc || fin > self.largo() {
            return Err(fallo!(
                Formato,
                "el paquete que empieza en {:#x} declara terminar en {:#x}, fuera del código",
                inicio,
                fin
            ));
        }
        Ok(fin)
    }

    /// Un segmento de nombre de cuatro letras.
    pub(super) fn segmento(&mut self) -> Result<Segmento, ErrorAml> {
        let inicio = self.pc;
        let fin = inicio.checked_add(4).ok_or_else(Self::fin_prematuro)?;
        let trozo = self.codigo.bytes().get(inicio..fin).ok_or_else(Self::fin_prematuro)?;
        let segmento = [trozo[0], trozo[1], trozo[2], trozo[3]];
        if !es_letra_inicial(segmento[0]) || !segmento[1..].iter().all(|&c| es_letra(c)) {
            return Err(fallo!(
                Formato,
                "segmento de nombre no válido {:02x?} en {:#x}",
                segmento,
                inicio
            ));
        }
        self.pc = fin;
        Ok(segmento)
    }

    /// Un NameString completo (ACPI 6.x, 20.2.2).
    pub(super) fn nombre(&mut self) -> Result<NombreAml, ErrorAml> {
        let mut nombre = NombreAml::default();
        if self.mirar()? == PREFIJO_RAIZ {
            nombre.absoluto = true;
            self.pc += 1;
        } else {
            while self.mirar()? == PREFIJO_PADRE {
                nombre.subir += 1;
                self.pc += 1;
            }
        }
        match self.mirar()? {
            0x00 => self.pc += 1,
            PREFIJO_DOBLE => {
                self.pc += 1;
                nombre.segmentos.push(self.segmento()?);
                nombre.segmentos.push(self.segmento()?);
            }
            PREFIJO_MULTIPLE => {
                self.pc += 1;
                let cantidad = self.byte()?;
                nombre
                    .segmentos
                    .try_reserve_exact(usize::from(cantidad))
                    .map_err(|_| fallo!(SinMemoria, "no hay memoria para un nombre"))?;
                for _ in 0..cantidad {
                    nombre.segmentos.push(self.segmento()?);
                }
            }
            _ => nombre.segmentos.push(self.segmento()?),
        }
        Ok(nombre)
    }

    /// Una cadena terminada en cero (sin el cero).
    pub(super) fn cadena(&mut self) -> Result<Vec<u8>, ErrorAml> {
        let resto = self.codigo.bytes().get(self.pc..).ok_or_else(Self::fin_prematuro)?;
        let largo = resto
            .iter()
            .position(|&b| b == 0)
            .ok_or_else(|| fallo!(Formato, "cadena sin terminar en {:#x}", self.pc))?;
        let cadena = resto[..largo].to_vec();
        self.pc += largo + 1;
        Ok(cadena)
    }
}
