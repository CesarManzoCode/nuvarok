//! Control/Bulk/Interrupt y Control/Bulk (USB-IF, CBI 1.1): la orden va por el
//! pedido de control ADSC, los datos por bulk y, en CBI, el estado por el punto
//! de interrupción. También las subclases cuyas órdenes miden 12 bytes.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use controlador::buses::usb::{AparatoUsb, Interfaz, Pedido, TipoPunto, tipo};
use controlador::familias::almacenamiento::{ClaseFallo, FalloOrden};
use controlador::{Causa, Fallo};
use scsi::{Resultado, Traslado, estado};
use usb_almacen::Transporte;
use usb_almacen::transporte::fallo_usb;

const PLAZO_CONTROL_MS: u32 = 5000;
const LARGO_CDB: usize = 12;
const UFI: u8 = 0x04;

pub struct Cbi {
    usb: Box<dyn AparatoUsb>,
    interfaz: u8,
    subclase: u8,
    entrada: u8,
    salida: u8,
    /// Solo en CBI (protocolo 0).
    interrupcion: Option<u8>,
    notas: Vec<String>,
    recuperaciones: u32,
}

/// Lo que dijo la etapa de estado.
enum Estado {
    Bien,
    Fallo,
    /// Hay que preguntar con REQUEST SENSE (CB no tiene etapa de estado).
    Preguntar,
}

impl Cbi {
    pub fn nuevo(usb: Box<dyn AparatoUsb>, i: &Interfaz) -> Result<Cbi, Fallo> {
        let punto = |t, entrada| i.punto(t, entrada).map(|p| p.direccion);
        let (Some(entrada), Some(salida)) = (punto(TipoPunto::Bulk, true), punto(TipoPunto::Bulk, false)) else {
            return Err(Fallo::protocolo("la interfaz CBI no tiene sus dos puntos bulk"));
        };
        let interrupcion = punto(TipoPunto::Interrupcion, true).filter(|_| i.protocolo == 0);
        if i.protocolo == 0 && interrupcion.is_none() {
            return Err(Fallo::protocolo("la interfaz CBI no tiene punto de interrupción"));
        }
        Ok(Cbi { usb, interfaz: i.numero, subclase: i.subclase, entrada, salida, interrupcion, notas: Vec::new(), recuperaciones: 0 })
    }

    fn adsc(&self, cdb: &[u8], plazo_ms: u32) -> Result<(), Fallo> {
        let p = Pedido { tipo: tipo::CLASE | tipo::INTERFAZ, pedido: 0, valor: 0, indice: u16::from(self.interfaz) };
        self.usb.control_salida(p, cdb, plazo_ms)
    }

    /// Command Block Reset (CBI 2.2) y, si no anda, reinicio del puerto.
    fn recuperar(&mut self, por: &str) -> Result<(), Fallo> {
        self.recuperaciones = self.recuperaciones.saturating_add(1);
        self.notas.push(format!("reinicio de CBI: {}", por));
        let mut orden = [0xff; LARGO_CDB];
        orden[0] = 0x1d;
        orden[1] = 0x04;
        let suave = self
            .adsc(&orden, PLAZO_CONTROL_MS)
            .and_then(|()| self.usb.despejar(self.entrada))
            .and_then(|()| self.usb.despejar(self.salida));
        match suave {
            Ok(()) => {
                // El aparato puede dejar el estado del reinicio en la interrupción.
                if let Some(p) = self.interrupcion {
                    let mut b = [0u8; 2];
                    let _ = self.usb.leer(p, &mut b, 500);
                }
                Ok(())
            }
            Err(f) if f.causa == Causa::Ausente => Err(f),
            Err(f) => {
                self.notas.push(format!("el reinicio del bloque de orden falló ({}): se reinicia el puerto", f.texto));
                self.usb.reiniciar()
            }
        }
    }

    fn abortar(&mut self, paso: &str, f: Fallo) -> FalloOrden {
        let mut o = fallo_usb(paso, f);
        if o.clase != ClaseFallo::Ausente
            && let Err(r) = self.recuperar(&o.texto)
        {
            o.texto = format!("{}; la recuperación también falló: {}", o.texto, r.texto);
        }
        o
    }

    fn estado(&mut self, codigo: u8, plazo_ms: u32) -> Result<Estado, FalloOrden> {
        let Some(p) = self.interrupcion else { return Ok(Estado::Preguntar) };
        let mut b = [0u8; 2];
        let mut leido = self.usb.leer(p, &mut b, plazo_ms);
        if matches!(&leido, Err(f) if f.causa == Causa::Rechazado) {
            if let Err(f) = self.usb.despejar(p) {
                return Err(self.abortar("despejando la interrupción", f));
            }
            leido = self.usb.leer(p, &mut b, plazo_ms);
        }
        match leido {
            Ok(2) => {}
            Ok(n) => return Err(self.abortar("leyendo el estado", Fallo::protocolo(format!("un estado de {} bytes", n)))),
            Err(f) => return Err(self.abortar("leyendo el estado", f)),
        }
        // UFI da ASC y ASCQ; INQUIRY y REQUEST SENSE no cambian lo que hay.
        if self.subclase == UFI {
            return Ok(if matches!(codigo, 0x12 | 0x03) || b == [0, 0] { Estado::Bien } else { Estado::Preguntar });
        }
        if b[0] != 0 {
            let f = Fallo::protocolo(format!("un estado de tipo {:#04x}", b[0]));
            return Err(self.abortar("leyendo el estado", f));
        }
        match b[1] & 0x03 {
            0 => Ok(Estado::Bien),
            1 => Ok(Estado::Fallo),
            2 => Err(self.abortar("CBI", Fallo::protocolo("el aparato contestó error de fase"))),
            _ => Ok(Estado::Preguntar),
        }
    }

