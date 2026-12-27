//! Los RAID que hizo el firmware (Intel RST, DDF, Promise): qué hay, armarlos
//! con el servicio `capas`, soltarlos y cambiarles discos. Un volumen armado es un
//! disco más de la lista, y los que lo forman dejan de poder escribirse aparte.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use archivos::Cliente as Archivos;
use archivos::discos::Origen;
use biblioteca::{Error, eprintln};
use entorno::ancla::{GrupoRaid, VolumenRaid, opcion_raid};
use entorno::llamar::{Fallo, R};

use super::Discos;
use crate::llave::de_archivos;

fn de_capas(e: capas::ErrorCapas, que: &str) -> Fallo {
    Fallo::nuevo(e.error, format!("{}: {}", que, e.texto))
}

impl Discos {
    fn capas(&self) -> R<&capas::Cliente> {
        self.capas.as_ref().ok_or_else(|| Fallo::nuevo(Error::NoEncontrado, "no hay conexión con el servicio que arma volúmenes (capas)"))
    }

    /// Los grupos que hay, armados o no, y lo que no se pudo mirar. No escribe nada.
    pub fn raid(&mut self) -> R<(Vec<GrupoRaid>, Vec<String>)> {
        let mut fallos = self.repasar();
        let internos = self.internos().ok_or_else(|| Fallo::nuevo(Error::NoEncontrado, "no hay conexión con el servicio de discos"))?;
        let (vistos, otros) = self.capas()?.raid_firmware_ver(internos).map_err(|e| de_capas(e, "buscar RAID del firmware"))?;
        fallos.extend(otros);
        let suyo = |origen: Origen| self.puestos.iter().find(|p| p.aparato.origen == origen);
        let grupos = vistos
            .into_iter()
            .map(|g| GrupoRaid {
                formato: g.formato,
                discos: g.discos.iter().filter_map(|&i| suyo(Origen::Interno(i))).map(|p| (p.id, p.aparato.nombre.clone())).collect(),
                repuestos: g.repuestos,
                fallo: g.fallo,
                volumenes: g
                    .volumenes
                    .into_iter()
                    .map(|v| VolumenRaid {
                        disco: if v.nodo == 0 { 0 } else { suyo(Origen::Armado(v.nodo)).map_or(0, |p| p.id) },
                        nombre: v.nombre,
                        nivel: v.nivel,
                        bytes: v.bytes,
                        armado: v.nodo != 0,
                        nodo: v.nodo,
                        solo_lectura: v.solo_lectura,
                        estado: v.estado,
                        lugares: v.lugares,
                        trabajando: !v.avance.terminado,
                        hecho: v.avance.hecho,
                        total: v.avance.total,
                    })
                    .collect(),
            })
            .collect();
        Ok((grupos, fallos))
    }

    /// Que nada de un disco esté montado ni a medio escribir.
    fn disco_libre(&mut self, id: u32, archivos: &Archivos) -> R<u32> {
        let i = self.indice(id)?;
        let p = &self.puestos[i];
        let Origen::Interno(indice) = p.aparato.origen else {
            return Err(Fallo::nuevo(Error::NoSoportado, format!("el disco {} «{}» no es interno: el RAID del firmware solo usa discos internos", id, p.aparato.nombre)));
        };
        let todo = (0, p.aparato.bloques);
        self.libre_de_montajes(id, todo, archivos)?;
        if self.pendientes.iter().any(|(k, v)| k.1 == id && !v.is_empty()) {
            return Err(Fallo::nuevo(Error::Ocupado, format!("en el disco {} hay una escritura sin vaciar: vacíe el disco o cierre quien escribe", id)));
        }
        Ok(indice)
    }

    fn poner_base(&mut self, indice: u32) -> R<u32> {
        let internos = self.internos().ok_or_else(|| Fallo::nuevo(Error::NoEncontrado, "no hay conexión con el servicio de discos"))?;
        let nodo = self.capas()?.agregar_disco(internos, disco::Objetivo::disco(indice), true).map_err(|e| de_capas(e, &format!("tomar el disco interno {}", indice)))?;
        self.bases.insert(indice, nodo);
        Ok(nodo)
    }

    /// Suelta los discos que ya no forman nada.
    fn limpiar_bases(&mut self) {
        let Some(c) = &self.capas else { return };
        let arbol = match c.arbol() {
            Ok(a) => a,
            Err(e) => return eprintln!("ancla: capas no dijo qué tiene: {}", e),
        };
        self.bases.retain(|_, nodo| {
            let Some(n) = arbol.iter().find(|n| n.id == *nodo) else { return false };
            if !n.encima.is_empty() {
                return true;
            }
            match c.cerrar(*nodo) {
                Ok(()) => false,
                Err(e) => {
                    eprintln!("ancla: soltar el disco del nodo {}: {}", nodo, e);
                    true
                }
            }
        });
    }

