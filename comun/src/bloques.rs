//! Interfaz general de un aparato de bloques: algo que guarda una cantidad
//! fija de bloques del mismo tamaño y los lee y escribe enteros por número.
//!
//! La implementan los manejadores de almacenamiento (la pieza del disco,
//! `disco::Bloques`) y `DiscoMemoria`, un disco hecho de memoria. La usan los
//! sistemas de archivos (`usuario/fat`), que no saben qué hay debajo.
//!
//! No reserva memoria ni depende de nada del núcleo: sirve igual dentro de un
//! programa de usuario, en el cargador o en una prueba.

/// Por qué falló una operación sobre un aparato de bloques.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorBloques {
    /// El rango pedido (primer bloque más los bloques del búfer) pasa del
    /// final del aparato.
    FueraDeRango { bloque: u64, pedidos: u64, total: u64 },
    /// El búfer no mide un múltiplo entero, distinto de cero, del tamaño de
    /// bloque.
    LargoInvalido { largo: usize, tamano_bloque: usize },
    /// El aparato no admite escritura.
    SoloLectura,
    /// El aparato informó un fallo propio; el código lo define quien implementa
    /// la interfaz y debe decirlo en su declaración.
    Aparato(u64),
    /// No es un fallo: lo pedido todavía no está y ya se sabe qué falta traer. Solo
    /// lo da quien avisó que no esperaría; la operación se repite entera después.
    Pendiente,
}

/// Un aparato de bloques.
///
/// Contrato:
/// - `tamano_bloque` es una potencia de dos, al menos 512, y no cambia
///   mientras el aparato exista; `cantidad_bloques` tampoco.
/// - `leer` y `escribir` reciben un búfer de `n * tamano_bloque` bytes con
///   `n >= 1` y operan sobre los bloques `[bloque, bloque + n)`; con otro largo
///   devuelven `LargoInvalido` y fuera del aparato `FueraDeRango`, sin tocar
///   nada.
/// - Una lectura después de una escritura del mismo bloque ve lo escrito,
///   aunque aún no haya llegado al medio.
/// - `vaciar` vuelve cuando todo lo escrito antes está en el medio
///   permanente. Un aparato sin memoria intermedia devuelve bien sin hacer
///   nada. Una caché puede volver antes si garantiza el orden (nada de lo escrito
///   después llega al medio antes) y dice aparte cuándo llegó.
/// - Lo escrito con `escribir_despues` es la excepción: ya está a salvo en otro
///   sitio (un diario), así que `vaciar` no tiene que esperarlo; `asentar` sí.
pub trait AparatoBloques {
    /// Bytes de cada bloque.
    fn tamano_bloque(&self) -> usize;
    /// Cantidad de bloques del aparato.
    fn cantidad_bloques(&self) -> u64;
    /// Lee bloques enteros a partir de `bloque`.
    fn leer(&mut self, bloque: u64, destino: &mut [u8]) -> Result<(), ErrorBloques>;
    /// Escribe bloques enteros a partir de `bloque`.
    fn escribir(&mut self, bloque: u64, origen: &[u8]) -> Result<(), ErrorBloques>;
    /// Lleva al medio permanente todo lo escrito.
    fn vaciar(&mut self) -> Result<(), ErrorBloques>;
    /// Como `escribir`, pero sin prisa: puede llegar al medio después de
    /// cualquier `vaciar`, hasta el próximo `asentar`.
    fn escribir_despues(&mut self, bloque: u64, origen: &[u8]) -> Result<(), ErrorBloques> {
        self.escribir(bloque, origen)
    }
    /// Lleva al medio permanente todo, también lo de `escribir_despues`.
    fn asentar(&mut self) -> Result<(), ErrorBloques> {
        self.vaciar()
    }
    /// Pronto hará falta `asentar`: lo de `escribir_despues` ya no debe esperar a
    /// que nadie use el aparato.
    fn asentar_pronto(&mut self) {}
    /// Si el aparato rechaza toda escritura.
    fn solo_lectura(&self) -> bool {
        false
    }
    /// Un número que identifica el aparato real que hay debajo: dos objetos
    /// que dan el mismo número (distinto de `None`) son el mismo aparato, y
    /// quien monta volúmenes no debe montar dos veces lo que hay en él. Los
    /// aparatos que no pueden saberlo (un disco en memoria) dan `None`.
    fn identidad(&self) -> Option<u64> {
        None
    }
}

