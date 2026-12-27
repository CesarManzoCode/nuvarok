//! Lo que comparten los módulos de paneles y pantallas táctiles que no hablan
//! HID (por I²C, SMBus o SPI): la superficie que anuncian, los contactos y el
//! ciclo entero de un aparato con interrupción. El módulo implementa [`Tactil`]
//! y [`Montado`] pone lo demás: interrupción o consulta, errores y reinicio,
//! suspender y reanudar.

#![no_std]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use biblioteca::tiempo::{Duracion, Instante};
use controlador::buses::i2c::AparatoI2c;
use controlador::buses::spi::AparatoSpi;
use controlador::familias::Comun;
use controlador::familias::entrada::{
    Ajuste, Cambios, Capacidades, Conexion, Contacto, ControladorEntrada, InfoAparato, InfoEje, Reanudacion, Salida, Suceso,
    Superficie, eje,
};
use controlador::modulo::Diario;
use controlador::{Avisos, Fallo};

/// El número del aviso de la interrupción.
pub const AVISO: u32 = 1;
/// Cada cuánto se consulta un aparato sin interrupción.
const CONSULTA_MS: u64 = 12;
/// Lecturas fallidas seguidas antes de dejarlo callado y reiniciarlo.
const MAX_ERRORES: u32 = 8;
/// Reinicios seguidos sin una lectura buena antes de rendirse.
const MAX_REINICIOS: u32 = 4;
const ESPERA_REINICIO_MS: u64 = 500;

/// Cómo llega la interrupción de un aparato.
pub trait Linea {
    fn vincular(&self, avisos: &Avisos) -> Result<(), Fallo>;
    fn confirmar(&self) -> Result<(), Fallo>;
}

impl Linea for Box<dyn AparatoI2c> {
    fn vincular(&self, avisos: &Avisos) -> Result<(), Fallo> {
        self.vincular_interrupcion(avisos, AVISO)
    }
    fn confirmar(&self) -> Result<(), Fallo> {
        self.confirmar_interrupcion()
    }
}

impl Linea for Box<dyn AparatoSpi> {
    fn vincular(&self, avisos: &Avisos) -> Result<(), Fallo> {
        self.vincular_interrupcion(avisos, AVISO)
    }
    fn confirmar(&self) -> Result<(), Fallo> {
        self.confirmar_interrupcion()
    }
}

/// La medida de una superficie: los máximos y las cuentas por milímetro (0 si no
/// se saben).
#[derive(Clone, Copy, Debug, Default)]
pub struct Medida {
    pub x_max: i32,
    pub y_max: i32,
    pub x_res: i32,
    pub y_res: i32,
}

/// Lo que hay que decir de un aparato táctil.
#[derive(Clone, Copy, Default)]
pub struct Ficha<'a> {
    pub id: u16,
    /// `clase::*`.
    pub clase: u32,
    pub nombre: &'a str,
    pub fabricante: u16,
    pub producto: u16,
    pub version: u16,
    pub medida: Medida,
    pub contactos: u8,
    pub clickpad: bool,
    pub presion: bool,
    pub tamano: bool,
    pub botones: &'a [u16],
}

pub fn aparato(f: &Ficha<'_>, conexion: Conexion, ruta: &str) -> InfoAparato {
    let m = f.medida;
    let eje_ = |e, maximo, resolucion| InfoEje { eje: e, minimo: 0, maximo, zona_muerta: 0, resolucion };
    InfoAparato {
        id: f.id,
        clase: f.clase,
        nombre: String::from(f.nombre),
        fabricante: f.fabricante,
        producto: f.producto,
        version: f.version,
        conexion,
        ruta: String::from(ruta),
        capacidades: Capacidades {
            botones: Vec::from(f.botones),
            superficie: (m.x_max > 0 && m.y_max > 0)
                .then(|| Superficie { x: eje_(eje::X, m.x_max, m.x_res), y: eje_(eje::Y, m.y_max, m.y_res) }),
            contactos: f.contactos,
            clickpad: f.clickpad,
            presion: f.presion,
            tamano: f.tamano,
            ..Capacidades::default()
        },
    }
}

/// Los contactos de un aparato: sin dedos solo sale la lista vacía que los
/// levanta.
#[derive(Default)]
pub struct Dedos {
    habia: bool,
}

impl Dedos {
    pub fn informar(&mut self, aparato: u16, dedos: Vec<Contacto>, salida: &mut Salida) {
        if !dedos.is_empty() || self.habia {
            self.habia = !dedos.is_empty();
            salida.push((aparato, Suceso::Contactos { dedos, reloj_us: None }));
        }
    }

    pub fn olvidar(&mut self) {
        self.habia = false;
    }
}

/// Un contacto que toca.
pub fn contacto(id: u32, x: i32, y: i32, presion: u16, ancho: i32) -> Contacto {
    Contacto { id, x, y, presion, ancho, alto: ancho, tocando: true, confianza: true }
}

