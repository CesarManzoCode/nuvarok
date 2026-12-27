//! Una tarjeta de memoria ya identificada (SD o eMMC) y sus transferencias.
//! Ninguna operación reintenta: eso lo decide quien las pide, que sabe cuándo
//! bajar la velocidad.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::pci::Tramo;

use crate::anfitrion::{Ancho, Anfitrion, Carga, Capacidades, Clase, Comando, ErrorBus, Formato, Modo, Senal};
use crate::protocolo::{self as p, r1};
use crate::registros::{Cid, EstadoSd, Scr};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Familia {
    Sd,
    Mmc,
}

/// Dónde está un juego de registros de extensión de SD (CMD48/49).
#[derive(Clone, Copy, Debug)]
pub struct Extension {
    pub funcion: u8,
    pub pagina: u8,
    pub desfase: u16,
}

#[derive(Clone, Debug)]
pub struct Tarjeta {
    pub familia: Familia,
    pub rca: u16,
    pub cid: Cid,
    pub cid_crudo: [u32; 4],
    pub csd_crudo: [u32; 4],
    pub sectores: u64,
    /// El argumento de lectura y escritura es el sector, no el byte.
    pub por_sector: bool,
    /// SD de más de 2 TB: los bits altos van en CMD22.
    pub sduc: bool,
    pub solo_lectura: bool,
    /// Con clave: no deja leer ni escribir.
    pub bloqueada: bool,
    pub ancho: Ancho,
    pub modo: Modo,
    pub reloj: u32,
    pub senal: Senal,
    /// La tarjeta admite CMD23.
    pub cmd23: bool,
    /// Sectores de una unidad de borrado.
    pub borrado: u32,
    pub scr: Option<Scr>,
    pub estado_sd: Option<EstadoSd>,
    /// Registro de rendimiento con la caché de SD activada.
    pub cache_sd: Option<Extension>,
    /// Registro de energía si la SD admite aviso de apagado.
    pub aviso_sd: Option<Extension>,
    pub ext_csd: Option<Box<[u8; 512]>>,
    /// Caché volátil activada.
    pub cache: bool,
    /// Tareas que encola la eMMC con CQE; 0 si no.
    pub cola: u32,
    pub notas: Vec<String>,
}

impl Tarjeta {
    pub fn nueva(familia: Familia) -> Tarjeta {
        Tarjeta {
            familia,
            rca: 0,
            cid: Cid::default(),
            cid_crudo: [0; 4],
            csd_crudo: [0; 4],
            sectores: 0,
            por_sector: false,
            sduc: false,
            solo_lectura: false,
            bloqueada: false,
            ancho: Ancho::Uno,
            modo: Modo::Antiguo,
            reloj: 0,
            senal: Senal::V330,
            cmd23: false,
            borrado: 1,
            scr: None,
            estado_sd: None,
            cache_sd: None,
            aviso_sd: None,
            ext_csd: None,
            cache: false,
            cola: 0,
            notas: Vec::new(),
        }
    }

    /// El argumento de dirección del sector `lba`; en SDUC, tras CMD22.
    fn direccionar(&self, a: &mut dyn Anfitrion, lba: u64) -> Result<u32, ErrorBus> {
        if self.sduc {
            p::orden_r1(a, p::DIRECCION_ALTA, u32::try_from(lba >> 32).unwrap_or(0) & 0x3F)?;
            return Ok(lba as u32);
        }
        let dir = if self.por_sector { Some(lba) } else { lba.checked_mul(512) };
        dir.and_then(|d| u32::try_from(d).ok())
            .ok_or_else(|| ErrorBus::nuevo(Clase::Anfitrion, format!("el sector {} no cabe en el argumento de la tarjeta", lba)))
    }

    /// Una transferencia de `sectores` seguidos desde `lba`.
    pub fn transferir(&self, a: &mut dyn Anfitrion, lba: u64, sectores: u32, carga: Carga<'_>, plazo_ms: u32) -> Result<(), ErrorBus> {
        if sectores == 0 {
            return Ok(());
        }
        let cap = a.capacidades();
        let lee = carga.lee();
        let varios = sectores > 1;
        let contado = varios && self.cmd23 && cap.cmd23;
        let direccion = self.direccionar(a, lba)?;
        if contado {
            p::orden_r1(a, p::CUENTA, sectores & 0xFFFF)?;
        }
        let indice = match (lee, varios) {
            (true, false) => p::LEER_UNO,
            (true, true) => p::LEER_VARIOS,
            (false, false) => p::ESCRIBIR_UNO,
            (false, true) => p::ESCRIBIR_VARIOS,
        };
        let comando = Comando {
            indice,
            argumento: direccion,
            formato: Formato::R1,
            bloque: 512,
            bloques: sectores,
            detener: varios && !contado && cap.cmd12,
            plazo_ms,
        };
        let r = a.ejecutar(&comando, carga)?;
        if varios && !contado && !cap.cmd12 {
            self.detener(a, plazo_ms)?;
        }
        // OUT_OF_RANGE al final de una lectura de varios bloques hasta el último
        // sector es normal; los demás bits no.
        let errores = r[0] & r1::ERRORES & !r1::FUERA_DE_RANGO;
        if errores != 0 || (r[0] & r1::FUERA_DE_RANGO != 0 && !varios) {
            return Err(ErrorBus::nuevo(Clase::Respuesta, format!("CMD{}: {}", indice, p::nombres_r1(r[0]))));
        }
        if !lee {
            p::esperar_listo(a, self.rca, plazo_ms)?;
        }
        Ok(())
    }

