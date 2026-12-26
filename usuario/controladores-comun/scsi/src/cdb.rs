//! Órdenes de todo aparato SCSI (SPC) y de los de bloques (SBC), y el paso de
//! órdenes ATA (SAT).

use core::ops::Deref;

use controlador::familias::almacenamiento::{ProtocoloAta, RegistrosAta, Sentido};

/// Una orden armada, de 6 a 32 bytes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Cdb {
    bytes: [u8; 32],
    largo: u8,
}

impl Cdb {
    /// Una de `N` bytes en cero con su código.
    pub(crate) const fn de<const N: usize>(codigo: u8) -> Cdb {
        assert!(N >= 6 && N <= 32);
        let mut bytes = [0; 32];
        bytes[0] = codigo;
        Cdb { bytes, largo: N as u8 }
    }

    pub(crate) const fn con(mut self, d: usize, valor: u8) -> Cdb {
        assert!(d < self.largo as usize);
        self.bytes[d] = valor;
        self
    }

    pub(crate) fn con16(self, d: usize, valor: u16) -> Cdb {
        self.con_bytes(d, &valor.to_be_bytes())
    }

    pub(crate) fn con24(self, d: usize, valor: u32) -> Cdb {
        self.con_bytes(d, &valor.to_be_bytes()[1..])
    }

    pub(crate) fn con32(self, d: usize, valor: u32) -> Cdb {
        self.con_bytes(d, &valor.to_be_bytes())
    }

    pub(crate) fn con64(self, d: usize, valor: u64) -> Cdb {
        self.con_bytes(d, &valor.to_be_bytes())
    }

    fn con_bytes(mut self, d: usize, valor: &[u8]) -> Cdb {
        self.bytes[..usize::from(self.largo)][d..d + valor.len()].copy_from_slice(valor);
        self
    }
}

impl Deref for Cdb {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.bytes[..usize::from(self.largo)]
    }
}

impl core::fmt::Debug for Cdb {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{:02x?}", &**self)
    }
}

// --- SPC: todo aparato ---

pub fn prueba_lista() -> Cdb {
    Cdb::de::<6>(0x00)
}

/// `descriptor`: pide el formato de sentido por descriptores.
pub fn pedir_sentido(descriptor: bool, largo: u8) -> Cdb {
    Cdb::de::<6>(0x03).con(1, u8::from(descriptor)).con(4, largo)
}

pub fn inquiry(largo: u16) -> Cdb {
    Cdb::de::<6>(0x12).con16(3, largo)
}

/// Una página de datos vitales del producto (VPD).
pub fn inquiry_vpd(pagina: u8, largo: u16) -> Cdb {
    Cdb::de::<6>(0x12).con(1, 1).con(2, pagina).con16(3, largo)
}

/// Qué valores de una página de modo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Valores {
    Actuales = 0,
    Cambiables = 1,
    Fabrica = 2,
    Guardados = 3,
}

pub fn modo6(pagina: u8, subpagina: u8, valores: Valores, sin_descriptores: bool, largo: u8) -> Cdb {
    Cdb::de::<6>(0x1a)
        .con(1, u8::from(sin_descriptores) << 3)
        .con(2, (valores as u8) << 6 | pagina & 0x3f)
        .con(3, subpagina)
        .con(4, largo)
}

pub fn modo10(pagina: u8, subpagina: u8, valores: Valores, sin_descriptores: bool, largo: u16) -> Cdb {
    Cdb::de::<10>(0x5a)
        .con(1, u8::from(sin_descriptores) << 3)
        .con(2, (valores as u8) << 6 | pagina & 0x3f)
        .con(3, subpagina)
        .con16(7, largo)
}

/// `guardar`: que sobreviva a un corte de energía.
pub fn fijar_modo6(guardar: bool, largo: u8) -> Cdb {
    Cdb::de::<6>(0x15).con(1, 0x10 | u8::from(guardar)).con(4, largo)
}

pub fn fijar_modo10(guardar: bool, largo: u16) -> Cdb {
    Cdb::de::<10>(0x55).con(1, 0x10 | u8::from(guardar)).con16(7, largo)
}

/// Una página de registros, con sus valores acumulados.
pub fn registros(pagina: u8, subpagina: u8, largo: u16) -> Cdb {
    Cdb::de::<10>(0x4d).con(2, 0x40 | pagina & 0x3f).con(3, subpagina).con16(7, largo)
}

pub fn listar_luns(largo: u32) -> Cdb {
    Cdb::de::<12>(0xa0).con32(6, largo)
}

/// Si admite la orden `codigo` (con su acción de servicio, si tiene).
pub fn admite_orden(codigo: u8, accion: Option<u16>, largo: u32) -> Cdb {
    Cdb::de::<12>(0xa3)
        .con(1, 0x0c)
        .con(2, if accion.is_some() { 2 } else { 1 })
        .con(3, codigo)
        .con16(4, accion.unwrap_or(0))
        .con32(6, largo)
}

/// Firmware por partes (WRITE BUFFER); `modo`: 0x07 guarda y activa, 0x0e guarda
/// para activar después con 0x0f.
pub fn escribir_bufer(modo: u8, bufer: u8, lugar: u32, largo: u32) -> Cdb {
    Cdb::de::<10>(0x3b).con(1, modo & 0x1f).con(2, bufer).con24(3, lugar).con24(6, largo)
}

// --- SBC: discos ---

pub fn capacidad10() -> Cdb {
    Cdb::de::<10>(0x25)
}

pub fn capacidad16(largo: u32) -> Cdb {
    Cdb::de::<16>(0x9e).con(1, 0x10).con32(10, largo)
}

