//! Digi AccelePort USB-2 y USB-4. Cada puerto tiene su par de puntos; las
//! órdenes y los avisos de todos van por un par aparte. El tercero del USB-2 es
//! su puerto paralelo, que se maneja como los otros.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::sinc::Mutex;
use comun_periferico::serie::{Chip, Recibido};
use comun_periferico::usb::Usb;
use controlador::familias::periferico::{Flujo, InfoSerie, LineasSerie, ModoSerial, Paradas, Paridad};
use controlador::{Causa, Fallo};

const PONER_VELOCIDAD: u8 = 0;
const PONER_LARGO: u8 = 1;
const PONER_PARIDAD: u8 = 2;
const PONER_PARADAS: u8 = 3;
const FLUJO_DE_ENTRADA: u8 = 4;
const FLUJO_DE_SALIDA: u8 = 5;
const PONER_DTR: u8 = 6;
const PONER_RTS: u8 = 7;
const LEER_SENALES: u8 = 8;
const VACIAR: u8 = 9;
const RECIBIR: u8 = 10;
const CORTE: u8 = 11;
const ENVIAR: u8 = 18;
const RECIBIDO: u8 = 19;
const PLAZO_MS: u32 = 1_000;
const MAX_PUERTOS: usize = 4;
/// Datos por transferencia: un paquete de 64 menos el encabezado.
const DATOS: usize = 62;

const RITMOS: [u32; 23] = [
    50, 75, 110, 150, 200, 300, 600, 1200, 1800, 2400, 4800, 7200, 9600, 14400, 19200, 28800, 38400, 57600, 76800,
    115_200, 153_600, 230_400, 460_800,
];

/// El punto de las órdenes y las señales que avisó cada puerto.
pub struct Compartido {
    ordenes: u8,
    lineas: Mutex<[Option<u8>; MAX_PUERTOS]>,
}

impl Compartido {
    pub fn nuevo(ordenes: u8) -> Compartido {
        Compartido { ordenes, lineas: Mutex::new([None; MAX_PUERTOS]) }
    }
}

pub struct Digi {
    puerto: usize,
    /// Su punto de salida de datos, por donde va también el corte.
    salida: u8,
    paralelo: bool,
    comun: Arc<Compartido>,
}

impl Digi {
    pub fn nuevo(puerto: usize, salida: u8, paralelo: bool, comun: Arc<Compartido>) -> Digi {
        Digi { puerto: puerto.min(MAX_PUERTOS - 1), salida, paralelo, comun }
    }

    /// Órdenes de 4 bytes: cuál, para qué puerto, su valor y un cero.
    fn ordenar(&self, usb: &Usb, ordenes: &[(u8, u8)]) -> Result<(), Fallo> {
        let mut datos = Vec::with_capacity(ordenes.len() * 4);
        for &(orden, valor) in ordenes {
            datos.extend_from_slice(&[orden, self.puerto as u8, valor, 0]);
        }
        usb.aparato().escribir(self.comun.ordenes, &datos, PLAZO_MS).map_err(|f| f.en("mandar órdenes al Digi"))
    }
}

impl Chip for Digi {
    fn info(&self) -> InfoSerie {
        InfoSerie {
            chip: String::from(if self.paralelo { "Digi AccelePort, puerto paralelo" } else { "Digi AccelePort" }),
            baudios_minimos: 50,
            baudios_maximos: 460_800,
            rs485: false,
            modos_bits: false,
            eeprom: false,
            pines: 0,
        }
    }

    fn abrir(&self, usb: &Usb) -> Result<(), Fallo> {
        self.ordenar(usb, &[(LEER_SENALES, 1), (VACIAR, 3), (RECIBIR, 1)])
    }

    fn cerrar(&self, usb: &Usb) {
        let _ = self.ordenar(usb, &[(FLUJO_DE_ENTRADA, 0), (FLUJO_DE_SALIDA, 0), (LEER_SENALES, 0), (RECIBIR, 0), (VACIAR, 3)]);
    }

