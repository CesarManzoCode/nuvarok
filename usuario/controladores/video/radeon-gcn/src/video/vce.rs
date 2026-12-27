//! El motor VCE (codificador de H.264): microcódigo, encendido de las tres
//! generaciones, anillos, entrega de tandas, suspensión y reinicio.
//!
//! VCE 1 (Southern Islands) comprueba la firma del microcódigo y solo alcanza
//! su memoria por direcciones de 32 bits; VCE 2 (Sea Islands) y VCE 3
//! (Volcanic Islands y Polaris, con hasta dos instancias) la nombran entera.

use alloc::format;
use alloc::vec::Vec;

use controlador::{Causa, Con, Fallo, Firmware, espera};

use super::memoria::{Anillo, Valla, Zona};
use crate::chip::{Chip, Familia};
use crate::memoria::Gmc;
use crate::microcodigo::Microcodigo;
use crate::mmio::Mmio;

const STATUS: u32 = 0x8001;
const VCPU_CNTL: u32 = 0x8005;
const VCPU_CACHE_OFFSET0: u32 = 0x8009;
const VCPU_SCRATCH7: u32 = 0x8037;
const SOFT_RESET: u32 = 0x8048;
/// Base, tamaño, lectura y escritura de cada anillo.
const ANILLOS: [[u32; 5]; 3] = [
    [0x8060, 0x8061, 0x8062, 0x8063, 0x8064],
    [0x805b, 0x805c, 0x805d, 0x805e, 0x805f],
    [0x80d4, 0x80d5, 0x80d6, 0x80d7, 0x80d8],
];
const RB_ARB_CNTL: u32 = 0x809f;
const CLOCK_GATING_A: u32 = 0x80be;
const CLOCK_GATING_B: u32 = 0x80bf;
const GRBM_GFX_INDEX: u32 = 0xc200;
const INDICE_DIFUSION: u32 = 0xe000_0000;
/// Instancias descartadas en las dedicadas y en las integradas.
const SMC_DESCARTES: u32 = 0xc00c_0028;
const SMC_DESCARTES_INTEGRADA: u32 = 0xc001_4074;

/// Los registros que cambian de sitio entre generaciones.
struct Mapa {
    uenc_compuertas: u32,
    uenc_registros: u32,
    interrupciones: u32,
    barra_40: u32,
    lmi_cntl2: u32,
    lmi_cntl: u32,
    lmi_estado: u32,
    lmi_vm: u32,
    lmi_swap: u32,
    lmi_swap1: u32,
    lmi_cache: u32,
}

const MAPA_1: Mapa = Mapa {
    uenc_compuertas: 0x816f,
    uenc_registros: 0x8170,
    interrupciones: 0x8340,
    barra_40: 0x8397,
    lmi_cntl2: 0x839d,
    lmi_cntl: 0x83a6,
    lmi_estado: 0x83a7,
    lmi_vm: 0x83a8,
    lmi_swap: 0x83ad,
    lmi_swap1: 0x83ae,
    lmi_cache: 0x83bd,
};

const MAPA_2: Mapa = Mapa {
    uenc_compuertas: 0x81ef,
    uenc_registros: 0x81f0,
    interrupciones: 0x84c0,
    barra_40: 0x8517,
    lmi_cntl2: 0x851d,
    lmi_cntl: 0x8526,
    lmi_estado: 0x8527,
    lmi_vm: 0x8528,
    lmi_swap: 0x852d,
    lmi_swap1: 0x852e,
    lmi_cache: 0x853d,
};

const MAPA_3: Mapa = Mapa {
    uenc_compuertas: 0x81ef,
    uenc_registros: 0x81f0,
    interrupciones: 0x8540,
    barra_40: 0x8597,
    lmi_cntl2: 0x859d,
    lmi_cntl: 0x85a6,
    lmi_estado: 0x85a7,
    lmi_vm: 0x85a8,
    lmi_swap: 0x85ad,
    lmi_swap1: 0x85ae,
    lmi_cache: 0x85bd,
};

/// Stoney y Polaris tienen tres bases, una por zona de la memoria.
const BARRAS_STONEY: [u32; 3] = [0x8616, 0x8617, 0x8618];