    /// Arma el volumen de ese nombre, o todos, del grupo que tiene el disco `id`.
    pub fn raid_armar(&mut self, archivos: &Archivos, id: u32, volumen: &str, opciones: u32) -> R<Vec<String>> {
        let (grupos, _) = self.raid()?;
        let g = grupos
            .into_iter()
            .find(|g| g.discos.iter().any(|d| d.0 == id))
            .ok_or_else(|| Fallo::nuevo(Error::NoEncontrado, format!("el disco {} no es de ningún RAID del firmware", id)))?;
        if !g.fallo.is_empty() {
            return Err(Fallo::nuevo(Error::EstadoIncorrecto, g.fallo));
        }
        // Con otro volumen del grupo armado, sus discos ya están tomados.
        let vivo = g.volumenes.iter().any(|v| v.armado);
        let mut nodos = Vec::new();
        for (d, _) in &g.discos {
            let i = self.indice(*d)?;
            let ya = match self.puestos[i].aparato.origen {
                Origen::Interno(indice) => self.bases.get(&indice).copied(),
                _ => None,
            };
            match ya {
                Some(n) if vivo => nodos.push(n),
                _ => {
                    let puesto = self.disco_libre(*d, archivos).and_then(|indice| self.poner_base(indice));
                    match puesto {
                        Ok(n) => nodos.push(n),
                        Err(f) => {
                            self.limpiar_bases();
                            return Err(f);
                        }
                    }
                }
            }
        }
        let mut o = 0;
        for (nuestra, suya) in [
            (opcion_raid::INCOMPLETO, capas::opciones::INCOMPLETO),
            (opcion_raid::SOLO_LECTURA, capas::opciones::SOLO_LECTURA),
            (opcion_raid::FORZAR, capas::opciones::FORZAR),
        ] {
            if opciones & nuestra != 0 {
                o |= suya;
            }
        }
        let armados = self.capas()?.raid_firmware(&nodos, volumen, o).map_err(|e| de_capas(e, "armar el RAID"));
        let armados = match armados {
            Ok(v) => v,
            Err(f) => {
                self.limpiar_bases();
                return Err(f);
            }
        };
        self.repasar();
        let nombres = self.puestos.iter().filter(|p| armados.iter().any(|n| p.aparato.origen == Origen::Armado(*n)));
        Ok(nombres.map(|p| format!("disco {}: {}", p.id, p.aparato.nombre)).collect())
    }

    /// Cierra un volumen armado. Con algo montado de él no se puede.
    pub fn raid_soltar(&mut self, archivos: &Archivos, nodo: u32) -> R<()> {
        let montajes = archivos.montajes().map_err(|e| de_archivos(e, "listar los montajes"))?;
        if let Some(m) = montajes.iter().find(|m| m.disco.is_some_and(|t| t.origen == Origen::Armado(nodo))) {
            return Err(Fallo::nuevo(Error::Ocupado, format!("ese volumen está montado en «{}»: desmóntelo antes", m.punto)));
        }
        self.es_raid(nodo)?;
        self.capas()?.cerrar(nodo).map_err(|e| de_capas(e, "soltar el volumen"))?;
        self.limpiar_bases();
        self.repasar();
        Ok(())
    }

    fn es_raid(&self, nodo: u32) -> R<()> {
        if self.puestos.iter().any(|p| p.aparato.origen == Origen::Armado(nodo)) {
            return Ok(());
        }
        Err(Fallo::nuevo(Error::NoEncontrado, format!("no hay un volumen armado {}", nodo)))
    }

    /// Suma un disco al grupo de un volumen: rehace el que falta o queda de repuesto.
    /// Lo que tuviera se pierde.
    pub fn raid_agregar(&mut self, archivos: &Archivos, nodo: u32, id: u32) -> R<()> {
        self.repasar();
        self.es_raid(nodo)?;
        let indice = self.disco_libre(id, archivos)?;
        let base = self.poner_base(indice)?;
        let hecho = self.capas()?.raid_agregar(nodo, base).map_err(|e| de_capas(e, &format!("sumar el disco {}", id)));
        self.limpiar_bases();
        hecho
    }

    /// Da por fallido un miembro y lo saca. Su disco deja de ser del grupo.
    pub fn raid_sacar(&mut self, nodo: u32, miembro: u32) -> R<()> {
        self.repasar();
        self.es_raid(nodo)?;
        let c = self.capas()?;
        // Si ya había fallado no hace falta marcarlo: lo que manda es sacarlo.
        let marcado = c.raid_marcar_fallido(nodo, miembro);
        c.raid_quitar(nodo, miembro).map_err(|e| de_capas(marcado.err().unwrap_or(e), &format!("sacar el miembro {}", miembro)))?;
        self.limpiar_bases();
        Ok(())
    }

    pub fn raid_comprobar(&mut self, nodo: u32, reparar: bool) -> R<()> {
        self.repasar();
        self.es_raid(nodo)?;
        self.capas()?.raid_comprobar(nodo, reparar).map_err(|e| de_capas(e, "comprobar el volumen"))
    }
}
