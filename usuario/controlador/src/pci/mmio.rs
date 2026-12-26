//! Registros de un aparato mapeados en este proceso.

use alloc::format;
use core::ptr;

use biblioteca as nv;
use nv::interfaz::mapeo;
use nv::{Aparato, Memoria};

use crate::fallo::{Causa, Con, Fallo};

/// Los registros de un BAR. Todo acceso es volátil y comprueba que cae dentro y
/// alineado: uno que se sale es un error del controlador y termina en pánico
/// diciendo dónde, en vez de tocar otra cosa.
///
/// Un aparato que ya no está contesta todos los bits en uno: tras un valor así
/// hay que confirmarlo con un registro que nunca lo valga (`ausente`).
pub struct Registros {
    base: usize,
    largo: usize,
    /// Bytes mapeados antes de `base`.
    antes: usize,
    _memoria: Option<Memoria>,
    /// `false` si es una parte de otros `Registros` (`parte`).
    propio: bool,
}

impl Registros {
    /// Mapea el BAR `numero`, que tiene que ser de memoria y de al menos `minimo` bytes.
    pub fn bar(aparato: &Aparato, numero: u32, minimo: usize) -> Result<Registros, Fallo> {
        let (memoria, tamano) = aparato.bar(numero).con(&format!("AparatoBar({})", numero))?;
        let memoria = memoria.ok_or_else(|| Fallo::nuevo(Causa::NoSoportado, format!("el BAR {} es de puertos de E/S y no de memoria", numero)))?;
        let largo = usize::try_from(tamano).map_err(|_| Fallo::protocolo(format!("el BAR {} dice medir {} bytes", numero, tamano)))?;
        if largo < minimo {
            return Err(Fallo::protocolo(format!("el BAR {} mide {:#x} bytes y hacen falta {:#x}", numero, largo, minimo)));
        }
        Registros::de(memoria, largo)
    }

    /// El primer BAR de memoria de al menos `minimo` bytes, y su número.
    pub fn primero(aparato: &Aparato, minimo: usize) -> Result<(u32, Registros), Fallo> {
        for numero in 0..6 {
            if let Ok((Some(memoria), tamano)) = aparato.bar(numero)
                && let Ok(largo) = usize::try_from(tamano)
                && largo >= minimo
            {
                return Ok((numero, Registros::de(memoria, largo)?));
            }
        }
        Err(Fallo::protocolo(format!("ningún BAR de memoria mide {:#x} bytes o más", minimo)))
    }

    /// Mapea los primeros `largo` bytes de `memoria` como registros.
    pub fn de(memoria: Memoria, largo: usize) -> Result<Registros, Fallo> {
        Registros::desde(memoria, 0, largo)
    }

    /// Como `de`, con los registros `antes` bytes después del comienzo de la
    /// memoria (un recurso de ACPI que no empieza en una página).
    pub fn desde(memoria: Memoria, antes: usize, largo: usize) -> Result<Registros, Fallo> {
        let entero = antes.checked_add(largo).ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("{:#x} bytes de registros", largo)))?;
        let inicio = nv::memoria::mapear(&memoria, 0, entero, mapeo::LEER | mapeo::ESCRIBIR).con("EspacioMapear de los registros")?;
        Ok(Registros { base: inicio + antes, largo, antes, _memoria: Some(memoria), propio: true })
    }

    /// Una ventana dentro de estos registros, con sus desplazamientos desde 0.
    ///
    /// # Seguridad
    /// No puede vivir más que `self`.
    pub unsafe fn parte(&self, desde: usize, largo: usize) -> Registros {
        assert!(
            desde.checked_add(largo).is_some_and(|fin| fin <= self.largo),
            "la ventana {:#x}+{:#x} se sale de {:#x} bytes de registros",
            desde,
            largo,
            self.largo
        );
        Registros { base: self.base + desde, largo, antes: 0, _memoria: None, propio: false }
    }

    pub fn largo(&self) -> usize {
        self.largo
    }

    #[track_caller]
    fn en(&self, d: usize, ancho: usize) -> usize {
        assert!(
            d.checked_add(ancho).is_some_and(|fin| fin <= self.largo) && d % ancho == 0,
            "acceso de {} bytes en el registro {:#x}, fuera o desalineado en {:#x} bytes",
            ancho,
            d,
            self.largo
        );
        self.base + d
    }
}

