//! Las operaciones de huella. La comparación tarda lo que tarde el dedo, así
//! que no se espera dentro de una petición: se empieza, los avisos del lector
//! llegan por el puerto y quien la pidió pregunta cómo va (`HUELLA_ESTADO`).
//!
//! Hay un solo lector y una sola operación a la vez. Entrar con huella respeta
//! lo mismo que entrar con contraseña: la espera del origen que falla, la
//! cuenta bloqueada y los vencimientos.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use archivos::codec::{Escritor, Lector};
use biblioteca::interfaz::{PLAZO_INFINITO, modo_espera, senales};
use biblioteca::tiempo::monotonico;
use biblioteca::{Canal, Error, eprintln};
use buses::plataforma::{Aviso, leer_aviso};
use controlador::familias::plataforma::{Novedad, OrdenHuella, SucesoHuella};

use super::{Mal, RS, Salida, Servicio, Sesion, ahora_ms};
use crate::errores::{ErrorUsuarios, R, fallo};
use crate::huella::{Deposito, HuellaGuardada, Lectora, MAX_HUELLAS, esencia};
use crate::protocolo::{EstadoHuella, PasoHuella, operacion};

/// La clave del canal de avisos en el puerto (las de conexión van más arriba).
pub(super) const CLAVE_HUELLA: u64 = 1;
const PLAZO_ENTRAR_S: i64 = 30;
const PLAZO_INSCRIBIR_S: i64 = 120;
/// Lo que tiene quien entra para recoger su sesión tras coincidir.
const PLAZO_RECOGER_S: i64 = 10;
const MAX_ETIQUETA: usize = 32;

enum Que {
    Inscribir { uid: u32, etiqueta: String },
    Entrar {
        uid: u32,
        nombre: String,
        origen: String,
        /// Número en el lector y lo que se guardó de cada huella de la cuenta.
        candidatas: Vec<(u32, Vec<u8>)>,
        /// Con `false` solo se comprueba el dedo (super sudo): sin sesión.
        abrir: bool,
    },
}

struct Operacion {
    /// La conexión que la pidió.
    clave: u64,
    parte: u32,
    que: Que,
    /// `None` cuando el lector ya terminó.
    avisos: Option<Canal>,
    /// Instante monótono en que se abandona.
    plazo: i64,
    estado: EstadoHuella,
}

pub(super) struct Huellas {
    lectora: Option<Lectora>,
    pub(super) deposito: Result<Deposito, String>,
    operacion: Option<Operacion>,
}

impl Huellas {
    pub(super) fn nuevas() -> Huellas {
        Huellas { lectora: None, deposito: Ok(Deposito::default()), operacion: None }
    }
}

fn mal(texto: String) -> Mal {
    Mal::Usuarios(fallo(ErrorUsuarios::Huella, texto))
}

/// La cuenta que nombra la petición, si la nombra.
fn cuenta_pedida(l: &mut Lector<'_>) -> RS<String> {
    Ok(if l.quedan() >= 4 { l.cadena()? } else { String::new() })
}

fn dentro_de(segundos: i64) -> i64 {
    monotonico().saturating_add(segundos.saturating_mul(1_000_000_000))
}

impl Servicio {
    /// Da al servicio su conexión con `plataforma`; sin ella las operaciones
    /// de huella contestan que no hay lector.
    pub fn conectar_plataforma(&mut self, canal: Canal) {
        self.huellas.lectora = Some(Lectora::nueva(canal));
    }

    pub(super) fn plazo_huella(&self) -> i64 {
        match &self.huellas.operacion {
            Some(o) if o.avisos.is_some() => o.plazo,
            _ => PLAZO_INFINITO,
        }
    }

    fn lectora(&self) -> Result<&Lectora, Mal> {
        self.huellas
            .lectora
            .as_ref()
            .ok_or_else(|| mal(String::from("el servicio de usuarios no tiene conexión con la plataforma: no puede usar el lector")))
    }

