//! Montajes, espacios de nombres y conexiones.
//!
//! # Montar
//! Solo una conexión con todos los permisos monta y desmonta. El punto de
//! montaje es un directorio del espacio de nombres de la conexión; montar
//! sobre un punto que ya tiene un montaje lo **apila** (se ve el último; al
//! desmontarlo reaparece el de abajo). Lo que se monta (`origen::*`):
//! - `MEMORIA`: una imagen de volumen en un objeto de memoria adjunto; el
//!   servicio le pone una caché de bloques, reconoce el formato (o usa el
//!   nombrado) y lo monta. Lo que se escribe queda en ese objeto.
//! - `TEMPORAL`: un sistema de archivos en memoria nuevo.
//! - `ENLAZADO`: un directorio del mismo espacio de nombres visto en otro
//!   lugar; comparte el volumen (y su caché), con su propia opción de solo
//!   lectura.
//!
//! El servicio no monta nada del servicio `disco`: los aparatos de bloques
//! reales se entregan con `Servicio::montar_aparato` por quien integre este
//! servicio con ellos (ver la declaración).
//!
//! # Desmontar
//! Con algo abierto o con otro montaje encima o dentro, desmontar da `Ocupado`.
//! Con `desmontar::DIFERIDO` el montaje (y lo que cuelga de él) se suelta ya
//! del árbol de nombres y se termina de desmontar cuando se cierra lo último
//! que lo usa. Un volumen se termina de desmontar al soltarse el último
//! montaje que lo muestra: antes todo lo sucio va al medio y, solo entonces,
//! se suelta el formato y se cierra su caché de bloques. Si llevar lo sucio al
//! medio falla, el desmontaje falla y el volumen sigue montado.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::{TipoObjeto, derechos};
use biblioteca::{Canal, Memoria, eprintln};
use comun::archivos::{Credencial, ErrorArchivos, OpcionesMontaje, Permisos, TipoNodo};

use crate::bloques::{AparatoMemoria, CacheBloques};
use crate::codec::{Escritor, Lector};
use crate::estado::{Ctx, Espacio, Fallo, IdEspacio, IdMontaje, Montaje, Propiedad, Salida, Ubicacion, Volumen};
use crate::formatos::{Envoltura, VolumenMontado, reconocer_entre};
use crate::memfs::MemFs;
use crate::paginas::IdVolumen;
use crate::protocolo::{
    Peticion, bandera_montaje, conexion, desmontar, escribir_info_montaje, leer_credencial, montar, origen,
};
use crate::servicio::Servicio;

impl Servicio {
    /// Agrega un volumen ya montado (sin ningún montaje todavía).
    pub(crate) fn agregar_volumen(
        &mut self,
        volumen: Box<dyn VolumenMontado>,
        cache: Option<CacheBloques>,
        origen: String,
    ) -> IdVolumen {
        let id = self.siguiente_volumen;
        self.siguiente_volumen += 1;
        let mut volumen = volumen;
        let caps = volumen.como_sistema().capacidades();
        let formato = volumen.formato();
        self.volumenes.insert(
            id,
            Volumen { id, volumen, formato, caps, cache, usos: 0, abiertos: Default::default(), origen },
        );
        self.est.volumenes += 1;
        id
    }

    /// Agrega un montaje de `volumen` (cuya raíz es `raiz`) en `espacio`.
    pub(crate) fn agregar_montaje(
        &mut self,
        espacio: IdEspacio,
        volumen: IdVolumen,
        raiz: u64,
        padre: Option<Ubicacion>,
        solo_lectura: bool,
        enlazado: bool,
        propiedad: Propiedad,
        punto: String,
        origen: String,
    ) -> IdMontaje {
        let id = self.siguiente_montaje;
        self.siguiente_montaje += 1;
        if let Some(v) = self.volumenes.get_mut(&volumen) {
            v.usos += 1;
        }
        self.montajes.insert(
            id,
            Montaje {
                id,
                espacio,
                volumen,
                raiz,
                padre,
                solo_lectura,
                enlazado,
                propiedad,
                abiertos: 0,
                desmontando: false,
                punto,
                origen,
            },
        );
        if let Some(p) = padre {
            self.montado_en.insert(p, id);
        }
        self.est.montajes += 1;
        id
    }

