//! El protocolo de HID sobre I²C (versión 1.0): el descriptor HID, los
//! registros de órdenes y de datos, el reinicio, la energía y la interrupción
//! por nivel.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use biblioteca::tiempo::{Duracion, Instante};
use controlador::buses::acpi::{AparatoAcpi, Valor};
use controlador::buses::i2c::{AparatoI2c, Tramo};
use controlador::familias::entrada::{Conexion, Reanudacion};
use controlador::modulo::Diario;
use controlador::{Avisos, Causa, Fallo, espera};

use crate::{Datos, Llegada, TipoInforme, Transporte};

const AVISO_INTERRUPCION: u32 = 1;

/// El `_DSM` que da el registro del descriptor HID, revisión 1, función 1.
const GUID_DSM: Option<[u8; 16]> = biblioteca::acpi::uuid("3cdff6f7-4267-4555-ad05-b30a3d8938de");

const BYTES_DESCRIPTOR: usize = 30;
const PLAZO_MS: u32 = 200;
/// Interrupciones fallidas seguidas antes de dejarla callada y reiniciar.
const MAX_ERRORES: u32 = 16;

// Órdenes (byte alto del registro de órdenes).
const REINICIAR: u8 = 0x01;
const PEDIR_INFORME: u8 = 0x02;
const PONER_INFORME: u8 = 0x03;
const ENERGIA: u8 = 0x08;
const ENCENDIDO: u8 = 0x00;
const DORMIDO: u8 = 0x01;

/// Lo que no sigue la especificación, por fabricante y producto (0xffff: todos
/// los de ese fabricante). Fuente en la hoja I-082.
mod rareza {
    /// No avisa al terminar el reinicio.
    pub const SIN_AVISO_DE_REINICIO: u32 = 1 << 0;
    /// Interrumpe sin tener nada y da 0xffff de largo.
    pub const INTERRUPCION_FALSA: u32 = 1 << 1;
    /// Hay que reiniciarlo al despertar.
    pub const REINICIAR_AL_DESPERTAR: u32 = 1 << 2;
    /// Dice un largo de informe imposible.
    pub const LARGO_MALO: u32 = 1 << 3;
    /// No admite otro encendido después del reinicio.
    pub const SIN_ENCENDER_TRAS_REINICIO: u32 = 1 << 4;
    /// No se le puede dormir.
    pub const NO_DORMIR: u32 = 1 << 5;
    /// Tarda en responder después de despertar.
    pub const LENTO_AL_DESPERTAR: u32 = 1 << 6;
    /// Manda basura si no se le enciende otra vez.
    pub const ENCENDER_OTRA_VEZ: u32 = 1 << 7;

    const TABLA: [(u16, u16, u32); 14] = [
        (0x0911, 0x5288, SIN_AVISO_DE_REINICIO | LARGO_MALO), // Hantick
        (0x103c, 0x184f, SIN_AVISO_DE_REINICIO),              // ITE
        (0x048d, 0x83db, SIN_AVISO_DE_REINICIO),
        (0x048d, 0x837a, LARGO_MALO),
        (0x2386, 0x3118, SIN_AVISO_DE_REINICIO), // Raydium
        (0x044e, 0xffff, REINICIAR_AL_DESPERTAR), // ALPS
        (0x06cb, 0x7a13, REINICIAR_AL_DESPERTAR), // Synaptics
        (0x06cb, 0xce17, REINICIAR_AL_DESPERTAR),
        (0x0488, 0x1063, NO_DORMIR), // Cirque
        (0x0488, 0xd0c1, SIN_AVISO_DE_REINICIO),
        (0x6243, 0xffff, ENCENDER_OTRA_VEZ), // QTEC
        (0x04f3, 0xffff, SIN_ENCENDER_TRAS_REINICIO | INTERRUPCION_FALSA), // ELAN
        (0x27c6, 0x0d42, LENTO_AL_DESPERTAR), // Goodix
        (0x36b6, 0xc001, SIN_AVISO_DE_REINICIO), // BLTP
    ];

