//! Aparatos que solo describe ACPI (batería, touchpad I2C, botones, buses de
//! pines…), para los controladores de modo usuario.
//!
//! - `AparatoAcpi::enumerar` lista lo que hay; `abrir` lo toma en exclusiva.
//! - `evaluar` y `dsm` corren sus métodos, con valores `Valor` (paquetes
//!   anidados incluidos).
//! - `recursos` da su `_CRS`; `mapear`, `puertos`, `interrupcion` e
//!   `interrupcion_pin` toman lo que declara, y nada más.
//! - `energia`, `despertar` y `notificaciones` manejan su estado.
//! - `atender_espacio` es para el controlador de un bus: el AML hace sus
//!   accesos por él (`Atencion`).
//! - `registrar_pines`, `siguiente_cambio` y `disparar_pin` son para el
//!   controlador de los pines.
//!
//! El plazo de cada método lo pone el núcleo; quien atiende un espacio debe
//! responder en `PLAZO_ESPACIO_NS` y no puede, mientras tanto, evaluar AML
//! del mismo aparato en el mismo hilo.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

pub use comun::aparatos_acpi::{
    CambioGpio, InfoAparatoAcpi, InfoReposoActivo, MAX_DATOS_ESPACIO, MAX_RESULTADO, PLAZO_ESPACIO_NS, cambio_gpio,
    energia, espacio, operacion_ec, operacion_espacio, operacion_puerto, tiene,
};
pub use comun::recursos_acpi as recursos;
use comun::aparatos_acpi::{PedidoEspacio, RespuestaEspacio, clase_recurso, orden};
use comun::llamadas::{Instante, MANIJA_INVALIDA, mapeo, valor_acpi};

use crate::llamada::{self, Bruta, Error};
use crate::manija::{Canal, DominioDma, EntregaAcpi, Interrupcion, Memoria, Puerto, Recurso};

/// Búfer inicial de un resultado. Si no cabe no se repite el método (ya
/// corrió): `evaluar_con_capacidad` permite pedir más desde el principio.
const CAPACIDAD_RESULTADO: usize = 64 * 1024;
/// Anidamiento máximo que se acepta al leer un resultado.
const MAX_ANIDAMIENTO: u32 = 32;
const PAGINA: u64 = 4096;

/// Toma la propiedad de una manija recién recibida del núcleo.
macro_rules! tomar {
    ($tipo:ident, $bruta:expr) => {{
        // SEGURIDAD: la acaba de entregar el núcleo, de ese tipo, y nadie más
        // la tiene.
        unsafe { $tipo::desde_bruto($bruta) }
    }};
}

fn a_bruta(valor: u64) -> Result<Bruta, Error> {
    match Bruta::try_from(valor) {
        Ok(m) if m != MANIJA_INVALIDA => Ok(m),
        _ => Err(Error::Interno),
    }
}

// ---------------------------------------------------------------------------
// Valores
// ---------------------------------------------------------------------------

/// Un valor de ACPI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Valor {
    Ninguno,
    Entero(u64),
    Cadena(String),
    Bufer(Vec<u8>),
    Paquete(Vec<Valor>),
    /// Referencia a un objeto, por su ruta.
    Referencia(String),
}

impl Valor {
    pub fn entero(&self) -> Option<u64> {
        if let Valor::Entero(v) = self { Some(*v) } else { None }
    }

    pub fn cadena(&self) -> Option<&str> {
        if let Valor::Cadena(s) = self { Some(s) } else { None }
    }

    pub fn bufer(&self) -> Option<&[u8]> {
        if let Valor::Bufer(b) = self { Some(b) } else { None }
    }

    pub fn paquete(&self) -> Option<&[Valor]> {
        if let Valor::Paquete(p) = self { Some(p) } else { None }
    }

