//! Aparatos y perfiles del volumen: convertir los grupos de bloques a otro
//! perfil, cambiar el tamaño que el volumen usa de un aparato (achicar o
//! agrandar), y agregar y quitar aparatos. Todo se hace reubicando grupos
//! con el balance (`balance`), una transacción confirmada por grupo.
//!
//! - Convertir: los chunks nuevos de cada tipo pedido se crean con el
//!   perfil de destino; los grupos de ese tipo con otro perfil se cierran
//!   (nada nuevo se asigna en ellos) y se reubican uno por uno, así lo que
//!   tienen cae en chunks del perfil nuevo. Si al terminar ya no queda
//!   ningún chunk RAID5/6 o RAID1C3/4, su característica incompatible se
//!   quita del superbloque.
//! - Achicar un aparato: no se crean chunks más allá del tamaño nuevo, se
//!   reubican los grupos con alguna franja que pase de él, y el ítem del
//!   aparato y el total del superbloque quedan con el tamaño nuevo.
//!   Agrandar solo cambia esos dos números (hasta lo que mide el aparato).
//! - Agregar: el aparato recibe un número (el siguiente al mayor) y un uuid
//!   nuevos, su ítem en el árbol de chunks, y en la confirmación su
//!   superbloque; desde ahí se crean chunks en él.
//! - Quitar: no se permite si algún perfil en uso quedaría sin los aparatos
//!   que necesita (se dice cuál; hay que convertir antes). Se reubican todos
//!   los grupos con franjas en él sin crear chunks nuevos en él, se quitan
//!   su ítem y sus estadísticas, se confirma sin él y se borran sus copias
//!   del superbloque. Si era el principal, el de número más bajo de los que
//!   quedan pasa a serlo.
//!
//! Lo que falla se devuelve con su motivo completo (`FalloBalance`, o
//! `AparatoRechazado` con el aparato que no se pudo agregar).

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::balance::InformeBalance;
use crate::formato::*;
use crate::{mapa, AparatoBloques, ErrorArchivos, Volumen, R};

/// Tamaño mínimo de un aparato que se agrega, o al que se achica.
const TAMANO_MINIMO_APARATO: u64 = 16 * 1024 * 1024;

/// Perfil de los grupos de bloques.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Perfil {
    Single,
    Dup,
    Raid0,
    Raid1,
    Raid1c3,
    Raid1c4,
    Raid10,
    Raid5,
    Raid6,
}

impl Perfil {
    /// Bits del perfil en las banderas de un chunk.
    pub fn bits(self) -> u64 {
        match self {
            Perfil::Single => 0,
            Perfil::Dup => grupo::DUP,
            Perfil::Raid0 => grupo::RAID0,
            Perfil::Raid1 => grupo::RAID1,
            Perfil::Raid1c3 => grupo::RAID1C3,
            Perfil::Raid1c4 => grupo::RAID1C4,
            Perfil::Raid10 => grupo::RAID10,
            Perfil::Raid5 => grupo::RAID5,
            Perfil::Raid6 => grupo::RAID6,
        }
    }

    /// El perfil de unas banderas de chunk.
    pub fn de_banderas(b: u64) -> Perfil {
        let p = b & grupo::PERFILES;
        [Perfil::Dup, Perfil::Raid0, Perfil::Raid1, Perfil::Raid1c3, Perfil::Raid1c4, Perfil::Raid10, Perfil::Raid5, Perfil::Raid6]
            .into_iter()
            .find(|x| p & x.bits() != 0)
            .unwrap_or(Perfil::Single)
    }

    /// Aparatos que hacen falta para crear un chunk con este perfil.
    pub fn minimo_aparatos(self) -> usize {
        match self {
            Perfil::Single | Perfil::Dup | Perfil::Raid0 => 1,
            Perfil::Raid1 | Perfil::Raid10 | Perfil::Raid5 => 2,
            Perfil::Raid1c3 | Perfil::Raid6 => 3,
            Perfil::Raid1c4 => 4,
        }
    }

    pub fn nombre(self) -> &'static str {
        mapa::nombre_perfil(self.bits())
    }
}

/// Por qué no se pudo convertir, cambiar el tamaño o quitar un aparato.
#[derive(Clone, Debug)]
pub struct FalloBalance {
    pub error: ErrorArchivos,
    /// Completo: qué se quería, qué lo impidió y dónde quedó.
    pub motivo: String,
}

/// Un aparato que no se pudo agregar, devuelto a quien lo dio.
pub struct AparatoRechazado<B> {
    pub error: ErrorArchivos,
    pub motivo: String,
    pub aparato: B,
}

