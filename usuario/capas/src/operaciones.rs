//! Las operaciones propias y el cierre ordenado. Todo lo que cambia algo exige
//! una conexión que pueda escribir.

use alloc::boxed::Box;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use biblioteca as nv;
use capas::codec::{Escritor, Lector};
use capas::{Cabecera, ErrorCapas, clase, opciones, operacion};
use comun::bloques::AparatoBloques;
use nv::canal::ManijaRecibida;
use nv::interfaz::TipoObjeto;
use nv::{Canal, Error, Memoria};

use crate::adaptadores::{self, Armar, Capa, Claves, GrupoFirmware};
use crate::nodos::{Base, Nodo, Ocupa, Origen, Prestado, nodo_de};
use crate::servicio::Servicio;

type R<T> = Result<T, ErrorCapas>;

fn mal(error: Error, texto: impl Into<String>) -> ErrorCapas {
    ErrorCapas { error, texto: texto.into() }
}

/// Lo que responde una capa que no pudo hacer lo pedido.
fn de_capa<T>(r: Result<T, String>) -> R<T> {
    r.map_err(|t| mal(Error::EstadoIncorrecto, t))
}

fn corto(e: Error) -> ErrorCapas {
    mal(e, "la petición no tiene la forma de la operación")
}

fn como(c: &Cabecera) -> Armar {
    let pide = |o: u32| c.opciones & o != 0;
    Armar { degradado: pide(opciones::INCOMPLETO), solo_lectura: pide(opciones::SOLO_LECTURA), forzar: pide(opciones::FORZAR) }
}

