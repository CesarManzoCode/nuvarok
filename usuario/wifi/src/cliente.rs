//! El cliente del servicio `wifi`: cada operación, una función.

use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::familias::wifi::Mac;
use entorno::codec::{Escritor, Lector};
use entorno::llamar::{CONECTAR as OTRA_CONEXION, Conexion, Pendiente, R};
use nv::interfaz::Instante;
use nv::{Canal, Error};

use crate::protocolo::{
    AjustesRed, Aviso, EstacionUnida, Estado, Guardada, Panel, Perfil, PuntoAcceso, RedVista, Tarjeta, Viaja, leer_lista, operacion, poner_mac,
};

#[derive(Debug)]
pub struct Cliente {
    c: Conexion,
}

/// Los avisos del servicio.
#[derive(Debug)]
pub struct Suscripcion(Canal);

impl Suscripcion {
    /// Para esperarlo junto con otras cosas.
    pub fn canal(&self) -> &Canal {
        &self.0
    }

    /// El siguiente, si ya llegó.
    pub fn leer(&self) -> Result<Aviso, Error> {
        Aviso::leer(&mut Lector(&self.0.leer()?.datos))
    }

    pub fn esperar(&self, plazo: Instante) -> Result<Aviso, Error> {
        Aviso::leer(&mut Lector(&self.0.esperar_mensaje(plazo)?.datos))
    }
}

fn de(tarjeta: u32) -> Escritor {
    let mut e = Escritor::default();
    e.u32(tarjeta);
    e
}

impl Cliente {
    pub fn nuevo(canal: Canal) -> Cliente {
        Cliente { c: Conexion::nueva(canal) }
    }

    /// Otra conexión con el servicio, para dársela a otro programa.
    pub fn conectar_canal(&self) -> R<Canal> {
        let (mio, suyo) = Canal::crear()?;
        self.c.pedir(OTRA_CONEXION, &Escritor::default(), &[&suyo])?;
        Ok(mio)
    }

    fn lista<T: Viaja>(&self, op: u32, cuerpo: &Escritor) -> R<Vec<T>> {
        Ok(leer_lista(&mut self.c.pedir(op, cuerpo, &[])?.lector())?)
    }

    fn hacer(&self, op: u32, cuerpo: &Escritor) -> R<()> {
        self.c.pedir(op, cuerpo, &[]).map(drop)
    }

    pub fn tarjetas(&self) -> R<Vec<Tarjeta>> {
        self.lista(operacion::TARJETAS, &Escritor::default())
    }

    /// Empieza a buscar; al terminar llega `aviso::REDES`.
    pub fn buscar(&self, tarjeta: u32) -> R<()> {
        self.hacer(operacion::BUSCAR, &de(tarjeta))
    }

    pub fn redes(&self, tarjeta: u32) -> R<Vec<RedVista>> {
        self.lista(operacion::REDES, &de(tarjeta))
    }

    /// Empieza a conectarse. Con `guardar`, la red queda guardada.
    pub fn conectar(&self, tarjeta: u32, p: &Perfil, guardar: bool) -> R<()> {
        let mut e = de(tarjeta);
        p.escribir(&mut e);
        e.u32(u32::from(guardar));
        self.c.pedir_secreto(operacion::CONECTAR, e)
    }

    pub fn conectar_guardada(&self, tarjeta: u32, id: u32) -> R<()> {
        self.hacer(operacion::CONECTAR_GUARDADA, de(tarjeta).u32(id))
    }

    pub fn desconectar(&self, tarjeta: u32) -> R<()> {
        self.hacer(operacion::DESCONECTAR, &de(tarjeta))
    }

    pub fn guardadas(&self) -> R<Vec<Guardada>> {
        self.lista(operacion::GUARDADAS, &Escritor::default())
    }

    /// Guarda una red sin conectarse a ella. Con el secreto vacío, conserva el que
    /// ya tenía.
    pub fn guardar(&self, p: &Perfil) -> R<()> {
        let mut e = Escritor::default();
        p.escribir(&mut e);
        self.c.pedir_secreto(operacion::GUARDAR, e)
    }

    pub fn olvidar(&self, id: u32) -> R<()> {
        self.hacer(operacion::OLVIDAR, &de(id))
    }

    pub fn prioridad(&self, id: u32, prioridad: i32, automatica: bool) -> R<()> {
        self.hacer(operacion::PRIORIDAD, de(id).i32(prioridad).u32(u32::from(automatica)))
    }

