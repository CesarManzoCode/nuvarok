//! Lo que la gráfica pone para la cámara de su ISP4 (`PuertaIsp`): los registros
//! de su ventana, la memoria en la GART, el firmware por el PSP, la corriente y
//! los relojes por la SMU y la línea del módulo del sensor. Investigación: I-107.
//!
//! No está enganchado al módulo: lo que falta está en la declaración
//! `ctl-camara-isp4`. Las bases de MP1 y la SMU son las de los chips con ISP4
//! (SMU 14.0), que el módulo todavía no maneja.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::buses::gpio::LineaGpio;
use controlador::familias::camara::{PuertaIsp, REGISTROS_ISP};
use controlador::remoto::acpi::FuenteGpio;
use controlador::{Causa, Fallo};
use nv::Memoria;
use nv::manija::Fijacion;

use crate::gmc::v9::gart::{Gart, PAGINA};
use crate::interfaz::{Bloque, Falla, R, Registros};

/// Alineación de lo que el ISP tiene en la GART.
const ALINEACION: u64 = 32 * 1024;

// Registros del ISP (desplazamiento en bytes en la BAR de registros).
const REINICIO: u32 = 0x6_2000;
const REINICIO_CCPU: u32 = 1;
const CCPU: u32 = 0x6_2054;
const CCPU_DETENIDA: u32 = 0x0004_0000;

// Buzón de la SMU 14.0 (MP1, base 0; en palabras).
const SMU_MENSAJE: usize = 0x0282;
const SMU_ARGUMENTO: usize = 0x0292;
const SMU_RESPUESTA: usize = 0x029a;
const SMU_QUITAR_ISP: u32 = 0x29;
const SMU_DAR_ISP: u32 = 0x2a;
const SMU_MINIMO_ICLK: u32 = 0x2b;
const SMU_MINIMO_XCLK: u32 = 0x2c;
const SMU_PLAZO_US: u64 = 2_000_000;
/// Todas las partes (*tiles*) del ISP.
const PARTES: u32 = 0x7ff;
const RELOJ_MHZ: u32 = 788;

// La línea que enciende el módulo del sensor: `AMDI0030:00`, activa en alto.
const GPIO_CONTROLADOR: &str = "\\_SB.GPIO";
const GPIO_SENSOR: u32 = 85;
/// Lo que el sensor apagado espera antes de poder encenderse.
const SENSOR_APAGADO_US: u64 = 20_000;

/// Lo que pide al resto del módulo en cada llamada.
pub struct Piezas<'a> {
    pub regs: &'a dyn Registros,
    pub gart: &'a Gart,
    /// Fija para DMA los primeros bytes (páginas enteras) de una memoria ajena y
    /// escribe la dirección de bus de cada página.
    pub fijar: &'a dyn Fn(&Memoria, u64, &mut [u64]) -> R<Fijacion>,
    /// Carga por el PSP el microcódigo del ISP (pieza `Isp`).
    pub cargar: &'a dyn Fn(&[u8]) -> R<()>,
    /// El archivo `amdgpu/isp_4_1_1.bin` entero.
    pub firmware: &'a [u8],
    pub gpio: &'a dyn FuenteGpio,
}

/// Lo que dura entre llamadas. Vive en el módulo.
#[derive(Default)]
pub struct Isp {
    mapas: Vec<Mapa>,
    /// Lo que la GART no confirmó haber soltado: sigue fijado.
    retenidas: Vec<Fijacion>,
    cargado: bool,
    linea: Option<Box<dyn LineaGpio>>,
    encendido: bool,
}

struct Mapa {
    /// La que ve el ISP.
    direccion: u64,
    /// El tramo entero de la GART, con el relleno.
    base: u64,
    paginas: usize,
    fijacion: Fijacion,
}

/// La puerta, mientras dura la llamada del servicio.
pub struct Puerta<'a> {
    pub isp: &'a mut Isp,
    pub piezas: Piezas<'a>,
}

fn fallo(f: Falla) -> Fallo {
    Fallo::nuevo(Causa::Protocolo, f.texto)
}

