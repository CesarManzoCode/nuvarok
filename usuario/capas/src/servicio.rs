//! El bucle del servicio: las conexiones, el protocolo de `disco` sobre los
//! nodos ofrecidos, el trabajo a ratos y la energía.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::mem::size_of;

use biblioteca as nv;
use disco::{InfoDisco, MAX_BYTES_DATOS, Peticion, Respuesta, SIN_PARTICION, bytes_de, fijar_texto, gpt, leer, opciones, operacion, tipo_disco};
use nv::canal::{ManijaRecibida, Peticion as PeticionCanal};
use nv::energia::{self, Oyente, REANUDADO, SUSPENDIENDO};
use nv::interfaz::{PLAZO_INFINITO, TipoObjeto, modo_espera, paquete, senales};
use nv::tiempo::{Duracion, Instante, plazo_en};
use nv::{Canal, Error, Memoria, Puerto, eprintln};

use crate::nodos::{Compartido, Tabla};

const CLAVE_ENERGIA: u64 = 1;
const PRIMERA_CLAVE: u64 = 16;
const PAGINA: u64 = 4096;
/// Bytes que se mueven de una vez entre un nodo y la memoria de un cliente.
const TANDA: usize = 64 * 1024;
/// Sin pedidos durante este tiempo, se hace un paso del trabajo pendiente.
const REPOSO: Duracion = Duracion::desde_ms(2);
/// Con pedidos sin parar, se hace un paso al menos cada tanto.
const CADA: Duracion = Duracion::desde_ms(50);

struct Conexion {
    clave: u64,
    canal: Canal,
    solo_lectura: bool,
}

pub struct Servicio {
    puerto: Puerto,
    energia: Option<Oyente>,
    conexiones: Vec<Conexion>,
    siguiente_clave: u64,
    pub tabla: Tabla,
    /// Los fallos recientes de cada nodo (`ERRORES`).
    errores: Vec<(u32, String)>,
    /// `APAGAR`: el bucle termina.
    pub terminar: bool,
}

impl Servicio {
    pub fn iniciar(canal: Canal) -> Result<Servicio, Error> {
        let puerto = Puerto::crear()?;
        let energia = match energia::oyente("capas") {
            Ok(o) => {
                puerto.observar(o.evento(), CLAVE_ENERGIA, senales::SENALADO, modo_espera::NIVEL)?;
                Some(o)
            }
            Err(e) => {
                eprintln!("capas: sin eventos de energía ({} {:?}): no vaciará antes de dormir", e.nombre(), e);
                None
            }
        };
        let mut s = Servicio {
            puerto,
            energia,
            conexiones: Vec::new(),
            siguiente_clave: PRIMERA_CLAVE,
            tabla: Tabla::default(),
            errores: Vec::new(),
            terminar: false,
        };
        s.agregar_conexion(canal, false)?;
        Ok(s)
    }

    fn agregar_conexion(&mut self, canal: Canal, solo_lectura: bool) -> Result<(), Error> {
        let clave = self.siguiente_clave;
        self.puerto.observar(&canal, clave, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL)?;
        self.siguiente_clave += 1;
        self.conexiones.push(Conexion { clave, canal, solo_lectura });
        Ok(())
    }

    pub fn atender(&mut self) -> i64 {
        let mut ultimo_paso = Instante::ahora();
        while !self.terminar && !self.conexiones.is_empty() {
            self.tabla.nodos.values_mut().for_each(|n| n.capa.revisar());
            let pendiente = self.hay_trabajo();
            let plazo = if pendiente { plazo_en(REPOSO) } else { PLAZO_INFINITO };
            match self.puerto.esperar_varios(64, plazo) {
                Ok(paquetes) => {
                    for p in paquetes {
                        if p.tipo != paquete::SENAL {
                            continue;
                        }
                        if p.clave == CLAVE_ENERGIA {
                            self.atender_energia();
                        } else {
                            self.atender_conexion(p.clave);
                        }
                    }
                    if pendiente && ultimo_paso.mas(CADA).vencido() {
                        self.paso();
                        ultimo_paso = Instante::ahora();
                    }
                }
                Err(Error::PlazoVencido) => {
                    self.paso();
                    ultimo_paso = Instante::ahora();
                }
                Err(Error::Interrumpido) => {}
                Err(e) => {
                    eprintln!("capas: PuertoEsperar falló: {} ({:?})", e.nombre(), e);
                    self.cerrar_todo_y_decir();
                    return -(e as i64);
                }
            }
        }
        self.cerrar_todo_y_decir();
        0
    }

