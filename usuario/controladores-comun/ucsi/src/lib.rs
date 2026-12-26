//! UCSI (USB Type-C Connector System Software Interface) 1.0 a 3.0: el sistema
//! habla con el firmware (el PPM) que maneja los puertos. Aquí está la máquina
//! de órdenes y el controlador de la familia `usbc`; quien la usa solo dice
//! cómo se lee y se escribe la zona de datos (`Transporte`): por memoria y
//! `_DSM` en ACPI, o por I²C.
//!
//! La política de Power Delivery es del PPM: no se le programan PDO ni
//! corrientes, así que no se puede pedir más de lo que la placa admite. Se
//! consulta y se le piden canjes de papel, modos alternos y reinicios.

#![no_std]

extern crate alloc;

pub mod datos;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::familias::Comun;
use controlador::familias::Reanudacion;
use controlador::familias::usbc::{
    Aviso, Cable, CapacidadPuerto, Contrato, ControladorUsbc, Corriente, EstadoPuerto, ModoAlterno, Novedad, Ofrecida, Orden,
    Orientacion, PapelDatos, PapelEnergia, Socio,
};
use controlador::modulo::Diario;
use controlador::{Causa, Fallo, espera};

use crate::datos::{CapacidadConector, Capacidad, EstadoConector, PropiedadCable, aviso, cambio, cci, opcion, orden};

/// Cómo se llega a la zona de datos del PPM.
pub trait Transporte: Send {
    fn leer(&mut self, desplazamiento: usize, destino: &mut [u8]) -> Result<(), Fallo>;
    /// Manda la orden: `salida` (si la hay) va al mensaje de salida y `orden` a
    /// CONTROL, y se avisa al PPM.
    fn mandar(&mut self, orden: u64, salida: &[u8]) -> Result<(), Fallo>;
    /// Pide que la zona de lectura refleje lo último del PPM.
    fn refrescar(&mut self) -> Result<(), Fallo>;
    /// El CCI de ahora.
    fn cci(&mut self) -> Result<u32, Fallo> {
        self.refrescar()?;
        let mut b = [0u8; 4];
        self.leer(datos::CCI, &mut b)?;
        Ok(u32::from_le_bytes(b))
    }
    /// Llegó el aviso del transporte: lo confirma.
    fn avisado(&mut self, numero: u32, paquete: &Paquete);
    /// Vuelve a ponerse en marcha tras dormir.
    fn reanudar(&mut self) -> Result<(), Fallo>;
    fn describir(&self) -> String;
}

/// Cuánto se espera a que el PPM acabe una orden. Los canjes tardan segundos.
const PLAZO_ORDEN_US: u64 = 5_000_000;
const PLAZO_REINICIO_US: u64 = 3_000_000;
/// Conectores que se manejan como mucho.
const MAX_CONECTORES: u8 = 16;

struct Conector {
    capacidad: CapacidadConector,
    estado: EstadoPuerto,
}

pub struct Ucsi<T: Transporte> {
    transporte: T,
    diario: Diario,
    version: u16,
    capacidad: Capacidad,
    conectores: Vec<Conector>,
    avisos: u64,
    ausente: bool,
    dormido: bool,
    /// Conectores que cambiaron y todavía no se leyeron.
    cambiados: Vec<u8>,
}

fn de_conector(n: u8) -> u64 {
    u64::from(n & 0x7f) << 16
}

impl<T: Transporte> Ucsi<T> {
    /// Reinicia el PPM, habilita los avisos y lee todos los conectores.
    pub fn iniciar(mut transporte: T, mut diario: Diario) -> Result<Ucsi<T>, Fallo> {
        transporte.refrescar()?;
        let mut v = [0u8; 2];
        transporte.leer(datos::VERSION, &mut v)?;
        let version = u16::from_le_bytes(v);
        diario.anotar(format!("UCSI {:x}.{:x}", version >> 8, (version >> 4) & 0xf));
        let mut ucsi = Ucsi {
            transporte,
            diario,
            version,
            capacidad: Capacidad::default(),
            conectores: Vec::new(),
            avisos: 0,
            ausente: false,
            dormido: false,
            cambiados: Vec::new(),
        };
        ucsi.arrancar()?;
        Ok(ucsi)
    }