macro_rules! accesos {
    ($($leer:ident $escribir:ident $cambiar:ident $tipo:ty;)*) => {
        impl Registros {
            $(
                #[inline]
                #[track_caller]
                pub fn $leer(&self, d: usize) -> $tipo {
                    // SEGURIDAD: `en` comprobó que está dentro del mapeo propio y alineado.
                    unsafe { ptr::read_volatile(self.en(d, size_of::<$tipo>()) as *const $tipo) }
                }

                #[inline]
                #[track_caller]
                pub fn $escribir(&self, d: usize, valor: $tipo) {
                    // SEGURIDAD: igual que al leer; el mapeo es de lectura y escritura.
                    unsafe { ptr::write_volatile(self.en(d, size_of::<$tipo>()) as *mut $tipo, valor) }
                }

                /// Lee, apaga los bits de `quitar`, enciende los de `poner` y escribe.
                #[track_caller]
                pub fn $cambiar(&self, d: usize, quitar: $tipo, poner: $tipo) {
                    self.$escribir(d, self.$leer(d) & !quitar | poner);
                }
            )*
        }
    };
}

accesos! {
    leer8 escribir8 cambiar8 u8;
    leer16 escribir16 cambiar16 u16;
    leer32 escribir32 cambiar32 u32;
    leer64 escribir64 cambiar64 u64;
}

impl Registros {
    /// Un registro de 64 bits que el aparato solo admite como dos de 32: la
    /// mitad baja primero.
    #[track_caller]
    pub fn escribir64_partido(&self, d: usize, valor: u64) {
        self.escribir32(d, valor as u32);
        self.escribir32(d + 4, (valor >> 32) as u32);
    }

    #[track_caller]
    pub fn leer64_partido(&self, d: usize) -> u64 {
        u64::from(self.leer32(d)) | u64::from(self.leer32(d + 4)) << 32
    }

    /// Hace llegar al aparato las escrituras anteriores: en PCIe una lectura no
    /// se adelanta a ellas. `d` es un registro que se pueda leer sin efectos.
    #[track_caller]
    pub fn asentar(&self, d: usize) {
        let _ = self.leer32(d);
    }

    /// `true` si el registro `d`, que nunca vale todo unos, vale todo unos: el
    /// aparato ya no está en el bus.
    #[track_caller]
    pub fn ausente(&self, d: usize) -> bool {
        self.leer32(d) == u32::MAX
    }

    /// Copia bytes de 32 en 32 bits (una ventana de memoria del aparato). Un
    /// resto de menos de 4 bytes va con ceros.
    #[track_caller]
    pub fn copiar_a(&self, d: usize, datos: &[u8]) {
        for (n, trozo) in datos.chunks(4).enumerate() {
            let mut palabra = [0u8; 4];
            palabra[..trozo.len()].copy_from_slice(trozo);
            self.escribir32(d + 4 * n, u32::from_le_bytes(palabra));
        }
    }

    #[track_caller]
    pub fn copiar_de(&self, d: usize, destino: &mut [u8]) {
        for (n, trozo) in destino.chunks_mut(4).enumerate() {
            let palabra = self.leer32(d + 4 * n).to_le_bytes();
            let largo = trozo.len();
            trozo.copy_from_slice(&palabra[..largo]);
        }
    }
}

impl Drop for Registros {
    fn drop(&mut self) {
        if self.propio {
            // SEGURIDAD: el mapeo es propio y nadie más tiene su dirección.
            let _ = unsafe { nv::memoria::desmapear(self.base - self.antes, self.antes + self.largo) };
        }
    }
}