/// Un aparato del volumen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InfoAparato {
    pub id: u64,
    /// Bytes del aparato que el volumen usa.
    pub total: u64,
    /// Bytes repartidos en chunks.
    pub usados: u64,
    /// Si se dio al montar.
    pub presente: bool,
}

impl<B: AparatoBloques> Volumen<B> {
    /// El fallo con el motivo completo: el daño si lo hubo, si no el error.
    fn fallo_balance(&self, e: ErrorArchivos, que: String) -> FalloBalance {
        let detalle = match (&e, &self.dano) {
            (ErrorArchivos::Corrupto { .. }, Some(d)) => d.clone(),
            _ => format!("{}", e),
        };
        FalloBalance { error: e, motivo: format!("{}: {}", que, detalle) }
    }

    /// Los aparatos del volumen según el árbol de chunks.
    pub fn aparatos(&self) -> Vec<InfoAparato> {
        self.items_aparato
            .iter()
            .map(|(&id, d)| InfoAparato { id, total: u64_en(d, aparato::TOTAL), usados: u64_en(d, aparato::USADOS), presente: self.presente(id) })
            .collect()
    }

    /// Quita del superbloque las características de perfiles que ya no usa
    /// ningún chunk (y las vuelve a dejar si se usan).
    pub(crate) fn actualizar_incompat_perfiles(&mut self) {
        for (bits, bandera) in [
            (grupo::RAID5 | grupo::RAID6, incompatible::RAID56),
            (grupo::RAID1C3 | grupo::RAID1C4, incompatible::RAID1C34),
        ] {
            if self.chunks.values().any(|c| c.tipo & bits != 0) {
                self.incompat_quitadas &= !bandera;
            } else {
                self.incompat_quitadas |= bandera;
                self.incompat_nuevas &= !bandera;
            }
        }
    }

    /// Reubica los grupos dados, en orden; los cerrados se abren al
    /// terminar (bien o mal).
    fn reubicar_grupos(&mut self, grupos: &[u64], inf: &mut InformeBalance, para: &str) -> Result<(), FalloBalance> {
        let mut r = Ok(());
        for &g in grupos {
            if !self.grupos.contains_key(&g) {
                continue;
            }
            if let Err(e) = self.reubicar_adentro(g, inf) {
                r = Err(self.fallo_balance(e, format!("{}: al reubicar el grupo en {:#x}", para, g)));
                break;
            }
        }
        for g in grupos {
            self.cerrados.remove(g);
        }
        r
    }

    /// Convierte los grupos de datos, metadatos y sistema (los que se piden)
    /// al perfil dado. En un volumen de grupos mixtos, datos y metadatos van
    /// juntos y deben pedirse con el mismo perfil.
    pub fn convertir_perfiles(&mut self, datos: Option<Perfil>, metadatos: Option<Perfil>, sistema: Option<Perfil>) -> Result<InformeBalance, FalloBalance> {
        let que = "convertir perfiles";
        self.comprobar_escritura().map_err(|e| self.fallo_balance(e, que.into()))?;
        let mixto = self.grupos.values().any(|g| g.banderas & grupo::TIPOS == grupo::DATOS | grupo::METADATOS);
        let n = self.ids_presentes().len();
        let mut objetivos: BTreeMap<u64, u64> = BTreeMap::new();
        for (tipo, p) in [(grupo::DATOS, datos), (grupo::METADATOS, metadatos), (grupo::SISTEMA, sistema)] {
            let p = match p {
                Some(p) => p,
                None => continue,
            };
            if p.minimo_aparatos() > n {
                return Err(FalloBalance {
                    error: ErrorArchivos::ArgumentoInvalido,
                    motivo: format!("{}: el perfil {} necesita {} aparatos y el volumen tiene {}", que, p.nombre(), p.minimo_aparatos(), n),
                });
            }
            let t = if mixto && tipo != grupo::SISTEMA { grupo::DATOS | grupo::METADATOS } else { tipo };
            if let Some(&antes) = objetivos.get(&t) {
                if antes != p.bits() {
                    return Err(FalloBalance {
                        error: ErrorArchivos::ArgumentoInvalido,
                        motivo: format!("{}: el volumen tiene grupos mixtos y datos y metadatos se pidieron con perfiles distintos", que),
                    });
                }
            }
            objetivos.insert(t, p.bits());
        }
        self.preparar_balance().map_err(|e| self.fallo_balance(e, que.into()))?;
        let a_mover: Vec<u64> = self
            .grupos
            .values()
            .filter(|g| objetivos.get(&(g.banderas & grupo::TIPOS)).is_some_and(|&p| g.banderas & grupo::PERFILES != p))
            .map(|g| g.inicio)
            .collect();
        self.perfil_destino = objetivos;
        self.cerrados.extend(a_mover.iter().copied());
        let mut inf = InformeBalance::default();
        let r = self.reubicar_grupos(&a_mover, &mut inf, que);
        self.perfil_destino.clear();
        r?;
        self.cerrar_con_incompat().map_err(|e| self.fallo_balance(e, que.into()))?;
        Ok(inf)
    }

