//! Un puerto USB-C manejado desde el sistema: la conexión de Type-C (orientación,
//! papeles, desconexión) sobre un `Fisico`, con Power Delivery encima
//! (`usb_pd::Motor`), como controlador de la familia `usbc`.

#![no_std]

extern crate alloc;

pub mod fisico;
pub mod limites;
pub mod tcpci;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use biblioteca::tiempo::monotonico;
use controlador::buses::i2c::AparatoI2c;
use controlador::familias::Comun;
use controlador::familias::Reanudacion;
use controlador::familias::usbc::{
    Aviso, Cable, CapacidadPuerto, Contrato, ControladorUsbc, Corriente, EstadoPuerto, Identidad, ModoAlterno, Novedad, Ofrecida,
    Orden, Orientacion, Pantalla, PapelDatos, PapelEnergia, Socio,
};
use controlador::modulo::Diario;
use controlador::{Avisos, Causa, Fallo};
use usb_pd::motor::Suceso;
use usb_pd::pdo::Pdo;
use usb_pd::{Accion, Datos, Energia, Motor, Rp, vdm};

pub use crate::fisico::{Cc, Evento, Fisico, Terminacion};

/// El aviso de la interrupción del chip.
pub const AVISO_IRQ: u32 = 0;
/// tCCDebounce (100–200 ms) y tPDDebounce (10–20 ms).
const REBOTE_CONEXION_MS: u64 = 120;
const REBOTE_DESCONEXION_MS: u64 = 20;
/// Cada cuánto se mira el chip cuando no tiene interrupción.
const SONDEO_ACTIVO_MS: u64 = 5;
const SONDEO_QUIETO_MS: u64 = 100;
/// Fallos seguidos del bus tras los que se da por ausente.
const MAX_FALLOS: u32 = 8;

fn ahora_ms() -> u64 {
    u64::try_from(monotonico()).unwrap_or(0) / 1_000_000
}

/// Lo que se vio en CC, traducido a conexión.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Vista {
    Nada,
    /// Hay una fuente (somos sumidero).
    Fuente { cc2: bool, rp: Rp },
    /// Hay un sumidero (somos fuente); `vconn`: el cable pide VCONN.
    Sumidero { cc2: bool, vconn: bool },
    Audio,
    Depuracion,
}

fn interpretar(cc1: Cc, cc2: Cc) -> Vista {
    match (cc1, cc2) {
        (Cc::Rp(rp), Cc::Abierta) => Vista::Fuente { cc2: false, rp },
        (Cc::Abierta, Cc::Rp(rp)) => Vista::Fuente { cc2: true, rp },
        (Cc::Rp(_), Cc::Rp(_)) => Vista::Depuracion,
        (Cc::Rd, Cc::Rd) => Vista::Depuracion,
        (Cc::Ra, Cc::Ra) => Vista::Audio,
        (Cc::Rd, o) => Vista::Sumidero { cc2: false, vconn: o == Cc::Ra },
        (o, Cc::Rd) => Vista::Sumidero { cc2: true, vconn: o == Cc::Ra },
        _ => Vista::Nada,
    }
}

pub struct Puerto<F: Fisico> {
    chip: F,
    aparato: alloc::boxed::Box<dyn AparatoI2c>,
    motor: Motor,
    diario: Diario,
    con_interrupcion: bool,
    conexion: Vista,
    /// La orientación de la conexión en curso.
    cc2: bool,
    /// Lo que se está viendo y desde cuándo (antirrebote).
    candidata: Option<(Vista, u64)>,
    proximo_sondeo: u64,
    fallo: Option<String>,
    fallos: u32,
    ausente: bool,
    dormido: bool,
}

