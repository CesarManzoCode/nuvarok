//! VCE 4, el codificador H.264 de Vega: otro motor que el que decodifica (UVD
//! 7), con su microcódigo, su anillo y sus paquetes. En estos chips sus
//! registros son los del segmento 1 del bloque de video. El microcódigo lo
//! carga el PSP; la pila y los datos van en la memoria de video.

use alloc::format;

use super::anillo::{Anillo, BYTES};
use super::carga;
use crate::base::memoria::{BuferVideo, Memorias};
use crate::gpu::registros::{Reg, invalidar_hdp, poner32};
use crate::interfaz::{Bloque, Bufer, Falla, MemoriaVideo, R, Registros};
use crate::smu::video::CorrienteVideo;

const fn vce(registro: u32) -> Reg {
    Reg(Bloque::Vcn, 1, registro)
}
const ESTADO: Reg = vce(0xa01);
const VCPU_CONTROL: Reg = vce(0xa05);
const REINICIO: Reg = vce(0xa48);
/// Desplazamiento y largo de las tres ventanas del procesador.
const VENTANAS: [(Reg, Reg); 3] = [(vce(0xa09), vce(0xa0a)), (vce(0xa0b), vce(0xa0c)), (vce(0xa0d), vce(0xa0e))];
/// Dónde está cada ventana: bits 8 a 39 y 40 en adelante de su dirección.
const BASES: [(Reg, Reg); 3] = [(vce(0x1096), vce(0x1086)), (vce(0x1097), vce(0x1087)), (vce(0x1098), vce(0x1088))];
const ANILLO_BASE_BAJA: Reg = vce(0xa60);
const ANILLO_BASE_ALTA: Reg = vce(0xa61);
const ANILLO_LARGO: Reg = vce(0xa62);
const ANILLO_LECTURA: Reg = vce(0xa63);
const ANILLO_ESCRITURA: Reg = vce(0xa64);
const CORTES_A: Reg = vce(0xabe);
const CORTES_B: Reg = vce(0xabf);
const CORTES_UENC: Reg = vce(0xbef);
const CORTES_UENC_REGISTROS: Reg = vce(0xbf0);
const BUS_CONTROL2: Reg = vce(0xfcf);
const BUS_CONTROL: Reg = vce(0xfd6);
const BUS_ESPACIO: Reg = vce(0xfd8);
const BUS_ORDEN: Reg = vce(0xfdd);
const BUS_ORDEN1: Reg = vce(0xfde);
const BUS_CACHE: Reg = vce(0xfec);

const OCUPADO: u32 = 0x1;
const FIRMWARE_CARGADO: u32 = 0x2;
const VCPU_EN_MARCHA: u32 = 0x1;
const VCPU_MASCARA: u32 = 0x20_0001;
const PROCESADOR_EN_REINICIO: u32 = 0x1;
/// Las ventanas: código, pila y datos (16 sesiones de 16 KiB y 52 KiB).
const VENTANA_CODIGO: u32 = 384 << 10;
const PILA: u64 = 64 << 10;
const DATOS: u64 = (16 * (16 << 10)) + (52 << 10);
pub const SESIONES: usize = 16;
/// Los paquetes que se arman son los de esta versión en adelante.
const VERSION_MINIMA: u32 = 52;
const INTENTOS: u32 = 10;

pub struct Motor {
    /// La pila y los datos del procesador.
    memoria: BuferVideo,
    anillo: Anillo,
    /// Dónde dejó el PSP el microcódigo.
    codigo: u64,
    corriente: CorrienteVideo,
    encendido: bool,
}

impl Motor {
    pub fn nuevo(
        memorias: &Memorias,
        lugar: u64,
        nombre: &str,
        archivo: &[u8],
        corriente: CorrienteVideo,
    ) -> R<Motor> {
        let mayor = carga::version(nombre, archivo)? >> 20 & 0xfff;
        if mayor < VERSION_MINIMA {
            return Err(Falla::nueva(format!("video: «{nombre}» es de la versión {mayor}; hace falta la {VERSION_MINIMA}")));
        }
        let codigo = carga::codigo(nombre, archivo)?;
        if codigo.len() > VENTANA_CODIGO as usize {
            return Err(Falla::nueva(format!("video: «{nombre}» no cabe en su ventana")));
        }
        Ok(Motor {
            memoria: memorias.reservar_video((PILA + DATOS) as usize, 4096)?,
            anillo: Anillo::nuevo(memorias)?,
            codigo: lugar,
            corriente,
            encendido: false,
        })
    }

    pub fn encendido(&self) -> bool {
        self.encendido
    }

    /// El PSP volvió a cargar su microcódigo: lo toma al encender.
    pub fn fijar_codigo(&mut self, lugar: u64) {
        self.codigo = lugar;
    }

    pub fn estado(&self, regs: &dyn Registros) -> alloc::string::String {
        format!(
            "VCE estado {:#x}, anillo leído {:#x} de {:#x}, último trabajo {}",
            ESTADO.leer(regs),
            ANILLO_LECTURA.leer(regs),
            ANILLO_ESCRITURA.leer(regs),
            self.anillo.hecho()
        )
    }

