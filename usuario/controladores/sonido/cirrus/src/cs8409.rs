//! CS8409 con CS42L42: un puente que no tiene nada analógico. El sonido sale
//! por sus puertos serie hacia uno o dos CS42L42, que se manejan por el I2C
//! del puente (coeficientes del nodo de fabricante): arranque, volumen,
//! detección de audífonos y diadema (CTIA/OMTP) y reposo. Trabaja a 48 kHz.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::tiempo::{Duracion, Instante};

use controlador::avisos::Avisos;
use controlador::buses::hda::CodecHda;
use controlador::familias::sonido::{Componente, Presencia, Punto};
use controlador::Fallo;

use codec_hda::codec::Codec;
use codec_hda::verbos::*;
use codec_hda::{Arreglo, Bus, CodecFabricante, CodecGenerico, Perfil, PerfilEapd, SIN_RASGOS, Salidas, armar, hardware};

use crate::datos8409::*;
use crate::{fijar_coeficiente, leer_coeficiente};

const NODO_PUENTE: u16 = 0x47;
const PIN_AUDIFONOS: u16 = 0x24;
const PIN_LINEA: u16 = 0x25;
const PIN_ALTAVOCES: u16 = 0x2c;
const PIN_MICRO: u16 = 0x34;
const SALIDA_PIN: u32 = 0x40;
const V_FIJAR_MASCARA_DESPERTAR: u32 = 0x718;
const V_FIJAR_MASCARA_ESPONTANEA_GPIO: u32 = 0x719;
/// El bit de 48 kHz en `FRECUENCIAS`.
const BIT_48K: u32 = 1 << 6;

const ARREGLO: &[Arreglo] = &[Arreglo { pines: PINES, ..Arreglo::NINGUNO }];
const ARREGLO_SIN_DMIC: &[Arreglo] = &[Arreglo { pines: PINES_SIN_DMIC, ..Arreglo::NINGUNO }];
const ARREGLO_DOLPHIN: &[Arreglo] = &[Arreglo { pines: PINES_DOLPHIN, ..Arreglo::NINGUNO }];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Clavija {
    Vacia,
    Ctia,
    Omtp,
    Audifonos,
}

/// Un CS42L42 colgado del puente.
struct Acompanante {
    direccion: u16,
    reinicio: u8,
    inicio: &'static [(u16, u8, u32)],
    salida: u16,
    micro: Option<u16>,
    /// No distingue diademas: lo que entre son audífonos o una línea.
    sin_tipo: bool,
    pagina: u8,
    clavija: Clavija,
    escala_0db: bool,
    volumen: (u32, bool),
    captura: (u32, bool),
    sonando: bool,
    grabando: bool,
}

impl Acompanante {
    fn nuevo(direccion: u16, reinicio: u16, inicio: &'static [(u16, u8, u32)], salida: u16, micro: Option<u16>) -> Acompanante {
        Acompanante {
            direccion,
            reinicio: reinicio as u8,
            inicio,
            salida,
            micro,
            sin_tipo: false,
            pagina: 0,
            clavija: Clavija::Vacia,
            escala_0db: false,
            volumen: (100, false),
            captura: (100, false),
            sonando: false,
            grabando: false,
        }
    }

    fn esperar(bus: &Bus) -> Result<(), Fallo> {
        let fin = Instante::ahora().mas(Duracion::desde_ms(20));
        loop {
            if leer_coeficiente(bus, NODO_PUENTE, P_I2C_STS)? & 0x18 != 0 {
                return Ok(());
            }
            if fin.vencido() {
                return Err(hardware("el I2C del CS8409 no terminó en 20 ms: el CS42L42 no contesta"));
            }
            nv::hilo::dormir(Duracion::desde_ms(2));
        }
    }

    /// Enciende el reloj del I2C, apunta al acompañante y a la página del
    /// registro.
    fn preparar(&mut self, bus: &Bus, registro: u16) -> Result<(), Fallo> {
        let config = leer_coeficiente(bus, NODO_PUENTE, 0)?;
        if config & 0x0008 == 0 {
            fijar_coeficiente(bus, NODO_PUENTE, 0, config | 0x0008)?;
        }
        fijar_coeficiente(bus, NODO_PUENTE, P_I2C_ADDR, self.direccion)?;
        let pagina = (registro >> 8) as u8;
        if pagina != self.pagina {
            fijar_coeficiente(bus, NODO_PUENTE, P_I2C_QWRITE, u16::from(pagina))?;
            Self::esperar(bus)?;
            self.pagina = pagina;
        }
        Ok(())
    }

