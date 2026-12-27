//! El motor de video en marcha: energía, microcódigo, memoria, anillo y
//! reinicio. La secuencia es una para todas las generaciones; los registros
//! (`registros`) y unos pocos pasos cambian con ellas. Se maneja la primera
//! instancia del motor y va un trabajo a la vez.

use alloc::format;
use alloc::string::String;

use super::anillo::{para_la_cola, Anillo, BYTES, Clase, Internos};
use super::carga::{self, Pieza};
use super::generacion::Generacion;
use super::registros::Registros as Mapa;
use crate::base::chips::Version;
use crate::base::memoria::{BuferVideo, Memorias};
use crate::motor::motores::Motores;
use crate::gpu::registros::{Reg, invalidar_hdp, limpiar, poner32, sacar32};
use crate::interfaz::{Bloque, Bufer, Falla, R, Registros};
use crate::smu::video::CorrienteVideo;

const PILA: u64 = 128 << 10;
const CONTEXTO: u64 = 512 << 10;
/// La memoria que se comparte con el microcódigo.
const COMPARTIDA: u64 = 4096;
const PLAZO_US: u64 = 500_000;
/// Cuántas veces se le da un segundo al procesador del motor para arrancar.
const INTENTOS: u32 = 5;

/// GB_ADDR_CONFIG del motor gráfico 9.
const REPARTO_GRAFICO: Reg = Reg(Bloque::Gc, 0, 0x63e);

// Bits, iguales en todas las generaciones.
const OCUPADO: u32 = 0x4;
const EN_REPOSO: u32 = 0x2;
const EN_REPOSO_MASCARA: u32 = 0x7;
const CORRIENDO: u32 = 0x2;
/// VCPU_CNTL: reloj encendido y, desde VCN 3, el procesador en reinicio.
const RELOJ_VCPU: u32 = 0x200;
const VCPU_DETENIDO: u32 = 0x1000_0000;
const AVISOS_DEL_VCPU: u32 = 0x2;
/// LMI_CTRL: esperar a las escrituras, urgentes aparte y memoria coherente.
const LMI_ENCENDIDO: u32 = 0x100 | 0x1000 | 0x2000 | 0x20_0000;
const LMI_FRENADO: u32 = 0x100;
const REINICIO_LMI: u32 = 0x4;
const REINICIO_VCPU: u32 = 0x8;
const REINICIO_UMC: u32 = 0x2000;
const ARBITRO_SIN_VCPU: u32 = 0x8;
const COLA_1_HABILITADA: u32 = 0x4;
/// Bits de la memoria compartida (`present_flag_0`).
const HAY_COLA_UNICA: u32 = 1 << 2;
const HAY_ANILLO: u32 = 1 << 6;
const HAY_COLAS_SEPARADAS: u32 = 1 << 8;
const HAY_ANILLO_DE_PROGRAMA: u32 = 1 << 9;
const HAY_DATOS_DEL_SMU: u32 = 1 << 11;
/// La cola se está reprogramando.
const COLA_EN_REINICIO: u32 = 1;

// Lo propio de UVD 7: su memoria, sus registros y sus bits.
const UVD_MONTICULO: u64 = 256 << 10;
const UVD_PILA: u64 = 200 << 10;
const UVD_SESIONES: u64 = 40;
const UVD_SESION: u64 = 50 << 10;
/// Los primeros bytes del microcódigo, que la ventana no cuenta.
const UVD_SIN_CABECERA: u32 = 256;
const UVD_MODO_SIN_ENERGIA: u32 = 0x4;
const UVD_RELOJ_DINAMICO: u32 = 0x1;
/// Todo en reinicio: decodificador, bus, anillo, procesador y unidades.
const UVD_REINICIO_TOTAL: u32 = 0x1 | 0x2 | 0x4 | 0x8 | 0x20 | 0x40 | 0x80 | 0x2000;
/// LMI_CTRL: temporizador de escrituras, coherencia y modo de peticiones.
const UVD_LMI: u32 = 0x40 | 0x100 | 0x200 | 0x2000 | 0x10_0000 | 0x20_0000;
const UVD_AVISOS: u32 = 0x2 | 0x4;
const UVD_ANILLO_PARADO: u32 = 0x1101_0101;

