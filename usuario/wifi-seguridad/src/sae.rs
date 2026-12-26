//! SAE, la autenticación de WPA3 (IEEE 802.11, 12.4), con los dos modos de llegar
//! al punto secreto: caza y picoteo y hash-to-element. Grupos 19 (P-256) y 20
//! (P-384). Sirve igual para la estación y para el punto de acceso.

use alloc::vec;
use alloc::vec::Vec;

use cripto::ec::{Curva, GrupoEc};
use cripto::hash::Hash;
use cripto::hkdf;

use crate::derivar::kdf;
use crate::{Akm, Mac, en_orden, primeros};

/// Los códigos de estado de 802.11 que usa.
pub mod estado {
    pub const BIEN: u16 = 0;
    pub const FALLO: u16 = 15;
    pub const PIDE_FICHA: u16 = 76;
    pub const GRUPO_NO_ADMITIDO: u16 = 77;
    pub const IDENTIFICADOR_DESCONOCIDO: u16 = 123;
    pub const HASH_A_ELEMENTO: u16 = 126;
}

/// Los elementos extendidos de su trama.
mod ext {
    pub const IDENTIFICADOR: u8 = 33;
    pub const RECHAZADOS: u8 = 92;
    pub const FICHA: u8 = 93;
}

/// Los grupos que se admiten, en el orden en que se ofrecen.
pub const GRUPOS: [u16; 2] = [19, 20];
/// Vueltas de la caza: siempre las mismas, para no delatar la contraseña.
const VUELTAS: u8 = 40;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorSae {
    GrupoDesconocido,
    Formato,
    /// El otro mandó un escalar o un punto que no valen, o los propios de vuelta.
    Invalido,
    /// La contraseña no es la misma.
    Contrasena,
    SinAzar,
}

impl ErrorSae {
    pub fn texto(self) -> &'static str {
        match self {
            ErrorSae::GrupoDesconocido => "el otro lado usa un grupo de SAE que no se admite",
            ErrorSae::Formato => "una trama de SAE está mal formada",
            ErrorSae::Invalido => "el otro lado mandó un valor de SAE que no vale",
            ErrorSae::Contrasena => "la contraseña no es la de la red",
            ErrorSae::SinAzar => "el sistema no dio números al azar",
        }
    }
}

fn lista_de(grupos: &[u16]) -> Vec<u8> {
    grupos.iter().flat_map(|g| g.to_le_bytes()).collect()
}

fn curva_de(grupo: u16) -> Option<Curva> {
    match grupo {
        19 => Some(Curva::P256),
        20 => Some(Curva::P384),
        _ => None,
    }
}

fn hash_de(grupo: u16) -> Hash {
    if grupo == 20 { Hash::Sha384 } else { Hash::Sha256 }
}

/// El punto que sale de la contraseña y el nombre de la red en H2E. Cuesta poco y
/// no depende de con quién se habla: se puede guardar.
#[derive(Clone)]
pub struct PuntoSecreto {
    grupo: u16,
    pt: Vec<u8>,
}

impl PuntoSecreto {
    pub fn nuevo(grupo: u16, ssid: &[u8], contrasena: &[u8], identificador: Option<&[u8]>) -> Option<PuntoSecreto> {
        let g = GrupoEc::nuevo(curva_de(grupo)?);
        let h = hash_de(grupo);
        let mut material = contrasena.to_vec();
        material.extend_from_slice(identificador.unwrap_or(&[]));
        let mut semilla = hkdf::extraer(h, ssid, &material);
        cripto::borrar(&mut material);
        let largo = g.largo() + g.largo() / 2;
        let punto = |info: &[u8]| {
            let mut u = hkdf::expandir(h, &semilla, info, largo).ok()?;
            let p = g.sswu(&u);
            cripto::borrar(&mut u);
            p
        };
        let pt = g.sumar(&punto(b"SAE Hash to Element u1 P1")?, &punto(b"SAE Hash to Element u2 P2")?);
        cripto::borrar(&mut semilla);
        Some(PuntoSecreto { grupo, pt: pt? })
    }

    fn pwe(&self, g: &GrupoEc, a: &Mac, b: &Mac) -> Option<Vec<u8>> {
        let (menor, mayor) = en_orden(a, b);
        let h = hash_de(self.grupo);
        let val = h.hmac(&vec![0u8; h.largo()], &[mayor, menor]);
        g.multiplicar(&g.escalar_de(&val)?, &self.pt)
    }
}

impl Drop for PuntoSecreto {
    fn drop(&mut self) {
        cripto::borrar(&mut self.pt);
    }
}

