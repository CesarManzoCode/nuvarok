//! Los aparatos que no son funciones PCI: los de ACPI, que se leen del núcleo,
//! y los que publican los servicios de otros buses (ver `administrador::publicado`).

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use administrador::publicado::{
    ABRIR, BIT_PUBLICADO, CabeceraPublicar, MAX_IDENTIDAD, MensajeApertura, bytes_info, codigo_bus, ruta_corta,
};
use administrador::{
    EntradaAparato, EventoAparato, PUBLICADO, Peticion, Respuesta, bytes_de, estado, fijar_texto, leer, operacion, texto,
};
use biblioteca as nv;
use nv::acpi::recursos::{Recurso as RecursoAcpi, recursos};
use nv::acpi::{AparatoAcpi, InfoAparatoAcpi, tiene};
use nv::canal::ManijaRecibida;
use nv::interfaz::{SIN_PADRE, evento_aparato, modo_espera, senales, valor_acpi};
use nv::{Canal, Error, Manija, ParEventos, Recurso};
use paquete_controladores::regla::{Bus, Identidad};

use crate::Servicio;

/// Aparatos publicados como mucho.
const MAX_PUBLICADOS: usize = 4096;
/// Bytes del nombre que se reservan para su número.
const LARGO_PREFIJO: usize = 11;
/// Un `_STA` con alguno de estos: presente o, si no, al menos funciona.
const STA_UTIL: u32 = 0x09;
/// Bytes de un `_CRS` que caben en una respuesta.
const MAX_PLANTILLA: usize = 15 * 1024;

enum Origen {
    /// Lo que dijo de él el núcleo.
    Acpi(Box<InfoAparatoAcpi>),
    /// El canal de quien maneja su bus, la clave con que se vigila y el dueño
    /// (raíz de la conexión) que lo publicó.
    Proveedor { canal: Canal, clave: u64, dueno: u64 },
}

struct Otro {
    entrada: EntradaAparato,
    identidad: Identidad,
    origen: Origen,
    /// Si está entregado: la clave con que se vigila su testigo, y el testigo.
    entregado: Option<(u64, ParEventos)>,
}

pub struct NoPci {
    acpi: Option<Recurso>,
    lista: Vec<Otro>,
    siguiente: u32,
    /// Ruta y nombre de todos los que hubo: el que vuelve recupera el suyo.
    nombres: Vec<(String, String)>,
    /// Los que describen una función PCI, con su dirección.
    acompanantes: Vec<(u32, Box<InfoAparatoAcpi>)>,
}

/// `true` si un `_CRS` dice que el aparato cuelga de un bus.
fn cuelga_de_un_bus(plantilla: &[u8]) -> bool {
    recursos(plantilla).filter_map(Result::ok).any(|r| matches!(r, RecursoAcpi::Serie { .. }))
}

impl NoPci {
    pub fn nuevo(acpi: Option<Recurso>) -> NoPci {
        NoPci { acpi, lista: Vec::new(), siguiente: 1, nombres: Vec::new(), acompanantes: Vec::new() }
    }

    pub fn cantidad(&self) -> usize {
        self.lista.len()
    }

    pub fn entradas(&self) -> impl Iterator<Item = &EntradaAparato> {
        self.lista.iter().map(|o| &o.entrada)
    }

    /// Por nombre o ruta.
    pub fn buscar(&self, pedido: &str) -> Option<usize> {
        self.lista.iter().position(|o| o.entrada.nombre() == pedido || o.entrada.ruta() == pedido)
    }

    fn con_direccion(&self, direccion: u32) -> Result<usize, Error> {
        self.lista.iter().position(|o| o.entrada.direccion == direccion).ok_or(Error::NoEncontrado)
    }

    fn nueva_direccion(&mut self) -> Result<u32, Error> {
        if self.siguiente >= BIT_PUBLICADO - 1 {
            return Err(Error::SinRecursos);
        }
        let d = BIT_PUBLICADO | self.siguiente;
        self.siguiente += 1;
        Ok(d)
    }

