//! Keyspan USA-18X, 19, 19QI, 19W, 19QW, 19HS, 28, 28X, 28XA, 28XG, MPR y
//! 49W/WLC/WG. El puerto se maneja con un mensaje que lleva todo su estado, en
//! cinco formatos; las líneas llegan por un punto común a todos los puertos.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::sinc::Mutex;
use comun_periferico::serie::{Chip, Recibido};
use comun_periferico::uart;
use comun_periferico::usb::Usb;
use controlador::familias::periferico::{
    Flujo, InfoSerie, LineasSerie, ModoSerial, Paradas, Paridad,
};
use controlador::{Causa, Fallo, espera};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Formato {
    Usa26,
    Usa28,
    Usa49,
    Usa90,
    Usa67,
}

/// Cómo se calcula el divisor.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Ritmo {
    /// Cuenta hacia atrás, hasta 57600.
    Usa19,
    /// Cuenta hacia atrás sobre 1,8432 MHz.
    Usa28,
    /// Divisor directo.
    Usa19hs,
    /// Con un preescalador que se busca.
    Usa19w,
}

pub struct Modelo {
    producto: u16,
    nombre: &'static str,
    formato: Formato,
    puertos: usize,
    vuelta_entrada: bool,
    vuelta_salida: bool,
    entrada: [u8; 4],
    salida: [u8; 4],
    /// El punto de órdenes de cada puerto; 0, el de control.
    ordenes: [u8; 4],
    estado: u8,
    /// Un solo punto de entrada para todos los puertos, o 0.
    entrada_comun: u8,
    ritmo: Ritmo,
    reloj: u32,
}

const fn modelo(
    producto: u16,
    nombre: &'static str,
    formato: Formato,
    puertos: usize,
    vueltas: (bool, bool),
    puntos: ([u8; 4], [u8; 4], [u8; 4], u8),
    ritmo: Ritmo,
    reloj: u32,
) -> Modelo {
    Modelo {
        producto,
        nombre,
        formato,
        puertos,
        vuelta_entrada: vueltas.0,
        vuelta_salida: vueltas.1,
        entrada: puntos.0,
        salida: puntos.1,
        ordenes: puntos.2,
        estado: puntos.3,
        entrada_comun: 0,
        ritmo,
        reloj,
    }
}

const UNO: [u8; 4] = [0x81, 0, 0, 0];
const UNO_S: [u8; 4] = [0x01, 0, 0, 0];
const DOS: [u8; 4] = [0x81, 0x83, 0, 0];
const DOS_S: [u8; 4] = [0x01, 0x03, 0, 0];
const DOS_O: [u8; 4] = [0x05, 0x06, 0, 0];
const CUATRO: [u8; 4] = [0x81, 0x82, 0x83, 0x84];
const CUATRO_S: [u8; 4] = [0x01, 0x02, 0x03, 0x04];