    /// Un espacio de nombres nuevo con una raíz en memoria.
    pub(crate) fn crear_espacio_nuevo(
        &mut self,
        dueno: u32,
        grupo: u32,
        permisos: Permisos,
        permanente: bool,
    ) -> Result<IdEspacio, ErrorArchivos> {
        let fs = MemFs::nuevo(0, dueno, grupo, permisos, self.hora);
        let raiz_nodo = comun::archivos::SistemaArchivos::raiz(&fs);
        let vol = self.agregar_volumen(Box::new(Envoltura::sin_aparato("memoria", fs)), None, String::from("memoria"));
        let id = self.siguiente_espacio;
        self.siguiente_espacio += 1;
        let m = self.agregar_montaje(
            id,
            vol,
            raiz_nodo,
            None,
            false,
            false,
            Propiedad::PREDETERMINADA,
            String::from("/"),
            String::from("raíz en memoria"),
        );
        self.espacios.insert(id, Espacio { id, raiz: m, conexiones: 0, permanente });
        self.est.espacios += 1;
        Ok(id)
    }

    /// Una copia del espacio de nombres: los mismos montajes (compartiendo
    /// los volúmenes), que después evolucionan por separado.
    pub(crate) fn copiar_espacio(&mut self, origen: IdEspacio) -> Result<IdEspacio, ErrorArchivos> {
        let id = self.siguiente_espacio;
        self.siguiente_espacio += 1;
        let ids: Vec<IdMontaje> =
            self.montajes.values().filter(|m| m.espacio == origen && !m.desmontando).map(|m| m.id).collect();
        let mut mapa: alloc::collections::BTreeMap<IdMontaje, IdMontaje> = Default::default();
        let mut raiz = 0;
        let viejo_raiz = self.espacios.get(&origen).ok_or(ErrorArchivos::NodoInvalido)?.raiz;
        for viejo in &ids {
            let m = &self.montajes[viejo];
            let nuevo_id = self.siguiente_montaje;
            self.siguiente_montaje += 1;
            mapa.insert(*viejo, nuevo_id);
            if *viejo == viejo_raiz {
                raiz = nuevo_id;
            }
            let copia = Montaje {
                id: nuevo_id,
                espacio: id,
                volumen: m.volumen,
                raiz: m.raiz,
                padre: m.padre,
                solo_lectura: m.solo_lectura,
                enlazado: m.enlazado,
                propiedad: m.propiedad,
                abiertos: 0,
                desmontando: false,
                punto: m.punto.clone(),
                origen: m.origen.clone(),
            };
            if let Some(v) = self.volumenes.get_mut(&copia.volumen) {
                v.usos += 1;
            }
            self.montajes.insert(nuevo_id, copia);
            self.est.montajes += 1;
        }
        // Los lugares de montaje de la copia apuntan a montajes de la copia.
        for nuevo in mapa.values() {
            if let Some(m) = self.montajes.get_mut(nuevo) {
                if let Some(p) = m.padre {
                    m.padre = mapa.get(&p.montaje).map(|n| Ubicacion { montaje: *n, nodo: p.nodo });
                }
            }
        }
        let enlaces: Vec<(Ubicacion, IdMontaje)> = self
            .montado_en
            .iter()
            .filter_map(|(u, m)| {
                let (nu, nm) = (mapa.get(&u.montaje)?, mapa.get(m)?);
                Some((Ubicacion { montaje: *nu, nodo: u.nodo }, *nm))
            })
            .collect();
        for (u, m) in enlaces {
            self.montado_en.insert(u, m);
        }
        self.espacios.insert(id, Espacio { id, raiz, conexiones: 0, permanente: false });
        self.est.espacios += 1;
        Ok(id)
    }

    /// Montajes que cuelgan de `id`.
    pub(crate) fn hijos_de(&self, id: IdMontaje) -> u32 {
        self.montajes.values().filter(|m| m.padre.map(|p| p.montaje == id).unwrap_or(false)).count() as u32
    }

    /// Si un montaje soltado del árbol ya no lo usa nadie, lo termina.
    pub(crate) fn revisar_montaje(&mut self, id: IdMontaje) {
        let Some(m) = self.montajes.get(&id) else { return };
        if !m.desmontando || m.abiertos != 0 || self.hijos_de(id) != 0 {
            return;
        }
        let padre = m.padre.map(|p| p.montaje);
        self.soltar_montaje(id);
        if let Some(p) = padre {
            self.revisar_montaje(p);
        }
    }