impl Servicio {
    pub fn propia(&mut self, solo_lectura: bool, datos: &[u8], manijas: Vec<ManijaRecibida>) -> R<Vec<u8>> {
        let mut l = Lector(datos);
        let c = Cabecera {
            operacion: l.u32().map_err(corto)?,
            nodo: l.u32().map_err(corto)?,
            opciones: l.u32().map_err(corto)?,
        };
        let consulta = matches!(c.operacion, operacion::ARBOL | operacion::RECONOCER | operacion::AVANCE | operacion::RAID_FIRMWARE_VER);
        if solo_lectura && !consulta {
            return Err(mal(Error::SinDerechos, "la conexión es de solo lectura"));
        }
        let mut s = Escritor::default();
        match c.operacion {
            operacion::ARBOL => self.arbol(&mut s),
            operacion::AGREGAR_BASE => {
                let id = self.agregar_base(&c, &mut l, manijas)?;
                s.u32(id);
            }
            operacion::CERRAR => self.cerrar_nodo(c.nodo)?,
            operacion::RECONOCER => {
                let a = self.tabla.nodo(c.nodo).map_err(corto)?.capa.aparato();
                let a = a.ok_or_else(|| mal(Error::NoSoportado, "ese nodo no es un aparato de bloques"))?;
                let (que, texto) = adaptadores::reconocer(&mut *a.borrow_mut());
                s.u32(que);
                s.texto(&texto);
            }
            operacion::AVANCE => {
                let a = match &self.tabla.nodo(c.nodo).map_err(corto)?.capa {
                    Capa::Conjunto { avance, trabajando, .. } => capas::Avance { terminado: !trabajando, ..*avance },
                    Capa::Grupo { avance, mudanza, .. } => capas::Avance { terminado: mudanza.is_none(), ..*avance },
                    _ => capas::Avance { terminado: true, ..Default::default() },
                };
                s.u64(a.hecho);
                s.u64(a.total);
                s.u32(u32::from(a.terminado));
            }
            operacion::SINCRONIZAR => self.sincronizar()?,
            operacion::APAGAR => {
                self.cerrar_todo()?;
                self.terminar = true;
            }
            operacion::CIFRADO_FORMATEAR => {
                let mut v = [0u32; 5];
                for x in &mut v {
                    *x = l.u32().map_err(corto)?;
                }
                let [sector, memoria_kib, pasadas, carriles, datos_kib] = v;
                let o = capas::OpcionesCifrado { sector, memoria_kib, pasadas, carriles, datos_kib };
                let clave = l.trozo().map_err(corto)?;
                let mut abajo = self.prestar_escribible(c.nodo)?;
                de_capa(adaptadores::formatear(&mut *abajo, clave, &o))?;
            }
            operacion::CIFRADO_ABRIR => {
                let clave = l.trozo().map_err(corto)?;
                let abajo = self.prestar(c.nodo)?;
                let ro = c.opciones & opciones::SOLO_LECTURA != 0 || abajo.solo_lectura();
                let capa = de_capa(adaptadores::abrir_cifrado(abajo, clave, ro))?;
                let nombre = format!("cifrado de {}", self.tabla.nodo(c.nodo).map_err(corto)?.nombre);
                s.u32(self.poner(clase::CIFRADO, nombre, alloc::vec![c.nodo], capa));
            }
            operacion::CIFRADO_AGREGAR_CLAVE | operacion::CIFRADO_QUITAR_CLAVE | operacion::CIFRADO_CAMBIAR_CLAVE => {
                let a = l.trozo().map_err(corto)?;
                let b = l.trozo().map_err(corto)?;
                let que = match c.operacion {
                    operacion::CIFRADO_AGREGAR_CLAVE => Claves::Agregar(a, b),
                    operacion::CIFRADO_QUITAR_CLAVE => Claves::Quitar(a),
                    _ => Claves::Cambiar(a, b),
                };
                match &self.tabla.nodo(c.nodo).map_err(corto)?.capa {
                    Capa::Cifrado(x) => de_capa(adaptadores::claves(&mut x.borrow_mut(), que))?,
                    _ => return Err(mal(Error::TipoIncorrecto, "ese nodo no es un cifrado abierto")),
                }
            }
            operacion::RAID_CREAR => {
                let nombre = l.texto().map_err(corto)?;
                let nivel = l.u32().map_err(corto)?;
                let trozo = l.u32().map_err(corto)?;
                let miembros = l.lista().map_err(corto)?;
                let repuestos = l.lista().map_err(corto)?;
                let todos: Vec<u32> = miembros.iter().chain(&repuestos).copied().collect();
                self.libres(&todos)?;
                let m = self.prestar_varios(&miembros)?;
                let r = self.prestar_varios(&repuestos)?;
                let capa = de_capa(adaptadores::crear_conjunto(&nombre, nivel, trozo, m, r))?;
                s.u32(self.poner(clase::CONJUNTO, nombre, todos, capa));
            }
            operacion::RAID_ARMAR => {
                let miembros = l.lista().map_err(corto)?;
                self.libres(&miembros)?;
                let m = self.prestar_varios(&miembros)?;
                let ro = c.opciones & opciones::SOLO_LECTURA != 0 || m.iter().any(|a| a.solo_lectura());
                let capa = de_capa(adaptadores::armar_conjunto(m, Armar { solo_lectura: ro, ..como(&c) }))?;
                let nombre = format!("conjunto de {:?}", miembros);
                s.u32(self.poner(clase::CONJUNTO, nombre, miembros, capa));
            }
            operacion::RAID_FIRMWARE => {
                let discos = l.lista().map_err(corto)?;
                let cual = l.texto().map_err(corto)?;
                let grupo = match self.grupo_vivo(&discos) {
                    Some(g) => g,
                    None => {
                        self.libres(&discos)?;
                        let suyos: Vec<_> = discos.iter().map(|&n| self.disco_firmware(n)).collect::<R<_>>()?;
                        de_capa(adaptadores::abrir_firmware(suyos))?
                    }
                };
                let hechos = de_capa(adaptadores::armar_firmware(&grupo, &cual, como(&c)))?;
                let ids: Vec<u32> = hechos.into_iter().map(|(nombre, capa)| self.poner(clase::CONJUNTO, nombre, discos.clone(), capa)).collect();
                s.lista(&ids);
            }
            operacion::RAID_FIRMWARE_VER => {
                let (grupos, fallos) = self.ver_firmware(manijas)?;
                s.u32(grupos.len() as u32);
                for g in &grupos {
                    s.texto(&g.formato);
                    s.lista(&g.discos);
                    s.textos(&g.repuestos);
                    s.texto(&g.fallo);
                    s.u32(g.volumenes.len() as u32);
                    for v in &g.volumenes {
                        s.texto(&v.nombre);
                        s.texto(&v.nivel);
                        s.u64(v.bytes);
                        s.u32(v.nodo);
                        s.u32(u32::from(v.solo_lectura));
                        s.texto(&v.estado);
                        s.textos(&v.lugares);
                        s.u64(v.avance.hecho);
                        s.u64(v.avance.total);
                        s.u32(u32::from(v.avance.terminado));
                    }
                }
                s.textos(&fallos);
            }
            operacion::RAID_MARCAR_FALLIDO => {
                let i = l.u32().map_err(corto)?;
                self.sobre_conjunto(c.nodo, |x| adaptadores::marcar_fallido(x, i))?;
                // Si había un repuesto, ya entró y falta reconstruirlo.
                self.trabajar(c.nodo);
            }
            operacion::RAID_QUITAR => {
                let i = l.u32().map_err(corto)?;
                let sale = self.sobre_conjunto(c.nodo, |x| adaptadores::quitar_miembro(x, i))?;
                if let Some(n) = nodo_de(&*sale) {
                    self.soltar_de(c.nodo, n);
                }
            }
            operacion::RAID_AGREGAR => {
                let nuevo = l.u32().map_err(corto)?;
                let a = self.prestar_escribible(nuevo)?;
                match self.sobre_conjunto(c.nodo, |x| Ok(x.grupo()))? {
                    None => {
                        self.sobre_conjunto(c.nodo, |x| adaptadores::agregar_miembro(x, a))?;
                        self.poner_debajo(c.nodo, nuevo);
                        self.trabajar(c.nodo);
                    }
                    // El disco es para todos los volúmenes del grupo.
                    Some(g) => {
                        let disco = self.disco_firmware(nuevo)?;
                        let hecho = self.sobre_conjunto(c.nodo, |x| adaptadores::agregar_al_grupo(x, disco));
                        // Aunque falle, el grupo ya lo tiene.
                        for n in self.del_grupo(&g) {
                            self.poner_debajo(n, nuevo);
                            self.trabajar(n);
                        }
                        hecho?;
                    }
                }
            }
            operacion::RAID_COMPROBAR => {
                let reparar = c.opciones & opciones::REPARAR != 0;
                self.sobre_conjunto(c.nodo, |x| adaptadores::comprobar(x, reparar))?;
                self.trabajar(c.nodo);
            }
            operacion::RAID_CRECER => {
                let nuevos = l.lista().map_err(corto)?;
                self.libres(&nuevos)?;
                let a = self.prestar_varios(&nuevos)?;
                self.sobre_conjunto(c.nodo, |x| adaptadores::crecer(x, a))?;
                for n in nuevos {
                    self.poner_debajo(c.nodo, n);
                }
                self.trabajar(c.nodo);
            }
            operacion::GRUPO_CREAR => {
                let nombre = l.texto().map_err(corto)?;
                let extension = l.u32().map_err(corto)?;
                let fisicos = l.lista().map_err(corto)?;
                self.libres(&fisicos)?;
                let a = self.prestar_varios(&fisicos)?;
                let capa = de_capa(adaptadores::crear_grupo(&nombre, extension, a))?;
                s.u32(self.poner(clase::GRUPO, nombre, fisicos, capa));
            }
            operacion::GRUPO_ABRIR => {
                let fisicos = l.lista().map_err(corto)?;
                self.libres(&fisicos)?;
                let a = self.prestar_varios(&fisicos)?;
                let ro = c.opciones & opciones::SOLO_LECTURA != 0 || a.iter().any(|x| x.solo_lectura());
                let capa = de_capa(adaptadores::abrir_grupo(a, c.opciones & opciones::INCOMPLETO != 0, ro))?;
                let nombre = format!("grupo de {:?}", fisicos);
                s.u32(self.poner(clase::GRUPO, nombre, fisicos, capa));
            }
            operacion::GRUPO_AGREGAR_FISICO => {
                let nuevo = l.u32().map_err(corto)?;
                let a = self.prestar_escribible(nuevo)?;
                self.sobre_grupo(c.nodo, |g| adaptadores::agregar_fisico(g, a))?;
                self.poner_debajo(c.nodo, nuevo);
            }
            operacion::GRUPO_QUITAR_FISICO => {
                let cual = l.u32().map_err(corto)?;
                self.sobre_grupo(c.nodo, |g| {
                    let nombre = adaptadores::fisico_de(g, cual)?;
                    adaptadores::quitar_fisico(g, &nombre)
                })?;
                self.soltar_de(c.nodo, cual);
            }
            operacion::GRUPO_MOVER => {
                let cual = l.u32().map_err(corto)?;
                let nombre = self.sobre_grupo(c.nodo, |g| adaptadores::fisico_de(g, cual))?;
                if let Some(Capa::Grupo { mudanza, avance, .. }) = self.tabla.nodos.get_mut(&c.nodo).map(|n| &mut n.capa) {
                    *mudanza = Some(nombre);
                    *avance = capas::Avance::default();
                }
            }
            operacion::VOLUMEN_CREAR => {
                let nombre = l.texto().map_err(corto)?;
                let bytes = l.u64().map_err(corto)?;
                let t = l.u32().map_err(corto)?;
                let a = l.u32().map_err(corto)?;
                let b = l.u32().map_err(corto)?;
                let deposito = l.texto().map_err(corto)?;
                let tipo = match t {
                    1 => capas::TipoVolumen::Lineal,
                    2 => capas::TipoVolumen::Franjas { franjas: a, trozo: b },
                    3 => capas::TipoVolumen::Espejo { copias: a },
                    4 => capas::TipoVolumen::Delgado,
                    5 => capas::TipoVolumen::DelgadoEn { deposito },
                    6 => capas::TipoVolumen::Deposito { bytes_bloque: a },
                    7 => capas::TipoVolumen::EspejoSinDiario { copias: a },
                    _ => return Err(mal(Error::ArgumentoInvalido, "tipo de volumen desconocido")),
                };
                self.sobre_grupo(c.nodo, |g| adaptadores::crear_volumen(g, &nombre, bytes, tipo))?;
            }
            operacion::VOLUMEN_BORRAR
            | operacion::VOLUMEN_RENOMBRAR
            | operacion::VOLUMEN_REDIMENSIONAR
            | operacion::VOLUMEN_INSTANTANEA
            | operacion::VOLUMEN_UNIR => {
                let nombre = l.texto().map_err(corto)?;
                let otro = l.texto().map_err(corto)?;
                let bytes = l.u64().map_err(corto)?;
                // Ninguna de estas se hace con el volumen abierto: su aparato
                // quedaría apuntando a lo que ya no es.
                if c.operacion != operacion::VOLUMEN_INSTANTANEA {
                    self.sin_abrir(c.nodo, &nombre)?;
                }
                self.sobre_grupo(c.nodo, |g| match c.operacion {
                    operacion::VOLUMEN_BORRAR => adaptadores::borrar_volumen(g, &nombre),
                    operacion::VOLUMEN_RENOMBRAR => adaptadores::renombrar(g, &nombre, &otro),
                    operacion::VOLUMEN_REDIMENSIONAR => adaptadores::redimensionar(g, &nombre, bytes),
                    operacion::VOLUMEN_INSTANTANEA => adaptadores::instantanea(g, &nombre, &otro, bytes),
                    _ => adaptadores::unir(g, &nombre),
                })?;
            }
            operacion::VOLUMEN_ABRIR => {
                let nombre = l.texto().map_err(corto)?;
                self.sin_abrir(c.nodo, &nombre)?;
                let ro = c.opciones & opciones::SOLO_LECTURA != 0;
                let capa = self.sobre_grupo(c.nodo, |g| adaptadores::abrir_volumen(g, &nombre, ro))?;
                s.u32(self.poner(clase::VOLUMEN, nombre, alloc::vec![c.nodo], capa));
            }
            _ => return Err(mal(Error::NoSoportado, format!("operación desconocida {}", c.operacion))),
        }
        Ok(s.0)
    }

