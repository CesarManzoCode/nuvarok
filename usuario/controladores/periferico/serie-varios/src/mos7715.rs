//! El puerto paralelo del MosChip MCS7715. Manda en modo compatible (el chip
//! hace el apretón de manos y los datos van por su FIFO), muestra las líneas de
//! estado y reinicia la impresora. No lee de vuelta.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use comun_periferico::usb::Usb;
use controlador::familias::periferico::{
    CambioPeriferico, ControladorPeriferico, EstadoParalelo, Funcion, InfoParalelo, ModoParalelo, PuertoParalelo,
};
use controlador::familias::{Comun, Reanudacion};
use controlador::{Causa, Fallo, espera};

const ESCRIBIR: u8 = 0x0e;
const LEER: u8 = 0x0d;
/// Los registros del puerto paralelo llevan esto en el valor.
const PARALELO: u16 = 0x0100;
const ESTADO: u16 = 0x01;
const CONTROL: u16 = 0x02;
const EXTENDIDO: u16 = 0x0a;
/// El registro del aparato que reinicia el puerto.
const REINICIO: u16 = 0x04;
const CONTROL_REPOSO: u8 = 0x0c;
const CONTROL_INIT: u8 = 0x04;
const MODO_SPP: u8 = 0x00;
const MODO_FIFO: u8 = 0x40;

pub struct Paralelo {
    usb: Arc<Usb>,
    salida: u8,
}

impl Paralelo {
    fn poner(&self, valor: u16, registro: u16, dato: u8) -> Result<(), Fallo> {
        self.usb.control_salida(0x40, ESCRIBIR, valor | u16::from(dato), registro, &[])
    }

    fn preparar(&self) -> Result<(), Fallo> {
        self.poner(0, REINICIO, 0x80)?;
        self.poner(0, REINICIO, 0x00)?;
        self.poner(PARALELO, CONTROL, CONTROL_REPOSO)?;
        self.poner(PARALELO, EXTENDIDO, MODO_SPP)
    }
}

impl PuertoParalelo for Paralelo {
    fn abrir(&self) -> Result<(), Fallo> {
        self.preparar()
    }

    fn cerrar(&self) {
        let _ = self.poner(PARALELO, EXTENDIDO, MODO_SPP);
    }

    fn info(&self) -> InfoParalelo {
        InfoParalelo { chip: String::from("MosChip MCS7715"), modos: alloc::vec![ModoParalelo::Compatible], fifo: 0 }
    }

    fn estado(&self) -> Result<EstadoParalelo, Fallo> {
        let mut b = [0u8; 1];
        if self.usb.control_entrada(0xc0, LEER, PARALELO, ESTADO, &mut b)? != 1 {
            return Err(Fallo::protocolo("el MCS7715 no contestó su estado"));
        }
        let s = b[0];
        Ok(EstadoParalelo {
            ocupado: s & 0x80 == 0,
            ack: s & 0x40 == 0,
            sin_papel: s & 0x20 != 0,
            seleccionado: s & 0x10 != 0,
            error: s & 0x08 == 0,
            crudo: s,
        })
    }

    fn modo(&self) -> ModoParalelo {
        ModoParalelo::Compatible
    }

    fn fijar_modo(&self, modo: ModoParalelo) -> Result<(), Fallo> {
        match modo {
            ModoParalelo::Compatible => Ok(()),
            _ => Err(Fallo::no_soportado("otro modo que el compatible en el MCS7715")),
        }
    }

    fn identificacion(&self, _plazo_ms: u32) -> Result<String, Fallo> {
        Err(Fallo::no_soportado("leer de vuelta por el MCS7715"))
    }

    fn escribir(&self, datos: &[u8], plazo_ms: u32) -> Result<usize, Fallo> {
        self.poner(PARALELO, EXTENDIDO, MODO_FIFO)?;
        self.usb.aparato().escribir(self.salida, datos, plazo_ms).map_err(|f| f.en("mandar a la impresora"))?;
        Ok(datos.len())
    }

    fn leer(&self, _destino: &mut [u8], _plazo_ms: u32) -> Result<usize, Fallo> {
        Err(Fallo::nuevo(Causa::Argumento, "en modo compatible no se lee"))
    }

    fn reiniciar(&self) -> Result<(), Fallo> {
        self.poner(PARALELO, CONTROL, CONTROL_REPOSO & !CONTROL_INIT)?;
        espera::pausa_us(100);
        self.poner(PARALELO, CONTROL, CONTROL_REPOSO)
    }
}

/// El controlador del MCS7715: el del puerto serie más el paralelo.
pub struct ConParalelo {
    serie: Box<dyn ControladorPeriferico>,
    paralelo: Arc<Paralelo>,
}

impl ConParalelo {
    pub fn nuevo(serie: Box<dyn ControladorPeriferico>, usb: Arc<Usb>, salida: u8) -> Result<ConParalelo, Fallo> {
        let paralelo = Arc::new(Paralelo { usb, salida });
        paralelo.preparar().map_err(|f| f.en("el puerto paralelo del MCS7715"))?;
        Ok(ConParalelo { serie, paralelo })
    }
}

impl Comun for ConParalelo {
    fn describir(&self) -> String {
        let mut t = self.serie.describir();
        t.push_str("\n  paralelo: MCS7715, modo compatible");
        t
    }

    fn diario(&self) -> Vec<String> {
        self.serie.diario()
    }

    fn ausente(&self) -> bool {
        self.serie.ausente()
    }

    fn suspender(&mut self) -> Vec<String> {
        self.serie.suspender()
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        let r = self.serie.reanudar()?;
        self.paralelo.preparar()?;
        Ok(r)
    }
}

impl ControladorPeriferico for ConParalelo {
    fn funciones(&mut self) -> Vec<(String, Funcion)> {
        let mut v = self.serie.funciones();
        v.push((String::from("paralelo"), Funcion::Paralelo(Arc::clone(&self.paralelo) as Arc<dyn PuertoParalelo>)));
        v
    }

    fn atender(&mut self, numero: u32, paquete: &Paquete) -> Vec<CambioPeriferico> {
        self.serie.atender(numero, paquete)
    }

    fn proximo_plazo(&self) -> i64 {
        self.serie.proximo_plazo()
    }

    fn vencer(&mut self) -> Vec<CambioPeriferico> {
        self.serie.vencer()
    }
}
