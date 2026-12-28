//! Cirrus Logic CS42L43 por SoundWire (registros de 32 bits): auriculares con
//! su detección, altavoces, micrófonos digitales y micrófono de la diadema.
//! Lleva un microcontrolador que arranca por etapas; el controlador lo pone al
//! día si hace falta (`cs42l43.bin`) y lo aparta para manejar él los registros.
//! La PLL toma el reloj del bus, así que se enciende con el primer camino.

use alloc::format;
use alloc::string::String;

use biblioteca as nv;
use controlador::familias::sonido::{Enlace, EnlaceDigital, TipoPunto};
use controlador::{Con, Fallo};
use nv::tiempo::Duracion;

use crate::acceso::Acceso;
use crate::chip::{Admite, Chip, Clavija, DefPunto, Entorno, Escala};

const FIRMWARE: &str = "cs42l43.bin";
const PIEZA: u32 = 0x42a43;

const DEVID: u32 = 0x3000;
const REINICIO: u32 = 0x3020;
const MCLK_ORIGEN: u32 = 0x7004;
const FRECUENCIA1: u32 = 0x7014;
const PLL_CONTROL: u32 = 0x7034;
const DIVISOR_OSCILADOR: u32 = 0x7068;
const ADC_CONTROL1: u32 = 0x8000;
const ADC_CONTROL2: u32 = 0x8004;
const VOLUMEN_DECIMADOR12: u32 = 0x8050;
const VOLUMEN_DECIMADOR34: u32 = 0x8054;
const VOLUMEN_ALTAVOZ1: u32 = 0x9008;
const VOLUMEN_ALTAVOZ2: u32 = 0x900c;
const DP1_CANAL1: u32 = 0xc280;
const DP1_CANAL2: u32 = 0xc290;
const DP2_CANAL1: u32 = 0xc2c0;
const DP2_CANAL2: u32 = 0xc2d0;
const MEZCLA_ALTAVOZ_IZQ: u32 = 0xc620;
const MEZCLA_ALTAVOZ_DER: u32 = 0xc630;
const MEZCLA_AURICULAR_IZQ: u32 = 0xc640;
const MEZCLA_AURICULAR_DER: u32 = 0xc650;
const BLOQUE_ENTRADAS: u32 = 0x10108;
const BLOQUE_MEZCLA: u32 = 0x10114;
const BLOQUE_AURICULARES: u32 = 0x1011c;
const BLOQUE_ALTAVOCES: u32 = 0x10124;
const PDNCNTL: u32 = 0x10000;
const PUNTA_REBOTE: u32 = 0x10020;
const PUNTA_ESTADO: u32 = 0x10028;
const DIADEMA2: u32 = 0x10040;
const DIADEMA_TIPO: u32 = 0x10048;
const MCU_INTERRUPCION: u32 = 0x10094;
const PINZA_ESTEREO: u32 = 0x100c4;
const MICROFONO_ESTEREO: u32 = 0x100a4;
const POLARIZACION: u32 = 0x11074;
const AUTOCONTROL: u32 = 0x11090;
const PLL: u32 = 0x14000;
const PLL_FRACCION: u32 = 0x14004;
const PLL_CALIBRACION: u32 = 0x14008;
const VOLUMEN_AURICULARES: u32 = 0x1700c;
const INT_PLL: u32 = 0x1b00c;
const INT_MSM: u32 = 0x1b018;
const INT_CLASE_D: u32 = 0x1b030;
const INT_MCU_SOMBRA: u32 = 0x1b310;
const ARRANQUE_SEGURO: u32 = 0x101000;
const MCU_REVISION: u32 = 0x114000;
const PARCHE_INICIO: u32 = 0x114004;
const HACEN_FALTA: u32 = 0x11400c;
const MCU_ETAPA: u32 = 0x11401c;
const HACEN_FALTA_SOMBRA: u32 = 0x11f8f8;
const MISION_FALTAN: u32 = 0x11fe00;
const MISION_HAY: u32 = 0x11fe04;
const MISION_MANDA: u32 = 0x11fe0c;
const MISION_MCU: u32 = 0x11fe10;

/// Los ajustes que la revisión A pide al arrancar.
const AJUSTES: [(u32, u32); 12] = [
    (0x4000, 0x55),
    (0x4000, 0xaa),
    (0x10084, 0),
    (0x1741c, 0x00cd_2000),
    (0x1718c, 3),
    (0x4000, 0),
    (0x7010, 2),
    (VOLUMEN_AURICULARES, 0x011b_011b),
    (DIVISOR_OSCILADOR, 1),
    (0x17004, 5),
    (0x110b0, 0x8079_0079),
    (0x300c, 0x0f),
];

