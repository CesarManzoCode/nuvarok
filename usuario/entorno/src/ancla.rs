//! Contrato del servicio `ancla` (punto 17, D-008 y D-032) y su cliente.
//!
//! El ancla guarda lo que puede romper la máquina: los discos en crudo, lo del
//! sistema, el arranque, los aparatos, las cuentas ajenas y la propia base. Lo
//! demás está permitido desde la entrada. El **super sudo** es la llave del
//! dueño, se define al instalar y levanta cualquier protección, también las
//! del núcleo. Solo `ancla` tiene en la mano el recurso raíz, la conexión del
//! dueño con `archivos` y la escritura en el disco: quien no pasa por él no
//! tiene con qué romper nada.
//!
//! Lo levantado vale para la conexión que lo levantó y para las que salgan de
//! ella después (los programas que lanza esa sesión).
//!
//! El **sudo** normal es aparte (D-058): con la contraseña de su cuenta, quien
//! administra la máquina es root dentro de las distribuciones de Linux y de
//! nada más. No levanta ninguna protección, y vale para esa sola conexión hasta
//! que se cierra.

use alloc::string::String;
use alloc::vec::Vec;
use core::cell::Cell;

use biblioteca as nv;
use comun::bloques::{AparatoBloques, ErrorBloques, comprobar_pedido};
use nv::interfaz::TipoRecurso;
use nv::{Canal, Error, Proceso, Recurso};

use crate::codec::{Escritor, Lector};
use crate::llamar::{Conexion, Fallo, Pendiente, R};

pub const NOMBRE_ARCHIVO: &str = "ancla.elf";
/// La primera conexión, en el mensaje inicial del servicio: la de `sistema`,
/// que puede identificar a otras (`IDENTIFICAR`).
pub const NOMBRE_CANAL: &str = "ancla";
/// Donde `ancla` guarda la llave derivada (solo la lee el dueño).
pub const RUTA: &str = "/sistema/ancla";

/// Lo que se protege: un bit cada una.
pub mod proteccion {
    /// Escribir en un disco en crudo: particiones, formatos, montajes de volúmenes.
    pub const DISCOS: u32 = 1 << 0;
    /// Escribir lo del sistema (`/sistema` y lo de otras personas).
    pub const SISTEMA: u32 = 1 << 1;
    /// Lo que hace arrancar la máquina: la partición de arranque y las variables de UEFI.
    pub const ARRANQUE: u32 = 1 << 2;
    /// Aparatos en crudo: recursos del núcleo (PCI, puertos, memoria física…).
    pub const APARATOS: u32 = 1 << 3;
    /// Cuentas de otras personas.
    pub const CUENTAS: u32 = 1 << 4;
    /// Las protecciones de la base (`AnclaLevantar`).
    pub const BASE: u32 = 1 << 5;
    /// Tener más de un gestor de paquetes (D-028).
    pub const GESTORES: u32 = 1 << 6;
    pub const TODAS: u32 = (1 << 7) - 1;

    /// Nombre corto (el de la clave `ancla.<nombre>` de la configuración).
    pub const NOMBRES: [(u32, &str); 7] = [
        (DISCOS, "discos"),
        (SISTEMA, "sistema"),
        (ARRANQUE, "arranque"),
        (APARATOS, "aparatos"),
        (CUENTAS, "cuentas"),
        (BASE, "base"),
        (GESTORES, "gestores"),
    ];
}

