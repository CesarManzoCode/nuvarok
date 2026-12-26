//! Lo que hay que hacer distinto con ciertos controladores xHCI: qué, en
//! cuáles y por qué. Un controlador que no está en la tabla sigue la norma.
//!
//! Lo que se puede leer del propio chip (`HCCPARAMS1`, sus protocolos) no va
//! aquí. Las causas y de dónde salen, en I-065.

use alloc::vec::Vec;

/// Qué se hace distinto.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rareza {
    /// Sus MSI y MSI-X no llegan: se usa la línea INTx.
    SinMensajes,
    /// Las corrientes de bulk no funcionan aunque las anuncia.
    SinCorrientes,
    /// Solo llega a tantos bits de dirección, anuncie lo que anuncie.
    BitsDma(u32),
    /// Lee TRB más allá del final del anillo: la última página de la memoria
    /// DMA queda sin usar, para que no se salga de lo que la IOMMU deja ver.
    LeeDeMas,
    /// Admite U1 y U2. Sin esto no se encienden: hay chips que los anuncian y
    /// pierden el enlace.
    AhorroUsb3,
    /// Al volver de dormir no conserva su estado aunque sus registros digan que sí.
    PierdeAlDormir,
    /// Conserva la mitad alta de las direcciones que le puso el firmware: antes
    /// de reiniciarlo se le borran.
    BorrarDirecciones,
    /// Desde alta velocidad, un intervalo de exponente 7 o más se baja a 6.
    IntervaloHasta6,
    /// Un punto periódico de exponente 9 o más se baja a 8.
    IntervaloHasta8,
    /// Pierde eventos con `BEI`: cada paquete isócrono interrumpe.
    SinBei,
    /// No admite más puntos abiertos que estos.
    MaxPuntos(usize),
    /// Comparte los puertos con un EHCI y arranca sin ellos.
    RepartoIntel,
    /// Tras `HCRST` no se le puede leer ningún registro durante 1 ms.
    PausaTrasReinicio,
    /// Hay que corregirle el control de flujo por su espacio de configuración.
    FlujoAsmedia,
    /// Puede llegar sin firmware y hay que dárselo.
    FirmwareRenesas,
    /// `Reset Device` no le sirve: el aparato necesita otra ranura.
    SinReiniciarAparato,
    /// En un anillo isócrono, el TRB de enlace lleva el bit de encadenar.
    EnlaceEncadenado,
}

use Rareza::*;

struct Fila {
    fabricante: u16,
    /// Vacío = todos los del fabricante.
    aparatos: &'static [u16],
    que: &'static [Rareza],
    causa: &'static str,
}

const fn fila(fabricante: u16, aparatos: &'static [u16], que: &'static [Rareza], causa: &'static str) -> Fila {
    Fila { fabricante, aparatos, que, causa }
}

