//! Las cuatro interfaces con el BMC de IPMI 2.0: KCS, SMIC, BT y SSIF. Cada una
//! manda una petición (función, orden y datos) y devuelve el código de
//! terminación seguido de los datos.

use alloc::boxed::Box;
use alloc::format;
use alloc::vec::Vec;

use controlador::buses::acpi::PuertosEs;
use controlador::buses::i2c::AparatoI2c;
use controlador::pci::Registros;
use controlador::{Causa, Fallo, espera};

/// Lo que se espera a que el BMC avance un paso.
const PASO_US: u64 = 5_000_000;
const MAXIMO: usize = 1024;

/// Los registros del sistema, cada uno en su sitio.
pub enum Registro {
    /// Un juego de puertos por registro: el juego y su desplazamiento.
    Puertos(Vec<(Box<dyn PuertosEs>, Vec<u16>)>),
    Memoria(Registros, usize),
}

impl Registro {
    fn sitio<'a>(juegos: &'a [(Box<dyn PuertosEs>, Vec<u16>)], mut n: usize) -> Result<(&'a dyn PuertosEs, u16), Fallo> {
        for (puertos, sitios) in juegos {
            match sitios.get(n) {
                Some(&d) => return Ok((puertos.as_ref(), d)),
                None => n -= sitios.len(),
            }
        }
        Err(Fallo::protocolo("al BMC le falta un registro en sus recursos"))
    }

    fn leer(&self, n: usize) -> Result<u8, Fallo> {
        match self {
            Registro::Puertos(j) => {
                let (p, d) = Self::sitio(j, n)?;
                p.leer8(d)
            }
            Registro::Memoria(r, paso) => Ok(r.leer8(n * paso)),
        }
    }

    fn escribir(&self, n: usize, v: u8) -> Result<(), Fallo> {
        match self {
            Registro::Puertos(j) => {
                let (p, d) = Self::sitio(j, n)?;
                p.escribir8(d, v)
            }
            Registro::Memoria(r, paso) => {
                r.escribir8(n * paso, v);
                Ok(())
            }
        }
    }

    /// Espera a que el registro `n` cumpla la condición y lo devuelve.
    fn esperar(&self, n: usize, que: &str, cumple: impl Fn(u8) -> bool) -> Result<u8, Fallo> {
        let mut visto = Ok(0u8);
        let a_tiempo = espera::hasta(PASO_US, || {
            visto = self.leer(n);
            visto.as_ref().map_or(true, |v| cumple(*v))
        });
        let v = visto?;
        if a_tiempo {
            Ok(v)
        } else {
            Err(Fallo::nuevo(Causa::PlazoVencido, format!("esperando {}: el registro quedó en {:#04x}", que, v)))
        }
    }
}

// --- KCS -------------------------------------------------------------------------------------------

const KCS_DATO: usize = 0;
const KCS_ESTADO: usize = 1;
const OBF: u8 = 0x01;
const IBF: u8 = 0x02;
const REPOSO: u8 = 0;
const LEYENDO: u8 = 1;
const ESCRIBIENDO: u8 = 2;
const KCS_ABORTAR: u8 = 0x60;
const KCS_INICIO: u8 = 0x61;
const KCS_FIN: u8 = 0x62;
const KCS_SIGUIENTE: u8 = 0x68;

fn kcs_libre(r: &Registro) -> Result<u8, Fallo> {
    Ok(r.esperar(KCS_ESTADO, "que el BMC tome el byte (KCS)", |e| e & IBF == 0)? >> 6)
}

fn kcs_vaciar(r: &Registro) -> Result<(), Fallo> {
    if r.leer(KCS_ESTADO)? & OBF != 0 {
        r.leer(KCS_DATO)?;
    }
    Ok(())
}

fn kcs_escribiendo(r: &Registro) -> Result<(), Fallo> {
    let estado = kcs_libre(r)?;
    if estado != ESCRIBIENDO {
        return Err(Fallo::protocolo(format!("el KCS pasó al estado {} mientras se le escribía", estado)));
    }
    kcs_vaciar(r)
}

