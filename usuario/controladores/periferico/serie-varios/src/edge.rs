//! Inside Out Networks Edgeport (y los EPiC de NCR y Axiohm). Todo pasa por un
//! par de puntos bulk: órdenes, datos y avisos de todos los puertos, cada uno
//! con su encabezado. Por el punto de interrupción llega cuánto más cabe en cada
//! puerto.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::sinc::Mutex;
use comun_periferico::serie::{Chip, Recibido};
use comun_periferico::uart;
use comun_periferico::usb::Usb;
use controlador::familias::periferico::{Flujo, InfoSerie, LineasSerie, ModoSerial, Paradas, Paridad};
use controlador::firmware::Firmware;
use controlador::modulo::Diario;
use controlador::{Causa, Fallo, espera};

use crate::ezusb;

pub const ION: u16 = 0x1608;

const ORDEN: u8 = 0x80;
/// Código de "orden extendida" ya puesto en su lugar del encabezado.
const EXTENDIDA: u8 = 0x09 << 3;
const ABRIR: u8 = 0x00;
const CERRAR: u8 = 0x01;
const ESPERAR_SALIDA: u8 = 0x02;
const FLUJO_DE_ENTRADA: u8 = 0x03;
const FLUJO_DE_SALIDA: u8 = 0x04;
const LETRA_XON: u8 = 0x05;
const LETRA_XOFF: u8 = 0x06;
const PONER_CORTE: u8 = 0x08;
const QUITAR_CORTE: u8 = 0x09;
const LCR: u8 = 3;
const MCR: u8 = 4;
const DLL: u8 = 8;
const DLM: u8 = 9;
const MCR_INTERRUPCIONES: u8 = 0x08;
const ESTADO_LSR: u8 = 0x00;
const ESTADO_MSR: u8 = 0x01;
const ESTADO_LSR_CON_DATO: u8 = 0x08;
const ESTADO_ABIERTO: u8 = 0x0a;
/// Qué órdenes admite un EPiC.
const PUEDE_ESPERAR: u32 = 0x0004;
const PUEDE_CORTE: u32 = 0x0080;
const PUEDE_TODO: u32 = 0x3fff;
const MAX_PUERTOS: usize = 8;
/// Datos por transferencia: 512 menos el encabezado.
const DATOS: u16 = 510;
const PLAZO_MS: u32 = 1_000;
/// Vueltas de unos 50 ms esperando que abra.
const PASOS_ABRIR: usize = 100;

const RITMOS: [(u32, u16); 19] = [
    (50, 4608),
    (75, 3072),
    (110, 2095),
    (134, 1713),
    (150, 1536),
    (300, 768),
    (600, 384),
    (1200, 192),
    (1800, 128),
    (2400, 96),
    (4800, 48),
    (7200, 32),
    (9600, 24),
    (14400, 16),
    (19200, 12),
    (38400, 6),
    (57600, 4),
    (115_200, 2),
    (230_400, 1),
];

/// Cuántos puertos tiene cada modelo de Inside Out Networks.
pub fn puertos_de(producto: u16) -> Option<usize> {
    // El bit 0x20 marca los que tienen un 80251.
    Some(match producto & !0x20 {
        0x0005 | 0x0007 | 0x000c | 0x000d | 0x0010 => 2,
        0x0001 | 0x0003 | 0x0004 | 0x0006 | 0x000e | 0x0011 | 0x0013 | 0x0019 | 0x001a | 0x0801 | 0x1403 => 4,
        0x0002 | 0x0008 | 0x000f | 0x0012 | 0x0014 | 0x0018 => 8,
        _ => return None,
    })
}

/// Lo que dice de sí un EPiC: cuántos puertos y qué órdenes admite.
pub fn epic(usb: &Usb) -> Result<(usize, u32), Fallo> {
    let mut d = [0u8; 24];
    if usb.control_entrada(0xc0, 1, 0, 0, &mut d)? != d.len() {
        return Err(Fallo::protocolo("el EPiC no dio su descriptor"));
    }
    Ok((usize::from(d[3]), u32::from_le_bytes([d[16], d[17], d[18], d[19]])))
}

