//! El chip por SDIO. Todo pasa por la función 1: registros sueltos, y «puertos»
//! que son colas en una misma dirección. El chip dice con mapas de bits cuáles
//! tienen algo que leer y cuáles admiten escribir.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use controlador::buses::sdio::AparatoSdio;
use controlador::familias::wifi::ErrorTx;
use controlador::modulo::Diario;
use controlador::{Avisos, Causa, Fallo, Firmware, espera};

use crate::hc;
use crate::transporte::{AVISO_PENDIENTE, CLASE_AVISO, CLASE_DATOS, CLASE_ORDEN, Recogido, Transporte, con_cabecera};

const AVISO_INTERRUPCION: u32 = 1;

/// Bloque de la función.
const BLOQUE: usize = 256;
const CONFIGURACION: u32 = 0x00;
const DESPERTAR: u8 = 1 << 1;
const TIRAR_ESCRITURA: u8 = 1 << 2;
/// En los chips nuevos, donde empiezan los puertos y el de órdenes.
const PUERTOS_NUEVOS: u32 = 0x1_0000;
const PUERTO_ORDENES: u32 = 0x8000;
// Causas de la interrupción.
const HAY_QUE_LEER: u8 = 1 << 0;
const HAY_SITIO: u8 = 1 << 1;
const HAY_RESPUESTA: u8 = 1 << 6;
// Lo que la ROM pone para pedir el firmware.
const LISTA_PARA_CARGAR: u8 = (1 << 3) | (1 << 0);
const FIRMWARE_LISTO: u16 = 0xFEDC;
const TRAMO_MAXIMO: usize = 2312;
const RECEPCION_MAXIMA: usize = 4096;
const ENVIO_MAXIMO: usize = 2048;

/// Los registros que cambian de un chip a otro.
struct Mapa {
    /// Los nuevos tienen puerto aparte para órdenes y 32 puertos de datos.
    nuevo: bool,
    puertos: u32,
    registros: usize,
    interrupciones: u8,
    estado_int: usize,
    mascara_int: u32,
    borrar_al_leer: u32,
    todas: u8,
    ajustes: u32,
    estado_fw: u32,
    listo_rom: u32,
    base: u32,
    mapa_leer: usize,
    mapa_escribir: usize,
    largo_p0: usize,
    largo_respuesta: usize,
    /// Modo nuevo y órdenes: CMD53, largo de la respuesta y rearme.
    cfg_cmd53: u32,
    cfg_ordenes: u32,
}

const MAPA_87XX: Mapa = Mapa {
    nuevo: false,
    puertos: 16,
    registros: 64,
    interrupciones: HAY_QUE_LEER | HAY_SITIO,
    estado_int: 0x03,
    mascara_int: 0x02,
    borrar_al_leer: 0x01,
    todas: 0x3F,
    ajustes: 0x6C,
    estado_fw: 0x60,
    listo_rom: 0x30,
    base: 0x40,
    mapa_leer: 0x04,
    mapa_escribir: 0x06,
    largo_p0: 0x08,
    largo_respuesta: 0,
    cfg_cmd53: 0,
    cfg_ordenes: 0,
};

const MAPA_8897: Mapa = Mapa {
    nuevo: true,
    puertos: 32,
    registros: 184,
    interrupciones: 0xC3,
    estado_int: 0x03,
    mascara_int: 0x02,
    borrar_al_leer: 0x01,
    todas: 0xFF,
    ajustes: 0xCC,
    estado_fw: 0xC0,
    listo_rom: 0x50,
    base: 0x60,
    mapa_leer: 0x04,
    mapa_escribir: 0x08,
    largo_p0: 0x0C,
    largo_respuesta: 0xB4,
    cfg_cmd53: 0xCD,
    cfg_ordenes: 0xB8,
};

const MAPA_8997: Mapa = Mapa {
    nuevo: true,
    puertos: 32,
    registros: 196,
    interrupciones: 0xC3,
    estado_int: 0x0C,
    mascara_int: 0x08,
    borrar_al_leer: 0x04,
    todas: 0xFF,
    ajustes: 0xD8,
    estado_fw: 0xE8,
    listo_rom: 0x5C,
    base: 0xF8,
    mapa_leer: 0x10,
    mapa_escribir: 0x14,
    largo_p0: 0x18,
    largo_respuesta: 0xC0,
    cfg_cmd53: 0xD9,
    cfg_ordenes: 0xC4,
};