/// Comprueba un pedido contra el contrato y devuelve el rango de bytes que
/// cubre. Sirve a cualquier implementación.
pub fn comprobar_pedido(
    tamano_bloque: usize,
    cantidad_bloques: u64,
    bloque: u64,
    largo: usize,
) -> Result<core::ops::Range<usize>, ErrorBloques> {
    if largo == 0 || tamano_bloque == 0 || largo % tamano_bloque != 0 {
        return Err(ErrorBloques::LargoInvalido { largo, tamano_bloque });
    }
    let cantidad = (largo / tamano_bloque) as u64;
    let fuera = ErrorBloques::FueraDeRango { bloque, pedidos: cantidad, total: cantidad_bloques };
    let fin = bloque.checked_add(cantidad).ok_or(fuera)?;
    if fin > cantidad_bloques {
        return Err(fuera);
    }
    let inicio = usize::try_from(bloque).ok().and_then(|b| b.checked_mul(tamano_bloque)).ok_or(fuera)?;
    let final_ = inicio.checked_add(largo).ok_or(fuera)?;
    Ok(inicio..final_)
}

/// Un aparato de bloques hecho de memoria: los bloques son los bytes de `B`.
/// Sirve para probar sistemas de archivos sin tocar ningún disco y para
/// trabajar sobre una imagen ya cargada en memoria.
pub struct DiscoMemoria<B> {
    datos: B,
    tamano_bloque: usize,
    solo_lectura: bool,
    /// Bloques leídos desde que se creó.
    pub bloques_leidos: u64,
    /// Bloques escritos desde que se creó.
    pub bloques_escritos: u64,
}

impl<B: AsRef<[u8]> + AsMut<[u8]>> DiscoMemoria<B> {
    /// Un disco sobre `datos` con bloques de `tamano_bloque` bytes. Devuelve
    /// `None` si el tamaño de bloque no es una potencia de dos de al menos 512
    /// o si los datos no miden un múltiplo entero de él.
    pub fn nuevo(datos: B, tamano_bloque: usize) -> Option<Self> {
        let largo = datos.as_ref().len();
        if tamano_bloque < 512 || !tamano_bloque.is_power_of_two() || largo % tamano_bloque != 0 {
            return None;
        }
        Some(DiscoMemoria { datos, tamano_bloque, solo_lectura: false, bloques_leidos: 0, bloques_escritos: 0 })
    }

    /// Igual que `nuevo`, pero rechaza toda escritura.
    pub fn nuevo_solo_lectura(datos: B, tamano_bloque: usize) -> Option<Self> {
        let mut disco = Self::nuevo(datos, tamano_bloque)?;
        disco.solo_lectura = true;
        Some(disco)
    }

    /// Los bytes del disco.
    pub fn datos(&self) -> &[u8] {
        self.datos.as_ref()
    }

    /// Devuelve la memoria del disco.
    pub fn en_datos(self) -> B {
        self.datos
    }
}

impl<B: AsRef<[u8]> + AsMut<[u8]>> AparatoBloques for DiscoMemoria<B> {
    fn tamano_bloque(&self) -> usize {
        self.tamano_bloque
    }

    fn cantidad_bloques(&self) -> u64 {
        (self.datos.as_ref().len() / self.tamano_bloque) as u64
    }

    fn leer(&mut self, bloque: u64, destino: &mut [u8]) -> Result<(), ErrorBloques> {
        let rango = comprobar_pedido(self.tamano_bloque, self.cantidad_bloques(), bloque, destino.len())?;
        destino.copy_from_slice(&self.datos.as_ref()[rango]);
        self.bloques_leidos += (destino.len() / self.tamano_bloque) as u64;
        Ok(())
    }

    fn escribir(&mut self, bloque: u64, origen: &[u8]) -> Result<(), ErrorBloques> {
        if self.solo_lectura {
            return Err(ErrorBloques::SoloLectura);
        }
        let rango = comprobar_pedido(self.tamano_bloque, self.cantidad_bloques(), bloque, origen.len())?;
        self.datos.as_mut()[rango].copy_from_slice(origen);
        self.bloques_escritos += (origen.len() / self.tamano_bloque) as u64;
        Ok(())
    }

    fn vaciar(&mut self) -> Result<(), ErrorBloques> {
        Ok(())
    }

    fn solo_lectura(&self) -> bool {
        self.solo_lectura
    }
}
