//! El volumen abierto: un aparato de bloques que solo alcanza la zona de datos.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::ops::DerefMut;

use comun::bloques::{AparatoBloques, ErrorBloques};

use crate::luks1::Luks1;
use crate::luks2::{Luks2, Segmento};
use crate::ranura::{Descripcion, Kdf};
use crate::sectores::{Sectores, UNIDAD_IV};
use crate::{ErrorCifrado, Info, Ranura, Secreto, bytes_de, leer_bytes};

/// Lo que se cifra de una vez al escribir.
const TANDA: usize = 64 * 1024;

/// La cabecera que haya en el aparato.
pub(crate) enum Cabecera {
    Uno(Luks1),
    Dos(Luks2),
}

impl Cabecera {
    pub(crate) fn leer<A: AparatoBloques + ?Sized>(ap: &mut A) -> Result<Cabecera, ErrorCifrado> {
        let mut inicio = [0u8; 8];
        leer_bytes(ap, 0, &mut inicio)?;
        if inicio == *b"LUKS\xba\xbe\x00\x01" {
            Ok(Cabecera::Uno(Luks1::leer(ap)?))
        } else {
            Ok(Cabecera::Dos(Luks2::leer(ap)?))
        }
    }

    fn segmento(&self) -> Result<Segmento, ErrorCifrado> {
        match self {
            Cabecera::Uno(c) => {
                Ok(Segmento { inicio: c.inicio, largo: None, iv: 0, cifrado: c.cifrado.clone(), sector: 512 })
            }
            Cabecera::Dos(c) => c.segmento(),
        }
    }

    /// El segmento y los bytes de datos que caben en un aparato de `total`.
    fn datos(&self, total: u64) -> Result<(Segmento, u64), ErrorCifrado> {
        let s = self.segmento()?;
        if !matches!(s.sector, 512 | 1024 | 2048 | 4096) || s.inicio % s.sector as u64 != 0 || s.inicio == 0 {
            return Err(ErrorCifrado::Cabecera(alloc::format!("datos en el byte {} con sectores de {}", s.inicio, s.sector)));
        }
        let hay = total.saturating_sub(s.inicio);
        let largo = s.largo.unwrap_or(hay);
        let largo = largo - largo % s.sector as u64;
        if largo == 0 || largo > hay {
            return Err(ErrorCifrado::AparatoChico {
                necesarios: s.inicio.saturating_add(s.largo.unwrap_or(s.sector as u64)),
                hay: total,
            });
        }
        Ok((s, largo))
    }

    /// Las ranuras; con `todas`, también las que no se prueban solas.
    fn ranuras(&self, todas: bool) -> Result<Vec<Descripcion>, ErrorCifrado> {
        match self {
            Cabecera::Uno(c) => Ok(c
                .ranuras
                .iter()
                .map(|r| Descripcion { sal: r.sal.clone(), cifrado: r.cifrado.clone(), ..*r })
                .collect()),
            Cabecera::Dos(c) => c.ranuras(todas),
        }
    }

    /// La clave del volumen que sale de `frase`, y la ranura que la dio.
    fn clave<A: AparatoBloques + ?Sized>(&self, ap: &mut A, frase: &[u8]) -> Result<(Secreto, u32, Kdf), ErrorCifrado> {
        let propio;
        let resumen = match self {
            Cabecera::Uno(c) => &c.resumen,
            Cabecera::Dos(c) => {
                propio = c.resumen()?;
                &propio
            }
        };
        // Una ranura que no se puede probar (sin memoria, algo no soportado)
        // no impide probar las demás.
        let mut fallo = ErrorCifrado::ClaveIncorrecta;
        for r in self.ranuras(false)? {
            match r.abrir(ap, frase) {
                Ok(clave) => {
                    if resumen.coincide(&clave.0)? {
                        return Ok((clave, r.numero, r.kdf));
                    }
                }
                Err(e) => fallo = e,
            }
        }
        Err(fallo)
    }

    pub(crate) fn info(&self, total: u64) -> Result<Info, ErrorCifrado> {
        let (s, largo) = self.datos(total)?;
        let ranuras = self.ranuras(true)?.iter().map(|r| Ranura { numero: r.numero, kdf: r.kdf }).collect();
        let (version, uuid, etiqueta, bytes_clave, secuencia, copia_danada) = match self {
            Cabecera::Uno(c) => (1, c.uuid.clone(), String::new(), c.largo_clave, 0, None),
            Cabecera::Dos(c) => {
                let bytes = self.ranuras(true)?.first().map_or(0, |r| r.largo_clave);
                (2, c.uuid.clone(), c.etiqueta.clone(), bytes, c.secuencia, c.danada)
            }
        };
        Ok(Info {
            version,
            uuid,
            etiqueta,
            cifrado: s.cifrado,
            bits_clave: bytes_clave * 8,
            tamano_sector: s.sector,
            inicio_datos: s.inicio,
            bytes_datos: largo,
            ranuras,
            secuencia,
            copia_danada,
        })
    }
}