/// Como el 8997 pero con otra base y otro estado del firmware.
const MAPA_8887: Mapa = Mapa { base: 0x6C, estado_fw: 0x90, ..MAPA_8997 };

pub struct Sdio {
    aparato: Box<dyn AparatoSdio>,
    avisos: Avisos,
    firmware: Firmware,
    chip: u64,
    mapa: &'static Mapa,
    archivo: &'static str,
    /// Dirección de los puertos.
    puertos: u32,
    /// Puertos de datos en los que el chip admite escribir.
    sitio: u32,
    /// Los que de verdad son de datos, según el último que diga el firmware.
    de_datos: u32,
    fin: u32,
    siguiente_escribir: u32,
    siguiente_leer: u32,
    lleno: bool,
    /// Lo recogido fuera de una atención.
    retenido: Recogido,
}

impl Sdio {
    pub fn nuevo(
        aparato: Box<dyn AparatoSdio>,
        chip: u64,
        avisos: Avisos,
        firmware: Firmware,
        diario: &mut Diario,
    ) -> Result<Sdio, Fallo> {
        let mapa = match chip {
            8787 | 8797 | 8801 => &MAPA_87XX,
            8897 => &MAPA_8897,
            8887 => &MAPA_8887,
            _ => &MAPA_8997,
        };
        let mut s = Sdio {
            aparato,
            avisos,
            firmware,
            chip,
            mapa,
            archivo: "",
            puertos: 0,
            sitio: 0,
            de_datos: 0,
            fin: mapa.puertos,
            siguiente_escribir: 0,
            siguiente_leer: 0,
            lleno: false,
            retenido: Recogido::default(),
        };
        s.encender()?;
        s.archivo = s.elegir_firmware()?;
        s.cargar(diario)?;
        Ok(s)
    }

    fn encender(&mut self) -> Result<(), Fallo> {
        self.aparato.habilitar(1_000)?;
        if usize::from(self.aparato.bloque_maximo()) < BLOQUE {
            return Err(Fallo::no_soportado("un controlador SDIO sin bloques de 256 bytes"));
        }
        self.aparato.fijar_bloque(BLOQUE as u16)
    }