    /// El disco de un nodo base, para un grupo del firmware.
    fn disco_firmware(&self, nodo: u32) -> R<adaptadores::DiscoFirmware> {
        let capa = &self.tabla.nodo(nodo).map_err(corto)?.capa;
        let Capa::Base { aparato, .. } = capa else {
            return Err(mal(Error::TipoIncorrecto, format!("el nodo {} no es un disco", nodo)));
        };
        let serie = aparato.borrow().serie().map_err(|e| mal(e, format!("preguntar la serie del nodo {}", nodo)))?;
        let abajo = capa.aparato().ok_or_else(|| mal(Error::Interno, "sin aparato"))?;
        Ok(adaptadores::disco_firmware(abajo, nodo, serie))
    }

    /// Los conjuntos armados de un grupo del firmware.
    fn del_grupo(&self, g: &GrupoFirmware) -> Vec<u32> {
        let suyo = |n: &Nodo| match &n.capa {
            Capa::Conjunto { conjunto, .. } => conjunto.borrow().grupo().is_some_and(|x| x.es(g)),
            _ => false,
        };
        self.tabla.nodos.iter().filter(|(_, n)| suyo(n)).map(|(k, _)| *k).collect()
    }

    /// El grupo del firmware que ya tiene todos esos discos, si algún volumen suyo
    /// está armado.
    fn grupo_vivo(&self, discos: &[u32]) -> Option<GrupoFirmware> {
        self.tabla.nodos.values().find_map(|n| match &n.capa {
            Capa::Conjunto { conjunto, .. } if !discos.is_empty() && discos.iter().all(|d| n.abajo.contains(d)) => conjunto.borrow().grupo(),
            _ => None,
        })
    }

