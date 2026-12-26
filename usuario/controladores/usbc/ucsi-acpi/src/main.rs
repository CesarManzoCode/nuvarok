//! UCSI por ACPI (`PNP0CA0`, `USBC000`): la zona de datos está en memoria que
//! da el `_CRS`, el `_DSM` la sincroniza con el controlador embebido y un
//! `Notify` avisa de cada respuesta y cambio.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;

use biblioteca::interfaz::Paquete;
use controlador::buses::acpi::{AparatoAcpi, Recurso, Valor};
use controlador::familias::usbc::{ControladorUsbc, Usbc};
use controlador::pci::Registros;
use controlador::{Contexto, Fallo, Regla};
use ucsi::datos::{CONTROL, MENSAJE_ENTRADA, V2_0, VERSION};
use ucsi::{Transporte, Ucsi};

controlador::modulo! {
    nombre: "ctl-usbc-ucsi-acpi",
    familia: Usbc,
    reglas: &[Regla::acpi("PNP0CA0"), Regla::acpi("USBC000")],
    firmware: &[],
    iniciar: iniciar,
}

const AVISO: u32 = 0;
/// `6F8398C2-7CA4-11E4-AD36-631042B5008F`, en el orden de bytes del ACPI.
const DSM: [u8; 16] = [0xc2, 0x98, 0x83, 0x6f, 0xa4, 0x7c, 0xe4, 0x11, 0xad, 0x36, 0x63, 0x10, 0x42, 0xb5, 0x00, 0x8f];
const DSM_ESCRIBIR: u64 = 1;
const DSM_LEER: u64 = 2;

struct PorAcpi {
    acpi: Box<dyn AparatoAcpi>,
    zona: Registros,
}

impl PorAcpi {
    fn dsm(&self, funcion: u64) -> Result<(), Fallo> {
        self.acpi
            .dsm(DSM, 1, funcion, Valor::Paquete(alloc::vec::Vec::new()))
            .map(drop)
            .map_err(|f| f.en(&format!("_DSM de UCSI, función {}", funcion)))
    }

    fn version(&self) -> u16 {
        self.zona.leer16(VERSION)
    }

    fn poner(&self, desde: usize, bytes: &[u8]) -> Result<(), Fallo> {
        if desde.checked_add(bytes.len()).is_none_or(|fin| fin > self.zona.largo()) {
            return Err(Fallo::protocolo(format!("{} bytes en {} no caben en la zona de UCSI", bytes.len(), desde)));
        }
        for (i, b) in bytes.iter().enumerate() {
            self.zona.escribir8(desde + i, *b);
        }
        Ok(())
    }
}

impl Transporte for PorAcpi {
    fn leer(&mut self, desplazamiento: usize, destino: &mut [u8]) -> Result<(), Fallo> {
        if desplazamiento.checked_add(destino.len()).is_none_or(|fin| fin > self.zona.largo()) {
            return Err(Fallo::protocolo(format!("la zona de UCSI mide {} bytes: falta lo pedido", self.zona.largo())));
        }
        for (i, b) in destino.iter_mut().enumerate() {
            *b = self.zona.leer8(desplazamiento + i);
        }
        Ok(())
    }

    fn mandar(&mut self, orden: u64, salida: &[u8]) -> Result<(), Fallo> {
        if !salida.is_empty() {
            // Desde 2.0 el mensaje de salida va tras 256 bytes de entrada.
            let en = MENSAJE_ENTRADA + if self.version() < V2_0 { 16 } else { 256 };
            self.poner(en, salida)?;
        }
        self.poner(CONTROL, &orden.to_le_bytes())?;
        self.dsm(DSM_ESCRIBIR)
    }

    fn refrescar(&mut self) -> Result<(), Fallo> {
        self.dsm(DSM_LEER)
    }

    fn avisado(&mut self, _numero: u32, _paquete: &Paquete) {}

    fn reanudar(&mut self) -> Result<(), Fallo> {
        self.dsm(DSM_LEER)
    }

    fn describir(&self) -> String {
        format!("por ACPI en {}, zona de {} bytes", self.acpi.ruta(), self.zona.largo())
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorUsbc>, Fallo> {
    let Contexto { aparato, avisos, mut diario, .. } = contexto;
    let acpi = aparato.acpi()?;
    let recursos = acpi.recursos()?;
    let zona = recursos.iter().enumerate().find_map(|(i, r)| match r {
        Recurso::Memoria { largo, .. } if *largo >= 48 => Some((i, *largo)),
        _ => None,
    });
    let Some((i, largo)) = zona else {
        return Err(Fallo::protocolo(format!("{} no da en _CRS la zona de UCSI", acpi.ruta())));
    };
    let largo = usize::try_from(largo.min(4096)).unwrap_or(4096);
    let zona = Registros::de(acpi.memoria(i)?, largo)?;
    acpi.avisar_notificaciones(&avisos, AVISO)?;
    diario.anotar(format!("zona de UCSI de {} bytes", largo));
    Ok(Box::new(Ucsi::iniciar(PorAcpi { acpi, zona }, diario)?))
}