/// Solo de VCE 1.
const FW_REG_STATUS: u32 = 0x8384;
const FW_START_KEYSEL: u32 = 0x8386;
const FW_PERIODIC: u32 = 0x8388;
/// Solo de VCE 2.
const CGTT_CLK_OVERRIDE: u32 = 0x81e8;

const CARGADO: u32 = 0x2;
const RELOJ_VCPU: u32 = 1;
const RESET_ECPU: u32 = 1;
const RESET_FME: u32 = 1 << 2;

const SALTO: u64 = 256;
const PILA: u64 = 64 * 1024;
const PALABRAS_ANILLO: u32 = 1024;
const LARGO_TANDA: u64 = 16 * 1024;
const PLAZO_US: u64 = 2_000_000;

/// Órdenes del anillo.
const NADA: u32 = 0;
const FIN: u32 = 1;
const TANDA: u32 = 2;
const VALLA: u32 = 3;
const AVISO: u32 = 4;
const TANDA_VM: u32 = 0x102;

/// La forma de las órdenes de codificación, según el microcódigo.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Dialecto {
    /// Microcódigo 50 (Southern y Sea Islands).
    V50,
    /// Microcódigo 52 y 53 (Volcanic Islands y Polaris).
    V52,
}

/// Los chips con VCE.
pub fn existe(chip: Chip) -> bool {
    !matches!(chip, Chip::Oland | Chip::Hainan | Chip::Topaz)
}

/// Desde Stoney el anillo entrega las tandas con su contexto de memoria.
fn desde_stoney(chip: Chip) -> bool {
    matches!(chip, Chip::Stoney | Chip::Polaris10 | Chip::Polaris11 | Chip::Polaris12 | Chip::VegaM)
}

/// Qué instancias existen.
fn instancias(mmio: &Mmio, chip: Chip) -> [bool; 2] {
    if matches!(chip, Chip::Fiji | Chip::Stoney) {
        return [true, false];
    }
    let fusibles = if chip == Chip::Carrizo {
        (mmio.leer_smc(SMC_DESCARTES_INTEGRADA) >> 27) & 3
    } else {
        (mmio.leer_smc(SMC_DESCARTES) >> 1) & 3
    };
    match fusibles {
        1 => [false, true],
        2 => [true, false],
        3 => [false, false],
        _ => [true, !desde_stoney(chip)],
    }
}

pub struct Vce {
    chip: Chip,
    /// 1, 2 o 3.
    generacion: u8,
    dialecto: Dialecto,
    vcpu: Zona,
    /// Dónde ve la memoria el procesador de VCE.
    base: u64,
    /// El reflejo en el GART, si hizo falta: página y largo.
    reflejo: Option<(u64, u64)>,
    imagen: Vec<u8>,
    clave: u32,
    instancias: [bool; 2],
    anillos: [Anillo; 3],
    valla: Valla,
    tanda: Zona,
    en_marcha: bool,
    guardado: Option<Vec<u8>>,
}

/// La firma del microcódigo de VCE 1: una entrada por chip.
struct Firmada {
    imagen: Vec<u8>,
    clave: u32,
}

