//! Por dónde pasan los lanzamientos de un canal: unos bloques de VRAM que se
//! turnan, cada uno con hasta 64 lanzamientos y un envío.

use alloc::vec::Vec;

use controlador::pci::mmio::Registros;
use controlador::{Fallo, espera};

use crate::mem::Vram;
use crate::motores::canales::{Canal, Canales, Ordenes};
use crate::motores::computo::{self, Computo, LARGO_LANZAMIENTO};
use crate::motores::dibujo::{Huella, Lanzamiento, Recibir};
use crate::motores::mmu::{self, Permisos};

const BLOQUES: usize = 4;
const POR_BLOQUE: u64 = 64;
const LARGO: u64 = BLOQUES as u64 * POR_BLOQUE * LARGO_LANZAMIENTO;
const PLAZO_US: u64 = 5_000_000;

pub struct Taller {
    memoria: u64,
    /// El envío que usa cada bloque.
    envios: [Option<u32>; BLOQUES],
    turno: usize,
}

impl Taller {
    pub fn nuevo(regs: &Registros, vram: &mut Vram, canal: &mut Canal) -> Result<Taller, Fallo> {
        let memoria = vram.reservar(LARGO, 0x1000)?;
        let leer = Permisos { escribir: false, ..Permisos::COMUN };
        let r = canal
            .espacio
            .mapear(regs, vram, computo::VA_LANZAMIENTOS, memoria, LARGO, leer)
            .and_then(|()| canal.espacio.invalidar(regs));
        if let Err(f) = r {
            vram.liberar(memoria, LARGO);
            return Err(f);
        }
        Ok(Taller { memoria, envios: [None; BLOQUES], turno: 0 })
    }

    /// El canal volvió a empezar: nada está en uso.
    pub fn olvidar(&mut self) {
        self.envios = [None; BLOQUES];
    }

    /// Con el canal ya cerrado.
    pub fn soltar(&self, vram: &mut Vram) {
        vram.liberar(self.memoria, LARGO);
    }
}

/// Un canal en el que se está lanzando.
pub struct Obra<'a> {
    pub regs: &'a Registros,
    pub vram: &'a Vram,
    pub canales: &'a Canales,
    pub computo: &'a Computo,
    pub canal: &'a mut Canal,
    pub taller: &'a mut Taller,
}

/// Lo que se junta para el próximo envío.
#[derive(Default)]
struct Tanda {
    ordenes: Ordenes,
    datos: Vec<u8>,
    /// Los que pueden estar corriendo a la vez.
    en_vuelo: Vec<Huella>,
    cuantos: u64,
}

impl Obra<'_> {
    /// Corre `hacer` y manda todo lo que lance. Da el último envío, si hubo.
    pub fn lanzar(&mut self, hacer: impl FnOnce(&mut Recibir<'_>) -> Result<(), Fallo>) -> Result<Option<u32>, Fallo> {
        let mut tanda = Tanda::default();
        let mut ultimo = None;
        hacer(&mut |l: Lanzamiento| {
            self.poner(&mut tanda, l)?;
            if tanda.cuantos == POR_BLOQUE {
                ultimo = Some(self.mandar(&mut tanda)?);
            }
            Ok(())
        })?;
        if tanda.cuantos > 0 {
            ultimo = Some(self.mandar(&mut tanda)?);
        }
        Ok(ultimo)
    }

    fn poner(&mut self, t: &mut Tanda, l: Lanzamiento) -> Result<(), Fallo> {
        if t.cuantos == 0 {
            // El bloque queda libre cuando termina el envío que lo usaba.
            let previo = self.taller.envios.get(self.taller.turno).copied().flatten();
            if let Some(e) = previo
                && !espera::hasta(PLAZO_US, || self.canal.hecho(self.regs, e))
            {
                return Err(Fallo::plazo("el motor no termina lo que ya se le mandó a dibujar"));
            }
            self.computo.preparar(&mut t.ordenes);
        }
        if t.en_vuelo.iter().any(|h| h.se_monta(&l.huella)) {
            self.computo.barrera(&mut t.ordenes);
            t.en_vuelo.clear();
        }
        let sitio = self.taller.turno as u64 * POR_BLOQUE + t.cuantos;
        for p in self.computo.lanzamiento(sitio, l.cual, &l.constantes) {
            t.datos.extend_from_slice(&p.to_le_bytes());
        }
        self.computo.lanzar(&mut t.ordenes, sitio);
        t.en_vuelo.push(l.huella);
        t.cuantos += 1;
        Ok(())
    }

    fn mandar(&mut self, t: &mut Tanda) -> Result<u32, Fallo> {
        let turno = self.taller.turno;
        mmu::volcar(self.vram, self.taller.memoria + turno as u64 * POR_BLOQUE * LARGO_LANZAMIENTO, &t.datos)?;
        let envio = self.canales.mandar(self.regs, self.vram, self.canal, &t.ordenes.0)?;
        if let Some(e) = self.taller.envios.get_mut(turno) {
            *e = Some(envio);
        }
        self.taller.turno = (turno + 1) % BLOQUES;
        // Cada envío termina con el motor quieto: nada queda en vuelo.
        *t = Tanda::default();
        Ok(envio)
    }
}
