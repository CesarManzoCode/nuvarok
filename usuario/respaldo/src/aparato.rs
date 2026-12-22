//! Un almacén sobre un aparato de bloques: su cabecera, el reparto de sus
//! páginas y el cifrado y la comprobación de lo que guarda.
//!
//! La página 0 lleva la cabecera (en claro); las demás, datos. Cada página se
//! cifra con AES-XTS y una clave que solo existe en la memoria de este
//! arranque; el número de su escritura es el ajuste (no se repite), y su suma
//! queda en memoria. En el aparato no queda nada con lo que leerlas.

use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca as nv;
use comun::bloques::{AparatoBloques, ErrorBloques, comprobar_pedido};
use cripto::xts::Xts;
use nv::Error;

use crate::reconocer::reconocer;
use crate::suma::suma;

pub const PAGINA: usize = 4096;
/// Firma de la cabecera.
pub const FIRMA: [u8; 8] = *b"NUVRESP1";
const VERSION: u32 = 1;
/// Bytes de la cabecera que cubre su suma.
const LARGO_CABECERA: usize = 48;
const SEMILLA_CABECERA: u64 = 0x4E55_5641_524F_4B52;
/// Páginas que se mueven como mucho en una sola orden al aparato.
pub const RACHA: usize = 32;

pub type Pagina = [u8; PAGINA];

/// La cabecera de un almacén.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cabecera {
    /// Páginas del almacén, contando la de la cabecera.
    pub paginas: u64,
    pub identificador: [u8; 16],
}

impl Cabecera {
    fn escribir_en(&self, p: &mut Pagina) {
        p.fill(0);
        p[..8].copy_from_slice(&FIRMA);
        p[8..12].copy_from_slice(&VERSION.to_le_bytes());
        p[12..16].copy_from_slice(&(PAGINA as u32).to_le_bytes());
        p[16..24].copy_from_slice(&self.paginas.to_le_bytes());
        p[24..40].copy_from_slice(&self.identificador);
        let s = suma(SEMILLA_CABECERA, &p[..LARGO_CABECERA]);
        p[LARGO_CABECERA..LARGO_CABECERA + 8].copy_from_slice(&s.to_le_bytes());
    }

    /// La cabecera de `p`, o `None` si no es una cabecera válida.
    pub fn leer_de(p: &Pagina) -> Option<Cabecera> {
        let u64_de = |d: usize| {
            let mut x = [0u8; 8];
            x.copy_from_slice(&p[d..d + 8]);
            u64::from_le_bytes(x)
        };
        if p[..8] != FIRMA
            || p[8..12] != VERSION.to_le_bytes()
            || p[12..16] != (PAGINA as u32).to_le_bytes()
            || u64_de(LARGO_CABECERA) != suma(SEMILLA_CABECERA, &p[..LARGO_CABECERA])
        {
            return None;
        }
        let mut identificador = [0u8; 16];
        identificador.copy_from_slice(&p[24..40]);
        Some(Cabecera { paginas: u64_de(16), identificador })
    }
}

