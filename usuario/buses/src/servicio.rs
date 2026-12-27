//! El bucle del servicio: reparte lo que llega entre las familias y contesta a sus
//! clientes.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use administrador::{Cliente as Administrador, EntradaAparato};
use biblioteca as nv;
use controlador::catalogo::Cliente as Catalogo;
use controlador::familias::periferico::Clase;
use nv::energia::{self, Oyente, REANUDADO, SUSPENDIENDO};
use nv::interfaz::{Paquete, TipoObjeto, modo_espera, senales};
use nv::{Canal, Error, Puerto, Recurso, eprintln};

use crate::familias::{ANCHO, Entorno, Hospedada, Responder, crear_todas};
use crate::lineas::Lineas;
use crate::protocolo::{armar, operacion, partir, sin_marca};

/// Dice si una función PCI la maneja este mismo proceso.
pub type Vecino = Arc<dyn Fn(&EntradaAparato) -> bool + Send + Sync>;

const CLAVE_ENERGIA: u64 = 1;
const CONEXIONES: u64 = 1 << 16;
/// Las de la primera familia; cada una tiene `ANCHO`.
const PRIMERA_FAMILIA: u64 = ANCHO;

/// Las clases de periférico que una conexión limitada puede tocar.
type Limite = Option<Vec<Clase>>;

struct Conexion {
    clave: u64,
    canal: Canal,
    limite: Limite,
    /// Con ella se le quita a quien la recibió (`REVOCAR`).
    marca: Option<u32>,
}

struct Servicio {
    puerto: Puerto,
    energia: Option<Oyente>,
    conexiones: Vec<Conexion>,
    siguiente: u64,
    familias: Vec<(&'static str, u64, Box<dyn Hospedada>)>,
}

/// Corre el servicio en el hilo que lo llama. `administrador` es una conexión con el
/// administrador de aparatos; `recursos`, los de `RECURSOS` que haya. Solo vuelve si
/// no puede seguir.
pub fn servir(
    canal: Canal,
    administrador: Canal,
    catalogo: Arc<Catalogo>,
    mut recursos: Vec<(String, Recurso)>,
    vecino: Option<Vecino>,
) -> i64 {
    let puerto = match Puerto::crear() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("buses: PuertoCrear: {} ({:?})", e.nombre(), e);
            return -(e as i64);
        }
    };
    // El del anfitrión es del proceso entero, también de los módulos que carga.
    if let Some(i) = recursos.iter().position(|(n, _)| n == crate::RECURSO_ANFITRION) {
        biblioteca::anfitrion::guardar(recursos.swap_remove(i).1);
    }
    let administrador = Administrador::nuevo(administrador);
    let energia = oyente(&puerto);
    let mut entorno = Entorno {
        puerto: &puerto,
        base: PRIMERA_FAMILIA,
        administrador: &administrador,
        catalogo,
        lineas: Arc::new(Lineas::default()),
        recursos: &mut recursos,
        vecino,
    };
    let familias = crear_todas(&mut entorno, PRIMERA_FAMILIA);
    drop(entorno);
    if familias.is_empty() {
        eprintln!("buses: ninguna familia arrancó: el servicio termina");
        return -(Error::EstadoIncorrecto as i64);
    }
    let mut s = Servicio { puerto, energia, conexiones: Vec::new(), siguiente: CONEXIONES, familias };
    if let Err(e) = s.conectar(canal, None, None) {
        eprintln!("buses: no se pudo observar su canal: {} ({:?})", e.nombre(), e);
    }
    s.bucle()
}

/// El límite de una conexión nueva: el de quien la pide, recortado a las clases
/// que nombre `texto`.
fn limitar(de: &Limite, texto: &str) -> Result<Limite, Error> {
    if texto.trim().is_empty() {
        return Ok(de.clone());
    }
    let mut clases = Vec::new();
    for n in texto.split_whitespace() {
        let c = Clase::de_nombre(n).ok_or(Error::ArgumentoInvalido)?;
        if de.as_ref().is_none_or(|d| d.contains(&c)) {
            clases.push(c);
        }
    }
    Ok(Some(clases))
}

fn oyente(puerto: &Puerto) -> Option<Oyente> {
    let o = energia::oyente("buses").and_then(|o| {
        puerto.observar(o.evento(), CLAVE_ENERGIA, senales::SENALADO, modo_espera::NIVEL)?;
        Ok(o)
    });
    o.inspect_err(|e| eprintln!("buses: sin los eventos de energía: {} ({:?}); no sabrá cuándo dormir ni reanudar", e.nombre(), e)).ok()
}

impl Servicio {
    fn conectar(&mut self, canal: Canal, limite: Limite, marca: Option<u32>) -> Result<(), Error> {
        let clave = self.siguiente;
        self.puerto.observar(&canal, clave, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL)?;
        // Las conexiones no llegan a las claves de las familias.
        self.siguiente += 1;
        self.conexiones.push(Conexion { clave, canal, limite, marca });
        Ok(())
    }

