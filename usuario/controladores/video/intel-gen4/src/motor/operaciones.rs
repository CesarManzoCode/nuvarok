//! Las operaciones 2D del servicio. Llenar, copiar y convertir entre XRGB y
//! ARGB van por el motor de copia; mezclar, escalar y las demás conversiones
//! (también de video YUV a RGB), por las unidades de dibujo (`dibujo`).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::video::tipos::{Formato, Operacion2d, Que2d, Zona2d};
use controlador::{Causa, Fallo};

use super::ordenes::{self, ESCRIBIR_ALFA, ESCRIBIR_RGB, Plana};
use super::dibujo::INTERNO;
use super::{DEL_MODULO, Motores};
use crate::memoria::Bufers;
use crate::mmio::Mmio;

const TODO: u32 = ESCRIBIR_RGB | ESCRIBIR_ALFA;

fn argumento(texto: String) -> Fallo {
    Fallo::nuevo(Causa::Argumento, texto)
}

/// La superficie de un búfer y su tamaño.
fn superficie(bufers: &Bufers, id: u32) -> Result<(Plana, Formato, u32, u32), Fallo> {
    let (forma, direccion, paso) = bufers.forma(id)?;
    if forma.formato.con_croma() {
        return Err(Fallo::no_soportado("operar en 2D con imágenes de video (YUV)"));
    }
    Ok((Plana { direccion, paso, bytes: forma.formato.bytes() }, forma.formato, forma.ancho, forma.alto))
}

fn dentro(z: &Zona2d, ancho: u32, alto: u32) -> Result<(), Fallo> {
    let cabe = z.x.checked_add(z.ancho).is_some_and(|f| f <= ancho) && z.y.checked_add(z.alto).is_some_and(|f| f <= alto);
    if cabe {
        Ok(())
    } else {
        Err(argumento(format!("la zona {}×{} en ({}, {}) se sale de la superficie de {}×{}", z.ancho, z.alto, z.x, z.y, ancho, alto)))
    }
}

/// Si la operación pide las unidades de dibujo: mezclar, escalar y convertir
/// entre formatos que el motor de copia no traduce.
fn necesita_dibujo(bufers: &Bufers, o: &Operacion2d) -> Result<bool, Fallo> {
    Ok(match o.que {
        Que2d::Mezclar { .. } | Que2d::Escalar { .. } => true,
        Que2d::Convertir => {
            let origen = bufers.forma(o.origen)?.0.formato;
            let destino = bufers.forma(o.destino)?.0.formato;
            let de_copia = matches!(
                (origen, destino),
                (Formato::Argb8888, Formato::Xrgb8888) | (Formato::Xrgb8888, Formato::Argb8888)
            );
            origen != destino && !de_copia
        }
        Que2d::Llenar { .. } | Que2d::Copiar => false,
    })
}

impl Motores {
    /// El búfer de paso, del tamaño pedido como mínimo: su número y su
    /// dirección en la GGTT.
    pub(super) fn bufer_de_paso(&mut self, regs: &Mmio, bufers: &mut Bufers, bytes: u64) -> Result<(u32, u64), Fallo> {
        if let Some((id, direccion, tiene)) = self.paso
            && tiene >= bytes
        {
            return Ok((id, direccion));
        }
        if let Some((id, ..)) = self.paso.take() {
            // Nada puede seguir leyendo el viejo.
            self.terminar(regs)?;
            self.olvidar_bufer(regs, bufers, id)?;
            bufers.destruir(regs, id)?;
        }
        let (id, direccion) = bufers.interno(regs, bytes)?;
        self.paso = Some((id, direccion, bytes));
        Ok((id, direccion))
    }

    /// Llena un búfer con el motor de copia, lo copia a otro y mira con el
    /// procesador que haya llegado.
    pub fn probar_copia(&mut self, regs: &Mmio, bufers: &mut Bufers) -> Result<String, Fallo> {
        let (uno, direccion_uno) = bufers.interno(regs, 4096)?;
        let (otro, direccion_otro) = match bufers.interno(regs, 4096) {
            Ok(v) => v,
            Err(f) => {
                bufers.destruir(regs, uno)?;
                return Err(f);
            }
        };
        let r = self.copiar_de_prueba(regs, bufers, direccion_uno, direccion_otro, otro);
        let a = bufers.destruir(regs, uno);
        let b = bufers.destruir(regs, otro);
        let texto = r?;
        a.and(b)?;
        Ok(texto)
    }

