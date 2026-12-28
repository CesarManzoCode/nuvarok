//! Awinic AW88399 por I²C (registros de 8 bits con valores de 16): amplificador
//! con DSP propio. Todo lo que se le escribe (registros, configuración y
//! firmware del DSP) viene en `aw88399_acf.bin`; el voltaje se corrige con lo
//! que el chip trae grabado de fábrica. Su PLL sigue al reloj de bit del
//! enlace, así que se termina de encender cuando ese reloj ya corre.

use alloc::string::String;

use biblioteca as nv;
use controlador::familias::sonido::{Enlace, TipoPunto};
use controlador::{Con, Fallo};
use nv::tiempo::Duracion;

use crate::acceso::Acceso;
use crate::acf::{self, Perfil};
use crate::chip::{Chip, DefPunto, Entorno, Escala};

pub const ARCHIVO: &str = "aw88399_acf.bin";
const PIEZA: u32 = 0x2183;

const ID: u32 = 0x00;
const ESTADO: u32 = 0x01;
const INTERRUPCIONES: u32 = 0x02;
const CONTROL: u32 = 0x04;
const VOLUMEN: u32 = 0x05;
const I2S3: u32 = 0x08;
const PWM3: u32 = 0x16;
const I2SCFG1: u32 = 0x17;
const DEPURACION: u32 = 0x18;
const CRCPASA: u32 = 0x20;
const PERRO: u32 = 0x42;
const VCALB: u32 = 0x4a;
const CRC: u32 = 0x4b;
const PLL2: u32 = 0x51;
const VSN1: u32 = 0x3b;
const ELEVADOR10: u32 = 0x69;
const DSP_DIR: u32 = 0x40;
const DSP_DATO: u32 = 0x41;

// Bits de CONTROL.
const APAGADO: u32 = 1 << 0;
const SIN_AMPLIFICADOR: u32 = 1 << 1;
const SIN_DSP: u32 = 1 << 2;
const MUDO: u32 = 1 << 8;

const DSP_FIRMWARE: u32 = 0x8980;
const DSP_CONFIGURACION: u32 = 0x9b00;
const SILENCIO: u32 = 1023;
/// Unidades de 6/64 dB.
const ATENUACION: Escala = Escala { cero: 0, minimo: 1022, paso: -9 };
const INTENTOS: u32 = 40;

pub struct Aw88399 {
    puntos: [DefPunto; 1],
    perfil: Option<Perfil>,
    /// Lo que el perfil dice de cómo encender.
    con_dsp: bool,
    vcalb: u32,
    lectura_o: bool,
    tramado: bool,
    crc: u32,
    volumen_base: u32,
    atenuacion: u32,
    mudo: bool,
    encendido: bool,
    recargar: bool,
    /// Intentos de encendido hechos, mientras haya uno pendiente.
    intento: Option<u32>,
}

impl Aw88399 {
    pub fn nuevo() -> Aw88399 {
        Aw88399 {
            puntos: [DefPunto::salida(TipoPunto::Altavoz, "Altavoces", 2, 0)],
            perfil: None,
            con_dsp: false,
            vcalb: 0,
            lectura_o: false,
            tramado: false,
            crc: 0,
            volumen_base: 0,
            atenuacion: 0,
            mudo: false,
            encendido: false,
            recargar: false,
            intento: None,
        }
    }

    fn dormir(ms: u64) {
        nv::hilo::dormir(Duracion::desde_ms(ms));
    }

    fn si(a: &Acceso, registro: u32, bit: u32, si: bool) -> Result<(), Fallo> {
        a.cambiar(registro, bit, if si { bit } else { 0 })
    }

    /// Lee una palabra de la memoria del DSP. Leer la identidad después suelta
    /// la selección del DSP.
    fn dsp_leer(a: &Acceso, direccion: u32) -> Result<u32, Fallo> {
        a.escribir(DSP_DIR, direccion)?;
        let v = a.leer(DSP_DATO)?;
        a.leer(ID)?;
        Ok(v)
    }

    fn dsp_escribir(a: &Acceso, direccion: u32, valor: u32) -> Result<(), Fallo> {
        a.escribir(DSP_DIR, direccion)?;
        a.escribir(DSP_DATO, valor)?;
        a.leer(ID)?;
        Ok(())
    }

    fn dsp_subir(a: &Acceso, direccion: u32, datos: &[u8]) -> Result<(), Fallo> {
        a.escribir(DSP_DIR, direccion)?;
        for t in datos.chunks(128) {
            a.escribir_bloque(DSP_DATO, t)?;
        }
        Ok(())
    }

    fn poner_volumen(&self, a: &Acceso, valor: u32) -> Result<(), Fallo> {
        a.cambiar(VOLUMEN, SILENCIO, valor.min(SILENCIO))
    }