/// Lo que hace falta saber para preparar el motor de un chip.
pub struct Modelo<'a> {
    pub version: Version,
    pub generacion: Generacion,
    pub integrada: bool,
    /// El número del bloque de gráficos es 9: comparte su reparto de memoria.
    pub graficos9: bool,
    /// El archivo del microcódigo, para nombrarlo, y su contenido.
    pub nombre: &'a str,
    pub archivo: &'a [u8],
}

pub struct Motor {
    generacion: Generacion,
    version: Version,
    integrada: bool,
    graficos9: bool,
    /// La base del segmento 1, que VCN 1 usa dentro de su anillo.
    base: u32,
    mapa: &'static Mapa,
    /// Pila, contexto y memoria compartida del procesador del motor.
    memoria: BuferVideo,
    anillo: Anillo,
    /// El de codificar, aparte, de VCN 1 a 3; desde VCN 4 es la cola única.
    anillo_cod: Option<Anillo>,
    /// Dónde dejó el PSP el microcódigo, y lo que ocupa su ventana.
    codigo: u64,
    largo_codigo: u32,
    corriente: CorrienteVideo,
    encendido: bool,
}

fn vcn(registro: u32) -> Reg {
    Reg(Bloque::Vcn, 1, registro)
}

/// Cambia un byte de un búfer que solo se escribe por palabras.
fn poner8(b: &dyn Bufer, desde: usize, valor: u32) {
    let (palabra, bit) = (desde & !3, (desde & 3) * 8);
    let v = sacar32(b, palabra) & !(0xff << bit);
    poner32(b, palabra, v | (valor & 0xff) << bit);
}

impl Motor {
    pub fn nuevo(
        base: Option<u32>,
        memorias: &Memorias,
        motores: Option<&Motores>,
        modelo: &Modelo<'_>,
        corriente: CorrienteVideo,
    ) -> R<Motor> {
        // La base del segmento 1 sale de la tabla de descubrimiento.
        let base = base.ok_or_else(|| Falla::nueva("video: la tabla del chip no dice dónde está su motor"))?;
        let codigo = carga::codigo(modelo.nombre, modelo.archivo)?;
        // Detrás del código van la firma y relleno que el procesador lee.
        let uvd = modelo.generacion == Generacion::Uvd7;
        let extra = if modelo.generacion.cola_unica() || uvd { 8 } else { 4 };
        let mut largo_codigo = u32::try_from((codigo.len() + extra).next_multiple_of(4096))
            .map_err(|_| Falla::nueva(format!("video: «{}» es demasiado grande", modelo.nombre)))?;
        if uvd {
            largo_codigo -= UVD_SIN_CABECERA;
        }
        let memoria = if uvd { UVD_MONTICULO + UVD_PILA + UVD_SESIONES * UVD_SESION } else { PILA + CONTEXTO + COMPARTIDA };
        let direccion = carga::psp_cargar_video(motores, if uvd { Pieza::Uvd } else { Pieza::Vcn }, codigo)?;
        Ok(Motor {
            base,
            generacion: modelo.generacion,
            version: modelo.version,
            integrada: modelo.integrada,
            graficos9: modelo.graficos9,
            mapa: modelo.generacion.registros(),
            memoria: memorias.reservar_video(memoria as usize, 4096)?,
            anillo: Anillo::nuevo(memorias)?,
            anillo_cod: if modelo.generacion.cola_unica() { None } else { Some(Anillo::nuevo(memorias)?) },
            codigo: direccion,
            largo_codigo,
            corriente,
            encendido: false,
        })
    }

    pub fn encendido(&self) -> bool {
        self.encendido
    }