fn kcs(r: &Registro, peticion: &[u8]) -> Result<Vec<u8>, Fallo> {
    let Some((ultimo, antes)) = peticion.split_last() else { return Err(Fallo::protocolo("petición vacía")) };
    kcs_libre(r)?;
    kcs_vaciar(r)?;
    r.escribir(KCS_ESTADO, KCS_INICIO)?;
    kcs_escribiendo(r)?;
    for &b in antes {
        r.escribir(KCS_DATO, b)?;
        kcs_escribiendo(r)?;
    }
    r.escribir(KCS_ESTADO, KCS_FIN)?;
    kcs_escribiendo(r)?;
    r.escribir(KCS_DATO, *ultimo)?;
    let mut salida = Vec::new();
    loop {
        match kcs_libre(r)? {
            LEYENDO => {
                r.esperar(KCS_ESTADO, "un byte del BMC (KCS)", |e| e & OBF != 0)?;
                if salida.len() >= MAXIMO {
                    return Err(Fallo::protocolo("la respuesta del KCS no acaba"));
                }
                salida.push(r.leer(KCS_DATO)?);
                r.escribir(KCS_DATO, KCS_SIGUIENTE)?;
            }
            REPOSO => {
                r.esperar(KCS_ESTADO, "el cierre de la respuesta (KCS)", |e| e & OBF != 0)?;
                r.leer(KCS_DATO)?;
                return Ok(salida);
            }
            e => return Err(Fallo::protocolo(format!("el KCS quedó en el estado {} a mitad de la respuesta", e))),
        }
    }
}

/// Saca la interfaz de una transacción a medias.
fn kcs_abortar(r: &Registro) -> Result<(), Fallo> {
    kcs_libre(r)?;
    r.escribir(KCS_ESTADO, KCS_ABORTAR)?;
    kcs_libre(r)?;
    kcs_vaciar(r)?;
    r.escribir(KCS_DATO, 0)?;
    if kcs_libre(r)? == LEYENDO {
        r.esperar(KCS_ESTADO, "el código de error (KCS)", |e| e & OBF != 0)?;
        r.leer(KCS_DATO)?;
        r.escribir(KCS_DATO, KCS_SIGUIENTE)?;
        kcs_libre(r)?;
        kcs_vaciar(r)?;
    }
    Ok(())
}

// --- SMIC ------------------------------------------------------------------------------------------

const SMIC_DATO: usize = 0;
const SMIC_CONTROL: usize = 1;
const SMIC_BANDERAS: usize = 2;
const SMIC_OCUPADO: u8 = 0x01;
const PUEDE_ESCRIBIR: u8 = 0x40;
const PUEDE_LEER: u8 = 0x80;

/// Manda un código de control y devuelve el estado que deja.
fn smic_paso(r: &Registro, control: u8, espera_estado: u8) -> Result<(), Fallo> {
    r.escribir(SMIC_CONTROL, control)?;
    let banderas = r.leer(SMIC_BANDERAS)?;
    r.escribir(SMIC_BANDERAS, banderas | SMIC_OCUPADO)?;
    r.esperar(SMIC_BANDERAS, "que el BMC termine el paso (SMIC)", |b| b & SMIC_OCUPADO == 0)?;
    let estado = r.leer(SMIC_CONTROL)?;
    // El fin de la lectura se anuncia en el estado de «siguiente».
    if estado == espera_estado || (espera_estado == 0xc5 && estado == 0xc6) {
        Ok(())
    } else {
        Err(Fallo::protocolo(format!(
            "SMIC: tras el control {:#04x} el estado es {:#04x} (error {:#04x})",
            control,
            estado,
            r.leer(SMIC_DATO)?
        )))
    }
}

