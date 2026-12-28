//! El chip por USB. Con su primer identificador trae solo la ROM: se le sube el
//! firmware y se vuelve a presentar con el segundo. Ya arrancado, las órdenes y
//! los avisos van por el punto 1 y las tramas por el 2.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use controlador::buses::usb::{AparatoUsb, TipoPunto, Transferencia};
use controlador::familias::wifi::ErrorTx;
use controlador::modulo::Diario;
use controlador::{Avisos, Causa, Fallo, Firmware};

use crate::hc;
use crate::transporte::{AVISO_PENDIENTE, Recogido, Transporte};

const AVISO_ORDENES: u32 = 1;
const AVISO_DATOS: u32 = 2;
const AVISO_ENVIADA: u32 = 3;
const AVISO_RETIRO: u32 = 4;

/// Clase de cada mensaje del punto 1.
const ES_ORDEN: u32 = 0xF00D_FACE;
const ES_AVISO: u32 = 0xBEEF_FACE;

const LECTURAS_DATOS: usize = 8;
const LARGO_DATOS: usize = 4096;
const LARGO_ORDENES: usize = 4096;
const MAX_ENVIOS: usize = 32;
const PLAZO_MS: u32 = 3_000;
/// Lo que lleva cada bloque de la carga: cabecera, número y datos.
const BLOQUE_MAXIMO: usize = 620;
const ULTIMO_BLOQUE: u32 = 4;
const SIN_DATOS: u32 = 7;
const NO_LE_TOCA: u32 = 0x8000_0000;

/// Lo que cambia con cada chip.
struct Modelo {
    archivo: &'static str,
    bufer: u16,
    extendida: bool,
    /// Los identificadores antes y después de cargar el firmware.
    ids: [u16; 2],
}

fn modelo(chip: u64) -> Modelo {
    let de = |archivo, bufer, extendida, ids| Modelo { archivo, bufer, extendida, ids };
    match chip {
        8766 => de("mrvl/usb8766_uapsta.bin", 2048, true, [0x2041, 0x2042]),
        8797 => de("mrvl/usb8797_uapsta.bin", 2048, false, [0x2043, 0x2044]),
        8801 => de("mrvl/usb8801_uapsta.bin", 2048, false, [0x2049, 0x204A]),
        _ => de("mrvl/usbusb8997_combo_v4.bin", 4096, true, [0x2052, 0x204E]),
    }
}

/// Los puntos de entrada y salida con ese número, o el primero que haya.
fn par(aparato: &dyn AparatoUsb, numero: u8) -> Option<(u8, u8)> {
    let interfaces = aparato.interfaces();
    let hallar = |entrada: bool| {
        let puntos = interfaces.iter().flat_map(|i| &i.puntos);
        let mut sirven = puntos.filter(|p| p.tipo == TipoPunto::Bulk && p.es_entrada() == entrada).peekable();
        let primero = sirven.peek().map(|p| p.direccion);
        sirven.find(|p| p.direccion & 0x0F == numero).map(|p| p.direccion).or(primero)
    };
    Some((hallar(true)?, hallar(false)?))
}

pub struct Usb {
    aparato: Box<dyn AparatoUsb>,
    avisos: Avisos,
    archivo: &'static str,
    bufer: u16,
    extendida: bool,
    /// Entrada y salida de órdenes y de tramas.
    ordenes: (u8, u8),
    datos: (u8, u8),
    /// Lecturas encoladas: de órdenes y avisos, y de tramas.
    lectura_orden: Option<u64>,
    lecturas: Vec<u64>,
    /// Envíos encolados y su marca.
    envios: Vec<(u64, u32)>,
    suspendido: bool,
}

/// Sube el firmware a la ROM bloque a bloque, cada uno con su confirmación.
fn descargar(aparato: &dyn AparatoUsb, imagen: &[u8], entrada: u8, salida: u8, paquete: usize) -> Result<(), Fallo> {
    let cortada = || Fallo::protocolo("la imagen de firmware está cortada");
    let mandar = |bloque: &[u8]| -> Result<(u32, u32), Fallo> {
        let mut d = bloque.to_vec();
        // Sin paquete vacío al final: se alarga un byte.
        if paquete != 0 && d.len().is_multiple_of(paquete) {
            d.push(0);
        }
        aparato.escribir(salida, &d, PLAZO_MS)?;
        let mut r = vec![0u8; 2048];
        let n = aparato.leer(entrada, &mut r, PLAZO_MS)?;
        if n < 8 {
            return Err(Fallo::protocolo("la ROM contestó corto"));
        }
        Ok((hc::le32(&r, 0), hc::le32(&r, 4)))
    };
    // Un bloque vacío: si otra función ya lo está cargando, lo dice.
    let (primero, _) = mandar(&[0; 20])?;
    if primero & NO_LE_TOCA != 0 {
        return Ok(());
    }
    let mut donde = 0usize;
    for numero in 1u32.. {
        let cabecera = imagen.get(donde..donde + 16).ok_or_else(cortada)?;
        let clase = hc::le32(cabecera, 0);
        // El bloque 7 no trae datos aunque su largo diga otra cosa.
        let largo = if clase == SIN_DATOS { 0 } else { hc::le32(cabecera, 8) as usize };
        donde += 16;
        if largo > BLOQUE_MAXIMO - 20 {
            return Err(Fallo::protocolo(format!("bloque de firmware de {largo} bytes")));
        }
        let mut bloque = Vec::with_capacity(20 + largo);
        bloque.extend_from_slice(cabecera);
        bloque.extend_from_slice(&numero.to_le_bytes());
        bloque.extend_from_slice(imagen.get(donde..donde + largo).ok_or_else(cortada)?);
        donde += largo;
        let mut bien = false;
        for _ in 0..3 {
            if mandar(&bloque)?.0 == 0 {
                bien = true;
                break;
            }
        }
        if !bien {
            return Err(Fallo::protocolo(format!("la ROM rechaza el bloque {numero} por su suma")));
        }
        if clase == ULTIMO_BLOQUE {
            break;
        }
    }
    Ok(())
}