/// Las entradas de los mezcladores: la fuente y su ganancia (0x20 es 0 dB).
const UNIDAD: u32 = 0x20 << 17;
const CAMPO_MEZCLA: u32 = 0x00fe_01ff;
const DE_DECIMADOR1: u32 = 0x10;
const DE_DECIMADOR3: u32 = 0x12;
const DE_DECIMADOR4: u32 = 0x13;
const DE_DP5_1: u32 = 0x28;
const DE_DP5_2: u32 = 0x29;
const DE_DP6_1: u32 = 0x2a;
const DE_DP6_2: u32 = 0x2b;

const AURICULARES: usize = 0;
const ALTAVOCES: usize = 1;
const MICROFONOS: usize = 2;
const DIADEMA: usize = 3;

/// Auriculares en medios decibelios, con 512 como 0 dB.
const ESCALA_AURICULARES: Escala = Escala { cero: 512, minimo: 384, paso: 50 };
/// Altavoces y decimadores: medios decibelios con 128 como 0 dB.
const ESCALA_DIGITAL: Escala = Escala { cero: 128, minimo: 0, paso: 50 };

pub struct Cs42l43 {
    puntos: [DefPunto; 4],
    activos: [bool; 4],
    volumenes: [(u32, bool); 4],
    /// El reloj del bus con el que engancha la PLL, del último enlace.
    reloj_bus: u32,
    pll: bool,
    presente: bool,
    diadema: bool,
    mirada: bool,
}

impl Cs42l43 {
    pub fn nuevo() -> Cs42l43 {
        Cs42l43 {
            puntos: [
                DefPunto::salida(TipoPunto::Auriculares, "Auriculares", 2, 5),
                DefPunto::salida(TipoPunto::Altavoz, "Altavoces", 2, 6),
                DefPunto::entrada(TipoPunto::Digital, "Micrófonos del equipo", 2, 1),
                DefPunto::entrada(TipoPunto::Microfono, "Micrófono de la diadema", 2, 2),
            ],
            activos: [false; 4],
            volumenes: [(100, false); 4],
            reloj_bus: 0,
            pll: false,
            presente: false,
            diadema: false,
            mirada: false,
        }
    }

    fn dormir(ms: u64) {
        nv::hilo::dormir(Duracion::desde_ms(ms));
    }

    // --- El microcontrolador -----------------------------------------------------------------------

    fn cargar_firmware(a: &Acceso, e: &mut Entorno) -> Result<(), Fallo> {
        let imagen = e.firmware.leer(FIRMWARE).con(FIRMWARE)?;
        // Cabecera: versión del formato al principio, dirección de carga en el
        // byte 28.
        if imagen.len() < 32 || imagen.len() % 4 != 0 || imagen.get(..2) != Some(&[3, 0][..]) {
            return Err(Fallo::protocolo(format!("{FIRMWARE} no tiene el formato que se conoce")));
        }
        let palabra = |t: &[u8]| t.iter().rev().fold(0u32, |v, &b| (v << 8) | u32::from(b));
        let carga = imagen.get(28..32).map(palabra).unwrap_or(0);
        a.escribir(PARCHE_INICIO, carga)?;
        let base = carga.wrapping_add(0x10_0000);
        for (i, t) in imagen.chunks_exact(4).enumerate() {
            a.escribir(base.wrapping_add((i as u32).wrapping_mul(4)), palabra(t))?;
        }
        a.escribir(MCU_INTERRUPCION, 1)?;
        a.escribir(MCU_INTERRUPCION, 0)?;
        a.hasta("el microcontrolador no aplica su firmware", INT_MCU_SOMBRA, 1, 1, 500)?;
        Ok(())
    }