impl<F: Fisico> Puerto<F> {
    /// `chip` ya identificado; `aparato` es el mismo de I²C por el que habla,
    /// para su interrupción y su ACPI.
    pub fn iniciar(mut chip: F, aparato: alloc::boxed::Box<dyn AparatoI2c>, avisos: &Avisos, mut diario: Diario) -> Result<Puerto<F>, Fallo> {
        let (conf, resumen) = limites::configuracion(aparato.acpi(), chip.puede_ser_fuente());
        diario.anotar(resumen);
        chip.iniciar().map_err(|f| f.en("iniciar el chip"))?;
        let con_interrupcion = match aparato.vincular_interrupcion(avisos, AVISO_IRQ) {
            Ok(()) => true,
            Err(f) => {
                diario.avisar(format!("sin interrupción, se sondea: {}", f));
                false
            }
        };
        let mut puerto = Puerto {
            chip,
            aparato,
            motor: Motor::nuevo(conf),
            diario,
            con_interrupcion,
            conexion: Vista::Nada,
            cc2: false,
            candidata: None,
            proximo_sondeo: 0,
            fallo: None,
            fallos: 0,
            ausente: false,
            dormido: false,
        };
        puerto.buscar()?;
        puerto.mirar_cc(ahora_ms())?;
        Ok(puerto)
    }

    fn buscar(&mut self) -> Result<(), Fallo> {
        let conf = self.motor.config();
        let terminacion = if conf.doble_energia {
            Terminacion::Doble
        } else if conf.fuente.is_empty() {
            Terminacion::Sumidero
        } else {
            Terminacion::Fuente(conf.rp_fuente)
        };
        self.chip.presentar(terminacion)
    }

    fn anotar_fallo(&mut self, f: &Fallo, que: &str, novedades: &mut Vec<Novedad>) {
        let texto = format!("{}: {}", que, f);
        self.diario.avisar(texto.clone());
        self.fallo = Some(texto.clone());
        novedades.push(Novedad { puerto: 0, aviso: Aviso::Fallo(texto) });
        self.fallos += 1;
        if self.fallos >= MAX_FALLOS || f.causa == Causa::Ausente {
            self.ausente = true;
        }
    }

    fn avisar(novedades: &mut Vec<Novedad>, aviso: Aviso) {
        if !novedades.iter().any(|n| n.aviso == aviso) {
            novedades.push(Novedad { puerto: 0, aviso });
        }
    }

    /// Ejecuta lo que pide la máquina de políticas.
    fn cumplir(&mut self, novedades: &mut Vec<Novedad>) {
        // Un envío que no se puede hacer vuelve a la máquina, que pide más cosas.
        for _ in 0..8 {
            let acciones = self.motor.acciones();
            if acciones.is_empty() {
                break;
            }
            let mut no_salio = false;
            for a in acciones {
                let r = match a {
                    Accion::Transmitir(m) => {
                        let r = self.chip.transmitir(&m);
                        no_salio |= r.is_err();
                        r
                    }
                    Accion::ReinicioDuro => self.chip.reinicio_duro(),
                    Accion::Consumir { mv, ma } => self.chip.consumir(Some((mv, ma))),
                    Accion::DejarDeConsumir => self.chip.consumir(None),
                    Accion::Vbus(true) => self.encender_fuente(),
                    Accion::Vbus(false) => self.chip.fuente_vbus(false),
                    Accion::Tension { mv, .. } if mv == 5_000 => Ok(()),
                    Accion::Tension { mv, .. } => Err(Fallo::no_soportado(&format!("dar {} mV", mv))),
                    Accion::Terminaciones(Energia::Sumidero) => self.chip.presentar(Terminacion::Sumidero),
                    Accion::Terminaciones(Energia::Fuente) => self.chip.presentar(Terminacion::Fuente(self.motor.config().rp_fuente)),
                    Accion::Rp(rp) => self.chip.presentar(Terminacion::Fuente(rp)),
                    Accion::Vconn(e) => {
                        if self.chip.puede_dar_vconn() { self.chip.vconn(e) } else { Ok(()) }
                    }
                    Accion::Papeles { energia, datos, revision } => self.chip.papeles(energia, datos, revision),
                    Accion::Suceso(s) => {
                        let aviso = match s {
                            Suceso::Contrato => Aviso::Contrato,
                            Suceso::Papeles => Aviso::Papeles,
                            Suceso::Modos => Aviso::Modos,
                            Suceso::Pantalla => Aviso::Pantalla,
                            Suceso::Identidad | Suceso::Cable | Suceso::Usb4 | Suceso::SinPd => Aviso::Cambio,
                            Suceso::Fallo(t) => {
                                self.diario.anotar(t.clone());
                                self.fallo = Some(t.clone());
                                Aviso::Fallo(t)
                            }
                        };
                        Self::avisar(novedades, aviso);
                        Ok(())
                    }
                };
                if let Err(f) = r {
                    self.anotar_fallo(&f, "en el puerto", novedades);
                }
            }
            if no_salio {
                self.motor.transmitido(false, ahora_ms());
            }
        }
    }