    fn arrancar(&mut self) -> Result<(), Fallo> {
        self.reiniciar_ppm()?;
        // Hay firmware que solo llena la versión tras la primera orden.
        let mut v = [0u8; 2];
        self.transporte.leer(datos::VERSION, &mut v)?;
        if u16::from_le_bytes(v) != 0 {
            self.version = u16::from_le_bytes(v);
        }
        if self.version == 0 {
            self.version = datos::V1_0;
            self.diario.avisar("el PPM no dice su versión de UCSI: se toma como 1.0");
        }
        self.avisos = aviso::ORDEN_COMPLETA;
        self.ejecutar(u64::from(orden::SET_NOTIFICATION_ENABLE) | self.avisos).map_err(|f| f.en("habilitar avisos"))?;
        let r = self.ejecutar(u64::from(orden::GET_CAPABILITY)).map_err(|f| f.en("GET_CAPABILITY"))?;
        self.capacidad = Capacidad::leer(&r);
        let n = self.capacidad.conectores;
        if n == 0 || n > MAX_CONECTORES {
            return Err(Fallo::protocolo(format!("el PPM dice tener {} conectores", n)));
        }
        self.conectores.clear();
        for i in 1..=n {
            let r = self
                .ejecutar(u64::from(orden::GET_CONNECTOR_CAPABILITY) | de_conector(i))
                .map_err(|f| f.en(&format!("GET_CONNECTOR_CAPABILITY del conector {}", i)))?;
            let capacidad = CapacidadConector::leer(&r, self.version);
            self.conectores.push(Conector { capacidad, estado: EstadoPuerto::default() });
        }
        let opciones = self.capacidad.opciones;
        self.avisos |= aviso::MODO_DE_ENERGIA | aviso::SOCIO | aviso::DIRECCION_DE_ENERGIA | aviso::CONEXION | aviso::FALLO | aviso::CAPACIDADES;
        for (op, bit) in [
            (opcion::AVISO_DE_FUENTE_EXTERNA, aviso::FUENTE_EXTERNA),
            (opcion::CAMBIO_DE_NIVEL, aviso::NIVEL_DE_ENERGIA),
            (opcion::REINICIO_PD, aviso::REINICIO_PD),
            (opcion::DETALLE_DE_MODOS, aviso::MODO_ALTERNO),
        ] {
            if opciones & op != 0 {
                self.avisos |= bit;
            }
        }
        self.ejecutar(u64::from(orden::SET_NOTIFICATION_ENABLE) | self.avisos).map_err(|f| f.en("habilitar avisos de conector"))?;
        for i in 0..n {
            if let Err(f) = self.leer_conector(i) {
                self.diario.avisar(format!("conector {}: {}", i + 1, f));
            }
        }
        Ok(())
    }

    fn esperar_cci(&mut self, que: &str, plazo_us: u64, bits: u32) -> Result<u32, Fallo> {
        let mut ultimo = 0;
        let mut fallo = None;
        let llego = espera::hasta(plazo_us, || match self.transporte.cci() {
            Ok(v) => {
                ultimo = v;
                if cci::conector(v) != 0 {
                    let n = cci::conector(v);
                    if !self.cambiados.contains(&n) {
                        self.cambiados.push(n);
                    }
                }
                v & bits != 0
            }
            Err(f) => {
                fallo = Some(f);
                true
            }
        });
        if let Some(f) = fallo {
            return Err(f.en(que));
        }
        if !llego {
            return Err(Fallo::plazo(&format!("{} (CCI {:#010x})", que, ultimo)));
        }
        Ok(ultimo)
    }

    fn reiniciar_ppm(&mut self) -> Result<(), Fallo> {
        self.transporte.mandar(u64::from(orden::PPM_RESET), &[])?;
        // Tras un reinicio no hay avisos: se consulta.
        self.esperar_cci("PPM_RESET", PLAZO_REINICIO_US, cci::REINICIADO)?;
        self.cambiados.clear();
        Ok(())
    }

    fn confirmar(&mut self, que: u64) -> Result<(), Fallo> {
        self.transporte.mandar(u64::from(orden::ACK_CC_CI) | que, &[])?;
        self.esperar_cci("ACK_CC_CI", PLAZO_ORDEN_US, cci::ACK_COMPLETO).map(drop)
    }

