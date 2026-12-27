//! Quién puede usar PCIe por el cable: con PCIe un aparato alcanza la memoria
//! del equipo, así que es lo único que se pide autorizar.
//!
//! Lo decide el usuario. Lo que no decidió se comporta como un escritorio Linux:
//! si la IOMMU aísla a los aparatos se aceptan solos, y si no, se pregunta. Lo
//! que se decidió, y las llaves, quedan en el llavero, que guarda el servicio.
//!
//! Una llave prueba que el aparato es el mismo y no otro que copia su
//! identificador. Solo la saben comprobar los chips con administrador de
//! firmware.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use controlador::{Causa, Fallo};
use cripto::resumen::Algoritmo;

use crate::dominio::{Dominio, Novedad};
use crate::topologia::Permiso;

pub const LARGO_LLAVE: usize = 32;

/// Qué hacer con un aparato del que el usuario no dijo nada.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Politica {
    /// Aceptarlo si la IOMMU lo aísla; si no, preguntar.
    #[default]
    Automatica,
    AceptarTodos,
    Preguntar,
    /// Solo los que demuestren tener su llave.
    SoloConLlave,
    /// Ningún túnel PCIe.
    SinPcie,
}

/// Lo que el usuario puede cambiar del dominio. Sin tocar nada, todo lo que el
/// equipo sabe hacer está encendido.
#[derive(Clone, Copy, Debug)]
pub struct Opciones {
    pub politica: Politica,
    /// La IOMMU aísla a los aparatos de este puerto.
    pub aislado: bool,
    /// Estados de bajo consumo de los enlaces.
    pub clx: bool,
    pub asimetrico: bool,
    /// Que las tarjetas gráficas pidan justo el ancho que usan.
    pub reparto_dp: bool,
    /// Buscar los repetidores de los cables.
    pub retimers: bool,
    /// Lo conectado puede despertar al equipo.
    pub despertar: bool,
    /// Red con otros equipos por el cable.
    pub red: bool,
    /// Al arrancar, rehacer los túneles que hizo el firmware del equipo.
    pub reiniciar: bool,
}

impl Default for Opciones {
    fn default() -> Opciones {
        Opciones {
            politica: Politica::Automatica,
            aislado: false,
            clx: true,
            asimetrico: true,
            reparto_dp: true,
            retimers: true,
            despertar: true,
            red: true,
            reiniciar: true,
        }
    }
}

/// Lo que el usuario resuelve sobre un aparato.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    /// Solo hasta que se desconecte.
    Esta,
    Siempre,
    /// Siempre, y con una llave nueva que se le graba.
    SiempreConLlave,
    /// No, y no volver a preguntar.
    Nunca,
    /// Olvidar lo que se había decidido.
    Olvidar,
}

/// Lo que se recuerda de un aparato.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ficha {
    pub nombre: String,
    pub permitido: bool,
    pub llave: Option<[u8; LARGO_LLAVE]>,
}

impl Drop for Ficha {
    fn drop(&mut self) {
        if let Some(l) = &mut self.llave {
            cripto::borrar(l);
        }
    }
}

/// Las decisiones y llaves guardadas, por identificador de aparato.
#[derive(Clone, Debug, Default)]
pub struct Llavero {
    fichas: BTreeMap<[u8; 16], Ficha>,
}

fn a_hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{:02x}", x)).collect()
}

fn de_hex<const N: usize>(t: &str) -> Option<[u8; N]> {
    let t = t.as_bytes();
    if t.len() != 2 * N {
        return None;
    }
    let mut b = [0; N];
    for (d, par) in b.iter_mut().zip(t.chunks_exact(2)) {
        let alto = char::from(par[0]).to_digit(16)?;
        *d = (alto << 4 | char::from(par[1]).to_digit(16)?) as u8;
    }
    Some(b)
}

impl Llavero {
    /// Lee el texto de `guardar`. Una línea que no se entiende no se pierde en
    /// silencio: vuelve en la segunda parte.
    pub fn leer(texto: &str) -> (Llavero, Vec<String>) {
        let mut l = Llavero::default();
        let mut malas = Vec::new();
        for linea in texto.lines().map(str::trim).filter(|t| !t.is_empty() && !t.starts_with('#')) {
            match Llavero::leer_linea(linea) {
                Some((uuid, ficha)) => {
                    l.fichas.insert(uuid, ficha);
                }
                None => malas.push(linea.chars().take(48).collect()),
            }
        }
        (l, malas)
    }

    fn leer_linea(linea: &str) -> Option<([u8; 16], Ficha)> {
        let mut partes = linea.splitn(4, ' ');
        let uuid = de_hex(partes.next()?)?;
        let permitido = match partes.next()? {
            "permitido" => true,
            "negado" => false,
            _ => return None,
        };
        let llave = match partes.next()? {
            "-" => None,
            t => Some(de_hex(t)?),
        };
        Some((uuid, Ficha { nombre: partes.next().unwrap_or("").to_string(), permitido, llave }))
    }

