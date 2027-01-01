//! Las operaciones sobre archivos y directorios: cada una comprueba los
//! permisos de la credencial de la conexión con las reglas de
//! `comun::archivos` (buscar en cada directorio de la ruta, leer, escribir,
//! crear y quitar entradas, bit pegajoso, cambiar dueño y permisos) antes de
//! tocar el formato. El formato nunca comprueba permisos de usuario.

use alloc::format;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::canal::ManijaRecibida;
use nv::interfaz::{TipoObjeto, derechos};
use nv::{Error, Memoria, Puerto};
use comun::archivos::{
    Acceso, Aparato, Atributos, CambioTramo, Cambios, Capacidades, Credencial, ErrorArchivos, Nodo, NodoNuevo, Permisos, TipoNodo,
    comprobar_cambios, comprobar_nombre, permisos_al_cambiar, permisos_al_cambiar_dueno, permite, propiedad_de_nodo_nuevo,
    comprobar_quitar_entrada, puede_crear_entrada, puede_enlazar,
    puede_cambiar_permisos,
};
use comun::bloques::ErrorBloques;

use crate::codec::{Escritor, Lector};
use crate::estado::{ArchivoAbierto, Asegurando, Ctx, Fallo, IdMontaje, Salida, Ubicacion};
use crate::nombres::{Camino, Modo, Recorrido};
use crate::paginas::{IdVolumen, Secuencia};
use crate::protocolo::{
    Configuracion, Peticion, POSICION_ACTUAL, POSICION_FIN, abrir, cambiar, desde, enlazar, escribir_atributos,
    escribir_credencial, escribir_info_volumen, leer_cambios, renombrar, resolver, tipo_a_u8, tipo_desde_u8, vaciar,
};
use crate::servicio::Servicio;

/// Bytes que se copian de una vez entre una memoria compartida y la caché.
const TROZO_MEMORIA: usize = 256 * 1024;

impl Servicio {
    pub(crate) fn comprobar_escritura(&self, montaje: IdMontaje) -> Result<(), ErrorArchivos> {
        match self.montajes.get(&montaje) {
            Some(m) if m.solo_lectura => Err(ErrorArchivos::SoloLectura),
            Some(_) => Ok(()),
            None => Err(ErrorArchivos::NodoInvalido),
        }
    }

    fn volumen_de(&self, montaje: IdMontaje) -> Result<IdVolumen, ErrorArchivos> {
        Ok(self.montajes.get(&montaje).ok_or(ErrorArchivos::NodoInvalido)?.volumen)
    }

    pub(crate) fn archivo(&self, c: &Ctx, id: u32) -> Result<&ArchivoAbierto, Fallo> {
        let conexion = self.conexiones.get(&c.clave).ok_or(Error::ManijaInvalida)?;
        Ok(conexion.archivos.get(&id).ok_or(Error::ManijaInvalida)?)
    }

    fn archivo_mut(&mut self, c: &Ctx, id: u32) -> Result<&mut ArchivoAbierto, Fallo> {
        let conexion = self.conexiones.get_mut(&c.clave).ok_or(Error::ManijaInvalida)?;
        Ok(conexion.archivos.get_mut(&id).ok_or(Error::ManijaInvalida)?)
    }

    /// Si `nombre` se puede crear en `dir`, de atributos `da`. Como en Linux, que
    /// ya esté gana al montaje de solo lectura y a la falta de permiso (E-481).
    fn exigir_lugar(&mut self, c: &Ctx, dir: Ubicacion, da: &Atributos, nombre: &[u8]) -> Result<(), ErrorArchivos> {
        comprobar_nombre(nombre)?;
        if da.tipo != TipoNodo::Directorio {
            return Err(ErrorArchivos::NoEsDirectorio);
        }
        let credencial = c.para(dir.montaje);
        let falta = match self.comprobar_escritura(dir.montaje) {
            Err(e) => e,
            Ok(()) if !puede_crear_entrada(da, &credencial) => ErrorArchivos::SinPermiso,
            // Si ya está lo dice el sistema de archivos al crearlo.
            Ok(()) => return Ok(()),
        };
        let esta = permite(da, &credencial, Acceso::EJECUTAR) && self.buscar_en(dir, nombre).is_ok();
        Err(if esta { ErrorArchivos::YaExiste } else { falta })
    }

    /// Crea un nodo en `dir` para la credencial de la conexión.
    pub(crate) fn crear_nodo(
        &mut self,
        c: &Ctx,
        dir: Ubicacion,
        nombre: &[u8],
        tipo: TipoNodo,
        permisos: Permisos,
    ) -> Result<Ubicacion, ErrorArchivos> {
        let da = self.atributos_en(dir)?;
        self.exigir_lugar(c, dir, &da, nombre)?;
        let (dueno, grupo, perm) = propiedad_de_nodo_nuevo(&da, &c.para(dir.montaje), tipo, permisos);
        let vid = self.volumen_de(dir.montaje)?;
        let h = self.hora;
        let vol = self.volumenes.get_mut(&vid).ok_or(ErrorArchivos::NodoInvalido)?;
        let fs = vol.volumen.como_sistema();
        fs.poner_hora(h);
        fs.poner_credencial(Some(c.para(dir.montaje)));
        let nodo = fs.crear(dir.nodo, nombre, &NodoNuevo { tipo, permisos: perm, dueno, grupo, aparato: None })?;
        Ok(Ubicacion { montaje: dir.montaje, nodo })
    }

    // ---- Abrir y cerrar --------------------------------------------------

    pub(crate) fn op_abrir(&mut self, c: &Ctx, p: &Peticion, l: &mut Lector<'_>) -> Result<Salida, Fallo> {
        let ruta = l.trozo()?.to_vec();
        self.contexto = Servicio::texto_ruta(&ruta);
        self.comprobar_sitio_para_abrir(c.clave)?;
        let base = self.base_de(c, p.manija)?;
        let o = p.opciones;
        let crear = o & abrir::CREAR != 0;
        let seguir = o & abrir::NO_SEGUIR == 0;
        let (u, creado) = match self.caminar(c.espacio, c, base, &ruta, Modo::Completo { seguir }) {
            Ok(Camino::Existe(u)) => {
                if crear && o & abrir::EXCLUSIVO != 0 {
                    return Err(ErrorArchivos::YaExiste.into());
                }
                (u, false)
            }
            Ok(Camino::Padre(..)) => return Err(ErrorArchivos::ArgumentoInvalido.into()),
            Err(ErrorArchivos::NoExiste) if crear => {
                if ruta.last() == Some(&b'/') {
                    return Err(ErrorArchivos::EsDirectorio.into());
                }
                let Some((dir, nombre, _)) = self.resolver_padre(c, base, &ruta)? else {
                    return Err(ErrorArchivos::EsDirectorio.into());
                };
                let permisos = Permisos::desde_bits((p.permisos & 0o7777) as u16);
                (self.crear_nodo(c, dir, &nombre, TipoNodo::Archivo, permisos)?, true)
            }
            Err(e) => return Err(e.into()),
        };
        let (id, a) = self.abrir_ubicacion(c, u, None, None, o, creado)?;
        let mut e = Escritor::nuevo();
        escribir_atributos(&mut e, &a);
        let mut s = Salida::con_cuerpo(e.en_bytes());
        s.respuesta.a = u64::from(id);
        Ok(s)
    }

    fn comprobar_sitio_para_abrir(&self, clave: u64) -> Result<(), Fallo> {
        let abiertos = self.conexiones.get(&clave).map(|x| x.archivos.len()).unwrap_or(0);
        if abiertos as u64 >= self.config.maximo_abiertos {
            return Err(Error::SinRecursos.into());
        }
        Ok(())
    }