    fn escribir(&mut self, bus: &Bus, registro: u16, valor: u16) -> Result<(), Fallo> {
        self.preparar(bus, registro)?;
        fijar_coeficiente(bus, NODO_PUENTE, P_I2C_QWRITE, (registro << 8) | (valor & 0xff))?;
        Self::esperar(bus)
    }

    fn leer(&mut self, bus: &Bus, registro: u16) -> Result<u16, Fallo> {
        self.preparar(bus, registro)?;
        fijar_coeficiente(bus, NODO_PUENTE, P_I2C_QREAD, registro << 8)?;
        Self::esperar(bus)?;
        Ok(leer_coeficiente(bus, NODO_PUENTE, P_I2C_QREAD)? & 0xff)
    }

    /// La atenuación del DAC, de 0 a 63 dB.
    fn atenuacion(&self) -> u16 {
        ((100 - self.volumen.0.min(100)) * 63 / 100) as u16
    }

    fn aplicar_volumen(&mut self, bus: &Bus) -> Result<(), Fallo> {
        let valor = if !self.sonando || self.volumen.1 { 0x3f } else { self.atenuacion() };
        self.escribir(bus, C42_MIXER_CHA_VOL, valor)?;
        self.escribir(bus, C42_MIXER_CHB_VOL, valor)
    }

    /// Decibeles del ADC, de -96 a 0.
    fn db_captura(&self) -> i32 {
        -(((100 - self.captura.0.min(100)) * 96 / 100) as i32)
    }

    fn aplicar_captura(&mut self, bus: &Bus) -> Result<(), Fallo> {
        let valor = if !self.grabando || self.captura.1 { 0x9f } else { u16::from(self.db_captura() as i8 as u8) };
        self.escribir(bus, C42_ADC_VOLUME, valor)
    }

    fn encender(&mut self, bus: &Bus) -> Result<(), Fallo> {
        self.pagina = 0;
        for &(registro, valor, espera) in self.inicio {
            self.escribir(bus, registro, u16::from(valor))?;
            if espera > 0 {
                nv::hilo::dormir(Duracion::desde_us(u64::from(espera)));
            }
        }
        // Las interrupciones pendientes se limpian leyéndolas.
        for registro in [C42_CODEC_STATUS, C42_DET_INT_STATUS1, C42_DET_INT_STATUS2, C42_TSRS_PLUG_STATUS] {
            self.leer(bus, registro)?;
        }
        let mut salida = self.leer(bus, C42_HP_CTL)?;
        if self.escala_0db {
            salida |= C42_FULL_SCALE_VOL_MASK;
        }
        // Sin silencio analógico en los dos canales.
        self.escribir(bus, C42_HP_CTL, salida & !0x0c)?;
        // Detección de la clavija y su interrupción.
        self.escribir(bus, C42_HSBIAS_SC_AUTOCTL, 0x20)?;
        self.escribir(bus, C42_WAKE_CTL, 0x00c1)?;
        nv::hilo::dormir(Duracion::desde_us(2500));
        self.escribir(bus, C42_WAKE_CTL, 0x00c0)?;
        self.leer(bus, C42_TSRS_PLUG_STATUS)?;
        self.escribir(bus, C42_TSRS_PLUG_INT_MASK, 0xf3)?;
        self.clavija = Clavija::Vacia;
        self.aplicar_volumen(bus)?;
        self.aplicar_captura(bus)
    }