    /// Lo que dicen sus registros, para los fallos.
    pub fn estado(&self, regs: &dyn Registros) -> String {
        let (lectura, escritura) = match self.mapa.anillo_dec {
            Some([_, _, _, l, e]) => (l, e),
            None => (self.mapa.cola[3], self.mapa.cola[4]),
        };
        let codificacion = self.anillo_cod.as_ref().map(|a| {
            let [.., l, e] = self.mapa.cola;
            format!(
                ", codificación leído {:#x} de {:#x}, último {}",
                vcn(l).leer(regs),
                vcn(e).leer(regs),
                a.hecho()
            )
        });
        format!(
            "estado {:#x}, LMI {}, anillo leído {:#x} de {:#x}, último trabajo {}{}",
            vcn(self.mapa.estado).leer(regs),
            // UVD 7 no tiene ese registro.
            if self.generacion == Generacion::Uvd7 {
                String::from("—")
            } else {
                format!("{:#x}", vcn(self.mapa.lmi_estado).leer(regs))
            },
            vcn(lectura).leer(regs),
            vcn(escritura).leer(regs),
            self.anillo.hecho(),
            codificacion.unwrap_or_default()
        )
    }

    pub fn encender(&mut self, regs: &dyn Registros, memorias: &Memorias) -> R<()> {
        if self.encendido {
            return Ok(());
        }
        // Sin energía los demás registros no contestan.
        self.corriente.poner(regs, true)?;
        let arrancado = if self.generacion == Generacion::Uvd7 {
            self.iniciar_uvd(regs, memorias)
        } else {
            self.iniciar(regs, memorias)
        };
        match arrancado {
            Ok(()) => {
                self.encendido = true;
                Ok(())
            }
            Err(f) => {
                let estado = self.estado(regs);
                let apagado = self.detener(regs).err();
                Err(Falla::nueva(match apagado {
                    Some(g) => format!("{f} ({estado}); y al apagarlo: {g}"),
                    None => format!("{f} ({estado})"),
                }))
            }
        }
    }

    /// Pone todos los dominios del motor con corriente fija.
    fn alimentar(&self, regs: &dyn Registros) -> R<()> {
        if let Some((config, estado)) = self.mapa.pgfsm {
            // Dos bits por dominio: 10 dominios en VCN 1 y 2, 15 desde VCN 3.
            let (encender, mascara) = match self.generacion {
                Generacion::V1 | Generacion::V2 => (0x5_5555, 0xf_ffff),
                _ => (0x1555_5555, 0x3f3f_ffff),
            };
            vcn(config).escribir(regs, encender);
            vcn(estado).esperar(regs, "encendido de los dominios del video", mascara, 0, PLAZO_US)?;
        }
        if let Some((config, estado)) = self.mapa.dldo {
            for (pedir, apagado) in [(1 << 6, 0x8), (1 << 8, 0x10), (1 << 10, 0x20), (1 << 12, 0x40)] {
                vcn(config).escribir(regs, pedir);
                vcn(estado).esperar(regs, "encendido por etapas del video", apagado, 0, PLAZO_US)?;
            }
        }
        vcn(self.mapa.energia).cambiar(regs, 0x103, 0);
        Ok(())
    }

    /// Los relojes sin cortes mientras trabaja.
    fn relojes(&self, regs: &dyn Registros) {
        let m = self.mapa;
        // DYN_CLOCK_MODE, CLK_GATE_DLY_TIMER y CLK_OFF_DELAY.
        let v = vcn(m.reloj_control).leer(regs) & !1;
        vcn(m.reloj_control).escribir(regs, v | 1 << 2 | 4 << 6);
        let (cortes, modos) = match self.generacion {
            Generacion::V1 | Generacion::V2 => (0xf_ffff, 0x7fff_f800),
            _ => (0x7_ffff, 0x3fff_f800),
        };
        vcn(m.reloj_cortes).cambiar(regs, cortes, 0);
        vcn(m.reloj_control).cambiar(regs, modos, 0);
        vcn(m.reloj2_cortes).cambiar(regs, 0x1fef_ffff, 0x1fef_ffff);
        vcn(m.reloj2_control).cambiar(regs, 0x3ff, 0);
    }