    /// Abre un nodo ya encontrado (`o` = `abrir::*`): comprueba los permisos,
    /// trunca si se pide y lo anota en la conexión. `atributos` son los suyos,
    /// si se acaban de mirar; `dir`, el directorio en el que se encontró, si se
    /// sabe.
    fn abrir_ubicacion(
        &mut self,
        c: &Ctx,
        u: Ubicacion,
        dir: Option<Nodo>,
        atributos: Option<Atributos>,
        o: u32,
        creado: bool,
    ) -> Result<(u32, Atributos), Fallo> {
        self.comprobar_sitio_para_abrir(c.clave)?;
        let escribe = o & (abrir::ESCRIBIR | abrir::TRUNCAR | abrir::AGREGAR) != 0;
        let lee = o & abrir::LEER != 0;
        let mut a = match atributos {
            Some(a) => a,
            None => self.atributos_en(u)?,
        };
        if !creado {
            match a.tipo {
                TipoNodo::EnlaceSimbolico if o & resolver::PUNTO == 0 => {
                    return Err(ErrorArchivos::DemasiadosSimbolicos.into());
                }
                TipoNodo::Directorio => {
                    if escribe {
                        return Err(ErrorArchivos::EsDirectorio.into());
                    }
                    if lee && !permite(&a, &c.para(u.montaje), Acceso::LEER) {
                        return Err(ErrorArchivos::SinPermiso.into());
                    }
                }
                TipoNodo::Archivo => {
                    if o & abrir::DIRECTORIO != 0 {
                        return Err(ErrorArchivos::NoEsDirectorio.into());
                    }
                    if lee && !permite(&a, &c.para(u.montaje), Acceso::LEER) {
                        return Err(ErrorArchivos::SinPermiso.into());
                    }
                    if escribe {
                        if !permite(&a, &c.para(u.montaje), Acceso::ESCRIBIR) {
                            return Err(ErrorArchivos::SinPermiso.into());
                        }
                        self.comprobar_escritura(u.montaje)?;
                    }
                }
                _ => {
                    if o & abrir::DIRECTORIO != 0 {
                        return Err(ErrorArchivos::NoEsDirectorio.into());
                    }
                    if lee || escribe {
                        return Err(ErrorArchivos::NoSoportado.into());
                    }
                }
            }
        }
        if o & abrir::DIRECTORIO != 0 && a.tipo != TipoNodo::Directorio {
            return Err(ErrorArchivos::NoEsDirectorio.into());
        }
        let vid = self.volumen_de(u.montaje)?;
        if o & abrir::TRUNCAR != 0 && !creado && a.tipo == TipoNodo::Archivo {
            self.sincronizar_mapeos_de(vid, u.nodo);
            let (h, ns) = (self.hora, self.ahora_ns);
            let vol = self.volumenes.get_mut(&vid).ok_or(ErrorArchivos::NodoInvalido)?;
            self.paginas.escritor = Some(c.para(u.montaje));
            self.paginas.truncar(vid, vol.volumen.como_sistema(), u.nodo, 0, h, ns)?;
            self.ajustar_mapeos_de(vid, u.nodo, 0, true);
            self.invalidar_mapeos_rango(vid, u.nodo, 0, u64::MAX);
            a = self.atributos_en(u)?;
        }
        self.abrir_nodo(u);
        let conexion = self.conexiones.get_mut(&c.clave).ok_or(Error::ManijaInvalida)?;
        let id = conexion.siguiente;
        conexion.siguiente += 1;
        conexion.archivos.insert(
            id,
            ArchivoAbierto {
                ubicacion: u,
                dir,
                volumen: vid,
                leer: lee,
                escribir: escribe,
                agregar: o & abrir::AGREGAR != 0,
                directorio: a.tipo == TipoNodo::Directorio,
                posicion: 0,
                posicion_dir: 0,
                secuencia: Secuencia::default(),
                regular: a.tipo == TipoNodo::Archivo,
            },
        );
        Ok((id, a))
    }

    // ---- Lo que usa quien arma su propio árbol de nombres ----------------

    pub(crate) fn op_resolver(&mut self, c: &Ctx, p: &Peticion, l: &mut Lector<'_>) -> Result<Salida, Fallo> {
        let ruta = l.trozo()?.to_vec();
        self.contexto = Servicio::texto_ruta(&ruta);
        let o = p.opciones;
        if o & resolver::COMPROBAR != 0 {
            for _ in 0..l.u32()? {
                let (abierto, base) = (l.u32()?, l.u32()?);
                let en = l.trozo()?;
                let u = self.archivo(c, abierto)?.ubicacion;
                if !self.sigue_en(c, u, base, en)? {
                    let a = self.atributos_en(u)?;
                    return self.salida_resuelto(resolver::MOVIDO, u, &a, 0, 0, &[]);
                }
            }
        }
        // Con la ruta vacía, la base es el propio archivo (sea del tipo que sea).
        let recorrido = if ruta.is_empty() && p.manija != 0 {
            let f = self.archivo(c, p.manija)?;
            let (en, dir) = (f.ubicacion, f.dir);
            let atributos = self.atributos_en(en)?;
            if atributos.tipo == TipoNodo::EnlaceSimbolico {
                Recorrido::Enlace { en, dir, atributos, recorridos: 0 }
            } else {
                Recorrido::Llego { en, dir, atributos: Some(atributos), recorridos: 0 }
            }
        } else {
            let base = self.base_de(c, p.manija)?;
            self.recorrer_sin_seguir(c, true, base, &ruta)?
        };
        let abre = o & resolver::ABRIR != 0;
        let mut manija = 0u32;
        let mut destino = Vec::new();
        let (codigo, u, a, recorridos) = match recorrido {
            Recorrido::Llego { en, dir, atributos, recorridos } => {
                if o & abrir::CREAR != 0 && o & abrir::EXCLUSIVO != 0 {
                    return Err(ErrorArchivos::YaExiste.into());
                }
                let mut a = match atributos {
                    Some(a) => a,
                    None => self.atributos_en(en)?,
                };
                if abre && (o & resolver::PUNTO != 0 || matches!(a.tipo, TipoNodo::Archivo | TipoNodo::Directorio)) {
                    (manija, a) = self.abrir_ubicacion(c, en, dir, Some(a), o, false)?;
                }
                (resolver::LLEGO, en, a, recorridos)
            }
            Recorrido::Enlace { en, dir, atributos, recorridos } => {
                destino = self.leer_enlace(en)?;
                let mut a = atributos;
                let partes = ruta.split(|b| *b == b'/').filter(|x| !x.is_empty()).count();
                let pedido = resolver::PUNTO | abrir::NO_SEGUIR;
                if abre && o & pedido == pedido && recorridos == partes as u64 {
                    (manija, a) = self.abrir_ubicacion(c, en, dir, Some(a), o, false)?;
                }
                (resolver::ENLACE, en, a, recorridos)
            }
            Recorrido::Falta { dir, atributos, nombre, recorridos } => {
                if abre && o & abrir::CREAR != 0 {
                    if ruta.last() == Some(&b'/') {
                        return Err(ErrorArchivos::EsDirectorio.into());
                    }
                    self.comprobar_sitio_para_abrir(c.clave)?;
                    let permisos = Permisos::desde_bits((p.permisos & 0o7777) as u16);
                    let nuevo = self.crear_nodo(c, dir, &nombre, TipoNodo::Archivo, permisos)?;
                    let a;
                    (manija, a) = self.abrir_ubicacion(c, nuevo, Some(dir.nodo), None, o, true)?;
                    (resolver::CREADO, nuevo, a, recorridos + 1)
                } else {
                    (resolver::FALTA, dir, atributos, recorridos)
                }
            }
        };
        self.salida_resuelto(codigo, u, &a, recorridos, manija, &destino)
    }

    /// La respuesta de `RESOLVER`.
    fn salida_resuelto(
        &self,
        codigo: u32,
        u: Ubicacion,
        a: &Atributos,
        recorridos: u64,
        manija: u32,
        destino: &[u8],
    ) -> Result<Salida, Fallo> {
        let vid = self.volumen_de(u.montaje)?;
        let mut e = Escritor::nuevo();
        escribir_atributos(&mut e, a);
        e.u32(manija);
        e.trozo(destino);
        let mut s = Salida::con_cuerpo(e.en_bytes());
        s.respuesta.cantidad = codigo;
        s.respuesta.a = recorridos;
        s.respuesta.b = u64::from(vid);
        s.respuesta.detalle = self.version_de(vid, u.nodo);
        Ok(s)
    }

    /// Si lo abierto en `u` es lo que hay en `ruta` (vacía = la propia base), se
    /// pueda o no recorrer con los permisos de quien pide: solo dice sí o no. Lo
    /// que ya no tiene ningún nombre no pudo irse a otro sitio.
    fn sigue_en(&mut self, c: &Ctx, u: Ubicacion, base: u32, ruta: &[u8]) -> Result<bool, Fallo> {
        let vid = self.volumen_de(u.montaje)?;
        if self.volumenes.get(&vid).and_then(|v| v.abiertos.get(&u.nodo)).is_some_and(|a| a.huerfano) {
            return Ok(true);
        }
        if ruta.is_empty() && base != 0 {
            return Ok(self.archivo(c, base)?.ubicacion == u);
        }
        let desde = self.base_de(c, base)?;
        match self.recorrer_sin_seguir(c, false, desde, ruta) {
            Ok(Recorrido::Llego { en, .. }) => Ok(en == u),
            Err(e @ ErrorArchivos::Bloques(ErrorBloques::Pendiente)) => Err(e.into()),
            _ => Ok(false),
        }
    }

    pub(crate) fn op_ubicar(&mut self, c: &Ctx, p: &Peticion, l: &mut Lector<'_>) -> Result<Salida, Fallo> {
        let ruta = l.trozo()?.to_vec();
        self.contexto = Servicio::texto_ruta(&ruta);
        let f = self.archivo(c, p.manija)?;
        let (u, dir, directorio) = (f.ubicacion, f.dir, f.directorio);
        let base = p.a as u32;
        let raiz = if ruta.is_empty() && base != 0 {
            self.archivo(c, base)?.ubicacion
        } else {
            let desde = self.base_de(c, base)?;
            match self.recorrer_sin_seguir(c, false, desde, &ruta) {
                Ok(Recorrido::Llego { en, .. }) => en,
                Err(e @ (ErrorArchivos::Corrupto { .. } | ErrorArchivos::Bloques(_))) => return Err(e.into()),
                // Por dónde falla no se dice: no se miraron los permisos.
                _ => return Err(ErrorArchivos::NoExiste.into()),
            }
        };
        let camino = if directorio || u == raiz {
            self.camino_desde(raiz, u)?
        } else {
            let en = Ubicacion { montaje: u.montaje, nodo: dir.ok_or(ErrorArchivos::NoExiste)? };
            // Con varios nombres no se sabe por cuál se abrió.
            if self.atributos_en(u)?.enlaces > 1 {
                return Err(ErrorArchivos::NoExiste.into());
            }
            let nombre = match self.nombre_en(en, u.nodo) {
                Err(ErrorArchivos::NodoInvalido | ErrorArchivos::NoEsDirectorio) => {
                    return Err(ErrorArchivos::NoExiste.into());
                }
                r => r?,
            };
            let mut camino = self.camino_desde(raiz, en)?;
            if !camino.is_empty() {
                camino.push(b'/');
            }
            camino.extend_from_slice(&nombre);
            camino
        };
        let mut e = Escritor::nuevo();
        e.trozo(&camino);
        Ok(Salida::con_cuerpo(e.en_bytes()))
    }