    /// Pone al día las características de perfiles y confirma.
    fn cerrar_con_incompat(&mut self) -> R<()> {
        self.operacion(&mut |v| {
            v.empezar()?;
            v.actualizar_incompat_perfiles();
            Ok(())
        })?;
        self.confirmar()
    }

    /// Los grupos con alguna franja en el aparato `id` que pase de `hasta`.
    fn grupos_en_aparato(&self, id: u64, hasta: u64) -> Vec<u64> {
        self.chunks
            .values()
            .filter(|c| {
                let l = c.largo_por_franja();
                c.franjas.iter().any(|f| f.aparato == id && f.fisico + l > hasta)
            })
            .map(|c| c.logico)
            .filter(|l| self.grupos.contains_key(l))
            .collect()
    }

    /// Cambia los bytes del aparato `id` que usa el volumen: achicar reubica
    /// lo que quede más allá; agrandar llega hasta lo que mide el aparato.
    pub fn cambiar_tamano_aparato(&mut self, id: u64, nuevo: u64) -> Result<InformeBalance, FalloBalance> {
        let que = format!("cambiar el tamaño del aparato {} a {} bytes", id, nuevo);
        self.comprobar_escritura().map_err(|e| self.fallo_balance(e, que.clone()))?;
        let actual = match self.items_aparato.get(&id) {
            Some(d) if self.presente(id) => u64_en(d, aparato::TOTAL),
            _ => return Err(FalloBalance { error: ErrorArchivos::NoExiste, motivo: format!("{}: el volumen no tiene ese aparato presente", que) }),
        };
        let nuevo = nuevo / self.sector * self.sector;
        let mide = self.tamano_de(id);
        if nuevo > mide {
            return Err(FalloBalance { error: ErrorArchivos::ArgumentoInvalido, motivo: format!("{}: el aparato mide {} bytes", que, mide) });
        }
        if nuevo < TAMANO_MINIMO_APARATO {
            return Err(FalloBalance {
                error: ErrorArchivos::ArgumentoInvalido,
                motivo: format!("{}: un aparato del volumen usa al menos {} bytes", que, TAMANO_MINIMO_APARATO),
            });
        }
        let mut inf = InformeBalance::default();
        if nuevo == actual {
            return Ok(inf);
        }
        self.preparar_balance().map_err(|e| self.fallo_balance(e, que.clone()))?;
        if nuevo < actual {
            self.limite_aparato.insert(id, nuevo);
            let mover = self.grupos_en_aparato(id, nuevo);
            if let Err(f) = self.reubicar_grupos(&mover, &mut inf, &que) {
                self.limite_aparato.remove(&id);
                return Err(f);
            }
            let quedan = self.grupos_en_aparato(id, nuevo);
            if !quedan.is_empty() {
                self.limite_aparato.remove(&id);
                return Err(FalloBalance {
                    error: ErrorArchivos::SinEspacio,
                    motivo: format!("{}: después de reubicar siguen grupos más allá: {:#x?}", que, quedan),
                });
            }
        }
        let r = self.operacion(&mut |v| {
            v.empezar()?;
            if let Some(d) = v.items_aparato.get_mut(&id) {
                poner_u64(d, aparato::TOTAL, nuevo);
            }
            if !v.modificar_item(objeto::ARBOL_CHUNKS, Clave::nueva(objeto::APARATOS, tipo::APARATO, id), &mut |d| {
                if d.len() >= aparato::TAMANO {
                    poner_u64(d, aparato::TOTAL, nuevo);
                }
            })? {
                return Err(v.danado("falta el ítem del aparato en el árbol de chunks", id, format!("no hay ítem (1, DEV_ITEM, {})", id)));
            }
            v.total_bytes = v.total_bytes - actual + nuevo;
            Ok(())
        });
        let r = r.and_then(|_| self.confirmar());
        self.limite_aparato.remove(&id);
        r.map_err(|e| self.fallo_balance(e, que))?;
        Ok(inf)
    }

