//! Las tablas ACPI de la PC virtual: RSDP, XSDT, FADT, FACS, DSDT, MADT,
//! HPET y MCFG (ACPI 6.5, capítulo 5).

use alloc::vec::Vec;

use super::aml;
use super::hpet;
use super::mapa;

/// Qué describir además de lo fijo.
#[derive(Clone, Copy, Debug)]
pub struct Descripcion {
    pub procesadores: u32,
    pub pci: bool,
    pub ecam: bool,
}

const FABRICANTE: &[u8; 6] = b"NUVARK";
const MODELO: &[u8; 8] = b"NUVAVIRT";

fn suma(datos: &[u8]) -> u8 {
    0u8.wrapping_sub(datos.iter().fold(0u8, |s, b| s.wrapping_add(*b)))
}

fn tabla(firma: &[u8; 4], revision: u8, cuerpo: &[u8]) -> Vec<u8> {
    let largo = 36 + cuerpo.len();
    let mut t = Vec::with_capacity(largo);
    t.extend_from_slice(firma);
    t.extend_from_slice(&(largo as u32).to_le_bytes());
    t.push(revision);
    t.push(0);
    t.extend_from_slice(FABRICANTE);
    t.extend_from_slice(MODELO);
    t.extend_from_slice(&1u32.to_le_bytes());
    t.extend_from_slice(b"NVRK");
    t.extend_from_slice(&1u32.to_le_bytes());
    t.extend_from_slice(cuerpo);
    t[9] = suma(&t);
    t
}

/// Dirección genérica: puertos (1) o memoria (0).
fn gas(espacio: u8, ancho_bits: u8, acceso: u8, direccion: u64) -> [u8; 12] {
    let mut g = [0u8; 12];
    g[0] = espacio;
    g[1] = ancho_bits;
    g[3] = acceso;
    g[4..].copy_from_slice(&direccion.to_le_bytes());
    g
}

fn fadt(facs: u64, dsdt: u64) -> Vec<u8> {
    let mut t = alloc::vec![0u8; 276];
    let mut poner = |desplazamiento: usize, bytes: &[u8]| t[desplazamiento..desplazamiento + bytes.len()].copy_from_slice(bytes);
    poner(36, &(facs as u32).to_le_bytes());
    poner(40, &(dsdt as u32).to_le_bytes());
    poner(46, &u16::from(mapa::IRQ_SCI).to_le_bytes());
    poner(56, &u32::from(mapa::PM1_EVENTOS).to_le_bytes());
    poner(64, &u32::from(mapa::PM1_CONTROL).to_le_bytes());
    poner(76, &u32::from(mapa::PM_TEMPORIZADOR).to_le_bytes());
    poner(88, &[4, 2, 0, 4]);
    // Sin estados C2 ni C3.
    poner(96, &101u16.to_le_bytes());
    poner(98, &1001u16.to_le_bytes());
    poner(108, &[0x32]);
    // Aparatos heredados y controlador 8042.
    poner(109, &3u16.to_le_bytes());
    // WBINVD, sin botón de suspensión, temporizador de 32 bits y registro de
    // reinicio.
    poner(112, &((1u32) | (1 << 5) | (1 << 8) | (1 << 10)).to_le_bytes());
    poner(116, &gas(1, 8, 1, u64::from(mapa::CONTROL_REINICIO)));
    poner(128, &[0x06]);
    poner(131, &[5]);
    poner(132, &facs.to_le_bytes());
    poner(140, &dsdt.to_le_bytes());
    poner(148, &gas(1, 32, 2, u64::from(mapa::PM1_EVENTOS)));
    poner(172, &gas(1, 16, 2, u64::from(mapa::PM1_CONTROL)));
    poner(208, &gas(1, 32, 3, u64::from(mapa::PM_TEMPORIZADOR)));
    tabla(b"FACP", 6, &t[36..])
}