static MODELOS: [Modelo; 14] = [
    modelo(0x0112, "Keyspan USA-18X", Formato::Usa26, 1, (false, true), (UNO, UNO_S, [0x05; 4], 0x87), Ritmo::Usa19w, 12_000_000),
    modelo(0x0107, "Keyspan USA-19", Formato::Usa28, 1, (true, true), (UNO, UNO_S, [0x03; 4], 0x84), Ritmo::Usa19, 12_000_000),
    modelo(0x010c, "Keyspan USA-19QI", Formato::Usa28, 1, (true, true), (UNO, UNO_S, [0x03; 4], 0x84), Ritmo::Usa28, 1_843_200),
    modelo(0x011c, "Keyspan MPR", Formato::Usa28, 1, (true, true), (UNO, UNO_S, [0x03; 4], 0x84), Ritmo::Usa28, 1_843_200),
    modelo(0x0119, "Keyspan USA-19QW", Formato::Usa26, 1, (false, true), (UNO, UNO_S, [0x05; 4], 0x87), Ritmo::Usa19w, 24_000_000),
    modelo(0x0108, "Keyspan USA-19W", Formato::Usa26, 1, (false, true), (UNO, UNO_S, [0x05; 4], 0x87), Ritmo::Usa19w, 24_000_000),
    modelo(0x0121, "Keyspan USA-19HS", Formato::Usa90, 1, (false, false), (UNO, UNO_S, [0x02; 4], 0x82), Ritmo::Usa19hs, 14_769_231),
    modelo(0x010f, "Keyspan USA-28", Formato::Usa28, 2, (true, true), (DOS, DOS_S, DOS_O, 0x87), Ritmo::Usa28, 1_843_200),
    modelo(0x0110, "Keyspan USA-28X", Formato::Usa26, 2, (false, true), (DOS, DOS_S, DOS_O, 0x87), Ritmo::Usa19w, 12_000_000),
    modelo(0x0115, "Keyspan USA-28XA", Formato::Usa26, 2, (false, true), (DOS, DOS_S, DOS_O, 0x87), Ritmo::Usa19w, 12_000_000),
    modelo(0x0135, "Keyspan USA-28XG", Formato::Usa67, 2, (false, false), ([0x84, 0x88, 0, 0], [0x02, 0x06, 0, 0], [0x01; 4], 0x81), Ritmo::Usa19w, 12_000_000),
    modelo(0x010a, "Keyspan USA-49W", Formato::Usa49, 4, (false, false), (CUATRO, CUATRO_S, [0x07; 4], 0x87), Ritmo::Usa19w, 48_000_000),
    modelo(0x012a, "Keyspan USA-49WLC", Formato::Usa49, 4, (false, false), (CUATRO, CUATRO_S, [0x07; 4], 0x87), Ritmo::Usa19w, 24_000_000),
    Modelo {
        producto: 0x0131,
        nombre: "Keyspan USA-49WG",
        formato: Formato::Usa49,
        puertos: 4,
        vuelta_entrada: false,
        vuelta_salida: false,
        entrada: [0x88; 4],
        salida: [0x01, 0x02, 0x04, 0x06],
        ordenes: [0; 4],
        estado: 0x81,
        entrada_comun: 0x88,
        ritmo: Ritmo::Usa19w,
        reloj: 24_000_000,
    },
];

pub fn modelo_de(producto: u16) -> Option<&'static Modelo> {
    MODELOS.iter().find(|m| m.producto == producto)
}

/// El firmware de un adaptador que todavía no lo tiene.
pub fn firmware_de(producto: u16) -> Option<&'static str> {
    Some(match producto {
        0x0101 => "keyspan/usa28.fw",
        0x0102 => "keyspan/usa28x.fw",
        0x0103 => "keyspan/usa19.fw",
        0x0105 => "keyspan/usa18x.fw",
        0x0106 => "keyspan/usa19w.fw",
        0x0109 => "keyspan/usa49w.fw",
        0x010b => "keyspan/usa19qi.fw",
        0x0113 => "keyspan/usa28xb.fw",
        0x0114 => "keyspan/usa28xa.fw",
        0x0118 => "keyspan/usa19qw.fw",
        0x011a => "keyspan/usa49wlc.fw",
        0x011b => "keyspan/mpr.fw",
        _ => return None,
    })
}

impl Modelo {
    pub fn puertos(&self) -> usize {
        self.puertos
    }

    /// `(entrada, bytes por lectura, salida, punto de estado)` del puerto.
    pub fn puntos(&self, puerto: usize) -> (u8, usize, u8, u8) {
        let largo = if self.entrada_comun != 0 { 512 } else { 64 };
        (self.entrada[puerto], largo, self.salida[puerto], self.estado)
    }

    /// `(prescalador, bajo, alto)` para esa velocidad.
    fn divisor(&self, puerto: usize, baudios: u32) -> Option<(u8, u8, u8)> {
        let b16 = baudios.checked_mul(16).filter(|b| *b != 0)?;
        let partes = |pre: u8, v: u32| (pre, v as u8, (v >> 8) as u8);
        match self.ritmo {
            Ritmo::Usa19 | Ritmo::Usa28 => {
                if self.ritmo == Ritmo::Usa19 && baudios > 57_600 {
                    return None;
                }
                let d = self.reloj / b16;
                // El segundo puerto del USA-28 solo tiene un byte de divisor.
                let maximo = if self.ritmo == Ritmo::Usa28 && puerto == 1 { 0xff } else { 0xffff };
                (1..=maximo).contains(&d).then(|| partes(0, 0u32.wrapping_sub(d)))
            }
            Ritmo::Usa19hs => {
                let d = self.reloj / b16;
                (1..=0xffff).contains(&d).then(|| partes(0, d))
            }
            Ritmo::Usa19w => {
                let mut mejor: Option<(u32, u8, u32)> = None;
                for pre in 8..=0xffu32 {
                    let reloj = self.reloj.wrapping_mul(8) / pre;
                    let d = reloj / b16;
                    if d == 0 || d > 0xffff {
                        continue;
                    }
                    let error = (reloj / d).abs_diff(b16);
                    if mejor.is_none_or(|(e, _, _)| error < e) {
                        mejor = Some((error, pre as u8, d));
                    }
                }
                mejor.map(|(_, pre, d)| partes(pre, d))
            }
        }
    }
}