    pub fn de(fabricante: u16, producto: u16) -> u32 {
        TABLA.iter().filter(|r| r.0 == fabricante && (r.1 == 0xffff || r.1 == producto)).fold(0, |a, r| a | r.2)
    }
}

/// El descriptor HID (30 bytes, en el orden en que la máquina los manda).
#[derive(Clone, Copy)]
struct DescriptorHid {
    largo_informes: u16,
    registro_informes: u16,
    registro_entrada: u16,
    mayor_entrada: u16,
    registro_salida: u16,
    mayor_salida: u16,
    registro_ordenes: u16,
    registro_datos: u16,
    fabricante: u16,
    producto: u16,
    version: u16,
}

impl DescriptorHid {
    fn leer(b: &[u8; BYTES_DESCRIPTOR]) -> Result<DescriptorHid, Fallo> {
        let w = |i: usize| u16::from_le_bytes([b[i], b[i + 1]]);
        if usize::from(w(0)) < BYTES_DESCRIPTOR || w(2) != 0x0100 {
            return Err(Fallo::protocolo(format!("el descriptor HID no es de la versión 1.00: mide {} y dice {:#06x}", w(0), w(2))));
        }
        let d = DescriptorHid {
            largo_informes: w(4),
            registro_informes: w(6),
            registro_entrada: w(8),
            mayor_entrada: w(10),
            registro_salida: w(12),
            mayor_salida: w(14),
            registro_ordenes: w(16),
            registro_datos: w(18),
            fabricante: w(20),
            producto: w(22),
            version: w(24),
        };
        if d.largo_informes == 0 || d.mayor_entrada < 2 {
            return Err(Fallo::protocolo(format!(
                "el descriptor HID no tiene sentido: informes de {} bytes, entrada de {}",
                d.largo_informes, d.mayor_entrada
            )));
        }
        Ok(d)
    }
}

pub struct I2c {
    aparato: Box<dyn AparatoI2c>,
    avisos: Avisos,
    d: DescriptorHid,
    rarezas: u32,
    /// Se espera el informe vacío que confirma un reinicio.
    reiniciando: bool,
    errores: u32,
    reintento: Option<Instante>,
    ausente: bool,
    suspendido: bool,
}

/// El registro donde está el descriptor HID: lo dice su `_DSM` o, en los que se
/// describen con propiedades, `hid-descr-addr`.
fn registro_del_descriptor(acpi: &dyn AparatoAcpi, diario: &mut Diario) -> Result<u16, Fallo> {
    let Some(guid) = GUID_DSM else {
        return Err(Fallo::protocolo("el identificador del _DSM está mal escrito"));
    };
    let entero = |v: Valor| match v {
        Valor::Entero(n) => u16::try_from(n).ok(),
        _ => None,
    };
    match acpi.dsm(guid, 1, 1, Valor::Paquete(Vec::new())) {
        Ok(v) => {
            if let Some(n) = entero(v) {
                return Ok(n);
            }
            diario.anotar("su _DSM no dio un registro");
        }
        Err(f) => diario.anotar(format!("su _DSM falló: {}", f)),
    }
    let propiedad = acpi.propiedad("hid-descr-addr")?;
    propiedad.and_then(entero).ok_or_else(|| {
        Fallo::protocolo(format!("{}: ni su _DSM ni su _DSD dicen dónde está el descriptor HID", acpi.ruta()))
    })
}