fn madt(procesadores: u32) -> Vec<u8> {
    let mut c = Vec::new();
    c.extend_from_slice(&(mapa::APIC_LOCAL as u32).to_le_bytes());
    // Hay un par de 8259.
    c.extend_from_slice(&1u32.to_le_bytes());
    for i in 0..procesadores {
        c.extend_from_slice(&[0, 8, i as u8, i as u8]);
        c.extend_from_slice(&1u32.to_le_bytes());
    }
    // IOAPIC, con el identificador que sigue a los de los procesadores.
    c.extend_from_slice(&[1, 12, procesadores as u8, 0]);
    c.extend_from_slice(&(mapa::IOAPIC as u32).to_le_bytes());
    c.extend_from_slice(&0u32.to_le_bytes());
    // La IRQ 0 llega al GSI 2; la SCI es por nivel y activa en alto.
    for (irq, gsi, banderas) in [(0u8, 2u32, 0u16), (mapa::IRQ_SCI, u32::from(mapa::IRQ_SCI), 0x000D)] {
        c.extend_from_slice(&[2, 10, 0, irq]);
        c.extend_from_slice(&gsi.to_le_bytes());
        c.extend_from_slice(&banderas.to_le_bytes());
    }
    // NMI en LINT1 de todos.
    c.extend_from_slice(&[4, 6, 0xFF, 0, 0, 1]);
    tabla(b"APIC", 5, &c)
}

fn tabla_hpet() -> Vec<u8> {
    let mut c = Vec::new();
    c.extend_from_slice(&(hpet::CAPACIDADES as u32).to_le_bytes());
    c.extend_from_slice(&gas(0, 64, 0, mapa::HPET));
    c.push(0);
    c.extend_from_slice(&0x80u16.to_le_bytes());
    c.push(0);
    tabla(b"HPET", 1, &c)
}

fn mcfg() -> Vec<u8> {
    let mut c = alloc::vec![0u8; 8];
    c.extend_from_slice(&mapa::ECAM_BASE.to_le_bytes());
    // Segmento 0, buses 0 a 0.
    c.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 0]);
    tabla(b"MCFG", 1, &c)
}

fn puente_pci() -> Vec<u8> {
    let mut rutas = Vec::new();
    for ranura in 0..32u32 {
        for patilla in 0..4u32 {
            let gsi = mapa::GSI_PCI + (ranura + patilla) % mapa::LINEAS_PCI;
            rutas.push(aml::paquete(&[
                aml::entero(u64::from((ranura << 16) | 0xFFFF)),
                aml::entero(u64::from(patilla)),
                aml::entero(0),
                aml::entero(u64::from(gsi)),
            ]));
        }
    }
    aml::aparato(
        "PCI0",
        &[
            aml::nombre("_HID", aml::eisa(b"PNP0A08")),
            aml::nombre("_CID", aml::eisa(b"PNP0A03")),
            aml::nombre("_UID", aml::entero(0)),
            aml::nombre("_SEG", aml::entero(0)),
            aml::nombre("_BBN", aml::entero(0)),
            aml::nombre("_ADR", aml::entero(0)),
            aml::nombre(
                "_CRS",
                aml::recursos(&[
                    aml::ventana_palabra(2, 0, 0, 1),
                    aml::puertos(mapa::PCI_CONFIGURACION as u16, 8),
                    aml::ventana_palabra(1, 3, mapa::PCI_PUERTOS_BASE as u16, mapa::PCI_PUERTOS_LARGO as u16),
                    aml::ventana_memoria(mapa::PCI_MMIO_BASE as u32, mapa::PCI_MMIO_LARGO as u32),
                ]),
            ),
            aml::nombre("_PRT", aml::paquete(&rutas)),
        ],
    )
}

fn heredado(nombre: &str, id: &[u8; 7], uid: u64, recursos: &[Vec<u8>]) -> Vec<u8> {
    aml::aparato(
        nombre,
        &[
            aml::nombre("_HID", aml::eisa(id)),
            aml::nombre("_UID", aml::entero(uid)),
            aml::nombre("_CRS", aml::recursos(recursos)),
        ],
    )
}