    /// El disco entero de `disco` que es ese nodo.
    fn indice_de(&self, nodo: u32) -> Option<u32> {
        match &self.tabla.nodo(nodo).ok()?.capa {
            Capa::Base { ocupa: Some(o), .. } if o.clase == clase::DISCO => Some(o.unidad),
            _ => None,
        }
    }

    /// Los RAID del firmware armados y los que haya en los demás discos internos,
    /// y lo que no se pudo mirar.
    fn ver_firmware(&self, manijas: Vec<ManijaRecibida>) -> R<(Vec<capas::GrupoFirmware>, Vec<String>)> {
        let m = manijas.into_iter().next().ok_or_else(|| mal(Error::ArgumentoInvalido, "falta la conexión con disco"))?;
        if m.tipo != Some(TipoObjeto::Canal) {
            return Err(mal(Error::TipoIncorrecto, "la conexión con disco no es un canal"));
        }
        let cliente = disco::Cliente::nuevo_solo_lectura(Canal::desde_manija(m.manija));
        let (mut grupos, mut fallos) = (Vec::new(), Vec::new());

        let mut vivos: Vec<GrupoFirmware> = Vec::new();
        for n in self.tabla.nodos.values() {
            let Capa::Conjunto { conjunto, .. } = &n.capa else { continue };
            let Some(g) = conjunto.borrow().grupo() else { continue };
            if vivos.iter().any(|v| v.es(&g)) {
                continue;
            }
            let suyos = self.del_grupo(&g);
            let armado = |i: usize| {
                suyos.iter().find_map(|&k| match &self.tabla.nodo(k).ok()?.capa {
                    Capa::Conjunto { conjunto, avance, trabajando, .. } => {
                        let c = conjunto.borrow();
                        (c.volumen_del_grupo() == Some(i)).then(|| (k, capas::Avance { terminado: !trabajando, ..*avance }, c.estado()))
                    }
                    _ => None,
                })
            };
            let discos = n.abajo.iter().filter_map(|&a| self.indice_de(a)).collect();
            grupos.push(adaptadores::ver_firmware(&g, discos, armado));
            vivos.push(g);
        }

        let ocupado = |i: u32| self.tabla.nodos.keys().any(|&k| self.indice_de(k) == Some(i));
        let lista = cliente.listar().map_err(|e| mal(e, "pedirle a disco sus discos"))?;
        let mut sueltos: Vec<(u32, String, Rc<RefCell<Base>>)> = Vec::new();
        let mut vistos = Vec::new();
        for d in lista.iter().filter(|d| d.tipo == disco::tipo_disco::ATA && d.sectores != 0 && d.tamano_sector >= 512 && !ocupado(d.indice)) {
            let otra = match cliente.conectar(true) {
                Ok(c) => c,
                Err(e) => {
                    fallos.push(format!("disco {}: {} ({:?})", d.indice, e.nombre(), e));
                    continue;
                }
            };
            let mut base = Base {
                origen: Origen::Disco { cliente: otra, objetivo: disco::Objetivo::disco(d.indice) },
                tamano: d.tamano_sector as usize,
                cantidad: d.sectores,
                solo_lectura: true,
                ultimo_fallo: Rc::default(),
            };
            match raid::firmware::claves(&mut base) {
                Ok(Some((formato, claves))) => {
                    vistos.push((d.indice, formato, claves));
                    sueltos.push((d.indice, String::from(d.serie()), Rc::new(RefCell::new(base))));
                }
                Ok(None) => {}
                Err(e) => fallos.push(format!("disco {} «{}»: {}", d.indice, d.modelo().trim(), e)),
            }
        }
        for discos in adaptadores::agrupar(vistos) {
            let suyos = sueltos.iter().filter(|s| discos.contains(&s.0)).map(|(_, serie, b)| adaptadores::disco_firmware(b.clone(), 0, serie.clone())).collect();
            grupos.push(match adaptadores::abrir_firmware(suyos) {
                Ok(g) => adaptadores::ver_firmware(&g, discos, |_| None),
                Err(fallo) => capas::GrupoFirmware { discos, fallo, ..Default::default() },
            });
        }
        Ok((grupos, fallos))
    }