    fn deposito(&self) -> Result<&Deposito, Mal> {
        self.huellas.deposito.as_ref().map_err(|e| mal(format!("las huellas guardadas no se pueden usar: {}", e)))
    }

    /// Cambia lo guardado; si no se puede guardar, no cambia.
    fn modificar_huellas(&mut self, f: impl FnOnce(&mut Deposito)) -> Result<(), Mal> {
        let mut nuevo = self.deposito()?.clone();
        f(&mut nuevo);
        nuevo.guardar(&self.almacen).map_err(|e| mal(format!("no se pudieron guardar las huellas: {}", e)))?;
        self.huellas.deposito = Ok(nuevo);
        Ok(())
    }

    /// Termina la parte del lector: deja de escuchar sus avisos.
    fn cerrar_avisos(&mut self) {
        if let Some(o) = &mut self.huellas.operacion
            && o.avisos.take().is_some()
        {
            let _ = self.puerto.cancelar_espera(CLAVE_HUELLA);
        }
    }

    fn resultado(&mut self, paso: PasoHuella, texto: String) {
        self.cerrar_avisos();
        if let Some(o) = &mut self.huellas.operacion {
            o.estado.paso = paso;
            o.estado.texto = texto;
        }
    }

    /// Abandona la operación en curso, diciéndoselo al lector.
    fn abandonar_huella(&mut self) {
        let Some(o) = &self.huellas.operacion else { return };
        if o.avisos.is_some()
            && let Some(l) = &self.huellas.lectora
            && let Err(e) = l.orden(o.parte, OrdenHuella::Cancelar)
        {
            eprintln!("usuarios: no se pudo cancelar la lectura de huella: {}", e);
        }
        self.cerrar_avisos();
        self.huellas.operacion = None;
    }

    /// Al cerrarse una conexión, lo suyo se abandona.
    pub(super) fn olvidar_huella_de(&mut self, clave: u64) {
        if self.huellas.operacion.as_ref().is_some_and(|o| o.clave == clave) {
            self.abandonar_huella();
        }
    }

    /// Las huellas de una cuenta que se da de baja.
    pub(super) fn baja_huellas(&mut self, uid: u32) {
        let Some(r) = self.huellas.deposito.as_ref().ok().and_then(|d| d.de(uid)).cloned() else { return };
        if let Some(l) = &self.huellas.lectora
            && let Ok(parte) = l.parte()
        {
            for h in &r.huellas {
                if let Err(e) = l.quitar(parte, &h.datos) {
                    eprintln!("usuarios: la huella «{}» de la cuenta dada de baja quedó en el lector: {}", h.nombre, e);
                }
            }
        }
        if self.modificar_huellas(|d| d.registros.retain(|x| x.uid != uid)).is_err() {
            eprintln!("usuarios: no se pudieron quitar las huellas guardadas de la cuenta dada de baja");
        }
    }

    /// Lee los avisos pendientes del lector y abandona lo que se pasó de plazo.
    pub(super) fn atender_huella(&mut self) {
        loop {
            let Some(o) = &self.huellas.operacion else { return };
            let Some(canal) = &o.avisos else { break };
            let parte = o.parte;
            match canal.leer() {
                Ok(m) => match leer_aviso(&m.datos) {
                    Ok(Aviso::Parte(p, Novedad::Huella(s))) if p == parte => self.suceso_huella(s),
                    Ok(Aviso::SeFue(p)) if p == parte => {
                        self.resultado(PasoHuella::Fallo, String::from("el lector de huella se desconectó"))
                    }
                    Ok(_) => {}
                    Err(e) => eprintln!("usuarios: aviso de la plataforma que no se entiende: {}", e),
                },
                Err(Error::DebeEsperar) => break,
                Err(Error::FormatoInvalido) => {}
                Err(e) => {
                    self.resultado(PasoHuella::Fallo, format!("se perdió la plataforma: {}", e.nombre()));
                }
            }
        }
        if self.huellas.operacion.as_ref().is_some_and(|o| monotonico() >= o.plazo) {
            let parte = self.huellas.operacion.as_ref().map(|o| (o.parte, o.avisos.is_some()));
            if let (Some((parte, true)), Some(l)) = (parte, &self.huellas.lectora)
                && let Err(e) = l.orden(parte, OrdenHuella::Cancelar)
            {
                eprintln!("usuarios: no se pudo cancelar la lectura de huella: {}", e);
            }
            self.resultado(PasoHuella::Fallo, String::from("se acabó el tiempo para la huella"));
        }
    }