pub fn arrancar(aparato: Box<dyn AparatoI2c>, avisos: Avisos, diario: &mut Diario) -> Result<(I2c, Vec<u8>, Datos), Fallo> {
    let Some(acpi) = aparato.acpi() else {
        return Err(Fallo::no_soportado("un aparato de HID sobre I²C sin descripción del ACPI"));
    };
    let registro = registro_del_descriptor(acpi, diario)?;
    let (ruta, nombre_acpi) = (acpi.ruta(), acpi.hid());
    let mut bytes = [0u8; BYTES_DESCRIPTOR];
    // Uno dormido puede no reconocer su dirección la primera vez.
    if aparato.pedir(&registro.to_le_bytes(), &mut bytes, PLAZO_MS).is_err() {
        espera::pausa_us(500);
        aparato
            .pedir(&registro.to_le_bytes(), &mut bytes, PLAZO_MS)
            .map_err(|f| f.en(&format!("el descriptor HID del registro {:#06x}", registro)))?;
    }
    let d = DescriptorHid::leer(&bytes)?;
    let mut t = I2c {
        rarezas: rareza::de(d.fabricante, d.producto),
        aparato,
        avisos,
        d,
        reiniciando: false,
        errores: 0,
        reintento: None,
        ausente: false,
        suspendido: false,
    };
    diario.anotar(format!(
        "descriptor HID en {:#06x}: {:04x}:{:04x} versión {:#06x}, informes de {} bytes",
        registro, d.fabricante, d.producto, d.version, d.largo_informes
    ));
    t.encender()?;
    t.reiniciar(diario)?;
    let mut informes = alloc::vec![0u8; usize::from(d.largo_informes)];
    t.aparato
        .pedir(&d.registro_informes.to_le_bytes(), &mut informes, PLAZO_MS)
        .map_err(|f| f.en("el descriptor de informes"))?;
    let datos = Datos {
        nombre: format!("{} {:04x}:{:04x}", nombre_acpi, d.fabricante, d.producto),
        fabricante: d.fabricante,
        producto: d.producto,
        version: d.version,
        conexion: Conexion::I2c,
        ruta,
        validez: crate::rarezas::validez(d.fabricante, d.producto),
    };
    Ok((t, informes, datos))
}

impl I2c {
    fn tiene(&self, rareza: u32) -> bool {
        self.rarezas & rareza != 0
    }

    /// Escribe en el registro de órdenes: orden, tipo y número de informe (con un
    /// tercer byte del 15 en adelante) y lo que siga.
    fn orden(&self, orden: u8, tipo: u8, id: u8) -> Vec<u8> {
        let mut bytes = Vec::from(self.d.registro_ordenes.to_le_bytes());
        bytes.push(tipo << 4 | id.min(0x0f));
        bytes.push(orden);
        if id >= 0x0f {
            bytes.push(id);
        }
        bytes
    }

    /// `SET_POWER`: el estado va en el byte bajo.
    fn energia(&self, estado: u8) -> Result<(), Fallo> {
        let mut bytes = Vec::from(self.d.registro_ordenes.to_le_bytes());
        bytes.extend_from_slice(&[estado, ENERGIA]);
        self.aparato.escribir(&bytes, PLAZO_MS)
    }

    fn encender(&mut self) -> Result<(), Fallo> {
        if self.energia(ENCENDIDO).is_err() {
            espera::pausa_us(500);
            self.energia(ENCENDIDO).map_err(|f| f.en("encenderlo"))?;
        }
        // Algunos necesitan un rato aunque la especificación no lo pida.
        espera::pausa_ms(60);
        Ok(())
    }

    /// Lee el registro de entrada: el largo y el informe. `None` si no hay nada
    /// que entregar.
    fn leer_entrada(&mut self) -> Result<Option<Vec<u8>>, Fallo> {
        let mut bytes = alloc::vec![0u8; usize::from(self.d.mayor_entrada)];
        self.aparato.transferir(&mut [Tramo::Leer(&mut bytes)], PLAZO_MS)?;
        let mut largo = usize::from(u16::from_le_bytes([bytes[0], bytes[1]]));
        if largo == 0 {
            return Ok(None);
        }
        if largo == 0xffff && self.tiene(rareza::INTERRUPCION_FALSA) {
            return Ok(Some(Vec::new()));
        }
        if largo < 2 || largo > bytes.len() {
            if !self.tiene(rareza::LARGO_MALO) {
                return Err(Fallo::protocolo(format!("un informe dice medir {} de {} bytes", largo, bytes.len())));
            }
            largo = bytes.len();
        }
        Ok(Some(bytes.get(2..largo).unwrap_or_default().to_vec()))
    }

