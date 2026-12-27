//! El firmware: órdenes, sucesos y el préstamo de páginas. Mientras una orden
//! está en curso el firmware puede pedir páginas: por eso se miran los sucesos
//! mientras se espera y las páginas van por su propia ranura.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::pci::{Dma, Registros};
use controlador::{Fallo, espera};

use crate::campos::{self, Entrada, be16, be32, be64};
use crate::eq::{Eq, tipo};
use crate::ordenes::{ColaOrdenes, RANURA_ORDENES, RANURA_PAGINAS, op};
use crate::paginas::Paginas;

/// Páginas por orden de préstamo o devolución.
const TANDA: usize = 512;
/// Operaciones de `MANAGE_PAGES`.
const NO_PUEDO: u16 = 0;
const DAR: u16 = 1;
const TOMAR: u16 = 2;

pub struct Firmware {
    pub regs: Registros,
    pub dma: Dma,
    pub cola: ColaOrdenes,
    pub paginas: Paginas,
    /// La cola de sucesos asíncronos, desde que existe.
    pub eq: Option<Eq>,
    /// Sucesos leídos mientras se esperaba una orden, por atender.
    pub sucesos: Vec<[u8; 64]>,
    /// Plazo de cada orden.
    pub plazo_us: u64,
    /// Lo que pasó y hay que contar.
    pub quejas: Vec<String>,
}

impl Firmware {
    fn esperar(&mut self, ranura: usize) -> Result<Vec<u8>, Fallo> {
        let plazo = self.plazo_us;
        let listo = if ranura == RANURA_ORDENES {
            espera::hasta(plazo, || {
                self.mirar_sucesos();
                self.cola.terminada(ranura)
            })
        } else {
            let cola = &self.cola;
            espera::hasta(plazo, || cola.terminada(ranura))
        };
        if !listo {
            return Err(self.cola.abandonar(ranura));
        }
        self.cola.recoger(ranura)
    }

    /// Ejecuta una orden y devuelve su salida, ya comprobada.
    pub fn orden(&mut self, entrada: Entrada, largo_salida: usize) -> Result<Vec<u8>, Fallo> {
        self.cola.enviar(&self.regs, RANURA_ORDENES, &entrada.0, largo_salida)?;
        self.esperar(RANURA_ORDENES)
    }

    fn orden_paginas(&mut self, entrada: Entrada, largo_salida: usize) -> Result<Vec<u8>, Fallo> {
        self.cola.enviar(&self.regs, RANURA_PAGINAS, &entrada.0, largo_salida)?;
        self.esperar(RANURA_PAGINAS)
    }

    /// Lee la cola asíncrona: las peticiones de páginas se atienden en el acto y
    /// el resto se guarda.
    pub fn mirar_sucesos(&mut self) {
        for vuelta in 0..64 {
            let Some(e) = self.eq.as_mut().and_then(Eq::siguiente) else {
                if vuelta != 0
                    && let Some(eq) = &self.eq
                {
                    eq.timbre(&self.regs, false);
                }
                return;
            };
            if e[1] == tipo::PAGINAS {
                let funcion = be16(&e, 0x22);
                let cuantas = be32(&e, 0x24) as i32;
                let hecho = if cuantas > 0 {
                    self.dar_paginas(funcion, cuantas as usize)
                } else {
                    self.recuperar_paginas(funcion, cuantas.unsigned_abs() as usize).map(|_| ())
                };
                if let Err(f) = hecho {
                    self.quejas.push(format!("páginas del firmware ({}): {}", cuantas, f));
                }
            } else if self.sucesos.len() < 256 {
                self.sucesos.push(e);
            }
        }
        if let Some(eq) = &self.eq {
            eq.timbre(&self.regs, false);
        }
    }

    pub fn dar_paginas(&mut self, funcion: u16, mut faltan: usize) -> Result<(), Fallo> {
        while faltan != 0 {
            let n = faltan.min(TANDA);
            let paginas = match self.paginas.tomar(&self.dma, n) {
                Ok(p) => p,
                Err(f) => {
                    let no = Entrada::nueva(op::MANAGE_PAGES, 16).modo(NO_PUEDO).campo((0x50, 16), u32::from(funcion));
                    if let Err(g) = self.orden_paginas(no, 16) {
                        self.quejas.push(format!("tampoco se pudo decir que no hay páginas: {}", g));
                    }
                    return Err(f);
                }
            };
            let mut e = Entrada::nueva(op::MANAGE_PAGES, 16 + n * 8)
                .modo(DAR)
                .campo((0x50, 16), u32::from(funcion))
                .campo((0x60, 32), n as u32);
            for (i, p) in paginas.iter().enumerate() {
                campos::bytes(&mut e.0, 16 + i * 8, &p.to_be_bytes());
            }
            if let Err(f) = self.orden_paginas(e, 16) {
                // No llegó a tomarlas.
                if !self.cola.rota {
                    for p in paginas {
                        self.paginas.devuelta(p);
                    }
                }
                return Err(f);
            }
            faltan -= n;
        }
        Ok(())
    }

    /// Pide al firmware que devuelva hasta `cuantas`; devuelve cuántas dio.
    pub fn recuperar_paginas(&mut self, funcion: u16, cuantas: usize) -> Result<usize, Fallo> {
        let n = cuantas.clamp(1, TANDA);
        let e = Entrada::nueva(op::MANAGE_PAGES, 16)
            .modo(TOMAR)
            .campo((0x50, 16), u32::from(funcion))
            .campo((0x60, 32), n as u32);
        let r = self.orden_paginas(e, 16 + n * 8)?;
        let dadas = (be32(&r, 8) as usize).min(n);
        for i in 0..dadas {
            self.paginas.devuelta(be64(&r, 16 + i * 8));
        }
        Ok(dadas)
    }

    /// Cuántas páginas quiere (`op_mod` 1: de arranque; 2: de inicio) y las da.
    pub fn satisfacer(&mut self, modo: u16) -> Result<(), Fallo> {
        let r = self.orden(Entrada::nueva(op::QUERY_PAGES, 16).modo(modo), 16)?;
        let funcion = be16(&r, 10);
        let cuantas = be32(&r, 12) as i32;
        if cuantas > 0 {
            self.dar_paginas(funcion, cuantas as usize)?;
        }
        Ok(())
    }
}