    /// Agrega un aparato al volumen y confirma. Devuelve su número. Lo que
    /// tuviera el aparato se pierde.
    pub fn agregar_aparato(&mut self, mut a: B) -> Result<u64, AparatoRechazado<B>> {
        let rechazo = |error: ErrorArchivos, motivo: String, aparato: B| AparatoRechazado { error, motivo: format!("agregar un aparato: {}", motivo), aparato };
        if self.solo_lectura {
            let m = self.motivo_solo_lectura.clone().unwrap_or_else(|| "el volumen está montado de solo lectura".into());
            return Err(rechazo(ErrorArchivos::SoloLectura, m, a));
        }
        let tb = a.tamano_bloque();
        if tb == 0 || tb > 4096 || !tb.is_power_of_two() {
            return Err(rechazo(ErrorArchivos::NoSoportado, format!("bloques de {} bytes: Btrfs necesita bloques de a lo sumo 4096", tb), a));
        }
        if a.solo_lectura() {
            return Err(rechazo(ErrorArchivos::SoloLectura, "el aparato no admite escritura".into(), a));
        }
        let mide = a.cantidad_bloques() * tb as u64 / self.sector * self.sector;
        if mide < TAMANO_MINIMO_APARATO {
            return Err(rechazo(ErrorArchivos::ArgumentoInvalido, format!("el aparato mide {} bytes y hacen falta al menos {}", mide, TAMANO_MINIMO_APARATO), a));
        }
        if let Err(e) = self.confirmar() {
            let m = self.dano.clone().unwrap_or_else(|| format!("{}", e));
            return Err(rechazo(e, format!("al confirmar lo pendiente: {}", m), a));
        }
        let id = self.items_aparato.keys().copied().max().unwrap_or(0) + 1;
        let uuid = self.nuevo_uuid(id);
        let mut item = match self.items_aparato.get(&self.aparato_id) {
            Some(d) => d.clone(),
            None => vec![0u8; aparato::TAMANO],
        };
        poner_u64(&mut item, aparato::ID, id);
        poner_u64(&mut item, aparato::TOTAL, mide);
        poner_u64(&mut item, aparato::USADOS, 0);
        poner_u32(&mut item, 24, self.sector as u32);
        poner_u32(&mut item, 28, self.sector as u32);
        poner_u32(&mut item, 32, self.sector as u32);
        poner_u64(&mut item, 36, 0);
        poner_u64(&mut item, 44, 0);
        poner_u64(&mut item, 52, 0);
        poner_u32(&mut item, 60, 0);
        item[64] = 0;
        item[65] = 0;
        item[aparato::UUID..aparato::UUID + 16].copy_from_slice(&uuid);
        item[aparato::FSID..aparato::FSID + 16].copy_from_slice(&self.fsid_bloques);
        let _ = a.vaciar();
        self.otros.insert(id, a);
        self.uuid_presentes.insert(id, uuid);
        self.items_aparato.insert(id, item.clone());
        let r = self.operacion(&mut |v| {
            v.empezar()?;
            v.items_aparato.insert(id, item.clone());
            v.insertar_item(objeto::ARBOL_CHUNKS, Clave::nueva(objeto::APARATOS, tipo::APARATO, id), &item)?;
            v.total_bytes += mide;
            v.num_aparatos += 1;
            Ok(())
        });
        let r = r.and_then(|_| self.confirmar());
        match r {
            Ok(()) => Ok(id),
            Err(e) => {
                let m = self.dano.clone().unwrap_or_else(|| format!("{}", e));
                let a = self.otros.remove(&id);
                self.uuid_presentes.remove(&id);
                self.items_aparato.remove(&id);
                let _ = self.cargar_estado();
                match a {
                    Some(a) => Err(rechazo(e, m, a)),
                    None => unreachable!("el aparato recién agregado está en el mapa"),
                }
            }
        }
    }