/// Sube el programa a la memoria del Edgeport. Sin archivo, sigue con el de su
/// memoria fija.
pub fn preparar(
    usb: &Usb,
    producto: u16,
    firmware: &Firmware,
    diario: &mut Diario,
) -> Result<(), Fallo> {
    let nombre = if producto & 0x20 != 0 { "edgeport/down2.fw" } else { "edgeport/down.fw" };
    let imagen = match firmware.leer(nombre) {
        Ok(i) => i,
        Err(f) => {
            diario.anotar(alloc::format!("sigue con su programa de fábrica: {}", f));
            return Ok(());
        }
    };
    // El primer registro es la versión.
    for (direccion, datos) in ezusb::registros(&imagen)?.into_iter().skip(1) {
        let mut en = direccion;
        for trozo in datos.chunks(64) {
            usb.control_salida(0x40, 4, en as u16, (en >> 16) as u16, trozo)
                .map_err(|f| f.en("subir el programa del Edgeport"))?;
            en = en.wrapping_add(trozo.len() as u32);
        }
    }
    usb.control_salida(0x40, 7, 0x4000, 0x0001, &[]).map_err(|f| f.en("arrancar el programa del Edgeport"))
}

#[derive(Default)]
struct PuertoEdge {
    respondio: bool,
    creditos: u16,
    maximo: u16,
    lineas: Option<u8>,
    errores: u8,
    /// Datos suyos que todavía no se entregaron.
    pendiente: Vec<u8>,
}

#[derive(Default)]
struct Estado {
    puertos: [PuertoEdge; MAX_PUERTOS],
    /// El encabezado que se está juntando.
    cabeza: Vec<u8>,
    /// De quién son los datos que siguen y cuántos faltan.
    faltan: (usize, usize),
}

impl Estado {
    /// Lo que llega: los encabezados y los datos pueden venir partidos.
    fn recibir(&mut self, mut resto: &[u8]) {
        loop {
            if self.faltan.1 > 0 {
                if resto.is_empty() {
                    return;
                }
                let n = self.faltan.1.min(resto.len());
                let (datos, sigue) = resto.split_at(n);
                self.puertos[self.faltan.0].pendiente.extend_from_slice(datos);
                self.faltan.1 -= n;
                resto = sigue;
                continue;
            }
            let completa = match *self.cabeza.as_slice() {
                [a, _] => a & ORDEN == 0 || (a & 0x78) >> 3 < 8,
                [_, _, _] => true,
                _ => false,
            };
            if !completa {
                let Some((&b, sigue)) = resto.split_first() else { return };
                self.cabeza.push(b);
                resto = sigue;
                continue;
            }
            let (a, b, c) = (self.cabeza[0], self.cabeza[1], self.cabeza.get(2).copied().unwrap_or(0));
            self.cabeza.clear();
            let puerto = usize::from(a & 0x07);
            if a & ORDEN == 0 {
                self.faltan = (puerto, usize::from(a & 0x78) << 5 | usize::from(b));
                continue;
            }
            let p = &mut self.puertos[puerto];
            match (a & 0x78) >> 3 {
                ESTADO_LSR => p.errores |= b,
                ESTADO_MSR => p.lineas = Some(b & 0xf0),
                ESTADO_LSR_CON_DATO => {
                    p.errores |= b;
                    p.pendiente.push(c);
                }
                ESTADO_ABIERTO => {
                    p.lineas = Some(b & 0xf0);
                    p.maximo = (u16::from(c) + 1).saturating_mul(64);
                    p.creditos = p.maximo;
                    p.respondio = true;
                }
                _ => {}
            }
        }
    }
}

/// Lo que comparten los puertos de un Edgeport.
pub struct Compartido {
    entrada: u8,
    salida: u8,
    puede: u32,
    estado: Mutex<Estado>,
}

impl Compartido {
    pub fn nuevo(entrada: u8, salida: u8, puede: Option<u32>) -> Compartido {
        Compartido { entrada, salida, puede: puede.unwrap_or(PUEDE_TODO), estado: Mutex::new(Estado::default()) }
    }
}

pub struct Edge {
    puerto: usize,
    comun: Arc<Compartido>,
}