    fn cerrar_todo_y_decir(&mut self) {
        if let Err(f) = self.cerrar_todo() {
            eprintln!("capas: al cerrar: {}", f.texto);
        }
    }

    pub fn anotar(&mut self, nodo: u32, texto: String) {
        eprintln!("capas: nodo {}: {}", nodo, texto);
        if self.errores.len() >= 64 {
            self.errores.remove(0);
        }
        self.errores.push((nodo, texto));
    }

    fn hay_trabajo(&self) -> bool {
        self.tabla.nodos.values().any(|n| n.capa.hay_trabajo())
    }

    /// Un paso de cada trabajo pendiente. Lo que falla se deja de intentar y
    /// queda dicho.
    fn paso(&mut self) {
        let ids: Vec<u32> = self.tabla.nodos.iter().filter(|(_, n)| n.capa.hay_trabajo()).map(|(k, _)| *k).collect();
        for id in ids {
            let Some(n) = self.tabla.nodos.get_mut(&id) else { continue };
            if let Err(texto) = n.capa.paso() {
                self.anotar(id, texto);
            }
        }
    }

    fn atender_energia(&mut self) {
        let mascara = match &self.energia {
            Some(o) => o.leer(),
            None => return,
        };
        if mascara & SUSPENDIENDO != 0 {
            if let Err(f) = self.sincronizar() {
                eprintln!("capas: antes de dormir: {}", f.texto);
            }
            if let Some(o) = &self.energia {
                o.confirmar();
            }
        }
        if mascara & REANUDADO != 0 {
            // Las capas no tienen aparatos propios: de retomarlos se ocupan `disco` y `usb`.
            if let Some(o) = &self.energia {
                o.anotar_reanudado(false, false);
            }
        }
    }

    fn atender_conexion(&mut self, clave: u64) {
        loop {
            let Some(posicion) = self.conexiones.iter().position(|c| c.clave == clave) else { return };
            let peticion = match self.conexiones[posicion].canal.leer_peticion() {
                Ok(p) => p,
                Err(Error::DebeEsperar) => return,
                Err(Error::FormatoInvalido) => continue,
                Err(e) => {
                    if e != Error::ParCerrado {
                        eprintln!("capas: no se pudo leer una petición: {} ({:?})", e.nombre(), e);
                    }
                    let c = self.conexiones.remove(posicion);
                    let _ = self.puerto.cancelar_espera(c.clave);
                    return;
                }
            };
            self.atender_peticion(posicion, peticion);
            if self.terminar {
                return;
            }
        }
    }

    pub fn responder(&self, posicion: usize, id: u32, respuesta: &Respuesta, cuerpo: &[u8]) {
        let mut bytes = Vec::with_capacity(size_of::<Respuesta>() + cuerpo.len());
        bytes.extend_from_slice(bytes_de(respuesta));
        bytes.extend_from_slice(cuerpo);
        if let Err(e) = self.conexiones[posicion].canal.responder(id, &bytes) {
            eprintln!("capas: no se pudo responder: {} ({:?})", e.nombre(), e);
        }
    }