    /// Agrega el valor en el formato de `interfaz::valor_acpi`.
    fn escribir(&self, b: &mut Vec<u8>) -> Result<(), Error> {
        let con_largo = |b: &mut Vec<u8>, tipo: u32, datos: &[u8]| -> Result<(), Error> {
            b.extend_from_slice(&tipo.to_le_bytes());
            b.extend_from_slice(&u32::try_from(datos.len()).map_err(|_| Error::FueraDeRango)?.to_le_bytes());
            b.extend_from_slice(datos);
            Ok(())
        };
        match self {
            Valor::Ninguno => b.extend_from_slice(&valor_acpi::NINGUNO.to_le_bytes()),
            Valor::Entero(v) => {
                b.extend_from_slice(&valor_acpi::ENTERO.to_le_bytes());
                b.extend_from_slice(&v.to_le_bytes());
            }
            Valor::Cadena(s) => con_largo(b, valor_acpi::CADENA, s.as_bytes())?,
            Valor::Bufer(d) => con_largo(b, valor_acpi::BUFER, d)?,
            Valor::Referencia(r) => con_largo(b, valor_acpi::REFERENCIA, r.as_bytes())?,
            Valor::Paquete(p) => {
                b.extend_from_slice(&valor_acpi::PAQUETE.to_le_bytes());
                b.extend_from_slice(&u32::try_from(p.len()).map_err(|_| Error::FueraDeRango)?.to_le_bytes());
                for v in p {
                    v.escribir(b)?;
                }
            }
        }
        Ok(())
    }
}

struct Lector<'a>(&'a [u8]);

impl<'a> Lector<'a> {
    fn tomar(&mut self, n: usize) -> Result<&'a [u8], Error> {
        let (a, b) = self.0.split_at_checked(n).ok_or(Error::FormatoInvalido)?;
        self.0 = b;
        Ok(a)
    }

    fn u32(&mut self) -> Result<u32, Error> {
        Ok(u32::from_le_bytes(self.tomar(4)?.try_into().map_err(|_| Error::FormatoInvalido)?))
    }

    fn u64(&mut self) -> Result<u64, Error> {
        Ok(u64::from_le_bytes(self.tomar(8)?.try_into().map_err(|_| Error::FormatoInvalido)?))
    }

    fn con_largo(&mut self) -> Result<&'a [u8], Error> {
        let n = self.u32()? as usize;
        self.tomar(n)
    }

    fn texto(&mut self) -> Result<String, Error> {
        core::str::from_utf8(self.con_largo()?).map(String::from).map_err(|_| Error::FormatoInvalido)
    }

    fn valor(&mut self, nivel: u32) -> Result<Valor, Error> {
        if nivel > MAX_ANIDAMIENTO {
            return Err(Error::FormatoInvalido);
        }
        Ok(match self.u32()? {
            valor_acpi::NINGUNO => Valor::Ninguno,
            valor_acpi::ENTERO => Valor::Entero(self.u64()?),
            valor_acpi::CADENA => Valor::Cadena(self.texto()?),
            valor_acpi::BUFER => Valor::Bufer(self.con_largo()?.to_vec()),
            valor_acpi::REFERENCIA => Valor::Referencia(self.texto()?),
            valor_acpi::PAQUETE => {
                let cantidad = self.u32()? as usize;
                // Cada elemento ocupa al menos su tipo.
                if cantidad > self.0.len() / 4 {
                    return Err(Error::FormatoInvalido);
                }
                let mut p = Vec::with_capacity(cantidad);
                for _ in 0..cantidad {
                    p.push(self.valor(nivel + 1)?);
                }
                Valor::Paquete(p)
            }
            _ => return Err(Error::FormatoInvalido),
        })
    }
}

fn serializar(argumentos: &[Valor]) -> Result<Vec<u8>, Error> {
    let mut b = Vec::new();
    b.extend_from_slice(&u32::try_from(argumentos.len()).map_err(|_| Error::FueraDeRango)?.to_le_bytes());
    for a in argumentos {
        a.escribir(&mut b)?;
    }
    Ok(b)
}

/// Un UUID de su texto (`c4eb40a0-6cd2-…`), con los bytes en el orden que usa
/// ACPI (`ToUUID`).
pub const fn uuid(texto: &str) -> Option<[u8; 16]> {
    /// Lugar de cada byte del texto en el resultado.
    const ORDEN: [usize; 16] = [3, 2, 1, 0, 5, 4, 7, 6, 8, 9, 10, 11, 12, 13, 14, 15];
    let t = texto.as_bytes();
    if t.len() != 36 {
        return None;
    }
    let mut salida = [0u8; 16];
    let (mut i, mut n) = (0, 0);
    while i < 36 {
        if matches!(i, 8 | 13 | 18 | 23) {
            if t[i] != b'-' {
                return None;
            }
            i += 1;
            continue;
        }
        let (Some(a), Some(b)) = (nibble(t[i]), nibble(t[i + 1])) else { return None };
        salida[ORDEN[n]] = (a << 4) | b;
        n += 1;
        i += 2;
    }
    Some(salida)
}