    fn suceso_huella(&mut self, s: SucesoHuella) {
        let paso = |o: &mut Option<Operacion>, p: PasoHuella, texto: String| {
            if let Some(o) = o {
                o.estado.paso = p;
                o.estado.texto = texto;
            }
        };
        match s {
            SucesoHuella::PonerDedo => paso(&mut self.huellas.operacion, PasoHuella::PonerDedo, String::new()),
            SucesoHuella::QuitarDedo => paso(&mut self.huellas.operacion, PasoHuella::QuitarDedo, String::new()),
            SucesoHuella::Repetir(t) => paso(&mut self.huellas.operacion, PasoHuella::Repetir, t),
            SucesoHuella::Progreso { hechas, total } => {
                if let Some(o) = &mut self.huellas.operacion {
                    o.estado.hechas = u16::from(hechas);
                    o.estado.total = u16::from(total);
                }
            }
            SucesoHuella::Inscrita { id } => self.inscrita(id),
            SucesoHuella::Coincide { id } => self.coincide(id),
            SucesoHuella::NoCoincide => {
                if let Some(Que::Entrar { nombre, origen, .. }) = self.huellas.operacion.as_ref().map(|o| &o.que) {
                    let (nombre, origen) = (nombre.clone(), origen.clone());
                    self.est.entradas_fallidas += 1;
                    self.anotar_fallo(&nombre, &origen, ahora_ms());
                }
                self.resultado(PasoHuella::NoCoincide, String::from("el dedo no coincide"));
            }
            SucesoHuella::Fallo(t) => self.resultado(PasoHuella::Fallo, t),
        }
    }

    /// El lector guardó la huella: se saca de él y se guarda cifrada.
    fn inscrita(&mut self, id_lector: u32) {
        let Some(o) = &self.huellas.operacion else { return };
        let Que::Inscribir { uid, etiqueta } = &o.que else { return };
        let (uid, etiqueta, parte) = (*uid, etiqueta.clone(), o.parte);
        let datos = match self.huellas.lectora.as_ref().map(|l| l.exportar(parte, id_lector)) {
            Some(Ok(d)) => d,
            Some(Err(e)) => return self.resultado(PasoHuella::Fallo, format!("la huella se tomó pero no se pudo sacar del lector: {}", e)),
            None => return,
        };
        let guardado = self.modificar_huellas(|d| {
            let r = d.de_mut(uid);
            let id = r.huellas.iter().map(|h| h.id).max().unwrap_or(0).saturating_add(1);
            r.huellas.push(HuellaGuardada { id, nombre: etiqueta, datos: datos.clone(), sudo: false });
        });
        match guardado {
            Ok(()) => self.resultado(PasoHuella::Inscrita, String::new()),
            Err(_) => {
                if let Some(l) = &self.huellas.lectora
                    && let Err(e) = l.quitar(parte, &datos)
                {
                    eprintln!("usuarios: la huella sin guardar quedó en el lector: {}", e);
                }
                self.resultado(PasoHuella::Fallo, String::from("la huella se tomó pero no se pudo guardar"));
            }
        }
    }