    /// Quita un montaje; si era el último que mostraba su volumen, lo
    /// desmonta de verdad.
    fn soltar_montaje(&mut self, id: IdMontaje) {
        let Some(m) = self.montajes.remove(&id) else { return };
        self.montado_en.retain(|_, v| *v != id);
        let vid = m.volumen;
        let ultimo = match self.volumenes.get_mut(&vid) {
            Some(v) => {
                v.usos = v.usos.saturating_sub(1);
                v.usos == 0
            }
            None => false,
        };
        if ultimo {
            if let Err(e) = self.finalizar_volumen(vid) {
                eprintln!("archivos: al desmontar «{}» no se pudo dejar todo en el medio: {}", m.punto, e);
            }
        }
    }

    /// Desmonta de verdad un volumen que ya no tiene montajes: todo lo sucio
    /// al medio, el formato suelto y su caché de bloques cerrada.
    pub(crate) fn finalizar_volumen(&mut self, vid: IdVolumen) -> Result<(), ErrorArchivos> {
        let resultado = self.vaciar_volumen_completo(vid);
        self.paginas.olvidar_volumen(vid);
        if let Some(v) = self.volumenes.remove(&vid) {
            let nombre = v.origen.clone();
            v.volumen.desmontar();
            if let Some(c) = v.cache {
                match c.cerrar() {
                    Ok(_aparato) => {}
                    Err(e) => {
                        eprintln!("archivos: no se pudo cerrar la caché de bloques de «{}»: {:?}; se reintentará", nombre, e);
                        self.cierres_fallidos.push((nombre, c));
                    }
                }
            }
        }
        resultado
    }

    /// Termina con un espacio de nombres cuyas conexiones ya se cerraron.
    pub(crate) fn destruir_espacio(&mut self, id: IdEspacio) {
        let mut ids: Vec<IdMontaje> = self.montajes.values().filter(|m| m.espacio == id).map(|m| m.id).collect();
        ids.sort_unstable_by(|a, b| b.cmp(a));
        for m in ids {
            self.soltar_montaje(m);
        }
        self.espacios.remove(&id);
    }

    /// Agrega una conexión (un canal con su credencial y su espacio).
    pub(crate) fn agregar_conexion(
        &mut self,
        canal: Canal,
        credencial: Credencial,
        espacio: IdEspacio,
        delegar: bool,
        creador: Option<u64>,
    ) -> Result<u64, biblioteca::Error> {
        let clave = crate::servicio::BASE_CONEXION + self.siguiente_conexion;
        self.puerto.observar(
            &canal,
            clave,
            biblioteca::interfaz::senales::LEGIBLE | biblioteca::interfaz::senales::PAR_CERRADO,
            biblioteca::interfaz::modo_espera::NIVEL,
        )?;
        self.siguiente_conexion += 1;
        if let Some(e) = self.espacios.get_mut(&espacio) {
            e.conexiones += 1;
        }
        self.conexiones.insert(clave, crate::estado::Conexion::nueva(canal, credencial, espacio, delegar, creador));
        self.est.conexiones += 1;
        Ok(clave)
    }

    /// Cierra una conexión: sus archivos abiertos y mapeos, y el espacio de
    /// nombres si era el último que lo usaba.
    pub(crate) fn cerrar_conexion(&mut self, clave: u64) {
        let _ = self.puerto.cancelar_espera(clave);
        let ids: Vec<u64> = self.mapeos.values().filter(|m| m.conexion == clave).map(|m| m.id).collect();
        for id in ids {
            self.quitar_mapeo(id);
        }
        let Some(conexion) = self.conexiones.remove(&clave) else { return };
        for (_, f) in conexion.archivos {
            self.cerrar_nodo(f.ubicacion);
        }
        // Una conexión revocada ya soltó su espacio de nombres.
        if !conexion.revocada {
            self.soltar_espacio_de_conexion(conexion.espacio);
        }
    }

    /// Una conexión menos en el espacio de nombres; si era la última y el
    /// espacio no es el principal, se destruye.
    fn soltar_espacio_de_conexion(&mut self, espacio: IdEspacio) {
        let destruir = match self.espacios.get_mut(&espacio) {
            Some(e) => {
                e.conexiones = e.conexiones.saturating_sub(1);
                e.conexiones == 0 && !e.permanente
            }
            None => false,
        };
        if destruir {
            self.destruir_espacio(espacio);
        }
    }

