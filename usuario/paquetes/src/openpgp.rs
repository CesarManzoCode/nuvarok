//! OpenPGP (RFC 9580 y 4880) para comprobar de quién viene algo: llaveros,
//! firmas sueltas y mensajes firmados en claro (InRelease, CHECKSUM).
//!
//! Solo vale una firma de un certificado cuya huella primaria haya fijado
//! quien llama (`Llavero::fijar`): sin huellas fijadas nada se da por bueno.
//! Claves v4 y v6 (RSA de 2048 bits o más, Ed25519, ECDSA P-256 y P-384),
//! firmas v4 y v6, caducidad, revocación, subclaves de firma con su firma
//! cruzada y usos de clave. SHA-1 y MD5 no valen para datos.

mod armadura;
mod certificado;
mod formato;

use alloc::vec::Vec;

use cripto::hash::Resumidor;

use self::certificado::Certificado;
use self::formato::Firma;
use crate::{Error, Leer};

/// Segundos de desfase que se toleran entre relojes.
const MARGEN: u64 = 24 * 3600;
const ENTRADA_MAXIMA: usize = 64 << 20;
const FIRMAS_MAXIMAS: usize = 32;

/// Por qué no se da por buena una firma (o no se pudo leer algo).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Motivo {
    Formato(&'static str),
    /// No se fijó ninguna huella en el llavero.
    SinHuellasFijadas,
    /// No hay ninguna firma en lo que se dio como firma.
    SinFirmas,
    /// Ninguna firma es de una clave fijada de este llavero.
    ClaveDesconocida,
    /// La firma no corresponde a los datos.
    Mala,
    /// SHA-1, MD5 o un resumen que no se conoce.
    ResumenDebil,
    AlgoritmoNoAdmitido,
    EnElFuturo,
    FirmaCaducada,
    ClaveCaducada,
    Revocada,
    /// El certificado no tiene ninguna firma propia válida.
    SinFirmaPropia,
    /// La subclave no tiene un vínculo válido o su firma cruzada.
    SinVinculo,
    /// La clave no es para firmar datos.
    SinPermiso,
    /// Falló la lectura de los datos firmados.
    Lectura(Error),
}

impl core::fmt::Display for Motivo {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Motivo::Formato(que) => que,
            Motivo::SinHuellasFijadas => "no se fijó ninguna huella de clave",
            Motivo::SinFirmas => "no hay ninguna firma",
            Motivo::ClaveDesconocida => "la firma no es de una clave de confianza",
            Motivo::Mala => "la firma no corresponde a los datos",
            Motivo::ResumenDebil => "la firma usa un resumen que no sirve para datos",
            Motivo::AlgoritmoNoAdmitido => "la firma usa un algoritmo que no se admite",
            Motivo::EnElFuturo => "la firma tiene fecha del futuro (¿el reloj está mal?)",
            Motivo::FirmaCaducada => "la firma caducó",
            Motivo::ClaveCaducada => "la clave que firma caducó",
            Motivo::Revocada => "la clave que firma está revocada",
            Motivo::SinFirmaPropia => "la clave no tiene una firma propia válida",
            Motivo::SinVinculo => "la subclave que firma no está bien ligada a su clave",
            Motivo::SinPermiso => "la clave que firma no es para firmar datos",
            Motivo::Lectura(e) => return e.fmt(f),
        })
    }
}

/// La huella de una clave: 20 bytes (v4) o 32 (v6).
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Huella {
    bytes: [u8; 32],
    largo: u8,
}

impl Huella {
    fn de_bytes(b: &[u8]) -> Option<Huella> {
        if b.len() != 20 && b.len() != 32 {
            return None;
        }
        let mut bytes = [0; 32];
        bytes[..b.len()].copy_from_slice(b);
        Some(Huella { bytes, largo: b.len() as u8 })
    }

