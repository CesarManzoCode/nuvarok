//! Servicio administrador de aparatos (modo usuario).
//!
//! Lo arranca `inicio` con `biblioteca::lanzar`, con dos manijas en su
//! mensaje inicial: el recurso `Aparatos` (`papel::RECURSO`) y el canal del
//! servicio (`papel::CANAL`, nombre `aparatos`). Recorre el árbol de aparatos
//! del núcleo, le da a cada uno su ruta y su nombre estables (ver la
//! biblioteca del crate), se suscribe a los avisos de aparatos del núcleo y
//! lleva la lista al día, avisa a sus suscriptores y entrega aparatos a quien
//! los pida por una conexión con el servicio.
//!
//! Con el recurso `Acpi` (`papel::RECURSO`, nombre `acpi`), además pone en la
//! lista los aparatos que solo describe ACPI. Y los servicios de otros buses
//! publican por su conexión lo que cuelga de ellos (`no_pci`).
//!
//! # Lo que decide este servicio (política de modo usuario)
//! - Entrega los aparatos de almacenamiento a quien los pide: el servicio
//!   `disco`, por una conexión con este servicio.
//! - Las funciones de un mismo grupo de aislamiento van a un mismo dueño: el
//!   núcleo ve al servicio como dueño de todo lo que obtiene, así que la
//!   regla del grupo (DMA entre ellas sin pasar por la IOMMU) la cumple aquí.
//!   El dueño de una conexión es su raíz: una conexión abierta con `CONECTAR`
//!   es su propia raíz; una abierta con `CONECTAR_MISMO_DUENO` comparte la de
//!   quien la abrió (así corren varios manejadores en un `anfitrion`).
//! - No obtiene ni toca ningún aparato por su cuenta: solo cuando se lo piden.
//!
//! El servicio no escribe en la consola salvo para mostrar un fallo.

#![no_std]
#![no_main]

extern crate alloc;

mod no_pci;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::mem::size_of;

use administrador::{
    EntradaAparato, EventoAparato, LARGO_RUTA, MAX_ENTRADAS_RESPUESTA, NOMBRE_CANAL, Peticion, RESINCRONIZADO,
    Respuesta, bytes_de, estado, fijar_texto, leer, nombres_al_dia, operacion, rutas, texto,
};
use biblioteca as nv;
use nv::canal::Peticion as PeticionCanal;
use nv::interfaz::{
    InfoAparato, PLAZO_INFINITO, Paquete, TipoObjeto, evento_aparato, modo_espera, paquete, papel, senales,
};
use nv::{Aparato, Canal, Error, Inicio, Manija, Puerto, Recurso, eprintln};

use no_pci::NoPci;

nv::programa!(principal);

/// Clave de los avisos del núcleo en el puerto.
const CLAVE_NUCLEO: u64 = 1;
/// Las conexiones usan claves desde aquí.
const PRIMERA_CLAVE_CONEXION: u64 = 16;
/// Lugar en el canal de un suscriptor con avisos pendientes: solo despierta.
const CLAVE_SALIDA: u64 = 1 << 30;

/// Una conexión con un cliente.
struct Conexion {
    clave: u64,
    canal: Canal,
    /// Quién cuenta como dueño de lo que esta conexión obtiene: la clave de
    /// la conexión raíz de la que viene. Una conexión abierta con `CONECTAR`
    /// es su propia raíz (`dueno == clave`); una abierta con
    /// `CONECTAR_MISMO_DUENO` hereda la raíz de la que la abrió.
    dueno: u64,
}

struct Servicio {
    recurso: Recurso,
    puerto: Puerto,
    /// Aparatos del registro del núcleo y, al final, los desconocidos.
    lista: Vec<EntradaAparato>,
    /// Dueño (raíz de la conexión, ver `Conexion::dueno`) que pidió cada
    /// aparato, 0 si ninguno.
    duenos: Vec<u64>,
    conexiones: Vec<Conexion>,
    suscriptores: Vec<nv::canal::Buzon>,
    /// Generación del último aviso del núcleo aplicado.
    generacion: u64,
    siguiente_clave: u64,
    desconocidos: u32,
    /// (ruta, nombre) de todo lo que hubo desde el arranque: un nombre no cambia
    /// ni pasa a otro aparato, y quien vuelve a su lugar recupera el suyo.
    conocidos: Vec<(String, String)>,
    /// Los que no son funciones PCI.
    otros: NoPci,
}