/// Lo que comparten los puertos de un adaptador: las líneas que van llegando.
#[derive(Default)]
pub struct Compartido {
    lineas: Mutex<[Option<LineasSerie>; 4]>,
}

#[derive(Clone, Copy)]
struct Ajustes {
    baudios: u32,
    lcr: u8,
    cts: bool,
    dtr: bool,
    rts: bool,
    corte: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Momento {
    Cambio,
    Abrir,
    Cerrar,
}

pub struct Keyspan {
    modelo: &'static Modelo,
    puerto: usize,
    compartido: Arc<Compartido>,
    ajustes: Mutex<Ajustes>,
}

impl Keyspan {
    pub fn nuevo(modelo: &'static Modelo, puerto: usize, compartido: Arc<Compartido>) -> Keyspan {
        let ajustes = Ajustes { baudios: 9600, lcr: 3, cts: false, dtr: false, rts: false, corte: false };
        Keyspan { modelo, puerto, compartido, ajustes: Mutex::new(ajustes) }
    }

    fn mensaje(&self, a: &Ajustes, momento: Momento) -> Result<Vec<u8>, Fallo> {
        let (pre, bajo, alto) = self
            .modelo
            .divisor(self.puerto, a.baudios)
            .ok_or_else(|| Fallo::nuevo(Causa::Argumento, "el Keyspan no genera esa velocidad"))?;
        let abrir = momento == Momento::Abrir;
        let cerrar = momento == Momento::Cerrar;
        let cambio = momento == Momento::Cambio;
        let (cts, dtr, rts) = (u8::from(a.cts), u8::from(a.dtr), u8::from(a.rts));
        let enviar = u8::from(abrir || (cambio && !a.corte));
        let cortar = u8::from(cambio && a.corte);
        let parar = u8::from(cerrar);
        let toggle = if abrir { 0xff } else { 0 };
        // txOn, txOff, txFlush, txBreak, rxOn, rxOff, rxFlush, rxForward,
        // returnStatus, resetDataToggle.
        let cola = [enviar, parar, 0, cortar, u8::from(abrir), parar, u8::from(!cambio), 0, 0, toggle];
        let p = self.puerto as u8;
        let mut m = Vec::with_capacity(34);
        match self.modelo.formato {
            Formato::Usa26 => {
                m.extend_from_slice(&[0xff, bajo, alto, 0, 0, 0xff, a.lcr, 0xff, cts, 0, 17, 19]);
                m.extend_from_slice(&[0xff, rts, 0xff, dtr, 0xff, pre, 16, 0, 0, 0]);
                m.extend_from_slice(&cola);
            }
            Formato::Usa67 => {
                m.extend_from_slice(&[p, 0xff, bajo, alto, 0, 0xff, a.lcr, 0xff, cts, 0, 17, 19]);
                m.extend_from_slice(&[0xff, rts, 0xff, dtr, 0xff, pre, 16, 0, 0, 0]);
                m.extend_from_slice(&cola);
            }
            Formato::Usa28 => {
                m.extend_from_slice(&[1, bajo, alto, 0, cts, 0, rts, dtr, 16, 10, 45, 17, 19]);
                // Este lleva además txForceXoff antes del corte.
                m.extend_from_slice(&cola[..3]);
                m.push(0);
                m.extend_from_slice(&cola[3..]);
            }
            Formato::Usa49 => {
                m.extend_from_slice(&[p, 0xff, bajo, alto, pre, 0, 0, 0xff, a.lcr, 0xff, cts, 0, 17, 19]);
                m.extend_from_slice(&[0xff, rts, 0xff, dtr, 16, 0, 0, 0]);
                m.extend_from_slice(&cola);
                m.extend_from_slice(&[u8::from(abrir), parar]);
            }
            Formato::Usa90 => {
                // Por encima de 57600 pasa a mover los datos por DMA.
                let modo = if a.baudios > 57_600 { 2 } else { 0 };
                let flujo = if a.cts { 0x04 } else { 0 };
                let corte = u8::from(!cerrar && a.corte);
                m.extend_from_slice(&[1, bajo, alto, 1, a.lcr, 1, modo, 1, modo, 1, flujo, 1, 0, 0, 0, 17, 19, 0, 0]);
                m.extend_from_slice(&[1, rts, 1, dtr, 16, 16, 0]);
                m.extend_from_slice(&[u8::from(!cerrar), 0, corte, 0, u8::from(abrir), 0, 0, 0]);
            }
        }
        Ok(m)
    }

