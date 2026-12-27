//! Las credenciales guardadas en la llave (listar, cambiar el usuario, borrar)
//! y su configuración. Todo pide un permiso.

use alloc::string::String;
use alloc::vec::Vec;

use controlador::Fallo;

use crate::cbor::Valor;
use crate::ctap2::{Usuario, descriptor, mapa, pedir};
use crate::pin::Permiso;
use crate::{LlaveFido, PLAZO_MS, PLAZO_TOQUE_MS, estado_de};

const CREDENCIALES: u8 = 0x0a;
/// La de las llaves 2.1 previas.
const CREDENCIALES_PREVIA: u8 = 0x41;
const CONFIGURACION: u8 = 0x0d;

const CUANTAS: u8 = 0x01;
const PRIMER_SITIO: u8 = 0x02;
const OTRO_SITIO: u8 = 0x03;
const PRIMERA: u8 = 0x04;
const OTRA: u8 = 0x05;
const BORRAR: u8 = 0x06;
const CAMBIAR_USUARIO: u8 = 0x07;

const ORDEN_DESCONOCIDA: u8 = 0x01;
/// Estado «no hay credenciales».
const SIN_CREDENCIALES: u8 = 0x2e;
const MAX_LISTA: u64 = 1024;

fn sub(llave: &dyn LlaveFido, p: &Permiso, suborden: u8, parametros: Option<Valor>) -> Result<Valor, Fallo> {
    // Se autoriza la suborden seguida de sus parámetros.
    let mut firmado = alloc::vec![suborden];
    if let Some(v) = &parametros {
        firmado.extend_from_slice(&v.codificar());
    }
    let m = mapa(alloc::vec![
        (1, Some(Valor::Entero(i64::from(suborden)))),
        (2, parametros),
        (3, Some(Valor::Entero(p.protocolo()))),
        (4, Some(Valor::Bytes(p.autorizar(&firmado)))),
    ]);
    orden(llave, &m)
}

/// La orden definitiva o, si la llave no la tiene, la previa.
fn orden(llave: &dyn LlaveFido, m: &Valor) -> Result<Valor, Fallo> {
    match pedir(llave, CREDENCIALES, Some(m), PLAZO_MS) {
        Err(f) if estado_de(&f) == Some(ORDEN_DESCONOCIDA) => pedir(llave, CREDENCIALES_PREVIA, Some(m), PLAZO_MS),
        r => r,
    }
}

/// Las dos órdenes de «sigue» no llevan permiso.
fn sigue(llave: &dyn LlaveFido, suborden: u8) -> Result<Valor, Fallo> {
    orden(llave, &mapa(alloc::vec![(1, Some(Valor::Entero(i64::from(suborden))))]))
}

fn numero(v: &Valor, k: i64) -> u64 {
    v.clave(k).and_then(Valor::entero).and_then(|n| u64::try_from(n).ok()).unwrap_or(0)
}

/// Cuántas credenciales hay guardadas y cuántas más caben.
pub fn cuantas(llave: &dyn LlaveFido, p: &Permiso) -> Result<(u64, u64), Fallo> {
    let r = sub(llave, p, CUANTAS, None)?;
    Ok((numero(&r, 1), numero(&r, 2)))
}

pub struct Sitio {
    pub rp: String,
    pub resumen: [u8; 32],
}

fn sitio(r: &Valor) -> Option<Sitio> {
    let resumen = *r.clave(4)?.como_bytes()?.first_chunk::<32>()?;
    let rp = String::from(r.clave(3).and_then(|v| v.campo("id")).and_then(Valor::como_texto).unwrap_or_default());
    Some(Sitio { rp, resumen })
}

/// Los sitios con credenciales guardadas.
pub fn sitios(llave: &dyn LlaveFido, p: &Permiso) -> Result<Vec<Sitio>, Fallo> {
    let primero = match sub(llave, p, PRIMER_SITIO, None) {
        Err(f) if estado_de(&f) == Some(SIN_CREDENCIALES) => return Ok(Vec::new()),
        r => r?,
    };
    let total = numero(&primero, 5);
    let mut todos: Vec<Sitio> = sitio(&primero).into_iter().collect();
    for _ in 1..total.min(MAX_LISTA) {
        todos.extend(sitio(&sigue(llave, OTRO_SITIO)?));
    }
    Ok(todos)
}

