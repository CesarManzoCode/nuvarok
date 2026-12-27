//! El túnel TLS de EAP en su hilo, y lo que se dice dentro.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca::sinc::{Condvar, Mutex};
use biblioteca::tiempo::{Duracion, pared, plazo_en};
use biblioteca::hilo;
use cripto::hash::Hash;
use cripto::md;
use paquetes::Transporte;
use paquetes::tls::{Conexion, Config, Opciones};

use super::mschap::Respuesta;
use super::{Credencial, Interno, tipo};
use crate::primeros;

/// Lo que comparten el hilo del túnel y quien le da los paquetes.
struct Cola {
    entrada: Vec<u8>,
    leido: usize,
    salida: Vec<u8>,
    /// El hilo se quedó sin datos.
    esperando: bool,
    /// Nadie espera ya el resultado.
    abandonado: bool,
    fin: Option<Result<Vec<u8>, String>>,
    huella: Option<[u8; 32]>,
}

struct Comun {
    cola: Mutex<Cola>,
    cambio: Condvar,
}

/// El transporte que ve TLS: leer se detiene hasta que lleguen más paquetes.
struct Hilo(Arc<Comun>);

/// El código con que termina una lectura abandonada.
const ABANDONADO: i64 = -1;

impl Transporte for Hilo {
    fn leer(&mut self, destino: &mut [u8]) -> Result<usize, i64> {
        let mut c = self.0.cola.tomar();
        while c.leido >= c.entrada.len() {
            if c.abandonado {
                return Err(ABANDONADO);
            }
            c.entrada.clear();
            c.leido = 0;
            c.esperando = true;
            self.0.cambio.avisar_todos();
            c = self.0.cambio.esperar(c);
        }
        let desde = c.leido;
        let n = destino.len().min(c.entrada.len() - desde);
        destino[..n].copy_from_slice(&c.entrada[desde..desde + n]);
        c.leido = desde + n;
        Ok(n)
    }

    fn escribir(&mut self, datos: &[u8]) -> Result<usize, i64> {
        self.0.cola.tomar().salida.extend_from_slice(datos);
        Ok(datos.len())
    }
}

pub(super) struct Tunel(Arc<Comun>);

/// Lo más que se espera a que el hilo haga sus cálculos.
const PLAZO: Duracion = Duracion::desde_s(20);

impl Tunel {
    pub fn nuevo(con: Arc<Credencial>, metodo: u8) -> Result<Tunel, String> {
        let comun = Arc::new(Comun {
            cola: Mutex::new(Cola {
                entrada: Vec::new(),
                leido: 0,
                salida: Vec::new(),
                esperando: false,
                abandonado: false,
                fin: None,
                huella: None,
            }),
            cambio: Condvar::new(),
        });
        let suyo = comun.clone();
        hilo::lanzar("eap", move || {
            let r = conversar(&con, metodo, &suyo);
            suyo.cola.tomar().fin = Some(r);
            suyo.cambio.avisar_todos();
            0
        })
        .map_err(|e| format!("no se pudo crear el hilo de EAP: {:?}", e))?;
        Ok(Tunel(comun))
    }

    /// Le da lo que llegó y contesta lo que hay que mandar.
    pub fn girar(&self, entrada: &[u8]) -> Vec<u8> {
        let mut c = self.0.cola.tomar();
        if !entrada.is_empty() {
            c.entrada.extend_from_slice(entrada);
            c.esperando = false;
            self.0.cambio.avisar_todos();
        }
        let plazo = plazo_en(PLAZO);
        while !c.esperando && c.fin.is_none() {
            let (otra, vencio) = self.0.cambio.esperar_hasta(c, plazo);
            c = otra;
            if vencio {
                c.fin = Some(Err(String::from("los cálculos de EAP tardaron demasiado")));
            }
        }
        core::mem::take(&mut c.salida)
    }

    pub fn fin(&self) -> Option<Result<Vec<u8>, String>> {
        self.0.cola.tomar().fin.clone()
    }

    pub fn huella(&self) -> Option<[u8; 32]> {
        self.0.cola.tomar().huella
    }
}

impl Drop for Tunel {
    fn drop(&mut self) {
        self.0.cola.tomar().abandonado = true;
        self.0.cambio.avisar_todos();
    }
}