    /// Nunca se enciende VBUS contra una tensión que ya está puesta.
    fn encender_fuente(&mut self) -> Result<(), Fallo> {
        if self.chip.vbus()? {
            // Puede ser la nuestra, que sigue encendida.
            if self.motor.energia() != Energia::Fuente {
                return Err(Fallo::nuevo(Causa::Rechazado, "hay tensión en VBUS: no se enciende la fuente"));
            }
        }
        self.chip.fuente_vbus(true)
    }

    fn conectar(&mut self, vista: Vista, novedades: &mut Vec<Novedad>) -> Result<(), Fallo> {
        let ahora = ahora_ms();
        self.conexion = vista;
        self.fallo = None;
        match vista {
            Vista::Fuente { cc2, rp } => {
                self.cc2 = cc2;
                self.chip.presentar(Terminacion::Sumidero)?;
                self.chip.orientar(cc2)?;
                self.chip.recibir(true)?;
                self.motor.conectar(Energia::Sumidero, Datos::Dispositivo, false, rp, ahora);
            }
            Vista::Sumidero { cc2, vconn } => {
                self.cc2 = cc2;
                let rp = self.motor.config().rp_fuente;
                self.chip.presentar(Terminacion::Fuente(rp))?;
                self.chip.orientar(cc2)?;
                self.chip.recibir(true)?;
                let vconn = vconn && self.chip.puede_dar_vconn();
                self.motor.conectar(Energia::Fuente, Datos::Anfitrion, vconn, rp, ahora);
            }
            _ => {}
        }
        Self::avisar(novedades, Aviso::Conectado);
        self.cumplir(novedades);
        Ok(())
    }

    fn desconectar(&mut self, novedades: &mut Vec<Novedad>) -> Result<(), Fallo> {
        self.conexion = Vista::Nada;
        self.motor.desconectar();
        self.cumplir(novedades);
        self.chip.recibir(false)?;
        self.fallo = None;
        Self::avisar(novedades, Aviso::Desconectado);
        self.buscar()
    }

    /// Mira CC y VBUS y decide, con antirrebote, si se conectó o desconectó.
    fn mirar_cc(&mut self, ahora: u64) -> Result<Vec<Novedad>, Fallo> {
        let mut novedades = Vec::new();
        let (cc1, cc2) = self.chip.leer_cc()?;
        let vbus = self.chip.vbus()?;
        let mut vista = interpretar(cc1, cc2);
        if let Vista::Fuente { .. } = vista
            && !vbus
        {
            vista = Vista::Nada;
        }
        let conectado = self.conexion != Vista::Nada;
        let sigue = match self.conexion {
            Vista::Nada => false,
            _ if self.motor.en_transicion() => true,
            Vista::Fuente { .. } | Vista::Sumidero { .. } => match self.motor.energia() {
                // Como sumidero, mientras haya VBUS; como fuente, mientras siga la Rd.
                Energia::Sumidero => vbus,
                Energia::Fuente => (if self.cc2 { cc2 } else { cc1 }) == Cc::Rd,
            },
            v => v == vista,
        };
        if conectado && !sigue {
            vista = Vista::Nada;
        } else if conectado {
            // La Rp del otro lado cambia mientras está conectado.
            if self.motor.energia() == Energia::Sumidero
                && let Cc::Rp(rp) = if self.cc2 { cc2 } else { cc1 }
            {
                self.motor.rp(rp, ahora);
                self.cumplir(&mut novedades);
            }
            self.motor.vbus(vbus, ahora);
            self.cumplir(&mut novedades);
            self.candidata = None;
            return Ok(novedades);
        }
        if vista == self.conexion {
            self.candidata = None;
            return Ok(novedades);
        }
        let rebote = if vista == Vista::Nada { REBOTE_DESCONEXION_MS } else { REBOTE_CONEXION_MS };
        match self.candidata {
            Some((v, desde)) if v == vista => {
                if ahora.saturating_sub(desde) >= rebote {
                    self.candidata = None;
                    if conectado {
                        self.desconectar(&mut novedades)?;
                    } else {
                        self.conectar(vista, &mut novedades)?;
                    }
                }
            }
            _ => self.candidata = Some((vista, ahora)),
        }
        Ok(novedades)
    }