    /// Las ventanas de memoria del procesador del motor.
    fn ventanas(&self, regs: &dyn Registros) {
        let m = self.mapa;
        let base = self.memoria.direccion();
        let poner = |baja: u32, alta: u32, direccion: u64| {
            vcn(baja).escribir(regs, direccion as u32);
            vcn(alta).escribir(regs, (direccion >> 32) as u32);
        };
        let ventanas = [
            (self.codigo, self.largo_codigo),
            (base, PILA as u32),
            (base + PILA, CONTEXTO as u32),
        ];
        for (i, ((baja, alta), (direccion, largo))) in m.ventanas.into_iter().zip(ventanas).enumerate() {
            poner(baja, alta, direccion);
            vcn(m.ventana_desde + i as u32 * 2).escribir(regs, 0);
            vcn(m.ventana_desde + i as u32 * 2 + 1).escribir(regs, largo);
        }
        if let Some((baja, alta, desde)) = m.compartida {
            poner(baja, alta, base + PILA + CONTEXTO);
            vcn(desde).escribir(regs, 0);
            vcn(desde + 1).escribir(regs, COMPARTIDA as u32);
        }
        if !self.graficos9 {
            return;
        }
        let reparto = REPARTO_GRAFICO.leer(regs);
        if let Some(r) = m.reparto {
            vcn(r).escribir(regs, reparto);
        }
        if self.generacion == Generacion::V1 {
            // VCN 1 tiene uno por cada unidad que lee o escribe imágenes, y
            // pide permiso para las escrituras de registros por el anillo.
            for r in [0x3d3, 0x3d4, 0x3d5, 0x3d2, 0x192, 0x184, 0x1c5, 0x186, 0x193, 0x185] {
                vcn(r).escribir(regs, reparto);
            }
            vcn(0x5ac).escribir(regs, 0x10);
            vcn(0x5ab).cambiar(regs, 0x3, 0x3);
        }
    }

    fn compartida(&self) {
        let desde = (PILA + CONTEXTO) as usize;
        limpiar(&self.memoria, desde, COMPARTIDA as usize);
        let marcar = |bits: u32| poner32(&self.memoria, desde, bits);
        match self.generacion {
            Generacion::Uvd7 | Generacion::V1 => {}
            Generacion::V2 => marcar(HAY_COLAS_SEPARADAS),
            Generacion::V3 => {
                marcar(HAY_ANILLO | HAY_COLAS_SEPARADAS | HAY_ANILLO_DE_PROGRAMA | HAY_DATOS_DEL_SMU);
                // smu_interface_type.
                let tipo = match self.version {
                    (3, 1, 2) => 2,
                    (3, 1, 1) => 1,
                    _ => 0,
                };
                poner8(&self.memoria, desde + 88, tipo);
            }
            Generacion::V4 | Generacion::V405 | Generacion::V5 => {
                marcar(HAY_COLA_UNICA | HAY_DATOS_DEL_SMU);
                // La cola única está en uso, y si la gráfica es integrada.
                poner8(&self.memoria, desde + 16, 1);
                poner8(&self.memoria, desde + 120, u32::from(self.integrada));
            }
        }
    }

    /// El estado de la cola en la memoria compartida (de decodificación en VCN
    /// 2 y 3, única desde VCN 4).
    fn modo_de_cola(&self, valor: u32) {
        let desde = (PILA + CONTEXTO) as usize;
        match self.generacion {
            Generacion::Uvd7 | Generacion::V1 => {}
            Generacion::V2 | Generacion::V3 => poner8(&self.memoria, desde + 57, valor),
            _ => poner8(&self.memoria, desde + 17, valor),
        }
    }

