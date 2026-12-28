//! Reinicio de un motor colgado. Cada generación lo hace distinto:
//!
//! | Generación | Cómo |
//! |---|---|
//! | G45 | `I965_GDRST`, en la configuración PCI (video y después dibujo) |
//! | Ironlake | `ILK_GDSR`, en los registros espejo de la MCHBAR |
//! | 6 y 7 | `GEN6_GDRST`, el dominio del motor |
//! | 8 | lo mismo, después de pedirle al motor que se deje reiniciar |
//!
//! El i965 original no se reinicia: su reinicio se lleva también la pantalla.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Aparato;
use controlador::{Fallo, espera};

use super::energia::{poner, quitar};
use super::ordenes::Clase;
use super::{Motores, RING_CABEZA, RING_COLA, RING_COMIENZO, RING_CONTROL};
use crate::chip::Plataforma;
use crate::mmio::Mmio;

const GDRST: usize = 0x941c;
const DOMINIO_DIBUJO: u32 = 1 << 1;
const DOMINIO_VIDEO: u32 = 1 << 2;
const DOMINIO_COPIAS: u32 = 1 << 3;
const RING_RESET_CTL: usize = 0xd0;
const PEDIR_REINICIO: u32 = 1;
const LISTO_PARA_REINICIO: u32 = 1 << 1;
const ILK_GDSR: usize = 0x1_2ca4;
const ILK_DIBUJO: u32 = 1 << 1;
const ILK_VIDEO: u32 = 3 << 1;
const ILK_REINICIAR: u32 = 1;
const PCI_GDRST: u32 = 0xc0;
const PCI_REINICIAR: u64 = 1;
const PCI_DIBUJO: u64 = 1 << 2;
const PCI_VIDEO: u64 = 3 << 2;
const VDECCLK_GATE_D: usize = 0x620c;
const RELOJ_VCP_FIJO: u32 = 1 << 4;
const RING_IPEHR: usize = 0x68;
const RING_INSTDONE: usize = 0x6c;
const RING_EIR: usize = 0xb0;
const RING_ESR: usize = 0xb8;

impl Motores {
    /// Lo que el motor dice de por qué está parado.
    pub(super) fn diagnostico(&self, regs: &Mmio, i: usize) -> String {
        let Some(m) = self.motores.get(i) else { return String::new() };
        let leer = |r: usize| regs.gt_leer(m.base + r);
        format!(
            "comienzo {:#010x}, cola {:#010x}, cabeza {:#010x}, control {:#010x}, IPEHR {:#010x}, INSTDONE {:#010x}, EIR {:#010x}, ESR {:#010x}",
            leer(RING_COMIENZO),
            leer(RING_COLA),
            leer(RING_CABEZA),
            leer(RING_CONTROL),
            leer(RING_IPEHR),
            leer(RING_INSTDONE),
            leer(RING_EIR),
            leer(RING_ESR)
        )
    }

    pub(super) fn reiniciar_hardware(&self, regs: &Mmio, clase: Clase, base: usize) -> Result<(), Fallo> {
        match self.chip.plataforma {
            Plataforma::I965 => Err(Fallo::no_soportado("reiniciar los motores del i965: se llevaría la pantalla")),
            Plataforma::G4x => Err(Fallo::no_soportado("reiniciar aquí: el G45 se reinicia por su configuración PCI")),
            Plataforma::Ironlake => {
                let dominios = if clase == Clase::Video { ILK_VIDEO } else { ILK_DIBUJO };
                regs.gt_escribir(ILK_GDSR, dominios | ILK_REINICIAR);
                let r = espera::bits("fin del reinicio", 5_000, ILK_REINICIAR, 0, || regs.gt_leer(ILK_GDSR)).map(|_| ());
                regs.gt_escribir(ILK_GDSR, 0);
                let _ = regs.gt_leer(ILK_GDSR);
                r
            }
            _ => {
                let gen8 = self.chip.generacion() >= 8;
                let pedido = if gen8 {
                    regs.gt_escribir(base + RING_RESET_CTL, poner(PEDIR_REINICIO));
                    // Si no contesta se reinicia igual: está colgado.
                    espera::bits("motor listo para reiniciarse", 700, LISTO_PARA_REINICIO, LISTO_PARA_REINICIO, || {
                        regs.gt_leer(base + RING_RESET_CTL)
                    })
                    .map(|_| ())
                } else {
                    Ok(())
                };
                let dominio = match clase {
                    Clase::Dibujo => DOMINIO_DIBUJO,
                    Clase::Copias => DOMINIO_COPIAS,
                    Clase::Video => DOMINIO_VIDEO,
                };
                self.energia.escribir(regs, GDRST, dominio);
                let r = espera::bits("fin del reinicio", 5_000, dominio, 0, || regs.gt_leer(GDRST)).map(|_| ());
                if gen8 {
                    regs.gt_escribir(base + RING_RESET_CTL, quitar(PEDIR_REINICIO));
                }
                espera::pausa_us(50);
                r.map_err(|f| match pedido {
                    Err(p) => Fallo::protocolo(format!("{}; además {}", f.texto, p.texto)),
                    Ok(()) => f,
                })
            }
        }
    }