/// El microcódigo dentro del archivo de AMD: la cabecera común dice dónde empieza
/// (byte 24) y cuánto mide (byte 20).
fn microcodigo(archivo: &[u8]) -> Result<&[u8], Fallo> {
    let campo = |en: usize| archivo.get(en..en + 4).and_then(|b| b.try_into().ok()).map(u32::from_le_bytes);
    campo(24)
        .zip(campo(20))
        .and_then(|(desde, largo)| {
            let desde = desde as usize;
            archivo.get(desde..desde.checked_add(largo as usize)?)
        })
        .filter(|d| !d.is_empty())
        .ok_or_else(|| Fallo::protocolo("amdgpu/isp_4_1_1.bin: la cabecera no cuadra con el archivo"))
}

/// Mapea `bus` de modo que su primera página caiga en una dirección alineada a
/// 32 KiB. La GART reparte el primer hueco que alcanza: reservar las páginas de
/// más dice dónde caería, y el mismo pedido vuelve a dar lo mismo. Devuelve el
/// tramo, sus páginas y la dirección alineada; con el error, si la GART pudo
/// quedarse viendo esa memoria.
fn alinear(gart: &Gart, bus: &[u64]) -> Result<(u64, usize, u64), (Falla, bool)> {
    let relleno = (ALINEACION / PAGINA - 1) as usize;
    let Some(&primera) = bus.first() else { return Err((Falla::nueva("ISP: nada que poner en la GART"), false)) };
    // El relleno repite la primera página: nadie lo usa.
    let mut paginas = alloc::vec![primera; bus.len().saturating_add(relleno)];
    let tanteo = gart.mapear(&paginas).map_err(|e| (e, false))?;
    gart.desmapear(tanteo, paginas.len()).map_err(|e| (e, true))?;
    let salto = ((tanteo.next_multiple_of(ALINEACION) - tanteo) / PAGINA) as usize;
    for (destino, &pagina) in paginas.iter_mut().skip(salto).zip(bus) {
        *destino = pagina;
    }
    let base = gart.mapear(&paginas).map_err(|e| (e, false))?;
    let direccion = base.saturating_add(salto as u64 * PAGINA);
    if !direccion.is_multiple_of(ALINEACION) {
        let retener = gart.desmapear(base, paginas.len()).is_err();
        return Err((Falla::nueva(format!("ISP: la GART dio {base:#x}, sin la alineación esperada")), retener));
    }
    Ok((base, paginas.len(), direccion))
}

impl Puerta<'_> {
    fn registro(&self, registro: u32) -> Result<u32, Fallo> {
        if !self.isp.encendido {
            return Err(Fallo::nuevo(Causa::Suspendido, "el ISP está apagado"));
        }
        if !REGISTROS_ISP.contains(&registro) || !registro.is_multiple_of(4) {
            return Err(Fallo::nuevo(Causa::Argumento, format!("el registro {registro:#x} no es del ISP")));
        }
        Ok(registro / 4)
    }

    fn cambiar_absoluto(&self, registro: u32, bits: u32) {
        let regs = self.piezas.regs;
        let v = regs.leer_absoluto(registro / 4);
        regs.escribir_absoluto(registro / 4, v | bits);
    }

    /// Un mensaje a la SMU. El buzón es uno solo: primero debe haber contestado
    /// el anterior.
    fn smu(&self, mensaje: u32, argumento: u32) -> Result<(), Fallo> {
        let regs = self.piezas.regs;
        let esperar = || {
            let mut pasado = 0;
            loop {
                let v = regs.leer(Bloque::Mp1, 0, SMU_RESPUESTA);
                if v != 0 {
                    return Ok(v);
                }
                if pasado >= SMU_PLAZO_US {
                    return Err(Fallo::plazo(&format!("SMU: mensaje {mensaje:#x} ({argumento:#x})")));
                }
                regs.pausa_us(10);
                pasado += 10;
            }
        };
        esperar()?;
        regs.escribir(Bloque::Mp1, 0, SMU_RESPUESTA, 0);
        regs.escribir(Bloque::Mp1, 0, SMU_ARGUMENTO, argumento);
        regs.escribir(Bloque::Mp1, 0, SMU_MENSAJE, mensaje);
        match esperar()? {
            1 => Ok(()),
            r => Err(Fallo::nuevo(Causa::Rechazado, format!("SMU: el mensaje {mensaje:#x} ({argumento:#x}) respondió {r:#x}"))),
        }
    }

    fn dar_corriente(&self) -> Result<(), Fallo> {
        self.smu(SMU_DAR_ISP, PARTES)?;
        self.smu(SMU_MINIMO_ICLK, RELOJ_MHZ)?;
        self.smu(SMU_MINIMO_XCLK, RELOJ_MHZ)
    }
}