const TABLA: &[Fila] = &[
    // Intel.
    fila(0x8086, &[], &[AhorroUsb3, SinBei, PausaTrasReinicio], "Intel: pierde el evento de un TRB con BEI, y un acceso en el primer milisegundo tras HCRST lo cuelga"),
    fila(0x8086, &[0x1e31], &[MaxPuntos(64)], "Panther Point: 64 puntos activos como mucho"),
    fila(
        0x8086,
        &[0x1e31, 0x8c31, 0x9c31, 0x9cb1, 0x8cb1, 0x8d31],
        &[RepartoIntel],
        "Panther Point, Lynx Point y Wildcat Point: los puertos arrancan conectados al EHCI",
    ),
    // AMD.
    fila(0x1002, &[0x7316], &[IntervaloHasta8], "AMD: los puntos periódicos de intervalo largo dejan de atenderse"),
    fila(
        0x1022,
        &[0x13ed, 0x13ee, 0x148c, 0x15d4, 0x15d5, 0x15e0, 0x15e1, 0x15e5],
        &[IntervaloHasta8],
        "AMD Ariel, Starship, Raven y Picasso: los puntos periódicos de intervalo largo dejan de atenderse",
    ),
    fila(0x1022, &[0x15e5], &[PierdeAlDormir], "AMD 15e5: no conserva su estado al dormir"),
    // ASMedia.
    fila(0x1b21, &[0x1042], &[SinCorrientes], "ASM1042: sus corrientes no andan"),
    fila(0x1b21, &[0x1142], &[FlujoAsmedia], "ASM1042A: el control de flujo de fábrica pierde datos"),
    fila(0x1b21, &[0x1142, 0x1242, 0x2142, 0x3242], &[BitsDma(32)], "ASMedia: anuncia 64 bits de dirección y falla con ellos"),
    fila(0x1b21, &[0x3042], &[PierdeAlDormir], "ASM3042: no conserva su estado al dormir"),
    // Renesas.
    fila(
        0x1912,
        &[0x0014, 0x0015],
        &[FirmwareRenesas, BorrarDirecciones],
        "uPD720201 y uPD720202: sin memoria propia llegan sin firmware, y recuerdan la mitad alta de las direcciones de antes",
    ),
    fila(0x1912, &[0x0015], &[PierdeAlDormir], "uPD720202: no conserva su estado al dormir"),
    // NEC.
    fila(0x1033, &[], &[EnlaceEncadenado], "NEC: un anillo isócrono se para en un enlace sin encadenar"),
    // Fresco Logic.
    fila(0x1b73, &[0x1000, 0x1400], &[SinMensajes], "FL1000 y FL1400: sus MSI no funcionan (lo confirma el fabricante)"),
    fila(0x1b73, &[0x1000, 0x1009], &[SinCorrientes], "FL1000 y FL1009: sus corrientes no andan"),
    // Etron.
    fila(
        0x1b6f,
        &[0x7023, 0x7052],
        &[SinCorrientes, PierdeAlDormir, SinReiniciarAparato],
        "EJ168 y EJ188: corrientes rotas, no conservan su estado al dormir y el aparato no contesta tras Reset Device",
    ),
    // VIA.
    fila(0x1106, &[], &[PierdeAlDormir], "VIA: no conserva su estado al dormir"),
    fila(0x1106, &[0x3432], &[SinCorrientes], "VL800: sus corrientes no andan"),
    fila(0x1106, &[0x3483], &[BitsDma(36), LeeDeMas, AhorroUsb3], "VL805: usa 36 bits de dirección y lee más allá del final del anillo"),
    // Texas Instruments.
    fila(0x104c, &[0x8241], &[IntervaloHasta6], "TUSB73x0: no atiende los intervalos largos desde alta velocidad"),
    // Phytium y Zhaoxin.
    fila(0x1db7, &[0xdc27], &[PierdeAlDormir], "Phytium: no conserva su estado al dormir"),
    fila(0x1d17, &[], &[AhorroUsb3], "Zhaoxin: U1 y U2 comprobados"),
    fila(0x1d17, &[0x9202], &[PierdeAlDormir, LeeDeMas], "Zhaoxin 9202: no conserva su estado al dormir y lee más allá del final del anillo"),
    fila(0x1d17, &[0x9203], &[LeeDeMas], "Zhaoxin 9203: lee más allá del final del anillo"),
];

/// Las de un controlador, con su causa.
#[derive(Default)]
pub struct Rarezas {
    que: Vec<Rareza>,
    pub causas: Vec<&'static str>,
}

impl Rarezas {
    pub fn de(fabricante: u16, aparato: u16, version: u16) -> Rarezas {
        let mut r = Rarezas::default();
        for f in TABLA.iter().filter(|f| f.fabricante == fabricante && (f.aparatos.is_empty() || f.aparatos.contains(&aparato))) {
            r.que.extend_from_slice(f.que);
            r.causas.push(f.causa);
        }
        // Todos los de xHCI 0.95, y los AMD de 0.96.
        if version <= 0x95 || (version == 0x96 && fabricante == 0x1022) {
            r.que.push(EnlaceEncadenado);
            r.causas.push("xHCI 0.95 y 0.96: un anillo isócrono se para en un enlace sin encadenar");
        }
        r
    }

    pub fn tiene(&self, que: Rareza) -> bool {
        self.que.contains(&que)
    }

    /// Bits de dirección que usa de verdad, de los que anuncia.
    pub fn bits_dma(&self, anunciados: u32) -> u32 {
        self.que.iter().filter_map(|r| if let BitsDma(n) = r { Some(*n) } else { None }).fold(anunciados, u32::min)
    }

    pub fn max_puntos(&self) -> usize {
        self.que.iter().filter_map(|r| if let MaxPuntos(n) = r { Some(*n) } else { None }).min().unwrap_or(usize::MAX)
    }

    /// El exponente de intervalo que se le pone, de un punto periódico.
    pub fn intervalo(&self, exponente: u32, alta_o_mas: bool) -> u32 {
        if alta_o_mas && exponente >= 7 && self.tiene(IntervaloHasta6) {
            6
        } else if exponente >= 9 && self.tiene(IntervaloHasta8) {
            8
        } else {
            exponente
        }
    }
}
