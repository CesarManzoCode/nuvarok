//! La conexión por XenBus y los sucesos de la página.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{Ordering, fence};

use biblioteca as nv;
use biblioteca::interfaz::{Paquete, mapeo};
use controlador::buses::xen::AparatoXen;
use controlador::familias::Comun;
use controlador::familias::entrada::{
    Cambios, Capacidades, Contacto, ControladorEntrada, InfoAparato, InfoEje, PASOS_RUEDA, Reanudacion, Salida,
    Suceso, Superficie, clase, eje,
};
use controlador::modulo::Diario;
use controlador::{Avisos, Con, Fallo, espera};
use evdev::{BTN_MISC, de_boton, uso_de};
use nv::Memoria;

const AVISO_PUERTO: u32 = 0;
const AVISO_DORSO: u32 = 1;
const PAGINA: usize = 4096;
const PLAZO_US: u64 = 5_000_000;

/// Estados de XenBus.
const INICIANDO: u32 = 1;
const ESPERANDO: u32 = 2;
const INICIADO: u32 = 3;
const CONECTADO: u32 = 4;
const CERRANDO: u32 = 5;
const CERRADO: u32 = 6;

/// La página: índices y el anillo de entrada.
const CONSUMIDO: usize = 0;
const PRODUCIDO: usize = 4;
const ANILLO: usize = 1024;
const SUCESO: usize = 40;
const SUCESOS: u32 = (2048 / SUCESO) as u32;

const MOVIMIENTO: u8 = 1;
const TECLA: u8 = 3;
const POSICION: u8 = 4;
const TACTIL: u8 = 5;
const DEDO_PONE: u8 = 0;
const DEDO_LEVANTA: u8 = 1;
const DEDO_MUEVE: u8 = 2;
const DEDOS_LISTOS: u8 = 3;

const TECLADO: u16 = 1;
const PUNTERO: u16 = 2;
const PANTALLA: u16 = 3;
const MAX_DEDOS: usize = 32;
/// El tamaño si el dorso no lo dice.
const ANCHO: u32 = 800;
const ALTO: u32 = 600;

/// La página propia que se le concede al dorso.
struct Compartida {
    memoria: Memoria,
    direccion: usize,
}

impl Compartida {
    fn nueva() -> Result<Compartida, Fallo> {
        let memoria = Memoria::crear(PAGINA as u64).con("MemoriaCrear de la página de Xen")?;
        let direccion = nv::memoria::mapear(&memoria, 0, PAGINA, mapeo::LEER | mapeo::ESCRIBIR).con("EspacioMapear")?;
        Ok(Compartida { memoria, direccion })
    }

    fn leer32(&self, en: usize) -> u32 {
        // SEGURIDAD: `en` es uno de los índices, alineado y dentro de la página.
        unsafe { core::ptr::read_volatile((self.direccion + en) as *const u32) }
    }

    fn escribir32(&self, en: usize, v: u32) {
        // SEGURIDAD: igual.
        unsafe { core::ptr::write_volatile((self.direccion + en) as *mut u32, v) };
    }

    fn suceso(&self, n: u32) -> [u8; SUCESO] {
        let mut s = [0u8; SUCESO];
        let en = ANILLO + (n % SUCESOS) as usize * SUCESO;
        // SEGURIDAD: las 51 entradas de 40 caben en los 2048 bytes del anillo; se
        // copia antes de mirarlo.
        unsafe { core::ptr::copy_nonoverlapping((self.direccion + en) as *const u8, s.as_mut_ptr(), SUCESO) };
        s
    }

    fn limpiar(&self) {
        // SEGURIDAD: la página entera es propia y el dorso aún no la tiene.
        unsafe { core::ptr::write_bytes(self.direccion as *mut u8, 0, PAGINA) };
    }
}

struct Marcha {
    puerto: u32,
    concedidas: Vec<u32>,
}