    fn elegir_firmware(&self) -> Result<&'static str, Fallo> {
        Ok(match self.chip {
            8787 => "mrvl/sd8787_uapsta.bin",
            8797 => "mrvl/sd8797_uapsta.bin",
            8801 => "mrvl/sd8801_uapsta.bin",
            8887 => "mrvl/sd8887_uapsta.bin",
            8897 => "mrvl/sd8897_uapsta.bin",
            // Según cómo esté cableado el Bluetooth del módulo.
            _ if self.aparato.leer8(0xF4)? & 0x01 == 0 => "mrvl/sdiouart8997_combo_v4.bin",
            _ => "mrvl/sdsd8997_combo_v4.bin",
        })
    }

    fn cambiar(&self, registro: u32, poner: u8) -> Result<(), Fallo> {
        let v = self.aparato.leer8(registro)?;
        self.aparato.escribir8(registro, v | poner)
    }

    fn estado_del_firmware(&self) -> Result<u16, Fallo> {
        let bajo = self.aparato.leer8(self.mapa.estado_fw)?;
        let alto = self.aparato.leer8(self.mapa.estado_fw + 1)?;
        Ok(u16::from_le_bytes([bajo, alto]))
    }

    fn escribir_puerto(&self, direccion: u32, datos: &[u8]) -> Result<(), Fallo> {
        let mut ultimo = Fallo::plazo("escribir en el puerto");
        for _ in 0..3 {
            match self.aparato.escribir(direccion, datos, true) {
                Ok(()) => return Ok(()),
                Err(f) => ultimo = f,
            }
            // Que tire lo que se quedó a medias.
            self.aparato.escribir8(CONFIGURACION, TIRAR_ESCRITURA)?;
        }
        Err(ultimo)
    }

    // --- Arranque -----------------------------------------------------------------------------------

    fn cargar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        let m = self.mapa;
        // La interrupción que dejó la ROM.
        let _ = self.aparato.leer8(m.estado_int as u32);
        if m.nuevo {
            self.puertos = PUERTOS_NUEVOS;
            self.cambiar(m.cfg_cmd53, 1)?;
            // Leer el largo de la respuesta en un registro y rearme solo.
            self.cambiar(m.cfg_ordenes, 1 << 2)?;
            self.cambiar(m.cfg_ordenes + 1, 1)?;
        } else {
            let mut donde = [0u8; 4];
            for (i, b) in donde.iter_mut().take(3).enumerate() {
                *b = self.aparato.leer8(0x78 + i as u32)?;
            }
            self.puertos = u32::from_le_bytes(donde);
        }
        self.cambiar(m.borrar_al_leer, m.todas)?;
        self.cambiar(m.ajustes, 1 << 4)?;
        if self.estado_del_firmware()? != FIRMWARE_LISTO {
            // Con algo ya escrito, otra función lo está cargando.
            if self.aparato.leer8(m.estado_fw)? == 0 {
                let imagen = self.firmware.leer(self.archivo)?;
                self.descargar(&imagen).map_err(|f| f.en(&format!("cargar {}", self.archivo)))?;
                diario.anotar(format!("firmware {} cargado ({} bytes)", self.archivo, imagen.len()));
            }
            if !espera::hasta(15_000_000, || self.estado_del_firmware().is_ok_and(|e| e == FIRMWARE_LISTO)) {
                return Err(Fallo::nuevo(Causa::PlazoVencido, "el firmware no quedó listo"));
            }
        }
        self.sitio = 0;
        self.fin = m.puertos;
        self.de_datos = if m.nuevo { u32::MAX } else { 0xFFFE };
        self.siguiente_escribir = self.primero();
        self.siguiente_leer = self.primero();
        self.lleno = false;
        self.aparato.vincular_interrupcion(&self.avisos, AVISO_INTERRUPCION)?;
        self.aparato.escribir8(m.mascara_int, m.interrupciones)
    }

    /// El primer puerto de datos: en los viejos el 0 es el de las órdenes.
    fn primero(&self) -> u32 {
        u32::from(!self.mapa.nuevo)
    }

    /// La ROM pide la imagen por tramos.
    fn descargar(&mut self, imagen: &[u8]) -> Result<(), Fallo> {
        let m = self.mapa;
        let mut bufer = vec![0u8; TRAMO_MAXIMO.div_ceil(BLOQUE) * BLOQUE];
        let (mut donde, mut enviado, mut reintentos) = (0usize, 0usize, 0);
        loop {
            let lista = || self.aparato.leer8(m.listo_rom).is_ok_and(|v| v & LISTA_PARA_CARGAR == LISTA_PARA_CARGAR);
            if !espera::hasta(20_000, lista) {
                return Err(Fallo::plazo("la ROM no está lista para el siguiente tramo"));
            }
            if donde >= imagen.len() {
                return Ok(());
            }
            let mut pide = 0usize;
            espera::hasta(20_000, || {
                let bajo = self.aparato.leer8(m.base).unwrap_or(0);
                let alto = self.aparato.leer8(m.base + 1).unwrap_or(0);
                pide = usize::from(u16::from_le_bytes([bajo, alto]));
                pide != 0
            });
            if pide == 0 {
                return Ok(());
            }
            if pide > TRAMO_MAXIMO {
                return Err(Fallo::protocolo(format!("la ROM pide un tramo de {pide} bytes en la posición {donde}")));
            }
            if pide & 1 != 0 {
                // Error de CRC: se le manda otra vez el último.
                reintentos += 1;
                if reintentos > 2 || enviado == 0 {
                    return Err(Fallo::protocolo(format!("la ROM no acepta el tramo anterior a la posición {donde}")));
                }
            } else {
                reintentos = 0;
                let largo = pide.min(imagen.len() - donde);
                let tramo = imagen.get(donde..donde + largo).ok_or_else(|| Fallo::protocolo("tramo fuera de la imagen"))?;
                enviado = largo.div_ceil(BLOQUE) * BLOQUE;
                bufer.fill(0);
                if let Some(d) = bufer.get_mut(..largo) {
                    d.copy_from_slice(tramo);
                }
                donde += largo;
            }
            self.escribir_puerto(self.puertos, bufer.get(..enviado).unwrap_or(&[]))?;
        }
    }

    // --- Puertos ------------------------------------------------------------------------------------

    /// Lee `largo` bytes de un puerto y reparte lo que venga.
    fn leer_puerto(&mut self, direccion: u32, largo: usize, salida: &mut Recogido) {
        if largo <= 4 || largo > RECEPCION_MAXIMA {
            salida.notas.push(format!("el chip anuncia {largo} bytes en un puerto"));
            return;
        }
        let mut b = vec![0u8; largo.div_ceil(BLOQUE) * BLOQUE];
        if let Err(f) = self.aparato.leer(direccion, &mut b, true) {
            salida.notas.push(f.en("leer un puerto").texto);
            let _ = self.cambiar(CONFIGURACION, TIRAR_ESCRITURA);
            return;
        }
        let dice = usize::from(hc::le16(&b, 0));
        let clase = hc::le16(&b, 2);
        let Some(d) = b.get(4..dice).map(<[u8]>::to_vec) else {
            salida.notas.push(format!("paquete con largo {dice} en un puerto de {largo}"));
            return;
        };
        match clase {
            CLASE_DATOS => salida.datos.push(d),
            CLASE_ORDEN => salida.respuestas.push(d),
            CLASE_AVISO => salida.avisos.push(d),
            otra => salida.notas.push(format!("paquete de clase {otra}")),
        }
    }

    /// Un mapa de puertos, de los registros leídos.
    fn mapa_de(&self, r: &[u8], donde: usize) -> u32 {
        let v = hc::le32(r, donde);
        if self.mapa.nuevo { v } else { v & 0xFFFF }
    }

    fn largo_de(r: &[u8], p0: usize, puerto: u32) -> usize {
        usize::from(hc::le16(r, p0 + 2 * puerto as usize))
    }

    /// Lee los registros de una vez y atiende lo que digan. Devuelve si había
    /// algo.
    fn recorrer(&mut self, salida: &mut Recogido) -> bool {
        let m = self.mapa;
        let mut r = vec![0u8; m.registros];
        if let Err(f) = self.aparato.leer(0, &mut r, true) {
            if !self.aparato.ausente() {
                salida.notas.push(f.en("leer los registros").texto);
            }
            return false;
        }
        let causas = hc::u8_en(&r, m.estado_int);
        if causas == 0 {
            return false;
        }
        if causas & HAY_RESPUESTA != 0 && m.nuevo {
            let largo = usize::from(hc::le16(&r, m.largo_respuesta));
            self.leer_puerto(self.puertos | PUERTO_ORDENES, largo, salida);
        }
        if causas & HAY_SITIO != 0 {
            self.sitio = self.mapa_de(&r, m.mapa_escribir);
            if self.lleno && self.sitio & self.de_datos != 0 {
                self.lleno = false;
                salida.hay_lugar = true;
            }
        }
        if causas & HAY_QUE_LEER != 0 {
            let mut pendientes = self.mapa_de(&r, m.mapa_leer);
            // El puerto de órdenes de los viejos, primero.
            if !m.nuevo && pendientes & 1 != 0 {
                pendientes &= !1;
                self.leer_puerto(self.puertos, Sdio::largo_de(&r, m.largo_p0, 0), salida);
            }
            for _ in 0..m.puertos {
                let p = self.siguiente_leer;
                if pendientes & 1u32.checked_shl(p).unwrap_or(0) == 0 {
                    break;
                }
                pendientes &= !(1 << p);
                self.leer_puerto(self.puertos + p, Sdio::largo_de(&r, m.largo_p0, p), salida);
                self.siguiente_leer = if p + 1 == m.puertos { self.primero() } else { p + 1 };
            }
        }
        true
    }

    fn mandar_por_ordenes(&mut self, orden: &[u8]) -> Result<(), Fallo> {
        let mut p = con_cabecera(CLASE_ORDEN, orden);
        p.resize(p.len().div_ceil(BLOQUE) * BLOQUE, 0);
        let donde = if self.mapa.nuevo { self.puertos | PUERTO_ORDENES } else { self.puertos };
        self.escribir_puerto(donde, &p)
    }

    /// Que lo retenido salga aunque no haya otra interrupción.
    fn avisar_lo_retenido(&self) {
        if !self.retenido.vacio() {
            let _ = self.avisos.avisar(AVISO_PENDIENTE, [0; 4]);
        }
    }
}