pub struct Guardada {
    pub id: Vec<u8>,
    pub usuario: Usuario,
    /// La clave pública como COSE_Key.
    pub clave: Valor,
    pub proteccion: u64,
    /// La clave de su blob grande, si tiene.
    pub clave_blob: Option<Vec<u8>>,
}

fn guardada(r: &Valor) -> Option<Guardada> {
    Some(Guardada {
        id: r.clave(7)?.campo("id")?.como_bytes()?.to_vec(),
        usuario: r.clave(6).map(Usuario::de_valor).unwrap_or_default(),
        clave: r.clave(8).cloned().unwrap_or(Valor::Nulo),
        proteccion: numero(r, 0x0a),
        clave_blob: r.clave(0x0b).and_then(Valor::como_bytes).map(<[u8]>::to_vec),
    })
}

/// Las credenciales de un sitio.
pub fn credenciales(llave: &dyn LlaveFido, p: &Permiso, sitio: &Sitio) -> Result<Vec<Guardada>, Fallo> {
    let parametros = mapa(alloc::vec![(1, Some(Valor::bytes(&sitio.resumen)))]);
    let primera = match sub(llave, p, PRIMERA, Some(parametros)) {
        Err(f) if estado_de(&f) == Some(SIN_CREDENCIALES) => return Ok(Vec::new()),
        r => r?,
    };
    let total = numero(&primera, 9);
    let mut todas: Vec<Guardada> = guardada(&primera).into_iter().collect();
    for _ in 1..total.min(MAX_LISTA) {
        todas.extend(guardada(&sigue(llave, OTRA)?));
    }
    Ok(todas)
}

pub fn borrar(llave: &dyn LlaveFido, p: &Permiso, id: &[u8]) -> Result<(), Fallo> {
    let parametros = mapa(alloc::vec![(2, Some(descriptor(id)))]);
    sub(llave, p, BORRAR, Some(parametros)).map(|_| ())
}

pub fn cambiar_usuario(llave: &dyn LlaveFido, p: &Permiso, id: &[u8], usuario: &Usuario) -> Result<(), Fallo> {
    let parametros = mapa(alloc::vec![(2, Some(descriptor(id))), (3, Some(usuario.a_valor()))]);
    sub(llave, p, CAMBIAR_USUARIO, Some(parametros)).map(|_| ())
}

/// Un cambio de configuración de la llave.
pub enum Ajuste {
    /// Permitir la atestación de empresa.
    AtestacionDeEmpresa,
    /// Pedir siempre verificar a la persona, o dejar de pedirlo.
    VerificarSiempre,
    PinMinimo { largo: Option<u8>, obligar_a_cambiar: bool },
}

pub fn configurar(llave: &dyn LlaveFido, p: Option<&Permiso>, ajuste: Ajuste) -> Result<(), Fallo> {
    let (suborden, parametros) = match ajuste {
        Ajuste::AtestacionDeEmpresa => (0x01u8, None),
        Ajuste::VerificarSiempre => (0x02, None),
        Ajuste::PinMinimo { largo, obligar_a_cambiar } => (
            0x03,
            Some(mapa(alloc::vec![
                (1, largo.map(|l| Valor::Entero(i64::from(l)))),
                (3, obligar_a_cambiar.then_some(Valor::Logico(true))),
            ])),
        ),
    };
    // 32 bytes 0xff, la orden, la suborden y sus parámetros.
    let mut firmado = alloc::vec![0xff; 32];
    firmado.extend_from_slice(&[CONFIGURACION, suborden]);
    if let Some(v) = &parametros {
        firmado.extend_from_slice(&v.codificar());
    }
    let m = mapa(alloc::vec![
        (1, Some(Valor::Entero(i64::from(suborden)))),
        (2, parametros),
        (3, p.map(|p| Valor::Entero(p.protocolo()))),
        (4, p.map(|p| Valor::Bytes(p.autorizar(&firmado)))),
    ]);
    pedir(llave, CONFIGURACION, Some(&m), PLAZO_TOQUE_MS).map(|_| ())
}
