//! Pantalla del firmware (GOP) para programas.
//!
//! `PantallaObtener` entrega el framebuffer lineal que dejó el firmware como
//! memoria física con combinación de escrituras, más su descripción. Desde
//! ese momento la consola del núcleo deja de dibujar en la pantalla (sigue por
//! el puerto serie y en el registro, y guarda el texto en sus celdas): el
//! dueño de la pantalla es el programa. Mientras el objeto de memoria viva es
//! uno solo y cada pedido da otra manija del mismo; cuando desaparece (sin
//! manijas ni mapeos) la consola recupera la pantalla y la redibuja.

use alloc::sync::{Arc, Weak};

use comun::arranque::FormatoPixel;
use comun::llamadas::{Cache, Error, InfoPantalla};

use crate::memoria::{DirFisica, ObjetoMemoria, PAGINA, alinear_arriba};
use crate::sinc::Candado;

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
                let nueva = ObjetoMemoria::nueva_fisica(DirFisica(p.fisica), largo)?;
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