fn smic(r: &Registro, peticion: &[u8]) -> Result<Vec<u8>, Fallo> {
    let Some((primero, resto)) = peticion.split_first() else { return Err(Fallo::protocolo("petición vacía")) };
    r.esperar(SMIC_BANDERAS, "que el SMIC quede libre", |b| b & SMIC_OCUPADO == 0)?;
    smic_paso(r, 0x40, 0xc0)?;
    r.escribir(SMIC_DATO, *primero)?;
    smic_paso(r, 0x41, 0xc1)?;
    for (i, &b) in resto.iter().enumerate() {
        r.esperar(SMIC_BANDERAS, "sitio para escribir (SMIC)", |f| f & PUEDE_ESCRIBIR != 0)?;
        r.escribir(SMIC_DATO, b)?;
        if i + 1 == resto.len() {
            smic_paso(r, 0x43, 0xc3)?;
        } else {
            smic_paso(r, 0x42, 0xc2)?;
        }
    }
    r.esperar(SMIC_BANDERAS, "la respuesta (SMIC)", |f| f & PUEDE_LEER != 0)?;
    smic_paso(r, 0x44, 0xc4)?;
    let mut salida = Vec::new();
    loop {
        r.esperar(SMIC_BANDERAS, "un byte del BMC (SMIC)", |f| f & PUEDE_LEER != 0)?;
        salida.push(r.leer(SMIC_DATO)?);
        smic_paso(r, 0x45, 0xc5)?;
        if r.leer(SMIC_CONTROL)? == 0xc6 {
            break;
        }
        if salida.len() >= MAXIMO {
            return Err(Fallo::protocolo("la respuesta del SMIC no acaba"));
        }
    }
    salida.push(r.leer(SMIC_DATO)?);
    smic_paso(r, 0x46, 0xc0)?;
    Ok(salida)
}

// --- BT --------------------------------------------------------------------------------------------

const BT_CONTROL: usize = 0;
const BT_DATO: usize = 1;
const BORRA_ESCRITURA: u8 = 0x01;
const BORRA_LECTURA: u8 = 0x02;
const HAY_PETICION: u8 = 0x04;
const HAY_RESPUESTA: u8 = 0x08;
/// Escribirlo lo conmuta.
const EQUIPO_OCUPADO: u8 = 0x40;
const BMC_OCUPADO: u8 = 0x80;

/// `peticion` es función, orden y datos; BT intercala la secuencia.
fn bt(r: &Registro, peticion: &[u8], secuencia: u8) -> Result<Vec<u8>, Fallo> {
    let [funcion, orden, datos @ ..] = peticion else { return Err(Fallo::protocolo("petición vacía")) };
    let largo = u8::try_from(datos.len() + 3).map_err(|_| Fallo::nuevo(Causa::Argumento, "petición demasiado larga para BT"))?;
    let c = r.esperar(BT_CONTROL, "que el BT quede libre", |c| c & (BMC_OCUPADO | HAY_PETICION) == 0)?;
    // Restos de antes.
    if c & EQUIPO_OCUPADO != 0 {
        r.escribir(BT_CONTROL, EQUIPO_OCUPADO)?;
    }
    if c & HAY_RESPUESTA != 0 {
        r.escribir(BT_CONTROL, HAY_RESPUESTA)?;
    }
    r.escribir(BT_CONTROL, BORRA_ESCRITURA)?;
    for &b in [largo, *funcion, secuencia, *orden].iter().chain(datos) {
        r.escribir(BT_DATO, b)?;
    }
    r.escribir(BT_CONTROL, HAY_PETICION)?;
    loop {
        r.esperar(BT_CONTROL, "la respuesta (BT)", |c| c & HAY_RESPUESTA != 0)?;
        r.escribir(BT_CONTROL, EQUIPO_OCUPADO)?;
        r.escribir(BT_CONTROL, HAY_RESPUESTA)?;
        r.escribir(BT_CONTROL, BORRA_LECTURA)?;
        let n = usize::from(r.leer(BT_DATO)?);
        let mut leidos = Vec::with_capacity(n);
        for _ in 0..n {
            leidos.push(r.leer(BT_DATO)?);
        }
        r.escribir(BT_CONTROL, EQUIPO_OCUPADO)?;
        // función, secuencia, orden, código y datos.
        let [f, s, o, resto @ ..] = leidos.as_slice() else {
            return Err(Fallo::protocolo(format!("respuesta BT de {} bytes", n)));
        };
        // Una respuesta atrasada de otra petición se deja pasar.
        if *s == secuencia {
            let mut salida = alloc::vec![*f, *o];
            salida.extend_from_slice(resto);
            return Ok(salida);
        }
    }
}