    pub(crate) fn op_ceder(&mut self, c: &Ctx, p: &Peticion) -> Result<Salida, Fallo> {
        self.archivo(c, p.manija)?;
        let sin_recibir = self.cesiones.values().filter(|(conexion, _)| *conexion == c.clave).count();
        if sin_recibir as u64 >= self.config.maximo_abiertos {
            return Err(Error::SinRecursos.into());
        }
        // Un objeto que solo sirve para reconocerlo: su identificador no se
        // repite nunca, y el núcleo no deja tener una manija suya a quien no se
        // la dieron.
        let prenda = Puerto::crear()?;
        self.cesiones.insert(prenda.info()?.id, (c.clave, p.manija));
        let mut s = Salida::vacia();
        s.manijas.push(prenda.into());
        Ok(s)
    }

    pub(crate) fn op_recibir(&mut self, c: &Ctx, manijas: &mut Vec<ManijaRecibida>) -> Result<Salida, Fallo> {
        let recibida = manijas.pop().ok_or(Error::ArgumentoInvalido)?;
        if recibida.tipo != Some(TipoObjeto::Puerto) {
            return Err(Error::TipoIncorrecto.into());
        }
        self.comprobar_sitio_para_abrir(c.clave)?;
        let prenda = recibida.manija.info()?.id;
        let (de, abierto) = self.cesiones.remove(&prenda).ok_or(Error::ManijaInvalida)?;
        let f = self.conexiones.get(&de).and_then(|x| x.archivos.get(&abierto)).ok_or(Error::ManijaInvalida)?;
        let (alli, dir, volumen, directorio, regular) = (f.ubicacion, f.dir, f.volumen, f.directorio, f.regular);
        let montaje = self.montaje_para(c, alli, directorio, dir)?;
        let ubicacion = Ubicacion { montaje, nodo: alli.nodo };
        self.abrir_nodo(ubicacion);
        let conexion = self.conexiones.get_mut(&c.clave).ok_or(Error::ManijaInvalida)?;
        let id = conexion.siguiente;
        conexion.siguiente += 1;
        conexion.archivos.insert(
            id,
            ArchivoAbierto {
                ubicacion,
                dir,
                volumen,
                leer: false,
                escribir: false,
                agregar: false,
                directorio,
                posicion: 0,
                posicion_dir: 0,
                secuencia: Secuencia::default(),
                regular,
            },
        );
        Ok(Salida::con_a(u64::from(id)))
    }

    /// Lo cedido sin recibir deja de valer al cerrarse (`None` = todo lo de la
    /// conexión).
    pub(crate) fn olvidar_cesiones(&mut self, conexion: u64, abierto: Option<u32>) {
        self.cesiones.retain(|_, (de, id)| *de != conexion || abierto.is_some_and(|a| a != *id));
    }

    pub(crate) fn op_crear_nodo(&mut self, c: &Ctx, p: &Peticion, l: &mut Lector<'_>) -> Result<Salida, Fallo> {
        let ruta = l.trozo()?.to_vec();
        self.contexto = Servicio::texto_ruta(&ruta);
        let tipo = tipo_desde_u8(u8::try_from(p.opciones).map_err(|_| Error::ArgumentoInvalido)?)?;
        let (capacidad, es_aparato) = match tipo {
            TipoNodo::Tuberia => (Capacidades::TUBERIAS, false),
            TipoNodo::Enchufe => (Capacidades::ENCHUFES, false),
            TipoNodo::AparatoCaracteres | TipoNodo::AparatoBloques => (Capacidades::APARATOS, true),
            _ => return Err(Error::ArgumentoInvalido.into()),
        };
        let base = self.base_de(c, p.manija)?;
        let Some((dir, nombre, barra)) = self.resolver_padre(c, base, &ruta)? else {
            return Err(ErrorArchivos::YaExiste.into());
        };
        if barra {
            return Err(ErrorArchivos::NoExiste.into());
        }
        let da = self.atributos_en(dir)?;
        self.exigir_lugar(c, dir, &da, &nombre)?;
        if es_aparato && !c.para(dir.montaje).todos_los_permisos {
            let esta = self.buscar_en(dir, &nombre).is_ok();
            return Err(if esta { ErrorArchivos::YaExiste } else { ErrorArchivos::NoPermitido }.into());
        }
        let permisos = Permisos::desde_bits((p.permisos & 0o7777) as u16);
        let (dueno, grupo, permisos) = propiedad_de_nodo_nuevo(&da, &c.para(dir.montaje), tipo, permisos);
        let aparato = es_aparato.then_some(Aparato { mayor: p.a as u32, menor: p.b as u32 });
        let vid = self.volumen_de(dir.montaje)?;
        let h = self.hora;
        let vol = self.volumenes.get_mut(&vid).ok_or(ErrorArchivos::NodoInvalido)?;
        if !vol.caps.contiene(capacidad) {
            return Err(ErrorArchivos::NoSoportado.into());
        }
        let fs = vol.volumen.como_sistema();
        fs.poner_hora(h);
        fs.poner_credencial(Some(c.para(dir.montaje)));
        fs.crear(dir.nodo, &nombre, &NodoNuevo { tipo, permisos, dueno, grupo, aparato })?;
        Ok(Salida::vacia())
    }

    /// Un nombre que no está en `dir`, para lo que solo lo tiene un momento.
    fn nombre_de_paso(&mut self, dir: Ubicacion) -> Result<Vec<u8>, ErrorArchivos> {
        loop {
            let nombre = format!(".nuvarok-paso-{}", self.siguiente_paso).into_bytes();
            self.siguiente_paso += 1;
            match self.buscar_en(dir, &nombre) {
                Ok(_) => continue,
                Err(ErrorArchivos::NoExiste) => return Ok(nombre),
                Err(e) => return Err(e),
            }
        }
    }

    pub(crate) fn op_crear_sin_nombre(&mut self, c: &Ctx, p: &Peticion, l: &mut Lector<'_>) -> Result<Salida, Fallo> {
        let ruta = l.trozo()?.to_vec();
        self.contexto = Servicio::texto_ruta(&ruta);
        let base = self.base_de(c, p.manija)?;
        let dir = self.resolver(c, base, &ruta, true)?;
        let vid = self.volumen_de(dir.montaje)?;
        let caps = self.volumenes.get(&vid).map(|v| v.caps).unwrap_or(Capacidades::NINGUNA);
        if !caps.contiene(Capacidades::BORRAR_ABIERTOS | Capacidades::REVIVIR_HUERFANOS) {
            return Err(ErrorArchivos::NoSoportado.into());
        }
        self.comprobar_sitio_para_abrir(c.clave)?;
        // El formato solo sabe crear con nombre: nace con uno y lo pierde ya
        // abierto, sin que nadie se atienda entre medias.
        let nombre = self.nombre_de_paso(dir)?;
        let permisos = Permisos::desde_bits((p.permisos & 0o7777) as u16);
        let u = self.crear_nodo(c, dir, &nombre, TipoNodo::Archivo, permisos)?;
        let abierto = self.abrir_ubicacion(c, u, None, None, abrir::LEER | abrir::ESCRIBIR, true);
        let h = self.hora;
        let vol = self.volumenes.get_mut(&vid).ok_or(ErrorArchivos::NodoInvalido)?;
        let fs = vol.volumen.como_sistema();
        fs.poner_hora(h);
        fs.poner_credencial(Some(c.para(dir.montaje)));
        let d = fs.desenlazar(dir.nodo, &nombre)?;
        self.tras_desenlace(vid, d.nodo, d.enlaces_restantes);
        let (id, _) = abierto?;
        let a = self.atributos_en(u)?;
        let mut e = Escritor::nuevo();
        escribir_atributos(&mut e, &a);
        let mut s = Salida::con_cuerpo(e.en_bytes());
        s.respuesta.a = u64::from(id);
        Ok(s)
    }

    pub(crate) fn op_cerrar(&mut self, c: &Ctx, p: &Peticion) -> Result<Salida, Fallo> {
        let conexion = self.conexiones.get_mut(&c.clave).ok_or(Error::ManijaInvalida)?;
        let f = conexion.archivos.remove(&p.manija).ok_or(Error::ManijaInvalida)?;
        self.soltar_candados(c.clave, Some(p.manija));
        self.olvidar_cesiones(c.clave, Some(p.manija));
        self.cerrar_nodo(f.ubicacion);
        Ok(Salida::vacia())
    }

    // ---- Contenido -------------------------------------------------------