    fn procesar(&mut self) -> Vec<Novedad> {
        let mut novedades = Vec::new();
        let eventos = match self.chip.atender() {
            Ok(e) => e,
            Err(f) => {
                self.anotar_fallo(&f, "leer las alertas", &mut novedades);
                return novedades;
            }
        };
        self.fallos = 0;
        let mut mirar = !self.con_interrupcion || self.candidata.is_some();
        for e in eventos {
            let ahora = ahora_ms();
            match e {
                Evento::Cc | Evento::Vbus => mirar = true,
                Evento::Recibido(m) => self.motor.recibido(&m, ahora),
                Evento::Enviado(bien) => self.motor.transmitido(bien, ahora),
                Evento::ReinicioDuro => self.motor.reinicio_duro_recibido(ahora),
                Evento::Fallo(t) => {
                    self.anotar_fallo(&Fallo::protocolo(t), "el chip", &mut novedades);
                }
            }
            self.cumplir(&mut novedades);
        }
        if mirar {
            match self.mirar_cc(ahora_ms()) {
                Ok(n) => novedades.extend(n),
                Err(f) => self.anotar_fallo(&f, "leer CC", &mut novedades),
            }
        }
        novedades
    }

    fn plazo_ms(&self) -> u64 {
        let ahora = ahora_ms();
        let mut plazo = self.motor.proximo_plazo();
        let mut antes = |t: u64| plazo = Some(plazo.map_or(t, |p| p.min(t)));
        if let Some((vista, desde)) = self.candidata {
            let rebote = if vista == Vista::Nada { REBOTE_DESCONEXION_MS } else { REBOTE_CONEXION_MS };
            antes(desde.saturating_add(rebote));
        }
        if !self.con_interrupcion {
            antes(self.proximo_sondeo);
        }
        plazo.unwrap_or(ahora.saturating_add(3_600_000))
    }
}

impl<F: Fisico> Comun for Puerto<F> {
    fn describir(&self) -> String {
        format!(
            "{}; interrupción: {}; conexión {:?}, orientación CC{}",
            self.chip.nombre(),
            if self.con_interrupcion { "sí" } else { "no (sondeo)" },
            self.conexion,
            if self.cc2 { 2 } else { 1 }
        )
    }
    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }
    fn ausente(&self) -> bool {
        self.ausente
    }
    fn suspender(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        let mut n = Vec::new();
        // Como fuente se deja de dar energía; como sumidero el contrato sigue.
        if self.motor.energia() == Energia::Fuente && self.motor.conectado() {
            self.motor.desconectar();
            self.cumplir(&mut n);
            self.conexion = Vista::Nada;
            notas.push(String::from("VBUS apagado"));
        }
        if self.conexion == Vista::Nada
            && let Err(f) = self.chip.apagar()
        {
            notas.push(format!("no se pudo apagar el chip: {}", f));
        }
        self.dormido = true;
        notas
    }
    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.dormido = false;
        self.motor.desconectar();
        let mut n = Vec::new();
        self.cumplir(&mut n);
        self.conexion = Vista::Nada;
        self.candidata = None;
        self.chip.iniciar()?;
        self.buscar()?;
        self.mirar_cc(ahora_ms())?;
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: alloc::vec![String::from("chip reprogramado; se vuelve a negociar")] })
    }
}