    /// Manda una orden, espera a que termine, lee lo que contesta y la confirma.
    fn ejecutar(&mut self, o: u64) -> Result<Vec<u8>, Fallo> {
        let nombre = o as u8;
        let que = format!("orden UCSI {:#04x}", nombre);
        self.transporte.mandar(o, &[]).map_err(|f| f.en(&que))?;
        let fin = cci::COMPLETA | cci::ERROR | cci::NO_SOPORTADA | cci::OCUPADO;
        let mut c = self.esperar_cci(&que, PLAZO_ORDEN_US, fin)?;
        if c & cci::OCUPADO != 0 && c & (cci::COMPLETA | cci::ERROR) == 0 {
            c = self.esperar_cci(&que, PLAZO_ORDEN_US, cci::COMPLETA | cci::ERROR | cci::NO_SOPORTADA)?;
        }
        let largo = cci::largo(c).min(datos::largo_de_mensaje(self.version));
        let mut r = alloc::vec![0u8; largo];
        if largo != 0 && c & cci::ERROR == 0 {
            self.transporte.leer(datos::MENSAJE_ENTRADA, &mut r).map_err(|f| f.en(&que))?;
        }
        self.confirmar(1 << 17)?;
        if c & cci::NO_SOPORTADA != 0 {
            return Err(Fallo::no_soportado(&format!("{} en este PPM", que)));
        }
        if c & cci::ERROR != 0 {
            let motivo = if nombre == orden::GET_ERROR_STATUS { String::new() } else { self.motivo_de_error(o) };
            return Err(Fallo::nuevo(Causa::Rechazado, format!("{}: el PPM contestó error{}", que, motivo)));
        }
        Ok(r)
    }

    fn motivo_de_error(&mut self, o: u64) -> String {
        let conector = o & (0x7f << 16);
        let Ok(r) = self.ejecutar(u64::from(orden::GET_ERROR_STATUS) | conector) else { return String::new() };
        let bits = datos::Bits(&r).leer(0, 16);
        const NOMBRES: [&str; 15] = [
            "orden desconocida",
            "conector inexistente",
            "argumento inválido",
            "socio incompatible",
            "fallo de comunicación por CC",
            "batería agotada",
            "no se pudo negociar el contrato",
            "sobrecorriente",
            "indefinido",
            "el otro lado rechazó el canje",
            "reinicio duro",
            "lo impide la política del PPM",
            "canje rechazado",
            "protección de corriente inversa",
            "camino de consumo rechazado",
        ];
        let mut texto = format!(" {:#06x}", bits);
        for (i, n) in NOMBRES.iter().enumerate() {
            if bits & (1 << i) != 0 {
                texto.push_str(": ");
                texto.push_str(n);
            }
        }
        texto
    }