    fn leer_bytes(&mut self, c: &Ctx, id: u32, pos_pedida: u64, destino: &mut [u8]) -> Result<usize, Fallo> {
        let (vid, nodo, leer, regular, directorio, pos) = {
            let f = self.archivo(c, id)?;
            let pos = if pos_pedida == POSICION_ACTUAL { f.posicion } else { pos_pedida };
            (f.volumen, f.ubicacion.nodo, f.leer, f.regular, f.directorio, pos)
        };
        if directorio {
            return Err(ErrorArchivos::EsDirectorio.into());
        }
        if !regular {
            return Err(ErrorArchivos::ArgumentoInvalido.into());
        }
        if !leer {
            return Err(ErrorArchivos::SinPermiso.into());
        }
        self.sincronizar_mapeos_de(vid, nodo);
        let conexion = self.conexiones.get_mut(&c.clave).ok_or(Error::ManijaInvalida)?;
        let f = conexion.archivos.get_mut(&id).ok_or(Error::ManijaInvalida)?;
        let vol = self.volumenes.get_mut(&vid).ok_or(ErrorArchivos::NodoInvalido)?;
        let n = self.paginas.leer(vid, vol.volumen.como_sistema(), nodo, pos, destino, &mut f.secuencia)?;
        if pos_pedida == POSICION_ACTUAL {
            f.posicion = pos + n as u64;
        }
        Ok(n)
    }

    /// Escribe y dice cuántos bytes y dónde quedó el final de lo escrito.
    fn escribir_bytes(&mut self, c: &Ctx, id: u32, pos_pedida: u64, datos: &[u8]) -> Result<(usize, u64), Fallo> {
        let (vid, nodo, escribir, regular, directorio, agregar, montaje, posicion) = {
            let f = self.archivo(c, id)?;
            (f.volumen, f.ubicacion.nodo, f.escribir, f.regular, f.directorio, f.agregar, f.ubicacion.montaje, f.posicion)
        };
        if directorio {
            return Err(ErrorArchivos::EsDirectorio.into());
        }
        if !regular {
            return Err(ErrorArchivos::ArgumentoInvalido.into());
        }
        if !escribir {
            return Err(ErrorArchivos::SinPermiso.into());
        }
        self.comprobar_escritura(montaje)?;
        self.sincronizar_mapeos_de(vid, nodo);
        let (h, ns) = (self.hora, self.ahora_ns);
        let vol = self.volumenes.get_mut(&vid).ok_or(ErrorArchivos::NodoInvalido)?;
        let fs = vol.volumen.como_sistema();
        let pos = if agregar || pos_pedida == POSICION_FIN {
            self.paginas.tamano(vid, fs, nodo)?
        } else if pos_pedida == POSICION_ACTUAL {
            posicion
        } else {
            pos_pedida
        };
        self.paginas.escritor = Some(c.para(montaje));
        let n = self.paginas.escribir(vid, fs, nodo, pos, datos, h, ns)?;
        let fin = pos + n as u64;
        if n > 0 {
            self.ajustar_mapeos_de(vid, nodo, fin, false);
            self.invalidar_mapeos_rango(vid, nodo, pos, n as u64);
        }
        if pos_pedida == POSICION_ACTUAL || (agregar && pos_pedida != POSICION_FIN) {
            self.archivo_mut(c, id)?.posicion = fin;
        }
        Ok((n, fin))
    }

    pub(crate) fn op_leer(&mut self, c: &Ctx, p: &Peticion) -> Result<Salida, Fallo> {
        let largo = (p.b as usize).min(crate::protocolo::MAX_DATOS);
        let mut datos = vec![0u8; largo];
        let n = self.leer_bytes(c, p.manija, p.a, &mut datos)?;
        datos.truncate(n);
        let mut s = Salida::con_a(n as u64);
        s.cuerpo = datos;
        let f = self.archivo(c, p.manija)?;
        s.respuesta.detalle = self.version_de(f.volumen, f.ubicacion.nodo);
        Ok(s)
    }

    pub(crate) fn op_escribir(&mut self, c: &Ctx, p: &Peticion, l: &mut Lector<'_>) -> Result<Salida, Fallo> {
        let datos = l.resto();
        if datos.len() > crate::protocolo::MAX_DATOS {
            return Err(Error::ArgumentoInvalido.into());
        }
        let (n, fin) = self.escribir_bytes(c, p.manija, p.a, datos)?;
        let mut s = Salida::con_a(n as u64);
        s.respuesta.b = fin;
        Ok(s)
    }

    fn memoria_adjunta(manijas: &mut Vec<ManijaRecibida>) -> Result<(Memoria, u32), Fallo> {
        let recibida = manijas.pop().ok_or(Error::ArgumentoInvalido)?;
        if recibida.tipo != Some(TipoObjeto::Memoria) {
            return Err(Error::TipoIncorrecto.into());
        }
        let derechos = recibida.derechos;
        Ok((Memoria::desde_manija(recibida.manija), derechos))
    }

    pub(crate) fn op_leer_memoria(
        &mut self,
        c: &Ctx,
        p: &Peticion,
        manijas: &mut Vec<ManijaRecibida>,
    ) -> Result<Salida, Fallo> {
        let (memoria, d) = Servicio::memoria_adjunta(manijas)?;
        if d & derechos::ESCRIBIR == 0 {
            return Err(Error::SinDerechos.into());
        }
        let r = self.leer_a_memoria(c, p, &memoria);
        // Si hay que repetir la petición, la memoria tiene que seguir en ella.
        manijas.push(ManijaRecibida { manija: memoria.en_manija(), tipo: Some(TipoObjeto::Memoria), derechos: d });
        r
    }

    fn leer_a_memoria(&mut self, c: &Ctx, p: &Peticion, memoria: &Memoria) -> Result<Salida, Fallo> {
        let total = p.b as usize;
        let mut buf = vec![0u8; total.min(TROZO_MEMORIA)];
        let mut hecho = 0usize;
        let mut pos = p.a;
        while hecho < total {
            let trozo = (total - hecho).min(TROZO_MEMORIA);
            let n = self.leer_bytes(c, p.manija, pos, &mut buf[..trozo])?;
            if n == 0 {
                break;
            }
            memoria.escribir(p.c + hecho as u64, &buf[..n])?;
            hecho += n;
            if pos != POSICION_ACTUAL {
                pos += n as u64;
            }
            if n < trozo {
                break;
            }
        }
        Ok(Salida::con_a(hecho as u64))
    }

    pub(crate) fn op_escribir_memoria(
        &mut self,
        c: &Ctx,
        p: &Peticion,
        manijas: &mut Vec<ManijaRecibida>,
    ) -> Result<Salida, Fallo> {
        let (memoria, d) = Servicio::memoria_adjunta(manijas)?;
        if d & derechos::LEER == 0 {
            return Err(Error::SinDerechos.into());
        }
        let total = p.b as usize;
        let mut buf = vec![0u8; total.min(TROZO_MEMORIA)];
        let mut hecho = 0usize;
        let mut pos = p.a;
        let mut fin = 0u64;
        while hecho < total {
            let trozo = (total - hecho).min(TROZO_MEMORIA);
            memoria.leer(p.c + hecho as u64, &mut buf[..trozo])?;
            let n;
            (n, fin) = self.escribir_bytes(c, p.manija, pos, &buf[..trozo])?;
            hecho += n;
            if pos != POSICION_ACTUAL && pos != POSICION_FIN {
                pos += n as u64;
            }
            if n < trozo {
                break;
            }
        }
        let mut s = Salida::con_a(hecho as u64);
        s.respuesta.b = fin;
        Ok(s)
    }

    pub(crate) fn op_posicion(&mut self, c: &Ctx, p: &Peticion) -> Result<Salida, Fallo> {
        let (vid, nodo, regular, actual) = {
            let f = self.archivo(c, p.manija)?;
            (f.volumen, f.ubicacion.nodo, f.regular, f.posicion)
        };
        if !regular {
            return Err(ErrorArchivos::ArgumentoInvalido.into());
        }
        let desplazamiento = p.a as i64;
        let base = match p.opciones {
            desde::INICIO => 0i64,
            desde::ACTUAL => actual as i64,
            desde::FINAL => {
                let vol = self.volumenes.get_mut(&vid).ok_or(ErrorArchivos::NodoInvalido)?;
                self.paginas.tamano(vid, vol.volumen.como_sistema(), nodo)? as i64
            }
            _ => return Err(Error::ArgumentoInvalido.into()),
        };
        let nueva = base.checked_add(desplazamiento).filter(|v| *v >= 0).ok_or(ErrorArchivos::ArgumentoInvalido)?;
        self.archivo_mut(c, p.manija)?.posicion = nueva as u64;
        Ok(Salida::con_a(nueva as u64))
    }

    pub(crate) fn op_buscar_datos(&mut self, c: &Ctx, p: &Peticion) -> Result<Salida, Fallo> {
        let (vid, nodo, regular) = {
            let f = self.archivo(c, p.manija)?;
            (f.volumen, f.ubicacion.nodo, f.regular)
        };
        if !regular {
            return Err(ErrorArchivos::ArgumentoInvalido.into());
        }
        // Lo escrito en un mapeo pasa antes a la caché, donde queda sucio.
        self.sincronizar_mapeos_de(vid, nodo);
        let vol = self.volumenes.get_mut(&vid).ok_or(ErrorArchivos::NodoInvalido)?;
        let hallado = self.paginas.buscar_datos(vid, vol.volumen.como_sistema(), nodo, p.a, p.opciones != 0)?;
        let mut s = Salida::con_a(hallado.unwrap_or(0));
        s.respuesta.b = u64::from(hallado.is_some());
        Ok(s)
    }

