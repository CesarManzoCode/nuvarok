//! Las redes guardadas y los ajustes, en `/sistema/wifi`: `redes` va cifrado con
//! ChaCha20-Poly1305 y su clave está aparte, en `llave`, que solo lee el dueño.
//! Con el volumen cifrado, las dos quedan además bajo esa protección.

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::cell::RefCell;

use archivos_cliente::{Anotado, Aparte, Cliente as Archivos};
use biblioteca::sinc::Mutex;
use comun::archivos::ErrorArchivos;
use controlador::familias::wifi::Mac;
use entorno::codec::{Escritor, Lector};
use wifi_seguridad::azar;

use crate::protocolo::{AjustesRed, Clase, Guardada, Perfil, Viaja, leer_lista, poner_lista};

const DIRECTORIO: &str = "/sistema/wifi";
const REDES: &str = "/sistema/wifi/redes";
const REDES_NUEVO: &str = "/sistema/wifi/redes.nuevo";
const LLAVE: &str = "/sistema/wifi/llave";

/// Con qué empieza el archivo; también va firmado.
const MAGIA: &[u8; 8] = b"NVWIFI\0\x01";
/// Redes como mucho.
const MAX: usize = 1024;

pub struct Guardadas {
    pub redes: Vec<Guardada>,
    /// Vacío: se deduce de las redes que se oyen.
    pub pais: String,
    /// 0 apagado, 1 normal, 2 el máximo (con TWT).
    pub ahorro: u32,
    /// 0: el equipo dormido no hace caso de la red; 1: lo despierta un paquete mágico.
    pub despertar: u32,
    /// Tarjetas que se dejaron apagadas, por su dirección.
    pub apagadas: Vec<Mac>,
    /// La dirección, el DNS y el uso medido de las que lo tienen, por su id.
    pub ajustes: Vec<(u32, AjustesRed)>,
    /// De aquí salen las direcciones propias de cada red.
    semilla: [u8; 32],
    siguiente: u32,
    /// El hilo del disco; `None` sin almacén.
    disco: Option<Aparte>,
    llave: Option<[u8; 32]>,
    llegando: Option<Arc<Mutex<Option<Leido>>>>,
    /// Las escrituras mandadas y sin contestar.
    pendiente: RefCell<Option<Anotado>>,
}

/// La llave y, si había archivo, lo descifrado.
type Leido = Result<([u8; 32], Option<Vec<u8>>), String>;

fn leer_del_disco(a: &Archivos) -> Leido {
    for d in ["/sistema", DIRECTORIO] {
        match a.crear_directorio(d, 0o700) {
            Err(e) if !e.es(ErrorArchivos::YaExiste) => return Err(format!("crear {}: {}", d, e)),
            _ => {}
        }
    }
    let llave = match a.leer_todo(LLAVE) {
        Ok(mut b) => {
            let l = <[u8; 32]>::try_from(&b[..]).map_err(|_| format!("{} no mide 32 bytes: no se toca", LLAVE));
            entorno::llamar::borrar(&mut b);
            l?
        }
        Err(e) if e.es(ErrorArchivos::NoExiste) => {
            let l: [u8; 32] = azar().ok_or("el sistema no da azar: no se pueden guardar redes")?;
            a.escribir_archivo(LLAVE, &l, 0o600).map_err(|e| format!("escribir {}: {}", LLAVE, e))?;
            l
        }
        Err(e) => return Err(format!("leer {}: {}", LLAVE, e)),
    };
    let leido = match a.leer_todo(REDES) {
        Ok(b) => Some(descifrar(&llave, &b).ok_or_else(|| format!("{} está dañado o no es de {}: no se toca", REDES, LLAVE))?),
        Err(e) if e.es(ErrorArchivos::NoExiste) => None,
        Err(e) => return Err(format!("leer {}: {}", REDES, e)),
    };
    Ok((llave, leido))
}

/// Primero el nuevo entero y luego el cambio de nombre: un corte de energía
/// deja uno o el otro.
fn escribir_en_disco(a: &Archivos, archivo: &[u8]) -> Result<(), String> {
    a.escribir_archivo(REDES_NUEVO, archivo, 0o600).map_err(|e| format!("escribir {}: {}", REDES_NUEVO, e))?;
    a.vaciar_todo().map_err(|e| format!("llevar {} al medio: {}", REDES_NUEVO, e))?;
    a.renombrar(REDES_NUEVO, REDES).map_err(|e| format!("poner {}: {}", REDES, e))
}

fn misma_red(a: &Perfil, b: &Perfil) -> bool {
    a.ssid == b.ssid && a.clase == b.clase
}

/// El perfil sin nada que no se deba enseñar, y sin las raíces, que son largas.
pub fn sin_secretos(p: &Perfil) -> Perfil {
    let mut p = p.clone();
    limpiar(&mut p);
    p.empresa.raices = Vec::new();
    p
}

/// Deja en cero los secretos.
pub fn limpiar(p: &mut Perfil) {
    entorno::llamar::borrar(&mut p.contrasena);
    entorno::llamar::borrar(&mut p.empresa.certificado);
}