    fn atender_peticion(&mut self, posicion: usize, mut p: PeticionCanal) {
        let id = p.id;
        let mut primero = [0u8; 4];
        if let Some(b) = p.datos.get(..4) {
            primero.copy_from_slice(b);
        }
        if u32::from_le_bytes(primero) >= capas::operacion::PRIMERA {
            let solo_lectura = self.conexiones[posicion].solo_lectura;
            let resultado = self.propia(solo_lectura, &p.datos, p.manijas);
            // La petición puede traer claves.
            cripto::borrar(&mut p.datos);
            match resultado {
                Ok(cuerpo) => self.responder(posicion, id, &Respuesta::default(), &cuerpo),
                Err(f) => {
                    let r = Respuesta { estado: -(f.error as i32), ..Respuesta::default() };
                    self.responder(posicion, id, &r, f.texto.as_bytes());
                }
            }
            return;
        }
        let resultado = self.de_disco(posicion, id, &p.datos, p.manijas);
        if let Err(e) = resultado {
            let r = Respuesta { estado: -(e as i32), ..Respuesta::default() };
            self.responder(posicion, id, &r, &[]);
        }
    }

    // --- El protocolo de `disco` ------------------------------------------------------------

    fn de_disco(&mut self, posicion: usize, id: u32, datos: &[u8], manijas: Vec<ManijaRecibida>) -> Result<(), Error> {
        let c = leer::<Peticion>(datos)?;
        let cuerpo = &datos[size_of::<Peticion>()..];
        let solo_lectura = self.conexiones[posicion].solo_lectura;
        match c.operacion {
            operacion::LISTAR => {
                let lista: Vec<InfoDisco> = self.ofrecidos().into_iter().filter_map(|n| self.info(n).ok()).collect();
                let mut salida = Vec::new();
                for d in &lista {
                    salida.extend_from_slice(bytes_de(d));
                }
                let r = Respuesta { total: lista.len() as u32, cantidad: lista.len() as u32, ..Respuesta::default() };
                self.responder(posicion, id, &r, &salida);
            }
            operacion::IDENTIFICAR => {
                let mut salida = Vec::from(bytes_de(&self.info(c.disco)?));
                salida.resize(size_of::<InfoDisco>() + disco::ata::LARGO_IDENTIFICAR, 0);
                self.responder(posicion, id, &Respuesta { total: 1, cantidad: 1, ..Respuesta::default() }, &salida);
            }
            operacion::PARTICIONES => {
                let t = self.tabla_de(c.disco)?;
                let mut salida = Vec::from(bytes_de(&t.info));
                for p in &t.particiones {
                    salida.extend_from_slice(bytes_de(p));
                }
                let n = t.particiones.len() as u32;
                self.responder(posicion, id, &Respuesta { total: n, cantidad: n, ..Respuesta::default() }, &salida);
            }
            operacion::LEER => {
                let largo = c.largo as usize;
                if largo > MAX_BYTES_DATOS {
                    return Err(Error::ArgumentoInvalido);
                }
                let (a, lba, _) = self.rango(&c, largo as u64)?;
                let mut salida = vec![0u8; largo];
                let r = a.borrow_mut().leer(lba, &mut salida);
                self.ver_fallo(c.disco, "leer", lba, r)?;
                self.responder(posicion, id, &Respuesta { valor: largo as u64, ..Respuesta::default() }, &salida);
            }
            operacion::ESCRIBIR => {
                if solo_lectura {
                    return Err(Error::SinDerechos);
                }
                if cuerpo.len() != c.largo as usize || cuerpo.len() > MAX_BYTES_DATOS {
                    return Err(Error::ArgumentoInvalido);
                }
                let (a, lba, _) = self.rango(&c, cuerpo.len() as u64)?;
                let mut r = a.borrow_mut().escribir(lba, cuerpo);
                if r.is_ok() && c.opciones & opciones::FUA != 0 {
                    r = a.borrow_mut().vaciar();
                }
                self.ver_fallo(c.disco, "escribir", lba, r)?;
                self.responder(posicion, id, &Respuesta { valor: cuerpo.len() as u64, ..Respuesta::default() }, &[]);
            }
            operacion::VACIAR => {
                if solo_lectura {
                    return Err(Error::SinDerechos);
                }
                let r = self.ofrecido(c.disco)?.borrow_mut().vaciar();
                self.ver_fallo(c.disco, "vaciar", 0, r)?;
                self.responder(posicion, id, &Respuesta::default(), &[]);
            }
            operacion::LEER_MEMORIA | operacion::ESCRIBIR_MEMORIA => {
                let escribir = c.operacion == operacion::ESCRIBIR_MEMORIA;
                if escribir && solo_lectura {
                    return Err(Error::SinDerechos);
                }
                self.por_memoria(&c, manijas, escribir)?;
                self.responder(posicion, id, &Respuesta { valor: u64::from(c.largo), ..Respuesta::default() }, &[]);
            }
            operacion::CONECTAR => {
                let m = manijas.into_iter().next().ok_or(Error::ArgumentoInvalido)?;
                if m.tipo != Some(TipoObjeto::Canal) {
                    return Err(Error::TipoIncorrecto);
                }
                let pide = c.opciones & opciones::SOLO_LECTURA != 0;
                if solo_lectura && !pide {
                    return Err(Error::SinDerechos);
                }
                self.agregar_conexion(Canal::desde_manija(m.manija), pide)?;
                self.responder(posicion, id, &Respuesta::default(), &[]);
            }
            operacion::ERRORES => {
                let mut texto = String::new();
                for (_, t) in self.errores.iter().filter(|(n, _)| *n == c.disco) {
                    texto.push_str(t);
                    texto.push('\n');
                }
                let largo = texto.len().min(MAX_BYTES_DATOS);
                self.responder(posicion, id, &Respuesta::default(), &texto.as_bytes()[..largo]);
            }
            operacion::ENERGIA => {
                let informe = self.energia.as_ref().map_or_else(Default::default, |o| o.informe());
                self.responder(posicion, id, &Respuesta::default(), &informe.a_bytes());
            }
            _ => return Err(Error::NoSoportado),
        }
        Ok(())
    }

