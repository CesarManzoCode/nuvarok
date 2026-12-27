//! El adaptador: su límite de píxeles, el EDID, el modo y el envío de lo que
//! cambia en la imagen.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::buses::usb::{AparatoUsb, Pedido, TipoPunto, tipo};
use controlador::familias::video::{Encendida, EstadoConector, Formato, Modo, Reanudacion, TipoConector};
use controlador::{Causa, Con, Fallo};
use pantalla::ddc::armar_edid;
use video_marco::{Bloque, Chip, Imagen, Sombra, de_sistema};

use crate::protocolo::{self, Tiempos};

const PLAZO_MS: u32 = 1000;
/// Lo que se manda de una vez.
const ENVIO: usize = 65_024;

const CANAL: u8 = 0x12;
const LEER_EDID: u8 = 0x02;
/// Elige el canal sin cifrar de estos adaptadores.
const CANAL_NORMAL: [u8; 16] = [0x57, 0xcd, 0xdc, 0xa7, 0x1c, 0x88, 0x5e, 0x15, 0x60, 0xfe, 0xc6, 0x97, 0x16, 0x3d, 0x47, 0xf2];

pub struct Adaptador {
    usb: Box<dyn AparatoUsb>,
    salida: u8,
    /// Píxeles que aguanta, si lo dice.
    limite: Option<u32>,
    modo: Option<(u32, u32)>,
    sombra: Sombra,
}

impl Adaptador {
    pub fn nuevo(usb: Box<dyn AparatoUsb>) -> Result<Adaptador, Fallo> {
        let interfaces = usb.interfaces();
        let primera = interfaces.first().ok_or_else(|| Fallo::protocolo("el adaptador no tiene interfaces"))?;
        if (primera.clase, primera.subclase, primera.protocolo) != (0xff, 0x00, 0x00) {
            return Err(Fallo::nuevo(
                Causa::NoSoportado,
                format!(
                    "DisplayLink {:04x} (interfaz {:02x}/{:02x}/{:02x}): no es un DL-1x0 ni DL-1x5; los DL-3xxx en adelante van cifrados y sin documentación",
                    usb.producto(),
                    primera.clase,
                    primera.subclase,
                    primera.protocolo
                ),
            ));
        }
        let salida = primera
            .puntos
            .iter()
            .find(|p| p.direccion & 0x80 == 0 && matches!(p.tipo, TipoPunto::Bulk))
            .map(|p| p.direccion)
            .ok_or_else(|| Fallo::protocolo("el adaptador no tiene un punto bulk de salida"))?;
        let limite = limite(&*usb);
        let a = Adaptador { usb, salida, limite, modo: None, sombra: Sombra::default() };
        a.elegir_canal()?;
        Ok(a)
    }

    fn elegir_canal(&self) -> Result<(), Fallo> {
        let pedido = Pedido { tipo: tipo::FABRICANTE | tipo::APARATO, pedido: CANAL, valor: 0, indice: 0 };
        self.usb.control_salida(pedido, &CANAL_NORMAL, PLAZO_MS).con("elegir el canal del adaptador")
    }

    fn mandar(&self, datos: &[u8]) -> Result<(), Fallo> {
        for trozo in datos.chunks(ENVIO) {
            self.usb.escribir(self.salida, trozo, PLAZO_MS).con("mandar al adaptador")?;
        }
        Ok(())
    }

    /// Un byte del EDID por pedido; la respuesta trae el estado y el byte.
    fn byte_edid(&self, posicion: usize) -> Result<u8, Fallo> {
        let pedido = Pedido { tipo: tipo::FABRICANTE | tipo::APARATO, pedido: LEER_EDID, valor: (posicion << 8) as u16, indice: 0xa1 };
        let mut r = [0u8; 2];
        let n = self.usb.control_entrada(pedido, &mut r, PLAZO_MS)?;
        if n < 2 {
            return Err(Fallo::protocolo(format!("el byte {} del EDID llegó incompleto", posicion)));
        }
        Ok(r[1])
    }

    /// El adaptador contesta todo en cero si no hay monitor.
    fn hay_monitor(&self) -> bool {
        (0..8).any(|i| self.byte_edid(i).is_ok_and(|b| b != 0))
    }

    /// Manda las líneas que cambiaron.
    fn copiar(&mut self, imagen: &Imagen) -> Result<(), Fallo> {
        let Some((ancho, alto)) = self.modo else { return Ok(()) };
        let mut ordenes = Vec::new();
        self.sombra.cambios(imagen, ancho, alto, |y, puntos| protocolo::linea(&mut ordenes, y * ancho, puntos));
        if ordenes.is_empty() {
            return Ok(());
        }
        ordenes.push(0xaf);
        let r = self.mandar(&ordenes);
        if r.is_err() {
            // No se sabe qué llegó: la próxima va entera.
            self.sombra.olvidar();
        }
        r
    }

    fn exigir(conector: u32) -> Result<(), Fallo> {
        if conector == 0 { Ok(()) } else { Err(Fallo::nuevo(Causa::Argumento, format!("no hay un conector {}", conector))) }
    }