    fn copiar_de_prueba(
        &mut self,
        regs: &Mmio,
        bufers: &mut Bufers,
        uno: u64,
        otro: u64,
        bufer_otro: u32,
    ) -> Result<String, Fallo> {
        const COLOR: u32 = 0x1234_5678;
        let gen8 = self.chip.generacion() >= 8;
        let a = Plana { direccion: uno, paso: 256, bytes: 4 };
        let b = Plana { direccion: otro, paso: 256, bytes: 4 };
        let mut c = Vec::new();
        ordenes::llenar(&mut c, gen8, &a, (0, 0, 16, 16), COLOR, TODO)?;
        ordenes::copiar(&mut c, gen8, &b, (0, 0), &a, (0, 0), (16, 16), TODO)?;
        let i = self.indice_copias()?;
        let t = self.enviar(regs, bufers, i, DEL_MODULO, &c)?;
        self.esperar(regs, t, super::PLAZO_US)?;
        let cpu = bufers.dar_mut(bufer_otro)?.cpu()?;
        for y in 0..16usize {
            for x in 0..16usize {
                // SEGURIDAD: 16 filas de 256 bytes caben en los 4096 del búfer.
                let v = unsafe { core::ptr::read_volatile((cpu + y * 256 + x * 4) as *const u32) };
                if v != COLOR {
                    return Err(Fallo::protocolo(format!("en ({}, {}) quedó {:#010x} en vez de {:#010x}", x, y, v, COLOR)));
                }
            }
        }
        Ok(String::from("llenar y copiar dejan lo que deben"))
    }

    /// Pasa una imagen NV12 en mosaico Y a una lineal con el mismo formato:
    /// las dos planas, como píxeles de 32 bits. La crominancia empieza en la
    /// línea `linea_croma` del origen y tras `alto` líneas en el destino.
    pub(crate) fn sacar_de_mosaico(
        &mut self,
        regs: &Mmio,
        bufers: &mut Bufers,
        (destino, paso): (u64, u32),
        (origen, paso_origen): (u64, u32),
        (ancho, alto, linea_croma): (u32, u32, u32),
    ) -> Result<u64, Fallo> {
        let generacion = self.chip.generacion();
        let lineal = Plana { direccion: destino, paso, bytes: 4 };
        let croma = Plana { direccion: destino + u64::from(paso) * u64::from(alto), paso, bytes: 4 };
        let mosaico = Plana { direccion: origen, paso: paso_origen, bytes: 4 };
        let mut c = Vec::new();
        ordenes::origen_en_mosaico_y(&mut c, true);
        ordenes::copiar_de_mosaico(&mut c, generacion >= 8, &lineal, &mosaico, 0, (ancho / 4, alto))?;
        ordenes::copiar_de_mosaico(&mut c, generacion >= 8, &croma, &mosaico, linea_croma, (ancho / 4, alto.div_ceil(2)))?;
        // La copia tiene que haber acabado antes de devolver el registro.
        let i = self.indice_copias()?;
        ordenes::invalidar(&mut c, ordenes::Clase::Copias, generacion, true, self.borrador(i)?);
        ordenes::origen_en_mosaico_y(&mut c, false);
        self.enviar(regs, bufers, i, DEL_MODULO, &c)
    }

    /// Pasa una imagen NV12 lineal (sus dos planos, con el mismo paso) a una
    /// en mosaico Y. El ancho va en bytes, múltiplo de cuatro.
    pub(crate) fn a_mosaico(
        &mut self,
        regs: &Mmio,
        bufers: &mut Bufers,
        (destino, paso_destino): (u64, u32),
        (luma, croma, paso): (u64, u64, u32),
        (ancho, alto, linea_croma): (u32, u32, u32),
    ) -> Result<u64, Fallo> {
        let generacion = self.chip.generacion();
        let mosaico = Plana { direccion: destino, paso: paso_destino, bytes: 4 };
        let luma = Plana { direccion: luma, paso, bytes: 4 };
        let croma = Plana { direccion: croma, paso, bytes: 4 };
        let mut c = Vec::new();
        ordenes::destino_en_mosaico_y(&mut c, true);
        ordenes::copiar_a_mosaico(&mut c, generacion >= 8, &mosaico, 0, &luma, (ancho / 4, alto))?;
        ordenes::copiar_a_mosaico(&mut c, generacion >= 8, &mosaico, linea_croma, &croma, (ancho / 4, alto.div_ceil(2)))?;
        let i = self.indice_copias()?;
        ordenes::invalidar(&mut c, ordenes::Clase::Copias, generacion, true, self.borrador(i)?);
        ordenes::destino_en_mosaico_y(&mut c, false);
        self.enviar(regs, bufers, i, DEL_MODULO, &c)
    }