    /// Quita el aparato `id` del volumen (reubicando todo lo que tiene) y lo
    /// devuelve con sus copias del superbloque borradas.
    pub fn quitar_aparato(&mut self, id: u64) -> Result<(B, InformeBalance), FalloBalance> {
        let que = format!("quitar el aparato {}", id);
        self.comprobar_escritura().map_err(|e| self.fallo_balance(e, que.clone()))?;
        if !self.items_aparato.contains_key(&id) || !self.presente(id) {
            return Err(FalloBalance { error: ErrorArchivos::NoExiste, motivo: format!("{}: el volumen no tiene ese aparato presente", que) });
        }
        let quedan = self.items_aparato.len() - 1;
        if quedan == 0 {
            return Err(FalloBalance { error: ErrorArchivos::ArgumentoInvalido, motivo: format!("{}: es el único aparato del volumen", que) });
        }
        for g in self.grupos.values() {
            let p = Perfil::de_banderas(g.banderas);
            if p.minimo_aparatos() > quedan {
                return Err(FalloBalance {
                    error: ErrorArchivos::ArgumentoInvalido,
                    motivo: format!(
                        "{}: los grupos de {} son {} y ese perfil necesita {} aparatos; quedarían {} (convierta antes a otro perfil)",
                        que,
                        mapa::nombre_tipo(g.banderas),
                        p.nombre(),
                        p.minimo_aparatos(),
                        quedan
                    ),
                });
            }
        }
        self.preparar_balance().map_err(|e| self.fallo_balance(e, que.clone()))?;
        self.limite_aparato.insert(id, 0);
        let mover = self.grupos_en_aparato(id, 0);
        let mut inf = InformeBalance::default();
        if let Err(f) = self.reubicar_grupos(&mover, &mut inf, &que) {
            self.limite_aparato.remove(&id);
            return Err(f);
        }
        let siguen = self.grupos_en_aparato(id, 0);
        if !siguen.is_empty() {
            self.limite_aparato.remove(&id);
            return Err(FalloBalance { error: ErrorArchivos::SinEspacio, motivo: format!("{}: después de reubicar siguen grupos en él: {:#x?}", que, siguen) });
        }
        let total = u64_en(&self.items_aparato[&id], aparato::TOTAL);
        let r = self.operacion(&mut |v| {
            v.empezar()?;
            v.borrar_item(objeto::ARBOL_CHUNKS, &Clave::nueva(objeto::APARATOS, tipo::APARATO, id))?;
            v.borrar_item(objeto::ARBOL_APARATOS, &Clave::nueva(0, tipo::ESTADO_APARATO, id))?;
            v.items_aparato.remove(&id);
            if let Some(u) = v.fisicos_usados.as_mut() {
                u.remove(&id);
            }
            v.total_bytes = v.total_bytes.saturating_sub(total);
            v.num_aparatos = v.num_aparatos.saturating_sub(1);
            Ok(())
        });
        if let Err(e) = r {
            self.limite_aparato.remove(&id);
            return Err(self.fallo_balance(e, que));
        }
        // Fuera del volumen antes de confirmar: el superbloque nuevo no va
        // en él. Si era el principal, lo pasa a ser el de número más bajo.
        let principal_viejo = self.aparato_id;
        if id == self.aparato_id {
            let nuevo = match self.otros.keys().copied().find(|&x| x != id) {
                Some(x) => x,
                None => unreachable!("hay más de un aparato presente"),
            };
            if let Some(mut otro) = self.otros.remove(&nuevo) {
                core::mem::swap(&mut self.aparato, &mut otro);
                self.otros.insert(id, otro);
                self.aparato_id = nuevo;
            }
        }
        let mut quitado = match self.otros.remove(&id) {
            Some(a) => a,
            None => unreachable!("el aparato está presente"),
        };
        let uuid = self.uuid_presentes.remove(&id);
        if let Err(e) = self.confirmar() {
            let f = self.fallo_balance(e, que.clone());
            // Vuelve todo como estaba y se recarga lo último confirmado.
            if id == principal_viejo {
                let nuevo = self.aparato_id;
                core::mem::swap(&mut self.aparato, &mut quitado);
                self.otros.insert(nuevo, quitado);
                self.aparato_id = id;
            } else {
                self.otros.insert(id, quitado);
            }
            if let Some(u) = uuid {
                self.uuid_presentes.insert(id, u);
            }
            self.limite_aparato.remove(&id);
            let _ = self.cargar_estado();
            return Err(f);
        }
        self.limite_aparato.remove(&id);
        // Sus copias del superbloque quedan en cero: ya no es de ningún
        // volumen.
        let tb = quitado.tamano_bloque() as u64;
        let mide = quitado.cantidad_bloques() * tb;
        let cero = vec![0u8; TAMANO_SUPER.max(tb as usize)];
        for &pos in SUPER_COPIAS.iter() {
            if pos + cero.len() as u64 <= mide {
                if let Err(e) = quitado.escribir(pos / tb, &cero) {
                    self.avisos.push(format!("{}: no se pudo borrar su copia del superbloque en {:#x}: {:?}", que, pos, e));
                }
            }
        }
        if let Err(e) = quitado.vaciar() {
            self.avisos.push(format!("{}: falló vaciar el aparato quitado: {:?}", que, e));
        }
        Ok((quitado, inf))
    }
}