/// Por qué no se pudo abrir o preparar un almacén.
#[derive(Debug)]
pub enum Fallo {
    /// Hay algo ajeno y no se ordenó pisarlo.
    Ajeno(&'static str),
    /// No hay cabecera de almacén y no se pidió prepararlo.
    SinCabecera,
    /// El aparato no da para un almacén (o su tamaño de bloque no sirve).
    Tamano,
    Bloques(ErrorBloques),
}

fn bloques_por_pagina(ap: &dyn AparatoBloques) -> Result<u64, Fallo> {
    let t = ap.tamano_bloque();
    if t == 0 || t > PAGINA || PAGINA % t != 0 {
        return Err(Fallo::Tamano);
    }
    Ok((PAGINA / t) as u64)
}

/// Abre el almacén de `ap`; con `preparar`, escribe antes una cabecera nueva.
/// Se niega a prepararlo sobre un volumen conocido salvo con `forzar`.
pub fn abrir_o_preparar(
    ap: &mut dyn AparatoBloques,
    preparar: bool,
    forzar: bool,
    identificador: [u8; 16],
) -> Result<Cabecera, Fallo> {
    let por = bloques_por_pagina(ap)?;
    let paginas = ap.cantidad_bloques() / por;
    if paginas < 2 {
        return Err(Fallo::Tamano);
    }
    let mut p = Box::new([0u8; PAGINA]);
    ap.leer(0, &mut p[..]).map_err(Fallo::Bloques)?;
    let vieja = Cabecera::leer_de(&p);
    if !preparar {
        return vieja.filter(|c| c.paginas <= paginas && c.paginas >= 2).ok_or(Fallo::SinCabecera);
    }
    if vieja.is_none() && !forzar {
        if let Some(que) = reconocer(ap).map_err(Fallo::Bloques)? {
            return Err(Fallo::Ajeno(que));
        }
    }
    let cabecera = Cabecera { paginas, identificador };
    cabecera.escribir_en(&mut p);
    ap.escribir(0, &p[..]).map_err(Fallo::Bloques)?;
    ap.vaciar().map_err(Fallo::Bloques)?;
    Ok(cabecera)
}

/// Dónde quedó una página y con qué comprobarla.
#[derive(Clone, Copy, Debug)]
pub struct Ubicacion {
    pub pagina: u64,
    pub ajuste: u64,
    pub suma: u64,
}

/// Por qué una página no volvió.
#[derive(Clone, Copy, Debug)]
pub enum FalloPagina {
    Leer(ErrorBloques),
    /// Volvió distinta: suma esperada y obtenida.
    Distinta { esperada: u64, obtenida: u64 },
}

/// Un aparato preparado como almacén.
pub struct Volumen {
    aparato: Box<dyn AparatoBloques>,
    pub cabecera: Cabecera,
    bloques_por_pagina: u64,
    xts: Xts,
    semilla: u64,
    /// Un bit por página: ocupada.
    ocupadas: Vec<u64>,
    pub usadas: u64,
    /// Por dónde sigue la próxima escritura.
    cursor: u64,
    escrituras: u64,
    trabajo: Vec<u8>,
}

impl Volumen {
    pub fn nuevo(aparato: Box<dyn AparatoBloques>, cabecera: Cabecera, clave: &[u8; 64], semilla: u64) -> Result<Volumen, Error> {
        let por = bloques_por_pagina(aparato.as_ref()).map_err(|_| Error::NoSoportado)?;
        let palabras = usize::try_from(cabecera.paginas.div_ceil(64)).map_err(|_| Error::FueraDeRango)?;
        let mut ocupadas = Vec::new();
        ocupadas.try_reserve_exact(palabras).map_err(|_| Error::SinMemoria)?;
        ocupadas.resize(palabras, 0u64);
        ocupadas[0] = 1;
        Ok(Volumen {
            aparato,
            cabecera,
            bloques_por_pagina: por,
            xts: Xts::nuevo(clave).map_err(|_| Error::ArgumentoInvalido)?,
            semilla,
            ocupadas,
            usadas: 0,
            cursor: 1,
            escrituras: 0,
            trabajo: vec![0u8; RACHA * PAGINA],
        })
    }

    /// Páginas de datos.
    pub fn capacidad(&self) -> u64 {
        self.cabecera.paginas - 1
    }

    pub fn libres(&self) -> u64 {
        self.capacidad() - self.usadas
    }

    fn ocupada(&self, p: u64) -> bool {
        self.ocupadas[(p / 64) as usize] & 1 << (p % 64) != 0
    }

    /// La siguiente página libre desde el cursor: lo escrito junto queda junto.
    fn tomar(&mut self) -> Option<u64> {
        if self.libres() == 0 {
            return None;
        }
        let mut p = self.cursor;
        loop {
            if p >= self.cabecera.paginas {
                p = 1;
            }
            if !self.ocupada(p) {
                break;
            }
            p += 1;
        }
        self.ocupadas[(p / 64) as usize] |= 1 << (p % 64);
        self.usadas += 1;
        self.cursor = p + 1;
        Some(p)
    }