    fn fijar_modo(&self, usb: &Usb, modo: &ModoSerial) -> Result<ModoSerial, Fallo> {
        let Some(ritmo) = RITMOS.iter().position(|b| *b == modo.baudios) else {
            return Err(Fallo::nuevo(Causa::Argumento, "el Digi solo genera los ritmos normales de 50 a 460800"));
        };
        if modo.paradas == Paradas::UnaYMedia || modo.flujo == Flujo::DtrDsr {
            return Err(Fallo::no_soportado("ese formato en el Digi"));
        }
        let paridad = match modo.paridad {
            Paridad::Ninguna => 0,
            Paridad::Impar => 1,
            Paridad::Par => 2,
            Paridad::Marca => 3,
            Paridad::Espacio => 4,
        };
        let (entrada, salida) = match modo.flujo {
            Flujo::XonXoff => (1, 1),
            Flujo::RtsCts => (2, 2),
            _ => (0, 0),
        };
        self.ordenar(
            usb,
            &[
                (PONER_VELOCIDAD, ritmo as u8),
                (PONER_PARIDAD, paridad),
                (PONER_LARGO, modo.bits.saturating_sub(5)),
                (PONER_PARADAS, u8::from(modo.paradas == Paradas::Dos)),
                (FLUJO_DE_ENTRADA, entrada),
                (FLUJO_DE_SALIDA, salida),
            ],
        )?;
        Ok(*modo)
    }

    fn dtr_rts(&self, usb: &Usb, dtr: bool, rts: bool) -> Result<(), Fallo> {
        self.ordenar(usb, &[(PONER_DTR, u8::from(dtr)), (PONER_RTS, u8::from(rts))])
    }

    fn corte(&self, usb: &Usb, activo: bool) -> Result<(), Fallo> {
        usb.aparato().escribir(self.salida, &[CORTE, 2, u8::from(activo), 0], PLAZO_MS)
    }

    fn lineas(&self, _usb: &Usb, _recibido: &Recibido) -> Result<LineasSerie, Fallo> {
        let v = self.comun.lineas.tomar()[self.puerto]
            .ok_or_else(|| Fallo::nuevo(Causa::Lleno, "el Digi todavía no avisó cómo están las líneas"))?;
        Ok(LineasSerie { cts: v & 16 != 0, dsr: v & 32 != 0, ri: v & 64 != 0, cd: v & 128 != 0 })
    }

    /// Cada transferencia es un marco: cuál, su largo, el estado y los datos.
    fn datos(&self, paquete: &mut Vec<u8>, recibido: &mut Recibido) {
        match paquete.as_slice() {
            &[RECIBIDO, largo, estado, ..] if usize::from(largo) + 2 == paquete.len() => {
                let e = &mut recibido.errores;
                e.desborde = e.desborde.saturating_add(u64::from(estado & 4 != 0));
                e.paridad = e.paridad.saturating_add(u64::from(estado & 8 != 0));
                e.trama = e.trama.saturating_add(u64::from(estado & 16 != 0));
                e.cortes = e.cortes.saturating_add(u64::from(estado & 32 != 0));
                paquete.drain(..3);
            }
            _ => paquete.clear(),
        }
    }

    /// Los avisos: grupos de cuál, puerto, resultado y valor.
    fn estado(&self, paquete: &[u8], recibido: &mut Recibido) {
        let mut lineas = self.comun.lineas.tomar();
        for aviso in paquete.chunks_exact(4) {
            if aviso[0] == LEER_SENALES
                && aviso[2] == 0
                && let Some(l) = lineas.get_mut(usize::from(aviso[1]))
            {
                *l = Some(aviso[3]);
            }
        }
        if let Some(v) = lineas[self.puerto] {
            recibido.lineas = Some(LineasSerie { cts: v & 16 != 0, dsr: v & 32 != 0, ri: v & 64 != 0, cd: v & 128 != 0 });
        }
    }

    fn sitio(&self, _usb: &Usb) -> Result<Option<usize>, Fallo> {
        Ok(Some(DATOS))
    }

    fn enmarcar_trozo(&self, trozo: &[u8]) -> Option<Vec<u8>> {
        let mut m = Vec::with_capacity(trozo.len() + 2);
        m.extend_from_slice(&[ENVIAR, trozo.len() as u8]);
        m.extend_from_slice(trozo);
        Some(m)
    }

    fn largo_de_escritura(&self) -> usize {
        DATOS + 2
    }
}