    /// `SET_POWER_LEVEL` para el contrato de ahora, en el sentido en que va.
    fn nivel_de_energia(&self, puerto: u8, mw_maximo: u32) -> Result<u64, Fallo> {
        let estado = &self
            .conectores
            .get(usize::from(puerto))
            .ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("no existe el puerto {}", puerto)))?
            .estado;
        if !estado.conectado {
            return Err(Fallo::nuevo(Causa::Argumento, "no hay nada conectado en el puerto"));
        }
        let fuente = u64::from(estado.energia == PapelEnergia::Fuente);
        Ok(u64::from(orden::SET_POWER_LEVEL)
            | de_conector(puerto.saturating_add(1))
            | fuente << 23
            | campo_de_potencia(mw_maximo)?)
    }

    fn pdos(&mut self, conector: u8, del_socio: bool) -> Result<Vec<Ofrecida>, Fallo> {
        let mut lista = Vec::new();
        let mut desde = 0u64;
        // En SPR hay siete: desplazamiento más cantidad no puede pasar de ahí.
        while desde < 7 {
            // Cuatro por vez: es lo que cabe en el mensaje de 1.x.
            let cuantos = (7 - desde).min(4);
            let o = u64::from(orden::GET_PDOS)
                | de_conector(conector)
                | u64::from(del_socio) << 23
                | desde << 24
                | (cuantos - 1) << 32
                | 1 << 34;
            let r = self.ejecutar(o)?;
            let mut hubo = 0u64;
            for c in r.chunks_exact(4).take(4) {
                let v = u32::from_le_bytes([c[0], c[1], c[2], c[3]]);
                if let Some(o) = ofrecida(v) {
                    lista.push(o);
                    hubo += 1;
                }
            }
            if hubo < cuantos {
                break;
            }
            desde += cuantos;
        }
        Ok(lista)
    }

    fn modos(&mut self, conector: u8) -> Vec<ModoAlterno> {
        let actual = self.ejecutar(u64::from(orden::GET_CURRENT_CAM) | de_conector(conector)).ok().and_then(|r| r.first().copied());
        let mut lista: Vec<ModoAlterno> = Vec::new();
        for desde in 0..16u64 {
            // Los del conector (destinatario 0), de a uno.
            let o = u64::from(orden::GET_ALTERNATE_MODES) | u64::from(conector) << 24 | desde << 32;
            let Ok(r) = self.ejecutar(o) else { break };
            let b = datos::Bits(&r);
            let svid = b.leer(0, 16) as u16;
            if svid == 0 || r.len() < 6 {
                break;
            }
            let posicion = desde as u8;
            lista.push(ModoAlterno { svid, posicion, vdo: b.leer(16, 32), activo: actual == Some(posicion) });
        }
        lista
    }

    /// Lee el estado del conector `i` (desde 0). Devuelve sus bits de cambio.
    fn leer_conector(&mut self, i: u8) -> Result<u32, Fallo> {
        let n = i.saturating_add(1);
        let r = self.ejecutar(u64::from(orden::GET_CONNECTOR_STATUS) | de_conector(n))?;
        let s = EstadoConector::leer(&r, self.version);
        let mut e = EstadoPuerto {
            conectado: s.conectado,
            fallo: self.conectores.get(usize::from(i)).and_then(|c| c.estado.fallo.clone()),
            ..EstadoPuerto::default()
        };
        if s.conectado {
            e.orientacion = match s.invertida {
                Some(false) => Orientacion::Normal,
                Some(true) => Orientacion::Invertida,
                None => Orientacion::Desconocida,
            };
            e.energia = if s.proveedor { PapelEnergia::Fuente } else { PapelEnergia::Sumidero };
            // El tipo del socio dice el papel de la otra punta.
            (e.socio, e.datos) = match s.tipo_de_socio {
                1 => (socio_de(s.proveedor), PapelDatos::Dispositivo),
                2 | 4 => (socio_de(s.proveedor), PapelDatos::Anfitrion),
                3 => (Socio::CableAlimentado, PapelDatos::Anfitrion),
                5 => (Socio::Depuracion, PapelDatos::Ninguno),
                6 => (Socio::Audio, PapelDatos::Ninguno),
                _ => (socio_de(s.proveedor), PapelDatos::Ninguno),
            };
            e.usb4 = s.socio_usb4;
            let clase = match s.modo_de_energia {
                2 => Corriente::Bc12,
                3 => Corriente::Pd,
                4 => Corriente::TipoC15,
                5 => Corriente::TipoC30,
                _ => Corriente::Usb,
            };
            let mut contrato = Contrato {
                clase,
                mv: 5_000,
                ma: match clase {
                    Corriente::TipoC15 => 1500,
                    Corriente::TipoC30 => 3000,
                    Corriente::Bc12 | Corriente::Usb => 500,
                    Corriente::Pd => 0,
                },
                ..Contrato::default()
            };
            if clase == Corriente::Pd {
                e.revision_pd = if self.capacidad.version_pd >= 0x0300 { 3 } else { 2 };
                if self.capacidad.opciones & opcion::DETALLE_DE_PDO != 0 {
                    // Como sumidero se miran las capacidades del socio; como fuente, las propias.
                    match self.pdos(n, !s.proveedor) {
                        Ok(l) => e.ofrecidas = l,
                        Err(f) => self.diario.anotar(format!("conector {}: no dio sus PDO: {}", n, f)),
                    }
                }
                let posicion = ((s.rdo >> 28) & 0xf) as u8;
                contrato.objeto = posicion;
                contrato.desajuste = s.rdo & (1 << 26) != 0;
                if let Some(o) = posicion.checked_sub(1).and_then(|p| e.ofrecidas.get(usize::from(p))) {
                    if o.programable {
                        contrato.programable = true;
                        contrato.mv = ((s.rdo >> 9) & 0x7ff) * 20;
                        contrato.ma = (s.rdo & 0x7f) * 50;
                    } else {
                        contrato.mv = o.mv_max;
                        contrato.ma = ((s.rdo >> 10) & 0x3ff) * 10;
                        contrato.epr = o.mv_max > 20_000;
                    }
                } else {
                    contrato.mv = 0;
                    contrato.ma = ((s.rdo >> 10) & 0x3ff) * 10;
                }
            }
            e.contrato = Some(contrato);
            if self.capacidad.opciones & opcion::DETALLE_DE_CABLE != 0
                && let Ok(r) = self.ejecutar(u64::from(orden::GET_CABLE_PROPERTY) | de_conector(n))
                && !r.is_empty()
            {
                let c = PropiedadCable::leer(&r);
                if c.lleva_vbus {
                    e.cable = Some(Cable { activo: c.activo, ma: c.ma, ..Cable::default() });
                }
            }
            if self.capacidad.opciones & opcion::DETALLE_DE_MODOS != 0 {
                e.modos = self.modos(n);
                e.thunderbolt = e.modos.iter().any(|m| m.activo && m.svid == 0x8087);
            }
        }
        if let Some(c) = self.conectores.get_mut(usize::from(i)) {
            c.estado = e;
        }
        Ok(s.cambios)
    }

    /// Atiende los conectores que el PPM marcó como cambiados.
    fn atender_cambios(&mut self) -> Vec<Novedad> {
        let mut novedades = Vec::new();
        // Un aviso trae un conector; tras confirmarlo el PPM puede marcar otro.
        for _ in 0..4 * usize::from(MAX_CONECTORES) {
            match self.transporte.cci() {
                Ok(v) => {
                    let n = cci::conector(v);
                    if n != 0 && !self.cambiados.contains(&n) {
                        self.cambiados.push(n);
                    }
                }
                Err(f) => {
                    self.ausente = f.causa == Causa::Ausente;
                    self.diario.avisar(format!("leer CCI: {}", f));
                    break;
                }
            }
            let Some(n) = self.cambiados.pop() else { break };
            let Some(i) = n.checked_sub(1).filter(|&i| usize::from(i) < self.conectores.len()) else {
                self.diario.avisar(format!("el PPM avisa del conector {}, que no existe", n));
                if let Err(f) = self.confirmar(1 << 16) {
                    self.diario.avisar(format!("{}", f));
                }
                continue;
            };
            let antes = self.conectores[usize::from(i)].estado.conectado;
            let leido = self.leer_conector(i);
            if let Err(f) = self.confirmar(1 << 16) {
                self.diario.avisar(format!("confirmar el cambio del conector {}: {}", n, f));
            }
            // El CCI siguió marcando este conector mientras se lo leía.
            self.cambiados.retain(|&x| x != n);
            let cambios = match leido {
                Ok(c) => c,
                Err(f) => {
                    let texto = format!("conector {}: {}", n, f);
                    self.diario.avisar(texto.clone());
                    self.conectores[usize::from(i)].estado.fallo = Some(texto.clone());
                    novedades.push(Novedad { puerto: i, aviso: Aviso::Fallo(texto) });
                    continue;
                }
            };
            let ahora = self.conectores[usize::from(i)].estado.conectado;
            let avisos = [
                (antes != ahora && ahora, Aviso::Conectado),
                (antes != ahora && !ahora, Aviso::Desconectado),
                (
                    cambios & (cambio::MODO_DE_ENERGIA | cambio::NIVEL_DE_ENERGIA | cambio::CAPACIDADES_DE_FUENTE) != 0,
                    Aviso::Contrato,
                ),
                (cambios & (cambio::DIRECCION | cambio::SOCIO) != 0, Aviso::Papeles),
                (cambios & cambio::MODO_ALTERNO != 0, Aviso::Modos),
            ];
            let antes_de = novedades.len();
            novedades.extend(avisos.into_iter().filter(|a| a.0).map(|a| Novedad { puerto: i, aviso: a.1 }));
            if cambios & cambio::FALLO != 0 {
                let texto = format!("conector {}: el PPM informa un fallo{}", n, self.motivo_de_error(de_conector(n)));
                self.diario.avisar(texto.clone());
                self.conectores[usize::from(i)].estado.fallo = Some(texto.clone());
                novedades.push(Novedad { puerto: i, aviso: Aviso::Fallo(texto) });
            }
            if novedades.len() == antes_de {
                novedades.push(Novedad { puerto: i, aviso: Aviso::Cambio });
            }
        }
        novedades
    }
}