pub mod orden {
    /// Adjunta un testigo de `usuarios`: desde ahora esta conexión habla por
    /// esa persona. Solo por la primera conexión o una que salió de ella y no
    /// se ha identificado.
    pub const IDENTIFICAR: u32 = 1;
    /// → `Estado`.
    pub const ESTADO: u32 = 2;
    /// Trozo clave nueva: define el super sudo (si aún no hay).
    pub const DEFINIR: u32 = 3;
    /// Trozos vieja y nueva.
    pub const CAMBIAR: u32 = 4;
    /// `u32` protecciones, `u32` minutos (0 = hasta bajarlo o cerrar la sesión), trozo clave.
    pub const LEVANTAR: u32 = 5;
    pub const BAJAR: u32 = 6;
    /// `u32` protecciones → `u32` cuáles de ellas están abiertas para la
    /// conexión adjunta (o para esta, sin adjunta). Para otros servicios.
    pub const VERIFICAR: u32 = 7;
    /// `u32` `TipoRecurso` → recurso derivado (`APARATOS`; `VariablesEfi`, `ARRANQUE`).
    pub const RECURSO: u32 = 8;
    /// `u32` máscara de `proteccion_base`; adjunta el proceso (`BASE`).
    pub const LEVANTAR_BASE: u32 = 9;
    /// → conexión con `archivos` del dueño de la máquina (`SISTEMA`).
    pub const ARCHIVOS: u32 = 10;
    /// → conexión con `usuarios` del dueño de la máquina (`CUENTAS`).
    pub const USUARIOS: u32 = 11;
    /// → `u32` cuántos y cada `Disco`.
    pub const DISCOS: u32 = 12;
    /// `u32` disco, `u64` primer bloque, `u32` bloques → trozo.
    pub const LEER: u32 = 13;
    /// `u32` disco, `u64` primer bloque, trozo (`DISCOS`; dentro de una
    /// partición de arranque, también `ARRANQUE`).
    pub const ESCRIBIR: u32 = 14;
    /// `u32` disco.
    pub const VACIAR: u32 = 15;
    /// `u32` disco, `u64` primer bloque, `u64` bloques, `u32` solo lectura,
    /// textos punto y formato (vacío = reconocerlo) → texto con lo que dijo el formato (`DISCOS`).
    pub const MONTAR: u32 = 16;
    /// Texto punto (`DISCOS`).
    pub const DESMONTAR: u32 = 17;
    /// Adjunta una conexión con `configuracion`: de ahí salen `ancla.*`. Solo
    /// por la primera conexión.
    pub const CONFIGURACION: u32 = 18;
    /// → textos: lo que el ancla levantó y negó (a quien no es el sistema ni
    /// el dueño, solo lo suyo).
    pub const REGISTRO: u32 = 19;
    /// Como `LEVANTAR`, con la duración en segundos.
    pub const LEVANTAR_SEGUNDOS: u32 = 20;
    /// Trozo contraseña de la persona (en la sesión del dueño, el super sudo):
    /// abre el sudo normal para esta conexión, hasta que se cierre.
    pub const SUDO: u32 = 21;
    /// Texto id de una distribución → conexión con `archivos` con todos los
    /// permisos solo dentro de ella; fuera, los de la persona. Pide `SUDO`.
    pub const DISTRIBUCION: u32 = 22;
    /// → `u32` cuántas y cada `Unidad`.
    pub const UNIDADES: u32 = 23;
    /// `u32` unidad, `u32` entera, `u32` desmontar antes lo que tenga → canal con
    /// `disco` que solo alcanza esa unidad. Entera (`DISCOS`) recibe cualquier
    /// orden, y al dejar de estar abierto solo termina lo que tenga a medias; si no,
    /// solo mira y mueve el disco de una óptica.
    pub const UNIDAD: u32 = 24;
    /// `u32` sí o no, trozo clave (vacío al quitar): que las huellas de ahora de
    /// la persona de esta conexión sirvan para el super sudo. Ponerlo pide la
    /// llave.
    pub const HUELLA_SUPER_SUDO: u32 = 25;
    /// `u32` protecciones, `u32` minutos: como `LEVANTAR`, con el dedo en vez de
    /// la clave. Falla si la persona no lo permitió; si no, empieza a leer.
    pub const HUELLA_LEVANTAR: u32 = 26;
    /// → `u32` `huella::*` y texto de lo que pide el lector.
    pub const HUELLA_ESTADO: u32 = 27;
    pub const HUELLA_CANCELAR: u32 = 28;
    /// `u32` protecciones → canal que el ancla cierra en cuanto dejan de estar
    /// abiertas para la sesión (se bajan, vencen o la sesión se va). Falla si
    /// no lo están. Quien entrega algo que solo vale mientras tanto (`sistema`)
    /// lo vigila y lo retira al cerrarse.
    pub const VIGIA: u32 = 29;
    /// → `u32` cuántos y cada `GrupoRaid`, y textos con lo que no se pudo mirar.
    pub const RAID: u32 = 30;
    /// `u32` un disco del grupo, texto volumen (vacío = todos), `u32`
    /// `opcion_raid::*` → textos: los discos que aparecieron (`DISCOS`).
    pub const RAID_ARMAR: u32 = 31;
    /// `u32` nodo del volumen (`DISCOS`).
    pub const RAID_SOLTAR: u32 = 32;
    /// `u32` nodo, `u32` disco, que se borra (`DISCOS`; si arranca una máquina,
    /// también `ARRANQUE`).
    pub const RAID_AGREGAR: u32 = 33;
    /// `u32` nodo, `u32` miembro (`DISCOS`).
    pub const RAID_SACAR: u32 = 34;
    /// `u32` nodo, `u32` corregir lo que no coincida (`DISCOS`).
    pub const RAID_COMPROBAR: u32 = 35;
    /// `capas` terminó: adjunta una conexión con la que lo reemplaza, o nada si no
    /// se pudo levantar → textos: lo que se perdió con la anterior. Solo por la
    /// primera conexión.
    pub const CAPAS: u32 = 36;
}