impl Edge {
    pub fn nuevo(puerto: usize, comun: Arc<Compartido>) -> Edge {
        Edge { puerto: puerto.min(MAX_PUERTOS - 1), comun }
    }

    fn mandar(&self, usb: &Usb, datos: &[u8]) -> Result<(), Fallo> {
        usb.aparato().escribir(self.comun.salida, datos, PLAZO_MS).map_err(|f| f.en("mandar una orden al Edgeport"))
    }

    fn extendida(&self, usb: &Usb, orden: u8, parametro: u8) -> Result<(), Fallo> {
        self.mandar(usb, &[ORDEN | EXTENDIDA | self.puerto as u8, orden, parametro])
    }

    /// El encabezado de una escritura en un registro de su UART.
    fn registro(&self, registro: u8) -> u8 {
        ORDEN | (registro & 0x07) << 3 | self.puerto as u8
    }

    fn pasar(&self, p: &mut PuertoEdge, recibido: &mut Recibido) {
        uart::anotar(core::mem::take(&mut p.errores), recibido);
        if let Some(msr) = p.lineas {
            recibido.lineas = Some(uart::lineas(msr));
        }
    }
}

impl Chip for Edge {
    fn info(&self) -> InfoSerie {
        InfoSerie {
            chip: String::from("Edgeport"),
            baudios_minimos: 50,
            baudios_maximos: 230_400,
            rs485: false,
            modos_bits: false,
            eeprom: false,
            pines: 0,
        }
    }

    /// La respuesta a la apertura llega por el punto de datos: si ningún otro
    /// puerto lo está leyendo, se lee aquí.
    fn abrir(&self, usb: &Usb) -> Result<(), Fallo> {
        self.comun.estado.tomar().puertos[self.puerto] = PuertoEdge::default();
        self.extendida(usb, ABRIR, 0)?;
        let mut b = [0u8; 64];
        for _ in 0..PASOS_ABRIR {
            if self.comun.estado.tomar().puertos[self.puerto].respondio {
                return Ok(());
            }
            let leido = usb.aparato().leer(self.comun.entrada, &mut b, 50);
            match leido {
                Ok(n) => self.comun.estado.tomar().recibir(b.get(..n).unwrap_or_default()),
                Err(f) if f.causa == Causa::Ausente => return Err(f),
                Err(_) => espera::pausa_ms(2),
            }
        }
        Err(Fallo::plazo("que el Edgeport abra el puerto"))
    }

    fn cerrar(&self, usb: &Usb) {
        if self.comun.puede & PUEDE_ESPERAR != 0 {
            let _ = self.extendida(usb, ESPERAR_SALIDA, 0);
        }
        let _ = self.extendida(usb, CERRAR, 0);
    }

    fn fijar_modo(&self, usb: &Usb, modo: &ModoSerial) -> Result<ModoSerial, Fallo> {
        if modo.flujo == Flujo::DtrDsr {
            return Err(Fallo::no_soportado("control de flujo DTR/DSR en el Edgeport"));
        }
        let divisor = RITMOS.iter().find(|(b, _)| *b == modo.baudios).map(|(_, d)| *d).or_else(|| {
            (51..230_400).contains(&modo.baudios).then(|| ((230_400 + modo.baudios / 2) / modo.baudios) as u16)
        });
        let Some(divisor) = divisor else {
            return Err(Fallo::nuevo(Causa::Argumento, "el Edgeport genera de 50 a 230400 baudios"));
        };
        if modo.flujo == Flujo::XonXoff {
            self.extendida(usb, LETRA_XON, 0x11)?;
            self.extendida(usb, LETRA_XOFF, 0x13)?;
        }
        let (entrada, salida) = match modo.flujo {
            Flujo::RtsCts => (0x01, 0x01),
            Flujo::XonXoff => (0x08, 0x08),
            _ => (0, 0),
        };
        self.extendida(usb, FLUJO_DE_ENTRADA, entrada)?;
        self.extendida(usb, FLUJO_DE_SALIDA, salida)?;
        let mut lcr = modo.bits.saturating_sub(5) & 0x03;
        lcr |= match modo.paridad {
            Paridad::Ninguna => 0x00,
            Paridad::Impar => 0x08,
            Paridad::Par => 0x18,
            Paridad::Marca => 0x28,
            Paridad::Espacio => 0x38,
        };
        if modo.paradas != Paradas::Una {
            lcr |= 0x04;
        }
        let [bajo, alto] = divisor.to_le_bytes();
        self.mandar(
            usb,
            &[
                self.registro(LCR),
                uart::LCR_DLAB,
                self.registro(DLL),
                bajo,
                self.registro(DLM),
                alto,
                self.registro(LCR),
                lcr,
            ],
        )?;
        Ok(*modo)
    }