/// Lo propio de cada chip.
pub trait Tactil: Send {
    fn linea(&self) -> &dyn Linea;
    fn conexion(&self) -> Conexion;
    fn aparatos(&self) -> Vec<InfoAparato>;
    /// Deja el chip informando desde cero (al arrancar, tras fallos y, si no
    /// basta `despertar`, al volver de dormir).
    fn iniciar(&mut self, diario: &mut Diario) -> Result<(), Fallo>;
    /// Lee un informe y pone sus sucesos.
    fn leer(&mut self, salida: &mut Salida) -> Result<(), Fallo>;
    /// Lo pone en bajo consumo.
    fn dormir(&mut self) -> Result<(), Fallo>;
    fn despertar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        self.iniciar(diario)
    }
    fn describir(&self) -> String;
    /// `true` una vez si desde la última lectura apareció un aparato nuevo.
    fn cambiaron(&mut self) -> bool {
        false
    }
    /// Cuándo hay que llamar a `vencido`, si el chip cuenta algún tiempo.
    fn plazo(&self) -> Option<Instante> {
        None
    }
    fn vencido(&mut self, _ahora: Instante, _salida: &mut Salida) {}
    /// Las luces del aparato (`luz::*`), si tiene.
    fn luces(&mut self, _aparato: u16, _luces: u32) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("las luces de este aparato"))
    }
}

/// Un [`Tactil`] en marcha, como controlador de la familia `entrada`.
pub struct Montado<T: Tactil> {
    pub tactil: T,
    diario: Diario,
    con_interrupcion: bool,
    errores: u32,
    reinicios: u32,
    plazo: Option<Instante>,
    /// Hay que reiniciarlo en el próximo plazo.
    por_reiniciar: bool,
    dormido: bool,
    ausente: bool,
}

impl<T: Tactil + 'static> Montado<T> {
    /// Inicia el chip y conecta su interrupción; sin ella se consulta.
    pub fn arrancar(mut tactil: T, avisos: Avisos, mut diario: Diario) -> Result<Box<dyn ControladorEntrada>, Fallo> {
        tactil.iniciar(&mut diario)?;
        let con_interrupcion = match tactil.linea().vincular(&avisos) {
            Ok(()) => true,
            Err(f) => {
                diario.avisar(format!("sin interrupción, se consulta cada {} ms: {}", CONSULTA_MS, f));
                false
            }
        };
        let plazo = (!con_interrupcion).then(|| Instante::ahora().mas(Duracion::desde_ms(CONSULTA_MS)));
        Ok(Box::new(Montado {
            tactil,
            diario,
            con_interrupcion,
            errores: 0,
            reinicios: 0,
            plazo,
            por_reiniciar: false,
            dormido: false,
            ausente: false,
        }))
    }

    fn leer(&mut self, salida: &mut Salida, cambios: &mut Cambios) {
        let leido = self.tactil.leer(salida);
        cambios.aparatos |= self.tactil.cambiaron();
        match leido {
            Ok(()) => {
                self.errores = 0;
                self.reinicios = 0;
            }
            Err(f) => {
                self.errores = self.errores.saturating_add(1);
                if self.errores == 1 {
                    let nota = format!("no se pudo leer: {}", f);
                    self.diario.anotar(nota.clone());
                    cambios.notas.push(nota);
                }
                if self.errores >= MAX_ERRORES {
                    cambios.notas.push(format!("{} lecturas fallidas seguidas ({}): se reinicia", self.errores, f));
                    salida.push((0, Suceso::Perdidos));
                    self.por_reiniciar = true;
                    self.plazo = Some(Instante::ahora().mas(Duracion::desde_ms(ESPERA_REINICIO_MS)));
                }
            }
        }
    }

    fn confirmar(&mut self, cambios: &mut Cambios) {
        if let Err(f) = self.tactil.linea().confirmar() {
            cambios.notas.push(format!("no se confirmó la interrupción: {}", f));
        }
    }
}

impl<T: Tactil + 'static> Comun for Montado<T> {
    fn describir(&self) -> String {
        format!(
            "{}; {}",
            self.tactil.describir(),
            if self.con_interrupcion { "con interrupción" } else { "consultado" }
        )
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.ausente
    }

    fn suspender(&mut self) -> Vec<String> {
        self.dormido = true;
        match self.tactil.dormir() {
            Ok(()) => Vec::new(),
            Err(f) => alloc::vec![format!("no pasó a bajo consumo: {}", f)],
        }
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.tactil.despertar(&mut self.diario)?;
        self.dormido = false;
        self.errores = 0;
        self.por_reiniciar = false;
        self.plazo = (!self.con_interrupcion).then(|| Instante::ahora().mas(Duracion::desde_ms(CONSULTA_MS)));
        if self.con_interrupcion {
            self.tactil.linea().confirmar()?;
        }
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: Vec::new() })
    }
}