    /// Ruta y nombre de todos los que hubo.
    pub fn nombres(&self) -> &[(String, String)] {
        &self.nombres
    }

    /// El nombre del que está en `ruta`: el que ya tuvo, o el primer número que
    /// no usó ninguno, tampoco una función PCI (`de_pci`): se piden por nombre en
    /// la misma lista.
    fn nombrar(&mut self, ruta: &str, prefijo: &str, de_pci: &[(String, String)]) -> String {
        if let Some((_, nombre)) = self.nombres.iter().find(|(r, _)| r == ruta) {
            return nombre.clone();
        }
        let mut corte = prefijo.len().min(LARGO_PREFIJO);
        while !prefijo.is_char_boundary(corte) {
            corte -= 1;
        }
        let prefijo = if corte == 0 { "aparato" } else { &prefijo[..corte] };
        let mut numero = 0u32;
        let nombre = loop {
            let nombre = format!("{}{}", prefijo, numero);
            if !self.nombres.iter().chain(de_pci).any(|(_, n)| *n == nombre) {
                break nombre;
            }
            numero += 1;
        };
        self.nombres.push((String::from(ruta), nombre.clone()));
        nombre
    }

    /// Lee los aparatos de ACPI que alguien puede manejar: los que tienen
    /// identificador, funcionan, no son la descripción de una función PCI (esos
    /// se toman como PCI) y no los atiende el núcleo. `nombres_pci`: los ya dados.
    pub fn enumerar_acpi(&mut self, pci: &[EntradaAparato], nombres_pci: &[(String, String)]) -> Result<(), Error> {
        let Some(recurso) = &self.acpi else { return Ok(()) };
        let infos = AparatoAcpi::enumerar(recurso)?;
        // La dirección con que quedó cada uno, para sus hijos.
        let mut direcciones: Vec<u32> = Vec::with_capacity(infos.len());
        for info in &infos {
            let padre = direcciones.get(info.padre as usize).copied().unwrap_or(SIN_PADRE);
            if info.tiene & tiene::PCI != 0 {
                let funcion = info.funcion_pci as u32;
                if info.tiene & tiene::DEL_NUCLEO == 0 && !self.acompanantes.iter().any(|(f, _)| *f == funcion) {
                    self.acompanantes.push((funcion, Box::new(*info)));
                }
                direcciones.push(if pci.iter().any(|e| e.direccion == funcion && !e.desconocido()) { funcion } else { padre });
                continue;
            }
            let ids: Vec<&str> =
                core::iter::once(info.hid()).chain(info.compatibles()).filter(|t| !t.is_empty()).collect();
            if ids.is_empty() || info.estado & STA_UTIL == 0 || info.tiene & tiene::DEL_NUCLEO != 0 {
                // Sus hijos cuelgan de quien cuelga él.
                direcciones.push(padre);
                continue;
            }
            let direccion = self.nueva_direccion()?;
            direcciones.push(direccion);
            let ruta = ruta_corta(&format!("acpi:{}", info.ruta()));
            let nombre = self.nombrar(&ruta, "acpi", nombres_pci);
            let mut e = EntradaAparato { direccion, padre, bus: codigo_bus::ACPI, ..EntradaAparato::default() };
            fijar_texto(&mut e.nombre, &nombre);
            fijar_texto(&mut e.ruta, &ruta);
            let identidad = Identidad::acpi(&ids);
            self.lista.push(Otro { entrada: e, identidad, origen: Origen::Acpi(Box::new(*info)), entregado: None });
        }
        Ok(())
    }

