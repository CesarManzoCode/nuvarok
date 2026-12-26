//! Texas Instruments TPS6598x y TPS6599x (`INT3515` en placas Intel). El chip
//! trae su política de PD y su configuración de la placa: el sistema lee lo
//! que pasó por la interfaz de registros y le pide canjes y modos con órdenes
//! de cuatro letras. No se le programan PDO: no se le puede hacer pedir más de
//! lo que su configuración admite.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::buses::i2c::AparatoI2c;
use controlador::familias::Comun;
use controlador::familias::Reanudacion;
use controlador::familias::usbc::{
    Aviso, CapacidadPuerto, Contrato, ControladorUsbc, Corriente, EstadoPuerto, Identidad, ModoAlterno, Novedad, Ofrecida, Orden,
    Orientacion, Pantalla, PapelDatos, PapelEnergia, Socio, Usbc,
};
use controlador::modulo::Diario;
use controlador::{Causa, Contexto, Fallo, Regla, espera};
use usb_pd::pdo::Pdo;

controlador::modulo! {
    nombre: "ctl-usbc-tps6598x",
    familia: Usbc,
    reglas: &[Regla::acpi("INT3515"), Regla::acpi("ti,tps6598x"), Regla::otro("i2c", "tps6598x")],
    firmware: &[],
    iniciar: iniciar,
}

mod reg {
    pub const MODE: u8 = 0x03;
    pub const CMD1: u8 = 0x08;
    pub const DATA1: u8 = 0x09;
    pub const VERSION: u8 = 0x0f;
    pub const INT_EVENT1: u8 = 0x14;
    pub const INT_MASK1: u8 = 0x16;
    pub const INT_CLEAR1: u8 = 0x18;
    pub const STATUS: u8 = 0x1a;
    pub const RX_SOURCE_CAPS: u8 = 0x30;
    pub const ACTIVE_PDO: u8 = 0x34;
    pub const ACTIVE_RDO: u8 = 0x35;
    pub const POWER_STATUS: u8 = 0x3f;
    pub const RX_IDENTITY_SOP: u8 = 0x48;
    pub const DATA_STATUS: u8 = 0x5f;
}

const AVISO_IRQ: u32 = 0;
const PLAZO_MS: u32 = 100;
/// Los canjes pueden repetirse con `Wait`.
const PLAZO_ORDEN_US: u64 = 3_000_000;
const ID_SIN_ORDEN: [u8; 4] = *b"!CMD";

struct Tps {
    i2c: Box<dyn AparatoI2c>,
    diario: Diario,
    estado: EstadoPuerto,
    con_interrupcion: bool,
    ausente: bool,
    dormido: bool,
    irq_dp: u32,
}

impl Tps {
    /// Lee un registro: el chip manda primero cuántos bytes tiene.
    fn leer(&self, r: u8, destino: &mut [u8]) -> Result<(), Fallo> {
        let mut b = [0u8; 65];
        let n = destino.len().min(64);
        self.i2c.pedir(&[r], &mut b[..n + 1], PLAZO_MS).map_err(|f| f.en(&format!("leer el registro {:#04x} del TPS6598x", r)))?;
        if usize::from(b[0]) < n {
            return Err(Fallo::protocolo(format!("el registro {:#04x} tiene {} bytes y se esperaban {}", r, b[0], n)));
        }
        destino[..n].copy_from_slice(&b[1..n + 1]);
        Ok(())
    }

    fn leer32(&self, r: u8) -> Result<u32, Fallo> {
        let mut b = [0u8; 4];
        self.leer(r, &mut b)?;
        Ok(u32::from_le_bytes(b))
    }

    fn escribir(&self, r: u8, datos: &[u8]) -> Result<(), Fallo> {
        let mut b = Vec::with_capacity(datos.len() + 2);
        b.push(r);
        b.push(datos.len() as u8);
        b.extend_from_slice(datos);
        self.i2c.escribir(&b, PLAZO_MS).map_err(|f| f.en(&format!("escribir el registro {:#04x} del TPS6598x", r)))
    }