    fn arbol(&self, s: &mut Escritor) {
        s.u32(self.tabla.nodos.len() as u32);
        for (&id, n) in &self.tabla.nodos {
            let (tam, bytes, ro) = match n.capa.aparato() {
                Some(a) => {
                    let a = a.borrow();
                    (a.tamano_bloque() as u32, a.cantidad_bloques().saturating_mul(a.tamano_bloque() as u64), a.solo_lectura())
                }
                None => (0, 0, false),
            };
            s.u32(id);
            s.u32(n.clase);
            s.u32(tam);
            s.u32(u32::from(ro));
            s.u64(bytes);
            s.lista(&n.abajo);
            s.lista(&self.tabla.encima(id));
            s.texto(&n.nombre);
            s.texto(&n.capa.detalle());
        }
    }

    fn poner(&mut self, clase: u32, nombre: String, abajo: Vec<u32>, capa: Capa) -> u32 {
        let id = self.tabla.reservar();
        self.tabla.nodos.insert(id, Nodo { clase, nombre, abajo, capa });
        id
    }

    fn poner_debajo(&mut self, nodo: u32, abajo: u32) {
        if let Some(n) = self.tabla.nodos.get_mut(&nodo) {
            n.abajo.push(abajo);
        }
    }

    fn soltar_de(&mut self, nodo: u32, abajo: u32) {
        if let Some(n) = self.tabla.nodos.get_mut(&nodo) {
            n.abajo.retain(|&x| x != abajo);
        }
    }