    /// El `_CRS` de uno, sin tomarlo.
    fn plantilla(&mut self, direccion: u32) -> Result<Vec<u8>, Error> {
        let i = self.con_direccion(direccion)?;
        let recurso = self.acpi.as_ref().ok_or(Error::NoSoportado)?;
        let Origen::Acpi(info) = &self.lista[i].origen else { return Err(Error::NoSoportado) };
        if info.tiene & tiene::CRS == 0 {
            return Ok(Vec::new());
        }
        let valor = recurso.acpi_evaluar(&format!("{}._CRS", info.ruta()), None)?;
        // Un búfer serializado: tipo, largo y bytes.
        let palabra = |d: usize| valor.get(d..d + 4).and_then(|b| b.first_chunk::<4>()).map(|b| u32::from_le_bytes(*b));
        if palabra(0) != Some(valor_acpi::BUFER) {
            return Err(Error::FormatoInvalido);
        }
        let largo = palabra(4).ok_or(Error::FormatoInvalido)? as usize;
        let bytes = valor.get(8..).and_then(|b| b.get(..largo)).ok_or(Error::FormatoInvalido)?.to_vec();
        if cuelga_de_un_bus(&bytes) {
            self.lista[i].entrada.estado |= estado::EN_BUS;
        }
        Ok(bytes)
    }
}

/// Lo que se le contesta a quien pide uno: los bytes tras la respuesta y las manijas.
type Entrega = (Vec<u8>, Vec<Manija>);

impl Servicio {
    fn repartir_otro(&mut self, evento: u32, aparato: EntradaAparato) {
        let aviso = EventoAparato { generacion: self.generacion, evento, aparato, ..EventoAparato::default() };
        self.repartir(&aviso);
    }

    fn nueva_clave(&mut self) -> u64 {
        let clave = self.siguiente_clave;
        self.siguiente_clave += 1;
        clave
    }

    /// Un proveedor que murió o un aparato que soltaron. `false` si la clave no
    /// es de ninguno.
    pub(crate) fn senal_de_otros(&mut self, clave: u64) -> bool {
        if let Some(i) = self.otros.lista.iter().position(|o| o.entregado.as_ref().is_some_and(|(c, _)| *c == clave)) {
            let _ = self.puerto.cancelar_espera(clave);
            let o = &mut self.otros.lista[i];
            o.entregado = None;
            o.entrada.estado &= !estado::ENTREGADO;
            let entrada = o.entrada;
            self.repartir_otro(evento_aparato::SOLTADO, entrada);
            return true;
        }
        let suyo = |o: &Otro| matches!(&o.origen, Origen::Proveedor { clave: c, .. } if *c == clave);
        if let Some(i) = self.otros.lista.iter().position(suyo) {
            self.quitar_otro(i);
            return true;
        }
        false
    }

    /// Saca de la lista uno publicado y lo avisa.
    fn quitar_otro(&mut self, i: usize) {
        let o = self.otros.lista.remove(i);
        if let Origen::Proveedor { clave, .. } = &o.origen {
            let _ = self.puerto.cancelar_espera(*clave);
        }
        if let Some((clave, _)) = &o.entregado {
            let _ = self.puerto.cancelar_espera(*clave);
        }
        let mut entrada = o.entrada;
        entrada.estado = entrada.estado & !estado::ENTREGADO | estado::RETIRADO;
        self.repartir_otro(evento_aparato::RETIRADO, entrada);
    }