    fn dormir(&mut self, bus: &Bus) -> Result<(), Fallo> {
        for (registro, valor) in [
            (C42_DAC_CTL2, 0x02),
            (C42_HS_CLAMP_DISABLE, 0x00),
            (C42_MIXER_CHA_VOL, 0x3f),
            (C42_MIXER_ADC_VOL, 0x3f),
            (C42_MIXER_CHB_VOL, 0x3f),
            (C42_HP_CTL, 0x0d),
            (C42_ASP_RX_DAI0_EN, 0x00),
            (C42_ASP_CLK_CFG, 0x00),
            (C42_PWR_CTL1, 0xfe),
            (C42_PWR_CTL2, 0x8c),
            (C42_PWR_CTL1, 0xff),
        ] {
            self.escribir(bus, registro, valor)?;
        }
        let fin = Instante::ahora().mas(Duracion::desde_ms(100));
        while self.leer(bus, C42_CODEC_STATUS)? & 1 == 0 {
            if fin.vencido() {
                return Err(hardware("el CS42L42 no terminó de apagarse en 100 ms"));
            }
            nv::hilo::dormir(Duracion::desde_ms(2));
        }
        self.escribir(bus, C42_PWR_CTL2, 0x9c)?;
        self.clavija = Clavija::Vacia;
        self.pagina = 0;
        Ok(())
    }

    /// Distingue a mano entre CTIA, OMTP y sin micrófono comparando la tensión
    /// con las dos posiciones de los interruptores de masa.
    fn detectar_a_mano(&mut self, bus: &Bus) -> Result<u16, Fallo> {
        self.escribir(bus, C42_HSDET_CTL2, 1 << C42_HSDET_CTRL_SHIFT)?;
        let niveles = (C42_HSDET_COMP1_LVL_VAL << C42_HSDET_COMP1_LVL_SHIFT) | (C42_HSDET_COMP2_LVL_VAL << C42_HSDET_COMP2_LVL_SHIFT);
        self.escribir(bus, C42_HSDET_CTL1, niveles)?;
        let mut uno = 0;
        let mut dos = 0;
        for (paso, interruptores) in [C42_HSDET_SW_COMP1, C42_HSDET_SW_COMP2].into_iter().enumerate() {
            self.escribir(bus, C42_HS_SWITCH_CTL, interruptores)?;
            nv::hilo::dormir(Duracion::desde_ms(100));
            let estado = self.leer(bus, C42_HS_DET_STATUS)?;
            uno |= ((estado & C42_HSDET_COMP1_OUT_MASK) >> C42_HSDET_COMP1_OUT_SHIFT) << paso;
            dos |= ((estado & C42_HSDET_COMP2_OUT_MASK) >> C42_HSDET_COMP2_OUT_SHIFT) << paso;
        }
        let (tipo, interruptores) = if uno == C42_HSDET_COMP_TYPE1 {
            (C42_PLUG_CTIA, C42_HSDET_SW_TYPE1)
        } else if uno == C42_HSDET_COMP_TYPE2 {
            (C42_PLUG_OMTP, C42_HSDET_SW_TYPE2)
        } else if dos == C42_HSDET_COMP_TYPE1 {
            (C42_PLUG_CTIA, C42_HSDET_SW_TYPE1)
        } else if dos == C42_HSDET_COMP_TYPE2 {
            (C42_PLUG_OMTP, C42_HSDET_SW_TYPE2)
        } else if dos == C42_HSDET_COMP_TYPE3 {
            (C42_PLUG_HEADPHONE, C42_HSDET_SW_TYPE3)
        } else {
            (C42_PLUG_INVALID, C42_HSDET_SW_TYPE4)
        };
        self.escribir(bus, C42_HS_SWITCH_CTL, interruptores)?;
        self.escribir(bus, C42_HSDET_CTL2, 0)?;
        let niveles = (C42_HSDET_COMP1_LVL_DEFAULT << C42_HSDET_COMP1_LVL_SHIFT) | (C42_HSDET_COMP2_LVL_DEFAULT << C42_HSDET_COMP2_LVL_SHIFT);
        self.escribir(bus, C42_HSDET_CTL1, niveles)?;
        Ok(tipo)
    }