    fn mandar(&self, usb: &Usb, a: &Ajustes, momento: Momento) -> Result<(), Fallo> {
        let m = self.mensaje(a, momento)?;
        match self.modelo.ordenes[self.puerto] {
            0 => usb.control_salida(0x40, 0, 0, 0, &m),
            punto => usb.aparato().escribir(punto, &m, 1000).map_err(|f| f.en("mandar el estado del puerto al Keyspan")),
        }
    }

    /// Cambia los ajustes y los manda; si el envío falla, quedan como estaban.
    fn cambiar(&self, usb: &Usb, momento: Momento, cambio: impl FnOnce(&mut Ajustes)) -> Result<(), Fallo> {
        let mut a = self.ajustes.tomar();
        let mut nuevo = *a;
        cambio(&mut nuevo);
        self.mandar(usb, &nuevo, momento)?;
        *a = nuevo;
        Ok(())
    }

    /// Datos con su byte de estado: uno al principio, o uno delante de cada byte.
    fn con_estado(paquete: &[u8], recibido: &mut Recibido, datos: &mut Vec<u8>) {
        let Some((&primero, resto)) = paquete.split_first() else { return };
        if primero & 0x80 == 0 {
            anotar(primero, recibido);
            datos.extend_from_slice(resto);
        } else {
            for par in paquete.chunks_exact(2) {
                anotar(par[0], recibido);
                datos.push(par[1]);
            }
        }
    }
}

/// Los errores, con los bits de Keyspan.
fn anotar(estado: u8, recibido: &mut Recibido) {
    let e = &mut recibido.errores;
    e.desborde = e.desborde.saturating_add(u64::from(estado & 0x02 != 0));
    e.paridad = e.paridad.saturating_add(u64::from(estado & 0x04 != 0));
    e.trama = e.trama.saturating_add(u64::from(estado & 0x08 != 0));
    e.cortes = e.cortes.saturating_add(u64::from(estado & 0x10 != 0));
}

impl Chip for Keyspan {
    fn info(&self) -> InfoSerie {
        InfoSerie {
            chip: String::from(self.modelo.nombre),
            baudios_minimos: 50,
            baudios_maximos: match self.modelo.ritmo {
                Ritmo::Usa19 => 57_600,
                Ritmo::Usa28 => 115_200,
                _ => 921_600,
            },
            rs485: false,
            modos_bits: false,
            eeprom: false,
            pines: 0,
        }
    }

    fn abrir(&self, usb: &Usb) -> Result<(), Fallo> {
        self.compartido.lineas.tomar()[self.puerto] = None;
        self.cambiar(usb, Momento::Abrir, |a| {
            (a.dtr, a.rts, a.corte) = (true, true, false);
        })
    }

    fn cerrar(&self, usb: &Usb) {
        let _ = self.cambiar(usb, Momento::Cerrar, |a| (a.dtr, a.rts) = (false, false));
        espera::pausa_ms(100);
    }

    fn fijar_modo(&self, usb: &Usb, modo: &ModoSerial) -> Result<ModoSerial, Fallo> {
        if !matches!(modo.flujo, Flujo::Ninguno | Flujo::RtsCts) {
            return Err(Fallo::no_soportado("ese control de flujo en el Keyspan"));
        }
        // El formato 28 no programa la trama: siempre 8N1.
        if self.modelo.formato == Formato::Usa28
            && (modo.bits != 8 || modo.paridad != Paridad::Ninguna || modo.paradas != Paradas::Una)
        {
            return Err(Fallo::no_soportado("otra trama que 8N1 en este Keyspan"));
        }
        let lcr = uart::formato(modo)?;
        self.cambiar(usb, Momento::Cambio, |a| {
            (a.baudios, a.lcr, a.cts) = (modo.baudios, lcr, modo.flujo == Flujo::RtsCts);
        })?;
        Ok(*modo)
    }

    fn dtr_rts(&self, usb: &Usb, dtr: bool, rts: bool) -> Result<(), Fallo> {
        self.cambiar(usb, Momento::Cambio, |a| (a.dtr, a.rts) = (dtr, rts))
    }

    fn corte(&self, usb: &Usb, activo: bool) -> Result<(), Fallo> {
        self.cambiar(usb, Momento::Cambio, |a| a.corte = activo)
    }