/// Un volumen abierto. `A` es quien guarda el aparato de debajo: una caja, como
/// lo usan las demás piezas, o cualquier otra cosa que apunte a un aparato.
pub struct Cifrado<A = Box<dyn AparatoBloques>> {
    aparato: A,
    cabecera: Cabecera,
    clave: Secreto,
    sectores: Sectores,
    sector: usize,
    cantidad: u64,
    inicio: u64,
    iv: u64,
    solo_lectura: bool,
    /// La ranura con que se abrió.
    ranura: u32,
}

/// Abre el volumen LUKS de `ap` con `clave`. Si falla, devuelve el aparato.
/// Con escritura, la copia de la cabecera que esté mal se rehace con la buena.
pub fn abrir<A>(mut ap: A, clave: &[u8], solo_lectura: bool) -> Result<Cifrado<A>, (A, ErrorCifrado)>
where
    A: DerefMut,
    A::Target: AparatoBloques,
{
    let solo_lectura = solo_lectura || ap.solo_lectura();
    match preparar(&mut *ap, clave, solo_lectura) {
        Ok(p) => Ok(Cifrado {
            aparato: ap,
            cabecera: p.cabecera,
            clave: p.clave,
            sectores: p.sectores,
            sector: p.sector,
            cantidad: p.cantidad,
            inicio: p.inicio,
            iv: p.iv,
            solo_lectura,
            ranura: p.ranura,
        }),
        Err(e) => Err((ap, e)),
    }
}

struct Preparado {
    cabecera: Cabecera,
    clave: Secreto,
    sectores: Sectores,
    sector: usize,
    cantidad: u64,
    inicio: u64,
    iv: u64,
    ranura: u32,
}

fn preparar<A: AparatoBloques + ?Sized>(ap: &mut A, frase: &[u8], solo_lectura: bool) -> Result<Preparado, ErrorCifrado> {
    let mut cabecera = Cabecera::leer(ap)?;
    let (s, largo) = cabecera.datos(bytes_de(ap))?;
    if s.sector % ap.tamano_bloque() != 0 {
        return Err(ErrorCifrado::NoSoportado(alloc::format!(
            "sectores cifrados de {} bytes sobre un aparato de bloques de {}",
            s.sector,
            ap.tamano_bloque()
        )));
    }
    let (clave, ranura, _) = cabecera.clave(ap, frase)?;
    let sectores = Sectores::nuevo(&s.cifrado, &clave.0)?;
    if let Cabecera::Dos(c) = &mut cabecera {
        if c.danada.is_some() && !solo_lectura {
            c.guardar(ap)?;
        }
    }
    Ok(Preparado {
        cabecera,
        clave,
        sectores,
        sector: s.sector,
        cantidad: largo / s.sector as u64,
        inicio: s.inicio,
        iv: s.iv,
        ranura,
    })
}