    /// Corre la detección automática de la clavija y espera su resultado.
    fn reconocer(&mut self, bus: &Bus) -> Result<Clavija, Fallo> {
        self.leer(bus, C42_CODEC_STATUS)?;
        self.leer(bus, C42_DET_STATUS1)?;
        self.escribir(bus, C42_TSRS_PLUG_INT_MASK, 0xff)?;
        self.leer(bus, C42_TSRS_PLUG_STATUS)?;
        self.escribir(bus, C42_PWR_CTL2, 0x87)?;
        self.escribir(bus, C42_DAC_CTL2, 0x86)?;
        self.escribir(bus, C42_MISC_DET_CTL, 0x07)?;
        self.escribir(bus, C42_CODEC_INT_MASK, 0xfd)?;
        self.escribir(bus, C42_HSDET_CTL2, 0x80)?;
        nv::hilo::dormir(Duracion::desde_ms(20));
        self.escribir(bus, C42_HSDET_CTL1, 0x77)?;
        self.escribir(bus, C42_HSDET_CTL2, 0xc0)?;

        let fin = Instante::ahora().mas(Duracion::desde_ms(2000));
        while self.leer(bus, C42_CODEC_STATUS)? & C42_HSDET_AUTO_DONE_MASK == 0 {
            if fin.vencido() {
                return Err(hardware("el CS42L42 no terminó de reconocer la clavija en 2 s"));
            }
            nv::hilo::dormir(Duracion::desde_ms(10));
        }
        self.escribir(bus, C42_CODEC_INT_MASK, 0xff)?;
        let mut tipo = (self.leer(bus, C42_HS_DET_STATUS)? & C42_HSDET_TYPE_MASK) >> C42_HSDET_TYPE_SHIFT;
        self.escribir(bus, C42_HSDET_CTL2, 0x80)?;
        if tipo == C42_PLUG_INVALID || tipo == C42_PLUG_HEADPHONE {
            tipo = self.detectar_a_mano(bus)?;
        }
        self.escribir(bus, C42_DAC_CTL2, 0x02)?;
        self.escribir(bus, C42_TSRS_PLUG_INT_MASK, 0xf3)?;
        Ok(if tipo == C42_PLUG_CTIA {
            Clavija::Ctia
        } else if tipo == C42_PLUG_OMTP {
            Clavija::Omtp
        } else if tipo == C42_PLUG_HEADPHONE {
            Clavija::Audifonos
        } else {
            Clavija::Vacia
        })
    }

    /// `true` si la clavija cambió.
    fn mirar(&mut self, bus: &Bus) -> Result<bool, Fallo> {
        let estado = self.leer(bus, C42_TSRS_PLUG_STATUS)?;
        let punta = (estado & (C42_TS_PLUG_MASK | C42_TS_UNPLUG_MASK)) >> C42_TS_PLUG_SHIFT;
        let ahora = if punta == C42_TS_PLUG {
            if self.clavija != Clavija::Vacia {
                return Ok(false);
            }
            if self.sin_tipo { Clavija::Audifonos } else { self.reconocer(bus)? }
        } else if punta == C42_TS_UNPLUG {
            Clavija::Vacia
        } else {
            // La clavija va a medias: se deja como estaba.
            return Ok(false);
        };
        let cambio = ahora != self.clavija;
        self.clavija = ahora;
        Ok(cambio)
    }
}

struct Puente {
    variante: Variante,
    acompanantes: Vec<Acompanante>,
    /// Línea GPIO que enciende el amplificador de los altavoces (0 si no hay).
    altavoces: u8,
}

impl Puente {
    fn nuevo(variante: Variante) -> Puente {
        let mut acompanantes = Vec::new();
        let altavoces = if variante == Variante::Dolphin {
            acompanantes.push(Acompanante::nuevo(DOLPHIN_C0_I2C_ADDR, DOLPHIN_C0_RESET, INICIO_DOLPHIN_0, PIN_AUDIFONOS, Some(PIN_MICRO)));
            let mut linea = Acompanante::nuevo(DOLPHIN_C1_I2C_ADDR, DOLPHIN_C1_RESET, INICIO_DOLPHIN_1, PIN_LINEA, None);
            linea.sin_tipo = true;
            acompanantes.push(linea);
            0
        } else {
            let mut a = Acompanante::nuevo(C42_I2C_ADDR, P_C42_RESET, INICIO_42, PIN_AUDIFONOS, Some(PIN_MICRO));
            a.escala_0db = matches!(variante, Variante::Odin | Variante::WarlockMlk | Variante::WarlockMlkDosMicros);
            acompanantes.push(a);
            (if matches!(variante, Variante::Cyborg | Variante::Odin) { P_CYBORG_SPEAKER_PDN } else { P_WARLOCK_SPEAKER_PDN }) as u8
        };
        Puente { variante, acompanantes, altavoces }
    }