    pub(crate) fn op_cambiar_tramo(&mut self, c: &Ctx, p: &Peticion) -> Result<Salida, Fallo> {
        let (u, vid, escribe, regular) = {
            let f = self.archivo(c, p.manija)?;
            (f.ubicacion, f.volumen, f.escribir, f.regular)
        };
        if !escribe || !regular {
            return Err(ErrorArchivos::ArgumentoInvalido.into());
        }
        let cambio = match p.opciones {
            0 => CambioTramo::Perforar,
            1 => CambioTramo::Quitar,
            2 => CambioTramo::Insertar,
            _ => return Err(ErrorArchivos::ArgumentoInvalido.into()),
        };
        self.comprobar_escritura(u.montaje)?;
        // Todo lo pendiente va antes al formato: lo que este mueve es lo de ahora.
        self.vaciar_nodo_completo(vid, u.nodo)?;
        let h = self.hora;
        let vol = self.volumenes.get_mut(&vid).ok_or(ErrorArchivos::NodoInvalido)?;
        let fs = vol.volumen.como_sistema();
        fs.poner_hora(h);
        fs.poner_credencial(Some(c.para(u.montaje)));
        fs.cambiar_tramo(u.nodo, cambio, p.a, p.b)?;
        // La copia de la caché y de los mapeos ya no vale.
        self.paginas.olvidar_nodo(vid, u.nodo);
        let tamano = self.atributos_en(u)?.tamano;
        self.ajustar_mapeos_de(vid, u.nodo, tamano, true);
        let largo = if cambio == CambioTramo::Perforar { p.b } else { u64::MAX };
        self.invalidar_mapeos_rango(vid, u.nodo, p.a, largo);
        Ok(Salida::con_a(tamano))
    }

    pub(crate) fn op_banderas(&mut self, c: &Ctx, p: &Peticion) -> Result<Salida, Fallo> {
        let (u, vid) = {
            let f = self.archivo(c, p.manija)?;
            (f.ubicacion, f.volumen)
        };
        if p.opciones != 0 {
            self.comprobar_escritura(u.montaje)?;
            let a = self.atributos_en(u)?;
            if !puede_cambiar_permisos(&a, &c.para(u.montaje)) {
                return Err(ErrorArchivos::NoPermitido.into());
            }
        }
        let h = self.hora;
        let vol = self.volumenes.get_mut(&vid).ok_or(ErrorArchivos::NodoInvalido)?;
        let fs = vol.volumen.como_sistema();
        if p.opciones != 0 {
            fs.poner_hora(h);
            fs.poner_credencial(Some(c.para(u.montaje)));
            fs.fijar_banderas(u.nodo, p.a as u32)?;
        }
        let (banderas, proyecto) = fs.banderas(u.nodo)?;
        let mut s = Salida::con_a(u64::from(banderas));
        s.respuesta.b = u64::from(proyecto);
        Ok(s)
    }

    // ---- Atributos -------------------------------------------------------

    fn salida_atributos(a: &Atributos) -> Salida {
        let mut e = Escritor::nuevo();
        escribir_atributos(&mut e, a);
        Salida::con_cuerpo(e.en_bytes())
    }

    pub(crate) fn op_atributos(&mut self, c: &Ctx, p: &Peticion) -> Result<Salida, Fallo> {
        let u = self.archivo(c, p.manija)?.ubicacion;
        let a = self.atributos_en(u)?;
        Ok(Servicio::salida_atributos(&a))
    }

    pub(crate) fn op_atributos_ruta(&mut self, c: &Ctx, p: &Peticion, l: &mut Lector<'_>) -> Result<Salida, Fallo> {
        let ruta = l.trozo()?.to_vec();
        self.contexto = Servicio::texto_ruta(&ruta);
        let base = self.base_de(c, p.manija)?;
        let u = self.resolver(c, base, &ruta, p.opciones & abrir::NO_SEGUIR == 0)?;
        let a = self.atributos_en(u)?;
        Ok(Servicio::salida_atributos(&a))
    }

    /// Cambia atributos de `u` para la credencial de la conexión.
    fn cambiar_en(
        &mut self,
        c: &Ctx,
        u: Ubicacion,
        cambios: Cambios,
        tiempos_ahora: bool,
        permitido: bool,
    ) -> Result<Salida, Fallo> {
        self.comprobar_escritura(u.montaje)?;
        let a = self.atributos_en(u)?;
        if !permitido {
            comprobar_cambios(&a, &c.para(u.montaje), &cambios, tiempos_ahora)?;
        }
        let vid = self.volumen_de(u.montaje)?;
        let mut resto = cambios;
        if let Some(t) = resto.tamano.take() {
            match a.tipo {
                TipoNodo::Archivo => {}
                TipoNodo::Directorio => return Err(ErrorArchivos::EsDirectorio.into()),
                _ => return Err(ErrorArchivos::ArgumentoInvalido.into()),
            }
            self.sincronizar_mapeos_de(vid, u.nodo);
            let (h, ns) = (self.hora, self.ahora_ns);
            let vol = self.volumenes.get_mut(&vid).ok_or(ErrorArchivos::NodoInvalido)?;
            self.paginas.escritor = Some(c.para(u.montaje));
            self.paginas.truncar(vid, vol.volumen.como_sistema(), u.nodo, t, h, ns)?;
            self.ajustar_mapeos_de(vid, u.nodo, t, true);
            self.invalidar_mapeos_rango(vid, u.nodo, 0, u64::MAX);
        }
        // Permisos que de verdad quedan (grupo, bits de fijar usuario y grupo).
        let cambia_dueno = resto.dueno.map(|d| d != a.dueno).unwrap_or(false)
            || resto.grupo.map(|g| g != a.grupo).unwrap_or(false);
        if let Some(pedidos) = resto.permisos {
            let mut finales = permisos_al_cambiar(&a, &c.para(u.montaje), pedidos);
            if cambia_dueno && !c.para(u.montaje).todos_los_permisos && a.tipo != TipoNodo::Directorio {
                finales = finales.sin(Permisos::FIJAR_USUARIO).sin(Permisos::FIJAR_GRUPO);
            }
            resto.permisos = Some(finales);
        } else if cambia_dueno {
            let nuevos = permisos_al_cambiar_dueno(&a, &c.para(u.montaje));
            if nuevos != a.permisos {
                resto.permisos = Some(nuevos);
            }
        }
        if !resto.es_vacio() {
            let pide_tiempos =
                resto.acceso.is_some() || resto.modificacion.is_some() || resto.cambio.is_some() || resto.creacion.is_some();
            if pide_tiempos && a.tipo == TipoNodo::Archivo {
                // Lo que esté por llevar al formato no debe pisar los tiempos pedidos.
                self.vaciar_nodo_completo(vid, u.nodo)?;
            }
            let h = self.hora;
            let vol = self.volumenes.get_mut(&vid).ok_or(ErrorArchivos::NodoInvalido)?;
            let fs = vol.volumen.como_sistema();
            fs.poner_hora(h);
            fs.poner_credencial(Some(c.para(u.montaje)));
            fs.cambiar_atributos(u.nodo, &resto)?;
        }
        let a = self.atributos_en(u)?;
        Ok(Servicio::salida_atributos(&a))
    }

    pub(crate) fn op_cambiar(&mut self, c: &Ctx, p: &Peticion, l: &mut Lector<'_>) -> Result<Salida, Fallo> {
        let f = self.archivo(c, p.manija)?;
        let (u, escribe) = (f.ubicacion, f.escribir);
        let cambios = leer_cambios(l)?;
        // Cambiar el tamaño de lo abierto para escribir no vuelve a pedir
        // permiso: se comprobó al abrirlo (E-244).
        let solo_tamano = escribe && cambios == Cambios { tamano: cambios.tamano, ..Cambios::NINGUNO };
        self.cambiar_en(c, u, cambios, p.opciones & cambiar::TIEMPOS_AHORA != 0, solo_tamano)
    }

    pub(crate) fn op_cambiar_ruta(&mut self, c: &Ctx, p: &Peticion, l: &mut Lector<'_>) -> Result<Salida, Fallo> {
        let ruta = l.trozo()?.to_vec();
        self.contexto = Servicio::texto_ruta(&ruta);
        let cambios = leer_cambios(l)?;
        let base = self.base_de(c, p.manija)?;
        let u = self.resolver(c, base, &ruta, p.opciones & cambiar::NO_SEGUIR == 0)?;
        self.cambiar_en(c, u, cambios, p.opciones & cambiar::TIEMPOS_AHORA != 0, false)
    }

    // ---- Directorios -----------------------------------------------------

