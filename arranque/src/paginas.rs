//! Tablas de páginas del núcleo (4 niveles), armadas en memoria propia antes de saltar.
//!
//! Qué mapean:
//! - Mapa directo: solo los rangos de memoria (todo tipo salvo MMIO, pantalla y
//!   reservada), a partir de una base aleatoria, sin usuario, con NX y escritura.
//!   Páginas de 1 GiB donde el GiB entero es memoria, de 2 MiB donde el bloque
//!   entero lo es y de 4 KiB en los bordes. Así nunca hay MMIO mapeado como
//!   memoria normal.
//! - Imagen del núcleo en su base aleatoria con páginas de 4 KiB y los permisos
//!   de cada segmento (R+X, R, R+W; NX donde no hay X).
//! - Pantalla: el framebuffer completo en `PANTALLA_TEMPRANA` con combinación de
//!   escrituras (PWT=1, índice 1 del PAT), NX y escritura.
//! - Servicios de ejecución de UEFI en la zona EFI (`ejecucion.rs`), con
//!   W^X: código R+X, datos RW sin ejecución y MMIO sin caché.
//! - Una identidad temporal de las páginas de la rutina de salto, para
//!   sobrevivir al cambio de CR3. Cae en PML4[0], la mitad baja: el núcleo debe
//!   borrarla en cuanto pasa al primer código suyo.
//!
//! # Mitad alta compartida
//! Las 256 entradas de la mitad alta (PML4 256–511) existen todas desde el
//! principio, aunque apunten a tablas vacías. Así el núcleo puede copiar esas
//! 256 entradas a la raíz de cada espacio de usuario y todos comparten las
//! mismas tablas de la mitad alta: lo que el núcleo mapee después en la mitad
//! alta se ve en todos los espacios sin tocarlos.

use crate::fallo::{Causa, Fallo};
use crate::memoria::es_memoria_directa;
use comun::arranque::RegionMemoria;
use comun::elf::{CabeceraPrograma, PT_LOAD};

pub const GIB: u64 = 1 << 30;
pub const MIB_2: u64 = 1 << 21;
pub const PAGINA: u64 = 4096;

const PRESENTE: u64 = 1;
const ESCRIBIBLE: u64 = 1 << 1;
/// PWT: con el PAT del núcleo (`arranque::pat`) elige el índice 1 = combinar escrituras.
const PWT: u64 = 1 << 3;
/// PCD: con PWT elige el índice 3 del PAT = sin caché (igual en el PAT del
/// firmware y en el del núcleo).
const PCD: u64 = 1 << 4;
const GRANDE: u64 = 1 << 7;
const NO_EJECUTAR: u64 = 1 << 63;
const DIRECCION: u64 = 0x000f_ffff_ffff_f000;
const ENTRADAS: usize = 512;
/// Primera entrada de la mitad alta en la raíz.
const PRIMERA_ALTA: usize = 256;

/// Permisos de una página mapeada. Nunca hay bit de usuario.
#[derive(Clone, Copy)]
pub struct Permisos {
    pub escribir: bool,
    pub ejecutar: bool,
    /// Combinación de escrituras (para la pantalla).
    pub combinar: bool,
    /// Sin caché (registros de aparatos). Prevalece sobre `combinar`.
    pub sin_cache: bool,
}

impl Permisos {
    const DATOS: Permisos = Permisos { escribir: true, ejecutar: false, combinar: false, sin_cache: false };
    const CODIGO: Permisos = Permisos { escribir: false, ejecutar: true, combinar: false, sin_cache: false };
    const PANTALLA: Permisos = Permisos { escribir: true, ejecutar: false, combinar: true, sin_cache: false };

    fn bits(&self) -> u64 {
        let mut bits = PRESENTE;
        if self.escribir {
            bits |= ESCRIBIBLE;
        }
        if !self.ejecutar {
            bits |= NO_EJECUTAR;
        }
        if self.sin_cache {
            bits |= PCD | PWT;
        } else if self.combinar {
            bits |= PWT;
        }
        bits
    }
}

