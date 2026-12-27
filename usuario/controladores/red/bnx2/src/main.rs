//! Módulo del Ethernet Broadcom NetXtreme II de 1 Gbit (BCM5706, 5708, 5709 y
//! 5716). Aquí está lo que lo une con la familia `red`; el chip, en `bnx2.rs`.

#![no_std]
#![no_main]

extern crate alloc;

mod acceso;
mod anillos;
mod bnx2;
mod carga;
mod phy;
mod regs;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::familias::Comun;
use controlador::familias::red::{
    Capacidades, Contadores, ControladorRed, Despertar, Envio, ErrorTx, EstadoEnlace, Filtro, Negociar, Novedades,
    Reanudacion, Red,
};
use controlador::pci::{Capacidades as Pci, Dma, Registros};
use controlador::{Con, Contexto, Fallo, Regla};

use crate::bnx2::Bnx2;

const IDENTIFICADORES: &[Regla] = &[
    Regla::pci(0x14e4, 0x164a),
    Regla::pci(0x14e4, 0x164c),
    Regla::pci(0x14e4, 0x16aa),
    Regla::pci(0x14e4, 0x16ac),
    Regla::pci(0x14e4, 0x1639),
    Regla::pci(0x14e4, 0x163a),
    Regla::pci(0x14e4, 0x163b),
    Regla::pci(0x14e4, 0x163c),
];

controlador::modulo! {
    nombre: "ctl-red-bnx2",
    familia: Red,
    reglas: IDENTIFICADORES,
    firmware: &[
        "bnx2/bnx2-mips-06-6.2.3.fw",
        "bnx2/bnx2-rv2p-06-6.0.15.fw",
        "bnx2/bnx2-mips-09-6.2.1b.fw",
        "bnx2/bnx2-rv2p-09-6.0.17.fw",
        "bnx2/bnx2-rv2p-09ax-6.0.17.fw",
    ],
    iniciar: iniciar,
}

struct Modulo(Bnx2);

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorRed>, Fallo> {
    let Contexto { aparato, avisos, firmware, diario, .. } = contexto;
    let aparato = aparato.pci()?;
    let caps = Pci::de(&aparato);
    caps.despertar()?;
    let orden = caps.leer16(0x04)?;
    caps.escribir16(0x04, (orden | 2) & !4)?;
    let regs = Registros::bar(&aparato, 0, regs::VENTANA)?;
    let mut a = acceso::Acceso::nuevo(regs, aparato);
    a.escribir(regs::MISC_CONFIG, regs::MISC_CONFIG_WINDOW | regs::MISC_CONFIG_WORD_SWAP);
    a.id = a.leer(regs::MISC_ID);
    if !matches!(a.chip(), 0x5706 | 0x5708 | 0x5709) {
        return Err(Fallo::no_soportado(&format!("el chip NetXtreme II con identificador {:#010x}", a.id)));
    }
    // El 5706 A0 necesita un rodeo que no está; el A1 solo vale en PCI-X.
    if a.id_rev() == 0x5706_0000
        || a.id_rev() == 0x5706_0010 && a.leer(regs::MISC_STATUS) & regs::MISC_STATUS_PCIX == 0
    {
        return Err(Fallo::no_soportado(&format!("el BCM5706 de revisión temprana {:#010x}", a.id)));
    }
    let (mips, rv2p) = carga::Microcodigo::nombres(&a);
    let microcodigo = carga::Microcodigo {
        mips: firmware.leer(mips).con(mips)?,
        rv2p: firmware.leer(rv2p).con(rv2p)?,
    };
    let dma = Dma::nuevo(&a.aparato, if a.chip() == 0x5708 { 40 } else { 64 }).con("el dominio DMA")?;
    let phy = phy::Phy { serdes: false, capaz_2g5: false, direccion: 1, id: 0, como: Negociar::Todo };
    let mut chip = Bnx2::nuevo(a, dma, avisos, diario, microcodigo, phy)?;
    chip.identificar()?;
    chip.arrancar()?;
    Ok(Box::new(Modulo(chip)))
}

impl Drop for Modulo {
    fn drop(&mut self) {
        self.0.apagar();
    }
}

impl Comun for Modulo {
    fn describir(&self) -> String {
        self.0.describir()
    }

    fn diario(&self) -> Vec<String> {
        self.0.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.0.ausente
    }

    fn suspender(&mut self) -> Vec<String> {
        self.0.suspender()
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        let perdidas = self.0.reanudar()?;
        Ok(Reanudacion { retomado: true, perdidas, notas: alloc::vec![String::from("chip vuelto a arrancar")] })
    }
}

impl ControladorRed for Modulo {
    fn mac(&self) -> [u8; 6] {
        self.0.mac
    }

    fn chip(&self) -> String {
        format!("Broadcom BCM{:x} id {:#010x}", self.0.a.chip(), self.0.a.id)
    }

    fn enlace(&self) -> EstadoEnlace {
        self.0.enlace.estado
    }

    fn revisar_enlace(&mut self) -> Option<EstadoEnlace> {
        self.0.revisar_enlace()
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Novedades {
        self.0.atender(numero)
    }

    fn enviar(&mut self, envio: &Envio<'_>) -> Result<(), ErrorTx> {
        self.0.enviar(envio)
    }

    fn capacidades(&self) -> Capacidades {
        Capacidades {
            mtu_maximo: self.0.mtu_maximo(),
            colas_envio: 1,
            colas_recepcion: self.0.colas_recepcion(),
            suma_envio: true,
            suma_recepcion: true,
            segmentacion: 0xffff,
            vlan: true,
            filtro: true,
            promiscuo: true,
            velocidades: self.0.velocidades(),
            despierta_magico: self.0.puede_despertar,
            despierta_enlace: false,
        }
    }

    fn contadores(&self) -> Contadores {
        self.0.contadores()
    }

    fn fijar_mac(&mut self, mac: [u8; 6]) -> Result<(), Fallo> {
        self.0.fijar_mac(mac);
        Ok(())
    }

    fn fijar_mtu(&mut self, mtu: u16) -> Result<(), Fallo> {
        self.0.fijar_mtu(mtu)
    }

    fn filtrar(&mut self, filtro: &Filtro) -> Result<(), Fallo> {
        self.0.filtrar(filtro);
        Ok(())
    }

    fn filtrar_vlan(&mut self, vlan: Option<&[u16]>) -> Result<(), Fallo> {
        self.0.filtrar_vlan(vlan);
        Ok(())
    }

    fn negociar(&mut self, como: Negociar) -> Result<(), Fallo> {
        self.0.negociar(como)
    }

    fn despertar_con(&mut self, que: Despertar) -> Result<(), Fallo> {
        self.0.despertar_con(que)
    }
}