    /// Manda una orden de cuatro letras y devuelve su código de resultado.
    fn orden(&self, letras: &[u8; 4], entrada: &[u8]) -> Result<(), Fallo> {
        let nombre = String::from_utf8_lossy(letras);
        let mut previa = [0u8; 4];
        self.leer(reg::CMD1, &mut previa)?;
        if previa != [0; 4] && previa != ID_SIN_ORDEN {
            return Err(Fallo::nuevo(Causa::Lleno, format!("{}: el chip todavía hace otra orden", nombre)));
        }
        if !entrada.is_empty() {
            self.escribir(reg::DATA1, entrada)?;
        }
        self.escribir(reg::CMD1, letras)?;
        let mut queda = previa;
        let mut fallo = None;
        let fin = espera::hasta(PLAZO_ORDEN_US, || match self.leer(reg::CMD1, &mut queda) {
            Ok(()) => queda == [0; 4] || queda == ID_SIN_ORDEN,
            Err(f) => {
                fallo = Some(f);
                true
            }
        });
        if let Some(f) = fallo {
            return Err(f);
        }
        if !fin {
            return Err(Fallo::plazo(&format!("la orden {} del TPS6598x", nombre)));
        }
        if queda == ID_SIN_ORDEN {
            return Err(Fallo::no_soportado(&format!("la orden {} en este chip", nombre)));
        }
        let mut r = [0u8];
        self.leer(reg::DATA1, &mut r)?;
        match r[0] & 0xf {
            0 => Ok(()),
            1 => Err(Fallo::plazo(&format!("la orden {} (el chip)", nombre))),
            3 => Err(Fallo::nuevo(Causa::Rechazado, format!("la orden {} fue rechazada", nombre))),
            c => Err(Fallo::nuevo(Causa::Rechazado, format!("la orden {} terminó con el código {}", nombre, c))),
        }
    }

    /// Vuelve a leer todo lo del puerto.
    fn refrescar(&mut self) -> Result<Vec<Novedad>, Fallo> {
        let s = self.leer32(reg::STATUS)?;
        let mut e = EstadoPuerto { fallo: self.estado.fallo.clone(), ..EstadoPuerto::default() };
        e.conectado = s & 1 != 0;
        if e.conectado {
            let fuente = s & (1 << 5) != 0;
            e.orientacion = if s & (1 << 4) != 0 { Orientacion::Invertida } else { Orientacion::Normal };
            e.energia = if fuente { PapelEnergia::Fuente } else { PapelEnergia::Sumidero };
            e.datos = if s & (1 << 6) != 0 { PapelDatos::Anfitrion } else { PapelDatos::Dispositivo };
            e.vconn = s & (1 << 7) != 0;
            e.socio = match (s >> 1) & 7 {
                2 => Socio::Audio,
                3 => Socio::Depuracion,
                _ if fuente => Socio::Sumidero,
                _ => Socio::Fuente,
            };
            let mut p = [0u8; 2];
            self.leer(reg::POWER_STATUS, &mut p)?;
            // Bits 3:2: 0 USB, 1 1,5 A, 2 3 A, 3 contrato PD.
            let (clase, ma) = match (p[0] >> 2) & 3 {
                1 => (Corriente::TipoC15, 1500),
                2 => (Corriente::TipoC30, 3000),
                3 => (Corriente::Pd, 0),
                _ => (Corriente::Usb, 500),
            };
            let mut contrato = Contrato { clase, mv: 5_000, ma, ..Contrato::default() };
            if clase == Corriente::Pd {
                e.revision_pd = 3;
                let mut caps = [0u8; 29];
                self.leer(reg::RX_SOURCE_CAPS, &mut caps)?;
                let n = usize::from(caps[0] & 7);
                e.ofrecidas = caps[1..]
                    .chunks_exact(4)
                    .take(n)
                    .filter_map(|c| {
                        let pdo = Pdo::leer(u32::from_le_bytes([c[0], c[1], c[2], c[3]]));
                        pdo.margen().map(|(mv_min, mv_max, ma, mw)| Ofrecida { mv_min, mv_max, ma, mw, programable: pdo.programable() })
                    })
                    .collect();
                // Como fuente no hay un contrato de sumidero que leer.
                let pdo = Pdo::leer(self.leer32(reg::ACTIVE_PDO)?);
                let rdo = self.leer32(reg::ACTIVE_RDO)?;
                contrato.objeto = ((rdo >> 28) & 0xf) as u8;
                contrato.desajuste = rdo & (1 << 26) != 0;
                if pdo.programable() {
                    contrato.programable = true;
                    contrato.mv = ((rdo >> 9) & 0x7ff) * 20;
                    contrato.ma = (rdo & 0x7f) * 50;
                } else if let Some((_, mv, _, _)) = pdo.margen() {
                    contrato.mv = mv;
                    contrato.ma = ((rdo >> 10) & 0x3ff) * 10;
                }
                let mut id = [0u8; 25];
                self.leer(reg::RX_IDENTITY_SOP, &mut id)?;
                // Estado 1: hubo ACK. Después, los VDO: ID, certificación, producto.
                if id[0] >> 6 == 1 && id[0] & 7 >= 3 {
                    let v = |i: usize| u32::from_le_bytes([id[1 + 4 * i], id[2 + 4 * i], id[3 + 4 * i], id[4 + 4 * i]]);
                    e.identidad = Some(Identidad {
                        fabricante: v(0) as u16,
                        producto: (v(2) >> 16) as u16,
                        version: v(2) as u16,
                        tipo: ((v(0) >> 27) & 7) as u8,
                    });
                }
            }
            e.contrato = Some(contrato);
            let d = self.leer32(reg::DATA_STATUS)?;
            if d & (1 << 8) != 0 {
                // Pines según DP (bits 11:10) y si queda USB 3 (bit 5).
                let pines = match ((d >> 10) & 3, d & (1 << 5) != 0) {
                    (0, false) => 'E',
                    (0, true) => 'F',
                    (1, false) => 'C',
                    (1, true) => 'D',
                    (2, false) => 'A',
                    _ => 'B',
                };
                if d & (1 << 14) != 0 {
                    self.irq_dp = self.irq_dp.wrapping_add(1);
                }
                e.pantalla = Some(Pantalla { pines, hpd: d & (1 << 15) != 0, irq: self.irq_dp });
                e.modos.push(ModoAlterno { svid: 0xff01, posicion: 1, vdo: 0, activo: true });
            }
            if d & (1 << 16) != 0 {
                e.thunderbolt = true;
                e.modos.push(ModoAlterno { svid: 0x8087, posicion: 1, vdo: 0, activo: true });
            }
        }
        let antes = core::mem::replace(&mut self.estado, e);
        let e = &self.estado;
        let avisos = [
            (!antes.conectado && e.conectado, Aviso::Conectado),
            (antes.conectado && !e.conectado, Aviso::Desconectado),
            (antes.contrato != e.contrato && e.conectado, Aviso::Contrato),
            (antes.conectado && e.conectado && (antes.datos, antes.energia, antes.vconn) != (e.datos, e.energia, e.vconn), Aviso::Papeles),
            (antes.modos != e.modos, Aviso::Modos),
            (antes.pantalla != e.pantalla, Aviso::Pantalla),
        ];
        Ok(avisos.into_iter().filter(|a| a.0).map(|a| Novedad { puerto: 0, aviso: a.1 }).collect())
    }