/// La forma más corta en que caben la dirección y la cuenta; `larga` obliga a la
/// de 16 bytes (un disco con protección o de más de 2^32 sectores).
pub fn leer(lba: u64, sectores: u32, fua: bool, larga: bool) -> Cdb {
    mover([0x28, 0xa8, 0x88], lba, sectores, fua, larga)
}

pub fn escribir(lba: u64, sectores: u32, fua: bool, larga: bool) -> Cdb {
    mover([0x2a, 0xaa, 0x8a], lba, sectores, fua, larga)
}

fn mover(codigos: [u8; 3], lba: u64, sectores: u32, fua: bool, larga: bool) -> Cdb {
    let opciones = u8::from(fua) << 3;
    match (u32::try_from(lba), u16::try_from(sectores)) {
        (Ok(lba), Ok(n)) if !larga => Cdb::de::<10>(codigos[0]).con(1, opciones).con32(2, lba).con16(7, n),
        (Ok(lba), Err(_)) if !larga => Cdb::de::<12>(codigos[1]).con(1, opciones).con32(2, lba).con32(6, sectores),
        _ => Cdb::de::<16>(codigos[2]).con(1, opciones).con64(2, lba).con32(10, sectores),
    }
}

/// Toda la caché al medio.
pub fn vaciar() -> Cdb {
    Cdb::de::<10>(0x35)
}

/// Descarta los rangos de su lista de parámetros (`datos::lista_descarte`).
pub fn descartar(largo: u16) -> Cdb {
    Cdb::de::<10>(0x42).con16(7, largo)
}

/// Repite un sector; con `liberar`, puede soltar los bloques si es de ceros.
pub fn repetir10(lba: u32, sectores: u16, liberar: bool) -> Cdb {
    Cdb::de::<10>(0x41).con(1, u8::from(liberar) << 3).con32(2, lba).con16(7, sectores)
}

pub fn repetir16(lba: u64, sectores: u32, liberar: bool) -> Cdb {
    Cdb::de::<16>(0x93).con(1, u8::from(liberar) << 3).con64(2, lba).con32(10, sectores)
}

/// Arranca o detiene el motor; `medio`: además carga o expulsa.
pub fn arrancar(encender: bool, medio: bool) -> Cdb {
    Cdb::de::<6>(0x1b).con(4, u8::from(medio) << 1 | u8::from(encender))
}

/// Condición de energía: 1 activa, 2 reposo, 3 espera.
pub fn energia(condicion: u8) -> Cdb {
    Cdb::de::<6>(0x1b).con(4, condicion << 4)
}

pub fn bloquear_medio(bloquear: bool) -> Cdb {
    Cdb::de::<6>(0x1e).con(4, u8::from(bloquear))
}

// --- SAT: órdenes ATA por dentro ---

/// ATA PASS-THROUGH (16). Pide de vuelta los registros (`CK_COND`), que llegan en
/// los datos de sentido aunque termine bien (`Sentido::registros_ata`). El largo
/// va en `cuenta`, en sectores de 512 bytes.
pub fn ata16(r: &RegistrosAta, protocolo: ProtocoloAta, sentido: Sentido, extendida: bool) -> Cdb {
    let alta = |v: u16| if extendida { (v >> 8) as u8 } else { 0 };
    let lba = r.lba.to_le_bytes();
    let alto = |n: usize| if extendida { lba[n] } else { 0 };
    Cdb::de::<16>(0x85)
        .con(1, protocolo_ata(protocolo, sentido) << 1 | u8::from(extendida))
        .con(2, opciones_ata(sentido))
        .con(3, alta(r.caracteristicas))
        .con(4, r.caracteristicas as u8)
        .con(5, alta(r.cuenta))
        .con(6, r.cuenta as u8)
        .con(7, alto(3))
        .con(8, lba[0])
        .con(9, alto(4))
        .con(10, lba[1])
        .con(11, alto(5))
        .con(12, lba[2])
        .con(13, r.aparato)
        .con(14, r.orden)
}

/// ATA PASS-THROUGH (12), para puentes que no conocen la de 16. En una óptica
/// ese código es BLANK: no se le manda.
pub fn ata12(r: &RegistrosAta, protocolo: ProtocoloAta, sentido: Sentido) -> Cdb {
    let lba = r.lba.to_le_bytes();
    Cdb::de::<12>(0xa1)
        .con(1, protocolo_ata(protocolo, sentido) << 1)
        .con(2, opciones_ata(sentido))
        .con(3, r.caracteristicas as u8)
        .con(4, r.cuenta as u8)
        .con(5, lba[0])
        .con(6, lba[1])
        .con(7, lba[2])
        .con(8, r.aparato)
        .con(9, r.orden)
}

fn protocolo_ata(protocolo: ProtocoloAta, sentido: Sentido) -> u8 {
    match (protocolo, sentido) {
        (ProtocoloAta::SinDatos, _) => 3,
        (ProtocoloAta::Pio, Sentido::AlAparato) => 5,
        (ProtocoloAta::Pio, _) => 4,
        (ProtocoloAta::Dma, _) => 6,
    }
}

fn opciones_ata(sentido: Sentido) -> u8 {
    const CK_COND: u8 = 1 << 5;
    const DEL_APARATO: u8 = 1 << 3;
    const EN_BLOQUES: u8 = 1 << 2;
    const LARGO_EN_CUENTA: u8 = 2;
    match sentido {
        Sentido::Ninguno => CK_COND,
        Sentido::DelAparato => CK_COND | DEL_APARATO | EN_BLOQUES | LARGO_EN_CUENTA,
        Sentido::AlAparato => CK_COND | EN_BLOQUES | LARGO_EN_CUENTA,
    }
}
