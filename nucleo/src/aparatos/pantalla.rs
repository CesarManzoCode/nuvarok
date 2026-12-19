//! Pantalla del firmware (GOP) para programas.
//!
//! `PantallaObtener` entrega el framebuffer lineal que dejó el firmware como
//! memoria física con combinación de escrituras, más su descripción. Desde
//! ese momento la consola del núcleo deja de dibujar en la pantalla (sigue por
//! el puerto serie y en el registro): el dueño de la pantalla es el programa.
//! El objeto de memoria es uno solo; cada pedido da otra manija del mismo.

use alloc::sync::Arc;

use comun::arranque::FormatoPixel;
use comun::llamadas::{Cache, Error, InfoPantalla};

use crate::memoria::{DirFisica, ObjetoMemoria, PAGINA, alinear_arriba};
use crate::sinc::{Candado, Una};

static MEMORIA: Una<Arc<ObjetoMemoria>> = Una::new();
/// Serializa la creación del objeto.
static CREANDO: Candado<()> = Candado::new(());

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
    let memoria = match MEMORIA.intentar_obtener() {
        Some(m) => m.clone(),
        None => {
            let largo = alinear_arriba(p.tamano, PAGINA).ok_or(Error::FueraDeRango)?;
            let nueva = ObjetoMemoria::nueva_fisica(DirFisica(p.fisica), largo)?;
            nueva.fijar_cache(Cache::CombinarEscrituras)?;
            let _creando = CREANDO.lock();
            match MEMORIA.intentar_obtener() {
                Some(m) => m.clone(),
                None => {
                    if MEMORIA.iniciar(nueva.clone()).is_err() {
                        return Err(Error::Interno);
                    }
                    nueva
                }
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