impl<F: Fisico> Drop for Puerto<F> {
    fn drop(&mut self) {
        if !self.ausente {
            let _ = self.chip.fuente_vbus(false);
            let _ = self.chip.vconn(false);
            let _ = self.chip.apagar();
        }
    }
}

impl<F: Fisico> ControladorUsbc for Puerto<F> {
    fn puertos(&self) -> u8 {
        1
    }

    fn capacidad(&self, puerto: u8) -> Option<CapacidadPuerto> {
        if puerto != 0 {
            return None;
        }
        let c = self.motor.config();
        Some(CapacidadPuerto {
            fuente: !c.fuente.is_empty(),
            sumidero: c.fuente.is_empty() || c.doble_energia,
            anfitrion: true,
            dispositivo: true,
            usb3: false,
            usb4: c.usb4,
            modos_alternos: c.dp_pines != 0,
            cambiar_datos: c.doble_datos,
            cambiar_energia: c.doble_energia,
            cambiar_vconn: self.chip.puede_dar_vconn(),
            entrar_modos: c.dp_pines != 0,
            reiniciar: true,
            renegociar: true,
        })
    }

    fn estado(&self, puerto: u8) -> Option<EstadoPuerto> {
        if puerto != 0 {
            return None;
        }
        let conectado = self.conexion != Vista::Nada;
        let mut e = EstadoPuerto { conectado, fallo: self.fallo.clone(), ..EstadoPuerto::default() };
        if !conectado {
            return Some(e);
        }
        match self.conexion {
            Vista::Audio => e.socio = Socio::Audio,
            Vista::Depuracion => e.socio = Socio::Depuracion,
            _ => {}
        }
        if !matches!(self.conexion, Vista::Fuente { .. } | Vista::Sumidero { .. }) {
            return Some(e);
        }
        let m = &self.motor;
        let k = &m.conocido;
        e.orientacion = if self.cc2 { Orientacion::Invertida } else { Orientacion::Normal };
        e.energia = if m.energia() == Energia::Fuente { PapelEnergia::Fuente } else { PapelEnergia::Sumidero };
        e.socio = if m.energia() == Energia::Fuente { Socio::Sumidero } else { Socio::Fuente };
        e.datos = if m.datos() == Datos::Anfitrion { PapelDatos::Anfitrion } else { PapelDatos::Dispositivo };
        e.vconn = m.vconn();
        e.revision_pd = match k.revision {
            0 => 0,
            1 => 2,
            _ => 3,
        };
        e.contrato = match k.contrato {
            Some(p) => Some(Contrato {
                clase: Corriente::Pd,
                mv: p.mv,
                ma: p.ma,
                objeto: p.posicion,
                programable: p.programable,
                epr: m.en_epr(),
                desajuste: p.desajuste,
            }),
            None => match self.conexion {
                Vista::Fuente { rp, .. } => Some(Contrato {
                    clase: match rp {
                        Rp::Usb => Corriente::Usb,
                        Rp::Amp15 => Corriente::TipoC15,
                        Rp::Amp30 => Corriente::TipoC30,
                    },
                    mv: 5_000,
                    ma: rp.ma().min(m.config().perfil.ma_max),
                    ..Contrato::default()
                }),
                _ => None,
            },
        };
        e.ofrecidas = k
            .ofrecidos
            .iter()
            .filter_map(|&v| {
                let p = Pdo::leer(v);
                p.margen().map(|(mv_min, mv_max, ma, mw)| Ofrecida { mv_min, mv_max, ma, mw, programable: p.programable() })
            })
            .collect();
        e.cable = k.cable.as_ref().and_then(|c| c.cable()).map(|c| Cable { activo: c.activo, ma: c.ma, mv: c.mv, epr: c.epr, velocidad: c.velocidad });
        e.identidad = k.identidad.as_ref().map(|i| Identidad { fabricante: i.fabricante(), producto: i.producto(), version: i.version(), tipo: i.tipo() });
        e.modos = m.modos().into_iter().map(|(svid, posicion, vdo, activo)| ModoAlterno { svid, posicion, vdo, activo }).collect();
        if k.pantalla.dentro {
            let pines = if k.pantalla.pin == 0 { '\0' } else { vdm::dp_letra(k.pantalla.pin) };
            e.pantalla = Some(Pantalla { pines, hpd: k.pantalla.hpd, irq: k.pantalla.irq });
        }
        e.usb4 = k.usb4;
        e.thunderbolt = k.activos.iter().any(|a| a.0 == vdm::SVID_TBT);
        Some(e)
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Vec<Novedad> {
        if numero != AVISO_IRQ || self.dormido {
            return Vec::new();
        }
        let novedades = self.procesar();
        if let Err(f) = self.aparato.confirmar_interrupcion() {
            self.diario.avisar(format!("confirmar la interrupción: {}", f));
        }
        novedades
    }

    fn proximo_plazo(&self) -> Option<i64> {
        if self.dormido || self.ausente {
            return None;
        }
        Some(i64::try_from(self.plazo_ms().saturating_mul(1_000_000)).unwrap_or(i64::MAX))
    }

    fn vencer(&mut self) -> Vec<Novedad> {
        if self.dormido || self.ausente {
            return Vec::new();
        }
        let ahora = ahora_ms();
        self.motor.tiempo(ahora);
        let mut novedades = Vec::new();
        self.cumplir(&mut novedades);
        if ahora >= self.proximo_sondeo || self.candidata.is_some() {
            let pausa = if self.motor.conectado() || self.candidata.is_some() { SONDEO_ACTIVO_MS } else { SONDEO_QUIETO_MS };
            self.proximo_sondeo = ahora.saturating_add(pausa);
            novedades.extend(self.procesar());
        }
        novedades
    }

    fn ordenar(&mut self, puerto: u8, orden: Orden) -> Result<Vec<Novedad>, Fallo> {
        if puerto != 0 {
            return Err(Fallo::nuevo(Causa::Argumento, format!("no existe el puerto {}", puerto)));
        }
        if self.dormido {
            return Err(Fallo::nuevo(Causa::Suspendido, "el puerto está suspendido"));
        }
        let ahora = ahora_ms();
        let m = &mut self.motor;
        let r: Result<(), String> = match orden {
            Orden::Datos(PapelDatos::Anfitrion) => m.pedir_datos(Datos::Anfitrion, ahora).map_err(String::from),
            Orden::Datos(PapelDatos::Dispositivo) => m.pedir_datos(Datos::Dispositivo, ahora).map_err(String::from),
            Orden::Energia(PapelEnergia::Fuente) => m.pedir_energia(Energia::Fuente, ahora).map_err(String::from),
            Orden::Energia(PapelEnergia::Sumidero) => m.pedir_energia(Energia::Sumidero, ahora).map_err(String::from),
            Orden::Datos(PapelDatos::Ninguno) | Orden::Energia(PapelEnergia::Ninguno) => Err(String::from("papel vacío")),
            Orden::Vconn(dar) if self.chip.puede_dar_vconn() => m.pedir_vconn(dar, ahora).map_err(String::from),
            Orden::Vconn(_) => Err(String::from("este chip no enciende VCONN")),
            Orden::EntrarModo { svid, posicion } => m.entrar_modo(svid, posicion, ahora),
            Orden::SalirModo { svid } => m.salir_modo(svid, ahora),
            Orden::Reiniciar { duro } => m.reiniciar(duro, ahora).map_err(String::from),
            Orden::Renegociar { mv_maximo } => m.renegociar(mv_maximo, ahora).map_err(String::from),
        };
        r.map_err(|t| Fallo::nuevo(Causa::Rechazado, t))?;
        let mut novedades = Vec::new();
        self.cumplir(&mut novedades);
        Ok(novedades)
    }
}