/// Lo que el dorso dice que hay.
#[derive(Clone, Copy, Default)]
struct Hay {
    teclado: bool,
    puntero: bool,
    absoluto: bool,
    tactil: bool,
    ancho: u32,
    alto: u32,
    tactil_ancho: u32,
    tactil_alto: u32,
    contactos: u8,
}

pub struct Vkbd {
    aparato: Box<dyn AparatoXen>,
    avisos: Avisos,
    pagina: Compartida,
    /// El dorso todavía ve la página: la próxima vez, otra.
    sucia: bool,
    marcha: Option<Marcha>,
    hay: Hay,
    dedos: [Option<(i32, i32)>; MAX_DEDOS],
    consumido: u32,
    suspendido: bool,
    ausente: bool,
    diario: Diario,
}

fn i32_en(s: &[u8; SUCESO], d: usize) -> i32 {
    i32::from_le_bytes([s[d], s[d + 1], s[d + 2], s[d + 3]])
}

impl Vkbd {
    pub fn abrir(aparato: Box<dyn AparatoXen>, avisos: Avisos, diario: Diario) -> Result<Vkbd, Fallo> {
        let mut v = Vkbd {
            aparato,
            avisos,
            pagina: Compartida::nueva()?,
            sucia: false,
            marcha: None,
            hay: Hay::default(),
            dedos: [None; MAX_DEDOS],
            consumido: 0,
            suspendido: false,
            ausente: false,
            diario,
        };
        if let Err(f) = v.conectar() {
            v.desconectar();
            return Err(f);
        }
        Ok(v)
    }

    fn estado_del_dorso(&self) -> Result<u32, Fallo> {
        Ok(self.aparato.leer_dorso("state")?.and_then(|v| v.trim().parse().ok()).unwrap_or(0))
    }

    fn numero(&self, clave: &str, si_no: u32) -> Result<u32, Fallo> {
        Ok(self.aparato.leer_dorso(clave)?.and_then(|v| v.trim().parse().ok()).unwrap_or(si_no))
    }

    fn esperar_dorso(&self, que: &str, quiere: &[u32]) -> Result<(), Fallo> {
        espera::exigir(que, PLAZO_US, || self.estado_del_dorso().is_ok_and(|e| quiere.contains(&e)))
    }

    fn poner_estado(&self, estado: u32) -> Result<(), Fallo> {
        self.aparato.escribir(&[("state", format!("{}", estado).as_str())])
    }

    fn cerrar(&self) -> Result<(), Fallo> {
        self.poner_estado(CERRANDO)?;
        self.esperar_dorso("que el dorso de Xen cierre el teclado", &[CERRANDO, CERRADO])?;
        self.poner_estado(CERRADO)?;
        self.esperar_dorso("que el dorso de Xen quede cerrado", &[CERRADO, ESPERANDO])
    }

