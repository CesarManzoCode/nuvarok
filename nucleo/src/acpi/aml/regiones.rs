//! Regiones de operación y campos (ACPI 6.x, 5.5.2.4 y 19.6.48).
//!
//! El núcleo atiende por sí mismo SystemMemory, SystemIO, PCI_Config y las
//! regiones de tabla (`DataTableRegion`). Los demás los atiende un manejador
//! del núcleo (`aml::instalar_manejador`: EmbeddedControl, SystemCMOS, PCC) o
//! un controlador de modo usuario (`aml::agregar_servidor`: SMBus, IPMI,
//! GeneralPurposeIO, GenericSerialBus y los del fabricante). Sin nadie, el
//! acceso es un error que se registra.
//!
//! Al controlador de usuario se le pide con el intérprete suelto
//! (`Interprete::ceder`): puede evaluar AML mientras atiende.
//!
//! Un campo se lee y se escribe en accesos del ancho que pide su AccessType,
//! alineados a ese ancho desde el inicio de la región, con la regla de
//! actualización para los bits que no son del campo.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::ptr::{read_volatile, write_volatile};

use comun::aparatos_acpi::operacion_espacio;
use comun::llamadas::Cache;
use comun::recursos_acpi;

use super::espacio::IdNodo;
use super::interprete::Interprete;
use super::nombres::NombreAml;
use super::objetos::{Campo, CampoBufer, ClaseCampo, Dato, DirPci, EstadoPci, Objeto, prestar, prestar_mut};
use super::operaciones::{self, extraer_bits, insertar_bits, mascara_bits};
use super::ErrorAml;
use crate::cpu::registros::{
    entrada_puerto_8, entrada_puerto_16, entrada_puerto_32, salida_puerto_8, salida_puerto_16, salida_puerto_32,
};
use crate::memoria::zona_nucleo::mapear_mmio;
use crate::memoria::{DirFisica, esta_en_mapa_directo, fisica_a_virtual};

/// Espacios de dirección de las regiones (ACPI 6.x, tabla 5.x de RegionSpace).
pub mod espacios {
    pub const MEMORIA: u8 = 0x00;
    pub const ES: u8 = 0x01;
    pub const CONFIG_PCI: u8 = 0x02;
    pub const CONTROLADOR_EMBEBIDO: u8 = 0x03;
    pub const SMBUS: u8 = 0x04;
    pub const CMOS: u8 = 0x05;
    pub const BAR_PCI: u8 = 0x06;
    pub const IPMI: u8 = 0x07;
    pub const GPIO: u8 = 0x08;
    pub const BUS_SERIE_GENERICO: u8 = 0x09;
    pub const PCC: u8 = 0x0A;
    pub const PRM: u8 = 0x0B;
    /// Regiones de `DataTableRegion` (número interno, fuera del rango de la especificación).
    pub const TABLA_DATOS: u8 = 0x7E;
    pub const HARDWARE_FIJO: u8 = 0x7F;

    /// Nombre del espacio, para los mensajes.
    pub const fn nombre(espacio: u8) -> &'static str {
        match espacio {
            MEMORIA => "SystemMemory",
            ES => "SystemIO",
            CONFIG_PCI => "PCI_Config",
            CONTROLADOR_EMBEBIDO => "EmbeddedControl",
            SMBUS => "SMBus",
            CMOS => "SystemCMOS",
            BAR_PCI => "PciBarTarget",
            IPMI => "IPMI",
            GPIO => "GeneralPurposeIO",
            BUS_SERIE_GENERICO => "GenericSerialBus",
            PCC => "PCC",
            PRM => "PlatformRtMechanism",
            TABLA_DATOS => "DataTable",
            HARDWARE_FIJO => "FFixedHW",
            0x80..=0xFF => "del fabricante",
            _ => "reservado",
        }
    }

    /// `true` si el núcleo atiende este espacio sin manejador.
    pub const fn propio_del_nucleo(espacio: u8) -> bool {
        matches!(espacio, MEMORIA | ES | CONFIG_PCI | TABLA_DATOS)
    }

    /// `true` si los campos de este espacio son transacciones de búfer.
    pub const fn por_bufer(espacio: u8) -> bool {
        matches!(espacio, SMBUS | IPMI | BUS_SERIE_GENERICO | PRM)
    }
}

/// Un acceso a una región que atiende un manejador.
pub struct AccesoRegion<'a> {
    pub espacio: u8,
    /// Base de la región más el desplazamiento del acceso, en bytes.
    pub direccion: u64,
    /// Base de la región (en PCC, el número de subespacio).
    pub base: u64,
    /// Ancho del acceso en bits (8, 16, 32 o 64); 0 en las transacciones de búfer.
    pub ancho_bits: u8,
    /// AccessAttrib del campo (protocolo de SMBus o de GenericSerialBus).
    pub atributo: u8,
    /// AccessLength de ExtendedAccessField.
    pub largo_acceso: u8,
    /// Descriptor de `Connection` del campo, si tiene (GPIO, GenericSerialBus).
    pub conexion: Option<&'a [u8]>,
    /// Ruta del objeto donde se declaró la región.
    pub dueno: &'a str,
}