    fn arrancar_vcpu(&self, regs: &dyn Registros) -> R<()> {
        let m = self.mapa;
        if matches!(self.generacion, Generacion::V1 | Generacion::V2) {
            vcn(m.reinicio).cambiar(regs, REINICIO_VCPU, 0);
            vcn(m.lmi_control2).cambiar(regs, LMI_FRENADO, 0);
            vcn(m.reinicio).cambiar(regs, REINICIO_LMI | REINICIO_UMC, 0);
        } else {
            vcn(m.lmi_control2).cambiar(regs, LMI_FRENADO, 0);
            vcn(m.reinicio).cambiar(regs, REINICIO_LMI | REINICIO_UMC, 0);
            if let Some(a) = m.arbitraje {
                vcn(a).cambiar(regs, ARBITRO_SIN_VCPU, 0);
            }
            vcn(m.vcpu_control).cambiar(regs, VCPU_DETENIDO, 0);
        }
        for intento in 1..=INTENTOS {
            for _ in 0..100 {
                if vcn(m.estado).leer(regs) & CORRIENDO != 0 {
                    return Ok(());
                }
                regs.dormir_us(10_000);
            }
            if intento < INTENTOS {
                let (reg, bit) = match self.generacion {
                    Generacion::V1 | Generacion::V2 => (m.reinicio, REINICIO_VCPU),
                    _ => (m.vcpu_control, VCPU_DETENIDO),
                };
                vcn(reg).cambiar(regs, bit, bit);
                regs.dormir_us(10_000);
                vcn(reg).cambiar(regs, bit, 0);
                regs.dormir_us(10_000);
            }
        }
        Err(Falla::nueva("video: el procesador del motor no arrancó su microcódigo"))
    }

    fn iniciar(&mut self, regs: &dyn Registros, memorias: &Memorias) -> R<()> {
        let m = self.mapa;
        self.alimentar(regs)?;
        vcn(m.estado).cambiar(regs, OCUPADO, OCUPADO);
        self.relojes(regs);
        vcn(m.vcpu_control).cambiar(regs, RELOJ_VCPU, RELOJ_VCPU);
        vcn(m.avisos).cambiar(regs, AVISOS_DEL_VCPU, 0);
        vcn(m.lmi_control).cambiar(regs, LMI_ENCENDIDO, LMI_ENCENDIDO);
        if let Some([control, a, b, sel]) = m.mezcla {
            // REPLACEMENT_MODE = 2 y las entradas de los multiplexores en orden.
            vcn(control).cambiar(regs, 0x38, 2 << 3);
            vcn(a).escribir(regs, 0x040c_2040);
            vcn(b).escribir(regs, 0x040c_2040);
            vcn(sel).escribir(regs, 1 << 3 | 2 << 6);
        }
        self.compartida();
        self.ventanas(regs);
        memorias.vaciar_hdp();
        self.arrancar_vcpu(regs)?;
        vcn(m.avisos).cambiar(regs, AVISOS_DEL_VCPU, AVISOS_DEL_VCPU);
        vcn(m.estado).cambiar(regs, OCUPADO, 0);
        self.programar_anillo(regs, memorias);
        Ok(())
    }

    fn programar_anillo(&mut self, regs: &dyn Registros, memorias: &Memorias) {
        let m = self.mapa;
        let base = self.anillo.direccion();
        self.anillo.reiniciar(0);
        match m.anillo_dec {
            Some([control, baja, alta, lectura, escritura]) => {
                if let Some(vmid) = m.anillo_dec_vmid {
                    vcn(vmid).escribir(regs, 0);
                }
                // BUFSZ = log2 de los bytes; BLKSZ = 1, sin buscar solo, sin
                // escribir el puntero de lectura y con este escribible.
                vcn(control).escribir(regs, BYTES.trailing_zeros() | 1 << 8 | 1 << 16 | 1 << 24 | 1 << 28);
                self.modo_de_cola(COLA_EN_REINICIO);
                vcn(baja).escribir(regs, base as u32);
                vcn(alta).escribir(regs, (base >> 32) as u32);
                vcn(lectura).escribir(regs, 0);
                vcn(m.borrador2).escribir(regs, 0);
                let donde = vcn(lectura).leer(regs);
                self.anillo.reiniciar(donde);
                vcn(escritura).escribir(regs, self.anillo.escritura());
            }
            None => {
                let [baja, alta, largo, lectura, escritura] = m.cola;
                if let Some(habilitar) = m.cola_habilitar {
                    vcn(habilitar).cambiar(regs, COLA_1_HABILITADA, 0);
                }
                self.modo_de_cola(COLA_EN_REINICIO);
                vcn(baja).escribir(regs, base as u32);
                vcn(alta).escribir(regs, (base >> 32) as u32);
                vcn(largo).escribir(regs, BYTES / 4);
                vcn(lectura).escribir(regs, 0);
                vcn(escritura).escribir(regs, 0);
                let donde = vcn(lectura).leer(regs);
                self.anillo.reiniciar(donde);
                vcn(escritura).escribir(regs, self.anillo.escritura());
                if let Some(habilitar) = m.cola_habilitar {
                    vcn(habilitar).cambiar(regs, COLA_1_HABILITADA, COLA_1_HABILITADA);
                }
            }
        }
        self.modo_de_cola(0);
        self.programar_codificacion(regs);
        memorias.vaciar_hdp();
    }