    /// Los nodos que son aparatos y no tienen nada encima.
    fn ofrecidos(&self) -> Vec<u32> {
        self.tabla
            .nodos
            .iter()
            .filter(|(k, n)| n.capa.aparato().is_some() && self.tabla.encima(**k).is_empty())
            .map(|(k, _)| *k)
            .collect()
    }

    /// El aparato de un nodo ofrecido: con algo encima es `Ocupado`.
    fn ofrecido(&self, nodo: u32) -> Result<Compartido, Error> {
        let a = self.tabla.nodo(nodo)?.capa.aparato().ok_or(Error::NoSoportado)?;
        if !self.tabla.encima(nodo).is_empty() {
            return Err(Error::Ocupado);
        }
        Ok(a)
    }

    fn info(&self, nodo: u32) -> Result<InfoDisco, Error> {
        let a = self.ofrecido(nodo)?;
        let a = a.borrow();
        let n = self.tabla.nodo(nodo)?;
        let mut i = InfoDisco {
            sectores: a.cantidad_bloques(),
            indice: nodo,
            tipo: tipo_disco::ATA,
            tamano_sector: a.tamano_bloque() as u32,
            tamano_fisico: a.tamano_bloque() as u32,
            profundidad: 1,
            ..InfoDisco::default()
        };
        fijar_texto(&mut i.modelo, capas::clase::nombre(n.clase));
        fijar_texto(&mut i.serie, &n.nombre);
        fijar_texto(&mut i.firmware, "capas");
        Ok(i)
    }

    fn tabla_de(&mut self, nodo: u32) -> Result<gpt::Tabla, Error> {
        let a = self.ofrecido(nodo)?;
        let (tam, total) = {
            let a = a.borrow();
            (a.tamano_bloque(), a.cantidad_bloques())
        };
        let r = gpt::leer_tabla(tam as u32, total, &mut |lba, n| {
            let mut v = vec![0u8; n as usize * tam];
            a.borrow_mut().leer(lba, &mut v).map(|()| v)
        });
        r.map_err(|e| {
            self.anotar(nodo, alloc::format!("leer la tabla de particiones: {:?}", e));
            Error::Hardware
        })
    }