    fn dtr_rts(&self, usb: &Usb, dtr: bool, rts: bool) -> Result<(), Fallo> {
        let mcr = MCR_INTERRUPCIONES | if dtr { uart::MCR_DTR } else { 0 } | if rts { uart::MCR_RTS } else { 0 };
        self.mandar(usb, &[self.registro(MCR), mcr])
    }

    fn corte(&self, usb: &Usb, activo: bool) -> Result<(), Fallo> {
        if self.comun.puede & PUEDE_CORTE == 0 {
            return Err(Fallo::no_soportado("mandar un corte con este EPiC"));
        }
        self.extendida(usb, if activo { PONER_CORTE } else { QUITAR_CORTE }, 0)
    }

    fn lineas(&self, _usb: &Usb, _recibido: &Recibido) -> Result<LineasSerie, Fallo> {
        let msr = self.comun.estado.tomar().puertos[self.puerto].lineas;
        msr.map(uart::lineas).ok_or_else(|| Fallo::nuevo(Causa::Lleno, "el Edgeport todavía no avisó cómo están las líneas"))
    }

    fn transmisor_vacio(&self, _usb: &Usb, _recibido: &Recibido) -> Result<Option<bool>, Fallo> {
        let e = self.comun.estado.tomar();
        let p = &e.puertos[self.puerto];
        Ok(Some(p.creditos >= p.maximo))
    }

    fn repartir(&self, paquete: &mut Vec<u8>, recibido: &mut Recibido) -> Vec<(usize, Vec<u8>)> {
        let mut e = self.comun.estado.tomar();
        e.recibir(paquete);
        paquete.clear();
        let mut ajenos = Vec::new();
        for (i, p) in e.puertos.iter_mut().enumerate() {
            if i == self.puerto {
                paquete.append(&mut p.pendiente);
            } else if !p.pendiente.is_empty() {
                ajenos.push((i, core::mem::take(&mut p.pendiente)));
            }
        }
        self.pasar(&mut e.puertos[self.puerto], recibido);
        ajenos
    }

    /// Cuánto hay por leer y, por puerto, cuánto más cabe.
    fn estado(&self, paquete: &[u8], recibido: &mut Recibido) {
        let mut e = self.comun.estado.tomar();
        for (p, c) in e.puertos.iter_mut().zip(paquete.get(2..).unwrap_or_default().chunks_exact(2)) {
            p.creditos = p.creditos.saturating_add(u16::from_le_bytes([c[0], c[1]])).min(p.maximo);
        }
        self.pasar(&mut e.puertos[self.puerto], recibido);
    }

    fn sitio(&self, _usb: &Usb) -> Result<Option<usize>, Fallo> {
        let e = self.comun.estado.tomar();
        let p = &e.puertos[self.puerto];
        let umbral = (p.maximo / 4).max(64);
        Ok(Some(usize::from(if p.creditos >= umbral { p.creditos.min(DATOS) } else { 0 })))
    }

    fn enmarcar_trozo(&self, trozo: &[u8]) -> Option<Vec<u8>> {
        let n = trozo.len();
        let mut e = self.comun.estado.tomar();
        let p = &mut e.puertos[self.puerto];
        p.creditos = p.creditos.saturating_sub(n as u16);
        let mut m = Vec::with_capacity(n + 2);
        m.extend_from_slice(&[self.puerto as u8 | ((n >> 5) & 0x78) as u8, n as u8]);
        m.extend_from_slice(trozo);
        Some(m)
    }

    fn largo_de_escritura(&self) -> usize {
        usize::from(DATOS) + 2
    }
}