    /// El anillo de codificación de UVD 7 y de VCN 1 a 3.
    fn programar_codificacion(&mut self, regs: &dyn Registros) {
        let [baja, alta, largo, lectura, escritura] = self.mapa.cola;
        // encode_generalpurpose_queue_mode, desde VCN 2.
        let modo = (PILA + CONTEXTO) as usize + 58;
        let compartida = matches!(self.generacion, Generacion::V2 | Generacion::V3);
        let Some(anillo) = self.anillo_cod.as_mut() else { return };
        anillo.reiniciar(0);
        if compartida {
            poner8(&self.memoria, modo, COLA_EN_REINICIO);
        }
        vcn(lectura).escribir(regs, 0);
        vcn(escritura).escribir(regs, 0);
        let base = anillo.direccion();
        vcn(baja).escribir(regs, base as u32);
        vcn(alta).escribir(regs, (base >> 32) as u32);
        vcn(largo).escribir(regs, BYTES / 4);
        if compartida {
            poner8(&self.memoria, modo, 0);
        }
    }

    /// Manda unas órdenes de codificar, escritas en `bufer`, y da su número.
    pub fn codificar(&mut self, regs: &dyn Registros, memorias: &Memorias, bufer: &dyn Bufer, ordenes: &[u32]) -> R<u32> {
        let unica = self.generacion.cola_unica();
        let ib = if unica { para_la_cola(ordenes) } else { ordenes.to_vec() };
        if ib.len() * 4 > bufer.largo() {
            return Err(Falla::nueva(format!("video: las órdenes del codificador miden {} palabras y no caben", ib.len())));
        }
        for (i, p) in ib.iter().enumerate() {
            poner32(bufer, i * 4, *p);
        }
        let largo = ib.len() as u32;
        let uvd = self.generacion == Generacion::Uvd7;
        let (numero, puntero, hasta) = match self.anillo_cod.as_mut() {
            Some(a) if uvd => (a.codificacion_con_espacio(bufer.direccion(), largo), self.mapa.cola[4], a.escritura()),
            Some(a) => (a.codificacion(bufer.direccion(), largo), self.mapa.cola[4], a.escritura()),
            None if unica => {
                let n = self.anillo.cola_con(bufer.direccion(), largo);
                (n, self.mapa.cola[4], self.anillo.escritura())
            }
            None => return Err(Falla::nueva("video: este motor no codifica")),
        };
        memorias.vaciar_hdp();
        vcn(puntero).escribir(regs, hasta);
        Ok(numero)
    }

    /// El número del último trabajo de codificar terminado.
    pub fn codificado(&self, regs: &dyn Registros) -> u32 {
        invalidar_hdp(regs);
        self.anillo_cod.as_ref().unwrap_or(&self.anillo).hecho()
    }

    /// Manda un trabajo y devuelve su número. `cuadro` distingue decodificar de
    /// abrir o cerrar la sesión.
    pub fn enviar(&mut self, regs: &dyn Registros, memorias: &Memorias, buferes: &[(Clase, u64)], cuadro: bool) -> u32 {
        let numero = match self.mapa.anillo_dec {
            Some(_) => {
                let internos = Internos::de(self.generacion, self.base);
                let uvd = self.generacion == Generacion::Uvd7;
                let del_controlador = !uvd && self.generacion != Generacion::V1;
                self.anillo.decodificacion(internos, del_controlador, !uvd, buferes, cuadro)
            }
            None => self.anillo.cola(buferes),
        };
        memorias.vaciar_hdp();
        let puntero = match self.mapa.anillo_dec {
            Some([.., escritura]) => escritura,
            None => self.mapa.cola[4],
        };
        vcn(puntero).escribir(regs, self.anillo.escritura());
        numero
    }