    pub(crate) fn publicar(
        &mut self,
        posicion: usize,
        id: u32,
        cabecera: &Peticion,
        datos: &[u8],
        manijas: Vec<ManijaRecibida>,
    ) -> Result<(), Error> {
        let canal = Self::canal_recibido(manijas)?;
        let resto = datos.get(size_of::<Peticion>()..).ok_or(Error::FormatoInvalido)?;
        let c = leer::<CabeceraPublicar>(resto)?;
        let largo = c.largo_identidad as usize;
        if largo > MAX_IDENTIDAD {
            return Err(Error::FueraDeRango);
        }
        let identidad = resto
            .get(size_of::<CabeceraPublicar>()..)
            .and_then(|b| b.get(..largo))
            .and_then(Identidad::leer)
            .ok_or(Error::FormatoInvalido)?;
        let bus = u8::try_from(c.bus).ok().filter(|b| (codigo_bus::USB..=codigo_bus::BLUETOOTH).contains(b));
        let bus = bus.filter(|_| identidad.bus != Bus::Pci).ok_or(Error::ArgumentoInvalido)?;
        let ruta = texto(&cabecera.nombre);
        if ruta.is_empty() || ruta.starts_with("pci") || ruta.starts_with("acpi:") {
            // Esas las pone este servicio.
            return Err(Error::ArgumentoInvalido);
        }
        if self.otros.buscar(ruta).is_some() {
            return Err(Error::YaExiste);
        }
        if self.otros.lista.len() >= MAX_PUBLICADOS {
            return Err(Error::SinRecursos);
        }
        let hay_padre = self.lista.iter().chain(self.otros.entradas()).any(|e| e.direccion == c.padre);
        let direccion = self.otros.nueva_direccion()?;
        let clave = self.nueva_clave();
        self.puerto.observar(&canal, clave, senales::PAR_CERRADO, modo_espera::UNA_VEZ)?;
        let nombre = self.otros.nombrar(ruta, texto(&c.nombre), &self.conocidos);
        let mut entrada =
            EntradaAparato { direccion, padre: if hay_padre { c.padre } else { SIN_PADRE }, bus, ..EntradaAparato::default() };
        fijar_texto(&mut entrada.nombre, &nombre);
        fijar_texto(&mut entrada.ruta, ruta);
        let dueno = self.conexiones[posicion].dueno;
        self.otros.lista.push(Otro { entrada, identidad, origen: Origen::Proveedor { canal, clave, dueno }, entregado: None });
        // Primero la respuesta: quien publica sabe el identificador antes de que
        // alguien, avisado, le pida el aparato.
        let r = Respuesta { cantidad: direccion, ..self.respuesta() };
        let enviado = self.conexiones[posicion].canal.responder(id, bytes_de(&r));
        self.repartir_otro(PUBLICADO, entrada);
        // Un error aquí es que quien publicó ya no está: su canal lo dirá.
        let _ = enviado;
        Ok(())
    }

    pub(crate) fn retirar(&mut self, posicion: usize, id: u32, cual: u32) -> Result<(), Error> {
        let i = self.otros.con_direccion(cual)?;
        let pide = self.conexiones[posicion].dueno;
        if !matches!(&self.otros.lista[i].origen, Origen::Proveedor { dueno, .. } if *dueno == pide) {
            return Err(Error::SinDerechos);
        }
        self.quitar_otro(i);
        self.conexiones[posicion].canal.responder(id, bytes_de(&self.respuesta()))
    }

    fn responder_con(&self, posicion: usize, id: u32, cuerpo: &[u8]) -> Result<(), Error> {
        let mut bytes = bytes_de(&self.respuesta()).to_vec();
        bytes.extend_from_slice(cuerpo);
        self.conexiones[posicion].canal.responder(id, &bytes)
    }

    pub(crate) fn identidad(&self, posicion: usize, id: u32, cual: u32) -> Result<(), Error> {
        let i = self.otros.con_direccion(cual)?;
        self.responder_con(posicion, id, &self.otros.lista[i].identidad.a_bytes())
    }

    pub(crate) fn plantilla(&mut self, posicion: usize, id: u32, cual: u32) -> Result<(), Error> {
        let bytes = self.otros.plantilla(cual)?;
        if bytes.len() > MAX_PLANTILLA {
            return Err(Error::FueraDeRango);
        }
        self.responder_con(posicion, id, &bytes)
    }

    /// El aparato ACPI de una función PCI, para quien la tiene.
    pub(crate) fn acompanante(&self, posicion: usize, id: u32, funcion: u32) -> Result<(), Error> {
        let suya = self.lista.iter().position(|e| e.direccion == funcion && !e.desconocido()).ok_or(Error::NoEncontrado)?;
        if self.duenos.get(suya) != Some(&self.conexiones[posicion].dueno) {
            return Err(Error::SinDerechos);
        }
        let (_, info) = self.otros.acompanantes.iter().find(|(f, _)| *f == funcion).ok_or(Error::NoEncontrado)?;
        let recurso = self.otros.acpi.as_ref().ok_or(Error::NoEncontrado)?;
        let (entrega, info) = AparatoAcpi::abrir(recurso, info)?.en_entrega();
        let mut bytes = bytes_de(&self.respuesta()).to_vec();
        bytes.extend_from_slice(bytes_info(&info));
        self.conexiones[posicion].canal.responder_con_manijas(id, &bytes, vec![entrega.en_manija()]).map_err(|e| e.error)
    }