// --- SSIF ------------------------------------------------------------------------------------------

fn ssif_bloque(bus: &dyn AparatoI2c, orden: u8, datos: &[u8]) -> Result<(), Fallo> {
    let mut trama = alloc::vec![orden, datos.len() as u8];
    trama.extend_from_slice(datos);
    bus.escribir(&trama, 1000)
}

/// El BMC no reconoce mientras prepara la respuesta: se insiste cada 60 ms.
fn ssif_leer(bus: &dyn AparatoI2c, orden: u8) -> Result<Vec<u8>, Fallo> {
    let mut fallo = Fallo::ausente("IPMI");
    for _ in 0..50 {
        espera::pausa_ms(60);
        match bus.leer_bloque(orden, 1000) {
            Ok(v) => return Ok(v),
            Err(f) => fallo = f,
        }
    }
    Err(fallo.en("el BMC no contestó por SSIF"))
}

fn ssif(bus: &dyn AparatoI2c, peticion: &[u8]) -> Result<Vec<u8>, Fallo> {
    if peticion.len() <= 32 {
        ssif_bloque(bus, 0x02, peticion)?;
    } else {
        let partes: Vec<&[u8]> = peticion.chunks(32).collect();
        for (i, parte) in partes.iter().enumerate() {
            let orden = if i == 0 { 0x06 } else if i + 1 == partes.len() { 0x08 } else { 0x07 };
            ssif_bloque(bus, orden, parte)?;
        }
    }
    let primero = ssif_leer(bus, 0x03)?;
    let [0x00, 0x01, resto @ ..] = primero.as_slice() else { return Ok(primero) };
    let mut salida = resto.to_vec();
    loop {
        let parte = ssif_leer(bus, 0x09)?;
        let Some((&numero, datos)) = parte.split_first() else { return Err(Fallo::protocolo("parte SSIF vacía")) };
        salida.extend_from_slice(datos);
        if numero == 0xff {
            return Ok(salida);
        }
        if salida.len() > MAXIMO {
            return Err(Fallo::protocolo("la respuesta SSIF no acaba"));
        }
    }
}

// --- Común -----------------------------------------------------------------------------------------

pub enum Transporte {
    Kcs(Registro),
    Smic(Registro),
    Bt(Registro),
    Ssif(Box<dyn AparatoI2c>),
}

impl Transporte {
    pub fn nombre(&self) -> &'static str {
        match self {
            Transporte::Kcs(_) => "KCS",
            Transporte::Smic(_) => "SMIC",
            Transporte::Bt(_) => "BT",
            Transporte::Ssif(_) => "SSIF",
        }
    }

    /// Manda la orden y devuelve el código de terminación y los datos.
    pub fn pedir(&self, funcion: u8, orden: u8, datos: &[u8], secuencia: u8) -> Result<Vec<u8>, Fallo> {
        let netfn = funcion << 2;
        let mut peticion = alloc::vec![netfn, orden];
        peticion.extend_from_slice(datos);
        let mut r = match self {
            Transporte::Kcs(r) => {
                let v = kcs(r, &peticion);
                if v.is_err() {
                    // Para que la siguiente empiece limpia.
                    let _ = kcs_abortar(r);
                }
                v?
            }
            Transporte::Smic(r) => smic(r, &peticion)?,
            Transporte::Bt(r) => bt(r, &peticion, secuencia)?,
            Transporte::Ssif(b) => ssif(b.as_ref(), &peticion)?,
        };
        // La respuesta repite la función (impar) y la orden.
        match r.as_slice() {
            [f, o, _, ..] if f >> 2 == funcion | 1 && *o == orden => Ok(r.split_off(2)),
            _ => Err(Fallo::protocolo(format!(
                "respuesta de {} a la orden {:#x}/{:#x} que no le corresponde: {:02x?}",
                self.nombre(),
                funcion,
                orden,
                r.get(..r.len().min(8))
            ))),
        }
    }
}
