//! Carga de la imagen del núcleo (ELF independiente de su posición).
//!
//! Copia los segmentos PT_LOAD a páginas físicas contiguas, deja a cero el bss
//! y aplica las reubicaciones R_X86_64_RELATIVE sobre la copia con la base
//! virtual elegida al azar. Cualquier otro tipo de reubicación es un error.

use crate::azar::Azar;
use crate::fallo::{Causa, Fallo};
use crate::uefi::*;
use comun::arranque::disposicion::{IMAGEN_MIN, IMAGEN_POSICIONES};
use comun::elf::{Elf, PT_LOAD, R_X86_64_RELATIVE};

const PASO: &str = "Cargar el núcleo";
const DOS_MIB: u64 = 2 << 20;

/// La imagen del núcleo ya copiada y reubicada.
#[derive(Clone, Copy)]
pub struct Nucleo {
    /// Dirección virtual donde queda la menor dirección de la imagen.
    pub base_virtual: u64,
    /// Dirección física de la copia.
    pub fisica: u64,
    pub tamano: u64,
    /// Menor dirección virtual del ELF (alineada a página), para mapear segmentos.
    pub vaddr_minima: u64,
    /// Dirección virtual del punto de entrada.
    pub entrada: u64,
    pub paginas: u64,
}

/// Copia, reubica y devuelve el núcleo. `azar` elige la posición.
pub fn cargar(firmware: &Firmware, elf: &Elf<'_>, azar: &mut Azar) -> Result<Nucleo, Fallo> {
    let tamano = elf.tamano_imagen();
    let vaddr_minima = elf.direccion_minima();

    // Posición: IMAGEN_MIN + k * 2 MiB, con la imagen entera por debajo de 2^64.
    let espacio = 0u64.wrapping_sub(IMAGEN_MIN);
    if tamano > espacio {
        return Err(Fallo::nuevo(PASO, Causa::MensajeNumero("la imagen no cabe en los últimos 2 GiB; tamaño", tamano)));
    }
    let posiciones = IMAGEN_POSICIONES.min((espacio - tamano) / DOS_MIB + 1);
    let k = azar.por_debajo_de(posiciones);
    let base_virtual = IMAGEN_MIN + k * DOS_MIB;
    let desplazamiento_carga = base_virtual.wrapping_sub(vaddr_minima);

    // Páginas físicas contiguas, en cero (así el bss y los huecos quedan en 0).
    let paginas = tamano / PAGINA;
    let fisica = crate::memoria::reservar_propia_en_cero(firmware, comun::arranque::TipoRegion::Nucleo, paginas as usize)
        .map_err(|e| Fallo::nuevo(PASO, Causa::UefiEn("reservar la memoria de la imagen", e)))?;

    // Segmentos.
    for segmento in elf.programas().filter(|p| p.tipo == PT_LOAD) {
        let contenido = elf
            .contenido_programa(&segmento)
            .ok_or(Fallo::nuevo(PASO, Causa::Elf(comun::elf::ErrorElf::ContenidoFuera)))?;
        let destino = fisica + (segmento.direccion_virtual - vaddr_minima);
        // SEGURIDAD: `Elf::leer` comprobó que el segmento cabe en la imagen
        // (`tamano_imagen` cubre de la menor a la mayor dirección de los PT_LOAD) y
        // que `tamano_archivo <= tamano_memoria`; la copia queda dentro de las
        // páginas reservadas y no se solapa con el archivo (son regiones distintas).
        unsafe { core::ptr::copy_nonoverlapping(contenido.as_ptr(), destino as *mut u8, contenido.len()) };
    }

    // Reubicaciones.
    for rela in elf.reubicaciones() {
        if rela.tipo != R_X86_64_RELATIVE {
            return Err(Fallo::nuevo(
                PASO,
                Causa::MensajeNumero("reubicación que no es R_X86_64_RELATIVE; tipo", rela.tipo as u64),
            ));
        }
        let fin = rela.desplazamiento.checked_add(8);
        if rela.desplazamiento < vaddr_minima || fin.map_or(true, |f| f > vaddr_minima + tamano) {
            return Err(Fallo::nuevo(
                PASO,
                Causa::MensajeNumero("reubicación fuera de la imagen en", rela.desplazamiento),
            ));
        }
        let valor = desplazamiento_carga.wrapping_add(rela.sumando as u64);
        let lugar = fisica + (rela.desplazamiento - vaddr_minima);
        // SEGURIDAD: el lugar está dentro de la copia (comprobado arriba, 8 bytes
        // completos) y puede no estar alineado.
        unsafe { (lugar as *mut u64).write_unaligned(valor) };
    }

    Ok(Nucleo {
        base_virtual,
        fisica,
        tamano,
        vaddr_minima,
        entrada: elf.punto_de_entrada().wrapping_add(desplazamiento_carga),
        paginas,
    })
}

/// Cuántas reubicaciones tiene el ELF (para mostrarlas).
pub fn contar_reubicaciones(elf: &Elf<'_>) -> usize {
    elf.reubicaciones().count()
}
