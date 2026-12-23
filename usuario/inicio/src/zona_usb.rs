//! Dónde escriben las pruebas que necesitan un disco de verdad: la partición
//! NUVAROK-PRUEBAS de la memoria USB desde la que corre Nuvarok, y nada más.
//!
//! `buscar` encuentra la USB de arranque igual que `guardar` (la que tiene el
//! mismo paquete de arranque, comparado byte por byte) y en ella la partición
//! de tipo `TIPO_PRUEBAS`. Cada pieza usa solo su zona (`Uso`): un
//! `usb::BloquesUsb` acotado a ese rango, que rechaza todo pedido fuera de él.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca::Inicio;
use comun::bloques::AparatoBloques;
use disco::gpt;
use usb::BloquesUsb;

use crate::guardar;
use crate::informe::{Falla, Informe, dice, exigir};
use crate::pruebas::usb::Prueba as Usb;

/// GUID de tipo de la partición de pruebas (lo escribe `construir.sh`).
pub const TIPO_PRUEBAS: &str = "4E555641-524F-4B00-8000-505255454241";
/// Lo que mide la partición, en MiB.
pub const MIB_PRUEBAS: u64 = 256;

/// Qué pieza usa cada zona de la partición.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Uso {
    /// MiB 0..64.
    Respaldo,
    /// MiB 64..112.
    Cifrado,
    /// MiB 112..176.
    Raid,
    /// MiB 176..232.
    Volumenes,
    /// MiB 232..256.
    Capas,
    /// MiB 64..232, las de `Cifrado`, `Raid` y `Volumenes`: solo se escribe
    /// cuando sus pruebas ya terminaron (`medir`).
    Medicion,
}

impl Uso {
    /// Primer MiB y cantidad de MiB de la zona.
    const fn rango_mib(self) -> (u64, u64) {
        match self {
            Uso::Respaldo => (0, 64),
            Uso::Cifrado => (64, 48),
            Uso::Raid => (112, 64),
            Uso::Volumenes => (176, 56),
            Uso::Capas => (232, 24),
            Uso::Medicion => (comun::medicion::ZONA_DESDE_MIB, comun::medicion::ZONA_MIB),
        }
    }
}

/// La partición de pruebas de la USB de arranque.
#[derive(Clone, Copy, Debug)]
pub struct ZonaUsb {
    /// El aparato de almacenamiento en el servicio `usb`.
    pub id: u32,
    pub tamano_bloque: u32,
    primer_lba: u64,
}

impl ZonaUsb {
    /// Primer bloque del aparato y cantidad de bloques de la zona de `uso`.
    pub fn rango(&self, uso: Uso) -> (u64, u64) {
        let por_mib = (1 << 20) / u64::from(self.tamano_bloque);
        let (desde, cuantos) = uso.rango_mib();
        (self.primer_lba + desde * por_mib, cuantos * por_mib)
    }

    /// La zona de `uso` como aparato de bloques, con escritura.
    pub fn abrir<'a>(&self, usb: &'a Usb, uso: Uso) -> BloquesUsb<'a> {
        let (desde, cantidad) = self.rango(uso);
        BloquesUsb::nuevo(usb.cliente(), self.id, self.tamano_bloque, desde, cantidad, false)
    }

    /// Un pedazo de la zona de `uso`: `mib` MiB desde el MiB `desde_mib` de la zona.
    pub fn abrir_parte<'a>(&self, usb: &'a Usb, uso: Uso, desde_mib: u64, mib: u64) -> Option<BloquesUsb<'a>> {
        let (_, total) = uso.rango_mib();
        if mib == 0 || desde_mib.checked_add(mib)? > total {
            return None;
        }
        let por_mib = (1 << 20) / u64::from(self.tamano_bloque);
        let (desde, _) = self.rango(uso);
        Some(BloquesUsb::nuevo(usb.cliente(), self.id, self.tamano_bloque, desde + desde_mib * por_mib, mib * por_mib, false))
    }
}

/// Busca la partición de pruebas. `None` si no está (queda dicho en el informe).
pub fn buscar(informe: &mut Informe, usb: Option<&Usb>, inicio: &Inicio) -> Option<ZonaUsb> {
    informe.seccion("zona de pruebas en la USB de arranque");
    let mut zona = None;
    informe.probar("Encontrar la partición NUVAROK-PRUEBAS de la USB desde la que corre Nuvarok", || {
        let usb = usb.ok_or_else(|| Falla::texto("el servicio USB no está corriendo"))?;
        let (hallada, dicho) = encontrar(usb.cliente(), inicio)?;
        zona = Some(hallada);
        Ok(dicho)
    });
    zona
}

/// Busca la partición de pruebas en la USB de arranque y dice cuál es.
pub fn encontrar(cliente: &usb::Cliente, inicio: &Inicio) -> Result<(ZonaUsb, String), Falla> {
    let almacenes = cliente.almacenes().map_err(|e| Falla::texto(format!("lista de almacenes USB: {}", e)))?;
    let mut motivos: Vec<String> = Vec::new();
    for a in almacenes.iter().filter(|a| a.listo()) {
        if let Err(e) = guardar::examinar(cliente, a, inicio) {
            motivos.push(format!("USB {:04x}:{:04x} (id {:#x}): {}", a.fabricante, a.producto, a.id, e));
            continue;
        }
        let tam = a.tamano_bloque;
        let mut entero = BloquesUsb::nuevo(cliente, a.id, tam, 0, a.bloques, true);
        let tabla = gpt::leer_tabla(tam, a.bloques, &mut |lba, n| {
            let mut v = vec![0u8; n as usize * tam as usize];
            let r = entero.leer(lba, &mut v);
            match r {
                Ok(()) => Ok(v),
                Err(e) => Err(format!("leer {} sectores desde el {}: {:?}{}", n, lba, e, guardar::detalle(&entero))),
            }
        })
        .map_err(Falla::texto)?;
        let p = tabla
            .particiones
            .iter()
            .find(|p| gpt::guid_a_texto(&p.tipo) == TIPO_PRUEBAS)
            .ok_or_else(|| Falla::texto(format!("la USB de arranque no tiene una partición de tipo {}", TIPO_PRUEBAS)))?;
        let bytes = p.sectores() * u64::from(tam);
        exigir(bytes >= MIB_PRUEBAS << 20, || format!("la partición de pruebas mide {} bytes y se esperaban {} MiB", bytes, MIB_PRUEBAS))?;
        let zona = ZonaUsb { id: a.id, tamano_bloque: tam, primer_lba: p.primer_lba };
        return Ok((zona, dice(
            "reconoció la USB por su paquete de arranque y leyó su GPT",
            format!("partición {}, desde el sector {}, {} MiB", p.indice, p.primer_lba, bytes >> 20),
        )));
    }
    Err(Falla::texto(format!("ninguna USB tiene el paquete de arranque que se cargó: {}", motivos.join(" | "))))
}