    /// Entrega uno que no es PCI.
    pub(crate) fn obtener_otro(&mut self, posicion: usize, id: u32, cabecera: &Peticion) -> Result<(), Error> {
        let i = self.otros.buscar(texto(&cabecera.nombre)).ok_or(Error::NoEncontrado)?;
        if self.otros.lista[i].entrada.bus == codigo_bus::GPIO {
            // Compartido: cada línea tiene su dueño, no el controlador.
            let (_, testigo) = ParEventos::crear()?;
            let (_, manijas) = self.entrega_de(i, testigo, false)?;
            let bytes = bytes_de(&self.respuesta()).to_vec();
            return self.conexiones[posicion].canal.responder_con_manijas(id, &bytes, manijas).map_err(|e| e.error);
        }
        if self.otros.lista[i].entregado.is_some() {
            return Err(Error::Ocupado);
        }
        let (nuestro, suyo) = ParEventos::crear()?;
        let clave = self.nueva_clave();
        self.puerto.observar(&nuestro, clave, senales::PAR_CERRADO, modo_espera::UNA_VEZ)?;
        let entrega = self.entrega_de(i, suyo, cabecera.operacion == operacion::OBTENER_DE_BUS);
        let (cuerpo, manijas) = match entrega {
            Ok(x) => x,
            Err(e) => {
                let _ = self.puerto.cancelar_espera(clave);
                return Err(e);
            }
        };
        let mut bytes = bytes_de(&self.respuesta()).to_vec();
        bytes.extend_from_slice(&cuerpo);
        if let Err(envio) = self.conexiones[posicion].canal.responder_con_manijas(id, &bytes, manijas) {
            // Al soltar las manijas vuelve a quedar libre: el proveedor ve su
            // canal cerrado y el núcleo recupera el de ACPI.
            let _ = self.puerto.cancelar_espera(clave);
            drop(envio.manijas);
            return Err(envio.error);
        }
        let o = &mut self.otros.lista[i];
        o.entregado = Some((clave, nuestro));
        o.entrada.estado |= estado::ENTREGADO;
        let entrada = o.entrada;
        self.repartir_otro(evento_aparato::ENTREGADO, entrada);
        Ok(())
    }

    fn entrega_de(&mut self, i: usize, testigo: ParEventos, de_bus: bool) -> Result<Entrega, Error> {
        let direccion = self.otros.lista[i].entrada.direccion;
        match &self.otros.lista[i].origen {
            Origen::Acpi(info) => {
                let recurso = self.otros.acpi.as_ref().ok_or(Error::NoSoportado)?;
                if !de_bus && self.otros.lista[i].entrada.en_bus() {
                    return Err(Error::DebeEsperar);
                }
                let aparato = AparatoAcpi::abrir(recurso, info)?;
                if !de_bus && cuelga_de_un_bus(&aparato.recursos()?) {
                    self.otros.lista[i].entrada.estado |= estado::EN_BUS;
                    return Err(Error::DebeEsperar);
                }
                let (entrega, info) = aparato.en_entrega();
                Ok((bytes_info(&info).to_vec(), vec![entrega.en_manija(), testigo.en_manija()]))
            }
            Origen::Proveedor { canal, .. } => {
                let (del_cliente, del_proveedor) = Canal::crear()?;
                let mensaje = MensajeApertura { operacion: ABRIR, id: direccion };
                match canal.escribir_moviendo(bytes_de(&mensaje), vec![del_proveedor.en_manija(), testigo.en_manija()]) {
                    Ok(()) => Ok((Vec::new(), vec![del_cliente.en_manija()])),
                    // Si murió, la señal de su canal lo retira.
                    Err(e) if e.error == Error::ParCerrado => Err(Error::NoEncontrado),
                    Err(e) if e.error == Error::DebeEsperar => Err(Error::Ocupado),
                    Err(e) => Err(e.error),
                }
            }
        }
    }
}