impl Drop for Guardadas {
    fn drop(&mut self) {
        for g in &mut self.redes {
            limpiar(&mut g.perfil);
        }
    }
}

impl Guardadas {
    pub fn nuevas() -> Guardadas {
        Guardadas {
            redes: Vec::new(),
            pais: String::new(),
            ahorro: 1,
            despertar: 0,
            apagadas: Vec::new(),
            ajustes: Vec::new(),
            semilla: azar().unwrap_or_default(),
            siguiente: 1,
            disco: None,
            llave: None,
            llegando: None,
            pendiente: RefCell::new(None),
        }
    }

    /// Manda leer lo guardado, sin esperar: `archivos` puede estar esperando a
    /// la red que da esta tarjeta. Lo recoge `estrenar`. El primero vale.
    pub fn abrir(&mut self, a: Archivos) -> Result<(), String> {
        if self.disco.is_some() {
            return Ok(());
        }
        let disco = Aparte::lanzar("wifi-disco", a).map_err(|e| format!("sin hilo para guardar: {} ({:?})", e.nombre(), e))?;
        let llega = Arc::new(Mutex::new(None));
        let suyo = Arc::clone(&llega);
        disco.hacer(move |a| *suyo.tomar() = Some(leer_del_disco(a)));
        self.disco = Some(disco);
        self.llegando = Some(llega);
        Ok(())
    }

    /// Falta que llegue lo leído.
    pub fn cargando(&self) -> bool {
        self.llegando.is_some()
    }

    /// Si ya llegó lo leído, lo junta y desde ahora escribe ahí. Lo que se haya
    /// guardado antes se conserva. `None` mientras no llega.
    pub fn estrenar(&mut self) -> Option<Result<(), String>> {
        let leido = self.llegando.as_ref()?.tomar().take()?;
        self.llegando = None;
        Some(self.juntar(leido))
    }

    fn juntar(&mut self, leido: Leido) -> Result<(), String> {
        let (llave, leido) = match leido {
            Ok(x) => x,
            Err(t) => {
                self.disco = None;
                return Err(t);
            }
        };
        let antes = core::mem::take(&mut self.redes);
        let ajustes_antes = core::mem::take(&mut self.ajustes);
        let pais = core::mem::take(&mut self.pais);
        let (ahorro, despertar) = (self.ahorro, self.despertar);
        let apagadas = core::mem::take(&mut self.apagadas);
        if let Some(mut b) = leido {
            let r = self.leer(&mut Lector(&b));
            entorno::llamar::borrar(&mut b);
            if r.is_err() {
                self.redes = antes;
                self.ajustes = ajustes_antes;
                self.disco = None;
                return Err(format!("{} no se entiende: no se toca", REDES));
            }
        }
        self.llave = Some(llave);
        // Lo cambiado mientras se leía vale más que lo leído.
        let habia = !antes.is_empty() || !pais.is_empty() || ahorro != 1 || despertar != 0 || !apagadas.is_empty();
        if !pais.is_empty() {
            self.pais = pais;
        }
        if ahorro != 1 {
            self.ahorro = ahorro;
        }
        if despertar != 0 {
            self.despertar = despertar;
        }
        for m in apagadas {
            if !self.apagadas.contains(&m) {
                self.apagadas.push(m);
            }
        }
        for g in antes {
            let id = self.guardar(g.perfil);
            if let Some((_, a)) = ajustes_antes.iter().find(|a| a.0 == g.id) {
                self.fijar_ajustes(id, a.clone());
            }
        }
        if habia { self.escribir() } else { Ok(()) }
    }

    /// Si hay algo mandado a escribir y sin contestar, el hilo tras el que va
    /// la contestación.
    pub fn por_contestar(&self) -> Option<(Aparte, Anotado)> {
        let anotado = self.pendiente.borrow_mut().take()?;
        Some((self.disco.clone()?, anotado))
    }

    /// Espera, con plazo, a que no quede nada por escribir.
    pub fn terminar(&self, plazo_ms: u64) -> bool {
        self.disco.as_ref().is_none_or(|d| d.esperar(plazo_ms))
    }

    fn leer(&mut self, l: &mut Lector<'_>) -> Result<(), biblioteca::Error> {
        self.siguiente = l.u32()?.max(1);
        self.redes = leer_lista(l)?;
        self.pais = l.texto()?;
        self.ahorro = l.u32()?.min(2);
        self.semilla = l.trozo()?.try_into().map_err(|_| biblioteca::Error::FormatoInvalido)?;
        self.apagadas = l.trozo()?.chunks_exact(6).filter_map(|m| m.try_into().ok()).collect();
        // Van al final: lo escrito sin ellos se sigue leyendo.
        self.ajustes = Vec::new();
        if !l.0.is_empty() {
            for _ in 0..l.u32()?.min(MAX as u32) {
                let id = l.u32()?;
                self.ajustes.push((id, AjustesRed::leer(l)?));
            }
        }
        self.despertar = if l.0.is_empty() { 0 } else { l.u32()?.min(1) };
        Ok(())
    }