    fn lineas(&self, _usb: &Usb, _recibido: &Recibido) -> Result<LineasSerie, Fallo> {
        self.compartido.lineas.tomar()[self.puerto]
            .ok_or_else(|| Fallo::nuevo(Causa::Lleno, "el Keyspan todavía no avisó cómo están las líneas"))
    }

    /// El estado de un puerto, que puede no ser este.
    fn estado(&self, paquete: &[u8], _recibido: &mut Recibido) {
        let b = |i: usize| paquete.get(i).is_some_and(|v| *v != 0);
        let puerto = usize::from(paquete.first().copied().unwrap_or(0xff));
        let (puerto, lineas) = match self.modelo.formato {
            Formato::Usa26 if paquete.len() == 9 => (puerto, LineasSerie { cts: b(1), cd: b(2), dsr: b(3), ri: b(4) }),
            Formato::Usa28 if paquete.len() == 12 => (puerto, LineasSerie { cts: b(1), dsr: b(2), cd: b(3), ri: b(4) }),
            Formato::Usa49 if paquete.len() == 11 => (puerto, LineasSerie { cts: b(1), cd: b(2), dsr: b(3), ri: b(4) }),
            Formato::Usa90 if paquete.len() >= 14 => (0, LineasSerie { cts: b(1), cd: b(2), dsr: b(3), ri: b(4) }),
            // Este no avisa DSR ni RI.
            Formato::Usa67 if paquete.len() == 8 => (puerto, LineasSerie { cts: b(1), cd: b(2), dsr: false, ri: false }),
            _ => return,
        };
        if puerto < self.modelo.puertos {
            self.compartido.lineas.tomar()[puerto] = Some(lineas);
        }
    }

    fn datos(&self, paquete: &mut Vec<u8>, recibido: &mut Recibido) {
        let crudo = match self.modelo.formato {
            Formato::Usa28 => true,
            Formato::Usa90 => self.ajustes.tomar().baudios > 57_600,
            _ => false,
        };
        if crudo {
            return;
        }
        let mut datos = Vec::with_capacity(paquete.len());
        match self.modelo.formato {
            // El 49 sin errores salta el primer byte sin mirarlo.
            Formato::Usa49 if paquete.first().is_some_and(|b| b & 0x80 == 0) => datos.extend_from_slice(&paquete[1..]),
            _ => Keyspan::con_estado(paquete, recibido, &mut datos),
        }
        *paquete = datos;
    }

    /// El 49WG manda trozos `[puerto, largo, estado y datos]` de todos.
    fn repartir(&self, paquete: &mut Vec<u8>, recibido: &mut Recibido) -> Vec<(usize, Vec<u8>)> {
        if self.modelo.entrada_comun == 0 {
            self.datos(paquete, recibido);
            return Vec::new();
        }
        let todo = core::mem::take(paquete);
        let mut ajenos = Vec::new();
        let mut resto = todo.as_slice();
        while let [puerto, largo, cuerpo @ ..] = resto {
            let (puerto, largo) = (usize::from(*puerto), usize::from(*largo));
            if puerto >= self.modelo.puertos || largo == 0 || cuerpo.is_empty() {
                break;
            }
            // Con errores, `largo` cuenta los pares; sin ellos, el estado y los datos.
            let n = largo.min(cuerpo.len());
            let (trozo, sigue) = cuerpo.split_at(n);
            resto = sigue;
            let mut datos = Vec::with_capacity(n);
            Keyspan::con_estado(trozo, recibido, &mut datos);
            if puerto == self.puerto {
                paquete.extend_from_slice(&datos);
            } else {
                ajenos.push((puerto, datos));
            }
        }
        ajenos
    }

    fn enmarcar(&self, datos: &[u8]) -> Option<Vec<u8>> {
        if self.modelo.formato == Formato::Usa90 {
            return None;
        }
        // Cada paquete empieza con un byte en cero.
        let mut marco = Vec::with_capacity(datos.len() + datos.len() / 63 + 1);
        for trozo in datos.chunks(63) {
            marco.push(0);
            marco.extend_from_slice(trozo);
        }
        Some(marco)
    }

    fn largo_de_escritura(&self) -> usize {
        64
    }

    fn alternos(&self) -> (Option<u8>, Option<u8>) {
        let m = self.modelo;
        (
            m.vuelta_entrada.then(|| m.entrada[self.puerto] + 1),
            m.vuelta_salida.then(|| m.salida[self.puerto] + 1),
        )
    }
}