/// Caza y picoteo: hace siempre las mismas vueltas y elige sin saltos.
fn cazar(g: &GrupoEc, contrasena: &[u8], a: &Mac, b: &Mac) -> Option<Vec<u8>> {
    let (menor, mayor) = en_orden(a, b);
    let clave = [mayor, menor].concat();
    let primo = g.primo();
    let mut elegido = vec![0u8; 2 * g.largo()];
    let mut hallado = 0u8;
    for i in 1..=VUELTAS {
        let mut semilla = Hash::Sha256.hmac(&clave, &[contrasena, &[i]]);
        let mut x = kdf(Hash::Sha256, &semilla, b"SAE Hunting and Pecking", &primo, g.largo());
        let impar = semilla.last().is_some_and(|b| b & 1 == 1);
        let (mut p, vale) = g.con_x(&x, impar);
        let toma = core::hint::black_box(u8::from(vale) & (1 ^ hallado));
        let mascara = 0u8.wrapping_sub(toma);
        for (e, p) in elegido.iter_mut().zip(&p) {
            *e ^= mascara & (*e ^ p);
        }
        hallado |= toma;
        for v in [&mut semilla, &mut x, &mut p] {
            cripto::borrar(v);
        }
    }
    // Una de cada 2^40 contraseñas no da punto en 40 vueltas.
    (hallado == 1).then_some(elegido)
}

/// Con qué se empieza.
pub struct Datos<'a> {
    pub akm: Akm,
    pub propia: Mac,
    pub otra: Mac,
    pub grupo: u16,
    pub ssid: &'a [u8],
    pub contrasena: &'a [u8],
    /// Solo existe con H2E.
    pub identificador: Option<&'a [u8]>,
    pub h2e: bool,
    /// Los grupos que el otro ya rechazó en este intento.
    pub rechazados: Vec<u16>,
}

/// Un intercambio con otra estación.
pub struct Sae {
    g: GrupoEc,
    grupo: u16,
    h2e: bool,
    akm: Akm,
    identificador: Option<Vec<u8>>,
    rechazados: Vec<u16>,
    /// Si la dirección propia es la mayor: ordena las dos listas de rechazados.
    mayor: bool,
    ficha: Vec<u8>,
    pwe: Vec<u8>,
    azar: Vec<u8>,
    escalar: Vec<u8>,
    elemento: Vec<u8>,
    otro: Option<(Vec<u8>, Vec<u8>)>,
    kck: Vec<u8>,
    pmk: Vec<u8>,
    pmkid: [u8; 16],
    enviadas: u16,
    confirmada: bool,
}

impl Drop for Sae {
    fn drop(&mut self) {
        for v in [&mut self.pwe, &mut self.azar, &mut self.kck, &mut self.pmk] {
            cripto::borrar(v);
        }
    }
}

impl Sae {
    pub fn nuevo(d: &Datos<'_>) -> Result<Sae, ErrorSae> {
        let g = GrupoEc::nuevo(curva_de(d.grupo).ok_or(ErrorSae::GrupoDesconocido)?);
        let pwe = if d.h2e {
            PuntoSecreto::nuevo(d.grupo, d.ssid, d.contrasena, d.identificador).and_then(|p| p.pwe(&g, &d.propia, &d.otra))
        } else {
            cazar(&g, d.contrasena, &d.propia, &d.otra)
        }
        .ok_or(ErrorSae::Invalido)?;
        let (azar, escalar, elemento) = Sae::compromiso(&g, &pwe)?;
        Ok(Sae {
            g,
            grupo: d.grupo,
            h2e: d.h2e,
            akm: d.akm,
            identificador: d.identificador.filter(|_| d.h2e).map(<[u8]>::to_vec),
            rechazados: d.rechazados.clone(),
            mayor: d.propia > d.otra,
            ficha: Vec::new(),
            pwe,
            azar,
            escalar,
            elemento,
            otro: None,
            kck: Vec::new(),
            pmk: Vec::new(),
            pmkid: [0; 16],
            enviadas: 0,
            confirmada: false,
        })
    }

    /// El azar, el escalar (azar + máscara) y el elemento (-máscara · PWE).
    fn compromiso(g: &GrupoEc, pwe: &[u8]) -> Result<(Vec<u8>, Vec<u8>, Vec<u8>), ErrorSae> {
        for _ in 0..8 {
            let a = crate::azar::<64>().ok_or(ErrorSae::SinAzar)?;
            let b = crate::azar::<64>().ok_or(ErrorSae::SinAzar)?;
            let hecho = (|| {
                let azar = g.escalar_de(&a)?;
                let mut mascara = g.escalar_de(&b)?;
                let escalar = g.sumar_escalares(&azar, &mascara)?;
                let elemento = g.negar(&g.multiplicar(&mascara, pwe)?)?;
                cripto::borrar(&mut mascara);
                // Un escalar de 0 o 1 no vale.
                let vale = g.es_escalar(&escalar) && escalar[..escalar.len() - 1].iter().any(|&b| b != 0);
                vale.then_some((azar, escalar, elemento))
            })();
            if let Some(h) = hecho {
                return Ok(h);
            }
        }
        Err(ErrorSae::SinAzar)
    }