    /// Lleva el microcontrolador hasta donde deja de tocar los registros.
    fn apartar_mcu(a: &Acceso, e: &mut Entorno) -> Result<(), Fallo> {
        for _ in 0..5 {
            let r = a.leer(MCU_REVISION)?;
            let bios = (((r & 0x000f_0000) << 12) | ((r & 0x00f0_0000) << 4) | ((r & 0xff00_0000) >> 8)) >> 16;
            let firmware = ((r & 0x0f) << 12) | ((r & 0xf0) << 4) | ((r & 0xff00) >> 8);
            let parcheado = firmware != 0x2001 || bios != 0;
            if !parcheado && a.leer(ARRANQUE_SEGURO)? & 2 != 0 {
                return Err(Fallo::no_soportado("un CS42L43 cerrado y sin su firmware puesto"));
            }
            match a.leer(MCU_ETAPA)? {
                2 if !parcheado => Self::cargar_firmware(a, e).con("firmware del CS42L43")?,
                2 => {
                    let sombra = firmware >= 0x2200 || bios >= 0x1002;
                    a.escribir(if sombra { HACEN_FALTA_SOMBRA } else { HACEN_FALTA }, 0)?;
                    a.hasta("el microcontrolador no pasa de etapa", MCU_ETAPA, u32::MAX, 3, 20)?;
                }
                3 if parcheado => {
                    if firmware < 0x2105 && bios < 1 {
                        return Err(Fallo::no_soportado("un firmware de CS42L43 que no se deja apartar"));
                    }
                    if a.leer(MISION_MANDA)? & 1 == 0 {
                        a.escribir(MISION_MCU, 0xf05a_a50f)?;
                        a.escribir(MISION_MANDA, 1)?;
                        a.escribir(MCU_INTERRUPCION, 4)?;
                        a.escribir(MCU_INTERRUPCION, 0)?;
                        a.hasta("el microcontrolador no se aparta", INT_MCU_SOMBRA, 0x10, 0x10, 20)?;
                    }
                    return Ok(());
                }
                3 => {
                    // Para parchearlo hay que volver a la etapa anterior, y eso
                    // es reiniciar el chip: se cae del bus y vuelve a aparecer.
                    a.escribir(MISION_FALTAN, 0x8000_0000)?;
                    a.escribir(MISION_HAY, 0)?;
                    a.escribir(REINICIO, 0x5a00_0000)?;
                    Self::dormir(20);
                    return Err(Fallo::protocolo("el CS42L43 se reinició para cargar su firmware: aparece otra vez"));
                }
                4 => return Ok(()),
                otra => return Err(Fallo::protocolo(format!("etapa de arranque {otra} del CS42L43"))),
            }
        }
        Err(Fallo::plazo("el microcontrolador no termina de arrancar"))
    }

    // --- Reloj -------------------------------------------------------------------------------------

    fn encender_pll(&mut self, a: &Acceso) -> Result<(), Fallo> {
        if self.pll {
            return Ok(());
        }
        let bus = self.reloj_bus;
        let sin = || Fallo::no_soportado(&format!("un reloj de bus de {bus} Hz en el CS42L43"));
        let bits = |v: u32| 32 - v.leading_zeros();
        let divisor = bits(bus).checked_sub(bits(3_072_000)).ok_or_else(sin)?;
        // `(referencia, fracción, modo, calibración)`.
        let (fraccion, modo, calibracion) = match bus >> divisor.min(3) {
            2_400_000 => (0x5000_0000, 1, 0xa4),
            3_000_000 => (0x4000_0000, 1, 0x83),
            3_072_000 => (0x4000_0000, 3, 0x80),
            _ => return Err(sin()),
        };
        if divisor > 3 {
            return Err(sin());
        }
        a.cambiar(PLL_CONTROL, 0x7, divisor << 1 | 1)?;
        a.escribir(PLL_FRACCION, fraccion)?;
        a.cambiar(PLL, 0x6, modo << 1)?;
        a.cambiar(PLL_CALIBRACION, 0xff, calibracion)?;
        a.cambiar(PLL_CONTROL, 0x8, 0x8)?;
        a.escribir(INT_PLL, 1)?;
        a.cambiar(PLL, 1, 1)?;
        a.hasta("la PLL no engancha", INT_PLL, 1, 1, 200)?;
        a.escribir(DIVISOR_OSCILADOR, 0)?;
        a.escribir(MCLK_ORIGEN, 1)?;
        self.pll = true;
        Ok(())
    }

    fn apagar_pll(&mut self, a: &Acceso) -> Result<(), Fallo> {
        if !self.pll {
            return Ok(());
        }
        a.escribir(MCLK_ORIGEN, 0)?;
        Self::dormir(1);
        a.escribir(DIVISOR_OSCILADOR, 1)?;
        a.cambiar(PLL, 1, 0)?;
        a.cambiar(PLL_CONTROL, 0x8, 0)?;
        self.pll = false;
        Ok(())
    }

    // --- Clavija -----------------------------------------------------------------------------------

