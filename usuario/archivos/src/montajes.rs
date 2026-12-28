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
//! - `DISCO`: un tramo de un disco, USB o interno. Quien monta adjunta un canal
//!   con el servicio que lo atiende (`usb` o `disco`); este servicio abre por
//!   él su propia conexión.
//! - `ENLAZADO`: un directorio del mismo espacio de nombres visto en otro
//!   lugar; comparte el volumen (y su caché), con su propia opción de solo
//!   lectura.
//!
//! Cualquier otro aparato de bloques se entrega con `Servicio::montar_aparato`
//! por quien integre este servicio con él (ver la declaración).
//!
//! # Desmontar
//! Con algo abierto o con otro montaje encima o dentro, desmontar da `Ocupado`.
//! Con `desmontar::DIFERIDO` el montaje (y lo que cuelga de él) se suelta ya
//! del árbol de nombres y se termina de desmontar cuando se cierra lo último
//! que lo usa. Un volumen se termina de desmontar al soltarse el último
//! montaje que lo muestra: antes todo lo sucio va al medio y, solo entonces,
//! se suelta el formato y se cierra su caché de bloques. Si llevar lo sucio al
//! medio falla, el desmontaje falla y el volumen sigue montado. Con
//! `desmontar::PERDIDO` (el disco ya no existe) se suelta sin escribir.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::{TipoObjeto, derechos};
use biblioteca::{Canal, Memoria, eprintln};
use comun::archivos::{Credencial, ErrorArchivos, OpcionesMontaje, Permisos, TipoNodo};
use comun::bloques::ErrorBloques;