    pub fn grupo(&self) -> u16 {
        self.grupo
    }

    /// El estado con que va el primer mensaje.
    pub fn estado(&self) -> u16 {
        if self.h2e { estado::HASH_A_ELEMENTO } else { estado::BIEN }
    }

    /// El otro contestó `PIDE_FICHA` con este cuerpo: se repite el primer mensaje
    /// con la ficha que mandó.
    pub fn poner_ficha(&mut self, cuerpo: &[u8]) -> Result<(), ErrorSae> {
        let resto = cuerpo.get(2..).ok_or(ErrorSae::Formato)?;
        self.ficha = if self.h2e {
            crate::elemento_extendido(resto, ext::FICHA).ok_or(ErrorSae::Formato)?.to_vec()
        } else {
            resto.to_vec()
        };
        Ok(())
    }

    /// El cuerpo del primer mensaje (tras el estado de la autenticación).
    pub fn comprometer(&self) -> Vec<u8> {
        let mut c = self.grupo.to_le_bytes().to_vec();
        if !self.h2e {
            c.extend_from_slice(&self.ficha);
        }
        c.extend_from_slice(&self.escalar);
        c.extend_from_slice(&self.elemento);
        if let Some(id) = &self.identificador {
            crate::poner_extendido(&mut c, ext::IDENTIFICADOR, id);
        }
        if self.h2e && !self.rechazados.is_empty() {
            crate::poner_extendido(&mut c, ext::RECHAZADOS, &lista_de(&self.rechazados));
        }
        if self.h2e && !self.ficha.is_empty() {
            crate::poner_extendido(&mut c, ext::FICHA, &self.ficha);
        }
        c
    }

    /// Atiende el primer mensaje del otro, ya sin la ficha si la traía.
    pub fn recibir_compromiso(&mut self, cuerpo: &[u8]) -> Result<(), ErrorSae> {
        let p = Compromiso::leer(cuerpo, self.h2e)?;
        if p.grupo != self.grupo {
            return Err(ErrorSae::GrupoDesconocido);
        }
        // Recibir lo propio de vuelta es un reflejo.
        if !self.g.es_escalar(p.escalar) || !self.g.es_punto(p.elemento) || (p.escalar == self.escalar && p.elemento == self.elemento) {
            return Err(ErrorSae::Invalido);
        }
        let (mios, suyos) = (lista_de(&self.rechazados), lista_de(&p.rechazados));
        let rechazados = if self.mayor { [mios, suyos].concat() } else { [suyos, mios].concat() };
        let (g, l) = (&self.g, self.g.largo());
        // K = azar · (escalar_otro · PWE + elemento_otro)
        let mut k = g
            .multiplicar(p.escalar, &self.pwe)
            .and_then(|q| g.sumar(&q, p.elemento))
            .and_then(|q| g.multiplicar(&self.azar, &q))
            .ok_or(ErrorSae::Invalido)?;
        let h = if self.h2e { hash_de(self.grupo) } else { Hash::Sha256 };
        let sal = if self.h2e && !rechazados.is_empty() { rechazados } else { vec![0; h.largo()] };
        let mut semilla = h.hmac(&sal, &[&k[..l]]);
        let suma = g.sumar_escalares(&self.escalar, p.escalar).ok_or(ErrorSae::Invalido)?;
        let largo_pmk = if matches!(self.akm, Akm::SaeExt | Akm::FtSaeExt) { h.largo() } else { 32 };
        let mut claves = kdf(h, &semilla, b"SAE KCK and PMK", &suma, h.largo() + largo_pmk);
        self.pmk = claves.split_off(h.largo());
        self.kck = claves;
        self.pmkid = primeros(&suma);
        self.otro = Some((p.escalar.to_vec(), p.elemento.to_vec()));
        cripto::borrar(&mut k);
        cripto::borrar(&mut semilla);
        Ok(())
    }

    fn marca(&self, cuenta: [u8; 2], uno: (&[u8], &[u8]), otro: (&[u8], &[u8])) -> Vec<u8> {
        let h = if self.h2e { hash_de(self.grupo) } else { Hash::Sha256 };
        h.hmac(&self.kck, &[&cuenta, uno.0, uno.1, otro.0, otro.1])
    }

