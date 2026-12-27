//! El controlador 8042: sus dos puertos de E/S, las órdenes, la configuración y
//! quién mandó cada byte (teclado, puerto auxiliar o uno de los cuatro del
//! multiplexor activo).

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::buses::acpi::PuertosEs;
use controlador::{Causa, Fallo, espera};
use ps2::{Puerto, orden};

// Registro de estado (leer 0x64).
const SALIDA_LLENA: u8 = 0x01;
const ENTRADA_LLENA: u8 = 0x02;
const ERROR_MUX: u8 = 0x04;
const DE_AUXILIAR: u8 = 0x20;
const PLAZO_VENCIDO: u8 = 0x40;
const PARIDAD: u8 = 0x80;

// Órdenes del controlador (escribir 0x64).
const LEER_CONFIG: u8 = 0x20;
const ESCRIBIR_CONFIG: u8 = 0x60;
const APAGAR_AUX: u8 = 0xa7;
const ENCENDER_AUX: u8 = 0xa8;
const PROBAR_AUX: u8 = 0xa9;
const AUTOPRUEBA: u8 = 0xaa;
const PROBAR_TECLADO: u8 = 0xab;
const APAGAR_TECLADO: u8 = 0xad;
const ENCENDER_TECLADO: u8 = 0xae;
const ECO_AUX: u8 = 0xd3;
const A_AUXILIAR: u8 = 0xd4;
/// `0x90 + n` antes de un byte lo manda al puerto `n` del multiplexor.
const A_MUX: u8 = 0x90;

// Bits de la configuración.
const INT_TECLADO: u8 = 0x01;
const INT_AUX: u8 = 0x02;
const SIN_RELOJ_TECLADO: u8 = 0x10;
const SIN_RELOJ_AUX: u8 = 0x20;
const TRADUCIR: u8 = 0x40;

const CONFIRMADO: u8 = 0xfa;
const REPETIR: u8 = 0xfe;

/// Cuánto puede tardar el controlador en aceptar o dar un byte.
const PLAZO_US: u64 = 25_000;
/// Cuánto puede tardar un aparato en contestar una orden.
const RESPUESTA_US: u64 = 200_000;
/// Y en terminar su autoprueba tras reiniciarse.
const REINICIO_US: u64 = 1_000_000;
/// Bytes que se guardan de otros puertos mientras se espera una respuesta.
const MAX_PENDIENTES: usize = 256;

/// De dónde vino un byte.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origen {
    Teclado,
    /// El puerto auxiliar `n`: siempre 0 sin multiplexor.
    Aux(u8),
}

pub struct Control {
    datos: Box<dyn PuertosEs>,
    mando: Box<dyn PuertosEs>,
    config: u8,
    pub hay_aux: bool,
    /// Multiplexor activo: versión, o 0 si no lo hay.
    pub mux: u8,
    pendientes: VecDeque<(Origen, u8)>,
    /// Teclas que llegaron mientras se le mandaba algo al teclado: no son
    /// respuestas y no se pierden.
    aplazados: VecDeque<(Origen, u8)>,
    /// Lo que se hizo y lo que falló.
    pub notas: Vec<String>,
}

impl Control {
    pub fn nuevo(datos: Box<dyn PuertosEs>, mando: Box<dyn PuertosEs>) -> Control {
        Control { datos, mando, config: 0, hay_aux: false, mux: 0, pendientes: VecDeque::new(), aplazados: VecDeque::new(), notas: Vec::new() }
    }

    fn estado(&self) -> u8 {
        self.mando.leer8(0).unwrap_or(0xff)
    }

    fn escribir(&self, al_mando: bool, byte: u8) -> Result<(), Fallo> {
        espera::exigir("el 8042 no acepta un byte", PLAZO_US, || self.estado() & ENTRADA_LLENA == 0)?;
        if al_mando { self.mando.escribir8(0, byte) } else { self.datos.escribir8(0, byte) }
    }

    pub fn mandar(&self, orden: u8) -> Result<(), Fallo> {
        self.escribir(true, orden)
    }