    fn polarizar(a: &Acceso, si: bool) -> Result<(), Fallo> {
        if si {
            a.cambiar(DIADEMA2, 1 << 28, 1 << 28)?;
            a.cambiar(POLARIZACION, 0x6, 3 << 1)?;
            Self::dormir(170);
            Ok(())
        } else {
            a.cambiar(POLARIZACION, 0x6, 1 << 1)?;
            a.cambiar(DIADEMA2, 1 << 28, 0)
        }
    }

    /// `true` si lo que se enchufó trae micrófono.
    fn mirar_tipo(a: &Acceso) -> Result<bool, Fallo> {
        a.cambiar(PINZA_ESTEREO, 0x2, 0x2)?;
        a.escribir(INT_MSM, 1 << 9)?;
        Self::polarizar(a, true)?;
        a.cambiar(DIADEMA2, 0x3 << 15, 0x3 << 15)?;
        let r = a.hasta("la detección de la diadema no termina", INT_MSM, 1 << 9, 1 << 9, 400);
        a.cambiar(DIADEMA2, 0x3 << 15, 0x2 << 15)?;
        Self::polarizar(a, false)?;
        a.cambiar(PINZA_ESTEREO, 0x2, 0)?;
        r?;
        // 0 y 1 son las dos formas de cablear una diadema.
        Ok(a.leer(DIADEMA_TIPO)? & 0x7 <= 1)
    }

    fn soltar_clavija(a: &Acceso) -> Result<(), Fallo> {
        Self::polarizar(a, false)?;
        a.cambiar(ADC_CONTROL1, 0x80, 0)?;
        a.cambiar(ADC_CONTROL2, 0x80, 0)?;
        a.cambiar(MICROFONO_ESTEREO, 0x3, 0)?;
        a.cambiar(PINZA_ESTEREO, 0x1, 0x1)?;
        a.cambiar(DIADEMA2, 0x3 << 15 | 0x3 << 13, 0x2 << 15)
    }

    // --- Caminos -----------------------------------------------------------------------------------

    fn mezclar(a: &Acceso, registro: u32, fuente: u32) -> Result<(), Fallo> {
        a.cambiar(registro, CAMPO_MEZCLA, if fuente == 0 { 0 } else { UNIDAD | fuente })
    }

    fn poner_volumen(&self, a: &Acceso, punto: usize) -> Result<i32, Fallo> {
        let (volumen, silencio) = self.volumenes.get(punto).copied().unwrap_or((0, true));
        let mudo = silencio || volumen == 0;
        match punto {
            AURICULARES => {
                let (crudo, decimas) = ESCALA_AURICULARES.crudo(volumen);
                // Nueve bits con signo por canal, en medios decibelios.
                let v = if mudo { 0x11b } else { crudo & 0x1ff };
                a.escribir(VOLUMEN_AURICULARES, v | v << 16)?;
                Ok(decimas)
            }
            ALTAVOCES => {
                let (crudo, decimas) = ESCALA_DIGITAL.crudo(volumen);
                let v = if mudo { 0 } else { crudo };
                a.cambiar(VOLUMEN_ALTAVOZ1, 0xff, v)?;
                a.cambiar(VOLUMEN_ALTAVOZ2, 0xff, v)?;
                // Se aplican los dos a la vez.
                a.cambiar(VOLUMEN_ALTAVOZ1, 0x200, 0x200)?;
                a.cambiar(VOLUMEN_ALTAVOZ1, 0x200, 0)?;
                Ok(decimas)
            }
            _ => {
                let (crudo, decimas) = ESCALA_DIGITAL.crudo(volumen);
                let registro = if punto == MICROFONOS { VOLUMEN_DECIMADOR34 } else { VOLUMEN_DECIMADOR12 };
                let campos = 0x3fc0 | 0x3fc0_0000 | 0x8000_8000u32;
                let silencios = if mudo { 0x8000_8000u32 } else { 0 };
                a.cambiar(registro, campos, crudo << 6 | crudo << 22 | silencios)?;
                Ok(decimas)
            }
        }
    }

    /// Enciende un decimador con el filtro rápido mientras se asienta, para
    /// que no suene el arranque.
    fn asentar(a: &Acceso, filtros: &[u32], volumen: u32, rampas: u32, activar: u32) -> Result<(), Fallo> {
        let antes_volumen = a.leer(volumen)?;
        let mut antes = alloc::vec::Vec::new();
        for &f in filtros {
            antes.push(a.leer(f)?);
        }
        a.cambiar(volumen, rampas | 0x8000_8000, 0x8000_8000)?;
        for &f in filtros {
            a.cambiar(f, 0x7, 1 | 3 << 1)?;
        }
        a.cambiar(BLOQUE_ENTRADAS, activar, activar)?;
        Self::dormir(150);
        for (&f, v) in filtros.iter().zip(antes) {
            a.cambiar(f, 0x7, v)?;
        }
        a.cambiar(volumen, rampas | 0x8000_8000, antes_volumen)
    }