    pub fn encender(&mut self, regs: &dyn Registros, memorias: &Memorias) -> R<()> {
        if self.encendido {
            return Ok(());
        }
        self.corriente.poner(regs, true)?;
        match self.iniciar(regs, memorias) {
            Ok(()) => {
                self.encendido = true;
                Ok(())
            }
            Err(f) => {
                let estado = self.estado(regs);
                Err(Falla::nueva(match self.detener(regs) {
                    Ok(()) => format!("{f} ({estado})"),
                    Err(g) => format!("{f} ({estado}); y al apagarlo: {g}"),
                }))
            }
        }
    }

    fn iniciar(&mut self, regs: &dyn Registros, memorias: &Memorias) -> R<()> {
        self.anillo.reiniciar(0);
        let anillo = self.anillo.direccion();
        ANILLO_LECTURA.escribir(regs, 0);
        ANILLO_ESCRITURA.escribir(regs, 0);
        ANILLO_BASE_BAJA.escribir(regs, anillo as u32);
        ANILLO_BASE_ALTA.escribir(regs, (anillo >> 32) as u32);
        ANILLO_LARGO.escribir(regs, BYTES / 4);

        CORTES_A.cambiar(regs, 1 << 16, 0);
        CORTES_UENC.cambiar(regs, 0xff9f_f000, 0x1f_f000);
        CORTES_UENC_REGISTROS.cambiar(regs, 0x3f, 0x3f);
        CORTES_B.escribir(regs, 0x1ff);
        BUS_CONTROL.escribir(regs, 0x0039_8000);
        BUS_CACHE.cambiar(regs, 0x1, 0);
        BUS_ORDEN.escribir(regs, 0);
        BUS_ORDEN1.escribir(regs, 0);
        BUS_ESPACIO.escribir(regs, 0);
        self.ventanas(regs);
        BUS_CONTROL2.cambiar(regs, 0x100, 0);
        memorias.vaciar_hdp();

        ESTADO.cambiar(regs, OCUPADO, OCUPADO);
        VCPU_CONTROL.cambiar(regs, VCPU_MASCARA, VCPU_EN_MARCHA);
        REINICIO.cambiar(regs, PROCESADOR_EN_REINICIO, 0);
        regs.dormir_us(100_000);
        let cargado = Self::esperar_firmware(regs);
        ESTADO.cambiar(regs, OCUPADO, 0);
        cargado
    }

    fn ventanas(&self, regs: &dyn Registros) {
        let base = self.memoria.direccion();
        // La pila y los datos van en la misma memoria, uno tras otro; el número
        // de ventana va en los bits 24 y siguientes de su desplazamiento.
        let tres = [
            (self.codigo, 0, VENTANA_CODIGO),
            (base, 1 << 24, PILA as u32),
            (base, PILA as u32 | 2 << 24, DATOS as u32),
        ];
        for (((baja, alta), (desde_reg, largo_reg)), (direccion, desde, largo)) in BASES.into_iter().zip(VENTANAS).zip(tres) {
            baja.escribir(regs, (direccion >> 8) as u32);
            alta.escribir(regs, (direccion >> 40) as u32 & 0xff);
            desde_reg.escribir(regs, desde);
            largo_reg.escribir(regs, largo);
        }
    }

    fn esperar_firmware(regs: &dyn Registros) -> R<()> {
        for _ in 0..INTENTOS {
            for _ in 0..100 {
                if ESTADO.leer(regs) & FIRMWARE_CARGADO != 0 {
                    return Ok(());
                }
                regs.dormir_us(10_000);
            }
            REINICIO.cambiar(regs, PROCESADOR_EN_REINICIO, PROCESADOR_EN_REINICIO);
            regs.dormir_us(10_000);
            REINICIO.cambiar(regs, PROCESADOR_EN_REINICIO, 0);
            regs.dormir_us(10_000);
        }
        Err(Falla::nueva("video: el procesador del codificador no arrancó su microcódigo"))
    }

    fn detener(&mut self, regs: &dyn Registros) -> R<()> {
        VCPU_CONTROL.cambiar(regs, VCPU_MASCARA, 0);
        REINICIO.cambiar(regs, PROCESADOR_EN_REINICIO, PROCESADOR_EN_REINICIO);
        ESTADO.escribir(regs, 0);
        self.corriente.poner(regs, false)
    }

    pub fn apagar(&mut self, regs: &dyn Registros) -> R<()> {
        if !self.encendido {
            return Ok(());
        }
        self.encendido = false;
        self.detener(regs)
    }

    /// Manda unas órdenes de codificar, escritas en `bufer`, y da su número.
    pub fn codificar(&mut self, regs: &dyn Registros, memorias: &Memorias, bufer: &dyn Bufer, ordenes: &[u32]) -> R<u32> {
        if ordenes.len() * 4 > bufer.largo() {
            return Err(Falla::nueva(format!("video: las órdenes del codificador miden {} palabras y no caben", ordenes.len())));
        }
        for (i, p) in ordenes.iter().enumerate() {
            poner32(bufer, i * 4, *p);
        }
        let numero = self.anillo.codificacion_con_espacio(bufer.direccion(), ordenes.len() as u32);
        memorias.vaciar_hdp();
        ANILLO_ESCRITURA.escribir(regs, self.anillo.escritura());
        Ok(numero)
    }

    /// El número del último trabajo terminado.
    pub fn codificado(&self, regs: &dyn Registros) -> u32 {
        invalidar_hdp(regs);
        self.anillo.hecho()
    }
}