    /// El lector dice que coincide con la suya `id_lector`: tiene que ser de la
    /// cuenta y seguir siendo la que se guardó.
    fn coincide(&mut self, id_lector: u32) {
        let Some(o) = &self.huellas.operacion else { return };
        let Que::Entrar { candidatas, nombre, origen, .. } = &o.que else { return };
        let Some(l) = &self.huellas.lectora else { return };
        let propia = candidatas.iter().find(|c| c.0 == id_lector);
        let igual = propia.is_some_and(|c| l.exportar(o.parte, id_lector).is_ok_and(|d| esencia(&d) == esencia(&c.1)));
        if igual {
            self.resultado(PasoHuella::Coincide, String::new());
            if let Some(o) = &mut self.huellas.operacion {
                o.plazo = dentro_de(PLAZO_RECOGER_S);
            }
        } else {
            let (nombre, origen) = (nombre.clone(), origen.clone());
            self.est.entradas_fallidas += 1;
            self.anotar_fallo(&nombre, &origen, ahora_ms());
            self.resultado(PasoHuella::NoCoincide, String::from("ese dedo no es de esta cuenta"));
        }
    }

    /// Falla si hay otra operación usando el lector.
    fn lector_libre(&mut self) -> Result<(), Mal> {
        self.atender_huella();
        if self.huellas.operacion.as_ref().is_some_and(|o| o.avisos.is_some()) {
            return Err(mal(String::from("el lector de huella está ocupado con otra lectura")));
        }
        self.huellas.operacion = None;
        Ok(())
    }

    /// Escucha al lector y le da la orden que empieza una lectura.
    fn empezar(&mut self, clave: u64, parte: u32, que: Que, orden: OrdenHuella, segundos: i64) -> Result<(), Mal> {
        let l = self.lectora()?;
        let avisos = l.suscribir().map_err(mal)?;
        self.puerto
            .observar(&avisos, CLAVE_HUELLA, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL)
            .map_err(|e| mal(format!("observar los avisos del lector: {}", e.nombre())))?;
        if let Err(e) = self.lectora()?.orden(parte, orden) {
            let _ = self.puerto.cancelar_espera(CLAVE_HUELLA);
            return Err(mal(e));
        }
        let estado = EstadoHuella::default();
        self.huellas.operacion = Some(Operacion { clave, parte, que, avisos: Some(avisos), plazo: dentro_de(segundos), estado });
        Ok(())
    }

    /// La cuenta de la que tratan las huellas: la de la sesión o, solo para el
    /// dueño de la máquina (o el super sudo, que entra como él), otra.
    fn cuenta_de(&self, s: &Sesion, cuenta: &str) -> RS<(u32, String)> {
        if cuenta.is_empty() || cuenta == s.nombre {
            return Ok((s.uid, s.nombre.clone()));
        }
        self.exigir_dueno(s, "manejar las huellas de otra cuenta")?;
        let u = self.base.usuario(cuenta).ok_or_else(|| fallo(ErrorUsuarios::NoExiste, format!("no hay una cuenta «{}»", cuenta)))?;
        Ok((u.uid, String::from(cuenta)))
    }

    fn inscribir_huella(&mut self, clave: u64, l: &mut Lector<'_>) -> RS<Salida> {
        let s = self.sesion_de(clave)?;
        let etiqueta = l.cadena()?;
        let contrasena = l.trozo()?;
        let origen = self.leer_origen(clave, l)?;
        let cuenta = cuenta_pedida(l)?;
        if etiqueta.is_empty() || etiqueta.len() > MAX_ETIQUETA || etiqueta.chars().any(|c| c.is_control() || c == '#') {
            return Err(fallo(ErrorUsuarios::Invalido, format!("el nombre de la huella tiene de 1 a {} bytes, sin «#»", MAX_ETIQUETA)).into());
        }
        let (uid, _) = self.cuenta_de(&s, &cuenta)?;
        // El dueño ya probó quién es al abrir su sesión, y no tiene una
        // contraseña que la persona sepa.
        if !s.dueno {
            self.autenticar(&s.nombre, contrasena, false, &origen)?;
        }
        if self.deposito()?.de(uid).is_some_and(|r| r.huellas.len() >= MAX_HUELLAS) {
            return Err(mal(format!("la cuenta ya tiene {} huellas", MAX_HUELLAS)));
        }
        self.lector_libre()?;
        let parte = self.lectora()?.parte().map_err(mal)?;
        let orden = OrdenHuella::Inscribir { nombre: format!("nv{}-{}", uid, etiqueta) };
        self.empezar(clave, parte, Que::Inscribir { uid, etiqueta }, orden, PLAZO_INSCRIBIR_S)?;
        Ok(Salida::vacia())
    }

