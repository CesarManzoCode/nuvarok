//! CTAP 2.0 y 2.1: qué sabe la llave, crear credenciales, firmar aserciones,
//! elegir entre varias llaves y restablecer.

use alloc::string::String;
use alloc::vec::Vec;

use controlador::{Causa, Fallo};

use crate::atestacion::{self, ES256};
use crate::cbor::{self, Valor};
use crate::pin::Permiso;
use crate::{CTAPHID_CBOR, LlaveFido, PLAZO_MS, PLAZO_TOQUE_MS, fallo_estado};

const CREAR: u8 = 0x01;
const FIRMAR: u8 = 0x02;
const INFORMACION: u8 = 0x04;
const RESTABLECER: u8 = 0x07;
const SIGUIENTE: u8 = 0x08;
const ELEGIRME: u8 = 0x0b;

// Banderas de los datos del autenticador.
const BANDERA_PRESENCIA: u8 = 0x01;
const BANDERA_VERIFICADA: u8 = 0x04;
const BANDERA_CREDENCIAL: u8 = 0x40;
const BANDERA_EXTENSIONES: u8 = 0x80;

/// Una orden CBOR: devuelve el mapa de la respuesta (`Nulo` si no trae).
pub(crate) fn pedir(llave: &dyn LlaveFido, orden: u8, parametros: Option<&Valor>, plazo_ms: u32) -> Result<Valor, Fallo> {
    if !llave.info().cbor {
        return Err(Fallo::no_soportado("CTAP2 en una llave que solo habla U2F"));
    }
    let mut m = alloc::vec![orden];
    if let Some(p) = parametros {
        m.extend_from_slice(&p.codificar());
    }
    let r = llave.intercambiar(CTAPHID_CBOR, &m, plazo_ms)?;
    let (&estado, resto) = r.split_first().ok_or_else(|| Fallo::protocolo("respuesta CTAP2 vacía"))?;
    if estado != 0 {
        return Err(fallo_estado(estado));
    }
    if resto.is_empty() {
        return Ok(Valor::Nulo);
    }
    Ok(cbor::leer(resto)?.0)
}

/// Arma un mapa de claves enteras con lo que esté presente.
pub(crate) fn mapa(campos: Vec<(i64, Option<Valor>)>) -> Valor {
    Valor::Mapa(campos.into_iter().filter_map(|(k, v)| v.map(|v| (Valor::Entero(k), v))).collect())
}

#[derive(Clone, Debug, Default)]
pub struct Informacion {
    /// `FIDO_2_1`, `FIDO_2_0`, `U2F_V2`…
    pub versiones: Vec<String>,
    pub extensiones: Vec<String>,
    pub aaguid: [u8; 16],
    /// Cada opción que la llave nombra, con su valor.
    pub opciones: Vec<(String, bool)>,
    pub mensaje_maximo: Option<u64>,
    /// En el orden que prefiere la llave.
    pub protocolos_pin: Vec<u64>,
    pub credenciales_por_lista: Option<u64>,
    pub largo_de_credencial: Option<u64>,
    pub transportes: Vec<String>,
    pub algoritmos: Vec<i64>,
    pub debe_cambiar_pin: bool,
    pub pin_minimo: Option<u64>,
    pub firmware: Option<u64>,
    pub credenciales_libres: Option<u64>,
}

impl Informacion {
    pub fn opcion(&self, nombre: &str) -> Option<bool> {
        self.opciones.iter().find(|(n, _)| n == nombre).map(|(_, v)| *v)
    }
}

fn textos(v: Option<&Valor>) -> Vec<String> {
    v.and_then(Valor::lista).map(|l| l.iter().filter_map(Valor::como_texto).map(String::from).collect()).unwrap_or_default()
}