    fn volumen_actual(&self) -> u32 {
        if self.mudo { SILENCIO } else { self.volumen_base.saturating_add(self.atenuacion) }
    }

    /// Los registros del perfil, con el chip callado, apagado y sin DSP.
    fn registros(&mut self, a: &Acceso, perfil: &Perfil) -> Result<(), Fallo> {
        for &(registro, valor) in &perfil.registros {
            let (registro, mut valor) = (u32::from(registro), u32::from(valor));
            match registro {
                VCALB => {
                    self.vcalb = valor;
                    continue;
                }
                CONTROL => {
                    self.con_dsp = valor & SIN_DSP == 0;
                    valor |= APAGADO | SIN_DSP | MUDO;
                }
                I2S3 => valor &= !(1 << 9),
                VOLUMEN => self.volumen_base = valor & SILENCIO,
                DEPURACION => {
                    self.lectura_o = valor & (1 << 2) != 0;
                    self.tramado = valor & (1 << 15) != 0;
                }
                CRC => self.crc = valor,
                _ => {}
            }
            a.escribir(registro, valor)?;
        }
        Self::si(a, CONTROL, APAGADO, false)?;
        Self::dormir(1);
        self.poner_volumen(a, self.volumen_base)
    }

    /// Carga el perfil: registros, firmware del DSP (si se pide) y su
    /// configuración.
    fn cargar(&mut self, a: &Acceso, con_firmware: bool) -> Result<(), Fallo> {
        let perfil = self.perfil.take().ok_or_else(|| Fallo::protocolo("sin perfil cargado"))?;
        let r = self.cargar_perfil(a, &perfil, con_firmware);
        self.perfil = Some(perfil);
        r
    }

    fn cargar_perfil(&mut self, a: &Acceso, perfil: &Perfil, con_firmware: bool) -> Result<(), Fallo> {
        self.registros(a, perfil).con("registros del perfil")?;
        Self::si(a, CONTROL, MUDO, true)?;
        Self::si(a, CONTROL, SIN_DSP, true)?;
        // La memoria del DSP, con el oscilador mientras se escribe.
        a.cambiar(DEPURACION, 1 << 3, 0)?;
        let r = (|| {
            if Self::dsp_leer(a, 0x1f40)? != 0x4638 {
                return Err(Fallo::protocolo("la ROM del DSP no contesta lo esperado"));
            }
            Self::dsp_escribir(a, DSP_CONFIGURACION, 0x5555)?;
            if Self::dsp_leer(a, DSP_CONFIGURACION)? != 0x5555 {
                return Err(Fallo::protocolo("la memoria del DSP no guarda lo escrito"));
            }
            if con_firmware {
                Self::dsp_subir(a, DSP_FIRMWARE, &perfil.firmware).con("firmware del DSP")?;
            }
            Self::dsp_subir(a, DSP_CONFIGURACION, &perfil.configuracion).con("configuración del DSP")
        })();
        a.cambiar(DEPURACION, 1 << 3, 1 << 3)?;
        r
    }

    fn pll_enganchada(a: &Acceso) -> Result<bool, Fallo> {
        for _ in 0..10 {
            if a.leer(ESTADO)? & 0x11 == 0x11 {
                return Ok(true);
            }
            Self::dormir(2);
        }
        Ok(false)
    }

    /// Primero como está y, si no, probando antes con el otro origen de la PLL.
    fn esperar_pll(a: &Acceso) -> Result<(), Fallo> {
        if Self::pll_enganchada(a)? {
            return Ok(());
        }
        let falta = || Fallo::plazo("la PLL no engancha (sin reloj de bit)");
        if a.leer(PLL2)? & (1 << 14) == 0 {
            return Err(falta());
        }
        a.cambiar(PLL2, 1 << 14, 0)?;
        let primero = Self::pll_enganchada(a)?;
        a.cambiar(PLL2, 1 << 14, 1 << 14)?;
        Self::dormir(2);
        if primero && Self::pll_enganchada(a)? { Ok(()) } else { Err(falta()) }
    }

    fn esperar_amplificador(a: &Acceso) -> Result<(), Fallo> {
        let mut esperado = if a.leer(PWM3)? & (1 << 13) != 0 { 0x211 } else { 0x311 };
        // Con alimentación externa el elevador nunca avisa que terminó.
        if a.leer(ELEVADOR10)? & (1 << 2) != 0 {
            esperado &= !0x200;
        }
        let mut ultimo = 0;
        for _ in 0..10 {
            ultimo = a.leer(ESTADO)?;
            if ultimo & 0xb3b & esperado == esperado {
                return Ok(());
            }
            Self::dormir(2);
        }
        Err(Fallo::plazo(&alloc::format!("el amplificador no arranca (estado {ultimo:#06x})")))
    }

