//! El cliente del servicio `bluetooth`.

use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use bluetooth_pila::datos::{Direccion, Lector};
use bluetooth_pila::seguridad::{Capacidad, Respuesta};
use nv::canal::Adjunto;
use nv::tiempo::{Duracion, plazo_en};
use nv::{Canal, Error};

use crate::protocolo::{self, Aparato, Aviso, Escritor, Estado, operacion};

#[derive(Debug)]
pub struct Fallo {
    pub texto: String,
    pub error: Error,
}

impl From<Error> for Fallo {
    fn from(error: Error) -> Fallo {
        Fallo { texto: String::from(error.nombre()), error }
    }
}

fn formato() -> Fallo {
    Fallo { texto: String::from("el servicio bluetooth contestó algo que no se entiende"), error: Error::FormatoInvalido }
}

pub type R<T> = Result<T, Fallo>;

/// Los avisos de una suscripción.
#[derive(Debug)]
pub struct Avisos(pub Canal);

impl Avisos {
    /// Sin esperar: `None` si no hay nada.
    pub fn leer(&self) -> R<Option<Aviso>> {
        match self.0.leer() {
            Ok(m) => Aviso::leer(&mut Lector::nuevo(&m.datos)).map(Some).ok_or_else(formato),
            Err(Error::DebeEsperar) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
}

#[derive(Debug)]
pub struct Cliente {
    canal: Canal,
    pub espera: Duracion,
}

impl Cliente {
    pub fn nuevo(canal: Canal) -> Cliente {
        Cliente { canal, espera: Duracion::desde_s(10) }
    }

    /// El canal, para entregarlo a otro programa.
    pub fn en_canal(self) -> Canal {
        self.canal
    }

    fn llamar(&self, operacion: u32, datos: Escritor, adjunto: Option<&Canal>) -> R<Vec<u8>> {
        let mut pedido = operacion.to_le_bytes().to_vec();
        pedido.extend_from_slice(&datos.0);
        let plazo = plazo_en(self.espera);
        let m = match adjunto {
            Some(c) => self.canal.llamar_con_manijas(&pedido, &[Adjunto::igual(c.manija())], plazo)?,
            None => self.canal.llamar(&pedido, plazo)?,
        };
        let mut l = Lector::nuevo(&m.datos);
        match l.u32().ok_or_else(formato)? {
            0 => Ok(l.resto().to_vec()),
            _ => {
                let texto = protocolo::texto(&mut l).ok_or_else(formato)?;
                Err(Fallo { texto, error: Error::EstadoIncorrecto })
            }
        }
    }

    fn simple(&self, operacion: u32, datos: Escritor) -> R<()> {
        self.llamar(operacion, datos, None).map(drop)
    }

    fn con_si(&self, operacion: u32, si: bool) -> R<()> {
        let mut e = Escritor::default();
        e.u8(u8::from(si));
        self.simple(operacion, e)
    }

    fn con_direccion(&self, operacion: u32, d: Direccion) -> R<()> {
        let mut e = Escritor::default();
        e.direccion(d);
        self.simple(operacion, e)
    }

    /// Otra conexión con el servicio.
    pub fn conectar_otro(&self) -> R<Cliente> {
        let (nuestro, suyo) = Canal::crear()?;
        self.llamar(operacion::CONECTAR, Escritor::default(), Some(&suyo))?;
        Ok(Cliente::nuevo(nuestro))
    }

    pub fn estado(&self) -> R<Estado> {
        let r = self.llamar(operacion::ESTADO, Escritor::default(), None)?;
        Estado::leer(&mut Lector::nuevo(&r)).ok_or_else(formato)
    }

    /// Apagar suelta el chip.
    pub fn encender(&self, si: bool) -> R<()> {
        self.con_si(operacion::ENCENDER, si)
    }

    /// Visible y abierto a que otros se emparejen.
    pub fn visible(&self, si: bool) -> R<()> {
        self.con_si(operacion::VISIBLE, si)
    }

    pub fn nombrar(&self, nombre: &str) -> R<()> {
        let mut e = Escritor::default();
        e.texto(nombre);
        self.simple(operacion::NOMBRE, e)
    }

    pub fn buscar(&self, si: bool) -> R<()> {
        self.con_si(operacion::BUSCAR, si)
    }

    /// Los emparejados y los encontrados.
    pub fn aparatos(&self) -> R<Vec<Aparato>> {
        let mut lista = Vec::new();
        loop {
            let mut e = Escritor::default();
            e.u32(lista.len() as u32);
            let r = self.llamar(operacion::APARATOS, e, None)?;
            let mut l = Lector::nuevo(&r);
            let total = l.u32().ok_or_else(formato)? as usize;
            let antes = lista.len();
            while !l.vacio() {
                lista.push(Aparato::leer(&mut l).ok_or_else(formato)?);
            }
            if lista.len() >= total || lista.len() == antes {
                return Ok(lista);
            }
        }
    }

    pub fn emparejar(&self, d: Direccion) -> R<()> {
        self.con_direccion(operacion::EMPAREJAR, d)
    }

    pub fn responder(&self, d: Direccion, r: &Respuesta) -> R<()> {
        let mut e = Escritor::default();
        e.direccion(d);
        match r {
            Respuesta::Si => e.u8(1),
            Respuesta::No => e.u8(2),
            Respuesta::Clave(n) => e.u8(3).u32(*n),
            Respuesta::Pin(p) => e.u8(4).bytes(p),
        };
        self.simple(operacion::RESPONDER, e)
    }

    /// Un aparato de confianza se conecta solo cuando aparece.
    pub fn confiar(&self, d: Direccion, si: bool) -> R<()> {
        let mut e = Escritor::default();
        e.direccion(d).u8(u8::from(si));
        self.simple(operacion::CONFIAR, e)
    }

    pub fn conectar(&self, d: Direccion) -> R<()> {
        self.con_direccion(operacion::CONECTAR_APARATO, d)
    }

    pub fn desconectar(&self, d: Direccion) -> R<()> {
        self.con_direccion(operacion::DESCONECTAR, d)
    }

    pub fn olvidar(&self, d: Direccion) -> R<()> {
        self.con_direccion(operacion::OLVIDAR, d)
    }

    /// `capacidad` es con qué puede preguntar quien se suscribe.
    pub fn suscribir(&self, capacidad: Capacidad) -> R<Avisos> {
        let (nuestro, suyo) = Canal::crear()?;
        let mut e = Escritor::default();
        e.u8(capacidad as u8);
        self.llamar(operacion::SUSCRIBIR, e, Some(&suyo))?;
        Ok(Avisos(nuestro))
    }

    /// Le da al servicio una conexión con `sonido`.
    pub fn sonido(&self, sonido: &Canal) -> R<()> {
        self.llamar(operacion::SONIDO, Escritor::default(), Some(sonido)).map(drop)
    }

    /// Le da la conexión con `red` por la que ofrecer interfaces.
    pub fn red(&self, red: &Canal) -> R<()> {
        self.llamar(operacion::RED, Escritor::default(), Some(red)).map(drop)
    }

    /// Los avisos sin contestar preguntas: para mostrar el estado.
    pub fn observar(&self) -> R<Avisos> {
        let (nuestro, suyo) = Canal::crear()?;
        self.llamar(operacion::OBSERVAR, Escritor::default(), Some(&suyo))?;
        Ok(Avisos(nuestro))
    }

    /// Le da al servicio una conexión con `archivos` para sus vínculos.
    pub fn almacen(&self, archivos: &Canal) -> R<()> {
        self.llamar(operacion::ALMACEN, Escritor::default(), Some(archivos)).map(drop)
    }

    pub fn detalle(&self, d: Direccion) -> R<String> {
        let mut e = Escritor::default();
        e.direccion(d);
        let r = self.llamar(operacion::DETALLE, e, None)?;
        protocolo::texto(&mut Lector::nuevo(&r)).ok_or_else(formato)
    }

    /// Un pedido a un perfil.
    pub fn perfil(&self, perfil: &str, d: Direccion, datos: &[u8]) -> R<Vec<u8>> {
        self.perfil_con(perfil, d, datos, None)
    }

    /// Como [`Cliente::perfil`], con un canal adjunto (p. ej. una conexión con
    /// `archivos` propia, para que el servicio lea o escriba como quien pide).
    pub fn perfil_con(&self, perfil: &str, d: Direccion, datos: &[u8], canal: Option<&Canal>) -> R<Vec<u8>> {
        let mut e = Escritor::default();
        e.texto(perfil).direccion(d).bytes(datos);
        let r = self.llamar(operacion::PERFIL, e, canal)?;
        protocolo::bytes(&mut Lector::nuevo(&r)).map(<[u8]>::to_vec).ok_or_else(formato)
    }
}
