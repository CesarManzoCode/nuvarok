//! El cliente de las operaciones propias. Para leer y escribir lo que se arma
//! se usa `disco::Cliente` sobre otra conexión (`Cliente::como_disco`).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::mem::size_of;

use biblioteca as nv;
use capas::codec::{Escritor, Lector};
use capas::{Avance, Entrada, GrupoFirmware, TipoVolumen, VolumenFirmware, contenido, opciones, operacion};
use disco::{Peticion, Respuesta, bytes_de, leer};
use nv::canal::Adjunto;
use nv::{Canal, Error, Manija, Memoria};

/// Por qué falló una operación: el error y el texto completo del servicio.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ErrorCapas {
    pub error: Error,
    pub texto: String,
}

impl core::fmt::Display for ErrorCapas {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{} ({:?}): {}", self.error.nombre(), self.error, self.texto)
    }
}

impl From<Error> for ErrorCapas {
    fn from(error: Error) -> ErrorCapas {
        ErrorCapas { error, texto: String::from("fallo al hablar con el servicio capas") }
    }
}

type R<T> = Result<T, ErrorCapas>;

/// Una conexión con el servicio.
pub struct Cliente {
    canal: Canal,
    /// Cuánto se espera cada respuesta (formatear, derivar claves o crear un
    /// conjunto tardan).
    pub espera: nv::tiempo::Duracion,
}

impl Cliente {
    pub fn nuevo(canal: Canal) -> Cliente {
        Cliente { canal, espera: nv::tiempo::Duracion::desde_s(120) }
    }