/// Qué salió mal al armar las tablas.
#[derive(Clone, Copy, Debug)]
pub enum ErrorPaginas {
    /// Se acabaron las páginas reservadas para tablas.
    SinTablas,
    /// Ya había algo mapeado donde se quería mapear.
    Conflicto(u64),
    /// Dirección que no está alineada al tamaño de la página.
    NoAlineada(u64),
    /// Dirección virtual no canónica.
    NoCanonica(u64),
    /// Un segmento pide escritura y ejecución a la vez.
    SegmentoEscribibleYEjecutable(u64),
}

impl ErrorPaginas {
    pub fn a_fallo(self, paso: &'static str) -> Fallo {
        let causa = match self {
            ErrorPaginas::SinTablas => Causa::Mensaje("se acabaron las páginas reservadas para las tablas de páginas"),
            ErrorPaginas::Conflicto(v) => Causa::MensajeNumero("ya hay algo mapeado en la dirección virtual", v),
            ErrorPaginas::NoAlineada(v) => Causa::MensajeNumero("dirección sin alinear al mapearla", v),
            ErrorPaginas::NoCanonica(v) => Causa::MensajeNumero("dirección virtual no canónica", v),
            ErrorPaginas::SegmentoEscribibleYEjecutable(v) => {
                Causa::MensajeNumero("segmento del núcleo escribible y ejecutable a la vez (W^X)", v)
            }
        };
        Fallo::nuevo(paso, causa)
    }
}

/// Cota de páginas para las tablas: raíz, 256 de la mitad alta, el mapa directo,
/// la imagen, la pantalla y la identidad del salto. La zona EFI suma la suya
/// (`ejecucion::paginas_de_tablas`).
pub fn paginas_necesarias(
    tramos_directos: usize,
    gib_cubiertos: u64,
    usa_gib: bool,
    paginas_imagen: u64,
    paginas_pantalla: u64,
) -> usize {
    // Por tramo: hasta 2 tablas de páginas y 2 directorios en sus bordes; sin
    // páginas de 1 GiB, además un directorio por cada GiB cubierto.
    let tramos = tramos_directos as u64 + 8;
    let directo = if usa_gib { tramos * 4 } else { gib_cubiertos + tramos * 4 };
    let imagen = paginas_imagen / 512 + 8;
    let pantalla = paginas_pantalla / 512 + 6;
    let identidad = 8;
    (1 + PRIMERA_ALTA as u64 + directo + imagen + pantalla + identidad) as usize
}

/// Armador de tablas sobre un bloque de páginas contiguas y en cero.
pub struct Constructor {
    inicio: u64,
    raiz: u64,
    siguiente: u64,
    fin: u64,
}

fn es_canonica(virtual_: u64) -> bool {
    let alto = (virtual_ as i64) >> 47;
    alto == 0 || alto == -1
}

impl Constructor {
    /// Arma sobre `paginas` páginas desde `inicio`, ya en cero e identidad-mapeadas
    /// en el firmware. Reserva la primera como raíz y crea toda la mitad alta.
    ///
    /// # Seguridad
    /// El bloque debe ser memoria propia, en cero, y nadie más debe tocarla
    /// mientras viva el constructor.
    pub unsafe fn nuevo(inicio: u64, paginas: usize) -> Result<Constructor, ErrorPaginas> {
        let mut c = Constructor {
            inicio,
            raiz: inicio,
            siguiente: inicio + PAGINA,
            fin: inicio + paginas as u64 * PAGINA,
        };
        if paginas < 1 + (ENTRADAS - PRIMERA_ALTA) {
            return Err(ErrorPaginas::SinTablas);
        }
        for indice in PRIMERA_ALTA..ENTRADAS {
            let tabla = c.tabla_nueva()?;
            c.escribir(c.raiz, indice, tabla | PRESENTE | ESCRIBIBLE);
        }
        Ok(c)
    }

    /// Dirección física de la raíz (para CR3).
    pub fn raiz(&self) -> u64 {
        self.raiz
    }

    fn leer(&self, tabla: u64, indice: usize) -> u64 {
        assert!(tabla >= self.inicio && tabla < self.fin && indice < ENTRADAS, "tabla de páginas fuera de su bloque");
        // SEGURIDAD: `tabla` está dentro del bloque propio (comprobado arriba),
        // alineada a página, e `indice` está dentro de la página.
        unsafe { (tabla as *const u64).add(indice).read() }
    }