impl Usb {
    pub fn nuevo(
        aparato: Box<dyn AparatoUsb>,
        chip: u64,
        avisos: Avisos,
        firmware: Firmware,
        diario: &mut Diario,
    ) -> Result<Usb, Fallo> {
        let m = modelo(chip);
        let sin_puntos = || Fallo::protocolo("le faltan puntos bulk");
        let ordenes = par(aparato.as_ref(), 1).ok_or_else(sin_puntos)?;
        if aparato.producto() == m.ids[0] {
            let imagen = firmware.leer(m.archivo)?;
            let paquete = aparato
                .interfaces()
                .iter()
                .flat_map(|i| &i.puntos)
                .find(|p| p.direccion == ordenes.1)
                .map_or(0, |p| usize::from(p.paquete_maximo));
            descargar(aparato.as_ref(), &imagen, ordenes.0, ordenes.1, paquete)
                .map_err(|f| f.en(&format!("cargar {}", m.archivo)))?;
            diario.anotar(format!("firmware {} cargado", m.archivo));
            return Err(Fallo::nuevo(
                Causa::Ausente,
                "firmware cargado: el aparato se vuelve a presentar y se toma entonces",
            ));
        }
        let datos = par(aparato.as_ref(), 2).ok_or_else(sin_puntos)?;
        if datos == ordenes {
            return Err(sin_puntos());
        }
        let mut u = Usb {
            aparato,
            avisos,
            archivo: m.archivo,
            bufer: m.bufer,
            extendida: m.extendida,
            ordenes,
            datos,
            lectura_orden: None,
            lecturas: Vec::new(),
            envios: Vec::new(),
            suspendido: false,
        };
        u.aparato.avisar_retiro(&u.avisos, AVISO_RETIRO)?;
        u.leer_mas()?;
        Ok(u)
    }

    fn leer_mas(&mut self) -> Result<(), Fallo> {
        if self.lectura_orden.is_none() {
            let que = Transferencia::Leer(LARGO_ORDENES);
            self.lectura_orden = Some(self.aparato.encolar(self.ordenes.0, que, &self.avisos, AVISO_ORDENES)?);
        }
        while self.lecturas.len() < LECTURAS_DATOS {
            let que = Transferencia::Leer(LARGO_DATOS);
            self.lecturas.push(self.aparato.encolar(self.datos.0, que, &self.avisos, AVISO_DATOS)?);
        }
        Ok(())
    }

    /// Lo leído si la transferencia ya terminó; `None` si sigue pendiente.
    fn terminada(&mut self, id: u64, punto: u8, salida: &mut Recogido) -> Option<Vec<u8>> {
        match self.aparato.recoger(id) {
            Ok(mut t) => {
                t.datos.truncate(t.largo);
                Some(t.datos)
            }
            Err(f) if f.causa == Causa::Lleno => None,
            Err(f) => {
                if f.causa != Causa::Ausente && f.causa != Causa::Suspendido {
                    salida.notas.push(f.en("transferencia USB").texto);
                    if let Err(f) = self.aparato.despejar(punto) {
                        salida.notas.push(f.texto);
                    }
                }
                Some(Vec::new())
            }
        }
    }