    /// De 40 o 64 cifras hexadecimales; los espacios no cuentan.
    pub fn de_hex(texto: &str) -> Option<Huella> {
        let mut bytes = [0u8; 32];
        let mut n = 0usize;
        for c in texto.chars().filter(|c| !c.is_whitespace()) {
            let v = c.to_digit(16)? as u8;
            let b = bytes.get_mut(n / 2)?;
            *b = (*b << 4) | v;
            n += 1;
        }
        (n == 40 || n == 64).then_some(Huella { bytes, largo: (n / 2) as u8 })
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes[..usize::from(self.largo)]
    }
}

impl core::fmt::Display for Huella {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        self.bytes().iter().try_for_each(|b| write!(f, "{b:02X}"))
    }
}

impl core::fmt::Debug for Huella {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        core::fmt::Display::fmt(self, f)
    }
}

/// Quién firmó algo que se dio por bueno.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Quien {
    /// La huella del certificado (la que se fija).
    pub primaria: Huella,
    /// La de la clave que firmó: la primaria o una subclave suya.
    pub firmante: Huella,
    /// Cuándo se firmó, según la firma.
    pub creada: u64,
}

pub struct Llavero {
    certificados: Vec<Certificado>,
    fijadas: Vec<Huella>,
}

impl Llavero {
    /// De uno o varios certificados, binarios o con armadura.
    pub fn leer(datos: &[u8]) -> Result<Llavero, Motivo> {
        let mut l = Llavero { certificados: Vec::new(), fijadas: Vec::new() };
        l.agregar(datos)?;
        Ok(l)
    }

    /// Suma otro archivo de claves; lo que se repite se junta (así una
    /// revocación nueva alcanza a la clave que ya estaba).
    pub fn agregar(&mut self, datos: &[u8]) -> Result<(), Motivo> {
        if datos.len() > ENTRADA_MAXIMA {
            return Err(Motivo::Formato("llavero demasiado grande"));
        }
        let binario = armadura::desarmar(datos)?;
        certificado::leer(&binario, &mut self.certificados)
    }

    /// Las huellas primarias en las que se confía.
    pub fn fijar(&mut self, huellas: &[Huella]) {
        self.fijadas.extend_from_slice(huellas);
    }

    /// Las huellas primarias de los certificados que hay.
    pub fn huellas(&self) -> impl Iterator<Item = Huella> + '_ {
        self.certificados.iter().map(|c| c.huella())
    }

    /// Para comprobar datos que llegan en trozos contra la `firma` suelta.
    pub fn verificador(&self, firma: &[u8]) -> Result<Verificador<'_>, Motivo> {
        if self.fijadas.is_empty() {
            return Err(Motivo::SinHuellasFijadas);
        }
        if firma.len() > 1 << 20 {
            return Err(Motivo::Formato("firma demasiado grande"));
        }
        let firmas = leer_firmas(&armadura::desarmar(firma)?)?;
        let mut con_resumen = Vec::new();
        let mut motivo = Motivo::SinFirmas;
        for f in firmas {
            match f.resumidor_de_datos() {
                Ok(r) => con_resumen.push((f, r)),
                Err(m) => motivo = m,
            }
        }
        if con_resumen.is_empty() {
            return Err(motivo);
        }
        Ok(Verificador { llavero: self, firmas: con_resumen, hubo_cr: false })
    }

    /// Comprueba `datos` contra la `firma` suelta. `ahora` en segundos Unix.
    pub fn verificar(&self, datos: &[u8], firma: &[u8], ahora: u64) -> Result<Quien, Motivo> {
        let mut v = self.verificador(firma)?;
        v.agregar(datos);
        v.terminar(ahora)
    }

    pub fn verificar_flujo(&self, datos: &mut dyn Leer, firma: &[u8], ahora: u64) -> Result<Quien, Motivo> {
        let mut v = self.verificador(firma)?;
        let mut trozo = alloc::vec![0u8; 64 * 1024];
        loop {
            let n = datos.leer(&mut trozo).map_err(Motivo::Lectura)?;
            if n == 0 {
                return v.terminar(ahora);
            }
            v.agregar(trozo.get(..n).ok_or(Motivo::Formato("la fuente dice haber leído de más"))?);
        }
    }

    /// Comprueba un mensaje firmado en claro y devuelve el texto firmado (sin
    /// los espacios del final de cada línea, que no entran en la firma). Solo
    /// ese texto es de fiar, no el mensaje entero.
    pub fn verificar_claro(&self, mensaje: &[u8], ahora: u64) -> Result<(Vec<u8>, Quien), Motivo> {
        if mensaje.len() > ENTRADA_MAXIMA {
            return Err(Motivo::Formato("mensaje demasiado grande"));
        }
        let claro = armadura::claro(mensaje)?;
        let mut v = self.verificador(&claro.firma)?;
        if v.firmas.iter().any(|(f, _)| f.tipo != 1) {
            return Err(Motivo::Formato("un mensaje en claro lleva firmas de texto"));
        }
        for (_, r) in &mut v.firmas {
            r.agregar(&claro.canonico);
        }
        let quien = v.terminar(ahora)?;
        Ok((claro.texto, quien))
    }

    /// Busca quién hizo `f` y si valía.
    fn comprobar(&self, f: &Firma, r: &Resumidor, ahora: u64) -> Result<Quien, Motivo> {
        let mut motivo = Motivo::ClaveDesconocida;
        for c in &self.certificados {
            if !self.fijadas.contains(&c.huella()) {
                continue;
            }
            for (subclave, clave) in c.claves() {
                if !f.puede_ser_de(clave) {
                    continue;
                }
                if !f.comprobar(clave, r.clone()) {
                    motivo = Motivo::Mala;
                    continue;
                }
                let creada = f.creada.ok_or(Motivo::Formato("firma sin fecha"))?;
                let vale = if creada > ahora.saturating_add(MARGEN) {
                    Err(Motivo::EnElFuturo)
                } else if f.caducada(ahora) {
                    Err(Motivo::FirmaCaducada)
                } else if creada < clave.creada {
                    Err(Motivo::Mala)
                } else {
                    c.puede_firmar(subclave, ahora)
                };
                match vale {
                    Ok(()) => return Ok(Quien { primaria: c.huella(), firmante: clave.huella, creada }),
                    Err(m) => motivo = m,
                }
            }
        }
        Err(motivo)
    }
}