    fn bucle(&mut self) -> i64 {
        loop {
            let plazo = self.familias.iter().map(|(_, _, f)| f.proximo_plazo()).min().unwrap_or(i64::MAX);
            match self.puerto.esperar_varios(64, plazo) {
                Ok(paquetes) => {
                    for p in &paquetes {
                        self.atender(p);
                    }
                }
                Err(Error::Interrumpido | Error::PlazoVencido) => {}
                Err(e) => {
                    eprintln!("buses: PuertoEsperar falló: {} ({:?}); el servicio termina", e.nombre(), e);
                    return -(e as i64);
                }
            }
            let ahora = nv::tiempo::monotonico();
            for (_, _, f) in &mut self.familias {
                if f.proximo_plazo() <= ahora {
                    f.vencer();
                }
            }
        }
    }

    fn atender(&mut self, p: &Paquete) {
        if p.clave == CLAVE_ENERGIA {
            return self.atender_energia();
        }
        if p.clave < PRIMERA_FAMILIA {
            return self.atender_conexion(p.clave);
        }
        if let Some((_, _, f)) = self.familias.iter_mut().find(|(_, base, _)| p.clave.checked_sub(*base).is_some_and(|n| n < ANCHO)) {
            f.atender(p);
        }
    }

    fn atender_energia(&mut self) {
        let Some(o) = &self.energia else { return };
        let mascara = o.leer();
        if mascara & SUSPENDIENDO != 0 {
            for (_, _, f) in self.familias.iter_mut().rev() {
                f.suspender();
            }
            o.confirmar();
        }
        if mascara & REANUDADO != 0 {
            let (mut retomados, mut fallidos) = (0u32, 0u32);
            for (_, _, f) in &mut self.familias {
                let r = f.reanudar();
                retomados = retomados.saturating_add(r.retomados);
                fallidos = fallidos.saturating_add(r.fallidos);
            }
            for _ in 0..retomados {
                o.anotar_reanudado(true, false);
            }
            for _ in 0..fallidos {
                o.anotar_reanudado(false, true);
            }
        }
    }

    fn atender_conexion(&mut self, clave: u64) {
        loop {
            // `REVOCAR` quita otras de la lista: su lugar se busca cada vez.
            let Some(i) = self.conexiones.iter().position(|c| c.clave == clave) else { return };
            let mut p = match self.conexiones[i].canal.leer_peticion() {
                Ok(p) => p,
                Err(Error::DebeEsperar) => return,
                Err(Error::FormatoInvalido | Error::Interrumpido) => continue,
                Err(e) => {
                    if e != Error::ParCerrado {
                        eprintln!("buses: no se pudo leer una petición: {} ({:?}); se cierra esa conexión", e.nombre(), e);
                    }
                    let _ = self.puerto.cancelar_espera(clave);
                    self.conexiones.remove(i);
                    return;
                }
            };
            let limitada = self.conexiones[i].limite.is_some();
            let marca = self.conexiones[i].marca;
            let resultado = match partir(&p.datos) {
                Some((operacion::ESTADO | operacion::ORDEN | operacion::CONECTAR_FAMILIA | operacion::ALMACEN | operacion::REVOCAR, _)) if limitada => {
                    Err(Error::SinDerechos)
                }
                // Lo que se da por un rato no guarda nada ni quita lo de otros.
                Some((operacion::ALMACEN | operacion::REVOCAR, _)) if marca.is_some() => Err(Error::SinDerechos),
                // Las huellas, solo por la primera conexión (la de `sistema`, que
                // se la da a `usuarios`): sus copias no la heredan.
                Some((operacion::CONECTAR_HUELLA, _)) if clave != CONEXIONES => Err(Error::SinDerechos),
                Some((operacion::CONECTAR_HUELLA, _)) => match p.manijas.pop() {
                    Some(m) if m.tipo == Some(TipoObjeto::Canal) => {
                        match self.familias.iter_mut().find(|(n, _, _)| *n == "plataforma") {
                            Some((_, _, f)) => {
                                f.conectar_con_huella(Canal::desde_manija(m.manija));
                                Ok(Some(String::new()))
                            }
                            None => Err(Error::NoEncontrado),
                        }
                    }
                    _ => Err(Error::TipoIncorrecto),
                },
                Some((operacion::ESTADO, _)) => Ok(Some(self.describir())),
                Some((operacion::ORDEN, linea)) => self.orden(i, p.id, linea).map(|()| None),
                // La de `entorno::llamar` sirve a quien une conexiones ya repartidas
                // (`inicio`).
                Some((operacion::CONECTAR | entorno::llamar::CONECTAR, texto)) => match p.manijas.pop() {
                    Some(m) if m.tipo == Some(TipoObjeto::Canal) => sin_marca(texto)
                        .and_then(|(clases, pedida)| {
                            let limite = limitar(&self.conexiones[i].limite, &clases)?;
                            self.conectar(Canal::desde_manija(m.manija), limite, marca.or(pedida))
                        })
                        .map(|()| Some(String::new())),
                    _ => Err(Error::TipoIncorrecto),
                },
                Some((que @ (operacion::CONECTAR_FAMILIA | operacion::ALMACEN), texto)) => match p.manijas.pop() {
                    Some(m) if m.tipo == Some(TipoObjeto::Canal) => self.a_familia(que, texto, marca, Canal::desde_manija(m.manija)),
                    _ => Err(Error::TipoIncorrecto),
                },
                Some((operacion::REVOCAR, texto)) => match texto.trim().parse() {
                    Ok(n) => {
                        self.revocar(n);
                        Ok(Some(String::new()))
                    }
                    Err(_) => Err(Error::ArgumentoInvalido),
                },
                Some((n @ (operacion::PERIFERICOS | operacion::ABRIR | operacion::SUSCRIBIR | operacion::CANCELAR), texto)) => {
                    let canal = match p.manijas.pop() {
                        Some(m) if m.tipo == Some(TipoObjeto::Canal) => Some(Canal::desde_manija(m.manija)),
                        _ => None,
                    };
                    self.de_familia(i, p.id, n, texto, canal).map(|()| None)
                }
                Some(_) => Err(Error::NoSoportado),
                None => Err(Error::FormatoInvalido),
            };
            let respuesta = match resultado {
                Ok(Some(texto)) => armar(0, &texto),
                Ok(None) => continue,
                Err(e) => armar(-(e as i64) as i32, ""),
            };
            // Si ya cerró, la próxima lectura lo dice. Puede haberse quitado a sí misma.
            if let Some(c) = self.conexiones.iter().find(|c| c.clave == clave) {
                let _ = c.canal.responder(p.id, &respuesta);
            }
        }
    }