    /// El texto que hay que guardar: una línea por aparato. Lleva las llaves; el
    /// archivo es solo para el administrador.
    pub fn guardar(&self) -> String {
        let mut t = String::from("# identificador, decisión, llave y nombre de cada aparato Thunderbolt\n");
        for (uuid, f) in &self.fichas {
            let nombre: String = f.nombre.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
            let llave = f.llave.map_or(String::from("-"), |l| a_hex(&l));
            let decision = if f.permitido { "permitido" } else { "negado" };
            t.push_str(&format!("{} {} {} {}\n", a_hex(uuid), decision, llave, nombre));
        }
        t
    }

    pub fn ver(&self, uuid: &[u8; 16]) -> Option<&Ficha> {
        self.fichas.get(uuid)
    }

    pub fn todas(&self) -> impl Iterator<Item = (&[u8; 16], &Ficha)> {
        self.fichas.iter()
    }
}

impl Dominio {
    pub fn llavero(&self) -> &Llavero {
        &self.llavero
    }

    /// Lo que se decidió en otro dominio vale también para este: un aparato puede
    /// cambiar de puerto.
    pub fn poner_llavero(&mut self, llavero: Llavero) {
        self.llavero = llavero;
    }

    pub fn opciones(&self) -> Opciones {
        self.opciones
    }

    /// Cambia las opciones. Las de los enlaces valen para lo que se conecte
    /// después; la política se aplica ya a lo que estaba esperando.
    pub fn cambiar_opciones(&mut self, opciones: Opciones) {
        self.opciones = opciones;
        for e in self.topo.ids() {
            if opciones.politica == Politica::SinPcie {
                self.negar(e);
            } else if self.topo.ver(e).is_some_and(|x| !x.permiso.vale()) {
                self.decidir(e);
            }
        }
    }

    /// Resuelve sobre un aparato, esté conectado o no.
    pub fn resolver(&mut self, uuid: &[u8; 16], que: Decision) -> Result<(), Fallo> {
        let e = self.topo.por_uuid(uuid);
        if e.is_some_and(|e| self.topo.ruta(e) == 0) {
            return Err(Fallo::nuevo(Causa::Argumento, "ese es el enrutador del propio equipo"));
        }
        match que {
            Decision::Olvidar => {
                self.llavero.fichas.remove(uuid);
                self.novedades.push_back(Novedad::GuardarLlavero);
                Ok(())
            }
            Decision::Nunca => {
                self.recordar(uuid, false, None);
                if let Some(e) = e {
                    self.negar(e);
                }
                Ok(())
            }
            Decision::Siempre => {
                // La decisión se guarda aunque no esté conectado.
                let llave = self.llavero.ver(uuid).and_then(|f| f.llave);
                self.recordar(uuid, true, llave);
                e.map_or(Ok(()), |e| self.permitir(e))
            }
            Decision::Esta => self.permitir(e.ok_or_else(|| Fallo::ausente("ese aparato"))?),
            Decision::SiempreConLlave => {
                let e = e.ok_or_else(|| Fallo::ausente("ese aparato"))?;
                self.padre_permitido(e)?;
                let mut llave = [0; LARGO_LLAVE];
                biblioteca::llamada::azar_obtener(&mut llave).map_err(|x| Fallo::sistema("al hacer una llave", x))?;
                let r = self.icm_poner_llave(e, &llave);
                if r.is_ok() {
                    self.recordar(uuid, true, Some(llave));
                    self.dar_permiso(e, Permiso::ConLlave);
                }
                cripto::borrar(&mut llave);
                r
            }
        }
    }

    fn recordar(&mut self, uuid: &[u8; 16], permitido: bool, llave: Option<[u8; LARGO_LLAVE]>) {
        let nombre = match self.topo.por_uuid(uuid).and_then(|e| self.topo.ver(e)) {
            Some(x) => format!("{} {}", x.marca, x.nombre).trim().to_string(),
            None => self.llavero.ver(uuid).map(|f| f.nombre.clone()).unwrap_or_default(),
        };
        self.llavero.fichas.insert(*uuid, Ficha { nombre, permitido, llave });
        self.novedades.push_back(Novedad::GuardarLlavero);
    }