impl Transporte for Sdio {
    fn mandar(&mut self, orden: &[u8]) -> Result<(), Fallo> {
        self.mandar_por_ordenes(orden)
    }

    fn transmitir(&mut self, paquete: &[u8], marca: u32) -> Result<(), ErrorTx> {
        let mut p = con_cabecera(CLASE_DATOS, paquete);
        if p.len() > ENVIO_MAXIMO {
            return Err(ErrorTx::Medida);
        }
        p.resize(p.len().div_ceil(BLOQUE) * BLOQUE, 0);
        let puerto = self.siguiente_escribir;
        let bit = 1u32.checked_shl(puerto).unwrap_or(0);
        if self.sitio & self.de_datos & bit == 0 {
            self.lleno = true;
            return Err(ErrorTx::ColaLlena);
        }
        self.escribir_puerto(self.puertos + puerto, &p).map_err(|_| ErrorTx::Desconocida)?;
        self.sitio &= !bit;
        self.siguiente_escribir = if puerto + 1 >= self.fin { self.primero() } else { puerto + 1 };
        if marca != 0 {
            self.retenido.enviadas.push((marca, true));
            self.avisar_lo_retenido();
        }
        Ok(())
    }

    fn atender(&mut self, numero: u32, _id: u64, salida: &mut Recogido) {
        salida.juntar(core::mem::take(&mut self.retenido));
        if numero == AVISO_INTERRUPCION {
            self.recorrer(salida);
            if let Err(f) = self.aparato.confirmar_interrupcion() {
                salida.notas.push(f.texto);
            }
        }
    }

