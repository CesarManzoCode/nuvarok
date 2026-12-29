//! Contrato de `sistema` y su cliente: el programa que entra a Nuvarok cuando
//! `inicio` termina. Levanta los servicios de la sesión, atiende la consola de
//! texto, lanza los programas y completa la instalación.

use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::interfaz::TipoObjeto;
use nv::{Canal, Error, Proceso};

use crate::codec::{Escritor, Lector};
use crate::llamar::{Conexion, Fallo, Pendiente, R};
use crate::pantallas::Equipo;

pub const NOMBRE_ARCHIVO: &str = "sistema.elf";
/// Tipo GPT de la partición que crea «lo básico».
pub const TIPO_SISTEMA: &str = "4E555641-524F-4B00-8001-53495354454D";
/// Dónde se monta esa partición. `sistema` enlaza `/sistema` y `/personas`
/// (los directorios de las personas) a los del mismo nombre dentro de ella.
pub const PUNTO_DISCO: &str = "/disco";

/// Primer argumento de `instalador.elf` para que ponga otra versión en la
/// instalación en vez de preguntar; el segundo, si está, es la imagen.
pub const ACTUALIZAR: &str = "actualizar";

/// Nombres de canal que `inicio` le da (los que no estén corriendo faltan).
pub mod recibe {
    pub const USB: &str = "usb";
    /// El flujo único de teclado y puntero; sin él se usa `USB`.
    pub const ENTRADA: &str = "entrada";
    pub const VIDEO: &str = "video";
    pub const RED: &str = "red";
    pub const WIFI: &str = "wifi";
    /// Conexión con `buses`: de ella salen las de los módems y las teclas de la placa.
    /// Arranca con el primer pedido.
    pub const BUSES: &str = "buses";
    /// El servicio de cámaras y televisión: arranca cuando se le habla o hay un
    /// aparato.
    pub const CAMARA: &str = "camara";
    pub const HORA: &str = "hora";
    pub const SONIDO: &str = "sonido";
    pub const BLUETOOTH: &str = "bluetooth";
    /// El servicio de impresión y escaneo: arranca con el primer pedido.
    pub const IMPRESION: &str = "impresion";
    /// La integración con la máquina anfitriona; solo dentro de una máquina
    /// virtual, y arranca con el primer pedido.
    pub const INTEGRACION: &str = "integracion";
    pub const ENERGIA: &str = "politica-energia";
    /// Conexión con `disco` que puede escribir.
    pub const DISCO: &str = "disco";
    /// Conexión con `capas` que puede escribir; solo la recibe `ancla`.
    pub const CAPAS: &str = "capas";
    /// Canal con un solo mensaje: el disco de arranque, USB o interno, como lo
    /// da `archivos::discos::Origen::numeros` (`u32` clase y `u32` número).
    pub const ARRANQUE: &str = "arranque";
    /// Solo en la prueba de `inicio`: `sistema` levanta los servicios en
    /// memoria, contesta por aquí un mensaje (`textos`: una línea por cosa
    /// comprobada) y termina, sin consola ni disco.
    pub const PRUEBA: &str = "prueba";
    /// Solo con la opción de arranque `medir`: una petición vacía por aquí hace
    /// que `inicio` guarde lo último que midió; contesta cuando está en la USB.
    pub const MEDICION: &str = "medicion";
    // Además: papel::GRUPO_RAIZ, papel::RECURSO_RAIZ y cada archivo del
    // paquete de arranque con papel::PROGRAMA.
}