    /// El siguiente byte que haya, con su origen; `None` si no hay. Un byte que
    /// llegó mal se cuenta y se tira.
    fn tomar_byte(&mut self) -> Option<(Origen, u8)> {
        let estado = self.estado();
        // Todos los bits puestos: no hay controlador detrás.
        if estado == 0xff || estado & SALIDA_LLENA == 0 {
            return None;
        }
        let byte = self.datos.leer8(0).ok()?;
        let origen = if estado & DE_AUXILIAR == 0 {
            Origen::Teclado
        } else if self.mux != 0 {
            Origen::Aux(estado >> 6)
        } else {
            Origen::Aux(0)
        };
        // Con multiplexor, los bits altos son el puerto y el error va aparte.
        let malo = if self.mux != 0 && estado & DE_AUXILIAR != 0 {
            estado & ERROR_MUX != 0 && matches!(byte, 0xfc..=0xff)
        } else {
            estado & (PLAZO_VENCIDO | PARIDAD) != 0
        };
        if malo {
            self.nota(format!("un byte de {:?} llegó mal (estado {:#04x}, dato {:#04x})", origen, estado, byte));
            return None;
        }
        Some((origen, byte))
    }

    fn nota(&mut self, texto: String) {
        if self.notas.len() < 32 {
            self.notas.push(texto);
        }
    }

    /// Quedan bytes ya leídos sin repartir.
    pub fn hay_guardados(&self) -> bool {
        !self.aplazados.is_empty() || !self.pendientes.is_empty()
    }

    /// Lo siguiente que haya que repartir.
    pub fn siguiente(&mut self) -> Option<(Origen, u8)> {
        self.aplazados.pop_front().or_else(|| self.pendientes.pop_front()).or_else(|| self.tomar_byte())
    }

    /// Espera un byte de `origen`; los de otros se guardan.
    pub fn esperar(&mut self, origen: Origen, plazo_us: u64) -> Result<u8, Fallo> {
        if let Some(i) = self.pendientes.iter().position(|p| p.0 == origen)
            && let Some((_, b)) = self.pendientes.remove(i)
        {
            return Ok(b);
        }
        let mut hallado = None;
        espera::hasta(plazo_us, || {
            if let Some((o, b)) = self.tomar_byte() {
                if o == origen {
                    hallado = Some(b);
                } else if self.pendientes.len() < MAX_PENDIENTES {
                    self.pendientes.push_back((o, b));
                }
            }
            hallado.is_some()
        });
        hallado.ok_or_else(|| Fallo::plazo(&format!("la respuesta de {:?}", origen)))
    }

    /// La respuesta del propio controlador a una orden: llega como si fuera del
    /// teclado, salvo el eco del auxiliar.
    fn respuesta(&mut self) -> Result<u8, Fallo> {
        espera::exigir("la respuesta del 8042", PLAZO_US, || self.estado() & SALIDA_LLENA != 0)?;
        self.datos.leer8(0)
    }

    pub fn vaciar(&mut self) {
        for _ in 0..64 {
            if self.estado() & SALIDA_LLENA == 0 {
                break;
            }
            let _ = self.datos.leer8(0);
            espera::pausa_us(50);
        }
        self.pendientes.clear();
        self.aplazados.clear();
    }

    fn pedir(&mut self, orden: u8) -> Result<u8, Fallo> {
        self.mandar(orden)?;
        self.respuesta()
    }

    fn escribir_config(&mut self, config: u8) -> Result<(), Fallo> {
        self.mandar(ESCRIBIR_CONFIG)?;
        self.escribir(false, config)?;
        self.config = config;
        Ok(())
    }

    /// Byte que el controlador devuelve como si viniera del auxiliar.
    fn eco(&mut self, byte: u8) -> Result<u8, Fallo> {
        self.mandar(ECO_AUX)?;
        self.escribir(false, byte)?;
        self.respuesta()
    }