    /// Pasa `lineas` líneas enteras de un búfer en mosaico Y a uno lineal.
    pub(crate) fn aplanar(
        &mut self,
        regs: &Mmio,
        bufers: &mut Bufers,
        (destino, paso): (u64, u32),
        (origen, paso_origen): (u64, u32),
        lineas: u32,
    ) -> Result<u64, Fallo> {
        let generacion = self.chip.generacion();
        let lineal = Plana { direccion: destino, paso, bytes: 4 };
        let mosaico = Plana { direccion: origen, paso: paso_origen, bytes: 4 };
        let mut c = Vec::new();
        ordenes::origen_en_mosaico_y(&mut c, true);
        ordenes::copiar_de_mosaico(&mut c, generacion >= 8, &lineal, &mosaico, 0, (paso_origen.min(paso) / 4, lineas))?;
        let i = self.indice_copias()?;
        ordenes::invalidar(&mut c, ordenes::Clase::Copias, generacion, true, self.borrador(i)?);
        ordenes::origen_en_mosaico_y(&mut c, false);
        self.enviar(regs, bufers, i, DEL_MODULO, &c)
    }

    /// Manda una operación 2D y da su valla (el número del trabajo).
    pub fn operar(&mut self, regs: &Mmio, bufers: &mut Bufers, o: &Operacion2d) -> Result<u64, Fallo> {
        let gen8 = self.chip.generacion() >= 8;
        if necesita_dibujo(bufers, o)? {
            return self.operar_dibujo(regs, bufers, o);
        }
        // Lo que se haya dibujado sobre estos búferes termina antes.
        self.esperar_motor(regs, ordenes::Clase::Dibujo, INTERNO)?;
        let (destino, formato_destino, ancho, alto) = superficie(bufers, o.destino)?;
        dentro(&o.hasta, ancho, alto)?;
        let h = (o.hasta.x, o.hasta.y, o.hasta.ancho, o.hasta.alto);
        let mut c = Vec::new();
        match o.que {
            Que2d::Llenar { color } => {
                if o.hasta.ancho > 0 && o.hasta.alto > 0 {
                    ordenes::llenar(&mut c, gen8, &destino, h, color, TODO)?;
                }
            }
            Que2d::Copiar | Que2d::Convertir => {
                let (origen, formato_origen, ancho, alto) = superficie(bufers, o.origen)?;
                dentro(&o.desde, ancho, alto)?;
                // El alfa de un destino ARGB que viene de XRGB se pone entero.
                let alfa = match (formato_origen, formato_destino) {
                    (a, b) if a == b => false,
                    (Formato::Argb8888, Formato::Xrgb8888) => false,
                    (Formato::Xrgb8888, Formato::Argb8888) if o.que == Que2d::Convertir => true,
                    (a, b) => return Err(Fallo::no_soportado(&format!("copiar de {:?} a {:?}", a, b))),
                };
                let tam = (o.desde.ancho.min(o.hasta.ancho), o.desde.alto.min(o.hasta.alto));
                let desde = (o.desde.x, o.desde.y);
                let hasta = (o.hasta.x, o.hasta.y);
                if tam.0 > 0 && tam.1 > 0 {
                    let canales = if alfa { ESCRIBIR_RGB } else { TODO };
                    let solapa = o.origen == o.destino
                        && desde.0 < hasta.0 + tam.0
                        && hasta.0 < desde.0 + tam.0
                        && desde.1 < hasta.1 + tam.1
                        && hasta.1 < desde.1 + tam.1;
                    if solapa {
                        // El motor no garantiza el orden: se pasa por otro búfer.
                        let paso = (tam.0 * origen.bytes).next_multiple_of(256);
                        let (_, direccion) = self.bufer_de_paso(regs, bufers, u64::from(paso) * u64::from(tam.1))?;
                        let medio = Plana { direccion, paso, bytes: origen.bytes };
                        ordenes::copiar(&mut c, gen8, &medio, (0, 0), &origen, desde, tam, TODO)?;
                        ordenes::copiar(&mut c, gen8, &destino, hasta, &medio, (0, 0), tam, canales)?;
                    } else {
                        ordenes::copiar(&mut c, gen8, &destino, hasta, &origen, desde, tam, canales)?;
                    }
                    if alfa {
                        ordenes::llenar(&mut c, gen8, &destino, (hasta.0, hasta.1, tam.0, tam.1), 0xff00_0000, ESCRIBIR_ALFA)?;
                    }
                }
            }
            Que2d::Mezclar { .. } | Que2d::Escalar { .. } => {
                return Err(Fallo::protocolo(String::from("mezclar y escalar van por las unidades de dibujo")));
            }
        }
        if c.is_empty() {
            c.push(ordenes::NADA);
        }
        let i = self.indice_copias()?;
        self.enviar(regs, bufers, i, DEL_MODULO, &c)
    }
}