fn leer_firmas(mut d: &[u8]) -> Result<Vec<Firma>, Motivo> {
    let mut r = Vec::new();
    while let Some(p) = formato::paquete(&mut d)? {
        match p.etiqueta {
            2 => {
                if let Some(f) = Firma::leer(p.cuerpo)? {
                    if r.len() >= FIRMAS_MAXIMAS {
                        return Err(Motivo::Formato("demasiadas firmas"));
                    }
                    r.push(f);
                }
            }
            // Marcadores y relleno.
            10 | 21 => {}
            _ => return Err(Motivo::Formato("lo dado como firma trae otra cosa")),
        }
    }
    Ok(r)
}

/// Una comprobación a medias de datos que llegan en trozos.
pub struct Verificador<'a> {
    llavero: &'a Llavero,
    firmas: Vec<(Firma, Resumidor)>,
    hubo_cr: bool,
}

impl Verificador<'_> {
    pub fn agregar(&mut self, datos: &[u8]) {
        // Las firmas de texto (tipo 1) cuentan los finales de línea como CR LF.
        let mut texto = Vec::new();
        if self.firmas.iter().any(|(f, _)| f.tipo == 1) {
            texto.reserve(datos.len());
            for &b in datos {
                if b == b'\n' && !self.hubo_cr {
                    texto.push(b'\r');
                }
                self.hubo_cr = b == b'\r';
                texto.push(b);
            }
        }
        for (f, r) in &mut self.firmas {
            r.agregar(if f.tipo == 1 { &texto } else { datos });
        }
    }

    /// Basta una firma buena entre las que haya.
    pub fn terminar(self, ahora: u64) -> Result<Quien, Motivo> {
        let mut motivo = Motivo::ClaveDesconocida;
        for (f, r) in &self.firmas {
            match self.llavero.comprobar(f, r, ahora) {
                Ok(q) => return Ok(q),
                // Se cuenta lo más preciso que se supo.
                Err(Motivo::ClaveDesconocida) => {}
                Err(m) => motivo = m,
            }
        }
        Err(motivo)
    }
}