/// Cómo va una comprobación de dedo.
pub mod huella {
    /// Sigue: hay que volver a preguntar.
    pub const ESPERA: u32 = 0;
    /// Coincidió y ya está levantado.
    pub const LEVANTADO: u32 = 1;
    /// No coincidió o falló: queda la clave.
    pub const NO: u32 = 2;
}

/// Cómo está el ancla para esta conexión.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Estado {
    /// Ya hay super sudo.
    pub definido: bool,
    /// La configuración dice que estas protecciones están puestas.
    pub puestas: u32,
    /// Las que esta conexión levantó.
    pub levantadas: u32,
    /// Instante monotónico en que vuelven (0 = no vence).
    pub vence_ns: u64,
    /// Protecciones de la base que se pueden levantar (`proteccion_base`).
    pub base: u32,
    /// La persona de esta conexión.
    pub persona: String,
    /// Es la sesión del dueño de la máquina.
    pub dueno: bool,
    /// Esta conexión tiene abierto el sudo normal.
    pub sudo: bool,
}

impl Estado {
    /// Lo que esta conexión puede hacer ahora.
    pub fn abiertas(&self) -> u32 {
        proteccion::TODAS & !self.puestas | self.levantadas
    }

    pub fn escribir(&self, e: &mut Escritor) {
        e.u32(u32::from(self.definido)).u32(self.puestas).u32(self.levantadas).u64(self.vence_ns).u32(self.base).texto(&self.persona);
        e.u32(u32::from(self.dueno)).u32(u32::from(self.sudo));
    }

    pub fn leer(l: &mut Lector<'_>) -> Result<Estado, Error> {
        Ok(Estado {
            definido: l.u32()? != 0,
            puestas: l.u32()?,
            levantadas: l.u32()?,
            vence_ns: l.u64()?,
            base: l.u32()?,
            persona: l.texto()?,
            dueno: l.u32()? != 0,
            sudo: l.u32()? != 0,
        })
    }
}

/// Un disco de la máquina, USB o interno.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Disco {
    /// Lo pone el ancla y no se repite: si el disco se va, deja de valer.
    pub id: u32,
    pub tamano_bloque: u32,
    pub bloques: u64,
    pub nombre: String,
    /// Es el disco desde el que corre Nuvarok.
    pub arranque: bool,
    /// Está dentro de la máquina (si no, es USB).
    pub interno: bool,
    /// Es un volumen armado con varios (ver `GrupoRaid`): la máquina no puede
    /// arrancar Nuvarok desde él.
    pub armado: bool,
}

impl Disco {
    pub fn escribir(&self, e: &mut Escritor) {
        e.u32(self.id)
            .u32(self.tamano_bloque)
            .u64(self.bloques)
            .texto(&self.nombre)
            .u32(u32::from(self.arranque) | u32::from(self.interno) << 1 | u32::from(self.armado) << 2);
    }

    pub fn leer(l: &mut Lector<'_>) -> Result<Disco, Error> {
        let (id, tamano_bloque, bloques, nombre, b) = (l.u32()?, l.u32()?, l.u64()?, l.texto()?, l.u32()?);
        Ok(Disco { id, tamano_bloque, bloques, nombre, arranque: b & 1 != 0, interno: b & 2 != 0, armado: b & 4 != 0 })
    }

    pub fn bytes(&self) -> u64 {
        self.bloques * u64::from(self.tamano_bloque)
    }
}

/// Qué es una `Unidad`.
pub mod clase_unidad {
    pub const OPTICA: u32 = 1;
    pub const CINTA: u32 = 2;
    /// El brazo de una biblioteca o un cargador de cintas o discos.
    pub const CAMBIADOR: u32 = 3;
    pub const OTRA: u32 = 4;
}