    fn trabajar(&mut self, nodo: u32) {
        if let Some(Capa::Conjunto { trabajando, avance, .. }) = self.tabla.nodos.get_mut(&nodo).map(|n| &mut n.capa) {
            *trabajando = true;
            *avance = capas::Avance::default();
        }
    }

    /// Todos distintos, aparatos y sin nada encima.
    fn libres(&self, nodos: &[u32]) -> R<()> {
        for (k, &n) in nodos.iter().enumerate() {
            if nodos[..k].contains(&n) {
                return Err(mal(Error::ArgumentoInvalido, format!("el nodo {} está dos veces en la lista", n)));
            }
            if self.tabla.nodo(n).map_err(corto)?.capa.aparato().is_none() {
                return Err(mal(Error::TipoIncorrecto, format!("el nodo {} no es un aparato de bloques", n)));
            }
            let encima = self.tabla.encima(n);
            if !encima.is_empty() {
                return Err(mal(Error::Ocupado, format!("el nodo {} está en uso por los nodos {:?}", n, encima)));
            }
        }
        Ok(())
    }

    /// El aparato de un nodo libre, para ponerle una capa encima.
    fn prestar(&self, nodo: u32) -> R<Box<dyn AparatoBloques>> {
        self.libres(&[nodo])?;
        let a = self.tabla.nodo(nodo).map_err(corto)?.capa.aparato().ok_or_else(|| mal(Error::Interno, "sin aparato"))?;
        Ok(Prestado::nuevo(a, nodo))
    }

    fn prestar_escribible(&self, nodo: u32) -> R<Box<dyn AparatoBloques>> {
        let a = self.prestar(nodo)?;
        if a.solo_lectura() {
            return Err(mal(Error::SinDerechos, format!("el nodo {} es de solo lectura", nodo)));
        }
        Ok(a)
    }

    fn prestar_varios(&self, nodos: &[u32]) -> R<Vec<Box<dyn AparatoBloques>>> {
        nodos.iter().map(|&n| self.prestar(n)).collect()
    }

    fn sobre_conjunto<T>(&mut self, nodo: u32, f: impl FnOnce(&mut raid::Conjunto) -> Result<T, String>) -> R<T> {
        match &self.tabla.nodo(nodo).map_err(corto)?.capa {
            Capa::Conjunto { conjunto, .. } => {
                let r = f(&mut conjunto.borrow_mut());
                de_capa(r)
            }
            _ => Err(mal(Error::TipoIncorrecto, "ese nodo no es un conjunto RAID")),
        }
    }

    fn sobre_grupo<T>(&mut self, nodo: u32, f: impl FnOnce(&mut volumenes::Grupo) -> Result<T, String>) -> R<T> {
        match self.tabla.nodos.get_mut(&nodo).map(|n| &mut n.capa) {
            Some(Capa::Grupo { grupo, .. }) => de_capa(f(grupo)),
            Some(_) => Err(mal(Error::TipoIncorrecto, "ese nodo no es un grupo de volúmenes")),
            None => Err(mal(Error::NoEncontrado, "no existe ese nodo")),
        }
    }