    /// Lo que se hace con el motor `i` ya reiniciado: sus trabajos fallan, los
    /// contextos se rearman y vuelve a ponerse en marcha.
    fn reponer(&mut self, regs: &Mmio, i: usize) -> Result<(), Fallo> {
        let Some(clase) = self.motores.get(i).map(|m| m.clase) else { return Ok(()) };
        self.fallar(i, "el motor se colgó y se reinició");
        for c in self.contextos.values_mut() {
            c.tras_reinicio(clase);
        }
        if let Some(m) = self.motores.get_mut(i) {
            m.reinicios = m.reinicios.saturating_add(1);
        }
        let bases = self.bases();
        self.preparar_motor(regs, i)?;
        self.energia.activar(regs, &bases)
    }

    /// Reinicia el motor `i`. En G45 queda pendiente para `reiniciar_por_pci`.
    pub(super) fn reiniciar_motor(&mut self, regs: &Mmio, i: usize) -> Result<(), Fallo> {
        let Some((clase, base)) = self.motores.get(i).map(|m| (m.clase, m.base)) else { return Ok(()) };
        if self.chip.plataforma == Plataforma::G4x {
            self.fallar(i, "el motor se colgó");
            self.falta_reinicio_pci = true;
            return Ok(());
        }
        self.energia.tomar(regs)?;
        // Tras un cuelgue, RC6 de Ironlake se queda apagado.
        self.apagar_rc6_ilk(regs);
        self.rc6_ilk = None;
        let r = self.reiniciar_hardware(regs, clase, base).and_then(|()| self.reponer(regs, i));
        self.energia.dejar(regs);
        if r.is_err() {
            self.fallar(i, "el motor se colgó");
        }
        r
    }

    /// El reinicio de G45, por la configuración PCI, si quedó pendiente.
    pub fn reiniciar_por_pci(&mut self, regs: &Mmio, aparato: &Aparato) -> Result<(), Fallo> {
        if !self.falta_reinicio_pci {
            return Ok(());
        }
        let escribir = |v: u64| {
            aparato.config_escribir(PCI_GDRST, 1, v).map_err(|e| Fallo::sistema("AparatoConfigEscribir(GDRST)", e))
        };
        let esperar = || {
            espera::exigir("fin del reinicio", 50_000, || {
                aparato.config_leer(PCI_GDRST, 1).is_ok_and(|v| v & PCI_REINICIAR == 0)
            })
        };
        regs.gt_escribir(VDECCLK_GATE_D, regs.gt_leer(VDECCLK_GATE_D) | RELOJ_VCP_FIJO);
        let _ = regs.gt_leer(VDECCLK_GATE_D);
        let r = escribir(PCI_VIDEO | PCI_REINICIAR)
            .and_then(|()| esperar())
            .and_then(|()| escribir(PCI_DIBUJO | PCI_REINICIAR))
            .and_then(|()| esperar());
        escribir(0)?;
        regs.gt_escribir(VDECCLK_GATE_D, regs.gt_leer(VDECCLK_GATE_D) & !RELOJ_VCP_FIJO);
        let _ = regs.gt_leer(VDECCLK_GATE_D);
        r?;
        self.falta_reinicio_pci = false;
        for i in 0..self.motores.len() {
            self.reponer(regs, i)?;
        }
        Ok(())
    }

    /// Reinicia todos los motores por orden de quien usa la máquina.
    pub fn reiniciar(&mut self, regs: &Mmio) -> Result<Vec<String>, Fallo> {
        let mut hechos = Vec::new();
        for i in 0..self.motores.len() {
            self.reiniciar_motor(regs, i)?;
            hechos.push(format!("motor de {} reiniciado", self.motores.get(i).map_or("", |m| m.nombre)));
        }
        Ok(hechos)
    }
}