impl<A> Cifrado<A>
where
    A: DerefMut,
    A::Target: AparatoBloques,
{
    fn escribible(&mut self) -> Result<(&mut Luks2, &mut A::Target, &[u8]), ErrorCifrado> {
        if self.solo_lectura {
            return Err(ErrorCifrado::SoloLectura);
        }
        match &mut self.cabecera {
            Cabecera::Dos(c) => Ok((c, &mut *self.aparato, &self.clave.0)),
            Cabecera::Uno(_) => Err(ErrorCifrado::NoSoportado(String::from(
                "cambiar las claves de un volumen LUKS1 (se abre, se lee y se escribe; las claves, no)",
            ))),
        }
    }

    /// Agrega la clave `nueva`, con la derivación de la ranura que abre
    /// `existente`, y devuelve su ranura.
    pub fn agregar_clave(&mut self, existente: &[u8], nueva: &[u8]) -> Result<u32, ErrorCifrado> {
        self.escribible()?;
        let (_, _, kdf) = self.cabecera.clave(&mut *self.aparato, existente)?;
        let (cabecera, ap, clave) = self.escribible()?;
        cabecera.agregar(ap, nueva, clave, &kdf)
    }

    /// Destruye la ranura que abre `clave` y devuelve su número. La última no
    /// se puede quitar.
    pub fn quitar_clave(&mut self, clave: &[u8]) -> Result<u32, ErrorCifrado> {
        self.escribible()?;
        let (_, ranura, _) = self.cabecera.clave(&mut *self.aparato, clave)?;
        self.quitar_ranura(ranura)?;
        Ok(ranura)
    }

    /// Destruye la ranura `ranura` sin pedir su clave (el volumen ya está
    /// abierto).
    pub fn quitar_ranura(&mut self, ranura: u32) -> Result<(), ErrorCifrado> {
        let (cabecera, ap, _) = self.escribible()?;
        cabecera.quitar(ap, ranura)
    }

    /// Cambia la clave `vieja` por `nueva`: primero se agrega la nueva en otra
    /// ranura y después se destruye la vieja, así un corte deja al menos una.
    pub fn cambiar_clave(&mut self, vieja: &[u8], nueva: &[u8]) -> Result<u32, ErrorCifrado> {
        self.escribible()?;
        let (_, anterior, kdf) = self.cabecera.clave(&mut *self.aparato, vieja)?;
        let (cabecera, ap, clave) = self.escribible()?;
        let puesta = cabecera.agregar(ap, nueva, clave, &kdf)?;
        cabecera.quitar(ap, anterior)?;
        if self.ranura == anterior {
            self.ranura = puesta;
        }
        Ok(puesta)
    }

    /// La ranura con que se abrió.
    pub fn ranura_abierta(&self) -> u32 {
        self.ranura
    }

    pub fn informacion(&self) -> Result<Info, ErrorCifrado> {
        self.cabecera.info(bytes_de(&*self.aparato))
    }

    /// Cierra el volumen: las claves se borran de la memoria y se devuelve el
    /// aparato de debajo.
    pub fn cerrar(self) -> A {
        self.aparato
    }

    /// El bloque de debajo donde empieza el sector `bloque`, si el pedido cae
    /// entero en la zona de datos.
    fn traducir(&self, bloque: u64, largo: usize) -> Result<u64, ErrorBloques> {
        if largo == 0 || largo % self.sector != 0 {
            return Err(ErrorBloques::LargoInvalido { largo, tamano_bloque: self.sector });
        }
        let pedidos = (largo / self.sector) as u64;
        if bloque.checked_add(pedidos).is_none_or(|fin| fin > self.cantidad) {
            return Err(ErrorBloques::FueraDeRango { bloque, pedidos, total: self.cantidad });
        }
        Ok((self.inicio + bloque * self.sector as u64) / self.aparato.tamano_bloque() as u64)
    }

    fn numero_iv(&self, bloque: u64) -> u64 {
        self.iv.wrapping_add(bloque * (self.sector as u64 / UNIDAD_IV))
    }
}

impl<A> AparatoBloques for Cifrado<A>
where
    A: DerefMut,
    A::Target: AparatoBloques,
{
    fn tamano_bloque(&self) -> usize {
        self.sector
    }

    fn cantidad_bloques(&self) -> u64 {
        self.cantidad
    }

    fn leer(&mut self, bloque: u64, destino: &mut [u8]) -> Result<(), ErrorBloques> {
        let debajo = self.traducir(bloque, destino.len())?;
        self.aparato.leer(debajo, destino)?;
        self.sectores.procesar(self.numero_iv(bloque), self.sector, destino, false);
        Ok(())
    }

    fn escribir(&mut self, bloque: u64, origen: &[u8]) -> Result<(), ErrorBloques> {
        if self.solo_lectura {
            return Err(ErrorBloques::SoloLectura);
        }
        self.traducir(bloque, origen.len())?;
        let mut tanda = Secreto::cero(TANDA.min(origen.len()));
        let mut actual = bloque;
        for parte in origen.chunks(TANDA) {
            let cifrado = &mut tanda.0[..parte.len()];
            cifrado.copy_from_slice(parte);
            self.sectores.procesar(self.numero_iv(actual), self.sector, cifrado, true);
            let debajo = self.traducir(actual, parte.len())?;
            self.aparato.escribir(debajo, cifrado)?;
            actual += (parte.len() / self.sector) as u64;
        }
        Ok(())
    }

    fn vaciar(&mut self) -> Result<(), ErrorBloques> {
        self.aparato.vaciar()
    }

    fn solo_lectura(&self) -> bool {
        self.solo_lectura
    }

    fn identidad(&self) -> Option<u64> {
        self.aparato.identidad()
    }
}