fn principal(mut inicio: Inicio) -> i64 {
    let acpi = match inicio.tomar_papel(papel::RECURSO, Some("acpi")) {
        Some(m) if m.tipo == Some(TipoObjeto::Recurso) => Some(Recurso::desde_manija(m.manija)),
        _ => None,
    };
    let recurso = match inicio.tomar_papel(papel::RECURSO, None) {
        Some(m) if m.tipo == Some(TipoObjeto::Recurso) => Recurso::desde_manija(m.manija),
        _ => {
            eprintln!("administrador: el mensaje inicial no trae el recurso de aparatos (papel::RECURSO)");
            return -(Error::NoEncontrado as i64);
        }
    };
    let canal = match inicio.tomar_papel(papel::CANAL, Some(NOMBRE_CANAL)) {
        Some(m) if m.tipo == Some(TipoObjeto::Canal) => Canal::desde_manija(m.manija),
        _ => {
            eprintln!("administrador: el mensaje inicial no trae el canal «{}» (papel::CANAL)", NOMBRE_CANAL);
            return -(Error::NoEncontrado as i64);
        }
    };
    match Servicio::iniciar(recurso, acpi, canal) {
        Ok(mut servicio) => servicio.atender(),
        Err((que, e)) => {
            eprintln!("administrador: {}: {} ({:?})", que, e.nombre(), e);
            -(e as i64)
        }
    }
}

impl Servicio {
    fn iniciar(recurso: Recurso, acpi: Option<Recurso>, canal: Canal) -> Result<Servicio, (&'static str, Error)> {
        let puerto = Puerto::crear().map_err(|e| ("PuertoCrear", e))?;
        // Primero la suscripción y después la lista: lo que cambie entre medio
        // llega como aviso.
        let generacion = Aparato::suscribir_eventos(&recurso, &puerto, CLAVE_NUCLEO).map_err(|e| ("AparatoEventos", e))?;
        let mut servicio = Servicio {
            recurso,
            puerto,
            lista: Vec::new(),
            duenos: Vec::new(),
            conexiones: Vec::new(),
            suscriptores: Vec::new(),
            generacion,
            siguiente_clave: PRIMERA_CLAVE_CONEXION,
            desconocidos: 0,
            conocidos: Vec::new(),
            otros: NoPci::nuevo(acpi),
        };
        servicio.leer_lista().map_err(|e| ("AparatoEnumerar", e))?;
        // Sin ellos el servicio sirve igual para todo lo demás.
        if let Err(e) = servicio.otros.enumerar_acpi(&servicio.lista, &servicio.conocidos) {
            eprintln!("administrador: no se pudieron leer los aparatos de ACPI: {} ({:?})", e.nombre(), e);
        }
        servicio.agregar_conexion(canal, None).map_err(|e| ("ObjetoEsperarAsincrono", e))?;
        Ok(servicio)
    }

