//! Mostrar por la señal que dejó el firmware, sin cambiar de modo: lo que se
//! hace con las gráficas que se ven por `dcn::vista`. Solo se cambia de dónde
//! leen las tuberías; los plazos, los relojes y la mezcla siguen siendo los
//! del firmware, que valen porque la superficie tiene la misma forma.

use super::foto::FotoTuberia;
use super::registros::*;
use super::tuberia::{self, Plano};
use super::{ImagenCursor, MotorPantalla, SalidaActiva, iguales, salida};
use crate::atom::Atom;
use crate::interfaz::{FormatoPixel, Modo, R, Registros, Superficie};

/// Lo que se espera a que el cambio entre: más que el cuadro más lento.
const PLAZO_US: u64 = 100_000;
/// Lado máximo del puntero: uno mayor pide más memoria de paso que la que
/// calculó el firmware, y desde DCN 3.2 otra forma de leerlo.
pub const LADO_CURSOR: u32 = 64;

impl MotorPantalla {
    /// Toma lo que dejó el firmware y describe también las imágenes que
    /// reparte entre varias tuberías (lo usual en 4K). `Err` si alguna salida
    /// encendida no se entiende: entonces no se puede mostrar nada en ella.
    pub fn tomar_del_firmware(regs: &dyn Registros, atom: &mut Atom) -> R<MotorPantalla> {
        let mut m = MotorPantalla::tomar(regs, atom)?;
        let p = Puerto::nuevo(regs);
        for c in &mut m.cabezas {
            let Some(foto) = c.foto.as_mut() else { continue };
            // La salida puede juntar dos mitades, cada una con sus tuberías.
            let origen = p.l(inst(OPTC_ORIGEN, PASO_ODM, c.camino.otg));
            match origen & 3 {
                0 => {}
                1 => {
                    let otra = (origen >> 12 & 0xf) as usize;
                    if otra >= p.g.tuberias {
                        return Err(falla!("la salida {} junta dos mitades y la segunda no se entiende: {:#x}", c.camino.otg, origen));
                    }
                    for i in tuberia::conectadas(p, otra) {
                        if !foto.tuberias.iter().any(|t| t.cual == i) {
                            foto.tuberias.push(FotoTuberia::tomar(p, i));
                        }
                    }
                    c.base = None;
                }
                _ => return Err(falla!("la salida {} junta más de dos partes: {:#x}", c.camino.otg, origen)),
            }
            if c.base.is_some() {
                continue;
            }
            let cuales: alloc::vec::Vec<usize> = foto.tuberias.iter().map(|t| t.cual).collect();
            let s = repartida(p, &cuales).ok_or_else(|| {
                falla!(
                    "la salida {} muestra por las tuberías {:?} algo que no es una superficie lineal de 32 bits: formato {:x?}, mosaico {:x?}",
                    c.camino.otg,
                    cuales,
                    cuales.iter().map(|&i| p.l(inst(HUBP_FORMATO, PASO_HUBP, i))).collect::<alloc::vec::Vec<_>>(),
                    cuales.iter().map(|&i| p.l(inst(HUBP_MOSAICO, PASO_HUBP, i))).collect::<alloc::vec::Vec<_>>()
                )
            })?;
            c.base = Some((cuales[0], Plano::completo(&s, c.camino.modo.ancho, c.camino.modo.alto)));
        }
        m.firmware = m.cabezas.clone();
        Ok(m)
    }

    /// La salida de un conector que ya muestra ese modo; ningún otro se puede
    /// poner.
    pub fn salida_con_modo(&self, conector: usize, modo: &Modo) -> R<SalidaActiva> {
        let Some(c) = self.cabezas.iter().find(|c| c.conector == conector) else {
            return Err(falla!("no soportado: encender un conector que el firmware dejó apagado en esta generación (el {})", conector));
        };
        if !iguales(&c.camino.modo, modo) {
            return Err(falla!(
                "no soportado: cambiar de modo en esta generación; el conector {} sigue en {}x{} a {} mHz, como lo dejó el firmware",
                conector,
                c.camino.modo.ancho,
                c.camino.modo.alto,
                c.camino.modo.milihertz()
            ));
        }
        Ok(c.activa())
    }

    /// El único modo de un conector encendido por el firmware.
    pub fn modo_de_conector(&self, conector: usize) -> Option<Modo> {
        self.cabezas.iter().find(|c| c.conector == conector).map(|c| c.camino.modo)
    }

    /// Hace leer `s` a todas las tuberías de la salida. Debe tener la forma de
    /// lo que ya se muestra; solo puede cambiar el paso.
    pub fn mostrar(&mut self, regs: &dyn Registros, activa: &SalidaActiva, s: &Superficie, en_vsync: bool) -> R<()> {
        let p = Puerto::nuevo(regs);
        let i = self.indice(activa)?;
        let c = &mut self.cabezas[i];
        let cuales = c.tuberias();
        let Some((_, plano)) = &mut c.base else {
            return Err(falla!("la salida {} no muestra una superficie conocida", activa.otg));
        };
        let antes = plano.superficie;
        let diez = |f: FormatoPixel| f == FormatoPixel::Xrgb2101010;
        if (s.ancho, s.alto, diez(s.formato)) != (antes.ancho, antes.alto, diez(antes.formato)) {
            return Err(falla!(
                "no soportado: en esta generación la superficie debe ser como la del firmware ({}x{} {:?}) y es de {}x{} {:?}",
                antes.ancho, antes.alto, antes.formato, s.ancho, s.alto, s.formato
            ));
        }
        if s.paso % 256 != 0 || s.paso / 4 < s.ancho || s.paso / 4 > 0x4000 || s.direccion % 256 != 0 {
            return Err(falla!("superficie que la pantalla no puede leer: {:x?} (paso y dirección múltiplos de 256)", s));
        }
        if cuales.len() > 1 {
            // Con el cuadro recién empezado las mitades entran juntas en el siguiente.
            salida::esperar_cuadros(p, activa.otg, 1, PLAZO_US)?;
        }
        for &t in &cuales {
            if s.paso != antes.paso {
                p.c(inst(HUBP_PASO, PASO_HUBP, t), 0x3fff, s.paso / 4 - 1);
            }
            tuberia::direccion(p, t, s.direccion, !en_vsync && cuales.len() == 1);
        }
        plano.superficie = *s;
        Ok(())
    }

