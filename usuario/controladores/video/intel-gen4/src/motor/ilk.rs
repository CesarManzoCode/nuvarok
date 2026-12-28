//! El RC6 de Ironlake: la unidad de dibujo se apaga sola si tiene dónde
//! guardar su estado. Necesita una imagen de energía y haber pasado por un
//! contexto propio, que se ponen desde el anillo.

use controlador::{Fallo, espera};

use super::ordenes::{self, Clase};
use super::{BORRADOR, DEL_MODULO, MARCA, Motores, PLAZO_US, Pendiente};
use crate::memoria::{Bufers, PAGINA};
use crate::mmio::Mmio;

const PWRCTXA: usize = 0x2088;
const PWRCTX_ENCENDIDO: u32 = 1;
const RSTDBYCTL: usize = 0x1_11b8;
/// Salir del reposo y no volver a entrar.
const SIN_REPOSO: u32 = 1 << 23;
const ESTADO_DE_REPOSO: u32 = 7 << 20;

const MI_SUSPEND_FLUSH: u32 = 0x0b << 23;
const MI_SET_CONTEXT: u32 = 0x18 << 23;
const MI_FLUSH: u32 = 0x04 << 23;
/// En la GGTT, guardando y restaurando el estado extendido y sin cargar nada.
const CONTEXTO_NUEVO: u32 = 1 << 8 | 1 << 3 | 1 << 2 | 1;

/// Apagado de fábrica: en algunas máquinas el RC6 de Ironlake cuelga la gráfica.
const RC6_DE_FABRICA: bool = false;

impl Motores {
    /// Solo el Ironlake portátil.
    pub(super) fn abrir_rc6_ilk(&mut self, regs: &Mmio, bufers: &mut Bufers) -> Result<(), Fallo> {
        if !RC6_DE_FABRICA || self.chip.id != 0x0046 {
            return Ok(());
        }
        let (_, energia) = bufers.interno(regs, PAGINA)?;
        let (_, contexto) = bufers.interno(regs, PAGINA)?;
        self.rc6_ilk = Some((energia, contexto));
        self.encender_rc6_ilk(regs)
    }

    pub(super) fn encender_rc6_ilk(&mut self, regs: &Mmio) -> Result<(), Fallo> {
        let Some((energia, contexto)) = self.rc6_ilk else { return Ok(()) };
        let Some(i) = self.motores.iter().position(|m| m.clase == Clase::Dibujo) else { return Ok(()) };
        let ordenes_del_anillo = [
            MI_SUSPEND_FLUSH | 1,
            MI_SET_CONTEXT,
            contexto as u32 | CONTEXTO_NUEVO,
            MI_SUSPEND_FLUSH,
            ordenes::NADA,
            MI_FLUSH,
        ];
        self.en_el_anillo(regs, i, &ordenes_del_anillo)?;
        regs.gt_escribir(PWRCTXA, energia as u32 | PWRCTX_ENCENDIDO);
        regs.gt_escribir(RSTDBYCTL, regs.gt_leer(RSTDBYCTL) & !SIN_REPOSO);
        Ok(())
    }

    /// Despierta la gráfica y le quita la imagen: antes de dormir la máquina,
    /// de soltar la memoria o de reiniciar un motor.
    pub(super) fn apagar_rc6_ilk(&mut self, regs: &Mmio) {
        if self.rc6_ilk.is_none() || regs.gt_leer(PWRCTXA) == 0 {
            return;
        }
        regs.gt_escribir(RSTDBYCTL, regs.gt_leer(RSTDBYCTL) | SIN_REPOSO);
        let despierta = espera::bits("salida de RC6", 50_000, ESTADO_DE_REPOSO, 0, || regs.gt_leer(RSTDBYCTL));
        if let Err(f) = despierta {
            self.notas.push(alloc::format!("FALLO al apagar RC6: {}", f));
        }
        regs.gt_escribir(PWRCTXA, 0);
        let _ = regs.gt_leer(PWRCTXA);
        regs.gt_escribir(RSTDBYCTL, regs.gt_leer(RSTDBYCTL) & !SIN_REPOSO);
    }

    /// Manda órdenes que solo valen desde el anillo y las espera.
    fn en_el_anillo(&mut self, regs: &Mmio, i: usize, propias: &[u32]) -> Result<(), Fallo> {
        let Some((estado, anterior)) = self.motores.get(i).map(|m| (m.estado, m.ultima_marca)) else {
            return Ok(());
        };
        let marca = anterior.wrapping_add(1);
        let generacion = self.chip.generacion();
        let mut r = propias.to_vec();
        ordenes::marcar(&mut r, Clase::Dibujo, generacion, estado + BORRADOR as u64, estado + MARCA as u64, marca);
        let cola = self.enviar_anillo(regs, i, &r)?;
        let trabajo = self.siguiente_trabajo;
        self.siguiente_trabajo += 1;
        if let Some(m) = self.motores.get_mut(i) {
            m.ultima_marca = marca;
            m.avance = (0, 0, super::Instante::ahora());
            m.pendientes.push_back(Pendiente {
                trabajo,
                marca,
                contexto: DEL_MODULO,
                cola,
                enviado: super::Instante::ahora(),
            });
        }
        self.esperar(regs, trabajo, PLAZO_US)
    }
}
