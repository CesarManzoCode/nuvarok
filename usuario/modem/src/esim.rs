//! eSIM: la parte local del LPA (GSMA SGP.22, funciones ES10c) sobre un canal
//! lógico a la eUICC: identidad, perfiles, avisos pendientes y lo que la
//! descarga de un perfil (`descarga`) le pide.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::bytes::{a_hex, bcd_invertido};
use crate::protocolo::Protocolo;
use crate::tipos::*;

/// La aplicación ISD-R de la eUICC.
pub const ISD_R: [u8; 16] = [0xa0, 0x00, 0x00, 0x05, 0x59, 0x10, 0x10, 0xff, 0xff, 0xff, 0xff, 0x89, 0x00, 0x00, 0x01, 0x00];
/// Lo más que va en cada bloque de una orden.
const BLOQUE: usize = 120;
/// Lo más que se acepta de una respuesta.
const TOPE: usize = 64 * 1024;

/// Un elemento BER: etiqueta, contenido y lo que sigue.
fn elemento(d: &[u8]) -> Option<(u32, &[u8], &[u8])> {
    let primero = *d.first()?;
    let mut etiqueta = u32::from(primero);
    let mut en = 1;
    if primero & 0x1f == 0x1f {
        loop {
            let b = *d.get(en)?;
            etiqueta = etiqueta.checked_mul(256)? | u32::from(b);
            en += 1;
            if b & 0x80 == 0 {
                break;
            }
        }
    }
    let l = *d.get(en)?;
    en += 1;
    let largo = match l {
        0..=0x7f => usize::from(l),
        0x81..=0x83 => {
            let n = usize::from(l & 0x7f);
            let v = d.get(en..en + n)?.iter().fold(0usize, |a, b| a << 8 | usize::from(*b));
            en += n;
            v
        }
        _ => return None,
    };
    let fin = en.checked_add(largo)?;
    Some((etiqueta, d.get(en..fin)?, d.get(fin..)?))
}

fn hijos(mut d: &[u8]) -> Vec<(u32, &[u8])> {
    let mut r = Vec::new();
    while let Some((e, v, resto)) = elemento(d) {
        r.push((e, v));
        d = resto;
    }
    r
}

fn hijo(d: &[u8], etiqueta: u32) -> Option<&[u8]> {
    hijos(d).into_iter().find(|(e, _)| *e == etiqueta).map(|(_, v)| v)
}

/// Arma un elemento.
fn tlv(etiqueta: u32, valor: &[u8]) -> Vec<u8> {
    let mut r: Vec<u8> = etiqueta.to_be_bytes().into_iter().skip_while(|b| *b == 0).collect();
    let n = valor.len();
    match n {
        0..=0x7f => r.push(n as u8),
        0x80..=0xff => r.extend_from_slice(&[0x81, n as u8]),
        _ => r.extend_from_slice(&[0x82, (n >> 8) as u8, n as u8]),
    }
    r.extend_from_slice(valor);
    r
}

/// Un ICCID en cifras a sus 10 bytes BCD invertidos, rellenos con F.
fn iccid_bcd(t: &str) -> R<[u8; 10]> {
    if t.is_empty() || t.len() > 20 || !t.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ErrorModem::nuevo(Clase::Argumento, format!("«{}» no es un ICCID", t)));
    }
    let mut r = [0xffu8; 10];
    for (r, par) in r.iter_mut().zip(t.as_bytes().chunks(2)) {
        *r = (par[0] - b'0') | par.get(1).map_or(0xf0, |b| (b - b'0') << 4);
    }
    Ok(r)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Perfil {
    pub iccid: String,
    pub aid: String,
    pub habilitado: bool,
    pub apodo: String,
    pub proveedor: String,
    pub nombre: String,
    /// 0 de pruebas, 1 de aprovisionamiento, 2 operativo.
    pub clase: u8,
}

/// Algo que la eUICC tiene pendiente de avisar al servidor del operador.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Aviso {
    pub numero: u32,
    pub direccion: String,
    pub iccid: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cambio {
    Habilitar,
    Deshabilitar,
    Borrar,
}