pub fn informacion(llave: &dyn LlaveFido) -> Result<Informacion, Fallo> {
    let r = pedir(llave, INFORMACION, None, PLAZO_MS)?;
    let n = |k: i64| r.clave(k).and_then(Valor::entero).and_then(|n| u64::try_from(n).ok());
    let mut i = Informacion {
        versiones: textos(r.clave(1)),
        extensiones: textos(r.clave(2)),
        mensaje_maximo: n(0x05),
        credenciales_por_lista: n(0x07),
        largo_de_credencial: n(0x08),
        transportes: textos(r.clave(0x09)),
        debe_cambiar_pin: r.clave(0x0c).and_then(Valor::logico).unwrap_or(false),
        pin_minimo: n(0x0d),
        firmware: n(0x0e),
        credenciales_libres: n(0x14),
        ..Informacion::default()
    };
    if let Some(a) = r.clave(3).and_then(Valor::como_bytes).and_then(|a| a.first_chunk::<16>()) {
        i.aaguid = *a;
    }
    if let Some(m) = r.clave(4).and_then(Valor::mapa) {
        i.opciones = m.iter().filter_map(|(k, v)| Some((String::from(k.como_texto()?), v.logico()?))).collect();
    }
    if let Some(l) = r.clave(6).and_then(Valor::lista) {
        i.protocolos_pin = l.iter().filter_map(Valor::entero).filter_map(|n| u64::try_from(n).ok()).collect();
    }
    if let Some(l) = r.clave(0x0a).and_then(Valor::lista) {
        i.algoritmos = l.iter().filter_map(|a| a.campo("alg").and_then(Valor::entero)).collect();
    }
    Ok(i)
}

/// La descripción de una credencial para las listas.
pub(crate) fn descriptor(id: &[u8]) -> Valor {
    Valor::Mapa(alloc::vec![(Valor::texto("id"), Valor::bytes(id)), (Valor::texto("type"), Valor::texto("public-key"))])
}

#[derive(Clone, Debug, Default)]
pub struct Usuario {
    pub id: Vec<u8>,
    pub nombre: String,
    pub nombre_visible: String,
}

impl Usuario {
    pub(crate) fn a_valor(&self) -> Valor {
        let mut m = alloc::vec![(Valor::texto("id"), Valor::bytes(&self.id))];
        if !self.nombre.is_empty() {
            m.push((Valor::texto("name"), Valor::texto(&self.nombre)));
        }
        if !self.nombre_visible.is_empty() {
            m.push((Valor::texto("displayName"), Valor::texto(&self.nombre_visible)));
        }
        Valor::Mapa(m)
    }

    pub(crate) fn de_valor(v: &Valor) -> Usuario {
        let t = |k: &str| String::from(v.campo(k).and_then(Valor::como_texto).unwrap_or_default());
        Usuario {
            id: v.campo("id").and_then(Valor::como_bytes).unwrap_or_default().to_vec(),
            nombre: t("name"),
            nombre_visible: t("displayName"),
        }
    }
}

/// Los datos que firma la llave.
#[derive(Clone, Debug)]
pub struct DatosAutenticador {
    pub resumen_rp: [u8; 32],
    pub presencia: bool,
    pub verificada: bool,
    pub contador: u32,
    /// Solo al crear: de qué modelo es, el identificador y la clave COSE.
    pub aaguid: [u8; 16],
    pub id_credencial: Vec<u8>,
    pub clave: Option<Valor>,
    pub extensiones: Option<Valor>,
}

impl DatosAutenticador {
    pub fn leer(d: &[u8]) -> Result<DatosAutenticador, Fallo> {
        let roto = || Fallo::protocolo("los datos del autenticador están mal formados");
        let (resumen_rp, r) = d.split_first_chunk::<32>().ok_or_else(roto)?;
        let (&banderas, r) = r.split_first().ok_or_else(roto)?;
        let (contador, mut r) = r.split_first_chunk::<4>().ok_or_else(roto)?;
        let mut a = DatosAutenticador {
            resumen_rp: *resumen_rp,
            presencia: banderas & BANDERA_PRESENCIA != 0,
            verificada: banderas & BANDERA_VERIFICADA != 0,
            contador: u32::from_be_bytes(*contador),
            aaguid: [0; 16],
            id_credencial: Vec::new(),
            clave: None,
            extensiones: None,
        };
        if banderas & BANDERA_CREDENCIAL != 0 {
            let (aaguid, resto) = r.split_first_chunk::<16>().ok_or_else(roto)?;
            let (largo, resto) = resto.split_first_chunk::<2>().ok_or_else(roto)?;
            let (id, resto) = resto.split_at_checked(usize::from(u16::from_be_bytes(*largo))).ok_or_else(roto)?;
            let (clave, n) = cbor::leer(resto)?;
            a.aaguid = *aaguid;
            a.id_credencial = id.to_vec();
            a.clave = Some(clave);
            r = resto.get(n..).ok_or_else(roto)?;
        }
        if banderas & BANDERA_EXTENSIONES != 0 {
            a.extensiones = Some(cbor::leer(r)?.0);
        }
        Ok(a)
    }