fn dsdt(d: &Descripcion) -> Vec<u8> {
    let mut aparatos = Vec::new();
    for i in 0..d.procesadores {
        let hex = b"0123456789ABCDEF";
        let nombre = [b'C', b'0', hex[(i >> 4) as usize & 15], hex[i as usize & 15]];
        aparatos.push(aml::aparato(
            core::str::from_utf8(&nombre).unwrap_or("CPU_"),
            &[aml::nombre("_HID", aml::texto("ACPI0007")), aml::nombre("_UID", aml::entero(u64::from(i)))],
        ));
    }
    if d.pci {
        aparatos.push(puente_pci());
    }
    if d.ecam {
        // Los recursos de la placa reservan el ECAM.
        aparatos.push(heredado(
            "PLAC",
            b"PNP0C02",
            1,
            &[aml::memoria_fija(mapa::ECAM_BASE as u32, mapa::ECAM_LARGO as u32)],
        ));
    }
    aparatos.push(heredado("PIC_", b"PNP0000", 0, &[aml::puertos(0x20, 2), aml::puertos(0xA0, 2), aml::irq(2)]));
    aparatos.push(heredado("PIT_", b"PNP0100", 0, &[aml::puertos(0x40, 4), aml::irq(0)]));
    aparatos.push(heredado("RTC_", b"PNP0B00", 0, &[aml::puertos(0x70, 2), aml::irq(8)]));
    aparatos.push(heredado("KBD_", b"PNP0303", 0, &[aml::puertos(0x60, 1), aml::puertos(0x64, 1), aml::irq(1)]));
    aparatos.push(heredado("MOU_", b"PNP0F13", 0, &[aml::irq(12)]));
    aparatos.push(heredado("COM1", b"PNP0501", 1, &[aml::puertos(0x3F8, 8), aml::irq(4)]));
    aparatos.push(heredado("HPET", b"PNP0103", 0, &[aml::memoria_fija(mapa::HPET as u32, 0x400)]));
    aparatos.push(aml::aparato("PWRB", &[aml::nombre("_HID", aml::eisa(b"PNP0C0C"))]));

    let mut cuerpo = aml::ambito("\\_SB_", &aparatos);
    let tipo = aml::entero(u64::from(mapa::SLP_TIPO_APAGAR));
    cuerpo.extend_from_slice(&aml::nombre("\\_S5_", aml::paquete(&[tipo.clone(), tipo, aml::entero(0), aml::entero(0)])));
    tabla(b"DSDT", 2, &cuerpo)
}

/// Todas las tablas seguidas, para escribir en `base` (el RSDP queda al
/// principio).
pub fn tablas(base: u64, d: &Descripcion) -> Vec<u8> {
    let mut salida = alloc::vec![0u8; 64];
    let mut poner = |t: &[u8]| -> u64 {
        while salida.len() % 64 != 0 {
            salida.push(0);
        }
        let direccion = base + salida.len() as u64;
        salida.extend_from_slice(t);
        direccion
    };
    let mut facs = alloc::vec![0u8; 64];
    facs[..4].copy_from_slice(b"FACS");
    facs[4..8].copy_from_slice(&64u32.to_le_bytes());
    facs[32] = 2;
    let facs = poner(&facs);
    let dsdt = poner(&dsdt(d));
    let mut entradas = alloc::vec![poner(&fadt(facs, dsdt)), poner(&madt(d.procesadores)), poner(&tabla_hpet())];
    if d.ecam {
        entradas.push(poner(&mcfg()));
    }
    let cuerpo: Vec<u8> = entradas.iter().flat_map(|e| e.to_le_bytes()).collect();
    let xsdt = poner(&tabla(b"XSDT", 1, &cuerpo));

    let mut rsdp = [0u8; 36];
    rsdp[..8].copy_from_slice(b"RSD PTR ");
    rsdp[9..15].copy_from_slice(FABRICANTE);
    rsdp[15] = 2;
    rsdp[20..24].copy_from_slice(&36u32.to_le_bytes());
    rsdp[24..32].copy_from_slice(&xsdt.to_le_bytes());
    rsdp[8] = suma(&rsdp[..20]);
    rsdp[32] = suma(&rsdp);
    salida[..36].copy_from_slice(&rsdp);
    salida
}
