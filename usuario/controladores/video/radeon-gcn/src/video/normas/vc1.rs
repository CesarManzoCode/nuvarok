//! VC-1 (SMPTE 421M) perfil avanzado para UVD: cabecera de secuencia y punto
//! de entrada; el resto lo lee el firmware. En los perfiles simple y principal
//! las cabeceras van en el contenedor y no llegan con el flujo.

use alloc::vec::Vec;

use controlador::fallo::Fallo;
use video_flujo::bits::{Lector, sin_escapes, unidades};

use super::{Campos, Condiciones, Cuadro, TIPO_VC1, con_inicio, flujo_malo, imagen, macrobloques, sin_soporte};

const PERFIL_AVANZADO: u32 = 2;

#[derive(Clone, Copy)]
struct Secuencia {
    ancho: u32,
    alto: u32,
    de_secuencia: u32,
    /// Cubos del control de búfer, que el punto de entrada repite.
    cubos: u32,
}

#[derive(Default)]
pub struct Estado {
    secuencia: Option<Secuencia>,
    /// Lo que fija el punto de entrada.
    de_imagen: Option<u32>,
    tamano: (u32, u32),
}

fn secuencia(cuerpo: &[u8]) -> Result<Secuencia, Fallo> {
    let mut l = Lector::nuevo(cuerpo);
    if l.bits(2) != 3 {
        return Err(sin_soporte("de VC-1 solo se decodifica el perfil avanzado"));
    }
    l.saltar(3);
    if l.bits(2) != 1 {
        return Err(sin_soporte("UVD solo decodifica VC-1 4:2:0"));
    }
    l.saltar(3 + 5);
    let posproceso = l.bits(1);
    let ancho = (l.bits(12) + 1) * 2;
    let alto = (l.bits(12) + 1) * 2;
    let repeticion = l.bits(1);
    let entrelazado = l.bits(1);
    let contador = l.bits(1);
    let interpolado = l.bits(1);
    l.saltar(1);
    let fotograma_partido = l.bits(1);
    if l.si() {
        // Datos para mostrar: tamaño, proporción, cadencia y color.
        l.saltar(14 + 14);
        if l.si() && l.bits(4) == 15 {
            l.saltar(16);
        }
        if l.si() {
            if l.si() {
                l.saltar(16);
            } else {
                l.saltar(8 + 4);
            }
        }
        if l.si() {
            l.saltar(24);
        }
    }
    let mut cubos = 0;
    if l.si() {
        cubos = l.bits(5);
        l.saltar(4 + 4 + 32 * cubos);
    }
    l.fin().map_err(flujo_malo)?;
    let de_secuencia = posproceso << 7
        | repeticion << 6
        | entrelazado << 5
        | contador << 4
        | interpolado << 3
        | fotograma_partido << 1;
    Ok(Secuencia { ancho, alto, de_secuencia, cubos })
}

impl Estado {
    pub fn olvidar(&mut self) {
        self.de_imagen = None;
    }

    fn punto_de_entrada(&mut self, cuerpo: &[u8], s: Secuencia) -> Result<(), Fallo> {
        let mut l = Lector::nuevo(cuerpo);
        // Enlace roto y grupo cerrado.
        l.saltar(2);
        let panoramica = l.bits(1);
        let distancia = l.bits(1);
        let filtro = l.bits(1);
        let croma_rapido = l.bits(1);
        let vectores_largos = l.bits(1);
        let cuantizador_por_bloque = l.bits(2);
        let transformada = l.bits(1);
        let solape = l.bits(1);
        let cuantizador = l.bits(2);
        l.saltar(8 * s.cubos);
        let mut tamano = (s.ancho, s.alto);
        if l.si() {
            tamano = ((l.bits(12) + 1) * 2, (l.bits(12) + 1) * 2);
        }
        let diferenciales = if vectores_largos != 0 { l.bits(1) } else { 0 };
        let mut rango = 0u32;
        if l.si() {
            rango |= 1 << 31 | l.bits(3) << 28;
        }
        if l.si() {
            rango |= 1 << 27 | l.bits(3) << 24;
        }
        l.fin().map_err(flujo_malo)?;
        // En el avanzado caben hasta 7 imágenes B seguidas.
        self.de_imagen = Some(
            rango
                | 7 << 16
                | solape << 11
                | cuantizador << 9
                | diferenciales << 8
                | panoramica << 7
                | distancia << 6
                | filtro << 5
                | croma_rapido << 4
                | vectores_largos << 3
                | cuantizador_por_bloque << 1
                | transformada,
        );
        self.tamano = tamano;
        Ok(())
    }

    pub fn cuadro(&mut self, cond: Condiciones, datos: &[u8]) -> Result<Cuadro, Fallo> {
        if cond.diez_bits {
            return Err(sin_soporte("VC-1 no se escribe en un destino P010"));
        }
        let mut entrada = false;
        let mut enviar: Vec<&[u8]> = Vec::new();
        for u in unidades(datos) {
            let [codigo, cuerpo @ ..] = u else { continue };
            match *codigo {
                0x0f => self.secuencia = Some(secuencia(&sin_escapes(cuerpo, 512))?),
                0x0e => {
                    let s = self.secuencia.ok_or_else(|| flujo_malo("un punto de entrada de VC-1 sin secuencia"))?;
                    self.punto_de_entrada(&sin_escapes(cuerpo, 512), s)?;
                    entrada = true;
                }
                0x0b..=0x0d => enviar.push(u),
                _ => {}
            }
        }
        let s = self.secuencia.ok_or_else(|| flujo_malo("falta la cabecera de secuencia de VC-1 avanzado"))?;
        let de_imagen = self.de_imagen.ok_or_else(|| flujo_malo("falta el punto de entrada de VC-1"))?;
        if enviar.is_empty() {
            return Err(flujo_malo("el cuadro de VC-1 no trae datos"));
        }
        let (ancho, alto) = self.tamano;

        let mut c = Campos::default();
        // Perfil, nivel, banderas, estructura y croma 4:2:0.
        for v in [PERFIL_AVANZADO, 4, s.de_secuencia, de_imagen, 0, 1] {
            c.u32(v);
        }

        let (ancho_mb, alto_mb) = macrobloques(ancho, alto);
        let dpb = imagen(ancho, alto) * 5
            + ancho_mb * alto_mb * 128
            + ancho_mb * 64
            + ancho_mb * 128
            + (ancho_mb.max(alto_mb) * 7 * 16).next_multiple_of(64);
        Ok(Cuadro {
            tipo: TIPO_VC1,
            ancho,
            alto,
            cuerpo: c.0,
            tabla: None,
            datos: con_inicio(enviar.into_iter()),
            dpb,
            contexto: 0,
            // Tras un reinicio se vuelve a empezar en un punto de entrada.
            clave: entrada,
        })
    }
}