type Tls = Conexion<Hilo>;

/// El método entero, hasta la MSK.
fn conversar(con: &Credencial, metodo: u8, comun: &Arc<Comun>) -> Result<Vec<u8>, String> {
    let semilla = crate::azar::<32>().ok_or("el sistema no dio números al azar")?;
    let config = Config {
        nombre: &con.servidor,
        raices: &con.raices,
        ahora: (pared().max(0) / 1_000_000_000) as u64,
        semilla,
    };
    let opciones = Opciones { confianza: con.confianza, identidad: con.certificado.as_ref(), alpn: None };
    let mut tls = Conexion::conectar_con(Hilo(comun.clone()), &config, &opciones).map_err(|e| e.to_string())?;
    comun.cola.tomar().huella = Some(tls.huella());

    let etiqueta: &[u8] = match (tls.es_13(), metodo) {
        (true, _) => b"EXPORTER_EAP_TLS_Key_Material",
        (false, tipo::TTLS) => b"ttls keying material",
        _ => b"client EAP encryption",
    };
    let claves = tls.exportar(etiqueta, &[metodo], 128).map_err(|e| e.to_string())?;
    match metodo {
        tipo::TLS => {
            if tls.es_13() {
                // El servidor confirma que aceptó el certificado con un byte en 0.
                let mut b = [0u8; 16];
                if recibir(&mut tls, &mut b)? != [0] {
                    return Err(String::from("el servidor no confirmó el certificado"));
                }
            }
            Ok(claves[..64].to_vec())
        }
        tipo::PEAP => peap(con, &mut tls, &claves),
        _ => {
            ttls(con, &mut tls)?;
            Ok(claves[..64].to_vec())
        }
    }
}

/// Lo de un registro.
fn recibir<'a>(tls: &mut Tls, donde: &'a mut [u8]) -> Result<&'a [u8], String> {
    let n = tls.recibir(donde).map_err(|e| e.to_string())?;
    if n == 0 {
        return Err(String::from("el servidor cerró el túnel antes de terminar"));
    }
    Ok(&donde[..n])
}

/// Un método EAP dentro del túnel.
struct Interior<'a> {
    con: &'a Credencial,
    respuesta: Option<Respuesta>,
    /// Se probó la identidad (y, si el método lo permite, la del servidor).
    hecho: bool,
    clave: [u8; 32],
}