impl PuertaIsp for Puerta<'_> {
    fn leer(&self, registro: u32) -> Result<u32, Fallo> {
        let palabra = self.registro(registro)?;
        Ok(self.piezas.regs.leer_absoluto(palabra))
    }

    fn escribir(&self, registro: u32, valor: u32) -> Result<(), Fallo> {
        let palabra = self.registro(registro)?;
        self.piezas.regs.escribir_absoluto(palabra, valor);
        Ok(())
    }

    fn mapear(&mut self, memoria: &Memoria, largo: usize) -> Result<u64, Fallo> {
        let paginas = (largo as u64).div_ceil(PAGINA);
        let n = usize::try_from(paginas).ok().filter(|&n| n != 0);
        let n = n.ok_or_else(|| Fallo::nuevo(Causa::Argumento, "ISP: un largo sin sentido"))?;
        let mut bus = alloc::vec![0u64; n];
        let fijacion = (self.piezas.fijar)(memoria, paginas * PAGINA, &mut bus).map_err(fallo)?;
        match alinear(self.piezas.gart, &bus) {
            Ok((base, paginas, direccion)) => {
                self.isp.mapas.push(Mapa { direccion, base, paginas, fijacion });
                Ok(direccion)
            }
            Err((e, retener)) => {
                if retener {
                    self.isp.retenidas.push(fijacion);
                }
                Err(fallo(e))
            }
        }
    }

    fn desmapear(&mut self, direccion: u64) {
        let Some(i) = self.isp.mapas.iter().position(|m| m.direccion == direccion) else { return };
        let m = self.isp.mapas.swap_remove(i);
        if self.piezas.gart.desmapear(m.base, m.paginas).is_err() {
            self.isp.retenidas.push(m.fijacion);
        }
    }

    fn encender(&mut self) -> Result<(), Fallo> {
        if self.isp.encendido {
            return Ok(());
        }
        if !self.isp.cargado {
            (self.piezas.cargar)(microcodigo(self.piezas.firmware)?).map_err(|e| fallo(e).en("cargar el firmware del ISP"))?;
            self.isp.cargado = true;
        }
        if self.isp.linea.is_none() {
            let linea = self.piezas.gpio.tomar(&[String::from(GPIO_CONTROLADOR)], GPIO_SENSOR);
            let linea = linea.map_err(|e| e.en("la línea que enciende el sensor"))?;
            linea.escribir(false)?;
            self.piezas.regs.dormir_us(SENSOR_APAGADO_US);
            self.isp.linea = Some(linea);
        }
        let r = self.dar_corriente().and_then(|()| match &self.isp.linea {
            Some(linea) => linea.escribir(true),
            None => Ok(()),
        });
        if r.is_err() {
            // El fallo que importa es el primero.
            let _ = self.smu(SMU_QUITAR_ISP, PARTES);
        }
        self.isp.encendido = r.is_ok();
        r
    }

    fn apagar(&mut self) -> Result<(), Fallo> {
        if !self.isp.encendido {
            return Ok(());
        }
        // Con su procesador detenido ya no toca la memoria.
        self.cambiar_absoluto(CCPU, CCPU_DETENIDA);
        self.piezas.regs.pausa_us(100);
        self.cambiar_absoluto(REINICIO, REINICIO_CCPU);
        self.isp.encendido = false;
        let corriente = self.smu(SMU_QUITAR_ISP, PARTES);
        let sensor = match &self.isp.linea {
            Some(linea) => linea.escribir(false),
            None => Ok(()),
        };
        self.piezas.regs.dormir_us(SENSOR_APAGADO_US);
        corriente.and(sensor)
    }

    fn olvidar(&mut self) {
        self.isp.cargado = false;
        self.isp.encendido = false;
    }
}
