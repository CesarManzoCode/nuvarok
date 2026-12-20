//! Protección de la memoria del núcleo (I-009, secciones 3 y 4): W^X en la
//! imagen del núcleo (texto R+X, solo lectura R, datos RW sin ejecución), mapa
//! directo sin ejecución, ninguna página escribible y ejecutable en la mitad
//! alta, y toda hoja de la mitad alta GLOBAL (lo que `tlb` supone).
//!
//! Comprueba y corrige; cada corrección se cuenta en el informe para que
//! quede a la vista si el cargador dejó algo mal. En la zona de servicios de
//! ejecución UEFI solo se pone GLOBAL: el cargador ya la mapeó con W^X según
//! el firmware (`efi`), y cambiarle los permisos rompería al firmware a mitad
//! de una llamada; una hoja W+X ahí solo se informa.

use comun::arranque::disposicion;
use comun::llamadas::Error;

use super::paginas::{EntradaHoja, Permisos, TablaPaginas, Tamano, bits};
use super::{DirVirtual, PAGINA, alinear_abajo, alinear_arriba, base_mapa_directo, tlb};
use crate::cpu::registros::{self, cr0};

unsafe extern "C" {
    static __imagen_inicio: u8;
    static __imagen_fin: u8;
    static __texto_inicio: u8;
    static __texto_fin: u8;
    static __solo_lectura_inicio: u8;
    static __solo_lectura_fin: u8;
    static __reubicado_inicio: u8;
    static __reubicado_fin: u8;
    static __datos_inicio: u8;
    static __datos_fin: u8;
}

/// Límites de la imagen, en direcciones virtuales.
struct Imagen {
    inicio: u64,
    fin: u64,
    texto: (u64, u64),
    solo_lectura: (u64, u64),
    reubicado: (u64, u64),
    datos: (u64, u64),
}

fn imagen() -> Imagen {
    // Solo se toman direcciones de símbolos del guion de enlace; nunca se lee
    // el byte al que apuntan.
    let (inicio, fin, texto, solo_lectura, reubicado, datos) = (
        &raw const __imagen_inicio as u64,
        &raw const __imagen_fin as u64,
        (&raw const __texto_inicio as u64, &raw const __texto_fin as u64),
        (&raw const __solo_lectura_inicio as u64, &raw const __solo_lectura_fin as u64),
        (&raw const __reubicado_inicio as u64, &raw const __reubicado_fin as u64),
        (&raw const __datos_inicio as u64, &raw const __datos_fin as u64),
    );
    Imagen { inicio, fin, texto, solo_lectura, reubicado, datos }
}

/// Sección de la imagen a la que pertenece una página.
enum Seccion {
    Texto,
    SoloLectura,
    Datos,
    /// Entre secciones (no debería haber): se trata como solo lectura.
    Relleno,
}

impl Imagen {
    fn seccion_de(&self, pagina: u64) -> Seccion {
        let dentro = |(a, b): (u64, u64)| {
            pagina >= alinear_abajo(a, PAGINA) && pagina < alinear_arriba(b, PAGINA).unwrap_or(u64::MAX)
        };
        if dentro(self.texto) {
            Seccion::Texto
        } else if dentro((self.datos.0, self.fin.max(self.datos.1))) {
            Seccion::Datos
        } else if dentro(self.solo_lectura) || dentro(self.reubicado) {
            Seccion::SoloLectura
        } else {
            Seccion::Relleno
        }
    }

    /// Permisos que corresponden a la página `pagina` de la imagen.
    fn permisos_de(&self, pagina: u64) -> Permisos {
        match self.seccion_de(pagina) {
            Seccion::Texto => Permisos::EJECUTAR,
            Seccion::Datos => Permisos::ESCRIBIR,
            Seccion::SoloLectura | Seccion::Relleno => Permisos::LEER,
        }
    }

    fn contiene(&self, v: u64) -> bool {
        v >= self.inicio && v < self.fin
    }
}

/// Lo que se comprobó y corrigió.
#[derive(Clone, Copy, Debug, Default)]
pub struct InformeProteccion {
    /// Páginas de la imagen con permisos corregidos.
    pub paginas_imagen: u64,
    /// Hojas grandes de la imagen que hubo que partir.
    pub hojas_divididas: u64,
    /// Hojas del mapa directo a las que se quitó la ejecución.
    pub hojas_mapa_directo: u64,
    /// Otras hojas escribibles y ejecutables a las que se quitó la ejecución.
    pub hojas_wx: u64,
    /// Hojas de la mitad alta a las que se puso GLOBAL.
    pub hojas_globales: u64,
    /// Hojas escribibles y ejecutables en la zona UEFI (no se tocan; el
    /// cargador no debería dejar ninguna).
    pub hojas_efi_wx: u64,
    /// CR0.WP estaba apagado y se encendió.
    pub wp_encendido: bool,
}