    /// Si `ascendiente` es la conexión `clave` o está en su cadena de
    /// creadores.
    fn es_ascendiente(&self, ascendiente: u64, clave: u64) -> bool {
        let mut actual = self.conexiones.get(&clave).and_then(|c| c.creador);
        // La cadena no puede dar más vueltas que conexiones hay (no hay
        // ciclos: un creador siempre es anterior a lo que crea).
        let mut pasos = self.conexiones.len();
        while let Some(c) = actual {
            if c == ascendiente {
                return true;
            }
            if pasos == 0 {
                return false;
            }
            pasos -= 1;
            actual = self.conexiones.get(&c).and_then(|x| x.creador);
        }
        false
    }

    /// Revoca una conexión y todas las que se crearon desde ella: cierra sus
    /// archivos abiertos y mapeos y suelta su espacio de nombres. Devuelve
    /// cuántas quedaron revocadas (las que ya lo estaban no cuentan).
    fn revocar_conexion(&mut self, clave: u64) -> u64 {
        // Primero las creadas desde ella, para no recorrer cadenas rotas.
        let hijas: Vec<u64> = self.conexiones.iter().filter(|(_, c)| c.creador == Some(clave)).map(|(k, _)| *k).collect();
        let mut cuenta = 0;
        for h in hijas {
            cuenta += self.revocar_conexion(h);
        }
        let ids: Vec<u64> = self.mapeos.values().filter(|m| m.conexion == clave).map(|m| m.id).collect();
        for id in ids {
            self.quitar_mapeo(id);
        }
        let Some(conexion) = self.conexiones.get_mut(&clave) else { return cuenta };
        if conexion.revocada {
            return cuenta;
        }
        conexion.revocada = true;
        let abiertos = core::mem::take(&mut conexion.archivos);
        let espacio = conexion.espacio;
        for (_, f) in abiertos {
            self.cerrar_nodo(f.ubicacion);
        }
        self.soltar_espacio_de_conexion(espacio);
        cuenta + 1
    }

    pub(crate) fn op_revocar(&mut self, c: &Ctx, p: &Peticion) -> Result<Salida, Fallo> {
        let objetivo = p.a;
        if !self.conexiones.contains_key(&objetivo) {
            return Err(ErrorArchivos::NoExiste.into());
        }
        // Se revoca lo que uno creó (o lo que crearon los que uno creó); no a
        // sí misma ni a ninguna otra.
        if objetivo == c.clave || !self.es_ascendiente(c.clave, objetivo) {
            return Err(ErrorArchivos::SinPermiso.into());
        }
        let cuenta = self.revocar_conexion(objetivo);
        self.est.conexiones_revocadas += cuenta;
        Ok(Salida::con_a(cuenta))
    }

    // ---- Operaciones ----------------------------------------------------