/// Arma la imagen que VCE 1 comprueba: el número único y el largo en el byte
/// 192, el código en el 256 y la firma detrás.
fn firmada(codigo: &[u8], chip: Chip) -> Result<Firmada, Fallo> {
    const CABECERA: usize = 12;
    const ENTRADA: usize = 40;
    const ENTRADAS: usize = 8;
    let largo_firma = CABECERA + ENTRADA * ENTRADAS;
    let palabra = |en: usize| -> u32 {
        codigo.get(en..en + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };
    let identificador = match chip {
        Chip::Tahiti => 0x0100_0014,
        Chip::Verde => 0x0100_0015,
        Chip::Pitcairn => 0x0100_0016,
        _ => return Err(Fallo::no_soportado("este chip no tiene firma de VCE 1")),
    };
    if codigo.len() <= largo_firma {
        return Err(Fallo::protocolo("el microcódigo de VCE 1 es demasiado corto"));
    }
    let largo = palabra(4) as usize;
    let cuantas = (palabra(8) as usize).min(ENTRADAS);
    let entrada = (0..cuantas)
        .map(|i| CABECERA + ENTRADA * i)
        .find(|&en| palabra(en) == identificador)
        .ok_or_else(|| Fallo::protocolo("el microcódigo de VCE 1 no trae la firma de este chip"))?;
    let cuerpo = &codigo[largo_firma..];
    if largo > cuerpo.len() + 64 || largo % 4 != 0 {
        return Err(Fallo::protocolo(format!("VCE 1: un microcódigo de {largo} bytes no cabe en su archivo")));
    }
    let mut imagen = alloc::vec![0u8; 256 + cuerpo.len().max(largo + 16)];
    let numero = &codigo[entrada + 8..entrada + 24];
    imagen[192..208].copy_from_slice(numero);
    imagen[208..212].copy_from_slice(&(largo as u32 + 64).to_le_bytes());
    imagen[256..256 + cuerpo.len()].copy_from_slice(cuerpo);
    imagen[256 + largo..256 + largo + 16].copy_from_slice(&codigo[entrada + 24..entrada + 40]);
    Ok(Firmada { imagen, clave: palabra(entrada + 4) })
}

impl Vce {
    /// Carga el microcódigo y reserva su memoria; no enciende nada.
    pub fn preparar(gmc: &mut Gmc, chip: Chip, firmware: &Firmware) -> Result<Vce, Fallo> {
        if !existe(chip) {
            return Err(Fallo::no_soportado("este chip no tiene VCE"));
        }
        let (generacion, micro) = match chip.familia() {
            Familia::Si => (1, Microcodigo::leer_archivo(firmware, "amdgpu/vce_1_0_0.bin")?),
            Familia::Ci => (2, Microcodigo::leer(firmware, chip, "vce")?),
            Familia::Vi => (3, Microcodigo::leer(firmware, chip, "vce")?),
        };
        let mayor = (micro.version >> 20) & 0xfff;
        let dialecto = match mayor {
            50 => Dialecto::V50,
            52 | 53 => Dialecto::V52,
            _ => return Err(Fallo::no_soportado(&format!("el microcódigo de VCE {mayor} no se conoce"))),
        };
        let en = micro.u32_en(24)? as usize;
        let codigo: Vec<u8> = micro.tramo(en, usize::MAX).flat_map(|p| p.to_le_bytes()).collect();
        let (imagen, clave) = if generacion == 1 {
            let f = firmada(&codigo, chip)?;
            (f.imagen, f.clave)
        } else {
            (codigo, 0)
        };
        let instancias = if generacion == 3 { instancias(&gmc.mmio, chip) } else { [true, false] };
        if instancias == [false, false] {
            return Err(Fallo::no_soportado("los fusibles de esta placa apagan las dos instancias de VCE"));
        }
        let (codigo_max, datos) = match generacion {
            1 => (256 * 1024, 7808 * 17),
            2 => (256 * 1024, 23552 * 16),
            _ => (384 * 1024, 16 * 1024 * 16 + 52 * 1024),
        };
        if imagen.len() as u64 > codigo_max {
            return Err(Fallo::protocolo("el microcódigo de VCE no cabe en su zona"));
        }
        let copias = if generacion == 3 { 2 } else { 1 };
        let largo = codigo_max + (PILA + datos) * copias + 4096;
        let vcpu = Zona::nueva(gmc, largo.next_multiple_of(4096), 4096)?;
        let mut base = vcpu.direccion();
        let mut reflejo = None;
        // VCE 1 no nombra memoria por encima de los 4 GiB: se le muestra por el
        // GART, puesto abajo al arrancar.
        if generacion == 1 && base.saturating_add(vcpu.largo()) > 1 << 32 {
            let (pagina, direccion) = vcpu.reflejar(gmc)?;
            if direccion.saturating_add(vcpu.largo()) > 1 << 32 {
                gmc.soltar_reflejo(pagina, vcpu.largo())?;
                vcpu.soltar(gmc)?;
                return Err(Fallo::no_soportado("VCE 1 necesita el GART por debajo de 4 GiB"));
            }
            base = direccion;
            reflejo = Some((pagina, vcpu.largo()));
        }
        vcpu.escribir(gmc, 0, &imagen).con("copiando el microcódigo de VCE")?;
        Ok(Vce {
            chip,
            generacion,
            dialecto,
            vcpu,
            base,
            reflejo,
            imagen,
            clave,
            instancias,
            anillos: [
                Anillo::nuevo(gmc, PALABRAS_ANILLO)?,
                Anillo::nuevo(gmc, PALABRAS_ANILLO)?,
                Anillo::nuevo(gmc, PALABRAS_ANILLO)?,
            ],
            valla: Valla::nueva(gmc)?,
            tanda: Zona::nueva(gmc, LARGO_TANDA, 4096)?,
            en_marcha: false,
            guardado: None,
        })
    }

    pub fn dialecto(&self) -> Dialecto {
        self.dialecto
    }

    pub fn en_marcha(&self) -> bool {
        self.en_marcha
    }

    /// Si la entrada de imagen va con los dos conductos (Tonga, Fiji, Carrizo y
    /// Polaris 10), que piden su búfer auxiliar.
    pub fn doble_conducto(&self) -> bool {
        matches!(self.chip, Chip::Tonga | Chip::Fiji | Chip::Carrizo | Chip::Polaris10)
    }

    fn mapa(&self) -> &'static Mapa {
        match self.generacion {
            1 => &MAPA_1,
            2 => &MAPA_2,
            _ => &MAPA_3,
        }
    }

    /// La instancia a la que van las escrituras siguientes (solo VCE 3).
    fn elegir(&self, mmio: &Mmio, instancia: u32) {
        if self.generacion == 3 {
            mmio.escribir(GRBM_GFX_INDEX, instancia << 4 | 0x07);
        }
    }

    fn difundir(&self, mmio: &Mmio) {
        if self.generacion == 3 {
            mmio.escribir(GRBM_GFX_INDEX, INDICE_DIFUSION);
        }
    }

    fn primera(&self) -> u32 {
        u32::from(!self.instancias[0])
    }

    pub fn arrancar(&mut self, gmc: &Gmc) -> Result<(), Fallo> {
        let mmio = gmc.mmio.clone();
        for a in &mut self.anillos {
            a.reiniciar();
        }
        self.valla.limpiar(gmc)?;
        gmc.vaciar_hdp();
        let arrancado = match self.generacion {
            1 => self.arrancar_1(&mmio),
            2 => self.arrancar_2(&mmio),
            _ => self.arrancar_3(&mmio),
        };
        self.difundir(&mmio);
        if let Err(f) = arrancado {
            self.detener(&mmio);
            return Err(f);
        }
        if self.generacion == 3 {
            mmio.cambiar(RB_ARB_CNTL, 0, 1 << 16);
        }
        self.en_marcha = true;
        if let Err(f) = self.probar(gmc) {
            self.detener(&mmio);
            return Err(f);
        }
        Ok(())
    }

    fn poner_anillos(&self, mmio: &Mmio, cuantos: usize) {
        for (a, regs) in self.anillos.iter().zip(&ANILLOS).take(cuantos) {
            let [bajo, alto, tamano, lectura, escritura] = *regs;
            mmio.escribir(lectura, a.wptr());
            mmio.escribir(escritura, a.wptr());
            mmio.escribir(bajo, a.direccion() as u32);
            mmio.escribir(alto, (a.direccion() >> 32) as u32);
            mmio.escribir(tamano, a.palabras());
        }
    }

    /// Lo común de las tres generaciones antes de soltar el procesador.
    fn preparar_memoria(&self, mmio: &Mmio) {
        let m = self.mapa();
        mmio.cambiar(CLOCK_GATING_A, 1 << 16, 0);
        mmio.cambiar(m.uenc_compuertas, 0xff9f_f000, 0x001f_f000);
        mmio.cambiar(m.uenc_registros, 0x3f, 0x3f);
        mmio.escribir(
            CLOCK_GATING_B,
            match self.generacion {
                1 => 0,
                2 => 0xf7,
                _ => 0x1ff,
            },
        );
        mmio.escribir(m.lmi_cntl, 0x0039_8000);
        mmio.cambiar(m.lmi_cache, 1, 0);
        mmio.escribir(m.lmi_swap, 0);
        mmio.escribir(m.lmi_swap1, 0);
        mmio.escribir(m.lmi_vm, 0);
    }

    /// Las tres zonas: código, pila y datos.
    fn zonas(&self, mmio: &Mmio, desde: u64, codigo: u64, datos: u64, instancia: u32, mascara: u64) {
        let mut en = desde.wrapping_add(SALTO);
        let mut tramos = [(en, codigo), (0, PILA), (0, datos)];
        en += codigo;
        if instancia == 1 {
            en += PILA + datos;
        }
        tramos[1].0 = en;
        tramos[2].0 = en + PILA;
        for (i, (donde, largo)) in tramos.into_iter().enumerate() {
            let registro = VCPU_CACHE_OFFSET0 + 2 * i as u32;
            let mascara = if i == 0 { 0x7fff_ffff } else { mascara };
            mmio.escribir(registro, (donde & mascara) as u32);
            mmio.escribir(registro + 1, largo as u32);
        }
    }

    /// Espera a que el microcódigo diga que arrancó, reiniciando su procesador
    /// las veces que haga falta.
    fn esperar_carga(mmio: &Mmio) -> Result<(), Fallo> {
        for _ in 0..10 {
            if espera::hasta(1_000_000, || mmio.leer(STATUS) & CARGADO != 0) {
                return Ok(());
            }
            mmio.cambiar(SOFT_RESET, 0, RESET_ECPU);
            espera::pausa_us(10_000);
            mmio.cambiar(SOFT_RESET, RESET_ECPU, 0);
            espera::pausa_us(10_000);
        }
        Err(Fallo::plazo(&format!("VCE no responde: STATUS = {:#x}", mmio.leer(STATUS))))
    }

    fn arrancar_1(&mut self, mmio: &Mmio) -> Result<(), Fallo> {
        let m = self.mapa();
        mmio.cambiar(STATUS, 1, 1);
        self.preparar_memoria(mmio);
        mmio.cambiar(FW_PERIODIC, 0x4, 0x4);
        mmio.escribir(VCPU_SCRATCH7, 16);
        // Direcciones absolutas: código, pila y datos.
        self.zonas(mmio, self.base, 256 * 1024, 7808 * 17, 0, 0x7fff_ffff);
        mmio.cambiar(m.lmi_cntl2, 0x100, 0);
        mmio.escribir(FW_START_KEYSEL, self.clave);
        if !espera::hasta(100_000, || mmio.leer(FW_REG_STATUS) & (1 << 11) != 0) {
            return Err(Fallo::plazo("VCE 1 no terminó de comprobar la firma del microcódigo"));
        }
        if mmio.leer(FW_REG_STATUS) & (1 << 3) == 0 {
            return Err(Fallo::protocolo("VCE 1 rechazó la firma del microcódigo"));
        }
        if !espera::hasta(100_000, || mmio.leer(FW_REG_STATUS) & 1 == 0) {
            return Err(Fallo::plazo("VCE 1 sigue ocupado tras comprobar la firma"));
        }
        // Compuertas de reloj.
        mmio.cambiar(CLOCK_GATING_A, 0, 1 << 16);
        mmio.cambiar(CLOCK_GATING_B, 0x00e1_00e1, 0x1e);
        mmio.cambiar(m.uenc_compuertas, 0xff9f_f000, 0);
        mmio.cambiar(m.uenc_registros, 0x3ff, 0);
        self.poner_anillos(mmio, 2);
        mmio.cambiar(VCPU_CNTL, 0, RELOJ_VCPU);
        mmio.cambiar(SOFT_RESET, 0, RESET_ECPU | RESET_FME);
        espera::pausa_us(100_000);
        mmio.cambiar(SOFT_RESET, RESET_ECPU | RESET_FME, 0);
        let cargado = Self::esperar_carga(mmio);
        mmio.escribir(STATUS, 0);
        cargado
    }

    fn arrancar_2(&mut self, mmio: &Mmio) -> Result<(), Fallo> {
        let m = self.mapa();
        mmio.cambiar(STATUS, 1, 1);
        mmio.cambiar(CLOCK_GATING_A, 0xfff, 4 << 4 | 0x40000);
        mmio.cambiar(m.uenc_compuertas, 0xfff, 4 << 4);
        mmio.cambiar(CLOCK_GATING_B, 0x10_0000, 0x10);
        mmio.escribir(CGTT_CLK_OVERRIDE, 7);
        self.preparar_memoria(mmio);
        mmio.escribir(m.barra_40, (self.base >> 8) as u32);
        // Relativas a la barra.
        self.zonas(mmio, 0, 256 * 1024, 23552 * 16, 0, 0x7fff_ffff);
        mmio.cambiar(m.lmi_cntl2, 0x100, 0);
        mmio.cambiar(m.interrupciones, 0, 0x8);
        self.poner_anillos(mmio, 2);
        mmio.cambiar(VCPU_CNTL, 0, RELOJ_VCPU);
        mmio.cambiar(SOFT_RESET, 0, RESET_ECPU);
        espera::pausa_us(100_000);
        mmio.cambiar(SOFT_RESET, RESET_ECPU, 0);
        let cargado = Self::esperar_carga(mmio);
        mmio.cambiar(STATUS, 1, 0);
        cargado
    }

    fn arrancar_3(&mut self, mmio: &Mmio) -> Result<(), Fallo> {
        let m = self.mapa();
        let datos = 16 * 1024 * 16 + 52 * 1024;
        for instancia in 0..2u32 {
            if !self.instancias[instancia as usize] {
                continue;
            }
            self.elegir(mmio, instancia);
            if instancia != 1 || !self.instancias[0] {
                self.poner_anillos(mmio, 3);
            }
            self.preparar_memoria(mmio);
            mmio.cambiar(VCPU_CNTL, 0, 0x0010_0000);
            let barra = (self.base >> 8) as u32;
            if desde_stoney(self.chip) {
                for r in BARRAS_STONEY {
                    mmio.escribir(r, barra);
                }
            } else {
                mmio.escribir(m.barra_40, barra);
            }
            let mascara = if instancia == 0 { 0x7fff_ffff } else { 0x0fff_ffff };
            self.zonas(mmio, 0, 384 * 1024, datos, instancia, mascara);
            mmio.cambiar(m.lmi_cntl2, 0x100, 0);
            mmio.cambiar(m.interrupciones, 0, 0x8);
            mmio.cambiar(STATUS, 1, 1);
            if desde_stoney(self.chip) {
                mmio.cambiar(VCPU_CNTL, 0x0020_0001, RELOJ_VCPU);
            } else {
                mmio.cambiar(VCPU_CNTL, 0, RELOJ_VCPU);
            }
            mmio.cambiar(SOFT_RESET, RESET_ECPU, 0);
            espera::pausa_us(100_000);
            let cargado = Self::esperar_carga(mmio);
            mmio.cambiar(STATUS, 1, 0);
            cargado.con(&format!("instancia {instancia}"))?;
        }
        Ok(())
    }

    /// Comprueba que el anillo avanza.
    fn probar(&mut self, gmc: &Gmc) -> Result<(), Fallo> {
        let wptr = self.anillos[0].meter(gmc, &[FIN], &[NADA])?;
        self.publicar(&gmc.mmio, wptr);
        let [_, _, _, lectura, _] = ANILLOS[0];
        self.elegir(&gmc.mmio, self.primera());
        let avanzo = espera::hasta(PLAZO_US, || gmc.mmio.leer(lectura) == wptr);
        let leido = gmc.mmio.leer(lectura);
        self.difundir(&gmc.mmio);
        if avanzo {
            Ok(())
        } else {
            Err(Fallo::plazo(&format!("el anillo de VCE no avanza (leído {leido}, escrito {wptr})")))
        }
    }

    fn publicar(&self, mmio: &Mmio, wptr: u32) {
        let [_, _, _, _, escritura] = ANILLOS[0];
        self.elegir(mmio, self.primera());
        mmio.escribir(escritura, wptr);
        self.difundir(mmio);
    }

    /// Ejecuta una tanda de órdenes de codificación y la espera.
    pub fn entregar(&mut self, gmc: &Gmc, ordenes: &[u32]) -> Result<(), Fallo> {
        if !self.en_marcha {
            return Err(Fallo::nuevo(Causa::Protocolo, "VCE está apagado"));
        }
        if ordenes.len() as u64 * 4 > self.tanda.largo() {
            return Err(Fallo::nuevo(Causa::Argumento, "la tanda de VCE no cabe"));
        }
        self.tanda.palabras(gmc, 0, ordenes)?;
        let direccion = self.tanda.direccion();
        let numero = self.valla.siguiente();
        let valla = self.valla.direccion();
        let mut anillo = Vec::with_capacity(11);
        if desde_stoney(self.chip) {
            anillo.extend_from_slice(&[TANDA_VM, 0]);
        } else {
            anillo.push(TANDA);
        }
        anillo.extend_from_slice(&[direccion as u32, (direccion >> 32) as u32, ordenes.len() as u32]);
        anillo.extend_from_slice(&[VALLA, valla as u32, (valla >> 32) as u32, numero, AVISO, FIN]);
        gmc.vaciar_hdp();
        let wptr = self.anillos[0].meter(gmc, &anillo, &[NADA])?;
        self.publicar(&gmc.mmio, wptr);
        self.valla.esperar(gmc, PLAZO_US, "VCE")
    }

    pub fn detener(&mut self, mmio: &Mmio) {
        self.en_marcha = false;
        let m = self.mapa();
        for instancia in 0..2u32 {
            if !self.instancias[instancia as usize] {
                continue;
            }
            self.elegir(mmio, instancia);
            if self.generacion < 3 {
                // Que no queden accesos a memoria a medias.
                espera::hasta(100_000, || mmio.leer(m.lmi_estado) & 0x337f != 0);
                mmio.cambiar(m.lmi_cntl2, 0, 1 << 8);
                espera::hasta(100_000, || mmio.leer(m.lmi_estado) & 0x240 != 0);
            }
            match self.generacion {
                1 => {
                    mmio.cambiar(VCPU_CNTL, RELOJ_VCPU, 0);
                    mmio.cambiar(SOFT_RESET, 0, RESET_ECPU | RESET_FME);
                }
                2 => {
                    mmio.cambiar(VCPU_CNTL, 0x0008_0001, 0);
                    mmio.cambiar(SOFT_RESET, 0, RESET_ECPU);
                }
                _ => {
                    let quitar = if desde_stoney(self.chip) { 0x0020_0001 } else { RELOJ_VCPU };
                    mmio.cambiar(VCPU_CNTL, quitar, 0);
                    mmio.cambiar(SOFT_RESET, 0, RESET_ECPU);
                }
            }
            mmio.escribir(STATUS, 0);
        }
        self.difundir(mmio);
    }

    pub fn reiniciar(&mut self, gmc: &Gmc) -> Result<(), Fallo> {
        self.detener(&gmc.mmio.clone());
        self.vcpu.escribir(gmc, 0, &self.imagen)?;
        self.arrancar(gmc)
    }

    /// Antes de suspender: apaga y guarda la memoria del procesador.
    pub fn dormir(&mut self, gmc: &Gmc) -> Result<(), Fallo> {
        if self.en_marcha {
            self.detener(&gmc.mmio.clone());
        }
        let mut copia = alloc::vec![0u8; self.vcpu.largo() as usize];
        self.vcpu.leer(gmc, 0, &mut copia)?;
        self.guardado = Some(copia);
        Ok(())
    }

    pub fn despertar(&mut self, gmc: &Gmc) -> Result<(), Fallo> {
        match self.guardado.take() {
            Some(copia) => self.vcpu.escribir(gmc, 0, &copia),
            None => self.vcpu.escribir(gmc, 0, &self.imagen),
        }
    }

    pub fn soltar(mut self, gmc: &mut Gmc) -> Result<(), Fallo> {
        if self.en_marcha {
            self.detener(&gmc.mmio.clone());
        }
        let mut resultado = Ok(());
        if let Some((pagina, largo)) = self.reflejo {
            resultado = gmc.soltar_reflejo(pagina, largo);
        }
        for a in self.anillos {
            resultado = resultado.and(a.soltar(gmc));
        }
        resultado = resultado.and(self.valla.soltar(gmc));
        resultado = resultado.and(self.tanda.soltar(gmc));
        resultado.and(self.vcpu.soltar(gmc))
    }
}