/// Lo que hace falta de quien lleva la tarjeta: el módem, o `mando` desde un
/// programa.
pub trait Tarjeta {
    fn canal_abrir(&mut self, aid: &[u8]) -> R<u8>;
    fn apdu(&mut self, canal: u8, apdu: &[u8]) -> R<Vec<u8>>;
    fn canal_cerrar(&mut self, canal: u8) -> R<()>;
}

impl<P: Protocolo + ?Sized> Tarjeta for P {
    fn canal_abrir(&mut self, aid: &[u8]) -> R<u8> {
        Protocolo::canal_abrir(self, aid)
    }

    fn apdu(&mut self, canal: u8, apdu: &[u8]) -> R<Vec<u8>> {
        Protocolo::apdu(self, canal, apdu)
    }

    fn canal_cerrar(&mut self, canal: u8) -> R<()> {
        Protocolo::canal_cerrar(self, canal)
    }
}

/// Cómo acabó la instalación de un perfil.
pub struct Instalado {
    /// El aviso para el servidor y su número en la eUICC.
    pub aviso: Vec<u8>,
    pub numero: u32,
    pub iccid: String,
    pub resultado: R<()>,
}

/// El elemento entero (con etiqueta y largo) que lleva `etiqueta`.
fn entero(d: &[u8], etiqueta: u32) -> R<&[u8]> {
    let mut resto = d;
    while let Some((e, _, sigue)) = elemento(resto) {
        if e == etiqueta {
            return Ok(&resto[..resto.len() - sigue.len()]);
        }
        resto = sigue;
    }
    Err(ErrorModem::formato(format!("falta el elemento {:X}", etiqueta)))
}

/// Un canal abierto a la eUICC.
pub struct Euicc<'a, T: Tarjeta + ?Sized> {
    modem: &'a mut T,
    canal: u8,
}