    pub(crate) fn op_montar(
        &mut self,
        c: &Ctx,
        p: &Peticion,
        l: &mut Lector<'_>,
        manijas: &mut Vec<biblioteca::canal::ManijaRecibida>,
    ) -> Result<Salida, Fallo> {
        if !c.credencial.todos_los_permisos {
            return Err(ErrorArchivos::SinPermiso.into());
        }
        let punto = l.trozo()?.to_vec();
        let formato = String::from(l.texto()?);
        let ruta_origen = l.trozo()?.to_vec();
        self.contexto = Servicio::texto_ruta(&punto);
        let base = self.base_de(c, p.manija)?;
        let destino = self.resolver(c, base, &punto, true)?;
        if self.atributos_en(destino)?.tipo != TipoNodo::Directorio {
            return Err(ErrorArchivos::NoEsDirectorio.into());
        }
        let solo_lectura = p.opciones & montar::SOLO_LECTURA != 0;
        let opciones = OpcionesMontaje { solo_lectura, no_actualizar_acceso: p.opciones & montar::SIN_ACCESO != 0 };
        let propiedad = Propiedad {
            dueno: (p.b & 0xffff_ffff) as u32,
            grupo: (p.b >> 32) as u32,
            permisos_archivos: match (p.c & 0xffff) as u16 {
                0 => Propiedad::PREDETERMINADA.permisos_archivos,
                v => Permisos::desde_bits(v),
            },
            permisos_directorios: match ((p.c >> 16) & 0xffff) as u16 {
                0 => Propiedad::PREDETERMINADA.permisos_directorios,
                v => Permisos::desde_bits(v),
            },
        };
        let punto_texto = String::from_utf8_lossy(&punto).into_owned();
        let id = match p.permisos {
            origen::ENLAZADO => {
                self.contexto = Servicio::texto_ruta(&ruta_origen);
                let fuente = self.resolver(c, base, &ruta_origen, true)?;
                if self.atributos_en(fuente)?.tipo != TipoNodo::Directorio {
                    return Err(ErrorArchivos::NoEsDirectorio.into());
                }
                let (vid, prop, ro) = {
                    let m = self.montajes.get(&fuente.montaje).ok_or(ErrorArchivos::NodoInvalido)?;
                    (m.volumen, m.propiedad, m.solo_lectura)
                };
                self.agregar_montaje(
                    c.espacio,
                    vid,
                    fuente.nodo,
                    Some(destino),
                    solo_lectura || ro,
                    true,
                    prop,
                    punto_texto,
                    alloc::format!("enlazado de {}", String::from_utf8_lossy(&ruta_origen)),
                )
            }
            origen::TEMPORAL => {
                let permisos_raiz = match ((p.c >> 16) & 0xffff) as u16 {
                    0 => Permisos::desde_bits(0o755),
                    v => Permisos::desde_bits(v),
                };
                let fs = MemFs::nuevo(p.a, propiedad.dueno, propiedad.grupo, permisos_raiz, self.hora)
                    .con_opciones(opciones);
                let raiz = comun::archivos::SistemaArchivos::raiz(&fs);
                let vid = self.agregar_volumen(
                    Box::new(Envoltura::sin_aparato("memoria", fs)),
                    None,
                    String::from("memoria temporal"),
                );
                self.agregar_montaje(
                    c.espacio,
                    vid,
                    raiz,
                    Some(destino),
                    solo_lectura,
                    false,
                    propiedad,
                    punto_texto,
                    String::from("memoria temporal"),
                )
            }
            origen::MEMORIA => {
                let recibida = manijas.pop().ok_or(biblioteca::Error::ArgumentoInvalido)?;
                if recibida.tipo != Some(TipoObjeto::Memoria) {
                    return Err(biblioteca::Error::TipoIncorrecto.into());
                }
                let escribible = recibida.derechos & derechos::ESCRIBIR != 0;
                let memoria = Memoria::desde_manija(recibida.manija);
                let tamano_bloque = if p.a == 0 { 512 } else { p.a as usize };
                let solo = solo_lectura || !escribible;
                let opciones = OpcionesMontaje { solo_lectura: solo, ..opciones };
                let aparato = AparatoMemoria::nuevo(memoria, tamano_bloque, solo)?;
                let cache = CacheBloques::nueva(Box::new(aparato), self.config.maximo_bloques_bytes as usize);
                let bloques = comun::bloques::AparatoBloques::cantidad_bloques(&cache);
                let origen_texto = alloc::format!("imagen en memoria de {} bloques de {} bytes", bloques, tamano_bloque);
                let volumen = self.montar_formato(&formato, &cache, opciones)?;
                self.montar_volumen(c, volumen, Some(cache), destino, solo, propiedad, punto_texto, origen_texto)?
            }
            _ => return Err(biblioteca::Error::ArgumentoInvalido.into()),
        };
        Ok(Salida::con_a(u64::from(id)))
    }

    /// Reconoce (o usa el nombrado) el formato del aparato y lo monta.
    pub(crate) fn montar_formato(
        &mut self,
        formato: &str,
        cache: &CacheBloques,
        opciones: OpcionesMontaje,
    ) -> Result<Box<dyn VolumenMontado>, ErrorArchivos> {
        let elegido = if formato.is_empty() {
            let nombres = reconocer_entre(&self.formatos, cache);
            match nombres.len() {
                0 => return Err(ErrorArchivos::NoSoportado),
                1 => nombres[0],
                _ => {
                    eprintln!(
                        "archivos: el volumen lo reconocen varios formatos ({:?}); hay que nombrar el formato al montar",
                        nombres
                    );
                    return Err(ErrorArchivos::ArgumentoInvalido);
                }
            }
        } else {
            self.formatos.iter().find(|f| f.nombre == formato).map(|f| f.nombre).ok_or(ErrorArchivos::NoSoportado)?
        };
        let f = *self.formatos.iter().find(|f| f.nombre == elegido).ok_or(ErrorArchivos::NoSoportado)?;
        (f.montar)(cache.clone(), opciones)
    }

