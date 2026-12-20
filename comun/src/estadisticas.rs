//! Formato de bytes de las estadísticas del núcleo.
//!
//! El núcleo expone sus mediciones como un árbol de nodos con nombre
//! (`cpu/3/tiempo_usuario_ns`, `memoria/libre`, `procesos/<id>/hilos`…). Dos
//! llamadas lo recorren (`Llamada::EstadisticasListar` y
//! `Llamada::EstadisticasLeer`, con un recurso `TipoRecurso::Estadisticas`) y
//! las dos entregan bytes en el formato de este módulo, que usan igual el
//! núcleo (`Escritor`) y la biblioteca de usuario (`Lector`).
//!
//! # Rutas
//! Texto UTF-8 con los nombres de los nodos separados por `/`, sin `/` al
//! principio ni al final; la ruta vacía es la raíz. Hasta `MAX_SEGMENTOS`
//! segmentos, `MAX_NOMBRE` bytes cada uno y `MAX_RUTA` bytes en total. Un
//! segmento vacío no es válido.
//!
//! # Lista de hijos (`EstadisticasListar`)
//! Una entrada por hijo, una detrás de otra: `banderas: u8`
//! (`bandera_hijo`), `largo_nombre: u8` y el nombre en UTF-8, sin terminador.
//! Un nodo puede tener valor, hijos o las dos cosas.
//!
//! # Valor de un nodo (`EstadisticasLeer`)
//! Un valor tipado: primero un `u8` con el tipo (`tipo_valor`) y después:
//! - `NADA`: nada (el nodo no tiene valor propio).
//! - `ENTERO`: un `i64` en little-endian. Los contadores sin signo del núcleo
//!   se entregan así; un valor que no cabe en `i64` se entrega como `i64::MAX`.
//! - `TEXTO`: el largo (`u32`, little-endian) y los bytes UTF-8.
//! - `LISTA`: la cantidad de elementos (`u32`, little-endian) y esa cantidad
//!   de valores tipados, uno detrás de otro (hasta `MAX_PROFUNDIDAD` niveles).
//!
//! Todo el módulo funciona sin memoria dinámica.

/// Bytes de una ruta, como máximo.
pub const MAX_RUTA: usize = 256;
/// Segmentos de una ruta, como máximo.
pub const MAX_SEGMENTOS: usize = 8;
/// Bytes del nombre de un nodo, como máximo.
pub const MAX_NOMBRE: usize = 64;
/// Niveles de listas dentro de listas que acepta un valor.
pub const MAX_PROFUNDIDAD: usize = 4;

/// Tipo de un valor (primer byte de un valor escrito).
pub mod tipo_valor {
    /// El nodo no tiene valor propio.
    pub const NADA: u8 = 0;
    /// Un `i64`.
    pub const ENTERO: u8 = 1;
    /// Un texto UTF-8.
    pub const TEXTO: u8 = 2;
    /// Una lista de valores.
    pub const LISTA: u8 = 3;
}

/// Banderas de un hijo en la lista de hijos.
pub mod bandera_hijo {
    /// El hijo tiene valor propio (`EstadisticasLeer` no da `Nada`).
    pub const TIENE_VALOR: u8 = 1 << 0;
    /// El hijo tiene hijos.
    pub const TIENE_HIJOS: u8 = 1 << 1;
}

/// Parte `ruta` en sus segmentos. Devuelve cuántos puso en `salida`, o `Err`
/// si la ruta es demasiado larga, tiene demasiados segmentos, un segmento
/// vacío o un segmento de más de `MAX_NOMBRE` bytes. La ruta vacía tiene 0
/// segmentos.
pub fn partir_ruta<'a>(ruta: &'a str, salida: &mut [&'a str; MAX_SEGMENTOS]) -> Result<usize, ()> {
    if ruta.len() > MAX_RUTA {
        return Err(());
    }
    if ruta.is_empty() {
        return Ok(0);
    }
    let mut cantidad = 0usize;
    for segmento in ruta.split('/') {
        if segmento.is_empty() || segmento.len() > MAX_NOMBRE || cantidad == MAX_SEGMENTOS {
            return Err(());
        }
        salida[cantidad] = segmento;
        cantidad += 1;
    }
    Ok(cantidad)
}

/// Escribe valores y listas de hijos en un búfer, y cuenta cuántos bytes
/// hacen falta aunque no quepan: si al final `cabe()` es falso, el búfer no
/// se usa y `necesario()` dice de qué tamaño pedirlo.
pub struct Escritor<'a> {
    destino: &'a mut [u8],
    /// Bytes ya copiados al destino (se deja de copiar al primer desborde).
    escrito: usize,
    /// Bytes que ocupa todo lo pedido hasta ahora.
    necesario: usize,
}

