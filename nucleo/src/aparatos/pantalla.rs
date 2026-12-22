//! Pantalla del firmware (GOP) para programas.
//!
//! `PantallaObtener` entrega el framebuffer lineal que dejó el firmware como
//! memoria física con combinación de escrituras, más su descripción. Desde
//! ese momento la consola del núcleo deja de dibujar en la pantalla (sigue por
//! el puerto serie y en el registro, y guarda el texto en sus celdas): el
//! dueño de la pantalla es el programa. Mientras el objeto de memoria viva es
//! uno solo y cada pedido da otra manija del mismo; cuando desaparece (sin
//! manijas ni mapeos) la consola recupera la pantalla y la redibuja.
//!
//! `PantallaCambiar` es para el manejador de video: cuando cambia de modo o de
//! superficie le dice al núcleo cuál se está viendo (memoria de un BAR del
//! aparato de pantalla), y la consola y la pantalla de fallos dibujan ahí. No
//! cambia quién tiene la pantalla: eso sigue siendo `PantallaObtener`. Si quien
//! la cambió muere sin volver a la del firmware, el núcleo sigue dibujando en
//! la que de verdad se está mostrando.

use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;

use comun::arranque::{FormatoPixel, Pantalla};
use comun::texto::Lienzo;
use comun::llamadas::{Cache, Error, InfoPantalla};

use crate::memoria::{DirFisica, ObjetoMemoria, PAGINA, alinear_arriba, zona_nucleo};
use crate::sinc::Candado;

/// Clase PCI de los aparatos de pantalla.
const CLASE_PANTALLA: u8 = 0x03;
/// Ancho y alto máximos de una superficie.
const LADO_MAXIMO: u32 = 16384;

/// Los BAR ya mapeados en el núcleo para dibujar en ellos: (física, largo,
/// virtual). Se mapean enteros una vez y no se sueltan: la pantalla de fallos
/// no puede mapear, y cambiar de superficie 60 veces por segundo no debe costar
/// un mapeo cada vez.
static MAPEOS: Candado<Vec<(u64, u64, u64)>> = Candado::new(Vec::new());

/// El objeto de memoria entregado, mientras viva.
static MEMORIA: Candado<Option<Weak<ObjetoMemoria>>> = Candado::new(None);

/// Corre cuando el objeto de memoria de la pantalla desaparece. Si mientras
/// tanto se entregó otro (vivo), la pantalla sigue siendo de su dueño.
fn al_soltar_pantalla() {
    let hay_otra = MEMORIA.lock().as_ref().is_some_and(|debil| debil.strong_count() > 0);
    if !hay_otra {
        crate::consola::recuperar_pantalla();
    }
}

/// La memoria del framebuffer y su descripción.
pub fn obtener() -> Result<(Arc<ObjetoMemoria>, InfoPantalla), Error> {
    let p = crate::consola::pantalla_firmware().ok_or(Error::NoEncontrado)?;
    if p.fisica % PAGINA != 0 || p.tamano == 0 {
        crate::error!(
            "aparatos: el framebuffer del firmware ({:#x}, {} bytes) no empieza en una página; no se entrega",
            p.fisica,
            p.tamano
        );
        return Err(Error::NoSoportado);
    }
    let memoria = {
        let mut registro = MEMORIA.lock();
        match registro.as_ref().and_then(Weak::upgrade) {
            Some(viva) => viva,
            None => {
                let largo = alinear_arriba(p.tamano, PAGINA).ok_or(Error::FueraDeRango)?;
                let nueva = ObjetoMemoria::nueva_fisica(DirFisica(p.fisica), largo, false)?;
                nueva.fijar_cache(Cache::CombinarEscrituras)?;
                nueva.al_desaparecer(al_soltar_pantalla)?;
                *registro = Some(Arc::downgrade(&nueva));
                nueva
            }
        }
    };
    crate::consola::ceder_pantalla();
    let info = InfoPantalla {
        ancho: p.ancho,
        alto: p.alto,
        pixeles_por_linea: p.pixeles_por_linea,
        formato: match p.formato {
            FormatoPixel::RojoVerdeAzul => 0,
            FormatoPixel::AzulVerdeRojo => 1,
            FormatoPixel::Mascaras => 2,
        },
        mascaras: p.mascaras,
        tamano: p.tamano,
    };
    Ok((memoria, info))
}