use crate::bloques::{AparatoMemoria, CacheBloques};
use crate::codec::{Escritor, Lector};
use crate::discos::{Origen, Tramo};
use crate::estado::{ClaveVolumen, Ctx, Espacio, Fallo, IdEspacio, IdMontaje, Montaje, Montando, Propiedad, Salida, Ubicacion, Volumen, Zona};
use crate::formatos::{Envoltura, Explicacion, Formato, VolumenMontado, reconocer_entre};
use crate::memfs::MemFs;
use crate::paginas::IdVolumen;
use crate::protocolo::{
    Peticion, ResultadoMontaje, bandera_montaje, conexion, desmontar, escribir_info_montaje, escribir_resultado_montaje,
    leer_credencial, montar, origen,
};
use crate::servicio::{CLAVE_ESCRITO, CLAVE_LEIDO, Servicio};
use crate::tramo::TramoDisco;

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
        // Con qué se reconocerá que otro montaje es de este mismo volumen.
        let clave = if cache.is_some() {
            volumen.como_sistema().info_volumen().ok().and_then(|i| ClaveVolumen::de(&i))
        } else {
            None
        };
        self.volumenes.insert(
            id,
            Volumen { id, volumen, formato, caps, cache, perdido: false, usos: 0, abiertos: Default::default(), origen, tramo: None, clave },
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
                familia: id,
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
                familia: m.familia,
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
        let perdido = self.volumenes.get(&vid).is_some_and(|v| v.perdido);
        let resultado = if perdido { Ok(()) } else { self.vaciar_volumen_completo(vid) };
        self.paginas.olvidar_volumen(vid);
        if let Some(v) = self.volumenes.remove(&vid) {
            let nombre = v.origen.clone();
            v.volumen.desmontar();
            // Sin disco no hay qué cerrar: la caché se suelta con lo que tenga.
            if let Some(c) = v.cache.filter(|_| !perdido) {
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
        self.olvidar_aplazados_de(clave);
        self.terminar_asegurados_de(clave);
        self.soltar_mapeos_de_conexion(clave);
        self.soltar_candados(clave, None);
        self.olvidar_cesiones(clave, None);
        let Some(conexion) = self.conexiones.remove(&clave) else { return };
        // Lo que creó puede seguir en uso: se recuerda de quién venía.
        self.cerradas.insert(clave, conexion.creador);
        self.olvidar_cerradas(clave);
        for (_, f) in conexion.archivos {
            self.cerrar_nodo(f.ubicacion);
        }
        // Una conexión revocada ya soltó su espacio de nombres.
        if !conexion.revocada {
            self.soltar_espacio_de_conexion(conexion.espacio);
        }
    }

    /// Olvida la conexión cerrada `clave` si ya no queda nada creado desde
    /// ella, y lo mismo con las cerradas de las que venía.
    fn olvidar_cerradas(&mut self, clave: u64) {
        let mut actual = Some(clave);
        while let Some(c) = actual {
            let tiene_hijas = self.conexiones.values().any(|x| x.creador == Some(c)) || self.cerradas.values().any(|x| *x == Some(c));
            if tiene_hijas {
                return;
            }
            // La que sigue abierta no está en `cerradas`: ahí se acaba.
            actual = self.cerradas.remove(&c).flatten();
        }
    }

    /// Quién creó una conexión, abierta o ya cerrada.
    fn creador_de(&self, clave: u64) -> Option<u64> {
        self.conexiones.get(&clave).map(|c| c.creador).or_else(|| self.cerradas.get(&clave).copied()).flatten()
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
        let mut actual = self.creador_de(clave);
        // La cadena no puede dar más vueltas que conexiones hay (no hay
        // ciclos: un creador siempre es anterior a lo que crea).
        let mut pasos = self.conexiones.len() + self.cerradas.len();
        while let Some(c) = actual {
            if c == ascendiente {
                return true;
            }
            if pasos == 0 {
                return false;
            }
            pasos -= 1;
            actual = self.creador_de(c);
        }
        false
    }

    /// Revoca una conexión y todas las que se crearon desde ella: cierra sus
    /// archivos abiertos y mapeos y suelta su espacio de nombres. Devuelve
    /// cuántas quedaron revocadas (las que ya lo estaban no cuentan).
    fn revocar_conexion(&mut self, clave: u64) -> u64 {
        // Primero las creadas desde ella, para no recorrer cadenas rotas.
        let abiertas = self.conexiones.iter().filter(|(_, c)| c.creador == Some(clave)).map(|(k, _)| *k);
        let cerradas = self.cerradas.iter().filter(|(_, c)| **c == Some(clave)).map(|(k, _)| *k);
        let hijas: Vec<u64> = abiertas.chain(cerradas).collect();
        let mut cuenta = 0;
        for h in hijas {
            cuenta += self.revocar_conexion(h);
        }
        self.terminar_asegurados_de(clave);
        self.soltar_mapeos_de_conexion(clave);
        self.soltar_candados(clave, None);
        self.olvidar_cesiones(clave, None);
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
        if !self.conexiones.contains_key(&objetivo) && !self.cerradas.contains_key(&objetivo) {
            let nueva = crate::servicio::BASE_CONEXION + self.siguiente_conexion;
            if (crate::servicio::BASE_CONEXION..nueva).contains(&objetivo) {
                // Ya se cerró, y nada de lo que creó sigue abierto (E-274).
                return Ok(Salida::con_a(0));
            }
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
        if !c.manda() {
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
        let sesion = if p.permisos == origen::DISCO { u32::try_from(p.a).map_err(|_| biblioteca::Error::ArgumentoInvalido)? } else { 0 };
        let opciones = OpcionesMontaje { solo_lectura, no_actualizar_acceso: p.opciones & montar::SIN_ACCESO != 0, sesion };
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
        let mut resultado = ResultadoMontaje::default();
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
            origen::REMOTO => {
                let recibida = manijas.pop().ok_or(biblioteca::Error::ArgumentoInvalido)?;
                if recibida.tipo != Some(TipoObjeto::Canal) {
                    return Err(biblioteca::Error::TipoIncorrecto.into());
                }
                let canal = biblioteca::Canal::desde_manija(recibida.manija);
                let fs = archivos_remotos::Cliente::nuevo(canal)?;
                let raiz = comun::archivos::SistemaArchivos::raiz(&fs);
                let ro = solo_lectura || comun::archivos::SistemaArchivos::solo_lectura(&fs);
                let vid = self.agregar_volumen(
                    Box::new(Envoltura::sin_aparato("compartida", fs)),
                    None,
                    String::from("carpeta compartida"),
                );
                self.agregar_montaje(
                    c.espacio,
                    vid,
                    raiz,
                    Some(destino),
                    ro,
                    false,
                    propiedad,
                    punto_texto,
                    String::from("carpeta compartida"),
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
                let (id, explicacion) =
                    self.montar_volumen(c, volumen, Some(cache), destino, solo, propiedad, punto_texto, origen_texto)?;
                // Por qué quedó de solo lectura, si se pidió con escritura:
                // lo que diga el formato o, si no, que la imagen no se podía
                // escribir.
                let motivo = match explicacion.solo_lectura {
                    Some(m) => m,
                    None if !solo_lectura && !escribible => {
                        String::from("el objeto de memoria de la imagen no tiene derecho de escribir (para escribir hay que copiarlo a una memoria propia)")
                    }
                    None => String::new(),
                };
                resultado = ResultadoMontaje {
                    solo_lectura: self.montajes.get(&id).map(|m| m.solo_lectura).unwrap_or(solo),
                    motivo_solo_lectura: if solo_lectura { String::new() } else { motivo },
                    avisos: explicacion.avisos,
                };
                id
            }
            origen::DISCO => {
                let del_disco = Origen::de_numeros(l.u32()?, l.u32()?).ok_or(biblioteca::Error::ArgumentoInvalido)?;
                let tamano_bloque = l.u32()?;
                let primero = l.u64()?;
                let cantidad = l.u64()?;
                let suyo = |m: &Montando| (m.conexion, m.peticion) == (c.clave, c.peticion);
                let empezado = match self.montando.iter().position(suyo) {
                    Some(i) => Ok(self.montando.swap_remove(i)),
                    None => {
                        let recibida = manijas.pop().ok_or(biblioteca::Error::ArgumentoInvalido)?;
                        if recibida.tipo != Some(TipoObjeto::Canal) {
                            return Err(biblioteca::Error::TipoIncorrecto.into());
                        }
                        let canal = Canal::desde_manija(recibida.manija);
                        match TramoDisco::abrir(canal, del_disco, tamano_bloque, primero, cantidad, solo_lectura) {
                            Ok(a) if a.corte().is_some() => Ok(self.empezar_aparte(c, a)),
                            Ok(a) => Err(a),
                            Err(motivo) => {
                                self.motivo_montaje = motivo;
                                return Err(ErrorArchivos::ArgumentoInvalido.into());
                            }
                        }
                    }
                };
                let optico = empezado.is_ok();
                let (volumen, cache, origen_texto, tramo) = match empezado {
                    Ok(m) => {
                        let (v, m) = self.montar_aparte(m, &formato, OpcionesMontaje { solo_lectura: true, ..opciones })?;
                        (v, m.cache, m.texto, m.tramo)
                    }
                    Err(aparato) => self.montar_esperando(aparato, &formato, opciones)?,
                };
                let pedido = solo_lectura;
                let solo_lectura = solo_lectura || optico;
                let (id, explicacion) =
                    self.montar_volumen(c, volumen, Some(cache), destino, solo_lectura, propiedad, punto_texto, origen_texto)?;
                if let Some(v) = self.montajes.get(&id).and_then(|m| self.volumenes.get_mut(&m.volumen)) {
                    v.tramo = Some(tramo);
                }
                resultado = ResultadoMontaje {
                    solo_lectura: self.montajes.get(&id).map(|m| m.solo_lectura).unwrap_or(solo_lectura),
                    motivo_solo_lectura: match explicacion.solo_lectura {
                        _ if pedido => String::new(),
                        None if optico => String::from("un disco óptico no se escribe por bloques sueltos: se graba entero"),
                        m => m.unwrap_or_default(),
                    },
                    avisos: explicacion.avisos,
                };
                id
            }
            _ => return Err(biblioteca::Error::ArgumentoInvalido.into()),
        };
        let mut cuerpo = Escritor::nuevo();
        escribir_resultado_montaje(&mut cuerpo, &resultado);
        let mut salida = Salida::con_cuerpo(cuerpo.en_bytes());
        salida.respuesta.a = u64::from(id);
        Ok(salida)
    }

    /// Reconoce (o usa el nombrado) el formato del aparato y lo monta. Si no
    /// puede, deja en `motivo_montaje` todo lo que se sabe de por qué (D-035)
    /// para que llegue a quien montó. Rechaza con `Ocupado` un volumen que ya
    /// está montado en otro punto.
    pub(crate) fn montar_formato(
        &mut self,
        formato: &str,
        cache: &CacheBloques,
        opciones: OpcionesMontaje,
    ) -> Result<Box<dyn VolumenMontado>, ErrorArchivos> {
        let conocidos: Vec<&'static str> = self.formatos.iter().map(|f| f.nombre).collect();
        let elegido = if formato.is_empty() {
            let nombres = reconocer_entre(&self.formatos, cache, &opciones);
            if cache.falto() {
                return Err(ErrorArchivos::Bloques(ErrorBloques::Pendiente));
            }
            match nombres.len() {
                0 => {
                    self.motivo_montaje = alloc::format!(
                        "ningún formato conocido reconoce el volumen (se probaron {:?}); si es de otro formato, este servicio no lo sabe montar",
                        conocidos
                    );
                    return Err(ErrorArchivos::NoSoportado);
                }
                1 => nombres[0],
                _ => {
                    self.motivo_montaje = alloc::format!(
                        "el volumen lo reconocen varios formatos ({:?}); hay que nombrar el formato al montar",
                        nombres
                    );
                    eprintln!("archivos: {}", self.motivo_montaje);
                    return Err(ErrorArchivos::ArgumentoInvalido);
                }
            }
        } else {
            match self.formatos.iter().find(|f| f.nombre == formato) {
                Some(f) => f.nombre,
                None => {
                    self.motivo_montaje =
                        alloc::format!("el formato «{}» no está entre los que este servicio sabe montar ({:?})", formato, conocidos);
                    return Err(ErrorArchivos::NoSoportado);
                }
            }
        };
        let f = *self.formatos.iter().find(|f| f.nombre == elegido).ok_or(ErrorArchivos::NoSoportado)?;
        let libre = self.comprobar_no_montado(&f, cache);
        if cache.falto() {
            return Err(ErrorArchivos::Bloques(ErrorBloques::Pendiente));
        }
        libre?;
        match (f.montar)(cache.clone(), opciones) {
            Ok(v) => Ok(v),
            Err(fallo) => {
                self.motivo_montaje = fallo.motivo;
                Err(fallo.error)
            }
        }
    }

    /// Monta un tramo de disco esperando sus lecturas y, ya montado, le pone los hilos
    /// que escriben y leen aparte.
    fn montar_esperando(
        &mut self,
        aparato: TramoDisco,
        formato: &str,
        opciones: OpcionesMontaje,
    ) -> Result<(Box<dyn VolumenMontado>, CacheBloques, String, Tramo), ErrorArchivos> {
        let (origen_texto, tramo) = (aparato.texto(), aparato.tramo());
        let para_escribir = if opciones.solo_lectura { None } else { Some(aparato.otra_conexion()) };
        let para_leer = aparato.otra_conexion();
        let cache = CacheBloques::nueva(Box::new(aparato), self.config.maximo_bloques_bytes as usize);
        let volumen = self.montar_formato(formato, &cache, opciones)?;
        if let Some(otra) = para_escribir {
            let puesto = otra.and_then(|a| {
                cache.poner_escritor(Box::new(a), self.puerto.clone(), CLAVE_ESCRITO).map_err(|e| alloc::format!("{:?}", e))
            });
            if let Err(motivo) = puesto {
                eprintln!("archivos: se escribirá en «{}» deteniendo a los clientes: {}", origen_texto, motivo);
            }
        }
        let nombre = volumen.formato();
        if self.formatos.iter().any(|f| f.nombre == nombre && f.repetible && f.lector) {
            let puesto = para_leer.and_then(|a| {
                cache.poner_lector(Box::new(a), None, self.puerto.clone(), CLAVE_LEIDO).map_err(|e| alloc::format!("{:?}", e))
            });
            if let Err(motivo) = puesto {
                eprintln!("archivos: se leerá de «{}» deteniendo a los clientes: {}", origen_texto, motivo);
            }
        }
        Ok((volumen, cache, origen_texto, tramo))
    }

    /// Reconoce y monta un disco óptico sin esperarlo. Con `Pendiente`, `m` vuelve a
    /// `montando` y se repite cuando llegue lo que faltó.
    fn montar_aparte(&mut self, m: Montando, formato: &str, opciones: OpcionesMontaje) -> Result<(Box<dyn VolumenMontado>, Montando), ErrorArchivos> {
        m.cache.esperar_lecturas(false);
        let r = self.montar_formato(formato, &m.cache, opciones);
        if m.cache.falto() {
            // El formato pudo tomar lo que faltaba por otra cosa: no vale nada de lo
            // que haya dicho.
            drop(r);
            self.motivo_montaje.clear();
            self.montando.push(m);
            return Err(ErrorArchivos::Bloques(ErrorBloques::Pendiente));
        }
        m.cache.esperar_lecturas(true);
        match r {
            Ok(volumen) => {
                m.cache.montada();
                if !self.formatos.iter().any(|f| f.nombre == volumen.formato() && f.repetible) {
                    m.cache.quitar_lector();
                }
                Ok((volumen, m))
            }
            Err(e) => {
                if let Some((bloque, fallo)) = m.cache.ultimo_malo() {
                    if !self.motivo_montaje.is_empty() {
                        self.motivo_montaje.push_str("; ");
                    }
                    self.motivo_montaje.push_str(&alloc::format!("el disco no se pudo leer entero: bloque {}: {:?}", bloque, fallo));
                }
                Err(e)
            }
        }
    }

    /// Lo que hace falta para montar un disco óptico: su lector va antes que nada.
    fn empezar_aparte(&mut self, c: &Ctx, aparato: TramoDisco) -> Montando {
        let (texto, tramo) = (aparato.texto(), aparato.tramo());
        let para_leer = aparato.otra_conexion();
        let cache = CacheBloques::nueva(Box::new(aparato), self.config.maximo_bloques_bytes as usize);
        let puesto = para_leer.and_then(|a| {
            let corte = a.corte();
            cache.poner_lector(Box::new(a), corte, self.puerto.clone(), CLAVE_LEIDO).map_err(|e| alloc::format!("{:?}", e))
        });
        if let Err(motivo) = puesto {
            eprintln!("archivos: se leerá de «{}» deteniendo a los clientes: {}", texto, motivo);
        }
        let id = self.siguiente_volumen;
        self.siguiente_volumen += 1;
        Montando { conexion: c.clave, peticion: c.peticion, id, cache, texto, tramo }
    }

    /// Rechaza con `Ocupado` (y el texto de dónde está) montar un volumen que
    /// ya está montado: dos montajes del mismo volumen escribirían cada uno por
    /// su lado y lo dañarían. Se reconoce por el mismo aparato (la identidad
    /// que da `AparatoBloques::identidad`) o por el identificador del volumen
    /// (`InfoVolumen::identificador`), que se lee montando el aparato de solo
    /// lectura (sin escribir nada) y solo si hay otro volumen del mismo formato
    /// montado. Para ver un volumen en otro punto está el montaje enlazado.
    fn comprobar_no_montado(&mut self, f: &Formato, cache: &CacheBloques) -> Result<(), ErrorArchivos> {
        let identidad = comun::bloques::AparatoBloques::identidad(cache);
        let mismo_aparato = identidad.and_then(|i| {
            self.volumenes.values().find(|v| v.cache.as_ref().and_then(|c| comun::bloques::AparatoBloques::identidad(c)) == Some(i)).map(|v| v.id)
        });
        let mismo = match mismo_aparato {
            Some(id) => Some((id, alloc::format!("es el mismo aparato (identidad {:#x})", identidad.unwrap_or(0)))),
            None => {
                let hay_del_formato = self.volumenes.values().any(|v| v.formato == f.nombre && v.clave.is_some());
                if !hay_del_formato {
                    None
                } else {
                    let sonda = (f.montar)(cache.clone(), OpcionesMontaje::SOLO_LECTURA);
                    match sonda {
                        Ok(mut s) => {
                            let clave = s.como_sistema().info_volumen().ok().and_then(|i| ClaveVolumen::de(&i));
                            s.desmontar();
                            clave.and_then(|k| {
                                self.volumenes
                                    .values()
                                    .find(|v| v.clave == Some(k))
                                    .map(|v| (v.id, alloc::format!("tiene el mismo identificador de volumen ({:02x?})", k.identificador)))
                            })
                        }
                        // Si ni de solo lectura monta, el montaje de verdad
                        // dirá por qué.
                        Err(_) => None,
                    }
                }
            }
        };
        let Some((id, por_que)) = mismo else { return Ok(()) };
        let punto = self
            .montajes
            .values()
            .filter(|m| m.volumen == id && !m.enlazado)
            .map(|m| m.punto.clone())
            .next()
            .unwrap_or_default();
        self.motivo_montaje = alloc::format!(
            "el volumen ya está montado (volumen {}, en «{}»): {}; montarlo dos veces haría que cada montaje escribiera por su lado y lo dañaría; para verlo en otro punto, móntelo enlazado",
            id, punto, por_que
        );
        Err(ErrorArchivos::Ocupado)
    }

    /// Pone un volumen recién montado en el árbol de nombres. Devuelve el
    /// montaje y lo que el volumen dice de su montaje.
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
    ) -> Result<(IdMontaje, Explicacion), Fallo> {
        let mut volumen = volumen;
        let raiz = volumen.como_sistema().raiz();
        let ro = solo_lectura || volumen.como_sistema().solo_lectura();
        let explicacion = volumen.explicacion();
        let vid = self.agregar_volumen(volumen, cache, origen.clone());
        let id = self.agregar_montaje(c.espacio, vid, raiz, Some(destino), ro, false, propiedad, punto, origen);
        Ok((id, explicacion))
    }

    /// Monta un aparato de bloques que entrega quien integra el servicio
    /// (por ejemplo, un cliente del servicio `disco`) en `punto`. Lo usa un
    /// programa que corre `servir` con sus propios aparatos; el servicio por
    /// su cuenta nunca toca el servicio `disco`. Lo que el formato dice de su
    /// montaje (por qué quedó de solo lectura, lo que hizo al montar) se
    /// escribe en el diario del servicio; `montar_aparato_explicado` lo
    /// entrega a quien llama.
    pub fn montar_aparato(
        &mut self,
        aparato: Box<dyn comun::bloques::AparatoBloques>,
        formato: &str,
        punto: &[u8],
        opciones: OpcionesMontaje,
        propiedad: Propiedad,
        descripcion: &str,
    ) -> Result<IdMontaje, Fallo> {
        let (id, explicacion) = self.montar_aparato_explicado(aparato, formato, punto, opciones, propiedad, descripcion)?;
        if let Some(m) = &explicacion.solo_lectura {
            eprintln!("archivos: «{}» montado de solo lectura: {}", String::from_utf8_lossy(punto), m);
        }
        for a in &explicacion.avisos {
            eprintln!("archivos: «{}»: {}", String::from_utf8_lossy(punto), a);
        }
        Ok(id)
    }

    /// Como `montar_aparato`, y devuelve también lo que el formato dice de su
    /// montaje. Si no monta, el texto completo de por qué queda en
    /// `Servicio::ultimo_motivo_de_montaje`.
    pub fn montar_aparato_explicado(
        &mut self,
        aparato: Box<dyn comun::bloques::AparatoBloques>,
        formato: &str,
        punto: &[u8],
        opciones: OpcionesMontaje,
        propiedad: Propiedad,
        descripcion: &str,
    ) -> Result<(IdMontaje, Explicacion), Fallo> {
        let c = self.contexto_dueno()?;
        self.motivo_montaje.clear();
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

    /// Por qué no pudo montar el último montaje que falló, completo (D-035);
    /// vacío si no hubo un fallo con motivo.
    pub fn ultimo_motivo_de_montaje(&self) -> &str {
        &self.motivo_montaje
    }

    pub(crate) fn op_desmontar(&mut self, c: &Ctx, p: &Peticion, l: &mut Lector<'_>) -> Result<Salida, Fallo> {
        if !c.manda() {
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
        let perdido = p.opciones & desmontar::PERDIDO != 0;
        if ocupado && !diferido && !perdido {
            return Err(ErrorArchivos::Ocupado.into());
        }
        // Antes de soltar nada, lo sucio del volumen al medio: si falla, el
        // montaje sigue y nada se pierde.
        let vid = m.volumen;
        let usos = self.volumenes.get(&vid).map(|v| v.usos).unwrap_or(0);
        if perdido {
            if let Some(v) = self.volumenes.get_mut(&vid) {
                v.perdido = true;
            }
        } else if usos <= 1 && !ocupado {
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
                    disco: self.volumenes.get(&m.volumen).and_then(|v| v.tramo),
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
        // permisos; la limitada a una zona, cualquiera con esa misma zona; las
        // demás, solo una copia de la suya.
        let limitar = p.opciones & conexion::LIMITADA != 0;
        let otro_espacio = p.opciones & (conexion::ESPACIO_NUEVO | conexion::ESPACIO_COPIA) != 0;
        let permitido = if c.manda() {
            !limitar || !(delegar || otro_espacio)
        } else if limitar {
            false
        } else if c.identidad.todos_los_permisos {
            !delegar && !otro_espacio
        } else if c.delegar {
            !nueva.todos_los_permisos && !delegar
        } else {
            // Una copia de la limitada sigue limitada, en su mismo espacio.
            nueva == c.identidad && !delegar && !(c.zona.is_some() && otro_espacio)
        };
        if !permitido {
            return Err(ErrorArchivos::SinPermiso.into());
        }
        let recibida = manijas.pop().ok_or(biblioteca::Error::ArgumentoInvalido)?;
        if recibida.tipo != Some(TipoObjeto::Canal) {
            return Err(biblioteca::Error::TipoIncorrecto.into());
        }
        let canal = Canal::desde_manija(recibida.manija);
        if limitar {
            let fuera = leer_credencial(l)?;
            let ruta = l.trozo()?.to_vec();
            return Ok(Salida::con_a(self.crear_limitada(c, nueva, fuera, &ruta, canal)?));
        }
        let espacio = if p.opciones & conexion::ESPACIO_NUEVO != 0 {
            self.crear_espacio_nuevo(nueva.usuario, nueva.grupo, Permisos::desde_bits(0o755), false)?
        } else if p.opciones & conexion::ESPACIO_COPIA != 0 {
            self.copiar_espacio(c.espacio)?
        } else {
            c.espacio
        };
        let clave = self.agregar_conexion(canal, nueva, espacio, delegar, Some(c.clave))?;
        if let Some(x) = self.conexiones.get_mut(&clave) {
            x.zona = c.zona;
        }
        Ok(Salida::con_a(clave))
    }

    /// Una conexión con la credencial `dentro` solo en el árbol `ruta`, y con
    /// `fuera` en lo demás. Tiene su copia del espacio de nombres, con ese
    /// directorio enlazado sobre sí mismo: lo que se ve por ese montaje es la
    /// zona, y lo que esté montado más adentro queda fuera.
    fn crear_limitada(&mut self, c: &Ctx, dentro: Credencial, fuera: Credencial, ruta: &[u8], canal: Canal) -> Result<u64, Fallo> {
        if fuera.todos_los_permisos {
            return Err(biblioteca::Error::ArgumentoInvalido.into());
        }
        self.contexto = Servicio::texto_ruta(ruta);
        let espacio = self.copiar_espacio(c.espacio)?;
        let hecho = self.armar_limitada(c, dentro, fuera, ruta, canal, espacio);
        if hecho.is_err() {
            self.destruir_espacio(espacio);
        }
        hecho
    }

    fn armar_limitada(
        &mut self,
        c: &Ctx,
        dentro: Credencial,
        fuera: Credencial,
        ruta: &[u8],
        canal: Canal,
        espacio: IdEspacio,
    ) -> Result<u64, Fallo> {
        let alli = Ctx { clave: c.clave, peticion: c.peticion, identidad: c.identidad, zona: None, espacio, delegar: false };
        let raiz = self.resolver(&alli, None, ruta, true)?;
        if self.atributos_en(raiz)?.tipo != TipoNodo::Directorio {
            return Err(ErrorArchivos::NoEsDirectorio.into());
        }
        let (vid, propiedad, solo_lectura) = {
            let m = self.montajes.get(&raiz.montaje).ok_or(ErrorArchivos::NodoInvalido)?;
            (m.volumen, m.propiedad, m.solo_lectura)
        };
        let texto = String::from_utf8_lossy(ruta).into_owned();
        let origen = alloc::format!("zona de {}", texto);
        let montaje = self.agregar_montaje(espacio, vid, raiz.nodo, Some(raiz), solo_lectura, true, propiedad, texto, origen);
        let clave = self.agregar_conexion(canal, dentro, espacio, false, Some(c.clave))?;
        if let Some(x) = self.conexiones.get_mut(&clave) {
            x.zona = Some(Zona { montaje, fuera });
        }
        Ok(clave)
    }

    /// La conexión del dueño de la máquina, para lo que hace el propio
    /// servicio (montar aparatos que le entregan al integrarlo).
    pub(crate) fn contexto_dueno(&self) -> Result<Ctx, Fallo> {
        let espacio = self.espacio_principal;
        Ok(Ctx { clave: 0, peticion: 0, identidad: Credencial::dueno_de_la_maquina(0, 0), zona: None, espacio, delegar: false })
    }
}