/// El campo de potencia de `SET_POWER_LEVEL`, redondeado hacia abajo: en pasos
/// de 0,5 W, o de 1 W con su bit (35) puesto. Cero deja que decida el PPM.
fn campo_de_potencia(mw: u32) -> Result<u64, Fallo> {
    if mw == 0 {
        return Ok(0);
    }
    if mw < 500 {
        return Err(Fallo::nuevo(Causa::Argumento, "el tope de potencia es de 500 mW como mínimo"));
    }
    if mw / 500 <= 0xff {
        return Ok(u64::from(mw / 500) << 24);
    }
    Ok(u64::from((mw / 1000).min(0xff)) << 24 | 1 << 35)
}

fn socio_de(somos_fuente: bool) -> Socio {
    if somos_fuente { Socio::Sumidero } else { Socio::Fuente }
}

/// Un PDO de cualquier clase como lo que se ofrece.
fn ofrecida(v: u32) -> Option<Ofrecida> {
    let campo = |desde: u32, ancho: u32| (v >> desde) & ((1 << ancho) - 1);
    if v == 0 {
        return None;
    }
    let mw = |mv: u32, ma: u32| mv.saturating_mul(ma) / 1000;
    Some(match v >> 30 {
        0 => {
            let (mv, ma) = (campo(10, 10) * 50, campo(0, 10) * 10);
            Ofrecida { mv_min: mv, mv_max: mv, ma, mw: mw(mv, ma), programable: false }
        }
        1 => {
            let (max, min, p) = (campo(20, 10) * 50, campo(10, 10) * 50, campo(0, 10) * 250);
            Ofrecida { mv_min: min, mv_max: max, ma: p.saturating_mul(1000) / max.max(1), mw: p, programable: false }
        }
        2 => {
            let (max, min, ma) = (campo(20, 10) * 50, campo(10, 10) * 50, campo(0, 10) * 10);
            Ofrecida { mv_min: min, mv_max: max, ma, mw: mw(max, ma), programable: false }
        }
        _ if campo(28, 2) == 0 => {
            let (max, min, ma) = (campo(17, 8) * 100, campo(8, 8) * 100, campo(0, 7) * 50);
            Ofrecida { mv_min: min, mv_max: max, ma, mw: mw(max, ma), programable: true }
        }
        _ => return None,
    })
}