    /// Una de las sumas que el chip calcula sobre la memoria de su DSP.
    fn sumar(a: &Acceso, largo: usize, base: u32, activar: u32) -> Result<(), Fallo> {
        let fin = ((largo / 4) as u32).saturating_sub(1).saturating_add(base);
        a.cambiar(CRC, 0x0fff, fin)?;
        a.cambiar(CRC, activar, activar)?;
        Self::dormir(2);
        let pasa = (a.leer(CRCPASA)? >> 12) & 0x7;
        a.cambiar(CRC, activar, 0)?;
        if pasa == 4 { Ok(()) } else { Err(Fallo::protocolo("la memoria del DSP no pasa la suma")) }
    }

    fn comprobar_dsp(&self, a: &Acceso) -> Result<(), Fallo> {
        let Some(perfil) = &self.perfil else { return Err(Fallo::protocolo("sin perfil cargado")) };
        a.cambiar(I2SCFG1, 1, 1)?;
        let r = Self::sumar(a, perfil.firmware.len(), 0x4c0, 1 << 13)
            .and_then(|()| Self::sumar(a, perfil.configuracion.len(), 0xd80, 1 << 12));
        if r.is_ok() {
            a.escribir(CRC, self.crc)?;
        }
        a.cambiar(I2SCFG1, 1, 0)?;
        r
    }

    /// Lo grabado de fábrica: dos copias de 10 bits con signo que se juntan.
    fn grabado(&self, a: &Acceso, alto: u32, bajo: u32) -> Result<i64, Fallo> {
        let (x, y) = (a.leer(alto)? & 0x3ff, a.leer(bajo)? & 0x3ff);
        let v = i64::from(if self.lectura_o { x | y } else { x & y });
        Ok(if v & 0x200 != 0 { v - 0x400 } else { v })
    }

    /// Corrige la medida de voltaje con la ganancia de corriente y de voltaje
    /// de este chip.
    fn corregir_voltaje(&self, a: &Acceso) -> Result<(), Fallo> {
        let del_pin = a.leer(VSN1)? & (1 << 5) != 0;
        let corriente = self.grabado(a, 0x74, 0x78)? + 1000;
        let (voltaje, escala) = if del_pin {
            (self.grabado(a, 0x75, 0x79)? + 1000, 0x49bb)
        } else {
            let (x, y) = ((a.leer(0x76)? >> 9) & 0x3f, (a.leer(0x7a)? >> 9) & 0x3f);
            let v = i64::from(if self.lectura_o { x | y } else { x & y });
            let v = if v & 0x20 != 0 { v - 0x40 } else { v };
            (v * 2 + 1000, 0x3138)
        };
        if voltaje == 0 {
            return Err(Fallo::protocolo("la calibración de fábrica no sirve"));
        }
        let v = 0x1000 * escala / 0xc35 * corriente / voltaje * i64::from(self.vcalb);
        a.escribir(VCALB, ((v >> 12) as u32) & 0xffff)
    }

    fn arrancar_dsp(a: &Acceso) -> Result<(), Fallo> {
        Self::si(a, CONTROL, SIN_DSP, false)?;
        Self::dormir(1);
        for _ in 0..5 {
            if a.leer(PERRO)? & 0xff != 0 {
                return Ok(());
            }
            Self::dormir(2);
        }
        Err(Fallo::plazo("el DSP del amplificador no corre"))
    }

    fn limpiar_interrupciones(a: &Acceso) -> Result<u32, Fallo> {
        a.leer(INTERRUPCIONES)?;
        a.leer(INTERRUPCIONES)
    }

    fn pasos_de_encendido(&mut self, a: &Acceso) -> Result<(), Fallo> {
        a.cambiar(DEPURACION, 1 << 15, 0)?;
        Self::si(a, CONTROL, APAGADO, false)?;
        Self::dormir(2);
        Self::esperar_pll(a)?;
        Self::si(a, CONTROL, SIN_AMPLIFICADOR, false)?;
        Self::dormir(1);
        Self::esperar_amplificador(a)?;
        if self.con_dsp {
            // De aquí en adelante, si algo falla hay que volver a cargarlo.
            self.recargar = true;
            self.comprobar_dsp(a)?;
            Self::si(a, CONTROL, SIN_DSP, true)?;
            self.corregir_voltaje(a)?;
            Self::arrancar_dsp(a)?;
            self.recargar = false;
        }
        a.cambiar(I2S3, 1 << 9, 1 << 9)?;
        if self.tramado {
            a.cambiar(DEPURACION, 1 << 15, 1 << 15)?;
        }
        Self::si(a, CONTROL, MUDO, false)?;
        self.poner_volumen(a, self.volumen_actual())?;
        Self::limpiar_interrupciones(a)?;
        Ok(())
    }