    /// El volumen `nombre` del grupo no está abierto.
    fn sin_abrir(&self, grupo: u32, nombre: &str) -> R<()> {
        let abierto = self.tabla.encima(grupo).into_iter().find(|&v| self.tabla.nodo(v).is_ok_and(|n| n.nombre == nombre));
        match abierto {
            Some(v) => Err(mal(Error::Ocupado, format!("el volumen {} está abierto (nodo {})", nombre, v))),
            None => Ok(()),
        }
    }

    // --- Bases ------------------------------------------------------------------------------

    fn agregar_base(&mut self, c: &Cabecera, l: &mut Lector<'_>, manijas: Vec<ManijaRecibida>) -> R<u32> {
        let que = l.u32().map_err(corto)?;
        let m = manijas.into_iter().next().ok_or_else(|| mal(Error::ArgumentoInvalido, "falta la manija de la base"))?;
        let ro = c.opciones & opciones::ESCRITURA == 0;
        let esperado = if que == clase::MEMORIA { TipoObjeto::Memoria } else { TipoObjeto::Canal };
        if m.tipo != Some(esperado) {
            return Err(mal(Error::TipoIncorrecto, "la manija de la base no es del tipo que toca"));
        }
        let (origen, tamano, cantidad, ocupa, nombre) = match que {
            clase::DISCO => {
                let disco = l.u32().map_err(corto)?;
                let particion = l.u32().map_err(corto)?;
                let canal = Canal::desde_manija(m.manija);
                let cliente = if ro { disco::Cliente::nuevo_solo_lectura(canal) } else { disco::Cliente::nuevo(canal) };
                let de_disco = |e: Error| mal(e, format!("preguntar al servicio disco por el disco {}", disco));
                let info = cliente.listar().map_err(de_disco)?.into_iter().find(|d| d.indice == disco);
                let info = info.ok_or_else(|| mal(Error::NoEncontrado, format!("no existe el disco {}", disco)))?;
                let (objetivo, desde, cantidad) = if particion == disco::SIN_PARTICION {
                    (disco::Objetivo::disco(disco), 0, info.sectores)
                } else {
                    let (_, lista) = cliente.particiones(disco).map_err(de_disco)?;
                    let p = lista.iter().find(|p| p.indice == particion);
                    let p = p.ok_or_else(|| mal(Error::NoEncontrado, format!("no existe la partición {}", particion)))?;
                    (disco::Objetivo::particion(disco, particion), p.primer_lba, p.sectores())
                };
                let ocupa = Ocupa { clase: que, unidad: disco, desde, hasta: desde.saturating_add(cantidad) };
                let nombre = match objetivo.particion {
                    Some(p) => format!("disco {} partición {}", disco, p),
                    None => format!("disco {}", disco),
                };
                (Origen::Disco { cliente, objetivo }, info.tamano_sector as usize, cantidad, Some(ocupa), nombre)
            }
            clase::USB => {
                let id = l.u32().map_err(corto)?;
                let tamano = l.u32().map_err(corto)? as usize;
                let desde = l.u64().map_err(corto)?;
                let cantidad = l.u64().map_err(corto)?;
                let mut cliente = usb::Cliente::nuevo(Canal::desde_manija(m.manija));
                cliente.espera = nv::tiempo::Duracion::desde_s(30);
                let hasta = desde.checked_add(cantidad).ok_or_else(|| mal(Error::FueraDeRango, "el rango de la USB no cabe"))?;
                let almacenes = cliente.almacenes().map_err(|e| mal(e.error, format!("lista de almacenes USB: {}", e.texto)))?;
                let a = almacenes.iter().find(|a| a.id == id);
                let a = a.ok_or_else(|| mal(Error::NoEncontrado, format!("no existe el almacén USB {:#x}", id)))?;
                if a.tamano_bloque as usize != tamano || hasta > a.bloques {
                    return Err(mal(Error::FueraDeRango, format!("el almacén tiene {} bloques de {} bytes", a.bloques, a.tamano_bloque)));
                }
                let ocupa = Ocupa { clase: que, unidad: id, desde, hasta };
                (Origen::Usb { cliente, id, desde }, tamano, cantidad, Some(ocupa), format!("usb {:#x} desde {}", id, desde))
            }
            clase::MEMORIA => {
                let tamano = l.u32().map_err(corto)? as usize;
                let memoria = Memoria::desde_manija(m.manija);
                let total = memoria.tamano().map_err(|e| mal(e, "medir la memoria"))?;
                let cantidad = total.checked_div(tamano as u64).unwrap_or(0);
                (Origen::Memoria(memoria), tamano, cantidad, None, format!("memoria de {} bytes", total))
            }
            _ => return Err(mal(Error::ArgumentoInvalido, "clase de base desconocida")),
        };
        if tamano < 512 || !tamano.is_power_of_two() || cantidad == 0 {
            return Err(mal(Error::ArgumentoInvalido, format!("base de {} bloques de {} bytes", cantidad, tamano)));
        }
        if let Some(o) = &ocupa {
            let pisada = self.tabla.nodos.iter().find(|(_, n)| matches!(&n.capa, Capa::Base { ocupa: Some(x), .. } if x.pisa(o)));
            if let Some((id, n)) = pisada {
                return Err(mal(Error::Ocupado, format!("pisa a la base que ya es el nodo {} ({})", id, n.nombre)));
            }
        }
        let base = Base { origen, tamano, cantidad, solo_lectura: ro, ultimo_fallo: Rc::default() };
        Ok(self.poner(que, nombre, Vec::new(), Capa::Base { aparato: Rc::new(RefCell::new(base)), ocupa }))
    }