    pub(crate) fn op_leer_directorio(&mut self, c: &Ctx, p: &Peticion) -> Result<Salida, Fallo> {
        let (vid, nodo, leer, directorio, pos) = {
            let f = self.archivo(c, p.manija)?;
            let pos = if p.a == POSICION_ACTUAL { f.posicion_dir } else { p.a };
            (f.volumen, f.ubicacion.nodo, f.leer, f.directorio, pos)
        };
        if !directorio {
            return Err(ErrorArchivos::NoEsDirectorio.into());
        }
        if !leer {
            return Err(ErrorArchivos::SinPermiso.into());
        }
        let maximo = (p.b as usize).clamp(2048, crate::protocolo::MAX_BYTES_DIRECTORIO);
        let mut e = Escritor::nuevo();
        let mut cantidad = 0u32;
        let vol = self.volumenes.get_mut(&vid).ok_or(ErrorArchivos::NodoInvalido)?;
        let fs = vol.volumen.como_sistema();
        fs.poner_hora(self.hora);
        let r = fs.leer_directorio(nodo, pos, &mut |entrada| {
            let costo = 8 + 1 + 4 + entrada.nombre.len();
            if e.largo() + costo > maximo {
                return false;
            }
            e.u64(entrada.nodo);
            e.u8(tipo_a_u8(entrada.tipo));
            e.trozo(entrada.nombre);
            cantidad += 1;
            true
        })?;
        self.archivo_mut(c, p.manija)?.posicion_dir = r.siguiente;
        let mut s = Salida::con_cuerpo(e.en_bytes());
        s.respuesta.cantidad = cantidad;
        s.respuesta.a = r.siguiente;
        s.respuesta.b = u64::from(r.termino);
        Ok(s)
    }

    pub(crate) fn op_crear_directorio(&mut self, c: &Ctx, p: &Peticion, l: &mut Lector<'_>) -> Result<Salida, Fallo> {
        let ruta = l.trozo()?.to_vec();
        self.contexto = Servicio::texto_ruta(&ruta);
        let base = self.base_de(c, p.manija)?;
        let Some((dir, nombre, _)) = self.resolver_padre(c, base, &ruta)? else {
            return Err(ErrorArchivos::YaExiste.into());
        };
        let permisos = Permisos::desde_bits((p.permisos & 0o7777) as u16);
        self.crear_nodo(c, dir, &nombre, TipoNodo::Directorio, permisos)?;
        Ok(Salida::vacia())
    }

    pub(crate) fn op_crear_simbolico(&mut self, c: &Ctx, p: &Peticion, l: &mut Lector<'_>) -> Result<Salida, Fallo> {
        let ruta = l.trozo()?.to_vec();
        let destino = l.trozo()?.to_vec();
        self.contexto = Servicio::texto_ruta(&ruta);
        let base = self.base_de(c, p.manija)?;
        let Some((dir, nombre, _)) = self.resolver_padre(c, base, &ruta)? else {
            return Err(ErrorArchivos::YaExiste.into());
        };
        let da = self.atributos_en(dir)?;
        self.exigir_lugar(c, dir, &da, &nombre)?;
        let (dueno, grupo, _) = propiedad_de_nodo_nuevo(&da, &c.para(dir.montaje), TipoNodo::EnlaceSimbolico, Permisos::RWX);
        let vid = self.volumen_de(dir.montaje)?;
        let h = self.hora;
        let vol = self.volumenes.get_mut(&vid).ok_or(ErrorArchivos::NodoInvalido)?;
        if !vol.caps.contiene(Capacidades::ENLACES_SIMBOLICOS) {
            return Err(ErrorArchivos::NoSoportado.into());
        }
        let fs = vol.volumen.como_sistema();
        fs.poner_hora(h);
        fs.poner_credencial(Some(c.para(dir.montaje)));
        fs.crear_simbolico(dir.nodo, &nombre, &destino, dueno, grupo)?;
        Ok(Salida::vacia())
    }

    pub(crate) fn op_leer_enlace(&mut self, c: &Ctx, p: &Peticion, l: &mut Lector<'_>) -> Result<Salida, Fallo> {
        let ruta = l.trozo()?.to_vec();
        self.contexto = Servicio::texto_ruta(&ruta);
        let base = self.base_de(c, p.manija)?;
        let u = self.resolver(c, base, &ruta, false)?;
        let a = self.atributos_en(u)?;
        if a.tipo != TipoNodo::EnlaceSimbolico {
            return Err(ErrorArchivos::ArgumentoInvalido.into());
        }
        let destino = self.leer_enlace(u)?;
        let mut e = Escritor::nuevo();
        e.trozo(&destino);
        Ok(Salida::con_cuerpo(e.en_bytes()))
    }

    pub(crate) fn op_enlazar(&mut self, c: &Ctx, p: &Peticion, l: &mut Lector<'_>) -> Result<Salida, Fallo> {
        let existente = l.trozo()?.to_vec();
        let nueva = l.trozo()?.to_vec();
        self.contexto = Servicio::texto_ruta(&nueva);
        let base_n = self.base_de(c, p.a as u32)?;
        let origen = if p.opciones & enlazar::ABIERTO != 0 {
            self.archivo(c, p.manija)?.ubicacion
        } else {
            let base_e = self.base_de(c, p.manija)?;
            self.resolver(c, base_e, &existente, false)?
        };
        let ao = self.atributos_en(origen)?;
        let Some((dir, nombre, _)) = self.resolver_padre(c, base_n, &nueva)? else {
            return Err(ErrorArchivos::YaExiste.into());
        };
        let da = self.atributos_en(dir)?;
        let lugar = self.exigir_lugar(c, dir, &da, &nombre);
        // Falta el permiso de escritura: se dice después de lo que sigue.
        if !matches!(lugar, Err(ErrorArchivos::SinPermiso)) {
            lugar?;
            if self.buscar_en(dir, &nombre).is_ok() {
                return Err(ErrorArchivos::YaExiste.into());
            }
        }
        if ao.tipo == TipoNodo::Directorio {
            return Err(ErrorArchivos::EsDirectorio.into());
        }
        let (vo, vd) = (self.volumen_de(origen.montaje)?, self.volumen_de(dir.montaje)?);
        if vo != vd || c.cruza(origen.montaje, dir.montaje) {
            return Err(ErrorArchivos::CruceDeVolumenes.into());
        }
        if !puede_enlazar(&ao, &c.para(origen.montaje)) {
            return Err(ErrorArchivos::NoPermitido.into());
        }
        lugar?;
        let h = self.hora;
        let vol = self.volumenes.get_mut(&vo).ok_or(ErrorArchivos::NodoInvalido)?;
        if !vol.caps.contiene(Capacidades::ENLACES_DUROS) {
            return Err(ErrorArchivos::NoSoportado.into());
        }
        let fs = vol.volumen.como_sistema();
        fs.poner_hora(h);
        fs.poner_credencial(Some(c.para(dir.montaje)));
        fs.enlazar(dir.nodo, &nombre, origen.nodo)?;
        // Ya tiene nombre: al cerrarlo no se libera.
        if let Some(a) = vol.abiertos.get_mut(&origen.nodo) {
            a.huerfano = false;
        }
        Ok(Salida::vacia())
    }

    pub(crate) fn op_renombrar(&mut self, c: &Ctx, p: &Peticion, l: &mut Lector<'_>) -> Result<Salida, Fallo> {
        let origen = l.trozo()?.to_vec();
        let destino = l.trozo()?.to_vec();
        self.contexto = Servicio::texto_ruta(&origen);
        let base_o = self.base_de(c, p.manija)?;
        let base_d = self.base_de(c, p.a as u32)?;
        let Some((dir_o, nom_o, _)) = self.resolver_padre(c, base_o, &origen)? else {
            return Err(ErrorArchivos::ArgumentoInvalido.into());
        };
        let Some((dir_d, nom_d, _)) = self.resolver_padre(c, base_d, &destino)? else {
            return Err(ErrorArchivos::ArgumentoInvalido.into());
        };
        comprobar_nombre(&nom_o)?;
        comprobar_nombre(&nom_d)?;
        self.comprobar_escritura(dir_o.montaje)?;
        self.comprobar_escritura(dir_d.montaje)?;
        let (vo, vd) = (self.volumen_de(dir_o.montaje)?, self.volumen_de(dir_d.montaje)?);
        if vo != vd || c.cruza(dir_o.montaje, dir_d.montaje) {
            return Err(ErrorArchivos::CruceDeVolumenes.into());
        }
        let nodo_o = self.buscar_en(dir_o, &nom_o)?;
        let u_o = Ubicacion { montaje: dir_o.montaje, nodo: nodo_o };
        if self.nodo_en_montaje(vo, nodo_o, dir_o.montaje) {
            return Err(ErrorArchivos::Ocupado.into());
        }
        let ao = self.atributos_en(u_o)?;
        let dao = self.atributos_en(dir_o)?;
        let dad = self.atributos_en(dir_d)?;
        if dao.tipo != TipoNodo::Directorio || dad.tipo != TipoNodo::Directorio {
            return Err(ErrorArchivos::NoEsDirectorio.into());
        }
        comprobar_quitar_entrada(&dao, &ao, &c.para(dir_o.montaje))?;
        let caps = self.volumenes.get(&vo).map(|v| v.caps).unwrap_or(Capacidades::NINGUNA);
        let intercambiar = p.opciones & renombrar::INTERCAMBIAR != 0;
        let nodo_d = match self.buscar_en(dir_d, &nom_d) {
            Ok(nd) => {
                if p.opciones & renombrar::SIN_REEMPLAZAR != 0 {
                    return Err(ErrorArchivos::YaExiste.into());
                }
                if nd != nodo_o {
                    let u_d = Ubicacion { montaje: dir_d.montaje, nodo: nd };
                    if self.nodo_en_montaje(vd, nd, dir_d.montaje) {
                        return Err(ErrorArchivos::Ocupado.into());
                    }
                    let at = self.atributos_en(u_d)?;
                    comprobar_quitar_entrada(&dad, &at, &c.para(dir_d.montaje))?;
                    if !caps.contiene(Capacidades::BORRAR_ABIERTOS)
                        && self.esta_abierto(vd, nd)
                        && (at.tipo == TipoNodo::Directorio || at.enlaces <= 1)
                    {
                        return Err(ErrorArchivos::Ocupado.into());
                    }
                }
                Some(nd)
            }
            Err(ErrorArchivos::NoExiste) if !intercambiar => {
                if !puede_crear_entrada(&dad, &c.para(dir_d.montaje)) {
                    return Err(ErrorArchivos::SinPermiso.into());
                }
                None
            }
            Err(e) => return Err(e.into()),
        };
        if ao.tipo == TipoNodo::Directorio && (dir_o.nodo != dir_d.nodo || dir_o.montaje != dir_d.montaje) {
            if !permite(&ao, &c.para(dir_o.montaje), Acceso::ESCRIBIR) {
                return Err(ErrorArchivos::SinPermiso.into());
            }
        }
        if intercambiar {
            self.intercambiar(c.para(dir_o.montaje), vo, (dir_o, &nom_o), (dir_d, &nom_d))?;
        } else {
            self.mover(c.para(dir_o.montaje), vo, (dir_o.nodo, &nom_o), (dir_d.nodo, &nom_d))?;
        }
        // Dos nombres del mismo archivo se quedan como estaban.
        if nodo_d != Some(nodo_o) {
            self.cambio_de_directorio(vo, nodo_o, dir_o.nodo, dir_d.nodo);
            if let Some(nd) = nodo_d.filter(|_| intercambiar) {
                self.cambio_de_directorio(vo, nd, dir_d.nodo, dir_o.nodo);
            }
        }
        Ok(Salida::vacia())
    }