    fn escribir(&mut self, tabla: u64, indice: usize, valor: u64) {
        assert!(tabla >= self.inicio && tabla < self.fin && indice < ENTRADAS, "tabla de páginas fuera de su bloque");
        // SEGURIDAD: igual que en `leer`; el bloque es propio y está mapeado en
        // identidad en el firmware.
        unsafe { (tabla as *mut u64).add(indice).write(valor) };
    }

    fn tabla_nueva(&mut self) -> Result<u64, ErrorPaginas> {
        if self.siguiente + PAGINA > self.fin {
            return Err(ErrorPaginas::SinTablas);
        }
        let tabla = self.siguiente;
        self.siguiente += PAGINA;
        Ok(tabla)
    }

    /// Baja un nivel desde `tabla[indice]`, creando la tabla de abajo si falta.
    fn bajar(&mut self, tabla: u64, indice: usize, virtual_: u64) -> Result<u64, ErrorPaginas> {
        let entrada = self.leer(tabla, indice);
        if entrada & PRESENTE != 0 {
            if entrada & GRANDE != 0 {
                return Err(ErrorPaginas::Conflicto(virtual_));
            }
            return Ok(entrada & DIRECCION);
        }
        let nueva = self.tabla_nueva()?;
        self.escribir(tabla, indice, nueva | PRESENTE | ESCRIBIBLE);
        Ok(nueva)
    }

    fn indices(virtual_: u64) -> [usize; 4] {
        [
            ((virtual_ >> 39) & 0x1ff) as usize,
            ((virtual_ >> 30) & 0x1ff) as usize,
            ((virtual_ >> 21) & 0x1ff) as usize,
            ((virtual_ >> 12) & 0x1ff) as usize,
        ]
    }

    fn comprobar(virtual_: u64, fisica: u64, alineacion: u64) -> Result<(), ErrorPaginas> {
        if !es_canonica(virtual_) {
            return Err(ErrorPaginas::NoCanonica(virtual_));
        }
        if virtual_ % alineacion != 0 || fisica % alineacion != 0 {
            return Err(ErrorPaginas::NoAlineada(virtual_));
        }
        Ok(())
    }

    /// Mapea una página de 1 GiB.
    pub fn mapear_1_gib(&mut self, virtual_: u64, fisica: u64, permisos: Permisos) -> Result<(), ErrorPaginas> {
        Self::comprobar(virtual_, fisica, GIB)?;
        let i = Self::indices(virtual_);
        let pdpt = self.bajar(self.raiz, i[0], virtual_)?;
        if self.leer(pdpt, i[1]) & PRESENTE != 0 {
            return Err(ErrorPaginas::Conflicto(virtual_));
        }
        self.escribir(pdpt, i[1], (fisica & DIRECCION) | permisos.bits() | GRANDE);
        Ok(())
    }

    /// Mapea una página de 2 MiB.
    pub fn mapear_2_mib(&mut self, virtual_: u64, fisica: u64, permisos: Permisos) -> Result<(), ErrorPaginas> {
        Self::comprobar(virtual_, fisica, MIB_2)?;
        let i = Self::indices(virtual_);
        let pdpt = self.bajar(self.raiz, i[0], virtual_)?;
        let pd = self.bajar(pdpt, i[1], virtual_)?;
        if self.leer(pd, i[2]) & PRESENTE != 0 {
            return Err(ErrorPaginas::Conflicto(virtual_));
        }
        self.escribir(pd, i[2], (fisica & DIRECCION) | permisos.bits() | GRANDE);
        Ok(())
    }

    /// Mapea una página de 4 KiB.
    pub fn mapear_4_kib(&mut self, virtual_: u64, fisica: u64, permisos: Permisos) -> Result<(), ErrorPaginas> {
        Self::comprobar(virtual_, fisica, PAGINA)?;
        let i = Self::indices(virtual_);
        let pdpt = self.bajar(self.raiz, i[0], virtual_)?;
        let pd = self.bajar(pdpt, i[1], virtual_)?;
        let pt = self.bajar(pd, i[2], virtual_)?;
        if self.leer(pt, i[3]) & PRESENTE != 0 {
            return Err(ErrorPaginas::Conflicto(virtual_));
        }
        self.escribir(pt, i[3], (fisica & DIRECCION) | permisos.bits());
        Ok(())
    }