impl<T: Tactil + 'static> ControladorEntrada for Montado<T> {
    fn aparatos(&self) -> Vec<InfoAparato> {
        self.tactil.aparatos()
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete, salida: &mut Salida) -> Cambios {
        let mut cambios = Cambios::default();
        if numero != AVISO || self.dormido || self.ausente {
            return cambios;
        }
        self.leer(salida, &mut cambios);
        // Con demasiados fallos se deja sin confirmar: queda callada.
        if !self.por_reiniciar {
            self.confirmar(&mut cambios);
        }
        cambios
    }

    fn proximo_plazo(&self) -> Option<Instante> {
        if self.dormido || self.ausente {
            return None;
        }
        [self.plazo, self.tactil.plazo()].into_iter().flatten().min()
    }

    fn vencer(&mut self, ahora: Instante, salida: &mut Salida) -> Cambios {
        let mut cambios = Cambios::default();
        if self.dormido || self.ausente {
            return cambios;
        }
        if self.tactil.plazo().is_some_and(|p| ahora >= p) {
            self.tactil.vencido(ahora, salida);
        }
        if self.plazo.is_none_or(|p| ahora < p) {
            return cambios;
        }
        self.plazo = None;
        if self.por_reiniciar {
            self.reinicios = self.reinicios.saturating_add(1);
            match self.tactil.iniciar(&mut self.diario) {
                Ok(()) => {
                    self.por_reiniciar = false;
                    self.errores = 0;
                    cambios.notas.push(String::from("reiniciado"));
                    if self.con_interrupcion {
                        self.confirmar(&mut cambios);
                    }
                }
                Err(f) if self.reinicios < MAX_REINICIOS => {
                    cambios.notas.push(format!("el reinicio {} falló: {}", self.reinicios, f));
                    self.plazo = Some(ahora.mas(Duracion::desde_ms(ESPERA_REINICIO_MS << self.reinicios.min(4))));
                }
                Err(f) => {
                    self.ausente = true;
                    cambios.aparatos = true;
                    cambios.notas.push(format!("no vuelve tras {} reinicios: {}", self.reinicios, f));
                }
            }
        } else if !self.con_interrupcion {
            self.leer(salida, &mut cambios);
        }
        if !self.con_interrupcion && !self.por_reiniciar && !self.ausente {
            self.plazo = Some(ahora.mas(Duracion::desde_ms(CONSULTA_MS)));
        }
        cambios
    }

    fn fijar_luces(&mut self, aparato: u16, luces: u32) -> Result<(), Fallo> {
        self.tactil.luces(aparato, luces)
    }

    fn ajustar(&mut self, _aparato: u16, _ajuste: Ajuste) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("ese ajuste en este aparato táctil"))
    }
}

/// La entrada de interrupción de un aparato USB, con una transferencia siempre
/// pedida.
pub mod usb {
    use alloc::vec::Vec;

    use biblioteca::sinc::Mutex;
    use controlador::buses::usb::{AparatoUsb, Transferencia};
    use controlador::{Avisos, Causa, Fallo};

    pub struct Tuberia {
        pub punto: u8,
        largo: usize,
        avisos: Mutex<Option<Avisos>>,
        en_vuelo: Mutex<Option<u64>>,
    }

    impl Tuberia {
        pub fn nueva(punto: u8, largo: usize) -> Tuberia {
            Tuberia { punto, largo, avisos: Mutex::new(None), en_vuelo: Mutex::new(None) }
        }

        pub fn vincular(&self, aparato: &dyn AparatoUsb, avisos: &Avisos) -> Result<(), Fallo> {
            *self.avisos.tomar() = Some(avisos.duplicar()?);
            self.pedir(aparato)
        }

        /// Vuelve a pedir la entrada, si no está ya pedida.
        pub fn pedir(&self, aparato: &dyn AparatoUsb) -> Result<(), Fallo> {
            let avisos = self.avisos.tomar();
            let mut vuelo = self.en_vuelo.tomar();
            if let Some(a) = avisos.as_ref()
                && vuelo.is_none()
            {
                *vuelo = Some(aparato.encolar(self.punto, Transferencia::Leer(self.largo), a, super::AVISO)?);
            }
            Ok(())
        }

        /// Lo que llegó; `None` si la transferencia no ha terminado.
        pub fn recoger(&self, aparato: &dyn AparatoUsb) -> Result<Option<Vec<u8>>, Fallo> {
            let mut vuelo = self.en_vuelo.tomar();
            let Some(id) = *vuelo else { return Ok(None) };
            match aparato.recoger(id) {
                Ok(mut t) => {
                    *vuelo = None;
                    t.datos.truncate(t.largo);
                    Ok(Some(t.datos))
                }
                Err(f) if f.causa == Causa::Lleno => Ok(None),
                Err(f) => {
                    *vuelo = None;
                    Err(f)
                }
            }
        }

        /// Cancela lo pedido.
        pub fn soltar(&self, aparato: &dyn AparatoUsb) -> Result<(), Fallo> {
            if let Some(id) = self.en_vuelo.tomar().take() {
                aparato.cancelar(self.punto)?;
                // Termina con fallo; solo hay que soltarla.
                let _ = aparato.recoger(id);
            }
            Ok(())
        }
    }
}