    fn refrescar_o_anotar(&mut self) -> Vec<Novedad> {
        match self.refrescar() {
            Ok(n) => n,
            Err(f) => {
                self.ausente = f.causa == Causa::Ausente || self.leer32(reg::VERSION).is_err();
                let texto = format!("{}", f);
                self.diario.avisar(texto.clone());
                self.estado.fallo = Some(texto.clone());
                alloc::vec![Novedad { puerto: 0, aviso: Aviso::Fallo(texto) }]
            }
        }
    }

    /// Limpia lo que haya en `INT_EVENT1` (11 bytes; 8 en los primeros).
    fn limpiar_interrupciones(&mut self) -> Result<(), Fallo> {
        let mut e = [0u8; 11];
        let n = if self.leer(reg::INT_EVENT1, &mut e).is_ok() { 11 } else { 8 };
        if n == 8 {
            self.leer(reg::INT_EVENT1, &mut e[..8])?;
        }
        if e.iter().any(|&b| b != 0) {
            self.escribir(reg::INT_CLEAR1, &e[..n])?;
        }
        Ok(())
    }

    /// Conexión (bit 3), canjes (4, 5), contratos (12, 13), estados (24–27) y
    /// reinicio duro (1).
    fn habilitar_interrupciones(&self) -> Result<(), Fallo> {
        let bits: u32 = 1 << 1 | 1 << 3 | 1 << 4 | 1 << 5 | 1 << 12 | 1 << 13 | 1 << 24 | 1 << 25 | 1 << 26 | 1 << 27;
        let mut m = [0u8; 8];
        m[..4].copy_from_slice(&bits.to_le_bytes());
        self.escribir(reg::INT_MASK1, &m)
    }
}

impl Comun for Tps {
    fn describir(&self) -> String {
        format!(
            "TPS6598x en I²C {:#x}, versión {:#010x?}, interrupción {}\n",
            self.i2c.direccion(),
            self.leer32(reg::VERSION).ok(),
            self.con_interrupcion
        )
    }
    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }
    fn ausente(&self) -> bool {
        self.ausente
    }
    fn suspender(&mut self) -> Vec<String> {
        // El chip sigue manejando el puerto; solo se apagan sus interrupciones.
        let r = self.escribir(reg::INT_MASK1, &[0; 8]);
        self.dormido = true;
        match r {
            Ok(()) => alloc::vec![String::from("interrupciones del TPS6598x apagadas")],
            Err(f) => alloc::vec![format!("no se pudieron apagar las interrupciones: {}", f)],
        }
    }
    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.dormido = false;
        self.habilitar_interrupciones()?;
        self.limpiar_interrupciones()?;
        self.refrescar()?;
        Ok(Reanudacion { retomado: false, perdidas: 0, notas: alloc::vec![String::from("estado del puerto releído")] })
    }
}

impl ControladorUsbc for Tps {
    fn puertos(&self) -> u8 {
        1
    }