    fn entra(&self, m: &Modo) -> Result<(), Fallo> {
        let no = |que: &str| Err(Fallo::nuevo(Causa::Argumento, format!("{}×{}: {}", m.ancho, m.alto, que)));
        if self.limite.is_some_and(|l| u64::from(m.ancho) * u64::from(m.alto) > u64::from(l)) {
            return no("pasa de los píxeles que aguanta el adaptador");
        }
        // Las posiciones de la imagen son de 24 bits y los registros de 16.
        let ordenado = m.ancho > 0 && m.alto > 0 && m.ancho <= m.h_sinc_inicio && m.h_sinc_inicio < m.h_sinc_fin && m.h_sinc_fin <= m.h_total && m.alto <= m.v_sinc_inicio && m.v_sinc_inicio < m.v_sinc_fin && m.v_sinc_fin <= m.v_total;
        if !ordenado || m.entrelazado || m.h_total > 0xffff || m.v_total > 0xffff || m.reloj_khz / 5 > 0xffff {
            return no("tiempos que el adaptador no puede dar");
        }
        if u64::from(m.ancho) * u64::from(m.alto) * 2 > 1 << 24 {
            return no("la imagen no cabe en las direcciones del adaptador");
        }
        Ok(())
    }
}

/// El descriptor propio del fabricante (tipo 0x5f) trae el máximo de píxeles.
fn limite(usb: &dyn AparatoUsb) -> Option<u32> {
    let pedido = Pedido { tipo: tipo::ESTANDAR | tipo::APARATO, pedido: 6, valor: 0x5f00, indice: 0 };
    let mut d = [0u8; 256];
    let n = usb.control_entrada(pedido, &mut d[..255], PLAZO_MS).ok()?;
    let d = d.get(..n)?;
    // Largo, tipo, versión 1.0 en dos bytes y el largo de lo que sigue.
    if n <= 5 || usize::from(*d.first()?) != n || d.get(1..4)? != [0x5f, 0x01, 0x00] || usize::from(*d.get(4)?) != n - 2 {
        return None;
    }
    let mut resto = d.get(5..)?;
    while let [c0, c1, largo, sigue @ ..] = resto {
        let valor = sigue.get(..usize::from(*largo))?;
        if u16::from_le_bytes([*c0, *c1]) == 0x0200 {
            return Some(u32::from_le_bytes(valor.get(..4)?.try_into().ok()?));
        }
        resto = sigue.get(usize::from(*largo)..)?;
    }
    None
}

impl Chip for Adaptador {
    fn nombre(&self) -> String {
        format!("DisplayLink {:04x}", self.usb.producto())
    }

    fn describir(&self, texto: &mut String) {
        texto.push_str(&format!("límite de píxeles {:?}; modo {:?}\n", self.limite, self.modo));
    }

    fn memoria_propia(&self) -> bool {
        false
    }

    fn reservar(&mut self, _forma: Option<(u32, u32, u32, Formato)>, bytes: u64) -> Result<Bloque, Fallo> {
        de_sistema(bytes)
    }

    fn soltar(&mut self, _bloque: &Bloque) {}

    fn conectores(&mut self) -> Result<Vec<EstadoConector>, Fallo> {
        Ok(alloc::vec![EstadoConector { id: 0, tipo: TipoConector::Otro, conectado: self.hay_monitor(), rama: None, brillo: false }])
    }

    fn edid(&mut self, conector: u32) -> Result<Vec<u8>, Fallo> {
        Adaptador::exigir(conector)?;
        if !self.hay_monitor() {
            return Err(Fallo::nuevo(Causa::Ausente, "no hay un monitor en el adaptador"));
        }
        armar_edid(|bloque| {
            let mut b = [0u8; 128];
            for (i, v) in b.iter_mut().enumerate() {
                *v = self.byte_edid(bloque * 128 + i)?;
            }
            Ok(b)
        })
    }

    fn firmware(&self) -> Vec<Encendida> {
        Vec::new()
    }

    fn comprobar(&self, conector: u32, modo: &Modo, _imagen: &Imagen) -> Result<(), Fallo> {
        Adaptador::exigir(conector)?;
        self.entra(modo)
    }

    fn encender(&mut self, conector: u32, modo: &Modo, imagen: &Imagen) -> Result<(), Fallo> {
        self.comprobar(conector, modo, imagen)?;
        let tiempos = Tiempos {
            h: [modo.ancho, modo.h_sinc_inicio, modo.h_sinc_fin, modo.h_total],
            v: [modo.alto, modo.v_sinc_inicio, modo.v_sinc_fin, modo.v_total],
            reloj_khz: modo.reloj_khz,
        };
        self.mandar(&protocolo::modo(&tiempos))?;
        self.modo = Some((modo.ancho, modo.alto));
        self.sombra.olvidar();
        self.copiar(imagen)
    }

    fn mostrar(&mut self, conector: u32, imagen: &Imagen) -> Result<(), Fallo> {
        Adaptador::exigir(conector)?;
        self.copiar(imagen)
    }

    fn apagar(&mut self, conector: u32) -> Result<(), Fallo> {
        Adaptador::exigir(conector)?;
        self.modo = None;
        self.mandar(&protocolo::apagar())
    }

    fn necesita_repaso(&self) -> bool {
        true
    }

    fn repasar(&mut self, _conector: u32, imagen: &Imagen) -> Result<(), Fallo> {
        self.copiar(imagen)
    }

    fn restaurar(&mut self) -> Vec<Fallo> {
        self.modo = None;
        if self.usb.ausente() {
            return Vec::new();
        }
        self.mandar(&protocolo::apagar()).err().into_iter().collect()
    }

    fn ausente(&self) -> bool {
        self.usb.ausente()
    }

    fn suspender(&mut self) -> Vec<String> {
        match self.mandar(&protocolo::apagar()) {
            Ok(()) => Vec::new(),
            Err(f) => alloc::vec![format!("FALLO al apagar el adaptador antes de dormir: {}", f)],
        }
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.elegir_canal()?;
        self.modo = None;
        self.sombra.olvidar();
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: alloc::vec![String::from("el adaptador se volverá a programar")] })
    }
}