    fn conectar(&mut self) -> Result<(), Fallo> {
        if self.sucia {
            self.pagina = Compartida::nueva()?;
            self.sucia = false;
        }
        if matches!(self.estado_del_dorso()?, CONECTADO | CERRANDO) {
            self.cerrar()?;
        }
        if self.estado_del_dorso()? != ESPERANDO {
            self.poner_estado(INICIANDO)?;
            self.esperar_dorso("que el dorso de Xen espere la conexión del teclado", &[ESPERANDO])?;
        }
        let mut hay = Hay {
            teclado: self.numero("feature-disable-keyboard", 0)? == 0,
            puntero: self.numero("feature-disable-pointer", 0)? == 0,
            absoluto: self.numero("feature-abs-pointer", 0)? != 0,
            tactil: self.numero("feature-multi-touch", 0)? != 0,
            ancho: self.numero("width", ANCHO)?,
            alto: self.numero("height", ALTO)?,
            tactil_ancho: self.numero("multi-touch-width", ANCHO)?,
            tactil_alto: self.numero("multi-touch-height", ALTO)?,
            contactos: self.numero("multi-touch-num-contacts", 1)?.clamp(1, MAX_DEDOS as u32) as u8,
        };
        hay.absoluto &= hay.puntero;
        if hay.absoluto {
            self.aparato.escribir(&[("request-abs-pointer", "1")])?;
        }
        if hay.tactil {
            self.aparato.escribir(&[("request-multi-touch", "1")])?;
        }
        self.hay = hay;
        self.pagina.limpiar();
        self.consumido = 0;
        self.dedos = [None; MAX_DEDOS];
        let mut concedidas = self.aparato.conceder(&self.pagina.memoria, PAGINA, false)?;
        let Some(&referencia) = concedidas.first() else {
            return Err(Fallo::protocolo("los buses de Xen no concedieron la página"));
        };
        let puerto = match self.aparato.abrir_puerto(&self.avisos, AVISO_PUERTO) {
            Ok(p) => p,
            Err(f) => {
                if let Err(g) = self.aparato.revocar(&concedidas) {
                    self.sucia = true;
                    self.diario.avisar(format!("{}", g));
                }
                return Err(f);
            }
        };
        concedidas.truncate(1);
        self.marcha = Some(Marcha { puerto, concedidas });
        self.aparato.escribir(&[
            ("page-gref", format!("{}", referencia).as_str()),
            ("event-channel", format!("{}", puerto).as_str()),
            ("state", format!("{}", INICIADO).as_str()),
        ])?;
        self.poner_estado(CONECTADO)?;
        self.esperar_dorso("que el dorso de Xen conecte el teclado", &[CONECTADO])?;
        self.aparato.vigilar(&self.avisos, AVISO_DORSO)
    }

    fn desconectar(&mut self) {
        let Some(m) = self.marcha.take() else { return };
        if !self.aparato.retirado()
            && let Err(f) = self.cerrar()
        {
            self.diario.avisar(format!("{}", f));
        }
        if let Err(f) = self.aparato.cerrar_puerto(m.puerto) {
            self.diario.avisar(format!("{}", f));
        }
        if let Err(f) = self.aparato.revocar(&m.concedidas) {
            self.sucia = true;
            self.diario.avisar(format!("{}", f));
        }
    }