    /// Deja el controlador quieto y probado, sin traducción y sin
    /// interrupciones, y averigua si hay puerto auxiliar y multiplexor.
    pub fn iniciar(&mut self) -> Result<(), Fallo> {
        self.mux = 0;
        self.hay_aux = false;
        if self.estado() == 0xff {
            return Err(Fallo::ausente("no hay 8042 en 0x60/0x64"));
        }
        self.mandar(APAGAR_TECLADO)?;
        self.mandar(APAGAR_AUX)?;
        self.vaciar();
        let config = self.pedir(LEER_CONFIG)?;
        let quieta = config & !(INT_TECLADO | INT_AUX | TRADUCIR);
        self.escribir_config(quieta)?;

        // Hay controladores que fallan la autoprueba y funcionan: se anota.
        let mut prueba = 0;
        for _ in 0..5 {
            prueba = self.pedir(AUTOPRUEBA).unwrap_or(0);
            if prueba == 0x55 {
                break;
            }
            espera::pausa_ms(50);
        }
        if prueba != 0x55 {
            self.nota(format!("la autoprueba del 8042 dio {:#04x}; se sigue", prueba));
        }
        // La autoprueba puede dejar la configuración de fábrica.
        self.escribir_config(quieta)?;

        self.mandar(ENCENDER_AUX)?;
        let con_aux = self.pedir(LEER_CONFIG)? & SIN_RELOJ_AUX == 0;
        self.mandar(APAGAR_AUX)?;
        if con_aux {
            let eco = self.eco(0x5a);
            let linea = self.pedir(PROBAR_AUX).unwrap_or(0x01);
            self.hay_aux = eco.is_ok_and(|b| b == 0x5a) || matches!(linea, 0x00 | 0xfa | 0xff);
            if !self.hay_aux {
                self.nota(format!("el puerto auxiliar no pasó sus pruebas ({:#04x})", linea));
            }
        }
        let linea = self.pedir(PROBAR_TECLADO)?;
        if linea != 0 {
            self.nota(format!("la prueba del puerto del teclado dio {:#04x}", linea));
        }
        if self.hay_aux {
            self.buscar_multiplexor();
        }
        Ok(())
    }

    /// *Active Multiplexing*: tres ecos con valores señalados; un controlador sin
    /// él devuelve el tercero tal cual.
    fn buscar_multiplexor(&mut self) {
        self.vaciar();
        let version = (|c: &mut Control| -> Result<Option<u8>, Fallo> {
            if c.eco(0xf0)? != 0xf0 || c.eco(0x56)? != 0x56 {
                return Ok(None);
            }
            let v = c.eco(0xa4)?;
            // 0xac lo da la emulación de USB, que no lo es.
            Ok((v != 0xa4 && v != 0xac).then_some(v))
        })(self);
        if let Ok(Some(v)) = version {
            self.mux = v;
            for n in 0..4 {
                let _ = self.mandar(A_MUX + n).and_then(|()| self.mandar(ENCENDER_AUX));
            }
        }
        self.vaciar();
    }

    /// Enciende los relojes de los puertos y, con `interrupciones`, sus avisos.
    pub fn abrir(&mut self, interrupciones: bool) -> Result<(), Fallo> {
        self.mandar(ENCENDER_TECLADO)?;
        let mut config = self.config & !(SIN_RELOJ_TECLADO | SIN_RELOJ_AUX | INT_TECLADO | INT_AUX | TRADUCIR);
        if self.hay_aux {
            self.mandar(ENCENDER_AUX)?;
        } else {
            config |= SIN_RELOJ_AUX;
        }
        if interrupciones {
            config |= INT_TECLADO | if self.hay_aux { INT_AUX } else { 0 };
        }
        self.escribir_config(config)?;
        // Hay controladores que no dejan quitar la traducción: se lee lo que quedó.
        self.config = self.pedir_config().unwrap_or(config);
        Ok(())
    }

    /// Releer la configuración con los puertos ya abiertos.
    fn pedir_config(&mut self) -> Result<u8, Fallo> {
        self.mandar(LEER_CONFIG)?;
        self.esperar(Origen::Teclado, PLAZO_US)
    }