    /// Exige que sean de esa parte.
    fn comprobar_rp(&self, rp: &str) -> Result<(), Fallo> {
        if self.resumen_rp != cripto::sha256(rp.as_bytes()) {
            return Err(Fallo::protocolo("la llave firmó para otro sitio"));
        }
        Ok(())
    }
}

/// Lo que se pide al crear una credencial.
#[derive(Clone, Debug, Default)]
pub struct Creacion {
    pub rp: String,
    pub nombre_rp: String,
    pub usuario: Usuario,
    pub resumen_cliente: [u8; 32],
    /// Algoritmos COSE, el preferido primero; vacío es ES256.
    pub algoritmos: Vec<i64>,
    pub excluir: Vec<Vec<u8>>,
    /// Que quede guardada en la llave y se encuentre sin su identificador.
    pub residente: bool,
    /// Protección `credProtect` (1 a 3).
    pub proteccion: Option<u8>,
    /// Pedir la atestación de empresa (1 o 2).
    pub atestacion_de_empresa: Option<u8>,
}

#[derive(Clone, Debug)]
pub struct Credencial {
    pub formato: String,
    /// Los datos del autenticador, crudos: es lo firmado.
    pub datos: Vec<u8>,
    pub atestacion: Valor,
}

/// Crea una credencial. Sin `permiso` la llave solo acepta si no tiene PIN ni
/// verificación, o si no es residente y lo admite.
pub fn crear(llave: &dyn LlaveFido, c: &Creacion, permiso: Option<&Permiso>) -> Result<(Credencial, DatosAutenticador), Fallo> {
    let mut rp = alloc::vec![(Valor::texto("id"), Valor::texto(&c.rp))];
    if !c.nombre_rp.is_empty() {
        rp.push((Valor::texto("name"), Valor::texto(&c.nombre_rp)));
    }
    let algoritmos = if c.algoritmos.is_empty() { &[ES256][..] } else { &c.algoritmos[..] };
    let parametros = Valor::Lista(
        algoritmos
            .iter()
            .map(|&a| Valor::Mapa(alloc::vec![(Valor::texto("alg"), Valor::Entero(a)), (Valor::texto("type"), Valor::texto("public-key"))]))
            .collect(),
    );
    let m = mapa(alloc::vec![
        (1, Some(Valor::bytes(&c.resumen_cliente))),
        (2, Some(Valor::Mapa(rp))),
        (3, Some(c.usuario.a_valor())),
        (4, Some(parametros)),
        (5, (!c.excluir.is_empty()).then(|| Valor::Lista(c.excluir.iter().map(|i| descriptor(i)).collect()))),
        (6, c.proteccion.map(|p| Valor::Mapa(alloc::vec![(Valor::texto("credProtect"), Valor::Entero(i64::from(p)))]))),
        (7, c.residente.then(|| Valor::Mapa(alloc::vec![(Valor::texto("rk"), Valor::Logico(true))]))),
        (8, permiso.map(|p| Valor::Bytes(p.autorizar(&c.resumen_cliente)))),
        (9, permiso.map(|p| Valor::Entero(p.protocolo()))),
        (10, c.atestacion_de_empresa.map(|e| Valor::Entero(i64::from(e)))),
    ]);
    let r = pedir(llave, CREAR, Some(&m), PLAZO_TOQUE_MS)?;
    let (Some(formato), Some(datos)) = (r.clave(1).and_then(Valor::como_texto), r.clave(2).and_then(Valor::como_bytes)) else {
        return Err(Fallo::protocolo("la credencial llegó incompleta"));
    };
    let autenticador = DatosAutenticador::leer(datos)?;
    autenticador.comprobar_rp(&c.rp)?;
    if autenticador.clave.is_none() {
        return Err(Fallo::protocolo("la credencial llegó sin clave pública"));
    }
    let credencial = Credencial {
        formato: String::from(formato),
        datos: datos.to_vec(),
        atestacion: r.clave(3).cloned().unwrap_or(Valor::Nulo),
    };
    atestacion::verificar(&credencial, &autenticador, &c.resumen_cliente)?;
    Ok((credencial, autenticador))
}