    pub fn estado(&self, tarjeta: u32) -> R<Estado> {
        Ok(Estado::leer(&mut self.c.pedir(operacion::ESTADO, &de(tarjeta), &[])?.lector())?)
    }

    pub fn ajustes(&self, id: u32) -> R<AjustesRed> {
        Ok(AjustesRed::leer(&mut self.c.pedir(operacion::AJUSTES, &de(id), &[])?.lector())?)
    }

    pub fn fijar_ajustes(&self, id: u32, a: &AjustesRed) -> R<()> {
        let mut e = de(id);
        a.escribir(&mut e);
        self.hacer(operacion::FIJAR_AJUSTES, &e)
    }

    /// Pide el `Panel` sin esperar; se recoge con `mirar_panel` cuando `canal` tenga
    /// algo que leer.
    pub fn pedir_panel(&self) -> R<Pendiente> {
        self.c.enviar(operacion::PANEL, &Escritor::default())
    }

    /// El panel pedido, si ya llegó.
    pub fn mirar_panel(&self, p: &Pendiente) -> Option<R<Panel>> {
        Some(self.c.mirar(p)?.and_then(|v| Ok(Panel::leer(&mut v.lector())?)))
    }

    pub fn canal(&self) -> &Canal {
        self.c.canal()
    }

    pub fn encender(&self, tarjeta: u32, si: bool) -> R<()> {
        self.hacer(operacion::ENCENDER, de(tarjeta).u32(u32::from(si)))
    }

    pub fn suscribir(&self) -> R<Suscripcion> {
        let (mio, suyo) = Canal::crear()?;
        self.c.pedir(operacion::SUSCRIBIR, &Escritor::default(), &[&suyo])?;
        Ok(Suscripcion(mio))
    }

    pub fn punto(&self, tarjeta: u32, p: &PuntoAcceso) -> R<()> {
        let mut e = de(tarjeta);
        p.escribir(&mut e);
        self.c.pedir_secreto(operacion::PUNTO, e)
    }

    pub fn quitar_punto(&self, tarjeta: u32) -> R<()> {
        self.hacer(operacion::QUITAR_PUNTO, &de(tarjeta))
    }

    pub fn estaciones(&self, tarjeta: u32) -> R<Vec<EstacionUnida>> {
        self.lista(operacion::ESTACIONES, &de(tarjeta))
    }

    pub fn expulsar(&self, tarjeta: u32, mac: &Mac) -> R<()> {
        let mut e = de(tarjeta);
        poner_mac(&mut e, mac);
        self.hacer(operacion::EXPULSAR, &e)
    }

    /// El canal de monitor: cada mensaje, una trama con su cabecera radiotap.
    pub fn monitor(&self, tarjeta: u32, mhz: u32, ancho: u32) -> R<Canal> {
        self.c.pedir(operacion::MONITOR, de(tarjeta).u32(mhz).u32(ancho), &[])?.canal()
    }

    /// El país (`MX`), o vacío para deducirlo de las redes que se oyen.
    pub fn pais(&self, pais: &str) -> R<()> {
        self.hacer(operacion::PAIS, Escritor::default().texto(pais))
    }

    /// 0 apagado, 1 normal, 2 el máximo.
    pub fn ahorro(&self, nivel: u32) -> R<()> {
        self.hacer(operacion::AHORRO, &de(nivel))
    }

    /// 0: el equipo dormido no hace caso de la red; 1: lo despierta un paquete mágico.
    pub fn despertar(&self, nivel: u32) -> R<()> {
        self.hacer(operacion::DESPERTAR, &de(nivel))
    }

    /// Lo puesto con `ahorro` y con `despertar`.
    pub fn preferencias(&self) -> R<(u32, u32)> {
        let r = self.c.pedir(operacion::PREFERENCIAS, &Escritor::default(), &[])?;
        let mut l = r.lector();
        Ok((l.u32()?, l.u32()?))
    }

    /// Le da una conexión con `archivos` para guardar las redes.
    pub fn almacen(&self, archivos: &Canal) -> R<()> {
        self.c.pedir(operacion::ALMACEN, &Escritor::default(), &[archivos]).map(drop)
    }

    /// Le da el canal que atiende `del_equipo::atender`.
    pub fn lector_del_equipo(&self, canal: &Canal) -> R<()> {
        self.c.pedir(operacion::LECTOR_DEL_EQUIPO, &Escritor::default(), &[canal]).map(drop)
    }

    pub fn detalle(&self, tarjeta: u32) -> R<String> {
        Ok(self.c.pedir(operacion::DETALLE, &de(tarjeta), &[])?.lector().texto()?)
    }
}