    fn encender(&mut self, a: &Acceso, punto: usize) -> Result<(), Fallo> {
        self.encender_pll(a).con("PLL del CS42L43")?;
        a.cambiar(BLOQUE_MEZCLA, 1, 1)?;
        match punto {
            AURICULARES => {
                Self::mezclar(a, MEZCLA_AURICULAR_IZQ, DE_DP5_1)?;
                Self::mezclar(a, MEZCLA_AURICULAR_DER, DE_DP5_2)?;
                a.escribir(INT_MSM, 1 << 11)?;
                a.cambiar(BLOQUE_AURICULARES, 1, 1)?;
                a.hasta("los auriculares no terminan de encender", INT_MSM, 1 << 11, 1 << 11, 2000)?;
            }
            ALTAVOCES => {
                Self::mezclar(a, MEZCLA_ALTAVOZ_IZQ, DE_DP6_1)?;
                Self::mezclar(a, MEZCLA_ALTAVOZ_DER, DE_DP6_2)?;
                a.escribir(INT_CLASE_D, 0xc0)?;
                a.cambiar(BLOQUE_ALTAVOCES, 0x3, 0x3)?;
                a.hasta("los altavoces no terminan de encender", INT_CLASE_D, 0xc0, 0xc0, 100)?;
            }
            MICROFONOS => {
                Self::asentar(a, &[0x8044, 0x8048], VOLUMEN_DECIMADOR34, 0x0038_0038, 0x30)?;
                Self::mezclar(a, DP1_CANAL1, DE_DECIMADOR3)?;
                Self::mezclar(a, DP1_CANAL2, DE_DECIMADOR4)?;
            }
            _ => {
                // El micrófono de la diadema va en la primera entrada del ADC.
                a.cambiar(ADC_CONTROL1, 0x10, 0)?;
                Self::polarizar(a, true)?;
                Self::asentar(a, &[0x803c], VOLUMEN_DECIMADOR12, 0x0038_0038, 0x1)?;
                Self::mezclar(a, DP2_CANAL1, DE_DECIMADOR1)?;
                Self::mezclar(a, DP2_CANAL2, DE_DECIMADOR1)?;
            }
        }
        self.poner_volumen(a, punto)?;
        Ok(())
    }

    fn apagar_punto(&mut self, a: &Acceso, punto: usize) -> Result<(), Fallo> {
        match punto {
            AURICULARES => {
                a.cambiar(BLOQUE_AURICULARES, 1, 0)?;
                Self::mezclar(a, MEZCLA_AURICULAR_IZQ, 0)?;
                Self::mezclar(a, MEZCLA_AURICULAR_DER, 0)?;
            }
            ALTAVOCES => {
                a.cambiar(BLOQUE_ALTAVOCES, 0x3, 0)?;
                Self::mezclar(a, MEZCLA_ALTAVOZ_IZQ, 0)?;
                Self::mezclar(a, MEZCLA_ALTAVOZ_DER, 0)?;
            }
            MICROFONOS => {
                Self::mezclar(a, DP1_CANAL1, 0)?;
                Self::mezclar(a, DP1_CANAL2, 0)?;
                a.cambiar(BLOQUE_ENTRADAS, 0x30, 0)?;
            }
            _ => {
                Self::mezclar(a, DP2_CANAL1, 0)?;
                Self::mezclar(a, DP2_CANAL2, 0)?;
                a.cambiar(BLOQUE_ENTRADAS, 0x1, 0)?;
                if !self.diadema {
                    Self::polarizar(a, false)?;
                }
            }
        }
        if !self.activos.iter().any(|&x| x) {
            a.cambiar(BLOQUE_MEZCLA, 1, 0)?;
            self.apagar_pll(a)?;
        }
        Ok(())
    }
}

impl Chip for Cs42l43 {
    fn nombre(&self) -> String {
        String::from("CS42L43")
    }

    fn puntos(&self) -> &[DefPunto] {
        &self.puntos
    }

    fn admite(&self) -> Admite {
        Admite { frecuencias: &[44_100, 48_000], profundidades: &[16, 24] }
    }

