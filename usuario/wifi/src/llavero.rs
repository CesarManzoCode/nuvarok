//! Las claves en uso y lo que hay que hacerle a cada trama con ellas, las cifre el
//! chip o el servicio.

use alloc::vec::Vec;

use controlador::familias::wifi::{CabeceraClave, Cifrado, Trama, UsoClave, recibida};
use wifi_80211::trama::{Cabecera, PROTEGIDA};
use wifi_seguridad::proteccion::{ErrorTrama, Llave, LlaveGestion, numero_de};

pub struct Puesta {
    pub llave: Llave,
    /// Cómo la usa el chip; `None` si cifra el servicio.
    pub uso: Option<UsoClave>,
}

/// Las de grupo de un enlace (en WEP, las únicas).
#[derive(Default)]
pub struct DeGrupo {
    pub enlace: u8,
    pub datos: [Option<Puesta>; 4],
    /// Con cuál se manda.
    pub manda: usize,
    /// Las de integridad: índices 4 y 5 (gestión), 6 y 7 (balizas).
    pub integridad: [Option<LlaveGestion>; 4],
}

impl DeGrupo {
    pub fn de_integridad(&mut self, indice: u8) -> Option<&mut LlaveGestion> {
        self.integridad.get_mut(usize::from(indice.checked_sub(4)?))?.as_mut()
    }

    pub fn wep(&self) -> bool {
        self.datos.iter().flatten().any(|p| matches!(p.llave.cifrado(), Cifrado::Wep40 | Cifrado::Wep104))
    }
}

/// Viste una trama en claro para que salga con esa clave, con `hueco` bytes libres
/// delante. Contesta también si falta que el chip la cifre.
pub fn vestir(p: Option<&mut Puesta>, mut trama: Vec<u8>, hueco: usize, gestion: bool) -> Result<(Vec<u8>, bool), ErrorTrama> {
    let Some(p) = p else { return Ok((con_hueco(&[&trama], hueco), false)) };
    let c = Cabecera::leer(&trama).ok_or(ErrorTrama::Corta)?;
    let propio = p.uso.filter(|u| !(gestion && u.gestion_equipo));
    if !gestion && propio.is_none_or(|u| u.michael_equipo) {
        let (destino, origen) = c.extremos();
        let mic = p.llave.michael(true, &destino, &origen, c.tid().unwrap_or(0) & 7, &trama[c.largo..]);
        if let Some(mic) = mic {
            trama.extend_from_slice(&mic);
        }
    }
    let Some(uso) = propio else {
        return Ok((con_hueco(&[&p.llave.cifrar(&trama)?], hueco), false));
    };
    trama[1] |= PROTEGIDA;
    let (antes, despues) = p.llave.cifrado().agregados();
    let medio = match uso.cabecera {
        CabeceraClave::Chip => Vec::new(),
        CabeceraClave::Hueco => alloc::vec![0; antes],
        CabeceraClave::Equipo => {
            let n = p.llave.siguiente()?;
            p.llave.cabecera_de(n)
        }
    };
    let final_ = [0u8; 32];
    let cola = if uso.hueco_final { &final_[..despues.min(32)] } else { &[] };
    let (cabeza, cuerpo) = trama.split_at(c.largo);
    Ok((con_hueco(&[cabeza, &medio, cuerpo, cola], hueco), true))
}

pub fn con_hueco(partes: &[&[u8]], hueco: usize) -> Vec<u8> {
    let mut b = Vec::with_capacity(hueco + partes.iter().map(|p| p.len()).sum::<usize>());
    b.resize(hueco, 0);
    for p in partes {
        b.extend_from_slice(p);
    }
    b
}

/// Con cuál índice viene cifrada una trama.
pub fn indice_de(t: &Trama, c: &Cabecera) -> usize {
    match t.indice_clave {
        Some(i) => usize::from(i & 3),
        None if t.marcas & recibida::SIN_CABECERA != 0 => 0,
        None => t.datos.get(c.largo + 3).map_or(0, |b| usize::from(b >> 6)),
    }
}

/// Deja una trama protegida en claro y sin nada del cifrado. Con `mirar`, comprueba
/// que su número de paquete no se haya visto. Contesta ese número, si se sabe.
pub fn desvestir(p: &mut Puesta, t: &mut Trama, mirar: bool) -> Result<Option<u64>, ErrorTrama> {
    let c = Cabecera::leer(&t.datos).ok_or(ErrorTrama::Corta)?;
    let pn = if t.marcas & recibida::DESCIFRADA != 0 {
        let cifrado = p.llave.cifrado();
        let (antes, despues) = cifrado.agregados();
        let mut pn = t.pn;
        if t.marcas & recibida::SIN_FINAL == 0 {
            let queda = t.datos.len().checked_sub(despues).filter(|n| *n >= c.largo).ok_or(ErrorTrama::Corta)?;
            t.datos.truncate(queda);
        }
        if t.marcas & recibida::SIN_CABECERA == 0 {
            let h = t.datos.get(c.largo..c.largo + antes).ok_or(ErrorTrama::Corta)?;
            if pn.is_none() {
                pn = match cifrado {
                    Cifrado::Wep40 | Cifrado::Wep104 => None,
                    Cifrado::Tkip => Some(u64::from_le_bytes([h[2], h[0], h[4], h[5], h[6], h[7], 0, 0])),
                    _ => Some(numero_de(h)),
                };
            }
            t.datos.drain(c.largo..c.largo + antes);
        }
        t.datos[1] &= !PROTEGIDA;
        pn
    } else {
        let (claro, pn) = p.llave.descifrar(&t.datos)?;
        t.datos = claro;
        Some(pn)
    };
    if let (true, Some(n)) = (mirar, pn) {
        p.llave.comprobar(&t.datos, n)?;
    }
    Ok(pn)
}
