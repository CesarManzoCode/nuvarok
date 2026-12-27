//! Lo que pone cada módulo: los PLL, los PHY y los niveles eléctricos de sus
//! puertos. Lo que una plataforma no sabe cambiar lo dice, y el resto del
//! controlador no toca el reloj de ese puerto.

use alloc::format;

use controlador::fallo::Fallo;
use pantalla::enlace::{Ajuste, Limites};

use crate::mmio::Mmio;

/// Lo que hay en un puerto USB-C o Thunderbolt.
#[derive(Clone, Copy, Debug)]
pub struct UsbC {
    pub hay: bool,
    /// Por un túnel de Thunderbolt: el canal AUX va por él.
    pub tbt: bool,
}

pub trait Plataforma: Send {
    /// En un puerto USB-C o Thunderbolt: mira qué hay enchufado y toma o suelta
    /// su PHY (con `en_uso` no lo suelta). `None` si el puerto no es de esos.
    fn usb_c(&mut self, m: &Mmio, puerto: u8, en_uso: bool) -> Option<Result<UsbC, Fallo>> {
        let _ = (m, puerto, en_uso);
        None
    }

    /// El puerto lleva el panel de la máquina (eDP).
    fn panel(&mut self, puerto: u8) {
        let _ = puerto;
    }

    /// Si en `puerto` se sabe programar un reloj y los niveles de la señal:
    /// sin eso, un puerto solo puede seguir con el reloj que ya tiene.
    fn cambia_reloj(&self, puerto: u8) -> bool;

    /// Deja andando y conectado a `puerto` el reloj de una señal TMDS de `khz`.
    fn reloj_tmds(&mut self, m: &Mmio, puerto: u8, khz: u32) -> Result<(), Fallo> {
        let _ = (m, khz);
        Err(sin_reloj(puerto))
    }

    /// Los niveles eléctricos para TMDS de `khz`.
    fn niveles_tmds(&mut self, m: &Mmio, puerto: u8, khz: u32) -> Result<(), Fallo> {
        let _ = (m, khz);
        Err(sin_reloj(puerto))
    }

    /// El reloj de un enlace DisplayPort de `simbolo_khz` por carril.
    fn reloj_dp(&mut self, m: &Mmio, puerto: u8, simbolo_khz: u32) -> Result<(), Fallo> {
        let _ = (m, simbolo_khz);
        Err(sin_reloj(puerto))
    }

    /// Voltaje y preénfasis pedidos por el monitor, un ajuste por carril.
    fn niveles_dp(&mut self, m: &Mmio, puerto: u8, simbolo_khz: u32, ajustes: &[Ajuste]) -> Result<(), Fallo> {
        let _ = (m, simbolo_khz, ajustes);
        Err(sin_reloj(puerto))
    }

    /// La entrada de la tabla de niveles que elige `DDI_BUF_CTL` para esos
    /// ajustes. Solo la usan los chips con tabla (Skylake a Comet Lake).
    fn entrada_ddi(&self, ajustes: &[Ajuste]) -> u32 {
        let _ = ajustes;
        0
    }

    /// Hasta dónde llega la gráfica en DisplayPort.
    /// Las velocidades 128b/132b (DisplayPort 2) que alcanza el puerto, en
    /// unidades de 10 kbit/s. Con una de ellas, `niveles_dp` recibe en el
    /// voltaje de cada ajuste el preajuste del emisor (0 a 15).
    fn velocidades_uhbr(&self, _puerto: u8) -> &'static [u32] {
        &[]
    }

    fn limites_dp(&self, puerto: u8) -> Limites {
        let _ = puerto;
        Limites { carriles: 4, simbolo_khz: 270_000, voltaje: 2, preenfasis: 2, patron3: false, patron4: false }
    }

    /// Los carriles que se usan quedan alimentados.
    fn alimentar_carriles(&mut self, m: &Mmio, puerto: u8, carriles: u8, girados: bool) -> Result<(), Fallo> {
        let _ = (m, puerto, carriles, girados);
        Ok(())
    }

    /// Suelta el reloj del puerto, ya apagado.
    fn soltar_reloj(&mut self, m: &Mmio, puerto: u8) {
        let _ = (m, puerto);
    }
}

/// La de un chip cuyos PLL y PHY no se saben programar: todo puerto se queda
/// con el reloj que dejó el firmware.
pub struct RelojFijo;

impl Plataforma for RelojFijo {
    fn cambia_reloj(&self, _puerto: u8) -> bool {
        false
    }
}

pub fn sin_reloj(puerto: u8) -> Fallo {
    Fallo::no_soportado(&format!(
        "cambiar el reloj del puerto {} (su PLL y su PHY no se saben programar: queda el que dejó el firmware)",
        (b'A' + puerto.min(25)) as char
    ))
}

/// El lugar en las tablas de niveles de un par (voltaje, preénfasis) de
/// DisplayPort: (0,0..3), (1,0..2), (2,0..1), (3,0).
pub fn indice_nivel(a: Ajuste) -> usize {
    let (v, p) = (usize::from(a.voltaje.min(3)), usize::from(a.preenfasis));
    let base = [0usize, 4, 7, 9][v];
    base + p.min(3 - v)
}