impl InformeProteccion {
    pub fn total_correcciones(&self) -> u64 {
        self.paginas_imagen
            + self.hojas_divididas
            + self.hojas_mapa_directo
            + self.hojas_wx
            + self.hojas_globales
            + self.wp_encendido as u64
    }
}

/// Corrige la imagen del núcleo página por página.
fn proteger_imagen(maestra: &mut TablaPaginas, img: &Imagen, informe: &mut InformeProteccion) -> Result<(), Error> {
    let mut v = img.inicio;
    while v < img.fin {
        let quiere = img.permisos_de(v);
        let Some((_, actuales, _)) = maestra.traducir(DirVirtual(v)) else {
            crate::error!("memoria: la página {v:#x} de la imagen del núcleo no está mapeada");
            return Err(Error::Interno);
        };
        if actuales != quiere | Permisos::LEER | Permisos::GLOBAL {
            while let Some(tamano) = maestra.entrada_mut(DirVirtual(v)).map(|e| e.tamano()) {
                if tamano == Tamano::Pagina4K {
                    break;
                }
                maestra.dividir(DirVirtual(v))?;
                informe.hojas_divididas += 1;
            }
            maestra.proteger(DirVirtual(v), quiere)?;
            informe.paginas_imagen += 1;
        }
        v += PAGINA;
    }
    Ok(())
}

/// Revisa cada hoja de la mitad alta fuera de la imagen.
fn revisar_mitad_alta(maestra: &mut TablaPaginas, img: &Imagen, informe: &mut InformeProteccion) {
    let base_directo = base_mapa_directo();
    let fin_directo = base_directo + disposicion::MAPA_DIRECTO_MAX;
    let mut revisar = |v: DirVirtual, hoja: EntradaHoja<'_>| {
        if img.contiene(v.0) {
            return;
        }
        let e = hoja.valor();
        let escribible = e & bits::ESCRIBIBLE != 0;
        let ejecutable = e & bits::NO_EJECUTAR == 0;
        if v.0 >= disposicion::ZONA_EFI_INICIO && v.0 < disposicion::ZONA_EFI_FIN {
            if escribible && ejecutable {
                informe.hojas_efi_wx += 1;
            }
        } else if ejecutable && v.0 >= base_directo && v.0 < fin_directo {
            hoja.poner_bits(bits::NO_EJECUTAR);
            informe.hojas_mapa_directo += 1;
        } else if escribible && ejecutable {
            hoja.poner_bits(bits::NO_EJECUTAR);
            informe.hojas_wx += 1;
        }
        if e & bits::GLOBAL == 0 {
            hoja.poner_bits(bits::GLOBAL);
            informe.hojas_globales += 1;
        }
    };
    maestra.recorrer(DirVirtual(disposicion::MITAD_ALTA), DirVirtual(u64::MAX), &mut revisar);
}

/// Aplica W^X y las demás reglas a la tabla maestra y vacía el TLB en todas
/// las CPU. Se llama una vez desde `memoria::iniciar`.
pub(super) fn aplicar() -> Result<InformeProteccion, Error> {
    let mut informe = InformeProteccion::default();
    let valor_cr0 = registros::leer_cr0();
    if valor_cr0 & cr0::WP == 0 {
        // SEGURIDAD: WP solo hace que el núcleo respete las páginas de solo
        // lectura; el resto de CR0 se conserva.
        unsafe { registros::escribir_cr0(valor_cr0 | cr0::WP) };
        informe.wp_encendido = true;
    }

    let img = imagen();
    TablaPaginas::nucleo(|maestra| -> Result<(), Error> {
        proteger_imagen(maestra, &img, &mut informe)?;
        revisar_mitad_alta(maestra, &img, &mut informe);
        Ok(())
    })?;
    tlb::vaciar_nucleo(DirVirtual(disposicion::MITAD_ALTA), DirVirtual(u64::MAX));

    if informe.total_correcciones() != 0 || informe.hojas_efi_wx != 0 {
        crate::aviso!(
            "memoria: W^X corrigió {} páginas de la imagen ({} hojas partidas), {} hojas del mapa directo, {} hojas W+X, {} sin GLOBAL{}; zona UEFI con {} hojas W+X",
            informe.paginas_imagen,
            informe.hojas_divididas,
            informe.hojas_mapa_directo,
            informe.hojas_wx,
            informe.hojas_globales,
            if informe.wp_encendido { "; CR0.WP estaba apagado" } else { "" },
            informe.hojas_efi_wx
        );
    }
    Ok(informe)
}
