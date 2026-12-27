//! Las operaciones 2D sobre búferes y la comprobación del motor de copias.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::fallo::{Causa, Fallo};
use controlador::familias::video::*;

use crate::controlador_video::Intel;
use crate::mmio::Mmio;
use crate::motor::{Copias, Superficie};

pub(crate) fn sin_copias() -> Fallo {
    Fallo::no_soportado("las copias y las órdenes en esta gráfica")
}

fn argumento(texto: String) -> Fallo {
    Fallo::nuevo(Causa::Argumento, texto)
}

fn dentro(z: &Zona2d, forma: &Forma) -> Result<(u32, u32, u32, u32), Fallo> {
    let cabe = z.ancho > 0
        && z.alto > 0
        && z.x.checked_add(z.ancho).is_some_and(|f| f <= forma.ancho)
        && z.y.checked_add(z.alto).is_some_and(|f| f <= forma.alto);
    if !cabe {
        return Err(argumento(format!("la zona {}×{} en ({}, {}) no está dentro de {}×{}", z.ancho, z.alto, z.x, z.y, forma.ancho, forma.alto)));
    }
    Ok((z.x, z.y, z.ancho, z.alto))
}

impl Intel {
    pub(crate) fn motor(&mut self) -> Result<(&mut Copias, &Mmio), Fallo> {
        let mmio = &self.hw.mmio;
        Ok((self.copias.as_mut().ok_or_else(sin_copias)?, mmio))
    }

    /// Un búfer como lo entiende el motor: con forma, de 2 o 4 bytes por píxel.
    fn superficie(&self, id: u32) -> Result<(Superficie, Forma), Fallo> {
        let g = self.bufers.get(&id).ok_or_else(|| argumento(format!("no hay un búfer {id}")))?;
        let forma = g.forma.ok_or_else(|| argumento(format!("el búfer {id} no es una superficie")))?;
        let bytes = forma.formato.bytes();
        if forma.formato.con_croma() || (bytes != 2 && bytes != 4) {
            return Err(Fallo::no_soportado("copias en ese formato"));
        }
        // La separación entre líneas va en 15 bits.
        if g.paso > 0x7fff {
            return Err(Fallo::no_soportado("copias de líneas de más de 32767 bytes"));
        }
        Ok((Superficie { va: g.b.ggtt, paso: g.paso, bytes }, forma))
    }

    pub(crate) fn operacion(&mut self, op: &Operacion2d) -> Result<u64, Fallo> {
        match op.que {
            Que2d::Llenar { color } => {
                let (destino, forma) = self.superficie(op.destino)?;
                let zona = dentro(&op.hasta, &forma)?;
                let (copias, mmio) = self.motor()?;
                copias.llenar(mmio, destino, zona, color)
            }
            Que2d::Copiar => {
                let (origen, forma_origen) = self.superficie(op.origen)?;
                let (destino, forma_destino) = self.superficie(op.destino)?;
                if origen.bytes != destino.bytes {
                    return Err(Fallo::no_soportado("copiar entre formatos de distinto tamaño"));
                }
                let (ox, oy, ancho, alto) = dentro(&op.desde, &forma_origen)?;
                let hasta = Zona2d { x: op.hasta.x, y: op.hasta.y, ancho, alto };
                let zona = dentro(&hasta, &forma_destino)?;
                let cruzan = ox < hasta.x + ancho && hasta.x < ox + ancho && oy < hasta.y + alto && hasta.y < oy + alto;
                if op.origen == op.destino && cruzan {
                    return Err(Fallo::no_soportado("copiar una zona sobre sí misma"));
                }
                let (copias, mmio) = self.motor()?;
                copias.copiar(mmio, destino, zona, origen, (ox, oy))
            }
            _ => Err(Fallo::no_soportado("mezclar, escalar o convertir")),
        }
    }

    /// Llena una superficie, la copia a otra y mira lo que quedó.
    pub(crate) fn probar_copias(&mut self) -> Vec<Comprobacion> {
        let resultado = self.probar_una_copia();
        vec![Comprobacion { parte: String::from("copias"), nombre: String::from("llenar y copiar"), resultado }]
    }

    fn probar_una_copia(&mut self) -> Result<String, Fallo> {
        if self.copias.is_none() {
            return Err(sin_copias());
        }
        const COLOR: u32 = 0x00a5_5a3c;
        let pedido = PedidoBufer { donde: Donde::Video, forma: Some(Forma { ancho: 64, alto: 64, formato: Formato::Xrgb8888 }), bytes: 0 };
        let a = self.crear_bufer(&pedido)?.id;
        let b = match self.crear_bufer(&pedido) {
            Ok(b) => b.id,
            Err(f) => {
                self.destruir_bufer(a)?;
                return Err(f);
            }
        };
        let r = self.copiar_y_mirar(a, b, COLOR);
        self.destruir_bufer(a)?;
        self.destruir_bufer(b)?;
        r
    }

    fn copiar_y_mirar(&mut self, a: u32, b: u32, color: u32) -> Result<String, Fallo> {
        let toda = Zona2d { x: 0, y: 0, ancho: 64, alto: 64 };
        self.operar(&Operacion2d { que: Que2d::Llenar { color }, origen: 0, destino: a, desde: toda, hasta: toda })?;
        let valla = self.operar(&Operacion2d { que: Que2d::Copiar, origen: a, destino: b, desde: toda, hasta: toda })?;
        self.esperar_valla(None, valla, 1_000_000)?;
        let g = self.bufers.get(&b).ok_or_else(|| argumento(format!("no hay un búfer {b}")))?;
        let ultimo = u64::from(g.paso) * 63 + 63 * 4;
        for d in [0, ultimo] {
            let mut leido = [0u8; 4];
            g.b.memoria.leer(d, &mut leido).map_err(|e: nv::Error| Fallo::sistema("MemoriaLeer", e))?;
            let v = u32::from_le_bytes(leido);
            if v != color {
                return Err(Fallo::protocolo(format!("en el byte {d} quedó {v:#010x} y se puso {color:#010x}")));
            }
        }
        Ok(format!("64×64 llenados y copiados (trabajo {valla})"))
    }
}