/// Atiende un espacio de regiones que el núcleo no atiende por sí mismo.
pub trait ManejadorRegion: Send {
    /// Lee `acceso.ancho_bits` bits.
    fn leer(&mut self, acceso: &AccesoRegion<'_>) -> Result<u64, ErrorAml>;
    /// Escribe `acceso.ancho_bits` bits.
    fn escribir(&mut self, acceso: &AccesoRegion<'_>, valor: u64) -> Result<(), ErrorAml>;
    /// Transacción de búfer (SMBus, IPMI, GenericSerialBus, PRM): `datos`
    /// lleva lo que se escribe (vacío al leer) y vuelve con la respuesta.
    fn transferir(&mut self, acceso: &AccesoRegion<'_>, datos: &mut Vec<u8>, escritura: bool) -> Result<(), ErrorAml>;
}

/// Un acceso que se le pide a un controlador de modo usuario
/// (`comun::aparatos_acpi::PedidoEspacio`).
pub struct AccesoServido<'a> {
    pub espacio: u8,
    /// `operacion_espacio::*`.
    pub operacion: u32,
    pub atributo: u8,
    pub largo_acceso: u8,
    pub bits: u32,
    pub direccion: u64,
    pub valor: u64,
    pub conexion: &'a [u8],
    /// Ruta del objeto donde se declaró la región.
    pub dueno: &'a str,
    pub datos: &'a [u8],
}

/// Lo que responde.
pub struct RespuestaServida {
    pub valor: u64,
    pub datos: Vec<u8>,
}

/// Lleva los accesos a un controlador de modo usuario y espera su respuesta,
/// con plazo. Corre sin el intérprete tomado.
pub trait ServidorEspacio: Send + Sync {
    fn pedir(&self, acceso: &AccesoServido<'_>) -> Result<RespuestaServida, ErrorAml>;
}

/// Un controlador que atiende un espacio por un aparato.
pub(super) struct Servidor {
    pub(super) id: u64,
    pub(super) espacio: u8,
    /// Ruta del aparato (el controlador del bus o de los pines).
    pub(super) ruta: String,
    pub(super) atiende: Arc<dyn ServidorEspacio>,
}

/// `true` si `ruta` es `base` o está dentro de ella.
fn esta_dentro(ruta: &str, base: &str) -> bool {
    ruta.strip_prefix(base).is_some_and(|resto| resto.is_empty() || resto.starts_with('.'))
}

/// Datos de una región que hacen falta para accederla.
struct DatosRegion {
    espacio: u8,
    base: u64,
    largo: u64,
    tabla: Option<&'static [u8]>,
}

/// Bits de un entero según el ancho de la DSDT.
fn bits_entero(entero_32: bool) -> u64 {
    if entero_32 { 32 } else { 64 }
}

impl Interprete {
    fn campo(&self, id: IdNodo) -> Result<Campo, ErrorAml> {
        match self.espacio.objeto(id) {
            Some(Objeto::Campo(c)) => Ok(c.clone()),
            _ => Err(fallo!(NoEncontrado, "el campo ya no existe")),
        }
    }

    fn datos_region(&self, id: IdNodo) -> Result<DatosRegion, ErrorAml> {
        match self.espacio.objeto(id) {
            Some(Objeto::Region(r)) => Ok(DatosRegion {
                espacio: r.espacio,
                base: r.base,
                largo: r.largo,
                tabla: r.datos,
            }),
            _ => Err(fallo!(NoEncontrado, "la región de un campo ya no existe")),
        }
    }

    /// Ancho de cada acceso del campo, en bytes.
    fn ancho_acceso(&self, campo: &Campo) -> Result<u8, ErrorAml> {
        Ok(match campo.acceso {
            1 | 5 => 1,
            2 => 2,
            3 => 4,
            4 => 8,
            0 => {
                // AnyAcc: el acceso más chico, alineado, que cubra todo el campo;
                // si ninguno lo cubre, de a un byte.
                let maximo = match &campo.clase {
                    ClaseCampo::Region(r) | ClaseCampo::Banco { region: r, .. } => {
                        match self.datos_region(*r)?.espacio {
                            super::espacios::ES | super::espacios::CONFIG_PCI => 4,
                            _ => 8,
                        }
                    }
                    ClaseCampo::Indice { .. } => 4,
                };
                let ultimo_bit = campo.bit_inicio.saturating_add(campo.bits.saturating_sub(1));
                [1u8, 2, 4, 8]
                    .into_iter()
                    .filter(|&a| a <= maximo)
                    .find(|&a| {
                        let bits = u64::from(a) * 8;
                        campo.bit_inicio / bits == ultimo_bit / bits
                    })
                    .unwrap_or(1)
            }
            otro => return Err(fallo!(Formato, "AccessType de campo no válido ({})", otro)),
        })
    }

    // --- Campos ---------------------------------------------------------------------------

    /// Lee un campo de una región.
    pub(super) fn leer_campo(&mut self, id: IdNodo) -> Result<Dato, ErrorAml> {
        // Un IndexField o un BankField vuelve a entrar aquí por su índice o su banco.
        self.comprobar_pila()?;
        let campo = self.campo(id)?;
        if let ClaseCampo::Region(region) = campo.clase {
            let espacio = self.datos_region(region)?.espacio;
            if super::espacios::por_bufer(espacio) {
                return self.transferir_campo(&campo, region, None);
            }
            if espacio == super::espacios::GPIO {
                let valor = self.acceder_pines(id, &campo, region, None)?;
                return Ok(Dato::Entero(valor));
            }
        }
        if campo.bits == 0 {
            return Ok(Dato::Entero(0));
        }
        if campo.bloqueo {
            self.tomar_global_campo(id)?;
        }
        let resultado = self.leer_bits_campo(&campo);
        if campo.bloqueo {
            self.liberar_global();
        }
        let bytes = resultado.map_err(|e| self.con_ruta(e, id))?;
        Ok(self.dato_de_bits(bytes, campo.bits))
    }

    /// Escribe un campo de una región.
    pub(super) fn escribir_campo(&mut self, id: IdNodo, valor: Dato) -> Result<(), ErrorAml> {
        self.comprobar_pila()?;
        let campo = self.campo(id)?;
        if let ClaseCampo::Region(region) = campo.clase {
            let espacio = self.datos_region(region)?.espacio;
            if super::espacios::por_bufer(espacio) {
                return self.transferir_campo(&campo, region, Some(valor)).map(|_| ());
            }
            if espacio == super::espacios::GPIO {
                let valor = self.a_entero(valor)?;
                return self.acceder_pines(id, &campo, region, Some(valor)).map(|_| ());
            }
        }
        if campo.bits == 0 {
            return Ok(());
        }
        let fuente = self.bits_de_valor(valor, campo.bits)?;
        if campo.bloqueo {
            self.tomar_global_campo(id)?;
        }
        let resultado = self.escribir_bits_campo(&campo, &fuente);
        if campo.bloqueo {
            self.liberar_global();
        }
        resultado.map_err(|e| self.con_ruta(e, id))
    }

    /// Toma el candado global para un campo con `Lock` (sin plazo, como dice
    /// la especificación; el límite propio de espera lo pone `adquirir_global`).
    fn tomar_global_campo(&mut self, id: IdNodo) -> Result<(), ErrorAml> {
        if self.adquirir_global(0xFFFF)? {
            Ok(())
        } else {
            Err(fallo!(
                TiempoAgotado,
                "no se pudo tomar el candado global para el campo {}",
                self.espacio.ruta(id)
            ))
        }
    }

    /// Agrega la ruta del campo al detalle de un error de acceso.
    fn con_ruta(&self, mut error: ErrorAml, id: IdNodo) -> ErrorAml {
        error.detalle = alloc::format!("{} (campo {})", error.detalle, self.espacio.ruta(id));
        error
    }

    /// Un valor de `bits` bits: entero si cabe en un entero, búfer si no.
    fn dato_de_bits(&self, bytes: Vec<u8>, bits: u64) -> Dato {
        if bits <= bits_entero(self.entero_32) {
            let v = bytes
                .iter()
                .take(8)
                .rev()
                .fold(0u64, |acumulado, &b| (acumulado << 8) | u64::from(b));
            Dato::Entero(v)
        } else {
            Dato::bufer(bytes)
        }
    }

    /// Los bytes de un valor para escribir un campo de `bits` bits (lo que
    /// sobra se corta y lo que falta queda en cero).
    fn bits_de_valor(&mut self, valor: Dato, bits: u64) -> Result<Vec<u8>, ErrorAml> {
        let valor = self.resolver(valor)?;
        let mut fuente = operaciones::bytes_en_cero(bits.div_ceil(8))?;
        match &valor {
            Dato::Entero(v) => {
                let bytes = v.to_le_bytes();
                let n = fuente.len().min(8);
                fuente[..n].copy_from_slice(&bytes[..n]);
            }
            Dato::Bufer(b) | Dato::Cadena(b) => {
                let bytes = prestar(b)?;
                let n = fuente.len().min(bytes.len());
                fuente[..n].copy_from_slice(&bytes[..n]);
            }
            otro => {
                return Err(fallo!(TipoInvalido, "no se puede escribir un {} en un campo", otro.nombre_tipo()));
            }
        }
        Ok(fuente)
    }

    fn leer_bits_campo(&mut self, campo: &Campo) -> Result<Vec<u8>, ErrorAml> {
        let ancho = self.ancho_acceso(campo)?;
        let bits_ancho = u64::from(ancho) * 8;
        let fin_bits = campo
            .bit_inicio
            .checked_add(campo.bits)
            .ok_or_else(|| fallo!(FueraDeRango, "campo de largo imposible"))?;
        let mut resultado = operaciones::bytes_en_cero(campo.bits.div_ceil(8))?;
        let mut desplazamiento = (campo.bit_inicio / bits_ancho) * u64::from(ancho);
        while desplazamiento * 8 < fin_bits {
            let inicio_dato = desplazamiento * 8;
            let valor = self.leer_dato_campo(campo, desplazamiento, ancho)?;
            let a = inicio_dato.max(campo.bit_inicio);
            let b = (inicio_dato + bits_ancho).min(fin_bits);
            let parte = (valor >> (a - inicio_dato)) & mascara_bits(b - a);
            insertar_bits(&mut resultado, a - campo.bit_inicio, parte, (b - a) as u32);
            desplazamiento += u64::from(ancho);
        }
        Ok(resultado)
    }

    fn escribir_bits_campo(&mut self, campo: &Campo, fuente: &[u8]) -> Result<(), ErrorAml> {
        let ancho = self.ancho_acceso(campo)?;
        let bits_ancho = u64::from(ancho) * 8;
        let mascara_dato = mascara_bits(bits_ancho);
        let fin_bits = campo
            .bit_inicio
            .checked_add(campo.bits)
            .ok_or_else(|| fallo!(FueraDeRango, "campo de largo imposible"))?;
        let mut desplazamiento = (campo.bit_inicio / bits_ancho) * u64::from(ancho);
        while desplazamiento * 8 < fin_bits {
            let inicio_dato = desplazamiento * 8;
            let a = inicio_dato.max(campo.bit_inicio);
            let b = (inicio_dato + bits_ancho).min(fin_bits);
            let corrimiento = a - inicio_dato;
            let parte = extraer_bits(fuente, a - campo.bit_inicio, (b - a) as u32) << corrimiento;
            let mascara_campo = mascara_bits(b - a) << corrimiento;
            let nuevo = if mascara_campo == mascara_dato {
                parte
            } else {
                match campo.actualizacion {
                    // Preserve: los demás bits quedan como estaban.
                    0 => {
                        let viejo = self.leer_dato_campo(campo, desplazamiento, ancho)?;
                        (viejo & !mascara_campo) | parte
                    }
                    // WriteAsOnes.
                    1 => (mascara_dato & !mascara_campo) | parte,
                    // WriteAsZeros.
                    _ => parte,
                }
            };
            self.escribir_dato_campo(campo, desplazamiento, ancho, nuevo & mascara_dato)?;
            desplazamiento += u64::from(ancho);
        }
        Ok(())
    }

    /// Lee un acceso del campo en `desplazamiento` bytes desde el inicio de su región.
    fn leer_dato_campo(&mut self, campo: &Campo, desplazamiento: u64, ancho: u8) -> Result<u64, ErrorAml> {
        match &campo.clase {
            ClaseCampo::Region(region) => self.leer_region(*region, desplazamiento, ancho, campo),
            ClaseCampo::Banco { region, banco, valor } => {
                self.guardar_en_nodo(*banco, Dato::Entero(*valor))?;
                self.leer_region(*region, desplazamiento, ancho, campo)
            }
            ClaseCampo::Indice { indice, datos } => {
                self.guardar_en_nodo(*indice, Dato::Entero(desplazamiento))?;
                let dato = self.valor_nodo(*datos)?;
                self.a_entero(dato)
            }
        }
    }

    fn escribir_dato_campo(&mut self, campo: &Campo, desplazamiento: u64, ancho: u8, valor: u64) -> Result<(), ErrorAml> {
        match &campo.clase {
            ClaseCampo::Region(region) => self.escribir_region(*region, desplazamiento, ancho, valor, campo),
            ClaseCampo::Banco { region, banco, valor: banco_valor } => {
                self.guardar_en_nodo(*banco, Dato::Entero(*banco_valor))?;
                self.escribir_region(*region, desplazamiento, ancho, valor, campo)
            }
            ClaseCampo::Indice { indice, datos } => {
                self.guardar_en_nodo(*indice, Dato::Entero(desplazamiento))?;
                self.guardar_en_nodo(*datos, Dato::Entero(valor))
            }
        }
    }

    /// Campo de un espacio de transacciones de búfer: se entrega el búfer al
    /// manejador. Al escribir, la respuesta vuelve al búfer de origen (así lo
    /// lee el firmware después de `Store(BUFF, CAMPO)`).
    fn transferir_campo(&mut self, campo: &Campo, region: IdNodo, valor: Option<Dato>) -> Result<Dato, ErrorAml> {
        let datos_region = self.datos_region(region)?;
        let (mut datos, origen) = match valor {
            Some(v) => {
                let v = self.resolver(v)?;
                let bytes = operaciones::bufer_implicito(&v, self.entero_32)?;
                let origen = match v {
                    Dato::Bufer(b) => Some(b),
                    _ => None,
                };
                (bytes, origen)
            }
            None => (Vec::new(), None),
        };
        let escritura = origen.is_some() || !datos.is_empty();
        let direccion = datos_region
            .base
            .checked_add(campo.bit_inicio / 8)
            .ok_or_else(|| fallo!(FueraDeRango, "dirección de campo imposible"))?;
        let dueno = self.ruta_dueno(region);
        let conexion = campo.conexion.clone();
        let conexion = conexion.as_deref().map(|v| v.as_slice());
        if let Some(servidor) = self.servidor_para(region, datos_region.espacio, conexion) {
            let acceso = AccesoServido {
                espacio: datos_region.espacio,
                operacion: if escritura { operacion_espacio::TRANSFERIR } else { operacion_espacio::RECIBIR },
                atributo: campo.atributo,
                largo_acceso: campo.largo_acceso,
                bits: 0,
                direccion,
                valor: 0,
                conexion: conexion.unwrap_or(&[]),
                dueno: &dueno,
                datos: &datos,
            };
            let respuesta = self.pedir_a_servidor(campo.bloqueo, &servidor, &acceso)?;
            self.comprobar_largo_respuesta(respuesta.datos.len())?;
            if let Some(b) = origen {
                *prestar_mut(&b)? = respuesta.datos.clone();
            }
            return Ok(Dato::bufer(respuesta.datos));
        }
        if !self.manejadores.contains_key(&datos_region.espacio) {
            return Err(self.sin_manejador(region, datos_region.espacio));
        }
        let Some(manejador) = self.manejadores.get_mut(&datos_region.espacio) else {
            return Err(fallo!(Interno, "el manejador del espacio {:#04x} desapareció", datos_region.espacio));
        };
        let acceso = AccesoRegion {
            espacio: datos_region.espacio,
            direccion,
            base: datos_region.base,
            ancho_bits: 0,
            atributo: campo.atributo,
            largo_acceso: campo.largo_acceso,
            conexion: campo.conexion.as_deref().map(|v| v.as_slice()),
            dueno: &dueno,
        };
        manejador.transferir(&acceso, &mut datos, escritura)?;
        self.comprobar_largo_respuesta(datos.len())?;
        if let Some(b) = origen {
            *prestar_mut(&b)? = datos.clone();
        }
        Ok(Dato::bufer(datos))
    }

    /// Lee (`escribir` = `None`) o escribe un campo de GeneralPurposeIO: cada
    /// bit es un pin de la conexión.
    fn acceder_pines(&mut self, id: IdNodo, campo: &Campo, region: IdNodo, escribir: Option<u64>) -> Result<u64, ErrorAml> {
        if campo.bits == 0 {
            return Ok(0);
        }
        if campo.bits > 64 {
            return Err(fallo!(FueraDeRango, "el campo {} tiene {} pines; se admiten 64", self.espacio.ruta(id), campo.bits));
        }
        let dueno = self.ruta_dueno(region);
        let conexion = campo.conexion.clone();
        let Some(bytes) = conexion.as_deref().map(|v| v.as_slice()) else {
            return Err(fallo!(Formato, "el campo {} no tiene Connection a unos pines", self.espacio.ruta(id)));
        };
        let Some(servidor) = self.servidor_para(region, super::espacios::GPIO, Some(bytes)) else {
            return Err(self.sin_manejador(region, super::espacios::GPIO));
        };
        let mascara = mascara_bits(campo.bits);
        let acceso = AccesoServido {
            espacio: super::espacios::GPIO,
            operacion: if escribir.is_some() { operacion_espacio::ESCRIBIR } else { operacion_espacio::LEER },
            atributo: campo.atributo,
            largo_acceso: campo.largo_acceso,
            bits: campo.bits as u32,
            direccion: campo.pin_conexion,
            valor: escribir.unwrap_or(0) & mascara,
            conexion: bytes,
            dueno: &dueno,
            datos: &[],
        };
        let respuesta = self.pedir_a_servidor(campo.bloqueo, &servidor, &acceso).map_err(|e| self.con_ruta(e, id))?;
        Ok(respuesta.valor & mascara)
    }

    /// Quién atiende los accesos de un campo: con `Connection`, el
    /// controlador que nombra su ResourceSource (buscado desde donde se
    /// declaró la región); sin ella, el aparato que contiene la región. Un
    /// IPMI único atiende también las regiones declaradas fuera de él.
    pub(super) fn servidor_para(&self, region: IdNodo, espacio: u8, conexion: Option<&[u8]>) -> Option<Arc<dyn ServidorEspacio>> {
        self.indice_servidor(region, espacio, conexion).map(|i| self.servidores[i].atiende.clone())
    }

    pub(super) fn indice_servidor(&self, region: IdNodo, espacio: u8, conexion: Option<&[u8]>) -> Option<usize> {
        if !self.servidores.iter().any(|s| s.espacio == espacio) {
            return None;
        }
        let ambito = self.espacio.padre(region)?;
        let origen = conexion
            .and_then(|c| recursos_acpi::recursos(c).next())
            .and_then(Result::ok)
            .and_then(|r| r.origen().map(|o| String::from(o.ruta)));
        if let Some(origen) = origen {
            let nombre = NombreAml::desde_texto(&origen).ok()?;
            let ruta = self.espacio.ruta(self.buscar(ambito, &nombre)?);
            return self.servidores.iter().position(|s| s.espacio == espacio && s.ruta == ruta);
        }
        let dueno = self.espacio.ruta(ambito);
        let mut del_espacio = self.servidores.iter().enumerate().filter(|(_, s)| s.espacio == espacio);
        if let Some((i, _)) = del_espacio.clone().find(|(_, s)| esta_dentro(&dueno, &s.ruta)) {
            return Some(i);
        }
        if espacio == super::espacios::IPMI
            && let (Some((i, _)), None) = (del_espacio.next(), del_espacio.next())
        {
            return Some(i);
        }
        None
    }

    /// Le pide un acceso al controlador, con el intérprete suelto.
    fn pedir_a_servidor(
        &mut self,
        con_candado_global: bool,
        servidor: &Arc<dyn ServidorEspacio>,
        acceso: &AccesoServido<'_>,
    ) -> Result<RespuestaServida, ErrorAml> {
        self.comprobar_plazo()?;
        if con_candado_global && !self.adquirir_global(0xFFFF)? {
            return Err(fallo!(TiempoAgotado, "no se pudo tomar el candado global para el campo"));
        }
        let respuesta = self.ceder(|| servidor.pedir(acceso));
        if con_candado_global {
            self.liberar_global();
        }
        respuesta?
    }

    fn comprobar_largo_respuesta(&self, largo: usize) -> Result<(), ErrorAml> {
        operaciones::comprobar_largo(largo)
    }

    /// Ruta del objeto donde se declaró una región.
    fn ruta_dueno(&self, region: IdNodo) -> String {
        match self.espacio.padre(region) {
            Some(p) => self.espacio.ruta(p),
            None => String::from("\\"),
        }
    }

    fn sin_manejador(&self, region: IdNodo, espacio: u8) -> ErrorAml {
        let ruta = self.espacio.ruta(region);
        crate::error!(
            "AML: acceso a la región {} del espacio {} ({:#04x}), que no tiene manejador",
            ruta,
            super::espacios::nombre(espacio),
            espacio
        );
        fallo!(
            SinManejador,
            "la región {} es del espacio {} ({:#04x}) y no hay manejador instalado",
            ruta,
            super::espacios::nombre(espacio),
            espacio
        )
    }

    // --- Campos de búfer --------------------------------------------------------------------

    pub(super) fn leer_campo_bufer(&mut self, campo: &CampoBufer) -> Result<Dato, ErrorAml> {
        let bytes = prestar(&campo.bufer)?;
        Self::comprobar_campo_bufer(campo, bytes.len())?;
        if campo.bits <= bits_entero(self.entero_32) {
            return Ok(Dato::Entero(extraer_bits(&bytes, campo.bit_inicio, campo.bits as u32)));
        }
        let mut salida = operaciones::bytes_en_cero(campo.bits.div_ceil(8))?;
        let mut hecho = 0u64;
        while hecho < campo.bits {
            let n = (campo.bits - hecho).min(64);
            let parte = extraer_bits(&bytes, campo.bit_inicio + hecho, n as u32);
            insertar_bits(&mut salida, hecho, parte, n as u32);
            hecho += n;
        }
        Ok(Dato::bufer(salida))
    }

    pub(super) fn escribir_campo_bufer(&mut self, campo: &CampoBufer, valor: Dato) -> Result<(), ErrorAml> {
        let fuente = self.bits_de_valor(valor, campo.bits)?;
        let mut bytes = prestar_mut(&campo.bufer)?;
        Self::comprobar_campo_bufer(campo, bytes.len())?;
        let mut hecho = 0u64;
        while hecho < campo.bits {
            let n = (campo.bits - hecho).min(64);
            let parte = extraer_bits(&fuente, hecho, n as u32);
            insertar_bits(&mut bytes, campo.bit_inicio + hecho, parte, n as u32);
            hecho += n;
        }
        Ok(())
    }

    fn comprobar_campo_bufer(campo: &CampoBufer, largo_bytes: usize) -> Result<(), ErrorAml> {
        let fin = campo.bit_inicio.checked_add(campo.bits);
        if fin.is_none_or(|f| f > (largo_bytes as u64) * 8) {
            return Err(fallo!(
                FueraDeRango,
                "el campo de búfer (bits {}..+{}) ya no cabe en su búfer de {} bytes",
                campo.bit_inicio,
                campo.bits,
                largo_bytes
            ));
        }
        Ok(())
    }

    // --- Regiones ---------------------------------------------------------------------------

    /// Comprueba que un acceso caiga en la región. Como hacen los sistemas
    /// grandes, se acepta un acceso que pase del largo declarado si no pasa
    /// de ese largo redondeado al ancho del acceso (firmware real declara
    /// regiones de 1 byte con campos de acceso DWord).
    fn comprobar_acceso(&self, region: IdNodo, datos: &DatosRegion, desplazamiento: u64, ancho: u8) -> Result<(), ErrorAml> {
        let ancho = u64::from(ancho);
        let fin = desplazamiento.checked_add(ancho);
        let limite = datos.largo.div_ceil(ancho).saturating_mul(ancho);
        if fin.is_none_or(|f| f > limite) {
            return Err(fallo!(
                FueraDeRango,
                "acceso de {} bytes en +{:#x} fuera de la región {} ({} bytes)",
                ancho,
                desplazamiento,
                self.espacio.ruta(region),
                datos.largo
            ));
        }
        Ok(())
    }

    fn leer_region(&mut self, region: IdNodo, desplazamiento: u64, ancho: u8, campo: &Campo) -> Result<u64, ErrorAml> {
        let datos = self.datos_region(region)?;
        self.comprobar_acceso(region, &datos, desplazamiento, ancho)?;
        let direccion = datos
            .base
            .checked_add(desplazamiento)
            .ok_or_else(|| fallo!(FueraDeRango, "dirección de región imposible"))?;
        match datos.espacio {
            super::espacios::MEMORIA => self.leer_memoria(direccion, ancho),
            super::espacios::ES => leer_puertos(direccion, ancho),
            super::espacios::CONFIG_PCI => {
                let dir = self.direccion_pci(region)?;
                self.leer_config(dir, direccion, ancho)
            }
            super::espacios::TABLA_DATOS => {
                let tabla = datos.tabla.unwrap_or(&[]);
                let inicio = usize::try_from(direccion).unwrap_or(usize::MAX);
                let bytes = inicio
                    .checked_add(usize::from(ancho))
                    .and_then(|fin| tabla.get(inicio..fin))
                    .ok_or_else(|| fallo!(FueraDeRango, "lectura fuera de la tabla de {}", self.espacio.ruta(region)))?;
                Ok(bytes.iter().rev().fold(0u64, |a, &b| (a << 8) | u64::from(b)))
            }
            espacio => {
                let dueno = self.ruta_dueno(region);
                let conexion = campo.conexion.as_deref().map(|v| v.as_slice());
                if let Some(servidor) = self.servidor_para(region, espacio, conexion) {
                    let acceso = AccesoServido {
                        espacio,
                        operacion: operacion_espacio::LEER,
                        atributo: campo.atributo,
                        largo_acceso: campo.largo_acceso,
                        bits: u32::from(ancho) * 8,
                        direccion,
                        valor: 0,
                        conexion: conexion.unwrap_or(&[]),
                        dueno: &dueno,
                        datos: &[],
                    };
                    // El candado global ya lo tomó `leer_campo` o `escribir_campo`.
                    return self.pedir_a_servidor(false, &servidor, &acceso).map(|r| r.valor & mascara_bits(u64::from(ancho) * 8));
                }
                if !self.manejadores.contains_key(&espacio) {
                    return Err(self.sin_manejador(region, espacio));
                }
                let Some(manejador) = self.manejadores.get_mut(&espacio) else {
                    return Err(fallo!(Interno, "el manejador del espacio {:#04x} desapareció", espacio));
                };
                let acceso = AccesoRegion {
                    espacio,
                    direccion,
                    base: datos.base,
                    ancho_bits: ancho * 8,
                    atributo: campo.atributo,
                    largo_acceso: campo.largo_acceso,
                    conexion: campo.conexion.as_deref().map(|v| v.as_slice()),
                    dueno: &dueno,
                };
                manejador.leer(&acceso)
            }
        }
    }

    fn escribir_region(&mut self, region: IdNodo, desplazamiento: u64, ancho: u8, valor: u64, campo: &Campo) -> Result<(), ErrorAml> {
        let datos = self.datos_region(region)?;
        self.comprobar_acceso(region, &datos, desplazamiento, ancho)?;
        let direccion = datos
            .base
            .checked_add(desplazamiento)
            .ok_or_else(|| fallo!(FueraDeRango, "dirección de región imposible"))?;
        match datos.espacio {
            super::espacios::MEMORIA => self.escribir_memoria(direccion, ancho, valor),
            super::espacios::ES => escribir_puertos(direccion, ancho, valor),
            super::espacios::CONFIG_PCI => {
                let dir = self.direccion_pci(region)?;
                self.escribir_config(dir, direccion, ancho, valor)
            }
            super::espacios::TABLA_DATOS => Err(fallo!(
                TipoInvalido,
                "la región {} es una tabla del firmware y es de solo lectura",
                self.espacio.ruta(region)
            )),
            espacio => {
                let dueno = self.ruta_dueno(region);
                let conexion = campo.conexion.as_deref().map(|v| v.as_slice());
                if let Some(servidor) = self.servidor_para(region, espacio, conexion) {
                    let acceso = AccesoServido {
                        espacio,
                        operacion: operacion_espacio::ESCRIBIR,
                        atributo: campo.atributo,
                        largo_acceso: campo.largo_acceso,
                        bits: u32::from(ancho) * 8,
                        direccion,
                        valor: valor,
                        conexion: conexion.unwrap_or(&[]),
                        dueno: &dueno,
                        datos: &[],
                    };
                    // El candado global ya lo tomó `leer_campo` o `escribir_campo`.
                    return self.pedir_a_servidor(false, &servidor, &acceso).map(|_| ());
                }
                if !self.manejadores.contains_key(&espacio) {
                    return Err(self.sin_manejador(region, espacio));
                }
                let Some(manejador) = self.manejadores.get_mut(&espacio) else {
                    return Err(fallo!(Interno, "el manejador del espacio {:#04x} desapareció", espacio));
                };
                let acceso = AccesoRegion {
                    espacio,
                    direccion,
                    base: datos.base,
                    ancho_bits: ancho * 8,
                    atributo: campo.atributo,
                    largo_acceso: campo.largo_acceso,
                    conexion: campo.conexion.as_deref().map(|v| v.as_slice()),
                    dueno: &dueno,
                };
                manejador.escribir(&acceso, valor)
            }
        }
    }

    /// Bytes de una región de memoria o de tabla (para `Load`).
    pub(super) fn leer_bytes_region(&mut self, region: IdNodo, desplazamiento: u64, largo: usize) -> Result<Vec<u8>, ErrorAml> {
        let datos = self.datos_region(region)?;
        let fin = desplazamiento.checked_add(largo as u64);
        if fin.is_none_or(|f| f > datos.largo) {
            return Err(fallo!(
                FueraDeRango,
                "se quieren leer {} bytes en +{:#x} de la región {} de {} bytes",
                largo,
                desplazamiento,
                self.espacio.ruta(region),
                datos.largo
            ));
        }
        let mut bytes = operaciones::bytes_en_cero(largo as u64)?;
        match datos.espacio {
            super::espacios::MEMORIA => {
                let inicio = datos
                    .base
                    .checked_add(desplazamiento)
                    .ok_or_else(|| fallo!(FueraDeRango, "dirección de región imposible"))?;
                for (i, b) in bytes.iter_mut().enumerate() {
                    let fisica = inicio
                        .checked_add(i as u64)
                        .ok_or_else(|| fallo!(FueraDeRango, "dirección de región imposible"))?;
                    *b = self.leer_memoria(fisica, 1)? as u8;
                }
            }
            super::espacios::TABLA_DATOS => {
                let tabla = datos.tabla.unwrap_or(&[]);
                let inicio = desplazamiento as usize;
                let origen = tabla
                    .get(inicio..inicio + largo)
                    .ok_or_else(|| fallo!(FueraDeRango, "lectura fuera de la tabla de {}", self.espacio.ruta(region)))?;
                bytes.copy_from_slice(origen);
            }
            otro => {
                return Err(fallo!(
                    TipoInvalido,
                    "no se puede cargar una tabla desde una región {}",
                    super::espacios::nombre(otro)
                ));
            }
        }
        Ok(bytes)
    }

    // --- Memoria ----------------------------------------------------------------------------

    /// Dirección virtual de `ancho` bytes físicos que no cruzan una página:
    /// el mapa directo si los cubre; si no, la página mapeada sin caché (se
    /// mapea la primera vez y se conserva).
    fn direccion_virtual(&mut self, fisica: u64, ancho: u8) -> Result<usize, ErrorAml> {
        if esta_en_mapa_directo(DirFisica(fisica), u64::from(ancho)) {
            return Ok(fisica_a_virtual(DirFisica(fisica)) as usize);
        }
        let pagina = fisica & !0xFFF;
        let base = match self.paginas.get(&pagina) {
            Some(&v) => v,
            None => {
                let v = mapear_mmio(DirFisica(pagina), 4096, Cache::SinCache)
                    .map_err(|e| fallo!(Hardware, "no se pudo mapear la página física {:#x} ({:?})", pagina, e))?;
                let v = v.0 as usize;
                self.paginas.insert(pagina, v);
                v
            }
        };
        Ok(base + (fisica - pagina) as usize)
    }

    fn leer_memoria(&mut self, fisica: u64, ancho: u8) -> Result<u64, ErrorAml> {
        fisica
            .checked_add(u64::from(ancho))
            .ok_or_else(|| fallo!(FueraDeRango, "dirección física imposible"))?;
        if fisica % u64::from(ancho) != 0 {
            // Sin alinear: de a un byte (un acceso alineado nunca cruza una página).
            let mut valor = 0u64;
            for i in 0..u64::from(ancho) {
                valor |= self.leer_memoria(fisica + i, 1)? << (8 * i);
            }
            return Ok(valor);
        }
        let v = self.direccion_virtual(fisica, ancho)?;
        // SEGURIDAD: `v` es la dirección virtual de `ancho` bytes físicos de la
        // región, mapeados (mapa directo o página sin caché que no se
        // desmapea nunca) y alineados a su ancho; el acceso es volátil porque
        // puede ser un registro de un aparato.
        Ok(unsafe {
            match ancho {
                1 => u64::from(read_volatile(v as *const u8)),
                2 => u64::from(read_volatile(v as *const u16)),
                4 => u64::from(read_volatile(v as *const u32)),
                _ => read_volatile(v as *const u64),
            }
        })
    }

    fn escribir_memoria(&mut self, fisica: u64, ancho: u8, valor: u64) -> Result<(), ErrorAml> {
        fisica
            .checked_add(u64::from(ancho))
            .ok_or_else(|| fallo!(FueraDeRango, "dirección física imposible"))?;
        if fisica % u64::from(ancho) != 0 {
            for i in 0..u64::from(ancho) {
                self.escribir_memoria(fisica + i, 1, (valor >> (8 * i)) & 0xFF)?;
            }
            return Ok(());
        }
        let v = self.direccion_virtual(fisica, ancho)?;
        // SEGURIDAD: igual que en `leer_memoria`; la región la declaró el
        // firmware para que el sistema la escriba.
        unsafe {
            match ancho {
                1 => write_volatile(v as *mut u8, valor as u8),
                2 => write_volatile(v as *mut u16, valor as u16),
                4 => write_volatile(v as *mut u32, valor as u32),
                _ => write_volatile(v as *mut u64, valor),
            }
        }
        Ok(())
    }

    // --- Configuración PCI ------------------------------------------------------------------

    /// Dirección PCI de una región PCI_Config: se calcula una vez y se guarda.
    fn direccion_pci(&mut self, region: IdNodo) -> Result<DirPci, ErrorAml> {
        let estado = match self.espacio.objeto(region) {
            Some(Objeto::Region(r)) => r.pci,
            _ => return Err(fallo!(NoEncontrado, "la región ya no existe")),
        };
        match estado {
            EstadoPci::Resuelta(dir) => return Ok(dir),
            EstadoPci::Resolviendo => {
                return Err(fallo!(
                    Formato,
                    "calcular la dirección PCI de {} vuelve a usar la misma región",
                    self.espacio.ruta(region)
                ));
            }
            EstadoPci::SinResolver => {}
        }
        self.fijar_estado_pci(region, EstadoPci::Resolviendo);
        let resultado = self.calcular_direccion_pci(region);
        self.fijar_estado_pci(
            region,
            match resultado {
                Ok(dir) => EstadoPci::Resuelta(dir),
                Err(_) => EstadoPci::SinResolver,
            },
        );
        if let Ok(dir) = &resultado {
            crate::depurar!(
                "AML: la región {} es PCI {:04x}:{:02x}:{:02x}.{}",
                self.espacio.ruta(region),
                dir.segmento,
                dir.bus,
                dir.dispositivo,
                dir.funcion
            );
        }
        resultado
    }

    fn fijar_estado_pci(&mut self, region: IdNodo, estado: EstadoPci) {
        if let Some(Objeto::Region(r)) = self.espacio.nodo_mut(region).map(|n| &mut n.objeto) {
            r.pci = estado;
        }
    }

    /// Segmento y bus del puente raíz (`_SEG`, `_BBN`), y desde él hacia abajo
    /// el `_ADR` de cada aparato, siguiendo el bus secundario de cada puente,
    /// hasta el aparato que contiene la región.
    fn calcular_direccion_pci(&mut self, region: IdNodo) -> Result<DirPci, ErrorAml> {
        let mut aparato = self
            .espacio
            .padre(region)
            .ok_or_else(|| fallo!(NoEncontrado, "la región no tiene ámbito"))?;
        while !matches!(self.espacio.objeto(aparato), Some(Objeto::Dispositivo)) {
            aparato = self.espacio.padre(aparato).ok_or_else(|| {
                fallo!(
                    NoEncontrado,
                    "la región PCI_Config {} no está dentro de ningún aparato",
                    self.espacio.ruta(region)
                )
            })?;
        }
        let mut cadena = Vec::new();
        let mut raiz = None;
        let mut actual = Some(aparato);
        while let Some(a) = actual {
            if matches!(self.espacio.objeto(a), Some(Objeto::Dispositivo)) && a != self.espacio.raiz() {
                if self.es_puente_raiz(a)? {
                    raiz = Some(a);
                    break;
                }
                cadena.push(a);
            }
            actual = self.espacio.padre(a);
        }
        let (segmento, mut bus) = match raiz {
            Some(r) => {
                let segmento = self.entero_hijo(r, b"_SEG")?.unwrap_or(0);
                let bus = self.entero_hijo(r, b"_BBN")?.unwrap_or(0);
                (segmento as u16, (bus & 0xFF) as u8)
            }
            None => {
                crate::aviso!(
                    "AML: la región PCI_Config {} no está bajo un puente raíz (PNP0A03/PNP0A08); se usa el segmento 0, bus 0",
                    self.espacio.ruta(region)
                );
                (0, 0)
            }
        };
        // `cadena` va del aparato de la región hacia arriba.
        let Some((&propio, intermedios)) = cadena.split_first() else {
            // La región está en el propio puente raíz.
            let adr = match raiz {
                Some(r) => self.entero_hijo(r, b"_ADR")?.unwrap_or(0),
                None => 0,
            };
            return Ok(dir_pci(segmento, bus, adr));
        };
        for &dispositivo in intermedios.iter().rev() {
            let adr = self.entero_hijo(dispositivo, b"_ADR")?.unwrap_or(0);
            let dir = dir_pci(segmento, bus, adr);
            // Si el aparato intermedio es un puente PCI, lo que sigue está en su bus secundario.
            let fabricante = self.leer_config(dir, 0x00, 2)?;
            if fabricante != 0xFFFF {
                let cabecera = self.leer_config(dir, 0x0E, 1)? & 0x7F;
                if cabecera == 1 || cabecera == 2 {
                    bus = self.leer_config(dir, 0x19, 1)? as u8;
                }
            }
        }
        let adr = self.entero_hijo(propio, b"_ADR")?.unwrap_or(0);
        Ok(dir_pci(segmento, bus, adr))
    }

    /// Lee la configuración PCI: por ECAM si la MCFG cubre el bus; si no, por
    /// los puertos 0xCF8/0xCFC (solo segmento 0 y los primeros 256 bytes).
    pub(super) fn leer_config(&mut self, dir: DirPci, desplazamiento: u64, ancho: u8) -> Result<u64, ErrorAml> {
        comprobar_config(desplazamiento, ancho)?;
        if ancho == 8 {
            let bajo = self.leer_config(dir, desplazamiento, 4)?;
            let alto = self.leer_config(dir, desplazamiento + 4, 4)?;
            return Ok(bajo | (alto << 32));
        }
        if desplazamiento % u64::from(ancho) != 0 {
            let mut valor = 0u64;
            for i in 0..u64::from(ancho) {
                valor |= self.leer_config(dir, desplazamiento + i, 1)? << (8 * i);
            }
            return Ok(valor);
        }
        if let Some(fisica) = direccion_ecam(dir, desplazamiento) {
            return self.leer_memoria(fisica, ancho);
        }
        let puerto = seleccionar_config_heredada(dir, desplazamiento)?;
        // SEGURIDAD: 0xCFC–0xCFF es el puerto de datos del mecanismo 1 de
        // configuración PCI, recién apuntado al registro que el firmware
        // declaró; el intérprete es el único hilo que lo usa (cerrojo de AML).
        Ok(unsafe {
            match ancho {
                1 => u64::from(entrada_puerto_8(puerto)),
                2 => u64::from(entrada_puerto_16(puerto)),
                _ => u64::from(entrada_puerto_32(puerto)),
            }
        })
    }

    fn escribir_config(&mut self, dir: DirPci, desplazamiento: u64, ancho: u8, valor: u64) -> Result<(), ErrorAml> {
        comprobar_config(desplazamiento, ancho)?;
        if ancho == 8 {
            self.escribir_config(dir, desplazamiento, 4, valor & 0xFFFF_FFFF)?;
            return self.escribir_config(dir, desplazamiento + 4, 4, valor >> 32);
        }
        if desplazamiento % u64::from(ancho) != 0 {
            for i in 0..u64::from(ancho) {
                self.escribir_config(dir, desplazamiento + i, 1, (valor >> (8 * i)) & 0xFF)?;
            }
            return Ok(());
        }
        if let Some(fisica) = direccion_ecam(dir, desplazamiento) {
            return self.escribir_memoria(fisica, ancho, valor);
        }
        let puerto = seleccionar_config_heredada(dir, desplazamiento)?;
        // SEGURIDAD: igual que en `leer_config`; la escritura la pide el
        // firmware sobre la configuración de su propio aparato.
        unsafe {
            match ancho {
                1 => salida_puerto_8(puerto, valor as u8),
                2 => salida_puerto_16(puerto, valor as u16),
                _ => salida_puerto_32(puerto, valor as u32),
            }
        }
        Ok(())
    }
}

/// `_ADR` de PCI: dispositivo en la palabra alta, función en la baja.
fn dir_pci(segmento: u16, bus: u8, adr: u64) -> DirPci {
    DirPci {
        segmento,
        bus,
        dispositivo: ((adr >> 16) & 0x1F) as u8,
        funcion: (adr & 0x07) as u8,
    }
}

fn comprobar_config(desplazamiento: u64, ancho: u8) -> Result<(), ErrorAml> {
    if desplazamiento.saturating_add(u64::from(ancho)) > 4096 {
        return Err(fallo!(
            FueraDeRango,
            "acceso a la configuración PCI en {:#x}, fuera de los 4 KiB",
            desplazamiento
        ));
    }
    Ok(())
}

/// Dirección física ECAM del registro, si la MCFG cubre ese segmento y bus.
fn direccion_ecam(dir: DirPci, desplazamiento: u64) -> Option<u64> {
    crate::acpi::otras::regiones_ecam()
        .find(|r| r.segmento == dir.segmento && (r.bus_inicio..=r.bus_fin).contains(&dir.bus))
        .and_then(|r| {
            // La base de la MCFG corresponde al bus 0 del segmento: el número
            // de bus se usa absoluto, aunque el rango empiece más arriba.
            let relativa = (u64::from(dir.bus) << 20)
                | (u64::from(dir.dispositivo) << 15)
                | (u64::from(dir.funcion) << 12);
            r.base.checked_add(relativa)?.checked_add(desplazamiento)
        })
}

/// Escribe la dirección en 0xCF8 (mecanismo 1) y devuelve el puerto de datos.
fn seleccionar_config_heredada(dir: DirPci, desplazamiento: u64) -> Result<u16, ErrorAml> {
    if dir.segmento != 0 || desplazamiento >= 256 {
        return Err(fallo!(
            Hardware,
            "no hay ECAM para el segmento {} bus {} y el acceso por puertos no llega a {:#x}",
            dir.segmento,
            dir.bus,
            desplazamiento
        ));
    }
    let direccion = 0x8000_0000u32
        | (u32::from(dir.bus) << 16)
        | (u32::from(dir.dispositivo) << 11)
        | (u32::from(dir.funcion) << 8)
        | (desplazamiento as u32 & 0xFC);
    // SEGURIDAD: 0xCF8 es el registro de dirección del mecanismo 1 de
    // configuración PCI; escribirlo solo elige qué registro se ve en 0xCFC.
    unsafe { salida_puerto_32(0xCF8, direccion) };
    Ok(0xCFC + (desplazamiento as u16 & 0x03))
}

fn puerto(direccion: u64, ancho: u8) -> Result<u16, ErrorAml> {
    if direccion.saturating_add(u64::from(ancho)) > 0x1_0000 {
        return Err(fallo!(FueraDeRango, "puerto de E/S {:#x} fuera del espacio de puertos", direccion));
    }
    Ok(direccion as u16)
}

fn leer_puertos(direccion: u64, ancho: u8) -> Result<u64, ErrorAml> {
    puerto(direccion, ancho)?;
    if ancho == 8 {
        let bajo = leer_puertos(direccion, 4)?;
        let alto = leer_puertos(direccion + 4, 4)?;
        return Ok(bajo | (alto << 32));
    }
    let p = puerto(direccion, ancho)?;
    // SEGURIDAD: el puerto está dentro de una región SystemIO que el firmware
    // declaró para que su AML la use; el núcleo le delega esos aparatos.
    Ok(unsafe {
        match ancho {
            1 => u64::from(entrada_puerto_8(p)),
            2 => u64::from(entrada_puerto_16(p)),
            _ => u64::from(entrada_puerto_32(p)),
        }
    })
}

fn escribir_puertos(direccion: u64, ancho: u8, valor: u64) -> Result<(), ErrorAml> {
    puerto(direccion, ancho)?;
    if ancho == 8 {
        escribir_puertos(direccion, 4, valor & 0xFFFF_FFFF)?;
        return escribir_puertos(direccion + 4, 4, valor >> 32);
    }
    let p = puerto(direccion, ancho)?;
    // SEGURIDAD: igual que en `leer_puertos`.
    unsafe {
        match ancho {
            1 => salida_puerto_8(p, valor as u8),
            2 => salida_puerto_16(p, valor as u16),
            _ => salida_puerto_32(p, valor as u32),
        }
    }
    Ok(())
}