    fn suceso(&mut self, s: &[u8; SUCESO], salida: &mut Salida) {
        let rueda = |v: i32, salida: &mut Salida| {
            if v != 0 {
                // Hacia abajo es positivo en el dorso.
                let vertical = v.saturating_neg().saturating_mul(PASOS_RUEDA);
                salida.push((PUNTERO, Suceso::Rueda { vertical, horizontal: 0 }));
            }
        };
        match s[0] {
            TECLA => {
                let presionado = s[1] != 0;
                let Ok(codigo) = u16::try_from(i32_en(s, 4)) else { return };
                if codigo >= BTN_MISC
                    && let Some(codigo) = de_boton(codigo)
                {
                    salida.push((PUNTERO, Suceso::Boton { codigo, presionado }));
                } else if let Some((pagina, uso)) = uso_de(codigo) {
                    salida.push((TECLADO, Suceso::Tecla { pagina, uso, presionada: presionado }));
                }
            }
            MOVIMIENTO => {
                let (dx, dy) = (i32_en(s, 4), i32_en(s, 8));
                if dx != 0 || dy != 0 {
                    salida.push((PUNTERO, Suceso::Movimiento { dx, dy }));
                }
                rueda(i32_en(s, 12), salida);
            }
            POSICION => {
                salida.push((PUNTERO, Suceso::Posicion { x: i32_en(s, 4), y: i32_en(s, 8) }));
                rueda(i32_en(s, 12), salida);
            }
            TACTIL => {
                let (que, id) = (s[1], usize::from(s[2]));
                if que == DEDOS_LISTOS {
                    let dedos = self
                        .dedos
                        .iter()
                        .enumerate()
                        .filter_map(|(id, d)| {
                            let (x, y) = (*d)?;
                            Some(Contacto { id: id as u32, x, y, tocando: true, confianza: true, ..Contacto::default() })
                        })
                        .collect();
                    salida.push((PANTALLA, Suceso::Contactos { dedos, reloj_us: None }));
                } else if let Some(d) = self.dedos.get_mut(id) {
                    match que {
                        DEDO_PONE | DEDO_MUEVE => *d = Some((i32_en(s, 8), i32_en(s, 12))),
                        DEDO_LEVANTA => *d = None,
                        // Forma y orientación no se usan.
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }

    fn leer(&mut self, salida: &mut Salida) {
        if self.marcha.is_none() {
            return;
        }
        let producido = self.pagina.leer32(PRODUCIDO);
        fence(Ordering::SeqCst);
        // Más de un anillo entero de atraso es que se perdieron.
        if producido.wrapping_sub(self.consumido) > SUCESOS {
            self.consumido = producido;
            salida.push((TECLADO, Suceso::Perdidos));
        }
        while self.consumido != producido {
            let s = self.pagina.suceso(self.consumido);
            self.consumido = self.consumido.wrapping_add(1);
            self.suceso(&s, salida);
        }
        fence(Ordering::SeqCst);
        self.pagina.escribir32(CONSUMIDO, self.consumido);
        if let Some(m) = &self.marcha
            && let Err(f) = self.aparato.notificar(m.puerto)
        {
            self.diario.avisar(format!("{}", f));
        }
    }
}

impl Drop for Vkbd {
    fn drop(&mut self) {
        self.desconectar();
    }
}

impl Comun for Vkbd {
    fn describir(&self) -> String {
        format!(
            "Teclado y puntero de Xen (dorso en el dominio {}): teclado {}, puntero {}, táctil {}",
            self.aparato.dorso(),
            self.hay.teclado,
            self.hay.puntero,
            self.hay.tactil
        )
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.ausente
    }

    fn suspender(&mut self) -> Vec<String> {
        self.suspendido = true;
        self.desconectar();
        alloc::vec![String::from("teclado de Xen desconectado")]
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.suspendido = false;
        self.conectar()?;
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: Vec::new() })
    }
}

impl ControladorEntrada for Vkbd {
    fn aparatos(&self) -> Vec<InfoAparato> {
        let h = self.hay;
        let de = |e, maximo: u32| InfoEje {
            eje: e,
            minimo: 0,
            maximo: maximo.saturating_sub(1).min(i32::MAX as u32) as i32,
            zona_muerta: 0,
            resolucion: 0,
        };
        let aparato = |id, clase, nombre: &str, capacidades| InfoAparato {
            id,
            clase,
            nombre: String::from(nombre),
            capacidades,
            ..InfoAparato::default()
        };
        let mut v = Vec::new();
        if h.teclado {
            v.push(aparato(TECLADO, clase::TECLADO, "Teclado de Xen", Capacidades::default()));
        }
        if h.puntero {
            let superficie = h.absoluto.then(|| Superficie { x: de(eje::X, h.ancho), y: de(eje::Y, h.alto) });
            let c = Capacidades { botones: alloc::vec![1, 2, 3, 4, 5], superficie, ..Capacidades::default() };
            v.push(aparato(PUNTERO, clase::RATON, "Puntero de Xen", c));
        }
        if h.tactil {
            let superficie = Some(Superficie { x: de(eje::X, h.tactil_ancho), y: de(eje::Y, h.tactil_alto) });
            let c = Capacidades { superficie, contactos: h.contactos, ..Capacidades::default() };
            v.push(aparato(PANTALLA, clase::PANTALLA, "Pantalla táctil de Xen", c));
        }
        v
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete, salida: &mut Salida) -> Cambios {
        let mut cambios = Cambios::default();
        if self.suspendido || self.ausente {
            return cambios;
        }
        self.leer(salida);
        if numero == AVISO_DORSO {
            match self.estado_del_dorso() {
                Ok(CONECTADO) => {}
                Ok(e) => {
                    cambios.notas.push(format!("el dorso de Xen dejó el teclado (estado {})", e));
                    self.ausente = true;
                }
                Err(f) => {
                    cambios.notas.push(format!("teclado de Xen: {}", f));
                    self.ausente = self.aparato.retirado();
                }
            }
        }
        cambios
    }
}