    fn detener(&self, a: &mut dyn Anfitrion, plazo_ms: u32) -> Result<(), ErrorBus> {
        p::orden(a, p::DETENER, 0, Formato::R1b)?;
        p::esperar_dat0(a, plazo_ms)
    }

    /// Tras un error: limpia el controlador y saca a la tarjeta del estado de
    /// datos. Devuelve lo que la tarjeta dice de sí.
    pub fn recuperar(&self, a: &mut dyn Anfitrion) -> Result<u32, String> {
        if let Err(e) = a.recuperar() {
            return Err(format!("recuperar el controlador: {}", e));
        }
        let estado = p::estado(a, self.rca).map_err(|e| format!("CMD13 tras el error: {}", e.texto))?;
        // 5: enviando datos; 6: recibiendo.
        if matches!(r1::estado(estado), 5 | 6) {
            self.detener(a, 2000).map_err(|e| format!("CMD12 tras el error: {}", e.texto))?;
        }
        p::esperar_dat0(a, 2000).map_err(|e| e.texto)?;
        p::estado(a, self.rca).map_err(|e| format!("CMD13 tras el error: {}", e.texto))
    }

    /// Borra o descarta el rango con `argumento` en CMD38.
    pub fn borrar(&self, a: &mut dyn Anfitrion, desde: u64, sectores: u64, argumento: u32, plazo_ms: u32) -> Result<(), ErrorBus> {
        if sectores == 0 {
            return Ok(());
        }
        let hasta = desde.saturating_add(sectores - 1);
        let (ini, fin) = match self.familia {
            Familia::Sd => (p::BORRAR_DESDE_SD, p::BORRAR_HASTA_SD),
            Familia::Mmc => (p::BORRAR_DESDE_MMC, p::BORRAR_HASTA_MMC),
        };
        let d = self.direccionar(a, desde)?;
        p::orden_r1(a, ini, d)?;
        let d = self.direccionar(a, hasta)?;
        p::orden_r1(a, fin, d)?;
        p::orden_r1b(a, p::BORRAR, argumento, plazo_ms)?;
        p::esperar_listo(a, self.rca, plazo_ms)
    }

    /// Lectura con DMA o con memoria propia del proceso.
    pub fn leer(&self, a: &mut dyn Anfitrion, lba: u64, sectores: u32, destino: &mut [u8], plazo_ms: u32) -> Result<(), ErrorBus> {
        self.transferir(a, lba, sectores, Carga::Leer(destino), plazo_ms)
    }

    pub fn leer_dma(&self, a: &mut dyn Anfitrion, lba: u64, sectores: u32, tramos: &[Tramo], plazo_ms: u32) -> Result<(), ErrorBus> {
        self.transferir(a, lba, sectores, Carga::LeerDma(tramos), plazo_ms)
    }

    pub fn describir_bus(&self) -> String {
        format!("{} líneas, {} a {} kHz", self.ancho.lineas(), self.modo.nombre(), self.reloj / 1000)
    }
}

/// Lo que se intenta en el nivel `nivel` de velocidad: cada nivel renuncia a
/// algo, para seguir funcionando con un bus que da errores.
pub fn recortar(mut c: Capacidades, nivel: u8) -> Capacidades {
    use crate::anfitrion::uhs;
    if nivel >= 1 {
        c.hs400 = false;
        c.hs400es = false;
        c.uhs &= !uhs::SDR104;
        c.reloj_max = c.reloj_max.min(100_000_000);
    }
    if nivel >= 2 {
        c.hs200 = false;
        c.uhs = 0;
        c.reloj_max = c.reloj_max.min(52_000_000);
    }
    if nivel >= 3 {
        c.alta = false;
        c.ddr52 = false;
        c.reloj_max = c.reloj_max.min(25_000_000);
    }
    if nivel >= 4 {
        c.cuatro = false;
        c.ocho = false;
        c.reloj_max = c.reloj_max.min(12_000_000);
    }
    c
}

/// El nivel más bajo de velocidad que se prueba.
pub const NIVEL_MINIMO: u8 = 4;