    /// Pone un volumen recién montado en el árbol de nombres.
    fn montar_volumen(
        &mut self,
        c: &Ctx,
        volumen: Box<dyn VolumenMontado>,
        cache: Option<CacheBloques>,
        destino: Ubicacion,
        solo_lectura: bool,
        propiedad: Propiedad,
        punto: String,
        origen: String,
    ) -> Result<IdMontaje, Fallo> {
        let mut volumen = volumen;
        let raiz = volumen.como_sistema().raiz();
        let ro = solo_lectura || volumen.como_sistema().solo_lectura();
        let vid = self.agregar_volumen(volumen, cache, origen.clone());
        Ok(self.agregar_montaje(c.espacio, vid, raiz, Some(destino), ro, false, propiedad, punto, origen))
    }

    /// Monta un aparato de bloques que entrega quien integra el servicio
    /// (por ejemplo, un cliente del servicio `disco`) en `punto`. Lo usa un
    /// programa que corre `servir` con sus propios aparatos; el servicio por
    /// su cuenta nunca toca el servicio `disco`.
    pub fn montar_aparato(
        &mut self,
        aparato: Box<dyn comun::bloques::AparatoBloques>,
        formato: &str,
        punto: &[u8],
        opciones: OpcionesMontaje,
        propiedad: Propiedad,
        descripcion: &str,
    ) -> Result<IdMontaje, Fallo> {
        let c = self.contexto_dueno()?;
        let destino = self.resolver(&c, None, punto, true)?;
        if self.atributos_en(destino)?.tipo != TipoNodo::Directorio {
            return Err(ErrorArchivos::NoEsDirectorio.into());
        }
        let cache = CacheBloques::nueva(aparato, self.config.maximo_bloques_bytes as usize);
        let volumen = self.montar_formato(formato, &cache, opciones)?;
        self.montar_volumen(
            &c,
            volumen,
            Some(cache),
            destino,
            opciones.solo_lectura,
            propiedad,
            String::from_utf8_lossy(punto).into_owned(),
            String::from(descripcion),
        )
    }

    pub(crate) fn op_desmontar(&mut self, c: &Ctx, p: &Peticion, l: &mut Lector<'_>) -> Result<Salida, Fallo> {
        if !c.credencial.todos_los_permisos {
            return Err(ErrorArchivos::SinPermiso.into());
        }
        let id = if p.opciones & desmontar::POR_ID != 0 {
            p.a as IdMontaje
        } else {
            let ruta = l.trozo()?.to_vec();
            self.contexto = Servicio::texto_ruta(&ruta);
            let base = self.base_de(c, p.manija)?;
            let u = self.resolver(c, base, &ruta, true)?;
            let m = self.montajes.get(&u.montaje).ok_or(ErrorArchivos::NodoInvalido)?;
            if u.nodo != m.raiz {
                return Err(ErrorArchivos::ArgumentoInvalido.into());
            }
            u.montaje
        };
        let m = self.montajes.get(&id).ok_or(ErrorArchivos::NoExiste)?;
        if m.espacio != c.espacio {
            return Err(ErrorArchivos::NoExiste.into());
        }
        if m.padre.is_none() || m.desmontando {
            return Err(ErrorArchivos::ArgumentoInvalido.into());
        }
        let ocupado = m.abiertos != 0 || self.hijos_de(id) != 0;
        let diferido = p.opciones & desmontar::DIFERIDO != 0;
        if ocupado && !diferido {
            return Err(ErrorArchivos::Ocupado.into());
        }
        // Antes de soltar nada, lo sucio del volumen al medio: si falla, el
        // montaje sigue y nada se pierde.
        let vid = m.volumen;
        let usos = self.volumenes.get(&vid).map(|v| v.usos).unwrap_or(0);
        if usos <= 1 && !ocupado {
            self.vaciar_volumen_completo(vid)?;
        }
        self.soltar_del_arbol(id);
        self.revisar_montaje(id);
        Ok(Salida::vacia())
    }