/// El BAR de memoria prefetchable de un aparato de pantalla que contiene
/// `[fisica, fisica + largo)`: (base, tamaño).
fn bar_de_pantalla(fisica: u64, largo: u64) -> Option<(u64, u64)> {
    let fin = fisica.checked_add(largo)?;
    crate::aparatos::funciones()
        .iter()
        .filter(|f| f.clase == CLASE_PANTALLA)
        .flat_map(|f| f.bars.iter())
        .find(|b| {
            b.es_memoria()
                && b.precargable
                && b.asignado()
                && b.direccion <= fisica
                && fin <= b.direccion.saturating_add(b.tamano)
        })
        .map(|b| (b.direccion, b.tamano))
}

/// Dónde ve el núcleo el BAR que empieza en `base`.
fn mapeo_del_bar(base: u64, tamano: u64) -> Result<u64, Error> {
    let mut mapeos = MAPEOS.lock();
    if let Some(&(_, _, virt)) = mapeos.iter().find(|m| m.0 == base && m.1 == tamano) {
        return Ok(virt);
    }
    mapeos.try_reserve(1).map_err(|_| Error::SinMemoria)?;
    let virt = zona_nucleo::mapear_mmio(DirFisica(base), tamano, Cache::CombinarEscrituras)?.0;
    mapeos.push((base, tamano, virt));
    Ok(virt)
}

/// `PantallaCambiar` con una superficie: comprueba que la memoria es de un BAR
/// de un aparato de pantalla, que la superficie cabe y que el formato se
/// conoce, y pasa la consola a ella.
pub fn cambiar(memoria: &ObjetoMemoria, desplazamiento: u64, info: &InfoPantalla) -> Result<(), Error> {
    let formato = match info.formato {
        0 => FormatoPixel::RojoVerdeAzul,
        1 => FormatoPixel::AzulVerdeRojo,
        2 => FormatoPixel::Mascaras,
        _ => return Err(Error::ArgumentoInvalido),
    };
    if formato == FormatoPixel::Mascaras {
        let [r, g, b, _] = info.mascaras;
        if r == 0 || g == 0 || b == 0 || r & g != 0 || r & b != 0 || g & b != 0 {
            return Err(Error::ArgumentoInvalido);
        }
    }
    if info.ancho == 0
        || info.alto == 0
        || info.ancho > LADO_MAXIMO
        || info.alto > LADO_MAXIMO
        || info.pixeles_por_linea < info.ancho
        || info.pixeles_por_linea > LADO_MAXIMO
        || desplazamiento % 4 != 0
        || !crate::consola::cabe_texto(info.ancho, info.alto)
    {
        return Err(Error::ArgumentoInvalido);
    }
    // La última línea solo necesita `ancho` píxeles.
    let minimo = (u64::from(info.pixeles_por_linea) * u64::from(info.alto - 1) + u64::from(info.ancho)) * 4;
    if info.tamano < minimo {
        return Err(Error::ArgumentoInvalido);
    }
    let fisica = memoria.rango_fisico(desplazamiento, info.tamano).ok_or(Error::FueraDeRango)?;
    let (base, tamano) = bar_de_pantalla(fisica, info.tamano).ok_or(Error::NoSoportado)?;
    let virt = mapeo_del_bar(base, tamano)?;
    let pantalla = Pantalla {
        fisica,
        tamano: info.tamano,
        ancho: info.ancho,
        alto: info.alto,
        pixeles_por_linea: info.pixeles_por_linea,
        formato,
        mascaras: info.mascaras,
    };
    // SEGURIDAD: el BAR entero está mapeado para siempre en `virt` con
    // escritura y caché WC, y `[fisica, fisica + tamano)` está dentro de él.
    let lienzo = unsafe { Lienzo::nuevo(&pantalla, (virt + (fisica - base)) as *mut u8) }
        .map_err(|_| Error::ArgumentoInvalido)?;
    if !crate::consola::cambiar_superficie(Some(lienzo)) {
        return Err(Error::NoEncontrado);
    }
    Ok(())
}

/// `PantallaCambiar` con memoria 0: la superficie que dejó el firmware.
pub fn volver_al_firmware() -> Result<(), Error> {
    if crate::consola::cambiar_superficie(None) { Ok(()) } else { Err(Error::NoEncontrado) }
}