    /// La espera que tiene puesta un origen para una cuenta.
    fn sin_espera(&self, nombre: &str, origen: &str) -> R<()> {
        let ahora = ahora_ms();
        match self.intentos.get(&(String::from(nombre), String::from(origen))) {
            Some(i) if i.hasta_ms > ahora => {
                let restante = (i.hasta_ms - ahora) as u64;
                Err(fallo(
                    ErrorUsuarios::Esperar(restante),
                    format!("demasiados intentos fallidos con «{}» desde este origen: espere {} ms", nombre, restante),
                ))
            }
            _ => Ok(()),
        }
    }

    fn entrar_con_huella(&mut self, clave: u64, l: &mut Lector<'_>) -> RS<Salida> {
        if self.conexiones.get(&clave).and_then(|c| c.sesion).is_some() {
            return Err(fallo(ErrorUsuarios::YaHaySesion, String::from("esta conexión ya tiene una sesión")).into());
        }
        let nombre = l.cadena()?;
        let origen = self.leer_origen(clave, l)?;
        self.comparar_con(clave, nombre, origen, true)
    }

    fn comprobar_huella(&mut self, clave: u64, l: &mut Lector<'_>) -> RS<Salida> {
        let s = self.sesion_de(clave)?;
        self.exigir_dueno(&s, "comprobar el dedo de una cuenta")?;
        let nombre = l.cadena()?;
        let origen = self.leer_origen(clave, l)?;
        self.comparar_con(clave, nombre, origen, false)
    }

    /// Empieza a comparar un dedo con las huellas de `nombre`: para entrar, las
    /// de una cuenta que lo activó; para el super sudo, las marcadas para él.
    fn comparar_con(&mut self, clave: u64, nombre: String, origen: String, abrir: bool) -> RS<Salida> {
        self.sin_espera(&nombre, &origen)?;
        let uid = self.base.usuario(&nombre).map(|u| u.uid);
        let deposito = self.deposito().ok();
        let registro = uid.and_then(|u| deposito.and_then(|d| d.de(u)));
        let uid = registro.map_or(0, |r| r.uid);
        let guardadas: Vec<HuellaGuardada> = match registro {
            Some(r) if abrir && r.activa => r.huellas.clone(),
            Some(r) if !abrir => r.huellas.iter().filter(|h| h.sudo).cloned().collect(),
            _ => Vec::new(),
        };
        // El mismo mensaje si la cuenta no existe o no la activó.
        if guardadas.is_empty() {
            let que = if abrir { "entrada con huella" } else { "super sudo con huella" };
            return Err(fallo(ErrorUsuarios::NoExiste, format!("no hay {} para «{}»", que, nombre)).into());
        }
        self.lector_libre()?;
        let lectora = self.lectora()?;
        let parte = lectora.parte().map_err(mal)?;
        let mut candidatas = Vec::new();
        for h in &guardadas {
            match lectora.importar(parte, &h.datos) {
                Ok(id) => candidatas.push((id, h.datos.clone())),
                Err(e) => eprintln!("usuarios: la huella «{}» de «{}» no sirve en este lector: {}", h.nombre, nombre, e),
            }
        }
        let orden = match candidatas.as_slice() {
            [] => return Err(mal(String::from("ninguna huella guardada de la cuenta sirve en este lector"))),
            [una] => OrdenHuella::Verificar { id: una.0 },
            _ => OrdenHuella::Identificar,
        };
        self.empezar(clave, parte, Que::Entrar { uid, nombre, origen, candidatas, abrir }, orden, PLAZO_ENTRAR_S)?;
        Ok(Salida::vacia())
    }