/// Una unidad de discos ópticos, de cinta o un cambiador.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Unidad {
    /// No se repite: si la unidad se va, deja de valer.
    pub id: u32,
    /// `clase_unidad::*`.
    pub clase: u32,
    pub nombre: String,
    pub con_medio: bool,
    /// Bytes de datos del disco puesto.
    pub bytes: u64,
    /// Dónde está montado, o vacío.
    pub punto: String,
}

impl Unidad {
    pub fn escribir(&self, e: &mut Escritor) {
        e.u32(self.id).u32(self.clase).texto(&self.nombre).u32(u32::from(self.con_medio)).u64(self.bytes).texto(&self.punto);
    }

    pub fn leer(l: &mut Lector<'_>) -> Result<Unidad, Error> {
        Ok(Unidad { id: l.u32()?, clase: l.u32()?, nombre: l.texto()?, con_medio: l.u32()? != 0, bytes: l.u64()?, punto: l.texto()? })
    }
}

/// Cómo se arma un RAID.
pub mod opcion_raid {
    /// Aunque le falte un disco.
    pub const INCOMPLETO: u32 = 1 << 0;
    pub const SOLO_LECTURA: u32 = 1 << 1;
    /// Aunque además tenga escrituras a medias, que pueden salir mal.
    pub const FORZAR: u32 = 1 << 2;
}

/// Unos discos con volúmenes de RAID que hizo el firmware.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrupoRaid {
    pub formato: String,
    /// `Disco::id` y nombre de cada uno.
    pub discos: Vec<(u32, String)>,
    /// Series de los que esperan de repuesto.
    pub repuestos: Vec<String>,
    pub volumenes: Vec<VolumenRaid>,
    /// Por qué no se pudo leer.
    pub fallo: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VolumenRaid {
    pub nombre: String,
    pub nivel: String,
    pub bytes: u64,
    pub armado: bool,
    /// Con qué se nombra mientras está armado.
    pub nodo: u32,
    /// El `Disco` que es mientras está armado.
    pub disco: u32,
    pub solo_lectura: bool,
    pub estado: String,
    /// Un renglón por miembro, y lo que pase con ellos.
    pub lugares: Vec<String>,
    /// Se está sincronizando, rehaciendo o comprobando.
    pub trabajando: bool,
    pub hecho: u64,
    pub total: u64,
}

impl GrupoRaid {
    pub fn escribir(&self, e: &mut Escritor) {
        e.texto(&self.formato).u32(self.discos.len() as u32);
        for (id, nombre) in &self.discos {
            e.u32(*id).texto(nombre);
        }
        e.textos(&self.repuestos);
        e.texto(&self.fallo).u32(self.volumenes.len() as u32);
        for v in &self.volumenes {
            let marcas = u32::from(v.armado) | u32::from(v.solo_lectura) << 1 | u32::from(v.trabajando) << 2;
            e.texto(&v.nombre).texto(&v.nivel).u64(v.bytes).u32(marcas).u32(v.nodo).u32(v.disco).texto(&v.estado);
            e.textos(&v.lugares);
            e.u64(v.hecho).u64(v.total);
        }
    }

    pub fn leer(l: &mut Lector<'_>) -> Result<GrupoRaid, Error> {
        let mut g = GrupoRaid { formato: l.texto()?, ..GrupoRaid::default() };
        for _ in 0..l.u32()? {
            g.discos.push((l.u32()?, l.texto()?));
        }
        g.repuestos = l.textos()?;
        g.fallo = l.texto()?;
        for _ in 0..l.u32()? {
            let (nombre, nivel, bytes, marcas) = (l.texto()?, l.texto()?, l.u64()?, l.u32()?);
            g.volumenes.push(VolumenRaid {
                nombre,
                nivel,
                bytes,
                armado: marcas & 1 != 0,
                solo_lectura: marcas & 2 != 0,
                trabajando: marcas & 4 != 0,
                nodo: l.u32()?,
                disco: l.u32()?,
                estado: l.texto()?,
                lugares: l.textos()?,
                hecho: l.u64()?,
                total: l.u64()?,
            });
        }
        Ok(g)
    }
}

/// Bytes de datos en un pedido de lectura o escritura.
pub const MAX_BYTES: usize = 32 * 1024;

#[derive(Debug)]
pub struct Ancla(pub Conexion);

