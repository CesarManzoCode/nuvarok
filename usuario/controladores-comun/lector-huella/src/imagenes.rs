//! Los lectores que solo dan la imagen: la comparación se hace aquí, con
//! `huella`.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::future::Future;

use controlador::familias::plataforma::SucesoHuella;
use controlador::{Causa, Fallo};
use huella::{Dedo, Defecto, Imagen, Toma};

use crate::enlace::Enlace;
use crate::lector::{Donde, Ficha, Guardada, Sensor};

/// Tomas que se juntan al inscribir un dedo.
const TOMAS: u8 = 8;
/// Tomas malas que se toleran antes de rendirse.
const INTENTOS: u8 = 24;
/// Tomas que se prueban antes de dar un dedo por desconocido.
const PRUEBAS: u8 = 3;

/// Un lector que entrega imágenes: crestas oscuras, a unos 500 puntos por
/// pulgada.
pub trait SensorImagen: Send + 'static {
    fn preparar(&mut self, e: &Enlace) -> impl Future<Output = Result<Ficha, Fallo>> + Send;

    /// Espera un dedo y da su imagen.
    fn capturar(&mut self, e: &Enlace) -> impl Future<Output = Result<Imagen, Fallo>> + Send;

    /// Espera a que el dedo se levante. Los de deslizamiento no lo necesitan.
    fn levantar(&mut self, _e: &Enlace) -> impl Future<Output = Result<(), Fallo>> + Send {
        async { Ok(()) }
    }

    fn reposar(&mut self, _e: &Enlace) -> impl Future<Output = Result<(), Fallo>> + Send {
        async { Ok(()) }
    }
}

/// Un lector de imágenes, comparando en el equipo.
pub struct EnEquipo<I: SensorImagen>(pub I);

impl<I: SensorImagen> EnEquipo<I> {
    /// Una toma que sirve, o el aviso de por qué no sirvió y `None`.
    async fn toma(&mut self, e: &Enlace) -> Result<Option<Toma>, Fallo> {
        e.suceso(SucesoHuella::PonerDedo);
        let imagen = self.0.capturar(e).await?;
        e.suceso(SucesoHuella::QuitarDedo);
        let toma = huella::extraer(&imagen);
        self.0.levantar(e).await?;
        Ok(match toma {
            Ok(t) => Some(t),
            Err(d) => {
                e.suceso(SucesoHuella::Repetir(match d {
                    Defecto::SinDedo => String::from("no se vio el dedo"),
                    Defecto::PocasMinucias(n) => format!("la toma tiene solo {} detalles: apoye más dedo y limpio", n),
                }));
                None
            }
        })
    }
}

impl<I: SensorImagen> Sensor for EnEquipo<I> {
    const DONDE: Donde = Donde::Equipo;

    async fn preparar(&mut self, e: &Enlace) -> Result<Ficha, Fallo> {
        self.0.preparar(e).await
    }

    async fn inscribir(&mut self, e: &Enlace, nombre: &str) -> Result<Guardada, Fallo> {
        let mut dedo = Dedo::default();
        let mut malas = 0;
        while dedo.tomas.len() < usize::from(TOMAS) {
            match self.toma(e).await? {
                Some(t) => {
                    dedo.tomas.push(t);
                    e.suceso(SucesoHuella::Progreso { hechas: dedo.tomas.len() as u8, total: TOMAS });
                }
                None => {
                    malas += 1;
                    if malas >= INTENTOS {
                        return Err(Fallo::nuevo(Causa::Rechazado, format!("{} tomas seguidas no sirvieron", malas)));
                    }
                }
            }
        }
        Ok(Guardada { nombre: String::from(nombre), datos: dedo.serializar() })
    }

    async fn identificar(&mut self, e: &Enlace, candidatas: &[Guardada]) -> Result<Option<usize>, Fallo> {
        let dedos: Vec<Option<Dedo>> = candidatas.iter().map(|g| Dedo::leer(&g.datos)).collect();
        let mut pruebas = 0;
        let mut malas = 0;
        while pruebas < PRUEBAS {
            let Some(toma) = self.toma(e).await? else {
                malas += 1;
                if malas >= INTENTOS {
                    return Err(Fallo::nuevo(Causa::Rechazado, format!("{} tomas seguidas no sirvieron", malas)));
                }
                continue;
            };
            let mejor = dedos
                .iter()
                .enumerate()
                .filter_map(|(i, d)| d.as_ref().map(|d| (i, d.puntuar(&toma))))
                .max_by_key(|p| p.1)
                .filter(|p| p.1 >= huella::comparar::UMBRAL);
            if let Some((i, _)) = mejor {
                return Ok(Some(i));
            }
            pruebas += 1;
            if pruebas < PRUEBAS {
                e.suceso(SucesoHuella::Repetir(String::from("no se reconoció: pruebe otra vez")));
            }
        }
        Ok(None)
    }

    async fn reposar(&mut self, e: &Enlace) -> Result<(), Fallo> {
        self.0.reposar(e).await
    }
}