    fn sondear(&mut self, salida: &mut Recogido) {
        salida.juntar(core::mem::take(&mut self.retenido));
        self.recorrer(salida);
    }

    fn revisar(&mut self, salida: &mut Recogido) {
        if !self.aparato.ausente() {
            self.sondear(salida);
        }
    }

    fn despertar(&mut self) -> Result<(), Fallo> {
        self.aparato.escribir8(CONFIGURACION, DESPERTAR)?;
        let mut llegado = core::mem::take(&mut self.retenido);
        let bien = espera::hasta(400_000, || self.recorrer(&mut llegado));
        self.retenido = llegado;
        self.avisar_lo_retenido();
        self.aparato.escribir8(CONFIGURACION, 0)?;
        if bien { Ok(()) } else { Err(Fallo::plazo("despertar al chip")) }
    }

    fn dejar_dormir(&mut self, confirmacion: &[u8]) -> Result<(), Fallo> {
        self.mandar_por_ordenes(confirmacion)
    }

    fn bufer(&self) -> u16 {
        if matches!(self.chip, 8897 | 8997) { 4096 } else { 2048 }
    }

    fn fijar_puertos(&mut self, fin: u16) {
        let fin = u32::from(fin);
        if fin <= self.primero() || fin > self.mapa.puertos {
            return;
        }
        self.fin = fin;
        if !self.mapa.nuevo {
            // Los puertos que sobran al final no son de datos.
            self.de_datos = 0xFFFE & ((1u32 << fin) - 1);
        }
        self.siguiente_escribir = self.primero();
    }

    fn busqueda_extendida(&self) -> bool {
        true
    }

    fn firmware(&self) -> &str {
        self.archivo
    }

    fn autentica_el_equipo(&self) -> bool {
        // De los que lleva este módulo, solo el firmware del 8997 por SDIO.
        self.chip == 8997
    }

    fn reiniciar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        self.retenido = Recogido::default();
        self.aparato.reiniciar().map_err(|f| f.en("reiniciar la tarjeta"))?;
        self.encender()?;
        self.cargar(diario)
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut notas = vec!["no se pone el chip en espera: no despierta al equipo por la red".to_string()];
        if let Err(f) = self.aparato.escribir8(self.mapa.mascara_int, 0) {
            notas.push(f.texto);
        }
        if let Err(f) = self.aparato.mantener_encendida(false) {
            notas.push(f.texto);
        }
        notas
    }

    fn reanudar(&mut self, diario: &mut Diario) -> Result<bool, Fallo> {
        self.encender()?;
        if self.estado_del_firmware().is_ok_and(|e| e == FIRMWARE_LISTO) {
            self.aparato.vincular_interrupcion(&self.avisos, AVISO_INTERRUPCION)?;
            self.aparato.escribir8(self.mapa.mascara_int, self.mapa.interrupciones)?;
            self.aparato.confirmar_interrupcion()?;
            return Ok(false);
        }
        self.cargar(diario)?;
        Ok(true)
    }

    fn ausente(&self) -> bool {
        self.aparato.ausente()
    }

    fn describir(&self) -> String {
        format!("SDIO {:04x}:{:04x}, función {}", self.aparato.fabricante(), self.aparato.aparato(), self.aparato.funcion())
    }
}