impl Ancla {
    pub fn nueva(canal: Canal) -> Ancla {
        Ancla(Conexion::nueva(canal))
    }

    /// `testigo`: el canal de `usuarios::Cliente::testigo`.
    pub fn identificar(&self, testigo: &Canal) -> R<()> {
        self.0.pedir(orden::IDENTIFICAR, &Escritor::default(), &[testigo]).map(drop)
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

    pub fn definir(&self, clave: &[u8]) -> R<()> {
        let mut e = Escritor(Vec::with_capacity(4 + clave.len()));
        e.trozo(clave);
        self.0.pedir_secreto(orden::DEFINIR, e)
    }

    pub fn cambiar(&self, vieja: &[u8], nueva: &[u8]) -> R<()> {
        let mut e = Escritor(Vec::with_capacity(8 + vieja.len() + nueva.len()));
        e.trozo(vieja).trozo(nueva);
        self.0.pedir_secreto(orden::CAMBIAR, e)
    }

    /// Permite o quita el super sudo con las huellas de la persona.
    pub fn huella_super_sudo(&self, si: bool, clave: &[u8]) -> R<()> {
        let mut e = Escritor(Vec::with_capacity(8 + clave.len()));
        e.u32(u32::from(si)).trozo(clave);
        self.0.pedir_secreto(orden::HUELLA_SUPER_SUDO, e)
    }

    /// Empieza a levantar con el dedo; se sigue con `huella_estado`.
    pub fn huella_levantar(&self, protecciones: u32, minutos: u32) -> R<()> {
        self.0.pedir(orden::HUELLA_LEVANTAR, Escritor::default().u32(protecciones).u32(minutos), &[]).map(drop)
    }

    /// `huella::*` y lo que pide el lector. Conviene preguntar unas cuantas
    /// veces por segundo.
    pub fn huella_estado(&self) -> R<(u32, String)> {
        let v = self.0.orden(orden::HUELLA_ESTADO)?;
        let mut l = v.lector();
        Ok((l.u32()?, l.texto()?))
    }

    pub fn huella_cancelar(&self) -> R<()> {
        self.0.orden(orden::HUELLA_CANCELAR).map(drop)
    }

    pub fn levantar(&self, protecciones: u32, minutos: u32, clave: &[u8]) -> R<()> {
        self.levantar_por(orden::LEVANTAR, protecciones, minutos, clave)
    }

    pub fn levantar_segundos(&self, protecciones: u32, segundos: u32, clave: &[u8]) -> R<()> {
        self.levantar_por(orden::LEVANTAR_SEGUNDOS, protecciones, segundos, clave)
    }

    fn levantar_por(&self, operacion: u32, protecciones: u32, cuanto: u32, clave: &[u8]) -> R<()> {
        let mut e = Escritor(Vec::with_capacity(12 + clave.len()));
        e.u32(protecciones).u32(cuanto).trozo(clave);
        self.0.pedir_secreto(operacion, e)
    }

    /// Para `sistema`, por la primera conexión: `canal` es una conexión con
    /// `configuracion`, que el ancla se queda (se envía una copia).
    pub fn configuracion(&self, canal: &Canal) -> R<()> {
        self.0.pedir(orden::CONFIGURACION, &Escritor::default(), &[canal]).map(drop)
    }

    /// Para `sistema`, por la primera conexión: `capas` terminó y `canal` es una
    /// conexión con la nueva. Devuelve lo que se perdió con la anterior.
    pub fn capas(&self, canal: Option<&Canal>) -> R<Vec<String>> {
        let vuelta = match canal {
            Some(c) => self.0.pedir(orden::CAPAS, &Escritor::default(), &[c])?,
            None => self.0.orden(orden::CAPAS)?,
        };
        Ok(vuelta.lector().textos()?)
    }

    pub fn registro(&self) -> R<Vec<String>> {
        Ok(self.0.orden(orden::REGISTRO)?.lector().textos()?)
    }

    pub fn bajar(&self) -> R<()> {
        self.0.orden(orden::BAJAR).map(drop)
    }

    pub fn sudo(&self, clave: &[u8]) -> R<()> {
        let mut e = Escritor(Vec::with_capacity(4 + clave.len()));
        e.trozo(clave);
        self.0.pedir_secreto(orden::SUDO, e)
    }

    pub fn distribucion(&self, id: &str) -> R<Canal> {
        self.0.pedir(orden::DISTRIBUCION, Escritor::default().texto(id), &[])?.canal()
    }

    /// Un canal que se cierra cuando `protecciones` dejen de estar abiertas.
    pub fn vigia(&self, protecciones: u32) -> R<Canal> {
        self.0.pedir(orden::VIGIA, Escritor::default().u32(protecciones), &[])?.canal()
    }

    pub fn verificar(&self, protecciones: u32, otra: Option<&Canal>) -> R<u32> {
        let mut e = Escritor::default();
        e.u32(protecciones);
        let v = match otra {
            Some(c) => self.0.pedir(orden::VERIFICAR, &e, &[c])?,
            None => self.0.pedir(orden::VERIFICAR, &e, &[])?,
        };
        Ok(v.lector().u32()?)
    }

    pub fn recurso(&self, tipo: TipoRecurso) -> R<Recurso> {
        let v = self.0.pedir(orden::RECURSO, Escritor::default().u32(tipo as u32), &[])?;
        match v.manijas.into_iter().next() {
            Some(m) if m.tipo == Some(nv::interfaz::TipoObjeto::Recurso) => Ok(Recurso::desde_manija(m.manija)),
            _ => Err(Fallo::nuevo(Error::FormatoInvalido, "ancla no entregó el recurso")),
        }
    }

    /// Levanta para `proceso` las protecciones de la base de `mascara`
    /// (`interfaz::proteccion_base`); 0 las vuelve a poner.
    pub fn levantar_base(&self, proceso: &Proceso, mascara: u32) -> R<()> {
        self.0.pedir(orden::LEVANTAR_BASE, Escritor::default().u32(mascara), &[proceso]).map(drop)
    }

    pub fn archivos(&self) -> R<Canal> {
        self.0.orden(orden::ARCHIVOS)?.canal()
    }

    pub fn usuarios(&self) -> R<Canal> {
        self.0.orden(orden::USUARIOS)?.canal()
    }

    pub fn discos(&self) -> R<Vec<Disco>> {
        let v = self.0.orden(orden::DISCOS)?;
        let mut l = v.lector();
        let n = l.u32()?;
        let mut discos = Vec::new();
        for _ in 0..n {
            discos.push(Disco::leer(&mut l)?);
        }
        Ok(discos)
    }

    /// `[primero, primero + cantidad)` del disco como aparato de bloques.
    pub fn bloques<'a>(&'a self, disco: &Disco, primero: u64, cantidad: u64) -> Bloques<'a> {
        Bloques {
            ancla: self,
            disco: disco.id,
            tamano: disco.tamano_bloque as usize,
            primero,
            cantidad: cantidad.min(disco.bloques.saturating_sub(primero)),
            fallo: Cell::new(None),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn montar(&self, disco: u32, primero: u64, bloques: u64, punto: &str, formato: &str, solo_lectura: bool) -> R<String> {
        let mut e = Escritor::default();
        e.u32(disco).u64(primero).u64(bloques).u32(u32::from(solo_lectura)).texto(punto).texto(formato);
        Ok(self.0.pedir(orden::MONTAR, &e, &[])?.lector().texto()?)
    }

    pub fn desmontar(&self, punto: &str) -> R<()> {
        self.0.pedir(orden::DESMONTAR, Escritor::default().texto(punto), &[]).map(drop)
    }

    pub fn unidades(&self) -> R<Vec<Unidad>> {
        let v = self.0.orden(orden::UNIDADES)?;
        let mut l = v.lector();
        let n = l.u32()?;
        let mut unidades = Vec::new();
        for _ in 0..n {
            unidades.push(Unidad::leer(&mut l)?);
        }
        Ok(unidades)
    }

    /// Un canal para `disco::Cliente` que solo alcanza esa unidad.
    pub fn unidad(&self, id: u32, entera: bool, desmontar: bool) -> R<Canal> {
        let mut e = Escritor::default();
        e.u32(id).u32(u32::from(entera)).u32(u32::from(desmontar));
        self.0.pedir(orden::UNIDAD, &e, &[])?.canal()
    }

    /// Los RAID del firmware que hay, y lo que no se pudo mirar.
    pub fn raid(&self) -> R<(Vec<GrupoRaid>, Vec<String>)> {
        let v = self.0.orden(orden::RAID)?;
        let mut l = v.lector();
        let n = l.u32()?;
        let mut grupos = Vec::new();
        for _ in 0..n {
            grupos.push(GrupoRaid::leer(&mut l)?);
        }
        Ok((grupos, l.textos()?))
    }

    /// Arma un volumen, o todos si va vacío, del grupo que tiene ese disco.
    pub fn raid_armar(&self, disco: u32, volumen: &str, opciones: u32) -> R<Vec<String>> {
        let mut e = Escritor::default();
        e.u32(disco).texto(volumen).u32(opciones);
        Ok(self.0.pedir(orden::RAID_ARMAR, &e, &[])?.lector().textos()?)
    }

    pub fn raid_soltar(&self, nodo: u32) -> R<()> {
        self.0.pedir(orden::RAID_SOLTAR, Escritor::default().u32(nodo), &[]).map(drop)
    }

    /// Suma un disco al grupo de un volumen armado; se borra entero.
    pub fn raid_agregar(&self, nodo: u32, disco: u32) -> R<()> {
        self.0.pedir(orden::RAID_AGREGAR, Escritor::default().u32(nodo).u32(disco), &[]).map(drop)
    }

    pub fn raid_sacar(&self, nodo: u32, miembro: u32) -> R<()> {
        self.0.pedir(orden::RAID_SACAR, Escritor::default().u32(nodo).u32(miembro), &[]).map(drop)
    }

    pub fn raid_comprobar(&self, nodo: u32, reparar: bool) -> R<()> {
        self.0.pedir(orden::RAID_COMPROBAR, Escritor::default().u32(nodo).u32(u32::from(reparar)), &[]).map(drop)
    }

    pub fn conectar(&self) -> R<Ancla> {
        Ok(Ancla::nueva(self.0.conectar_canal()?))
    }
}

/// Un tramo de un disco, por `ancla`. Los códigos de `ErrorBloques::Aparato`
/// son los de `Error`; `ultimo_fallo` guarda el texto completo.
pub struct Bloques<'a> {
    ancla: &'a Ancla,
    disco: u32,
    tamano: usize,
    primero: u64,
    cantidad: u64,
    fallo: Cell<Option<Fallo>>,
}