    fn capacidad(&self, puerto: u8) -> Option<CapacidadPuerto> {
        (puerto == 0).then_some(CapacidadPuerto {
            fuente: true,
            sumidero: true,
            anfitrion: true,
            dispositivo: true,
            usb3: true,
            usb4: false,
            modos_alternos: true,
            cambiar_datos: true,
            cambiar_energia: true,
            cambiar_vconn: true,
            entrar_modos: true,
            reiniciar: true,
            renegociar: false,
        })
    }

    fn estado(&self, puerto: u8) -> Option<EstadoPuerto> {
        (puerto == 0).then(|| self.estado.clone())
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Vec<Novedad> {
        if numero != AVISO_IRQ || self.dormido {
            return Vec::new();
        }
        if let Err(f) = self.limpiar_interrupciones() {
            self.diario.avisar(format!("limpiar las interrupciones: {}", f));
        }
        let n = self.refrescar_o_anotar();
        if let Err(f) = self.i2c.confirmar_interrupcion() {
            self.diario.avisar(format!("confirmar la interrupción: {}", f));
        }
        n
    }

    fn proximo_plazo(&self) -> Option<i64> {
        // Sin interrupción se consulta cada 500 ms.
        (!self.con_interrupcion && !self.dormido && !self.ausente)
            .then(|| biblioteca::tiempo::monotonico().saturating_add(500_000_000))
    }

    fn vencer(&mut self) -> Vec<Novedad> {
        self.refrescar_o_anotar()
    }

    fn ordenar(&mut self, puerto: u8, orden: Orden) -> Result<Vec<Novedad>, Fallo> {
        if puerto != 0 {
            return Err(Fallo::nuevo(Causa::Argumento, format!("no existe el puerto {}", puerto)));
        }
        if self.dormido {
            return Err(Fallo::nuevo(Causa::Suspendido, "el puerto está suspendido"));
        }
        match orden {
            Orden::Datos(PapelDatos::Anfitrion) => self.orden(b"SWDF", &[])?,
            Orden::Datos(PapelDatos::Dispositivo) => self.orden(b"SWUF", &[])?,
            Orden::Energia(PapelEnergia::Fuente) => self.orden(b"SWSr", &[])?,
            Orden::Energia(PapelEnergia::Sumidero) => self.orden(b"SWSk", &[])?,
            Orden::Vconn(dar) => {
                // `SWVC` canjea: solo si no está ya como se pide.
                if dar != self.estado.vconn {
                    self.orden(b"SWVC", &[])?;
                }
            }
            Orden::EntrarModo { svid, posicion } => {
                let [a, b] = svid.to_le_bytes();
                self.orden(b"AMEn", &[(posicion & 7) << 5, a, b])?;
            }
            Orden::SalirModo { svid } => {
                let [a, b] = svid.to_le_bytes();
                // Posición 7: todos los modos de ese SVID.
                self.orden(b"AMEx", &[7 << 5, a, b])?;
            }
            Orden::Reiniciar { duro: true } => self.orden(b"HRST", &[])?,
            Orden::Reiniciar { duro: false } => return Err(Fallo::no_soportado("reinicio suave en el TPS6598x")),
            Orden::Renegociar { .. } | Orden::Potencia { .. } => return Err(Fallo::no_soportado("la energía la negocia el TPS6598x con su configuración")),
            Orden::Datos(PapelDatos::Ninguno) | Orden::Energia(PapelEnergia::Ninguno) => {
                return Err(Fallo::nuevo(Causa::Argumento, "papel vacío"));
            }
        }
        Ok(self.refrescar_o_anotar())
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorUsbc>, Fallo> {
    let Contexto { aparato, avisos, diario, .. } = contexto;
    let mut chip = Tps {
        i2c: aparato.i2c()?,
        diario,
        estado: EstadoPuerto::default(),
        con_interrupcion: false,
        ausente: false,
        dormido: false,
        irq_dp: 0,
    };
    let mut modo = [0u8; 4];
    chip.leer(reg::MODE, &mut modo)?;
    if &modo[..3] != b"APP" {
        return Err(Fallo::no_soportado(&format!(
            "TPS6598x en modo «{}»: cargarle su parche de firmware",
            String::from_utf8_lossy(&modo)
        )));
    }
    let version = chip.leer32(reg::VERSION)?;
    chip.diario.anotar(format!("TPS6598x versión {:#010x}", version));
    chip.limpiar_interrupciones()?;
    chip.habilitar_interrupciones()?;
    chip.con_interrupcion = match chip.i2c.vincular_interrupcion(&avisos, AVISO_IRQ) {
        Ok(()) => true,
        Err(f) => {
            chip.diario.avisar(format!("sin interrupción, se consulta: {}", f));
            false
        }
    };
    chip.refrescar()?;
    Ok(Box::new(chip))
}