    fn arrancar(&mut self, a: &Acceso, e: &mut Entorno) -> Result<(), Fallo> {
        self.activos = [false; 4];
        self.pll = false;
        self.mirada = false;
        self.presente = false;
        self.diadema = false;
        let pieza = a.leer(DEVID).con("leer la identidad")?;
        if pieza != PIEZA {
            return Err(Fallo::no_soportado(&format!("no es un CS42L43: dice {pieza:#08x}")));
        }
        Self::apartar_mcu(a, e).con("microcontrolador")?;
        a.tanda(&AJUSTES).con("ajustes de arranque")?;
        // La detección de la clavija: sensor de punta con medio segundo de
        // rebote y los tiempos de la detección de tipo.
        a.cambiar(PUNTA_REBOTE, 0xbf, 0x80 | 3 << 3 | 3)?;
        a.cambiar(DIADEMA2, 0x3 << 26 | 0x3 << 15 | 0x7 << 8, 0x3 << 26 | 0x2 << 15 | 0x4 << 8)?;
        a.cambiar(AUTOCONTROL, 0x3 << 30 | 1 << 23 | 0x7, 0x3 << 30 | 1 << 23)?;
        a.cambiar(PDNCNTL, 0x2, 0)
    }

    fn configurar(&mut self, a: &Acceso, _punto: usize, enlace: &Enlace, _e: &mut Entorno) -> Result<(), Fallo> {
        let EnlaceDigital::SoundWire(p) = &enlace.digital else {
            return Err(Fallo::no_soportado("el CS42L43 fuera de SoundWire"));
        };
        let frecuencia = enlace.formato.frecuencia;
        // El intervalo de muestra va en posiciones de bit, dos por ciclo del
        // reloj del bus.
        let bus = u32::from(p.intervalo_muestra).saturating_mul(frecuencia) / 2;
        if self.pll && bus != self.reloj_bus {
            return Err(Fallo::protocolo("el reloj del bus cambió con el CS42L43 sonando"));
        }
        self.reloj_bus = bus;
        a.cambiar(FRECUENCIA1, 0x1f, if frecuencia == 44_100 { 0x0b } else { 0x03 })
    }

    fn activar(&mut self, a: &Acceso, punto: usize, si: bool, _e: &mut Entorno) -> Result<(), Fallo> {
        if let Some(x) = self.activos.get_mut(punto) {
            *x = si;
        }
        if !si {
            return self.apagar_punto(a, punto);
        }
        let r = self.encender(a, punto);
        if r.is_err()
            && let Some(x) = self.activos.get_mut(punto)
        {
            *x = false;
        }
        r
    }

    fn volumen(&mut self, a: &Acceso, punto: usize, volumen: u32, silencio: bool) -> Result<Option<i32>, Fallo> {
        if let Some(x) = self.volumenes.get_mut(punto) {
            *x = (volumen, silencio);
        }
        if self.activos.get(punto).copied().unwrap_or(false) {
            return Ok(Some(self.poner_volumen(a, punto)?));
        }
        let escala = if punto == AURICULARES { ESCALA_AURICULARES } else { ESCALA_DIGITAL };
        Ok(Some(escala.crudo(volumen).1))
    }

    fn clavija(&mut self, a: &Acceso) -> Result<Option<Clavija>, Fallo> {
        if !self.mirada {
            // El sensor tarda en dar su primera lectura firme.
            Self::dormir(500);
        }
        let presente = (a.leer(PUNTA_ESTADO)? >> 2) & 3 == 3;
        if presente != self.presente || !self.mirada {
            self.mirada = true;
            self.presente = presente;
            self.diadema = false;
            if presente {
                self.diadema = Self::mirar_tipo(a)?;
                if self.diadema {
                    Self::polarizar(a, true)?;
                }
            } else {
                Self::soltar_clavija(a)?;
            }
        }
        Ok(Some(Clavija { auriculares: self.presente, microfono: self.diadema }))
    }

    fn apagar(&mut self, a: &Acceso) -> Result<(), Fallo> {
        self.activos = [false; 4];
        for punto in [AURICULARES, ALTAVOCES, MICROFONOS, DIADEMA] {
            self.apagar_punto(a, punto)?;
        }
        Self::soltar_clavija(a)
    }

    fn registros_de_informe(&self) -> &[(&'static str, u32)] {
        &[("identidad", DEVID), ("etapa del microcontrolador", MCU_ETAPA), ("clavija", PUNTA_ESTADO), ("PLL", PLL)]
    }
}