impl Bloques<'_> {
    pub fn ultimo_fallo(&self) -> Option<Fallo> {
        let f = self.fallo.take();
        self.fallo.set(f.clone());
        f
    }

    fn anotar(&self, f: Fallo) -> ErrorBloques {
        let e = ErrorBloques::Aparato(f.error as u64);
        self.fallo.set(Some(f));
        e
    }
}

impl AparatoBloques for Bloques<'_> {
    fn tamano_bloque(&self) -> usize {
        self.tamano
    }

    fn cantidad_bloques(&self) -> u64 {
        self.cantidad
    }

    fn leer(&mut self, bloque: u64, destino: &mut [u8]) -> Result<(), ErrorBloques> {
        comprobar_pedido(self.tamano, self.cantidad, bloque, destino.len())?;
        let mut lba = self.primero + bloque;
        for parte in destino.chunks_mut(MAX_BYTES) {
            let n = (parte.len() / self.tamano) as u32;
            let v = self
                .ancla
                .0
                .pedir(orden::LEER, Escritor::default().u32(self.disco).u64(lba).u32(n), &[])
                .map_err(|f| self.anotar(f))?;
            match v.lector().trozo() {
                Ok(datos) if datos.len() == parte.len() => parte.copy_from_slice(datos),
                _ => return Err(self.anotar(Fallo::nuevo(Error::FormatoInvalido, "ancla devolvió otra cantidad de bytes"))),
            }
            lba += u64::from(n);
        }
        Ok(())
    }

    fn escribir(&mut self, bloque: u64, origen: &[u8]) -> Result<(), ErrorBloques> {
        comprobar_pedido(self.tamano, self.cantidad, bloque, origen.len())?;
        let mut lba = self.primero + bloque;
        for parte in origen.chunks(MAX_BYTES) {
            self.ancla
                .0
                .pedir(orden::ESCRIBIR, Escritor::default().u32(self.disco).u64(lba).trozo(parte), &[])
                .map_err(|f| self.anotar(f))?;
            lba += (parte.len() / self.tamano) as u64;
        }
        Ok(())
    }

    fn vaciar(&mut self) -> Result<(), ErrorBloques> {
        self.ancla.0.pedir(orden::VACIAR, Escritor::default().u32(self.disco), &[]).map(drop).map_err(|f| self.anotar(f))
    }
}