    /// `RESET` y la espera de su informe vacío. La interrupción aún no está
    /// atada: se mira el registro de entrada.
    fn reiniciar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        let orden = self.orden(REINICIAR, 0, 0);
        self.aparato.escribir(&orden, PLAZO_MS).map_err(|f| f.en("reiniciarlo"))?;
        espera::pausa_ms(100);
        if !self.tiene(rareza::SIN_AVISO_DE_REINICIO) {
            // La especificación le da 5 s; los reales tardan milisegundos.
            let listo = espera::hasta(5_000_000, || matches!(self.leer_entrada(), Ok(None)));
            if !listo {
                diario.avisar("no confirmó el reinicio en 5 s; se sigue");
            }
            self.reiniciando = true;
        }
        if !self.tiene(rareza::SIN_ENCENDER_TRAS_REINICIO) {
            self.encender()?;
        }
        if self.tiene(rareza::ENCENDER_OTRA_VEZ) {
            self.encender()?;
        }
        Ok(())
    }

    /// Lee lo que haya tras un aviso de interrupción y la vuelve a armar.
    fn entrada(&mut self, llegada: &mut Llegada) {
        match self.leer_entrada() {
            Ok(None) => {
                self.errores = 0;
                if self.reiniciando {
                    self.reiniciando = false;
                } else {
                    llegada.notas.push(String::from("el aparato se reinició solo"));
                    llegada.reiniciado = true;
                }
            }
            Ok(Some(informe)) => {
                self.errores = 0;
                // Ya manda datos: la confirmación de antes, si no llegó, no llegará.
                self.reiniciando = false;
                if !informe.is_empty() {
                    llegada.informes.push(informe);
                }
            }
            Err(f) if f.causa == Causa::Ausente => self.ausente = true,
            Err(f) => {
                self.errores = self.errores.saturating_add(1);
                // Se cuenta el primero; los demás solo si persisten.
                if self.errores == 1 || self.errores == MAX_ERRORES {
                    llegada.notas.push(format!("entrada: {} ({} seguidos)", f, self.errores));
                }
                if self.errores >= MAX_ERRORES {
                    // Sin confirmar, la línea queda enmascarada y no inunda.
                    self.reintento = Some(Instante::ahora().mas(Duracion::desde_s(1)));
                    return;
                }
            }
        }
        if let Err(f) = self.aparato.confirmar_interrupcion() {
            llegada.notas.push(format!("no se confirmó la interrupción: {}", f));
        }
    }
}

impl Transporte for I2c {
    fn describir(&self) -> String {
        format!(
            "HID sobre I²C, dirección {:#04x} a {} Hz: {:04x}:{:04x} versión {:#06x}; órdenes en {:#06x}, datos en {:#06x}, \
             entrada en {:#06x} de {} bytes, salida de {}; rarezas {:#x}",
            self.aparato.direccion(),
            self.aparato.velocidad(),
            self.d.fabricante,
            self.d.producto,
            self.d.version,
            self.d.registro_ordenes,
            self.d.registro_datos,
            self.d.registro_entrada,
            self.d.mayor_entrada,
            self.d.mayor_salida,
            self.rarezas
        )
    }

    fn pedir(&mut self, tipo: TipoInforme, id: u8, largo: usize) -> Result<Vec<u8>, Fallo> {
        let mut orden = self.orden(PEDIR_INFORME, tipo as u8, id);
        orden.extend_from_slice(&self.d.registro_datos.to_le_bytes());
        let mut bytes = alloc::vec![0u8; largo.saturating_add(2).min(usize::from(u16::MAX))];
        self.aparato.pedir(&orden, &mut bytes, PLAZO_MS)?;
        let dice = bytes.get(..2).map_or(0, |b| usize::from(u16::from_le_bytes([b[0], b[1]])));
        if dice < 2 {
            return Err(Fallo::protocolo(format!("la característica {} vino sin datos (largo {})", id, dice)));
        }
        Ok(bytes.get(2..dice.min(bytes.len())).unwrap_or_default().to_vec())
    }