    /// `CONECTAR_FAMILIA` o `ALMACEN`: el canal va a la familia que nombra el texto.
    fn a_familia(&mut self, que: u32, texto: &str, marca: Option<u32>, canal: Canal) -> Result<Option<String>, Error> {
        let (resto, pedida) = sin_marca(texto)?;
        let mut palabras = resto.split_whitespace();
        let nombre = palabras.next().unwrap_or_default();
        let limitada = palabras.any(|p| p == "limitada");
        let marca = marca.or(pedida);
        let (_, _, f) = self.familias.iter_mut().find(|(n, _, _)| *n == nombre).ok_or(Error::NoEncontrado)?;
        if que == operacion::ALMACEN {
            f.almacen(canal);
        } else if !limitada && marca.is_none() {
            f.conectar(canal);
        } else if !f.conectar_con(canal, limitada, marca) {
            return Err(Error::NoSoportado);
        }
        Ok(Some(String::new()))
    }

    fn revocar(&mut self, marca: u32) {
        let puerto = &self.puerto;
        self.conexiones.retain(|c| {
            let va = c.marca == Some(marca);
            if va {
                let _ = puerto.cancelar_espera(c.clave);
            }
            !va
        });
        for (_, _, f) in &mut self.familias {
            f.revocar(marca);
        }
    }

    /// Le pasa una orden a su familia, que contesta cuando la termine.
    fn orden(&mut self, conexion: usize, id: u32, linea: &str) -> Result<(), Error> {
        let canal = Canal::desde_manija(self.conexiones[conexion].canal.duplicar_igual()?);
        let responder = Responder { canal, id };
        let linea = linea.trim();
        let (nombre, resto) = linea.split_once(char::is_whitespace).unwrap_or((linea, ""));
        match self.familias.iter_mut().find(|(n, _, _)| *n == nombre) {
            Some((_, _, f)) => f.orden(resto.trim(), responder),
            None => {
                let nombres: Vec<&str> = self.familias.iter().map(|(n, _, _)| *n).collect();
                responder.dar(&format!("no hay una familia «{}»; están: {}", nombre, nombres.join(", ")));
            }
        }
        Ok(())
    }

    /// Una operación que atiende la familia que la reconozca.
    fn de_familia(&mut self, conexion: usize, id: u32, operacion: u32, texto: &str, canal: Option<Canal>) -> Result<(), Error> {
        let copia = Canal::desde_manija(self.conexiones[conexion].canal.duplicar_igual()?);
        let limite = self.conexiones[conexion].limite.clone();
        let mut queda = (canal, Responder { canal: copia, id });
        for (_, _, f) in &mut self.familias {
            match f.pedido(operacion, texto, queda.0, limite.as_deref(), queda.1) {
                Some(x) => queda = x,
                None => return Ok(()),
            }
        }
        queda.1.fallar(Error::NoSoportado, "ninguna familia atiende esa operación");
        Ok(())
    }

    fn describir(&self) -> String {
        let mut texto = String::new();
        for (nombre, _, f) in &self.familias {
            texto.push_str(&format!("== {}\n{}\n", nombre, f.describir()));
        }
        texto
    }
}