    /// El número del último trabajo terminado.
    pub fn hecho(&self, regs: &dyn Registros) -> u32 {
        invalidar_hdp(regs);
        self.anillo.hecho()
    }

    /// Para el motor y le quita la energía. Sigue aunque un paso no conteste, y
    /// devuelve el primer fallo.
    pub fn apagar(&mut self, regs: &dyn Registros) -> R<()> {
        if !self.encendido {
            return Ok(());
        }
        self.encendido = false;
        self.detener(regs)
    }

    /// Las ventanas de memoria de UVD 7: el código donde lo dejó el PSP, el
    /// montículo y la pila con las sesiones.
    fn ventanas_uvd(&self, regs: &dyn Registros) {
        let base = self.memoria.direccion();
        let zonas = [
            (self.codigo, 0, self.largo_codigo),
            (base, 1 << 21, UVD_MONTICULO as u32),
            (base + UVD_MONTICULO, 2 << 21, (UVD_PILA + UVD_SESIONES * UVD_SESION) as u32),
        ];
        for (i, ((baja, alta), (direccion, desde, largo))) in self.mapa.ventanas.into_iter().zip(zonas).enumerate() {
            vcn(baja).escribir(regs, direccion as u32);
            vcn(alta).escribir(regs, (direccion >> 32) as u32);
            vcn(self.mapa.ventana_desde + i as u32 * 2).escribir(regs, desde);
            vcn(self.mapa.ventana_desde + i as u32 * 2 + 1).escribir(regs, largo);
        }
        let reparto = REPARTO_GRAFICO.leer(regs);
        // UVD_UDEC_ADDR_CONFIG, el del filtro y el de sus escrituras.
        for r in [0x3d3, 0x3d4, 0x3d5] {
            vcn(r).escribir(regs, reparto);
        }
        // UVD_GP_SCRATCH4: cuántas sesiones caben.
        vcn(0x538).escribir(regs, UVD_SESIONES as u32);
    }

    fn iniciar_uvd(&mut self, regs: &dyn Registros, memorias: &Memorias) -> R<()> {
        let m = self.mapa;
        vcn(m.energia).cambiar(regs, UVD_MODO_SIN_ENERGIA, 0);
        self.ventanas_uvd(regs);
        vcn(m.reloj_control).cambiar(regs, UVD_RELOJ_DINAMICO, 0);
        vcn(m.avisos).cambiar(regs, AVISOS_DEL_VCPU, 0);
        vcn(m.lmi_control2).cambiar(regs, LMI_FRENADO, LMI_FRENADO);
        regs.dormir_us(1_000);
        vcn(m.reinicio).escribir(regs, UVD_REINICIO_TOTAL);
        regs.dormir_us(5_000);
        vcn(m.lmi_control).escribir(regs, UVD_LMI);
        // LMI_SWAP_CNTL y MP_SWAP_CNTL: sin cambiar el orden de los bytes.
        vcn(0x56d).escribir(regs, 0);
        vcn(0x56f).escribir(regs, 0);
        // MPC_SET_MUXA0/1, MUXB0/1, ALU y MUX.
        for (r, v) in [(0x579, 0x040c_2040), (0x57a, 0), (0x57b, 0x040c_2040), (0x57c, 0), (0x57e, 0), (0x57d, 0x88)] {
            vcn(r).escribir(regs, v);
        }
        vcn(m.reinicio).escribir(regs, REINICIO_VCPU);
        regs.dormir_us(5_000);
        vcn(m.vcpu_control).escribir(regs, RELOJ_VCPU);
        vcn(m.lmi_control2).cambiar(regs, LMI_FRENADO, 0);
        memorias.vaciar_hdp();
        vcn(m.reinicio).escribir(regs, 0);
        regs.dormir_us(10_000);
        self.esperar_uvd(regs)?;
        vcn(m.avisos).cambiar(regs, UVD_AVISOS, UVD_AVISOS);
        vcn(m.estado).cambiar(regs, OCUPADO, 0);

        let Some([control, baja, alta, lectura, escritura]) = m.anillo_dec else { return Ok(()) };
        let base = self.anillo.direccion();
        self.anillo.reiniciar(0);
        // BUFSZ, BLKSZ, sin buscar solo, sin escribir el puntero de lectura y
        // con este escribible.
        let cntl = BYTES.trailing_zeros() | 1 << 8 | 1 << 16 | 1 << 24 | 1 << 28;
        vcn(control).escribir(regs, cntl);
        // RB_WPTR_CNTL y RB_RPTR_ADDR.
        vcn(0x5a6).escribir(regs, 0);
        vcn(0x5aa).escribir(regs, ((base >> 32) as u32) >> 2);
        vcn(baja).escribir(regs, base as u32);
        vcn(alta).escribir(regs, (base >> 32) as u32);
        vcn(lectura).escribir(regs, 0);
        let donde = vcn(lectura).leer(regs);
        self.anillo.reiniciar(donde);
        vcn(escritura).escribir(regs, self.anillo.escritura());
        vcn(control).cambiar(regs, 1 << 16, 0);
        self.programar_codificacion(regs);
        memorias.vaciar_hdp();
        Ok(())
    }