impl<'a, T: Tarjeta + ?Sized> Euicc<'a, T> {
    pub fn abrir(modem: &'a mut T) -> R<Euicc<'a, T>> {
        let canal = modem.canal_abrir(&ISD_R).map_err(|e| e.en("abrir la eUICC (¿la tarjeta es eSIM?)"))?;
        Ok(Euicc { modem, canal })
    }

    fn clase(&self, base: u8) -> u8 {
        // Los canales 4 a 19 usan la otra codificación (ISO 7816-4).
        if self.canal < 4 { base | self.canal } else { base | 0x40 | ((self.canal - 4) & 0x0f) }
    }

    /// Manda una orden ES10 en bloques STORE DATA y junta la respuesta.
    fn orden(&mut self, datos: &[u8]) -> R<Vec<u8>> {
        let bloques: Vec<&[u8]> = datos.chunks(BLOQUE).collect();
        let mut respuesta = Vec::new();
        for (i, b) in bloques.iter().enumerate() {
            // P1: 0x11 quedan más, 0x91 es el último.
            let p1 = if i + 1 == bloques.len() { 0x91 } else { 0x11 };
            let mut apdu = alloc::vec![self.clase(0x80), 0xe2, p1, i as u8, b.len() as u8];
            apdu.extend_from_slice(b);
            let mut r = self.modem.apdu(self.canal, &apdu)?;
            loop {
                let n = r.len().checked_sub(2).ok_or_else(|| ErrorModem::formato("APDU sin estado"))?;
                let (sw1, sw2) = (r[n], r[n + 1]);
                respuesta.extend_from_slice(&r[..n]);
                if respuesta.len() > TOPE {
                    return Err(ErrorModem::formato("la eUICC no termina de contestar"));
                }
                match sw1 {
                    // Queda más: se pide.
                    0x61 => r = self.modem.apdu(self.canal, &[self.clase(0x80), 0xc0, 0, 0, sw2])?,
                    0x90..=0x9f => break,
                    _ => return Err(ErrorModem::rechazado(format!("la eUICC contestó {:02X}{:02X}", sw1, sw2))),
                }
            }
        }
        Ok(respuesta)
    }

    /// El contenido de la respuesta con esa etiqueta.
    fn pedir(&mut self, etiqueta: u32, cuerpo: &[u8]) -> R<Vec<u8>> {
        let r = self.orden(&tlv(etiqueta, cuerpo))?;
        hijo(&r, etiqueta)
            .map(<[u8]>::to_vec)
            .ok_or_else(|| ErrorModem::formato(format!("la eUICC no contestó a {:X}: {}", etiqueta, a_hex(&r))))
    }

    pub fn eid(&mut self) -> R<String> {
        let r = self.pedir(0xbf3e, &tlv(0x5c, &[0x5a]))?;
        hijo(&r, 0x5a).map(a_hex).ok_or_else(|| ErrorModem::formato("sin EID"))
    }

    pub fn perfiles(&mut self) -> R<Vec<Perfil>> {
        let r = self.pedir(0xbf2d, &[])?;
        let lista = hijo(&r, 0xa0).ok_or_else(|| ErrorModem::rechazado("la eUICC no dio la lista de perfiles"))?;
        let texto = |v: &[u8]| String::from_utf8_lossy(v).into_owned();
        Ok(hijos(lista)
            .into_iter()
            .filter(|(e, _)| *e == 0xe3)
            .take(32)
            .map(|(_, v)| {
                let mut p = Perfil::default();
                for (e, v) in hijos(v) {
                    match e {
                        0x5a => p.iccid = bcd_invertido(v),
                        0x4f => p.aid = a_hex(v),
                        0x9f70 => p.habilitado = v.first() == Some(&1),
                        0x90 => p.apodo = texto(v),
                        0x91 => p.proveedor = texto(v),
                        0x92 => p.nombre = texto(v),
                        0x95 => p.clase = v.first().copied().unwrap_or(0),
                        _ => {}
                    }
                }
                p
            })
            .collect())
    }

    fn resultado(r: &[u8], que: &str) -> R<()> {
        match hijo(r, 0x80).and_then(|v| v.first()) {
            Some(0) => Ok(()),
            Some(1) => Err(ErrorModem::rechazado(format!("{}: no hay un perfil con ese ICCID", que))),
            Some(2) => Err(ErrorModem::rechazado(format!("{}: el perfil no está en el estado necesario", que))),
            Some(n) => Err(ErrorModem::rechazado(format!("{}: resultado {}", que, n))),
            None => Err(ErrorModem::formato(format!("{}: la eUICC no dio resultado", que))),
        }
    }

    pub fn cambiar(&mut self, iccid: &str, cambio: Cambio) -> R<()> {
        let id = tlv(0x5a, &iccid_bcd(iccid)?);
        let (etiqueta, cuerpo, que) = match cambio {
            Cambio::Borrar => (0xbf33, id, "borrar el perfil"),
            _ => {
                // El identificador y que la eUICC pida refrescar la tarjeta.
                let mut c = tlv(0xa0, &id);
                c.extend(tlv(0x81, &[0xff]));
                if cambio == Cambio::Habilitar { (0xbf31, c, "habilitar el perfil") } else { (0xbf32, c, "deshabilitar el perfil") }
            }
        };
        let r = self.pedir(etiqueta, &cuerpo)?;
        Self::resultado(&r, que)
    }

    pub fn apodar(&mut self, iccid: &str, apodo: &str) -> R<()> {
        if apodo.len() > 64 {
            return Err(ErrorModem::nuevo(Clase::Argumento, "el apodo pasa de 64 bytes"));
        }
        let mut c = tlv(0x5a, &iccid_bcd(iccid)?);
        c.extend(tlv(0x90, apodo.as_bytes()));
        let r = self.pedir(0xbf29, &c)?;
        Self::resultado(&r, "apodar el perfil")
    }

    pub fn avisos(&mut self) -> R<Vec<Aviso>> {
        let r = self.pedir(0xbf28, &[])?;
        let lista = hijo(&r, 0xa0).unwrap_or_default();
        Ok(hijos(lista)
            .into_iter()
            .filter(|(e, _)| *e == 0xbf2f)
            .take(64)
            .map(|(_, v)| Aviso {
                numero: hijo(v, 0x80).map_or(0, |n| n.iter().take(4).fold(0, |a, b| a << 8 | u32::from(*b))),
                direccion: hijo(v, 0x0c).map(|d| String::from_utf8_lossy(d).into_owned()).unwrap_or_default(),
                iccid: hijo(v, 0x5a).map(bcd_invertido).unwrap_or_default(),
            })
            .collect())
    }

    /// El reto de la eUICC para el servidor.
    pub fn reto(&mut self) -> R<Vec<u8>> {
        let r = self.pedir(0xbf2e, &[])?;
        hijo(&r, 0x80).map(<[u8]>::to_vec).ok_or_else(|| ErrorModem::formato("la eUICC no dio su reto"))
    }

    /// `EUICCInfo1`, entera.
    pub fn info(&mut self) -> R<Vec<u8>> {
        let r = self.orden(&tlv(0xbf20, &[]))?;
        entero(&r, 0xbf20).map(<[u8]>::to_vec)
    }

    /// AuthenticateServer: lo firmado por el servidor, su firma, la raíz que
    /// usar y su certificado. Devuelve la respuesta entera para el servidor.
    pub fn autenticar(&mut self, servidor: [&[u8]; 4], identificador: &str, tac: [u8; 4]) -> R<Vec<u8>> {
        let [firmado, firma, raiz, certificado] = servidor;
        let mut c = entero(firmado, 0x30)?.to_vec();
        c.extend_from_slice(entero(firma, 0x5f37)?);
        c.extend_from_slice(entero(raiz, 0x04)?);
        c.extend_from_slice(entero(certificado, 0x30)?);
        let mut equipo = tlv(0x80, &tac);
        equipo.extend(tlv(0xa1, &[]));
        let mut contexto = Vec::new();
        if !identificador.is_empty() {
            contexto.extend(tlv(0x80, identificador.as_bytes()));
        }
        contexto.extend(tlv(0xa1, &equipo));
        c.extend(tlv(0xa0, &contexto));
        let r = self.orden(&tlv(0xbf38, &c))?;
        // A1: la eUICC no se fio del servidor.
        if let Some(e) = hijo(&r, 0xbf38).and_then(|v| hijo(v, 0xa1)) {
            return Err(ErrorModem::rechazado(format!("la eUICC no acepta al servidor: {}", a_hex(e))));
        }
        entero(&r, 0xbf38).map(<[u8]>::to_vec)
    }

    /// Si lo firmado para preparar la descarga pide código de confirmación,
    /// devuelve el identificador de la transacción, que entra en su resumen.
    pub fn pide_codigo(firmado: &[u8]) -> R<Option<Vec<u8>>> {
        let v = hijo(firmado, 0x30).ok_or_else(|| ErrorModem::formato("smdpSigned2 roto"))?;
        if hijo(v, 0x01).is_none_or(|f| f.iter().all(|&b| b == 0)) {
            return Ok(None);
        }
        hijo(v, 0x80).map(|i| Some(i.to_vec())).ok_or_else(|| ErrorModem::formato("sin identificador de transacción"))
    }

    /// PrepareDownload.
    pub fn preparar(&mut self, firmado: &[u8], firma: &[u8], hash: Option<&[u8]>, certificado: &[u8]) -> R<Vec<u8>> {
        let mut c = entero(firmado, 0x30)?.to_vec();
        c.extend_from_slice(entero(firma, 0x5f37)?);
        if let Some(h) = hash {
            c.extend(tlv(0x04, h));
        }
        c.extend_from_slice(entero(certificado, 0x30)?);
        let r = self.orden(&tlv(0xbf21, &c))?;
        if let Some(e) = hijo(&r, 0xbf21).and_then(|v| hijo(v, 0xa1)) {
            return Err(ErrorModem::rechazado(format!("la eUICC no prepara la descarga: {}", a_hex(e))));
        }
        entero(&r, 0xbf21).map(<[u8]>::to_vec)
    }

    /// LoadBoundProfilePackage: el paquete va en los trozos que marca SGP.22
    /// (§5.7.6), cada uno como una orden aparte.
    pub fn cargar(&mut self, paquete: &[u8]) -> R<Instalado> {
        let roto = || ErrorModem::formato("el paquete del perfil está roto");
        let todo = entero(paquete, 0xbf36)?;
        let dentro = hijo(todo, 0xbf36).ok_or_else(roto)?;
        let canal = entero(dentro, 0xbf23)?;
        // La cabecera del conjunto y la orden del canal seguro, juntas.
        let cabecera = todo.len().checked_sub(dentro.len()).ok_or_else(roto)?;
        let mut trozos: Vec<&[u8]> = Vec::new();
        let desde = dentro.windows(canal.len()).position(|w| w == canal).ok_or_else(roto)?;
        trozos.push(todo.get(..cabecera + desde + canal.len()).ok_or_else(roto)?);
        trozos.push(entero(dentro, 0xa0)?);
        // De A1 y A3, primero la cabecera y después cada hijo; A2, entero.
        for etiqueta in [0xa1, 0xa2, 0xa3] {
            let Ok(e) = entero(dentro, etiqueta) else {
                if etiqueta == 0xa2 {
                    continue;
                }
                return Err(roto());
            };
            if etiqueta == 0xa2 {
                trozos.push(e);
                continue;
            }
            let v = hijo(e, etiqueta).ok_or_else(roto)?;
            trozos.push(e.get(..e.len() - v.len()).ok_or_else(roto)?);
            let mut resto = v;
            while let Some((_, _, sigue)) = elemento(resto) {
                trozos.push(&resto[..resto.len() - sigue.len()]);
                resto = sigue;
            }
        }
        for t in trozos {
            let r = self.orden(t)?;
            if r.is_empty() {
                continue;
            }
            // ProfileInstallationResult: llega al acabar, bien o mal.
            let aviso = entero(&r, 0xbf37)?.to_vec();
            let datos = hijo(&aviso, 0xbf37).and_then(|v| hijo(v, 0xbf27)).ok_or_else(roto)?;
            let meta = hijo(datos, 0xbf2f).ok_or_else(roto)?;
            let numero = hijo(meta, 0x80).map_or(0, |n| n.iter().take(4).fold(0, |a, b| a << 8 | u32::from(*b)));
            let iccid = hijo(meta, 0x5a).map(bcd_invertido).unwrap_or_default();
            let final_ = hijo(datos, 0xa2).ok_or_else(roto)?;
            let resultado = match hijo(final_, 0xa1) {
                None => Ok(()),
                Some(e) => Err(ErrorModem::rechazado(format!(
                    "la eUICC no instaló el perfil: orden {}, motivo {}",
                    a_hex(hijo(e, 0x80).unwrap_or_default()),
                    a_hex(hijo(e, 0x81).unwrap_or_default())
                ))),
            };
            return Ok(Instalado { aviso, numero, iccid, resultado });
        }
        Err(ErrorModem::formato("la eUICC no dio el resultado de la instalación"))
    }

    /// Quita un aviso que ya no se vaya a mandar.
    pub fn quitar_aviso(&mut self, numero: u32) -> R<()> {
        let n: Vec<u8> = numero.to_be_bytes().into_iter().skip_while(|b| *b == 0).collect();
        // El entero va con signo: si empieza en 1, lleva un cero delante.
        let mut v = if n.first().is_none_or(|b| b & 0x80 != 0) { alloc::vec![0] } else { Vec::new() };
        v.extend(n);
        let r = self.pedir(0xbf30, &tlv(0x80, &v))?;
        Self::resultado(&r, "quitar el aviso")
    }
}

impl<T: Tarjeta + ?Sized> Drop for Euicc<'_, T> {
    fn drop(&mut self) {
        let _ = self.modem.canal_cerrar(self.canal);
    }
}