pub mod orden {
    /// → textos: los programas que se pueden lanzar.
    pub const PROGRAMAS: u32 = 1;
    /// Texto programa, textos argumentos, textos nombres de los canales
    /// adjuntos (`sesion::TERMINAL`, `sesion::ESCRITORIO`…); adjuntos esos
    /// canales → el proceso. El programa recibe además toda la `Sesion`.
    pub const LANZAR: u32 = 2;
    /// → `Estado`.
    pub const ESTADO: u32 = 3;
    /// `u32` `energia::*`.
    pub const ENERGIA: u32 = 4;
    /// Cierra la sesión de quien lo pide.
    pub const SALIR: u32 = 5;
    /// → `u32` cuántos y cada `ProcesoLanzado`.
    pub const PROCESOS: u32 = 6;
    /// `u64` id: termina un proceso de esta sesión.
    pub const TERMINAR: u32 = 7;
    /// `Basico`: el disco ya está preparado; vuelve a levantar la sesión sobre
    /// él, define el super sudo, da de alta a la persona y entra con ella.
    pub const INSTALADO: u32 = 8;
    /// Entra al escritorio; contesta en cuanto lo lanza.
    pub const ESCRITORIO: u32 = 9;
    /// Texto nombre (`sesion::LINUX`, `sesion::DISTRIBUCIONES`, `sesion::WIFI`, `sesion::MODEM`, `sesion::IMPRESION`
    /// o `sesion::BUSES`) →
    /// otra conexión. `sesion::BUSES_ENTERO`, `sesion::MODEM_ENTERO`,
    /// `sesion::CAMARA_ENTERO` y `sesion::RED` solo se dan con el super sudo de la sesión levantado y se
    /// cierran al dejar de estarlo. Contesta levantando el servicio si es de los de Linux y murió. Al instalador, una vez
    /// hecho `INSTALADO`, `sesion::ANCLA` y `sesion::DISTRIBUCIONES` de la
    /// sesión recién creada; desde que las pide se espera a que termine.
    pub const CANAL: u32 = 10;
    /// → `pantallas::Equipo`: las gráficas y los monitores que hay. Lee cada
    /// monitor: tarda decenas de milisegundos.
    pub const PANTALLAS: u32 = 11;
    /// Bloquea la sesión que está a la vista.
    pub const BLOQUEAR: u32 = 12;
    /// `u32` `aparatos::que::*` → un canal por el que llega, en un solo mensaje,
    /// `aparatos::Aparatos`: tarda lo que tarden los aparatos en contestar.
    pub const APARATOS: u32 = 13;
}

pub mod energia {
    pub const APAGAR: u32 = 1;
    pub const REINICIAR: u32 = 2;
    pub const SUSPENDER: u32 = 3;
}

#[derive(Clone, Debug, Default)]
pub struct Estado {
    pub persona: String,
    pub maquina: String,
    /// Corre sobre una instalación en disco (si no, todo está en memoria).
    pub instalado: bool,
    pub hay_video: bool,
    pub encendido_ns: u64,
    pub memoria_total: u64,
    pub memoria_libre: u64,
    pub cpus: u32,
    pub procesos: u32,
    pub hilos: u32,
    /// Uso del procesador desde la consulta anterior, en milésimas.
    pub uso_milesimas: u32,
}

impl Estado {
    pub fn escribir(&self, e: &mut Escritor) {
        e.texto(&self.persona)
            .texto(&self.maquina)
            .u32(u32::from(self.instalado) | u32::from(self.hay_video) << 1)
            .u64(self.encendido_ns)
            .u64(self.memoria_total)
            .u64(self.memoria_libre)
            .u32(self.cpus)
            .u32(self.procesos)
            .u32(self.hilos)
            .u32(self.uso_milesimas);
    }

    pub fn leer(l: &mut Lector<'_>) -> Result<Estado, Error> {
        let (persona, maquina, b) = (l.texto()?, l.texto()?, l.u32()?);
        Ok(Estado {
            persona,
            maquina,
            instalado: b & 1 != 0,
            hay_video: b & 2 != 0,
            encendido_ns: l.u64()?,
            memoria_total: l.u64()?,
            memoria_libre: l.u64()?,
            cpus: l.u32()?,
            procesos: l.u32()?,
            hilos: l.u32()?,
            uso_milesimas: l.u32()?,
        })
    }
}

#[derive(Clone, Debug, Default)]
pub struct ProcesoLanzado {
    pub id: u64,
    pub nombre: String,
    pub memoria: u64,
    pub tiempo_ns: u64,
}

/// Lo que «lo básico» le pide a la persona.
#[derive(Clone, Debug, Default)]
pub struct Basico {
    pub persona: String,
    pub contrasena: Vec<u8>,
    pub super_sudo: Vec<u8>,
    /// GUID único de la partición que se preparó.
    pub particion: [u8; 16],
}

impl Basico {
    pub fn escribir(&self, e: &mut Escritor) {
        e.texto(&self.persona).trozo(&self.contrasena).trozo(&self.super_sudo).trozo(&self.particion);
    }