    fn super_sudo_con_huella(&mut self, clave: u64, l: &mut Lector<'_>) -> RS<Salida> {
        let s = self.sesion_de(clave)?;
        let cuenta = l.cadena()?;
        let si = l.booleano()?;
        // Quitarlo de la propia cuenta solo resta; lo demás es del dueño.
        if si || cuenta != s.nombre {
            self.exigir_dueno(&s, "cambiar qué huellas valen para el super sudo")?;
        }
        if cuenta.is_empty() {
            if si {
                return Err(fallo(ErrorUsuarios::Invalido, String::from("falta la cuenta")).into());
            }
            self.modificar_huellas(|d| d.registros.iter_mut().flat_map(|r| &mut r.huellas).for_each(|h| h.sudo = false))?;
            return Ok(Salida::vacia());
        }
        let (uid, nombre) = self.cuenta_de(&s, &cuenta)?;
        if si && self.deposito()?.de(uid).is_none_or(|r| r.huellas.is_empty()) {
            return Err(mal(format!("«{}» no tiene ninguna huella registrada", nombre)));
        }
        self.modificar_huellas(|d| d.de_mut(uid).huellas.iter_mut().for_each(|h| h.sudo = si))?;
        Ok(Salida::vacia())
    }

    /// Cómo va la operación de esta conexión; si el dedo coincidió, aquí se
    /// entrega la sesión.
    fn estado_huella(&mut self, clave: u64) -> RS<Salida> {
        self.atender_huella();
        let Some(o) = self.huellas.operacion.as_ref().filter(|o| o.clave == clave) else {
            return Err(mal(String::from("esta conexión no tiene ninguna lectura de huella")));
        };
        let mut estado = o.estado.clone();
        let entrar = match (&o.que, estado.paso) {
            (Que::Entrar { uid, nombre, origen, abrir: true, .. }, PasoHuella::Coincide) => Some((*uid, nombre.clone(), origen.clone())),
            _ => None,
        };
        if o.avisos.is_none() {
            self.huellas.operacion = None;
        }
        let mut e = Escritor::nuevo();
        let Some((uid, nombre, origen)) = entrar else {
            estado.escribir(&mut e);
            return Ok(Salida::con(e));
        };
        if self.conexiones.get(&clave).and_then(|c| c.sesion).is_some() {
            return Err(fallo(ErrorUsuarios::YaHaySesion, String::from("esta conexión ya tiene una sesión")).into());
        }
        let u = self.base.usuario_por_numero(uid).ok_or_else(|| mal(format!("la cuenta «{}» ya no existe", nombre)))?;
        if u.bloqueado {
            return Err(fallo(ErrorUsuarios::CuentaBloqueada, format!("la cuenta «{}» está bloqueada", nombre)).into());
        }
        let ahora_s = ahora_ms().div_euclid(1000);
        if u.cuenta_vence != 0 && ahora_s >= u.cuenta_vence {
            return Err(fallo(ErrorUsuarios::CuentaVencida, format!("la cuenta «{}» venció", nombre)).into());
        }
        if u.contrasena_vence != 0 && ahora_s >= u.contrasena_vence {
            return Err(fallo(ErrorUsuarios::ContrasenaVencida, format!("la contraseña de «{}» venció: cámbiela primero", nombre)).into());
        }
        self.intentos.remove(&(nombre, origen));
        let (s, archivos) = self.abrir_sesion(uid)?;
        if let Some(c) = self.conexiones.get_mut(&clave) {
            c.sesion = Some(s.id);
        }
        estado.paso = PasoHuella::Entrado;
        estado.escribir(&mut e);
        self.info_sesion(&s, false).escribir(&mut e);
        Ok(Salida { cuerpo: e.en_bytes(), manijas: alloc::vec![archivos.en_manija()] })
    }