    /// Lee la lista del núcleo y le pone rutas y nombres. Conserva los nombres
    /// ya dados, los dueños por dirección y los aparatos desconocidos.
    fn leer_lista(&mut self) -> Result<(), Error> {
        let mut infos: Vec<InfoAparato> = Vec::new();
        let mut indice = 0u32;
        loop {
            match Aparato::enumerar(&self.recurso, indice) {
                Ok(info) => infos.push(info),
                Err(Error::NoEncontrado) => break,
                Err(e) => return Err(e),
            }
            indice += 1;
        }
        let rutas = rutas(&infos);
        // Los nombres son de toda la lista: tampoco se repite uno publicado.
        let dados: Vec<(String, String)> = self.conocidos.iter().chain(self.otros.nombres()).cloned().collect();
        let nombres = nombres_al_dia(&infos, &rutas, &dados);
        for par in rutas.iter().cloned().zip(nombres.iter().cloned()) {
            if !self.conocidos.contains(&par) {
                self.conocidos.push(par);
            }
        }
        let mut lista = Vec::with_capacity(infos.len());
        let mut duenos = Vec::with_capacity(infos.len());
        for (k, info) in infos.iter().enumerate() {
            let mut e = EntradaAparato {
                direccion: info.direccion,
                padre: info.padre,
                fabricante: info.fabricante,
                aparato: info.aparato,
                clase: info.clase,
                subclase: info.subclase,
                interfaz: info.interfaz,
                estado: 0,
                grupo: info.grupo,
                subsistema_fabricante: info.subsistema_fabricante,
                subsistema: info.subsistema,
                revision: info.revision,
                aislado: u8::from(info.iommu != 0),
                ..EntradaAparato::default()
            };
            if info.entregado != 0 {
                e.estado |= estado::ENTREGADO;
            }
            if info.retirado != 0 {
                e.estado |= estado::RETIRADO;
            }
            fijar_texto(&mut e.nombre, &nombres[k]);
            fijar_texto(&mut e.ruta, &rutas[k]);
            let anterior = self.buscar_direccion(info.direccion, false);
            let dueno = match anterior {
                Some(i) if info.entregado != 0 => {
                    e.proceso = self.lista[i].proceso;
                    self.duenos[i]
                }
                _ => 0,
            };
            lista.push(e);
            duenos.push(dueno);
        }
        for (i, e) in self.lista.iter().enumerate() {
            // Uno desconocido que el núcleo pudo registrar ya está arriba.
            if e.desconocido() && !infos.iter().any(|x| x.direccion == e.direccion) {
                lista.push(*e);
                duenos.push(self.duenos.get(i).copied().unwrap_or(0));
            }
        }
        self.lista = lista;
        self.duenos = duenos;
        Ok(())
    }

    fn buscar_direccion(&self, direccion: u32, desconocido: bool) -> Option<usize> {
        self.lista.iter().position(|e| e.direccion == direccion && e.desconocido() == desconocido)
    }

    /// Agrega una conexión. Con `dueno` `None` es su propia raíz; con
    /// `Some(raiz)` comparte dueño con esa raíz.
    fn agregar_conexion(&mut self, canal: Canal, dueno: Option<u64>) -> Result<(), Error> {
        let clave = self.siguiente_clave;
        self.puerto.observar(&canal, clave, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL)?;
        self.siguiente_clave += 1;
        self.conexiones.push(Conexion { clave, canal, dueno: dueno.unwrap_or(clave) });
        Ok(())
    }