    /// Mapea el rango físico [`inicio`, `fin`) en `base + dirección`, con la
    /// página más grande que quepa en cada tramo.
    fn mapear_tramo_directo(&mut self, base: u64, inicio: u64, fin: u64, usa_gib: bool) -> Result<(), ErrorPaginas> {
        let mut direccion = inicio;
        while direccion < fin {
            let virtual_ = base + direccion;
            if usa_gib && direccion % GIB == 0 && fin - direccion >= GIB {
                self.mapear_1_gib(virtual_, direccion, Permisos::DATOS)?;
                direccion += GIB;
            } else if direccion % MIB_2 == 0 && fin - direccion >= MIB_2 {
                self.mapear_2_mib(virtual_, direccion, Permisos::DATOS)?;
                direccion += MIB_2;
            } else {
                self.mapear_4_kib(virtual_, direccion, Permisos::DATOS)?;
                direccion += PAGINA;
            }
        }
        Ok(())
    }

    /// Mapa directo de toda la memoria de `regiones` (ordenadas) en `base`.
    pub fn mapear_directo(&mut self, base: u64, regiones: &[RegionMemoria], usa_gib: bool) -> Result<(), ErrorPaginas> {
        let mut tramo: Option<(u64, u64)> = None;
        for region in regiones {
            if !es_memoria_directa(region.tipo) {
                continue;
            }
            tramo = match tramo {
                Some((inicio, fin)) if fin == region.inicio => Some((inicio, region.fin())),
                Some((inicio, fin)) => {
                    self.mapear_tramo_directo(base, inicio, fin, usa_gib)?;
                    Some((region.inicio, region.fin()))
                }
                None => Some((region.inicio, region.fin())),
            };
        }
        if let Some((inicio, fin)) = tramo {
            self.mapear_tramo_directo(base, inicio, fin, usa_gib)?;
        }
        Ok(())
    }

    /// Mapea un segmento PT_LOAD de la imagen: `virtual_base` es la dirección
    /// virtual de `vaddr_minima` y `fisica_base` su dirección física.
    pub fn mapear_segmento(
        &mut self,
        segmento: &CabeceraPrograma,
        vaddr_minima: u64,
        virtual_base: u64,
        fisica_base: u64,
    ) -> Result<(), ErrorPaginas> {
        debug_assert!(segmento.tipo == PT_LOAD);
        let escribir = segmento.es_escribible();
        let ejecutar = segmento.es_ejecutable();
        if escribir && ejecutar {
            return Err(ErrorPaginas::SegmentoEscribibleYEjecutable(segmento.direccion_virtual));
        }
        let permisos = Permisos { escribir, ejecutar, combinar: false, sin_cache: false };
        let inicio = segmento.direccion_virtual & !(PAGINA - 1);
        let fin = (segmento.direccion_virtual + segmento.tamano_memoria + PAGINA - 1) & !(PAGINA - 1);
        let mut direccion = inicio;
        while direccion < fin {
            let desplazamiento = direccion - vaddr_minima;
            self.mapear_4_kib(
                virtual_base.wrapping_add(desplazamiento),
                fisica_base + desplazamiento,
                permisos,
            )?;
            direccion += PAGINA;
        }
        Ok(())
    }

    /// Mapea el framebuffer con combinación de escrituras.
    pub fn mapear_pantalla(&mut self, virtual_: u64, fisica: u64, paginas: u64) -> Result<(), ErrorPaginas> {
        for i in 0..paginas {
            self.mapear_4_kib(virtual_ + i * PAGINA, fisica + i * PAGINA, Permisos::PANTALLA)?;
        }
        Ok(())
    }

    /// Identidad temporal (solo lectura y ejecución) de `paginas` páginas desde `fisica`.
    pub fn mapear_identidad_del_salto(&mut self, fisica: u64, paginas: u64) -> Result<(), ErrorPaginas> {
        for i in 0..paginas {
            let direccion = fisica + i * PAGINA;
            self.mapear_4_kib(direccion, direccion, Permisos::CODIGO)?;
        }
        Ok(())
    }
}