const fn nibble(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Aparato
// ---------------------------------------------------------------------------

/// Un aparato ACPI entregado en exclusiva. Al soltarlo se devuelve: sus
/// interrupciones se cierran, sus puertos se quitan y deja de atender espacios.
pub struct AparatoAcpi {
    entrega: EntregaAcpi,
    info: Box<InfoAparatoAcpi>,
}

impl AparatoAcpi {
    /// Todos los aparatos del espacio de nombres. `recurso` lleva la parte `Acpi`.
    pub fn enumerar(recurso: &Recurso) -> Result<Vec<InfoAparatoAcpi>, Error> {
        let mut lista = Vec::new();
        let mut indice = 0u32;
        loop {
            let mut info = Box::new(InfoAparatoAcpi::VACIA);
            match llamada::acpi_aparato_info(recurso.en_bruto(), indice, &mut info) {
                Ok(cantidad) => {
                    lista.push(*info);
                    indice += 1;
                    if indice >= cantidad {
                        return Ok(lista);
                    }
                }
                Err(Error::NoEncontrado) => return Ok(lista),
                Err(e) => return Err(e),
            }
        }
    }

    /// Toma el aparato que describe `info`. `Ocupado` si ya tiene dueño o si
    /// lo atiende el núcleo.
    pub fn abrir(recurso: &Recurso, info: &InfoAparatoAcpi) -> Result<AparatoAcpi, Error> {
        let bruta = llamada::acpi_aparato_abrir(recurso.en_bruto(), info.ruta())?;
        Ok(AparatoAcpi { entrega: tomar!(EntregaAcpi, bruta), info: Box::new(*info) })
    }

    /// El aparato que otro abrió y entregó por un canal, con su descripción.
    pub fn desde(entrega: EntregaAcpi, info: InfoAparatoAcpi) -> AparatoAcpi {
        AparatoAcpi { entrega, info: Box::new(info) }
    }

    /// La manija, para entregarla (la descripción va aparte: `info`).
    pub fn en_entrega(self) -> (EntregaAcpi, InfoAparatoAcpi) {
        (self.entrega, *self.info)
    }

    pub fn info(&self) -> &InfoAparatoAcpi {
        &self.info
    }

    pub fn ruta(&self) -> &str {
        self.info.ruta()
    }

    pub fn hid(&self) -> &str {
        self.info.hid()
    }

    pub fn uid(&self) -> &str {
        self.info.uid()
    }

    fn bruta(&self) -> Bruta {
        self.entrega.en_bruto()
    }

    fn operar(&self, cual: u32, a: u64, b: u64, c: u64) -> Result<u64, Error> {
        llamada::acpi_aparato_operar(self.bruta(), cual, a, b, c)
    }

    /// La manija del aparato, para darle una copia a quien trabaja con él.
    pub fn entrega(&self) -> &EntregaAcpi {
        &self.entrega
    }

    /// Otra manija del mismo aparato: se devuelve cuando se suelta la última.
    pub fn duplicar(&self) -> Result<AparatoAcpi, Error> {
        let entrega = EntregaAcpi::desde_manija(self.entrega.duplicar_igual()?);
        Ok(AparatoAcpi { entrega, info: self.info.clone() })
    }

    /// Dominio de DMA del aparato: traducido si la IOMMU lo nombra; si no, sus
    /// direcciones de bus son las físicas.
    pub fn dominio_dma(&self) -> Result<DominioDma, Error> {
        Ok(tomar!(DominioDma, llamada::aparato_dominio_dma(self.bruta())?))
    }

    // --- Métodos ------------------------------------------------------------

    /// Si tiene ese método u objeto, sin evaluarlo.
    pub fn existe(&self, nombre: &str) -> Result<bool, Error> {
        Ok(self.argumentos(nombre)?.is_some())
    }

    /// Cuántos argumentos toma ese método (0 si es un objeto de datos), sin
    /// evaluarlo. `None` si no lo tiene.
    pub fn argumentos(&self, nombre: &str) -> Result<Option<usize>, Error> {
        llamada::acpi_aparato_argumentos(self.bruta(), nombre)
    }

    /// Evalúa un nombre del aparato (`_BST`, `WMAA`, `HIDD.GPIO`).
    pub fn evaluar(&self, nombre: &str, argumentos: &[Valor]) -> Result<Valor, Error> {
        self.evaluar_con(nombre, argumentos, 0, CAPACIDAD_RESULTADO)
    }

    /// Igual, con plazo en ns (0 = el de siempre) y cuánto puede ocupar el
    /// resultado. `BuferChico`: el método corrió pero el resultado no cupo.
    pub fn evaluar_con(&self, nombre: &str, argumentos: &[Valor], plazo_ns: u64, capacidad: usize) -> Result<Valor, Error> {
        let argumentos = serializar(argumentos)?;
        let mut bufer = vec![0u8; capacidad.clamp(16, MAX_RESULTADO)];
        let n = llamada::acpi_aparato_evaluar(self.bruta(), nombre, Some(&argumentos), &mut bufer, plazo_ns)
            .map_err(|e| e.error)?;
        Lector(bufer.get(..n).ok_or(Error::Interno)?).valor(0)
    }

    /// `_DSM(uuid, revisión, función, argumento)`; ver `uuid`.
    pub fn dsm(&self, uuid: &[u8; 16], revision: u64, funcion: u64, argumento: Valor) -> Result<Valor, Error> {
        let argumentos =
            [Valor::Bufer(uuid.to_vec()), Valor::Entero(revision), Valor::Entero(funcion), argumento];
        self.evaluar("_DSM", &argumentos)
    }

    /// Funciones que su `_DSM` ofrece para ese UUID: bit n = función n; 0 si ninguna.
    pub fn funciones_dsm(&self, uuid: &[u8; 16], revision: u64) -> Result<u64, Error> {
        if self.info.tiene & tiene::DSM == 0 {
            return Ok(0);
        }
        let mascara = match self.dsm(uuid, revision, 0, Valor::Paquete(Vec::new()))? {
            Valor::Bufer(b) => b.iter().take(8).rev().fold(0u64, |a, &x| (a << 8) | u64::from(x)),
            Valor::Entero(v) => v,
            _ => 0,
        };
        Ok(if mascara & 1 != 0 { mascara } else { 0 })
    }

    // --- Recursos -------------------------------------------------------------

    /// Los bytes de su `_CRS`; se recorren con `recursos::recursos`.
    pub fn recursos(&self) -> Result<Vec<u8>, Error> {
        let mut bufer = vec![0u8; 4096];
        loop {
            match llamada::acpi_aparato_plantilla(self.bruta(), &mut bufer) {
                Ok(n) => {
                    bufer.truncate(n);
                    return Ok(bufer);
                }
                Err(e) if e.es_bufer_chico() && e.extra as usize > bufer.len() && e.extra as usize <= MAX_RESULTADO => {
                    bufer.resize(e.extra as usize, 0);
                }
                Err(e) => return Err(e.error),
            }
        }
    }

    /// Mapea la memoria número `indice` de su `_CRS`.
    pub fn mapear(&self, indice: u32) -> Result<RegistrosAcpi, Error> {
        let (bruta, extra) = llamada::acpi_aparato_recurso(self.bruta(), clase_recurso::MEMORIA, indice)?;
        let memoria = tomar!(Memoria, a_bruta(bruta)?);
        let desplazamiento = extra & 0xFFFF;
        let largo = usize::try_from(extra >> 16).map_err(|_| Error::FueraDeRango)?;
        let mapeado = (extra >> 16)
            .checked_add(desplazamiento)
            .and_then(|x| x.checked_next_multiple_of(PAGINA))
            .and_then(|x| usize::try_from(x).ok())
            .ok_or(Error::FueraDeRango)?;
        let inicio = crate::memoria::mapear(&memoria, 0, mapeado, mapeo::LEER | mapeo::ESCRIBIR)?;
        Ok(RegistrosAcpi { _memoria: memoria, inicio, mapeado, base: inicio + desplazamiento as usize, largo })
    }

    /// La memoria número `indice` de su `_CRS`, sin mapear: las páginas enteras,
    /// dónde empieza el recurso en ellas y su largo.
    pub fn memoria(&self, indice: u32) -> Result<(Memoria, u64, u64), Error> {
        let (bruta, extra) = llamada::acpi_aparato_recurso(self.bruta(), clase_recurso::MEMORIA, indice)?;
        Ok((tomar!(Memoria, a_bruta(bruta)?), extra & 0xFFFF, extra >> 16))
    }

    /// Habilita al proceso los puertos número `indice` de su `_CRS`: el primero y cuántos.
    pub fn puertos(&self, indice: u32) -> Result<(u16, u32), Error> {
        let (inicio, cantidad) = llamada::acpi_aparato_recurso(self.bruta(), clase_recurso::PUERTOS, indice)?;
        Ok((
            u16::try_from(inicio).map_err(|_| Error::Interno)?,
            u32::try_from(cantidad).map_err(|_| Error::Interno)?,
        ))
    }

    /// La línea de interrupción número `indice` de su `_CRS`.
    pub fn interrupcion(&self, indice: u32) -> Result<Interrupcion, Error> {
        let (bruta, _) = llamada::acpi_aparato_recurso(self.bruta(), clase_recurso::INTERRUPCION, indice)?;
        Ok(tomar!(Interrupcion, a_bruta(bruta)?))
    }

    /// El pin de interrupción (GpioInt) número `indice` de su `_CRS`.
    /// `DebeEsperar`: el controlador de esos pines todavía no está.
    pub fn interrupcion_pin(&self, indice: u32) -> Result<Interrupcion, Error> {
        let (bruta, _) = llamada::acpi_aparato_recurso(self.bruta(), clase_recurso::INTERRUPCION_GPIO, indice)?;
        Ok(tomar!(Interrupcion, a_bruta(bruta)?))
    }

    /// `_SRS` con esa plantilla, y vuelve a leer `_CRS`.
    pub fn asignar(&self, plantilla: &[u8]) -> Result<(), Error> {
        llamada::acpi_aparato_asignar(self.bruta(), plantilla)
    }

    /// `_DIS`.
    pub fn desactivar(&self) -> Result<(), Error> {
        self.operar(orden::DESACTIVAR, 0, 0, 0).map(|_| ())
    }

    /// Vuelve a leer `_CRS`.
    pub fn releer_recursos(&self) -> Result<(), Error> {
        self.operar(orden::RELEER_RECURSOS, 0, 0, 0).map(|_| ())
    }

    // --- Energía y avisos -------------------------------------------------------

    /// Lleva el aparato a `energia::D0`…`D3_FRIO`, con sus recursos de energía.
    pub fn energia(&self, estado: u32) -> Result<(), Error> {
        self.operar(orden::ENERGIA, u64::from(estado), 0, 0).map(|_| ())
    }

    pub fn energia_actual(&self) -> Result<u32, Error> {
        u32::try_from(self.operar(orden::ENERGIA_LEER, 0, 0, 0)?).map_err(|_| Error::Interno)
    }

    /// El aparato puede (o no) despertar al sistema suspendido.
    pub fn despertar(&self, activo: bool) -> Result<(), Error> {
        self.operar(orden::DESPERTAR, u64::from(activo), 0, 0).map(|_| ())
    }

    /// Cada `Notify` sobre el aparato llega al puerto como un paquete
    /// `paquete::NOTIFICACION_ACPI` con esa clave (el valor, en los 8 bits
    /// bajos de `datos[0]`).
    pub fn notificaciones(&self, puerto: &Puerto, clave: u64) -> Result<(), Error> {
        self.operar(orden::NOTIFICACIONES, u64::from(puerto.en_bruto()), clave, 0).map(|_| ())
    }

    /// Deja de oír los `Notify`.
    pub fn sin_notificaciones(&self) -> Result<(), Error> {
        self.operar(orden::NOTIFICACIONES, 0, 0, 0).map(|_| ())
    }

    // --- Controlador de un bus ---------------------------------------------------

    /// Desde ahora los accesos del AML a ese espacio (`espacio::*`) que son
    /// de este aparato los atiende quien tenga la `Atencion`.
    pub fn atender_espacio(&self, espacio: u8) -> Result<Atencion, Error> {
        let bruta = llamada::acpi_espacio_atender(self.bruta(), espacio)?;
        Ok(Atencion { canal: tomar!(Canal, bruta) })
    }

    // --- Controlador de pines -----------------------------------------------------

    /// Declara que maneja `pines` pines. Cuando haya cambios por hacer llega
    /// al puerto un paquete `paquete::GPIO` con esa clave.
    pub fn registrar_pines(&self, puerto: &Puerto, clave: u64, pines: u32) -> Result<(), Error> {
        self.operar(orden::GPIO_REGISTRAR, u64::from(puerto.en_bruto()), clave, u64::from(pines)).map(|_| ())
    }

    /// Un cambio por hacer (`cambio_gpio::*`), o `None` si no queda ninguno.
    pub fn siguiente_cambio(&self) -> Result<Option<CambioGpio>, Error> {
        llamada::acpi_gpio_cambio(self.bruta())
    }

    /// El pin se activó: su interrupción llega a quien la tomó. Si es por
    /// nivel, antes se cierra en el controlador; se abre con el cambio `ABRIR`.
    pub fn disparar_pin(&self, pin: u32) -> Result<(), Error> {
        self.operar(orden::GPIO_DISPARAR, u64::from(pin), 0, 0).map(|_| ())
    }
}

/// El reposo activo de la máquina (`recurso` lleva la parte `Energia`).
pub fn reposo_activo(recurso: &Recurso) -> Result<InfoReposoActivo, Error> {
    llamada::acpi_reposo_info(recurso.en_bruto())
}

// ---------------------------------------------------------------------------
// Registros
// ---------------------------------------------------------------------------

/// Los registros de un aparato, mapeados sin caché. Todo acceso se comprueba:
/// fuera del recurso o sin alinear es `FueraDeRango`.
pub struct RegistrosAcpi {
    _memoria: Memoria,
    inicio: usize,
    mapeado: usize,
    base: usize,
    largo: usize,
}

macro_rules! accesos {
    ($leer:ident, $escribir:ident, $t:ty) => {
        pub fn $leer(&self, desplazamiento: usize) -> Result<$t, Error> {
            let p = self.puntero(desplazamiento, size_of::<$t>())? as *const $t;
            // SEGURIDAD: `puntero` comprobó que cae en el mapeo y está alineado.
            Ok(unsafe { p.read_volatile() })
        }

        pub fn $escribir(&self, desplazamiento: usize, valor: $t) -> Result<(), Error> {
            let p = self.puntero(desplazamiento, size_of::<$t>())? as *mut $t;
            // SEGURIDAD: igual que en la lectura.
            unsafe { p.write_volatile(valor) };
            Ok(())
        }
    };
}

impl RegistrosAcpi {
    /// Dirección del primer registro en el espacio propio.
    pub fn base(&self) -> usize {
        self.base
    }

    pub fn largo(&self) -> usize {
        self.largo
    }

    fn puntero(&self, desplazamiento: usize, tamano: usize) -> Result<usize, Error> {
        let direccion = self.base.wrapping_add(desplazamiento);
        match desplazamiento.checked_add(tamano) {
            Some(fin) if fin <= self.largo && direccion % tamano == 0 => Ok(direccion),
            _ => Err(Error::FueraDeRango),
        }
    }

    accesos!(leer8, escribir8, u8);
    accesos!(leer16, escribir16, u16);
    accesos!(leer32, escribir32, u32);
    accesos!(leer64, escribir64, u64);
}

impl Drop for RegistrosAcpi {
    fn drop(&mut self) {
        // SEGURIDAD: el rango lo mapeó `mapear` y solo se usa a través de este
        // valor; `base` es para quien lo conserve vivo.
        let _ = unsafe { crate::memoria::desmapear(self.inicio, self.mapeado) };
    }
}

// ---------------------------------------------------------------------------
// Atender un espacio
// ---------------------------------------------------------------------------

/// El lado del controlador de un espacio de direcciones del AML.
pub struct Atencion {
    canal: Canal,
}

/// Un acceso del AML por hacer. Se responde siempre, aunque sea con error.
#[derive(Clone, Debug)]
pub struct Acceso {
    id: u32,
    /// `espacio::*`.
    pub espacio: u8,
    /// `operacion_espacio::*`.
    pub operacion: u32,
    /// Protocolo del bus (AccessAttrib) y su largo (AccessLength).
    pub atributo: u32,
    pub largo_acceso: u32,
    pub bits: u32,
    pub direccion: u64,
    pub valor: u64,
    /// Descriptor de recursos de la conexión (`recursos::recursos`).
    pub conexion: Vec<u8>,
    /// Aparato que hace el acceso.
    pub dueno: String,
    pub datos: Vec<u8>,
}

const LARGO_PEDIDO: usize = size_of::<PedidoEspacio>();
const LARGO_RESPUESTA: usize = size_of::<RespuestaEspacio>();
/// El identificador del canal ocupa los primeros 4 bytes de los dos formatos.
const LARGO_TXID: usize = 4;

impl Atencion {
    /// El canal, para esperar sus mensajes en un puerto junto a lo demás.
    pub fn canal(&self) -> &Canal {
        &self.canal
    }

    /// El siguiente acceso, si ya llegó (`DebeEsperar` si no).
    pub fn siguiente(&self) -> Result<Acceso, Error> {
        self.interpretar(self.canal.leer_peticion()?)
    }

    /// Espera el siguiente acceso.
    pub fn esperar(&self, plazo: Instante) -> Result<Acceso, Error> {
        self.interpretar(self.canal.esperar_peticion(plazo)?)
    }

    fn interpretar(&self, p: crate::canal::Peticion) -> Result<Acceso, Error> {
        let mut l = Lector(&p.datos);
        let acceso = (|| -> Result<Acceso, Error> {
            let espacio = u8::try_from(l.u32()?).map_err(|_| Error::FormatoInvalido)?;
            let (operacion, atributo, largo_acceso, bits) = (l.u32()?, l.u32()?, l.u32()?, l.u32()?);
            let (direccion, valor) = (l.u64()?, l.u64()?);
            let (conexion, ruta, datos, _) = (l.u32()? as usize, l.u32()? as usize, l.u32()? as usize, l.u32()?);
            let conexion = l.tomar(conexion)?.to_vec();
            let dueno = core::str::from_utf8(l.tomar(ruta)?).map(String::from).map_err(|_| Error::FormatoInvalido)?;
            let datos = l.tomar(datos)?.to_vec();
            Ok(Acceso {
                id: p.id,
                espacio,
                operacion,
                atributo,
                largo_acceso,
                bits,
                direccion,
                valor,
                conexion,
                dueno,
                datos,
            })
        })();
        if let Err(e) = acceso {
            // Quien espera no se queda hasta el plazo.
            let _ = self.enviar(p.id, Err(e));
        }
        acceso
    }

    /// Responde: el valor leído (0 en una escritura) y el búfer de una transacción.
    pub fn responder(&self, acceso: &Acceso, resultado: Result<(u64, &[u8]), Error>) -> Result<(), Error> {
        self.enviar(acceso.id, resultado)
    }

    fn enviar(&self, id: u32, resultado: Result<(u64, &[u8]), Error>) -> Result<(), Error> {
        let (estado, valor, datos) = match resultado {
            Ok((valor, datos)) => (0i32, valor, datos),
            Err(e) => (-(e as i64) as i32, 0, &[][..]),
        };
        if datos.len() > MAX_DATOS_ESPACIO {
            return Err(Error::FueraDeRango);
        }
        let mut b = Vec::with_capacity(LARGO_RESPUESTA - LARGO_TXID + datos.len());
        b.extend_from_slice(&estado.to_le_bytes());
        b.extend_from_slice(&valor.to_le_bytes());
        b.extend_from_slice(&(datos.len() as u32).to_le_bytes());
        b.extend_from_slice(&0u32.to_le_bytes());
        b.extend_from_slice(datos);
        self.canal.responder(id, &b)
    }
}

// El formato de los dos encabezados es el que leen y escriben `interpretar` y
// `enviar`: si cambia en `comun`, esto no compila.
const _: () = assert!(LARGO_PEDIDO == 56 && LARGO_RESPUESTA == 24);