    /// El cuerpo del segundo mensaje; cada vez que se repite cambia. `None` si
    /// todavía no llegó el primero del otro.
    pub fn confirmar(&mut self) -> Option<Vec<u8>> {
        let (e, p) = self.otro.as_ref()?;
        let cuenta = self.enviadas.wrapping_add(1);
        let marca = self.marca(cuenta.to_le_bytes(), (&self.escalar, &self.elemento), (e, p));
        self.enviadas = cuenta;
        Some([cuenta.to_le_bytes().to_vec(), marca].concat())
    }

    /// Atiende el segundo del otro. Bien: las dos partes saben la contraseña.
    pub fn recibir_confirmacion(&mut self, cuerpo: &[u8]) -> Result<(), ErrorSae> {
        let (cuenta, resto) = cuerpo.split_first_chunk::<2>().ok_or(ErrorSae::Formato)?;
        let (e, p) = self.otro.as_ref().ok_or(ErrorSae::Formato)?;
        let marca = self.marca(*cuenta, (e, p), (&self.escalar, &self.elemento));
        let suya = resto.get(..marca.len()).ok_or(ErrorSae::Formato)?;
        if !cripto::igual_constante(&marca, suya) {
            return Err(ErrorSae::Contrasena);
        }
        self.confirmada = true;
        Ok(())
    }

    /// La PMK y su nombre, cuando el otro ya confirmó.
    pub fn resultado(&self) -> Option<(Vec<u8>, [u8; 16])> {
        self.confirmada.then(|| (self.pmk.clone(), self.pmkid))
    }
}

/// El primer mensaje, separado.
pub struct Compromiso<'a> {
    pub grupo: u16,
    /// La ficha contra saturación que devuelve, si trae.
    pub ficha: &'a [u8],
    pub escalar: &'a [u8],
    pub elemento: &'a [u8],
    pub identificador: Option<&'a [u8]>,
    pub rechazados: Vec<u16>,
}

impl<'a> Compromiso<'a> {
    pub fn leer(cuerpo: &'a [u8], h2e: bool) -> Result<Compromiso<'a>, ErrorSae> {
        let (grupo, resto) = cuerpo.split_first_chunk::<2>().ok_or(ErrorSae::Formato)?;
        let grupo = u16::from_le_bytes(*grupo);
        let l = match curva_de(grupo) {
            Some(Curva::P256) => 32,
            Some(Curva::P384) => 48,
            None => return Err(ErrorSae::GrupoDesconocido),
        };
        // Sin H2E la ficha va delante y sin largo: es lo que sobra.
        let sobra = if h2e { 0 } else { resto.len().checked_sub(3 * l).ok_or(ErrorSae::Formato)? };
        let (ficha, resto) = resto.split_at(sobra);
        let (escalar, resto) = resto.split_at_checked(l).ok_or(ErrorSae::Formato)?;
        let (elemento, resto) = resto.split_at_checked(2 * l).ok_or(ErrorSae::Formato)?;
        let mut c = Compromiso { grupo, ficha, escalar, elemento, identificador: None, rechazados: Vec::new() };
        if h2e {
            c.identificador = crate::elemento_extendido(resto, ext::IDENTIFICADOR);
            c.ficha = crate::elemento_extendido(resto, ext::FICHA).unwrap_or(&[]);
            if let Some(r) = crate::elemento_extendido(resto, ext::RECHAZADOS) {
                c.rechazados = r.as_chunks::<2>().0.iter().map(|g| u16::from_le_bytes(*g)).collect();
            }
        }
        Ok(c)
    }
}

/// Las fichas con que un punto de acceso ocupado comprueba que una dirección
/// existe antes de gastar cálculo en ella.
pub struct Fichas {
    clave: [u8; 32],
}

impl Fichas {
    pub fn nuevas() -> Option<Fichas> {
        Some(Fichas { clave: crate::azar()? })
    }

    fn de(&self, mac: &Mac) -> Vec<u8> {
        Hash::Sha256.hmac(&self.clave, &[mac])
    }

    pub fn vale(&self, mac: &Mac, ficha: &[u8]) -> bool {
        cripto::igual_constante(&self.de(mac), ficha)
    }

    /// El cuerpo de la respuesta con `PIDE_FICHA`.
    pub fn pedir(&self, mac: &Mac, grupo: u16, h2e: bool) -> Vec<u8> {
        let mut c = grupo.to_le_bytes().to_vec();
        let f = self.de(mac);
        if h2e {
            crate::poner_extendido(&mut c, ext::FICHA, &f);
        } else {
            c.extend_from_slice(&f);
        }
        c
    }
}