    fn esperar_uvd(&self, regs: &dyn Registros) -> R<()> {
        let m = self.mapa;
        for _ in 0..10 {
            for _ in 0..100 {
                if vcn(m.estado).leer(regs) & CORRIENDO != 0 {
                    return Ok(());
                }
                regs.dormir_us(10_000);
            }
            vcn(m.reinicio).cambiar(regs, REINICIO_VCPU, REINICIO_VCPU);
            regs.dormir_us(10_000);
            vcn(m.reinicio).cambiar(regs, REINICIO_VCPU, 0);
            regs.dormir_us(10_000);
        }
        Err(Falla::nueva("video: el procesador de UVD no arrancó su microcódigo"))
    }

    fn detener_uvd(&self, regs: &dyn Registros) -> R<()> {
        let m = self.mapa;
        if let Some([control, ..]) = m.anillo_dec {
            vcn(control).escribir(regs, UVD_ANILLO_PARADO);
        }
        vcn(m.lmi_control2).cambiar(regs, LMI_FRENADO, LMI_FRENADO);
        regs.dormir_us(1_000);
        vcn(m.reinicio).escribir(regs, REINICIO_VCPU);
        regs.dormir_us(5_000);
        vcn(m.vcpu_control).escribir(regs, 0);
        vcn(m.lmi_control2).cambiar(regs, LMI_FRENADO, 0);
        self.corriente.poner(regs, false)
    }

    fn detener(&self, regs: &dyn Registros) -> R<()> {
        if self.generacion == Generacion::Uvd7 {
            return self.detener_uvd(regs);
        }
        let m = self.mapa;
        let mut primero = Ok(());
        let mut anotar = |r: R<u32>| {
            if primero.is_ok() {
                primero = r.map(drop);
            }
        };
        anotar(vcn(m.estado).esperar(regs, "video en reposo", EN_REPOSO_MASCARA, EN_REPOSO, PLAZO_US));
        anotar(vcn(m.lmi_estado).esperar(regs, "escrituras del video terminadas", 0xf, 0xf, PLAZO_US));
        vcn(m.lmi_control2).cambiar(regs, LMI_FRENADO, LMI_FRENADO);
        anotar(vcn(m.lmi_estado).esperar(regs, "bus del video vacío", 0x240, 0x240, PLAZO_US));
        vcn(m.vcpu_control).cambiar(regs, RELOJ_VCPU, 0);
        for bit in [REINICIO_UMC, REINICIO_LMI, REINICIO_VCPU] {
            vcn(m.reinicio).cambiar(regs, bit, bit);
        }
        vcn(m.estado).escribir(regs, 0);
        let energia = self.corriente.poner(regs, false);
        primero.and(energia)
    }
}