    fn encender(&mut self, a: &Acceso) -> Result<(), Fallo> {
        if self.recargar {
            self.cargar(a, true)?;
            self.recargar = false;
        }
        let r = self.pasos_de_encendido(a);
        if r.is_ok() {
            self.encendido = true;
        } else {
            Self::si(a, CONTROL, SIN_DSP, true)?;
            Self::limpiar_interrupciones(a)?;
            Self::si(a, CONTROL, SIN_AMPLIFICADOR, true)?;
            Self::si(a, CONTROL, APAGADO, true)?;
        }
        r
    }

    fn parar(&mut self, a: &Acceso) -> Result<(), Fallo> {
        self.intento = None;
        if self.encendido {
            self.encendido = false;
            self.poner_volumen(a, SILENCIO)?;
            Self::si(a, CONTROL, MUDO, true)?;
            Self::dormir(4);
            a.cambiar(I2S3, 1 << 9, 0)?;
            Self::dormir(1);
            // Con un fallo anotado por el chip, el DSP se vuelve a cargar.
            if Self::limpiar_interrupciones(a)? & 0x31 != 0 {
                self.recargar = true;
            }
        }
        Self::si(a, CONTROL, MUDO, true)?;
        Self::si(a, CONTROL, SIN_DSP, true)?;
        Self::si(a, CONTROL, SIN_AMPLIFICADOR, true)?;
        Self::si(a, CONTROL, APAGADO, true)
    }
}

impl Chip for Aw88399 {
    fn nombre(&self) -> String {
        String::from("AW88399")
    }

    fn puntos(&self) -> &[DefPunto] {
        &self.puntos
    }

    fn es_amplificador(&self) -> bool {
        true
    }

    fn arrancar(&mut self, a: &Acceso, e: &mut Entorno) -> Result<(), Fallo> {
        self.encendido = false;
        self.recargar = false;
        self.intento = None;
        let pieza = a.leer(ID).con("leer la identidad")?;
        if pieza != PIEZA {
            return Err(Fallo::no_soportado(&alloc::format!("no es un AW88399: dice {pieza:#06x}")));
        }
        let imagen = e.firmware.leer(ARCHIVO).con(ARCHIVO)?;
        // Sin propiedades de la placa, el canal sale de la dirección (0x34 es
        // el primero).
        let canal = u16::from(e.indice).saturating_sub(0x34);
        self.perfil = Some(acf::perfil(&imagen, PIEZA, u16::from(e.indice), canal).con(ARCHIVO)?);
        self.cargar(a, true).con("cargar el perfil")?;
        self.parar(a)
    }

    fn configurar(&mut self, _a: &Acceso, _punto: usize, _enlace: &Enlace, _e: &mut Entorno) -> Result<(), Fallo> {
        // El formato del enlace viene en el perfil.
        Ok(())
    }

    fn activar(&mut self, a: &Acceso, _punto: usize, si: bool, _e: &mut Entorno) -> Result<(), Fallo> {
        if !si {
            return self.parar(a);
        }
        let firmware = self.recargar;
        self.cargar(a, firmware)?;
        self.recargar = false;
        self.intento = Some(0);
        Ok(())
    }

    fn pendiente(&self) -> Option<u64> {
        self.intento.map(|n| if n == 0 { 10 } else { 50 })
    }

    fn reintentar(&mut self, a: &Acceso, _e: &mut Entorno) -> Result<(), Fallo> {
        let Some(n) = self.intento else { return Ok(()) };
        match self.encender(a) {
            Ok(()) => {
                self.intento = None;
                Ok(())
            }
            Err(_) if n < INTENTOS => {
                self.intento = Some(n + 1);
                Ok(())
            }
            Err(f) => {
                self.intento = None;
                Err(f).con("encender el AW88399")
            }
        }
    }

    fn volumen(&mut self, a: &Acceso, _punto: usize, volumen: u32, silencio: bool) -> Result<Option<i32>, Fallo> {
        let (crudo, decimas) = ATENUACION.crudo(volumen);
        self.atenuacion = crudo;
        self.mudo = silencio || volumen == 0;
        if self.encendido {
            self.poner_volumen(a, self.volumen_actual())?;
        }
        Ok(Some(decimas))
    }

    fn apagar(&mut self, a: &Acceso) -> Result<(), Fallo> {
        self.parar(a)
    }

    fn registros_de_informe(&self) -> &[(&'static str, u32)] {
        &[("identidad", ID), ("estado", ESTADO), ("control", CONTROL), ("volumen", VOLUMEN)]
    }
}
