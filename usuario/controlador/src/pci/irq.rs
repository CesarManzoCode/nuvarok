//! Las interrupciones de un aparato PCI: MSI-X, MSI o INTx, lo que haya.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Aparato;
use biblioteca::interfaz::ModoInterrupcion;
use biblioteca::manija::Interrupcion;

use crate::avisos::Avisos;
use crate::fallo::{Causa, Con, Fallo};

/// Los vectores concedidos, todos del mismo modo.
pub struct Vectores {
    modo: ModoInterrupcion,
    vectores: Vec<Interrupcion>,
}

fn nombre(modo: ModoInterrupcion) -> &'static str {
    match modo {
        ModoInterrupcion::MsiX => "MSI-X",
        ModoInterrupcion::Msi => "MSI",
        ModoInterrupcion::Linea => "INTx",
    }
}

impl Vectores {
    /// Pide hasta `quiere` vectores (al menos `minimo`) y ata el vector `n` al
    /// aviso `primero + n`. Prueba MSI-X, después MSI y, si basta con uno, la
    /// línea INTx. Si uno de un modo falla se sueltan los que iban y se prueba
    /// el siguiente.
    pub fn pedir(aparato: &Aparato, avisos: &Avisos, primero: u32, quiere: u32, minimo: u32) -> Result<Vectores, Fallo> {
        Vectores::pedir_de(aparato, avisos, primero, quiere, minimo, &[ModoInterrupcion::MsiX, ModoInterrupcion::Msi, ModoInterrupcion::Linea])
    }

    /// Como `pedir`, solo con los modos dados y en su orden (para un chip con
    /// alguno roto).
    pub fn pedir_de(
        aparato: &Aparato,
        avisos: &Avisos,
        primero: u32,
        quiere: u32,
        minimo: u32,
        modos: &[ModoInterrupcion],
    ) -> Result<Vectores, Fallo> {
        let (quiere, minimo) = (quiere.max(1), minimo.max(1));
        let mut fallos: Vec<String> = Vec::new();
        for &modo in modos {
            let hay = match modo {
                ModoInterrupcion::Linea => 1,
                _ => match aparato.capacidad_interrupciones(modo) {
                    Ok(n) => n,
                    Err(e) => {
                        fallos.push(format!("{}: {} ({:?})", nombre(modo), e.nombre(), e));
                        continue;
                    }
                },
            };
            let cuantos = hay.min(quiere);
            if cuantos < minimo {
                fallos.push(format!("{}: tiene {} vectores y hacen falta {}", nombre(modo), hay, minimo));
                continue;
            }
            match Vectores::de_modo(aparato, avisos, primero, cuantos, minimo, modo) {
                Ok(v) => return Ok(v),
                Err(f) => fallos.push(format!("{}: {}", nombre(modo), f)),
            }
        }
        Err(Fallo::nuevo(Causa::NoSoportado, format!("ningún modo de interrupción sirve: {}", fallos.join("; "))))
    }

    fn de_modo(aparato: &Aparato, avisos: &Avisos, primero: u32, cuantos: u32, minimo: u32, modo: ModoInterrupcion) -> Result<Vectores, Fallo> {
        let mut vectores = Vec::new();
        for n in 0..cuantos {
            let paso = aparato.interrupcion(modo, n).con(&format!("AparatoInterrupcion({})", n)).and_then(|irq| {
                avisos.vincular(primero.saturating_add(n), &irq)?;
                Ok(irq)
            });
            match paso {
                Ok(irq) => vectores.push(irq),
                // Con los que hay alcanza.
                Err(_) if n >= minimo => break,
                Err(f) => return Err(f),
            }
        }
        Ok(Vectores { modo, vectores })
    }

    pub fn cantidad(&self) -> u32 {
        self.vectores.len() as u32
    }

    pub fn modo(&self) -> ModoInterrupcion {
        self.modo
    }

    pub fn nombre(&self) -> &'static str {
        nombre(self.modo)
    }

    /// `true` si es una línea compartida: hay que apagar la causa en el aparato
    /// antes de confirmar, y un disparo puede no ser suyo.
    pub fn es_linea(&self) -> bool {
        self.modo == ModoInterrupcion::Linea
    }

    /// Vuelve a habilitar el vector `n`, ya atendido.
    pub fn confirmar(&self, n: u32) -> Result<(), Fallo> {
        match self.vectores.get(n as usize) {
            Some(irq) => irq.confirmar().con("InterrupcionConfirmar"),
            None => Err(Fallo::nuevo(Causa::Argumento, format!("no hay un vector {}", n))),
        }
    }

    pub fn vector(&self, n: u32) -> Option<&Interrupcion> {
        self.vectores.get(n as usize)
    }
}