impl<T: Transporte> Comun for Ucsi<T> {
    fn describir(&self) -> String {
        format!(
            "UCSI {:#06x}: {} conectores, atributos {:#x}, opciones {:#x}, {} modos alternos, PD {:#06x}\n{}",
            self.version,
            self.conectores.len(),
            self.capacidad.atributos,
            self.capacidad.opciones,
            self.capacidad.modos_alternos,
            self.capacidad.version_pd,
            self.transporte.describir()
        )
    }
    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }
    fn ausente(&self) -> bool {
        self.ausente
    }
    fn suspender(&mut self) -> Vec<String> {
        // Sin avisos mientras duerme; el PPM sigue manejando los puertos.
        let resultado = self.ejecutar(u64::from(orden::SET_NOTIFICATION_ENABLE));
        self.dormido = true;
        match resultado {
            Ok(_) => alloc::vec![String::from("avisos de UCSI apagados")],
            Err(f) => alloc::vec![format!("no se pudieron apagar los avisos: {}", f)],
        }
    }
    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.dormido = false;
        self.transporte.reanudar()?;
        self.arrancar()?;
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: alloc::vec![String::from("PPM reiniciado y conectores releídos")] })
    }
}

impl<T: Transporte> ControladorUsbc for Ucsi<T> {
    fn puertos(&self) -> u8 {
        self.conectores.len() as u8
    }

    fn capacidad(&self, puerto: u8) -> Option<CapacidadPuerto> {
        let c = self.conectores.get(usize::from(puerto))?.capacidad;
        Some(CapacidadPuerto {
            fuente: c.proveedor || c.dfp || c.drp,
            sumidero: c.consumidor || c.ufp || c.drp,
            anfitrion: c.dfp || c.drp,
            dispositivo: c.ufp || c.drp,
            usb3: c.usb3,
            usb4: c.usb4,
            modos_alternos: c.modos_alternos,
            cambiar_datos: c.a_dfp || c.a_ufp,
            cambiar_energia: c.a_fuente || c.a_sumidero,
            cambiar_vconn: false,
            entrar_modos: c.modos_alternos
                && self.capacidad.opciones & opcion::DETALLE_DE_MODOS != 0
                && self.capacidad.opciones & opcion::CAMBIO_DE_MODO != 0,
            reiniciar: true,
            renegociar: true,
        })
    }

    fn estado(&self, puerto: u8) -> Option<EstadoPuerto> {
        self.conectores.get(usize::from(puerto)).map(|c| c.estado.clone())
    }