impl<'a> Interior<'a> {
    fn nuevo(con: &'a Credencial) -> Interior<'a> {
        Interior { con, respuesta: None, hecho: false, clave: [0; 32] }
    }

    fn metodo(&self) -> u8 {
        match self.con.interno {
            Interno::Mschapv2 | Interno::Pap => tipo::MSCHAPV2,
            Interno::Gtc => tipo::GTC,
            Interno::Md5 => tipo::MD5,
        }
    }

    /// Atiende una petición (desde su tipo) y arma la respuesta (también).
    fn atender(&mut self, id: u8, cuerpo: &[u8]) -> Result<Vec<u8>, String> {
        let (&t, d) = cuerpo.split_first().ok_or("el servidor mandó un mensaje vacío en el túnel")?;
        match t {
            tipo::IDENTIDAD => Ok([&[tipo::IDENTIDAD][..], &self.con.usuario].concat()),
            tipo::AVISO => Ok(vec![tipo::AVISO]),
            _ if t != self.metodo() => Ok(vec![tipo::NO, self.metodo()]),
            tipo::GTC => {
                self.hecho = true;
                Ok([&[tipo::GTC][..], &self.con.contrasena].concat())
            }
            tipo::MD5 => {
                let reto = d.first().and_then(|&n| d.get(1..1 + usize::from(n))).ok_or("reto MD5 cortado")?;
                self.hecho = true;
                Ok([&[tipo::MD5, 16][..], &md::md5(&[&[id], &self.con.contrasena, reto])].concat())
            }
            _ => self.mschapv2(d),
        }
    }

    fn mschapv2(&mut self, d: &[u8]) -> Result<Vec<u8>, String> {
        const RETO: u8 = 1;
        const CONTESTA: u8 = 2;
        const BIEN: u8 = 3;
        const MAL: u8 = 4;
        match d {
            // Código, id, largo (2), largo del reto y el reto.
            [RETO, id, _, _, 16, resto @ ..] if resto.len() >= 16 => {
                let reto: [u8; 16] = primeros(resto);
                let r = Respuesta::nueva(&self.con.usuario, &self.con.contrasena, &reto)
                    .ok_or("no se pudo preparar la respuesta MSCHAPv2")?;
                let largo = (54 + self.con.usuario.len()) as u16;
                let mut s = vec![tipo::MSCHAPV2, CONTESTA, *id];
                s.extend_from_slice(&largo.to_be_bytes());
                s.push(49);
                s.extend_from_slice(&r.reto_propio);
                s.extend_from_slice(&[0; 8]);
                s.extend_from_slice(&r.nt);
                s.push(0);
                s.extend_from_slice(&self.con.usuario);
                self.respuesta = Some(r);
                Ok(s)
            }
            [BIEN, _, _, _, mensaje @ ..] => {
                let r = self.respuesta.as_ref().ok_or("el servidor confirmó algo que no se le mandó")?;
                if !r.servidor_bueno(mensaje) {
                    return Err(String::from("el servidor no sabe la contraseña: no es el de la red"));
                }
                self.clave = r.claves();
                self.hecho = true;
                Ok(vec![tipo::MSCHAPV2, BIEN])
            }
            [MAL, _, _, _, mensaje @ ..] => Err(rechazo(mensaje)),
            _ => Err(String::from("un mensaje MSCHAPv2 está mal formado")),
        }
    }
}

/// El texto de un rechazo de MSCHAPv2 (`E=código R=…`).
fn rechazo(mensaje: &[u8]) -> String {
    let texto = String::from_utf8_lossy(mensaje).to_string();
    let codigo = texto.split_whitespace().find_map(|p| p.strip_prefix("E=")).and_then(|n| n.parse::<u32>().ok());
    let que = match codigo {
        Some(646) => "a esta hora no se le permite entrar",
        Some(647) => "la cuenta está desactivada",
        Some(648) => "la contraseña caducó",
        Some(649) => "la cuenta no tiene permiso de conectarse",
        Some(691) => "el usuario o la contraseña no son correctos",
        _ => "el servidor rechazó la contraseña",
    };
    format!("{} ({})", que, texto)
}

/// La PRF+ de PEAP versión 0.
fn prf_mas(clave: &[u8], etiqueta: &[u8], semilla: &[u8], largo: usize) -> Vec<u8> {
    let mut r = Vec::with_capacity(largo + 20);
    let mut previo = Vec::new();
    let mut i = 1u8;
    while r.len() < largo {
        previo = Hash::Sha1.hmac(clave, &[&previo, etiqueta, semilla, &[i, 0, 0]]);
        r.extend_from_slice(&previo);
        i = i.wrapping_add(1);
    }
    r.truncate(largo);
    r
}

/// Los TLV del final de PEAP.
const RESULTADO: u16 = 3;
const ATADURA: u16 = 12;
/// Lo que mide el de atadura con su cabecera, y dónde lleva su MIC.
const LARGO_ATADURA: usize = 60;
const MIC_ATADURA: usize = 40;

/// La segunda fase de PEAP: un EAP completo y el acuerdo del resultado, que además
/// ata las claves del método de dentro a las del túnel.
fn peap(con: &Credencial, tls: &mut Tls, claves: &[u8]) -> Result<Vec<u8>, String> {
    let mut dentro = Interior::nuevo(con);
    let mut b = vec![0u8; 16384];
    loop {
        let d = recibir(tls, &mut b)?;
        // Los de dentro van sin la cabecera EAP, salvo el del resultado; hay
        // servidores que la mandan siempre.
        let entero = matches!(d, [1..=4, _, a, b, _, ..] if usize::from(u16::from_be_bytes([*a, *b])) == d.len());
        let (id, cuerpo) = if entero { (d[1], &d[4..]) } else { (0, d) };
        let mut msk = None;
        let r = if cuerpo.first() == Some(&tipo::TLV) {
            let (r, m) = resultado(&dentro, &cuerpo[1..], claves)?;
            msk = m;
            r
        } else {
            dentro.atender(id, cuerpo)?
        };
        let salida = if entero { super::paquete(2, id, &r) } else { r };
        tls.mandar(&salida).map_err(|e| e.to_string())?;
        if let Some(m) = msk {
            return Ok(m);
        }
    }
}

/// Atiende los TLV del resultado. Contesta la respuesta y, si todo quedó bien, la MSK.
fn resultado(dentro: &Interior<'_>, mut d: &[u8], claves: &[u8]) -> Result<(Vec<u8>, Option<Vec<u8>>), String> {
    let mut bien = None;
    let mut atadura = None;
    while let [a, b, c, e, resto @ ..] = d {
        // Los dos bits altos no son del tipo.
        let t = u16::from_be_bytes([*a, *b]) & 0x3fff;
        let largo = usize::from(u16::from_be_bytes([*c, *e]));
        let valor = resto.get(..largo).ok_or("un TLV de PEAP llegó cortado")?;
        match t {
            RESULTADO => bien = Some(valor == [0, 1]),
            ATADURA => atadura = d.get(..4 + largo),
            _ => {}
        }
        d = &resto[largo..];
    }
    if bien != Some(true) {
        return Err(String::from("el servidor rechazó la identidad dentro del túnel"));
    }
    if !dentro.hecho {
        return Err(String::from("el servidor dio por buena la identidad sin comprobarla"));
    }
    let mut r = vec![tipo::TLV, 0x80, RESULTADO as u8, 0, 2, 0, 1];
    let Some(suyo) = atadura else { return Ok((r, Some(claves[..64].to_vec()))) };
    if suyo.len() != LARGO_ATADURA || suyo[5] != 0 || suyo[7] != 0 {
        return Err(String::from("la atadura de claves de PEAP no tiene la forma esperada"));
    }
    let juntas = prf_mas(&claves[..40], b"Inner Methods Compound Keys", &dentro.clave, 60);
    let (ipmk, cmk) = juntas.split_at(40);
    let mic = |tlv: &[u8]| {
        let mut limpio = tlv.to_vec();
        limpio[MIC_ATADURA..].fill(0);
        Hash::Sha1.hmac(cmk, &[&limpio, &[tipo::PEAP]])
    };
    if !cripto::igual_constante(&mic(suyo), &suyo[MIC_ATADURA..]) {
        return Err(String::from("las claves de dentro del túnel no son las de fuera: alguien está en medio"));
    }
    let mut mio = suyo.to_vec();
    // Es la respuesta, con el mismo nonce.
    mio[7] = 1;
    let firma = mic(&mio);
    mio[MIC_ATADURA..].copy_from_slice(&firma);
    r.extend_from_slice(&mio);
    Ok((r, Some(prf_mas(ipmk, b"Session Key Generating Function", &[0], 64))))
}

// --- TTLS --------------------------------------------------------------------------------------

/// Los AVP que se usan y el fabricante de los de MS-CHAP.
const USUARIO: u32 = 1;
const CONTRASENA: u32 = 2;
const MENSAJE_EAP: u32 = 79;
const MICROSOFT: u32 = 311;
const MS_ERROR: u32 = 2;
const MS_RETO: u32 = 11;
const MS_RESPUESTA_2: u32 = 25;
const MS_EXITO_2: u32 = 26;

/// Un AVP obligatorio, con su relleno.
fn poner_avp(s: &mut Vec<u8>, codigo: u32, fabricante: u32, valor: &[u8]) {
    let largo = valor.len() + if fabricante != 0 { 12 } else { 8 };
    s.extend_from_slice(&codigo.to_be_bytes());
    s.push(if fabricante != 0 { 0xc0 } else { 0x40 });
    s.extend_from_slice(&(largo as u32).to_be_bytes()[1..]);
    if fabricante != 0 {
        s.extend_from_slice(&fabricante.to_be_bytes());
    }
    s.extend_from_slice(valor);
    s.resize(s.len().next_multiple_of(4), 0);
}

/// Los AVP de un mensaje: código, fabricante y valor.
fn leer_avp(mut d: &[u8]) -> Result<Vec<(u32, u32, &[u8])>, String> {
    let mut r = Vec::new();
    while !d.is_empty() {
        let cortado = "un AVP de TTLS llegó cortado";
        let (c, _) = d.split_first_chunk::<8>().ok_or(cortado)?;
        let codigo = u32::from_be_bytes(primeros(&c[..4]));
        let largo = usize::from(c[5]) << 16 | usize::from(c[6]) << 8 | usize::from(c[7]);
        let con_fabricante = c[4] & 0x80 != 0;
        let desde = if con_fabricante { 12 } else { 8 };
        let valor = d.get(desde..largo).ok_or(cortado)?;
        let fabricante = if con_fabricante { u32::from_be_bytes(primeros(&d[8..12])) } else { 0 };
        r.push((codigo, fabricante, valor));
        d = d.get(largo.next_multiple_of(4)..).unwrap_or(&[]);
    }
    Ok(r)
}

fn ttls(con: &Credencial, tls: &mut Tls) -> Result<(), String> {
    let mut s = Vec::new();
    match con.interno {
        Interno::Pap => {
            let mut clave = con.contrasena.clone();
            clave.resize(clave.len().max(1).next_multiple_of(16), 0);
            poner_avp(&mut s, USUARIO, 0, &con.usuario);
            poner_avp(&mut s, CONTRASENA, 0, &clave);
            cripto::borrar(&mut clave);
            // El servidor contesta ya con el éxito o el fracaso de EAP.
            tls.mandar(&s).map_err(|e| e.to_string())
        }
        Interno::Mschapv2 => {
            let reto = tls.exportar(b"ttls challenge", &[], 17).map_err(|e| e.to_string())?;
            let r = Respuesta::nueva(&con.usuario, &con.contrasena, &primeros(&reto)).ok_or("no se pudo preparar la respuesta MSCHAPv2")?;
            let valor = [&[reto[16], 0][..], &r.reto_propio, &[0; 8], &r.nt].concat();
            poner_avp(&mut s, USUARIO, 0, &con.usuario);
            poner_avp(&mut s, MS_RETO, MICROSOFT, &reto[..16]);
            poner_avp(&mut s, MS_RESPUESTA_2, MICROSOFT, &valor);
            tls.mandar(&s).map_err(|e| e.to_string())?;
            let mut b = vec![0u8; 16384];
            for (codigo, fabricante, v) in leer_avp(recibir(tls, &mut b)?)? {
                match (fabricante, codigo) {
                    // Los dos llevan delante el identificador.
                    (MICROSOFT, MS_EXITO_2) if r.servidor_bueno(v.get(1..).unwrap_or(&[])) => return Ok(()),
                    (MICROSOFT, MS_EXITO_2) => {
                        return Err(String::from("el servidor no sabe la contraseña: no es el de la red"));
                    }
                    (MICROSOFT, MS_ERROR) => return Err(rechazo(v.get(1..).unwrap_or(&[]))),
                    _ => {}
                }
            }
            Err(String::from("el servidor no contestó a MSCHAPv2"))
        }
        Interno::Gtc | Interno::Md5 => {
            let mut dentro = Interior::nuevo(con);
            let identidad = dentro.atender(0, &[tipo::IDENTIDAD])?;
            poner_avp(&mut s, MENSAJE_EAP, 0, &super::paquete(2, 0, &identidad));
            tls.mandar(&s).map_err(|e| e.to_string())?;
            let mut b = vec![0u8; 16384];
            while !dentro.hecho {
                // Un paquete largo puede venir partido en varios AVP.
                let eap: Vec<u8> =
                    leer_avp(recibir(tls, &mut b)?)?.into_iter().filter(|a| a.0 == MENSAJE_EAP && a.1 == 0).flat_map(|a| a.2.to_vec()).collect();
                let [1, id, _, _, cuerpo @ ..] = &eap[..] else {
                    return Err(String::from("el servidor mandó otra cosa que EAP en el túnel"));
                };
                let r = dentro.atender(*id, cuerpo)?;
                let mut s = Vec::new();
                poner_avp(&mut s, MENSAJE_EAP, 0, &super::paquete(2, *id, &r));
                tls.mandar(&s).map_err(|e| e.to_string())?;
            }
            Ok(())
        }
    }
}