    /// `nodo` pasó del directorio `de` al `a`: lo saben quienes lo abrieron por
    /// ahí.
    fn cambio_de_directorio(&mut self, vid: IdVolumen, nodo: Nodo, de: Nodo, a: Nodo) {
        if de == a || !self.esta_abierto(vid, nodo) {
            return;
        }
        for f in self.conexiones.values_mut().flat_map(|c| c.archivos.values_mut()) {
            if f.volumen == vid && f.ubicacion.nodo == nodo && f.dir == Some(de) {
                f.dir = Some(a);
            }
        }
    }

    fn mover(&mut self, quien: Credencial, vid: IdVolumen, de: (u64, &[u8]), a: (u64, &[u8])) -> Result<(), ErrorArchivos> {
        let h = self.hora;
        let vol = self.volumenes.get_mut(&vid).ok_or(ErrorArchivos::NodoInvalido)?;
        let fs = vol.volumen.como_sistema();
        fs.poner_hora(h);
        fs.poner_credencial(Some(quien));
        if let Some(d) = fs.renombrar(de.0, de.1, a.0, a.1)? {
            self.tras_desenlace(vid, d.nodo, d.enlaces_restantes);
        }
        Ok(())
    }

    /// Los dos nombres cambian de nodo. Se hace con un nombre de paso: nadie
    /// más se atiende entre medias y, si un paso falla, se deshacen los otros.
    fn intercambiar(
        &mut self,
        quien: Credencial,
        vid: IdVolumen,
        uno: (Ubicacion, &[u8]),
        otro: (Ubicacion, &[u8]),
    ) -> Result<(), ErrorArchivos> {
        if self.buscar_en(uno.0, uno.1)? == self.buscar_en(otro.0, otro.1)? {
            return Ok(());
        }
        let paso = self.nombre_de_paso(uno.0)?;
        let (d1, d2) = (uno.0.nodo, otro.0.nodo);
        self.mover(quien, vid, (d1, uno.1), (d1, &paso))?;
        if let Err(e) = self.mover(quien, vid, (d2, otro.1), (d1, uno.1)) {
            self.deshacer(quien, vid, (d1, &paso), (d1, uno.1));
            return Err(e);
        }
        if let Err(e) = self.mover(quien, vid, (d1, &paso), (d2, otro.1)) {
            self.deshacer(quien, vid, (d1, uno.1), (d2, otro.1));
            self.deshacer(quien, vid, (d1, &paso), (d1, uno.1));
            return Err(e);
        }
        Ok(())
    }

    fn deshacer(&mut self, quien: Credencial, vid: IdVolumen, de: (u64, &[u8]), a: (u64, &[u8])) {
        if let Err(e) = self.mover(quien, vid, de, a) {
            nv::eprintln!(
                "archivos: un intercambio a medias no se pudo deshacer: «{}» se quedó en lugar de «{}»: {}",
                Servicio::texto_ruta(de.1),
                Servicio::texto_ruta(a.1),
                e
            );
        }
    }

    /// Quita un nombre (de un archivo o de un directorio vacío).
    fn quitar(&mut self, c: &Ctx, p: &Peticion, l: &mut Lector<'_>, directorio: bool) -> Result<Salida, Fallo> {
        let ruta = l.trozo()?.to_vec();
        self.contexto = Servicio::texto_ruta(&ruta);
        let base = self.base_de(c, p.manija)?;
        let Some((dir, nombre, barra)) = self.resolver_padre(c, base, &ruta)? else {
            return Err(ErrorArchivos::ArgumentoInvalido.into());
        };
        comprobar_nombre(&nombre)?;
        self.comprobar_escritura(dir.montaje)?;
        let nodo = self.buscar_en(dir, &nombre)?;
        let u = Ubicacion { montaje: dir.montaje, nodo };
        let vid = self.volumen_de(dir.montaje)?;
        let a = self.atributos_en(u)?;
        if directorio && a.tipo != TipoNodo::Directorio {
            return Err(ErrorArchivos::NoEsDirectorio.into());
        }
        if !directorio {
            if a.tipo == TipoNodo::Directorio {
                return Err(ErrorArchivos::EsDirectorio.into());
            }
            if barra {
                return Err(ErrorArchivos::NoEsDirectorio.into());
            }
        }
        let da = self.atributos_en(dir)?;
        comprobar_quitar_entrada(&da, &a, &c.para(dir.montaje))?;
        if self.nodo_en_montaje(vid, nodo, dir.montaje) {
            return Err(ErrorArchivos::Ocupado.into());
        }
        let caps = self.volumenes.get(&vid).map(|v| v.caps).unwrap_or(Capacidades::NINGUNA);
        if !caps.contiene(Capacidades::BORRAR_ABIERTOS)
            && self.esta_abierto(vid, nodo)
            && (a.tipo == TipoNodo::Directorio || a.enlaces <= 1)
        {
            return Err(ErrorArchivos::Ocupado.into());
        }
        let h = self.hora;
        let vol = self.volumenes.get_mut(&vid).ok_or(ErrorArchivos::NodoInvalido)?;
        let fs = vol.volumen.como_sistema();
        fs.poner_hora(h);
        fs.poner_credencial(Some(c.para(dir.montaje)));
        let d = if directorio { fs.quitar_directorio(dir.nodo, &nombre)? } else { fs.desenlazar(dir.nodo, &nombre)? };
        self.tras_desenlace(vid, d.nodo, d.enlaces_restantes);
        Ok(Salida::vacia())
    }

    pub(crate) fn op_borrar(&mut self, c: &Ctx, p: &Peticion, l: &mut Lector<'_>) -> Result<Salida, Fallo> {
        self.quitar(c, p, l, false)
    }

    pub(crate) fn op_quitar_directorio(&mut self, c: &Ctx, p: &Peticion, l: &mut Lector<'_>) -> Result<Salida, Fallo> {
        self.quitar(c, p, l, true)
    }

    // ---- Vaciar, información y servicio ---------------------------------

    pub(crate) fn op_vaciar(&mut self, c: &Ctx, p: &Peticion) -> Result<Salida, Fallo> {
        if p.manija != 0 {
            let (vid, ubicacion) = {
                let f = self.archivo(c, p.manija)?;
                (f.volumen, f.ubicacion)
            };
            let nodo = ubicacion.nodo;
            self.sincronizar_mapeos_de(vid, nodo);
            let habia = self.paginas.esta_sucio(vid, nodo);
            self.vaciar_nodo_completo(vid, nodo)?;
            if habia {
                self.acompanar(vid);
            }
            // Nadie se detiene por el medio: se contesta después.
            self.abrir_nodo(ubicacion);
            let marcas = vec![(vid, self.marca(vid))];
            let archivo = Some((vid, ubicacion));
            self.asegurando.push_back(Asegurando { conexion: c.clave, peticion: c.peticion, archivo, marcas });
        } else if p.opciones & vaciar::MONTAJE != 0 {
            let m = self.montajes.get(&(p.a as IdMontaje)).ok_or(ErrorArchivos::NoExiste)?;
            if m.espacio != c.espacio {
                return Err(ErrorArchivos::NoExiste.into());
            }
            let vid = m.volumen;
            self.llevar_volumen(vid)?;
            let marcas = vec![(vid, self.marca(vid))];
            self.asegurando.push_back(Asegurando { conexion: c.clave, peticion: c.peticion, archivo: None, marcas });
        } else {
            self.llevar_todo()?;
            let marcas = self.volumenes.keys().map(|v| (*v, self.marca(*v))).collect();
            self.asegurando.push_back(Asegurando { conexion: c.clave, peticion: c.peticion, archivo: None, marcas });
        }
        Ok(Salida { aplazada: true, ..Salida::vacia() })
    }