    /// El controlador pasa el juego 2 del teclado al juego 1.
    pub fn traduce(&self) -> bool {
        self.config & TRADUCIR != 0
    }

    /// Puertos apagados y sin interrupciones.
    pub fn cerrar(&mut self) {
        let _ = self.mandar(APAGAR_TECLADO);
        let _ = self.mandar(APAGAR_AUX);
        self.vaciar();
        let config = self.config & !(INT_TECLADO | INT_AUX);
        let _ = self.escribir_config(config);
    }

    fn al_aparato(&mut self, origen: Origen, byte: u8) -> Result<(), Fallo> {
        match origen {
            Origen::Teclado => {}
            Origen::Aux(n) if self.mux != 0 => self.mandar(A_MUX + (n & 3))?,
            Origen::Aux(_) => self.mandar(A_AUXILIAR)?,
        }
        self.escribir(false, byte)
    }

    /// Manda un byte a un aparato y espera que lo confirme.
    pub fn enviar(&mut self, origen: Origen, byte: u8) -> Result<(), Fallo> {
        for _ in 0..3 {
            self.al_aparato(origen, byte)?;
            // Lo que viniera de antes (teclas, movimiento) no es la respuesta.
            loop {
                match self.esperar(origen, RESPUESTA_US)? {
                    CONFIRMADO => return Ok(()),
                    REPETIR => break,
                    0xfc => return Err(Fallo::nuevo(Causa::Rechazado, format!("{:?} rechazó {:#04x}", origen, byte))),
                    otro => {
                        // De un puntero, restos de un paquete: se tiran.
                        if origen == Origen::Teclado && self.aplazados.len() < MAX_PENDIENTES {
                            self.aplazados.push_back((origen, otro));
                        }
                    }
                }
            }
        }
        Err(Fallo::protocolo(format!("{:?} pidió repetir {:#04x} tres veces", origen, byte)))
    }

    /// `FF`: el aparato se reinicia, contesta su autoprueba y, si es un
    /// puntero, su identificador.
    pub fn reiniciar(&mut self, origen: Origen) -> Result<(), Fallo> {
        self.enviar(origen, orden::REINICIAR)?;
        let prueba = self.esperar(origen, REINICIO_US)?;
        if prueba != 0xaa {
            return Err(Fallo::protocolo(format!("la autoprueba de {:?} dio {:#04x}", origen, prueba)));
        }
        if origen != Origen::Teclado {
            self.esperar(origen, RESPUESTA_US)?;
        }
        Ok(())
    }

    pub fn describir(&self) -> String {
        format!(
            "8042: configuración {:#04x}, {}{}",
            self.config,
            if self.hay_aux { "con puerto auxiliar" } else { "sin puerto auxiliar" },
            if self.mux != 0 { format!(", multiplexor activo {}.{}", self.mux >> 4, self.mux & 0x0f) } else { String::new() }
        )
    }
}

/// El puerto de un aparato, para sus órdenes.
pub struct DeAparato<'a> {
    pub control: &'a mut Control,
    pub origen: Origen,
    /// Los del nodo ACPI del puntero.
    pub identificadores: &'a [String],
    /// El nombre del equipo, si se conoce.
    pub equipo: Option<String>,
}

impl Puerto for DeAparato<'_> {
    fn orden(&mut self, orden: u8, argumentos: &[u8], respuesta: &mut [u8]) -> Result<(), Fallo> {
        self.control.enviar(self.origen, orden)?;
        for &a in argumentos {
            self.control.enviar(self.origen, a)?;
        }
        for r in respuesta {
            *r = self.control.esperar(self.origen, RESPUESTA_US)?;
        }
        Ok(())
    }

    fn crudo(&mut self, byte: u8) -> Result<u8, Fallo> {
        self.control.al_aparato(self.origen, byte)?;
        self.control.esperar(self.origen, RESPUESTA_US)
    }

    fn equipo(&self) -> Option<String> {
        self.equipo.clone()
    }

    fn identificadores(&self) -> Vec<String> {
        self.identificadores.to_vec()
    }
}