    fn gpio(&self, bus: &Bus, codec: &Codec, dato: u8) -> Result<(), Fallo> {
        let Some(grupo) = codec.grupo_audio else { return Ok(()) };
        bus.v12(grupo, V_FIJAR_GPIO_DATO, u32::from(dato)).map(|_| ())
    }

    fn reinicios(&self) -> u8 {
        self.acompanantes.iter().fold(0, |m, a| m | a.reinicio)
    }

    /// Los altavoces internos callan mientras haya audífonos.
    fn callar_altavoces(&self, bus: &Bus, codec: &Codec) -> Result<(), Fallo> {
        if self.variante == Variante::Dolphin || codec.widget(PIN_ALTAVOCES).is_none() {
            return Ok(());
        }
        let hay = self.acompanantes.iter().any(|a| a.clavija != Clavija::Vacia);
        bus.v12(PIN_ALTAVOCES, V_FIJAR_CONTROL_PIN, if hay { 0 } else { SALIDA_PIN }).map(|_| ())
    }

    fn arrancar(&mut self, bus: &Bus, codec: &Codec) -> Result<(), Fallo> {
        let Some(grupo) = codec.grupo_audio else { return Err(hardware("el CS8409 no tiene grupo de función de audio")) };
        let dolphin = self.variante == Variante::Dolphin;
        let despertar = if dolphin { DOLPHIN_C0_INT | DOLPHIN_C1_INT } else { 0x0018 };
        bus.v12(grupo, V_FIJAR_MASCARA_DESPERTAR, u32::from(despertar))?;
        bus.v12(NODO_PUENTE, 0x703, 1)?;
        fijar_coeficiente(bus, NODO_PUENTE, 0x0002, 0x0080)?;
        // I2C a 100 kHz.
        fijar_coeficiente(bus, NODO_PUENTE, 0x005b, 0x0200)?;

        let salidas = self.reinicios() | self.altavoces;
        bus.v12(grupo, V_FIJAR_GPIO_MASCARA, 0x3f)?;
        bus.v12(grupo, V_FIJAR_GPIO_DIRECCION, u32::from(salidas))?;
        // Acompañantes en reinicio mientras se arman los relojes.
        self.gpio(bus, codec, self.altavoces)?;

        let tabla = if dolphin { PUENTE_DOLPHIN } else { PUENTE };
        for &(indice, valor) in tabla {
            fijar_coeficiente(bus, NODO_PUENTE, indice, valor)?;
        }
        match self.variante {
            Variante::Bullseye => {
                for &(indice, valor) in PUENTE_BULLSEYE {
                    fijar_coeficiente(bus, NODO_PUENTE, indice, valor)?;
                }
            }
            Variante::Cyborg | Variante::WarlockMlkDosMicros => fijar_coeficiente(bus, NODO_PUENTE, P_DMIC_CFG, 0x0003)?,
            Variante::Odin => fijar_coeficiente(bus, NODO_PUENTE, P_PAD_CFG_SLW_RATE_CTRL, 0xfc00)?,
            _ => {}
        }

        self.gpio(bus, codec, self.altavoces | self.reinicios())?;
        nv::hilo::dormir(Duracion::desde_ms(10));
        for a in &mut self.acompanantes {
            a.encender(bus)?;
        }
        // La línea de interrupción de los acompañantes avisa como respuesta
        // no solicitada del grupo de audio.
        let interrupciones = if dolphin { DOLPHIN_C0_INT | DOLPHIN_C1_INT } else { P_C42_INT };
        bus.v12(grupo, V_FIJAR_MASCARA_ESPONTANEA_GPIO, u32::from(interrupciones))?;
        bus.v12(grupo, V_FIJAR_NO_SOLICITADA, 0x80)?;
        self.callar_altavoces(bus, codec)
    }
}

impl Perfil for Puente {
    fn iniciar(&mut self, bus: &Bus, codec: &Codec, _puntos: &Salidas) -> Result<(), Fallo> {
        self.arrancar(bus, codec)
    }