    fn atender(&mut self, numero: u32, paquete: &Paquete) -> Vec<Novedad> {
        self.transporte.avisado(numero, paquete);
        if self.dormido {
            return Vec::new();
        }
        self.atender_cambios()
    }

    fn ordenar(&mut self, puerto: u8, o: Orden) -> Result<Vec<Novedad>, Fallo> {
        if self.dormido {
            return Err(Fallo::nuevo(Causa::Suspendido, "el puerto está suspendido"));
        }
        let cap = self.capacidad(puerto).ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("no existe el puerto {}", puerto)))?;
        let n = puerto.saturating_add(1);
        let c = self.conectores[usize::from(puerto)].capacidad;
        let base = de_conector(n);
        let comando = match o {
            Orden::Datos(p) => {
                let (admite, bit) = match p {
                    PapelDatos::Anfitrion => (c.a_dfp, 1u64 << 23),
                    PapelDatos::Dispositivo => (c.a_ufp, 1u64 << 24),
                    PapelDatos::Ninguno => return Err(Fallo::nuevo(Causa::Argumento, "papel de datos vacío")),
                };
                if !admite {
                    return Err(Fallo::no_soportado("este conector no admite ese canje de datos"));
                }
                // Con el bit 25 se aceptan también los canjes que pida el otro lado.
                u64::from(orden::SET_UOR) | base | bit | 1 << 25
            }
            Orden::Energia(p) => {
                let (admite, bit) = match p {
                    PapelEnergia::Fuente => (c.a_fuente, 1u64 << 23),
                    PapelEnergia::Sumidero => (c.a_sumidero, 1u64 << 24),
                    PapelEnergia::Ninguno => return Err(Fallo::nuevo(Causa::Argumento, "papel de energía vacío")),
                };
                if !admite {
                    return Err(Fallo::no_soportado("este conector no admite ese canje de energía"));
                }
                u64::from(orden::SET_PDR) | base | bit | 1 << 25
            }
            Orden::EntrarModo { svid, posicion } => {
                if !cap.entrar_modos {
                    return Err(Fallo::no_soportado("este PPM no deja elegir modos alternos"));
                }
                let existe = self.conectores[usize::from(puerto)].estado.modos.iter().any(|m| m.svid == svid && m.posicion == posicion);
                if !existe {
                    return Err(Fallo::nuevo(Causa::Argumento, format!("el conector no tiene el modo {:04x} en {}", svid, posicion)));
                }
                u64::from(orden::SET_NEW_CAM) | base | 1 << 23 | u64::from(posicion) << 24
            }
            Orden::SalirModo { svid } => {
                if !cap.entrar_modos {
                    return Err(Fallo::no_soportado("este PPM no deja elegir modos alternos"));
                }
                let Some(m) = self.conectores[usize::from(puerto)].estado.modos.iter().find(|m| m.svid == svid && m.activo) else {
                    return Err(Fallo::nuevo(Causa::Argumento, format!("no se está en el modo {:04x}", svid)));
                };
                u64::from(orden::SET_NEW_CAM) | base | u64::from(m.posicion) << 24
            }
            Orden::Reiniciar { duro } => {
                // Bit 23: en 1.0 pide el reinicio duro; desde 2.0, reiniciar solo los datos.
                let bit = match (self.version, duro) {
                    (v, true) if v < datos::V1_1 => 1u64 << 23,
                    (v, false) if v >= datos::V2_0 => 1u64 << 23,
                    (_, true) => 0,
                    (_, false) => return Err(Fallo::no_soportado("esta versión de UCSI solo reinicia por completo")),
                };
                u64::from(orden::CONNECTOR_RESET) | base | bit
            }
            Orden::Vconn(_) => return Err(Fallo::no_soportado("UCSI no deja canjear VCONN")),
            // SET_POWER_LEVEL acota la potencia, no la tensión.
            Orden::Renegociar { mv_maximo: 0 } => self.nivel_de_energia(puerto, 0)?,
            Orden::Renegociar { .. } => {
                return Err(Fallo::no_soportado("UCSI no pone tope de tensión: pida un tope de potencia"));
            }
            Orden::Potencia { mw_maximo } => self.nivel_de_energia(puerto, mw_maximo)?,
        };
        self.ejecutar(comando)?;
        self.cambiados.push(n);
        Ok(self.atender_cambios())
    }
}