#[derive(Clone, Debug)]
pub struct Asercion {
    /// El identificador de la credencial con que se firmó.
    pub credencial: Vec<u8>,
    /// Los datos del autenticador, crudos: es lo firmado.
    pub datos: Vec<u8>,
    pub firma: Vec<u8>,
    pub usuario: Option<Usuario>,
}

impl Asercion {
    /// Comprueba la firma con la clave COSE de la credencial y devuelve los
    /// datos firmados.
    pub fn verificar(&self, rp: &str, resumen_cliente: &[u8; 32], clave: &Valor) -> Result<DatosAutenticador, Fallo> {
        let d = DatosAutenticador::leer(&self.datos)?;
        d.comprobar_rp(rp)?;
        let mut firmado = self.datos.clone();
        firmado.extend_from_slice(resumen_cliente);
        atestacion::verificar_cose(clave, &firmado, &self.firma)?;
        Ok(d)
    }
}

fn asercion(r: &Valor, pedida: Option<&[u8]>) -> Result<Asercion, Fallo> {
    let credencial = r.clave(1).and_then(|c| c.campo("id")).and_then(Valor::como_bytes).or(pedida);
    let (Some(credencial), Some(datos), Some(firma)) =
        (credencial, r.clave(2).and_then(Valor::como_bytes), r.clave(3).and_then(Valor::como_bytes))
    else {
        return Err(Fallo::protocolo("la aserción llegó incompleta"));
    };
    Ok(Asercion {
        credencial: credencial.to_vec(),
        datos: datos.to_vec(),
        firma: firma.to_vec(),
        usuario: r.clave(4).map(Usuario::de_valor),
    })
}

/// Pide las aserciones de `rp`: una por cada credencial que sirva. `permitidas`
/// vacío busca entre las residentes. Con `toque` falso solo pregunta si las
/// conoce.
pub fn firmar(
    llave: &dyn LlaveFido,
    rp: &str,
    resumen_cliente: &[u8; 32],
    permitidas: &[Vec<u8>],
    toque: bool,
    permiso: Option<&Permiso>,
) -> Result<Vec<Asercion>, Fallo> {
    let m = mapa(alloc::vec![
        (1, Some(Valor::texto(rp))),
        (2, Some(Valor::bytes(resumen_cliente))),
        (3, (!permitidas.is_empty()).then(|| Valor::Lista(permitidas.iter().map(|i| descriptor(i)).collect()))),
        (5, (!toque).then(|| Valor::Mapa(alloc::vec![(Valor::texto("up"), Valor::Logico(false))]))),
        (6, permiso.map(|p| Valor::Bytes(p.autorizar(resumen_cliente)))),
        (7, permiso.map(|p| Valor::Entero(p.protocolo()))),
    ]);
    let r = pedir(llave, FIRMAR, Some(&m), PLAZO_TOQUE_MS)?;
    // Con una sola permitida la llave puede no decir cuál fue.
    let unica = match permitidas {
        [u] => Some(&u[..]),
        _ => None,
    };
    let mut todas = alloc::vec![asercion(&r, unica)?];
    let cuantas = r.clave(5).and_then(Valor::entero).unwrap_or(1);
    for _ in 1..cuantas.min(64) {
        let r = pedir(llave, SIGUIENTE, None, PLAZO_MS)?;
        todas.push(asercion(&r, unica)?);
    }
    Ok(todas)
}

/// Espera a que toquen esta llave: para elegir entre varias.
pub fn elegirme(llave: &dyn LlaveFido) -> Result<(), Fallo> {
    pedir(llave, ELEGIRME, None, PLAZO_TOQUE_MS).map(|_| ())
}

/// Borra la llave entera: credenciales y PIN. La llave pide un toque y solo lo
/// acepta recién enchufada.
pub fn restablecer(llave: &dyn LlaveFido) -> Result<(), Fallo> {
    pedir(llave, RESTABLECER, None, PLAZO_TOQUE_MS)
        .map(|_| ())
        .map_err(|f| if f.causa == Causa::Rechazado { f.en("restablecer: solo recién enchufada") } else { f })
}