    /// El bucle del servicio. No vuelve salvo que el puerto falle.
    fn atender(&mut self) -> i64 {
        loop {
            nv::canal::vaciar_buzones(&self.puerto, CLAVE_SALIDA, self.suscriptores.iter_mut());
            let paquetes = match self.puerto.esperar_varios(64, PLAZO_INFINITO) {
                Ok(p) => p,
                Err(Error::Interrumpido) => continue,
                Err(e) => {
                    eprintln!("administrador: PuertoEsperar falló: {} ({:?}); el servicio termina", e.nombre(), e);
                    return -(e as i64);
                }
            };
            for p in paquetes {
                match p.tipo {
                    paquete::APARATO if p.clave == CLAVE_NUCLEO => self.aviso_del_nucleo(&p),
                    paquete::SENAL => {
                        if !self.senal_de_otros(p.clave) {
                            self.atender_conexion(p.clave);
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    // --- Avisos del núcleo --------------------------------------------------------------

    fn aviso_del_nucleo(&mut self, p: &Paquete) {
        let evento = p.datos[0] as u32;
        let direccion = (p.datos[0] >> 32) as u32;
        let generacion = p.datos[1];
        let ids = p.datos[2] as u32;
        let detalle = (p.datos[2] >> 32) as u32;
        let proceso = p.datos[3];
        if generacion <= self.generacion {
            // Ya reflejado por una lectura completa.
            return;
        }
        if generacion != self.generacion + 1 {
            // Se perdieron avisos: la lista se vuelve a leer entera.
            if let Err(e) = self.leer_lista() {
                eprintln!("administrador: no se pudo volver a leer la lista tras perder avisos: {} ({:?})", e.nombre(), e);
            }
            let resumen = EventoAparato { generacion: 0, evento: RESINCRONIZADO, ..EventoAparato::default() };
            self.repartir(&resumen);
        }
        self.generacion = generacion;
        let indice = self.aplicar(evento, direccion, ids, proceso);
        let aparato = match indice.and_then(|i| self.lista.get(i)) {
            Some(e) => *e,
            None => {
                let mut e = EntradaAparato { direccion, fabricante: ids as u16, aparato: (ids >> 16) as u16, ..EntradaAparato::default() };
                fijar_texto(&mut e.ruta, &ruta_sin_registro(direccion));
                e
            }
        };
        // Lo que salió del registro del núcleo ya no vuelve: sale de la lista.
        let sale = evento == evento_aparato::DESCONOCIDO_RETIRADO || (evento == evento_aparato::RETIRADO && detalle & 1 != 0);
        if sale && let Some(i) = indice {
            self.lista.remove(i);
            self.duenos.remove(i);
        }
        // Una salida corre los índices del núcleo: si otra lectura estaba a la
        // mitad, pudo saltarse un aparato. Leer después de cada salida lo repone.
        if sale
            && evento == evento_aparato::RETIRADO
            && let Err(e) = self.leer_lista()
        {
            eprintln!("administrador: no se pudo leer la lista tras retirarse {:#x}: {} ({:?})", direccion, e.nombre(), e);
        }
        let aviso = EventoAparato { generacion, evento, detalle, aparato, ..EventoAparato::default() };
        self.repartir(&aviso);
    }

    /// Aplica un aviso a la lista; devuelve el índice del aparato afectado.
    fn aplicar(&mut self, evento: u32, direccion: u32, ids: u32, proceso: u64) -> Option<usize> {
        match evento {
            evento_aparato::RETIRADO => {
                let i = self.buscar_direccion(direccion, false)?;
                let e = &self.lista[i];
                if u32::from(e.fabricante) | (u32::from(e.aparato) << 16) != ids {
                    // La lista ya se leyó con el aparato que ocupó su lugar.
                    return None;
                }
                self.lista[i].estado |= estado::RETIRADO;
                Some(i)
            }
            evento_aparato::REGRESO => {
                let i = self.buscar_direccion(direccion, false)?;
                self.lista[i].estado &= !estado::RETIRADO;
                Some(i)
            }
            evento_aparato::ENTREGADO => {
                let i = self.buscar_direccion(direccion, false)?;
                self.lista[i].estado |= estado::ENTREGADO;
                self.lista[i].proceso = proceso;
                Some(i)
            }
            evento_aparato::SOLTADO => {
                let i = self.buscar_direccion(direccion, false)?;
                self.lista[i].estado &= !estado::ENTREGADO;
                self.lista[i].proceso = 0;
                self.duenos[i] = 0;
                Some(i)
            }
            evento_aparato::RANURA | evento_aparato::PEDIDO_EXPULSION | evento_aparato::EXPULSION_CANCELADA => {
                self.buscar_direccion(direccion, false)
            }
            evento_aparato::NUEVO => {
                let esta = |s: &Servicio| {
                    s.buscar_direccion(direccion, false).filter(|&i| {
                        let e = &s.lista[i];
                        !e.retirado() && u32::from(e.fabricante) | (u32::from(e.aparato) << 16) == ids
                    })
                };
                // Una tarjeta avisa cada una de sus funciones: la primera
                // lectura ya las trae todas.
                if esta(self).is_none()
                    && let Err(e) = self.leer_lista()
                {
                    eprintln!("administrador: no se pudo leer la lista con el aparato nuevo {:#x}: {} ({:?})", direccion, e.nombre(), e);
                }
                esta(self)
            }
            evento_aparato::DESCONOCIDO => {
                if let Some(i) = self.buscar_direccion(direccion, true) {
                    self.lista[i].fabricante = ids as u16;
                    self.lista[i].aparato = (ids >> 16) as u16;
                    return Some(i);
                }
                let mut e = EntradaAparato {
                    direccion,
                    fabricante: ids as u16,
                    aparato: (ids >> 16) as u16,
                    estado: estado::DESCONOCIDO,
                    ..EntradaAparato::default()
                };
                // Donde estaba una función del registro, la misma ruta; si no,
                // la ruta por bus (el puente de la ranura no dice su bus).
                let ruta = match self.buscar_direccion(direccion, false) {
                    Some(k) => String::from(self.lista[k].ruta()),
                    None => ruta_sin_registro(direccion),
                };
                fijar_texto(&mut e.ruta, &ruta);
                fijar_texto(&mut e.nombre, &format!("desconocido{}", self.desconocidos));
                self.desconocidos += 1;
                self.lista.push(e);
                self.duenos.push(0);
                Some(self.lista.len() - 1)
            }
            evento_aparato::DESCONOCIDO_RETIRADO => self.buscar_direccion(direccion, true),
            // Cualquier otro aviso de una función que no está en la lista es de
            // una que el núcleo acaba de registrar: la lista se vuelve a leer y
            // los suscriptores reciben el aviso con el aparato ya completo.
            _ => {
                if self.buscar_direccion(direccion, false).is_none() {
                    if let Err(e) = self.leer_lista() {
                        eprintln!("administrador: no se pudo leer la lista tras el aviso {} de {:#x}: {} ({:?})", evento, direccion, e.nombre(), e);
                    }
                    // Si estaba como desconocida, dejó de serlo.
                    if self.buscar_direccion(direccion, false).is_some()
                        && let Some(i) = self.buscar_direccion(direccion, true)
                    {
                        self.lista.remove(i);
                        self.duenos.remove(i);
                    }
                }
                self.buscar_direccion(direccion, false)
            }
        }
    }

    /// Manda un aviso a cada suscriptor; a quien va lento se le guarda. El que
    /// cerró, o no lee en absoluto, deja de estar suscrito.
    fn repartir(&mut self, aviso: &EventoAparato) {
        self.suscriptores.retain_mut(|c| c.enviar(bytes_de(aviso)).is_ok());
    }

    // --- Conexiones ---------------------------------------------------------------------

    fn atender_conexion(&mut self, clave: u64) {
        let Some(posicion) = self.conexiones.iter().position(|c| c.clave == clave) else { return };
        loop {
            let peticion = match self.conexiones[posicion].canal.leer_peticion() {
                Ok(p) => p,
                Err(Error::DebeEsperar) => return,
                Err(Error::FormatoInvalido) => continue,
                Err(Error::ParCerrado) => {
                    let conexion = self.conexiones.remove(posicion);
                    let _ = self.puerto.cancelar_espera(conexion.clave);
                    return;
                }
                Err(e) => {
                    eprintln!("administrador: no se pudo leer una petición: {} ({:?})", e.nombre(), e);
                    return;
                }
            };
            self.atender_peticion(posicion, peticion);
        }
    }

    fn atender_peticion(&mut self, posicion: usize, p: PeticionCanal) {
        let id = p.id;
        let dueno = self.conexiones[posicion].dueno;
        let cabecera = match leer::<Peticion>(&p.datos) {
            Ok(c) => c,
            Err(e) => {
                self.responder_error(posicion, id, e);
                return;
            }
        };
        let resultado = match cabecera.operacion {
            operacion::LISTAR => self.listar(posicion, id, cabecera.desde),
            operacion::SUSCRIBIR => self.suscribir(posicion, id, p.manijas),
            operacion::CONECTAR => self.conectar(posicion, id, p.manijas, false),
            operacion::CONECTAR_MISMO_DUENO => self.conectar(posicion, id, p.manijas, true),
            operacion::OBTENER | operacion::OBTENER_DE_BUS if self.otros.buscar(texto(&cabecera.nombre)).is_some() => {
                self.obtener_otro(posicion, id, &cabecera)
            }
            operacion::OBTENER => self.obtener(posicion, id, dueno, &cabecera.nombre),
            operacion::PUBLICAR => self.publicar(posicion, id, &cabecera, &p.datos, p.manijas),
            operacion::RETIRAR => self.retirar(posicion, id, cabecera.desde),
            operacion::IDENTIDAD => self.identidad(posicion, id, cabecera.desde),
            operacion::PLANTILLA => self.plantilla(posicion, id, cabecera.desde),
            operacion::ACOMPANANTE => self.acompanante(posicion, id, cabecera.desde),
            _ => Err(Error::NoSoportado),
        };
        if let Err(e) = resultado {
            self.responder_error(posicion, id, e);
        }
    }

    fn respuesta(&self) -> Respuesta {
        Respuesta { generacion: self.generacion, ..Respuesta::default() }
    }

    fn responder_error(&self, posicion: usize, id: u32, error: Error) {
        let r = Respuesta { estado: -(error as i32), ..self.respuesta() };
        let _ = self.conexiones[posicion].canal.responder(id, bytes_de(&r));
    }

    fn listar(&self, posicion: usize, id: u32, desde: u32) -> Result<(), Error> {
        let total = self.lista.len() + self.otros.cantidad();
        let entradas = self.lista.iter().chain(self.otros.entradas());
        let parte: Vec<&EntradaAparato> = entradas.skip(desde as usize).take(MAX_ENTRADAS_RESPUESTA).collect();
        let r = Respuesta { total: total as u32, cantidad: parte.len() as u32, ..self.respuesta() };
        let mut bytes = Vec::with_capacity(size_of::<Respuesta>() + parte.len() * size_of::<EntradaAparato>());
        bytes.extend_from_slice(bytes_de(&r));
        for e in parte {
            bytes.extend_from_slice(bytes_de(e));
        }
        self.conexiones[posicion].canal.responder(id, &bytes)
    }

    fn canal_recibido(manijas: Vec<nv::canal::ManijaRecibida>) -> Result<Canal, Error> {
        let recibida = manijas.into_iter().next().ok_or(Error::ArgumentoInvalido)?;
        if recibida.tipo != Some(TipoObjeto::Canal) {
            return Err(Error::TipoIncorrecto);
        }
        Ok(Canal::desde_manija(recibida.manija))
    }

    fn suscribir(&mut self, posicion: usize, id: u32, manijas: Vec<nv::canal::ManijaRecibida>) -> Result<(), Error> {
        let canal = Self::canal_recibido(manijas)?;
        self.suscriptores.push(nv::canal::Buzon::nuevo(canal));
        self.conexiones[posicion].canal.responder(id, bytes_de(&self.respuesta()))
    }

    /// `CONECTAR` y `CONECTAR_MISMO_DUENO`: con `mismo_dueno`, la conexión
    /// nueva cuenta como la misma dueña que la que la pidió.
    fn conectar(&mut self, posicion: usize, id: u32, manijas: Vec<nv::canal::ManijaRecibida>, mismo_dueno: bool) -> Result<(), Error> {
        let canal = Self::canal_recibido(manijas)?;
        let dueno = mismo_dueno.then(|| self.conexiones[posicion].dueno);
        self.agregar_conexion(canal, dueno)?;
        self.conexiones[posicion].canal.responder(id, bytes_de(&self.respuesta()))
    }

    fn obtener(&mut self, posicion: usize, id: u32, dueno_pide: u64, nombre: &[u8; LARGO_RUTA]) -> Result<(), Error> {
        let pedido = texto(nombre);
        let i = self
            .lista
            .iter()
            .position(|e| !e.desconocido() && (e.nombre() == pedido || e.ruta() == pedido))
            .ok_or(Error::NoEncontrado)?;
        let e = self.lista[i];
        if e.retirado() {
            return Err(Error::NoEncontrado);
        }
        // El grupo de aislamiento tiene un solo dueño: las conexiones que
        // comparten dueño (`CONECTAR_MISMO_DUENO`) pueden tener cada una
        // funciones del mismo grupo; una conexión de otro dueño, no.
        let ajeno = self.lista.iter().zip(&self.duenos).any(|(otro, &dueno)| {
            e.grupo != 0 && otro.grupo == e.grupo && dueno != 0 && dueno != dueno_pide
        });
        if ajeno {
            return Err(Error::Ocupado);
        }
        let aparato = Aparato::obtener(&self.recurso, e.direccion)?;
        self.duenos[i] = dueno_pide;
        let manija: Manija = aparato.en_manija();
        match self.conexiones[posicion].canal.responder_con_manijas(id, bytes_de(&self.respuesta()), alloc::vec![manija]) {
            Ok(()) => Ok(()),
            Err(envio) => {
                // La manija volvió: al soltarla el núcleo la suelta y avisa.
                self.duenos[i] = 0;
                drop(envio.manijas);
                Err(envio.error)
            }
        }
    }
}

/// Ruta de una función que no está en el registro: por número de bus.
fn ruta_sin_registro(direccion: u32) -> String {
    format!(
        "pci{:04x}/bus{:02x}/{:02x}.{}",
        direccion >> 16,
        (direccion >> 8) & 0xff,
        (direccion >> 3) & 0x1f,
        direccion & 7
    )
}