    /// La orden, sus datos y su estado; devuelve el estado y lo que no se movió.
    fn intercambiar(&mut self, cdb: &[u8], datos: Traslado<'_>, plazo_ms: u32) -> Result<(Estado, usize), FalloOrden> {
        let largo = match &datos {
            Traslado::Ninguno => 0,
            Traslado::Leer(b) => b.len(),
            Traslado::Escribir(b) => b.len(),
        };
        match self.adsc(cdb, plazo_ms) {
            Ok(()) => {}
            // STALL del ADSC: la orden falló y no habrá estado.
            Err(f) if f.causa == Causa::Rechazado => return Ok((Estado::Fallo, largo)),
            Err(f) => return Err(self.abortar("enviando la orden", f)),
        }
        let (punto, movido) = match datos {
            Traslado::Leer(b) if !b.is_empty() => (self.entrada, self.usb.leer(self.entrada, b, plazo_ms)),
            Traslado::Escribir(b) if !b.is_empty() => (self.salida, self.usb.escribir(self.salida, b, plazo_ms).map(|()| b.len())),
            _ => (self.entrada, Ok(0)),
        };
        let resto = match movido {
            Ok(n) => largo.saturating_sub(n),
            Err(f) if f.causa == Causa::Rechazado => {
                if let Err(f) = self.usb.despejar(punto) {
                    return Err(self.abortar("despejando tras los datos", f));
                }
                largo
            }
            Err(f) => return Err(self.abortar("moviendo los datos", f)),
        };
        let codigo = cdb.first().copied().unwrap_or(0);
        Ok((self.estado(codigo, plazo_ms)?, resto))
    }
}

impl Transporte for Cbi {
    fn nombre(&self) -> &'static str {
        if self.interrupcion.is_some() { "CBI" } else { "CB" }
    }

    fn aparato(&self) -> &dyn AparatoUsb {
        &*self.usb
    }

    fn unidades(&mut self) -> Vec<u8> {
        vec![0]
    }

    fn ejecutar(&mut self, _lun: u8, cdb: &[u8], datos: Traslado<'_>, plazo_ms: u32) -> Result<Resultado, FalloOrden> {
        let (fin, resto) = self.intercambiar(cdb, datos, plazo_ms)?;
        let resto = u32::try_from(resto).unwrap_or(u32::MAX);
        if matches!(fin, Estado::Bien) {
            return Ok(Resultado { estado: estado::BIEN, sentido: Vec::new(), resto });
        }
        let mut sentido = vec![0u8; 18];
        let mut pedir = [0u8; LARGO_CDB];
        pedir[0] = 0x03;
        pedir[4] = 18;
        let (r, falto) = self.intercambiar(&pedir, Traslado::Leer(&mut sentido), PLAZO_CONTROL_MS)?;
        sentido.truncate(if matches!(r, Estado::Fallo) { 0 } else { sentido.len().saturating_sub(falto) });
        // Sin clave de error, la orden que solo había que comprobar salió bien.
        let clave = sentido.get(2).map(|b| b & 0x0f);
        let bien = matches!(fin, Estado::Preguntar) && clave == Some(0);
        Ok(Resultado { estado: if bien { estado::BIEN } else { estado::REVISAR }, sentido: if bien { Vec::new() } else { sentido }, resto })
    }

    fn reiniciar(&mut self, _lun: u8) -> Result<(), Fallo> {
        self.recuperar("pedido de reiniciar la unidad")
    }

    fn reanudar(&mut self) -> Result<Vec<String>, Fallo> {
        if self.usb.ausente() {
            return Err(Fallo::ausente("el aparato USB"));
        }
        self.usb.reanudar()?;
        Ok(Vec::new())
    }

    fn describir(&self) -> String {
        format!("{} en la interfaz {}, {} recuperaciones", self.nombre(), self.interfaz, self.recuperaciones)
    }

    fn notas(&mut self) -> Vec<String> {
        core::mem::take(&mut self.notas)
    }
}

/// Las subclases de ATAPI, UFI y SFF: toda orden se completa a 12 bytes.
pub struct Doce<T: Transporte>(pub T);

impl<T: Transporte> Transporte for Doce<T> {
    fn nombre(&self) -> &'static str {
        self.0.nombre()
    }

    fn aparato(&self) -> &dyn AparatoUsb {
        self.0.aparato()
    }

    fn modo10(&self) -> bool {
        true
    }

    fn unidades(&mut self) -> Vec<u8> {
        self.0.unidades()
    }

    fn ejecutar(&mut self, lun: u8, cdb: &[u8], datos: Traslado<'_>, plazo_ms: u32) -> Result<Resultado, FalloOrden> {
        if cdb.len() > LARGO_CDB {
            // Lo que no cabe se contesta como lo haría la unidad.
            return Err(FalloOrden::nuevo(ClaseFallo::NoSoportado, format!("una orden de {} bytes en una unidad de órdenes de 12", cdb.len())));
        }
        let mut c = [0u8; LARGO_CDB];
        c[..cdb.len()].copy_from_slice(cdb);
        self.0.ejecutar(lun, &c, datos, plazo_ms)
    }

    fn reiniciar(&mut self, lun: u8) -> Result<(), Fallo> {
        self.0.reiniciar(lun)
    }

    fn reanudar(&mut self) -> Result<Vec<String>, Fallo> {
        self.0.reanudar()
    }

    fn describir(&self) -> String {
        format!("{} (órdenes de 12 bytes)", self.0.describir())
    }

    fn notas(&mut self) -> Vec<String> {
        self.0.notas()
    }
}