    // --- Cierre -----------------------------------------------------------------------------

    /// Vacía de arriba abajo. Intenta todo y devuelve juntos los fallos.
    pub fn sincronizar(&mut self) -> R<()> {
        let mut fallos = Vec::new();
        for id in self.tabla.de_arriba_abajo() {
            let Some(a) = self.tabla.nodos.get(&id).and_then(|n| n.capa.aparato()) else { continue };
            let mut a = a.borrow_mut();
            if a.solo_lectura() {
                continue;
            }
            if let Err(e) = a.vaciar() {
                fallos.push(format!("vaciar el nodo {}: {:?}", id, e));
            }
        }
        if fallos.is_empty() { Ok(()) } else { Err(mal(Error::Hardware, fallos.join("; "))) }
    }

    /// Cierra un nodo sin nada encima. Si no se puede vaciar, se queda abierto.
    pub fn cerrar_nodo(&mut self, id: u32) -> R<()> {
        let n = self.tabla.nodo(id).map_err(|e| mal(e, format!("no existe el nodo {}", id)))?;
        let encima = self.tabla.encima(id);
        if !encima.is_empty() {
            return Err(mal(Error::Ocupado, format!("el nodo {} tiene encima a los nodos {:?}: ciérrelos primero", id, encima)));
        }
        if let Some(a) = n.capa.aparato() {
            let mut a = a.borrow_mut();
            if !a.solo_lectura() {
                a.vaciar().map_err(|e| mal(Error::Hardware, format!("vaciar el nodo {} antes de cerrarlo: {:?}", id, e)))?;
            }
        }
        self.destruir(id);
        Ok(())
    }

    fn destruir(&mut self, id: u32) {
        let Some(n) = self.tabla.nodos.remove(&id) else { return };
        match n.capa {
            Capa::Cifrado(c) => match Rc::try_unwrap(c) {
                Ok(c) => adaptadores::cerrar_cifrado(c.into_inner()),
                Err(_) => self.anotar(id, String::from("el cifrado seguía prestado al cerrarlo")),
            },
            Capa::Conjunto { conjunto, .. } => match Rc::try_unwrap(conjunto) {
                Ok(c) => adaptadores::detener(c.into_inner()),
                Err(_) => self.anotar(id, String::from("el conjunto seguía prestado al detenerlo")),
            },
            Capa::Grupo { grupo, .. } => {
                if let Err(t) = adaptadores::cerrar_grupo(grupo) {
                    self.anotar(id, t);
                }
            }
            Capa::Volumen(_) | Capa::Base { .. } => {}
        }
    }

    /// Cierra todo, de arriba abajo. Lo que no se pueda vaciar se cierra igual
    /// (no hay a quién dejárselo) y se dice.
    pub fn cerrar_todo(&mut self) -> R<()> {
        let resultado = self.sincronizar();
        for id in self.tabla.de_arriba_abajo() {
            self.destruir(id);
        }
        resultado
    }
}