    /// Lo manda a escribir todo y vuelve. Sin almacén no hace nada: vive
    /// mientras el servicio.
    pub fn escribir(&self) -> Result<(), String> {
        let (Some(disco), Some(llave)) = (&self.disco, &self.llave) else { return Ok(()) };
        let mut e = Escritor::default();
        e.u32(self.siguiente);
        poner_lista(&mut e, &self.redes);
        e.texto(&self.pais).u32(self.ahorro).trozo(&self.semilla).trozo(&self.apagadas.concat());
        e.u32(self.ajustes.len() as u32);
        for (id, a) in &self.ajustes {
            e.u32(*id);
            a.escribir(&mut e);
        }
        e.u32(self.despertar);
        let nonce: [u8; 12] = azar().ok_or("el sistema no da azar: no se guardó")?;
        let mut datos = e.0;
        let etiqueta = cripto::chacha::cifrar(llave, &nonce, MAGIA, &mut datos);
        let archivo = [&MAGIA[..], &nonce, &etiqueta[..], &datos].concat();
        let anotado = self.pendiente.borrow_mut().get_or_insert_with(Anotado::default).clone();
        disco.hacer(move |a| {
            if let Err(t) = escribir_en_disco(a, &archivo) {
                biblioteca::eprintln!("wifi: las redes no se guardaron: {}", t);
                anotado.anotar(t);
            }
        });
        Ok(())
    }

    pub fn de(&self, id: u32) -> Option<&Guardada> {
        self.redes.iter().find(|g| g.id == id)
    }

    pub fn de_mut(&mut self, id: u32) -> Option<&mut Guardada> {
        self.redes.iter_mut().find(|g| g.id == id)
    }

    pub fn cual(&self, ssid: &[u8], clase: Clase) -> Option<&Guardada> {
        self.redes.iter().find(|g| g.perfil.ssid == ssid && g.perfil.clase == clase)
    }

    /// Guarda o reemplaza y contesta su id. Con el secreto vacío, conserva el que
    /// tenía. No escribe.
    pub fn guardar(&mut self, mut p: Perfil) -> u32 {
        if let Some(g) = self.redes.iter_mut().find(|g| misma_red(&g.perfil, &p)) {
            if p.contrasena.is_empty() {
                p.contrasena = core::mem::take(&mut g.perfil.contrasena);
            }
            if p.empresa.certificado.is_empty() {
                p.empresa.certificado = core::mem::take(&mut g.perfil.empresa.certificado);
            }
            // Con una huella se deja de confiar en las raíces de antes.
            if p.empresa.raices.is_empty() && p.empresa.huella.is_empty() {
                p.empresa.raices = core::mem::take(&mut g.perfil.empresa.raices);
            }
            limpiar(&mut g.perfil);
            g.perfil = p;
            g.fallo.clear();
            return g.id;
        }
        if self.redes.len() >= MAX
            && let Some(n) = (0..self.redes.len()).min_by_key(|n| self.redes[*n].ultima)
        {
            limpiar(&mut self.redes[n].perfil);
            let fuera = self.redes.remove(n).id;
            self.ajustes.retain(|a| a.0 != fuera);
        }
        let id = self.siguiente;
        self.siguiente = self.siguiente.wrapping_add(1).max(1);
        self.redes.push(Guardada { id, perfil: p, fallo: String::new(), ultima: 0 });
        id
    }

    pub fn olvidar(&mut self, id: u32) -> Option<Guardada> {
        let n = self.redes.iter().position(|g| g.id == id)?;
        let mut g = self.redes.remove(n);
        self.ajustes.retain(|a| a.0 != id);
        limpiar(&mut g.perfil);
        Some(g)
    }

    pub fn ajustes_de(&self, id: u32) -> AjustesRed {
        self.ajustes.iter().find(|a| a.0 == id).map(|a| a.1.clone()).unwrap_or_default()
    }

    /// No escribe.
    pub fn fijar_ajustes(&mut self, id: u32, a: AjustesRed) {
        self.ajustes.retain(|x| x.0 != id);
        if a != AjustesRed::default() {
            self.ajustes.push((id, a));
        }
    }

    /// La dirección propia de una red: siempre la misma en este equipo, y no dice
    /// de quién es la tarjeta (bit de administrada localmente).
    pub fn mac_para(&self, ssid: &[u8], de_fabrica: &Mac) -> Mac {
        let h = cripto::hmac(cripto::Algoritmo::Sha256, &self.semilla, &[&de_fabrica[..], ssid].concat());
        let mut m = [0u8; 6];
        m.copy_from_slice(&h[..6]);
        m[0] = (m[0] & 0xfc) | 2;
        m
    }
}

fn descifrar(llave: &[u8; 32], b: &[u8]) -> Option<Vec<u8>> {
    let r = b.strip_prefix(&MAGIA[..])?;
    let (nonce, r) = r.split_first_chunk::<12>()?;
    let (etiqueta, datos) = r.split_first_chunk::<16>()?;
    let mut datos = datos.to_vec();
    cripto::chacha::descifrar(llave, nonce, MAGIA, &mut datos, etiqueta).then_some(datos)
}