    fn llamar(&self, operacion: u32, nodo: u32, opciones: u32, mut cuerpo: Escritor, adjunta: Option<&Manija>) -> R<Vec<u8>> {
        let mut bytes = Vec::with_capacity(12 + cuerpo.0.len());
        for v in [operacion, nodo, opciones] {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        bytes.extend_from_slice(&cuerpo.0);
        cripto::borrar(&mut cuerpo.0);
        let plazo = nv::tiempo::plazo_en(self.espera);
        let adjuntas: Vec<Adjunto<'_>> = adjunta.into_iter().map(Adjunto::igual).collect();
        let resultado = self.canal.llamar_con_capacidad(&bytes, &adjuntas, 48 * 1024, 4, plazo);
        cripto::borrar(&mut bytes);
        let mensaje = resultado?;
        let respuesta = leer::<Respuesta>(&mensaje.datos)?;
        let resto = mensaje.datos.get(size_of::<Respuesta>()..).ok_or(Error::FormatoInvalido)?.to_vec();
        if respuesta.estado == 0 {
            return Ok(resto);
        }
        let error = match nv::interfaz::resultado(i64::from(respuesta.estado)) {
            Err(e) => e,
            Ok(_) => Error::FormatoInvalido,
        };
        Err(ErrorCapas { error, texto: String::from_utf8_lossy(&resto).into_owned() })
    }

    fn id(&self, operacion: u32, nodo: u32, opciones: u32, cuerpo: Escritor, adjunta: Option<&Manija>) -> R<u32> {
        let r = self.llamar(operacion, nodo, opciones, cuerpo, adjunta)?;
        Ok(Lector(&r).u32()?)
    }

    fn hacer(&self, operacion: u32, nodo: u32, opciones: u32, cuerpo: Escritor) -> R<()> {
        self.llamar(operacion, nodo, opciones, cuerpo, None).map(|_| ())
    }

    /// Otra conexión, para entregársela a otro programa.
    pub fn conectar_canal(&self, solo_lectura: bool) -> R<Canal> {
        let (nuestro, suyo) = Canal::crear()?;
        let peticion = Peticion {
            operacion: disco::operacion::CONECTAR,
            opciones: if solo_lectura { disco::opciones::SOLO_LECTURA } else { 0 },
            ..Peticion::default()
        };
        let plazo = nv::tiempo::plazo_en(self.espera);
        let mensaje = self.canal.llamar_con_capacidad(bytes_de(&peticion), &[Adjunto::igual(&suyo)], 1024, 4, plazo)?;
        let respuesta = leer::<Respuesta>(&mensaje.datos)?;
        if respuesta.estado != 0 {
            return Err(Error::SinDerechos.into());
        }
        Ok(nuestro)
    }

    /// Otra conexión con el servicio para leer y escribir lo que ofrece, con el
    /// mismo cliente que el de `disco`.
    pub fn como_disco(&self, solo_lectura: bool) -> R<disco::Cliente> {
        let canal = self.conectar_canal(solo_lectura)?;
        Ok(if solo_lectura { disco::Cliente::nuevo_solo_lectura(canal) } else { disco::Cliente::nuevo(canal) })
    }

    /// Otra conexión para las operaciones propias.
    pub fn conectar(&self, solo_lectura: bool) -> R<Cliente> {
        Ok(Cliente::nuevo(self.conectar_canal(solo_lectura)?))
    }

    // --- Bases ----------------------------------------------------------------------------

    /// Un disco o una partición del servicio `disco`. Sin `escritura`, ni la
    /// conexión que se le entrega al servicio puede escribir.
    pub fn agregar_disco(&self, disco: &disco::Cliente, objetivo: disco::Objetivo, escritura: bool) -> R<u32> {
        let canal = disco.conectar_canal(!escritura)?;
        let mut c = Escritor::default();
        c.u32(capas::clase::DISCO);
        c.u32(objetivo.disco);
        c.u32(objetivo.particion.unwrap_or(disco::SIN_PARTICION));
        self.id(operacion::AGREGAR_BASE, 0, if escritura { opciones::ESCRITURA } else { 0 }, c, Some(&canal))
    }

    /// Los bloques `[desde, desde + cantidad)` de un almacén del servicio `usb`.
    pub fn agregar_usb(&self, usb: &usb::Cliente, id: u32, tamano_bloque: u32, desde: u64, cantidad: u64, escritura: bool) -> R<u32> {
        let canal = usb.conectar_canal()?;
        let mut c = Escritor::default();
        c.u32(capas::clase::USB);
        c.u32(id);
        c.u32(tamano_bloque);
        c.u64(desde);
        c.u64(cantidad);
        self.id(operacion::AGREGAR_BASE, 0, if escritura { opciones::ESCRITURA } else { 0 }, c, Some(&canal))
    }

    /// Un objeto de memoria como aparato de bloques.
    pub fn agregar_memoria(&self, memoria: &Memoria, tamano_bloque: u32, escritura: bool) -> R<u32> {
        let mut c = Escritor::default();
        c.u32(capas::clase::MEMORIA);
        c.u32(tamano_bloque);
        self.id(operacion::AGREGAR_BASE, 0, if escritura { opciones::ESCRITURA } else { 0 }, c, Some(memoria))
    }

    /// Cierra lo que sea el nodo (base, cifrado, conjunto, grupo o volumen);
    /// falla con `Ocupado` si tiene algo encima.
    pub fn cerrar(&self, nodo: u32) -> R<()> {
        self.hacer(operacion::CERRAR, nodo, 0, Escritor::default())
    }

    /// Todo lo que hay y qué está encima de qué.
    pub fn arbol(&self) -> R<Vec<Entrada>> {
        let r = self.llamar(operacion::ARBOL, 0, 0, Escritor::default(), None)?;
        let mut l = Lector(&r);
        let n = l.u32()?;
        let mut lista = Vec::new();
        for _ in 0..n {
            lista.push(Entrada {
                id: l.u32()?,
                clase: l.u32()?,
                tamano_bloque: l.u32()?,
                solo_lectura: l.u32()? != 0,
                bytes: l.u64()?,
                abajo: l.lista()?,
                encima: l.lista()?,
                nombre: l.texto()?,
                detalle: l.texto()?,
            });
        }
        Ok(lista)
    }

    /// Qué hay en un nodo: `contenido::*` y lo que dice de sí.
    pub fn reconocer(&self, nodo: u32) -> R<(u32, String)> {
        let r = self.llamar(operacion::RECONOCER, nodo, 0, Escritor::default(), None)?;
        let mut l = Lector(&r);
        let que = l.u32()?;
        let texto = l.texto()?;
        Ok((que, if que == contenido::NADA { format!("nada conocido {}", texto) } else { texto }))
    }

    /// El trabajo a ratos del nodo (reconstrucción, comprobación, mudanza).
    pub fn avance(&self, nodo: u32) -> R<Avance> {
        let r = self.llamar(operacion::AVANCE, nodo, 0, Escritor::default(), None)?;
        let mut l = Lector(&r);
        Ok(Avance { hecho: l.u64()?, total: l.u64()?, terminado: l.u32()? != 0 })
    }

    /// Lleva al medio todo, de arriba abajo.
    pub fn sincronizar(&self) -> R<()> {
        self.hacer(operacion::SINCRONIZAR, 0, 0, Escritor::default())
    }

    /// Cierra todo de arriba abajo y el servicio termina.
    pub fn apagar(&self) -> R<()> {
        self.hacer(operacion::APAGAR, 0, 0, Escritor::default())
    }

    // --- Cifrado --------------------------------------------------------------------------

    /// Escribe una cabecera LUKS2 en el nodo.
    pub fn cifrado_formatear(&self, nodo: u32, clave: &[u8], o: &capas::OpcionesCifrado) -> R<()> {
        let mut c = Escritor::con_capacidad(28 + clave.len());
        for v in [o.sector, o.memoria_kib, o.pasadas, o.carriles, o.datos_kib] {
            c.u32(v);
        }
        c.trozo(clave);
        self.hacer(operacion::CIFRADO_FORMATEAR, nodo, 0, c)
    }

    pub fn cifrado_abrir(&self, nodo: u32, clave: &[u8], solo_lectura: bool) -> R<u32> {
        let mut c = Escritor::con_capacidad(8 + clave.len());
        c.trozo(clave);
        let o = if solo_lectura { opciones::SOLO_LECTURA } else { 0 };
        self.id(operacion::CIFRADO_ABRIR, nodo, o, c, None)
    }

    fn dos_claves(&self, operacion: u32, nodo: u32, a: &[u8], b: &[u8]) -> R<()> {
        let mut c = Escritor::con_capacidad(16 + a.len() + b.len());
        c.trozo(a);
        c.trozo(b);
        self.hacer(operacion, nodo, 0, c)
    }

    pub fn cifrado_agregar_clave(&self, nodo: u32, clave: &[u8], nueva: &[u8]) -> R<()> {
        self.dos_claves(operacion::CIFRADO_AGREGAR_CLAVE, nodo, clave, nueva)
    }

    pub fn cifrado_quitar_clave(&self, nodo: u32, clave: &[u8]) -> R<()> {
        self.dos_claves(operacion::CIFRADO_QUITAR_CLAVE, nodo, clave, &[])
    }

    pub fn cifrado_cambiar_clave(&self, nodo: u32, vieja: &[u8], nueva: &[u8]) -> R<()> {
        self.dos_claves(operacion::CIFRADO_CAMBIAR_CLAVE, nodo, vieja, nueva)
    }

    // --- RAID -----------------------------------------------------------------------------

    /// Un conjunto nuevo. `trozo` en bytes (0: lo de siempre).
    pub fn raid_crear(&self, nombre: &str, nivel: u32, trozo: u32, miembros: &[u32], repuestos: &[u32]) -> R<u32> {
        let mut c = Escritor::default();
        c.texto(nombre);
        c.u32(nivel);
        c.u32(trozo);
        c.lista(miembros);
        c.lista(repuestos);
        self.id(operacion::RAID_CREAR, 0, 0, c, None)
    }

    pub fn raid_armar(&self, miembros: &[u32], incompleto: bool, solo_lectura: bool) -> R<u32> {
        let mut c = Escritor::default();
        c.lista(miembros);
        let mut o = 0;
        if incompleto {
            o |= opciones::INCOMPLETO;
        }
        if solo_lectura {
            o |= opciones::SOLO_LECTURA;
        }
        self.id(operacion::RAID_ARMAR, 0, o, c, None)
    }

    /// Los RAID del firmware que hay en los discos de esa conexión y los ya
    /// armados, y lo que no se pudo mirar.
    pub fn raid_firmware_ver(&self, disco: &disco::Cliente) -> R<(Vec<GrupoFirmware>, Vec<String>)> {
        let canal = disco.conectar_canal(true)?;
        let r = self.llamar(operacion::RAID_FIRMWARE_VER, 0, 0, Escritor::default(), Some(&canal))?;
        let mut l = Lector(&r);
        let mut grupos = Vec::new();
        for _ in 0..l.u32()? {
            let mut g = GrupoFirmware { formato: l.texto()?, discos: l.lista()?, repuestos: l.textos()?, fallo: l.texto()?, volumenes: Vec::new() };
            for _ in 0..l.u32()? {
                g.volumenes.push(VolumenFirmware {
                    nombre: l.texto()?,
                    nivel: l.texto()?,
                    bytes: l.u64()?,
                    nodo: l.u32()?,
                    solo_lectura: l.u32()? != 0,
                    estado: l.texto()?,
                    lugares: l.textos()?,
                    avance: Avance { hecho: l.u64()?, total: l.u64()?, terminado: l.u32()? != 0 },
                });
            }
            grupos.push(g);
        }
        Ok((grupos, l.textos()?))
    }

    /// Arma los volúmenes que hizo el firmware (Intel RST, DDF, Promise) en unos
    /// discos enteros: el de ese nombre o, si va vacío, todos. `opciones` son
    /// `INCOMPLETO`, `SOLO_LECTURA` y `FORZAR`. Van todos los discos del grupo,
    /// también los de repuesto.
    pub fn raid_firmware(&self, discos: &[u32], volumen: &str, opciones: u32) -> R<Vec<u32>> {
        let mut c = Escritor::default();
        c.lista(discos);
        c.texto(volumen);
        let r = self.llamar(operacion::RAID_FIRMWARE, 0, opciones, c, None)?;
        Ok(Lector(&r).lista()?)
    }

    pub fn raid_marcar_fallido(&self, conjunto: u32, miembro: u32) -> R<()> {
        let mut c = Escritor::default();
        c.u32(miembro);
        self.hacer(operacion::RAID_MARCAR_FALLIDO, conjunto, 0, c)
    }

    /// Saca del conjunto el miembro de esa posición; su nodo vuelve a quedar libre.
    pub fn raid_quitar(&self, conjunto: u32, miembro: u32) -> R<()> {
        let mut c = Escritor::default();
        c.u32(miembro);
        self.hacer(operacion::RAID_QUITAR, conjunto, 0, c)
    }

    /// Suma un nodo libre al conjunto. En uno del firmware el nodo es un disco
    /// entero y queda para todos los volúmenes de su grupo. Lo que tuviera se pierde.
    pub fn raid_agregar(&self, conjunto: u32, nodo: u32) -> R<()> {
        let mut c = Escritor::default();
        c.u32(nodo);
        self.hacer(operacion::RAID_AGREGAR, conjunto, 0, c)
    }

    pub fn raid_comprobar(&self, conjunto: u32, reparar: bool) -> R<()> {
        let o = if reparar { opciones::REPARAR } else { 0 };
        self.hacer(operacion::RAID_COMPROBAR, conjunto, o, Escritor::default())
    }

    pub fn raid_crecer(&self, conjunto: u32, nuevos: &[u32]) -> R<()> {
        let mut c = Escritor::default();
        c.lista(nuevos);
        self.hacer(operacion::RAID_CRECER, conjunto, 0, c)
    }

    // --- Volúmenes ------------------------------------------------------------------------

    /// Un grupo nuevo. `extension_kib` 0 es el tamaño de extensión de siempre.
    pub fn grupo_crear(&self, nombre: &str, extension_kib: u32, fisicos: &[u32]) -> R<u32> {
        let mut c = Escritor::default();
        c.texto(nombre);
        c.u32(extension_kib);
        c.lista(fisicos);
        self.id(operacion::GRUPO_CREAR, 0, 0, c, None)
    }

    pub fn grupo_abrir(&self, fisicos: &[u32], incompleto: bool, solo_lectura: bool) -> R<u32> {
        let mut c = Escritor::default();
        c.lista(fisicos);
        let mut o = 0;
        if incompleto {
            o |= opciones::INCOMPLETO;
        }
        if solo_lectura {
            o |= opciones::SOLO_LECTURA;
        }
        self.id(operacion::GRUPO_ABRIR, 0, o, c, None)
    }

    pub fn grupo_agregar_fisico(&self, grupo: u32, nodo: u32) -> R<()> {
        let mut c = Escritor::default();
        c.u32(nodo);
        self.hacer(operacion::GRUPO_AGREGAR_FISICO, grupo, 0, c)
    }

    pub fn grupo_quitar_fisico(&self, grupo: u32, nodo: u32) -> R<()> {
        let mut c = Escritor::default();
        c.u32(nodo);
        self.hacer(operacion::GRUPO_QUITAR_FISICO, grupo, 0, c)
    }

    /// Empieza a vaciar el físico `nodo`; sigue a ratos (`avance` del grupo).
    pub fn grupo_mover(&self, grupo: u32, nodo: u32) -> R<()> {
        let mut c = Escritor::default();
        c.u32(nodo);
        self.hacer(operacion::GRUPO_MOVER, grupo, 0, c)
    }

    pub fn volumen_crear(&self, grupo: u32, nombre: &str, bytes: u64, tipo: TipoVolumen) -> R<()> {
        let mut c = Escritor::default();
        c.texto(nombre);
        c.u64(bytes);
        let (t, a, b) = match &tipo {
            TipoVolumen::Lineal => (1, 0, 0),
            TipoVolumen::Franjas { franjas, trozo } => (2, *franjas, *trozo),
            TipoVolumen::Espejo { copias } => (3, *copias, 0),
            TipoVolumen::Delgado => (4, 0, 0),
            TipoVolumen::DelgadoEn { .. } => (5, 0, 0),
            TipoVolumen::Deposito { bytes_bloque } => (6, *bytes_bloque, 0),
            TipoVolumen::EspejoSinDiario { copias } => (7, *copias, 0),
        };
        for v in [t, a, b] {
            c.u32(v);
        }
        c.texto(match &tipo {
            TipoVolumen::DelgadoEn { deposito } => deposito,
            _ => "",
        });
        self.hacer(operacion::VOLUMEN_CREAR, grupo, 0, c)
    }

    fn sobre_volumen(&self, operacion: u32, grupo: u32, nombre: &str, otro: &str, bytes: u64) -> R<()> {
        let mut c = Escritor::default();
        c.texto(nombre);
        c.texto(otro);
        c.u64(bytes);
        self.hacer(operacion, grupo, 0, c)
    }

    pub fn volumen_borrar(&self, grupo: u32, nombre: &str) -> R<()> {
        self.sobre_volumen(operacion::VOLUMEN_BORRAR, grupo, nombre, "", 0)
    }

    pub fn volumen_renombrar(&self, grupo: u32, nombre: &str, nuevo: &str) -> R<()> {
        self.sobre_volumen(operacion::VOLUMEN_RENOMBRAR, grupo, nombre, nuevo, 0)
    }

    pub fn volumen_redimensionar(&self, grupo: u32, nombre: &str, bytes: u64) -> R<()> {
        self.sobre_volumen(operacion::VOLUMEN_REDIMENSIONAR, grupo, nombre, "", bytes)
    }

    pub fn volumen_instantanea(&self, grupo: u32, origen: &str, nombre: &str, bytes: u64) -> R<()> {
        self.sobre_volumen(operacion::VOLUMEN_INSTANTANEA, grupo, origen, nombre, bytes)
    }

    /// Devuelve el origen a como estaba cuando se tomó la instantánea.
    pub fn volumen_unir(&self, grupo: u32, instantanea: &str) -> R<()> {
        self.sobre_volumen(operacion::VOLUMEN_UNIR, grupo, instantanea, "", 0)
    }

    pub fn volumen_abrir(&self, grupo: u32, nombre: &str, solo_lectura: bool) -> R<u32> {
        let mut c = Escritor::default();
        c.texto(nombre);
        let o = if solo_lectura { opciones::SOLO_LECTURA } else { 0 };
        self.id(operacion::VOLUMEN_ABRIR, grupo, o, c, None)
    }
}