    pub fn soltar(&mut self, ubicacion: Ubicacion) {
        let p = ubicacion.pagina;
        if p != 0 && p < self.cabecera.paginas && self.ocupada(p) {
            self.ocupadas[(p / 64) as usize] &= !(1 << (p % 64));
            self.usadas -= 1;
        }
    }

    /// Guarda las páginas, juntando las contiguas en una sola orden. Con
    /// `alterar`, las que dice quedan dañadas en el medio (fallo provocado). Da
    /// un resultado por página.
    pub fn guardar(&mut self, paginas: &[&Pagina], alterar: &dyn Fn(&Pagina) -> bool) -> Vec<Result<Ubicacion, ErrorBloques>> {
        let mut salida = Vec::with_capacity(paginas.len());
        let mut i = 0usize;
        let mut pendiente: Option<u64> = None;
        while i < paginas.len() {
            let Some(primera) = pendiente.take().or_else(|| self.tomar()) else {
                salida.push(Err(ErrorBloques::FueraDeRango { bloque: 0, pedidos: 1, total: 0 }));
                i += 1;
                continue;
            };
            let mut racha = Vec::with_capacity(RACHA);
            let mut pagina = primera;
            loop {
                let k = racha.len();
                self.escrituras += 1;
                let datos = paginas[i + k];
                let destino = &mut self.trabajo[k * PAGINA..(k + 1) * PAGINA];
                destino.copy_from_slice(datos);
                self.xts.cifrar(self.escrituras, destino);
                if alterar(datos) {
                    destino[0] ^= 1;
                }
                racha.push(Ubicacion { pagina, ajuste: self.escrituras, suma: suma(self.semilla, datos) });
                if racha.len() == RACHA || i + racha.len() == paginas.len() {
                    break;
                }
                match self.tomar() {
                    Some(p) if p == pagina + 1 => pagina = p,
                    otra => {
                        pendiente = otra;
                        break;
                    }
                }
            }
            let largo = racha.len() * PAGINA;
            match self.aparato.escribir(primera * self.bloques_por_pagina, &self.trabajo[..largo]) {
                Ok(()) => salida.extend(racha.iter().map(|u| Ok(*u))),
                Err(e) => {
                    for u in &racha {
                        self.soltar(*u);
                        salida.push(Err(e));
                    }
                }
            }
            i += racha.len();
        }
        salida
    }

    fn comprobar(&self, u: Ubicacion, datos: &mut [u8]) -> Result<(), FalloPagina> {
        self.xts.descifrar(u.ajuste, datos);
        let obtenida = suma(self.semilla, datos);
        if obtenida == u.suma {
            return Ok(());
        }
        // Nunca datos malos: lo que volvió no sale de aquí.
        datos.fill(0);
        Err(FalloPagina::Distinta { esperada: u.suma, obtenida })
    }

    /// Lee las páginas en `destino` (`destino[k]` para `pedidas[k]`), juntando
    /// las contiguas. Un resultado por página.
    pub fn cargar(&mut self, pedidas: &[Ubicacion], destino: &mut [u8]) -> Vec<Result<(), FalloPagina>> {
        debug_assert_eq!(destino.len(), pedidas.len() * PAGINA);
        let mut salida = Vec::with_capacity(pedidas.len());
        let mut i = 0usize;
        while i < pedidas.len() {
            let mut n = 1;
            while i + n < pedidas.len() && n < RACHA && pedidas[i + n].pagina == pedidas[i].pagina + n as u64 {
                n += 1;
            }
            let trozo = &mut destino[i * PAGINA..(i + n) * PAGINA];
            let junta = self.aparato.leer(pedidas[i].pagina * self.bloques_por_pagina, trozo);
            for k in 0..n {
                let u = pedidas[i + k];
                let pagina = &mut destino[(i + k) * PAGINA..(i + k + 1) * PAGINA];
                // Si la orden entera falló, se lee de a una para saber cuál es.
                let leida = match junta {
                    Ok(()) => Ok(()),
                    Err(_) => self.aparato.leer(u.pagina * self.bloques_por_pagina, pagina),
                };
                salida.push(match leida {
                    Ok(()) => self.comprobar(u, pagina),
                    Err(e) => {
                        pagina.fill(0);
                        Err(FalloPagina::Leer(e))
                    }
                });
            }
            i += n;
        }
        salida
    }