impl<'a> Escritor<'a> {
    pub fn nuevo(destino: &'a mut [u8]) -> Escritor<'a> {
        Escritor { destino, escrito: 0, necesario: 0 }
    }

    /// Bytes que ocupa todo lo escrito (o pedido) hasta ahora.
    pub fn necesario(&self) -> usize {
        self.necesario
    }

    /// Indica si todo lo pedido cupo en el destino.
    pub fn cabe(&self) -> bool {
        self.necesario <= self.destino.len()
    }

    fn bytes(&mut self, datos: &[u8]) {
        if self.escrito == self.necesario && self.escrito + datos.len() <= self.destino.len() {
            self.destino[self.escrito..self.escrito + datos.len()].copy_from_slice(datos);
            self.escrito += datos.len();
        }
        self.necesario += datos.len();
    }

    /// Valor `Nada`.
    pub fn nada(&mut self) {
        self.bytes(&[tipo_valor::NADA]);
    }

    /// Valor entero.
    pub fn entero(&mut self, valor: i64) {
        self.bytes(&[tipo_valor::ENTERO]);
        self.bytes(&valor.to_le_bytes());
    }

    /// Valor entero a partir de un contador sin signo (`i64::MAX` si no cabe).
    pub fn natural(&mut self, valor: u64) {
        self.entero(i64::try_from(valor).unwrap_or(i64::MAX));
    }

    /// Valor entero 0 o 1.
    pub fn booleano(&mut self, valor: bool) {
        self.entero(i64::from(valor));
    }

    /// Valor texto.
    pub fn texto(&mut self, texto: &str) {
        self.bytes(&[tipo_valor::TEXTO]);
        self.bytes(&(texto.len() as u32).to_le_bytes());
        self.bytes(texto.as_bytes());
    }

    /// Cabecera de una lista de `cantidad` elementos: quien llama escribe
    /// después exactamente esos elementos, cada uno como un valor.
    pub fn lista(&mut self, cantidad: usize) {
        self.bytes(&[tipo_valor::LISTA]);
        self.bytes(&(cantidad as u32).to_le_bytes());
    }

    /// Lista de enteros.
    pub fn lista_enteros(&mut self, valores: &[i64]) {
        self.lista(valores.len());
        for &v in valores {
            self.entero(v);
        }
    }

    /// Lista de enteros a partir de contadores sin signo.
    pub fn lista_naturales(&mut self, valores: &[u64]) {
        self.lista(valores.len());
        for &v in valores {
            self.natural(v);
        }
    }

    /// Un hijo de la lista de hijos.
    pub fn hijo(&mut self, nombre: &str, banderas: u8) {
        let bytes = nombre.as_bytes();
        let largo = bytes.len().min(MAX_NOMBRE);
        self.bytes(&[banderas, largo as u8]);
        self.bytes(&bytes[..largo]);
    }
}

/// Lo que no está bien en unos bytes que se leen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorFormato {
    /// Los bytes terminan antes de lo que dicen.
    Truncado,
    /// El tipo de valor no existe.
    TipoDesconocido(u8),
    /// Un texto o un nombre no es UTF-8 válido.
    TextoInvalido,
}

/// Lo primero de un valor: su tipo y, si es simple, el valor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cabecera<'a> {
    Nada,
    Entero(i64),
    Texto(&'a str),
    /// Una lista con esta cantidad de elementos, que siguen en los bytes.
    Lista(u32),
}

/// Lee valores y listas de hijos escritos con `Escritor`.
pub struct Lector<'a> {
    bytes: &'a [u8],
    posicion: usize,
}

impl<'a> Lector<'a> {
    pub fn nuevo(bytes: &'a [u8]) -> Lector<'a> {
        Lector { bytes, posicion: 0 }
    }

    /// Bytes que faltan por leer.
    pub fn restante(&self) -> usize {
        self.bytes.len() - self.posicion
    }

    fn tomar(&mut self, cuantos: usize) -> Result<&'a [u8], ErrorFormato> {
        if self.restante() < cuantos {
            return Err(ErrorFormato::Truncado);
        }
        let trozo = &self.bytes[self.posicion..self.posicion + cuantos];
        self.posicion += cuantos;
        Ok(trozo)
    }

    fn u32(&mut self) -> Result<u32, ErrorFormato> {
        let b = self.tomar(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    /// Lee el principio de un valor. Para una lista, devuelve la cantidad de
    /// elementos; quien llama lee después esa cantidad de valores.
    pub fn cabecera(&mut self) -> Result<Cabecera<'a>, ErrorFormato> {
        let tipo = self.tomar(1)?[0];
        match tipo {
            tipo_valor::NADA => Ok(Cabecera::Nada),
            tipo_valor::ENTERO => {
                let b = self.tomar(8)?;
                Ok(Cabecera::Entero(i64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])))
            }
            tipo_valor::TEXTO => {
                let largo = self.u32()? as usize;
                let b = self.tomar(largo)?;
                core::str::from_utf8(b).map(Cabecera::Texto).map_err(|_| ErrorFormato::TextoInvalido)
            }
            tipo_valor::LISTA => Ok(Cabecera::Lista(self.u32()?)),
            otro => Err(ErrorFormato::TipoDesconocido(otro)),
        }
    }

    /// Lee el siguiente hijo de una lista de hijos: sus banderas y su nombre.
    /// `None` cuando ya no queda ninguno.
    pub fn hijo(&mut self) -> Result<Option<(u8, &'a str)>, ErrorFormato> {
        if self.restante() == 0 {
            return Ok(None);
        }
        let banderas = self.tomar(1)?[0];
        let largo = self.tomar(1)?[0] as usize;
        let nombre = core::str::from_utf8(self.tomar(largo)?).map_err(|_| ErrorFormato::TextoInvalido)?;
        Ok(Some((banderas, nombre)))
    }
}