    /// Saca un montaje (y lo que cuelga de él) del árbol de nombres; se
    /// termina de desmontar cuando no quede nada abierto.
    fn soltar_del_arbol(&mut self, id: IdMontaje) {
        let hijos: Vec<IdMontaje> = self
            .montajes
            .values()
            .filter(|m| m.padre.map(|p| p.montaje == id).unwrap_or(false))
            .map(|m| m.id)
            .collect();
        for h in hijos {
            self.soltar_del_arbol(h);
        }
        if let Some(m) = self.montajes.get_mut(&id) {
            m.desmontando = true;
        }
        self.montado_en.retain(|_, v| *v != id);
        // Un hijo soltado sin nada abierto se termina enseguida.
        self.revisar_montaje(id);
    }

    pub(crate) fn op_montajes(&mut self, c: &Ctx) -> Result<Salida, Fallo> {
        let mut e = Escritor::nuevo();
        let mut cantidad = 0u32;
        let ids: Vec<IdMontaje> = self.montajes.values().filter(|m| m.espacio == c.espacio).map(|m| m.id).collect();
        for id in ids {
            let hijos = self.hijos_de(id);
            let m = &self.montajes[&id];
            let formato = self.volumenes.get(&m.volumen).map(|v| String::from(v.formato)).unwrap_or_default();
            let mut banderas = 0;
            if m.solo_lectura {
                banderas |= bandera_montaje::SOLO_LECTURA;
            }
            if m.enlazado {
                banderas |= bandera_montaje::ENLAZADO;
            }
            if m.desmontando {
                banderas |= bandera_montaje::DESMONTANDO;
            }
            if m.padre.is_none() {
                banderas |= bandera_montaje::RAIZ;
            }
            escribir_info_montaje(
                &mut e,
                &crate::protocolo::InfoMontaje {
                    id: m.id,
                    padre: m.padre.map(|p| p.montaje).unwrap_or(0),
                    volumen: m.volumen,
                    banderas,
                    abiertos: m.abiertos,
                    hijos,
                    formato,
                    punto: m.punto.clone(),
                    origen: m.origen.clone(),
                },
            );
            cantidad += 1;
        }
        let mut s = Salida::con_cuerpo(e.en_bytes());
        s.respuesta.cantidad = cantidad;
        Ok(s)
    }

    pub(crate) fn op_crear_conexion(
        &mut self,
        c: &Ctx,
        p: &Peticion,
        l: &mut Lector<'_>,
        manijas: &mut Vec<biblioteca::canal::ManijaRecibida>,
    ) -> Result<Salida, Fallo> {
        let nueva = leer_credencial(l)?;
        let delegar = p.opciones & conexion::DELEGAR != 0;
        // La credencial no la elige quien la usa: la conexión del dueño de la
        // máquina da cualquiera; la delegada, cualquiera sin todos los
        // permisos; las demás, solo una copia de la suya.
        let permitido = if c.credencial.todos_los_permisos {
            true
        } else if c.delegar {
            !nueva.todos_los_permisos && !delegar
        } else {
            nueva == c.credencial && !delegar
        };
        if !permitido {
            return Err(ErrorArchivos::SinPermiso.into());
        }
        let recibida = manijas.pop().ok_or(biblioteca::Error::ArgumentoInvalido)?;
        if recibida.tipo != Some(TipoObjeto::Canal) {
            return Err(biblioteca::Error::TipoIncorrecto.into());
        }
        let canal = Canal::desde_manija(recibida.manija);
        let espacio = if p.opciones & conexion::ESPACIO_NUEVO != 0 {
            self.crear_espacio_nuevo(nueva.usuario, nueva.grupo, Permisos::desde_bits(0o755), false)?
        } else if p.opciones & conexion::ESPACIO_COPIA != 0 {
            self.copiar_espacio(c.espacio)?
        } else {
            c.espacio
        };
        let clave = self.agregar_conexion(canal, nueva, espacio, delegar, Some(c.clave))?;
        Ok(Salida::con_a(clave))
    }

    /// La conexión del dueño de la máquina, para lo que hace el propio
    /// servicio (montar aparatos que le entregan al integrarlo).
    pub(crate) fn contexto_dueno(&self) -> Result<Ctx, Fallo> {
        let espacio = self.espacio_principal;
        Ok(Ctx { clave: 0, credencial: Credencial::dueno_de_la_maquina(0, 0), espacio, delegar: false })
    }
}