    /// El aparato y el primer bloque de un pedido de `largo` bytes, comprobado
    /// contra el nodo o su partición.
    fn rango(&mut self, c: &Peticion, largo: u64) -> Result<(Compartido, u64, u64), Error> {
        let a = self.ofrecido(c.disco)?;
        let (tam, total) = {
            let a = a.borrow();
            (a.tamano_bloque() as u64, a.cantidad_bloques())
        };
        if largo == 0 || largo % tam != 0 {
            return Err(Error::ArgumentoInvalido);
        }
        let (inicio, cantidad) = if c.particion == SIN_PARTICION {
            (0, total)
        } else {
            let t = self.tabla_de(c.disco)?;
            let p = t.particiones.iter().find(|p| p.indice == c.particion).ok_or(Error::NoEncontrado)?;
            if p.ultimo_lba < p.primer_lba || p.ultimo_lba >= total {
                return Err(Error::FormatoInvalido);
            }
            (p.primer_lba, p.sectores())
        };
        match c.lba.checked_add(largo / tam) {
            Some(fin) if fin <= cantidad => Ok((a, inicio + c.lba, largo / tam)),
            _ => Err(Error::FueraDeRango),
        }
    }

    fn ver_fallo(&mut self, nodo: u32, que: &str, lba: u64, r: Result<(), comun::bloques::ErrorBloques>) -> Result<(), Error> {
        use comun::bloques::ErrorBloques;
        r.map_err(|e| {
            let causa = self.tabla.nodo(nodo).ok().and_then(|n| n.capa.ultimo_fallo()).unwrap_or_default();
            self.anotar(nodo, alloc::format!("{} en el bloque {}: {:?} {}", que, lba, e, causa));
            match e {
                ErrorBloques::SoloLectura => Error::SinDerechos,
                ErrorBloques::FueraDeRango { .. } => Error::FueraDeRango,
                ErrorBloques::LargoInvalido { .. } => Error::ArgumentoInvalido,
                ErrorBloques::Aparato(_) => Error::Hardware,
                ErrorBloques::Pendiente => Error::DebeEsperar,
            }
        })
    }

    fn por_memoria(&mut self, c: &Peticion, manijas: Vec<ManijaRecibida>, escribir: bool) -> Result<(), Error> {
        let m = manijas.into_iter().next().ok_or(Error::ArgumentoInvalido)?;
        if m.tipo != Some(TipoObjeto::Memoria) {
            return Err(Error::TipoIncorrecto);
        }
        let memoria = Memoria::desde_manija(m.manija);
        let largo = u64::from(c.largo);
        if c.desplazamiento % PAGINA != 0 {
            return Err(Error::ArgumentoInvalido);
        }
        if c.desplazamiento.checked_add(largo).is_none_or(|fin| fin > memoria.tamano().unwrap_or(0)) {
            return Err(Error::FueraDeRango);
        }
        let (a, mut lba, _) = self.rango(c, largo)?;
        let tam = a.borrow().tamano_bloque();
        let tanda = (TANDA / tam).max(1) * tam;
        let mut bufer = vec![0u8; tanda.min(largo as usize)];
        let mut hecho = 0u64;
        while hecho < largo {
            let n = ((largo - hecho) as usize).min(bufer.len());
            let trozo = &mut bufer[..n];
            let r = if escribir {
                memoria.leer(c.desplazamiento + hecho, trozo)?;
                a.borrow_mut().escribir(lba, trozo)
            } else {
                a.borrow_mut().leer(lba, trozo)
            };
            self.ver_fallo(c.disco, if escribir { "escribir" } else { "leer" }, lba, r)?;
            if !escribir {
                memoria.escribir(c.desplazamiento + hecho, trozo)?;
            }
            hecho += n as u64;
            lba += (n / tam) as u64;
        }
        if escribir && c.opciones & opciones::FUA != 0 {
            let r = a.borrow_mut().vaciar();
            self.ver_fallo(c.disco, "vaciar", lba, r)?;
        }
        Ok(())
    }
}