    fn recorrer(&mut self, salida: &mut Recogido) {
        if let Some(id) = self.lectura_orden
            && let Some(mut d) = self.terminada(id, self.ordenes.0, salida)
        {
            self.lectura_orden = None;
            if d.len() > 4 {
                let clase = hc::le32(&d, 0);
                d.drain(..4);
                match clase {
                    ES_ORDEN => salida.respuestas.push(d),
                    ES_AVISO => salida.avisos.push(d),
                    _ => salida.notas.push(format!("mensaje de clase {clase:#010x}")),
                }
            }
        }
        let mut i = 0;
        while let Some(&id) = self.lecturas.get(i) {
            match self.terminada(id, self.datos.0, salida) {
                Some(d) => {
                    self.lecturas.remove(i);
                    if !d.is_empty() {
                        salida.datos.push(d);
                    }
                }
                None => i += 1,
            }
        }
        let mut i = 0;
        while let Some(&(id, marca)) = self.envios.get(i) {
            let bien = match self.aparato.recoger(id) {
                Err(f) if f.causa == Causa::Lleno => {
                    i += 1;
                    continue;
                }
                r => r.is_ok(),
            };
            self.envios.remove(i);
            if marca != 0 {
                salida.enviadas.push((marca, bien));
            }
            salida.hay_lugar = true;
        }
        if !self.suspendido
            && !self.aparato.ausente()
            && let Err(f) = self.leer_mas()
        {
            salida.notas.push(f.texto);
        }
    }

    fn al_punto_de_ordenes(&mut self, orden: &[u8]) -> Result<(), Fallo> {
        let mut d = Vec::from(ES_ORDEN.to_le_bytes());
        d.extend_from_slice(orden);
        self.aparato.escribir(self.ordenes.1, &d, PLAZO_MS)
    }

    fn cancelar_todo(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        for punto in [self.ordenes.0, self.datos.0, self.datos.1] {
            if let Err(f) = self.aparato.cancelar(punto) {
                notas.push(f.texto);
            }
        }
        // Se recogen las canceladas para que no queden ocupando sitio.
        let ids: Vec<u64> = self.lectura_orden.take().into_iter().chain(self.lecturas.drain(..)).collect();
        for id in ids.into_iter().chain(self.envios.drain(..).map(|e| e.0)) {
            let _ = self.aparato.recoger(id);
        }
        notas
    }
}

impl Transporte for Usb {
    fn mandar(&mut self, orden: &[u8]) -> Result<(), Fallo> {
        self.al_punto_de_ordenes(orden)
    }

    fn transmitir(&mut self, paquete: &[u8], marca: u32) -> Result<(), ErrorTx> {
        if self.aparato.ausente() {
            return Err(ErrorTx::Ausente);
        }
        if self.envios.len() >= MAX_ENVIOS {
            return Err(ErrorTx::ColaLlena);
        }
        let que = Transferencia::Escribir(paquete.to_vec(), true);
        let id = self
            .aparato
            .encolar(self.datos.1, que, &self.avisos, AVISO_ENVIADA)
            .map_err(|_| ErrorTx::ColaLlena)?;
        self.envios.push((id, marca));
        Ok(())
    }

    fn atender(&mut self, numero: u32, _id: u64, salida: &mut Recogido) {
        if matches!(numero, AVISO_PENDIENTE | AVISO_ORDENES | AVISO_DATOS | AVISO_ENVIADA) {
            self.recorrer(salida);
        }
    }

    fn sondear(&mut self, salida: &mut Recogido) {
        self.recorrer(salida);
    }

    fn revisar(&mut self, salida: &mut Recogido) {
        if !self.suspendido && !self.aparato.ausente() {
            self.recorrer(salida);
        }
    }

    /// Por USB el firmware no necesita que lo despierten.
    fn despertar(&mut self) -> Result<(), Fallo> {
        Ok(())
    }

    fn dejar_dormir(&mut self, confirmacion: &[u8]) -> Result<(), Fallo> {
        self.al_punto_de_ordenes(confirmacion)
    }

    fn bufer(&self) -> u16 {
        self.bufer
    }

    fn busqueda_extendida(&self) -> bool {
        self.extendida
    }

    fn firmware(&self) -> &str {
        self.archivo
    }

    /// Al reiniciar el puerto la ROM vuelve con su primer identificador: el
    /// firmware se sube cuando se presente de nuevo.
    fn reiniciar(&mut self, _diario: &mut Diario) -> Result<(), Fallo> {
        self.cancelar_todo();
        self.aparato.reiniciar().map_err(|f| f.en("reiniciar el puerto"))?;
        self.leer_mas()
    }

    fn suspender(&mut self) -> Vec<String> {
        self.suspendido = true;
        let mut notas = self.cancelar_todo();
        if let Err(f) = self.aparato.suspender(false) {
            notas.push(f.en("suspender el puerto").texto);
        }
        notas
    }

    fn reanudar(&mut self, _diario: &mut Diario) -> Result<bool, Fallo> {
        self.aparato.reanudar()?;
        self.suspendido = false;
        self.leer_mas()?;
        Ok(false)
    }

    fn ausente(&self) -> bool {
        self.aparato.ausente()
    }

    fn describir(&self) -> String {
        format!(
            "USB {:04x}:{:04x} en {}, {} envíos en vuelo",
            self.aparato.fabricante(),
            self.aparato.producto(),
            self.aparato.ruta(),
            self.envios.len(),
        )
    }
}