    pub fn leer(l: &mut Lector<'_>) -> Result<Basico, Error> {
        Ok(Basico {
            persona: l.texto()?,
            contrasena: l.trozo()?.to_vec(),
            super_sudo: l.trozo()?.to_vec(),
            particion: l.trozo()?.try_into().map_err(|_| Error::FormatoInvalido)?,
        })
    }
}

#[derive(Debug)]
pub struct Sistema(pub Conexion);

impl Sistema {
    pub fn nuevo(canal: Canal) -> Sistema {
        Sistema(Conexion::nueva(canal))
    }

    pub fn programas(&self) -> R<Vec<String>> {
        Ok(self.0.orden(orden::PROGRAMAS)?.lector().textos()?)
    }

    pub fn lanzar(&self, programa: &str, argumentos: &[&str], canales: &[(&str, &Canal)]) -> R<Proceso> {
        let nombres: Vec<&str> = canales.iter().map(|c| c.0).collect();
        let adjuntas: Vec<&nv::Manija> = canales.iter().map(|c| &**c.1).collect();
        let mut e = Escritor::default();
        e.texto(programa).textos(argumentos).textos(&nombres);
        match self.0.pedir(orden::LANZAR, &e, &adjuntas)?.manijas.into_iter().next() {
            Some(m) if m.tipo == Some(TipoObjeto::Proceso) => Ok(Proceso::desde_manija(m.manija)),
            _ => Err(Fallo::nuevo(Error::FormatoInvalido, "sistema no entregó el proceso")),
        }
    }

    pub fn estado(&self) -> R<Estado> {
        Ok(Estado::leer(&mut self.0.orden(orden::ESTADO)?.lector())?)
    }

    /// Como `estado`, sin esperar la respuesta.
    pub fn pedir_estado(&self) -> R<Pendiente> {
        self.0.enviar(orden::ESTADO, &Escritor::default())
    }

    /// Lo pedido con `pedir_estado`; `None` si todavía no llegó.
    pub fn mirar_estado(&self, p: &Pendiente) -> Option<R<Estado>> {
        Some(self.0.mirar(p)?.and_then(|v| Ok(Estado::leer(&mut v.lector())?)))
    }

    pub fn bloquear(&self) -> R<()> {
        self.0.orden(orden::BLOQUEAR).map(drop)
    }

    pub fn pantallas(&self) -> R<Equipo> {
        Ok(Equipo::leer(&mut self.0.orden(orden::PANTALLAS)?.lector())?)
    }

    /// Por el canal llega un mensaje con `aparatos::Aparatos`.
    pub fn aparatos(&self, que: u32) -> R<Canal> {
        self.0.pedir(orden::APARATOS, Escritor::default().u32(que), &[])?.canal()
    }

    pub fn energia(&self, que: u32) -> R<()> {
        self.0.pedir(orden::ENERGIA, Escritor::default().u32(que), &[]).map(drop)
    }

    pub fn salir(&self) -> R<()> {
        self.0.orden(orden::SALIR).map(drop)
    }

    pub fn procesos(&self) -> R<Vec<ProcesoLanzado>> {
        let v = self.0.orden(orden::PROCESOS)?;
        let mut l = v.lector();
        let n = l.u32()?;
        let mut lista = Vec::new();
        for _ in 0..n {
            lista.push(ProcesoLanzado { id: l.u64()?, nombre: l.texto()?, memoria: l.u64()?, tiempo_ns: l.u64()? });
        }
        Ok(lista)
    }

    pub fn terminar(&self, id: u64) -> R<()> {
        self.0.pedir(orden::TERMINAR, Escritor::default().u64(id), &[]).map(drop)
    }

    pub fn instalado(&self, datos: &Basico) -> R<()> {
        // Lleva claves: sin crecer al escribirlas y con las copias en cero.
        let largo = 16 + datos.persona.len() + datos.contrasena.len() + datos.super_sudo.len() + datos.particion.len();
        let mut e = Escritor(Vec::with_capacity(largo));
        datos.escribir(&mut e);
        self.0.pedir_secreto(orden::INSTALADO, e)
    }

    pub fn escritorio(&self) -> R<()> {
        self.0.orden(orden::ESCRITORIO).map(drop)
    }

    pub fn canal(&self, nombre: &str) -> R<Canal> {
        self.0.pedir(orden::CANAL, Escritor::default().texto(nombre), &[])?.canal()
    }

    pub fn conectar(&self) -> R<Sistema> {
        Ok(Sistema::nuevo(self.0.conectar_canal()?))
    }
}