    // ---- Traer antes lo que hará falta -----------------------------------

    /// Mira lo que una petición que cambia algo va a necesitar del aparato, para que
    /// ella ya no tenga que esperarlo. `Pendiente` si falta algo; ningún otro fallo
    /// importa aquí: lo encuentra, y lo dice, la petición.
    pub(crate) fn calentar(&mut self, c: &Ctx, p: &Peticion, l: &mut Lector<'_>) -> Result<(), Fallo> {
        use crate::protocolo::operacion as op;
        let segunda = match p.operacion {
            op::RENOMBRAR | op::ENLAZAR => Some(p.a as u32),
            op::ABRIR
            | op::RESOLVER
            | op::CAMBIAR_RUTA
            | op::CREAR_DIRECTORIO
            | op::CREAR_SIMBOLICO
            | op::CREAR_NODO
            | op::CREAR_SIN_NOMBRE
            | op::FIJAR_EXTENDIDO
            | op::BORRAR
            | op::QUITAR_DIRECTORIO
            | op::MONTAR
            | op::DESMONTAR => None,
            op::ESCRIBIR => return self.calentar_escritura(c, p.manija, p.a, l.resto().len() as u64),
            op::ESCRIBIR_MEMORIA => return self.calentar_escritura(c, p.manija, p.a, p.b),
            op::MAPEAR | op::POSICION | op::VACIAR | op::CAMBIAR if p.manija != 0 => {
                let u = self.archivo(c, p.manija)?.ubicacion;
                self.atributos_en(u)?;
                return Ok(());
            }
            _ => return Ok(()),
        };
        for base in [Some(p.manija), segunda].into_iter().flatten() {
            let ruta = l.trozo()?.to_vec();
            if ruta.is_empty() {
                continue;
            }
            let base = self.base_de(c, base)?;
            self.recorrer_sin_seguir(c, false, base, &ruta)?;
        }
        Ok(())
    }

    /// Las páginas del archivo que se van a escribir solo en parte.
    fn calentar_escritura(&mut self, c: &Ctx, id: u32, pos: u64, largo: u64) -> Result<(), Fallo> {
        let f = self.archivo(c, id)?;
        if !f.regular || !f.escribir || largo == 0 {
            return Ok(());
        }
        let (vid, nodo, agregar, posicion) = (f.volumen, f.ubicacion.nodo, f.agregar, f.posicion);
        let vol = self.volumenes.get_mut(&vid).ok_or(ErrorArchivos::NodoInvalido)?;
        let fs = vol.volumen.como_sistema();
        let tamano = self.paginas.tamano(vid, fs, nodo)?;
        let pos = match pos {
            _ if agregar => tamano,
            POSICION_FIN => tamano,
            POSICION_ACTUAL => posicion,
            p => p,
        };
        self.paginas.traer_orillas(vid, fs, nodo, pos, pos.saturating_add(largo))?;
        Ok(())
    }

    pub(crate) fn op_info_volumen(&mut self, c: &Ctx, p: &Peticion, l: &mut Lector<'_>) -> Result<Salida, Fallo> {
        let ruta = l.trozo()?.to_vec();
        self.contexto = Servicio::texto_ruta(&ruta);
        let u = if ruta.is_empty() && p.manija != 0 {
            self.archivo(c, p.manija)?.ubicacion
        } else {
            let base = self.base_de(c, p.manija)?;
            self.resolver(c, base, &ruta, true)?
        };
        let (vid, ro) = {
            let m = self.montajes.get(&u.montaje).ok_or(ErrorArchivos::NodoInvalido)?;
            (m.volumen, m.solo_lectura)
        };
        let h = self.hora;
        let vol = self.volumenes.get_mut(&vid).ok_or(ErrorArchivos::NodoInvalido)?;
        let fs = vol.volumen.como_sistema();
        fs.poner_hora(h);
        // Lo que está disponible depende de quién pregunta (la reserva de ext4).
        fs.poner_credencial(Some(c.para(u.montaje)));
        let mut info = fs.info_volumen()?;
        info.solo_lectura |= ro;
        let mut e = Escritor::nuevo();
        escribir_info_volumen(&mut e, &info);
        Ok(Salida::con_cuerpo(e.en_bytes()))
    }

    pub(crate) fn op_acceso(&mut self, c: &Ctx, p: &Peticion, l: &mut Lector<'_>) -> Result<Salida, Fallo> {
        let ruta = l.trozo()?.to_vec();
        self.contexto = Servicio::texto_ruta(&ruta);
        let base = self.base_de(c, p.manija)?;
        let u = self.resolver(c, base, &ruta, true)?;
        let a = self.atributos_en(u)?;
        let pedido = Acceso((p.permisos & 7) as u8);
        let escribe = pedido.contiene(Acceso::ESCRIBIR);
        let permitido = permite(&a, &c.para(u.montaje), pedido) && !(escribe && self.comprobar_escritura(u.montaje).is_err());
        Ok(Salida::con_a(u64::from(permitido)))
    }

    pub(crate) fn op_credencial(&mut self, c: &Ctx) -> Result<Salida, Fallo> {
        let mut e = Escritor::nuevo();
        escribir_credencial(&mut e, &c.identidad);
        let mut s = Salida::con_cuerpo(e.en_bytes());
        s.respuesta.a = u64::from(c.delegar);
        Ok(s)
    }

    pub(crate) fn estadisticas(&self) -> crate::protocolo::Estadisticas {
        let mut s = self.est;
        let p = self.paginas.contadores;
        s.paginas_aciertos = p.aciertos;
        s.paginas_fallos = p.fallos;
        s.paginas_anticipadas = p.anticipadas;
        s.paginas_en_cache = self.paginas.cantidad() as u64;
        s.paginas_sucias = self.paginas.sucias() as u64;
        s.paginas_desalojadas = p.desalojadas;
        s.paginas_liberadas_por_presion = p.liberadas_por_presion;
        s.formato_lecturas = p.lecturas_formato;
        s.formato_escrituras = p.escrituras_formato;
        s.formato_bytes_leidos = p.bytes_leidos_formato;
        s.formato_bytes_escritos = p.bytes_escritos_formato;
        s.fallos_de_vaciado += p.fallos_de_vaciado;
        s.mapeos = self.mapeos.len() as u64;
        s.volumenes = self.volumenes.len() as u64;
        s.montajes = self.montajes.len() as u64;
        s.espacios = self.espacios.len() as u64;
        s.conexiones = self.conexiones.len() as u64;
        for v in self.volumenes.values() {
            if let Some(c) = &v.cache {
                let b = c.contadores();
                s.bloques_aciertos += b.aciertos;
                s.bloques_fallos += b.fallos;
                s.bloques_en_cache += c.en_cache() as u64;
                s.bloques_sucios += c.sucios() as u64;
                s.bloques_desalojados += b.desalojados;
                s.aparato_bloques_leidos += b.leidos_aparato;
                s.aparato_bloques_escritos += b.escritos_aparato;
                s.aparato_vaciados += b.vaciados;
            }
        }
        s
    }

    pub(crate) fn op_estadisticas(&mut self) -> Result<Salida, Fallo> {
        let mut e = Escritor::nuevo();
        self.estadisticas().escribir(&mut e);
        Ok(Salida::con_cuerpo(e.en_bytes()))
    }

    pub(crate) fn op_energia(&mut self) -> Result<Salida, Fallo> {
        let informe = self.energia.as_ref().map(|o| o.informe()).unwrap_or_default();
        Ok(Salida::con_cuerpo(informe.a_bytes().to_vec()))
    }

    pub(crate) fn op_configurar(&mut self, c: &Ctx, l: &mut Lector<'_>) -> Result<Salida, Fallo> {
        if !c.manda() {
            return Err(ErrorArchivos::SinPermiso.into());
        }
        let nueva = Configuracion::leer(l)?;
        if nueva.plazo_ms != 0 {
            self.config.plazo_ms = nueva.plazo_ms;
        }
        if nueva.maximo_sucio_paginas != 0 {
            self.config.maximo_sucio_paginas = nueva.maximo_sucio_paginas;
            self.paginas.maximo_sucias = (nueva.maximo_sucio_paginas as usize).max(8);
        }
        if nueva.maximo_paginas != 0 {
            self.config.maximo_paginas = nueva.maximo_paginas;
            self.paginas.maximo_paginas = (nueva.maximo_paginas as usize).max(16);
        }
        if nueva.maximo_bloques_bytes != 0 {
            self.config.maximo_bloques_bytes = nueva.maximo_bloques_bytes;
            for v in self.volumenes.values() {
                if let Some(cache) = &v.cache {
                    if let Err(e) = cache.configurar_maximo(nueva.maximo_bloques_bytes as usize) {
                        return Err(ErrorArchivos::Bloques(e).into());
                    }
                }
            }
        }
        if nueva.anticipacion_maxima != 0 {
            self.config.anticipacion_maxima = nueva.anticipacion_maxima;
            self.paginas.anticipacion_maxima = nueva.anticipacion_maxima as u32;
        }
        if nueva.maximo_abiertos != 0 {
            self.config.maximo_abiertos = nueva.maximo_abiertos;
        }
        let mut e = Escritor::nuevo();
        self.config.escribir(&mut e);
        Ok(Salida::con_cuerpo(e.en_bytes()))
    }
}