    fn poner(&mut self, tipo: TipoInforme, id: u8, datos: &[u8]) -> Result<(), Fallo> {
        let largo = u16::try_from(datos.len().saturating_add(2))
            .map_err(|_| Fallo::nuevo(Causa::Argumento, "un informe demasiado largo"))?;
        let mut bytes = if tipo == TipoInforme::Salida && self.d.mayor_salida != 0 {
            Vec::from(self.d.registro_salida.to_le_bytes())
        } else {
            let mut b = self.orden(PONER_INFORME, tipo as u8, id);
            b.extend_from_slice(&self.d.registro_datos.to_le_bytes());
            b
        };
        bytes.extend_from_slice(&largo.to_le_bytes());
        bytes.extend_from_slice(datos);
        self.aparato.escribir(&bytes, PLAZO_MS)
    }

    fn empezar(&mut self, _mayor: usize) -> Result<(), Fallo> {
        self.aparato.vincular_interrupcion(&self.avisos, AVISO_INTERRUPCION)
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Llegada {
        let mut llegada = Llegada::default();
        if numero == AVISO_INTERRUPCION && !self.suspendido {
            self.entrada(&mut llegada);
        }
        llegada
    }

    fn proximo_plazo(&self) -> Option<Instante> {
        self.reintento
    }

    fn vencer(&mut self, ahora: Instante) -> Llegada {
        let mut llegada = Llegada::default();
        if self.reintento.is_none_or(|r| ahora < r) {
            return llegada;
        }
        self.reintento = None;
        self.errores = 0;
        // Se reinicia y se vuelve a escuchar.
        let orden = self.orden(REINICIAR, 0, 0);
        match self.aparato.escribir(&orden, PLAZO_MS) {
            Ok(()) => {
                espera::pausa_ms(100);
                llegada.reiniciado = true;
            }
            Err(f) => llegada.notas.push(format!("no se pudo reiniciar: {}", f)),
        }
        if let Err(f) = self.aparato.confirmar_interrupcion() {
            llegada.notas.push(format!("no se volvió a armar la interrupción: {}", f));
        }
        llegada
    }

    fn ausente(&self) -> bool {
        self.ausente
    }

    fn suspender(&mut self, despertar: bool) -> Vec<String> {
        self.suspendido = true;
        self.reintento = None;
        let mut notas = Vec::new();
        if !self.tiene(rareza::NO_DORMIR) {
            match self.energia(DORMIDO) {
                Ok(()) => notas.push(String::from("dormido")),
                Err(f) => notas.push(format!("no se durmió: {}", f)),
            }
        }
        if let Some(acpi) = self.aparato.acpi() {
            // Si tiene que despertar al equipo sigue en D0; si no, a D3.
            let r = if despertar { acpi.despertar(true) } else { acpi.fijar_energia(3) };
            if let Err(f) = r {
                notas.push(format!("energía del ACPI: {}", f));
            }
        }
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        let mut r = Reanudacion::default();
        if let Some(acpi) = self.aparato.acpi()
            && let Err(f) = acpi.fijar_energia(0)
        {
            r.notas.push(format!("energía del ACPI: {}", f));
        }
        if self.tiene(rareza::LENTO_AL_DESPERTAR) {
            espera::pausa_ms(1500);
        }
        self.encender()?;
        if self.tiene(rareza::REINICIAR_AL_DESPERTAR) {
            let orden = self.orden(REINICIAR, 0, 0);
            self.aparato.escribir(&orden, PLAZO_MS)?;
            espera::pausa_ms(100);
            self.reiniciando = !self.tiene(rareza::SIN_AVISO_DE_REINICIO);
            r.retomado = true;
        }
        self.suspendido = false;
        self.errores = 0;
        // Lo que se hubiera acumulado mientras estaba quieto.
        let _ = self.aparato.confirmar_interrupcion();
        Ok(r)
    }
}

impl Drop for I2c {
    fn drop(&mut self) {
        if !self.ausente {
            let _ = self.energia(DORMIDO);
        }
    }
}