    /// Cada salida la lee una sola tubería: el puntero va en ella.
    pub fn admite_cursor(&self) -> bool {
        self.cabezas.iter().all(|c| c.tuberias().len() == 1)
    }

    /// Pone, cambia o quita el puntero sin reprogramar la tubería.
    pub fn cursor_del_firmware(&mut self, regs: &dyn Registros, activa: &SalidaActiva, imagen: Option<&ImagenCursor>) -> R<()> {
        let p = Puerto::nuevo(regs);
        let i = self.indice(activa)?;
        if let Some(k) = imagen {
            k.revisar()?;
            if k.ancho > LADO_CURSOR || k.alto > LADO_CURSOR {
                return Err(falla!("no soportado: un puntero de {}x{} en esta generación; hasta {}", k.ancho, k.alto, LADO_CURSOR));
            }
            for t in self.cabezas[i].tuberias() {
                // Sin correr el pedido de líneas, con el plazo más holgado; 1.0 de escala.
                p.e(inst(HUBP_CURSOR_AJUSTE, PASO_HUBP, t), 3 << 8);
                p.e(inst(DPP_CURSOR_ESCALA, PASO_DPP, t), 0x3c00);
            }
        }
        self.cabezas[i].cursor = imagen.copied();
        self.poner_cursor(p, &self.cabezas[i], true)
    }

    /// Vuelve a mostrar lo que mostraba el firmware.
    pub fn devolver(&mut self, regs: &dyn Registros) -> R<()> {
        let suyas: alloc::vec::Vec<_> = self.firmware.iter().filter_map(|c| c.base.map(|b| (c.activa(), b.1.superficie))).collect();
        suyas.iter().try_for_each(|(activa, s)| self.mostrar(regs, activa, s, true))
    }

    /// Los tiempos avanzan y la salida sigue encendida.
    pub fn comprobar_firmware(&self, regs: &dyn Registros) -> R<alloc::string::String> {
        let p = Puerto::nuevo(regs);
        for c in &self.cabezas {
            salida::esperar_cuadros(p, c.camino.otg, 2, PLAZO_US)?;
        }
        Ok(alloc::format!("{} salidas encendidas y avanzando", self.cabezas.len()))
    }
}

/// La superficie que varias tuberías leen por partes: la misma dirección, paso
/// y formato, y entre todas la cubren desde la esquina.
fn repartida(p: Puerto, cuales: &[usize]) -> Option<Superficie> {
    let h = |i: usize, r| p.l(inst(r, PASO_HUBP, i));
    let &primera = cuales.first()?;
    let comun = [HUBP_DIR_BAJA, HUBP_DIR_ALTA, HUBP_PASO, HUBP_FORMATO, HUBP_MOSAICO, HUBP_SUPERFICIE, HUBP_RETORNO];
    // Del retorno solo cuenta el orden de los colores.
    let mirar = |i: usize, r| if r == HUBP_RETORNO { h(i, r) >> 20 & 0xf } else { h(i, r) };
    if cuales.iter().any(|&i| comun.iter().any(|&r| mirar(i, r) != mirar(primera, r))) {
        return None;
    }
    let formato = match h(primera, HUBP_FORMATO) & 0x7ff {
        8 => FormatoPixel::Xrgb8888,
        10 => FormatoPixel::Xrgb2101010,
        _ => return None,
    };
    if h(primera, HUBP_MOSAICO) & 0x1f != 0 || h(primera, HUBP_SUPERFICIE) & 2 != 0 || mirar(primera, HUBP_RETORNO) != 0xe {
        return None;
    }
    let (mut izquierda, mut arriba, mut ancho, mut alto) = (u32::MAX, u32::MAX, 0, 0);
    for &i in cuales {
        let (inicio, tamano) = (h(i, HUBP_VISTA_INICIO), h(i, HUBP_VISTA_TAMANO));
        let (x, y) = (inicio & 0x3fff, inicio >> 16 & 0x3fff);
        izquierda = izquierda.min(x);
        arriba = arriba.min(y);
        ancho = ancho.max(x + (tamano & 0x3fff));
        alto = alto.max(y + (tamano >> 16 & 0x3fff));
    }
    if (izquierda, arriba) != (0, 0) || ancho == 0 || alto == 0 {
        return None;
    }
    Some(Superficie {
        direccion: u64::from(h(primera, HUBP_DIR_ALTA) & 0xffff) << 32 | u64::from(h(primera, HUBP_DIR_BAJA)),
        ancho,
        alto,
        paso: ((h(primera, HUBP_PASO) & 0x3fff) + 1) * 4,
        formato,
    })
}