    fn listar_huellas(&mut self, clave: u64, l: &mut Lector<'_>) -> RS<Salida> {
        let s = self.sesion_de(clave)?;
        let (uid, _) = self.cuenta_de(&s, &cuenta_pedida(l)?)?;
        let r = self.deposito()?.de(uid);
        let mut e = Escritor::nuevo();
        e.booleano(r.is_some_and(|r| r.activa));
        let huellas = r.map(|r| r.huellas.as_slice()).unwrap_or_default();
        e.u32(huellas.len() as u32);
        for h in huellas {
            e.u32(h.id);
            e.texto(&h.nombre);
            e.booleano(h.sudo);
        }
        Ok(Salida::con(e))
    }

    /// Responde con un aviso, vacío si la huella salió también del lector.
    fn borrar_huella(&mut self, clave: u64, l: &mut Lector<'_>) -> RS<Salida> {
        let s = self.sesion_de(clave)?;
        let id = l.u32()?;
        let (uid, _) = self.cuenta_de(&s, &cuenta_pedida(l)?)?;
        self.lector_libre()?;
        let h = self.deposito()?.de(uid).and_then(|r| r.huellas.iter().find(|h| h.id == id)).cloned();
        let h = h.ok_or_else(|| fallo(ErrorUsuarios::NoExiste, format!("no hay una huella número {}", id)))?;
        self.modificar_huellas(|d| {
            let r = d.de_mut(uid);
            r.huellas.retain(|x| x.id != id);
            r.activa &= !r.huellas.is_empty();
        })?;
        let quitada = self.huellas.lectora.as_ref().map(|l| l.parte().and_then(|p| l.quitar(p, &h.datos)));
        let aviso = match quitada {
            Some(Ok(())) => String::new(),
            Some(Err(e)) => format!("se borró de la cuenta, pero quedó en el lector: {}", e),
            None => String::from("se borró de la cuenta; sin conexión con el lector no se pudo quitar de él"),
        };
        let mut e = Escritor::nuevo();
        e.texto(&aviso);
        Ok(Salida::con(e))
    }

    fn activar_huella(&mut self, clave: u64, l: &mut Lector<'_>) -> RS<Salida> {
        let s = self.sesion_de(clave)?;
        let activa = l.booleano()?;
        let contrasena = l.trozo()?;
        let origen = self.leer_origen(clave, l)?;
        if !s.dueno {
            self.autenticar(&s.nombre, contrasena, false, &origen)?;
        }
        if activa && self.deposito()?.de(s.uid).is_none_or(|r| r.huellas.is_empty()) {
            return Err(mal(String::from("primero hay que registrar una huella")));
        }
        self.modificar_huellas(|d| d.de_mut(s.uid).activa = activa)?;
        Ok(Salida::vacia())
    }

    pub(super) fn op_huella(&mut self, clave: u64, op: u32, l: &mut Lector<'_>) -> RS<Salida> {
        match op {
            operacion::HUELLA_INSCRIBIR => self.inscribir_huella(clave, l),
            operacion::HUELLA_ESTADO => self.estado_huella(clave),
            operacion::HUELLA_LISTAR => self.listar_huellas(clave, l),
            operacion::HUELLA_BORRAR => self.borrar_huella(clave, l),
            operacion::HUELLA_ACTIVAR => self.activar_huella(clave, l),
            operacion::HUELLA_ENTRAR => self.entrar_con_huella(clave, l),
            operacion::HUELLA_SUPER_SUDO => self.super_sudo_con_huella(clave, l),
            operacion::HUELLA_COMPROBAR => self.comprobar_huella(clave, l),
            _ => {
                self.olvidar_huella_de(clave);
                Ok(Salida::vacia())
            }
        }
    }
}
