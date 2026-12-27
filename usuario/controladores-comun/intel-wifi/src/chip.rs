//! Qué cambia entre una generación y otra en el camino hasta el firmware.

/// La generación del MAC, de vieja a nueva: se comparan con `<`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Familia {
    /// Todas las de firmware DVM: 5000, 6000, 1000, 2000 y sus variantes.
    Dvm,
    S7000,
    S8000,
    S9000,
    /// AX200 y AX201.
    S22000,
    /// AX210, AX211 y AX411.
    Ax210,
    /// BE200, BE201 y BE202.
    Bz,
    Sc,
}

/// Lo que el transporte necesita saber de un chip.
#[derive(Clone, Copy, Debug)]
pub struct Mac {
    pub familia: Familia,
    /// Está dentro del procesador (CNVi) y no en una tarjeta.
    pub integrado: bool,
    /// Colas de envío del planificador (solo primera generación).
    pub colas: usize,
    /// Los índices de las colas se pueden escribir con el chip dormido.
    pub sombra: bool,
    /// Tiene el bloque de energía APMG.
    pub apmg: bool,
    /// Hay que programar su PLL antes de encenderlo.
    pub pll: bool,
    /// Hay que tenerlo despierto mientras haya una orden sin contestar.
    pub despierto_con_orden: bool,
    /// Arreglo del cristal de bajo consumo del 7260 al apagar.
    pub cristal_lp: bool,
    /// Arreglo del agrupamiento de interrupciones del 7260 y el 3160.
    pub modo_agrupar: bool,
    /// Espera extra al encender (AX200).
    pub bisr: bool,
    /// Tiene memoria del equipo para el firmware (IMR).
    pub imr: bool,
    /// La extensión de cadenas del planificador falla: se apaga.
    pub sin_cadena_extendida: bool,
    /// Buffers de recepción; potencia de 2.
    pub buffers: usize,
}

impl Mac {
    /// Los valores corrientes de una generación; cada módulo cambia lo propio.
    pub const fn de(familia: Familia) -> Mac {
        let viejo = matches!(familia, Familia::Dvm | Familia::S7000);
        Mac {
            familia,
            integrado: false,
            colas: match familia {
                Familia::Dvm => 20,
                _ => 31,
            },
            sombra: !matches!(familia, Familia::Dvm),
            apmg: viejo,
            pll: false,
            despierto_con_orden: matches!(familia, Familia::S7000),
            cristal_lp: false,
            modo_agrupar: false,
            bisr: false,
            imr: false,
            sin_cadena_extendida: matches!(familia, Familia::Dvm),
            buffers: match familia {
                Familia::Dvm | Familia::S7000 | Familia::S8000 => 256,
                Familia::S9000 => 512,
                Familia::S22000 | Familia::Ax210 => 2048,
                Familia::Bz | Familia::Sc => 4096,
            },
        }
    }

    /// Segunda generación: el firmware se carga solo desde un contexto de
    /// arranque y las colas se piden con una orden.
    pub fn gen2(&self) -> bool {
        self.familia >= Familia::S22000
    }

    /// Recibe por el RFH, con buffers numerados.
    pub fn rfh(&self) -> bool {
        self.familia >= Familia::S9000
    }

    /// Lo que se le suma a un periférico del UMAC desde AX210.
    pub fn umac(&self) -> u32 {
        if self.familia >= Familia::Ax210 { 0x30_0000 } else { 0 }
    }

    /// Entradas del anillo de órdenes.
    pub fn ordenes(&self) -> usize {
        if self.familia >= Familia::Ax210 { 128 } else { 32 }
    }
}