    /// Ve qué hacer con un aparato recién conectado, sin preguntar lo que ya se
    /// sabe.
    pub(crate) fn decidir(&mut self, e: u32) {
        let Ok(x) = self.topo.enr(e) else { return };
        if x.ruta == 0 || x.ido {
            return;
        }
        if x.permiso.vale() {
            // El administrador de firmware ya le había hecho sus túneles.
            return self.decidir_hijos(e);
        }
        if !self.permitidos.pcie || self.opciones.politica == Politica::SinPcie {
            return self.negar(e);
        }
        let padre_vale = x.padre.and_then(|p| self.topo.ver(p)).is_some_and(|p| p.permiso.vale());
        let (uuid, de_arranque) = (x.uuid, x.de_arranque);
        if !padre_vale {
            // Sin PCIe hasta el de arriba no hay por dónde dárselo.
            return self.preguntar(e);
        }
        let (permitido, llave) = match self.llavero.ver(&uuid) {
            Some(f) => (Some(f.permitido), f.llave),
            None => (None, None),
        };
        if permitido == Some(false) {
            return self.negar(e);
        }
        if let Some(mut llave) = llave.filter(|_| self.icm_con_llaves()) {
            let r = self.probar_llave(e, &llave);
            cripto::borrar(&mut llave);
            match r {
                Ok(()) => return self.aceptar(e, Permiso::ConLlave),
                Err(f) => {
                    // Dice ser uno conocido y no lo es, o perdió su llave.
                    self.avisar(format!("un aparato no demostró tener su llave: {}", f));
                    return self.preguntar(e);
                }
            }
        }
        let solo = match self.opciones.politica {
            Politica::AceptarTodos => true,
            Politica::Automatica => self.opciones.aislado || permitido == Some(true) || de_arranque,
            Politica::Preguntar => permitido == Some(true) || de_arranque,
            Politica::SoloConLlave | Politica::SinPcie => false,
        };
        if solo { self.aceptar(e, Permiso::Dado) } else { self.preguntar(e) }
    }

    fn decidir_hijos(&mut self, e: u32) {
        for h in self.topo.hijos(e) {
            if self.topo.ver(h).is_some_and(|x| !x.permiso.vale() && x.permiso != Permiso::Negado) {
                self.decidir(h);
            }
        }
    }

    fn preguntar(&mut self, e: u32) {
        if let Ok(x) = self.topo.enr_mut(e) {
            x.permiso = Permiso::Pendiente;
            let (uuid, titulo) = (x.uuid, x.titulo());
            self.novedades.push_back(Novedad::PideDecision { uuid, titulo });
        }
    }

    fn negar(&mut self, e: u32) {
        for n in self.topo.rama(e).into_iter().rev() {
            let Ok(x) = self.topo.enr(n) else { continue };
            if x.ruta == 0 {
                continue;
            }
            let valia = x.permiso.vale();
            if valia && self.firmware.is_some() {
                // El firmware solo sabe deshacer todos los túneles PCIe juntos.
                self.avisar(format!("{} sigue con PCIe hasta que se desconecte: lo administra el firmware del chip", self.titulo_de(n)));
                continue;
            }
            self.pcie_quitar(n);
            if let Ok(x) = self.topo.enr_mut(n) {
                x.permiso = if n == e { Permiso::Negado } else { Permiso::Pendiente };
            }
        }
    }

    pub(crate) fn titulo_de(&self, e: u32) -> String {
        self.topo.ver(e).map_or_else(|| String::from("un enrutador que ya se quitó"), |x| x.titulo())
    }

    fn padre_permitido(&self, e: u32) -> Result<(), Fallo> {
        match self.topo.enr(e)?.padre.and_then(|p| self.topo.ver(p)) {
            Some(p) if p.permiso.vale() => Ok(()),
            _ => Err(Fallo::nuevo(Causa::Rechazado, "primero hay que permitir el aparato del que cuelga")),
        }
    }

    fn permitir(&mut self, e: u32) -> Result<(), Fallo> {
        if self.topo.enr(e)?.permiso.vale() {
            return Ok(());
        }
        if !self.permitidos.pcie {
            return Err(Fallo::nuevo(Causa::Rechazado, "el firmware del equipo no deja hacer túneles PCIe"));
        }
        self.padre_permitido(e)?;
        self.dar_pcie(e)?;
        self.dar_permiso(e, Permiso::Dado);
        Ok(())
    }

    fn aceptar(&mut self, e: u32, como: Permiso) {
        match self.dar_pcie(e) {
            Ok(()) => self.dar_permiso(e, como),
            Err(f) => self.avisar(format!("no se le pudo dar PCIe a {}: {}", self.titulo_de(e), f)),
        }
    }

    fn dar_pcie(&mut self, e: u32) -> Result<(), Fallo> {
        if self.firmware.is_some() { self.icm_aprobar(e) } else { self.pcie_de(e) }
    }

    fn dar_permiso(&mut self, e: u32, como: Permiso) {
        if let Ok(x) = self.topo.enr_mut(e) {
            x.permiso = como;
            let uuid = x.uuid;
            self.novedades.push_back(Novedad::PcieNuevo { uuid });
        }
        self.decidir_hijos(e);
    }

    /// El aparato tiene que contestar un número al azar firmado con su llave.
    fn probar_llave(&mut self, e: u32, llave: &[u8; LARGO_LLAVE]) -> Result<(), Fallo> {
        let mut reto = [0; LARGO_LLAVE];
        biblioteca::llamada::azar_obtener(&mut reto).map_err(|x| Fallo::sistema("al hacer un reto", x))?;
        let dice = self.icm_retar(e, &reto)?;
        let debe = cripto::hmac::hmac(Algoritmo::Sha256, llave, &reto);
        if cripto::igual_constante(&dice, &debe) {
            Ok(())
        } else {
            Err(Fallo::nuevo(Causa::Rechazado, "la respuesta no es la de su llave"))
        }
    }
}