    fn apagar(&mut self, bus: &Bus, codec: &Codec, _puntos: &Salidas) -> Result<(), Fallo> {
        if let Some(grupo) = codec.grupo_audio {
            bus.v12(grupo, V_FIJAR_NO_SOLICITADA, 0)?;
            bus.v12(grupo, V_FIJAR_MASCARA_ESPONTANEA_GPIO, 0)?;
        }
        for a in &mut self.acompanantes {
            a.dormir(bus)?;
        }
        let reloj = leer_coeficiente(bus, NODO_PUENTE, 0)?;
        fijar_coeficiente(bus, NODO_PUENTE, 0, reloj & !0x0008)?;
        self.gpio(bus, codec, 0)
    }

    fn vigilar(&mut self, bus: &Bus, codec: &Codec) -> Result<bool, Fallo> {
        let mut cambio = false;
        for a in &mut self.acompanantes {
            cambio |= a.mirar(bus)?;
        }
        if cambio {
            self.callar_altavoces(bus, codec)?;
        }
        Ok(cambio)
    }

    fn flujo(&mut self, bus: &Bus, codec: &Codec, punto: &Punto, activo: bool) -> Result<(), Fallo> {
        for a in &mut self.acompanantes {
            if a.salida == punto.nodo {
                a.sonando = activo;
                a.aplicar_volumen(bus)?;
            } else if a.micro == Some(punto.nodo) {
                a.grabando = activo;
                a.aplicar_captura(bus)?;
            }
        }
        self.callar_altavoces(bus, codec)
    }

    fn ajustar(&self, punto: &mut Punto) {
        for a in &self.acompanantes {
            let conectado = if a.salida == punto.nodo {
                a.clavija != Clavija::Vacia
            } else if a.micro == Some(punto.nodo) {
                matches!(a.clavija, Clavija::Ctia | Clavija::Omtp)
            } else {
                continue;
            };
            punto.presencia = if conectado { Presencia::Conectado } else { Presencia::Desconectado };
        }
        // Los puertos serie van a 48 kHz.
        for modo in &mut punto.modos {
            if modo.frecuencias & BIT_48K != 0 {
                modo.frecuencias = BIT_48K;
            }
        }
    }

    fn volumen(&mut self, bus: &Bus, _codec: &Codec, punto: &Punto, volumen: u32, silencio: bool) -> Option<Result<Option<i32>, Fallo>> {
        for a in &mut self.acompanantes {
            if a.salida == punto.nodo {
                a.volumen = (volumen, silencio);
                let db = -i32::from(a.atenuacion()) * 10;
                return Some(a.aplicar_volumen(bus).map(|()| Some(db)));
            }
            if a.micro == Some(punto.nodo) {
                a.captura = (volumen, silencio);
                let db = a.db_captura() * 10;
                return Some(a.aplicar_captura(bus).map(|()| Some(db)));
            }
        }
        None
    }

    fn describir(&self) -> String {
        let mut t = format!("CS8409 con {} CS42L42 ({:?})", self.acompanantes.len(), self.variante);
        for a in &self.acompanantes {
            t.push_str(match a.clavija {
                Clavija::Vacia => "; nada enchufado",
                Clavija::Ctia => "; diadema CTIA",
                Clavija::Omtp => "; diadema OMTP",
                Clavija::Audifonos => "; audífonos",
            });
        }
        t
    }
}

pub fn iniciar(hda: Box<dyn CodecHda>, avisos: Avisos) -> Result<Componente, Fallo> {
    let (fabricante, equipo) = hda.subsistema_controlador();
    let pci = (u32::from(fabricante) << 16) | u32::from(equipo);
    let propio = hda.subsistema();
    let Some(&(_, variante)) = EQUIPOS.iter().find(|(s, _)| *s == pci || *s == propio) else {
        // Sin saber cómo está cableado no se toca el puente.
        let codec: CodecFabricante<PerfilEapd> = armar(hda, avisos, &[], &[], |_| PerfilEapd)?;
        return Ok(Componente::Codec(Box::new(codec)));
    };
    let arreglos = match variante {
        Variante::Dolphin => ARREGLO_DOLPHIN,
        Variante::Odin => ARREGLO_SIN_DMIC,
        _ => ARREGLO,
    };
    let generico = CodecGenerico::nuevo(hda, avisos, arreglos)?;
    Ok(Componente::Codec(Box::new(CodecFabricante::nuevo(generico, Puente::nuevo(variante), &SIN_RASGOS))))
}