    pub fn vaciar(&mut self) -> Result<(), ErrorBloques> {
        self.aparato.vaciar()
    }

    /// Si la cabecera del medio sigue siendo la de este almacén.
    pub fn sigue_ahi(&mut self) -> bool {
        let mut p = Box::new([0u8; PAGINA]);
        self.aparato.leer(0, &mut p[..]).is_ok() && Cabecera::leer_de(&p) == Some(self.cabecera)
    }
}

fn error_de(e: Error) -> ErrorBloques {
    ErrorBloques::Aparato(e as u64)
}

/// Un rango de un disco del servicio `disco`, dueño de su conexión.
pub struct RangoDisco {
    pub cliente: disco::Cliente,
    pub objetivo: disco::Objetivo,
    pub desde: u64,
    pub cantidad: u64,
    pub sector: usize,
}

impl AparatoBloques for RangoDisco {
    fn tamano_bloque(&self) -> usize {
        self.sector
    }

    fn cantidad_bloques(&self) -> u64 {
        self.cantidad
    }

    fn leer(&mut self, bloque: u64, destino: &mut [u8]) -> Result<(), ErrorBloques> {
        comprobar_pedido(self.sector, self.cantidad, bloque, destino.len())?;
        self.cliente.leer(self.objetivo, self.desde + bloque, destino).map_err(error_de)
    }

    fn escribir(&mut self, bloque: u64, origen: &[u8]) -> Result<(), ErrorBloques> {
        comprobar_pedido(self.sector, self.cantidad, bloque, origen.len())?;
        self.cliente.escribir(self.objetivo, self.desde + bloque, origen, false).map_err(error_de)
    }

    fn vaciar(&mut self) -> Result<(), ErrorBloques> {
        self.cliente.vaciar(self.objetivo.disco).map_err(error_de)
    }
}

/// Un rango de un aparato de almacenamiento USB, dueño de su conexión.
pub struct RangoUsb {
    pub cliente: usb::Cliente,
    pub id: u32,
    pub tamano: u32,
    pub desde: u64,
    pub cantidad: u64,
}

impl RangoUsb {
    fn bloques(&self) -> usb::BloquesUsb<'_> {
        usb::BloquesUsb::nuevo(&self.cliente, self.id, self.tamano, self.desde, self.cantidad, false)
    }
}

impl AparatoBloques for RangoUsb {
    fn tamano_bloque(&self) -> usize {
        self.tamano as usize
    }

    fn cantidad_bloques(&self) -> u64 {
        self.cantidad
    }

    fn leer(&mut self, bloque: u64, destino: &mut [u8]) -> Result<(), ErrorBloques> {
        let mut b = self.bloques();
        let r = b.leer(bloque, destino);
        if let Some(e) = b.ultimo_error() {
            nv::eprintln!("respaldo: USB: {}", e);
        }
        r
    }

    fn escribir(&mut self, bloque: u64, origen: &[u8]) -> Result<(), ErrorBloques> {
        let mut b = self.bloques();
        let r = b.escribir(bloque, origen);
        if let Some(e) = b.ultimo_error() {
            nv::eprintln!("respaldo: USB: {}", e);
        }
        r
    }

    fn vaciar(&mut self) -> Result<(), ErrorBloques> {
        self.bloques().vaciar()
    }
}
