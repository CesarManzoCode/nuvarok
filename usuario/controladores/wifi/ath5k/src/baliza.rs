//! La baliza del punto de acceso: el equipo la arma en cada aviso previo al
//! TBTT y la da a la cola de balizas.

use controlador::Fallo;
use controlador::pci::{Coherente, Dma, publicar};

use atheros_hal::baliza::Armado;

use crate::chip::{Chip, Gen};
use crate::desc::{self, PedidoTx, Proteccion, TipoTrama};
use crate::pcu::CODIGOS;
use crate::qcu::COLA_BALIZA;

const PAGINA: usize = 4096;
const DATOS: usize = 64;
/// Balizas seguidas sin salir que se toman por un chip atascado.
const ATASCO: u32 = 10;

pub struct Balizas {
    memoria: Coherente,
    pub armado: Armado,
    seguidas: u32,
    /// Las que no se pudieron mandar.
    pub perdidas: u64,
}

/// Lo que pasó al preparar la baliza de un TBTT.
#[derive(Default)]
pub struct Mandada {
    /// Detrás salen las tramas de grupo.
    pub dtim: bool,
    /// La cuenta del cambio de canal llegó a cero.
    pub cambiar: bool,
    pub atascada: bool,
}

impl Balizas {
    pub fn nuevas(dma: &Dma) -> Result<Balizas, Fallo> {
        Ok(Balizas { memoria: dma.coherente(PAGINA)?, armado: Armado::default(), seguidas: 0, perdidas: 0 })
    }

    pub fn mandar(&mut self, chip: &mut Chip, grupos: bool) -> Mandada {
        // La anterior no salió: esta se salta.
        if chip.cola_pendientes(COLA_BALIZA) != 0 {
            self.seguidas = self.seguidas.saturating_add(1);
            self.perdidas = self.perdidas.wrapping_add(1);
            return Mandada { atascada: self.seguidas > ATASCO, ..Mandada::default() };
        }
        self.seguidas = 0;
        let Some(lista) = self.armado.siguiente(grupos) else { return Mandada::default() };
        let t = &lista.trama;
        let fin = Mandada { dtim: lista.dtim, cambiar: lista.cambiar, atascada: false };
        if t.len() > PAGINA - DATOS {
            return fin;
        }
        if chip.parar_cola(COLA_BALIZA).is_err() {
            self.perdidas = self.perdidas.wrapping_add(1);
            return fin;
        }
        // La más lenta de la banda: 1 Mbit/s o, en 5 GHz, 6.
        let lenta = if chip.banda_base.canal >= 4000 || chip.ver == Gen::Ar5210 { 4 } else { 0 };
        let mut tasas = [(0, 0); 4];
        tasas[0] = (CODIGOS[lenta], 1);
        let control = desc::preparar_tx(
            chip.ver,
            &PedidoTx {
                largo_aire: t.len() as u32 + 4,
                largo_buffer: (t.len() as u32).next_multiple_of(4),
                largo_cabecera: 24,
                tipo: TipoTrama::Baliza,
                tasas,
                llave: None,
                antena: chip.banda_base.antena_tx,
                sin_acuse: true,
                proteccion: Proteccion::Ninguna,
            },
        );
        self.memoria.poner_cero(DATOS, PAGINA - DATOS);
        self.memoria.copiar_a(DATOS, t);
        self.memoria.escribir::<u32>(0, 0);
        self.memoria.escribir::<u32>(4, self.memoria.bus() as u32 + DATOS as u32);
        for (k, w) in control.iter().enumerate() {
            self.memoria.escribir::<u32>(8 + 4 * k, *w);
        }
        publicar();
        if chip.arrancar_cola(COLA_BALIZA, self.memoria.bus() as u32).is_err() {
            self.perdidas = self.perdidas.wrapping_add(1);
        }
        fin
    }
}
